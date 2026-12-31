use std::collections::HashMap;
use std::fs::OpenOptions;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::{mpsc, Arc, LazyLock, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use flux_core::{matches_search_text, ResultKind, ResultSource, SearchResult};
use windui::prelude::Sender;

const MAX_APPLICATION_RESULTS: usize = 16;
const MAX_CATALOG_ENTRIES: usize = 4096;
const MAX_SCAN_DEPTH: usize = 8;
const APPLICATION_CATALOG_REFRESH_INTERVAL: Duration = Duration::from_secs(60);

#[derive(Clone, Debug)]
pub struct ApplicationResponse {
    pub sequence: u64,
    pub query: String,
    pub results: Vec<SearchResult>,
    pub status: String,
}

#[derive(Clone, Debug)]
struct ApplicationRequest {
    sequence: u64,
    query: String,
    force_refresh: bool,
}

#[derive(Clone, Debug, Default)]
struct ApplicationCatalog {
    entries: Vec<SearchResult>,
}

#[derive(Clone)]
pub struct ApplicationWorker {
    latest: Arc<Mutex<Option<ApplicationRequest>>>,
    wake: mpsc::SyncSender<()>,
}

impl ApplicationWorker {
    pub fn spawn(output: Sender<ApplicationResponse>) -> Self {
        let latest = Arc::new(Mutex::new(None::<ApplicationRequest>));
        let latest_for_worker = Arc::clone(&latest);
        let (wake, receiver) = mpsc::sync_channel::<()>(1);
        thread::Builder::new()
            .name(String::from("flux-applications"))
            .spawn(move || {
                let mut catalog = ApplicationCatalog::load();
                let mut catalog_loaded_at = Instant::now();
                while receiver.recv().is_ok() {
                    let Some(request) = latest_for_worker
                        .lock()
                        .ok()
                        .and_then(|mut slot| slot.take())
                    else {
                        continue;
                    };
                    let now = Instant::now();
                    if application_catalog_should_refresh(
                        request.force_refresh,
                        catalog_loaded_at,
                        now,
                    ) {
                        catalog = ApplicationCatalog::load();
                        catalog_loaded_at = Instant::now();
                    }
                    let results = catalog.search(&request.query);
                    let status =
                        t!("applications.result_count", count = results.len()).into_owned();
                    let _ = output.send(ApplicationResponse {
                        sequence: request.sequence,
                        query: request.query,
                        results,
                        status,
                    });
                }
            })
            .expect("failed to create application catalog worker thread");
        Self { latest, wake }
    }

    pub fn request(&self, sequence: u64, query: String) {
        self.request_with_refresh(sequence, query, false);
    }

    pub fn refresh(&self, sequence: u64, query: String) {
        self.request_with_refresh(sequence, query, true);
    }

    fn request_with_refresh(&self, sequence: u64, query: String, force_refresh: bool) {
        if let Ok(mut latest) = self.latest.lock() {
            *latest = Some(ApplicationRequest {
                sequence,
                query,
                force_refresh,
            });
            let _ = self.wake.try_send(());
        }
    }
}

impl ApplicationCatalog {
    fn load() -> Self {
        let mut candidates = Vec::<SearchResult>::new();

        #[cfg(windows)]
        {
            for root in start_menu_roots() {
                collect_files(&root, 0, &mut candidates);
            }
            collect_app_paths(&mut candidates);
            collect_packaged_apps(&mut candidates);
        }

        let mut entries = merge_catalog_candidates(candidates);
        entries.sort_by_key(|result| result.title.to_ascii_lowercase());
        entries.truncate(MAX_CATALOG_ENTRIES);
        Self { entries }
    }

    fn search(&self, query: &str) -> Vec<SearchResult> {
        let started = Instant::now();
        let normalized = normalize(query);
        if normalized.is_empty() {
            return Vec::new();
        }
        let mut results = self
            .entries
            .iter()
            .filter(|result| application_matches_query(result, &normalized))
            .cloned()
            .collect::<Vec<_>>();
        results.sort_by_key(|result| (result.relevance(query), source_rank(result)));
        results.truncate(MAX_APPLICATION_RESULTS);
        trace_application_probe(query, &results);
        crate::launch::trace_query_profile(
            "catalog-search",
            &format!(
                "{:.1}ms\t{}\t{query}",
                started.elapsed().as_secs_f64() * 1000.0,
                results.len()
            ),
        );
        results
    }
}

fn application_catalog_refresh_due(loaded_at: Instant, now: Instant) -> bool {
    now.saturating_duration_since(loaded_at) >= APPLICATION_CATALOG_REFRESH_INTERVAL
}

fn application_catalog_should_refresh(
    force_refresh: bool,
    loaded_at: Instant,
    now: Instant,
) -> bool {
    force_refresh || application_catalog_refresh_due(loaded_at, now)
}

fn normalize(value: &str) -> String {
    value.trim().to_ascii_lowercase()
}

fn trace_application_probe(query: &str, results: &[SearchResult]) {
    let Some(path) = std::env::var_os("FLUX_COMPACT_APP_PROBE_FILE") else {
        return;
    };
    let Ok(mut file) = OpenOptions::new().create(true).append(true).open(path) else {
        return;
    };
    let query = query.replace(['\t', '\r', '\n'], " ");
    let _ = writeln!(file, "snapshot\tquery={query}\tcount={}", results.len());
    for result in results {
        let id = result.id.replace(['\t', '\r', '\n'], " ");
        let title = result.title.replace(['\t', '\r', '\n'], " ");
        let target = result
            .target
            .as_deref()
            .unwrap_or_default()
            .replace(['\t', '\r', '\n'], " ");
        let _ = writeln!(
            file,
            "query={query}\ttitle={title}\tid={id}\ttarget={target}"
        );
    }
}

fn application_matches_query(result: &SearchResult, normalized_query: &str) -> bool {
    if matches_search_text(&result.title, normalized_query) {
        return true;
    }
    let Some(identity) = result
        .id
        .strip_prefix("application:target:")
        .or_else(|| result.id.strip_prefix("application:identity:"))
    else {
        return false;
    };
    let executable = identity
        .split_once('|')
        .map_or(identity, |(target, _)| target)
        .rsplit('\\')
        .next()
        .unwrap_or_default();
    matches_search_text(executable, normalized_query)
}

/// Returns the canonical identity for an application result.
///
/// Flow Launcher groups Win32 entries by the resolved executable target and
/// shortcut arguments rather than by the `.lnk` source path. Flux keeps the
/// source path in `target` for launch behavior, but uses this resolved identity
/// to merge App Paths, Start Menu, Desktop, and Everything application hits.
pub(crate) fn canonical_application_key(result: &SearchResult) -> Option<String> {
    canonical_application_keys(result).into_iter().next()
}

pub(crate) fn canonical_application_keys(result: &SearchResult) -> Vec<String> {
    if !is_mergeable_application_result(result) {
        return Vec::new();
    }
    let mut keys = Vec::new();
    if let Some(identity) = result
        .id
        .strip_prefix("application:identity:")
        .filter(|identity| !identity.is_empty())
    {
        push_unique_identity(&mut keys, identity.to_owned());
    }
    if let Some(target) = result.target.as_deref() {
        if let Some(user_model_id) = packaged_app_user_model_id_from_target(target) {
            let arguments = result
                .id
                .strip_prefix("application:identity:")
                .and_then(|identity| {
                    identity
                        .split_once("|args:")
                        .map(|(_, arguments)| arguments)
                });
            if let Some(identity) = canonical_apps_folder_identity(user_model_id, arguments) {
                push_unique_identity(&mut keys, identity);
            }
        } else if let Some(identity) = canonical_target_key_cached(target) {
            push_unique_identity(&mut keys, identity);
        }
    }
    if keys.is_empty() {
        if let Some(identity) = result
            .id
            .strip_prefix("application:target:")
            .filter(|identity| !identity.is_empty())
        {
            push_unique_identity(&mut keys, identity.to_owned());
        }
    }
    keys
}

fn push_unique_identity(keys: &mut Vec<String>, identity: String) {
    if !identity.is_empty() && !keys.contains(&identity) {
        keys.push(identity);
    }
}

fn is_mergeable_application_result(result: &SearchResult) -> bool {
    if result.kind == ResultKind::Application {
        return true;
    }
    result.source == ResultSource::BuiltIn
        && result.id.starts_with("system:")
        && result
            .target
            .as_deref()
            .is_some_and(|target| is_bare_executable_target(target) || is_executable_target(target))
}

pub(crate) fn canonical_application_id(target: &str) -> Option<String> {
    canonical_target_key_cached(target).map(|identity| format!("application:target:{identity}"))
}

/// `canonical_target_key` 的进程级缓存（按原始目标串，含全部结果形态）。
///
/// `.lnk` 的 shell 解析与 `fs::canonicalize` 单次可达数百毫秒且会话内结果基本不变。
/// 此前 UI 线程在响应处理器里对结果集逐条重新解析（实测单帧阻塞 3 秒以上），且每次
/// 按键重复。缓存把解析成本留在首次出现的线程——应用目录加载与 Everything worker
/// 都在后台线程调用本函数，UI 线程的合并路径因此退化为内存查找。
static CANONICAL_TARGET_CACHE: LazyLock<Mutex<HashMap<String, Option<String>>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));
const MAX_CANONICAL_TARGET_CACHE_ENTRIES: usize = 4096;

