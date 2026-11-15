//! The per-window shell: assembles the chrome slots — title bar, toolbar row,
//! workspace (tab strip + docks), status bar — in the two window shapes
//! ([`WindowShape`]). The shell also maintains the empty-state semantics:
//! main windows keep a welcome tab when the last tab closes (CONTEXT.md 空态),
//! document windows show the welcome content until their archive loads.

use about_ui::AboutDialog;
use app_services::{AppServices, JobOutcome, JobServiceEvent};
use archive_document::ArchiveDocument;
use ely_core::feedback::{Toast, ToastViewport, Toaster};
use ely_core::primitives::Severity;
use gpui::{
    App, AppContext, Context, Entity, FocusHandle, InteractiveElement, IntoElement,
    ParentElement, Render, Styled, Subscription, Window, div, px, size,
};
use gpui_util::ResultExt;
use new_archive_ui::NewArchiveDialog;
use password::Password;
use settings::SettingsStore;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use ui::traits::windows::{HostedOptions, HostedWindowExt};
use workspace_core::item::ItemHandle;
use workspace_core::pane::Pane;
use workspace_core::status_bar::StatusBar;
use workspace_core::workspace::{Event as WorkspaceEvent, Workspace};
use workspace_core::{ModelHandle, WorkspaceModel, WorkspacePath};
use workspace_zed::SettingsBridge;

use app_action::ToggleSettings;

use crate::components::app_titlebar::{About, AppTitleBar};
use crate::components::jobs_panel::finish_toast;
use crate::components::left_panel::FilesPanel;
use crate::components::preview_panel::PreviewPanel;
use crate::components::settings_panel::SettingsPanel;
use crate::components::status_items::{
    ActiveItemSummary, JobsSegment, LeftDockToggle, RightDockToggle, SettingsButton,
};
use crate::components::toolbar_items::WelcomeToolbarItem;
use crate::components::welcome::WelcomeScreen;
use crate::windowing::WindowShape;

/// The neutral `WorkspaceModel` stand-in for the archive project model; the
/// document layer replaces it with real root/path resolution.
struct ProjectModel();

impl ProjectModel {
    fn new() -> Self {
        ProjectModel()
    }
}

impl WorkspaceModel for ProjectModel {
    fn roots(&self, _cx: &App) -> Vec<u64> {
        vec![]
    }

    fn resolve_abs_path(&self, _abs_path: &Path, _cx: &App) -> Option<WorkspacePath> {
        None
    }
}

/// The window shell. One `AppHost` per window; the window registry
/// ([`crate::windowing`]) tracks the handle alongside its shape.
pub struct AppHost {
    shape: WindowShape,
    /// The ely [`FocusScope`] root: owns Tab/Shift-Tab for the window and
    /// recovers focus onto itself when the focused element leaves the tree.
    root_focus: FocusHandle,
    workspace: Entity<Workspace>,
    title_bar: Entity<AppTitleBar>,
    status_bar: Entity<StatusBar>,
    /// Held so the panel entity outlives any dock re-arrangement; the
    /// status-bar dock buttons read it in the components step.
    _files_panel: Entity<FilesPanel>,
    /// The preview's dock panel; held for the same outlives reason.
    _preview_panel: Entity<PreviewPanel>,
    /// This window's toast stack: the job service's finish events surface
    /// here, so a job outliving its window is still announced.
    toaster: Entity<Toaster>,
    _subscriptions: Vec<Subscription>,
}

