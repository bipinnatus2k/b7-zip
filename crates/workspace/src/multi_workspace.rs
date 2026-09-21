use crate::document::ArchiveWorkspace;
use crate::document::dialogs::field_label as field_label_pub;
use crate::globals;
use crate::panels;
use crate::tab_bar;
use crate::take_pending_open;
use anyhow::Context as _;
use gpui::prelude::FluentBuilder as _;
use gpui::{Anchor, AnyWindowHandle, App, AppContext, Context, Entity, EntityId, FocusHandle, Focusable, InteractiveElement, IntoElement, ParentElement, PromptLevel, Render, Styled, Task, WeakEntity, Window, div, px};
use gpui_kit::component::button::{Button, ButtonVariants};
use gpui_kit::component::checkbox::Checkbox;
use gpui_kit::component::dock::{DockArea, DockAreaState, DockEvent, DockLayout, DockPlacement, DockSkin, InsertTarget, PaneRef, PanelStyle, panel_handle};
use gpui_kit::component::input::{Input, InputState};
use gpui_kit::component::menu::{DropdownMenu as _, PopupMenuItem};
use gpui_kit::component::radio::Radio;
use gpui_kit::component::status_bar::StatusBar;
use gpui_kit::component::{ActiveTheme, IconName, Root, Sizable, TitleBar, WindowExt, h_flex};
use multi_workspace_core::{Adapter, Core, RemovalIntent};
use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;

/// Bump when the default layout changes; stale saved layouts then offer a
/// reset instead of restoring something outdated.
const DOCK_AREA_VERSION: usize = 2;

const MAIN_DOCK_AREA: DockAreaTab = DockAreaTab {
    id: "main-dock",
    version: DOCK_AREA_VERSION,
};

/// The dock layout persists in the app's state directory — never CWD-relative
/// (a CWD-relative path silently broke load/save for every launch whose
/// working directory wasn't the repo root).
fn state_file() -> PathBuf {
    paths::state_dir().join("dock-tabs.json")
}

/// Which region of the layout a panel kind belongs to. The rule is keyed by
/// `panel_name`, so it survives save/load round trips.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Zone {
    /// Files and projects — the center workspace.
    Workspace,
    /// Tool panels — the side and bottom docks.
    Tools,
}

fn zone_of(panel_name: &str) -> Option<Zone> {
    // The names come from `panels::{CENTER_PANELS, TOOL_PANELS}`, the same
    // set the factories are registered under, so adding a panel there is
    // enough — no second hand-typed list to keep in sync (a stale entry
    // would silently make `enforce_zones` evict the panel on the next
    // LayoutChanged).
    if crate::panels::CENTER_PANELS.contains(&panel_name) {
        Some(Zone::Workspace)
    } else if crate::panels::TOOL_PANELS.contains(&panel_name) {
        Some(Zone::Tools)
    } else {
        None
    }
}

fn zone_of_placement(placement: DockPlacement) -> Option<Zone> {
    match placement {
        DockPlacement::Center => Some(Zone::Workspace),
        DockPlacement::Left | DockPlacement::Right | DockPlacement::Bottom => Some(Zone::Tools),
    }
}

/// A drop target inside the panel's home zone: its first tab group. A dock
/// can never be emptied by dragging — the last visible panel of a lone group
/// is not draggable — so the home zone always has a group to receive the
/// panel back.
fn home_target(area: &DockArea, home: Zone) -> Option<InsertTarget> {
    let placements: &[DockPlacement] = match home {
        Zone::Workspace => &[DockPlacement::Center],
        Zone::Tools => &[DockPlacement::Left, DockPlacement::Bottom],
    };
    for placement in placements {
        let Some(tree) = area.layout(*placement) else {
            continue;
        };
        for node_id in tree.node_ids() {
            let Some(node) = tree.find_node(node_id) else {
                continue;
            };
            if matches!(node.kind(), PaneRef::Tabs { .. }) {
                return Some(InsertTarget::Tabs {
                    node: node_id,
                    ix: None,
                    activate: true,
                });
            }
        }
    }
    None
}

/// Maps a workspace entity to its group key: the normalized archive path, or
/// the empty string for the home tab. Shared with the [`Core`] through
/// [`WorkspaceAdapter`], mirroring zed's "query the key off the entity" rule.
#[derive(Default)]
struct WorkspaceAdapter {
    keys: Rc<RefCell<HashMap<EntityId, String>>>,
}

impl Adapter for WorkspaceAdapter {
    type Workspace = EntityId;
    type Key = String;

    fn group_key(&self, workspace: &EntityId) -> String {
        self.keys
            .borrow()
            .get(workspace)
            .cloned()
            .unwrap_or_default()
    }

    fn is_available(&self, _workspace: &EntityId) -> bool {
        true
    }
}

/// One OS window holding any number of [`ArchiveWorkspace`] tabs. The
/// container state (which tabs exist, which is displayed, removal
/// bookkeeping) lives in a framework-agnostic [`Core`]; this struct owns the
/// entities, the dock, and the mapping between them.
pub struct MultiWorkspace {
    focus_handle: FocusHandle,
    dock_area: Entity<DockArea>,
    dock_skin: Rc<DockSkin>,
    core: Core<WorkspaceAdapter>,
    adapter: WorkspaceAdapter,
    workspaces: HashMap<EntityId, Entity<ArchiveWorkspace>>,
    /// The always-present, retained home tab. Layout resets re-center *this*
    /// entity (registered in `workspaces` and the `WorkspaceRegistry`) rather
    /// than building an untracked replacement.
    home: Entity<ArchiveWorkspace>,
    last_layout_state: Option<DockAreaState>,
    _save_layout_task: Option<Task<()>>,
    /// Keeps the window shell repainting when any workspace changes (the
    /// window toolbar and status line follow the active one).
    _workspace_observers: Vec<gpui::Subscription>,
}

