//! One OS window hosting any number of [`Workspace`]s, switched by the top
//! workspace tab bar.
//!
//! The container lifecycle is ported from Zed's `multi_workspace.rs` (the
//! single-window-multi-workspace fork): the `HeldWorkspace` rows with
//! `pinned`/`activated_at`, the shared `active_workspace_id` cell that
//! arbitrates which workspace owns the window chrome, and the
//! `add`/`activate`/`detach` lifecycle. Two deliberate deviations:
//!
//! - The fork's sidebar + project groups become the business tab bar (one
//!   workspace per opened archive, plus the always-pinned Home), so group
//!   bookkeeping has no counterpart here.
//! - The fork serializes container state on every switch; persistence is
//!   deferred, and [`MultiWorkspace::serialize`] is the documented no-op
//!   hook where those calls land.

use std::{cell::Cell, path::PathBuf, rc::Rc};

use gpui::{
    div, px, App, Context, Entity, EntityId, EventEmitter, FocusHandle, Focusable,
    InteractiveElement as _, IntoElement, ParentElement as _, Render, ScrollHandle,
    StatefulInteractiveElement as _, Styled as _, Subscription, Task, TaskExt as _, WeakEntity,
    Window, WindowId,
};
use gpui_kit::component::{
    h_flex,
    tab::{Tab, TabBar},
    theme::ActiveTheme,
    Colorize as _, Icon, IconName, Selectable,
};
use gpui_workspace::Workspace;

use crate::{actions, open, placeholder, AppState};
use settings::WindowingMode;

pub enum MultiWorkspaceEvent {
    ActiveWorkspaceChanged {
        source_workspace: Option<WeakEntity<Workspace>>,
    },
    WorkspaceAdded(Entity<Workspace>),
    WorkspaceRemoved(EntityId),
}

impl EventEmitter<MultiWorkspaceEvent> for MultiWorkspace {}

/// One row per workspace held by this window. The displayed workspace is
/// always one of these rows. `pinned` records whether the workspace survives
/// being navigated away from (Home is pinned for the window's whole life);
/// `activated_at` records when it was last displayed.
struct HeldWorkspace {
    workspace: Entity<Workspace>,
    pinned: bool,
    activated_at: Option<u64>,
}

pub struct MultiWorkspace {
    window_id: WindowId,
    held: Vec<HeldWorkspace>,
    /// The workspace this container was created around. It anchors the
    /// window: unclosable as a tab (close the window instead), and — for a
    /// Home window — the blank page the business keeps around.
    home_id: EntityId,
    /// Source of truth for which workspace is presented in this window,
    /// shared with each member `Workspace` so they can tell whether they own
    /// the platform window's title and edited indicator. This only exists to
    /// prevent Workspaces from having to read their parent MultiWorkspace to
    /// check chrome ownership, as that might cause a double lease. Kept in
    /// sync with the displayed row. (Zed fork, workspace.rs:1646.)
    active_workspace_id: Rc<Cell<EntityId>>,
    tab_bar_scroll: ScrollHandle,
    _serialize_task: Option<Task<()>>,
    _subscriptions: Vec<Subscription>,
}

impl Focusable for MultiWorkspace {
    fn focus_handle(&self, cx: &App) -> FocusHandle {
        self.workspace().focus_handle(cx)
    }
}

impl MultiWorkspace {
    /// Creates the window's container around its first workspace — the
    /// pinned Home. The only entry point for a new window's view tree;
    /// `open.rs` builds every window through it.
    pub fn new(workspace: Entity<Workspace>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let weak_self = cx.weak_entity();
        let active_workspace_id = Rc::new(Cell::new(workspace.entity_id()));
        workspace.update(cx, |workspace, _| {
            workspace.set_active_workspace_id(active_workspace_id.clone());
        });

        // Self-register with the window↔container store, and drop the row on
        // release; `detach_workspace` unregisters removed workspaces eagerly.
        let window_handle = window.window_handle();
        AppState::global(cx).workspace_store.update(cx, |store, _| {
            store.insert(window_handle, weak_self.clone());
        });
        let release_subscription = cx.on_release(move |this, cx| {
            AppState::global(cx).workspace_store.update(cx, |store, _| {
                store.remove_window(&window_handle);
            });
            if let Some(task) = this._serialize_task.take() {
                task.detach();
            }
        });

        Self {
            window_id: window.window_handle().window_id(),
            home_id: workspace.entity_id(),
            held: vec![HeldWorkspace {
                workspace,
                pinned: true,
                activated_at: Some(0),
            }],
            active_workspace_id,
            tab_bar_scroll: ScrollHandle::new(),
            _serialize_task: None,
            _subscriptions: vec![release_subscription],
        }
    }