impl AppHost {
    pub fn new(
        shape: WindowShape,
        document_path: Option<PathBuf>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let model: Box<dyn ModelHandle> = Box::new(cx.new(|_cx| ProjectModel::new()));

        // Source the pane settings through the assembly settings bridge; fall
        // back to core's neutral default when no store is installed.
        let config = cx
            .try_global::<SettingsBridge>()
            .map(|bridge| bridge.pane_config(cx))
            .unwrap_or_default();

        let workspace = cx.new(|cx| Workspace::new(Some(model), config, window, cx));

        let files_panel = cx.new(|cx| FilesPanel::new(workspace.clone(), cx));
        // The preview is its own dock panel (ADR-0004 DL4): the right dock's
        // first panel — the pipeline is asked only while the dock has it on
        // duty (`Panel::set_active`), the status-bar toggle opens the dock.
        let preview_panel = cx.new(|cx| PreviewPanel::new(workspace.clone(), cx));
        workspace.update(cx, |workspace, cx| {
            workspace.add_panel(files_panel.clone(), window, cx);
            workspace.add_panel(preview_panel.clone(), window, cx);
        });

        // Document windows carry exactly one archive and no strip chrome.
        if shape == WindowShape::Document {
            let pane = workspace.read(cx).active_pane().clone();
            pane.update(cx, |pane, cx| pane.set_should_display_tab_bar(false, cx));
        }

        // A status bar over the initial active pane; core re-broadcasts the
        // pane's active item to each StatusItemView as items are added/closed.
        // Dock toggles sit at the edges nearest their docks; the bottom/right
        // toggles wait for their first panels.
        let status_pane = workspace.read(cx).active_pane().clone();
        let status_bar = cx.new(|cx| StatusBar::new(status_pane, window, cx));
        status_bar.update(cx, |bar, cx| {
            let workspace = workspace.downgrade();
            bar.add_left_item(
                cx.new(|_| LeftDockToggle::new(workspace.clone())),
                window,
                cx,
            );
            bar.add_left_item(cx.new(|_| ActiveItemSummary::new()), window, cx);
            // The right row renders reversed on top of itself, so the first
            // right item lands at the far right corner — where the live-job
            // ring sits.
            bar.add_right_item(cx.new(|cx| JobsSegment::new(cx)), window, cx);
            // bar.add_center_item(cx.new(|_| BottomDockToggle::new(...)), window, cx);
            bar.add_right_item(cx.new(|_| RightDockToggle::new(workspace.clone())), window, cx);
            bar.add_right_item(cx.new(|_| SettingsButton), window, cx);
        });

        // Live settings: re-derive the pane config from the settings keys
        // whenever the store changes and push it into this window's
        // workspace (the `Pane::settings_changed` analog).
        let settings_subscription = window.observe_global::<SettingsStore>(cx, {
            let workspace = workspace.clone();
            move |window, cx| {
                let Some(bridge) = cx.try_global::<SettingsBridge>() else {
                    return;
                };
                let config = bridge.pane_config(cx);
                workspace.update(cx, |workspace, cx| {
                    workspace.update_config(config, window, cx);
                });
            }
        });

        let _subscriptions = vec![
            settings_subscription,
            // Follow OS appearance changes while the mode preference is
            // "system"; the observer fires once on registration too.
            appearance::observe_window(window),
            cx.subscribe_in(
                &workspace,
                window,
                |this: &mut Self, _workspace, event, window, cx| match event {
                    // The toolbar row follows the focused pane across splits;
                    // the status bar also follows same-pane tab switches.
                    WorkspaceEvent::ActivePaneChanged | WorkspaceEvent::ActiveItemChanged => {
                        let pane = this.workspace.read(cx).active_pane().clone();
                        this.status_bar.update(cx, |bar, cx| {
                            bar.set_active_pane(&pane, window, cx);
                        });
                        cx.notify();
                    }
                    // Closing the last tab in a main window returns to welcome.
                    WorkspaceEvent::ItemRemoved { .. } => {
                        this.maintain_welcome_tab(window, cx);
                    }
                    // Splits create fresh panes with empty toolbars; give each
                    // one the shell's item segments.
                    WorkspaceEvent::PaneAdded(pane) => {
                        this.register_pane_toolbar_items(pane, window, cx);
                    }
                    // The tab strip's "+" asks for a new tab; a welcome tab is
                    // the empty-state answer (CONTEXT.md 空态).
                    WorkspaceEvent::NewTabRequested => {
                        let welcome = cx.new(|cx| WelcomeScreen::new(cx));
                        this.add_item(Box::new(welcome), window, cx);
                    }
                    _ => {}
                },
            ),
        ];

        {
            let pane = workspace.read(cx).active_pane().clone();
            this_pane_toolbar_setup(&pane, window, cx);
        }

        // Job finish events surface as toasts in every live window; the
        // service is process-wide, the presentation is per window.
        let toaster = cx.new(|_| Toaster::default());
        let jobs_toasts = cx
            .try_global::<AppServices>()
            .map(|services| services.jobs())
            .map(|jobs| {
                let toaster = toaster.clone();
                cx.subscribe(&jobs, move |_host, _jobs, event: &JobServiceEvent, cx| {
                    if let JobServiceEvent::Finished(job, outcome) = event {
                        let toast = finish_toast(job, outcome, cx);
                        toaster.update(cx, |toaster, cx| toaster.push(toast, cx));
                        // "解压后自动打开所在文件夹": a succeeded job that
                        // carries the intent reveals its target folder
                        // (Windows Explorer; D16).
                        if matches!(outcome, JobOutcome::Succeeded)
                            && let Some(folder) = job.read(cx).open_folder_path()
                        {
                            let folder = folder.to_path_buf();
                            let spawn_folder = folder.clone();
                            let opened = cx.background_spawn(async move {
                                std::process::Command::new("explorer")
                                    .arg(&spawn_folder)
                                    .status()
                                    .map(|status| status.success())
                                    .unwrap_or(false)
                            });
                            cx.spawn(async move |_, cx| {
                                if !opened.await {
                                    log::warn!("extract job: explorer did not open {folder:?}");
                                }
                            })
                            // G12 one-shot: the reveal is fire-and-forget;
                            // a failed spawn is only logged.
                            .detach();
                        }
                    }
                })
            });

        let mut this = Self {
            shape,
            root_focus: cx.focus_handle(),
            workspace,
            title_bar: AppTitleBar::new_app(cx),
            status_bar,
            _files_panel: files_panel,
            _preview_panel: preview_panel,
            toaster: toaster.clone(),
            _subscriptions: _subscriptions.into_iter().chain(jobs_toasts).collect(),
        };

        // Model layers with no window of their own (the archive document's
        // commit refusals) reach this window's toast stack through the hub.
        let window_id = window.window_handle().window_id().as_u64();
        app_services::ToastHub::global(cx).register(window_id, toaster.downgrade());
        // The registry entry must not outlive the window's shell entity.
        cx.on_release(move |_this, cx| {
            if let Some(hub) = cx.try_global::<app_services::ToastHub>() {
                hub.unregister(window_id);
            }
        })
        .detach();

        // Every window starts on the welcome state (CONTEXT.md 空态): the
        // main window shows it as a tab, the document window as its content
        // with the strip hidden. Opening an archive replaces it in place, so
        // the workspace — and with it the toast/notification layers — is
        // always mounted.
        this.maintain_welcome_tab(window, cx);
        if shape == WindowShape::Document {
            if let Some(path) = document_path {
                this.open_archive_document(path, window, cx);
            }
        }

        this
    }

