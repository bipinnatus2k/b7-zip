//! The extract dialog: where an archive's entries land, how existing files
//! are treated, and the optional password. Opened by the shell's
//! decompress verb (the document tab will be the second entry point once
//! the document layer lands). The form's shape lives here; the submission
//! means live in the task crate's `ExtractJob` — the two meet only through
//! the [`JobSpec`] it produces.
//!
//! The destination is per-archive (the archive's own directory), so it is
//! deliberately not persisted; only the overwrite policy is. The password
//! travels only as the submit call's out-of-band parameter (ADR-0003).
//! Scope (selection vs whole archive) waits for the document layer — v1
//! always extracts everything.

mod keys;

use std::fmt;
use std::path::PathBuf;

use app_services::{AppServices, SubmitError};
use ely_core::buttons::Button;
use ely_core::forms::{Choice, PasswordInput, PathInput, Select, TextInput};
use ely_core::theme::ActiveTheme;
use ely_core::typography::Caption;
use gpui::{
    App, AppContext as _, Context, Entity, FocusHandle, Focusable, InteractiveElement, IntoElement,
    ParentElement, Render, SharedString, Styled, Window, div, px, size,
};
use gpui_kit::component::{h_flex, v_flex};
use gpui_util::ResultExt;
use password::Password;
use settings::Json;
use task::{ExtractJob, JobSpec, NameEncoding, OverwriteSpec};
use ui::traits::windows::HostedWindowExt;

/// Why the form refuses to commit.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FormError {
    MissingDestination,
}

impl fmt::Display for FormError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let text = match self {
            Self::MissingDestination => "请填写解压目标目录",
        };
        f.write_str(text)
    }
}

/// Assembles the extraction spec. The whole archive is implied in v1.
fn compose_spec(
    archive: &PathBuf,
    destination: &str,
    overwrite: OverwriteSpec,
    items: Vec<u32>,
    encoding: NameEncoding,
) -> Result<JobSpec, FormError> {
    if destination.is_empty() {
        return Err(FormError::MissingDestination);
    }
    Ok(ExtractJob::new(archive.clone())
        .to(destination)
        .overwrite(overwrite)
        .items(items)
        .encoding(encoding)
        .into_spec()
        .expect("destination checked above"))
}

/// The `Select` wire value of an overwrite policy.
fn overwrite_value(overwrite: OverwriteSpec) -> SharedString {
    match overwrite {
        OverwriteSpec::Ask => "ask",
        OverwriteSpec::Overwrite => "overwrite",
        OverwriteSpec::Skip => "skip",
        OverwriteSpec::AutoRename => "auto_rename",
    }
    .into()
}

fn overwrite_from_value(value: &str) -> OverwriteSpec {
    match value {
        "overwrite" => OverwriteSpec::Overwrite,
        "skip" => OverwriteSpec::Skip,
        "auto_rename" => OverwriteSpec::AutoRename,
        _ => OverwriteSpec::Ask,
    }
}

fn overwrite_choices() -> [Choice; 4] {
    [
        Choice::new("ask", "询问"),
        Choice::new("overwrite", "覆盖"),
        Choice::new("skip", "跳过"),
        Choice::new("auto_rename", "自动重命名"),
    ]
}

/// One labeled form row: the label names the field, the control answers it.
fn field(label: &str, control: impl IntoElement) -> impl IntoElement {
    v_flex().gap_1().child(Caption::new(label)).child(control)
}

/// Opens the hosted dialog over `archive`, restricted to `items` when the
/// caller carries a selection (empty means the whole archive).
pub fn open_for(
    archive: PathBuf,
    items: Vec<u32>,
    encoding: NameEncoding,
    window: &mut Window,
    cx: &mut App,
) {
    let view = cx.new(|cx| ExtractDialog::new(archive, items, encoding, window, cx));
    cx.open_hosted("解压", size(px(520.0), px(400.0)), view).log_err();
}

/// The extract form. Render entity: it owns the destination, password text
/// inputs and the controlled policy value.
pub struct ExtractDialog {
    archive: PathBuf,
    /// The selected entry indices, or empty for the whole archive.
    items: Vec<u32>,
    /// The session's resolved filename decoding, carried into the job.
    encoding: NameEncoding,
    destination: Entity<TextInput>,
    password: Entity<TextInput>,
    overwrite: OverwriteSpec,
    error: Option<SharedString>,
    focus: FocusHandle,
}

impl ExtractDialog {
    pub fn new(
        archive: PathBuf,
        items: Vec<u32>,
        encoding: NameEncoding,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let destination = cx.new(|cx| TextInput::new(window, cx).placeholder("例如 D:\\extracted"));
        let password = cx.new(|cx| TextInput::new(window, cx).masked());
        Self {
            archive,
            items,
            encoding,
            destination,
            password,
            // Policy seeding (ADR-0003 决定 5): the previous run's choice;
            // an absent entry falls back to ask-before-overwrite.
            overwrite: keys::settings().overwrite.get(cx).0,
            error: None,
            focus: cx.focus_handle(),
        }
    }

