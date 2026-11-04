# ely 组件主题 × gpui-kit 主题：桥接机制调研

- 日期：2026-11-04
- 调研对象：`ely-core 0.2.0`（本仓库锁定版本）与 `gpui-kit 0.8.1` → `gpui-component 0.8.1` / `gpui-base 0.8.1`（`gpui-pre 0.3.10`）
- 一手来源：crates.io registry 解出的源码（`~/.cargo/registry/src/rsproxy.cn-.../`），以及 ely 上游仓库 `ELY-Open-Source/Ely-GPUI-Components`（main @ `89bff049`，2026-11-03）。
- 结论性质：**可行性结论，未改动任何代码**。

---

## 0. 结论（TL;DR）

**没有任何现成的桥接机制。** ely 不依赖 gpui-kit，gpui-kit 也不知道 ely 的存在；两套主题各是一个独立的 gpui `Global`，互不可见。上游 `compat/kit` 是**纯测试套件**（`assets` / `desk` / `dialogs` / `focus` 四个 `#[cfg(test)]` 模块），不含 theme 模块，也没有明暗/调色板同步逻辑。

**但"把 gpui-kit 的主题应用到 ely 组件上"完全可行，而且不需要 fork 或打补丁。** 原因有三条：

1. 两侧的调色板字段都是 `gpui::Hsla`，**类型同构**，映射是纯值拷贝，不存在色彩空间换算。
2. 两侧都公开了"整包替换主题"的写入口：
   - ely：`ely_core::theme::Theme::set_palette(mode, Option<Palette>, cx)`，且 `Theme.colors: Palette` 是 pub 字段；
   - gpui-kit：`gpui_component::theme::Theme::update(cx, |t| t.colors = ...)` / `apply_config(...)` / `apply_semantic_config(...)`。
3. ely 组件**只读** `cx.theme().colors.*`（全仓 824 处读取，`src/` 内除 `theme/` 外没有任何硬编码语义色），所以整体换 `Palette` 能到达每一个 ely 控件。

代价是**语义不对称**：gpui-kit 的 `ThemeColor` 有 139 个字段，ely 的 `Palette` 是 37 个标量 + `chart[8]` + `ansi[16]` + `syntax(13)`。桥接能做到"观感一致"，做不到"逐像素一致"；必须选定**单一真源**，否则两边互相回写会打环。

---

## 1. 上游到底有没有桥

### 1.1 ely 不依赖 gpui-kit

`ely-core-0.2.0/Cargo.toml` 的依赖表里只有 `gpui`（= `gpui-pre 0.3.10`）、`gpui_platform`、`serde`/`serde_json`、`image`、`qrcode` 等；没有任何 `gpui-kit` / `gpui-component` / `gpui-base` 依赖，也没有 `compat` feature（features 仅 `fonts` / `platform` / `runtime_shaders` / `test-support`）。

### 1.2 上游 `compat/kit` 是测试套件，不是适配层

`https://github.com/ELY-Open-Source/Ely-GPUI-Components/tree/main/compat/kit`：

```
compat/kit/AGENTS.md
compat/kit/Cargo.toml
compat/kit/examples/
compat/kit/src/{assets.rs, desk.rs, dialogs.rs, focus.rs, lib.rs}
```

`src/lib.rs` 全文只有一句文档注释和四个测试模块：

```rust
//! Ely and GPUI Kit in one app and one window.

#[cfg(test)]
mod assets;

#[cfg(test)]
mod desk;

#[cfg(test)]
mod dialogs;

#[cfg(test)]
mod focus;
```

`AGENTS.md` 的标题是 "Ely beside GPUI Kit"，唯一一节是 Commands，说明该测试"在一个窗口里跑 Ely 与 GPUI Kit"，覆盖 tabbing、dialogs 和"one asset source"。逐个核对四个模块：

| 模块 | 内容 | 有主题代码吗 |
|---|---|---|
| `assets.rs` | 组合资产源同时供 ely 字体与 kit 图标 | 否 |
| `focus.rs` | Tab/Shift-Tab 在 button / field / code editor 间的遍历 | 否 |
| `dialogs.rs` | 对话框与输入控件共存 | 否 |
| `desk.rs` | 两种 init 顺序下的集成（focus / dialogs / 输入 / 合成按键） | 只出现 `ely_gpui_component::theme::Platform::current()`——这是 ely 的**平台 chrome 枚举**（窗口按钮/键帽由谁画），不是颜色或模式 |

所以：**没有调色板同步、没有明暗同步、没有主题适配层**。本仓库 `crates/workspace/tests/ely_coexistence.rs:4` 自称"upstream's `compat/kit` integration suite 的本地对照"，与此吻合：它验证的是共存（资产源、FocusScope、对话框），不是主题桥。

### 1.3 两套主题彼此不可见

