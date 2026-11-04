//! The filename-encoding selector (ADR-0005): full Windows code-page
//! catalog, live preview through 7-Zip, and an explicit "apply" that
//! persists the choice and reopens the document.

use crate::{ArchiveDocument, decoding_label};
use bit7z_rs::{CodePage, DecodingSource, NameDecoding, NameEncoding};
use ely_core::buttons::Button;
use ely_core::forms::TextInput;
use ely_core::shell::open_hosted;
use ely_core::typography::Caption;
use gpui::{
    AnyElement, App, AppContext as _, Context, Entity, FocusHandle, Focusable, InteractiveElement,
    IntoElement, ParentElement, Render, SharedString, StatefulInteractiveElement, Styled,
    Subscription, Task, WeakEntity,
    Window, div, px, size,
};
use gpui_kit::component::{h_flex, v_flex};
use gpui_util::ResultExt;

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
    if let Some(current) = current {
        weighted.retain(|(_, code_page)| *code_page != current);
        weighted.insert(0, (u16::MAX, current));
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

/// Opens the selector over the document's current decoding.
pub(crate) fn open(document: WeakEntity<ArchiveDocument>, window: &mut Window, cx: &mut App) {
    let decoding = document
        .upgrade()
        .and_then(|document| document.read(cx).name_decoding().cloned());
    let view = cx.new(|cx| EncodingDialog::new(document, decoding, window, cx));
    open_hosted("文件名编码", size(px(560.0), px(620.0)), view, cx).log_err();
}

pub struct EncodingDialog {
    document: WeakEntity<ArchiveDocument>,
    choices: Vec<DialogChoice>,
    selected: usize,
    filter: Entity<TextInput>,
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
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let (choices, selected) = build_choices(decoding.as_ref());
        let filter = cx.new(|cx| TextInput::new(window, cx).placeholder("搜索编码（名称或 CP 号）"));
        let _filter_subscription = cx.observe(&filter, |_, _, cx| cx.notify());
        let mut dialog = Self {
            document,
            choices,
            selected,
            filter,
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

        let Some(document) = self.document.upgrade() else {
            return;
        };
        let Some((engine, path, password)) = document.read(cx).preview_context() else {
            return;
        };
        let encoding = self.choices[self.selected].encoding();
        self._preview_task = Some(cx.spawn(async move |this, cx| {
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
            document.update(cx, |document, cx| {
                document.set_name_encoding(encoding, cx);
            });
        }
        window.remove_window();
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
            .document
            .upgrade()
            .and_then(|document| document.read(cx).name_decoding().cloned())
            .map(|decoding| decoding_label(&decoding))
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

        v_flex()
            .track_focus(&self.focus)
            .size_full()
            .p_5()
            .gap_3()
            .child(Caption::new(current))
            .child(Caption::new(
                "选择编码后会重新加载归档；未保存的修改会阻止切换。",
            ))
            .child(self.filter.clone())
            .child(
                v_flex()
                    .id("encoding-list")
                    .gap_1()
                    .max_h(px(300.0))
                    .overflow_y_scroll()
                    .children(rows),
            )
            .child(Caption::new("预览"))
            .child(v_flex().gap_1().children(preview))
            .child(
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