struct DockAreaTab {
    id: &'static str,
    version: usize,
}

impl MultiWorkspace {
    /// Registers panels, keybindings, and the archive globals. Call once at
    /// startup, before any window is opened.
    pub fn init(cx: &mut App) {
        globals::init(cx);
        panels::register_panels(cx);

        // The background-job notification: activating the restore action (or
        // the notification body) brings the host window back up.
        cx.on_system_notification_response(|response, cx| {
            if response.tag == crate::progress_panel::JOB_NOTIFICATION_TAG
                && let Some(window) = globals::host_window(cx)
            {
                let _ = window.update(cx, |_, window, _| window.activate_window());
            }
        });

        // The default keymap lives in one table (crate::keymap) next to the
        // action vocabulary; document commands resolve at this shell's root.
        crate::keymap::install(cx);
    }

    fn on_open_archive(
        &mut self,
        action: &app_action::OpenArchive,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.open_archive(action.0.clone(), window, cx);
    }

    fn on_open_archive_dialog(
        &mut self,
        _: &app_action::OpenArchiveDialog,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.open_archive_dialog(window, cx);
    }

    /// Opens the developer tools panel. Debug builds only; the on_action
    /// handler receives the live window, so no stored handles are involved.
    #[cfg(debug_assertions)]
    fn on_toggle_dev_tools(
        &mut self,
        _: &app_action::ToggleDevTools,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let panel = cx.new(|cx| crate::panels::devtools_panel::DevToolsPanel::new(cx));
        globals::open_center_panel(cx, panel, window);
    }

    /// Opens the settings panel.
    fn on_toggle_settings(
        &mut self,
        _: &app_action::ToggleSettings,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let panel = cx.new(|cx| crate::panels::settings_panel::SettingsPanel::new(window, cx));
        globals::open_center_panel(cx, panel, window);
    }

    /// New-archive dialog (folder mode): pick a folder, name the archive,
    /// and compress it as one job.
    fn on_new_archive_dialog(
        &mut self,
        _: &app_action::NewArchiveDialog,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.open_new_archive_dialog(window, cx);
    }

    /// Creates a blank workspace-mode document in a new tab.
    fn on_new_workspace_dialog(
        &mut self,
        _: &app_action::NewWorkspaceDialog,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let entity = ArchiveWorkspace::new_workspace("New Workspace".into(), window, cx);
        self.attach_workspace(entity, window, cx);
    }

    /// Picks a saved workspace edit record and opens it into a new tab.
    fn on_open_workspace_record(
        &mut self,
        _: &app_action::OpenWorkspaceRecord,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        cx.spawn(async move |this, cx| {
            let Some(picked) = rfd::AsyncFileDialog::new()
                .set_title("Open workspace edit record")
                .add_filter("Workspace record", &["json"])
                .pick_file()
                .await
            else {
                return;
            };
            let path = picked.path().to_path_buf();
            let Some(window) = cx.update(|cx| globals::host_window(cx))
            else {
                return;
            };
            let _ = window.update(cx, |_, window, cx| {
                let entity = ArchiveWorkspace::open_edit_record(path, window, cx);
                let _ = this.update(cx, |this, cx| {
                    this.attach_workspace(entity, window, cx);
                });
            });
        })
        .detach();
    }

    /// Registers an already-built workspace entity as a new center tab and
    /// activates it (the workspace-mode entry point shares open_archive's
    /// bookkeeping).
    fn attach_workspace(
        &mut self,
        entity: Entity<ArchiveWorkspace>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let id = entity.entity_id();
        let key = format!("workspace:{id}");
        self.adapter.keys.borrow_mut().insert(id, key);
        globals::register_workspace(cx, id.as_u64(), entity.downgrade());
        self.workspaces.insert(id, entity.clone());
        self._workspace_observers
            .push(cx.observe(&entity, |_, _, cx| cx.notify()));
        self.dock_area.update(cx, |area, cx| {
            area.add_panel_view(panel_handle(entity), DockPlacement::Center, None, window, cx);
        });
        self.core.activate(id, None, &self.adapter);
        cx.notify();
    }

