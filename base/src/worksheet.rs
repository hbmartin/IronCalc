use std::borrow::Cow;

use crate::constants::{self, LAST_COLUMN, LAST_ROW};
use crate::expressions::types::CellReferenceIndex;
use crate::expressions::utils::{is_valid_column_number, is_valid_row};
use crate::merged_cells::MergeIndex;
use crate::model::CellStructure;
use crate::sheet_data::{CseBeforeImage, SavedCseCell};
use crate::{expressions::token::Error, types::*};

#[derive(Debug, PartialEq, Eq, Clone)]
pub struct WorksheetDimension {
    pub min_row: i32,
    pub max_row: i32,
    pub min_column: i32,
    pub max_column: i32,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum NavigationDirection {
    Left,
    Right,
    Up,
    Down,
}

impl Worksheet {
    pub fn get_name(&self) -> String {
        self.name.clone()
    }

    pub fn get_sheet_id(&self) -> u32 {
        self.sheet_id
    }

    pub fn set_name(&mut self, name: &str) {
        self.name = name.to_string();
    }

    /// The cell at a position, if there is one. It is borrowed from the sheet
    /// if the sheet holds it as a cell, and made for the occasion if it holds
    /// it as a number (see `SheetData`): either way it reads as a `&Cell`.
    pub fn cell(&self, row: i32, column: i32) -> Option<Cow<'_, Cell>> {
        self.sheet_data.cell(row, column)
    }

    pub(crate) fn cell_mut(&mut self, row: i32, column: i32) -> Option<&mut Cell> {
        self.sheet_data.cell_mut(row, column)
    }

    pub(crate) fn update_cell(
        &mut self,
        row: i32,
        column: i32,
        new_cell: Cell,
    ) -> Result<(), String> {
        // validate row and column arg before updating cell of worksheet
        if !is_valid_row(row) || !is_valid_column_number(column) {
            return Err("Incorrect row or column".to_string());
        }

        self.sheet_data.set_cell(row, column, new_cell);
        Ok(())
    }

    /// Historical spill children are derived data. A later edit or another
    /// spill can occupy their old position before a range is restored.
    pub(crate) fn restore_replay_cell(
        &mut self,
        row: i32,
        column: i32,
        cell: Cell,
        merged: bool,
    ) -> Result<(), String> {
        if let Cell::SpillCell { a: owner, .. } = &cell {
            let available = match self.cell(row, column).as_deref() {
                None | Some(Cell::EmptyCell { .. }) => true,
                Some(Cell::SpillCell { a, .. }) => a == owner,
                _ => false,
            };
            if !available || merged {
                return Ok(());
            }
        }
        self.update_cell(row, column, cell)
    }

    // See: get_style_for_cell
    fn get_row_column_style(&self, row_index: i32, column_index: i32) -> i32 {
        let rows = &self.rows;
        for row in rows {
            if row.r == row_index {
                if row.custom_format {
                    return row.s;
                }
                break;
            }
        }
        let cols = &self.cols;
        for column in cols.iter() {
            let min = column.min;
            let max = column.max;
            if column_index >= min && column_index <= max {
                return column.style.unwrap_or(0);
            }
        }
        0
    }

    pub fn get_style(&self, row: i32, column: i32) -> i32 {
        match self.sheet_data.cell(row, column) {
            Some(cell) => cell.get_style(),
            None => self.get_row_column_style(row, column),
        }
    }

    pub fn set_style(&mut self, style_index: i32) -> Result<(), String> {
        self.cols = vec![Col {
            min: 1,
            max: constants::LAST_COLUMN,
            width: constants::DEFAULT_COLUMN_WIDTH,
            custom_width: false,
            style: Some(style_index),
            hidden: false,
        }];
        Ok(())
    }

    pub fn set_column_style(&mut self, column: i32, style_index: i32) -> Result<(), String> {
        let width = self
            .get_column_width(column)
            .unwrap_or(constants::DEFAULT_COLUMN_WIDTH);
        let hidden = self.is_column_hidden(column)?;
        self.set_column_width_and_style(column, width, hidden, Some(style_index))
    }

    pub fn set_row_style(&mut self, row: i32, style_index: i32) -> Result<(), String> {
        // FIXME: This is a HACK
        let custom_format = style_index != 0;
        for r in self.rows.iter_mut() {
            if r.r == row {
                r.s = style_index;
                r.custom_format = custom_format;
                return Ok(());
            }
        }
        self.rows.push(Row {
            height: constants::DEFAULT_ROW_HEIGHT / constants::ROW_HEIGHT_FACTOR,
            r: row,
            custom_format,
            custom_height: false,
            s: style_index,
            hidden: false,
        });
        Ok(())
    }

