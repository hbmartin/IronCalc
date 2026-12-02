use std::collections::{HashMap, HashSet};

use crate::{
    expressions::types::Area,
    types::{ArrayKind, Cell, SpillValue},
    Model,
};

use super::history::Diff;

struct CseGroup {
    area: Area,
    formula: i32,
    blocked: bool,
}

#[derive(Default)]
pub(super) struct ArrayReplay {
    groups: Vec<CseGroup>,
}

#[derive(Clone, Copy)]
enum WrittenCell<'a> {
    Input(&'a str),
    Array {
        row: i32,
        column: i32,
        width: i32,
        height: i32,
        formula: &'a str,
    },
}

fn contains(area: &Area, sheet: u32, row: i32, column: i32) -> bool {
    area.sheet == sheet
        && row >= area.row
        && column >= area.column
        && row < area.row + area.height
        && column < area.column + area.width
}

fn intersects(a: &Area, b: &Area) -> bool {
    a.sheet == b.sheet
        && a.row < b.row + b.height
        && b.row < a.row + a.height
        && a.column < b.column + b.width
        && b.column < a.column + a.width
}

impl ArrayReplay {
    pub(super) fn prepare(
        model: &mut Model<'_>,
        diffs: &[Diff],
        undo: bool,
    ) -> Result<Self, String> {
        let mut groups = HashMap::new();
        let mut add_anchor = |sheet, row, column, cell: &Cell| {
            if let Cell::ArrayFormula {
                kind: ArrayKind::Cse,
                r: (width, height),
                f,
                ..
            } = cell
            {
                groups.entry((sheet, row, column)).or_insert(CseGroup {
                    area: Area {
                        sheet,
                        row,
                        column,
                        width: *width,
                        height: *height,
                    },
                    formula: *f,
                    blocked: false,
                });
            }
        };
        for diff in diffs {
            match diff {
                Diff::SetCellValue {
                    sheet,
                    row,
                    column,
                    old_value,
                    ..
                } => {
                    if let Some(cell) = old_value.as_ref() {
                        add_anchor(*sheet, *row, *column, cell);
                    }
                }
                Diff::RangeClearContents {
                    sheet,
                    row,
                    column,
                    old_value,
                    ..
                }
                | Diff::RangeClearAll {
                    sheet,
                    row,
                    column,
                    old_value,
                    ..
                }
                | Diff::SetArrayValue {
                    sheet,
                    row,
                    column,
                    old_values: old_value,
                    ..
                } => {
                    for (r, cells) in old_value.iter().enumerate() {
                        for (c, cell) in cells.iter().enumerate() {
                            if let Some(cell) = cell {
                                add_anchor(*sheet, *row + r as i32, *column + c as i32, cell);
                            }
                        }
                    }
                }
                _ => {}
            }
        }
        let mut groups: Vec<_> = groups.into_values().collect();
        groups.sort_unstable_by_key(|g| (g.area.sheet, g.area.row, g.area.column));
        for group in &mut groups {
            group.blocked = !group.can_replay(model, diffs, undo)?;
        }

        // A change spanning two CSE groups must not edit just part of its own
        // array. Propagate the skip across any SetArrayValue that joins groups.
        if groups.iter().any(|group| group.blocked) {
            loop {
                let mut changed = false;
                for diff in diffs {
                    if let Diff::SetArrayValue {
                        sheet,
                        row,
                        column,
                        width,
                        height,
                        ..
                    } = diff
                    {
                        let written = Area {
                            sheet: *sheet,
                            row: *row,
                            column: *column,
                            width: *width,
                            height: *height,
                        };
                        if groups
                            .iter()
                            .any(|g| g.blocked && intersects(&g.area, &written))
                        {
                            for group in groups.iter_mut().filter(|g| intersects(&g.area, &written))
                            {
                                changed |= !std::mem::replace(&mut group.blocked, true);
                            }
                        }
                    }
                }
                if !changed {
                    break;
                }
            }
        }
        Ok(Self { groups })
    }

    pub(super) fn skips(&self, sheet: u32, row: i32, column: i32) -> bool {
        self.groups
            .iter()
            .any(|g| g.blocked && contains(&g.area, sheet, row, column))
    }

    pub(super) fn blocks_range(&self, area: &Area) -> bool {
        self.groups
            .iter()
            .any(|g| g.blocked && intersects(&g.area, area))
    }

