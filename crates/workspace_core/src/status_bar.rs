//! The [`StatusBar`] item-collection skeleton, ported from `status_bar.rs`.
//!
//! Like [`crate::toolbar`], this carries only the window-skeleton mechanism: it
//! collects left/right [`StatusItemView`]s, tracks the active pane, and fans that
//! pane's active item out to every item so each can recompute what it shows.
//!
//! What is deliberately NOT here (it stays behind the UiHooks/assembly seam):
//!   * Themed chrome and window-corner rounding — core has no `theme` dependency,
//!     so [`StatusBar`]'s [`Render`] lays out the left/right rows structurally and
//!     the assembly layer applies colors/background when embedding it.
//!   * The per-item "Hide Button" right-click menu, which writes to the user
//!     settings file (`settings`/`HideStatusItem`) and the multi-workspace sidebar
//!     toggle (`collab`/`MultiWorkspace`) — both are Zed-business concerns.
//!   * ARIA toolbar arrow-key focus cycling, which relies on the themed
//!     decoration geometry above.

use std::any::{Any, TypeId};

use crate::item::ItemHandle;
use crate::pane::Pane;
use gpui::{
    AnyView, App, Context, Entity, FocusHandle, Focusable, Render, Subscription, Window, prelude::*,
};
use gpui_kit::component::h_flex;

/// A view docked in the [`StatusBar`]. It is notified whenever the active pane
/// item changes so it can refresh whatever the current item drives.
pub trait StatusItemView: Render {
    fn set_active_pane_item(
        &mut self,
        active_pane_item: Option<&dyn ItemHandle>,
        window: &mut Window,
        cx: &mut Context<Self>,
    );
}

/// Type-erased handle over an `Entity<T: StatusItemView>`, mirroring
/// [`crate::toolbar::ToolbarItemViewHandle`] so one bar can hold heterogeneous
/// item views.
pub trait StatusItemViewHandle: Any + Send {
    fn to_any(&self) -> AnyView;
    fn item_type(&self) -> TypeId;
    fn set_active_pane_item(
        &self,
        active_pane_item: Option<&dyn ItemHandle>,
        window: &mut Window,
        cx: &mut App,
    );
}

/// Collects [`StatusItemView`]s into left and right rows, keeps the active pane,
/// and re-broadcasts that pane's active item to every view on activation.
pub struct StatusBar {
    left_items: Vec<Box<dyn StatusItemViewHandle>>,
    center_items: Vec<Box<dyn StatusItemViewHandle>>,
    right_items: Vec<Box<dyn StatusItemViewHandle>>,
    active_pane: Entity<Pane>,
    focus_handle: FocusHandle,
    _observe_active_pane: Subscription,
}

impl Focusable for StatusBar {
    fn focus_handle(&self, _cx: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl Render for StatusBar {
    fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        gpui_kit::component::status_bar::StatusBar::new()
            .w_full()
            .justify_between()
            .gap_1()
            .left(
                h_flex()
                    .min_w_0()
                    .overflow_x_hidden()
                    .gap_1()
                    .children(self.left_items.iter().map(|item| item.to_any())),
            )
            .children(self.center_items.iter().map(|item| item.to_any()))
            .right(
                h_flex()
                    .flex_shrink_0()
                    .overflow_x_hidden()
                    .gap_1()
                    .children(self.right_items.iter().rev().map(|item| item.to_any())),
            )
    }
}

impl StatusBar {
    pub fn new(active_pane: Entity<Pane>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let focus_handle = cx.focus_handle();
        let _observe_active_pane =
            cx.observe_in(&active_pane, window, |this, _pane, window, cx| {
                this.update_active_pane_item(window, cx)
            });
        let mut this = Self {
            left_items: Vec::new(),
            center_items: Vec::new(),
            right_items: Vec::new(),
            active_pane,
            focus_handle,
            _observe_active_pane,
        };
        this.update_active_pane_item(window, cx);
        this
    }

