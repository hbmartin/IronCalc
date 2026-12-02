use std::{
    cell::RefCell,
    collections::{hash_map::Entry, HashMap, HashSet},
};

use crate::{
    constants::{LAST_COLUMN, LAST_ROW},
    expressions::types::Area,
    types::{ArrayKind, Cell, MergedCell, Worksheet},
    Model,
};

use super::{
    history::{CseReplayMetadata, Diff},
    rect_index::{Rectangle, RectangleIndex},
};

mod payload;
pub(super) mod rename;

use payload::{metadata, move_diffs, validate_array_writes};

pub(super) fn has_cut(diffs: &[Diff]) -> bool {
    metadata(diffs).is_some_and(|data| !data.moves.is_empty())
}
pub(super) use payload::{record_metadata, validate_snapshot_area, validate_wire};

type Position = (u32, i32, i32);

struct CseGroup {
    area: Area,
    formula: i32,
    blocked: bool,
}

#[derive(Default)]
pub(super) struct ArrayReplay {
    guards_arrays: bool,
    groups: Vec<CseGroup>,
    single_groups: HashMap<Position, usize>,
    multi_groups: Areas<usize>,
    blocked: Areas<()>,
    formulas: HashMap<(u32, i32), String>,
    strings: HashMap<i32, String>,
    localized: RefCell<HashMap<(u32, i32), i32>>,
    dynamic_to_retire: HashSet<Position>,
}

struct Areas<T>(HashMap<u32, Box<RectangleIndex<T>>>);

impl<T> Default for Areas<T> {
    fn default() -> Self {
        Self(HashMap::new())
    }
}

impl<T> Areas<T> {
    fn new(areas: impl IntoIterator<Item = (Area, T)>) -> Self {
        let mut sheets: HashMap<_, Vec<_>> = HashMap::new();
        for (area, value) in areas {
            sheets
                .entry(area.sheet)
                .or_default()
                .push((Rectangle::of(&area), value));
        }
        Self(
            sheets
                .into_iter()
                .filter_map(|(sheet, rectangles)| {
                    RectangleIndex::build(rectangles).map(|index| (sheet, index))
                })
                .collect(),
        )
    }

    fn any(&self, area: &Area, accept: &mut impl FnMut(&T) -> bool) -> bool {
        self.0
            .get(&area.sheet)
            .is_some_and(|index| index.any_intersection(Rectangle::of(area), accept))
    }
}

fn rect(sheet: u32, row: i32, column: i32, width: i32, height: i32) -> Area {
    Area {
        sheet,
        row,
        column,
        width,
        height,
    }
}

fn point((sheet, row, column): Position) -> Area {
    rect(sheet, row, column, 1, 1)
}

fn contains(area: &Area, sheet: u32, row: i32, column: i32) -> bool {
    area.sheet == sheet && Rectangle::of(area).covers(Rectangle::of(&point((sheet, row, column))))
}

fn footprint(diff: &Diff) -> Option<Area> {
    let (sheet, row, column, width, height) = match diff {
        Diff::SetArrayValue {
            sheet,
            row,
            column,
            width,
            height,
            ..
        }
        | Diff::RangeClearContents {
            sheet,
            row,
            column,
            width,
            height,
            ..
        }
        | Diff::RangeClearAll {
            sheet,
            row,
            column,
            width,
            height,
            ..
        } => (*sheet, *row, *column, *width, *height),
        _ => return None,
    };
    Some(rect(sheet, row, column, width, height))
}

fn valid_extent(area: &Area) -> bool {
    area.row >= 1
        && area.column >= 1
        && area.width >= 1
        && area.height >= 1
        && i64::from(area.row) + i64::from(area.height) <= i64::from(LAST_ROW) + 1
        && i64::from(area.column) + i64::from(area.width) <= i64::from(LAST_COLUMN) + 1
}

#[derive(Default)]
struct Writes<'a> {
    diffs: &'a [Diff],
    points: HashMap<Position, (usize, usize)>,
    ranges: Areas<usize>,
    moved_formulas: HashMap<usize, &'a str>,
    single_write: Option<usize>,
}

