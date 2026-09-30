# Bit7zFM 路线图

持久规划文档。P0–P7 阶段已全部完成（2026-09-16 ~ 09-18，细节见 git log）；本文记录后续功能方向，作为排期与实现的依据。待办部分由用户于 2026-09-20 逐条指定。

## 已完成阶段

| 阶段 | 内容 | 完成时间 |
| ---- | ---- | ---- |
| P0 | workspace / executor / windows_shell_extension 编译修复，app_action 重写为应用自身动作 | 2026-09-16 |
| P1 | ArchiveWorkspace 面板、MultiWorkspace 接入 multi-workspace-core、ArchiveExplorer 重建、全局注册表 | 2026-09-16 |
| P2 | Overlay 条目级暂存（staged 集合）、修改区 UI、Rename 对话框 | 2026-09-17 |
| P3 | `compare` crate（树/内容 diff）、DiffPanel、跨工程比较 | 2026-09-17 ~ 18 |
| P4 | ProgressPanel（总进度/统计/暂停/后台/取消）、托盘、覆盖冲突处理、加密归档支持 | 2026-09-18 |
| P5 | explorer-menu（Win11 稀疏 MSIX `IExplorerCommand`）、task::launch、CLI 注册/卸载 | 2026-09-18 |
| P6 | settings crate、Sentry opt-in 上报、DevTools 面板 | 2026-09-18 |
| P7 | Explorer 右键菜单、动作词汇表、Checksum GUI、托盘进度联动、拖入、最近打开、属性对话框、侧边栏目录树 + 归档注释、guise TableView 移植（列宽/排序/显隐/重排） | 2026-09-18 ~ 19 |
| P8 | 2026-09-20 待办清单全部落地（见下），含 Test 进度核实、面包屑、侧边栏注释 Tab、全属性列、窗口布局重排、预览栏、后台通知联动、解压配置窗口、新建压缩文件两模式、change list 重构 | 2026-09-20 |

期间另修复平台级问题：Windows 主线程栈溢出（`/STACK`）、引擎测试跨进程并发互踩（文件锁）、rfd 同步对话框重入崩溃（全面改异步）、解压进度恒 0（改文件级累计）、gpui div block 高度塌陷等。

## 待办功能方向（2026-09-20 全部完成）

> 2026-09-20 用户指定，当日全部实现并逐项提交（P8）。各项落点：

### A. 归档编辑模型 ✅ 2026-09-20

- **新建压缩文件（两种模式）**（81bb7405、271749f9）
  - 选择文件夹模式：应用菜单/首页「New Archive…」对话框——源文件夹（异步 Browse）、目标路径、7z/zip、可选密码与头加密，走 `JobSpec::Compress`。
  - 工作区模式：「New Workspace」空白文档（`ArchiveSession::open_blank`），添加/重命名/删除即编辑，Export 对话框从工作目录生成清单经 `ArchiveEngine::compress_items`（新增）写出；可选保留符号链接；编辑状态可保存为 JSON 工作区记录（`WorkspaceEditRecord`）并二次打开（缺失条目跳过并提示）。
- **修改模式重构（change list）**（954d4e87）
  - 弃用条目级暂存：`Overlay` 移除 staged 集合，`commit` 一次写入整个 `Changeset`；每行自带 Discard（`Overlay::discard_one` + `ArchiveSession::discard_change`，后台恢复工作目录）。
  - 与工作区模式共用同一套 change list，两种新建模式统一到同一编辑模型。
  - 推翻 2026-09-16「条目级暂存」决策，本条为准。

### B. 窗口布局重排 ✅ 2026-09-20

- **标题栏**（0d739970）：`TitleBar::window_options()` 隐藏系统标题栏，内置标题栏右侧新增应用菜单按钮（Open Archive / New Archive / New Workspace / Open Workspace Record / DevTools / Settings / Quit）。
- **工具栏**（0d739970）：`ArchiveWorkspace::render_toolbar` 移到窗口壳内、标题栏之下，内容随激活中央 tab 的文档类型切换（无文档则整行不显示）。
- **状态栏合并**（99f79ed3）：tab 内 24px 状态行删除，窗口状态栏左半区显示焦点 workspace 的状态行（显式消息加圆点强调，否则条目/选择摘要），MultiWorkspace 观察 workspace 变化自动重绘。
- **底栏控显按钮**（99f79ed3）：三个 dock 显隐按钮统一移至状态栏右侧，tab 底栏其余控件随状态行一并删除。

### C. 浏览与展示 ✅ 2026-09-20

