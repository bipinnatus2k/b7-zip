# ADR-0003 Jobs 域：作业服务与前端对接

- 状态：accepted（2026-11-02 grill 会话 15 项裁决定稿；M1 已随定稿实施；2026-11-14 增补 M4 修订：解压对话框去密码化 + 默认目标走共享契约 + 高级选项五项，见决定 13）
- 起因：ADR-0002 落地时明确"任务编排（压缩/解压作业）不属于 ArchiveService"，归 Jobs 域后续规划。本 ADR 给出该规划：压缩后端（`task::Jobs` + 引擎）与前端（ely 新壳）的对接缝。定稿时前端现状：壳已重建、文档层为 MockArchiveItem 占位、`NewArchiveDialog` 动作已被 welcome/工具栏/标题栏/ctrl-n 派发但无 handler、`new_archive_ui` 是空壳、无任何进度 UI。后端现状：`task::Jobs`/`JobHandle`/六个 builder/持久化表单 Options 全部就绪并有测试，GUI 侧此前零调用。
- 前置共识（沿用既有判据，不重新裁决）：同步快编辑走 session 方法；长时带进度作业走 `Jobs::submit`；一次性引擎查询直接调 engine port。密码永不入 spec/持久化表单，只在 `submit` 参数里走一程。

## 决定

### 接缝与接线

1. **接缝位置**：`app_services` 新增第三个服务 `JobService`（Entity + `EventEmitter<JobServiceEvent>`），`AppServices` 聚合增加成员。形态完全对齐 ADR-0002 的推演条款（实体服务 + 全局聚合，业务状态禁入全局）。`task` crate 保持 UI-free、接口零改动（gpui 依赖不进 task）。
2. **引擎接线**：`app_services::init` 尝试 `Bit7zEngine::new(locate_dll().as_deref())`，成功则 `ArchiveAvailability::Ready(Arc)`，失败则 `Unavailable(原因)`；同一 availability 同时喂给 `ArchiveService` 与 `JobService`（后者经 `task::Jobs::new(Some/None)`）。这是 ADR-0002 预告的"届时 init 传真引擎"。引擎不可用是产品状态（CONTEXT.md 引擎可用性）：入口闸门据此降级，提交口据此拒绝。
3. **JobService 接口**（一个提交方法 + 只读列表）：

   ```rust
   pub enum SubmitError { EngineUnavailable }
   pub enum JobServiceEvent {
       Started(Entity<Job>),
       Finished(Entity<Job>, JobOutcome),
   }
   impl JobService {
       pub fn submit(&mut self, spec: JobSpec, password: Option<&Password>, cx: &mut Context<Self>)
           -> Result<Entity<Job>, SubmitError>;
       pub fn active(&self) -> &[Entity<Job>];
       pub fn recent(&self) -> &VecDeque<Entity<Job>>;   // 完成作业滚动保留（上限 16），供面板回看
   }
   ```

   深度：submit 内部隐藏引擎可用性兜底、worker 线程、事件搬运、控制面簿记、生命周期管理（active→recent 滚动淘汰）；`password_hint` 规范化沿用 `task::Jobs::submit`（不变式不动）。删除测试：删掉本模块，每个对话框都得自起线程、搬事件、管取消/暂停/冲突——复杂度在 N 个调用点重现。