pub(crate) fn canonical_target_key_cached(target: &str) -> Option<String> {
    if target.trim().is_empty() {
        return None;
    }
    let mut cache = CANONICAL_TARGET_CACHE
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    if let Some(hit) = cache.get(target) {
        return hit.clone();
    }
    let computed = canonical_target_key(target);
    if cache.len() >= MAX_CANONICAL_TARGET_CACHE_ENTRIES {
        // 容量上限自愈：一次性清空（条目后续按需重建，正确性不受影响）。
        cache.clear();
    }
    cache.insert(target.to_owned(), computed.clone());
    computed
}

pub(crate) fn canonical_target_key(target: &str) -> Option<String> {
    let target = target.trim();
    if target.is_empty() {
        return None;
    }
    if let Some(identity) = canonical_apps_folder_uri_identity(target) {
        return Some(identity);
    }
    if is_internet_shortcut_path(target) {
        if let Some(url) = resolve_internet_shortcut_target(target) {
            return canonical_target_key(&url);
        }
    }
    if is_shortcut_path(target) {
        if let Some((resolved, arguments)) = resolve_shell_link_target(target) {
            let mut resolved = expand_percent_variables(&resolved).unwrap_or(resolved);
            if is_internet_shortcut_path(&resolved) {
                resolved = resolve_internet_shortcut_target(&resolved).unwrap_or(resolved);
            }
            let key = canonical_apps_folder_uri_identity(&resolved)
                .unwrap_or_else(|| normalize_windows_path(&resolved));
            let arguments = normalize(&arguments);
            return Some(if arguments.is_empty() {
                if is_chrome_proxy_target(&resolved) {
                    format!("{key}|shortcut:{}", normalize_windows_path(target))
                } else {
                    key
                }
            } else {
                format!("{key}|args:{arguments}")
            });
        }
    }
    if let Some(resolved) = resolve_bare_executable_path(target) {
        return Some(normalize_windows_path(&resolved));
    }
    Some(normalize_windows_path(target))
}

pub(crate) fn resolve_bare_executable_path(value: &str) -> Option<String> {
    let value = value.trim().trim_matches('"');
    if !is_bare_executable_target(value) {
        return None;
    }

    #[cfg(windows)]
    {
        use windows::core::PCWSTR;
        use windows::Win32::Storage::FileSystem::SearchPathW;

        let filename = value
            .encode_utf16()
            .chain(std::iter::once(0))
            .collect::<Vec<_>>();
        let mut buffer = vec![0_u16; 32_768];
        let length = unsafe {
            SearchPathW(
                PCWSTR::null(),
                PCWSTR(filename.as_ptr()),
                PCWSTR::null(),
                Some(&mut buffer),
                None,
            )
        };
        if length == 0 || length as usize >= buffer.len() {
            return None;
        }
        String::from_utf16(&buffer[..length as usize]).ok()
    }

    #[cfg(not(windows))]
    {
        None
    }
}

fn is_bare_executable_target(value: &str) -> bool {
    let value = value.trim().trim_matches('"');
    !value.is_empty()
        && !value.contains(['\\', '/'])
        && matches!(
            Path::new(value)
                .extension()
                .and_then(|extension| extension.to_str())
                .map(|extension| extension.to_ascii_lowercase())
                .as_deref(),
            Some("exe") | Some("com") | Some("bat") | Some("cmd")
        )
}

fn merge_catalog_candidates(results: Vec<SearchResult>) -> Vec<SearchResult> {
    let results = suppress_shadowed_windows_apps_executables(results);
    let mut positions = HashMap::<String, usize>::new();
    let mut merged = Vec::with_capacity(results.len());
    for result in results {
        let identities = canonical_application_keys(&result);
        let Some(existing_index) = identities
            .iter()
            .find_map(|identity| positions.get(identity).copied())
        else {
            merged.push(result);
            let index = merged.len() - 1;
            for identity in identities {
                positions.insert(identity, index);
            }
            continue;
        };
        if source_rank(&result) < source_rank(&merged[existing_index]) {
            merged[existing_index] = result;
        }
        for identity in identities {
            positions.entry(identity).or_insert(existing_index);
        }
    }
    merged
}

fn source_rank(result: &SearchResult) -> u8 {
    let target = result.target.as_deref().unwrap_or_default();
    if let Some(user_model_id) = packaged_app_user_model_id_from_target(target) {
        // 包 AUMID 是稳定启动标识。部分 shell 项的 AppsFolder 解析名不含 `!`；
        // 仍让这些可激活项优先于普通快捷方式，并在同名项竞争时优先选择包 AUMID。
        if user_model_id.contains('!') {
            0
        } else {
            1
        }
    } else if windows_apps_package_family_for_target(target).is_some() {
        4
    } else if result.subtitle.to_ascii_lowercase().contains("start menu") {
        2
    } else {
        3
    }
}

pub(crate) fn suppress_shadowed_windows_apps_executables(
    results: Vec<SearchResult>,
) -> Vec<SearchResult> {
    let apps_folder_identities = results
        .iter()
        .filter_map(|result| {
            let target = result.target.as_deref()?;
            let user_model_id = packaged_app_user_model_id_from_target(target)?;
            let package_family = user_model_id.split_once('!')?.0.trim();
            (!package_family.is_empty()).then(|| {
                (
                    normalize(package_family),
                    normalize_application_title(&result.title),
                )
            })
        })
        .collect::<std::collections::HashSet<_>>();

    if apps_folder_identities.is_empty() {
        return results;
    }

    results
        .into_iter()
        .filter(|result| {
            if result.kind != ResultKind::Application
                || packaged_app_user_model_id_from_target(
                    result.target.as_deref().unwrap_or_default(),
                )
                .is_some()
            {
                return true;
            }
            let Some(package_family) = windows_apps_package_family_for_target(
                result.target.as_deref().unwrap_or_default(),
            ) else {
                return true;
            };
            !apps_folder_identities.contains(&(
                normalize(&package_family),
                normalize_application_title(&result.title),
            ))
        })
        .collect()
}

fn normalize_application_title(title: &str) -> String {
    let title = title.trim().to_ascii_lowercase();
    title.strip_suffix(".exe").unwrap_or(&title).to_owned()
}

fn packaged_app_user_model_id_from_target(target: &str) -> Option<&str> {
    const PREFIX: &str = "shell:AppsFolder\\";
    let (prefix, user_model_id) = target.split_at_checked(PREFIX.len())?;
    (prefix.eq_ignore_ascii_case(PREFIX) && !user_model_id.trim().is_empty())
        .then_some(user_model_id)
}

