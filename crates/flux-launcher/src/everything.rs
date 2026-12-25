use std::path::PathBuf;
#[cfg(windows)]
use std::process::Command;
#[cfg(windows)]
use std::sync::OnceLock;
use std::sync::{
    mpsc::{self, SyncSender},
    Arc, Mutex,
};
use std::thread;
use std::time::Duration;

use everything_ipc::wm::{EverythingClient, RequestFlags, SearchFlags, Sort};
use flux_core::SearchResult;

use super::everything_window::{
    is_plain_ascii_query, make_everything_result, EverythingWindow, WINDOW_MAX_RESULTS,
};
use windui::prelude::Sender;

const MAX_RESULTS: u32 = 16;
// A date-sorted query is a full sort of every match, so a slow machine can take
// longer than the old 350 ms bound on a broad prefix. While typing, the next
// request supersedes a slow one inside Everything anyway; the bound only has to
// stop a dead service from parking the worker forever.
const QUERY_TIMEOUT: Duration = Duration::from_millis(1000);
pub const WINGET_PACKAGE_ID: &str = "voidtools.Everything";

fn startup_args() -> [&'static str; 1] {
    ["-startup"]
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum InstallationState {
    Installed(PathBuf),
    Missing,
}

impl InstallationState {
    pub fn is_installed(&self) -> bool {
        matches!(self, Self::Installed(_))
    }
}

pub fn installation_state() -> InstallationState {
    if std::env::var_os("FLUX_SMOKE_EVERYTHING_MISSING").is_some() {
        return InstallationState::Missing;
    }
    if std::env::var_os("FLUX_SMOKE_EVERYTHING_INSTALLED").is_some() {
        return InstallationState::Installed(PathBuf::from("Everything.exe"));
    }
    installed_executable()
        .map(InstallationState::Installed)
        .unwrap_or(InstallationState::Missing)
}

pub fn winget_install_args() -> [&'static str; 4] {
    ["install", "-e", "--id", WINGET_PACKAGE_ID]
}

#[cfg(windows)]
fn everything_start_lock() -> &'static Mutex<()> {
    static LOCK: OnceLock<Mutex<()>> = OnceLock::new();
    LOCK.get_or_init(|| Mutex::new(()))
}

fn should_start_everything(ipc_available: bool, process_running: bool) -> bool {
    !ipc_available && !process_running
}

/// Parse one `tasklist /FO CSV /NH` line: true when it names Everything.exe
/// running outside session 0. The Everything *service* shares the exe name
/// but always runs in session 0, while its GUI client (the IPC server Flux
/// needs) runs in the user session: matching the service would make Flux
/// believe Everything is already running and skip spawning the client
/// forever. Columns are Image Name, PID, Session Name, Session#, Mem Usage;
/// short lines without a session column keep the old name-only match.
/// Extracted pure for tests; the live check stays in `everything_process_running`.
#[cfg(windows)]
fn is_everything_tasklist_line(line: &str) -> bool {
    let cells: Vec<&str> = line
        .trim_start()
        .trim_start_matches('"')
        .split([',', '"'])
        .filter(|cell| !cell.is_empty())
        .collect();
    let [name, ..] = cells.as_slice() else {
        return false;
    };
    if !name.eq_ignore_ascii_case("Everything.exe") {
        return false;
    }
    match cells.get(3) {
        Some(session) => *session != "0",
        None => true,
    }
}

/// Cross-process guard around the check+spawn sequence.
///
/// Two Flux processes (login storm, double launch, flaky single-instance
/// handoff) can both observe "nobody home" and spawn Everything twice — and
/// two servers wedge IPC for both. A session-local named mutex serializes the
/// sequence across processes: whoever loses skips spawning (the winner is
/// handling it). Abandoned (crashed holder) counts as acquirable. Together
/// with the in-process lock in the starter and Everything's own
/// single-instance exit, this is the duplicate-spawn protection.
#[cfg(windows)]
struct EverythingStarterGuard {
    handle: windows::Win32::Foundation::HANDLE,
}