    /// The new-archive dialog (folder mode): a source folder, the target
    /// archive path, the format, and optional encryption. OK starts a
    /// Compress job with the shared progress page.
    fn open_new_archive_dialog(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(engine) = globals::engine(cx) else {
            window.push_notification("7-Zip engine is not loaded", cx);
            return;
        };
        let _ = engine;
        let state = cx.new(|cx| NewArchiveDialogState::new(window, cx));
        let window_handle = window.window_handle();
        cx.spawn(async move |_, cx| {
            let _ = window_handle.update(cx, |_, window, cx| {
                window.open_dialog(cx, move |dialog, _window, _cx| {
                    let dialog_state = state.clone();
                    dialog
                        .title("New Archive")
                        .w(px(440.0))
                        .content(move |content, _window, cx| {
                            let muted = cx.theme().muted_foreground;
                            let state = dialog_state.read(cx);
                            let state_entity = dialog_state.clone();
                            content
                                .child(field_label_pub("Source folder", muted))
                                .child(
                                    h_flex()
                                        .gap_2()
                                        .child(
                                            div().flex_1().min_w(px(0.0)).child(Input::new(&state.source)),
                                        )
                                        .child(
                                            Button::new("browse-source")
                                                .label("Browse…")
                                                .ghost()
                                                .xsmall()
                                                .on_click({
                                                    let state_entity = state_entity.clone();
                                                    move |_, window, cx| {
                                                        pick_source_folder(
                                                            state_entity.clone(),
                                                            window.window_handle(),
                                                            cx,
                                                        )
                                                    }
                                                }),
                                        ),
                                )
                                .child(field_label_pub("Archive", muted))
                                .child(div().w_full().child(Input::new(&state.target)))
                                .child(field_label_pub("Format", muted))
                                .child(h_flex().gap_3().children(
                                    vec![
                                        (task::FormatSpec::SevenZip, ".7z"),
                                        (task::FormatSpec::Zip, ".zip"),
                                    ]
                                    .into_iter()
                                    .enumerate()
                                    .map(|(ix, (spec, label))| {
                                        let state_entity = state_entity.clone();
                                        Radio::new(("new-archive-format", ix))
                                            .label(label.to_string())
                                            .checked(state.format == spec)
                                            .on_click(move |_, _, cx| {
                                                state_entity.update(cx, |state, _| {
                                                    state.format = spec;
                                                });
                                            })
                                    }),
                                ))
                                .child(field_label_pub("Password", muted))
                                .child(div().w(px(240.0)).child(Input::new(&state.password)))
                                .child(
                                    Checkbox::new("encrypt-headers")
                                        .label("Encrypt file names")
                                        .checked(state.encrypt_headers)
                                        .on_click({
                                            let state_entity = state_entity.clone();
                                            move |checked, _, cx| {
                                                state_entity.update(cx, |state, _| {
                                                    state.encrypt_headers = *checked;
                                                });
                                            }
                                        }),
                                )
                        })
                        .on_ok({
                            let dialog_state = state.clone();
                            move |_, window, cx| {
                                let (source, target, format, password_text, encrypt_headers) = {
                                    let state = dialog_state.read(cx);
                                    (
                                        state.source.read(cx).value().to_string(),
                                        state.target.read(cx).value().to_string(),
                                        state.format,
                                        state.password.read(cx).value().to_string(),
                                        state.encrypt_headers,
                                    )
                                };
                                let source = source.trim().to_string();
                                let target = target.trim().to_string();
                                if source.is_empty() || target.is_empty() {
                                    return false; // keep the dialog open
                                }
                                // Starts the compress job as a center progress
                                // panel. A separate closure so the confirmed-
                                // overwrite path can call it from the async
                                // prompt callback too.
                                let start_job = {
                                    let source = source.clone();
                                    let target = target.clone();
                                    move |window: &mut Window, cx: &mut App| -> bool {
                                        let password = (!password_text.is_empty())
                                            .then(|| password::Password::new(password_text));
                                        let spec = task::JobSpec::Compress {
                                            inputs: vec![PathBuf::from(&source)],
                                            target: PathBuf::from(&target),
                                            format,
                                            level: task::LevelSpec::default(),
                                            solid: None,
                                            volume: None,
                                            threads: None,
                                            encrypt_headers,
                                            password_hint: password.is_some(),
                                        };
                                        let Some(engine) = globals::engine(cx) else {
                                            return true;
                                        };
                                        let cancel =
                                            Arc::new(std::sync::atomic::AtomicBool::new(false));
                                        let pause =
                                            Arc::new(std::sync::atomic::AtomicBool::new(false));
                                        let rx = task::TaskRunner::new(engine).run_with_controls(
                                            spec,
                                            password.as_ref(),
                                            cancel.clone(),
                                            pause.clone(),
                                        );
                                        let panel = cx.new(|cx| {
                                            crate::progress_panel::ProgressPanel::new(
                                                format!("Compressing to {target}"),
                                                rx,
                                                cancel,
                                                pause,
                                                cx,
                                            )
                                        });
                                        globals::open_center_panel(cx, panel, window);
                                        true
                                    }
                                };
                                if PathBuf::from(&target).exists() {
                                    // The compress job truncates the target
                                    // before reading the source folder, so
                                    // overwriting an existing file silently
                                    // would destroy it. Confirm first; the
                                    // dialog stays open until the prompt is
                                    // answered.
                                    let answer = window.prompt(
                                        PromptLevel::Warning,
                                        &format!("{target} already exists.\nOverwrite it?"),
                                        None,
                                        &["Overwrite", "Cancel"],
                                        cx,
                                    );
                                    let job_for_prompt = start_job.clone();
                                    let window_handle = window.window_handle();
                                    cx.spawn(async move |cx| {
                                        if answer.await != Ok(0) {
                                            return; // keep the file, keep the dialog
                                        }
                                        let _ = window_handle.update(cx, |_, window, cx| {
                                            window.close_dialog(cx);
                                            job_for_prompt(window, cx);
                                        });
                                    })
                                    .detach();
                                    return false; // keep the dialog open for now
                                }
                                start_job(window, cx)
                            }
                        })
                });
            });
        })
        .detach();
    }

