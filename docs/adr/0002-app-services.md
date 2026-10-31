# AppServices 应用服务框架：Entity 服务 + Zed 式全局

- 状态：accepted（2026-10-31 定稿并实施）
- 起因：应用缺一个承载"应用级后台能力"的架子——更新检查与归档引擎访问没有归属。参照 sample（`workspace_core_example` + `workspace_zed::MockZedServices`）与 zed 源码（`crates/auto_update`、`AppState::set_global`）的 ZedServices 结构搭骨架。先前 2026-09-22 酝酿的"组合根 + `Arc<Services>` 构造注入"DI 方案**弃用**（部分内容需重新制定），本 ADR 取而代之记录新取舍；jobs/sessions 的归属留待后续规划。

## 决定

1. 新成员 crate `crates/app_services`（依赖 `gpui` + `bit7z-rs` + `thiserror`），命名对齐 `app_action`/`app_constants`。
2. 每个服务一个 gpui Entity：`UpdateService`（`EventEmitter<UpdateEvent>`）、`ArchiveService`（无事件）。可变业务状态住实体，聚合体只持句柄——业务状态禁入全局。
3. `AppServices` 纯结构（非 Entity 非 Render）+ `impl Global`，`app_services::init(cx)` 单点构造并 `set_global`；main.rs 在 `settings::init` 之后调用。访问走 `AppServices::global(cx)`（启动即设，不可失败取用）。
4. Update 骨架对齐 zed `AutoUpdater`：状态机 `Idle / Checking / Downloading{version, progress} / Installing{version} / Updated{version} / Errored{error}`；事件 `UpdateAvailable{version}/UpdateReadyToInstall{version}/UpToDate`；方法 `check_for_update`/`download`/`install` 全为惰性桩——返回 `Task::ready(Err(NotYetWired))` 或 no-op，不动状态、不发事件；release feed 接线另行开工。
5. Archive 骨架：`ArchiveAvailability::{Ready(Arc<dyn ArchiveEngine>), Unavailable(reason)}`；`ArchiveService` 只持有引擎并读出可用性（`availability`/`is_ready`/`engine`），不做任务编排——compress/extract 作业归 Jobs 域（后续规划）。init 期以 `Unavailable("the archive engine is not wired up yet")` 构造。
6. 测试只打三个约定的接缝：Archive 可用性读方法、Update 桩惰性契约、init/global 安装。

## 考虑过的替代方案

- **组合根 + `Arc<Services>` 构造注入**（09-22 方案）：注入需把服务句柄沿窗口打开流程层层传参，`AppHost::new` 与 windowing 全链加参；zed 真实应用同样采用全局（`AppState::set_global`），Entity 句柄廉价共享。09-22 方案弃用后，其"Global 只留目录型注册表"约束不再有效。
- **服务本体做全局裸结构**（如 zed `GlobalAutoUpdate` 包 `Option<Entity>`）：可变业务状态进全局只有单一 `observe_global` 信号，无 per-field 观察、无实体生命周期；全局只放进程级服务聚合与句柄，状态住实体。
- **单一 `AppServices` Entity + 统一事件枚举**（sample 的 MockZedServices 形态）：mock 把账户+更新塞一个实体是演示简化；真实服务各有状态机与事件类型，分开后订阅粒度准确、事件类型互不污染。`AppServices` 保持纯结构。
- **ArchiveService 摆出 compress/extract 操作签名**：与 Jobs 域抢地盘，骨架期摆出来必然返工；只做引擎持有与可用性。

## 后果

- 09-22 DI 设计作废：组合根、`Arc<Services>`、原引擎可失败性方案、`Global` 收紧规则均不再有效；后续 jobs/sessions 规划以本 ADR 的形态为准重新推演（实体服务 + 全局聚合，业务状态禁入全局的纪律保留）。
- Update 桩返回 `Err(NotYetWired)`，接线前 UI 订阅看不到任何事件；`ArchiveService` 初态不可用，调用方需按不可用分支处理（Ready 分支待引擎接线，届时 init 传真引擎）。
- 每窗口克隆 Entity 句柄即共享同一服务实例；多窗口无重复状态、无同步成本。
- `SharedString` 作为骨架期错误/原因载体（`UpdateStatus::Errored`、`ArchiveAvailability::Unavailable`）；真实现落地时若需结构化错误再演进类型，调用点形状不变。
