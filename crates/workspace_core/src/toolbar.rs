//! Toolbar item plumbing and the [`Toolbar`] item-collection entity, ported from
//! `toolbar.rs`.
//!
//! What is deliberately NOT here (it stays behind the UiHooks/assembly seam):
//!   * `PaneSearchBarCallbacks` — a `Global` whose `setup_search_bar` carries an
//!     `Arc<LanguageRegistry>`; the search bar is a project+language concern.
//!   * The themed window-chrome styling — core has no `theme` dependency, so
//!     [`Toolbar`]'s [`Render`] lays out the primary/secondary slots structurally
//!     and the assembly layer applies colors/border/background when it embeds the
//!     toolbar into the title bar frame.

use std::any::Any;

use gpui::{
    AnyView, App, Context, Entity, EntityId, EventEmitter, InteractiveElement, IntoElement,
    KeyContext, ParentElement as _, Render, Styled, Window, div, prelude::FluentBuilder as _,
};
use gpui_kit::component::{h_flex, v_flex};

use crate::item::ItemHandle;

#[derive(Copy, Clone, Debug, PartialEq)]
pub enum ToolbarItemEvent {
    ChangeLocation(ToolbarItemLocation),
}

#[derive(Copy, Clone, Debug, PartialEq)]
pub enum ToolbarItemLocation {
    Hidden,
    PrimaryLeft,
    PrimaryRight,
    Secondary,
}

pub trait ToolbarItemView: Render + EventEmitter<ToolbarItemEvent> {
    fn set_active_pane_item(
        &mut self,
        active_pane_item: Option<&dyn ItemHandle>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> ToolbarItemLocation;

    fn pane_focus_update(
        &mut self,
        _pane_focused: bool,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) {
    }

    fn contribute_context(&self, _context: &mut KeyContext, _cx: &App) {}
}

/// Type-erased handle over an [`Entity<T: ToolbarItemView>`], following the same
/// erasure pattern the workspace uses for items (`Box<dyn ItemHandle>`). Needed
/// so a single [`Toolbar`] can hold heterogeneous toolbar views.
pub trait ToolbarItemViewHandle: Any + Send {
    fn id(&self) -> EntityId;
    fn to_any(&self) -> AnyView;
    fn set_active_pane_item(
        &self,
        active_pane_item: Option<&dyn ItemHandle>,
        window: &mut Window,
        cx: &mut App,
    ) -> ToolbarItemLocation;
    fn focus_changed(&mut self, pane_focused: bool, window: &mut Window, cx: &mut App);
    fn contribute_context(&self, context: &mut KeyContext, cx: &App);
}

/// Collects [`ToolbarItemView`]s, tracks which workspace item is active, and
/// routes that item to every view so each can decide where (if anywhere) it is
/// shown. The item views own their visibility, so this type only stores locations
/// and forwards changes.
pub struct Toolbar {
    active_item: Option<Box<dyn ItemHandle>>,
    hidden: bool,
    can_navigate: bool,
    items: Vec<(Box<dyn ToolbarItemViewHandle>, ToolbarItemLocation)>,
}

impl Default for Toolbar {
    fn default() -> Self {
        Self::new()
    }
}

impl Toolbar {
    pub fn new() -> Self {
        Self {
            active_item: None,
            items: Default::default(),
            hidden: false,
            can_navigate: true,
        }
    }

    fn has_any_visible_items(&self) -> bool {
        self.items
            .iter()
            .any(|(_item, location)| *location != ToolbarItemLocation::Hidden)
    }

    fn left_items(&self) -> impl Iterator<Item = &dyn ToolbarItemViewHandle> {
        self.items.iter().filter_map(|(item, location)| {
            (*location == ToolbarItemLocation::PrimaryLeft).then_some(item.as_ref())
        })
    }

    fn right_items(&self) -> impl Iterator<Item = &dyn ToolbarItemViewHandle> {
        self.items.iter().filter_map(|(item, location)| {
            (*location == ToolbarItemLocation::PrimaryRight).then_some(item.as_ref())
        })
    }

    fn secondary_items(&self) -> impl Iterator<Item = &dyn ToolbarItemViewHandle> {
        self.items.iter().rev().filter_map(|(item, location)| {
            (*location == ToolbarItemLocation::Secondary).then_some(item.as_ref())
        })
    }

    pub fn set_can_navigate(&mut self, can_navigate: bool, cx: &mut Context<Self>) {
        self.can_navigate = can_navigate;
        cx.notify();
    }

