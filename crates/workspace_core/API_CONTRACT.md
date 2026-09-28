# workspace → workspace_core 拆分：公开 API 清单与归属映射

> 本清单基于 commit `a405fb91d5`，行号随代码演进会漂移。
> 证据格式：`文件:行号`（相对 `crates/workspace/src/`）。清单为全量扫描（grep `pub use|pub mod|pub struct|pub enum|pub trait|pub fn|pub const|actions!|impl EventEmitter` + 逐处上下文核实），非抽样。
> 测试专用项（`#[cfg(test)]` 内的 `mod tests`、`init_test` at workspace.rs:19257 等）不计入公开 API；`#[cfg(any(test, feature = "test-support"))]` 门控项单独标注 **[TS]**。

## 归属标签图例

| 标签 | 含义 |
|---|---|
| CORE | 迁入 workspace_core（gpui+collections/util/theme 依赖面） |
| SQL | 迁入 workspace-sqlite（布局序列化 SQLite 实现） |
| COLLAB | 迁入 workspace-collab（协作/跟随/通话） |
| OPEN | 迁入 workspace-zed 的 open_new/open_paths/new_local/restore 一族 |
| SETTINGS | 迁入 workspace-zed 或下沉 settings 相关（workspace_settings.rs） |
| ZED | 迁入 workspace-zed（AppState/通知 markdown/welcome/security_modal/telemetry 等） |
| ADAPTER | 迁入 workspace-project（ProjectPath/Entity\<Project\>/WorktreeId 等 project 类型的适配实现） |
| FACADE | 旧 `workspace` crate 保留为门面，re-export |
| DROP | 模块私有/仅 crate 内使用，不进入新公开 API（pub(crate) 或私有 mod 中的 pub） |
| TBD | 归属有歧义，附原因 |

## 0. 汇总表（各归属层公开项数量）

统计口径（详见 §7）：trait 按类型计 1 项（其方法签名在 §4 完整展开）；`impl Workspace`/`impl Pane`/`Dock`/`MultiWorkspace`/`WorkspaceDb` 的公开方法逐个计数；外部 crate 的纯 re-export 名称计 1 次（与 §3 内部定义不重复计）；`#[cfg(test)]` 项不计，`[TS]`（test-support）项计入所在层；`pub(crate)` 统一计入 DROP。数量为逐条人工点数的结果，误差约 ±5%。

| 归属层 | 条目数 | 说明 |
|---|---:|---|
| CORE | ≈501 | workspace.rs 类型/方法 ~176、pane.rs ~145、dock.rs ~37、multi_workspace.rs ~48、notifications.rs ~18、其余散落 |
| SQL | ≈57 | persistence.rs（含 §6 WorkspaceDb 14 个 pub 方法）、persistence/model.rs、history_manager.rs |
| COLLAB | ≈49 | workspace.rs 协作类型/方法、Followable* trait 族、shared_screen.rs、pane_group LeaderDecoration |
| OPEN | ≈21 | open_new/open_paths/restore 一族、OpenOptions/OpenResult/OpenMode |
| SETTINGS | ≈27 | workspace_settings.rs 本地定义 8 + settings crate re-export 名 15 + ItemSettings/HideStatusItem 等 |
| ZED | ≈56 | AppState/init/tasks/welcome/security_modal/theme_preview/markdown 通知 |
| ADAPTER | ≈74 | Entity\<Project\>/ProjectPath/ProjectGroupKey 签名点：Workspace worktree/open-path 方法 ~35、project_group 方法族 ~17 |
| FACADE | ≈3 | PathList/SerializedPathList/`pub use ui` 纯二次导出 |
| DROP（内部） | ≈54 | pub(crate) 方法与常量、各 `mod test` [TS]、私有 mod 内 pub |
| TBD | ≈27 | 逐条标注于各节，归并为 §9 的 12 个决策点 |
| **总计** | **≈869** | 全量扫描，非抽样 |

---

## 1. 模块声明与 re-export（`pub use`）

### 1.1 根模块 workspace.rs 的 `pub mod` 声明

| 模块 | 证据 | 目标归属 | 备注 |
|---|---|---|---|
| `pub mod active_file_name` | workspace.rs:1 | CORE | 状态栏活动文件名视图 |
| `pub mod dock` | workspace.rs:2 | CORE | Dock/Panel/PanelHandle |
| `pub mod history_manager` | workspace.rs:3 | SQL | 依赖 WorkspaceDb 持久化导航历史 |
| `pub mod invalid_item_view` | workspace.rs:4 | CORE | 损坏项占位视图 |
| `pub mod item` | workspace.rs:5 | CORE（含 ADAPTER/COLLAB/SQL 混合成员，见 §2/§4） | Item trait 族是核心契约 |
| `pub mod notifications` | workspace.rs:10 | ZED | 计划将 markdown 通知归 workspace-zed；trait 部分可留 CORE（TBD） |
| `pub mod pane` | workspace.rs:11 | CORE | Pane |
| `pub mod pane_group` | workspace.rs:12 | CORE | PaneGroup（PaneRenderContext 泄漏 project/collab 类型，见 §10） |
| `pub mod path_list`（re-export util::path_list） | workspace.rs:13-15 | FACADE | 纯 re-export |
| `pub mod path_link` | workspace.rs:16 | CORE | 纯路径解析策略；resolve_open_target 内部读 worktree（TBD） |
| `pub mod searchable` | workspace.rs:18 | CORE | SearchableItem trait 族 |
| `pub mod security_modal` | workspace.rs:19 | ZED | 计划归 workspace-zed；其 new 签名用 WorktreeStore/RemoteHostLocation（project 类型）→ 实际更偏 ADAPTER/ZED 混合 |
| `pub mod shared_screen` | workspace.rs:20 | COLLAB | PeerId/User |
| `pub mod focus_follows_mouse` | workspace.rs:22 | CORE | 只依赖 gpui + workspace_settings::FocusFollowsMouse（SETTINGS 结构体，TBD 依赖点） |
| `pub mod tasks` | workspace.rs:24 | ZED | task/debugger 依赖 |
| `pub mod welcome` | workspace.rs:28 | ZED | 计划归 workspace-zed |
| `pub mod workspace_error` | workspace.rs:29 | CORE | 纯错误展示协议（PortalError 提及 dev server，属 CORE 语义） |
| 私有 mod：`modal_layer`(6)、`multi_workspace`(7)、`status_bar`(23)、`theme_preview`(25)、`toast_layer`(26)、`toolbar`(27)、`workspace_settings`(30)、`persistence`(17) | workspace.rs:6-30 | 各见 §3 | 经根 re-export 暴露 |

### 1.2 根模块 `pub use`（FACADE re-export，逐项）

| re-export 名 | 证据 | 来源 | 目标归属 |
|---|---|---|---|
| `SharedScreen` | workspace.rs:21 | shared_screen.rs | COLLAB |
| `dock::Panel` | workspace.rs:32 | dock.rs:36 | CORE |
| `multi_workspace::{CloseWorkspaceSidebar, DraggedSidebar, FocusWorkspaceSidebar, MoveProjectDown, MoveProjectToNewWindow, MoveProjectUp, NextProject, NextThread, PreviousProject, PreviousThread, ProjectGroup, ProjectGroupKey, RemovalIntent, SerializedProjectGroupState, Sidebar, SidebarEvent, SidebarHandle, SidebarRenderState, SidebarSide, ToggleWorkspaceSidebar, sidebar_side_context_menu, MultiWorkspace, MultiWorkspaceEvent}`（23 项） | workspace.rs:33-39 | multi_workspace.rs（ProjectGroupKey←project crate，SidebarSide←settings crate） | CORE（`sidebar_side_context_menu` 为 TBD：内部用 agent_settings + telemetry，workspace.rs 计划把它排除在 CORE 依赖面外） |
| `PathList, SerializedPathList` | workspace.rs:40 | util::path_list | FACADE |
| `RemoteConnectionIdentity, remote_connection_identity, same_remote_connection_identity` | workspace.rs:41-43 | remote crate | ZED（远端连接语义，workspace_core 不应依赖 remote） |
| `ToastAction, ToastLayer, ToastView` | workspace.rs:44 | toast_layer.rs | CORE |
| `history_manager::*`（glob） | workspace.rs:72 | history_manager.rs | SQL |
| `item::{FollowableItem, FollowableItemHandle, Item, ItemHandle, ItemSettings, PreviewTabsSettings, ProjectItem, SerializableItem, SerializableItemHandle, WeakItemHandle}`（10 项） | workspace.rs:73-76 | item.rs | Item/ItemHandle/WeakItemHandle/SerializableItem(+Handle)→CORE；FollowableItem(+Handle)→COLLAB；ProjectItem→ADAPTER；ItemSettings/PreviewTabsSettings→SETTINGS |
| `modal_layer::*`（glob：DismissDecision, ModalView, ActiveModal, ModalLayer, register_reopenable_picker, deregister_reopenable_picker） | workspace.rs:79 | modal_layer.rs | CORE |
| `pane::*`（glob，见 §3.2） | workspace.rs:85 | pane.rs | CORE（少量方法 ADAPTER 化） |
| `pane_group::{ActivePaneDecorator, HANDLE_HITBOX_SIZE, Member, PaneAxis, PaneGroup, PaneRenderContext, SplitDirection}`（7 项） | workspace.rs:86-89 | pane_group.rs | CORE（PaneRenderContext/ActivePaneDecorator 为 TBD：字段含 Entity\<Project\>/CollaboratorId/AnyActiveCall/AppState） |
| `persistence::{RecentWorkspace, WorkspaceDb, delete_unloaded_items, model::{DockData, DockStructure, ItemId, MultiWorkspaceState, SerializedMultiWorkspace, SerializedProjectGroup, SerializedWorkspaceLocation, SessionWorkspace}, read_serialized_multi_workspaces}`（12 项） | workspace.rs:90-97 | persistence.rs | SQL |
| `status_bar::{HideStatusItem, StatusItemView, add_hide_button_entry}`（3 项） | workspace.rs:127 | status_bar.rs | CORE（HideStatusItem 闭包携带 SettingsContent → SETTINGS/TBD） |
| `toolbar::{PaneSearchBarCallbacks, Toolbar, ToolbarItemEvent, ToolbarItemLocation, ToolbarItemView}`（5 项） | workspace.rs:148-150 | toolbar.rs | CORE（PaneSearchBarCallbacks 字段含 `Arc<LanguageRegistry>`→TBD：language 依赖） |
| `pub use ui;`（整个 ui crate 二次导出） | workspace.rs:151 | ui crate | FACADE（CORE 可保留，workspace 计划依赖 ui via theme？theme 依赖 ui，可接受） |
| `workspace_settings::{AccessibleMode, AutosaveSetting, BottomDockLayout, EncodingDisplayOptions, FocusFollowsMouse, RestoreOnStartupBehavior, StatusBarSettings, TabBarSettings, WorkspaceSettings, closing_last_window_quits_app, observe_accessible_mode}`（11 项） | workspace.rs:161-165 | workspace_settings.rs→settings crate | SETTINGS |

### 1.3 子模块内的 `pub use`

