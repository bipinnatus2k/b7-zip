# Per-subsystem settings types

Where each subsystem declares its settings, what scope it uses, and how it's
read. All types follow the standard pattern (`#[derive(Clone, RegisterSetting)]`
+ `impl Settings`) unless noted. Verified 2026-09-29.

## The table

| Subsystem | Resolved type & file | Content source | Scope |
|---|---|---|---|
| Editor | `EditorSettings` — `crates/editor/src/editor_settings.rs` | `content.editor` (+ `content.git.file_diff`) | global |
| Language | `AllLanguageSettings` — `crates/language/src/language_settings.rs` | `content.project.all_languages` | per-language × per-location × per-buffer |
| Project / LSP / DAP | `ProjectSettings` — `crates/project/src/project_settings.rs` | `content.project` | global reads; **LSP adapter settings read per-worktree** via `SettingsLocation` in `lsp_store.rs` |
| AI disabled | `DisableAiSettings` — `crates/project/src/project.rs` | `content.project.disable_ai` | read per-file with `SettingsLocation`; OR-merged into global too |
| Theme / fonts | `ThemeSettings` — `crates/theme-settings/src/settings.rs` | `content.theme`, `content.markdown_preview` | global + runtime font-size globals |
| Terminal | `TerminalSettings` — `crates/terminal/src/terminal_settings.rs` | `content.terminal` + `content.project.terminal` | **hybrid** (see below) |
| Agent | `AgentSettings` — `crates/agent_settings/src/agent_settings.rs` | `content.agent` | global; composes with `DisableAiSettings` |
| Git panel | `GitPanelSettings` — `crates/git_ui/src/git_panel_settings.rs` | `content.git_panel` | global; scrollbar composes with `EditorSettings` |
| Worktree | `WorktreeSettings` — `crates/worktree/src/worktree_settings.rs` | `content.project.worktree` | global; post-processes globs into `PathMatcher`s |
| Workspace / tabs / bars | `WorkspaceSettings`, `TabBarSettings`, `StatusBarSettings` — `crates/workspace/src/workspace_settings.rs`; `ItemSettings`, `PreviewTabsSettings` — `crates/workspace/src/item.rs` | `content.workspace`, `content.tabs`, ... | global |
| Project panel | `ProjectPanelSettings` — `crates/project_panel/src/project_panel_settings.rs` | `content.project_panel` | global; `git_status` AND-ed with `git.enabled` |
| Outline panel | `OutlinePanelSettings` — `crates/outline_panel/src/outline_panel_settings.rs` | `content.outline_panel` | global |
| Title bar | `TitleBarSettings` — `crates/title_bar/src/title_bar_settings.rs` | `content.title_bar` | global |
| Vim | `VimSettings` — `crates/vim/src/vim.rs` | `content.vim` | global |
| REPL | `ReplSettings` — `crates/repl/src/repl_settings.rs`; `JupyterSettings` — `crates/repl/src/jupyter_settings.rs` | `content.repl`; `content.editor.jupyter` | global |
| Debugger | `DebuggerSettings` — `crates/dap/src/debugger_settings.rs` | `content.debugger` | global |
| Collab panel / call | `CollaborationPanelSettings` — `crates/collab_ui`; `CallSettings` — `crates/call` | their content sections | global |
| Extensions host | `ExtensionSettings` — `crates/extension_host/src/extension_settings.rs` | `content.auto_install_extensions` etc. | global |
| Others | `SearchSettings` (inside EditorSettings), `MarkdownPreviewSettings`, `ImageViewerSettings`, `FileFinderSettings`, `AudioSettings`, `ZlogSettings`, `FeatureFlagsSettings`, `RemoteSettings`, `LineIndicatorFormat` (go_to_line), `CursorHideModeSetting`/`ReduceMotionSetting` (`crates/zed/src/zed.rs`), `VimModeSetting`/`HelixModeSetting` (`crates/vim_mode_setting`), `BaseKeymap` (`crates/settings/src/base_keymap_setting.rs`), `LanguageModelSettings` (`crates/language_models`) | — | global |

## Patterns worth knowing

**Hybrid scope (`TerminalSettings`)** — one `impl Settings` mixes sources:
visual fields (`font_size`, `font_family`, `cursor_shape`, ...) come from the
global `content.terminal`; behavioral fields (`shell`, `working_directory`,
`env`, `detect_venv`) are merged from `content.project.terminal` so
`.zed/settings.json` can override them per directory. Copy this shape when a
setting should be project-overridable without making everything local.

**Dependency-cycle breaker (`JupyterSettings`)** — the `jupyter.enabled` flag
lives in `EditorSettings` (editor crate) while kernel config lives in repl's
`JupyterSettings` reading `content.editor.jupyter`, so `repl` needn't depend on
`editor`. Prefer an accessor helper (e.g. `EditorSettings::jupyter_enabled(cx)`)
over restructuring content.

**Cross-type composition** — `GitPanelScrollbarAccessor` composes
`GitPanelSettings.scrollbar.show` with a fallback to
`EditorSettings.scrollbar.show`; `ProjectPanelSettings.git_status` is AND-ed
with `content.git.enabled`. Derivation belongs in `from_settings` (resolved
type), not at read sites.

**Per-language resolution (`AllLanguageSettings`)** — the only registered type
that both merges per-language content and resolves per file:

- `AllLanguageSettingsContent` (`settings_content/src/language.rs`):
  `#[serde(flatten)] defaults` (top-level keys = defaults for every language) +
  `languages: LanguageToSettingsMap` (`"languages": { "Rust": {...} }`) +
  `edit_predictions` + `file_types`.
- `from_settings` materializes, once per settings change: defaults
  `Arc<LanguageSettings>`, plus one per language where the language's content
  is deep-merged over the defaults *before* conversion.
- Lookup: `all_language_settings(file, cx)` builds a `SettingsLocation` from
  the file; `AllLanguageSettings::language(location, name, cx)` then layers
  `.editorconfig` properties (`merge_with_editorconfig`) and
  `LanguageSettings::for_buffer(_snapshot)` layers modelines
  (`merge_with_modeline`). Editorconfig/modeline are per-buffer merges — they
  never enter `SettingsStore` and never show in the UI's override tags.
- `Buffer` caches `resolved_settings: Option<Arc<LanguageSettings>>`, refreshed
  by `observe_global::<SettingsStore>` (buffer.rs), emitting
  `BufferEvent::SettingsChanged`. `Editor` keeps
  `applicable_language_settings: HashMap<Option<LanguageName>, Arc<...>>`,
  refreshed and value-compared in its own `settings_changed`.

**Keymaps are not settings** — `KeymapFile` (`crates/settings/src/keymap_file.rs`)
is a plain serde document with its own load/validation path (`KeyBindingValidator`s
via inventory). Only `BaseKeymap` (which bundled keymap asset to start from) is a
registered setting. Default keymaps are per-OS assets.

**Theme fonts** — `ThemeSettings` holds `buffer_font`/`ui_font` (family, size,
weight, features, fallbacks via `IntoGpui`). Runtime font-size changes (Ctrl+/-)
mutate in-memory gpui globals (`BufferFontSize`, `UiFontSize`,
`AgentBufferFontSize`, ...) that shadow the settings values;
`theme_settings::init` resets them when the underlying settings change.
`theme` reads fonts through the `ThemeSettingsProvider` trait so it doesn't
depend on the settings crate.