#[cfg(windows)]
impl EverythingStarterGuard {
    fn acquire() -> Option<Self> {
        let handle = unsafe {
            windows::Win32::System::Threading::CreateMutexW(
                None,
                false,
                windows::core::w!("FluxLauncherEverythingStarter"),
            )
        }
        .ok()?;
        // Zero timeout: never block the caller (this runs on start paths,
        // sometimes the UI thread). A held mutex means another instance is
        // starting Everything right now, so skipping is the safe direction.
        let wait = unsafe { windows::Win32::System::Threading::WaitForSingleObject(handle, 0) };
        if wait == windows::Win32::Foundation::WAIT_OBJECT_0
            || wait == windows::Win32::Foundation::WAIT_ABANDONED
        {
            Some(Self { handle })
        } else {
            unsafe {
                let _ = windows::Win32::Foundation::CloseHandle(handle);
            }
            None
        }
    }
}

#[cfg(windows)]
impl Drop for EverythingStarterGuard {
    fn drop(&mut self) {
        unsafe {
            let _ = windows::Win32::Foundation::CloseHandle(self.handle);
        }
    }
}

/// Spawn a console helper from the GUI-subsystem launcher without allocating a
/// console window on screen. `CREATE_NO_WINDOW` (0x08000000) is what keeps a
/// startup `tasklist` probe from flashing a terminal window for ~1 s.
#[cfg(windows)]
fn silent_command(program: impl AsRef<std::ffi::OsStr>) -> Command {
    use std::os::windows::process::CommandExt;
    let mut command = Command::new(program);
    command.creation_flags(0x0800_0000);
    command
}

#[cfg(windows)]
fn everything_process_running() -> bool {
    let Ok(output) = silent_command("tasklist")
        .args(["/FI", "IMAGENAME eq Everything.exe", "/FO", "CSV", "/NH"])
        .output()
    else {
        return false;
    };

    if !output.status.success() {
        return false;
    }

    String::from_utf8_lossy(&output.stdout)
        .lines()
        .any(is_everything_tasklist_line)
}

pub fn start_background_if_installed() -> Result<InstallationState, String> {
    let state = installation_state();
    let InstallationState::Installed(path) = &state else {
        return Ok(state);
    };

    #[cfg(windows)]
    {
        let _guard = everything_start_lock()
            .lock()
            .map_err(|_| String::from("Everything startup lock is poisoned"))?;
        // Cross-process first: another Flux instance may be starting
        // Everything right now; spawning twice wedges IPC for both.
        let _cross_guard = match EverythingStarterGuard::acquire() {
            Some(guard) => guard,
            None => return Ok(state),
        };
        let ipc_available = EverythingClient::new().is_ok();
        let process_running = everything_process_running();
        if !should_start_everything(ipc_available, process_running) {
            return Ok(state);
        }
        // Nothing usable alive (no IPC, no client process): spawn. Any
        // earlier attempt is dead by definition here, so no sticky flag —
        // a dead child must not block the next retry forever.
        if let Err(error) = Command::new(path).args(startup_args()).spawn() {
            return Err(format!(
                "Unable to start Everything in the background: {error}"
            ));
        }
    }
    Ok(state)
}

pub fn launch_winget_install() -> Result<(), String> {
    #[cfg(windows)]
    {
        Command::new("winget")
            .args(winget_install_args())
            .spawn()
            .map(|_| ())
            .map_err(|error| format!("Unable to start winget: {error}"))
    }
    #[cfg(not(windows))]
    {
        Err(String::from("winget is only available on Windows"))
    }
}

#[cfg(windows)]
fn installed_executable() -> Option<PathBuf> {
    let mut candidates = Vec::new();
    for variable in ["ProgramFiles", "ProgramFiles(x86)", "LOCALAPPDATA"] {
        if let Some(root) = std::env::var_os(variable).map(PathBuf::from) {
            candidates.push(root.join("Everything").join("Everything.exe"));
            candidates.push(root.join("Everything 1.4").join("Everything.exe"));
            candidates.push(root.join("Everything 1.5").join("Everything.exe"));
            if let Ok(entries) = std::fs::read_dir(&root) {
                candidates.extend(entries.flatten().filter_map(|entry| {
                    let name = entry.file_name().to_string_lossy().to_ascii_lowercase();
                    (name.starts_with("everything") && entry.path().is_dir())
                        .then(|| entry.path().join("Everything.exe"))
                }));
            }
        }
    }
    candidates
        .into_iter()
        .find(|path| path.is_file())
        .or_else(|| {
            let output = silent_command("where")
                .arg("Everything.exe")
                .output()
                .ok()?;
            if !output.status.success() {
                return None;
            }
            output
                .stdout
                .split(|byte| *byte == b'\r' || *byte == b'\n')
                .filter(|line| !line.is_empty())
                .filter_map(|line| std::str::from_utf8(line).ok().map(PathBuf::from))
                .find(|path| path.is_file())
        })
}

