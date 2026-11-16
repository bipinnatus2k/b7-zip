# AGENTS.md

Shared guidance for coding agents working in this repository. This file holds
the project rules; keep it current when commands, architecture, or hard rules
change.

## Canonical design and coding guides

Before changing UI, interaction, interface copy, layout, styling, components, or
application architecture, read and follow the repository's normative guides:

- [Coding guides](docs/ui/gpui-kit-docs/coding-guides.md)
- [Design guides](docs/ui/gpui-kit-docs/design-guides.md)

These guides are requirements, not optional inspiration. Do not copy generic
web conventions, infer a design system from one existing screen, or add a
control merely because the underlying capability exists. Preserve the
documented task hierarchy, interaction promise, desktop conventions, spacing,
alignment, theme tokens, component boundaries, naming, and crate architecture.
Review the finished work against both guides before considering it complete.

The corpus under `docs/ui/` is a verbatim mirror of gpui-kit upstream. Local
rulings, exemptions, and deviations live in `docs/ui/mandate.md` (Chinese;
authoritative wherever it conflicts with the copies or with upstream). Never
edit the mirrored files; resync with `scripts/sync-ui-docs.ps1` (see
`docs/ui/README.md`).

For Chinese documentation and UI, keep established framework, component, API,
and domain names in their canonical English form when translation would reduce
precision, and write the surrounding Chinese as natural Chinese rather than
word-for-word translation. The app has no i18n infrastructure (mandate D13);
visible copy is hardcoded Chinese.

## Project overview

