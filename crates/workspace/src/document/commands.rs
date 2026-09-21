//! The archive document's user-facing operations: selection commands,
//! staging (commit/discard), comparison, and the workspace-record IO. One
//! `impl` per concern; visibility is `pub(crate)` only where the shell or
//! the dialogs call in.

use super::ArchiveWorkspace;
use crate::globals;
use crate::panels::diff_panel::{DiffContentProvider, DiffPanel};
use crate::providers::{CrossWorkspaceProvider, SessionDiffProvider};
use crate::record::{
    RecordItem, WorkspaceEditRecord, WORKSPACE_RECORD_VERSION, collect_manifest,
};
use crate::session_lock::{self, SessionSnapshot};
use app_action::{
    AddFiles, ChecksumSelected, CopySelectedPaths, DeleteSelected, DiffWithBase, DiffWorkspaces,
    ExtractSelected, NavigateUp, OpenSelected, RenameEntry, SelectAllEntries, ShowProperties,
    TestActiveArchive, ToggleChanges,
};
use compare::tree_vs_tree;
use gpui::{
    AppContext, ClipboardItem, Context, InteractiveElement, IntoElement, ParentElement,
    PromptLevel, SharedString, StatefulInteractiveElement, Styled, Task, Window, div, hsla, px,
};
use gpui_kit::component::input::{Input, InputState};
use gpui_kit::component::{ActiveTheme, WindowExt};
use session::ArchiveSession;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use task::JobSpec;

/// Digests the Checksum command computes, in dialog order.
const CHECKSUM_ALGORITHMS: [checksum::ChecksumAlgorithm; 6] = [
    checksum::ChecksumAlgorithm::Crc32,
    checksum::ChecksumAlgorithm::Crc64,
    checksum::ChecksumAlgorithm::Md5,
    checksum::ChecksumAlgorithm::Sha1,
    checksum::ChecksumAlgorithm::Sha256,
    checksum::ChecksumAlgorithm::Sha512,
];

impl ArchiveWorkspace {
        /// Commits every pending change in the background (the change-list
    /// model: the whole dirty set is the next commit).
    pub fn commit(&mut self, cx: &mut Context<Self>) -> Task<Result<(), String>> {
        let Some(session) = self.session.clone() else {
            return Task::ready(Ok(()));
        };
        self.status = Some("Committing…".into());
        cx.notify();
        cx.background_spawn(async move {
            let mut session = session_lock::lock(&session);
            session.commit().map(|_| ()).map_err(|err| err.to_string())
        })
    }

        /// Commits and refreshes afterwards; used by the toolbar action.
    pub fn commit_and_notify(&mut self, cx: &mut Context<Self>) {
        let task = self.commit(cx);
        cx.spawn(async move |this, cx| {
            let result = task.await;
            let _ = this.update(cx, |this, cx| this.after_write(result, cx));
        })
        .detach();
    }

        pub fn discard(&mut self, cx: &mut Context<Self>) {
        if let Some(session) = &self.session {
            session_lock::lock(&session).discard();
        }
        self.after_write(Ok(()), cx);
    }

        /// Reverts one change list entry. The work-dir restore can re-extract
    /// from the archive, so it runs off the UI thread.
    pub(crate) fn discard_change(&mut self, id: vfs::NodeId, cx: &mut Context<Self>) {
        let Some(session) = self.session.clone() else {
            return;
        };
        let weak = cx.weak_entity();
        cx.spawn(async move |this, cx| {
            let result = cx
                .background_executor()
                .spawn(async move {
                    let mut session = session_lock::lock(&session);
                    session.discard_change(id)
                })
                .await;
            let _ = weak.update(cx, |this, cx| {
                match result {
                    Ok(()) => this.status = Some("Change discarded".into()),
                    Err(err) => this.status = Some(format!("Discard failed: {err}").into()),
                }
                this.refresh_dirty(cx);
                this.explorer
                    .update(cx, |explorer, cx| explorer.refresh(cx));
                cx.notify();
            });
        })
        .detach();
    }