    pub fn shape(&self) -> WindowShape {
        self.shape
    }

    /// The ely focus-scope root handle; focusing it starts a window-wide
    /// Tab cycle from the shell's top.
    pub fn root_focus(&self) -> &FocusHandle {
        &self.root_focus
    }

    pub fn workspace(&self) -> &Entity<Workspace> {
        &self.workspace
    }

    /// Opens an archive inside this shell, enforcing the single-tab rule:
    /// an item for the same canonical path already present in any pane is
    /// activated instead of duplicated (CONTEXT.md 压缩文档). Opening while
    /// the welcome state is front-and-center transitions IN PLACE — the
    /// welcome tab becomes the archive tab (CONTEXT.md 空态, same in both
    /// window shapes); opening onto a loaded tab adds a new one next to it.
    pub fn open_archive_document(
        &mut self,
        path: PathBuf,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some((pane, index)) = self.find_archive_item(&path, cx) {
            pane.update(cx, |pane, cx| {
                pane.activate_item(index, true, true, window, cx)
            });
            return;
        }
        if !self.gate_archive_action(cx) {
            return;
        }

        let welcome_item_id = self.active_welcome_item_id(cx);
        self.add_archive_item(path, window, cx);
        if let Some(item_id) = welcome_item_id {
            self.close_item_everywhere(item_id, window, cx);
        }
    }

    /// The active tab's id when it is the welcome (empty state) tab.
    fn active_welcome_item_id(&self, cx: &App) -> Option<gpui::EntityId> {
        let pane = self.workspace.read(cx).active_pane();
        let active = pane.read(cx).active_item()?;
        active
            .to_any()
            .downcast::<WelcomeScreen>()
            .ok()
            .map(|_| active.item_id())
    }

    /// Closes an item wherever it lives. The item is clean by construction
    /// here (only the welcome tab qualifies), so no save prompt can appear.
    fn close_item_everywhere(
        &self,
        item_id: gpui::EntityId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.workspace.update(cx, |workspace, cx| {
            for pane in workspace.panes() {
                if pane.read(cx).index_for_item_id(item_id).is_some() {
                    pane.update(cx, |pane, cx| {
                        pane.close_item_by_id(
                            item_id,
                            workspace_core::item::SaveIntent::Close,
                            window,
                            cx,
                        )
                        .detach();
                    });
                    return;
                }
            }
        });
    }

