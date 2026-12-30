use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;
use std::sync::{Arc, RwLock};

use flux_core::{history_results, PriorityEntry, SearchResult, Settings};
use windui::app::{App, CursorVisibilityHandle, HotkeyHandle, WindowOpHandle, WindowSizeHandle};
use windui::event::{Key, KeyEvent};
use windui::signal::Signal;

use super::history_priorities::{
    record_file_pick_for_open, record_launch, record_query_history, result_launch_target,
    set_result_priority,
};
use super::hotkeys;
use super::input_keys::{
    acts_on_the_selected_row, alt_key_is_down, is_history_key, is_run_as_admin_key,
    shift_key_is_down,
};
use super::launch;
use super::plugins::{plugin_action_opens, PluginAction};
use super::provider_snapshot::{
    refresh_merged_results, reset_selection_after_edit, settle_results_for_query, ProviderResults,
};
use super::result_actions::{
    action_opens_result, actions_for_result, arm_recycle_confirmation, copy_result_file,
    copy_result_path, execute_result_action, selected_result, ActionItem, ActionKind,
};
use super::theme_text::{
    history_cursor_step, list_cursor_step, recall_history_row, refresh_inline_completion,
};
use super::ui_constants::ACTION_WINDOW_HEIGHT;
use super::{plugins, request_scroll, request_viewport_reset};

