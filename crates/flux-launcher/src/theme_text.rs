use std::sync::{Arc, RwLock};

use flux_core::{path_query_body, ResultKind, SearchResult, Settings};
use windui::app::ThemeHandle;
use windui::core::EventCtx;
use windui::event::Key;
use windui::prelude::*;

use super::accent;
use super::ui_constants::LAUNCHER_FONT_FAMILY;

fn custom_selection_color_rgb(value: u32) -> (u8, u8, u8) {
    (
        ((value >> 16) & 0xff) as u8,
        ((value >> 8) & 0xff) as u8,
        (value & 0xff) as u8,
    )
}

pub(crate) fn selection_color_for_settings(settings: &Settings) -> Color {
    let (r, g, b) = if settings.use_system_accent {
        accent::system_accent_rgb()
            .unwrap_or_else(|| custom_selection_color_rgb(settings.custom_selection_color))
    } else {
        custom_selection_color_rgb(settings.custom_selection_color)
    };
    Color::rgba(r, g, b, 84)
}

pub(crate) fn selection_color_hex(value: u32) -> String {
    format!("#{value:06X}")
}

pub(crate) fn parse_selection_color(value: &str) -> Option<u32> {
    let trimmed = value.trim().trim_start_matches('#');
    (trimmed.len() == 6)
        .then(|| u32::from_str_radix(trimmed, 16).ok())
        .flatten()
}

/// RGB (0-255) to HSV with hue in degrees [0, 360) and saturation/value in [0, 1].
/// Achromatic colors report hue 0 by convention.
pub(crate) fn rgb_to_hsv(red: u8, green: u8, blue: u8) -> (f32, f32, f32) {
    let r = f32::from(red) / 255.0;
    let g = f32::from(green) / 255.0;
    let b = f32::from(blue) / 255.0;
    let max = r.max(g).max(b);
    let min = r.min(g).min(b);
    let delta = max - min;
    let hue = if delta <= f32::EPSILON {
        0.0
    } else if max == r {
        60.0 * (((g - b) / delta) % 6.0)
    } else if max == g {
        60.0 * (((b - r) / delta) + 2.0)
    } else {
        60.0 * (((r - g) / delta) + 4.0)
    };
    let hue = if hue < 0.0 { hue + 360.0 } else { hue };
    let saturation = if max <= f32::EPSILON {
        0.0
    } else {
        delta / max
    };
    (hue, saturation, max)
}

/// HSV (hue degrees, saturation/value in [0, 1]) to RGB (0-255), rounded.
pub(crate) fn hsv_to_rgb(hue: f32, saturation: f32, value: f32) -> (u8, u8, u8) {
    let h = hue.rem_euclid(360.0);
    let s = saturation.clamp(0.0, 1.0);
    let v = value.clamp(0.0, 1.0);
    let c = v * s;
    let x = c * (1.0 - ((h / 60.0) % 2.0 - 1.0).abs());
    let m = v - c;
    let (r, g, b) = match (h / 60.0).floor() as u32 {
        0 => (c, x, 0.0),
        1 => (x, c, 0.0),
        2 => (0.0, c, x),
        3 => (0.0, x, c),
        4 => (x, 0.0, c),
        _ => (c, 0.0, x),
    };
    (
        ((r + m) * 255.0).round() as u8,
        ((g + m) * 255.0).round() as u8,
        ((b + m) * 255.0).round() as u8,
    )
}

pub(crate) fn hsv_to_selection_u32(hue: f32, saturation: f32, value: f32) -> u32 {
    let (r, g, b) = hsv_to_rgb(hue, saturation, value);
    (u32::from(r) << 16) | (u32::from(g) << 8) | u32::from(b)
}

/// Resolve the effective selection color from the Visual-tab controls without
/// touching stored settings: invalid hex falls back to the built-in default,
/// mirroring the historical Apply behavior.
pub(crate) fn resolve_selection_color(use_system_accent: bool, hex_text: &str) -> (u32, Color) {
    let rgb = parse_selection_color(hex_text).unwrap_or(0x4c8bf4);
    let (r, g, b) = effective_selection_rgb(use_system_accent, hex_text);
    (rgb, Color::rgba(r, g, b, 84))
}

/// Opaque RGB actually used for selection chrome: the Windows accent when the
/// toggle is on (custom color as fallback), otherwise the custom color.
pub(crate) fn effective_selection_rgb(use_system_accent: bool, hex_text: &str) -> (u8, u8, u8) {
    let fallback = custom_selection_color_rgb(parse_selection_color(hex_text).unwrap_or(0x4c8bf4));
    if use_system_accent {
        accent::system_accent_rgb().unwrap_or(fallback)
    } else {
        fallback
    }
}

/// Same as [`effective_selection_rgb`], read from stored settings.
pub(crate) fn selection_rgb_for_settings(settings: &Settings) -> (u8, u8, u8) {
    let fallback = custom_selection_color_rgb(settings.custom_selection_color);
    if settings.use_system_accent {
        accent::system_accent_rgb().unwrap_or(fallback)
    } else {
        fallback
    }
}

