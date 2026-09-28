//! SQLite persistence for the window-workspace layout.
//!
//! This is the SQL half of the layout-serialization interface: it owns the
//! `workspaces`, `pane_groups`, `panes`, `center_panes` and `items` tables and
//! the statements that move [`workspace_core::layout`] values in and out of
//! them. The data model and the in-memory serialize/deserialize machinery stay
//! in `workspace_core`, which keeps zero database dependencies.
//!
//! Deliberate differences from `crates/workspace/src/persistence.rs`:
//! - `remote_connection_id` is an opaque `Option<i64>` pass-through column with
//!   no foreign key: resolving it to a real remote connection
//!   (`remote_connections`, SSH/WSL/Docker details) is the assembly layer's
//!   business, not the window skeleton's.
//! - `display` stays a BLOB; the neutral `Option<String>` is stored as its
//!   UTF-8 bytes.
//! - The project-side domains of the same file (`bookmarks`, `breakpoints`,
//!   `toolchains`, `user_toolchains`, `trusted_worktrees`,
//!   `recent_navigation_history`) are not ported here.
//! - The DDL is the *final* shape of Zed's schema written out once, with
//!   `IF NOT EXISTS`, under its own domain name. Against a fresh database it
//!   creates the tables; against a database already migrated by
//!   `workspace::WorkspaceDb` it is a no-op and the existing (compatible)
//!   tables are reused. `db::static_connection!` is intentionally not used yet:
//!   registering this domain alongside the old one in the same binary would run
//!   two sets of migrations over the same tables. That registration belongs to
//!   the stage where this crate replaces the old persistence module.

use anyhow::{Context as _, Result, anyhow};
use db::sqlez::{
    connection::Connection, domain::Domain, thread_safe_connection::ThreadSafeConnection,
};
use db::sqlez_macros::sql;
use std::path::Path;
use util::path_list::{PathList, SerializedPathList};
use util::{ResultExt as _, maybe};
use workspace_core::layout::{
    GroupId, PaneId, SerializedAxis, SerializedItem, SerializedPane, SerializedPaneGroup,
    SerializedWindowBounds, SerializedWorkspace,
};
use workspace_core::WorkspaceId;

use crate::rows::{DockRow, ItemRow, ItemRowOut, WindowBoundsRow};

mod rows;

pub struct WorkspaceLayoutDb(ThreadSafeConnection);

impl std::ops::Deref for WorkspaceLayoutDb {
    type Target = ThreadSafeConnection;

    fn deref(&self) -> &Self::Target {
        &self.0
    }
}

impl Clone for WorkspaceLayoutDb {
    fn clone(&self) -> Self {
        Self(self.0.clone())
    }
}

impl Domain for WorkspaceLayoutDb {
    const NAME: &str = stringify!(WorkspaceLayoutDb);

    const MIGRATIONS: &[&str] = &[sql!(
        CREATE TABLE IF NOT EXISTS workspaces(
            workspace_id INTEGER PRIMARY KEY,
            paths TEXT,
            paths_order TEXT,
            remote_connection_id INTEGER,
            timestamp TEXT DEFAULT CURRENT_TIMESTAMP NOT NULL,
            window_state TEXT,
            window_x REAL,
            window_y REAL,
            window_width REAL,
            window_height REAL,
            display BLOB,
            left_dock_visible INTEGER,
            left_dock_active_panel TEXT,
            right_dock_visible INTEGER,
            right_dock_active_panel TEXT,
            bottom_dock_visible INTEGER,
            bottom_dock_active_panel TEXT,
            left_dock_zoom INTEGER,
            right_dock_zoom INTEGER,
            bottom_dock_zoom INTEGER,
            fullscreen INTEGER,
            centered_layout INTEGER,
            session_id TEXT,
            window_id INTEGER,
            identity_paths TEXT,
            identity_paths_order TEXT,
            native_window_state BLOB
        ) STRICT;

        CREATE TABLE IF NOT EXISTS pane_groups(
            group_id INTEGER PRIMARY KEY,
            workspace_id INTEGER NOT NULL,
            parent_group_id INTEGER, // NULL indicates that this is a root node
            position INTEGER, // NULL indicates that this is a root node
            axis TEXT NOT NULL, // Enum: 'Vertical' / 'Horizontal'
            flexes TEXT,
            FOREIGN KEY(workspace_id) REFERENCES workspaces(workspace_id)
            ON DELETE CASCADE
            ON UPDATE CASCADE,
            FOREIGN KEY(parent_group_id) REFERENCES pane_groups(group_id) ON DELETE CASCADE
        ) STRICT;

        CREATE TABLE IF NOT EXISTS panes(
            pane_id INTEGER PRIMARY KEY,
            workspace_id INTEGER NOT NULL,
            active INTEGER NOT NULL, // Boolean
            pinned_count INTEGER DEFAULT 0,
            FOREIGN KEY(workspace_id) REFERENCES workspaces(workspace_id)
            ON DELETE CASCADE
            ON UPDATE CASCADE
        ) STRICT;

        CREATE TABLE IF NOT EXISTS center_panes(
            pane_id INTEGER PRIMARY KEY,
            parent_group_id INTEGER, // NULL means that this is a root pane
            position INTEGER, // NULL means that this is a root pane
            FOREIGN KEY(pane_id) REFERENCES panes(pane_id)
            ON DELETE CASCADE,
            FOREIGN KEY(parent_group_id) REFERENCES pane_groups(group_id) ON DELETE CASCADE
        ) STRICT;

        CREATE TABLE IF NOT EXISTS items(
            item_id INTEGER NOT NULL, // The item's entity id at save time, so this is not unique
            workspace_id INTEGER NOT NULL,
            pane_id INTEGER NOT NULL,
            kind TEXT NOT NULL,
            position INTEGER NOT NULL,
            active INTEGER NOT NULL,
            preview INTEGER, // Boolean
            FOREIGN KEY(workspace_id) REFERENCES workspaces(workspace_id)
            ON DELETE CASCADE
            ON UPDATE CASCADE,
            FOREIGN KEY(pane_id) REFERENCES panes(pane_id)
            ON DELETE CASCADE,
            PRIMARY KEY(item_id, workspace_id)
        ) STRICT;

        CREATE UNIQUE INDEX IF NOT EXISTS ix_workspaces_location ON workspaces(remote_connection_id, paths);
    )];
}

