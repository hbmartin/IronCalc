use std::{
    cell::RefCell,
    collections::{hash_map::Entry, HashMap, HashSet},
};

use crate::{
    constants::{LAST_COLUMN, LAST_ROW},
    expressions::types::Area,
    merged_cells::MergeIndex,
    model::ReplayInput,
    sheet_data::SavedCseCell,
    types::{ArrayKind, Cell, MergedCell, Worksheet},
    Model,
};

use super::{
    history::{CseReplayMetadata, Diff, MergeEditOrigin},
    rect_index::{Rectangle, RectangleIndex},
};

mod payload;
pub(super) mod rename;

use payload::{metadata, move_diffs, validate_snapshots};

pub(super) fn has_cut(diffs: &[Diff]) -> bool {
    metadata(diffs).is_some_and(|data| !data.moves.is_empty())
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum MergeReplay {
    Other,
    Clipboard,
    Autofill,
    Standalone,
}

fn merge_replay(diffs: &[Diff]) -> MergeReplay {
    let mut changes = diffs.iter().filter(|diff| {
        matches!(diff, Diff::SetMergedCells { old_value, new_value, .. } if old_value != new_value)
    });
    let Some(Diff::SetMergedCells { sheet, .. }) = changes.next() else {
        return MergeReplay::Other;
    };
    if let Some(origin) = diffs.iter().find_map(|diff| match diff {
        Diff::MergeEditOrigin(origin) => Some(origin),
        _ => None,
    }) {
        return match origin {
            MergeEditOrigin::CsvPaste => MergeReplay::Clipboard,
            MergeEditOrigin::Autofill => MergeReplay::Autofill,
        };
    }
    // Rich paste records a range clear. Legacy merge-first writes could be
    // either CSV paste or autofill and retain clipboard conflict protection.
    if diffs
        .iter()
        .any(|diff| matches!(diff, Diff::RangeClearContents { .. }))
        || (matches!(diffs.first(), Some(Diff::SetMergedCells { old_value, new_value, .. })
                if new_value.len() < old_value.len()
                    && MergeDelta::between(old_value, new_value).added.is_empty())
            && diffs
                .iter()
                .any(|diff| matches!(diff, Diff::SetCellValue { .. })))
    {
        return MergeReplay::Clipboard;
    }
    if changes.next().is_none()
        && diffs.iter().all(|diff| match diff {
            Diff::SetMergedCells { sheet: s, .. }
            | Diff::SetCellValue { sheet: s, .. }
            | Diff::SetArrayValue {
                sheet: s,
                width: 1,
                height: 1,
                ..
            }
            | Diff::SetCellStyle { sheet: s, .. }
            | Diff::SetCellLink { sheet: s, .. } => s == sheet,
            Diff::CseReplay(_) => true,
            _ => false,
        })
    {
        return MergeReplay::Standalone;
    }
    MergeReplay::Other
}

pub(super) fn stage_merge_replay(diffs: &[Diff], undo: bool) -> bool {
    match merge_replay(diffs) {
        MergeReplay::Clipboard | MergeReplay::Autofill => true,
        MergeReplay::Standalone => diffs.iter().any(|diff| {
            let Diff::SetMergedCells {
                old_value,
                new_value,
                ..
            } = diff
            else {
                return false;
            };
            let (before, after) = if undo {
                (new_value, old_value)
            } else {
                (old_value, new_value)
            };
            !MergeDelta::between(before, after).added.is_empty()
        }),
        MergeReplay::Other => false,
    }
}

pub(super) fn mark_merge_edit(diffs: &mut Vec<Diff>, origin: MergeEditOrigin) {
    if diffs.iter().any(|diff| matches!(diff, Diff::SetMergedCells { old_value, new_value, .. } if old_value != new_value)) {
        diffs.push(Diff::MergeEditOrigin(origin));
    }
}

pub(super) const AUTOFILL_CONFLICT: &str =
    "Autofill replay overlaps a conflicting edit. Clear the conflict before retrying.";
pub(super) const MERGE_RESTORE_CONFLICT: &str =
    "Merge replay cannot restore the saved cells behind a fixed-size array over an intervening edit.";
pub(super) const CSE_CUT_CONFLICT: &str =
    "CSE cut is blocked by a conflicting edit. Clear the conflict before retrying.";
pub(super) const CLIPBOARD_CONFLICT: &str =
    "Clipboard replay is blocked by a conflicting edit. Clear the conflict before retrying.";
pub(super) const CSE_RECOVERY_CONFLICT: &str =
    "Cannot restore the fixed-size array and its saved values over a conflicting edit";
pub(super) const MERGE_RESYNC: &str =
    "Merge replay cannot recover the values behind a fixed-size array. Resync before retrying.";

fn merge_restore_position(ws: &Worksheet, (row, column): (i32, i32), anchor: (i32, i32)) -> bool {
    (row, column) == anchor
        || match ws.cell(row, column).as_deref() {
            None | Some(Cell::EmptyCell { .. }) => true,
            live => owned_child(live, anchor),
        }
}

pub(super) fn has_cse_recovery(diffs: &[Diff]) -> bool {
    let Some(data) = metadata(diffs) else {
        return false;
    };
    let groups = historical_groups(diffs);
    if groups.is_empty() {
        return false;
    }
    let strings = data.strings.iter().cloned().collect();
    !saved_literal_groups(&groups, &Writes::new(diffs), &strings).is_empty()
}
pub(super) use payload::{
    prepare_clipboard_snapshots, record_metadata, validate_portable_snapshot_area,
    validate_snapshot_area, validate_wire, CellTextBounds,
};

type Position = (u32, i32, i32);

struct CseGroup {
    area: Area,
    formula: i32,
    blocked: bool,
}

fn historical_groups(diffs: &[Diff]) -> Vec<CseGroup> {
    let mut groups = HashMap::new();
    for diff in diffs {
        diff.visit_old_cells(|sheet, row, column, cell| {
            if let Cell::ArrayFormula {
                kind: ArrayKind::Cse,
                r: (w, h),
                f,
                ..
            } = cell
            {
                groups.entry((sheet, row, column)).or_insert(CseGroup {
                    area: rect(sheet, row, column, *w, *h),
                    formula: *f,
                    blocked: false,
                });
            }
        });
    }
    let mut groups: Vec<_> = groups.into_values().collect();
    groups.sort_unstable_by_key(|g| (g.area.sheet, g.area.row, g.area.column));
    groups
}

fn saved_literal_groups(
    groups: &[CseGroup],
    writes: &Writes<'_>,
    strings: &HashMap<i32, String>,
) -> HashSet<usize> {
    let areas = Areas::new(
        groups
            .iter()
            .enumerate()
            .map(|(i, g)| (copy_area(&g.area), i)),
    );
    let mut damaged = HashSet::new();
    for diff in writes.diffs {
        diff.visit_old_cells(|sheet, row, column, cell| {
            if !saved_literal(cell, strings) {
                return;
            }
            let position = (sheet, row, column);
            areas.any(&point(position), &mut |&index| {
                let area = &groups[index].area;
                if (row, column) != (area.row, area.column)
                    && writes
                        .before(position)
                        .flatten()
                        .is_some_and(|old| std::ptr::eq(old, cell))
                {
                    damaged.insert(index);
                }
                false
            });
        });
    }
    damaged
}

#[derive(Default)]
pub(super) struct ArrayReplay {
    structural_merges: HashSet<u32>,
    recheck_undo_merges: HashSet<(u32, MergedCell)>,
    groups: Vec<CseGroup>,
    single_groups: HashMap<Position, usize>,
    multi_groups: Areas<usize>,
    blocked: Areas<()>,
    skipped_styles: HashSet<usize>,
    restore_merges: RefCell<HashMap<u32, MergeIndex>>,
    merge_cse_retirements: Vec<Area>,
    merge_cse_style_anchors: HashSet<Position>,
    pub(super) remember_array_displacement: bool,
    formulas: HashMap<(u32, i32), String>,
    strings: HashMap<i32, String>,
    localized: RefCell<HashMap<(u32, i32), i32>>,
    dynamic_to_retire: HashSet<Position>,
}

#[derive(Default)]
struct MergeChecks {
    written: Vec<Area>,
    rejected: Vec<Area>,
    recheck_undo: HashSet<(u32, MergedCell)>,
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
    inputs: RefCell<HashMap<usize, ReplayInput<'a>>>,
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
            inputs: RefCell::default(),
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
        let mut inputs = self.inputs.borrow_mut();
        let input = inputs
            .entry(index)
            .or_insert_with(|| model.classify_replay_input(input));
        model.cell_matches_classified_input(sheet, row, column, input)
    }
}

