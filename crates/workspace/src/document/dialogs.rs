//! The archive document's form dialogs and the scaffolding they stand on.
//!
//! [`FormDialog`] centralizes what every dialog here used to hand-roll: the
//! state entity shared by the per-frame field renderer and the OK handler,
//! the open/title/width boilerplate, and the veto rule (commit returning
//! `false` keeps the dialog up). The synchronous rfd API is banned in this
//! crate — it re-enters the message loop under an App borrow and crashes on
//! the first timer tick — so file and folder pickers go through the async
//! one (see `browse_for_destination`).

use super::ArchiveWorkspace;
use crate::components::{labeled_field, open_form, prompt_answer, FormDialog};
use gpui::{
    SharedString,     AnyWindowHandle, App, AppContext, Context, Div, Entity, ParentElement, PromptLevel, Styled,
    Window, div, px,
};
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::checkbox::Checkbox;
use gpui_kit::component::input::{Input, InputState};
use gpui_kit::component::radio::Radio;
use gpui_kit::component::{ActiveTheme, Sizable, WindowExt, h_flex, v_flex};
use std::path::PathBuf;
use task::OverwriteSpec;

/// Live inputs of the extraction dialog, plus everything the OK step needs:
/// the job inputs are captured once, at open time.
struct ExtractDialogState {
    archive_path: PathBuf,
    indices: Vec<u32>,
    /// The session's stored password; a typed one wins if non-empty.
    password: Option<password::Password>,
    weak: gpui::WeakEntity<ArchiveWorkspace>,
    destination: Entity<InputState>,
    password_input: Entity<InputState>,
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

impl FormDialog for ExtractDialogState {
    const TITLE: &'static str = "Extract";
    const WIDTH: f32 = 440.0;

    fn fields(state: &Entity<Self>, cx: &App) -> Div {
        let muted = cx.theme().muted_foreground;
        let this = state.read(cx);
        let overwrite = this.overwrite;
        let entire_archive = this.entire_archive;
        let state_entity = state.clone();

        let mut content = div()
            .flex()
            .flex_col()
            .child(labeled_field(
                "Destination folder",
                h_flex().gap_2().child(
                    div()
                        .flex_1()
                        .min_w(px(0.0))
                        .child(Input::new(&this.destination)),
                ),
                muted,
            ))
            .child(
                Button::new("browse-destination")
                    .label("Browse…")
                    .ghost()
                    .xsmall()
                    .on_click({
                        let state_entity = state_entity.clone();
                        move |_, window, cx| {
                            browse_for_destination(state_entity.clone(), window.window_handle(), cx)
                        }
                    }),
            )
            .child(labeled_field(
                "Overwrite policy",
                v_flex().gap_1().children(
                Self::OVERWRITE_OPTIONS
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
                ),
                muted,
            ))
            .child(labeled_field(
                "Password",
                div().w(px(240.0)).child(Input::new(&this.password_input)),
                muted,
            ))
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
    }