4. **Job 实体**（每作业一个；进度是业务状态 → Entity，非全局非 Render）：

   ```rust
   pub enum JobPhase {
       Running,                                  // 进度快照见 JobProgress
       AwaitingConflict { path: SharedString },  // OverwriteConflict 中继
       Finished(JobOutcome),
   }
   pub enum JobOutcome { Succeeded, Cancelled, Failed(TaskErrorKind, SharedString) }
   pub enum JobEvent { Finished(JobOutcome) }
   impl Job {
       pub fn title(&self) -> &SharedString;      // 由 spec 派生，如"正在压缩 → out.7z"
       pub fn phase(&self) -> &JobPhase;
       pub fn progress(&self) -> &JobProgress;    // processed/total/当前文件
       pub fn is_paused(&self) -> bool;           // 暂停是控制标志，不是相位
       pub fn cancel(&mut self);
       pub fn set_paused(&mut self, paused: bool);
       pub fn answer_conflict(&mut self, overwrite: bool) -> bool;
   }
   /// JobEvent 只有一个变体：进度与冲突转变是普通 notify（观察者重读 phase/progress），只有终态转变是类型化事件。
```

   实现注：草案中的 `Paused` 相位变体在实施时简化为暂停标志（`Job::is_paused` 转发 `JobHandle`，暂停期间事件流本就停止，Running 快照保持原样）——避免相位往返的双源；`JobEvent` 相应只剩终态一个变体。控制方法实现为携带 `&mut Context<Self>`（notify 所需，与上方签名草图的差异）。`AwaitingConflict` 下的作业收到进度/文件事件时自动回到 Running——这是 cancel 以 skip 解围后 worker 复跑的事件侧转移，与决定 11 的应答侧转移互补。JobService 对每个活动作业持一条订阅，完成时延迟回收——订阅存活会永久钉死历史 Job 实体。控制方法全部转发 `JobHandle`，语义不复制。

   **事件泵 = 定时轮询**（承重决定，grill Q2 确认）：`Job` 构造时 `cx.spawn` 循环——update → `handle.events().try_recv()` 排干并推进 phase → `background_executor().timer(100ms)`。收益：(a) task 零 API 改动；(b) 测试完全确定性——虚拟时钟驱动、mock 引擎瞬时完成、无真实线程竞态；(c) 泵以 Finished 或实体释放退出（无孤儿任务）。代价：事件呈现最坏延迟 100ms（取消/暂停走 flag 不受影响）。若未来高频事件被证伪，备选是 `JobHandle::take_events` + `spawn_dedicated` 桥接 smol channel，接口形状不变。

### 竖切与里程碑（grill Q1/Q10/Q11/Q12）

5. **Compress 竖切先行**（推翻 2026-09-22"Extract 竖切先行"旧定案）：(a) `NewArchiveDialog` 动作已在壳内悬空待收；(b) 压缩作业没有覆盖冲突支线，切片最短；(c) extract 竖切反而依赖任务面板先存在（冲突应答落在其上）。里程碑：
   - **M1（已实施）**：引擎接线 + JobService/Job + 测试，纯 app_services。
   - **M2**：压缩最小闭环——入口闸门 + 对话框（源/目标/格式 7z/zip/等级/密码+确认/加密文件名；solid 与分卷缓做，builder 留默认）+ 提交 + 状态栏段 + hosted 任务面板（进度/暂停/取消）+ 完成 toast。
   - **M3**：last-used 持久化（`new-archive.*` keys! 声明、`base(CompressOptions)` 播种、**对话框 OK 即回写**——无论提交成败，表单值是用户选的；密码字段永不回写）+ `TaskErrorKind` 分类文案。
   - **M4（已实施）**：铺开 Extract + TestJob。入口走 shell verb——`pump_open_request` 的 Decompress/Test 经主窗口宿主路由（verb 无自带窗口；作业是进程级能力，窗口归属只是呈现），文档 Tab 是第二入口（随文档层）。解压对话框：目标目录默认归档所在目录、**不持久化**（每归档各自推导——有意偏离 `ExtractOptions` 的持久化形状，回写只含覆盖策略 `extract.overwrite`）；范围 v1 固定整个归档（选择随文档层落地）。冲突应答按决定 11 落在任务面板行内（覆盖=Danger / 跳过），engine 停车期间该行以应答面替换进度条。
   - **对话框落点**：`crates/dialogs/new_archive_ui`（复用既有脚手架，workspace 壳保持薄）。

### 运行边界（grill Q4/Q13/Q14/Q6）

