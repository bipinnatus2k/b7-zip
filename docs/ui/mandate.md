# mandate — UI 规范强制条款与本地偏差

> 本文件是 gpui-kit 规范语料（[README.md](./README.md)）之上的**中文裁决层**：摘要、分层、偏差裁决、违规登记。
> 英文原文是规范本体；原文与本项目既有硬规矩冲突时，一律以本项目为准，裁决登记在第 4 节。
> 来源快照 `8d8cc671`（2026-10-05，gpui-kit 0.7.1-dev），同步方法见 README。

## 1. 宣言与触发条件

上游双指南（`gpui-kit-docs/coding-guides.md` + `design-guides.md`）是**强制要求，不是可选灵感**（"requirements, not optional inspiration"）。不得凭单屏推断设计系统、不得照搬 Web 惯例、不得因底层能力存在就随手加控件。

触发条件：

| 场景 | 必读 |
|---|---|
| 新屏幕 / 新组件 / 布局改造 / 视觉层级 / 密度 / 配色 / 交互态 / 动效 | 双指南**全文** |
| 局部 UI 改动 | 双指南**相关章节** + 本文第 3 节 |
| 写或改组件测试 | `.agents/COMPONENT_TEST_RULES.md` |
| 涉及某机制（entity / action / focus / window…） | 对应机制文档（第 2 节"按需"档） |

review 侧检查清单见 [docs/agents/ui-review-checklist.md](../agents/ui-review-checklist.md)。

## 2. 三档分层表

对 41 篇机制文档逐篇标注效力。**副本永远完整保留**（方便整体同步），标注只决定"何时必读"。

### 必读（双指南，任何 UI 改动前）

`coding-guides.md` · `design-guides.md`

### 按需机制参考（26 篇，涉及对应机制时必读）

`element.md` `element_id.md` `entity.md` * `event.md` `focus.md` `global.md` * `context.md` * `action.md` `keybinding.md` `style.md` `render.md` `render-once.md` `window.md` `multi-window.md` `view-cache.md` `shared-string.md` `task.md` * `test.md` * `paint.md` `animation.md` `geometry.md` `accessibility.md` `assets.md` `fonts.md` `text-system.md` `image.md`

`*` 标记的四篇与本项目现有 gpui-* skill 内容重叠——**权威归属见第 6 节（待项目所有者判断）**，判断落定前以现有 skill 为工作默认。

### 可参考但很可能不适用（13 篇，照搬存档）

`auto-update.md` `comparison.md` `fps.md` `getting-started.md` `i18n.md` `index.md` `installation.md` `mobile.md` `native-extension.md` `packaging.md` `system-notification.md` `webassembly.md` `webview.md`

（之后的需求可能用到其中若干篇——届时提升其档位即可，标注不是判决。）

### 语料其余部分

| 项 | 档位 | 说明 |
|---|---|---|
| `.agents/COMPONENT_TEST_RULES.md` | 写/改组件测试时**必读** | 经第 4 节 D8 收编：断言走 reader 方法与行为契约，不断言实现细节 |
| `internals/`（ARCHITECTURE、STYLING-AND-MOTION） | **参考** | 上游 base 层内部不变量；状态所有权/样式优先级/动效归属章节对搭组件有参考价值 |
| `reference/component/`（79）`reference/base/`（49） | **查询库** | 用到某组件时查对应页；不设必读 |
| `reference/shell/`（15） | **查询库 + 可参考但很可能不适用** | 上游 JS 扩展运行时，本项目无此场景 |
| `.agents/skills/gpui-kit*` 两个 skill | **触发式加载** | AGENTS.md"GPUI work"节点名 |

## 3. 移植规则摘要（常驻执法条款）

以下条款从上游 AGENTS.md / coding-guides 移植，标注 `[原文]` 逐字采纳、`[本地修订 Dn]` 带偏差裁决、`[豁免]` 不移植。完整原文见语料。

**组件设计原则**（上游八条中的七条适用）：