    /// Shows the native open dialog and opens the chosen archive.
    ///
    /// The dialog runs through rfd's *async* API on a helper thread: the
    /// synchronous variant re-enters the Win32 message loop while we hold
    /// the `App` borrow, and any timer task ticking inside that nested loop
    /// (e.g. a workspace's watcher poll) then hits "RefCell already
    /// borrowed" and crashes.
    pub fn open_archive_dialog(&mut self, _window: &mut Window, cx: &mut Context<Self>) {
        cx.spawn(async move |_, cx| {
            let picked = rfd::AsyncFileDialog::new()
                .set_title("Open archive")
                .add_filter(
                    "Archives",
                    &[
                        "7z", "zip", "rar", "tar", "gz", "tgz", "bz2", "xz", "zst", "wim", "cab",
                        "iso",
                    ],
                )
                .pick_file()
                .await;
            let Some(handle) = picked else {
                return;
            };
            let path = handle.path().to_path_buf();
            let Some((host, window)) = cx.update(|cx| match (globals::host(cx), globals::host_window(cx)) {
                (Some(host), Some(window)) => Some((host, window)),
                _ => None,
            }) else {
                return;
            };
            let _ = window.update(cx, |_, window, cx| {
                let _ = host.update(cx, |host, cx| host.open_archive(path, window, cx));
            });
        })
        .detach();
    }

    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        // Build the area with the application-owned tab bar: the custom
        // renderer wraps the built-in DockSkin and only takes over the tab
        // bar, adding a close button and a right-click menu to every tab.
        let mut skin = None;
        let dock_area = cx.new(|cx| {
            let built = DockSkin::new(cx);
            let renderer = tab_bar::TabBarSkin::new(built.clone());
            skin = Some(built);
            DockArea::new(MAIN_DOCK_AREA.id, Some(MAIN_DOCK_AREA.version), window, cx).with_renderer(renderer)
        });
        let skin = skin.expect("DockSkin::new ran inside the constructor");
        // The custom tab bar always draws real tabs; keep the stock style in
        // sync for the one case still delegated to it: the collapsed strip.
        skin.set_panel_style(PanelStyle::TabBar, cx);
        let weak_dock_area = dock_area.downgrade();
        globals::set_dock_area(cx, weak_dock_area.clone());

        // The center holds live workspaces, which are session state — never
        // restored from disk. Whatever the saved layout put there is replaced
        // by the home tab; tool docks stay as restored. The home is built
        // *before* the layout load/reset so a reset re-centers this same
        // tracked entity instead of spawning an unregistered replacement.
        let keys = Rc::new(RefCell::new(HashMap::new()));
        let home = cx.new(|cx| ArchiveWorkspace::home(cx));
        let home_id = home.entity_id();
        keys.borrow_mut().insert(home_id, String::new());
        globals::register_workspace(cx, home_id.as_u64(), home.downgrade());
        let window_handle = window.window_handle();
        home.update(cx, |home, _| home.set_window(window_handle));

        match Self::load_layout(dock_area.clone(), window, cx) {

            Ok(true) => {}
            // No saved layout yet (fresh install): build the default
            // quietly — this is the normal first-run path, not an error.
            Ok(false) => {
                Self::reset_default_layout(weak_dock_area.clone(), &home, window, cx);
            }
            Err(err) => {
                eprintln!("load layout error: {err:?}");
                Self::reset_default_layout(weak_dock_area.clone(), &home, window, cx);
            }
        }

        dock_area.update(cx, |area, cx| {
            let center = DockLayout::tabs()
                .panel_view(panel_handle(home.clone()), cx)
                .active_index(0);
            area.set_center(center, window, cx);
        });

        cx.subscribe_in(
            &dock_area,
            window,
            |this, dock_area, ev: &DockEvent, window, cx| match ev {
                DockEvent::LayoutChanged => {
                    // Drop bookkeeping for panels the dock already removed.
                    this.prune(window, cx);
                    // Refuse cross-zone moves before persisting the layout.
                    this.enforce_zones(window, cx);
                    this.save_layout(dock_area, window, cx);
                }
                DockEvent::DragDrop { .. } => {}
            },
        )
            .detach();

        cx.on_app_quit({
            let dock_area = dock_area.clone();
            move |_, cx| {
                let state = dock_area.read(cx).dump(cx);
                cx.background_executor().spawn(async move {
                    let _ = Self::save_state(&state);
                })
            }
        })
            .detach();

        let adapter = WorkspaceAdapter { keys: keys.clone() };
        let workspaces = HashMap::from([(home_id, home.clone())]);
        let core = Core::new(home_id, true);
        let focus_handle = cx.focus_handle();
        let home_observer = cx.observe(&home, |_, _, cx| cx.notify());
        let mut this = Self {
            focus_handle: focus_handle.clone(),
            dock_area,
            dock_skin: skin,
            core,
            adapter,
            workspaces,
            home,
            last_layout_state: None,
            _save_layout_task: None,
            _workspace_observers: vec![home_observer],
        };

        // Actions (Ctrl+O, tab close, …) bubble from the focused element.
        // Seeding the window's focus with the root handle keeps the action
        // handlers on the root div reachable before any panel takes focus.
        window.focus(&focus_handle, cx);
        let self_entity = cx.entity();
        globals::set_host(cx, self_entity.downgrade());
        globals::set_host_window(cx, window.window_handle());