    pub fn delete_row_style(&mut self, row: i32) -> Result<(), String> {
        let mut index = None;
        for (i, r) in self.rows.iter().enumerate() {
            if r.r == row {
                index = Some(i);
                break;
            }
        }
        if let Some(i) = index {
            if let Some(r) = self.rows.get_mut(i) {
                r.s = 0;
                r.custom_format = false;
            }
        }
        Ok(())
    }

    pub fn delete_column_style(&mut self, column: i32) -> Result<(), String> {
        if !is_valid_column_number(column) {
            return Err(format!("Column number '{column}' is not valid."));
        }
        let cols = &mut self.cols;

        let mut index = 0;
        let mut split = false;
        for c in cols.iter_mut() {
            let min = c.min;
            let max = c.max;
            if min <= column && column <= max {
                //
                split = true;
                break;
            }
            if column < min {
                // We passed, there is nothing to delete
                break;
            }
            index += 1;
        }
        if split {
            let min = cols[index].min;
            let max = cols[index].max;
            let custom_width = cols[index].custom_width;
            let width = cols[index].width;
            let pre = Col {
                min,
                max: column - 1,
                width,
                custom_width,
                style: cols[index].style,
                hidden: cols[index].hidden,
            };
            let col = Col {
                min: column,
                max: column,
                width,
                custom_width,
                style: None,
                hidden: false,
            };
            let post = Col {
                min: column + 1,
                max,
                width,
                custom_width,
                style: cols[index].style,
                hidden: cols[index].hidden,
            };
            cols.remove(index);
            if column != max {
                cols.insert(index, post);
            }
            if custom_width {
                cols.insert(index, col);
            }
            if column != min {
                cols.insert(index, pre);
            }
        }
        Ok(())
    }

    pub fn set_cell_style(
        &mut self,
        row: i32,
        column: i32,
        style_index: i32,
    ) -> Result<(), String> {
        let _writes = self.sheet_data.style_writes();
        match self.cell_mut(row, column) {
            Some(cell) => {
                cell.set_style(style_index);
            }
            None => {
                self.cell_clear_contents_with_style(row, column, style_index)?;
            }
        }
        Ok(())

        // TODO: cleanup check if the old cell style is still in use
    }

    pub(crate) fn reset_explicit_style(&mut self, row: i32, column: i32) -> Result<(), String> {
        let inherited = self.get_row_column_style(row, column);
        match self.cell(row, column).as_deref() {
            Some(Cell::EmptyCell { .. }) => {
                let _writes = self.sheet_data.style_writes();
                self.sheet_data.remove_cell(row, column);
            }
            Some(cell) if cell.get_style() != inherited => {
                self.set_cell_style(row, column, inherited)?
            }
            _ => {}
        }
        Ok(())
    }

    pub fn set_cell_with_formula(
        &mut self,
        row: i32,
        column: i32,
        index: i32,
        style: i32,
    ) -> Result<(), String> {
        let cell = Cell::new_formula(index, style);
        self.update_cell(row, column, cell)
    }

    pub fn set_cell_with_dynamic_formula(
        &mut self,
        row: i32,
        column: i32,
        index: i32,
        style: i32,
        width: i32,
        height: i32,
    ) -> Result<(), String> {
        let cell = Cell::ArrayFormula {
            f: index,
            s: style,
            r: (width, height),
            kind: ArrayKind::Dynamic,
            v: FormulaValue::Unevaluated,
        };
        self.update_cell(row, column, cell)
    }

    pub fn set_cell_with_array_formula(
        &mut self,
        row: i32,
        column: i32,
        index: i32,
        style: i32,
        width: i32,
        height: i32,
    ) -> Result<(), String> {
        let cell = Cell::ArrayFormula {
            f: index,
            s: style,
            r: (width, height),
            kind: ArrayKind::Cse,
            v: FormulaValue::Unevaluated,
        };
        self.update_cell(row, column, cell)
    }

    /// Sets a number in a cell. The number has to be finite: no cell holds a
    /// NaN or an infinity, and the cell is left as it was if given one.
    pub fn set_cell_with_number(
        &mut self,
        row: i32,
        column: i32,
        value: f64,
        style: i32,
    ) -> Result<(), String> {
        if !value.is_finite() {
            return Err(format!("A cell cannot hold the number {value}"));
        }
        let cell = Cell::new_number(value, style);
        self.update_cell(row, column, cell)
    }

