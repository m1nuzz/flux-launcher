use std::collections::{HashMap, HashSet};
use std::fs::OpenOptions;
use std::io::Write;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{mpsc, Arc, Mutex, RwLock};
use std::thread;
use std::time::Duration;

use flux_core::{
    candidate_keys, now_unix, rank_results_with_context, CandidateKeys, PreparedQuery,
    RankingContext, SearchResult, Settings,
};
use windui::prelude::Sender;

pub(crate) use super::app_identity::{
    canonical_application_id, canonical_application_key, resolve_bare_executable_path,
};

pub(crate) const MAX_APPLICATION_RESULTS: usize = 16;
pub(crate) const MAX_CATALOG_ENTRIES: usize = 4096;
pub(crate) const MAX_SCAN_DEPTH: usize = 8;

/// A burst of installer changes arrives as several filesystem notifications;
/// waiting briefly before rebuilding keeps one uninstall from scanning the
/// Start Menu several times. A pending query skips the wait.
const CATALOG_RELOAD_DEBOUNCE_MS: u64 = 150;
const CATALOG_RELOAD_POLL_MS: u64 = 15;

#[derive(Clone, Debug)]
pub struct ApplicationResponse {
    pub sequence: u64,
    pub query: String,
    pub results: Vec<SearchResult>,
    pub status: String,
}

#[derive(Clone, Debug)]
struct ApplicationRequest {
    sequence: u64,
    query: String,
}

/// One catalog row with the two matcher forms of its title and of its executable name.
///
/// The forms are derived from the row and never change, so they are built once when the
/// catalog is loaded. A keystroke re-tests every row, and deriving them per test was the
/// whole cost of a keystroke on the applications path: the compact form lowercases every
/// character through the Unicode mapping and grows a string, for 878 rows and up to two
/// tests each. They live in the same struct as the row so the two cannot drift apart.
#[derive(Clone, Debug)]
struct CatalogEntry {
    result: SearchResult,
    title_keys: CandidateKeys,
    executable_keys: CandidateKeys,
}

impl CatalogEntry {
    fn new(result: SearchResult) -> Self {
        let title_keys = candidate_keys(&result.title);
        let executable_keys = candidate_keys(executable_name(&result));
        Self {
            result,
            title_keys,
            executable_keys,
        }
    }
}

/// The executable name a row is also searched by, or an empty string when the row is not
/// an application target.
fn executable_name(result: &SearchResult) -> &str {
    let Some(identity) = result.id.strip_prefix("application:target:") else {
        return "";
    };
    identity
        .split_once('|')
        .map_or(identity, |(target, _)| target)
        .rsplit('\\')
        .next()
        .unwrap_or_default()
}

#[derive(Clone, Debug, Default)]
struct ApplicationCatalog {
    entries: Vec<CatalogEntry>,
}

pub struct ApplicationWorker {
    latest: Arc<Mutex<Option<ApplicationRequest>>>,
    wake: mpsc::SyncSender<()>,
    dirty: Arc<AtomicBool>,
    watch_broken: Arc<AtomicBool>,
}

impl ApplicationWorker {
    pub fn spawn(
        output: Sender<ApplicationResponse>,
        preferred_ids: Vec<String>,
        settings: Arc<RwLock<Settings>>,
    ) -> Self {
        let latest = Arc::new(Mutex::new(None::<ApplicationRequest>));
        let latest_for_worker = Arc::clone(&latest);
        let (wake, receiver) = mpsc::sync_channel::<()>(1);
        let catalog_dirty = Arc::new(AtomicBool::new(false));
        let watch_broken = Arc::new(AtomicBool::new(false));
        let dirty_for_watcher = Arc::clone(&catalog_dirty);
        let wake_for_watcher = wake.clone();
        let dirty_for_broken = Arc::clone(&catalog_dirty);
        let broken_for_watcher = Arc::clone(&watch_broken);
        let wake_for_broken = wake.clone();
        // Watch before the first load so a change during startup still marks
        // the catalog dirty and triggers a rebuild.
        super::app_watch::watch_application_sources(
            move || {
                dirty_for_watcher.store(true, Ordering::Release);
                let _ = wake_for_watcher.try_send(());
            },
            move || {
                // A watcher that cannot continue falls back to rebuilding the
                // catalog on each query instead of going silently stale.
                broken_for_watcher.store(true, Ordering::Release);
                dirty_for_broken.store(true, Ordering::Release);
                let _ = wake_for_broken.try_send(());
            },
        );
        let dirty_for_worker = Arc::clone(&catalog_dirty);
        thread::Builder::new()
            .name(String::from("flux-applications"))
            .spawn(move || {
                let catalog = ApplicationCatalog::load();
                // The catalog is known before the first keystroke, so its pictures can
                // be loaded while nothing is on screen. A page of application rows
                // otherwise costs one shell round trip per row, every session.
                super::shell_icon_cache::warm_shell_icons(
                    catalog.icon_targets_in_order(&preferred_ids),
                );
                application_worker_loop(
                    receiver,
                    latest_for_worker,
                    dirty_for_worker,
                    catalog,
                    || {
                        super::app_identity::prune_canonical_key_cache();
                        ApplicationCatalog::load()
                    },
                    settings,
                    |response| {
                        let _ = output.send(response);
                    },
                );
            })
            .expect("failed to create application catalog worker thread");
        Self {
            latest,
            wake,
            dirty: catalog_dirty,
            watch_broken,
        }
    }

