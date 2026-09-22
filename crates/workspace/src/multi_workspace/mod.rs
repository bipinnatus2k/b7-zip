mod dialogs;

mod layout;

use crate::document::ArchiveWorkspace;
use crate::globals;
use crate::panels;
use crate::registry::WorkspaceAdapter;
use crate::tab_bar;
use crate::take_pending_open;
use gpui::prelude::FluentBuilder as _;
use gpui::{Anchor, App, AppContext, Context, Entity, EntityId, FocusHandle, Focusable, InteractiveElement, IntoElement, ParentElement, Render, Styled, Task, Window, div, px};
use gpui_kit::component::button::{Button, ButtonVariants};
use gpui_kit::component::dock::{DockArea, DockAreaState, DockEvent, DockLayout, DockPlacement, DockSkin, PaneRef, PanelStyle, panel_handle};
use gpui_kit::component::menu::{DropdownMenu as _, PopupMenuItem};
use gpui_kit::component::status_bar::StatusBar;
use gpui_kit::component::{ActiveTheme, IconName, Root, Sizable, TitleBar, WindowExt, h_flex};
use multi_workspace_core::{Core, RemovalIntent};
use std::cell::Cell;
use std::collections::HashMap;
use std::path::PathBuf;
use std::rc::Rc;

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
impl MultiWorkspace {
    /// Registers panels, keybindings, and the archive globals. Call once at
    /// startup, before any window is opened.
    pub fn init(cx: &mut App) {
        globals::init(cx);
        panels::register_panels(cx);

        // The background-job notification: activating the restore action (or
        // the notification body) brings the host window back up.
        cx.on_system_notification_response(|response, cx| {
            if response.tag == crate::panels::progress_panel::JOB_NOTIFICATION_TAG
                && let Some(window) = globals::host_window(cx)
            {
                let _ = window.update(cx, |_, window, _| window.activate_window());
            }
        });

        // The default keymap lives in one table (crate::keymap) next to the
        // action vocabulary; document commands resolve at this shell's root.
        crate::keymap::install(cx);
    }

