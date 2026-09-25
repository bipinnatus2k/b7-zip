//! Skeleton workspace content: the Home page and path placeholder items.
//!
//! This file is the seam between the windowing core and the archive document
//! layer. The document task replaces it wholesale — [`PlaceholderItem`]
//! becomes the archive document item, and [`workspace_location`] /
//! [`workspace_title`] start reading from the document instead. Until then
//! they give the open flow its matching key and the tab bar its labels.

use std::path::PathBuf;

use gpui::{
    div, App, AppContext, Context, Entity, EventEmitter, FocusHandle, Focusable, IntoElement,
    ParentElement as _, Render, SharedString, Styled as _, Window,
};
use gpui_workspace::item::{Item, ItemEvent, TabContentParams};
use gpui_workspace::Workspace;
use ui::components::EmptyState;

use app_constants::APP_NAME;

/// The pane item standing in for a workspace's content. `location: None` is
/// the Home page; `Some(path)` is a placeholder waiting for the document
/// layer to turn it into an opened archive.
pub struct PlaceholderItem {
    focus_handle: FocusHandle,
    title: SharedString,
    location: Option<PathBuf>,
}

#[allow(dead_code)]
pub enum PlaceholderEvent {}

impl EventEmitter<PlaceholderEvent> for PlaceholderItem {}

impl Focusable for PlaceholderItem {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl Item for PlaceholderItem {
    type Event = PlaceholderEvent;

    fn tab_content(&self, _: TabContentParams, _: &Window, _: &App) -> gpui::AnyElement {
        div().child(self.title.clone()).into_any_element()
    }

    fn to_item_events(_event: &Self::Event, _f: impl FnMut(ItemEvent)) {}
}

impl Render for PlaceholderItem {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        let description = match &self.location {
            Some(path) => format!(
                "{}\n\nThe archive document layer is not wired up yet; this \
                 tab demonstrates the workspace windowing core.",
                path.display()
            ),
            None => "Open an archive with Ctrl+O to get started.\n\nThe \
                     archive document layer is not wired up yet."
                .to_string(),
        };
        div()
            .size_full()
            .flex()
            .flex_col()
            .items_center()
            .justify_center()
            .child(EmptyState::new(self.title.clone()).description(description))
    }
}

impl PlaceholderItem {
    /// The always-present Home content of a fresh window.
    pub fn home(cx: &App) -> Self {
        Self {
            focus_handle: cx.focus_handle(),
            title: APP_NAME.into(),
            location: None,
        }
    }

    /// A placeholder tab for `path`, shown until the document layer opens it.
    pub fn for_path(path: PathBuf, cx: &App) -> Self {
        let title = path
            .file_name()
            .map(|name| name.to_string_lossy().to_string())
            .unwrap_or_else(|| path.display().to_string());
        Self {
            focus_handle: cx.focus_handle(),
            title: title.into(),
            location: Some(path),
        }
    }

    /// The path this placeholder stands in for; `None` is the Home page.
    pub fn location(&self) -> Option<&PathBuf> {
        self.location.as_ref()
    }
}

/// Fills a fresh workspace with skeleton content: the Home page for an
/// empty open, one placeholder per archive path otherwise. The document
/// layer's item opening replaces this.
pub fn add_skeleton_content(
    workspace: &mut Workspace,
    paths: &[PathBuf],
    window: &mut Window,
    cx: &mut App,
) {
    if paths.is_empty() {
        add_home(workspace, window, cx);
    } else {
        add_paths(workspace, paths, window, cx);
    }
}

/// Adds the Home item as the workspace's first tab.
pub fn add_home(workspace: &mut Workspace, window: &mut Window, cx: &mut App) {
    add_item(workspace, PlaceholderItem::home(cx), window, cx);
}

/// Adds one placeholder tab per path.
pub fn add_paths(workspace: &mut Workspace, paths: &[PathBuf], window: &mut Window, cx: &mut App) {
    for path in paths {
        add_item(workspace, PlaceholderItem::for_path(path.clone(), cx), window, cx);
    }
}

fn add_item(workspace: &mut Workspace, item: PlaceholderItem, window: &mut Window, cx: &mut App) {
    let item = cx.new(|_| item);
    let pane = workspace.active_pane().clone();
    pane.update(cx, |pane, cx| {
        pane.add_item(Box::new(item), true, true, None, window, cx);
    });
}

/// The archive path a workspace presents, used by the open flow to reuse an
/// existing workspace instead of opening the same archive twice. Reads the
/// workspace's items; the document layer swaps this for the bound session.
pub fn workspace_location(workspace: &Entity<Workspace>, cx: &App) -> Option<PathBuf> {
    let workspace = workspace.read(cx);
    let pane = workspace.active_pane();
    pane.read(cx)
        .items()
        .find_map(|item| {
            item.downcast::<PlaceholderItem>()
                .and_then(|entity| entity.read(cx).location().cloned())
        })
}

/// The tab-bar label for a workspace: the archive file name, or the app name
/// for Home.
pub fn workspace_title(workspace: &Entity<Workspace>, cx: &App) -> SharedString {
    workspace_location(workspace, cx)
        .and_then(|path| {
            path.file_name()
                .map(|name| name.to_string_lossy().to_string())
        })
        .unwrap_or_else(|| APP_NAME.to_string())
        .into()
}
