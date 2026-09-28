use gpui::{Context, IntoElement, ParentElement, Render, SharedString, Window, App, AppContext, Entity};
use gpui_kit::component::TitleBar;

/// The assembly-supplied custom title-bar view core hosts via
/// `Workspace::set_titlebar_item`. Its `title` is the string core's neutral
/// `render_window_title_format` produced from a template + context, standing in
/// for the OS-window title the real assembly layer would set.
pub(crate) struct AppTitleBar {
    title: SharedString,
}

impl Default for AppTitleBar {
    fn default() -> Self {
        Self {
            title: "".into(),
        }
    }
}

impl AppTitleBar {
    
    pub(crate) fn new() -> Self {
        Self { title: Default::default() }
    }
    
    pub fn new_app(cx: &mut App) -> Entity<AppTitleBar> {
        cx.new(|_cx| {
            Self::new()
        })
    }
    
    
}

impl Render for AppTitleBar {
    fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        TitleBar::new()
            .child(self.title.clone())
    }
}