    pub fn set_cell_with_string(
        &mut self,
        row: i32,
        column: i32,
        index: i32,
        style: i32,
    ) -> Result<(), String> {
        let cell = Cell::new_string(index, style);
        self.update_cell(row, column, cell)
    }

    pub fn set_cell_with_boolean(
        &mut self,
        row: i32,
        column: i32,
        value: bool,
        style: i32,
    ) -> Result<(), String> {
        let cell = Cell::new_boolean(value, style);
        self.update_cell(row, column, cell)
    }

    pub fn set_cell_with_error(
        &mut self,
        row: i32,
        column: i32,
        error: Error,
        style: i32,
    ) -> Result<(), String> {
        let cell = Cell::new_error(error, style);
        self.update_cell(row, column, cell)
    }

    pub fn cell_clear_contents(&mut self, row: i32, column: i32) -> Result<(), String> {
        let s = self.get_style(row, column);
        let cell = Cell::EmptyCell { s };
        self.update_cell(row, column, cell)
    }

    pub(crate) fn vacant_cse_child(cell: Option<&Cell>, strings: &[String]) -> bool {
        match cell {
            None | Some(Cell::EmptyCell { .. }) => true,
            Some(Cell::SharedString { si, .. }) => {
                strings.get(*si as usize).is_some_and(String::is_empty)
            }
            _ => false,
        }
    }

    pub(crate) fn capture_cse_before_image(
        &self,
        (row, column): (i32, i32),
        (width, height): (i32, i32),
        string_count: usize,
    ) -> Option<CseBeforeImage> {
        let bottom = row.checked_add(height)?.checked_sub(1)?;
        let right = column.checked_add(width)?.checked_sub(1)?;
        if width < 1
            || height < 1
            || row < 1
            || column < 1
            || bottom > LAST_ROW
            || right > LAST_COLUMN
        {
            return None;
        }
        let mut cells = std::collections::HashMap::new();
        for (r, c, cell) in self.sheet_data.cells_in_rect(row, bottom, column, right) {
            match cell.as_ref() {
                Cell::ArrayFormula {
                    kind: ArrayKind::Cse,
                    ..
                } => return None,
                // Dynamic spills are derived and recomputed, so they are never
                // saved. Relocation relies on this: it keeps saved values as is,
                // and a saved spill's anchor would go stale when rows move.
                Cell::SpillCell { a, .. } => {
                    if matches!(
                        self.cell(a.0, a.1).as_deref(),
                        Some(Cell::ArrayFormula {
                            kind: ArrayKind::Cse,
                            ..
                        })
                    ) {
                        return None;
                    }
                }
                Cell::EmptyCell { .. } => {}
                Cell::CellFormula { f, v, .. } | Cell::ArrayFormula { f, v, .. } => {
                    cells.insert(
                        (r, c),
                        SavedCseCell::Formula {
                            text: self.shared_formulas.get(*f as usize)?.clone(),
                            dynamic: matches!(&*cell, Cell::ArrayFormula { .. }),
                            value: v.clone(),
                        },
                    );
                }
                Cell::SharedString { si, .. } if *si as usize >= string_count => return None,
                _ => {
                    cells.insert((r, c), SavedCseCell::Value(cell.into_owned()));
                }
            }
        }
        Some(CseBeforeImage {
            extent: (width, height),
            cells,
            styles: Default::default(),
        })
    }

    /// A CSE can fill vacant or already owned positions, including legacy
    /// empty strings. Its declared range alone does not confer ownership.
    pub(crate) fn cse_can_fill(
        &self,
        (row, column): (i32, i32),
        (width, height): (i32, i32),
        strings: &[String],
        merges: Option<&MergeIndex>,
    ) -> bool {
        let bottom = row.saturating_add(height);
        let right = column.saturating_add(width);
        row >= 1
            && column >= 1
            && width >= 1
            && height >= 1
            && bottom <= LAST_ROW + 1
            && right <= LAST_COLUMN + 1
            && (self.merged_cells.is_empty()
                || match merges {
                    Some(merges) => {
                        !merges.covers_child(row, column)
                            && !merges.intersects_spill_children(row, column, (width, height))
                    }
                    None => {
                        !self.is_covered_cell(row, column)
                            && !self.merge_intersects_spill_children(row, column, (width, height))
                    }
                })
            && self.cse_children_are_writable((row, column), (width, height), strings)
    }