impl<'a> Writes<'a> {
    fn new(diffs: &'a [Diff]) -> Self {
        let moved_formulas = metadata(diffs)
            .into_iter()
            .flat_map(|m| &m.moves)
            .map(|m| (m.destination_write, m.destination_formula.as_str()))
            .collect();
        let mut points = HashMap::new();
        let mut ranges = Vec::new();
        let mut write_count = 0;
        let mut single_write = None;
        for (i, diff) in diffs.iter().enumerate() {
            let area = match diff {
                Diff::SetCellValue {
                    sheet, row, column, ..
                } => point((*sheet, *row, *column)),
                _ => {
                    let Some(area) = footprint(diff) else {
                        continue;
                    };
                    area
                }
            };
            write_count += 1;
            single_write = Some(i);
            if area.width == 1 && area.height == 1 {
                points
                    .entry((area.sheet, area.row, area.column))
                    .and_modify(|(_, last)| *last = i)
                    .or_insert((i, i));
            } else {
                ranges.push((area, i));
            }
        }
        Self {
            diffs,
            points,
            ranges: Areas::new(ranges),
            moved_formulas,
            single_write: single_write.filter(|_| write_count == 1),
        }
    }

    fn index_at(&self, position: Position, last: bool) -> Option<usize> {
        let mut result = self
            .points
            .get(&position)
            .map(|&(first, final_write)| if last { final_write } else { first });
        self.ranges.any(&point(position), &mut |&candidate| {
            result = Some(result.map_or(candidate, |current| {
                if last {
                    current.max(candidate)
                } else {
                    current.min(candidate)
                }
            }));
            false
        });
        result
    }

    // A clipboard paste can capture the real before-image in a preceding clear,
    // with an empty snapshot on the later SetArrayValue.
    fn before(&self, position: Position) -> Option<Option<&'a Cell>> {
        self.snapshot_at(self.index_at(position, false)?, position)
    }

    fn snapshot_at(&self, index: usize, position: Position) -> Option<Option<&'a Cell>> {
        let diff = self.diffs.get(index)?;
        let (row, column, values) = match diff {
            Diff::SetCellValue { old_value, .. } => return Some(old_value.as_ref().as_ref()),
            Diff::SetArrayValue {
                row,
                column,
                old_values,
                ..
            }
            | Diff::RangeClearContents {
                row,
                column,
                old_value: old_values,
                ..
            }
            | Diff::RangeClearAll {
                row,
                column,
                old_value: old_values,
                ..
            } => (*row, *column, old_values),
            _ => return None,
        };
        Some(
            values
                .get((position.1 - row) as usize)?
                .get((position.2 - column) as usize)?
                .as_ref(),
        )
    }

    fn matches_after(
        &self,
        model: &mut Model<'_>,
        position: Position,
        replacement_arrays: &mut HashMap<usize, bool>,
    ) -> Result<bool, String> {
        let Some(index) = self.index_at(position, true) else {
            return Ok(false);
        };
        self.matches_diff_after(model, index, position, replacement_arrays)
    }

    fn matches_diff_after(
        &self,
        model: &mut Model<'_>,
        index: usize,
        position: Position,
        replacement_arrays: &mut HashMap<usize, bool>,
    ) -> Result<bool, String> {
        let (sheet, row, column) = position;
        let ws = model.workbook.worksheet(sheet)?;
        let current = ws.cell(row, column);
        let input = match &self.diffs[index] {
            Diff::SetArrayValue {
                row: ar,
                column: ac,
                width,
                height,
                new_value,
                ..
            } if new_value.starts_with('=') => {
                if (row, column) != (*ar, *ac) && !owned_child(current.as_deref(), (*ar, *ac)) {
                    return Ok(false);
                }
                if let Entry::Vacant(entry) = replacement_arrays.entry(index) {
                    let matches = if let Some(text) = self.moved_formulas.get(&index) {
                        cse_matches(ws, (*ar, *ac), (*width, *height), text)
                    } else {
                        matches!(ws.cell(*ar, *ac).as_deref(),
                            Some(Cell::ArrayFormula { kind: ArrayKind::Cse, r, .. }) if *r == (*width, *height))
                            && model.cell_matches_formula_body(sheet, *ar, *ac, &new_value[1..])?
                    };
                    entry.insert(matches);
                }
                return Ok(replacement_arrays[&index]);
            }
            Diff::SetCellValue { new_value, .. } | Diff::SetArrayValue { new_value, .. } => {
                new_value
            }
            _ => "",
        };
        if matches!(
            current.as_deref(),
            Some(Cell::ArrayFormula {
                kind: ArrayKind::Cse,
                ..
            })
        ) {
            return Ok(false);
        }
        model.cell_matches_input(sheet, row, column, input)
    }
}