| | ely | gpui-kit |
|---|---|---|
| 全局类型 | `ely_core::theme::Theme`（`impl Global`，`src/theme/mod.rs:77`） | `gpui_component::theme::Theme`（`impl Global`，`src/theme/mod.rs:234`） |
| 读取方式 | `ely_core::theme::ActiveTheme::theme(&App)` → `cx.theme()`（`mod.rs:79-89`），组件读 `cx.theme().colors.*` | `gpui_kit::component::ActiveTheme::theme(&App)`（`mod.rs:44-53`），`Theme` `Deref` 到 `ThemeColor`（`mod.rs:220-232`） |
| 明暗类型 | `Mode::{Light,Dark}`（`mod.rs:29-40`） | `ThemeMode::{Light,Dark}`（`mod.rs:807-811`） |
| 系统外观 | `impl From<WindowAppearance> for Mode`（`mod.rs:42-49`） | `impl From<WindowAppearance> for ThemeMode`（`mod.rs:828-835`） |

两者都实现了 `From<WindowAppearance>`，但**都不自带外观观察器**：`Theme::sync_system_appearance`（`mod.rs:354`）在 gpui-component 内没有调用点，需由宿主调用；ely 侧更是只有 `set_mode`。所以"两库明暗必须同步切换"这条现有规矩（`docs/ui/mandate.md:77`、AGENTS.md）只能靠应用层手工调用，目前也确实如此（见 §8）。

---

## 2. ely 侧：可注入到什么程度

### 2.1 `Theme` 的公开面

`src/theme/mod.rs:52-74`：

```rust
pub struct Theme {
    mode: Mode,                    // 私有
    high_contrast: bool,           // 私有
    color_blind_safe: bool,        // 私有
    transition: u64,               // 私有
    custom: [Option<Palette>; 2],  // 私有 —— 两个模式各自的"用户调色板"槽位
    pub colors: Palette,           // 公开：当前屏幕上的调色板
    pub density: Density,
    pub radius_scale: f32,
    pub font_scale: f32,
    pub font_family: SharedString,
    pub mono_family: SharedString,
    pub reduced_motion: bool,
    pub platform: Platform,
}
```

写入口（全部 `pub`）：

| API | 位置 | 语义 |
|---|---|---|
| `Theme::set_mode(mode, cx)` | `mod.rs:131` | 切模式，带 cross-fade 动画 |
| `Theme::set_mode_now(mode, cx)` | `mod.rs:138` | 切模式，立即生效 |
| `Theme::set_palette(mode, Option<Palette>, cx)` | `mod.rs:162` | **核心**：为某个模式安装整包调色板并淡入；传 `None` 恢复 ely 自带调色板 |
| `Theme::set_high_contrast(on, cx)` | `mod.rs:148` | 仅作用于 ely 自带调色板（`target()` 里自定义调色板优先，见 `mod.rs:186-201`） |
| `Theme::update(cx, \|t\| ...)` | `mod.rs:181` | 改非颜色 token（`radius_scale` / `font_scale` / 字体 / `reduced_motion` / `density`），并 `refresh_windows()` |
| `Theme::palette()` | `mod.rs:176` | 读取当前模式的**目标**调色板（自定义优先） |

注意两点：

- `custom` 与 `mode` 是私有字段，外部**无法**一次写两个模式的槽位，只能对 `Mode::Light` / `Mode::Dark` 各调一次 `set_palette`。
- 直接写 `Theme::update(cx, |t| t.colors = p)` 也能立即换色，但只改当前帧，不动 `custom`；之后任何 `set_mode` 都会把颜色换回 ely 自带（或 `custom` 里的）调色板。要"持久跟随"，必须用 `set_palette`。

### 2.2 `Palette` 的字段

`src/theme/palette.rs:113` 起由 `mixable!` 宏生成，所有字段 `pub`：

- 37 个标量语义色：`bg, surface, sunken, overlay, hover, active, border, border_strong, fg, fg_muted, fg_subtle, fg_disabled, accent, accent_hover, on_accent, on_media, focus, link, selection, success, warning, danger, info, success_subtle, warning_subtle, danger_subtle, info_subtle, backdrop, media_backdrop, shimmer, glass, shadow, tooltip_bg, tooltip_fg, paper, ink`
- `chart: [Hsla; 8]`
- `ansi: [Hsla; 16]`
- `syntax: Syntax`（13 个代码着色 token）

没有 `Default`，但有两个现成基线：`Palette::light(bool)`（`palette.rs:231`）与 `Palette::dark(bool)`（`palette.rs:303`）。因此映射函数的正确写法是"以对应模式的原生盘为底，覆盖能映射的字段"，未映射字段（`ansi` / `syntax` / `paper` / `ink` / 部分 `chart`）自动保留。

### 2.3 组件确实只读这些 token

