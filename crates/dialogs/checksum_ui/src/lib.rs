use gpui::{div, Context, IntoElement, Render, Window};

struct ChecksumDialog {
    title: String,
}

impl ChecksumDialog {

    fn new(title: &str) -> ChecksumDialog {
        ChecksumDialog { title: title.to_string() }
    }
}

impl Render for ChecksumDialog {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        div()
    }
}