- **当前目录导航**（85d2a783）：工具栏路径改为 gpui-kit `Breadcrumb`，根与任一级均可点击跳转。
- **侧边栏 Tab**（b009d54a）：工具面板组 tab 固定（不可拖拽/放置/关闭/右键菜单）；Outline 占位 Tab 移除，改为 Comment Tab（`Panel::visible` 控制，仅归档有注释时显示）。
- **Explorer 列扩展**（029fd761）：list() 补接 comment/user/group/hardlink 的 FFI 读取并入 VFS 属性；表格新增 Created/Accessed/Host OS/User/Group/Posix/Hardlink/Comment/Extension 列，追加在规范序末尾保持列身份稳定；七个逐列 toggle 动作合并为一个 `ToggleColumn(ColumnKind)`。
- **预览栏**（2f84f984）：Output 底栏改为 Preview 面板——图片 ≤5 MB（`image` 解码渲染）、文本 ≤500 KB；只读内存（extract-to-buffer）；LRU 10 条；后台加载 + loading 态；选择变化作废在途加载。注册名保持 `OutputPanel`，旧布局无缝迁移。

### D. 作业与系统集成 ✅ 2026-09-20

- **进度最小化联动**（6884ed08）：Background 按钮最小化窗口的同时经 `show_system_notification` 发系统通知（带 Restore 动作，激活即还原窗口）；托盘 tooltip 持续镜像进度；后台任务落地后追加完成/失败通知。
- **解压配置窗口**（f3296af3）：解压先弹配置对话框——目标目录（默认归档所在目录、异步 Browse）、覆盖策略四项（Ask/Overwrite/Skip/AutoRename）、可选密码（覆盖已存密码）、选择区/整个归档；OK 经既有 TaskRunner 链路执行。
- **Test 进度**：核实为已完整接通（runner Test 分支将 progress/file 回调传入 `TestOptions`，GUI 经 ProgressPanel 以 "Testing …" 标题显示），非回归；`progress_flow::test_emits_progress_events` 固化该链路，全绿。

## 待办功能方向（2026-09-30 起）

### 设置系统与面板（ADR-0001）

- **设置架构已重构**（2026-09-30）：KV 键树 + `keys!` 宏声明 + inventory 自注册 + KV 形 `SettingsBackend`（详见 `docs/adr/0001-settings-kv-store.md`）；首批键 telemetry/general/recents 已接线，旧扁平 settings.json 直接作废。
- **设置面板**（2026-09-30 完成）：数据驱动——gpui-component `setting` 框架（侧栏页/搜索/逐项重置）由键注册表生成，加键不改 UI 代码；store 增加注册表泛化的路径 API（`value_at`/`set_at`/`reset_at`）；宏新增 `#[variants]`（枚举键下拉）与组级 `, state` 标记（应用状态不进面板）；`ToggleSettings` 由 AppHost 以模态浮层承接（菜单/`ctrl-,`/状态栏齿轮三入口），状态栏的窗口模式临时切换按钮由面板接管（其 key 已可在面板中改）。
- **PaneConfig 接入**（Phase 2，2026-09-30 完成）：叶子值层拆出 gpui-free 的 `settings_leaf` crate（`KvLeaf` trait + 白名单 + 宏，框架无关 crate 可直接依赖）；workspace_core 的 `BottomDockLayout`/`ActivateOnClose`/`CloseWindowWhenNoItems`/`DockPosition` 加 serde + KvLeaf（`PaneConfig` 本体保持纯值）；`workspace_zed` 声明 workspace 键组（12 键，`max_tabs` 用 Option 三态表达"不限"、`resize_all_panels_in_dock` 走 `Json<T>` 编码叶子）；`SettingsBridge` 改为从键装配 `PaneConfig`（默认装配结果 = `PaneConfig::default`，行为中性），`AppHost` 经 `Window::observe_global` 把变更推入本窗口 workspace（`Pane::settings_changed` 镜像）；`MockSettingsStore` 删除。

## 实施提示

- 耦合关系：「新建压缩文件」↔「change list 重构」需统一编辑模型；「标题栏」↔「工具栏」、「状态栏合并」↔「控显按钮」宜一批实施；预览栏依赖后台任务模式 + LRU；侧边栏注释可复用现有 `archive_comment` FFI 链路。
- GPUI 相关铁律（open_dialog 须在活动窗口上下文调用、面板删除自身须 defer、新 Global 必须在 init 注册等）与各阶段踩坑记录沉淀在开发记忆与 `.agents/skills/` 中，动工前先过一遍。
