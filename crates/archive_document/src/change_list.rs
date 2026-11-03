//! The change list (hosted panel): one row per dirty entry, honoring the
//! session's one-commit model. Rows discard individually (the session
//! restores the work dir); committing stays on the toolbar.

use crate::ArchiveDocument;
use ely_core::buttons::Button;
use ely_core::feedback::EmptyState;
use ely_core::shell::open_hosted;
use ely_core::typography::Caption;
use gpui::prelude::FluentBuilder as _;
use gpui::{
    App, AppContext as _, Context, IntoElement, ParentElement, Render, Styled, Subscription,
    WeakEntity, Window, div, px, size,
};
use gpui_kit::component::{h_flex, v_flex};
use gpui_util::ResultExt;
use session::ChangeEntry;
use vfs::DirtyState;

/// Opens the hosted change list for `document`.
pub(crate) fn open(document: WeakEntity<ArchiveDocument>, _window: &mut Window, cx: &mut App) {
    let view = cx.new(|cx| ChangeListPanel::new(document, cx));
    open_hosted("变更列表", size(px(560.0), px(420.0)), view, cx).log_err();
}

/// The pending changes of one document, discardable row by row.
pub struct ChangeListPanel {
    document: WeakEntity<ArchiveDocument>,
    /// The summary rides the document's notify (state changes, watcher
    /// churn after external edits).
    _observer: Option<Subscription>,
}

impl ChangeListPanel {
    // `new` stays crate-internal; `open` is the only external constructor.
    pub(crate) fn new(document: WeakEntity<ArchiveDocument>, cx: &mut Context<Self>) -> Self {
        let observer = document
            .upgrade()
            .map(|document| cx.observe(&document, |_, _, cx| cx.notify()));
        Self {
            document,
            _observer: observer,
        }
    }

    /// The change rows while the document is open.
    pub(crate) fn rows(&self, cx: &App) -> Vec<ChangeEntry> {
        self.document
            .upgrade()
            .map(|document| {
                let document = document.read(cx);
                document
                    .session()
                    .map(|session| {
                        session
                            .lock()
                            .unwrap_or_else(|poisoned| poisoned.into_inner())
                            .changes()
                    })
                    .unwrap_or_default()
            })
            .unwrap_or_default()
    }

    fn discard_row(&mut self, id: vfs::NodeId, cx: &mut Context<Self>) {
        self.document
            .update(cx, |document, cx| document.discard_change(id, cx))
            .ok();
    }

    fn render_row(
        &mut self,
        row: &ChangeEntry,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let row = row.clone();
        let state = match row.state {
            DirtyState::Added => "新增",
            DirtyState::Modified => "修改",
            DirtyState::Deleted => "删除",
            DirtyState::Renamed => "重命名",
        };
        let id = row.id;
        let discard = {
            let this = cx.weak_entity();
            Button::new(("change-discard", id.as_u64()), "放弃").on_click(move |_, _, cx| {
                this.update(cx, |panel, cx| panel.discard_row(id, cx)).ok();
            })
        };
        h_flex()
            .justify_between()
            .child(div().text_sm().child(format!("{state}　{}", row.path)))
            .child(discard)
    }
}

impl Render for ChangeListPanel {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let rows = self.rows(cx);
        let empty = rows.is_empty();
        v_flex()
            .size_full()
            .p_4()
            .gap_2()
            .children((!empty).then(|| Caption::new("待提交变更（提交走工具栏）")))
            .children(
                rows.into_iter()
                    .map(|row| self.render_row(&row.clone(), cx)),
            )
            .when(empty, |panel| {
                panel.child(
                    EmptyState::new(
                        "changes-empty",
                        ely_core::primitives::IconName::Package,
                        "没有待提交的变更",
                    )
                    .body("在文档里添加、修改或删除条目后会出现在这里。"),
                )
            })
    }
}