impl ArrayReplay {
    pub(super) fn prepare(
        model: &mut Model<'_>,
        diffs: &[Diff],
        undo: bool,
    ) -> Result<Self, String> {
        validate_array_writes(diffs)?;
        let mut old_groups = HashMap::new();
        for diff in diffs {
            diff.visit_old_cells(|sheet, row, column, cell| {
                if let Cell::ArrayFormula {
                    kind: ArrayKind::Cse,
                    r: (w, h),
                    f,
                    ..
                } = cell
                {
                    old_groups.entry((sheet, row, column)).or_insert(CseGroup {
                        area: rect(sheet, row, column, *w, *h),
                        formula: *f,
                        blocked: false,
                    });
                }
            });
        }
        let data = metadata(diffs);
        if data.is_none() && !old_groups.is_empty() {
            return Err("CSE replay is missing formula metadata".into());
        }
        let mut replay = Self {
            formulas: data
                .into_iter()
                .flat_map(|d| &d.formulas)
                .map(|(s, f, text)| ((*s, *f), text.clone()))
                .collect(),
            strings: data.into_iter().flat_map(|d| &d.strings).cloned().collect(),
            ..Self::default()
        };
        let array_writes: Vec<_> = diffs
            .iter()
            .enumerate()
            .filter_map(|(i, diff)| {
                matches!(diff, Diff::SetArrayValue { .. })
                    .then(|| footprint(diff))
                    .flatten()
                    .map(|area| (i, area))
            })
            .collect();
        if old_groups.is_empty() && array_writes.is_empty() {
            return Ok(replay);
        }
        replay.guards_arrays = true;
        let writes = if undo || !array_writes.is_empty() {
            Writes::new(diffs)
        } else {
            Writes::default()
        };
        let mut groups: Vec<_> = old_groups.into_values().collect();
        groups.sort_unstable_by_key(|g| (g.area.sheet, g.area.row, g.area.column));

        let merge_changes = merge_changes(diffs);
        let sheets: HashSet<_> = groups.iter().map(|g| g.area.sheet).collect();
        let mut merge_rectangles = Vec::new();
        for sheet in sheets {
            let ws = model.workbook.worksheet(sheet)?;
            let mut merged = ws.merged_cells.clone();
            if undo {
                for change in merge_changes.get(&sheet).into_iter().flatten().rev() {
                    apply_merge_delta(&mut merged, change.after, change.before, |_| false);
                }
            }
            for merge in &merged {
                merge_rectangles.push((
                    rect(sheet, merge.row, merge.column, merge.width, merge.height),
                    (merge.row, merge.column),
                ));
            }
        }
        let merges = Areas::new(merge_rectangles);
        let mut replacement_arrays = HashMap::new();
        let mut retire_by_group = Vec::with_capacity(groups.len());
        for group in &mut groups {
            let mut retire = HashSet::new();
            let preflight = ReplayPreflight {
                formulas: &replay.formulas,
                strings: &replay.strings,
                writes: &writes,
                merges: &merges,
            };
            group.blocked = !group.can_replay(
                model,
                &preflight,
                undo,
                &mut replacement_arrays,
                &mut retire,
            )?;
            retire_by_group.push(retire);
        }

        let mut rejected = Vec::new();
        let mut retire_by_write = Vec::new();
        for (index, area) in &array_writes {
            // The cut preflight already validates both ends as one transaction.
            if writes.moved_formulas.contains_key(index) {
                continue;
            }
            if !undo
                && merges_at_write(model, area.sheet, *index, &merge_changes)?
                    .iter()
                    .any(|merge| merge.intersects(area.row, area.column, area.width, area.height))
            {
                rejected.push(copy_area(area));
                continue;
            }
            match replay.can_replay_write(
                model,
                area,
                &writes,
                undo,
                &mut replacement_arrays,
                &groups,
            )? {
                Some(retire) => retire_by_write.push((area, retire)),
                None => rejected.push(copy_area(area)),
            }
        }
        let blocked = expand_blocked(model, &mut groups, &array_writes, rejected)?;

        replay.single_groups = groups
            .iter()
            .enumerate()
            .filter_map(|(i, g)| {
                (g.area.width == 1 && g.area.height == 1)
                    .then_some(((g.area.sheet, g.area.row, g.area.column), i))
            })
            .collect();
        replay.multi_groups = Areas::new(
            groups
                .iter()
                .enumerate()
                .filter(|(_, g)| g.area.width != 1 || g.area.height != 1)
                .map(|(i, g)| (copy_area(&g.area), i)),
        );
        replay.blocked = Areas::new(blocked.into_iter().map(|area| (area, ())));
        replay.dynamic_to_retire = groups
            .iter()
            .zip(retire_by_group)
            .filter(|(g, _)| !g.blocked)
            .flat_map(|(_, anchors)| anchors)
            .collect();
        for (area, anchors) in retire_by_write {
            if !replay.blocks_range(area) {
                replay.dynamic_to_retire.extend(anchors);
            }
        }
        replay.groups = groups;
        if let Some(data) = data {
            replay.check_moves(model, diffs, data, undo)?;
        }
        Ok(replay)
    }

