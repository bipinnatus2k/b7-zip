//! Item navigation history, ported from `pane.rs`.
//!
//! Two generalizations relative to the original:
//! - `NavHistoryState::pane: WeakEntity<Pane>` is replaced by an opaque
//!   `update_hook`. The only thing history did with the pane was defer a
//!   `Pane::history_updated` call; `Pane` (which lands in a later step) sets
//!   the hook, so the history machinery itself stays pane-agnostic.
//! - `paths_by_item` stores [`WorkspacePath`] instead of `ProjectPath`.

use std::any::Any;
use std::collections::{HashMap, VecDeque};
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use gpui::{App, EntityId};
use parking_lot::Mutex;

use crate::item::WeakItemHandle;
use crate::path::WorkspacePath;

const MAX_NAVIGATION_HISTORY_LEN: usize = 1024;

#[derive(Debug, Default, Copy, Clone)]
pub enum NavigationMode {
    #[default]
    Normal,
    GoingBack,
    GoingForward,
    ClosingItem,
    ReopeningClosedItem,
    Disabled,
}

#[derive(Debug, Default, Copy, Clone)]
pub enum TagNavigationMode {
    #[default]
    Older,
    Newer,
}

#[derive(Clone)]
pub struct NavigationEntry {
    pub item: Arc<dyn WeakItemHandle>,
    pub data: Option<Arc<dyn Any + Send + Sync>>,
    pub timestamp: usize,
    pub is_preview: bool,
    /// Row position for Neovim-style deduplication. When set, entries with the
    /// same item and row are considered duplicates and deduplicated.
    pub row: Option<u32>,
}

#[derive(Clone)]
pub struct TagStackEntry {
    pub origin: NavigationEntry,
    pub target: NavigationEntry,
}

pub struct ActivationHistoryEntry {
    pub entity_id: EntityId,
    pub timestamp: usize,
}

#[derive(Clone)]
pub struct NavHistory(Arc<Mutex<NavHistoryState>>);

#[derive(Clone)]
pub(crate) struct NavHistoryState {
    mode: NavigationMode,
    backward_stack: VecDeque<NavigationEntry>,
    forward_stack: VecDeque<NavigationEntry>,
    closed_stack: VecDeque<NavigationEntry>,
    tag_stack: VecDeque<TagStackEntry>,
    tag_stack_pos: usize,
    paths_by_item: HashMap<EntityId, (WorkspacePath, Option<PathBuf>)>,
    update_hook: Option<Arc<dyn Fn(&mut App) + Send + Sync>>,
    next_timestamp: Arc<AtomicUsize>,
    preview_item_id: Option<EntityId>,
}

#[derive(Clone)]
pub struct ItemNavHistory {
    history: NavHistory,
    item: Arc<dyn WeakItemHandle>,
}

impl NavHistory {
    pub fn new(next_timestamp: Arc<AtomicUsize>) -> Self {
        Self(Arc::new(Mutex::new(NavHistoryState {
            mode: NavigationMode::Normal,
            backward_stack: Default::default(),
            forward_stack: Default::default(),
            closed_stack: Default::default(),
            tag_stack: Default::default(),
            tag_stack_pos: 0,
            paths_by_item: Default::default(),
            update_hook: None,
            next_timestamp,
            preview_item_id: None,
        })))
    }

