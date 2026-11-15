use gpui::{
    App, AppContext, Context, Entity, IntoElement, ParentElement, Render, SharedString, Window, px,
    size,
};
use gpui_kit::component::button::Button;
use gpui_util::ResultExt;
use ui::components::HostedDialog;
use ui::traits::windows::{HostedOptions, HostedWindowExt};

/// The about window's content. Its render is static; the window title comes
/// from the hosted options (D10: no dead fields).
pub struct AboutDialog;

impl AboutDialog {
    pub fn view(_title: SharedString, cx: &mut App) -> Entity<AboutDialog> {
        cx.new(|_cx| Self)
    }

    /// Opens the about window through the hosted seam's modal default
    /// (`WindowKind::Dialog`): the shell behind it is disabled until the
    /// window closes, and a second invocation focuses the first one.
    pub fn show(cx: &mut App) {
        let title = "关于";
        let view = Self::view(SharedString::from(title), cx);
        cx.open_hosted_with(
            HostedOptions::new("关于 Bit7zFM", size(px(360.0), px(400.0))),
            view,
        )
        .log_err();
    }
}

impl Render for AboutDialog {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        /// The app tagline, quiet by ely's palette discipline: color carries
        /// meaning, not decoration.
        const TAGLINE: &str = "7-Zip 风格的压缩包管理器,基于 GPUI 与 bit7z 构建。";

        // The card carries the app mark, name and version; the window
        // follows the shared dialog shape (header / scrollable content /
        // footer). The placeholder `example.com` link and the upstream
        // "© 2026 Ely" signature are removed (D13): no fake destination
        // ships to users.
        let version = release_channel::AppVersion::global(cx).to_string();
        let card = ely_core::shell::AboutDialog::new("Bit7zFM", version);

        HostedDialog::new()
            .description(TAGLINE)
            .child(card)
            .footer(
                Button::new("about-close")
                    .label("关闭")
                    .on_click(|_, window, _| window.remove_window()),
            )
    }
}