/// Push one effective color to both the search-row highlight signal (translucent)
/// and the runtime theme accent + text-input selection (opaque), so Primary
/// buttons, the selected tab, checkboxes, sliders and toggles follow the same
/// color instead of staying theme-blue. Triggers a repaint via the handle.
pub(crate) fn push_selection_appearance(
    theme: &ThemeHandle,
    selection_color: Signal<Color>,
    rgb: (u8, u8, u8),
) {
    selection_color.set(Color::rgba(rgb.0, rgb.1, rgb.2, 84));
    // Primary buttons/tabs/checkboxes/sliders read bg from palette.accent but
    // hover/press from the hand-tuned accent_hover/accent_active pair, which stay
    // theme-blue unless updated too. Hover darkens the same hue and press darkens
    // further (no lightening: a fixed-direction shift must stay visible, and a
    // large darken factor keeps feedback perceptible even on very bright or very
    // dim custom colors where a small lighten/darken dissolves).
    let accent = Color::rgb(rgb.0, rgb.1, rgb.2);
    theme.update(|t| {
        t.palette.accent = accent;
        t.palette.accent_hover = accent.darken(0.18);
        t.palette.accent_active = accent.darken(0.32);
        t.input.selection = Some(Color::rgba(rgb.0, rgb.1, rgb.2, 150));
    });
}

/// Single staging path for the accent toggle + custom color used by both settings
/// tabs. Writes the flag and parsed color into stored settings, refreshes the
/// live selection signal (result rows repaint from it) and normalizes the hex
/// field. Callers keep their own save call so each Apply writes exactly once.
pub(crate) fn stage_selection_color(
    use_system_accent: Signal<bool>,
    custom_selection_color: Signal<String>,
    selection_color: Signal<Color>,
    theme: &ThemeHandle,
    shared_settings: &Arc<RwLock<Settings>>,
    ctx: &mut EventCtx,
) -> bool {
    let valid = parse_selection_color(&custom_selection_color.get()).is_some();
    let flag = use_system_accent.get();
    let text = custom_selection_color.get();
    let (rgb, _) = resolve_selection_color(flag, &text);
    let Ok(mut settings) = shared_settings.write() else {
        ctx.toast_ok("Could not lock Flux settings");
        return false;
    };
    settings.use_system_accent = flag;
    settings.custom_selection_color = rgb;
    push_selection_appearance(theme, selection_color, effective_selection_rgb(flag, &text));
    custom_selection_color.set(selection_color_hex(rgb));
    if !valid {
        ctx.toast_ok("Invalid hex color, restored default #4C8BF4");
    }
    true
}

pub(crate) fn selection_palette(
    custom_selection_color: Signal<String>,
    color_hsv: Signal<(f32, f32, f32)>,
    selection_color: Signal<Color>,
    theme: &ThemeHandle,
) -> Element {
    const COLORS: &[u32] = &[
        0x4c8bf4, 0x0078d4, 0x00a4ef, 0x107c10, 0x498205, 0xffb900, 0xd83b01, 0xe74856, 0x8764b8,
        0x744da9, 0x038387, 0x605e5c,
    ];
    let mut row = Element::row().spacing(6).width_match();
    for &value in COLORS {
        let label = selection_color_hex(value);
        let (r, g, b) = custom_selection_color_rgb(value);
        let (hue, saturation, brightness) = rgb_to_hsv(r, g, b);
        row = row.child(
            Element::col()
                .width(24)
                .height(24)
                .bg(Color::rgb(
                    ((value >> 16) & 0xff) as u8,
                    ((value >> 8) & 0xff) as u8,
                    (value & 0xff) as u8,
                ))
                .corner(6.0)
                .clickable()
                .tooltip(label)
                .on_click({
                    let theme = theme.clone();
                    move |_| {
                        custom_selection_color.set(selection_color_hex(value));
                        color_hsv.set((hue, saturation, brightness));
                        push_selection_appearance(&theme, selection_color, (r, g, b));
                    }
                }),
        );
    }
    row
}

pub(crate) fn display_title(title: &str) -> String {
    const MAX_TITLE_CHARS: usize = 26;
    let chars: Vec<char> = title.chars().collect();
    if chars.len() <= MAX_TITLE_CHARS {
        return title.to_owned();
    }

    let extension_start = title
        .char_indices()
        .rev()
        .find_map(|(index, character)| (character == '.' && index > 0).then_some(index));
    let (stem, extension) = extension_start
        .map(|index| title.split_at(index))
        .unwrap_or((title, ""));
    let extension_chars: Vec<char> = extension.chars().collect();
    let available_stem_chars = MAX_TITLE_CHARS
        .saturating_sub(extension_chars.len())
        .saturating_sub(1);
    if available_stem_chars < 2 {
        return chars
            .into_iter()
            .take(MAX_TITLE_CHARS.saturating_sub(1))
            .chain(std::iter::once('…'))
            .collect();
    }

    let stem_chars: Vec<char> = stem.chars().collect();
    let prefix_len = available_stem_chars.div_ceil(2);
    let suffix_len = available_stem_chars / 2;
    stem_chars
        .iter()
        .take(prefix_len)
        .chain(std::iter::once(&'…'))
        .chain(
            stem_chars
                .iter()
                .skip(stem_chars.len().saturating_sub(suffix_len)),
        )
        .copied()
        .chain(extension_chars)
        .collect()
}

