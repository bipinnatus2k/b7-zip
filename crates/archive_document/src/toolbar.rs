//! The document toolbar segment: the archive document's action buttons.
//! It views the active tab and shows itself only while an archive document
//! is front-and-center. The navigate-up control and the path breadcrumb
//! are not toolbar chrome anymore: they render as the document's own
//! address bar row (`address_bar.rs`), below the tab strip, above the file
//! browser.

use crate::ArchiveDocument;
use ely_core::buttons::Button;
use gpui::prelude::FluentBuilder as _;
use gpui::{
    div, Context, Entity, EventEmitter, IntoElement, ParentElement, Render, Styled, WeakEntity,
    Window,
};
use gpui_kit::component::h_flex;
use workspace_core::item::{Item as _, ItemHandle};
use workspace_core::toolbar::{ToolbarItemEvent, ToolbarItemLocation, ToolbarItemView};

/// The archive document's action buttons for the active tab.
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

        // The observer above is notify-only; this view reads live state
        // every frame (mandate G17), so these are plain per-frame snapshots.
        let blank = document.read(cx).is_blank();
        let has_comment = document.read(cx).comment().value().is_some();
        let dirty = document.read(cx).is_dirty(cx);

        h_flex()
            .gap_1()
            .items_center()
            .when(!blank, |row| {
                row.child(extract_button(&document))
                    .child(test_button(&document))
            })
            .when(blank, |row| row.child(export_button(&document)))
            .child(properties_button(&document))
            .when(has_comment, |row| row.child(comment_button(&document)))
            .when(!blank, |row| row.child(commit_button(&document, dirty)))
            .child(changes_button(&document))
            .into_any_element()
    }
}

fn extract_button(document: &Entity<ArchiveDocument>) -> Button {
    let document = document.clone();
    Button::new("toolbar-extract", "解压…").on_click(move |_, window, cx| {
        document.update(cx, |document, cx| document.open_extract(window, cx));
    })
}

fn test_button(document: &Entity<ArchiveDocument>) -> Button {
    let document = document.clone();
    Button::new("toolbar-test", "测试").on_click(move |_, _, cx| {
        document.update(cx, |document, cx| document.submit_test(cx));
    })
}

fn export_button(document: &Entity<ArchiveDocument>) -> Button {
    let document = document.clone();
    Button::new("toolbar-export", "导出…").on_click(move |_, _, cx| {
        document.update(cx, |document, cx| document.submit_export(cx));
    })
}

fn properties_button(document: &Entity<ArchiveDocument>) -> Button {
    let document = document.clone();
    Button::new("toolbar-properties", "属性…").on_click(move |_, _, cx| {
        document.update(cx, |document, cx| {
            super::properties::open(document, cx);
        });
    })
}

fn comment_button(document: &Entity<ArchiveDocument>) -> Button {
    let document = document.clone();
    Button::new("toolbar-comment", "注释…").on_click(move |_, _, cx| {
        document.update(cx, |document, cx| document.open_comment_viewer(cx));
    })
}

fn commit_button(document: &Entity<ArchiveDocument>, dirty: bool) -> Button {
    let document = document.clone();
    Button::new("toolbar-commit", "提交")
        .disabled(!dirty)
        .on_click(move |_, _, cx| {
            document.update(cx, |document, cx| document.submit_commit(cx));
        })
}

fn changes_button(document: &Entity<ArchiveDocument>) -> Button {
    let document = document.downgrade();
    Button::new("toolbar-changes", "变更…").on_click(move |_, window, cx| {
        super::change_list::open(document.clone(), window, cx);
    })
}
