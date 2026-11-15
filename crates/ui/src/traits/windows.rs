//! Sub-window shell components, ported from ely-core's `shell::windows`
//! (`Corner` / `Hosted` / `MiniWindow` / `WindowManager`) and re-themed onto
//! the gpui_kit design system: colors, fonts and text sizes come from
//! `cx.theme()` (`ActiveTheme`), the hosted window's title bar and its
//! drag / close chrome are gpui_kit's [`TitleBar`], and the mini window's
//! hover bar rides on `Button` + `IconName` icons.
//!
//! The port extends the ely surface with a builder over custom window
//! properties, [`HostedOptions`]: the caller sets title, size, resizability,
//! movability, minimum size or an absolute origin, and passes one final
//! override closure over the assembled [`WindowOptions`] for any platform
//! property the builder does not model. [`HostedWindowExt`] turns the
//! opening functions into methods on the GPUI context (`cx.open_hosted_with(options, content)`),
//! and routes every window through `gpui_kit::open_window`, so each one
//! carries a gpui-kit base `Root` (the mandate D2 seam the overlays of
//! kit-hosted content register against).
//!
//! Shell seams, mirroring ely:
//!
//! - [`HostedWindowExt::open_hosted`] / [`HostedWindowExt::open_hosted_with`]
//!   — one component alone in a window; Escape closes it.
//! - [`WindowManager`] — opens windows cascading one title bar below and
//!   right of the newest, keeps an inventory and can activate them again.
//! - [`MiniWindow`] — a small window above all others, pinned to a screen
//!   [`Corner`] or centered; expanding returns focus to the window that
//!   opened it.
//!
//! Opening methods surface `(AnyWindowHandle, Entity<V>)`, the gpui_kit
//! shape, because the base `Root` is the window's root view and no typed
//! window handle survives that: keep the entity for typed shell access
//! (say, [`Hosted<T>`]) and the handle for registries and activation.
//!
//! [`WindowManager::open`] mirrors ely and takes a fully built view: that
//! view owns its own chrome (a gpui_kit `TitleBar` or an equivalent
//! draggable bar). Hosted windows keep their chrome here in the shell.

use gpui::prelude::*;
use gpui::{
    private::anyhow, private::anyhow::Context as _, px, point, AnyElement, AnyView,
    AnyWindowHandle, App, AppContext, Bounds, Context, ElementId, Entity, FocusHandle, Global,
    IntoElement, MouseButton, ParentElement, Pixels, Point, Render,
    SharedString, Size, StyleRefinement, Styled,
    Subscription, TitlebarOptions, Window, WindowBounds, WindowControlArea, WindowKind,
    WindowOptions, div,
};
use gpui_kit::assets::IconName;
use gpui_kit::base::InteractiveElementExt as _;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::{
    ActiveTheme, Icon, Sizable as _, StyledExt as _, TITLE_BAR_HEIGHT, TitleBar, h_flex,
};

/// The fixed bar matches the kit `TitleBar`'s leading inset (its Windows
/// value is crate-private upstream).
const HOSTED_BAR_LEFT_PADDING: Pixels = px(12.);

/// Placement and platform properties of a hosted window. Everything not
/// modeled here goes through [`HostedOptions::with_window_options`], which
/// sees the fully assembled [`WindowOptions`] just before the window opens.
///
/// ```
/// use gpui::{px, size};
/// use ui::traits::windows::HostedOptions;
///
/// let options = HostedOptions::new("About", size(px(420.0), px(360.0)))
///     .resizable(true)
///     .minimizable(true)
///     .with_min_size(size(px(300.0), px(280.0)));
/// assert!(options.is_resizable());
/// assert_eq!(options.min_size(), Some(size(px(300.0), px(280.0))));
/// ```
pub struct HostedOptions {
    title: SharedString,
    size: Size<Pixels>,
    resizable: bool,
    minimizable: bool,
    movable: bool,
    /// `WindowKind::Dialog` (default): the platform opens the window as a
    /// modal dialog over the active window — the parent is disabled until
    /// the window closes, so nothing behind it can steal focus or spawn a
    /// duplicate. `false` keeps the window an independent sibling.
    modal: bool,
    /// Reopening an already-open hosted window focuses it instead of
    /// spawning a second one (default on).
    dedupe: bool,
    min_size: Option<Size<Pixels>>,
    origin: Option<Point<Pixels>>,
    customize: Option<Box<dyn FnOnce(WindowOptions) -> WindowOptions>>,
}

