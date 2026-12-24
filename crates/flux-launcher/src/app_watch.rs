//! Change notifications for the application catalog sources.
//!
//! The catalog is built from the Start Menu shortcuts and the App Paths
//! registry keys. An uninstaller removes both while the launcher keeps running
//! in the tray, so the worker must be told when either source changed instead
//! of serving the catalog loaded at process start until the next restart.

#[cfg(windows)]
use std::sync::Arc;

#[cfg(windows)]
type ChangeCallback = Arc<dyn Fn() + Send + Sync + 'static>;

#[cfg(windows)]
#[derive(Clone, Copy)]
enum AppPathsRoot {
    CurrentUser,
    LocalMachine,
}

#[cfg(windows)]
const WATCHER_STACK_BYTES: usize = 256 * 1024;

/// Starts background watchers for the Start Menu trees and both App Paths
/// registry keys. Every watcher thread lives for the rest of the process and
/// blocks in the kernel until its source changes; there is no timer and no
/// periodic rescan. A source that is missing is retried when its parent
/// changes, which is also event-driven. The callback may be invoked from any
/// watcher thread; `on_broken` runs if a watcher cannot continue watching.
#[cfg(windows)]
pub(crate) fn watch_application_sources(
    on_change: impl Fn() + Send + Sync + 'static,
    on_broken: impl Fn() + Send + Sync + 'static,
) {
    let callback: ChangeCallback = Arc::new(on_change);
    let broken: ChangeCallback = Arc::new(on_broken);
    for root in super::app_scan::start_menu_roots() {
        let callback = Arc::clone(&callback);
        let broken = Arc::clone(&broken);
        let _ = std::thread::Builder::new()
            .name(String::from("flux-app-watch-menu"))
            .stack_size(WATCHER_STACK_BYTES)
            .spawn(move || {
                watch_directory(root, callback);
                broken();
            });
    }
    for root in [AppPathsRoot::CurrentUser, AppPathsRoot::LocalMachine] {
        let callback = Arc::clone(&callback);
        let broken = Arc::clone(&broken);
        let _ = std::thread::Builder::new()
            .name(String::from("flux-app-watch-registry"))
            .stack_size(WATCHER_STACK_BYTES)
            .spawn(move || {
                watch_app_paths(root, callback);
                broken();
            });
    }
}

#[cfg(not(windows))]
pub(crate) fn watch_application_sources(
    _on_change: impl Fn() + Send + Sync + 'static,
    _on_broken: impl Fn() + Send + Sync + 'static,
) {
}

#[cfg(windows)]
fn open_directory_watch(
    path: &std::path::Path,
    overlapped: bool,
) -> Option<windows::Win32::Foundation::HANDLE> {
    use windows::core::PCWSTR;
    use windows::Win32::Storage::FileSystem::{
        CreateFileW, FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OVERLAPPED, FILE_LIST_DIRECTORY,
        FILE_SHARE_DELETE, FILE_SHARE_READ, FILE_SHARE_WRITE, OPEN_EXISTING,
    };

    let wide: Vec<u16> = path
        .to_string_lossy()
        .encode_utf16()
        .chain(std::iter::once(0))
        .collect();
    let flags = if overlapped {
        FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OVERLAPPED
    } else {
        FILE_FLAG_BACKUP_SEMANTICS
    };
    unsafe {
        CreateFileW(
            PCWSTR(wide.as_ptr()),
            FILE_LIST_DIRECTORY.0,
            FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
            None,
            OPEN_EXISTING,
            flags,
            None,
        )
    }
    .ok()
}

