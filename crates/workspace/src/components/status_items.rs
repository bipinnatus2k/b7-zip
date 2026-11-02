//! Status bar items: the dock-position toggles, the settings entry, and the
//! active-tab summary. Each dock button sits at the status-bar edge nearest
//! the dock it toggles (left dock → far left, bottom → center, right → far
//! right). The bottom/right docks have no panels yet, so their buttons stay
//! commented out until those panels land.
//!
//! The toggles call `Workspace::toggle_dock` directly instead of dispatching
//! the `Toggle*Dock` actions: action dispatch follows the focus path, and a
//! click on a status-bar button leaves the workspace subtree (or nothing at
//! all) focused, so the workspace's own handlers never saw those actions.

use gpui::{
    Context, Entity, InteractiveElement, IntoElement, ParentElement, Render, SharedString,
    StatefulInteractiveElement, Styled, WeakEntity, Window, div, px,
};
use gpui_kit::assets::IconName;
use gpui_kit::component::Icon;
use gpui_kit::component::button::{Button, ButtonVariants};
use gpui_kit::component::h_flex;
use workspace_core::item::ItemHandle;

use workspace_core::panel::DockPosition;
use workspace_core::status_bar::StatusItemView;
use workspace_core::workspace::Workspace;

use app_services::{AppServices, Job, JobService, JobServiceEvent};
use archive_document::ArchiveDocument;

use crate::components::jobs_panel::{aggregate, open_jobs_panel, progress_bar};

/// Toggles the left dock. Lives at the far left of the status bar.
pub struct LeftDockToggle {
    workspace: WeakEntity<Workspace>,
}

impl LeftDockToggle {
    pub fn new(workspace: WeakEntity<Workspace>) -> Self {
        Self { workspace }
    }
}

impl StatusItemView for LeftDockToggle {
    fn set_active_pane_item(
        &mut self,
        _active_pane_item: Option<&dyn ItemHandle>,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) {
    }
}

impl Render for LeftDockToggle {
    fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        let workspace = self.workspace.clone();
        Button::new("status-toggle-left-dock")
            .ghost()
            .icon(Icon::new(IconName::PanelLeft).size(px(14.)))
            .on_click(move |_event, window, cx| {
                if let Some(workspace) = workspace.upgrade() {
                    workspace.update(cx, |workspace, cx| {
                        workspace.toggle_dock(DockPosition::Left, window, cx)
                    });
                }
            })
    }
}

// /// Toggles the bottom dock (center of the status bar). Enable together with
// /// the first bottom-dock panel: same shape as [`LeftDockToggle`] with
// /// `IconName::PanelBottom` and `DockPosition::Bottom`.
// pub struct BottomDockToggle;

/// Opens the settings panel — the real entry this slot anticipated (the old
/// mode-switch toggle was its test stand-in). Lives at the far right of the
/// status bar.
pub struct SettingsButton;

impl StatusItemView for SettingsButton {
    fn set_active_pane_item(
        &mut self,
        _active_pane_item: Option<&dyn ItemHandle>,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) {
    }
}

impl Render for SettingsButton {
    fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        Button::new("status-settings")
            .ghost()
            .icon(Icon::new(IconName::Settings).size(px(14.)))
            .on_click(|_event, window, cx| {
                window.dispatch_action(Box::new(app_action::ToggleSettings), cx);
            })
    }
}

/// Summarizes the active tab: mock archives show their (placeholder) entry
/// count; everything else shows the idle hint.
pub struct ActiveItemSummary {
    label: SharedString,
    /// The summary follows the active document's state changes (opening →
    /// ready) live, via a per-document observer.
    observed: Option<gpui::EntityId>,
    _observer: Option<gpui::Subscription>,
}

impl ActiveItemSummary {
    pub fn new() -> Self {
        Self {
            label: "就绪".into(),
            observed: None,
            _observer: None,
        }
    }
}

impl Default for ActiveItemSummary {
    fn default() -> Self {
        Self::new()
    }
}

