//! Project-neutral notification container, ported from
//! `crates/workspace/src/notifications.rs`.
//!
//! The workspace owns a stack of [`Notification`] views and renders them as a
//! bottom-right overlay. The concrete notification views (`MessageNotification`,
//! `LanguageServerPrompt`) and the app-wide notification registry are coupled to
//! project/settings/markdown and therefore live in the assembly layer; core only
//! provides the identity, suppression, and show/dismiss state machine they
//! build on.
//!
//! Seam: the original `show_notification` special-cased `LanguageServerPrompt`
//! to arm a settings-driven auto-dismiss timer. That downcast depends on the
//! project crate, so it is dropped here; the assembly layer re-adds it around
//! [`Workspace::show_notification_without_handling_dismiss_events`].

use std::any::TypeId;

use gpui::{
    AnyView, Context, DismissEvent, ElementId, Entity, EventEmitter, Focusable, IntoElement as _,
    ParentElement as _, Render, SharedString, Styled as _, Window, div,
};

use crate::workspace::Workspace;

/// Identifies a notification so the same logical prompt is shown at most once
/// per workspace and can be suppressed by name.
#[derive(Debug, Eq, PartialEq, Clone, Hash)]
pub enum NotificationId {
    Unique(TypeId),
    Composite(TypeId, ElementId),
    Named(SharedString),
}

impl NotificationId {
    /// Returns a unique [`NotificationId`] for the given type.
    pub const fn unique<T: 'static>() -> Self {
        Self::Unique(TypeId::of::<T>())
    }

    /// Returns a [`NotificationId`] for the given type that is also identified
    /// by the provided ID.
    pub fn composite<T: 'static>(id: impl Into<ElementId>) -> Self {
        Self::Composite(TypeId::of::<T>(), id.into())
    }

    /// Builds a `NotificationId` out of the given string.
    pub fn named(id: SharedString) -> Self {
        Self::Named(id)
    }
}

/// Emitted by a notification when the user asks to never see it again. The
/// workspace records the ID in its suppressed set so future shows are skipped.
pub struct SuppressEvent;

/// A view that can be surfaced in the workspace notification overlay. It must be
/// focusable, renderable, and able to announce dismissal and suppression.
pub trait Notification:
    EventEmitter<DismissEvent> + EventEmitter<SuppressEvent> + Focusable + Render
{
}

impl Workspace {
    pub fn has_notification(&self, id: &NotificationId) -> bool {
        self.notifications
            .iter()
            .any(|(existing_id, _)| existing_id == id)
    }

    pub fn notification_ids(&self) -> Vec<NotificationId> {
        self.notifications
            .iter()
            .map(|(id, _)| id)
            .cloned()
            .collect()
    }

    pub fn notification_views(&self) -> Vec<AnyView> {
        self.notifications
            .iter()
            .map(|(_, view)| view.clone())
            .collect()
    }

    pub fn show_notification<V: Notification>(
        &mut self,
        id: NotificationId,
        cx: &mut Context<Self>,
        build_notification: impl FnOnce(&mut Context<Self>) -> Entity<V>,
    ) {
        let mut wiring: Option<(NotificationId, Vec<gpui::Subscription>)> = None;
        self.show_notification_without_handling_dismiss_events(&id, cx, |cx| {
            let notification = build_notification(cx);
            let dismiss = cx.subscribe(&notification, {
                let id = id.clone();
                move |this, _, _: &DismissEvent, cx| {
                    this.dismiss_notification(&id, cx);
                }
            });
            let suppress = cx.subscribe(&notification, {
                let id = id.clone();
                move |workspace: &mut Workspace, _, _: &SuppressEvent, cx| {
                    workspace.suppress_notification(&id, cx);
                }
            });
            // G16: the wiring belongs to the workspace; retire with the
            // notification (see dismiss_notification). Stored after the
            // build closure returns (it receives the entity's context).
            wiring = Some((id.clone(), vec![dismiss, suppress]));

            notification.into()
        });
        if let Some((id, subs)) = wiring {
            self.notification_subscriptions.push((id, subs));
        }
    }

    /// Shows a notification in this workspace's window. Caller must handle dismiss.
    ///
    /// This exists so that notification builders that only expose an `AnyView`
    /// (the assembly layer's app-wide notification closures) can register one.
    /// Subscribing to events from an `AnyView` is not supported, so the dismiss
    /// and suppress wiring is pushed to the caller where the concrete type is
    /// known — see [`Workspace::show_notification`].
    pub fn show_notification_without_handling_dismiss_events(
        &mut self,
        id: &NotificationId,
        cx: &mut Context<Self>,
        build_notification: impl FnOnce(&mut gpui::Context<Self>) -> AnyView,
    ) {
        if self.suppressed_notifications.contains(id) {
            return;
        }
        self.dismiss_notification(id, cx);
        self.notifications
            .push((id.clone(), build_notification(cx)));
        cx.notify();
    }

    pub fn dismiss_notification(&mut self, id: &NotificationId, cx: &mut gpui::Context<Self>) {
        self.notification_subscriptions.retain(|(existing_id, _)| existing_id != id);
        self.notifications.retain(|(existing_id, _)| {
            if existing_id == id {
                cx.notify();
                false
            } else {
                true
            }
        });
    }

    pub fn clear_all_notifications(&mut self, cx: &mut gpui::Context<Self>) {
        self.notification_subscriptions.clear();
        self.notifications.clear();
        cx.notify();
    }

    /// Hide all notifications matching the given ID, and skip them on future
    /// shows until [`Workspace::unsuppress`] removes the record.
    pub fn suppress_notification(&mut self, id: &NotificationId, cx: &mut gpui::Context<Self>) {
        self.dismiss_notification(id, cx);
        self.suppressed_notifications.insert(id.clone());
    }

    pub fn is_notification_suppressed(&self, notification_id: NotificationId) -> bool {
        self.suppressed_notifications.contains(&notification_id)
    }

    pub fn unsuppress(&mut self, notification_id: NotificationId) {
        self.suppressed_notifications.remove(&notification_id);
    }

    pub(crate) fn render_notifications(
        &self,
        _window: &mut Window,
        _cx: &mut gpui::Context<Self>,
    ) -> Option<gpui::Div> {
        if self.notifications.is_empty() {
            return None;
        }
        Some(
            div()
                .absolute()
                .right_3()
                .bottom_3()
                .w_112()
                .h_full()
                .flex()
                .flex_col()
                .justify_end()
                .gap_2()
                .children(
                    self.notifications
                        .iter()
                        .map(|(_, notification)| notification.clone().into_any_element()),
                ),
        )
    }
}