| re-export | 证据 | 来源 | 目标归属 |
|---|---|---|---|
| `pub use proto::PanelId` | dock.rs:34 | client::proto | COLLAB（CORE 的 Dock 需去掉此 re-export；panel_index_for_proto_id 属 collab 面） |
| `pub use language::HighlightedText` | item.rs:19 | language crate | TBD（breadcrumbs 依赖 language 类型；拆分后或需 CORE 引入 language 或用抽象替代） |
| `pub use settings::{ActivateOnClose, ClosePosition, RegisterSetting, Settings, SettingsLocation, ShowCloseButton, ShowDiagnostics}`（7 项） | item.rs:21-24 | settings crate | SETTINGS / FACADE |
| `pub use project::ProjectGroupKey` | multi_workspace.rs:9 | project crate | ADAPTER（计划中 WorkspacePath 抽象的核心替换点） |
| `pub use settings::SidebarSide` | multi_workspace.rs:13 | settings crate | SETTINGS |
| `pub use settings::{AutosaveSetting, BottomDockLayout, EncodingDisplayOptions, InactiveOpacity, PaneSplitDirectionHorizontal, PaneSplitDirectionVertical, RegisterSetting, RestoreOnStartupBehavior, Settings}`（9 项） | workspace_settings.rs:7-11 | settings crate | SETTINGS / FACADE（InactiveOpacity 与两个 PaneSplitDirection 未在根 re-export，仅模块级暴露） |
| `path_list { pub use util::path_list::{PathList, SerializedPathList} }` | workspace.rs:13-15 | util crate | FACADE |

---

## 2. 常量

| 项 | 证据 | 归属 |
|---|---|---|
| `pub const SERIALIZATION_THROTTLE_TIME: Duration` | workspace.rs:177 | SQL |
| `pub const MAX_RECENT_SELECTIONS: usize` | workspace.rs:178 | CORE |
| `pub const LEADER_UPDATE_THROTTLE: Duration` | item.rs:37 | COLLAB |
| `pub const HANDLE_HITBOX_SIZE: f32` | pane_group.rs:22 | CORE |

---

## 3. 公开类型与公开方法清单（按文件/类型分组）

方法行格式：`名称 @行号`；关键函数附签名摘要。所有 impl `Pane`/`Workspace` 公开方法逐个列出。

### 3.1 workspace.rs — 根类型

**traits**

| 类型 | 证据 | 关键签名 | 归属 | 备注 |
|---|---|---|---|---|
| `pub trait TerminalProvider` | workspace.rs:328 | `fn spawn(&self, task: SpawnInTerminal, &mut Window, &mut App) -> Task<Option<Result<ExitStatus>>>` | ZED | 依赖 task crate |
| `pub trait DebuggerProvider` | workspace.rs:337 | `start_session(DebugScenario, SharedTaskContext, Option<Entity<Buffer>>, Option<WorktreeId>, ...)`, `spawn_task_or_modal`, `task_scheduled`, `debug_scenario_scheduled`, `debug_scenario_scheduled_last`, `active_thread_state` | ZED | WorktreeId → 若下沉 CORE 需抽象化（TBD） |
| `pub trait AnyActiveCall` | workspace.rs:9112 | 21 个方法，签名含 `ChannelId/PeerId/proto/Entity<Project>/SharedScreen`（9113-9151） | COLLAB | 计划明确：GlobalAnyActiveCall 桥接 |
| `pub trait ItemHandle`（定义在 item.rs） | 见 §4 | | CORE | |
| `pub trait WorkspaceHandle` | workspace.rs:10203 | `fn file_project_paths(&self, cx: &App) -> Vec<ProjectPath>`；impl for Entity\<Workspace\> @10207 | ADAPTER | 唯一方法直接返回 Vec\<ProjectPath\> |

**struct / enum**

| 类型 | 证据 | 归属 | 备注 |
|---|---|---|---|
| `pub struct Open`（Action, derive） | workspace.rs:367 | OPEN | 打开路径 action，含 paths/new_window 字段 |
| `pub struct ActivatePane(pub usize)`（Action） | workspace.rs:508 | CORE | |
| `pub struct MoveItemToPane`（Action） | workspace.rs:514 | CORE | |
| `pub struct MoveItemToPaneInDirection`（Action） | workspace.rs:531 | CORE | |
| `pub struct NewFileSplit(pub SplitDirection)`（Action） | workspace.rs:544 | CORE | |
| `pub struct SaveAll`（Action） | workspace.rs:554 | CORE | |
| `pub struct Save`（Action） | workspace.rs:563 | ADAPTER | 字段含 ProjectPath 类目标（保存活动项经由 project） |
| `pub struct FocusCenterPane`（Action） | workspace.rs:571 | CORE | |
| `pub struct CloseAllItemsAndPanes`（Action） | workspace.rs:577 | CORE | |
| `pub struct CloseInactiveTabsAndPanes`（Action） | workspace.rs:586 | CORE | |
| `pub struct CloseItemInAllPanes`（Action） | workspace.rs:595 | ADAPTER | 按 ProjectPath 关闭 |
| `pub struct SendKeystrokes(pub String)`（Action） | workspace.rs:605 | CORE | |
| `pub struct ToggleFileFinder`（Action） | workspace.rs:620 | ZED | file_finder 属应用层 |
| `pub struct NewCenterTerminal`（Action） | workspace.rs:631 | ZED | terminal provider |
| `pub struct NewTerminal`（Action） | workspace.rs:641 | ZED | 同上 |
| `pub struct IncreaseActiveDockSize`（Action） | workspace.rs:651 | CORE | |
| `pub struct DecreaseActiveDockSize`（Action） | workspace.rs:661 | CORE | |
| `pub struct IncreaseOpenDocksSize`（Action） | workspace.rs:671 | CORE | |
| `pub struct DecreaseOpenDocksSize`（Action） | workspace.rs:681 | CORE | |
| `pub enum CloseIntent { SaveAndClose, Close, LoadWorkspaceItems }` | workspace.rs:720 | CORE | |
| `pub struct Toast` + `new@738 / on_click@747 / autohide@756` | workspace.rs:730 | CORE | |
| `pub struct OpenTerminal`（Action） | workspace.rs:843 | ZED | |
| `pub struct WorkspaceId(i64)` + `from_i64@866`；impl Bind/Column @871-883，From\<WorkspaceId\> for i64 @884 | workspace.rs:863 | CORE | 定义在 core 但 sqlez Bind/Column impl 属 SQL（拆分：类型留 CORE，trait impl 移到 workspace-sqlite） |
| `pub struct AppState`（字段 languages/client/user_store/workspace_store/fs/build_window_options/node_runtime/session） | workspace.rs:1332 | ZED | 计划明确归 workspace-zed |
| `pub struct ActiveWorktreeCreation` | workspace.rs:1350 | CORE | 标题栏状态 |
| `pub struct PreviousWorktreeState`（实际名 `PreviousWorkspaceState`） | workspace.rs:1357 | CORE | 字段用 DockStructure（SQL 类型）→ TBD |
| `pub struct WorkspaceStore` | workspace.rs:1364 | COLLAB | 持有 `Arc<Client>`，注册 proto::Follow 处理 |
| `pub enum CollaboratorId { PeerId(PeerId), Agent }` | workspace.rs:1371 | COLLAB | 但被 ViewId/FollowerState/PaneRenderContext/工作区骨架广泛引用 → CORE 需保留中性化版本（TBD，重点耦合点，见 §10） |
| `pub enum Event`（Workspace 事件，见 §5.1） | workspace.rs:1498 | CORE（含 COLLAB 变体） | |
| `pub enum OpenVisible` | workspace.rs:1530 | CORE | |
| `pub struct Workspace` | workspace.rs:1580 | CORE | 字段含 Entity\<Project\>/Arc\<Client\>/AppSession 间接（app_state）→ 拆分主体工作 |
| `pub struct ViewId { creator: CollaboratorId, id: u64 }` | workspace.rs:1662 | COLLAB | pub(crate) from_proto/to_proto @10175/10185 → DROP-internal+COLLAB |
| `pub struct FollowerState` | workspace.rs:1667 | COLLAB | |
| `pub enum AutoWatch { Off, Active{watched_peer}, Paused }` + `enabled@1682` | workspace.rs:1675 | COLLAB | |
| `pub enum OpenMode { NewWindow, Add, Activate }` | workspace.rs:1693 | OPEN | |
| `pub struct GlobalAnyActiveCall(pub Arc<dyn AnyActiveCall>)`（Global） | workspace.rs:9155 | COLLAB | pub(crate) global/try_global @9159/9163 |
| `pub enum ParticipantLocation` + `from_proto@9177` | workspace.rs:9170 | COLLAB | |
| `pub struct RemoteCollaborator`（user/peer_id/location/participant_index） | workspace.rs:9195 | COLLAB | |
| `pub enum ActiveCallEvent`（4 变体 @9202-9208） | workspace.rs:9202 | COLLAB | |
| `pub struct OpenChannelNotesById`（Action） | workspace.rs:10464 | COLLAB | |
| `pub enum WorkspaceMatching { None, MatchExact, MatchSubpaths, MatchSubdirectory }` | workspace.rs:10949 | CORE | 计划明确：纯策略留 CORE |
| `pub struct OpenOptions`（字段 @10967-10980） | workspace.rs:10967 | OPEN | |
| `pub struct OpenResult { window, workspace, opened_items }` | workspace.rs:11009 | OPEN | |
| `pub struct WorkspacePosition` | workspace.rs:12315 | OPEN | |
| `pub struct FollowableViewRegistry` + `register@1195 / from_state_proto@1210 / to_followable_view@1224` | workspace.rs:1179 | COLLAB | proto::view::Variant |

**顶层函数**

