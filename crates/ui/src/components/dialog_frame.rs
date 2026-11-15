//! The hosted dialog frame: the one place that owns the shared dialog
//! chrome of the project's sub-windows. Every hosted window composes its
//! content through [`HostedDialog`], so margins, the scrollable body and
//! the footer padding live here instead of at every call site.
//!
//! The window's own title bar (from the hosted seam) already carries the
//! title, so the frame renders no `DialogTitle` — visual meaning would
//! repeat. What a dialog wants to say under the title goes through
//! [`HostedDialog::description`].
//!
//! A frame opened with [`HostedDialog::fit_height`] sizes itself to its
//! content: the body keeps its natural height (no scroll owner — nothing
//! overflows by construction) and the height the frame laid out — every
//! segment it owns, insets included — is published to the shared cell
//! whenever it moves, so the owning dialog can resize its window from it
//! (the owner adds the title bar's height).

use gpui::prelude::*;
use gpui::{
    AnyElement, App, Bounds, IntoElement, ParentElement, Pixels, RenderOnce, SharedString,
    StyleRefinement, Styled, Window, div,
};
use gpui_kit::component::dialog::{DialogDescription, DialogFooter, DialogHeader};
use gpui_kit::component::scroll::ScrollableElement as _;
use gpui_kit::component::{StyledExt as _, v_flex};
use std::cell::Cell;
use std::rc::Rc;

/// How far the measured height has to move before it is worth another
/// frame: sub-pixel drift would otherwise ask for a redraw forever.
const HEIGHT_EPSILON: f32 = 0.5;

/// One hosted dialog's chrome: description line, body, optional footer. A
/// value: compose it fresh each render and drop it.
#[derive(IntoElement)]
pub struct HostedDialog {
    style: StyleRefinement,
    description: Option<SharedString>,
    body: Vec<AnyElement>,
    footer: Option<AnyElement>,
    /// Content-fit reporting: the height the frame laid out lands here
    /// whenever it moves (natural layout, no scroll owner).
    fit_height: Option<Rc<Cell<Option<Pixels>>>>,
}

impl HostedDialog {
    pub fn new() -> Self {
        Self {
            style: StyleRefinement::default(),
            description: None,
            body: Vec::new(),
            footer: None,
            fit_height: None,
        }
    }

    /// The muted line under the window title (what the kit `DialogTitle`
    /// would repeat). Omitted for windows that need nothing more.
    pub fn description(mut self, text: impl Into<SharedString>) -> Self {
        self.description = Some(text.into());
        self
    }

    /// The footer actions, already inset (the kit footer's spacing plus the
    /// shared dialog margins).
    pub fn footer(mut self, footer: impl IntoElement) -> Self {
        self.footer = Some(footer.into_any_element());
        self
    }

    /// Sizes the dialog to its content: the height the frame laid out —
    /// every segment it owns, insets included — is published to `report`
    /// whenever it moves. The owning dialog adds its own chrome (the title
    /// bar) and resizes the window from it. While set, the body keeps its
    /// natural height — a content-fit dialog has no scroll owner by
    /// construction.
    pub fn fit_height(mut self, report: Rc<Cell<Option<Pixels>>>) -> Self {
        self.fit_height = Some(report);
        self
    }
}

impl ParentElement for HostedDialog {
    fn extend(&mut self, elements: impl IntoIterator<Item = AnyElement>) {
        self.body.extend(elements);
    }
}

impl Styled for HostedDialog {
    fn style(&mut self) -> &mut StyleRefinement {
        &mut self.style
    }
}

