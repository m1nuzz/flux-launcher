use std::collections::{HashMap, HashSet};
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};

use crate::paths::{normalize_result_id, strip_verbatim_prefix};

const DEFAULT_CARET_DURATION_MS: u16 = 95;
const MIN_CARET_DURATION_MS: u16 = 60;
const MAX_CARET_DURATION_MS: u16 = 160;
pub const MAX_QUERY_HISTORY: usize = 32;
pub const MAX_HISTORY_SELECTIONS: usize = 256;
pub const MAX_QUERY_FILE_PICKS: usize = 256;
pub const MAX_LAUNCH_COUNTS: usize = 1024;
const MAX_PROTECTED_LAUNCH_COUNTS: usize = 128;
const MAX_PRIORITY_ENTRIES: usize = 64;
const LAUNCH_INCREMENT: u64 = 1000;
const LAUNCH_HALF_LIFE_DAYS: f64 = 14.0;
const MIGRATION_LAUNCH_COUNT_CAP: u64 = 20;
pub(crate) const DEFAULT_UPDATE_INTERVAL_HOURS: u32 = 24;
const MIN_UPDATE_INTERVAL_HOURS: u32 = 1;
const MAX_UPDATE_INTERVAL_HOURS: u32 = 168;

pub const DEFAULT_LAUNCHER_WIDTH: u16 = 420;
pub const MIN_LAUNCHER_WIDTH: u16 = 380;
pub const MAX_LAUNCHER_WIDTH: u16 = 900;
pub const DEFAULT_LAUNCHER_HEIGHT: u16 = 382;
pub const MIN_LAUNCHER_HEIGHT: u16 = 300;
pub const MAX_LAUNCHER_HEIGHT: u16 = 720;

fn default_update_interval_hours() -> u32 {
    DEFAULT_UPDATE_INTERVAL_HOURS
}

fn enabled_by_default() -> bool {
    true
}

fn disabled_by_default() -> bool {
    false
}

fn default_caret_duration() -> u16 {
    DEFAULT_CARET_DURATION_MS
}

fn default_selection_color() -> u32 {
    0x4c8bf4
}

fn default_launcher_width() -> u16 {
    DEFAULT_LAUNCHER_WIDTH
}

fn default_launcher_height() -> u16 {
    DEFAULT_LAUNCHER_HEIGHT
}

fn default_obsidian_alias() -> String {
    String::from("ob")
}

fn default_google_alias() -> String {
    String::from("g")
}

/// The shortcut Game Mode has always used, now editable: Ctrl+F12.
fn default_game_mode_hotkey() -> HotkeyConfig {
    HotkeyConfig {
        ctrl: true,
        alt: false,
        shift: false,
        meta: false,
        key: String::from("F12"),
    }
}

#[derive(Clone, Debug, Deserialize, PartialEq, Eq, Serialize)]
#[serde(default)]
pub struct HotkeyConfig {
    pub ctrl: bool,
    pub alt: bool,
    pub shift: bool,
    pub meta: bool,
    pub key: String,
}

impl HotkeyConfig {
    /// True when this combination may be registered as a global hotkey.
    ///
    /// `RegisterHotKey` swallows the combination system-wide, so a
    /// modifier-less letter, digit or Space would make that key unusable for
    /// typing in every application - and Shift alone would swallow its shifted
    /// form (Shift+A kills the capital letter), so a typeable key needs Ctrl,
    /// Alt or Win. The function row never carries text, so F1-F24 may stand
    /// alone with or without Shift.
    pub fn is_valid_global(&self) -> bool {
        if self.ctrl || self.alt || self.meta {
            return true;
        }
        function_hotkey_code(&self.key).is_some()
    }
}

/// The virtual-key code behind an `F1`-`F24` name, or `None`.
fn function_hotkey_code(value: &str) -> Option<u32> {
    let number = value
        .trim()
        .to_ascii_uppercase()
        .strip_prefix('F')?
        .parse::<u32>()
        .ok()?;
    (1..=24).contains(&number).then_some(0x70 + number - 1)
}

impl Default for HotkeyConfig {
    fn default() -> Self {
        Self {
            ctrl: false,
            alt: true,
            shift: false,
            meta: false,
            key: String::from("Space"),
        }
    }
}

#[derive(Clone, Copy, Debug, Default, Deserialize, PartialEq, Eq, Serialize)]
pub enum MonitorPreference {
    #[serde(rename = "primary")]
    Primary,
    #[default]
    #[serde(rename = "cursor")]
    Cursor,
    #[serde(rename = "foreground")]
    Foreground,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Eq, Serialize)]
pub struct PriorityEntry {
    pub id: String,
    pub title: String,
    pub target: String,
}

/// Lifetime launch counter for one opened result, keyed by result id in
/// `Settings.launch_counts`. The title refreshes on every launch so renames
/// heal; the count never resets except with history clear.
#[derive(Clone, Debug, Default, Deserialize, PartialEq, Eq, Serialize)]
pub struct LaunchCount {
    pub title: String,
    pub count: u64,
    #[serde(default)]
    pub target: Option<String>,
    #[serde(default)]
    pub last_used_unix: u64,
    #[serde(default)]
    pub frecency_score: u64,
}

/// A file the user opened for a query when it was not the newest match.
/// Used to keep that file above newer ones on the next search for the same
/// query while the optional file frecency setting is off.
#[derive(Clone, Debug, Deserialize, PartialEq, Eq, Serialize)]
pub struct FilePick {
    pub id: String,
    pub target: String,
    #[serde(default)]
    pub updated_unix: u64,
}

/// Current wall-clock time in seconds since the Unix epoch.
pub fn now_unix() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}

/// Decays a stored frecency score to `now_unix` using a 14-day half-life.
/// A score without a recorded timestamp is returned unchanged so legacy
/// records are handled by the migration in `Settings::normalize_at`.
pub fn decayed_score(score: u64, last_used_unix: u64, now_unix: u64) -> u64 {
    if score == 0 || last_used_unix == 0 || now_unix <= last_used_unix {
        // No time has passed (or the clock went backwards): the stored score is
        // already the current one, and the powf is skipped on the ranking path.
        return score;
    }
    let days = now_unix.saturating_sub(last_used_unix) as f64 / 86_400.0;
    (score as f64 * 0.5_f64.powf(days / LAUNCH_HALF_LIFE_DAYS)).round() as u64
}