    pub(super) fn skips(&self, sheet: u32, row: i32, column: i32) -> bool {
        self.blocks_range(&point((sheet, row, column)))
    }

    pub(super) fn blocks_range(&self, area: &Area) -> bool {
        self.blocked.any(area, &mut |_| true)
    }

    pub(super) fn replay_merges(
        &self,
        model: &mut Model<'_>,
        sheet: u32,
        before: &[MergedCell],
        after: &[MergedCell],
    ) -> Result<bool, String> {
        if !self.guards_arrays {
            return model.replace_merged_cells(sheet, after.to_vec());
        }
        let mut merges = model.workbook.worksheet(sheet)?.merged_cells.clone();
        apply_merge_delta(&mut merges, before, after, |m| {
            self.blocks_range(&rect(sheet, m.row, m.column, m.width, m.height))
        });
        model.replace_merged_cells(sheet, merges)
    }

    fn can_replay_write(
        &self,
        model: &mut Model<'_>,
        area: &Area,
        writes: &Writes<'_>,
        undo: bool,
        replacement_arrays: &mut HashMap<usize, bool>,
        groups: &[CseGroup],
    ) -> Result<Option<HashSet<Position>>, String> {
        let mut retire = HashSet::new();
        let single = writes.single_write;
        let single_diff = single.map(|i| &writes.diffs[i]);
        let isolated_input = single_diff.and_then(|diff| match diff {
            Diff::SetArrayValue { new_value, .. } if !new_value.starts_with('=') => {
                Some(model.classify_replay_input(new_value))
            }
            _ => None,
        });
        let expects_empty = if undo {
            matches!(isolated_input, Some(crate::model::ReplayInput::Empty))
        } else {
            matches!(
                single_diff,
                Some(Diff::SetArrayValue { old_values, .. })
                    if old_values.iter().flatten()
                        .all(|cell| matches!(cell, None | Some(Cell::EmptyCell { .. })))
            )
        };
        if expects_empty {
            let ws = model.workbook.worksheet(area.sheet)?;
            for (row, column, cell) in ws.sheet_data.cells_in_rect(
                area.row,
                area.row + area.height - 1,
                area.column,
                area.column + area.width - 1,
            ) {
                match &*cell {
                    Cell::EmptyCell { .. } => {}
                    Cell::SpillCell { a, .. }
                        if owns_dynamic_child(ws, *a, (area.sheet, row, column)) =>
                    {
                        if undo {
                            retire.insert((area.sheet, a.0, a.1));
                        }
                    }
                    _ => return Ok(None),
                }
            }
            return Ok(Some(retire));
        }
        for row in area.row..area.row + area.height {
            for column in area.column..area.column + area.width {
                let position = (area.sheet, row, column);
                let ws = model.workbook.worksheet(area.sheet)?;
                let current = ws.cell(row, column);
                let matches = if undo {
                    let Some(index) = single.or_else(|| writes.index_at(position, true)) else {
                        return Ok(None);
                    };
                    let expected_empty = match &writes.diffs[index] {
                        Diff::SetCellValue { new_value, .. }
                        | Diff::SetArrayValue { new_value, .. } => new_value.is_empty(),
                        _ => true,
                    };
                    if expected_empty {
                        if let Some(Cell::SpillCell { a, .. }) = current.as_deref() {
                            if owns_dynamic_child(ws, *a, position) {
                                retire.insert((area.sheet, a.0, a.1));
                                continue;
                            }
                        }
                    }
                    match &isolated_input {
                        Some(crate::model::ReplayInput::Formula(body)) => {
                            !matches!(
                                current.as_deref(),
                                Some(Cell::ArrayFormula {
                                    kind: ArrayKind::Cse,
                                    ..
                                })
                            ) && model.cell_matches_formula_body(area.sheet, row, column, body)?
                        }
                        Some(input) => model.cell_matches_replay_value(current.as_deref(), input),
                        None => {
                            writes.matches_diff_after(model, index, position, replacement_arrays)?
                        }
                    }
                } else {
                    single
                        .or_else(|| writes.index_at(position, false))
                        .and_then(|index| writes.snapshot_at(index, position))
                        .is_some_and(|old| {
                            self.matches_snapshot(
                                ws,
                                &model.workbook.shared_strings,
                                position,
                                current.as_deref(),
                                old,
                                groups,
                            )
                        })
                };
                if !matches {
                    return Ok(None);
                }
            }
        }
        Ok(Some(retire))
    }