        // Archives requested on the command line open into tabs now.
        for path in take_pending_open(cx) {
            this.open_archive(path, window, cx);
        }
        this
    }

    /// Opens an archive into a new tab, or activates the tab that already
    /// holds it. Duplicate detection keys on the lowercased canonical path.
        pub fn open_archive(&mut self, path: PathBuf, window: &mut Window, cx: &mut Context<Self>) {
        let canonical = dunce::canonicalize(&path).unwrap_or_else(|_| path.clone());
        let key = canonical.to_string_lossy().to_lowercase();

        let existing = self
            .adapter
            .keys
            .borrow()
            .iter()
            .find_map(|(id, existing_key)| (existing_key == &key).then_some(*id));
        if let Some(existing) = existing {
            self.core.activate(existing, None, &self.adapter);
            window.push_notification(
                format!("Already open: {}", canonical.display()),
                cx,
            );
            cx.notify();
            return;
        }

        let entity = ArchiveWorkspace::open_archive(canonical, window, cx);
        let id = entity.entity_id();
        self.adapter.keys.borrow_mut().insert(id, key);
        globals::register_workspace(cx, id.as_u64(), entity.downgrade());
        self.workspaces.insert(id, entity.clone());
        self._workspace_observers
            .push(cx.observe(&entity, |_, _, cx| cx.notify()));
        self.dock_area.update(cx, |area, cx| {
            // Hand the dock the presentation handle, so the tab draws the
            // panel's `title` (archive name + dirty dot) instead of the
            // bare `panel_name`.
            area.add_panel_view(
                panel_handle(entity),
                DockPlacement::Center,
                None,
                window,
                cx,
            );
        });
        self.core.activate(id, None, &self.adapter);
        cx.notify();
    }

    /// Drains container events; nothing downstream consumes them yet, but the
    /// drain is what marks state as changed for the render cache.
    fn after_mutation(&mut self, cx: &mut Context<Self>) {
        let _events = self.core.take_events();
        cx.notify();
    }

    /// Forgets workspaces whose panel the dock removed (tab close). Their
    /// sessions are dropped — deleting the temp work dir — and the container
    /// is repaired with the same three-phase removal the core prescribes.
    fn prune(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let live: std::collections::HashSet<u64> = self
            .dock_area
            .read(cx)
            .layout(DockPlacement::Center)
            .map(|tree| {
                tree.panels()
                    .map(|panel| panel.as_u64())
                    .collect()
            })
            .unwrap_or_default();

        let dead: Vec<EntityId> = self
            .workspaces
            .keys()
            .filter(|id| !live.contains(&(*id).as_u64()))
            .copied()
            .collect();
        if dead.is_empty() {
            return;
        }

        for target in dead {
            if let Some(entity) = self.workspaces.get(&target) {
                entity.update(cx, |workspace, cx| workspace.cleanup(cx));
            }
            self.workspaces.remove(&target);
            self.adapter.keys.borrow_mut().remove(&target);
            globals::unregister_workspace(cx, target.as_u64());

            // Any surviving unclosable home tab serves as the replacement;
            // it always exists because the home tab can never be closed.
            let spare = self
                .workspaces
                .iter()
                .find(|(id, entity)| {
                    entity.read(cx).session().is_none() && **id != target
                })
                .map(|(id, _)| *id);
            let mut core = std::mem::replace(
                &mut self.core,
                Core::new(spare.unwrap_or(target), true),
            );
            let Some(session) =
                core.begin_removal(vec![target], RemovalIntent::CloseProject, &self.adapter)
            else {
                self.core = core;
                continue;
            };
            let outcome =
                session.commit(&mut core, &[true], &self.adapter, || {
                    spare.expect("a home workspace exists as removal fallback")
                });
            self.core = core;
            let _ = outcome;
        }
        self.after_mutation(cx);
    }

    fn save_layout(
        &mut self,
        dock_area: &Entity<DockArea>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let dock_area = dock_area.clone();
        self._save_layout_task = Some(cx.spawn_in(window, async move |workspace, window| {
            window
                .background_executor()
                .timer(Duration::from_secs(10))
                .await;

            _ = workspace.update_in(window, move |this, _, cx| {
                let dock_area = dock_area.read(cx);
                let state = dock_area.dump(cx);

                let last_layout_state = this.last_layout_state.clone();
                if Some(&state) == last_layout_state.as_ref() {
                    return;
                }

                if let Err(err) = Self::save_state(&state) {
                    eprintln!("save layout error: {err}");
                }
                this.last_layout_state = Some(state);
            });
        }));
    }

    /// Roll back any panel sitting in a zone its kind does not belong to.
    /// Runs on every `LayoutChanged`; a legal layout makes it a no-op, so the
    /// revert's own `LayoutChanged` event does not loop.
    fn enforce_zones(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let misplaced = self.dock_area.update(cx, |area, cx| {
            let mut misplaced = Vec::new();
            for placement in [
                DockPlacement::Center,
                DockPlacement::Left,
                DockPlacement::Bottom,
            ] {
                let Some(zone) = zone_of_placement(placement) else {
                    continue;
                };
                let Some(tree) = area.layout(placement) else {
                    continue;
                };
                for panel_id in tree.panels() {
                    let home = area
                        .panel(panel_id)
                        .map(|panel| panel.panel_name(cx))
                        .and_then(zone_of);
                    if let Some(home) = home.filter(|home| *home != zone) {
                        misplaced.push((panel_id, home));
                    }
                }
            }
            misplaced
        });

        if misplaced.is_empty() {
            return;
        }

        let mut reverted: Vec<&'static str> = Vec::new();
        self.dock_area.update(cx, |area, cx| {
            for (panel_id, home) in misplaced {
                let name = area
                    .panel(panel_id)
                    .map(|panel| panel.panel_name(cx))
                    .unwrap_or("");
                let Some(target) = home_target(area, home) else {
                    continue;
                };
                area.move_panel(panel_id, target, window, cx);
                println!("zone violation: {name} sent back to its home zone");
                reverted.push(name);
            }
        });

        if !reverted.is_empty() {
            window.push_notification(
                format!("{} cannot live in this zone", reverted.join(", ")),
                cx,
            );
        }
    }

    fn save_state(state: &DockAreaState) -> std::io::Result<()> {
        let json = serde_json::to_string_pretty(state)?;
        let file = state_file();
        if let Some(parent) = file.parent() {
            std::fs::create_dir_all(parent)?;
        }
        std::fs::write(file, json)?;
        Ok(())
    }

    /// Restores the saved dock layout, if any. Returns `Ok(false)` when no
    /// layout file exists yet (a fresh install is not an error — the caller
    /// just builds the default layout).
    fn load_layout(
        dock_area: Entity<DockArea>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> anyhow::Result<bool> {
        let file = state_file();
        if !file.exists() {
            return Ok(false);
        }
        let json = std::fs::read_to_string(file)?;
        let state = serde_json::from_str::<DockAreaState>(&json)?;

        // Bump DOCK_AREA_VERSION when the default layout changes; offer the
        // user a reset instead of silently restoring an outdated layout.
        if state.version != Some(DOCK_AREA_VERSION) {
            let answer = window.prompt(
                PromptLevel::Info,
                "The default layout has been updated.\n\
                Do you want to reset the layout to default?",
                None,
                &["Yes", "No"],
                cx,
            );

            let weak_dock_area = dock_area.downgrade();
            cx.spawn_in(window, async move |this, window| {
                if answer.await == Ok(0) {
                    _ = this.update_in(window, |this, window, cx| {
                        // Re-center the tracked home, not a fresh orphan.
                        let home = this.home.clone();
                        Self::reset_default_layout(weak_dock_area, &home, window, cx);
                    });
                }
            })
                .detach();
        }

        dock_area.update(cx, |dock_area, cx| {
            dock_area.load(state, window, cx).context("load layout")?;
            for placement in [DockPlacement::Left, DockPlacement::Bottom] {
                dock_area.set_dock_collapsible(placement, true, window, cx);
            }

            Ok::<(), anyhow::Error>(())
        })?;
        Ok(true)
    }

    fn reset_default_layout(
        dock_area: WeakEntity<DockArea>,
        home: &Entity<ArchiveWorkspace>,
        window: &mut Window,
        cx: &mut App,
    ) {
        // Panels go in through `panel_handle` — that carries the presentation
        // handle, so tabs draw the panel's `title` and not its `panel_name`.
        // `home` is the already-tracked retained workspace, so the reset never
        // orphans a registered home or leaves an untracked one in the center.
        let center = DockLayout::tabs()
            .panel_view(panel_handle(home.clone()), cx)
            .active_index(0);

        // The left dock holds its own tab group. The Comment tab only shows
        // for archives that carry a comment (`Panel::visible`).
        let left = DockLayout::tabs()
            .panel_view(panel_handle(panels::FilesPanel::new(cx)), cx)
            .panel_view(panel_handle(panels::CommentPanel::new(cx)), cx);

        let bottom = DockLayout::tabs().panel_view(panel_handle(panels::PreviewPanel::new(cx)), cx);

        _ = dock_area.update(cx, |view, cx| {
            view.set_center(center, window, cx);
            for (placement, layout, size) in [
                (DockPlacement::Left, left, px(240.)),
                (DockPlacement::Bottom, bottom, px(180.)),
            ] {
                view.set_dock(placement, layout, window, cx);
                view.set_dock_size(placement, size, window, cx);
            }

            let _ = Self::save_state(&view.dump(cx));
        });
    }
}

