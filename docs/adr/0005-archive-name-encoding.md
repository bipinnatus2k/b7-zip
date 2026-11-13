# ADR-0005 归档文件名编码：自动检测、手动选择与全链路贯穿

- 状态：accepted rev.4（2026-11-04 grill 全部按推荐裁决；同日实施 M1-M3：`name_encoding` crate、engine/FFI、session/task/executor/CLI、文档 UI 与设置。2026-11-13 实施 M4：TAR `NameFormat` 适配器（ustar prefix + GNU LongLink）、FFI `name_encoding_supported` 扩展到 Tar、格式语料回归测试、`is_tar_path` 判定。M4 的置信度阈值文案并入既有歧义横幅，无新增键）
- 起因：旧 ZIP（以及少量 TAR）把文件名按创建机器的本地代码页存放，且未置 UTF-8 标志。7-Zip 对这类条目按 `CP_OEMCP` 解码（`ZipItem.h` 的 `GetCodePage`），结果随系统 locale 漂移：日文 ZIP 在中文 Windows 上乱码，GBK ZIP 在英文 Windows 上变成制表符/重音字母。bit7z 目前把解码后的名字直接交给 Rust，原始字节不可见，`ArchiveEngine::list` 也没有编码参数；UI 只能显示乱码，解压落盘同样是乱码，提交（update 重写）还可能把未改动的名字二次转码。本 ADR 定义“打开时自动检测 + 手动选择 + 会话内固定 + 贯穿 extract/update/job/executor”的完整接缝。

## 前置事实（2026-11-04 已核实）

- 7-Zip 26.02 ZIP 处理器：条目名有 UTF-8 标志或 Info-ZIP Unicode Path 额外字段时优先使用；否则 `GetUnicodeString` 用 `GetCodePage() == CP_OEMCP` 解码。TAR 默认 `CP_UTF8`，同样支持 `cp` 属性。
- bit7z 4.1.0 公共 API `BitInputArchive::useFormatProperty(L"cp", uint32_t)` 在 open 之后强制代码页，`kpidPath` 立即按新代码页重算；bit7z 自带测试 `test_bitinputarchive.cpp:2525` 用 932 验证了读取与解压落盘。`BitFormat::Zip/Tar` 的 `ISetProperties` 均已在 COM map 中暴露。
- 写侧：`BitArchiveEditor` 继承 `BitAbstractArchiveCreator::setFormatProperty`；`applyChanges → compressTo → compressToFile → initOutArchive → setArchiveProperties` 会把 `cp` 设到更新模式下的 out 对象上。更新模式下 out 与 in 是同一个 COM 对象（bit7z 源码注释明确说明），因此重写时现有条目名也按同一代码页解码/编码。
- vcpkg 的 bit7z 以 `BIT7Z_USE_NATIVE_STRING=OFF`、`BIT7Z_USE_SYSTEM_CODEPAGE=OFF` 构建，Rust 侧 `tstring` 已是 UTF-8；原始名字字节必须由我们另取。
- 检测器选型已确认：`chardetng 0.1.17`（Firefox 的编码检测器，Apache-2.0 OR MIT，纯 Rust）在本地 registry 缓存与索引中，`--offline` 可解析；`encoding_rs 0.8.40` 已在 `Cargo.lock` 中。`chardetng::EncodingDetector::{feed, guess_assess}` 接受原始字节流并返回 `(&'static Encoding, confident)`。
- 现状：`ArchiveEngine::list(path, password)` 返回 `Vec<ArchiveEntry>`；`ArchiveSession` 不保存编码；`JobSpec::Extract/Update/Test` 无编码字段；executor 独立进程按默认编码解压。

## 决定

### 1. 编码是一等读取参数，接缝在 engine port