fn canonical_apps_folder_uri_identity(target: &str) -> Option<String> {
    let user_model_id = packaged_app_user_model_id_from_target(target)?;
    has_uri_scheme(user_model_id).then(|| normalize_windows_path(user_model_id))
}

pub(crate) fn windows_apps_package_family_for_target(target: &str) -> Option<String> {
    let canonical_target = canonical_target_key_cached(target)?;
    windows_apps_package_family_from_path(&canonical_target)
}

pub(crate) fn windows_apps_package_family_from_path(target: &str) -> Option<String> {
    let path = target.trim().trim_matches('"').replace('/', "\\");
    let path = path.split('|').next().unwrap_or_default();
    let segments = path
        .split(['\\', '/'])
        .filter(|segment| !segment.is_empty())
        .collect::<Vec<_>>();
    let windows_apps_index = segments
        .iter()
        .position(|segment| segment.eq_ignore_ascii_case("WindowsApps"))?;
    let package_full_name = *segments.get(windows_apps_index + 1)?;
    let executable = segments.last()?;
    if !Path::new(executable)
        .extension()
        .and_then(|extension| extension.to_str())
        .is_some_and(|extension| extension.eq_ignore_ascii_case("exe"))
    {
        return None;
    }

    package_family_from_full_name(package_full_name)
}

fn package_family_from_full_name(package_full_name: &str) -> Option<String> {
    let parts = package_full_name.split('_').collect::<Vec<_>>();
    if parts.len() < 5 {
        return None;
    }
    let publisher_id = parts.last()?.trim();
    let architecture = parts.get(parts.len() - 3)?;
    let version = parts.get(parts.len() - 4)?;
    let package_name = parts[..parts.len() - 4].join("_");
    if package_name.is_empty()
        || publisher_id.is_empty()
        || !matches!(
            architecture.to_ascii_lowercase().as_str(),
            "x86" | "x64" | "arm" | "arm64" | "neutral"
        )
        || version.split('.').any(|part| {
            part.is_empty() || !part.chars().all(|character| character.is_ascii_digit())
        })
    {
        return None;
    }
    Some(format!("{package_name}_{publisher_id}"))
}

fn is_chrome_proxy_target(value: &str) -> bool {
    normalize_windows_path(value)
        .rsplit('\\')
        .next()
        .is_some_and(|name| name == "chrome_proxy.exe")
}

fn is_shortcut_path(value: &str) -> bool {
    Path::new(value)
        .extension()
        .and_then(|extension| extension.to_str())
        .is_some_and(|extension| extension.eq_ignore_ascii_case("lnk"))
}

fn is_internet_shortcut_path(value: &str) -> bool {
    Path::new(value)
        .extension()
        .and_then(|extension| extension.to_str())
        .is_some_and(|extension| extension.eq_ignore_ascii_case("url"))
}

fn resolve_internet_shortcut_target(path: &str) -> Option<String> {
    let contents = std::fs::read_to_string(path).ok()?;
    parse_internet_shortcut_url(&contents).map(str::to_owned)
}

fn parse_internet_shortcut_url(contents: &str) -> Option<&str> {
    let mut in_internet_shortcut = false;
    for line in contents.lines() {
        let line = line.trim().trim_start_matches('\u{feff}');
        if line.starts_with('[') && line.ends_with(']') {
            in_internet_shortcut = line.eq_ignore_ascii_case("[InternetShortcut]");
            continue;
        }
        if !in_internet_shortcut {
            continue;
        }
        let Some((key, value)) = line.split_once('=') else {
            continue;
        };
        if key.trim().eq_ignore_ascii_case("URL") {
            let value = value.trim().trim_matches('"');
            return (!value.is_empty()).then_some(value);
        }
    }
    None
}

fn has_uri_scheme(value: &str) -> bool {
    let Some((scheme, _)) = value.split_once(':') else {
        return false;
    };
    let mut characters = scheme.chars();
    characters
        .next()
        .is_some_and(|first| first.is_ascii_alphabetic())
        && characters.all(|character| {
            character.is_ascii_alphanumeric() || matches!(character, '+' | '-' | '.')
        })
}

fn normalize_windows_path(value: &str) -> String {
    let trimmed = value.trim().trim_matches('"');
    let normalized = trimmed.replace('/', "\\");
    let normalized = normalized.trim_end_matches('\\').to_owned();
    #[cfg(windows)]
    let normalized = std::fs::canonicalize(&normalized)
        .map(|path| path.to_string_lossy().replace('/', "\\"))
        .unwrap_or(normalized);
    normalize(&normalized)
}

#[cfg(windows)]
fn resolve_shell_link_target(path: &str) -> Option<(String, String)> {
    use windows::core::{Interface, GUID, PCWSTR};
    use windows::Win32::Foundation::HWND;
    use windows::Win32::Storage::EnhancedStorage::{
        PKEY_AppUserModel_ID, PKEY_Link_TargetParsingPath,
    };
    use windows::Win32::System::Com::{
        CoCreateInstance, CoInitializeEx, CoTaskMemFree, CoUninitialize, IPersistFile,
        CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED, STGM_READ,
    };
    use windows::Win32::UI::Shell::{
        IShellLinkW, SHGetNameFromIDList, SIGDN_DESKTOPABSOLUTEPARSING, SLGP_RAWPATH,
    };

    const CLSID_SHELL_LINK: GUID = GUID::from_u128(0x0002_1401_0000_0000_c000_0000_0000_0046);
    let initialized = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED).is_ok() };
    let result = (|| unsafe {
        let link: IShellLinkW =
            CoCreateInstance(&CLSID_SHELL_LINK, None, CLSCTX_INPROC_SERVER).ok()?;
        let persist: IPersistFile = link.cast().ok()?;
        let wide_path = path
            .encode_utf16()
            .chain(std::iter::once(0))
            .collect::<Vec<_>>();
        persist.Load(PCWSTR(wide_path.as_ptr()), STGM_READ).ok()?;
        let _ = link.Resolve(HWND::default(), 0x0001);
        let mut target = [0_u16; 32_768];
        let _ = link.GetPath(&mut target, std::ptr::null_mut(), SLGP_RAWPATH.0 as u32);
        let mut arguments = [0_u16; 32_768];
        let _ = link.GetArguments(&mut arguments);
        let target_end = target
            .iter()
            .position(|value| *value == 0)
            .unwrap_or(target.len());
        let arguments_end = arguments
            .iter()
            .position(|value| *value == 0)
            .unwrap_or(arguments.len());
        let mut resolved = String::from_utf16_lossy(&target[..target_end]);
        if resolved.trim().is_empty() {
            let parsing_name = link.GetIDList().ok().and_then(|item_id_list| {
                let parsing_name = SHGetNameFromIDList(item_id_list, SIGDN_DESKTOPABSOLUTEPARSING)
                    .ok()
                    .and_then(copy_shell_string);
                CoTaskMemFree(Some(item_id_list.cast_const().cast()));
                parsing_name
            });
            let parsing_name = parsing_name
                .or_else(|| property_store_string(&link, &PKEY_Link_TargetParsingPath))
                .or_else(|| property_store_string(&link, &PKEY_AppUserModel_ID))
                .filter(|name| !name.trim().is_empty())?;
            resolved = apps_folder_identity_target(&parsing_name)?;
        }
        let mut arguments = String::from_utf16_lossy(&arguments[..arguments_end]);
        if arguments.trim().is_empty() {
            arguments = property_store_arguments(&link).unwrap_or_default();
        }
        (!resolved.trim().is_empty()).then_some((resolved, arguments))
    })();
    if initialized {
        unsafe { CoUninitialize() };
    }
    result
}

#[cfg(windows)]
unsafe fn property_store_arguments(
    link: &windows::Win32::UI::Shell::IShellLinkW,
) -> Option<String> {
    use windows::Win32::Storage::EnhancedStorage::PKEY_Link_Arguments;
    unsafe { property_store_string(link, &PKEY_Link_Arguments) }
}

