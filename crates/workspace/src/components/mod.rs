//! The crate's shared UI building blocks: the action button, tab titles,
//! key-value rows, and the form-dialog scaffolding ([`dialog`]). Anything a
//! second view needs is a candidate for this module; the `ui` design-system
//! components (e.g. `ui::components::EmptyState`) stay the first choice
//! before anything is added here.

pub(crate) mod dialog;
pub mod panel;

pub(crate) use dialog::{FormDialog, labeled_field, open_form, prompt_answer};

use gpui::{
    div, px, Action, AnyElement, App, Div, ElementId, IntoElement, ParentElement, SharedString,
    Styled,
};
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::{ActiveTheme, Icon, IconName, Sizable as _};

use crate::keymap::WORKSPACE_CONTEXT;

/// A `label: value` row, the shape every details view (properties,
/// checksums, devtools, settings paths) renders. `label_width` varies per
/// caller; the muted label column is shared.
pub(crate) fn kv_row(
    label: impl Into<SharedString>,
    value: impl Into<SharedString>,
    label_width: f32,
    cx: &App,
) -> Div {
    div()
        .flex()
        .flex_row()
        .gap_3()
        .child(
            div()
                .w(px(label_width))
                .flex_shrink_0()
                .text_xs()
                .text_color(cx.theme().muted_foreground)
                .child(label.into()),
        )
        .child(div().text_xs().child(value.into()))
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
