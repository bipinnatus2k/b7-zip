//! `EditorTabs` — a document tab strip, ported from ely's
//! `ely_core::navigation::EditorTabs` + `TabOverflowMenu`
//! (ELY-GPUI-Components @ e0f355a, MIT) and re-based onto the gpui-kit
//! stack: ely theme tokens → `gpui_kit::component::ActiveTheme`, ely
//! `IconButton` → `gpui_kit` ghost `Button`, ely `Choice`/`Listing` popup →
//! `PopupMenu` via `Button::dropdown_menu`, ely `i18n` → hard-coded copy
//! (mandate D13), ely `DragGhost` → local [`TabGhost`].
//!
//! Behaviors kept from the ely original: close (button or middle click),
//! pin, drag to reorder, preview tabs (italic, double-click keeps), unsaved
//! dot, an overflow menu listing every tab, and scroll-into-view for a newly
//! selected tab in a narrow strip. The tab cursor stays `pointer` under the
//! mandate's selectable-row exemption (D-Q5).

use std::rc::Rc;

use gpui::{
    canvas, div, px, prelude::*, AnyElement, App, ElementId, Entity, EntityId, InteractiveElement,
    IntoElement, MouseButton, ParentElement, Pixels, Point, Render, RenderOnce, Role,
    ScrollHandle, SharedString, StatefulInteractiveElement, Styled, Window,
};
use gpui_kit::assets::IconName;
use gpui_kit::component::{
    button::{Button, ButtonVariants as _},
    menu::{DropdownMenu as _, PopupMenuItem},
    ActiveTheme as _, Icon, Sizable as _,
};

/// Widest a tab may grow before its title truncates (ely `tab_width().1`).
const TAB_MAX_WIDTH: f32 = 200.0;
/// Tab row height (ely `control_height(ControlSize::Lg)`).
const TAB_HEIGHT: f32 = 32.0;
/// The close/pin slot and the overflow trigger (ely `control_height(ControlSize::Sm)`).
const SLOT: f32 = 24.0;
/// The unsaved-work dot (ely `status_dot()`).
const STATUS_DOT: f32 = 6.0;
/// The selected tab's top indicator line (ely `tab_indicator()`).
const TAB_INDICATOR: f32 = 2.0;

/// One open document: its id, title and state.
#[derive(Clone, Debug)]
pub struct EditorTab {
    id: SharedString,
    title: SharedString,
    icon: Option<IconName>,
    dirty: bool,
    pinned: bool,
    preview: bool,
}

impl EditorTab {
    /// A tab named `id` that reads `title`.
    pub fn new(id: impl Into<SharedString>, title: impl Into<SharedString>) -> Self {
        Self {
            id: id.into(),
            title: title.into(),
            icon: None,
            dirty: false,
            pinned: false,
            preview: false,
        }
    }

    /// An icon before the title.
    pub fn icon(mut self, icon: IconName) -> Self {
        self.icon = Some(icon);
        self
    }

    /// Unsaved work: a dot that turns into the close button on hover.
    pub fn dirty(mut self, dirty: bool) -> Self {
        self.dirty = dirty;
        self
    }

    /// A pin in place of the close button.
    pub fn pinned(mut self, pinned: bool) -> Self {
        self.pinned = pinned;
        self
    }

    /// A tab the next preview replaces, shown in italics.
    pub fn preview(mut self, preview: bool) -> Self {
        self.preview = preview;
        self
    }
}

struct TabDrag {
    owner: EntityId,
    from: usize,
}

type OnTab = Rc<dyn Fn(&SharedString, &mut Window, &mut App)>;
type OnReorder = Rc<dyn Fn(usize, usize, &mut Window, &mut App)>;
type OnContext = Rc<dyn Fn(&SharedString, Point<Pixels>, &mut Window, &mut App)>;

