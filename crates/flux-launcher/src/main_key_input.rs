//! 主窗口键盘事件处理。
//!
//! 从 `main.rs` 的 `on_key` 闭包整体外移（阶段十一 步骤 2）。闭包原本捕获 30+
//! 个句柄，因此这里用一个 `KeyInputContext` 结构聚合：`Signal` 是 Copy 句柄，
//! `Rc`/`Arc`/窗口句柄按引用访问，函数体内按同名字段解构，保持原实现逐行可对照。
//!
//! 行为约束（§3）：本模块只读取与写入信号，不调用 `show_window` / `hide_window`
//! 之外的生命周期入口；窗口显示/隐藏仍由调用方与既有回调负责。

use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;
use std::sync::{Arc, RwLock};

use flux_core::{PriorityEntry, SearchResult, Settings};
use windui::app::{CursorVisibilityHandle, WindowOpHandle, WindowSizeHandle};
use windui::event::{Key, KeyEvent};
use windui::prelude::Signal;

use crate::hotkeys;
use crate::keyboard::{
    alt_key_is_down, cycle_query_history, handle_action_entry, handle_action_mode,
    handle_copy_shortcut, handle_enter_key, handle_open_location_shortcut,
    handle_result_navigation, handle_run_as_admin_shortcut, is_run_as_admin_key, open_history_mode,
    select_history_result, shift_key_is_down, ActionKeyContext, EnterKeyContext,
};
use crate::plugins;
use crate::query::ProviderResults;
use crate::window_state::request_scroll;

/// 激活热键录制分支所需的状态。
pub(crate) struct ActivationRecorderContext {
    pub(crate) recording: Signal<bool>,
    pub(crate) display: Signal<String>,
    pub(crate) key: Signal<String>,
    pub(crate) ctrl: Signal<bool>,
    pub(crate) alt: Signal<bool>,
    pub(crate) shift: Signal<bool>,
    pub(crate) meta: Signal<bool>,
    pub(crate) handle: windui::app::HotkeyHandle,
}

/// `on_key` 闭包所需的键盘会话状态。
pub(crate) struct KeyInputContext {
    pub(crate) activation: ActivationRecorderContext,
    pub(crate) query: Signal<String>,
    pub(crate) query_caret_position: Signal<usize>,
    pub(crate) results: Signal<Vec<SearchResult>>,
    pub(crate) selected_id: Signal<String>,
    pub(crate) selected_index: Signal<usize>,
    pub(crate) scroll_request: Signal<bool>,
    pub(crate) selection_touched: Signal<bool>,
    pub(crate) action_mode: Signal<bool>,
    pub(crate) action_index: Signal<usize>,
    pub(crate) action_items: Signal<Vec<crate::actions::ActionItem>>,
    pub(crate) action_scroll_pending: Signal<bool>,
    pub(crate) recycle_bin_confirmation: Signal<bool>,
    pub(crate) system_command_confirmation: crate::launcher_dialogs::SystemCommandConfirmationState,
    pub(crate) inline_completion: Signal<String>,
    pub(crate) settings_visible: Signal<bool>,
    pub(crate) history_mode: Signal<bool>,
    pub(crate) history_cursor: Signal<Option<usize>>,
    pub(crate) priorities: Signal<Vec<PriorityEntry>>,
    pub(crate) show_results: Signal<bool>,
    pub(crate) query_for_priority: Signal<String>,
    pub(crate) launcher_width: Signal<u16>,
    pub(crate) launcher_height: Signal<u16>,
    pub(crate) plugin_actions: Rc<RefCell<HashMap<String, plugins::PluginAction>>>,
    pub(crate) query_history: Rc<RefCell<Vec<String>>>,
    pub(crate) settings: Arc<RwLock<Settings>>,
    pub(crate) providers: Rc<RefCell<ProviderResults>>,
    pub(crate) window_op: WindowOpHandle,
    pub(crate) cursor_visibility: CursorVisibilityHandle,
    pub(crate) size: WindowSizeHandle,
}