1. `[原文]` **无状态优先**：组件尽量 `RenderOnce`；仅当持有 Entity/FocusHandle 等 真状态 时才 `impl Render`。
2. `[原文]` **尺寸系统**：尺寸走 `xs`/`sm`/`md`（默认）/`lg`（`Sizable` trait）；不要自造 `size(px(14.))` 式散点参数。
3. `[原文+本地修订 D-Q5]` **桌面光标**：按钮用 `default` 光标，**仅链接类控件用 `pointer`**；本项目的可排序表头、可选中行**豁免**——按需求个案决定（登记于第 5 节 R4）。
4. `[原文]` **样式系统**：经 `Styled` trait 与 `ElementExt` 扩展写样式，保持 CSS 式惯用法。
5. `[豁免]` 上游"base 控件无样式"原则治理的是其自有 base 层（D15）；本项目不拥有该接缝，仅在 crates/ui 自建组件时参考其行为/样式分离思想。
6. `[本地修订 D9]` **单链式 builder**：元素构造保持一条 fluent 链，条件用 `when` / `when_some` / `when_none` / `map` 表达；**禁止**把链拆成可变临时元素后命令式重赋值。本地修订：确有条件的子树分支，允许在**未定稿代码**中用 `let mut` + `if` 重绑定以便阅读，但**必须标注 `TODO`**，定稿前清除。
7. `[本地修订 D10]` **跨界数据类型禁 `pub` 字段**：跨越组件/应用边界的公开 struct 字段私有 + builder 构造 + reader 方法读取。豁免：record-like 纯值配置（如 `PaneConfig`）与序列化 schema（如 `crates/task/src/job.rs`）。
8. `[原文]` **`Context` 全拼**：上下文类型命名 `XxxContext`，不用 `XxxCtx` 缩写；`cx` 保留给 GPUI 的 `App` / `Context<T>` / `AsyncApp`。

**命名** `[原文]`：禁用 `Kind` 类型名后缀——用变体"是什么"命名（如 `WindowShape` 而非 `WindowKind`）。本项目硬规矩叠加：`impl Render` 的类型禁用 `*Model` 命名；`*State` 只给纯结构体（非 Render）。

**主题与颜色** `[本地修订 D3/D4]`：workspace / app / workspace_core / explorer 的渲染代码**只准**经 `cx.theme()`（`ActiveTheme`）取语义色，布局尺寸优先 rem 系 helper（`p_2()`/`gap_3()`/`text_sm()`…）；裸 hex/rgb/hsla 与随手 `px(...)` 是 review finding。豁免：`crates/ui` 自有 token 层（`styles/`）与其内部实现。

**图标** `[原文]`：UI 图标一律走 `gpui_kit::component::Icon` + `assets::IconName`（Lucide 命名）；不得另起图标来源（crates/ui 自有 `Icon` 的处置见第 5 节 F1）。

**文案** `[原文残留适用，D13]`：入口按钮指向后续操作时以省略号 `…` 结尾；句首大写；中文用全角标点；按钮文案不加句号。（i18n 基础设施不适用——本项目零 i18n 依赖，文案硬编码中文。）

**组件来源** `[项目裁决]`：新 UI 优先复用 `gpui_kit::component` 现成组件；`crates/ui` 只收归档领域特有组件（如 TableView），且搭建时复用 gpui_kit 原语（`h_flex`/`v_flex`/`ActiveTheme`/Icon）。**实用主义条款**：gpui_kit 组件不满足场景需求时，允许个案选择自建——但自建必须先查 `reference/` 确认真的没有现成能力，并在 PR 说明里点明。

**第二组件来源（ely）** `[2026-10-31 接入，细则待所有者复核]`：`ely_core`（elygpui.com，MIT，锁 gpui-pre 0.3.10）接入为与 gpui_kit 并存的第二组件库——组合资产源 `ely Assets::before(Chained(kit, app))`（`crates/assets::Chained`）、app/executor 双 `init`（ely 主题明暗跟随各二进制既有 gpui_kit 模式）、`AppHost` 根 `FocusScope` 接线（`crates/workspace/src/app_host.rs`）。取用规则：默认仍 gpui_kit，ely 在其明显更合用的能力域（表单、弹层、表格变体等）按案取用；**同一控件内不得混拼两家族**；ely 组件读 ely 主题 token，两库明暗模式必须同步切换。

**主题桥** `[2026-11-04 实现]`：以 **gpui-kit 为唯一真源**，由 `crates/appearance` 向 ely 单向投影调色板（`ely::Theme::set_palette`）与明暗模式；明暗偏好、浅色/深色主题名持久化在 `appearance.*` 设置键，设置面板与标题栏菜单都只经设置存储写入，再由 store 观察者统一应用。**禁止反向投影或双向回写**（双全局互写会随后刷新顺序抖动）；调研与映射依据见 `docs/research/2026-11-04-ely-gpui-kit-theme-bridge.md` §4–§5。主题切换面板（查看→外观→切换主题…）按 gallery 的做法在 Command 弹层内**实时预览**：高亮即应用、Esc 还原、Enter 提交；预览期间设置观察者暂停，只有提交才写 store。

