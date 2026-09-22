//! The archive document's rendering: the toolbar row the shell mounts, the
//! staging strip under the file table, the home tab, and the root layout.
//! State and lifecycle live in the parent module; this file only reads it.

use super::{ArchiveWorkspace, DocumentPhase};
use crate::components::action_button;
use gpui::{
    AnyElement, App, Context, Div, InteractiveElement, IntoElement, ParentElement,
    Render,
    SharedString, Stateful, StatefulInteractiveElement, Styled, Window,
    div, hsla, px, uniform_list,
};
use gpui_kit::component::breadcrumb::{Breadcrumb, BreadcrumbItem};
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::input::Input;
use gpui_kit::component::spinner::Spinner;
use gpui_kit::component::{ActiveTheme, Disableable as _, Selectable as _, Sizable as _};
use session::ChangeEntry;
use std::path::PathBuf;
use vfs::DirtyState;

/// Height of the staging (changes) strip under the file table.
const CHANGES_STRIP_HEIGHT: f32 = 190.0;

impl ArchiveWorkspace {
        /// The toolbar row for this document, rendered by the host shell
    /// (MultiWorkspace) between the title bar and the dock area so its
    /// content switches with the active tab's document type. `None` when no
    /// archive is bound — the home tab and non-document panels show no
    /// toolbar at all.
    pub(crate) fn render_toolbar(
        &mut self,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        // A header-encrypted open waits for its password with the toolbar
        // up (the Enter-password button lives here); an in-flight open
        // renders no toolbar (nothing on it applies yet).
        if self.session.is_none() && self.phase != DocumentPhase::PasswordPending {
            return None;
        }
        let border = cx.theme().border;
        let changes = self.snapshot_changes();
        let changes_count = changes.len();
        // Cached at bind time (see the `has_archive` field): reading it off
        // the session mutex here would block every frame while a commit runs.
        let has_archive = self.has_archive;
        let changes_label: SharedString = if self.changes_open || self.dirty && changes_count > 0 {
            format!("Changes ({changes_count})").into()
        } else {
            "Changes".into()
        };
        let commit_label: SharedString = if !has_archive {
            "Export…".into()
        } else if changes_count > 0 {
            format!("Commit ({changes_count})").into()
        } else {
            "Commit".into()
        };

        let mut toolbar = div()
            .flex()
            .flex_row()
            .items_center()
            .gap_2()
            .px_2()
            .h(px(34.0))
            .flex_shrink_0()
            .border_b_1()
            .border_color(border);
        if self.session.is_some() && has_archive {
            toolbar = toolbar
                .child(action_button(
                    "extract",
                    "Extract",
                    app_action::ExtractSelected,
                ))
                .child(action_button("rename", "Rename", app_action::RenameEntry))
                .child(action_button(
                    "properties",
                    "Properties",
                    app_action::ShowProperties,
                ))
                .child(action_button("test", "Test", app_action::TestActiveArchive))
                .child(action_button("diff", "Diff", app_action::DiffWithBase))
                .child(action_button(
                    "compare",
                    "Compare with…",
                    app_action::DiffWorkspaces,
                ));
        }
        if self.session.is_some() {
            toolbar = toolbar
                .child(action_button(
                    "new-folder",
                    "New Folder",
                    app_action::NewFolder,
                ))
                .child(action_button("add", "Add", app_action::AddFiles))
                .child(
                    action_button("toggle-changes", changes_label, app_action::ToggleChanges)
                        .selected(self.changes_open || self.dirty),
                );
        }
        if self.session.is_some() && !has_archive {
            toolbar = toolbar.child(action_button(
                "save-record",
                "Save Edit Record…",
                app_action::SaveEditRecord,
            ));
        }
        if self.needs_password {
            toolbar = toolbar.child(
                action_button("enter-password", "Enter password", app_action::EnterPassword)
                    .primary(),
            );
        }
        if self.dirty {
            toolbar = toolbar
                .child(
                    action_button("commit", commit_label, app_action::CommitStaged).primary(),
                )
                .child(action_button("discard", "Discard", app_action::DiscardUnstaged));
        }

        // Breadcrumb navigation: the root and every path segment jump to that
        // level on click. Navigation happens on the explorer, whose
        // Navigated event already repaints this workspace.
        let current = self.explorer.read(cx).current_path().to_string();
        let mut items = Vec::new();
        let root_explorer = self.explorer.downgrade();
        items.push(BreadcrumbItem::new("/").on_click(move |_, _, cx| {
            let _ = root_explorer.update(cx, |ex, cx| ex.navigate("", cx));
        }));
        let mut prefix = String::new();
        for segment in current.split('/').filter(|s| !s.is_empty()) {
            prefix = if prefix.is_empty() {
                segment.to_string()
            } else {
                format!("{prefix}/{segment}")
            };
            let explorer = self.explorer.downgrade();
            let target = prefix.clone();
            items.push(
                BreadcrumbItem::new(segment.to_string()).on_click(move |_, _, cx| {
                    let _ = explorer.update(cx, |ex, cx| ex.navigate(&target, cx));
                }),
            );
        }
        let toolbar = toolbar.child(
            div()
                .flex_1()
                .min_w(px(0.0))
                .overflow_hidden()
                .child(Breadcrumb::new().children(items)),
        );

        Some(toolbar.into_any_element())
    }

