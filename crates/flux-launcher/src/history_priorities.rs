use std::cell::RefCell;
use std::rc::Rc;
use std::sync::{Arc, RwLock};

use flux_core::{path_query_text, PriorityEntry, ResultKind, SearchResult, Settings};
use windui::signal::Signal;

use super::provider_snapshot::PublishedFileBaseline;
use super::update_tasks::{save_settings, save_settings_async};

pub(crate) fn game_mode_label(enabled: bool) -> String {
    if enabled {
        String::from("Game Mode: On")
    } else {
        String::from("Game Mode: Off")
    }
}

pub(crate) fn record_query_history(
    settings: &Arc<RwLock<Settings>>,
    history: &Rc<RefCell<Vec<String>>>,
    query: &str,
    selected_id: &str,
    stats_usage: Signal<String>,
    stats_top: Signal<String>,
    recent_searches: Signal<String>,
) {
    let Ok(mut settings_guard) = settings.write() else {
        return;
    };
    if !settings_guard.record_query(query) {
        return;
    }
    // Remember which row answered this query, so the next recall lands on it.
    settings_guard.remember_history_selection(query, selected_id);
    *history.borrow_mut() = settings_guard.query_history.clone();
    let total = settings_guard.total_queries_committed;
    let counts = settings_guard.launch_counts.clone();
    let recent_text = super::settings_stats::recent_searches_block(&settings_guard.query_history);
    drop(settings_guard);
    recent_searches.set(recent_text);
    super::settings_stats::refresh_stats_texts(&counts, total, stats_usage, stats_top);
    // Keep Enter→hide free of synchronous filesystem I/O.
    save_settings_async(settings);
}

/// The launch target worth storing for a result. System rows, placeholders and
/// plugin results with URI targets keep no filesystem path.
pub(crate) fn result_launch_target(result: &SearchResult) -> Option<&str> {
    matches!(result.kind, ResultKind::Application | ResultKind::File)
        .then_some(result.target.as_deref())
        .flatten()
}

/// Pure in-memory usage ranking for one executed action. `records` is the
/// caller's launch gate — `action_opens_result` for the action bar,
/// `plugin_action_opens` for plain Enter on a plugin row, and unconditional
/// for real opens (a target row, open location, run-as-admin). Passing false
/// must leave the state untouched, so copying never reaches Top opened. The
/// Top opened signal and the disk save stay with the caller, so unit tests
/// never write the real settings file.
pub(crate) fn update_launch_counts_on_action(
    settings: &mut Settings,
    records: bool,
    id: &str,
    title: &str,
    target: Option<&str>,
    now_unix: u64,
) {
    if records {
        settings.record_launch_at(id, title, target, now_unix);
    }
}

/// Record one launch of an opened result for the top-opened list. `records`
/// is the launch gate: true only when the action actually opens or runs the
/// result (Enter on a result, row click, run-as-admin, open-location); pure
/// action executions without an open and confirmation rows pass false and
/// leave the usage state untouched.
pub(crate) fn record_launch(
    settings: &Arc<RwLock<Settings>>,
    records: bool,
    id: &str,
    title: &str,
    target: Option<&str>,
    stats_top: Signal<String>,
) {
    if !records {
        return;
    }
    let Ok(mut settings_guard) = settings.write() else {
        return;
    };
    update_launch_counts_on_action(
        &mut settings_guard,
        records,
        id,
        title,
        target,
        flux_core::now_unix(),
    );
    let counts = settings_guard.launch_counts.clone();
    drop(settings_guard);
    stats_top.set(super::settings_stats::top_launches_block(&counts));
    // Keep Enter→hide free of synchronous filesystem I/O.
    save_settings_async(settings);
}

