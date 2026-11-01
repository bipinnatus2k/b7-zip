# ADR-0003 Jobs 域：作业服务与前端对接

- 状态：proposed（2026-11-02 草案，待裁决）
- 起因：ADR-0002 落地时明确"任务编排（压缩/解压作业）不属于 ArchiveService"，归 Jobs 域后续规划。本 ADR 给出该规划：压缩后端（`task::Jobs` + 引擎）与前端（ely 新壳）的对接缝。前端现状：壳已重建、文档层为 MockArchiveItem 占位、`NewArchiveDialog` 动作已被 welcome/工具栏/标题栏/ctrl-n 派发但无 handler、`new_archive_ui` 是空壳、无任何进度 UI。后端现状：`task::Jobs`/`JobHandle`/六个 builder/持久化表单 Options 全部就绪并有测试，GUI 侧零调用。
- 前置共识（沿用既有判据，不重新裁决）：同步快编辑走 session 方法；长时带进度作业走 `Jobs::submit`；一次性引擎查询直接调 engine port。密码永不入 spec/持久化表单，只在 `submit` 参数里走一程。

## 决定

1. **接缝位置**：`app_services` 新增第三个服务 `JobService`（Entity + `EventEmitter<JobServiceEvent>`），`AppServices` 聚合增加成员。形态完全对齐 ADR-0002 的推演条款（实体服务 + 全局聚合，业务状态禁入全局）。`task` crate 保持 UI-free、接口零改动（gpui 依赖不进 task）。
2. **引擎接线**：`app_services::init` 尝试 `Bit7zEngine::new(locate_dll().as_deref())`，成功则 `ArchiveAvailability::Ready(Arc)`，失败则 `Unavailable(原因)`；同一 availability 同时喂给 `ArchiveService` 与 `JobService`（后者经 `task::Jobs::new(Some/None)`）。这是 ADR-0002 预告的"届时 init 传真引擎"。引擎不可用是产品状态（CONTEXT.md 引擎可用性）：入口闸门据此降级，提交口据此拒绝。
3. **JobService 接口**（一个提交方法 + 只读列表）：

   ```rust
   pub enum SubmitError { EngineUnavailable(SharedString) }
   pub enum JobServiceEvent {
       Started(Entity<Job>),
       Finished(Entity<Job>, JobOutcome),
   }
   pub struct JobService { /* task::Jobs, active: Vec<Entity<Job>>, recent: VecDeque<Entity<Job>> */ }
   impl JobService {
       pub fn submit(&self, spec: JobSpec, password: Option<&Password>, cx: &mut Context<Self>)
           -> Result<Entity<Job>, SubmitError>;
       pub fn active(&self) -> &[Entity<Job>];
   }
   ```

   深度：submit 内部隐藏引擎可用性兜底、worker 线程、事件搬运、控制面簿记、生命周期管理（active→recent 滚动淘汰）；`password_hint` 规范化沿用 `task::Jobs::submit`（不变式不动）。删除测试：删掉本模块，每个对话框都得自起线程、搬事件、管取消/暂停/冲突——复杂度在 N 个调用点重现。

4. **Job 实体**（每作业一个；进度是业务状态 → Entity，非全局非 Render）：

   ```rust
   pub enum JobPhase {
       Running { processed: u64, total: u64, file: Option<SharedString> },
       Paused,                                   // 暂停标记置位
       AwaitingConflict { path: SharedString },  // OverwriteConflict 中继；消费对话框归 extract 竖切
       Finished(JobOutcome),
   }
   pub enum JobOutcome { Succeeded, Cancelled, Failed(TaskErrorKind, SharedString) }
   pub enum JobEvent { Updated, Finished(JobOutcome) }
   impl Job {
       pub fn title(&self) -> &SharedString;      // 由 spec 派生，如"正在压缩 → out.7z"
       pub fn phase(&self) -> &JobPhase;
       pub fn cancel(&mut self);                  // 全部转发 JobHandle，语义不复制
       pub fn set_paused(&mut self, paused: bool);
       pub fn answer_conflict(&mut self, overwrite: bool) -> bool;
   }
   ```

   **事件泵 = 定时轮询**（承重决定）：`Job` 构造时 `cx.spawn` 循环——update → `handle.events().try_recv()` 排干并推进 phase → `background_executor().timer(100ms)`。选轮询而非专职转发线程的理由：(a) task 零 API 改动（`events()` 访问器已够）；(b) 测试完全确定性——虚拟时钟驱动、mock 引擎瞬时完成、无真实线程竞态；(c) 泵以 Finished 或实体释放退出（`?` on update），无孤儿任务。若未来高频事件被 100ms 粒度证伪，备选方案是 `JobHandle::take_events` + `spawn_dedicated` 桥接 smol channel，届时接口形状不变。

