use std::collections::{HashMap, HashSet};
use std::io::Write;

use flux_core::{ResultKind, ResultSource, SearchResult};

use super::applications::{canonical_application_key, resolve_bare_executable_path};

pub(crate) fn trace_query_probe(query: &str, results: &[SearchResult]) {
    let normalized = query.trim().to_ascii_lowercase();
    if !matches!(
        normalized.as_str(),
        "1+1"
            | "2026-08"
            | "powershell"
            | "pwsh"
            | "q"
            | "中"
            | "文"
            | "中文"
            | "q中"
            | "q文"
            | "q中文"
    ) {
        return;
    }
    let Some(path) = std::env::var_os("FLUX_QUERY_PROBE_FILE") else {
        return;
    };
    let Ok(mut file) = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)
    else {
        return;
    };
    let snapshot = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|duration| duration.as_micros())
        .unwrap_or_default();
    let sanitize = |value: &str| value.replace(['\t', '\r', '\n'], " ");
    let _ = writeln!(
        file,
        "snapshot={snapshot}\tquery={}\tcount={}",
        sanitize(&normalized),
        results.len()
    );
    for (index, result) in results.iter().enumerate() {
        let target = result.target.as_deref().map(sanitize).unwrap_or_default();
        let identity = canonical_application_key(result)
            .map(|value| sanitize(&value))
            .unwrap_or_default();
        let _ = writeln!(
            file,
            "snapshot={snapshot}\tquery={}\tindex={index}\tid={}\ttitle={}\tsource={:?}\tkind={:?}\ttarget={}\tidentity={}",
            sanitize(&normalized),
            sanitize(&result.id),
            sanitize(&result.title),
            result.source,
            result.kind,
            target,
            identity
        );
    }
}

pub(crate) fn merge_application_duplicates(results: Vec<SearchResult>) -> Vec<SearchResult> {
    let mut positions = HashMap::<String, usize>::new();
    let mut merged = Vec::with_capacity(results.len());

    for result in results {
        let Some(identity) = canonical_application_key(&result) else {
            merged.push(result);
            continue;
        };
        let Some(existing_index) = positions.get(&identity).copied() else {
            positions.insert(identity, merged.len());
            merged.push(result);
            continue;
        };

        let existing_is_exact_console = is_exact_console_result(&merged[existing_index]);
        let result_is_exact_console = is_exact_console_result(&result);
        if application_source_rank(&result) < application_source_rank(&merged[existing_index]) {
            let preserved_id = result_is_exact_console
                .then(|| result.id.clone())
                .or_else(|| existing_is_exact_console.then(|| merged[existing_index].id.clone()));
            merged[existing_index] = result;
            if let Some(id) = preserved_id {
                merged[existing_index].id = id;
            }
        } else if result_is_exact_console && !existing_is_exact_console {
            merged[existing_index].id = result.id;
        }
    }
    merged
}

fn is_exact_console_result(result: &SearchResult) -> bool {
    matches!(
        result.id.as_str(),
        "system:command-prompt" | "system:powershell"
    )
}

fn application_source_rank(result: &SearchResult) -> u8 {
    let subtitle = result.subtitle.to_ascii_lowercase();
    match result.source {
        ResultSource::ApplicationCatalog if subtitle.contains("start menu") => 0,
        ResultSource::ApplicationCatalog => 1,
        // A locally resolved path is the same kind of evidence as an indexed one,
        // so neither displaces the other; the row that arrived first is kept.
        ResultSource::Everything | ResultSource::FileSystem => 2,
        ResultSource::Plugin => 3,
        ResultSource::BuiltIn => 4,
    }
}

fn is_everything_file(result: &SearchResult) -> bool {
    result.source == ResultSource::Everything && result.kind == ResultKind::File
}

