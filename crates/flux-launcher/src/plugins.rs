use std::collections::HashMap;
use std::fs;
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::{
    mpsc::{self, SyncSender},
    Arc, Mutex,
};
use std::thread;
use std::time::{Duration, Instant};

use crate::builtin::{query_builtin_providers, BuiltinAction, BuiltinQuery};
use flux_core::{
    query_request_line_with_keyword, FlowAction, FlowPluginManifest, FlowResponse, SearchResult,
};
use windui::core::ClipboardProvider;
use windui::prelude::Sender;

pub(crate) use super::native_plugins::{NativePluginQueryResponse, NativePluginWorker};

const MAX_RESULTS: usize = 16;
const MAX_PLUGINS: usize = 64;
const QUERY_TIMEOUT: Duration = Duration::from_millis(450);
const DISCOVERY_REFRESH: Duration = Duration::from_secs(5);

#[derive(Clone, Debug)]
pub struct PluginInvocation {
    executable: PathBuf,
    working_directory: PathBuf,
    method: String,
    parameters: Vec<serde_json::Value>,
}

#[derive(Clone, Debug)]
pub enum PluginAction {
    Flow(PluginInvocation),
    OpenUrl(String),
    OpenPath(String),
    CopyText(String),
}

/// Whether running this plugin action actually opens or runs something, so
/// it counts toward usage ranking. Copying text must stay out, or repeated
/// calculator answers would silently inflate frecency. Exhaustive on
/// purpose: a new action variant must decide explicitly.
pub(crate) fn plugin_action_opens(action: &PluginAction) -> bool {
    match action {
        PluginAction::Flow(_) | PluginAction::OpenUrl(_) | PluginAction::OpenPath(_) => true,
        PluginAction::CopyText(_) => false,
    }
}

#[derive(Clone, Debug)]
pub struct PluginQueryResponse {
    pub sequence: u64,
    pub query: String,
    pub results: Vec<SearchResult>,
    pub status: String,
    pub available: bool,
    pub actions: HashMap<String, PluginAction>,
}

#[derive(Clone, Debug)]
struct PluginRequest {
    sequence: u64,
    query: String,
    obsidian_enabled: bool,
    obsidian_keyword: String,
    google_enabled: bool,
    google_keyword: String,
}

#[derive(Clone, Debug)]
struct PluginDescriptor {
    manifest: FlowPluginManifest,
    directory: PathBuf,
    executable: PathBuf,
}

pub fn native_plugin_install_path() -> String {
    if let Some(app_data) = std::env::var_os("APPDATA") {
        return PathBuf::from(app_data)
            .join("FluxLauncher")
            .join("NativePlugins")
            .display()
            .to_string();
    }
    String::from("%APPDATA%\\FluxLauncher\\NativePlugins")
}

pub struct FlowPluginWorker {
    latest: Arc<Mutex<Option<PluginRequest>>>,
    wake: SyncSender<()>,
}

impl FlowPluginWorker {
    pub fn spawn(output: Sender<PluginQueryResponse>) -> Self {
        let latest = Arc::new(Mutex::new(None::<PluginRequest>));
        let latest_for_worker = Arc::clone(&latest);
        let (wake, receiver) = mpsc::sync_channel::<()>(1);

        thread::Builder::new()
            .name(String::from("flux-flow-plugins"))
            .spawn(move || {
                let mut cache = Vec::<PluginDescriptor>::new();
                let mut refreshed_at = None::<Instant>;
                while receiver.recv().is_ok() {
                    let Some(request) = latest_for_worker
                        .lock()
                        .ok()
                        .and_then(|mut slot| slot.take())
                    else {
                        continue;
                    };
                    if refreshed_at
                        .map(|timestamp| timestamp.elapsed() >= DISCOVERY_REFRESH)
                        .unwrap_or(true)
                    {
                        cache = discover_plugins();
                        refreshed_at = Some(Instant::now());
                    }
                    let response = query_plugins(&cache, request);
                    let _ = output.send(response);
                }
            })
            .expect("failed to create Flow plugin worker thread");

        Self { latest, wake }
    }

    pub fn request(
        &self,
        sequence: u64,
        query: String,
        obsidian_enabled: bool,
        obsidian_keyword: String,
        google_enabled: bool,
        google_keyword: String,
    ) {
        if let Ok(mut latest) = self.latest.lock() {
            *latest = Some(PluginRequest {
                sequence,
                query,
                obsidian_enabled,
                obsidian_keyword,
                google_enabled,
                google_keyword,
            });
            let _ = self.wake.try_send(());
        }
    }
}