    /// Autofill can record a whole CSE replacement as individual cell writes.
    pub(super) fn before_forward_cell(
        &self,
        model: &mut Model<'_>,
        sheet: u32,
        row: i32,
        column: i32,
    ) -> Result<(), String> {
        let mut group = self.single_groups.get(&(sheet, row, column)).copied();
        if group.is_none() {
            self.multi_groups
                .any(&point((sheet, row, column)), &mut |&i| {
                    group = Some(i);
                    true
                });
        }
        let Some(i) = group else {
            return Ok(());
        };
        let group = &self.groups[i];
        let ws = model.workbook.worksheet_mut(sheet)?;
        let area = &group.area;
        if group.matches_anchor(ws, &self.formulas) {
            ws.clear_spill_children((area.row, area.column), (area.width, area.height));
            ws.cell_clear_contents(area.row, area.column)?;
        }
        Ok(())
    }

    pub(super) fn restore_cell(
        &self,
        model: &mut Model<'_>,
        sheet: u32,
        row: i32,
        column: i32,
        mut cell: Cell,
    ) -> Result<(), String> {
        if let Cell::ArrayFormula { f, .. } | Cell::CellFormula { f, .. } = &mut cell {
            let key = (sheet, *f);
            if let Some(text) = self.formulas.get(&key) {
                let mut localized = self.localized.borrow_mut();
                *f = match localized.entry(key) {
                    Entry::Occupied(entry) => *entry.get(),
                    Entry::Vacant(entry) => {
                        *entry.insert(model.intern_replay_formula(sheet, text)?)
                    }
                };
            }
        }
        if let Cell::SharedString { si, .. } = &mut cell {
            if let Some(text) = self.strings.get(si) {
                *si = model.intern_shared_string(text);
            }
        }
        model
            .workbook
            .worksheet_mut(sheet)?
            .restore_replay_cell(row, column, cell)
    }

    pub(super) fn retire_dynamic(&self, model: &mut Model<'_>) -> Result<(), String> {
        for &(sheet, row, column) in &self.dynamic_to_retire {
            let ws = model.workbook.worksheet_mut(sheet)?;
            let Some(extent) = dynamic_extent(ws, (row, column)) else {
                continue;
            };
            ws.clear_spill_children((row, column), extent);
            if let Some(Cell::ArrayFormula { r, .. }) = ws.cell_mut(row, column) {
                *r = (1, 1);
            }
        }
        Ok(())
    }

    pub(super) fn finish_undo(&self, model: &mut Model<'_>) -> Result<(), String> {
        for group in self.groups.iter().filter(|g| !g.blocked) {
            let area = &group.area;
            if group.matches_anchor(model.workbook.worksheet(area.sheet)?, &self.formulas) {
                model.repair_or_retire_cse(
                    area.sheet,
                    (area.row, area.column),
                    (area.width, area.height),
                )?;
            }
        }
        Ok(())
    }

    fn check_moves(
        &self,
        model: &Model<'_>,
        diffs: &[Diff],
        data: &CseReplayMetadata,
        undo: bool,
    ) -> Result<(), String> {
        if data.moves.is_empty() {
            return Ok(());
        }
        let blocked = || {
            "CSE cut is blocked by a conflicting edit. Clear the conflict before retrying."
                .to_owned()
        };
        if !self.blocked.0.is_empty() {
            return Err(blocked());
        }
        if self.writes_foreign_cse(model, diffs, data, undo)? {
            return Err(blocked());
        }
        let merge_changes = merge_changes(diffs);
        let expected = |sheet| {
            merge_changes.get(&sheet).and_then(|changes| {
                if undo {
                    changes.last().map(|c| c.after)
                } else {
                    changes.first().map(|c| c.before)
                }
            })
        };
        for movement in &data.moves {
            let (source, target, dest) = move_diffs(diffs, movement)?;
            let source = footprint(source).ok_or_else(blocked)?;
            let ws = model.workbook.worksheet(dest.sheet)?;
            if (undo
                && foreign_merge(
                    model.workbook.worksheet(source.sheet)?,
                    &source,
                    expected(source.sheet),
                ))
                || foreign_merge(ws, &dest, expected(dest.sheet))
            {
                return Err(blocked());
            }
            if !undo
                && merges_at_write(
                    model,
                    dest.sheet,
                    movement.destination_write,
                    &merge_changes,
                )?
                .iter()
                .any(|merge| merge.intersects(dest.row, dest.column, dest.width, dest.height))
            {
                return Err(blocked());
            }
            if undo
                && !cse_matches(
                    ws,
                    (dest.row, dest.column),
                    (dest.width, dest.height),
                    &movement.destination_formula,
                )
            {
                return Err(blocked());
            }
            let Diff::RangeClearContents {
                row,
                column,
                old_value,
                ..
            } = target
            else {
                unreachable!()
            };
            for r in dest.row..dest.row + dest.height {
                for c in dest.column..dest.column + dest.width {
                    let cell = ws.cell(r, c);
                    if undo {
                        if (r, c) != (dest.row, dest.column)
                            && !owned_child(cell.as_deref(), (dest.row, dest.column))
                        {
                            return Err(blocked());
                        }
                    } else {
                        let old = old_value
                            .get((r - *row) as usize)
                            .and_then(|line| line.get((c - *column) as usize))
                            .ok_or_else(blocked)?;
                        if !self.matches_snapshot(
                            ws,
                            &model.workbook.shared_strings,
                            (dest.sheet, r, c),
                            cell.as_deref(),
                            old.as_ref(),
                            &self.groups,
                        ) {
                            return Err(blocked());
                        }
                    }
                }
            }
        }
        Ok(())
    }