| 函数 | 证据 | 签名摘要 | 归属 |
|---|---|---|---|
| `open_file_permalink` | workspace.rs:763 | `(Entity<Project>, ProjectPath, WeakEntity<Workspace>, ...)` | ADAPTER |
| `copy_file_permalink` | workspace.rs:774 | 同上 | ADAPTER |
| `prompt_for_open_path_and_open` | workspace.rs:948 | `(workspace, Arc<AppState>, PathPromptOptions, bool, ...)` | OPEN |
| `init(app_state: Arc<AppState>, cx)` | workspace.rs:992 | 全局 action 注册 + app quit 钩子 | ZED |
| `register_project_item<I: ProjectItem>` | workspace.rs:1174 | | ADAPTER |
| `register_serializable_item<I: SerializableItem>` | workspace.rs:1309 | | SQL |
| `last_opened_workspace_location(db, fs)` | workspace.rs:10222 | | SQL/OPEN（TBD：纯 db 读，但服务于 open 流程） |
| `last_session_workspace_locations(db, session_id, ...)` | workspace.rs:10233 | 含 session 概念 | ZED/OPEN |
| `restore_multiworkspace(...)` | workspace.rs:10244 | `(SerializedMultiWorkspace, Arc<AppState>, &mut AsyncApp) -> WindowHandle<MultiWorkspace>` | OPEN |
| `apply_restored_multiworkspace_state(...)` | workspace.rs:10331 | | OPEN |
| `join_channel(channel_id, app_state, ...)` | workspace.rs:10659 | `-> Task<Result<()>>`，用 GlobalAnyActiveCall | COLLAB |
| `get_any_active_multi_workspace(app_state, cx)` | workspace.rs:10764 | | OPEN |
| `activate_any_workspace_window(cx)` | workspace.rs:10787 | | OPEN |
| `workspace_windows_for_location(&SerializedWorkspaceLocation, cx)` | workspace.rs:10808 | | OPEN（含 RemoteConnectionOptions::Mock 比较 @10827） |
| `find_existing_workspace(abs_paths, open_options, location, cx)` | workspace.rs:10858 | | OPEN |
| `open_workspace_by_id(workspace_id, app_state, ...)` | workspace.rs:11016 | 直接 `Project::local(...)` + WorkspaceDb | OPEN |
| `open_paths(abs_paths, app_state, open_options, cx)` | workspace.rs:11131 | `-> Task<Result<OpenResult>>` | OPEN |
| `open_new(open_options, app_state, cx, init)` | workspace.rs:11337 | | OPEN |
| `create_and_open_local_file(path, window, cx, default_content)` | workspace.rs:11364 | `-> Task<Result<Box<dyn ItemHandle>>>` | ZED（用于 default_buffer 之类 bundled 文件） |
| `open_remote_project_with_new_connection(...)` | workspace.rs:11413 | 含 `Arc<dyn RemoteConnection>`, `RemoteClientDelegate` | ZED/OPEN |
| `open_remote_project_with_existing_connection(connection_options: RemoteConnectionOptions, project: Entity<Project>, ...)` | workspace.rs:11472 | | ZED/OPEN |
| `join_in_room_project(project_id, follow_user_id, app_state, cx)` | workspace.rs:11641 | | COLLAB |
| `reload(cx)` | workspace.rs:11735 | 重启应用 | ZED |
| `prepare_windows_to_quit(windows, cx)` | workspace.rs:11779 | | ZED |
| `flush_windows_serialization(windows, cx)` | workspace.rs:11879 | | SQL（保存布局的收尾 flush；调用方是 app quit → 边界 TBD） |
| `client_side_decorations(element, window, cx)` | workspace.rs:11936 | 窗口装饰 | CORE（theme 依赖在允许面内） |
| `move_item(source, destination, item_id, index, activate, ...)` | workspace.rs:12200 | | CORE |
| `move_active_item(source, destination, ...)` | workspace.rs:12244 | | CORE |
| `clone_active_item(workspace_id, source, destination, ...)` | workspace.rs:12274 | | CORE |
| `remote_workspace_position_from_db(connection_options, paths_to_open, cx)` | workspace.rs:12321 | RemoteConnectionOptions | ZED/OPEN |
| `with_active_or_new_workspace(cx, f)` | workspace.rs:12367 | | OPEN |

**actions! 块（workspace.rs）**

| 块 | 证据 | action 列表 | 归属 |
|---|---|---|---|
| `actions!(workspace, [..])` 第一块（53 个） | workspace.rs:387-503 | ActivateNextPane, ActivatePreviousPane, ActivateLastPane, FocusNextPart, FocusPreviousPart, ActivateNextWindow, ActivatePreviousWindow, AddFolderToProject, ClearBookmarks, ClearAllNotifications, ClearNavigationHistory, CloseActiveDock, CloseAllDocks, ToggleAllDocks, CloseWindow, CloseProject, Feedback, FollowNextCollaborator, MoveFocusedPanelToNextPosition, NewFile, NewFileSplitVertical, NewFileSplitHorizontal, NewSearch, NewWindow, OpenFiles, OpenInTerminal, OpenComponentPreview, ReloadActiveItem, ReopenLastPicker, ResetActiveDockSize, ResetOpenDocksSize, ResetPaneSizes, Reload, FormatAndSave, SaveAs, SaveWithoutFormat, ShutdownDebugAdapters, SuppressNotification, ToggleBottomDock, ToggleCenteredLayout, ToggleEditPrediction, ToggleLeftDock, ToggleRightDock, ToggleZoom, ToggleEditorZoom, ToggleReadOnlyFile, ZoomIn, ZoomOut, ToggleWorktreeSecurity, ClearTrustedWorktrees, Unfollow, RestoreBanner, ToggleExpandItem | 大多 CORE；TBD 单项：AddFolderToProject(ADAPTER), ClearBookmarks(SQL), Feedback(ZED), FollowNextCollaborator/Unfollow(COLLAB), NewFile/NewSearch/NewWindow/OpenFiles(ZED 组装), OpenInTerminal/ShutdownDebugAdapters(ZED), ToggleEditPrediction/ZED, ToggleWorktreeSecurity/ClearTrustedWorktrees(ZED), RestoreBanner(ZED), Reload/ZED, FormatAndSave/SaveAs/SaveWithoutFormat/ToggleReadOnlyFile(ADAPTER-editor 语义) |
| `actions!(project_symbols, [ToggleProjectSymbols])` | workspace.rs:607-614 | ToggleProjectSymbols | ADAPTER |
| `actions!(workspace, [..])` 第二块（13 个） | workspace.rs:687-717 | ActivatePaneLeft/Right/Up/Down, SwapPaneLeft/Right/Up/Down, SwapPaneAdjacent, MovePaneLeft/Right/Up/Down | CORE |
| `actions!(collab, [..])`（7 个） | workspace.rs:10433-10458 | OpenChannelNotes, Mute, Deafen, LeaveCall, ShareProject, ScreenShare, CopyRoomId | COLLAB |
| `actions!(zed, [OpenLog, RevealLogInFileManager])` | workspace.rs:10468-10476 | OpenLog, RevealLogInFileManager | ZED |

**`impl Workspace` 公开方法（workspace.rs；按语义分组，逐个给行号）**

- 构造/生命周期：`new(workspace_id, Entity<Project>, Arc<AppState>, ...)` @1704 → ADAPTER/ZED（TBD：签名含 Entity\<Project\> 与 AppState，计划由 workspace-zed 提供 builder）；`new_local(paths, Arc<AppState>, Option<WindowHandle<MultiWorkspace>>, ...OpenMode)` @2162 → OPEN；`close_global(cx)` @3583 → ZED；`for_window(window, cx)` @8898 → CORE；`prepare_to_close(cx)` @3626 → CORE；`on_window_activation_changed` @7445 → CORE；`cancel` @8956 → CORE。
- Dock/panel：`left_dock@2454, bottom_dock@2458, set_bottom_dock_layout@2462, right_dock@2477, all_docks@2481, focused_dock_position@2555, dock_at_position@2620, agent_panel_position@2628, panel_size_state@2635, set_panel_size_state@2679, toggle_dock_panel_flexible_size@2701, dock_flex_for_size@2758, default_dock_flex@2816, is_dock_at_position_open@4514, toggle_dock@4518, close_all_docks@4601, focus_panel@4676, toggle_panel_focus@4689, focus_center_pane@4713, open_panel@4794, reveal_panel@4807, close_panel@4816, panel@4826, fallback_focus_handle@4835, move_focused_panel_to_next_position@3602, add_panel@2828, remove_panel@2865, status_bar@2876, status_bar_visible@2884, set_sidebar_focus_handle@2880` → CORE；`persisted_panel_size_state@2643, persist_panel_size_state@2651` → SQL；`activate_panel_for_proto_id@4721` → COLLAB（proto PanelId）。
- 布局持久化：`capture_dock_state@2485, set_dock_structure@2528, finish_dock_restoration@2545`（DockStructure 为 persistence model → SQL，接口留 CORE 用不透明状态 → TBD）、`is_edited@2824, flush_serialization@7572, database_id@7514, session_id@7523, root_paths@7608`（root_paths 遍历 worktree → ADAPTER）、`toggle_centered_layout@8571`（写 db → SQL/TBD）、`clear_bookmarks@8589`（db+editor → SQL/TBD）。
- Worktree 切换：`active_worktree_creation@2568, set_active_worktree_creation@2572, capture_state_for_worktree_switch@2586, open_item_abs_paths@2611` → ADAPTER（读 worktree 路径）。
- MultiWorkspace：`multi_workspace@2888, set_multi_workspace@2892` → CORE。
- 应用装配访问器：`app_state@2905` → ZED；`user_store@2926, client@3323, project@2930, path_style@2934` → ADAPTER/ZED（`project()` 是最广泛泄漏点，CORE 侧需以 trait 替代）；`is_restoring@2909` → CORE；[TS]`set_restoring_workspace@2914`；`set_panels_task@2918, take_panels_task@2922` → ZED。
- 导航历史：`recently_activated_items@2938, recent_active_item_by_type@2959, recent_navigation_history_iter@2979, recent_navigation_history@3063, clear_navigation_history@3073, go_back@3292, go_forward@3301, reopen_closed_item@3310` → CORE（recent_navigation_history 读取 db 持久化部分 → SQL/TBD）。
- 标题栏/prompts/providers：`set_titlebar_item@3327, titlebar_item@3474` CORE；`set_prompt_for_new_path@3332, set_prompt_for_open_path@3336, prompt_for_open_path@3364, prompt_for_new_path@3414`（DirectoryLister → ADAPTER/TBD）；`set_terminal_provider@3340, set_debugger_provider@3344, debugger_provider@3360, set_open_in_dev_container@3348, open_in_dev_container@3352, set_dev_container_task@3356` → ZED。
- 本地/远程判定：`with_local_workspace@3482, with_local_or_wsl_workspace@3522` → ADAPTER（读 project remote 状态）。
- Worktree 遍历与路径：`worktrees@3559, visible_worktrees@3563, worktree_scans_complete@3570, open_resolved_path@4191, absolute_path_of_worktree@4213, add_folder_to_project@4225, project_path_for_path@4272` → ADAPTER。
- keystrokes：`send_keystrokes_impl@3789` → CORE。
- 保存 prompt：`prompt_to_save_or_discard_dirty_items@3855, save_active_item@4348` → CORE。
- 打开工作流（Workspace 方法）：`open_workspace_for_paths@3965, open_paths@4010, open_abs_path@4991, split_abs_path@5022, open_path@5041, open_path_preview@5052, open_url_or_file@5167, split_path@5258, split_path_preview@5267` → ADAPTER/OPEN（含 ProjectPath/ResolvedPath/OpenVisible → ADAPTER；跨窗口开新 workspace → OPEN）。
- Item 管理：`items@4288, item_of_type@4292, items_of_type@4296, active_item@4305, active_item_as@4309, most_recent_active_path@4325, close_inactive_items_and_panes@4369, close_all_items_and_panes@4385, close_item_in_all_panes@4402, close_items_with_project_path@4433, add_item_to_center@4919, add_item_to_active_pane@4939, add_item@4958, split_item@4980, activate_item@5559` → CORE；`most_recent_active_path`（ProjectPath）与 `close_items_with_project_path` → ADAPTER。
- Project item 打开：`find_project_item@5328, is_project_item_open@5355, open_project_item@5371` → ADAPTER。
- 协作：`open_shared_screen@5457, auto_watch_state@5472, toggle_auto_watch@5481, unfollow_in_pane@6194, start_following@6403, follow_next_collaborator@6467, follow@6515, unfollow@6578, is_being_followed@6608, update_active_view_for_followers@7228, leader_for_pane@7325, active_call@7474, active_global_call@7478` → COLLAB；`refresh_window_state@6859` → CORE（内部有 collab 分支，TBD）。
- Pane 布局：`activate_next_pane@5648, activate_previous_pane@5657, activate_last_pane@5666, activate_pane_in_direction@5671, move_item_to_pane_in_direction@5873, bounding_box_for_pane@5920, find_pane_in_direction@5924, swap_pane_in_direction@5934, move_pane_to_border@5941, resize_pane@5951, reset_pane_sizes@5980, split_pane@6205, split_and_move@6219, split_and_clone@6237, join_all_panes@6271, join_pane_into_next@6282, panes_mut@6331, panes@6335, active_pane@6339, focused_pane@6343, adjacent_pane@6357, adjacent_pane_of@6361, pane_for@6373, pane_for_item_id@6377, pane_for_entity_id@6382` → CORE。
- 渲染/键上下文/action 注册：`key_context@8007, actions@8057, register_action@8487, register_action_renderer@8501, has_active_modal@8521, active_modal@8525, toggle_modal@8536, hide_modal@8545, toggle_status_toast@8566, toggle_editor_zoom@8598, is_pane_maximized@8625, zoomed_item@8905, activate_next_window@8909, activate_previous_window@8932` → CORE；`project_group_key@2446` → ADAPTER（ProjectGroupKey）；`weak_handle@2450` → CORE。
- 安全：`show_worktree_trust_security_modal@9058` → ZED（SecurityModal + TrustedWorktrees）。
- [TS]：`set_random_database_id@8456, test_new@8461` → DROP/CORE-test。
- pub(crate)（DROP-internal，列出供迁移核对）：`active_item_path_changed@6612, set_database_id@7519, enqueue_item_serialization@7851, load_workspace@7860`。