    /// The single selected file entry for the preview panel; `None` unless
    /// exactly one non-directory row is selected.
    pub(crate) fn preview_target(&self, cx: &App) -> Option<explorer::model::EntryRow> {
        self.session.as_ref()?;
        let selection = self.explorer.read(cx).selected_rows(cx);
        if selection.len() != 1 || selection[0].is_directory {
            return None;
        }
        selection.into_iter().next()
    }

    /// This document's status line for the window status bar: an explicit
    /// message (emphasized) or the default entry/selection summary (muted).
    pub(crate) fn status_line(&self, cx: &App) -> (SharedString, bool) {
        match &self.status {
            Some(message) => (message.clone(), true),
            None => {
                let selection = self.explorer.read(cx).selected_rows(cx);
                let line = if selection.is_empty() {
                    format!("{} entries", self.explorer.read(cx).rows(cx).len()).into()
                } else {
                    let bytes: u64 = selection.iter().map(|row| row.size).sum();
                    format!(
                        "{} selected, {}",
                        selection.len(),
                        explorer::model::format_size(bytes)
                    )
                    .into()
                };
                (line, false)
            }
        }
    }

        fn render_changes_strip(
        &mut self,
        changes: &[ChangeEntry],
        has_archive: bool,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let (muted, border, success, warning, danger, primary, secondary) = {
            let t = cx.theme();
            (
                t.muted_foreground,
                t.border,
                t.success,
                t.warning,
                t.danger,
                t.primary,
                t.secondary,
            )
        };
        let entity = cx.entity().clone();
        let weak = entity.downgrade();
        let rows = changes.to_vec();
        let row_count = rows.len();

        let summary = if changes.is_empty() {
            "No changes — the working tree matches the archive".to_string()
        } else {
            format!(
                "{} pending change{} — Discard reverts an entry, {} writes them all",
                changes.len(),
                if changes.len() == 1 { "" } else { "s" },
                if has_archive { "Commit" } else { "Export" },
            )
        };

        let header = div()
            .flex()
            .flex_row()
            .items_center()
            .gap_2()
            .px_2()
            .h(px(30.0))
            .flex_shrink_0()
            .border_b_1()
            .border_color(border)
            .child(
                div()
                    .flex_1()
                    .min_w(px(0.0))
                    .truncate()
                    .text_xs()
                    .text_color(muted)
                    .child(summary),
            )
            .child(
                action_button("discard-all", "Discard all", app_action::DiscardUnstaged)
                    .disabled(changes.is_empty()),
            )
            .child(if has_archive {
                action_button(
                    "commit-all",
                    format!("Commit ({})", changes.len()),
                    app_action::CommitStaged,
                )
                .primary()
                .disabled(changes.is_empty())
            } else {
                action_button("export-all", "Export…", app_action::ExportWorkspace)
                    .primary()
                    .disabled(changes.is_empty())
            });

        div()
            .id("changes-strip")
            .h(px(CHANGES_STRIP_HEIGHT))
            .flex_shrink_0()
            .flex()
            .flex_col()
            .border_t_1()
            .border_color(border)
            .child(header)
            .child(
                uniform_list("changes-rows", row_count, move |range, _window, _cx| {
                    let snapshot: Vec<(usize, ChangeEntry)> = range
                        .clone()
                        .filter_map(|ix| rows.get(ix).map(|entry| (ix, entry.clone())))
                        .collect();
                    snapshot
                        .into_iter()
                        .map(|(ix, entry)| {
                            let weak = weak.clone();
                            let (letter, color) = match entry.state {
                                DirtyState::Added => ("A", success),
                                DirtyState::Modified => ("M", warning),
                                DirtyState::Deleted => ("D", danger),
                                DirtyState::Renamed => ("R", primary),
                            };
                            div()
                                .id(("change-row", ix))
                                .h(px(22.0))
                                .w_full()
                                .flex()
                                .flex_row()
                                .items_center()
                                .gap_2()
                                .px_2()
                                .hover(|el| el.bg(secondary))
                                .child(div().w(px(12.0)).text_xs().text_color(color).child(letter))
                                .child(
                                    div()
                                        .flex_1()
                                        .min_w(px(0.0))
                                        .truncate()
                                        .text_xs()
                                        .child(SharedString::from(entry.path.clone())),
                                )
                                .child(
                                    Button::new(("discard-change", ix as u64))
                                        .label("Discard")
                                        .ghost()
                                        .xsmall()
                                        .on_click(move |_, _, cx| {
                                            weak.update(cx, |this, cx| {
                                                this.discard_change(entry.id, cx)
                                            })
                                            .ok();
                                        }),
                                )
                        })
                        .collect()
                })
                .track_scroll(&self.changes_scroll)
                .flex_1()
                .min_h_0()
                .w_full(),
            )
    }
}

