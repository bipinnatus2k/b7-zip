//! `workspace_zed` is the assembly / adapter layer that glues the
//! project-independent [`workspace_core`] skeleton to Zed's application world
//! (`project`, `editor`, `language`, `settings`, the SQLite layout store). It
//! is where the traits core deliberately leaves abstract receive their real
//! implementations, and eventually the thin façade the current `workspace`
//! crate re-exports.
//!
//! First landing — the concrete search query. Core's [`SearchQuery`] is an
//! opaque `Any + Send + Sync` marker, *not* `project::search::SearchQuery`,
//! for two independent reasons:
//!
//! 1. The project query carries live `Entity<Buffer>` handles in its
//!    `SearchInputs`, which makes it `!Send` and therefore unable to satisfy
//!    core's bound. A find-and-replace query that crosses the search boundary
//!    must be entity-free.
//! 2. The orphan rule forbids implementing core's foreign trait for project's
//!    foreign type from either crate, so the impl has to live in a third one —
//!    here.
//!
//! [`ZedSearchQuery`] is that entity-free, `Send + Sync` query the search flow
//! downcasts to. It models the literal / regex, case-sensitivity and
//! whole-word axes of the project query and performs matching through the
//! `regex` crate.

use std::any::Any;
use std::collections::HashMap;
use std::num::NonZeroUsize;
use std::ops::Range;
use std::sync::Arc;
use std::sync::LazyLock;
use std::sync::Mutex;

use any_vec::AnyVec;
use anyhow::Result;
use gpui::{
    App, Context, Div, Entity, EventEmitter, FocusHandle, Focusable, Global, Render, SharedString,
    Task, WeakEntity, Window, div, prelude::*, rgb,
};
use regex::{Regex, RegexBuilder};
use thiserror::Error;
use util::ResultExt as _;
use workspace_core::item::SerializableItem;
use workspace_core::item::{Item, ItemEvent, ItemHandle, SaveOptions};
use workspace_core::layout::ItemId;
use workspace_core::pane::Pane;
use workspace_core::panel::DockPosition;
use workspace_core::search::{
    Direction, SearchEvent, SearchQuery, SearchToken, SearchableItem, SearchableItemHandle,
    SeedQuery, SelectNextMatch, SelectPrevMatch, ToggleCaseSensitive, ToggleRegex, ToggleWholeWord,
};
use workspace_core::settings::{
    ActivateOnClose, BottomDockLayout, CloseWindowWhenNoItems, FocusFollowsMouse, PaneConfig,
};
use workspace_core::workspace::Workspace;
use workspace_core::{ModelHandle, WorkspaceId, WorkspacePath};
use workspace_core::toolbar::{Toolbar, ToolbarItemEvent, ToolbarItemLocation, ToolbarItemView};

/// Failure building a [`ZedSearchQuery`] from user-supplied text.
#[derive(Debug, Error)]
pub enum BuildSearchQueryError {
    #[error("invalid regular expression")]
    InvalidRegex(#[from] regex::Error),
    #[error("the search query must not be empty")]
    EmptyQuery,
}

/// A find-and-replace request that satisfies core's opaque [`SearchQuery`]
/// marker. Constructed via [`ZedSearchQuery::text`] or [`ZedSearchQuery::regex`].
#[derive(Clone, Debug)]
pub struct ZedSearchQuery {
    query: String,
    replacement: Option<String>,
    whole_word: bool,
    case_sensitive: bool,
    is_regex: bool,
    matcher: Regex,
}

impl ZedSearchQuery {
    /// A literal-text query: regex metacharacters in `query` are escaped so
    /// they match only themselves.
    pub fn text(
        query: &str,
        replacement: Option<String>,
        whole_word: bool,
        case_sensitive: bool,
    ) -> Result<Self, BuildSearchQueryError> {
        Self::build(query, replacement, whole_word, case_sensitive, false)
    }

    /// A regular-expression query: `query` is used as a pattern as written.
    pub fn regex(
        query: &str,
        replacement: Option<String>,
        whole_word: bool,
        case_sensitive: bool,
    ) -> Result<Self, BuildSearchQueryError> {
        Self::build(query, replacement, whole_word, case_sensitive, true)
    }

    fn build(
        query: &str,
        replacement: Option<String>,
        whole_word: bool,
        case_sensitive: bool,
        is_regex: bool,
    ) -> Result<Self, BuildSearchQueryError> {
        if query.is_empty() {
            return Err(BuildSearchQueryError::EmptyQuery);
        }
        let body = if is_regex {
            query.to_string()
        } else {
            regex::escape(query)
        };
        let pattern = if whole_word {
            format!(r"\b(?:{body})\b")
        } else {
            body
        };
        let matcher = RegexBuilder::new(&pattern)
            .case_insensitive(!case_sensitive)
            .build()?;
        Ok(Self {
            query: query.to_string(),
            replacement,
            whole_word,
            case_sensitive,
            is_regex,
            matcher,
        })
    }

    /// The query text exactly as the user typed it.
    pub fn query(&self) -> &str {
        &self.query
    }

    /// The replacement template, using regex capture syntax (e.g. `$1`).
    pub fn replacement(&self) -> Option<&str> {
        self.replacement.as_deref()
    }

    pub fn whole_word(&self) -> bool {
        self.whole_word
    }

    pub fn case_sensitive(&self) -> bool {
        self.case_sensitive
    }

    /// Whether the query is treated as a pattern (`true`) or literal text.
    pub fn is_regex(&self) -> bool {
        self.is_regex
    }

    /// All non-overlapping matches as byte ranges, in source order.
    pub fn find_all(&self, haystack: &str) -> Vec<Range<usize>> {
        self.matcher.find_iter(haystack).map(|m| m.range()).collect()
    }

    /// Replaces every match with [`ZedSearchQuery::replacement`]. Returns the
    /// input unchanged when no replacement is configured.
    pub fn replace_all(&self, haystack: &str) -> String {
        match &self.replacement {
            Some(replacement) => self
                .matcher
                .replace_all(haystack, replacement.as_str())
                .into_owned(),
            None => haystack.to_string(),
        }
    }
}

impl SearchQuery for ZedSearchQuery {
    fn as_any(&self) -> &dyn Any {
        self
    }
}

/// The assembly layer's [`SearchableItem`] for a plain text buffer — the shape
/// of the adapter that, in the full application, wraps an `editor::Editor` over
/// a `project::Buffer`. It lives here (not in the example) so it is a reusable,
/// dependency-light stand-in for the real editor-item adapter: it implements
/// every required method of core's [`SearchableItem`] and drives matching and
/// replacement through [`ZedSearchQuery`], downcast from core's opaque
/// [`SearchQuery`] marker.
///
/// `Match` is a byte [`Range`], mirroring how a real buffer reports match
/// positions, so `activate_match` moves a cursor, `replace` splices a
/// replacement, and `query_suggestion` seeds from the active match's text.
pub struct BufferSearchItem {
    focus_handle: FocusHandle,
    text: String,
    matches: Vec<Range<usize>>,
    active_index: Option<usize>,
    /// Byte offset `activate_match` moved the caret to, standing in for the
    /// editor selection an adapter would scroll to.
    cursor: Option<usize>,
}

impl BufferSearchItem {
    pub fn new(text: impl Into<String>, cx: &mut Context<Self>) -> Self {
        Self {
            focus_handle: cx.focus_handle(),
            text: text.into(),
            matches: Vec::new(),
            active_index: None,
            cursor: None,
        }
    }