/// The portion of `query` that should be matched against a row's title.
///
/// Built-in keyword rows (Obsidian, Google, calculator) carry the keyword in
/// the query even though it is not part of the result title: for `ob channels`
/// the Obsidian row is titled `Channels`. Leaving `ob` in the highlight query
/// made the subsequence match fail on the first `o` and bold nothing. Only
/// `builtin:` rows are stripped: an external Flow plugin's own action keyword
/// may collide with a builtin alias, and its titles are arbitrary. Everything
/// and application rows keep the raw query because their provider searched all
/// of its tokens (for `ob chann`, `onboard-channels.mjs` matched both).
pub(crate) fn title_highlight_query(
    source: &flux_core::ResultSource,
    result_id: &str,
    query: &str,
    settings: &Settings,
) -> String {
    if *source != flux_core::ResultSource::Plugin || !result_id.starts_with("builtin:") {
        return query.to_owned();
    }
    let trimmed = query.trim();
    for (enabled, alias, fallback) in [
        (settings.google_enabled, settings.google_alias.as_str(), "g"),
        (
            settings.obsidian_enabled,
            settings.obsidian_alias.as_str(),
            "ob",
        ),
    ] {
        if !enabled {
            continue;
        }
        let keyword = super::builtin::normalized_keyword(alias, fallback);
        if let Some(search) = super::builtin::search_for_keyword(trimmed, keyword) {
            if !search.is_empty() {
                return search.to_owned();
            }
        }
    }
    query.to_owned()
}

fn char_matches(left: char, right: char) -> bool {
    left.eq_ignore_ascii_case(&right) || left.to_lowercase().eq(right.to_lowercase())
}

/// Characters of a truncated display title to draw in bold for `query`.
///
/// Query terms match independently, each preferring a contiguous case-insensitive
/// run and falling back to an in-order subsequence. Matching the whole query as
/// one subsequence either bolded nothing when a keyword/syntax token was absent
/// from the title, or bolded a misleading prefix such as `onboard-cha` for
/// `ob chann`.
pub(crate) fn title_match_flags(title_chars: &[char], query: &str) -> Vec<bool> {
    let terms = query
        .split_whitespace()
        .filter_map(|token| {
            // Everything's `ext:mp4`, `parent:Music`, `file:zip`, `dm:today`
            // carry their visible search text after the colon; operator-only
            // tokens have no title text to highlight.
            let body = token
                .rsplit_once(':')
                .map(|(_, rest)| rest)
                .unwrap_or(token);
            let chars: Vec<char> = body
                .chars()
                .filter(|character| {
                    character.is_alphanumeric() || matches!(character, '_' | '-' | '.')
                })
                .collect();
            // A term made purely of separators (`foo - bar`'s dash, `..`) has
            // no search text; keeping it would bold the first matching piece
            // of punctuation in any title.
            (chars.iter().any(|character| character.is_alphanumeric())).then_some(chars)
        })
        .collect::<Vec<_>>();

    let mut matched_flags = vec![false; title_chars.len()];
    for term in terms {
        if term.len() > title_chars.len() {
            continue;
        }
        let contiguous = (0..=title_chars.len() - term.len()).find(|start| {
            (0..term.len()).all(|offset| char_matches(title_chars[start + offset], term[offset]))
        });
        if let Some(start) = contiguous {
            for flag in &mut matched_flags[start..start + term.len()] {
                *flag = true;
            }
            continue;
        }
        let mut term_index = 0;
        for (index, character) in title_chars.iter().enumerate() {
            if term_index < term.len() && char_matches(*character, term[term_index]) {
                matched_flags[index] = true;
                term_index += 1;
            }
        }
    }
    matched_flags
}