    // fn on_open_archive(
    //     &mut self,
    //     action: &app_action::OpenArchive,
    //     window: &mut Window,
    //     cx: &mut Context<Self>,
    // ) {
    //     self.open_archive(action.0.clone(), window, cx);
    // }
    //
    // fn on_open_archive_dialog(
    //     &mut self,
    //     _: &app_action::OpenArchiveDialog,
    //     window: &mut Window,
    //     cx: &mut Context<Self>,
    // ) {
    //     self.open_archive_dialog(window, cx);
    // }
    //
    // /// Opens the developer tools panel. Debug builds only; the on_action
    // /// handler receives the live window, so no stored handles are involved.
    // #[cfg(debug_assertions)]
    // fn on_toggle_dev_tools(
    //     &mut self,
    //     _: &app_action::ToggleDevTools,
    //     window: &mut Window,
    //     cx: &mut Context<Self>,
    // ) {
    //     let panel = cx.new(|cx| crate::panels::devtools_panel::DevToolsPanel::new(cx));
    //     globals::open_center_panel(cx, panel, window);
    // }
    //
    // /// Opens the settings panel.
    // fn on_toggle_settings(
    //     &mut self,
    //     _: &app_action::ToggleSettings,
    //     window: &mut Window,
    //     cx: &mut Context<Self>,
    // ) {
    //     let panel = cx.new(|cx| crate::panels::settings_panel::SettingsPanel::new(window, cx));
    //     globals::open_center_panel(cx, panel, window);
    // }
    //
    // /// Creates a blank workspace-mode document in a new tab.
    // fn on_new_workspace_dialog(
    //     &mut self,
    //     _: &app_action::NewWorkspaceDialog,
    //     window: &mut Window,
    //     cx: &mut Context<Self>,
    // ) {
    //     let entity = ArchiveWorkspace::new_workspace("New Workspace".into(), window, cx);
    //     self.attach_workspace(entity, window, cx);
    // }
    //
    // /// Picks a saved workspace edit record and opens it into a new tab.
    // fn on_open_workspace_record(
    //     &mut self,
    //     _: &app_action::OpenWorkspaceRecord,
    //     _window: &mut Window,
    //     cx: &mut Context<Self>,
    // ) {
    //     cx.spawn(async move |this, cx| {
    //         let Some(picked) = rfd::AsyncFileDialog::new()
    //             .set_title("Open workspace edit record")
    //             .add_filter("Workspace record", &["json"])
    //             .pick_file()
    //             .await
    //         else {
    //             return;
    //         };
    //         let path = picked.path().to_path_buf();
    //         let Some(window) = cx.update(|cx| globals::host_window(cx))
    //         else {
    //             return;
    //         };
    //         let _ = window.update(cx, |_, window, cx| {
    //             let entity = ArchiveWorkspace::open_edit_record(path, window, cx);
    //             let _ = this.update(cx, |this, cx| {
    //                 this.attach_workspace(entity, window, cx);
    //             });
    //         });
    //     })
    //     .detach();
    // }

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
        self.attach(entity, key, window, cx);
    }

    /// The one registration path for a center tab: registry, strong map,
    /// change observation, dock insertion, activation. Every entry point
    /// (open archive, new workspace, open record) funnels through here, so
    /// no bookkeeping step can be forgotten on a new one.
    fn attach(
        &mut self,
        entity: Entity<ArchiveWorkspace>,
        group_key: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let id = entity.entity_id();
        crate::registry::register_workspace(cx, id.as_u64(), entity.downgrade(), group_key);
        self.workspaces.insert(id, entity.clone());
        self._workspace_observers
            .push(cx.observe(&entity, |_, _, cx| cx.notify()));
        self.dock_area.update(cx, |area, cx| {
            area.add_panel_view(panel_handle(entity), DockPlacement::Center, None, window, cx);
        });
        self.core.activate(id, None, &self.adapter);
        cx.notify();
    }

    // /// New-archive dialog (folder mode): pick a folder, name the archive,
    // /// and compress it as one job. The form itself lives in [`dialogs`].
    // fn on_new_archive_dialog(
    //     &mut self,
    //     _: &app_action::NewArchiveDialog,
    //     window: &mut Window,
    //     cx: &mut Context<Self>,
    // ) {
    //     dialogs::open_new_archive(window, cx);
    // }
    //
    // /// Shows the native open dialog and opens the chosen archive.
    // ///
    // /// The dialog runs through rfd's *async* API on a helper thread: the
    // /// synchronous variant re-enters the Win32 message loop while we hold
    // /// the `App` borrow, and any timer task ticking inside that nested loop
    // /// (e.g. a workspace's watcher poll) then hits "RefCell already
    // /// borrowed" and crashes.
    // pub fn open_archive_dialog(&mut self, _window: &mut Window, cx: &mut Context<Self>) {
    //     cx.spawn(async move |_, cx| {
    //         let picked = rfd::AsyncFileDialog::new()
    //             .set_title("Open archive")
    //             .add_filter(
    //                 "Archives",
    //                 &[
    //                     "7z", "zip", "rar", "tar", "gz", "tgz", "bz2", "xz", "zst", "wim", "cab",
    //                     "iso",
    //                 ],
    //             )
    //             .pick_file()
    //             .await;
    //         let Some(handle) = picked else {
    //             return;
    //         };
    //         let path = handle.path().to_path_buf();
    //         let Some((host, window)) = cx.update(|cx| match (globals::host(cx), globals::host_window(cx)) {
    //             (Some(host), Some(window)) => Some((host, window)),
    //             _ => None,
    //         }) else {
    //             return;
    //         };
    //         let _ = window.update(cx, |_, window, cx| {
    //             let _ = host.update(cx, |host, cx| host.open_archive(path, window, cx));
    //         });
    //     })
    //     .detach();
    // }

    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        // Build the area with the application-owned tab bar: the custom
        // renderer wraps the built-in DockSkin and only takes over the tab
        // bar, adding a close button and a right-click menu to every tab.
        // let mut skin = None;
        let dock_area = cx.new(|cx| {
            let built = DockSkin::new(cx);
            let renderer = tab_bar::TabBarSkin::new(built.clone());
            skin = Some(built);
            DockArea::new(
                layout::MAIN_DOCK_AREA.id,
                Some(layout::MAIN_DOCK_AREA.version),
                window,
                cx,
            )
            .with_renderer(renderer)
        });
        // let skin = skin.expect("DockSkin::new ran inside the constructor");
        // The custom tab bar always draws real tabs; keep the stock style in
        // sync for the one case still delegated to it: the collapsed strip.
        // skin.set_panel_style(PanelStyle::TabBar, cx);
        let weak_dock_area = dock_area.downgrade();
        globals::set_dock_area(cx, weak_dock_area.clone());

        // The center holds live workspaces, which are session state — never
        // restored from disk. Whatever the saved layout put there is replaced
        // by the home tab; tool docks stay as restored. The home is built
        // *before* the layout load/reset so a reset re-centers this same
        // tracked entity instead of spawning an unregistered replacement.
        let registry = cx.global::<globals::WorkspaceRegistry>().clone();
        let home = cx.new(|cx| ArchiveWorkspace::home(cx));
        let home_id = home.entity_id();
        crate::registry::register_workspace(cx, home_id.as_u64(), home.downgrade(), String::new());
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
                    // Repaint the shell: the active archive global is
                    // derived from the layout at render time (Phase of the
                    // toolbar/status line), so a tab switch or move must
                    // re-render even when nothing else changed.
                    cx.notify();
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

        let adapter = WorkspaceAdapter::new(registry);
        let workspaces = HashMap::from([(home_id, home.clone())]);
        let core = Core::new(home_id, true);
        let home_observer = cx.observe(&home, |_, _, cx| cx.notify());
        let mut this = Self {
            focus_handle: cx.focus_handle(),
            dock_area,
            dock_skin: Some(
                built
            ),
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
        window.focus(&cx.focus_handle(), cx);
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

        if let Some(existing) = crate::registry::find_by_group_key(cx, &key) {
            self.core.activate(existing, None, &self.adapter);
            window.push_notification(
                format!("Already open: {}", canonical.display()),
                cx,
            );
            cx.notify();
            return;
        }

        let entity = ArchiveWorkspace::open_archive(canonical, window, cx);
        self.attach(entity, key, window, cx);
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
    fn prune(&mut self, _window: &mut Window, cx: &mut Context<Self>) {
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
            crate::registry::unregister_workspace(cx, target.as_u64());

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

        // The active archive is derived from the dock layout here — the
        // single source of truth — and published for the sidebar panels,
        // replacing the old "stamp it during the document's render" trick
        // (a hidden tab never renders, so the stamp went stale whenever a
        // non-document panel took the center). When the center shows no
        // archive (home, settings, …) the last archive stays published, so
        // the sidebar keeps its tree while switching tabs.
        let active = self.active_center_workspace(cx);
        if let Some(workspace) = &active {
            globals::set_active_archive(cx, workspace.downgrade());
        }

        // The toolbar follows the document on screen: the active center
        // tab's workspace draws it. `None` (home tab, settings, diff, …)
        // means no row at all — the dock simply moves up.
        let toolbar = active
            .clone()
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
                let status = active
                    .as_ref()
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