impl Render for ArchiveWorkspace {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let (muted, border) = (theme.muted_foreground, theme.border);
        let changes = self.snapshot_changes();

        // Inline password entry: rendered inside this panel (never a dialog),
        // so focus, typing, and dismissal all behave like any other control.
        let password_row = self.password_entry.clone().map(|entry| {
            let theme = cx.theme();
            div()
                .flex()
                .flex_row()
                .items_center()
                .gap_2()
                .px_2()
                .py_1p5()
                .flex_shrink_0()
                .border_b_1()
                .border_color(border)
                .bg(hsla(
                    theme.warning.h,
                    theme.warning.s,
                    theme.warning.l,
                    0.08,
                ))
                .child(div().text_xs().text_color(theme.warning).child("Password:"))
                .child(div().w(px(240.0)).child(Input::new(&entry)))
                .child(
                    Button::new("password-ok")
                        .label("OK")
                        .primary()
                        .xsmall()
                        .on_click(cx.listener(|this, _, _, cx| {
                            let Some(entry) = this.password_entry.clone() else {
                                return;
                            };
                            let password = entry.read(cx).value().trim().to_string();
                            if password.is_empty() {
                                return;
                            }
                            this.password_entry = None;
                            this.apply_supplied_password(password, cx);
                        })),
                )
                .child(
                    Button::new("password-dismiss")
                        .label("Dismiss")
                        .ghost()
                        .xsmall()
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.password_entry = None;
                            this.status = Some("Password entry dismissed".into());
                            cx.notify();
                        })),
                )
        });

        // Standard tabbed-app behavior: the opening tab shows its own
        // loading view while the rest of the manager — menu, home tab,
        // other tabs — stays fully usable. Nothing is locked.
        let content = if self.phase == DocumentPhase::Opening {
            div()
                .flex_1()
                .min_h_0()
                .flex()
                .flex_col()
                .items_center()
                .justify_center()
                .gap_2()
                .text_sm()
                .text_color(muted)
                .child(Spinner::new().xsmall())
                .child(format!("Opening {}…", self.title))
        } else if self.session.is_none() {
            let recent: Vec<String> = settings::global(cx)
                .recent_archives
                .iter()
                .take(6)
                .cloned()
                .collect();
            let recent_list = if recent.is_empty() {
                None
            } else {
                let rows: Vec<gpui::AnyElement> = recent
                    .iter()
                    .map(|path| {
                        let path = path.clone();
                        div()
                            .id(SharedString::from(format!("recent-{path}")))
                            .px_2()
                            .py_1()
                            .rounded_sm()
                            .text_xs()
                            .cursor_pointer()
                            .hover(|el| el.bg(hsla(0.0, 0.0, 0.5, 0.15)))
                            .truncate()
                            .max_w(px(420.0))
                            .child(SharedString::from(path.clone()))
                            .on_click(move |_, window, cx| {
                                // Dispatch the payload action instead of
                                // re-entering the host manually: re-entering
                                // the window through
                                // `globals::host_window().update()` fails
                                // mid-dispatch, and the swallowed error made
                                // these rows dead. The root handles
                                // OpenArchive, on the bubble path from here.
                                window.dispatch_action(
                                    Box::new(app_action::OpenArchive(PathBuf::from(&path))),
                                    cx,
                                );
                            })
                            .into_any_element()
                    })
                    .collect();
                Some(
                    div()
                        .flex()
                        .flex_col()
                        .gap_0p5()
                        .child(div().text_xs().text_color(muted).child("Recent archives"))
                        .children(rows),
                )
            };
            div()
                .flex_1()
                .min_h_0()
                .flex()
                .items_center()
                .justify_center()
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .items_center()
                        .gap_3()
                        // The recent list can outgrow the home area in a
                        // short window; cap and clip instead of spilling
                        // over the panel docked underneath.
                        .max_h_full()
                        .overflow_hidden()
                        .child(
                            div()
                                .text_sm()
                                .text_color(muted)
                                .child("Open an archive to begin (Ctrl+O)"),
                        )
                        .child(
                            Button::new("open-archive")
                                .label("Open Archive…")
                                .primary()
                                .on_click(move |_, window, cx| {
                                    // Same command as Ctrl+O, one handler:
                                    // dispatch and let the root act on it.
                                    window.dispatch_action(
                                        Box::new(app_action::OpenArchiveDialog),
                                        cx,
                                    );
                                }),
                        )
                        .children(recent_list),
                )
        } else {
            let table = div().flex_1().min_h_0().child(self.explorer.clone());
            if self.dirty || self.changes_open {
                let has_archive = self.has_archive;
                let strip = self.render_changes_strip(&changes, has_archive, cx);
                div()
                    .flex_1()
                    .min_h_0()
                    .flex()
                    .flex_col()
                    .child(table)
                    .child(strip)
            } else {
                table
            }
        };

        div()
            .id("archive-workspace")
            // Keyboard scope for the document commands (see keymap): with
            // this on the dispatch path, `delete`/`f2` & co. resolve here
            // and never fire while a text input (deeper `Input` context)
            // has focus. The action handlers themselves live on the shell's
            // root — the window toolbar is a sibling of this div, so the
            // bubble from a toolbar click never passes through here.
            .key_context(crate::keymap::WORKSPACE_CONTEXT)
            .track_focus(&self.focus_handle)
            .size_full()
            .flex()
            .flex_col()
            .children(password_row)
            .child(content)
    }
}