    /// The window this container lives in.
    pub fn window_id(&self) -> WindowId {
        self.window_id
    }

    /// The displayed workspace.
    pub fn workspace(&self) -> &Entity<Workspace> {
        &self.held[self.displayed_index()].workspace
    }

    /// Every workspace held by this window, in tab order.
    pub fn workspaces(&self) -> impl Iterator<Item = &Entity<Workspace>> {
        self.held.iter().map(|held| &held.workspace)
    }

    /// Whether single-window multi-workspace retention is on — the Zed fork's
    /// `multi_workspace_enabled`, driven by the windowing-mode setting: in
    /// multi-window mode a window only ever holds its one workspace.
    fn multi_workspace_enabled(&self, cx: &App) -> bool {
        settings::global(cx).windowing_mode == WindowingMode::SingleWindow
    }

    /// Adds a workspace to this window as persistent without changing which
    /// workspace is active. Unlike [`Self::activate`], this keeps the current
    /// display. (Port of the fork's `add`, minus group bookkeeping.)
    pub fn add(&mut self, workspace: Entity<Workspace>, window: &Window, cx: &mut Context<Self>) {
        if self.is_workspace_retained(&workspace) {
            return;
        }
        let index = self.hold(workspace, window, cx);
        self.pin(index, cx);
        cx.notify();
    }

    /// Ensures the workspace is in the multi-workspace and makes it the
    /// displayed one. (Port of the fork's `activate`.)
    pub fn activate(
        &mut self,
        workspace: Entity<Workspace>,
        source_workspace: Option<WeakEntity<Workspace>>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.workspace() == &workspace {
            self.focus_active_workspace(window, cx);
            return;
        }

        let old_active_workspace = self.workspace().clone();
        let old_active_was_retained = self.active_workspace_is_retained();
        let should_retain_workspaces = self.multi_workspace_enabled(cx);

        if should_retain_workspaces && !old_active_was_retained {
            let index = self.hold(old_active_workspace.clone(), window, cx);
            self.pin(index, cx);
        }

        let displayed = self.hold(workspace.clone(), window, cx);
        if should_retain_workspaces {
            self.pin(displayed, cx);
        }

        // Publish the new active workspace before anyone reads the shared
        // cell to decide who owns the window chrome.
        self.active_workspace_id.set(workspace.entity_id());

        let stamp = self.next_activation_stamp();
        self.held[displayed].activated_at = Some(stamp);

        if !should_retain_workspaces && !old_active_was_retained {
            self.detach_workspace(&old_active_workspace, cx);
        }

        // The platform window is shared across all workspaces in this window.
        // The previously-active workspace left the title reflecting its own
        // state, so re-apply it from the newly-active workspace (which is now
        // the chrome owner per `owns_chrome`).
        self.refresh_window_chrome(window, cx);

        cx.emit(MultiWorkspaceEvent::ActiveWorkspaceChanged { source_workspace });
        self.serialize(cx);
        self.focus_active_workspace(window, cx);
        cx.notify();
    }

    /// Promotes the currently displayed workspace to persistent if it is
    /// transient, so it survives navigating away. (Port of the fork's
    /// `retain_active_workspace`.)
    pub fn retain_active_workspace(&mut self, cx: &mut Context<Self>) {
        let index = self.displayed_index();
        if self.held[index].pinned {
            return;
        }
        self.pin(index, cx);
        self.serialize(cx);
        cx.notify();
    }

    /// Closes a workspace tab: detaches it and, if it was displayed,
    /// re-points the window at the next most recently displayed row first —
    /// `detach_workspace` asserts the displayed row is re-pointed before it
    /// goes away. The window's anchoring workspace and a window's last
    /// remaining workspace are not closable (close the window instead).
    pub fn close_workspace(
        &mut self,
        workspace: &Entity<Workspace>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(index) = self.held_index(workspace) else {
            return;
        };
        if self.held.len() <= 1 || workspace.entity_id() == self.home_id {
            return;
        }

        let was_displayed = index == self.displayed_index();
        if was_displayed {
            let successor_index = self
                .held
                .iter()
                .enumerate()
                .filter(|&(ix, _)| ix != index)
                .max_by_key(|&(_, held)| held.activated_at)
                .expect("close is guarded against removing the last row")
                .0;
            let stamp = self.next_activation_stamp();
            self.held[successor_index].activated_at = Some(stamp);
            self.active_workspace_id
                .set(self.held[successor_index].workspace.entity_id());
        }

        self.detach_workspace(workspace, cx);

        if was_displayed {
            self.refresh_window_chrome(window, cx);
            cx.emit(MultiWorkspaceEvent::ActiveWorkspaceChanged {
                source_workspace: None,
            });
            self.focus_active_workspace(window, cx);
        }

        self.serialize(cx);
        cx.notify();
    }