/// Pure state update for a file opened from the result list. Kept separate
/// from saving so unit tests never write the real settings file.
pub(crate) fn update_file_pick_on_open(
    settings: &mut Settings,
    query: &str,
    result: &SearchResult,
    history_mode: bool,
    baseline: Option<&PublishedFileBaseline>,
) -> bool {
    // Picks are recorded regardless of the ranking switches (the ordering
    // effect is gated at read time by `remember_query_picks`); only
    // history recall keeps writes off.
    if history_mode {
        return false;
    }
    if !matches!(result.kind, ResultKind::File) {
        return false;
    }
    let trimmed = query.trim();
    if trimmed.is_empty()
        || path_query_text(trimmed).is_some()
        || trimmed.chars().any(|ch| {
            matches!(
                ch,
                ':' | '|' | '!' | '*' | '?' | '"' | '<' | '>' | '\\' | '/'
            )
        })
    {
        return false;
    }
    if settings
        .priority_entries
        .iter()
        .any(|entry| entry.id == result.id)
    {
        return false;
    }
    let Some(baseline) = baseline else {
        return false;
    };
    if baseline.query != query {
        return false;
    }
    let Some(newest_id) = baseline.newest_file_id.as_deref() else {
        return false;
    };
    let Some(target) = result.target.as_deref() else {
        return false;
    };
    if newest_id == result.id {
        return settings.clear_file_pick(query);
    }
    settings.remember_file_pick(query, &result.id, target, flux_core::now_unix());
    true
}

pub(crate) fn record_file_pick_for_open(
    settings: &Arc<RwLock<Settings>>,
    query: &str,
    result: &SearchResult,
    history_mode: bool,
    baseline: Option<&PublishedFileBaseline>,
) {
    let changed = settings
        .write()
        .map(|mut guard| {
            update_file_pick_on_open(&mut guard, query, result, history_mode, baseline)
        })
        .unwrap_or(false);
    if changed {
        save_settings_async(settings);
    }
}

pub(crate) fn set_result_priority(
    settings: &Arc<RwLock<Settings>>,
    priorities: Signal<Vec<PriorityEntry>>,
    result: &SearchResult,
) -> bool {
    let Some(target) = result.target.as_deref() else {
        return false;
    };
    if !matches!(result.kind, ResultKind::Application | ResultKind::File) {
        return false;
    }
    let Ok(mut settings_guard) = settings.write() else {
        return false;
    };
    settings_guard.add_priority(PriorityEntry {
        id: result.id.clone(),
        title: result.title.clone(),
        target: target.to_owned(),
    });
    let entries = settings_guard.priority_entries.clone();
    let saved = save_settings(&settings_guard);
    if saved {
        priorities.set(entries);
    }
    saved
}

pub(crate) fn remove_priority_entry(
    settings: &Arc<RwLock<Settings>>,
    priorities: Signal<Vec<PriorityEntry>>,
    id: &str,
) -> bool {
    let Ok(mut settings_guard) = settings.write() else {
        return false;
    };
    if !settings_guard.remove_priority(id) {
        return false;
    }
    let entries = settings_guard.priority_entries.clone();
    let saved = save_settings(&settings_guard);
    if saved {
        priorities.set(entries);
    }
    saved
}

pub(crate) fn move_priority_entry(
    settings: &Arc<RwLock<Settings>>,
    priorities: Signal<Vec<PriorityEntry>>,
    id: &str,
    direction: i32,
) -> bool {
    let Ok(mut settings_guard) = settings.write() else {
        return false;
    };
    let Some(index) = settings_guard
        .priority_entries
        .iter()
        .position(|entry| entry.id == id)
    else {
        return false;
    };
    if !settings_guard.move_priority(index, direction) {
        return false;
    }
    let entries = settings_guard.priority_entries.clone();
    let saved = save_settings(&settings_guard);
    if saved {
        priorities.set(entries);
    }
    saved
}