## 4. 本地偏差登记表

裁决原则（已定案）：**上游为默认，本项目硬规矩优先**；偏差集中在本表登记。状态均为**定案**（2026-10-06 项目所有者逐条裁决）。

| # | 领域 | 上游条款（摘要） | 本项目裁决 | 性质 |
|---|---|---|---|---|
| D1 | dock | 上游强制其 base/dock + DockArea/PanelRegistry 体系 | dock 相关条款整体对他仓有效；本项目按硬规矩 6 用 vendored zed dock（`crates/thirdparties/gpui-workspace`），整体豁免 | 硬冲突 |
| D2 | 开窗入口 | 所有窗口必须经 `gpui_kit::open_window` | 主流程合规；`app/src/main.rs` 致命错误路径的裸 `cx.open_window`（`gpui::Empty`，init 之前、无 styled 组件）登记为**已豁免例外** | 例外登记 |
| D3 | 裸色值 | 应用代码禁 raw hex/rgb/hsla，只准 `cx.theme()` | crates/ui 自有 token 层豁免（硬规矩 7）；其余 UI crate 强制 `cx.theme()`；现存违规见第 5 节 R8 | 结构豁免 + 违规登记 |
| D4 | px/rem | 布局走 rem 系 helper，直接 `px(...)` 算 finding | 同 D3 划界：crates/ui 暂不受 rem 纪律管辖（将来对齐时再议）；workspace 侧新布局优先 rem helper | 结构豁免 |
| D5 | feature 模板 | 每个能力域配 model/services/views 边界 | 豁免——本项目硬规矩 1（MVI、拒 ViewModel）与 4（session/task/enginePort 三层、无服务门面）优先；上游"services"词汇不移植 | 豁免 |
| D6 | 模态实现 | 模态必须焦点陷阱 + 关闭后焦点恢复；多字段工作流应用 page/sheet 而非 dialog | 现状（AppHost 手搓模态、settings 面板）保留；登记为**将来迁移项**——迁移方向：gpui_kit Dialog/Root 设施，或按上游指引改 sheet 形态 | 现状保留 + 迁移候选 |
| D7 | 覆盖层设施 | overlay/notification 应走 Root 注册的窗口级设施，绕过会在嵌套/焦点切换时出错 | workspace_core 自建 toast_layer/modal_layer 现状保留；与 Root 设施的平行建设登记为**将来迁移候选**（迁移前避免在两层各建同类覆盖物） | 现状保留 + 迁移候选 |
| D8 | 组件测试 | 每组件一个 `test_*_builder`，断言公开字段 | 收编：crates/ui 视作组件库→builder 测试适用，但断言走 **reader 方法/行为契约**（本项目字段私有）；workspace/app 组件→`.agents/skills/gpui-test` 行为测试权威；"纯视觉调整不为加测试"条款照采 | 收编 |
| D9 | builder 链 | 单链 + `when` 家族，禁 `let mut` 重赋值 | **本地修订**：定稿代码必须单链（第 3 节原则 6）；`mut + if` 仅限未定稿代码且必须标 `TODO` | 本地修订 |
| D10 | 跨界 pub 字段 | 接缝类型禁 pub 字段 + `#[non_exhaustive]` | UI 接缝类型遵守 builder+reader（原则 7）；record-like 配置（`PaneConfig`）与序列化 schema（`job.rs`）豁免；`#[non_exhaustive]` 不强制 | 部分豁免 |
| D11 | 单一组件家族 | 同类表面同一处理；先标准组件后自建 | 双设计系统结构豁免（硬规矩 7）**但**一致性义务保留：crates/ui 新组件必须复用 gpui_kit 原语（`ActiveTheme`/`h_flex`/Icon），视觉语言向上游家族靠拢（见第 3 节组件来源条款）；2026-10-31 增补第二家族 ely_core（第 3 节 ely 条款），一致性义务随之扩展：同一控件内不混拼、两库主题明暗同步 | 结构豁免 + 一致性义务 |
| D12 | 异步模型 | 重计算走 background executor，实体变更回前台 | 纪律采纳；手段适配——引擎阻塞 FFI 用自有 OS 线程 + channel（硬规矩 8）或 `background_spawn` 包裹均可，实体变更必须回前台 | 手段适配 |
| D13 | i18n | rust-i18n + 键命名学 | 基础设施不适用（零 i18n 依赖）；**文案规范残留适用**（第 3 节文案条款） | 不适用 + 残留适用 |
| D14 | 编辑器体系 | InputState/Rope/LSP/Tree-sitter | 不适用——本项目零使用（已验证），出现文本编辑需求时再启用 | 不适用 |
| D15 | 上游运营规则 | base 冻结、品牌、100% 兼容、PR `## Public API` 分节、story/示例、双 locale 文档同步 | 不适用——均为上游组件库仓库自肥条款；本项目是应用仓库 | 不适用 |
| D16 | 平台范围 | macOS/Linux/Windows 三平台对等 + macOS 菜单栏工作流 | 按 Windows-first（硬事实）重解读；macOS 菜单条款不适用；上游"respect platform differences"条款支持该取舍 | 重解读 |
| D-Q5 | 光标豁免 | 按钮光标 default（原则 3） | 可排序表头 / 可选中行的 `pointer` **豁免，按需求个案决定** | 豁免 |

