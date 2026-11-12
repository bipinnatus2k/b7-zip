# Settings pipeline: loading, watching, UI, schema, propagation

Verified 2026-09-29. Paths relative to repo root.

## Startup order (`crates/zed/src/main.rs`)

1. `settings::init(cx)` — `SettingsStore::new(cx, &default_settings())`;
   `default_settings()` reads the embedded `settings/default.json`
   (`util::fs_embed!` on `SettingsAssets` in `crates/settings/src/settings.rs`;
   dev builds read the checkout instead). `parse_default_settings` folds
   `dev/nightly/preview/stable` release-channel blocks and OS blocks into the
   base content. Store is set as a gpui global.
2. `zed::watch_settings_files(fs, cx)` — starts the user/global file watchers.
3. Later: `theme_settings::init`, `json_schema_store::init`.

Asset files in `crates/settings/assets/settings/`: `default.json`,
`default_semantic_token_rules.json`, plus `initial_user_settings.json`,
`initial_server_settings.json`, `initial_local_settings.json`,
`initial_tasks.json`, `initial_debug_tasks.json` (used as seeds when the real
files don't exist yet).

## File locations (`crates/paths/src/paths.rs`)

- user settings: `paths::settings_file()` = config dir / `settings.json`
- managed: `paths::global_settings_file()`
- project-local: `paths::local_settings_file_relative_path()` = `.zed/settings.json`
- VS Code import sources: `paths.rs` (`import_vscode_settings` in settings_store)

## Watching

**User + global files**: `SettingsStore::watch_settings_files` →
`watch_config_file` (`crates/settings/src/settings_file.rs`; `fs.watch` with
100 ms debounce, first contents awaited synchronously) → `set_user_settings` /
`set_global_settings` → `recompute_values` → `cx.refresh_windows()`. Parse
results flow into a `settings_changed(SettingsFile, SettingsParseResult)`
callback (`crates/zed/src/zed.rs`) for error toasts and migration notices.

**Project-local files**: the `SettingsObserver` entity
(`crates/project/src/project_settings.rs`) subscribes to worktree
`Event::UpdatedEntries`, matches `.zed/settings.json` / `.zed/tasks.json` /
`.vscode/tasks.json`, and (for trusted worktrees only — untrusted content is
parked in `pending_local_settings` until `TrustedWorktreesEvent::Trusted`)
calls `SettingsStore::set_local_settings(worktree_id, LocalSettingsPath,
LocalSettingsKind, content)`. `LocalSettingsKind` = Settings / Tasks /
Editorconfig / Debug. `.editorconfig` is consumed by `EditorconfigStore`
(owned by the settings store); tasks/debug files by their own subsystems.
Worktree removal → `clear_local_settings`.

**Remote/SSH projects**: the server pushes settings over proto
(`UpdateWorktreeSettings`, `UpdateUserSettings`; handlers in
`project_settings.rs`). The remote server (`crates/remote_server/src/server.rs`)
is also the sender of server/managed settings (`set_server_settings`).

**Extensions**: no generic settings contribution in the extension manifest.
`crates/languages/src/lib.rs` subscribes to the language registry and pushes
`ExtensionsSettingsContent { all_languages }` (extension-supplied language
defaults, e.g. from `languages/*/config.toml`) via `set_extension_settings`.

## Write-back

All UI-driven edits funnel into `SettingsStore::update_settings_file` →
`update_settings_file_inner`:

1. load raw text (bundled `initial_user_settings.json` fallback),
2. compute the new text with `settings_json::update_value_in_json_text` —
   surgical JSON-text edit that preserves comments, formatting, and unknown keys,
3. `fs.atomic_write`,
4. re-parse; results go through `set_user_settings`.

Updates are serialized through a task + channel (`setting_file_updates`) to
avoid racing concurrent edits. VS Code settings import merges into the same
pipeline.

## Settings UI (`crates/settings_ui`)

- `SettingsWindow` holds declaratively hand-built pages from
  `src/page_data.rs` (very large; macros `concat_sections!` etc.): pages →
  `SettingsPageItem` variants (SectionHeader / SettingItem / SubPageLink /
  DynamicItem / ActionLink). **Not generated from a schema** — a new setting is
  invisible in the UI until someone adds a `SettingItem`.
- Field renderers: `init_renderers` fills a `SettingFieldRenderer` global
  keyed by field type; controls implement `EditableSettingControl`
  (`read` / `apply` / `write`, `crates/settings/src/editable_setting_control.rs`);
  `write` ends up in the write-back path above.
- The window also embeds raw JSON buffers for the user file and each open
  project's `.zed/settings.json` (`SettingsUiFile`), switchable in the UI;
  search can deep-link into the JSON editor via JSON-path filter.
- "Which file overrides this value" tags come from
  `SettingsStore::get_overrides_for_field` / `get_value_from_file` walking
  `get_all_files()` (project files reversed → Server → User → Default).

## JSON schema

- Runtime: `SettingsStore::json_schema` / `project_json_schema` build schemars
  schemas from the content types, parameterized by `SettingsJsonSchemaParams`
  (available languages, fonts, themes, icon themes, LSP adapters, action names,
  deprecations).
- Served by `crates/json_schema_store` under `zed://schemas/...` URIs
  (`settings`, `settings/lsp/<adapter>` from each adapter's `settings_schema`,
  `project`, plus debug/tasks and static tsconfig/package schemas); registered
  as the JSON language server's schema provider, so editing `settings.json`
  gets completion + validation. Extension/DAP changes invalidate the cache via
  `notify_schema_changed`.
- Offline generation: `crates/schema_generator` (`schema_for!` for theme family,
  icon theme family, `ProjectSettingsContent`); the website schema is docs-only.

## Propagation to consumers

- **LSP**: at server start `workspace_configuration_for_adapter` /
  `initialization_options_for_adapter` (`crates/project/src/lsp_store.rs`) merge
  `ProjectSettings.lsp` at the worktree's `SettingsLocation`; sent at initialize
  and re-sent as `workspace/didChangeConfiguration` whenever settings change.
  Server-side `workspace/configuration` requests are answered from the same
  data. `global_lsp_settings.request_timeout` gates server requests.
- **Themes**: `theme_settings::init` installs a `ThemeSettingsProvider`
  implementation and observes the settings store.
- **Everything else**: `cx.observe_global::<SettingsStore>` (+ re-render), and
  stateful snapshots in `Editor` / `Buffer` (see architecture.md §7).

## What is *not* in this system

- **Workspace/session persistence** — window layout, dock sizes, serialized
  workspaces, breakpoints, trusted worktrees live in SQLite (`WorkspaceDb`,
  `crates/workspace/src/persistence.rs`), completely separate from JSON
  settings.
- **Keymaps** — `KeymapFile` serde documents loaded from keymap assets + user
  keymap files; `BaseKeymap` setting only selects the starting asset.
- **Tasks / debug configs** — `.zed/tasks.json`, `.zed/debug.json` are watched
  alongside settings (same `SettingsObserver`, distinct `LocalSettingsKind`) but
  consumed by the tasks and debugger subsystems.