6. **作业是进程级能力，不绑发起窗口**：窗口关闭作业继续；完成通知落每窗口的 Toaster——各窗口订阅 JobService 的 Finished 事件、推送各自的 toast 栈（订阅随窗释放；M2 实施修订：草案的 `App::subscribe` 进程级永久订阅形态被每窗订阅取代，呈现效果不变——常驻主窗口照常收到，窗口全关时作业仍在跑、恢复窗口后可见面板结果）；任意窗口可开任务面板看全部作业；"从哪个文档发起"的关联展示等文档层落地再议。
7. **进度面形态**：状态栏段显示"N 个作业"+ 按总字节聚合的进度条，无作业时整段退场；点击 `open_hosted` 开任务面板（对齐 Settings 的承接方式），暂停/取消按钮只放在面板里。dock 化等 dock 体系稳定后再议。
8. **退出**：退出时若有活动作业，弹确认（"有 N 个作业进行中，退出将中止它们"，复用 main.rs 的 app 级 `window.prompt` 先例）；确认后直接退，不逐个 cancel（进程退出即终止 worker，cancel 置位无人观察），settings 落盘走既有 `on_app_quit`。
9. **取消后的半成品**：压缩被取消时**保留半成品目标文件并在 UI 标注"目标可能不完整"，绝不自动删除**——覆盖场景下原文件已被截断，删半成品是二次伤害；新建场景下自动删用户自定义路径的文件有误删面。
10. **完成提示 v1**：成功/失败/取消一律 ely toast；P8 的系统通知链路（后台完成通知 + Restore 动作 + 托盘镜像）随托盘切片恢复。

### 冲突契约（grill Q7）

11. **`AwaitingConflict` 永久停车等应答，无超时自动应答**：应答面不依赖发起对话框（extract 对话框提交后即关）——任务面板做兜底消费者（M4 给面板加覆盖/跳过按钮）。取消动作以 skip 解围（`JobHandle::cancel` 现有语义）。自动 skip 是静默丢文件，自动 overwrite 更不可接受，均不做。v1 期间只有 Compress 作业，无实际暴露。

### 可用性（grill Q9）

12. **引擎可用性是 boot 期不变事实**：两服务 init 双读同一次构造结果，不做运行时订阅（YAGNI）；代码注释声明"若将来可用性变运行时可变（如热插拔），JobService 需订阅 ArchiveService"。

### 解压对话框修订（2026-11-14 增补，M4 复核）

13. **解压不再二次询问密码；默认目标走共享契约；高级选项五项**：
    - **密码**：文档打开流程已解决密码（会话持有），解压对话框删除密码字段；密码作为 `open_for` 参数随提交走一程（ADR-0003 既有铁律不变——仍不进 spec/持久化）。shell verb 无会话密码时传 `None`（未加密归档的自然形态）。
    - **默认目标**：`task::default_extract_target` = 归档所在目录 + 去后缀名（复合后缀整剥，`a.tar.gz`→`a`），单源 `shell_contract::extract_target_dir`（ADR-0008 契约，executor 菜单同规则）；目标目录不存在时 runner `create_dir_all` 自动创建。持久化形状修订：`ExtractOptions.destination` 仅在用户改动后持久化，回放时空值保持逐归档推导（原"完全不持久化"的偏离由对话框默认值落地取代）。
    - **高级选项**（`JobSpec::Extract` 新五字段，`JOB_FILE_VERSION`→4）：`flatten`（bit7z `retainDirectories(false)`，条目全落目标根）；`keep_broken`（7z `kKeepBroken`，CRC 失败仍写出；无 `ISetProperties` 的格式静默忽略）；`delete_source`（完全成功后删归档；空归档 no-op 不删）；`background`（worker 线程 `THREAD_MODE_BACKGROUND_BEGIN`，任务结束恢复）；`open_folder`（呈现意图——`JobService::submit` 捕获进 `Job::open_folder_path`，AppHost 在 Finished+Succeeded 时以 Explorer 打开目标目录；Windows-only，D16）。
    - 旧 executor 兼容：v4 文件被 v3 executor 拒绝（既有版本闸行为），shell/CLI/菜单三处同步补齐新字面量字段。

## 依赖图变化

- `app_services` += `task`、`password`（均为 workspace 依赖；task 不依赖 gpui，传递安全）。
- `workspace` += `app_services`；`new_archive_ui` += `app_services`/`task`/`settings`/`password`/`app_action`/ely 系。
- `task`、`bit7z`、`session`：无变化。

