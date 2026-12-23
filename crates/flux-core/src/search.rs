use std::collections::HashMap;

use crate::search_match::{
    is_application_path, match_app_title, match_file_title, normalize, path_match_tier,
    path_query_text,
};
use crate::settings::{decayed_score, FilePick, LaunchCount};

pub(crate) const MAX_RESULTS: usize = 16;

/// Rank for a row that has nothing to do with the typed path. Every query that is
/// not a path puts all rows here, so their order is exactly what it was before.
const NO_PATH_MATCH: u8 = 9;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ResultKind {
    Command,
    Application,
    File,
    Placeholder,
}

/// Identifies the provider that produced a result. Flow keeps program search
/// separate from file search; the source tier lets Flux preserve that boundary
/// even when both providers return executable-looking paths.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ResultSource {
    BuiltIn,
    ApplicationCatalog,
    Everything,
    Plugin,
    /// A place resolved by asking the filesystem directly, because the indexer
    /// may not cover the volume it lives on.
    FileSystem,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SearchResult {
    pub id: String,
    pub title: String,
    pub subtitle: String,
    pub kind: ResultKind,
    pub source: ResultSource,
    pub target: Option<String>,
}

/// Sort key returned by [`SearchResult::priority_relevance`]. Lower is better.
///
/// Components, in order: path query tier, application pin (flag, order),
/// provider tier, file pin (flag, order), remembered selection, title match
/// tier, usage key, subtitle match, title tie-break.
pub type RankKey = (u8, (u8, usize), u8, (u8, usize), u8, u8, u32, u8, String);

/// Per-query ranking inputs beyond the query text itself. History references
/// are optional so tests and callers without usage state keep the old order.
#[derive(Clone, Copy)]
pub struct RankingContext<'a> {
    pub priorities: &'a [String],
    pub launch_counts: Option<&'a HashMap<String, LaunchCount>>,
    pub history_selections: Option<&'a HashMap<String, String>>,
    pub file_picks: Option<&'a HashMap<String, FilePick>>,
    pub prioritize_frequent_files: bool,
    pub prioritize_frequent_apps: bool,
    pub remember_query_picks: bool,
    pub now_unix: u64,
}

impl<'a> RankingContext<'a> {
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        priorities: &'a [String],
        launch_counts: &'a HashMap<String, LaunchCount>,
        history_selections: &'a HashMap<String, String>,
        file_picks: &'a HashMap<String, FilePick>,
        prioritize_frequent_files: bool,
        prioritize_frequent_apps: bool,
        remember_query_picks: bool,
        now_unix: u64,
    ) -> Self {
        Self {
            priorities,
            launch_counts: Some(launch_counts),
            history_selections: Some(history_selections),
            file_picks: Some(file_picks),
            prioritize_frequent_files,
            prioritize_frequent_apps,
            remember_query_picks,
            now_unix,
        }
    }

    pub fn priorities_only(priorities: &'a [String]) -> Self {
        Self {
            priorities,
            launch_counts: None,
            history_selections: None,
            file_picks: None,
            prioritize_frequent_files: false,
            prioritize_frequent_apps: false,
            remember_query_picks: false,
            now_unix: 0,
        }
    }

    pub fn without_history() -> Self {
        Self::priorities_only(&[])
    }
}

/// Query-side inputs that stay the same for every row of one ranking pass.
///
/// Normalizing the query, parsing its path form and looking up the remembered
/// picks used to run once per row; a 64-row page repeated that work 64 times.
/// [`rank_results_with_context`] prepares it once and every row reads it.
pub(crate) struct PreparedRankQuery<'a> {
    normalized: String,
    path_query: Option<String>,
    remembered_application: Option<&'a str>,
    remembered_file: Option<&'a str>,
}

impl<'a> PreparedRankQuery<'a> {
    pub(crate) fn new(query: &str, context: &RankingContext<'a>) -> Self {
        let normalized = normalize(query);
        let path_query = path_query_text(&normalized);
        let picks_active = !normalized.is_empty() && context.remember_query_picks;
        let remembered_application = if picks_active {
            context
                .history_selections
                .and_then(|selections| selections.get(&normalized))
                .map(String::as_str)
        } else {
            None
        };
        let remembered_file = if picks_active {
            context
                .file_picks
                .and_then(|picks| picks.get(&normalized))
                .map(|pick| pick.id.as_str())
        } else {
            None
        };
        Self {
            normalized,
            path_query,
            remembered_application,
            remembered_file,
        }
    }
}

