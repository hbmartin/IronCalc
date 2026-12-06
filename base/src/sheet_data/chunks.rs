//! The rows of a sheet, by position: chunks of consecutive rows, allocated as
//! they are needed.

use std::{
    borrow::Cow,
    sync::{Arc, OnceLock},
};

use bitcode::{Decode, Encode};

use super::row::Row;
use super::{CseBeforeImage, CseBeforeImages};
use crate::constants::{LAST_COLUMN, LAST_ROW};
use crate::{
    display::MutationObserver,
    types::{ArrayKind, Cell},
    worksheet::WorksheetDimension,
};

#[cfg(test)]
thread_local! {static CELL_VISITS: std::cell::Cell<usize> = const {std::cell::Cell::new(0)};}
#[cfg(test)]
fn visit_cell() {
    CELL_VISITS.with(|count| count.set(count.get() + 1));
}

const CHUNK_BITS: u32 = 10;
const CHUNK_ROWS: usize = 1 << CHUNK_BITS;
const CHUNK_MASK: usize = CHUNK_ROWS - 1;

/// The cells of a worksheet, by row and column. Both are 1-indexed.
///
/// A row can exist without cells: `set_row` with no cells creates one. The xlsx
/// importer does that for rows that carry a height or a style and nothing
/// else, and the exporter writes a `<row>` element for every row that exists
/// here, so such rows survive a round trip. Removing the last cell of a row
/// with `remove_cell` removes the row.
///
/// Rows outside the sheet, below 1 or beyond the last row, cannot hold cells:
/// writing to them does nothing and reading them finds nothing.
#[derive(Encode, Decode, Debug, Clone, Default)]
pub struct SheetData {
    /// `chunks[i]` holds rows `i * CHUNK_ROWS ..`, if any of them exists.
    // Arc and Box encode their contents identically. A staged replay copies
    // only the chunks it changes.
    chunks: Vec<Option<Arc<Chunk>>>,
    /// How many rows exist.
    row_count: usize,
    #[bitcode(skip)]
    observer: MutationObserver,
    #[bitcode(skip)]
    cse_before_images: Option<Arc<CseBeforeImages>>,
}

#[derive(Encode, Decode, Debug, Clone)]
struct Chunk {
    /// Always `CHUNK_ROWS` long.
    rows: Vec<Option<Row>>,
    /// How many of them exist. A chunk with none is freed.
    used: usize,
    #[bitcode(skip)]
    bounds: OnceLock<Option<WorksheetDimension>>,
    #[bitcode(skip)]
    arrays: OnceLock<Vec<ArrayAnchor>>,
}

#[derive(Debug, Clone)]
pub(crate) struct ArrayAnchor {
    pub row: i32,
    pub column: i32,
    pub extent: (i32, i32),
    pub kind: ArrayKind,
}

impl Chunk {
    fn new() -> Self {
        let mut rows = Vec::new();
        rows.resize_with(CHUNK_ROWS, || None);
        Chunk {
            rows,
            used: 0,
            bounds: OnceLock::new(),
            arrays: OnceLock::new(),
        }
    }

    fn edit_rows(chunk: &mut Arc<Self>) -> &mut Self {
        let chunk = Arc::make_mut(chunk);
        chunk.bounds.take();
        chunk.arrays.take();
        chunk
    }

    fn bounds(&self) -> Option<&WorksheetDimension> {
        self.bounds
            .get_or_init(|| {
                let mut rows = self.rows.iter().enumerate().filter_map(|(index, row)| {
                    let (first, last) = match row.as_ref()? {
                        Row::Cells(cells) => (cells.first()?.0, cells.last()?.0),
                        Row::Numbers {
                            first_column,
                            values,
                            ..
                        } => (
                            *first_column,
                            *first_column + i32::try_from(values.len()).ok()? - 1,
                        ),
                    };
                    Some((index as i32, first, last))
                });
                let (row, first, last) = rows.next()?;
                let mut bounds = WorksheetDimension {
                    min_row: row,
                    max_row: row,
                    min_column: first,
                    max_column: last,
                };
                for (row, first, last) in rows {
                    bounds.max_row = row;
                    bounds.min_column = bounds.min_column.min(first);
                    bounds.max_column = bounds.max_column.max(last);
                }
                Some(bounds)
            })
            .as_ref()
    }