    fn writes_foreign_cse(
        &self,
        model: &Model<'_>,
        diffs: &[Diff],
        data: &CseReplayMetadata,
        undo: bool,
    ) -> Result<bool, String> {
        let mut known = HashSet::new();
        for group in &self.groups {
            let area = &group.area;
            if group.matches_anchor(model.workbook.worksheet(area.sheet)?, &self.formulas) {
                known.insert((area.sheet, area.row, area.column));
            }
        }
        if undo {
            for movement in &data.moves {
                let (_, _, dest) = move_diffs(diffs, movement)?;
                let ws = model.workbook.worksheet(dest.sheet)?;
                if cse_matches(
                    ws,
                    (dest.row, dest.column),
                    (dest.width, dest.height),
                    &movement.destination_formula,
                ) {
                    known.insert((dest.sheet, dest.row, dest.column));
                }
            }
        }
        let writes: Vec<_> = diffs
            .iter()
            .filter_map(|diff| {
                let area = match diff {
                    Diff::SetCellValue {
                        sheet, row, column, ..
                    } => point((*sheet, *row, *column)),
                    _ => footprint(diff)?,
                };
                Some((area, diff))
            })
            .collect();
        let sheets: HashSet<_> = writes.iter().map(|(area, _)| area.sheet).collect();
        let writes = Areas::new(writes);
        for sheet in sheets {
            let ws = model.workbook.worksheet(sheet)?;
            for (row, column, cell) in ws.sheet_data.cells() {
                if let Cell::ArrayFormula {
                    r: (w, h),
                    kind: ArrayKind::Cse,
                    ..
                } = &*cell
                {
                    if known.contains(&(sheet, row, column)) {
                        continue;
                    }
                    let area = rect(sheet, row, column, *w, *h);
                    if writes.any(&area, &mut |&diff| {
                        if undo
                            && matches!(
                                diff,
                                Diff::RangeClearContents { .. } | Diff::RangeClearAll { .. }
                            )
                        {
                            let mut restores = false;
                            diff.visit_old_cells(|s, r, c, _| restores |= contains(&area, s, r, c));
                            restores
                        } else {
                            true
                        }
                    }) {
                        return Ok(true);
                    }
                }
            }
        }
        Ok(false)
    }