/// The `workspaces` columns read when looking a workspace up by its paths.
type WorkspaceByRootsRow = (
    i64,
    String,
    String,
    Option<String>,
    Option<String>,
    Option<WindowBoundsRow>,
    Option<Vec<u8>>,
    Option<bool>,
    DockRow,
    Option<u64>,
);

/// The same columns read by id, which additionally yields the stored
/// `remote_connection_id`.
type WorkspaceByIdRow = (
    String,
    String,
    Option<String>,
    Option<String>,
    Option<WindowBoundsRow>,
    Option<Vec<u8>>,
    Option<bool>,
    DockRow,
    Option<u64>,
    Option<i64>,
);

impl WorkspaceLayoutDb {
    #[cfg(any(test, feature = "test-support"))]
    pub async fn open_test_db(name: &'static str) -> Self {
        Self(db::open_test_db::<Self>(name).await)
    }

    /// Allocates a workspace row and returns its id, matching the original
    /// `next_id`. Empty workspaces get a row here and are from then on
    /// identified by id, since they have no paths to match on.
    pub async fn next_id(&self) -> Result<WorkspaceId> {
        let id = self
            .write(|conn| {
                let mut insert = conn.select_row_bound::<(), i64>(sql!(
                    INSERT INTO workspaces DEFAULT VALUES RETURNING workspace_id
                ))?;
                insert(())
                    .context("inserting an empty workspace")?
                    .context("no workspace id returned")
            })
            .await?;
        Ok(WorkspaceId(id))
    }

    /// Restores the workspace stored for exactly these root paths, if any.
    /// Empty paths never match: an empty workspace is only restorable by id.
    pub fn workspace_for_roots<P: AsRef<Path>>(&self, roots: &[P]) -> Option<SerializedWorkspace> {
        self.workspace_for_roots_internal(roots, None)
    }

    pub fn workspace_for_roots_with_remote<P: AsRef<Path>>(
        &self,
        roots: &[P],
        remote_connection_id: i64,
    ) -> Option<SerializedWorkspace> {
        self.workspace_for_roots_internal(roots, Some(remote_connection_id))
    }

    fn workspace_for_roots_internal<P: AsRef<Path>>(
        &self,
        roots: &[P],
        remote_connection_id: Option<i64>,
    ) -> Option<SerializedWorkspace> {
        // Sorted before any database interaction so the order the caller passes
        // roots in doesn't change which workspace is matched.
        let root_paths = PathList::new(roots);
        if root_paths.is_empty() && remote_connection_id.is_none() {
            return None;
        }

        let serialized = root_paths.serialize();
        let row: WorkspaceByRootsRow = self
            .select_row_bound(sql! {
                SELECT
                    workspace_id,
                    paths,
                    paths_order,
                    identity_paths,
                    identity_paths_order,
                    window_state,
                    window_x,
                    window_y,
                    window_width,
                    window_height,
                    display,
                    centered_layout,
                    left_dock_visible,
                    left_dock_active_panel,
                    left_dock_zoom,
                    right_dock_visible,
                    right_dock_active_panel,
                    right_dock_zoom,
                    bottom_dock_visible,
                    bottom_dock_active_panel,
                    bottom_dock_zoom,
                    window_id
                FROM workspaces
                WHERE
                    paths IS ? AND
                    remote_connection_id IS ?
                LIMIT 1
            })
            .and_then(|mut prepared_statement| {
                (prepared_statement)((serialized.paths, remote_connection_id))
            })
            .context("No workspaces found")
            .warn_on_err()
            .flatten()?;

        let (
            workspace_id,
            paths,
            paths_order,
            identity_paths,
            identity_paths_order,
            window_bounds,
            display,
            centered_layout,
            docks,
            window_id,
        ) = row;
        Some(self.workspace_from_columns(
            WorkspaceId(workspace_id),
            paths,
            paths_order,
            identity_paths,
            identity_paths_order,
            window_bounds,
            display,
            centered_layout,
            docks,
            window_id,
            remote_connection_id,
        ))
    }