    pub fn request(&self, sequence: u64, query: String) {
        if let Ok(mut latest) = self.latest.lock() {
            *latest = Some(ApplicationRequest { sequence, query });
            if self.watch_broken.load(Ordering::Acquire) {
                self.dirty.store(true, Ordering::Release);
            }
            let _ = self.wake.try_send(());
        }
    }
}

/// Serves application queries and rebuilds the catalog when a source watcher
/// reports a change, so an uninstaller that removes a Start Menu shortcut is
/// reflected without restarting the launcher.
fn application_worker_loop(
    receiver: mpsc::Receiver<()>,
    latest: Arc<Mutex<Option<ApplicationRequest>>>,
    dirty: Arc<AtomicBool>,
    mut catalog: ApplicationCatalog,
    mut reload_catalog: impl FnMut() -> ApplicationCatalog,
    settings: Arc<RwLock<Settings>>,
    mut respond: impl FnMut(ApplicationResponse),
) {
    let mut last_request: Option<ApplicationRequest> = None;
    while receiver.recv().is_ok() {
        let mut reloaded = false;
        if dirty.load(Ordering::Acquire) {
            // Coalesce a burst of filesystem events, but never hold a pending
            // query behind the debounce.
            let mut waited = 0_u64;
            while waited < CATALOG_RELOAD_DEBOUNCE_MS
                && latest.lock().map(|slot| slot.is_none()).unwrap_or(true)
            {
                thread::sleep(Duration::from_millis(CATALOG_RELOAD_POLL_MS));
                waited += CATALOG_RELOAD_POLL_MS;
            }
            dirty.store(false, Ordering::Release);
            catalog = reload_catalog();
            reloaded = true;
        }
        if let Some(request) = latest.lock().ok().and_then(|mut slot| slot.take()) {
            respond(search_application_request(&catalog, &settings, &request));
            last_request = Some(request);
        } else if reloaded {
            // The catalog changed while the panel kept its query: answer the
            // last request again so rows removed by an uninstaller disappear
            // without waiting for an edit or a re-show. The response pipeline
            // drops this replay if the query moved on meanwhile.
            if let Some(request) = last_request.as_ref() {
                respond(search_application_request(&catalog, &settings, request));
            }
        }
    }
}

fn search_application_request(
    catalog: &ApplicationCatalog,
    settings: &RwLock<Settings>,
    request: &ApplicationRequest,
) -> ApplicationResponse {
    let results = if let Ok(guard) = settings.read() {
        let priorities = guard
            .priority_entries
            .iter()
            .flat_map(|entry| {
                let mut ids = vec![entry.id.clone()];
                if let Some(canonical_id) = canonical_application_id(&entry.target) {
                    ids.push(canonical_id);
                }
                ids
            })
            .collect::<Vec<_>>();
        let context = RankingContext {
            priorities: &priorities,
            launch_counts: Some(&guard.launch_counts),
            history_selections: Some(&guard.history_selections),
            file_picks: Some(&guard.query_file_picks),
            prioritize_frequent_files: guard.prioritize_frequent_files,
            prioritize_frequent_apps: guard.prioritize_frequent_apps,
            remember_query_picks: guard.remember_query_picks,
            now_unix: now_unix(),
        };
        catalog.search_with_context(&request.query, &context)
    } else {
        catalog.search(&request.query)
    };
    let status = format!("{} application result(s)", results.len());
    ApplicationResponse {
        sequence: request.sequence,
        query: request.query.clone(),
        results,
        status,
    }
}

