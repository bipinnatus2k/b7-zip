//! The window title bar: gpui-kit's `TitleBar` (window controls + drag) with
//! the app menu embedded on the left — WPS-style, the menu lives in the title
//! bar instead of its own row. Menus carry the command surface; the toolbar
//! row below carries the per-tab actions.

use gpui::{
    App, AppContext, Context, Entity, IntoElement, ParentElement, Render, SharedString, Styled,
    Window, actions, div, px,
};
use gpui_kit::component::ActiveTheme;
use gpui_kit::component::TitleBar;
use gpui_kit::component::button::{Button, ButtonVariants};
use gpui_kit::component::menu::{DropdownMenu, PopupMenu};

use app_action::{
    NewWindow, OpenArchiveDialog, Quit, ToggleDevTools, ToggleSettings, UseDarkMode, UseLightMode,
    UseSystemMode,
};

actions!(
    bit7zfm,
    [
        /// Shows the About dialog.
        About,
    ]
);

/// The assembly-supplied title bar. The `title` is the string core's neutral
/// `render_window_title_format` produced from a template + context; the
/// archive-document layer feeds it per document once it lands.
pub(crate) struct AppTitleBar {
    title: SharedString,
}

impl Default for AppTitleBar {
    fn default() -> Self {
        Self {
            title: "Bit7zFM".into(),
        }
    }
}

impl AppTitleBar {
    pub(crate) fn new() -> Self {
        Self::default()
    }

    pub fn new_app(cx: &mut App) -> Entity<Self> {
        cx.new(|_cx| Self::new())
    }

    fn file_menu(menu: PopupMenu, window: &mut Window, cx: &mut Context<PopupMenu>) -> PopupMenu {
        let recents: Vec<String> = crate::keys::recents::settings()
            .archives
            .get(cx)
            .into_iter()
            .take(8)
            .collect();

        menu.menu("打开压缩包…", Box::new(OpenArchiveDialog))
            .menu("新建压缩包…", Box::new(app_action::NewArchiveDialog))
            .separator()
            .submenu(
                "最近打开",
                window,
                cx,
                move |mut recents_menu, _window, _cx| {
                    for entry in recents.iter() {
                        recents_menu = recents_menu.menu(
                            entry.clone(),
                            Box::new(app_action::OpenArchive(std::path::PathBuf::from(entry))),
                        );
                    }
                    recents_menu
                },
            )
            .separator()
            .menu("新建窗口", Box::new(NewWindow))
            .separator()
            .menu("退出", Box::new(Quit))
    }

    fn view_menu(menu: PopupMenu, window: &mut Window, cx: &mut Context<PopupMenu>) -> PopupMenu {
        let mode = appearance::mode(cx);
        menu.menu("左侧面板", Box::new(workspace_core::dock::ToggleLeftDock))
            .menu("底部面板", Box::new(workspace_core::dock::ToggleBottomDock))
            .menu("右侧面板", Box::new(workspace_core::dock::ToggleRightDock))
            .separator()
            .submenu("外观", window, cx, move |menu, _, _| {
                menu.menu("切换主题…", Box::new(app_action::SelectTheme))
                    .separator()
                    .menu_with_check(
                        "跟随系统",
                        mode == appearance::AppearanceMode::System,
                        Box::new(UseSystemMode),
                    )
                    .menu_with_check(
                        "浅色",
                        mode == appearance::AppearanceMode::Light,
                        Box::new(UseLightMode),
                    )
                    .menu_with_check(
                        "深色",
                        mode == appearance::AppearanceMode::Dark,
                        Box::new(UseDarkMode),
                    )
            })
            .separator()
            .menu("设置", Box::new(ToggleSettings))
            .menu("开发者工具", Box::new(ToggleDevTools))
    }

    fn help_menu(menu: PopupMenu, _window: &mut Window, _cx: &mut Context<PopupMenu>) -> PopupMenu {
        menu.menu("关于 Bit7zFM", Box::new(About))
    }
}

impl Render for AppTitleBar {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        TitleBar::new().child(
            div()
                .flex()
                .items_center()
                .gap_1()
                .px_2()
                .text_size(px(13.))
                .child(
                    Button::new("menu-file")
                        .ghost()
                        .label("文件")
                        .dropdown_menu(Self::file_menu),
                )
                .child(
                    Button::new("menu-view")
                        .ghost()
                        .label("查看")
                        .dropdown_menu(Self::view_menu),
                )
                .child(
                    Button::new("menu-help")
                        .ghost()
                        .label("帮助")
                        .dropdown_menu(Self::help_menu),
                )
                .child(
                    div()
                        .px_2()
                        .text_color(cx.theme().muted_foreground)
                        .child(self.title.clone()),
                ),
        )
    }
}