impl MultiWorkspace {
    /// The archive workspace whose document is on screen: the center dock's
    /// active tab. The window-level toolbar and status line follow it, so
    /// their content switches with the active document's type.
    fn active_center_workspace(&self, cx: &App) -> Option<Entity<ArchiveWorkspace>> {
        let area = self.dock_area.read(cx);
        let tree = area.layout(DockPlacement::Center)?;
        for node_id in tree.node_ids() {
            let Some(node) = tree.find_node(node_id) else {
                continue;
            };
            let PaneRef::Tabs { panels, active_ix } = node.kind() else {
                continue;
            };
            let Some(panel_id) = panels.get(active_ix).copied() else {
                continue;
            };
            let Some(panel) = area.panel(panel_id) else {
                continue;
            };
            if panel.panel_name(cx) != "explorer" {
                return None;
            }
            return cx
                .try_global::<globals::WorkspaceRegistry>()
                .and_then(|registry| registry.get(panel_id.as_u64()))
                .and_then(|workspace| workspace.upgrade());
        }
        None
    }

    /// Runs `f` against the active archive tab, if the center shows one.
    /// The forwarding point for the document actions registered in render.
    fn with_active_document(
        &self,
        cx: &mut App,
        f: impl FnOnce(&mut ArchiveWorkspace, &mut Context<ArchiveWorkspace>),
    ) {
        if let Some(workspace) = self.active_center_workspace(cx) {
            workspace.update(cx, f);
        }
    }
}