/// Whether this key press must settle the visible list before it can act on a
/// row. History cycling (Alt+Up/Down) and Right inside the text move the caret
/// or the history cursor rather than acting on the rows, so neither publishes a
/// half-answered snapshot.
fn settle_needed_for_row_event(
    event: &KeyEvent,
    alt_down: bool,
    query: &str,
    caret_position: usize,
    history_active: bool,
    published_query: &str,
) -> bool {
    let history_cycle = alt_down && matches!(event.key, Key::Up | Key::Down);
    let caret_right = event.key == Key::Right && caret_position != query.chars().count();
    !history_active
        && !history_cycle
        && !caret_right
        && acts_on_the_selected_row(event)
        && published_query != query
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn register_key_handlers(
    app: App,
    activation_recording: Signal<bool>,
    activation_display: Signal<String>,
    activation_key: Signal<String>,
    activation_ctrl: Signal<bool>,
    activation_alt: Signal<bool>,
    activation_shift: Signal<bool>,
    activation_meta: Signal<bool>,
    activation_handle: HotkeyHandle,
    game_mode_recording: Signal<bool>,
    game_mode_display: Signal<String>,
    game_mode_key: Signal<String>,
    game_mode_ctrl: Signal<bool>,
    game_mode_alt: Signal<bool>,
    game_mode_shift: Signal<bool>,
    game_mode_meta: Signal<bool>,
    game_mode_handle: HotkeyHandle,
    query: Signal<String>,
    query_caret_position: Signal<usize>,
    results: Signal<Vec<SearchResult>>,
    selected_id: Signal<String>,
    selected_index: Signal<usize>,
    scroll_request: Signal<bool>,
    selection_touched: Signal<bool>,
    action_mode: Signal<bool>,
    action_index: Signal<usize>,
    action_items: Signal<Vec<ActionItem>>,
    action_scroll_pending: Signal<bool>,
    recycle_bin_confirmation: Signal<bool>,
    plugin_actions: Rc<RefCell<HashMap<String, PluginAction>>>,
    inline_completion: Signal<String>,
    settings_visible: Signal<bool>,
    query_history: Rc<RefCell<Vec<String>>>,
    stats_usage: Signal<String>,
    stats_top: Signal<String>,
    history_mode: Signal<bool>,
    history_cursor: Signal<Option<usize>>,
    viewport_reset: Signal<u64>,
    shared_settings: Arc<RwLock<Settings>>,
    priorities: Signal<Vec<PriorityEntry>>,
    providers: Rc<RefCell<ProviderResults>>,
    window_op: WindowOpHandle,
    cursor_visibility: CursorVisibilityHandle,
    window_size: WindowSizeHandle,
    show_results: Signal<bool>,
    launcher_width: Signal<u16>,
    launcher_height: Signal<u16>,
    recent_searches: Signal<String>,
) -> App {
    let activation_handle_for_recorder = activation_handle.clone();
    let activation_recording_for_keys = activation_recording;
    let activation_display_for_keys = activation_display;
    let activation_key_for_keys = activation_key;
    let activation_ctrl_for_keys = activation_ctrl;
    let activation_alt_for_keys = activation_alt;
    let activation_shift_for_keys = activation_shift;
    let activation_meta_for_keys = activation_meta;
    let query_for_keys = query;
    let query_caret_position_for_keys = query_caret_position;
    let results_for_keys = results;
    let selected_id_for_keys = selected_id;
    let selected_index_for_keys = selected_index;
    let scroll_request_for_keys = scroll_request;
    let selection_touched_for_keys = selection_touched;
    let action_mode_for_keys = action_mode;
    let action_index_for_keys = action_index;
    let action_items_for_keys = action_items;
    let action_scroll_pending_for_keys = action_scroll_pending;
    let recycle_bin_confirmation_for_keys = recycle_bin_confirmation;
    let plugin_actions_for_keys = Rc::clone(&plugin_actions);
    let inline_completion_for_keys = inline_completion;
    let settings_visible_for_keys = settings_visible;
    let query_history_for_keys = Rc::clone(&query_history);
    let stats_usage_for_keys = stats_usage;
    let stats_top_for_keys = stats_top;
    let history_mode_for_keys = history_mode;
    let history_cursor_for_keys = history_cursor;
    let viewport_reset_for_keys = viewport_reset;
    let settings_for_history_for_keys = Arc::clone(&shared_settings);
    let settings_for_priority_for_keys = Arc::clone(&shared_settings);
    let priorities_for_keys = priorities;
    let providers_for_keys = Rc::clone(&providers);
    let query_for_priority_keys = query;
    let window_op_for_keys = window_op.clone();
    let cursor_visibility_for_keys = cursor_visibility.clone();
    let size_for_keys = window_size.clone();
    let show_results_for_keys = show_results;
    app.on_key(move |event: KeyEvent| {
        if activation_recording_for_keys.get() {
            // Recording is only meaningful while the dialog that started it is on
            // screen. Exiting Settings any other way (tray toggle, the Visual
            // tab's Apply) leaves the flag armed, and then the launcher swallows
            // every keystroke with the global hotkey still disabled. Repair that
            // orphaned state on the first key that arrives without the dialog.
            if !settings_visible_for_keys.get() {
                hotkeys::end_recording(
                    activation_recording_for_keys,
                    activation_display_for_keys,
                    activation_key_for_keys,
                    activation_ctrl_for_keys,
                    activation_alt_for_keys,
                    activation_shift_for_keys,
                    activation_meta_for_keys,
                    &activation_handle_for_recorder,
                );
                return false;
            }
            if event.pressed {
                let recorder_alt = alt_key_is_down();
                let recorder_meta = hotkeys::meta_key_is_down();
                // Escape is Flux's dismiss key everywhere else, so it cancels
                // recording rather than becoming the global activation hotkey.
                if event.key == Key::Escape
                    && !event.ctrl
                    && !event.shift
                    && !recorder_alt
                    && !recorder_meta
                {
                    hotkeys::end_recording(
                        activation_recording_for_keys,
                        activation_display_for_keys,
                        activation_key_for_keys,
                        activation_ctrl_for_keys,
                        activation_alt_for_keys,
                        activation_shift_for_keys,
                        activation_meta_for_keys,
                        &activation_handle_for_recorder,
                    );
                    return true;
                }
                if let Some(configuration) =
                    hotkeys::capture_config(&event, recorder_alt, recorder_meta)
                {
                    activation_key_for_keys.set(configuration.key.clone());
                    activation_ctrl_for_keys.set(configuration.ctrl);
                    activation_alt_for_keys.set(configuration.alt);
                    activation_shift_for_keys.set(configuration.shift);
                    activation_meta_for_keys.set(configuration.meta);
                    activation_display_for_keys.set(hotkeys::display_config(&configuration));
                    activation_recording_for_keys.set(false);
                    activation_handle_for_recorder.set_enabled(true);
                }
            }
            return true;
        }
        // Game Mode's shortcut follows the same capture contract as the
        // activation key, so both recorders behave identically and neither can
        // stay armed after the dialog is dismissed.
        if game_mode_recording.get() {
            if !settings_visible.get() {
                hotkeys::end_recording(
                    game_mode_recording,
                    game_mode_display,
                    game_mode_key,
                    game_mode_ctrl,
                    game_mode_alt,
                    game_mode_shift,
                    game_mode_meta,
                    &game_mode_handle,
                );
                return false;
            }
            if event.pressed {
                let recorder_alt = alt_key_is_down();
                let recorder_meta = hotkeys::meta_key_is_down();
                if event.key == Key::Escape
                    && !event.ctrl
                    && !event.shift
                    && !recorder_alt
                    && !recorder_meta
                {
                    hotkeys::end_recording(
                        game_mode_recording,
                        game_mode_display,
                        game_mode_key,
                        game_mode_ctrl,
                        game_mode_alt,
                        game_mode_shift,
                        game_mode_meta,
                        &game_mode_handle,
                    );
                    return true;
                }
                if let Some(configuration) =
                    hotkeys::capture_config(&event, recorder_alt, recorder_meta)
                {
                    game_mode_key.set(configuration.key.clone());
                    game_mode_ctrl.set(configuration.ctrl);
                    game_mode_alt.set(configuration.alt);
                    game_mode_shift.set(configuration.shift);
                    game_mode_meta.set(configuration.meta);
                    game_mode_display.set(hotkeys::display_config(&configuration));
                    game_mode_recording.set(false);
                    game_mode_handle.set_enabled(true);
                }
            }
            return true;
        }
        if !event.pressed || settings_visible_for_keys.get() {
            return false;
        }
        let alt_down = alt_key_is_down();
        // Erasing is an edit whatever modifier is held - Alt+Up to recall a query
        // and then hitting Backspace with Alt still down is the ordinary flow - while
        // Alt+letter is a shortcut, not text.
        let edits_the_field = matches!(event.key, Key::Backspace | Key::Delete)
            || (!alt_down && matches!(event.key, Key::Char(_)));
        if edits_the_field {
            if !event.ctrl && !alt_down {
                history_cursor_for_keys.set(None);
            }
            cursor_visibility_for_keys.hide();
            if !history_mode_for_keys.get()
                && reset_selection_after_edit(
                    selection_touched_for_keys,
                    selected_index_for_keys,
                    selected_id_for_keys,
                    results_for_keys,
                )
            {
                request_scroll(scroll_request_for_keys);
            }
        }
        let query = query_for_keys.get();
        let mut current_results = results_for_keys.get();
        // The panel is held back on purpose while a new query generation is still
        // answering, so a fast typist can be looking at rows from an earlier
        // keystroke: typing "chat" and pressing Enter within Everything's round
        // trip would otherwise launch the top hit of "cha". Acting on the panel
        // settles the generation - the rows, the highlight and this keystroke all
        // move to the text the user typed. Typing itself must not: on the key-down
        // path the field still holds the previous text, and publishing then is the
        // collapse-and-refill flash. History rows are excluded: there the list on
        // screen is the point of the keystroke.
        // Alt+Up/Down cycles history and Right inside the text moves the caret:
        // neither acts on the rows on screen, so neither settles the panel.
        if settle_needed_for_row_event(
            &event,
            alt_down,
            &query,
            query_caret_position_for_keys.get(),
            history_mode_for_keys.get(),
            &providers_for_keys.borrow().published_query,
        ) {
            let shown_head = current_results
                .first()
                .map(|result| result.id.clone())
                .unwrap_or_default();
            settle_results_for_query(
                &providers_for_keys,
                query_for_keys,
                priorities_for_keys,
                selected_id_for_keys,
                selected_index_for_keys,
                selection_touched_for_keys,
                results_for_keys,
                history_mode_for_keys,
            );
            if providers_for_keys.borrow().published_query != query {
                // The settle held its snapshot back (a pinned row or the
                // calculator answer is still owed), so the rows on screen still
                // belong to an earlier query. Acting on them would launch that
                // query's row: consume the key and let the next press act on
                // the settled list.
                return true;
            }
            current_results = results_for_keys.get();
            let complete = providers_for_keys.borrow().snapshot_is_complete();
            super::paint_trace::note(
                "resolve",
                &format!(
                    "query={query} resolved={} shown={shown_head} rows={} complete={}",
                    current_results
                        .first()
                        .map(|result| result.id.clone())
                        .unwrap_or_default(),
                    current_results.len(),
                    complete as u8
                ),
            );
        }
        if event.ctrl
            && (event.shift || shift_key_is_down())
            && matches!(
                event.key,
                Key::Other(0x43) | Key::Char('c') | Key::Char('C')
            )
        {
            if let Some(result) = selected_result(
                &results_for_keys.get(),
                &selected_id_for_keys.get(),
                selected_index_for_keys.get(),
            ) {
                if copy_result_file(&result) {
                    // Copying a hit is as much a committed search as running
                    // it, so the typed query has to come back on Alt+Up.
                    record_query_history(
                        &settings_for_history_for_keys,
                        &query_history_for_keys,
                        &query_for_keys.get(),
                        &selected_id_for_keys.get(),
                        stats_usage_for_keys,
                        stats_top_for_keys,
                        recent_searches,
                    );
                    return true;
                }
            }
            return false;
        }
        if event.ctrl
            && !event.shift
            && !shift_key_is_down()
            && matches!(
                event.key,
                Key::Other(0x43) | Key::Char('c') | Key::Char('C')
            )
        {
            if let Some(result) = selected_result(
                &results_for_keys.get(),
                &selected_id_for_keys.get(),
                selected_index_for_keys.get(),
            ) {
                if copy_result_path(&result) {
                    record_query_history(
                        &settings_for_history_for_keys,
                        &query_history_for_keys,
                        &query_for_keys.get(),
                        &selected_id_for_keys.get(),
                        stats_usage_for_keys,
                        stats_top_for_keys,
                        recent_searches,
                    );
                    return true;
                }
            }
            return false;
        }
        if is_history_key(&event) {
            let history = query_history_for_keys.borrow();
            if history.is_empty() {
                return false;
            }
            let filtered = history_results(&history, &query_for_keys.get());
            history_mode_for_keys.set(true);
            history_cursor_for_keys.set(None);
            action_mode_for_keys.set(false);
            action_items_for_keys.set(Vec::new());
            inline_completion_for_keys.set(String::new());
            selected_index_for_keys.set(0);
            selected_id_for_keys.set(
                filtered
                    .first()
                    .map(|result| result.id.clone())
                    .unwrap_or_default(),
            );
            results_for_keys.set(filtered);
            // These rows belong to no search generation, so the published list
            // is no longer what is on screen. Providers keep filling in for the
            // typed query and republish it as soon as history mode ends.
            providers_for_keys.borrow_mut().published_query.clear();
            show_results_for_keys.set(true);
            size_for_keys.set(
                i32::from(launcher_width.get()),
                i32::from(launcher_height.get()),
            );
            return true;
        }
        let history = query_history_for_keys.borrow();
        if alt_down && !event.ctrl && !event.shift && matches!(event.key, Key::Up | Key::Down) {
            if history.is_empty() {
                return false;
            }
            let Some(next) =
                history_cursor_step(history.len(), history_cursor_for_keys.get(), event.key)
            else {
                return false;
            };
            history_cursor_for_keys.set(Some(next));
            let recalled = history[next].clone();
            recall_history_row(
                &recalled,
                &settings_for_history_for_keys,
                query_for_keys,
                query_caret_position_for_keys,
                history_mode_for_keys,
                selected_index_for_keys,
                selected_id_for_keys,
                selection_touched_for_keys,
            );
            // The recalled query's search list is owed again: the history rows
            // on screen belong to no search generation.
            providers_for_keys.borrow_mut().pending_publish = true;
            // The recalled query starts a new list at its first row (see
            // `ScrollTopAnchor`), but a query recalled twice in a row keeps the
            // same list - the restored row still has to be shown.
            request_scroll(scroll_request_for_keys);
            // The recall may name the query that is already in the field, and
            // then the query text does not change - so the viewport has to be
            // reset by the recall itself. Without this the list keeps the
            // offset it had, and the top row comes back clipped.
            request_viewport_reset(viewport_reset_for_keys);
            return true;
        }
        if !history_mode_for_keys.get()
            && event.key == Key::Up
            && !alt_down
            && !event.ctrl
            && !event.shift
            && query.trim().is_empty()
        {
            if let Some(latest) = history.last() {
                history_cursor_for_keys.set(Some(history.len() - 1));
                let recalled = latest.clone();
                recall_history_row(
                    &recalled,
                    &settings_for_history_for_keys,
                    query_for_keys,
                    query_caret_position_for_keys,
                    history_mode_for_keys,
                    selected_index_for_keys,
                    selected_id_for_keys,
                    selection_touched_for_keys,
                );
                providers_for_keys.borrow_mut().pending_publish = true;
                request_scroll(scroll_request_for_keys);
                request_viewport_reset(viewport_reset_for_keys);
                return true;
            }
        }
        drop(history);
        // An empty field is how the Ctrl+H list is normally opened, so it must
        // not bail out here: that guard used to swallow the arrow keys and
        // Enter for the history rows.
        if query.trim().is_empty() && !history_mode_for_keys.get() {
            return false;
        }
        if current_results.is_empty() {
            return false;
        }

        if event.ctrl && event.key == Key::Tab {
            let suffix = inline_completion_for_keys.get();
            if !suffix.is_empty() {
                query_for_keys.set(format!("{query}{suffix}"));
                return true;
            }
        }

        // Match Flow Launcher: plain Tab selects the next result, while
        // Shift+Tab selects the previous result. Ctrl+Tab remains reserved
        // for inline completion above.
        if !event.ctrl && !alt_down && event.key == Key::Tab {
            let count = current_results.len();
            let next = if event.shift {
                selected_index_for_keys
                    .get()
                    .checked_sub(1)
                    .unwrap_or(count - 1)
            } else {
                (selected_index_for_keys.get() + 1) % count
            };
            selection_touched_for_keys.set(true);
            selected_index_for_keys.set(next);
            if let Some(result) = current_results.get(next) {
                selected_id_for_keys.set(result.id.clone());
                let providers = providers_for_keys.borrow();
                refresh_inline_completion(
                    inline_completion_for_keys,
                    &query,
                    &providers.applications,
                    &result.id,
                );
            }
            // Keep the existing row tree intact while changing only selection.
            // Rebuilding the DynList here resets row geometry and prevents the
            // pending scroll request from bringing the next result into view.
            request_scroll(scroll_request_for_keys);
            return true;
        }

        if event.key == Key::Enter && alt_key_is_down() {
            if history_mode_for_keys.get() {
                if let Some(result) = selected_result(
                    &current_results,
                    &selected_id_for_keys.get(),
                    selected_index_for_keys.get(),
                ) {
                    recall_history_row(
                        &result.title,
                        &settings_for_history_for_keys,
                        query_for_keys,
                        query_caret_position_for_keys,
                        history_mode_for_keys,
                        selected_index_for_keys,
                        selected_id_for_keys,
                        selection_touched_for_keys,
                    );
                    providers_for_keys.borrow_mut().pending_publish = true;
                    request_scroll(scroll_request_for_keys);
                }
                return true;
            }
            record_query_history(
                &settings_for_history_for_keys,
                &query_history_for_keys,
                &query,
                &selected_id_for_keys.get(),
                stats_usage_for_keys,
                stats_top_for_keys,
                recent_searches,
            );
            if let Some(result) = selected_result(
                &current_results,
                &selected_id_for_keys.get(),
                selected_index_for_keys.get(),
            ) {
                if let Some(target) = result.target.as_deref() {
                    record_launch(
                        &settings_for_history_for_keys,
                        true,
                        &result.id,
                        &result.title,
                        result_launch_target(&result),
                        stats_top_for_keys,
                    );
                    let _ = launch::open_file_location(target);
                }
            }
            return true;
        }

        if action_mode_for_keys.get() {
            let count = action_items_for_keys.get().len();
            if count == 0 {
                action_mode_for_keys.set(false);
                return true;
            }
            match event.key {
                Key::Up => {
                    action_index_for_keys.set(
                        action_index_for_keys
                            .get()
                            .checked_sub(1)
                            .unwrap_or(count - 1),
                    );
                    action_scroll_pending_for_keys.set(true);
                    return true;
                }
                Key::Down => {
                    action_index_for_keys.set((action_index_for_keys.get() + 1) % count);
                    action_scroll_pending_for_keys.set(true);
                    return true;
                }
                Key::Left | Key::Escape => {
                    action_mode_for_keys.set(false);
                    action_index_for_keys.set(0);
                    size_for_keys.set(
                        i32::from(launcher_width.get()),
                        i32::from(launcher_height.get()),
                    );
                    return true;
                }
                Key::Enter | Key::Space => {
                    if history_mode_for_keys.get() {
                        if let Some(result) = selected_result(
                            &current_results,
                            &selected_id_for_keys.get(),
                            selected_index_for_keys.get(),
                        ) {
                            recall_history_row(
                                &result.title,
                                &settings_for_history_for_keys,
                                query_for_keys,
                                query_caret_position_for_keys,
                                history_mode_for_keys,
                                selected_index_for_keys,
                                selected_id_for_keys,
                                selection_touched_for_keys,
                            );
                            providers_for_keys.borrow_mut().pending_publish = true;
                            request_scroll(scroll_request_for_keys);
                        }
                        return true;
                    }
                    record_query_history(
                        &settings_for_history_for_keys,
                        &query_history_for_keys,
                        &query,
                        &selected_id_for_keys.get(),
                        stats_usage_for_keys,
                        stats_top_for_keys,
                        recent_searches,
                    );
                    if let Some(result) = selected_result(
                        &current_results,
                        &selected_id_for_keys.get(),
                        selected_index_for_keys.get(),
                    ) {
                        if let Some(action) = action_items_for_keys
                            .get()
                            .get(action_index_for_keys.get())
                            .cloned()
                        {
                            let executed = if matches!(action.kind, ActionKind::SetPriority) {
                                let saved = set_result_priority(
                                    &settings_for_priority_for_keys,
                                    priorities_for_keys,
                                    &result,
                                );
                                if saved {
                                    refresh_merged_results(
                                        &providers_for_keys,
                                        query_for_priority_keys,
                                        priorities_for_keys,
                                        results_for_keys,
                                    );
                                }
                                saved
                            } else {
                                execute_result_action(&result, &action.kind)
                            };
                            if executed {
                                // Priority assignment opens nothing. Only actions
                                // that really open or run the result feed usage
                                // ranking, so copying a name or path never
                                // inflates frecency.
                                if matches!(action.kind, ActionKind::Open | ActionKind::RunAsAdmin)
                                {
                                    let baseline =
                                        providers_for_keys.borrow().published_file_baseline.clone();
                                    record_file_pick_for_open(
                                        &settings_for_history_for_keys,
                                        &query,
                                        &result,
                                        history_mode_for_keys.get(),
                                        baseline.as_ref(),
                                    );
                                }
                                record_launch(
                                    &settings_for_history_for_keys,
                                    action_opens_result(&action.kind),
                                    &result.id,
                                    &result.title,
                                    result_launch_target(&result),
                                    stats_top_for_keys,
                                );
                                window_op_for_keys.hide_window();
                            }
                        }
                    }
                    action_mode_for_keys.set(false);
                    size_for_keys.set(
                        i32::from(launcher_width.get()),
                        i32::from(launcher_height.get()),
                    );
                    return true;
                }
                _ => return true,
            }
        }

        if is_run_as_admin_key(&event) {
            record_query_history(
                &settings_for_history_for_keys,
                &query_history_for_keys,
                &query,
                &selected_id_for_keys.get(),
                stats_usage_for_keys,
                stats_top_for_keys,
                recent_searches,
            );
            if let Some(result) = selected_result(
                &current_results,
                &selected_id_for_keys.get(),
                selected_index_for_keys.get(),
            ) {
                if let Some(target) = result.target.as_deref() {
                    if launch::run_as_admin(target) {
                        let baseline = providers_for_keys.borrow().published_file_baseline.clone();
                        record_file_pick_for_open(
                            &settings_for_history_for_keys,
                            &query,
                            &result,
                            history_mode_for_keys.get(),
                            baseline.as_ref(),
                        );
                        record_launch(
                            &settings_for_history_for_keys,
                            true,
                            &result.id,
                            &result.title,
                            result_launch_target(&result),
                            stats_top_for_keys,
                        );
                        window_op_for_keys.hide_window();
                    }
                }
            }
            return true;
        }
        match event.key {
            Key::Up | Key::Down => {
                let count = current_results.len();
                let next = list_cursor_step(count, selected_index_for_keys.get(), event.key);
                selection_touched_for_keys.set(true);
                selected_index_for_keys.set(next);
                if let Some(result) = current_results.get(next) {
                    selected_id_for_keys.set(result.id.clone());
                    let providers = providers_for_keys.borrow();
                    refresh_inline_completion(
                        inline_completion_for_keys,
                        &query,
                        &providers.applications,
                        &result.id,
                    );
                }
                // Preserve the current row geometry so scroll_into_view can
                // move the viewport after the selected result changes.
                request_scroll(scroll_request_for_keys);
                true
            }
            Key::Right => {
                // Ctrl+Right is the input's word-jump: never open the action
                // bar with it, even when the caret sits at the query end.
                if event.ctrl {
                    return false;
                }
                // History rows carry no actions, and opening the bar over them
                // would leave the arrows driving action items while Enter still
                // commits a query.
                if history_mode_for_keys.get() {
                    return false;
                }
                if query_caret_position_for_keys.get() != query_for_keys.get().chars().count() {
                    return false;
                }
                if let Some(result) = selected_result(
                    &current_results,
                    &selected_id_for_keys.get(),
                    selected_index_for_keys.get(),
                ) {
                    let actions = actions_for_result(&result, &plugin_actions_for_keys.borrow());
                    if !actions.is_empty() {
                        action_items_for_keys.set(actions);
                        action_index_for_keys.set(0);
                        action_scroll_pending_for_keys.set(true);
                        action_mode_for_keys.set(true);
                        show_results_for_keys.set(true);
                        size_for_keys.set(i32::from(launcher_width.get()), ACTION_WINDOW_HEIGHT);
                    }
                }
                true
            }
            Key::Enter => {
                if history_mode_for_keys.get() {
                    if let Some(result) = selected_result(
                        &current_results,
                        &selected_id_for_keys.get(),
                        selected_index_for_keys.get(),
                    ) {
                        recall_history_row(
                            &result.title,
                            &settings_for_history_for_keys,
                            query_for_keys,
                            query_caret_position_for_keys,
                            history_mode_for_keys,
                            selected_index_for_keys,
                            selected_id_for_keys,
                            selection_touched_for_keys,
                        );
                        providers_for_keys.borrow_mut().pending_publish = true;
                        request_scroll(scroll_request_for_keys);
                    }
                    return true;
                }
                record_query_history(
                    &settings_for_history_for_keys,
                    &query_history_for_keys,
                    &query,
                    &selected_id_for_keys.get(),
                    stats_usage_for_keys,
                    stats_top_for_keys,
                    recent_searches,
                );
                if let Some(result) = selected_result(
                    &current_results,
                    &selected_id_for_keys.get(),
                    selected_index_for_keys.get(),
                ) {
                    if result.id == "empty-recycle-bin" {
                        // Arm on the false->true edge only: a second Enter while the
                        // native prompt is already in flight must not queue another.
                        // The tick owns the hide and the spawn - hiding from here would
                        // stop the interval timers before that tick could run, and the
                        // prompt would never appear. A key press already asks the host
                        // for an immediate tick, so the prompt follows the gesture.
                        if arm_recycle_confirmation(&recycle_bin_confirmation_for_keys) {
                            super::paint_trace::note("recycle-confirm-armed", "");
                        }
                    } else if result.id == "flux-settings" {
                        settings_visible_for_keys.set(true);
                        let preference = settings_for_history_for_keys
                            .read()
                            .map(|settings| settings.monitor_preference)
                            .unwrap_or_default();
                        let (width, height) =
                            super::window_geometry::settings_window_size(preference);
                        size_for_keys.set(width, height);
                    } else if result.id == "open-recycle-bin" {
                        record_launch(
                            &settings_for_history_for_keys,
                            true,
                            &result.id,
                            &result.title,
                            result_launch_target(&result),
                            stats_top_for_keys,
                        );
                        launch::open_recycle_bin_async();
                        window_op_for_keys.hide_window();
                    } else if let Some(target) = result.target.as_deref() {
                        let baseline = providers_for_keys.borrow().published_file_baseline.clone();
                        record_file_pick_for_open(
                            &settings_for_history_for_keys,
                            &query,
                            &result,
                            history_mode_for_keys.get(),
                            baseline.as_ref(),
                        );
                        record_launch(
                            &settings_for_history_for_keys,
                            true,
                            &result.id,
                            &result.title,
                            result_launch_target(&result),
                            stats_top_for_keys,
                        );
                        launch::open_path_async(target);
                        window_op_for_keys.hide_window();
                    } else if let Some(action) =
                        plugin_actions_for_keys.borrow().get(&result.id).cloned()
                    {
                        // Copying a calculator answer is not a launch.
                        record_launch(
                            &settings_for_history_for_keys,
                            plugin_action_opens(&action),
                            &result.id,
                            &result.title,
                            result_launch_target(&result),
                            stats_top_for_keys,
                        );
                        plugins::execute_async(action);
                        window_op_for_keys.hide_window();
                    }
                }
                true
            }
            _ => false,
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use flux_core::{ResultKind, ResultSource};
    use windui::event::Hotkey;
    use windui::signal::signal;

    /// A registered key handler plus the signals a test needs to arrange the
    /// launcher state before pressing keys. Everything runs headless: the
    /// handler closure only touches op queues, never a native window.
    struct HandlerHarness {
        handler: Box<dyn FnMut(KeyEvent) -> bool>,
        settings: Arc<RwLock<Settings>>,
        query: Signal<String>,
        results: Signal<Vec<SearchResult>>,
        selected_id: Signal<String>,
        action_mode: Signal<bool>,
        action_items: Signal<Vec<ActionItem>>,
        priorities: Signal<Vec<PriorityEntry>>,
        providers: Rc<RefCell<ProviderResults>>,
        plugin_actions: Rc<RefCell<HashMap<String, PluginAction>>>,
        stats_top: Signal<String>,
    }

    fn press(handler: &mut Box<dyn FnMut(KeyEvent) -> bool>, key: Key) -> bool {
        handler(KeyEvent {
            key,
            pressed: true,
            shift: false,
            ctrl: false,
        })
    }

    fn application_row(id: &str, title: &str, target: &str) -> SearchResult {
        SearchResult {
            id: id.to_owned(),
            title: title.to_owned(),
            subtitle: String::from("Application"),
            kind: ResultKind::Application,
            source: ResultSource::ApplicationCatalog,
            target: Some(target.to_owned()),
        }
    }

    fn harness() -> HandlerHarness {
        let mut app = App::new("flux-key-handler-test", 420, 420);
        let activation_handle = app.hotkey_handle(Hotkey::new(Key::Char('F')).ctrl().alt(), |_| {});
        let game_mode_handle = app.hotkey_handle(Hotkey::new(Key::Char('G')).ctrl().alt(), |_| {});
        let window_op = app.window_op_handle();
        let cursor_visibility = app.cursor_visibility_handle();
        let window_size = app.window_size_handle();

        let activation_recording = signal(false);
        let activation_display = signal(String::new());
        let activation_key = signal(String::new());
        let activation_ctrl = signal(false);
        let activation_alt = signal(false);
        let activation_shift = signal(false);
        let activation_meta = signal(false);
        let game_mode_recording = signal(false);
        let game_mode_display = signal(String::new());
        let game_mode_key = signal(String::new());
        let game_mode_ctrl = signal(false);
        let game_mode_alt = signal(false);
        let game_mode_shift = signal(false);
        let game_mode_meta = signal(false);
        let query = signal(String::new());
        let query_caret_position = signal(0_usize);
        let results = signal(Vec::<SearchResult>::new());
        let selected_id = signal(String::new());
        let selected_index = signal(0_usize);
        let scroll_request = signal(false);
        let selection_touched = signal(false);
        let action_mode = signal(false);
        let action_index = signal(0_usize);
        let action_items = signal(Vec::<ActionItem>::new());
        let action_scroll_pending = signal(false);
        let recycle_bin_confirmation = signal(false);
        let plugin_actions: Rc<RefCell<HashMap<String, PluginAction>>> =
            Rc::new(RefCell::new(HashMap::new()));
        let inline_completion = signal(String::new());
        let settings_visible = signal(false);
        let query_history = Rc::new(RefCell::new(Vec::<String>::new()));
        let stats_usage = signal(String::new());
        let stats_top = signal(String::new());
        let history_mode = signal(false);
        let history_cursor = signal(None::<usize>);
        let viewport_reset = signal(0_u64);
        let shared_settings = Arc::new(RwLock::new(Settings::default()));
        let priorities = signal(Vec::<PriorityEntry>::new());
        let providers = Rc::new(RefCell::new(ProviderResults::default()));
        let show_results = signal(true);
        let launcher_width = signal(420_u16);
        let launcher_height = signal(420_u16);
        let recent_searches = signal(String::new());

        let mut app = register_key_handlers(
            app,
            activation_recording,
            activation_display,
            activation_key,
            activation_ctrl,
            activation_alt,
            activation_shift,
            activation_meta,
            activation_handle,
            game_mode_recording,
            game_mode_display,
            game_mode_key,
            game_mode_ctrl,
            game_mode_alt,
            game_mode_shift,
            game_mode_meta,
            game_mode_handle,
            query,
            query_caret_position,
            results,
            selected_id,
            selected_index,
            scroll_request,
            selection_touched,
            action_mode,
            action_index,
            action_items,
            action_scroll_pending,
            recycle_bin_confirmation,
            Rc::clone(&plugin_actions),
            inline_completion,
            settings_visible,
            query_history,
            stats_usage,
            stats_top,
            history_mode,
            history_cursor,
            viewport_reset,
            Arc::clone(&shared_settings),
            priorities,
            Rc::clone(&providers),
            window_op,
            cursor_visibility,
            window_size,
            show_results,
            launcher_width,
            launcher_height,
            recent_searches,
        );

        HandlerHarness {
            handler: app
                .take_key_handler_for_test()
                .expect("key handler must be registered"),
            settings: shared_settings,
            query,
            results,
            selected_id,
            action_mode,
            action_items,
            priorities,
            providers,
            plugin_actions,
            stats_top,
        }
    }

    fn action(kind: ActionKind) -> ActionItem {
        ActionItem {
            id: String::from("row:action"),
            label: String::from("label"),
            kind,
        }
    }

    /// Aligns the provider snapshot with the visible rows so the Enter path
    /// acts on them instead of settling a fresh (empty) generation.
    fn publish_query(harness: &HandlerHarness, query: &str) {
        harness.query.set(query.to_owned());
        harness.providers.borrow_mut().published_query = query.to_owned();
    }

    #[test]
    fn action_bar_copy_file_enter_never_reaches_launch_counts() {
        let mut harness = harness();
        let row = application_row(
            "application:target:c:\\windows\\notepad.exe",
            "Notepad",
            r"C:\Windows\notepad.exe",
        );
        publish_query(&harness, "notepad");
        harness.results.set(vec![row.clone()]);
        harness.selected_id.set(row.id.clone());
        harness.action_mode.set(true);
        // The clipboard write itself is inert while tests run (see
        // clipboard_test_mode); the action still reports executed == true,
        // which is what drives the launch gate.
        harness.action_items.set(vec![action(ActionKind::CopyFile)]);

        assert!(press(&mut harness.handler, Key::Enter));

        let settings = harness.settings.read().unwrap();
        assert!(
            settings.launch_counts.is_empty(),
            "a copy action must not rank the row"
        );
        assert_eq!(harness.stats_top.get(), "No data yet.");
    }

    #[test]
    fn calculator_enter_never_reaches_launch_counts() {
        let mut harness = harness();
        let row = SearchResult {
            id: String::from("builtin:calculator"),
            title: String::from("= 2"),
            subtitle: String::from("Calculator • 1 + 1"),
            kind: ResultKind::Placeholder,
            source: ResultSource::Plugin,
            target: None,
        };
        publish_query(&harness, "1+1");
        harness.results.set(vec![row.clone()]);
        harness.selected_id.set(row.id.clone());
        harness
            .plugin_actions
            .borrow_mut()
            .insert(row.id.clone(), PluginAction::CopyText(String::from("2")));

        assert!(press(&mut harness.handler, Key::Enter));

        let settings = harness.settings.read().unwrap();
        assert!(
            settings.launch_counts.is_empty(),
            "copying a calculator answer must not rank the row"
        );
        assert_eq!(harness.stats_top.get(), "No data yet.");
    }

    #[test]
    fn set_priority_enter_never_reaches_launch_counts() {
        let mut harness = harness();
        let row = application_row(
            "application:target:c:\\windows\\notepad.exe",
            "Notepad",
            r"C:\Windows\notepad.exe",
        );
        publish_query(&harness, "notepad");
        harness.results.set(vec![row.clone()]);
        harness.selected_id.set(row.id.clone());
        harness.action_mode.set(true);
        harness
            .action_items
            .set(vec![action(ActionKind::SetPriority)]);

        assert!(press(&mut harness.handler, Key::Enter));

        let settings = harness.settings.read().unwrap();
        assert!(
            settings.launch_counts.is_empty(),
            "priority assignment must not rank the row"
        );
        assert_eq!(harness.stats_top.get(), "No data yet.");
        assert_eq!(harness.priorities.get().len(), 1);
        assert_eq!(settings.priority_entries.len(), 1);
    }

    #[test]
    fn a_held_settle_consumes_the_acting_key() {
        let mut harness = harness();
        let stale_row = application_row(
            "application:target:c:\\program files\\oracle\\oracle.exe",
            "Oracle",
            r"C:\Program Files\Oracle\oracle.exe",
        );
        harness.query.set(String::from("1+1"));
        harness.providers.borrow_mut().published_query = String::from("or");
        harness.providers.borrow_mut().reset(1, Vec::new(), true);
        harness.results.set(vec![stale_row.clone()]);
        harness.selected_id.set(stale_row.id.clone());

        assert!(press(&mut harness.handler, Key::Enter));
        assert_eq!(harness.results.get(), vec![stale_row]);
        assert_eq!(harness.providers.borrow().published_query, "or");
        assert!(
            harness.settings.read().unwrap().launch_counts.is_empty(),
            "Enter must not launch a row from the previous query while the calculator answer is owed"
        );
    }

    #[test]
    fn settle_skips_history_cycling_and_caret_movement() {
        let enter = KeyEvent {
            key: Key::Enter,
            pressed: true,
            shift: false,
            ctrl: false,
        };
        assert!(settle_needed_for_row_event(
            &enter, false, "or", 2, false, "o"
        ));
        assert!(
            !settle_needed_for_row_event(&enter, false, "or", 2, true, "o"),
            "the Ctrl+H list owns the screen"
        );
        assert!(
            !settle_needed_for_row_event(&enter, false, "or", 2, false, "or"),
            "the panel already shows this generation"
        );

        let up = KeyEvent {
            key: Key::Up,
            pressed: true,
            shift: false,
            ctrl: false,
        };
        assert!(settle_needed_for_row_event(&up, false, "or", 2, false, "o"));
        assert!(
            !settle_needed_for_row_event(&up, true, "or", 2, false, "o"),
            "Alt+Up cycles history instead of acting on rows"
        );
        assert!(
            !settle_needed_for_row_event(&up, true, "or", 2, false, "or"),
            "a history cycle never settles even when the query matches"
        );

        let right = KeyEvent {
            key: Key::Right,
            pressed: true,
            shift: false,
            ctrl: false,
        };
        assert!(
            !settle_needed_for_row_event(&right, false, "or", 0, false, "o"),
            "Right inside the text only moves the caret"
        );
        assert!(
            settle_needed_for_row_event(&right, false, "or", 2, false, "o"),
            "Right at the end of the field acts on the selected row"
        );
        let home = KeyEvent {
            key: Key::Home,
            pressed: true,
            shift: false,
            ctrl: false,
        };
        assert!(!settle_needed_for_row_event(
            &home, false, "or", 0, false, "o"
        ));
    }
}