pub fn execute_async(action: PluginAction) {
    thread::Builder::new()
        .name(String::from("flux-flow-action"))
        .spawn(move || match action {
            PluginAction::Flow(invocation) => {
                let request = serde_json::json!({
                    "jsonrpc": "2.0",
                    "id": 1_u64,
                    "method": invocation.method,
                    "params": invocation.parameters,
                })
                .to_string();
                let _ = invoke_json_line(
                    &invocation.executable,
                    &invocation.working_directory,
                    &request,
                );
            }
            PluginAction::OpenUrl(url) => {
                let _ = crate::launch::open_url(&url);
            }
            PluginAction::OpenPath(path) => {
                let _ = crate::launch::open_path(&path);
            }
            PluginAction::CopyText(text) => {
                if !crate::result_actions::clipboard_test_mode() {
                    windui::platform::Clipboard.set_text(&text);
                }
            }
        })
        .expect("failed to create Flow plugin action thread");
}

/// Whether this query can produce rows from the built-in calculator, Google, or
/// Obsidian providers, checked from the keyword prefix alone so the UI tick can
/// arm the plugin publish gate without running the Obsidian vault scan. The
/// actual scan still happens on `FlowPluginWorker`'s thread.
pub(crate) fn builtin_plugin_query(
    query: &str,
    obsidian_enabled: bool,
    obsidian_keyword: &str,
    google_enabled: bool,
    google_keyword: &str,
) -> bool {
    if super::builtin_calc::owns_query(query) {
        return true;
    }
    let has_google_search = google_enabled
        && super::builtin::search_for_keyword(
            query,
            super::builtin::normalized_keyword(google_keyword, "g"),
        )
        .is_some_and(|search| !search.is_empty());
    let has_obsidian_search = obsidian_enabled
        && super::builtin::search_for_keyword(
            query,
            super::builtin::normalized_keyword(obsidian_keyword, "ob"),
        )
        .is_some_and(|search| !search.is_empty());
    has_google_search || has_obsidian_search
}

fn query_plugins(plugins: &[PluginDescriptor], request: PluginRequest) -> PluginQueryResponse {
    let candidates = plugins
        .iter()
        .filter(|plugin| !is_builtin_plugin(plugin))
        .filter_map(|plugin| {
            action_keyword_for_plugin(plugin, &request).map(|keyword| (plugin, keyword))
        })
        .collect::<Vec<_>>();

    let mut results = Vec::with_capacity(MAX_RESULTS);
    let mut actions = HashMap::new();
    append_builtin_results(&request, &mut results, &mut actions);
    if candidates.is_empty() && results.is_empty() {
        return PluginQueryResponse {
            sequence: request.sequence,
            query: request.query,
            results,
            status: String::from("No native Flow plugins installed"),
            available: false,
            actions,
        };
    }
    let mut failures = 0_usize;
    for (plugin, action_keyword) in candidates {
        if results.len() >= MAX_RESULTS {
            break;
        }
        let search = plugin
            .manifest
            .search_for_action_keyword(&request.query, &action_keyword);
        let request_line =
            match query_request_line_with_keyword(1, &request.query, search, &action_keyword) {
                Ok(request_line) => request_line,
                Err(_) => {
                    failures += 1;
                    continue;
                }
            };
        let response = invoke_json_line(&plugin.executable, &plugin.directory, &request_line)
            .and_then(|line| {
                serde_json::from_str::<FlowResponse>(&line).map_err(|error| error.to_string())
            });
        match response {
            Ok(response) => {
                if response.error.is_some() {
                    failures += 1;
                    continue;
                }
                append_plugin_results(plugin, response.result, &mut results, &mut actions);
            }
            Err(_) => failures += 1,
        }
    }

    let status = if results.is_empty() && failures > 0 {
        format!("{failures} native Flow plugin(s) did not respond")
    } else {
        format!("{} Flow plugin result(s)", results.len())
    };
    PluginQueryResponse {
        sequence: request.sequence,
        query: request.query,
        available: true,
        results,
        status,
        actions,
    }
}

fn append_builtin_results(
    request: &PluginRequest,
    results: &mut Vec<SearchResult>,
    actions: &mut HashMap<String, PluginAction>,
) {
    let builtin_request = BuiltinQuery {
        query: request.query.clone(),
        google_enabled: request.google_enabled,
        google_keyword: request.google_keyword.clone(),
        obsidian_enabled: request.obsidian_enabled,
        obsidian_keyword: request.obsidian_keyword.clone(),
    };
    for builtin in query_builtin_providers(&builtin_request) {
        if results.len() >= MAX_RESULTS {
            break;
        }
        let id = builtin.result.id.clone();
        if let Some(action) = builtin.action {
            let action = match action {
                BuiltinAction::OpenUrl(url) => PluginAction::OpenUrl(url),
                BuiltinAction::CopyText(text) => PluginAction::CopyText(text),
            };
            actions.insert(id, action);
        }
        results.push(builtin.result);
    }
}

