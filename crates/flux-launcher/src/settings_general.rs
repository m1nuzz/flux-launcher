use windui::prelude::*;

use super::settings_actions::{check_for_updates_now, install_update};
use super::settings_shell::{settings_group, settings_scroll_gutter};
use super::settings_ui::SettingsUi;
use super::ui_constants::CURRENT_VERSION;

pub(crate) fn build_general_tab(ui: &SettingsUi) -> Element {
    let settings_tab = ui.settings_tab;
    let activation_recording = ui.activation_recording;
    let activation_handle = ui.activation_handle.clone();
    let game_mode_enabled = ui.game_mode_hotkey_enabled;
    let game_mode_recording = ui.game_mode_recording;
    let game_mode_handle = ui.game_mode_handle.clone();
    let update_available = ui.update_available;
    let update_installing = ui.update_installing;
    let ui_for_check = ui.clone();
    let ui_for_install = ui.clone();

    Element::scroll()
        .weight(1.0)
        .visible_when(move || settings_tab.get() == 0)
        .child(
            Element::row()
                .width_match()
                .child(
                    Element::col()
                        .weight(1.0)
                        .spacing(16)
                        .child(settings_group(
                            "Activation",
                            vec![
                                Element::setting_row_desc(
                                    "Activation key",
                                    "Press the key combination that opens the launcher",
                                    Element::row()
                                        .spacing(8)
                                        .cross(Align::Center)
                                        .child(
                                            Element::label_signal(ui.activation_display)
                                                .padding_xy(10, 6)
                                                .bg(Color::rgba(255, 255, 255, 24))
                                                .corner(8.0),
                                        )
                                        .child(
                                            Element::button("Record key")
                                                .small()
                                                .on_click(move |ctx| {
                                                    activation_recording.set(true);
                                                    activation_handle.set_enabled(false);
                                                    ctx.toast_ok("Press the desired activation key");
                                                }),
                                        ),
                                ),
                                Element::row()
                                    .width_match()
                                    .spacing(10)
                                    .cross(Align::Center)
                                    .child(Element::flex_spacer())
                                    .child(
                                        Element::label("Modifiers:")
                                            .font_size(11.0)
                                            .fg_role(Role::TextSubtle),
                                    )
                                    .child(Element::checkbox("Ctrl", ui.activation_ctrl))
                                    .child(Element::checkbox("Alt", ui.activation_alt))
                                    .child(Element::checkbox("Shift", ui.activation_shift))
                                    .child(Element::checkbox("Windows", ui.activation_meta)),
                                Element::label("Click Record key, then press one key or a key combination")
                                    .font_size(11.0)
                                    .fg_role(Role::TextSubtle)
                                    .visible_when(move || activation_recording.get()),
                                Element::setting_row_desc(
                                    "Fullscreen protection",
                                    "Ignore activation while another app is fullscreen",
                                    Element::switch(ui.ignore_fullscreen),
                                ),
                            ],
                        ))
                        .child(settings_group(
                            "Behavior",
                            vec![
                                Element::setting_row_desc(
                                    "Game Mode",
                                    "Suppress the launcher until manually disabled",
                                    Element::switch(ui.game_mode),
                                ),
                                Element::setting_row_desc(
                                    "Keyboard layout",
                                    "Start typing in English and restore the previous layout on hide",
                                    Element::switch(ui.switch_to_english_layout),
                                ),
                                Element::setting_row_desc(
                                    "Query on activation",
                                    "Clear the previous query when opened with the global hotkey",
                                    Element::switch(ui.clear_query_on_activation),
                                ),
                                Element::setting_row_desc(
                                    "Rank frequently opened apps higher",
                                    "Off keeps application results (including .cmd, .bat and .url shortcuts) ordered by match quality only; on ranks them by match quality and launch history",
                                    Element::switch(ui.prioritize_frequent_apps),
                                ),
                                Element::setting_row_desc(
                                    "Rank frequently opened files higher",
                                    "Off keeps files and folders newest first; on ranks them by match quality and launch history",
                                    Element::switch(ui.prioritize_frequent_files),
                                ),
                                Element::setting_row_desc(
                                    "Remember the result picked for each query",
                                    "Lifts the exact result you chose last time when you type the same query again, even when its match is weaker or its usage score is lower",
                                    Element::switch(ui.remember_query_picks),
                                ),
                                Element::setting_row_desc(
                                    "Windows startup",
                                    "Start Flux automatically with Windows",
                                    Element::switch(ui.start_with_windows),
                                ),
                                Element::setting_row_desc(
                                    "Open launcher on",
                                    "The launcher window appears on the chosen display",
                                    Element::col()
                                        .spacing(6)
                                        .child(Element::radio(
                                            "Primary display",
                                            ui.monitor_preference,
                                            0,
                                        ))
                                        .child(Element::radio(
                                            "Display with the mouse cursor",
                                            ui.monitor_preference,
                                            1,
                                        ))
                                        .child(Element::radio(
                                            "Display with the focused window",
                                            ui.monitor_preference,
                                            2,
                                        )),
                                ),
                            ],
                        ))
                        .child(settings_group(
                            "Game Mode shortcut",
                            vec![
                                Element::setting_row_desc(
                                    "Shortcut enabled",
                                    "Toggle Game Mode with a global shortcut",
                                    Element::switch(ui.game_mode_hotkey_enabled),
                                ),
                                Element::setting_row_desc(
                                    "Game Mode key",
                                    "Press the combination that toggles Game Mode",
                                    Element::row()
                                        .spacing(8)
                                        .cross(Align::Center)
                                        .child(
                                            Element::label_signal(ui.game_mode_display)
                                                .padding_xy(10, 6)
                                                .bg(Color::rgba(255, 255, 255, 24))
                                                .corner(8.0),
                                        )
                                        .child(
                                            Element::button("Record key")
                                                .small()
                                                .enabled_when(move || game_mode_enabled.get())
                                                .on_click(move |ctx| {
                                                    game_mode_recording.set(true);
                                                    game_mode_handle.set_enabled(false);
                                                    ctx.toast_ok("Press the desired Game Mode key");
                                                }),
                                        ),
                                ),
                                Element::row()
                                    .width_match()
                                    .spacing(10)
                                    .cross(Align::Center)
                                    .child(Element::flex_spacer())
                                    .child(
                                        Element::label("Modifiers:")
                                            .font_size(11.0)
                                            .fg_role(Role::TextSubtle),
                                    )
                                    .child(Element::checkbox("Ctrl", ui.game_mode_ctrl))
                                    .child(Element::checkbox("Alt", ui.game_mode_alt))
                                    .child(Element::checkbox("Shift", ui.game_mode_shift))
                                    .child(Element::checkbox("Windows", ui.game_mode_meta)),
                            ],
                        ))
                        .child(settings_group(
                            "Updates",
                            vec![
                                Element::setting_row_desc(
                                    "Check for updates",
                                    "Check stable GitHub releases automatically",
                                    Element::switch(ui.update_checks_enabled),
                                ),
                                Element::setting_row_desc(
                                    "Check interval",
                                    "How often Flux looks for a stable release",
                                    Element::row()
                                        .spacing(8)
                                        .cross(Align::Center)
                                        .child(
                                            Element::text_input(ui.update_interval_hours, "24")
                                                .width(76),
                                        )
                                        .child(Element::label("hours").font_size(11.0)),
                                ),
                                Element::setting_row_desc(
                                    "Automatic install",
                                    "Install stable updates automatically",
                                    Element::switch(ui.auto_install_updates),
                                ),
                                Element::row()
                                    .width_match()
                                    .spacing(10)
                                    .cross(Align::Center)
                                    .padding_xy(0, 4)
                                    .child(
                                        Element::col()
                                            .weight(1.0)
                                            .spacing(4)
                                            .child(
                                                Element::label_signal(ui.update_status)
                                                    .font_size(11.0)
                                                    .fg_role(Role::TextSubtle)
                                                    .max_lines(2)
                                                    .truncate(Truncate::End)
                                                    .width_match(),
                                            )
                                            .child(Element::badge_intent(
                                                format!("Current version: {CURRENT_VERSION}"),
                                                Intent::Neutral,
                                            )),
                                    )
                                    .child(
                                        Element::button("Check now")
                                            .small()
                                            .on_click(move |ctx| {
                                                check_for_updates_now(&ui_for_check, ctx)
                                            }),
                                    )
                                    .child(
                                        Element::button("Install now")
                                            .small()
                                            .visible_when(move || {
                                                update_available.get().is_some()
                                                    && !update_installing.get()
                                            })
                                            .on_click(move |ctx| {
                                                install_update(&ui_for_install, ctx)
                                            }),
                                    ),
                            ],
                        )),
                )
                .child(settings_scroll_gutter()),
        )
}