    /// The default commit: validate, assemble the spec, submit through the
    /// job service, close on success. M3 hook: the policy write-back already
    /// happens below; nothing else is persisted.
    fn commit(&mut self, _event: &gpui::ClickEvent, window: &mut Window, cx: &mut Context<Self>) {
        self.error = None;
        let destination = self.destination.read(cx).text().to_string();
        let password_text = self.password.read(cx).text().to_string();

        // Policy write-back (ADR-0003 决定 5, M3): on OK, whatever the
        // submission's outcome.
        keys::settings().overwrite.set(Json(self.overwrite), cx);

        let spec = match compose_spec(
            &self.archive,
            &destination,
            self.overwrite,
            self.items.clone(),
            self.encoding,
        ) {
            Ok(spec) => spec,
            Err(error) => return self.veto(error, cx),
        };
        let password = (!password_text.is_empty()).then(|| Password::new(password_text));
        match AppServices::global(cx)
            .jobs()
            .update(cx, |jobs, cx| jobs.submit(spec, password.as_ref(), cx))
        {
            Ok(_) => {
                window.remove_window();
                return;
            }
            Err(SubmitError::EngineUnavailable) => {
                self.error = Some("归档引擎不可用，无法开始解压".into())
            }
        }
        cx.notify();
    }

    /// Shows a veto reason next to the commit action.
    fn veto(&mut self, error: impl fmt::Display, cx: &mut Context<Self>) {
        self.error = Some(error.to_string().into());
        cx.notify();
    }

    fn render_footer(&mut self, cx: &mut Context<Self>) -> impl IntoElement {
        h_flex()
            .justify_end()
            .gap_2()
            .child(
                Button::new("extract-cancel", "取消")
                    .on_click(|_, window, _| window.remove_window()),
            )
            .child(
                Button::new("extract-commit", "解压")
                    .primary()
                    .on_click(cx.listener(Self::commit)),
            )
    }
}

impl Focusable for ExtractDialog {
    fn focus_handle(&self, _cx: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl Render for ExtractDialog {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let overwrite_wire = overwrite_value(self.overwrite);
        let archive_name: SharedString = self
            .archive
            .file_name()
            .map(|name| name.to_string_lossy().into_owned().into())
            .unwrap_or_else(|| "（未知归档）".into());

        v_flex()
            .track_focus(&self.focus)
            .size_full()
            .p_5()
            .gap_4()
            .child(Caption::new(archive_name))
            .child(field(
                "目标目录",
                PathInput::new("extract-destination", &self.destination).directories(),
            ))
            .child(field(
                "覆盖策略",
                Select::new("extract-overwrite", overwrite_choices())
                    .selected(overwrite_wire)
                    .on_change(cx.listener(|this, value: &SharedString, _, cx| {
                        this.overwrite = overwrite_from_value(value);
                        cx.notify();
                    })),
            ))
            .child(field(
                "密码（归档未加密时留空）",
                PasswordInput::new(&self.password),
            ))
            .children(self.error.clone().map(|error| {
                div()
                    .text_sm()
                    .text_color(cx.theme().colors.danger)
                    .child(error)
            }))
            .child(self.render_footer(cx))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn compose_spec_builds_an_extract_job() {
        let spec = compose_spec(
            &PathBuf::from("C:/a.7z"),
            "C:/out",
            OverwriteSpec::Skip,
            Vec::new(),
            NameEncoding::Auto,
        )
        .expect("form is complete");
        match spec {
            JobSpec::Extract {
                archive,
                target,
                overwrite,
                items,
                ..
            } => {
                assert_eq!(archive, PathBuf::from("C:/a.7z"));
                assert_eq!(target, PathBuf::from("C:/out"));
                assert_eq!(overwrite, OverwriteSpec::Skip);
                // v1 extracts everything; a selection needs the document layer.
                assert!(items.is_empty());
            }
            other => panic!("wrong spec: {other:?}"),
        }
    }

    #[test]
    fn compose_spec_vetoes_an_empty_destination() {
        assert_eq!(
            compose_spec(
                &PathBuf::from("C:/a.7z"),
                "",
                OverwriteSpec::Ask,
                Vec::new(),
                NameEncoding::Auto
            ),
            Err(FormError::MissingDestination)
        );
    }

    #[test]
    fn compose_spec_carries_the_selection() {
        let spec = compose_spec(
            &PathBuf::from("C:/a.7z"),
            "C:/out",
            OverwriteSpec::Overwrite,
            vec![3, 7],
            NameEncoding::Auto,
        )
        .expect("form is complete");
        match spec {
            JobSpec::Extract { items, .. } => assert_eq!(items, vec![3, 7]),
            other => panic!("wrong spec: {other:?}"),
        }
        // Empty selection = whole archive.
        let whole = compose_spec(
            &PathBuf::from("C:/a.7z"),
            "C:/out",
            OverwriteSpec::Ask,
            Vec::new(),
            NameEncoding::Auto,
        )
        .expect("form is complete");
        match whole {
            JobSpec::Extract { items, .. } => assert!(items.is_empty()),
            other => panic!("wrong spec: {other:?}"),
        }
    }

    #[test]
    fn select_wire_values_round_trip() {
        for (overwrite, wire) in [
            (OverwriteSpec::Ask, "ask"),
            (OverwriteSpec::Overwrite, "overwrite"),
            (OverwriteSpec::Skip, "skip"),
            (OverwriteSpec::AutoRename, "auto_rename"),
        ] {
            assert_eq!(overwrite_value(overwrite).as_ref(), wire);
            assert_eq!(overwrite_from_value(wire), overwrite);
        }
    }
}