/// Blocks until the watched directory reports a change. The buffer is `u32`
/// aligned, as `ReadDirectoryChangesW` requires. A successful call with zero
/// bytes still reports an overflow, which means a change was lost and the
/// catalog has to be rebuilt.
#[cfg(windows)]
fn read_directory_change(handle: windows::Win32::Foundation::HANDLE, subtree: bool) -> bool {
    use windows::Win32::Storage::FileSystem::{
        ReadDirectoryChangesW, FILE_NOTIFY_CHANGE_DIR_NAME, FILE_NOTIFY_CHANGE_FILE_NAME,
        FILE_NOTIFY_CHANGE_LAST_WRITE,
    };

    let mut buffer = [0_u32; 4096];
    let mut bytes = 0_u32;
    let result = unsafe {
        ReadDirectoryChangesW(
            handle,
            buffer.as_mut_ptr().cast(),
            (buffer.len() * std::mem::size_of::<u32>()) as u32,
            subtree,
            FILE_NOTIFY_CHANGE_FILE_NAME
                | FILE_NOTIFY_CHANGE_DIR_NAME
                | FILE_NOTIFY_CHANGE_LAST_WRITE,
            Some(&mut bytes),
            None,
            None,
        )
    };
    result.is_ok()
}

/// Blocks on a directory notification handle and reports every change under
/// the watched tree. If the tree disappears, the thread waits on its parent
/// and retries once the parent changes, without polling.
#[cfg(windows)]
fn watch_directory(root: std::path::PathBuf, on_change: ChangeCallback) {
    use windows::Win32::Foundation::CloseHandle;

    let mut announce_on_open = false;
    let mut retried_while_present = false;
    loop {
        if let Some(handle) = open_directory_watch(&root, false) {
            if announce_on_open {
                announce_on_open = false;
                on_change();
            }
            loop {
                if read_directory_change(handle, true) {
                    retried_while_present = false;
                    on_change();
                } else {
                    break;
                }
            }
            let _ = unsafe { CloseHandle(handle) };
            // The watch broke: rebuild once so changes from before the failure
            // are reflected even if the tree never comes back.
            on_change();
            if root.is_dir() {
                if retried_while_present {
                    // The directory exists but cannot be watched: stop and let
                    // the worker fall back to rebuilding per query.
                    return;
                }
                retried_while_present = true;
                continue;
            }
        } else if root.is_dir() {
            if retried_while_present {
                return;
            }
            retried_while_present = true;
            continue;
        }
        if !wait_for_parent_directory_change(&root) {
            return;
        }
        announce_on_open = true;
        retried_while_present = false;
    }
}

/// Waits for a change in the direct parent of a missing watched tree. The
/// notification is armed before the child is checked again, so a tree created
/// while this function is running cannot be missed. Returns false when no
/// parent directory can be watched.
#[cfg(windows)]
fn wait_for_parent_directory_change(root: &std::path::Path) -> bool {
    use windows::core::PCWSTR;
    use windows::Win32::Foundation::CloseHandle;
    use windows::Win32::Storage::FileSystem::{
        ReadDirectoryChangesW, FILE_NOTIFY_CHANGE_DIR_NAME, FILE_NOTIFY_CHANGE_FILE_NAME,
        FILE_NOTIFY_CHANGE_LAST_WRITE,
    };
    use windows::Win32::System::Threading::{CreateEventW, WaitForSingleObject, INFINITE};
    use windows::Win32::System::IO::{CancelIoEx, GetOverlappedResult, OVERLAPPED};

    let Some(parent) = root.parent() else {
        return false;
    };
    let Some(handle) = open_directory_watch(parent, true) else {
        return false;
    };
    let Ok(event) = (unsafe { CreateEventW(None, false, false, PCWSTR::null()) }) else {
        let _ = unsafe { CloseHandle(handle) };
        return false;
    };
    let mut overlapped = OVERLAPPED {
        hEvent: event,
        ..Default::default()
    };
    let mut buffer = [0_u32; 1024];
    let armed = unsafe {
        ReadDirectoryChangesW(
            handle,
            buffer.as_mut_ptr().cast(),
            (buffer.len() * std::mem::size_of::<u32>()) as u32,
            false,
            FILE_NOTIFY_CHANGE_FILE_NAME
                | FILE_NOTIFY_CHANGE_DIR_NAME
                | FILE_NOTIFY_CHANGE_LAST_WRITE,
            None,
            Some(&mut overlapped),
            None,
        )
    };
    if armed.is_err() {
        let _ = unsafe { CloseHandle(handle) };
        let _ = unsafe { CloseHandle(event) };
        return false;
    }
    if root.is_dir() {
        let _ = unsafe { CancelIoEx(handle, Some(&overlapped)) };
        // The canceled read still owns the buffer until it completes.
        let mut transferred = 0_u32;
        let _ = unsafe { GetOverlappedResult(handle, &overlapped, &mut transferred, true) };
        let _ = unsafe { CloseHandle(handle) };
        let _ = unsafe { CloseHandle(event) };
        return true;
    }
    let _ = unsafe { WaitForSingleObject(event, INFINITE) };
    let _ = unsafe { CloseHandle(handle) };
    let _ = unsafe { CloseHandle(event) };
    true
}

