//! The right dock's preview panel for the active archive document: the
//! selected file's image or text, exactly the ADR-0004 DL4 content that
//! used to hang under the document tab, moved into its own dock surface —
//! the same dock-panel contract the files tree sidebar on the left follows.
//!
//! Division of labor (the standing criteria): the panel is presentation and
//! gating only. It follows the active tab (active-item downcast), watches the
//! document's own events for preview updates, and while the dock has it on
//! duty — `Panel::set_active` is the dock's official visibility handed to
//! the visible panel — it asks the document's public preview pipeline
//! (`show_preview`) to load. Extraction, the password red line, the
//! newest-generation race, and the finished LRU stay where the engine port
//! lives; the panel renders what the document classifies, and its ✕ clears
//! the document's body through a public intent method.
//!
//! IMPORTANT: This panel never subscribes to or reads the explorer entity
//! directly. All exploration data flows through the document's public API
//! (`selection_rows`, `show_preview`).

use archive_document::{ArchiveDocument, DocumentEvent, Preview, PreviewBody, PreviewStep};
use ely_core::buttons::IconButton;
use ely_core::feedback::EmptyState;
use ely_core::motion::ProgressBar;
use ely_core::primitives::IconName;
use ely_core::typography::Caption;
use gpui::{
    Action, AnyElement, App, Context, Entity, EventEmitter, FocusHandle, Focusable,
    IntoElement, ParentElement as _, Pixels, Render, SharedString, Styled, StyledImage,
    Subscription, WeakEntity, Window, div, img, px,
};
use std::sync::Arc;
use gpui_kit::component::{h_flex, v_flex};
use workspace_core::panel::{DockPosition, Panel, PanelEvent};
use workspace_core::workspace::{Event as WorkspaceEvent, Workspace};

pub struct PreviewPanel {
    focus_handle: FocusHandle,
    position: DockPosition,
    zoomed: bool,
    workspace: WeakEntity<Workspace>,
    /// The active pane's archive document — the preview's source.
    tracked: Option<Entity<ArchiveDocument>>,
    tracked_document: Option<gpui::EntityId>,
    /// Whether the dock has this panel on stage. While false the pipeline is
    /// not asked for new loads — a closed dock must not keep extracting buffers.
    active: bool,
    /// The rendered image for the current body, keyed by the body's image id
    /// (the frame cache G1 allows; every input is in the key). Building the
    /// `Arc<Image>` clones the whole byte buffer, so it must happen once per
    /// body, not once per frame (J9).
    cached_image: Option<(u64, Arc<gpui::Image>)>,
    _workspace_subscription: Subscription,
    _document_subscription: Option<Subscription>,
}

impl PreviewPanel {
    pub fn new(workspace: Entity<Workspace>, cx: &mut Context<Self>) -> Self {
        let document = workspace
            .read(cx)
            .active_pane()
            .read(cx)
            .active_item()
            .and_then(|item| item.to_any().downcast::<ArchiveDocument>().ok());
        let tracked_document_id = document.as_ref().map(|d| d.entity_id());
        let sub = document.as_ref().map(|doc| {
            cx.subscribe(doc, Self::on_document_event)
        });
        Self {
            focus_handle: cx.focus_handle(),
            position: DockPosition::Right,
            zoomed: false,
            workspace: workspace.downgrade(),
            tracked: document.clone(),
            tracked_document: tracked_document_id,
            active: false,
            cached_image: None,
            _workspace_subscription: cx.subscribe(&workspace, Self::on_workspace_event),
            _document_subscription: sub,
        }
    }

    fn on_workspace_event(
        &mut self,
        _workspace: Entity<Workspace>,
        event: &WorkspaceEvent,
        cx: &mut Context<Self>,
    ) {
        if matches!(
            event,
            WorkspaceEvent::ActivePaneChanged | WorkspaceEvent::ActiveItemChanged
        ) {
            self.track_active(cx);
            if self.active && let Some(document) = self.tracked.clone() {
                self.request_preview(document, cx);
            }
        }
        cx.notify();
    }

    /// The document's pipeline fired: re-render for the latest body, and ask
    /// for the new target when the selection changed while the dock is up.
    fn on_document_event(
        &mut self,
        document: Entity<ArchiveDocument>,
        event: &DocumentEvent,
        cx: &mut Context<Self>,
    ) {
        if matches!(event, DocumentEvent::SelectionChanged) && self.active {
            self.request_preview(document, cx);
        }
        cx.notify();
    }

    /// Asks the document's public pipeline for the standing selection's first
    /// file row. `show_preview` is idempotent per path.
    fn request_preview(&mut self, document: Entity<ArchiveDocument>, cx: &mut Context<Self>) {
        let Some(row) = document
            .read(cx)
            .selection_rows(cx)
            .into_iter()
            .find(|row| !row.is_directory)
        else {
            return;
        };
        document.update(cx, |document, cx| document.show_preview(row, cx));
    }

    /// Re-resolves the tracked document when the active tab changes.
    fn track_active(&mut self, cx: &mut Context<Self>) {
        let document = self.workspace.upgrade().and_then(|workspace| {
            workspace
                .read(cx)
                .active_pane()
                .read(cx)
                .active_item()
                .and_then(|item| item.to_any().downcast::<ArchiveDocument>().ok())
        });
        let document_id = document.as_ref().map(|document| document.entity_id());
        if self.tracked_document != document_id {
            // Unsubscribe from old document.
            self._document_subscription = None;
            self.tracked = document.clone();
            self.tracked_document = document_id;
            // Subscribe to new document.
            let sub = document.as_ref().map(|doc| {
                cx.subscribe(doc, Self::on_document_event)
            });
            self._document_subscription = sub;
            cx.notify();
        }
    }
}

