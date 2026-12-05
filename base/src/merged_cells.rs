use serde::{Deserialize, Serialize};
use std::borrow::Cow;

use crate::constants::{LAST_COLUMN, LAST_ROW};
use crate::expressions::types::Area;
use crate::model::{CellStructure, Model};
use crate::types::{Alignment, Cell, HorizontalAlignment, MergedCell};
/// An interval tree stored in two arrays. The other axis is checked on each
/// candidate. This keeps large replay merge indexes off the per-node heap.
pub(crate) struct MergeIndex {
    merges: Vec<MergedCell>,
    max_end: Vec<i64>,
    by_row: bool,
}

impl MergeIndex {
    pub(crate) fn new(merges: impl IntoIterator<Item = MergedCell>) -> Self {
        let mut merges: Vec<_> = merges.into_iter().collect();
        let span = |axis: fn(&MergedCell) -> i32| -> i64 {
            let min = merges.iter().map(axis).min().unwrap_or(0);
            let max = merges.iter().map(axis).max().unwrap_or(0);
            i64::from(max) - i64::from(min)
        };
        let by_row = span(|m| m.row) >= span(|m| m.column);
        merges.sort_unstable_by_key(|m| if by_row { m.row } else { m.column });
        let mut max_end = vec![0; merges.len()];
        Self::index(&merges, &mut max_end, by_row);
        Self {
            merges,
            max_end,
            by_row,
        }
    }

    fn interval(merge: &MergedCell, by_row: bool) -> (i64, i64) {
        let (start, len) = if by_row {
            (merge.row, merge.height)
        } else {
            (merge.column, merge.width)
        };
        (i64::from(start), i64::from(start) + i64::from(len))
    }

    fn index(merges: &[MergedCell], max_end: &mut [i64], by_row: bool) -> i64 {
        let mid = merges.len() / 2;
        let Some((merge, right)) = merges.get(mid..).and_then(<[MergedCell]>::split_first) else {
            return i64::MIN;
        };
        let (left_end, rest) = max_end.split_at_mut(mid);
        let (end, right_end) = rest.split_at_mut(1);
        end[0] = Self::interval(merge, by_row)
            .1
            .max(Self::index(&merges[..mid], left_end, by_row))
            .max(Self::index(right, right_end, by_row));
        end[0]
    }

    fn any(&self, query: MergedCell, accept: impl Fn(&MergedCell) -> bool) -> bool {
        fn visit(
            merges: &[MergedCell],
            max_end: &[i64],
            by_row: bool,
            query_axis: (i64, i64),
            intersects: &impl Fn(&MergedCell) -> bool,
        ) -> bool {
            let mid = merges.len() / 2;
            let Some(merge) = merges.get(mid) else {
                return false;
            };
            if max_end[mid] <= query_axis.0
                || MergeIndex::interval(&merges[0], by_row).0 >= query_axis.1
            {
                return false;
            }
            intersects(merge)
                || visit(
                    &merges[..mid],
                    &max_end[..mid],
                    by_row,
                    query_axis,
                    intersects,
                )
                || visit(
                    &merges[mid + 1..],
                    &max_end[mid + 1..],
                    by_row,
                    query_axis,
                    intersects,
                )
        }
        let overlaps =
            |(start, end), (other_start, other_end)| start < other_end && other_start < end;
        let rows = Self::interval(&query, true);
        let columns = Self::interval(&query, false);
        visit(
            &self.merges,
            &self.max_end,
            self.by_row,
            if self.by_row { rows } else { columns },
            &|merge| {
                overlaps(rows, Self::interval(merge, true))
                    && overlaps(columns, Self::interval(merge, false))
                    && accept(merge)
            },
        )
    }

    pub(crate) fn intersects(&self, row: i32, column: i32, width: i32, height: i32) -> bool {
        self.any(
            MergedCell {
                row,
                column,
                width,
                height,
            },
            |_| true,
        )
    }

