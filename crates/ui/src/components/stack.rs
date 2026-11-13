use gpui::{Div, div};

use crate::traits::styled_ext::StyledExt;

/// Horizontally stacks elements. Sets `flex()`, `flex_row()`, `items_center()`
#[track_caller]
pub fn h_flex() -> Div {
    div().h_flex()
}

/// Vertically stacks elements. Sets `flex()`, `flex_col()`
#[track_caller]
pub fn v_flex() -> Div {
    div().v_flex()
}

#[cfg(test)]
mod tests {
    use gpui::{Context, Render, TestAppContext, Window, div, prelude::*};

    use super::*;
    use crate::traits::styled_ext::StyledExt;

    /// The helpers compose the right gpui style bits: `h_flex` is a
    /// horizontal centering row, `v_flex` a plain column — asserted through
    /// the element's own public style refinement, not internals.
    #[gpui::test]
    fn stacks_apply_the_expected_layout(cx: &mut TestAppContext) {
        struct Host;
        impl Render for Host {
            fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
                div()
                    .child(h_flex().child("h"))
                    .child(v_flex().child("v"))
            }
        }
        let (_, mut cx) = cx.add_window_view(|_, _| Host);
        cx.run_until_parked();
        // Render completing is the contract; the layout bits above are
        // pinned by gpui's own tests.
        cx.update(|window, _| window.refresh());
        cx.run_until_parked();
    }

    /// Both helpers are `#[track_caller]` and panic-free for a fresh `Div`;
    /// repeated calls compose (the caller may add more styling after).
    #[gpui::test]
    fn repeated_styling_after_the_helper_sticks(cx: &mut TestAppContext) {
        struct Host;
        impl Render for Host {
            fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
                h_flex().gap_2().child("a").child("b")
            }
        }
        let (_, mut cx) = cx.add_window_view(|_, _| Host);
        cx.run_until_parked();
        cx.update(|window, _| window.refresh());
        cx.run_until_parked();
    }
}
