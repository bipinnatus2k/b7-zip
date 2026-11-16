# UI 规范语料（gpui-kit）

本目录是从 gpui-kit 上游**逐字拷贝**的规范语料。英文原文是规范本体；中文裁决层（强制条款、三档分层表、本地偏差、违规登记）在 [mandate.md](./mandate.md)——两份文件冲突时以 mandate.md 为准（本项目优先原则）。

## 来源与快照

- 官方仓库：<https://github.com/longbridge/gpui-kit>；语料已切回官方发布 tag（早期快照用的 fork `bipinnatus2k/gpui-kit` 不再需要）
- 语料快照：tag `v0.9.1`（commit `39ab849a93b5f15507b969164d49891db8d5b470`，2026-11-09，gpui-kit `0.9.1`）
- 本项目依赖：`gpui-kit = { version = "0.9.1", features = ["assets", "component"] }`（workspace `Cargo.toml`）
- 首次导入：2026-10-06
- 已知副本痕迹：`gpui-kit-docs/` 内 `{{gpui_pre_version}}`（= 0.3.12）/`{{gpui_kit_version}}`（= 0.9.1）是上游网站构建期的模板变量，逐字副本不渲染，按字面占位读。

## 副本规则（重要）

- 下列路径是**逐字副本，禁止直接编辑**。上游是唯一权威：发现原文问题去上游改；与本项目冲突时在 mandate.md 登记偏差，不改副本。
  - `docs/ui/gpui-kit-docs/`（41 篇）
  - `docs/ui/internals/`（2 篇）
  - `docs/ui/reference/`（147 篇）
  - `.agents/skills/gpui-kit/`、`.agents/skills/gpui-kit-design-guides/`
  - `.agents/COMPONENT_TEST_RULES.md`
- **mandate.md 是唯一允许且必须本地维护的裁决文件**。分层标注、豁免、偏差裁决全部写在那里，绝不回写进副本。

## 目录导览

| 目录 | 内容 | 上游位置 |
|---|---|---|
| `gpui-kit-docs/` | 41 篇机制与规范文档；含必读双指南 `coding-guides.md` / `design-guides.md` | `website/docs/` |
| `internals/` | 上游内部架构不变量：`ARCHITECTURE.md`、`STYLING-AND-MOTION.md`（参考档——讲的是上游 base 层，引用时自行判断适用性） | `docs/` |
| `reference/component/` | 组件查询库 81 篇 | `website/component/` |
| `reference/base/` | 行为原语查询库 50 篇（含 `primitives/` 41 篇） | `website/base/` |
| `reference/shell/` | gpui-shell（JS 扩展运行时）16 篇——**可参考但很可能不适用** | `website/shell/` |
| `.agents/skills/gpui-kit/`、`gpui-kit-design-guides/` | 两个自包含 skill（SKILL.md + references，按需加载） | `skills/` |
| `.agents/COMPONENT_TEST_RULES.md` | 组件测试规则；写/改组件测试时必读 | `.agents/` |

三档分层表（**必读 / 按需机制参考 / 可参考但很可能不适用**）见 mandate.md 第 2 节。

## 同步

```powershell
# 按 pin 的 ref 幂等重同步（清空目标集后重新拷贝，本地裁决文件不受影响）
powershell -ExecutionPolicy Bypass -File scripts/sync-ui-docs.ps1
# 换版本 / 换仓库（默认 pin 官方 tag v0.9.1）
powershell -ExecutionPolicy Bypass -File scripts/sync-ui-docs.ps1 -Ref <tag-or-sha> [-Repo longbridge/gpui-kit]
```

同步后如上游有实质变更：重读双指南差异，检查 mandate.md 的偏差表（第 4 节）是否出现新冲突，必要时更新快照版本号。同步脚本不改 `README.md` / `mandate.md` / `docs/agents/ui-review-checklist.md` / `AGENTS.md`。