**Bit7zFM** — a 7-Zip/WinRAR-class archive manager for Windows. It is built on
GPUI (the `gpui-pre` snapshot of zed's GPUI, currently 0.3.12) through the
`gpui-kit` umbrella crate (0.9.1), with `ely_core` (0.3.0, pinned to the
upstream git `main` by revision until a matching crates.io release lands) as a
second component family, and on the bit7z C++ library through a hand-written
FFI bridge. Rust workspace, edition 2024, resolver 3.

Architecture truth for agents: this file, `CONTEXT.md` (domain vocabulary), and
`docs/adr/`. `README.md` is user-facing and its crate table is not a substitute
for the layout below. Phase history and the feature backlog live in
`docs/ROADMAP.md`.

## Build, check, test

Prerequisites: Rust stable MSVC target, Windows 10/11 SDK, and vcpkg with the
bit7z port (`vcpkg install bit7z:x64-windows`) and `VCPKG_ROOT` set.
`crates/ffi/build.rs` also walks up from the crate looking for a
`vcpkg_installed/` dir.

```bash
cargo build --offline                       # bare commands build only `app` (default-members = ["app"])
cargo check --workspace --offline           # all crates
cargo test  --workspace --offline
cargo clippy --workspace --offline
powershell -ExecutionPolicy Bypass -File scripts/package.ps1   # assembles dist/Bit7zFM-*/
```

- `--offline` is the documented workflow (local registry cache).
- `default-members = ["app"]`: a bare `cargo build`/`cargo run` touches only the
  GUI binary, not `executor` or `cli`.
- The tree is not fully rustfmt-clean, so a workspace-wide `cargo fmt` would
  rewrite unrelated files. Format only the files you changed (e.g.
  `rustfmt <file>`); do not mass-reformat.
- `scripts/package.ps1` builds release, embeds the DPI manifest with `mt.exe`,
  copies the 7-Zip runtime DLL, and registers the sparse MSIX context menu. It
  needs the Windows SDK and a vcpkg checkout.
- `crates/thirdparties/guise` and the `gpui-router` root dir are `exclude`d from
  the workspace. Members include `crates/thirdparties/gpui-router/crates/router`,
  `router-macros`, `gpui-tray`, and `gpui-workspace` (a historical zed
  workspace experiment kept as reference).
- Worktrees: the vendored `scap` and `guise` directories are gitlinks without a
  `.gitmodules`, and `gpui-workspace` is an untracked working copy. After
  `git worktree add`, copy those directories from the primary tree (excluding
  `.git/` and `target/`) or cargo will not resolve the workspace.

### Test expectations

- Run the narrowest test that covers the change; the workspace suite is
  `cargo test --workspace --offline`.
- `#[gpui::test]` + `TestAppContext` is the pattern for UI behavior. Component
  tests follow `.agents/COMPONENT_TEST_RULES.md` as adapted by mandate D8:
  assert through readers and behavior, not private fields.
- `run_until_parked` does not advance the virtual clock. Timer-driven states
  need `cx.executor().advance_clock(...)`; test builds must gate infinite timer
  loops (`any(test, feature = "test-support")`), as `archive_document` does.
- Test seams inject dependencies instead of probing the machine: use
  `app_services::install_for_test`, a mock `ArchiveEngine`, and an explicit
  `ArchiveAvailability::{Ready, Unavailable}`.
- Pure visual or sizing adjustments do not need automated tests. Add tests when
  the change affects behavior, interaction, data flow, or prevents a meaningful
  regression.

## Layout

- **Binaries**: `app` (`bit7zfm` GUI), `executor` (`bit7z-executor` GUI job
  runner), `cli` (`bit7z`).
- **Archive core**: `crates/ffi` (C++ bridge, compiled with `cc`) →
  `crates/bit7z` (`ArchiveEngine`, `Bit7zEngine`; per-archive-path locking) →
  `crates/archive_vfs` → `crates/vfs` (archive-agnostic
  `Tree`/`VfsNode`/`Overlay`/`Changeset`). Adjacent: `fs` (physical trees),
  `fs_watcher`, `temp` (temp roots + zip-slip sanitizing), `compare`,
  `streaming_diff`, `checksum`, `format_detector`, `password`.
- **Document and jobs**: `session` (`ArchiveSession` + `SessionStore`), `task`
  (JSON job specs + `TaskRunner`, UI-free), `app_services` (`AppServices`
  global aggregating `UpdateService`, `ArchiveService`, `JobService`, and
  `SessionService`; `ToastHub` provides cross-window toasts), `archive_document`
  (the archive-document feature crate: session + explorer + commands/dialogs
  behind the `workspace_core::Item` seam), `dialogs/*` (`about_ui`,
  `checksum_ui`, `extract_ui`, `new_archive_ui`).
- **Shell and UI**: `workspace` (`AppHost`, window registry, open flow,
  settings panel, keymap), `workspace_core` (service- and project-agnostic
  panes, docks, items, toolbar/status bar), `workspace_zed` (settings bridge),
  `workspace_project` (project-neutral `WorkspaceModel`), `workspace_sqlite`
  (layout persistence), `ui` (the design system: `components/`, `layout/`,
  `styles/`, `foundation/`, `data/`, `traits/`), `explorer` (package
  `bit7z-explorer`, the 7zFM-style TableView host), `signals` (reactive
  signals), `platform_title_bar`, `tray`.
- **Settings, data, telemetry**: `settings` (KV key tree, ADR-0001),
  `settings_leaf`, `settings_macros`, `db` / `sqlez` / `sqlez_macros`,
  `telemetry`, `telemetry_events`, `etw_tracing`, `etw_tracing_ui`.
- **Shell integration**: `windows_shell_extension` (COM in-process server using
  `IShellExtInit` + `IContextMenu`, builds `windows_shell_extension.dll`),
  `explorer-menu` + `explorer-menu-host` (Windows 11 native context menus via
  MSIX + `IExplorerCommand`, builds `b7zmenu.dll`), `resources` /
  `windows_resources`.
- **Infra**: `app_action`, `app_constants`, `appearance` (theme catalogue +
  one-way gpui-kit → ely palette projection; see
  `docs/research/2026-11-04-ely-gpui-kit-theme-bridge.md`), `assets` (embedded
  via rust-embed), `paths`, `release_channel`, `crashes`, `net`,
  `http_client` / `http_client_tls`, `system_specs`, `clock`. The `app` binary
  uses mimalloc as its global allocator.
- **Vendored** (`crates/thirdparties/`): `zed/` (path, util, util_macros,
  perf), `gpui-router`, `gpui-tray`, `gpui-workspace` (historical dock
  experiment; the live machinery is `workspace_core`). `guise/` is tracked but out of the workspace build; keep it on
  disk (the `ui` TableView and several components were ported from it and the
  owner still uses it as reference material).

## Architecture boundaries (do not violate)

- Crate isolation: only `task` knows job files; only `vfs` knows VFS trees;
  `fs_watcher` knows nothing about VFS. `workspace_core` stays decoupled from
  application services and project state — its allowed dependencies stay
  narrow (gpui, collections, util, theme, ui), and project, collaboration,
  remote, and settings-store concerns enter through its traits. It receives
  plain-value config (e.g. `PaneConfig`) through the assembly layer
  (`workspace_zed` bridges settings into panes/docks). `workspace` is the
  assembly, not the container machinery. The old `multi-workspace-core` name
  in earlier docs is deprecated; this is the live crate.
- Dock and layout live in `workspace_core` (ported from zed's `workspace`);
  do not adopt upstream gpui-kit `DockArea`/`PanelRegistry` (mandate D1).
- Service ownership: `AppServices` is a pure aggregate of entity handles
  installed once by `app_services::init`; mutable business state lives in the
  service entities, never in the global. `JobService` is the single submission
  point for long-running archive work. `ArchiveService` owns the engine and
  reports availability; it does not orchestrate jobs.
- Document ownership: `archive_document` composes `session` and `explorer`
  behind the `Item` seam. `AppHost` injects the engine handle when opening a
  document; fast synchronous edits go through session methods, long-running
  work through `JobService`, and one-shot queries straight to the engine port.
- Cross-process contract: jobs between processes travel as JSON job files
  (`crates/task/src/job.rs`). **Passwords never enter job files**; specs carry
  only `password_hint`, and the secret is supplied out-of-band (dialog/CLI
  flag). A schema change is a cross-process break: bump `JOB_FILE_VERSION` so
  older executors reject the file cleanly.
- Engine locking: 7-Zip access is serialized per archive path, not globally.
  `Bit7zEngine::path_lock` canonicalizes and case-folds the key (stripping the
  `\\?\` prefix and mapping `\\?\UNC\` to `\\`), so different archives run in
  parallel while operations on the same file queue. An operation parked inside
  the engine (e.g. awaiting an overwrite answer) holds only its own archive's
  lock.
- No panics may cross FFI boundaries. The C++ bridge callbacks go through
  `ffi_callback_guard`, and the shell DLL exports are wrapped in
  `catch_unwind`; long operations run on background threads and report
  progress via channels/events.
- Zip-slip protection lives in `temp::sanitize_relative`; keep `\\?\`
  long-path prefixes stripped at the edges.
- Startup order in `app/src/main.rs` is load-bearing: `gpui_kit::init` before
  any styled window, `ely_core::init` immediately after, embedded fonts, then
  `settings::init` before anything reading a preference, `appearance::init`
  after the settings store (it projects the palette to ely and owns the shared
  light/dark mode), and `app_services::init` before the first window.
  `workspace::install` runs after `settings::init` and `WindowingPolicy`.

## GPUI work

Before writing or debugging GPUI code, load the matching guidance:

- Mechanics and API patterns (element, entity, context, event, focus, global,
  action, async, layout, testing): the vendored corpus under
  `docs/ui/gpui-kit-docs/` (load the page for the mechanism at hand) or the
  matching skill under `skills/` when the sync has restored it.
- Component usage and theming: `gpui_kit::component`, `docs/ui/reference/`, and
  the `coding-guides.md` + `design-guides.md` pair.
- Long-running work with progress/cancel: the `gpui-progress-task` skill and
  `docs/ui/gpui-kit-docs/task.md`.
- Testing: `.agents/COMPONENT_TEST_RULES.md` and the `gpui-test` skill /
  `docs/ui/gpui-kit-docs/test.md`.

Open the app's windows through the `workspace` open flow (`workspace::open_*`,
`AppHost`). A binary's own shell window may be constructed directly (the
executor's is; it must build the gpui-kit base root and theme itself), and the
startup fatal-error path in `app/src/main.rs` stays exempt. Every sub-window
(dialogs, settings, about, hosted panels) goes through the project's hosted
seam (`cx.open_hosted*`), never raw `cx.open_window` (mandate D2 / ADR-0007).
The gpui-kit skill copies under `skills/` are recreated by
`scripts/sync-ui-docs.ps1`; do not edit them. If a skill is missing in a
checkout, read the equivalent pages under `docs/ui/` (`task.md`, `test.md`, and
the two guides) rather than hand-creating it.

### GPUI lifecycle and async hard rules

Before writing or reviewing GPUI state, event, or async code, read
`docs/ui/mandate.md` §7 (G1–G19; adjudicated 2026-11-09). The non-negotiables:

- **Render is pure.** No `cx.new`, `cx.spawn`, `cx.defer`, observer creation,
  business I/O, or model-field writes in `render`. Frame caches are the sole
  exception, with every input in the key.
- **Entity notify does not bubble.** An item's state reaches its pane through
  `ItemEvent`; the pane's active item reaches the shell through
  `WorkspaceEvent::ActiveItemChanged`. Wire both at the owner; never rely on a
  parent repaint.
- **UI never waits on a domain lock.** Read plain snapshots in render; no
  `lock()` on UI-visible state, and no engine/fs/network call while holding a
  lock. Move I/O outside the critical section.
- **Every task has an owner.** Await it, store it in a field (overwrite =
  cancel), or `detach` it with a written reason and a generation/channel guard.
  Stale results must be rejected.
- **Notifications are derived-state updates, not repaints.** An observer that
  caches a value must recompute it; notify-only is reserved for views that read
  live state every frame.
- **Stable identity.** Reorderable content keys `ElementId`s by domain id
  (`NodeId`, `Column::id`, tab id), never by display index.

`docs/agents/ui-review-checklist.md` carries the review checks; CI grep (Q6 A)
is the current enforcement, with dylint deferred until the docs/code settle.

## UI specification (mandatory)

The gpui-kit corpus vendored under `docs/ui/` (provenance + sync:
`docs/ui/README.md`) is **normative — requirements, not optional inspiration**
— adopted from upstream with local deviations ruled in `docs/ui/mandate.md`
(Chinese; authoritative wherever it conflicts with the copies, and with
upstream). Read before UI work: new screens/components → both guides in full
(`docs/ui/gpui-kit-docs/coding-guides.md` + `design-guides.md`); localized
changes → the relevant sections. Component tests follow
`.agents/COMPONENT_TEST_RULES.md` (adapted per mandate D8: assert via
readers/behavior, not internals). UI reviews run
[docs/agents/ui-review-checklist.md](docs/agents/ui-review-checklist.md).

Ported mechanical rules (full annotated list: mandate §3; deviations D1–D16
and D-Q5: mandate §4):

- **Stateless components**: prefer `RenderOnce`; `impl Render` only when the
  type owns real state (Entity/FocusHandle).
- **Sizes** via `Sizable` (`xs`/`sm`/`md`/`lg`), not scattered `px(...)` params.
- **Cursor**: buttons use `default`; `pointer` only for links, sortable column
  headers, and selectable rows (local exemption D-Q5).
- **Builder style**: one fluent chain; conditions via
  `when`/`when_some`/`when_none`/`map`; no mutable temp element followed by
  reassignment. Local ruling (D9): `let mut` + `if` rebinding is allowed only
  in unfinished code and must carry a `TODO` that is resolved before
  finalizing.
- **Seam types** get no `pub` fields — private fields + builder construction +
  reader methods; record-like config (`PaneConfig`) and serialized schemas
  (`crates/task/src/job.rs`) are exempt (D10).
- **Naming**: spell `Context` out (`XxxContext`, never `XxxCtx`); no `Kind`
  type-name suffix. Local overlay on top: types implementing `Render` must not
  be named `*Model`, and `*State` is reserved for pure (non-Render) structs.
- **Theming**: render code in workspace/app/workspace_core/explorer takes
  colors only via `cx.theme()` (`ActiveTheme`) and prefers rem-based spacing
  helpers; `crates/ui`'s own token layer (`styles/`) is exempt (D3/D4). Icons
  go through `gpui_kit::component::Icon` + `assets::IconName`. Ely components
  read ely's own theme tokens instead — the two libraries' light/dark modes
  are switched together by `crates/appearance`.
- **Component sourcing**: new UI prefers `gpui_kit::component`; `crates/ui`
  holds only archive-domain-specific components (e.g. TableView), built on
  gpui_kit primitives. `ely_core` (elygpui.com, MIT) is the second permitted
  source (2026-10-31): prefer gpui_kit by default and pick ely per-surface
  where it fits better — never mix both families inside one control. Both
  libraries are wired in `app`/`executor` (composed asset source, dual init)
  and `AppHost` (ely root `FocusScope`); see mandate §3/D11. Pragmatism
  clause: self-building is allowed when an upstream component genuinely does
  not fit — after checking `docs/ui/reference/` and noting the reason in the
  PR.

## Code style and naming

- Follow the naming and organization of the surrounding code. Existing
  patterns win over personal preference; AI-generated code must be refactored
  to match project style before handoff.
- Keep element construction as one fluent chain. Conditions go through `when`,
  `when_some`, `when_none`, and `map`; do not split a chain into a mutable
  temporary followed by imperative reassignment (D9).
- Public data types that cross a seam keep fields private, take a builder, and
  expose readers. Boolean setters are named after the field and readers
  `is_<adjective>`/`has_<noun>`; non-boolean setters use `with_`. Record-like
  config and serialized schemas are exempt (D10).
- Naming rules: `Context` spelled out; no `Kind` suffix; `impl Render` types
  are not `*Model`; `*State` is only for pure structs. Names owned by external
  crates keep their upstream spelling. The `Kind` rule governs new code:
  existing occurrences listed in mandate §5 are cleanup candidates, not a
  drive-by rewrite target.
- Comments state constraints the code cannot show; do not narrate the change or
  the next line.
- Commit subjects follow the existing `type(scope): imperative summary` style
  (`feat(files): …`, `fix(engine): …`, `docs(adr): …`). Keep the scope at the
  crate or surface affected.
- Do not leave `dbg!`, `todo!`, or placeholder panics: workspace clippy denies
  both `dbg_macro` and `todo`.

## Dependencies and versions

- Shared dependencies go in `[workspace.dependencies]`. Use the existing
  gpui-pre aliases (`gpui`, `collections`, `zlog`, `ztracing`, `util`, `path`,
  `gpui_macros`, `gpui_platform`, `gpui_util`…) rather than adding crates.io
  originals.
- The gpui-pre family moves together: `gpui`, `gpui_macros`, `gpui_platform`,
  `gpui_util`, `collections`, `zlog`, `ztracing`, and `ztracing_macro` are
  currently 0.3.12. Upgrade them as one set and refresh `Cargo.lock`; do not
  leave one member on an older snapshot.
- `gpui-kit` is 0.9.1 with the `assets` + `component` features and pins
  gpui-pre `=0.3.12` exactly. `ely-core` comes from the Ely-GPUI-Components
  git `main` pinned by rev (0.3.0, also gpui-pre `=0.3.12`) because the
  crates.io 0.2.0 still pins `=0.3.10`; the three sets are only compatible as
  a trio. Switch `ely-core` back to crates.io once an ely release targeting
  the current gpui-pre snapshot is published.
- Workspace crates set `[lints] workspace = true`; workspace clippy denies
  `dbg_macro` and `todo` and allows the `style` group. Don't relax these
  per-crate.
- The binary name must equal `app_constants::APP_NAME_LOWERCASE` (the
  compile-time assert lives in `app_constants`); if you rename the binary,
  update `app_constants`.

## Assets and icons

- UI icons go through `gpui_kit::component::Icon` with `assets::IconName`
  (Lucide names). Add SVG files under `assets/icons/` named per the enum; do
  not introduce a second icon source.
- The `app` binary installs the composed asset source
  `ely_core::Assets::before(assets::Chained::new(gpui_kit::assets::AllAssets, assets::Assets))`.
  Use `AllAssets` there, not `Assets`: `Assets` embeds only the curated default
  icon list, and any other icon type-checks but silently paints nothing (the
  error appears only on stderr). The `executor` uses the same chain with
  `gpui_kit::assets::Assets`; if it starts using a non-default icon, switch it
  to `AllAssets` as well.
- `assets::Chained` exists to let several asset libraries share gpui's single
  asset source; keep the ordering (ely → kit → app) when adding an asset
  provider.
- Embedded fonts load through `app/src/init/resource.rs`; themes and images
  live under `assets/` and are embedded by `crates/assets`.

## Documentation

- `docs/ui/gpui-kit-docs/`, `docs/ui/internals/`, `docs/ui/reference/`, and the
  vendored skill copies are verbatim mirrors. Never edit them; change the
  upstream or record a local ruling in `docs/ui/mandate.md`. Re-sync with
  `scripts/sync-ui-docs.ps1`; it does not touch `README.md`, `mandate.md`,
  `docs/agents/ui-review-checklist.md`, or this file.
- ADRs live in `docs/adr/`, numbered `NNNN-slug.md`. An accepted ADR is
  history: supersede it with a new ADR and leave the old one in place.
- `CONTEXT.md` is the single-context glossary. Use its vocabulary in code,
  issues, and tests; do not drift to synonyms it marks `_Avoid_`.
- `docs/ROADMAP.md` holds phase history and the pending backlog.
  `docs/research/` holds one-off investigations; `docs/agents/` holds agent
  workflows and review checklists.
- Keep user-facing `README.md` in sync when crates are added, renamed, or
  removed; it is not the architecture source of truth.
- This is an application repository, not a published component library:
  upstream gpui-kit release requirements, `## Public API` PR sections, the
  story gallery, and dual-locale site docs do not apply here (mandate D15).

## Kept-on-purpose code and refactor notes (as of 2026-11)

The UI stack finished its migration from the vendored `guise` library to
`gpui-pre` + `gpui-kit` + the local `ui` crate. Consequences:

- The vendored `guise` source is reference-only.
- `crates/explorer_model` and `crates/explorer_view` were deleted; their role
  is now `crates/explorer` (TableView host) + `crates/ui`.
- The local `zlog`/`zlog_settings`/`ztracing`/`ztracing_macro` directories are
  intentionally kept on disk although they are commented out of workspace
  members: they were the planned zed-style logging/tracing crates and are now
  superseded by the `zlog`/`ztracing` aliases that resolve to gpui-pre's
  crates. Do NOT delete these directories, and do not re-enable the members
  (the local crate names would collide with the aliases).
- `crates/thirdparties/guise/` stays tracked and untouched for the same reason
  (the owner uses its components as reference). Unused UI modules inside
  `crates/ui` (appshell, async_resource, dataview, …) and staging crates such
  as `format_detector`, `platform_title_bar`, `clock`, `command`, and
  `workspace_ui` are also kept — several are placeholders or staging areas for
  unimplemented features. Do not remove "unused" code without asking.
- `crates/workspace` is the assembly layer for the gpui-kit shell: the live
  code is `app_host.rs`, `components/`, `init.rs`, `keymap.rs`, `keys.rs`,
  `open.rs`, `state.rs`, `windowing.rs`, and `workspace.rs`. The container
  machinery lives in `workspace_core`.
- `crates/settings` is the KV key-tree store (ADR-0001): modules declare keys
  as a struct tree with `settings::keys!` (`crates/settings_macros`),
  reads/writes go through typed `Key` handles
  (`telemetry::settings().enabled.get(cx)`), persistence sits behind a
  KV-shaped `SettingsBackend` (single `settings.json`), change propagation is
  `observe_global::<SettingsStore>`, and `Option` keys are three-state (absent
  → default, `null` → explicit `None`, value → `Some`). The settings panel
  (`crates/workspace/src/components/settings_panel.rs`) is data-driven from the
  key registry — adding a key to any `keys!` block makes it appear;
  `#[variants]` gives enum keys a dropdown, groups marked `, state` are
  application state and stay out of the panel.
- `crates/thirdparties/gpui-workspace` is a historical vendored experiment
  superseded by `workspace_core`; it is kept as reference and is not wired
  into the live shell.

## Platform

Windows-first (Win10/11, MSVC). `platform_title_bar` and parts of `ui` carry
Linux implementations; keep platform-specific code behind the existing
`platforms/` split rather than inline `#[cfg]` in shared UI code. Windows-only
surfaces (shell extension, MSIX context menu, tray, ETW, single-instance
handling) stay behind `cfg` in their own crates.

## Review and change workflow

Every review — of a PR, a branch, or your own finished change — presents its
conclusions in this order:

1. Explain the purpose: the problem addressed and the scope of the change.
2. Assess whether the requirement and the proposed approach are reasonable.
3. Report concrete findings, followed by the validation performed and its
   limitations.

Do not start with findings alone; include the purpose and reasonableness
assessment even when no issues are found. For UI work, run
`docs/agents/ui-review-checklist.md` and review the result against both
canonical guides before calling it complete. Report exactly what was run (e.g.
`cargo check --workspace --offline`, `cargo test --workspace --offline`) and
what was not; never present an unverified claim as tested.

## Agent skills

### Issue tracker

Issues live as local markdown under `.scratch/<feature>/` in this repo (no
remote tracker). See `docs/agents/issue-tracker.md`.

### Triage labels

Default vocabulary: `needs-triage`, `needs-info`, `ready-for-agent`,
`ready-for-human`, `wontfix`. See `docs/agents/triage-labels.md`.

### Domain docs

Single-context: `CONTEXT.md` + `docs/adr/` at the repo root, consumed lazily
(proceed silently when absent). See `docs/agents/domain.md`.