    pub fn add_item<T>(&mut self, item: Entity<T>, window: &mut Window, cx: &mut Context<Self>)
    where
        T: 'static + ToolbarItemView,
    {
        let location = item.set_active_pane_item(self.active_item.as_deref(), window, cx);
        cx.subscribe(&item, |this, item, event: &ToolbarItemEvent, cx| {
            if let Some((_, current_location)) = this
                .items
                .iter_mut()
                .find(|(i, _)| i.id() == item.entity_id())
            {
                match event {
                    ToolbarItemEvent::ChangeLocation(new_location) => {
                        if new_location != current_location {
                            *current_location = *new_location;
                            cx.notify();
                        }
                    }
                }
            }
        })
        .detach();
        self.items.push((Box::new(item), location));
        cx.notify();
    }

    pub fn set_active_item(
        &mut self,
        item: Option<&dyn ItemHandle>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.active_item = item.map(|item| item.boxed_clone());
        self.hidden = self
            .active_item
            .as_ref()
            .map(|item| !item.show_toolbar(cx))
            .unwrap_or(false);

        for (toolbar_item, current_location) in self.items.iter_mut() {
            let new_location = toolbar_item.set_active_pane_item(item, window, cx);
            if new_location != *current_location {
                *current_location = new_location;
                cx.notify();
            }
        }
    }

    pub fn focus_changed(&mut self, focused: bool, window: &mut Window, cx: &mut Context<Self>) {
        for (toolbar_item, _) in self.items.iter_mut() {
            toolbar_item.focus_changed(focused, window, cx);
        }
    }

    pub fn item_of_type<T: ToolbarItemView>(&self) -> Option<Entity<T>> {
        self.items
            .iter()
            .find_map(|(item, _)| item.to_any().downcast().ok())
    }

    pub fn hidden(&self) -> bool {
        self.hidden
    }

    pub fn can_navigate(&self) -> bool {
        self.can_navigate
    }

    pub fn contribute_context(&self, context: &mut KeyContext, cx: &App) {
        for (item, location) in &self.items {
            if *location != ToolbarItemLocation::Hidden {
                item.contribute_context(context, cx);
            }
        }
    }
}

impl Render for Toolbar {
    fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        if !self.has_any_visible_items() {
            return div();
        }

        let secondary_items = self.secondary_items().map(|item| item.to_any());
        let has_left_items = self.left_items().count() > 0;
        let has_right_items = self.right_items().count() > 0;

        v_flex()
            .group("toolbar")
            .relative()
            .px_2()
            .py_1()
            .border_b_1()
            .when(has_left_items || has_right_items, |this| {
                this.gap_1().child(
                    h_flex()
                        .items_start()
                        .justify_between()
                        .gap_2()
                        .when(has_left_items, |this| {
                            this.child(
                                h_flex()
                                    .min_h_8()
                                    .flex_auto()
                                    .justify_start()
                                    .overflow_x_hidden()
                                    .children(self.left_items().map(|item| item.to_any())),
                            )
                        })
                        .when(has_right_items, |this| {
                            this.child(
                                h_flex()
                                    .h_8()
                                    .flex_row_reverse()
                                    .when(has_left_items, |this| this.flex_none())
                                    .justify_end()
                                    .children(self.right_items().map(|item| item.to_any())),
                            )
                        }),
                )
            })
            .children(secondary_items)
    }
}

impl<T: ToolbarItemView> ToolbarItemViewHandle for Entity<T> {
    fn id(&self) -> EntityId {
        self.entity_id()
    }

    fn to_any(&self) -> AnyView {
        self.clone().into()
    }

    fn set_active_pane_item(
        &self,
        active_pane_item: Option<&dyn ItemHandle>,
        window: &mut Window,
        cx: &mut App,
    ) -> ToolbarItemLocation {
        self.update(cx, |this, cx| {
            this.set_active_pane_item(active_pane_item, window, cx)
        })
    }

    fn focus_changed(&mut self, pane_focused: bool, window: &mut Window, cx: &mut App) {
        self.update(cx, |this, cx| {
            this.pane_focus_update(pane_focused, window, cx);
            cx.notify();
        });
    }

    fn contribute_context(&self, context: &mut KeyContext, cx: &App) {
        self.read(cx).contribute_context(context, cx)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::item::{Item, ItemEvent, SaveOptions};
    use gpui::{
        AppContext as _, FocusHandle, Focusable, IntoElement, SharedString, Task, TestAppContext,
        VisualTestContext, div,
    };
    use gpui::private::anyhow;

    struct ToyToolbarView {
        location: ToolbarItemLocation,
    }

    impl EventEmitter<ToolbarItemEvent> for ToyToolbarView {}

    impl Render for ToyToolbarView {
        fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
            div()
        }
    }

    impl ToolbarItemView for ToyToolbarView {
        fn set_active_pane_item(
            &mut self,
            active_pane_item: Option<&dyn ItemHandle>,
            _window: &mut Window,
            _cx: &mut Context<Self>,
        ) -> ToolbarItemLocation {
            self.location = if active_pane_item.is_some() {
                ToolbarItemLocation::PrimaryRight
            } else {
                ToolbarItemLocation::Hidden
            };
            self.location
        }
    }

