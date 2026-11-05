# ADR-0004 文档层：ArchiveDocument 与新壳的对接

- 状态：accepted（2026-11-03 grill 裁决定稿；Q5 推翻推荐项——密码重试用独立窗口对话框；DL1 已随定稿实施）
- 起因：ely 壳重建后文档层一直是 MockArchiveItem 占位（`crates/workspace/src/components/mock_archive.rs` 自述"The document layer will replace this"）。真实资产齐备且未接：`crates/session`（ArchiveSession：异步打开、Overlay 编辑、watcher、changeset、密码管理；SessionStore 线程安全注册表）、`crates/explorer`（ArchiveExplorer：TableView 文件表、`set_session` 后挂、导航/右键菜单/事件、reactive_signals 行快照）、ely `navigation::Breadcrumb`、`app_action` 的整套归档动作词汇（TestActiveArchive/ExtractSelected/DeleteSelected/RenameEntry/NavigateUp…）。ADR-0003 的作业缝（JobService）就绪，等待文档层成为第二个消费面。
- 前置共识（沿用既有判据）：同步快编辑走 session 方法；长时带进度作业走 ADR-0003 的 JobService；一次性查询直接调 engine port。explorer/session 按[[模块所有权]]纪律只复用不改写（Signal 直存为 mandate F2 已登记现状）。

## 决定

1. **模块与接缝**：新特性 crate `crates/archive_document`，按 coding-guides 的 capability-crate 原则把"压缩文档"能力的模型、视图、命令、对话框收在一个公开边界后。它组合 session + explorer，对外只暴露三样：`ArchiveDocument::open(path, engine, window, cx) -> Entity<Self>`（**引擎句柄由调用方注入**——accept dependencies 原则：闸门留在 AppHost，文档 crate 不依赖 app_services，测试直接注入 mock 引擎）、`workspace_core::Item` 实现（窗格缝的第三个 adapter，与 WelcomeScreen/MockArchiveItem 并列）、以及少量事件/读取器。AppHost 只把 `add_archive_item` 里的 MockArchiveItem 换成它，其余壳逻辑不动。
2. **状态机（MVI，业务状态住实体）**：

   ```rust
   enum DocumentState {
       Loading { path: PathBuf },
       Failed { path: PathBuf, failure: OpenFailure },  // WrongPassword → 内联密码重试
       Ready { session: Arc<Mutex<ArchiveSession>>, explorer: Entity<ArchiveExplorer> },
   }
   ```

   `open()` 注入引擎句柄（重试与克隆复用文档持有的同一 Arc）、同步建 Loading 实体（Tab 立即出现），后台线程跑 `ArchiveSession::open`（engine.list 可能慢），完成经 cx 回前台转 Ready/Failed。密码重试自包含（**Q5 裁决：独立窗口对话框**，推翻草案的内联字段推荐）：头加密归档 open 失败落 Failed——分类上 **WrongPassword → NeedsPassword**（引擎的密码信号；泛化 OpenFailed 可能是坏文件，密码无益，归 Other 显原因，M1 实施修订），Failed 态渲染失败原因与「输入密码…」按钮（模型实体无窗口可宿对话框，按钮是其唤起入口；取消/Esc 留在 Failed 态；非密码失败提供「重试」）；AppHost 永远不见密码逻辑。仅头加密归档走此路径——内容加密归档可正常打开，密码缺失的 WrongPassword 发生在解压/提交时，归 DL2/DL3 的作业失败重试。