/// Keep Everything's native modified-date order for non-application files.
///
/// The global ranker still decides which provider tier occupies each result
/// slot, so application results remain first. Only unexcluded Everything file
/// slots whose rows are present in the provider's own answer are replaced, in
/// the order returned by the date-sorted IPC query. Pinned or remembered files
/// stay where ranking put them, and rows injected from history or found by the
/// path probe are never overwritten by a misaligned zip.
pub(crate) fn preserve_everything_file_order(
    merged: &mut [SearchResult],
    provider_order: &[SearchResult],
    excluded_ids: &HashSet<String>,
    reorder_files: bool,
) {
    if !reorder_files {
        return;
    }
    let eligible =
        |result: &SearchResult| is_everything_file(result) && !excluded_ids.contains(&result.id);
    let provider_ids = provider_order
        .iter()
        .filter(|result| is_everything_file(result))
        .map(|result| result.id.as_str())
        .collect::<HashSet<_>>();
    let mut available = merged
        .iter()
        .filter(|result| eligible(result))
        .map(|result| (result.id.clone(), result.clone()))
        .collect::<HashMap<_, _>>();
    let slots = merged
        .iter()
        .enumerate()
        .filter(|(_, result)| eligible(result) && provider_ids.contains(result.id.as_str()))
        .map(|(index, _)| index)
        .collect::<Vec<_>>();

    let mut filled = 0;
    for provider_row in provider_order.iter().filter(|result| eligible(result)) {
        if filled >= slots.len() {
            break;
        }
        let Some(result) = available.remove(&provider_row.id) else {
            continue;
        };
        merged[slots[filled]] = result;
        filled += 1;
    }
}