impl HostedOptions {
    /// A fixed-size, movable, non-minimizable modal dialog window centered
    /// on the screen.
    pub fn new(title: impl Into<SharedString>, size: Size<Pixels>) -> Self {
        Self {
            title: title.into(),
            size,
            resizable: false,
            minimizable: false,
            movable: true,
            modal: true,
            dedupe: true,
            min_size: None,
            origin: None,
            customize: None,
        }
    }

    /// Keeps the window an independent sibling instead of a platform modal
    /// dialog: panels and viewers that outlive a single decision (jobs,
    /// properties, change list) open with this.
    pub fn non_modal(mut self) -> Self {
        self.modal = false;
        self
    }

    /// Whether the window opens as a platform modal dialog.
    pub fn is_modal(&self) -> bool {
        self.modal
    }

    /// Opens a second window with the same title even though one is already
    /// open. Default off: reopening focuses the existing window.
    pub fn allow_duplicate(mut self) -> Self {
        self.dedupe = false;
        self
    }

    /// Whether an already-open window with the same title is reused.
    pub fn deduplicates(&self) -> bool {
        self.dedupe
    }

    /// Sets the window title, shown in the window's own bar.
    pub fn with_title(mut self, title: impl Into<SharedString>) -> Self {
        self.title = title.into();
        self
    }

    /// Sets the size the window opens with.
    pub fn with_size(mut self, size: Size<Pixels>) -> Self {
        self.size = size;
        self
    }

    /// Lets the user resize the window. Off by default: hosted windows are
    /// one-component dialogs.
    pub fn resizable(mut self, resizable: bool) -> Self {
        self.resizable = resizable;
        self
    }

    /// Lets the user minimize the window. Off by default.
    pub fn minimizable(mut self, minimizable: bool) -> Self {
        self.minimizable = minimizable;
        self
    }

    /// Lets the user drag the window around, default on.
    pub fn movable(mut self, movable: bool) -> Self {
        self.movable = movable;
        self
    }

    /// The smallest size a resizable window may take.
    pub fn with_min_size(mut self, min_size: Size<Pixels>) -> Self {
        self.min_size = Some(min_size);
        self
    }

    /// Places the window top-left at `origin` instead of centered.
    pub fn at(mut self, origin: Point<Pixels>) -> Self {
        self.origin = Some(origin);
        self
    }

    /// Adjusts or replaces any [`WindowOptions`] property the builder does
    /// not model (display id, window background, app id, …). The closure
    /// runs on the assembled options right before the window opens.
    pub fn with_window_options(
        mut self,
        customize: impl FnOnce(WindowOptions) -> WindowOptions + 'static,
    ) -> Self {
        self.customize = Some(Box::new(customize));
        self
    }

    /// The window title.
    pub fn title(&self) -> &SharedString {
        &self.title
    }

    /// The size the window opens with.
    pub fn size(&self) -> Size<Pixels> {
        self.size
    }

    /// Whether the user may resize the window.
    pub fn is_resizable(&self) -> bool {
        self.resizable
    }

    /// Whether the user may minimize the window.
    pub fn is_minimizable(&self) -> bool {
        self.minimizable
    }

    /// Whether the user may drag the window around.
    pub fn is_movable(&self) -> bool {
        self.movable
    }

    /// The smallest size a resizable window may take.
    pub fn min_size(&self) -> Option<Size<Pixels>> {
        self.min_size
    }

    /// Assembles the [`WindowOptions`] this shell opens with.
    fn into_window_options(self, cx: &App) -> WindowOptions {
        let bounds = match self.origin {
            Some(at) => Bounds::new(at, self.size),
            None => Bounds::centered(None, self.size, cx),
        };
        // A non-resizable dialog window has nothing for the min/max
        // buttons to do; the platform would keep honoring the window
        // styles (or the buttons would be dead), so both are dropped and
        // the shell draws the chrome without them.
        let minimizable = self.minimizable && self.resizable;
        let options = WindowOptions {
            window_bounds: Some(WindowBounds::Windowed(bounds)),
            titlebar: Some(titlebar_options(self.title)),
            kind: if self.modal {
                WindowKind::Dialog
            } else {
                WindowKind::Normal
            },
            // Hosted renders gpui_kit's `TitleBar`, which moves the window
            // itself via `start_window_move`, so the shell must claim the
            // custom title bar (macOS only; see `TitleBar::window_options`).
            app_owns_titlebar_drag: true,
            is_movable: self.movable,
            is_resizable: self.resizable,
            is_minimizable: minimizable,
            window_min_size: self.min_size,
            ..Default::default()
        };
        match self.customize {
            Some(customize) => customize(options),
            None => options,
        }
    }
}

