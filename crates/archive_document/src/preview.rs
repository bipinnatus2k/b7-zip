//! The preview pipeline (ADR-0004 DL4): the activated or selected file's
//! image or text, extracted to memory through the engine port (the
//! one-shot-query lane of the standing criteria). Caps follow the manager
//! spec: pictures up to 5 MB, text up to 500 KB; a finished preview is kept
//! in an LRU of ten so a selection dance doesn't re-extract.
//!
//! The pipeline lives here because it is the document's engine session at
//! work; its display left the document for a workspace dock panel — the
//! panel renders what this module classifies.

use gpui::SharedString;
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

/// The preview shows the file path plus this state. Seam type (D10): the
/// fields are private; readers expose what the panel and tests need.
#[derive(Clone, Debug)]
pub struct Preview {
    path: String,
    step: PreviewStep,
}

impl Preview {
    pub fn new(path: impl Into<String>, step: PreviewStep) -> Self {
        Self {
            path: path.into(),
            step,
        }
    }

    /// The previewed file path.
    pub fn path(&self) -> &str {
        &self.path
    }

    /// The preview state (loading / body / reader-facing message).
    pub fn step(&self) -> &PreviewStep {
        &self.step
    }
}

/// What a preview says of itself. Public because the preview panel reads it.
#[derive(Clone, Debug)]
pub enum PreviewStep {
    /// The buffer is in flight; the panel shows a spinner.
    Loading,
    Body(PreviewBody),
    /// A reader-facing line instead of a body (too big, binary, unreadable).
    Message(String),
}

/// The preview's own payload.
#[derive(Clone, Debug)]
pub enum PreviewBody {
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
pub fn classify(buffer: Result<Vec<u8>, String>) -> PreviewStep {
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