    /// Recheck ownership in a validated footprint after evaluating dependencies.
    pub(crate) fn cse_children_are_writable(
        &self,
        (row, column): (i32, i32),
        (width, height): (i32, i32),
        strings: &[String],
    ) -> bool {
        self.sheet_data
            .cells_in_rect(row, row + height - 1, column, column + width - 1)
            .all(|(r, c, cell)| {
                (r, c) == (row, column)
                    || matches!(&*cell, Cell::SpillCell { a, .. } if *a == (row, column))
                    || Self::vacant_cse_child(Some(&cell), strings)
            })
    }

    pub(crate) fn mark_cse_blocked(&mut self, anchor: (i32, i32), extent: (i32, i32)) {
        self.clear_spill_children(anchor, extent);
        if let Some(Cell::ArrayFormula { v, .. }) = self.cell_mut(anchor.0, anchor.1) {
            *v = FormulaValue::new_error(
                Error::SPILL,
                String::new(),
                "The fixed-size array range is obstructed".into(),
            );
        }
    }

    pub(crate) fn repair_replayed_cse(
        &mut self,
        anchor: (i32, i32),
        extent: (i32, i32),
        strings: &[String],
    ) -> Result<(), String> {
        if !self.cse_can_fill(anchor, extent, strings, None) {
            self.mark_cse_blocked(anchor, extent);
            return Ok(());
        }
        for row in anchor.0..anchor.0 + extent.1 {
            for column in anchor.1..anchor.1 + extent.0 {
                if (row, column) == anchor
                    || matches!(self.cell(row, column).as_deref(),
                        Some(Cell::SpillCell { a, .. }) if *a == anchor)
                {
                    continue;
                }
                let s = self.get_style(row, column);
                self.update_cell(
                    row,
                    column,
                    Cell::SpillCell {
                        a: anchor,
                        s,
                        v: SpillValue::Text(String::new()),
                    },
                )?;
            }
        }
        Ok(())
    }

    /// Clear derived spill children while preserving cells owned by someone else.
    pub(crate) fn clear_spill_children(&mut self, anchor: (i32, i32), extent: (i32, i32)) {
        self.clear_spill_children_outside(anchor, extent, (1, 1));
    }

    pub(crate) fn clear_spill_children_outside(
        &mut self,
        anchor: (i32, i32),
        extent: (i32, i32),
        keep: (i32, i32),
    ) {
        let (row, column) = anchor;
        let (width, height) = extent;
        let last_row = row.saturating_add(height.saturating_sub(1)).min(LAST_ROW);
        let last_column = column
            .saturating_add(width.saturating_sub(1))
            .min(LAST_COLUMN);
        if width <= keep.0 && height <= keep.1 {
            return;
        }
        let keep_row_end = row.saturating_add(keep.1);
        let keep_column_end = column.saturating_add(keep.0);
        if row < 1 || column < 1 || row > last_row || column > last_column {
            return;
        }
        let mut columns = Vec::new();
        for r in self.sheet_data.populated_rows_between(row, last_row) {
            columns.extend(
                self.sheet_data
                    .cells_in_row_between(r, column, last_column)
                    .filter_map(|(c, cell)| {
                        ((r >= keep_row_end || c >= keep_column_end)
                            && matches!(&*cell, Cell::SpillCell { a, .. } if *a == anchor))
                        .then_some(c)
                    }),
            );
            for c in columns.drain(..) {
                let _ = self.cell_clear_contents(r, c);
            }
        }
    }

    pub fn cell_clear_contents_with_style(
        &mut self,
        row: i32,
        column: i32,
        style: i32,
    ) -> Result<(), String> {
        let cell = Cell::EmptyCell { s: style };
        self.update_cell(row, column, cell)
    }

    /// Returns the merged cell containing (row, column), if any
    pub fn merged_cell_containing(&self, row: i32, column: i32) -> Option<&MergedCell> {
        self.merged_cells.iter().find(|m| m.contains(row, column))
    }

    pub(crate) fn merge_intersects_spill_children(
        &self,
        row: i32,
        column: i32,
        (width, height): (i32, i32),
    ) -> bool {
        width > 0
            && height > 0
            && width <= LAST_COLUMN.saturating_sub(column).saturating_add(1)
            && height <= LAST_ROW.saturating_sub(row).saturating_add(1)
            && (width > 1 || height > 1)
            && self.merged_cells.iter().any(|merge| {
                (width > 1 && merge.intersects(row, column + 1, width - 1, 1))
                    || (height > 1 && merge.intersects(row + 1, column, width, height - 1))
            })
    }