    fn add_archive_item(&mut self, path: PathBuf, window: &mut Window, cx: &mut Context<Self>) {
        let item = ArchiveDocument::open(path, self.engine_for_new_documents(cx), cx);
        // The failed-open password prompt is auto-popped by the window that
        // hosts the document (ADR-0004 决定 2): the model has no window of
        // its own, so it emits and the shell opens the dialog here. The
        // subscription dies with the document entity; a wrong-password
        // retry re-emits and the hosted seam focuses the existing dialog.
        let password_subscription = cx.subscribe_in(&item, window, move |_host, document, event, window, cx| {
            if let archive_document::DocumentEvent::NeedsPassword = event {
                document.update(cx, |document, cx| {
                    document.open_password_prompt(window, cx)
                });
            }
        });
        self._subscriptions.push(password_subscription);
        self.add_item(Box::new(item), window, cx);
    }

    /// Registers the shell's toolbar segments into a pane's toolbar. Every
    /// segment views the pane's active tab and shows itself only while its
    /// own tab kind is active.
    fn register_pane_toolbar_items(
        &self,
        pane: &Entity<Pane>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        this_pane_toolbar_setup(pane, window, cx);
    }

    fn add_item(&mut self, item: Box<dyn ItemHandle>, window: &mut Window, cx: &mut Context<Self>) {
        self.workspace.update(cx, |workspace, cx| {
            workspace.add_item_to_active_pane(item, None, true, window, cx)
        });
    }

    /// When no pane holds an item, add the welcome item: closing the last
    /// tab lands on the empty state instead of a bare shell, and document
    /// windows boot into theirs. The workspace stays mounted either way.
    fn maintain_welcome_tab(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let has_items = self
            .workspace
            .read(cx)
            .panes()
            .iter()
            .any(|pane| pane.read(cx).items_len() > 0);
        if !has_items {
            let welcome = cx.new(|cx| WelcomeScreen::new(cx));
            self.add_item(Box::new(welcome), window, cx);
        }
    }

    fn find_archive_item(&self, path: &Path, cx: &App) -> Option<(Entity<Pane>, usize)> {
        for pane in self.workspace.read(cx).panes() {
            for (index, item) in pane.read(cx).items().enumerate() {
                if let Ok(archive) = item.to_any().downcast::<ArchiveDocument>()
                    && !archive.read(cx).is_blank()
                    && archive.read(cx).archive_path() == path
                {
                    return Some((pane.clone(), index));
                }
            }
        }
        None
    }
}

/// Registers the shell's toolbar segments into a pane's toolbar. Free of any
/// `AppHost` borrow so the pre-assembly setup can share it with the
/// `PaneAdded` handler.
fn this_pane_toolbar_setup(pane: &Entity<Pane>, window: &mut Window, cx: &mut App) {
    pane.update(cx, |pane, cx| {
        pane.toolbar().update(cx, |toolbar, cx| {
            toolbar.add_item(cx.new(|_| WelcomeToolbarItem), window, cx);
            toolbar.add_item(
                cx.new(|_| archive_document::DocumentToolbarItem::new()),
                window,
                cx,
            );
        });
    });
}

impl Render for AppHost {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        // The toolbar row follows the focused pane: it renders the active
        // pane's toolbar entity, re-resolved on ActivePaneChanged.
        let toolbar = self
            .workspace
            .read(cx)
            .active_pane()
            .read(cx)
            .toolbar()
            .clone();

        // The ely root scope (elygpui.com "with GPUI Kit" recipe): ely's
        // Tab cycling spans both libraries' components, and focus falling
        // out of the tree lands back here instead of vanishing.
        ely_core::primitives::FocusScope::new(&self.root_focus)
            .root()
            .size_full()
            .child(
                div()
                    .id("root")
                    .relative()
                    .flex()
                    .flex_col()
                    .size_full()
                    .on_action(cx.listener(Self::show_setting))
                    .on_action(cx.listener(Self::show_about))
                    .on_action(cx.listener(Self::show_new_archive))
                    .on_action(cx.listener(Self::open_workspace_document))
                    .on_action(cx.listener(Self::select_theme))
                    .child(self.title_bar.clone())
                    .child(div().flex_shrink_0().border_b_1().child(toolbar))
                    .child(div().flex_1().min_h_0().child(self.workspace.clone()))
                    .child(div().flex_shrink_0().child(self.status_bar.clone()))
                    .child(ToastViewport::new("jobs-toasts", &self.toaster)),
            )
    }
}