## 测试策略

接口即测试面（gpui::test + mock 引擎，与 UI 同一条缝）：

- **Job 契约**用 `JobHandle::replay` + 测试自控事件通道：完全确定性（无真实线程），覆盖进度/文件/冲突中继/应答/取消解围/收尾，测试末尾发 Finished 让泵退出（run_until_parked 不挂）。
- **测试执行器发现**（M1 实施中查实）：gpui-pre 0.3.10 的 `run_until_parked` 只执行已到期任务，**不推进虚拟时钟**——泵每轮停在 100ms 定时器上，需显式 `advance_clock(POLL_INTERVAL)` 驱动（测试helper `advance_until` 固化该节奏）。
- **服务级集成**用瞬时 mock 引擎（立即 Ok / 自旋至 cancel 旗标 / on_conflict 阻塞至应答）：submit → run_until_parked → outcome 与事件计数断言；无引擎 submit → `EngineUnavailable`。
- mock 引擎操作瞬时/可驱动，永不永久阻塞（forbid_parking 安全：泵循环有退出路径）。
- 对话框校验纯函数化（读输入 → CompressJob → into_spec 断言），UI 断言走 reader（COMPONENT_TEST_RULES / mandate D8）。

## 考虑过的替代方案

- **JobService 每次提交时向 ArchiveService 借引擎**：保证可用性永不分叉，但绕开 `task::Jobs`（其 submit 承担 password_hint 规范化），且可用性是 boot 期不变事实——双服务共享同一 Arc 即可（决定 12）。
- **JobHandle + spawn_dedicated 转发线程（push 泵）**：延迟最低，但需要给 task 加 `take_events` API、引入真实线程时序破坏测试确定性；留作证伪后的切换路径（决定 4）。
- **进度面板做成 dock 面板（P4 形态）**：作业的跨窗口性质与 dock 的窗口从属不匹配；v1 hosted（决定 7）。
- **JobService 提供按类型的便捷方法（submit_compress 等）**：builder 已承担"表单提交后是什么"，一个 submit 是最小面。
- **把进度 UI 塞进 Job 实体（Render）**：违反本仓库 Render 命名与状态/视图分层铁律；Job 是纯状态实体，渲染归 JobsPanel/JobsSegment。
- **退出确认后逐个 cancel**：无效功——进程退出即刻终止 worker，flag 无人观察（决定 8）。
- **冲突超时自动应答**：自动 skip 静默丢文件，自动 overwrite 不可接受（决定 11）。
- **取消后自动删除半成品**：覆盖场景二次伤害 + 误删面（决定 9）。

## 后果

- M1 落地后 `ArchiveService` 首次携带真实引擎；GUI 提交链路（JobService→TaskRunner→引擎）就绪待 M2 消费。
- P8 时代的 ProgressPanel/系统通知实现未随新壳迁移；以 JobsPanel + ely toast 替代其角色，旧代码按惯例保留待清理裁决。
- ~~多个作业并行提交时引擎 Mutex 排队串行执行，两个 Job 实体可能同时显示 Running——已知现实，总进度按字节聚合仍平滑。~~（2026-11-06 修订：引擎已改为**按归档路径加锁**——不同归档的任务真正并行，同归档操作仍串行；原"跨引擎实例单线程"判断被并发契约测试证伪为过度保守。见 `crates/bit7z/tests/engine_concurrency.rs`。两个 Job 实体可能同时显示 Running，总进度按字节聚合仍平滑。）
- executor/CLI/shell 扩展继续走 job 文件跨进程契约，不经过本接缝；边界不变。
- 2026-09-22 记忆中"Extract 竖切先行"的定案由本 ADR 决定 5 取代。
- 决定 13 落地后，解压对话框与 executor 菜单的"解压到子文件夹"共享同一默认目标契约；executor 的 job 文件从 v3 升到 v4（旧版拒绝新版文件为既有行为）。
- `kKeepBroken` 只对 7z 系（带 `ISetProperties` 的 codec）生效；zip/tar 等静默忽略——文档与对话框文案均按"尽力而为"陈述，不承诺全部格式。