/// Live inputs of the new-archive (folder mode) dialog.
struct NewArchiveDialogState {
    source: Entity<InputState>,
    target: Entity<InputState>,
    password: Entity<InputState>,
    format: task::FormatSpec,
    encrypt_headers: bool,
}

impl NewArchiveDialogState {
    fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        Self {
            source: cx.new(|cx| {
                InputState::new(window, cx).placeholder("Folder to compress")
            }),
            target: cx.new(|cx| {
                InputState::new(window, cx).placeholder("Archive path (.7z / .zip)")
            }),
            password: cx.new(|cx| {
                InputState::new(window, cx)
                    .placeholder("Password (optional)")
                    .masked(true)
            }),
            format: task::FormatSpec::SevenZip,
            encrypt_headers: false,
        }
    }
}

/// Folder picker for the new-archive dialog's source field. Async rfd only:
/// the synchronous API re-enters the message loop under an App borrow.
fn pick_source_folder(
    state: Entity<NewArchiveDialogState>,
    window: AnyWindowHandle,
    cx: &mut App,
) {
    cx.spawn(async move |cx| {
        let Some(picked) = rfd::AsyncFileDialog::new()
            .set_title("Folder to compress")
            .pick_folder()
            .await
        else {
            return;
        };
        let path = picked.path().to_string_lossy().into_owned();
        let _ = window.update(cx, |_, window, cx| {
            state.update(cx, |state, cx| {
                state.source.update(cx, |input, cx| {
                    input.set_value(path, window, cx);
                });
            });
        });
    })
    .detach();
}

/// The app menu at the right end of the built-in title bar. Items carry the
/// shared action vocabulary, so keybindings and handlers stay in one place.
fn app_menu_button() -> impl IntoElement {
    Button::new("app-menu")
        .ghost()
        .xsmall()
        .icon(IconName::Menu)
        .tooltip("Menu")
        .dropdown_menu_with_anchor(Anchor::TopRight, |menu, _, _| {
            let menu = menu.menu(
                "Open Archive…",
                Box::new(app_action::OpenArchiveDialog),
            );
            let menu = menu
                .menu(
                    "New Archive…",
                    Box::new(app_action::NewArchiveDialog),
                )
                .menu(
                    "New Workspace",
                    Box::new(app_action::NewWorkspaceDialog) as Box<dyn gpui::Action>,
                )
                .menu(
                    "Open Workspace Record…",
                    Box::new(app_action::OpenWorkspaceRecord) as Box<dyn gpui::Action>,
                );
            #[cfg(debug_assertions)]
            let menu = menu.menu("Developer Tools", Box::new(app_action::ToggleDevTools));
            menu.menu("Settings", Box::new(app_action::ToggleSettings))
                .separator()
                .item(PopupMenuItem::new("Quit").on_click(|_, _, cx| cx.quit()))
        })
}

impl Focusable for MultiWorkspace {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl Render for MultiWorkspace {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let sheet_layer = Root::render_sheet_layer(window, cx);
        let dialog_layer = Root::render_dialog_layer(window, cx);
        let notification_layer = Root::render_notification_layer(window, cx);

        // The toolbar follows the document on screen: the active center
        // tab's workspace draws it. `None` (home tab, settings, diff, …)
        // means no row at all — the dock simply moves up.
        let toolbar = self
            .active_center_workspace(cx)
            .map(|workspace| {
                workspace.update(cx, |workspace, cx| workspace.render_toolbar(window, cx))
            })
            .flatten();

