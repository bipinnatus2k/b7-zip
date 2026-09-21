//! Developer tools panel (debug builds): application/session status, the
//! telemetry toggle, and quick actions. Registered only when
//! `debug_assertions` is on; release builds never surface it.

use crate::globals;
use gpui::{div, App, Context, EventEmitter, FocusHandle, Focusable, InteractiveElement,
           IntoElement, ParentElement, Render, SharedString, StatefulInteractiveElement,
           Styled, Window};
use gpui_kit::base::dock::PanelEvent;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::dock::{BasePanel, Panel};
use gpui_kit::component::{ActiveTheme, Disableable as _, IconName, Sizable};
use crate::components::{kv_row, panel_title};

pub struct DevToolsPanel {
    focus_handle: FocusHandle,
}

impl EventEmitter<PanelEvent> for DevToolsPanel {}

impl Focusable for DevToolsPanel {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl BasePanel for DevToolsPanel {
    fn panel_name(&self) -> &'static str {
        "devtools"
    }
}

impl Panel for DevToolsPanel {
    fn title(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        panel_title(IconName::SquareTerminal, SharedString::from("Devtools"))
    }
}

impl DevToolsPanel {
    pub fn new(cx: &mut Context<Self>) -> Self {
        Self {
            focus_handle: cx.focus_handle(),
        }
    }

    /// Reads engine/session/settings state at render time: this panel
    /// displays live app status, so a construction-time snapshot went stale
    /// the first time the user flipped a toggle.
    fn snapshot(&self, cx: &App) -> DevToolsSnapshot {
        DevToolsSnapshot {
            loaded: globals::engine(cx).is_some(),
            session_count: globals::sessions(cx).all().len(),
            telemetry_enabled: settings::global(cx).telemetry_enabled,
            dsn_missing: settings::global(cx)
                .telemetry_dsn
                .as_deref()
                .unwrap_or("")
                .trim()
                .is_empty(),
        }
    }
}

struct DevToolsSnapshot {
    loaded: bool,
    session_count: usize,
    telemetry_enabled: bool,
    dsn_missing: bool,
}


impl Render for DevToolsPanel {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let snap = self.snapshot(cx);
        let version = env!("CARGO_PKG_VERSION");
        let profile = if cfg!(debug_assertions) {
            "debug"
        } else {
            "release"
        };

        div()
            .id("devtools-panel")
            .track_focus(&self.focus_handle)
            .size_full()
            .flex()
            .flex_col()
            .gap_3()
            .p_3()
            .text_color(cx.theme().foreground)
            .bg(cx.theme().background)
            .overflow_y_scroll()
            .child(
                div()
                    .text_xs()
                    .text_color(cx.theme().muted)
                    .child("APPLICATION"),
            )
            .child(kv_row("Version", format!("{version} ({profile})"), 160.0, cx))
            .child(kv_row(
                "7-Zip engine",
                if snap.loaded {
                    "loaded".to_string()
                } else {
                    "NOT loaded".to_string()
                },
                160.0,
                cx,
            ))
            .child(kv_row("Open sessions", snap.session_count.to_string(), 160.0, cx))
            .child(div().text_xs().text_color(cx.theme().muted).child("TELEMETRY"))
            .child(kv_row(
                "Enabled",
                if snap.telemetry_enabled {
                    "yes".to_string()
                } else {
                    "no (opt-in)".to_string()
                },
                160.0,
                cx,
            ))
            .child(kv_row(
                "Sentry DSN",
                if snap.dsn_missing {
                    "not configured".to_string()
                } else {
                    "configured".to_string()
                },
                160.0,
                cx,
            ))
            .child(
                div()
                    .flex()
                    .flex_row()
                    .gap_2()
                    .child(
                        Button::new("toggle-telemetry")
                            .label(if snap.telemetry_enabled {
                                "Disable telemetry"
                            } else {
                                "Enable telemetry"
                            })
                            .ghost()
                            .xsmall()
                            .on_click(cx.listener(|_, _, _, cx| {
                                settings::update(cx, |settings| {
                                    settings.telemetry_enabled = !settings.telemetry_enabled;
                                });
                                cx.notify();
                            })),
                    )
                    .child(
                        Button::new("send-crash-now")
                            .label("Send pending reports")
                            .ghost()
                            .xsmall()
                            .disabled(!snap.telemetry_enabled || snap.dsn_missing)
                            .on_click(cx.listener(|_, _, _, cx| {
                                let Some(dsn) = settings::global(cx)
                                    .telemetry_dsn
                                    .clone()
                                    .filter(|dsn| !dsn.trim().is_empty())
                                else {
                                    return;
                                };
                                let logs_dir = paths::logs_dir().clone();
                                let version = env!("CARGO_PKG_VERSION").to_string();
                                cx.spawn(async move |_, cx| {
                                    let sent = cx
                                        .background_executor()
                                        .spawn(async move {
                                            crashes::report_pending(
                                                &logs_dir, &dsn, &version, "Dev",
                                            )
                                        })
                                        .await;
                                    if sent > 0 {
                                        log::info!("devtools: uploaded {sent} crash report(s)");
                                    }
                                })
                                .detach();
                            })),
                    ),
            )
            .child(
                div()
                    .text_xs()
                    .text_color(cx.theme().muted)
                    .child("Crash reports pending upload stay on disk until sent or discarded."),
            )
    }
}
