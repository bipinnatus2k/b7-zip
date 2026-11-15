//! The new-archive dialog (folder mode): pick a source folder, name the
//! target archive, choose format/level, optionally protect it with a
//! password. The form's shape lives here; what a submission means lives in
//! the task crate's builders — the two meet only through [`CompressJob`]
//! and the [`JobSpec`] it produces, so the dialog never touches the engine.
//!
//! The password travels only as the submit call's out-of-band parameter
//! (ADR-0003): it never enters the spec or any persisted form.

mod keys;

use std::fmt;
use std::path::Path;

use app_services::{AppServices, SubmitError};
use ely_core::buttons::Button;
use ely_core::forms::{Choice, Input, PasswordInput, PathInput, Select, Switch, TextInput};
use ely_core::theme::ActiveTheme;
use ely_core::typography::Caption;
use gpui::{
    App, AppContext as _, Context, Entity, FocusHandle, Focusable, IntoElement,
    ParentElement, Render, SharedString, Styled, Window, div,
};
use gpui_kit::component::h_flex;
use gpui_kit::component::v_flex;
use password::Password;
use settings::Json;
use task::{CompressJob, FormatSpec, JobSpec, LevelSpec};
use ui::components::HostedDialog;

/// Why the form refuses to commit. The dialog vetoes with these; the
/// builders' own required-field checks stay the last line of defense.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FormError {
    MissingSource,
    MissingTarget,
    PasswordMismatch,
    HeadersNeedPassword,
}

impl fmt::Display for FormError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let text = match self {
            Self::MissingSource => "请选择要压缩的文件夹",
            Self::MissingTarget => "请填写压缩包的目标路径",
            Self::PasswordMismatch => "两次输入的密码不一致",
            Self::HeadersNeedPassword => "加密文件名需要先设置密码",
        };
        f.write_str(text)
    }
}

/// Validates the secret half of the form. An empty password is fine while
/// header encryption is off; the value leaves this function typed or not
/// at all.
fn validate_secret(
    password: &str,
    confirm: &str,
    encrypt_headers: bool,
) -> Result<Option<Password>, FormError> {
    if encrypt_headers && password.is_empty() {
        return Err(FormError::HeadersNeedPassword);
    }
    if password != confirm {
        return Err(FormError::PasswordMismatch);
    }
    Ok((!password.is_empty()).then(|| Password::new(password)))
}

/// Assembles the archive spec from the form's public half. Header encryption
/// is passed through as chosen; whether a password was actually set is the
/// caller's combining concern.
fn compose_spec(
    source: &str,
    target: &str,
    format: FormatSpec,
    level: LevelSpec,
    encrypt_headers: bool,
) -> Result<JobSpec, FormError> {
    if source.is_empty() {
        return Err(FormError::MissingSource);
    }
    if target.is_empty() {
        return Err(FormError::MissingTarget);
    }
    Ok(CompressJob::new(source, target)
        .format(format)
        .level(level)
        .encrypt_headers(encrypt_headers)
        .into_spec())
}

/// The `Select` wire value of a format choice.
fn format_value(format: FormatSpec) -> SharedString {
    match format {
        FormatSpec::Zip => "zip".into(),
        // This form only offers the two formats above; the remaining spec
        // variants have no wire value here and can only arrive as 7z.
        FormatSpec::SevenZip
        | FormatSpec::Tar
        | FormatSpec::GZip
        | FormatSpec::BZip2
        | FormatSpec::Xz
        | FormatSpec::Wim => "7z".into(),
    }
}

fn format_from_value(value: &str) -> FormatSpec {
    match value {
        "zip" => FormatSpec::Zip,
        _ => FormatSpec::SevenZip,
    }
}

/// The `Select` wire value of a level choice.
fn level_value(level: LevelSpec) -> SharedString {
    match level {
        LevelSpec::None => "store",
        LevelSpec::Fastest => "fastest",
        LevelSpec::Fast => "fast",
        LevelSpec::Normal => "normal",
        LevelSpec::Max => "maximum",
        LevelSpec::Ultra => "ultra",
    }
    .into()
}

fn level_from_value(value: &str) -> LevelSpec {
    match value {
        "store" => LevelSpec::None,
        "fastest" => LevelSpec::Fastest,
        "fast" => LevelSpec::Fast,
        "maximum" => LevelSpec::Max,
        "ultra" => LevelSpec::Ultra,
        _ => LevelSpec::Normal,
    }
}

fn level_choices() -> [Choice; 6] {
    [
        Choice::new("store", "仅存储"),
        Choice::new("fastest", "最快"),
        Choice::new("fast", "快速"),
        Choice::new("normal", "标准"),
        Choice::new("maximum", "最大"),
        Choice::new("ultra", "极限"),
    ]
}

/// One labeled form row: the label names the field, the control answers it.
fn field(label: &str, control: impl IntoElement) -> impl IntoElement {
    v_flex().gap_1().child(Caption::new(label)).child(control)
}