impl SearchResult {
    pub fn file(path: String, title: String, subtitle: String) -> Self {
        let is_application = is_application_path(&path);
        let display_title = if is_application {
            title
                .rsplit_once('.')
                .map(|(stem, _)| stem.to_owned())
                .unwrap_or(title)
        } else {
            title
        };
        Self {
            id: format!("file:{path}"),
            title: display_title,
            subtitle,
            kind: if is_application {
                ResultKind::Application
            } else {
                ResultKind::File
            },
            source: ResultSource::Everything,
            target: Some(path),
        }
    }

    /// A row for a place that exists on disk, for the volumes an indexer may
    /// never have read.
    ///
    /// A folder reads exactly like a folder row from the file provider - the leaf
    /// as the title, the parent as the subtitle - and an executable keeps the
    /// application shape, so the icon, the row and Enter all behave the way the
    /// user already expects from a search hit.
    pub fn from_existing_path(path: &str) -> Self {
        let place = path.trim().trim_matches('"');
        let steps = place.trim_end_matches(['\\', '/']);
        let leaf = steps.rsplit(['\\', '/']).next().unwrap_or(steps);
        let parent = steps
            .get(..steps.len() - leaf.len())
            .unwrap_or_default()
            .trim_end_matches(['\\', '/']);
        let mut result = Self::file(place.to_owned(), leaf.to_owned(), parent.to_owned());
        result.source = ResultSource::FileSystem;
        result
    }

    pub fn display_text(&self) -> String {
        format!("{}  -  {}", self.title, self.subtitle)
    }

    /// Lower sort key means a result is more useful for the current query.
    /// The place a typed path names comes first, and otherwise applications
    /// deliberately outrank indexed files and folders.
    pub fn relevance(&self, query: &str) -> RankKey {
        self.priority_relevance(query, &RankingContext::without_history())
    }

    pub(crate) fn priority_relevance(&self, query: &str, context: &RankingContext<'_>) -> RankKey {
        let prepared = PreparedRankQuery::new(query, context);
        self.priority_relevance_prepared(&prepared, context)
    }