    pub(crate) fn covers_child(&self, row: i32, column: i32) -> bool {
        self.any(
            MergedCell {
                row,
                column,
                width: 1,
                height: 1,
            },
            |merge| (merge.row, merge.column) != (row, column),
        )
    }

    pub(crate) fn intersects_spill_children(
        &self,
        row: i32,
        column: i32,
        (width, height): (i32, i32),
    ) -> bool {
        (width > 1 && self.intersects(row, column + 1, width - 1, 1))
            || (height > 1 && self.intersects(row + 1, column, width, height - 1))
    }
}

// Splits `range` into the one-row-tall sub-ranges that "merge across" merges
// separately.
pub(crate) fn merge_across_ranges(range: &Area) -> Result<Vec<Area>, String> {
    let Area {
        sheet,
        row,
        column,
        width,
        height,
    } = *range;
    if row < 1 || column < 1 || width < 1 || height < 1 {
        return Err("Invalid range".to_string());
    }
    Ok((row..row + height)
        .map(|r| Area {
            sheet,
            row: r,
            column,
            width,
            height: 1,
        })
        .collect())
}

// Splits `range` into the one-column-wide sub-ranges that "merge down" merges
// separately.
pub(crate) fn merge_down_ranges(range: &Area) -> Result<Vec<Area>, String> {
    let Area {
        sheet,
        row,
        column,
        width,
        height,
    } = *range;
    if row < 1 || column < 1 || width < 1 || height < 1 {
        return Err("Invalid range".to_string());
    }
    Ok((column..column + width)
        .map(|c| Area {
            sheet,
            row,
            column: c,
            width: 1,
            height,
        })
        .collect())
}

/// Position of a cell relative to the merged cells of a worksheet
#[derive(Serialize, Deserialize, Debug, PartialEq, Eq, Clone)]
pub enum MergeStructure {
    /// The cell is not part of any merged range
    None,
    /// The cell is the anchor (top-left cell) of a merged range
    Anchor {
        /// Number of columns of the merged range
        width: i32,
        /// Number of rows of the merged range
        height: i32,
    },
    /// The cell is inside a merged range but is not its anchor
    Covered {
        /// Row of the anchor of the merged range
        anchor_row: i32,
        /// Column of the anchor of the merged range
        anchor_column: i32,
    },
}

impl<'a> Model<'a> {
    /// Merges the cells in `range` into a single merged cell anchored at its
    /// top-left corner:
    /// * at most one cell of the range may have content; if more than one does
    ///   the merge fails and nothing changes
    /// * the content, link and style of that single cell move to the anchor
    ///   and its style is copied to every cell of the range, so the old styles
    ///   of the other cells are forgotten (after unmerging the whole range
    ///   shows that cell's formatting). With no content anywhere the anchor
    ///   plays that role
    /// * borders included: the content cell's borders outline the merged cell
    ///   as a whole, so each cell of the range keeps only the border sides
    ///   that lie on the perimeter (interior edges have no border)
    ///
    /// Fails if:
    /// * the range is invalid, out of bounds or a single cell
    /// * the range intersects an existing merged cell
    /// * the range intersects an array formula
    /// * more than one cell of the range has content
    pub fn merge_cells(&mut self, range: &Area) -> Result<(), String> {
        self.with_display_batch(|this| this.merge_cells_in_display_edit(range))
    }

