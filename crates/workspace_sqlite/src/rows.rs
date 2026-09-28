//! sqlez `Bind`/`Column` adapters for the neutral layout types.
//!
//! `workspace_core`'s persistence model must stay database-free, and the
//! orphan rule forbids implementing sqlez traits for its types from here, so
//! every database-shaped value is a newtype in this module.

use anyhow::Result;
use db::sqlez::{
    bindable::{Bind, Column, StaticColumnCount},
    statement::Statement,
};
use workspace_core::{
    dock::{DockData, DockStructure},
    layout::{SerializedItem, SerializedWindowBounds},
};

/// `left_dock_visible, left_dock_active_panel, left_dock_zoom` and siblings.
pub struct DockDataRow<'a>(pub &'a DockData);

impl StaticColumnCount for DockDataRow<'_> {
    fn column_count() -> usize {
        3
    }
}

impl Bind for DockDataRow<'_> {
    fn bind(&self, statement: &Statement, start_index: i32) -> Result<i32> {
        let next_index = statement.bind(&self.0.visible, start_index)?;
        let next_index = statement.bind(&self.0.active_panel, next_index)?;
        statement.bind(&self.0.zoom, next_index)
    }
}

fn read_dock_data(statement: &mut Statement, start_index: i32) -> Result<(DockData, i32)> {
    let (visible, next_index) = Option::<bool>::column(statement, start_index)?;
    let (active_panel, next_index) = Option::<String>::column(statement, next_index)?;
    let (zoom, next_index) = Option::<bool>::column(statement, next_index)?;
    Ok((
        DockData {
            visible: visible.unwrap_or(false),
            active_panel,
            zoom: zoom.unwrap_or(false),
        },
        next_index,
    ))
}

/// All nine dock columns of the `workspaces` row.
pub struct DockRow(pub DockStructure);

impl StaticColumnCount for DockRow {
    fn column_count() -> usize {
        9
    }
}

impl Bind for DockRow {
    fn bind(&self, statement: &Statement, start_index: i32) -> Result<i32> {
        let next_index = statement.bind(&DockDataRow(&self.0.left), start_index)?;
        let next_index = statement.bind(&DockDataRow(&self.0.right), next_index)?;
        statement.bind(&DockDataRow(&self.0.bottom), next_index)
    }
}

impl Column for DockRow {
    fn column(statement: &mut Statement, start_index: i32) -> Result<(Self, i32)> {
        let (left, next_index) = read_dock_data(statement, start_index)?;
        let (right, next_index) = read_dock_data(statement, next_index)?;
        let (bottom, next_index) = read_dock_data(statement, next_index)?;
        Ok((DockRow(DockStructure { left, right, bottom }), next_index))
    }
}

/// `window_state, window_x, window_y, window_width, window_height`.
pub struct WindowBoundsRow(pub SerializedWindowBounds);

impl StaticColumnCount for WindowBoundsRow {
    fn column_count() -> usize {
        5
    }
}

impl Bind for WindowBoundsRow {
    fn bind(&self, statement: &Statement, start_index: i32) -> Result<i32> {
        let (state, x, y, width, height) = self.0.parts();
        let next_index = statement.bind(&state, start_index)?;
        statement.bind(&(x, y, width, height), next_index)
    }
}

impl Column for WindowBoundsRow {
    fn column(statement: &mut Statement, start_index: i32) -> Result<(Self, i32)> {
        let (state, next_index) = String::column(statement, start_index)?;
        let ((x, y, width, height), next_index) =
            <(i32, i32, i32, i32)>::column(statement, next_index)?;
        let bounds = SerializedWindowBounds::from_parts(&state, x, y, width, height)?;
        Ok((WindowBoundsRow(bounds), next_index))
    }
}

/// `kind, item_id, active, preview` for an insert.
pub struct ItemRow<'a>(pub &'a SerializedItem);

impl StaticColumnCount for ItemRow<'_> {
    fn column_count() -> usize {
        4
    }
}

impl Bind for ItemRow<'_> {
    fn bind(&self, statement: &Statement, start_index: i32) -> Result<i32> {
        let next_index = statement.bind(&self.0.kind, start_index)?;
        let next_index = statement.bind(&self.0.item_id, next_index)?;
        let next_index = statement.bind(&self.0.active, next_index)?;
        statement.bind(&self.0.preview, next_index)
    }
}

/// The same four columns read back out.
pub struct ItemRowOut(pub SerializedItem);

impl StaticColumnCount for ItemRowOut {
    fn column_count() -> usize {
        4
    }
}

impl Column for ItemRowOut {
    fn column(statement: &mut Statement, start_index: i32) -> Result<(Self, i32)> {
        let (kind, next_index) = std::sync::Arc::<str>::column(statement, start_index)?;
        let (item_id, next_index) = u64::column(statement, next_index)?;
        let (active, next_index) = bool::column(statement, next_index)?;
        let (preview, next_index) = bool::column(statement, next_index)?;
        Ok((
            ItemRowOut(SerializedItem::new(kind, item_id, active, preview)),
            next_index,
        ))
    }
}