impl ApplicationCatalog {
    fn load() -> Self {
        let mut candidates = Vec::<SearchResult>::new();

        #[cfg(windows)]
        {
            for root in super::app_scan::start_menu_roots() {
                super::app_scan::collect_files(&root, 0, &mut candidates);
            }
            super::app_scan::collect_app_paths(&mut candidates);
        }

        Self::from_candidates(candidates)
    }

    /// Builds a catalog from explicit Start Menu roots, so tests can exercise
    /// a reload against a temporary tree without touching the real Start Menu.
    #[cfg(all(test, windows))]
    fn load_from_roots(roots: &[std::path::PathBuf]) -> Self {
        let mut candidates = Vec::<SearchResult>::new();
        for root in roots {
            super::app_scan::collect_files(root, 0, &mut candidates);
        }
        Self::from_candidates(candidates)
    }

    fn from_candidates(candidates: Vec<SearchResult>) -> Self {
        let mut entries = super::app_identity::merge_catalog_candidates(candidates);
        entries.sort_by_key(|result| result.title.to_ascii_lowercase());
        entries.truncate(MAX_CATALOG_ENTRIES);
        Self::from_results(entries)
    }

    /// Builds the catalog from its rows, deriving each row's matcher forms once.
    fn from_results(entries: Vec<SearchResult>) -> Self {
        Self {
            entries: entries.into_iter().map(CatalogEntry::new).collect(),
        }
    }

    /// Every icon target the catalog holds, without duplicates, for the idle
    /// warm-up. The ids the owner launches most go first: the pass is slow enough
    /// that its order decides which icons are ready when he opens the launcher
    /// right after start, and everything else keeps the catalog order.
    fn icon_targets_in_order(&self, preferred_ids: &[String]) -> Vec<String> {
        let ranks: HashMap<&str, usize> = preferred_ids
            .iter()
            .enumerate()
            .map(|(rank, id)| (id.as_str(), rank))
            .collect();
        let mut ordered: Vec<(usize, String)> = self
            .entries
            .iter()
            .filter_map(|entry| {
                let target = entry.result.target.clone()?;
                Some((
                    ranks
                        .get(entry.result.id.as_str())
                        .copied()
                        .unwrap_or(usize::MAX),
                    target,
                ))
            })
            .collect();
        ordered.sort_by_key(|(rank, _target)| *rank);
        let mut seen = HashSet::new();
        let warmed = ordered
            .into_iter()
            .filter_map(|(_rank, target)| seen.insert(target.clone()).then_some(target))
            .collect::<Vec<_>>();
        // Warming more icons than the cache holds would evict the ones it just
        // loaded, so the pass stops at the capacity: the list is ordered by what the
        // owner launches, so what fits is what matters.
        let capacity = super::shell_icon_cache::MAX_SHELL_ICON_CACHE_ENTRIES;
        warmed.into_iter().take(capacity).collect()
    }

    fn search(&self, query: &str) -> Vec<SearchResult> {
        let context = RankingContext::without_history();
        self.search_with_context(query, &context)
    }

    fn search_with_context(&self, query: &str, context: &RankingContext<'_>) -> Vec<SearchResult> {
        // The query is prepared once and every entry's two matcher forms were built when
        // the catalog was loaded, so a keystroke is 878 substring tests and nothing else:
        // 878 entries used to re-derive the query's forms and each entry's own on every
        // character typed.
        let prepared = PreparedQuery::new(query);
        if normalize(query).is_empty() {
            return Vec::new();
        }
        let mut results = Vec::new();
        for entry in &self.entries {
            if application_matches_query(&entry.title_keys, &entry.executable_keys, &prepared) {
                results.push(entry.result.clone());
            }
        }
        rank_results_with_context(query, &mut results, context);
        results.truncate(MAX_APPLICATION_RESULTS);
        trace_application_probe(query, &results);
        results
    }
}

pub(crate) fn normalize(value: &str) -> String {
    value.trim().to_ascii_lowercase()
}

