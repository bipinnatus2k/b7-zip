//! The address bar: navigate-up, the archive path breadcrumb and the
//! document's filename-encoding chip, as an independent entity (it used to
//! share the toolbar's button row). The document hosts this bar and renders
//! it as the full-width header line above the file browser — directly below
//! the pane's tab strip. Live updates ride the document's notify (state
//! changes and navigations both announce through the document, observed
//! here).

use crate::{ArchiveDocument, display_name as display_name_of};
use ely_core::buttons::{Button, IconButton};
use ely_core::navigation::{Breadcrumb, Crumb};
use ely_core::primitives::IconName;
use gpui::{
    Context, Entity, IntoElement, ParentElement, Render, SharedString, Styled, Window, div,
};
use gpui_kit::component::ActiveTheme;
use gpui_kit::component::h_flex;

/// The address bar of one archive document: created lazily by the document
/// it addresses. Navigation answers on the document's own methods; nothing
/// about the document is written here — this is a read-only viewer.
pub struct DocumentAddressBar {
    document: gpui::WeakEntity<ArchiveDocument>,
    _observer: gpui::Subscription,
}

impl DocumentAddressBar {
    // NOTE Debug derive intentionally omitted — WeakEntity and Subscription
    // do not implement it, mirroring DocumentToolbarItem.
    pub fn new(document: Entity<ArchiveDocument>, cx: &mut Context<Self>) -> Self {
        Self {
            document: document.downgrade(),
            _observer: cx.observe(&document, |_, _, cx| cx.notify()),
        }
    }
}

impl Render for DocumentAddressBar {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let Some(document) = self.document.upgrade() else {
            return div().into_any_element();
        };

        let root_label: SharedString = if document.read(cx).is_blank() {
            "新建工作区".into()
        } else {
            display_name_of(document.read(cx).archive_path())
        };
        let current = document.read(cx).current_dir_path(cx);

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

        let navigate_up = IconButton::new("document-navigate-up", IconName::ArrowUp)
            .tooltip("上一级")
            .on_click({
                let document = document.clone();
                move |_, _, cx| {
                    document.update(cx, |document, cx| document.navigate_up(cx));
                }
            });

        // The encoding chip belongs to the document's header row: it shows
        // the decoding the current session resolved and opens the selector
        // (ADR-0005 §6). Hidden while loading/failed/blank/unsupported —
        // `encoding_label` returns `None` in those states.
        let encoding_chip = document.read(cx).encoding_label().map(|label| {
            let document = document.clone();
            Button::new("document-encoding", format!("{label}…")).on_click(move |_, window, cx| {
                document.update(cx, |document, cx| {
                    document.open_encoding_dialog(window, cx);
                });
            })
        });

        h_flex()
            .w_full()
            .flex_shrink_0()
            .items_center()
            .px_2()
            .py_1()
            .border_b_1()
            .border_color(cx.theme().colors.border)
            .child(
                h_flex()
                    .gap_1()
                    .items_center()
                    .child(navigate_up)
                    .child(
                        Breadcrumb::new("document-breadcrumb", crumbs).on_select({
                            let document = document.clone();
                            move |_level, value: &SharedString, _, cx| {
                                document.update(cx, |document, cx| {
                                    document.navigate_to(value, cx)
                                });
                            }
                        }),
                    )
                    .children(encoding_chip),
            )
            .into_any_element()
    }
}
