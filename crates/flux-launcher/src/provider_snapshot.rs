use std::cell::RefCell;
use std::collections::HashSet;
use std::rc::Rc;
use std::sync::{Arc, RwLock};

use flux_core::{
    is_application_path, normalized_path_key, now_unix, path_query_text, rank_results_with_context,
    PreparedQuery, PriorityEntry, RankingContext, ResultSource, SearchResult, Settings,
};
use windui::signal::Signal;

use super::applications::canonical_application_id;
use super::everything_window::EverythingWindowCache;
use super::path_cache::PathCache;
use super::provider_merge::{
    merge_application_duplicates, preserve_everything_file_order, trace_query_probe,
};
use super::ui_constants::{
    MAX_VISIBLE_RESULTS, PATH_PROBE_PUBLISH_GATE_MS, PLUGIN_PUBLISH_GATE_MS,
};

/// Keep the previous result list visible while asynchronous providers compute a
/// new non-empty query. Immediate publication is safe for the home page (empty
/// query clears) and for the first paint (nothing displayed yet), but swapping
/// in a builtins-only list on every keystroke and replacing it again on the
/// applications commit flashes the whole list twice per keystroke. The
/// applications scan is local and lands milliseconds later, so holding the
/// previous list is strictly calmer.
///
/// The calm does not extend to the home page. Its rows are a menu shown while
/// the field is empty and the list is hidden, so they answer no text at all:
/// holding them means the first keystroke *reveals* "About Flux Launcher" and
/// friends for the length of the file provider's round trip.
pub(crate) fn should_publish_initial_query_results(
    has_query: bool,
    displayed_results_are_empty: bool,
    screen_holds_home_page: bool,
) -> bool {
    !has_query || displayed_results_are_empty || (has_query && screen_holds_home_page)
}

#[derive(Default)]
pub(crate) struct ProviderResults {
    pub(crate) sequence: u64,
    /// The query the visible list was last published for. The list is held back
    /// while a new generation is in flight, so this is what lets a key handler
    /// notice that the rows on screen belong to an earlier keystroke. The Ctrl+H
    /// list clears it: those rows belong to no search generation.
    pub(crate) published_query: String,
    pub(crate) built_in: Vec<SearchResult>,
    pub(crate) applications: Vec<SearchResult>,
    pub(crate) everything: Vec<SearchResult>,
    pub(crate) everything_windows: EverythingWindowCache,
    /// True when `self.everything` already holds a proven-exact answer for the
    /// current generation (`self.sequence`), so commits need not wait for a
    /// typing-quiet pause to show exact rows.
    pub(crate) everything_local_exact: bool,
    pub(crate) plugins: Vec<SearchResult>,
    pub(crate) native_plugins: Vec<SearchResult>,
    /// Places the filesystem probe resolved for this generation. Chained before
    /// the indexer rows in `merged`, so the probe's spelling of what the user
    /// typed wins a tie.
    pub(crate) path_hits: Vec<SearchResult>,
    /// The filesystem was asked about this generation and has not answered yet.
    /// While set, neither `core_ready` nor `snapshot_is_complete` may pass: the
    /// exact place must not lose to a faster provider's partial snapshot.
    pub(crate) path_probe_pending: bool,
    /// Search-clock time after which a still-owed probe stops holding the list.
    pub(crate) path_probe_deadline_ms: u64,
    /// The plugin worker was asked for this generation and has not answered yet.
    /// While set, the first snapshot waits so the built-in Google/Obsidian/
    /// calculator rows arrive in the same list publish instead of repainting
    /// the whole panel a moment later.
    pub(crate) plugins_pending: bool,
    /// A debounced plugin request for this generation has not been answered
    /// yet. Only the pinned-row hold consults it: an ordinary query must not
    /// pay the slow-provider debounce, but a recalled pin that belongs to a
    /// plugin row needs that answer before the pin can be resolved.
    pub(crate) slow_plugins_pending: bool,
    /// Same as `slow_plugins_pending` for the native plugin worker.
    pub(crate) slow_native_plugins_pending: bool,
    /// Search-clock time after which a still-owed plugin answer stops holding the list.
    pub(crate) plugins_deadline_ms: u64,
    pub(crate) applications_ready: bool,
    pub(crate) everything_ready: bool,
    /// Set while the user is actively typing (the tick clears it once the query has
    /// been quiet). A commit that arrives during typing for the query already on
    /// screen is deferred instead of published, so one keystroke never rebuilds the
    /// whole row tree twice.
    pub(crate) typing_active: bool,
    /// A complete snapshot is waiting in the provider vectors for the next quiet
    /// tick, which publishes it.
    pub(crate) pending_publish: bool,
    /// The list on screen for `published_query` already contains provider rows.
    /// A built-in-only publish does not count: holding back the first real results
    /// for a keystroke would make a dead-end prefix show system commands until the
    /// next pause, which is a delay, not a saved repaint.
    pub(crate) published_providers: bool,
    /// Applied settings used for usage ranking and history-backed candidates.
    /// Tests that do not install settings keep the priority-only ranking path.
    pub(crate) settings: Option<Arc<RwLock<Settings>>>,
    /// Background-validated existence cache for remembered file targets.
    pub(crate) path_cache: Option<PathCache>,
    /// Newest ordinary file of the raw Everything response for the last
    /// published query, used to decide whether an opened file clears its
    /// per-query memory.
    pub(crate) published_file_baseline: Option<PublishedFileBaseline>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct PublishedFileBaseline {
    pub(crate) query: String,
    pub(crate) newest_file_id: Option<String>,
}

fn capture_file_baseline(providers: &ProviderResults, query: &str) -> PublishedFileBaseline {
    let newest_file_id = if providers.everything_ready {
        providers
            .everything
            .iter()
            .find(|result| result.kind == flux_core::ResultKind::File)
            .map(|result| result.id.clone())
    } else {
        None
    };
    PublishedFileBaseline {
        query: query.to_owned(),
        newest_file_id,
    }
}

impl ProviderResults {
    pub(crate) fn reset(
        &mut self,
        sequence: u64,
        built_in: Vec<SearchResult>,
        everything_expected: bool,
    ) {
        self.sequence = sequence;
        self.built_in = built_in;
        self.applications.clear();
        self.everything.clear();
        self.everything_local_exact = false;
        self.plugins.clear();
        self.native_plugins.clear();
        self.path_hits.clear();
        self.path_probe_pending = false;
        self.path_probe_deadline_ms = 0;
        self.plugins_pending = false;
        self.plugins_deadline_ms = 0;
        self.slow_plugins_pending = false;
        self.slow_native_plugins_pending = false;
        self.applications_ready = false;
        self.everything_ready = !everything_expected;
        // A reset only happens on a keystroke, and any deferred snapshot belongs
        // to the query that was just replaced.
        self.typing_active = true;
        self.pending_publish = false;
        self.published_providers = false;
        self.published_file_baseline = None;
    }

    /// Arm the probe gate for this generation: the snapshot is not complete
    /// until the filesystem answers, or until the budget below expires.
    pub(crate) fn expect_path_probe(&mut self, now_ms: u64) {
        self.path_probe_pending = true;
        self.path_probe_deadline_ms = now_ms.saturating_add(PATH_PROBE_PUBLISH_GATE_MS);
    }

    pub(crate) fn answer_path_probe(&mut self, rows: Vec<SearchResult>) {
        self.path_hits = rows;
        self.path_probe_pending = false;
    }

    /// True once, when the budget expires: the probe is no longer owed, and the
    /// snapshot it would have held back may publish.
    pub(crate) fn path_probe_budget_spent(&mut self, now_ms: u64) -> bool {
        if !self.path_probe_pending {
            return false;
        }
        if now_ms < self.path_probe_deadline_ms {
            return false;
        }
        self.path_probe_pending = false;
        true
    }

    /// Arm the plugin gate for this generation. Only queries that can produce
    /// built-in plugin rows arm it, so ordinary typing pays no plugin latency.
    pub(crate) fn expect_plugins(&mut self, now_ms: u64) {
        self.plugins_pending = true;
        self.plugins_deadline_ms = now_ms.saturating_add(PLUGIN_PUBLISH_GATE_MS);
    }

    pub(crate) fn answer_plugins(&mut self) {
        self.plugins_pending = false;
    }

    /// True once, when the bounded wait expires: a wedged plugin worker must
    /// never strand the core providers' rows.
    pub(crate) fn plugins_budget_spent(&mut self, now_ms: u64) -> bool {
        if !self.plugins_pending {
            return false;
        }
        if now_ms < self.plugins_deadline_ms {
            return false;
        }
        self.plugins_pending = false;
        true
    }

    pub(crate) fn core_ready(&self) -> bool {
        if !self.applications_ready || self.path_probe_pending || self.plugins_pending {
            return false;
        }
        // Built-in/system results must be actionable without waiting for the
        // asynchronous Everything response. When a query has no built-in result,
        // retain the atomic application+Everything snapshot behavior: publishing
        // the applications half first means two row-tree rebuilds per keystroke,
        // and the second one repaints every row under the stable top hit.
        // A confirmed place is as actionable as a built-in command: without this
        // clause a path query would wait the indexer's whole round trip, and the
        // exact place would never reach the screen at all. `snapshot_is_complete`
        // stays false until the answer lands.
        self.everything_ready || !self.built_in.is_empty() || !self.path_hits.is_empty()
    }

    /// True when every provider that was asked has answered, so a snapshot can be
    /// smaller than the screen on purpose rather than by accident.
    pub(crate) fn snapshot_is_complete(&self) -> bool {
        self.applications_ready
            && self.everything_ready
            && !self.path_probe_pending
            && !self.plugins_pending
    }

