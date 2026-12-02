use std::collections::{hash_map::Entry, HashMap, HashSet};

use super::{footprint, valid_extent};
use crate::user_model::{
    history::{CseMove, CseReplayMetadata, Diff},
    rect_index::Rectangle,
};
use crate::{
    expressions::types::Area,
    types::{ArrayKind, Cell},
    Model,
};

fn needs_metadata(diffs: &[Diff]) -> bool {
    diffs.iter().any(|diff| {
        let creates_cse =
            matches!(diff, Diff::SetArrayValue { new_value, .. } if new_value.starts_with('='));
        let mut needs_metadata = false;
        diff.visit_old_cells(|_, _, _, cell| {
            needs_metadata |= matches!(
                cell,
                Cell::ArrayFormula {
                    kind: ArrayKind::Cse,
                    ..
                }
            ) || (creates_cse
                && (cell.has_formula() || matches!(cell, Cell::SharedString { .. })));
        });
        needs_metadata
    })
}

pub(in crate::user_model) fn record_metadata(
    model: &Model<'_>,
    diffs: &mut Vec<Diff>,
    moves: Vec<CseMove>,
) {
    if metadata(diffs).is_some() || (moves.is_empty() && !needs_metadata(diffs)) {
        return;
    }
    let mut formulas = HashMap::new();
    let mut strings = HashMap::new();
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
                    }
                }
            }
            if let Cell::SharedString { si, .. } = cell {
                if let Entry::Vacant(entry) = strings.entry(*si) {
                    if let Some(value) = model.workbook.shared_strings.get(*si as usize) {
                        entry.insert(value.clone());
                    }
                }
            }
        });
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
}

pub(super) fn metadata(diffs: &[Diff]) -> Option<&CseReplayMetadata> {
    match diffs.last() {
        Some(Diff::CseReplay(data)) => Some(data),
        _ => None,
    }
}

pub(in crate::user_model) fn validate_wire(diffs: &[Diff]) -> Result<(), String> {
    if diffs
        .iter()
        .take(diffs.len().saturating_sub(1))
        .any(|d| matches!(d, Diff::CseReplay(_)))
    {
        return Err("Invalid CSE replay metadata position".into());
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
