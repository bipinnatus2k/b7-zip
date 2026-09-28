//! Search & replace abstractions, ported from `searchable.rs`.
//!
//! Generalizations relative to the original:
//! - `project::search::SearchQuery` is replaced by the empty object-safe
//!   [`SearchQuery`] marker trait; the assembly layer implements it for its
//!   concrete query type (orphan rules require the impl to live outside core),
//!   and items downcast when they need query internals.
//! - `settings::SeedQuerySetting` becomes the neutral [`SeedQuery`] enum;
//!   the settings bridge maps between them.
//!
//! `Self::Match` erasure on the handle traits still relies on `any_vec` (same
//! as the original); the blanket impls below are the parity proof that the
//! dyn-erased match vector keeps working in a project-free core.

use std::any::Any;
use std::sync::Arc;

use any_vec::AnyVec;
use any_vec::element::ElementRef;
use gpui::{
    AnyWeakEntity, App, Context, Entity, EventEmitter, Subscription, Task, WeakEntity, Window,
};

use crate::item::{Item, ItemHandle, WeakItemHandle};

// Keyboard/UI actions for an active buffer search. Core defines these pure
// focus-action markers so the pane's search key context can bind them, while the
// assembly layer registers the handlers that drive a concrete search bar (see
// `workspace_zed::register_pane_search_actions`). Keeping the action *types*
// here — not their editor-specific handling — lets a theme-free core own the
// search skeleton.
gpui::actions!(
    buffer_search,
    [
        ToggleCaseSensitive,
        ToggleWholeWord,
        ToggleRegex,
        SelectNextMatch,
        SelectPrevMatch
    ]
);

#[derive(Copy, Clone, Debug, Default, PartialEq, Eq)]
pub struct SearchToken(u64);

impl SearchToken {
    pub fn new(value: u64) -> Self {
        Self(value)
    }

    pub fn value(&self) -> u64 {
        self.0
    }
}

#[derive(Debug, Clone)]
pub enum SearchEvent {
    MatchesInvalidated,
    ActiveMatchChanged,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum Direction {
    Prev,
    #[default]
    Next,
}

impl Direction {
    pub fn opposite(&self) -> Self {
        match self {
            Direction::Prev => Direction::Next,
            Direction::Next => Direction::Prev,
        }
    }
}

#[derive(Clone, Copy, Debug, Default)]
pub struct SearchOptions {
    pub case: bool,
    pub word: bool,
    pub regex: bool,
    /// Specifies whether the item supports search & replace.
    pub replacement: bool,
    pub selection: bool,
    pub select_all: bool,
    pub find_in_results: bool,
}

/// Neutral mirror of `settings_content::SeedQuerySetting`; the settings
/// interface layer maps between the two.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum SeedQuery {
    /// Always populate the search query with the word under the cursor.
    Always,
    /// Only populate the search query when there is text selected.
    Selection,
    /// Never populate the search query
    #[default]
    Never,
}

// Whether to always select the current selection (even if empty)
// or to use the default (restoring the previous search ranges if some,
// otherwise using the whole file).
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub enum FilteredSearchRange {
    Selection,
    #[default]
    Default,
}

/// Opaque search query. The original used the concrete
/// `project::search::SearchQuery`; core only requires a sendable,
/// downcastable token so the query dialect stays swappable.
pub trait SearchQuery: Any + Send + Sync {
    fn as_any(&self) -> &dyn Any;
}

pub trait SearchableItem: Item + EventEmitter<SearchEvent> {
    type Match: Any + Sync + Send + Clone;

    fn supported_options(&self) -> SearchOptions {
        SearchOptions {
            case: true,
            word: true,
            regex: true,
            replacement: true,
            selection: true,
            select_all: true,
            find_in_results: false,
        }
    }

    fn search_bar_visibility_changed(
        &mut self,
        _visible: bool,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) {
    }

    fn has_filtered_search_ranges(&mut self) -> bool {
        self.supported_options().selection
    }

    fn toggle_filtered_search_ranges(
        &mut self,
        _enabled: Option<FilteredSearchRange>,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) {
    }