/// Document tabs: close, pin, drag to reorder, keep a preview. Every tab is
/// listed at the end.
///
/// ```
/// use ui::components::{EditorTab, EditorTabs};
///
/// let tabs = EditorTabs::new(
///     "editor-tabs",
///     [EditorTab::new("main", "main.rs").dirty(true), EditorTab::new("lib", "lib.rs")],
/// )
/// .selected("main")
/// .on_select(|_id, _, _| {});
/// ```
#[derive(IntoElement)]
pub struct EditorTabs {
    id: ElementId,
    tabs: Vec<EditorTab>,
    selected: Option<SharedString>,
    on_select: Option<OnTab>,
    on_close: Option<OnTab>,
    on_pin: Option<OnTab>,
    on_keep: Option<OnTab>,
    on_reorder: Option<OnReorder>,
    on_context: Option<OnContext>,
}

impl EditorTabs {
    /// A strip under `id` of `tabs`.
    pub fn new(id: impl Into<ElementId>, tabs: impl IntoIterator<Item = EditorTab>) -> Self {
        Self {
            id: id.into(),
            tabs: tabs.into_iter().collect(),
            selected: None,
            on_select: None,
            on_close: None,
            on_pin: None,
            on_keep: None,
            on_reorder: None,
            on_context: None,
        }
    }

    /// Marks the tab `id` selected.
    pub fn selected(mut self, id: impl Into<SharedString>) -> Self {
        self.selected = Some(id.into());
        self
    }

    /// Runs with a tab's id when it is pressed.
    pub fn on_select(
        mut self,
        handler: impl Fn(&SharedString, &mut Window, &mut App) + 'static,
    ) -> Self {
        self.on_select = Some(Rc::new(handler));
        self
    }

    /// The close button, a middle click, or the button over a dirty dot.
    pub fn on_close(
        mut self,
        handler: impl Fn(&SharedString, &mut Window, &mut App) + 'static,
    ) -> Self {
        self.on_close = Some(Rc::new(handler));
        self
    }

    /// The pin on a pinned tab, which unpins it.
    pub fn on_pin(
        mut self,
        handler: impl Fn(&SharedString, &mut Window, &mut App) + 'static,
    ) -> Self {
        self.on_pin = Some(Rc::new(handler));
        self
    }

    /// A double click on a preview tab, which keeps it open.
    pub fn on_keep(
        mut self,
        handler: impl Fn(&SharedString, &mut Window, &mut App) + 'static,
    ) -> Self {
        self.on_keep = Some(Rc::new(handler));
        self
    }

    /// A right click on a tab: its id, the pointer.
    pub fn on_context(
        mut self,
        handler: impl Fn(&SharedString, Point<Pixels>, &mut Window, &mut App) + 'static,
    ) -> Self {
        self.on_context = Some(Rc::new(handler));
        self
    }

    /// Reports `(from, to)` when a tab is dropped on another.
    pub fn on_reorder(
        mut self,
        handler: impl Fn(usize, usize, &mut Window, &mut App) + 'static,
    ) -> Self {
        self.on_reorder = Some(Rc::new(handler));
        self
    }
}

fn run(handler: &Option<OnTab>, what: &str, id: &SharedString, window: &mut Window, cx: &mut App) {
    log::info!("editor tabs: {what} {id}");
    if let Some(handler) = handler {
        handler(id, window, cx);
    }
}