    /// Autofill can record a whole CSE replacement as individual cell writes.
    pub(super) fn before_forward_cell(
        &self,
        model: &mut Model<'_>,
        sheet: u32,
        row: i32,
        column: i32,
    ) -> Result<(), String> {
        let Some(group) = self
            .groups
            .iter()
            .find(|g| contains(&g.area, sheet, row, column))
        else {
            return Ok(());
        };
        let ws = model.workbook.worksheet_mut(sheet)?;
        let area = &group.area;
        if group.matches_anchor(ws.cell(area.row, area.column).as_deref()) {
            ws.clear_spill_children((area.row, area.column), (area.width, area.height));
            ws.cell_clear_contents(area.row, area.column)?;
        }
        Ok(())
    }

    pub(super) fn finish_undo(&self, model: &mut Model<'_>) -> Result<(), String> {
        for group in self.groups.iter().filter(|g| !g.blocked) {
            let area = &group.area;
            let ws = model.workbook.worksheet_mut(area.sheet)?;
            if !group.matches_anchor(ws.cell(area.row, area.column).as_deref()) {
                continue;
            }
            for row in area.row..area.row + area.height {
                for column in area.column..area.column + area.width {
                    if matches!(
                        ws.cell(row, column).as_deref(),
                        None | Some(Cell::EmptyCell { .. })
                    ) {
                        // Older SetArrayValue diffs omitted the previous CSE children.
                        let style = ws.get_style(row, column);
                        ws.update_cell(
                            row,
                            column,
                            Cell::SpillCell {
                                a: (area.row, area.column),
                                s: style,
                                v: SpillValue::Text(String::new()),
                            },
                        )?;
                    }
                }
            }
        }
        Ok(())
    }

    /// On a conflict, clear only the unblocked cells, keeping any live array
    /// that touches the excluded rectangle intact.
    pub(super) fn clear_range(
        &self,
        model: &mut Model<'_>,
        area: &Area,
        all: bool,
    ) -> Result<(), String> {
        let clear = if all {
            Model::range_clear_all
        } else {
            Model::range_clear_contents
        };
        if !self.blocks_range(area) {
            return clear(model, area);
        }

        let mut owners = HashSet::new();
        let mut keep = Vec::new();
        let mut dynamic = Vec::new();
        let ws = model.workbook.worksheet(area.sheet)?;
        for row in area.row..area.row + area.height {
            for (column, cell) in
                ws.sheet_data
                    .cells_in_row_between(row, area.column, area.column + area.width - 1)
            {
                let Some((r, c)) = cell.array_anchor_at(row, column) else {
                    continue;
                };
                if !owners.insert((r, c)) {
                    continue;
                }
                let Some(Cell::ArrayFormula {
                    r: (width, height),
                    kind,
                    ..
                }) = ws.cell(r, c).as_deref().cloned()
                else {
                    continue;
                };
                let group = Area {
                    sheet: area.sheet,
                    row: r,
                    column: c,
                    width,
                    height,
                };
                if self.blocks_range(&group) {
                    keep.push(group);
                } else if kind == ArrayKind::Dynamic {
                    dynamic.push(group);
                } else if !contains(area, area.sheet, r, c)
                    || !contains(area, area.sheet, r + height - 1, c + width - 1)
                {
                    return Err("Cannot clear the range because it contains array formulas".into());
                }
            }
        }

        let ws = model.workbook.worksheet_mut(area.sheet)?;
        for group in dynamic {
            let anchor = (group.row, group.column);
            ws.clear_spill_children(anchor, (group.width, group.height));
            if !contains(area, area.sheet, anchor.0, anchor.1) {
                if let Some(Cell::ArrayFormula { r, .. }) = ws.cell_mut(anchor.0, anchor.1) {
                    *r = (1, 1);
                }
            }
        }
        let excluded = |row, column| {
            self.skips(area.sheet, row, column)
                || keep
                    .iter()
                    .any(|group| contains(group, area.sheet, row, column))
        };
        for row in area.row..area.row + area.height {
            for column in area.column..area.column + area.width {
                if excluded(row, column) {
                    if all {
                        ws.reset_explicit_style(row, column)?;
                    }
                } else if all {
                    ws.sheet_data.remove_cell(row, column);
                } else {
                    ws.cell_clear_contents(row, column)?;
                }
            }
        }
        ws.links.retain(|&(row, column), _| {
            !contains(area, area.sheet, row, column) || excluded(row, column)
        });
        Ok(())
    }
}

impl CseGroup {
    fn matches_anchor(&self, cell: Option<&Cell>) -> bool {
        matches!(cell, Some(Cell::ArrayFormula { kind: ArrayKind::Cse, r, f, .. })
            if *r == (self.area.width, self.area.height) && *f == self.formula)
    }