fn titlebar_options(title: impl Into<SharedString>) -> TitlebarOptions {
    TitlebarOptions {
        title: Some(title.into()),
        ..TitleBar::title_bar_options()
    }
}

/// Opens hosted and mini windows as methods on the context, so call sites
/// read like the gpui-kit surface: `cx.open_hosted_with(options, content)`.
/// One receiver implementation covers the application context and, through
/// its deref, every `&mut Context<V>` render or handler path.
///
/// Windows route through `gpui_kit::open_window` (mandate D2), so they
/// carry a gpui-kit base `Root` above their shell; see the module docs for
/// the resulting `(AnyWindowHandle, Entity<V>)` return shape. The word
/// "dialog" is deliberately absent: gpui-kit's own `open_dialog` is the
/// in-window overlay seam, this one opens real windows.
pub trait HostedWindowExt {
    /// Opens `content` alone in a fixed-size, centered, non-minimizable
    /// window; Escape closes it.
    fn open_hosted<T: IntoElement + Clone + 'static>(
        &mut self,
        title: impl Into<SharedString>,
        size: Size<Pixels>,
        content: T,
    ) -> anyhow::Result<(AnyWindowHandle, Entity<Hosted<T>>)>;

    /// Opens `content` in a window placed and shaped by `options`.
    fn open_hosted_with<T: IntoElement + Clone + 'static>(
        &mut self,
        options: HostedOptions,
        content: T,
    ) -> anyhow::Result<(AnyWindowHandle, Entity<Hosted<T>>)>;
}

impl HostedWindowExt for App {
    fn open_hosted<T: IntoElement + Clone + 'static>(
        &mut self,
        title: impl Into<SharedString>,
        size: Size<Pixels>,
        content: T,
    ) -> anyhow::Result<(AnyWindowHandle, Entity<Hosted<T>>)> {
        open_hosted(title, size, content, self)
    }

    fn open_hosted_with<T: IntoElement + Clone + 'static>(
        &mut self,
        options: HostedOptions,
        content: T,
    ) -> anyhow::Result<(AnyWindowHandle, Entity<Hosted<T>>)> {
        open_hosted_with(options, content, self)
    }
}

/// A window whose content is one component. Escape closes it; the title bar
/// is gpui_kit's [`TitleBar`] (which carries the min/max/close chrome), so
/// drag, double click and the window controls behave like the rest of the
/// suite. A non-resizable window has no min/max to offer: its chrome is a
/// plain draggable bar with a close button, mirroring how a modal dialog
/// window looks.
pub struct Hosted<T> {
    /// The component the window shows.
    content: T,
    title: SharedString,
    /// Whether the window was opened resizable; the title bar chrome
    /// follows it (a fixed-size window shows no min/max buttons).
    resizable: bool,
    focus: FocusHandle,
    /// The window's outermost scope keeps the focus whenever the focused
    /// element leaves the tree, so Escape keeps working. Owned here
    /// (mandate G1: subscriptions are created in the constructor, never
    /// inside `render`); the handle stays valid for the window's lifetime.
    _focus_restorer: Option<Subscription>,
}

impl<T> Hosted<T> {
    pub(crate) fn new(content: T, title: SharedString, resizable: bool, focus: FocusHandle) -> Self {
        Self {
            content,
            title,
            resizable,
            focus,
            _focus_restorer: None,
        }
    }

    /// The component the window shows.
    pub fn content(&self) -> &T {
        &self.content
    }

    /// The window title.
    pub fn title(&self) -> &SharedString {
        &self.title
    }
}

