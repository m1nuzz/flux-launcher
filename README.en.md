# Flux Launcher CN

> **Compatibility notice:** Flux Launcher CN has currently been tested only on Windows 11. Other Windows versions have not been officially verified yet.

<p align="center">
  <img src="assets/logotype.png" alt="Flux Launcher CN logo" width="520">
</p>

<p align="center">
  <strong>A lightweight, native Windows 11 launcher and file search tool built in Rust.</strong>
</p>

<p align="center">
  <a href="https://github.com/lvxingqi/flux-launcher-cn/releases/latest"><img src="https://img.shields.io/github/v/release/lvxingqi/flux-launcher-cn?label=latest%20release" alt="Latest release"></a>
  <a href="https://github.com/lvxingqi/flux-launcher-cn/actions/workflows/ci.yml"><img src="https://github.com/lvxingqi/flux-launcher-cn/actions/workflows/ci.yml/badge.svg?branch=main" alt="CI status"></a>
  <a href="https://github.com/lvxingqi/flux-launcher-cn/blob/main/LICENSE"><img src="https://img.shields.io/badge/license-MIT-2ea44f.svg" alt="MIT license"></a>
  <a href="https://ko-fi.com/m1nuz"><img src="https://img.shields.io/badge/Support%20on-Ko--fi-ff5e5b?logo=ko-fi&logoColor=white" alt="Support Flux Launcher CN on Ko-fi"></a>
  <a href="https://www.rust-lang.org/"><img src="https://img.shields.io/badge/built%20with-Rust-orange.svg" alt="Built with Rust"></a>
</p>

<p align="center">
  <a href="https://github.com/lvxingqi/flux-launcher-cn/releases/latest/download/FluxLauncherCN-Setup.exe">Download</a>
  · <a href="#features">Features</a>
  · <a href="#usage">Usage</a>
  · <a href="#performance">Performance</a>
  · <a href="#plugins">Plugins</a>
  · <a href="#build-from-source">Build</a>
</p>

**Flux Launcher CN** is a lightweight **Flow Launcher alternative for Windows 11**. It opens with `Alt+Space`, finds applications and files, understands Everything search syntax, launches web searches, supports Obsidian vaults, and remains compatible with native Flow Launcher executable plugins. The interface is built exclusively with **windui** and the Windows 11 Acrylic/DWM composition path. It does not use WebView, Electron, Tauri, or any browser engine.

## Why Flux Launcher CN

Flux is designed for users who want a fast, keyboard-first Windows launcher with a native look, predictable resource usage, and a small distribution footprint.

| Capability | What Flux provides |
| --- | --- |
| Native Windows UI | Rust and windui only, with Windows 11 Acrylic and a translucent fallback when composition is unavailable |
| App-first search | Installed applications and shortcuts are ranked ahead of ordinary indexed files and folders |
| File search | Everything IPC with support for queries such as `ext:zip`, `parent:`, `file:`, `folder:` / `dir:`, and `dm:today` |
| Built-in providers | Google Search with `g` and Obsidian vault search with `ob` |
| Plugin compatibility | Legacy Flow `Executable`/`Executable_V2` JSON-RPC plugins plus isolated native Rust community plugins |
| Keyboard workflow | Result navigation, action mode, history, copy path, run as administrator, and open file location |
| Windows integration | Global hotkeys, fullscreen-aware Game Mode, Windows accent color, system tray, Recycle Bin commands, monitor selection, and optional Windows startup |

## Install

