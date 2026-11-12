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

use gpui::prelude::FluentBuilder;
use gpui::{
    Anchor, Context, Entity, IntoElement, ParentElement, Render, SharedString, Styled, WeakEntity,
    Window, div, px,
};
use gpui_kit::assets::IconName;
use gpui_kit::component::ActiveTheme as _;
use gpui_kit::component::Icon;
use gpui_kit::component::Sizable as _;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::h_flex;
use gpui_kit::component::popover::Popover;
use gpui_kit::component::progress::ProgressCircle;
use gpui_kit::component::{Size, v_flex};
use workspace_core::item::ItemHandle;

use workspace_core::panel::DockPosition;
use workspace_core::status_bar::StatusItemView;
use workspace_core::workspace::Workspace;

use app_services::{AppServices, Job, JobService, JobServiceEvent};
use archive_document::ArchiveDocument;

use crate::components::jobs_panel::{active_card, aggregate, open_jobs_panel};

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

/// Toggles the right dock: the preview panel lives there (ADR-0004 DL4's
/// dock panel). The dock button sits at the edge nearest its dock per the
/// module header's rule — the far right corner carries the jobs ring, so
/// the right-dock toggle stands just inside it.
pub struct RightDockToggle {
    workspace: WeakEntity<Workspace>,
}

impl RightDockToggle {
    pub fn new(workspace: WeakEntity<Workspace>) -> Self {
        Self { workspace }
    }
}

impl StatusItemView for RightDockToggle {
    fn set_active_pane_item(
        &mut self,
        _active_pane_item: Option<&dyn ItemHandle>,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) {
    }
}

impl Render for RightDockToggle {
    fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        let workspace = self.workspace.clone();
        Button::new("status-toggle-right-dock")
            .ghost()
            .icon(Icon::new(IconName::PanelRight).size(px(14.)))
            .tooltip("预览面板")
            .on_click(move |_event, window, cx| {
                if let Some(workspace) = workspace.upgrade() {
                    workspace.update(cx, |workspace, cx| {
                        workspace.toggle_dock(DockPosition::Right, window, cx)
                    });
                }
            })
    }
}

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
                    self._observer = Some(cx.observe(&document, |this, document, cx| {
                        // The label is cached; an observer that only notifies
                        // would keep showing the previous state.
                        this.label = document.read(cx).status_summary(cx);
                        cx.notify();
                    }));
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

/// Live-job entry point (CONTEXT.md 作业服务 presentation): a ring carrying
/// the byte-aggregate progress of the process-wide jobs (an indeterminate
/// sweep while no total is known), hidden entirely while nothing runs. A
/// click opens a popover under it holding one
/// [`FileOperationProgress`](ui::components::file_operation::FileOperationProgress)
/// card per running job; the tasks panel opens from the popover's footer.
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
        let Some(jobs) = self.jobs.as_ref() else {
            return div().into_any_element();
        };
        let active: Vec<Entity<Job>> = jobs.read(cx).active().to_vec();
        // if active.is_empty() {
        //     return div().into_any_element();
        // }
        let snapshots: Vec<(u64, u64)> = active
            .iter()
            .map(|job| {
                let progress = job.read(cx).progress();
                (progress.processed(), progress.total())
            })
            .collect();
        let (processed, total) = aggregate(&snapshots);
        let count = active.len();
        let share = if total > 0 {
            (processed as f32 / total as f32).min(1.0)
        } else {
            0.0
        };

        Popover::new("status-jobs")
            .anchor(Anchor::BottomRight)
            .trigger(
                Button::new("status-jobs-trigger").ghost().child(
                    h_flex()
                        .items_center()
                        .gap_1()
                        .when(total > 0, |this| {
                            this.child(
                                ProgressCircle::new("status-jobs-ring")
                                    .value(share * 100.0)
                                    .loading(total == 0)
                                    .with_size(Size::Medium),
                            )
                            .child(
                                div()
                                    .text_sm()
                                    .child(format!("{}%", (share * 100.0) as u64))
                            )
                        })
                        .child(
                            div()
                                .text_sm()
                                .text_color(cx.theme().muted_foreground)
                                .child(if count != 0 {
                                    format!("{count} 个作业")
                                } else {
                                    "无任务".to_owned()
                                }),
                        ),
                ),
            )
            .content(move |_state, _window, cx| {
                v_flex()
                    .w(px(340.0))
                    .gap_2()
                    .children(active.iter().map(|job| active_card(job, cx)))
                    .child(h_flex().justify_end().child({
                        let popover = cx.entity();
                        Button::new("open-jobs-dialog")
                            .label("查看所有任务")
                            .on_click(move |_, window, cx| {
                                popover.update(cx, |state, cx| state.dismiss(window, cx));
                                open_jobs_panel(cx);
                            })
                    }))
            })
            .into_any_element()
    }
}