/// The new-archive form. Render entity: it owns four text-input states and
/// the controlled choice values.
pub struct NewArchiveDialog {
    source: Entity<TextInput>,
    target: Entity<TextInput>,
    password: Entity<TextInput>,
    confirm: Entity<TextInput>,
    format: FormatSpec,
    level: LevelSpec,
    encrypt_headers: bool,
    error: Option<SharedString>,
    focus: FocusHandle,
}

impl NewArchiveDialog {
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let source = cx.new(|cx| TextInput::new(window, cx).placeholder("选择要压缩的文件夹"));
        let target =
            cx.new(|cx| TextInput::new(window, cx).placeholder("例如 D:\\archives\\backup.7z"));
        let password = cx.new(|cx| TextInput::new(window, cx).masked());
        let confirm = cx.new(|cx| TextInput::new(window, cx).masked());
        Self {
            source,
            target,
            password,
            confirm,
            // Last-used seeding (ADR-0003 决定 5): the form opens on the
            // previous run's choices; an absent entry falls back to the
            // factory default.
            format: keys::settings().format.get(cx).0,
            level: keys::settings().level.get(cx).0,
            encrypt_headers: keys::settings().encrypt_headers.get(cx),
            error: None,
            focus: cx.focus_handle(),
        }
    }

    /// The default commit: validate, assemble the spec, submit through the
    /// job service, close on success. Validation failures stay near the
    /// action as inline text. M3 hook (ADR-0003 决定 5): the last-used
    /// write-back lands here, on OK, regardless of the submission result.
    fn commit(&mut self, _event: &gpui::ClickEvent, window: &mut Window, cx: &mut Context<Self>) {
        self.error = None;
        // Last-used write-back (ADR-0003 决定 5, M3): on OK, whatever the
        // submission's outcome — the choices are the user's. The password
        // fields never reach this.
        keys::settings().format.set(Json(self.format), cx);
        keys::settings().level.set(Json(self.level), cx);
        keys::settings().encrypt_headers.set(self.encrypt_headers, cx);

        let source = self.source.read(cx).text().to_string();
        let target = self.target.read(cx).text().to_string();
        let password_text = self.password.read(cx).text().to_string();
        let confirm_text = self.confirm.read(cx).text().to_string();

        let spec = match compose_spec(
            &source,
            &target,
            self.format,
            self.level,
            self.encrypt_headers,
        ) {
            Ok(spec) => spec,
            Err(error) => return self.veto(error, cx),
        };
        let password = match validate_secret(&password_text, &confirm_text, self.encrypt_headers) {
            Ok(password) => password,
            Err(error) => return self.veto(error, cx),
        };
        match AppServices::global(cx)
            .jobs()
            .update(cx, |jobs, cx| jobs.submit(spec, password.as_ref(), cx))
        {
            Ok(_) => {
                window.remove_window();
                return;
            }
            Err(SubmitError::EngineUnavailable) => {
                self.error = Some("归档引擎不可用，无法开始压缩".into())
            }
        }
        cx.notify();
    }

    /// Shows a veto reason next to the commit action.
    fn veto(&mut self, error: impl fmt::Display, cx: &mut Context<Self>) {
        self.error = Some(error.to_string().into());
        cx.notify();
    }

    /// Opens the platform save dialog for the target archive; the chosen
    /// path lands in the target field (the dialog itself confirms
    /// overwrites).
    fn browse_target(
        &mut self,
        _event: &gpui::ClickEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let target = self.target.clone();
        let chosen = cx.prompt_for_new_path(Path::new(""), None);
        window
            .spawn(cx, async move |cx| match chosen.await {
                Ok(Ok(Some(path))) => {
                    cx.update(|_, cx| {
                        target.update(cx, |input, cx| {
                            input.set_text(path.to_string_lossy().into_owned(), cx);
                        });
                    })
                    .ok();
                }
                outcome => log::warn!("new archive: target dialog ended: {outcome:?}"),
            })
            // G12 one-shot: the dialog answer lands via the weak window and
            // input handles; a dropped dialog ends the flow for good.
            .detach();
    }

    fn render_footer(&mut self, cx: &mut Context<Self>) -> impl IntoElement {
        h_flex()
            .justify_end()
            .gap_2()
            .child(
                Button::new("new-archive-cancel", "取消")
                    .on_click(|_, window, _| window.remove_window()),
            )
            .child(
                Button::new("new-archive-commit", "压缩")
                    .primary()
                    .on_click(cx.listener(Self::commit)),
            )
    }
}