    pub fn add_left_item<T>(&mut self, item: Entity<T>, window: &mut Window, cx: &mut Context<Self>)
    where
        T: 'static + StatusItemView,
    {
        let active_pane_item = self.active_pane.read(cx).active_item();
        item.set_active_pane_item(active_pane_item.as_deref(), window, cx);
        self.left_items.push(Box::new(item));
        cx.notify();
    }

    /// Adds an item to the center zone — between the left and right rows.
    /// The dock-position toggles sit here (bottom dock toggle) per the
    /// window-shell design.
    pub fn add_center_item<T>(
        &mut self,
        item: Entity<T>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) where
        T: 'static + StatusItemView,
    {
        let active_pane_item = self.active_pane.read(cx).active_item();
        item.set_active_pane_item(active_pane_item.as_deref(), window, cx);
        self.center_items.push(Box::new(item));
        cx.notify();
    }

    pub fn add_right_item<T>(
        &mut self,
        item: Entity<T>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) where
        T: 'static + StatusItemView,
    {
        let active_pane_item = self.active_pane.read(cx).active_item();
        item.set_active_pane_item(active_pane_item.as_deref(), window, cx);
        self.right_items.push(Box::new(item));
        cx.notify();
    }

    pub fn insert_item_after<T>(
        &mut self,
        position: usize,
        item: Entity<T>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) where
        T: 'static + StatusItemView,
    {
        let active_pane_item = self.active_pane.read(cx).active_item();
        item.set_active_pane_item(active_pane_item.as_deref(), window, cx);
        if position < self.left_items.len() {
            self.left_items.insert(position + 1, Box::new(item));
        } else {
            self.right_items
                .insert(position + 1 - self.left_items.len(), Box::new(item));
        }
        cx.notify();
    }

    pub fn remove_item_at(&mut self, position: usize, cx: &mut Context<Self>) {
        if position < self.left_items.len() {
            self.left_items.remove(position);
        } else {
            self.right_items.remove(position - self.left_items.len());
        }
        cx.notify();
    }

    pub fn item_of_type<T: StatusItemView>(&self) -> Option<Entity<T>> {
        self.left_items
            .iter()
            .chain(self.right_items.iter())
            .find_map(|item| item.to_any().downcast().ok())
    }

    pub fn position_of_item<T>(&self) -> Option<usize>
    where
        T: StatusItemView,
    {
        for (index, item) in self.left_items.iter().enumerate() {
            if item.item_type() == TypeId::of::<T>() {
                return Some(index);
            }
        }
        for (index, item) in self.right_items.iter().enumerate() {
            if item.item_type() == TypeId::of::<T>() {
                return Some(index + self.left_items.len());
            }
        }
        None
    }

    pub fn set_active_pane(
        &mut self,
        active_pane: &Entity<Pane>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.active_pane = active_pane.clone();
        self._observe_active_pane =
            cx.observe_in(active_pane, window, |this, _pane, window, cx| {
                this.update_active_pane_item(window, cx)
            });
        self.update_active_pane_item(window, cx);
    }

    fn update_active_pane_item(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let active_pane_item = self.active_pane.read(cx).active_item();
        for item in self
            .left_items
            .iter()
            .chain(&self.center_items)
            .chain(&self.right_items)
        {
            item.set_active_pane_item(active_pane_item.as_deref(), window, cx);
        }
    }
}

impl<T: StatusItemView> StatusItemViewHandle for Entity<T> {
    fn to_any(&self) -> AnyView {
        self.clone().into()
    }

    fn item_type(&self) -> TypeId {
        TypeId::of::<T>()
    }

    fn set_active_pane_item(
        &self,
        active_pane_item: Option<&dyn ItemHandle>,
        window: &mut Window,
        cx: &mut App,
    ) {
        self.update(cx, |this, cx| {
            this.set_active_pane_item(active_pane_item, window, cx)
        });
    }
}