    /// Returns true if (row, column) is inside a merged range but is not its anchor
    pub fn is_covered_cell(&self, row: i32, column: i32) -> bool {
        match self.merged_cell_containing(row, column) {
            Some(m) => m.row != row || m.column != column,
            None => false,
        }
    }

    /// Returns the anchor of the merged cell containing (row, column),
    /// or (row, column) itself if the cell is not merged
    pub fn merge_anchor(&self, row: i32, column: i32) -> (i32, i32) {
        match self.merged_cell_containing(row, column) {
            Some(m) => (m.row, m.column),
            None => (row, column),
        }
    }

    pub fn set_frozen_rows(&mut self, frozen_rows: i32) -> Result<(), String> {
        if frozen_rows < 0 {
            return Err("Frozen rows cannot be negative".to_string());
        }
        if frozen_rows >= constants::LAST_ROW {
            return Err("Too many rows".to_string());
        }
        self.frozen_rows = frozen_rows;
        Ok(())
    }

    pub fn set_frozen_columns(&mut self, frozen_columns: i32) -> Result<(), String> {
        if frozen_columns < 0 {
            return Err("Frozen columns cannot be negative".to_string());
        }
        if frozen_columns >= constants::LAST_COLUMN {
            return Err("Too many columns".to_string());
        }
        self.frozen_columns = frozen_columns;
        Ok(())
    }

    /// Changes the hidden status of a row.
    pub fn set_row_hidden(&mut self, row: i32, hidden: bool) -> Result<(), String> {
        if !is_valid_row(row) {
            return Err(format!("Row number '{row}' is not valid."));
        }

        let rows = &mut self.rows;
        for r in rows.iter_mut() {
            if r.r == row {
                r.hidden = hidden;
                return Ok(());
            }
        }
        rows.push(Row {
            height: constants::DEFAULT_ROW_HEIGHT / constants::ROW_HEIGHT_FACTOR,
            r: row,
            custom_format: false,
            custom_height: false,
            s: 0,
            hidden,
        });
        Ok(())
    }

    /// Changes the height of a row.
    ///   * If the row does not a have a style we add it.
    ///   * If it has we modify the height and make sure it is applied.
    ///
    /// Fails if row index is outside allowed range or height is negative.
    pub fn set_row_height(&mut self, row: i32, height: f64) -> Result<(), String> {
        if !is_valid_row(row) {
            return Err(format!("Row number '{row}' is not valid."));
        }
        if height < 0.0 {
            return Err(format!("Can not set a negative height: {height}"));
        }
        let hidden = self.is_row_hidden(row)?;
        let rows = &mut self.rows;
        for r in rows.iter_mut() {
            if r.r == row {
                r.height = height / constants::ROW_HEIGHT_FACTOR;
                r.custom_height = true;
                return Ok(());
            }
        }
        rows.push(Row {
            height: height / constants::ROW_HEIGHT_FACTOR,
            r: row,
            custom_format: false,
            custom_height: true,
            s: 0,
            hidden,
        });
        Ok(())
    }

    /// Changes the width of a column.
    ///   * If the column does not a have a width we simply add it
    ///   * If it has, it might be part of a range and we need to split the range.
    ///
    /// Fails if column index is outside allowed range or width is negative.
    pub fn set_column_width(&mut self, column: i32, width: f64) -> Result<(), String> {
        let style = self.get_column_style(column)?;
        let hidden = self.is_column_hidden(column)?;
        self.set_column_width_and_style(column, width, hidden, style)
    }

    pub fn set_column_hidden(&mut self, column: i32, hidden: bool) -> Result<(), String> {
        let width = self
            .get_actual_column_width(column)
            .unwrap_or(constants::DEFAULT_COLUMN_WIDTH);
        let style = self.get_column_style(column)?;
        self.set_column_width_and_style(column, width, hidden, style)
    }

