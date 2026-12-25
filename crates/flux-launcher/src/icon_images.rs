//! UI-thread image handles for result-row icons.
//!
//! `windui::Image` owns an `Rc<Pixmap>` and a process-local GPU bitmap cache
//! identity. Constructing one from RGBA bytes copies and premultiplies 4 KB and
//! gives it a fresh identity, so rebuilding a page of rows used to make the Direct2D
//! path upload one new bitmap per row on every provider commit. Keeping one decoded
//! `Image` per interned shell blob lets each row take `Image::clone` - an `Rc` clone
//! with the same cache identity - instead of converting the pixels again.

use std::cell::RefCell;
use std::collections::HashMap;
use std::sync::Arc;

use windui::render::Image;

use super::launcher_icons::bundled_icon_rgba;
use super::shell_icon_cache::{lookup_shell_icon, request_shell_icon_for_row, ShellIconLookup};

/// How many distinct decoded pictures the UI cache keeps. A 32x32 premultiplied
/// pixmap is 4 KB, so the cap is about one megabyte of GPU-backed images.
const MAX_IMAGE_CACHE_ENTRIES: usize = 256;
/// How many target paths resolve to those pictures without touching the global
/// shell icon cache lock on a rebuild.
const MAX_TARGET_CACHE_ENTRIES: usize = 1024;

struct IconImages {
    clock: u64,
    /// Interned shell blob id -> decoded Image. Clones share both the pixmap and
    /// the renderer's bitmap cache identity.
    images: HashMap<u64, (Image, u64)>,
    /// Target -> (blob id, Image, last-use stamp). A hit avoids even the mutex on
    /// the shell icon cache during a list rebuild.
    by_target: HashMap<String, (u64, Image, u64)>,
}

impl IconImages {
    fn new() -> Self {
        Self {
            clock: 0,
            images: HashMap::new(),
            by_target: HashMap::new(),
        }
    }

    fn tick(&mut self) -> u64 {
        self.clock = self.clock.wrapping_add(1);
        self.clock
    }

    fn image_for_blob(&mut self, blob_id: u64, pixels: &Arc<Vec<u8>>) -> Image {
        let stamp = self.tick();
        if let Some((image, used)) = self.images.get_mut(&blob_id) {
            *used = stamp;
            return image.clone();
        }
        let image = Image::from_rgba(32, 32, pixels.as_slice())
            .expect("shell icon blobs are 32x32 RGBA bitmaps");
        while self.images.len() >= MAX_IMAGE_CACHE_ENTRIES {
            let Some(oldest) = self
                .images
                .iter()
                .min_by_key(|(_, (_, used))| *used)
                .map(|(id, _)| *id)
            else {
                break;
            };
            self.images.remove(&oldest);
            // Drop target shortcuts into the evicted picture so the next hit
            // resolves through the shell cache and gets the one Image for that
            // blob, rather than decoding a second identity for it.
            self.by_target.retain(|_, (id, _, _)| *id != oldest);
        }
        self.images.insert(blob_id, (image.clone(), stamp));
        image
    }

    fn remember_target(&mut self, target: &str, blob_id: u64, image: Image) {
        let stamp = self.tick();
        if let Some(entry) = self.by_target.get_mut(target) {
            *entry = (blob_id, image, stamp);
            return;
        }
        while self.by_target.len() >= MAX_TARGET_CACHE_ENTRIES {
            let Some(oldest) = self
                .by_target
                .iter()
                .min_by_key(|(_, (_, _, used))| *used)
                .map(|(key, _)| key.clone())
            else {
                break;
            };
            self.by_target.remove(&oldest);
        }
        self.by_target
            .insert(target.to_owned(), (blob_id, image, stamp));
    }

    fn cached_target(&mut self, target: &str) -> Option<Image> {
        let stamp = self.tick();
        let entry = self.by_target.get_mut(target)?;
        entry.2 = stamp;
        Some(entry.1.clone())
    }

    fn image_for_target(&mut self, target: &str) -> Result<Image, bool> {
        if let Some(image) = self.cached_target(target) {
            return Ok(image);
        }
        match lookup_shell_icon(target) {
            ShellIconLookup::Ready { blob_id, pixels } => {
                let image = self.image_for_blob(blob_id, &pixels);
                self.remember_target(target, blob_id, image.clone());
                Ok(image)
            }
            ShellIconLookup::NotReady { request_needed } => Err(request_needed),
        }
    }
}

thread_local! {
    static ICON_IMAGES: RefCell<IconImages> = RefCell::new(IconImages::new());
    static BUNDLED_IMAGES: RefCell<HashMap<&'static str, Image>> = RefCell::new(HashMap::new());
}

fn bundled_image(result_id: &str) -> Option<Image> {
    let key = match result_id {
        "builtin:google-search" => "google",
        _ if result_id.starts_with("builtin:obsidian:") => "obsidian",
        _ => return None,
    };
    BUNDLED_IMAGES.with(|slot| {
        let mut cache = slot.borrow_mut();
        if let Some(image) = cache.get(key) {
            return Some(image.clone());
        }
        let rgba = bundled_icon_rgba(result_id)?;
        let image = Image::from_rgba(32, 32, &rgba).ok()?;
        cache.insert(key, image.clone());
        Some(image)
    })
}

/// The initial image for a result row: a bundled picture first, then the decoded
/// shell picture. Only a cache miss queues a worker extraction.
pub(crate) fn row_icon_image(result_id: &str, icon_target: Option<&str>) -> Option<Image> {
    if let Some(image) = bundled_image(result_id) {
        return Some(image);
    }
    let target = icon_target?;
    match ICON_IMAGES.with(|slot| slot.borrow_mut().image_for_target(target)) {
        Ok(image) => Some(image),
        Err(request_needed) => {
            if request_needed {
                request_shell_icon_for_row(target);
            }
            None
        }
    }
}