pub(crate) fn title_match_doc(title: &str, query: &str) -> RichDoc {
    // Follow the Windows 11 type hierarchy: regular body text, with stronger
    // weight reserved for the characters matched by the current query.
    let normal = SpanStyle::new()
        .family(LAUNCHER_FONT_FAMILY)
        .weight(400)
        .fg(Color::rgba(255, 255, 255, 255));
    let matched = SpanStyle::new()
        .family(LAUNCHER_FONT_FAMILY)
        .weight(650)
        .fg(Color::rgba(255, 255, 255, 255));
    let mut para = Para::new();

    let title_chars: Vec<char> = display_title(title).chars().collect();
    let matched_flags = title_match_flags(&title_chars, query);

    let mut start = 0;
    while start < title_chars.len() {
        let is_match = matched_flags[start];
        let mut end = start + 1;
        while end < title_chars.len() && matched_flags[end] == is_match {
            end += 1;
        }
        let text: String = title_chars[start..end].iter().collect();
        para = para.span(
            text,
            if is_match {
                matched.clone()
            } else {
                normal.clone()
            },
        );
        start = end;
    }
    RichDoc::new().para(para)
}

pub(crate) fn normalize_everything_query(query: &str) -> String {
    let trimmed = query.trim();
    // A path wrapped in one pair of quotes names the same place, but Everything
    // reads the quote characters as part of the name and answers nothing at all.
    // Neither `"` nor `\` can occur in a Windows file or folder name, so a quoted
    // text that is a path could never have been a search for a name - which is what
    // makes dropping the pair safe. Everything else goes to the provider exactly
    // as it was typed.
    if let Some(unquoted) = trimmed
        .strip_prefix('"')
        .and_then(|value| value.strip_suffix('"'))
    {
        if !unquoted.contains('"') && path_query_body(unquoted).is_some() {
            return unquoted.to_owned();
        }
    }
    let Some(rest) = trimmed.strip_prefix('.') else {
        return trimmed.to_owned();
    };
    let (extension, remainder) = rest.split_once(char::is_whitespace).unwrap_or((rest, ""));
    if extension.is_empty()
        || !extension
            .chars()
            .all(|character| character.is_ascii_alphanumeric())
    {
        return trimmed.to_owned();
    }
    let remainder = remainder.trim();
    if remainder.is_empty() {
        format!("ext:{extension}")
    } else {
        format!("ext:{extension} {remainder}")
    }
}

/// Ghost completion suffix, Flow-style: a pure function of the query, the
/// selected id, and the application list. Only a selected application whose
/// title extends the query produces a suffix; anything else (including a
/// stale selection from a previous query) yields empty, so callers never
/// clear proactively and typing cannot flash the hint off and on.
///
/// The application list — not the merged list — is the source on purpose:
/// every provider pipeline commits per keystroke, and the merged top flips
/// between applications and files as each of them lands. Applications commit
/// exactly once per query generation, so the hint can only change when the
/// query or the selection genuinely changes.
pub(crate) fn inline_completion_suffix(
    query: &str,
    applications: &[SearchResult],
    selected_id: &str,
) -> String {
    let trimmed = query.trim();
    if trimmed.is_empty() {
        return String::new();
    }
    let Some(result) = applications.iter().find(|result| result.id == selected_id) else {
        return String::new();
    };
    if !matches!(result.kind, ResultKind::Application) {
        return String::new();
    }
    let query_lower = trimmed.to_lowercase();
    if !result.title.to_lowercase().starts_with(&query_lower) {
        return String::new();
    }
    result.title.chars().skip(trimmed.chars().count()).collect()
}

/// Publish a ghost suffix only when it actually changed: pipelines and ticks
/// recompute often, and redundant sets would repaint and shimmer the hint
/// even when its text is identical.
pub(crate) fn refresh_inline_completion(
    completion: Signal<String>,
    query: &str,
    applications: &[SearchResult],
    selected_id: &str,
) {
    let next = inline_completion_suffix(query, applications, selected_id);
    if completion.get() != next {
        completion.set(next);
    }
}

pub(crate) fn history_cursor_step(
    history_len: usize,
    cursor: Option<usize>,
    key: Key,
) -> Option<usize> {
    if history_len == 0 {
        return None;
    }
    Some(match (key, cursor) {
        (Key::Up, Some(index)) => index.saturating_sub(1),
        (Key::Down, Some(index)) => (index + 1).min(history_len - 1),
        (_, _) => history_len - 1,
    })
}

/// Selection step through a visible result list. Up from the first row wraps to
/// the last and Down from the last wraps to the first, so a short list (the
/// Ctrl+H history rows) stays fully reachable without dead ends. `count` must
/// be nonzero; callers guard against an empty list.
pub(crate) fn list_cursor_step(count: usize, current: usize, key: Key) -> usize {
    match key {
        Key::Up => current.checked_sub(1).unwrap_or(count - 1),
        Key::Down => (current + 1) % count,
        _ => current,
    }
}