```rust
// bit7z-rs（NameEncoding 等类型由 name_encoding crate 定义并 re-export）
#[non_exhaustive]
pub enum NameEncoding {
    /// 打开时检测；检测结果在会话内固定为 Default 或 CodePage(cp)。
    Auto,
    /// 不干预，交给 7-Zip 自有规则（ZIP: CP_OEMCP；TAR: UTF-8）。
    Default,
    /// 强制代码页（ZIP/TAR 支持；Unicode 原生格式会拒绝）。
    CodePage(CodePage),
    // 后续：Custom(DecoderChoice) — 与 NameFormat::HostDecoder 配套
}

pub struct ArchiveListing {
    pub entries: Vec<ArchiveEntry>,
    /// 格式自身定义文件名时为 None；否则说明实际采用了什么、为什么。
    pub decoding: Option<NameDecoding>,
}

pub struct NameDecoding {
    pub applied: NameEncoding,        // 永远是 Default 或 CodePage，不会是 Auto
    pub charset: Option<Charset>,     // applied=CodePage 时的语义名
    pub source: DecodingSource,       // Detected { confident } | Requested | FormatDefined | Unavailable
    pub supported: bool,              // 该格式是否接受 cp
    pub fingerprint: Option<NameFingerprint>, // 名字目录 CRC32（见第 7 条）
}
```

- `ArchiveEngine::list` 改为 `list(path, password, encoding) -> Result<ArchiveListing>`。`ArchiveEntry` 不变——编码元数据随 listing 返回，不污染条目。
- 新增 `preview_names(path, password, encoding, limit) -> Result<Vec<String>>`：编码选择对话框的实时预览（一次性查询，直接走 engine port，符合 ADR-0004 的分工判据）。
- 新增 `name_fingerprint(path) -> Result<Option<NameFingerprint>>`：持久化覆盖的校验查询（见第 7 条）。
- `ExtractOptions`、`TestOptions` 增加 `name_encoding: NameEncoding`；`update(path, ops, password, name_encoding)`；`archive_comment` 不增加（ZIP 归档注释在 `GetArchiveProperty` 里硬编码按 `CP_ACP` 解码，`cp` 属性对它无效，列为已知边界）。
- `CodePage` 在格式不支持时回落 `Default` + `FormatDefined`（全局设置可能把它带到 7z/RAR；逐档选择器只对支持的格式显示）；格式支持但设置失败时回落 `Unavailable`。`Auto` 遇到不支持格式同样回落 `Default` + `FormatDefined`。
- 删除测试：删掉这个参数，每个消费面（文档、CLI、executor、extract、update）都要自己找 7-Zip 的 FFI 开关并各自处理乱码；复杂度会扩散到 N 个调用点，因此它是在挣接口深度。

### 2. 检测是一个深模块，内核用现成检测器

新 crate `crates/name_encoding`，对外只有一个入口：

```rust
/// 读归档的名字目录，返回检测结果与指纹。非 ZIP / 无名字目录时返回 None。
pub fn inspect(path: &Path) -> Result<Option<Inspection>, InspectError>;

pub struct Inspection {
    pub detection: Option<Detection>,
    pub fingerprint: NameFingerprint,
    pub strategy: DecodingStrategy,
}

pub struct Detection {
    pub target: ChoiceTarget,   // v1 只会是 CodePage
    pub confident: bool,
}

pub struct NameFingerprint(pub u32);

/// 手动选择用的全量目录（静态表）。
pub fn choices() -> &'static [EncodingChoice];
pub struct EncodingChoice {
    pub target: ChoiceTarget,  // v1: CodePage
    pub label: &'static str,   // "GBK", "Shift-JIS", "Windows-1252", ...
    pub group: EncodingGroup,  // Chinese/Japanese/Korean/Western/DOS/...
    pub weight: u16,           // 排序权重，非检测置信度
}

#[non_exhaustive]
pub enum ChoiceTarget {
    CodePage(CodePage),
    // 后续：Custom(DecoderId)
}

#[non_exhaustive]
pub enum DecodingStrategy {
    /// 7-Zip 的 cp 属性可表达（ZIP；TAR 后续）。
    CodePage,
    /// 格式自身定义名字（7z/RAR），无需选择。
    FormatDefined,
    /// 宿主按原始名字重写条目路径（后续格式的自定义解码）。
    HostDecoder,
}
```

实现（全部藏在 `inspect` 后面）：