#[cfg(windows)]
unsafe fn property_store_string(
    link: &windows::Win32::UI::Shell::IShellLinkW,
    key: &windows::Win32::Foundation::PROPERTYKEY,
) -> Option<String> {
    use windows::core::Interface;
    use windows::Win32::System::Com::StructuredStorage::PropVariantClear;
    use windows::Win32::System::Com::StructuredStorage::PROPVARIANT;
    use windows::Win32::System::Variant::VT_LPWSTR;
    use windows::Win32::UI::Shell::PropertiesSystem::IPropertyStore;

    let store: IPropertyStore = link.cast().ok()?;
    let mut value: PROPVARIANT = unsafe { store.GetValue(key).ok()? };
    let result = (|| {
        let header = unsafe { &value.Anonymous.Anonymous };
        if header.vt != VT_LPWSTR {
            return None;
        }
        let pointer = unsafe { header.Anonymous.pwszVal };
        if pointer.is_null() {
            return None;
        }
        unsafe { pointer.to_string().ok() }
    })();
    let _ = unsafe { PropVariantClear(&mut value) };
    result
}

#[cfg(not(windows))]
fn resolve_shell_link_target(_path: &str) -> Option<(String, String)> {
    None
}

fn extract_executable_target(value: &str) -> Option<String> {
    let value = value.trim();
    if value.is_empty() {
        return None;
    }
    if let Some(rest) = value.strip_prefix('"') {
        return rest
            .find('"')
            .map(|end| rest[..end].trim().to_owned())
            .filter(|target| !target.is_empty());
    }
    let lower = value.to_ascii_lowercase();
    [".exe", ".com", ".bat", ".cmd"]
        .iter()
        .filter_map(|extension| lower.find(extension).map(|end| end + extension.len()))
        .min()
        .map(|end| value[..end].trim().to_owned())
        .filter(|target| !target.is_empty())
}

fn expand_percent_variables(value: &str) -> Option<String> {
    let mut output = String::with_capacity(value.len());
    let mut rest = value;
    while let Some(start) = rest.find('%') {
        output.push_str(&rest[..start]);
        let variable = &rest[start + 1..];
        let end = variable.find('%')?;
        let name = &variable[..end];
        let replacement = std::env::var_os(name)?.to_string_lossy().into_owned();
        output.push_str(&replacement);
        rest = &variable[end + 1..];
    }
    output.push_str(rest);
    Some(output)
}

fn is_executable_target(target: &str) -> bool {
    let path = Path::new(target);
    path.is_file()
        && matches!(
            path.extension()
                .and_then(|extension| extension.to_str())
                .map(|extension| extension.to_ascii_lowercase())
                .as_deref(),
            Some("exe") | Some("com") | Some("bat") | Some("cmd")
        )
}

#[cfg(windows)]
fn start_menu_roots() -> Vec<PathBuf> {
    let mut roots = Vec::with_capacity(2);
    if let Some(app_data) = std::env::var_os("APPDATA") {
        roots.push(
            PathBuf::from(app_data)
                .join("Microsoft")
                .join("Windows")
                .join("Start Menu"),
        );
    }
    if let Some(program_data) = std::env::var_os("PROGRAMDATA") {
        roots.push(
            PathBuf::from(program_data)
                .join("Microsoft")
                .join("Windows")
                .join("Start Menu"),
        );
    }
    roots
}

#[cfg(windows)]
fn collect_files(root: &Path, depth: usize, candidates: &mut Vec<SearchResult>) {
    if depth > MAX_SCAN_DEPTH || candidates.len() >= MAX_CATALOG_ENTRIES {
        return;
    }
    let Ok(entries) = std::fs::read_dir(root) else {
        return;
    };
    for entry in entries.flatten() {
        if candidates.len() >= MAX_CATALOG_ENTRIES {
            return;
        }
        let path = entry.path();
        let Ok(file_type) = entry.file_type() else {
            continue;
        };
        if file_type.is_dir() {
            collect_files(&path, depth + 1, candidates);
            continue;
        }
        if !file_type.is_file() || !is_application_file(&path) {
            continue;
        }
        let Some(result) = application_result(path, "Start Menu") else {
            continue;
        };
        candidates.push(result);
    }
}

#[cfg(windows)]
fn is_application_file(path: &Path) -> bool {
    matches!(
        path.extension()
            .and_then(|extension| extension.to_str())
            .map(|extension| extension.to_ascii_lowercase())
            .as_deref(),
        Some("lnk") | Some("url") | Some("exe") | Some("com") | Some("bat") | Some("cmd")
    )
}

#[cfg(windows)]
fn application_result(path: PathBuf, source: &str) -> Option<SearchResult> {
    let title = path.file_stem()?.to_string_lossy().trim().to_owned();
    if title.is_empty() {
        return None;
    }
    let target = path.to_string_lossy().into_owned();
    let id = canonical_application_id(&target)
        .unwrap_or_else(|| format!("application:source:{}", normalize(&target)));
    Some(SearchResult {
        id,
        title,
        subtitle: format!("Application • {source}"),
        kind: ResultKind::Application,
        source: ResultSource::ApplicationCatalog,
        target: Some(target),
    })
}

#[cfg(test)]
fn packaged_application_result(title: &str, user_model_id: &str) -> Option<SearchResult> {
    packaged_application_result_with_identity(title, user_model_id, None, None)
}

fn packaged_application_result_with_identity(
    title: &str,
    user_model_id: &str,
    canonical_target: Option<&str>,
    arguments: Option<&str>,
) -> Option<SearchResult> {
    let title = title.trim();
    let user_model_id = user_model_id.trim();
    if title.is_empty() || !is_apps_folder_user_model_id(user_model_id) {
        return None;
    }
    let target = format!("shell:AppsFolder\\{user_model_id}");
    let id = canonical_target
        .and_then(|identity| canonical_apps_folder_identity(identity, arguments))
        .map(|identity| format!("application:identity:{identity}"))
        .or_else(|| canonical_application_id(&target))
        .unwrap_or_else(|| format!("application:app-model-id:{}", normalize(user_model_id)));
    Some(SearchResult {
        id,
        title: title.to_owned(),
        subtitle: String::from("Application • Start Menu"),
        kind: ResultKind::Application,
        source: ResultSource::ApplicationCatalog,
        target: Some(target),
    })
}

fn canonical_apps_folder_identity(identity: &str, arguments: Option<&str>) -> Option<String> {
    let identity = identity.trim();
    let target = if has_uri_scheme(identity) {
        identity.to_owned()
    } else {
        apps_folder_identity_target(identity)?
    };
    let identity = canonical_target_key_cached(&target)?;
    let arguments = arguments
        .map(str::trim)
        .filter(|arguments| !arguments.is_empty());
    Some(match arguments {
        Some(arguments) => format!("{identity}|args:{}", normalize(arguments)),
        None => identity,
    })
}

fn apps_folder_identity_target(identity: &str) -> Option<String> {
    let identity = identity.trim();
    if identity.is_empty() {
        return None;
    }
    if is_absolute_windows_path(identity)
        || identity
            .get(.."shell:AppsFolder\\".len())
            .is_some_and(|prefix| prefix.eq_ignore_ascii_case("shell:AppsFolder\\"))
    {
        return Some(identity.to_owned());
    }
    Some(format!("shell:AppsFolder\\{identity}"))
}

fn is_apps_folder_user_model_id(user_model_id: &str) -> bool {
    let value = user_model_id.trim();
    !value.is_empty() && !is_absolute_windows_path(value)
}

fn is_absolute_windows_path(value: &str) -> bool {
    if value.starts_with(['\\', '/']) {
        return true;
    }
    let bytes = value.as_bytes();
    bytes.len() >= 3
        && bytes[0].is_ascii_alphabetic()
        && bytes[1] == b':'
        && matches!(bytes[2], b'\\' | b'/')
}