5. **前端消费**（薄适配层，五个面）：
   - **入口闸门**：AppHost 注册 `on_action(NewArchiveDialog)`——先读 `AppServices::global(cx).archive()` 可用性，Unavailable → ely toast（带原因）返回；Ready → `open_hosted` 打开对话框（对齐 Settings 面板承接方式）。
   - **对话框**（`crates/dialogs/new_archive_ui` 替换空壳）：源（rfd 异步 Browse）/目标（rfd 异步 Save）/格式/等级/solid/分卷/密码+确认/加密文件名，ely forms + overlays::dialog；必填缺失由 builder 构造器编码，其余校验是对话框 commit 否决权。OK：读 last-used → `CompressJob::new(src, tgt).base(opts)` → `into_spec()` → `jobs().update(cx, |j, cx| j.submit(spec, pw.as_ref(), cx))` → Ok 则回写 last-used 并关闭，Err 则 toast。
   - **进度面 v1**：状态栏左段 `JobsSegment`（观察 JobService，活动作业数 + 聚合 ProgressBar）；点击 `open_hosted("任务", JobsPanel)`——每行 title + ProgressBar + 暂停/取消（ely motion::ProgressBar / buttons），订阅 JobEvent 与 JobServiceEvent。
   - **完成通知**：main.rs 应用级 `App::subscribe(&jobs, …)`（gpui-pre app.rs:1487 已核）→ Finished 出 ely toast、托盘 tooltip 镜像随托盘切片恢复；Subscription `.detach()`（进程级永久订阅档）。
   - **文档层**不在本设计内；接缝对它无假设：任何提交方 = 读输入 → builder → submit → Entity。extract/test/update 按同一节拍铺开。
6. **词汇与规范同步**：CONTEXT.md「应用服务」聚合清单补第三成员，新增「作业 (Job)」「作业服务 (Job Service)」词条；对话框 last-used 键以 `keys!` 声明在 `new-archive.*` 路径干下（`task::CompressOptions::SETTINGS_KEY` 预留位兑现）。

## 依赖图变化

- `app_services` += `task`、`password`（均为 workspace 依赖；task 不依赖 gpui，传递安全）。
- `workspace` += `app_services`；`new_archive_ui` += `app_services`/`task`/`settings`/`password`/`app_action`/ely 系。
- `task`、`bit7z`、`session`：无变化。

## 测试策略

接口即测试面（gpui::test + mock 引擎，与 UI 同一条缝）：submit→run_until_parked→phase 到 Finished(Succeeded) 且事件恰一次；无引擎 submit → `EngineUnavailable`；cancel 置位后 mock 引擎在 progress 回调查 flag 返回 Cancelled → `Outcome::Cancelled`；pause 标记往返；conflict 中继 → `AwaitingConflict` → `answer_conflict(false)` 后线程跳过续跑。纪律：mock 引擎操作瞬时/可驱动，永不永久阻塞（forbid_parking 安全：泵循环有退出路径）。对话框校验纯函数化（读输入 → CompressJob → into_spec 断言），UI 断言走 reader（COMPONENT_TEST_RULES / mandate D8）。

## 考虑过的替代方案

- **JobService 每次提交时向 ArchiveService 借引擎**：保证可用性永不分叉，但绕开 `task::Jobs`（其 submit 承担 password_hint 规范化），且 v1 可用性是 boot 期不变事实——双服务共享同一 Arc 即可；未来可用性变运行时可变时再订阅 ArchiveService（注释声明）。
- **JobHandle + spawn_dedicated 转发线程（push 泵）**：延迟最低，但需要给 task 加 `take_events` API、引入真实线程时序破坏测试确定性；100ms 轮询对进度/完成/冲突的呈现足够，留作证伪后的切换路径。
- **进度面板做成 dock 面板（P4 形态）**：dock 体系当前只挂了 FilesPanel，作业面板跨窗口的全局性质与 dock 的窗口从属不匹配；v1 用 hosted 窗口，文档层落地后再议 dock 化。
- **JobService 提供按类型的便捷方法（submit_compress 等）**：builder 已承担"表单提交后是什么"，多一套类型化入口只会加接口不减学习成本；一个 submit 是最小面。
- **把进度 UI 塞进 Job 实体（Render）**：违反本仓库 Render 命名与状态/视图分层铁律；Job 是纯状态实体，渲染归 JobsPanel/JobsSegment。

## 后果

- 压缩竖切（M2）后应用首次具备完整作业链：对话框 → builder → submit → 进度/取消 → 完成提示；`NewArchiveDialog` 动作不再悬空。
- P8 时代的 ProgressPanel/系统通知实现未随新壳迁移；本设计以 JobsPanel + ely toast 替代其角色，旧代码按惯例保留待清理裁决。
- 退出时活动作业 v1 静默终止（会话临时目录下次启动清理）；"有作业进行中"退出提示与托盘进度镜像在后续切片一并裁决。
- extract 的覆盖冲突对话框（`AwaitingConflict` 的消费者）是 M4 铺开的第一项；本设计只保证 phase 中继与应答通道就位。
- executor/CLI/shell 扩展继续走 job 文件跨进程契约，不经过本接缝；边界不变。
