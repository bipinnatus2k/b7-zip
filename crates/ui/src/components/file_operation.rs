//! `FileOperationProgress` — an archive-operation card, ported from ely's
//! `ely_files::operation::FileOperationProgress` (ELY-GPUI-Components @
//! e0f355a, MIT) and re-based onto the gpui-kit stack (the `editor_tabs`
//! precedent): ely theme tokens → `gpui_kit::component::ActiveTheme`, ely
//! ghost buttons → gpui-kit ghost buttons, ely `format::file_size` → the
//! vendored `util::format_file_size`. ely's Copy/Move verbs don't cover the
//! archive jobs (extract/add/commit/…), so the card takes a phase mirror of
//! the jobs domain — [`OperationPhase`] — and hard-coded Chinese copy
//! (mandate D13).
//!
//! One operation under way: what it does, a bar, the bytes moved of all and
//! the file it takes now. Pause or resume and cancel while it runs; an
//! overwrite question swaps the bar for its answer; a finished card says how
//! it ended in the severity tone. The card is a pure [`RenderOnce`]: callers
//! read job state into [`OperationPhase`] + bytes and hand back control
//! runs, so the tasks panel and the status-bar popover share one card over
//! their [`Job`] entities.

use std::rc::Rc;

use gpui::{
    AnyElement, App, ElementId, FontWeight, IntoElement, ParentElement, RenderOnce,
    SharedString, Styled, Window, div, prelude::*, px,
};
use gpui_kit::assets::IconName;
use gpui_kit::component::{
    ActiveTheme, Icon, Sizable,
    button::{Button, ButtonVariants as _},
    h_flex, v_flex,
    progress::Progress,
};
use util::size::format_file_size;

/// A control handoff from the owner to the card: what a button does.
pub type Run = Rc<dyn Fn(&mut Window, &mut App)>;

/// Where an operation stands beyond running. Presentation vocabulary of the
/// archive jobs domain — `crates/ui` cannot depend on `app_services`, so
/// callers mirror `JobPhase` (+ its pause flag) into this.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum OperationPhase {
    Running,
    Paused,
    /// The engine is parked on an overwrite question (ADR-0003 决定 11);
    /// the bar lane carries the question, the controls carry the answer.
    AwaitingConflict { path: SharedString },
    Done,
    Cancelled { detail: SharedString },
    Failed { detail: SharedString },
}

impl OperationPhase {
    /// Whether the card should show a bar lane — running states only, the
    /// ely original's rule; finished and conflict cards end or pause the bar.
    pub fn is_running(&self) -> bool {
        matches!(self, OperationPhase::Running | OperationPhase::Paused)
    }
}

/// The detail line under the bar, `(false, true)` meaning painted danger:
/// a real total reads "moved of all", no estimate reads what moved so far,
/// and an ending phase reads its own story with the bytes line standing
/// down (a conflict parks the line while it holds the bar lane).
fn detail(phase: &OperationPhase, bytes: Option<(u64, u64)>) -> Option<(SharedString, bool)> {
    let (text, danger) = match phase {
        OperationPhase::Done => {
            bytes.map(|(_, total)| (format!("共 {}", format_file_size(total, true)), false))?
        }
        OperationPhase::Cancelled { detail } => (detail.to_string(), false),
        OperationPhase::Failed { detail } => (detail.to_string(), true),
        OperationPhase::AwaitingConflict { .. } => return None,
        OperationPhase::Running | OperationPhase::Paused => {
            let (moved, total) = bytes?;
            if total > 0 {
                (
                    format!(
                        "{}/{}",
                        format_file_size(moved, true),
                        format_file_size(total, true)
                    ),
                    false,
                )
            } else {
                (format!("已处理 {}", format_file_size(moved, true)), false)
            }
        }
    };
    Some((text.into(), danger))
}

/// The icon ahead of the headline: the caller's, or the phase's `(name,
/// tone_speaks)` — a tone-speaking icon paints in its severity color, a
/// plain one in the foreground.
fn icon(phase: &OperationPhase, chosen: Option<IconName>) -> (IconName, bool) {
    match chosen {
        Some(name) => (name, false),
        None => match phase {
            OperationPhase::Done => (IconName::CircleCheck, true),
            OperationPhase::Cancelled { .. } => (IconName::Ban, true),
            OperationPhase::Failed { .. } => (IconName::CircleX, true),
            OperationPhase::AwaitingConflict { .. } => (IconName::CircleAlert, true),
            OperationPhase::Paused => (IconName::CirclePause, false),
            OperationPhase::Running => (IconName::Package, false),
        },
    }
}

