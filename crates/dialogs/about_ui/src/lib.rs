use gpui::{App, AppContext, Bounds, Context, Entity, InteractiveElement, IntoElement, ParentElement, Render, SharedString, Styled, TitlebarOptions, Window, WindowBounds, WindowKind, WindowOptions, div, px, size};
use gpui_kit::component::Root;
use gpui_util::ResultExt;

pub struct AboutDialog {
    pub title: String,
}

impl AboutDialog {
    pub fn new(title: impl Into<String>) -> Self {
        Self { title: title.into() }
    }

    pub fn view(title: SharedString, cx: &mut App) -> Entity<AboutDialog> {
        cx.new(|_cx| {
            Self::new(title)
        })
    }

    pub fn show(cx: &mut App) {
        let title = "About";
        let size = size(px(360.0), px(400.0));
        let options = WindowOptions {
            window_bounds: Some(WindowBounds::Windowed(Bounds::centered(None, size, cx))),
            titlebar: Some(TitlebarOptions{
                title: SharedString::from(title).into(),
                appears_transparent: false,
                traffic_light_position: None,
            }),
            kind: WindowKind::Dialog,
            is_resizable: false,
            is_minimizable: false,
            ..Default::default()
        };
        let handle = cx.open_window(options, |window, cx| {
            let content = Self::view(SharedString::from(title), cx);
            let focus = cx.focus_handle();
            window.focus(&focus, cx);
            cx.new(|cx| Root::new(content, window,cx, /* &mut Context<'_, Root> */))
        }).log_err().expect("Failed to open window");
    }
}

impl Render for AboutDialog {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        /// The app tagline, quiet by ely's palette discipline: color carries
        /// meaning, not decoration.
        const TAGLINE: &str = "7-Zip 风格的压缩包管理器,基于 GPUI 与 bit7z 构建。";

        let dialog = ely_core::shell::AboutDialog::new("Bit7zFM", "")
            .description(TAGLINE)
            .link("Website", "https://example.com")
            .copyright("© 2026 Ely");

        div()
            .id("about-dialog")
            .size_full()
            .on_key_down(|event, window, _| {
                if event.keystroke.key == "escape" {
                    window.remove_window();
                }
            })
            .child(dialog)
    }
}

