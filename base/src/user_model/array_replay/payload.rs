use std::{
    borrow::Cow,
    collections::{hash_map::Entry, HashMap, HashSet},
};

use super::{footprint, valid_extent};
use crate::user_model::{
    history::{CseMove, CseReplayMetadata, Diff},
    rect_index::Rectangle,
};
use crate::{
    expressions::types::Area,
    types::{ArrayKind, Cell, Worksheet},
    Model,
};

fn needs_metadata(diffs: &[Diff]) -> bool {
    let has_array_write = diffs
        .iter()
        .any(|diff| matches!(diff, Diff::SetArrayValue { .. }));
    diffs.iter().any(|diff| {
        let mut needs_metadata = false;
        diff.visit_old_cells(|_, _, _, cell| {
            needs_metadata |= matches!(
                cell,
                Cell::ArrayFormula {
                    kind: ArrayKind::Cse,
                    ..
                }
            ) || (has_array_write
                && (cell.has_formula() || matches!(cell, Cell::SharedString { .. })));
        });
        needs_metadata
    })
}

pub(in crate::user_model) fn record_metadata(
    model: &Model<'_>,
    diffs: &mut Vec<Diff>,
    moves: Vec<CseMove>,
) -> Result<(), String> {
    if metadata(diffs).is_some() {
        return Ok(());
    }
    if moves.is_empty() && !needs_metadata(diffs) {
        // An ordinary overwrite can repair a cell that has nothing to
        // recover. Keep its style in history without reintroducing a bad index.
        let mut has_formula = false;
        for diff in diffs.iter_mut() {
            diff.map_old_cells(|sheet, _, _, cell| {
                if let Ok(ws) = model.workbook.worksheet(sheet) {
                    CellTextBounds::new(ws, &model.workbook.shared_strings).normalize(cell);
                }
                has_formula |= cell.has_formula();
            });
        }
        if !has_formula {
            return Ok(());
        }
    }
    let mut formulas = HashMap::new();
    let mut strings = HashMap::new();
    let mut missing = false;
    for diff in diffs.iter() {
        diff.visit_old_cells(|sheet, _, _, cell| {
            if let Some(f) = cell.get_formula() {
                if let Entry::Vacant(entry) = formulas.entry((sheet, f)) {
                    if let Some(text) = model
                        .workbook
                        .worksheet(sheet)
                        .ok()
                        .and_then(|ws| ws.shared_formulas.get(f as usize))
                    {
                        entry.insert(text.clone());
                    } else {
                        missing = true;
                    }
                }
            }
            if let Cell::SharedString { si, .. } = cell {
                if let Entry::Vacant(entry) = strings.entry(*si) {
                    if let Some(value) = model.workbook.shared_strings.get(*si as usize) {
                        entry.insert(value.clone());
                    } else {
                        missing = true;
                    }
                }
            }
        });
    }
    if missing {
        return Err("Cannot record array replay metadata for a missing formula or string".into());
    }
    let mut strings: Vec<_> = strings.into_iter().collect();
    strings.sort_unstable_by_key(|&(index, _)| index);
    let mut formulas: Vec<_> = formulas
        .into_iter()
        .map(|((s, f), text)| (s, f, text))
        .collect();
    formulas.sort_unstable_by_key(|&(s, f, _)| (s, f));
    diffs.push(Diff::CseReplay(Box::new(CseReplayMetadata {
        formulas,
        strings,
        moves,
    })));
    Ok(())
}