## 5. 已知违规登记表（种子：2026-10-06 全量审计）

本次只登记不修复（范围裁决）；后续按此表分批清理，修一批勾一批。

### R1 禁 `Kind` 后缀（2 处）

- `crates/workspace_core/src/item.rs:60` `ItemBufferKind`
- `crates/explorer/src/model.rs:105` `ColumnKind`

### R4 光标（2 处，按 D-Q5 豁免个案对待）

- `crates/ui/src/data/dataview.rs:276`（可选中行）
- `crates/ui/src/data/table_view.rs:838`（可排序表头）

### R5 builder 链（普遍，D9 的 TODO 待重构清单）

集中于 `crates/ui/src/data/table_view.rs`、`dataview.rs`、`crates/ui/src/layout/appshell.rs:134-192`、`crates/workspace_core/src/workspace.rs:1066,1094,1107`（含 `let style = container.style()` 命令式变异样本）。重构方向：`when_some`/`map`/提取私有 fn。

### R6 RenderOnce 候选（3–5 个 unit struct）

`SettingsButton`（`status_items.rs:71`）、`ActiveItemSummary`（`status_items.rs:96`）、`AppTitleBar`（`app_titlebar.rs:28`）、`WelcomeToolbarItem` / `ArchiveToolbarItem`（`toolbar_items.rs:20,67`）。前置：确认 gpui_kit status-item/toolbar-item 挂载协议是否强制 Entity。

### R7 Sizable 未采用

crates/ui 组件为 ad-hoc 尺寸参数（`icon/mod.rs:24`），workspace 侧散布 `.size(px(14.))`（`status_items.rs:52,87`、`workspace_core/src/pane.rs:2161,2179`）。

### R8 裸色值（约 8 处）

`workspace_core/src/dock.rs:49-50`、`pane_group.rs:40-44`（常量组）、`workspace/src/components/settings_panel.rs:228`（遮罩 `hsla(...,0.4)`）、`welcome.rs:205`（hover）、`explorer/src/explorer.rs:776,823`（token 派生 alpha，半合规）、`ui/src/traits/styled_ext.rs:92-117`（debug 彩虹色——建议 `cfg` 或移除）。

### R9 测试缺口（约 13 模块）

crates/ui：`empty_state` `responsive` `stack` `icon/*` `appshell`；workspace/components：全部 8 个文件；app：零测试。补法按 D8：组件库走 reader 断言 builder 测试，有状态组件走 `#[gpui::test]` 行为测试。

### 事实登记

- **F1**：`crates/ui` 自有 `Icon`/`IconData`（`components/icon/`）当前**零消费者**，实际全部走 `gpui_kit::component::Icon`。处置待定（可能并入或保留为 staging）——按 AGENTS.md"勿擅删未用代码"规则，**未经所有者确认不得删除**。
- **F2**：`Signal`（reactive-signals）直存组件结构并在渲染路径读取（`dataview.rs:68`、`table_view.rs:462+`、`explorer.rs:74`）。现状登记；若上游机制文档与 gpui-state-management skill 对 Entity/Signal 混用给出新结论，按第 6 节裁决更新。

## 6. 与现有 gpui-* skill 的重叠对比（**待项目所有者判断**）

四篇机制文档（`task` / `test` / `entity` / `global`，另 `context` 泛相关）与现有 skill 重叠。下表由 2026-10-06 全文比对产出（双方描述同一框架，API 层零冲突，差异在覆盖面与角色）；**权威归属由项目所有者裁决**，裁决后回填"裁决"列并同步更新第 2 节的 `*` 标注。选项含义：(a) skill 权威、上游标注补读；(b) 上游权威、skill 保留增补；(c) 分家（按子主题划分权威）。

