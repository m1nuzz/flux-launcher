# 第三方许可与来源说明

本文件说明 Flux Launcher CN 分发中已识别的重要第三方代码来源。Flux Launcher CN 自有代码的许可见仓库根目录 [`LICENSE`](LICENSE)；本文件不替代各组件随附的许可文本，也不改变任何组件原有许可。

## Flux Launcher 上游基线

本仓库基于 [m1nuzz/flux-launcher](https://github.com/m1nuzz/flux-launcher) 在 MIT 许可时期的基线提交 `91e47eb`（2026-08-14）开发。该既有基线按其当时适用的 MIT 许可及版权声明使用；后续上游许可变更不应被解释为追溯撤销已授予的许可，也不构成本仓库复制后续非开源许可内容的授权。

本仓库自有及修改代码由根目录 MIT 许可覆盖，但第三方组件和另有声明的材料除外。上游及本地提交历史可用于追溯改动；提交作者或提交时间本身不构成独立创作或许可合规的证明。

## WindUI

- **组件：** 内嵌于 `vendor/windui/` 的 WindUI Rust GUI 库。
- **来源：** [huanfeng/wind-ui-rust](https://github.com/huanfeng/wind-ui-rust)；本地包版本声明为 `0.12.0`。
- **许可：** `MIT OR Apache-2.0`，由使用者按其中任一许可选择适用条款。
- **许可文本：** [`vendor/windui/LICENSE-MIT`](vendor/windui/LICENSE-MIT) 与 [`vendor/windui/LICENSE-APACHE`](vendor/windui/LICENSE-APACHE)。分发时两份文本均随安装包提供。
- **本地状态：** WindUI 源码在本仓库 vendor 快照中有本地修改；该状态不改变组件声明的许可，亦不表示所有 WindUI 代码均由 Flux Launcher CN 作者创作。

## Inno Setup 简体中文消息翻译

- **文件：** `packaging/installer/languages/ChineseSimplified.isl`。
- **来源：** [kira-96/Inno-Setup-Chinese-Simplified-Translation](https://github.com/kira-96/Inno-Setup-Chinese-Simplified-Translation)，固定至提交 `1ff90acc4ed4aee82b1cda43253243deee3daed4`（2026-08-19）。该项目标注 Inno Setup 6.5.0+，翻译维护者为 Zhenghan Yang（Kira）。
- **许可：** MIT；许可文本随仓库保存在 `packaging/installer/languages/LICENSE-ChineseSimplified-MIT.txt`，安装时复制到 `{app}/licenses/installer-language/`。
- **用途：** 仅作为 Inno Setup 安装向导简体中文消息资源，不是 Flux Launcher CN 应用 UI 翻译。

## 其他依赖

Rust 依赖的许可及版本以各依赖包自身的声明和 `Cargo.lock` 为准。新增或替换依赖时，应先核对其许可、版权/署名要求及再分发条件，并在必要时更新本文件和安装包中的许可材料。此处不将根目录 MIT 许可扩展到依赖树中的第三方代码。当前文件明确列出 WindUI，但**不是一份已经穷举并核验完整 Cargo 直接及传递依赖的许可清单**；在发布前应按实际构建/分发依赖图核对是否还需附加声明或许可文本。

## 上游变更与代码参考规则

跟踪上游缺陷修复或新功能时，先记录并检查被参考提交/版本的许可。若来源采用非开源许可，或许可不允许复制、修改或再分发，不得复制或移植其代码/补丁；应先向用户询问可复现的问题或明确的功能需求，再围绕确认后的行为独立设计实现。来源许可或独立实现边界不明确时，暂停并先澄清，不得把“参考后重写”当作规避许可的理由。
