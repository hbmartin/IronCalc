//! Runtime anchors: rectangles on a worksheet that follow their cells through
//! row and column inserts, deletes and moves.
//!
//! A user interface creates one to remember a cell (or a range) while the
//! workbook changes under it, for instance the cell being edited while another
//! user inserts rows. Anchors live only as long as the model: they are not
//! saved, not part of the history and not sent to other users. They follow
//! every structural edit, whether it is local, an undo or redo, or applied
//! from another user. Lines pushed past the last row or column leave the
//! worksheet, as if they were deleted.

use std::collections::HashMap;

use serde::Serialize;

use crate::{
    constants::{LAST_COLUMN, LAST_ROW},
    display::{map_axis, AxisEdit},
    model::Model,
};

#[derive(Clone, Copy, Debug)]
struct Anchor {
    // Worksheets are found by their runtime identity: the persistent sheet id
    // is reused when undo restores a deleted sheet, and the index changes when
    // sheets move.
    sheet_instance: u64,
    row_start: i32,
    row_end: i32,
    column_start: i32,
    column_end: i32,
}

#[derive(Clone, Default)]
pub(crate) struct RangeAnchors {
    anchors: HashMap<u32, Anchor>,
    next_id: u32,
}

/// Where a range anchor is now
#[derive(Serialize, Debug, Clone, PartialEq, Eq)]
pub struct RangeAnchorPosition {
    /// The worksheet index
    pub sheet: u32,
    pub row_start: i32,
    pub row_end: i32,
    pub column_start: i32,
    pub column_end: i32,
}

/// Maps the lines `first..=last` through one structural edit of their axis,
/// whose last line is `limit`. Inserting inside the range grows it and
/// deleting part of it shrinks it. A move maps each end with the lines it
/// holds, as formula references do. An insert can push lines past `limit`:
/// they leave the worksheet. Returns `None` when every line of the range was
/// deleted or pushed off the worksheet.
fn map_interval(
    first: i32,
    last: i32,
    start: i32,
    edit: AxisEdit,
    limit: i32,
) -> Option<(i32, i32)> {
    let map_line =
        |line: i32| map_axis((0, line, 0), 0, true, start, edit).map(|(_, mapped, _)| mapped);
    let (first, last) = match edit {
        AxisEdit::Delete(count) => {
            let end = start + count - 1;
            if first >= start && last <= end {
                return None;
            }
            // An end inside the deleted lines moves to the nearest survivor
            let first = if (start..=end).contains(&first) {
                start
            } else {
                map_line(first)?
            };
            let last = if (start..=end).contains(&last) {
                start - 1
            } else {
                map_line(last)?
            };
            (first, last)
        }
        AxisEdit::Insert(_) | AxisEdit::Move { .. } => {
            let (first, last) = (map_line(first)?, map_line(last)?);
            (first.min(last), first.max(last))
        }
    };
    // The engine checks that an insert pushes no stored cell off the
    // worksheet, but an anchor can be on an empty cell
    (first <= limit).then_some((first, last.min(limit)))
}

impl RangeAnchors {
    fn create(&mut self, anchor: Anchor) -> Result<u32, String> {
        let id = self.next_id;
        self.next_id = id
            .checked_add(1)
            .ok_or_else(|| "Too many range anchors".to_string())?;
        self.anchors.insert(id, anchor);
        Ok(id)
    }

    fn release(&mut self, id: u32) {
        self.anchors.remove(&id);
    }

    pub(crate) fn remove_sheet(&mut self, sheet_instance: u64) {
        self.anchors
            .retain(|_, anchor| anchor.sheet_instance != sheet_instance);
    }

    /// Moves the anchors on one worksheet through a row or column edit. An
    /// anchor whose lines were all deleted or pushed off the worksheet is
    /// dropped.
    pub(crate) fn apply(&mut self, sheet_instance: u64, rows: bool, start: i32, edit: AxisEdit) {
        self.anchors.retain(|_, anchor| {
            if anchor.sheet_instance != sheet_instance {
                return true;
            }
            let (first, last, limit) = if rows {
                (&mut anchor.row_start, &mut anchor.row_end, LAST_ROW)
            } else {
                (
                    &mut anchor.column_start,
                    &mut anchor.column_end,
                    LAST_COLUMN,
                )
            };
            match map_interval(*first, *last, start, edit, limit) {
                Some((new_first, new_last)) => {
                    *first = new_first;
                    *last = new_last;
                    true
                }
                None => false,
            }
        });
    }
}