impl RenderOnce for EditorTabs {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let owner = window
            .use_keyed_state((self.id.clone(), "drag"), cx, |_, _| ())
            .entity_id();
        let scroll = window
            .use_keyed_state((self.id.clone(), "scroll"), cx, |_, _| ScrollHandle::new())
            .read(cx)
            .clone();
        let chosen = self
            .selected
            .as_ref()
            .and_then(|id| self.tabs.iter().position(|tab| tab.id == *id));
        let followed = window.use_keyed_state((self.id.clone(), "followed"), cx, |_, _| {
            None::<Option<SharedString>>
        });
        let follow = (followed.read(cx).as_ref() != Some(&self.selected))
            .then(|| (followed, self.selected.clone(), scroll.clone()));
        let theme = cx.theme();
        let (fg, fg_muted) = (theme.foreground, theme.muted_foreground);
        let (border, ring) = (theme.border, theme.ring);
        // The strip reads the status bar's token so both bars share one
        // background across the window.
        let strip_bg = theme.tokens.status_bar;
        let (active_bg, accent) = (theme.background, theme.primary);
        let tabs: Vec<AnyElement> = self
            .tabs
            .iter()
            .enumerate()
            .map(|(ix, tab)| {
                let on = chosen == Some(ix);
                let group = SharedString::from(format!("editor-tab-{}", tab.id));
                let tint = if on { fg } else { fg_muted };
                let (select, keep, close) = (
                    self.on_select.clone(),
                    self.on_keep.clone(),
                    self.on_close.clone(),
                );
                let (id, middle_id, preview) = (tab.id.clone(), tab.id.clone(), tab.preview);
                let (context, context_id) = (self.on_context.clone(), tab.id.clone());
                let slot_id = tab.id.clone();
                let slot: AnyElement = if tab.pinned {
                    let pin = self.on_pin.clone();
                    Button::new(SharedString::from(format!("{}-pin", tab.id)))
                        .icon(IconName::Pin)
                        .ghost()
                        .small()
                        .tooltip("取消固定")
                        .on_click(move |_, window, cx| {
                            cx.stop_propagation();
                            run(&pin, "unpin", &slot_id, window, cx);
                        })
                        .into_any_element()
                } else {
                    let close_button = {
                        let close = self.on_close.clone();
                        Button::new(SharedString::from(format!("{}-close", tab.id)))
                            .icon(IconName::X)
                            .ghost()
                            .small()
                            .tooltip("关闭")
                            .on_click(move |_, window, cx| {
                                cx.stop_propagation();
                                run(&close, "close", &slot_id, window, cx);
                            })
                    };
                    let hidden = tab.dirty || !on;
                    div()
                        .relative()
                        .flex_none()
                        .size(px(SLOT))
                        .when(tab.dirty, |slot| {
                            slot.child(
                                div()
                                    .absolute()
                                    .size_full()
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .group_hover(group.clone(), |style| style.invisible())
                                    .child(
                                        div()
                                            .size(px(STATUS_DOT))
                                            .rounded_full()
                                            .bg(tint),
                                    ),
                            )
                        })
                        .child(
                            div()
                                .absolute()
                                .size_full()
                                // Clear, not hidden: it still takes a press.
                                .when(hidden, |cover| {
                                    cover
                                        .opacity(0.)
                                        .group_hover(group.clone(), |style| style.opacity(1.))
                                })
                                .child(close_button),
                        )
                        .into_any_element()
                };                let reorder = self.on_reorder.clone();
                let (title, icon, edge) = (tab.title.clone(), tab.icon, ring);
                div()
                    .id(tab.id.clone())
                    .role(Role::Tab)
                    .aria_selected(on)
                    .aria_label(tab.title.clone())
                    .group(group)
                    .relative()
                    .flex()
                    .flex_none()
                    .items_center()
                    .gap_1p5()
                    .max_w(px(TAB_MAX_WIDTH))
                    .h(px(TAB_HEIGHT))
                    .pl_3()
                    .pr_1()
                    .border_r_1()
                    .border_color(border)
                    .text_sm()
                    .text_color(tint)
                    .map(|el| {
                        if on {
                            el.bg(active_bg).child(
                                div()
                                    .absolute()
                                    .top_0()
                                    .left_0()
                                    .right_0()
                                    .h(px(TAB_INDICATOR))
                                    .bg(accent),
                            )
                        } else {
                            el.hover(|style| style.text_color(fg))
                        }
                    })
                    .when(preview, |el| el.italic())
                    .cursor_pointer()
                    .on_mouse_down(MouseButton::Left, |_, window, _| window.prevent_default())
                    .on_mouse_down(MouseButton::Middle, move |_, window, cx| {
                        run(&close, "close", &middle_id, window, cx)
                    })
                    .when_some(context, |el, context| {
                        el.on_mouse_down(MouseButton::Right, move |event, window, cx| {
                            window.prevent_default();
                            cx.stop_propagation();
                            log::info!("editor tabs: context {context_id}");
                            context(&context_id, event.position, window, cx);
                        })
                    })
                    .on_click(move |event, window, cx| {
                        if preview && event.click_count() == 2 {
                            run(&keep, "keep", &id, window, cx);
                        } else {
                            run(&select, "select", &id, window, cx);
                        }
                    })
                    .when_some(reorder, |el, reorder| {
                        el.on_drag(TabDrag { owner, from: ix }, move |_, _, _, cx| {
                            TabGhost::new(title.clone(), icon, cx)
                        })
                        .drag_over::<TabDrag>(move |style, drag, _, _| {
                            if drag.owner == owner {
                                style.border_color(edge)
                            } else {
                                style
                            }
                        })
                        .on_drop(move |drag: &TabDrag, window, cx| {
                            if drag.owner == owner && drag.from != ix {
                                log::info!("editor tabs: move {} -> {ix}", drag.from);
                                reorder(drag.from, ix, window, cx);
                            }
                        })
                    })
                    .when_some(tab.icon, |el, icon| {
                        el.child(Icon::new(icon).small().text_color(tint))
                    })
                    .child(
                        div()
                            .min_w_0()
                            .overflow_hidden()
                            .whitespace_nowrap()
                            .text_ellipsis()
                            .child(tab.title.clone()),
                    )
                    .child(slot)
                    .into_any_element()
            })
            .collect();
        let listed: Vec<TabChoice> = self
            .tabs
            .iter()
            .map(|tab| {
                let choice = TabChoice::new(tab.id.clone(), tab.title.clone());
                match tab.icon {
                    Some(icon) => choice.icon(icon),
                    None => choice,
                }
            })
            .collect();
        let overflow = (!listed.is_empty()).then(|| {
            let select = self.on_select.clone();
            let menu = TabOverflowMenu::new((self.id.clone(), "overflow"), listed)
                .on_select(move |id, window, cx| run(&select, "select", id, window, cx));
            match &self.selected {
                Some(id) => menu.selected(id.clone()),
                None => menu,
            }
        });
        div()
            .id(self.id)
            .flex()
            .items_center()
            .bg(strip_bg)
            .border_b_1()
            .border_color(border)
            .child(
                div()
                    .id("strip")
                    .flex()
                    .flex_1()
                    .min_w_0()
                    .overflow_x_scroll()
                    .track_scroll(&scroll)
                    .children(tabs)
                    .children(follow.map(|(followed, selected, scroll)| {
                        canvas(
                            move |_, window, cx| {
                                if scroll.bounds().size.width <= Pixels::ZERO {
                                    return;
                                }
                                followed.update(cx, |followed, _| *followed = Some(selected));
                                if let Some(ix) = chosen {
                                    scroll.scroll_to_item(ix);
                                    window.request_animation_frame();
                                }
                            },
                            |_, _, _, _| {},
                        )
                        .absolute()
                    })),
            )
            .children(overflow.map(|menu| div().flex_none().px_1().child(menu)))
    }
}