/// Blocks on registry notifications for one App Paths root. The synchronous
/// form returns only after a change, so no event object is needed. If the key
/// is missing or its watch breaks, the thread waits on the parent key and
/// retries when the parent changes.
#[cfg(windows)]
fn watch_app_paths(root: AppPathsRoot, on_change: ChangeCallback) {
    use windows::core::PCWSTR;
    use windows::Win32::Foundation::ERROR_SUCCESS;
    use windows::Win32::System::Registry::{
        RegCloseKey, RegNotifyChangeKeyValue, RegOpenKeyExW, HKEY, HKEY_CURRENT_USER,
        HKEY_LOCAL_MACHINE, KEY_NOTIFY, REG_NOTIFY_CHANGE_LAST_SET, REG_NOTIFY_CHANGE_NAME,
    };

    let root = match root {
        AppPathsRoot::CurrentUser => HKEY_CURRENT_USER,
        AppPathsRoot::LocalMachine => HKEY_LOCAL_MACHINE,
    };
    let subkey: Vec<u16> = super::app_scan::APP_PATHS_SUBKEY
        .encode_utf16()
        .chain(std::iter::once(0))
        .collect();
    let parent_subkey: Vec<u16> = super::app_scan::APP_PATHS_SUBKEY
        .rsplit_once('\\')
        .map(|(parent, _)| parent)
        .unwrap_or_default()
        .encode_utf16()
        .chain(std::iter::once(0))
        .collect();

    let mut announce_on_open = false;
    let mut retried_while_present = false;
    loop {
        let mut key = HKEY::default();
        let opened =
            unsafe { RegOpenKeyExW(root, PCWSTR(subkey.as_ptr()), None, KEY_NOTIFY, &mut key) };
        if opened == ERROR_SUCCESS {
            if announce_on_open {
                announce_on_open = false;
                on_change();
            }
            loop {
                let notified = unsafe {
                    RegNotifyChangeKeyValue(
                        key,
                        true,
                        REG_NOTIFY_CHANGE_NAME | REG_NOTIFY_CHANGE_LAST_SET,
                        None,
                        false,
                    )
                };
                if notified != ERROR_SUCCESS {
                    break;
                }
                retried_while_present = false;
                on_change();
            }
            let _ = unsafe { RegCloseKey(key) };
            // The key disappeared or the watch broke: rebuild once so the
            // removed entries are dropped before waiting for the parent.
            on_change();
            if registry_key_exists(root, &subkey) {
                if retried_while_present {
                    // The key exists but cannot be watched: stop and let the
                    // worker fall back to rebuilding per query.
                    return;
                }
                retried_while_present = true;
                continue;
            }
        } else if registry_key_exists(root, &subkey) {
            if retried_while_present {
                return;
            }
            retried_while_present = true;
            continue;
        }
        if !wait_for_registry_parent_change(root, &parent_subkey, &subkey) {
            return;
        }
        announce_on_open = true;
        retried_while_present = false;
    }
}

#[cfg(windows)]
fn registry_key_exists(root: windows::Win32::System::Registry::HKEY, subkey: &[u16]) -> bool {
    use windows::core::PCWSTR;
    use windows::Win32::Foundation::ERROR_SUCCESS;
    use windows::Win32::System::Registry::{RegCloseKey, RegOpenKeyExW, HKEY, KEY_NOTIFY};

    let mut key = HKEY::default();
    let opened =
        unsafe { RegOpenKeyExW(root, PCWSTR(subkey.as_ptr()), None, KEY_NOTIFY, &mut key) };
    if opened == ERROR_SUCCESS {
        let _ = unsafe { RegCloseKey(key) };
        true
    } else {
        false
    }
}

