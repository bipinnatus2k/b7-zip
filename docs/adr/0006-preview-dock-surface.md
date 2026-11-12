# ADR-0006 预览承载面：右侧 dock 面板

- 状态：accepted（2026-11-09，Q7 裁决）
- 取代：ADR-0004《文档层：ArchiveDocument 与新壳的对接》决定 6 中“预览栏为文档内底部条”的承载面部分；ADR-0004 的其余决定（三态状态机、会话共享、作业缝、密码红线、owner envelope）继续有效。ADR-0004 原文保留作为历史。
- 起因：ADR-0004 DL4 设计时把预览放在文档内底部条，理由是“选择/激活是文档内事件，不做壳层活动文档跟踪”。实施后期（2026-11-08 未提交工作树）预览改成了右侧 dock 的 `PreviewPanel`，但 ADR 未同步，代码与规格出现分叉；同时“关闭预览”在旧语义下只清文档 body，面板下一帧又按 standing selection 重新加载，✕ 实际无效。

## 决定

1. **预览承载面 = 右侧 dock 的 `PreviewPanel`**（`crates/workspace/src/components/preview_panel.rs`）。它和左侧 `FilesPanel` 一样是 `workspace_core::panel::Panel`，由 dock 负责显隐、尺寸与持久化；文档不再渲染预览条。
2. **职责边界不变**：`ArchiveDocument` 仍独占预览管线——选择事件、`extract_to_buffer`/`read_uncommitted`、格式分类、5 MB/500 KB 上限、generation 竞态、LRU 10。`PreviewPanel` 只做呈现与门控：它经文档公开 API 读 `preview()`/`selection_rows()`，经 `show_preview` 发意图，绝不直接触碰 explorer/session。
3. **加载门控由 dock 可见性驱动**：`Panel::set_active(false)`（dock 关闭/面板不在岗）时面板不再请求新预览；`set_active(true)` 时按当前选择请求一次。`show_preview` 的“同路径且非 Loading 则 no-op”保证重复唤醒不重复提取。
4. **“✕”关闭整个右侧 dock**，不是清空文档 body。实现为面板经 `Workspace::toggle_dock(DockPosition::Right, …)` 关闭（面板可见时 toggle 即关闭）；`ArchiveDocument::close_preview()` 的 body 清理意图删除。
5. **预览 body 保留在文档里**：dock 关闭后 `preview` 不置空；重新打开 dock 时同一选择命中 no-op，直接显示缓存 body，不重新提取。若未来产品要求“关闭即取消在途提取”，在 `set_active(false)` 时递增 `preview_generation` 即可，不需要文档清 body。
6. **事件**：预览落地/清理发 `DocumentEvent::PreviewChanged`，不复用 `DocumentEvent::StateChanged`；后者只用于导航、打开/失败、dirty 汇总等结构变化。

## 后果

- 右侧 dock 的布局持久化、显隐按钮、焦点行为与左侧文件树一致；状态栏的右侧 dock 开关同时管理两者。
- `ArchiveDocument` 不再需要知道“预览条在窗口的哪个位置”，壳层也不跟踪活动文档；活动文档解析仍由面板自己的 active-item downcast 完成（与 FilesPanel 同型）。
- 需要同步清理的存量点：
  - `ArchiveDocument::close_preview`（`crates/archive_document/src/lib.rs`）删除；
  - `PreviewPanel` 的 ✕ 改调 `Workspace::toggle_dock`；
  - 文档 `render_ready` 不再渲染预览条（已移除）。
- ADR-0004 决定 6 的“预览栏为文档内底部条”被本 ADR 取代；其余内容按 ADR-0004 执行。
