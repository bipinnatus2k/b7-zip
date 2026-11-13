//! The tasks panel (hosted window) and the finish toast: presentation of the
//! job service (CONTEXT.md 作业服务). The panel lists live and recent jobs,
//! each as a
//! [`FileOperationProgress`](ui::components::file_operation::FileOperationProgress)
//! card — the same card the status-bar popover shows — exposing the control
//! plane each row already owns: pause, resume, cancel, and
//! overwrite-conflict answering. Overwrite conflicts surface in the card's
//! bar lane; their answering UI lands with the extract vertical slice
//! (ADR-0003 决定 11, the panel is the fallback responder then).

use app_services::{AppServices, Job, JobOutcome, JobPhase, JobService, JobServiceEvent};
use ely_core::feedback::{EmptyState, Toast};
use ely_core::primitives::{IconName, Severity};
use ely_core::typography::Caption;
use gpui::{
    App, AppContext as _, Context, Entity, InteractiveElement as _, IntoElement, ParentElement,
    Render, SharedString, StatefulInteractiveElement as _, Styled, Subscription, Window, div,
    px, size,
};
use gpui::prelude::FluentBuilder as _;
use gpui_kit::component::v_flex;
use gpui_util::ResultExt;
use task::TaskErrorClass;
use ui::components::file_operation::{FileOperationProgress, OperationPhase};
use ui::traits::windows::HostedWindowExt;

/// The user-facing copy for a failed job: the typed error class carries the
/// phrase, the engine's own message rides along as detail. Classes without
/// a phrase (engine/other) show the raw message alone.
fn failure_text(outcome: &JobOutcome) -> SharedString {
    let JobOutcome::Failed(kind, message) = outcome else {
        return "".into();
    };
    let class = match kind {
        TaskErrorClass::WrongPassword => "密码不正确",
        TaskErrorClass::OpenFailed => "无法打开归档",
        TaskErrorClass::Corrupted => "归档已损坏",
        TaskErrorClass::Io => "文件读写失败",
        // Cancellation is its own outcome, never a failure; engine/other
        // errors have no class phrase — the message is all there is.
        TaskErrorClass::Cancelled | TaskErrorClass::Engine | TaskErrorClass::Other => {
            return message.clone();
        }
    };
    format!("{class}：{message}").into()
}

/// The toast for a finished job. Cancelled carries the half-written-target
/// caveat (ADR-0003 决定 9); the presenter annotates, the service cleans up
/// nothing. Same annotation the cancelled card detail carries.
pub(crate) fn finish_toast(job: &Entity<Job>, outcome: &JobOutcome, cx: &App) -> Toast {
    let title = job.read(cx).title().clone();
    match outcome {
        JobOutcome::Succeeded => Toast::new(format!("完成：{title}")).severity(Severity::Success),
        JobOutcome::Cancelled => Toast::new(format!("已取消：{title}"))
            .body("目标文件可能不完整。")
            .severity(Severity::Warning),
        JobOutcome::Failed(..) => Toast::new(format!("失败：{title}"))
            .body(failure_text(outcome))
            .severity(Severity::Danger),
    }
}

/// Byte aggregate over `(processed, total)` snapshots. Totals are estimates;
/// an all-unknown aggregate renders as indeterminate instead of zero.
pub(crate) fn aggregate(progresses: &[(u64, u64)]) -> (u64, u64) {
    progresses
        .iter()
        .fold((0, 0), |(processed, total), (p, t)| {
            (processed + p, total + t)
        })
}

/// One live job as an operation card, controls wired to the job's control
/// plane. Shared between the tasks panel and the status-bar popover — both
/// surfaces show exactly this.
pub(crate) fn active_card(job: &Entity<Job>, cx: &App) -> FileOperationProgress {
    let id = job.entity_id().as_u64();
    let (title, paused, pending, phase, progress) = {
        let job = job.read(cx);
        (
            job.title().clone(),
            job.is_paused(),
            match job.phase().clone() {
                JobPhase::AwaitingConflict { path } => Some(path),
                _ => None,
            },
            job.phase().clone(),
            job.progress().clone(),
        )
    };
    let phase = match (&phase, pending) {
        (JobPhase::AwaitingConflict { path }, _) => OperationPhase::AwaitingConflict {
            path: path.clone(),
        },
        _ if paused => OperationPhase::Paused,
        _ => OperationPhase::Running,
    };

    let (paused_job, resumable) = (job.clone(), job.clone());
    let cancellable = job.clone();
    let overwriting = job.clone();
    let skipping = job.clone();
    FileOperationProgress::new(("job-op", id), title)
        .bytes((progress.processed(), progress.total()))
        .phase(phase)
        .when_some(progress.file().cloned(), |card, file| card.current(file))
        .on_pause(move |_, cx| paused_job.update(cx, |job, cx| job.set_paused(true, cx)))
        .on_resume(move |_, cx| resumable.update(cx, |job, cx| job.set_paused(false, cx)))
        .on_cancel(move |_, cx| cancellable.update(cx, |job, cx| job.cancel(cx)))
        .on_overwrite(move |_, cx| {
            overwriting.update(cx, |job, cx| {
                job.answer_conflict(true, cx);
            });
        })
        .on_skip(move |_, cx| {
            skipping.update(cx, |job, cx| {
                job.answer_conflict(false, cx);
            });
        })
}