#[cfg(not(windows))]
fn installed_executable() -> Option<PathBuf> {
    None
}

#[derive(Clone, Debug)]
pub struct EverythingResponse {
    pub sequence: u64,
    pub query: String,
    pub results: Vec<SearchResult>,
    pub status: String,
    pub available: bool,
    pub window: Option<EverythingWindow>,
}

#[derive(Clone, Debug)]
struct EverythingRequest {
    sequence: u64,
    query: String,
}

/// Single-flight Everything worker. Every reply is tagged with the sequence
/// and normalized query of the request that produced it; cache-before-sequence
/// in `background_tasks` deliberately keeps a trailing window even when a newer
/// keystroke has superseded the reply, while result commits require both the
/// current sequence and query to match.
///
/// `everything-ipc` 0.1.4 delivers any `WM_COPYDATA` reply to the *current*
/// receiver without checking its `id`, and does not join its message thread on
/// drop unless `drop-join-thread` is enabled. A late reply can therefore land on
/// the next query's receiver; `query_everything` rejects replies whose `id` is
/// not greater than the last accepted id, or that lack the requested columns,
/// and drops the client so a desynced reply window is never reused. The check
/// is deliberately tolerant of Everything omitting optional columns or falling
/// back to another sort on machines without fast date modified sort. Cache
/// insertion still keys by the request's own base, so a mismatched reply can
/// never poison the window cache.
pub struct EverythingWorker {
    latest: Arc<Mutex<Option<EverythingRequest>>>,
    wake: SyncSender<()>,
}

impl EverythingWorker {
    pub fn spawn(output: Sender<EverythingResponse>) -> Self {
        let latest = Arc::new(Mutex::new(None::<EverythingRequest>));
        let latest_for_worker = Arc::clone(&latest);
        let (wake, receiver) = mpsc::sync_channel::<()>(1);

        thread::Builder::new()
            .name(String::from("flux-everything"))
            .spawn(move || {
                let mut client = None::<EverythingClient>;
                let mut last_reply_id = None::<u32>;
                while receiver.recv().is_ok() {
                    let Some(request) = latest_for_worker
                        .lock()
                        .ok()
                        .and_then(|mut slot| slot.take())
                    else {
                        continue;
                    };
                    let response = query_everything(&mut client, &mut last_reply_id, request);
                    let _ = output.send(response);
                }
            })
            .expect("failed to create Everything worker thread");

        Self { latest, wake }
    }

    pub fn request(&self, sequence: u64, query: String) {
        if let Ok(mut latest) = self.latest.lock() {
            *latest = Some(EverythingRequest { sequence, query });
            let _ = self.wake.try_send(());
        }
    }
}