        // --- Action handlers ---------------------------------------------------
    //
    // The explorer's context menu (and future keybindings) dispatch unit
    // actions; they resolve against the explorer's current selection, which
    // the right-clicked row is part of by the time a command runs.

    pub(crate) fn on_extract_selected(
        &mut self,
        _: &ExtractSelected,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.extract_selected(window, cx);
    }

        pub(crate) fn on_add_files(&mut self, _: &AddFiles, _: &mut Window, cx: &mut Context<Self>) {
        self.add_files(cx);
    }

        pub(crate) fn on_rename_entry(&mut self, _: &RenameEntry, window: &mut Window, cx: &mut Context<Self>) {
        self.rename_selected_in(window, cx);
    }

        pub(crate) fn on_delete_selected(&mut self, _: &DeleteSelected, _: &mut Window, cx: &mut Context<Self>) {
        self.delete_selected(cx);
    }

        pub(crate) fn on_test_active_archive(
        &mut self,
        _: &TestActiveArchive,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.test_archive(cx);
    }

        pub(crate) fn on_navigate_up(&mut self, _: &NavigateUp, _: &mut Window, cx: &mut Context<Self>) {
        if self.session.is_some() {
            self.explorer.update(cx, |explorer, cx| explorer.navigate_up(cx));
        }
    }

        pub(crate) fn on_open_selected(&mut self, _: &OpenSelected, _: &mut Window, cx: &mut Context<Self>) {
        let Some(ix) = self.explorer.read(cx).active_index(cx) else {
            return;
        };
        let Some(row) = self.explorer.read(cx).rows(cx).get(ix).cloned() else {
            return;
        };
        if row.is_directory {
            let path = row.path;
            self.explorer.update(cx, |explorer, cx| explorer.navigate(&path, cx));
        } else {
            self.view_file(ix, cx);
        }
    }

        pub(crate) fn on_select_all_entries(
        &mut self,
        _: &SelectAllEntries,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.session.is_some() {
            self.explorer.update(cx, |explorer, cx| explorer.select_all_rows(cx));
        }
    }

        pub(crate) fn on_toggle_changes(&mut self, _: &ToggleChanges, _: &mut Window, cx: &mut Context<Self>) {
        if self.session.is_some() {
            self.changes_open = !self.changes_open;
            cx.notify();
        }
    }

        pub(crate) fn on_diff_with_base(&mut self, _: &DiffWithBase, window: &mut Window, cx: &mut Context<Self>) {
        self.open_diff_panel(window, cx);
    }

        pub(crate) fn on_diff_workspaces(
        &mut self,
        _: &DiffWorkspaces,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.compare_with(window, cx);
    }

        pub(crate) fn on_show_properties(
        &mut self,
        _: &ShowProperties,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.show_properties(window, cx);
    }

        pub(crate) fn on_copy_selected_paths(
        &mut self,
        _: &CopySelectedPaths,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.copy_selected_paths(cx);
    }

        pub(crate) fn on_checksum_selected(
        &mut self,
        _: &ChecksumSelected,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.checksum_selected(cx);
    }

        /// Stages (or unstages) the selected rows' subtrees.
    fn copy_selected_paths(&mut self, cx: &mut Context<Self>) {
        let rows = self.explorer.read(cx).selected_rows(cx);
        if rows.is_empty() {
            self.status = Some("Select entries to copy".into());
            cx.notify();
            return;
        }
        let text = rows
            .iter()
            .map(|row| row.path.clone())
            .collect::<Vec<_>>()
            .join("\r\n");
        cx.write_to_clipboard(ClipboardItem::new_string(text));
        self.status = Some(format!("Copied {} path(s)", rows.len()).into());
        cx.notify();
    }