/// One row of a [`TabOverflowMenu`]: the value it reports, the label it
/// shows, an optional icon, and whether picking it does nothing.
#[derive(Clone, Debug)]
pub struct TabChoice {
    value: SharedString,
    label: SharedString,
    icon: Option<IconName>,
    disabled: bool,
}

impl TabChoice {
    /// A choice of `value` shown as `label`.
    pub fn new(value: impl Into<SharedString>, label: impl Into<SharedString>) -> Self {
        Self {
            value: value.into(),
            label: label.into(),
            icon: None,
            disabled: false,
        }
    }

    /// An icon before the label.
    pub fn icon(mut self, icon: IconName) -> Self {
        self.icon = Some(icon);
        self
    }

    /// A choice a press leaves alone.
    pub fn disabled(mut self, disabled: bool) -> Self {
        self.disabled = disabled;
        self
    }
}

type OnValue = Rc<dyn Fn(&SharedString, &mut Window, &mut App)>;

/// A small chevron button that lists every tab, for a strip too narrow to
/// show them all. Ported from ely's `TabOverflowMenu` (its `Choice`/`Listing`
/// popup re-expressed as a gpui-kit `PopupMenu`).
///
/// ```
/// use ui::components::{TabChoice, TabOverflowMenu};
///
/// let menu = TabOverflowMenu::new(
///     "files",
///     [TabChoice::new("a", "a.rs"), TabChoice::new("b", "b.rs")],
/// )
/// .selected("a")
/// .on_select(|_value, _, _| {});
/// ```
#[derive(IntoElement)]
pub struct TabOverflowMenu {
    id: ElementId,
    tabs: Vec<TabChoice>,
    selected: Option<SharedString>,
    on_select: Option<OnValue>,
}

