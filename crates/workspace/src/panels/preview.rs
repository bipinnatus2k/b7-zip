//! The bottom dock's file preview panel: shows the single selected entry of
//! the active archive — images up to 5 MB, plain-text documents up to 500 KB.
//! Everything is read-only and in-memory: the bytes come from the engine's
//! extract-to-buffer path, never from disk. Loads run on the background
//! executor (the engine mutex serializes them against other jobs) and the
//! panel shows a loading state meanwhile; a finished LRU of ten entries
//! survives quick selection walks.

use std::collections::{HashMap, VecDeque};
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use gpui::{
    div, AnyElement, App, AppContext, Context, Entity, EventEmitter, FocusHandle, Focusable,
    ImageSource, InteractiveElement, IntoElement, ObjectFit, ParentElement, Render, SharedString,
    StatefulInteractiveElement as _, Styled, StyledImage as _, Task, Window,
};
use gpui_kit::base::dock::PanelEvent;
use gpui_kit::component::dock::{BasePanel, Panel};
use gpui_kit::component::spinner::Spinner;
use gpui_kit::component::{ActiveTheme, IconName, Sizable};
use crate::components::panel_title;
use crate::globals;

/// Poll cadence for mirroring the active archive's selection.
const POLL_INTERVAL: Duration = Duration::from_millis(300);

/// Images above this size are not previewed.
const MAX_IMAGE_BYTES: u64 = 5 * 1024 * 1024;
/// Text documents above this size are not previewed.
const MAX_TEXT_BYTES: u64 = 500 * 1024;
/// LRU capacity: how many finished previews stay cached.
const LRU_CAPACITY: usize = 10;

/// What a finished preview displays.
#[derive(Clone)]
enum PreviewContent {
    Image(Arc<gpui::RenderImage>),
    Text(SharedString),
}

/// Identifies the previewed entry: archive path plus entry index.
type PreviewKey = (String, u32);

/// The panel's display state for the current selection.
enum PreviewState {
    /// No single file selected (or no archive open).
    Idle,
    /// A load is in flight for the current key.
    Loading,
    Ready(PreviewContent),
    /// The entry cannot be previewed; the string says why.
    Unsupported(SharedString),
}

pub(crate) struct PreviewPanel {
    focus_handle: FocusHandle,
    /// Finished previews, LRU-ordered (front = oldest).
    cache: HashMap<PreviewKey, PreviewContent>,
    lru_order: VecDeque<PreviewKey>,
    /// The key a load is currently running for, if any.
    loading_key: Option<PreviewKey>,
    /// Bumps on every new request; finished loads only apply when their
    /// generation still matches (a selection change supersedes them).
    load_gen: u64,
    state: PreviewState,
    _poll: Option<Task<()>>,
}

impl PreviewPanel {
    pub(crate) fn new(cx: &mut App) -> Entity<Self> {
        cx.new(|cx| {
            let mut this = Self {
                focus_handle: cx.focus_handle(),
                cache: HashMap::new(),
                lru_order: VecDeque::new(),
                loading_key: None,
                load_gen: 0,
                state: PreviewState::Idle,
                _poll: None,
            };
            this.start_poll(cx);
            this
        })
    }

    fn start_poll(&mut self, cx: &mut Context<Self>) {
        self._poll = Some(cx.spawn(async move |this, cx| loop {
            cx.background_executor().timer(POLL_INTERVAL).await;
            if this.update(cx, |this, cx| this.refresh(cx)).is_err() {
                break;
            }
        }));
    }

