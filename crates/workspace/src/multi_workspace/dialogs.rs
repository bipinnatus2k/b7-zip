//! The shell's own dialog: new-archive (folder mode). The document dialogs
//! live in `document::dialogs`; this one runs before any archive tab exists,
//! so it belongs to the shell. It stands on the same [`FormDialog`]
//! scaffolding and starts its job through the shared
//! [`jobs::start_compress_job`](crate::document::jobs::start_compress_job).

use crate::components::labeled_field;
use crate::components::dialog::{FormDialog, open_form, prompt_answer};
use crate::document::jobs;
use gpui::{
    App, AppContext, Context, Div, Entity, ParentElement, PromptLevel, Styled, Window, div, px,
};
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::checkbox::Checkbox;
use gpui_kit::component::input::{Input, InputState};
use gpui_kit::component::radio::Radio;
use gpui_kit::component::{ActiveTheme, Sizable, WindowExt, h_flex};
use std::path::PathBuf;

use crate::globals;

/// The compression-level radio options, in display order.
const LEVEL_OPTIONS: [(task::LevelSpec, &str); 6] = [
    (task::LevelSpec::None, "Store"),
    (task::LevelSpec::Fastest, "Fastest"),
    (task::LevelSpec::Fast, "Fast"),
    (task::LevelSpec::Normal, "Normal"),
    (task::LevelSpec::Max, "Max"),
    (task::LevelSpec::Ultra, "Ultra"),
];

/// Opens the new-archive dialog. `Ok` starts a Compress job with the shared
/// progress page.
pub(crate) fn open_new_archive(window: &mut Window, cx: &mut App) {
    if globals::engine(cx).is_none() {
        window.push_notification("7-Zip engine is not loaded", cx);
        return;
    }
    let state = cx.new(|cx| NewArchiveDialogState::new(window, cx));
    open_form(window, cx, state);
}

/// Live inputs of the new-archive (folder mode) dialog.
struct NewArchiveDialogState {
    source: Entity<InputState>,
    target: Entity<InputState>,
    password: Entity<InputState>,
    volume_input: Entity<InputState>,
    format: task::FormatSpec,
    level: task::LevelSpec,
    solid: Option<bool>,
    volume: Option<u64>,
    encrypt_headers: bool,
}

impl NewArchiveDialogState {
    fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        // The form starts from last-used values; fresh installs get the
        // builder defaults.
        let last_used = settings::global(cx)
            .last_used::<task::CompressOptions>(task::CompressOptions::SETTINGS_KEY)
            .unwrap_or_default();
        Self {
            source: cx.new(|cx| {
                InputState::new(window, cx).placeholder("Folder to compress")
            }),
            target: cx.new(|cx| {
                InputState::new(window, cx).placeholder("Archive path (.7z / .zip)")
            }),
            password: cx.new(|cx| {
                InputState::new(window, cx)
                    .placeholder("Password (optional)")
                    .masked(true)
            }),
            volume_input: cx.new(|cx| {
                let mut input = InputState::new(window, cx)
                    .placeholder("Split to volumes, bytes (optional)");
                if let Some(volume) = last_used.volume {
                    input.set_value(volume.to_string(), window, cx);
                }
                input
            }),
            format: last_used.format,
            level: last_used.level,
            solid: last_used.solid,
            volume: last_used.volume,
            encrypt_headers: last_used.encrypt_headers,
        }
    }
}

impl FormDialog for NewArchiveDialogState {
    const TITLE: &'static str = "New Archive";
    const WIDTH: f32 = 440.0;