| 对 | 上游独有 | skill 独有 | 冲突 | 裁决 |
|---|---|---|---|---|
| `task.md` ↔ `gpui-async-tasks` | executor 线程模型（前台并发不并行、后台 worker 池、非每 Task 一线程）、keep/await/detach 三辨析、强句柄 retention cycle、loading/failed 状态机、request-ID 详解、可运行示例 | 入口点表多 4 行（`window.spawn`/`spawn_when_idle`/`spawn_dedicated`/`ready`）、`block_with_timeout` 模式、5 种 lifetime 模式（two-field throttle 等）、**5 种取消机制决策表**、timer/priority/tokio 纪律、`advance_clock`/`forbid_parking` 测试手法、checklist | 无硬冲突；"不为每 Task 建 OS 线程" vs `spawn_dedicated` 例外需一句调和注 | **待判断**（建议 c：概念/线程模型→上游；入口决策/取消机制/纪律/测试时钟→skill；备选 a） |
| `test.md` ↔ `gpui-test` | UI 集成测试体系全部：`test-support` 搭建、`TestWindowExt`/`ElementSnapshot` API 表、`render_frame`/`wait_for`/`within` 作用域查询、离屏像素、CI | `#[gpui::test]` 宏参数表、env var 全套（`SEED`/`ITERATIONS`/`PENDING_TRACES`/`DEBUG_SCHEDULER`…）、8 步复现流程、`Parking forbidden` 六成因诊断、retries 纪律 | 宏写法需统一：上游 `#[gpui_kit::test]` vs 本仓现行 `#[gpui::test]`（非语义冲突） | **待判断**（强烈建议 c：UI 集成测试→上游；调度调试/复现→skill；(a)(b) 均损覆盖） |
| `entity.md` ↔ `gpui-state-management`（entity） | model vs View Entity 之分、组件状态存 render 外、update 闭包返回值模式、`cx.processor` 强句柄陷阱、notify/emit 独立性、`detach` 累积警告、release 时机、view caching | lease 心智模型 + panic 文案、三条逃生通道**优先级排序**、error 三件套（`.log_err()`/`.ok()?`/`let _`）、Effect 枚举与 notify 去重、禁 `RefCell`/`Arc<Mutex>` 原则、checklist | 措辞张力：skill "update 其他 Entity fine" vs 上游 "can work, but 间接触环"（取并集：fine 但勿经观察者回指成环） | **待判断**（建议 c：反应语义/生命周期→上游；lease/逃生/排障→skill；备选 a） |
| `global.md` ↔ `gpui-state-management`（global） | 完整 Global API 表（`default_global`/`remove_global`…、可变 API 无条件通知、`update_global` 借出规则）、Global/Entity/Window 三维归属推演、Arc 内部可变性不触发 observer 陷阱 | "可变业务态禁入 Global"硬规则、本仓复用清单（`SettingsStore`/`AppDatabase`/`<dyn Fs>`…）、LanguageRegistry/Arc 先例、settings 级联整套（对应 ADR-0001） | 口径差：上游背书裸可变偏好 Global vs skill 红线；调和口径：**用户设置走 SettingsStore，纯只读/服务型才裸 Global** | **待判断**（建议 c；若单选则 a——本仓有真实 settings 体系） |
| `context.md` ↔ 借用/lease 规则 | 五种 context 作用域表、`window, cx` 签名约定、`cx.listener`、defer 全家族辨析、`observe_in`/`subscribe_in`、common mistakes | lease 实现层解释 + `App` RefCell panic、三条逃生通道排序（含 emit）、error 三件套 | 无（defer 语义两边咬合） | **待判断**（建议 c：context 类型学/defer 家族→上游；lease/逃生→skill；备选 a） |

横向补充（裁决时一并考虑）：

1. 现有 3 个 skill（async-tasks / state-management / progress-task）尾部 Deep dive 指向的 `wiki/*.md` 在本仓**不存在**（先前遗留的死链）——无论裁决如何，这些引用需要处置（补文件或删引用）。
2. 副本中 `{{gpui_pre_version}}`（33 处）/`{{gpui_kit_version}}`（17 处）是上游网站构建期的模板变量，逐字副本未渲染；快照下分别指 0.3.7 / 0.7.1（见 README）。

判断落定前的**工作默认**：重叠主题以现有 skill 为准（它们编码了 zed 模式 + 本项目约定）。