pub(crate) fn normalize_built_in_executable_targets(results: &mut [SearchResult]) {
    for result in results {
        if result.source != ResultSource::BuiltIn || !result.id.starts_with("system:") {
            continue;
        }
        let Some(target) = result.target.as_deref() else {
            continue;
        };
        if let Some(resolved) = resolve_bare_executable_path(target) {
            result.target = Some(resolved);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::applications::canonical_application_id;
    use flux_core::rank_results_with_priorities;

    #[test]
    fn everything_file_order_is_preserved_after_app_first_ranking() {
        let application = SearchResult {
            id: String::from("application:report-viewer"),
            title: String::from("Report Viewer"),
            subtitle: String::from("Application"),
            kind: ResultKind::Application,
            source: ResultSource::ApplicationCatalog,
            target: Some(String::from(r"C:\\ReportViewer.lnk")),
        };
        let newest = SearchResult::file(
            String::from(r"C:\\workspace\\report-z.txt"),
            String::from("report-z.txt"),
            String::from(r"C:\\workspace"),
        );
        let older = SearchResult::file(
            String::from(r"C:\\workspace\\report-a.txt"),
            String::from("report-a.txt"),
            String::from(r"C:\\workspace"),
        );
        let newest_id = newest.id.clone();
        let older_id = older.id.clone();
        let mut merged = vec![application.clone(), older, newest];
        let provider_order = vec![merged[2].clone(), merged[1].clone()];

        preserve_everything_file_order(&mut merged, &provider_order, &HashSet::new(), true);

        assert_eq!(merged[0].id, application.id);
        assert_eq!(merged[1].id, newest_id);
        assert_eq!(merged[2].id, older_id);
    }

    fn everything_file(path: &str) -> SearchResult {
        SearchResult::file(
            path.to_owned(),
            path.rsplit('\\').next().unwrap_or(path).to_owned(),
            String::new(),
        )
    }

    fn assert_same_rows(before: &[SearchResult], after: &[SearchResult]) {
        let mut expected = before.iter().map(|r| r.id.clone()).collect::<Vec<_>>();
        let mut actual = after.iter().map(|r| r.id.clone()).collect::<Vec<_>>();
        expected.sort();
        actual.sort();
        assert_eq!(
            actual, expected,
            "rows must be reordered, never lost or duplicated"
        );
    }

    #[test]
    fn injected_everything_row_keeps_its_slot_without_duplicating_provider_rows() {
        let injected = everything_file(r"C:\Scripts\old.txt");
        let newest = everything_file(r"C:\Scripts\a.txt");
        let older = everything_file(r"C:\Scripts\b.txt");
        let mut merged = vec![injected.clone(), newest.clone(), older.clone()];
        let provider_order = vec![newest.clone(), older.clone()];
        let before = merged.clone();

        preserve_everything_file_order(&mut merged, &provider_order, &HashSet::new(), true);

        assert_eq!(merged[0].id, injected.id);
        assert_eq!(merged[1].id, newest.id);
        assert_eq!(merged[2].id, older.id);
        assert_same_rows(&before, &merged);
    }

    #[test]
    fn filesystem_duplicate_does_not_misalign_provider_rows() {
        let duplicate = SearchResult::from_existing_path(r"C:\Scripts\old.txt");
        let newest = everything_file(r"C:\Scripts\a.txt");
        let older = everything_file(r"C:\Scripts\b.txt");
        let mut merged = vec![duplicate.clone(), newest.clone(), older.clone()];
        let provider_order = vec![
            everything_file(r"C:\Scripts\old.txt"),
            newest.clone(),
            older.clone(),
        ];
        let before = merged.clone();

        preserve_everything_file_order(&mut merged, &provider_order, &HashSet::new(), true);

        assert_eq!(merged[0].id, duplicate.id);
        assert_eq!(merged[1].id, newest.id);
        assert_eq!(merged[2].id, older.id);
        assert_same_rows(&before, &merged);
    }

    #[test]
    fn preserve_is_a_permutation_for_mismatched_and_duplicate_provider_rows() {
        let first = everything_file(r"C:\Scripts\a.txt");
        let second = everything_file(r"C:\Scripts\b.txt");
        let missing = everything_file(r"C:\Scripts\missing.txt");
        let injected = everything_file(r"C:\Scripts\injected.txt");
        let scenarios: Vec<(Vec<SearchResult>, Vec<SearchResult>)> = vec![
            (
                vec![first.clone(), second.clone(), injected.clone()],
                vec![second.clone(), first.clone()],
            ),
            (
                vec![first.clone(), second.clone()],
                vec![second.clone(), first.clone(), missing.clone()],
            ),
            (
                vec![first.clone(), second.clone()],
                vec![second.clone(), second.clone(), first.clone()],
            ),
            (
                vec![injected.clone(), first.clone()],
                vec![first.clone(), injected.clone(), first.clone()],
            ),
        ];

        for (merged, provider_order) in scenarios {
            let mut reordered = merged.clone();
            preserve_everything_file_order(&mut reordered, &provider_order, &HashSet::new(), true);
            assert_same_rows(&merged, &reordered);
            let unique = reordered
                .iter()
                .map(|r| r.id.as_str())
                .collect::<std::collections::HashSet<_>>();
            assert_eq!(unique.len(), reordered.len(), "no duplicated ids");
        }
    }

    #[test]
    fn excluded_pinned_file_keeps_its_ranked_slot_and_remaining_rows_follow_provider_order() {
        let pinned = everything_file(r"C:\Scripts\pinned.txt");
        let newest = everything_file(r"C:\Scripts\a.txt");
        let older = everything_file(r"C:\Scripts\b.txt");
        // The ranker put the pinned row first and swapped the two plain
        // files; Everything still reports its own date order for all three.
        let mut merged = vec![pinned.clone(), older.clone(), newest.clone()];
        let provider_order = vec![pinned.clone(), newest.clone(), older.clone()];
        let excluded = HashSet::from([pinned.id.clone()]);
        let before = merged.clone();

        preserve_everything_file_order(&mut merged, &provider_order, &excluded, true);

        assert_eq!(merged[0].id, pinned.id);
        assert_eq!(merged[1].id, newest.id);
        assert_eq!(merged[2].id, older.id);
        assert_same_rows(&before, &merged);
    }

    #[test]
    fn application_duplicates_merge_by_canonical_target_and_prefer_start_menu() {
        let app_paths = SearchResult {
            id: String::from("application:app-paths:chrome"),
            title: String::from("chrome"),
            subtitle: String::from("Application • App Paths"),
            kind: ResultKind::Application,
            source: ResultSource::ApplicationCatalog,
            target: Some(String::from(
                r"C:\Program Files\Google\Chrome\Application\chrome.exe",
            )),
        };
        let start_menu = SearchResult {
            id: String::from("application:start-menu:google-chrome"),
            title: String::from("Google Chrome"),
            subtitle: String::from("Application • Start Menu"),
            kind: ResultKind::Application,
            source: ResultSource::ApplicationCatalog,
            target: Some(String::from(
                r"C:/Program Files/Google/Chrome/Application/chrome.exe",
            )),
        };
        let everything = SearchResult::file(
            String::from(r"C:\Program Files\Google\Chrome\Application\chrome.exe"),
            String::from("chrome.exe"),
            String::from(r"C:\Program Files\Google\Chrome\Application"),
        );
        let merged = merge_application_duplicates(vec![app_paths, everything, start_menu]);

        assert_eq!(merged.len(), 1);
        assert_eq!(merged[0].title, "Google Chrome");
        assert!(merged[0].subtitle.contains("Start Menu"));
    }

    #[cfg(windows)]
    #[test]
    fn system_power_shell_merges_only_with_the_same_real_executable_path() {
        let powershell_path =
            resolve_bare_executable_path("powershell.exe").expect("PowerShell should resolve");
        let system = SearchResult {
            id: String::from("system:powershell"),
            title: String::from("PowerShell"),
            subtitle: String::from("Windows PowerShell"),
            kind: ResultKind::Command,
            source: ResultSource::BuiltIn,
            target: Some(String::from("powershell.exe")),
        };
        let app_path = SearchResult {
            id: canonical_application_id(&powershell_path).unwrap(),
            title: String::from("PowerShell"),
            subtitle: String::from("Application • App Paths"),
            kind: ResultKind::Application,
            source: ResultSource::ApplicationCatalog,
            target: Some(powershell_path),
        };
        let powershell_7 = SearchResult {
            id: String::from(r"application:target:c:\\program files\\powershell\\7\\pwsh.exe"),
            title: String::from("PowerShell 7"),
            subtitle: String::from("Application • App Paths"),
            kind: ResultKind::Application,
            source: ResultSource::ApplicationCatalog,
            target: Some(String::from(r"C:\\Program Files\\PowerShell\\7\\pwsh.exe")),
        };

        let merged = merge_application_duplicates(vec![system, app_path, powershell_7]);
        assert_eq!(merged.len(), 2);
        assert!(merged.iter().any(|result| result.title == "PowerShell"));
        assert!(merged.iter().any(|result| result.title == "PowerShell 7"));
    }

    #[cfg(windows)]
    #[test]
    fn post_merge_exact_console_identity_survives_catalog_collision_and_ranks_first() {
        let powershell_path =
            resolve_bare_executable_path("powershell.exe").expect("PowerShell should resolve");
        let system = SearchResult {
            id: String::from("system:powershell"),
            title: String::from("PowerShell"),
            subtitle: String::from("Windows PowerShell"),
            kind: ResultKind::Command,
            source: ResultSource::BuiltIn,
            target: Some(String::from("powershell.exe")),
        };
        let catalog = SearchResult {
            id: canonical_application_id(&powershell_path).unwrap(),
            title: String::from("Windows PowerShell"),
            subtitle: String::from("Application • Start Menu"),
            kind: ResultKind::Application,
            source: ResultSource::ApplicationCatalog,
            target: Some(powershell_path),
        };

        let mut merged = merge_application_duplicates(vec![system, catalog]);
        rank_results_with_priorities("powershell", &mut merged, &[]);

        assert_eq!(merged.len(), 1);
        assert_eq!(merged[0].id, "system:powershell");
    }
}