    pub fn text(&self) -> &str {
        &self.text
    }

    pub fn matches(&self) -> &[Range<usize>] {
        &self.matches
    }

    pub fn active_index(&self) -> Option<usize> {
        self.active_index
    }

    pub fn cursor(&self) -> Option<usize> {
        self.cursor
    }
}

impl Focusable for BufferSearchItem {
    fn focus_handle(&self, _cx: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl EventEmitter<ItemEvent> for BufferSearchItem {}
impl EventEmitter<SearchEvent> for BufferSearchItem {}

impl Render for BufferSearchItem {
    fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .size_full()
            .p_4()
            .bg(rgb(0x10243e))
            .text_color(rgb(0xffffff))
            .child(SharedString::from(self.text.clone()))
    }
}

impl Item for BufferSearchItem {
    type Event = ItemEvent;

    fn tab_content_text(&self, _detail: usize, _cx: &App) -> SharedString {
        let preview: String = self.text.chars().take(24).collect();
        SharedString::from(preview)
    }

    fn to_item_events(event: &Self::Event, f: &mut dyn FnMut(ItemEvent)) {
        f(event.clone());
    }

    fn save(
        &mut self,
        _model: Box<dyn ModelHandle>,
        _options: SaveOptions,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Task<Result<()>> {
        Task::ready(Ok(()))
    }

    fn save_as(
        &mut self,
        _model: Box<dyn ModelHandle>,
        _path: WorkspacePath,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Task<Result<()>> {
        Task::ready(Ok(()))
    }

    fn as_searchable(
        &self,
        item: &Entity<Self>,
        _cx: &App,
    ) -> Option<Box<dyn SearchableItemHandle>> {
        Some(Box::new(item.clone()))
    }
}

impl SearchableItem for BufferSearchItem {
    type Match = Range<usize>;

    fn clear_matches(&mut self, _window: &mut Window, _cx: &mut Context<Self>) {
        self.matches.clear();
        self.active_index = None;
        self.cursor = None;
    }

    fn update_matches(
        &mut self,
        matches: &[Self::Match],
        active_match_index: Option<usize>,
        _token: SearchToken,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) {
        self.matches = matches.to_vec();
        self.active_index = active_match_index;
        self.cursor = active_match_index
            .and_then(|index| matches.get(index))
            .map(|range| range.start);
    }

    fn query_suggestion(
        &mut self,
        _seed_query: Option<SeedQuery>,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> String {
        self.active_index
            .and_then(|index| self.matches.get(index))
            .and_then(|range| self.text.get(range.clone()))
            .unwrap_or_default()
            .to_string()
    }

    fn activate_match(
        &mut self,
        index: usize,
        matches: &[Self::Match],
        _token: SearchToken,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(range) = matches.get(index) {
            self.active_index = Some(index);
            self.cursor = Some(range.start);
            cx.emit(SearchEvent::ActiveMatchChanged);
        }
    }

    fn select_matches(
        &mut self,
        matches: &[Self::Match],
        _token: SearchToken,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) {
        self.matches = matches.to_vec();
        self.active_index = if matches.is_empty() { None } else { Some(0) };
        self.cursor = matches.first().map(|range| range.start);
    }

    fn replace(
        &mut self,
        mat: &Self::Match,
        query: &dyn SearchQuery,
        _token: SearchToken,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(query) = query.as_any().downcast_ref::<ZedSearchQuery>() else {
            return;
        };
        let Some(replacement) = query.replacement() else {
            return;
        };
        // The incoming range is only valid for the text it was found in; a
        // prior replacement may have shifted it out of bounds.
        if self.text.get(mat.clone()).is_none() {
            return;
        }
        let mut next = String::with_capacity(self.text.len());
        next.push_str(&self.text[..mat.start]);
        next.push_str(replacement);
        next.push_str(&self.text[mat.end..]);
        self.text = next;
        cx.emit(SearchEvent::MatchesInvalidated);
    }

    fn find_matches(
        &mut self,
        query: Arc<dyn SearchQuery>,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Task<Vec<Self::Match>> {
        let Some(query) = query.as_any().downcast_ref::<ZedSearchQuery>() else {
            return Task::ready(Vec::new());
        };
        Task::ready(query.find_all(&self.text))
    }

    fn active_match_index(
        &mut self,
        direction: Direction,
        matches: &[Self::Match],
        _token: SearchToken,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<usize> {
        let count = matches.len();
        if count == 0 {
            return None;
        }
        let current = self.active_index.unwrap_or(0) % count;
        Some(match direction {
            Direction::Next => (current + 1) % count,
            Direction::Prev => (current + count - 1) % count,
        })
    }
}

/// The layout database a real editor item round-trips buffer contents through
/// on session restore. `workspace_zed` deliberately does not depend on
/// `workspace_sqlite`, so the adapter persists to this process-global map keyed
/// by `(workspace, item)`, mirroring how the real store scopes rows per
/// workspace. It stands in for the side-effect-heavy "reopen last session" flow
/// the goal allows to be mocked while still exercising the real
/// [`SerializableItem`] seam end to end.
static SERIALIZED_BUFFERS: LazyLock<Mutex<HashMap<(WorkspaceId, ItemId), String>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));

/// Register [`BufferSearchItem`] with core's [`SerializableItem`] registry so
/// the layout restore path can rebuild it by its serialized kind string. The
/// assembly crate owns registration; core only exposes the seam.
pub fn register_buffer_search_item(cx: &mut App) {
    workspace_core::item::register_serializable_item::<BufferSearchItem>(cx);
}

impl SerializableItem for BufferSearchItem {
    fn serialized_item_kind() -> &'static str {
        "workspace_zed::BufferSearchItem"
    }

    fn cleanup(
        workspace_id: WorkspaceId,
        alive_items: Vec<ItemId>,
        _window: &mut Window,
        _cx: &mut App,
    ) -> Task<Result<()>> {
        let mut store = SERIALIZED_BUFFERS
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        store.retain(|(stored_workspace, item_id), _| {
            *stored_workspace != workspace_id || alive_items.contains(item_id)
        });
        Task::ready(Ok(()))
    }

    fn deserialize(
        _model: Box<dyn ModelHandle>,
        _workspace: WeakEntity<Workspace>,
        workspace_id: WorkspaceId,
        item_id: ItemId,
        _window: &mut Window,
        cx: &mut App,
    ) -> Task<Result<Entity<Self>>> {
        let text = SERIALIZED_BUFFERS
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .get(&(workspace_id, item_id))
            .cloned();
        Task::ready(match text {
            Some(text) => Ok(cx.new(|cx| BufferSearchItem::new(text, cx))),
            None => Err(anyhow::anyhow!(
                "no serialized buffer contents for item {item_id}"
            )),
        })
    }

    fn serialize(
        &mut self,
        workspace: &mut Workspace,
        item_id: ItemId,
        _closing: bool,
        _cx: &mut Context<Self>,
    ) -> Option<Task<Result<()>>> {
        let workspace_id = workspace.database_id().unwrap_or(WorkspaceId(0));
        SERIALIZED_BUFFERS
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .insert((workspace_id, item_id), self.text.clone());
        Some(Task::ready(Ok(())))
    }

    fn should_serialize(&self, _event: &Self::Event) -> bool {
        true
    }
}

/// The assembly layer's search bar: a small view that owns the query state and
/// drives find, match-stepping, and replace-all against the active
/// [`SearchableItemHandle`] through core's erased bridge. It mirrors the role of
/// `editor::BufferSearchBar` without depending on `editor`/`language`: results
/// travel as the opaque [`AnyVec`], and the concrete [`ZedSearchQuery`] is built
/// here and handed to core as the [`SearchQuery`] marker.
pub struct BufferSearchBar {
    needle: String,
    replacement: String,
    case_sensitive: bool,
    whole_word: bool,
    is_regex: bool,
    searchable: Option<Box<dyn SearchableItemHandle>>,
    matches: Option<AnyVec<dyn Send>>,
    token: Option<SearchToken>,
    active_index: Option<usize>,
    match_count: usize,
}

impl BufferSearchBar {
    pub fn new(_cx: &mut Context<Self>) -> Self {
        Self {
            needle: String::new(),
            replacement: String::new(),
            case_sensitive: false,
            whole_word: false,
            is_regex: false,
            searchable: None,
            matches: None,
            token: None,
            active_index: None,
            match_count: 0,
        }
    }

    pub fn set_searchable(&mut self, searchable: Box<dyn SearchableItemHandle>) {
        self.searchable = Some(searchable);
        self.clear();
    }

    pub fn set_query(&mut self, needle: String, replacement: Option<String>) {
        self.needle = needle;
        self.replacement = replacement.unwrap_or_default();
    }

    pub fn set_case_sensitive(&mut self, case_sensitive: bool) {
        self.case_sensitive = case_sensitive;
    }

    pub fn set_whole_word(&mut self, whole_word: bool) {
        self.whole_word = whole_word;
    }

    pub fn set_is_regex(&mut self, is_regex: bool) {
        self.is_regex = is_regex;
    }

    pub fn toggle_case_sensitive(&mut self) {
        self.case_sensitive = !self.case_sensitive;
    }

    pub fn toggle_whole_word(&mut self) {
        self.whole_word = !self.whole_word;
    }

    pub fn toggle_is_regex(&mut self) {
        self.is_regex = !self.is_regex;
    }

    pub fn is_case_sensitive(&self) -> bool {
        self.case_sensitive
    }

    pub fn is_whole_word(&self) -> bool {
        self.whole_word
    }

    pub fn is_regex(&self) -> bool {
        self.is_regex
    }

    pub fn match_count(&self) -> usize {
        self.match_count
    }

    pub fn active_index(&self) -> Option<usize> {
        self.active_index
    }

    fn clear(&mut self) {
        self.matches = None;
        self.token = None;
        self.active_index = None;
        self.match_count = 0;
    }

    fn build_query(&self, with_replacement: bool) -> Option<Arc<dyn SearchQuery>> {
        let replacement = if with_replacement && !self.replacement.is_empty() {
            Some(self.replacement.clone())
        } else {
            None
        };
        let query = if self.is_regex {
            ZedSearchQuery::regex(
                &self.needle,
                replacement,
                self.whole_word,
                self.case_sensitive,
            )
        } else {
            ZedSearchQuery::text(
                &self.needle,
                replacement,
                self.whole_word,
                self.case_sensitive,
            )
        };
        query.ok().map(|query| Arc::new(query) as Arc<dyn SearchQuery>)
    }

    /// Run a find through the erased handle and adopt the results, activating the
    /// first match. The concrete item downcasts the opaque query back to
    /// [`ZedSearchQuery`] to perform the search.
    pub fn search(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.clear();
        let Some(handle) = self
            .searchable
            .as_ref()
            .map(|handle| SearchableItemHandle::boxed_clone(&**handle))
        else {
            return;
        };
        let Some(query) = self.build_query(false) else {
            cx.notify();
            return;
        };
        let find = handle.find_matches_with_token(query, window, cx);
        let this = cx.entity().downgrade();
        window
            .spawn(cx, async move |cx| {
                let (matches, token) = find.await;
                let count = matches.len();
                cx.update(|window, cx| {
                    handle.update_matches(&matches, Some(0), token, window, cx);
                    this.update(cx, |this, cx| {
                        this.matches = Some(matches);
                        this.token = Some(token);
                        this.active_index = Some(0);
                        this.match_count = count;
                        cx.notify();
                    })
                    .log_err();
                })
            })
            .detach_and_log_err(cx);
    }

    /// Step to the next/previous match, deferring the wrap-around decision to the
    /// item's own [`SearchableItem::active_match_index`].
    pub fn activate_match(
        &mut self,
        direction: Direction,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(handle) = self.searchable.as_ref() else {
            return;
        };
        let Some(matches) = self.matches.as_ref() else {
            return;
        };
        let Some(token) = self.token else { return };
        if matches.len() == 0 {
            return;
        }
        let Some(index) = handle.active_match_index(direction, matches, token, window, cx) else {
            return;
        };
        handle.activate_match(index, matches, token, window, cx);
        self.active_index = Some(index);
        cx.notify();
    }

    /// Replace every match through the erased handle (core's default loops the
    /// item's `replace`), then drop the now-stale result set.
    pub fn replace_all(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(handle) = self.searchable.as_ref() else {
            return;
        };
        let Some(matches) = self.matches.as_ref() else {
            return;
        };
        let Some(token) = self.token else { return };
        if matches.len() == 0 {
            return;
        }
        let Some(query) = self.build_query(true) else {
            return;
        };
        let mut iter = matches.iter();
        handle.replace_all(&mut iter, query.as_ref(), token, window, cx);
        self.clear();
        cx.notify();
    }
}

impl Render for BufferSearchBar {
    fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        let tally = format!(
            "{} / {}",
            self.active_index.map_or(0, |index| index + 1),
            self.match_count
        );
        div()
            .child(SharedString::from(self.needle.clone()))
            .child(SharedString::from(tally))
    }
}

impl EventEmitter<ToolbarItemEvent> for BufferSearchBar {}

impl ToolbarItemView for BufferSearchBar {
    /// Mirror the production bar's wiring: pull the erased [`SearchableItemHandle`]
    /// off the active pane item through core's [`ItemHandle`] bridge and reveal the
    /// bar only when the current item is searchable.
    fn set_active_pane_item(
        &mut self,
        active_pane_item: Option<&dyn ItemHandle>,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) -> ToolbarItemLocation {
        if let Some(handle) = active_pane_item.and_then(|item| item.to_searchable_item_handle(cx)) {
            self.set_searchable(handle);
            ToolbarItemLocation::PrimaryLeft
        } else {
            self.searchable = None;
            ToolbarItemLocation::Hidden
        }
    }
}

/// Assembly-layer seam the core toolbar deliberately excludes (see
/// `workspace_core::toolbar`'s header): a pane-hosting view obtains a search bar
/// and search key handlers without core depending on `language`/`project`.
/// Production carries an `Option<Arc<LanguageRegistry>>` on `setup_search_bar`;
/// here the bar is regex-backed so no registry is threaded through. The action
/// handlers bind the [`workspace_core::search`] focus-actions to the pane's
/// [`BufferSearchBar`].
pub struct PaneSearchBarCallbacks {
    pub setup_search_bar: fn(&Entity<Toolbar>, &mut Window, &mut App),
    pub wrap_div_with_search_actions: fn(Div, Entity<Pane>) -> Div,
}

impl Global for PaneSearchBarCallbacks {}

fn setup_buffer_search_bar(toolbar: &Entity<Toolbar>, window: &mut Window, cx: &mut App) {
    let search_bar = cx.new(|cx| BufferSearchBar::new(cx));
    toolbar.update(cx, |toolbar, cx| {
        toolbar.add_item(search_bar, window, cx);
    });
}

/// Look up the pane toolbar's [`BufferSearchBar`] and apply `f`, if present.
fn route_search_action(
    pane: &Entity<Pane>,
    cx: &mut App,
    f: impl FnOnce(&mut BufferSearchBar, &mut Context<BufferSearchBar>),
) {
    let Some(bar) = pane
        .read(cx)
        .toolbar()
        .read(cx)
        .item_of_type::<BufferSearchBar>()
    else {
        return;
    };
    bar.update(cx, |bar, cx| {
        f(bar, cx);
        cx.notify();
    });
}

/// Bind the buffer-search focus-actions to the pane's [`BufferSearchBar`], the
/// same role `search::buffer_search::register_pane_search_actions` plays in
/// production. Handlers fire when an action is dispatched with focus inside the
/// wrapped div.
pub fn register_pane_search_actions(div: Div, pane: Entity<Pane>) -> Div {
    div.key_context("BufferSearchBar")
        .on_action({
            let pane = pane.clone();
            move |_: &ToggleCaseSensitive, _window, cx| {
                route_search_action(&pane, cx, |bar, _cx| bar.toggle_case_sensitive());
            }
        })
        .on_action({
            let pane = pane.clone();
            move |_: &ToggleWholeWord, _window, cx| {
                route_search_action(&pane, cx, |bar, _cx| bar.toggle_whole_word());
            }
        })
        .on_action({
            let pane = pane.clone();
            move |_: &ToggleRegex, _window, cx| {
                route_search_action(&pane, cx, |bar, _cx| bar.toggle_is_regex());
            }
        })
        .on_action({
            let pane = pane.clone();
            move |_: &SelectNextMatch, window, cx| {
                route_search_action(&pane, cx, |bar, cx| {
                    bar.activate_match(Direction::Next, window, cx)
                });
            }
        })
        .on_action(move |_: &SelectPrevMatch, window, cx| {
            route_search_action(&pane, cx, |bar, cx| {
                bar.activate_match(Direction::Prev, window, cx)
            });
        })
}

/// The nested `active_pane_modifiers` object the original `WorkspaceSettings`
/// exposed: how the inactive-pane overlay dims a non-active pane and the
/// thickness of the active-pane border.
#[derive(Clone, Debug, PartialEq)]
pub struct ActivePaneModifiers {
    pub inactive_opacity: Option<f32>,
    pub border_size: Option<f32>,
}

/// The `WorkspaceSettings` subset a pane reads, kept in its nested store shape
/// so the mapping into core's flat [`PaneConfig`] mirrors the real one.
#[derive(Clone, Debug, PartialEq)]
pub struct MockWorkspaceSettings {
    pub focus_follows_mouse: FocusFollowsMouse,
    pub bottom_dock_layout: BottomDockLayout,
    pub zoomed_padding: bool,
    pub resize_all_panels_in_dock: Vec<DockPosition>,
    pub when_closing_with_no_tabs: CloseWindowWhenNoItems,
    pub active_pane_modifiers: ActivePaneModifiers,
}

/// The `ItemSettings` subset a pane reads.
#[derive(Clone, Debug, PartialEq)]
pub struct MockItemSettings {
    pub activate_on_close: ActivateOnClose,
    pub autosave_should_save_on_close: bool,
}

/// The `TabBarSettings` subset a pane reads.
#[derive(Clone, Debug, PartialEq)]
pub struct MockTabBarSettings {
    pub max_tabs: Option<NonZeroUsize>,
}

/// The `PreviewTabsSettings` subset a pane reads.
#[derive(Clone, Debug, PartialEq)]
pub struct MockPreviewTabsSettings {
    pub enabled: bool,
}

/// The four settings domains the original `Pane` consulted as globals, bundled
/// as the mock store the bridge maps from. Real settings observe file writes
/// and keymap reloads — side-effect-heavy, so the goal allows them to be
/// mocked; the mapping and the live fan-out below are the real seam.
#[derive(Clone, Debug, PartialEq)]
pub struct MockSettingsStore {
    pub workspace: MockWorkspaceSettings,
    pub items: MockItemSettings,
    pub tab_bar: MockTabBarSettings,
    pub preview_tabs: MockPreviewTabsSettings,
}

impl Default for MockSettingsStore {
    fn default() -> Self {
        // Chosen so `to_pane_config()` equals [`PaneConfig::default`], i.e. so
        // installing the bridge in the running example is behavior-neutral.
        Self {
            workspace: MockWorkspaceSettings {
                focus_follows_mouse: FocusFollowsMouse::default(),
                bottom_dock_layout: BottomDockLayout::default(),
                zoomed_padding: true,
                resize_all_panels_in_dock: vec![DockPosition::Left],
                when_closing_with_no_tabs: CloseWindowWhenNoItems::default(),
                active_pane_modifiers: ActivePaneModifiers {
                    inactive_opacity: Some(1.0),
                    border_size: Some(0.0),
                },
            },
            items: MockItemSettings {
                activate_on_close: ActivateOnClose::default(),
                autosave_should_save_on_close: false,
            },                                                                                                                          
            tab_bar: MockTabBarSettings { max_tabs: None },
            preview_tabs: MockPreviewTabsSettings { enabled: true },
        }
    }
}

impl MockSettingsStore {
    /// Flatten the nested store into the neutral [`PaneConfig`] surface core's
    /// panes consume. This is the settings bridge's read direction.
    pub fn to_pane_config(&self) -> PaneConfig {
        PaneConfig {
            preview_tabs_enabled: self.preview_tabs.enabled,
            max_tabs: self.tab_bar.max_tabs,
            activate_on_close: self.items.activate_on_close,
            close_window_when_no_items: self.workspace.when_closing_with_no_tabs,
            autosave_should_save_on_close: self.items.autosave_should_save_on_close,
            inactive_pane_overlay_opacity: self.workspace.active_pane_modifiers.inactive_opacity,
            active_pane_border_size: self.workspace.active_pane_modifiers.border_size,
            focus_follows_mouse: self.workspace.focus_follows_mouse,
            resize_all_panels_in_dock: self.workspace.resize_all_panels_in_dock.clone(),
            bottom_dock_layout: self.workspace.bottom_dock_layout,
            zoomed_padding: self.workspace.zoomed_padding,
        }
    }
}

/// The assembly layer's settings store as core sees it: maps the nested mock
/// settings into the neutral [`PaneConfig`] and pushes the result into a live
/// workspace, mirroring the original `Pane::settings_changed` observers.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct SettingsBridge {
    store: MockSettingsStore,
}

impl Global for SettingsBridge {}

impl SettingsBridge {
    pub fn new(store: MockSettingsStore) -> Self {
        Self { store }
    }