    fn arrays(&self) -> &[ArrayAnchor] {
        self.arrays.get_or_init(|| {
            let mut arrays = Vec::new();
            for (index, row) in self.rows.iter().enumerate() {
                let Some(Row::Cells(cells)) = row else {
                    continue;
                };
                arrays.extend(cells.iter().filter_map(|(column, cell)| {
                    let Cell::ArrayFormula { r, kind, .. } = cell else {
                        return None;
                    };
                    Some(ArrayAnchor {
                        row: index as i32,
                        column: *column,
                        extent: *r,
                        kind: kind.clone(),
                    })
                }));
            }
            arrays
        })
    }
}

/// The chunk and the place in it of a row, if the row is within the sheet.
#[inline]
fn locate(row: i32) -> Option<(usize, usize)> {
    if !(1..=LAST_ROW).contains(&row) {
        return None;
    }
    let row = row as usize;
    Some((row >> CHUNK_BITS, row & CHUNK_MASK))
}

impl SheetData {
    pub fn new() -> Self {
        Self::default()
    }
    #[cfg(test)]
    pub(crate) fn cell_visits() -> usize {
        CELL_VISITS.with(std::cell::Cell::get)
    }

    pub(crate) fn style_writes(&self) -> crate::display::WriteIntentGuard {
        self.observer
            .write_scope(crate::display::WriteIntent::Style)
    }

    pub(crate) fn observe(&mut self, observer: MutationObserver) {
        self.observer = observer;
    }
    pub(crate) fn observe_removal(&self) {
        if self.observer.active() {
            for (r, c, cell) in self.cells() {
                self.observer.capture(r, c, Some(&cell), self);
            }
        }
    }
    /// Journals a displacement before it happens: each position gets what it
    /// holds now and what it will hold, the cell at `source(position)`.
    fn journal_displacement(
        &self,
        mut positions: Vec<(i32, i32)>,
        source: impl Fn(i32, i32) -> Option<(i32, i32)>,
    ) {
        positions.sort_unstable();
        positions.dedup();
        for (row, column) in positions {
            let old = self.cell(row, column);
            match source(row, column).and_then(|(r, c)| self.cell(r, c)) {
                Some(new) => self
                    .observer
                    .replacement(row, column, old.as_deref(), &new, self),
                None => self.observer.removal(row, column, old.as_deref(), self),
            }
        }
    }

    fn capture(&self, row: i32, column: i32) {
        if self.observer.active() {
            self.observer
                .capture(row, column, self.cell(row, column).as_deref(), self);
        }
    }

    #[inline]
    pub(super) fn row(&self, row: i32) -> Option<&Row> {
        let (chunk, index) = locate(row)?;
        self.chunks.get(chunk)?.as_ref()?.rows[index].as_ref()
    }

    #[inline]
    fn row_mut(&mut self, row: i32) -> Option<&mut Row> {
        let (chunk, index) = locate(row)?;
        Chunk::edit_rows(self.chunks.get_mut(chunk)?.as_mut()?).rows[index].as_mut()
    }

    /// The row, created if it does not exist. `None` outside the sheet.
    fn row_or_insert(&mut self, row: i32) -> Option<&mut Row> {
        let (chunk, index) = locate(row)?;
        if chunk >= self.chunks.len() {
            self.chunks.resize_with(chunk + 1, || None);
        }
        let chunk =
            Chunk::edit_rows(self.chunks[chunk].get_or_insert_with(|| Arc::new(Chunk::new())));
        if chunk.rows[index].is_none() {
            chunk.rows[index] = Some(Row::default());
            chunk.used += 1;
            self.row_count += 1;
        }
        chunk.rows[index].as_mut()
    }