For most users, install Flux Launcher CN with the [latest Windows 11 installer](https://github.com/lvxingqi/flux-launcher-cn/releases/latest/download/FluxLauncherCN-Setup.exe). The installer automatically selects Simplified Chinese or English based on the Windows display language, and lets users change the selection in the wizard. It registers Flux in Windows startup with **Start Flux Launcher CN automatically with Windows** enabled by default, and adds a Start Menu shortcut. The same setting can be changed later in `Settings > General > Windows startup`.

You can also install or upgrade Flux with WinGet:

```powershell
winget install --id lvxingqi.FluxLauncherCN --exact
```

If you do not want an installer, download the [latest portable build](https://github.com/lvxingqi/flux-launcher-cn/releases/latest/download/FluxLauncher-Portable.exe) and run it directly. Portable mode uses the same startup preference; disable `Start Flux automatically with Windows` in Settings if you do not want it registered.

Flux does not require Everything, but Everything is recommended for indexed file and folder search. If it is not installed, Flux can offer the following command from Settings:

```powershell
winget install -e --id voidtools.Everything
```

Flux stores user settings in `%APPDATA%\FluxLauncher\settings.json`. The default activation hotkey is `Alt+Space`, the default monitor is the display containing the mouse cursor, and fullscreen hotkey suppression is enabled by default. Stable update checks are enabled by default, run once every 24 hours, and immediately catch up after a missed interval. Flux checks GitHub stable releases only and ignores beta/prerelease releases. In `Settings > General > Updates`, you can change the interval and choose between asking before installation or installing stable updates automatically.

## Usage

| Input | Result |
| --- | --- |
| `Alt+Space` | Show or hide the launcher |
| `Steam`, `Chrome`, or any app name | Search installed applications first |
| `ext:zip`, `.zip`, `.mp4 video` | Search Everything by file extension |
| `folder:*maven*`, `dir:*maven*` | Search only folders with `maven` in the name |
| `g space exploration` | Open a Google search in the default browser |
| `ob project roadmap` | Search Obsidian vaults |
| `Ctrl+H` | Open committed query history |
| `ArrowUp` / `ArrowDown` | Move through results with wraparound |
| `Tab` / `Shift+Tab` | Move through results using Flow-style tab navigation |
| `Enter` | Launch the selected result or execute its plugin action |
| `ArrowRight` | Open actions for the selected result |
| `Ctrl+C` | Copy the selected path when available |
| `Ctrl+R` | Run the selected application as administrator |
| `Escape` | Return from actions or hide the launcher |

### Keyboard layouts and IME

Flux uses the Unicode Win32 input path provided by windui. Ordinary text, Unicode `WM_IME_CHAR` results, and committed `WM_IME_COMPOSITION` results are routed through the same UTF-16 decoder, so Chinese characters and supplementary-plane Unicode text follow the same focus and surrogate-pair behavior. The IME composition window is positioned at the focused search caret while composition is active. The `Settings > General > Start typing in English and restore the previous layout on hide` option remains available for users who want it; disabling that option lets Windows keep the input method selected by the user.

If keyboard input is not reaching the search field, diagnostics can be enabled for one session with PowerShell:

```powershell
$env:FLUX_INPUT_TRACE_FILE = Join-Path $env:TEMP "flux-input-trace.log"
.\flux-launcher.exe
```

The trace contains only message names, HWND/thread relationships, active HKL identifier, IME composition state, and routing flags. It never records typed characters, query text, clipboard contents, or private file paths. Remove the environment variable after the diagnostic session to return to the default zero-trace path.

Search results remain bounded to 16 items per provider. Applications are deduplicated and ranked before ordinary Everything files. Query history is persisted atomically, deduplicated case-insensitively, and capped at 32 entries.

## Performance

### Flux memory measurements

The following measurements come from the latest successful Windows smoke run, using the same launcher process and the same PowerShell process counters for each state. Values are reported as **working set** and **private bytes**; private bytes are the more useful indicator for the process-owned memory footprint.

| State | Working set | Private bytes |
| --- | ---: | ---: |
| Idle, empty query | **33.75 MiB** | **8.72 MiB** |
| Query active | **41.97 MiB** | **19.23 MiB** |
| History panel | **57.69 MiB** | **24.30 MiB** |

The measurements are point-in-time evidence rather than a universal guarantee. They were captured on a GitHub-hosted Windows Server 2025 runner in [smoke run 32301567507](https://github.com/lvxingqi/flux-launcher-cn/actions/runs/32301567507). Desktop composition, display count, DPI scaling, fonts, drivers, Everything, and installed plugins can change memory usage.

### Comparison with Flow Launcher

Flux is intentionally designed as a **lower-memory Flow Launcher alternative**. Flow Launcher’s own issue tracker contains a maintainer reference of approximately **130–160 MB** as a normal baseline in one configuration, with reports of higher usage after opening Settings, using plugins, or browsing the plugin store [1]. Flux measured **8.72 MiB private bytes while idle** and **19.23 MiB during an active query** in the smoke run above.

This is a directional comparison, not a laboratory apples-to-apples benchmark: the Flow figures are community reports from different machines and configurations, while Flux’s figures are automated CI measurements. The important distinction is that Flux publishes concrete measurements instead of claiming a universal memory number.

## Plugins and providers

Flux uses a hybrid plugin architecture. Google Search and Obsidian are built into `flux-launcher.exe` and add no plugin subprocess. Legacy Flow executable plugins remain supported through bounded newline-delimited JSON-RPC. New community plugins can be written in Rust as `cdylib` DLLs using the stable `flux-plugin-sdk` C ABI.

The native community host is isolated from the UI process and is started only when `%APPDATA%\FluxLauncher\NativePlugins` contains an installed plugin. The same executable runs the host:

```text
flux-launcher.exe --plugin-host <plugin-root>
```

A native plugin package contains `plugin.toml` and its platform-matched DLL. The manifest declares the API version, action keywords, and permissions. Declarative actions include `OpenUrl`, `OpenPath`, and `CopyText`. If the host exits or a plugin crashes, Flux discards native results and retries the host on a later query without terminating the launcher UI.

The repository includes a complete SDK and an example plugin:

| Path | Purpose |
| --- | --- |
| `crates/flux-plugin-sdk` | Stable C ABI types, buffer ownership, manifest validation, permissions, and actions |
| `crates/flux-plugin-example` | Rust `cdylib` example used by the native host smoke test |
| `crates/flow-plugin-fixture` | Native executable Flow JSON-RPC fixture used by compatibility tests |

## Build from source

Flux targets **Windows 11 x64** and uses the `x86_64-pc-windows-msvc` Rust target. Install the stable Rust toolchain and Visual Studio C++ build tools, then run:

```powershell
rustup target add x86_64-pc-windows-msvc
cargo build --workspace --release --target x86_64-pc-windows-msvc
```

The launcher executable is written to:

```text
target\x86_64-pc-windows-msvc\release\flux-launcher.exe
```

Run portable tests with:

```bash
cargo test -p flux-core -p flux-plugin-sdk
```

The Windows CI workflow additionally runs formatting, Clippy with warnings denied, workspace tests, and the release build. The Windows visual smoke workflow checks launch/hide cycles, Acrylic lifecycle behavior, keyboard selection, Settings, Everything syntax, history, native Flow compatibility, and monitor placement.

## Release channels

Windows releases run through the manual `Windows 发布` (Windows Release) workflow, and the `release_channel` input selects the channel.

Beta releases are intended for testing: they use `release_channel=beta` and the GitHub Release is marked as prerelease. Beta versions use a SemVer prerelease identifier (for example `v0.2.0-beta.1`, incrementing `beta.N` for repeated fixes of the same version); the stable updater never consumes beta/prerelease builds, and beta versions are never submitted to WinGet.

Stable releases use `release_channel=stable` and are created only when a stable release is explicitly requested. A stable release must correspond to a non-draft, non-prerelease GitHub Release, and its installer and checksum information can then be used for the WinGet submission.

Windows releases are never created automatically by pushes, schedules, or internal commits; both beta and stable releases are dispatched manually by the maintainer, and `publish_release` stays off unless the maintainer enables it for that run.

Stable and beta share the same Windows release entry point, and a release should only be published after the Windows build, tests, installer, and portable package verification have passed. The stable updater consumes only published GitHub releases with `prerelease: false` and `draft: false`, then verifies the installer asset before launching it.

## WinGet and SmartScreen

Flux Launcher CN uses the WinGet PackageIdentifier `lvxingqi.FluxLauncherCN`.

The project maintains a schema 1.12 multi-file WinGet manifest seed under [`packaging/winget/manifests`](packaging/winget/manifests), and [`scripts/generate-winget-manifest.ps1`](scripts/generate-winget-manifest.ps1) derives the version, download URL, SHA256, and display version fields from the stable release information.

Stable and beta Windows artifacts are not Authenticode-signed, and no signing certificate needs to be configured. Unsigned files may show a Windows SmartScreen reputation warning. See [`packaging/winget/README.md`](packaging/winget/README.md) for WinGet manifest validation and submission.

## Project status

Flux Launcher CN is actively developed. The `main` branch may contain improvements that have not yet been packaged into a stable release. Download the [latest installer](https://github.com/lvxingqi/flux-launcher-cn/releases/latest/download/FluxLauncherCN-Setup.exe), or follow development in the [issue tracker](https://github.com/lvxingqi/flux-launcher-cn/issues).

## Support

Support Flux Launcher CN on [Ko-fi](https://ko-fi.com/m1nuz).

## License

Flux Launcher CN's own code is distributed under the [MIT License](LICENSE). This license does not cover dependencies or other third-party materials; their respective licenses and attribution notices continue to apply.

This project is based on the MIT-licensed Flux Launcher code baseline `91e47eb` (2026-08-14), retaining the upstream copyright and license notices applicable to that baseline and its license grant. Later upstream license changes do not retroactively alter that prior MIT grant; this repository does not treat code from after the upstream license change as MIT or copy later upstream implementations on that basis.

The bundled [WindUI](vendor/windui/) is a separate third-party component available under `MIT OR Apache-2.0`; see [third-party notices](THIRD-PARTY-NOTICES.md) for its author, license texts, and the status of local changes. The installer also includes this notice and WindUI's MIT and Apache-2.0 license texts. Other dependencies remain subject to their own terms; consult the repository lockfile, component declarations, and notices distributed with the package for the dependency information.

## References

| Reference | What it provides |
| --- | --- |
| [Flow Launcher](https://github.com/Flow-Launcher/Flow.Launcher) | Reference for keyboard-first Windows launcher UX, Everything integration, query history, hotkeys, and legacy plugin compatibility |
| [windui](https://github.com/huanfeng/wind-ui-rust) | The native Rust GUI framework used by Flux Launcher CN |
| [look](https://github.com/kunkka19xx/look) | Reference for the Smooth Caret interaction in the search field |
| [Windows Acrylic material](https://learn.microsoft.com/en-us/windows/apps/design/style/acrylic) | Reference for the Windows 11 Acrylic/DWM backdrop used by Flux Launcher CN; Flux uses Acrylic rather than Mica |

[1]: https://github.com/Flow-Launcher/Flow.Launcher/issues/2940 "Flow Launcher memory usage discussion"
[2]: https://github.com/Flow-Launcher/Flow.Launcher/blob/dev/README.md "Flow Launcher README"
[3]: https://github.com/matiassingers/awesome-readme "Awesome README examples"
[4]: https://github.com/banesullivan/README "README writing guidance"
[5]: https://www.voidtools.com/support/everything/ipc/ "Everything IPC documentation"
[6]: https://learn.microsoft.com/en-us/windows/apps/design/style/acrylic "Windows Acrylic material"