1. 定位 ZIP 中央目录：EOCD → ZIP64 记录（若有）→ 中央目录；SFX/前置数据导致偏移不匹配时，从 EOCD 向前扫描 `PK\x01\x02` 找到可完整解析的目录起点。非 ZIP 或解析失败返回 `Ok(None)`。
2. 逐条读原始名字字节。跳过有 UTF-8 标志（bit 11）或 Info-ZIP Unicode Path 额外字段（0x7075）的条目——它们是权威编码，不参与检测，也不被强制 `cp` 覆盖。
3. 把剩余的非 ASCII 名字（取 basename/目录名，去掉纯 ASCII 名字）用 `\n` 连接，截断到 256 KiB，喂给 `chardetng::EncodingDetector`；`guess_assess(None, true)` 得到 `(encoding, confident)`。
4. 用 `encoding_rs` 按猜测解码该样本做一次合理性检查：解码错误率 > 2% 或样本非 ASCII 字节 < 8 时降级为 `confident = false`。这是校验，不是重新训练；检测逻辑仍全部来自 `chardetng`。
5. `Encoding` → Windows 代码页的映射是一张静态表（UTF-8→65001、GBK→936、gb18030→54936、Big5→950、Shift_JIS→932、EUC-JP→51932、ISO-2022-JP→50220、EUC-KR→949、windows-125x→125x、IBM866→866、KOI8-R/U、ISO-8859-*、macintosh…）。无法映射的猜测不采纳。
6. 指纹：对目录里的原始名字字节（权威名字也参与，含权威标志、按目录顺序、以 NUL 分隔）计算 CRC32，封顶 4 MiB，并混入条目数。见第 7 条。

为什么用 `chardetng`：它是 Firefox 在用的成熟检测器，自带 27 个候选的统计模型，不需要我们准备训练集或调阈值；许可证兼容；纯 Rust、无 C 依赖；本地缓存完备。我们只在它外面加“ZIP 目录读取 + 权威标志跳过 + 解码错误校验 + 代码页映射”，不重写检测算法。

为什么不是“把 7-Zip 的多个解码视图拿来评分”：那个方案拿不到原始字节，只能对已解码文本做启发式，短样本上 GBK/Big5 难分，且没有语料调阈值。现方案直接在原始字节上跑成熟检测器，引擎也只需要打开一次 reader。

### 2b. 格式扩展缝（为其他格式的自定义解码预留）

检测内核与归档格式解耦：`name_encoding` 内部维护一个 `NameFormat` 适配器列表，v1 只注册 ZIP；TAR、RAR 或后续专有格式实现同一 trait，不改 `inspect` 的公共签名，也不改 engine 的 `list` 接口。

```rust
/// 一个归档格式的名字来源与解码策略。
pub trait NameFormat {
    fn id(&self) -> &'static str;
    /// 读名字目录；不是本格式时返回 Ok(None)。
    fn inspect(&self, path: &Path) -> Result<Option<NameCatalog>, InspectError>;
    /// 本格式额外提供的自定义解码项（v1 均为空）。
    fn custom_choices(&self) -> &'static [EncodingChoice] { &[] }
}

pub struct NameCatalog {
    pub names: Vec<RawName>,   // 原始字节 + 权威标志 + 条目索引
    pub fingerprint: NameFingerprint,
    pub strategy: DecodingStrategy,
}

static FORMATS: &[&dyn NameFormat] = &[&zip::ZipNames]; // 加格式 = 实现 trait + 注册一行
```

- `inspect` 遍历 `FORMATS`，第一个返回 `Some` 的生效；`chardetng`、代码页映射、CRC 指纹、`choices()` 全部复用，新增格式不复制检测逻辑。
- `DecodingStrategy::HostDecoder` 是“自定义解码”的正式落点：适配器给出原始名字与解码结果，引擎按条目索引覆盖 `ArchiveEntry.path`；提取走既有的 `bit7z_reader_extract_with_rename_c` 回调按 index 写目标名（该 FFI 已存在，不需要新增）。v1 不产生该策略，引擎 match 保留分支并返回 `UnsupportedOperation`；后续格式按需接入，无需改 `ArchiveEngine::list` 签名。
- 选择对话框的目录 = 共享 Windows 代码页目录 + 各适配器的 `custom_choices()`；v1 只有前者。自定义解码项与代码页同列展示，带来源标签。
- `NameEncoding` / `ChoiceTarget` / `DecodingStrategy` 标记 `#[non_exhaustive]`；新增自定义解码变体时同步升 `JOB_FILE_VERSION`（跨进程契约）。
- TAR 是第一个扩展用例：TAR 头里的原始名字直接交给 `chardetng`，应用仍走 `CodePage` 策略（`cp` 属性 TAR 已支持）；若 RAR 将来需要宿主重编码，则走 `HostDecoder` + rename 回调。