- `buttons/button.rs:54-85`：`colors.accent` / `accent_hover` / `surface` / `hover` / `active` / `border` / `border_strong` / `fg`，并按状态用 `mix()` 派生。
- `forms/input.rs:108-142`：`colors.danger` / `focus` / `border_strong` / `sunken` / `surface` / `fg_disabled` / `fg`。
- 全 `src/` 共 824 处 `colors.` 读取（含 `theme/` 与内置测试）；`src/`（`theme/` 之外）的 `rgb(0x…)` / `white()` / `black()` 只剩 `transparent_black()`、颜色选择器的渐变端点和文档示例——都不是语义色。

结论：**换 `Palette` 就能整体改观感**，不需要逐个组件改造。

---

## 3. gpui-kit 侧：可注入到什么程度

### 3.1 `Theme` 的公开面

`gpui-component-0.8.1/src/theme/mod.rs:146-212`（`Theme` 同时 `Serialize`/`Deserialize`）：

```rust
pub struct Theme {
    pub colors: ThemeColor,                 // 139 个 Hsla 字段
    pub tokens: ThemeTokens,                // 同 139 个名字，但可携带渐变 Background
    pub highlight_theme: Arc<HighlightTheme>,
    pub light_theme: Rc<ThemeConfig>,       // 主题文件（字符串色值）
    pub dark_theme: Rc<ThemeConfig>,
    pub mode: ThemeMode,
    pub font_family: SharedString,
    pub font_size: Pixels,
    pub mono_font_family: SharedString,
    pub mono_font_size: Pixels,
    pub radius: Pixels,
    pub radius_lg: Pixels,
    pub shadow: bool,
    pub focus_ring: bool,
    pub transparent: Hsla,
    pub scrollbar_mode: ScrollbarMode,
    // notification / list / sheet / motion
}
```

写入口：

| API | 位置 | 备注 |
|---|---|---|
| `Theme::global(cx)` / `Theme::global_mut(cx)` | `mod.rs:239` / `:251` | `global_mut` 是裸写路径：**不**同步 `tokens`、**不**重投影 Base、**不**重绘（文档明确警告，`mod.rs:243-249`） |
| `Theme::update(cx, \|t\| ...)` | `mod.rs:288` | **推荐写路径**：闭包后 reconcile `colors`↔`tokens`、重建 Base 投影（`sync_base`）、`refresh_windows()` |
| `Theme::change(mode, None, cx)` | `mod.rs:389` | 加载该模式**已注册**的 `light_theme`/`dark_theme`，会**覆盖**刚手写的颜色 |
| `Theme::apply_config(&mut self, &Rc<ThemeConfig>)` | `schema.rs:1064` | 公开，安装一份主题文件 |
| `Theme::apply_semantic_config(&mut self, &SemanticThemeConfig)` | `mod.rs:661` | 公开，只写 17 个语义色 + 半径/间距/字号/阴影 |
| `ThemeRegistry::load_themes_from_str(&mut self, &str)` | `registry.rs:151` | 按名字注册主题；**同名不覆盖**（`:154`） |
| `ThemeRegistry::watch_dir(dir, cx, on_load)` | `registry.rs:98` | 监听 `themes/*.json` 热重载 |

`ThemeColor`（`theme_color.rs:57-343`）是 139 个 `pub Hsla`，`derive(Default, Copy)`，另有 `ThemeColor::light()` / `dark() -> Arc<Self>`（`:549` / `:554`）。

### 3.2 一个容易踩的坑：Base 是第二份主题

`gpui-component` 会把主题**投影**到 `gpui_base::Theme`（另一个独立 `Global`，`gpui-base-0.8.1/src/theme.rs:16-38`），滚动条、resize handle 等 Base 组件读的是那份副本。`Theme::update` / `change` 末尾都会调 `Theme::sync_base(cx)`（`mod.rs:473`）重建它。

所以：**任何绕过 `Theme::update` 的直写，都必须自己补 `sync_base` + `refresh_windows`，否则 Base 组件会停留在旧颜色。** 反过来，`sync_base` 会整体重建，直接写在 Base 全局上的颜色会被抹掉。

---

## 4. 方案 A（推荐）：gpui-kit → ely

适用前提：gpui-kit 是主家族（壳、标题栏、TableView、设置面板都是），ely 按面取用，所以让 **gpui-kit 当唯一真源**，ely 跟随。

### 4.1 明暗同步

```rust
use gpui_kit::component::theme::{Theme as KitTheme, ThemeMode};

fn mode_from_kit(mode: ThemeMode) -> ely_core::theme::Mode {
    match mode {
        ThemeMode::Light => ely_core::theme::Mode::Light,
        ThemeMode::Dark => ely_core::theme::Mode::Dark,
    }
}

// 切换时先让 gpui-kit 落地，再让 ely 跟随
KitTheme::change(mode, None, cx);
ely_core::theme::Theme::set_mode(mode_from_kit(mode), cx);
```