    pub(crate) fn set_column_width_and_style(
        &mut self,
        column: i32,
        width: f64,
        hidden: bool,
        style: Option<i32>,
    ) -> Result<(), String> {
        if !is_valid_column_number(column) {
            return Err(format!("Column number '{column}' is not valid."));
        }
        if width < 0.0 {
            return Err(format!("Can not set a negative width: {width}"));
        }
        let cols = &mut self.cols;
        let mut col = Col {
            min: column,
            max: column,
            width: width / constants::COLUMN_WIDTH_FACTOR,
            custom_width: width != constants::DEFAULT_COLUMN_WIDTH,
            style,
            hidden,
        };
        let mut index = 0;
        let mut split = false;
        for c in cols.iter_mut() {
            let min = c.min;
            let max = c.max;
            if min <= column && column <= max {
                if min == column && max == column {
                    c.style = style;
                    c.width = width / constants::COLUMN_WIDTH_FACTOR;
                    c.custom_width = width != constants::DEFAULT_COLUMN_WIDTH;
                    c.hidden = hidden;
                    return Ok(());
                }
                split = true;
                break;
            }
            if column < min {
                // We passed, we should insert at index
                break;
            }
            index += 1;
        }
        if split {
            let min = cols[index].min;
            let max = cols[index].max;
            let pre = Col {
                min,
                max: column - 1,
                width: cols[index].width,
                custom_width: cols[index].custom_width,
                style: cols[index].style,
                hidden: cols[index].hidden,
            };
            let post = Col {
                min: column + 1,
                max,
                width: cols[index].width,
                custom_width: cols[index].custom_width,
                style: cols[index].style,
                hidden: cols[index].hidden,
            };
            col.style = cols[index].style;
            cols.remove(index);
            if column != max {
                cols.insert(index, post);
            }
            cols.insert(index, col);
            if column != min {
                cols.insert(index, pre);
            }
        } else {
            cols.insert(index, col);
        }
        Ok(())
    }

    /// Return the width of a column in pixels
    pub fn get_column_width(&self, column: i32) -> Result<f64, String> {
        if !is_valid_column_number(column) {
            return Err(format!("Column number '{column}' is not valid."));
        }

        let cols = &self.cols;
        for col in cols {
            let min = col.min;
            let max = col.max;
            if column >= min && column <= max {
                if col.hidden {
                    return Ok(0.0);
                }
                if col.custom_width {
                    return Ok(col.width * constants::COLUMN_WIDTH_FACTOR);
                }
                break;
            }
        }
        Ok(constants::DEFAULT_COLUMN_WIDTH)
    }

    /// Return the actual width of a column in pixels, ignoring hidden status
    pub fn get_actual_column_width(&self, column: i32) -> Result<f64, String> {
        if !is_valid_column_number(column) {
            return Err(format!("Column number '{column}' is not valid."));
        }

        let cols = &self.cols;
        for col in cols {
            let min = col.min;
            let max = col.max;
            if column >= min && column <= max {
                if col.custom_width {
                    return Ok(col.width * constants::COLUMN_WIDTH_FACTOR);
                }
                break;
            }
        }
        Ok(constants::DEFAULT_COLUMN_WIDTH)
    }

    /// Returns true if the column is hidden
    pub fn is_column_hidden(&self, column: i32) -> Result<bool, String> {
        if !is_valid_column_number(column) {
            return Err(format!("Column number '{column}' is not valid."));
        }

        let cols = &self.cols;
        for col in cols {
            let min = col.min;
            let max = col.max;
            if column >= min && column <= max {
                return Ok(col.hidden);
            }
        }
        Ok(false)
    }

    /// Returns if a row is hidden
    pub fn is_row_hidden(&self, row: i32) -> Result<bool, String> {
        if !is_valid_row(row) {
            return Err(format!("Row number '{row}' is not valid."));
        }
        let rows = &self.rows;
        for r in rows {
            if r.r == row {
                return Ok(r.hidden);
            }
        }
        Ok(false)
    }

    /// Returns the column style index if present
    pub fn get_column_style(&self, column: i32) -> Result<Option<i32>, String> {
        if !is_valid_column_number(column) {
            return Err(format!("Column number '{column}' is not valid."));
        }

        let cols = &self.cols;
        for col in cols {
            let min = col.min;
            let max = col.max;
            if column >= min && column <= max {
                return Ok(col.style);
            }
        }
        Ok(None)
    }

    // Returns non empty cells in a column
    pub(crate) fn column_cell_references(
        &self,
        column: i32,
    ) -> Result<Vec<CellReferenceIndex>, String> {
        let mut column_cell_references: Vec<CellReferenceIndex> = Vec::new();
        if !is_valid_column_number(column) {
            return Err(format!("Column number '{column}' is not valid."));
        }

        for row in self.sheet_data.rows() {
            if self.cell(row, column).is_some() {
                column_cell_references.push(CellReferenceIndex {
                    sheet: self.sheet_id,
                    row,
                    column,
                });
            }
        }
        Ok(column_cell_references)
    }