impl Model<'_> {
    /// Creates an anchor on the range of the worksheet at index `sheet`.
    pub(crate) fn create_range_anchor(
        &mut self,
        sheet: u32,
        row_start: i32,
        column_start: i32,
        row_end: i32,
        column_end: i32,
    ) -> Result<u32, String> {
        let sheet_instance = self
            .worksheet_instances
            .get(sheet as usize)
            .ok_or_else(|| format!("Invalid sheet index {sheet}"))?;
        if !(1..=LAST_ROW).contains(&row_start)
            || !(row_start..=LAST_ROW).contains(&row_end)
            || !(1..=LAST_COLUMN).contains(&column_start)
            || !(column_start..=LAST_COLUMN).contains(&column_end)
        {
            return Err("Invalid range".to_string());
        }
        self.range_anchors.create(Anchor {
            sheet_instance,
            row_start,
            row_end,
            column_start,
            column_end,
        })
    }

    /// Where the anchor is now. `None` when its worksheet or all of its rows
    /// or columns were deleted or pushed off the grid, or when it was released.
    pub(crate) fn get_range_anchor(&self, id: u32) -> Option<RangeAnchorPosition> {
        let anchor = self.range_anchors.anchors.get(&id)?;
        let sheet = self.worksheet_instances.index_of(anchor.sheet_instance)?;
        Some(RangeAnchorPosition {
            sheet: sheet as u32,
            row_start: anchor.row_start,
            row_end: anchor.row_end,
            column_start: anchor.column_start,
            column_end: anchor.column_end,
        })
    }

    pub(crate) fn release_range_anchor(&mut self, id: u32) {
        self.range_anchors.release(id);
    }

    /// Moves the anchors of the worksheet at index `sheet` through a row or
    /// column edit.
    pub(crate) fn shift_range_anchors(
        &mut self,
        sheet: u32,
        rows: bool,
        start: i32,
        edit: AxisEdit,
    ) {
        if let Some(instance) = self.worksheet_instances.get(sheet as usize) {
            self.range_anchors.apply(instance, rows, start, edit);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn map_rows(first: i32, last: i32, start: i32, edit: AxisEdit) -> Option<(i32, i32)> {
        map_interval(first, last, start, edit, LAST_ROW)
    }

    #[test]
    fn insert_pushes_lines_off_the_worksheet() {
        assert_eq!(map_rows(LAST_ROW, LAST_ROW, 5, AxisEdit::Insert(1)), None);
        assert_eq!(
            map_rows(LAST_ROW - 2, LAST_ROW, 1, AxisEdit::Insert(3)),
            None
        );
        // A range across the edge keeps the lines that are left
        assert_eq!(
            map_rows(LAST_ROW - 1, LAST_ROW, 1, AxisEdit::Insert(1)),
            Some((LAST_ROW, LAST_ROW))
        );
        assert_eq!(
            map_interval(5, LAST_COLUMN, 3, AxisEdit::Insert(2), LAST_COLUMN),
            Some((7, LAST_COLUMN))
        );
        // Up to the edge nothing is lost
        assert_eq!(
            map_rows(LAST_ROW - 1, LAST_ROW - 1, 1, AxisEdit::Insert(1)),
            Some((LAST_ROW, LAST_ROW))
        );
    }

    #[test]
    fn insert_shifts_or_grows() {
        // Lines at or after the insert move
        assert_eq!(map_rows(5, 7, 5, AxisEdit::Insert(2)), Some((7, 9)));
        assert_eq!(map_rows(5, 7, 8, AxisEdit::Insert(2)), Some((5, 7)));
        // An insert inside the range grows it
        assert_eq!(map_rows(5, 7, 6, AxisEdit::Insert(2)), Some((5, 9)));
    }

    #[test]
    fn delete_shifts_shrinks_or_drops() {
        assert_eq!(map_rows(5, 7, 1, AxisEdit::Delete(2)), Some((3, 5)));
        assert_eq!(map_rows(5, 7, 8, AxisEdit::Delete(2)), Some((5, 7)));
        // Deleting the first lines of the range
        assert_eq!(map_rows(5, 7, 4, AxisEdit::Delete(2)), Some((4, 5)));
        // Deleting the last lines of the range
        assert_eq!(map_rows(5, 7, 7, AxisEdit::Delete(3)), Some((5, 6)));
        // Deleting lines inside the range
        assert_eq!(map_rows(5, 9, 6, AxisEdit::Delete(2)), Some((5, 7)));
        // Deleting every line
        assert_eq!(map_rows(5, 7, 4, AxisEdit::Delete(5)), None);
        assert_eq!(map_rows(5, 5, 5, AxisEdit::Delete(1)), None);
    }

    #[test]
    fn move_follows_each_end() {
        // The moved block
        assert_eq!(
            map_rows(5, 6, 5, AxisEdit::Move { count: 2, delta: 3 }),
            Some((8, 9))
        );
        // The lines the block moved past
        assert_eq!(
            map_rows(7, 8, 5, AxisEdit::Move { count: 2, delta: 3 }),
            Some((5, 6))
        );
        assert_eq!(
            map_rows(
                3,
                3,
                5,
                AxisEdit::Move {
                    count: 2,
                    delta: -2
                }
            ),
            Some((5, 5))
        );
        // Lines the move does not cross
        assert_eq!(
            map_rows(1, 2, 5, AxisEdit::Move { count: 2, delta: 3 }),
            Some((1, 2))
        );
        // A range across the edge of the block keeps its ends in order
        assert_eq!(
            map_rows(
                4,
                5,
                5,
                AxisEdit::Move {
                    count: 1,
                    delta: -1
                }
            ),
            Some((4, 5))
        );
    }
}