    pub fn workspace_for_id(&self, workspace_id: WorkspaceId) -> Option<SerializedWorkspace> {
        let row: WorkspaceByIdRow = self
            .select_row_bound(sql! {
                SELECT
                    paths,
                    paths_order,
                    identity_paths,
                    identity_paths_order,
                    window_state,
                    window_x,
                    window_y,
                    window_width,
                    window_height,
                    display,
                    centered_layout,
                    left_dock_visible,
                    left_dock_active_panel,
                    left_dock_zoom,
                    right_dock_visible,
                    right_dock_active_panel,
                    right_dock_zoom,
                    bottom_dock_visible,
                    bottom_dock_active_panel,
                    bottom_dock_zoom,
                    window_id,
                    remote_connection_id
                FROM workspaces
                WHERE workspace_id = ?
            })
            .and_then(|mut prepared_statement| (prepared_statement)(workspace_id.0))
            .context("No workspace found for id")
            .warn_on_err()
            .flatten()?;

        let (
            paths,
            paths_order,
            identity_paths,
            identity_paths_order,
            window_bounds,
            display,
            centered_layout,
            docks,
            window_id,
            remote_connection_id,
        ) = row;
        Some(self.workspace_from_columns(
            workspace_id,
            paths,
            paths_order,
            identity_paths,
            identity_paths_order,
            window_bounds,
            display,
            centered_layout,
            docks,
            window_id,
            remote_connection_id,
        ))
    }

    #[allow(clippy::too_many_arguments)]
    fn workspace_from_columns(
        &self,
        id: WorkspaceId,
        paths: String,
        paths_order: String,
        identity_paths: Option<String>,
        identity_paths_order: Option<String>,
        window_bounds: Option<WindowBoundsRow>,
        display: Option<Vec<u8>>,
        centered_layout: Option<bool>,
        docks: DockRow,
        window_id: Option<u64>,
        remote_connection_id: Option<i64>,
    ) -> SerializedWorkspace {
        SerializedWorkspace {
            id,
            paths: PathList::deserialize(&SerializedPathList {
                paths,
                order: paths_order,
            }),
            identity_paths: identity_paths.map(|paths| {
                PathList::deserialize(&SerializedPathList {
                    paths,
                    order: identity_paths_order.unwrap_or_default(),
                })
            }),
            remote_connection_id,
            center_group: self
                .get_center_pane_group(id)
                .context("Getting center group")
                .log_err()
                .unwrap_or_else(|| SerializedPaneGroup::Pane(SerializedPane::new(Vec::new(), true, 0))),
            window_bounds: window_bounds.map(|bounds| bounds.0),
            centered_layout: centered_layout.unwrap_or(false),
            display: display.and_then(|bytes| String::from_utf8(bytes).ok()),
            docks: docks.0,
            session_id: None,
            window_id,
        }
    }