两边都有 `From<WindowAppearance>`，跟系统外观时同理：`gpui_component::theme::Theme::sync_system_appearance(None, cx)` 之后把 `Theme::global(cx).mode` 喂给 ely。

### 4.2 调色板映射

```rust
use ely_core::theme::{Mix as _, Palette};
use gpui_kit::component::theme::ThemeColor;

/// 以 ely 对应模式的原生盘为底，覆盖 gpui-kit 能表达的字段。
fn palette_from_kit(kit: &ThemeColor, mut base: Palette) -> Palette {
    base.bg            = kit.background;
    base.surface       = kit.group_box;          // gpui 没有 card 语义，group_box 最接近
    base.sunken        = kit.muted;
    base.overlay       = kit.popover;
    base.hover         = kit.accent;             // gpui `accent` 的注释就是 "hover background on MenuItem/ListItem"
    base.active        = kit.list_active;
    base.border        = kit.border;
    base.border_strong = kit.input;
    base.fg            = kit.foreground;
    base.fg_muted      = kit.muted_foreground;
    base.fg_subtle     = kit.muted_foreground.mix(&kit.background, 0.15);
    base.fg_disabled   = kit.muted_foreground.mix(&kit.background, 0.35);
    base.accent        = kit.primary;
    base.accent_hover  = kit.primary_hover;
    base.on_accent     = kit.primary_foreground;
    base.on_media      = kit.primary_foreground;
    base.focus         = kit.ring;
    base.link          = kit.link;
    base.selection     = kit.selection;
    base.success       = kit.success;
    base.warning       = kit.warning;
    base.danger        = kit.danger;
    base.info          = kit.info;
    // gpui-kit 没有 *_subtle：用 ely 的 Mix 往底色里兑，保持观感
    base.success_subtle = kit.success.mix(&kit.background, 0.88);
    base.warning_subtle = kit.warning.mix(&kit.background, 0.88);
    base.danger_subtle  = kit.danger.mix(&kit.background, 0.88);
    base.info_subtle    = kit.info.mix(&kit.background, 0.88);
    base.backdrop       = kit.overlay;           // gpui `overlay` 是 Dialog 的遮罩（dialog.rs:340）
    base.media_backdrop = kit.overlay;
    base.shimmer        = kit.skeleton;
    base.glass          = kit.popover;
    base.shadow         = kit.foreground;
    base.tooltip_bg     = kit.popover;
    base.tooltip_fg     = kit.popover_foreground;
    // paper / ink 是二维码固定黑白，不映射
    base.chart[..4].copy_from_slice(&[kit.chart_1, kit.chart_2, kit.chart_3, kit.chart_4]);
    base
}
```

映射表的语义依据（全部来自字段文档注释）：

| ely | ← gpui `ThemeColor` | 依据 |
|---|---|---|
| `bg` | `background` | "Default background color" |
| `surface` | `group_box` | gpui 无 card token；`group_box` 是唯一"卡片底" |
| `sunken` | `muted` | "Muted backgrounds such as Skeleton and Switch" |
| `overlay` | `popover` | "Background color for Popover" |
| `hover` | `accent` | "accents such as hover background on MenuItem, ListItem" |
| `active` | `list_active` | 无独立 pressed token |
| `border` / `border_strong` | `border` / `input` | 输入框描边强于 hairline |
| `fg` / `fg_muted` | `foreground` / `muted_foreground` | |
| `accent` / `accent_hover` / `on_accent` | `primary` / `primary_hover` / `primary_foreground` | |
| `focus` | `ring` | "Used for focus ring" |
| `selection` | `selection` | |
| `backdrop` | `overlay` | Dialog 遮罩（`dialog/dialog.rs:340`） |
| `shimmer` | `skeleton` | |
| `chart[0..4]` | `chart_1..4` | gpui 只有 4 个 chart 色 |

### 4.3 安装（两模式 + 非颜色 token）

```rust
use ely_core::theme::Mode as ElyMode;

fn sync_ely_from_kit(cx: &mut App) {
    // 1) 先取值，结束对 cx 的不可变借用；再解析两个模式的 resolved colors。
    //    light_theme/dark_theme 里是字符串色值，必须经 apply_config 才能得到 Hsla；
    //    在副本上做，不污染全局。
    let (light, dark, kit_mode, radius, font, mono, font_size) = {
        let kit = gpui_kit::component::theme::Theme::global(cx);
        let mut probe = kit.clone();
        probe.apply_config(&probe.light_theme.clone());
        let light = palette_from_kit(&probe.colors, ely_core::theme::Palette::light(false));
        probe.apply_config(&probe.dark_theme.clone());
        let dark = palette_from_kit(&probe.colors, ely_core::theme::Palette::dark(false));
        (
            light,
            dark,
            kit.mode,
            kit.radius,
            kit.font_family.clone(),
            kit.mono_font_family.clone(),
            kit.font_size,
        )
    };

    // 2) 两个槽位各装一次（custom 私有，只能走 set_palette）
    ely_core::theme::Theme::set_palette(ElyMode::Light, Some(light), cx);
    ely_core::theme::Theme::set_palette(ElyMode::Dark, Some(dark), cx);

    // 3) 模式与刻度
    ely_core::theme::Theme::set_mode_now(mode_from_kit(kit_mode), cx);
    ely_core::theme::Theme::update(cx, |t| {
        t.radius_scale = f32::from(radius) / 6.0;   // ely Radius::Md 基准 6px（tokens.rs）
        t.font_scale = f32::from(font_size) / 16.0; // gpui 默认 16px / ely base_rem 16px
        t.font_family = font;
        t.mono_family = mono;
    });
}
```

