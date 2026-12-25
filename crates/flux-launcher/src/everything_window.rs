use std::collections::HashMap;
use std::time::{Duration, Instant};

use flux_core::{ResultKind, SearchResult};

use crate::applications::canonical_application_id;

/// Rows fetched per Everything query. The IPC scan cost is dominated by sorting
/// and counting all matches, so 1024 rows costs about 1 ms more than 16 while
/// giving the next keystroke enough rows to answer locally in ~1 ms.
pub(crate) const WINDOW_MAX_RESULTS: u32 = 1024;
const WINDOW_CACHE_CAPACITY: usize = 2;
/// Maximum age of a cached window before we stop serving exact answers from it.
pub(crate) const WINDOW_TTL: Duration = Duration::from_secs(2);
const MIN_WINDOW_QUERY_LEN: usize = 2;
const MAX_RESULTS: usize = 16;

/// True for plain literal filename substrings (letters, digits, and interior
/// `.`, `_`, `-` or `+` with an alphanumeric first character). Spaces, path
/// separators, colons, and wildcards are Everything syntax (verified against
/// live IPC: interior `-` and `+` match literally, spaces split terms), so a
/// plain query's Everything filename match is pure substring containment.
pub(crate) fn is_plain_ascii_query(query: &str) -> bool {
    if query.len() < MIN_WINDOW_QUERY_LEN || !query.is_ascii() {
        return false;
    }
    let mut bytes = query.bytes();
    let Some(first) = bytes.next() else {
        return false;
    };
    first.is_ascii_alphanumeric()
        && bytes
            .all(|b| b.is_ascii_alphanumeric() || b == b'.' || b == b'_' || b == b'-' || b == b'+')
}

#[derive(Clone, Copy, Debug)]
struct ByteRange {
    start: u32,
    len: u32,
}

/// Compact row: two ranges into the window's flat text buffer, an interned
/// folder index, and the raw FILETIME used to detect sort ties at the cutoff.
/// Storing three `String`s per row costs ~49k small heap allocations per pool;
/// this layout uses one text buffer and one offsets vec, so evicting windows
/// does not fragment the process heap.
#[derive(Clone, Copy, Debug)]
struct WindowEntry {
    name: ByteRange,
    title: ByteRange,
    folder_idx: u32,
    date_modified: u64,
}

/// The newest matches of `base` in Everything's own result order, kept as a
/// trailing window for the next (longer) query.
///
/// Everything returns the rows of one query in its result order (date modified
/// descending, index order for equal dates). The window keeps that order
/// verbatim, so the rows of a query that extends `base` appear in exactly the
/// order Everything would return them in, including how it interleaves folders
/// and files. Rows outside the window come later in Everything's own order, so
/// a query with 16 matches inside the window has its exact top-16 right here —
/// provided no sort tie crosses the window's last row and every row is plain
/// ASCII (Everything 1.4 ignores diacritics by default, which an ASCII local
/// substring filter cannot reproduce).
#[derive(Clone, Debug)]
pub(crate) struct EverythingWindow {
    pub(crate) base: String,
    text: Vec<u8>,
    entries: Vec<WindowEntry>,
    folders: Vec<String>,
    pub(crate) complete: bool,
    pub(crate) created: Instant,
}

fn push_range(text: &mut Vec<u8>, bytes: &[u8]) -> ByteRange {
    let start = text.len() as u32;
    text.extend_from_slice(bytes);
    ByteRange {
        start,
        len: bytes.len() as u32,
    }
}

impl EverythingWindow {
    /// Build a compact window from `(filename, folder, date_modified)` rows in
    /// Everything order. Accepts an iterator so the caller never needs a second
    /// owned copy of the IPC reply's strings.
    ///
    /// Returns `None` when the window cannot be used to certify anything:
    /// * an empty filename hides a real match from the local filter;
    /// * a non-ASCII filename may be matched by `pokemon` -> `Pokémon` under
    ///   Everything's default ignore-diacritics mode (verified live on 1.4.1),
    ///   while the local ASCII substring filter would reject it. Failing closed
    ///   here keeps the certificate sound at the cost of no local hits on
    ///   diacritic/Cyrillic-heavy corpora (those fall back to direct IPC).
    pub(crate) fn from_display_rows<I>(base: String, rows: I, complete: bool) -> Option<Self>
    where
        I: IntoIterator<Item = (String, String, u64)>,
    {
        let rows = rows.into_iter();
        let capacity = rows.size_hint().0;
        let mut text = Vec::with_capacity(capacity.saturating_mul(80));
        let mut entries = Vec::with_capacity(capacity);
        let mut folders: Vec<String> = Vec::new();
        let mut folder_ids: HashMap<String, u32> = HashMap::new();

        for (title, folder, date_modified) in rows {
            if title.is_empty() || !title.is_ascii() {
                return None;
            }
            let name_lower = title.to_lowercase();
            let name = push_range(&mut text, name_lower.as_bytes());
            let title_range = push_range(&mut text, title.as_bytes());
            let folder_idx = if let Some(&index) = folder_ids.get(&folder) {
                index
            } else {
                let index = folders.len() as u32;
                folders.push(folder.clone());
                folder_ids.insert(folder, index);
                index
            };
            entries.push(WindowEntry {
                name,
                title: title_range,
                folder_idx,
                date_modified,
            });
        }

        Some(Self {
            base,
            text,
            entries,
            folders,
            complete,
            created: Instant::now(),
        })
    }