pub(in crate::user_model) fn prepare_clipboard_snapshots(
    original: &Model<'_>,
    diffs: &mut [Diff],
    has_moves: bool,
) -> Result<(), String> {
    let portable = has_moves || needs_metadata(diffs);
    let mut invalid = false;
    for diff in diffs {
        diff.map_old_cells(|sheet, row, column, cell| {
            let Ok(ws) = original.workbook.worksheet(sheet) else {
                return;
            };
            let bounds = CellTextBounds::new(ws, &original.workbook.shared_strings);
            // The stage may intern text before it captures a later source
            // clear. Check the original cell at that position too: a newly
            // written intermediate value can legitimately use a new index.
            if !bounds.missing(cell)
                || !ws.cell(row, column).is_some_and(|before| {
                    matches!((&*before, &*cell),
                        (Cell::SharedString { si: old, .. }, Cell::SharedString { si, .. }) if old == si)
                        || cell.get_formula().is_some_and(|f| before.get_formula() == Some(f))
                })
            {
                return;
            }
            if portable {
                invalid = true;
            } else {
                bounds.normalize(cell);
            }
        });
    }
    if invalid {
        return Err("Cannot record array replay metadata for a missing formula or string".into());
    }
    Ok(())
}

pub(in crate::user_model) fn validate_snapshot_area(
    model: &Model<'_>,
    area: &Area,
) -> Result<(), String> {
    validate_capture_area(model, area, false)
}

pub(in crate::user_model) fn validate_portable_snapshot_area(
    model: &Model<'_>,
    area: &Area,
) -> Result<(), String> {
    validate_capture_area(model, area, true)
}

fn validate_capture_area(model: &Model<'_>, area: &Area, portable: bool) -> Result<(), String> {
    if !valid_extent(area) {
        return Err("Invalid cell snapshot range".into());
    }
    let ws = model.workbook.worksheet(area.sheet)?;
    let cells = || {
        ws.sheet_data.cells_in_rect(
            area.row,
            area.row + area.height - 1,
            area.column,
            area.column + area.width - 1,
        )
    };
    let bounds = CellTextBounds::new(ws, &model.workbook.shared_strings);
    if (portable
        || cells().any(|(_, _, cell)| {
            matches!(
                &*cell,
                Cell::ArrayFormula {
                    kind: ArrayKind::Cse,
                    ..
                }
            )
        }))
        && cells().any(|(_, _, cell)| bounds.missing(&cell))
    {
        return Err("Cannot record array replay metadata for a missing formula or string".into());
    }
    Ok(())
}

#[derive(Clone, Copy)]
pub(in crate::user_model) struct CellTextBounds {
    formulas: usize,
    strings: usize,
}

impl CellTextBounds {
    pub(in crate::user_model) fn new(ws: &Worksheet, strings: &[String]) -> Self {
        Self {
            formulas: ws.shared_formulas.len(),
            strings: strings.len(),
        }
    }

    pub(in crate::user_model) fn missing(self, cell: &Cell) -> bool {
        cell.get_formula()
            .is_some_and(|f| f as usize >= self.formulas)
            || matches!(cell, Cell::SharedString { si, .. } if *si as usize >= self.strings)
    }

    pub(in crate::user_model) fn normalize(self, cell: &mut Cell) {
        if self.missing(cell) {
            *cell = Cell::EmptyCell {
                s: cell.get_style(),
            };
        }
    }

    pub(in crate::user_model) fn snapshot(self, cell: Option<Cow<'_, Cell>>) -> Option<Cell> {
        cell.map(|cell| {
            let mut cell = cell.into_owned();
            self.normalize(&mut cell);
            cell
        })
    }
}

pub(super) fn metadata(diffs: &[Diff]) -> Option<&CseReplayMetadata> {
    match diffs.last() {
        Some(Diff::CseReplay(data)) => Some(data),
        _ => None,
    }
}

pub(super) fn validate_snapshots(diffs: &[Diff]) -> Result<(), String> {
    for diff in diffs {
        let Some(area) = footprint(diff) else {
            continue;
        };
        let (old_values, out_of_bounds, invalid_size) = match diff {
            Diff::SetArrayValue { old_values, .. } => (
                old_values,
                "Array replay range is out of bounds",
                "Invalid array replay snapshot size",
            ),
            Diff::RangeClearContents { old_value, .. } | Diff::RangeClearAll { old_value, .. } => (
                old_value,
                "Range clear replay range is out of bounds",
                "Invalid range clear replay snapshot size",
            ),
            _ => continue,
        };
        if !valid_extent(&area) {
            return Err(out_of_bounds.into());
        }
        if !snapshot_size_matches(old_values, &area) {
            return Err(invalid_size.into());
        }
        if let Diff::RangeClearAll { old_style, .. } = diff {
            if !snapshot_size_matches(old_style, &area) {
                return Err("Invalid range clear replay style snapshot size".into());
            }
        }
    }
    Ok(())
}

