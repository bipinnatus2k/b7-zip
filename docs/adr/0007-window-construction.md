# ADR-0007 开窗入口：主窗口手动构造与子窗口 hosted 缝

- 状态：accepted（2026-11-12，2026-11 规范审计裁决 Q5/Q7；2026-11-14 增补决定 6 子窗口窗型）
- 修订：重写 mandate §4 D2 的适用范围；D2 原文本“所有窗口必须经 `gpui_kit::open_window`”不再逐字执行。2026-11-14：子窗口默认平台模态 + 标题去重 + 统一 Dialog 部件构造窗体。
- 起因：D2 原先只豁免 `app/src/main.rs` 的致命错误路径，但实现中 `executor` 的主窗口（`executor/src/main.rs`）和设置子窗口（`crates/workspace/src/app_host.rs`）都用裸 `cx.open_window`。审计复核确认：executor 作为独立二进制的唯一窗口有手动构造的正当性；设置窗口则是逃避 hosted 缝的违规。

## 决定

1. **app 的窗口**继续经 workspace open flow（`workspace::open_*`、`AppHost`）打开。
2. **每个二进制的“外壳主窗口”** 可以手动 `cx.open_window` 构造，但必须自行完成 `gpui_kit::init`/`ely_core::init` 之后的 base root 与主题挂载。`executor` 的首个窗口登记为这种形态。
3. **一切子窗口**（对话框、设置、关于、hosted 面板、预览/任务窗口）必须走项目的 hosted 缝（`cx.open_hosted*`，其内部经 `gpui_kit::open_window`）；不得裸 `cx.open_window`。
4. **例外清单**只有两类：`app/src/main.rs` 的启动致命错误路径（既有豁免）；各二进制的**外壳主窗口**。新增例外必须写进 mandate §4 D2 与本节。
5. 设置窗口按 (3) 改为 `cx.open_hosted_with(HostedOptions::new("设置", …), SettingsPanel::view(cx))`，与 About 同构（P1 实施）。
6. **子窗口窗型**（2026-11-14 增补）：hosted 缝默认以 `WindowKind::Dialog` 开窗——平台层模态（Windows 下 `EnableWindow(parent, false)` 至对话框销毁），同时按标题去重：同题窗口已开时聚焦之，不再开第二个；`HostedOptions::non_modal()` 显式退出模态，供面板/查看器类子窗口（任务、属性、变更列表、注释、设置）。窗体内容统一经 `ui::components::HostedDialog` 框架构造（description / 可滚动 body / footer 三段式；间距与滚动 owner 由框架单点收敛）；框架不渲染 `DialogTitle`——窗口自己的标题栏已承载标题，再渲染一层是视觉语义重复；**不**嵌入 gpui_kit `Dialog` 根组件（那是 Root 的窗口内遮罩层设施，形态与独立窗口不同）。不可缩放窗口不显示最小化/最大化按钮（`HostedOptions` 非 resizable 时 `is_minimizable` 置否，chrome 换用无 min/max 的固定条）。

## 后果

- `workspace/src/app_host.rs` 的设置窗口在 P1 移除裸 `open_window` 与手工 `Root::new`。
- `executor` 主窗口在 P1 补齐 base root/主题（或显式记录它只依赖 gpui-kit 的 widget 而不需要 Root）。
- 未来新增二进制时，“主窗口可手动、子窗口必须 hosted”不再逐案裁决。
- 子窗口默认模态 + 去重后，对话框类入口（密码、解压、新建压缩包、关于）不再可能叠开第二份；面板类入口（任务、属性、变更列表、注释、设置）用 `non_modal()`，重复触发聚焦既有窗口。
- `HostedDialog` 框架收敛窗体样式后，新增子窗口只写内容与动作；改间距/滚动策略只动框架一处。