fn query_everything(
    client: &mut Option<EverythingClient>,
    last_reply_id: &mut Option<u32>,
    request: EverythingRequest,
) -> EverythingResponse {
    if client.is_none() {
        *client = EverythingClient::new().ok();
    }

    let Some(ipc_client) = client.as_ref() else {
        return EverythingResponse {
            sequence: request.sequence,
            query: request.query,
            results: Vec::new(),
            status: String::from("Everything is not available"),
            available: false,
            window: None,
        };
    };

    let query = request.query.clone();
    // Validate the raw query sent to Everything before any case folding: Unicode
    // `to_lowercase()` maps e.g. Kelvin sign `K` to ASCII `k`, which would let a
    // non-ASCII query build a window keyed under a different plain-ASCII base.
    let keep_window = is_plain_ascii_query(&query);
    let query_lower = if keep_window {
        query.to_ascii_lowercase()
    } else {
        String::new()
    };
    // Plain queries fetch a small trailing window in Everything's own order.
    // The IPC scan cost is dominated by sorting and counting all matches, so
    // 1024 rows costs about 1 ms more than 16 while letting the next keystroke
    // answer locally when it is a plain extension of this query. Syntax queries
    // never build a window, so they need only 16 rows.
    let request_flags = if keep_window {
        RequestFlags::FileName | RequestFlags::Path | RequestFlags::DateModified
    } else {
        RequestFlags::FileName | RequestFlags::Path
    };
    // Explicitly pin the search semantics: Everything's UI settings
    // (`match_case`, `match_whole_word`, `match_diacritics`, `match_regex`) are
    // ambient, but EVERYTHING_IPC_QUERY2 carries its own flags and empty flags
    // give plain case-insensitive, diacritic-insensitive substring matching.
    let receiver = match ipc_client
        .query(&query)
        .search_flags(SearchFlags::empty())
        .request_flags(request_flags)
        .sort(Sort::DateModifiedDescending)
        .max_results(if keep_window {
            WINDOW_MAX_RESULTS
        } else {
            MAX_RESULTS
        })
        .call()
    {
        Ok(receiver) => receiver,
        Err(error) => {
            *client = None;
            return EverythingResponse {
                sequence: request.sequence,
                query: request.query,
                results: Vec::new(),
                status: format!("Everything query failed to send: {error}"),
                available: false,
                window: None,
            };
        }
    };
    let list = match receiver.recv_timeout(QUERY_TIMEOUT) {
        Ok(list) => list,
        Err(_) => {
            // After a timeout a late reply could be delivered to the next
            // query's sender by the crate. Recreate the client on the next query
            // instead of reusing a reply window with stale sender state.
            *client = None;
            return EverythingResponse {
                sequence: request.sequence,
                query: request.query,
                results: Vec::new(),
                status: String::from("Everything query timed out"),
                available: false,
                window: None,
            };
        }
    };
    // `everything-ipc` routes a WM_COPYDATA reply to whichever receiver is
    // current, without verifying that its id matches the pending query. Ids are
    // allocated from one monotonic process-wide counter, so a reply with an id
    // not greater than the last accepted one is stale. Require the columns we
    // decode, but tolerate Everything omitting optional flags or falling back
    // to another sort on hosts without fast date modified sort.
    let stale_reply = last_reply_id.is_some_and(|prev| list.id() <= prev)
        || !list
            .request_flags()
            .contains(RequestFlags::FileName | RequestFlags::Path);
    if stale_reply {
        *client = None;
        return EverythingResponse {
            sequence: request.sequence,
            query: request.query,
            results: Vec::new(),
            status: String::from("Everything reply did not match the pending request"),
            available: false,
            window: None,
        };
    }
    *last_reply_id = Some(list.id());
    let total_len = list.total_len();
    let complete = list.len() == total_len && total_len <= WINDOW_MAX_RESULTS as usize;
    let results = list
        .iter()
        .take(MAX_RESULTS as usize)
        .filter_map(|item| {
            let title = item.get_string(RequestFlags::FileName)?;
            let folder = item.get_string(RequestFlags::Path).unwrap_or_default();
            Some(make_everything_result(&title, &folder))
        })
        .collect::<Vec<_>>();
    if super::paint_trace::enabled() {
        // Approximate decoded IPC payload bytes for the trace-driven benchmark.
        let bytes: usize = list
            .iter()
            .map(|item| {
                let title = item.get_string(RequestFlags::FileName).unwrap_or_default();
                let folder = item.get_string(RequestFlags::Path).unwrap_or_default();
                title.len() + folder.len() + 8
            })
            .sum();
        super::paint_trace::note(
            "ipc-bytes",
            &format!("query={} rows={} bytes={}", query, results.len(), bytes),
        );
    }
    // IPC header documents that reply `sort_type` "maybe different to requested
    // sort type". The cutoff tie guard assumes DateModifiedDescending order and
    // real DateModified values, so only build a window when both hold.
    let window = if keep_window
        && list.sort() == Sort::DateModifiedDescending
        && list.request_flags().contains(RequestFlags::DateModified)
    {
        let rows = list.iter().map(|item| {
            let title = item.get_string(RequestFlags::FileName).unwrap_or_default();
            let folder = item.get_string(RequestFlags::Path).unwrap_or_default();
            let date = item
                .get_time(RequestFlags::DateModified)
                .map(|ft| ((ft.dwHighDateTime as u64) << 32) | (ft.dwLowDateTime as u64))
                .unwrap_or_default();
            (title, folder, date)
        });
        EverythingWindow::from_display_rows(query_lower, rows, complete)
    } else {
        None
    };
    EverythingResponse {
        sequence: request.sequence,
        query: request.query,
        status: format!("{} Everything result(s)", results.len()),
        results,
        available: true,
        window,
    }
}