    fn commit(state: &Entity<Self>, _window: &mut Window, cx: &mut App) -> bool {
        let (destination, password_text, overwrite, entire_archive) = {
            let this = state.read(cx);
            (
                this.destination.read(cx).value().trim().to_string(),
                this.password_input.read(cx).value().to_string(),
                this.overwrite,
                this.entire_archive,
            )
        };
        if destination.is_empty() {
            return false; // keep the dialog open
        }
        // Remember the form as "last used" for the next run. The password
        // never takes part in this.
        settings::update(cx, |s| {
            s.set_last_used(
                task::ExtractOptions::SETTINGS_KEY,
                &task::ExtractOptions {
                    destination: PathBuf::from(&destination),
                    overwrite: Some(overwrite),
                    entire_archive,
                },
            );
        });
        // The form builds the job; the password travels out-of-band, never
        // inside the spec. Drop the read borrow before the update below.
        let (spec, effective_password, weak) = {
            let this = state.read(cx);
            let effective_password = if password_text.is_empty() {
                this.password.clone()
            } else {
                Some(password::Password::new(password_text))
            };
            let mut job = task::ExtractJob::new(this.archive_path.clone());
            if !entire_archive {
                job = job.items(this.indices.clone());
            }
            let spec = job
                .to(destination)
                .overwrite(overwrite)
                .into_spec()
                .expect("dialog validation guarantees a destination");
            (spec, effective_password, this.weak.clone())
        };
        weak.update(cx, |this, cx| this.run_job(spec, effective_password, cx))
            .is_ok()
    }
}

/// The password prompt: a masked single-field dialog popped whenever an
/// operation is blocked on a password. The submit callback receives the
/// entered password and owns the retry semantics — a wrong password is
/// handled by simply opening the prompt again (7-Zip behavior).
pub(crate) struct PasswordDialog {
    prompt: SharedString,
    password: Entity<InputState>,
    on_submit: std::rc::Rc<dyn Fn(&str, &mut Window, &mut App)>,
}

impl PasswordDialog {
    pub(crate) fn new(
        prompt: impl Into<SharedString>,
        window: &mut Window,
        cx: &mut Context<Self>,
        on_submit: impl Fn(&str, &mut Window, &mut App) + 'static,
    ) -> Self {
        Self {
            prompt: prompt.into(),
            password: cx.new(|cx| {
                InputState::new(window, cx)
                    .placeholder("Password")
                    .masked(true)
            }),
            on_submit: std::rc::Rc::new(on_submit),
        }
    }
}

impl FormDialog for PasswordDialog {
    const TITLE: &'static str = "Password";
    const WIDTH: f32 = 380.0;

    fn fields(state: &Entity<Self>, cx: &App) -> Div {
        let this = state.read(cx);
        div().flex().flex_col().child(
            div()
                .text_sm()
                .child(this.prompt.clone())
                .child(
                    div()
                        .mt_2()
                        .w(px(240.0))
                        .child(Input::new(&this.password)),
                ),
        )
    }

    fn commit(state: &Entity<Self>, window: &mut Window, cx: &mut App) -> bool {
        let (password, on_submit) = {
            let this = state.read(cx);
            let password = this.password.read(cx).value().trim().to_string();
            if password.is_empty() {
                return false; // keep the dialog open
            }
            (password, this.on_submit.clone())
        };
        on_submit(&password, window, cx);
        true
    }
}

/// Pops the password prompt. `on_submit` receives the entered password.
pub(crate) fn open_password_prompt(
    window: &mut Window,
    cx: &mut App,
    prompt: impl Into<SharedString>,
    on_submit: impl Fn(&str, &mut Window, &mut App) + 'static,
) {
    let state = cx.new(|cx| PasswordDialog::new(prompt, window, cx, on_submit));
    open_form(window, cx, state);
}

/// Live inputs of the new-folder dialog: the directory the folder goes
/// into plus the name input.
pub(crate) struct NewFolderDialogState {
    pub(crate) weak: gpui::WeakEntity<ArchiveWorkspace>,
    pub(crate) current_path: String,
    pub(crate) name: Entity<InputState>,
}

impl FormDialog for NewFolderDialogState {
    const TITLE: &'static str = "New Folder";
    const WIDTH: f32 = 380.0;

    fn fields(state: &Entity<Self>, cx: &App) -> Div {
        let muted = cx.theme().muted_foreground;
        let this = state.read(cx);
        div().flex().flex_col().child(labeled_field(
            "Folder name",
            div().w(px(240.0)).child(Input::new(&this.name)),
            muted,
        ))
    }

    fn commit(state: &Entity<Self>, _window: &mut Window, cx: &mut App) -> bool {
        let (current_path, name) = {
            let this = state.read(cx);
            let name = this.name.read(cx).value().trim().to_string();
            (this.current_path.clone(), name)
        };
        if name.is_empty() || name.contains('/') || name.contains('\\') {
            return false; // keep the dialog open
        }
        let rel = if current_path.is_empty() {
            name
        } else {
            format!("{current_path}/{name}")
        };
        let weak = state.read(cx).weak.clone();
        weak.update(cx, |this, cx| this.apply_create_folder(&rel, cx))
            .is_ok()
    }
}

/// Live inputs of the workspace export dialog, plus the owning document
/// (the OK step records the keep-symlinks choice back onto it).
struct ExportDialogState {
    weak: gpui::WeakEntity<ArchiveWorkspace>,
    target: Entity<InputState>,
    password: Entity<InputState>,
    format: task::FormatSpec,
    keep_symlinks: bool,
}

impl FormDialog for ExportDialogState {
    const TITLE: &'static str = "Export workspace";
    const WIDTH: f32 = 440.0;

