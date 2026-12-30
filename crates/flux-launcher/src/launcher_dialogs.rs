use std::cell::RefCell;
use std::rc::Rc;
use std::sync::{Arc, RwLock};

use flux_core::{SearchResult, Settings};
use windui::core::EventCtx;
use windui::prelude::{signal, Align, Color, Element, Signal, Truncate};

use crate::everything;
use crate::i18n::I18nHub;
use crate::launch;
use crate::plugins::{self, PluginAction};
use crate::settings_state::save_settings;

pub(crate) struct EverythingInstallPromptContext {
    pub(crate) visible: Signal<bool>,
    pub(crate) status: Signal<String>,
    pub(crate) settings: Arc<RwLock<Settings>>,
    pub(crate) i18n_hub: I18nHub,
}

pub(crate) fn everything_install_prompt(context: EverythingInstallPromptContext) -> Element {
    let EverythingInstallPromptContext {
        visible,
        status,
        settings,
        i18n_hub,
    } = context;
    let close_visible = visible;
    let decline_visible = visible;
    let install_visible = visible;
    let close_settings = Arc::clone(&settings);
    let decline_settings = Arc::clone(&settings);
    let install_settings = Arc::clone(&settings);
    let install_status = status;

    Element::dialog_glass_panel(
        visible,
        t!("everything.install").into_owned(),
        400,
        move |_| {
            close_visible.set(false);
            mark_everything_prompt_seen(&close_settings);
        },
        Element::col()
            .spacing(10)
            .child(
                Element::label(
                    i18n_hub.tr(|| t!("everything.prompt_install_question").into_owned()),
                )
                .font_size(13.0)
                .fg(Color::rgba(245, 248, 255, 245)),
            )
            .child(
                Element::label(i18n_hub.tr(|| t!("everything.prompt_winget_command").into_owned()))
                    .font_size(11.0)
                    .fg(Color::rgba(235, 241, 255, 180))
                    .max_lines(2)
                    .truncate(Truncate::End),
            ),
        Element::row()
            .width_match()
            .spacing(8)
            .child(Element::flex_spacer())
            .child(
                Element::button(i18n_hub.tr(|| t!("everything.not_now").into_owned()))
                    .neutral()
                    .outline_soft()
                    .on_click(move |_| {
                        decline_visible.set(false);
                        mark_everything_prompt_seen(&decline_settings);
                    }),
            )
            .child(
                Element::button(i18n_hub.tr(|| t!("everything.install").into_owned())).on_click(
                    move |ctx| {
                        install_visible.set(false);
                        mark_everything_prompt_seen(&install_settings);
                        match everything::launch_winget_install() {
                            Ok(()) => {
                                install_status.set(t!("everything.install_started").into_owned());
                                ctx.toast_ok(t!("everything.install_started_toast"));
                            }
                            Err(error) => {
                                install_status.set(error.clone());
                                ctx.toast_ok(error);
                            }
                        }
                    },
                ),
            )
            .padding_edges(0, 0, 0, 12),
    )
}

fn mark_everything_prompt_seen(settings: &Arc<RwLock<Settings>>) {
    if let Ok(mut settings) = settings.write() {
        settings.everything_install_prompt_seen = true;
        let _ = save_settings(&settings);
    }
}

pub(crate) struct RecycleBinDialogContext {
    pub(crate) visible: Signal<bool>,
    pub(crate) status: Signal<String>,
    pub(crate) i18n_hub: I18nHub,
}

pub(crate) fn recycle_bin_dialog(context: RecycleBinDialogContext) -> Element {
    let RecycleBinDialogContext {
        visible,
        status,
        i18n_hub,
    } = context;
    let close_visible = visible;
    let cancel_visible = visible;
    let empty_visible = visible;
    let empty_status = status;

    Element::dialog_panel(
        visible,
        t!("recycle_bin.title").into_owned(),
        360,
        move |_| close_visible.set(false),
        Element::col()
            .spacing(8)
            .child(
                Element::label(i18n_hub.tr(|| t!("recycle_bin.warning").into_owned()))
                    .font_size(13.0)
                    .fg(Color::rgba(245, 248, 255, 245)),
            )
            .child(
                Element::label(t!("recycle_bin.irreversible"))
                    .font_size(12.0)
                    .fg(Color::rgba(255, 190, 190, 235)),
            ),
        Element::row()
            .width_match()
            .spacing(8)
            .child(Element::flex_spacer())
            .child(
                Element::button(t!("common.cancel"))
                    .neutral()
                    .outline_soft()
                    .on_click(move |_| cancel_visible.set(false)),
            )
            .child(
                Element::button(t!("recycle_bin.title"))
                    .danger()
                    .on_click(move |_| {
                        empty_visible.set(false);
                        if launch::empty_recycle_bin() {
                            empty_status.set(t!("recycle_bin.emptied").into_owned());
                        } else {
                            empty_status.set(t!("recycle_bin.empty_failed").into_owned());
                        }
                    }),
            ),
    )
}

