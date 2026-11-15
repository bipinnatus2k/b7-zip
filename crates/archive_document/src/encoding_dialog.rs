//! The filename-encoding selector (ADR-0005): full Windows code-page
//! catalog, live preview through 7-Zip, and an explicit "apply" that
//! persists the choice and reopens the document.

use crate::{ArchiveDocument, decoding_label};
use bit7z_rs::{CodePage, DecodingSource, NameDecoding, NameEncoding};
use ely_core::buttons::Button;
use ely_core::forms::TextInput;
use ely_core::typography::Caption;
use gpui::{
    AnyElement, App, AppContext as _, Context, Entity, FocusHandle, Focusable, InteractiveElement,
    IntoElement, ParentElement, Render, SharedString, Styled,
    Subscription, Task, WeakEntity,
    Window, div, px, size,
};
use gpui_kit::component::scroll::ScrollableElement as _;
use gpui_kit::component::{h_flex, v_flex};
use gpui_util::ResultExt;
use ui::components::HostedDialog;
use ui::traits::windows::HostedWindowExt;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum DialogChoice {
    Auto,
    Default,
    CodePage(CodePage),
}

impl DialogChoice {
    fn encoding(self) -> NameEncoding {
        match self {
            Self::Auto => NameEncoding::Auto,
            Self::Default => NameEncoding::Default,
            Self::CodePage(code_page) => NameEncoding::code_page(code_page),
        }
    }

    fn label(self) -> String {
        match self {
            Self::Auto => "自动检测".into(),
            Self::Default => "系统默认（7-Zip 规则）".into(),
            Self::CodePage(code_page) => {
                let label = bit7z_rs::choices().iter().find_map(|choice| match choice.target {
                    bit7z_rs::ChoiceTarget::CodePage(found) if found == code_page => {
                        Some(choice.label)
                    }
                    _ => None,
                });
                match label {
                    Some(label) => format!("{label} (CP{})", code_page.value()),
                    None => format!("CP{}", code_page.value()),
                }
            }
        }
    }

    fn search_key(self) -> String {
        match self {
            Self::Auto => "auto 自动检测".into(),
            Self::Default => "system default 系统默认".into(),
            Self::CodePage(code_page) => format!(
                "{} cp{} code page {}",
                self.label(),
                code_page.value(),
                code_page.value()
            ),
        }
    }
}

fn build_choices(decoding: Option<&NameDecoding>) -> (Vec<DialogChoice>, usize) {
    let mut weighted: Vec<(u16, CodePage)> = bit7z_rs::choices()
        .iter()
        .filter_map(|choice| match choice.target {
            bit7z_rs::ChoiceTarget::CodePage(code_page) => Some((choice.weight, code_page)),
            _ => None,
        })
        .collect();
    weighted.sort_by(|left, right| right.0.cmp(&left.0).then(left.1.cmp(&right.1)));

    let current = decoding.and_then(|decoding| decoding.code_page);
    let (ansi, oem) = bit7z_rs::system_code_pages();
    let mut front = Vec::new();
    if let Some(current) = current {
        front.push(current);
    }
    for value in [ansi, oem] {
        if let Some(code_page) = CodePage::new(value)
            && !front.contains(&code_page)
        {
            front.push(code_page);
        }
    }
    weighted.retain(|(_, code_page)| !front.contains(code_page));
    for code_page in front.into_iter().rev() {
        weighted.insert(0, (u16::MAX, code_page));
    }

    let selected = match decoding {
        Some(decoding) => match (decoding.applied, decoding.source) {
            (NameEncoding::CodePage { code_page }, _) => weighted
                .iter()
                .position(|(_, candidate)| *candidate == code_page)
                .map(|index| index + 2)
                .unwrap_or(2),
            (_, DecodingSource::Detected { .. }) => 0,
            _ => 1,
        },
        None => 0,
    };

    let mut choices = vec![DialogChoice::Auto, DialogChoice::Default];
    choices.extend(weighted.into_iter().map(|(_, code_page)| DialogChoice::CodePage(code_page)));
    (choices, selected)
}

/// Everything the dialog needs for live previews. Captured by the caller
/// while the document is already mutably borrowed, so the dialog never
/// re-borrows the document during construction or render.
pub(crate) type PreviewContext = (
    std::sync::Arc<dyn bit7z_rs::ArchiveEngine>,
    std::path::PathBuf,
    Option<password::Password>,
);