impl Focusable for NewArchiveDialog {
    fn focus_handle(&self, _cx: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl Render for NewArchiveDialog {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let format_wire = format_value(self.format);
        let level_wire = level_value(self.level);

        HostedDialog::new()
            .description("选择源文件夹、目标压缩包与压缩选项。")
            .child(
                div().flex().flex_col().gap_4()
                    .child(field(
                        "源文件夹",
                        PathInput::new("new-archive-source", &self.source).directories(),
                    ))
                    .child(field(
                        "目标压缩包",
                        h_flex()
                            .gap_2()
                            .child(div().flex_1().child(Input::new(&self.target)))
                            .child(
                                Button::new("new-archive-browse", "浏览…")
                                    .on_click(cx.listener(Self::browse_target)),
                            ),
                    ))
                    .child(
                        h_flex()
                            .items_stretch()
                            .gap_3()
                            .child(
                                div().flex_1().child(field(
                                    "格式",
                                    Select::new(
                                        "new-archive-format",
                                        [Choice::new("7z", "7z"), Choice::new("zip", "Zip")],
                                    )
                                    .selected(format_wire)
                                    .on_change(cx.listener(
                                        |this, value: &SharedString, _, cx| {
                                            this.format = format_from_value(value);
                                            cx.notify();
                                        },
                                    )),
                                )),
                            )
                            .child(
                                div().flex_1().child(field(
                                    "压缩等级",
                                    Select::new("new-archive-level", level_choices())
                                        .selected(level_wire)
                                        .on_change(cx.listener(
                                            |this, value: &SharedString, _, cx| {
                                                this.level = level_from_value(value);
                                                cx.notify();
                                            },
                                        )),
                                )),
                            ),
                    )
                    .child(field("密码", PasswordInput::new(&self.password)))
                    .child(field("确认密码", PasswordInput::new(&self.confirm)))
                    .child(
                        Switch::new("new-archive-encrypt-headers", self.encrypt_headers)
                            .label("加密文件名")
                            .on_change({
                                let dialog = cx.weak_entity();
                                move |checked: bool, _, cx| {
                                    dialog
                                        .update(cx, |dialog, cx| {
                                            dialog.encrypt_headers = checked;
                                            cx.notify();
                                        })
                                        .ok();
                                }
                            }),
                    )
                    .children(self.error.clone().map(|error| {
                        div()
                            .text_sm()
                            .text_color(cx.theme().colors.danger)
                            .child(error)
                    })),
            )
            .footer(self.render_footer(cx))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn compose_spec_builds_a_compress_job() {
        let spec = compose_spec(
            "C:/docs",
            "C:/out.7z",
            FormatSpec::Zip,
            LevelSpec::Ultra,
            false,
        )
        .expect("form is complete");
        match spec {
            JobSpec::Compress {
                inputs,
                target,
                format,
                level,
                encrypt_headers,
                ..
            } => {
                assert_eq!(inputs, vec![std::path::PathBuf::from("C:/docs")]);
                assert_eq!(target, std::path::PathBuf::from("C:/out.7z"));
                assert_eq!(format, FormatSpec::Zip);
                assert_eq!(level, LevelSpec::Ultra);
                assert!(!encrypt_headers);
            }
            other => panic!("wrong spec: {other:?}"),
        }
    }

    #[test]
    fn compose_spec_vetoes_empty_fields() {
        assert_eq!(
            compose_spec(
                "",
                "C:/out.7z",
                FormatSpec::SevenZip,
                LevelSpec::Normal,
                false
            ),
            Err(FormError::MissingSource)
        );
        assert_eq!(
            compose_spec(
                "C:/docs",
                "",
                FormatSpec::SevenZip,
                LevelSpec::Normal,
                false
            ),
            Err(FormError::MissingTarget)
        );
    }

    #[test]
    fn validate_secret_rules() {
        // Plain archive, no password: fine. (Password is deliberately not
        // PartialEq — a secret compares by presence, not by value.)
        assert!(
            validate_secret("", "", false)
                .map(|secret| secret.is_none())
                .is_ok()
        );
        // A password must match its confirmation.
        assert_eq!(
            validate_secret("pw", "px", false).err(),
            Some(FormError::PasswordMismatch)
        );
        // Header encryption demands a password.
        assert_eq!(
            validate_secret("", "", true).err(),
            Some(FormError::HeadersNeedPassword)
        );
        // A matching pair types the secret.
        let secret = validate_secret("pw", "pw", true).expect("valid pair");
        assert_eq!(secret.expect("password set").as_str(), "pw");
    }

    #[test]
    fn select_wire_values_round_trip() {
        for (format, wire) in [(FormatSpec::SevenZip, "7z"), (FormatSpec::Zip, "zip")] {
            assert_eq!(format_value(format).as_ref(), wire);
            assert_eq!(format_from_value(wire), format);
        }
        for (level, wire) in [
            (LevelSpec::None, "store"),
            (LevelSpec::Fastest, "fastest"),
            (LevelSpec::Fast, "fast"),
            (LevelSpec::Normal, "normal"),
            (LevelSpec::Max, "maximum"),
            (LevelSpec::Ultra, "ultra"),
        ] {
            assert_eq!(level_value(level).as_ref(), wire);
            assert_eq!(level_from_value(wire), level);
        }
    }
}