    struct ToyItem {
        focus_handle: FocusHandle,
        show_toolbar: bool,
    }

    impl Focusable for ToyItem {
        fn focus_handle(&self, _cx: &App) -> FocusHandle {
            self.focus_handle.clone()
        }
    }

    impl EventEmitter<ItemEvent> for ToyItem {}

    impl Render for ToyItem {
        fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
            div()
        }
    }

    impl Item for ToyItem {
        type Event = ItemEvent;
        fn tab_content_text(&self, _detail: usize, _cx: &App) -> SharedString {
            "toy".into()
        }
        fn to_item_events(event: &Self::Event, f: &mut dyn FnMut(ItemEvent)) {
            f(event.clone());
        }
        fn show_toolbar(&self) -> bool {
            self.show_toolbar
        }
        fn save(
            &mut self,
            _model: Box<dyn crate::ModelHandle>,
            _options: SaveOptions,
            _window: &mut Window,
            _cx: &mut Context<Self>,
        ) -> Task<anyhow::Result<()>> {
            Task::ready(Ok(()))
        }
        fn save_as(
            &mut self,
            _model: Box<dyn crate::ModelHandle>,
            _path: crate::WorkspacePath,
            _window: &mut Window,
            _cx: &mut Context<Self>,
        ) -> Task<anyhow::Result<()>> {
            Task::ready(Ok(()))
        }
    }

    fn toy_item(window_cx: &mut VisualTestContext, show_toolbar: bool) -> Box<dyn ItemHandle> {
        let item = window_cx.new(|cx| ToyItem {
            focus_handle: cx.focus_handle(),
            show_toolbar,
        });
        Box::new(item)
    }

    #[gpui::test]
    fn toolbar_view_switches_location_from_active_item(cx: &mut TestAppContext) {
        let (view, window_cx) = cx.add_window_view(|_window, _cx| ToyToolbarView {
            location: ToolbarItemLocation::Hidden,
        });
        let erased = toy_item(window_cx, true);

        let location = window_cx.update(|window, cx| {
            view.update(cx, |view, cx| {
                view.set_active_pane_item(Some(erased.as_ref()), window, cx)
            })
        });
        assert_eq!(location, ToolbarItemLocation::PrimaryRight);

        let hidden = window_cx.update(|window, cx| {
            view.update(cx, |view, cx| view.set_active_pane_item(None, window, cx))
        });
        assert_eq!(hidden, ToolbarItemLocation::Hidden);
    }

    #[gpui::test]
    fn toolbar_syncs_view_locations_with_the_active_item(cx: &mut TestAppContext) {
        let (toolbar, window_cx) = cx.add_window_view(|_window, _cx| Toolbar::new());
        let view = window_cx.new(|_cx| ToyToolbarView {
            location: ToolbarItemLocation::Hidden,
        });

        toolbar.update_in(window_cx, |toolbar, window, cx| {
            toolbar.add_item(view.clone(), window, cx);
        });
        // Adding with no active item keeps the view hidden.
        assert_eq!(
            view.read_with(window_cx, |view, _| view.location),
            ToolbarItemLocation::Hidden
        );

        let item = toy_item(window_cx, true);
        toolbar.update_in(window_cx, |toolbar, window, cx| {
            toolbar.set_active_item(Some(item.as_ref()), window, cx);
        });

        // A present active item moves the view to its primary slot, and the
        // toolbar records the item's show_toolbar bit.
        assert_eq!(
            view.read_with(window_cx, |view, _| view.location),
            ToolbarItemLocation::PrimaryRight
        );
        assert!(!toolbar.read_with(window_cx, |toolbar, _| toolbar.hidden()));

        // An item that hides the toolbar sets the hidden flag; the view still
        // receives the (present) item, so it stays in its primary slot.
        let hidden_item = toy_item(window_cx, false);
        toolbar.update_in(window_cx, |toolbar, window, cx| {
            toolbar.set_active_item(Some(hidden_item.as_ref()), window, cx);
        });
        assert!(toolbar.read_with(window_cx, |toolbar, _| toolbar.hidden()));
        assert_eq!(
            view.read_with(window_cx, |view, _| view.location),
            ToolbarItemLocation::PrimaryRight
        );

        // With no active item the view returns to hidden.
        toolbar.update_in(window_cx, |toolbar, window, cx| {
            toolbar.set_active_item(None, window, cx);
        });
        assert_eq!(
            view.read_with(window_cx, |view, _| view.location),
            ToolbarItemLocation::Hidden
        );

        // item_of_type finds the registered view by concrete type.
        assert_eq!(
            toolbar
                .read_with(window_cx, |toolbar, _| toolbar
                    .item_of_type::<ToyToolbarView>())
                .map(|v| v.entity_id()),
            Some(view.entity_id())
        );
    }
}
