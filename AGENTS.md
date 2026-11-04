# AGENTS.md

Guidance for AI coding agents working in this repository.

## What this is

**Bit7zFM** — a 7-Zip/WinRAR-class archive manager for Windows, built on GPUI (the `gpui-pre` fork of zed's gpui, 0.3.7, plus `gpui-kit`) and the bit7z C++ library via a hand-written FFI bridge. Rust workspace, edition 2024, resolver 3. `README.md` has the full component table, but its UI-stack description is partly stale — see "Refactor in flight" below. Phase history and the pending feature backlog live in `docs/ROADMAP.md`.

## Build, check, test

Prerequisites: Rust stable MSVC target, Windows 10/11 SDK, and vcpkg with the bit7z port (`vcpkg install bit7z:x64-windows`) and `VCPKG_ROOT` set. `crates/ffi/build.rs` also walks up from the crate looking for a `vcpkg_installed/` dir.

```bash
cargo build --offline                       # bare commands build only `app` (default-members = ["app"])
cargo check --workspace --offline           # all crates
cargo test  --workspace --offline
cargo clippy --workspace --offline
powershell -ExecutionPolicy Bypass -File scripts/package.ps1   # assembles dist/Bit7zFM-*/
```

- `--offline` is the documented workflow (local registry cache).
- `crates/thirdparties/guise` and the `gpui-router` root dir are `exclude`d from the workspace; only `crates/thirdparties/gpui-router/crates/router` and `router-macros` are members.

## Layout

- **Binaries**: `app` (`bit7zfm` GUI), `executor` (`bit7z-executor` GUI job runner), `cli` (`bit7z`).
- **Archive core**: `crates/ffi` (C++ bridge, compiled with `cc`) → `crates/bit7z` (`ArchiveEngine`, Mutex-serialized) → `crates/archive_vfs` → `crates/vfs` (archive-agnostic `Tree`/`VfsNode`/`Overlay`/`Changeset`). `crates/fs`, `crates/fs_watcher`, `crates/temp`, `crates/session` (overlay sync, commit), `crates/task` (JSON job files + `TaskRunner`).
- **UI**: `crates/ui` (the design system: `components/`, `layout/`, `styles/`, `foundation/`, `data/`), `crates/workspace` (`MultiWorkspace`, `panels/` editor+sidebar, `tab_bar`), `crates/explorer` (package `bit7z-explorer`, the 7zFM-style file table), `crates/platform_title_bar` (Windows + Linux window controls), `crates/tray`, `crates/signals` (reactive-signals lib).
- **Shell integration**: `crates/windows_shell_extension` (COM DLL `shell.dll`), `crates/explorer-menu` (Windows 11 native context menus via MSIX + `IExplorerCommand`), `crates/resources`.
- **Infra**: `app_action`, `app_constants`, `appearance` (theme catalogue + gpui-kit → ely palette projection; one-way, see `docs/research/2026-11-04-ely-gpui-kit-theme-bridge.md`), `assets` (embedded via rust-embed), `paths`, `release_channel`, `crashes`, `etw_tracing`/`etw_tracing_ui`, `net`, `system_specs`, `checksum`, `format_detector`, `password`.
- **Vendored** (`crates/thirdparties/`): `zed/` (path, util, util_macros, perf), `gpui-router`, `gpui-tray`, `scap` (patched). `guise/` is tracked but out of the workspace build; keep it on disk (the `ui` TableView and several components were ported from it and the owner still uses it as reference material).

## Architecture boundaries (do not violate)

- Crate isolation: only `task` knows job files; only `vfs` knows VFS trees; `fs_watcher` knows nothing about VFS; `workspace_core` stays framework-agnostic — it receives plain-value config (e.g. `PaneConfig`) through the assembly layer (`workspace_zed` bridges settings into panes/docks). The old `multi-workspace-core` name in earlier docs is deprecated; this is the live crate.
- Cross-process contract: `executor`, `cli`, and the shell extensions never touch the engine directly — they exchange JSON job files (`crates/task/src/job.rs`). **Passwords never enter job files**; specs carry only `password_hint`, the secret is supplied out-of-band (dialog/CLI flag).
- 7-Zip is single-threaded: all engine access goes through one Mutex; long operations run on background threads and report progress via channels/events.
- No panics may cross FFI boundaries (C++ bridge callbacks, shell DLL exports — wrapped in `catch_unwind`).
- Zip-slip protection lives in `temp::sanitize_relative`; keep `\\?\` long-path prefixes stripped at the edges.

## Conventions

- Member crates set `[lints] workspace = true`; workspace clippy denies `dbg_macro` and `todo`, allows the `style` group. Don't relax these per-crate.
- The binary name must equal `app_constants::APP_NAME_LOWERCASE` (compile-time assert lives in `app_constants` itself) — if you rename the binary, update `app_constants`.
- Shared deps go in `[workspace.dependencies]`; use the gpui-pre package aliases already defined there (`gpui`, `collections`, `zlog`, `ztracing`, `util`, `path`…) rather than adding crates.io originals.
- App boots through `app/src/init/` (dirs, crash handler, fonts, environment); global allocator is mimalloc.

## GPUI work

Before writing or debugging GPUI code, load the matching skill in `.agents/skills/`: `gpui-state-management` (where state lives, `cx.notify`/observe/emit), `gpui-async-tasks` (`cx.spawn`, cancellation, background work), `gpui-progress-task` (long-running ops with progress/cancel), `gpui-test` (`gpui::test`, `TestAppContext`), `gpui-kit` (component usage, theming, GPUI mechanics reference), `gpui-kit-design-guides` (normative visual design rules). These encode zed's patterns, which this codebase follows.

## UI specification (mandatory)

The gpui-kit corpus vendored under `docs/ui/` (provenance + sync: `docs/ui/README.md`) is **normative — requirements, not optional inspiration** — adopted from upstream with local deviations ruled in `docs/ui/mandate.md` (Chinese; authoritative wherever it conflicts with the copies, and with upstream). Read before UI work: new screens/components → both guides in full (`docs/ui/gpui-kit-docs/coding-guides.md` + `design-guides.md`); localized changes → the relevant sections. Component tests follow `.agents/COMPONENT_TEST_RULES.md` (adapted per mandate D8: assert via readers/behavior, not internals). UI reviews run [docs/agents/ui-review-checklist.md](docs/agents/ui-review-checklist.md).

Ported mechanical rules (full annotated list: mandate §3; deviations D1–D16: mandate §4):

- **Stateless components**: prefer `RenderOnce`; `impl Render` only when the type owns real state (Entity/FocusHandle).
- **Sizes** via `Sizable` (`xs`/`sm`/`md`/`lg`), not scattered `px(...)` params.
- **Cursor**: buttons use `default`; `pointer` only for links, sortable column headers, and selectable rows (local exemption D-Q5).
- **Builder style**: one fluent chain; conditions via `when`/`when_some`/`when_none`/`map`; no mutable temp element followed by reassignment. Local ruling (D9): `let mut` + `if` rebinding is allowed only in unfinished code and must carry a `TODO` that is resolved before finalizing.
- **Seam types** get no `pub` fields — private fields + builder construction + reader methods; record-like config (`PaneConfig`) and serialized schemas (`crates/task/src/job.rs`) are exempt (D10).
- **Naming**: spell `Context` out (`XxxContext`, never `XxxCtx`); no `Kind` type-name suffix. Local overlay on top: types implementing `Render` must not be named `*Model`, and `*State` is reserved for pure (non-Render) structs.
- **Theming**: render code in workspace/app/workspace_core/explorer takes colors only via `cx.theme()` (`ActiveTheme`) and prefers rem-based spacing helpers; `crates/ui`'s own token layer (`styles/`) is exempt (D3/D4). Icons go through `gpui_kit::component::Icon` + `assets::IconName`. Ely components read ely's own theme tokens instead — the two libraries' light/dark modes must be switched together.
- **Component sourcing**: new UI prefers `gpui_kit::component`; `crates/ui` holds only archive-domain-specific components (e.g. TableView), built on gpui_kit primitives. `ely_core` (elygpui.com, MIT) is the second permitted source (2026-10-31): prefer gpui_kit by default and pick ely per-surface where it fits better — never mix both families inside one control. Both libraries are wired in `app`/`executor` (composed asset source, dual init) and `AppHost` (ely root FocusScope); see mandate §3/D11. Pragmatism clause: self-building is allowed when an upstream component genuinely doesn't fit — after checking `docs/ui/reference/` and noting the reason in the PR.

## Refactor in flight (as of 2026-09)

The UI stack finished its migration from the vendored `guise` library to `gpui-pre` + `gpui-kit` + the local `ui` crate. Consequences:

- The UI-stack description below and in README reflects the current gpui-pre/gpui-kit/`ui` stack; the vendored `guise` source is reference-only.
- `crates/explorer_model` and `crates/explorer_view` were deleted; their role is now `crates/explorer` (TableView host) + `crates/ui`.
- The local `zlog`/`zlog_settings`/`ztracing`/`ztracing_macro` directories are intentionally kept on disk although they are commented out of workspace members: they were the planned zed-style logging/tracing crates and are now superseded by the `zlog`/`ztracing` aliases that resolve to gpui-pre's crates. Do NOT delete these directories, and do not re-enable the members (the local crate names would collide with the aliases).
- `crates/thirdparties/guise/` stays tracked and untouched for the same reason (owner uses its components as reference). Unused UI modules inside `crates/ui` (appshell, async_resource, dataview, …) and orphan crates (`format_detector`, `platform_title_bar`, `multi-workspace-demo`) are also kept — several are staging areas for unimplemented features. Do not remove "unused" code without asking.
- `crates/workspace` was restructured again for the gpui-kit shell: the live code is `app_host.rs`, `components/`, `keys.rs` (settings keys), `open.rs`, `state.rs`, `windowing.rs`, `keymap.rs`, and `init.rs`.
- `crates/settings` is the KV key-tree store (ADR-0001 in `docs/adr/`): modules declare keys as a struct tree with `settings::keys!` (`crates/settings_macros`), reads/writes go through typed `Key` handles (`telemetry::settings().enabled.get(cx)`), persistence sits behind a KV-shaped `SettingsBackend` (single `settings.json`), change propagation is `observe_global::<SettingsStore>`, and `Option` keys are three-state (absent → default, `null` → explicit `None`, value → `Some`). The settings panel (`crates/workspace/src/components/settings_panel.rs`) is data-driven from the key registry — adding a key to any `keys!` block makes it appear; `#[variants]` gives enum keys a dropdown, groups marked `, state` are application state and stay out of the panel.

## Platform

Windows-first (Win10/11, MSVC). `platform_title_bar` and parts of `ui` carry Linux implementations; keep platform-specific code behind the existing `platforms/` split rather than inline `#[cfg]` in shared UI code.

## Agent skills

### Issue tracker

Issues live as local markdown under `.scratch/<feature>/` in this repo (no remote tracker). See `docs/agents/issue-tracker.md`.

### Triage labels

Default vocabulary: `needs-triage`, `needs-info`, `ready-for-agent`, `ready-for-human`, `wontfix`. See `docs/agents/triage-labels.md`.

### Domain docs

Single-context: `CONTEXT.md` + `docs/adr/` at the repo root, consumed lazily (proceed silently when absent). See `docs/agents/domain.md`.