    pub(crate) fn priority_relevance_prepared(
        &self,
        prepared: &PreparedRankQuery<'_>,
        context: &RankingContext<'_>,
    ) -> RankKey {
        let query = &prepared.normalized;
        let title = normalize(&self.title);
        let subtitle = normalize(&self.subtitle);
        // Compared against the full path rather than the leaf: `C:\Tools\cmd` names
        // a place, and the folder itself has to win over its own contents no matter
        // which provider listed it. A query that is not a path leaves every row at
        // the same tier, so nothing else on screen reorders.
        let path_tier = prepared
            .path_query
            .as_deref()
            .map_or(NO_PATH_MATCH, |path_query| {
                path_match_tier(self.target.as_deref().unwrap_or_default(), path_query)
            });
        let (provider_tier, title_tier) = match self.source {
            ResultSource::ApplicationCatalog => (0, match_app_title(&title, query)),
            ResultSource::BuiltIn => (1, match_app_title(&title, query)),
            ResultSource::Plugin => (2, match_app_title(&title, query)),
            ResultSource::Everything | ResultSource::FileSystem => match self.kind {
                ResultKind::Application => (3, match_app_title(&title, query)),
                ResultKind::Command | ResultKind::Placeholder | ResultKind::File => {
                    (4, match_file_title(&title, query))
                }
            },
        };
        let subtitle_match = if !query.is_empty() && subtitle.contains(query.as_str()) {
            0
        } else {
            1
        };
        let is_application = matches!(self.kind, ResultKind::Application);
        let is_file = matches!(self.kind, ResultKind::File);
        let priority_position = context.priorities.iter().position(|id| id == &self.id);
        let exact_calculator = self.id == "builtin:calculator";
        let exact_shell_command = (self.id == "system:command-prompt"
            && matches!(query.as_str(), "cmd" | "command prompt" | "command line"))
            || (self.id == "system:powershell"
                && matches!(query.as_str(), "powershell" | "pwsh" | "power shell"));
        let app_pin = if exact_calculator || exact_shell_command {
            (0, 0)
        } else if is_application {
            priority_position.map_or((1, 0), |index| (0, index.saturating_add(1)))
        } else {
            (1, 0)
        };
        let file_pin = if is_file {
            priority_position.map_or((1, 0), |index| (0, index.saturating_add(1)))
        } else {
            (1, 0)
        };
        let preferred = if query.is_empty() || !context.remember_query_picks {
            1
        } else if is_application {
            u8::from(prepared.remembered_application != Some(self.id.as_str()))
        } else if is_file {
            u8::from(prepared.remembered_file != Some(self.id.as_str()))
        } else {
            1
        };
        let usage_score = if query.is_empty() {
            0
        } else if (is_application && context.prioritize_frequent_apps)
            || (is_file && context.prioritize_frequent_files)
        {
            context
                .launch_counts
                .and_then(|counts| counts.get(&self.id))
                .map_or(0, |entry| {
                    decayed_score(entry.frecency_score, entry.last_used_unix, context.now_unix)
                })
        } else {
            0
        };
        let usage_key = u32::MAX - usage_score.min(u32::MAX as u64) as u32;
        let title_key = if is_file { String::new() } else { title };
        (
            path_tier,
            app_pin,
            provider_tier,
            file_pin,
            preferred,
            title_tier,
            usage_key,
            subtitle_match,
            title_key,
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::rank_results;

    #[test]
    fn shortcut_and_executable_paths_are_applications() {
        assert_eq!(
            SearchResult::file(
                String::from("C:/Users/Test/Google Chrome.lnk"),
                String::from("Google Chrome.lnk"),
                String::new(),
            )
            .kind,
            ResultKind::Application
        );
    }

    #[test]
    fn from_existing_path_shapes_a_folder_row_like_a_provider_row() {
        let row = SearchResult::from_existing_path(r"C:\Tools\cmd");
        assert_eq!(row.title, "cmd");
        assert_eq!(row.subtitle, r"C:\Tools");
        assert_eq!(row.kind, ResultKind::File);
        assert_eq!(row.source, ResultSource::FileSystem);
        assert_eq!(row.target.as_deref(), Some(r"C:\Tools\cmd"));
    }

    #[test]
    fn from_existing_path_for_a_url_is_an_application() {
        let row = SearchResult::from_existing_path(r"C:\Tools\cmd\download office.url");
        assert_eq!(row.kind, ResultKind::Application);
        assert_eq!(row.title, "download office");
        assert_eq!(row.subtitle, r"C:\Tools\cmd");
    }

    #[test]
    fn from_existing_path_keeps_a_bare_drive_readable() {
        let row = SearchResult::from_existing_path(r"C:\");
        assert_eq!(row.title, "C:");
        assert_eq!(row.subtitle, "");
        assert_eq!(
            row.target.as_deref(),
            Some(r"C:\"),
            "a drive root has to stay a root, not the drive-relative `C:` a stat reads as a different place"
        );
    }

    #[test]
    fn the_place_a_path_names_beats_applications_and_its_own_contents() {
        let mut results = vec![
            SearchResult {
                id: String::from("application:chrome"),
                title: String::from("Chrome"),
                subtitle: String::from("Application • Start Menu"),
                kind: ResultKind::Application,
                source: ResultSource::ApplicationCatalog,
                target: Some(String::from(r"C:\Program Files\Chrome\chrome.exe")),
            },
            SearchResult::file(
                String::from(r"C:\Tools\cmd\download office.url"),
                String::from("download office.url"),
                String::from(r"C:\Tools\cmd"),
            ),
            SearchResult::from_existing_path(r"C:\Tools\cmd"),
        ];

        rank_results(r"C:\Tools\cmd", &mut results);

        assert_eq!(results[0].target.as_deref(), Some(r"C:\Tools\cmd"));
        assert_eq!(results[1].title, "download office");
        assert_eq!(results[2].id, "application:chrome");
    }

    #[test]
    fn a_word_query_leaves_applications_before_files() {
        // The path tier is the same constant for every row when the query names no
        // place, so the standing invariant - applications outrank indexed files -
        // cannot be moved by this rule.
        let mut results = vec![
            SearchResult::file(
                String::from(r"C:\Library\steam.txt"),
                String::from("steam.txt"),
                String::from(r"C:\Library"),
            ),
            SearchResult {
                id: String::from("application:steam"),
                title: String::from("Steam"),
                subtitle: String::from("Application • Start Menu"),
                kind: ResultKind::Application,
                source: ResultSource::ApplicationCatalog,
                target: Some(String::from(r"C:\Steam\steam.exe")),
            },
        ];

        rank_results("steam", &mut results);

        assert_eq!(results[0].source, ResultSource::ApplicationCatalog);
        assert_eq!(results[1].source, ResultSource::Everything);
    }
}