#[cfg(windows)]
fn collect_packaged_apps(candidates: &mut Vec<SearchResult>) {
    use windows::core::{w, Interface};
    use windows::Win32::Storage::EnhancedStorage::{
        PKEY_AppUserModel_ID, PKEY_Link_Arguments, PKEY_Link_TargetParsingPath,
    };
    use windows::Win32::System::Com::{
        CoInitializeEx, CoUninitialize, IBindCtx, COINIT_APARTMENTTHREADED,
    };
    use windows::Win32::UI::Shell::{
        BHID_EnumItems, IEnumShellItems, IShellItem, IShellItem2, SHCreateItemFromParsingName,
        SIGDN_NORMALDISPLAY,
    };

    if unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) }.is_err() {
        return;
    }
    let results = (|| unsafe {
        let apps_folder: IShellItem =
            SHCreateItemFromParsingName(w!("shell:AppsFolder"), None::<&IBindCtx>).ok()?;
        let items: IEnumShellItems = apps_folder
            .BindToHandler(None::<&IBindCtx>, &BHID_EnumItems)
            .ok()?;
        let mut results = Vec::new();
        loop {
            if candidates.len() + results.len() >= MAX_CATALOG_ENTRIES {
                break;
            }
            let mut next = [None];
            let mut fetched = 0;
            if items.Next(&mut next, Some(&mut fetched)).is_err() || fetched == 0 {
                break;
            }
            let Some(item) = next[0].take() else {
                continue;
            };
            let Ok(display_name) = item.GetDisplayName(SIGDN_NORMALDISPLAY) else {
                continue;
            };
            let Some(title) = copy_shell_string(display_name) else {
                continue;
            };
            let Ok(item) = item.cast::<IShellItem2>() else {
                continue;
            };
            let Ok(user_model_id) = item.GetString(&PKEY_AppUserModel_ID) else {
                continue;
            };
            let Some(user_model_id) = copy_shell_string(user_model_id) else {
                continue;
            };
            let canonical_target = item
                .GetString(&PKEY_Link_TargetParsingPath)
                .ok()
                .and_then(copy_shell_string);
            let arguments = item
                .GetString(&PKEY_Link_Arguments)
                .ok()
                .and_then(copy_shell_string);
            if let Some(result) = packaged_application_result_with_identity(
                &title,
                &user_model_id,
                canonical_target.as_deref(),
                arguments.as_deref(),
            ) {
                results.push(result);
            }
        }
        Some(results)
    })();
    unsafe { CoUninitialize() };
    if let Some(results) = results {
        candidates.extend(results);
    }
}

#[cfg(windows)]
fn copy_shell_string(value: windows::core::PWSTR) -> Option<String> {
    let result = unsafe { value.to_string().ok() };
    unsafe {
        windows::Win32::System::Com::CoTaskMemFree(Some(value.0.cast_const().cast()));
    }
    result
}

#[cfg(windows)]
fn collect_app_paths(candidates: &mut Vec<SearchResult>) {
    use windows::core::{w, PCWSTR, PWSTR};
    use windows::Win32::Foundation::{ERROR_NO_MORE_ITEMS, ERROR_SUCCESS};
    use windows::Win32::System::Registry::{
        RegCloseKey, RegEnumKeyExW, RegOpenKeyExW, RegQueryValueExW, HKEY, HKEY_CURRENT_USER,
        HKEY_LOCAL_MACHINE, KEY_READ, REG_EXPAND_SZ, REG_SZ,
    };

    unsafe fn collect_root(root: HKEY, subkey: PCWSTR, candidates: &mut Vec<SearchResult>) {
        let mut app_paths = HKEY::default();
        if RegOpenKeyExW(root, subkey, None, KEY_READ, &mut app_paths) != ERROR_SUCCESS {
            return;
        }

        let mut index = 0_u32;
        loop {
            let mut name = [0_u16; 260];
            let mut name_len = (name.len() - 1) as u32;
            let result = RegEnumKeyExW(
                app_paths,
                index,
                Some(PWSTR(name.as_mut_ptr())),
                &mut name_len,
                None,
                None,
                None,
                None,
            );
            if result == ERROR_NO_MORE_ITEMS {
                break;
            }
            if result != ERROR_SUCCESS {
                index = index.saturating_add(1);
                continue;
            }
            let key_name = String::from_utf16_lossy(&name[..name_len as usize]);
            if candidates.len() >= MAX_CATALOG_ENTRIES {
                break;
            }
            if let Some((title, target)) = read_app_path(app_paths, &key_name) {
                candidates.push(SearchResult {
                    id: canonical_application_id(&target)
                        .unwrap_or_else(|| format!("application:source:{}", normalize(&target))),
                    title,
                    subtitle: String::from("Application • App Paths"),
                    kind: ResultKind::Application,
                    source: ResultSource::ApplicationCatalog,
                    target: Some(target),
                });
            }
            index = index.saturating_add(1);
        }
        let _ = RegCloseKey(app_paths);
    }

    unsafe fn read_app_path(app_paths: HKEY, key_name: &str) -> Option<(String, String)> {
        use windows::Win32::Foundation::ERROR_SUCCESS;
        use windows::Win32::System::Registry::{RegCloseKey, RegOpenKeyExW};
        let key_name_w: Vec<u16> = key_name.encode_utf16().chain(std::iter::once(0)).collect();
        let mut key = HKEY::default();
        if RegOpenKeyExW(
            app_paths,
            PCWSTR(key_name_w.as_ptr()),
            None,
            KEY_READ,
            &mut key,
        ) != ERROR_SUCCESS
        {
            return None;
        }

        let mut kind = REG_SZ;
        let mut bytes = vec![0_u8; 32 * 1024];
        let mut byte_len = bytes.len() as u32;
        let result = RegQueryValueExW(
            key,
            PCWSTR::null(),
            None,
            Some(&mut kind),
            Some(bytes.as_mut_ptr()),
            Some(&mut byte_len),
        );
        let _ = RegCloseKey(key);
        if result != ERROR_SUCCESS || (kind != REG_SZ && kind != REG_EXPAND_SZ) || byte_len < 2 {
            return None;
        }
        let words = std::slice::from_raw_parts(bytes.as_ptr() as *const u16, byte_len as usize / 2);
        let value = String::from_utf16_lossy(words)
            .trim_end_matches('\0')
            .trim()
            .to_owned();
        let target = extract_executable_target(&value)?;
        let target = expand_percent_variables(&target)?;
        if !is_executable_target(&target) {
            return None;
        }
        let title = Path::new(key_name)
            .file_stem()
            .and_then(|stem| stem.to_str())
            .unwrap_or(key_name)
            .to_owned();
        Some((title, target))
    }

    unsafe {
        collect_root(
            HKEY_CURRENT_USER,
            w!("Software\\Microsoft\\Windows\\CurrentVersion\\App Paths"),
            candidates,
        );
        collect_root(
            HKEY_LOCAL_MACHINE,
            w!("Software\\Microsoft\\Windows\\CurrentVersion\\App Paths"),
            candidates,
        );
    }
}

#[cfg(not(windows))]
fn start_menu_roots() -> Vec<PathBuf> {
    Vec::new()
}

#[cfg(not(windows))]
fn collect_files(_root: &Path, _depth: usize, _candidates: &mut Vec<SearchResult>) {}

#[cfg(not(windows))]
fn collect_app_paths(_candidates: &mut Vec<SearchResult>) {}

#[cfg(test)]
mod tests {
    use std::time::{Duration, Instant};

    use super::{
        application_catalog_refresh_due, application_catalog_should_refresh,
        application_matches_query, canonical_application_id, canonical_application_key,
        canonical_apps_folder_identity, canonical_target_key, canonical_target_key_cached,
        expand_percent_variables, extract_executable_target, is_executable_target,
        merge_catalog_candidates, packaged_application_result,
        packaged_application_result_with_identity, parse_internet_shortcut_url,
        suppress_shadowed_windows_apps_executables, windows_apps_package_family_for_target,
        ApplicationCatalog,
    };
    use flux_core::{ResultKind, ResultSource, SearchResult};

    #[test]
    fn canonical_application_identity_normalizes_windows_target_paths() {
        let first = canonical_application_id(r"C:\Program Files\Google\Chrome\chrome.exe");
        let second = canonical_target_key(r"c:/Program Files/Google/Chrome/chrome.exe");
        assert_eq!(
            first.as_deref(),
            Some("application:target:c:\\program files\\google\\chrome\\chrome.exe")
        );
        assert_eq!(
            second.as_deref(),
            Some("c:\\program files\\google\\chrome\\chrome.exe")
        );
    }

