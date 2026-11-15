//! The extract dialog: where an archive's entries land, how existing files
//! are treated, and the advanced options. Opened by the shell's decompress
//! verb and by a document's own extract action. The form's shape lives
//! here; the submission means live in the task crate's `ExtractJob` — the
//! two meet only through the [`JobSpec`] it produces.
//!
//! The password is never asked twice: the document open flow already
//! resolved it, and it travels out-of-band as the submit call's parameter
//! (ADR-0003). The default target is the shared contract (ADR-0008): the
//! archive's own directory + the name with its suffix stripped — 7-Zip's
//! default; the runner creates the folder when it is missing.

mod keys;

use std::fmt;
use std::path::PathBuf;

use app_services::{AppServices, SubmitError};
use ely_core::buttons::{Button, ButtonVariant, IconButton};
use ely_core::forms::{Choice, PathInput, Select, Switch, TextInput};
use ely_core::layout::Collapsible;
use ely_core::primitives::IconName;
use ely_core::theme::{ActiveTheme, ControlSize};
use ely_core::typography::Caption;
use gpui::{
    App, AppContext as _, Context, Entity, FocusHandle, Focusable, InteractiveElement, IntoElement,
    ParentElement, Pixels, Render, SharedString, StatefulInteractiveElement, Styled, Window, div,
    prelude::FluentBuilder as _, px, size,
};
use gpui_kit::component::button::ButtonVariants;
use gpui_kit::component::{Sizable, h_flex, v_flex};
use gpui_util::ResultExt;
use password::Password;
use settings::Json;
use task::{ExtractJob, JobSpec, NameEncoding, OverwriteSpec};
use ui::components::HostedDialog;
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
    advanced: &AdvancedOptions,
) -> Result<JobSpec, FormError> {
    if destination.is_empty() {
        return Err(FormError::MissingDestination);
    }
    Ok(ExtractJob::new(archive.clone())
        .to(destination)
        .overwrite(overwrite)
        .items(items)
        .encoding(encoding)
        .flatten(advanced.flatten)
        .keep_broken(advanced.keep_broken)
        .delete_source(advanced.delete_source)
        .background(advanced.background)
        .open_folder(advanced.open_folder)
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

/// The advanced options ("高级选项") the dialog persists: none is on the
/// plain surface, all ride the spec through to the runner. The factory
/// default turns the first two on — opening the target folder and
/// flattening the directory levels — which is what a fresh user expects
/// of an extract; explicit choices persist over these.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct AdvancedOptions {
    /// 解压后自动打开所在文件夹
    pub open_folder: bool,
    /// 自动去除多余的文件夹层级
    pub flatten: bool,
    /// 解压后自动删除源文件
    pub delete_source: bool,
    /// 保留损坏的文件
    pub keep_broken: bool,
    /// 后台解压
    pub background: bool,
}

impl Default for AdvancedOptions {
    fn default() -> Self {
        Self {
            open_folder: true,
            flatten: true,
            delete_source: false,
            keep_broken: false,
            background: false,
        }
    }
}

/// The extract window's size: the width is fixed; the height covers the
/// collapsed content with room for one veto line, and grows when 高级选项
/// is expanded (the five switches plus the save action).
const EXTRACT_DIALOG_WIDTH: Pixels = px(520.0);
const EXTRACT_DIALOG_COLLAPSED_HEIGHT: Pixels = px(330.0);
const EXTRACT_DIALOG_EXPANDED_HEIGHT: Pixels = px(510.0);

/// Opens the hosted dialog over `archive`, restricted to `items` when the
/// caller carries a selection (empty means the whole archive). The password
/// is the one that opened the archive — the dialog never asks again. The
/// window opens on the collapsed 高级选项; expanding grows the window.
pub fn open_for(
    archive: PathBuf,
    items: Vec<u32>,
    encoding: NameEncoding,
    password: Option<Password>,
    window: &mut Window,
    cx: &mut App,
) {
    let view = cx.new(|cx| ExtractDialog::new(archive, items, encoding, password, window, cx));
    cx.open_hosted(
        "解压",
        size(EXTRACT_DIALOG_WIDTH, EXTRACT_DIALOG_COLLAPSED_HEIGHT),
        view,
    )
    .log_err();
}

/// The extract form. Render entity: it owns the destination text input and
/// the controlled policy and advanced values.
pub struct ExtractDialog {
    archive: PathBuf,
    /// The selected entry indices, or empty for the whole archive.
    items: Vec<u32>,
    /// The session's resolved filename decoding, carried into the job.
    encoding: NameEncoding,
    /// The password that opened the archive, submitted out-of-band
    /// (ADR-0003); `None` for an unencrypted archive.
    password: Option<Password>,
    destination: Entity<TextInput>,
    overwrite: OverwriteSpec,
    advanced: AdvancedOptions,
    /// Whether 高级选项 shows its switches. Collapsed on open; toggling
    /// resizes the window between the collapsed and expanded heights.
    advanced_expanded: bool,
    error: Option<SharedString>,
    focus: FocusHandle,
}

impl ExtractDialog {
    pub fn new(
        archive: PathBuf,
        items: Vec<u32>,
        encoding: NameEncoding,
        password: Option<Password>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        // The default target is the shared contract (ADR-0008): the
        // archive's directory + the suffix-stripped name; the runner
        // creates the folder when it is missing.
        let default_target = task::default_extract_target(&archive);
        let destination = cx.new(|cx| {
            let mut input = TextInput::new(window, cx).placeholder("例如 D:\\extracted");
            input.set_text(default_target.to_string_lossy(), cx);
            input
        });
        Self {
            archive,
            items,
            encoding,
            password,
            destination,
            // Policy seeding (ADR-0003 决定 5): the previous run's choice;
            // an absent entry falls back to ask-before-overwrite.
            overwrite: keys::settings().overwrite.get(cx).0,
            advanced: keys::settings().advanced.get(cx).0,
            advanced_expanded: false,
            error: None,
            focus: cx.focus_handle(),
        }
    }

    /// The default commit: validate, assemble the spec, submit through the
    /// job service, close on success. M3 hook: the policy write-backs
    /// happen below; nothing else is persisted.
    fn commit(&mut self, _event: &gpui::ClickEvent, window: &mut Window, cx: &mut Context<Self>) {
        self.error = None;
        let destination = self.destination.read(cx).text().to_string();

        // Policy write-backs (ADR-0003 决定 5, M3): on OK, whatever the
        // submission's outcome — the choices are the user's.
        keys::settings().overwrite.set(Json(self.overwrite), cx);
        keys::settings()
            .advanced
            .set(Json(self.advanced.clone()), cx);

        let spec = match compose_spec(
            &self.archive,
            &destination,
            self.overwrite,
            self.items.clone(),
            self.encoding,
            &self.advanced,
        ) {
            Ok(spec) => spec,
            Err(error) => return self.veto(error, cx),
        };
        match AppServices::global(cx)
            .jobs()
            .update(cx, |jobs, cx| jobs.submit(spec, self.password.as_ref(), cx))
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

        HostedDialog::new()
            .description(SharedString::from(format!(
                "选择 {archive_name} 的解压目标与覆盖策略。"
            )))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap_4()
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
                    .child(self.render_advanced_section(cx))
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

impl ExtractDialog {
    /// The 高级选项 section: one collapsible header row; the switches and
    /// the save action only while expanded. Toggling resizes the window
    /// between the collapsed and expanded heights (both sized to their
    /// content; the section's own height is the only difference).
    fn render_advanced_section(&mut self, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        v_flex()
            .gap_2()
            .child(
                div().flex().child(
                    gpui_kit::component::button::Button::new("toggle1")
                        .icon(gpui_kit::assets::IconName::ChevronDown)
                        .label("高级选项")
                        .when(self.advanced_expanded, |this| {
                            this.icon(gpui_kit::assets::IconName::ChevronUp)
                        })
                        .xsmall()
                        .text()
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.advanced_expanded = !this.advanced_expanded;
                            // 高度跟随窗体内容: the window grows/shrinks with the
                            // section (the constants mirror the frame's chrome).
                            window.resize(size(
                                EXTRACT_DIALOG_WIDTH,
                                if this.advanced_expanded {
                                    EXTRACT_DIALOG_EXPANDED_HEIGHT
                                } else {
                                    EXTRACT_DIALOG_COLLAPSED_HEIGHT
                                },
                            ));
                            cx.notify();
                        })),
                ),
            )
            .child(
                Collapsible::new("extract-advanced-toggle", self.advanced_expanded).child(
                    div()
                        .text_color(theme.colors.fg_muted)
                        .flex()
                        .flex_col()
                        .gap_4()
                        .child(self.render_advanced(cx))
                        .child(self.render_save(cx)),
                ),
            )
    }

    /// 保存设置: persists the advanced options (and the overwrite policy)
    /// as this dialog's defaults for later runs. The choices also ride the
    /// commit path; this button saves them without submitting a job.
    fn render_save(&mut self, cx: &mut Context<Self>) -> impl IntoElement {
        Button::new("extract-save-settings", "保存设置").on_click(cx.listener(|this, _, _, cx| {
            keys::settings()
                .advanced
                .set(Json(this.advanced.clone()), cx);
            keys::settings().overwrite.set(Json(this.overwrite), cx);
            cx.notify();
        }))
    }

    /// The five advanced toggles, one switch per line.
    fn render_advanced(&mut self, cx: &mut Context<Self>) -> impl IntoElement {
        let advanced = self.advanced.clone();
        let toggle = |id: &'static str, label: &'static str, on: bool, cx: &mut Context<Self>| {
            let dialog = cx.weak_entity();
            Switch::new(id, on)
                .label(label)
                .on_change(move |checked: bool, _, cx| {
                    dialog
                        .update(cx, |dialog, cx| {
                            dialog.set_advanced(id, checked);
                            cx.notify();
                        })
                        .ok();
                })
        };
        v_flex()
            .gap_1()
            .child(toggle(
                "extract-open-folder",
                "解压后自动打开所在文件夹",
                advanced.open_folder,
                cx,
            ))
            .child(toggle(
                "extract-flatten",
                "自动去除多余的文件夹层级",
                advanced.flatten,
                cx,
            ))
            .child(toggle(
                "extract-delete-source",
                "解压后自动删除源文件",
                advanced.delete_source,
                cx,
            ))
            .child(toggle(
                "extract-keep-broken",
                "保留损坏的文件",
                advanced.keep_broken,
                cx,
            ))
            .child(toggle(
                "extract-background",
                "后台解压",
                advanced.background,
                cx,
            ))
    }

    /// One toggle flipped: the id carries which one.
    fn set_advanced(&mut self, id: &str, checked: bool) {
        match id {
            "extract-open-folder" => self.advanced.open_folder = checked,
            "extract-flatten" => self.advanced.flatten = checked,
            "extract-delete-source" => self.advanced.delete_source = checked,
            "extract-keep-broken" => self.advanced.keep_broken = checked,
            "extract-background" => self.advanced.background = checked,
            _ => {}
        }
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
            &AdvancedOptions::default(),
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
                NameEncoding::Auto,
                &AdvancedOptions::default()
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
            &AdvancedOptions::default(),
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
            &AdvancedOptions::default(),
        )
        .expect("form is complete");
        match whole {
            JobSpec::Extract { items, .. } => assert!(items.is_empty()),
            other => panic!("wrong spec: {other:?}"),
        }
    }

    #[test]
    fn compose_spec_carries_the_advanced_options() {
        let advanced = AdvancedOptions {
            open_folder: true,
            flatten: true,
            delete_source: true,
            keep_broken: true,
            background: true,
        };
        let spec = compose_spec(
            &PathBuf::from("C:/a.7z"),
            "C:/out",
            OverwriteSpec::Ask,
            Vec::new(),
            NameEncoding::Auto,
            &advanced,
        )
        .expect("form is complete");
        match spec {
            JobSpec::Extract {
                flatten,
                keep_broken,
                delete_source,
                background,
                open_folder,
                ..
            } => {
                assert!(flatten && keep_broken && delete_source && background && open_folder);
            }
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