### 3. Auto 流程：检测一次，打开一次

`Bit7zEngine::list(..., Auto)`：

1. `name_encoding::inspect(path)`。
2. 返回 `None`（非 ZIP / 解析失败）→ 不设 `cp`，列全量，`Default` + `FormatDefined` 或 `Unavailable`；`supported` 由 `name_encoding_supported(reader)` 决定（ZIP 解析失败时仍为 true，选择器可手动覆盖）。
3. 返回 `Some` 但 `detection = None`（全部名字带权威标志或纯 ASCII）→ 不设 `cp`，`Default` + `FormatDefined`，`supported = true`，选择器保留。
4. 有检测结果且 `target = ChoiceTarget::CodePage(cp)` → 打开 reader，`useFormatProperty("cp", cp)`，列全量，`CodePage(cp)` + `Detected { confident }`。
5. 检测结果等于系统默认（OEM/ACP）时可仍显式设 `cp`（解码等价，便于 UI 说明），也可以选择不设；实现取“显式设”，行为可预测。
6. `strategy = FormatDefined` 不设 `cp`；`strategy = HostDecoder` 是后续格式的预留分支，v1 不产生，引擎返回 `UnsupportedOperation`。

`Default` / `CodePage` 策略不调用 `inspect`（除非文档需要指纹），直接打开一次 reader。没有第二次打开，也没有探测采样。

### 3b. FFI 增量（全部在 demo.h / bridge.cc，不改 bit7z 与 vcpkg）

```c
// 7-Zip 的 cp 属性：open 之后、读名字之前调用；失败（格式不支持）返回 -1。
extern "C" int32_t bit7z_reader_set_code_page(void* reader, uint32_t code_page);
// 预览：按给定索引写 NUL 分隔的 UTF-8 path；out 为空时返回所需字节数。
extern "C" int32_t bit7z_reader_paths_at(void* reader, const uint32_t* indices,
    uint32_t count, char* out, uint32_t out_size);
// v1 仅 ZIP 返回 1（detectedFormat() == BitFormat::Zip）。
extern "C" int32_t bit7z_reader_name_encoding_supported(void* reader);
// update 重写前设置；setFormatProperty 只记录，不会失败。
extern "C" void bit7z_editor_set_code_page(void* editor, uint32_t code_page);
// 排序权重与自定义代码页校验。
extern "C" void bit7z_system_code_pages(uint32_t* ansi, uint32_t* oem); // GetACP/GetOEMCP
extern "C" int32_t bit7z_code_page_is_valid(uint32_t code_page);        // IsValidCodePage
```

`ffi_gen.rs` 的声明需按同一风格补入（该文件由 bindgen 生成后提交，仓库内没有生成脚本），并在 `bridge.cc` 的 force-symbol 列表里各加一行。

### 4. 会话内固定，换编码 = 重开文档

- `ArchiveSession::open(id, engine, path, password, encoding)` 把 `Auto` 解析一次，保存解析后的 `NameEncoding` 与 `NameDecoding`；`reload()`、`refresh_archive_indices()`、`extract_to_workdir()` 全部复用解析后的编码。会话生命周期内不再检测。
- `ArchiveSession` 暴露 `name_encoding()` / `name_decoding()`。
- 用户在文档层换编码时不改会话，而是 `ArchiveDocument::start_open(password, Fixed(choice))` 重开：ready → loading → ready，复用已验证的打开链路。有未提交修改或提交在飞时直接拒绝并 toast（v1；确认对话框后续补）。
- 密码从旧 session 的 `password()` 取，不新增文档字段。