    #[test]
    fn packaged_application_result_uses_aumid_activation_target() {
        let result = packaged_application_result(
            " TranslucentTB ",
            "28017CharlesMilette.TranslucentTB_v826wp6bftszj!TranslucentTB",
        )
        .unwrap();

        assert_eq!(result.title, "TranslucentTB");
        assert_eq!(
            result.target.as_deref(),
            Some("shell:AppsFolder\\28017CharlesMilette.TranslucentTB_v826wp6bftszj!TranslucentTB")
        );
        assert_eq!(result.kind, ResultKind::Application);
        assert_eq!(result.source, ResultSource::ApplicationCatalog);
    }

    #[test]
    fn packaged_application_result_rejects_empty_aumid() {
        assert!(packaged_application_result("TranslucentTB", "").is_none());
    }

    #[test]
    fn apps_folder_result_accepts_nonempty_aumid_without_exclamation_mark() {
        let result = packaged_application_result("TranslucentTB", "legacy-app-id").unwrap();
        assert_eq!(
            result.target.as_deref(),
            Some("shell:AppsFolder\\legacy-app-id")
        );
    }

    #[test]
    fn apps_folder_result_accepts_relative_shell_parsing_name_without_exclamation_mark() {
        let result = packaged_application_result(
            "Notepad++",
            r"{6D809377-6AF0-444B-8957-A3773F02200E}\Notepad++\notepad++.exe",
        )
        .unwrap();

        assert_eq!(
            result.target.as_deref(),
            Some(
                r"shell:AppsFolder\{6D809377-6AF0-444B-8957-A3773F02200E}\Notepad++\notepad++.exe"
            )
        );
    }

    #[test]
    fn apps_folder_result_uses_resolved_file_path_as_merge_identity() {
        let app = packaged_application_result_with_identity(
            "Notepad++",
            r"{6D809377-6AF0-444B-8957-A3773F02200E}\Notepad++\notepad++.exe",
            Some(r"C:\Program Files\Notepad++\notepad++.exe"),
            None,
        )
        .unwrap();
        let shortcut = SearchResult {
            id: canonical_application_id(r"C:\Program Files\Notepad++\notepad++.exe").unwrap(),
            title: String::from("Notepad++"),
            subtitle: String::from("Application • Start Menu"),
            kind: ResultKind::Application,
            source: ResultSource::ApplicationCatalog,
            target: Some(String::from(r"C:\Program Files\Notepad++\notepad++.exe")),
        };
        let other_install = SearchResult {
            id: canonical_application_id(r"D:\Program Files (x86)\Notepad++\notepad++.exe")
                .unwrap(),
            title: String::from("Notepad++"),
            subtitle: String::from("Application • Start Menu"),
            kind: ResultKind::Application,
            source: ResultSource::ApplicationCatalog,
            target: Some(String::from(
                r"D:\Program Files (x86)\Notepad++\notepad++.exe",
            )),
        };

        let merged = merge_catalog_candidates(vec![shortcut, other_install, app]);

        assert_eq!(merged.len(), 2);
        assert!(merged[0]
            .target
            .as_deref()
            .is_some_and(|target| target.starts_with("shell:AppsFolder\\")));
        assert_eq!(
            merged[1].target.as_deref(),
            Some(r"D:\Program Files (x86)\Notepad++\notepad++.exe")
        );
    }

    #[test]
    fn apps_folder_merge_identity_preserves_launch_arguments() {
        let target = r"C:\Program Files\Git\git-bash.exe";
        let default_identity = canonical_apps_folder_identity(target, None).unwrap();
        let argument_identity =
            canonical_apps_folder_identity(target, Some("--cd-to-home")).unwrap();

        assert_ne!(default_identity, argument_identity);
        assert_eq!(
            argument_identity,
            format!("{default_identity}|args:--cd-to-home")
        );
    }

    #[test]
    fn shell_item_parsing_name_uses_apps_folder_merge_identity() {
        let user_model_id = "::{645FF040-5081-101B-9F08-00AA002F954E}";
        let identity = canonical_apps_folder_identity(user_model_id, None).unwrap();
        let apps_folder_identity =
            canonical_target_key(r"shell:AppsFolder\::{645FF040-5081-101B-9F08-00AA002F954E}")
                .unwrap();

        assert_eq!(identity, apps_folder_identity);
    }

    #[test]
    fn internet_shortcut_urls_share_identity_with_apps_folder_urls() {
        let url = parse_internet_shortcut_url(
            "[InternetShortcut]\nIconIndex=0\nURL=https://gitforwindows.org/faq\n",
        )
        .unwrap();

        assert_eq!(
            canonical_apps_folder_identity(url, None),
            canonical_target_key(url)
        );
        assert_eq!(
            parse_internet_shortcut_url("[Other]\nURL=https://example.com\n"),
            None
        );
    }

    #[test]
    fn shell_namespace_shortcut_merges_with_apps_folder_entry() {
        let user_model_id = "::{645FF040-5081-101B-9F08-00AA002F954E}";
        let app = packaged_application_result_with_identity(
            "Recycle Bin",
            user_model_id,
            Some(user_model_id),
            None,
        )
        .unwrap();
        let shortcut = SearchResult {
            id: canonical_application_id(
                r"shell:AppsFolder\::{645FF040-5081-101B-9F08-00AA002F954E}",
            )
            .unwrap(),
            title: String::from("Recycle Bin"),
            subtitle: String::from("Application • Start Menu"),
            kind: ResultKind::Application,
            source: ResultSource::ApplicationCatalog,
            target: Some(String::from(
                r"shell:AppsFolder\::{645FF040-5081-101B-9F08-00AA002F954E}",
            )),
        };

        let merged = merge_catalog_candidates(vec![shortcut, app]);

        assert_eq!(merged.len(), 1);
        assert!(merged[0]
            .target
            .as_deref()
            .is_some_and(|target| target.starts_with("shell:AppsFolder\\")));
    }

    #[test]
    fn apps_folder_result_rejects_executable_path_returned_as_app_id() {
        assert!(packaged_application_result(
            "Everything",
            r"D:\Program Files\Everything\Everything.exe"
        )
        .is_none());
        assert!(
            packaged_application_result("Everything", r"\\server\share\Everything.exe").is_none()
        );
    }

    #[test]
    fn windowsapps_version_directory_maps_to_stable_package_family() {
        assert_eq!(
            windows_apps_package_family_for_target(
                r"C:\Program Files\WindowsApps\28017CharlesMilette.TranslucentTB_2026.4.0.0_x64__v826wp6bftszj\TranslucentTB.exe"
            )
            .as_deref(),
            Some("28017charlesmilette.translucenttb_v826wp6bftszj")
        );
    }

    #[test]
    fn apps_folder_result_hides_matching_bare_windowsapps_executable() {
        let app = packaged_application_result(
            "TranslucentTB",
            "28017CharlesMilette.TranslucentTB_v826wp6bftszj!TranslucentTB",
        )
        .unwrap();
        let executable = SearchResult {
            id: String::from("file:windowsapps-translucenttb"),
            title: String::from("TranslucentTB"),
            subtitle: String::from("C:\\Program Files\\WindowsApps"),
            kind: ResultKind::Application,
            source: ResultSource::Everything,
            target: Some(String::from(
                r"C:\Program Files\WindowsApps\28017CharlesMilette.TranslucentTB_2026.4.0.0_x64__v826wp6bftszj\TranslucentTB.exe",
            )),
        };
        let results = suppress_shadowed_windows_apps_executables(vec![executable, app]);

        assert_eq!(results.len(), 1);
        assert!(results[0]
            .target
            .as_deref()
            .is_some_and(|target| target.starts_with("shell:AppsFolder\\")));
    }