    fn merge_cells_in_display_edit(&mut self, range: &Area) -> Result<(), String> {
        let Area {
            sheet,
            row,
            column,
            width,
            height,
        } = *range;
        self.check_merge_range(range)?;
        let content_cell = self.merge_range_content_cell(range)?;
        self.invalidate_calculation();
        // The merged cell takes the content and style of the single cell with
        // content; of the anchor if the whole range is empty.
        let (source_row, source_column) = content_cell.unwrap_or((row, column));
        let merged_style = self.get_style_for_cell(sheet, source_row, source_column)?;
        if (source_row, source_column) != (row, column) {
            // Move the content and link to the anchor before the covered
            // cells (the source among them) are cleared. The anchor is known
            // to be empty: otherwise there would be two cells with content.
            let source_cell = self
                .workbook
                .worksheet(sheet)?
                .cell(source_row, source_column)
                .map(Cow::into_owned);
            let retained = source_cell.clone();
            match source_cell {
                Some(Cell::CellFormula { .. }) | Some(Cell::ArrayFormula { .. }) => {
                    // Formulas are stored relative to their cell: re-enter the
                    // text at the anchor so the formula stays as written.
                    let content =
                        self.get_localized_cell_content(sheet, source_row, source_column)?;
                    self.set_user_input(sheet, row, column, content)?;
                }
                Some(cell) => {
                    self.workbook
                        .worksheet_mut(sheet)?
                        .update_cell(row, column, cell)?;
                }
                None => {}
            }
            if let Some(cell) = retained {
                self.transfer_cell_display(
                    sheet,
                    (source_row, source_column),
                    (row, column),
                    &cell,
                );
            }
            let worksheet = self.workbook.worksheet_mut(sheet)?;
            if let Some(link) = worksheet.links.remove(&(source_row, source_column)) {
                worksheet.links.insert((row, column), link);
            }
        }
        self.merge_cells_keep_styles(range)?;
        for r in row..row + height {
            for c in column..column + width {
                let mut style = merged_style.clone();
                if r != row {
                    style.border.top = None;
                }
                if r != row + height - 1 {
                    style.border.bottom = None;
                }
                if c != column {
                    style.border.left = None;
                }
                if c != column + width - 1 {
                    style.border.right = None;
                }
                if self.get_style_for_cell(sheet, r, c)? != style {
                    self.set_cell_style(sheet, r, c, &style)?;
                }
            }
        }
        Ok(())
    }

    /// Same as [Model::merge_cells] but the merged cell is also centered
    /// horizontally ("merge & center").
    pub fn merge_cells_center(&mut self, range: &Area) -> Result<(), String> {
        self.with_display_batch(|this| this.merge_cells_center_in_display_edit(range))
    }

    fn merge_cells_center_in_display_edit(&mut self, range: &Area) -> Result<(), String> {
        self.merge_cells(range)?;
        self.center_merged_range(range)
    }

    /// Merges each row of `range` separately into a one-row-tall merged cell
    /// ("merge across"), following the rules of [Model::merge_cells] row by
    /// row. Every row is validated up front, so the operation is
    /// all-or-nothing: if any row cannot be merged nothing changes.
    pub fn merge_cells_across(&mut self, range: &Area) -> Result<(), String> {
        self.with_display_batch(|this| this.merge_cells_across_in_display_edit(range))
    }

    fn merge_cells_across_in_display_edit(&mut self, range: &Area) -> Result<(), String> {
        let ranges = merge_across_ranges(range)?;
        for range in &ranges {
            self.check_merge(range)?;
        }
        for range in &ranges {
            self.merge_cells(range)?;
        }
        Ok(())
    }

    /// Merges each column of `range` separately into a one-column-wide merged
    /// cell ("merge down"), following the rules of [Model::merge_cells]
    /// column by column. Every column is validated up front, so the operation
    /// is all-or-nothing: if any column cannot be merged nothing changes.
    pub fn merge_cells_down(&mut self, range: &Area) -> Result<(), String> {
        self.with_display_batch(|this| this.merge_cells_down_in_display_edit(range))
    }

    fn merge_cells_down_in_display_edit(&mut self, range: &Area) -> Result<(), String> {
        let ranges = merge_down_ranges(range)?;
        for range in &ranges {
            self.check_merge(range)?;
        }
        for range in &ranges {
            self.merge_cells(range)?;
        }
        Ok(())
    }

    // Full validation of merging `range` without touching the model: the
    // shape checks of `check_merge_range` plus the single-content-cell rule.
    // Lets a multi-range merge ("across", "down") be all-or-nothing.
    pub(crate) fn check_merge(&self, range: &Area) -> Result<(), String> {
        self.check_merge_range(range)?;
        self.merge_range_content_cell(range)?;
        Ok(())
    }