（`f32::from(Pixels)` 存在：`gpui-pre-0.3.10/src/geometry.rs:2921`。）

### 4.4 顺序与坑

1. **先切模式，再写颜色。** `Theme::change` 会重载已注册主题、覆盖手写颜色（`mod.rs:282-287`、`:312-326`）。
2. **`set_palette` 有动画。** 它每次都会 `fade_to_target`（`mod.rs:162-174`、`:203`）。启动时连调两次再 `set_mode_now` 可以压掉观感；运行中换主题则会看到约一次 `motion::THEME` 的淡入，通常可接受，若不想要就直接 `Theme::update(|t| t.colors = p)`（代价是不持久，见 §2.1）。
3. **动画顺序**：`set_palette` 的淡入目标是"当前模式"的槽位。要避免多余的来回淡入，先装**非当前**模式，最后装**当前**模式，再 `set_mode_now` 收尾（§4.3 的写法在两种当前模式下都只淡一次，且随后被 `set_mode_now` 立即截断）。
4. **`high_contrast` / `color_blind_safe` 对自定义盘无效**：`target()` 在 `custom[mode].is_some()` 时直接返回自定义盘（`mod.rs:186-201`）。装了 kit 的盘之后，ely 自己的高对比开关就静默失效——如果设置面板里还留着这个开关，需要一并处理。
5. **`density` / `reduced_motion` 无 gpui-kit 对应 token**。gpui 有 `motion: MotionTokens`（`mod.rs:210`），但不是布尔；`density` 在 gpui-kit 里没有等价物。要么保留 ely 默认，要么由应用自己的设置键驱动。

---

## 5. 方案 B：ely → gpui-kit（反向）

把 ely 的盘投影到 gpui-kit。两条路径：

### 5.1 全量：`Theme::update` 直写 `ThemeColor`

```rust
// ely 没有 inherent 的 `Theme::global`；读法只有 `ActiveTheme for App`。
// 先 clone 出来，结束对 cx 的不可变借用，再进 `Theme::update`。
let p = ely_core::theme::ActiveTheme::theme(cx).colors.clone();

gpui_kit::component::theme::Theme::update(cx, move |t| {
    t.colors = ThemeColor {
        background: p.bg,
        foreground: p.fg,
        border: p.border,
        input: p.border_strong,
        ring: p.focus,
        primary: p.accent,
        primary_hover: p.accent_hover,
        primary_foreground: p.on_accent,
        accent: p.hover,
        accent_foreground: p.fg,
        muted: p.sunken,
        muted_foreground: p.fg_muted,
        popover: p.overlay,
        popover_foreground: p.fg,
        selection: p.selection,
        link: p.link,
        danger: p.danger,
        success: p.success,
        warning: p.warning,
        info: p.info,
        overlay: p.backdrop,
        skeleton: p.shimmer,
        chart_1: p.chart[0], chart_2: p.chart[1], chart_3: p.chart[2], chart_4: p.chart[3],
        ..Default::default()   // ThemeColor: Default + Copy（theme_color.rs:57）
    };
});
```

`Theme::update` 负责 reconcile `tokens`、重建 Base 投影、刷新窗口（`mod.rs:288-336`）。**不要**用 `global_mut` 直写后不收尾。

### 5.2 最省：`apply_semantic_config`（17 色）

`SemanticThemeConfig`（`schema.rs:86-122`）只有 17 个颜色 + 半径/间距/字号/阴影，和 ely 的核心盘几乎一一对应（`hex()` 是本地小工具：把 `Hsla::to_rgb()` 格式化成 `#rrggbbaa`，字段类型是 `Option<SharedString>`）：