    pub fn store(&self) -> &MockSettingsStore {
        &self.store
    }

    pub fn set_store(&mut self, store: MockSettingsStore) {
        self.store = store;
    }

    pub fn pane_config(&self) -> PaneConfig {
        self.store.to_pane_config()
    }

    /// Re-derive the [`PaneConfig`] and apply it to `workspace` and every pane
    /// it owns — the live update the original performed when settings changed.
    pub fn apply_to(&self, workspace: &Entity<Workspace>, window: &mut Window, cx: &mut App) {
        let config = self.pane_config();
        workspace.update(cx, |workspace, cx| {
            workspace.update_config(config, window, cx);
        });
    }
}

/// Install the assembly search-bar seam + settings bridge and register the
/// assembly buffer item for session restore. Mirrors `zed::initialize_workspace`
/// registering `PaneSearchBarCallbacks` at startup.
pub fn init(cx: &mut App) {
    register_buffer_search_item(cx);
    cx.set_global(PaneSearchBarCallbacks {
        setup_search_bar: setup_buffer_search_bar,
        wrap_div_with_search_actions: register_pane_search_actions,
    });
    cx.set_global(SettingsBridge::default());
}

/// Where the mock account service sits in the sign-in lifecycle. Mirrors the
/// states `client::Client` exposes to the workspace, with no network or
/// credentials involved.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum AccountState {
    SignedOut,
    SigningIn,
    SignedIn { username: SharedString },
}

/// A pending application update reported by the mock auto-updater.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MockUpdate {
    version: SharedString,
    downloaded: bool,
}