impl AppHost {
    /// Opens the About dialog (帮助 → 关于 Bit7zFM).
    fn show_about(&mut self, _: &About, _window: &mut Window, cx: &mut Context<Self>) {
        AboutDialog::show(cx)
    }

    fn show_setting(&mut self, _: &ToggleSettings, _window: &mut Window, cx: &mut Context<Self>) {
        // Mandate D2 (2026-11-12 revision / ADR-0007): every sub-window goes
        // through the project's hosted seam — no raw `cx.open_window` here.
        // Settings is a browser, not a decision: it stays non-modal and
        // resizable, so the shell can keep being used beside it.
        let view = SettingsPanel::view(cx);
        cx.open_hosted_with(
            HostedOptions::new("设置", size(px(800.0), px(600.0)))
                .resizable(true)
                .minimizable(true)
                .non_modal(),
            view,
        )
        .log_err();
    }

    /// Opens the theme palette (查看 → 外观 → 切换主题…): highlighting a theme
    /// previews it live, Enter commits, Escape restores.
    fn select_theme(
        &mut self,
        _: &app_action::SelectTheme,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        crate::components::theme_palette::open(window, cx);
    }

    /// The workspace-mode blank document (P8「工作区模式」, ADR-0004 DL4):
    /// one fresh editing session with no backing archive, exported through
    /// the document's own export flow when saved.
    pub fn open_workspace_document(
        &mut self,
        _: &app_action::NewWorkspaceDialog,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.gate_archive_action(cx) {
            return;
        }
        let welcome_item_id = self.active_welcome_item_id(cx);
        let engine = self.engine_for_new_documents(cx);
        let item = archive_document::ArchiveDocument::open_blank(engine, cx);
        self.add_item(Box::new(item), window, cx);
        if let Some(item_id) = welcome_item_id {
            self.close_item_everywhere(item_id, window, cx);
        }
    }

    /// Opens the new-archive dialog after the engine gate (CONTEXT.md 引擎
    /// 可用性): unavailability is a product state, so it degrades into a
    /// toast instead of a form that cannot run.
    /// The engine gate shared by the verb surfaces (CONTEXT.md 引擎可用性):
    /// unavailability toasts with its reason and refuses; readiness falls
    /// through.
    fn gate_archive_action(&mut self, cx: &mut Context<Self>) -> bool {
        let Some(services) = cx.try_global::<AppServices>() else {
            return false;
        };
        if let Err(reason) = services.archive().read(cx).engine() {
            let reason = reason.clone();
            self.toaster.update(cx, |toaster, cx| {
                toaster.push(
                    Toast::new("归档引擎不可用")
                        .body(reason)
                        .severity(Severity::Warning),
                    cx,
                );
            });
            return false;
        }
        true
    }

    /// The engine handle for a document about to open; the gate has passed
    /// just before, so the engine is there.
    fn engine_for_new_documents(&self, cx: &App) -> Arc<dyn bit7z_rs::ArchiveEngine> {
        AppServices::global(cx)
            .archive()
            .read(cx)
            .engine()
            .expect("gate passed")
            .clone()
    }

    fn show_new_archive(
        &mut self,
        _: &app_action::NewArchiveDialog,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.gate_archive_action(cx) {
            return;
        }
        let view = cx.new(|cx| NewArchiveDialog::new(window, cx));
        cx.open_hosted_with(
            HostedOptions::new("新建压缩包", size(px(520.0), px(480.0))),
            view,
        )
        .log_err();
    }

    /// The shell's decompress verb: the extract dialog behind the engine
    /// gate. (The document tab becomes the second entry point when the
    /// document layer lands.)
    pub fn open_extract_dialog(
        &mut self,
        archive: PathBuf,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.gate_archive_action(cx) {
            return;
        }
        extract_ui::open_for(
            archive,
            Vec::new(),
            bit7z_rs::NameEncoding::Auto,
            None,
            window,
            cx,
        );
    }

    /// The shell's test verb: an integrity test submitted straight as a job —
    /// nothing to configure; progress and outcome live in the tasks surfaces.
    pub fn test_archive(
        &mut self,
        archive: PathBuf,
        password: Option<Password>,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.gate_archive_action(cx) {
            return;
        }
        let spec = task::TestJob::new(archive).into_spec();
        if AppServices::global(cx)
            .jobs()
            .update(cx, |jobs, cx| jobs.submit(spec, password.as_ref(), cx))
            .is_err()
        {
            self.toaster.update(cx, |toaster, cx| {
                toaster.push(Toast::new("归档引擎不可用").severity(Severity::Warning), cx);
            });
        }
    }
}
