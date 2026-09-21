//! The archive document's form dialogs: extraction options and the
//! workspace export. Shared scaffolding lives here too (field captions,
//! the async folder picker) - the synchronous rfd API is banned in this
//! crate: it re-enters the message loop under an App borrow and crashes
//! on the first timer tick.

use super::ArchiveWorkspace;
use gpui::{AnyWindowHandle, App, AppContext, Context, Div, Entity, ParentElement, PromptLevel, Styled, Window, div, px};
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::checkbox::Checkbox;
use gpui_kit::component::input::{Input, InputState};
use gpui_kit::component::radio::Radio;
use gpui_kit::component::{ActiveTheme, Sizable, WindowExt, h_flex, v_flex};
use std::path::PathBuf;
use task::{JobSpec, OverwriteSpec};

/// Live inputs of the workspace export dialog.
struct ExportDialogState {
    target: Entity<InputState>,
    password: Entity<InputState>,
    format: task::FormatSpec,
    keep_symlinks: bool,
}

/// Live inputs of the extraction dialog, in an entity so the per-frame
/// content builder and the OK handler share the same state.
struct ExtractDialogState {
    destination: Entity<InputState>,
    password: Entity<InputState>,
    overwrite: OverwriteSpec,
    entire_archive: bool,
}

impl ExtractDialogState {
    /// The overwrite-policy radio options, in display order.
    const OVERWRITE_OPTIONS: [(OverwriteSpec, &'static str); 4] = [
        (OverwriteSpec::Ask, "Ask before overwrite"),
        (OverwriteSpec::Overwrite, "Overwrite existing files"),
        (OverwriteSpec::Skip, "Skip existing files"),
        (OverwriteSpec::AutoRename, "Auto-rename extracted files"),
    ];
}

impl ArchiveWorkspace {
        /// Opens the extraction options dialog (destination folder, overwrite
    /// policy, optional password, selection vs. entire archive) and starts
    /// the job on OK.
    pub(crate) fn open_extract_dialog(
        &mut self,
        archive_path: PathBuf,
        indices: Vec<u32>,
        password: Option<password::Password>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let default_destination = archive_path
            .parent()
            .unwrap_or_else(|| std::path::Path::new("."))
            .to_string_lossy()
            .into_owned();
        let weak = cx.weak_entity();
        let state = cx.new(|cx| {
            let destination = cx.new(|cx| {
                let mut input = InputState::new(window, cx).placeholder("Destination folder");
                input.set_value(default_destination, window, cx);
                input
            });
            let password_input = cx.new(|cx| {
                InputState::new(window, cx)
                    .placeholder("Password (optional)")
                    .masked(true)
            });
            ExtractDialogState {
                destination,
                password: password_input,
                overwrite: OverwriteSpec::Ask,
                entire_archive: false,
            }
        });

        window.open_dialog(cx, move |dialog, _window, _cx| {
            let dialog_state = state.clone();
            dialog
                .title("Extract")
                .w(px(440.0))
                .content(move |content, _window, cx| {
                    let muted = cx.theme().muted_foreground;
                    let state = dialog_state.read(cx);
                    let overwrite = state.overwrite;
                    let entire_archive = state.entire_archive;
                    let state_entity = dialog_state.clone();

                    let mut content = content
                        .child(field_label("Destination folder", muted))
                        .child(
                            h_flex().gap_2().child(
                                div()
                                    .flex_1()
                                    .min_w(px(0.0))
                                    .child(Input::new(&state.destination)),
                            ),
                        )
                        .child(
                            Button::new("browse-destination")
                                .label("Browse…")
                                .ghost()
                                .xsmall()
                                .on_click({
                                    let state_entity = state_entity.clone();
                                    move |_, window, cx| {
                                        browse_for_destination(
                                            state_entity.clone(),
                                            window.window_handle(),
                                            cx,
                                        )
                                    }
                                }),
                        )
                        .child(field_label("Overwrite policy", muted))
                        .child(v_flex().gap_1().children(
                            ExtractDialogState::OVERWRITE_OPTIONS
                                .iter()
                                .enumerate()
                                .map(|(ix, (spec, label))| {
                                    let state_entity = state_entity.clone();
                                    Radio::new(("overwrite-policy", ix))
                                        .label(*label)
                                        .checked(overwrite == *spec)
                                        .on_click(move |_, _, cx| {
                                            state_entity.update(cx, |state, _| {
                                                state.overwrite = *spec;
                                            });
                                        })
                                }),
                        ))
                        .child(field_label("Password", muted))
                        .child(div().w(px(240.0)).child(Input::new(&state.password)))
                        .child(
                            Checkbox::new("entire-archive")
                                .label("Extract the entire archive")
                                .checked(entire_archive)
                                .on_click({
                                    let state_entity = state_entity.clone();
                                    move |checked, _, cx| {
                                        state_entity.update(cx, |state, _| {
                                            state.entire_archive = *checked;
                                        });
                                    }
                                }),
                        );
                    if entire_archive {
                        content = content.child(
                            div()
                                .text_xs()
                                .text_color(muted)
                                .child("Every entry will be extracted."),
                        );
                    }
                    content
                })
                .on_ok({
                    let state = state.clone();
                    let archive_path = archive_path.clone();
                    let indices = indices.clone();
                    let password = password.clone();
                    let weak = weak.clone();
                    move |_, _, cx| {
                        let (destination, password_text, overwrite, entire_archive) = {
                            let state = state.read(cx);
                            (
                                state.destination.read(cx).value().to_string(),
                                state.password.read(cx).value().to_string(),
                                state.overwrite,
                                state.entire_archive,
                            )
                        };
                        let destination = destination.trim().to_string();
                        if destination.is_empty() {
                            return false; // keep the dialog open
                        }
                        let effective_password = (!password_text.is_empty())
                            .then(|| password::Password::new(password_text))
                            .or_else(|| password.clone());
                        let spec = JobSpec::Extract {
                            archive: archive_path.clone(),
                            items: if entire_archive { Vec::new() } else { indices.clone() },
                            target: PathBuf::from(destination),
                            overwrite,
                            password_hint: effective_password.is_some(),
                        };
                        weak.update(cx, |this, cx| this.run_job(spec, effective_password, cx))
                            .is_ok()
                    }
                })
        });
    }