    // Finds the single cell of `range` with content, if any; merging is not
    // allowed when more than one cell has content. Spill cells don't count:
    // they hold values computed by an anchor outside the range, not content
    // of their own (the spill is blocked and re-evaluated).
    fn merge_range_content_cell(&self, range: &Area) -> Result<Option<(i32, i32)>, String> {
        let Area {
            sheet,
            row,
            column,
            width,
            height,
        } = *range;
        let worksheet = self.workbook.worksheet(sheet)?;
        let mut content_cell = None;
        for r in row..row + height {
            for c in column..column + width {
                if matches!(
                    worksheet.cell(r, c).as_deref(),
                    None | Some(Cell::EmptyCell { .. }) | Some(Cell::SpillCell { .. })
                ) {
                    continue;
                }
                if content_cell.is_some() {
                    return Err("Cannot merge cells: more than one cell has content".to_string());
                }
                content_cell = Some((r, c));
            }
        }
        Ok(content_cell)
    }

    // Sets horizontal center alignment on every cell of `range` (the style of
    // a merged cell lives on all its cells alike). Used by "merge & center"
    // right after the merge itself.
    pub(crate) fn center_merged_range(&mut self, range: &Area) -> Result<(), String> {
        let Area {
            sheet,
            row,
            column,
            width,
            height,
        } = *range;
        for r in row..row + height {
            for c in column..column + width {
                let mut style = self.get_style_for_cell(sheet, r, c)?;
                let alignment = style.alignment.get_or_insert_with(Alignment::default);
                if alignment.horizontal != HorizontalAlignment::Center {
                    alignment.horizontal = HorizontalAlignment::Center;
                    self.set_cell_style(sheet, r, c, &style)?;
                }
            }
        }
        Ok(())
    }

    // Checks that `range` is a valid merge target: in bounds, more than one
    // cell and intersecting no existing merged cell or array formula.
    fn check_merge_range(&self, range: &Area) -> Result<(), String> {
        let Area {
            sheet,
            row,
            column,
            width,
            height,
        } = *range;
        if row < 1 || column < 1 || width < 1 || height < 1 {
            return Err("Invalid range".to_string());
        }
        if i64::from(row) + i64::from(height) - 1 > i64::from(LAST_ROW)
            || i64::from(column) + i64::from(width) - 1 > i64::from(LAST_COLUMN)
        {
            return Err("Range is out of bounds".to_string());
        }
        if width == 1 && height == 1 {
            return Err("Cannot merge a single cell".to_string());
        }
        let worksheet = self.workbook.worksheet(sheet)?;
        if let Some(m) = worksheet
            .merged_cells
            .iter()
            .find(|m| m.intersects(row, column, width, height))
        {
            return Err(format!(
                "Range intersects the merged cell at row {}, column {}",
                m.row, m.column
            ));
        }
        for r in row..row + height {
            for c in column..column + width {
                match worksheet.get_cell_structure(r, c)? {
                    CellStructure::ArrayFormula {
                        range: (array_width, array_height),
                    } => {
                        if array_width > 1 || array_height > 1 {
                            return Err(
                                "Cannot merge cells that intersect an array formula".to_string()
                            );
                        }
                    }
                    CellStructure::SpillArray { .. } => {
                        return Err(
                            "Cannot merge cells that intersect an array formula".to_string()
                        );
                    }
                    _ => {}
                }
            }
        }
        Ok(())
    }