```rust
use gpui_kit::component::theme::{
    SemanticColorConfig, SemanticThemeConfig,
    Theme as KitTheme,
};

let p = ely_core::theme::ActiveTheme::theme(cx).colors.clone();

KitTheme::update(cx, move |t| {
    let _ = t.apply_semantic_config(&SemanticThemeConfig {
        colors: SemanticColorConfig {
            background: Some(hex(p.bg)),
            foreground: Some(hex(p.fg)),
            primary: Some(hex(p.accent)),
            primary_foreground: Some(hex(p.on_accent)),
            muted: Some(hex(p.sunken)),
            muted_foreground: Some(hex(p.fg_muted)),
            accent: Some(hex(p.hover)),
            accent_foreground: Some(hex(p.fg)),
            destructive: Some(hex(p.danger)),
            border: Some(hex(p.border)),
            input: Some(hex(p.border_strong)),
            ring: Some(hex(p.focus)),
            ..Default::default()
        },
        ..Default::default()
    });
});
```

注意其覆盖面（`mod.rs:609-649`）：只写 `background/foreground/popover/primary/secondary/muted/accent/danger/border/input/ring` 这些通用字段，**不写** `selection`，也**不写**任何 `button_*` / `list_*` / `table_*` / `tab_*` / `sidebar_*` / `scrollbar_*` / `chart_*`。这些组件专属色会留在 gpui-kit 默认值上，视觉上会和 ely 的控件产生差异。

### 5.3 注册成一份主题文件

若要 `Theme::change` 时自动生效（而不是每次手写），可以把 ely 盘序列化成 `ThemeSet`/`ThemeConfig`（`schema.rs:22-82`，颜色是 dotted-key 的字符串），用 `ThemeRegistry::global_mut(cx).load_themes_from_str(json)` 注册，再写 `Theme::global_mut(cx).light_theme = Rc::new(config)`。

两个限制：

- `load_themes_from_str` **同名不覆盖**（`registry.rs:154`）；
- registry 的 map 私有，没有"按名字选主题"的公开 API——选主题要自己改 `Theme.light_theme` / `dark_theme` 这两个 pub 字段，再 `Theme::change`。

### 5.4 反向的坑

- `Theme::change` 会重载已注册主题，把"手写进 `colors` 的 ely 色"覆盖掉。若走 5.1/5.2 的直写路线，**不要**再让应用调用 `Theme::change` 切模式；要么用 `Theme::update(|t| t.mode = ...)` 并在之后二次 update 写色（`mod.rs` 文档明确要求"切模式与写色分成两次 update"），要么把颜色注册成主题文件（5.3）。
- gpui-kit 的 139 字段里有 28 个 `button_*`、10 个 `table_*`、7 个 `sidebar_*`、6 个 `list_*`、6 个 `tab*`、3 个 `scrollbar_*`、8 个 `chart_*` 等，ely 根本没有对应语义。默认值会露出 gpui-kit 的原生观感——反向桥注定比正向桥更"不像"。

---

## 6. 方案 C：中立主题规格（若要做主题设置）

如果后续要做"主题设置 / 导入主题文件"，最干净的是**第三份中立规格**（一个 `struct AppPalette`，字段取两库的并集的最小公倍数），然后两个投影函数：

```
AppPalette ──project──> ely Palette（丢弃 ansi/chart5-8/syntax 或保留默认）
           └─project──> gpui ThemeColor（未映射字段留 Default 或按规则派生）
```

这样：

- 只有一个"当前主题"状态，不会出现两个全局互相回写的环路；
- 两侧的差异集中在两个投影函数里，可单测（纯函数，不需要 gpui 窗口）；
- 将来切到第三个组件库时只需再加一个投影。

代价是多一层类型和约 150 行样板，且必须决定"中立盘的字段语义"（例如 `accent` 到底是品牌色还是 hover 底——两库对 `accent` 的定义正好相反：ely 的 `accent` = primary 按钮底，gpui 的 `accent` = hover 底）。

---

## 7. 不对称清单（桥接能做到什么程度）

| 能力 | 正向（kit → ely） | 反向（ely → kit） |
|---|---|---|
| 明暗模式 | ✅ 1:1 | ✅ 1:1 |
| 核心 20 余个语义色 | ✅ 精确 | ✅ 精确 |
| 组件状态色（button_/list_/table_/tab_/sidebar_/scrollbar_） | ⚠️ ely 没有这些 token，由 ely 自己 mix 派生，观感近似 | ⚠️ ely 没有，只能留默认或规则派生 |
| `*_subtle` 软底 | ⚠️ gpui 没有，需 `mix()` 兑底 | — |
| `chart[8]` | ⚠️ gpui 只有 4 色，其余留 ely 默认 | ⚠️ 只能取前 4 |
| `ansi[16]` / `syntax(13)` | ❌ gpui `ThemeColor` 没有终端色；语法色在独立的 `highlight_theme: Arc<HighlightTheme>`（`highlighter/registry.rs:468`）里，类型不同 | ❌ 同上 |
| `paper` / `ink`（二维码固定黑白） | ❌ 设计上就不该随主题变 | — |
| 字体 / 字号 | ✅ `font_family` / `font_size` ↔ `font_family` / `font_scale` | ✅ |
| 圆角 | ⚠️ `radius: Pixels` ↔ `radius_scale: f32`（基准 6px），只能等比缩放，不能分别控制 `radius_lg` | ✅ 反向可分别给 `radius`/`radius_lg` |
| 阴影 | ⚠️ gpui 只有 `shadow: bool` + `transparent`，ely 是按 `Elevation` 算的三档 | ⚠️ ely 的 `elevation()` 是派生值，不可注入 |
| 密度 / 减少动效 | ❌ gpui-kit 无对应 | ❌ ely 无对应 |