/// Waits for the parent key of App Paths to change (for example, the App Paths
/// subkey being recreated). The notification is armed before the child is
/// checked again, so a subkey recreated while this function is running cannot
/// be missed. Returns false when the parent cannot be watched.
#[cfg(windows)]
fn wait_for_registry_parent_change(
    root: windows::Win32::System::Registry::HKEY,
    parent_subkey: &[u16],
    child_subkey: &[u16],
) -> bool {
    use windows::core::PCWSTR;
    use windows::Win32::Foundation::{CloseHandle, ERROR_SUCCESS};
    use windows::Win32::System::Registry::{
        RegCloseKey, RegNotifyChangeKeyValue, RegOpenKeyExW, HKEY, KEY_NOTIFY,
        REG_NOTIFY_CHANGE_LAST_SET, REG_NOTIFY_CHANGE_NAME,
    };
    use windows::Win32::System::Threading::{CreateEventW, WaitForSingleObject, INFINITE};

    let mut parent = HKEY::default();
    let opened = unsafe {
        RegOpenKeyExW(
            root,
            PCWSTR(parent_subkey.as_ptr()),
            None,
            KEY_NOTIFY,
            &mut parent,
        )
    };
    if opened != ERROR_SUCCESS {
        return false;
    }
    let Ok(event) = (unsafe { CreateEventW(None, false, false, PCWSTR::null()) }) else {
        let _ = unsafe { RegCloseKey(parent) };
        return false;
    };
    let armed = unsafe {
        RegNotifyChangeKeyValue(
            parent,
            false,
            REG_NOTIFY_CHANGE_NAME | REG_NOTIFY_CHANGE_LAST_SET,
            Some(event),
            true,
        )
    };
    if armed != ERROR_SUCCESS {
        let _ = unsafe { RegCloseKey(parent) };
        let _ = unsafe { CloseHandle(event) };
        return false;
    }
    if registry_key_exists(root, child_subkey) {
        let _ = unsafe { RegCloseKey(parent) };
        let _ = unsafe { CloseHandle(event) };
        return true;
    }
    let _ = unsafe { WaitForSingleObject(event, INFINITE) };
    let _ = unsafe { RegCloseKey(parent) };
    let _ = unsafe { CloseHandle(event) };
    true
}

#[cfg(all(test, windows))]
mod tests {
    use super::*;
    use std::time::{Duration, Instant};

    #[test]
    fn directory_watcher_reports_changes_under_the_watched_tree() {
        let directory =
            std::env::temp_dir().join(format!("flux-app-watch-probe-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&directory);
        std::fs::create_dir_all(&directory).unwrap();
        let (sender, receiver) = std::sync::mpsc::channel::<()>();
        let callback: ChangeCallback = Arc::new(move || {
            let _ = sender.send(());
        });
        let watched = directory.clone();
        let _ = std::thread::Builder::new()
            .name(String::from("flux-app-watch-test"))
            .stack_size(WATCHER_STACK_BYTES)
            .spawn(move || watch_directory(watched, callback));

        let probe = directory.join("probe.tmp");
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            assert!(
                Instant::now() < deadline,
                "directory watcher never reported a change"
            );
            let _ = std::fs::write(&probe, Instant::now().elapsed().as_nanos().to_string());
            if receiver.recv_timeout(Duration::from_millis(100)).is_ok() {
                break;
            }
        }
        // Let the last probe write notification drain before removing the file,
        // so the next notification can only come from the deletion.
        std::thread::sleep(Duration::from_millis(150));
        while receiver.try_recv().is_ok() {}
        std::fs::remove_file(&probe).unwrap();
        assert!(
            receiver.recv_timeout(Duration::from_secs(5)).is_ok(),
            "directory watcher missed the deleted shortcut"
        );
        let _ = std::fs::remove_dir_all(&directory);
    }
}