#[cfg(test)]
mod tests {
    #[cfg(windows)]
    use super::is_everything_tasklist_line;
    #[cfg(windows)]
    use super::EverythingStarterGuard;
    use super::{should_start_everything, startup_args, winget_install_args, WINGET_PACKAGE_ID};
    use crate::everything_window::join_everything_path;

    #[test]
    fn startup_uses_official_background_option() {
        assert_eq!(startup_args(), ["-startup"]);
    }

    #[test]
    fn winget_install_uses_exact_official_package_id() {
        assert_eq!(
            winget_install_args(),
            ["install", "-e", "--id", WINGET_PACKAGE_ID]
        );
    }

    #[test]
    fn does_not_start_when_everything_ipc_is_already_available() {
        assert!(!should_start_everything(true, false));
    }

    #[test]
    fn does_not_start_when_everything_process_is_already_running() {
        assert!(!should_start_everything(false, true));
    }

    #[test]
    fn starts_only_when_ipc_and_process_are_both_absent() {
        assert!(should_start_everything(false, false));
    }

    #[cfg(windows)]
    #[test]
    fn tasklist_line_matches_everything_exe_robustly() {
        assert!(is_everything_tasklist_line(
            "\"Everything.exe\",\"1234\",\"Console\",\"1\",\"45,000 K\""
        ));
        assert!(is_everything_tasklist_line("  \"EVERYTHING.EXE\",\"1234\""));
        assert!(is_everything_tasklist_line("Everything.exe,1234"));
        assert!(!is_everything_tasklist_line(
            "\"chrome.exe\",\"1234\",\"Console\",\"1\",\"45,000 K\""
        ));
        assert!(!is_everything_tasklist_line(
            "\"Image Name\",\"PID\",\"Session Name\",\"Session#\",\"Mem Usage\""
        ));
        assert!(!is_everything_tasklist_line(""));
        assert!(!is_everything_tasklist_line("INFO: No tasks are running."));
    }

    /// The Everything service shares the exe name but always runs in
    /// session 0, while its GUI client (the IPC server Flux needs) runs in
    /// the user session. Matching the service would make Flux believe
    /// Everything is already running and skip spawning the client forever.
    #[cfg(windows)]
    #[test]
    fn tasklist_line_ignores_the_service_in_session_zero() {
        assert!(!is_everything_tasklist_line(
            "\"Everything.exe\",\"7824\",\"Services\",\"0\",\"112 K\""
        ));
        assert!(is_everything_tasklist_line(
            "\"Everything.exe\",\"32596\",\"Console\",\"1\",\"541,864 K\""
        ));
    }

    /// Regression test for duplicate Everything instances: the starter mutex
    /// must be exclusive, so a second Flux process can never pass the guard
    /// while the first one holds it (the exact double-spawn race). Mutexes
    /// are recursive on the owning thread, so exclusion is proven from
    /// another thread, which is what a second process looks like.
    #[cfg(windows)]
    #[test]
    fn starter_guard_is_exclusive_across_acquirers() {
        let first = EverythingStarterGuard::acquire();
        assert!(first.is_some(), "first acquire must succeed");
        let second = std::thread::scope(|scope| {
            scope
                .spawn(|| EverythingStarterGuard::acquire().is_some())
                .join()
                .unwrap()
        });
        assert!(
            !second,
            "second acquire while held must fail so no duplicate spawn"
        );
        drop(first);
        let third = std::thread::scope(|scope| {
            scope
                .spawn(|| EverythingStarterGuard::acquire().is_some())
                .join()
                .unwrap()
        });
        assert!(third, "mutex must be acquirable again after release");
    }

    #[test]
    fn joins_windows_folder_and_filename_without_duplicate_separator() {
        assert_eq!(
            join_everything_path(r"C:\Windows", "explorer.exe"),
            r"C:\Windows\explorer.exe"
        );
        assert_eq!(
            join_everything_path(r"C:\Windows\", "explorer.exe"),
            r"C:\Windows\explorer.exe"
        );
    }
}