impl RenderOnce for FileOperationProgress {
    fn render(self, _: &mut Window, cx: &mut App) -> impl IntoElement {
        let theme = cx.theme();
        let headline: SharedString = match &self.phase {
            OperationPhase::Paused => format!("{}，已暂停", self.headline).into(),
            _ => self.headline.clone(),
        };
        let (icon, tone_speaks) = icon(&self.phase, self.icon);
        let tone = match &self.phase {
            OperationPhase::Done => theme.success,
            OperationPhase::Cancelled { .. } => theme.warning,
            OperationPhase::Failed { .. } => theme.danger,
            OperationPhase::AwaitingConflict { .. } => theme.warning,
            _ => {
                if tone_speaks {
                    theme.muted_foreground
                } else {
                    theme.foreground
                }
            }
        };
        let button =
            |key: &'static str, label: &'static str, run: Option<Run>, danger: bool| {
                let jug_id = self.id.clone();
                run.map(move |run: Run| {
                    let button =
                        Button::new((jug_id.clone(), key)).label(label).on_click(
                            move |_, window, cx| run(window, cx),
                        );
                    (if danger { button.danger() } else { button.ghost() }).small()
                })
            };
        let mut controls: Vec<AnyElement> = match &self.phase {
            OperationPhase::Running => {
                [
                    button("pause", "暂停", self.on_pause.clone(), false),
                    button("cancel", "取消", self.on_cancel.clone(), false),
                ]
                .into_iter()
                .flatten()
                .map(IntoElement::into_any_element)
                .collect()
            }
            OperationPhase::Paused => {
                [
                    button("resume", "继续", self.on_resume.clone(), false),
                    button("cancel", "取消", self.on_cancel.clone(), false),
                ]
                .into_iter()
                .flatten()
                .map(IntoElement::into_any_element)
                .collect()
            }
            OperationPhase::AwaitingConflict { .. } => {
                [
                    button("overwrite", "覆盖", self.on_overwrite.clone(), true),
                    button("skip", "跳过", self.on_skip.clone(), false),
                    button("cancel", "取消", self.on_cancel.clone(), false),
                ]
                .into_iter()
                .flatten()
                .map(IntoElement::into_any_element)
                .collect()
            }
            _ => Vec::new(),
        };
        // While the engine is parked on an overwrite question, the bar lane
        // carries the question instead; the answers sit in the controls.
        let lane: AnyElement = match &self.phase {
            OperationPhase::AwaitingConflict { path } => div()
                .flex_1()
                .min_w_0()
                .text_sm()
                .text_color(theme.muted_foreground)
                .truncate()
                .child(format!("等待确认：{path}"))
                .into_any_element(),
            OperationPhase::Running => {
                let (moved, total) = self.bytes.unwrap_or_default();
                let bar = if total > 0 {
                    Progress::new((self.id.clone(), "bar"))
                        .value((moved as f32 / total as f32 * 100.0).min(100.0))
                } else {
                    Progress::new((self.id.clone(), "bar")).loading(true)
                };
                h_flex()
                    .flex_1()
                    .min_w_0()
                    .items_center()
                    .gap_2()
                    .child(bar)
                    .into_any_element()
            }
            _ => div().flex_1().into_any_element(),
        };
        let detail = detail(&self.phase, self.bytes);
        let running = self.phase.is_running();
        controls.shrink_to_fit();
        v_flex()
            .w_full()
            .gap_2()
            .p_4()
            .rounded(theme.radius_lg)
            .border_1()
            .border_color(theme.border)
            .child(
                h_flex()
                    .flex_wrap()
                    .items_center()
                    .justify_between()
                    .gap_2()
                    .child(
                        h_flex()
                            .flex_1()
                            .min_w_0()
                            .items_center()
                            .gap_3()
                            .child(Icon::new(icon).size(px(20.)).text_color(tone))
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_sm()
                                    .text_color(theme.foreground)
                                    .truncate()
                                    .child(headline),
                            ),
                    )
                    .when(!controls.is_empty(), |row| row.children(controls)),
            )
            .when(self.phase.is_running(), |card| card.child(lane))
            .children(detail.map(|(text, danger)| {
                div()
                    .text_sm()
                    .text_color(if danger { theme.danger } else { theme.muted_foreground })
                    .truncate()
                    .child(text)
            }))
            .children(self.current.filter(|_| running).map(|name| {
                div()
                    .text_sm()
                    .text_color(theme.muted_foreground)
                    .truncate()
                    .child(name)
            }))
    }
}