/// Put a recalled query into the search field: text, caret after it, history mode
/// off. Every recall path goes through this so they cannot drift apart.
///
/// When the user earlier chose a row for this query, that row is selected again
/// and marked touched, because an untouched selection is snapped back to the
/// first result by the next provider commit. Without a remembered row the list
/// starts at the top.
#[allow(clippy::too_many_arguments)]
pub(crate) fn recall_history_row(
    title: &str,
    settings: &Arc<RwLock<Settings>>,
    query: Signal<String>,
    caret: Signal<usize>,
    history_mode: Signal<bool>,
    selected_index: Signal<usize>,
    selected_id: Signal<String>,
    selection_touched: Signal<bool>,
) {
    query.set(title.to_owned());
    caret.set(title.chars().count());
    history_mode.set(false);
    let remembered = settings
        .read()
        .ok()
        .and_then(|guard| guard.history_selection_for(title).map(str::to_owned));
    match remembered {
        Some(id) => {
            selection_touched.set(true);
            selected_id.set(id);
        }
        None => {
            selection_touched.set(false);
            selected_index.set(0);
            selected_id.set(String::new());
        }
    }
}

/// Solid surface tones used when the system cannot provide the requested
/// material. A transparent window only reads well while DWM blurs the desktop
/// behind it; on a remote, Server or composition-disabled session the same
/// pixels show a sharp desktop through the text, so the launcher owns its own
/// background instead.
pub(crate) const FALLBACK_SURFACE: Color = Color::rgb(0x19, 0x1F, 0x28);
pub(crate) const FALLBACK_PANEL: Color = Color::rgb(0x1F, 0x25, 0x2E);
pub(crate) const FALLBACK_EDGE: Color = Color::rgb(0x2C, 0x33, 0x3F);
pub(crate) const FALLBACK_FIELD: Color = Color::rgb(0x16, 0x1A, 0x21);
pub(crate) const FALLBACK_TEXT: Color = Color::rgb(0xF0, 0xF3, 0xF8);
pub(crate) const FALLBACK_NAV_SELECTED: Color = Color::rgb(0x26, 0x38, 0x5C);
pub(crate) const FALLBACK_NAV_TEXT: Color = Color::rgb(0xEA, 0xF0, 0xFA);

/// Whether this session has to paint its own opaque surface.
pub(crate) fn needs_opaque_surface() -> bool {
    #[cfg(windows)]
    {
        !windui::platform::system_backdrop_available()
    }
    #[cfg(not(windows))]
    {
        false
    }
}

/// The window background: nothing at all while the system material is live,
/// a solid panel when it is not.
pub(crate) fn window_background() -> Color {
    if needs_opaque_surface() {
        FALLBACK_SURFACE
    } else {
        Color::TRANSPARENT
    }
}

pub(crate) fn launcher_theme() -> Theme {
    let mut theme = Theme::dark();
    theme.palette.bg = if needs_opaque_surface() {
        FALLBACK_SURFACE
    } else {
        Color::rgba(0, 0, 0, 0)
    };
    theme.palette.surface = if needs_opaque_surface() {
        FALLBACK_PANEL
    } else {
        Color::rgba(38, 39, 41, 180)
    };
    theme.palette.surface_alt = if needs_opaque_surface() {
        FALLBACK_EDGE
    } else {
        Color::rgba(48, 49, 51, 205)
    };
    theme.palette.border = Color::rgba(255, 255, 255, 22);
    // The off state of switches, checkboxes and radios is painted from
    // `palette.track`. The vendor value is an opaque dark blue-gray, which on a
    // dark material reads as a black hole rather than as an inactive control.
    theme.palette.track = Color::rgba(255, 255, 255, 46);
    // The Search control is transparent, so its foreground must stay readable
    // over both dark and light Acrylic samples. Keep ordinary text neutral and
    // opaque; reserve accent blue for selection/focus feedback only.
    theme.palette.text = if needs_opaque_surface() {
        FALLBACK_TEXT
    } else {
        Color::rgba(250, 252, 255, 255)
    };
    theme.palette.placeholder = Color::rgba(238, 243, 255, 230);
    // Tertiary row descriptions (setting_row_desc, field hints) must stay
    // readable over bright Acrylic samples. Vendor dark default (0x76808F)
    // sinks into light blur, so use a bright gray instead; hierarchy
    // against white titles is carried by size. On the solid surface there is no
    // blur to fight, so the descriptions can drop a step and gain hierarchy.
    theme.palette.text_subtle = if needs_opaque_surface() {
        Color::hex(0x99A3B1)
    } else {
        Color::hex(0xBCC4D4)
    };
    // Row labels carry the hierarchy on both surfaces: the reference sets them
    // semibold at body size, which is also what stops a long description from
    // reading as the primary text.
    theme.form.label_size = Some(14.0);
    theme.form.label_weight = Some(600);
    if needs_opaque_surface() {
        // The reference marks the active section with a solid blue pill instead
        // of a thin accent wash, and keeps its label near white.
        theme.list.selected_bg = Some(FALLBACK_NAV_SELECTED);
        theme.list.selected_text = Some(FALLBACK_NAV_TEXT);
        // Measured off the reference frame: one labelled row there is about 80
        // logical pixels tall against our 59, because the default padding only
        // clears the text. Airier rows are what makes a panel read as a list of
        // choices rather than a dense form.
        theme.form.row_pad_y = Some(20);
    }
    theme.input.bg = Some(if needs_opaque_surface() {
        FALLBACK_FIELD
    } else {
        Color::rgba(29, 30, 32, 188)
    });
    theme.input.border = Some(Color::rgba(255, 255, 255, 24));
    theme.input.border_focus = Some(Color::rgba(133, 181, 255, 135));
    theme.input.text = Some(Color::rgba(250, 252, 255, 255));
    theme.input.placeholder = Some(Color::rgba(238, 243, 255, 230));
    theme.input.selection = Some(Color::rgba(76, 139, 245, 150));
    theme.input.cursor = Some(Color::rgba(255, 255, 255, 255));
    theme
}