    fn matches_snapshot(
        &self,
        ws: &Worksheet,
        shared_strings: &[String],
        position: Position,
        current: Option<&Cell>,
        old: Option<&Cell>,
        groups: &[CseGroup],
    ) -> bool {
        let (sheet, row, column) = position;
        if let Some(Cell::SpillCell { a, .. }) = current {
            if vacant_snapshot(old, &self.strings)
                && groups.iter().any(|group| {
                    (group.area.row, group.area.column) == *a
                        && contains(&group.area, sheet, row, column)
                        && group.matches_anchor(ws, &self.formulas)
                })
            {
                return true;
            }
        }
        match (current, old) {
            (
                None | Some(Cell::EmptyCell { .. }),
                None | Some(Cell::EmptyCell { .. } | Cell::SpillCell { .. }),
            ) => true,
            (
                Some(Cell::SpillCell { a, .. }),
                None | Some(Cell::EmptyCell { .. } | Cell::SpillCell { .. }),
            ) if owns_dynamic_child(ws, *a, position) => true,
            (Some(Cell::SpillCell { a, .. }), Some(Cell::SpillCell { a: old, .. })) => a == old,
            (Some(Cell::SharedString { si, .. }), Some(Cell::SharedString { si: old, .. })) => self
                .strings
                .get(old)
                .is_some_and(|text| shared_strings.get(*si as usize) == Some(text)),
            (Some(current), Some(old)) => {
                if let (Some(current_f), Some(old_f)) = (current.get_formula(), old.get_formula()) {
                    let same_kind = match (current, old) {
                        (Cell::CellFormula { .. }, Cell::CellFormula { .. }) => true,
                        (
                            Cell::ArrayFormula { kind: k, r, .. },
                            Cell::ArrayFormula {
                                kind: old_k,
                                r: old_r,
                                ..
                            },
                        ) => k == old_k && (k == &ArrayKind::Dynamic || r == old_r),
                        _ => false,
                    };
                    return same_kind
                        && self.formulas.get(&(sheet, old_f)).is_some_and(|text| {
                            ws.shared_formulas.get(current_f as usize) == Some(text)
                        });
                }
                let (mut current, mut old) = (current.clone(), old.clone());
                current.set_style(0);
                old.set_style(0);
                current == old
            }
            _ => false,
        }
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

// Build a single exclusion mask for historical groups, rejected whole writes,
// and the live arrays owning any of those cells.
fn expand_blocked(
    model: &Model<'_>,
    groups: &mut [CseGroup],
    array_writes: &[(usize, Area)],
    mut areas: Vec<Area>,
) -> Result<Vec<Area>, String> {
    areas.extend(
        groups
            .iter()
            .filter(|g| g.blocked)
            .map(|g| copy_area(&g.area)),
    );
    if areas.is_empty() {
        return Ok(areas);
    }
    let historical = Areas::new(
        groups
            .iter()
            .enumerate()
            .map(|(i, g)| (copy_area(&g.area), i)),
    );
    let writes = Areas::new(
        array_writes
            .iter()
            .map(|(i, area)| (copy_area(area), (*i, area))),
    );
    let mut seen_writes = HashSet::new();
    let mut seen_areas = HashSet::new();
    let mut seen_live = HashSet::new();
    let mut next = 0;
    while let Some(area) = areas.get(next).map(copy_area) {
        next += 1;
        if !valid_extent(&area) || !seen_areas.insert((area.sheet, Rectangle::of(&area))) {
            continue;
        }
        historical.any(&area, &mut |&index| {
            let group = &mut groups[index];
            if !std::mem::replace(&mut group.blocked, true) {
                areas.push(copy_area(&group.area));
            }
            false
        });
        writes.any(&area, &mut |&(index, written)| {
            if seen_writes.insert(index) {
                areas.push(copy_area(written));
            }
            false
        });
        let ws = model.workbook.worksheet(area.sheet)?;
        for (row, column, cell) in ws.sheet_data.cells_in_rect(
            area.row,
            area.row + area.height - 1,
            area.column,
            area.column + area.width - 1,
        ) {
            let Some((r, c)) = cell.array_anchor_at(row, column) else {
                continue;
            };
            if seen_live.insert((area.sheet, r, c)) {
                if let Some(Cell::ArrayFormula { r: (w, h), .. }) = ws.cell(r, c).as_deref() {
                    areas.push(rect(area.sheet, r, c, *w, *h));
                }
            }
        }
    }
    Ok(areas)
}

fn copy_area(area: &Area) -> Area {
    rect(area.sheet, area.row, area.column, area.width, area.height)
}

fn owned_child(cell: Option<&Cell>, owner: (i32, i32)) -> bool {
    matches!(cell, Some(Cell::SpillCell { a, .. }) if *a == owner)
}

fn vacant_snapshot(cell: Option<&Cell>, strings: &HashMap<i32, String>) -> bool {
    match cell {
        None | Some(Cell::EmptyCell { .. }) => true,
        Some(Cell::SharedString { si, .. }) => strings.get(si).is_some_and(String::is_empty),
        _ => false,
    }
}

fn owns_dynamic_child(ws: &Worksheet, anchor: (i32, i32), (sheet, row, column): Position) -> bool {
    dynamic_extent(ws, anchor)
        .is_some_and(|(w, h)| contains(&rect(sheet, anchor.0, anchor.1, w, h), sheet, row, column))
}

fn dynamic_extent(ws: &Worksheet, (row, column): (i32, i32)) -> Option<(i32, i32)> {
    match ws.cell(row, column).as_deref() {
        Some(Cell::ArrayFormula {
            r,
            kind: ArrayKind::Dynamic,
            ..
        }) => Some(*r),
        _ => None,
    }
}

fn cse_matches(ws: &Worksheet, (row, column): (i32, i32), size: (i32, i32), text: &str) -> bool {
    matches!(ws.cell(row,column).as_deref(), Some(Cell::ArrayFormula { f, r, kind: ArrayKind::Cse, .. })
        if *r == size && ws.shared_formulas.get(*f as usize).is_some_and(|value| value == text))
}

struct MergeChange<'a> {
    index: usize,
    before: &'a [MergedCell],
    after: &'a [MergedCell],
}

fn merge_changes(diffs: &[Diff]) -> HashMap<u32, Vec<MergeChange<'_>>> {
    let mut changes: HashMap<u32, Vec<_>> = HashMap::new();
    for (index, diff) in diffs.iter().enumerate() {
        if let Diff::SetMergedCells {
            sheet,
            old_value,
            new_value,
        } = diff
        {
            changes.entry(*sheet).or_default().push(MergeChange {
                index,
                before: old_value,
                after: new_value,
            });
        }
    }
    changes
}

