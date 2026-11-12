# ADR-0007 开窗入口：主窗口手动构造与子窗口 hosted 缝

- 状态：accepted（2026-11-12，2026-11 规范审计裁决 Q5/Q7）
- 修订：重写 mandate §4 D2 的适用范围；D2 原文本“所有窗口必须经 `gpui_kit::open_window`”不再逐字执行。
- 起因：D2 原先只豁免 `app/src/main.rs` 的致命错误路径，但实现中 `executor` 的主窗口（`executor/src/main.rs`）和设置子窗口（`crates/workspace/src/app_host.rs`）都用裸 `cx.open_window`。审计复核确认：executor 作为独立二进制的唯一窗口有手动构造的正当性；设置窗口则是逃避 hosted 缝的违规。

## 决定

1. **app 的窗口**继续经 workspace open flow（`workspace::open_*`、`AppHost`）打开。
2. **每个二进制的“外壳主窗口”** 可以手动 `cx.open_window` 构造，但必须自行完成 `gpui_kit::init`/`ely_core::init` 之后的 base root 与主题挂载。`executor` 的首个窗口登记为这种形态。
3. **一切子窗口**（对话框、设置、关于、hosted 面板、预览/任务窗口）必须走项目的 hosted 缝（`cx.open_hosted*`，其内部经 `gpui_kit::open_window`）；不得裸 `cx.open_window`。
4. **例外清单**只有两类：`app/src/main.rs` 的启动致命错误路径（既有豁免）；各二进制的**外壳主窗口**。新增例外必须写进 mandate §4 D2 与本节。
5. 设置窗口按 (3) 改为 `cx.open_hosted_with(HostedOptions::new("设置", …), SettingsPanel::view(cx))`，与 About 同构（P1 实施）。

## 后果

- `workspace/src/app_host.rs` 的设置窗口在 P1 移除裸 `open_window` 与手工 `Root::new`。
- `executor` 主窗口在 P1 补齐 base root/主题（或显式记录它只依赖 gpui-kit 的 widget 而不需要 Root）。
- 未来新增二进制时，“主窗口可手动、子窗口必须 hosted”不再逐案裁决。