    pub(crate) fn merged(&self, query: &str, priorities: &[String]) -> Vec<SearchResult> {
        let settings_guard = self
            .settings
            .as_ref()
            .and_then(|settings| settings.read().ok());
        if let (Some(settings), Some(cache)) = (settings_guard.as_deref(), self.path_cache.as_ref())
        {
            cache.request_refresh(settings);
        }
        let history_files =
            collect_history_files(query, settings_guard.as_deref(), self.path_cache.as_ref());
        let context = RankingContext {
            priorities,
            launch_counts: settings_guard
                .as_ref()
                .map(|settings| &settings.launch_counts),
            history_selections: settings_guard
                .as_ref()
                .map(|settings| &settings.history_selections),
            file_picks: settings_guard
                .as_ref()
                .map(|settings| &settings.query_file_picks),
            prioritize_frequent_files: settings_guard
                .as_ref()
                .is_some_and(|settings| settings.prioritize_frequent_files),
            prioritize_frequent_apps: settings_guard
                .as_ref()
                .is_some_and(|settings| settings.prioritize_frequent_apps),
            remember_query_picks: settings_guard
                .as_ref()
                .is_some_and(|settings| settings.remember_query_picks),
            now_unix: now_unix(),
        };
        let mut seen_ids = HashSet::new();
        let mut seen_places = HashSet::new();
        let collected = self
            .built_in
            .iter()
            .chain(&self.applications)
            .chain(&self.path_hits)
            .chain(&self.everything)
            .chain(history_files.iter())
            .chain(&self.plugins)
            .chain(&self.native_plugins)
            .filter(|result| {
                if !seen_ids.insert(result.id.clone()) {
                    return false;
                }
                // One place is one row even when two providers spell it
                // differently: the probe keeps the typed spelling, the indexer
                // its own, so ids alone do not catch the double. Rows with no
                // target never dedupe against each other.
                if matches!(
                    result.source,
                    ResultSource::Everything | ResultSource::FileSystem
                ) {
                    if let Some(target) = result.target.as_deref() {
                        return seen_places.insert(normalized_path_key(target));
                    }
                }
                true
            })
            .cloned()
            .collect::<Vec<_>>();
        let mut merged = merge_application_duplicates(collected);
        rank_results_with_context(query, &mut merged, &context);
        let prioritize_files = context.prioritize_frequent_files;
        let mut excluded_file_ids = priorities.iter().cloned().collect::<HashSet<_>>();
        if let Some(settings) = settings_guard.as_deref() {
            for entry in &settings.priority_entries {
                excluded_file_ids.insert(entry.id.clone());
            }
            // Keep the remembered pick out of the date-order preserve list
            // whenever pick memory can boost it; otherwise date order would
            // overwrite the boost.
            if context.remember_query_picks {
                if let Some(pick) = settings.file_pick_for(query) {
                    excluded_file_ids.insert(pick.id.clone());
                }
            }
        }
        preserve_everything_file_order(
            &mut merged,
            &self.everything,
            &excluded_file_ids,
            !prioritize_files,
        );
        merged.truncate(MAX_VISIBLE_RESULTS);
        trace_query_probe(query, &merged);
        merged
    }
}

fn is_ordinary_history_query(query: &str) -> bool {
    let trimmed = query.trim();
    !trimmed.is_empty()
        && path_query_text(trimmed).is_none()
        && !trimmed.chars().any(|character| {
            matches!(
                character,
                ':' | '|' | '!' | '*' | '?' | '"' | '<' | '>' | '\\' | '/'
            )
        })
}

/// Candidate match for one stored target: its file name or its parent folder
/// name answering the query. Mirrors what `SearchResult::from_existing_path`
/// exposes as title and parent, so a non-matching history entry is skipped
/// before the existence cache and the row's allocations. The query is prepared
/// once per ranking pass instead of once per entry.
fn history_target_matches(target: &str, prepared: &PreparedQuery, scratch: &mut String) -> bool {
    let place = target.trim().trim_matches('"');
    let trimmed = place.trim_end_matches(['\\', '/']);
    let (parent, file_name) = trimmed
        .rsplit_once(['\\', '/'])
        .map_or(("", trimmed), |(parent, name)| (parent, name));
    let parent_name = parent.rsplit(['\\', '/']).next().unwrap_or(parent);
    (!file_name.is_empty() && prepared.matches(file_name, scratch))
        || (!parent_name.is_empty() && prepared.matches(parent_name, scratch))
}

#[cfg(test)]
fn history_candidate_matches(result: &SearchResult, query: &str) -> bool {
    let prepared = PreparedQuery::new(query);
    let mut scratch = String::new();
    if prepared.matches(&result.title, &mut scratch) {
        return true;
    }
    result
        .target
        .as_deref()
        .is_some_and(|target| history_target_matches(target, &prepared, &mut scratch))
}

/// History-backed file candidates: pinned files, the file remembered for this
/// query, and launch-history entries that apply to the active ranking mode.
/// Paths come only from the validated cache; existence is checked off the UI
/// thread by the background worker.
fn collect_history_files(
    query: &str,
    settings: Option<&Settings>,
    cache: Option<&PathCache>,
) -> Vec<SearchResult> {
    let (Some(settings), Some(cache)) = (settings, cache) else {
        return Vec::new();
    };
    if !is_ordinary_history_query(query) {
        return Vec::new();
    }
    let mut targets = Vec::<String>::new();
    let mut push = |target: &str| {
        let target = target.trim();
        if !target.is_empty() {
            targets.push(target.to_owned());
        }
    };
    for entry in &settings.priority_entries {
        if entry.id.starts_with("file:") {
            push(&entry.target);
        }
    }
    if settings.remember_query_picks {
        if let Some(pick) = settings.file_pick_for(query) {
            push(&pick.target);
        }
    }
    if settings.remember_query_picks {
        if let Some(id) = settings.history_selection_for(query) {
            if let Some(path) = id.strip_prefix("file:") {
                if is_application_path(path) {
                    push(path);
                }
            }
        }
    }
    // Both frequency switches off means no launch-count entry can inject a row:
    // skip the whole scan instead of classifying every stored target.
    if settings.prioritize_frequent_apps || settings.prioritize_frequent_files {
        for (id, entry) in &settings.launch_counts {
            if !id.starts_with("file:") {
                continue;
            }
            let Some(target) = entry.target.as_deref() else {
                continue;
            };
            let is_app_path = is_application_path(target);
            if (is_app_path && settings.prioritize_frequent_apps)
                || (!is_app_path && settings.prioritize_frequent_files)
            {
                push(target);
            }
        }
    }
    let prepared = PreparedQuery::new(query);
    let mut scratch = String::new();
    let mut seen_paths = HashSet::new();
    let mut rows = Vec::new();
    for target in targets {
        let key = target.to_ascii_lowercase();
        if !seen_paths.insert(key)
            || !history_target_matches(&target, &prepared, &mut scratch)
            || !cache.is_valid(&target)
        {
            continue;
        }
        rows.push(SearchResult::from_existing_path(&target));
    }
    rows
}

/// Whether a commit may hold its snapshot back to spare a typing user a second
/// full-list rebuild.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Publish {
    /// The user is mid-word: a second publish for the query already on screen, or
    /// a snapshot that would collapse the panel, waits for the next quiet tick.
    DeferWhileTyping,
    /// The user acted on the panel, so the visible rows must become the rows for
    /// the text they typed whatever it costs: one repaint before the window hides
    /// is cheaper than launching the previous keystroke's top hit.
    Now,
}

/// The head of a snapshot when it is something the screen does not show on top
/// yet and the user asked for it by name: an installed application, or the place
/// a typed path names. Anything else - a reshuffle, or file results arriving
/// later - is not new information to the user and stays under the typing holds.
fn unseen_head<'a>(
    merged: &'a [SearchResult],
    shown: &[SearchResult],
    query: &str,
) -> Option<&'a str> {
    let head = merged.first()?;
    if !matches!(
        head.source,
        ResultSource::ApplicationCatalog | ResultSource::FileSystem
    ) {
        return None;
    }
    // An expression the calculator answers has to reach the screen with the
    // calculator on top, and that row is still owed by a provider this gate does not
    // wait for. Publishing the application that merely shares its digits would put an
    // unrelated program - `1+1` matches `…-1.10.15…` - under the highlight for the rest
    // of the burst, and Enter in that window would launch it.
    if head.source == ResultSource::ApplicationCatalog && super::builtin_calc::owns_query(query) {
        return None;
    }
    if head.source == ResultSource::ApplicationCatalog {
        // An installed application the user named: when it is not already the
        // row on top of the screen, show it at once. Waiting for the indexer
        // here is what kept `Oracle` on top while a fast `or` -> `ca` was
        // answered with `Orca`, even though the application provider already
        // knew `Orca` was the head two milliseconds after the keystroke.
        return (shown.first().map(|row| row.id.as_str()) != Some(head.id.as_str()))
            .then_some(head.id.as_str());
    }
    (!shown.iter().any(|row| row.id == head.id)).then_some(head.id.as_str())
}