    /// Every row that exists with its number, in ascending order.
    fn rows_in_order(&self) -> impl Iterator<Item = (i32, &Row)> {
        self.chunks
            .iter()
            .enumerate()
            .filter_map(|(chunk_index, chunk)| Some((chunk_index, chunk.as_ref()?)))
            .flat_map(|(chunk_index, chunk)| {
                chunk
                    .rows
                    .iter()
                    .enumerate()
                    .filter_map(move |(index, row)| {
                        let number = (chunk_index << CHUNK_BITS) | index;
                        Some((number as i32, row.as_ref()?))
                    })
            })
    }

    /// The cell at a position, if there is one.
    #[inline]
    pub fn cell(&self, row: i32, column: i32) -> Option<Cow<'_, Cell>> {
        #[cfg(test)]
        visit_cell();
        self.row(row)?.get(column)
    }

    /// The cell at a position, to be changed in place.
    pub fn cell_mut(&mut self, row: i32, column: i32) -> Option<&mut Cell> {
        self.capture(row, column);
        let (chunk, index) = locate(row)?;
        let chunk = Arc::make_mut(self.chunks.get_mut(chunk)?.as_mut()?);
        chunk.arrays.take();
        chunk.rows[index].as_mut()?.get_mut(column)
    }

    /// Puts a cell at a position and returns the one that was there.
    pub fn set_cell(&mut self, row: i32, column: i32, cell: Cell) -> Option<Cell> {
        self.forget_cse_before_image(row, column);
        if self.observer.active() {
            self.observer
                .replacement(row, column, self.cell(row, column).as_deref(), &cell, self);
        }
        self.row_or_insert(row)?.insert(column, cell)
    }

    /// Removes the cell at a position and returns it.
    pub fn remove_cell(&mut self, row: i32, column: i32) -> Option<Cell> {
        self.forget_cse_before_image(row, column);
        if self.observer.active() {
            self.observer
                .removal(row, column, self.cell(row, column).as_deref(), self);
        }
        let row_data = self.row_mut(row)?;
        let cell = row_data.remove(column)?;
        if row_data.is_empty() {
            self.remove_row(row);
        }
        Some(cell)
    }

    pub(crate) fn remember_cse_before_image(
        &mut self,
        row: i32,
        column: i32,
        before: CseBeforeImage,
    ) {
        let images = self.cse_before_images.get_or_insert_with(Default::default);
        Arc::make_mut(images).insert((row, column), Arc::new(before));
    }

    pub(crate) fn cse_before_image(&self, row: i32, column: i32) -> Option<Arc<CseBeforeImage>> {
        self.cse_before_images
            .as_ref()?
            .get(&(row, column))
            .cloned()
    }

    pub(crate) fn clear_cse_before_images(&mut self) {
        self.cse_before_images = None;
    }

    pub(crate) fn has_cse_before_images(&self) -> bool {
        self.cse_before_images.is_some()
    }

    pub(crate) fn rewrite_saved_formulas(&mut self, rewrite: impl FnMut(&str) -> String) {
        super::rewrite_saved_formulas(&mut self.cse_before_images, rewrite);
    }

    pub(crate) fn set_cse_before_images(&mut self, images: Option<Arc<CseBeforeImages>>) {
        self.cse_before_images = images;
    }

    pub(crate) fn take_cse_before_images(&mut self) -> Option<Arc<CseBeforeImages>> {
        self.cse_before_images.take()
    }

    pub(crate) fn restore_cse_before_images(&mut self, images: CseBeforeImages) {
        self.cse_before_images = (!images.is_empty()).then(|| Arc::new(images));
    }

    fn forget_cse_before_image(&mut self, row: i32, column: i32) {
        if let Some(images) = self.cse_before_images.as_mut() {
            if images.contains_key(&(row, column)) {
                Arc::make_mut(images).remove(&(row, column));
            }
            if images.is_empty() {
                self.cse_before_images = None;
            }
        }
    }

    fn forget_row_cse_before_images(&mut self, row: i32) {
        if let Some(images) = self.cse_before_images.as_mut() {
            if images.keys().any(|&(r, _)| r == row) {
                Arc::make_mut(images).retain(|&(r, _), _| r != row);
            }
            if images.is_empty() {
                self.cse_before_images = None;
            }
        }
    }

    /// True if the sheet has no rows.
    pub fn is_empty(&self) -> bool {
        self.row_count == 0
    }

    /// Every cell of the sheet with its row and column, in natural order:
    /// by row, and within a row by column.
    pub fn cells(&self) -> impl Iterator<Item = (i32, i32, Cow<'_, Cell>)> {
        self.rows_in_order().flat_map(|(row, row_data)| {
            row_data.iter().map(move |(column, cell)| {
                #[cfg(test)]
                visit_cell();
                (row, column, cell)
            })
        })
    }

    /// Array formula anchors in sheet order, including anchors without children.
    pub(crate) fn array_anchors(&self) -> impl Iterator<Item = ArrayAnchor> + '_ {
        self.chunks.iter().enumerate().flat_map(|(index, chunk)| {
            chunk
                .iter()
                .flat_map(|chunk| chunk.arrays())
                .map(move |anchor| ArrayAnchor {
                    row: ((index << CHUNK_BITS) as i32) + anchor.row,
                    ..anchor.clone()
                })
        })
    }

    pub(crate) fn used_bounds(&self) -> WorksheetDimension {
        self.chunks
            .iter()
            .enumerate()
            .filter_map(|(index, chunk)| {
                let bounds = chunk.as_ref()?.bounds()?;
                let base = (index << CHUNK_BITS) as i32;
                Some(WorksheetDimension {
                    min_row: base + bounds.min_row,
                    max_row: base + bounds.max_row,
                    min_column: bounds.min_column,
                    max_column: bounds.max_column,
                })
            })
            .reduce(|mut left, right| {
                left.max_row = right.max_row;
                left.min_column = left.min_column.min(right.min_column);
                left.max_column = left.max_column.max(right.max_column);
                left
            })
            .unwrap_or(WorksheetDimension {
                min_row: 1,
                max_row: 1,
                min_column: 1,
                max_column: 1,
            })
    }

    /// The rows that exist, in ascending order.
    pub fn rows(&self) -> Vec<i32> {
        self.rows_in_order().map(|(row, _)| row).collect()
    }

    /// The columns of a row that have cells, in ascending order.
    pub fn columns_in_row(&self, row: i32) -> Vec<i32> {
        match self.row(row) {
            Some(row_data) => row_data.iter().map(|(column, _)| column).collect(),
            None => Vec::new(),
        }
    }

    /// The cells of a row with their column, in ascending order of column.
    pub fn cells_in_row(&self, row: i32) -> Vec<(i32, Cow<'_, Cell>)> {
        match self.row(row) {
            Some(row_data) => row_data.iter().collect(),
            None => Vec::new(),
        }
    }

    /// The cells of a row from `first_column` to `last_column`, both included,
    /// with their column, in ascending order of column. Reading a stretch of a
    /// row this way finds the row once, not once per cell.
    pub fn cells_in_row_between(
        &self,
        row: i32,
        first_column: i32,
        last_column: i32,
    ) -> impl Iterator<Item = (i32, Cow<'_, Cell>)> {
        self.row(row)
            .map(|row_data| row_data.iter_from(first_column))
            .into_iter()
            .flatten()
            .take_while(move |(column, _)| *column <= last_column)
            .inspect(|_| {
                #[cfg(test)]
                visit_cell();
            })
    }

    fn rows_between(&self, first_row: i32, last_row: i32) -> impl Iterator<Item = (i32, &Row)> {
        let first_chunk = first_row as usize >> CHUNK_BITS;
        let last_chunk = last_row as usize >> CHUNK_BITS;
        self.chunks
            .iter()
            .enumerate()
            .skip(first_chunk)
            .take(last_chunk - first_chunk + 1)
            .filter_map(|(index, chunk)| Some((index << CHUNK_BITS, chunk.as_ref()?)))
            .flat_map(move |(base, chunk)| {
                let first = (first_row as usize).saturating_sub(base);
                let last = (last_row as usize - base).min(CHUNK_MASK);
                chunk.rows[first..=last]
                    .iter()
                    .enumerate()
                    .filter_map(move |(index, row)| {
                        Some(((base + first + index) as i32, row.as_ref()?))
                    })
            })
    }

    pub(crate) fn populated_rows_between(&self, first_row: i32, last_row: i32) -> Vec<i32> {
        self.rows_between(first_row, last_row)
            .filter(|(_, data)| !data.is_empty())
            .map(|(row, _)| row)
            .collect()
    }

    /// Visit only allocated rows and cells within a valid rectangle.
    pub(crate) fn cells_in_rect(
        &self,
        first_row: i32,
        last_row: i32,
        first_column: i32,
        last_column: i32,
    ) -> impl Iterator<Item = (i32, i32, Cow<'_, Cell>)> {
        self.rows_between(first_row, last_row)
            .flat_map(move |(row, data)| {
                data.iter_from(first_column)
                    .take_while(move |(column, _)| *column <= last_column)
                    .map(move |(column, cell)| (row, column, cell))
            })
    }

    /// The numbers of a row from `first_column` to `last_column`, both
    /// included, if the row holds them as numbers and nothing else, with none
    /// missing. `None` is no news about the row: its cells say what it holds.
    #[inline]
    pub fn numbers_in_row_between(
        &self,
        row: i32,
        first_column: i32,
        last_column: i32,
    ) -> Option<&[f64]> {
        match self.row(row)? {
            Row::Numbers {
                first_column: row_first_column,
                values,
                ..
            } => {
                let first = Row::offset(*row_first_column, values, first_column)?;
                let last = Row::offset(*row_first_column, values, last_column)?;
                values.get(first..=last)
            }
            Row::Cells(_) => None,
        }
    }

    /// Removes every cell of a row, and the row.
    pub fn remove_row(&mut self, row: i32) {
        self.forget_row_cse_before_images(row);
        if self.observer.active() {
            for (c, cell) in self.cells_in_row(row) {
                self.observer.removal(row, c, Some(&cell), self);
            }
        }
        self.take_row(row);
    }

    /// Takes a row out of the sheet. The row no longer exists afterwards.
    fn take_row(&mut self, row: i32) -> Option<Row> {
        let (chunk_index, index) = locate(row)?;
        let chunk = Chunk::edit_rows(self.chunks.get_mut(chunk_index)?.as_mut()?);
        let taken = chunk.rows[index].take()?;
        chunk.used -= 1;
        self.row_count -= 1;
        if chunk.used == 0 {
            self.chunks[chunk_index] = None;
        }
        Some(taken)
    }

    /// Puts a row in the sheet in place of whatever was there. Outside the
    /// sheet it is dropped.
    fn put_row(&mut self, row: i32, data: Row) {
        if let Some(slot) = self.row_or_insert(row) {
            *slot = data;
        }
    }

    /// Moves every row from `first_row` on by `delta` rows: row `r` becomes
    /// row `r + delta`, cells and all. This is what inserting rows above
    /// `first_row` does, and deleting them: with a negative `delta` the rows
    /// the others land on, `first_row + delta` to `first_row - 1`, are removed
    /// first. A row that would land beyond the last row is dropped. The sheet
    /// is not read cell by cell: a row moves in one piece.
    pub fn displace_rows(&mut self, first_row: i32, delta: i32) {
        if delta == 0 {
            return;
        }
        self.clear_cse_before_images();
        let rows: Vec<i32> = self
            .rows_in_order()
            .map(|(row, _)| row)
            .filter(|row| *row >= first_row + delta.min(0))
            .collect();
        if self.observer.active() {
            // Before anything moves, every position a cell leaves or lands on
            // is journaled as if the cells were moved one by one.
            let mut positions = Vec::new();
            for &row in &rows {
                for column in self.columns_in_row(row) {
                    positions.push((row, column));
                    if row >= first_row && row + delta <= LAST_ROW {
                        positions.push((row + delta, column));
                    }
                }
            }
            self.journal_displacement(positions, |row, column| {
                (row - delta >= first_row).then_some((row - delta, column))
            });
        }
        if delta > 0 {
            // From the bottom up, so that a row lands on a row already moved
            for row in rows.into_iter().rev() {
                if let Some(data) = self.take_row(row) {
                    self.put_row(row + delta, data);
                }
            }
        } else {
            for row in rows {
                if row < first_row {
                    self.remove_row(row);
                } else if let Some(data) = self.take_row(row) {
                    self.put_row(row + delta, data);
                }
            }
        }
    }

    /// Moves every cell from `first_column` on by `delta` columns, in every
    /// row: the cell in column `c` goes to column `c + delta`. This is what
    /// inserting columns before `first_column` does, and deleting them: with a
    /// negative `delta` the cells in the columns the others land on,
    /// `first_column + delta` to `first_column - 1`, are removed first. A row
    /// left with no cells by that is removed, as it is when its last cell is
    /// removed. A cell that would land beyond the last column is dropped.
    pub fn displace_columns(&mut self, first_column: i32, delta: i32) {
        if delta == 0 {
            return;
        }
        self.clear_cse_before_images();
        if self.observer.active() {
            // Before anything moves, as in `displace_rows`
            let mut positions = Vec::new();
            for (row, column, _) in self.cells() {
                if column >= first_column + delta.min(0) {
                    positions.push((row, column));
                    if column >= first_column && column + delta <= LAST_COLUMN {
                        positions.push((row, column + delta));
                    }
                }
            }
            self.journal_displacement(positions, |row, column| {
                (column - delta >= first_column).then_some((row, column - delta))
            });
        }
        let mut emptied = Vec::new();
        for (chunk_index, chunk) in self.chunks.iter_mut().enumerate() {
            let Some(chunk) = chunk else {
                continue;
            };
            let chunk = Chunk::edit_rows(chunk);
            for (index, row) in chunk.rows.iter_mut().enumerate() {
                let Some(row_data) = row else {
                    continue;
                };
                let was_empty = row_data.is_empty();
                row_data.displace_columns(first_column, delta);
                if !was_empty && row_data.is_empty() {
                    emptied.push(((chunk_index << CHUNK_BITS) | index) as i32);
                }
            }
        }
        for row in emptied {
            self.remove_row(row);
        }
    }

    /// Replaces the cells of a row. The row exists afterwards, even with no
    /// cells. If a column is given twice the last one stays.
    pub fn set_row(&mut self, row: i32, cells: impl IntoIterator<Item = (i32, Cell)>) {
        self.forget_row_cse_before_images(row);
        // Collected at its exact size: a row grown cell by cell from empty
        // starts with room for four, and a sheet with a million short rows
        // paid for that four times over.
        let mut cells: Vec<(i32, Cell)> = cells.into_iter().collect();
        // A file gives the cells of a row from left to right, and then there
        // is nothing to sort and no column given twice.
        if !cells.is_sorted_by(|earlier, later| earlier.0 < later.0) {
            cells.sort_by_key(|(column, _)| *column);
            // Of two cells in the same column the later one stays: it is moved
            // into the slot of the earlier one, which `dedup_by` then keeps.
            cells.dedup_by(|later, earlier| {
                if later.0 == earlier.0 {
                    std::mem::swap(&mut later.1, &mut earlier.1);
                    true
                } else {
                    false
                }
            });
        }
        cells.shrink_to_fit();
        if self.observer.active() {
            for (c, cell) in self.cells_in_row(row) {
                if cells
                    .binary_search_by_key(&c, |(column, _)| *column)
                    .is_err()
                {
                    self.observer.removal(row, c, Some(&cell), self);
                }
            }
            for (c, cell) in &cells {
                self.observer
                    .replacement(row, *c, self.cell(row, *c).as_deref(), cell, self);
            }
        }
        let Some(row_data) = self.row_or_insert(row) else {
            return;
        };
        *row_data = Row::from_cells(cells);
    }
}

/// Two sheets are equal when they have the same rows and the same cells.
/// Which chunks happen to be allocated is not part of that.
impl PartialEq for SheetData {
    fn eq(&self, other: &Self) -> bool {
        self.row_count == other.row_count && self.rows_in_order().eq(other.rows_in_order())
    }
}