### 5. 全链路贯穿（否则只修了显示）

编码必须同时进入所有“名字会落地或被重写”的面：

- `session.extract_to_workdir` → `ExtractOptions.name_encoding`（编辑工作目录路径）。
- `archive_document` 的解压/测试作业 → `JobSpec::Extract/Test` 增加 `encoding: NameEncoding`。
- 提交 → `JobSpec::Update` 增加 `encoding`；executor 的 `Bit7zEngine::update` 在 editor open 后立刻 `set_code_page`，再执行 rename/delete/apply，保证未改动条目在整档重写时不被二次转码。
- `Add/Delete/Rename/NewFolder` 这些 job 变体同样携带 `encoding`（shell/CLI 触发时传 `Auto`；若 GUI 直接提交它们，传会话解析值）。
- `task::runner` 把 spec 的 encoding 传给 `list/extract/test/update`；`cli` 默认 `Auto` 并提供 `--encoding auto|system|<label>|cpNNN`。
- `JOB_FILE_VERSION` 2 → 3：旧 executor 干净拒绝（沿用 ADR-0003 的先例），不做缺省兼容。
- `NameEncoding` 直接 serde（`{"kind":"auto"}` / `{"kind":"default"}` / `{"kind":"code_page","code_page":936}`），因为它与 `EngineOp` 一样是跨进程值语义。

### 6. UI：检测结果可见，选择一键可达，列表全量

- 文档状态增加 `encoding_policy: NameEncoding` 与 `name_decoding: Option<NameDecoding>`。
- 编码 chip 合并进现有文档工具栏 `DocumentToolbarItem`（面包屑之后），不新增独立 `ToolbarItemLocation::PrimaryRight` 段（避免再向 workspace 注册一段；chip 是文档作用域）：显示“编码：GBK（自动）… / 编码：系统默认… / 编码：格式定义…”，点击打开选择对话框；Loading/Failed/空白工作区/不支持格式时隐藏。
- 低置信度（`confident == false`）时在 explorer 上方显示内联条：“文件名编码可能识别有误（已按 GBK 显示）[选择编码…] [忽略]”；忽略只作用于当前文档会话。
- 选择对话框（hosted，复用 `password_dialog` 的挂载方式）：
  - 列表来自 `name_encoding::choices()` 的**全量 Windows 代码页目录**（约 60–70 项：Unicode、简体/繁体/日/韩、西欧、中欧、西里尔、希腊、土耳其、希伯来、阿拉伯、波罗的海、越南、DOS/OEM、ISO-8859、Mac），可搜索（标签/代码页号/WHATWG 名）；v1 平铺按权重排序，检测结果与系统 ACP/OEM 置顶，组头留待后续。
  - 排序：检测结果置顶并标注“检测结果（置信度：高/低）”；其次系统 ACP/OEM；余下按 `weight` 降序，再按组与代码页号。`weight` 是静态流行度（UTF-8 100、GBK 95、Big5 85、Shift-JIS 85、EUC-KR 80、1252 70、437 60…），不是检测置信度。
  - 底部提供“其他代码页 (CP____)”输入，经 `IsValidCodePage` 校验；校验通过即可预览与应用。
  - 高亮项用 `preview_names` 展示最多 5 个真实条目名（120ms 防抖 + 代数计数丢弃过期回复）。预览由 7-Zip 执行，所以目录里没有的代码页（包括 437/850 和自定义 cp）也能正确预览——这是选择 `preview_names` 而不是本地 `encoding_rs` 解码的原因。
  - 应用即重开；选“自动检测”则重开为 `Auto`。
- 属性对话框归档页增加只读行“文件名编码：GBK（自动识别）”，带“更改…”按钮，作为低干扰的常驻入口。
- 不支持 `cp` 的格式（7z/RAR）不显示 chip 与选择项，属性页显示“格式定义（Unicode）”。
- UI 只根据 `NameDecoding.supported` / `strategy` 决定是否显示入口，不按扩展名硬编码格式；后续格式只要适配器返回 `CodePage` 或 `HostDecoder` 策略，就自动获得 chip 与选择对话框，无需改文档层。