fn trace_application_probe(query: &str, results: &[SearchResult]) {
    let Some(path) = std::env::var_os("FLUX_COMPACT_APP_PROBE_FILE") else {
        return;
    };
    let Ok(mut file) = OpenOptions::new().create(true).append(true).open(path) else {
        return;
    };
    for result in results {
        let id = result.id.replace(['\t', '\r', '\n'], " ");
        let title = result.title.replace(['\t', '\r', '\n'], " ");
        let target = result
            .target
            .as_deref()
            .unwrap_or_default()
            .replace(['\t', '\r', '\n'], " ");
        let _ = writeln!(
            file,
            "query={query}\ttitle={title}\tid={id}\ttarget={target}"
        );
    }
}

fn application_matches_query(
    title_keys: &CandidateKeys,
    executable_keys: &CandidateKeys,
    prepared: &PreparedQuery,
) -> bool {
    if prepared.matches_keys(title_keys) {
        return true;
    }
    if executable_keys.normalized.is_empty() && executable_keys.compact.is_empty() {
        return false;
    }
    prepared.matches_keys(executable_keys)
}

#[cfg(test)]
mod tests {
    use super::*;
    use flux_core::{ResultKind, ResultSource, SearchResult};

    #[test]
    fn application_catalog_search_is_title_based_and_application_tiered() {
        let catalog = ApplicationCatalog::from_results(vec![SearchResult {
            id: String::from("application:steam"),
            title: String::from("Steam"),
            subtitle: String::from("Application вЂў Start Menu"),
            kind: ResultKind::Application,
            source: ResultSource::ApplicationCatalog,
            target: Some(String::from(r"C:\\Program Files (x86)\\Steam\\steam.exe")),
        }]);
        let results = catalog.search("steam");
        assert_eq!(results.len(), 1);
        assert_eq!(results[0].title, "Steam");
        assert_eq!(results[0].kind, ResultKind::Application);
    }

    #[test]
    fn the_warm_up_loads_the_apps_he_launches_before_the_rest_of_the_catalog() {
        let entry = |id: &str, title: &str, target: &str| SearchResult {
            id: id.to_owned(),
            title: title.to_owned(),
            subtitle: String::from("Application вЂў Start Menu"),
            kind: ResultKind::Application,
            source: ResultSource::ApplicationCatalog,
            target: Some(target.to_owned()),
        };
        let catalog = ApplicationCatalog::from_results(vec![
            entry("application:calibre", "calibre", r"C:\calibre\calibre.exe"),
            entry("application:spotify", "Spotify", r"C:\Spotify\Spotify.exe"),
            entry("application:steam", "Steam", r"C:\Steam\steam.exe"),
            entry("application:calibre", "calibre", r"C:\calibre\calibre.exe"),
        ]);

        let ordered = catalog.icon_targets_in_order(&[
            String::from("application:steam"),
            String::from("application:spotify"),
        ]);

        assert_eq!(
            ordered,
            vec![
                r"C:\Steam\steam.exe",
                r"C:\Spotify\Spotify.exe",
                // Not launched: still warmed, in the catalog's own order, once.
                r"C:\calibre\calibre.exe",
            ]
        );
    }

    #[test]
    fn compact_query_finds_spaced_lm_studio_application_before_ranking() {
        let spaced_title = SearchResult {
            id: String::from(r"application:target:c:\\program files\\lm studio\\lm studio.exe"),
            title: String::from("LM Studio"),
            subtitle: String::from("Application вЂў Start Menu"),
            kind: ResultKind::Application,
            source: ResultSource::ApplicationCatalog,
            target: Some(String::from(r"C:\\Users\\m1nus\\LM Studio.lnk")),
        };
        let executable_title = SearchResult {
            id: String::from(r"application:target:c:\\tools\\lm studio.exe"),
            title: String::from("Local Model Runner"),
            subtitle: String::from("Application вЂў App Paths"),
            kind: ResultKind::Application,
            source: ResultSource::ApplicationCatalog,
            target: Some(String::from(r"C:\\Tools\\LM Studio.exe")),
        };
        let catalog =
            ApplicationCatalog::from_results(vec![spaced_title.clone(), executable_title]);
        let results = catalog.search("lmstudio");
        assert_eq!(results.len(), 2);
        assert_eq!(results[0].title, "LM Studio");
        let spaced = CatalogEntry::new(spaced_title.clone());
        assert!(application_matches_query(
            &spaced.title_keys,
            &spaced.executable_keys,
            &PreparedQuery::new("lmstudio"),
        ));
        assert!(!application_matches_query(
            &spaced.title_keys,
            &spaced.executable_keys,
            &PreparedQuery::new("!!!"),
        ));
    }

