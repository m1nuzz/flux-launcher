use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::sync::mpsc::{self, SyncSender};
use std::sync::{Arc, Mutex, RwLock};
use std::thread;
use std::time::{Duration, Instant};

use flux_core::Settings;

const REFRESH_INTERVAL: Duration = Duration::from_secs(2);

struct PathCacheState {
    last_request: Option<(Instant, Vec<String>)>,
}

/// Background-validated existence cache for paths remembered in settings.
///
/// `ProviderResults::merged` reads it synchronously; a worker thread refreshes
/// it off the UI thread so file injection never performs filesystem I/O while
/// a query is being published.
#[derive(Clone)]
pub(crate) struct PathCache {
    valid: Arc<RwLock<HashMap<String, bool>>>,
    sender: Arc<Mutex<Option<SyncSender<Vec<String>>>>>,
    state: Arc<Mutex<PathCacheState>>,
}

impl Default for PathCache {
    fn default() -> Self {
        Self::without_worker()
    }
}

impl PathCache {
    pub(crate) fn spawn() -> Self {
        let (sender, receiver) = mpsc::sync_channel::<Vec<String>>(1);
        let valid = Arc::new(RwLock::new(HashMap::new()));
        let valid_for_worker = Arc::clone(&valid);
        let _ = thread::Builder::new()
            .name(String::from("flux-path-cache"))
            .spawn(move || {
                while let Ok(paths) = receiver.recv() {
                    let mut checked = HashMap::with_capacity(paths.len());
                    for path in paths {
                        let exists = !path.is_empty() && Path::new(&path).exists();
                        checked.insert(path, exists);
                    }
                    if let Ok(mut guard) = valid_for_worker.write() {
                        *guard = checked;
                    }
                }
            });
        Self {
            valid,
            sender: Arc::new(Mutex::new(Some(sender))),
            state: Arc::new(Mutex::new(PathCacheState { last_request: None })),
        }
    }

    fn without_worker() -> Self {
        Self {
            valid: Arc::new(RwLock::new(HashMap::new())),
            sender: Arc::new(Mutex::new(None)),
            state: Arc::new(Mutex::new(PathCacheState { last_request: None })),
        }
    }

    #[cfg(test)]
    pub(crate) fn from_valid_targets(targets: &[&str]) -> Self {
        let cache = Self::without_worker();
        if let Ok(mut guard) = cache.valid.write() {
            for target in targets {
                guard.insert((*target).to_owned(), true);
            }
        }
        cache
    }

    pub(crate) fn is_valid(&self, target: &str) -> bool {
        self.valid
            .read()
            .ok()
            .and_then(|guard| guard.get(target.trim()).copied())
            .unwrap_or(false)
    }

    /// Schedules a background existence check when the previous check is older
    /// than the refresh interval.
    pub(crate) fn request_refresh(&self, settings: &Settings) {
        self.schedule(settings, false);
    }

    /// Schedules an immediate background existence check (window show, or a
    /// known settings change).
    pub(crate) fn request_refresh_force(&self, settings: &Settings) {
        self.schedule(settings, true);
    }

    fn schedule(&self, settings: &Settings, force: bool) {
        let Some(sender) = self.sender.lock().ok().and_then(|guard| guard.clone()) else {
            return;
        };
        let Ok(mut state) = self.state.lock() else {
            return;
        };
        if !force {
            if let Some((sent_at, _)) = &state.last_request {
                if sent_at.elapsed() < REFRESH_INTERVAL {
                    return;
                }
            }
        }
        let candidates = candidate_targets(settings);
        let same_as_last = state
            .last_request
            .as_ref()
            .is_some_and(|(_, paths)| paths == &candidates);
        if !force && same_as_last {
            if let Some((sent_at, _)) = &mut state.last_request {
                *sent_at = Instant::now();
            }
            return;
        }
        if sender.try_send(candidates.clone()).is_ok() {
            state.last_request = Some((Instant::now(), candidates));
        }
    }
}

fn candidate_targets(settings: &Settings) -> Vec<String> {
    let mut targets = HashSet::new();
    for entry in settings.launch_counts.values() {
        if let Some(target) = entry.target.as_deref() {
            targets.insert(target.trim().to_owned());
        }
    }
    for pick in settings.query_file_picks.values() {
        targets.insert(pick.target.trim().to_owned());
    }
    for entry in &settings.priority_entries {
        targets.insert(entry.target.trim().to_owned());
    }
    let mut targets = targets
        .into_iter()
        .filter(|target| !target.is_empty())
        .collect::<Vec<_>>();
    targets.sort();
    targets
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn valid_targets_are_read_synchronously() {
        let cache = PathCache::from_valid_targets(&[r"C:\Scripts\backup.cmd"]);
        assert!(cache.is_valid(r"C:\Scripts\backup.cmd"));
        assert!(!cache.is_valid(r"C:\Scripts\missing.cmd"));
    }

    #[test]
    fn background_worker_revalidates_deleted_files() {
        let directory =
            std::env::temp_dir().join(format!("flux-path-cache-probe-{}", std::process::id()));
        std::fs::create_dir_all(&directory).unwrap();
        let file = directory.join("exists.txt");
        std::fs::write(&file, b"ok").unwrap();
        let target = file.to_string_lossy().replace('/', "\\");
        let mut settings = Settings::default();
        settings.record_launch_at("file:cached", "exists", Some(&target), 1_000);

        let cache = PathCache::spawn();
        cache.request_refresh_force(&settings);
        let deadline = std::time::Instant::now() + Duration::from_secs(3);
        while !cache.is_valid(&target) && std::time::Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(15));
        }
        assert!(cache.is_valid(&target));

        std::fs::remove_file(&file).unwrap();
        cache.request_refresh_force(&settings);
        let deadline = std::time::Instant::now() + Duration::from_secs(3);
        while cache.is_valid(&target) && std::time::Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(15));
        }
        assert!(!cache.is_valid(&target));
        let _ = std::fs::remove_dir_all(&directory);
    }

    #[test]
    fn candidate_targets_collect_launches_picks_and_pins() {
        let mut settings = Settings::default();
        settings.record_launch_at(
            r"file:C:\Scripts\run.cmd",
            "run",
            Some(r"C:\Scripts\run.cmd"),
            1_000,
        );
        settings.remember_file_pick(
            "report",
            r"file:C:\Reports\old.txt",
            r"C:\Reports\old.txt",
            1_000,
        );
        settings.add_priority(flux_core::PriorityEntry {
            id: String::from(r"file:C:\Notes\keep.txt"),
            title: String::from("keep"),
            target: String::from(r"C:\Notes\keep.txt"),
        });
        let targets = candidate_targets(&settings);
        assert!(targets.contains(&String::from(r"C:\Scripts\run.cmd")));
        assert!(targets.contains(&String::from(r"C:\Reports\old.txt")));
        assert!(targets.contains(&String::from(r"C:\Notes\keep.txt")));
    }
}
