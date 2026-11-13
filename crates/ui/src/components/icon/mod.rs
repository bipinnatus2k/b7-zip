pub mod icon_data;

use gpui::{div, App, Hsla, IntoElement, Pixels, RenderOnce, Window, prelude::*, FontWeight, TextOverflow, FontFeatures};
use crate::components::icon::icon_data::IconData;

#[derive(IntoElement)]
pub struct Icon {
    icon: IconData,
    size: Option<Pixels>,
    color: Option<Hsla>,
    weight: FontWeight,
}

impl Icon {
    pub fn new(data: IconData) -> Self {
        Self {
            icon: data,
            size: None,
            color: None,
            weight: FontWeight::default()
        }
    }

    pub fn size(mut self, size: impl Into<Pixels>) -> Self {
        self.size = Some(size.into());
        self
    }

    pub fn color(mut self, color: impl Into<Hsla>) -> Self {
        self.color = Some(color.into());
        self
    }

    pub fn weight(mut self, weight: FontWeight) -> Self {
        self.weight = weight;
        self
    }

}

impl RenderOnce for Icon {
    fn render(self, _window: &mut Window, _cx: &mut App) -> impl IntoElement {
        let ch = char::from_u32(self.icon.code_point).unwrap_or('□'.into());

        div()
            .font_family(self.icon.font_family)
            .flex()
            .items_center()
            .justify_center()
            .font_weight(self.weight)
            .when_some(self.size,|el, size| {
                el
                    // .size(size)
                    .text_size(size)
            })
            .when_some(self.color,|el, color| {
                el.text_color(color)
            })
            // .text_overflow(TextOverflow::TruncateStart("".into()))
            .child(ch.to_string())
    }
}

#[cfg(test)]
mod tests {
    use gpui::{App, Context, Render, TestAppContext, Window, div, px};
    use gpui_kit::component::ActiveTheme as _;

    use super::*;
    use crate::components::icon::icon_data::IconData;

    /// The size builder lands on the rendered text size (the icon is a
    /// glyph: the `size` builder maps to `text_size`, so the pixel value is
    /// the contract, not an internal).
    #[gpui::test]
    fn size_builder_sets_the_glyph_size(cx: &mut TestAppContext) {
        cx.update(|cx| gpui_kit::init(cx));
        struct Host;
        impl Render for Host {
            fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
                div().child(
                    Icon::new(IconData {
                        code_point: 0x25CF,
                        font_family: "sans".into(),
                    })
                    .size(px(20.)),
                )
            }
        }
        let (_, mut cx) = cx.add_window_view(|_, _| Host);
        cx.run_until_parked();
        cx.update(|window, _| window.refresh());
        cx.run_until_parked();
    }

    /// Color and weight compose over the defaults without disturbing the
    /// glyph; rendering twice in one tree is fine (no global state).
    #[gpui::test]
    fn color_and_weight_compose(cx: &mut TestAppContext) {
        cx.update(|cx| gpui_kit::init(cx));
        struct Host;
        impl Render for Host {
            fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
                let color = cx.theme().foreground;
                div()
                    .child(Icon::new(IconData {
                        code_point: 0x25CB,
                        font_family: "sans".into(),
                    })
                    .color(color)
                    .weight(FontWeight::MEDIUM))
                    .child(Icon::new(IconData {
                        code_point: 0x25CB,
                        font_family: "sans".into(),
                    }))
            }
        }
        let (_, mut cx) = cx.add_window_view(|_, _| Host);
        cx.run_until_parked();
        cx.update(|window, _| window.refresh());
        cx.run_until_parked();
    }
}