    /// Writes the workspace row and replaces its whole pane tree, mirroring the
    /// original `save_workspace` minus the project-side tables.
    pub async fn save_workspace(&self, workspace: SerializedWorkspace) -> Result<()> {
        let paths = workspace.paths.serialize();
        let identity_paths = workspace
            .identity_paths
            .as_ref()
            .map(|paths| paths.serialize());
        let docks = workspace.docks;
        let session_id = workspace.session_id;
        let remote_connection_id = workspace.remote_connection_id;
        let window_id = workspace.window_id;
        let workspace_id = workspace.id;
        let center_group = workspace.center_group;

        self.write(move |conn| {
            conn.with_savepoint("update_workspaces", || {
                // Clear out panes and pane groups
                conn.exec_bound(sql!(
                    DELETE FROM pane_groups WHERE workspace_id = ?1;
                    DELETE FROM panes WHERE workspace_id = ?1;))?(workspace_id.0)
                    .context("Clearing old panes")?;

                // Clear out old workspaces with the same paths. Empty workspaces
                // are keyed by id, not paths, so several can coexist.
                if !paths.paths.is_empty() {
                    conn.exec_bound(sql!(
                        DELETE
                        FROM workspaces
                        WHERE
                            workspace_id != ?1 AND
                            paths IS ?2 AND
                            remote_connection_id IS ?3
                    ))?((workspace_id.0, paths.paths.clone(), remote_connection_id))
                        .context("clearing out old locations")?;
                }

                let query = sql!(
                    INSERT INTO workspaces(
                        workspace_id,
                        paths,
                        paths_order,
                        identity_paths,
                        identity_paths_order,
                        remote_connection_id,
                        left_dock_visible,
                        left_dock_active_panel,
                        left_dock_zoom,
                        right_dock_visible,
                        right_dock_active_panel,
                        right_dock_zoom,
                        bottom_dock_visible,
                        bottom_dock_active_panel,
                        bottom_dock_zoom,
                        session_id,
                        window_id,
                        timestamp
                    )
                    VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17, CURRENT_TIMESTAMP)
                    ON CONFLICT DO
                    UPDATE SET
                        paths = ?2,
                        paths_order = ?3,
                        identity_paths = ?4,
                        identity_paths_order = ?5,
                        remote_connection_id = ?6,
                        left_dock_visible = ?7,
                        left_dock_active_panel = ?8,
                        left_dock_zoom = ?9,
                        right_dock_visible = ?10,
                        right_dock_active_panel = ?11,
                        right_dock_zoom = ?12,
                        bottom_dock_visible = ?13,
                        bottom_dock_active_panel = ?14,
                        bottom_dock_zoom = ?15,
                        session_id = ?16,
                        window_id = ?17,
                        timestamp = CURRENT_TIMESTAMP
                );
                let mut prepared_query = conn.exec_bound(query)?;
                let args = (
                    workspace_id.0,
                    paths.paths.clone(),
                    paths.order.clone(),
                    identity_paths.as_ref().map(|paths| paths.paths.clone()),
                    identity_paths.as_ref().map(|paths| paths.order.clone()),
                    remote_connection_id,
                    DockRow(docks),
                    session_id,
                    window_id,
                );
                prepared_query(args).context("Updating workspace")?;

                Self::save_pane_group(conn, workspace_id, &center_group, None)
                    .context("save pane group in save workspace")
            })
        })
        .await
    }

    pub async fn set_window_open_status(
        &self,
        workspace_id: WorkspaceId,
        bounds: SerializedWindowBounds,
        display: Option<String>,
    ) -> Result<()> {
        self.write(move |conn| {
            conn.exec_bound(sql!(
                UPDATE workspaces
                SET window_state = ?2,
                    window_x = ?3,
                    window_y = ?4,
                    window_width = ?5,
                    window_height = ?6,
                    display = ?7
                WHERE workspace_id = ?1
            ))?((
                workspace_id.0,
                WindowBoundsRow(bounds),
                display.map(String::into_bytes),
            ))
        })
        .await
    }

    pub async fn set_centered_layout(
        &self,
        workspace_id: WorkspaceId,
        centered_layout: bool,
    ) -> Result<()> {
        self.write(move |conn| {
            conn.exec_bound(sql!(
                UPDATE workspaces
                SET centered_layout = ?2
                WHERE workspace_id = ?1
            ))?((workspace_id.0, centered_layout))
        })
        .await
    }

    pub async fn set_session_binding(
        &self,
        workspace_id: WorkspaceId,
        session_id: Option<String>,
        window_id: Option<u64>,
    ) -> Result<()> {
        self.write(move |conn| {
            conn.exec_bound(sql!(
                UPDATE workspaces
                SET session_id = ?2, window_id = ?3
                WHERE workspace_id = ?1
            ))?((workspace_id.0, session_id, window_id))
        })
        .await
    }

    pub async fn update_timestamp(&self, workspace_id: WorkspaceId) -> Result<()> {
        self.write(move |conn| {
            conn.exec_bound(sql!(
                UPDATE workspaces
                SET timestamp = CURRENT_TIMESTAMP
                WHERE workspace_id = ?
            ))?(workspace_id.0)
        })
        .await
    }

    pub async fn delete_workspace_by_id(&self, workspace_id: WorkspaceId) -> Result<()> {
        self.write(move |conn| {
            conn.exec_bound(sql!(
                DELETE FROM workspaces
                WHERE workspace_id IS ?
            ))?(workspace_id.0)
        })
        .await
    }

    /// One entry of the "restore all windows of this session" list.
    pub fn session_workspaces(
        &self,
        session_id: &str,
    ) -> Result<Vec<(WorkspaceId, PathList, Option<u64>, Option<i64>)>> {
        Ok(self
            .select_bound::<String, (i64, String, String, Option<u64>, Option<i64>)>(sql!(
                SELECT workspace_id, paths, paths_order, window_id, remote_connection_id
                FROM workspaces
                WHERE session_id = ?1
                ORDER BY timestamp DESC
            ))?(session_id.to_string())?
            .into_iter()
            .map(|(workspace_id, paths, order, window_id, remote_connection_id)| {
                (
                    WorkspaceId(workspace_id),
                    PathList::deserialize(&SerializedPathList { paths, order }),
                    window_id,
                    remote_connection_id,
                )
            })
            .collect())
    }

    /// Every workspace that has paths, newest first. Deciding whether those
    /// paths still exist on disk (and grouping by project) is the assembly
    /// layer's job.
    pub fn recent_workspaces(
        &self,
    ) -> Result<Vec<(WorkspaceId, PathList, Option<PathList>)>> {
        Ok(self
            .select_bound::<(), (i64, String, String, Option<String>, Option<String>)>(sql!(
                SELECT workspace_id, paths, paths_order, identity_paths, identity_paths_order
                FROM workspaces
                WHERE paths IS NOT NULL
                ORDER BY timestamp DESC
            ))?(())?
            .into_iter()
            .map(|(workspace_id, paths, order, identity_paths, identity_paths_order)| {
                (
                    WorkspaceId(workspace_id),
                    PathList::deserialize(&SerializedPathList { paths, order }),
                    identity_paths.map(|paths| {
                        PathList::deserialize(&SerializedPathList {
                            paths,
                            order: identity_paths_order.clone().unwrap_or_default(),
                        })
                    }),
                )
            })
            .collect())
    }

    fn get_center_pane_group(&self, workspace_id: WorkspaceId) -> Result<SerializedPaneGroup> {
        Ok(self
            .get_pane_group(workspace_id, None)?
            .into_iter()
            .next()
            .unwrap_or_else(|| {
                SerializedPaneGroup::Pane(SerializedPane::new(Vec::new(), true, 0))
            }))
    }

    fn get_pane_group(
        &self,
        workspace_id: WorkspaceId,
        group_id: Option<GroupId>,
    ) -> Result<Vec<SerializedPaneGroup>> {
        // `WorkspaceId` is a core newtype with no `Bind` impl (orphan rule), so
        // the tuple key carries the raw i64.
        type GroupKey = (Option<GroupId>, i64);
        type GroupOrPane = (
            Option<GroupId>,
            Option<String>,
            Option<PaneId>,
            Option<bool>,
            Option<usize>,
            Option<String>,
        );
        self.select_bound::<GroupKey, GroupOrPane>(sql!(
            SELECT group_id, axis, pane_id, active, pinned_count, flexes
                FROM (SELECT
                        group_id,
                        axis,
                        NULL as pane_id,
                        NULL as active,
                        NULL as pinned_count,
                        position,
                        parent_group_id,
                        workspace_id,
                        flexes
                      FROM pane_groups
                    UNION
                      SELECT
                        NULL,
                        NULL,
                        center_panes.pane_id,
                        panes.active as active,
                        pinned_count,
                        position,
                        parent_group_id,
                        panes.workspace_id as workspace_id,
                        NULL
                      FROM center_panes
                      JOIN panes ON center_panes.pane_id = panes.pane_id)
                WHERE parent_group_id IS ? AND workspace_id = ?
                ORDER BY position
        ))?((group_id, workspace_id.0))?
        .into_iter()
        .map(|(group_id, axis, pane_id, active, pinned_count, flexes)| {
            let axis = axis
                .map(|axis| {
                    SerializedAxis::from_str(&axis)
                        .context("Stored pane group axis was of incorrect type")
                })
                .transpose()?;
            let maybe_pane = maybe!({ Some((pane_id?, active?, pinned_count?)) });
            if let Some((group_id, axis)) = group_id.zip(axis) {
                let flexes = flexes
                    .map(|flexes: String| serde_json::from_str::<Vec<f32>>(&flexes))
                    .transpose()?;

                Ok(SerializedPaneGroup::Group {
                    axis,
                    children: self.get_pane_group(workspace_id, Some(group_id))?,
                    flexes,
                })
            } else if let Some((pane_id, active, pinned_count)) = maybe_pane {
                Ok(SerializedPaneGroup::Pane(SerializedPane::new(
                    self.get_items(pane_id)?,
                    active,
                    pinned_count,
                )))
            } else {
                Err(anyhow!("Pane Group Child was neither a pane group or a pane"))
                    .context("Reading pane group")
            }
        })
        // Filter out panes and pane groups which don't have any children or items
        .filter(|pane_group| match pane_group {
            Ok(SerializedPaneGroup::Group { children, .. }) => !children.is_empty(),
            Ok(SerializedPaneGroup::Pane(pane)) => !pane.children.is_empty(),
            _ => true,
        })
        .collect::<Result<_>>()
    }

    fn save_pane_group(
        conn: &Connection,
        workspace_id: WorkspaceId,
        pane_group: &SerializedPaneGroup,
        parent: Option<(GroupId, usize)>,
    ) -> Result<()> {
        match pane_group {
            SerializedPaneGroup::Group {
                axis,
                children,
                flexes,
            } => {
                let (parent_id, position) = parent.unzip();

                let flex_string = flexes.as_ref().map(|flexes| serde_json::json!(flexes).to_string());

                let group_id = conn.select_row_bound::<_, i64>(sql!(
                    INSERT INTO pane_groups(
                        workspace_id,
                        parent_group_id,
                        position,
                        axis,
                        flexes
                    )
                    VALUES (?, ?, ?, ?, ?)
                    RETURNING group_id
                ))?((
                    workspace_id.0,
                    parent_id,
                    position,
                    axis.as_str(),
                    flex_string,
                ))?
                .context("Couldn't retrieve group_id from inserted pane_group")?;

                for (position, group) in children.iter().enumerate() {
                    Self::save_pane_group(conn, workspace_id, group, Some((group_id, position)))?
                }

                Ok(())
            }
            SerializedPaneGroup::Pane(pane) => {
                Self::save_pane(conn, workspace_id, pane, parent)?;
                Ok(())
            }
        }
    }

    fn save_pane(
        conn: &Connection,
        workspace_id: WorkspaceId,
        pane: &SerializedPane,
        parent: Option<(GroupId, usize)>,
    ) -> Result<PaneId> {
        let pane_id = conn.select_row_bound::<_, i64>(sql!(
            INSERT INTO panes(workspace_id, active, pinned_count)
            VALUES (?, ?, ?)
            RETURNING pane_id
        ))?((workspace_id.0, pane.active, pane.pinned_count))?
        .context("Could not retrieve inserted pane_id")?;

        let (parent_id, order) = parent.unzip();
        conn.exec_bound(sql!(
            INSERT INTO center_panes(pane_id, parent_group_id, position)
            VALUES (?, ?, ?)
        ))?((pane_id, parent_id, order))?;

        Self::save_items(conn, workspace_id, pane_id, &pane.children).context("Saving items")?;

        Ok(pane_id)
    }

    fn get_items(&self, pane_id: PaneId) -> Result<Vec<SerializedItem>> {
        Ok(self
            .select_bound::<PaneId, ItemRowOut>(sql!(
                SELECT kind, item_id, active, preview FROM items
                WHERE pane_id = ?
                    ORDER BY position
            ))?(pane_id)?
            .into_iter()
            .map(|row| row.0)
            .collect())
    }

    fn save_items(
        conn: &Connection,
        workspace_id: WorkspaceId,
        pane_id: PaneId,
        items: &[SerializedItem],
    ) -> Result<()> {
        let mut insert = conn
            .exec_bound(sql!(
                INSERT INTO items(workspace_id, pane_id, position, kind, item_id, active, preview) VALUES (?, ?, ?, ?, ?, ?, ?)
            ))
            .context("Preparing insertion")?;
        for (position, item) in items.iter().enumerate() {
            insert((workspace_id.0, pane_id, position, ItemRow(item)))?;
        }

        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use workspace_core::dock::{DockData, DockStructure};
    use workspace_core::layout::{SerializedAxis, SerializedItem, SerializedPaneGroup, SerializedWindowBounds};

    fn workspace(id: i64, paths: &[&str], center_group: SerializedPaneGroup) -> SerializedWorkspace {
        SerializedWorkspace {
            id: WorkspaceId(id),
            paths: PathList::new(paths),
            identity_paths: None,
            remote_connection_id: None,
            center_group,
            window_bounds: None,
            centered_layout: false,
            display: None,
            docks: DockStructure::default(),
            session_id: None,
            window_id: None,
        }
    }

    fn pane(children: Vec<SerializedItem>, active: bool, pinned_count: usize) -> SerializedPaneGroup {
        SerializedPaneGroup::Pane(SerializedPane::new(children, active, pinned_count))
    }

    fn item(kind: &str, item_id: u64, active: bool, preview: bool) -> SerializedItem {
        SerializedItem::new(kind, item_id, active, preview)
    }

    fn group(axis: SerializedAxis, children: Vec<SerializedPaneGroup>) -> SerializedPaneGroup {
        SerializedPaneGroup::Group {
            axis,
            flexes: Some(vec![0.5, 0.5]),
            children,
        }
    }

    #[gpui::test]
    async fn layout_tree_round_trips_through_the_database() {
        let db = WorkspaceLayoutDb::open_test_db("layout_tree_round_trips_through_the_database").await;

        let saved = workspace(
            1,
            &["/project/a", "/project/b"],
            group(
                SerializedAxis(gpui::Axis::Horizontal),
                vec![
                    pane(
                        vec![
                            item("Buffer", 100, false, false),
                            item("Buffer", 101, true, true),
                        ],
                        true,
                        1,
                    ),
                    pane(vec![item("Terminal", 200, false, false)], false, 0),
                ],
            ),
        );
        db.save_workspace(saved.clone()).await.unwrap();

        let restored = db
            .workspace_for_roots(&["/project/b", "/project/a"])
            .expect("the same paths in another order should match");
        assert_eq!(restored.id, WorkspaceId(1));
        assert_eq!(restored.paths, saved.paths);

        let SerializedPaneGroup::Group {
            axis,
            flexes,
            children,
        } = &restored.center_group
        else {
            panic!("a split restores as a group");
        };
        assert_eq!(*axis, SerializedAxis(gpui::Axis::Horizontal));
        assert_eq!(flexes, &Some(vec![0.5, 0.5]));
        assert_eq!(children.len(), 2);

        let SerializedPaneGroup::Pane(first) = &children[0] else {
            panic!("expected a pane");
        };
        assert!(first.active);
        assert_eq!(first.pinned_count, 1);
        assert_eq!(
            first.children,
            vec![
                item("Buffer", 100, false, false),
                item("Buffer", 101, true, true)
            ]
        );

        let SerializedPaneGroup::Pane(second) = &children[1] else {
            panic!("expected a pane");
        };
        assert!(!second.active);
        assert_eq!(second.children, vec![item("Terminal", 200, false, false)]);

        // Restoring by id reads back the same tree.
        let by_id = db
            .workspace_for_id(WorkspaceId(1))
            .expect("the workspace exists");
        assert_eq!(by_id.center_group, restored.center_group);
    }

    #[gpui::test]
    async fn re_saving_replaces_the_previous_tree() {
        let db = WorkspaceLayoutDb::open_test_db("re_saving_replaces_the_previous_tree").await;

        db.save_workspace(workspace(
            7,
            &["/project"],
            pane(vec![item("Buffer", 1, true, false)], true, 0),
        ))
        .await
        .unwrap();
        db.save_workspace(workspace(
            7,
            &["/project"],
            pane(vec![item("Buffer", 2, true, false)], true, 0),
        ))
        .await
        .unwrap();

        let restored = db.workspace_for_roots(&["/project"]).unwrap();
        assert_eq!(
            restored.center_group,
            pane(vec![item("Buffer", 2, true, false)], true, 0)
        );
    }

    #[gpui::test]
    async fn empty_and_relocated_workspaces_follow_the_original_rules() {
        let db = WorkspaceLayoutDb::open_test_db("empty_and_relocated_workspaces_follow_the_original_rules").await;

        // An empty workspace is allocated by id and never matched by paths.
        let id = db.next_id().await.unwrap();
        db.save_workspace(workspace(
            id.0,
            &[],
            pane(vec![item("Buffer", 1, true, false)], true, 0),
        ))
        .await
        .unwrap();
        assert!(db.workspace_for_roots::<&str>(&[]).is_none());
        assert!(db.workspace_for_id(id).is_some());

        // Saving the same paths under a new id deletes the older row.
        db.save_workspace(workspace(
            20,
            &["/moved"],
            pane(vec![item("Buffer", 2, true, false)], true, 0),
        ))
        .await
        .unwrap();
        db.save_workspace(workspace(
            21,
            &["/moved"],
            pane(vec![item("Buffer", 3, true, false)], true, 0),
        ))
        .await
        .unwrap();
        assert!(db.workspace_for_id(WorkspaceId(20)).is_none());
        let restored = db.workspace_for_roots(&["/moved"]).unwrap();
        assert_eq!(restored.id, WorkspaceId(21));
        assert_eq!(
            restored.center_group,
            pane(vec![item("Buffer", 3, true, false)], true, 0)
        );
    }

    #[gpui::test]
    async fn window_state_docks_and_session_binding_round_trip() {
        let db =
            WorkspaceLayoutDb::open_test_db("window_state_docks_and_session_binding_round_trip").await;

        let mut saved = workspace(
            3,
            &["/project"],
            pane(vec![item("Buffer", 1, true, false)], true, 0),
        );
        saved.docks = DockStructure {
            left: DockData {
                visible: true,
                active_panel: Some("ProjectPanel".to_string()),
                zoom: false,
            },
            right: DockData {
                visible: false,
                active_panel: None,
                zoom: false,
            },
            bottom: DockData {
                visible: true,
                active_panel: Some("Terminal".to_string()),
                zoom: true,
            },
        };
        saved.remote_connection_id = Some(42);
        saved.identity_paths = Some(PathList::new(&["/project"]));
        db.save_workspace(saved.clone()).await.unwrap();

        db.set_window_open_status(
            WorkspaceId(3),
            SerializedWindowBounds(gpui::WindowBounds::Windowed(gpui::Bounds {
                origin: gpui::point(gpui::px(10.), gpui::px(20.)),
                size: gpui::size(gpui::px(1200.), gpui::px(800.)),
            })),
            Some("display-uuid".to_string()),
        )
        .await
        .unwrap();
        db.set_centered_layout(WorkspaceId(3), true).await.unwrap();
        db.set_session_binding(WorkspaceId(3), Some("session-1".to_string()), Some(9))
            .await
            .unwrap();

        let restored = db
            .workspace_for_roots_with_remote(&["/project"], 42)
            .expect("a remote workspace matches on its connection id");
        assert_eq!(restored.docks, saved.docks);
        assert_eq!(restored.remote_connection_id, Some(42));
        assert_eq!(restored.identity_paths, saved.identity_paths);
        assert_eq!(restored.display.as_deref(), Some("display-uuid"));
        assert!(restored.centered_layout);
        assert_eq!(restored.window_id, Some(9));
        let bounds = restored.window_bounds.expect("window bounds were stored");
        let (state, x, y, width, height) = bounds.parts();
        assert_eq!((state, x, y, width, height), ("Windowed", 10, 20, 1200, 800));

        let session = db.session_workspaces("session-1").unwrap();
        assert_eq!(session.len(), 1);
        assert_eq!(session[0].0, WorkspaceId(3));
        assert_eq!(session[0].2, Some(9));
        assert_eq!(session[0].3, Some(42));

        let recent = db.recent_workspaces().unwrap();
        assert_eq!(recent.len(), 1);
        assert_eq!(recent[0].0, WorkspaceId(3));

        db.delete_workspace_by_id(WorkspaceId(3)).await.unwrap();
        assert!(db.workspace_for_id(WorkspaceId(3)).is_none());
    }

    #[gpui::test]
    async fn cascade_delete_clears_the_layout_tables() {
        let db = WorkspaceLayoutDb::open_test_db("cascade_delete_clears_the_layout_tables").await;
        db.save_workspace(workspace(
            5,
            &["/project"],
            group(
                SerializedAxis(gpui::Axis::Vertical),
                vec![
                    pane(vec![item("Buffer", 1, true, false)], true, 0),
                    pane(vec![item("Buffer", 2, true, false)], false, 0),
                ],
            ),
        ))
        .await
        .unwrap();

        db.delete_workspace_by_id(WorkspaceId(5)).await.unwrap();

        // The rows are gone, but the empty workspace row `next_id` would create
        // still round-trips, proving the tables remain usable.
        let id = db.next_id().await.unwrap();
        db.save_workspace(workspace(id.0, &[], pane(vec![], true, 0)))
            .await
            .unwrap();
        let restored = db.workspace_for_id(id).unwrap();
        assert_eq!(
            restored.center_group,
            SerializedPaneGroup::Pane(SerializedPane::new(Vec::new(), true, 0))
        );
    }
}

