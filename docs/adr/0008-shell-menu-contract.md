# ADR-0008 shell 菜单单一契约

- 状态：accepted（2026-11-12，2026-11 规范审计裁决 Q8）
- 起因：Win10 `IShellExtInit`+`IContextMenu`（`crates/windows_shell_extension`）与 Win11 `IExplorerCommand`（`crates/explorer-menu`+`explorer-menu-host`）是两套独立实现。审计发现两者已漂移：归档扩展名清单不同、`tar.gz` 解压目标推导不同（`file_stem` vs 复合后缀剥离）、Win11 在 COM `Invoke` 内同步 `create_dir_all`。

## 决定

1. 新建 `crates/shell_contract`（无 gpui 依赖）：集中“是否归档路径”“解压目标目录推导”“菜单中文 label（入口带 `…`）”三个纯函数/常量。
2. 两套菜单只负责 COM 呈现与调用 `task::launch`，不得各自实现上述逻辑。
3. COM `Invoke` 内不执行文件系统修改；目标目录由作业侧创建。
4. `GetCanonicalName` 等所有 `IExplorerCommand` 方法必须有 `catch_unwind` 包裹（与既有安全模型一致）。

## 后果

- 两套菜单的行为测试共享 `shell_contract` 的单元测试；漂移点只剩 COM 样板。
- 扩展名清单、目标目录、文案各只改一处。