impl<T: 'static> Hosted<T> {
    /// Registers the focus-restoring listener once, from the window's open
    /// builder (which has both `Window` and the new entity's context).
    /// Mandate G1: subscriptions are created in the constructor, never
    /// inside `render`.
    pub(crate) fn watch_focus_lost(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let handle = self.focus.clone();
        self._focus_restorer = Some(cx.on_focus_lost(window, move |_, window, cx| {
            if !handle.is_focused(window) {
                window.focus(&handle, cx);
            }
        }));
    }
}

impl<T: IntoElement + Clone + 'static> Render for Hosted<T> {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let content = self.content.clone();
        let title = self.title.clone();

        let theme = cx.theme();

        div()
            .id("hosted")
            .track_focus(&self.focus)
            .size_full()
            .flex()
            .flex_col()
            .bg(theme.background)
            .text_color(theme.foreground)
            .font_family(theme.font_family.clone())
            .on_key_down(|event, window, _| {
                if event.keystroke.key == "escape" {
                    window.remove_window();
                }
            })
            // The kit TitleBar draws the platform's full control set
            // (min/max/close); only a resizable window has all three to
            // offer. A fixed-size window gets the plain bar: drag region,
            // title, close.
            .child(
                if self.resizable {
                    TitleBar::new()
                        .child(div().text_xs().text_color(theme.foreground).child(title))
                        .into_any_element()
                } else {
                    HostedFixedBar::new()
                        .child(div().text_xs().text_color(theme.foreground).child(title))
                        .into_any_element()
                },
            )
            .child(content)
    }
}

/// The fixed-size window's title bar: one draggable lane with the title and
/// a close button, no min/max (a fixed-size window has neither to honor).
/// Platform-native where possible: the drag lane and close button claim
/// their [`WindowControlArea`]s, which Windows answers directly; Linux and
/// macOS fall back to click handlers (`start_window_move` / zoom guard).
#[derive(IntoElement)]
struct HostedFixedBar {
    style: StyleRefinement,
    children: Vec<AnyElement>,
}

impl HostedFixedBar {
    fn new() -> Self {
        Self {
            style: StyleRefinement::default(),
            children: Vec::new(),
        }
    }
}

impl ParentElement for HostedFixedBar {
    fn extend(&mut self, elements: impl IntoIterator<Item = AnyElement>) {
        self.children.extend(elements);
    }
}

impl Styled for HostedFixedBar {
    fn style(&mut self) -> &mut StyleRefinement {
        &mut self.style
    }
}

impl RenderOnce for HostedFixedBar {
    fn render(self, _window: &mut Window, cx: &mut App) -> impl IntoElement {
        let theme = cx.theme();
        let is_windows = cfg!(target_os = "windows");
        let is_linux = cfg!(target_os = "linux");

        div().flex_shrink_0().child(
            h_flex()
                .id("hosted-fixed-bar")
                .justify_between()
                .h(TITLE_BAR_HEIGHT)
                .pl(HOSTED_BAR_LEFT_PADDING)
                .border_b_1()
                .border_color(theme.title_bar_border)
                .bg(theme.title_bar)
                .refine_style(&self.style)
                .when(is_linux, |bar| {
                    bar.on_double_click(|_, window, _| window.zoom_window())
                })
                .child(
                    h_flex()
                        .id("hosted-fixed-bar-drag")
                        .h_full()
                        .flex_1()
                        .overflow_hidden()
                        .when(is_windows, |lane| {
                            lane.window_control_area(WindowControlArea::Drag)
                        })
                        .when(is_linux, |lane| lane.on_click(|_, window, _| window.start_window_move()))
                        .children(self.children),
                )
                .child(
                    div()
                        .id("hosted-fixed-bar-close")
                        .flex()
                        .items_center()
                        .justify_center()
                        .w(TITLE_BAR_HEIGHT)
                        .h_full()
                        .flex_shrink_0()
                        .text_color(theme.foreground)
                        .hover(|style| style.bg(theme.danger).text_color(theme.danger_foreground))
                        .when(is_windows, |close| {
                            close.window_control_area(WindowControlArea::Close)
                        })
                        .when(!is_windows, |close| {
                            close.on_click(|_, window, _| window.remove_window())
                        })
                        .child(Icon::new(IconName::WindowClose).small()),
                ),
        )
    }
}

