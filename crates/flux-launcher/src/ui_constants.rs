use std::time::Duration;

pub(crate) const CURRENT_VERSION: &str = env!("CARGO_PKG_VERSION");
pub(crate) const SINGLE_INSTANCE_ID: &str = "m1nuzz.flux-launcher";
pub(crate) const SETTINGS_WINDOW_WIDTH: i32 = 752;
/// Left navigation column of the Settings window. 168 of 752 is the 22% share
/// the reference frame measures, and it still fits the longest tab name next
/// to its glyph.
pub(crate) const SETTINGS_SIDEBAR_WIDTH: i32 = 168;
pub(crate) const EVERYTHING_PROMPT_WINDOW_WIDTH: i32 = 440;
pub(crate) const EVERYTHING_PROMPT_WINDOW_HEIGHT: i32 = 242;
// The empty launcher is a compact search strip; the results state keeps the user-configured height.
pub(crate) const COMPACT_WINDOW_HEIGHT: i32 = 56;
/// Wide enough that the pair slide (the window shifting left as the preview
/// grows) stays below the track's travel: the thumb then converges under the
/// cursor instead of running away.
pub(crate) const VISUAL_SLIDER_WIDTH: i32 = 300;
// The action group stays narrower than the minimum launcher content width so it
// can be centered between the same left/right content insets at every size.
pub(crate) const ACTION_BAR_WIDTH: i32 = 340;
pub(crate) const ACTION_BAR_HEIGHT: i32 = 22;
// Keep the result palette compact like the reference while exposing a six-row
// viewport; additional results remain available through the native wheel scroll.
pub(crate) const ACTION_WINDOW_HEIGHT: i32 = 250;
/// One result row's outer height.
pub(crate) const RESULT_ROW_HEIGHT: i32 = 46;
/// Vertical padding inside the result list's scroll body. It belongs to the
/// scroll content once, not to every row, so the fitted window has to budget it
/// separately or a short list keeps a few pixels of unnecessary scroll range.
pub(crate) const RESULT_LIST_VERTICAL_INSET: i32 = 6;
/// How many result rows fit before the list scrolls locally.
pub(crate) const RESULT_ROWS_VISIBLE: i32 = 6;
/// Six 46-DIP result rows plus local scroll padding keep the footer close to
/// the results.
pub(crate) const RESULT_VIEWPORT_HEIGHT: i32 =
    RESULT_ROWS_VISIBLE * RESULT_ROW_HEIGHT + 2 * RESULT_LIST_VERTICAL_INSET;
/// The search strip plus the footer and their padding: everything the window shows
/// apart from the result rows themselves.
pub(crate) const LAUNCHER_CHROME_HEIGHT: i32 = COMPACT_WINDOW_HEIGHT + 38;
/// How long the query must go untouched before late-arriving results and shell
/// icons are allowed to touch the element tree. While the user types, the list is
/// painted once per keystroke: a second publish for the same query rebuilds every
/// row and reads as a full-list flash. The window has to exceed a normal inter-key
/// interval, otherwise the deferred snapshot still lands between two keystrokes.
///
/// It is also the wait a finished word pays: the last keystroke of "notepad" has
/// nothing left to overlap with, so if its snapshot is held back the panel shows the
/// previous prefix until this expires. Measured on this machine, the search providers
/// answer a keystroke in 10-65 ms - the file provider is the slow one and it is
/// external - so 250 ms was paying several times the time the answers actually need.
/// 120 ms still clears the observed round trips with room to spare while staying well
/// above a fast typist's inter-key interval.
pub(crate) const TYPING_QUIET_MS: u64 = 120;
/// How long the filesystem probe may hold the list, and how long the tick waits for
/// it: worker and publish gate share this one number. It answers "how long may a
/// volume hold the list", not "how long has the user been typing", so it is not an
/// alias of `TYPING_QUIET_MS`. 60 ms covers an awake volume several times over; on a
/// sleeping one the stat cannot be cancelled, and this is what the rest of the list
/// pays instead.
pub(crate) const PATH_PROBE_PUBLISH_GATE_MS: u64 = 60;
/// How many search ticks a page of shell icons may be held back waiting for the
/// icon thread to drain before the partial set is propagated anyway. At
/// `SEARCH_INTERVAL` this caps the wait at roughly half a second, so a shell item
/// that never answers cannot hide the icons.
pub(crate) const ICON_SETTLE_TICKS: u32 = 30;
pub(crate) const SETTINGS_WINDOW_HEIGHT: i32 = 520;
pub(crate) const LAUNCHER_FONT_FAMILY: &str = "Segoe UI Variable";
/// The search tick is what first *notices* a keystroke: the key handler updates the
/// text, the tick compares it against the last query, and only then are the providers
/// asked. That wait would otherwise sit in front of every letter, which is why the key
/// handler asks the host to run the tick as soon as the message is done
/// (`EventCtx::request_interval_tick`). The period itself therefore only has to cover
/// the settled bookkeeping - the icon settle window, the late share probe, the preview
/// poll - and can stay where it was instead of being turned into a faster heartbeat to
/// shave a few milliseconds off typing.
pub(crate) const SEARCH_INTERVAL: Duration = Duration::from_millis(16);
// Slow providers (Everything/plugins/native) fire for a settled query
// generation (Flow's SearchDelayTime default is 150ms). Measured on an 8.5M
// item Everything index, one query costs ~0.5-0.7 s of Everything CPU whether
// the prefix has one letter or ten: the index scan dominates, so asking on
// every keystroke of a fast-typed word burned 4.4 s of CPU for prefixes nobody
// reads. While changes follow each other inside this window the tick defers
// the request and asks once when the typing pauses; a change that arrives at
// or after the window is a pause and fires immediately. Applications always
// stay immediate.
pub(crate) const SLOW_PROVIDER_DEBOUNCE_MS: u64 = 150;
/// Minimum spacing between consecutive Everything dispatches, independent of
/// the typing-burst debounce. A date-sorted query on an 8.5M-item index costs
/// ~0.7-0.85 s of Everything CPU even for a short prefix, so a steady 250 ms
/// per-key typist still paid one full index scan per letter: 5 queries for
/// "report" (~3.9 s CPU). 500 ms means a 250 ms/key typist pays for every
/// other letter (3 scans instead of 5) while the final keystroke still lands
/// immediately whenever the previous dispatch was at least 500 ms ago; a fast
/// burst stays at a single settled query once the typing pauses.
pub(crate) const EVERYTHING_MIN_REQUEST_GAP_MS: u64 = 500;
// One letter matches a large share of the index, and Everything's date sort is a
// full sort of every match, so single-character prefixes are not sent at all.
pub(crate) const EVERYTHING_MIN_QUERY_LEN: usize = 2;
pub(crate) const PLUGIN_MIN_QUERY_LEN: usize = 2;
pub(crate) const MAX_VISIBLE_RESULTS: usize = 16;