### 7. 持久化：显式选择 + 名字目录 CRC 指纹

- 用户设置 `archives.name_encoding`（枚举 `auto` / `system`，默认 `auto`；全局强制某个代码页由逐档覆盖承担，避免设置面板出现几十项枚举），声明在 `archive_document/src/keys.rs`，由设置面板自动生成。
- 应用状态 `archives_state.name_encoding_overrides: Json<Vec<NameEncodingOverride>>`（`state` 组，不进面板）：
  ```rust
  struct NameEncodingOverride {
      path: String,                 // 规范化、Windows 下大小写不敏感比较
      fingerprint: NameFingerprint, // ZIP 名字目录 CRC32
      encoding: NameEncoding,       // 永不为 Auto
      last_used_unix: i64,
  }
  ```
  上限 64 条 LRU。
- 指纹取 **归档名字目录的 CRC32**（原始非权威名字 + 权威标志 + 条目数，封顶 4 MiB），而不是整文件 CRC：整文件 CRC 是 O(文件大小)，10 GB 归档每次打开都不可接受；名字目录 CRC 是 O(目录)，且恰好对应“这个编码选择是否仍然适用于这批名字”。重打包但名字集不变时指纹稳定，选择继续有效；名字/标志变化时指纹变化，覆盖失效。
- 查找流程：UI 线程按规范化路径查覆盖表（无条目则直接 `Auto`，零 I/O）→ 有条目时后台调用 `engine.name_fingerprint(path)` → 与存储值一致则用 `Fixed(encoding)`，不一致则用 `Auto` 并让 UI 删除过期条目。只有存在覆盖的归档才多一次目录读；文件已变的失配路径才会回落 `Auto` 重新检测。
- 只持久化用户**显式选择**；`Auto` 的结果不落盘（文件可能变化）。选回“自动检测”即删除该档覆盖。
- `Default` / `CodePage` 打开时 `NameDecoding.fingerprint` 为 `None`（没有跑检测）；保存显式选择前调用一次 `engine.name_fingerprint(path)` 补指纹，失败则不写覆盖。
- 非 ZIP / 无名字目录时不提供覆盖（v1 选择器本身只对 ZIP 显示）。

## 核心形状

```rust
// name_encoding（深模块；ZIP 目录读取、chardetng、映射、CRC 都藏在这里）
pub fn inspect(path: &Path) -> Result<Option<Inspection>, InspectError>;
pub fn choices() -> &'static [EncodingChoice];

// bit7z-rs
pub fn list(&self, path: &Path, password: Option<&Password>, encoding: NameEncoding)
    -> Result<ArchiveListing, ArchiveError>;
pub fn preview_names(&self, path: &Path, password: Option<&Password>,
    encoding: NameEncoding, limit: usize) -> Result<Vec<String>, ArchiveError>;
pub fn name_fingerprint(&self, path: &Path) -> Result<Option<NameFingerprint>, ArchiveError>;

// session
impl ArchiveSession {
    pub fn open(id: u64, engine: Arc<dyn ArchiveEngine>, path: &Path,
        password: Option<&Password>, encoding: NameEncoding) -> Result<Self, SessionError>;
    pub fn name_encoding(&self) -> NameEncoding;
    pub fn name_decoding(&self) -> Option<&NameDecoding>;
}

// document
impl ArchiveDocument {
    pub fn open_with_encoding(path: PathBuf, engine: Arc<dyn ArchiveEngine>,
        encoding: NameEncoding, cx: &mut App) -> Entity<Self>;
    fn start_open(&mut self, password: Option<Password>, encoding: NameEncoding, cx: &mut Context<Self>);
}
```

## 测试策略

- `name_encoding` 纯/集成测试（手工构造最小 ZIP，stored 条目）：
  - GBK 中文名、Shift-JIS 日文名、Big5 繁体名、UTF-8 无标志、混合“部分 UTF-8 标志 + 部分 GBK”、纯 ASCII、CP437 DOS 名；断言 `inspect` 的检测代码页与 `confident`。
  - ZIP64 条目数/偏移；SFX 前置数据导致 CD 偏移不匹配时的扫描回退。
  - 指纹稳定性：同名字重打包不变；改名/改标志后变化；截断样本仍确定。
  - `choices()` 无重复代码页、权重单调、标签唯一。
