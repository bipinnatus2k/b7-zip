use gpui::{
    AnyWindowHandle, AppContext as _, Context, FocusHandle, Focusable, StatefulInteractiveElement,
    Task,
};

use crate::settings;

/// Per-window debounce state. Keyed element state is scoped to one window, so
/// two windows never overwrite each other's pending focus target.
#[derive(Default)]
struct FfmWindowState {
    // The window and element to be focused
    target: Option<(AnyWindowHandle, FocusHandle)>,
    // The debounced task which will do the focusing
    _debounce_task: Option<Task<()>>,
}

pub trait FocusFollowsMouse<E: Focusable>: StatefulInteractiveElement {
    fn focus_follows_mouse(self, settings: settings::FocusFollowsMouse, cx: &Context<E>) -> Self {
        if settings.enabled {
            self.on_hover(cx.listener(move |this, enter, window, cx| {
                if *enter {
                    let window_handle = window.window_handle();
                    let focus_handle = this.focus_handle(cx);

                    // One state per window: a new hover replaces the pending
                    // target and dropping the old Task cancels its timer.
                    let state = window.use_keyed_state(
                        "focus-follows-mouse",
                        cx,
                        |_, _| FfmWindowState::default(),
                    );

                    // Only replace the target if the new handle doesn't contain the existing one.
                    // This ensures that hovering over a parent (e.g., Dock) doesn't override
                    // a more specific child target (e.g., a Pane inside the Dock).
                    let should_replace = state
                        .read(cx)
                        .target
                        .as_ref()
                        .map(|(_, existing)| !focus_handle.contains(existing, window))
                        .unwrap_or(true);

                    if !should_replace {
                        return;
                    }

                    let debounce = settings.debounce;
                    let focus = focus_handle.clone();
                    let debounce_task = cx.spawn(async move |_this, cx| {
                        cx.background_executor().timer(debounce).await;
                        cx.update(|cx| {
                            let _ = cx.update_window(window_handle, move |_view, window, cx| {
                                window.focus(&focus, cx);
                            });
                        });
                    });

                    state.update(cx, |state, _cx| {
                        state.target = Some((window_handle, focus_handle));
                        state._debounce_task = Some(debounce_task);
                    });
                }
            }))
        } else {
            self
        }
    }
}

impl<E: Focusable, T: StatefulInteractiveElement> FocusFollowsMouse<E> for T {}