**其他 impl**：`impl From<PeerId> for CollaboratorId @1376/1382` → COLLAB；`impl Global for GlobalAnyActiveCall @9156` → COLLAB；`impl WorkspaceError for ...`（workspace_error.rs，见 §3.15）。

### 3.2 pane.rs

**类型**（除 Event 外均 CORE，个别 ADAPTER）

| 项 | 证据 | 归属 |
|---|---|---|
| `pub struct SelectedEntry` | pane.rs:60 | CORE |
| `pub struct DraggedSelection` + `items@73` | pane.rs:67 | CORE |
| `pub enum SaveIntent` | pane.rs:84 | CORE |
| Action structs: `ActivateItem@108, CloseActiveItem@114, CloseOtherItems@126, CloseMultibufferItems@137, CloseAllItems@148, CloseCleanItems@159, CloseItemsToTheRight@168, CloseItemsToTheLeft@177, RevealInProjectPanel@186, DeploySearch@195, ActivatePreviousItem@253, ActivateNextItem@269` | pane.rs | CORE（RevealInProjectPanel/DeploySearch → ZED/TBD：目标面板由 app 注册） |
| `pub enum SplitMode` | pane.rs:216 | CORE |
| `pub enum Event`（§5.2） | pane.rs:325 | CORE |
| `pub struct Pane` | pane.rs:399 | CORE |
| `pub struct ActivationHistoryEntry` | pane.rs:460 | CORE |
| `pub struct ItemNavHistory` | pane.rs:466 | CORE |
| `pub struct NavHistory` | pane.rs:472 | CORE |
| `pub enum NavigationMode` / `TagNavigationMode` | pane.rs:489/500 | CORE |
| `pub struct NavigationEntry` / `TagStackEntry` | pane.rs:507/518 | CORE |
| `pub struct DraggedTab` | pane.rs:524 | CORE |
| `pub enum Side { Left, Right }` | pane.rs:534 | CORE |

`actions!(pane, [...])` @pane.rs:281-321（18 个）：ActivateLastItem, AlternateFile, GoBack, GoForward, GoToOlderTag, GoToNewerTag, JoinIntoNext, JoinAll, ReopenClosedItem, SplitAndMoveLeft/Up/Right/Down, SwapItemLeft, SwapItemRight, TogglePreviewTab, TogglePinTab, UnpinAllTabs → CORE。

**`impl Pane` 公开方法**（全部 CORE 除非注明）：
new@546, track_alternate_file_items@646, has_focus@663, context_menu_focused@724, active_item_index@819, is_active_item_pinned@823, activation_history@827, set_should_display_tab_bar@831, set_should_display_welcome_page@838, set_can_split@842, set_can_toggle_zoom@851, set_close_pane_if_empty@856, set_can_navigate@861, set_render_tab_bar@868, set_render_tab_bar_buttons@876, nav_history_for_item@889, nav_history@896, nav_history_mut@900, fork_nav_history@904, set_nav_history@909, disable_history@914, enable_history@918, can_navigate_backward@922, can_navigate_forward@926, navigate_backward@930, go_to_older_tag@954, go_to_newer_tag@972, preview_item_id@994, preview_item@998, preview_item_idx@1004, is_active_preview_item@1014, unpreview_item_if_preview@1020, replace_preview_item_id@1031, set_pinned_count@1054, pinned_count@1058, handle_item_edit@1062, close_current_preview_item@1203, add_item_inner@1227, add_item@1347, items_len@1371, items@1375, items_of_type@1379, active_item@1385, pixel_position_of_cursor@1393, index_for_item@1431, item_for_index@1439, toggle_zoom@1443, zoom_in@1456, zoom_out@1467, activate_item@1475, activate_previous_item@1531, activate_next_item@1546, swap_item_left@1561, swap_item_right@1576, activate_last_item@1591, close_active_item@1601, close_item_by_id@1662, close_other_items@1694, close_multibuffer_items@1725, close_clean_items@1749, close_items_to_the_left_by_id@1768, close_items_to_the_right_by_id@1778, close_items_to_the_side_by_id@1788, close_all_items@1810, skip_save_on_close@1903, close_items@1954, take_active_item@2086, remove_item@2096, remove_item_and_focus_on_pane@2117, save_item@2246（async）, autosave_item@2539, focus_active_item@2565, split@2572, toolbar@2599, icon_color@2668, render_menu_overlay@3790, set_zoomed@3796, is_zoomed@3801, handle_tab_drop@3861, display_nav_history_buttons@4249, drag_split_direction@4302, set_zoom_out_on_close@4306。
ADAPTER 化：`item_for_entry@1399`（ProjectEntryId）、`item_for_path@1415`（ProjectPath）、`close_items_for_project_path@1674`、`handle_deleted_project_item@2603`（WorktreeId/ProjectEntryId 事件）。
pub(crate)（DROP）：`set_preview_item_id@1046`、`open_item@1071`。

**`impl ItemNavHistory` @pane.rs:4732**：is_preview_item@4733, push@4737, navigation_entry@4754, push_tag@4764, pop_backward@4770, pop_forward@4774, for_each_entry@4780, set_mode@4804, mode@4808, disable@4812, enable@4816, clear@4820, pop@4842（其中 push@4859 起属 `impl NavHistory @4779` 组：push@4859, remove_item@4939, rename_item@4956, path_for_item@4970[ADAPTER: ProjectPath], push_tag@4974, pop_tag@4982）→ CORE；`impl NavHistoryState @5010` did_update@5011 → CORE。

**顶层函数**：`tab_details@5037`, `render_item_indicator@5043` → CORE。

### 3.3 dock.rs

| 项 | 证据 | 归属 |
|---|---|---|
| `pub enum PanelEvent { ZoomIn, ZoomOut, Activate, Close }` | dock.rs:27-32 | CORE |
| `pub trait Panel`（27 方法：persistent_name, panel_key, activation_focus_handle, position, position_is_valid, set_position, default_size, min_size, initial_size_state, size_state_changed, supports_flexible_size, has_flexible_size, set_flexible_size, icon, icon_tooltip, toggle_action, icon_label, is_zoomed, starts_open, set_zoomed, set_active, pane, remote_id, activation_priority, enabled, is_agent_panel, hide_button_setting @37-103） | dock.rs:36 | CORE；`remote_id() -> Option<proto::PanelId>@88` → COLLAB 钩子（TBD：计划要求 CORE 只依赖 gpui，proto 类型需以 u8/新type 替换） |
| `pub trait PanelHandle`（31 方法 @107-151，含 remote_id@116 → COLLAB 钩子） | dock.rs:106 | CORE |
| `pub struct Dock` + 方法：new@426, position@509, is_open@513, panel@521, panel_index_for_type@527, panel_index_for_persistent_name@533, panel_index_for_proto_id@539[COLLAB], panel_for_id@545, first_enabled_panel_idx@552, active_panel_index@574, set_open@578, set_panel_zoomed@596, zoom_out@621, remove_panel@895, panels_len@928, has_agent_panel@932[TBD: agent 语义], activate_panel@938, visible_panel@965, active_panel@970, zoomed_panel@983, active_panel_size@992, stored_panel_size@1000, stored_panel_size_state@1017, stored_active_panel_size@1024, set_panel_size_state@1037, toggle_panel_flexible_size@1056, resize_panel_sizes@1120, reset_panel_sizes@1136, toggle_action@1212, clamp_panel_size@1227 | dock.rs | CORE |
| `pub enum DockPosition { Left, Bottom, Right }` + `axis@369` | dock.rs:324 | CORE |
| `pub struct PanelSizeState` | dock.rs:378 | CORE |
| `pub struct PanelButtons` + `new@1380` | dock.rs:390 | CORE |
| `pub use proto::PanelId` | dock.rs:34 | COLLAB（见 §1.3） |
| pub(crate)：`add_panel@629, restore_serialized_state@828, finish_restoration@891, load_persisted_size_state@1251`；`RESIZE_HANDLE_SIZE@25`, `PANEL_SIZE_STATE_KEY@395` | | DROP（restore/load 属 SQL 接缝） |
| `pub mod test` [TS] | dock.rs:1605 | DROP-test |

### 3.4 pane_group.rs