fn action_keyword_for_plugin(plugin: &PluginDescriptor, request: &PluginRequest) -> Option<String> {
    plugin
        .manifest
        .matching_action_keyword(&request.query)
        .map(str::to_owned)
}

fn is_builtin_plugin(plugin: &PluginDescriptor) -> bool {
    plugin
        .manifest
        .id
        .eq_ignore_ascii_case("flux.obsidian.builtin")
        || plugin
            .manifest
            .id
            .eq_ignore_ascii_case("flux.google.builtin")
}

fn append_plugin_results(
    plugin: &PluginDescriptor,
    response: Vec<flux_core::FlowResult>,
    results: &mut Vec<SearchResult>,
    actions: &mut HashMap<String, PluginAction>,
) {
    for (index, item) in response.into_iter().enumerate() {
        if results.len() >= MAX_RESULTS {
            return;
        }
        let id = format!("flow:{}:{index}", plugin.manifest.id);
        let subtitle = if item.subtitle.is_empty() {
            plugin.manifest.name.clone()
        } else {
            format!("{} - {}", plugin.manifest.name, item.subtitle)
        };
        results.push(SearchResult {
            id: id.clone(),
            title: item.title,
            subtitle,
            kind: flux_core::ResultKind::Placeholder,
            source: flux_core::ResultSource::Plugin,
            target: None,
        });
        if let Some(action) = item.action {
            actions.insert(
                id,
                PluginAction::Flow(invocation_from_action(plugin, action)),
            );
        }
    }
}

fn invocation_from_action(plugin: &PluginDescriptor, action: FlowAction) -> PluginInvocation {
    PluginInvocation {
        executable: plugin.executable.clone(),
        working_directory: plugin.directory.clone(),
        method: action.method,
        parameters: action.parameters,
    }
}

fn discover_plugins() -> Vec<PluginDescriptor> {
    plugin_roots()
        .into_iter()
        .flat_map(|root| read_plugin_root(&root))
        .take(MAX_PLUGINS)
        .collect()
}

fn plugin_roots() -> Vec<PathBuf> {
    let mut roots = Vec::new();
    if let Some(app_data) = std::env::var_os("APPDATA") {
        roots.push(PathBuf::from(app_data).join("FluxLauncher").join("Plugins"));
    }
    if let Some(extra) = std::env::var_os("FLUX_PLUGIN_DIR") {
        roots.push(PathBuf::from(extra));
    }
    roots
}

fn read_plugin_root(root: &Path) -> Vec<PluginDescriptor> {
    let Ok(entries) = fs::read_dir(root) else {
        return Vec::new();
    };
    entries
        .flatten()
        .filter_map(|entry| load_plugin(&entry.path()))
        .collect()
}

fn load_plugin(directory: &Path) -> Option<PluginDescriptor> {
    if !directory.is_dir() {
        return None;
    }
    let manifest_path = directory.join("plugin.json");
    let manifest =
        serde_json::from_str::<FlowPluginManifest>(&fs::read_to_string(manifest_path).ok()?)
            .ok()?;
    if !manifest.is_native_executable() {
        return None;
    }

    let directory = directory.canonicalize().ok()?;
    let executable = directory
        .join(&manifest.execute_file_name)
        .canonicalize()
        .ok()?;
    executable
        .starts_with(&directory)
        .then_some(PluginDescriptor {
            manifest,
            directory,
            executable,
        })
}

fn invoke_json_line(
    executable: &Path,
    working_directory: &Path,
    request: &str,
) -> Result<String, String> {
    let mut command = Command::new(executable);
    command
        .current_dir(working_directory)
        .env("FLOW_VERSION", "Flux Launcher MVP")
        .env("FLOW_PROGRAM_DIRECTORY", working_directory)
        .env("FLOW_APPLICATION_DIRECTORY", working_directory)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        // External JSON-RPC plugins are commonly console executables; piped
        // stdio carries the protocol, and CREATE_NO_WINDOW keeps a terminal
        // window from flashing on screen for every plugin query.
        command.creation_flags(0x0800_0000);
    }
    let mut child = command.spawn().map_err(|error| error.to_string())?;

    // Keep every fallible setup/read path inside one cleanup scope. Dropping a
    // std::process::Child alone closes its handles but does not terminate it.
    let response = (|| {
        let mut input = child
            .stdin
            .take()
            .ok_or_else(|| String::from("plugin stdin unavailable"))?;
        input
            .write_all(request.as_bytes())
            .and_then(|_| input.write_all(b"\n"))
            .and_then(|_| input.flush())
            .map_err(|error| error.to_string())?;
        drop(input);

        let output = child
            .stdout
            .take()
            .ok_or_else(|| String::from("plugin stdout unavailable"))?;
        let (sender, receiver) = mpsc::sync_channel(1);
        thread::spawn(move || {
            let mut reader = BufReader::new(output);
            let mut line = String::new();
            let result = reader
                .read_line(&mut line)
                .map_err(|error| error.to_string())
                .and_then(|count| {
                    (count > 0)
                        .then_some(line.trim().to_owned())
                        .ok_or_else(|| String::from("plugin returned no response"))
                });
            let _ = sender.send(result);
        });

        receiver
            .recv_timeout(QUERY_TIMEOUT)
            .map_err(|_| String::from("plugin query timed out"))
            .and_then(|response| response)
    })();
    terminate_process(&mut child);
    response
}

