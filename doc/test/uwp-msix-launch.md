# MSIX 应用启动验证

Windows 视觉 smoke workflow 提供 `translucent_tb_launch_smoke` 输入。启用后，runner 从 winget 安装 TranslucentTB，读取已注册的 AUMID 和包清单中的可执行文件名。`capture-mica.ps1` 会在当前用户 Start Menu 建立一个临时快捷方式，目标是 `explorer.exe shell:AppsFolder\<AUMID>`，用搜索框和 Enter 验证 packaged app 激活：

1. Flux 搜索结果包含与 AUMID 对应的应用快捷方式；
2. 测试前目标进程未运行；
3. 对 Flux 搜索框发送 Enter 后，出现新的包进程；
4. 启动器按既有行为隐藏，并保留 launch trace 作为失败证据。

同一脚本 smoke 可用于其他已安装的 MSIX 应用：传入 `PackagedAppQuery`、`PackagedAppUserModelId` 和 `PackagedAppProcessName`。应用必须注册到当前用户的 Start Apps，目标进程应在测试前退出。脚本会在退出时移除自己的临时快捷方式目录。

本机 Calculator 验证示例：

```text
pwsh -NoProfile -NonInteractive -File scripts/capture-mica.ps1 -Executable ./target/x86_64-pc-windows-msvc/release/flux-launcher.exe -OutputDirectory <artifact-dir> -PackagedAppLaunchSmoke -PackagedAppQuery Calculator -PackagedAppUserModelId Microsoft.WindowsCalculator_8wekyb3d8bbwe!App -PackagedAppProcessName CalculatorApp
```

运行完整视觉 workflow：

```text
gh workflow run windows-visual-smoke.yml --ref <已推送分支> -f translucent_tb_launch_smoke=true
```

本机未安装 TranslucentTB 时，不能完成本地真实应用启动验证。远程验证依赖 Windows runner 能通过 winget 安装该包并注册 Start Apps；若包安装、注册或启动失败，workflow 日志和 `mica-smoke` artifact 提供诊断信息。

## 远程验证结果

2026-12-30，Windows 视觉 smoke workflow run [52656906328](https://github.com/lvxingqi/flux-launcher-cn/actions/runs/52656906328) 在 `fix/uwp-shell-launch` 上通过，验证提交为 `99353f163ae80dbc1a26867517a473f9d3dbb22e`。runner 安装 `CharlesMilette.TranslucentTB`，注册 AUMID `28017CharlesMilette.TranslucentTB_v826wp6bftszj!TranslucentTB`；Flux 搜索命中临时 `.lnk` 后发送 Enter，检测到新建 TranslucentTB 进程。`mica-smoke` artifact 已上传。该提交的 CI run [52656934966](https://github.com/lvxingqi/flux-launcher-cn/actions/runs/52656934966) 也通过。