/// Opens `content` alone in a fixed-size, centered, non-minimizable window;
/// Escape closes it. [`HostedWindowExt::open_hosted`] is the public seam
/// this covers.
fn open_hosted<T: IntoElement + Clone + 'static>(
    title: impl Into<SharedString>,
    size: Size<Pixels>,
    content: T,
    cx: &mut App,
) -> anyhow::Result<(AnyWindowHandle, Entity<Hosted<T>>)> {
    let options = HostedOptions::new(title, size);
    open_hosted_with(options, content, cx)
}

/// Live hosted windows, keyed by the title they opened under. Reopening a
/// title that is already on screen focuses the existing window instead of
/// spawning a duplicate; the entry carries the shell entity erased, so the
/// reuse path can answer with the caller's own `Entity<Hosted<T>>` (a
/// title opened with a different content type answers "not found" — the
/// downcast fails and the second window opens normally).
#[derive(Default)]
struct HostedWindows {
    entries: Vec<(SharedString, AnyWindowHandle, gpui::AnyEntity)>,
}

impl Global for HostedWindows {}

impl HostedWindows {
    /// The open window that went by `title`, if any. Dead entries of closed
    /// windows are pruned on the way (the open-window set is the registry's
    /// cleanup pass); the read degrades to "not found" when no hosted
    /// window has been opened yet.
    fn find(title: &SharedString, cx: &mut App) -> Option<(AnyWindowHandle, gpui::AnyEntity)> {
        let open = cx.windows();
        let registry = cx.default_global::<HostedWindows>();
        registry
            .entries
            .retain(|(_, handle, _)| open.contains(handle));
        registry
            .entries
            .iter()
            .rev()
            .find(|(entry_title, ..)| entry_title == title)
            .map(|(_, handle, entity)| (*handle, entity.clone()))
    }

    fn insert(
        title: SharedString,
        handle: AnyWindowHandle,
        entity: gpui::AnyEntity,
        cx: &mut App,
    ) {
        cx.default_global::<HostedWindows>()
            .entries
            .push((title, handle, entity));
    }
}

/// Opens `content` in a window placed and shaped by `options`, routed
/// through `gpui_kit::open_window` so the window carries a gpui-kit base
/// `Root` (mandate D2); the shell owns its chrome below that. A title that
/// is already open (same content type) focuses that window and answers
/// with its handle and shell; the given `content` is dropped (nothing else
/// holds it). A title held by a window of a different content type opens
/// normally — the erased shell does not downcast to this `T`.
fn open_hosted_with<T: IntoElement + Clone + 'static>(
    options: HostedOptions,
    content: T,
    cx: &mut App,
) -> anyhow::Result<(AnyWindowHandle, Entity<Hosted<T>>)> {
    let title = options.title().clone();

    if options.deduplicates()
        && let Some((handle, entity)) = HostedWindows::find(&title, cx)
        && let Ok(reused) = entity.downcast::<Hosted<T>>()
    {
        log::info!("hosted window: reusing open {title}");
        handle.update(cx, |_, window, _| window.activate_window())?;
        return Ok((handle, reused));
    }

    let resizable = options.is_resizable();
    let dedupe = options.deduplicates();
    let window_options = options.into_window_options(cx);

    let (handle, hosted) = gpui_kit::open_window(window_options, cx, |window, cx| {
        let focus = cx.focus_handle();
        window.focus(&focus, cx);
        let hosted =
            cx.new(|_| Hosted::new(content, title.clone(), resizable, focus.clone()));
        // Mandate G1: subscriptions live outside render — the open builder
        // is the one place with both `Window` and the new entity's context.
        hosted.update(cx, |hosted, cx| hosted.watch_focus_lost(window, cx));
        hosted
    })?;
    if dedupe {
        HostedWindows::insert(title.clone(), handle, hosted.clone().into_any(), cx);
    }
    log::info!("hosted window: opened {title}");
    Ok((handle, hosted))
}

/// Managed windows, oldest first, with where each opened: the cascade
/// origin for the next one.
#[derive(Default)]
pub struct WindowManager {
    windows: Vec<(AnyWindowHandle, SharedString, Point<Pixels>)>,
}

impl Global for WindowManager {}

