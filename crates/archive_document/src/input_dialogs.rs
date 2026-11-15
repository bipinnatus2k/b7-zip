//! The one-field entry dialogs (hosted): renaming an entry and creating a
//! folder. Both commit through the document's session; the veto stays local
//! (empty or path-crossing names), matching the new-archive dialog's shape.

use crate::ArchiveDocument;
use ely_core::buttons::Button;
use ely_core::forms::{Input, InputEvent, TextInput};
use gpui::{
    App, AppContext as _, Context, Entity, FocusHandle, Focusable, IntoElement,
    ParentElement, Render, Styled, WeakEntity, Window, div, px, size,
};
use gpui_kit::component::h_flex;
use gpui_util::ResultExt;
use ui::components::HostedDialog;
use ui::traits::windows::HostedWindowExt;

/// What a confirmed dialog does. The dialogs branch on kind instead of
/// carrying closures: both flows run inside the document's own update.
pub(crate) enum InputIntent {
    Rename { old_path: String },
    NewFolder { current: String },
}

/// One text field with a titled commit; the shared view of the two dialogs.
struct InputDialog {
    input: Entity<TextInput>,
    document: WeakEntity<ArchiveDocument>,
    kind: InputIntent,
    focus: FocusHandle,
    /// The field's Enter emits `InputEvent::Submit`; this bridge commits.
    /// Owned by the entity (G16), created in the constructor (G1).
    _submit: gpui::Subscription,
}

impl InputDialog {
    fn new(
        document: WeakEntity<ArchiveDocument>,
        seed: &str,
        kind: InputIntent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let input = cx.new(|cx| {
            let mut input = TextInput::new(window, cx);
            if !seed.is_empty() {
                input.set_text(seed, cx);
            }
            input
        });
        let submit = cx.subscribe_in(&input, window, |this, _, event: &InputEvent, window, cx| {
            if let InputEvent::Submit = event {
                this.commit(&gpui::ClickEvent::default(), window, cx);
            }
        });
        Self {
            input,
            document,
            kind,
            focus: cx.focus_handle(),
            _submit: submit,
        }
    }

    fn commit(&mut self, _event: &gpui::ClickEvent, window: &mut Window, cx: &mut Context<Self>) {
        let text = self.input.read(cx).text().to_string();
        if text.is_empty() || text.contains('/') {
            return;
        }
        self.document
            .update(cx, |document, cx| match &self.kind {
                InputIntent::Rename { old_path } => {
                    let parent = match old_path.rfind('/') {
                        Some(index) => old_path[..index].to_string(),
                        None => String::new(),
                    };
                    let to = if parent.is_empty() {
                        text.clone()
                    } else {
                        format!("{parent}/{text}")
                    };
                    document.rename_entry(old_path, &to, cx);
                }
                InputIntent::NewFolder { current } => {
                    let rel = if current.is_empty() {
                        text.clone()
                    } else {
                        format!("{current}/{text}")
                    };
                    document.create_folder(&rel, cx);
                }
            })
            .ok();
        window.remove_window();
    }
}

impl Focusable for InputDialog {
    fn focus_handle(&self, _cx: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl Render for InputDialog {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        HostedDialog::new()
            .description("输入名称，斜杠不算名称的一部分。")
            .child(
                div()
                    .flex_1()
                    .flex()
                    .flex_col()
                    .justify_center()
                    .child(Input::new(&self.input)),
            )
            .footer(
                h_flex()
                    .justify_end()
                    .gap_2()
                    .child(
                        Button::new("input-cancel", "取消")
                            .on_click(|_, window, _| window.remove_window()),
                    )
                    .child(
                        Button::new("input-confirm", "确定")
                            .primary()
                            .on_click(cx.listener(Self::commit)),
                    ),
            )
    }
}

fn host(
    title: &'static str,
    document: WeakEntity<ArchiveDocument>,
    seed: &str,
    kind: InputIntent,
    window: &mut Window,
    cx: &mut App,
) {
    let view = cx.new(|cx| InputDialog::new(document, seed, kind, window, cx));
    cx.open_hosted(title, size(px(420.0), px(260.0)), view).log_err();
}

/// The rename dialog: `old_path` seeds the field; confirming renames the
/// entry under its existing parent.
pub(crate) fn open_rename(
    document: WeakEntity<ArchiveDocument>,
    old_path: String,
    window: &mut Window,
    cx: &mut App,
) {
    let name = old_path.rsplit('/').next().unwrap_or("").to_string();
    host(
        "重命名",
        document,
        &name,
        InputIntent::Rename { old_path },
        window,
        cx,
    );
}

/// The new-folder dialog: the name lands under the document's given path.
pub(crate) fn open_new_folder(
    document: WeakEntity<ArchiveDocument>,
    current: String,
    window: &mut Window,
    cx: &mut App,
) {
    host(
        "新建文件夹",
        document,
        "",
        InputIntent::NewFolder { current },
        window,
        cx,
    );
}