impl StatusItemView for ActiveItemSummary {
    fn set_active_pane_item(
        &mut self,
        active_pane_item: Option<&dyn ItemHandle>,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let document =
            active_pane_item.and_then(|item| item.to_any().downcast::<ArchiveDocument>().ok());
        match document {
            Some(document) => {
                if self.observed != Some(document.entity_id()) {
                    self.observed = Some(document.entity_id());
                    self._observer = Some(cx.observe(&document, |_, _, cx| cx.notify()));
                }
                self.label = document.read(cx).status_summary(cx);
            }
            None => {
                self.observed = None;
                self._observer = None;
                self.label = "就绪".into();
            }
        }
    }
}

impl Render for ActiveItemSummary {
    fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        div().text_size(px(12.)).child(self.label.clone())
    }
}

/// Live-job summary (CONTEXT.md 作业服务 presentation): the count and the
/// byte-aggregate progress of the process-wide jobs, hidden entirely while
/// nothing runs. A click opens the hosted tasks panel.
pub struct JobsSegment {
    jobs: Option<Entity<JobService>>,
    /// Service events plus one observer per live job — progress churn
    /// notifies the job entities, not the service. Same watch shape as
    /// [`JobsPanel`](crate::components::jobs_panel::JobsPanel); not
    /// extracted because the subscription callbacks must route back into
    /// their host's methods.
    _subscriptions: Vec<(TrackedJob, gpui::Subscription)>,
}

/// What a held subscription observes — the service's events or one job's
/// churn; `Finished` retires exactly that job's entry.
enum TrackedJob {
    Service,
    Job(Entity<Job>),
}

impl JobsSegment {
    pub fn new(cx: &mut Context<Self>) -> Self {
        let jobs = cx
            .try_global::<AppServices>()
            .map(|services| services.jobs());
        let mut this = Self {
            jobs: jobs.clone(),
            _subscriptions: Vec::new(),
        };
        if let Some(jobs) = &jobs {
            this._subscriptions.push((
                TrackedJob::Service,
                cx.subscribe(jobs, Self::on_service_event),
            ));
            for job in jobs.read(cx).active().to_vec() {
                this.observe_job(&job, cx);
            }
        }
        this
    }

    fn on_service_event(
        &mut self,
        _service: Entity<JobService>,
        event: &JobServiceEvent,
        cx: &mut Context<Self>,
    ) {
        match event {
            JobServiceEvent::Started(job) => self.observe_job(job, cx),
            JobServiceEvent::Finished(job, _) => {
                self._subscriptions.retain(|(tracked, _)| match tracked {
                    TrackedJob::Service => true,
                    TrackedJob::Job(observed) => observed.entity_id() != job.entity_id(),
                });
            }
        }
        cx.notify();
    }

    fn observe_job(&mut self, job: &Entity<Job>, cx: &mut Context<Self>) {
        self._subscriptions.push((
            TrackedJob::Job(job.clone()),
            cx.observe(job, |_, _, cx| cx.notify()),
        ));
    }
}

impl StatusItemView for JobsSegment {
    fn set_active_pane_item(
        &mut self,
        _active_pane_item: Option<&dyn ItemHandle>,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) {
    }
}

impl Render for JobsSegment {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let snapshots: Vec<(u64, u64)> = self
            .jobs
            .as_ref()
            .map(|jobs| {
                jobs.read(cx)
                    .active()
                    .iter()
                    .map(|job: &Entity<Job>| {
                        let progress = job.read(cx).progress();
                        (progress.processed(), progress.total())
                    })
                    .collect()
            })
            .unwrap_or_default();
        let (processed, total) = aggregate(&snapshots);

        div().children((!snapshots.is_empty()).then(move || {
            h_flex()
                .id("status-jobs")
                .gap_2()
                .items_center()
                .on_click(|_event, _window, cx| open_jobs_panel(cx))
                .child(div().text_sm().child(format!("{} 个作业", snapshots.len())))
                .children((total > 0).then(|| {
                    div()
                        .w_24()
                        .child(progress_bar("status-jobs-bar", processed, total))
                }))
        }))
    }
}