**一句话**：桥接能保证"换主题时两家族一起变色、明暗一致、品牌色一致"，但**不会**让两套控件的像素尺寸、状态色阶、图表色完全对齐。这是两套设计系统各自的内部派生逻辑决定的，不是桥接能补的。

---

## 8. 本仓库现状

- `app/src/main.rs:368-370`：`gpui_kit::init(cx)` → `ely_core::init(cx)` → `ely_core::theme::Theme::set_mode(Light, cx)`。注释写明 "Match gpui_kit's hardcoded light mode until a theme setting exists"。
  - 实际上 ely 的 `Theme::init` 默认就是 `Mode::Light`（`ely-core/src/theme/mod.rs:94`），而 `gpui_component::init` 也固定 `Theme::change(ThemeMode::Light)`（`gpui-component/src/theme/mod.rs:36-42`）——这一行是冗余的，但表达了"两库同步"的意图。
- `executor/src/main.rs:538-545`：ely `set_mode(Dark)` + `gpui_kit::component::theme::Theme::change(ThemeMode::Dark, None, cx)`。**这是仓库里唯一的"双库主题同步"实现**，只同步模式，不同步颜色。
- 没有主题设置键：`crates/settings/src/` 内无 `theme` 相关 key（已 grep 确认），所以现在也没有"导入主题/切主题"的入口。
- `crates/workspace/src/app_host.rs:392-396`：ely 根 `FocusScope`，注释称 elygpui.com 的 "with GPUI Kit" recipe——**该 recipe 涵盖的是资产源 / FocusScope / 对话框共存，不涵盖主题**（与上游 `compat/kit` 一致）。
- `crates/workspace_core/src/pane_group.rs:18`、`:38-40`：`cx.theme().colors()` 的读取被换成硬编码常量，注释写明 "the theme bridge (UI rendering interface) replaces them with live theme colors"——这里说的 "theme bridge" 是**本仓库自己的 UI 渲染接缝**（把主题值从 workspace 层透给 workspace_core），和 ely 无关，别混淆。
- 现行规范只要求"明暗同步"：`docs/ui/mandate.md:77`（ely 条款）、`:95`（D11）。没有要求颜色同步，也没有禁止。

> **2026-11-04 落地（取代本节第 1、2 条的现状描述）**：按本文方案 A 建成 `crates/appearance`——设置键 `appearance.mode` / `appearance.light` / `appearance.dark`，嵌入上游 21 套主题 JSON，`sync_ely` 做单向调色板投影，`observe_window` 在"跟随系统"下响应外观变化；`app` 与 `executor` 均以 `settings::init` → `appearance::init` 取代原先的硬编码明暗。`docs/ui/mandate.md` 已补"主题桥"条款（单向投影、禁止反向回写）。

---

## 9. 建议

1. **不要在现在动它。** 应用还没有主题设置，"两库都硬编码 Light/Dark"是可接受的现状；此刻引入桥接只会多一层没人消费的代码。
2. **等主题设置落地时，按方案 A 做，且只做一次性的 `sync_ely_from_kit`**（§4.3），挂在 `AppHost` 构造和主题变更事件之后。工作量约 100–150 行（映射 + 单测），不需要改 `ely-core` / `gpui-kit`，也不需要 fork。
3. **把 `gpui-kit` 当唯一真源**，不要双向桥。理由：壳、表格、设置面板、标题栏都在 gpui-kit 上，ely 只是按面取用的第二家族；反向桥的字段损失更大（§5.4）。
4. **如果只是想让"两库明暗一致"更可靠**，可以不建桥，只加一个 `fn apply_mode(mode, cx)` 同时调 `Theme::change` 和 `ely::set_mode`，把所有散落的调用点收敛进去——这是当前规范的最小正确实现，成本几行。
5. **`mandate.md` 的 ely 条款可以补一句**："允许以 gpui-kit 为真源向 ely 单向投影调色板（`Theme::set_palette`），禁止反向或以双全局互相回写"——把这次调研的结论固化，免得以后每次重新判断。

---

## 10. 引用

### ely-core 0.2.0（`~/.cargo/registry/src/rsproxy.cn-e3de039b2554c837/ely-core-0.2.0/`）