3. **watcher 驱动**：Ready 态由文档实体的定时循环（`cx.spawn` + `background_executor().timer`，250ms）驱动 `session.poll_events()`，变化时经 explorer 的刷新通道反映到表；分屏克隆体各自 spawn 泵（共享 session 不免各自轮询）。循环在测试编译中被门掉（`any(test, feature = "test-support")`——无限定时循环与 `run_until_parked` 不共存），轮询循环体的行为归 DL3 的脏状态测试直测，watcher 语义由 session crate 自身测试覆盖。
4. **身份与单 Tab 规则**：`Item::tab_content_text` = 文件名；`AppHost::find_archive_item` 的路径匹配改下cast ArchiveDocument（替换后删除对 MockArchiveItem 的匹配）。`clone_on_split` = 共享同一 session Arc 的新文档实体（同文档双视图）。SerializableItem（重启恢复打开的 Tab）延后——现工作区恢复本就不恢复归档 Tab。
5. **状态栏与工具栏**：`ActiveItemSummary` 的下cast 目标换成 ArchiveDocument（Loading → "正在打开…"，Ready → 条目摘要，Failed → 失败简述）。文档工具栏段（ely Breadcrumb + 上级 + 动作按钮）作为 pane toolbar segment 挂载，仅 Ready 态可见。
6. **竖切与里程碑**：
   - **DL1 读路径**：打开→浏览闭环——异步打开、三态、密码重试、explorer 表、Breadcrumb 导航（含 Activated 进目录）、状态摘要、单 Tab 规则。无编辑无作业。
   - **DL2 作业入口**：工具栏段接 Test verb（TestActiveArchive → TestJob）与解压（整包 + **选择区**：explorer `SelectionChanged` → 行索引 → `ExtractJob::items`，复用 M4 对话框并预填）；`ExtractSelected`/`TestActiveArchive` 动作获得真实 handler。
   - **DL3 编辑闭环**（提交闭环=DL3a 已实施，删改/拖入=DL3b 待做）：提交走 **Jobs**——`task` 新增 `JobSpec::Update { archive, ops }`（EngineOp 补 serde、runner 分支、executor 免费获得，JOB_FILE_VERSION 升 2 让旧 executor 干净拒绝）；session 拆出 `prepare_commit`（重列 stale 索引 + changeset→ops）/`complete_commit`（**apply_committed 部分折叠**——提交飞行中的新编辑保持 dirty 不误折 + 重列索引），失败/取消的 job 回落标 `mark_indices_stale`（半改归档禁用旧索引）。文档层编排：一次提交一个 Update 作业、pending 去重（同一快照不可双发）、pane 的 save Task 经 oneshot 拿到收尾结果。已知边界：Update 是单次引擎调用——无进度事件、无中途取消回点，作业面板以不定态进度条呈现，取消只在调用边界生效；提交被拒（引擎中途死掉）在工具栏路径仅记日志，用户可见提示由作业管线自身承载（降级提示的 toast 化归 DL4 一并裁决）。变更列表 UI（hosted 面板：`session.changes()` 行 + 逐行放弃）与工具栏 提交（dirty 门）/变更 按钮已落。
   - **DL4 P8 余项**（已实施，四笔 commit f4fd2294/8745b405/f8d392a9/75dcd289）：两笔债务先行——**会话进程级登记**：`AppServices` 增 `SessionService`（封装既有线程安全 `SessionStore`），文档 open 成功即 `register_shared`（重试换主则先注销，Drop 时幂等注销，分屏克隆共用 id）；**提交拒绝可见化**：`app_services::ToastHub` 注册每窗 toaster（AppHost 启帧即登记），`push_toast_everywhere` 广播式送达（同作业完成 toast 语义），begin_commit 的准备失败/引擎不可用两种当场拒绝除日志外发「提交被拒」toast，飞行中拒绝自愈不发。**预览栏**为文档内底部条（不再做 dock 面板——激活/选择即文档内事件，抽查后否决壳层新增活动文档跟踪设施）：选择/激活文件装载一次 `extract_to_buffer`（已在档条目）或 `session::read_uncommitted`（新增未提交条目），`image::guess_format` 嗅探 Png/Jpeg/Webp/Gif（同 gpui 解码路径一致）→ 图片（≤5 MB），否则 UTF-8 文本（≤500 KB），二进制与超限一律落拒绝文案；完成装载进 LRU 10 条，代数计数丢弃过期装载，关闭按钮收条缓存仍留。**注释**：开后台读 `archive_comment`（引擎无写注释操作 → 只读 viewer，工具栏 注释 按钮仅在有注释时出现，hosted 窗口单段滚动文本）；**属性对话框**（`ShowProperties` alt-p/工具栏 属性 按钮）：有选中走条目页（EntryRow 全字段 + 大小 KB 进制格式化），无选中退归档页（路径/条目数/引擎 `is_encrypted`+`is_header_encrypted` 一次性读/开档密码存在与否但不回显）。**工作区模式**：`NewWorkspaceDialog`（ctrl-shift-n）经引擎门开 `ArchiveDocument::open_blank`——无路径身份（`find_archive_item` 跳过 blank 不撞空路径）、标题/摘要/面包屑根「新建工作区」、解压/测试/提交动作与工具栏段在 blank 上死端，导出替位；`ExportWorkspace`（alt-e 新绑定）/Ctrl+S/工具栏 导出… 共用一条导出流：`session::export_manifest`（工作目录文件清单,按档内路径排序、仅文件项），`prompt_for_new_path` 选目标（扩展名 .zip→Zip 否则 7z,密码不参与导出),一个 `CompressItemsJob` 携全部清单、其回复由 pane save Task 等待（成功后工作区保持 dirty 不折叠——导出只写出，源仍是编辑区）；空工作区先 toast 拒绝再弹框，取消对话框回 Ok（close prompt 安静收尾）。已知边界：导出无密码项、无保留符号链接开关（引擎压面无对应 knob）、`SaveEditRecord`/`OpenWorkspaceRecord` 两动作仍缺 (P8 记录存档功能未迁移)。
