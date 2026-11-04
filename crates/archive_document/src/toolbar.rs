//! The document toolbar segment: navigate-up plus the archive path
//! breadcrumb. It views the active tab and shows itself only while an
//! archive document is front-and-center.

use crate::{ArchiveDocument, display_name as display_name_of};
use ely_core::buttons::{Button, IconButton};
use ely_core::navigation::{Breadcrumb, Crumb};
use ely_core::primitives::IconName;
use gpui::{
    Context, EventEmitter, IntoElement, ParentElement, Render, SharedString, Styled, WeakEntity,
    Window, div,
};
use gpui_kit::component::h_flex;
use workspace_core::item::{Item, ItemHandle};
use workspace_core::toolbar::{ToolbarItemEvent, ToolbarItemLocation, ToolbarItemView};

/// The breadcrumb and navigate-up control for the active archive document.
pub struct DocumentToolbarItem {
    document: Option<WeakEntity<ArchiveDocument>>,
    /// Live updates ride the document's notify (state changes and
    /// navigations both announce through it).
    _observer: Option<gpui::Subscription>,
}

impl DocumentToolbarItem {
    pub fn new() -> Self {
        Self {
            document: None,
            _observer: None,
        }
    }
}

impl Default for DocumentToolbarItem {
    fn default() -> Self {
        Self::new()
    }
}

impl EventEmitter<ToolbarItemEvent> for DocumentToolbarItem {}

impl ToolbarItemView for DocumentToolbarItem {
    fn set_active_pane_item(
        &mut self,
        active_pane_item: Option<&dyn ItemHandle>,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) -> ToolbarItemLocation {
        let document =
            active_pane_item.and_then(|item| item.to_any().downcast::<ArchiveDocument>().ok());
        let active_id = document.as_ref().map(|d| d.entity_id());
        if active_id != self.document.as_ref().map(|w| w.entity_id()) {
            self._observer = document
                .as_ref()
                .map(|d| cx.observe(d, |_, _, cx| cx.notify()));
            self.document = document.map(|d| d.downgrade());
        }
        if self.document.is_some() {
            ToolbarItemLocation::PrimaryLeft
        } else {
            ToolbarItemLocation::Hidden
        }
    }
}

impl Render for DocumentToolbarItem {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let Some(document) = self.document.as_ref().and_then(|weak| weak.upgrade()) else {
            return div().into_any_element();
        };
        let Some(explorer) = document.read(cx).explorer().cloned() else {
            // Loading/Failed documents carry no path to show yet.
            return div().into_any_element();
        };
        let document_read = document.read(cx);
        let root_label: SharedString = if document_read.is_blank() {
            "新建工作区".into()
        } else {
            display_name_of(document_read.archive_path())
        };
        let current = explorer.read(cx).current_path().to_string();

        let mut crumbs = vec![Crumb::new("", root_label)];
        let mut walked = String::new();
        for segment in current.split('/').filter(|segment| !segment.is_empty()) {
            walked = if walked.is_empty() {
                segment.to_string()
            } else {
                format!("{walked}/{segment}")
            };
            crumbs.push(Crumb::new(walked.clone(), segment));
        }

        let navigate_up = {
            let explorer = explorer.clone();
            IconButton::new("document-navigate-up", IconName::ArrowUp)
                .tooltip("上一级")
                .on_click(move |_, _, cx| {
                    explorer.update(cx, |explorer, cx| explorer.navigate_up(cx));
                })
        };
        let select = explorer.clone();
        let has_comment = document.read(cx).comment().value().is_some();
        let encoding = document.read(cx).encoding_label().map(|label| {
            let document = document.clone();
            Button::new("toolbar-encoding", format!("{label}…")).on_click(move |_, window, cx| {
                document.update(cx, |document, cx| {
                    document.open_encoding_dialog(window, cx);
                });
            })
        });

        let blank = document_read.is_blank();
        let actions = (!blank).then(|| {
            let document = document.clone();
            Button::new("toolbar-extract", "解压…").on_click(move |_, window, cx| {
                document.update(cx, |document, cx| document.open_extract(window, cx));
            })
        });
        let test = (!blank).then(|| {
            let document = document.clone();
            Button::new("toolbar-test", "测试").on_click(move |_, _, cx| {
                document.update(cx, |document, cx| document.submit_test(cx));
            })
        });
        let export = blank.then(|| {
            let document = document.clone();
            Button::new("toolbar-export", "导出…").on_click(move |_, _window, cx| {
                document.update(cx, |document, cx| document.submit_export(cx));
            })
        });
        let properties = {
            let document = document.clone();
            Button::new("toolbar-properties", "属性").on_click(move |_, _, cx| {
                document.update(cx, |document, cx| {
                    super::properties::open(document, cx);
                });
            })
        };
        let comment = has_comment.then(|| {
            let document = document.clone();
            Button::new("toolbar-comment", "注释").on_click(move |_, _, cx| {
                document.update(cx, |document, cx| document.open_comment_viewer(cx));
            })
        });

        h_flex()
            .justify_between()
            .child(h_flex().gap_1().items_center().child(navigate_up).children(encoding).child(
                Breadcrumb::new("document-breadcrumb", crumbs).on_select(
                    move |_level, value: &SharedString, _, cx| {
                        select.update(cx, |explorer, cx| explorer.navigate(value, cx));
                    },
                ),
            ))
            .child(
                h_flex()
                    .gap_1()
                    .items_center()
                    .children(actions)
                    .children(test)
                    .children(export)
                    .child(properties)
                    .children(comment)
                    .children((!blank).then(|| {
                        let document = document.clone();
                        Button::new("toolbar-commit", "提交")
                            .disabled(!document.read(cx).is_dirty(cx))
                            .on_click(move |_, _, cx| {
                                document.update(cx, |document, cx| document.submit_commit(cx));
                            })
                    }))
                    .child({
                        let document = document.clone();
                        Button::new("toolbar-changes", "变更").on_click(move |_, window, cx| {
                            super::change_list::open(document.downgrade(), window, cx);
                        })
                    }),
            )
            .into_any_element()
    }
}