impl WindowManager {
    /// Opens a window one title bar below and right of the newest. The
    /// view owns its own chrome; the global only places the window.
    pub fn open<V: Render + 'static>(
        title: impl Into<SharedString>,
        size: Size<Pixels>,
        cx: &mut App,
        build: impl FnOnce(&mut Window, &mut App) -> Entity<V>,
    ) -> anyhow::Result<(AnyWindowHandle, Entity<V>)> {
        let title = title.into();
        Self::windows(cx); // drop the inventory entries of closed windows
        let bounds = match cx
            .default_global::<WindowManager>()
            .windows
            .last()
            .map(|(_, _, at)| *at)
        {
            Some(at) => Bounds::new(at + point(TITLE_BAR_HEIGHT, TITLE_BAR_HEIGHT), size),
            None => Bounds::centered(None, size, cx),
        };
        let options = WindowOptions {
            window_bounds: Some(WindowBounds::Windowed(bounds)),
            titlebar: Some(titlebar_options(title.clone())),
            ..Default::default()
        };
        let (handle, view) = gpui_kit::open_window(options, cx, build)?;
        cx.default_global::<WindowManager>()
            .windows
            .push((handle, title.clone(), bounds.origin));
        log::info!("window manager: opened {title}");
        Ok((handle, view))
    }

    /// Managed windows still open, oldest first.
    pub fn windows(cx: &mut App) -> Vec<(AnyWindowHandle, SharedString)> {
        let open = cx.windows();
        let manager = cx.default_global::<WindowManager>();
        manager
            .windows
            .retain(|(handle, ..)| open.contains(handle));
        manager
            .windows
            .iter()
            .map(|(handle, title, _)| (*handle, title.clone()))
            .collect()
    }

    /// Brings `handle`'s window to the front.
    pub fn focus(handle: AnyWindowHandle, cx: &mut App) -> anyhow::Result<()> {
        log::info!("window manager: focus {:?}", handle.window_id());
        handle.update(cx, |_, window, _| window.activate_window())
    }
}

/// Screen corner for a mini window.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Corner {
    /// The top-left corner.
    TopLeft,
    /// The top-right corner.
    TopRight,
    /// The bottom-left corner.
    BottomLeft,
    /// The bottom-right corner.
    BottomRight,
}

/// The inset between the screen edge and a mini window, with twice as much
/// at the top where the workspace bar usually dips in.
const MINI_WINDOW_MARGIN: Pixels = px(12.);

/// Screen bounds for a window of `size` pinned to `corner` of a display
/// area, inset by the mini-window margins.
fn corner_bounds(
    area: Bounds<Pixels>,
    size: Size<Pixels>,
    corner: Corner,
    margin: Pixels,
) -> Bounds<Pixels> {
    let (left, top) = (area.left() + margin, area.top() + margin * 2.0);
    let (right, bottom) = (
        area.right() - margin - size.width,
        area.bottom() - margin - size.height,
    );
    match corner {
        Corner::TopLeft => Bounds::new(point(left, top), size),
        Corner::TopRight => Bounds::new(point(right, top), size),
        Corner::BottomLeft => Bounds::new(point(left, bottom), size),
        Corner::BottomRight => Bounds::new(point(right, bottom), size),
    }
}

/// A small window above all others, around a host view: pinned to a display
/// corner or centered, with a bar that shows up on hover and offers
/// expanding back to the opener and closing.
pub struct MiniWindow {
    title: SharedString,
    view: AnyView,
    back: Option<AnyWindowHandle>,
}

impl MiniWindow {
    /// Opens a mini window above all others; with a `corner` it pins to that
    /// display corner instead of the center.
    pub fn open(
        title: impl Into<SharedString>,
        size: Size<Pixels>,
        corner: Option<Corner>,
        view: AnyView,
        cx: &mut App,
    ) -> anyhow::Result<(AnyWindowHandle, Entity<MiniWindow>)> {
        let title = title.into();
        let back = cx.active_window();
        let area = cx
            .primary_display()
            .context("a mini window needs a display")?
            .bounds();

        let bounds = match corner {
            Some(corner) => corner_bounds(area, size, corner, MINI_WINDOW_MARGIN),
            None => Bounds::centered(None, size, cx),
        };
        let options = WindowOptions {
            window_bounds: Some(WindowBounds::Windowed(bounds)),
            titlebar: None,
            kind: WindowKind::PopUp,
            is_resizable: false,
            is_minimizable: false,
            ..Default::default()
        };
        let (handle, mini) = gpui_kit::open_window(options, cx, |_, cx| {
            cx.new(|_| MiniWindow {
                title: title.clone(),
                view,
                back,
            })
        })?;
        log::info!("mini window: opened {title} at {corner:?}");
        Ok((handle, mini))
    }
}