/// One recently finished job as an ending card: quiet, no controls, the
/// outcome in the severity tone (cancelled annotated per ADR-0003 决定 9).
pub(crate) fn finished_card(job: &Entity<Job>, cx: &App) -> FileOperationProgress {
    let id = job.entity_id().as_u64();
    let (title, progress, outcome) = {
        let job = job.read(cx);
        (
            job.title().clone(),
            job.progress().clone(),
            job.phase().clone(),
        )
    };
    let phase = match outcome {
        JobPhase::Finished(JobOutcome::Succeeded) => OperationPhase::Done,
        JobPhase::Finished(JobOutcome::Cancelled) => OperationPhase::Cancelled {
            detail: "目标文件可能不完整。".into(),
        },
        JobPhase::Finished(outcome @ JobOutcome::Failed(..)) => OperationPhase::Failed {
            detail: failure_text(&outcome),
        },
        // The service keeps finished jobs in its recent ring only; a running
        // job read here is a same-tick coincidence — show it as done-empty.
        _ => OperationPhase::Done,
    };
    FileOperationProgress::new(("job-recent", id), title)
        .bytes((progress.processed(), progress.total()))
        .phase(phase)
}

/// The hosted tasks panel: one list of live jobs, one of recently finished,
/// each row an operation card.
pub struct JobsPanel {
    jobs: Entity<JobService>,
    /// Service events plus one observer per live job; finished jobs' entries
    /// are retired so the panel never pins them.
    _subscriptions: Vec<(TrackedEntity, Subscription)>,
}

/// What a held subscription observes — the service's events or one job's
/// churn. The tag lets `Finished` retire exactly that job's observer.
enum TrackedEntity {
    Service,
    Job(Entity<Job>),
}

impl JobsPanel {
    pub fn new(cx: &mut Context<Self>) -> Self {
        let jobs = AppServices::global(cx).jobs().clone();
        let mut this = Self {
            jobs: jobs.clone(),
            _subscriptions: Vec::new(),
        };
        this._subscriptions.push((
            TrackedEntity::Service,
            cx.subscribe(&jobs, Self::on_service_event),
        ));
        for job in jobs.read(cx).active().to_vec() {
            this.observe_job(&job, cx);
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
                    TrackedEntity::Service => true,
                    TrackedEntity::Job(observed) => observed.entity_id() != job.entity_id(),
                });
            }
        }
        cx.notify();
    }

    fn observe_job(&mut self, job: &Entity<Job>, cx: &mut Context<Self>) {
        self._subscriptions.push((
            TrackedEntity::Job(job.clone()),
            cx.observe(job, |_, _, cx| cx.notify()),
        ));
    }
}

impl Render for JobsPanel {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let jobs = self.jobs.read(cx);
        let active = jobs.active().to_vec();
        let recent: Vec<Entity<Job>> = jobs.recent().iter().rev().cloned().collect();
        let empty = active.is_empty() && recent.is_empty();

        v_flex()
            .size_full()
            .p_4()
            .gap_3()
            .when(empty, |panel| {
                panel.child(
                    EmptyState::new("jobs-empty", IconName::Package, "暂无作业")
                        .body("提交压缩或解压后，作业会出现在这里。"),
                )
            })
            .when(!empty, |panel| {
                panel.child(
                    gpui_kit::component::v_flex()
                        .id("jobs-list")
                        .flex_1()
                        .min_h_0()
                        .child(
                            v_flex()
                                .gap_2()
                                .children((!active.is_empty()).then(|| Caption::new("进行中")))
                                .children(active.iter().map(|job| active_card(job, cx)))
                                .children((!recent.is_empty()).then(|| Caption::new("最近")))
                                .children(recent.iter().map(|job| finished_card(job, cx))),
                        ),
                )
            })
    }
}

/// Opens the tasks panel over the process-wide job service.
pub(crate) fn open_jobs_panel(cx: &mut App) {
    let panel = cx.new(|cx| JobsPanel::new(cx));
    cx.open_hosted("任务", size(px(560.0), px(420.0)), panel).log_err();
}

#[cfg(test)]
mod tests {
    use super::{SharedString, aggregate, failure_text};
    use app_services::JobOutcome;
    use task::TaskErrorClass;

    #[test]
    fn aggregate_sums_snapshots() {
        assert_eq!(aggregate(&[]), (0, 0));
        assert_eq!(aggregate(&[(2, 10), (3, 0)]), (5, 10));
    }

    #[test]
    fn failure_text_maps_error_classes() {
        let text = |outcome: &JobOutcome| failure_text(outcome).to_string();
        assert_eq!(
            text(&JobOutcome::Failed(
                TaskErrorClass::WrongPassword,
                "wrong password".into()
            )),
            "密码不正确：wrong password"
        );
        assert_eq!(
            text(&JobOutcome::Failed(TaskErrorClass::Io, "disk full".into())),
            "文件读写失败：disk full"
        );
        // Engine/other errors carry no class phrase — the message alone.
        assert_eq!(
            text(&JobOutcome::Failed(TaskErrorClass::Engine, "boom".into())),
            "boom"
        );
        // Non-failures have no failure text.
        assert_eq!(failure_text(&JobOutcome::Succeeded).is_empty(), true);
    }
}
