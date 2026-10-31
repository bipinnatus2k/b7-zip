//! The About dialog (帮助 → 关于 Bit7zFM): ely's `Dialog` — a title card
//! with the tagline, the version line and one closing action. Rendered by
//! [`crate::app_host::AppHost`] while `about_open`; Escape, the scrim and
//! the ✕ all run the owner's close through ely's dialog contract.

use gpui::{App, IntoElement, ParentElement, RenderOnce, SharedString, Window};

use ely_core::buttons::Button;
use ely_core::overlays::Dialog;
use ely_core::typography::Label;

/// The app tagline, quiet by ely's palette discipline: color carries
/// meaning, not decoration.
const TAGLINE: &str = "7-Zip 风格的压缩包管理器,基于 GPUI 与 bit7z 构建。";

/// The About dialog. Stateless: it renders ely's `Dialog` with the app
/// tagline, the version line and one primary 关闭 action; `on_close` runs
/// on Escape, the scrim, the ✕ and the 关闭 action, per ely's close
/// contract.
#[derive(IntoElement)]
pub(crate) struct AboutDialog {
    on_close: Box<dyn Fn(&mut Window, &mut App)>,
}

impl AboutDialog {
    pub(crate) fn new(on_close: impl Fn(&mut Window, &mut App) + 'static) -> Self {
        Self {
            on_close: Box::new(on_close),
        }
    }
}

impl RenderOnce for AboutDialog {
    fn render(self, _: &mut Window, _: &mut App) -> impl IntoElement {
        let version: SharedString = format!("版本 {}", env!("CARGO_PKG_VERSION")).into();

        Dialog::new("about", "关于 Bit7zFM", self.on_close)
            .detail(TAGLINE)
            .child(Label::new(version))
            .action(|close| {
                Button::new("about-close", "关闭")
                    .primary()
                    .on_click(move |_, window, cx| close(window, cx))
            })
    }
}