    pub(crate) fn remove_cell(&mut self, row: i32, column: i32) -> Result<(), String> {
        self.sheet_data.remove_cell(row, column);
        Ok(())
    }

    /// Returns the height of a row in pixels
    pub fn row_height(&self, row: i32) -> Result<f64, String> {
        if !is_valid_row(row) {
            return Err(format!("Row number '{row}' is not valid."));
        }

        let rows = &self.rows;
        for r in rows {
            if r.r == row {
                if r.hidden {
                    return Ok(0.0);
                }
                return Ok(r.height * constants::ROW_HEIGHT_FACTOR);
            }
        }
        Ok(constants::DEFAULT_ROW_HEIGHT)
    }

    /// Calculates the bounds of the stored cells using row chunk summaries.
    pub fn dimension(&self) -> WorksheetDimension {
        self.sheet_data.used_bounds()
    }

    /// Returns true if cell is completely empty.
    /// Cell with formula that evaluates to empty string is not considered empty.
    pub fn is_empty_cell(&self, row: i32, column: i32) -> Result<bool, String> {
        if !is_valid_column_number(column) || !is_valid_row(row) {
            return Err("Row or column is outside valid range.".to_string());
        }

        let is_empty = match self.sheet_data.cell(row, column) {
            Some(cell) => matches!(*cell, Cell::EmptyCell { .. }),
            None => true,
        };

        Ok(is_empty)
    }

    // Returns:
    // - If it is an anchor for a dynamic array => full range
    // - If it is an anchor for an array formula => full range
    // - If it is a single cell with a formula => SingleCell
    // - If it is a single cell without formula => Error
    // - If it is a spill cell => Error
    // - Any other case => Error
    pub(crate) fn get_cell_spill(&self, row: i32, column: i32) -> Result<(i32, i32), String> {
        if !is_valid_column_number(column) || !is_valid_row(row) {
            return Err("Row or column is outside valid range.".to_string());
        }

        let cell = match self.cell(row, column) {
            Some(c) => c,
            None => return Err("Cell does not exist.".to_string()),
        };
        match &*cell {
            Cell::ArrayFormula { r, .. } => Ok((r.0, r.1)),
            Cell::CellFormula { .. } => Ok((1, 1)),
            _ => Err("Cell does not contain a formula.".to_string()),
        }
    }

    /// Returns true if cell is part of an array formula. This includes both anchor and spill cells.
    pub(crate) fn get_cell_structure(
        &self,
        row: i32,
        column: i32,
    ) -> Result<CellStructure, String> {
        if !is_valid_column_number(column) || !is_valid_row(row) {
            return Err("Row or column is outside valid range.".to_string());
        }

        let cell = match self.cell(row, column) {
            Some(c) => c,
            None => return Ok(CellStructure::SingleCell),
        };
        match &*cell {
            Cell::ArrayFormula {
                r,
                kind: ArrayKind::Cse,
                ..
            } => Ok(CellStructure::ArrayFormula { range: *r }),
            Cell::ArrayFormula {
                r,
                kind: ArrayKind::Dynamic,
                ..
            } => Ok(CellStructure::DynamicFormula { range: *r }),
            Cell::SpillCell { a, .. } => {
                let anchor_cell = match self.cell(a.0, a.1) {
                    Some(c) => c,
                    None => return Err("Invalid spill reference".to_string()),
                };
                match &*anchor_cell {
                    Cell::ArrayFormula {
                        r,
                        kind: ArrayKind::Cse,
                        ..
                    } => Ok(CellStructure::SpillArray {
                        anchor: (a.0, a.1),
                        range: *r,
                    }),
                    Cell::ArrayFormula {
                        r,
                        kind: ArrayKind::Dynamic,
                        ..
                    } => Ok(CellStructure::SpillDynamic {
                        anchor: (a.0, a.1),
                        range: *r,
                    }),
                    _ => Err("Spill cell does not reference an array formula".to_string()),
                }
            }
            _ => Ok(CellStructure::SingleCell),
        }
    }