    #[cfg(test)]
    fn from_names(base: &str, names: Vec<&str>, complete: bool) -> Self {
        let rows: Vec<(String, String, u64)> = names
            .into_iter()
            .enumerate()
            .map(|(i, name)| (name.to_owned(), String::from("C:\\dir"), 1000 - i as u64))
            .collect();
        Self::from_display_rows(base.to_owned(), rows, complete).expect("ascii fixture")
    }

    #[cfg(test)]
    pub(crate) fn len(&self) -> usize {
        self.entries.len()
    }

    fn slice(&self, range: ByteRange) -> &str {
        let end = (range.start as usize).saturating_add(range.len as usize);
        self.text
            .get(range.start as usize..end)
            .and_then(|bytes| std::str::from_utf8(bytes).ok())
            .unwrap_or("")
    }

    /// Exact top-16 matches for `q` (a lowercase plain ASCII extension of
    /// `self.base`) drawn from this window, or `None` when the window cannot
    /// prove completeness for `q`. Callers must ensure `self` has not expired.
    pub(crate) fn exact_results_for(&self, q: &str) -> Option<Vec<SearchResult>> {
        let q_lower = q.to_lowercase();
        let q = q_lower.as_str();
        if !is_plain_ascii_query(q) || !q.starts_with(&self.base) {
            return None;
        }
        // Filter in window order: rows are already in Everything's result
        // order, so the rows kept here are the rows Everything would return
        // for `q`, in the same order.
        let matched: Vec<&WindowEntry> = self
            .entries
            .iter()
            .filter(|entry| self.slice(entry.name).contains(q))
            .take(MAX_RESULTS)
            .collect();
        if matched.len() < MAX_RESULTS && !self.complete {
            // Fewer than 16 matches inside the window: rows outside the window
            // come later in Everything's order than the window tail, so the
            // real top-16 is unknown unless the window holds every match.
            return None;
        }
        if let (false, Some(sixteenth), Some(last)) = (
            self.complete,
            matched.get(MAX_RESULTS - 1),
            self.entries.last(),
        ) {
            // A tie group at the cutoff can be split or reordered by Everything's
            // parallel date-merge depending on the query. Refuse certification
            // whenever the 16th match's timestamp equals the window's last row.
            if sixteenth.date_modified == last.date_modified {
                return None;
            }
        }
        Some(
            matched
                .into_iter()
                .map(|entry| {
                    make_everything_result(
                        self.slice(entry.title),
                        self.folders
                            .get(entry.folder_idx as usize)
                            .map_or("", String::as_str),
                    )
                })
                .collect(),
        )
    }
}

#[derive(Default)]
pub(crate) struct EverythingWindowCache {
    /// Most recently inserted window first.
    windows: Vec<EverythingWindow>,
}

impl EverythingWindowCache {
    pub(crate) fn insert(&mut self, window: EverythingWindow) {
        // Only plain literal windows can certify a longer plain query: an
        // Everything syntax query (`ext:`, `parent:`, paths) has rules that a
        // plain substring filter does not model.
        if !is_plain_ascii_query(&window.base) {
            return;
        }
        self.windows.retain(|existing| existing.base != window.base);
        self.windows.insert(0, window);
        self.windows.truncate(WINDOW_CACHE_CAPACITY);
    }

    pub(crate) fn clear(&mut self) {
        self.windows.clear();
    }

    pub(crate) fn exact_results(&self, query: &str) -> Option<Vec<SearchResult>> {
        if !is_plain_ascii_query(query) {
            return None;
        }
        let now = Instant::now();
        for window in &self.windows {
            if now.duration_since(window.created) > WINDOW_TTL {
                continue;
            }
            if let Some(results) = window.exact_results_for(query) {
                return Some(results);
            }
        }
        None
    }
}

