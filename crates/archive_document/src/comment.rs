//! The archive comment (ADR-0004 DL4): a read-only display of the
//! archive-level comment the engine reads back. `archive_comment` is the
//! engine's whole comment surface — there is no write op — so the dialog is
//! a viewer, not an editor.

use crate::ArchiveDocument;
use gpui::{
    App, AppContext as _, Context, InteractiveElement, IntoElement, ParentElement, Render,
    SharedString, StatefulInteractiveElement, Styled, Window, div, px, size,
};
use gpui_kit::component::v_flex;
use gpui_util::ResultExt as _;
use ui::traits::windows::HostedWindowExt;

/// The comment's load state; only a row that carries a non-empty value
/// renders the surface at all.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum CommentState {
    Loading,
    Loaded(Option<SharedString>),
    Failed(SharedString),
}

impl CommentState {
    /// The comment text while the archive carries one.
    pub(crate) fn value(&self) -> Option<&SharedString> {
        match self {
            CommentState::Loaded(Some(text)) if !text.is_empty() => Some(text),
            _ => None,
        }
    }
}

/// The hosted window's body: one scrollable paragraph.
pub struct CommentView {
    text: SharedString,
}

impl Render for CommentView {
    fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        let text = self.text.clone();
        v_flex().size_full().p_4().child(
            div()
                .id("archive-comment")
                .overflow_y_scroll()
                .text_sm()
                .child(text),
        )
    }
}

/// Opens the hosted comment viewer.
pub(crate) fn open_viewer(comment: SharedString, cx: &mut App) {
    let view = cx.new(|_| CommentView { text: comment });
    cx.open_hosted("归档注释", size(px(420.0), px(300.0)), view).log_err();
}

/// Kicks off the background comment read for a ready document. Blank
/// (workspace-mode) documents carry no archive and never load.
pub(crate) fn load_for(document: &mut ArchiveDocument, cx: &mut Context<ArchiveDocument>) {
    if document.archive_path().as_os_str().is_empty() {
        return;
    }
    document.comment = CommentState::Loading;
    document.comment_generation = document.comment_generation.wrapping_add(1);
    let generation = document.comment_generation;
    let engine = document.engine.clone();
    let archive = document.archive_path().to_path_buf();
    let password;
    {
        let Some(session) = document.session().cloned() else {
            return;
        };
        let guarded = session
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        password = guarded.password().cloned();
    }
    let raw = cx.background_spawn(async move {
        engine
            .archive_comment(&archive, password.as_ref())
            .map(|comment: Option<String>| comment.map(SharedString::from))
    });
    cx.spawn(async move |this, cx| {
        let loaded = raw.await;
        this.update(cx, |document, cx| {
            if document.comment_generation != generation {
                return; // a retry/reopen superseded this read
            }
            document.comment = match loaded {
                Ok(comment) => CommentState::Loaded(comment),
                Err(error) => CommentState::Failed(error.to_string().into()),
            };
            cx.notify();
        })
        .ok();
    })
    .detach();
}