    /// It provides convenient method for user navigation in the spreadsheet by jumping to edges.
    /// Spreadsheet engines usually allow this method of navigation by using CTRL+arrows.
    /// Behaviour summary:
    /// - if starting cell is empty then find first non empty cell in given direction
    /// - if starting cell is not empty, and neighbour in given direction is empty, then find
    ///   first non empty cell in given direction
    /// - if starting cell is not empty, and neighbour in given direction is also not empty, then
    ///   find last non empty cell in given direction
    pub fn navigate_to_edge_in_direction(
        &self,
        row: i32,
        column: i32,
        direction: NavigationDirection,
    ) -> Result<(i32, i32), String> {
        if !is_valid_column_number(column) || !is_valid_row(row) {
            return Err("Row or column is outside valid range.".to_string());
        }

        // A merged cell behaves as a single cell: stepping out of it starts at
        // its far edge in the direction of travel.
        let start_cell = match self.merged_cell_containing(row, column) {
            Some(m) => match direction {
                NavigationDirection::Left => (row, m.column),
                NavigationDirection::Right => (row, m.last_column()),
                NavigationDirection::Up => (m.row, column),
                NavigationDirection::Down => (m.last_row(), column),
            },
            None => (row, column),
        };
        let neighbour_cell = if let Some(cell) = step_in_direction(start_cell, direction) {
            cell
        } else {
            return Ok((start_cell.0, start_cell.1));
        };

        // The content of a merged cell lives at the anchor: every cell of the
        // range is as empty as the anchor is.
        let is_empty_merge_aware = |row: i32, column: i32| -> Result<bool, String> {
            let (anchor_row, anchor_column) = self.merge_anchor(row, column);
            self.is_empty_cell(anchor_row, anchor_column)
        };

        if is_empty_merge_aware(start_cell.0, start_cell.1)? {
            // Find first non-empty cell or move to the end.
            let found_cells = walk_in_direction(start_cell, direction, |(row, column)| {
                Ok(!is_empty_merge_aware(row, column)?)
            })?;
            Ok(match found_cells.found_cell {
                Some(cell) => cell,
                None => found_cells.previous_cell,
            })
        } else {
            // Neighbour cell is empty     => find FIRST that is NOT empty
            // Neighbour cell is not empty => find LAST  that is NOT empty in sequence
            if is_empty_merge_aware(neighbour_cell.0, neighbour_cell.1)? {
                let found_cells = walk_in_direction(start_cell, direction, |(row, column)| {
                    Ok(!is_empty_merge_aware(row, column)?)
                })?;
                Ok(match found_cells.found_cell {
                    Some(cell) => cell,
                    None => found_cells.previous_cell,
                })
            } else {
                let found_cells = walk_in_direction(start_cell, direction, |(row, column)| {
                    is_empty_merge_aware(row, column)
                })?;
                Ok(found_cells.previous_cell)
            }
        }
    }
}

struct WalkFoundCells {
    /// If cell is found, it contains coordinates of the cell, otherwise None
    found_cell: Option<(i32, i32)>,
    /// Previous cell in chain relative to `found_cell`.
    /// If `found_cell` is None then it's last considered cell.
    previous_cell: (i32, i32),
}

/// Walks in direction until condition is met or boundary reached.
/// Returns tuple `(current_cell, previous_cell)`. `current_cell` is either None or passes predicate
fn walk_in_direction<F>(
    start_cell: (i32, i32),
    direction: NavigationDirection,
    predicate: F,
) -> Result<WalkFoundCells, String>
where
    F: Fn((i32, i32)) -> Result<bool, String>,
{
    let mut previous_cell = start_cell;
    let mut current_cell = step_in_direction(start_cell, direction);
    while let Some(cell) = current_cell {
        if !predicate((cell.0, cell.1))? {
            previous_cell = cell;
            current_cell = step_in_direction(cell, direction);
        } else {
            break;
        }
    }
    Ok(WalkFoundCells {
        found_cell: current_cell,
        previous_cell,
    })
}

/// Returns coordinate of cell in given direction from given cell.
/// Returns `None` if steps over the edge.
fn step_in_direction(
    (row, column): (i32, i32),
    direction: NavigationDirection,
) -> Option<(i32, i32)> {
    if (row == 1 && direction == NavigationDirection::Up)
        || (row == LAST_ROW && direction == NavigationDirection::Down)
        || (column == 1 && direction == NavigationDirection::Left)
        || (column == LAST_COLUMN && direction == NavigationDirection::Right)
    {
        return None;
    }

    Some(match direction {
        NavigationDirection::Left => (row, column - 1),
        NavigationDirection::Right => (row, column + 1),
        NavigationDirection::Up => (row - 1, column),
        NavigationDirection::Down => (row + 1, column),
    })
}