pub(crate) fn make_everything_result(title: &str, folder: &str) -> SearchResult {
    let path = join_everything_path(folder, title);
    let mut result = SearchResult::file(path.clone(), title.to_owned(), folder.to_owned());
    if result.kind == ResultKind::Application {
        if let Some(canonical_id) = canonical_application_id(&path) {
            result.id = canonical_id;
        }
    }
    result
}

pub(crate) fn join_everything_path(folder: &str, filename: &str) -> String {
    if folder.is_empty() {
        return filename.to_owned();
    }
    if folder.ends_with('\\') {
        return format!("{folder}{filename}");
    }
    format!("{folder}\\{filename}")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn window(rows: Vec<&str>, complete: bool) -> EverythingWindow {
        EverythingWindow::from_names("re", rows, complete)
    }

    #[test]
    fn plain_query_guard_rejects_syntax_and_short_text() {
        assert!(is_plain_ascii_query("re"));
        assert!(is_plain_ascii_query("report"));
        assert!(!is_plain_ascii_query("r"));
        assert!(!is_plain_ascii_query("report pdf"));
        assert!(!is_plain_ascii_query("ext:exe"));
        assert!(!is_plain_ascii_query("c:\\temp"));
        assert!(!is_plain_ascii_query("rёp"));
        assert!(is_plain_ascii_query("settings.json"));
        assert!(is_plain_ascii_query("node_modules"));
        assert!(is_plain_ascii_query("docker-compose"));
        assert!(is_plain_ascii_query("c++"));
        assert!(!is_plain_ascii_query("-re"));
        assert!(!is_plain_ascii_query("file (1)"));
        assert!(!is_plain_ascii_query("a/b"));
    }

    #[test]
    fn window_serves_top_sixteen_in_window_order() {
        // Everything interleaves folders and files by its own order. The window
        // must keep that order instead of re-sorting by timestamp.
        let w = window(
            vec![
                "report_folder",
                "report_a.txt",
                "report_b.txt",
                "re_other.txt",
                "report_c.txt",
            ],
            true,
        );
        let found = w.exact_results_for("report").expect("certified exact");
        assert_eq!(found.len(), 4);
        assert_eq!(found[0].title, "report_folder");
        assert_eq!(found[1].title, "report_a.txt");
        assert_eq!(found[2].title, "report_b.txt");
        assert_eq!(found[3].title, "report_c.txt");
    }

    #[test]
    fn sixteen_matches_inside_the_window_are_exact() {
        let mut rows = Vec::new();
        for i in 0..16 {
            rows.push(format!("report_{i}.txt"));
        }
        rows.push(String::from("re_other.txt"));
        let refs: Vec<&str> = rows.iter().map(String::as_str).collect();
        let w = window(refs, false);
        let found = w.exact_results_for("report").expect("certified exact");
        assert_eq!(found.len(), 16);
        assert_eq!(found[0].title, "report_0.txt");
        assert_eq!(found[15].title, "report_15.txt");
    }

    #[test]
    fn fewer_than_sixteen_matches_need_a_complete_window() {
        let w = window(vec!["report_a.txt", "report_b.txt"], false);
        assert!(w.exact_results_for("report").is_none());
        let complete = window(vec!["report_a.txt", "report_b.txt"], true);
        let found = complete
            .exact_results_for("report")
            .expect("complete window exact");
        assert_eq!(found.len(), 2);
        assert_eq!(found[0].title, "report_a.txt");
    }

    #[test]
    fn window_base_itself_is_always_exact() {
        let mut rows = Vec::new();
        for i in 0..20 {
            rows.push(format!("re_{i}.txt"));
        }
        let refs: Vec<&str> = rows.iter().map(String::as_str).collect();
        let w = window(refs, false);
        let found = w.exact_results_for("re").expect("base itself exact");
        assert_eq!(found.len(), 16);
        assert_eq!(found[0].title, "re_0.txt");
        assert_eq!(found[15].title, "re_15.txt");
    }

    #[test]
    fn window_requires_base_prefix_relationship() {
        let w = window(vec!["re_zebra.txt"], true);
        assert!(w.exact_results_for("zebra").is_none());
        assert!(w.exact_results_for("report").is_some());
    }

    #[test]
    fn window_interns_folders_and_preserves_display_case() {
        let rows = vec![
            (
                String::from("README.md"),
                String::from("C:\\work\\repo"),
                300u64,
            ),
            (
                String::from("Report.TXT"),
                String::from("C:\\work\\repo"),
                200u64,
            ),
            (String::from("resume.pdf"), String::from("C:\\docs"), 100u64),
        ];
        let w = EverythingWindow::from_display_rows(String::from("re"), rows, true)
            .expect("ascii fixture");
        assert_eq!(w.folders.len(), 2);
        assert_eq!(w.len(), 3);
        let found = w.exact_results_for("RE").expect("case-insensitive exact");
        assert_eq!(found.len(), 3);
        assert_eq!(found[0].title, "README.md");
        assert_eq!(found[1].title, "Report.TXT");
        assert_eq!(found[0].subtitle, "C:\\work\\repo");
        assert_eq!(found[2].subtitle, "C:\\docs");
    }

    #[test]
    fn non_ascii_and_empty_filenames_fail_closed() {
        // Everything 1.4 ignores diacritics by default: `pokemon` matches
        // `Pokémon.lnk`, which an ASCII substring filter would drop.
        let rows: Vec<(String, String, u64)> = std::iter::once((
            String::from("Pokémon.lnk"),
            String::from("C:\\dir"),
            9999u64,
        ))
        .chain((0..20).map(|i| {
            (
                format!("pokemon_{i:02}.txt"),
                String::from("C:\\dir"),
                (9000 - i) as u64,
            )
        }))
        .collect();
        assert!(EverythingWindow::from_display_rows(String::from("po"), rows, false).is_none());

        let empty = vec![(String::new(), String::from("C:\\dir"), 1u64)];
        assert!(EverythingWindow::from_display_rows(String::from("po"), empty, true).is_none());
    }

    #[test]
    fn tie_group_crossing_the_cutoff_is_not_certified() {
        let rows: Vec<(String, String, u64)> = (0..32)
            .map(|i| {
                (
                    format!("report_{i:02}.txt"),
                    String::from("C:\\dir"),
                    // Every row after index 0 shares the same timestamp.
                    if i == 0 { 9999u64 } else { 5000u64 },
                )
            })
            .collect();
        let w = EverythingWindow::from_display_rows(String::from("re"), rows, false)
            .expect("ascii fixture");
        // 16 matches all share the cutoff timestamp -> unsafe.
        assert!(w.exact_results_for("report").is_none());
        // A complete window has no rows past the cutoff, so ties are fine.
        let complete_rows: Vec<(String, String, u64)> = (0..16)
            .map(|i| {
                (
                    format!("report_{i:02}.txt"),
                    String::from("C:\\dir"),
                    5000u64,
                )
            })
            .collect();
        let complete = EverythingWindow::from_display_rows(String::from("re"), complete_rows, true)
            .expect("ascii fixture");
        assert_eq!(
            complete
                .exact_results_for("report")
                .expect("complete window exact")
                .len(),
            16
        );
    }

    #[test]
    fn cache_evicts_oldest_beyond_capacity_and_respects_ttl() {
        let mut cache = EverythingWindowCache::default();
        for (i, base) in ["re", "rep", "repo"].iter().enumerate() {
            let mut w = EverythingWindow::from_names(base, vec!["report.txt"], true);
            w.created = Instant::now()
                .checked_sub(Duration::from_secs(i as u64))
                .unwrap_or_else(Instant::now);
            cache.insert(w);
        }
        // Oldest inserted (`re`) was pushed out by WINDOW_CACHE_CAPACITY (2).
        assert!(cache.exact_results("re").is_none());
        assert!(cache.exact_results("repo").is_some());
        assert!(cache.exact_results("report").is_some());

        let mut expired = EverythingWindow::from_names("zz", vec!["zz_old.txt"], true);
        expired.created = Instant::now()
            .checked_sub(WINDOW_TTL + Duration::from_secs(1))
            .unwrap_or_else(Instant::now);
        cache.insert(expired);
        assert!(cache.exact_results("zz_old").is_none());
        cache.clear();
        assert!(cache.exact_results("repo").is_none());
    }

    #[test]
    fn cache_ignores_non_plain_windows() {
        let mut cache = EverythingWindowCache::default();
        cache.insert(
            EverythingWindow::from_display_rows(
                String::from("ext:zip"),
                vec![(String::from("archive.zip"), String::from("C:\\dir"), 1u64)],
                true,
            )
            .expect("ascii fixture"),
        );
        assert!(cache.exact_results("ext:zip").is_none());
    }

    /// Stress the cache across many insert/evict cycles with full-size windows.
    /// The cache must stay bounded in window count and buffer capacity, never
    /// accumulating retired windows or growing its text arena on every cycle.
    #[test]
    fn repeated_window_rotation_stays_bounded() {
        let mut cache = EverythingWindowCache::default();
        let bases = ["aa", "bb", "cc", "dd", "ee", "ff", "gg", "hh"];
        let mut max_windows = 0usize;
        let mut max_text_capacity = 0usize;
        let mut max_entries_capacity = 0usize;

        for cycle in 0..40 {
            for (i, base) in bases.iter().enumerate() {
                let rows: Vec<(String, String, u64)> = (0..WINDOW_MAX_RESULTS as usize)
                    .map(|row| {
                        (
                            format!("{base}_file_{row:05}.txt"),
                            format!("C:\\data\\set_{}", (row + i + cycle) % 64),
                            100_000u64 - row as u64,
                        )
                    })
                    .collect();
                let window = EverythingWindow::from_display_rows((*base).to_owned(), rows, false)
                    .expect("ascii fixture");
                cache.insert(window);
                max_windows = max_windows.max(cache.windows.len());
                for cached in &cache.windows {
                    max_text_capacity = max_text_capacity.max(cached.text.capacity());
                    max_entries_capacity = max_entries_capacity.max(cached.entries.capacity());
                }
            }
        }

        // 2 slots, exactly WINDOW_MAX_RESULTS entries each, and a flat text
        // arena no larger than twice the initial reserve (no growth across
        // rotations).
        assert!(max_windows <= WINDOW_CACHE_CAPACITY);
        assert_eq!(max_entries_capacity, WINDOW_MAX_RESULTS as usize);
        assert!(max_text_capacity <= (WINDOW_MAX_RESULTS as usize) * 160);
        assert_eq!(
            cache
                .exact_results("hh_file_000")
                .expect("certified exact")
                .len(),
            16
        );
    }

    /// Deterministic pseudo-random windows: whenever the certificate accepts a
    /// continuation query, the returned rows must equal the brute-force filtered
    /// top-16 in window order. Refusing (None) is always allowed.
    #[test]
    fn certificate_never_returns_wrong_rows_across_generated_windows() {
        let mut seed = 0x9e37_79b9_7f4a_7c15u64;
        let mut next = move || {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            seed
        };
        let mut certified = 0usize;
        for case in 0..200 {
            let row_count = 16 + (next() % 80) as usize;
            let complete = next() % 5 == 0;
            let rows: Vec<(String, String, u64)> = (0..row_count)
                .map(|i| {
                    let stamp = if next() % 7 == 0 {
                        5000
                    } else {
                        10_000 - i as u64
                    };
                    let prefix = if next() % 2 == 0 { "re" } else { "ab" };
                    (
                        format!("{prefix}{}_{i:03}.txt", next() % 3),
                        String::from("C:\\dir"),
                        stamp,
                    )
                })
                .collect();
            let Some(window) =
                EverythingWindow::from_display_rows(String::from("re"), rows.clone(), complete)
            else {
                continue;
            };
            for _ in 0..8 {
                let q = match next() % 4 {
                    0 => String::from("re"),
                    1 => String::from("re0"),
                    2 => String::from("re1"),
                    _ => String::from("re2"),
                };
                let Some(found) = window.exact_results_for(&q) else {
                    continue;
                };
                certified += 1;
                let mut expected = Vec::new();
                for (name, folder, _) in &rows {
                    if name.to_lowercase().contains(&q.to_lowercase()) {
                        expected.push(make_everything_result(name, folder));
                        if expected.len() == 16 {
                            break;
                        }
                    }
                }
                let found_ids: Vec<_> = found.iter().map(|r| r.id.clone()).collect();
                let expected_ids: Vec<_> = expected.iter().map(|r| r.id.clone()).collect();
                assert_eq!(found_ids, expected_ids, "case {case} q={q}");
            }
        }
        assert!(certified > 0, "generator must exercise certified answers");
    }

    #[test]
    fn joins_windows_paths_unc_and_root_without_duplicate_separator() {
        assert_eq!(
            join_everything_path(r"C:\Windows", "explorer.exe"),
            r"C:\Windows\explorer.exe"
        );
        assert_eq!(
            join_everything_path(r"C:\Windows\", "explorer.exe"),
            r"C:\Windows\explorer.exe"
        );
        assert_eq!(
            join_everything_path(r"C:\", "pagefile.sys"),
            r"C:\pagefile.sys"
        );
        assert_eq!(join_everything_path("", "report.txt"), "report.txt");
        assert_eq!(
            join_everything_path(r"\\server\share\dir", "report.txt"),
            r"\\server\share\dir\report.txt"
        );
    }
}
