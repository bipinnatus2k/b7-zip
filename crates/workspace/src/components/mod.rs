use gpui::{div, px, App, Div, ElementId, ParentElement, SharedString, Styled, AnyElement, IntoElement, Action};
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::{ActiveTheme, Icon, IconName, Sizable as _, Sizable};

use crate::keymap::WORKSPACE_CONTEXT;

pub(crate) fn info_row(label: &'static str, value: String, cx: &App) -> Div {
    div()
        .flex()
        .flex_row()
        .gap_3()
        .child(
            div()
                .w(px(160.0))
                .flex_shrink_0()
                .text_xs()
                .text_color(cx.theme().muted_foreground)
                .child(label),
        )
        .child(div().text_xs().child(value))
}

/// The element drawn inside a tab: an icon plus a label.
pub(crate) fn panel_title(icon: IconName, label: SharedString) -> AnyElement {
    div()
        .flex()
        .items_center()
        .gap_1p5()
        .child(Icon::new(icon).xsmall())
        .child(label)
        .into_any_element()
}

/// A toolbar button that dispatches a first-class action instead of calling
/// a method on some view: the action's root handler stays the single
/// authority for the command, and the tooltip shows the bound key (if any)
/// without extra wiring. `tab_stop(false)` keeps the click from stealing
/// focus, so a following keyboard shortcut still resolves in place.
///
/// Callers chain `.primary()` / `.disabled()` / `.selected()` on the result
/// as needed. Structural commands that target a specific panel rather than
/// the focused document (open/close center panel) stay direct calls — the
/// action bubble is the wrong tool for those.
pub(crate) fn action_button<A>(id: impl Into<ElementId>, label: impl Into<SharedString>, action: A) -> Button
where
    A: Action + Clone + 'static,
{
    let label = label.into();
    Button::new(id)
        .label(label.clone())
        .ghost()
        .xsmall()
        .tab_stop(false)
        .tooltip_with_action(label, &action, Some(WORKSPACE_CONTEXT))
        .on_click(move |_, window, cx| window.dispatch_action(Box::new(action.clone()), cx))
}