    /// Opens the workspace in its own window and closes the tab here — the
    /// business "drag a tab out" gesture. Zed's `MoveProjectToNewWindow`
    /// likewise re-opens by location rather than transplanting the entity,
    /// which would strand the workspace's window-scoped subscriptions.
    pub fn move_workspace_to_new_window(
        &mut self,
        workspace: &Entity<Workspace>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(location) = placeholder::workspace_location(workspace, cx) else {
            return;
        };
        if self.held_index(workspace).is_none() {
            return;
        }
        self.close_workspace(workspace, window, cx);
        open::open_paths(
            &[location],
            AppState::global(cx),
            open::OpenOptions {
                open_mode: open::OpenMode::NewWindow,
                ..Default::default()
            },
            cx,
        )
        .detach_and_log_err(cx);
    }

    pub fn activate_next_workspace(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let next = (self.displayed_index() + 1) % self.held.len();
        let workspace = self.held[next].workspace.clone();
        self.activate(workspace, None, window, cx);
    }

    pub fn activate_previous_workspace(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let previous = (self.displayed_index() + self.held.len() - 1) % self.held.len();
        let workspace = self.held[previous].workspace.clone();
        self.activate(workspace, None, window, cx);
    }

    pub fn focus_active_workspace(&self, window: &mut Window, cx: &mut App) {
        let focus_handle = self.workspace().focus_handle(cx);
        window.focus(&focus_handle, cx);
    }

    /// Re-applies the platform window title from the displayed workspace.
    /// The gpui-kit `Root` shell owns overlays, so chrome is just the title.
    fn refresh_window_chrome(&self, window: &mut Window, cx: &App) {
        let title = placeholder::workspace_title(self.workspace(), cx);
        let title = if title.as_ref() == app_constants::APP_NAME {
            app_constants::APP_NAME.to_string()
        } else {
            format!("{} — {}", title, app_constants::APP_NAME)
        };
        window.set_window_title(&title);
    }

    fn next_activation_stamp(&self) -> u64 {
        self.held
            .iter()
            .filter_map(|held| held.activated_at)
            .max()
            .map_or(0, |max| max + 1)
    }

    // ----------------------------------------------------------------------
    // Action dispatch. Focus lives inside the displayed gpui Workspace, so
    // these handlers sit on the container's root div and catch the actions
    // on their way up.
    // ----------------------------------------------------------------------

    fn on_new_window(&mut self, _: &actions::NewWindow, _: &mut Window, cx: &mut Context<Self>) {
        open::open_new(
            Default::default(),
            AppState::global(cx),
            cx,
            |workspace, window, cx| placeholder::add_home(workspace, window, cx),
        )
        .detach_and_log_err(cx);
    }

    fn on_close_workspace(
        &mut self,
        _: &actions::CloseWorkspace,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let active = self.workspace().clone();
        self.close_workspace(&active, window, cx);
    }

    fn on_activate_next_workspace(
        &mut self,
        _: &actions::ActivateNextWorkspace,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.activate_next_workspace(window, cx);
    }

    fn on_activate_previous_workspace(
        &mut self,
        _: &actions::ActivatePreviousWorkspace,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.activate_previous_workspace(window, cx);
    }

    fn on_move_workspace_to_new_window(
        &mut self,
        _: &actions::MoveWorkspaceToNewWindow,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let active = self.workspace().clone();
        self.move_workspace_to_new_window(&active, window, cx);
    }

    /// Shows a file dialog and routes the pick through the open flow (the
    /// `Ctrl+O` path; the shell/open-listener sources land on the same flow
    /// in [`open::open_paths`]).
    fn on_open_archive_dialog(
        &mut self,
        _: &app_action::OpenArchiveDialog,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        cx.spawn(async move |this, cx| {
            let Some(picked) = rfd::AsyncFileDialog::new()
                .set_title("Open archive")
                .pick_file()
                .await
            else {
                return;
            };
            let path = PathBuf::from(picked.path().to_path_buf());
            let _ = this.update(cx, |_, cx| {
                open::open_paths(&[path], AppState::global(cx), Default::default(), cx)
                    .detach_and_log_err(cx);
            });
        })
        .detach();
    }

    // ----------------------------------------------------------------------
    // Held-row bookkeeping (ports of the fork's private helpers).
    // ----------------------------------------------------------------------

    fn held_index(&self, workspace: &Entity<Workspace>) -> Option<usize> {
        self.held
            .iter()
            .position(|held| held.workspace == *workspace)
    }

    pub fn is_workspace_retained(&self, workspace: &Entity<Workspace>) -> bool {
        self.held
            .iter()
            .any(|held| held.pinned && held.workspace == *workspace)
    }