| 项 | 证据 | 归属 |
|---|---|---|
| `pub struct PaneGroup` + `with_root@43, new@50, set_is_center@57, split@61, bounding_box_for_pane@96, full_height_column_count@103, pane_at_pixel_position@107, move_to_border@121, remove@171, resize@191, reset_pane_sizes@208, swap@218, mark_positions@226, render@230, panes@243, first_pane@249, last_pane@253, find_pane_in_direction@257, invert_axies@289` | pane_group.rs:30 | CORE |
| `pub struct PaneRenderResult` | pane_group.rs:35 | CORE |
| `pub enum Member { Axis(PaneAxis), Pane(Entity<Pane>) }` + `mark_positions@302` | pane_group.rs:296 | CORE |
| `pub struct PaneRenderContext<'a>`（字段：`&Entity<Project>`, `&HashMap<CollaboratorId, FollowerState>`, `Option<&dyn AnyActiveCall>`, `&Arc<AppState>`, `&WeakEntity<Workspace>` @325-330） | pane_group.rs:324 | TBD — 名义 CORE，字段全是 ADAPTER/COLLAB/ZED 类型，需泛化（§10 意外耦合点） |
| `pub struct LeaderDecoration` | pane_group.rs:334 | COLLAB（leader 边框） |
| `pub trait PaneLeaderDecorator { decorate, active_pane, workspace }` | pane_group.rs:339 | COLLAB 接口 / CORE 保留 trait（TBD） |
| `pub struct ActivePaneDecorator<'a>` + `new@351` | pane_group.rs:345 | CORE |
| `pub struct PaneAxis` + `new@656, load@667` | pane_group.rs:648 | CORE（`load` 反序列化 SerializedAxis → SQL 接缝，TBD） |
| `pub enum SplitDirection` + `all@1067, vertical@1071, horizontal@1078, edge@1085, along_edge@1094, axis@1115, increasing@1122, opposite@1129` | pane_group.rs:1048 | CORE |
| [TS] `PaneRenderContext` 的 builder：`with_active_pane@1214, with_is_leaf_pane_mask@1219` | pane_group.rs | DROP-test |
| `impl Member::mark_positions@302`、`impl ActivePaneDecorator render@532 / contains_pane@613`（PaneLeaderDecorator 默认实现区 @500-640） | | CORE/COLLAB 混合，TBD |

### 3.5 item.rs

| 项 | 证据 | 归属 |
|---|---|---|
| `LEADER_UPDATE_THROTTLE`（常量，见 §2） | item.rs:37 | COLLAB |
| `pub struct SaveOptions` | item.rs:40 | CORE |
| `pub struct ItemSettings` / `PreviewTabsSettings`（settings derive） | item.rs:57/67 | SETTINGS |
| `pub enum ItemEvent`（§5.4） | item.rs:122 | CORE |
| `pub struct TabContentParams` + `text_color@143` | item.rs:130 | CORE |
| `pub enum TabTooltipContent` | item.rs:158 | CORE |
| `pub enum ItemBufferKind` | item.rs:164 | CORE |
| `pub trait Item`（§4 全签名） | item.rs:170 | CORE（4 个方法泄漏 Project → ADAPTER 泛化点） |
| `pub trait SerializableItem`（§4） | item.rs:409 | CORE trait + SQL 注册（registry 在 workspace.rs:1309） |
| `pub trait SerializableItemHandle`（§4）+ blanket impl @450 | item.rs:439 | CORE |
| `pub trait ItemHandle`（§4） | item.rs:476 | CORE（7 个方法泄漏 Project → ADAPTER） |
| `pub trait WeakItemHandle` | item.rs:592 | CORE |
| `impl dyn ItemHandle { downcast@599, act_as@603 }` | item.rs:598 | CORE |
| `pub struct ProjectItemKind(pub &'static str)` | item.rs:1218 | ADAPTER |
| `pub trait ProjectItem`（`type Item: project::ProjectItem`; for_project_item(Entity<Project>,...), for_broken_project_item @1223-1251） | item.rs:1220 | ADAPTER |
| `pub enum FollowEvent { Unfollow }` | item.rs:1255 | COLLAB |
| `pub enum Dedup` | item.rs:1259 | COLLAB |
| `pub trait FollowableItem`（全 proto 签名 @1264-1304） | item.rs:1264 | COLLAB |
| `pub trait FollowableItemHandle`（@1306-1339）+ blanket impl @1341 | item.rs:1306 | COLLAB |
| `pub trait WeakFollowableItemHandle` + impl @1420 | item.rs:1416 | COLLAB |
| `pub mod test` [TS]（TestItem/TestProjectItem 等，含 pub fn new@1497..1625） | item.rs:1427 | DROP-test（迁移时需随 CORE 提供 test-support） |

### 3.6 searchable.rs

| 项 | 证据 | 归属 |
|---|---|---|
| `pub struct SearchToken` + `new@20/value@24` | searchable.rs:17 | CORE |
| `pub enum SearchEvent { MatchesInvalidated, ActiveMatchChanged }` | searchable.rs:30 | CORE |
| `pub enum Direction` + `opposite@43` | searchable.rs:36 | CORE |
| `pub struct SearchOptions` | searchable.rs:52 | CORE |
| `pub enum FilteredSearchRange` | searchable.rs:67 | CORE |
| `pub trait SearchableItem`（21 方法 @73-208） | searchable.rs:73 | CORE |
| `pub trait SearchableItemHandle`（21 方法 @211-306）+ impl | searchable.rs:211 | CORE |
| `pub trait WeakSearchableItemHandle` @537（upgrade/into_any）+ From/PartialEq/Hash impls @517-564 | searchable.rs | CORE |

### 3.7 modal_layer.rs / toast_layer.rs

| 项 | 证据 | 归属 |
|---|---|---|
| `pub enum DismissDecision { Dismiss(bool), Pending }` | modal_layer.rs:8 | CORE |
| `pub fn register_reopenable_picker / deregister_reopenable_picker` | modal_layer.rs:23/31 | CORE |
| `pub trait ModalView`（on_before_dismiss, fade_out_background, render_bare @50-64） | modal_layer.rs:49 | CORE |
| `pub struct ActiveModal` | modal_layer.rs:104 | CORE |
| `pub struct ModalLayer` + new@136, toggle_modal@152, reveal_stashed_modal@207, hide_modal@233, active_modal@275, has_active_modal@283 | modal_layer.rs:111 | CORE |
| `pub(crate) struct ModalOpenedEvent` @125 | modal_layer.rs:125 | DROP |
| `pub fn init(cx)`（toast::RunAction 注册，依赖 zed_actions） | toast_layer.rs:18 | ZED |
| `pub trait ToastView`（action, auto_dismiss @46-50） | toast_layer.rs:45 | CORE |
| `pub struct ToastAction` + new@61 | toast_layer.rs:54 | CORE |
| `pub struct ActiveToast` | toast_layer.rs:85 | CORE |
| `pub struct ToastLayer` + new@111, toggle_toast@119, show_toast@133, hide_toast@158, active_toast@163, has_active_toast@171, start_dismiss_timer@190, restart_dismiss_timer@211, clear_dismiss_timer@220 | toast_layer.rs:98 | CORE |

### 3.8 toolbar.rs / status_bar.rs / active_file_name.rs

| 项 | 证据 | 归属 |
|---|---|---|
| `pub struct PaneSearchBarCallbacks`（fn 指针字段含 `Arc<LanguageRegistry>`、Entity\<Pane\>） | toolbar.rs:11 | TBD — CORE 需要该注入点但字段依赖 language |
| `pub enum ToolbarItemEvent` | toolbar.rs:20 | CORE |
| `pub trait ToolbarItemView`（set_active_pane_item, pane_focus_update, contribute_context @25-41） | toolbar.rs:24 | CORE |
| `pub enum ToolbarItemLocation` | toolbar.rs:57 | CORE |
| `pub struct Toolbar` + new@170, set_can_navigate@179, add_item@184, set_active_item@210, focus_changed@232, item_of_type@238, hidden@244, contribute_context@248 | toolbar.rs:64 | CORE |
| `pub struct HideStatusItem` + new@28, apply@35（写 SettingsContent） | status_bar.rs:23 | SETTINGS |
| `pub trait StatusItemView`（set_active_pane_item, hide_setting @44-58） | status_bar.rs:42 | CORE |
| `pub struct StatusBar` + new@327, set_multi_workspace@347, add_left_item@356, item_of_type@367, position_of_item@374, insert_item_after@391, remove_item_at@412, add_right_item@421, set_active_pane@436 | status_bar.rs:100 | CORE |
| `pub fn add_hide_button_entry` | status_bar.rs:316 | SETTINGS/TBD（ContextMenu 组装） |
| `pub struct ActiveFileName` + new@18；`impl StatusItemView/ToolbarItemEvent` | active_file_name.rs:12 | CORE |

### 3.9 multi_workspace.rs

| 项 | 证据 | 归属 |
|---|---|---|
| `actions!(multi_workspace, [11 个])` @35-61：ToggleWorkspaceSidebar, CloseWorkspaceSidebar, FocusWorkspaceSidebar, NextProject, PreviousProject, MoveProjectUp, MoveProjectDown, NextThread, PreviousThread, NewThread, MoveProjectToNewWindow | | CORE（NextThread/PreviousThread/NewThread → COLLAB/agent 语义，TBD） |
| `pub struct SidebarRenderState` | multi_workspace.rs:64 | CORE |
| `pub fn sidebar_side_context_menu` @69 | | TBD — 函数体用 agent_settings + telemetry::event!，不在 CORE 依赖面 |
| `pub enum MultiWorkspaceEvent`（§5.3） | :108 | CORE |
| `pub enum SidebarEvent { SerializeNeeded }` | :117 | CORE |
| `pub trait Sidebar`（11 方法 @122-159） | :121 | CORE |
| `pub trait SidebarHandle`（15 方法 @163-179） | :162 | CORE |
| `pub struct DraggedSidebar` | :183 | CORE |
| `pub struct ProjectGroup { key: ProjectGroupKey, ... }` | :272 | ADAPTER（ProjectGroupKey←project） |
| `pub struct SerializedProjectGroupState` / `ProjectGroupState` | :278/284 | ADAPTER / SQL（序列化形态） |
| `pub enum RemovalIntent` | :290 | CORE |
| `pub struct MultiWorkspace` | :305 | CORE |
| `impl MultiWorkspace` 方法：sidebar_side@328, sidebar_render_state@334, new(Entity\<Workspace\>,...)@341, register_sidebar@387, sidebar@401, set_sidebar_overlay@405, sidebar_open@410, sidebar_has_notifications@414, is_threads_list_view_active@420, multi_workspace_enabled@426, toggle_sidebar@430, close_sidebar_action@447, focus_sidebar@457, open_sidebar@487, close_sidebar@515, close_window@555, is_workspace_retained@643, active_workspace_is_retained@649, project_group_key_for_workspace@811, restore_project_groups@819, project_group_keys@842, project_groups@849, last_active_workspace_for_group@860, group_state_by_key@873, group_state_by_key_mut@877, set_all_groups_expanded@886, move_project_group_up@892, move_project_group_down@910, workspaces_for_project_group@932, remove_project_group@945, open_project_group_in_new_window@1019, workspace_for_paths@1060, find_or_create_workspace@1092, find_or_create_local_workspace@1202, workspace@1283, workspaces@1287, add@1295, activate@1310, retain_active_workspace@1371, serialize@1443, flush_serialization@1477, flush_pending_serialization@1483, focus_active_workspace@1499, panel@1504, active_modal@1508, add_panel@1512, focus_panel@1523, toggle_modal@1533, toggle_dock@1546, active_item_as@1557, items_of_type@1561, database_id@1568, take_pending_removal_tasks@1572, remove@1767, open_project@1915 | | 主体 CORE；TBD/ADAPTER：project_group* 系列与 workspace_for_paths/find_or_create*(ProjectGroupKey、路径去重逻辑引用 project:: 判别 → ADAPTER)、open_project_group_in_new_window/open_project/new_local 语义 → OPEN、serialize/flush_* → SQL、database_id → SQL；[TS]：test_expand_all_groups@1581, assert_project_group_key_integrity@1586, set_random_database_id@1614, test_new@1621, test_add_workspace@1627, test_add_project_group@1639, create_test_workspace@1647, flush_all_serialization@1697；pub(crate)：restore_open_sidebar@498, activate_provisional_workspace@775 → DROP |

