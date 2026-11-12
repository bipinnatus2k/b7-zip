---
name: zed-settings-system
description: Complete map of how Zed's settings system works — declaration (content types vs resolved types), inventory registration, layered JSON merging, scoping (global / worktree-directory / per-language / per-buffer), storage inside SettingsStore, file watching, comment-preserving write-back, settings UI, and JSON schema. Use whenever the user adds, changes, or removes a setting, debugs "why doesn't my setting apply", works with crates/settings, crates/settings_content, any *settings.rs file, default.json, .zed/settings.json, per-language overrides, LSP settings, or the settings UI — even if they just say 加个设置, 设置项, settings, or ask where a setting is read.
---

# Zed settings system

One mental model covers everything: **subsystems declare an all-`Option` "content"
type that mirrors JSON; a global `SettingsStore` deep-merges several JSON layers;
each registered setting type is then materialized into a non-`Option` "resolved"
value that consumers read synchronously; changes propagate through gpui global
observation.**

```
default.json ─┐
extensions    ├─→ recompute_values ─→ merged SettingsContent ─→ T::from_settings ─→ SettingValue<T>
global (managed)│   (deep merge)                                  (unwrap Options)    ├─ global_value: T
user settings ─┤                                                                     └─ local_values: [(worktree, dir, T)]
server        ─┤
.zed/settings.json (per directory) ──→ stacked per-directory merge ──────────────┘
```

Precedence, low → high:

1. `assets/settings/default.json` (release-channel / OS blocks folded at parse)
2. extension contributions (language-level settings only)
3. `global_settings_file()` — **enterprise/managed** settings, *not* user-global
4. user `settings.json` → its `release_channel` block → its OS block
5. active settings profile (`ProfileBase::User` skips layer 4's user content)
6. server settings (remote/SSH admin)
7. `.zed/settings.json` — merged per directory; **deeper directory wins**;
   never merged into the global blob (one exception: `project.disable_ai` is
   OR-merged globally via `SaturatingBool`)

Per-buffer on top of all of that: `.editorconfig` properties and Vim/Emacs
modelines are merged into language settings per buffer — they do **not** pass
through `SettingsStore`.

## File map

| Path | Role |
|---|---|
| `crates/settings/src/settings_store.rs` | `Settings` trait, `SettingsStore`, merge + lookup, write-back |
| `crates/settings/src/settings_file.rs` | `watch_config_file`/`watch_config_dir`, text-preserving edit helpers |
| `crates/settings/src/settings_json/` crate (`settings-json`) | lenient parse, `update_value_in_json_text` (comment/format-preserving patch) |
| `crates/settings_content/src/` | all JSON-facing content types, `MergeFrom`, fallible deserialization |
| `crates/settings_macros/src/settings_macros.rs` | `derive(MergeFrom)`, `derive(RegisterSetting)`, `#[with_fallible_options]` |
| `crates/settings/assets/settings/default.json` | defaults for every key (mandatory) |
| `crates/language/src/language_settings.rs` | `AllLanguageSettings` — per-language resolution, modeline/editorconfig merge |
| `crates/project/src/project_settings.rs` | `ProjectSettings`, `SettingsObserver` (watches worktrees for `.zed/*.json`) |
| `crates/theme-settings/src/` | `ThemeSettings` + runtime font-size globals |
| `crates/settings_ui/src/` | settings window: hand-built pages (`page_data.rs`) + raw JSON buffers |
| `crates/json_schema_store/src/` | serves `zed://schemas/...` schema for completion |

Each subsystem's settings live in a `*_settings.rs` in its own crate — see
[references/subsystems.md](references/subsystems.md) for the full table.

## The two-layer type split

**Content types** (`crates/settings_content`): every field is `Option<T>`;
`#[with_fallible_options]` is applied at the section level. Doc comments on
fields become JSON-schema descriptions — write them.

**Resolved types** (in the consuming crate): plain fields (non-`Option` unless
"unset" is meaningful), `#[derive(Clone, RegisterSetting)]`, plus a hand-written
`impl Settings`. `from_settings` unwraps every `Option` — safe *by contract*
because `default.json` must supply a default for every key; a missing default
panics at startup on purpose (it forces the default to exist and be documented).

Registration is zero-touch: `derive(RegisterSetting)` submits to `inventory`;
`SettingsStore` collects all of them at startup. No central list to update.

Read a field with `T::get_global(cx)` (global only) or
`T::get(Some(SettingsLocation { worktree_id, path }), cx)` (picks the deepest
enclosing `.zed/settings.json` directory, else falls back to global). Read is a
TypeId map lookup + downcast — cheap enough to do inside `render`.

Storage and merge internals: see
[references/architecture.md](references/architecture.md).

## Recipe: add a new setting

### A. Global-only setting under an existing JSON section

1. **Content field** — add to the section's content type in
   `crates/settings_content/src/<section>.rs` (e.g. `editor.rs`,
   `project.rs`). `pub my_setting: Option<T>` with a doc comment
   (`/// ... Default: x` conventions). New enums: `#[serde(rename_all =
   "snake_case")]` and derive `strum::VariantArray, strum::VariantNames` if the
   settings UI needs to enumerate values.
2. **Default** — add the key to `crates/settings/assets/settings/default.json`
   at the matching JSON path. Required; startup panics otherwise.
3. **Resolved field** — add to the resolved struct (e.g. `EditorSettings` in
   `crates/editor/src/editor_settings.rs`) and map it in `impl Settings ::
   from_settings` (`.unwrap()`, `.map(Into::into)`, cross-section derivation are
   all fine there).
4. **Consume** — `MySettings::get_global(cx)` at use sites.
5. **React** — stateful components (e.g. `Editor`) snapshot values in their
   `observe_global::<SettingsStore>` handler (`Editor::settings_changed`);
   stateless components just read during render.
6. **Settings UI** — pages are hand-built; add a `SettingItem` for the field in
   `crates/settings_ui/src/page_data.rs` (check `init_renderers` for a control
   matching the value type first). Without this the setting exists but is
   invisible in the UI.
7. **Tests** — follow the settings tests in `crates/settings/src/settings_store.rs`
   (`test_settings` helper) or the subsystem's own settings tests.
8. `./script/clippy` (never raw `cargo clippy`).

JSON schema and editor completion come for free from the `JsonSchema` derive on
content types.

### B. Per-language setting

1. Content: `LanguageSettingsContent` in `crates/settings_content/src/language.rs`
   (top-level keys in default.json act as defaults for all languages;
   `"languages": { "Rust": {...} }` overrides per language).
2. Resolved: add the field to `LanguageSettings` in
   `crates/language/src/language_settings.rs` and thread it through
   `load_from_content`.
3. Consume: `all_language_settings(file, cx)` or
   `LanguageSettings::for_buffer(_at)`; buffers cache the resolved
   `Arc<LanguageSettings>` and refresh it on `observe_global`.

### C. Setting that project-local files can override

Scoping is opt-in *per consumer*, not per setting. If the read site passes
`Some(SettingsLocation)` the value becomes directory-scoped (see
`TerminalSettings` for the hybrid pattern: visual fields global, `shell`/`env`
from the `project` section). If the read site uses `get_global`, an entry in
`.zed/settings.json` does nothing — decide which behavior you want.

### D. New top-level JSON section

Create a content type + add a field to `SettingsContent`
(`crates/settings_content/src/settings_content.rs`; `#[serde(flatten)]` for
top-level absorption, named key otherwise), then a resolved type with
`derive(RegisterSetting)` in the owning crate, defaults in default.json.
Registration is automatic via inventory.

## Recipe: debug "my setting doesn't apply"

Check in this order:

1. **Unknown key** — a typo'd key is *silently ignored* (lenient parse, no
   error). Verify the key exists on the content type and in default.json.
