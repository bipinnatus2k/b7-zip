# Settings declaration & storage internals

Deeper detail for `zed-settings-system`. Everything here is in
`crates/settings`, `crates/settings_content`, and `crates/settings_macros`
unless noted. Verified 2026-09-29.

## 1. Content types — the JSON shadow

Every JSON key maps to an `Option<T>` field on a content type in
`crates/settings_content/src/` (one module per section: `editor.rs`,
`project.rs`, `language.rs`, `theme.rs`, `workspace.rs`, ...). The top-level
`SettingsContent` struct (`settings_content.rs`) glues sections together:

- `#[serde(flatten)]` sections (`project`, `theme`, `editor`, ...) absorb
  top-level JSON keys directly.
- Named keys (`agent`, `tabs`, `git_panel`, ...) nest under their key.
- Some sections are boxed (`Box<ThemeSettingsContent>`).

Standard derives on content types:

| Derive | Why |
|---|---|
| `MergeFrom` | deep merge during `recompute_values` |
| `Serialize` | settings UI writes values back into files; override views |
| `JsonSchema` | runtime JSON schema for completion; doc comments become descriptions |
| `Clone, Debug, PartialEq, Default` | store bookkeeping |

Enum conventions: `#[serde(rename_all = "snake_case")]`; add
`strum::VariantArray` + `strum::VariantNames` when the UI enumerates all
values; `#[default]` on the variant matching default.json.

Special scalar: `PixelSetting` (`settings_content.rs`) —
`#[serde(transparent)]` wrapper over `f32` with two-decimal serialization so
font sizes round-trip cleanly. Use it for any pixel size.

`settings_overrides!` macro (same file) generates structs whose fields are
`Option<Box<SettingsContent>>` plus `get_by_key` — used to represent
per-file/override snapshots for the settings UI.

### with_fallible_options

`#[with_fallible_options]` (proc attribute, `settings_macros.rs`) appends to
every `Option<T>` field:

```rust
#[serde(default, skip_serializing_if = "Option::is_none",
        deserialize_with = "crate::fallible_options::deserialize")]
```

`fallible_options::deserialize` (`crates/settings_content/src/fallible_options.rs`)
catches a field-level type error, records it into a thread-local `ERRORS` list,
and substitutes `T::default()` (`None`) instead of failing the whole file.
Result: one bad value → per-field error toast, all other settings still apply.
Errors surface as `ParseStatus::Failed { error }`.

`#[serde(flatten)]` sections can't use per-field serde attributes, so those
content types hand-write `Deserialize` via the `flattened_deserialize!` macro:
grab the object as a `Map`, `take_option_field` each field fallibly, feed the
remaining keys to the subsections.

Top-level parse: `parse_json_with_comments` (from `settings-json`; lenient —
allows comments and trailing commas) + `serde_path_to_error` for precise error
locations.

### MergeFrom semantics

`crates/settings_content/src/merge_from.rs`. Recursive, `other` wins:

- named-key objects / `HashMap` / `BTreeMap` / `IndexMap` / `serde_json::Value`
  objects: merge per key, recursively
- `Option<T>`: `None` ignored, `Some` merged recursively
- `Vec<T>`, scalars, `String`, `PathBuf`: whole-value overwrite
- escape hatches: `ExtendingVec` / `ExtendingSet` (append/union),
  `SaturatingBool` (OR) — wrap the field type when overwriting is wrong
- enums (via derive): whole-value replace
- `Box<T>`: transparent

## 2. Resolved types & the Settings trait

Resolved type pattern (example: `EditorSettings` in
`crates/editor/src/editor_settings.rs`):

```rust
#[derive(Clone, RegisterSetting)]
pub struct EditorSettings {
    pub cursor_blink: bool,                 // non-Option
    pub cursor_shape: Option<CursorShape>,  // Option only if "unset" is meaningful
    pub toolbar: Toolbar,                   // nested structs also materialized
    ...
}

impl Settings for EditorSettings {
    fn from_settings(content: &settings::SettingsContent) -> Self {
        let editor = content.editor.clone();
        Self {
            cursor_blink: editor.cursor_blink.unwrap(),   // guaranteed by default.json
            cursor_shape: editor.cursor_shape.map(Into::into),
            scrollbar: Scrollbar {
                git_diff: scrollbar.git_diff.unwrap()
                    && content.git.as_ref().unwrap().enabled.unwrap().is_git_diff_enabled(),
                ...
```

`impl Settings` (`crates/settings/src/settings_store.rs`, trait `Settings`):

- `from_settings(&SettingsContent) -> Self` — the only required method.
  Unwraps are intentional; the trait doc says a missing default should panic.
  This is also the place for unit conversion (`IntoGpui` for `Pixels`/fonts)
  and cross-section derivation.
- `get(Option<SettingsLocation>, cx) -> &Self` / `get_global(cx)` /
  `try_get` / `try_read_global` (async-safe) / `override_global` (tests,
  transient overrides) — all defaulted, backed by the global `SettingsStore`.
- `const PRESERVED_KEYS` — keys always written back to files even when equal
  to default; only `LanguageModelSettings` (`version`) uses it today.
- `trait SettingsKey` (per-type custom JSON key) is defined but has no
  implementors yet.

`SettingsLocation<'a> { worktree_id: WorktreeId, path: &'a RelPath }` — the
key for directory-scoped reads. `From<&ProjectPath>` exists in `crates/project`.

## 3. Registration via inventory

`derive(RegisterSetting)` expands to (no runtime cost at the definition site):

```rust
settings::private::inventory::submit! {
    RegisteredSetting {
        settings_value: || Box::new(SettingValue::<T> { global_value: None, local_values: Vec::new() }),
        from_settings: |content| Box::new(<T as Settings>::from_settings(content)),
        id: || std::any::TypeId::of::<T>(),
    }
}
```