#[derive(Clone, Debug, Deserialize, PartialEq, Eq, Serialize)]
#[serde(default)]
pub struct Settings {
    #[serde(default)]
    pub activation_hotkey: HotkeyConfig,
    #[serde(default = "enabled_by_default")]
    pub ignore_hotkeys_in_fullscreen: bool,
    pub game_mode: bool,
    /// Global shortcut that toggles Game Mode itself.
    #[serde(default = "default_game_mode_hotkey")]
    pub game_mode_hotkey: HotkeyConfig,
    /// Whether that shortcut is registered at all.
    #[serde(default = "enabled_by_default")]
    pub game_mode_hotkey_enabled: bool,
    #[serde(default = "enabled_by_default")]
    pub smooth_caret: bool,
    #[serde(default = "enabled_by_default")]
    pub switch_to_english_layout: bool,
    #[serde(default = "enabled_by_default")]
    pub use_system_accent: bool,
    #[serde(default = "default_selection_color")]
    pub custom_selection_color: u32,
    #[serde(default = "default_launcher_width")]
    pub launcher_width: u16,
    #[serde(default = "default_launcher_height")]
    pub launcher_height: u16,
    #[serde(default = "enabled_by_default")]
    pub clear_query_on_activation: bool,
    /// Rank ordinary files by match quality and launch history instead of
    /// Everything's modified-date order. This switch only affects
    /// `ResultKind::File`; applications have their own
    /// `prioritize_frequent_apps` switch.
    #[serde(default = "disabled_by_default")]
    pub prioritize_frequent_files: bool,
    /// Rank application results (including `.cmd`, `.bat` and `.url`
    /// shortcuts surfaced as applications) by match quality and launch
    /// history. Off keeps application results ordered by match quality
    /// only.
    #[serde(default = "disabled_by_default")]
    pub prioritize_frequent_apps: bool,
    /// Lift the exact result chosen last time when the same query is typed
    /// again. Applies to application and file results alike; the picks are
    /// recorded regardless of the ranking switches and only their ordering
    /// effect is gated here.
    #[serde(default = "disabled_by_default")]
    pub remember_query_picks: bool,
    #[serde(default = "enabled_by_default")]
    pub start_with_windows: bool,
    #[serde(default = "enabled_by_default")]
    pub auto_enable_everything: bool,
    #[serde(default)]
    pub everything_install_prompt_seen: bool,
    #[serde(default = "enabled_by_default")]
    pub update_checks_enabled: bool,
    #[serde(default = "default_update_interval_hours")]
    pub update_interval_hours: u32,
    #[serde(default = "disabled_by_default")]
    pub auto_install_updates: bool,
    #[serde(default)]
    pub last_update_check_unix: u64,
    #[serde(default = "enabled_by_default")]
    pub obsidian_enabled: bool,
    #[serde(default = "default_obsidian_alias")]
    pub obsidian_alias: String,
    #[serde(default = "enabled_by_default")]
    pub google_enabled: bool,
    #[serde(default = "default_google_alias")]
    pub google_alias: String,
    #[serde(default)]
    pub monitor_preference: MonitorPreference,
    #[serde(default = "default_caret_duration")]
    pub smooth_caret_duration_ms: u16,
    #[serde(default)]
    pub query_history: Vec<String>,
    /// The result row chosen for a committed query, keyed by the trimmed
    /// lowercased query. Recalling a query then lands on the same row even after
    /// a restart, instead of always starting at the top of the list. Pruned to
    /// the history ring, so it cannot outlive the queries it belongs to.
    #[serde(default)]
    pub history_selections: HashMap<String, String>,
    /// Last selection time per query for the bounded selection memory.
    #[serde(default)]
    pub history_selection_times: HashMap<String, u64>,
    /// Files explicitly opened for a query when they were not the newest
    /// match. Kept separately from `history_selections` because recall needs
    /// every chosen row, while file ordering only remembers non-newest picks.
    #[serde(default)]
    pub query_file_picks: HashMap<String, FilePick>,
    #[serde(default)]
    pub total_queries_committed: u64,
    /// Launch counts by result id with a decayed usage score. Bounded so old
    /// one-off launches cannot grow the settings file forever; high-count
    /// entries are protected so `Top opened` stays meaningful. Cleared
    /// together with history.
    #[serde(default)]
    pub launch_counts: HashMap<String, LaunchCount>,
    #[serde(default)]
    pub priority_entries: Vec<PriorityEntry>,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            activation_hotkey: HotkeyConfig::default(),
            ignore_hotkeys_in_fullscreen: true,
            game_mode: false,
            game_mode_hotkey: default_game_mode_hotkey(),
            game_mode_hotkey_enabled: true,
            smooth_caret: true,
            switch_to_english_layout: true,
            use_system_accent: true,
            custom_selection_color: default_selection_color(),
            launcher_width: DEFAULT_LAUNCHER_WIDTH,
            launcher_height: DEFAULT_LAUNCHER_HEIGHT,
            clear_query_on_activation: true,
            prioritize_frequent_files: false,
            prioritize_frequent_apps: false,
            remember_query_picks: false,
            start_with_windows: true,
            auto_enable_everything: true,
            everything_install_prompt_seen: false,
            update_checks_enabled: true,
            update_interval_hours: DEFAULT_UPDATE_INTERVAL_HOURS,
            auto_install_updates: false,
            last_update_check_unix: 0,
            obsidian_enabled: true,
            obsidian_alias: default_obsidian_alias(),
            google_enabled: true,
            google_alias: default_google_alias(),
            monitor_preference: MonitorPreference::default(),
            smooth_caret_duration_ms: DEFAULT_CARET_DURATION_MS,
            query_history: Vec::new(),
            history_selections: HashMap::new(),
            history_selection_times: HashMap::new(),
            query_file_picks: HashMap::new(),
            total_queries_committed: 0,
            launch_counts: HashMap::new(),
            priority_entries: Vec::new(),
        }
    }
}

impl Settings {
    pub fn normalize(&mut self) {
        self.normalize_at(now_unix());
    }

