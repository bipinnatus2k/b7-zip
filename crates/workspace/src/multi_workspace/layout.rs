//! Dock-layout persistence and zone policy for the shell: the saved layout
//! file, the ten-second debounced save, the restore path, and the rule that
//! keeps panel kinds in their home zones. Everything here reads and writes
//! the dock; nothing else in the shell may touch the persisted layout.

use anyhow::Context as _;
use gpui::{App, Context, Entity, PromptLevel, WeakEntity, Window, px};
use gpui_kit::component::WindowExt as _;
use gpui_kit::component::dock::{
    DockArea, DockAreaState, DockLayout, DockPlacement, InsertTarget, PaneRef, panel_handle,
};
use std::path::PathBuf;
use std::time::Duration;

use super::MultiWorkspace;
use crate::document::ArchiveWorkspace;
use crate::panels;

/// Bump when the default layout changes; stale saved layouts then offer a
/// reset instead of restoring something outdated.
const DOCK_AREA_VERSION: usize = 2;

/// The dock area identity handed to `DockArea::new`.
pub(crate) struct DockAreaTab {
    pub(crate) id: &'static str,
    pub(crate) version: usize,
}

pub(crate) const MAIN_DOCK_AREA: DockAreaTab = DockAreaTab {
    id: "main-dock",
    version: DOCK_AREA_VERSION,
};

/// The dock layout persists in the app's state directory — never CWD-relative
/// (a CWD-relative path silently broke load/save for every launch whose
/// working directory wasn't the repo root).
fn state_file() -> PathBuf {
    paths::state_dir().join("dock-tabs.json")
}

/// Which region of the layout a panel kind belongs to. The rule is keyed by
/// `panel_name`, so it survives save/load round trips.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Zone {
    /// Files and projects — the center workspace.
    Workspace,
    /// Tool panels — the side and bottom docks.
    Tools,
}

fn zone_of(panel_name: &str) -> Option<Zone> {
    // The names come from `panels::{CENTER_PANELS, TOOL_PANELS}`, the same
    // set the factories are registered under, so adding a panel there is
    // enough — no second hand-typed list to keep in sync (a stale entry
    // would silently make `enforce_zones` evict the panel on the next
    // LayoutChanged).
    if crate::panels::CENTER_PANELS.contains(&panel_name) {
        Some(Zone::Workspace)
    } else if crate::panels::TOOL_PANELS.contains(&panel_name) {
        Some(Zone::Tools)
    } else {
        None
    }
}

fn zone_of_placement(placement: DockPlacement) -> Option<Zone> {
    match placement {
        DockPlacement::Center => Some(Zone::Workspace),
        DockPlacement::Left | DockPlacement::Right | DockPlacement::Bottom => Some(Zone::Tools),
    }
}

/// A drop target inside the panel's home zone: its first tab group. A dock
/// can never be emptied by dragging — the last visible panel of a lone group
/// is not draggable — so the home zone always has a group to receive the
/// panel back.
fn home_target(area: &DockArea, home: Zone) -> Option<InsertTarget> {
    let placements: &[DockPlacement] = match home {
        Zone::Workspace => &[DockPlacement::Center],
        Zone::Tools => &[DockPlacement::Left, DockPlacement::Bottom],
    };
    for placement in placements {
        let Some(tree) = area.layout(*placement) else {
            continue;
        };
        for node_id in tree.node_ids() {
            let Some(node) = tree.find_node(node_id) else {
                continue;
            };
            if matches!(node.kind(), PaneRef::Tabs { .. }) {
                return Some(InsertTarget::Tabs {
                    node: node_id,
                    ix: None,
                    activate: true,
                });
            }
        }
    }
    None
}

impl MultiWorkspace {
    pub(crate) fn save_layout(
        &mut self,
        dock_area: &Entity<DockArea>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let dock_area = dock_area.clone();
        self._save_layout_task = Some(cx.spawn_in(window, async move |workspace, window| {
            window
                .background_executor()
                .timer(Duration::from_secs(10))
                .await;

            _ = workspace.update_in(window, move |this, _, cx| {
                let dock_area = dock_area.read(cx);
                let state = dock_area.dump(cx);

                let last_layout_state = this.last_layout_state.clone();
                if Some(&state) == last_layout_state.as_ref() {
                    return;
                }

                if let Err(err) = Self::save_state(&state) {
                    zlog::error!("save layout error: {err}");
                }
                this.last_layout_state = Some(state);
            });
        }));
    }