fn apply_merge_delta(
    merges: &mut Vec<MergedCell>,
    before: &[MergedCell],
    after: &[MergedCell],
    blocked: impl Fn(&MergedCell) -> bool,
) {
    merges.retain(|m| !before.contains(m) || after.contains(m) || blocked(m));
    for merge in after {
        if !before.contains(merge)
            && !blocked(merge)
            && !merges
                .iter()
                .any(|m| m.intersects(merge.row, merge.column, merge.width, merge.height))
        {
            merges.push(*merge);
        }
    }
}

fn merges_at_write(
    model: &Model<'_>,
    sheet: u32,
    index: usize,
    changes: &HashMap<u32, Vec<MergeChange<'_>>>,
) -> Result<Vec<MergedCell>, String> {
    let mut merges = model.workbook.worksheet(sheet)?.merged_cells.clone();
    for change in changes
        .get(&sheet)
        .into_iter()
        .flatten()
        .take_while(|c| c.index < index)
    {
        apply_merge_delta(&mut merges, change.before, change.after, |_| false);
    }
    Ok(merges)
}

fn foreign_merge(ws: &Worksheet, area: &Area, expected: Option<&[MergedCell]>) -> bool {
    ws.merged_cells.iter().any(|merge| {
        merge.intersects(area.row, area.column, area.width, area.height)
            && !(area.width == 1
                && area.height == 1
                && merge.row == area.row
                && merge.column == area.column)
            && !expected.is_some_and(|merges| merges.contains(merge))
    })
}

struct ReplayPreflight<'a> {
    formulas: &'a HashMap<(u32, i32), String>,
    strings: &'a HashMap<i32, String>,
    writes: &'a Writes<'a>,
    merges: &'a Areas<(i32, i32)>,
}

impl CseGroup {
    fn matches_anchor(&self, ws: &Worksheet, formulas: &HashMap<(u32, i32), String>) -> bool {
        let area = &self.area;
        formulas
            .get(&(area.sheet, self.formula))
            .is_some_and(|text| {
                cse_matches(ws, (area.row, area.column), (area.width, area.height), text)
            })
    }

    fn can_replay(
        &self,
        model: &mut Model<'_>,
        plan: &ReplayPreflight<'_>,
        undo: bool,
        replacement_arrays: &mut HashMap<usize, bool>,
        retire: &mut HashSet<Position>,
    ) -> Result<bool, String> {
        let Area {
            sheet,
            row,
            column,
            width,
            height,
        } = self.area;
        if !valid_extent(&self.area)
            || plan.merges.any(&self.area, &mut |&anchor| {
                !(width == 1 && height == 1 && anchor == (row, column))
            })
        {
            return Ok(false);
        }
        let current_is_old = self.matches_anchor(model.workbook.worksheet(sheet)?, plan.formulas);
        if !undo && !current_is_old {
            return Ok(false);
        }
        for r in row..row + height {
            for c in column..column + width {
                if undo && (r, c) != (row, column) {
                    let old = plan.writes.before((sheet, r, c)).flatten();
                    if !vacant_snapshot(old, plan.strings) && !owned_child(old, (row, column)) {
                        return Ok(false);
                    }
                }
                let ws = model.workbook.worksheet(sheet)?;
                let cell = ws.cell(r, c);
                let cell = cell.as_deref();
                if current_is_old
                    && ((r, c) == (row, column)
                        || owned_child(cell, (row, column))
                        || crate::types::Worksheet::vacant_cse_child(
                            cell,
                            &model.workbook.shared_strings,
                        ))
                {
                    continue;
                }
                if !undo {
                    return Ok(false);
                }
                match cell {
                    None | Some(Cell::EmptyCell { .. }) => continue,
                    Some(Cell::SpillCell { a, .. })
                        if dynamic_extent(ws, *a).is_some_and(|(w, h)| {
                            contains(&rect(sheet, a.0, a.1, w, h), sheet, r, c)
                        }) =>
                    {
                        retire.insert((sheet, a.0, a.1));
                        continue;
                    }
                    _ => {}
                }
                if !plan
                    .writes
                    .matches_after(model, (sheet, r, c), replacement_arrays)?
                {
                    return Ok(false);
                }
            }
        }
        Ok(true)
    }
}