/// Opens the selector over the document's current decoding.
pub(crate) fn open(
    document: WeakEntity<ArchiveDocument>,
    decoding: Option<NameDecoding>,
    preview: Option<PreviewContext>,
    window: &mut Window,
    cx: &mut App,
) {
    let view = cx.new(|cx| EncodingDialog::new(document, decoding, preview, window, cx));
    cx.open_hosted("文件名编码", size(px(560.0), px(620.0)), view)
        .log_err();
}

pub struct EncodingDialog {
    document: WeakEntity<ArchiveDocument>,
    decoding: Option<NameDecoding>,
    preview_context: Option<PreviewContext>,
    choices: Vec<DialogChoice>,
    selected: usize,
    filter: Entity<TextInput>,
    custom: Entity<TextInput>,
    custom_error: Option<SharedString>,
    preview: Vec<String>,
    preview_error: Option<SharedString>,
    generation: u64,
    _filter_subscription: Subscription,
    _preview_task: Option<Task<()>>,
    focus: FocusHandle,
}

impl EncodingDialog {
    fn new(
        document: WeakEntity<ArchiveDocument>,
        decoding: Option<NameDecoding>,
        preview_context: Option<PreviewContext>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let (choices, selected) = build_choices(decoding.as_ref());
        let filter = cx.new(|cx| TextInput::new(window, cx).placeholder("搜索编码（名称或 CP 号）"));
        let custom = cx.new(|cx| TextInput::new(window, cx).placeholder("其他代码页，例如 936"));
        let _filter_subscription = cx.observe(&filter, |_, _, cx| cx.notify());
        let mut dialog = Self {
            document,
            decoding,
            preview_context,
            choices,
            selected,
            filter,
            custom,
            custom_error: None,
            preview: Vec::new(),
            preview_error: None,
            generation: 0,
            _filter_subscription,
            _preview_task: None,
            focus: cx.focus_handle(),
        };
        dialog.start_preview(cx);
        dialog
    }

    fn select(&mut self, index: usize, cx: &mut Context<Self>) {
        if index >= self.choices.len() {
            return;
        }
        self.selected = index;
        self.start_preview(cx);
        cx.notify();
    }

    fn start_preview(&mut self, cx: &mut Context<Self>) {
        self.generation = self.generation.wrapping_add(1);
        let generation = self.generation;
        self.preview.clear();
        self.preview_error = None;

        let Some((engine, path, password)) = self.preview_context.clone() else {
            return;
        };
        let encoding = self.choices[self.selected].encoding();
        let delay = std::time::Duration::from_millis(120);
        self._preview_task = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(delay).await;
            let result = cx
                .background_spawn(async move {
                    engine.preview_names(&path, password.as_ref(), encoding, 5)
                })
                .await;
            this.update(cx, |dialog, cx| {
                if dialog.generation != generation {
                    return;
                }
                match result {
                    Ok(names) => dialog.preview = names,
                    Err(error) => dialog.preview_error = Some(error.to_string().into()),
                }
                cx.notify();
            })
            .ok();
        }));
    }

    fn apply(&mut self, _: &gpui::ClickEvent, window: &mut Window, cx: &mut Context<Self>) {
        let encoding = self.choices[self.selected].encoding();
        if let Some(document) = self.document.upgrade() {
            let accepted = document.update(cx, |document, cx| {
                document.set_name_encoding(encoding, cx)
            });
            if accepted {
                window.remove_window();
            }
        } else {
            window.remove_window();
        }
    }

    fn use_custom(&mut self, _: &gpui::ClickEvent, window: &mut Window, cx: &mut Context<Self>) {
        let raw = self.custom.read(cx).text().trim().to_string();
        let digits = raw
            .strip_prefix("cp")
            .or_else(|| raw.strip_prefix("CP"))
            .unwrap_or(&raw);
        let code_page = digits
            .parse::<u32>()
            .ok()
            .and_then(CodePage::new);
        let Some(code_page) = code_page else {
            self.custom_error = Some("请输入有效的代码页数字".into());
            cx.notify();
            return;
        };
        if !bit7z_rs::code_page_is_valid(code_page) {
            self.custom_error = Some("该代码页在当前系统不可用".into());
            cx.notify();
            return;
        }
        if let Some(document) = self.document.upgrade() {
            let accepted = document.update(cx, |document, cx| {
                document.set_name_encoding(NameEncoding::code_page(code_page), cx)
            });
            if accepted {
                window.remove_window();
            }
        }
    }

    fn render_rows(&self, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let query = self.filter.read(cx).text().to_lowercase();
        self.choices
            .iter()
            .enumerate()
            .filter(|(_, choice)| {
                query.is_empty() || choice.search_key().to_lowercase().contains(&query)
            })
            .map(|(index, choice)| {
                let marker = if index == self.selected { "● " } else { "○ " };
                Button::new(
                    format!("encoding-row-{index}"),
                    format!("{marker}{}", choice.label()),
                )
                .on_click(cx.listener(move |this, _, _, cx| this.select(index, cx)))
                .into_any_element()
            })
            .collect()
    }
}

