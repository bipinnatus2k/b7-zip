# 设置系统重构：KV 键树 + inventory 注册 + 可替换存储后端

- 状态：accepted（2026-09-30 设计定稿，尚未实施）
- 起因：旧 `crates/settings` 是单扁平 struct + 每次更新同步整文件写回，无类型化键、无变更通知、无热重载；设置面板不存在（`ToggleSettings` 悬挂）。参照 zed 的设置架构，但砍掉全部层叠（多级配置），并解耦"键的声明/注册"与"存储后端"。

## 决定

1. **键模型**：设置是点分路径的 KV 条目（`telemetry.enabled`、`workspace.focus_follows_mouse.debounce_ms`）。声明形态是每模块一个 `keys.rs` 里的 **struct 树**（`settings::keys!` 宏生成）：树的每一级是一个 struct，每个字段是一个 `Key<T>` 类型化句柄，宏同时生成 inventory 注册、schema 条目与 doc 描述。读侧 `telemetry::settings().enabled.get(cx)`，`settings()` 访问器让调用链显形"这是设置"。
2. **值域白名单**：叶子只能是 KV 基本类型——`bool`、整数（i64/u64）、`f64`、`String`、`Option<原生>`、字符串背书枚举、`Vec<String>`；复杂值用 `Json<T>` 包装退化为 JSON 字符串（Firefox prefs 惯例），由应用层类型化解析。禁止结构体/map 叶子。
   - 2026-11-13 修订：`f32` 加入白名单。理由：`workspace_zed` 的窗格透明度/边框宽度键（`PaneConfig` 消费）天然是 `f32`；经 `f64` 中转需要每次读写双向 cast，且 JSON 序列化路径（`Number::from_f64`）与 `f64` 完全一致。精度/NaN 行为：`from_kv` 经 `as_f64().as f32`——超出 `f32` 范围的值收敛到 `±inf`，NaN 直接落入 `Option::None`（键缺席语义），均记录于此。
3. **Option 三态**：键不存在 → 默认值；`null` → 显式 `None`；有值 → `Some(v)`。"重置"是所有键通用的删键操作，与 None 脱钩（否则默认值为 `Some` 的键永远表达不了 None）。
4. **注册**：inventory 链接期自注册，逐键 submit；启动收集时强制**路径唯一且无前缀冲突**（任何叶子路径不得是另一叶子路径的前缀），违反即 panic，并有专项测试断言。
5. **存储后端**：`SettingsBackend` trait 是 **KV 形**（`load_all() -> BTreeMap<路径, 值>` + 增量 `write(dirty)`，`None` = 删除），v1 实现 = 单个 `settings.json`（嵌套 JSON 形状，与点分路径同构），合并后整文件 tmp+rename 原子重写；写队列攒 dirty + 500ms 防抖 + 退出 flush；未知路径原样保留。未来可换 SQLite 表/注册表而不动接口。
6. **变更传播**：`SettingsStore` 是 gpui Global，变更经 `settings::update` 批量闭包（一次观察者通知）触发 `observe_global`。"窗口模式仅启动时读取"的快照语义是消费者（`WindowingPolicy`）行为，CONTEXT.md 词条不变。
7. **schema**：键注册表生成 JSON Schema；v1 消费方 = 测试/CI 校验 + 导出 `settings-schema.json` 文档资产，为将来数据驱动设置面板留接口。
8. **错误策略**：无层叠无热重载无注释保留。单个键的值解析失败 → 该键落默认 + 错误记入 store（可查）+ zlog，其余键不受影响；改名用 `alias` 属性，结构迁移钩子预留不实现。

## 核心形状

```rust
trait SettingsBackend: Send + Sync {
    fn load_all(&self) -> Result<BTreeMap<String, KvValue>, BackendError>;
    fn write(&self, dirty: &BTreeMap<String, Option<KvValue>>) -> Result<(), BackendError>;
}

trait KvLeaf: Clone + Send + Sync + 'static { /* to_kv / from_kv / kv_kind，sealed，仅白名单类型实现 */ }

pub struct Key<T: KvLeaf> { /* 路径、默认值、元数据；零大小静态 */ }
impl<T: KvLeaf> Key<T> {
    pub fn get(&self, cx: &App) -> T;
    pub fn set(&self, value: T, cx: &mut App);
    pub fn reset(&self, cx: &mut App);          // 删键回默认
}

settings::update(cx, |s| { s.set(&key, v); s.reset(&key2); });  // 批量：一次通知、一次入写队列
```

## 考虑过的替代方案

- **zed 式 content/resolved 两层类型 + 层叠合并**：两层类型为层叠稀疏合并而生，无层叠即死重；砍。
- **文档形后端**（`load() -> Snapshot / save(Snapshot)`）：无法迁到真 KV 存储（注册表/SQLite 表），改 KV 形 trait。
- **完全动态字符串路径**（裸 Firefox about:config）：拼错编译通过、运行期静默落默认，与"隐式规则转编译期硬约束"的方法论冲突；用类型化键常量保留 KV 语义同时拿到编译期保证。
- **组合根显式注册**：可读性更好，但 inventory 自注册让加模块零接触、模块自包含，选后者。
- **struct 分组 section + 任意 serde 类型叶子**：与"KV 基本类型"存储模型冲突（map/结构体叶子在 KV 视角是 blob），收敛为叶子白名单。

## 后果

- 旧扁平 `settings.json` 直接作废（预发布阶段无真实用户），旧键成为"未知路径"被后端保留但无效。
- `Json<T>` 叶子在文件里双重编码为 JSON 字符串（接受，Firefox 先例）。
- 键声明文件不能叫 `settings.rs`（与宏生成的 `settings()` 访问器撞名），约定 `keys.rs`。
- `last_used` map 与两个无人读布尔键（`keep_changes_strip_open`、`confirm_close_with_changes`）移除；`recent_archives` 保留为原生 `Vec<String>` 叶子。将来 Extract/Compress 选项逐键声明（`last_used.extract.*`）。
- 将来设置面板可由注册表 + 组 label 数据驱动，"加一个键 = 一行声明"，不改 UI 代码。
- 实施时同步 AGENTS.md/README 的 settings 描述（旧描述声称存在设置面板，与事实不符）。