impl ArrayReplay {
    pub(super) fn prepare(
        model: &mut Model<'_>,
        diffs: &[Diff],
        undo: bool,
    ) -> Result<Self, String> {
        validate_snapshots(diffs)?;
        let mut groups = historical_groups(diffs);
        let data = metadata(diffs);
        if data.is_none() && !groups.is_empty() {
            return Err("CSE replay is missing formula metadata".into());
        }
        let mut replay = Self {
            structural_merges: diffs
                .iter()
                .filter_map(|d| match d {
                    Diff::InsertRows { sheet, .. }
                    | Diff::DeleteRows { sheet, .. }
                    | Diff::InsertColumns { sheet, .. }
                    | Diff::DeleteColumns { sheet, .. }
                    | Diff::MoveRows { sheet, .. }
                    | Diff::MoveColumns { sheet, .. } => Some(*sheet),
                    _ => None,
                })
                .collect(),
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
        let merge_changes = merge_changes(diffs);
        if groups.is_empty() && array_writes.is_empty() && merge_changes.is_empty() {
            return Ok(replay);
        }
        let merge_replay = merge_replay(diffs);
        let standalone = merge_replay == MergeReplay::Standalone;
        replay.remember_array_displacement = matches!(
            diffs,
            [Diff::SetArrayValue { .. }] | [Diff::SetArrayValue { .. }, Diff::CseReplay(_)]
        );
        let writes = Writes::new(diffs);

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

        let MergeChecks {
            written: merge_writes,
            mut rejected,
            recheck_undo,
        } = replay.check_merge_additions(
            model,
            &merge_changes,
            &groups,
            &writes,
            undo,
            standalone,
        )?;
        replay.recheck_undo_merges = recheck_undo;
        let mut retire_by_write = Vec::new();
        for (index, area) in &array_writes {
            // The cut preflight already validates both ends as one transaction.
            if writes.moved_formulas.contains_key(index) {
                continue;
            }
            if !undo
                && merges_at_write(model, area.sheet, *index, &merge_changes)?
                    .iter()
                    .any(|merge| array_write_conflicts_with_merge(area, &diffs[*index], merge))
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
        let blocked = expand_blocked(
            model,
            &mut groups,
            array_writes
                .iter()
                .map(|(_, area)| area)
                .chain(&merge_writes),
            rejected,
        )?;
        let write_conflict = match merge_replay {
            MergeReplay::Clipboard if has_cut(diffs) => Some(CSE_CUT_CONFLICT),
            MergeReplay::Clipboard => Some(CLIPBOARD_CONFLICT),
            MergeReplay::Autofill => Some(AUTOFILL_CONFLICT),
            _ => None,
        };
        if let Some(message) = write_conflict {
            if !blocked.is_empty() {
                return Err(message.into());
            }
        }
        if undo
            && groups.iter().any(|g| g.blocked)
            && saved_literal_groups(&groups, &writes, &replay.strings)
                .iter()
                .any(|&index| groups[index].blocked)
        {
            return Err(CSE_RECOVERY_CONFLICT.into());
        }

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
        if !replay.blocked.0.is_empty() {
            let merge_regions = Areas::new(merge_writes.into_iter().map(|area| (area, ())));
            for (index, diff) in diffs.iter().enumerate() {
                let (Diff::SetCellStyle {
                    sheet, row, column, ..
                }
                | Diff::ApplyNamedStyle {
                    sheet, row, column, ..
                }) = diff
                else {
                    continue;
                };
                let position = (*sheet, *row, *column);
                let paired_array =
                    index
                        .checked_sub(1)
                        .and_then(|i| diffs.get(i))
                        .is_some_and(|d| {
                            matches!(d, Diff::SetArrayValue { sheet, row, column, .. }
                        if (*sheet, *row, *column) == position)
                        });
                if replay.skips(*sheet, *row, *column)
                    && (paired_array || merge_regions.any(&point(position), &mut |_| true))
                {
                    replay.skipped_styles.insert(index);
                }
            }
        }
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
            replay.check_moves(model, &writes, data, undo)?;
        }
        if let Some(message) = write_conflict.filter(|_| !has_cut(diffs)) {
            if replay.writes_foreign_cse(model, &writes, undo)? {
                return Err(message.into());
            }
        }
        if standalone {
            for (&sheet, changes) in &merge_changes {
                for change in changes {
                    let (before, after) = change.in_direction(undo);
                    replay
                        .plan_merge_cse_retirements(model, sheet, before, after, undo, &writes)?;
                }
            }
        }
        Ok(replay)
    }

    pub(super) fn skips(&self, sheet: u32, row: i32, column: i32) -> bool {
        self.blocks_range(&point((sheet, row, column)))
    }

    pub(super) fn blocks_range(&self, area: &Area) -> bool {
        self.blocked.any(area, &mut |_| true)
    }

    pub(super) fn skips_style(&self, index: usize) -> bool {
        self.skipped_styles.contains(&index)
    }

    pub(super) fn preserves_merge_anchor_array_style(&self, position: Position) -> bool {
        self.merge_cse_style_anchors.contains(&position)
    }

    pub(super) fn apply_display_delta(
        &self,
        model: &mut Model<'_>,
        delta: &crate::display::DisplayDelta,
        undo: bool,
    ) {
        model.apply_display_delta(
            delta,
            undo,
            &mut self.restore_merges.borrow_mut(),
            |s, r, c| self.skips(s, r, c),
        );
    }

    pub(super) fn invalidate_restore_merges(&self, diff: &Diff) {
        if matches!(
            diff,
            Diff::SetMergedCells { .. }
                | Diff::InsertRows { .. }
                | Diff::InsertColumns { .. }
                | Diff::DeleteRows { .. }
                | Diff::DeleteColumns { .. }
                | Diff::MoveRows { .. }
                | Diff::MoveColumns { .. }
                | Diff::NewSheet { .. }
                | Diff::DuplicateSheet { .. }
                | Diff::DeleteSheet { .. }
                | Diff::MoveSheet { .. }
        ) {
            self.restore_merges.borrow_mut().clear();
        }
    }

    fn check_merge_additions(
        &self,
        model: &Model<'_>,
        changes: &HashMap<u32, Vec<MergeChange<'_>>>,
        groups: &[CseGroup],
        writes: &Writes<'_>,
        undo: bool,
        standalone_merge: bool,
    ) -> Result<MergeChecks, String> {
        let mut checks = MergeChecks::default();
        let moved_destinations: HashMap<_, _> = if undo && !changes.is_empty() {
            writes
                .moved_formulas
                .iter()
                .filter_map(|(&index, &text)| {
                    let area = footprint(writes.diffs.get(index)?)?;
                    Some((
                        (area.sheet, area.row, area.column),
                        (index, text, (area.width, area.height)),
                    ))
                })
                .collect()
        } else {
            HashMap::new()
        };
        for (&sheet, changes) in changes {
            let ws = model.workbook.worksheet(sheet)?;
            let mut deltas: Vec<_> = changes
                .iter()
                .map(|change| {
                    let (before, after) = change.in_direction(undo);
                    (change.index, MergeDelta::between(before, after))
                })
                .collect();
            if undo {
                deltas.reverse();
            }
            let foreign =
                if !standalone_merge && deltas.iter().any(|(_, delta)| !delta.added.is_empty()) {
                    let known: HashSet<_> = groups
                        .iter()
                        .filter(|g| g.area.sheet == sheet && g.matches_anchor(ws, &self.formulas))
                        .map(|g| (g.area.row, g.area.column))
                        .collect();
                    Areas::new(ws.sheet_data.array_anchors().filter_map(|anchor| {
                        let (row, column, (w, h)) = (anchor.row, anchor.column, anchor.extent);
                        (anchor.kind == ArrayKind::Cse && !known.contains(&(row, column)))
                            .then_some((rect(sheet, row, column, w, h), (row, column, w, h)))
                    }))
                } else {
                    Areas::default()
                };
            let mut merges = ws.merged_cells.clone();
            for (index, delta) in deltas {
                merges.retain(|m| !delta.removed.contains(m));
                for merge in delta.added {
                    let area = merge_area(sheet, &merge);
                    let conflicts = merges.iter().any(|m| {
                        *m != merge
                            && m.intersects(merge.row, merge.column, merge.width, merge.height)
                    }) || foreign.any(&area, &mut |&(row, column, w, h)| {
                        if (row, column, w, h) == (merge.row, merge.column, 1, 1) {
                            return false;
                        }
                        if moved_destinations.get(&(sheet, row, column)).is_some_and(
                            |&(write, text, extent)| {
                                // Undo walks backwards. Only the recorded
                                // destination write can remove this live array.
                                write > index
                                    && extent == (w, h)
                                    && cse_matches(ws, (row, column), (w, h), text)
                            },
                        ) {
                            checks.recheck_undo.insert((sheet, merge));
                            return false;
                        }
                        true
                    });
                    if conflicts {
                        checks.rejected.push(copy_area(&area));
                    } else if !merges.contains(&merge) {
                        merges.push(merge);
                    }
                    checks.written.push(area);
                }
                // Undoing a merge may block its original content and style writes.
                if undo {
                    checks
                        .written
                        .extend(delta.removed.iter().map(|m| merge_area(sheet, m)));
                }
            }
        }
        Ok(checks)
    }

    fn plan_merge_cse_retirements(
        &mut self,
        model: &Model<'_>,
        sheet: u32,
        before: &[MergedCell],
        after: &[MergedCell],
        undo: bool,
        writes: &Writes<'_>,
    ) -> Result<(), String> {
        let ws = model.workbook.worksheet(sheet)?;
        let mut anchors = ws.sheet_data.array_anchors().peekable();
        if anchors.peek().is_none() {
            return Ok(());
        }
        let Some(projected) = self.project_merges(model, sheet, before, after, undo)? else {
            return Ok(());
        };
        let intended = MergeDelta::between(before, after);
        let projected_set: HashSet<_> = projected.iter().copied().collect();
        let accepted = intended
            .added
            .into_iter()
            .filter(|merge| projected_set.contains(merge))
            .chain(
                intended
                    .removed
                    .into_iter()
                    .filter(|merge| !projected_set.contains(merge)),
            );
        for merge in accepted {
            let position = (sheet, merge.row, merge.column);
            if writes.index_at(position, false).is_none()
                && !self.blocks_range(&merge_area(sheet, &merge))
                && matches!(
                    ws.cell(merge.row, merge.column).as_deref(),
                    Some(Cell::ArrayFormula {
                        kind: ArrayKind::Cse,
                        r: (1, 1),
                        ..
                    })
                )
            {
                self.merge_cse_style_anchors.insert(position);
            }
        }
        let added = MergeDelta::between(&ws.merged_cells, &projected).added;
        if added.is_empty() {
            return Ok(());
        }
        let merges = MergeIndex::new(added);
        for anchor in anchors.filter(|anchor| anchor.kind == ArrayKind::Cse) {
            let (row, column, (width, height)) = (anchor.row, anchor.column, anchor.extent);
            let blocked = if (width, height) == (1, 1) {
                merges.covers_child(row, column)
            } else {
                merges.intersects(row, column, width, height)
            };
            if !blocked
                || (!undo
                    && self.groups.iter().any(|group| {
                        (group.area.sheet, group.area.row, group.area.column)
                            == (sheet, row, column)
                            && group.matches_anchor(ws, &self.formulas)
                    }))
            {
                continue;
            }
            let before = ws
                .sheet_data
                .cse_before_image(row, column)
                .filter(|before| before.extent == anchor.extent)
                .ok_or(MERGE_RESYNC)?;
            if before
                .cells
                .keys()
                .any(|&(r, c)| !merge_restore_position(ws, (r, c), (row, column)))
            {
                return Err(MERGE_RESTORE_CONFLICT.into());
            }
            self.merge_cse_retirements
                .push(rect(sheet, row, column, width, height));
        }
        Ok(())
    }

    pub(super) fn merge_cse_retirements(&self) -> &[Area] {
        &self.merge_cse_retirements
    }

    pub(super) fn retire_cse_for_merges(&self, model: &mut Model<'_>) -> Result<(), String> {
        for area in &self.merge_cse_retirements {
            let ws = model.workbook.worksheet(area.sheet)?;
            let anchor = (area.row, area.column);
            let before = ws
                .sheet_data
                .cse_before_image(anchor.0, anchor.1)
                .ok_or(MERGE_RESYNC)?;
            let mut positions: Vec<_> = before
                .cells
                .keys()
                .chain(
                    before
                        .styles
                        .keys()
                        .filter(|position| !before.cells.contains_key(position)),
                )
                .copied()
                .filter(|&position| merge_restore_position(ws, position, anchor))
                .collect();
            positions.sort_unstable();
            let positions: Vec<_> = positions
                .into_iter()
                .map(|(row, column)| ((row, column), ws.get_style(row, column)))
                .collect();
            let mut styles_and_cells = Vec::with_capacity(positions.len());
            for ((row, column), mut style) in positions {
                if let Some(change) = before.styles.get(&(row, column)) {
                    style = change.restore(style, &mut model.workbook.styles)?;
                }
                let mut cell = match before.cells.get(&(row, column)) {
                    Some(SavedCseCell::Formula {
                        text,
                        dynamic,
                        value,
                    }) => {
                        let f = model.intern_replay_formula(area.sheet, text)?;
                        if *dynamic {
                            Cell::ArrayFormula {
                                f,
                                s: style,
                                kind: ArrayKind::Dynamic,
                                r: (1, 1),
                                v: value.clone(),
                            }
                        } else {
                            Cell::CellFormula {
                                f,
                                s: style,
                                v: value.clone(),
                            }
                        }
                    }
                    Some(SavedCseCell::Value(cell)) => cell.clone(),
                    None => Cell::default(),
                };
                cell.set_style(style);
                styles_and_cells.push((row, column, cell));
            }
            let ws = model.workbook.worksheet_mut(area.sheet)?;
            ws.clear_spill_children(anchor, before.extent);
            ws.cell_clear_contents(area.row, area.column)?;
            for (row, column, cell) in styles_and_cells {
                ws.update_cell(row, column, cell)?;
            }
            model.remove_dynamic_link(&(area.sheet, anchor.0, anchor.1));
        }
        Ok(())
    }

    pub(super) fn replay_merges(
        &self,
        model: &mut Model<'_>,
        sheet: u32,
        before: &[MergedCell],
        after: &[MergedCell],
        undo: bool,
    ) -> Result<bool, String> {
        match self.project_merges(model, sheet, before, after, undo)? {
            Some(merges) => model.replace_merged_cells(sheet, merges),
            None => Ok(false),
        }
    }

    pub(super) fn project_merges(
        &self,
        model: &Model<'_>,
        sheet: u32,
        before: &[MergedCell],
        after: &[MergedCell],
        undo: bool,
    ) -> Result<Option<Vec<MergedCell>>, String> {
        if before == after {
            return Ok((undo && self.structural_merges.contains(&sheet)).then(|| after.to_vec()));
        }
        let ws = model.workbook.worksheet(sheet)?;
        if undo {
            let recheck = after.iter().filter(|&merge| {
                self.recheck_undo_merges.contains(&(sheet, *merge)) && !before.contains(merge)
            });
            for merge in recheck {
                // The inverse writes have now run, including any snapshots
                // between the cut write and restoration of this merge.
                if ws.sheet_data.array_anchors().any(|anchor| {
                    let (w, h) = anchor.extent;
                    anchor.kind == ArrayKind::Cse
                        && (anchor.row, anchor.column, w, h) != (merge.row, merge.column, 1, 1)
                        && merge.intersects(anchor.row, anchor.column, w, h)
                }) {
                    return Err(CSE_CUT_CONFLICT.into());
                }
            }
        }
        let mut merges = ws.merged_cells.clone();
        apply_merge_delta(&mut merges, before, after, |m| {
            self.blocks_range(&merge_area(sheet, m))
        });
        Ok(Some(merges))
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
        if undo {
            if let Some(input) = &isolated_input {
                if !matches!(input, ReplayInput::Formula(_)) {
                    let ws = model.workbook.worksheet(area.sheet)?;
                    let last_row = area.row + area.height - 1;
                    let last_column = area.column + area.width - 1;
                    if let ReplayInput::Number(expected) = input {
                        let dense = (area.row..=last_row).try_fold(true, |matches, row| {
                            let numbers = ws.sheet_data.numbers_in_row_between(
                                row,
                                area.column,
                                last_column,
                            )?;
                            Some(matches && numbers.iter().all(|value| value == expected))
                        });
                        if let Some(matches) = dense {
                            return Ok(matches.then_some(retire));
                        }
                    }
                    let mut matched = 0i64;
                    for (_, _, cell) in
                        ws.sheet_data
                            .cells_in_rect(area.row, last_row, area.column, last_column)
                    {
                        if !model.cell_matches_replay_value(Some(&cell), input) {
                            return Ok(None);
                        }
                        matched += 1;
                    }
                    return Ok((matched == i64::from(area.width) * i64::from(area.height))
                        .then_some(retire));
                }
            }
        }
        if !undo {
            if let Some(Diff::SetArrayValue { old_values, .. }) = single_diff {
                let ws = model.workbook.worksheet(area.sheet)?;
                let last_column = area.column + area.width - 1;
                let dense =
                    old_values
                        .iter()
                        .enumerate()
                        .try_fold(true, |matches, (offset, old)| {
                            let numbers = ws.sheet_data.numbers_in_row_between(
                                area.row + offset as i32,
                                area.column,
                                last_column,
                            )?;
                            old.iter()
                                .zip(numbers)
                                .try_fold(matches, |matches, (cell, current)| {
                                    let Some(Cell::NumberCell { v, .. }) = cell else {
                                        return None;
                                    };
                                    Some(matches && v == current)
                                })
                        });
                if let Some(matches) = dense {
                    return Ok(matches.then_some(retire));
                }
            }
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
        let ws = model.workbook.worksheet_mut(sheet)?;
        let merged = matches!(cell, Cell::SpillCell { .. })
            && self
                .restore_merges
                .borrow_mut()
                .entry(sheet)
                .or_insert_with(|| MergeIndex::new(ws.merged_cells.iter().copied()))
                .intersects(row, column, 1, 1);
        ws.restore_replay_cell(row, column, cell, merged)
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
                model.repair_replayed_cse(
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
        model: &mut Model<'_>,
        writes: &Writes<'_>,
        data: &CseReplayMetadata,
        undo: bool,
    ) -> Result<(), String> {
        if data.moves.is_empty() {
            return Ok(());
        }
        let blocked = || CSE_CUT_CONFLICT.to_owned();
        if !self.blocked.0.is_empty() {
            return Err(blocked());
        }
        if self.writes_foreign_cse(model, writes, undo)? {
            return Err(blocked());
        }
        let diffs = writes.diffs;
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
        model: &mut Model<'_>,
        writes: &Writes<'_>,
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
            let mut matches = HashMap::new();
            for (index, diff) in writes.diffs.iter().enumerate() {
                let Diff::SetArrayValue { new_value, .. } = diff else {
                    continue;
                };
                let Some(area) = footprint(diff).filter(|_| new_value.starts_with('=')) else {
                    continue;
                };
                let anchor = (area.sheet, area.row, area.column);
                if writes.index_at(anchor, true) != Some(index)
                    || !writes.matches_diff_after(model, index, anchor, &mut matches)?
                {
                    continue;
                }
                let ws = model.workbook.worksheet(area.sheet)?;
                let complete = (area.row..area.row + area.height).all(|row| {
                    (area.column..area.column + area.width).all(|column| {
                        let position = (area.sheet, row, column);
                        writes.index_at(position, true) == Some(index)
                            && (position == anchor
                                || owned_child(
                                    ws.cell(row, column).as_deref(),
                                    (area.row, area.column),
                                ))
                    })
                });
                if complete {
                    known.insert(anchor);
                }
            }
        }
        let writes: Vec<_> = writes
            .diffs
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
            for anchor in ws
                .sheet_data
                .array_anchors()
                .filter(|anchor| anchor.kind == ArrayKind::Cse)
            {
                let (row, column, (w, h)) = (anchor.row, anchor.column, anchor.extent);
                if known.contains(&(sheet, row, column)) {
                    continue;
                }
                let area = rect(sheet, row, column, w, h);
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
            (Some(Cell::NumberCell { v, .. }), Some(Cell::NumberCell { v: old, .. })) => v == old,
            (Some(Cell::BooleanCell { v, .. }), Some(Cell::BooleanCell { v: old, .. })) => v == old,
            (Some(Cell::ErrorCell { ei, .. }), Some(Cell::ErrorCell { ei: old, .. })) => ei == old,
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
fn expand_blocked<'a>(
    model: &Model<'_>,
    groups: &mut [CseGroup],
    area_writes: impl Iterator<Item = &'a Area>,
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
        area_writes
            .enumerate()
            .map(|(i, area)| (copy_area(area), (i, area))),
    );
    let mut seen_writes = HashSet::new();
    let mut seen_areas = HashSet::new();
    let mut seen_live = HashSet::new();
    let mut live_arrays = HashMap::new();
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
        let live = live_arrays.entry(area.sheet).or_insert_with(|| {
            RectangleIndex::build(
                ws.sheet_data
                    .array_anchors()
                    .map(|anchor| {
                        let (w, h) = anchor.extent;
                        rect(area.sheet, anchor.row, anchor.column, w, h)
                    })
                    .filter(valid_extent)
                    .map(|extent| (Rectangle::of(&extent), extent))
                    .collect(),
            )
        });
        if let Some(live) = live {
            live.any_intersection(Rectangle::of(&area), &mut |extent| {
                if seen_live.insert((extent.sheet, extent.row, extent.column)) {
                    areas.push(copy_area(extent));
                }
                false
            });
        }
    }
    Ok(areas)
}

fn copy_area(area: &Area) -> Area {
    rect(area.sheet, area.row, area.column, area.width, area.height)
}

fn merge_area(sheet: u32, merge: &MergedCell) -> Area {
    rect(sheet, merge.row, merge.column, merge.width, merge.height)
}

fn array_write_conflicts_with_merge(area: &Area, diff: &Diff, merge: &MergedCell) -> bool {
    let at_anchor =
        (area.row, area.column, area.width, area.height) == (merge.row, merge.column, 1, 1);
    let compatible = at_anchor
        && matches!(diff, Diff::SetArrayValue { new_value, .. } if new_value.starts_with('='));
    !compatible && merge.intersects(area.row, area.column, area.width, area.height)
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

fn saved_literal(cell: &Cell, strings: &HashMap<i32, String>) -> bool {
    matches!(
        cell,
        Cell::BooleanCell { .. }
            | Cell::NumberCell { .. }
            | Cell::ErrorCell { .. }
            | Cell::SharedString { .. }
    ) && !vacant_snapshot(Some(cell), strings)
}

fn matches_literal(
    current: Option<&Cell>,
    old: &Cell,
    strings: &HashMap<i32, String>,
    local_strings: &[String],
) -> bool {
    match (current, old) {
        (Some(Cell::SharedString { si, .. }), Cell::SharedString { si: old, .. }) => strings
            .get(old)
            .is_some_and(|text| local_strings.get(*si as usize) == Some(text)),
        (Some(Cell::NumberCell { v, .. }), Cell::NumberCell { v: old, .. }) => v == old,
        (Some(Cell::BooleanCell { v, .. }), Cell::BooleanCell { v: old, .. }) => v == old,
        (Some(Cell::ErrorCell { ei, .. }), Cell::ErrorCell { ei: old, .. }) => ei == old,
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

impl<'a> MergeChange<'a> {
    fn in_direction(&self, undo: bool) -> (&'a [MergedCell], &'a [MergedCell]) {
        if undo {
            (self.after, self.before)
        } else {
            (self.before, self.after)
        }
    }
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

#[derive(Default)]
struct MergeDelta {
    removed: HashSet<MergedCell>,
    added: Vec<MergedCell>,
}

impl MergeDelta {
    fn between(before: &[MergedCell], after: &[MergedCell]) -> Self {
        if before == after {
            return Self::default();
        }
        let old: HashSet<_> = before.iter().copied().collect();
        let new: HashSet<_> = after.iter().copied().collect();
        Self {
            removed: old.difference(&new).copied().collect(),
            added: after.iter().filter(|m| !old.contains(m)).copied().collect(),
        }
    }
}

fn apply_merge_delta(
    merges: &mut Vec<MergedCell>,
    before: &[MergedCell],
    after: &[MergedCell],
    blocked: impl Fn(&MergedCell) -> bool,
) {
    let delta = MergeDelta::between(before, after);
    merges.retain(|m| !delta.removed.contains(m) || blocked(m));
    for merge in delta.added {
        if !blocked(&merge)
            && !merges
                .iter()
                .any(|m| m.intersects(merge.row, merge.column, merge.width, merge.height))
        {
            merges.push(merge);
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

struct ReplayPreflight<'a, 'diff> {
    formulas: &'a HashMap<(u32, i32), String>,
    strings: &'a HashMap<i32, String>,
    writes: &'a Writes<'diff>,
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
        plan: &ReplayPreflight<'_, '_>,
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
                let old_at = || plan.writes.before((sheet, r, c)).flatten();
                if undo && (r, c) != (row, column) {
                    let old = old_at();
                    if !vacant_snapshot(old, plan.strings)
                        && !owned_child(old, (row, column))
                        && !old.is_some_and(|cell| saved_literal(cell, plan.strings))
                    {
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
                        )
                        || (!undo
                            && old_at()
                                .filter(|cell| saved_literal(cell, plan.strings))
                                .is_some_and(|old| {
                                    matches_literal(
                                        cell,
                                        old,
                                        plan.strings,
                                        &model.workbook.shared_strings,
                                    )
                                })))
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
