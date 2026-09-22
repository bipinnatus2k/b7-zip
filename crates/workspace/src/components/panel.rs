use gpui::{App, IntoElement, ParentElement, RenderOnce, SharedString, Styled, Window, div};
use gpui::prelude::FluentBuilder;
use gpui_kit::component::{ActiveTheme, Icon, IconName, Sizable};

#[derive(IntoElement)]
pub struct PanelTitle {
    title: SharedString,
    icon: IconName,
    is_edited: bool,
    need_password: bool,
}

impl PanelTitle {

    pub fn new(title: SharedString, icon: IconName, is_edited: bool, need_password: bool) -> Self {
        Self {
            title,
            icon,
            is_edited,
            need_password,
        }
    }

    pub fn simple(title: SharedString, icon: IconName) -> Self {
        Self::new(title, icon, false, false)
    }

    pub fn editable(title: SharedString, icon: IconName, is_edited: bool) -> Self {
        Self::new(title, icon, is_edited, false)
    }

    pub fn title(&mut self, title: SharedString) -> &mut Self {
        self.title = title;
        self
    }

    pub fn icon(&mut self, icon: IconName) -> &mut Self {
        self.icon = icon;
        self
    }

    pub fn edited(&mut self, is_edited: bool) -> &mut Self {
        self.is_edited = is_edited;
        self
    }

    pub fn need_password(&mut self, need_password: bool) -> &mut Self {
        self.need_password = need_password;
        self
    }

    pub fn lock(&mut self) -> &mut Self {
        self.need_password = true;
        self
    }

    pub fn unlock(&mut self) -> &mut Self {
        self.need_password = false;
        self
    }
}

impl RenderOnce for PanelTitle {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        div()
            .flex()
            .items_center()
            .gap_1p5()
            .child(Icon::new(self.icon).xsmall())
            .when_else(!self.is_edited,|x| {
                x.text_color(cx.theme().foreground).child(self.title.clone())
            },|x1| {
                x1.text_color(cx.theme().green_light).child(self.title.clone())
            })
            .when(!self.need_password,|this| {
                this.child(Icon::new(IconName::Play).xsmall())
            })

    }
}