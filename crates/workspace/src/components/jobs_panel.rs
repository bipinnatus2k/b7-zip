//! The tasks panel (hosted window) and the finish toast: presentation of the
//! job service (CONTEXT.md 作业服务). The panel lists live and recent jobs,
//! exposing the control plane each row already owns — pause, resume, cancel.
//! Overwrite conflicts surface as a state line; their answering UI lands
//! with the extract vertical slice (ADR-0003 决定 11, the panel is the
//! fallback responder then).

use app_services::{AppServices, Job, JobOutcome, JobPhase, JobService, JobServiceEvent};
use ely_core::buttons::{Button, ButtonVariant};
use ely_core::feedback::{EmptyState, Toast};
use ely_core::motion::ProgressBar;
use ely_core::primitives::{IconName, Severity};
use ely_core::shell::open_hosted;
use ely_core::theme::ActiveTheme;
use ely_core::typography::Caption;
use gpui::prelude::FluentBuilder as _;
use gpui::{
    AnyElement, App, AppContext as _, Context, Entity, IntoElement, ParentElement, Render,
    SharedString, Styled, Subscription, Window, div, px, size,
};
use gpui_kit::component::{h_flex, v_flex};
use gpui_util::ResultExt;
use task::TaskErrorKind;

/// The user-facing copy for a failed job: the typed error class carries the
/// phrase, the engine's own message rides along as detail. Classes without
/// a phrase (engine/other) show the raw message alone.
fn failure_text(outcome: &JobOutcome) -> SharedString {
    let JobOutcome::Failed(kind, message) = outcome else {
        return "".into();
    };
    let class = match kind {
        TaskErrorKind::WrongPassword => "密码不正确",
        TaskErrorKind::OpenFailed => "无法打开归档",
        TaskErrorKind::Corrupted => "归档已损坏",
        TaskErrorKind::Io => "文件读写失败",
        // Cancellation is its own outcome, never a failure; engine/other
        // errors have no class phrase — the message is all there is.
        TaskErrorKind::Cancelled | TaskErrorKind::Engine | TaskErrorKind::Other => {
            return message.clone();
        }
    };
    format!("{class}：{message}").into()
}

/// The toast for a finished job. Cancelled carries the half-written-target
/// caveat (ADR-0003 决定 9); the presenter annotates, the service cleans up
/// nothing.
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

/// The right progress bar for a byte aggregate: determinate when a total is
/// known, indeterminate otherwise (estimates can legitimately be zero).
pub(crate) fn progress_bar(
    id: impl Into<gpui::ElementId>,
    processed: u64,
    total: u64,
) -> ProgressBar {
    if total > 0 {
        ProgressBar::new(id, (processed as f32 / total as f32).min(1.0))
    } else {
        ProgressBar::indeterminate(id)
    }
}

/// The hosted tasks panel: one list of live jobs, one of recently finished.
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
            .children((!active.is_empty()).then(|| Caption::new("进行中")))
            .children(active.iter().map(|job| active_row(job, cx)))
            .children((!recent.is_empty()).then(|| Caption::new("最近")))
            .children(recent.iter().map(|job| recent_row(job, cx)))
    }
}

