# UI review checklist

UI 改动 review 时的检查项，与 [docs/ui/mandate.md](../ui/mandate.md) 配套（条款编号 D*/R* 指向 mandate 第 4/5 节）。逐项过，不适用就跳过并说明。

## 规范遵从

- [ ] 新屏幕/新组件改动**读过双指南**（`docs/ui/gpui-kit-docs/{coding-guides,design-guides}.md`）；局部改动读过相关章节
- [ ] 组件优先复用 `gpui_kit::component`；自建前查过 `docs/ui/reference/` 且 PR 说明点明理由（实用主义条款）
- [ ] 涉及 dock 的改动没有误用上游 DockArea/PanelRegistry 体系（D1：本项目是 vendored zed dock）

## 命名与类型

- [ ] 无 `Kind` 类型名后缀（R1）；无 `Ctx` 缩写，`Context` 全拼
- [ ] `impl Render` 的类型不叫 `*Model`；`*State` 只给非 Render 纯结构体
- [ ] 跨界公开数据类型字段私有 + builder + reader；record-like 配置（`PaneConfig`）与序列化 schema（`job.rs`）除外（D10）

## 渲染写法

- [ ] 元素构造为单链 fluent 链，条件用 `when`/`when_some`/`when_none`/`map`（D9）
- [ ] `let mut` + `if` 重绑定仅出现在未定稿代码且带 `TODO` 标注（D9）
- [ ] 无状态组件优先 `RenderOnce`（R6 候选清单只减不增）

## 主题与视觉

- [ ] 渲染代码无裸 hex/rgb/hsla，颜色经 `cx.theme()`（crates/ui 自有 token 层除外，D3）
- [ ] 布局尺寸优先 rem 系 helper（`p_2()`/`gap_3()`/`text_sm()`），裸 `px(...)` 有理由（D4）
- [ ] 尺寸参数走 `Sizable`（xs/sm/md/lg），不新增散点 `size(px(..))`（R7）
- [ ] 图标走 `gpui_kit::component::Icon` + `IconName`，无新图标来源（F1）
- [ ] `pointer` 光标仅用于链接、可排序表头、可选中行（D-Q5 豁免范围），其余可点击控件 `default`

## 交互与文案

- [ ] 空态是一等状态（有空态设计，不白屏）
- [ ] 模态/覆盖层没有绕开现有 modal_layer/toast_layer 另起炉灶（D6/D7；注意两者是将来迁移候选，新覆盖物优先放现有层）
- [ ] 文案：入口按钮带 `…`；中文全角标点；按钮不加句号（D13 残留）

## 状态、事件与异步（mandate §7 G1–G19）

- [ ] `render` 里没有 `cx.new`/`cx.spawn`/`cx.defer`/创建订阅/业务 I/O/写模型字段；组件帧缓存有完整失效键（G1/G7）
- [ ] UI 可见派生值由 owner 在 reducer 里更新；render 不 `lock()` 领域状态、不遍历领域树（G2）
- [ ] `ItemEvent` 已接线（Q2：Workspace `panes_by_item` + `added_to_pane`）；`ActiveItemChanged` 已广播；状态栏/侧栏已重绑或订阅（G6）
- [ ] 一块状态一个 owner；没有双写镜像，行/选择等替换是原子的（G3）
- [ ] 变化检测用 revision/version/generation，不用 `dirty_seen` 之类布尔影子（G4）
- [ ] `Signal` 写只走 `set`/`update`/`set_if_changed`，没有 `entity().update(...)` 绕过 version（G19）
- [ ] Global 只放服务/注册表/只读配置；注册表有 `on_window_closed`/`on_release` 清理（G5）
- [ ] 每个 `cx.spawn`/`background_spawn` 都被 await、存入字段或带注释地 detach；没有“spawn 后丢结果”（G12）
- [ ] 异步落地有 generation/request-id/overwrite-cancels；旧结果不会覆盖新状态（G13）
- [ ] 后台闭包只持快照/纯数据，没有捕获 Entity/Context/&mut Window（G14）
- [ ] UI 线程没有同步 engine/fs/网络调用；锁内没有慢操作（G10/G11）
- [ ] 订阅存入 owner；job/item 订阅完成时 `cx.defer` 回收；循环订阅没有 detach（G16）
- [ ] observer 要么重算缓存，要么 render 读活状态；没有 notify-only 的缓存派生值（G17）
- [ ] 可重排内容的 `ElementId` 来自领域 id，不是 `ix`/`display`（G8）
- [ ] 错误进入模型并渲染，不只 log（G9）
- [ ] 事件粒度匹配消费者；预览只发 `PreviewChanged`，导航/结构才发 `StateChanged`（G18）
- [ ] 相关 crate 测试绿；timer/泵测试用 `advance_clock`；无限循环在测试编译下门掉（§7.3）

## 测试

- [ ] crates/ui 新组件有 builder 测试，断言走 reader 方法/行为契约（D8）
- [ ] 有状态交互有 `#[gpui::test]` 行为测试（写法见 `.agents/skills/gpui-test`）；纯视觉调整可不加