    /// Roll back any panel sitting in a zone its kind does not belong to.
    /// Runs on every `LayoutChanged`; a legal layout makes it a no-op, so the
    /// revert's own `LayoutChanged` event does not loop.
    pub(crate) fn enforce_zones(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let misplaced = self.dock_area.update(cx, |area, cx| {
            let mut misplaced = Vec::new();
            for placement in [
                DockPlacement::Center,
                DockPlacement::Left,
                DockPlacement::Bottom,
            ] {
                let Some(zone) = zone_of_placement(placement) else {
                    continue;
                };
                let Some(tree) = area.layout(placement) else {
                    continue;
                };
                for panel_id in tree.panels() {
                    let home = area
                        .panel(panel_id)
                        .map(|panel| panel.panel_name(cx))
                        .and_then(zone_of);
                    if let Some(home) = home.filter(|home| *home != zone) {
                        misplaced.push((panel_id, home));
                    }
                }
            }
            misplaced
        });

        if misplaced.is_empty() {
            return;
        }

        let mut reverted: Vec<&'static str> = Vec::new();
        self.dock_area.update(cx, |area, cx| {
            for (panel_id, home) in misplaced {
                let name = area
                    .panel(panel_id)
                    .map(|panel| panel.panel_name(cx))
                    .unwrap_or("");
                let Some(target) = home_target(area, home) else {
                    continue;
                };
                area.move_panel(panel_id, target, window, cx);
                zlog::warn!("zone violation: {name} sent back to its home zone");
                reverted.push(name);
            }
        });

        if !reverted.is_empty() {
            window.push_notification(
                format!("{} cannot live in this zone", reverted.join(", ")),
                cx,
            );
        }
    }

    pub(crate) fn save_state(state: &DockAreaState) -> std::io::Result<()> {
        let json = serde_json::to_string_pretty(state)?;
        let file = state_file();
        if let Some(parent) = file.parent() {
            std::fs::create_dir_all(parent)?;
        }
        std::fs::write(file, json)?;
        Ok(())
    }

    /// Restores the saved dock layout, if any. Returns `Ok(false)` when no
    /// layout file exists yet (a fresh install is not an error — the caller
    /// just builds the default layout).
    pub(crate) fn load_layout(
        dock_area: Entity<DockArea>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> anyhow::Result<bool> {
        let file = state_file();
        if !file.exists() {
            return Ok(false);
        }
        let json = std::fs::read_to_string(file)?;
        let state = serde_json::from_str::<DockAreaState>(&json)?;

        // Bump DOCK_AREA_VERSION when the default layout changes; offer the
        // user a reset instead of silently restoring an outdated layout.
        if state.version != Some(DOCK_AREA_VERSION) {
            let answer = window.prompt(
                PromptLevel::Info,
                "The default layout has been updated.\n\
                Do you want to reset the layout to default?",
                None,
                &["Yes", "No"],
                cx,
            );

            let weak_dock_area = dock_area.downgrade();
            cx.spawn_in(window, async move |this, window| {
                if answer.await == Ok(0) {
                    _ = this.update_in(window, |this, window, cx| {
                        // Re-center the tracked home, not a fresh orphan.
                        let home = this.home.clone();
                        Self::reset_default_layout(weak_dock_area, &home, window, cx);
                    });
                }
            })
                .detach();
        }

        dock_area.update(cx, |dock_area, cx| {
            dock_area.load(state, window, cx).context("load layout")?;
            for placement in [DockPlacement::Left, DockPlacement::Bottom] {
                dock_area.set_dock_collapsible(placement, true, window, cx);
            }

            Ok::<(), anyhow::Error>(())
        })?;
        Ok(true)
    }

    pub(crate) fn reset_default_layout(
        dock_area: WeakEntity<DockArea>,
        home: &Entity<ArchiveWorkspace>,
        window: &mut Window,
        cx: &mut App,
    ) {
        // Panels go in through `panel_handle` — that carries the presentation
        // handle, so tabs draw the panel's `title` and not its `panel_name`.
        // `home` is the already-tracked retained workspace, so the reset never
        // orphans a registered home or leaves an untracked one in the center.
        let center = DockLayout::tabs()
            .panel_view(panel_handle(home.clone()), cx)
            .active_index(0);

        // The left dock holds its own tab group. The Comment tab only shows
        // for archives that carry a comment (`Panel::visible`).
        let left = DockLayout::tabs()
            .panel_view(panel_handle(panels::FilesPanel::new(cx)), cx)
            .panel_view(panel_handle(panels::CommentPanel::new(cx)), cx);

        let bottom = DockLayout::tabs().panel_view(panel_handle(panels::PreviewPanel::new(cx)), cx);

        _ = dock_area.update(cx, |view, cx| {
            view.set_center(center, window, cx);
            for (placement, layout, size) in [
                (DockPlacement::Left, left, px(240.)),
                (DockPlacement::Bottom, bottom, px(180.)),
            ] {
                view.set_dock(placement, layout, window, cx);
                view.set_dock_size(placement, size, window, cx);
            }

            let _ = Self::save_state(&view.dump(cx));
        });
    }
}