    #[cfg(test)]
    pub(crate) fn lock(&self) -> parking_lot::MutexGuard<'_, NavHistoryState> {
        self.0.lock()
    }

    pub fn for_each_entry(
        &self,
        cx: &App,
        f: &mut dyn FnMut(&NavigationEntry, (WorkspacePath, Option<PathBuf>)),
    ) {
        let borrowed_history = self.0.lock();
        borrowed_history
            .forward_stack
            .iter()
            .chain(borrowed_history.backward_stack.iter())
            .chain(borrowed_history.closed_stack.iter())
            .for_each(|entry| {
                if let Some(path_and_abs) =
                    borrowed_history.paths_by_item.get(&entry.item.item_id())
                {
                    f(entry, path_and_abs.clone());
                } else if let Some(item) = entry.item.upgrade_to_item_handle()
                    && let Some(path) = item.workspace_path(cx)
                {
                    f(entry, (path, None));
                }
            });
    }

    pub fn set_mode(&mut self, mode: NavigationMode) {
        self.0.lock().mode = mode;
    }

    /// Ported from `Pane::fork_nav_history`: a deep copy of the current
    /// state, used when a split clones a pane and both share the history
    /// lineage from this point.
    pub fn fork(&self) -> NavHistory {
        NavHistory(Arc::new(Mutex::new(self.0.lock().clone())))
    }

    pub fn mode(&self) -> NavigationMode {
        self.0.lock().mode
    }

    pub fn disable(&mut self) {
        self.0.lock().mode = NavigationMode::Disabled;
    }

    pub fn enable(&mut self) {
        self.0.lock().mode = NavigationMode::Normal;
    }

    pub fn set_update_hook(&mut self, hook: Arc<dyn Fn(&mut App) + Send + Sync>) {
        self.0.lock().update_hook = Some(hook);
    }

    pub fn set_preview_item(&mut self, item_id: Option<EntityId>) {
        self.0.lock().preview_item_id = item_id;
    }

    pub fn clear(&mut self, cx: &mut App) {
        let mut state = self.0.lock();

        if state.backward_stack.is_empty()
            && state.forward_stack.is_empty()
            && state.closed_stack.is_empty()
            && state.paths_by_item.is_empty()
            && state.tag_stack.is_empty()
        {
            return;
        }

        state.mode = NavigationMode::Normal;
        state.backward_stack.clear();
        state.forward_stack.clear();
        state.closed_stack.clear();
        state.paths_by_item.clear();
        state.tag_stack.clear();
        state.tag_stack_pos = 0;
        state.did_update(cx);
    }

    pub fn pop(&mut self, mode: NavigationMode, cx: &mut App) -> Option<NavigationEntry> {
        let mut state = self.0.lock();
        let entry = match mode {
            NavigationMode::Normal | NavigationMode::Disabled | NavigationMode::ClosingItem => {
                return None;
            }
            NavigationMode::GoingBack => &mut state.backward_stack,
            NavigationMode::GoingForward => &mut state.forward_stack,
            NavigationMode::ReopeningClosedItem => &mut state.closed_stack,
        }
        .pop_back();
        if entry.is_some() {
            state.did_update(cx);
        }
        entry
    }

    pub fn can_navigate_backward(&self) -> bool {
        !self.0.lock().backward_stack.is_empty()
    }

    pub fn can_navigate_forward(&self) -> bool {
        !self.0.lock().forward_stack.is_empty()
    }

    pub fn push<D: 'static + Any + Send + Sync>(
        &mut self,
        data: Option<D>,
        item: Arc<dyn WeakItemHandle>,
        is_preview: bool,
        row: Option<u32>,
        cx: &mut App,
    ) {
        let state = &mut *self.0.lock();
        let new_item_id = item.item_id();

        let is_same_location =
            |entry: &NavigationEntry| entry.item.item_id() == new_item_id && entry.row == row;

        match state.mode {
            NavigationMode::Disabled => {}
            NavigationMode::Normal | NavigationMode::ReopeningClosedItem => {
                state
                    .backward_stack
                    .retain(|entry| !is_same_location(entry));

                if state.backward_stack.len() >= MAX_NAVIGATION_HISTORY_LEN {
                    state.backward_stack.pop_front();
                }
                state.backward_stack.push_back(NavigationEntry {
                    item,
                    data: data.map(|data| Arc::new(data) as Arc<dyn Any + Send + Sync>),
                    timestamp: state.next_timestamp.fetch_add(1, Ordering::SeqCst),
                    is_preview,
                    row,
                });
                state.forward_stack.clear();
            }
            NavigationMode::GoingBack => {
                state.forward_stack.retain(|entry| !is_same_location(entry));

                if state.forward_stack.len() >= MAX_NAVIGATION_HISTORY_LEN {
                    state.forward_stack.pop_front();
                }
                state.forward_stack.push_back(NavigationEntry {
                    item,
                    data: data.map(|data| Arc::new(data) as Arc<dyn Any + Send + Sync>),
                    timestamp: state.next_timestamp.fetch_add(1, Ordering::SeqCst),
                    is_preview,
                    row,
                });
            }
            NavigationMode::GoingForward => {
                state
                    .backward_stack
                    .retain(|entry| !is_same_location(entry));

                if state.backward_stack.len() >= MAX_NAVIGATION_HISTORY_LEN {
                    state.backward_stack.pop_front();
                }
                state.backward_stack.push_back(NavigationEntry {
                    item,
                    data: data.map(|data| Arc::new(data) as Arc<dyn Any + Send + Sync>),
                    timestamp: state.next_timestamp.fetch_add(1, Ordering::SeqCst),
                    is_preview,
                    row,
                });
            }
            NavigationMode::ClosingItem if is_preview => return,
            NavigationMode::ClosingItem => {
                if state.closed_stack.len() >= MAX_NAVIGATION_HISTORY_LEN {
                    state.closed_stack.pop_front();
                }
                state.closed_stack.push_back(NavigationEntry {
                    item,
                    data: data.map(|data| Arc::new(data) as Arc<dyn Any + Send + Sync>),
                    timestamp: state.next_timestamp.fetch_add(1, Ordering::SeqCst),
                    is_preview,
                    row,
                });
            }
        }
        state.did_update(cx);
    }

    pub fn remove_item(&mut self, item_id: EntityId) {
        let mut state = self.0.lock();
        state.paths_by_item.remove(&item_id);
        state
            .backward_stack
            .retain(|entry| entry.item.item_id() != item_id);
        state
            .forward_stack
            .retain(|entry| entry.item.item_id() != item_id);
        state
            .closed_stack
            .retain(|entry| entry.item.item_id() != item_id);
        state.tag_stack.retain(|entry| {
            entry.origin.item.item_id() != item_id && entry.target.item.item_id() != item_id
        });
    }

    pub fn rename_item(
        &mut self,
        item_id: EntityId,
        workspace_path: WorkspacePath,
        abs_path: Option<PathBuf>,
    ) {
        let mut state = self.0.lock();
        if let Some(path_for_item) = state.paths_by_item.get_mut(&item_id) {
            path_for_item.0 = workspace_path;
            path_for_item.1 = abs_path;
        }
    }

    pub fn path_for_item(&self, item_id: EntityId) -> Option<(WorkspacePath, Option<PathBuf>)> {
        self.0.lock().paths_by_item.get(&item_id).cloned()
    }

    pub fn insert_path_for_item(
        &mut self,
        item_id: EntityId,
        workspace_path: WorkspacePath,
        abs_path: Option<PathBuf>,
    ) {
        self.0
            .lock()
            .paths_by_item
            .insert(item_id, (workspace_path, abs_path));
    }

    pub fn push_tag(&mut self, origin: NavigationEntry, target: NavigationEntry) {
        let mut state = self.0.lock();
        let truncate_to = state.tag_stack_pos;
        state.tag_stack.truncate(truncate_to);
        state.tag_stack.push_back(TagStackEntry { origin, target });
        state.tag_stack_pos = state.tag_stack.len();
    }

    pub fn pop_tag(&mut self, mode: TagNavigationMode) -> Option<NavigationEntry> {
        let mut state = self.0.lock();
        match mode {
            TagNavigationMode::Older => {
                if state.tag_stack_pos > 0 {
                    state.tag_stack_pos -= 1;
                    state
                        .tag_stack
                        .get(state.tag_stack_pos)
                        .map(|e| e.origin.clone())
                } else {
                    None
                }
            }
            TagNavigationMode::Newer => {
                let entry = state
                    .tag_stack
                    .get(state.tag_stack_pos)
                    .map(|e| e.target.clone());
                if state.tag_stack_pos < state.tag_stack.len() {
                    state.tag_stack_pos += 1;
                }
                entry
            }
        }
    }
}