    #[test]
    fn packaged_aumid_ranks_before_same_title_start_menu_and_legacy_shell_entries() {
        let shortcut = SearchResult {
            id: String::from(r"application:target:c:\programdata\calculator.exe"),
            title: String::from("Calculator"),
            subtitle: String::from("Application - Start Menu"),
            kind: ResultKind::Application,
            source: ResultSource::ApplicationCatalog,
            target: Some(String::from(
                r"C:\ProgramData\Microsoft\Windows\Start Menu\Programs\Calculator.lnk",
            )),
        };
        let legacy_shell_entry = SearchResult {
            id: String::from(r"application:target:shell:appsfolder\{1ac14e77}\win32calc.exe"),
            title: String::from("Calculator"),
            subtitle: String::from("Application - Start Menu"),
            kind: ResultKind::Application,
            source: ResultSource::ApplicationCatalog,
            target: Some(String::from(
                r"shell:AppsFolder\{1AC14E77-02E7-4E5D-B744-2EB1AE5198B7}\win32calc.exe",
            )),
        };
        let packaged_app = packaged_application_result(
            "Calculator",
            "Microsoft.WindowsCalculator_8wekyb3d8bbwe!App",
        )
        .unwrap();
        let catalog = ApplicationCatalog {
            entries: vec![shortcut, legacy_shell_entry, packaged_app.clone()],
        };

        let results = catalog.search("Calculator");

        assert_eq!(results[0].target, packaged_app.target);
    }

    #[test]
    fn bare_windowsapps_executable_remains_when_no_aumid_entry_exists() {
        let executable = SearchResult {
            id: String::from("file:windowsapps-example"),
            title: String::from("Example"),
            subtitle: String::from("WindowsApps"),
            kind: ResultKind::Application,
            source: ResultSource::Everything,
            target: Some(String::from(
                r"C:\Program Files\WindowsApps\Example.App_1.2.3.4_x64__publisher\Example.exe",
            )),
        };
        let results = suppress_shadowed_windows_apps_executables(vec![executable]);

        assert_eq!(results.len(), 1);
        assert!(results[0]
            .target
            .as_deref()
            .is_some_and(|target| target.ends_with("Example.exe")));
    }

    #[test]
    fn application_catalog_refresh_is_due_after_one_minute() {
        let loaded_at = Instant::now();
        assert!(!application_catalog_refresh_due(
            loaded_at,
            loaded_at + Duration::from_secs(59)
        ));
        assert!(application_catalog_refresh_due(
            loaded_at,
            loaded_at + Duration::from_secs(60)
        ));
    }

    #[test]
    fn manual_application_catalog_refresh_is_immediate() {
        let loaded_at = Instant::now();
        assert!(application_catalog_should_refresh(
            true,
            loaded_at,
            loaded_at + Duration::from_secs(1)
        ));
        assert!(!application_catalog_should_refresh(
            false,
            loaded_at,
            loaded_at + Duration::from_secs(1)
        ));
    }

    #[cfg(windows)]
    #[test]
    fn apps_folder_catalog_returns_aumid_targets() {
        let mut results = Vec::new();
        super::collect_packaged_apps(&mut results);
        for result in &results {
            let target = result.target.as_deref().unwrap_or_default();
            assert!(
                target.starts_with("shell:AppsFolder\\"),
                "packaged app targets must use the AppsFolder namespace: {target}"
            );
        }

        if let Ok(expected_user_model_id) = std::env::var("FLUX_TEST_PACKAGED_APP_AUMID") {
            assert!(
                results.iter().any(|result| {
                    result.target.as_deref().is_some_and(|target| {
                        target.eq_ignore_ascii_case(&format!(
                            "shell:AppsFolder\\{expected_user_model_id}"
                        ))
                    })
                }),
                "AppsFolder catalog must return the registered package AUMID {expected_user_model_id}"
            );
        }
    }

    #[test]
    fn canonical_target_cache_is_consistent_with_direct_resolution() {
        let target = r"C:\Program Files\Google\Chrome\chrome.exe";
        let direct = canonical_target_key(target);
        let first = canonical_target_key_cached(target);
        let second = canonical_target_key_cached(target);
        assert_eq!(direct, first);
        assert_eq!(first, second);

        // 未安装 / 解析失败的目标同样走缓存，且与直连解析一致。
        let missing = r"C:\__flux_missing__\demo.lnk";
        let missing_direct = canonical_target_key(missing);
        assert_eq!(canonical_target_key_cached(missing), missing_direct);
        assert_eq!(canonical_target_key_cached(missing), missing_direct);
    }

    #[test]
    fn canonical_target_cache_survives_poisoned_mutex() {
        // 让持锁线程 panic 毒化缓存锁；随后读取必须仍能返回结果（不传播 panic、不死锁）。
        let handle = std::thread::spawn(|| {
            let _guard = super::CANONICAL_TARGET_CACHE.lock().unwrap();
            panic!("模拟持锁线程 panic");
        });
        let _ = handle.join();
        let result = canonical_target_key_cached(r"C:\Program Files\Google\Chrome\chrome.exe");
        assert!(result.is_some());
    }

    #[test]
    fn canonical_target_wins_over_stale_application_id() {
        let result = SearchResult {
            id: String::from(r"application:target:c:\\old\\powershell.exe"),
            title: String::from("PowerShell"),
            subtitle: String::from("Application • App Paths"),
            kind: ResultKind::Application,
            source: ResultSource::ApplicationCatalog,
            target: Some(String::from(r"C:\\new\\powershell.exe")),
        };

        assert_eq!(
            canonical_application_key(&result).as_deref(),
            Some(r"c:\\new\\powershell.exe")
        );
    }

    #[cfg(windows)]
    #[test]
    fn identical_real_power_shell_target_merges_catalog_entries() {
        let powershell_path = super::resolve_bare_executable_path("powershell.exe")
            .expect("Windows PowerShell should resolve through SearchPathW");
        let start_menu = SearchResult {
            id: canonical_application_id(&powershell_path).unwrap(),
            title: String::from("PowerShell"),
            subtitle: String::from("Application • Start Menu"),
            kind: ResultKind::Application,
            source: ResultSource::ApplicationCatalog,
            target: Some(powershell_path.clone()),
        };
        let app_path = SearchResult {
            id: canonical_application_id(&powershell_path).unwrap(),
            title: String::from("PowerShell"),
            subtitle: String::from("Application • App Paths"),
            kind: ResultKind::Application,
            source: ResultSource::ApplicationCatalog,
            target: Some(powershell_path),
        };

        assert_eq!(
            canonical_application_key(&start_menu),
            canonical_application_key(&app_path)
        );
        let merged = merge_catalog_candidates(vec![app_path, start_menu]);
        assert_eq!(merged.len(), 1);
        assert_eq!(merged[0].subtitle, "Application • Start Menu");
    }

    #[test]
    fn identical_power_shell_app_paths_with_different_display_names_merge() {
        let first = SearchResult {
            id: String::from(r"application:target:c:\program files\powershell\7\pwsh.exe"),
            title: String::from("pwsh"),
            subtitle: String::from("Application • App Paths"),
            kind: ResultKind::Application,
            source: ResultSource::ApplicationCatalog,
            target: Some(String::from(r"C:\Program Files\PowerShell\7\pwsh.exe")),
        };
        let second = SearchResult {
            id: String::from(r"application:target:C:/PROGRAM FILES/POWERSHELL/7/pwsh.exe"),
            title: String::from("PowerShell 7"),
            subtitle: String::from("Application • App Paths"),
            kind: ResultKind::Application,
            source: ResultSource::ApplicationCatalog,
            target: Some(String::from(r"c:/Program Files/PowerShell/7/pwsh.exe")),
        };

        let merged = merge_catalog_candidates(vec![first, second]);

        assert_eq!(merged.len(), 1);
        assert_eq!(merged[0].title, "pwsh");
    }