#[cfg(test)]
mod tests {
    use super::*;
    use windui::event::Key;

    #[test]
    fn history_cursor_walks_older_and_newer_queries() {
        let mut cursor = None;
        cursor = history_cursor_step(4, cursor, Key::Up);
        assert_eq!(cursor, Some(3));
        cursor = history_cursor_step(4, cursor, Key::Up);
        assert_eq!(cursor, Some(2));
        cursor = history_cursor_step(4, cursor, Key::Up);
        assert_eq!(cursor, Some(1));
        cursor = history_cursor_step(4, cursor, Key::Down);
        assert_eq!(cursor, Some(2));
        cursor = history_cursor_step(4, cursor, Key::Down);
        assert_eq!(cursor, Some(3));
        cursor = history_cursor_step(4, cursor, Key::Down);
        assert_eq!(cursor, Some(3));
        assert_eq!(history_cursor_step(0, cursor, Key::Up), None);
    }

    #[test]
    fn list_cursor_wraps_at_both_ends() {
        assert_eq!(list_cursor_step(3, 1, Key::Down), 2);
        assert_eq!(list_cursor_step(3, 1, Key::Up), 0);
        assert_eq!(list_cursor_step(3, 0, Key::Up), 2);
        assert_eq!(list_cursor_step(3, 2, Key::Down), 0);
        assert_eq!(list_cursor_step(1, 0, Key::Up), 0);
        assert_eq!(list_cursor_step(1, 0, Key::Down), 0);
        assert_eq!(list_cursor_step(3, 1, Key::Enter), 1);
    }

    #[test]
    fn recalling_a_query_selects_the_row_chosen_for_it() {
        let mut stored = Settings::default();
        stored.record_query("counter");
        stored.remember_history_selection("counter", "application:csgo");
        let settings = Arc::new(RwLock::new(stored));
        let query = windui::signal::signal(String::from("other"));
        let caret = windui::signal::signal(0_usize);
        let history_mode = windui::signal::signal(true);
        let index = windui::signal::signal(0_usize);
        let id = windui::signal::signal(String::new());
        let touched = windui::signal::signal(false);

        recall_history_row(
            "counter",
            &settings,
            query,
            caret,
            history_mode,
            index,
            id,
            touched,
        );

        assert_eq!(query.get(), "counter");
        assert_eq!(caret.get(), 7, "the caret belongs after the recalled text");
        assert!(!history_mode.get());
        assert!(touched.get(), "a recalled row must survive the next commit");
        assert_eq!(id.get(), "application:csgo");
    }

    #[test]
    fn recalling_a_query_never_chosen_starts_at_the_first_row() {
        let settings = Arc::new(RwLock::new(Settings::default()));
        let query = windui::signal::signal(String::from("other"));
        let caret = windui::signal::signal(0_usize);
        let history_mode = windui::signal::signal(true);
        let index = windui::signal::signal(4_usize);
        let id = windui::signal::signal(String::from("application:steam"));
        let touched = windui::signal::signal(true);

        recall_history_row(
            "counter",
            &settings,
            query,
            caret,
            history_mode,
            index,
            id,
            touched,
        );

        assert_eq!(query.get(), "counter");
        assert!(!history_mode.get());
        assert!(!touched.get());
        assert_eq!(index.get(), 0);
        assert_eq!(id.get(), "");
    }

    fn app_result(id: &str, title: &str) -> SearchResult {
        SearchResult {
            id: id.to_string(),
            title: title.to_string(),
            subtitle: String::new(),
            kind: ResultKind::Application,
            source: flux_core::ResultSource::ApplicationCatalog,
            target: None,
        }
    }

