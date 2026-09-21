use gpui::{div, Context, IntoElement, Render, Window};

struct NewArchiveDialog {
    title: String,
}

impl NewArchiveDialog {
    fn new(title: &str) -> NewArchiveDialog {
        NewArchiveDialog { title: title.to_string() }
    }
}

impl Render for NewArchiveDialog {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        div()
    }
}