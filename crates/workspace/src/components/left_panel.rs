use gpui::{
    Action, AnyElement, App, Context, EventEmitter, FocusHandle, Focusable, IntoElement,
    ParentElement, Pixels, Render, Styled, Window, div, px,
};
use ely_core::lists::FileTree;
use workspace_core::panel::{DockPosition, Panel, PanelEvent};

/// Demo entries the placeholder tree shows until the archive VFS wiring
/// lands; `/` separates folders, and every folder carries at least one file
/// so ely's `Folder::of` materializes it.
const DEMO_PATHS: &[&str] = &[
    "src/main.rs",
    "src/components/pane.rs",
    "src/utils/helpers.rs",
    "tests/pane.rs",
    "Cargo.toml",
    "README.md",
];

pub struct FilesPanel {
    focus_handle: FocusHandle,
    position: DockPosition,
    zoomed: bool,
}

impl FilesPanel {
    pub(crate) fn new(cx: &mut Context<Self>) -> Self {
        Self {
            focus_handle: cx.focus_handle(),
            position: DockPosition::Left,
            zoomed: false,
        }
    }
}
impl Focusable for FilesPanel {
    fn focus_handle(&self, _cx: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}
impl EventEmitter<PanelEvent> for FilesPanel {}

impl Render for FilesPanel {
    fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        div().flex_1().min_h_0().p_2().child(
            FileTree::new("files-tree", DEMO_PATHS.iter().copied())
                // Opening a demo entry has nothing to open yet; the archive
                // VFS source replaces this panel's data wholesale.
                .on_open(|path, _window, _cx| {
                    log::info!("files panel: open requested for {path:?}");
                })
                .h_full(),
        )
    }
}
impl Panel for FilesPanel {
    fn persistent_name() -> &'static str {
        "files"
    }
    fn panel_key() -> &'static str {
        "files"
    }
    fn position(&self, _window: &Window, _cx: &App) -> DockPosition {
        self.position
    }
    fn position_is_valid(&self, _position: DockPosition) -> bool {
        true
    }
    fn set_position(
        &mut self,
        position: DockPosition,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) {
        self.position = position;
    }
    fn default_size(&self, _window: &Window, _cx: &App) -> Pixels {
        px(200.)
    }
    fn icon(&self, _window: &Window, _cx: &App) -> Option<AnyElement> {
        None
    }
    fn icon_tooltip(&self, _window: &Window, _cx: &App) -> Option<&'static str> {
        Some("left panel")
    }
    fn toggle_action(&self) -> Box<dyn Action> {
        Box::new(workspace_core::dock::ToggleLeftDock)
    }
    fn is_zoomed(&self, _window: &Window, _cx: &App) -> bool {
        self.zoomed
    }
    fn set_zoomed(&mut self, zoomed: bool, _window: &mut Window, _cx: &mut Context<Self>) {
        self.zoomed = zoomed;
    }
    fn activation_priority(&self) -> u32 {
        1
    }
}