### 3.10 notifications.rs

| 项 | 证据 | 归属 |
|---|---|---|
| `pub struct Notifications`（Deref→HashMap） | notifications.rs:23 | CORE |
| `pub enum NotificationId` + unique/composite/named @50-63 | :42 | CORE |
| `pub trait Notification`（EventEmitter\<DismissEvent\+SuppressEvent\>+Focusable+Render 空 trait） | :66 | CORE |
| `pub struct SuppressEvent` | :71 | CORE |
| `impl Workspace`（通知管理）：has_notification@74, [TS]notification_ids@81, [TS]notification_views@90, show_notification@97, dismiss_notification@185, show_toast@196, dismiss_toast@223, clear_all_notifications@227, suppress_notification@233, is_notification_suppressed@238, unsuppress@242, show_initial_notifications@246 | :73-259 | CORE（show_initial_notifications 触发 ZED 通知，TBD；pub(crate) show_notification_without_handling_dismiss_events@162 → DROP） |
| `pub struct LanguageServerPrompt` + new(request: project::LanguageServerPromptRequest)@279 | :262 | ADAPTER/ZED（project 类型 + markdown 渲染） |
| `pub fn markdown_style(window, cx) -> MarkdownStyle` | :445 | ZED（markdown crate） |
| `pub mod simple_message_notification` { `pub struct MessageNotification` + builder（new@693, new_from_builder@703, button_style@733 ... with_project_items 无/内容方法群 @733-866, from_workspace_error@883）} | :481-1420 | ZED（计划：markdown 通知归 workspace-zed） |
| `pub fn show_app_notification<V: Notification>` | :1467 | ZED |
| `pub fn dismiss_app_notification` | :1523 | ZED |
| `pub struct`（AppNotifications 内部 map）`insert@1449 / remove@1458` | :1440 区域 | ZED |
| `pub trait NotifyResultExt`（notify_err, notify_workspace_async_err, notify_app_err @1548-1558） | :1545 | CORE |
| `pub trait NotifyTaskExt`（detach_and_notify_err） | :1619 | CORE |
| `pub trait DetachAndPromptErr`（prompt_err, detach_and_prompt_err） | :1647 | CORE |

### 3.11 persistence.rs（WorkspaceDb 详单见 §6）

| 项 | 证据 | 归属 |
|---|---|---|
| `pub fn read_default_window_bounds(kvp)` | persistence.rs:188 | SQL |
| `pub async fn write_default_window_bounds(...)` | :199 | SQL |
| `pub enum WindowBoundsJson` + From impls @233/270 | :212 | SQL |
| `pub async fn write_multi_workspace_state(...)` | :314 | SQL |
| `pub fn read_serialized_multi_workspaces(...)` | :327 | SQL |
| `pub fn read_default_dock_state(kvp)` / `pub async fn write_default_dock_state(...)` | :378/384 | SQL |
| `pub struct Bookmark`（+ Bind/Column @400-429） | :395 | SQL |
| `pub struct Breakpoint`（+ Bind/Column @473-519; BreakpointStateWrapper） | :432 | SQL |
| `pub struct WorkspaceDb(ThreadSafeConnection)` | :536 | SQL |
| `pub struct RecentWorkspace` + `project_group_key@2714` | :2705 | SQL（project_group_key 引用 ProjectGroupKey → ADAPTER，TBD） |
| `pub fn delete_unloaded_items(...)` | :2777 | SQL |
| `pub mod model`（下列） | :1 | SQL |

### 3.12 persistence/model.rs

| 项 | 证据 | 归属 |
|---|---|---|
| `pub enum SerializedWorkspaceLocation` + `sorted_paths@50` | model.rs:43 | SQL |
| `pub struct SessionWorkspace` | :58 | SQL |
| `pub struct SerializedProjectGroup` + `from_group@78, into_restored_state@89` | :66 | SQL/ADAPTER（ProjectGroupKey） |
| `pub struct MultiWorkspaceState` | :110 | SQL |
| `pub struct SerializedMultiWorkspace` | :123 | SQL |
| `pub struct DockStructure` | :154 | SQL |
| `pub struct DockData` | :204 | SQL |
| `pub struct SerializedPane` + `new@347, deserialize_to@355` | :340 | SQL（deserialize_to 走 SerializableItemRegistry → CORE/SQL 接缝） |
| `pub type GroupId / PaneId / ItemId` | :429-431 | SQL |
| `pub struct SerializedItem` + `new@442` | :434 | SQL |
| pub(crate)：SerializedAxis@79, SerializedWindowBounds@114-184, RemoteConnectionId@33, RemoteConnectionKind@36, SerializedWorkspace@129, SerializedPaneGroup@235, DockStructure::serialize/deserialize@161/169, SerializedPaneGroup::deserialize@257 | | DROP（但 SerializedWorkspace/SerializedPaneGroup 是 LayoutStore trait 的事实输入 → SQL 公开化候选） |

### 3.13 history_manager.rs / invalid_item_view.rs / shared_screen.rs / focus_follows_mouse.rs

| 项 | 证据 | 归属 |
|---|---|---|
| `pub fn init(fs, cx)` | history_manager.rs:14 | SQL |
| `pub struct HistoryManager` + global@71, update_history@80, delete_history@93 | :20 | SQL |
| `pub struct HistoryManagerEntry` + new@137 | :27 | SQL |
| `pub struct InvalidItemView` + new@25 | invalid_item_view.rs:15 | CORE |
| `pub enum shared_screen::Event { Close }` | shared_screen.rs:13 | COLLAB |
| `pub struct SharedScreen` + new(peer_id, Arc\<User\>, ...)@27；impl Item | shared_screen.rs:17 | COLLAB |
| `pub trait FocusFollowsMouse<E: Focusable>`（focus_follows_mouse@19） | focus_follows_mouse.rs:18 | CORE（参数为 workspace_settings::FocusFollowsMouse → SETTINGS 依赖，TBD 是否需要解耦） |

### 3.14 path_link.rs / workspace_error.rs / workspace_settings.rs

| 项 | 证据 | 归属 |
|---|---|---|
| `pub enum OpenTargetFoundBy` [TS] | path_link.rs:13 | TBD |
| `pub enum BackgroundPathChecks` | :20 | CORE |
| `pub enum PathMatching` | :27 | CORE |
| `pub enum OpenTarget` | :35 | CORE |
| `pub fn sanitize_path_text@79 / first_unbalanced_open_paren@114` | :79/114 | CORE |
| `pub fn resolve_open_target@138 / [TS] resolve_open_target_with_fs_checks@149` | :138/149 | TBD — 函数体经 workspace.project() 查 worktree（ADAPTER），但策略本身像 CORE |
| `pub enum ErrorSeverity` + `auto_dismiss_delay@15` | workspace_error.rs:8/15 | CORE |
| `pub enum ErrorActionHandler` | :25 | CORE |
| `pub struct ActionIcon` + start@45/end@53 | :38 | CORE |
| `pub struct ErrorAction` + new@69/dismiss@82/with_icon@92/with_end_icon@101/with_tooltip@106/link@111 | :61 | CORE |
| `pub trait WorkspaceError`（primary_message/secondary_message/primary_action/secondary_action/severity @117-132）+ impl for &str/String/anyhow::Error/PortalError | :116 | CORE |
| `pub struct PortalError` + new@182 | :177 | CORE（dev-server portal 语义，TBD→ZED） |
| `pub struct WorkspaceSettings` | workspace_settings.rs:15 | SETTINGS |
| `pub fn closing_last_window_quits_app`（cfg macos@52 / 非 macos@59） | :52/59 | SETTINGS |
| `pub struct FocusFollowsMouse`（settings 结构） | :64 | SETTINGS |
| `pub struct ActivePanelModifiers` | :70 | SETTINGS |
| `pub struct TabBarSettings` | :89 | SETTINGS |
| `pub trait AccessibleMode`（accessible_mode@176） | :174 | SETTINGS/CORE（仅 gpui::App extension） |
| `pub fn observe_accessible_mode@190` | :190 | SETTINGS |
| `pub struct StatusBarSettings` | :217 | SETTINGS |

### 3.15 tasks.rs / welcome.rs / security_modal.rs / theme_preview.rs

| 项 | 证据 | 归属 |
|---|---|---|
| `pub enum ScheduledTaskResult` | tasks.rs:19 | ZED |
| `impl Workspace`：schedule_task@29, schedule_resolved_task@64, schedule_resolved_task_with_completion@82, save_for_task@175, start_debug_session@201, spawn_in_terminal@222, run_create_worktree_tasks@235 | tasks.rs | ZED（task/debugger crate）；save_for_task→CORE/TBD（仅 SaveIntent 逻辑）；run_create_worktree_tasks→ADAPTER |
| Action `OpenRecentProject`（derive） | welcome.rs:28 | ZED |
| `actions!(zed, [ShowWelcome])` | welcome.rs:32 | ZED |
| `pub struct WelcomePage` + new@248；impl Item/SerializableItem（内部 WelcomePagesDb @602-653，私有 mod，save_welcome_page/get_welcome_page 为 mod 内 pub → DROP-internal，SQL 迁移时并入 workspace-sqlite） | welcome.rs:240 | ZED |
| `pub struct SecurityModal` + new(worktree_store: WeakEntity\<WorktreeStore\>, remote_host: Option\<impl Into\<RemoteHostLocation\>\>, ...)@309, dismiss@446, refresh_restricted_paths@463 | security_modal.rs:29 | ZED（计划）；签名用 project::WorktreeStore/RemoteHostLocation → 实际拆分需 ADAPTER（TBD） |
| `actions!(dev, [OpenThemePreview])` + `pub fn init(cx)` @24 | theme_preview.rs:16/24 | ZED |

### 3.16 status_bar 的 `impl Workspace`（workspace.rs 内）

`status_bar` 相关方法见 §3.1。workspace.rs 的 `impl Workspace` 中 toast/notification 见 §3.10。`impl Workspace { pub fn item_of_type }` 等已列。

---

## 4. Item trait 族完整方法签名（泛化改造契约）

> 依据：item.rs。★ = 签名中出现 project/collab/db 类型，是 workspace-project 适配层与 core 抽象（WorkspacePath/WorkspaceModel）必须覆盖的点。

### 4.1 `pub trait Item: Focusable + EventEmitter<Self::Event> + Render + Sized`（item.rs:170）

关联类型：`type Event;`