impl Focusable for EncodingDialog {
    fn focus_handle(&self, _cx: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl Render for EncodingDialog {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let current = self
            .decoding
            .as_ref()
            .map(decoding_label)
            .unwrap_or_else(|| "当前：未检测".into());

        let rows = self.render_rows(cx);
        let preview: Vec<AnyElement> = if let Some(error) = &self.preview_error {
            vec![Caption::new(error.clone()).into_any_element()]
        } else if self.preview.is_empty() {
            vec![Caption::new("（无预览）").into_any_element()]
        } else {
            self.preview
                .iter()
                .map(|name| {
                    div()
                        .text_size(px(12.0))
                        .child(name.clone())
                        .into_any_element()
                })
                .collect()
        };

        HostedDialog::new()
            .description(SharedString::from(format!(
                "{current}。选择编码后会重新加载归档；未保存的修改会阻止切换。"
            )))
            .child(
                v_flex()
                    .gap_3()
                    .child(self.filter.clone())
                    .child(
                        v_flex()
                            .id("encoding-list")
                            .gap_1()
                            .max_h(px(300.0))
                            .overflow_y_scrollbar()
                            .children(rows),
                    )
                    .child(
                        h_flex()
                            .gap_2()
                            .items_center()
                            .child(self.custom.clone())
                            .child(
                                Button::new("encoding-custom", "使用代码页")
                                    .on_click(cx.listener(Self::use_custom)),
                            ),
                    )
                    .children(self.custom_error.clone().map(Caption::new))
                    .child(Caption::new("文件名预览（选中条目名的显示效果）"))
                    .child(v_flex().gap_1().children(preview)),
            )
            .footer(
                h_flex()
                    .justify_end()
                    .gap_2()
                    .child(
                        Button::new("encoding-cancel", "取消")
                            .on_click(|_, window, _| window.remove_window()),
                    )
                    .child(
                        Button::new("encoding-apply", "应用")
                            .primary()
                            .on_click(cx.listener(Self::apply)),
                    ),
            )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use bit7z_rs::DecodingSource;

    fn decoding(applied: NameEncoding, code_page: Option<CodePage>) -> NameDecoding {
        NameDecoding {
            applied,
            code_page,
            source: DecodingSource::Detected { confident: true },
            supported: true,
            fingerprint: None,
        }
    }

    #[test]
    fn detected_code_page_is_pinned_and_selected() {
        let (choices, selected) = build_choices(Some(&decoding(
            NameEncoding::code_page(CodePage(936)),
            Some(CodePage(936)),
        )));
        assert_eq!(selected, 2);
        assert_eq!(choices[0], DialogChoice::Auto);
        assert_eq!(choices[1], DialogChoice::Default);
        assert_eq!(choices[2], DialogChoice::CodePage(CodePage(936)));
    }

    #[test]
    fn no_decoding_selects_auto() {
        let (choices, selected) = build_choices(None);
        assert_eq!(selected, 0);
        assert_eq!(choices[0], DialogChoice::Auto);
    }
}


#[cfg(test)]
mod preview_tests {
    use super::*;
    use bit7z_rs::{
        ArchiveEngine, ArchiveError, ArchiveListing, CompressOptions, DecodingSource, EngineOp,
        ExtractOptions, NameDecoding, NameEncoding, TestOptions, TestResult,
    };
    use gpui::TestAppContext;
    use std::path::{Path, PathBuf};
    use std::sync::Arc;

    struct PreviewEngine;

    impl ArchiveEngine for PreviewEngine {
        fn list(
            &self,
            _: &Path,
            _: Option<&password::Password>,
            _: NameEncoding,
        ) -> Result<ArchiveListing, ArchiveError> {
            Ok(ArchiveListing {
                entries: Vec::new(),
                decoding: Some(NameDecoding {
                    applied: NameEncoding::Default,
                    code_page: None,
                    source: DecodingSource::FormatDefined,
                    supported: true,
                    fingerprint: None,
                }),
            })
        }

        fn preview_names(
            &self,
            _: &Path,
            _: Option<&password::Password>,
            encoding: NameEncoding,
            _: usize,
        ) -> Result<Vec<String>, ArchiveError> {
            Ok(vec![format!("{encoding:?}")])
        }

        fn archive_comment(
            &self,
            _: &Path,
            _: Option<&password::Password>,
        ) -> Result<Option<String>, ArchiveError> {
            Ok(None)
        }

        fn extract(
            &self,
            _: &Path,
            _: &[u32],
            _: &Path,
            _: Option<&password::Password>,
            _: &ExtractOptions,
        ) -> Result<(), ArchiveError> {
            Err(ArchiveError::UnsupportedOperation("mock".into()))
        }

        fn extract_to_buffer(
            &self,
            _: &Path,
            _: u32,
            _: Option<&password::Password>,
        ) -> Result<Vec<u8>, ArchiveError> {
            Err(ArchiveError::UnsupportedOperation("mock".into()))
        }

        fn test(
            &self,
            _: &Path,
            _: Option<&password::Password>,
        ) -> Result<TestResult, ArchiveError> {
            Err(ArchiveError::UnsupportedOperation("mock".into()))
        }

        fn test_with_options(
            &self,
            _: &Path,
            _: Option<&password::Password>,
            _: &TestOptions,
        ) -> Result<TestResult, ArchiveError> {
            Err(ArchiveError::UnsupportedOperation("mock".into()))
        }

        fn compress(
            &self,
            _: &[PathBuf],
            _: &Path,
            _: &CompressOptions,
        ) -> Result<(), ArchiveError> {
            Err(ArchiveError::UnsupportedOperation("mock".into()))
        }

        fn update(
            &self,
            _: &Path,
            _: &[EngineOp],
            _: Option<&password::Password>,
            _: NameEncoding,
        ) -> Result<(), ArchiveError> {
            Err(ArchiveError::UnsupportedOperation("mock".into()))
        }

        fn is_encrypted(&self, _: &Path) -> Result<bool, ArchiveError> {
            Ok(false)
        }

        fn is_header_encrypted(&self, _: &Path) -> Result<bool, ArchiveError> {
            Ok(false)
        }
    }

    #[gpui::test]
    async fn selecting_a_choice_refreshes_the_preview(cx: &mut TestAppContext) {
        cx.update(|cx| {
            gpui_kit::init(cx);
            ely_core::init_for_tests(cx);
            ely_core::theme::Theme::set_mode(ely_core::theme::Mode::Light, cx);
        });
        let engine: Arc<dyn ArchiveEngine> = Arc::new(PreviewEngine);
        let document = cx.update(|cx| {
            ArchiveDocument::open_with_encoding(
                PathBuf::from("C:/encoding-preview.zip"),
                engine.clone(),
                NameEncoding::Auto,
                cx,
            )
        });
        for _ in 0..100 {
            cx.run_until_parked();
            if cx.update(|cx| document.read(cx).explorer().is_some()) {
                break;
            }
            cx.executor()
                .advance_clock(std::time::Duration::from_millis(10));
        }

        let preview = Some((
            engine.clone(),
            PathBuf::from("C:/encoding-preview.zip"),
            None,
        ));
        let (dialog, window_cx) = cx.add_window_view(|window, cx| {
            EncodingDialog::new(document.downgrade(), None, preview.clone(), window, cx)
        });
        window_cx
            .executor()
            .advance_clock(std::time::Duration::from_millis(200));
        window_cx.run_until_parked();
        let initial = window_cx.update(|_, cx| dialog.read(cx).preview.clone());
        assert!(!initial.is_empty(), "initial preview should load");

        let target = window_cx.update(|_, cx| {
            dialog
                .read(cx)
                .choices
                .iter()
                .position(|choice| {
                    matches!(choice, DialogChoice::CodePage(CodePage(65001)))
                })
                .expect("the catalog contains UTF-8")
        });
        window_cx.update(|_, cx| {
            dialog.update(cx, |dialog, cx| dialog.select(target, cx));
        });
        window_cx
            .executor()
            .advance_clock(std::time::Duration::from_millis(200));
        window_cx.run_until_parked();
        let updated = window_cx.update(|_, cx| dialog.read(cx).preview.clone());
        assert_ne!(initial, updated, "preview must follow the selected code page");
        assert!(
            updated.iter().any(|name| name.contains("65001")),
            "updated: {updated:?}"
        );
    }
}