Startup: `SettingsStore::new(cx, &default_settings())` (called from
`settings::init` in `crates/zed/src/main.rs`) → `load_settings_types()`
iterates `inventory::iter::<RegisteredSetting>()` and for each type inserts an
empty `SettingValue` into the map and computes the initial global value from
the merged (default) content. Duplicate TypeIds are skipped (idempotent).

Manual `T::register(cx)` / `store.register_setting::<T>()` exist for tests and
lazy registration.

## 4. Storage layout

```rust
pub struct SettingsStore {  // impl gpui::Global
    // resolved, cached values — the read path
    setting_values: TypeIdHashMap<Box<dyn AnySettingValue>>,

    // raw layers — kept for re-merge and for the UI's "which file overrides what"
    default_settings: Rc<SettingsContent>,
    user_settings: Option<UserSettingsContent>,   // + release-channel/OS/profile splits
    global_settings: Option<Box<SettingsContent>>,
    extension_settings: Option<Box<SettingsContent>>,
    server_settings: Option<Box<SettingsContent>>,
    local_settings: BTreeMap<(WorktreeId, Arc<RelPath>), SettingsContent>,
    merged_settings: Rc<SettingsContent>,

    file_errors: BTreeMap<SettingsFile, SettingsParseResult>,
    editorconfig_store: Entity<EditorconfigStore>,
    // watcher task, serialized write queue (setting_file_updates channel), ...
}
```

The unit of storage is **a whole resolved struct per type per location**, not
individual fields:

```rust
pub struct SettingValue<T> {
    pub global_value: Option<T>,                          // one EditorSettings
    pub local_values: Vec<(WorktreeId, Arc<RelPath>, T)>, // one per .zed/ directory
}
```

`local_values` is kept sorted by `(root_id, path)` — `set_local_value` inserts
via `binary_search_by_key`, `clear_local_values(root_id)` removes a worktree's
entries when it closes. Type erasure via `AnySettingValue` (from_settings /
value_for_path / set_global_value / set_local_value / clear_local_values,
internally downcasting).

## 5. recompute_values — the merge engine

Signature: `recompute_values(&mut self, changed_local_path: Option<(WorktreeId, &RelPath)>, cx)`.

**Global path** (`None`):

1. clone `default_settings`
2. `merge_from_option` extension → global → user (content, then
   `for_release_channel()`, then `for_os()`; all three skipped entirely when an
   active profile has `ProfileBase != User`) → profile settings → server
3. special case: `project.disable_ai` is OR-merged (`SaturatingBool`) from
   *all* `local_settings` into the global value so a single project can
   force-disable AI for UI elements without file context
4. store as `Rc<SettingsContent>` (`merged_settings`, also shared with the
   settings UI / schema generation)
5. for every registered type: `T::from_settings(&merged)` → `set_global_value`

**Local path** — per-directory stacking:

- iterate `local_settings` (BTreeMap, ascending `(worktree_id, directory)`)
- maintain a stack of merged contents: pop while the current directory is not a
  descendant of the stack top; then new merged = clone(stack top | global
  merged) `merge_from` this directory's content; push
- for every registered type: `from_settings(&stack top)` → `set_local_value(root_id, dir, value)`
- incremental: directories not under `changed_local_path` are skipped
- worktree removal → `clear_local_settings` → types drop their local entries

Because directories are processed in sorted order with a prefix stack, nested
`.zed/settings.json` files inherit from ancestors and deeper files win.

## 6. Read path

```rust
// T::get(path, cx) ultimately lands in:
fn value_for_path(&self, path: Option<SettingsLocation>) -> &dyn Any {
    if let Some(SettingsLocation { worktree_id, path }) = path {
        for (root_id, dir, value) in self.local_values.iter().rev() {
            if worktree_id == *root_id && path.starts_with(dir) {
                return value;        // deepest enclosing directory wins
            }
        }
    }
    self.global_value.as_ref().expect("no default value for setting ...")
}
```

`local_values` sorted ascending means the *last* matching entry (reverse
iteration's first hit) is the longest matching prefix. `get_global` is
`get(None)`. Reads never parse JSON — everything is precomputed.

Introspection used by the settings UI: `get_all_files`, `get_content_for_file`,
`get_overrides_for_field`, `get_value_from_file` / `get_value_up_to_file`
(walk project files reversed → Server → User → Default to attribute a value to
a source file).

## 7. Change propagation

`SettingsStore` emits no events of its own. Every mutation goes through
`update_global` / `global_mut`, which triggers gpui's global-observer effect.
Consumers:

```rust
cx.observe_global::<SettingsStore>(cx.notify-ish handler)          // any context
cx.observe_global_in::<SettingsStore>(window, Self::settings_changed)  // window-bound
```

Typical stateful consumers snapshot fields (`Editor::settings_changed` copies
cursor shape, scroll margins, diagnostics severity...; `Buffer` refreshes
`resolved_settings` and emits `BufferEvent::SettingsChanged`).
`watch_settings_files` also calls `cx.refresh_windows()` after each file reload.

## 8. Write path (settings → files)

`SettingsStore::update_settings_file` (used by settings UI, font-size
adjustments, keybinding recorder):

1. load current file text (falls back to bundled `initial_user_settings.json`)
2. compute a text patch via `settings_json::update_value_in_json_text` —
   **preserves comments, formatting, and unknown keys**
3. `fs.atomic_write`
4. re-parse and feed through `set_user_settings` → `recompute_values`

Parse+migration pipeline produces `SettingsParseResult` / `MigrationStatus`;
failures land in `file_errors` and surface as toasts / a migration notification.