    fn fields(state: &Entity<Self>, cx: &App) -> Div {
        let muted = cx.theme().muted_foreground;
        let this = state.read(cx);
        let state_entity = state.clone();
        let formats: Vec<(task::FormatSpec, &'static str)> = vec![
            (task::FormatSpec::SevenZip, ".7z"),
            (task::FormatSpec::Zip, ".zip"),
        ];
        div()
            .flex()
            .flex_col()
            .child(labeled_field(
                "Archive",
                div().w_full().child(Input::new(&this.target)),
                muted,
            ))
            .child(labeled_field(
                "Format",
                h_flex().gap_3().children(
                    formats.into_iter().enumerate().map(|(ix, (spec, label))| {
                        let state_entity = state_entity.clone();
                        Radio::new(("export-format", ix))
                            .label(label.to_string())
                            .checked(this.format == spec)
                            .on_click(move |_, _, cx| {
                                state_entity.update(cx, |state, _| {
                                    state.format = spec;
                                });
                            })
                    }),
                ),
                muted,
            ))
            .child(labeled_field(
                "Password",
                div().w(px(240.0)).child(Input::new(&this.password)),
                muted,
            ))
            .child(
                Checkbox::new("keep-symlinks")
                    .label("Keep symbolic links")
                    .checked(this.keep_symlinks)
                    .on_click({
                        let state_entity = state_entity.clone();
                        move |checked, _, cx| {
                            state_entity.update(cx, |state, _| {
                                state.keep_symlinks = *checked;
                            });
                        }
                    }),
            )
    }

    fn commit(state: &Entity<Self>, window: &mut Window, cx: &mut App) -> bool {
        let (target, password_text, format, keep_symlinks) = {
            let this = state.read(cx);
            (
                this.target.read(cx).value().trim().to_string(),
                this.password.read(cx).value().to_string(),
                this.format,
                this.keep_symlinks,
            )
        };
        if target.is_empty() {
            return false; // keep the dialog open
        }
        if PathBuf::from(&target).exists() {
            // The writer truncates the target before reading the inputs, so
            // overwriting an existing file silently would destroy it.
            // Confirm first; the dialog stays open until the prompt answers.
            let answer = window.prompt(
                PromptLevel::Warning,
                &format!("{target} already exists.\nOverwrite it?"),
                None,
                &["Overwrite", "Cancel"],
                cx,
            );
            let weak = state.read(cx).weak.clone();
            let window_handle = window.window_handle();
            cx.spawn(async move |cx| {
                if answer.await != Ok(prompt_answer::FIRST) {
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
        let weak = state.read(cx).weak.clone();
        weak.update(cx, |this, cx| {
            this.keep_symlinks = keep_symlinks;
            this.export_to(target, format, password_text, cx);
        })
        .is_ok()
    }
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
        // The form starts from last-used values; the archive's own folder is
        // the fallback for a first run.
        let last_used = settings::global(cx)
            .last_used::<task::ExtractOptions>(task::ExtractOptions::SETTINGS_KEY)
            .unwrap_or_default();
        let default_destination = if last_used.destination.as_os_str().is_empty() {
            archive_path
                .parent()
                .unwrap_or_else(|| std::path::Path::new("."))
                .to_string_lossy()
                .into_owned()
        } else {
            last_used.destination.to_string_lossy().into_owned()
        };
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
                archive_path,
                indices,
                password,
                weak,
                destination,
                password_input,
                overwrite: last_used.overwrite.unwrap_or(OverwriteSpec::Ask),
                entire_archive: last_used.entire_archive,
            }
        });
        open_form(window, cx, state);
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
                weak,
                target,
                password,
                format: task::FormatSpec::SevenZip,
                keep_symlinks: self.keep_symlinks,
            }
        });
        open_form(window, cx, state);
    }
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