    pub fn normalize_at(&mut self, now_unix: u64) {
        self.smooth_caret_duration_ms = self
            .smooth_caret_duration_ms
            .clamp(MIN_CARET_DURATION_MS, MAX_CARET_DURATION_MS);
        self.update_interval_hours = self
            .update_interval_hours
            .clamp(MIN_UPDATE_INTERVAL_HOURS, MAX_UPDATE_INTERVAL_HOURS);
        self.launcher_width = self
            .launcher_width
            .clamp(MIN_LAUNCHER_WIDTH, MAX_LAUNCHER_WIDTH);
        self.launcher_height = self
            .launcher_height
            .clamp(MIN_LAUNCHER_HEIGHT, MAX_LAUNCHER_HEIGHT);
        if self.activation_hotkey.key.trim().is_empty() || !self.activation_hotkey.is_valid_global()
        {
            self.activation_hotkey = HotkeyConfig::default();
        }
        if self.game_mode_hotkey.key.trim().is_empty() || !self.game_mode_hotkey.is_valid_global() {
            self.game_mode_hotkey = default_game_mode_hotkey();
        }
        self.obsidian_alias = self.obsidian_alias.trim().to_owned();
        if self.obsidian_alias.is_empty() {
            self.obsidian_alias = default_obsidian_alias();
        }
        self.google_alias = self.google_alias.trim().to_owned();
        if self.google_alias.is_empty() {
            self.google_alias = default_google_alias();
        }
        self.normalize_query_history();
        self.normalize_priorities();
        self.normalize_history_selections();
        self.normalize_file_picks();
        self.normalize_launch_counts(now_unix);
    }

    pub fn add_priority(&mut self, entry: PriorityEntry) {
        let id = normalize_result_id(&entry.id);
        self.priority_entries.retain(|item| item.id != id);
        self.priority_entries.insert(
            0,
            PriorityEntry {
                id,
                title: entry.title.trim().to_owned(),
                target: strip_verbatim_prefix(entry.target.trim()),
            },
        );
        self.normalize_priorities();
    }

    pub fn remove_priority(&mut self, id: &str) -> bool {
        let id = normalize_result_id(id);
        let before = self.priority_entries.len();
        self.priority_entries.retain(|item| item.id != id);
        before != self.priority_entries.len()
    }

    pub fn move_priority(&mut self, index: usize, direction: i32) -> bool {
        let Some(next) = index.checked_add_signed(direction as isize) else {
            return false;
        };
        if next >= self.priority_entries.len() || index >= self.priority_entries.len() {
            return false;
        }
        self.priority_entries.swap(index, next);
        true
    }

    fn normalize_priorities(&mut self) {
        let mut normalized = Vec::with_capacity(self.priority_entries.len());
        for entry in self.priority_entries.drain(..) {
            let id = normalize_result_id(&entry.id);
            let title = entry.title.trim();
            let target = strip_verbatim_prefix(entry.target.trim());
            if id.is_empty()
                || target.is_empty()
                || title.is_empty()
                || normalized.iter().any(|item: &PriorityEntry| item.id == id)
            {
                continue;
            }
            normalized.push(PriorityEntry {
                id,
                title: title.to_owned(),
                target,
            });
        }
        normalized.truncate(MAX_PRIORITY_ENTRIES);
        self.priority_entries = normalized;
    }

    pub fn record_query(&mut self, query: &str) -> bool {
        let query = query.trim();
        if query.is_empty() {
            return false;
        }
        if let Some(index) = self
            .query_history
            .iter()
            .position(|item| item.eq_ignore_ascii_case(query))
        {
            self.query_history.remove(index);
        }
        self.query_history.push(query.to_owned());
        self.normalize_query_history();
        self.total_queries_committed = self.total_queries_committed.saturating_add(1);
        true
    }

    /// Record one launch of a result for the top-opened list. The title
    /// refreshes on every launch so renames heal; empty ids or titles are
    /// ignored (special rows like confirmations carry no launchable item).
    pub fn record_launch(&mut self, id: &str, title: &str) {
        self.record_launch_at(id, title, None, now_unix());
    }

    /// Records one launch at an explicit timestamp with an optional launch
    /// target. The stored frecency score is decayed to `now_unix` before the
    /// fresh launch weight is added.
    pub fn record_launch_at(&mut self, id: &str, title: &str, target: Option<&str>, now_unix: u64) {
        let id = normalize_result_id(id);
        let title = title.trim();
        if id.is_empty() || title.is_empty() {
            return;
        }
        let target = target
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .map(strip_verbatim_prefix);
        let entry = self.launch_counts.entry(id).or_insert_with(|| LaunchCount {
            title: String::new(),
            count: 0,
            target: None,
            last_used_unix: 0,
            frecency_score: 0,
        });
        if entry.last_used_unix == 0 && entry.count > 0 {
            entry.last_used_unix = now_unix;
            entry.frecency_score = entry
                .count
                .min(MIGRATION_LAUNCH_COUNT_CAP)
                .saturating_mul(LAUNCH_INCREMENT);
        }
        entry.frecency_score = decayed_score(entry.frecency_score, entry.last_used_unix, now_unix)
            .saturating_add(LAUNCH_INCREMENT);
        entry.count = entry.count.saturating_add(1);
        entry.title = title.to_owned();
        if target.is_some() {
            entry.target = target;
        }
        entry.last_used_unix = now_unix;
        self.trim_launch_counts();
    }

    fn trim_launch_counts(&mut self) {
        if self.launch_counts.len() <= MAX_LAUNCH_COUNTS {
            return;
        }
        let mut ranked = self
            .launch_counts
            .iter()
            .map(|(id, entry)| (entry.count, entry.last_used_unix, id.clone()))
            .collect::<Vec<_>>();
        ranked.sort_by(|left, right| {
            right
                .0
                .cmp(&left.0)
                .then_with(|| right.1.cmp(&left.1))
                .then_with(|| left.2.cmp(&right.2))
        });
        let protected = ranked
            .into_iter()
            .take(MAX_PROTECTED_LAUNCH_COUNTS)
            .map(|(_, _, id)| id)
            .collect::<HashSet<_>>();
        let mut candidates = self
            .launch_counts
            .iter()
            .filter(|(id, _)| !protected.contains(*id))
            .map(|(id, entry)| {
                (
                    entry.count,
                    entry.last_used_unix,
                    entry.frecency_score,
                    id.clone(),
                )
            })
            .collect::<Vec<_>>();
        candidates.sort_by(|left, right| {
            left.0
                .cmp(&right.0)
                .then_with(|| left.1.cmp(&right.1))
                .then_with(|| left.2.cmp(&right.2))
                .then_with(|| left.3.cmp(&right.3))
        });
        let excess = self.launch_counts.len() - MAX_LAUNCH_COUNTS;
        for (_, _, _, id) in candidates.into_iter().take(excess) {
            self.launch_counts.remove(&id);
        }
    }