        /// Computes digests for the selected files: entries are extracted into
    /// the work dir (already-extracted ones are reused) and hashed on the
    /// background executor; the digest table then opens as a dialog.
    fn checksum_selected(&mut self, cx: &mut Context<Self>) {
        let Some(session) = self.session.clone() else {
            return;
        };
        let targets: Vec<(String, u32)> = self
            .explorer
            .read(cx)
            .selected_rows(cx)
            .iter()
            .filter_map(|row| row.index.map(|index| (row.name.clone(), index)))
            .collect();
        if targets.is_empty() {
            self.status = Some("Select files to checksum".into());
            cx.notify();
            return;
        }
        let window = self.window;
        self.status = Some(
            format!(
                "Computing checksums for {} file(s)…",
                targets.len()
            )
            .into(),
        );
        cx.notify();
        cx.spawn(async move |_, cx| {
            let results = cx
                .background_executor()
                .spawn(async move {
                    let mut results = Vec::new();
                    for (name, index) in targets {
                        let extracted = {
                            let mut session = session_lock::lock(&session);
                            session.extract_to_workdir(index)
                        };
                        match extracted {
                            Ok(path) => {
                                // One read pass feeds every hasher; the
                                // naive loop reread the file per algorithm.
                                let digests: Vec<(SharedString, SharedString)> =
                                    match checksum::checksum_file_multi(
                                        &path,
                                        &CHECKSUM_ALGORITHMS,
                                    ) {
                                        Ok(results) => results
                                            .into_iter()
                                            .map(|result| {
                                                (
                                                    SharedString::from(
                                                        result.algorithm.name(),
                                                    ),
                                                    result.digest.into(),
                                                )
                                            })
                                            .collect(),
                                        Err(err) => vec![(
                                            "Error".into(),
                                            format!("read failed: {err}").into(),
                                        )],
                                    };
                                results.push((name, digests));
                            }
                            Err(err) => {
                                results.push((
                                    name,
                                    vec![("Error".into(), err.to_string().into())],
                                ));
                            }
                        }
                    }
                    results
                })
                .await;
            let Some(window) = window else {
                return;
            };
            let _ = window.update(cx, |_, window, cx| {
                window.open_dialog(cx, move |dialog, _window, cx| {
                    let muted = cx.theme().muted_foreground;
                    let results = results.clone();
                    let items: Vec<gpui::AnyElement> = results
                        .into_iter()
                        .map(|(name, digests)| {
                            let rows: Vec<gpui::AnyElement> = digests
                                .into_iter()
                                .map(|(label, digest)| {
                                    div()
                                        .flex()
                                        .flex_row()
                                        .gap_3()
                                        .py_0p5()
                                        .child(
                                            div()
                                                .w(px(70.0))
                                                .flex_shrink_0()
                                                .text_xs()
                                                .text_color(muted)
                                                .child(label),
                                        )
                                        .child(
                                            div()
                                                .flex_1()
                                                .min_w(px(0.0))
                                                .truncate()
                                                .text_xs()
                                                .child(digest),
                                        )
                                        .into_any_element()
                                })
                                .collect();
                            div()
                                .flex()
                                .flex_col()
                                .py_1()
                                .child(div().text_xs().child(name))
                                .children(rows)
                                .into_any_element()
                        })
                        .collect();
                    let _ = _window;
                    dialog
                        .title("Checksums")
                        .w(px(620.0))
                        .child(div().p_3().flex().flex_col().children(items))
                });
            });
        })
        .detach();
    }

        /// Extracts the activated file entry into the session work dir and opens
    /// it with the OS association.
    pub(crate) fn view_file(&mut self, ix: usize, cx: &mut Context<Self>) {
        let Some(session) = &self.session else {
            return;
        };
        let row = self.explorer.read(cx).rows(cx).get(ix).cloned();
        let Some(row) = row.filter(|row| !row.is_directory) else {
            return;
        };
        let Some(index) = row.index else {
            return;
        };
        let session = session.clone();
        let weak = cx.weak_entity();
        cx.spawn(async move |_, cx| {
            let opened = cx
                .background_executor()
                .spawn(async move {
                    let mut session = session_lock::lock(&session);
                    session.extract_to_workdir(index)
                })
                .await;
            match opened {
                Ok(fs_path) => open_with_association(&fs_path),
                Err(session::SessionError::Archive(bit7z_rs::ArchiveError::WrongPassword)) => {
                    let _ = weak.update(cx, |this, cx| {
                        this.needs_password = true;
                        this.status =
                            Some("Wrong password — use the toolbar button to retry".into());
                        cx.notify();
                    });
                }
                Err(err) => {
                    let _ = weak.update(cx, |this, cx| {
                        this.status = Some(format!("Extract failed: {err}").into());
                        cx.notify();
                    });
                }
            }
        })
        .detach();
    }

