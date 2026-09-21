use gpui::{div, px, App, Div, ParentElement, SharedString, Styled, AnyElement, IntoElement};
use gpui_kit::component::{ActiveTheme, Icon, IconName, Sizable};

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
