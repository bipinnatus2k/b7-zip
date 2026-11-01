//! Mock archive-document tab item. The document layer will replace this with
//! the real archive document (explorer table, session, lock state); the
//! framework task only needs a stand-in that exercises the tab lifecycle:
//! open path → tab, same path → focus existing (CONTEXT.md 压缩文档), close
//! → empty state.

use std::path::{Path, PathBuf};

use gpui::{
    App, AppContext, Context, Entity, EventEmitter, FocusHandle, Focusable, InteractiveElement,
    IntoElement, ParentElement, Render, SharedString, Styled, Task, Window, div,
};
use gpui_kit::component::v_flex;
use workspace_core::item::{Item, ItemEvent, SaveOptions};
use workspace_core::{ModelHandle, WorkspaceId, WorkspacePath};

#[derive(Debug)]
pub enum MockArchiveEvent {}

/// A stand-in for one opened archive. The path is the item's identity: the
/// open flow matches it to enforce the single-tab-per-file rule.
pub struct MockArchiveItem {
    path: PathBuf,
    focus_handle: FocusHandle,
}

impl MockArchiveItem {
    pub fn new(path: PathBuf, cx: &mut Context<Self>) -> Self {
        Self {
            path,
            focus_handle: cx.focus_handle(),
        }
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    /// One-line status-bar summary. Placeholder data until the real document
    /// layer reports actual entry counts.
    pub fn entry_summary(&self) -> SharedString {
        "8 个条目（mock）".into()
    }

    fn display_name(&self) -> SharedString {
        self.path
            .file_name()
            .map(|name| name.to_string_lossy().into_owned().into())
            .unwrap_or_else(|| self.path.to_string_lossy().into_owned().into())
    }
}

impl Focusable for MockArchiveItem {
    fn focus_handle(&self, _cx: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl EventEmitter<MockArchiveEvent> for MockArchiveItem {}

impl Item for MockArchiveItem {
    type Event = MockArchiveEvent;

    fn tab_content_text(&self, _detail: usize, _cx: &App) -> SharedString {
        self.display_name()
    }

    fn to_item_events(_event: &Self::Event, _f: &mut dyn FnMut(ItemEvent)) {}

    fn workspace_path(&self, _cx: &App) -> Option<WorkspacePath> {
        None
    }

    fn is_dirty(&self, _cx: &App) -> bool {
        false
    }

    fn can_save(&self, _cx: &App) -> bool {
        false
    }

    fn save(
        &mut self,
        _model: Box<dyn ModelHandle>,
        _options: SaveOptions,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Task<anyhow::Result<()>> {
        Task::ready(Ok(()))
    }

    fn save_as(
        &mut self,
        _model: Box<dyn ModelHandle>,
        _path: WorkspacePath,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Task<anyhow::Result<()>> {
        Task::ready(Ok(()))
    }

    fn can_split(&self) -> bool {
        true
    }

    fn clone_on_split(
        &self,
        _workspace_id: Option<WorkspaceId>,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Task<Option<Entity<Self>>> {
        let path = self.path.clone();
        Task::ready(Some(cx.new(|cx| MockArchiveItem::new(path, cx))))
    }
}

impl Render for MockArchiveItem {
    fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        // Placeholder document view: a header plus a fake entry table. The
        // explorer-backed real document replaces this wholesale.
        let entries: Vec<SharedString> = (1..=8)
            .map(|ix| SharedString::from(format!("entry-{ix:02}.dat")))
            .collect();

        v_flex()
            // Track the item's focus handle: without it the handle never
            // lands in the rendered frame, so action dispatch (Ctrl-W's tab
            // close) cannot anchor on the focused item and bubble to the pane.
            .track_focus(&self.focus_handle)
            .size_full()
            .p_4()
            .gap_2()
            .child(div().text_size(gpui::px(18.0)).child(self.display_name()))
            .child(div().child(format!("mock archive — {}", self.path.display())))
            .children(
                entries
                    .into_iter()
                    .map(|name| div().px_2().py_1().child(format!("  {name}"))),
            )
    }
}