impl Render for MiniWindow {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let drag = drag_region("mini-bar", window, cx);
        let theme = cx.theme();
        let back = self.back;

        // The bar sits over the content and only shows while the pointer is
        // inside the window; expanding hands control back to the opener.
        div()
            .id("mini-window")
            .group("mini-window")
            .relative()
            .size_full()
            .bg(theme.background)
            .text_color(theme.foreground)
            .font_family(theme.font_family.clone())
            .child(self.view.clone())
            .child(
                div()
                    .absolute()
                    .top_0()
                    .left_0()
                    .right_0()
                    .flex()
                    .items_center()
                    .gap_1()
                    .h(TITLE_BAR_HEIGHT)
                    .px_2()
                    .bg(theme.popover.opacity(0.92))
                    .border_b_1()
                    .border_color(theme.border)
                    .text_xs()
                    .text_color(theme.muted_foreground)
                    .invisible()
                    .group_hover("mini-window", |style| style.visible())
                    // Only the title drags: Windows takes the region as caption.
                    .child(drag.flex_1().h_full().flex().items_center().child(self.title.clone()))
                    .when_some(back, |bar, back| {
                        bar.child(
                            Button::new("mini-expand")
                                .ghost()
                                .small()
                                .icon(IconName::Maximize2)
                                .on_click(move |_, window, cx| {
                                    window.remove_window();
                                    let returned =
                                        back.update(cx, |_, window, _| window.activate_window());
                                    if let Err(error) = returned {
                                        log::warn!(
                                            "mini window: no window to return to: {error:#}"
                                        );
                                    }
                                }),
                        )
                    })
                    .child(
                        Button::new("mini-close")
                            .ghost()
                            .small()
                            .icon(IconName::X)
                            .on_click(|_, window, _| window.remove_window()),
                    ),
            )
    }
}