    #[test]
    fn compact_application_queries_match_common_spaced_titles_and_preserve_literal_precedence() {
        let catalog = ApplicationCatalog::from_results(vec![
            SearchResult {
                id: String::from(r"application:target:c:\\apps\\visual-studio-code.exe"),
                title: String::from("Visual Studio Code"),
                subtitle: String::from("Application вЂў Start Menu"),
                kind: ResultKind::Application,
                source: ResultSource::ApplicationCatalog,
                target: Some(String::from(r"C:\\Apps\\Visual Studio Code.lnk")),
            },
            SearchResult {
                id: String::from(r"application:target:c:\\apps\\visualstudiocode.exe"),
                title: String::from("visualstudiocode"),
                subtitle: String::from("Application вЂў App Paths"),
                kind: ResultKind::Application,
                source: ResultSource::ApplicationCatalog,
                target: Some(String::from(r"C:\\Apps\\visualstudiocode.exe")),
            },
        ]);

        let compact_results = catalog.search("visualstudiocode");
        assert_eq!(compact_results.len(), 2);
        assert_eq!(compact_results[0].title, "visualstudiocode");
        assert_eq!(compact_results[1].title, "Visual Studio Code");
        assert_eq!(catalog.search("visual-studio-code").len(), 2);
        assert!(catalog.search("!!!").is_empty());
    }

    #[test]
    fn chrome_web_apps_match_by_proxy_executable_and_keep_distinct_app_ids() {
        let catalog = ApplicationCatalog::from_results(vec![
            SearchResult {
                id: String::from(
                    r"application:target:c:\\program files\\google\\chrome\\application\\chrome_proxy.exe|args:--profile-directory=default --app-id=perplexity",
                ),
                title: String::from("Perplexity"),
                subtitle: String::from("Application вЂў Start Menu"),
                kind: ResultKind::Application,
                source: ResultSource::ApplicationCatalog,
                target: Some(String::from(r"C:\\Users\\m1nus\\Perplexity.lnk")),
            },
            SearchResult {
                id: String::from(
                    r"application:target:c:\\program files\\google\\chrome\\application\\chrome_proxy.exe|args:--profile-directory=default --app-id=grok",
                ),
                title: String::from("Grok"),
                subtitle: String::from("Application вЂў Start Menu"),
                kind: ResultKind::Application,
                source: ResultSource::ApplicationCatalog,
                target: Some(String::from(r"C:\\Users\\m1nus\\Grok.lnk")),
            },
        ]);
        let results = catalog.search("chrome");
        assert_eq!(results.len(), 2);
        assert!(results.iter().any(|result| result.title == "Perplexity"));
        assert!(results.iter().any(|result| result.title == "Grok"));
    }