    fn can_replay(
        &self,
        model: &mut Model<'_>,
        diffs: &[Diff],
        undo: bool,
    ) -> Result<bool, String> {
        let Area {
            sheet,
            row,
            column,
            width,
            height,
        } = self.area;
        let ws = model.workbook.worksheet(sheet)?;
        let current_is_old_array = self.matches_anchor(ws.cell(row, column).as_deref());
        let merges = diffs
            .iter()
            .find_map(|diff| match diff {
                Diff::SetMergedCells {
                    sheet: s,
                    old_value,
                    ..
                } if *s == sheet && undo => Some(old_value),
                _ => None,
            })
            .unwrap_or(&ws.merged_cells);
        if merges.iter().any(|merge| {
            merge.intersects(row, column, width, height)
                && !(width == 1 && height == 1 && merge.row == row && merge.column == column)
        }) {
            return Ok(false);
        }

        let mut written = HashMap::new();
        let mut authored_arrays = HashMap::new();
        if undo {
            for diff in diffs {
                match diff {
                    Diff::SetCellValue {
                        sheet: s,
                        row: r,
                        column: c,
                        new_value,
                        ..
                    } if contains(&self.area, *s, *r, *c) => {
                        written.insert((*r, *c), WrittenCell::Input(new_value));
                    }
                    Diff::SetArrayValue {
                        sheet: s,
                        row: r,
                        column: c,
                        width: w,
                        height: h,
                        ..
                    }
                    | Diff::RangeClearContents {
                        sheet: s,
                        row: r,
                        column: c,
                        width: w,
                        height: h,
                        ..
                    }
                    | Diff::RangeClearAll {
                        sheet: s,
                        row: r,
                        column: c,
                        width: w,
                        height: h,
                        ..
                    } if *s == sheet
                        && *r < row + height
                        && row < *r + *h
                        && *c < column + width
                        && column < *c + *w =>
                    {
                        let value = match diff {
                            Diff::SetArrayValue { new_value, .. } if new_value.starts_with('=') => {
                                WrittenCell::Array {
                                    row: *r,
                                    column: *c,
                                    width: *w,
                                    height: *h,
                                    formula: new_value,
                                }
                            }
                            Diff::SetArrayValue { new_value, .. } => WrittenCell::Input(new_value),
                            _ => {
                                written.retain(|&(rr, cc), _| {
                                    rr < *r || rr >= *r + *h || cc < *c || cc >= *c + *w
                                });
                                continue;
                            }
                        };
                        for r in row.max(*r)..(row + height).min(*r + *h) {
                            for c in column.max(*c)..(column + width).min(*c + *w) {
                                written.insert((r, c), value);
                            }
                        }
                    }
                    _ => {}
                }
            }
        }

        for r in row..row + height {
            for c in column..column + width {
                let cell = model.workbook.worksheet(sheet)?.cell(r, c);
                let owner_matches = |owner: (i32, i32)| {
                    (r, c) == owner
                        || matches!(cell.as_deref(), Some(Cell::SpillCell { a, .. }) if *a == owner)
                };
                if current_is_old_array && owner_matches((row, column)) {
                    continue;
                }
                if !undo {
                    return Ok(false);
                }
                if matches!(cell.as_deref(), None | Some(Cell::EmptyCell { .. })) {
                    continue;
                }
                let Some(expected) = written.get(&(r, c)).copied() else {
                    return Ok(false);
                };
                match expected {
                    WrittenCell::Input(value) => {
                        if !model.cell_matches_input(sheet, r, c, value)? {
                            return Ok(false);
                        }
                    }
                    WrittenCell::Array {
                        row,
                        column,
                        width,
                        height,
                        formula,
                    } => {
                        let owner = (row, column);
                        if !owner_matches(owner) {
                            return Ok(false);
                        }
                        if let std::collections::hash_map::Entry::Vacant(entry) =
                            authored_arrays.entry(owner)
                        {
                            let is_cse = matches!(model.workbook.worksheet(sheet)?.cell(row, column).as_deref(),
                                Some(Cell::ArrayFormula { kind: ArrayKind::Cse, r, .. }) if *r == (width, height));
                            entry.insert(
                                is_cse && model.cell_matches_input(sheet, row, column, formula)?,
                            );
                        }
                        if !authored_arrays[&owner] {
                            return Ok(false);
                        }
                    }
                }
            }
        }
        Ok(true)
    }
}