impl MockUpdate {
    pub fn version(&self) -> &str {
        &self.version
    }

    pub fn is_downloaded(&self) -> bool {
        self.downloaded
    }
}

/// Progress the mock app services announce so the workspace's toast layer can
/// react exactly as it does to the real `client::Client` and auto-updater events.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ZedServiceEvent {
    SignedIn { username: SharedString },
    SignedOut,
    UpdateAvailable { version: SharedString },
    UpdateReadyToInstall { version: SharedString },
}

/// The assembly layer's stand-in for Zed's application services — account/login
/// and the auto-updater — the two "涉及副作用较多" flows the goal says only need
/// to run through a mock. Every entry point returns a gpui [`Task`] and reports
/// progress through [`ZedServiceEvent`], so the sign-in and update lifecycles
/// complete end to end without a network, credentials, or a running IDE service.
///
/// It is an entity rather than a plain struct so it can emit events and let
/// callers hold a `WeakEntity` across the awaited "request", mirroring how the
/// real services are owned by the app.
#[derive(Debug)]
pub struct MockZedServices {
    account: AccountState,
    update: Option<MockUpdate>,
}

impl Default for MockZedServices {
    fn default() -> Self {
        Self::new()
    }
}

impl EventEmitter<ZedServiceEvent> for MockZedServices {}