    #[test]
    fn ghost_suffix_comes_from_selected_application_only() {
        let apps = vec![app_result("app:perplexity", "Perplexity")];
        // Match: remainder after the typed prefix.
        assert_eq!(
            inline_completion_suffix("perp", &apps, "app:perplexity"),
            "lexity"
        );
        // Case-insensitive, keeps the result's own casing.
        assert_eq!(
            inline_completion_suffix("Perp", &apps, "app:perplexity"),
            "lexity"
        );
        // Exact match: nothing to complete.
        assert_eq!(
            inline_completion_suffix("Perplexity", &apps, "app:perplexity"),
            ""
        );
        // Prefix mismatch (stale selection): empty, never stale text.
        assert_eq!(inline_completion_suffix("xyz", &apps, "app:perplexity"), "");
        // Empty query / unknown selection / empty list: empty.
        assert_eq!(inline_completion_suffix("  ", &apps, "app:perplexity"), "");
        assert_eq!(inline_completion_suffix("perp", &apps, "app:other"), "");
        assert_eq!(inline_completion_suffix("perp", &[], "app:perplexity"), "");
        // Non-application entry never completes, even on prefix match.
        let file = SearchResult {
            id: "file:x".to_string(),
            title: "Perplexity".to_string(),
            subtitle: String::new(),
            kind: ResultKind::File,
            source: flux_core::ResultSource::Everything,
            target: None,
        };
        assert_eq!(
            inline_completion_suffix("perp", std::slice::from_ref(&file), "file:x"),
            ""
        );
    }

    #[test]
    fn ghost_refresh_sets_only_on_change() {
        use windui::signal::signal;
        let apps = vec![app_result("app:perplexity", "Perplexity")];
        let completion = signal(String::from("lexity"));
        refresh_inline_completion(completion, "perp", &apps, "app:perplexity");
        assert_eq!(completion.get(), "lexity");
        refresh_inline_completion(completion, "perpl", &apps, "app:perplexity");
        assert_eq!(completion.get(), "exity");
        refresh_inline_completion(completion, "xyz", &apps, "app:perplexity");
        assert_eq!(completion.get(), "");
    }

    #[test]
    fn extension_aliases_normalize_only_the_everything_query_prefix() {
        assert_eq!(normalize_everything_query(".zip"), "ext:zip");
        assert_eq!(
            normalize_everything_query(".mp4 something"),
            "ext:mp4 something"
        );
        assert_eq!(
            normalize_everything_query("  .pdf  report  "),
            "ext:pdf report"
        );
        assert_eq!(normalize_everything_query("ext:zip"), "ext:zip");
        assert_eq!(normalize_everything_query("settings"), "settings");
        assert_eq!(normalize_everything_query("."), ".");
    }

    #[test]
    fn one_pair_of_quotes_around_a_path_is_dropped_and_nothing_else_is() {
        // Everything searches the quote characters themselves, so a quoted path is
        // an empty answer; the pair is only dropped when what is inside really is
        // a path.
        assert_eq!(
            normalize_everything_query("\"c:\\Tools\\cmd\""),
            r"c:\Tools\cmd"
        );
        assert_eq!(
            normalize_everything_query("\"\\\\nas\\media\\films\""),
            r"\\nas\media\films"
        );
        // A quoted phrase, an alternation and a quoted extension are searches for
        // names: none of them is a path, so all of them reach the provider as
        // typed.
        assert_eq!(
            normalize_everything_query("\"artist name\""),
            "\"artist name\""
        );
        assert_eq!(normalize_everything_query("\"a|b\""), "\"a|b\"");
        assert_eq!(normalize_everything_query("\".zip\""), "\".zip\"");
        assert_eq!(normalize_everything_query("ext:\"x y\""), "ext:\"x y\"");
        assert_eq!(normalize_everything_query("\"\""), "\"\"");
        // Only the .zip rule translates, and it still does around a path.
        assert_eq!(normalize_everything_query(".zip"), "ext:zip");
    }

    #[test]
    fn display_title_keeps_extension_and_filename_ending_visible() {
        let first = display_title("finishлицензии_0019.veg");
        let second = display_title("finishлицензии_0019_Untitled Timeline.veg");
        assert_eq!(first, "finishлицензии_0019.veg");
        assert!(first.ends_with(".veg"));
        assert!(second.ends_with(".veg"));
        assert!(second.contains("Timeline"));
        assert_ne!(first, second);
    }

    #[test]
    fn display_title_uses_middle_ellipsis_for_long_names() {
        let displayed = display_title("finishлицензии_0019_Untitled Timeline.veg");
        assert!(displayed.contains('…'));
        assert!(displayed.ends_with(".veg"));
        assert!(displayed.starts_with("finish"));
        assert!(displayed.contains("Timeline"));
        assert!(displayed.chars().count() <= 26);
    }

    #[test]
    fn hsv_round_trips_through_primary_and_neutral_colors() {
        for (r, g, b) in [
            (255, 0, 0),
            (0, 255, 0),
            (0, 0, 255),
            (255, 255, 255),
            (0, 0, 0),
            (128, 128, 128),
            (76, 139, 244),
        ] {
            let (h, s, v) = rgb_to_hsv(r, g, b);
            let (rr, gg, bb) = hsv_to_rgb(h, s, v);
            assert!(
                (i16::from(rr) - i16::from(r)).abs() <= 1
                    && (i16::from(gg) - i16::from(g)).abs() <= 1
                    && (i16::from(bb) - i16::from(b)).abs() <= 1,
                "round trip drifted for ({r},{g},{b})"
            );
        }
        let (h, _, _) = rgb_to_hsv(255, 0, 0);
        assert!((h - 0.0).abs() < 0.5 || (h - 360.0).abs() < 0.5);
        let (_, s, _) = rgb_to_hsv(128, 128, 128);
        assert_eq!(s, 0.0);
    }