/// 处理主窗口的一次键盘事件，返回是否已消费该事件。
///
/// 与 `main.rs` 原 `on_key` 闭包逐行等价：录制激活键、复制快捷键、历史模式、
/// 内联补全、Tab 选择、动作模式、以管理员运行、以及上/下/右/回车导航。
pub(crate) fn handle_key_input(event: KeyEvent, keys: &KeyInputContext) -> bool {
    if keys.system_command_confirmation.visible.get() {
        if !event.pressed {
            return true;
        }
        match event.key {
            Key::Escape => keys.system_command_confirmation.dismiss(),
            Key::Left | Key::Right | Key::Tab => keys.system_command_confirmation.toggle_choice(),
            Key::Enter => {
                if let Some(action) = keys.system_command_confirmation.resolve_choice() {
                    plugins::execute_async(action);
                    keys.window_op.hide_window();
                }
            }
            _ => {}
        }
        return true;
    }
    let system_command_confirmation = keys.system_command_confirmation.clone();
    let KeyInputContext {
        activation:
            ActivationRecorderContext {
                recording: activation_recording,
                display: activation_display,
                key: activation_key,
                ctrl: activation_ctrl,
                alt: activation_alt,
                shift: activation_shift,
                meta: activation_meta,
                handle: ref activation_handle,
            },
        query: query_signal,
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
        system_command_confirmation: _,
        inline_completion,
        settings_visible,
        history_mode,
        history_cursor,
        priorities,
        show_results,
        query_for_priority,
        launcher_width,
        launcher_height,
        ref plugin_actions,
        ref query_history,
        ref settings,
        ref providers,
        ref window_op,
        ref cursor_visibility,
        ref size,
    } = *keys;
    if activation_recording.get() {
        if event.pressed {
            if let Some(configuration) =
                hotkeys::capture_config(&event, alt_key_is_down(), hotkeys::meta_key_is_down())
            {
                activation_key.set(configuration.key.clone());
                activation_ctrl.set(configuration.ctrl);
                activation_alt.set(configuration.alt);
                activation_shift.set(configuration.shift);
                activation_meta.set(configuration.meta);
                activation_display.set(hotkeys::display_config(&configuration));
                activation_recording.set(false);
                activation_handle.set_enabled(true);
            }
        }
        return true;
    }
    if !event.pressed || settings_visible.get() {
        return false;
    }
    let alt_down = alt_key_is_down();
    if !event.ctrl && !alt_down && matches!(event.key, Key::Char(_) | Key::Backspace | Key::Delete)
    {
        history_cursor.set(None);
        cursor_visibility.hide();
    }
    if event.ctrl
        && (event.shift || shift_key_is_down())
        && matches!(
            event.key,
            Key::Other(0x43) | Key::Char('c') | Key::Char('C')
        )
    {
        return handle_copy_shortcut(
            true,
            event.shift,
            shift_key_is_down(),
            &results.get(),
            selected_id,
            selected_index,
        );
    }
    if event.ctrl
        && !event.shift
        && !shift_key_is_down()
        && matches!(
            event.key,
            Key::Other(0x43) | Key::Char('c') | Key::Char('C')
        )
    {
        return handle_copy_shortcut(
            false,
            event.shift,
            shift_key_is_down(),
            &results.get(),
            selected_id,
            selected_index,
        );
    }
    if event.ctrl
        && matches!(
            event.key,
            Key::Other(0x48) | Key::Char('h') | Key::Char('H')
        )
    {
        let history = query_history.borrow();
        return open_history_mode(
            &history,
            query_signal,
            history_mode,
            history_cursor,
            action_mode,
            action_items,
            inline_completion,
            selected_index,
            selected_id,
            results,
            show_results,
            size,
            launcher_width,
            launcher_height,
        );
    }
    let query = query_signal.get();
    let history = query_history.borrow();
    if history_mode.get() && !event.ctrl && !event.shift && matches!(event.key, Key::Up | Key::Down)
    {
        return handle_result_navigation(
            event.key,
            &results.get(),
            selected_id,
            selected_index,
            selection_touched,
            scroll_request,
        );
    }
    if event.key == Key::Enter
        && select_history_result(
            history_mode,
            query_signal,
            query_caret_position,
            &results.get(),
            selected_id,
            selected_index,
        )
    {
        return true;
    }
    if alt_down && !event.ctrl && !event.shift && matches!(event.key, Key::Up | Key::Down) {
        return cycle_query_history(
            &history,
            event.key,
            history_cursor,
            history_mode,
            query_signal,
        );
    }
    if !event.ctrl && !event.shift && event.key == Key::Up && history_cursor.get().is_some() {
        return cycle_query_history(
            &history,
            event.key,
            history_cursor,
            history_mode,
            query_signal,
        );
    }
    if !history_mode.get()
        && event.key == Key::Up
        && !alt_down
        && !event.ctrl
        && !event.shift
        && query.trim().is_empty()
    {
        if let Some(latest) = history.last() {
            history_cursor.set(Some(history.len() - 1));
            query_signal.set(latest.clone());
            return true;
        }
    }
    drop(history);
    if query.trim().is_empty() {
        return false;
    }
    let current_results = results.get();
    if current_results.is_empty() {
        return false;
    }

    if event.ctrl && event.key == Key::Tab {
        let suffix = inline_completion.get();
        if !suffix.is_empty() {
            query_signal.set(format!("{query}{suffix}"));
            return true;
        }
    }

    // Match Flow Launcher: plain Tab selects the next result, while
    // Shift+Tab selects the previous result. Ctrl+Tab remains reserved
    // for inline completion above.
    if !event.ctrl && !alt_down && event.key == Key::Tab {
        let count = current_results.len();
        let next = if event.shift {
            selected_index.get().checked_sub(1).unwrap_or(count - 1)
        } else {
            (selected_index.get() + 1) % count
        };
        selection_touched.set(true);
        selected_index.set(next);
        if let Some(result) = current_results.get(next) {
            selected_id.set(result.id.clone());
        }
        // Keep the existing row tree intact while changing only selection.
        // Rebuilding the DynList here resets row geometry and prevents the
        // pending scroll request from bringing the next result into view.
        request_scroll(scroll_request);
        return true;
    }

    if event.key == Key::Enter && alt_key_is_down() {
        return handle_open_location_shortcut(
            history_mode,
            query_signal,
            query_history,
            settings,
            &current_results,
            selected_id,
            selected_index,
        );
    }

    if action_mode.get() {
        return handle_action_mode(
            event.key,
            &ActionKeyContext {
                action_mode,
                action_index,
                action_items,
                action_scroll_pending,
                history_mode,
                query: query_signal,
                query_history: Rc::clone(query_history),
                current_results: current_results.clone(),
                selected_id,
                selected_index,
                settings: Arc::clone(settings),
                priorities,
                providers: Rc::clone(providers),
                priority_query: query_for_priority,
                results,
                window_op: window_op.clone(),
                window_size: size.clone(),
                launcher_width,
                launcher_height,
            },
        );
    }

    if is_run_as_admin_key(&event) {
        return handle_run_as_admin_shortcut(
            query_signal,
            query_history,
            settings,
            &current_results,
            selected_id,
            selected_index,
            window_op,
        );
    }
    match event.key {
        Key::Up | Key::Down => handle_result_navigation(
            event.key,
            &current_results,
            selected_id,
            selected_index,
            selection_touched,
            scroll_request,
        ),
        Key::Right => handle_action_entry(
            query_signal,
            query_caret_position,
            &current_results,
            selected_id,
            selected_index,
            plugin_actions,
            action_items,
            action_index,
            action_scroll_pending,
            action_mode,
            show_results,
            size,
            launcher_width,
        ),
        Key::Enter => handle_enter_key(&EnterKeyContext {
            history_mode,
            query: query_signal,
            query_caret_position,
            query_history: Rc::clone(query_history),
            settings: Arc::clone(settings),
            current_results: current_results.clone(),
            selected_id,
            selected_index,
            recycle_bin_confirmation,
            system_command_confirmation,
            settings_visible,
            window_size: size.clone(),
            window_op: window_op.clone(),
            plugin_actions: Rc::clone(plugin_actions),
        }),
        _ => false,
    }
}