    // Registers the merged cell and clears the content and links of the
    // covered cells, but leaves every cell's style untouched. Used by the
    // clipboard when recreating a pasted merge: the pasted cells already carry
    // the merged style pattern of the source, and stamping the anchor's style
    // would drop the perimeter borders that live on non-anchor cells.
    pub(crate) fn merge_cells_keep_styles(&mut self, range: &Area) -> Result<(), String> {
        let Area {
            sheet,
            row,
            column,
            width,
            height,
        } = *range;
        self.check_merge_range(range)?;
        // Clear the content and links of the covered cells. Going through
        // prepare_cell_for_user_input keeps dynamic array formulas consistent:
        // a covered spill anchor loses its spill and an outside anchor spilling
        // into the range is reset, so it re-evaluates (to #SPILL!) afterwards.
        for r in row..row + height {
            for c in column..column + width {
                if r == row && c == column {
                    continue;
                }
                self.prepare_cell_for_user_input(sheet, r, c)?;
                let worksheet = self.workbook.worksheet_mut(sheet)?;
                if worksheet.cell(r, c).is_some() {
                    worksheet.cell_clear_contents(r, c)?;
                }
                worksheet.links.remove(&(r, c));
            }
        }
        self.workbook
            .worksheet_mut(sheet)?
            .merged_cells
            .push(MergedCell {
                row,
                column,
                width,
                height,
            });
        Ok(())
    }

    /// Removes every merged cell that intersects `range`. The content of the
    /// anchors is kept. Removing no merged cells at all is not an error.
    pub fn unmerge_cells(&mut self, range: &Area) -> Result<(), String> {
        self.with_display_batch(|this| this.unmerge_cells_in_display_edit(range))
    }

    fn unmerge_cells_in_display_edit(&mut self, range: &Area) -> Result<(), String> {
        let Area {
            sheet,
            row,
            column,
            width,
            height,
        } = *range;
        if row < 1 || column < 1 || width < 1 || height < 1 {
            return Err("Invalid range".to_string());
        }
        let worksheet = self.workbook.worksheet_mut(sheet)?;
        let before = worksheet.merged_cells.len();
        worksheet
            .merged_cells
            .retain(|m| !m.intersects(row, column, width, height));
        if worksheet.merged_cells.len() != before {
            self.invalidate_calculation();
        }
        Ok(())
    }

    /// Returns the list of merged cells of the worksheet
    pub fn get_merged_cells(&self, sheet: u32) -> Result<&[MergedCell], String> {
        Ok(&self.workbook.worksheet(sheet)?.merged_cells)
    }

    /// Returns the position of (row, column) relative to the merged cells of
    /// the worksheet: not merged, the anchor of a merged range or covered by one.
    pub fn get_merge_structure(
        &self,
        sheet: u32,
        row: i32,
        column: i32,
    ) -> Result<MergeStructure, String> {
        let worksheet = self.workbook.worksheet(sheet)?;
        Ok(match worksheet.merged_cell_containing(row, column) {
            Some(m) if m.row == row && m.column == column => MergeStructure::Anchor {
                width: m.width,
                height: m.height,
            },
            Some(m) => MergeStructure::Covered {
                anchor_row: m.row,
                anchor_column: m.column,
            },
            None => MergeStructure::None,
        })
    }
}

#[cfg(test)]
mod merge_index_tests {
    use super::*;

    #[test]
    fn indexed_queries_match_linear_queries_for_rows_and_columns() {
        for transpose in [false, true] {
            let merges: Vec<_> = (1..=40)
                .map(|n| {
                    let mut merge = MergedCell {
                        row: n * 4,
                        column: n % 7 + 1,
                        width: 2,
                        height: if n % 3 == 0 { 20 } else { 3 },
                    };
                    if transpose {
                        std::mem::swap(&mut merge.row, &mut merge.column);
                        std::mem::swap(&mut merge.width, &mut merge.height);
                    }
                    merge
                })
                .collect();
            let index = MergeIndex::new(merges.iter().copied());
            for n in 1..=180 {
                let (row, column) = if transpose { (4, n) } else { (n, 4) };
                assert_eq!(
                    index.intersects(row, column, 2, 3),
                    merges.iter().any(|m| m.intersects(row, column, 2, 3))
                );
                assert_eq!(
                    index.covers_child(row, column),
                    merges
                        .iter()
                        .any(|m| m.contains(row, column) && (m.row, m.column) != (row, column))
                );
            }
        }
    }
}