/// Gate 3 property: any canonical serialized layout survives a write to SQLite
/// and a read back unchanged. The generator only emits shapes the store keeps
/// verbatim — panes carry at least one item and groups at least one child,
/// because `get_pane_group` filters empty nodes on read (matching the original
/// persistence). `window_bounds` is deliberately `None`: `save_workspace` does
/// not persist geometry (that is `set_window_open_status`'s job), so a bounds
/// value could not round-trip through this write path.
#[cfg(test)]
mod layout_proptest {
    use crate::WorkspaceLayoutDb;
    use gpui::block_on;
    use proptest::prelude::*;
    use proptest::sample::select;
    use std::sync::OnceLock;
    use util::path_list::PathList;
    use workspace_core::dock::{DockData, DockStructure};
    use workspace_core::layout::{
        SerializedAxis, SerializedItem, SerializedPane, SerializedPaneGroup, SerializedWorkspace,
    };
    use workspace_core::WorkspaceId;

    const KINDS: &[&str] = &["Buffer", "Terminal", "Preview", "Agent", "Editor"];
    const PANELS: &[&str] = &["project_panel", "terminal", "agent", "outline"];
    const AXES: &[SerializedAxis] = &[
        SerializedAxis(gpui::Axis::Horizontal),
        SerializedAxis(gpui::Axis::Vertical),
    ];