#[derive(Clone)]
pub(crate) struct SystemCommandConfirmationState {
    pub(crate) visible: Signal<bool>,
    message: Signal<String>,
    yes_selected: Signal<bool>,
    no_marker: Signal<String>,
    yes_marker: Signal<String>,
    pending_action: Rc<RefCell<Option<PluginAction>>>,
}

impl SystemCommandConfirmationState {
    pub(crate) fn new() -> Self {
        Self {
            visible: signal(false),
            message: signal(String::new()),
            yes_selected: signal(false),
            no_marker: signal(String::from("●")),
            yes_marker: signal(String::from("○")),
            pending_action: Rc::new(RefCell::new(None)),
        }
    }

    pub(crate) fn dismiss(&self) {
        self.visible.set(false);
        self.pending_action.borrow_mut().take();
        self.set_yes_selected(false);
    }

    pub(crate) fn toggle_choice(&self) {
        self.set_yes_selected(!self.yes_selected.get());
    }

    pub(crate) fn resolve_choice(&self) -> Option<PluginAction> {
        let confirm = self.yes_selected.get();
        let action = self.pending_action.borrow_mut().take();
        self.dismiss();
        if confirm {
            action
        } else {
            None
        }
    }

    fn confirm(&self) -> Option<PluginAction> {
        let action = self.pending_action.borrow_mut().take();
        self.dismiss();
        action
    }

    fn set_yes_selected(&self, yes_selected: bool) {
        self.yes_selected.set(yes_selected);
        self.no_marker
            .set(if yes_selected { "○" } else { "●" }.into());
        self.yes_marker
            .set(if yes_selected { "●" } else { "○" }.into());
    }

    /// 仅拦截关机和重启；确认前不启动系统命令。
    pub(crate) fn request_if_needed(&self, result: &SearchResult, action: &PluginAction) -> bool {
        let is_restart = match result.id.as_str() {
            "system-command:shutdown" => false,
            "system-command:restart" => true,
            _ => return false,
        };
        let PluginAction::RunCommand { .. } = action else {
            return false;
        };
        let mut pending_action = action.clone();
        let PluginAction::RunCommand { arguments, .. } = &mut pending_action else {
            return false;
        };
        if command_timeout(arguments).is_none() {
            arguments.push_str(" /t 0");
        }
        self.set_yes_selected(false);
        let seconds = command_timeout(arguments).unwrap_or_default();
        let message = match (is_restart, seconds) {
            (false, 0) => t!("builtin.system.confirm_shutdown_now").into_owned(),
            (false, seconds) => {
                t!("builtin.system.confirm_shutdown_timeout", seconds = seconds).into_owned()
            }
            (true, 0) => t!("builtin.system.confirm_restart_now").into_owned(),
            (true, seconds) => {
                t!("builtin.system.confirm_restart_timeout", seconds = seconds).into_owned()
            }
        };
        self.message.set(message);
        *self.pending_action.borrow_mut() = Some(pending_action);
        self.visible.set(true);
        true
    }
}

fn command_timeout(arguments: &str) -> Option<u32> {
    let mut parts = arguments.split_whitespace();
    while let Some(part) = parts.next() {
        if part.eq_ignore_ascii_case("/t") {
            return parts.next()?.parse().ok();
        }
    }
    None
}