impl NavHistoryState {
    pub(crate) fn did_update(&self, cx: &mut App) {
        if let Some(hook) = self.update_hook.clone() {
            cx.defer(move |cx| hook(cx));
        }
    }
}

impl ItemNavHistory {
    pub fn new(history: NavHistory, item: Arc<dyn WeakItemHandle>) -> Self {
        Self { history, item }
    }

    pub fn history(&self) -> NavHistory {
        self.history.clone()
    }

    pub fn is_preview_item(&self) -> bool {
        self.history.0.lock().preview_item_id == Some(self.item.item_id())
    }

    pub fn push<D: 'static + Any + Send + Sync>(
        &mut self,
        data: Option<D>,
        row: Option<u32>,
        cx: &mut App,
    ) {
        if self
            .item
            .upgrade_to_item_handle()
            .is_some_and(|item| item.include_in_nav_history())
        {
            let is_preview_item = self.is_preview_item();
            self.history
                .push(data, self.item.clone(), is_preview_item, row, cx);
        }
    }

    pub fn navigation_entry(&self, data: Option<Arc<dyn Any + Send + Sync>>) -> NavigationEntry {
        NavigationEntry {
            item: self.item.clone(),
            data,
            timestamp: 0,
            is_preview: self.is_preview_item(),
            row: None,
        }
    }

    pub fn push_tag(&mut self, origin: Option<NavigationEntry>, target: Option<NavigationEntry>) {
        if let (Some(origin_entry), Some(target_entry)) = (origin, target) {
            self.history.push_tag(origin_entry, target_entry);
        }
    }

    pub fn pop_backward(&mut self, cx: &mut App) -> Option<NavigationEntry> {
        self.history.pop(NavigationMode::GoingBack, cx)
    }

    pub fn pop_forward(&mut self, cx: &mut App) -> Option<NavigationEntry> {
        self.history.pop(NavigationMode::GoingForward, cx)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ModelHandle;
    use crate::item::{Item, ItemEvent};
    use gpui::{
        AppContext as _, Context, EventEmitter, FocusHandle, Focusable, IntoElement, Render,
        SharedString, Task, TestAppContext, Window, div,
    };
    use std::sync::atomic::AtomicUsize;

    struct ToyItem {
        focus_handle: FocusHandle,
    }

    impl Focusable for ToyItem {
        fn focus_handle(&self, _cx: &App) -> FocusHandle {
            self.focus_handle.clone()
        }
    }

    impl EventEmitter<ItemEvent> for ToyItem {}

    impl Render for ToyItem {
        fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
            div()
        }
    }

    impl Item for ToyItem {
        type Event = ItemEvent;

        fn tab_content_text(&self, _detail: usize, _cx: &App) -> SharedString {
            "toy".into()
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
            _path: WorkspacePath,
            _window: &mut Window,
            _cx: &mut Context<Self>,
        ) -> Task<anyhow::Result<()>> {
            Task::ready(Ok(()))
        }
    }

    struct SilentItem(ToyItem);

    impl Focusable for SilentItem {
        fn focus_handle(&self, cx: &App) -> FocusHandle {
            self.0.focus_handle(cx)
        }
    }

    impl EventEmitter<ItemEvent> for SilentItem {}

    impl Render for SilentItem {
        fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
            div()
        }
    }

    impl Item for SilentItem {
        type Event = ItemEvent;

        fn include_in_nav_history() -> bool {
            false
        }

        fn tab_content_text(&self, detail: usize, cx: &App) -> SharedString {
            self.0.tab_content_text(detail, cx)
        }

        fn to_item_events(event: &Self::Event, f: &mut dyn FnMut(ItemEvent)) {
            ToyItem::to_item_events(event, f)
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
            _path: WorkspacePath,
            _window: &mut Window,
            _cx: &mut Context<Self>,
        ) -> Task<anyhow::Result<()>> {
            Task::ready(Ok(()))
        }
    }

    fn toy_item(cx: &mut TestAppContext) -> Arc<dyn WeakItemHandle> {
        let entity = cx.new(|cx| ToyItem {
            focus_handle: cx.focus_handle(),
        });
        Arc::new(entity.downgrade())
    }

    #[gpui::test]
    fn push_dedupes_same_item_and_row(cx: &mut TestAppContext) {
        let history = NavHistory::new(Arc::new(AtomicUsize::new(0)));
        let item = toy_item(cx);
        let item_id = item.item_id();

        cx.update(|cx| {
            history
                .clone()
                .push::<u32>(None, item.clone(), false, Some(3), cx);
            history
                .clone()
                .push::<u32>(None, item.clone(), false, Some(3), cx);
            history.clone().push::<u32>(None, item, false, Some(9), cx);
        });

        let state = history.lock();
        assert_eq!(state.backward_stack.len(), 2);
        assert_eq!(state.backward_stack.back().unwrap().item.item_id(), item_id);
        assert_eq!(state.backward_stack.back().unwrap().row, Some(9));
    }

    #[gpui::test]
    fn navigation_moves_between_stacks_and_notifies(cx: &mut TestAppContext) {
        let updates = Arc::new(AtomicUsize::new(0));
        let history = NavHistory::new(Arc::new(AtomicUsize::new(0)));
        let hook_count = updates.clone();
        history
            .clone()
            .set_update_hook(Arc::new(move |_cx: &mut App| {
                hook_count.fetch_add(1, Ordering::SeqCst);
            }));
        let item = toy_item(cx);

        cx.update(|cx| {
            history
                .clone()
                .push::<u32>(None, item.clone(), false, None, cx);
        });
        cx.run_until_parked();
        assert_eq!(updates.load(Ordering::SeqCst), 1);

        history.clone().set_mode(NavigationMode::GoingBack);
        cx.update(|cx| {
            history.clone().push::<u32>(None, item, false, None, cx);
        });
        {
            let state = history.lock();
            assert_eq!(state.backward_stack.len(), 1);
            assert_eq!(state.forward_stack.len(), 1);
        }

        let popped = cx.update(|cx| history.clone().pop(NavigationMode::GoingForward, cx));
        assert!(popped.is_some());
        cx.run_until_parked();
        assert_eq!(updates.load(Ordering::SeqCst), 3);
    }

    #[gpui::test]
    fn item_nav_history_respects_include_in_nav_history(cx: &mut TestAppContext) {
        // ItemNavHistory::push upgrades the weak handle to read
        // include_in_nav_history, so the entities must outlive the pushes.
        let silent = cx.new(|cx| {
            SilentItem(ToyItem {
                focus_handle: cx.focus_handle(),
            })
        });
        let visible = cx.new(|cx| ToyItem {
            focus_handle: cx.focus_handle(),
        });
        let history = NavHistory::new(Arc::new(AtomicUsize::new(0)));
        let mut nav = ItemNavHistory::new(history.clone(), Arc::new(silent.downgrade()));

        cx.update(|cx| nav.push::<u32>(None, None, cx));
        assert!(history.lock().backward_stack.is_empty());

        let mut nav = ItemNavHistory::new(history.clone(), Arc::new(visible.downgrade()));
        cx.update(|cx| nav.push::<u32>(None, None, cx));
        assert_eq!(history.lock().backward_stack.len(), 1);
    }

    #[gpui::test]
    fn tag_stack_walks_older_and_newer(cx: &mut TestAppContext) {
        let mut history = NavHistory::new(Arc::new(AtomicUsize::new(0)));
        let origin_item = toy_item(cx);
        let target_item = toy_item(cx);
        let origin = NavigationEntry {
            item: origin_item,
            data: None,
            timestamp: 0,
            is_preview: false,
            row: None,
        };
        let target = NavigationEntry {
            item: target_item,
            data: None,
            timestamp: 1,
            is_preview: false,
            row: None,
        };

        history.clone().push_tag(origin.clone(), target.clone());
        let older = history.clone().pop_tag(TagNavigationMode::Older);
        assert_eq!(
            older.map(|e| e.timestamp),
            Some(origin.timestamp),
            "walking older yields the origin entry"
        );
        let newer = history.pop_tag(TagNavigationMode::Newer);
        assert_eq!(newer.map(|e| e.timestamp), Some(target.timestamp));
    }
}