/// A copy or a move under way: what it does, a bar, the bytes done of all, and the file it takes now. Pause or resume and cancel while it runs; an overwrite question swaps the bar for its answer; done or failed, the card says so in the severity tone.
///
/// ```
/// use ui::components::file_operation::{FileOperationProgress, OperationPhase};
///
/// let extract = FileOperationProgress::new("extract", "正在解压 backup.7z")
///     .bytes((4_000_000, 9_000_000))
///     .current("IMG_7.jpg")
///     .on_cancel(|_, _| {});
/// ```
#[derive(IntoElement)]
pub struct FileOperationProgress {
    id: ElementId,
    headline: SharedString,
    icon: Option<IconName>,
    phase: OperationPhase,
    bytes: Option<(u64, u64)>,
    current: Option<SharedString>,
    on_pause: Option<Run>,
    on_resume: Option<Run>,
    on_cancel: Option<Run>,
    on_overwrite: Option<Run>,
    on_skip: Option<Run>,
}

impl FileOperationProgress {
    /// One operation doing `headline`, initially running.
    pub fn new(id: impl Into<ElementId>, headline: impl Into<SharedString>) -> Self {
        Self {
            id: id.into(),
            headline: headline.into(),
            icon: None,
            phase: OperationPhase::Running,
            bytes: None,
            current: None,
            on_pause: None,
            on_resume: None,
            on_cancel: None,
            on_overwrite: None,
            on_skip: None,
        }
    }

    /// Bytes moved of the estimated total so far. A zero total renders the
    /// bar indeterminate — estimates can legitimately start at zero. An
    /// overshooting estimate just fills the bar; engine estimates routinely
    /// lag the real bytes, so no alarm, and the bar clamps at full.
    pub fn bytes(mut self, (moved, total): (u64, u64)) -> Self {
        self.bytes = Some((moved, total));
        self
    }

    /// Where the operation stands beyond running.
    pub fn phase(mut self, phase: OperationPhase) -> Self {
        self.phase = phase;
        self
    }

    /// The file it takes now.
    pub fn current(mut self, name: impl Into<SharedString>) -> Self {
        self.current = Some(name.into());
        self
    }

    /// An icon ahead of the headline; the phase picks one otherwise.
    pub fn icon(mut self, icon: IconName) -> Self {
        self.icon = Some(icon);
        self
    }

    /// Offers to pause.
    pub fn on_pause(mut self, handler: impl Fn(&mut Window, &mut App) + 'static) -> Self {
        self.on_pause = Some(Rc::new(handler));
        self
    }

    /// Offers to resume.
    pub fn on_resume(mut self, handler: impl Fn(&mut Window, &mut App) + 'static) -> Self {
        self.on_resume = Some(Rc::new(handler));
        self
    }

    /// Offers to cancel.
    pub fn on_cancel(mut self, handler: impl Fn(&mut Window, &mut App) + 'static) -> Self {
        self.on_cancel = Some(Rc::new(handler));
        self
    }

    /// Offers to answer the overwrite question with overwrite.
    pub fn on_overwrite(mut self, handler: impl Fn(&mut Window, &mut App) + 'static) -> Self {
        self.on_overwrite = Some(Rc::new(handler));
        self
    }

    /// Offers to answer the overwrite question with skip.
    pub fn on_skip(mut self, handler: impl Fn(&mut Window, &mut App) + 'static) -> Self {
        self.on_skip = Some(Rc::new(handler));
        self
    }
}

#[cfg(test)]
mod tests {
    use gpui::SharedString;
    use gpui_kit::assets::IconName;

    use super::{FileOperationProgress, OperationPhase, detail, icon};
    use gpui::{ParentElement as _, Styled as _, div};

    #[test]
    fn running_states_carry_the_byte_story() {
        let (text, danger) =
            detail(&OperationPhase::Running, Some((1_500_000, 10_000_000))).unwrap();
        assert_eq!((text.to_string(), danger), ("1.5MB/10.0MB".to_string(), false));

        let (text, _) = detail(&OperationPhase::Running, Some((600_000, 0))).unwrap();
        assert_eq!(text, "已处理 600.0KB");

        // No estimate, no detail: the card stands without the line.
        assert_eq!(detail(&OperationPhase::Running, None), None);

        let (text, _) = detail(&OperationPhase::Paused, Some((0, 10_000_000))).unwrap();
        assert_eq!(text, "0B/10.0MB");
    }