        pub(crate) fn delete_selected(&mut self, cx: &mut Context<Self>) {
        let Some(session) = &self.session else {
            return;
        };
        let Some(window) = self.window else {
            self.status = Some("No window attached".into());
            cx.notify();
            return;
        };
        let indices = self.explorer.read(cx).target_indices(cx);
        if indices.is_empty() {
            return;
        }
        let SessionSnapshot {
            archive_path,
            password,
        } = SessionSnapshot::capture(session);
        let weak = cx.weak_entity();
        let count = indices.len();
        cx.spawn(async move |_, cx| {
            let Ok(answer) = window.update(cx, |_, window, cx| {
                window.prompt(
                    PromptLevel::Info,
                    &format!("Delete {count} entries from the archive?"),
                    None,
                    &["Delete", "Cancel"],
                    cx,
                )
            }) else {
                return;
            };
            if answer.await != Ok(0) {
                return;
            }
            // Run the delete through the task pipeline (progress page, cancel,
            // typed outcome) instead of a direct engine.write on this thread.
            let _ = weak.update(cx, |this, cx| {
                let spec = JobSpec::Delete {
                    archive: archive_path,
                    indices,
                    password_hint: password.is_some(),
                };
                this.run_job(spec, password, cx);
            });
        })
        .detach();
    }

        /// Renames the single selected entry via a text-input dialog; the rename
    /// is applied to the archive on confirm.
    pub(crate) fn rename_selected(&mut self, cx: &mut Context<Self>) {
        let Some(window) = self.window else {
            return;
        };
        let weak = cx.weak_entity();
        cx.spawn(async move |_, cx| {
            let _ = window.update(cx, |_, window, cx| {
                let _ = weak.update(cx, |this, cx| this.rename_selected_in(window, cx));
            });
        })
        .detach();
    }