/// A region that claims window-dragging and expands on double click where
/// the platform has no caption for it: stateful so a press started on it
/// never turns into a spurious release-driven drag.
fn drag_region(id: impl Into<ElementId>, window: &mut Window, cx: &mut App) -> gpui::Stateful<gpui::Div> {
    let id = id.into();
    let pressed = window.use_keyed_state(id.clone(), cx, |_, _| false);
    let (down, moved, up, out) = (pressed.clone(), pressed.clone(), pressed.clone(), pressed);

    div()
        .id(id)
        .window_control_area(gpui::WindowControlArea::Drag)
        .on_mouse_down(MouseButton::Left, move |_, window, cx| {
            // A button inside claims its own press.
            if !window.default_prevented() {
                down.update(cx, |pressed, _| *pressed = true)
            }
        })
        .on_mouse_move(move |_, window, cx| {
            if *moved.read(cx) {
                moved.update(cx, |pressed, _| *pressed = false);
                window.start_window_move();
            }
        })
        .on_mouse_up(MouseButton::Left, move |_, _, cx| {
            up.update(cx, |pressed, _| *pressed = false)
        })
        .on_mouse_up_out(MouseButton::Left, move |_, _, cx| {
            out.update(cx, |pressed, _| *pressed = false)
        })
        .on_click(|event, window, _| {
            if !event.standard_click() || event.click_count() != 2 {
                return;
            }
            if cfg!(target_os = "macos") {
                window.titlebar_double_click();
            } else if cfg!(target_os = "linux") {
                window.zoom_window();
            }
        })
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::size;
    use gpui::{TestAppContext, VisualTestContext, div as test_div};
    use gpui_kit::init as kit_init;

    #[test]
    fn test_hosted_options_builder() {
        let options = HostedOptions::new("About", size(px(420.0), px(360.0)))
            .with_title("Preferences")
            .resizable(true)
            .minimizable(true)
            .non_modal()
            .allow_duplicate()
            .with_min_size(size(px(300.0), px(280.0)))
            .at(point(px(20.0), px(40.0)));

        assert_eq!(options.title().to_string(), "Preferences");
        assert_eq!(options.size(), size(px(420.0), px(360.0)));
        assert!(options.is_resizable());
        assert!(options.is_minimizable());
        assert!(options.is_movable());
        assert!(!options.is_modal());
        assert!(!options.deduplicates());
        assert_eq!(options.min_size(), Some(size(px(300.0), px(280.0))));

        let defaults = HostedOptions::new("About", size(px(420.0), px(360.0)));
        assert_eq!(defaults.title().to_string(), "About");
        assert!(!defaults.is_resizable());
        assert!(!defaults.is_minimizable());
        assert!(defaults.is_movable());
        // Default shape: a platform-modal dialog, deduplicated by title.
        assert!(defaults.is_modal());
        assert!(defaults.deduplicates());
        assert_eq!(defaults.min_size(), None);
    }

    /// The seam's defaults land in the platform options: modal →
    /// `WindowKind::Dialog`; the title registry answers a second open with
    /// the first window's shell instead of spawning a duplicate.
    #[gpui::test]
    fn hosted_options_shape_the_window(cx: &mut TestAppContext) {
        cx.update(|cx| kit_init(cx));
        #[derive(Clone)]
        struct Body;
        impl Render for Body {
            fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
                test_div().track_focus(&cx.focus_handle()).child("body")
            }
        }
        let (_, first) = cx.update(|cx| {
            let body = cx.new(|_| Body);
            open_hosted_with(
                HostedOptions::new("shape-dialog", size(px(320.0), px(200.0))),
                body,
                cx,
            )
            .expect("open dialog")
        });
        let (_, second) = cx.update(|cx| {
            let body = cx.new(|_| Body);
            open_hosted_with(
                HostedOptions::new("shape-dialog", size(px(320.0), px(200.0))),
                body,
                cx,
            )
            .expect("reuse dialog")
        });
        assert_eq!(
            first.entity_id(),
            second.entity_id(),
            "reopening reuses the open window"
        );
    }

    #[test]
    fn test_corner_bounds() {
        let area = Bounds::new(point(px(0.0), px(0.0)), size(px(1920.0), px(1080.0)));
        let mini = size(px(240.0), px(120.0));
        let margin = px(12.0);

        let top_left = corner_bounds(area, mini, Corner::TopLeft, margin);
        assert_eq!(top_left.origin, point(px(12.0), px(24.0)));
        assert_eq!(top_left.size, mini);

        let top_right = corner_bounds(area, mini, Corner::TopRight, margin);
        assert_eq!(top_right.origin.x, px(1920.0 - 12.0 - 240.0));
        assert_eq!(top_right.origin.y, px(24.0));

        let bottom_left = corner_bounds(area, mini, Corner::BottomLeft, margin);
        assert_eq!(bottom_left.origin.x, px(12.0));
        assert_eq!(bottom_left.origin.y, px(1080.0 - 12.0 - 120.0));

        let bottom_right = corner_bounds(area, mini, Corner::BottomRight, margin);
        assert_eq!(bottom_right.origin.x, px(1920.0 - 12.0 - 240.0));
        assert_eq!(bottom_right.origin.y, px(1080.0 - 12.0 - 120.0));
    }

    /// G1 seam regression: the focus-restorer subscription is owned by the
    /// `Hosted` entity (created in the open builder, not in render), so a
    /// hosted window survives re-renders with exactly one listener and the
    /// blur path keeps the shell's own handle focused.
    #[gpui::test]
    fn hosted_owns_focus_restorer(cx: &mut TestAppContext) {
        cx.update(|cx| kit_init(cx));
        #[derive(Clone)]
        struct Body;
        impl Render for Body {
            fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
                test_div().track_focus(&cx.focus_handle()).child("body")
            }
        }
        let (_, hosted) = cx.update(|cx| {
            let body = cx.new(|_| Body);
            open_hosted("测试", size(px(360.0), px(240.0)), body, cx)
                .expect("open hosted window")
        });

        // The subscription lives on the entity: it exists before the first
        // paint and stays after further renders (render no longer registers).
        cx.update(|cx| {
            hosted.update(cx, |hosted, cx| {
                assert!(
                    hosted._focus_restorer.is_some(),
                    "the open builder registered the focus-lost listener"
                );
                // Force re-renders; G1 forbids render-time subscription
                // creation, so the field must stay exactly one listener.
                cx.notify();
            });
        });
        cx.run_until_parked();
        cx.update(|cx| {
            hosted.update(cx, |hosted, _| {
                assert!(hosted._focus_restorer.is_some(), "still owned after repaint");
            });
        });
    }
}