    pub fn clear_query_history(&mut self) {
        self.query_history.clear();
        self.history_selections.clear();
        self.history_selection_times.clear();
        self.query_file_picks.clear();
        // Launch counts carry opened item titles, so clearing history must
        // clear them too; otherwise Clear would not actually forget anything.
        self.launch_counts.clear();
        // A confirmed clear is a clean slate: the lifetime total resets too,
        // otherwise Usage would keep showing runs for forgotten queries.
        self.total_queries_committed = 0;
    }

    fn normalize_query_history(&mut self) {
        let mut normalized = Vec::with_capacity(self.query_history.len());
        for query in self.query_history.drain(..) {
            let query = query.trim();
            if query.is_empty()
                || normalized
                    .iter()
                    .any(|item: &String| item.eq_ignore_ascii_case(query))
            {
                continue;
            }
            normalized.push(query.to_owned());
        }
        if normalized.len() > MAX_QUERY_HISTORY {
            let start = normalized.len() - MAX_QUERY_HISTORY;
            normalized.drain(..start);
        }
        self.query_history = normalized;
    }

    /// Record which row the user chose for a committed query. Empty query or
    /// empty id stores nothing, so system rows that were never really picked
    /// cannot poison the lookup.
    pub fn remember_history_selection(&mut self, query: &str, result_id: &str) {
        self.remember_history_selection_at(query, result_id, now_unix());
    }

    pub fn remember_history_selection_at(&mut self, query: &str, result_id: &str, now_unix: u64) {
        let key = query.trim().to_ascii_lowercase();
        let result_id = normalize_result_id(result_id);
        if key.is_empty() || result_id.is_empty() {
            return;
        }
        self.history_selections.insert(key.clone(), result_id);
        self.history_selection_times.insert(key, now_unix);
        self.trim_history_selections();
    }

    /// The row previously chosen for this query, matched the same
    /// case-insensitive way the history ring deduplicates entries.
    pub fn history_selection_for(&self, query: &str) -> Option<&str> {
        self.history_selections
            .get(&query.trim().to_ascii_lowercase())
            .map(String::as_str)
    }

    fn normalize_history_selections(&mut self) {
        let mut old_times = HashMap::<String, u64>::new();
        for (query, time) in self.history_selection_times.drain() {
            let key = query.trim().to_ascii_lowercase();
            let slot = old_times.entry(key).or_insert(0);
            *slot = (*slot).max(time);
        }
        let mut selections = HashMap::new();
        let mut times = HashMap::new();
        for (query, result_id) in self.history_selections.drain() {
            let key = query.trim().to_ascii_lowercase();
            let result_id = normalize_result_id(&result_id);
            if key.is_empty() || result_id.is_empty() {
                continue;
            }
            let time = old_times.get(&key).copied().unwrap_or(0);
            if let Some(existing_time) = times.get(&key).copied() {
                if existing_time > time {
                    continue;
                }
            }
            selections.insert(key.clone(), result_id);
            times.insert(key, time);
        }
        self.history_selections = selections;
        self.history_selection_times = times;
        self.trim_history_selections();
    }

    fn trim_history_selections(&mut self) {
        if self.history_selections.len() <= MAX_HISTORY_SELECTIONS {
            return;
        }
        let mut keys = self.history_selections.keys().cloned().collect::<Vec<_>>();
        keys.sort_by(|left, right| {
            self.history_selection_times
                .get(left)
                .copied()
                .unwrap_or(0)
                .cmp(
                    &self
                        .history_selection_times
                        .get(right)
                        .copied()
                        .unwrap_or(0),
                )
                .then_with(|| left.cmp(right))
        });
        let excess = self.history_selections.len() - MAX_HISTORY_SELECTIONS;
        for key in keys.into_iter().take(excess) {
            self.history_selections.remove(&key);
            self.history_selection_times.remove(&key);
        }
    }

    /// Remember a file the user opened for a query when it was not the newest
    /// match. Empty inputs store nothing.
    pub fn remember_file_pick(&mut self, query: &str, id: &str, target: &str, now_unix: u64) {
        let key = query.trim().to_ascii_lowercase();
        let id = normalize_result_id(id);
        let target = strip_verbatim_prefix(target.trim());
        if key.is_empty() || id.is_empty() || target.is_empty() {
            return;
        }
        self.query_file_picks.insert(
            key,
            FilePick {
                id,
                target,
                updated_unix: now_unix,
            },
        );
        self.trim_file_picks();
    }

    /// Forget the remembered file for a query, if any.
    pub fn clear_file_pick(&mut self, query: &str) -> bool {
        self.query_file_picks
            .remove(&query.trim().to_ascii_lowercase())
            .is_some()
    }

    pub fn file_pick_for(&self, query: &str) -> Option<&FilePick> {
        self.query_file_picks
            .get(&query.trim().to_ascii_lowercase())
    }

    fn normalize_file_picks(&mut self) {
        let mut normalized = HashMap::new();
        for (query, pick) in self.query_file_picks.drain() {
            let key = query.trim().to_ascii_lowercase();
            let id = normalize_result_id(&pick.id);
            let target = strip_verbatim_prefix(pick.target.trim());
            if key.is_empty() || id.is_empty() || target.is_empty() {
                continue;
            }
            let candidate = FilePick {
                id,
                target,
                updated_unix: pick.updated_unix,
            };
            if normalized
                .get(&key)
                .is_some_and(|existing: &FilePick| existing.updated_unix > candidate.updated_unix)
            {
                continue;
            }
            normalized.insert(key, candidate);
        }
        self.query_file_picks = normalized;
        self.trim_file_picks();
    }

    fn trim_file_picks(&mut self) {
        if self.query_file_picks.len() <= MAX_QUERY_FILE_PICKS {
            return;
        }
        let mut keys = self.query_file_picks.keys().cloned().collect::<Vec<_>>();
        keys.sort_by(|left, right| {
            let left_time = self
                .query_file_picks
                .get(left)
                .map_or(0, |pick| pick.updated_unix);
            let right_time = self
                .query_file_picks
                .get(right)
                .map_or(0, |pick| pick.updated_unix);
            left_time.cmp(&right_time).then_with(|| left.cmp(right))
        });
        let excess = self.query_file_picks.len() - MAX_QUERY_FILE_PICKS;
        for key in keys.into_iter().take(excess) {
            self.query_file_picks.remove(&key);
        }
    }