    #[test]
    fn resolve_selection_color_prefers_valid_hex_and_falls_back() {
        let (rgb, color) = resolve_selection_color(false, "#4C8BF4");
        assert_eq!(rgb, 0x4c8bf4);
        assert_eq!(color, Color::rgba(0x4c, 0x8b, 0xf4, 84));
        let (fallback_rgb, _) = resolve_selection_color(false, "not-a-color");
        assert_eq!(fallback_rgb, 0x4c8bf4);
        assert_eq!(selection_color_hex(fallback_rgb), "#4C8BF4");
    }

    fn bold_letters(title: &str, query: &str) -> String {
        let title_chars: Vec<char> = display_title(title).chars().collect();
        let flags = title_match_flags(&title_chars, query);
        title_chars
            .into_iter()
            .zip(flags)
            .filter(|(_, matched)| *matched)
            .map(|(character, _)| character)
            .collect()
    }

    #[test]
    fn plugin_keyword_rows_highlight_the_search_text_not_the_keyword() {
        let mut settings = Settings {
            google_enabled: true,
            google_alias: String::from("g"),
            obsidian_enabled: true,
            obsidian_alias: String::from("ob"),
            ..Default::default()
        };

        assert_eq!(
            title_highlight_query(
                &flux_core::ResultSource::Plugin,
                "builtin:obsidian:notes/channels.md",
                "ob channels",
                &settings
            ),
            "channels"
        );
        assert_eq!(bold_letters("Channels", "channels"), "Channels");
        assert_eq!(
            title_highlight_query(
                &flux_core::ResultSource::Plugin,
                "builtin:google-search",
                "g тест",
                &settings
            ),
            "тест"
        );
        assert_eq!(bold_letters("Search Google: тест", "тест"), "тест");
        // Everything rows keep every token because their provider searched all
        // of them; only built-in rows get the keyword stripped.
        assert_eq!(
            title_highlight_query(
                &flux_core::ResultSource::Everything,
                "builtin:obsidian:notes/channels.md",
                "ob channels",
                &settings
            ),
            "ob channels"
        );
        // An external Flow plugin's own action keyword may collide with a
        // builtin alias, and its titles are arbitrary: never strip there.
        assert_eq!(
            title_highlight_query(
                &flux_core::ResultSource::Plugin,
                "flow:acme.lookup:0",
                "ob channels",
                &settings
            ),
            "ob channels"
        );

        settings.obsidian_alias = String::from("vault");
        assert_eq!(
            title_highlight_query(
                &flux_core::ResultSource::Plugin,
                "builtin:obsidian:create:vault",
                "vault channels",
                &settings
            ),
            "channels"
        );
    }

    #[test]
    fn disabled_providers_and_non_builtin_rows_keep_the_raw_query() {
        let settings = Settings {
            google_enabled: false,
            google_alias: String::from("g"),
            obsidian_enabled: false,
            obsidian_alias: String::from("ob"),
            ..Default::default()
        };
        for source in [
            flux_core::ResultSource::Plugin,
            flux_core::ResultSource::BuiltIn,
            flux_core::ResultSource::Everything,
        ] {
            assert_eq!(
                title_highlight_query(&source, "builtin:google-search", "g тест", &settings),
                "g тест",
                "a disabled provider cannot strip its keyword"
            );
        }
        // The calculator row's title is the computed answer, so the expression
        // never matches and nothing is bold.
        assert_eq!(bold_letters("= 2", "1+1"), "");
    }

    #[test]
    fn multi_term_and_syntax_queries_highlight_exact_runs() {
        // `ob` and `chann` are separate terms: the first matches `o...b` in
        // "onboard", the second matches `chann` exactly, instead of one long
        // greedy subsequence that bolded the whole `onboard-cha` prefix.
        assert_eq!(bold_letters("onboard-channels.mjs", "ob chann"), "obchann");
        let truncated = bold_letters("onboard-cha...s-DOB_PYAf.mjs", "ob chann");
        assert!(!truncated.contains("onboard"), "no false bold prefix");
        assert!(truncated.contains("cha"), "visible search text is bold");
        assert_eq!(bold_letters("clip.mp4", "ext:mp4"), "mp4");
        assert_eq!(bold_letters("ChatGPT", "chat"), "Chat");
        assert_eq!(bold_letters("Channels", "ob channels"), "Channels");
        // A purely-separator token has no search text and must not bold junk.
        assert_eq!(bold_letters("Archive-2024.zip", "notes - "), "");
    }
}