pub(crate) fn terminate_process(child: &mut Child) {
    let _ = child.kill();
    let _ = child.wait();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn builtin_calculator_is_exposed_as_copy_text_plugin_action() {
        let request = PluginRequest {
            sequence: 1,
            query: String::from("1+1"),
            obsidian_enabled: false,
            obsidian_keyword: String::from("ob"),
            google_enabled: false,
            google_keyword: String::from("g"),
        };
        let mut results = Vec::new();
        let mut actions = HashMap::new();
        append_builtin_results(&request, &mut results, &mut actions);

        assert_eq!(results.len(), 1);
        assert_eq!(results[0].id, "builtin:calculator");
        assert_eq!(results[0].title, "= 2");
        assert!(matches!(
            actions.get("builtin:calculator"),
            Some(PluginAction::CopyText(text)) if text == "2"
        ));
    }

    #[test]
    fn builtin_keyword_gate_matches_only_queries_that_can_produce_plugin_rows() {
        let query = |value: &str| builtin_plugin_query(value, true, "ob", true, "g");
        assert!(query("1+1"), "the calculator answers expressions");
        assert!(query("g тест"), "Google keyword plus search text");
        assert!(query("g:тест"), "colon form of the Google keyword");
        assert!(query("ob notes"), "Obsidian keyword plus search text");
        assert!(query("ob create Daily"), "Obsidian create form");
        assert!(!query("g"), "empty search text has no row");
        assert!(!query("g "), "empty search text has no row");
        assert!(!query("ob"), "empty search text has no row");
        assert!(!query("chat"), "no keyword prefix");
        assert!(!query("obsidian"), "keyword needs a token boundary");
        assert!(
            !builtin_plugin_query("g тест", true, "ob", false, "g"),
            "a disabled Google provider cannot add a row"
        );
        assert!(
            !builtin_plugin_query("ob notes", false, "ob", true, "g"),
            "a disabled Obsidian provider cannot add a row"
        );
        assert!(!builtin_plugin_query("custom thing", true, "ob", true, "g"));
    }

    #[test]
    fn builtin_keyword_gate_agrees_with_the_builtin_providers() {
        // Calculator and Google are pure, so they can be compared to the real
        // providers. The Obsidian provider answers from the vaults installed on
        // this machine (`%APPDATA%\\obsidian\\obsidian.json`), so including it
        // here would make the test fail on any machine without Obsidian - its
        // keyword parsing is covered by the direct gate test above instead.
        let cases = [
            ("1+1", false, "ob", true, "g"),
            ("g тест", false, "ob", true, "g"),
            ("g:тест", false, "ob", true, "g"),
            ("G ТЕСТ", false, "ob", true, "g"),
            ("find:notes", false, "ob", true, "find"),
            ("ob", false, "ob", true, "g"),
            ("chatgpt", false, "ob", true, "g"),
            ("1+1", false, "ob", false, "g"),
            ("g тест", false, "ob", false, "g"),
        ];
        for (query, obsidian_enabled, obsidian_keyword, google_enabled, google_keyword) in cases {
            let request = BuiltinQuery {
                query: String::from(query),
                obsidian_enabled,
                obsidian_keyword: String::from(obsidian_keyword),
                google_enabled,
                google_keyword: String::from(google_keyword),
            };
            let providers_answer = query_builtin_providers(&request)
                .iter()
                .any(|builtin| builtin.result.source == flux_core::ResultSource::Plugin);
            assert_eq!(
                builtin_plugin_query(
                    query,
                    obsidian_enabled,
                    obsidian_keyword,
                    google_enabled,
                    google_keyword
                ),
                providers_answer,
                "the gate and the built-in providers must agree on {query:?}"
            );
        }
    }

    #[test]
    fn copy_text_is_not_a_launch_but_url_and_path_openings_are() {
        assert!(plugin_action_opens(&PluginAction::OpenUrl(String::from(
            "https://example.com"
        ))));
        assert!(plugin_action_opens(&PluginAction::OpenPath(String::from(
            r"C:\Tool\tool.exe"
        ))));
        assert!(!plugin_action_opens(&PluginAction::CopyText(String::from(
            "2"
        ))));
    }
}