    fn normalize_launch_counts(&mut self, now_unix: u64) {
        // Normalize keys into a vector first: collapsing collisions straight
        // into a HashMap would overwrite one of the old records before its
        // migration and merge contributions are applied.
        let entries = self.launch_counts.drain().collect::<Vec<_>>();
        let mut merged = HashMap::<String, LaunchCount>::new();
        for (raw_id, mut entry) in entries {
            let id = normalize_result_id(&raw_id);
            entry.title = entry.title.trim().to_owned();
            entry.target = entry
                .target
                .map(|target| strip_verbatim_prefix(target.trim()))
                .filter(|target| !target.is_empty());
            if id.is_empty() || entry.title.is_empty() {
                continue;
            }
            if entry.last_used_unix == 0 && entry.count > 0 {
                if entry.target.is_none() {
                    entry.target = target_from_result_id(&id);
                }
                entry.last_used_unix = now_unix;
                entry.frecency_score = entry
                    .count
                    .min(MIGRATION_LAUNCH_COUNT_CAP)
                    .saturating_mul(LAUNCH_INCREMENT);
            }
            match merged.get_mut(&id) {
                Some(existing) => {
                    let entry_is_newer = entry.last_used_unix > existing.last_used_unix;
                    let merged_last = existing.last_used_unix.max(entry.last_used_unix);
                    let merged_score = decayed_score(
                        existing.frecency_score,
                        existing.last_used_unix,
                        merged_last,
                    )
                    .saturating_add(decayed_score(
                        entry.frecency_score,
                        entry.last_used_unix,
                        merged_last,
                    ));
                    existing.count = existing.count.saturating_add(entry.count);
                    existing.frecency_score = merged_score;
                    existing.last_used_unix = merged_last;
                    if entry_is_newer {
                        existing.title = entry.title;
                        if entry.target.is_some() {
                            existing.target = entry.target;
                        }
                    } else if existing.target.is_none() {
                        existing.target = entry.target;
                    }
                }
                None => {
                    merged.insert(id, entry);
                }
            }
        }
        self.launch_counts = merged;
        self.trim_launch_counts();
    }
}

