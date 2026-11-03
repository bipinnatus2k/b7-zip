//! The preview strip (hosted inside the document tab): the activated or
//! selected file's image or text, extracted to memory through the engine
//! port (the one-shot-query lane of the standing criteria). Caps follow the
//! manager spec: pictures up to 5 MB, text up to 500 KB; a finished preview
//! is kept in an LRU of ten so a selection dance doesn't re-extract.

use crate::ArchiveDocument;
use ely_core::feedback::EmptyState;
use ely_core::motion::ProgressBar;
use ely_core::primitives::IconName;
use ely_core::typography::Caption;
use gpui::{
    AnyElement, InteractiveElement, IntoElement, ParentElement, SharedString,
    StatefulInteractiveElement, Styled, StyledImage, WeakEntity, div, img, px,
};
use gpui_kit::component::v_flex;
use std::sync::{
    Arc,
    atomic::{AtomicU64, Ordering as AtomicOrdering},
};

/// How many finished previews stay cached.
const CACHE_LIMIT: usize = 10;
/// Images may be this big; anything larger is not previewed at all.
const IMAGE_LIMIT: usize = 5 * 1024 * 1024;
/// Text previews top out here; bigger payloads stop at the image sniff.
const TEXT_LIMIT: usize = 500 * 1024;

/// The preview strip shows the file path plus this body.
#[derive(Clone, Debug)]
pub(crate) struct Preview {
    pub path: String,
    pub step: PreviewStep,
}

#[derive(Clone, Debug)]
pub(crate) enum PreviewStep {
    /// The buffer is in flight; the strip shows a spinner.
    Loading,
    Body(PreviewBody),
    /// A reader-facing line instead of a body (too big, binary, unreadable).
    Message(String),
}

#[derive(Clone, Debug)]
pub(crate) enum PreviewBody {
    Image {
        format: gpui::ImageFormat,
        bytes: Arc<Vec<u8>>,
        id: u64,
    },
    Text {
        text: SharedString,
    },
}

static NEXT_IMAGE_ID: AtomicU64 = AtomicU64::new(1);

fn next_image_id() -> u64 {
    NEXT_IMAGE_ID.fetch_add(1, AtomicOrdering::Relaxed)
}

/// Turns a finished extraction (or its error) into the preview body. Pure —
/// the input is the buffer thread's whole output.
pub(crate) fn classify(buffer: Result<Vec<u8>, String>) -> PreviewStep {
    let Ok(bytes) = buffer else {
        return PreviewStep::Message(format!(
            "无法读取内容：{}",
            buffer.err().unwrap_or_default()
        ));
    };
    if bytes.len() > IMAGE_LIMIT {
        return PreviewStep::Message(format!(
            "文件超过 {} MB，不进行预览。",
            IMAGE_LIMIT / 1024 / 1024
        ));
    }
    match image::guess_format(&bytes) {
        Ok(image::ImageFormat::Png) => image_body(image::ImageFormat::Png, bytes),
        Ok(image::ImageFormat::Jpeg) => image_body(image::ImageFormat::Jpeg, bytes),
        Ok(image::ImageFormat::WebP) => image_body(image::ImageFormat::WebP, bytes),
        Ok(image::ImageFormat::Gif) => image_body(image::ImageFormat::Gif, bytes),
        Ok(_) => PreviewStep::Message("图片格式暂不支持预览。".into()),
        Err(_) => {
            // Not an image the renderer knows; try text while it fits its cap.
            if bytes.len() > TEXT_LIMIT {
                return PreviewStep::Message("不是可预览的图片，且文本超过 500 KB。".into());
            }
            match String::from_utf8(bytes) {
                Ok(text) => PreviewStep::Body(PreviewBody::Text { text: text.into() }),
                Err(_) => PreviewStep::Message("二进制内容，暂不支持预览。".into()),
            }
        }
    }
}

fn image_body(format: image::ImageFormat, bytes: Vec<u8>) -> PreviewStep {
    let format = match format {
        image::ImageFormat::Jpeg => gpui::ImageFormat::Jpeg,
        image::ImageFormat::WebP => gpui::ImageFormat::Webp,
        image::ImageFormat::Gif => gpui::ImageFormat::Gif,
        _ => gpui::ImageFormat::Png,
    };
    PreviewStep::Body(PreviewBody::Image {
        format,
        bytes: Arc::new(bytes),
        id: next_image_id(),
    })
}

/// The LRU of finished previews. Newest first; `put` re-ranks a hit.
#[derive(Default)]
pub(crate) struct PreviewCache {
    entries: Vec<Preview>,
}

impl PreviewCache {
    pub(crate) fn hit(&mut self, path: &str) -> Option<Preview> {
        let index = self.entries.iter().position(|p| p.path == path)?;
        let hit = self.entries.remove(index);
        // Re-rank. A hit is an accessed entry: it moves to the front.
        self.entries.insert(0, hit.clone());
        Some(hit)
    }

    pub(crate) fn put(&mut self, preview: Preview) {
        self.entries.retain(|entry| entry.path != preview.path);
        self.entries.insert(0, preview);
        self.entries.truncate(CACHE_LIMIT);
    }

    #[cfg(test)]
    pub(crate) fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    #[cfg(test)]
    pub(crate) fn len(&self) -> usize {
        self.entries.len()
    }
}

/// The strip for the active preview. The close button hands the strip off
/// onto the document; the body renders from the preview's own state.
pub(crate) fn strip(cur: &Preview, this: WeakEntity<ArchiveDocument>) -> AnyElement {
    let body = match &cur.step {
        PreviewStep::Loading => Some(
            v_flex()
                .size_full()
                .items_center()
                .justify_center()
                .gap_2()
                .child(Caption::new("正在加载预览…"))
                .child(
                    div()
                        .w_48()
                        .child(ProgressBar::indeterminate("preview-bar")),
                )
                .into_any_element(),
        ),
        PreviewStep::Message(message) => Some(
            v_flex()
                .size_full()
                .items_center()
                .justify_center()
                .child(
                    EmptyState::new("preview-message", IconName::FileImage, "无法预览")
                        .body(message.clone()),
                )
                .into_any_element(),
        ),
        PreviewStep::Body(body) => Some(match body {
            PreviewBody::Image { format, bytes, id } => {
                let image = Arc::new(gpui::Image {
                    format: *format,
                    bytes: bytes.as_ref().clone(),
                    id: *id,
                });
                div()
                    .size_full()
                    .overflow_hidden()
                    .child(img(image).size_full().object_fit(gpui::ObjectFit::Contain))
                    .into_any_element()
            }
            PreviewBody::Text { text } => {
                let text = text.clone();
                div()
                    .id("preview-body")
                    .overflow_y_scroll()
                    .text_sm()
                    .child(text)
                    .into_any_element()
            }
        }),
    };
    // Every PreviewStep builds a body; `.into_any_element` on the Option
    // stands in for an unreachable None.
    let body = body.expect("resource: PreviewStep produces a body");
    let this = this.clone();
    let close = ely_core::buttons::IconButton::new("preview-close", IconName::X)
        .tooltip("关闭预览")
        .on_click(move |_, _, cx| {
            this.update(cx, |document, cx| {
                document.preview = None;
                cx.notify();
            })
            .ok();
        });
    v_flex()
        .h(px(220.))
        .max_h(px(220.))
        .border_t_1()
        .p_3()
        .gap_2()
        .child(
            gpui_kit::component::h_flex()
                .justify_between()
                .items_center()
                .child(Caption::new(cur.path.clone()))
                .child(close),
        )
        .child(body)
        .into_any_element()
}
