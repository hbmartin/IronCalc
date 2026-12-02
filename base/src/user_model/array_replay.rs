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

use payload::{metadata, move_diffs};
pub(super) use payload::{record_metadata, validate_wire};

type Position = (u32, i32, i32);

struct CseGroup {
    area: Area,
    formula: i32,
    blocked: bool,
}

#[derive(Default)]
pub(super) struct ArrayReplay {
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

#[derive(Clone, Copy)]
enum Written<'a> {
    Input(&'a str),
    Array {
        row: i32,
        column: i32,
        size: (i32, i32),
        formula: &'a str,
        canonical: bool,
    },
}

#[derive(Default)]
struct Writes<'a> {
    points: HashMap<Position, (usize, Written<'a>)>,
    ranges: Areas<(usize, Written<'a>)>,
}

impl<'a> Writes<'a> {
    fn new(diffs: &'a [Diff]) -> Self {
        let moves: HashMap<_, _> = metadata(diffs)
            .into_iter()
            .flat_map(|m| &m.moves)
            .map(|movement| {
                (
                    movement.destination_write,
                    movement.destination_formula.as_str(),
                )
            })
            .collect();
        let mut points = HashMap::new();
        let mut ranges = Vec::new();
        for (i, diff) in diffs.iter().enumerate() {
            if let Diff::SetCellValue {
                sheet,
                row,
                column,
                new_value,
                ..
            } = diff
            {
                points.insert((*sheet, *row, *column), (i, Written::Input(new_value)));
            } else if let Some(area) = footprint(diff) {
                let value = match diff {
                    Diff::SetArrayValue { new_value, .. } if new_value.starts_with('=') => {
                        Written::Array {
                            row: area.row,
                            column: area.column,
                            size: (area.width, area.height),
                            formula: moves.get(&i).copied().unwrap_or(new_value),
                            canonical: moves.contains_key(&i),
                        }
                    }
                    Diff::SetArrayValue { new_value, .. } => Written::Input(new_value),
                    _ => Written::Input(""),
                };
                if area.width == 1 && area.height == 1 {
                    points.insert((area.sheet, area.row, area.column), (i, value));
                } else {
                    ranges.push((area, (i, value)));
                }
            }
        }
        Self {
            points,
            ranges: Areas::new(ranges),
        }
    }

    fn at(&self, position: Position) -> Option<(usize, Written<'a>)> {
        let mut last = self.points.get(&position).copied();
        self.ranges.any(&point(position), &mut |&write| {
            if last.is_none_or(|(index, _)| index < write.0) {
                last = Some(write);
            }
            false
        });
        last
    }
}

impl ArrayReplay {
    pub(super) fn prepare(
        model: &mut Model<'_>,
        diffs: &[Diff],
        undo: bool,
    ) -> Result<Self, String> {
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
        let Some(data) = metadata(diffs) else {
            return if old_groups.is_empty() {
                Ok(Self::default())
            } else {
                Err("CSE replay is missing formula metadata".into())
            };
        };
        let formulas = data
            .formulas
            .iter()
            .map(|(s, f, text)| ((*s, *f), text.clone()))
            .collect();
        let strings = data.strings.iter().cloned().collect();
        if old_groups.is_empty() {
            return Ok(Self {
                formulas,
                strings,
                ..Self::default()
            });
        }
        let writes = if undo {
            Writes::new(diffs)
        } else {
            Writes::default()
        };
        let mut groups: Vec<_> = old_groups.into_values().collect();
        groups.sort_unstable_by_key(|g| (g.area.sheet, g.area.row, g.area.column));

        let mut previous_merges = HashMap::new();
        if undo {
            for diff in diffs {
                if let Diff::SetMergedCells {
                    sheet, old_value, ..
                } = diff
                {
                    previous_merges
                        .entry(*sheet)
                        .or_insert(old_value.as_slice());
                }
            }
        }
        let sheets: HashSet<_> = groups.iter().map(|g| g.area.sheet).collect();
        let mut merge_rectangles = Vec::new();
        for sheet in sheets {
            let ws = model.workbook.worksheet(sheet)?;
            for merge in previous_merges
                .get(&sheet)
                .copied()
                .unwrap_or(&ws.merged_cells)
            {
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
                formulas: &formulas,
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

        // A blocked old rectangle can share a write with another old group.
        // Visit each connected write at most once.
        if groups.iter().any(|g| g.blocked) {
            let all_groups = Areas::new(
                groups
                    .iter()
                    .enumerate()
                    .map(|(i, g)| (copy_area(&g.area), i)),
            );
            let array_writes = Areas::new(diffs.iter().enumerate().filter_map(|(i, diff)| {
                matches!(diff, Diff::SetArrayValue { .. })
                    .then(|| footprint(diff))
                    .flatten()
                    .map(|area| (area, i))
            }));
            let mut pending: Vec<_> = groups
                .iter()
                .enumerate()
                .filter_map(|(i, g)| g.blocked.then_some(i))
                .collect();
            let mut visited = HashSet::new();
            while let Some(i) = pending.pop() {
                let area = copy_area(&groups[i].area);
                array_writes.any(&area, &mut |&write| {
                    if visited.insert(write) {
                        if let Some(area) = footprint(&diffs[write]) {
                            all_groups.any(&area, &mut |&index| {
                                if !std::mem::replace(&mut groups[index].blocked, true) {
                                    pending.push(index);
                                }
                                false
                            });
                        }
                    }
                    false
                });
            }
        }

        let single_groups = groups
            .iter()
            .enumerate()
            .filter_map(|(i, g)| {
                (g.area.width == 1 && g.area.height == 1)
                    .then_some(((g.area.sheet, g.area.row, g.area.column), i))
            })
            .collect();
        let multi_groups = Areas::new(
            groups
                .iter()
                .enumerate()
                .filter(|(_, g)| g.area.width != 1 || g.area.height != 1)
                .map(|(i, g)| (copy_area(&g.area), i)),
        );
        let blocked = Areas::new(
            groups
                .iter()
                .filter(|g| g.blocked)
                .map(|g| (copy_area(&g.area), ())),
        );
        let dynamic_to_retire = groups
            .iter()
            .zip(retire_by_group)
            .filter(|(g, _)| !g.blocked)
            .flat_map(|(_, anchors)| anchors)
            .collect();
        let replay = Self {
            groups,
            single_groups,
            multi_groups,
            blocked,
            formulas,
            strings,
            localized: RefCell::default(),
            dynamic_to_retire,
        };
        replay.check_moves(model, diffs, data, undo)?;
        Ok(replay)
    }

    pub(super) fn skips(&self, sheet: u32, row: i32, column: i32) -> bool {
        if let Some(&i) = self.single_groups.get(&(sheet, row, column)) {
            return self.groups[i].blocked;
        }
        self.blocks_range(&point((sheet, row, column)))
    }

    pub(super) fn blocks_range(&self, area: &Area) -> bool {
        self.blocked.any(area, &mut |_| true)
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
            if group.matches_anchor(model.workbook.worksheet(area.sheet)?, &self.formulas)
                && !model.repair_cse_children(
                    area.sheet,
                    area.row,
                    area.column,
                    (area.width, area.height),
                )?
            {
                return Err("CSE replay could not restore its complete array".into());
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
        if self.groups.iter().any(|group| group.blocked) {
            return Err(blocked());
        }
        if !undo && self.clears_foreign_cse(model, diffs)? {
            return Err(blocked());
        }
        let mut merge_changes: HashMap<u32, Vec<MergeChange<'_>>> = HashMap::new();
        for (index, diff) in diffs.iter().enumerate() {
            if let Diff::SetMergedCells {
                sheet,
                old_value,
                new_value,
            } = diff
            {
                merge_changes.entry(*sheet).or_default().push(MergeChange {
                    index,
                    before: old_value,
                    after: new_value,
                });
            }
        }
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
            if !undo {
                let before_write = merge_changes
                    .get(&dest.sheet)
                    .and_then(|changes| {
                        let previous =
                            changes.partition_point(|c| c.index < movement.destination_write);
                        previous.checked_sub(1).map(|i| changes[i].after)
                    })
                    .unwrap_or(&ws.merged_cells);
                if before_write
                    .iter()
                    .any(|merge| merge.intersects(dest.row, dest.column, dest.width, dest.height))
                {
                    return Err(blocked());
                }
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
                            dest.sheet,
                            cell.as_deref(),
                            old.as_ref(),
                        ) {
                            return Err(blocked());
                        }
                    }
                }
            }
        }
        Ok(())
    }

    fn clears_foreign_cse(&self, model: &Model<'_>, diffs: &[Diff]) -> Result<bool, String> {
        let known: HashSet<_> = self
            .groups
            .iter()
            .map(|group| (group.area.sheet, group.area.row, group.area.column))
            .collect();
        let mut checked = HashSet::new();
        for diff in diffs {
            if !matches!(
                diff,
                Diff::RangeClearContents { .. } | Diff::RangeClearAll { .. }
            ) {
                continue;
            }
            let Some(area) = footprint(diff) else {
                continue;
            };
            let ws = model.workbook.worksheet(area.sheet)?;
            for row in area.row..area.row.saturating_add(area.height) {
                for (column, cell) in ws.sheet_data.cells_in_row_between(
                    row,
                    area.column,
                    area.column.saturating_add(area.width).saturating_sub(1),
                ) {
                    if let Some((ar, ac)) = cell.array_anchor_at(row, column) {
                        let anchor = (area.sheet, ar, ac);
                        if checked.insert(anchor)
                            && !known.contains(&anchor)
                            && matches!(
                                ws.cell(ar, ac).as_deref(),
                                Some(Cell::ArrayFormula {
                                    kind: ArrayKind::Cse,
                                    ..
                                })
                            )
                        {
                            return Ok(true);
                        }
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
        sheet: u32,
        current: Option<&Cell>,
        old: Option<&Cell>,
    ) -> bool {
        match (current, old) {
            (
                None | Some(Cell::EmptyCell { .. }),
                None | Some(Cell::EmptyCell { .. } | Cell::SpillCell { .. }),
            ) => true,
            (
                Some(Cell::SpillCell { a, .. }),
                None | Some(Cell::EmptyCell { .. } | Cell::SpillCell { .. }),
            ) if dynamic_extent(ws, *a).is_some() => true,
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

fn copy_area(area: &Area) -> Area {
    rect(area.sheet, area.row, area.column, area.width, area.height)
}

fn owned_child(cell: Option<&Cell>, owner: (i32, i32)) -> bool {
    matches!(cell, Some(Cell::SpillCell { a, .. }) if *a == owner)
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
                let Some((index, write)) = plan.writes.at((sheet, r, c)) else {
                    return Ok(false);
                };
                match write {
                    Written::Input(input) => {
                        if !model.cell_matches_input(sheet, r, c, input)? {
                            return Ok(false);
                        }
                    }
                    Written::Array {
                        row,
                        column,
                        size,
                        formula,
                        canonical,
                    } => {
                        if (r, c) != (row, column) && !owned_child(cell, (row, column)) {
                            return Ok(false);
                        }
                        if let Entry::Vacant(entry) = replacement_arrays.entry(index) {
                            let matches = if canonical {
                                cse_matches(ws, (row, column), size, formula)
                            } else {
                                matches!(ws.cell(row,column).as_deref(),
                                    Some(Cell::ArrayFormula { kind: ArrayKind::Cse,r,.. }) if *r == size)
                                    && model.cell_matches_input(sheet, row, column, formula)?
                            };
                            entry.insert(matches);
                        }
                        if !replacement_arrays[&index] {
                            return Ok(false);
                        }
                    }
                }
            }
        }
        Ok(true)
    }
}
