use gpui::{div, App, Context, EventEmitter, FocusHandle, Focusable, IntoElement, Render, Window, Styled, rgb, ParentElement, px, Pixels, AnyElement, Action};
use gpui_kit::assets::IconName;
use gpui_kit::component::h_flex;
use gpui_kit::component::sidebar::{Sidebar, SidebarGroup, SidebarHeader, SidebarMenu, SidebarMenuItem};
use workspace_core::panel::{DockPosition, Panel, PanelEvent};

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
    fn render(
        &mut self,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> impl IntoElement {
        div()
            .size_full()
            .p_2()
            .child(
                Sidebar::new("file_sidebar")
                    .header(
                        SidebarHeader::new()
                            .child(
                                h_flex()
                                    .gap_2()
                                    .child(IconName::Folder)
                                    .child("Explorer")
                            )
                    )
                    .child(
                        SidebarGroup::new("Folders")
                            .child(
                                SidebarMenu::new()
                                    .child(
                                        SidebarMenuItem::new("src")
                                            .icon(IconName::FolderOpen)
                                            .active(true)
                                            .children([
                                                SidebarMenuItem::new("components")
                                                    .icon(IconName::Folder),
                                                SidebarMenuItem::new("utils")
                                                    .icon(IconName::Folder),
                                                SidebarMenuItem::new("main.rs")
                                                    .icon(IconName::FileCode)
                                                    .active(true),
                                            ])
                                    )
                                    .child(
                                        SidebarMenuItem::new("tests")
                                            .icon(IconName::Folder)
                                    )
                                    .child(
                                        SidebarMenuItem::new("Cargo.toml")
                                            .icon(IconName::FileText)
                                    )
                            )
                    )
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