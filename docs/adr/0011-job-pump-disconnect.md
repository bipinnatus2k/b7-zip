# ADR-0011 作业泵以“事件通道断开”作为终止条件

- 状态：accepted（2026-11-12，P0 修复）
- 扩展：ADR-0003 决定 4（“泵以 `Finished` 或实体释放退出，无孤儿任务”）增加第三种终止条件。
- 起因：`app_services` 的作业泵只把 `TaskEvent::Finished` 当作终态。worker 线程 panic 或提前返回时 `TaskRunner` 的 sender 随线程析构断开，`try_recv` 永远返回 `Disconnected`，泵每 100 ms 空转，`Job.phase` 永久停在 `Running`，`JobService::active()` 永久保留，取消按钮无效——正是 ADR-0003 “无孤儿任务”要排除的情形。

## 决定

1. 泵把 `TryRecvError::Disconnected` 视为终态：若本轮尚未处理过 `Finished`，合成一次失败结果（`JobOutcome::Failed(TaskErrorKind::Other, "作业线程异常退出")`）并发出 `JobEvent::Finished`；随后退出。
2. 正常 `Finished` 之后同一轮内发生的 `Disconnected` 不重复上报（`finished` 标志 + `apply_finished` 的终态守卫）。
3. 分类用 `TaskErrorKind::Other`（worker 线程死亡不属于 `Engine`/`Io`/`Corrupted` 中的任何一类）。
4. 测试驱动：`JobHandle::replay` + 立即 drop sender，断言 `phase` 落到 `Finished(Failed(..))`，不再依赖定时器超时。

## 后果

- ADR-0003 决定 4 的“Finished 或实体释放”扩展为“Finished、通道断开或实体释放”，三者都要求泵退出，无孤儿任务。
- 未来 worker 线程若在 `Finished` 之前 panic，作业会显示失败而非永远挂在任务面板。