impl MockZedServices {
    pub fn new() -> Self {
        Self {
            account: AccountState::SignedOut,
            update: None,
        }
    }

    pub fn account(&self) -> &AccountState {
        &self.account
    }

    pub fn is_signed_in(&self) -> bool {
        matches!(self.account, AccountState::SignedIn { .. })
    }

    pub fn pending_update(&self) -> Option<&MockUpdate> {
        self.update.as_ref()
    }

    /// Begin sign-in: move to [`AccountState::SigningIn`] synchronously, then
    /// resolve the mock auth request and settle on [`AccountState::SignedIn`].
    /// The returned task lets a caller await the completed login like the real
    /// `authenticate` round-trip.
    pub fn sign_in(
        &mut self,
        username: impl Into<SharedString>,
        cx: &mut Context<Self>,
    ) -> Task<AccountState> {
        let username = username.into();
        self.account = AccountState::SigningIn;
        cx.notify();
        let settled = AccountState::SignedIn {
            username: username.clone(),
        };
        let this = cx.entity().downgrade();
        cx.spawn(async move |_this, cx| {
            this.update(cx, |this, cx| {
                this.account = settled.clone();
                cx.emit(ZedServiceEvent::SignedIn { username });
                cx.notify();
                this.account.clone()
            })
            .unwrap_or(settled)
        })
    }

    pub fn sign_out(&mut self, cx: &mut Context<Self>) {
        self.account = AccountState::SignedOut;
        cx.emit(ZedServiceEvent::SignedOut);
        cx.notify();
    }

    /// Ask the mock updater whether a newer build exists. Records and announces
    /// the version so the workspace can surface an "update available" toast, and
    /// resolves to the version that was found.
    pub fn check_for_update(
        &mut self,
        version: impl Into<SharedString>,
        cx: &mut Context<Self>,
    ) -> Task<Option<SharedString>> {
        let version = version.into();
        let announced = version.clone();
        let this = cx.entity().downgrade();
        cx.spawn(async move |_this, cx| {
            this.update(cx, |this, cx| {
                this.update = Some(MockUpdate {
                    version: version.clone(),
                    downloaded: false,
                });
                cx.emit(ZedServiceEvent::UpdateAvailable {
                    version: version.clone(),
                });
                cx.notify();
            })
            .map(|()| announced.clone())
            .ok()
        })
    }