impl RenderOnce for HostedDialog {
    fn render(self, _window: &mut Window, _cx: &mut App) -> impl IntoElement {
        let HostedDialog {
            style,
            description,
            body,
            footer,
            fit_height,
        } = self;

        // Content-fit: the frame itself sizes to its content (the window
        // will be resized to match) — no full-size, no clipping. Fixed: the
        // frame fills the window and the body is the scroll owner (the kit
        // scrollable draws its bar).
        let content_fit = fit_height.is_some();

        v_flex()
            // The caller's style refines the frame; the frame's own sizing
            // (content-fit or window-filling) stays authoritative.
            .refine_style(&style)
            .when(content_fit, |frame| frame.h_auto())
            .when(!content_fit, |frame| frame.size_full().overflow_hidden())
            .child(
                DialogHeader::new()
                    .px_4()
                    .pt_3()
                    .child(DialogDescription::new().children(description)),
            )
            .child(
                div()
                    .id("dialog-frame-body")
                    .when_else(
                        content_fit,
                        |frame| frame.flex().flex_col().px_4().py_2().h_auto(),
                        |x| x.flex_1().min_h_0().px_4().py_2().overflow_y_scroll(),
                    )
                    .children(body),
            )
            .when_some(footer, |this, t| {
                this.child(DialogFooter::new().px_4().py_3().child(t))
            })
            // The measurement reads the frame's own segments, so the owner
            // gets the height the window needs: description, body and
            // footer, each with its insets.
            .when_some(fit_height, |frame, report| {
                frame.on_children_prepainted(move |segments, window, _| {
                    publish_height(&report, &segments, window);
                })
            })
    }
}

/// Publishes the height the frame laid out to the owner of a content-fit
/// dialog.
///
/// The segments are the frame's own children — the description line, the
/// body and the footer — as GPUI laid them out; their insets belong to
/// their own bounds, so their sum is the height the window needs. A moved
/// height asks for another frame, so the owner sees the new value instead
/// of waiting for an unrelated redraw.
fn publish_height(
    report: &Rc<Cell<Option<Pixels>>>,
    segments: &[Bounds<Pixels>],
    window: &mut Window,
) {
    let height = segments
        .iter()
        .map(|segment| segment.size.height)
        .sum::<Pixels>();
    let moved = report
        .get()
        .map(|previous| (f32::from(previous) - f32::from(height)).abs() > HEIGHT_EPSILON)
        .unwrap_or(true);
    if moved {
        report.set(Some(height));
        window.request_animation_frame();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::{TestAppContext, WindowBounds, WindowOptions, px, size};
    use gpui_kit::init as kit_init;

    /// The view the fit frame is measured in: it rebuilds the frame every
    /// frame, the way the hosted dialogs do.
    struct FrameView {
        report: Rc<Cell<Option<Pixels>>>,
    }

    impl gpui::Render for FrameView {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            HostedDialog::new()
                .description("描述行")
                .fit_height(self.report.clone())
                .child(div().h(px(80.0)).child("内容"))
                .footer(div())
        }
    }

    /// 高度跟随窗体内容: the fit_height frame publishes the height it laid
    /// out — every segment it owns, insets included — through the shared
    /// cell, the value the owning dialog uses to resize the window (plus
    /// the title bar).
    #[gpui::test]
    fn fit_height_frame_reports_measured_height(cx: &mut TestAppContext) {
        cx.update(|cx| kit_init(cx));
        let measured = Rc::new(Cell::new(None::<Pixels>));

        let (window, _) = cx.update(|cx| {
            let report = measured.clone();
            gpui_kit::open_window(
                WindowOptions {
                    window_bounds: Some(WindowBounds::Windowed(Bounds::new(
                        gpui::point(px(0.0), px(0.0)),
                        size(px(400.0), px(300.0)),
                    ))),
                    ..Default::default()
                },
                cx,
                |_, cx| cx.new(|_| FrameView { report }),
            )
            .expect("open fit frame window")
        });

        cx.run_until_parked();
        let height = measured
            .get()
            .expect("prepaint must report the frame height");

        // The frame's height is the sum of its segments: the body's content
        // (80 px) plus the body's own vertical insets (0.5rem top and
        // bottom), the description line and the footer.
        let rem = window
            .update(cx, |_, window, _| window.rem_size())
            .expect("the fit window is alive");
        assert!(
            height >= px(80.0) + rem,
            "the reported height must cover the body and its insets: {height:?}"
        );
        // The content fits the window, so the reported height is the
        // content's — not the window's.
        assert!(
            height < px(300.0),
            "the reported height must be the content's, not the window's: {height:?}"
        );

        // The content-fit frame does not fill the window: it sizes to its
        // content, so the window's viewport stays what it was until the
        // owner resizes it.
        window
            .update(cx, |_, window, _| {
                assert_eq!(window.viewport_size().height, px(300.0));
            })
            .expect("the fit window is alive");
    }
}