        div()
            .id("story-workspace")
            .track_focus(&self.focus_handle)
            // Window-level commands.
            .on_action(cx.listener(Self::on_open_archive))
            .on_action(cx.listener(Self::on_open_archive_dialog))
            .on_action(cx.listener(Self::on_toggle_dev_tools))
            .on_action(cx.listener(Self::on_toggle_settings))
            .on_action(cx.listener(Self::on_new_archive_dialog))
            .on_action(cx.listener(Self::on_new_workspace_dialog))
            .on_action(cx.listener(Self::on_open_workspace_record))
            // Document commands, forwarded to the active archive tab. They
            // are registered here rather than on the document: the
            // window-shell toolbar is a sibling of the dock, so with focus
            // on a toolbar button the bubble never passes through the
            // document's div. Registering at the root gives the keyboard
            // path (focus inside the table) and the toolbar path one
            // handler set.
            .on_action(cx.listener(|this, _: &app_action::ExtractSelected, window, cx| {
                this.with_active_document(cx, |ws, cx| ws.extract_selected(window, cx))
            }))
            .on_action(cx.listener(|this, _: &app_action::AddFiles, _, cx| {
                this.with_active_document(cx, |ws, cx| ws.add_files(cx))
            }))
            .on_action(cx.listener(|this, _: &app_action::RenameEntry, window, cx| {
                this.with_active_document(cx, |ws, cx| ws.rename_selected_in(window, cx))
            }))
            .on_action(cx.listener(|this, _: &app_action::DeleteSelected, _, cx| {
                this.with_active_document(cx, |ws, cx| ws.delete_selected(cx))
            }))
            .on_action(cx.listener(|this, _: &app_action::TestActiveArchive, _, cx| {
                this.with_active_document(cx, |ws, cx| ws.test_archive(cx))
            }))
            .on_action(cx.listener(|this, _: &app_action::NavigateUp, _, cx| {
                this.with_active_document(cx, |ws, cx| ws.navigate_up(cx))
            }))
            .on_action(cx.listener(|this, _: &app_action::OpenSelected, _, cx| {
                this.with_active_document(cx, |ws, cx| ws.open_selected(cx))
            }))
            .on_action(cx.listener(|this, _: &app_action::SelectAllEntries, _, cx| {
                this.with_active_document(cx, |ws, cx| ws.select_all_entries(cx))
            }))
            .on_action(cx.listener(|this, _: &app_action::ToggleChanges, _, cx| {
                this.with_active_document(cx, |ws, cx| ws.toggle_changes(cx))
            }))
            .on_action(cx.listener(|this, _: &app_action::DiffWithBase, window, cx| {
                this.with_active_document(cx, |ws, cx| ws.open_diff_panel(window, cx))
            }))
            .on_action(cx.listener(|this, _: &app_action::DiffWorkspaces, window, cx| {
                this.with_active_document(cx, |ws, cx| ws.compare_with(window, cx))
            }))
            .on_action(cx.listener(|this, _: &app_action::ShowProperties, window, cx| {
                this.with_active_document(cx, |ws, cx| ws.show_properties(window, cx))
            }))
            .on_action(cx.listener(|this, _: &app_action::CopySelectedPaths, _, cx| {
                this.with_active_document(cx, |ws, cx| ws.copy_selected_paths(cx))
            }))
            .on_action(cx.listener(|this, _: &app_action::ChecksumSelected, _, cx| {
                this.with_active_document(cx, |ws, cx| ws.checksum_selected(cx))
            }))
            .on_action(cx.listener(|this, _: &app_action::CommitStaged, window, cx| {
                this.with_active_document(cx, |ws, cx| ws.commit_or_export(window, cx))
            }))
            .on_action(cx.listener(|this, _: &app_action::DiscardUnstaged, _, cx| {
                this.with_active_document(cx, |ws, cx| ws.discard(cx))
            }))
            .on_action(cx.listener(|this, _: &app_action::ExportWorkspace, window, cx| {
                this.with_active_document(cx, |ws, cx| ws.open_export_dialog(window, cx))
            }))
            .on_action(cx.listener(|this, _: &app_action::SaveEditRecord, window, cx| {
                this.with_active_document(cx, |ws, cx| ws.save_edit_record(window, cx))
            }))
            .on_action(cx.listener(|this, _: &app_action::EnterPassword, window, cx| {
                this.with_active_document(cx, |ws, cx| ws.enter_password(window, cx))
            }))
            .relative()
            .size_full()
            .flex()
            .flex_col()
            .child(
                TitleBar::new().child(
                    h_flex()
                        .flex_1()
                        .h_full()
                        .justify_end()
                        .pr_2()
                        .child(app_menu_button()),
                ),
            )
            .when_some(toolbar, |this, toolbar| this.child(toolbar))
            .child(div().flex_1().min_h_0().child(self.dock_area.clone()))
            .child({
                // The merged status bar: the left half shows the focused
                // workspace's status line (message / selection summary), the
                // right half holds the dock visibility toggles.
                let status = self
                    .active_center_workspace(cx)
                    .map(|workspace| workspace.read(cx).status_line(cx));
                let (muted, primary) = (cx.theme().muted_foreground, cx.theme().primary);
                let mut bar = StatusBar::new();
                if let Some((line, emphasized)) = status {
                    bar = bar.left(
                        div()
                            .flex()
                            .items_center()
                            .gap_2()
                            .min_w(px(0.0))
                            .truncate()
                            .text_xs()
                            .text_color(if emphasized {
                                cx.theme().foreground
                            } else {
                                muted
                            })
                            .when(emphasized, |el| {
                                el.child(
                                    div()
                                        .w(px(6.0))
                                        .h(px(6.0))
                                        .rounded_full()
                                        .flex_shrink_0()
                                        .bg(primary),
                                )
                            })
                            .child(line),
                    );
                }
                bar.right(
                    Button::new("toggle-left-dock")
                        .ghost()
                        .xsmall()
                        .icon(IconName::PanelLeft)
                        .tooltip("Toggle Left Dock")
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.dock_area.update(cx, |area, cx| {
                                area.toggle_dock(DockPlacement::Left, window, cx);
                            });
                        })),
                )
                .right(
                    Button::new("toggle-bottom-dock")
                        .ghost()
                        .xsmall()
                        .icon(IconName::PanelBottom)
                        .tooltip("Toggle Bottom Dock")
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.dock_area.update(cx, |area, cx| {
                                area.toggle_dock(DockPlacement::Bottom, window, cx);
                            });
                        })),
                )
                .right(
                    Button::new("toggle-right-dock")
                        .ghost()
                        .xsmall()
                        .icon(IconName::PanelRight)
                        .tooltip("Toggle Right Dock")
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.dock_area.update(cx, |area, cx| {
                                area.toggle_dock(DockPlacement::Right, window, cx);
                            });
                        })),
                )
            })
            .children(sheet_layer)
            .children(dialog_layer)
            .children(notification_layer)
    }
}

// The chrome-arbitration cell is part of the core's contract; kept within
// reach for the panels that will ask whether they own the window chrome.
#[allow(dead_code)]
fn _chrome_contract(core: &Core<WorkspaceAdapter>) -> Rc<Cell<Option<EntityId>>> {
    core.active_cell()
}