    /// Re-aligns the panel with the active archive's single selection,
    /// starting a background load when the selection is new.
    fn refresh(&mut self, cx: &mut Context<Self>) {
        let Some(workspace) = globals::active_archive(cx).and_then(|weak| weak.upgrade()) else {
            self.reset(PreviewState::Idle, cx);
            return;
        };
        let workspace = workspace.read(cx);
        let Some(row) = workspace.preview_target(cx) else {
            self.reset(PreviewState::Idle, cx);
            return;
        };
        let Some(index) = row.index else {
            self.reset(PreviewState::Idle, cx);
            return;
        };
        let Some(session) = workspace.session().cloned() else {
            self.reset(PreviewState::Idle, cx);
            return;
        };
        // Snapshot the request parameters under `try_lock`: a running commit
        // holds the session mutex for its whole duration, and blocking on it
        // here would freeze the UI thread — skip and retry on the next poll
        // tick instead.
        let Some((archive_path, password)) = session.try_lock().ok().map(|session| {
            (
                session.archive_path().to_path_buf(),
                session.password().cloned(),
            )
        }) else {
            return;
        };
        let key: PreviewKey = (archive_path.to_string_lossy().into_owned(), index);

        if let Some(content) = self.cache.get(&key) {
            let content = content.clone();
            self.reset(PreviewState::Ready(content), cx);
            return;
        }
        if self.loading_key.as_ref() == Some(&key) {
            return; // already loading this entry
        }

        let Some(engine) = globals::engine(cx) else {
            self.reset(PreviewState::Unsupported("Engine unavailable".into()), cx);
            return;
        };

        self.load_gen += 1;
        let generation = self.load_gen;
        self.loading_key = Some(key.clone());
        self.state = PreviewState::Loading;
        cx.notify();

        let name = row.name.clone();
        // Extraction *and* classification run on the background executor:
        // decoding a multi-megabyte image on the main thread would stall the
        // very frame that shows the loading spinner.
        let load = cx.background_spawn(async move {
            match engine.extract_to_buffer(&archive_path, index, password.as_ref()) {
                Ok(bytes) => classify(&name, &bytes).map(|content| (bytes, content)),
                Err(err) => Err(format!("Extract failed: {err}")),
            }
        });
        cx.spawn(async move |this, cx| {
            let result = load.await;
            this.update(cx, |this, cx| {
                // The selection moved on while we were loading: drop the
                // result instead of clobbering the newer state.
                if this.load_gen != generation {
                    return;
                }
                this.loading_key = None;
                match result {
                    Ok((_bytes, content)) => {
                        this.cache_insert(key, content.clone());
                        this.state = PreviewState::Ready(content);
                    }
                    Err(reason) => this.state = PreviewState::Unsupported(reason.into()),
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    /// Replaces the display state, notifying only on a change.
    fn reset(&mut self, state: PreviewState, cx: &mut Context<Self>) {
        if self.loading_key.is_some() {
            // A superseded load finishing later must not clobber this state;
            // bumping the generation cancels it.
            self.load_gen += 1;
            self.loading_key = None;
        }
        let matches = match (&self.state, &state) {
            (PreviewState::Idle, PreviewState::Idle) => true,
            (PreviewState::Loading, PreviewState::Loading) => true,
            (PreviewState::Unsupported(a), PreviewState::Unsupported(b)) => a == b,
            (PreviewState::Ready(a), PreviewState::Ready(b)) => match (a, b) {
                (PreviewContent::Text(x), PreviewContent::Text(y)) => x == y,
                (PreviewContent::Image(x), PreviewContent::Image(y)) => Arc::ptr_eq(x, y),
                _ => false,
            },
            _ => false,
        };
        if !matches {
            self.state = state;
            cx.notify();
        }
    }

    /// Inserts a finished preview, evicting the oldest entry beyond the
    /// LRU capacity.
    fn cache_insert(&mut self, key: PreviewKey, content: PreviewContent) {
        if self.cache.len() >= LRU_CAPACITY && !self.cache.contains_key(&key) {
            if let Some(oldest) = self.lru_order.pop_front() {
                self.cache.remove(&oldest);
            }
        }
        self.lru_order.retain(|existing| existing != &key);
        self.lru_order.push_back(key.clone());
        self.cache.insert(key, content);
    }
}

/// Decides how to preview extracted bytes by extension and size.
fn classify(name: &str, bytes: &[u8]) -> Result<PreviewContent, String> {
    let ext = Path::new(name)
        .extension()
        .map(|ext| ext.to_string_lossy().to_lowercase())
        .unwrap_or_default();
    const IMAGE_EXTS: [&str; 7] = ["png", "jpg", "jpeg", "gif", "bmp", "webp", "ico"];
    if IMAGE_EXTS.contains(&ext.as_str()) {
        if bytes.len() as u64 > MAX_IMAGE_BYTES {
            return Err(format!(
                "Image too large to preview ({} > 5 MB)",
                explorer::model::format_size(bytes.len() as u64)
            ));
        }
        let decoded = image::load_from_memory(bytes)
            .map_err(|err| format!("Image could not be decoded: {err}"))?;
        let frame = image::Frame::new(decoded.to_rgba8());
        return Ok(PreviewContent::Image(Arc::new(gpui::RenderImage::new(
            vec![frame],
        ))));
    }
    if bytes.len() as u64 > MAX_TEXT_BYTES {
        return Err(format!(
            "Text too large to preview ({} > 500 KB)",
            explorer::model::format_size(bytes.len() as u64)
        ));
    }
    match String::from_utf8(bytes.to_vec()) {
        Ok(text) => Ok(PreviewContent::Text(text.into())),
        Err(_) => Err("No preview for binary files".into()),
    }
}

impl BasePanel for PreviewPanel {
    fn panel_name(&self) -> &'static str {
        // The bottom dock's panel identity from before it became the preview
        // bar; layout files key on it, so it must not change.
        "OutputPanel"
    }
}

impl Panel for PreviewPanel {
    fn title(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        panel_title(IconName::Eye, SharedString::from("Preview"))
    }
}

impl EventEmitter<PanelEvent> for PreviewPanel {}

impl Focusable for PreviewPanel {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl Render for PreviewPanel {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        match &self.state {
            PreviewState::Idle => {
                empty_state("Select a file to preview").into_any_element()
            }
            PreviewState::Loading => div()
                .id("preview-loading")
                .size_full()
                .flex()
                .items_center()
                .justify_center()
                .gap_2()
                .text_xs()
                .text_color(cx.theme().muted_foreground)
                .child(Spinner::new().xsmall())
                .child("Loading preview…")
                .into_any_element(),
            PreviewState::Unsupported(reason) => empty_state(&reason).into_any_element(),
            PreviewState::Ready(content) => match content {
                PreviewContent::Image(image) => div()
                    .id("preview-image")
                    .size_full()
                    .p_2()
                    .overflow_hidden()
                    .child(
                        gpui::img(ImageSource::Render(image.clone()))
                            .object_fit(ObjectFit::Contain)
                            .max_w_full()
                            .max_h_full(),
                    )
                    .into_any_element(),
                PreviewContent::Text(text) => div()
                    .id("preview-text")
                    .size_full()
                    .overflow_y_scroll()
                    .p_2()
                    .text_xs()
                    .child(text.clone())
                    .into_any_element(),
            },
        }
    }
}


/// The panel's shared empty/unavailable state, from the `ui` design system.
fn empty_state(text: &str) -> AnyElement {
    ui::components::EmptyState::new(text).into_any_element()
}