| 主题 | 位置 |
|---|---|
| `Mode` / `From<WindowAppearance>` | `src/theme/mod.rs:29-49` |
| `Theme` 结构（pub/私有字段） | `src/theme/mod.rs:52-74` |
| `impl Global` / `ActiveTheme` | `src/theme/mod.rs:77-89` |
| `Theme::init`（默认 Light） | `src/theme/mod.rs:92-104` |
| `set_mode` / `set_mode_now` | `src/theme/mod.rs:131` / `:138` |
| `set_palette` | `src/theme/mod.rs:162` |
| `palette()` / `target()` | `src/theme/mod.rs:176` / `:186` |
| `update` | `src/theme/mod.rs:181` |
| `fade_to_target` | `src/theme/mod.rs:203` |
| `Palette`（`mixable!`） | `src/theme/palette.rs:113` |
| `Palette::light` / `dark` | `src/theme/palette.rs:231` / `:303` |
| `Mix for Hsla` | `src/theme/palette.rs:8-30` |
| 非颜色 token（Density/Radius/字体刻度） | `src/theme/tokens.rs` |
| 组件读色样例 | `src/buttons/button.rs:51-86`、`src/forms/input.rs:108-142` |
| `init` → `setup` → `Theme::init` | `src/lib.rs:50-91` |

### gpui-kit / gpui-component 0.8.1（`~/.cargo/registry/src/rsproxy.cn-e3de039b2554c837/gpui-component-0.8.1/`）

| 主题 | 位置 |
|---|---|
| 模块 `init`（`Theme::change(Light)`） | `src/theme/mod.rs:36-42` |
| `ActiveTheme for App` | `src/theme/mod.rs:44-53` |
| `Theme` 结构 | `src/theme/mod.rs:146-212` |
| `Deref` → `ThemeColor` | `src/theme/mod.rs:220-232` |
| `global` / `global_mut` | `src/theme/mod.rs:239` / `:251` |
| `update`（reconcile + sync_base + refresh） | `src/theme/mod.rs:288-336` |
| `sync_system_appearance` | `src/theme/mod.rs:354` |
| `change` | `src/theme/mod.rs:389-399` |
| `base_theme` / `sync_base` / `semantic_tokens` | `src/theme/mod.rs:403` / `:473` / `:505` |
| `apply_semantic_tokens` / `apply_semantic_config` / `_str` | `src/theme/mod.rs:609` / `:661` / `:668` |
| `ThemeMode` / `From<WindowAppearance>` | `src/theme/mod.rs:792-835` |
| `ThemeColor`（139 字段） | `src/theme/theme_color.rs:57-343` |
| `ThemeColor::light` / `dark` | `src/theme/theme_color.rs:549` / `:554` |
| `ThemeConfig` / `ThemeConfigColors` | `src/theme/schema.rs:38` / `:253` |
| `ThemeColor::apply_config` | `src/theme/schema.rs:682` |
| `Theme::apply_config`（公开） | `src/theme/schema.rs:1064` |
| `SemanticThemeConfig` / `SemanticColorConfig` | `src/theme/schema.rs:86` / `:104` |
| `ThemeRegistry` / `load_themes_from_str` / `watch_dir` | `src/theme/registry.rs:76` / `:151` / `:98` |
| `HighlightTheme`（语法色，独立类型） | `src/highlighter/registry.rs:468` |
| `overlay` 用作 Dialog 遮罩 | `src/dialog/dialog.rs:340` |
| gpui-kit 门面 / `init` | `gpui-kit-0.8.1/src/lib.rs:170`、`:207` |
| `gpui_base::Theme`（第二份 Global） | `gpui-base-0.8.1/src/theme.rs:16-38` |
| `f32::from(Pixels)` | `gpui-pre-0.3.10/src/geometry.rs:2921` |

### 上游 ely 仓库

| 主题 | 位置 |
|---|---|
| `compat/kit` 目录（无 theme 模块） | `https://github.com/ELY-Open-Source/Ely-GPUI-Components/tree/main/compat/kit` @ `89bff049` |
| `compat/kit/src/lib.rs`（四个 `#[cfg(test)]` 模块） | 同上 |
| `compat/kit/AGENTS.md`（"Ely beside GPUI Kit"，仅 Commands） | 同上 |

### 本仓库

| 主题 | 位置 |
|---|---|
| app 双 init + ely 模式 | `app/src/main.rs:368-370` |
| executor 双 init + 双模式同步 | `executor/src/main.rs:538-545` |
| ely 根 FocusScope | `crates/workspace/src/app_host.rs:392-396` |
| 共存测试（自称 compat/kit 对照） | `crates/workspace/tests/ely_coexistence.rs:1-4` |
| workspace_core 的"theme bridge"待办（另一码事） | `crates/workspace_core/src/pane_group.rs:18`、`:38-40` |
| ely 条款 / D11（只要求明暗同步） | `docs/ui/mandate.md:77`、`:95` |
| 组件来源条款（ely 为第二家族） | `AGENTS.md` "Component sourcing" |