pub(crate) fn set_game_mode(
    settings: &Arc<RwLock<Settings>>,
    game_mode: Signal<bool>,
    status: Signal<String>,
    enabled: bool,
) {
    if let Ok(mut settings) = settings.write() {
        settings.game_mode = enabled;
        game_mode.set(enabled);
        status.set(game_mode_label(enabled));
        let _ = save_settings(&settings);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::plugins::{plugin_action_opens, PluginAction};
    use crate::result_actions::{action_opens_result, ActionKind};

    fn file_row(path: &str) -> SearchResult {
        let name = path.rsplit('\\').next().unwrap_or(path);
        SearchResult::file(path.to_owned(), name.to_owned(), String::new())
    }

    fn baseline(query: &str, newest: Option<&str>) -> PublishedFileBaseline {
        PublishedFileBaseline {
            query: query.to_owned(),
            newest_file_id: newest.map(str::to_owned),
        }
    }

    #[test]
    fn non_newest_open_sets_pick_and_newest_open_clears_it() {
        let mut settings = Settings::default();
        let newest = file_row(r"C:\Reports\new.txt");
        let old = file_row(r"C:\Reports\old.txt");
        let base = baseline("report", Some(&newest.id));

        assert!(update_file_pick_on_open(
            &mut settings,
            "report",
            &old,
            false,
            Some(&base)
        ));
        assert_eq!(settings.file_pick_for("report").unwrap().id, old.id);

        assert!(update_file_pick_on_open(
            &mut settings,
            "report",
            &newest,
            false,
            Some(&base)
        ));
        assert!(settings.file_pick_for("report").is_none());
    }

    #[test]
    fn remembered_file_that_became_newest_clears_on_open_and_empty_response_keeps_it() {
        let mut settings = Settings::default();
        settings.remember_file_pick(
            "report",
            r"file:C:\Reports\old.txt",
            r"C:\Reports\old.txt",
            10,
        );
        let edited = file_row(r"C:\Reports\old.txt");
        let base_now_newest = baseline("report", Some(&edited.id));
        assert!(update_file_pick_on_open(
            &mut settings,
            "report",
            &edited,
            false,
            Some(&base_now_newest),
        ));
        assert!(settings.file_pick_for("report").is_none());

        settings.remember_file_pick(
            "report",
            r"file:C:\Reports\old.txt",
            r"C:\Reports\old.txt",
            20,
        );
        let base_no_files = baseline("report", None);
        assert!(!update_file_pick_on_open(
            &mut settings,
            "report",
            &edited,
            false,
            Some(&base_no_files),
        ));
        assert!(settings.file_pick_for("report").is_some());
    }

    #[test]
    fn file_pick_skips_pinned_non_files_bad_queries_and_history_mode() {
        let mut settings = Settings::default();
        settings.remember_file_pick(
            "report",
            r"file:C:\Reports\keep.txt",
            r"C:\Reports\keep.txt",
            10,
        );
        let newest = file_row(r"C:\Reports\new.txt");
        let base = baseline("report", Some(&newest.id));

        settings.add_priority(PriorityEntry {
            id: newest.id.clone(),
            title: newest.title.clone(),
            target: newest.target.clone().unwrap(),
        });
        assert!(!update_file_pick_on_open(
            &mut settings,
            "report",
            &newest,
            false,
            Some(&base)
        ));
        assert_eq!(
            settings.file_pick_for("report").unwrap().id,
            r"file:C:\Reports\keep.txt"
        );
        settings.priority_entries.clear();

        assert!(!update_file_pick_on_open(
            &mut settings,
            "report",
            &newest,
            true,
            Some(&base)
        ));
        assert!(!update_file_pick_on_open(
            &mut settings,
            "",
            &newest,
            false,
            Some(&base)
        ));
        assert!(!update_file_pick_on_open(
            &mut settings,
            "ext:txt",
            &newest,
            false,
            Some(&base)
        ));
        assert!(!update_file_pick_on_open(
            &mut settings,
            r"C:\report",
            &newest,
            false,
            Some(&base)
        ));
        assert!(!update_file_pick_on_open(
            &mut settings,
            "other",
            &newest,
            false,
            Some(&base)
        ));
        let cmd = file_row(r"C:\Scripts\run.cmd");
        assert!(!update_file_pick_on_open(
            &mut settings,
            "report",
            &cmd,
            false,
            Some(&base)
        ));

        // Picks are written regardless of the files ranking switch now:
        // opening the newest file still self-heals the stale pick away.
        settings.prioritize_frequent_files = true;
        assert!(update_file_pick_on_open(
            &mut settings,
            "report",
            &newest,
            false,
            Some(&base)
        ));
        assert!(settings.file_pick_for("report").is_none());
    }

    #[test]
    fn stale_baseline_query_is_ignored() {
        let mut settings = Settings::default();
        let newest = file_row(r"C:\Reports\new.txt");
        let base = baseline("old query", Some(&newest.id));
        assert!(!update_file_pick_on_open(
            &mut settings,
            "report",
            &newest,
            false,
            Some(&base)
        ));
        assert!(settings.file_pick_for("report").is_none());
    }

    // The launch gate mirrors the manual beta checklist: Top opened must not
    // move for copies, must grow for a web result and for a plain application
    // open. The tests run the same gate expressions the key handlers use.

    #[test]
    fn calculator_enter_and_copy_actions_leave_top_opened_unchanged() {
        let mut settings = Settings::default();
        let now = flux_core::now_unix();

        // Plain Enter on the calculator row runs its CopyText plugin action.
        let calc_action = PluginAction::CopyText(String::from("2"));
        update_launch_counts_on_action(
            &mut settings,
            plugin_action_opens(&calc_action),
            "builtin:calculator",
            "= 2",
            None,
            now,
        );
        // Action-bar copy actions on file rows.
        update_launch_counts_on_action(
            &mut settings,
            action_opens_result(&ActionKind::CopyFile),
            "file:c:\\notes\\plan.txt",
            "plan.txt",
            Some(r"C:\Notes\plan.txt"),
            now,
        );
        update_launch_counts_on_action(
            &mut settings,
            action_opens_result(&ActionKind::CopyFolderPath),
            "file:c:\\notes",
            "Notes",
            Some(r"C:\Notes"),
            now,
        );
        update_launch_counts_on_action(
            &mut settings,
            action_opens_result(&ActionKind::CopyName),
            "file:c:\\notes\\plan.txt",
            "plan.txt",
            Some(r"C:\Notes\plan.txt"),
            now,
        );

        assert!(
            settings.launch_counts.is_empty(),
            "copy executions must never reach Top opened"
        );
        assert_eq!(
            crate::settings_stats::top_launches_block(&settings.launch_counts),
            "No data yet."
        );
    }

    #[test]
    fn enter_on_web_result_reaches_top_opened() {
        let mut settings = Settings::default();
        let action = PluginAction::OpenUrl(String::from("https://www.google.com/search?q=probe"));

        update_launch_counts_on_action(
            &mut settings,
            plugin_action_opens(&action),
            "builtin:google-search",
            "Search Google for: probe",
            None,
            flux_core::now_unix(),
        );

        let entry = settings
            .launch_counts
            .get("builtin:google-search")
            .expect("web result must be ranked after Enter");
        assert_eq!(entry.count, 1);
        let top = crate::settings_stats::top_launches_block(&settings.launch_counts);
        assert!(
            top.contains("Search Google for: probe"),
            "Top opened must show the web row, got: {top}"
        );
    }

    #[test]
    fn enter_on_application_reaches_top_opened() {
        let mut settings = Settings::default();
        update_launch_counts_on_action(
            &mut settings,
            true,
            "application:target:c:\\windows\\notepad.exe",
            "Notepad",
            Some(r"C:\Windows\notepad.exe"),
            flux_core::now_unix(),
        );

        let entry = settings
            .launch_counts
            .get("application:target:c:\\windows\\notepad.exe")
            .expect("application open must be ranked");
        assert_eq!(entry.count, 1);
        assert_eq!(entry.target.as_deref(), Some(r"C:\Windows\notepad.exe"));
        let top = crate::settings_stats::top_launches_block(&settings.launch_counts);
        assert!(
            top.contains("Notepad"),
            "Top opened must show the application, got: {top}"
        );
    }
}