    #[cfg(windows)]
    #[test]
    fn catalog_reload_drops_a_removed_start_menu_shortcut() {
        let directory =
            std::env::temp_dir().join(format!("flux-applications-reload-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&directory);
        std::fs::create_dir_all(&directory).unwrap();
        let shortcut = directory.join("Reload Game.lnk");
        std::fs::write(&shortcut, b"fixture").unwrap();
        let roots = vec![directory.clone()];

        let catalog = ApplicationCatalog::load_from_roots(&roots);
        assert!(catalog
            .search("reload game")
            .iter()
            .any(|row| row.title == "Reload Game"));

        std::fs::remove_file(&shortcut).unwrap();
        let reloaded = ApplicationCatalog::load_from_roots(&roots);
        assert!(reloaded.search("reload game").is_empty());

        let replacement = directory.join("Fresh Game.lnk");
        std::fs::write(&replacement, b"fixture").unwrap();
        let refreshed = ApplicationCatalog::load_from_roots(&roots);
        assert!(refreshed
            .search("fresh game")
            .iter()
            .any(|row| row.title == "Fresh Game"));
        let _ = std::fs::remove_dir_all(&directory);
    }

    #[cfg(windows)]
    #[test]
    fn worker_reloads_the_catalog_when_a_watcher_marks_it_dirty() {
        let directory = std::env::temp_dir().join(format!(
            "flux-applications-worker-reload-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&directory);
        std::fs::create_dir_all(&directory).unwrap();
        let shortcut = directory.join("Worker Reload Game.lnk");
        std::fs::write(&shortcut, b"fixture").unwrap();
        let roots = vec![directory.clone()];
        let initial = ApplicationCatalog::load_from_roots(&roots);
        assert!(!initial.search("worker reload").is_empty());

        let (wake, receiver) = mpsc::sync_channel::<()>(1);
        let latest = Arc::new(Mutex::new(None::<ApplicationRequest>));
        let dirty = Arc::new(AtomicBool::new(false));
        let (responses, response_receiver) = mpsc::channel::<ApplicationResponse>();
        let latest_for_worker = Arc::clone(&latest);
        let dirty_for_worker = Arc::clone(&dirty);
        let roots_for_worker = roots.clone();
        let worker = thread::spawn(move || {
            application_worker_loop(
                receiver,
                latest_for_worker,
                dirty_for_worker,
                initial,
                || ApplicationCatalog::load_from_roots(&roots_for_worker),
                Arc::new(RwLock::new(Settings::default())),
                move |response| {
                    let _ = responses.send(response);
                },
            );
        });

        latest.lock().unwrap().replace(ApplicationRequest {
            sequence: 1,
            query: String::from("worker reload"),
        });
        let _ = wake.try_send(());
        let first = response_receiver
            .recv_timeout(Duration::from_secs(3))
            .expect("worker answered the first query");
        assert_eq!(first.sequence, 1);
        assert!(first
            .results
            .iter()
            .any(|row| row.title == "Worker Reload Game"));

        std::fs::remove_file(&shortcut).unwrap();
        dirty.store(true, Ordering::Release);
        let _ = wake.try_send(());
        // No new query was issued: the worker replays the last query so a
        // panel that kept its text stops showing the removed row.
        let replay = response_receiver
            .recv_timeout(Duration::from_secs(3))
            .expect("worker replayed the last query after the reload");
        assert_eq!(replay.sequence, 1);
        assert_eq!(replay.query, "worker reload");
        assert!(
            replay.results.is_empty(),
            "stale rows survived the reload: {:?}",
            replay.results
        );

        latest.lock().unwrap().replace(ApplicationRequest {
            sequence: 2,
            query: String::from("worker reload"),
        });
        let _ = wake.try_send(());
        let second = response_receiver
            .recv_timeout(Duration::from_secs(3))
            .expect("worker answered the next query");
        assert_eq!(second.sequence, 2);
        assert!(second.results.is_empty());

        drop(wake);
        worker.join().unwrap();
        let _ = std::fs::remove_dir_all(&directory);
    }

    #[test]
    fn used_application_outside_the_old_top_sixteen_is_ranked_before_truncation() {
        let entries = (0..20)
            .map(|index| SearchResult {
                id: format!(r"application:target:c:\apps\tool-{index:02}.exe"),
                title: format!("tool-{index:02}"),
                subtitle: String::from("Application • Start Menu"),
                kind: ResultKind::Application,
                source: ResultSource::ApplicationCatalog,
                target: Some(format!(r"C:\Apps\tool-{index:02}.exe")),
            })
            .collect::<Vec<_>>();
        let catalog = ApplicationCatalog::from_results(entries);
        let baseline = catalog.search("tool");
        assert_eq!(baseline.len(), MAX_APPLICATION_RESULTS);
        assert!(!baseline.iter().any(|row| row.title == "tool-19"));

        let now = now_unix();
        let launch_counts = HashMap::from([(
            String::from(r"application:target:c:\apps\tool-19.exe"),
            flux_core::LaunchCount {
                title: String::from("tool-19"),
                count: 20,
                target: Some(String::from(r"C:\Apps\tool-19.exe")),
                last_used_unix: now,
                frecency_score: 20_000,
            },
        )]);
        let selections = HashMap::new();
        let picks = HashMap::new();
        let priorities = Vec::new();
        let context = RankingContext {
            priorities: &priorities,
            launch_counts: Some(&launch_counts),
            history_selections: Some(&selections),
            file_picks: Some(&picks),
            prioritize_frequent_files: false,
            prioritize_frequent_apps: true,
            remember_query_picks: false,
            now_unix: now,
        };
        let ranked = catalog.search_with_context("tool", &context);
        assert_eq!(ranked.len(), MAX_APPLICATION_RESULTS);
        assert_eq!(ranked[0].title, "tool-19");
    }
}