| 方法签名 | 行 | 泄漏类型 |
|---|---|---|
| `fn tab_content(&self, params: TabContentParams, window: &Window, cx: &App) -> AnyElement`（默认实现） | 177 | — |
| `fn tab_content_text(&self, detail: usize, cx: &App) -> SharedString`（必需） | 187 | — |
| `fn suggested_filename(&self, cx: &App) -> SharedString` | 191 | — |
| `fn tab_icon(&self, window: &Window, cx: &App) -> Option<Icon>` | 195 | — |
| `fn tab_tooltip_text(&self, cx: &App) -> Option<SharedString>` | 202 | — |
| `fn tab_tooltip_content(&self, cx: &App) -> Option<TabTooltipContent>` | 210 | — |
| `fn to_item_events(event: &Self::Event, f: &mut dyn FnMut(ItemEvent))` | 214 | — |
| `fn deactivated(&mut self, window: &mut Window, cx: &mut Context<Self>)` | 216 | — |
| ★ `fn discarded(&self, project: Entity<Project>, window: &mut Window, cx: &mut Context<Self>)` | 217 | Entity\<Project\> |
| `fn on_removed(&self, cx: &mut Context<Self>)` | 218 | — |
| `fn workspace_deactivated(&mut self, ...)` | 219 | — |
| `fn pane_changed(&mut self, new_pane_id: EntityId, cx: &mut Context<Self>)` | 220 | — |
| `fn navigate(&mut self, data: Arc<dyn Any + Send>, window, cx) -> bool` | 221 | — |
| `fn telemetry_event_text(&self) -> Option<&'static str>` | 230 | — |
| ★ `fn for_each_project_item(&self, cx: &App, f: &mut dyn FnMut(EntityId, &dyn project::ProjectItem))` | 235 | project::ProjectItem |
| `fn buffer_kind(&self, cx: &App) -> ItemBufferKind` | 241 | — |
| ★ `fn active_project_path(&self, cx: &App) -> Option<ProjectPath>` | 250 | ProjectPath |
| `fn set_nav_history(&mut self, _: ItemNavHistory, ...)` | 262 | — |
| `fn can_split(&self) -> bool` | 264 | — |
| ★ `fn clone_on_split(&self, workspace_id: Option<WorkspaceId>, window, cx) -> Task<Option<Entity<Self>>>` | 267 | WorkspaceId（persistence 类型） |
| `fn is_dirty(&self, cx: &App) -> bool` | 279 | — |
| ★ `fn capability(&self, cx: &App) -> Capability` | 282 | language::Capability |
| `fn toggle_read_only(&mut self, ...)` | 286 | — |
| `fn has_deleted_file(&self, cx: &App) -> bool` | 288 | — |
| `fn has_conflict(&self, cx: &App) -> bool` | 291 | — |
| `fn can_save(&self, cx: &App) -> bool` | 294 | — |
| `fn can_save_as(&self, cx: &App) -> bool` | 297 | — |
| ★ `fn save(&mut self, options: SaveOptions, project: Entity<Project>, window, cx) -> Task<Result<()>>` | 301 | Entity\<Project\> |
| ★ `fn save_as(&mut self, project: Entity<Project>, path: ProjectPath, window, cx) -> Task<Result<()>>` | 310 | Entity\<Project\> + ProjectPath |
| ★ `fn reload(&mut self, project: Entity<Project>, window, cx) -> Task<Result<()>>` | 319 | Entity\<Project\> |
| `fn act_as_type<'a>(&'a self, type_id: TypeId, self_handle: &'a Entity<Self>, cx: &'a App) -> Option<AnyEntity>` | 328 | — |
| `fn as_searchable(&self, handle: &Entity<Self>, cx: &App) -> Option<Box<dyn SearchableItemHandle>>` | 341 | — |
| `fn breadcrumb_location(&self, cx: &App) -> ToolbarItemLocation` | 345 | — |
| ★ `fn breadcrumbs(&self, cx: &App) -> Option<(Vec<HighlightedText>, Option<Font>)>` | 349 | language::HighlightedText（re-export） |
| `fn breadcrumb_prefix(&self, window, cx) -> Option<gpui::AnyElement>` | 354 | — |
| `fn added_to_workspace(&mut self, workspace: &mut Workspace, window, cx)` | 362 | — |
| `fn show_toolbar(&self) -> bool` | 370 | — |
| `fn pixel_position_of_cursor(&self, cx: &App) -> Option<Point<Pixels>>` | 374 | — |
| `fn preserve_preview(&self, cx: &App) -> bool` | 378 | — |
| `fn include_in_nav_history() -> bool`（关联函数） | 382 | — |
| `fn handle_drop(&self, active_pane: &Pane, dropped: &dyn Any, window, cx) -> bool` | 388 | — |
| `fn tab_extra_context_menu_actions(&self, window, cx) -> Vec<(SharedString, Box<dyn Action>)>` | 400 | — |

### 4.2 `pub trait SerializableItem: Item`（item.rs:409）

| 签名 | 行 |
|---|---|
| `fn serialized_item_kind() -> &'static str` | 410 |
| ★ `fn cleanup(workspace_id: WorkspaceId, alive_items: Vec<ItemId>, window: &mut Window, cx: &mut App) -> Task<Result<()>>` | 412 |
| ★ `fn deserialize(project: Entity<Project>, workspace: WeakEntity<Workspace>, workspace_id: WorkspaceId, item_id: ItemId, window: &mut Window, cx: &mut App) -> Task<Result<Entity<Self>>>` | 419 |
| `fn serialize(&mut self, workspace: &mut Workspace, item_id: ItemId, closing: bool, cx: &mut Context<Self>) -> Option<Task<Result<()>>>` | 428 |
| `fn should_serialize(&self, event: &Self::Event) -> bool` | 436 |

泄漏：WorkspaceId/ItemId（persistence 类型）+ Entity\<Project\>。→ trait 留 CORE（ItemId/WorkspaceId 本身可留 CORE，Bind/Column impl 移 SQL）；`deserialize` 的 Entity\<Project\> 由 workspace-project 适配为 WorkspaceModel trait。

`pub trait SerializableItemHandle: ItemHandle`（item.rs:439）：`serialized_item_kind@440`、`serialize(&self, workspace: &mut Workspace, closing: bool, cx: &mut App) -> Option<Task<Result<()>>>@441`、`should_serialize@447`；blanket impl for Entity\<T\> @450。

### 4.3 `pub trait ItemHandle: 'static + Send`（item.rs:476）

全部 62 个方法（行号）：
item_focus_handle@477, subscribe_to_item_events@478, tab_content@484, tab_content_text@485, suggested_filename@486, tab_icon@487, tab_tooltip_text@488, tab_tooltip_content@489, telemetry_event_text@490, dragged_tab_content@491, ★project_path(&self, cx) -> Option<ProjectPath>@497, ★project_entry_ids -> SmallVec\<[ProjectEntryId;3]\>@498, ★project_paths -> SmallVec\<[ProjectPath;3]\>@499, ★project_item_model_ids@500, ★for_each_project_item(&dyn project::ProjectItem)@501, buffer_kind@506, boxed_clone@507, can_split@508, clone_on_split(Option\<WorkspaceId\>)@509, added_to_pane@515, deactivated@522, on_removed@523, workspace_deactivated@524, navigate@525, item_id@526, to_any_view@527, is_dirty@528, ★capability -> language::Capability@529, toggle_read_only@530, has_deleted_file@531, has_conflict@532, can_save@533, can_save_as@534, ★save(SaveOptions, Entity\<Project\>, ...)@535, ★save_as(Entity\<Project\>, ProjectPath, ...)@542, ★reload(Entity\<Project\>, ...)@549, act_as_type@555, ★to_followable_item_handle@556, to_serializable_item_handle@557, on_release@558, to_searchable_item_handle@563, breadcrumb_location@564, ★breadcrumbs -> Vec\<HighlightedText\>@565, breadcrumb_prefix@566, show_toolbar@567, pixel_position_of_cursor@568, downgrade_item@569, workspace_settings@570, preserve_preview@571, include_in_nav_history@572, relay_action@573, handle_drop@574, tab_extra_context_menu_actions@581, can_autosave@586（默认实现）。

`pub trait WeakItemHandle: Send + Sync`（item.rs:592）：`id@593, boxed_clone@594, upgrade@595` → CORE。

### 4.4 project/collab 类型清单（本 trait 族出现的全部外部类型）

- project crate：`ProjectPath`、`Entity<Project>`、`ProjectEntryId`、`dyn project::ProjectItem`、`WorktreeId`（Pane::handle_deleted_project_item 参数，pane.rs:2603）
- language crate：`Capability`、`HighlightedText`、`language::Anchor`（FollowableItem::update_agent_location）
- client crate：`proto::view::Variant`、`proto::update_view::Variant`、`Arc<Client>`、`PeerId`（Followable* trait 族）
- persistence：`WorkspaceId`、`ItemId`
- workspace 自身：`Workspace`、`Pane`、`ItemNavHistory`、`ToolbarItemLocation`、`ViewId`、`CollaboratorId`

---

## 5. 事件枚举全变体

### 5.1 `Workspace::Event`（workspace.rs:1498，`impl EventEmitter<Event> for Workspace` @1659）

PaneAdded(Entity\<Pane\>) | PaneRemoved | ItemAdded{item: Box\<dyn ItemHandle\>} | ActiveItemChanged | ItemRemoved{item_id: EntityId} | UserSavedItem{pane: WeakEntity\<Pane\>, item: Box\<dyn WeakItemHandle\>, save_intent: SaveIntent} | ContactRequestedJoin(u64)[COLLAB] | WorkspaceCreated(WeakEntity\<Workspace\>)[COLLAB] | OpenBundledFile{text, title, language}（TBD：语言名解析属 ADAPTER） | ZoomChanged | ModalOpened | Activate | PanelAdded(AnyView) | WorktreeCreationChanged（→ ADAPTER）

### 5.2 `Pane::Event`（pane.rs:325，`impl EventEmitter<Event> for Pane` @532）

AddItem{item: Box\<dyn ItemHandle\>} | ActivateItem{local: bool, focus_changed: bool} | Remove{focus_on_pane: Option\<Entity\<Pane\>\>} | RemovedItem{item: Box\<dyn ItemHandle\>} | Split{direction: SplitDirection, mode: SplitMode} | ItemPinned | ItemUnpinned | JoinAll | JoinIntoNext | ChangeItemTitle | Focus | ZoomIn | ZoomOut | UserSavedItem{item: Box\<dyn WeakItemHandle\>, save_intent: SaveIntent} → 全 CORE

### 5.3 `MultiWorkspaceEvent`（multi_workspace.rs:108，emit @325）

ActiveWorkspaceChanged{source_workspace: Option\<WeakEntity\<Workspace\>\>} | WorkspaceAdded(Entity\<Workspace\>) | WorkspaceRemoved(EntityId) | ProjectGroupsChanged → CORE

### 5.4 `ItemEvent`（item.rs:122）

CloseItem | UpdateTab | UpdateBreadcrumbs | Edit → CORE

附（其余事件类型）：`PanelEvent`@dock.rs:27（4 变体）、`SidebarEvent`@117（SerializeNeeded）、`SearchEvent`@searchable.rs:30（2 变体）、`ToolbarItemEvent`@toolbar.rs:20（ChangeLocation）、`FollowEvent`@item.rs:1255（Unfollow）、`shared_screen::Event`@13（Close）、`ActiveCallEvent`@workspace.rs:9202（4 变体，COLLAB）、`SuppressEvent`@notifications.rs:71、`ModalOpenedEvent`（pub(crate)）@modal_layer.rs:125。