2. **Wrong type in user JSON** — with_fallible_options demotes the bad field to
   `None` (→ default) and shows a per-field toast; the rest of the file still
   applies. Look for the toast / `ParseStatus::Failed` errors.
3. **Which layer wins** — managed global settings override user settings;
   server settings override those; a profile with `ProfileBase != User`
   skips the user file entirely; release-channel/OS blocks only override
   within the user file. Check the ladder above.
4. **Scoping mismatch** — `.zed/settings.json` only affects settings whose read
   sites use `SettingsLocation`. Global-read settings ignore project files
   entirely (exception: `project.disable_ai`).
5. **Language map key** — per-language keys must match the language name;
   modeline and `.editorconfig` override the merged language settings per buffer.
6. **Extension override** — extensions can override language-level defaults.
7. **Stale snapshot** — does the consumer cache values (Editor, Buffer)? It
   should refresh via `observe_global::<SettingsStore>`; check its
   `settings_changed` handles the new field.

## Pitfalls

- There is **no `derive(Settings)`** — use `#[derive(Clone, RegisterSetting)]`
  plus a hand-written `impl Settings`.
- Every content key **must** have a default in `default.json` (startup panic
  otherwise, and the key must be documented anyway).
- Merge semantics: `None` ignored / `Some` overwrites; **`Vec` and scalars
  overwrite wholesale**. Use `ExtendingVec` / `ExtendingSet` (union) or
  `SaturatingBool` (OR) when you need additive semantics.
- `global_settings` = enterprise-managed file, **higher** precedence than user
  settings. Don't confuse it with "user's global config".
- `.editorconfig` / modeline never enter `SettingsStore`; they merge per buffer
  inside `LanguageSettings` resolution.
- Sizes use `PixelSetting` (two-decimal serialization); don't use raw `f32`.
- `PRESERVED_KEYS` exists only for tags like `LanguageModelSettings`'s `version`
  that must always round-trip to disk.
- Settings UI pages are hand-written (`page_data.rs`); JSON schema is generated.
  Adding a setting ≠ it appearing in the UI.
- Untrusted worktrees: their `.zed/settings.json` is parked in
  `pending_local_settings` until the worktree is trusted.
- Keymaps are *not* settings: `KeymapFile` is a separate serde document; only
  `BaseKeymap` (selecting a bundled keymap) is a registered setting.

## Deep dive

- Declaration/storage internals, macro expansions, merge algorithm:
  [references/architecture.md](references/architecture.md)
- Per-subsystem settings types, scopes, and unusual patterns:
  [references/subsystems.md](references/subsystems.md)
- Startup, file watching, write-back, settings UI, schema, LSP propagation:
  [references/pipeline.md](references/pipeline.md)

File paths and symbol names verified against the repo on 2026-09-29; prefer
symbol search over remembered line numbers.