    fn get_matches(&self, _window: &mut Window, _: &mut App) -> (Vec<Self::Match>, SearchToken) {
        (Vec::new(), SearchToken::default())
    }
    fn clear_matches(&mut self, window: &mut Window, cx: &mut Context<Self>);
    fn update_matches(
        &mut self,
        matches: &[Self::Match],
        active_match_index: Option<usize>,
        token: SearchToken,
        window: &mut Window,
        cx: &mut Context<Self>,
    );
    fn query_suggestion(
        &mut self,
        seed_query_override: Option<SeedQuery>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> String;
    fn activate_match(
        &mut self,
        index: usize,
        matches: &[Self::Match],
        token: SearchToken,
        window: &mut Window,
        cx: &mut Context<Self>,
    );
    fn select_matches(
        &mut self,
        matches: &[Self::Match],
        token: SearchToken,
        window: &mut Window,
        cx: &mut Context<Self>,
    );
    fn replace(
        &mut self,
        _: &Self::Match,
        _: &dyn SearchQuery,
        _token: SearchToken,
        _window: &mut Window,
        _: &mut Context<Self>,
    );
    fn replace_all(
        &mut self,
        matches: &mut dyn Iterator<Item = &Self::Match>,
        query: &dyn SearchQuery,
        token: SearchToken,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        for item in matches {
            self.replace(item, query, token, window, cx);
        }
    }
    fn match_index_for_direction(
        &mut self,
        matches: &[Self::Match],
        current_index: usize,
        direction: Direction,
        count: usize,
        _token: SearchToken,
        _window: &mut Window,
        _: &mut Context<Self>,
    ) -> usize {
        match direction {
            Direction::Prev => {
                let count = count % matches.len();
                if current_index >= count {
                    current_index - count
                } else {
                    matches.len() - (count - current_index)
                }
            }
            Direction::Next => (current_index + count) % matches.len(),
        }
    }
    fn find_matches(
        &mut self,
        query: Arc<dyn SearchQuery>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Task<Vec<Self::Match>>;

    fn find_matches_with_token(
        &mut self,
        query: Arc<dyn SearchQuery>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Task<(Vec<Self::Match>, SearchToken)> {
        let matches = self.find_matches(query, window, cx);
        cx.spawn(async move |_, _| (matches.await, SearchToken::default()))
    }

    fn active_match_index(
        &mut self,
        direction: Direction,
        matches: &[Self::Match],
        token: SearchToken,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<usize>;
    fn set_search_is_case_sensitive(&mut self, _: Option<bool>, _: &mut Context<Self>) {}
}

pub trait SearchableItemHandle: ItemHandle {
    fn downgrade(&self) -> Box<dyn WeakSearchableItemHandle>;
    fn boxed_clone(&self) -> Box<dyn SearchableItemHandle>;
    fn supported_options(&self, cx: &App) -> SearchOptions;
    fn subscribe_to_search_events(
        &self,
        window: &mut Window,
        cx: &mut App,
        handler: Box<dyn Fn(&SearchEvent, &mut Window, &mut App) + Send>,
    ) -> Subscription;
    fn clear_matches(&self, window: &mut Window, cx: &mut App);
    fn update_matches(
        &self,
        matches: &AnyVec<dyn Send>,
        active_match_index: Option<usize>,
        token: SearchToken,
        window: &mut Window,
        cx: &mut App,
    );
    fn query_suggestion(
        &self,
        seed_query_override: Option<SeedQuery>,
        window: &mut Window,
        cx: &mut App,
    ) -> String;
    fn activate_match(
        &self,
        index: usize,
        matches: &AnyVec<dyn Send>,
        token: SearchToken,
        window: &mut Window,
        cx: &mut App,
    );
    fn select_matches(
        &self,
        matches: &AnyVec<dyn Send>,
        token: SearchToken,
        window: &mut Window,
        cx: &mut App,
    );
    fn replace(
        &self,
        mat: ElementRef<'_, dyn Send>,
        query: &dyn SearchQuery,
        token: SearchToken,
        window: &mut Window,
        cx: &mut App,
    );
    fn replace_all(
        &self,
        matches: &mut dyn Iterator<Item = ElementRef<'_, dyn Send>>,
        query: &dyn SearchQuery,
        token: SearchToken,
        window: &mut Window,
        cx: &mut App,
    );
    fn match_index_for_direction(
        &self,
        matches: &AnyVec<dyn Send>,
        current_index: usize,
        direction: Direction,
        count: usize,
        token: SearchToken,
        window: &mut Window,
        cx: &mut App,
    ) -> usize;
    fn find_matches(
        &self,
        query: Arc<dyn SearchQuery>,
        window: &mut Window,
        cx: &mut App,
    ) -> Task<AnyVec<dyn Send>>;
    fn find_matches_with_token(
        &self,
        query: Arc<dyn SearchQuery>,
        window: &mut Window,
        cx: &mut App,
    ) -> Task<(AnyVec<dyn Send>, SearchToken)>;
    fn active_match_index(
        &self,
        direction: Direction,
        matches: &AnyVec<dyn Send>,
        token: SearchToken,
        window: &mut Window,
        cx: &mut App,
    ) -> Option<usize>;
    fn search_bar_visibility_changed(&self, visible: bool, window: &mut Window, cx: &mut App);

    fn toggle_filtered_search_ranges(
        &mut self,
        enabled: Option<FilteredSearchRange>,
        window: &mut Window,
        cx: &mut App,
    );

    fn set_search_is_case_sensitive(&self, is_case_sensitive: Option<bool>, cx: &mut App);
}

impl<T: SearchableItem> SearchableItemHandle for Entity<T> {
    fn downgrade(&self) -> Box<dyn WeakSearchableItemHandle> {
        Box::new(self.downgrade())
    }

    fn boxed_clone(&self) -> Box<dyn SearchableItemHandle> {
        Box::new(self.clone())
    }

    fn supported_options(&self, cx: &App) -> SearchOptions {
        self.read(cx).supported_options()
    }

    fn subscribe_to_search_events(
        &self,
        window: &mut Window,
        cx: &mut App,
        handler: Box<dyn Fn(&SearchEvent, &mut Window, &mut App) + Send>,
    ) -> Subscription {
        window.subscribe(self, cx, move |_, event: &SearchEvent, window, cx| {
            handler(event, window, cx)
        })
    }

    fn clear_matches(&self, window: &mut Window, cx: &mut App) {
        self.update(cx, |this, cx| this.clear_matches(window, cx));
    }

    fn update_matches(
        &self,
        matches: &AnyVec<dyn Send>,
        active_match_index: Option<usize>,
        token: SearchToken,
        window: &mut Window,
        cx: &mut App,
    ) {
        let matches = downcast_matches(matches);
        self.update(cx, |this, cx| {
            this.update_matches(matches, active_match_index, token, window, cx)
        });
    }

    fn query_suggestion(
        &self,
        seed_query_override: Option<SeedQuery>,
        window: &mut Window,
        cx: &mut App,
    ) -> String {
        self.update(cx, |this, cx| {
            this.query_suggestion(seed_query_override, window, cx)
        })
    }

    fn activate_match(
        &self,
        index: usize,
        matches: &AnyVec<dyn Send>,
        token: SearchToken,
        window: &mut Window,
        cx: &mut App,
    ) {
        let matches = downcast_matches(matches);
        self.update(cx, |this, cx| {
            this.activate_match(index, matches, token, window, cx)
        });
    }

    fn select_matches(
        &self,
        matches: &AnyVec<dyn Send>,
        token: SearchToken,
        window: &mut Window,
        cx: &mut App,
    ) {
        let matches = downcast_matches(matches);
        self.update(cx, |this, cx| {
            this.select_matches(matches, token, window, cx)
        });
    }

    fn match_index_for_direction(
        &self,
        matches: &AnyVec<dyn Send>,
        current_index: usize,
        direction: Direction,
        count: usize,
        token: SearchToken,
        window: &mut Window,
        cx: &mut App,
    ) -> usize {
        let matches = downcast_matches(matches);
        self.update(cx, |this, cx| {
            this.match_index_for_direction(
                matches,
                current_index,
                direction,
                count,
                token,
                window,
                cx,
            )
        })
    }

    fn find_matches(
        &self,
        query: Arc<dyn SearchQuery>,
        window: &mut Window,
        cx: &mut App,
    ) -> Task<AnyVec<dyn Send>> {
        let matches = self.update(cx, |this, cx| this.find_matches(query, window, cx));
        window.spawn(cx, async |_| {
            let matches = matches.await;
            erase_matches(matches)
        })
    }

    fn find_matches_with_token(
        &self,
        query: Arc<dyn SearchQuery>,
        window: &mut Window,
        cx: &mut App,
    ) -> Task<(AnyVec<dyn Send>, SearchToken)> {
        let matches_with_token = self.update(cx, |this, cx| {
            this.find_matches_with_token(query, window, cx)
        });
        window.spawn(cx, async |_| {
            let (matches, token) = matches_with_token.await;
            (erase_matches(matches), token)
        })
    }

    fn active_match_index(
        &self,
        direction: Direction,
        matches: &AnyVec<dyn Send>,
        token: SearchToken,
        window: &mut Window,
        cx: &mut App,
    ) -> Option<usize> {
        let matches = downcast_matches(matches);
        self.update(cx, |this, cx| {
            this.active_match_index(direction, matches, token, window, cx)
        })
    }

    fn replace(
        &self,
        mat: ElementRef<'_, dyn Send>,
        query: &dyn SearchQuery,
        token: SearchToken,
        window: &mut Window,
        cx: &mut App,
    ) {
        let mat = mat
            .downcast_ref::<T::Match>()
            .expect("match elements are erased by this same handle from Vec<T::Match>");
        self.update(cx, |this, cx| this.replace(mat, query, token, window, cx))
    }

    fn replace_all(
        &self,
        matches: &mut dyn Iterator<Item = ElementRef<'_, dyn Send>>,
        query: &dyn SearchQuery,
        token: SearchToken,
        window: &mut Window,
        cx: &mut App,
    ) {
        self.update(cx, |this, cx| {
            this.replace_all(
                &mut matches.map(|m| {
                    m.downcast_ref::<T::Match>()
                        .expect("match elements are erased by this same handle from Vec<T::Match>")
                }),
                query,
                token,
                window,
                cx,
            );
        })
    }

    fn search_bar_visibility_changed(&self, visible: bool, window: &mut Window, cx: &mut App) {
        self.update(cx, |this, cx| {
            this.search_bar_visibility_changed(visible, window, cx)
        });
    }

    fn toggle_filtered_search_ranges(
        &mut self,
        enabled: Option<FilteredSearchRange>,
        window: &mut Window,
        cx: &mut App,
    ) {
        self.update(cx, |this, cx| {
            this.toggle_filtered_search_ranges(enabled, window, cx)
        });
    }

    fn set_search_is_case_sensitive(&self, enabled: Option<bool>, cx: &mut App) {
        self.update(cx, |this, cx| {
            this.set_search_is_case_sensitive(enabled, cx)
        });
    }
}

fn downcast_matches<T: Send + Sync + 'static>(matches: &AnyVec<dyn Send>) -> &[T] {
    matches
        .downcast_ref::<T>()
        .expect("match vectors are erased by this same handle from Vec<T::Match>")
        .as_slice()
}

fn erase_matches<T: Clone + Send + Sync + 'static>(matches: Vec<T>) -> AnyVec<dyn Send> {
    let mut any_matches = AnyVec::with_capacity::<T>(matches.len());
    {
        let mut any_matches = any_matches
            .downcast_mut::<T>()
            .expect("freshly sized AnyVec holds elements of T");
        for mat in matches {
            any_matches.push(mat);
        }
    }
    any_matches
}

impl PartialEq for Box<dyn SearchableItemHandle> {
    fn eq(&self, other: &Self) -> bool {
        self.item_id() == other.item_id()
    }
}

impl Eq for Box<dyn SearchableItemHandle> {}

pub trait WeakSearchableItemHandle: WeakItemHandle {
    fn upgrade(&self, cx: &App) -> Option<Box<dyn SearchableItemHandle>>;

    fn into_any(self) -> AnyWeakEntity;
}

impl<T: SearchableItem> WeakSearchableItemHandle for WeakEntity<T> {
    fn upgrade(&self, _cx: &App) -> Option<Box<dyn SearchableItemHandle>> {
        Some(Box::new(self.upgrade()?))
    }

    fn into_any(self) -> AnyWeakEntity {
        self.into()
    }
}

impl PartialEq for Box<dyn WeakSearchableItemHandle> {
    fn eq(&self, other: &Self) -> bool {
        self.item_id() == other.item_id()
    }
}

impl Eq for Box<dyn WeakSearchableItemHandle> {}

impl std::hash::Hash for Box<dyn WeakSearchableItemHandle> {
    fn hash<H: std::hash::Hasher>(&self, state: &mut H) {
        self.item_id().hash(state);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ModelHandle;
    use crate::item::ItemEvent;
    use gpui::{FocusHandle, Focusable, IntoElement, Render, SharedString, TestAppContext, div};

    struct ToyQuery(String);
    impl SearchQuery for ToyQuery {
        fn as_any(&self) -> &dyn Any {
            self
        }
    }

    struct ToySearchItem {
        focus_handle: FocusHandle,
        matches: Vec<usize>,
        active: Option<usize>,
        token: SearchToken,
        replaced: Vec<(usize, String)>,
    }

    impl Focusable for ToySearchItem {
        fn focus_handle(&self, _cx: &App) -> FocusHandle {
            self.focus_handle.clone()
        }
    }

    impl EventEmitter<ItemEvent> for ToySearchItem {}
    impl EventEmitter<SearchEvent> for ToySearchItem {}

    impl Render for ToySearchItem {
        fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
            div()
        }
    }

    impl Item for ToySearchItem {
        type Event = ItemEvent;

        fn tab_content_text(&self, _detail: usize, _cx: &App) -> SharedString {
            "toy-search".into()
        }

        fn to_item_events(event: &Self::Event, f: &mut dyn FnMut(ItemEvent)) {
            f(event.clone());
        }

        fn save(
            &mut self,
            _model: Box<dyn ModelHandle>,
            _options: crate::item::SaveOptions,
            _window: &mut Window,
            _cx: &mut Context<Self>,
        ) -> Task<anyhow::Result<()>> {
            Task::ready(Ok(()))
        }

        fn save_as(
            &mut self,
            _model: Box<dyn ModelHandle>,
            _path: crate::WorkspacePath,
            _window: &mut Window,
            _cx: &mut Context<Self>,
        ) -> Task<anyhow::Result<()>> {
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

    impl SearchableItem for ToySearchItem {
        type Match = usize;

        fn clear_matches(&mut self, _window: &mut Window, _cx: &mut Context<Self>) {
            self.matches.clear();
            self.active = None;
        }

        fn update_matches(
            &mut self,
            matches: &[Self::Match],
            active_match_index: Option<usize>,
            token: SearchToken,
            _window: &mut Window,
            _cx: &mut Context<Self>,
        ) {
            self.matches = matches.to_vec();
            self.active = active_match_index;
            self.token = token;
        }

        fn query_suggestion(
            &mut self,
            seed_query_override: Option<SeedQuery>,
            _window: &mut Window,
            _cx: &mut Context<Self>,
        ) -> String {
            format!("{:?}", seed_query_override.unwrap_or_default())
        }

        fn activate_match(
            &mut self,
            index: usize,
            _matches: &[Self::Match],
            _token: SearchToken,
            _window: &mut Window,
            _cx: &mut Context<Self>,
        ) {
            self.active = Some(index);
        }

        fn select_matches(
            &mut self,
            _matches: &[Self::Match],
            _token: SearchToken,
            _window: &mut Window,
            _cx: &mut Context<Self>,
        ) {
        }

        fn replace(
            &mut self,
            mat: &Self::Match,
            query: &dyn SearchQuery,
            _token: SearchToken,
            _window: &mut Window,
            _cx: &mut Context<Self>,
        ) {
            let query = query
                .as_any()
                .downcast_ref::<ToyQuery>()
                .expect("toy handle only carries ToyQuery");
            self.replaced.push((*mat, query.0.clone()));
        }

        fn find_matches(
            &mut self,
            _query: Arc<dyn SearchQuery>,
            _window: &mut Window,
            _cx: &mut Context<Self>,
        ) -> Task<Vec<Self::Match>> {
            Task::ready(vec![10, 20])
        }

        fn active_match_index(
            &mut self,
            _direction: Direction,
            _matches: &[Self::Match],
            _token: SearchToken,
            _window: &mut Window,
            _cx: &mut Context<Self>,
        ) -> Option<usize> {
            Some(0)
        }
    }

    #[gpui::test]
    async fn searchable_handle_erases_matches_through_anyvec(cx: &mut TestAppContext) {
        let (item, window_cx) = cx.add_window_view(|_window, cx| ToySearchItem {
            focus_handle: cx.focus_handle(),
            matches: Vec::new(),
            active: None,
            token: SearchToken::default(),
            replaced: Vec::new(),
        });
        let handle: Box<dyn SearchableItemHandle> = Box::new(item.clone());
        let query: Arc<dyn SearchQuery> = Arc::new(ToyQuery("rep".into()));

        let task = window_cx.update(|window, cx| handle.find_matches(query.clone(), window, cx));
        let erased = task.await;
        assert_eq!(erased.len(), 2);

        let task = window_cx.update(|window, cx| {
            handle.update_matches(&erased, Some(1), SearchToken::new(5), window, cx);
            handle.activate_match(0, &erased, SearchToken::new(6), window, cx);
            let next = handle.match_index_for_direction(
                &erased,
                0,
                Direction::Next,
                1,
                SearchToken::new(0),
                window,
                cx,
            );
            let prev = handle.match_index_for_direction(
                &erased,
                0,
                Direction::Prev,
                1,
                SearchToken::new(0),
                window,
                cx,
            );
            let active = handle.active_match_index(
                Direction::Next,
                &erased,
                SearchToken::new(0),
                window,
                cx,
            );
            assert_eq!(next, 1);
            assert_eq!(prev, 1);
            assert_eq!(active, Some(0));
            let suggestion = handle.query_suggestion(Some(SeedQuery::Selection), window, cx);
            assert_eq!(suggestion, "Selection");
            handle.replace_all(
                &mut erased.iter(),
                query.as_ref(),
                SearchToken::new(7),
                window,
                cx,
            );
            handle.find_matches_with_token(query.clone(), window, cx)
        });
        let (token_matches, _token) = task.await;
        assert_eq!(token_matches.len(), 2);

        item.read_with(cx, |item, _cx| {
            assert_eq!(item.matches, vec![10, 20]);
            assert_eq!(item.active, Some(0));
            assert_eq!(item.token.value(), 5);
            assert_eq!(item.replaced, vec![(10, "rep".into()), (20, "rep".into())]);
        });
    }

    #[gpui::test]
    async fn item_handle_bridges_to_searchable_handle(cx: &mut TestAppContext) {
        let (item, window_cx) = cx.add_window_view(|_window, cx| ToySearchItem {
            focus_handle: cx.focus_handle(),
            matches: Vec::new(),
            active: None,
            token: SearchToken::default(),
            replaced: Vec::new(),
        });
        let erased: Box<dyn ItemHandle> = Box::new(item.clone());

        let searchable = window_cx
            .update(|_window, cx| erased.to_searchable_item_handle(cx))
            .expect("a searchable item bridges to a SearchableItemHandle");
        let query: Arc<dyn SearchQuery> = Arc::new(ToyQuery("x".into()));

        let task =
            window_cx.update(|window, cx| searchable.find_matches(query.clone(), window, cx));
        let matches = task.await;
        assert_eq!(matches.len(), 2);

        window_cx.update(|window, cx| {
            searchable.update_matches(&matches, Some(1), SearchToken::new(3), window, cx);
        });
        item.read_with(cx, |item, _cx| {
            assert_eq!(item.matches, vec![10, 20]);
            assert_eq!(item.active, Some(1));
            assert_eq!(item.token.value(), 3);
        });
    }

    #[gpui::test]
    fn default_replace_all_loops_over_matches(cx: &mut TestAppContext) {
        let (item, window_cx) = cx.add_window_view(|_window, cx| ToySearchItem {
            focus_handle: cx.focus_handle(),
            matches: Vec::new(),
            active: None,
            token: SearchToken::default(),
            replaced: Vec::new(),
        });
        let query = ToyQuery("loop".into());
        item.update_in(window_cx, |item, window, cx| {
            item.replace_all(
                &mut [1usize, 2, 3].iter(),
                &query,
                SearchToken::default(),
                window,
                cx,
            );
        });
        item.read_with(cx, |item, _cx| {
            assert_eq!(
                item.replaced,
                vec![(1, "loop".into()), (2, "loop".into()), (3, "loop".into())]
            );
        });
    }
}