/// One live job: title, progress (or its conflict/pause state), controls.
fn active_row(job: &Entity<Job>, cx: &App) -> impl IntoElement {
    let (title, processed, total, paused, conflict) = {
        let job = job.read(cx);
        let progress = job.progress();
        (
            job.title().clone(),
            progress.processed(),
            progress.total(),
            job.is_paused(),
            match job.phase() {
                JobPhase::AwaitingConflict { path } => Some(path.clone()),
                _ => None,
            },
        )
    };
    let row_id = job.entity_id().as_u64();
    let ratio = if total > 0 {
        (processed as f32 / total as f32).min(1.0)
    } else {
        0.0
    };

    let pause = {
        let job = job.clone();
        Button::new(("job-pause", row_id), if paused { "继续" } else { "暂停" }).on_click(
            move |_, _, cx| {
                job.update(cx, |job, cx| job.set_paused(!paused, cx));
            },
        )
    };
    let cancel = {
        let job = job.clone();
        Button::new(("job-cancel", row_id), "取消").on_click(move |_, _, cx| {
            job.update(cx, |job, cx| job.cancel(cx));
        })
    };

    // While the engine is parked on an overwrite question, the row swaps
    // its progress lane for the answer surface (ADR-0003 决定 11: the panel
    // is the fallback responder until a dialog owns it).
    let controls: AnyElement = match &conflict {
        Some(path) => {
            let overwrite = {
                let job = job.clone();
                Button::new(("job-overwrite", row_id), "覆盖")
                    .variant(ButtonVariant::Danger)
                    .on_click(move |_, _, cx| {
                        job.update(cx, |job, cx| {
                            job.answer_conflict(true, cx);
                        });
                    })
            };
            let skip = {
                let job = job.clone();
                Button::new(("job-skip", row_id), "跳过").on_click(move |_, _, cx| {
                    job.update(cx, |job, cx| {
                        job.answer_conflict(false, cx);
                    });
                })
            };
            h_flex()
                .gap_2()
                .items_center()
                .child(
                    div()
                        .flex_1()
                        .child(Caption::new(format!("等待确认：{path}"))),
                )
                .child(overwrite)
                .child(skip)
                .child(cancel)
                .into_any_element()
        }
        None => h_flex()
            .gap_2()
            .items_center()
            .child(
                div()
                    .flex_1()
                    .child(progress_bar(("job-progress", row_id), processed, total)),
            )
            .children((total > 0).then(|| Caption::new(format!("{}%", (ratio * 100.0) as u64))))
            .child(pause)
            .child(cancel)
            .into_any_element(),
    };

    v_flex()
        .gap_1()
        .child(
            h_flex()
                .justify_between()
                .child(div().text_sm().child(title)),
        )
        .child(controls)
}

/// One finished job: title plus its outcome, quiet by palette discipline.
fn recent_row(job: &Entity<Job>, cx: &App) -> impl IntoElement {
    let (title, outcome) = {
        let job = job.read(cx);
        (job.title().clone(), job.phase().clone())
    };
    let outcome = match outcome {
        JobPhase::Finished(outcome) => outcome,
        _ => return div().into_any_element(),
    };
    let text: SharedString = match &outcome {
        JobOutcome::Succeeded => "完成".into(),
        JobOutcome::Cancelled => "已取消".into(),
        JobOutcome::Failed(..) => format!("失败：{}", failure_text(&outcome)).into(),
    };
    h_flex()
        .justify_between()
        .child(
            div()
                .text_sm()
                .text_color(cx.theme().colors.fg_muted)
                .child(title),
        )
        .child(Caption::new(text))
        .into_any_element()
}

/// Opens the tasks panel over the process-wide job service.
pub(crate) fn open_jobs_panel(cx: &mut App) {
    let panel = cx.new(|cx| JobsPanel::new(cx));
    open_hosted("任务", size(px(480.0), px(360.0)), panel, cx).log_err();
}

#[cfg(test)]
mod tests {
    use super::{SharedString, aggregate, failure_text};
    use app_services::JobOutcome;
    use task::TaskErrorKind;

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
                TaskErrorKind::WrongPassword,
                "wrong password".into()
            )),
            "密码不正确：wrong password"
        );
        assert_eq!(
            text(&JobOutcome::Failed(TaskErrorKind::Io, "disk full".into())),
            "文件读写失败：disk full"
        );
        // Engine/other errors carry no class phrase — the message alone.
        assert_eq!(
            text(&JobOutcome::Failed(TaskErrorKind::Engine, "boom".into())),
            "boom"
        );
        // Non-failures have no failure text.
        assert_eq!(failure_text(&JobOutcome::Succeeded).is_empty(), true);
    }
}