**Phase 2 #7 迁移状态**：中立载荷已入 core —— `SaveIntent`（item.rs）、`SplitDirection`/`SplitMode`（split.rs）、`ItemEvent`（item.rs）、`SearchEvent`+`SearchableItem` 泛化族（search.rs，query 改 `&dyn SearchQuery`、matches 走 `AnyVec<dyn Send>` 擦除）、`ToolbarItemEvent`/`ToolbarItemLocation`（toolbar.rs）、`PanelEvent`/`DockPosition`/`PanelSizeState`（panel.rs）。`Workspace::Event`/`Pane::Event` 枚举本体因变体引用 `Entity<Pane>`/`WeakEntity<Pane>` 随 #8（Pane 迁移）入 core；`FollowEvent` 归 workspace-collab；`SidebarEvent` 依赖 DockData 序列化，归 LayoutStore/面板阶段。serde/JsonSchema derive（SplitDirection/SplitMode/SaveIntent/PanelSizeState）推迟到 LayoutStore 接口阶段再引入。

---

## 6. WorkspaceDb 公开方法清单（LayoutStore trait 设计输入）

`pub struct WorkspaceDb(ThreadSafeConnection)`（persistence.rs:536；`impl Domain` @538；`impl WorkspaceDb` @1080-2702）。方法通过 `query!` 宏或手写生成，以下按可见性列出全部（行号为方法起始）：

**pub（对外，多为跨 crate 使用）**

| 方法 | 行 | 备注 |
|---|---|---|
| `next_id` (async) | 1836 | [TS-gate 见 @1744 上下文，实际为 `query!` 生成的 `pub async fn`] 分配 workspace id |
| `breakpoints_for_file` | 1933 | Bookmark/Breakpoint 表 → 或拆到独立 Db |
| `clear_breakpoints` | 1941 | 同上 |
| `delete_workspace_by_id` (async) | 2039 | |
| `recent_project_workspaces_ungrouped` (async) | 2062 | |
| `recent_project_workspaces` (async) | 2109 | |
| `delete_recent_workspace_group` (async) | 2115 | 引用 ProjectGroupKey → ADAPTER 接缝 |
| `garbage_collect_workspaces` (async) | 2164 | |
| `last_workspace` (async) | 2215 | |
| `last_session_workspace_locations` (async) | 2223 | |
| `update_timestamp` (async) | 2461 | |
| `set_toolchain` (async) | 2553 | toolchain 表，非布局 → TBD（可能归 workspace-project） |
| `fetch_trusted_worktrees` | 2664 | 信任表 → TBD（security 语义） |
| `clear_trusted_worktrees` (async) | 2698 | 同上 |

**pub(crate)（拆分后将成 LayoutStore trait 成员）**

| 方法 | 行 |
|---|---|
| `workspace_for_roots` | 1084 |
| `remote_workspace_for_roots` | 1091 |
| `workspace_for_roots_internal` | 1099 |
| `workspace_for_id` | 1224 |
| `save_workspace` (async) | 1497 |
| `get_or_create_remote_connection` (async) | 1692 |
| `remote_connection` | 1976 |
| `set_timestamp_for_tests` (async) [cfg(test)] | 2470 |
| `set_window_open_status` (async) | 2478 |
| `native_window_state` | 2492 |
| `set_centered_layout` (async) | 2500 |
| `set_session_binding` (async) | 2508 |
| `toolchains` (async) | 2515 |
| `save_trusted_worktrees` (async) | 2590 |

**私有辅助（不进 LayoutStore 但揭示表结构）**：recent_navigation_history@（impl 内）、bookmarks、breakpoints、user_toolchains、get_or_create_remote_connection_internal、get_or_create_remote_connection_query、recent_workspaces(+query)、session_workspaces(+query)、remote_connections、remote_connection_from_row、all_paths_exist_with_a_directory、get_center_pane_group、get_pane_group、save_pane_group、save_pane、get_items、save_items、trusted_worktrees。

---

## 7. 依赖 workspace crate 的公开面统计口径说明

- 每个 `pub type/trait/enum/const/fn` 记 1 项；每个 re-export 名称记 1 项；每个 impl 公开方法记 1 项；每个 `actions!` 中的 action 记 1 项；derive-Action struct 记 1 项（不重复计其方法）。
- [TS]（test-support）项计入对应归属层但单独标注；`#[cfg(test)]` 项（含 `Workspace::init_test` workspace.rs:19257、multi_workspace_tests.rs 全文）不计。
- `pub(crate)` 项统一记为 DROP-INTERNAL（仅 §6 WorkspaceDb 按要求详列，其余在文中顺带列出供迁移核对）。

---

## 8. `impl EventEmitter` 汇总（证据表）

| 实体 → 事件 | 证据 |
|---|---|
| Workspace → Event | workspace.rs:1659 |
| Pane → Event | pane.rs:532 |
| MultiWorkspace → MultiWorkspaceEvent | multi_workspace.rs:325 |
| ModalLayer → ModalOpenedEvent(pub(crate)) | modal_layer.rs:127 |
| Panel 实现者 → PanelEvent | dock.rs:36（trait bound） |
| ToolbarItemView → ToolbarItemEvent | toolbar.rs:24（bound） |
| WelcomePage → ItemEvent | welcome.rs:514 |
| LanguageServerPrompt → DismissEvent/SuppressEvent | notifications.rs:437-438 |
| SecurityModal → DismissEvent | security_modal.rs:56 |
| SharedScreen → shared_screen::Event | shared_screen.rs:45 |
| ActiveFileName → ToolbarItemEvent | active_file_name.rs:51 |
| InvalidItemView / ThemePreview → ()（空事件） | invalid_item_view.rs:70, theme_preview.rs:77 |

---

## 9. TBD 汇总（需人工决策）

1. ~~`CollaboratorId`（workspace.rs:1371）~~ **已定稿（Phase 2 #6）**：CORE 定义中性 `LeaderId { Peer(u64), Agent }`（workspace_core/src/leader.rs）；`CollaboratorId` 本体归 workspace-collab，在边界处 `PeerId→LeaderId::Peer`、`Agent→LeaderId::Agent` 映射。
2. ~~`PaneRenderContext`（pane_group.rs:324）~~ **已定稿（Phase 2 #6）**：不引入注册表。`PaneGroup::render` 继续以 `&dyn PaneLeaderDecorator` trait-object 入参作为 CORE↔COLLAB 接缝（render 路径只调 `decorate`/`active_pane`/`workspace` 三个方法）。`PaneRenderContext`、`FollowerState` map 与 collab 感知的 `decorate` 实现移入 workspace-collab；`decorate` 返回纯 gpui 的 `LeaderDecoration { border: Option<Hsla>, status_box: Option<AnyElement> }`（workspace_core/src/leader.rs）。`PaneLeaderDecorator` trait 本体与 no-op `ActivePaneDecorator` 需引用 `Entity<Pane>`/`WeakEntity<Workspace>`，随 #8（Pane/PaneGroup 迁移）落入 core。
3. ~~`item.rs::HighlightedText / Capability`~~ **已解决（Phase 1 门 1）**：`language::Capability` → CORE `ItemCapability { ReadOnly, ReadWrite }`；`HighlightedText` breadcrumbs → `Vec<AnyElement>`（workspace_core/src/item.rs）。
4. ~~`dock.rs::proto::PanelId` re-export 与 `panel_index_for_proto_id`（dock.rs:539）~~ **已定稿（Phase 2 #6）**：CORE Dock 使用不透明 `PanelSlotId(pub u64)`（workspace_core/src/panel.rs）；proto::PanelId↔PanelSlotId 映射由 workspace-collab 在协议边界完成。
5. `sidebar_side_context_menu`（multi_workspace.rs:69）：agent_settings+telemetry 依赖。
6. `path_link::resolve_open_target`（path_link.rs:138）：策略像 CORE、实现读 worktree（ADAPTER）。
7. `focus_follows_mouse.rs`：CORE 元素 trait 但参数是 SETTINGS 结构体（可复制该 struct 到 CORE 解决）。
8. `TerminalProvider/DebuggerProvider`（workspace.rs:328/337）：计划未明确归属；含 WorktreeId/DebugScenario → ZED+ADAPTER。
9. `WorkspaceDb` 的 toolchain/trusted_worktrees/breakpoints 表：非"布局"职责，拆分时归属 workspace-sqlite 还是 workspace-project/security 待定。
10. `last_opened_workspace_location` / `flush_windows_serialization`：SQL 与 OPEN/ZED 的接缝函数。
11. `PreviousWorkspaceState`（workspace.rs:1357）：字段 DockStructure（SQL 类型）被 worktree 切换（ADAPTER）使用。
12. `SecurityModal::new`（security_modal.rs:309）：计划归 ZED，但签名用 project::WorktreeStore/RemoteHostLocation，实际必须先过 ADAPTER 抽象。

---

## 10. 扫描中发现的意外耦合点

1. **`Workspace` 结构体字段直接包含 `Entity<Project>`、`GlobalAnyActiveCall`、`mpsc::UnboundedSender<(PeerId, proto::UpdateFollowers)>`、`Arc<AppState>`**（workspace.rs:1604/1615/1616/1618）：Workspace 根视图无法"只依赖 gpui"，需要把 project 与 leader-update 通道都接口化。
2. **`Pane::Event::ActivateItem{local: bool}` 无碍，但 `PaneRenderContext` 把 `AppState + Entity<Project> + AnyActiveCall` 塞进了本应纯布局的 pane_group**（pane_group.rs:324-331），且 `PaneLeaderDecorator::decorate` 的默认实现（@372-440）内嵌大量 collab 渲染逻辑 —— CORE/COLLAB 切分线正好穿过一个 trait impl。
3. **`item.rs` 的 `Item::save/save_as/reload/discarded/active_project_path` 与 `ItemHandle` 同名方法** 以 `Entity<Project>`/`ProjectPath` 为一等参数（item.rs:217-326, 497-554），共 11 处；`Workspace::open_project_item` 等还依赖 `register_project_item` 全局 registry（workspace.rs:1174）—— 泛化面比 "Item/ItemHandle/SerializableItem 三个 trait" 的直觉更大。
4. **`dock.rs` re-export `proto::PanelId` 并暴露 `panel_index_for_proto_id`/`Panel::remote_id`**（dock.rs:34/88/116/539）：Dock 号称 CORE 但 proto 已渗入。
5. **`persistence.rs::WorkspaceDb::get_or_create_remote_connection`**（persistence.rs:1692-1976）在"布局数据库"里存 remote connection（SSH/DevContainer）记录并返回 `RemoteConnectionOptions`：workspace-sqlite 无法只依赖 gpui/collections/util/theme，需要把 remote_connection 表剥离或接口化。
6. **`Workspace::open_path` 家族同时承担 "item 打开" 与 "workspace 打开"（`open_paths` 方法 @4010 与顶层 `open_paths` @11131 重名且分属 CORE/OPEN 两层）**，门面层需避免 re-export 冲突。

<!-- COUNTS
CORE,SQL,COLLAB,OPEN,SETTINGS,ZED,ADAPTER,FACADE,DROP,TBD
501,57,49,21,27,56,74,3,54,27
total=869 (approx, manual tally ±5%)
-->