impl TabOverflowMenu {
    /// A button under `id` that lists all `tabs`; it panics on render with none.
    pub fn new(id: impl Into<ElementId>, tabs: impl IntoIterator<Item = TabChoice>) -> Self {
        Self {
            id: id.into(),
            tabs: tabs.into_iter().collect(),
            selected: None,
            on_select: None,
        }
    }

    /// The value of the tab chosen.
    pub fn selected(mut self, value: impl Into<SharedString>) -> Self {
        self.selected = Some(value.into());
        self
    }

    /// Runs with the value of the tab picked.
    pub fn on_select(
        mut self,
        handler: impl Fn(&SharedString, &mut Window, &mut App) + 'static,
    ) -> Self {
        self.on_select = Some(Rc::new(handler));
        self
    }
}

impl RenderOnce for TabOverflowMenu {
    fn render(self, _window: &mut Window, _cx: &mut App) -> impl IntoElement {
        assert!(
            !self.tabs.is_empty(),
            "tab overflow menu {:?} has no tabs",
            self.id
        );
        let (id, on_select, selected) = (self.id.clone(), self.on_select, self.selected);
        Button::new((id.clone(), "button"))
            .icon(IconName::ChevronDown)
            .ghost()
            .small()
            .tooltip("全部标签")
            .dropdown_menu(move |menu, _, _| {
                let (on_select, selected) = (on_select.clone(), selected.clone());
                self.tabs.iter().fold(menu, |menu, tab| {
                    menu.item(tab_item(
                        tab,
                        selected.as_ref() == Some(&tab.value),
                        &on_select,
                        &id,
                    ))
                })
            })
            .into_any_element()
    }
}

/// One overflow-menu row for `tab`.
fn tab_item(
    tab: &TabChoice,
    selected: bool,
    on_select: &Option<OnValue>,
    id: &ElementId,
) -> PopupMenuItem {
    let (value, on_select, id) = (tab.value.clone(), on_select.clone(), id.clone());
    let item = PopupMenuItem::new(tab.label.clone())
        .checked(selected)
        .disabled(tab.disabled)
        .on_click(move |_, window, cx| {
            log::info!("tab overflow menu {id:?}: {value}");
            if let Some(on_select) = &on_select {
                on_select(&value, window, cx);
            }
        });
    match tab.icon {
        Some(icon) => item.icon(Icon::new(icon)),
        None => item,
    }
}

/// What follows the pointer while a tab drags. Ported from ely's `DragGhost`.
pub(crate) struct TabGhost {
    title: SharedString,
    icon: Option<IconName>,
}

impl TabGhost {
    fn new(title: SharedString, icon: Option<IconName>, cx: &mut App) -> Entity<Self> {
        cx.new(|_| Self { title, icon })
    }
}

impl Render for TabGhost {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        div()
            .flex()
            .items_center()
            .gap_1p5()
            .px_2()
            .py_1()
            .rounded_md()
            .bg(theme.popover)
            .border_1()
            .border_color(theme.border)
            .shadow_lg()
            .text_sm()
            .text_color(theme.foreground)
            .when_some(self.icon, |ghost, icon| {
                ghost.child(
                    Icon::new(icon)
                        .small()
                        .text_color(theme.muted_foreground),
                )
            })
            .child(self.title.clone())
    }
}

#[cfg(test)]
mod tests {
    use gpui::{point, px, Modifiers, TestAppContext, VisualTestContext};
    use gpui_kit::init as kit_init;

    use super::*;

    /// The tests render, so the gpui-kit theme global must exist.
    fn setup(cx: &mut TestAppContext) {
        cx.update(|cx| kit_init(cx));
    }

    /// The test platform never runs next-frame callbacks; a refresh stands
    /// in for the display link (ely's `settle`).
    fn settle(cx: &mut VisualTestContext) {
        cx.run_until_parked();
        cx.update(|window, _| window.refresh());
        cx.run_until_parked();
    }