    #[test]
    fn different_power_shell_executable_paths_remain_distinct() {
        let windows_power_shell = SearchResult {
            id: String::from(
                r"application:target:c:\\windows\\system32\\windowspowershell\\v1.0\\powershell.exe",
            ),
            title: String::from("PowerShell"),
            subtitle: String::from("Application • App Paths"),
            kind: ResultKind::Application,
            source: ResultSource::ApplicationCatalog,
            target: Some(String::from(
                r"C:\\Windows\\System32\\WindowsPowerShell\\v1.0\\powershell.exe",
            )),
        };
        let powershell_7 = SearchResult {
            id: String::from(r"application:target:c:\\program files\\powershell\\7\\pwsh.exe"),
            title: String::from("PowerShell 7"),
            subtitle: String::from("Application • Start Menu"),
            kind: ResultKind::Application,
            source: ResultSource::ApplicationCatalog,
            target: Some(String::from(r"C:\\Program Files\\PowerShell\\7\\pwsh.exe")),
        };

        let merged = merge_catalog_candidates(vec![windows_power_shell, powershell_7]);
        assert_eq!(merged.len(), 2);
    }

    #[test]
    fn same_executable_with_different_arguments_remains_distinct() {
        let first = SearchResult {
            id: String::from(
                r"application:target:c:\\program files\\powershell\\7\\pwsh.exe|args:-nologo",
            ),
            title: String::from("PowerShell 7"),
            subtitle: String::from("Application • Start Menu"),
            kind: ResultKind::Application,
            source: ResultSource::ApplicationCatalog,
            target: Some(String::from(r"C:\\PowerShell.lnk")),
        };
        let second = SearchResult {
            id: String::from(
                r"application:target:c:\\program files\\powershell\\7\\pwsh.exe|args:-nologo -noprofile",
            ),
            title: String::from("PowerShell 7 No Profile"),
            subtitle: String::from("Application • Start Menu"),
            kind: ResultKind::Application,
            source: ResultSource::ApplicationCatalog,
            target: Some(String::from(r"C:\\PowerShell No Profile.lnk")),
        };

        let merged = merge_catalog_candidates(vec![first, second]);
        assert_eq!(merged.len(), 2);
    }

    #[test]
    fn app_path_parser_extracts_executable_before_arguments() {
        assert_eq!(
            extract_executable_target(r#""C:\Program Files\Calibre\calibre.exe" --detach"#),
            Some(String::from(r#"C:\Program Files\Calibre\calibre.exe"#))
        );
        assert_eq!(
            extract_executable_target(r#"C:\Tools\tool.cmd /arg"#),
            Some(String::from(r#"C:\Tools\tool.cmd"#))
        );
        assert_eq!(extract_executable_target("not an executable"), None);
    }

    #[test]
    fn app_path_filter_requires_existing_supported_executable() {
        let path = std::env::temp_dir().join(format!(
            "flux-app-path-filter-{}-test.exe",
            std::process::id()
        ));
        std::fs::write(&path, b"fixture").unwrap();
        assert!(is_executable_target(path.to_str().unwrap()));
        assert!(!is_executable_target(
            path.with_extension("txt").to_str().unwrap()
        ));
        std::fs::remove_file(path).unwrap();
        assert!(!is_executable_target("C:/missing/calibre-complete.exe"));
    }

    #[test]
    fn app_path_environment_expansion_rejects_unknown_variables() {
        assert_eq!(
            expand_percent_variables(r#"C:\Tools\tool.exe"#),
            Some(String::from(r#"C:\Tools\tool.exe"#))
        );
        assert_eq!(
            expand_percent_variables("%FLUX_VARIABLE_THAT_DOES_NOT_EXIST%\\tool.exe"),
            None
        );
    }

    #[test]
    fn application_catalog_search_is_title_based_and_application_tiered() {
        let catalog = ApplicationCatalog {
            entries: vec![SearchResult {
                id: String::from("application:steam"),
                title: String::from("Steam"),
                subtitle: String::from("Application • Start Menu"),
                kind: ResultKind::Application,
                source: ResultSource::ApplicationCatalog,
                target: Some(String::from(r"C:\\Program Files (x86)\\Steam\\steam.exe")),
            }],
        };
        let results = catalog.search("steam");
        assert_eq!(results.len(), 1);
        assert_eq!(results[0].title, "Steam");
        assert_eq!(results[0].kind, ResultKind::Application);
    }

    #[test]
    fn compact_query_finds_spaced_lm_studio_application_before_ranking() {
        let spaced_title = SearchResult {
            id: String::from(r"application:target:c:\\program files\\lm studio\\lm studio.exe"),
            title: String::from("LM Studio"),
            subtitle: String::from("Application • Start Menu"),
            kind: ResultKind::Application,
            source: ResultSource::ApplicationCatalog,
            target: Some(String::from(r"C:\\Users\\m1nus\\LM Studio.lnk")),
        };
        let executable_title = SearchResult {
            id: String::from(r"application:target:c:\\tools\\lm studio.exe"),
            title: String::from("Local Model Runner"),
            subtitle: String::from("Application • App Paths"),
            kind: ResultKind::Application,
            source: ResultSource::ApplicationCatalog,
            target: Some(String::from(r"C:\\Tools\\LM Studio.exe")),
        };
        let catalog = ApplicationCatalog {
            entries: vec![spaced_title.clone(), executable_title],
        };
        let results = catalog.search("lmstudio");
        assert_eq!(results.len(), 2);
        assert_eq!(results[0].title, "LM Studio");
        assert!(application_matches_query(&spaced_title, "lmstudio"));
        assert!(!application_matches_query(&spaced_title, "!!!"));
    }

    #[test]
    fn compact_application_queries_match_common_spaced_titles_and_preserve_literal_precedence() {
        let catalog = ApplicationCatalog {
            entries: vec![
                SearchResult {
                    id: String::from(r"application:target:c:\\apps\\visual-studio-code.exe"),
                    title: String::from("Visual Studio Code"),
                    subtitle: String::from("Application • Start Menu"),
                    kind: ResultKind::Application,
                    source: ResultSource::ApplicationCatalog,
                    target: Some(String::from(r"C:\\Apps\\Visual Studio Code.lnk")),
                },
                SearchResult {
                    id: String::from(r"application:target:c:\\apps\\visualstudiocode.exe"),
                    title: String::from("visualstudiocode"),
                    subtitle: String::from("Application • App Paths"),
                    kind: ResultKind::Application,
                    source: ResultSource::ApplicationCatalog,
                    target: Some(String::from(r"C:\\Apps\\visualstudiocode.exe")),
                },
            ],
        };

        let compact_results = catalog.search("visualstudiocode");
        assert_eq!(compact_results.len(), 2);
        assert_eq!(compact_results[0].title, "visualstudiocode");
        assert_eq!(compact_results[1].title, "Visual Studio Code");
        assert_eq!(catalog.search("visual-studio-code").len(), 2);
        assert!(catalog.search("!!!").is_empty());
    }

    #[test]
    fn chrome_web_apps_match_by_proxy_executable_and_keep_distinct_app_ids() {
        let catalog = ApplicationCatalog {
            entries: vec![
                SearchResult {
                    id: String::from(
                        r"application:target:c:\\program files\\google\\chrome\\application\\chrome_proxy.exe|args:--profile-directory=default --app-id=perplexity",
                    ),
                    title: String::from("Perplexity"),
                    subtitle: String::from("Application • Start Menu"),
                    kind: ResultKind::Application,
                    source: ResultSource::ApplicationCatalog,
                    target: Some(String::from(r"C:\\Users\\m1nus\\Perplexity.lnk")),
                },
                SearchResult {
                    id: String::from(
                        r"application:target:c:\\program files\\google\\chrome\\application\\chrome_proxy.exe|args:--profile-directory=default --app-id=grok",
                    ),
                    title: String::from("Grok"),
                    subtitle: String::from("Application • Start Menu"),
                    kind: ResultKind::Application,
                    source: ResultSource::ApplicationCatalog,
                    target: Some(String::from(r"C:\\Users\\m1nus\\Grok.lnk")),
                },
            ],
        };
        let results = catalog.search("chrome");
        assert_eq!(results.len(), 2);
        assert!(results.iter().any(|result| result.title == "Perplexity"));
        assert!(results.iter().any(|result| result.title == "Grok"));
    }
}