/// Called when the icon worker settles a batch: a row still showing its placeholder
/// picks up the decoded picture, without queuing anything new.
pub(crate) fn cached_shell_image(target: &str) -> Option<Image> {
    ICON_IMAGES.with(|slot| slot.borrow_mut().image_for_target(target).ok())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::shell_icon_cache::{seed_cached_icon, MAX_SHELL_ICON_CACHE_ENTRIES};

    #[test]
    fn one_blob_decodes_to_one_image_shared_by_every_target() {
        let mut cache = IconImages::new();
        let pixels = Arc::new(vec![42u8; 32 * 32 * 4]);
        let first = cache.image_for_blob(7, &pixels);
        let second = cache.image_for_blob(7, &pixels);
        let other_blob = cache.image_for_blob(8, &pixels);

        assert!(first.shares_pixels(&second));
        assert!(
            !first.shares_pixels(&other_blob),
            "distinct interned blobs must keep distinct GPU bitmap identities"
        );
    }

    #[test]
    fn a_target_hit_and_a_batch_refresh_share_the_same_image() {
        let target = format!("C:\\IconImages\\{}'s app.exe", std::process::id());
        let blob_id = seed_cached_icon(&target, vec![19u8; 32 * 32 * 4]);
        assert!(blob_id > 0);

        let first = row_icon_image("application:test", Some(&target))
            .expect("a seeded target has a cached image");
        let rebuild = row_icon_image("application:test", Some(&target))
            .expect("a rebuild keeps the cached image");
        let refresh = cached_shell_image(&target).expect("a batch refresh finds the image");

        assert!(first.shares_pixels(&rebuild));
        assert!(first.shares_pixels(&refresh));
    }

    #[test]
    fn the_image_cache_is_bounded() {
        let mut cache = IconImages::new();
        let pixels = Arc::new(vec![11u8; 32 * 32 * 4]);
        for id in 1..=(MAX_IMAGE_CACHE_ENTRIES as u64 + 3) {
            cache.image_for_blob(id, &pixels);
        }
        assert_eq!(cache.images.len(), MAX_IMAGE_CACHE_ENTRIES);
        for id in 1..=3 {
            assert!(!cache.images.contains_key(&id));
        }
        assert!(cache
            .images
            .contains_key(&(MAX_IMAGE_CACHE_ENTRIES as u64 + 3)));
    }

    #[test]
    fn bundled_icons_are_decoded_once() {
        let first =
            row_icon_image("builtin:google-search", None).expect("the bundled Google icon decodes");
        let second =
            row_icon_image("builtin:google-search", None).expect("the bundled Google icon decodes");
        assert!(first.shares_pixels(&second));
    }

    /// Informational benchmark, run with:
    /// `cargo test -p flux-launcher --release -- --ignored --nocapture icon_display_benchmark`
    /// No timing assertions: CI stays deterministic, the numbers are for A/B review.
    #[test]
    #[ignore]
    fn icon_display_benchmark() {
        use std::time::Instant;

        const ROWS: usize = 16;
        const REBUILDS: u32 = 50;
        let pixels = vec![77u8; 32 * 32 * 4];

        let started = Instant::now();
        for _ in 0..REBUILDS {
            for _ in 0..ROWS {
                let copy = pixels.clone();
                let _ = Image::from_rgba(32, 32, &copy).expect("valid RGBA");
            }
        }
        let legacy = started.elapsed();

        let targets: Vec<String> = (0..MAX_SHELL_ICON_CACHE_ENTRIES)
            .map(|index| format!("C:\\IconBench\\{index}.png"))
            .collect();
        for (index, target) in targets.iter().enumerate() {
            let mut picture = vec![88u8; 32 * 32 * 4];
            picture[0..4].copy_from_slice(&(index as u32).to_le_bytes());
            seed_cached_icon(target, picture);
        }
        let mut cache = IconImages::new();
        let wanted: Vec<&String> = targets.iter().take(ROWS).collect();
        for target in &wanted {
            let _ = cache.image_for_target(target).expect("seeded target");
        }
        let started = Instant::now();
        for _ in 0..REBUILDS {
            for target in &wanted {
                let _ = cache.image_for_target(target).expect("cached target");
            }
        }
        let cached = started.elapsed();

        let started = Instant::now();
        for rebuild in 0..REBUILDS {
            let offset = (rebuild as usize * ROWS) % targets.len();
            for index in 0..ROWS {
                let target = &targets[(offset + index) % targets.len()];
                let _ = cache.image_for_target(target).expect("seeded target");
            }
        }
        let cached_with_shell = started.elapsed();

        println!(
            "icon-display benchmark ({ROWS} rows x {REBUILDS} rebuilds):\n\
             \x20 legacy RGBA clone + Image::from_rgba: {:.3} ms/rebuild ({:.1} us/row)\n\
             \x20 warm UI target cache (row_icon_image): {:.3} ms/rebuild ({:.1} ns/row)\n\
             \x20 UI cache miss + O(1) shell LRU hit:    {:.3} ms/rebuild ({:.1} us/row)",
            legacy.as_secs_f64() * 1000.0 / REBUILDS as f64,
            legacy.as_secs_f64() * 1e6 / (ROWS * REBUILDS as usize) as f64,
            cached.as_secs_f64() * 1000.0 / REBUILDS as f64,
            cached.as_secs_f64() * 1e9 / (ROWS * REBUILDS as usize) as f64,
            cached_with_shell.as_secs_f64() * 1000.0 / REBUILDS as f64,
            cached_with_shell.as_secs_f64() * 1e6 / (ROWS * REBUILDS as usize) as f64,
        );
    }
}
