# MSIX 应用启动验证

Windows 视觉 smoke workflow 提供 `translucent_tb_launch_smoke` 输入。启用后，runner 从 winget 安装 TranslucentTB 并读取其 AUMID。Flux 枚举 Windows `shell:AppsFolder` namespace，把 MSIX 应用加入应用目录，结果目标为 `shell:AppsFolder\<AUMID>`；Enter 通过 `IApplicationActivationManager::ActivateApplication` 激活应用，不直接执行 `WindowsApps` 内的包路径。

1. Flux 应用目录返回与安装 AUMID 对应的 AppsFolder 结果；
2. 测试前目标进程未运行；
3. 对 Flux 搜索框发送 Enter 后，出现新的包进程；
4. 启动器按既有行为隐藏，并保留 launch trace 作为失败证据。

同一脚本 smoke 可用于其他已安装的 MSIX 应用：传入 `PackagedAppQuery`、`PackagedAppUserModelId` 和 `PackagedAppProcessName`。应用必须注册到当前用户的 Start Apps，目标进程应在测试前退出。测试断言搜索结果目标精确匹配 AUMID 激活目标，然后从 Flux 按 Enter 并确认出现新进程。

本地 Windows 机器未安装 TranslucentTB，因此用已安装且初始未运行的 Calculator MSIX 验证通用流程。`Microsoft.WindowsCalculator_8wekyb3d8bbwe!App` 从 Flux 生产 AppsFolder catalog 返回，结果目标为 `shell:AppsFolder\Microsoft.WindowsCalculator_8wekyb3d8bbwe!App`；Enter 后观测到新 `CalculatorApp` 进程，启动器隐藏和恢复断言通过。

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

早期 run [52663076926](https://github.com/lvxingqi/flux-launcher-cn/actions/runs/52663076926) 只验证了合成 `.lnk` 中转到 `explorer.exe shell:AppsFolder\<AUMID>` 的启动路径，不能代表真实应用目录。

2026-12-30，Windows 视觉 smoke run [52669448906](https://github.com/lvxingqi/flux-launcher-cn/actions/runs/52669448906) 在提交 `d0cb921ea089c51b327fcd90992ae3b169498f22` 上通过。runner 安装 TranslucentTB 并注册 AUMID `28017CharlesMilette.TranslucentTB_v826wp6bftszj!TranslucentTB`；Flux AppsFolder 目录返回目标 `shell:AppsFolder\<AUMID>`，按 Enter 后检测到新进程 PID `8296`，launcher 随后恢复。`mica-smoke` artifact 已上传。CI run [52669438791](https://github.com/lvxingqi/flux-launcher-cn/actions/runs/52669438791) 也通过。