    fn fields(state: &Entity<Self>, cx: &App) -> Div {
        let muted = cx.theme().muted_foreground;
        let this = state.read(cx);
        let state_entity = state.clone();
        div()
            .flex()
            .flex_col()
            .child(labeled_field(
                "Source folder",
                h_flex()
                    .gap_2()
                    .child(
                        div()
                            .flex_1()
                            .min_w(px(0.0))
                            .child(Input::new(&this.source)),
                    )
                    .child(
                        Button::new("browse-source")
                            .label("Browse…")
                            .ghost()
                            .xsmall()
                            .on_click({
                                let state_entity = state_entity.clone();
                                move |_, window, cx| {
                                    pick_source_folder(
                                        state_entity.clone(),
                                        window.window_handle(),
                                        cx,
                                    )
                                }
                            }),
                    ),
                muted,
            ))
            .child(labeled_field(
                "Archive",
                div().w_full().child(Input::new(&this.target)),
                muted,
            ))
            .child(labeled_field(
                "Format",
                h_flex().gap_3().children(
                    [
                        (task::FormatSpec::SevenZip, ".7z"),
                        (task::FormatSpec::Zip, ".zip"),
                    ]
                    .into_iter()
                    .enumerate()
                    .map(|(ix, (spec, label))| {
                        let state_entity = state_entity.clone();
                        Radio::new(("new-archive-format", ix))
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
                "Compression level",
                h_flex().gap_3().flex_wrap().children(
                    LEVEL_OPTIONS.iter().enumerate().map(|(ix, (spec, label))| {
                        let state_entity = state_entity.clone();
                        Radio::new(("new-archive-level", ix))
                            .label(label.to_string())
                            .checked(this.level == *spec)
                            .on_click(move |_, _, cx| {
                                state_entity.update(cx, |state, _| {
                                    state.level = *spec;
                                });
                            })
                    }),
                ),
                muted,
            ))
            .child(labeled_field(
                "Solid archive (7z)",
                Checkbox::new("new-archive-solid")
                    .label("Treat the archive as one solid block")
                    .checked(this.solid == Some(true))
                    .on_click({
                        let state_entity = state_entity.clone();
                        move |checked, _, cx| {
                            state_entity.update(cx, |state, _| {
                                state.solid = Some(*checked);
                            });
                        }
                    }),
                muted,
            ))
            .child(labeled_field(
                "Split to volumes (bytes)",
                div().w(px(240.0)).child(Input::new(&this.volume_input)),
                muted,
            ))
            .child(labeled_field(
                "Password",
                div().w(px(240.0)).child(Input::new(&this.password)),
                muted,
            ))
            .child(
                Checkbox::new("encrypt-headers")
                    .label("Encrypt file names")
                    .checked(this.encrypt_headers)
                    .on_click({
                        let state_entity = state_entity.clone();
                        move |checked, _, cx| {
                            state_entity.update(cx, |state, _| {
                                state.encrypt_headers = *checked;
                            });
                        }
                    }),
            )
    }

    fn commit(state: &Entity<Self>, window: &mut Window, cx: &mut App) -> bool {
        let (source, target, format, level, solid, volume_text, password_text, encrypt_headers) = {
            let this = state.read(cx);
            (
                this.source.read(cx).value().trim().to_string(),
                this.target.read(cx).value().trim().to_string(),
                this.format,
                this.level,
                this.solid,
                this.volume_input.read(cx).value().trim().to_string(),
                this.password.read(cx).value().to_string(),
                this.encrypt_headers,
            )
        };
        if source.is_empty() || target.is_empty() {
            return false; // keep the dialog open
        }
        // An unparsable or zero volume size keeps the dialog open; empty
        // means no splitting.
        let volume = match volume_text.parse::<u64>() {
            Err(_) if !volume_text.is_empty() => return false,
            Ok(size) if size > 0 => Some(size),
            _ => None,
        };
        // Remember the form as "last used" for the next run. The password
        // never takes part in this.
        settings::update(cx, |s| {
            s.set_last_used(
                task::CompressOptions::SETTINGS_KEY,
                &task::CompressOptions {
                    format,
                    level,
                    solid,
                    volume,
                    encrypt_headers,
                },
            );
        });
        let job = task::CompressJob::new(&source, &target)
            .format(format)
            .level(level)
            .solid(solid)
            .volume(volume)
            .encrypt_headers(encrypt_headers);
        if PathBuf::from(&target).exists() {
            // The compress job truncates the target before reading the
            // source folder, so overwriting an existing file silently would
            // destroy it. Confirm first; the dialog stays open until the
            // prompt is answered.
            let answer = window.prompt(
                PromptLevel::Warning,
                &format!("{target} already exists.\nOverwrite it?"),
                None,
                &["Overwrite", "Cancel"],
                cx,
            );
            let window_handle = window.window_handle();
            cx.spawn(async move |cx| {
                if answer.await != Ok(prompt_answer::FIRST) {
                    return; // keep the file, keep the dialog
                }
                let _ = window_handle.update(cx, |_, window, cx| {
                    window.close_dialog(cx);
                    start_job(job, password_text, window, cx);
                });
            })
            .detach();
            return false; // keep the dialog open for now
        }
        start_job(job, password_text, window, cx)
    }
}

/// Builds the password value and hands the job to the shared assembly.
fn start_job(
    job: task::CompressJob,
    password_text: String,
    window: &mut Window,
    cx: &mut App,
) -> bool {
    let password = (!password_text.is_empty()).then(|| password::Password::new(password_text));
    jobs::start_compress_job(job, password, window, cx)
}

/// Folder picker for the source field. Async rfd only: the synchronous API
/// re-enters the message loop under an App borrow.
fn pick_source_folder(
    state: Entity<NewArchiveDialogState>,
    window: gpui::AnyWindowHandle,
    cx: &mut App,
) {
    cx.spawn(async move |cx| {
        let Some(picked) = rfd::AsyncFileDialog::new()
            .set_title("Folder to compress")
            .pick_folder()
            .await
        else {
            return;
        };
        let path = picked.path().to_string_lossy().into_owned();
        let _ = window.update(cx, |_, window, cx| {
            state.update(cx, |state, cx| {
                state.source.update(cx, |input, cx| {
                    input.set_value(path, window, cx);
                });
            });
        });
    })
    .detach();
}