pub(crate) fn system_command_confirmation_dialog(
    state: SystemCommandConfirmationState,
    i18n_hub: I18nHub,
) -> Element {
    let visible = state.visible;
    let message = state.message;
    let cancel_state = state.clone();
    let confirm_state = state.clone();
    let no_label = i18n_hub.tr(|| t!("builtin.system.confirm_no").into_owned());
    let yes_label = i18n_hub.tr(|| t!("builtin.system.confirm_yes").into_owned());
    let title = i18n_hub.tr(|| t!("builtin.system.confirm_title").into_owned());
    let hint = i18n_hub.tr(|| t!("builtin.system.confirm_hint").into_owned());

    let no_choice = confirmation_choice(no_label, state.no_marker, move |_| cancel_state.dismiss());
    let yes_choice = confirmation_choice(yes_label, state.yes_marker, move |ctx| {
        if let Some(action) = confirm_state.confirm() {
            plugins::execute_async(action);
            ctx.hide_window();
        }
    });

    let panel = Element::col()
        .width(360)
        .bg(Color::rgba(29, 32, 40, 255))
        .border(Color::rgba(255, 255, 255, 54), 1)
        .corner(16.0)
        .padding(24)
        .spacing(14)
        .child(
            Element::label(title)
                .font_size(18.0)
                .font_weight(700)
                .fg(Color::rgba(250, 251, 255, 255)),
        )
        .child(
            Element::label_signal(message)
                .font_size(14.0)
                .fg(Color::rgba(239, 242, 248, 255))
                .max_lines(3)
                .truncate(Truncate::End),
        )
        .child(
            Element::label(hint)
                .font_size(11.0)
                .fg(Color::rgba(185, 192, 205, 255))
                .max_lines(2)
                .truncate(Truncate::End),
        )
        .child(
            Element::row()
                .width_match()
                .cross(Align::Center)
                .spacing(12)
                .child(no_choice)
                .child(yes_choice),
        );

    Element::dialog(visible, panel)
}

fn confirmation_choice(
    label: Signal<String>,
    marker: Signal<String>,
    on_click: impl FnMut(&mut EventCtx) + 'static,
) -> Element {
    Element::row()
        .width(140)
        .height(44)
        .cross(Align::Center)
        .spacing(9)
        .padding_xy(12, 0)
        .bg(Color::rgba(47, 51, 61, 255))
        .border(Color::rgba(255, 255, 255, 48), 1)
        .corner(10.0)
        .child(
            Element::label_signal(marker)
                .width(16)
                .font_size(14.0)
                .font_weight(700)
                .fg(Color::rgba(128, 184, 255, 255)),
        )
        .child(
            Element::label_signal(label)
                .font_size(14.0)
                .font_weight(600)
                .fg(Color::rgba(246, 248, 252, 255)),
        )
        .clickable()
        .on_click(on_click)
}

#[cfg(test)]
mod system_command_confirmation_tests {
    use super::SystemCommandConfirmationState;
    use crate::plugins::PluginAction;

    fn pending_shutdown() -> PluginAction {
        PluginAction::RunCommand {
            program: String::from("shutdown.exe"),
            arguments: String::from("/s /t 0"),
        }
    }

    #[test]
    fn confirmation_defaults_to_no_and_enter_dismisses() {
        let state = SystemCommandConfirmationState::new();
        state.visible.set(true);
        *state.pending_action.borrow_mut() = Some(pending_shutdown());

        assert!(!state.yes_selected.get());
        assert!(state.resolve_choice().is_none());
        assert!(!state.visible.get());
        assert!(state.pending_action.borrow().is_none());
    }

    #[test]
    fn toggling_choice_to_yes_returns_pending_command() {
        let state = SystemCommandConfirmationState::new();
        state.visible.set(true);
        *state.pending_action.borrow_mut() = Some(pending_shutdown());
        state.toggle_choice();

        assert!(state.yes_selected.get());
        assert!(matches!(
            state.resolve_choice(),
            Some(PluginAction::RunCommand { program, arguments })
                if program == "shutdown.exe" && arguments == "/s /t 0"
        ));
        assert!(!state.visible.get());
        assert!(state.pending_action.borrow().is_none());
        assert!(!state.yes_selected.get());
    }

    #[test]
    fn dismissing_confirmation_discards_pending_command() {
        let state = SystemCommandConfirmationState::new();
        state.visible.set(true);
        state.toggle_choice();
        *state.pending_action.borrow_mut() = Some(pending_shutdown());

        state.dismiss();

        assert!(!state.visible.get());
        assert!(state.pending_action.borrow().is_none());
        assert!(!state.yes_selected.get());
    }
}