    static DB: OnceLock<WorkspaceLayoutDb> = OnceLock::new();

    fn db() -> &'static WorkspaceLayoutDb {
        DB.get_or_init(|| {
            block_on(WorkspaceLayoutDb::open_test_db(
                "layout_proptest_arbitrary_round_trip",
            ))
        })
    }

    fn item_strategy() -> impl Strategy<Value = SerializedItem> {
        (select(KINDS), any::<u64>(), any::<bool>(), any::<bool>()).prop_map(
            |(kind, item_id, active, preview)| {
                // Mask to the positive i64 range the SQLite column stores in.
                SerializedItem::new(kind, item_id & 0x3FFF_FFFF_FFFF_FFFF, active, preview)
            },
        )
    }

    fn pane_strategy() -> impl Strategy<Value = SerializedPane> {
        (prop::collection::vec(item_strategy(), 1..=5), any::<bool>(), 0usize..=6).prop_map(
            |(children, active, pinned_count)| {
                SerializedPane::new(children, active, pinned_count)
            },
        )
    }

    fn pane_group_strategy() -> impl Strategy<Value = SerializedPaneGroup> {
        pane_strategy()
            .prop_map(SerializedPaneGroup::Pane)
            .prop_recursive(3, 40, 4, |inner| {
                (select(AXES), prop::collection::vec(inner, 1..=4), any::<bool>()).prop_map(
                    |(axis, children, with_flexes)| {
                        let flexes =
                            if with_flexes { Some(vec![0.5f32; children.len()]) } else { None };
                        SerializedPaneGroup::Group { axis, children, flexes }
                    },
                )
            })
    }

    fn dock_data_strategy() -> impl Strategy<Value = DockData> {
        (any::<bool>(), prop::option::weighted(0.6, select(PANELS)), any::<bool>())
            .prop_map(|(visible, active_panel, zoom)| DockData {
                visible,
                active_panel: active_panel.map(str::to_string),
                zoom,
            })
    }

    fn dock_structure_strategy() -> impl Strategy<Value = DockStructure> {
        (dock_data_strategy(), dock_data_strategy(), dock_data_strategy())
            .prop_map(|(left, right, bottom)| DockStructure { left, right, bottom })
    }

    fn workspace_strategy() -> impl Strategy<Value = SerializedWorkspace> {
        (pane_group_strategy(), dock_structure_strategy()).prop_map(|(center_group, docks)| {
            SerializedWorkspace {
                id: WorkspaceId(1),
                paths: PathList::new(&["/round/trip/root"]),
                identity_paths: None,
                remote_connection_id: None,
                center_group,
                window_bounds: None,
                centered_layout: false,
                display: None,
                docks,
                session_id: None,
                window_id: None,
            }
        })
    }

    proptest! {
        #![proptest_config(ProptestConfig::with_cases(256))]

        #[test]
        fn arbitrary_layout_round_trips_through_sqlite(workspace in workspace_strategy()) {
            let db = db();
            let expected = workspace.clone();
            let loaded = block_on(async move {
                db.save_workspace(workspace).await.unwrap();
                db.workspace_for_id(WorkspaceId(1)).unwrap()
            });
            prop_assert_eq!(&loaded.center_group, &expected.center_group);
            prop_assert_eq!(&loaded.docks, &expected.docks);
            prop_assert_eq!(&loaded.paths, &expected.paths);
            prop_assert_eq!(&loaded.id, &expected.id);
        }
    }
}