    /// "Download" the pending update, flipping it to ready-to-install and
    /// announcing that transition. Fails when no update was found, so a caller
    /// gets a real error instead of a silent no-op.
    pub fn download_update(&mut self, cx: &mut Context<Self>) -> Task<Result<SharedString>> {
        let Some(pending) = self.update.clone() else {
            return Task::ready(Err(anyhow::anyhow!("no update is available")));
        };
        let version = pending.version;
        let this = cx.entity().downgrade();
        cx.spawn(async move |_this, cx| {
            this.update(cx, |this, cx| {
                if let Some(update) = this.update.as_mut() {
                    update.downloaded = true;
                }
                cx.emit(ZedServiceEvent::UpdateReadyToInstall {
                    version: version.clone(),
                });
                cx.notify();
                Ok(version.clone())
            })?
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use workspace_core::WorkspaceModel;

    #[test]
    fn literal_query_finds_case_sensitive_substrings() {
        let query = ZedSearchQuery::text("Foo", None, false, true).unwrap();
        assert_eq!(query.find_all("Foo foo Foo"), vec![0..3, 8..11]);
    }

    #[test]
    fn case_insensitive_literal_matches_both_cases() {
        let query = ZedSearchQuery::text("foo", None, false, false).unwrap();
        assert_eq!(query.find_all("Foo foo FOo"), vec![0..3, 4..7, 8..11]);
    }

    #[test]
    fn whole_word_excludes_surrounding_word_characters() {
        let query = ZedSearchQuery::text("cat", None, true, true).unwrap();
        assert_eq!(query.find_all("cat concat catalogue"), vec![0..3]);
    }

    #[test]
    fn literal_query_escapes_regex_metacharacters() {
        let query = ZedSearchQuery::text("a.c", None, false, true).unwrap();
        assert_eq!(query.find_all("abc a.c"), vec![4..7]);
    }

    #[test]
    fn regex_query_expands_capture_groups_in_replacement() {
        let query =
            ZedSearchQuery::regex(r"(\w+) (\w+)", Some("$2 $1".into()), false, true).unwrap();
        assert!(query.is_regex());
        assert_eq!(query.replace_all("hello world"), "world hello");
    }

    #[test]
    fn replace_without_a_replacement_returns_the_input_unchanged() {
        let query = ZedSearchQuery::text("foo", None, false, true).unwrap();
        assert_eq!(query.replace_all("foo bar"), "foo bar");
    }

    #[test]
    fn empty_query_is_rejected() {
        assert!(matches!(
            ZedSearchQuery::text("", None, false, true),
            Err(BuildSearchQueryError::EmptyQuery)
        ));
    }

    #[test]
    fn invalid_regex_is_rejected() {
        assert!(matches!(
            ZedSearchQuery::regex("(", None, false, true),
            Err(BuildSearchQueryError::InvalidRegex(_))
        ));
    }

    #[test]
    fn query_is_entity_free_and_object_safe_through_core_marker() {
        fn assert_send_sync_static<T: Send + Sync + 'static>() {}
        assert_send_sync_static::<ZedSearchQuery>();

        let query = ZedSearchQuery::text("needle", Some("pin".into()), true, false).unwrap();
        let erased: &dyn SearchQuery = &query;
        let back = erased
            .as_any()
            .downcast_ref::<ZedSearchQuery>()
            .expect("the assembly query round-trips through core's marker");
        assert_eq!(back.query(), "needle");
        assert_eq!(back.replacement(), Some("pin"));
        assert!(back.whole_word());
        assert!(!back.case_sensitive());
    }

    #[gpui::test]
    async fn buffer_item_find_returns_match_ranges(cx: &mut gpui::TestAppContext) {
        let (item, window_cx) =
            cx.add_window_view(|_window, cx| BufferSearchItem::new("foo bar foo baz foo", cx));
        let query: Arc<dyn SearchQuery> =
            Arc::new(ZedSearchQuery::text("foo", None, false, true).unwrap());
        let found = window_cx.update(|window, cx| {
            item.update(cx, |item, cx| item.find_matches(query, window, cx))
        });
        assert_eq!(found.await, vec![0..3, 8..11, 16..19]);
    }

    #[gpui::test]
    async fn buffer_item_update_and_activate_move_the_cursor(cx: &mut gpui::TestAppContext) {
        let (item, window_cx) =
            cx.add_window_view(|_window, cx| BufferSearchItem::new("foo bar foo baz foo", cx));
        let matches = vec![0..3, 8..11, 16..19];
        let after_update = window_cx.update(|window, cx| {
            item.update(cx, |item, cx| {
                item.update_matches(&matches, Some(1), SearchToken::new(1), window, cx)
            });
            let item = item.read(cx);
            (item.active_index(), item.cursor())
        });
        assert_eq!(after_update, (Some(1), Some(8)), "the caret sits at the active match");
        let after_activate = window_cx.update(|window, cx| {
            item.update(cx, |item, cx| {
                item.activate_match(2, &matches, SearchToken::new(2), window, cx)
            });
            let item = item.read(cx);
            (item.active_index(), item.cursor())
        });
        assert_eq!(after_activate, (Some(2), Some(16)));
    }

    #[gpui::test]
    async fn buffer_item_replace_splices_the_replacement(cx: &mut gpui::TestAppContext) {
        let (item, window_cx) =
            cx.add_window_view(|_window, cx| BufferSearchItem::new("foo bar foo baz foo", cx));
        let query = ZedSearchQuery::text("foo", Some("QUUX".into()), false, true).unwrap();
        let text = window_cx.update(|window, cx| {
            item.update(cx, |item, cx| {
                item.replace(&(0..3), &query, SearchToken::new(1), window, cx)
            });
            item.read(cx).text().to_string()
        });
        assert_eq!(text, "QUUX bar foo baz foo");
    }

    #[gpui::test]
    async fn buffer_item_query_suggestion_seeds_from_active_match(cx: &mut gpui::TestAppContext) {
        let (item, window_cx) =
            cx.add_window_view(|_window, cx| BufferSearchItem::new("foo bar foo baz foo", cx));
        let matches = vec![0..3, 8..11, 16..19];
        let suggestion = window_cx.update(|window, cx| {
            item.update(cx, |item, cx| {
                item.update_matches(&matches, Some(1), SearchToken::new(1), window, cx);
                item.query_suggestion(None, window, cx)
            })
        });
        assert_eq!(suggestion, "foo", "the active match's own text is suggested");
    }

    #[gpui::test]
    async fn buffer_item_active_match_index_wraps_by_direction(cx: &mut gpui::TestAppContext) {
        let (item, window_cx) = cx.add_window_view(|_window, cx| BufferSearchItem::new("a b c", cx));
        let matches = vec![0..1, 2..3, 4..5];
        let (next, prev) = window_cx.update(|window, cx| {
            item.update(cx, |item, cx| {
                item.update_matches(&matches, Some(2), SearchToken::new(1), window, cx);
                let next = item.active_match_index(
                    Direction::Next,
                    &matches,
                    SearchToken::new(1),
                    window,
                    cx,
                );
                let prev = item.active_match_index(
                    Direction::Prev,
                    &matches,
                    SearchToken::new(1),
                    window,
                    cx,
                );
                (next, prev)
            })
        });
        assert_eq!(next, Some(0), "next from the last wraps to the first");
        assert_eq!(prev, Some(1), "prev from the last steps back one");
    }

    #[gpui::test]
    async fn buffer_item_select_matches_records_the_selection(cx: &mut gpui::TestAppContext) {
        let (item, window_cx) =
            cx.add_window_view(|_window, cx| BufferSearchItem::new("foo foo", cx));
        let selected = vec![4..7];
        let state = window_cx.update(|window, cx| {
            item.update(cx, |item, cx| {
                item.select_matches(&selected, SearchToken::new(1), window, cx)
            });
            let item = item.read(cx);
            (item.matches().to_vec(), item.active_index(), item.cursor())
        });
        assert_eq!(state, (vec![4..7], Some(0), Some(4)));
    }

    #[gpui::test]
    async fn buffer_item_bridges_to_an_erased_searchable_handle(cx: &mut gpui::TestAppContext) {
        let (item, window_cx) =
            cx.add_window_view(|_window, cx| BufferSearchItem::new("foo bar foo baz foo", cx));
        let handle = window_cx
            .update(|_window, cx| item.read(cx).as_searchable(&item, cx))
            .expect("the adapter is searchable");
        let query: Arc<dyn SearchQuery> =
            Arc::new(ZedSearchQuery::text("foo", None, false, true).unwrap());
        let matches = window_cx
            .update(|window, cx| handle.find_matches(query, window, cx))
            .await;
        assert_eq!(matches.len(), 3, "find works through the erased handle");
        window_cx.update(|window, cx| {
            handle.update_matches(&matches, Some(0), SearchToken::new(1), window, cx);
            let ranges = item.read(cx).matches().to_vec();
            assert_eq!(
                ranges,
                vec![0..3, 8..11, 16..19],
                "the erased update_matches reaches the concrete ranges"
            );
        });
    }

    struct MockModel;

    impl WorkspaceModel for MockModel {
        fn roots(&self, _cx: &App) -> Vec<u64> {
            vec![1]
        }

        fn resolve_abs_path(
            &self,
            _abs_path: &std::path::Path,
            _cx: &App,
        ) -> Option<WorkspacePath> {
            None
        }
    }

    fn build_mock_workspace(
        cx: &mut gpui::TestAppContext,
    ) -> (Entity<Workspace>, &mut gpui::VisualTestContext) {
        cx.add_window_view(|window, cx| {
            let model: Box<dyn ModelHandle> = Box::new(cx.new(|_| MockModel));
            Workspace::new(Some(model), PaneConfig::default(), window, cx)
        })
    }

    #[gpui::test]
    async fn buffer_item_text_survives_serialize_and_restore(cx: &mut gpui::TestAppContext) {
        cx.update(|cx| register_buffer_search_item(cx));
        let (workspace, window_cx) = build_mock_workspace(cx);
        window_cx.update(|_window, cx| {
            workspace.update(cx, |workspace, _cx| workspace.set_database_id(WorkspaceId(1)))
        });
        let item = window_cx.new(|cx| BufferSearchItem::new("persisted body", cx));

        window_cx
            .update(|_window, cx| {
                workspace.update(cx, |workspace, cx| {
                    item.update(cx, |item, cx| {
                        item.serialize(workspace, 7, false, cx)
                            .expect("serialize returns a task")
                    })
                })
            })
            .await
            .unwrap();

        let restored = window_cx.update(|window, cx| {
            BufferSearchItem::deserialize(
                Box::new(cx.new(|_| MockModel)),
                workspace.downgrade(),
                WorkspaceId(1),
                7,
                window,
                cx,
            )
        });
        let restored = restored.await.expect("the item restores from the persisted map");
        let text = window_cx.update(|_window, cx| restored.read(cx).text().to_string());
        assert_eq!(text, "persisted body");
    }

    #[gpui::test]
    async fn cleanup_prunes_buffers_for_dead_items(cx: &mut gpui::TestAppContext) {
        // A distinct workspace id keeps this test's global-store pruning from
        // racing the restore test's entry.
        cx.update(|cx| register_buffer_search_item(cx));
        let (workspace, window_cx) = build_mock_workspace(cx);
        window_cx.update(|_window, cx| {
            workspace.update(cx, |workspace, _cx| workspace.set_database_id(WorkspaceId(2)))
        });
        let item = window_cx.new(|cx| BufferSearchItem::new("doomed body", cx));

        window_cx
            .update(|_window, cx| {
                workspace.update(cx, |workspace, cx| {
                    item.update(cx, |item, cx| {
                        item.serialize(workspace, 8, false, cx)
                            .expect("serialize returns a task")
                    })
                })
            })
            .await
            .unwrap();

        window_cx
            .update(|window, cx| BufferSearchItem::cleanup(WorkspaceId(2), Vec::new(), window, cx))
            .await
            .unwrap();

        window_cx
            .update(|window, cx| {
                BufferSearchItem::deserialize(
                    Box::new(cx.new(|_| MockModel)),
                    workspace.downgrade(),
                    WorkspaceId(2),
                    8,
                    window,
                    cx,
                )
            })
            .await
            .expect_err("the pruned item no longer restores");
    }

    #[gpui::test]
    async fn buffer_search_bar_finds_steps_and_replaces(cx: &mut gpui::TestAppContext) {
        let (bar, window_cx) = cx.add_window_view(|_window, cx| BufferSearchBar::new(cx));
        let item = window_cx.new(|cx| BufferSearchItem::new("foo bar foo baz foo", cx));
        let handle = window_cx.update(|_window, cx| {
            item.read(cx)
                .as_searchable(&item, cx)
                .expect("the adapter is searchable")
        });
        window_cx.update(|_window, cx| {
            bar.update(cx, |bar, _cx| bar.set_searchable(handle));
        });

        window_cx.update(|window, cx| {
            bar.update(cx, |bar, cx| {
                bar.set_query("foo".into(), Some("FOO".into()));
                bar.set_case_sensitive(true);
                bar.search(window, cx);
            });
        });
        window_cx.run_until_parked();

        let after_find = window_cx.update(|_window, cx| {
            let bar = bar.read(cx);
            (bar.match_count(), bar.active_index())
        });
        assert_eq!(after_find, (3, Some(0)), "find adopts three matches");

        window_cx.update(|window, cx| {
            bar.update(cx, |bar, cx| bar.activate_match(Direction::Next, window, cx));
        });
        let after_next = window_cx.update(|_window, cx| bar.read(cx).active_index());
        assert_eq!(after_next, Some(1), "next advances to the second match");

        window_cx.update(|window, cx| {
            bar.update(cx, |bar, cx| {
                bar.activate_match(Direction::Prev, window, cx);
                bar.activate_match(Direction::Prev, window, cx);
            });
        });
        let after_prev = window_cx.update(|_window, cx| bar.read(cx).active_index());
        assert_eq!(after_prev, Some(2), "prev wraps from the second to the last");

        window_cx.update(|window, cx| {
            bar.update(cx, |bar, cx| bar.replace_all(window, cx));
        });
        let item_text = window_cx.update(|_window, cx| item.read(cx).text().to_string());
        assert_eq!(item_text, "FOO bar FOO baz FOO");
        let after_replace = window_cx.update(|_window, cx| {
            let bar = bar.read(cx);
            (bar.match_count(), bar.active_index())
        });
        assert_eq!(after_replace, (0, None), "replace clears the stale result set");
    }

    #[gpui::test]
    async fn setup_search_bar_seam_installs_into_pane_toolbar(
        cx: &mut gpui::TestAppContext,
    ) {
        cx.update(|cx| init(cx));
        let (workspace, window_cx) = build_mock_workspace(cx);
        let item = window_cx.new(|cx| BufferSearchItem::new("foo bar foo baz foo", cx));
        window_cx.update(|window, cx| {
            workspace.update(cx, |workspace, cx| {
                workspace.add_item_to_active_pane(Box::new(item.clone()), None, true, window, cx)
            });
        });
        window_cx.run_until_parked();

        // The seam installs the assembly bar into the pane's toolbar. `Toolbar::add_item`
        // runs ToolbarItemView::set_active_pane_item, which must adopt the searchable
        // handle already on the active item and reveal the bar.
        let bar = window_cx.update(|window, cx| {
            let toolbar = workspace
                .read(cx)
                .active_pane()
                .read(cx)
                .toolbar()
                .clone();
            (cx.global::<PaneSearchBarCallbacks>().setup_search_bar)(&toolbar, window, cx);
            toolbar.read(cx).item_of_type::<BufferSearchBar>()
        });
        let bar = bar.expect("setup_search_bar added a BufferSearchBar to the toolbar");

        window_cx.update(|window, cx| {
            bar.update(cx, |bar, cx| {
                bar.set_query("foo".into(), None);
                bar.set_case_sensitive(true);
                bar.search(window, cx);
            });
        });
        window_cx.run_until_parked();

        let count = window_cx.update(|_window, cx| bar.read(cx).match_count());
        assert_eq!(
            count, 3,
            "the seam-installed bar adopted the active item's searchable handle"
        );
    }

    struct SearchActionHost {
        pane: Entity<Pane>,
        focus: FocusHandle,
    }

    impl Render for SearchActionHost {
        fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
            let focusable = div().id("search-focus").track_focus(&self.focus);
            register_pane_search_actions(div().flex_1().child(focusable), self.pane.clone())
        }
    }

    #[gpui::test]
    async fn search_actions_dispatch_through_wrap_div_seam(cx: &mut gpui::TestAppContext) {
        cx.update(|cx| init(cx));
        let (workspace, window_cx) = build_mock_workspace(cx);
        let item = window_cx.new(|cx| BufferSearchItem::new("foo bar foo baz foo", cx));
        window_cx.update(|window, cx| {
            workspace.update(cx, |workspace, cx| {
                workspace.add_item_to_active_pane(Box::new(item.clone()), None, true, window, cx)
            });
        });
        window_cx.run_until_parked();
        let pane = window_cx.update(|_window, cx| workspace.read(cx).active_pane().clone());
        window_cx.update(|window, cx| {
            let toolbar = pane.read(cx).toolbar().clone();
            (cx.global::<PaneSearchBarCallbacks>().setup_search_bar)(&toolbar, window, cx);
        });

        // All entity reads go through `pane` (an owned handle) with the shared App
        // context of whichever window is live, so the workspace window's context is
        // released before we open the host window.
        let read_flags = |cx: &mut gpui::VisualTestContext| {
            cx.update(|_window, cx| {
                let bar = pane
                    .read(cx)
                    .toolbar()
                    .read(cx)
                    .item_of_type::<BufferSearchBar>()
                    .expect("setup_search_bar installed a bar");
                let bar = bar.read(cx);
                (bar.is_case_sensitive(), bar.is_whole_word(), bar.is_regex())
            })
        };
        assert_eq!(read_flags(window_cx), (false, false, false));

        let (host, host_cx) = cx.add_window_view(|_window, cx| SearchActionHost {
            pane: pane.clone(),
            focus: cx.focus_handle(),
        });
        host_cx.run_until_parked();

        // Focusing a descendant of the wrapped div and dispatching the action
        // propagates to the seam's `on_action` handler, which routes to the bar.
        let focus = host_cx.update(|_window, cx| host.read(cx).focus.clone());
        host_cx.update(|window, cx| {
            window.focus(&focus, cx);
            window.dispatch_action(Box::new(ToggleCaseSensitive), cx);
        });
        host_cx.run_until_parked();
        assert_eq!(
            read_flags(host_cx),
            (true, false, false),
            "ToggleCaseSensitive routed to the bar"
        );

        let focus = host_cx.update(|_window, cx| host.read(cx).focus.clone());
        host_cx.update(|window, cx| {
            window.focus(&focus, cx);
            window.dispatch_action(Box::new(ToggleRegex), cx);
        });
        host_cx.run_until_parked();
        assert_eq!(
            read_flags(host_cx),
            (true, false, true),
            "ToggleRegex routed to the bar"
        );
    }

    #[test]
    fn settings_bridge_maps_nested_settings_into_a_flat_pane_config() {
        let store = MockSettingsStore {
            workspace: MockWorkspaceSettings {
                focus_follows_mouse: FocusFollowsMouse {
                    enabled: true,
                    debounce: std::time::Duration::from_millis(30),
                },
                bottom_dock_layout: BottomDockLayout::Full,
                zoomed_padding: false,
                resize_all_panels_in_dock: vec![DockPosition::Right],
                when_closing_with_no_tabs: CloseWindowWhenNoItems::CloseWindow,
                active_pane_modifiers: ActivePaneModifiers {
                    inactive_opacity: Some(0.5),
                    border_size: Some(2.0),
                },
            },
            items: MockItemSettings {
                activate_on_close: ActivateOnClose::Neighbour,
                autosave_should_save_on_close: true,
            },
            tab_bar: MockTabBarSettings {
                max_tabs: NonZeroUsize::new(9),
            },
            preview_tabs: MockPreviewTabsSettings { enabled: false },
        };
        let config = store.to_pane_config();
        assert!(!config.preview_tabs_enabled);
        assert_eq!(config.max_tabs, NonZeroUsize::new(9));
        assert_eq!(config.activate_on_close, ActivateOnClose::Neighbour);
        assert_eq!(
            config.close_window_when_no_items,
            CloseWindowWhenNoItems::CloseWindow
        );
        assert!(config.autosave_should_save_on_close);
        assert_eq!(config.inactive_pane_overlay_opacity, Some(0.5));
        assert_eq!(config.active_pane_border_size, Some(2.0));
        assert!(config.focus_follows_mouse.enabled);
        assert_eq!(
            config.focus_follows_mouse.debounce,
            std::time::Duration::from_millis(30)
        );
        assert_eq!(config.resize_all_panels_in_dock, vec![DockPosition::Right]);
        assert_eq!(config.bottom_dock_layout, BottomDockLayout::Full);
        assert!(!config.zoomed_padding);

        // The shipped default round-trips to core's own default, so wiring the
        // bridge into the running example is behavior-neutral.
        assert_eq!(
            MockSettingsStore::default().to_pane_config(),
            PaneConfig::default()
        );
    }

    #[gpui::test]
    async fn settings_bridge_applies_config_to_live_panes(cx: &mut gpui::TestAppContext) {
        let (workspace, window_cx) = build_mock_workspace(cx);
        let before = window_cx.update(|_window, cx| workspace.read(cx).config().clone());
        assert!(
            before.preview_tabs_enabled,
            "a fresh workspace starts on the neutral default"
        );

        let bridge = SettingsBridge::new(MockSettingsStore {
            preview_tabs: MockPreviewTabsSettings { enabled: false },
            items: MockItemSettings {
                activate_on_close: ActivateOnClose::Neighbour,
                autosave_should_save_on_close: false,
            },
            ..MockSettingsStore::default()
        });
        window_cx.update(|window, cx| {
            bridge.apply_to(&workspace, window, cx);
        });

        let after = window_cx.update(|_window, cx| {
            (
                workspace.read(cx).config().clone(),
                workspace.read(cx).active_pane().read(cx).config().clone(),
            )
        });
        assert!(
            !after.0.preview_tabs_enabled,
            "the workspace adopted the bridge's settings"
        );
        assert_eq!(after.0.activate_on_close, ActivateOnClose::Neighbour);
        assert!(
            !after.1.preview_tabs_enabled && after.1.activate_on_close == ActivateOnClose::Neighbour,
            "update_config fanned the settings into each live pane"
        );
    }

    #[gpui::test]
    async fn sign_in_runs_the_account_lifecycle_to_completion(cx: &mut gpui::TestAppContext) {
        let services = cx.new(|_cx| MockZedServices::new());
        assert_eq!(
            services.read_with(cx, |s, _| s.account().clone()),
            AccountState::SignedOut
        );

        let task = services.update(cx, |services, cx| services.sign_in("ada", cx));
        assert_eq!(
            services.read_with(cx, |s, _| s.account().clone()),
            AccountState::SigningIn,
            "the in-flight state is observable before the task resolves"
        );

        assert_eq!(
            task.await,
            AccountState::SignedIn {
                username: "ada".into()
            }
        );
        assert!(services.read_with(cx, |s, _| s.is_signed_in()));

        services.update(cx, |services, cx| services.sign_out(cx));
        assert!(!services.read_with(cx, |s, _| s.is_signed_in()));
    }

    #[gpui::test]
    async fn update_check_and_download_flow_reports_ready_to_install(
        cx: &mut gpui::TestAppContext,
    ) {
        let services = cx.new(|_cx| MockZedServices::new());
        // Downloading before any update was found is an error, not a silent no-op.
        let early = services.update(cx, |services, cx| services.download_update(cx));
        assert!(early.await.is_err());

        let found = services.update(cx, |services, cx| services.check_for_update("0.200.0", cx));
        assert_eq!(found.await, Some(SharedString::from("0.200.0")));
        assert!(
            !services
                .read_with(cx, |s, _| s.pending_update().unwrap().is_downloaded()),
            "a freshly found update is not yet downloaded"
        );

        let downloaded = services.update(cx, |services, cx| services.download_update(cx));
        assert_eq!(downloaded.await.unwrap(), SharedString::from("0.200.0"));
        assert!(
            services
                .read_with(cx, |s, _| s.pending_update().unwrap().is_downloaded()),
            "the update flips to ready-to-install"
        );
    }
}