/// The nothing-to-preview body: no document, one still opening or failed,
/// or a document whose pipeline has nothing ready.
fn placeholder(id: &'static str, title: &'static str, body: &'static str) -> AnyElement {
    div()
        .size_full()
        .flex()
        .flex_col()
        .items_center()
        .justify_center()
        .child(EmptyState::new(id, IconName::FileImage, title).body(body))
        .into_any_element()
}

/// Renders the pipeline's classified body — stretched to fill the dock.
fn preview_body(preview: &Preview, image_cache: &mut Option<(u64, Arc<gpui::Image>)>) -> AnyElement {
    match preview.step() {
        PreviewStep::Loading => v_flex()
            .flex_1()
            .min_h_0()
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
        PreviewStep::Message(message) => v_flex()
            .flex_1()
            .min_h_0()
            .items_center()
            .justify_center()
            .child(
                EmptyState::new("preview-message", IconName::FileImage, "无法预览")
                    .body(message.clone()),
            )
            .into_any_element(),
        PreviewStep::Body(body) => match body {
            PreviewBody::Image { format, bytes, id } => {
                // J9: the whole byte buffer is cloned when the `Arc<Image>`
                // is built, so the build is cached by the body's image id —
                // the frame cache G1 allows (all inputs in the key); a
                // cache miss still clones exactly once.
                let image = match image_cache {
                    Some((cached_id, image)) if *cached_id == *id => image.clone(),
                    _ => {
                        let built = Arc::new(gpui::Image {
                            format: *format,
                            bytes: bytes.as_ref().clone(),
                            id: *id,
                        });
                        *image_cache = Some((*id, built.clone()));
                        built
                    }
                };
                div()
                    .flex_1()
                    .min_h_0()
                    .overflow_hidden()
                    .child(img(image).size_full().object_fit(gpui::ObjectFit::Contain))
                    .into_any_element()
            }
            PreviewBody::Text { text } => {
                let text = text.clone();
                v_flex()
                    .flex_1()
                    .min_h_0()
                    .text_sm()
                    .child(text)
                    .into_any_element()
            }
        },
    }
}

impl Focusable for PreviewPanel {
    fn focus_handle(&self, _cx: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}
impl EventEmitter<PanelEvent> for PreviewPanel {}

impl Render for PreviewPanel {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let Some(document) = self.tracked.clone() else {
            return placeholder(
                "preview-panel-empty",
                "预览",
                "打开压缩包后，这里显示选中文件的图片或文本。",
            );
        };
        let close = {
            let workspace = self.workspace.clone();
            IconButton::new("preview-close", IconName::X)
                .tooltip("关闭预览面板")
                .on_click(move |_, window, cx| {
                    let Some(workspace) = workspace.upgrade() else {
                        return;
                    };
                    // The panel is on duty in the right dock, so toggling the
                    // dock closes it. The document keeps its preview body;
                    // reopening the dock re-shows it without re-extracting.
                    workspace.update(cx, |workspace, cx| {
                        workspace.toggle_dock(DockPosition::Right, window, cx);
                    });
                })
        };
        if let Some(preview) = document.read(cx).preview().cloned() {
            return v_flex()
                .size_full()
                .gap_2()
                .p_3()
                .child(
                    h_flex()
                        .justify_between()
                        .items_center()
                        .child(Caption::new(preview.path().to_string()))
                        .child(close),
                )
                .child(preview_body(&preview, &mut self.cached_image))
                .into_any_element();
        }
        // Pick up the standing selection when the dock has no body yet; the
        // selection-change event drives subsequent updates, so render stays
        // read-only here.
        placeholder(
            "preview-unselected",
            "预览",
            "选中文件表里的一个文件即可预览。",
        )
    }
}

impl Panel for PreviewPanel {
    fn persistent_name() -> &'static str {
        "preview"
    }
    fn panel_key() -> &'static str {
        "preview"
    }
    fn position(&self, _window: &Window, _cx: &App) -> DockPosition {
        self.position
    }
    fn position_is_valid(&self, _position: DockPosition) -> bool {
        true
    }
    fn set_position(
        &mut self,
        position: DockPosition,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) {
        self.position = position;
    }
    fn default_size(&self, _window: &Window, _cx: &App) -> Pixels {
        px(320.)
    }
    fn icon(&self, _window: &Window, _cx: &App) -> Option<AnyElement> {
        None
    }
    fn icon_tooltip(&self, _window: &Window, _cx: &App) -> Option<&'static str> {
        Some("预览")
    }
    fn toggle_action(&self) -> Box<dyn Action> {
        Box::new(workspace_core::dock::ToggleRightDock)
    }
    fn is_zoomed(&self, _window: &Window, _cx: &App) -> bool {
        self.zoomed
    }
    fn set_zoomed(&mut self, zoomed: bool, _window: &mut Window, _cx: &mut Context<Self>) {
        self.zoomed = zoomed;
    }
    /// The dock hands this panel its visibility. Going dark stops future
    /// requests; coming on duty picks up the standing selection once.
    fn set_active(&mut self, active: bool, _window: &mut Window, cx: &mut Context<Self>) {
        self.active = active;
        if active {
            // `set_active` runs inside the dock/workspace update, so reading
            // the workspace here would re-enter its lease. Defer the resolve
            // until the update flushes, then pick up the standing selection.
            let this = cx.weak_entity();
            cx.defer(move |cx| {
                this.update(cx, |panel, cx| {
                    if !panel.active {
                        return; // closed again before the deferred resolve ran
                    }
                    panel.track_active(cx);
                    if let Some(document) = panel.tracked.clone() {
                        panel.request_preview(document, cx);
                    }
                })
                .ok();
            });
        }
        cx.notify();
    }
    fn activation_priority(&self) -> u32 {
        2
    }
}