        /// Opens the export dialog for a blank (workspace-mode) document:
    /// target archive, format, optional password, and the keep-symlinks
    /// choice. OK builds the manifest and runs the CompressItems job.
    pub(crate) fn open_export_dialog(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let weak = cx.weak_entity();
        // An absolute default: a bare "workspace.7z" would resolve against
        // the process CWD, which for a GUI launch is out of our control.
        let default_target = paths::home_dir()
            .join("workspace.7z")
            .to_string_lossy()
            .into_owned();
        let state = cx.new(|cx| {
            let target = cx.new(|cx| {
                let mut input =
                    InputState::new(window, cx).placeholder("Archive path (.7z / .zip)");
                input.set_value(default_target, window, cx);
                input
            });
            let password = cx.new(|cx| {
                InputState::new(window, cx)
                    .placeholder("Password (optional)")
                    .masked(true)
            });
            ExportDialogState {
                target,
                password,
                format: task::FormatSpec::SevenZip,
                keep_symlinks: self.keep_symlinks,
            }
        });

        window.open_dialog(cx, move |dialog, _window, _cx| {
            let dialog_state = state.clone();
            dialog
                .title("Export workspace")
                .w(px(440.0))
                .content(move |content, _window, cx| {
                    let muted = cx.theme().muted_foreground;
                    let state = dialog_state.read(cx);
                    let state_entity = dialog_state.clone();
                    let formats: Vec<(task::FormatSpec, &'static str)> = vec![
                        (task::FormatSpec::SevenZip, ".7z"),
                        (task::FormatSpec::Zip, ".zip"),
                    ];
                    content
                        .child(field_label("Archive", muted))
                        .child(div().w_full().child(Input::new(&state.target)))
                        .child(field_label("Format", muted))
                        .child(h_flex().gap_3().children(
                            formats.into_iter().enumerate().map(|(ix, (spec, label))| {
                                let state_entity = state_entity.clone();
                                Radio::new(("export-format", ix))
                                    .label(label.to_string())
                                    .checked(state.format == spec)
                                    .on_click(move |_, _, cx| {
                                        state_entity.update(cx, |state, _| {
                                            state.format = spec;
                                        });
                                    })
                            }),
                        ))
                        .child(field_label("Password", muted))
                        .child(div().w(px(240.0)).child(Input::new(&state.password)))
                        .child(
                            Checkbox::new("keep-symlinks")
                                .label("Keep symbolic links")
                                .checked(state.keep_symlinks)
                                .on_click({
                                    let state_entity = state_entity.clone();
                                    move |checked, _, cx| {
                                        state_entity.update(cx, |state, _| {
                                            state.keep_symlinks = *checked;
                                        });
                                    }
                                }),
                        )
                })
                .on_ok({
                    let state = state.clone();
                    let weak = weak.clone();
                    move |_, window, cx| {
                        let (target, password_text, format, keep_symlinks) = {
                            let state = state.read(cx);
                            (
                                state.target.read(cx).value().to_string(),
                                state.password.read(cx).value().to_string(),
                                state.format,
                                state.keep_symlinks,
                            )
                        };
                        let target = target.trim().to_string();
                        if target.is_empty() {
                            return false; // keep the dialog open
                        }
                        if PathBuf::from(&target).exists() {
                            // The writer truncates the target before reading
                            // the inputs, so overwriting an existing file
                            // silently would destroy it. Confirm first; the
                            // dialog stays open until the prompt is answered.
                            let answer = window.prompt(
                                PromptLevel::Warning,
                                &format!("{target} already exists.\nOverwrite it?"),
                                None,
                                &["Overwrite", "Cancel"],
                                cx,
                            );
                            let weak = weak.clone();
                            let window_handle = window.window_handle();
                            cx.spawn(async move |cx| {
                                if answer.await != Ok(0) {
                                    return; // keep the file, keep the dialog
                                }
                                let _ = window_handle.update(cx, |_, window, cx| {
                                    window.close_dialog(cx);
                                });
                                let _ = weak.update(cx, |this, cx| {
                                    this.keep_symlinks = keep_symlinks;
                                    this.export_to(target, format, password_text, cx);
                                });
                            })
                            .detach();
                            return false; // keep the dialog open for now
                        }
                        weak.update(cx, |this, cx| {
                            this.keep_symlinks = keep_symlinks;
                            this.export_to(target, format, password_text, cx);
                        })
                        .is_ok()
                    }
                })
        });
    }
}

/// A small muted caption above a dialog field.
pub(crate) fn field_label(text: &'static str, color: gpui::Hsla) -> Div {
    div()
        .pt_2()
        .pb_1()
        .text_xs()
        .text_color(color)
        .child(text)
}

/// Folder picker for the extraction dialog's destination field. Runs on the
/// async rfd API: the synchronous one re-enters the message loop under an
/// App borrow and crashes on the first timer tick.

fn browse_for_destination(
    state: Entity<ExtractDialogState>,
    window: AnyWindowHandle,
    cx: &mut App,
) {
    cx.spawn(async move |cx| {
        let Some(picked) = rfd::AsyncFileDialog::new()
            .set_title("Extract to…")
            .pick_folder()
            .await
        else {
            return; // dialog dismissed
        };
        let path = picked.path().to_string_lossy().into_owned();
        let _ = window.update(cx, |_, window, cx| {
            state.update(cx, |state, cx| {
                state
                    .destination
                    .update(cx, |input, cx| input.set_value(path, window, cx));
            });
        });
    })
    .detach();
}