- 引擎集成（真实 7-Zip，沿用 `engine_process_lock`）：`Auto` 解出正确名字且 `decoding.applied == CodePage(936/932)`；`CodePage` 下删除一个条目后其余中文名原样保留；`Auto` 下解压落盘文件名正确；`preview_names` 对 437/自定义 cp 返回可读预览。
- 任务：`NameEncoding` 在 `JobSpec` 往返；版本 3 拒绝旧文件；runner 把 spec 编码传给 mock engine 的每个调用。
- 文档：覆盖表按指纹命中/过期；过期条目被删除并回落 `Auto`；选择对话框排序（检测结果置顶、系统 cp 次之、权重）；脏会话确认；组件测试按 `.agents/COMPONENT_TEST_RULES.md` 走 readers/behavior。

## 竖切里程碑

- **M1 检测内核**：`name_encoding` crate（`NameFormat` 适配器 trait、ZIP CD 读取、chardetng、代码页映射、全量目录、CRC 指纹）；纯测试 + 手工 ZIP 夹具。
- **M2 引擎与全链路**：`NameEncoding`/`ArchiveListing`/`NameDecoding`；FFI `set_code_page`/`paths_at`/`name_encoding_supported`/`editor_set_code_page`/`system_code_pages`/`is_valid_code_page`；`list` 的 Auto 流程；`preview_names`/`name_fingerprint`；session 固定编码；extract/test/update 传参；job spec + executor + CLI + 版本升 3。
- **M3 选择体验**：文档状态、工具栏 chip、歧义横幅、全量可搜索选择对话框（预览/权重/自定义 cp）、重开与脏确认、属性页行、设置键与逐档 CRC 覆盖。
- **M4 调优与扩展**：真实语料回归（GBK/Big5/SJIS/UTF-8 无标志/DOS/Mac 文件名）、置信度阈值与文案、TAR `NameFormat` 适配器（`CodePage` 策略，含 `_posixMode` 写侧测试）。

## 考虑过的替代方案

- **自研启发式评分（原 rev.1 方案）**：没有足够语料训练/调阈值；短样本 GBK/Big5 难分。改为 `chardetng`，只在其外层做格式读取、权威标志过滤与解码校验。
- **把 7-Zip 的多个解码视图拿来评分**：拿不到原始字节，评分对象是已解码文本；需要多开 reader 探测，且置信度无法可靠校准。现方案在原始字节上检测，打开一次。
- **用 `zip` crate 读目录**：`name_raw()` 可用，但 9.0.4 的 UTF-8 标志类型在私有 `format` 模块里不可命名，且拿不到 0x7075 额外字段；为检测写一个约 200 行的中央目录读取器更可控，也能顺带算 CRC 指纹。若后续需要更广的 ZIP 兼容性再评估。
- **整文件 CRC 做持久化指纹**：O(文件大小)，大归档每次打开不可接受；名字目录 CRC 与决策语义一致且成本 O(目录)。
- **size + mtime 做指纹**：mtime 变化（复制/重新下载）会误判失效，mtime 精度也因文件系统而异；CRC 更稳。
- **检测放在文档层/服务门面**：会把 ZIP 解析、chardetng、代码页映射带进 UI，违反“session/task/engine port 三层分工，拒绝 service 门面层”。
- **给 bit7z/vcpkg 打补丁增加 reader 构造参数**：不必要；`useFormatProperty` 是上游公开 API 且自带测试覆盖。
- **打开时总是弹编码选择框**：对绝大多数健康归档是噪音；置信度高时静默。
- **只修显示、不动 extract/update**：会出现“表里正确、落盘乱码、重写二次转码”，是半成品；因此编码必须进 job 契约。

## 后果与已知边界