7. **CONTEXT.md**：「压缩文档」词条已覆盖概念，不新增词条；实现名词（ArchiveDocument）不进词汇表。

## 测试策略

接口即测试面：`ArchiveDocument::open` + Item 契约用 gpui::test + 注入的 mock 引擎（瞬时 list / 需密码 / 损坏三模式）——Loading→Ready 转换、单 Tab 规则、状态摘要、密码失败→Failed 态；watcher 轮询用 `advance_clock` 驱动（ADR-0003 节奏）。explorer/session 自身已有测试，不重测。DL3 的 JobSpec::Update 在 task 层测（spec 往返 + runner mock 分支）。

## 考虑过的替代方案

- **文档层放 workspace/components**：违反 coding-guides"app shell 不含 feature 逻辑"；归档域能力（session 生命周期、密码、作业编排）会灌进壳 crate。
- **explorer crate 长成文档层**：explorer 是视图资产（TableView 宿主），塞入会话编排混淆其单一职责；且模块所有权纪律要求复用不重写。
- **提交走同步 session.commit + 后台线程**：绕开 Jobs——丢失进度/取消/冲突/完成提示的既有全部支线，与 ADR-0003 分工判据冲突（长时带进度作业必须走 Jobs）。
- **密码重试做成独立对话框模块**：失败态内联字段更短，且失败本身就是文档状态机的一态；独立对话框留给 DL4 的属性/预览等再评估。
- **用 reactive_signals 重写 explorer 状态为 Entity**：F2 已登记为现状，explorer 是既有资产；重写违反模块所有权纪律且无对应收益。

## 裁决记录（2026-11-03 grill）

1. crate 落点 = 独立 `crates/archive_document` ✓
2. 竖切顺序 = DL1→DL4 ✓
3. 提交 = JobSpec::Update（engine 补 serde）✓
4. DL1 落地后删除 MockArchiveItem ✓（连同面向 mock 的 ArchiveToolbarItem 占位段一并退役）
5. 密码重试 = **独立窗口密码对话框**（推翻内联推荐；Failed 态保留再唤起按钮）

## 裁决记录（2026-11-05 评审复查）

**组件间访问边界 = 所有者信封**：视图组件可以读文档的公开读取器、或经文档公开方法发意图；不许 (d) 拿文档内嵌的 explorer 实体直接驱动（DL2 面包屑/上级原为 `explorer().update()` 直调）、(e) 直写文档字段（预览条 ✕ 曾 `document.preview = None`）、(f) 自锁文档内部的 session（变更列表/属性页曾自持锁取数）。整改后：`ArchiveDocument` 暴露 `navigate_to`/`navigate_up`/`current_dir_path`（面包屑数据）、`change_rows`（面板只读）、`close_preview`（意图）、`archive_brief`（属性页取条目数+是否有密码的布尔——顺带把密码值从索引缝撤掉，只留布尔）；toolbar/dialog/panel 全部改走这层。保留的观察通道：视图观察文档或其子实体收刷新新闻不算读写；侧栏 FilesPanel 观察 explorer（watcher 刷新只 notify explorer 的现状）如需收敛，由文档在刷新时补 `cx.notify` 转发——另行裁决。

## 后果

- AppHost 的文档接缝只剩身份匹配与挂载；壳不再含归档语义。
- JobService 获得第二个消费面（DL2 起）；DL3 后 JobSpec 覆盖全部七类操作。
- MockArchiveItem 退役（裁决 4 决定去留）；旧 P8 ArchiveWorkspace 的 git 历史是参考实现，不迁移代码。
- explorer/session 零改动（DL1-DL2）；DL3 仅 task 增 Update 规格。会话临时目录的进程级登记（SessionStore 接 AppServices）延后到 DL3——DL1 文档实体直接持有 session Arc，临时目录沿既有"下次启动清理"策略。
- explorer 的 `refresh`/`rows`/`set_session` 公开面已够 DL1 使用，explorer crate 零改动。