    pub fn active_workspace_is_retained(&self) -> bool {
        self.held[self.displayed_index()].pinned
    }

    /// The displayed workspace is the most recently activated row.
    fn displayed_index(&self) -> usize {
        self.held
            .iter()
            .enumerate()
            .max_by_key(|(_, held)| held.activated_at)
            .expect("a window always holds at least one workspace")
            .0
    }

    /// Ensures `workspace` has a row in `held`, and returns the row's index.
    /// The container itself is the store's row (registered in [`Self::new`]);
    /// individual workspaces come and go under it.
    fn hold(
        &mut self,
        workspace: Entity<Workspace>,
        _window: &Window,
        _cx: &mut Context<Self>,
    ) -> usize {
        if let Some(index) = self.held_index(&workspace) {
            return index;
        }
        self.held.push(HeldWorkspace {
            workspace,
            pinned: false,
            activated_at: None,
        });
        self.held.len() - 1
    }

    /// Pins the row so the workspace survives navigating away. No-op if
    /// already pinned. (The fork also files the row under a project group
    /// here; the tab bar has no groups.)
    fn pin(&mut self, index: usize, cx: &mut Context<Self>) {
        if self.held[index].pinned {
            return;
        }
        self.held[index].pinned = true;
        cx.emit(MultiWorkspaceEvent::WorkspaceAdded(
            self.held[index].workspace.clone(),
        ));
    }

    /// Detaches a workspace. The displayed row must be re-pointed before
    /// this is called on it (asserted, as in the fork). The container keeps
    /// its store row; only this workspace goes away.
    fn detach_workspace(&mut self, workspace: &Entity<Workspace>, cx: &mut Context<Self>) {
        if let Some(index) = self.held_index(workspace) {
            assert_ne!(
                index,
                self.displayed_index(),
                "the displayed workspace must be re-pointed before it is detached"
            );
            self.held.remove(index);
        }
        cx.emit(MultiWorkspaceEvent::WorkspaceRemoved(workspace.entity_id()));
    }

    /// Persistence hook. Zed writes the container state to the KVP store
    /// here on every add/activate/close; session persistence is deferred, so
    /// this is where those calls land.
    fn serialize(&mut self, _cx: &mut Context<Self>) {}

    // ----------------------------------------------------------------------
    // Rendering: the workspace tab bar above the displayed workspace.
    // ----------------------------------------------------------------------

    fn render_workspace_tabs(
        &mut self,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let displayed = self.workspace().clone();
        let home_id = self.home_id;
        let tabs = self
            .held
            .iter()
            .enumerate()
            .map(|(ix, held)| {
                let workspace = held.workspace.clone();
                let title = placeholder::workspace_title(&held.workspace, cx);
                let is_displayed = held.workspace == displayed;
                let mut tab = Tab::new()
                    .group("workspace-tab")
                    .label(title)
                    .selected(is_displayed)
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.activate(workspace.clone(), None, window, cx);
                    }));
                if held.workspace.entity_id() != home_id {
                    let close_target = held.workspace.clone();
                    tab = tab.suffix(
                        div()
                            .id(("close-workspace", ix))
                            .p(px(2.0))
                            .rounded_sm()
                            .invisible()
                            .child(Icon::new(IconName::Close).size(px(12.0)))
                            .hover(|this| this.bg(cx.theme().accent.darken(0.1)))
                            .active(|this| this.bg(cx.theme().accent.darken(0.2)))
                            .group_hover("workspace-tab", |this| this.visible())
                            .on_click(cx.listener(move |this, _, window, cx| {
                                this.close_workspace(&close_target, window, cx);
                            }))
                            .into_any_element(),
                    );
                }
                tab
            })
            .collect::<Vec<_>>();

        TabBar::new("workspace-tabs")
            .track_scroll(&self.tab_bar_scroll)
            .children(tabs)
    }
}

impl Render for MultiWorkspace {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .size_full()
            .flex()
            .flex_col()
            // Container-level actions; focus lives inside the displayed
            // workspace, so these catch everything on its way up.
            .on_action(cx.listener(Self::on_new_window))
            .on_action(cx.listener(Self::on_close_workspace))
            .on_action(cx.listener(Self::on_activate_next_workspace))
            .on_action(cx.listener(Self::on_activate_previous_workspace))
            .on_action(cx.listener(Self::on_move_workspace_to_new_window))
            .on_action(cx.listener(Self::on_open_archive_dialog))
            .child(
                h_flex()
                    .flex_none()
                    .child(self.render_workspace_tabs(window, cx)),
            )
            .child(
                div()
                    .flex()
                    .flex_1()
                    .min_h_0()
                    .overflow_hidden()
                    .child(self.workspace().clone()),
            )
    }
}