    struct Docs {
        chosen: SharedString,
        clicked: Option<SharedString>,
        closed: Option<SharedString>,
    }

    impl Render for Docs {
        fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            let (picker, closer) = (cx.entity(), cx.entity());
            let tabs = (0..3).map(|ix| EditorTab::new(format!("t{ix}"), format!("doc-{ix}.rs")));
            div().w(px(600.0)).child(
                EditorTabs::new("docs", tabs)
                    .selected(self.chosen.clone())
                    .on_select(move |id, _, cx| {
                        let id = id.clone();
                        picker.update(cx, |view, _| view.clicked = Some(id));
                    })
                    .on_close(move |id, _, cx| {
                        let id = id.clone();
                        closer.update(cx, |view, _| view.closed = Some(id));
                    }),
            )
        }
    }

    fn docs(chosen: &str) -> impl FnOnce(&mut Window, &mut Context<Docs>) -> Docs {
        let chosen = SharedString::from(chosen.to_string());
        move |_, _| Docs {
            chosen,
            clicked: None,
            closed: None,
        }
    }

    /// The first tab spans the strip's left edge; its title area starts 12px
    /// in and the row is 32px tall.
    fn first_tab() -> gpui::Point<Pixels> {
        point(px(24.0), px(16.0))
    }

    #[gpui::test]
    fn the_full_builder_chain_renders(cx: &mut TestAppContext) {
        setup(cx);
        struct Builder;
        impl Render for Builder {
            fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
                let tabs = [
                    EditorTab::new("main", "main.rs").dirty(true),
                    EditorTab::new("lib", "lib.rs").preview(true),
                    EditorTab::new("doc", "doc.md").pinned(true).icon(IconName::File),
                ];
                div().w(px(600.0)).child(
                    EditorTabs::new("builder", tabs)
                        .selected("main")
                        .on_select(|_, _, _| {})
                        .on_close(|_, _, _| {})
                        .on_pin(|_, _, _| {})
                        .on_keep(|_, _, _| {})
                        .on_reorder(|_, _, _, _| {})
                        .on_context(|_, _, _, _| {}),
                )
            }
        }
        let (_, mut cx) = cx.add_window_view(|_, _| Builder);
        settle(&mut cx);
    }

    #[gpui::test]
    fn a_press_names_its_tab(cx: &mut TestAppContext) {
        setup(cx);
        let (view, mut cx) = cx.add_window_view(docs("t2"));
        settle(&mut cx);
        let at = first_tab();
        cx.simulate_mouse_move(at, None, Modifiers::none());
        cx.simulate_click(at, Modifiers::none());
        let clicked = view.read_with(cx, |view, _| view.clicked.clone());
        assert_eq!(
            clicked.as_deref(),
            Some("t0"),
            "the pressed tab, not the chosen one"
        );
    }

    #[gpui::test]
    fn a_middle_press_closes_its_tab(cx: &mut TestAppContext) {
        setup(cx);
        let (view, mut cx) = cx.add_window_view(docs("t2"));
        settle(&mut cx);
        let at = first_tab();
        cx.simulate_mouse_move(at, None, Modifiers::none());
        cx.simulate_mouse_down(at, gpui::MouseButton::Middle, Modifiers::none());
        let closed = view.read_with(cx, |view, _| view.closed.clone());
        assert_eq!(closed.as_deref(), Some("t0"));
        let clicked = view.read_with(cx, |view, _| view.clicked.clone());
        assert_eq!(clicked, None, "a middle press is no select");
    }

    #[gpui::test]
    fn a_right_press_selects_nothing(cx: &mut TestAppContext) {
        setup(cx);
        let (view, mut cx) = cx.add_window_view(docs("t1"));
        settle(&mut cx);
        let at = first_tab();
        cx.simulate_mouse_move(at, None, Modifiers::none());
        cx.simulate_mouse_down(at, gpui::MouseButton::Right, Modifiers::none());
        cx.simulate_mouse_up(at, gpui::MouseButton::Right, Modifiers::none());
        let clicked = view.read_with(cx, |view, _| view.clicked.clone());
        assert_eq!(clicked, None, "a right press is no select");
    }
}