        pub(crate) fn rename_selected_in(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.session.is_none() {
            return;
        }
        let Some(row) = self.explorer.read(cx).focused_row(cx) else {
            self.status = Some("Select exactly one entry to rename".into());
            cx.notify();
            return;
        };
        let Some(archive_index) = row.index else {
            self.status = Some("Synthetic folders cannot be renamed".into());
            cx.notify();
            return;
        };
        let old_name = row.path.rsplit('/').next().unwrap_or(&row.path).to_string();
        let old_path = row.path.clone();
        let parent = row
            .path
            .rsplit_once('/')
            .map(|(parent, _)| parent.to_string());

        let weak = cx.weak_entity();
        let dialog_input = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder("New name")
                .default_value(old_name.clone())
        });
        window.open_dialog(cx, move |dialog, _, _| {
            let weak = weak.clone();
            let input = dialog_input.clone();
            let parent = parent.clone();
            let old_name = old_name.clone();
            let old_path = old_path.clone();
            dialog
                .title("Rename")
                .w(px(380.0))
                .child(div().p_3().child(Input::new(&input)))
                .on_ok(move |_, _, cx| {
                    let new_name = input.read(cx).value().trim().to_string();
                    if new_name.is_empty() || new_name.contains('/') {
                        return false;
                    }
                    let new_path = match &parent {
                        Some(parent) => format!("{parent}/{new_name}"),
                        None => new_name,
                    };
                    if new_path == old_path {
                        return true;
                    }
                    // Apply the rename through the task pipeline (progress page,
                    // cancel, typed outcome), then the reload runs on success.
                    let weak = weak.clone();
                    let work_dir_move = (old_path.clone(), new_path.clone());
                    cx.spawn(async move |cx| {
                        let _ = weak.update(cx, |this, cx| {
                            let Some(session) = this.session.clone() else {
                                return;
                            };
                            let SessionSnapshot {
                                archive_path: archive,
                                password,
                            } = SessionSnapshot::capture(&session);
                            let spec = JobSpec::Rename {
                                archive,
                                index: archive_index,
                                new_path,
                                password_hint: password.is_some(),
                            };
                            this.run_job_with_work_dir_move(
                                spec,
                                password,
                                Some(work_dir_move),
                                cx,
                            );
                        });
                    })
                    .detach();
                    true
                })
        });
    }

        /// Copies picked files into the session work directory under the current
    /// path. They enter the working overlay as unstaged additions, like any
    /// other edit — nothing touches the archive until a commit.
    pub(crate) fn add_files(&mut self, cx: &mut Context<Self>) {
        let Some(session) = &self.session else {
            return;
        };
        let current_path = self.explorer.read(cx).current_path().to_string();

        // Async dialog: see extract_selected for why the synchronous one
        // would crash inside the held App borrow.
        let session = session.clone();
        let weak = cx.weak_entity();
        cx.spawn(async move |_, cx| {
            let Some(picked) = rfd::AsyncFileDialog::new()
                .set_title("Add files")
                .pick_files()
                .await
            else {
                return;
            };
            if picked.is_empty() {
                return;
            }
            let files: Vec<std::path::PathBuf> = picked
                .into_iter()
                .map(|handle| handle.path().to_path_buf())
                .collect();
            let outcome = cx
                .background_executor()
                .spawn(async move {
                    let mut session = session_lock::lock(&session);
                    let mut added = 0usize;
                    for file in files {
                        let Some(name) = file.file_name() else {
                            continue;
                        };
                        let rel = if current_path.is_empty() {
                            name.to_string_lossy().to_string()
                        } else {
                            format!("{current_path}/{}", name.to_string_lossy())
                        };
                        if session.ingest_file(&file, &rel).is_ok() {
                            added += 1;
                        }
                    }
                    added
                })
                .await;
            let _ = weak.update(cx, |this, cx| {
                this.status = Some(format!("{outcome} file(s) added to the staging area").into());
                this.refresh_dirty(cx);
                this.explorer
                    .update(cx, |explorer, cx| explorer.refresh(cx));
                cx.notify();
            });
        })
        .detach();
    }

        pub(crate) fn extract_selected(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(session) = &self.session else {
            return;
        };
        let SessionSnapshot {
            archive_path,
            password,
        } = SessionSnapshot::capture(session);
        let indices = self.explorer.read(cx).target_indices(cx);
        if indices.is_empty() {
            self.status = Some("Nothing selected to extract".into());
            cx.notify();
            return;
        }
        // An encrypted archive without a stored password cannot even start:
        // ask for the password first, the user retries once it is stored.
        if password.is_none() {
            let engine = globals::engine(cx);
            let encrypted = engine
                .as_ref()
                .is_some_and(|engine| engine.is_encrypted(&archive_path).unwrap_or(false));
            if encrypted {
                self.status = Some("Password required — enter it to extract".into());
                self.prompt_for_password(window, cx);
                return;
            }
        }

        // The options dialog below must be opened from the live window; its
        // async Browse helper follows the same rule as every other native
        // dialog here — the synchronous rfd API re-enters the message loop
        // while we hold the App borrow and crashes on the first timer tick.
        self.open_extract_dialog(archive_path, indices, password, window, cx);
    }

        pub(crate) fn test_archive(&mut self, cx: &mut Context<Self>) {
        let Some(session) = &self.session else {
            return;
        };
        let SessionSnapshot {
            archive_path,
            password,
        } = SessionSnapshot::capture(session);
        let spec = JobSpec::Test {
            archive: archive_path,
            password_hint: password.is_some(),
        };
        self.run_job(spec, password, cx);
    }

        /// Shows entry properties in a dialog: full details for a single
    /// selection, totals for a multi-selection. Runs the dialog off the
    /// listener stack (spawn + window handle), like every other dialog.
    pub(crate) fn show_properties(&mut self, _window: &mut Window, cx: &mut Context<Self>) {
        let Some(window) = self.window else {
            return;
        };
        let selected = self.explorer.read(cx).selected_rows(cx);
        if selected.is_empty() {
            self.status = Some("Select an entry to inspect".into());
            cx.notify();
            return;
        }
        let weak = cx.weak_entity();
        cx.spawn(async move |_, cx| {
            let _ = window.update(cx, |_, window, cx| {
                let rows: Vec<(SharedString, SharedString)> = if selected.len() == 1 {
                    let row = &selected[0];
                    vec![
                        ("Name".into(), row.name.clone().into()),
                        ("Path".into(), row.path.clone().into()),
                        ("Size".into(), explorer::model::format_size(row.size).into()),
                        (
                            "Packed".into(),
                            explorer::model::format_size(row.packed).into(),
                        ),
                        ("Modified".into(), row.modified.clone().into()),
                        (
                            "Attributes".into(),
                            explorer::model::attr_string(row).into(),
                        ),
                        (
                            "CRC".into(),
                            row.crc
                                .map(|crc| format!("{crc:08X}"))
                                .unwrap_or_else(|| "-".into())
                                .into(),
                        ),
                        ("Method".into(), row.method.clone().into()),
                    ]
                } else {
                    let files = selected.iter().filter(|row| !row.is_directory).count();
                    let dirs = selected.len() - files;
                    let total: u64 = selected.iter().map(|row| row.size).sum();
                    let packed: u64 = selected.iter().map(|row| row.packed).sum();
                    vec![
                        ("Entries".into(), format!("{}", selected.len()).into()),
                        ("Files".into(), format!("{files}").into()),
                        ("Folders".into(), format!("{dirs}").into()),
                        (
                            "Total size".into(),
                            explorer::model::format_size(total).into(),
                        ),
                        (
                            "Total packed".into(),
                            explorer::model::format_size(packed).into(),
                        ),
                    ]
                };
                window.open_dialog(cx, move |dialog, window, cx| {
                    let muted = cx.theme().muted_foreground;
                    let rows = rows.clone();
                    let items: Vec<gpui::AnyElement> = rows
                        .into_iter()
                        .map(|(label, value)| {
                            div()
                                .flex()
                                .flex_row()
                                .gap_3()
                                .py_0p5()
                                .child(
                                    div()
                                        .w(px(110.0))
                                        .flex_shrink_0()
                                        .text_xs()
                                        .text_color(muted)
                                        .child(label),
                                )
                                .child(
                                    div()
                                        .flex_1()
                                        .min_w(px(0.0))
                                        .truncate()
                                        .text_xs()
                                        .child(value),
                                )
                                .into_any_element()
                        })
                        .collect();
                    let _ = window;
                    dialog
                        .title("Properties")
                        .w(px(440.0))
                        .child(div().p_3().flex().flex_col().children(items))
                });
            });
        })
        .detach();
    }

        /// Offers a picker of the other open archive workspaces and compares the
    /// chosen one against this one (both working views), opening the result
    /// in a diff panel.
    pub(crate) fn compare_with(&mut self, _window: &mut Window, cx: &mut Context<Self>) {
        let Some(session) = &self.session else {
            return;
        };
        let others = globals::other_archive_sessions(cx, cx.entity().entity_id());
        if others.is_empty() {
            self.status = Some("Open another archive to compare with".into());
            cx.notify();
            return;
        }
        let weak = cx.weak_entity();
        let window_handle = self.window;
        cx.spawn(async move |_, cx| {
            let Some(window_handle) = window_handle else {
                return;
            };
            let _ = window_handle.update(cx, |_, window, cx| {
                let items = others.clone();
                window.open_dialog(cx, move |dialog, _, _| {
                    let items = items.clone();
                    let weak = weak.clone();
                    let rows = items
                        .into_iter()
                        .map(|(title, target_session)| {
                            let weak = weak.clone();
                            div()
                                .id(SharedString::from(format!("cmp-{title}")))
                                .px_2()
                                .py_1p5()
                                .rounded_sm()
                                .text_sm()
                                .cursor_pointer()
                                .hover(|el| el.bg(hsla(0.0, 0.0, 0.5, 0.15)))
                                .child(SharedString::from(title.clone()))
                                .on_click(move |_, window, cx| {
                                    window.close_dialog(cx);
                                    let _ = weak.update(cx, |this, cx| {
                                        this.spawn_cross_compare(
                                            target_session.clone(),
                                            title.clone(),
                                            cx,
                                        )
                                    });
                                })
                        })
                        .collect::<Vec<_>>();
                    dialog
                        .title("Compare with…")
                        .w(px(360.0))
                        .child(div().p_2().flex().flex_col().gap_0p5().children(rows))
                });
            });
        })
        .detach();
    }

        /// Runs the two-working-trees comparison against `target` off the UI
    /// thread and opens the diff panel. Both sessions are locked in a fixed
    /// order (by session id) so two concurrent comparisons cannot deadlock.
    fn spawn_cross_compare(
        &mut self,
        target: Arc<Mutex<ArchiveSession>>,
        target_title: String,
        cx: &mut Context<Self>,
    ) {
        let Some(source) = self.session.clone() else {
            return;
        };
        let Some(engine) = globals::engine(cx) else {
            self.status = Some("7-Zip engine not loaded".into());
            cx.notify();
            return;
        };
        let Some(window_handle) = self.window else {
            return;
        };
        let source_title = self.title.to_string();
        self.status = Some(format!("Comparing with {target_title}…").into());
        cx.notify();
        let weak = cx.weak_entity();
        let provider_source = source.clone();
        let provider_target = target.clone();
        cx.spawn(async move |_, cx| {
            let report = cx
                .background_executor()
                .spawn(async move {
                    // Lock in ascending session-id order.
                    let source_id = session_lock::lock(&source).id();
                    let target_id = session_lock::lock(&target).id();
                    let (first, second, source_is_first) = if source_id <= target_id {
                        (source, target, true)
                    } else {
                        (target, source, false)
                    };
                    let first = session_lock::lock(&first);
                    let second = session_lock::lock(&second);
                    let first_tree = first.overlay().working();
                    let second_tree = second.overlay().working();
                    // DiffPanel's Base side is the source (this) workspace,
                    // Working side the target, regardless of lock order.
                    let report = if source_is_first {
                        tree_vs_tree(first_tree, second_tree)
                    } else {
                        tree_vs_tree(second_tree, first_tree)
                    };
                    (report, source_title, target_title)
                })
                .await;
            let (report, source_title, target_title) = report;
            let _ = weak.update(cx, |this, cx| {
                this.status = None;
                cx.notify();
            });
            let provider: Arc<dyn DiffContentProvider> = Arc::new(CrossWorkspaceProvider {
                source: provider_source,
                target: provider_target,
                engine,
            });
            let _ = window_handle.update(cx, |_, window, cx| {
                let _ = weak.update(cx, |_, cx| {
                    let panel = cx.new(|cx| {
                        DiffPanel::new(
                            format!("Compare — {source_title} vs {target_title}"),
                            report,
                            provider,
                            cx,
                        )
                    });
                    globals::open_center_panel(cx, panel, window);
                });
            });
        })
        .detach();
    }

        /// Compares the archive's base tree against the working view and opens
    /// the diff panel with the report.
    pub(crate) fn open_diff_panel(&mut self, _window: &mut Window, cx: &mut Context<Self>) {
        let Some(session) = &self.session else {
            self.status = Some("Open an archive first".into());
            cx.notify();
            return;
        };
        let Some(engine) = globals::engine(cx) else {
            self.status = Some("7-Zip engine not loaded".into());
            cx.notify();
            return;
        };
        let Some(window_handle) = self.window else {
            return;
        };
        let session = session.clone();
        let weak = cx.weak_entity();
        cx.spawn(async move |_, cx| {
            let report_session = session.clone();
            let report = cx
                .background_executor()
                .spawn(async move {
                    let session = session_lock::lock(&report_session);
                    tree_vs_tree(session.overlay().base(), session.overlay().working())
                })
                .await;
            let title: Option<String> = weak
                .read_with(cx, |this, _| Some(this.title.to_string()))
                .ok()
                .flatten();
            let Some(title) = title else { return };
            let provider: Arc<dyn DiffContentProvider> =
                Arc::new(SessionDiffProvider::new(session, engine));
            let _ = weak.update(cx, |_, cx| {
                let panel =
                    cx.new(|cx| DiffPanel::new(format!("Diff — {title}"), report, provider, cx));
                let _ = window_handle.update(cx, |_, window, cx| {
                    globals::open_center_panel(cx, panel, window);
                });
            });
        })
        .detach();
    }

        /// Builds the work-dir manifest and starts the CompressItems job that
    /// writes the new archive.
    pub(crate) fn export_to(
        &mut self,
        target: String,
        format: task::FormatSpec,
        password_text: String,
        cx: &mut Context<Self>,
    ) {
        let Some(session) = self.session.clone() else {
            return;
        };
        let items = {
            let session = session_lock::lock(&session);
            collect_manifest(session.work_dir(), self.keep_symlinks)
        };
        if items.is_empty() {
            self.status = Some("The workspace is empty — add files before exporting".into());
            cx.notify();
            return;
        }
        let password = (!password_text.is_empty())
            .then(|| password::Password::new(password_text))
            .or_else(|| {
                let session = session_lock::lock(&session);
                session.password().cloned()
            });
        let target_path = PathBuf::from(&target);
        let spec = JobSpec::CompressItems {
            items: items
                .into_iter()
                .map(|(fs_path, archive_path)| task::AddItem {
                    fs_path,
                    archive_path,
                })
                .collect(),
            target: target_path.clone(),
            format,
            level: task::LevelSpec::default(),
            solid: None,
            volume: None,
            threads: None,
            encrypt_headers: false,
            password_hint: password.is_some(),
        };
        self.run_job(spec, password, cx);
    }

        /// Saves the workspace edit record (JSON manifest) through the async
    /// save dialog.
    pub(crate) fn save_edit_record(&mut self, _window: &mut Window, cx: &mut Context<Self>) {
        let Some(session) = self.session.clone() else {
            return;
        };
        let keep = self.keep_symlinks;
        let items = {
            let session = session_lock::lock(&session);
            collect_manifest(session.work_dir(), keep)
        };
        if items.is_empty() {
            self.status = Some("The workspace is empty — nothing to record".into());
            cx.notify();
            return;
        }
        let record = WorkspaceEditRecord {
            version: WORKSPACE_RECORD_VERSION,
            keep_symlinks: keep,
            items: items
                .into_iter()
                .map(|(fs_path, archive_path)| RecordItem {
                    fs_path,
                    archive_path,
                })
                .collect(),
        };
        let weak = cx.weak_entity();
        cx.spawn(async move |_, cx| {
            let Some(picked) = rfd::AsyncFileDialog::new()
                .set_title("Save workspace edit record")
                .add_filter("Workspace record", &["json"])
                .set_file_name("workspace.b7ws.json")
                .save_file()
                .await
            else {
                return; // dialog dismissed
            };
            let path = picked.path().to_path_buf();
            let json = serde_json::to_string_pretty(&record).unwrap_or_default();
            let written = std::fs::write(&path, json).is_ok();
            let _ = weak.update(cx, |this, cx| {
                this.status = Some(if written {
                    format!("Saved edit record to {}", path.display()).into()
                } else {
                    "Failed to write the edit record".into()
                });
                cx.notify();
            });
        })
        .detach();
    }
}

#[cfg(target_os = "windows")]
fn open_with_association(path: &std::path::Path) {
    let _ = std::process::Command::new("cmd")
        .args(["/C", "start", ""])
        .arg(path)
        .spawn();
}

#[cfg(not(target_os = "windows"))]
fn open_with_association(path: &std::path::Path) {
    let _ = std::process::Command::new("xdg-open").arg(path).spawn();
}