/// True when the calculator answers this text and its own row has not landed yet.
///
/// The calculator is a built-in with no off switch and answers in about a
/// millisecond, so this is bounded rather than a wait on a provider that might be gone.
/// It matters because the completeness gate covers the applications and the indexer, and `1+1` also matches an installed `…-1.10.15…` through the compact
/// matcher: a snapshot published in the gap between those two answers puts an
/// uninstaller under the highlight, and Enter in that gap launches it.
fn calculator_owed(providers: &ProviderResults, query: &str) -> bool {
    super::builtin_calc::owns_query(query)
        && !providers
            .plugins
            .iter()
            .any(|result| result.id == "builtin:calculator")
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn commit_provider_results(
    providers: &mut ProviderResults,
    query: &str,
    priorities: &[String],
    selected_id: Signal<String>,
    selected_index: Signal<usize>,
    selection_touched: Signal<bool>,
    results: Signal<Vec<SearchResult>>,
    history_mode: Signal<bool>,
    publish: Publish,
) -> bool {
    if history_mode.get() {
        // The Ctrl+H list owns the visible rows. Publishing here would swap the
        // history rows out from under the arrow keys while the user is still
        // navigating them, so only record that the screen no longer matches this
        // query: the providers keep their data and the next key handler
        // republishes it once history mode ends. A publish is owed when that
        // happens even if the query text is recalled unchanged, so the tick
        // still has a reason to republish.
        providers.pending_publish = true;
        providers.published_query.clear();
        providers.published_file_baseline = None;
        return false;
    }
    if publish == Publish::DeferWhileTyping && providers.plugins_pending {
        // A keyword query is owed its built-in plugin rows; queue this snapshot
        // rather than painting the core half and repainting the whole list when
        // the plugin answer lands. This intentionally supersedes the
        // `unseen_head` escape below for keyword queries: one calm publish
        // outweighs a mid-burst jump that would repaint the list anyway. The
        // worker is dispatched on the keystroke, so the wait is normally one
        // round trip; `Publish::Now` bypasses the gate because the user acted
        // on the panel and needs the typed query's rows at once.
        providers.pending_publish = true;
        super::paint_trace::note("list-owed-plugins", &format!("query={query}"));
        return false;
    }
    let merged = providers.merged(query, priorities);
    let shown = results.get();
    let defer = publish == Publish::DeferWhileTyping;
    let hold = defer && providers.typing_active && !providers.everything_local_exact;
    // Both holds below exist to stop the panel rebuilding the same rows twice for
    // one keystroke, or collapsing to a shorter list for a frame. Neither is a
    // reason to hide a result the user has not seen yet: the applications provider
    // knows an installed game about ten milliseconds after the letter that names it,
    // and waiting for the file provider to answer as well is what made a fast typist
    // think the search had not caught up.
    // While the filesystem still owes its probe, the exact place a typed path
    // names has not landed yet: an application that happens to share the text
    // must not jump ahead of it. The escape below only exists for providers
    // that already answered, so the owed probe closes it.
    //
    // A pinned row the user recalled has to survive the escape as well. A
    // snapshot built while the indexer is still owed may not contain that row
    // at all, and publishing it would make the reconciliation below replace
    // the pinned id with the head row - Enter would then launch the application
    // instead of the row the user chose. Wait for the complete snapshot instead.
    let pinned_row_missing = selection_touched.get()
        && !selected_id.get().is_empty()
        && !merged.iter().any(|row| row.id == selected_id.get());
    let new_head = if providers.path_probe_pending || pinned_row_missing {
        None
    } else {
        unseen_head(&merged, &shown, query)
    };
    if let Some(head) = new_head {
        // Recorded whether or not the user happens to be typing, because the note is
        // how the shorter publish this predicate allows is told apart from the
        // collapse the last hold below exists to prevent. Before a pause the escape
        // is what lets the write through; after one the write happens either way, and
        // a reader of the trace still has to be able to see which rule it was.
        super::paint_trace::note(
            "list-new-head",
            &format!(
                "query={query} head={head} rows={} shown={}",
                merged.len(),
                shown.len()
            ),
        );
    } else if calculator_owed(providers, query) {
        // A query the calculator answers is not answered until the calculator's row is
        // in it. This hold does not wait for the typing to pause: the answer is a
        // millisecond away, and waiting for the pause would put a program that merely
        // shares the query's digits on screen for a quarter of a second. The quiet tick
        // is still the backstop, so a row that never arrives cannot strand the panel.
        providers.pending_publish = true;
        super::paint_trace::note(
            "list-owed-calculator",
            &format!("query={query} rows={} shown={}", merged.len(), shown.len()),
        );
        return false;
    } else if defer && !providers.core_ready() {
        // The applications half answered, but a provider this query still owes
        // (the indexer, or a path probe) has not: the snapshot has nothing new
        // on top, and publishing it alone would rebuild the rows twice for one
        // keystroke. The owed answer publishes it; the quiet tick is the
        // backstop, and the unseen-head escape above already ran.
        providers.pending_publish = true;
        super::paint_trace::note(
            "list-deferred",
            &format!("query={query} rows={} owed=core", merged.len()),
        );
        return false;
    } else if (pinned_row_missing
        && (!providers.snapshot_is_complete()
            || providers.slow_plugins_pending
            || providers.slow_native_plugins_pending))
        || (providers.path_probe_pending && !providers.snapshot_is_complete())
    {
        // Two snapshots must wait for the provider that still owes them even
        // when the user acted on the panel (`Publish::Now`):
        //
        // - A recalled query with a pinned row: publishing a partial snapshot
        //   would drop the pinned row and overwrite the remembered selection
        //   with the head - Enter would launch the wrong row. The debounced
        //   plugin answer is owed too, because the pin may be a plugin row.
        // - A typed path whose probe is still pending: an application that
        //   happens to share the text must not jump ahead of the exact place
        //   the user named.
        //
        // The key handler consumes the acting key when the settle does not
        // publish, so nothing acts on a list that lacks the owed row. The
        // complete snapshot (or the provider's own budget) releases the hold.
        let owed = if pinned_row_missing { "pinned" } else { "path" };
        providers.pending_publish = true;
        super::paint_trace::note(
            "list-deferred",
            &format!("query={query} rows={} owed={owed}", merged.len()),
        );
        return false;
    } else if hold && providers.published_query == query && providers.published_providers {
        // This keystroke is already on screen and the user is still typing. A
        // second publish for the same query would rebuild every row again - the
        // visible full-list flash - so the snapshot waits in the provider vectors
        // and the next quiet tick publishes it once.
        providers.pending_publish = true;
        super::paint_trace::note(
            "list-deferred",
            &format!("query={query} rows={}", merged.len()),
        );
        return false;
    } else if defer && merged.len() < shown.len() && !providers.snapshot_is_complete() {
        // A snapshot smaller than the list already on screen would collapse the panel
        // to one or two rows for a frame and refill it later - the flash reproduced
        // by typing a letter and deleting it again.
        //
        // What is owed decides this, and how long the user has been typing does not.
        // A pause says the word is finished; it says nothing about whether the file
        // provider has answered, and a path query leaves this hold the only thing
        // between the panel and the flash for as long as the indexer takes. The
        // release belongs to the provider, and every provider that can be owed here
        // already has its own bound: the probe gives up after
        // `PATH_PROBE_PUBLISH_GATE_MS`, the file provider answers within its own
        // query timeout whether or not it found anything, and the applications
        // scan is local. So the answer arrives, the snapshot is complete, this hold
        // ends by itself, and nothing is left showing an older query's rows - which
        // is what the quiet tick used to be for. It still publishes everything else
        // it holds: a snapshot deferred above lands on it, and a user who acts on
        // the panel settles it at once.
        //
        // Do not credit this query as published: the key handler must still be able
        // to resolve Enter against the text the user actually typed.
        providers.pending_publish = true;
        super::paint_trace::note(
            "list-shrunk",
            &format!("query={query} rows={} shown={}", merged.len(), shown.len()),
        );
        return false;
    }
    providers.pending_publish = false;
    let baseline = capture_file_baseline(providers, query);
    providers.published_file_baseline = Some(baseline);
    providers.published_query = query.to_owned();
    providers.published_providers = true;
    // distinctUntilChanged: an identical snapshot must not rebuild the row
    // tree or jump the highlight, so write each signal only when its value
    // would actually change. Element and order both matter: a reorder alone
    // still needs a publish.
    let first_id = merged
        .first()
        .map(|result| result.id.clone())
        .unwrap_or_default();
    if !selection_touched.get() {
        if selected_index.get() != 0 {
            selected_index.set(0);
        }
        if selected_id.get() != first_id {
            selected_id.set(first_id.clone());
        }
    } else if let Some(position) = merged
        .iter()
        .position(|result| result.id == selected_id.get())
    {
        // A recalled row is chosen by id, so keep the index pointing at it: the
        // viewport and Enter must agree with what the highlight shows.
        if selected_index.get() != position {
            selected_index.set(position);
        }
    } else {
        // The remembered id is gone - a provider dropped it or the list was
        // truncated. Follow the clamped index instead of leaving a highlight
        // that matches no visible row.
        let index = if merged.is_empty() {
            0
        } else {
            selected_index.get().min(merged.len() - 1)
        };
        if selected_index.get() != index {
            selected_index.set(index);
        }
        let id = merged
            .get(index)
            .map(|result| result.id.clone())
            .unwrap_or_default();
        if selected_id.get() != id {
            selected_id.set(id);
        }
    }
    let merged_len = merged.len();
    if merged != results.get() {
        super::paint_trace::note(
            "list-write",
            &format!(
                "query={query} rows={} shown={} complete={} head={} selected={}@{}",
                merged.len(),
                results.get().len(),
                providers.snapshot_is_complete() as u8,
                first_id,
                selected_id.get(),
                selected_index.get()
            ),
        );
        super::shell_icon_cache::shell_icon_worker().begin_result_list();
        results.set(merged);
    }
    if super::paint_trace::enabled() {
        let ev_paths = providers
            .everything
            .iter()
            .map(|r| r.target.clone().unwrap_or_default())
            .collect::<Vec<_>>()
            .join("|");
        super::paint_trace::note(
            "publish-done",
            &format!("query={query} rows={merged_len} ev_paths={ev_paths}"),
        );
    }
    true
}

/// The saved-priority ids a query's rows can be boosted by, including the
/// canonical application key for a priority recorded against a different shell
/// view of the same app.
fn priority_ids(priorities: Signal<Vec<PriorityEntry>>) -> Vec<String> {
    priorities
        .get()
        .into_iter()
        .flat_map(|entry| {
            let mut ids = vec![entry.id];
            if let Some(canonical_id) = canonical_application_id(&entry.target) {
                ids.push(canonical_id);
            }
            ids
        })
        .collect::<Vec<_>>()
}

/// The rows that belong to `query` from whatever the providers have returned so far.
fn merged_for(
    providers: &Rc<RefCell<ProviderResults>>,
    query: Signal<String>,
    priorities: Signal<Vec<PriorityEntry>>,
) -> Vec<SearchResult> {
    providers
        .borrow()
        .merged(&query.get(), &priority_ids(priorities))
}

/// Publish the snapshot for `query` because the user acted on the panel: the rows
/// on screen still belong to an earlier keystroke, and Enter must not launch that
/// keystroke's top hit.
#[allow(clippy::too_many_arguments)]
pub(crate) fn settle_results_for_query(
    providers: &Rc<RefCell<ProviderResults>>,
    query: Signal<String>,
    priorities: Signal<Vec<PriorityEntry>>,
    selected_id: Signal<String>,
    selected_index: Signal<usize>,
    selection_touched: Signal<bool>,
    results: Signal<Vec<SearchResult>>,
    history_mode: Signal<bool>,
) {
    let value = query.get();
    let priority_ids = priority_ids(priorities);
    let mut providers = providers.borrow_mut();
    commit_provider_results(
        &mut providers,
        &value,
        &priority_ids,
        selected_id,
        selected_index,
        selection_touched,
        results,
        history_mode,
        Publish::Now,
    );
}

/// A keystroke that edits the field ends the navigation the user did on the
/// previous query's rows.
///
/// A recall from the history pins the highlight to the row that query last opened
/// (`selection_touched` plus its id), and every later commit keeps honouring that
/// pin - so without this the top hit is never selected again and the highlight sits
/// on a middle row of unrelated results until the field is emptied. Returns whether
/// the viewport has to follow the moved highlight.
pub(crate) fn reset_selection_after_edit(
    selection_touched: Signal<bool>,
    selected_index: Signal<usize>,
    selected_id: Signal<String>,
    results: Signal<Vec<SearchResult>>,
) -> bool {
    if !selection_touched.get() {
        return false;
    }
    selection_touched.set(false);
    let top_id = results
        .get()
        .first()
        .map(|result| result.id.clone())
        .unwrap_or_default();
    let index_moves = selected_index.get() != 0;
    let id_moves = selected_id.get() != top_id;
    if index_moves {
        selected_index.set(0);
    }
    if id_moves {
        selected_id.set(top_id.clone());
    }
    if index_moves || id_moves {
        super::paint_trace::note(
            "select",
            &format!(
                "id={top_id} rows={} index={}",
                results.get().len(),
                selected_index.get()
            ),
        );
    }
    index_moves || id_moves
}

pub(crate) fn refresh_merged_results(
    providers: &Rc<RefCell<ProviderResults>>,
    query: Signal<String>,
    priorities: Signal<Vec<PriorityEntry>>,
    results: Signal<Vec<SearchResult>>,
) {
    let merged = merged_for(providers, query, priorities);
    let blank = merged.is_empty();
    if merged.len() < results.get().len() && (blank || !providers.borrow().snapshot_is_complete()) {
        // The providers were just reset for a new keystroke and answer one by one.
        // Rebuilding from a half-filled snapshot is what collapsed the panel to a
        // single row between two keystrokes, so leave the fuller list on screen.
        super::paint_trace::note(
            "list-kept",
            &format!(
                "query={} rows={} shown={}",
                query.get(),
                merged.len(),
                results.get().len()
            ),
        );
        return;
    }
    // This is a publish too: recording it keeps a later keystroke from treating
    // the freshly written list as stale, and it consumes any deferred snapshot.
    super::paint_trace::note(
        "list-write",
        &format!(
            "query={} rows={} shown={} complete=1 via=refresh",
            query.get(),
            merged.len(),
            results.get().len()
        ),
    );
    let mut providers = providers.borrow_mut();
    let baseline = capture_file_baseline(&providers, &query.get());
    providers.published_file_baseline = Some(baseline);
    providers.published_query = query.get();
    providers.pending_publish = false;
    drop(providers);
    super::shell_icon_cache::shell_icon_worker().begin_result_list();
    results.set(merged);
}

#[cfg(test)]
mod tests {
    use super::*;
    use flux_core::{ResultKind, ResultSource};

    fn application_row(id: &str, title: &str) -> SearchResult {
        SearchResult {
            id: id.to_owned(),
            title: title.to_owned(),
            subtitle: String::from("Application • Start Menu"),
            kind: ResultKind::Application,
            source: ResultSource::ApplicationCatalog,
            target: None,
        }
    }

    #[test]
    fn an_expression_the_calculator_owns_never_borrows_the_unseen_head_escape() {
        // `1+1` matches `…-1.10.15…` through the compact matcher, so the application
        // half of the answer is ready first. Publishing it now would leave an
        // uninstaller under the highlight until the calculator's own row arrives.
        let merged = vec![application_row(
            "application:uninstall",
            "Uninstall 3D SDK 1.10.15",
        )];
        assert_eq!(
            unseen_head(&merged, &[], "1+1"),
            None,
            "the calculator's row is still owed, so the head waits for it"
        );
        assert_eq!(
            unseen_head(&merged, &[], "2026-08"),
            None,
            "a date-like query is an expression too, and the test above covers both"
        );
        assert_eq!(
            unseen_head(&merged, &[], "3d sdk"),
            Some("application:uninstall"),
            "an ordinary word still gets the escape, which is what the fast typist needs"
        );
        assert_eq!(
            unseen_head(
                &merged,
                &[application_row("application:uninstall", "Uninstall")],
                "3d sdk"
            ),
            None,
            "a row the screen already shows is not new information"
        );
    }

    #[test]
    fn an_owed_probe_holds_the_snapshot_and_its_answer_releases_it() {
        let mut providers = ProviderResults::default();
        providers.reset(4, Vec::new(), true);
        providers.applications_ready = true;
        providers.expect_path_probe(1_000);

        assert!(
            !providers.core_ready(),
            "the filesystem owes rows, so no provider may commit yet"
        );
        assert!(
            !providers.snapshot_is_complete(),
            "a snapshot missing the owed probe is not complete"
        );

        providers.answer_path_probe(vec![SearchResult::from_existing_path(r"C:\Tools\cmd")]);

        assert!(
            providers.core_ready(),
            "a confirmed place is actionable without the file provider"
        );
        assert!(
            !providers.snapshot_is_complete(),
            "the indexer still owes this query"
        );

        providers.everything_ready = true;
        assert!(
            providers.snapshot_is_complete(),
            "the answer is what ends the hold, not a pause"
        );
    }

    #[test]
    fn a_spent_budget_opens_the_gate_once_and_never_again() {
        let mut providers = ProviderResults::default();
        providers.reset(4, Vec::new(), true);
        providers.applications_ready = true;
        providers.expect_path_probe(1_000);

        assert!(!providers.path_probe_budget_spent(1_059));
        assert!(providers.path_probe_budget_spent(1_060));
        assert!(
            !providers.path_probe_pending,
            "the gate opens on the tick's own clock, with no rows owed anymore"
        );
        assert!(
            !providers.path_probe_budget_spent(9_000),
            "and it opens once, never again for this generation"
        );
    }

    #[test]
    fn a_reset_forgets_the_probe_it_replaced() {
        let mut providers = ProviderResults::default();
        providers.reset(4, Vec::new(), true);
        providers.expect_path_probe(1_000);
        providers.answer_path_probe(vec![SearchResult::from_existing_path(r"C:\Tools\cmd")]);

        providers.reset(5, Vec::new(), true);

        assert!(providers.path_hits.is_empty());
        assert!(
            !providers.path_probe_pending,
            "the new keystroke has to ask again before anything waits for it"
        );
    }

    #[test]
    fn the_probe_spelling_of_a_place_wins_the_merge() {
        let mut providers = ProviderResults::default();
        providers.reset(4, Vec::new(), true);
        providers.path_hits = vec![SearchResult::from_existing_path(r"C:\Tools\cmd")];
        // The indexer spells the same folder its own way, which is a different id.
        providers.everything = vec![SearchResult::file(
            String::from(r"c:\tools\CMD"),
            String::from("CMD"),
            String::from(r"c:\tools"),
        )];

        let merged = providers.merged(r"c:\tools\cmd", &[]);

        assert_eq!(merged.len(), 1, "one place is one row");
        assert_eq!(
            merged[0].source,
            ResultSource::FileSystem,
            "the probe is chained first, so its spelling of what the user typed wins"
        );
    }

    #[test]
    fn a_filesystem_head_is_new_information_even_while_typing() {
        let place = SearchResult::from_existing_path(r"C:\Tools\cmd");
        let merged = vec![place.clone()];
        assert_eq!(
            unseen_head(&merged, &[], r"c:\tools\cmd"),
            Some(place.id.as_str()),
            "the exact place escapes the typing hold, or it only lands on the quiet tick"
        );
        assert_eq!(
            unseen_head(&merged, std::slice::from_ref(&place), r"c:\tools\cmd"),
            None,
            "a row the screen already shows is not new information"
        );
    }

    #[test]
    fn a_query_the_calculator_answers_waits_for_the_calculator_row() {
        use windui::signal::signal;

        let app = application_row("application:uninstall", "Uninstall P...3D SDK 1.10.15");
        let calculator = SearchResult {
            id: String::from("builtin:calculator"),
            title: String::from("= 2"),
            subtitle: String::from("Calculator • 1+1"),
            kind: ResultKind::Placeholder,
            source: ResultSource::Plugin,
            target: None,
        };
        let mut providers = ProviderResults::default();
        // Everything has answered, so nothing in the completeness gate is holding this
        // snapshot: the applications half of `1+1` would be published on its own, and
        // `1+1` matches `…-1.10.15…` through the compact matcher.
        providers.reset(1, Vec::new(), true);
        providers.applications = vec![app.clone()];
        providers.applications_ready = true;
        providers.everything_ready = true;
        providers.typing_active = false;
        let results = signal(vec![app.clone()]);
        let version = results.version();

        commit_provider_results(
            &mut providers,
            "1+1",
            &[],
            signal(String::new()),
            signal(0_usize),
            signal(false),
            results,
            signal(false),
            Publish::DeferWhileTyping,
        );
        assert_eq!(
            results.version(),
            version,
            "an uninstaller must not reach the screen under the highlight while the answer is owed"
        );
        assert!(
            providers.pending_publish,
            "the snapshot waits in the vectors"
        );

        providers.plugins = vec![calculator];
        commit_provider_results(
            &mut providers,
            "1+1",
            &[],
            signal(String::new()),
            signal(0_usize),
            signal(false),
            results,
            signal(false),
            Publish::DeferWhileTyping,
        );
        assert_eq!(
            results.get().first().map(|row| row.id.as_str()),
            Some("builtin:calculator"),
            "one publish, with the calculator on top"
        );
        assert!(!providers.pending_publish);
    }

    #[test]
    fn a_keyword_query_waits_for_plugins_and_paints_the_list_once() {
        use windui::signal::signal;

        let app = application_row("application:chrome", "Chrome");
        let google = SearchResult {
            id: String::from("builtin:google-search"),
            title: String::from("Search Google: тест"),
            subtitle: String::from("Open the Google search in the default browser"),
            kind: ResultKind::Placeholder,
            source: ResultSource::Plugin,
            target: None,
        };
        let mut providers = ProviderResults::default();
        providers.reset(1, Vec::new(), true);
        providers.expect_plugins(1_000);
        providers.applications = vec![app.clone()];
        providers.applications_ready = true;
        providers.everything_ready = true;
        providers.typing_active = false;
        let results = signal(Vec::new());
        let version = results.version();

        // Neither core provider may publish while the plugin answer is owed:
        // publishing the application half first is the full-list repaint seen
        // on every letter of `g "тест"` and `ob ...`.
        commit_provider_results(
            &mut providers,
            "g тест",
            &[],
            signal(String::new()),
            signal(0_usize),
            signal(false),
            results,
            signal(false),
            Publish::DeferWhileTyping,
        );
        assert_eq!(
            results.version(),
            version,
            "the core snapshot waits for the built-in plugin row"
        );
        assert!(!providers.core_ready());
        assert!(!providers.snapshot_is_complete());

        providers.plugins = vec![google.clone()];
        providers.answer_plugins();
        commit_provider_results(
            &mut providers,
            "g тест",
            &[],
            signal(String::new()),
            signal(0_usize),
            signal(false),
            results,
            signal(false),
            Publish::DeferWhileTyping,
        );
        assert_eq!(results.get().len(), 2);
        assert!(
            results
                .get()
                .iter()
                .any(|row| row.id == "builtin:google-search"),
            "the Google row lands in the one published list"
        );
        assert_eq!(results.get()[0].id, "application:chrome");
        assert!(providers.core_ready());
        assert!(providers.snapshot_is_complete());
    }

    #[test]
    fn acting_on_the_panel_settles_a_keyword_query_without_waiting_for_plugins() {
        use std::cell::RefCell;
        use std::rc::Rc;
        use windui::signal::signal;

        let app = application_row("application:chrome", "Chrome");
        let mut providers = ProviderResults::default();
        providers.reset(1, Vec::new(), true);
        providers.expect_plugins(1_000);
        providers.applications = vec![app.clone()];
        providers.applications_ready = true;
        providers.everything_ready = true;
        let providers = Rc::new(RefCell::new(providers));
        let results = signal(Vec::new());
        let selected_id = signal(String::new());
        let selected_index = signal(0_usize);
        let selection_touched = signal(false);

        settle_results_for_query(
            &providers,
            signal(String::from("g тест")),
            signal(Vec::new()),
            selected_id,
            selected_index,
            selection_touched,
            results,
            signal(false),
        );
        assert_eq!(
            results.get(),
            vec![app],
            "Enter must resolve against the typed query rather than wait for a plugin"
        );
        assert!(!providers.borrow().pending_publish);
        assert!(providers.borrow().plugins_pending);
    }

    #[test]
    fn a_stalled_plugin_worker_releases_the_gate_once_and_never_rearms_it() {
        let mut providers = ProviderResults::default();
        providers.reset(4, Vec::new(), true);
        providers.expect_plugins(1_000);
        providers.applications_ready = true;
        providers.everything_ready = true;

        assert!(!providers.core_ready());
        assert!(!providers.plugins_budget_spent(1_449));
        assert!(providers.plugins_budget_spent(1_450));
        assert!(providers.core_ready(), "the bounded wait is over");
        assert!(
            !providers.plugins_budget_spent(9_000),
            "it opens once, never again for this generation"
        );

        providers.expect_plugins(2_000);
        providers.reset(5, Vec::new(), true);
        assert!(
            !providers.plugins_pending,
            "a new keystroke drops the gate it replaced"
        );
    }

    #[test]
    fn an_ordinary_word_keeps_publishing_without_the_calculator() {
        use windui::signal::signal;

        let app = application_row("application:uninstall", "Uninstall 3D SDK 1.10.15");
        let mut providers = ProviderResults::default();
        providers.reset(1, Vec::new(), true);
        providers.applications = vec![app.clone()];
        providers.applications_ready = true;
        providers.everything_ready = true;
        let results = signal(Vec::new());

        commit_provider_results(
            &mut providers,
            "3d sdk",
            &[],
            signal(String::new()),
            signal(0_usize),
            signal(false),
            results,
            signal(false),
            Publish::DeferWhileTyping,
        );
        assert_eq!(
            results.get().len(),
            1,
            "a word with no expression publishes straight away"
        );
        assert!(
            !providers.pending_publish,
            "no expression, nothing to wait for"
        );
    }

    #[test]
    fn pending_non_empty_query_keeps_previous_result_list_visible() {
        assert!(!should_publish_initial_query_results(true, false, false));
        assert!(should_publish_initial_query_results(true, true, false));
        assert!(should_publish_initial_query_results(false, false, false));
    }

    #[test]
    fn the_first_keystroke_replaces_the_home_page_instead_of_revealing_it() {
        // The list is hidden while the field is empty, so its rows are the
        // suggestion menu: "About Flux Launcher" and the other commands. Typing
        // shows the list again, and holding those rows means the first character
        // reveals a menu that answers nothing until the file provider replies.
        assert!(should_publish_initial_query_results(true, false, true));
        // Erasing back to the home page still publishes it.
        assert!(should_publish_initial_query_results(false, false, true));
        // Rows the user typed for are still held, which is the calm half of the rule.
        assert!(!should_publish_initial_query_results(true, false, false));
    }

    #[test]
    fn builtin_only_snapshot_waits_for_apps_commit_when_list_shown() {
        // Even with synchronous built-in results ready, a shown list is left
        // alone: the applications commit lands milliseconds later and swaps
        // once instead of flashing builtins-then-full.
        assert!(!should_publish_initial_query_results(true, false, false));
        assert!(should_publish_initial_query_results(false, true, false));
    }

    #[test]
    fn core_provider_snapshot_waits_for_both_search_providers() {
        let mut providers = ProviderResults::default();
        providers.reset(7, Vec::new(), true);
        assert!(!providers.core_ready());

        providers.applications_ready = true;
        // Held even while the shown list belongs to an earlier keystroke:
        // publishing the applications half means two row-tree rebuilds for this
        // query, one when applications land and one when Everything does.
        providers.published_query = String::from("older-keystroke");
        assert!(!providers.core_ready());

        providers.everything_ready = true;
        assert!(providers.core_ready());
    }

    #[test]
    fn disabled_everything_does_not_delay_application_snapshot() {
        let mut providers = ProviderResults::default();
        providers.reset(8, Vec::new(), false);
        providers.applications_ready = true;
        assert!(providers.core_ready());
    }

    #[test]
    fn commit_records_the_query_the_published_list_belongs_to() {
        use windui::signal::signal;
        let app = SearchResult {
            id: String::from("app:perplexity"),
            title: String::from("Perplexity"),
            subtitle: String::new(),
            kind: ResultKind::Application,
            source: ResultSource::ApplicationCatalog,
            target: None,
        };
        let mut providers = ProviderResults::default();
        providers.reset(1, Vec::new(), false);
        providers.applications = vec![app];
        providers.applications_ready = true;
        // Nothing published yet: a key handler must treat any shown list as
        // belonging to a different query.
        assert!(providers.published_query.is_empty());
        commit_provider_results(
            &mut providers,
            "perp",
            &[],
            signal(String::new()),
            signal(0_usize),
            signal(false),
            signal(Vec::new()),
            signal(false),
            Publish::DeferWhileTyping,
        );
        assert_eq!(providers.published_query, "perp");
    }

    #[test]
    fn history_list_survives_a_provider_commit() {
        use windui::signal::signal;
        let app = SearchResult {
            id: String::from("app:perplexity"),
            title: String::from("Perplexity"),
            subtitle: String::new(),
            kind: ResultKind::Application,
            source: ResultSource::ApplicationCatalog,
            target: None,
        };
        let history_row = SearchResult {
            id: String::from("history:perp"),
            title: String::from("perp"),
            subtitle: String::new(),
            kind: ResultKind::Command,
            source: ResultSource::BuiltIn,
            target: None,
        };
        let mut providers = ProviderResults::default();
        providers.reset(1, Vec::new(), false);
        providers.applications = vec![app];
        providers.applications_ready = true;
        providers.published_query = String::from("perp");
        let results = signal(vec![history_row]);
        let version = results.version();
        let published = commit_provider_results(
            &mut providers,
            "perp",
            &[],
            signal(String::from("history:perp")),
            signal(0_usize),
            signal(false),
            results,
            signal(true),
            Publish::DeferWhileTyping,
        );
        // The rows the arrow keys are walking must not be swapped out mid-list,
        // and the screen must be marked as belonging to no search generation so
        // the real list returns as soon as history mode closes.
        assert!(!published, "the commit did not publish");
        assert_eq!(results.version(), version, "history rows must stay");
        assert!(providers.published_query.is_empty());
        assert!(
            providers.pending_publish,
            "a publish is owed once history mode ends, even if the recalled text is unchanged"
        );
    }

    #[test]
    fn a_second_publish_for_the_same_query_waits_while_the_user_types() {
        use windui::signal::signal;
        let app = SearchResult {
            id: String::from("app:chatgpt"),
            title: String::from("ChatGPT"),
            subtitle: String::from("Application"),
            kind: ResultKind::Application,
            source: ResultSource::ApplicationCatalog,
            target: None,
        };
        let file = SearchResult {
            id: String::from("everything:chatgpt.md"),
            title: String::from("chatgpt.md"),
            subtitle: String::from("Documents"),
            kind: ResultKind::File,
            source: ResultSource::Everything,
            target: Some(String::from("C:\\Docs\\chatgpt.md")),
        };
        let mut providers = ProviderResults::default();
        providers.reset(1, Vec::new(), true);
        providers.applications = vec![app.clone()];
        providers.applications_ready = true;
        // The keystroke is already on screen with the application snapshot.
        providers.published_query = String::from("chatgpt");
        providers.published_providers = true;
        let results = signal(vec![app]);
        let version = results.version();
        commit_provider_results(
            &mut providers,
            "chatgpt",
            &[],
            signal(String::new()),
            signal(0_usize),
            signal(false),
            results,
            signal(false),
            Publish::DeferWhileTyping,
        );
        assert_eq!(
            results.version(),
            version,
            "the row tree must not be rebuilt a second time for one keystroke"
        );
        assert!(providers.pending_publish, "the file rows stay queued");

        // The quiet tick clears the typing flag, and the same commit now lands.
        providers.typing_active = false;
        providers.everything = vec![file];
        providers.everything_ready = true;
        commit_provider_results(
            &mut providers,
            "chatgpt",
            &[],
            signal(String::new()),
            signal(0_usize),
            signal(false),
            results,
            signal(false),
            Publish::DeferWhileTyping,
        );
        assert_ne!(
            results.version(),
            version,
            "the queued snapshot is published"
        );
        assert!(!providers.pending_publish);
    }

    #[test]
    fn a_builtin_only_publish_does_not_hold_back_the_first_provider_results() {
        use windui::signal::signal;
        let command = SearchResult {
            id: String::from("system:clear"),
            title: String::from("Clear"),
            subtitle: String::new(),
            kind: ResultKind::Command,
            source: ResultSource::BuiltIn,
            target: None,
        };
        let app = SearchResult {
            id: String::from("app:chatgpt"),
            title: String::from("ChatGPT"),
            subtitle: String::from("Application"),
            kind: ResultKind::Application,
            source: ResultSource::ApplicationCatalog,
            target: None,
        };
        let mut providers = ProviderResults::default();
        providers.reset(5, vec![command.clone()], true);
        providers.applications = vec![app];
        providers.applications_ready = true;
        // The tick published the built-in list for this very keystroke, which is
        // what the list looked like after a prefix that returned nothing.
        providers.published_query = String::from("chatgpt");
        providers.published_providers = false;
        providers.typing_active = true;
        let results = signal(vec![command]);
        let version = results.version();
        commit_provider_results(
            &mut providers,
            "chatgpt",
            &[],
            signal(String::new()),
            signal(0_usize),
            signal(false),
            results,
            signal(false),
            Publish::DeferWhileTyping,
        );
        assert_ne!(
            results.version(),
            version,
            "real results must appear on this keystroke, not after a pause"
        );
        assert!(providers.published_providers);
        assert!(!providers.pending_publish);
    }

    #[test]
    fn the_first_snapshot_of_a_generation_publishes_even_mid_typing() {
        use windui::signal::signal;
        let app = SearchResult {
            id: String::from("app:chatgpt"),
            title: String::from("ChatGPT"),
            subtitle: String::from("Application"),
            kind: ResultKind::Application,
            source: ResultSource::ApplicationCatalog,
            target: None,
        };
        let mut providers = ProviderResults::default();
        providers.reset(2, Vec::new(), true);
        providers.applications = vec![app.clone()];
        providers.applications_ready = true;
        providers.published_query = String::from("chatgp");
        providers.typing_active = true;
        let results = signal(Vec::new());
        let version = results.version();
        commit_provider_results(
            &mut providers,
            "chatgpt",
            &[],
            signal(String::new()),
            signal(0_usize),
            signal(false),
            results,
            signal(false),
            Publish::DeferWhileTyping,
        );
        assert_ne!(
            results.version(),
            version,
            "the new keystroke must show at once"
        );
        assert_eq!(providers.published_query, "chatgpt");
    }

    fn file_row(id: &str) -> SearchResult {
        SearchResult {
            id: String::from(id),
            title: String::from(id),
            subtitle: String::from("Documents"),
            kind: ResultKind::File,
            source: ResultSource::Everything,
            target: None,
        }
    }

    #[test]
    fn an_unseen_application_head_reaches_the_screen_without_the_file_provider() {
        use windui::signal::signal;
        let mut providers = ProviderResults::default();
        providers.reset(2, Vec::new(), true);
        providers.applications = vec![row("application:counter-strike")];
        providers.applications_ready = true;
        // Still typing, and the screen holds the previous, longer snapshot.
        providers.published_query = String::from("cou");
        providers.typing_active = true;
        let results = signal(
            (0..12)
                .map(|i| file_row(&format!("everything:old-{i}")))
                .collect(),
        );
        let version = results.version();
        commit_provider_results(
            &mut providers,
            "counter",
            &[],
            signal(String::new()),
            signal(0_usize),
            signal(false),
            results,
            signal(false),
            Publish::DeferWhileTyping,
        );
        assert_ne!(
            results.version(),
            version,
            "the game must not wait for files"
        );
        assert_eq!(results.get().len(), 1);
        assert_eq!(results.get()[0].id, "application:counter-strike");
    }

    #[test]
    fn an_application_that_becomes_the_head_reaches_the_screen_while_files_are_owed() {
        use windui::signal::signal;
        let oracle = application_row("application:oracle", "Oracle");
        let orca = application_row("application:orca", "Orca");
        let mut providers = ProviderResults::default();
        providers.reset(3, Vec::new(), true);
        providers.applications = vec![orca.clone()];
        providers.applications_ready = true;
        // The indexer still owes `orca`, and the screen holds the `or` list with
        // Oracle on top and Orca already somewhere further down.
        providers.published_query = String::from("or");
        providers.published_providers = true;
        providers.typing_active = true;
        let mut shown = vec![oracle.clone(), orca.clone()];
        shown.extend((0..10).map(|i| file_row(&format!("everything:or-{i}"))));
        let results = signal(shown);
        let version = results.version();
        let published = commit_provider_results(
            &mut providers,
            "orca",
            &[],
            signal(String::new()),
            signal(0_usize),
            signal(false),
            results,
            signal(false),
            Publish::DeferWhileTyping,
        );
        assert!(
            published,
            "the escape is a publish: the screen now holds Orca on top"
        );
        assert_ne!(
            results.version(),
            version,
            "Orca must reach the top of the screen before the indexer answers"
        );
        assert_eq!(results.get().len(), 1);
        assert_eq!(results.get()[0].id, "application:orca");
    }

    #[test]
    fn an_unchanged_application_head_still_waits_for_the_indexer() {
        use windui::signal::signal;
        let orca = application_row("application:orca", "Orca");
        let mut providers = ProviderResults::default();
        providers.reset(4, Vec::new(), true);
        providers.applications = vec![orca.clone()];
        providers.applications_ready = true;
        // The indexer still owes `orca`; the typing pause already happened, so
        // neither the typing hold nor the shrink hold applies, and the screen
        // already shows the head this snapshot has. The commit must still wait
        // for the owed provider instead of publishing the applications half.
        providers.published_query = String::from("or");
        providers.published_providers = true;
        providers.typing_active = false;
        let results = signal(vec![orca]);
        let version = results.version();
        let published = commit_provider_results(
            &mut providers,
            "orca",
            &[],
            signal(String::new()),
            signal(0_usize),
            signal(false),
            results,
            signal(false),
            Publish::DeferWhileTyping,
        );
        assert!(
            !published,
            "the applications half must not publish while the indexer owes this query"
        );
        assert_eq!(
            results.version(),
            version,
            "an unchanged head is not worth a row-tree rebuild"
        );
        assert_eq!(
            providers.published_query, "or",
            "the screen still belongs to the earlier query, so the key handler keeps settling it"
        );
        assert!(
            providers.pending_publish,
            "the snapshot waits in the vectors for the indexer's answer"
        );
    }

    #[test]
    fn a_pinned_row_keeps_the_application_head_from_escaping() {
        use windui::signal::signal;
        let orca = application_row("application:orca", "Orca");
        let pinned = file_row("everything:recalled-file");
        let mut providers = ProviderResults::default();
        providers.reset(7, Vec::new(), true);
        providers.applications = vec![orca];
        providers.applications_ready = true;
        // A recalled query pinned the highlight to a file row. The indexer
        // still owes this query, so the applications-only snapshot does not
        // contain that row; publishing it would replace the pinned id with the
        // application head and Enter would launch the wrong row.
        providers.published_query = String::from("orca");
        providers.published_providers = true;
        providers.typing_active = true;
        let results = signal(vec![pinned]);
        let version = results.version();
        let selected_id = signal(String::from("everything:recalled-file"));
        let published = commit_provider_results(
            &mut providers,
            "orca",
            &[],
            selected_id,
            signal(0_usize),
            signal(true),
            results,
            signal(false),
            Publish::DeferWhileTyping,
        );
        assert!(!published, "the escape must wait for the pinned row");
        assert_eq!(results.version(), version);
        assert_eq!(
            selected_id.get(),
            "everything:recalled-file",
            "the remembered selection must survive the applications commit"
        );
        assert!(providers.pending_publish);
    }

    #[test]
    fn a_pinned_row_waits_for_the_indexer_even_when_built_in_rows_make_the_core_ready() {
        use windui::signal::signal;
        let charmap = SearchResult {
            id: String::from("system:charmap"),
            title: String::from("Character Map"),
            subtitle: String::from("Windows System"),
            kind: ResultKind::Command,
            source: ResultSource::BuiltIn,
            target: Some(String::from("charmap.exe")),
        };
        let pinned = file_row("everything:recalled-file");
        let mut providers = ProviderResults::default();
        // Built-in rows make `core_ready()` pass while the indexer still owes
        // the pinned row, and the typing pause already happened.
        providers.reset(8, vec![charmap], true);
        providers.applications = vec![application_row("application:orca", "Orca")];
        providers.applications_ready = true;
        providers.published_query = String::from("or");
        providers.published_providers = true;
        providers.typing_active = false;
        let results = signal(vec![pinned.clone(), file_row("everything:old")]);
        let version = results.version();
        let selected_id = signal(String::from("everything:recalled-file"));
        let published = commit_provider_results(
            &mut providers,
            "orca",
            &[],
            selected_id,
            signal(0_usize),
            signal(true),
            results,
            signal(false),
            Publish::DeferWhileTyping,
        );
        assert!(
            !published,
            "a partial snapshot without the pinned row must not replace the list"
        );
        assert_eq!(results.version(), version);
        assert_eq!(
            selected_id.get(),
            "everything:recalled-file",
            "the remembered selection must survive a core-ready partial snapshot"
        );
        assert!(providers.pending_publish);

        // The indexer answers with the pinned row: the snapshot is complete
        // now, the hold releases and the pinned selection stays on the row.
        providers.everything = vec![pinned];
        providers.everything_ready = true;
        let published = commit_provider_results(
            &mut providers,
            "orca",
            &[],
            selected_id,
            signal(0_usize),
            signal(true),
            results,
            signal(false),
            Publish::DeferWhileTyping,
        );
        assert!(published, "the complete snapshot publishes");
        assert_eq!(
            selected_id.get(),
            "everything:recalled-file",
            "the pinned row is in the list again and keeps the highlight"
        );
        assert!(!providers.pending_publish);
    }

    #[test]
    fn a_touched_selection_without_an_id_does_not_hold_the_escape() {
        use windui::signal::signal;
        let oracle = application_row("application:oracle", "Oracle");
        let orca = application_row("application:orca", "Orca");
        let mut providers = ProviderResults::default();
        providers.reset(9, Vec::new(), true);
        providers.applications = vec![orca];
        providers.applications_ready = true;
        providers.published_query = String::from("or");
        providers.published_providers = true;
        providers.typing_active = true;
        let results = signal(vec![oracle]);
        let published = commit_provider_results(
            &mut providers,
            "orca",
            &[],
            signal(String::new()),
            signal(0_usize),
            signal(true),
            results,
            signal(false),
            Publish::DeferWhileTyping,
        );
        assert!(
            published,
            "a touched selection without an id is no pin and must not block the head"
        );
        assert_eq!(results.get()[0].id, "application:orca");
    }

    #[test]
    fn acting_on_a_pinned_panel_waits_for_the_pinned_row() {
        use std::cell::RefCell;
        use std::rc::Rc;
        use windui::signal::signal;
        let pinned = file_row("everything:recalled-file");
        let orca = application_row("application:orca", "Orca");
        let mut providers = ProviderResults::default();
        providers.reset(10, Vec::new(), true);
        providers.applications = vec![orca];
        providers.applications_ready = true;
        // Ctrl+H cleared the published query; the user recalled the query with
        // its remembered row pinned and pressed Enter before the indexer
        // answered. `Publish::Now` must not swap the pin for the head row.
        let providers = Rc::new(RefCell::new(providers));
        let results = signal(vec![pinned]);
        let version = results.version();
        let selected_id = signal(String::from("everything:recalled-file"));
        settle_results_for_query(
            &providers,
            signal(String::from("orca")),
            signal(Vec::new()),
            selected_id,
            signal(0_usize),
            signal(true),
            results,
            signal(false),
        );
        assert_eq!(
            results.version(),
            version,
            "the partial snapshot must not replace the pinned list"
        );
        assert_eq!(
            selected_id.get(),
            "everything:recalled-file",
            "the remembered selection must survive a settle that lacks its row"
        );
        assert!(providers.borrow().pending_publish);
    }

    #[test]
    fn acting_on_a_path_query_waits_for_the_probe() {
        use std::cell::RefCell;
        use std::rc::Rc;
        use windui::signal::signal;
        let mut providers = ProviderResults::default();
        providers.reset(11, Vec::new(), true);
        providers.applications = vec![application_row("application:cmd", "Command Prompt")];
        providers.applications_ready = true;
        providers.expect_path_probe(1_000);
        let providers = Rc::new(RefCell::new(providers));
        let results = signal(vec![file_row("everything:old-place")]);
        let version = results.version();
        settle_results_for_query(
            &providers,
            signal(String::from(r"c:\tools\cmd")),
            signal(Vec::new()),
            signal(String::new()),
            signal(0_usize),
            signal(false),
            results,
            signal(false),
        );
        assert_eq!(
            results.version(),
            version,
            "the exact place must land before any application that shares the text"
        );
        assert!(providers.borrow().published_query.is_empty());
        assert!(providers.borrow().pending_publish);
    }

    #[test]
    fn a_pinned_plugin_row_waits_for_the_slow_plugin_answer() {
        use windui::signal::signal;
        let plugin_row = SearchResult {
            id: String::from("plugin:orca-note"),
            title: String::from("Orca note"),
            subtitle: String::from("Flow plugin"),
            kind: ResultKind::Placeholder,
            source: ResultSource::Plugin,
            target: None,
        };
        // Both debounced providers (Flow plugins and native plugins) can owe a
        // pinned row; each flag must hold the publish until its answer lands.
        for (slow_plugins, slow_native) in [(true, false), (false, true)] {
            let mut providers = ProviderResults::default();
            providers.reset(12, Vec::new(), true);
            providers.applications = vec![application_row("application:orca", "Orca")];
            providers.applications_ready = true;
            // The indexer and applications have answered, so the snapshot looks
            // complete, but the debounced plugin request for this generation has
            // not been answered yet and the pin names a plugin row.
            providers.everything_ready = true;
            providers.slow_plugins_pending = slow_plugins;
            providers.slow_native_plugins_pending = slow_native;
            providers.published_query = String::from("or");
            providers.published_providers = true;
            providers.typing_active = false;
            let results = signal(vec![file_row("everything:old")]);
            let selected_id = signal(String::from("plugin:orca-note"));
            let published = commit_provider_results(
                &mut providers,
                "orca",
                &[],
                selected_id,
                signal(0_usize),
                signal(true),
                results,
                signal(false),
                Publish::DeferWhileTyping,
            );
            assert!(
                !published,
                "the slow plugin answer is still owed for the pinned row (plugins={slow_plugins} native={slow_native})"
            );
            assert_eq!(selected_id.get(), "plugin:orca-note");
            assert!(providers.pending_publish);

            if slow_plugins {
                providers.plugins = vec![plugin_row.clone()];
            } else {
                providers.native_plugins = vec![plugin_row.clone()];
            }
            providers.slow_plugins_pending = false;
            providers.slow_native_plugins_pending = false;
            let published = commit_provider_results(
                &mut providers,
                "orca",
                &[],
                selected_id,
                signal(0_usize),
                signal(true),
                results,
                signal(false),
                Publish::DeferWhileTyping,
            );
            assert!(published, "the plugin answer releases the pin");
            assert!(
                results.get().iter().any(|row| row.id == "plugin:orca-note"),
                "the pinned plugin row is in the published list"
            );
            assert_eq!(
                selected_id.get(),
                "plugin:orca-note",
                "the remembered selection stays on the plugin row"
            );
            assert!(!providers.pending_publish);
        }
    }

    #[test]
    fn an_owed_path_probe_keeps_an_application_from_jumping_ahead() {
        use windui::signal::signal;
        let app = application_row("application:cmd", "Command Prompt");
        let mut providers = ProviderResults::default();
        providers.reset(6, Vec::new(), true);
        providers.applications = vec![app];
        providers.applications_ready = true;
        // The typed path armed the probe and the filesystem has not answered.
        // The application shares the text and would be the head of a snapshot
        // published now, ahead of the exact place the user named.
        providers.expect_path_probe(1_000);
        providers.published_query = String::from(r"c:\tools\c");
        providers.published_providers = true;
        providers.typing_active = false;
        let results = signal(vec![file_row("everything:old-place")]);
        let version = results.version();
        let published = commit_provider_results(
            &mut providers,
            r"c:\tools\cmd",
            &[],
            signal(String::new()),
            signal(0_usize),
            signal(false),
            results,
            signal(false),
            Publish::DeferWhileTyping,
        );
        assert!(
            !published,
            "the owed place must land before any application that matches the same text"
        );
        assert_eq!(results.version(), version);
        assert_eq!(providers.published_query, r"c:\tools\c");
        assert!(providers.pending_publish);
    }

    #[test]
    fn a_tail_that_only_grows_stays_held_while_the_user_types() {
        use windui::signal::signal;
        let mut providers = ProviderResults::default();
        providers.reset(2, Vec::new(), true);
        providers.applications = vec![row("application:counter-strike")];
        providers.applications_ready = true;
        providers.everything = (0..3)
            .map(|i| file_row(&format!("everything:new-{i}")))
            .collect();
        providers.published_query = String::from("counter");
        providers.published_providers = true;
        providers.typing_active = true;
        let mut shown = vec![row("application:counter-strike")];
        shown.extend((0..11).map(|i| file_row(&format!("everything:old-{i}"))));
        let results = signal(shown);
        let version = results.version();
        commit_provider_results(
            &mut providers,
            "counter",
            &[],
            signal(String::new()),
            signal(0_usize),
            signal(false),
            results,
            signal(false),
            Publish::DeferWhileTyping,
        );
        assert_eq!(
            results.version(),
            version,
            "the same head must not rebuild the list"
        );
        assert!(providers.pending_publish);
    }

    #[test]
    fn a_shorter_snapshot_waits_for_the_provider_that_owes_it_and_not_for_the_pause() {
        use windui::signal::signal;

        // The screen already shows two rows and this snapshot has only one: the
        // file provider still owes its answer, so publishing would collapse the
        // panel for a frame.
        let results = signal(vec![row("application:steam"), row("application:obsidian")]);
        let version = results.version();
        let mut providers = ProviderResults::default();
        providers.reset(4, Vec::new(), true);
        providers.applications = vec![row("application:steam")];
        providers.applications_ready = true;
        // The rows on screen belong to an earlier keystroke, and the user has
        // stopped typing - the state the old typing-window release was waiting for.
        providers.published_query = String::from("steamy");
        providers.published_providers = true;
        providers.typing_active = false;
        let commit = |providers: &mut ProviderResults, results: Signal<Vec<SearchResult>>| {
            commit_provider_results(
                providers,
                "steam",
                &[],
                signal(String::new()),
                signal(0_usize),
                signal(false),
                results,
                signal(false),
                Publish::DeferWhileTyping,
            );
        };

        commit(&mut providers, results);

        assert_eq!(
            results.version(),
            version,
            "the indexer still owes this query, and one row over two is the collapse the smoke forbids"
        );
        assert!(
            providers.pending_publish,
            "the snapshot waits in the vectors"
        );

        // The provider answers, and that is what ends the hold. A pause cannot be
        // the release, or a query whose file provider takes 200 ms to answer spends
        // most of that time painting the collapse; the answer cannot strand the
        // panel either, because it is the answer that ends it.
        providers.everything_ready = true;
        commit(&mut providers, results);

        assert_ne!(
            results.version(),
            version,
            "the complete snapshot is published"
        );
        assert!(!providers.pending_publish);
    }

    #[test]
    fn acting_on_a_held_panel_settles_it_on_the_typed_query() {
        use std::cell::RefCell;
        use std::rc::Rc;
        use windui::signal::signal;
        let charmap = SearchResult {
            id: String::from("system:charmap"),
            title: String::from("Character Map"),
            subtitle: String::from("Windows System"),
            kind: ResultKind::Command,
            source: ResultSource::BuiltIn,
            target: Some(String::from("charmap.exe")),
        };
        // The screen still holds the previous keystroke: "cha" answered with the
        // system commands on top and a page of Everything files.
        let mut shown = vec![charmap.clone()];
        shown.extend((0..5).map(|index| SearchResult {
            id: format!("everything:cha-{index}"),
            title: format!("cha-{index}"),
            subtitle: String::from("Documents"),
            kind: ResultKind::File,
            source: ResultSource::Everything,
            target: None,
        }));
        // "chat" has been typed. The applications provider answered with ChatGPT and
        // Everything has not, so this snapshot is smaller than the panel.
        let mut providers = ProviderResults::default();
        providers.reset(2, vec![charmap.clone()], true);
        providers.applications = vec![SearchResult {
            id: String::from("application:chatgpt"),
            title: String::from("ChatGPT"),
            subtitle: String::from("Application"),
            kind: ResultKind::Application,
            source: ResultSource::ApplicationCatalog,
            target: Some(String::from(r"C:\Apps\ChatGPT.exe")),
        }];
        providers.applications_ready = true;
        providers.published_query = String::from("cha");
        let providers = Rc::new(RefCell::new(providers));
        let query = signal(String::from("chat"));
        let priorities = signal(Vec::new());
        let results = signal(shown);
        let selected_id = signal(String::from("system:charmap"));
        let selected_index = signal(0_usize);
        let selection_touched = signal(false);

        // Painting the half-filled generation stays held: it would collapse six rows
        // to two and flash the panel under a user who is still typing.
        refresh_merged_results(&providers, query, priorities, results);
        assert_eq!(results.get().len(), 6, "a held generation keeps its rows");

        // Acting on the panel settles it. Enter must launch what the typed text
        // resolves to, not the top hit of "cha" that is still on screen.
        settle_results_for_query(
            &providers,
            query,
            priorities,
            selected_id,
            selected_index,
            selection_touched,
            results,
            signal(false),
        );
        assert_eq!(
            results.get().first().map(|row| row.id.as_str()),
            Some("application:chatgpt"),
            "the settled list puts the typed query's top hit first"
        );
        assert_eq!(
            selected_id.get(),
            "application:chatgpt",
            "the highlight follows the settled list, so Enter resolves by id to ChatGPT"
        );
        assert_eq!(providers.borrow().published_query, "chat");
    }

    #[test]
    fn a_stale_list_repair_never_collapses_the_panel() {
        use std::cell::RefCell;
        use std::rc::Rc;
        use windui::signal::signal;
        let shown: Vec<SearchResult> = (0..12)
            .map(|index| SearchResult {
                id: format!("everything:row-{index}"),
                title: format!("row-{index}"),
                subtitle: String::from("Documents"),
                kind: ResultKind::File,
                source: ResultSource::Everything,
                target: None,
            })
            .collect();
        let app = SearchResult {
            id: String::from("app:chatgpt"),
            title: String::from("ChatGPT"),
            subtitle: String::from("Application"),
            kind: ResultKind::Application,
            source: ResultSource::ApplicationCatalog,
            target: None,
        };
        let mut providers = ProviderResults::default();
        providers.reset(1, Vec::new(), true);
        // A keystroke just reset the providers and only applications has answered:
        // rebuilding from this snapshot is what blanked the panel for a frame.
        providers.applications = vec![app.clone()];
        providers.applications_ready = true;
        let providers = Rc::new(RefCell::new(providers));
        let results = signal(shown.clone());
        let version = results.version();
        refresh_merged_results(
            &providers,
            signal(String::from("chatgpt")),
            signal(Vec::new()),
            results,
        );
        assert_eq!(
            results.version(),
            version,
            "an incomplete snapshot must not replace the fuller list on screen"
        );

        // Once Everything answers too, the same rebuild is allowed to land.
        {
            let mut borrowed = providers.borrow_mut();
            borrowed.everything = shown.clone();
            borrowed.everything_ready = true;
        }
        refresh_merged_results(
            &providers,
            signal(String::from("chatgpt")),
            signal(Vec::new()),
            results,
        );
        assert_ne!(
            results.version(),
            version,
            "the complete snapshot is published"
        );
        assert_eq!(
            results.get().first().map(|row| row.id.as_str()),
            Some("app:chatgpt")
        );
    }

    #[test]
    fn a_new_keystroke_drops_a_snapshot_deferred_by_the_previous_one() {
        let mut providers = ProviderResults::default();
        providers.reset(3, Vec::new(), true);
        providers.pending_publish = true;
        providers.reset(4, Vec::new(), true);
        assert!(!providers.pending_publish);
        assert!(providers.typing_active);
    }

    #[test]
    fn identical_commit_writes_no_signals() {
        use windui::signal::signal;
        let app = SearchResult {
            id: String::from("app:perplexity"),
            title: String::from("Perplexity"),
            subtitle: String::new(),
            kind: ResultKind::Application,
            source: ResultSource::ApplicationCatalog,
            target: None,
        };
        let mut providers = ProviderResults::default();
        providers.reset(1, Vec::new(), false);
        providers.applications = vec![app.clone()];
        providers.applications_ready = true;
        let selected_id = signal(String::from("app:perplexity"));
        let selected_index = signal(0_usize);
        let selection_touched = signal(false);
        let results = signal(vec![app]);
        let (v_results, v_id, v_idx) = (
            results.version(),
            selected_id.version(),
            selected_index.version(),
        );
        commit_provider_results(
            &mut providers,
            "perp",
            &[],
            selected_id,
            selected_index,
            selection_touched,
            results,
            signal(false),
            Publish::DeferWhileTyping,
        );
        // Same elements, same order, same selection: no signal may be
        // re-set, otherwise the row tree rebuilds and the frame shimmers.
        assert_eq!(results.version(), v_results, "results must not re-set");
        assert_eq!(selected_id.version(), v_id, "selection must not re-set");
        assert_eq!(selected_index.version(), v_idx, "index must not re-set");
    }

    fn row(id: &str) -> SearchResult {
        SearchResult {
            id: String::from(id),
            title: String::from(id),
            subtitle: String::new(),
            kind: ResultKind::Application,
            source: ResultSource::ApplicationCatalog,
            target: None,
        }
    }

    #[test]
    fn editing_the_field_drops_a_recalled_row_choice() {
        use windui::signal::signal;
        // Alt+Up recalled a query and pinned the highlight to the row it opened
        // before; erasing a letter must put the highlight back on the top row.
        let selected_id = signal(String::from("application:steam"));
        let selected_index = signal(4_usize);
        let selection_touched = signal(true);
        let results = signal(vec![
            row("application:chatgpt"),
            row("application:obsidian"),
        ]);
        let moved =
            reset_selection_after_edit(selection_touched, selected_index, selected_id, results);
        assert!(moved, "the viewport has to follow the moved highlight");
        assert!(!selection_touched.get(), "later commits pick the top hit");
        assert_eq!(selected_index.get(), 0);
        assert_eq!(selected_id.get(), "application:chatgpt");
    }

    #[test]
    fn editing_the_field_with_a_fresh_selection_writes_nothing() {
        use windui::signal::signal;
        let selected_id = signal(String::new());
        let selected_index = signal(0_usize);
        let selection_touched = signal(false);
        let results = signal(vec![row("application:chatgpt")]);
        let (v_id, v_index, v_touched) = (
            selected_id.version(),
            selected_index.version(),
            selection_touched.version(),
        );
        assert!(
            !reset_selection_after_edit(selection_touched, selected_index, selected_id, results),
            "an ordinary keystroke must not move a highlight that is already at the top"
        );
        assert_eq!(selected_id.version(), v_id);
        assert_eq!(selected_index.version(), v_index);
        assert_eq!(selection_touched.version(), v_touched);
    }

    #[test]
    fn changed_commit_reselects_first_result() {
        use windui::signal::signal;
        let app = SearchResult {
            id: String::from("app:perplexity"),
            title: String::from("Perplexity"),
            subtitle: String::new(),
            kind: ResultKind::Application,
            source: ResultSource::ApplicationCatalog,
            target: None,
        };
        let mut providers = ProviderResults::default();
        providers.reset(1, Vec::new(), false);
        providers.applications = vec![app.clone()];
        providers.applications_ready = true;
        let selected_id = signal(String::from("stale-id"));
        let selected_index = signal(3_usize);
        let selection_touched = signal(false);
        let results = signal(Vec::new());
        commit_provider_results(
            &mut providers,
            "perp",
            &[],
            selected_id,
            selected_index,
            selection_touched,
            results,
            signal(false),
            Publish::DeferWhileTyping,
        );
        assert_eq!(selected_id.get(), "app:perplexity");
        assert_eq!(selected_index.get(), 0);
        assert_eq!(results.get(), vec![app]);
    }

    #[test]
    fn builtin_snapshot_does_not_wait_for_everything() {
        let mut providers = ProviderResults::default();
        providers.reset(
            9,
            vec![SearchResult {
                id: String::from("system:wifi"),
                title: String::from("Wi-Fi"),
                subtitle: String::from("Windows Settings"),
                kind: ResultKind::Command,
                source: ResultSource::BuiltIn,
                target: Some(String::from("ms-settings:network-wifi")),
            }],
            true,
        );
        providers.applications_ready = true;
        assert!(providers.core_ready());
        assert!(!providers.everything_ready);
    }

    fn everything_file(path: &str) -> SearchResult {
        let name = path.rsplit('\\').next().unwrap_or(path);
        SearchResult::file(path.to_owned(), name.to_owned(), String::new())
    }

    fn providers_with_history(
        settings: Settings,
        valid_targets: &[&str],
        everything: Vec<SearchResult>,
    ) -> ProviderResults {
        let mut providers = ProviderResults::default();
        providers.reset(1, Vec::new(), false);
        providers.settings = Some(Arc::new(RwLock::new(settings)));
        providers.path_cache = Some(PathCache::from_valid_targets(valid_targets));
        providers.applications_ready = true;
        providers.everything = everything;
        providers.everything_ready = true;
        providers
    }

    #[test]
    fn frequent_old_cmd_is_injected_above_newer_everything_rows() {
        let mut settings = Settings {
            prioritize_frequent_apps: true,
            ..Default::default()
        };
        let now = now_unix();
        for _ in 0..4 {
            settings.record_launch_at(
                r"file:C:\Scripts\backup.cmd",
                "backup",
                Some(r"C:\Scripts\backup.cmd"),
                now,
            );
        }
        let newer = (0..16)
            .map(|index| everything_file(&format!(r"C:\New\backup-{index:02}.txt")))
            .collect::<Vec<_>>();
        let providers =
            providers_with_history(settings, &[r"C:\Scripts\backup.cmd"], newer.clone());

        let merged = providers.merged("backup", &[]);

        assert_eq!(merged[0].id, r"file:C:\Scripts\backup.cmd");
        assert_eq!(merged[0].kind, ResultKind::Application);
        assert_eq!(merged.len(), MAX_VISIBLE_RESULTS);
    }

    #[test]
    fn frequent_plain_file_is_injected_only_when_file_ranking_is_enabled() {
        let mut settings = Settings::default();
        let now = now_unix();
        for _ in 0..8 {
            settings.record_launch_at(
                r"file:C:\Old\notes.txt",
                "notes.txt",
                Some(r"C:\Old\notes.txt"),
                now,
            );
        }
        let newer = vec![
            everything_file(r"C:\New\notes-a.txt"),
            everything_file(r"C:\New\notes-b.txt"),
        ];
        let providers =
            providers_with_history(settings.clone(), &[r"C:\Old\notes.txt"], newer.clone());
        let off = providers.merged("notes", &[]);
        assert!(!off.iter().any(|row| row.id == r"file:C:\Old\notes.txt"));
        assert_eq!(off[0].id, r"file:C:\New\notes-a.txt");

        settings.prioritize_frequent_files = true;
        let providers = providers_with_history(settings, &[r"C:\Old\notes.txt"], newer);
        let on = providers.merged("notes", &[]);
        assert_eq!(on[0].id, r"file:C:\Old\notes.txt");
    }

    #[test]
    fn pinned_and_remembered_files_are_injected_when_old() {
        let mut settings = Settings {
            remember_query_picks: true,
            ..Default::default()
        };
        settings.add_priority(flux_core::PriorityEntry {
            id: String::from(r"file:C:\Old\report-keep.txt"),
            title: String::from("report-keep"),
            target: String::from(r"C:\Old\report-keep.txt"),
        });
        settings.remember_file_pick(
            "report",
            r"file:C:\Old\report-picked.txt",
            r"C:\Old\report-picked.txt",
            1_000,
        );
        let newer = vec![
            everything_file(r"C:\New\report-new.txt"),
            everything_file(r"C:\New\report-other.txt"),
        ];
        let priorities = settings
            .priority_entries
            .iter()
            .map(|entry| entry.id.clone())
            .collect::<Vec<_>>();
        let providers = providers_with_history(
            settings,
            &[r"C:\Old\report-keep.txt", r"C:\Old\report-picked.txt"],
            newer,
        );

        let merged = providers.merged("report", &priorities);

        let ids = merged.iter().map(|row| row.id.as_str()).collect::<Vec<_>>();
        assert!(ids.contains(&r"file:C:\Old\report-keep.txt"));
        assert!(ids.contains(&r"file:C:\Old\report-picked.txt"));
        assert_eq!(ids[0], r"file:C:\Old\report-keep.txt");
        assert_eq!(ids[1], r"file:C:\Old\report-picked.txt");
    }

    #[test]
    fn history_candidates_match_name_and_parent_folder_not_full_path() {
        let row = SearchResult::from_existing_path(r"C:\Users\Alice\Documents\run.cmd");
        assert!(history_candidate_matches(&row, "run.cmd"));
        assert!(history_candidate_matches(&row, "Documents"));
        assert!(history_candidate_matches(&row, "run"));
        assert!(!history_candidate_matches(&row, "alice"));
        assert!(!history_candidate_matches(&row, "users"));

        let folder_row = SearchResult::from_existing_path(r"C:\Scripts\tools\deploy.txt");
        assert!(history_candidate_matches(&folder_row, "tools"));
        assert!(!history_candidate_matches(&folder_row, "C:\\Scripts"));
    }

    #[test]
    fn history_candidates_are_skipped_for_paths_and_everything_syntax() {
        assert!(!is_ordinary_history_query(""));
        assert!(!is_ordinary_history_query("   "));
        assert!(!is_ordinary_history_query(r"C:\Scripts\run.cmd"));
        assert!(!is_ordinary_history_query("scripts\\run"));
        assert!(!is_ordinary_history_query("ext:zip"));
        assert!(!is_ordinary_history_query("dm:today"));
        assert!(!is_ordinary_history_query("foo|bar"));
        assert!(is_ordinary_history_query("run.cmd"));
        assert!(is_ordinary_history_query("backup"));
    }

    fn ids(rows: &[SearchResult]) -> Vec<&str> {
        rows.iter().map(|row| row.id.as_str()).collect()
    }

    #[test]
    fn three_files_remember_non_newest_open_and_reset_when_newest_opens() {
        let new_prefix = everything_file(r"C:\New\report-z.txt");
        let new_exact = everything_file(r"C:\New\report");
        let old_used = everything_file(r"C:\Old\report-old.txt");
        let settings = Settings {
            remember_query_picks: true,
            ..Default::default()
        };
        let providers = providers_with_history(
            settings,
            &[r"C:\Old\report-old.txt"],
            vec![new_prefix.clone(), new_exact.clone(), old_used.clone()],
        );

        let initial = providers.merged("report", &[]);
        assert_eq!(
            ids(&initial),
            vec![
                new_prefix.id.as_str(),
                new_exact.id.as_str(),
                old_used.id.as_str()
            ]
        );

        let settings_arc = providers.settings.as_ref().unwrap().clone();
        let baseline = capture_file_baseline(&providers, "report");
        {
            let mut guard = settings_arc.write().unwrap();
            assert!(crate::history_priorities::update_file_pick_on_open(
                &mut guard,
                "report",
                &old_used,
                false,
                Some(&baseline),
            ));
        }
        let after_old = providers.merged("report", &[]);
        assert_eq!(
            ids(&after_old),
            vec![
                old_used.id.as_str(),
                new_prefix.id.as_str(),
                new_exact.id.as_str()
            ]
        );

        {
            let mut guard = settings_arc.write().unwrap();
            assert!(crate::history_priorities::update_file_pick_on_open(
                &mut guard,
                "report",
                &new_prefix,
                false,
                Some(&baseline),
            ));
        }
        let after_new = providers.merged("report", &[]);
        assert_eq!(
            ids(&after_new),
            vec![
                new_prefix.id.as_str(),
                new_exact.id.as_str(),
                old_used.id.as_str()
            ]
        );
    }

    #[test]
    fn remembered_cmd_is_injected_with_picks_on_while_frequent_cmd_needs_apps_switch() {
        // Toggle 1 OFF + toggle 3 ON: the remembered .cmd is injected and
        // boosted, the frequently used .cmd is not injected at all.
        let remembered = SearchResult::from_existing_path(r"C:\Scripts\remembered.cmd");
        let frequent = SearchResult::from_existing_path(r"C:\Scripts\frequent.cmd");
        let newer = vec![
            everything_file(r"C:\New\script-a.txt"),
            everything_file(r"C:\New\script-b.txt"),
        ];
        let mut settings = Settings {
            remember_query_picks: true,
            ..Default::default()
        };
        settings.remember_file_pick(
            "script",
            &remembered.id,
            r"C:\Scripts\remembered.cmd",
            now_unix(),
        );
        let now = now_unix();
        for _ in 0..4 {
            settings.record_launch_at(
                r"file:C:\Scripts\frequent.cmd",
                "frequent",
                Some(r"C:\Scripts\frequent.cmd"),
                now,
            );
        }
        let providers = providers_with_history(
            settings,
            &[r"C:\Scripts\remembered.cmd", r"C:\Scripts\frequent.cmd"],
            newer.clone(),
        );

        let merged = providers.merged("script", &[]);
        assert_eq!(merged[0].id, remembered.id);
        assert!(merged.iter().any(|row| row.id == remembered.id));
        assert!(
            !merged.iter().any(|row| row.id == frequent.id),
            "frequent .cmd must not be injected while the apps switch is off"
        );

        // Toggle 1 ON (picks still on): the frequent .cmd joins candidates
        // and its usage boost applies.
        let mut settings = Settings {
            remember_query_picks: true,
            prioritize_frequent_apps: true,
            ..Default::default()
        };
        settings.remember_file_pick(
            "script",
            &remembered.id,
            r"C:\Scripts\remembered.cmd",
            now_unix(),
        );
        for _ in 0..4 {
            settings.record_launch_at(
                r"file:C:\Scripts\frequent.cmd",
                "frequent",
                Some(r"C:\Scripts\frequent.cmd"),
                now,
            );
        }
        let providers = providers_with_history(
            settings,
            &[r"C:\Scripts\remembered.cmd", r"C:\Scripts\frequent.cmd"],
            newer,
        );
        let merged = providers.merged("script", &[]);
        assert!(merged.iter().any(|row| row.id == frequent.id));
    }

    #[test]
    fn all_off_ranking_ignores_populated_usage_selections_and_picks() {
        // Dormancy contract: with every switch off, populated usage state
        // produces exactly the same order and candidates as empty state.
        let new_prefix = everything_file(r"C:\New\report-z.txt");
        let new_exact = everything_file(r"C:\New\report");
        let old_used = everything_file(r"C:\Old\report-old.txt");
        let old_app = SearchResult::from_existing_path(r"C:\Scripts\report.cmd");

        let mut populated = Settings::default();
        populated.launch_counts.insert(
            old_used.id.clone(),
            flux_core::LaunchCount {
                title: String::from("report-old.txt"),
                count: 12,
                target: Some(r"C:\Old\report-old.txt".to_owned()),
                last_used_unix: now_unix(),
                frecency_score: 50_000,
            },
        );
        populated.launch_counts.insert(
            old_app.id.clone(),
            flux_core::LaunchCount {
                title: String::from("report.cmd"),
                count: 9,
                target: Some(r"C:\Scripts\report.cmd".to_owned()),
                last_used_unix: now_unix(),
                frecency_score: 40_000,
            },
        );
        populated
            .history_selections
            .insert(String::from("report"), old_used.id.clone());
        populated.remember_file_pick("report", &old_used.id, r"C:\Old\report-old.txt", now_unix());
        assert!(!populated.prioritize_frequent_files);
        assert!(!populated.prioritize_frequent_apps);
        assert!(!populated.remember_query_picks);

        // The app-path .cmd is not part of the Everything rows: it can only
        // enter through the gated injection, so its presence would mean the
        // apps switch leaked.
        let history_paths = [r"C:\Old\report-old.txt", r"C:\Scripts\report.cmd"];
        let newer = vec![new_prefix.clone(), new_exact.clone(), old_used.clone()];
        let populated_providers = providers_with_history(populated, &history_paths, newer.clone());
        let empty_providers = providers_with_history(Settings::default(), &[], newer);

        let with_data = populated_providers.merged("report", &[]);
        let without_data = empty_providers.merged("report", &[]);
        assert_eq!(
            ids(&with_data),
            ids(&without_data),
            "usage state must not change anything while every switch is off"
        );
        assert_eq!(with_data[0].id, new_prefix.id, "date order untouched");
        assert!(
            !with_data.iter().any(|row| row.id == old_app.id),
            "frequent app-path injection stays off"
        );
    }

    #[test]
    fn decayed_zero_score_keeps_newer_file_above_old_history_candidate() {
        let new_row = SearchResult::file(
            r"C:\Alpha\report.txt".to_owned(),
            "report.txt".to_owned(),
            r"C:\Alpha".to_owned(),
        );
        let old_row = SearchResult::from_existing_path(r"C:\Beta\report.txt");
        let now = now_unix();
        let mut settings = Settings {
            prioritize_frequent_files: true,
            ..Settings::default()
        };
        settings.launch_counts.insert(
            old_row.id.clone(),
            flux_core::LaunchCount {
                title: String::from("report.txt"),
                count: 5,
                target: Some(r"C:\Beta\report.txt".to_owned()),
                last_used_unix: now,
                frecency_score: 0,
            },
        );
        let providers =
            providers_with_history(settings, &[r"C:\Beta\report.txt"], vec![new_row.clone()]);
        let merged = providers.merged("report", &[]);
        assert_eq!(merged[0].id, new_row.id);
        assert_eq!(merged[1].id, old_row.id);

        if let Some(settings) = providers.settings.as_ref() {
            let mut guard = settings.write().unwrap();
            let entry = guard.launch_counts.get_mut(&old_row.id).unwrap();
            entry.frecency_score = 50_000;
        }
        let boosted = providers.merged("report", &[]);
        assert_eq!(boosted[0].id, old_row.id);
        assert_eq!(boosted[1].id, new_row.id);
    }

    #[test]
    fn on_mode_applies_file_picks_without_clearing_them_and_clear_history_resets() {
        let new_row = everything_file(r"C:\New\report-z.txt");
        let old_row = everything_file(r"C:\Old\report-old.txt");
        let mut settings = Settings::default();
        settings.remember_file_pick("report", &old_row.id, r"C:\Old\report-old.txt", now_unix());
        settings.prioritize_frequent_files = true;
        settings.remember_query_picks = true;
        let providers = providers_with_history(
            settings,
            &[r"C:\Old\report-old.txt"],
            vec![new_row.clone(), old_row.clone()],
        );
        // ON + picks on: the remembered choice still outranks newer rows
        // (preferred outranks the usage key by contract)...
        let merged = providers.merged("report", &[]);
        assert_eq!(merged[0].id, old_row.id);
        // ...and ranking never clears the stored pick.
        assert!(providers
            .settings
            .as_ref()
            .unwrap()
            .read()
            .unwrap()
            .file_pick_for("report")
            .is_some());

        {
            let settings = providers.settings.as_ref().unwrap();
            settings.write().unwrap().clear_query_history();
        }
        let after_clear = providers.merged("report", &[]);
        assert_eq!(after_clear[0].id, new_row.id);
        assert_eq!(after_clear[1].id, old_row.id);
    }

    /// Manual regression guard for the merge hot path at maximum counters.
    /// Run with `cargo test -p flux-launcher --release -- --ignored --nocapture bench_merged`.
    #[test]
    #[ignore]
    fn bench_merged_max_counters() {
        use std::time::Instant;

        let now = now_unix();
        let targets = (0..1024)
            .map(|index| format!(r"C:\Bench\tool-{index:03}.cmd"))
            .collect::<Vec<_>>();
        let target_refs = targets.iter().map(String::as_str).collect::<Vec<_>>();
        let everything = (0..16)
            .map(|index| everything_file(&format!(r"C:\New\backup-{index:02}.txt")))
            .collect::<Vec<_>>();
        let mut base = Settings::default();
        for target in &targets {
            for _ in 0..2 {
                base.record_launch_at(
                    &format!("file:{target}"),
                    target.rsplit('\\').next().unwrap_or(target),
                    Some(target),
                    now,
                );
            }
        }
        let iterations = 200;
        for (label, settings) in [
            (
                "all-off",
                Settings {
                    prioritize_frequent_apps: false,
                    prioritize_frequent_files: false,
                    remember_query_picks: false,
                    ..base.clone()
                },
            ),
            (
                "all-on",
                Settings {
                    prioritize_frequent_apps: true,
                    prioritize_frequent_files: true,
                    remember_query_picks: true,
                    ..base
                },
            ),
        ] {
            let providers = providers_with_history(settings, &target_refs, everything.clone());
            let start = Instant::now();
            for _ in 0..iterations {
                let merged = providers.merged("backup", &[]);
                std::hint::black_box(merged.len());
            }
            println!(
                "bench_merged_max_counters {label}: {:.1} us/query ({} iterations)",
                start.elapsed().as_secs_f64() * 1_000_000.0 / iterations as f64,
                iterations
            );
        }
    }
}