/// Derives a launch target from an old result id when the stored record
/// predates the `target` field. Application ids with an argument or shortcut
/// suffix are deliberately not truncated: the launcher resolves those through
/// the application catalog instead.
fn target_from_result_id(id: &str) -> Option<String> {
    if let Some(path) = id.strip_prefix("file:") {
        return (!path.is_empty()).then(|| path.to_owned());
    }
    for prefix in ["application:target:", "application:source:"] {
        if let Some(rest) = id.strip_prefix(prefix) {
            if rest.contains('|') {
                return None;
            }
            return (!rest.is_empty()).then(|| rest.to_owned());
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn defaults_protect_fullscreen_enable_smooth_caret_and_use_alt_space() {
        let settings = Settings::default();
        assert_eq!(settings.activation_hotkey, HotkeyConfig::default());
        assert!(settings.ignore_hotkeys_in_fullscreen);
        assert!(settings.smooth_caret);
        assert!(settings.switch_to_english_layout);
        assert!(settings.use_system_accent);
        assert_eq!(settings.custom_selection_color, 0x4c8bf4);
        assert_eq!(settings.launcher_width, DEFAULT_LAUNCHER_WIDTH);
        assert_eq!(settings.launcher_height, DEFAULT_LAUNCHER_HEIGHT);
        assert!(settings.clear_query_on_activation);
        assert!(settings.start_with_windows);
        assert!(settings.auto_enable_everything);
        assert!(!settings.everything_install_prompt_seen);
        assert!(settings.update_checks_enabled);
        assert_eq!(
            settings.update_interval_hours,
            DEFAULT_UPDATE_INTERVAL_HOURS
        );
        assert!(!settings.auto_install_updates);
        assert_eq!(settings.last_update_check_unix, 0);
        assert!(settings.obsidian_enabled);
        assert_eq!(settings.obsidian_alias, "ob");
        assert!(settings.google_enabled);
        assert_eq!(settings.google_alias, "g");
        assert_eq!(settings.monitor_preference, MonitorPreference::Cursor);
        assert_eq!(settings.smooth_caret_duration_ms, DEFAULT_CARET_DURATION_MS);
    }

    #[test]
    fn only_the_function_row_makes_a_modifierless_global_hotkey() {
        let bare = |key: &str| HotkeyConfig {
            ctrl: false,
            alt: false,
            shift: false,
            meta: false,
            key: String::from(key),
        };
        // A modifier-less typeable key registered globally is swallowed for
        // every application, so it is never valid.
        assert!(!bare("A").is_valid_global());
        assert!(!bare("5").is_valid_global());
        assert!(!bare("Space").is_valid_global());
        assert!(!bare("Numpad5").is_valid_global());
        // Shift alone is not enough either: it would swallow the capital form
        // of the letter (Shift+A) in every application.
        let mut shift_a = bare("A");
        shift_a.shift = true;
        assert!(!shift_a.is_valid_global());
        // The function row is never typed as text, so it may stand alone, with
        // Shift, and in either case of the stored spelling.
        assert!(bare("F12").is_valid_global());
        assert!(bare("F1").is_valid_global());
        assert!(bare("f9").is_valid_global());
        let mut shift_f12 = bare("F12");
        shift_f12.shift = true;
        assert!(shift_f12.is_valid_global());
        assert!(!bare("F25").is_valid_global());
        // Ctrl, Alt or Win make a typeable key valid again.
        let mut modified = bare("A");
        modified.ctrl = true;
        assert!(modified.is_valid_global());
        let mut ctrl_space = bare("Space");
        ctrl_space.meta = true;
        assert!(ctrl_space.is_valid_global());
    }

    #[test]
    fn normalize_replaces_modifierless_typeable_hotkeys_with_defaults() {
        // The reported bug: a bare letter bound as the Game Mode shortcut
        // swallowed that key system-wide until the settings file was fixed.
        let mut settings = Settings {
            game_mode_hotkey: HotkeyConfig {
                ctrl: false,
                alt: false,
                shift: false,
                meta: false,
                key: String::from("A"),
            },
            activation_hotkey: HotkeyConfig {
                ctrl: false,
                alt: false,
                shift: false,
                meta: false,
                key: String::from("Space"),
            },
            ..Settings::default()
        };
        settings.normalize();
        assert_eq!(settings.game_mode_hotkey, default_game_mode_hotkey());
        assert_eq!(settings.activation_hotkey, HotkeyConfig::default());

        // A bare function key is a legitimate global hotkey and survives.
        settings.game_mode_hotkey = HotkeyConfig {
            ctrl: false,
            alt: false,
            shift: false,
            meta: false,
            key: String::from("F9"),
        };
        settings.normalize();
        assert_eq!(settings.game_mode_hotkey.key, String::from("F9"));

        // A Shift-only typeable key is the same bug one modifier away.
        settings.game_mode_hotkey = HotkeyConfig {
            ctrl: false,
            alt: false,
            shift: true,
            meta: false,
            key: String::from("A"),
        };
        settings.normalize();
        assert_eq!(settings.game_mode_hotkey, default_game_mode_hotkey());

        // A hand-edited empty key with a modifier parses as Space downstream,
        // so it goes back to the default instead.
        settings.game_mode_hotkey = HotkeyConfig {
            ctrl: true,
            alt: false,
            shift: false,
            meta: false,
            key: String::new(),
        };
        settings.normalize();
        assert_eq!(settings.game_mode_hotkey, default_game_mode_hotkey());
    }

    #[test]
    fn priorities_insert_newest_first_and_support_manual_management() {
        let mut settings = Settings::default();
        settings.add_priority(PriorityEntry {
            id: String::from("application:one"),
            title: String::from("One"),
            target: String::from("C:/One.lnk"),
        });
        settings.add_priority(PriorityEntry {
            id: String::from("application:two"),
            title: String::from("Two"),
            target: String::from("C:/Two.lnk"),
        });
        assert_eq!(
            settings
                .priority_entries
                .iter()
                .map(|entry| entry.id.as_str())
                .collect::<Vec<_>>(),
            ["application:two", "application:one"]
        );
        settings.add_priority(PriorityEntry {
            id: String::from("application:one"),
            title: String::from("One"),
            target: String::from("C:/One.lnk"),
        });
        assert_eq!(settings.priority_entries[0].id, "application:one");
        assert_eq!(settings.priority_entries.len(), 2);
        assert!(settings.move_priority(0, 1));
        assert_eq!(settings.priority_entries[1].id, "application:one");
        assert!(settings.remove_priority("application:one"));
        assert_eq!(settings.priority_entries.len(), 1);
        assert!(!settings.remove_priority("missing"));
    }

    #[test]
    fn normalize_priorities_discards_invalid_and_duplicate_entries() {
        let mut settings = Settings {
            priority_entries: vec![
                PriorityEntry {
                    id: String::from(" application:one "),
                    title: String::from(" One "),
                    target: String::from(" C:/One.lnk "),
                },
                PriorityEntry {
                    id: String::from("application:one"),
                    title: String::from("Duplicate"),
                    target: String::from("C:/Duplicate.lnk"),
                },
                PriorityEntry {
                    id: String::from("application:invalid"),
                    title: String::new(),
                    target: String::from("C:/Invalid.lnk"),
                },
            ],
            ..Settings::default()
        };
        settings.normalize();
        assert_eq!(settings.priority_entries.len(), 1);
        assert_eq!(settings.priority_entries[0].id, "application:one");
        assert_eq!(settings.priority_entries[0].target, "C:/One.lnk");
    }

    #[test]
    fn dimensions_are_clamped_to_safe_window_bounds() {
        let mut settings = Settings {
            launcher_width: 1,
            launcher_height: u16::MAX,
            ..Settings::default()
        };
        settings.normalize();
        assert_eq!(settings.launcher_width, MIN_LAUNCHER_WIDTH);
        assert_eq!(settings.launcher_height, MAX_LAUNCHER_HEIGHT);

        settings.launcher_width = u16::MAX;
        settings.launcher_height = 1;
        settings.normalize();
        assert_eq!(settings.launcher_width, MAX_LAUNCHER_WIDTH);
        assert_eq!(settings.launcher_height, MIN_LAUNCHER_HEIGHT);
    }

    #[test]
    fn history_selection_survives_the_query_ring_and_uses_its_own_bound() {
        let mut settings = Settings::default();
        assert!(settings.record_query("Counter"));
        settings.remember_history_selection_at("counter", "application:csgo", 100);
        assert_eq!(
            settings.history_selection_for("  COUNTER "),
            Some("application:csgo")
        );

        settings
            .query_history
            .extend((0..40).map(|i| format!("q{i}")));
        settings.normalize_at(200);
        assert!(!settings.query_history.iter().any(|q| q == "Counter"));
        assert_eq!(
            settings.history_selection_for("counter"),
            Some("application:csgo")
        );

        for index in 0..(MAX_HISTORY_SELECTIONS + 4) {
            settings.remember_history_selection_at(
                &format!("query-{index}"),
                "application:item",
                index as u64 + 300,
            );
        }
        assert_eq!(settings.history_selections.len(), MAX_HISTORY_SELECTIONS);
        assert_eq!(
            settings.history_selection_times.len(),
            MAX_HISTORY_SELECTIONS
        );
        assert_eq!(settings.history_selection_for("counter"), None);
        assert!(settings.history_selection_for("query-4").is_some());

        settings.clear_query_history();
        assert!(settings.history_selections.is_empty());
        assert!(settings.history_selection_times.is_empty());
    }

    #[test]
    fn history_selection_ignores_empty_inputs() {
        let mut settings = Settings::default();
        settings.record_query("steam");
        settings.remember_history_selection("steam", "   ");
        settings.remember_history_selection("   ", "application:steam");
        assert!(settings.history_selections.is_empty());
    }

    #[test]
    fn settings_without_history_selections_still_load() {
        let legacy: Settings = serde_json::from_str(r#"{"query_history":["steam"]}"#).unwrap();
        assert_eq!(legacy.query_history, ["steam"]);
        assert!(legacy.history_selections.is_empty());
        assert_eq!(legacy.history_selection_for("steam"), None);
    }

    #[test]
    fn query_history_is_deduplicated_and_bounded() {
        let mut settings = Settings::default();
        assert!(settings.record_query(" Steam "));
        assert!(settings.record_query("ext:zip"));
        assert!(settings.record_query("steam"));
        assert_eq!(settings.query_history, ["ext:zip", "steam"]);
        settings
            .query_history
            .extend((0..40).map(|i| format!("q{i}")));
        settings.normalize();
        assert_eq!(settings.query_history.len(), MAX_QUERY_HISTORY);
        assert_eq!(settings.query_history.last().unwrap(), "q39");
        settings.clear_query_history();
        assert!(settings.query_history.is_empty());
    }

    #[test]
    fn total_queries_counter_counts_commits_not_empty_input() {
        let mut settings = Settings::default();
        assert_eq!(settings.total_queries_committed, 0);
        assert!(!settings.record_query("   "));
        assert_eq!(settings.total_queries_committed, 0);
        assert!(settings.record_query("steam"));
        assert!(settings.record_query("steam"));
        assert_eq!(settings.total_queries_committed, 2);
        settings.clear_query_history();
        assert_eq!(settings.total_queries_committed, 0);
    }

    #[test]
    fn launch_counts_track_titles_and_clear_forgets_them() {
        let mut settings = Settings::default();
        assert!(settings.record_query("Steam"));
        assert!(settings.record_query("steam"));
        assert!(settings.record_query("ext:zip"));
        assert_eq!(settings.total_queries_committed, 3);
        settings.record_launch("application:steam", "Steam");
        settings.record_launch("application:steam", "Steam Renamed");
        settings.record_launch("file:notes", "notes.txt");
        settings.record_launch("", "No Id");
        settings.record_launch("no-title", "   ");
        let steam = &settings.launch_counts["application:steam"];
        assert_eq!(steam.title, "Steam Renamed");
        assert_eq!(steam.count, 2);
        assert_eq!(settings.launch_counts["file:notes"].count, 1);
        assert_eq!(settings.launch_counts.len(), 2);
        settings.clear_query_history();
        assert!(settings.launch_counts.is_empty());
        assert!(settings.query_history.is_empty());
        assert_eq!(settings.total_queries_committed, 0);
    }

    #[test]
    fn duration_is_clamped_to_motion_budget() {
        let mut settings = Settings {
            smooth_caret_duration_ms: 1,
            ..Settings::default()
        };
        settings.normalize();
        assert_eq!(settings.smooth_caret_duration_ms, MIN_CARET_DURATION_MS);

        settings.smooth_caret_duration_ms = u16::MAX;
        settings.normalize();
        assert_eq!(settings.smooth_caret_duration_ms, MAX_CARET_DURATION_MS);
    }

    fn legacy_launch(title: &str, count: u64) -> LaunchCount {
        LaunchCount {
            title: title.to_owned(),
            count,
            ..LaunchCount::default()
        }
    }

    #[test]
    fn new_settings_default_to_off_and_legacy_json_loads() {
        let defaults = Settings::default();
        assert!(!defaults.prioritize_frequent_files);
        assert!(!defaults.prioritize_frequent_apps);
        assert!(!defaults.remember_query_picks);
        let legacy: Settings = serde_json::from_str(
            r#"{
                "query_history": ["steam"],
                "history_selections": {"steam": "application:steam"},
                "launch_counts": {"application:steam": {"title": "Steam", "count": 4}},
                "priority_entries": [{"id": "application:steam", "title": "Steam", "target": "C:/Steam.lnk"}]
            }"#,
        )
        .unwrap();
        assert!(!legacy.prioritize_frequent_files);
        assert!(!legacy.prioritize_frequent_apps);
        assert!(!legacy.remember_query_picks);
        assert!(legacy.query_file_picks.is_empty());
        assert!(legacy.history_selection_times.is_empty());
        assert_eq!(legacy.launch_counts["application:steam"].count, 4);
        assert_eq!(legacy.launch_counts["application:steam"].last_used_unix, 0);
    }

    #[test]
    fn launch_counts_migrate_once_and_never_revive_decayed_zero_scores() {
        let mut settings = Settings {
            launch_counts: HashMap::from([
                (
                    r"file:C:\Scripts\old.cmd".to_owned(),
                    legacy_launch("old", 5),
                ),
                (
                    r"file:C:\Scripts\spent.txt".to_owned(),
                    LaunchCount {
                        title: String::from("spent"),
                        count: 9,
                        target: None,
                        last_used_unix: 500,
                        frecency_score: 0,
                    },
                ),
                (
                    "application:target:c:\\tools\\app.exe|args:--profile".to_owned(),
                    legacy_launch("app", 3),
                ),
                (
                    "application:target:c:\\tools\\plain.exe".to_owned(),
                    legacy_launch("plain", 2),
                ),
            ]),
            ..Settings::default()
        };

        settings.normalize_at(2_000);

        let old = &settings.launch_counts[r"file:C:\Scripts\old.cmd"];
        assert_eq!(old.target.as_deref(), Some(r"C:\Scripts\old.cmd"));
        assert_eq!(old.last_used_unix, 2_000);
        assert_eq!(old.frecency_score, 5_000);

        let spent = &settings.launch_counts[r"file:C:\Scripts\spent.txt"];
        assert_eq!(spent.last_used_unix, 500);
        assert_eq!(spent.frecency_score, 0, "decayed zero must stay zero");

        let with_args =
            &settings.launch_counts["application:target:c:\\tools\\app.exe|args:--profile"];
        assert_eq!(with_args.target, None, "pipe suffix must not be truncated");
        assert_eq!(with_args.frecency_score, 3_000);

        let plain = &settings.launch_counts["application:target:c:\\tools\\plain.exe"];
        assert_eq!(plain.target.as_deref(), Some(r"c:\tools\plain.exe"));

        settings.normalize_at(9_000);
        assert_eq!(
            settings.launch_counts[r"file:C:\Scripts\old.cmd"].last_used_unix,
            2_000
        );
        assert_eq!(
            settings.launch_counts[r"file:C:\Scripts\spent.txt"].frecency_score,
            0
        );
    }

    #[test]
    fn launch_count_collisions_migrate_first_and_merge_decayed_scores() {
        let now = 3_000_000;
        let older_last = 2_000_000;
        let mut settings = Settings {
            launch_counts: HashMap::from([
                (
                    r"file:\\?\C:\Scripts\backup.cmd".to_owned(),
                    LaunchCount {
                        title: String::from("old title"),
                        count: 2,
                        target: Some(r"\\?\C:\Scripts\backup.cmd".to_owned()),
                        last_used_unix: 0,
                        frecency_score: 0,
                    },
                ),
                (
                    r"file:C:\Scripts\backup.cmd".to_owned(),
                    LaunchCount {
                        title: String::from("newer title"),
                        count: 3,
                        target: None,
                        last_used_unix: older_last,
                        frecency_score: 4_000,
                    },
                ),
            ]),
            ..Settings::default()
        };

        settings.normalize_at(now);

        assert_eq!(settings.launch_counts.len(), 1);
        let merged = &settings.launch_counts[r"file:C:\Scripts\backup.cmd"];
        let legacy_score = 2_000_u64;
        let expected =
            decayed_score(legacy_score, now, now) + decayed_score(4_000, older_last, now);
        assert_eq!(merged.count, 5);
        assert_eq!(merged.last_used_unix, now);
        assert_eq!(merged.frecency_score, expected);
        assert_eq!(merged.title, "old title");
        assert_eq!(merged.target.as_deref(), Some(r"C:\Scripts\backup.cmd"));
    }

    #[test]
    fn priority_entries_normalize_verbatim_ids_and_dedupe_in_order() {
        let mut settings = Settings {
            priority_entries: vec![
                PriorityEntry {
                    id: String::from(r"application:target:\\?\c:\tools\app.exe"),
                    title: String::from("App"),
                    target: String::from(r"\\?\C:\Tools\App.lnk"),
                },
                PriorityEntry {
                    id: String::from(r"application:target:c:\tools\app.exe"),
                    title: String::from("Duplicate"),
                    target: String::from(r"C:\Tools\Duplicate.lnk"),
                },
                PriorityEntry {
                    id: String::from(r"file:C:\Notes\Keep.TXT"),
                    title: String::from("Keep"),
                    target: String::from(r"\\?\C:\Notes\Keep.TXT"),
                },
            ],
            ..Settings::default()
        };
        settings.normalize_at(1_000);
        assert_eq!(settings.priority_entries.len(), 2);
        assert_eq!(
            settings.priority_entries[0].id,
            r"application:target:c:\tools\app.exe"
        );
        assert_eq!(settings.priority_entries[0].title, "App");
        assert_eq!(settings.priority_entries[0].target, r"C:\Tools\App.lnk");
        assert_eq!(settings.priority_entries[1].id, r"file:C:\Notes\Keep.TXT");
    }

    #[test]
    fn history_selection_times_drop_orphans_and_missing_times_sort_oldest() {
        let mut settings = Settings {
            history_selections: HashMap::from([
                (String::from("Steam"), String::from("application:steam")),
                (String::from("old"), String::from("application:old")),
            ]),
            history_selection_times: HashMap::from([
                (String::from("steam"), 50),
                (String::from("orphan"), 999),
            ]),
            ..Settings::default()
        };
        settings.normalize_at(1_000);
        assert_eq!(
            settings.history_selection_for("steam"),
            Some("application:steam")
        );
        assert_eq!(settings.history_selection_times["steam"], 50);
        assert_eq!(settings.history_selection_times["old"], 0);
        assert!(!settings.history_selection_times.contains_key("orphan"));
    }

    #[test]
    fn file_picks_normalize_and_evict_least_recently_updated() {
        let mut settings = Settings::default();
        settings.remember_file_pick(
            "Report",
            r"file:\\?\C:\Reports\old.txt",
            r"\\?\C:\Reports\old.txt",
            100,
        );
        assert_eq!(
            settings.file_pick_for(" report ").unwrap().id,
            r"file:C:\Reports\old.txt"
        );
        assert!(settings.clear_file_pick("REPORT"));
        assert!(settings.file_pick_for("report").is_none());

        for index in 0..(MAX_QUERY_FILE_PICKS + 3) {
            settings.remember_file_pick(
                &format!("q-{index}"),
                &format!(r"file:C:\f\file-{index}.txt"),
                &format!(r"C:\f\file-{index}.txt"),
                index as u64 + 1,
            );
        }
        assert_eq!(settings.query_file_picks.len(), MAX_QUERY_FILE_PICKS);
        assert!(settings.file_pick_for("q-0").is_none());
        assert!(settings.file_pick_for("q-2").is_none());
        assert!(settings.file_pick_for("q-3").is_some());
        settings.clear_query_history();
        assert!(settings.query_file_picks.is_empty());
    }

    #[test]
    fn launch_count_cap_evicts_one_off_records_but_keeps_popular_ones() {
        let now = 2_000_000;
        let mut counts = HashMap::new();
        counts.insert(
            "application:target:c:\\tools\\ayugram.exe".to_owned(),
            LaunchCount {
                title: String::from("AyuGram"),
                count: 159,
                target: Some(String::from(r"c:\tools\ayugram.exe")),
                last_used_unix: 1_000_000,
                frecency_score: 159_000,
            },
        );
        for index in 0..(MAX_LAUNCH_COUNTS + 76) {
            counts.insert(
                format!(r"file:C:\Temp\one-{index}.txt"),
                LaunchCount {
                    title: format!("one-{index}.txt"),
                    count: 1,
                    target: Some(format!(r"C:\Temp\one-{index}.txt")),
                    last_used_unix: now - index as u64,
                    frecency_score: 1_000,
                },
            );
        }
        let mut settings = Settings {
            launch_counts: counts,
            ..Settings::default()
        };
        settings.normalize_at(now);
        assert_eq!(settings.launch_counts.len(), MAX_LAUNCH_COUNTS);
        assert_eq!(
            settings.launch_counts["application:target:c:\\tools\\ayugram.exe"].count,
            159
        );
        assert!(settings
            .launch_counts
            .contains_key(r"file:C:\Temp\one-0.txt"));
        assert!(!settings
            .launch_counts
            .contains_key(r"file:C:\Temp\one-1099.txt"));
    }

    #[test]
    fn decayed_score_accumulates_across_regular_launches_without_resetting() {
        let mut settings = Settings::default();
        let start = 1_000_000_000_u64;
        let interval = 12 * 86_400_u64;
        let mut now = start;
        for _ in 0..29 {
            settings.record_launch_at(
                r"file:C:\Scripts\backup.cmd",
                "backup",
                Some(r"C:\Scripts\backup.cmd"),
                now,
            );
            now += interval;
        }
        let entry = &settings.launch_counts[r"file:C:\Scripts\backup.cmd"];
        assert_eq!(entry.count, 29);
        assert!(entry.frecency_score > 2_000 && entry.frecency_score < 2_500);
        assert!(
            decayed_score(entry.frecency_score, entry.last_used_unix, now) < entry.frecency_score
        );
    }
}