- 新增依赖：`chardetng 0.1.17`、直接依赖 `encoding_rs 0.8`、`crc32fast 1`（后两者已在 `Cargo.lock`，`--offline` 可解析；chardetng 为 Apache-2.0 OR MIT）。`chardetng` 锁定 `0.1.x`；升级需重跑检测夹具，统计模型变化可能改变猜测。
- 新增约 200 行 ZIP 中央目录读取器（ZIP64/SFX 回退）；与 `format_detector/src/validators/zip.rs` 的 EOCD 读取有少量重复，后续可抽共享模块。
- 格式扩展缝已定：`name_encoding::NameFormat` 适配器 + `DecodingStrategy`；TAR/RAR 等后续接入不改 `inspect` 或 `ArchiveEngine::list` 签名；`HostDecoder` 走既有 `extract_with_rename` 回调，无需新增 FFI。
- 检测只覆盖 `chardetng` 的 WHATWG 候选集；CP437/850 等 DOS 代码页与部分 Mac 代码页不在其模型中，只能手动选择（选择器提供全量目录与预览）。
- `Auto` 的逐条目混合编码无法表达（7-Zip 只能整档 `cp`）；混合归档按多数非权威名字检测，低置信度时提示。
- 归档注释不跟随 `cp`（ZIP 硬编码 `CP_ACP`），列为已知边界。
- 文本预览的内容编码不在本期；检测器与 `encoding_rs` 已为它留好复用点。
- `ArchiveEngine::list` 返回类型与签名变更，mocks/测试/CLI 一次性机械更新；`JOB_FILE_VERSION` 升 3。

## 裁决记录（2026-11-04 grill）

全部按推荐项定稿：

1. **v1 仅 ZIP**；TAR 作为第一个 `NameFormat` 扩展用例在后续里程碑接入（读路径安全，写路径的 `_posixMode` 重置需集成测试）。
2. **auto 默认开启**（设置项 `archives.name_encoding` 默认 `auto`）。
3. **全量编码目录**：约 60–70 个 Windows 代码页，可搜索，附“自定义代码页”。
4. **UI 入口**：工具栏 chip + 低置信度歧义横幅；属性对话框保留只读行。
5. **文本预览内容编码不并入本期**；检测器与 `encoding_rs` 留作后续复用。
6. **低置信度判定**：`chardetng` 的 `confident == false` 即提示，不额外叠加“猜测 ≠ 系统默认”。

## 实施记录（2026-11-04）

- 实施 commit：`5f459d4a`（M1-M3）、`4e4b0769`（review 修正）。
- 崩溃修复：选择框曾从 `document.update` 闭包内回读同一实体，触发 GPUI double-lease panic；改为调用方预先捕获 decoding/preview context，选择框构造与渲染不再回读文档。
- 预览取样修正：选择框只取原始目录中“非权威且非 ASCII”的名字索引（`Inspection.legacy_indices`），避免前几条恰好是 UTF-8 标记条目时换编码看起来无变化；ZIP 没有可变名字时隐藏编码入口（Auto 报 `FormatDefined`）。

- `crates/name_encoding`：ZIP 中央目录读取（ZIP64/SFX/权威标志/0x7075）、`chardetng` 检测、WHATWG → Windows 代码页映射、全量目录与 CRC32 指纹；12 个单元测试。
- `crates/bit7z`：`NameEncoding`/`ArchiveListing`/`NameDecoding`；FFI `set_code_page`、`paths_at`、`name_encoding_supported`、`editor_set_code_page`、`writer_set_code_page`、`system_code_pages`、`is_valid_code_page`；`list`/`preview_names`/`name_fingerprint`；extract/test/update 传播（editor 与 update-mode writer 都设 cp）。集成测试覆盖 GBK 旧 ZIP 的检测、解压落盘、删除后名字保持、以及 add 时未改动名字不被二次转码。
- `session`/`task`/`executor`/`cli`：会话内固定编码；JobSpec v3 携带编码；runner 全链路传入；CLI `--encoding`。
- `archive_document`：`archives.name_encoding` 设置键、`archives_state.name_encoding_overrides` CRC 覆盖、工具栏编码 chip、低置信度横幅、全量可搜索选择对话框（7-Zip 预览）、属性页只读行；格式扩展缝 `NameFormat` + `DecodingStrategy` 已就位（v1 只注册 ZIP）。