fn snapshot_size_matches<T>(snapshot: &[Vec<T>], area: &Area) -> bool {
    snapshot.len() == area.height as usize
        && snapshot.iter().all(|row| row.len() == area.width as usize)
}

pub(in crate::user_model) fn validate_wire(diffs: &[Diff]) -> Result<(), String> {
    validate_snapshots(diffs)?;
    if diffs
        .iter()
        .take(diffs.len().saturating_sub(1))
        .any(|d| matches!(d, Diff::CseReplay(_)))
    {
        return Err("Invalid CSE replay metadata position".into());
    }
    let mut origins = diffs
        .iter()
        .filter(|d| matches!(d, Diff::MergeEditOrigin(_)));
    if origins.next().is_some()
        && (origins.next().is_some()
            || !diffs.iter().any(|d| matches!(d, Diff::SetMergedCells { old_value, new_value, .. } if old_value != new_value)))
    {
        return Err("Invalid merge edit origin".into());
    }
    let Some(data) = metadata(diffs) else {
        if needs_metadata(diffs) {
            return Err("CSE replay requires formula metadata. Upgrade the sending peer and resync before retrying.".into());
        }
        return Ok(());
    };
    let known: HashSet<_> = data
        .formulas
        .iter()
        .map(|&(sheet, f, _)| (sheet, f))
        .collect();
    let known_strings: HashSet<_> = data.strings.iter().map(|&(i, _)| i).collect();
    let mut missing =
        known.len() != data.formulas.len() || known_strings.len() != data.strings.len();
    for diff in diffs {
        diff.visit_old_cells(|sheet, _, _, cell| {
            missing |= cell
                .get_formula()
                .is_some_and(|f| !known.contains(&(sheet, f)));
            missing |= matches!(cell, Cell::SharedString { si, .. } if !known_strings.contains(si));
        });
    }
    if missing {
        return Err("Invalid CSE replay cell metadata".into());
    }
    for movement in &data.moves {
        move_diffs(diffs, movement)?;
    }
    Ok(())
}

pub(super) fn move_diffs<'a>(
    diffs: &'a [Diff],
    movement: &CseMove,
) -> Result<(&'a Diff, &'a Diff, Area), String> {
    let invalid = || "Invalid CSE cut replay metadata".to_owned();
    let source = diffs.get(movement.source_clear).ok_or_else(invalid)?;
    let target = diffs.get(movement.target_clear).ok_or_else(invalid)?;
    let write = diffs.get(movement.destination_write).ok_or_else(invalid)?;
    let Diff::RangeClearContents {
        old_value,
        width,
        height,
        ..
    } = source
    else {
        return Err(invalid());
    };
    if !matches!(old_value.first().and_then(|r| r.first()).and_then(Option::as_ref),
        Some(Cell::ArrayFormula { kind: ArrayKind::Cse, r, .. }) if *r == (*width, *height))
    {
        return Err(invalid());
    }
    let Diff::RangeClearContents { .. } = target else {
        return Err(invalid());
    };
    let Diff::SetArrayValue { new_value, .. } = write else {
        return Err(invalid());
    };
    let dest = footprint(write).ok_or_else(invalid)?;
    let target_area = footprint(target).ok_or_else(invalid)?;
    if !new_value.starts_with('=')
        || movement.source_clear >= movement.target_clear
        || movement.target_clear >= movement.destination_write
        || dest.width != *width
        || dest.height != *height
        || target_area.sheet != dest.sheet
        || !Rectangle::of(&target_area).covers(Rectangle::of(&dest))
        || !valid_extent(&dest)
        || !valid_extent(&target_area)
        || !footprint(source).is_some_and(|area| valid_extent(&area))
    {
        return Err(invalid());
    }
    Ok((source, target, dest))
}