    #[test]
    fn ending_phases_tell_their_own_story() {
        let (text, danger) =
            detail(&OperationPhase::Done, Some((1_500_000, 20_000_000))).unwrap();
        assert_eq!((text.to_string(), danger), ("共 20.0MB".to_string(), false));

        let (text, danger) = detail(
            &OperationPhase::Cancelled {
                detail: "目标文件可能不完整。".into(),
            },
            Some((1_500_000, 20_000_000)),
        )
        .unwrap();
        assert_eq!(
            (text.to_string(), danger),
            ("目标文件可能不完整。".to_string(), false)
        );

        let (text, danger) = detail(
            &OperationPhase::Failed {
                detail: "拒绝访问".into(),
            },
            None,
        )
        .unwrap();
        assert_eq!((text.to_string(), danger), ("拒绝访问".to_string(), true));

        // A conflict parks the detail line while it holds the bar lane.
        assert_eq!(
            detail(
                &OperationPhase::AwaitingConflict { path: SharedString::from("a.7z") },
                None
            ),
            None
        );
    }

    #[test]
    fn severity_icons_arrive_unbidden() {
        let (name, tone) = icon(&OperationPhase::Done, None);
        assert_eq!((name, tone), (IconName::CircleCheck, true));
        let (name, tone) = icon(&OperationPhase::Failed { detail: SharedString::from("d") }, None);
        assert_eq!((name, tone), (IconName::CircleX, true));
        let (name, tone) = icon(&OperationPhase::Running, None);
        assert_eq!((name, tone), (IconName::Package, false));
        // A chosen icon wins over the phase's.
        let (name, tone) = icon(&OperationPhase::Running, Some(IconName::FolderOpen));
        assert_eq!((name, tone), (IconName::FolderOpen, false));
    }

    /// The tests render, so the gpui-kit theme global must exist.
    fn setup(cx: &mut gpui::TestAppContext) {
        cx.update(|cx| gpui_kit::init(cx));
    }

    /// The test platform never runs next-frame callbacks; a refresh stands
    /// in for the display link.
    fn settle(cx: &mut gpui::VisualTestContext) {
        cx.run_until_parked();
        cx.update(|window, _| window.refresh());
        cx.run_until_parked();
    }

    #[gpui::test]
    fn the_full_builder_chain_renders(cx: &mut gpui::TestAppContext) {
        setup(cx);
        struct Builder;
        impl gpui::Render for Builder {
            fn render(
                &mut self,
                _: &mut gpui::Window,
                _: &mut gpui::Context<Self>,
            ) -> impl gpui::IntoElement {
                let conflict_phase = || OperationPhase::AwaitingConflict {
                    path: "a.7z".into(),
                };
                div().w(gpui::px(420.0)).children([
                    FileOperationProgress::new("full", "正在解压 backup.7z")
                        .bytes((1_500_000, 10_000_000))
                        .current("IMG_7.jpg")
                        .on_pause(|_, _| {})
                        .on_resume(|_, _| {})
                        .on_cancel(|_, _| {})
                        .on_overwrite(|_, _| {})
                        .on_skip(|_, _| {}),
                    FileOperationProgress::new("paused", "正在解压 backup.7z")
                        .bytes((0, 10_000_000))
                        .phase(OperationPhase::Paused),
                    FileOperationProgress::new("estimated", "正在解压 backup.7z")
                        .bytes((600_000, 0)),
                    FileOperationProgress::new("conflict", "正在解压 backup.7z")
                        .bytes((600_000, 10_000_000))
                        .phase(conflict_phase()),
                    FileOperationProgress::new("done", "正在解压 backup.7z")
                        .bytes((10_000_000, 10_000_000))
                        .phase(OperationPhase::Done),
                    FileOperationProgress::new("cancelled", "正在解压 backup.7z")
                        .bytes((1_500_000, 10_000_000))
                        .phase(OperationPhase::Cancelled {
                            detail: "目标文件可能不完整。".into(),
                        }),
                    FileOperationProgress::new("failed", "正在解压 backup.7z")
                        .phase(OperationPhase::Failed {
                            detail: "拒绝访问".into(),
                        }),
                ])
            }
        }
        let (_, mut cx) = cx.add_window_view(|_, _| Builder);
        settle(&mut cx);
    }
}
