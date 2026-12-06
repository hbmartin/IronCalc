#![allow(clippy::unwrap_used, clippy::panic)]
use super::history::{Diff, DiffType, QueueDiffs};
use crate::{
    cf_types::CfRuleInput,
    expressions::types::Area,
    mock_time::{clock_reads, with_advancing_time},
    test::util::new_empty_model,
    types::{CalculationFailure, Cell, Dxf, DxfFont, Link, Workbook},
    Model, UserModel,
};
use std::collections::HashMap;

fn area(row: i32, column: i32, width: i32, height: i32) -> Area {
    Area {
        sheet: 0,
        row,
        column,
        width,
        height,
    }
}
fn cell_diff(sheet: u32, value: &str) -> Diff {
    Diff::SetCellValue {
        sheet,
        row: 1,
        column: 1,
        new_value: value.into(),
        old_value: Box::new(None),
    }
}
fn rule(formula: &str) -> CfRuleInput {
    CfRuleInput::Formula {
        formula: formula.into(),
        format: Dxf {
            font: Some(DxfFont {
                b: Some(true),
                ..Default::default()
            }),
            ..Default::default()
        },
        stop_if_true: false,
    }
}
fn value(m: &UserModel, row: i32, column: i32) -> String {
    m.get_formatted_cell_value(0, row, column).unwrap()
}
type DisplayImage = (Vec<Option<Cell>>, HashMap<(u32, i32, i32), Link>);
fn image(m: &UserModel) -> DisplayImage {
    let saved: Workbook = bitcode::decode(&m.to_bytes()).unwrap();
    let ws = &saved.worksheets[0];
    let cells = (1..=8)
        .flat_map(|r| {
            (1..=8).map(move |c| {
                ws.cell(r, c)
                    .filter(|c| !matches!(&**c, Cell::EmptyCell { .. }))
                    .map(std::borrow::Cow::into_owned)
            })
        })
        .collect();
    (cells, m.model.links.clone())
}
fn assert_spill_owners(m: &UserModel) {
    let saved: Workbook = bitcode::decode(&m.to_bytes()).unwrap();
    for ws in &saved.worksheets {
        for (row, column, cell) in ws.sheet_data.cells() {
            if let Cell::SpillCell { a, .. } = &*cell {
                match ws.cell(a.0, a.1).as_deref() {
                    Some(Cell::ArrayFormula { r: (w, h), .. }) => {
                        assert!(row >= a.0 && row < a.0 + h && column >= a.1 && column < a.1 + w);
                    }
                    _ => panic!("orphaned spill at {row},{column}"),
                }
            }
        }
    }
}
fn link_model() -> UserModel<'static> {
    let mut raw = new_empty_model();
    raw._set("A1", "=HYPERLINK(\"https://example.com\",5)");
    raw._set("B1", "=A1*2");
    raw.evaluate();
    let mut m = UserModel::from_model(raw);
    m.add_conditional_formatting(0, "A1", rule("A1>3")).unwrap();
    m.add_conditional_formatting(0, "B1", rule("B1>8")).unwrap();
    m.flush_send_queue();
    m
}
fn assert_failed_cleanup(m: &UserModel, calculations: usize, reads: usize) {
    assert!(!m.model.workbook.worksheets[0]
        .cell(1, 1)
        .is_some_and(|c| c.has_formula()));
    assert!(m.model.links.is_empty());
    assert_eq!(value(m, 1, 2), "10");
    assert!(
        !m.model
            .get_extended_style_for_cell(0, 1, 1)
            .unwrap()
            .style
            .font
            .b
    );
    assert!(
        m.model
            .get_extended_style_for_cell(0, 1, 2)
            .unwrap()
            .style
            .font
            .b
    );
    assert_eq!(
        m.model.evaluation_report().failure,
        Some(CalculationFailure::NotEvaluated)
    );
    assert!(m.model.fork_evaluation_session().is_err());
    assert_eq!(m.model.evaluation.full_evaluations, calculations);
    assert_eq!(clock_reads(), reads);
}

#[test]
fn failed_undo_redo_and_external_replay_reconcile_unrecorded_mutations() {
    with_advancing_time(1_700_000_000_000, 1000, || {
        for paused in [false, true] {
            for mode in 0..3 {
                let mut m = link_model();
                if paused {
                    m.pause_evaluation();
                }
                let calculations = m.model.evaluation.full_evaluations;
                let reads = clock_reads();
                let diffs = vec![cell_diff(0, ""), cell_diff(999, "1")];
                let result = match mode {
                    0 => {
                        m.push_diff_list(vec![
                            cell_diff(999, "1"),
                            cell_diff(0, "=HYPERLINK(\"https://example.com\",5)"),
                        ]);
                        m.flush_send_queue();
                        m.undo()
                    }
                    1 => {
                        m.push_diff_list(diffs);
                        let entry = m.history.undo_stack.pop().unwrap();
                        m.history.redo_stack.push(entry);
                        m.flush_send_queue();
                        m.redo()
                    }
                    _ => m.apply_external_diffs(&bitcode::encode(&vec![QueueDiffs {
                        r#type: DiffType::Redo,
                        list: diffs,
                    }])),
                };
                assert!(result.is_err());
                assert_failed_cleanup(&m, calculations, reads);
                // Existing partial-failure semantics publish no outgoing batch.
                assert!(bitcode::decode::<Vec<QueueDiffs>>(&m.flush_send_queue())
                    .unwrap()
                    .is_empty());
            }
        }
    });
}

#[test]
fn raw_failed_batch_recovers_without_history_or_formula_calculation() {
    with_advancing_time(1_700_000_000_000, 1000, || {
        let mut m = link_model();
        let calculations = m.model.evaluation.full_evaluations;
        let reads = clock_reads();
        let result: Result<(), String> = m.model.with_display_batch(|raw| {
            raw.workbook.worksheets[0].cell_clear_contents(1, 1)?;
            Err("after write".into())
        });
        assert!(result.is_err());
        assert_failed_cleanup(&m, calculations, reads);
        m.set_user_input(0, 1, 1, "7").unwrap();
        assert_eq!(value(&m, 1, 2), "14");
        assert!(m.model.evaluation_report().converged);
    });
}

#[test]
fn rejected_mutation_free_replay_and_raw_batches_do_no_cleanup() {
    with_advancing_time(1_700_000_000_000, 1000, || {
        let mut m = link_model();
        m.model.evaluate_incremental(&[]);
        let bytes = m.to_bytes();
        let report = m.model.evaluation_report().clone();
        let index = m.model.dependency_index.as_ref().unwrap() as *const _;
        let links = m.model.links.clone();
        let visits = m.model.evaluation.display.link_cleanup_visits;
        let lookups = m.model.evaluation.display.sheet_lookup_builds.get();
        let reads = clock_reads();
        for mode in 0..3 {
            let result: Result<(), String> = match mode {
                0 => {
                    m.push_diff_list(vec![cell_diff(999, "1")]);
                    m.undo()
                }
                1 => m.apply_external_diffs(&bitcode::encode(&vec![QueueDiffs {
                    r#type: DiffType::Redo,
                    list: vec![cell_diff(999, "1")],
                }])),
                _ => m
                    .model
                    .with_display_batch(|raw| raw.workbook.worksheet_mut(999).map(|_| ())),
            };
            assert!(result.is_err());
            assert_eq!(m.to_bytes(), bytes);
            assert_eq!(m.model.evaluation_report(), &report);
            assert_eq!(
                m.model.dependency_index.as_ref().unwrap() as *const _,
                index
            );
            assert_eq!(m.model.links, links);
            assert_eq!(m.model.evaluation.display.link_cleanup_visits, visits);
            assert_eq!(
                m.model.evaluation.display.sheet_lookup_builds.get(),
                lookups
            );
            assert_eq!(clock_reads(), reads);
        }
    });
}

#[test]
fn identity_reference_rewrites_omit_equal_supplements_and_keep_peer_results() {
    let mut raw = new_empty_model();
    raw._set("B100", "1");
    for row in 1..=50 {
        raw.set_user_input(0, row, 1, "=B100".into()).unwrap();
    }
    raw.evaluate();
    let mut m = UserModel::from_model(raw);
    m.insert_rows(0, 100, 1).unwrap();
    assert_eq!(m.history.undo_stack.last().unwrap().display.cell_count(), 0);
    assert_eq!(
        m.model.get_cell_formula(0, 1, 1).unwrap().as_deref(),
        Some("=B101")
    );
    let mut peer = UserModel::from_model(Model::from_bytes(&m.to_bytes(), "en").unwrap());
    peer.set_user_input(0, 101, 2, "20").unwrap();
    m.apply_external_diffs(&peer.flush_send_queue()).unwrap();
    m.pause_evaluation();
    for _ in 0..3 {
        m.undo().unwrap();
        for row in 1..=50 {
            assert_eq!(value(&m, row, 1), "20");
        }
        assert_eq!(value(&m, 100, 2), "20");
        m.redo().unwrap();
        for row in 1..=50 {
            assert_eq!(value(&m, row, 1), "20");
        }
        assert_eq!(value(&m, 101, 2), "20");
    }
}

#[test]
fn partial_spill_clear_and_cut_retain_equal_groups_for_paused_replay() {
    for paused in [false, true] {
        for cut in [false, true] {
            let mut raw = new_empty_model();
            raw._set("D1", "=SEQUENCE(2,2)");
            raw.evaluate();
            let mut m = UserModel::from_model(raw);
            let before = image(&m);
            if paused {
                m.pause_evaluation();
            }
            if cut {
                m.set_selected_cell(1, 5).unwrap();
                let cp = m.copy_to_clipboard().unwrap();
                m.set_selected_cell(4, 7).unwrap();
                m.paste_from_clipboard(0, cp.range, &cp.data, true).unwrap();
            } else {
                m.range_clear_contents(&area(1, 5, 1, 1)).unwrap();
            }
            let after = image(&m);
            assert!(m.history.undo_stack.last().unwrap().display.cell_count() >= 4);
            m.pause_evaluation();
            for _ in 0..3 {
                m.undo().unwrap();
                assert_eq!(image(&m), before);
                assert_spill_owners(&m);
                m.redo().unwrap();
                assert_eq!(image(&m), after);
                assert_spill_owners(&m);
            }
            m.resume_evaluation();
            m.evaluate();
            assert_spill_owners(&m);
        }
    }
}

#[test]
fn row_and_column_edits_through_spills_restore_all_children_and_removals() {
    for rows in [false, true] {
        for paused in [false, true] {
            for operation in 0..4 {
                for start in 1..=3 {
                    if operation == 3 && start == 1 {
                        continue;
                    }
                    let mut raw = new_empty_model();
                    raw._set("B2", "=SEQUENCE(2,2)");
                    raw.evaluate();
                    let mut m = UserModel::from_model(raw);
                    let before = image(&m);
                    if paused {
                        m.pause_evaluation();
                    }
                    match (rows, operation) {
                        (true, 0) => m.insert_rows(0, start, 1),
                        (false, 0) => m.insert_columns(0, start, 1),
                        (true, 1) => m.delete_rows(0, start, 1),
                        (false, 1) => m.delete_columns(0, start, 1),
                        (true, _) => {
                            m.move_rows_action(0, start, 1, if operation == 2 { 1 } else { -1 })
                        }
                        (false, _) => {
                            m.move_columns_action(0, start, 1, if operation == 2 { 1 } else { -1 })
                        }
                    }
                    .unwrap_or_else(|e| panic!("rows={rows}, op={operation}, start={start}: {e}"));
                    let after = image(&m);
                    m.pause_evaluation();
                    for _ in 0..2 {
                        m.undo().unwrap();
                        assert_eq!(
                            image(&m),
                            before,
                            "undo rows={rows}, paused={paused}, op={operation}, start={start}"
                        );
                        assert_spill_owners(&m);
                        m.redo().unwrap();
                        assert_eq!(
                            image(&m),
                            after,
                            "redo rows={rows}, paused={paused}, op={operation}, start={start}"
                        );
                        assert_spill_owners(&m);
                    }
                }
            }
        }
    }
}

#[test]
fn structural_redo_restores_absent_dynamic_link_tombstones() {
    for rows in [false, true] {
        let mut raw = new_empty_model();
        raw._set(
            "A1",
            if rows {
                "=IF(ROW()=1,HYPERLINK(\"https://example.com\",\"link\"),\"plain\")"
            } else {
                "=IF(COLUMN()=1,HYPERLINK(\"https://example.com\",\"link\"),\"plain\")"
            },
        );
        raw.evaluate();
        let mut m = UserModel::from_model(raw);
        if rows {
            m.insert_rows(0, 1, 1)
        } else {
            m.insert_columns(0, 1, 1)
        }
        .unwrap();
        let after = image(&m);
        assert!(m.model.links.is_empty());
        m.pause_evaluation();
        for _ in 0..3 {
            m.undo().unwrap();
            assert_eq!(m.model.links.len(), 1);
            m.redo().unwrap();
            assert_eq!(image(&m), after);
            assert!(m.model.links.is_empty());
        }
    }
}

#[test]
fn bounded_operation_sequences_round_trip_display_ownership() {
    for seed in 0..12_u32 {
        let mut state = seed + 1;
        let mut raw = new_empty_model();
        raw._set("B2", "=SEQUENCE(2,2)");
        raw._set("G7", "=7");
        raw.evaluate();
        let mut m = UserModel::from_model(raw);
        for step in 0..8 {
            state = state.wrapping_mul(1664525).wrapping_add(1013904223);
            let start = (state % 4 + 1) as i32;
            m.resume_evaluation();
            m.evaluate();
            let before = image(&m);
            if (state >> 8) & 1 != 0 {
                m.pause_evaluation();
            }
            m.with_user_display_edit(true, |m| match (state >> 16) % 5 {
                0 => m.insert_rows(0, start, 1),
                1 => m.delete_rows(0, start, 1),
                2 => m.insert_columns(0, start, 1),
                3 => m.move_columns_action(0, start, 1, 1),
                _ => m.range_clear_contents(&area(start, 3, 1, 1)),
            })
            .unwrap();
            let after = image(&m);
            m.pause_evaluation();
            m.undo().unwrap();
            assert_eq!(image(&m), before, "seed={seed}, step={step}, undo");
            assert_spill_owners(&m);
            m.redo().unwrap();
            assert_eq!(image(&m), after, "seed={seed}, step={step}, redo");
            assert_spill_owners(&m);
        }
    }
}

#[test]
fn group_capture_is_deduplicated_and_unrelated_equal_caches_stay_sparse() {
    let mut raw = new_empty_model();
    raw._set("B2", "=SEQUENCE(2,2)");
    for row in 20..=100 {
        raw.set_user_input(0, row, 10, "=7".into()).unwrap();
    }
    raw.evaluate();
    let mut m = UserModel::from_model(raw);
    m.with_user_display_edit(true, |m| {
        let _writes = m
            .model
            .observe_writes(crate::display::WriteIntent::SpillShape);
        let _ = m.model.workbook.worksheets[0].sheet_data.cell_mut(2, 2);
        let _ = m.model.workbook.worksheets[0].sheet_data.cell_mut(2, 2);
        m.range_clear_contents(&area(2, 3, 1, 1))
    })
    .unwrap();
    assert_eq!(m.model.evaluation.display.ownership_groups, 2); // singleton + 2x2
    assert_eq!(m.history.undo_stack.last().unwrap().display.cell_count(), 4);
}

#[test]
fn identity_rewrites_preserve_peer_hyperlink_results_and_serialized_caches() {
    let mut raw = new_empty_model();
    raw._set("B100", "1");
    raw._set("A1", "=HYPERLINK(\"https://example.com/\"&B100,B100)");
    raw.evaluate();
    let mut m = UserModel::from_model(raw);
    m.insert_rows(0, 100, 1).unwrap();
    assert_eq!(m.history.undo_stack.last().unwrap().display.cell_count(), 0);
    let mut peer = UserModel::from_model(Model::from_bytes(&m.to_bytes(), "en").unwrap());
    peer.set_user_input(0, 101, 2, "20").unwrap();
    m.apply_external_diffs(&peer.flush_send_queue()).unwrap();
    let links = m.model.links.clone();
    m.pause_evaluation();
    for _ in 0..3 {
        m.undo().unwrap();
        assert_eq!(value(&m, 1, 1), "20");
        assert_eq!(m.model.links, links);
        let saved: Workbook = bitcode::decode(&m.to_bytes()).unwrap();
        assert!(matches!(
            saved.worksheets[0].cell(1, 1).as_deref(),
            Some(Cell::CellFormula {
                v: crate::types::FormulaValue::Number(20.0),
                ..
            })
        ));
        m.redo().unwrap();
        assert_eq!(value(&m, 1, 1), "20");
        assert_eq!(m.model.links, links);
    }
}

#[test]
fn failed_batches_invalidate_after_applied_writes_even_when_content_is_restored() {
    with_advancing_time(1_700_000_000_000, 1000, || {
        for operation in 0..4 {
            let mut raw = new_empty_model();
            raw._set("A1", "1");
            raw.evaluate();
            let saved = raw.workbook.worksheets[0].cell(1, 1).unwrap().into_owned();
            let bytes = raw.to_bytes();
            let reads = clock_reads();
            let result: Result<(), String> = raw.with_display_batch(|raw| {
                match operation {
                    0 => raw.workbook.worksheets[0].set_cell_with_number(1, 1, 2.0, 0)?,
                    1 => {
                        raw.workbook.worksheets[0].sheet_data.remove_cell(1, 1);
                    }
                    2 => raw.workbook.worksheets[0].sheet_data.remove_row(1),
                    _ => raw.workbook.worksheets[0].sheet_data.set_row(1, []),
                }
                raw.workbook.worksheets[0].update_cell(1, 1, saved)?;
                Err("after restored content".into())
            });
            assert!(result.is_err());
            assert_eq!(raw.to_bytes(), bytes);
            assert_eq!(
                raw.evaluation_report().failure,
                Some(CalculationFailure::NotEvaluated)
            );
            assert_eq!(clock_reads(), reads);
            assert!(raw.fork_evaluation_session().is_err());
        }
    });
}

#[test]
fn failed_merge_metadata_replay_invalidates_without_cell_writes() {
    use crate::types::MergedCell;
    with_advancing_time(1_700_000_000_000, 1000, || {
        for paused in [false, true] {
            for mode in 0..3 {
                for changed in [false, true] {
                    let mut m = link_model();
                    m.model.evaluate_incremental(&[]);
                    assert!(m.model.dependency_index.is_some());
                    if paused {
                        m.pause_evaluation();
                    }
                    let report = m.model.evaluation_report().clone();
                    let dependency = m.model.dependency_index.clone().unwrap();
                    let calculations = m.model.evaluation.full_evaluations;
                    let formats = m.model.evaluation.cf_evaluations;
                    let reads = clock_reads();
                    let merges = if changed {
                        vec![MergedCell {
                            row: 5,
                            column: 4,
                            width: 2,
                            height: 1,
                        }]
                    } else {
                        vec![]
                    };
                    let result = match mode {
                        0 => {
                            m.push_diff_list(vec![
                                cell_diff(999, "1"),
                                Diff::SetMergedCells {
                                    sheet: 0,
                                    old_value: merges.clone(),
                                    new_value: vec![],
                                },
                            ]);
                            m.flush_send_queue();
                            m.undo()
                        }
                        1 => {
                            m.push_diff_list(vec![
                                Diff::SetMergedCells {
                                    sheet: 0,
                                    old_value: vec![],
                                    new_value: merges.clone(),
                                },
                                cell_diff(999, "1"),
                            ]);
                            let entry = m.history.undo_stack.pop().unwrap();
                            m.history.redo_stack.push(entry);
                            m.flush_send_queue();
                            m.redo()
                        }
                        _ => m.apply_external_diffs(&bitcode::encode(&vec![QueueDiffs {
                            r#type: DiffType::Redo,
                            list: vec![
                                Diff::SetMergedCells {
                                    sheet: 0,
                                    old_value: vec![],
                                    new_value: merges.clone(),
                                },
                                cell_diff(999, "1"),
                            ],
                        }])),
                    };
                    assert!(result.is_err());
                    assert_eq!(m.model.workbook.worksheets[0].merged_cells, merges);
                    if changed {
                        assert_eq!(
                            m.model.evaluation_report().failure,
                            Some(CalculationFailure::NotEvaluated)
                        );
                        assert!(m.model.dependency_index.is_none());
                        assert!(m.model.fork_evaluation_session().is_err());
                    } else {
                        assert_eq!(m.model.evaluation_report(), &report);
                        assert!(std::sync::Arc::ptr_eq(
                            &dependency,
                            m.model.dependency_index.as_ref().unwrap()
                        ));
                    }
                    assert_eq!(
                        m.model.evaluation.cf_evaluations,
                        formats + usize::from(changed)
                    );
                    assert_eq!(m.model.evaluation.full_evaluations, calculations);
                    assert_eq!(clock_reads(), reads);
                    assert_eq!(value(&m, 1, 2), "10");
                    assert_eq!(m.model.links.len(), 1);
                    assert!(
                        m.model
                            .get_extended_style_for_cell(0, 1, 2)
                            .unwrap()
                            .style
                            .font
                            .b
                    );
                    assert!(bitcode::decode::<Vec<QueueDiffs>>(&m.flush_send_queue())
                        .unwrap()
                        .is_empty());
                }
            }
        }
    });
}

#[test]
fn unrecorded_final_calculation_has_no_storage_observation() {
    use crate::display::calculation_observer_visits;
    let mut raw = new_empty_model();
    raw._set("A1", "1");
    raw._set("B1", "=SEQUENCE(2,2)+A1");
    raw._set("F1", "=HYPERLINK(\"https://example.com\",A1)");
    raw.evaluate();
    let mut m = UserModel::from_model(raw);
    let initial = calculation_observer_visits();
    m.set_user_input(0, 1, 1, "2").unwrap();
    assert!(calculation_observer_visits() > initial); // recorded history needs results
    for operation in 0..4 {
        let before = calculation_observer_visits();
        match operation {
            0 => m.undo().unwrap(),
            1 => m.redo().unwrap(),
            2 => m
                .apply_external_diffs(&bitcode::encode(&vec![QueueDiffs {
                    r#type: DiffType::Redo,
                    list: vec![cell_diff(0, "3")],
                }]))
                .unwrap(),
            _ => m
                .model
                .with_display_batch(|raw| {
                    raw.set_user_input(0, 1, 1, "4".into())?;
                    raw.evaluate();
                    Ok(())
                })
                .unwrap(),
        }
        assert_eq!(
            calculation_observer_visits(),
            before,
            "operation={operation}"
        );
    }
}

#[test]
fn activity_only_spill_edits_skip_history_group_expansion() {
    let mut raw = new_empty_model();
    raw._set("B2", "=SEQUENCE(20,20)");
    raw.evaluate();
    let before = raw.evaluation.display.ownership_groups;
    raw.with_display_batch(|raw| {
        raw.range_clear_contents(&area(2, 3, 1, 1))?;
        assert_eq!(raw.active_ownership_groups(), 0);
        Ok(())
    })
    .unwrap();
    assert_eq!(raw.evaluation.display.ownership_groups, before);
    assert!(raw.evaluation.display.journal_positions == 0);
    assert!(raw.fork_evaluation_session().is_err());
}

#[test]
fn sheet_lookup_builds_are_bounded_per_replay_not_per_cell() {
    let mut raw = new_empty_model();
    for row in 1..=200 {
        raw.set_user_input(0, row, 1, "=ROW()".into()).unwrap();
    }
    raw.evaluate();
    let mut m = UserModel::from_model(raw);
    m.insert_rows(0, 1, 1).unwrap();
    m.pause_evaluation();
    for undo in [true, false] {
        let before = m.model.evaluation.display.sheet_lookup_builds.get();
        if undo {
            m.undo().unwrap();
        } else {
            m.redo().unwrap();
        }
        assert!(m.model.evaluation.display.sheet_lookup_builds.get() - before <= 4);
        assert_eq!(
            value(&m, if undo { 1 } else { 2 }, 1),
            if undo { "1" } else { "2" }
        );
    }
}

#[test]
fn dependency_expansion_keeps_foreign_children_during_paused_structural_replay() {
    let mut raw = new_empty_model();
    raw._set("Z1", "1");
    raw._set("D1", "=SEQUENCE(2,2)");
    raw._set("A2", "=SEQUENCE(1,$Z$1)");
    raw.evaluate();
    let mut m = UserModel::from_model(raw);
    m.insert_rows(0, 2, 1).unwrap();
    let mut peer = UserModel::from_model(Model::from_bytes(&m.to_bytes(), "en").unwrap());
    peer.set_user_input(0, 1, 26, "5").unwrap();
    m.apply_external_diffs(&peer.flush_send_queue()).unwrap();
    assert_eq!(value(&m, 3, 5), "5");
    m.pause_evaluation();
    for _ in 0..3 {
        m.undo().unwrap();
        for col in 1..=5 {
            assert_eq!(value(&m, 2, col), col.to_string());
        }
        assert_spill_owners(&m);
        m.redo().unwrap();
        for col in 1..=5 {
            assert_eq!(value(&m, 3, col), col.to_string());
        }
        assert_spill_owners(&m);
        let saved: Workbook = bitcode::decode(&m.to_bytes()).unwrap();
        assert!(matches!(
            saved.worksheets[0].cell(3, 5).as_deref(),
            Some(Cell::SpillCell { a: (3, 1), .. })
        ));
    }
}

#[test]
fn identity_cse_reference_rewrites_do_not_recreate_formula_ownership() {
    let mut raw = new_empty_model();
    raw._set("B100", "1");
    for row in 1..=50 {
        raw.set_user_array_formula(0, row, 1, 1, 1, "=B100")
            .unwrap();
    }
    raw.evaluate();
    let mut m = UserModel::from_model(raw);
    m.insert_rows(0, 100, 1).unwrap();
    assert_eq!(m.history.undo_stack.last().unwrap().display.cell_count(), 0);
    assert!(matches!(
        m.model.workbook.worksheets[0].cell(1, 1).as_deref(),
        Some(Cell::ArrayFormula {
            kind: crate::types::ArrayKind::Cse,
            ..
        })
    ));
}

#[test]
fn failed_metadata_replay_keeps_applied_rule_and_theme_overlays_current() {
    with_advancing_time(1_700_000_000_000, 1000, || {
        for paused in [false, true] {
            for undo in [false, true] {
                for operation in 0..5 {
                    let mut m = link_model();
                    let before_rules = m.model.workbook.worksheets[0]
                        .conditional_formatting
                        .clone();
                    let before_theme = m.get_theme();
                    let styles = |m: &UserModel| {
                        (1..=2)
                            .flat_map(|r| {
                                (1..=2).map(move |c| {
                                    m.model.get_extended_style_for_cell(0, r, c).unwrap().style
                                })
                            })
                            .collect::<Vec<_>>()
                    };
                    let before_styles = styles(&m);
                    let entries = m.history.undo_stack.len();
                    match operation {
                        0 => {
                            m.add_conditional_formatting(0, "A2", rule("TRUE")).unwrap();
                        }
                        1 => m.delete_conditional_formatting(0, 0).unwrap(),
                        2 => m
                            .update_conditional_formatting(0, 0, "A1", rule("FALSE"))
                            .unwrap(),
                        3 => m.raise_conditional_formatting_priority(0, 0).unwrap(),
                        _ => {
                            let mut theme = m.get_theme();
                            theme.accent1 = "#123456".into();
                            m.set_theme(theme);
                        }
                    }
                    assert_eq!(
                        m.history.undo_stack.len(),
                        entries + 1,
                        "operation={operation}"
                    );
                    let after_rules = m.model.workbook.worksheets[0]
                        .conditional_formatting
                        .clone();
                    let after_theme = m.get_theme();
                    let after_styles = styles(&m);
                    if undo {
                        m.history
                            .undo_stack
                            .last_mut()
                            .unwrap()
                            .diffs
                            .insert(0, cell_diff(999, "1"));
                    } else {
                        m.undo().unwrap();
                        m.history
                            .redo_stack
                            .last_mut()
                            .unwrap()
                            .diffs
                            .push(cell_diff(999, "1"));
                    }
                    m.flush_send_queue();
                    m.model.evaluate_incremental(&[]);
                    if paused {
                        m.pause_evaluation();
                    }
                    let report = m.model.evaluation_report().clone();
                    let dependency = m.model.dependency_index.clone().unwrap();
                    let calculations = m.model.evaluation.full_evaluations;
                    let formats = m.model.evaluation.cf_evaluations;
                    let reads = clock_reads();
                    assert!((if undo { m.undo() } else { m.redo() }).is_err());
                    assert_eq!(
                        m.model.workbook.worksheets[0].conditional_formatting,
                        if undo { before_rules } else { after_rules }
                    );
                    assert_eq!(m.get_theme(), if undo { before_theme } else { after_theme });
                    assert_eq!(styles(&m), if undo { before_styles } else { after_styles });
                    assert_eq!(m.model.evaluation_report(), &report);
                    assert!(std::sync::Arc::ptr_eq(
                        &dependency,
                        m.model.dependency_index.as_ref().unwrap()
                    ));
                    assert_eq!(m.model.evaluation.full_evaluations, calculations);
                    assert_eq!(m.model.evaluation.cf_evaluations, formats + 1);
                    assert_eq!(clock_reads(), reads);
                }
            }
        }
    });
}

#[test]
fn later_scalar_spill_survives_repeated_paused_structural_replay() {
    let mut raw = new_empty_model();
    raw._set("Z1", "5");
    raw._set("A2", "=SEQUENCE(1,$Z$1)");
    raw.evaluate();
    let mut model = UserModel::from_model(raw);
    model.insert_rows(0, 2, 1).unwrap();
    let mut peer = UserModel::from_model(Model::from_bytes(&model.to_bytes(), "en").unwrap());
    peer.set_user_input(0, 1, 26, "1").unwrap();
    model
        .apply_external_diffs(&peer.flush_send_queue())
        .unwrap();
    model.pause_evaluation();

    for undo in [true, false, true, false] {
        let row = if undo {
            model.undo().unwrap();
            2
        } else {
            model.redo().unwrap();
            3
        };
        assert_eq!(value(&model, row, 1), "1");
        assert_eq!(value(&model, row, 2), "");
        assert!(matches!(
            model.model.workbook.worksheets[0].cell(row, 1).as_deref(),
            Some(Cell::ArrayFormula { r: (1, 1), .. })
        ));
        assert_spill_owners(&model);
    }
}

#[test]
fn paused_redo_restores_a_freshly_recreated_dynamic_formula() {
    let mut model = UserModel::from_model(new_empty_model());
    model.set_user_input(0, 1, 1, "=SEQUENCE(1,3)").unwrap();
    model.pause_evaluation();
    model.undo().unwrap();
    assert_eq!(value(&model, 1, 1), "");
    model.redo().unwrap();
    assert_eq!(value(&model, 1, 1), "1");
    assert_eq!(value(&model, 1, 3), "3");
    assert_spill_owners(&model);
}

#[test]
fn blocked_paused_undo_keeps_the_anchor_and_the_blocker() {
    for peer_spill in [false, true] {
        let mut raw = new_empty_model();
        raw._set("A2", "=SEQUENCE(1,5)");
        if peer_spill {
            raw._set("Z1", "1");
            raw._set("D1", "=SEQUENCE($Z$1,1)");
        }
        raw.evaluate();
        let mut model = UserModel::from_model(raw);
        model.set_user_input(0, 2, 1, "").unwrap();
        let mut peer = UserModel::from_model(Model::from_bytes(&model.to_bytes(), "en").unwrap());
        let expected = if peer_spill {
            peer.set_user_input(0, 1, 26, "2").unwrap();
            "2"
        } else {
            peer.set_user_input(0, 2, 4, "42").unwrap();
            "42"
        };
        model
            .apply_external_diffs(&peer.flush_send_queue())
            .unwrap();
        model.pause_evaluation();
        model.undo().unwrap();

        assert_eq!(value(&model, 2, 1), "1");
        assert!(matches!(
            model.model.workbook.worksheets[0].cell(2, 1).as_deref(),
            Some(Cell::ArrayFormula { r: (1, 1), .. })
        ));
        assert_eq!(value(&model, 2, 2), "");
        assert_eq!(value(&model, 2, 4), expected);
        model.set_user_input(0, 2, 1, "99").unwrap();
        assert_eq!(value(&model, 2, 4), expected);
        assert_spill_owners(&model);
    }
}

#[test]
fn peer_conflict_prunes_both_groups_at_a_shared_child() {
    let mut raw = new_empty_model();
    raw._set("Z1", "3");
    raw._set("A2", "=SEQUENCE(1,$Z$1)");
    raw._set("C1", "=SEQUENCE(4-$Z$1,1)");
    raw.evaluate();
    let mut model = UserModel::from_model(raw);
    model.set_user_input(0, 1, 26, "1").unwrap();
    let mut peer = UserModel::from_model(Model::from_bytes(&model.to_bytes(), "en").unwrap());
    peer.set_user_input(0, 2, 2, "peer").unwrap();
    model
        .apply_external_diffs(&peer.flush_send_queue())
        .unwrap();
    model.pause_evaluation();

    for undo in [true, false] {
        if undo {
            model.undo().unwrap();
        } else {
            model.redo().unwrap();
        }
        assert_eq!(value(&model, 2, 2), "peer");
        assert_eq!(value(&model, 2, 3), "2");
        assert_eq!(value(&model, 3, 3), "3");
        assert_spill_owners(&model);
    }
}

#[test]
fn autofill_rejected_by_cse_preserves_target_merges() {
    for by_rows in [false, true] {
        for paused in [false, true] {
            let mut raw = new_empty_model();
            let source = if by_rows {
                raw.merge_cells(&area(2, 1, 2, 1)).unwrap();
                raw.set_user_array_formula(0, 3, 3, 2, 1, "={1,2}").unwrap();
                area(1, 1, 3, 1)
            } else {
                raw.merge_cells(&area(1, 2, 1, 2)).unwrap();
                raw.set_user_array_formula(0, 3, 3, 1, 2, "={1;2}").unwrap();
                area(1, 1, 1, 3)
            };
            raw.evaluate();
            let mut model = UserModel::from_model(raw);
            if paused {
                model.pause_evaluation();
            }
            let bytes = model.to_bytes();
            let report = model.model.evaluation_report().clone();
            let result = if by_rows {
                model.auto_fill_rows(&source, 3)
            } else {
                model.auto_fill_columns(&source, 3)
            };
            assert!(result.unwrap_err().contains("partially overlaps an array"));
            assert_eq!(model.to_bytes(), bytes);
            assert!(!model.can_undo());
            assert_eq!(model.model.evaluation_report(), &report);
            assert!(
                bitcode::decode::<Vec<QueueDiffs>>(&model.flush_send_queue())
                    .unwrap()
                    .is_empty()
            );
        }
    }
}

#[test]
fn undo_of_range_clear_cannot_overwrite_peer_input_with_an_old_spill_child() {
    for clear_all in [false, true] {
        let mut raw = new_empty_model();
        raw._set("A2", "=SEQUENCE(1,5)");
        raw.evaluate();
        let mut model = UserModel::from_model(raw);
        let range = area(2, 1, 5, 1);
        if clear_all {
            model.range_clear_all(&range).unwrap();
        } else {
            model.range_clear_contents(&range).unwrap();
        }
        let mut peer = UserModel::from_model(Model::from_bytes(&model.to_bytes(), "en").unwrap());
        peer.set_user_input(0, 2, 4, "42").unwrap();
        model
            .apply_external_diffs(&peer.flush_send_queue())
            .unwrap();
        model.pause_evaluation();
        model.undo().unwrap();

        assert_eq!(value(&model, 2, 1), "1");
        assert_eq!(value(&model, 2, 2), "");
        assert_eq!(value(&model, 2, 4), "42");
        assert_spill_owners(&model);
    }
}

fn replay_peer(model: &UserModel<'_>) -> UserModel<'static> {
    UserModel::from_bytes(&model.to_bytes(), "en").unwrap()
}

fn paste_cell(model: &mut UserModel<'_>, from: (i32, i32), to: (i32, i32)) {
    model.set_selected_cell(from.0, from.1).unwrap();
    let clipboard = model.copy_to_clipboard().unwrap();
    model.set_selected_cell(to.0, to.1).unwrap();
    model
        .paste_from_clipboard(0, clipboard.range, &clipboard.data, false)
        .unwrap();
}

#[test]
fn undo_removes_explicit_spill_blockers_from_paste_and_fill() {
    for paused in [false, true] {
        for peer_replaces in [false, true] {
            for operation in ["csv", "row fill", "column fill", "clipboard", "typing"] {
                // Clipboard and typing already record a separate vacant write.
                // Their peer conflict policy is outside this regression.
                if peer_replaces && matches!(operation, "clipboard" | "typing") {
                    continue;
                }
                let mut raw = new_empty_model();
                raw._set("A1", "=SEQUENCE(1,4)");
                raw._set("C2", "x");
                raw._set("E1", "x");
                raw.evaluate();
                let mut model = UserModel::from_model(raw);
                if paused {
                    model.pause_evaluation();
                }
                let target = if operation == "column fill" { 4 } else { 3 };
                match operation {
                    "csv" => {
                        model.set_selected_cell(1, 3).unwrap();
                        model.paste_csv_string(&area(1, 3, 1, 1), "25%").unwrap();
                    }
                    "row fill" => model.auto_fill_rows(&area(2, 3, 1, 1), 1).unwrap(),
                    "column fill" => model.auto_fill_columns(&area(1, 5, 1, 1), 4).unwrap(),
                    "clipboard" => paste_cell(&mut model, (2, 3), (1, 3)),
                    _ => model.set_user_input(0, 1, 3, "x").unwrap(),
                }
                assert_ne!(value(&model, 1, target), target.to_string());
                model.flush_send_queue();
                let mut peer = replay_peer(&model);
                if peer_replaces {
                    peer.set_user_input(0, 1, target, "42").unwrap();
                    model
                        .apply_external_diffs(&peer.flush_send_queue())
                        .unwrap();
                }
                if paused {
                    peer.pause_evaluation();
                }
                model.undo().unwrap();
                peer.apply_external_diffs(&model.flush_send_queue())
                    .unwrap();

                if peer_replaces {
                    for current in [&model, &peer] {
                        assert_eq!(
                            current.model.get_cell_value_by_index(0, 1, target).unwrap(),
                            crate::cell::CellValue::Number(42.0)
                        );
                    }
                } else {
                    assert_eq!(
                        value(&model, 1, target),
                        target.to_string(),
                        "{operation} paused={paused}"
                    );
                    if paused {
                        peer.evaluate();
                    }
                    assert_eq!(value(&peer, 1, target), target.to_string());
                }
                assert_spill_owners(&model);
                assert_spill_owners(&peer);
            }
        }
    }
}

#[test]
fn cse_replay_preserves_blockers_and_restores_complete_arrays() {
    for paused in [false, true] {
        for blocker in [None, Some(1), Some(4)] {
            for operation in ["clear contents", "clear all", "paste", "fill"] {
                let mut raw = new_empty_model();
                raw.set_user_array_formula(0, 2, 1, 5, 1, "={1,2,3,4,5}")
                    .unwrap();
                for c in 1..=5 {
                    raw.set_user_input(0, 1, c, "x".to_string()).unwrap();
                }
                raw._set("F2", "unrelated");
                raw.evaluate();
                let mut model = UserModel::from_model(raw);
                let mut peer = replay_peer(&model);
                if paused {
                    model.pause_evaluation();
                    peer.pause_evaluation();
                }
                let range = area(2, 1, 6, 1);
                match operation {
                    "clear contents" => model.range_clear_contents(&range).unwrap(),
                    "clear all" => model.range_clear_all(&range).unwrap(),
                    "paste" => {
                        model.set_selected_cell(1, 1).unwrap();
                        model.set_selected_range(1, 1, 1, 5).unwrap();
                        let clipboard = model.copy_to_clipboard().unwrap();
                        model.set_selected_cell(2, 1).unwrap();
                        model
                            .paste_from_clipboard(0, clipboard.range, &clipboard.data, false)
                            .unwrap();
                    }
                    _ => model.auto_fill_rows(&area(1, 1, 5, 1), 2).unwrap(),
                }
                peer.apply_external_diffs(&model.flush_send_queue())
                    .unwrap();
                if let Some(col) = blocker {
                    peer.set_user_input(0, 2, col, "42").unwrap();
                    model
                        .apply_external_diffs(&peer.flush_send_queue())
                        .unwrap();
                }
                for _ in 0..2 {
                    model.undo().unwrap();
                    peer.apply_external_diffs(&model.flush_send_queue())
                        .unwrap();
                    for current in [&mut model, &mut peer] {
                        if let Some(col) = blocker {
                            assert_eq!(value(current, 2, col), "42");
                            if operation.starts_with("clear") {
                                assert_eq!(value(current, 2, 6), "unrelated");
                            }
                            let ws = current.model.workbook.worksheet(0).unwrap();
                            for c in 1..=5 {
                                assert!(!matches!(
                                    ws.cell(2, c).as_deref(),
                                    Some(Cell::ArrayFormula { .. } | Cell::SpillCell { .. })
                                ));
                            }
                        } else {
                            for c in 1..=5 {
                                assert_eq!(
                                    value(current, 2, c),
                                    c.to_string(),
                                    "operation={operation} paused={paused}"
                                );
                            }
                        }
                        current.evaluate();
                        if let Some(col) = blocker {
                            assert_eq!(value(current, 2, col), "42");
                        }
                        assert_spill_owners(current);
                    }
                    model.redo().unwrap();
                    peer.apply_external_diffs(&model.flush_send_queue())
                        .unwrap();
                    if let Some(col) = blocker {
                        for current in [&model, &peer] {
                            assert_eq!(value(current, 2, col), "42");
                            if operation.starts_with("clear") {
                                assert_eq!(value(current, 2, 6), "");
                            }
                        }
                    }
                }
            }
        }
    }
}

#[test]
fn clear_all_undo_styles_converge_when_peer_input_arrives_in_either_order() {
    let mut raw = new_empty_model();
    raw._set("A2", "=SEQUENCE(1,5)");
    raw.evaluate();
    let mut model = UserModel::from_model(raw);
    let range = area(2, 1, 5, 1);
    model.update_range_style(&range, "font.b", "true").unwrap();
    model.range_clear_all(&range).unwrap();
    model.flush_send_queue();
    let mut peer = replay_peer(&model);
    peer.set_user_input(0, 2, 4, "42").unwrap();
    model.pause_evaluation();
    peer.pause_evaluation();
    model.undo().unwrap();
    peer.apply_external_diffs(&model.flush_send_queue())
        .unwrap();
    model
        .apply_external_diffs(&peer.flush_send_queue())
        .unwrap();
    for current in [&mut model, &mut peer] {
        assert_eq!(value(current, 2, 4), "42");
        assert_eq!(value(current, 2, 1), "1");
        current.evaluate();
        assert_eq!(value(current, 2, 1), "#SPILL!");
        for c in 1..=5 {
            assert!(
                current.get_cell_style(0, 2, c).unwrap().font.b,
                "column={c}"
            );
        }
    }
}

#[test]
fn remerge_without_cell_diffs_retires_live_spill_children_on_both_models() {
    let mut model = UserModel::from_model(new_empty_model());
    let merge = area(2, 3, 2, 1);
    model.merge_cells(&merge).unwrap();
    model.set_user_input(0, 2, 1, "=SEQUENCE(1,5)").unwrap();
    model.pause_evaluation();
    model.unmerge_cells(&merge).unwrap();
    model.evaluate();
    assert_eq!(value(&model, 2, 4), "4");
    model.flush_send_queue();
    let mut peer = replay_peer(&model);
    peer.pause_evaluation();
    model.undo().unwrap();
    peer.apply_external_diffs(&model.flush_send_queue())
        .unwrap();
    for current in [&mut model, &mut peer] {
        assert_eq!(current.get_merged_cells(0).unwrap().len(), 1);
        assert_eq!(value(current, 2, 1), "1");
        assert_eq!(value(current, 2, 4), "");
        assert_spill_owners(current);
        current.evaluate();
        assert_eq!(value(current, 2, 1), "#SPILL!");
    }
}

#[test]
fn retired_spill_children_cannot_replay_stale_dynamic_links() {
    let mut raw = new_empty_model();
    raw._set("Z1", "https://old.example");
    raw._set("C2", "=HYPERLINK($Z$1,\"linked\")");
    raw._set("A1", "=SEQUENCE(1,5)");
    raw.evaluate();
    let mut model = UserModel::from_model(raw);
    paste_cell(&mut model, (2, 3), (1, 3));
    model.flush_send_queue();
    let mut peer = replay_peer(&model);
    peer.set_user_input(0, 1, 1, "42").unwrap();
    peer.set_user_input(0, 1, 26, "https://new.example")
        .unwrap();
    model
        .apply_external_diffs(&peer.flush_send_queue())
        .unwrap();
    model.pause_evaluation();
    model.undo().unwrap();
    model.redo().unwrap();
    assert!(!model.model.links.contains_key(&(0, 1, 3)));
    assert!(model.model.links.contains_key(&(0, 2, 3)));
    model.evaluate();
    assert_eq!(
        model.model.links.get(&(0, 1, 3)),
        Some(&Link::External {
            target: "https://new.example".into(),
            tooltip: None,
        })
    );
}

#[test]
fn cse_replacement_undo_restores_children_from_new_and_legacy_diffs() {
    for legacy in [false, true] {
        let mut raw = new_empty_model();
        raw.set_user_array_formula(0, 2, 1, 3, 1, "={1,2,3}")
            .unwrap();
        raw.evaluate();
        let mut model = UserModel::from_model(raw);
        model
            .set_user_array_formula(0, 2, 1, 3, 1, "={4,5,6}")
            .unwrap();
        if legacy {
            let diffs = &mut model.history.undo_stack.last_mut().unwrap().diffs;
            let Diff::SetArrayValue { old_values, .. } = &mut diffs[0] else {
                panic!("expected array history");
            };
            old_values[0][1..].fill(None);
        }
        model.flush_send_queue();
        let mut peer = replay_peer(&model);
        model.pause_evaluation();
        peer.pause_evaluation();
        model.undo().unwrap();
        peer.apply_external_diffs(&model.flush_send_queue())
            .unwrap();
        assert_spill_owners(&model);
        assert_spill_owners(&peer);
        assert_eq!(value(&model, 2, 3), "3");
        assert!(matches!(
            peer.model
                .workbook
                .worksheet(0)
                .unwrap()
                .cell(2, 3)
                .as_deref(),
            Some(Cell::SpillCell { a: (2, 1), .. })
        ));
        if !legacy {
            assert_eq!(value(&peer, 2, 3), "3");
        }
        peer.evaluate();
        assert_eq!(value(&peer, 2, 3), "3");
        model.redo().unwrap();
        peer.apply_external_diffs(&model.flush_send_queue())
            .unwrap();
        for current in [&mut model, &mut peer] {
            current.evaluate();
            assert_eq!(value(current, 2, 3), "6");
            assert_spill_owners(current);
        }
    }
}

fn cut_cse(model: &mut UserModel<'_>, target: (u32, i32, i32)) {
    model.set_selected_sheet(0).unwrap();
    model.set_selected_cell(2, 1).unwrap();
    model.set_selected_range(2, 1, 3, 3).unwrap();
    let clip = model.copy_to_clipboard().unwrap();
    model.set_selected_sheet(target.0).unwrap();
    model.set_selected_cell(target.1, target.2).unwrap();
    model
        .paste_from_clipboard(0, clip.range, &clip.data, true)
        .unwrap();
}

#[test]
fn blocked_cse_cut_preserves_both_arrays_and_stays_pending() {
    for paused in [false, true] {
        for (destination, redo_blocker) in [
            ((0, 5, 1), (0, 5, 2)),
            ((0, 2, 2), (0, 2, 4)),
            ((1, 5, 1), (1, 5, 2)),
        ] {
            let mut setup = UserModel::from_model(new_empty_model());
            setup.new_sheet().unwrap();
            setup
                .set_user_array_formula(0, 2, 1, 3, 1, "={1,2,3}")
                .unwrap();
            setup
                .set_user_array_formula(0, 3, 1, 3, 1, "={1,2,3}")
                .unwrap();
            setup.set_user_input(0, 7, 7, "=A2").unwrap();
            // Seed the same workbook without its setup history.
            let mut m = replay_peer(&setup);
            let mut p = replay_peer(&m);
            cut_cse(&mut m, destination);
            p.apply_external_diffs(&m.flush_send_queue()).unwrap();
            if paused {
                m.pause_evaluation();
                p.pause_evaluation();
            }

            p.set_user_input(0, 2, 1, "42").unwrap();
            m.apply_external_diffs(&p.flush_send_queue()).unwrap();
            let bytes = m.to_bytes();
            let reports = m.model.evaluation_report().clone();
            assert!(m.undo().unwrap_err().contains("CSE cut is blocked"));
            // A CSE cut conflict can also arise mid-apply, so it is never skippable.
            assert!(!m.skip_blocked_undo());
            assert_eq!(m.to_bytes(), bytes);
            assert_eq!(m.model.evaluation_report(), &reports);
            assert!(m.can_undo());
            assert!(!m.can_redo());
            assert!(bitcode::decode::<Vec<QueueDiffs>>(&m.flush_send_queue())
                .unwrap()
                .is_empty());
            for row in destination.1..=destination.1 + 1 {
                assert!(m
                    .get_cell_content(destination.0, row, destination.2)
                    .unwrap()
                    .starts_with('='));
            }
            p.set_user_input(0, 2, 1, "").unwrap();
            m.apply_external_diffs(&p.flush_send_queue()).unwrap();
            m.undo().unwrap();
            p.apply_external_diffs(&m.flush_send_queue()).unwrap();
            for current in [&m, &p] {
                assert_eq!(current.get_cell_content(0, 2, 1).unwrap(), "={1,2,3}");
                assert_eq!(current.get_cell_content(0, 3, 1).unwrap(), "={1,2,3}");
                assert_eq!(current.get_cell_content(0, 7, 7).unwrap(), "=A2");
                assert_spill_owners(current);
            }

            let (sheet, row, col) = redo_blocker;
            p.set_user_input(sheet, row, col, "88").unwrap();
            m.apply_external_diffs(&p.flush_send_queue()).unwrap();
            let bytes = m.to_bytes();
            assert!(m.redo().unwrap_err().contains("CSE cut is blocked"));
            assert!(!m.skip_blocked_redo());
            assert_eq!(m.to_bytes(), bytes);
            assert!(m.can_redo());
            assert!(!m.can_undo());
            p.set_user_input(sheet, row, col, "").unwrap();
            m.apply_external_diffs(&p.flush_send_queue()).unwrap();
            m.redo().unwrap();
            p.apply_external_diffs(&m.flush_send_queue()).unwrap();
            assert!(m.get_cell_content(0, 2, 1).unwrap().is_empty());
            assert!(p
                .get_cell_content(destination.0, destination.1, destination.2)
                .unwrap()
                .starts_with('='));
        }
    }
}

#[test]
fn incoming_cse_cut_undo_keeps_destination_when_source_is_blocked() {
    let mut raw = new_empty_model();
    raw.set_user_array_formula(0, 2, 1, 3, 1, "={1,2,3}")
        .unwrap();
    raw.set_user_array_formula(0, 3, 1, 3, 1, "={4,5,6}")
        .unwrap();
    raw.evaluate();
    let mut source = UserModel::from_model(raw);
    cut_cse(&mut source, (0, 5, 1));
    source.flush_send_queue();
    let mut peer = replay_peer(&source);
    peer.set_user_input(0, 2, 2, "42").unwrap();
    peer.pause_evaluation();
    source.undo().unwrap();
    let inverse = source.flush_send_queue();
    let before = peer.to_bytes();
    assert!(peer
        .apply_external_diffs(&inverse)
        .unwrap_err()
        .contains("CSE cut is blocked"));
    assert_eq!(peer.to_bytes(), before);
    peer.set_user_input(0, 2, 2, "").unwrap();
    peer.apply_external_diffs(&inverse).unwrap();
    assert_eq!(peer.get_cell_content(0, 2, 1).unwrap(), "={1,2,3}");
    assert_eq!(peer.get_cell_content(0, 3, 1).unwrap(), "={4,5,6}");
    assert_spill_owners(&peer);
}

#[test]
fn cse_history_resolves_formula_text_across_peer_tables() {
    let mut source = UserModel::from_model(new_empty_model());
    let mut peer = UserModel::from_model(new_empty_model());
    source
        .set_user_array_formula(0, 2, 1, 3, 1, "={1,2,3}")
        .unwrap();
    peer.set_user_input(0, 1, 7, "=200").unwrap();
    source
        .apply_external_diffs(&peer.flush_send_queue())
        .unwrap();
    peer.apply_external_diffs(&source.flush_send_queue())
        .unwrap();
    let formula_index = |m: &UserModel<'_>| {
        m.model
            .workbook
            .worksheet(0)
            .unwrap()
            .cell(2, 1)
            .unwrap()
            .get_formula()
            .unwrap()
    };
    assert_ne!(formula_index(&source), formula_index(&peer));

    source.range_clear_contents(&area(2, 1, 3, 1)).unwrap();
    peer.apply_external_diffs(&source.flush_send_queue())
        .unwrap();
    assert!(peer.get_cell_content(0, 2, 1).unwrap().is_empty());
    source.pause_evaluation();
    peer.pause_evaluation();
    source.undo().unwrap();
    peer.apply_external_diffs(&source.flush_send_queue())
        .unwrap();
    assert_eq!(peer.get_cell_content(0, 2, 1).unwrap(), "={1,2,3}");
    assert_ne!(formula_index(&source), formula_index(&peer));
    peer.evaluate();
    assert_eq!(value(&peer, 2, 3), "3");
    source.redo().unwrap();
    peer.apply_external_diffs(&source.flush_send_queue())
        .unwrap();
    assert!(peer.get_cell_content(0, 2, 1).unwrap().is_empty());
}

#[test]
fn ambiguous_legacy_cse_packets_are_rejected_before_earlier_entries() {
    let mut raw = new_empty_model();
    raw.set_user_array_formula(0, 2, 1, 1, 1, "=5").unwrap();
    raw.evaluate();
    let old = raw
        .workbook
        .worksheet(0)
        .unwrap()
        .cell(2, 1)
        .unwrap()
        .into_owned();
    let mut peer = UserModel::from_model(raw);
    let incoming = vec![
        QueueDiffs {
            r#type: DiffType::Redo,
            list: vec![cell_diff(0, "first")],
        },
        QueueDiffs {
            r#type: DiffType::Redo,
            list: vec![Diff::RangeClearContents {
                sheet: 0,
                row: 2,
                column: 1,
                width: 1,
                height: 1,
                old_value: vec![vec![Some(old)]],
            }],
        },
    ];
    let before = peer.to_bytes();
    assert!(peer
        .apply_external_diffs(&bitcode::encode(&incoming))
        .unwrap_err()
        .contains("formula metadata"));
    assert_eq!(peer.to_bytes(), before);
    peer.apply_external_diffs(&bitcode::encode(&incoming[..1].to_vec()))
        .unwrap();
    assert_eq!(value(&peer, 1, 1), "first");
}

#[test]
fn dynamic_children_are_retired_before_undo_restores_cse() {
    for paused in [false, true] {
        for paste in [false, true] {
            let mut raw = new_empty_model();
            let (anchor, last) = if paste {
                raw.set_user_array_formula(0, 2, 1, 5, 1, "={10,20,30,40,50}")
                    .unwrap();
                raw._set("A4", "=SEQUENCE(1,5)");
                (1, 5)
            } else {
                raw.set_user_array_formula(0, 2, 4, 2, 1, "={40,50}")
                    .unwrap();
                raw._set("A2", "=SEQUENCE(1,5)");
                (4, 5)
            };
            raw.evaluate();
            let mut m = UserModel::from_model(raw);
            let mut p = replay_peer(&m);
            if paste {
                m.set_selected_cell(4, 1).unwrap();
                m.set_selected_range(4, 1, 4, 5).unwrap();
                let clip = m.copy_to_clipboard().unwrap();
                m.set_selected_cell(2, 1).unwrap();
                m.paste_from_clipboard(0, clip.range, &clip.data, false)
                    .unwrap();
            } else {
                m.range_clear_contents(&area(2, 4, 2, 1)).unwrap();
            }
            p.apply_external_diffs(&m.flush_send_queue()).unwrap();
            assert_eq!(value(&m, 2, last), "5");
            assert_eq!(value(&p, 2, last), "5");
            if paused {
                m.pause_evaluation();
                p.pause_evaluation();
            }
            m.undo().unwrap();
            p.apply_external_diffs(&m.flush_send_queue()).unwrap();
            for current in [&mut m, &mut p] {
                assert!(current
                    .get_cell_content(0, 2, anchor)
                    .unwrap()
                    .starts_with("={"));
                assert_eq!(value(current, 2, last), "50");
                assert_spill_owners(current);
                current.evaluate();
                if !paste {
                    assert_eq!(current.get_cell_content(0, 2, 1).unwrap(), "=SEQUENCE(1,5)");
                    assert_eq!(value(current, 2, 1), "#SPILL!");
                }
                assert_eq!(value(current, 2, last), "50");
            }
        }
    }
}

#[test]
fn style_replay_preserves_array_formulas_and_literal_obstructions() {
    for child in ["modern", "legacy", "literal"] {
        let mut raw = new_empty_model();
        raw.set_user_array_formula(0, 2, 1, 3, 1, "={1,2,3}")
            .unwrap();
        if child != "modern" {
            let index = raw.workbook.shared_strings.len() as i32;
            raw.workbook.shared_strings.push(if child == "legacy" {
                String::new()
            } else {
                "keep".into()
            });
            let ws = raw.workbook.worksheet_mut(0).unwrap();
            ws.set_cell_with_string(2, 2, index, 0).unwrap();
            ws.set_cell_with_string(2, 3, index, 0).unwrap();
        }
        let mut source = UserModel::from_bytes(&raw.to_bytes(), "en").unwrap();
        let mut peer = UserModel::from_bytes(&raw.to_bytes(), "en").unwrap();
        source.pause_evaluation();
        peer.pause_evaluation();
        source
            .update_range_style(&area(2, 1, 1, 1), "font.b", "true")
            .unwrap();
        peer.apply_external_diffs(&source.flush_send_queue())
            .unwrap();
        for model in [&mut source, &mut peer] {
            assert!(model.get_cell_style(0, 2, 1).unwrap().font.b);
            assert_eq!(model.get_cell_content(0, 2, 1).unwrap(), "={1,2,3}");
            model.evaluate();
            if child == "literal" {
                assert_eq!(value(model, 2, 1), "#SPILL!");
                assert_eq!(value(model, 2, 2), "keep");
                model.set_user_input(0, 2, 2, "").unwrap();
                model.set_user_input(0, 2, 3, "").unwrap();
                model.evaluate();
            }
            assert_eq!(value(model, 2, 3), "3");
        }
    }
}

#[test]
fn cut_snapshot_uses_portable_text_at_the_destination() {
    let mut source = UserModel::from_model(new_empty_model());
    let mut peer = UserModel::from_model(new_empty_model());
    source
        .set_user_array_formula(0, 2, 1, 3, 1, "={1,2,3}")
        .unwrap();
    source
        .set_user_array_formula(0, 3, 1, 3, 1, "={4,5,6}")
        .unwrap();
    source.set_user_input(0, 5, 2, "original").unwrap();
    peer.set_user_input(0, 1, 7, "unrelated").unwrap();
    source
        .apply_external_diffs(&peer.flush_send_queue())
        .unwrap();
    peer.apply_external_diffs(&source.flush_send_queue())
        .unwrap();
    let text_index = |m: &UserModel<'_>| {
        let ws = m.model.workbook.worksheet(0).unwrap();
        match ws.cell(5, 2).unwrap().as_ref() {
            Cell::SharedString { si, .. } => *si,
            _ => panic!("expected a string"),
        }
    };
    assert_ne!(text_index(&source), text_index(&peer));
    cut_cse(&mut source, (0, 5, 1));
    peer.apply_external_diffs(&source.flush_send_queue())
        .unwrap();
    assert_eq!(value(&peer, 5, 2), "2");
    source.undo().unwrap();
    peer.apply_external_diffs(&source.flush_send_queue())
        .unwrap();
    assert_eq!(value(&peer, 5, 2), "original");
    assert_eq!(value(&peer, 2, 2), "2");
}

#[test]
fn cse_replay_merge_checks_scale_with_indexed_candidates() {
    use super::rect_index::take_intersection_visits;
    let mut previous = None;
    for size in [64, 512] {
        let mut raw = new_empty_model();
        for row in 1..=size {
            raw.set_user_array_formula(0, row, 4, 1, 1, "=1").unwrap();
        }
        raw.workbook.worksheet_mut(0).unwrap().merged_cells = (1..=size)
            .flat_map(|row| {
                [1, 6]
                    .into_iter()
                    .map(move |column| crate::types::MergedCell {
                        row,
                        column,
                        width: 2,
                        height: 1,
                    })
            })
            .collect();
        raw.evaluate();
        let mut m = UserModel::from_model(raw);
        m.pause_evaluation();
        m.range_clear_contents(&area(1, 4, 1, size)).unwrap();
        take_intersection_visits();
        m.undo().unwrap();
        m.redo().unwrap();
        let visits = take_intersection_visits();
        assert!(visits >= size as usize);
        if let Some(previous) = previous {
            assert!(visits < previous * 16, "{previous} vs {visits}");
        }
        previous = Some(visits);
    }
}

#[test]
fn a_foreign_array_in_the_cut_target_blocks_redo_before_clearing_the_source() {
    let mut raw = new_empty_model();
    raw.set_user_array_formula(0, 2, 1, 3, 1, "={1,2,3}")
        .unwrap();
    raw._set("D2", "other content");
    raw.evaluate();
    let mut m = UserModel::from_model(raw);
    m.set_selected_cell(2, 1).unwrap();
    m.set_selected_range(2, 1, 2, 4).unwrap();
    let clip = m.copy_to_clipboard().unwrap();
    m.set_selected_cell(5, 1).unwrap();
    m.paste_from_clipboard(0, clip.range, &clip.data, true)
        .unwrap();
    m.undo().unwrap();
    let mut p = replay_peer(&m);
    p.set_user_array_formula(0, 5, 4, 2, 1, "={70,80}").unwrap();
    m.apply_external_diffs(&p.flush_send_queue()).unwrap();
    let before = m.to_bytes();
    assert!(m.redo().unwrap_err().contains("CSE cut is blocked"));
    assert_eq!(m.to_bytes(), before);
    assert!(m.can_redo());
}

#[test]
fn a_later_value_keeps_its_neighboring_dynamic_spill_during_blocked_cse_undo() {
    let mut raw = new_empty_model();
    raw.set_user_array_formula(0, 2, 3, 2, 1, "={40,50}")
        .unwrap();
    raw._set("A2", "=SEQUENCE(1,3)");
    raw.evaluate();
    let mut m = UserModel::from_model(raw);
    m.range_clear_contents(&area(2, 3, 2, 1)).unwrap();
    let mut p = replay_peer(&m);
    p.set_user_input(0, 2, 4, "42").unwrap();
    m.apply_external_diffs(&p.flush_send_queue()).unwrap();
    m.pause_evaluation();
    m.undo().unwrap();
    assert_eq!(value(&m, 2, 3), "3");
    assert_eq!(value(&m, 2, 4), "42");
    assert_spill_owners(&m);
}

#[test]
fn undo_of_cse_creation_remaps_the_replaced_formula_on_the_peer() {
    let mut source = UserModel::from_model(new_empty_model());
    let mut peer = UserModel::from_model(new_empty_model());
    source.set_user_input(0, 2, 1, "=5+6").unwrap();
    peer.set_user_input(0, 1, 7, "=200").unwrap();
    source
        .apply_external_diffs(&peer.flush_send_queue())
        .unwrap();
    peer.apply_external_diffs(&source.flush_send_queue())
        .unwrap();
    source
        .set_user_array_formula(0, 2, 1, 3, 1, "={1,2,3}")
        .unwrap();
    peer.apply_external_diffs(&source.flush_send_queue())
        .unwrap();
    assert_eq!(value(&peer, 2, 3), "3");
    source.undo().unwrap();
    peer.apply_external_diffs(&source.flush_send_queue())
        .unwrap();
    assert_eq!(peer.get_cell_content(0, 2, 1).unwrap(), "=5+6");
    assert_eq!(value(&peer, 2, 1), "11");
    assert_eq!(value(&peer, 2, 3), "");
}

#[test]
fn a_peer_merge_blocks_cse_cut_replay_before_either_end_changes() {
    for undo in [false, true] {
        let mut raw = new_empty_model();
        raw.set_user_array_formula(0, 2, 1, 3, 1, "={1,2,3}")
            .unwrap();
        raw.set_user_array_formula(0, 3, 1, 3, 1, "={4,5,6}")
            .unwrap();
        raw.evaluate();
        let mut m = UserModel::from_model(raw);
        cut_cse(&mut m, (0, 5, 1));
        if !undo {
            m.undo().unwrap();
        }
        let mut p = replay_peer(&m);
        let blocker = area(if undo { 2 } else { 5 }, 1, 2, 1);
        p.merge_cells(&blocker).unwrap();
        m.apply_external_diffs(&p.flush_send_queue()).unwrap();
        let before = m.to_bytes();
        let result = if undo { m.undo() } else { m.redo() };
        assert!(result.unwrap_err().contains("CSE cut is blocked"));
        assert_eq!(m.to_bytes(), before);
        assert!(if undo { m.can_undo() } else { m.can_redo() });
    }
}

#[test]
fn blocked_historical_cse_keeps_the_entire_live_peer_array() {
    for paused in [false, true] {
        for peer_array in [None, Some(false), Some(true)] {
            let mut raw = new_empty_model();
            raw._set("A2", "scalar");
            raw.set_user_array_formula(0, 2, 2, 2, 1, "={2,3}").unwrap();
            raw.evaluate();
            let mut model = UserModel::from_model(raw);
            let mut peer = replay_peer(&model);
            model.range_clear_contents(&area(2, 1, 3, 1)).unwrap();
            peer.apply_external_diffs(&model.flush_send_queue())
                .unwrap();
            match peer_array {
                Some(true) => peer
                    .set_user_array_formula(0, 2, 1, 2, 1, "={41,42}")
                    .unwrap(),
                Some(false) => {
                    peer.set_user_input(0, 2, 3, "99").unwrap();
                    peer.set_user_input(0, 2, 1, "=SEQUENCE(1,2,41)").unwrap();
                }
                None => {}
            }
            model
                .apply_external_diffs(&peer.flush_send_queue())
                .unwrap();
            if paused {
                model.pause_evaluation();
                peer.pause_evaluation();
            }
            model.undo().unwrap();
            peer.apply_external_diffs(&model.flush_send_queue())
                .unwrap();
            for current in [&mut model, &mut peer] {
                let expected = match peer_array {
                    Some(true) => ["41", "42", ""],
                    Some(false) => ["41", "42", "99"],
                    None => ["scalar", "2", "3"],
                };
                assert_eq!(
                    [
                        value(current, 2, 1),
                        value(current, 2, 2),
                        value(current, 2, 3)
                    ],
                    expected
                );
                assert_spill_owners(current);
                current.evaluate();
                assert_eq!(
                    [
                        value(current, 2, 1),
                        value(current, 2, 2),
                        value(current, 2, 3)
                    ],
                    expected
                );
            }
        }
    }
}

#[test]
fn array_assignment_checks_its_whole_footprint_in_both_directions() {
    for old_cse in [false, true] {
        for conflict_before in [None, Some("undo"), Some("redo")] {
            let mut raw = new_empty_model();
            if old_cse {
                raw.set_user_array_formula(0, 1, 1, 1, 1, "=1").unwrap();
            } else {
                raw._set("A1", "before");
            }
            raw.evaluate();
            let mut model = UserModel::from_model(raw);
            let mut peer = replay_peer(&model);
            model
                .set_user_array_formula(0, 1, 1, 2, 1, "local text")
                .unwrap();
            peer.apply_external_diffs(&model.flush_send_queue())
                .unwrap();
            if conflict_before == Some("undo") {
                peer.set_user_input(0, 1, 2, "peer text").unwrap();
                model
                    .apply_external_diffs(&peer.flush_send_queue())
                    .unwrap();
            }

            model.undo().unwrap();
            peer.apply_external_diffs(&model.flush_send_queue())
                .unwrap();
            for current in [&model, &peer] {
                let restored = if old_cse { "1" } else { "before" };
                let expected = if conflict_before == Some("undo") {
                    ["local text", "peer text"]
                } else {
                    [restored, ""]
                };
                assert_eq!([value(current, 1, 1), value(current, 1, 2)], expected);
            }
            if conflict_before == Some("redo") {
                peer.set_user_input(0, 1, 2, "peer text").unwrap();
                model
                    .apply_external_diffs(&peer.flush_send_queue())
                    .unwrap();
            }
            model.redo().unwrap();
            peer.apply_external_diffs(&model.flush_send_queue())
                .unwrap();
            for current in [&model, &peer] {
                let expected = match conflict_before {
                    Some("undo") => ["local text", "peer text"],
                    Some("redo") => [if old_cse { "1" } else { "before" }, "peer text"],
                    _ => ["local text", "local text"],
                };
                assert_eq!([value(current, 1, 1), value(current, 1, 2)], expected);
            }
        }
    }
}

#[test]
fn incoming_cse_rewrite_checks_the_snapshot_from_the_preceding_clear() {
    let mut raw = new_empty_model();
    raw._set("C1", "7");
    raw.set_user_array_formula(0, 3, 1, 2, 1, "=C1*{1,2}")
        .unwrap();
    raw.evaluate();
    let mut model = UserModel::from_model(raw);
    let mut peer = replay_peer(&model);
    let mut control = replay_peer(&model);
    peer.range_clear_contents(&area(3, 1, 2, 1)).unwrap();
    peer.set_user_input(0, 3, 1, "keep").unwrap();
    peer.set_user_input(0, 3, 2, "peer text").unwrap();

    model.set_selected_cell(1, 3).unwrap();
    let clip = model.copy_to_clipboard().unwrap();
    model.set_selected_cell(1, 4).unwrap();
    model
        .paste_from_clipboard(0, clip.range, &clip.data, true)
        .unwrap();
    let diffs = model.flush_send_queue();
    peer.apply_external_diffs(&diffs).unwrap();
    control.apply_external_diffs(&diffs).unwrap();

    assert_eq!(
        [value(&peer, 3, 1), value(&peer, 3, 2)],
        ["keep", "peer text"]
    );
    assert_eq!([value(&control, 3, 1), value(&control, 3, 2)], ["7", "14"]);
    assert_eq!(control.get_cell_content(0, 3, 1).unwrap(), "=D1*{1,2}");
    for current in [&peer, &control] {
        assert_eq!([value(current, 1, 3), value(current, 1, 4)], ["", "7"]);
        assert_spill_owners(current);
    }
}

#[test]
fn non_formula_array_replay_uses_portable_old_text() {
    let mut model = UserModel::from_model(new_empty_model());
    let mut peer = UserModel::from_model(new_empty_model());
    peer.set_user_input(0, 1, 4, "unrelated").unwrap();
    model.set_user_input(0, 1, 1, "before").unwrap();
    peer.apply_external_diffs(&model.flush_send_queue())
        .unwrap();

    model
        .set_user_array_formula(0, 1, 1, 2, 1, "after")
        .unwrap();
    peer.apply_external_diffs(&model.flush_send_queue())
        .unwrap();
    assert_eq!(value(&peer, 1, 2), "after");
    model.undo().unwrap();
    peer.apply_external_diffs(&model.flush_send_queue())
        .unwrap();
    assert_eq!(
        [value(&peer, 1, 1), value(&peer, 1, 2), value(&peer, 1, 4)],
        ["before", "", "unrelated"]
    );
    model.redo().unwrap();
    peer.apply_external_diffs(&model.flush_send_queue())
        .unwrap();
    assert_eq!(value(&peer, 1, 2), "after");
}

#[test]
fn undo_of_bare_equals_cse_uses_the_array_parser() {
    for paused in [false, true] {
        let mut raw = new_empty_model();
        raw.set_user_array_formula(0, 1, 1, 2, 1, "={1,2}").unwrap();
        raw.evaluate();
        let mut model = UserModel::from_model(raw);
        let mut peer = replay_peer(&model);
        model.set_user_array_formula(0, 1, 1, 2, 1, "=").unwrap();
        peer.apply_external_diffs(&model.flush_send_queue())
            .unwrap();
        assert_eq!(value(&model, 1, 2), "#ERROR!");
        if paused {
            model.pause_evaluation();
            peer.pause_evaluation();
        }
        model.undo().unwrap();
        peer.apply_external_diffs(&model.flush_send_queue())
            .unwrap();
        for current in [&model, &peer] {
            assert_eq!(current.get_cell_content(0, 1, 1).unwrap(), "={1,2}");
            assert_eq!(value(current, 1, 2), "2");
            assert_spill_owners(current);
        }
        model.redo().unwrap();
        peer.apply_external_diffs(&model.flush_send_queue())
            .unwrap();
        for current in [&mut model, &mut peer] {
            current.evaluate();
            assert_eq!(value(current, 1, 2), "#ERROR!");
        }
    }
}

#[test]
fn cse_clear_preserves_a_different_formula_with_the_same_peer_index() {
    let mut source = UserModel::from_model(new_empty_model());
    let mut peer = UserModel::from_model(new_empty_model());
    peer.set_user_input(0, 1, 4, "=2").unwrap();
    source.set_user_array_formula(0, 1, 1, 2, 1, "=1").unwrap();
    peer.apply_external_diffs(&source.flush_send_queue())
        .unwrap();
    peer.set_user_array_formula(0, 1, 1, 2, 1, "=2").unwrap();
    let index = |m: &UserModel<'_>| {
        m.model
            .workbook
            .worksheet(0)
            .unwrap()
            .cell(1, 1)
            .unwrap()
            .get_formula()
    };
    assert_eq!(index(&source), index(&peer));
    source.range_clear_contents(&area(1, 1, 2, 1)).unwrap();
    peer.apply_external_diffs(&source.flush_send_queue())
        .unwrap();
    assert_eq!([value(&peer, 1, 1), value(&peer, 1, 2)], ["2", "2"]);
}

#[test]
fn array_replay_missing_portable_old_text_rejects_the_whole_payload() {
    let mut raw = new_empty_model();
    raw._set("C1", "before");
    let old = raw
        .workbook
        .worksheet(0)
        .unwrap()
        .cell(1, 3)
        .unwrap()
        .into_owned();
    let mut peer = UserModel::from_model(raw);
    let incoming = vec![
        QueueDiffs {
            r#type: DiffType::Redo,
            list: vec![cell_diff(0, "first")],
        },
        QueueDiffs {
            r#type: DiffType::Redo,
            list: vec![Diff::SetArrayValue {
                sheet: 0,
                row: 1,
                column: 3,
                width: 2,
                height: 1,
                new_value: "after".into(),
                old_values: vec![vec![Some(old), None]],
            }],
        },
    ];
    let before = peer.to_bytes();
    let error = peer
        .apply_external_diffs(&bitcode::encode(&incoming))
        .unwrap_err();
    assert!(error.contains("formula metadata"));
    assert_eq!(peer.to_bytes(), before);
}

#[test]
fn cut_replay_rejects_foreign_array_outside_the_moved_range() {
    for paused in [false, true] {
        let mut source = UserModel::from_model(new_empty_model());
        source
            .set_user_array_formula(0, 2, 1, 2, 1, "={1,2}")
            .unwrap();
        source.set_user_input(0, 2, 3, "text").unwrap();
        source.flush_send_queue();
        let mut clean = replay_peer(&source);
        let cut = |model: &mut UserModel<'_>| {
            model.set_selected_cell(2, 1).unwrap();
            model.set_selected_range(2, 1, 2, 3).unwrap();
            let clip = model.copy_to_clipboard().unwrap();
            model.set_selected_cell(5, 1).unwrap();
            model
                .paste_from_clipboard(0, clip.range, &clip.data, true)
                .unwrap();
            model.flush_send_queue();
        };
        cut(&mut source);
        cut(&mut clean);
        let mut peer = replay_peer(&source);
        let mut unblocked = replay_peer(&source);
        peer.set_user_array_formula(0, 5, 3, 2, 1, "={41,42}")
            .unwrap();
        source
            .apply_external_diffs(&peer.flush_send_queue())
            .unwrap();
        if paused {
            source.pause_evaluation();
            peer.pause_evaluation();
        }
        let before = source.to_bytes();
        let report = source.model.evaluation_report().clone();
        assert!(source.undo().unwrap_err().contains("CSE cut"));
        assert_eq!(source.to_bytes(), before);
        assert_eq!(source.model.evaluation_report(), &report);
        assert_spill_owners(&source);
        clean.undo().unwrap();
        let inverse = clean.flush_send_queue();
        let before = peer.to_bytes();
        assert!(peer
            .apply_external_diffs(&inverse)
            .unwrap_err()
            .contains("CSE cut"));
        assert_eq!(peer.to_bytes(), before);
        unblocked.apply_external_diffs(&inverse).unwrap();
        assert_eq!(value(&unblocked, 2, 3), "text");
    }
}

#[test]
fn a_retried_cut_payload_applies_its_prefix_once() {
    for paused in [false, true] {
        let mut source = UserModel::from_model(new_empty_model());
        for row in [2, 3] {
            source
                .set_user_array_formula(0, row, 1, 3, 1, "={1,2,3}")
                .unwrap();
        }
        source.set_user_input(0, 10, 1, "marker").unwrap();
        source.flush_send_queue();
        let mut peer = replay_peer(&source);
        peer.set_user_input(0, 5, 2, "block").unwrap();
        let history = bitcode::encode(&peer.history.undo_stack[0].diffs);
        let report = peer.model.evaluation_report().clone();
        if paused {
            peer.pause_evaluation();
        }
        source.insert_rows(0, 9, 1).unwrap();
        cut_cse(&mut source, (0, 5, 1));
        let packet = source.flush_send_queue();
        let before = peer.to_bytes();
        assert!(peer
            .apply_external_diffs(&packet)
            .unwrap_err()
            .contains("CSE cut"));
        assert_eq!(peer.to_bytes(), before);
        assert_eq!(peer.model.evaluation_report(), &report);
        assert_eq!(bitcode::encode(&peer.history.undo_stack[0].diffs), history);
        assert_eq!(
            bitcode::decode::<Vec<QueueDiffs>>(&peer.flush_send_queue())
                .unwrap()
                .len(),
            1
        );
        peer.set_user_input(0, 5, 2, "").unwrap();
        peer.apply_external_diffs(&packet).unwrap();
        assert_eq!(value(&peer, 10, 1), "");
        assert_eq!(value(&peer, 11, 1), "marker");
        assert_eq!(value(&peer, 12, 1), "");
        assert_eq!(peer.get_cell_content(0, 5, 1).unwrap(), "={1,2,3}");
        assert_spill_owners(&peer);
    }
}

#[test]
fn invalid_array_extent_or_shape_rejects_the_entire_payload() {
    let mut peer = UserModel::from_model(new_empty_model());
    let before = peer.to_bytes();
    for (column, snapshot, error) in [
        (
            crate::constants::LAST_COLUMN,
            vec![None, None],
            "out of bounds",
        ),
        (1, vec![None], "snapshot size"),
    ] {
        let packet = bitcode::encode(&vec![
            QueueDiffs {
                r#type: DiffType::Redo,
                list: vec![cell_diff(0, "first")],
            },
            QueueDiffs {
                r#type: DiffType::Redo,
                list: vec![Diff::SetArrayValue {
                    sheet: 0,
                    row: 1,
                    column,
                    width: 2,
                    height: 1,
                    new_value: "=1".into(),
                    old_values: vec![snapshot],
                }],
            },
        ]);
        assert!(peer
            .apply_external_diffs(&packet)
            .unwrap_err()
            .contains(error));
        assert_eq!(peer.to_bytes(), before);
    }
}

#[test]
fn array_replay_rejects_invalid_old_metadata_before_sender_changes() {
    let mut raw = new_empty_model();
    raw.set_user_array_formula(0, 2, 1, 3, 1, "={1,2,3}")
        .unwrap();
    raw.workbook
        .worksheet_mut(0)
        .unwrap()
        .set_cell_with_string(2, 4, 99, 0)
        .unwrap();
    let mut model = UserModel::from_model(raw);
    model.pause_evaluation();
    let before = model.to_bytes();
    let error = model.range_clear_contents(&area(2, 1, 4, 1)).unwrap_err();
    assert!(error.contains("metadata"));
    assert_eq!(model.to_bytes(), before);
    assert!(!model.can_undo());
    assert!(
        bitcode::decode::<Vec<QueueDiffs>>(&model.flush_send_queue())
            .unwrap()
            .is_empty()
    );
}

#[test]
fn blank_array_assignment_undo_retires_derived_spill_children() {
    for paused in [false, true] {
        let mut model = UserModel::from_model(new_empty_model());
        model.set_user_input(0, 2, 1, "=SEQUENCE(1,4)").unwrap();
        model.set_user_input(0, 2, 3, "old").unwrap();
        model.flush_send_queue();
        let mut peer = replay_peer(&model);
        model.set_user_array_formula(0, 2, 3, 2, 1, "").unwrap();
        peer.apply_external_diffs(&model.flush_send_queue())
            .unwrap();
        assert_eq!(value(&peer, 2, 4), "4");
        if paused {
            model.pause_evaluation();
            peer.pause_evaluation();
        }
        model.undo().unwrap();
        peer.apply_external_diffs(&model.flush_send_queue())
            .unwrap();
        for model in [&model, &peer] {
            assert_eq!(value(model, 2, 3), "old");
            assert_eq!(value(model, 2, 4), "");
            assert_spill_owners(model);
        }
    }
}

#[test]
fn csv_merge_undo_rejects_a_foreign_array_atomically_and_can_retry() {
    use crate::ExternalReplayError;

    for width in [1, 2] {
        for local in [false, true] {
            let mut source = UserModel::from_model(new_empty_model());
            let merged = area(1, 1, 2, 1);
            source.set_user_input(0, 1, 1, "original").unwrap();
            source.merge_cells(&merged).unwrap();
            source.flush_send_queue();
            let mut peer = replay_peer(&source);
            source.paste_csv_string(&merged, "1\t2").unwrap();
            peer.apply_external_diffs(&source.flush_send_queue())
                .unwrap();
            assert!(source.get_merged_cells(0).unwrap().is_empty());
            peer.set_user_array_formula(0, 1, 1, width, 1, "={31,32}")
                .unwrap();

            if local {
                source
                    .apply_external_diffs(&peer.flush_send_queue())
                    .unwrap();
                let before = source.to_bytes();
                assert!(source
                    .undo()
                    .unwrap_err()
                    .contains("Clipboard replay is blocked"));
                assert_eq!(source.to_bytes(), before);
                assert!(source.can_undo());
                assert!(
                    bitcode::decode::<Vec<QueueDiffs>>(&source.flush_send_queue())
                        .unwrap()
                        .is_empty()
                );
                source
                    .model
                    .range_clear_contents(&area(1, 1, width, 1))
                    .unwrap();
                source.undo().unwrap();
                assert_eq!(source.get_merged_cells(0).unwrap().len(), 1);
                assert_eq!(value(&source, 1, 1), "original");
            } else {
                source.undo().unwrap();
                assert_eq!(source.get_merged_cells(0).unwrap().len(), 1);
                let mut packet =
                    bitcode::decode::<Vec<QueueDiffs>>(&source.flush_send_queue()).unwrap();
                packet.insert(
                    0,
                    QueueDiffs {
                        r#type: DiffType::Redo,
                        list: vec![Diff::SetCellValue {
                            sheet: 0,
                            row: 1,
                            column: 26,
                            new_value: "earlier edit".into(),
                            old_value: Box::new(None),
                        }],
                    },
                );
                let packet = bitcode::encode(&packet);
                let before = peer.to_bytes();
                assert!(matches!(
                    peer.apply_external_diffs_classified(&packet),
                    Err(ExternalReplayError::RetryableConflict(_))
                ));
                assert_eq!(peer.to_bytes(), before);
                assert_eq!(value(&peer, 1, 26), "");
                peer.range_clear_contents(&area(1, 1, width, 1)).unwrap();
                peer.apply_external_diffs(&packet).unwrap();
                assert_eq!(peer.get_merged_cells(0).unwrap().len(), 1);
                assert_eq!(value(&peer, 1, 1), "original");
                assert_eq!(value(&peer, 1, 26), "earlier edit");
            }
        }
    }
}

#[test]
fn staged_local_replay_preserves_other_history_and_pending_diffs() {
    use crate::types::Color;

    for undo in [true, false] {
        let mut model = UserModel::from_model(new_empty_model());
        let merged = area(1, 1, 2, 1);
        model.pause_evaluation();
        model.set_user_input(0, 1, 1, "original").unwrap();
        model.merge_cells(&merged).unwrap();
        model.paste_csv_string(&merged, "1\t2").unwrap();
        model.set_user_input(0, 1, 26, "later edit").unwrap();
        let mut expected_queue: Vec<_> = model
            .history
            .undo_stack
            .iter()
            .map(|entry| QueueDiffs {
                r#type: DiffType::Redo,
                list: entry.diffs.clone(),
            })
            .collect();
        model.undo().unwrap();
        expected_queue.push(QueueDiffs {
            r#type: DiffType::Undo,
            list: model.history.redo_stack.last().unwrap().diffs.clone(),
        });
        if !undo {
            model.undo().unwrap();
            expected_queue.push(QueueDiffs {
                r#type: DiffType::Undo,
                list: model.history.redo_stack.last().unwrap().diffs.clone(),
            });
        }
        let older_diffs = model.history.undo_stack[0].diffs.as_ptr();
        let later_diffs = model.history.redo_stack[0].diffs.as_ptr();
        let (undo_count, redo_count) = (
            model.history.undo_stack.len(),
            model.history.redo_stack.len(),
        );

        let entry = if undo {
            model.history.undo_stack.last_mut().unwrap()
        } else {
            model.history.redo_stack.last_mut().unwrap()
        };
        // The batch passes preflight and replays cell writes before hitting
        // this invalid sheet. Undo visits the diffs in reverse.
        let bad_index = if undo { 1 } else { entry.diffs.len() };
        entry.diffs.insert(
            bad_index,
            Diff::SetSheetColor {
                index: u32::MAX,
                old_value: Color::None,
                new_value: Color::None,
            },
        );
        let rejected = bitcode::encode(&entry.diffs);
        let saved = model.to_bytes();
        let view = model.get_selected_view();
        let replay = if undo {
            UserModel::undo
        } else {
            UserModel::redo
        };
        assert_eq!(replay(&mut model).unwrap_err(), "Invalid sheet index");
        assert_eq!(model.to_bytes(), saved);
        assert_eq!(model.get_selected_view(), view);
        assert_eq!(model.history.undo_stack.len(), undo_count);
        assert_eq!(model.history.redo_stack.len(), redo_count);

        let entry = if undo {
            model.history.undo_stack.last_mut().unwrap()
        } else {
            model.history.redo_stack.last_mut().unwrap()
        };
        assert_eq!(bitcode::encode(&entry.diffs), rejected);
        entry.diffs.remove(bad_index);
        expected_queue.push(QueueDiffs {
            r#type: if undo { DiffType::Undo } else { DiffType::Redo },
            list: entry.diffs.clone(),
        });
        replay(&mut model).unwrap();
        assert_eq!(model.get_selected_view(), view);
        assert_eq!(model.history.undo_stack[0].diffs.as_ptr(), older_diffs);
        assert_eq!(model.history.redo_stack[0].diffs.as_ptr(), later_diffs);
        assert_eq!(
            model.history.undo_stack.len(),
            if undo { undo_count - 1 } else { undo_count + 1 }
        );
        assert_eq!(
            model.history.redo_stack.len(),
            if undo { redo_count + 1 } else { redo_count - 1 }
        );
        assert_eq!(model.get_merged_cells(0).unwrap().len(), usize::from(undo));
        assert_eq!(value(&model, 1, 1), if undo { "original" } else { "1" });
        assert_eq!(model.flush_send_queue(), bitcode::encode(&expected_queue));
    }
}

#[test]
fn concurrent_merge_recovers_displaced_authored_values_on_live_replicas() {
    for paused in [false, true] {
        let mut source = UserModel::from_model(new_empty_model());
        source.set_user_input(0, 2, 1, "=7*3").unwrap();
        source.set_user_input(0, 2, 2, "17").unwrap();
        source.flush_send_queue();
        let mut writer = replay_peer(&source);
        let mut observer = replay_peer(&source);
        if paused {
            source.pause_evaluation();
            writer.pause_evaluation();
            observer.pause_evaluation();
        }
        source.merge_cells(&area(2, 2, 2, 1)).unwrap();
        writer
            .set_user_array_formula(0, 2, 1, 3, 1, "={1,2,3}")
            .unwrap();
        let link = Link::External {
            target: "https://example.com/later".into(),
            tooltip: None,
        };
        writer.set_cell_link(0, 2, 1, link.clone(), None).unwrap();
        let array = writer.flush_send_queue();
        let merge = source.flush_send_queue();
        observer.apply_external_diffs(&array).unwrap();
        observer.evaluate();
        source.apply_external_diffs(&array).unwrap();
        writer.apply_external_diffs(&merge).unwrap();
        observer.apply_external_diffs(&merge).unwrap();
        for replica in [&mut source, &mut writer, &mut observer] {
            assert_eq!(replica.get_cell_content(0, 2, 1).unwrap(), "=7*3");
            assert_eq!(value(replica, 2, 2), "17");
            assert_eq!(replica.get_merged_cells(0).unwrap().len(), 1);
            assert_eq!(replica.get_cell_link(0, 2, 1).unwrap(), Some(link.clone()));
            assert!(replica.get_cell_style(0, 2, 1).unwrap().font.u);
            replica.evaluate();
            assert_eq!(value(replica, 2, 1), "21");
            assert_spill_owners(replica);
        }
    }
}

#[test]
fn standalone_merge_without_the_array_before_image_requires_resync() {
    use crate::ExternalReplayError;

    let mut source = UserModel::from_model(new_empty_model());
    source.set_user_input(0, 2, 2, "17").unwrap();
    source.flush_send_queue();
    let mut writer = replay_peer(&source);
    writer
        .set_user_array_formula(0, 2, 1, 3, 1, "={1,2,3}")
        .unwrap();
    let mut reloaded = replay_peer(&writer);
    let mut replaced = replay_peer(&writer);
    replaced
        .set_user_array_formula(0, 2, 1, 3, 1, "={1,2,3}")
        .unwrap();
    source.set_user_input(0, 1, 26, "earlier edit").unwrap();
    source.merge_cells(&area(2, 2, 2, 1)).unwrap();
    let packet = source.flush_send_queue();

    // Re-entering after reload cannot recover the original hidden value.
    for replica in [&mut reloaded, &mut replaced] {
        let before = replica.to_bytes();
        assert!(matches!(
            replica.apply_external_diffs_classified(&packet),
            Err(ExternalReplayError::ResyncRequired(message)) if message.contains("cannot recover")
        ));
        assert_eq!(replica.to_bytes(), before);
        assert_eq!(value(replica, 1, 26), "");
        assert_eq!(replica.get_cell_content(0, 2, 1).unwrap(), "={1,2,3}");
        assert_spill_owners(replica);
    }
}

#[test]
fn cse_replacement_retains_the_live_before_image_on_author_and_peer() {
    let mut merger = UserModel::from_model(new_empty_model());
    merger.set_user_input(0, 1, 1, "'42").unwrap();
    merger.flush_send_queue();
    let mut writer = replay_peer(&merger);
    let mut observer = replay_peer(&merger);
    for formula in ["={1,2}", "=DATE(2025,1,2)"] {
        writer
            .set_user_array_formula(0, 1, 1, 2, 1, formula)
            .unwrap();
        observer
            .apply_external_diffs(&writer.flush_send_queue())
            .unwrap();
        assert_eq!(observer.get_cell_content(0, 1, 1).unwrap(), formula);
    }
    merger.merge_cells(&area(1, 2, 2, 1)).unwrap();
    let packet = merger.flush_send_queue();
    let expected = merger.get_cell_style(0, 1, 1).unwrap();
    for peer in [&mut writer, &mut observer] {
        peer.apply_external_diffs(&packet).unwrap();
        assert_eq!(peer.get_cell_content(0, 1, 1).unwrap(), "'42");
        assert_eq!(peer.get_cell_style(0, 1, 1).unwrap(), expected);
        assert_spill_owners(peer);
    }
}

#[test]
fn grouped_axis_moves_preserve_the_before_images_of_moved_and_shifted_arrays() {
    use crate::ExternalReplayError;

    for rows in [true, false] {
        let at = |axis, across| if rows { (axis, across) } else { (across, axis) };
        let cell = |model: &UserModel<'_>, axis, across| {
            let (row, column) = at(axis, across);
            model.get_cell_content(0, row, column).unwrap()
        };
        let merge = |axis| {
            let (row, column) = at(axis, 2);
            area(
                row,
                column,
                if rows { 2 } else { 1 },
                if rows { 1 } else { 2 },
            )
        };
        let move_axis = |model: &mut UserModel<'_>| {
            if rows {
                model.move_rows_action(0, 2, 2, 2)
            } else {
                model.move_columns_action(0, 2, 2, 2)
            }
        };
        let mut merger = UserModel::from_model(new_empty_model());
        let (row, col) = at(2, 2);
        merger.set_user_input(0, row, col, "17").unwrap();
        let (row, col) = at(4, 8);
        merger.set_user_input(0, row, col, "29").unwrap();
        let (row, col) = at(4, 2);
        merger
            .set_user_input(0, row, col, if rows { "=H4" } else { "=D8" })
            .unwrap();
        merger.flush_send_queue();
        let mut writer = replay_peer(&merger);
        let mut observer = replay_peer(&merger);
        for axis in [2, 4] {
            let (row, col) = at(axis, 1);
            let (width, height) = if rows { (3, 1) } else { (1, 3) };
            writer
                .set_user_array_formula(0, row, col, width, height, "={10,20,30}")
                .unwrap();
        }
        observer
            .apply_external_diffs(&writer.flush_send_queue())
            .unwrap();
        let mut reloaded = replay_peer(&writer);

        move_axis(&mut merger).unwrap();
        move_axis(&mut writer).unwrap();
        move_axis(&mut reloaded).unwrap();
        observer
            .apply_external_diffs(&merger.flush_send_queue())
            .unwrap();
        merger.undo().unwrap();
        writer.undo().unwrap();
        observer
            .apply_external_diffs(&merger.flush_send_queue())
            .unwrap();
        merger.redo().unwrap();
        writer.redo().unwrap();
        observer
            .apply_external_diffs(&merger.flush_send_queue())
            .unwrap();

        merger.merge_cells(&merge(2)).unwrap();
        merger.merge_cells(&merge(4)).unwrap();
        let packet = merger.flush_send_queue();
        writer.apply_external_diffs(&packet).unwrap();
        observer.apply_external_diffs(&packet).unwrap();
        let before = reloaded.to_bytes();
        assert!(matches!(
            reloaded.apply_external_diffs_classified(&packet),
            Err(ExternalReplayError::ResyncRequired(_))
        ));
        assert_eq!(reloaded.to_bytes(), before);
        for replica in [&merger, &writer, &observer] {
            assert_eq!(cell(replica, 4, 2), "17");
            assert_eq!(cell(replica, 2, 2), if rows { "=H2" } else { "=B8" });
            let (row, col) = at(2, 2);
            assert_eq!(value(replica, row, col), "29");
            assert_spill_owners(replica);
        }
    }
}

#[test]
fn cse_before_images_survive_distant_inserts_and_rewrite_cross_sheet_references() {
    let mut merger = UserModel::from_model(new_empty_model());
    merger.new_sheet().unwrap();
    merger.set_user_input(1, 1, 1, "42").unwrap();
    merger.set_user_input(0, 2, 1, "=Sheet2!A1").unwrap();
    merger.set_user_input(0, 2, 2, "17").unwrap();
    merger.flush_send_queue();
    let mut writer = replay_peer(&merger);
    writer
        .set_user_array_formula(0, 2, 1, 3, 1, "={1,2,3}")
        .unwrap();

    merger.insert_rows(0, 100, 1).unwrap();
    merger.insert_columns(0, 100, 1).unwrap();
    merger.insert_rows(0, 1, 1).unwrap();
    merger.insert_columns(0, 1, 1).unwrap();
    merger.insert_rows(1, 1, 1).unwrap();
    writer
        .apply_external_diffs(&merger.flush_send_queue())
        .unwrap();
    merger.undo().unwrap();
    writer
        .apply_external_diffs(&merger.flush_send_queue())
        .unwrap();
    merger.redo().unwrap();
    writer
        .apply_external_diffs(&merger.flush_send_queue())
        .unwrap();
    merger.merge_cells(&area(3, 3, 2, 1)).unwrap();
    writer
        .apply_external_diffs(&merger.flush_send_queue())
        .unwrap();
    for model in [&merger, &writer] {
        assert_eq!(model.get_cell_content(0, 3, 2).unwrap(), "=Sheet2!A2");
        assert_eq!(value(model, 3, 2), "42");
        assert_eq!(value(model, 3, 3), "17");
        assert_spill_owners(model);
    }
}

#[test]
fn a_lossy_hidden_formula_delete_requires_atomic_resync_even_after_undo() {
    use crate::ExternalReplayError;

    let mut merger = UserModel::from_model(new_empty_model());
    merger.new_sheet().unwrap();
    merger.set_user_input(1, 1, 1, "42").unwrap();
    merger.set_user_input(0, 2, 1, "=Sheet2!A1").unwrap();
    merger.flush_send_queue();
    let mut writer = replay_peer(&merger);
    writer
        .set_user_array_formula(0, 2, 1, 3, 1, "={1,2,3}")
        .unwrap();
    merger.delete_rows(1, 1, 1).unwrap();
    writer
        .apply_external_diffs(&merger.flush_send_queue())
        .unwrap();
    merger.undo().unwrap();
    writer
        .apply_external_diffs(&merger.flush_send_queue())
        .unwrap();
    merger.set_user_input(0, 1, 26, "earlier edit").unwrap();
    merger.merge_cells(&area(2, 2, 2, 1)).unwrap();
    let before = writer.to_bytes();
    assert!(matches!(
        writer.apply_external_diffs_classified(&merger.flush_send_queue()),
        Err(ExternalReplayError::ResyncRequired(_))
    ));
    assert_eq!(writer.to_bytes(), before);
    assert_eq!(merger.get_cell_content(0, 2, 1).unwrap(), "=Sheet2!A1");
    assert_eq!(value(&writer, 1, 26), "");
    assert_spill_owners(&writer);
}

#[test]
fn cse_retirement_restores_the_quote_prefix_after_a_bold_edit() {
    let mut merger = UserModel::from_model(new_empty_model());
    merger.set_user_input(0, 2, 1, "'123").unwrap();
    merger.flush_send_queue();
    let mut writer = replay_peer(&merger);
    writer
        .set_user_array_formula(0, 2, 1, 3, 1, "=DATE(2025,1,2)")
        .unwrap();
    writer
        .update_range_style(&area(2, 1, 1, 1), "font.b", "true")
        .unwrap();
    merger.merge_cells(&area(2, 2, 2, 1)).unwrap();
    writer
        .apply_external_diffs(&merger.flush_send_queue())
        .unwrap();
    let style = writer.get_cell_style(0, 2, 1).unwrap();
    assert!(style.quote_prefix && style.font.b);
    assert_eq!(
        style.num_fmt,
        merger.get_cell_style(0, 2, 1).unwrap().num_fmt
    );
    assert_eq!(writer.get_cell_content(0, 2, 1).unwrap(), "'123");
}

#[test]
fn single_cell_cse_at_merge_anchor_replays_consistently_in_both_orders() {
    for (paused, move_content) in [(false, false), (true, false), (false, true), (true, true)] {
        let mut source = UserModel::from_model(new_empty_model());
        source
            .set_user_input(0, 1, if move_content { 2 } else { 1 }, "6")
            .unwrap();
        source.flush_send_queue();
        let mut peer = replay_peer(&source);
        if paused {
            source.pause_evaluation();
            peer.pause_evaluation();
        }
        source.merge_cells(&area(1, 1, 2, 1)).unwrap();
        peer.set_user_array_formula(0, 1, 1, 1, 1, "=7").unwrap();
        let merge = source.flush_send_queue();
        let array = peer.flush_send_queue();
        source.apply_external_diffs(&array).unwrap();
        peer.apply_external_diffs(&merge).unwrap();
        for replica in [&source, &peer] {
            assert_eq!(replica.get_merged_cells(0).unwrap().len(), 1);
            assert_eq!(
                replica.get_cell_content(0, 1, 1).unwrap(),
                if move_content { "6" } else { "=7" }
            );
        }
    }
}

#[test]
fn merge_and_center_preserves_a_concurrent_single_cell_array_number_format() {
    use crate::types::HorizontalAlignment;

    let mut merger = UserModel::from_model(new_empty_model());
    merger.set_user_input(0, 1, 1, "'42").unwrap();
    merger.flush_send_queue();
    let mut writer = replay_peer(&merger);
    let formula = "=DATE(2025,1,2)";
    merger.merge_cells_center(&area(1, 1, 2, 1)).unwrap();
    writer
        .set_user_array_formula(0, 1, 1, 1, 1, formula)
        .unwrap();
    let date_format = writer.get_cell_style(0, 1, 1).unwrap().num_fmt;
    merger
        .apply_external_diffs(&writer.flush_send_queue())
        .unwrap();
    writer
        .apply_external_diffs(&merger.flush_send_queue())
        .unwrap();

    for merged in [true, false, true] {
        if !merged {
            merger.undo().unwrap();
        } else if merger.can_redo() {
            merger.redo().unwrap();
        }
        writer
            .apply_external_diffs(&merger.flush_send_queue())
            .unwrap();
        for replica in [&merger, &writer] {
            let style = replica.get_cell_style(0, 1, 1).unwrap();
            assert_eq!(style.num_fmt, date_format);
            assert!(!style.quote_prefix);
            assert_eq!(
                style.alignment.unwrap_or_default().horizontal == HorizontalAlignment::Center,
                merged
            );
            assert_eq!(replica.get_cell_content(0, 1, 1).unwrap(), formula);
            assert_eq!(value(replica, 1, 1), "1/2/2025");
            assert_eq!(
                replica.get_merged_cells(0).unwrap().len(),
                usize::from(merged)
            );
        }
    }
}

#[test]
fn paused_context_packets_can_retry_after_full_queue_validation() {
    use crate::{
        types::{DateSystem, IterativeCalculation},
        ExternalReplayError,
    };

    for context in [
        Diff::SetDateSystem {
            old_value: DateSystem::IronCalc,
            new_value: DateSystem::Excel1904,
        },
        Diff::SetLocale {
            old_value: "en".into(),
            new_value: "es".into(),
        },
        Diff::SetTimezone {
            old_value: "UTC".into(),
            new_value: "America/New_York".into(),
        },
    ] {
        let mut model = UserModel::from_model(new_empty_model());
        model.pause_evaluation();
        let saved = model.to_bytes();
        let mut queue = vec![
            QueueDiffs {
                r#type: DiffType::Redo,
                list: vec![cell_diff(0, "prefix")],
            },
            QueueDiffs {
                r#type: DiffType::Redo,
                list: vec![context.clone()],
            },
        ];
        for invalid in [
            Diff::SetLocale {
                old_value: "en".into(),
                new_value: "invalid-locale".into(),
            },
            Diff::SetIterativeCalculation {
                old_value: IterativeCalculation::default(),
                new_value: IterativeCalculation {
                    enabled: true,
                    maximum_iterations: 0,
                    maximum_change: 0.0,
                },
            },
            Diff::RangeClearContents {
                sheet: 0,
                row: 1,
                column: 1,
                width: 2,
                height: 1,
                old_value: vec![],
            },
        ] {
            queue.push(QueueDiffs {
                r#type: DiffType::Redo,
                list: vec![invalid],
            });
            assert!(matches!(
                model.apply_external_diffs_classified(&bitcode::encode(&queue)),
                Err(ExternalReplayError::ResyncRequired(_))
            ));
            queue.pop();
            assert_eq!(model.to_bytes(), saved);
        }
        let packet = bitcode::encode(&queue);
        assert!(matches!(
            model.apply_external_diffs_classified(&packet),
            Err(ExternalReplayError::RetryableConflict(message)) if message.contains("paused")
        ));
        assert_eq!(model.to_bytes(), saved);
        model.resume_evaluation();
        model.apply_external_diffs_classified(&packet).unwrap();
        assert_eq!(value(&model, 1, 1), "prefix");
        match context {
            Diff::SetDateSystem { new_value, .. } => assert_eq!(model.get_date_system(), new_value),
            Diff::SetLocale { new_value, .. } => assert_eq!(model.get_locale(), new_value),
            Diff::SetTimezone { new_value, .. } => assert_eq!(model.get_timezone(), new_value),
            _ => unreachable!(),
        }
    }
}

#[test]
fn concurrent_standalone_merge_wins_over_cse_on_both_replicas() {
    for (paused, move_content) in [(false, false), (true, false), (false, true), (true, true)] {
        let mut source = UserModel::from_model(new_empty_model());
        if move_content {
            source.set_user_input(0, 2, 3, "17").unwrap();
            source.flush_send_queue();
        }
        let mut peer = replay_peer(&source);
        if paused {
            source.pause_evaluation();
            peer.pause_evaluation();
        }
        source.merge_cells(&area(2, 2, 2, 1)).unwrap();
        let (width, formula) = if move_content {
            (4, "={1,2,3,4}")
        } else {
            (3, "={1,2,3}")
        };
        peer.set_user_array_formula(0, 2, 1, width, 1, formula)
            .unwrap();
        let merge = source.flush_send_queue();
        let array = peer.flush_send_queue();
        peer.apply_external_diffs(&merge).unwrap();
        source.apply_external_diffs(&array).unwrap();

        for _ in 0..2 {
            assert_eq!(source.get_merged_cells(0), peer.get_merged_cells(0));
            assert_eq!(peer.get_merged_cells(0).unwrap().len(), 1);
            for model in [&source, &peer] {
                assert_eq!(model.get_cell_content(0, 2, 1).unwrap(), "");
                assert_eq!(value(model, 2, 2), if move_content { "17" } else { "" });
                assert_eq!(value(model, 2, 3), "");
                assert_eq!(value(model, 2, 4), "");
                assert_spill_owners(model);
            }
            source.evaluate();
            peer.evaluate();
        }
    }
}

#[test]
fn standalone_merge_restored_by_undo_or_redo_wins_over_a_peer_array() {
    for undo in [false, true] {
        let mut source = UserModel::from_model(new_empty_model());
        let merge = area(2, 2, 2, 1);
        source.merge_cells(&merge).unwrap();
        if undo {
            source.unmerge_cells(&merge).unwrap();
        } else {
            source.undo().unwrap();
        }
        source.flush_send_queue();
        let mut peer = replay_peer(&source);
        source.pause_evaluation();
        peer.pause_evaluation();
        peer.set_user_array_formula(0, 2, 1, 3, 1, "={1,2,3}")
            .unwrap();
        source
            .apply_external_diffs(&peer.flush_send_queue())
            .unwrap();

        if undo {
            source.undo().unwrap();
        } else {
            source.redo().unwrap();
        }
        peer.apply_external_diffs(&source.flush_send_queue())
            .unwrap();
        for model in [&mut source, &mut peer] {
            assert_eq!(model.get_merged_cells(0).unwrap().len(), 1);
            assert_eq!(model.get_cell_content(0, 2, 1).unwrap(), "");
            assert_spill_owners(model);
            model.evaluate();
            assert_eq!(value(model, 2, 3), "");
        }
    }
}

#[test]
fn a_rejected_standalone_merge_leaves_the_cse_array_in_place() {
    let mut source = UserModel::from_model(new_empty_model());
    let mut peer = replay_peer(&source);
    source.merge_cells(&area(2, 2, 3, 1)).unwrap();
    peer.merge_cells(&area(2, 4, 2, 1)).unwrap();
    peer.set_user_array_formula(0, 2, 1, 3, 1, "={1,2,3}")
        .unwrap();
    let before = peer.to_bytes();
    peer.apply_external_diffs(&source.flush_send_queue())
        .unwrap();
    assert_eq!(peer.to_bytes(), before);
    assert_eq!(value(&peer, 2, 3), "3");
    assert_spill_owners(&peer);
}

#[test]
fn peer_merge_blocks_forward_array_assignment_without_partial_error() {
    let mut model = UserModel::from_model(new_empty_model());
    model
        .set_user_array_formula(0, 2, 1, 3, 1, "={1,2,3}")
        .unwrap();
    model.undo().unwrap();
    model.flush_send_queue();
    let mut peer = replay_peer(&model);
    peer.merge_cells(&area(2, 2, 2, 1)).unwrap();
    model
        .apply_external_diffs(&peer.flush_send_queue())
        .unwrap();
    let before = model.to_bytes();
    model.redo().unwrap();
    peer.apply_external_diffs(&model.flush_send_queue())
        .unwrap();
    assert_eq!(model.to_bytes(), before);
    assert_eq!(peer.to_bytes(), before);
}

#[test]
fn cse_cut_can_redo_onto_repaired_legacy_target() {
    for legacy in [None, Some("")] {
        let mut raw = new_empty_model();
        raw.set_user_array_formula(0, 2, 1, 3, 1, "={1,2,3}")
            .unwrap();
        raw.set_user_array_formula(0, 3, 1, 3, 1, "={4,5,6}")
            .unwrap();
        raw.set_user_array_formula(0, 5, 1, 3, 1, "={7,8,9}")
            .unwrap();
        if let Some(text) = legacy {
            let index = raw.workbook.shared_strings.len() as i32;
            raw.workbook.shared_strings.push(text.into());
            for column in [2, 3] {
                raw.workbook
                    .worksheet_mut(0)
                    .unwrap()
                    .set_cell_with_string(5, column, index, 0)
                    .unwrap();
            }
        } else {
            for column in [2, 3] {
                raw.workbook
                    .worksheet_mut(0)
                    .unwrap()
                    .sheet_data
                    .remove_cell(5, column);
            }
        }
        let mut source = UserModel::from_model(raw);
        source.pause_evaluation();
        cut_cse(&mut source, (0, 5, 1));
        source.flush_send_queue();
        let mut peer = replay_peer(&source);
        peer.pause_evaluation();
        source.undo().unwrap();
        peer.apply_external_diffs(&source.flush_send_queue())
            .unwrap();
        assert_spill_owners(&source);
        assert_spill_owners(&peer);
        source.redo().unwrap();
        peer.apply_external_diffs(&source.flush_send_queue())
            .unwrap();
        for model in [&mut source, &mut peer] {
            model.evaluate();
            assert_eq!(value(model, 5, 3), "3");
            assert_eq!(value(model, 6, 3), "6");
            assert_spill_owners(model);
        }
    }
}

#[test]
fn cse_undo_restores_both_the_formula_and_literal_snapshot_child() {
    let mut raw = new_empty_model();
    raw.set_user_array_formula(0, 2, 1, 3, 1, "={1,2,3}")
        .unwrap();
    let index = raw.workbook.shared_strings.len() as i32;
    raw.workbook.shared_strings.push("literal".into());
    raw.workbook
        .worksheet_mut(0)
        .unwrap()
        .set_cell_with_string(2, 2, index, 0)
        .unwrap();
    let mut source = UserModel::from_model(raw);
    source.pause_evaluation();
    source.range_clear_contents(&area(2, 1, 3, 1)).unwrap();
    let mut peer = replay_peer(&source);
    peer.pause_evaluation();
    source.flush_send_queue();
    source.undo().unwrap();
    peer.apply_external_diffs(&source.flush_send_queue())
        .unwrap();
    for model in [&mut source, &mut peer] {
        assert_eq!(model.get_cell_content(0, 2, 1).unwrap(), "={1,2,3}");
        assert_eq!(value(model, 2, 1), "#SPILL!");
        assert_eq!(value(model, 2, 2), "literal");
        model.evaluate();
        assert_eq!(value(model, 2, 1), "#SPILL!");
        assert_eq!(value(model, 2, 2), "literal");
        assert_spill_owners(model);
    }
    source.redo().unwrap();
    peer.apply_external_diffs(&source.flush_send_queue())
        .unwrap();
    for model in [&source, &peer] {
        assert_eq!(value(model, 2, 1), "");
        assert_eq!(value(model, 2, 2), "");
    }
}

#[test]
fn merge_only_replay_retires_a_conflicting_array_with_missing_children() {
    let mut source = UserModel::from_model(new_empty_model());
    source.merge_cells(&area(2, 2, 2, 1)).unwrap();
    source.unmerge_cells(&area(2, 2, 2, 1)).unwrap();
    source.flush_send_queue();
    let mut peer = replay_peer(&source);
    peer.set_user_array_formula(0, 2, 1, 3, 1, "={1,2,3}")
        .unwrap();
    source
        .apply_external_diffs(&peer.flush_send_queue())
        .unwrap();
    let ws = peer.model.workbook.worksheet_mut(0).unwrap();
    ws.sheet_data.remove_cell(2, 2);
    ws.sheet_data.remove_cell(2, 3);
    source.pause_evaluation();
    peer.pause_evaluation();
    source.undo().unwrap();
    peer.apply_external_diffs(&source.flush_send_queue())
        .unwrap();
    for model in [&mut source, &mut peer] {
        assert_eq!(model.get_cell_content(0, 2, 1).unwrap(), "");
        assert_eq!(model.get_merged_cells(0).unwrap().len(), 1);
        model.evaluate();
        assert_eq!(value(model, 2, 2), "");
        assert_spill_owners(model);
    }
}

#[test]
fn cut_undo_accepts_a_dependent_array_rewritten_by_the_cut() {
    for paused in [false, true] {
        let mut source = UserModel::from_model(new_empty_model());
        source
            .set_user_array_formula(0, 2, 1, 3, 1, "={1,2,3}")
            .unwrap();
        source
            .set_user_array_formula(0, 2, 5, 3, 1, "=A2:C2*2")
            .unwrap();
        source.flush_send_queue();
        let mut peer = replay_peer(&source);
        for model in [&mut source, &mut peer] {
            if paused {
                model.pause_evaluation();
            }
        }
        source.set_selected_cell(2, 1).unwrap();
        source.set_selected_range(2, 1, 2, 3).unwrap();
        let clip = source.copy_to_clipboard().unwrap();
        source.set_selected_cell(5, 1).unwrap();
        source
            .paste_from_clipboard(0, clip.range, &clip.data, true)
            .unwrap();
        peer.apply_external_diffs(&source.flush_send_queue())
            .unwrap();
        source.undo().unwrap();
        peer.apply_external_diffs(&source.flush_send_queue())
            .unwrap();
        for model in [&source, &peer] {
            assert_eq!(model.get_cell_content(0, 2, 1).unwrap(), "={1,2,3}");
            assert_eq!(model.get_cell_content(0, 2, 5).unwrap(), "=A2:C2*2");
        }
        source.redo().unwrap();
        peer.apply_external_diffs(&source.flush_send_queue())
            .unwrap();
        for model in [&source, &peer] {
            assert_eq!(model.get_cell_content(0, 2, 5).unwrap(), "=A5:C5*2");
            assert_spill_owners(model);
        }

        peer.set_user_array_formula(0, 2, 5, 3, 1, "=A5:C5*3")
            .unwrap();
        source
            .apply_external_diffs(&peer.flush_send_queue())
            .unwrap();
        let before = source.to_bytes();
        assert!(source.undo().unwrap_err().contains("CSE cut is blocked"));
        assert_eq!(source.to_bytes(), before);
        assert!(!source.can_redo());
    }
}

#[test]
fn merge_changing_clipboard_replay_rejects_the_entire_packet_and_retries() {
    let link = Link::External {
        target: "https://example.com/source".into(),
        tooltip: None,
    };
    for (destination_sheet, cut) in [(0, true), (1, true), (0, false)] {
        let mut source = UserModel::from_model(new_empty_model());
        source.new_sheet().unwrap();
        source.set_user_input(0, 1, 1, "source").unwrap();
        source.set_user_input(0, 10, 1, "prefix").unwrap();
        source.set_cell_link(0, 1, 1, link.clone(), None).unwrap();
        source
            .update_range_style(&area(1, 1, 1, 1), "font.b", "true")
            .unwrap();
        source.merge_cells(&area(1, 1, 2, 1)).unwrap();
        source
            .set_user_input(destination_sheet, 1, 4, "old destination")
            .unwrap();
        source.flush_send_queue();
        let mut peer = replay_peer(&source);
        peer.set_user_array_formula(destination_sheet, 1, 5, 2, 1, "={7,8}")
            .unwrap();

        source.insert_rows(0, 9, 1).unwrap();
        source.set_selected_sheet(0).unwrap();
        source.set_selected_cell(1, 1).unwrap();
        source.set_selected_range(1, 1, 1, 2).unwrap();
        let clip = source.copy_to_clipboard().unwrap();
        source.set_selected_sheet(destination_sheet).unwrap();
        source.set_selected_cell(1, 4).unwrap();
        source
            .paste_from_clipboard(0, clip.range, &clip.data, cut)
            .unwrap();
        let packet = source.flush_send_queue();

        let before = peer.to_bytes();
        let history = peer.history.undo_stack.len();
        let pending = bitcode::encode(&peer.history.undo_stack.last().unwrap().diffs);
        assert!(peer
            .apply_external_diffs(&packet)
            .unwrap_err()
            .contains("Clipboard replay is blocked"));
        assert_eq!(peer.to_bytes(), before);
        assert_eq!(peer.history.undo_stack.len(), history);
        let queued = bitcode::decode::<Vec<QueueDiffs>>(&peer.flush_send_queue()).unwrap();
        assert_eq!(queued.len(), 1);
        assert_eq!(bitcode::encode(&queued[0].list), pending);

        let mut blocker = area(1, 5, 2, 1);
        blocker.sheet = destination_sheet;
        peer.range_clear_contents(&blocker).unwrap();
        peer.apply_external_diffs(&packet).unwrap();
        assert_eq!(value(&peer, 10, 1), "");
        assert_eq!(value(&peer, 11, 1), "prefix");
        assert_eq!(value(&peer, 12, 1), "");
        assert_eq!(value(&peer, 1, 1), if cut { "" } else { "source" });
        assert_eq!(
            peer.get_cell_link(0, 1, 1).unwrap(),
            (!cut).then(|| link.clone())
        );
        assert_eq!(
            peer.get_cell_content(destination_sheet, 1, 4).unwrap(),
            "source"
        );
        assert_eq!(
            peer.get_cell_link(destination_sheet, 1, 4).unwrap(),
            Some(link.clone())
        );
        assert!(peer.get_cell_style(destination_sheet, 1, 4).unwrap().font.b);
        assert!(peer
            .get_merged_cells(destination_sheet)
            .unwrap()
            .iter()
            .any(|merge| merge.column == 4 && merge.width == 2));
        assert_eq!(
            peer.get_merged_cells(0)
                .unwrap()
                .iter()
                .any(|merge| merge.column == 1),
            !cut
        );

        if cut {
            source.undo().unwrap();
            source.flush_send_queue();
            let mut other = replay_peer(&source);
            other
                .set_user_array_formula(destination_sheet, 1, 5, 2, 1, "={7,8}")
                .unwrap();
            source
                .apply_external_diffs(&other.flush_send_queue())
                .unwrap();
            let before = source.to_bytes();
            assert!(source
                .redo()
                .unwrap_err()
                .contains("Clipboard replay is blocked"));
            assert_eq!(source.to_bytes(), before);
            assert!(source.can_redo());
            assert_eq!(
                source.flush_send_queue(),
                bitcode::encode(&Vec::<QueueDiffs>::new())
            );
        }
    }
}

#[test]
fn cse_cut_undo_restores_the_destination_merge_and_rejects_a_replacement_array() {
    for paused in [false, true] {
        let mut source = UserModel::from_model(new_empty_model());
        source
            .set_user_array_formula(0, 1, 1, 2, 1, "={1,2}")
            .unwrap();
        source.set_user_input(0, 1, 4, "original").unwrap();
        source.merge_cells(&area(1, 4, 2, 1)).unwrap();
        let original_merges = source.get_merged_cells(0).unwrap().to_vec();
        source.flush_send_queue();
        let mut peer = replay_peer(&source);
        if paused {
            source.pause_evaluation();
            peer.pause_evaluation();
        }
        source.set_selected_cell(1, 1).unwrap();
        source.set_selected_range(1, 1, 1, 2).unwrap();
        let clip = source.copy_to_clipboard().unwrap();
        source.set_selected_cell(1, 4).unwrap();
        source
            .paste_from_clipboard(0, clip.range, &clip.data, true)
            .unwrap();
        peer.apply_external_diffs(&source.flush_send_queue())
            .unwrap();
        source.undo().unwrap();
        let inverse = source.flush_send_queue();
        peer.apply_external_diffs(&inverse).unwrap();
        for model in [&source, &peer] {
            assert_eq!(model.get_cell_content(0, 1, 1).unwrap(), "={1,2}");
            assert_eq!(value(model, 1, 4), "original");
            assert_eq!(model.get_merged_cells(0).unwrap(), original_merges);
            assert_spill_owners(model);
        }
        source.redo().unwrap();
        peer.apply_external_diffs(&source.flush_send_queue())
            .unwrap();
        for model in [&source, &peer] {
            assert_eq!(model.get_cell_content(0, 1, 1).unwrap(), "");
            assert_eq!(model.get_cell_content(0, 1, 4).unwrap(), "={1,2}");
            assert!(model.get_merged_cells(0).unwrap().is_empty());
        }

        peer.set_user_array_formula(0, 1, 4, 2, 1, "={3,4}")
            .unwrap();
        source
            .apply_external_diffs(&peer.flush_send_queue())
            .unwrap();
        let peer_before = peer.to_bytes();
        assert!(peer
            .apply_external_diffs(&inverse)
            .unwrap_err()
            .contains("CSE cut is blocked"));
        assert_eq!(peer.to_bytes(), peer_before);
        let source_before = source.to_bytes();
        assert!(source.undo().unwrap_err().contains("CSE cut is blocked"));
        assert_eq!(source.to_bytes(), source_before);
        assert!(source.can_undo());
        assert!(!source.can_redo());
        assert_eq!(
            source.flush_send_queue(),
            bitcode::encode(&Vec::<QueueDiffs>::new())
        );
    }
}

#[test]
fn unrelated_unmerge_does_not_resurrect_a_stale_merge() {
    let mut source = UserModel::from_model(new_empty_model());
    let unrelated = area(2, 5, 3, 1);
    let changed = area(2, 1, 3, 1);
    source.merge_cells(&unrelated).unwrap();
    source.merge_cells(&changed).unwrap();
    source.flush_send_queue();
    let mut peer = replay_peer(&source);
    peer.unmerge_cells(&unrelated).unwrap();
    peer.set_user_array_formula(0, 2, 5, 3, 1, "={1,2,3}")
        .unwrap();
    peer.merge_cells(&area(5, 1, 2, 1)).unwrap();
    source.unmerge_cells(&changed).unwrap();
    peer.apply_external_diffs(&source.flush_send_queue())
        .unwrap();
    assert_eq!(peer.get_cell_content(0, 2, 5).unwrap(), "={1,2,3}");
    let merged = peer.get_merged_cells(0).unwrap();
    assert_eq!(merged.len(), 1);
    assert_eq!(merged[0].row, 5);
}

#[test]
fn rejecting_a_merge_preserves_its_cells_and_skips_generated_formatting() {
    let mut source = UserModel::from_model(new_empty_model());
    source.set_user_array_formula(0, 2, 2, 1, 1, "=1").unwrap();
    source.flush_send_queue();
    let mut peer = replay_peer(&source);
    peer.set_user_input(0, 2, 1, "peer").unwrap();
    source.merge_cells_center(&area(2, 1, 2, 1)).unwrap();
    source
        .update_range_style(&area(2, 3, 1, 1), "font.b", "true")
        .unwrap();
    peer.apply_external_diffs(&source.flush_send_queue())
        .unwrap();
    assert!(peer.get_merged_cells(0).unwrap().is_empty());
    assert_eq!(peer.get_cell_content(0, 2, 2).unwrap(), "=1");
    assert_eq!(value(&peer, 2, 1), "peer");
    assert_eq!(peer.get_cell_style(0, 2, 1).unwrap().alignment, None);
    assert!(peer.get_cell_style(0, 2, 3).unwrap().font.b);
}

#[test]
fn malformed_clear_snapshots_are_rejected_before_the_queue_prefix() {
    let mut peer = UserModel::from_model(new_empty_model());
    let before = peer.to_bytes();
    for malformed in [
        Diff::RangeClearContents {
            sheet: 0,
            row: 2,
            column: 1,
            width: 2,
            height: 1,
            old_value: vec![vec![None]],
        },
        Diff::RangeClearAll {
            sheet: 0,
            row: 2,
            column: 1,
            width: 2,
            height: 1,
            old_value: vec![vec![None; 2]],
            old_style: Vec::new(),
        },
    ] {
        let payload = bitcode::encode(&vec![
            QueueDiffs {
                r#type: DiffType::Redo,
                list: vec![cell_diff(0, "first")],
            },
            QueueDiffs {
                r#type: DiffType::Undo,
                list: vec![malformed],
            },
        ]);
        assert!(peer
            .apply_external_diffs(&payload)
            .unwrap_err()
            .contains("snapshot size"));
        assert_eq!(peer.to_bytes(), before);
    }
}

#[test]
fn cse_evaluation_rebuilds_its_merge_index_for_each_calculation() {
    use crate::types::MergedCell;

    let mut model = new_empty_model();
    for row in [2, 4, 6] {
        model
            .set_user_array_formula(0, row, 1, 3, 1, "={1,2,3}")
            .unwrap();
    }
    model.workbook.worksheets[0].merged_cells = vec![
        MergedCell {
            row: 1,
            column: 1,
            width: 1,
            height: 2,
        },
        MergedCell {
            row: 4,
            column: 2,
            width: 2,
            height: 1,
        },
    ];
    model.calculate().check().unwrap();
    assert_eq!(model._get_text("A2"), "#SPILL!");
    assert_eq!(model._get_text("A4"), "#SPILL!");
    assert_eq!(model._get_text("C6"), "3");

    model.workbook.worksheets[0].merged_cells = vec![MergedCell {
        row: 6,
        column: 2,
        width: 2,
        height: 1,
    }];
    model.calculate().check().unwrap();
    assert_eq!(model._get_text("C2"), "3");
    assert_eq!(model._get_text("C4"), "3");
    assert_eq!(model._get_text("A6"), "#SPILL!");
    assert_eq!(model._get_text("C6"), "");
}

#[test]
fn cse_recovery_keeps_spill_children_written_during_its_evaluation() {
    for formula in ["=SEQUENCE(1,3,B2*10)", "=SUM(B2)*10", "=B2/0"] {
        let mut raw = new_empty_model();
        raw._set("A1", "=SEQUENCE(2,1,A3)");
        raw._set("B2", "=SEQUENCE(2)");
        raw.set_user_array_formula(0, 3, 1, 3, 1, formula).unwrap();
        raw.workbook.worksheets[0]
            .set_cell_with_number(3, 3, 99.0, 0)
            .unwrap();
        let mut model = UserModel::from_model(raw);
        model.pause_evaluation();
        model.range_clear_contents(&area(3, 1, 3, 1)).unwrap();
        model.undo().unwrap();
        assert_eq!(value(&model, 3, 1), "#SPILL!");
        assert_eq!(value(&model, 3, 2), "");
        assert_eq!(value(&model, 3, 3), "99");
        model.set_user_input(0, 3, 3, "").unwrap();
        model.evaluate();
        assert_eq!(value(&model, 3, 1), "#SPILL!", "{formula}");
        assert_eq!(model.get_cell_content(0, 3, 1).unwrap(), formula);
        assert_eq!(value(&model, 3, 2), "2", "{formula}");
        assert!(
            matches!(
                model.model.workbook.worksheets[0].cell(3, 2).as_deref(),
                Some(Cell::SpillCell { a: (2, 2), .. })
            ),
            "{formula}"
        );
    }
}

#[test]
fn ordinary_overwrite_and_clear_can_repair_dangling_indexes() {
    let mut raw = new_empty_model();
    let ws = raw.workbook.worksheet_mut(0).unwrap();
    ws.set_cell_with_formula(2, 1, 99, 0).unwrap();
    ws.set_cell_with_string(2, 2, 99, 0).unwrap();
    let mut source = UserModel::from_model(raw);
    source.pause_evaluation();
    source.set_user_input(0, 2, 1, "replacement").unwrap();
    source.range_clear_contents(&area(2, 2, 1, 1)).unwrap();
    source.undo().unwrap();
    assert_eq!(value(&source, 2, 1), "replacement");
    assert_eq!(value(&source, 2, 2), "");
    source.undo().unwrap();
    source.evaluate();
    assert_eq!(value(&source, 2, 1), "");
}

#[test]
fn overwrite_captures_dangling_indexes_before_interning_the_replacement() {
    for formula in [false, true] {
        let mut raw = new_empty_model();
        let mut style = raw.get_style_for_cell(0, 1, 1).unwrap();
        style.font.b = true;
        raw.set_cell_style(0, 1, 1, &style).unwrap();
        let string_index = raw.workbook.shared_strings.len() as i32;
        let ws = raw.workbook.worksheet_mut(0).unwrap();
        let style_index = ws.get_style(1, 1);
        if formula {
            ws.set_cell_with_formula(1, 1, ws.shared_formulas.len() as i32, style_index)
                .unwrap();
        } else {
            ws.set_cell_with_string(1, 1, string_index, style_index)
                .unwrap();
        }
        let mut source = UserModel::from_model(raw);
        let mut peer = replay_peer(&source);
        source.pause_evaluation();
        peer.pause_evaluation();
        let replacement = if formula { "=41+1" } else { "replacement" };
        source.set_user_input(0, 1, 1, replacement).unwrap();
        peer.apply_external_diffs(&source.flush_send_queue())
            .unwrap();
        source.undo().unwrap();
        peer.apply_external_diffs(&source.flush_send_queue())
            .unwrap();
        for model in [&source, &peer] {
            assert_eq!(model.get_cell_content(0, 1, 1).unwrap(), "");
            assert!(model.get_cell_style(0, 1, 1).unwrap().font.b);
        }
    }
}

#[test]
fn paste_and_autofill_remember_dangling_indexes_across_multiple_writes() {
    let mut raw = new_empty_model();
    let missing = raw.workbook.shared_strings.len() as i32;
    raw.workbook.worksheets[0]
        .set_cell_with_string(1, 2, missing, 0)
        .unwrap();
    let mut model = UserModel::from_model(raw);
    model.pause_evaluation();
    model
        .paste_csv_string(&area(1, 1, 2, 1), "first\tsecond")
        .unwrap();
    model.undo().unwrap();
    assert_eq!(value(&model, 1, 2), "");

    // Clipboard data can come from another workbook and intern new text.
    let mut clipboard = UserModel::from_model(new_empty_model());
    clipboard.set_user_input(0, 1, 1, "new text").unwrap();
    let clip = clipboard.copy_to_clipboard().unwrap();
    let mut raw = new_empty_model();
    let missing = raw.workbook.shared_strings.len() as i32;
    raw.workbook.worksheets[0]
        .set_cell_with_string(1, 2, missing, 0)
        .unwrap();
    let mut model = UserModel::from_model(raw);
    model.set_selected_cell(1, 2).unwrap();
    model
        .paste_from_clipboard(0, clip.range, &clip.data, false)
        .unwrap();
    model.undo().unwrap();
    assert_eq!(value(&model, 1, 2), "");

    let mut raw = new_empty_model();
    raw._set("A1", "Monday");
    raw._set("A2", "Tuesday");
    let missing = raw.workbook.shared_strings.len() as i32;
    raw.workbook.worksheets[0]
        .set_cell_with_string(4, 1, missing, 0)
        .unwrap();
    let mut model = UserModel::from_model(raw);
    model.pause_evaluation();
    model.auto_fill_rows(&area(1, 1, 1, 2), 4).unwrap();
    assert_eq!(value(&model, 3, 1), "Wednesday");
    assert_eq!(value(&model, 4, 1), "Thursday");
    model.undo().unwrap();
    assert_eq!(value(&model, 4, 1), "");
}

#[test]
fn cse_cut_rejects_a_dangling_snapshot_even_if_the_stage_interns_that_index() {
    let mut clipboard = UserModel::from_model(new_empty_model());
    clipboard
        .set_user_array_formula(0, 1, 1, 2, 1, "={1,2}")
        .unwrap();
    clipboard.set_user_input(0, 1, 3, "new text").unwrap();
    clipboard.set_selected_range(1, 1, 1, 3).unwrap();
    let clip = clipboard.copy_to_clipboard().unwrap();

    let mut raw = new_empty_model();
    raw.set_user_array_formula(0, 1, 1, 2, 1, "={1,2}").unwrap();
    raw.evaluate_headless();
    let missing = raw.workbook.shared_strings.len() as i32;
    raw.workbook.worksheets[0]
        .set_cell_with_string(1, 3, missing, 0)
        .unwrap();
    let mut model = UserModel::from_model(raw);
    model.pause_evaluation();
    model.set_selected_cell(4, 1).unwrap();
    let before = model.to_bytes();
    let error = model
        .paste_from_clipboard(0, clip.range, &clip.data, true)
        .unwrap_err();
    assert!(error.contains("missing formula or string"), "{error}");
    assert_eq!(model.to_bytes(), before);
    assert!(!model.can_undo());
    assert_eq!(
        model.flush_send_queue(),
        bitcode::encode(&Vec::<QueueDiffs>::new())
    );
}

#[test]
fn hyperlink_replay_preserves_the_requested_target_with_empty_and_url_labels() {
    let target = Link::Internal {
        location: "Sheet1!B2".into(),
        tooltip: None,
    };
    let different = Link::Internal {
        location: "Sheet1!C3".into(),
        tooltip: None,
    };
    for (damaged, label, previous) in [
        (true, "", None),
        (false, "", Some(target.clone())),
        (false, "", Some(different)),
        (false, "https://example.com/label", None),
    ] {
        let mut raw = new_empty_model();
        if damaged {
            let missing = raw.workbook.shared_strings.len() as i32;
            raw.workbook.worksheets[0]
                .set_cell_with_string(1, 1, missing, 0)
                .unwrap();
        } else {
            raw._set("A1", "old label");
        }
        if let Some(link) = &previous {
            raw.set_cell_link(0, 1, 1, link.clone()).unwrap();
        }
        let mut source = UserModel::from_model(raw);
        let mut peer = replay_peer(&source);
        source.pause_evaluation();
        peer.pause_evaluation();
        source
            .set_cell_link(0, 1, 1, target.clone(), Some(label))
            .unwrap();
        peer.apply_external_diffs(&source.flush_send_queue())
            .unwrap();
        for model in [&source, &peer] {
            assert_eq!(model.get_cell_link(0, 1, 1).unwrap(), Some(target.clone()));
            assert_eq!(value(model, 1, 1), label);
        }
        source
            .set_cell_link(0, 1, 1, target.clone(), Some(label))
            .unwrap();
        assert_eq!(
            source.flush_send_queue(),
            bitcode::encode(&Vec::<QueueDiffs>::new())
        );

        source.undo().unwrap();
        peer.apply_external_diffs(&source.flush_send_queue())
            .unwrap();
        for model in [&source, &peer] {
            assert_eq!(model.get_cell_link(0, 1, 1).unwrap(), previous);
            assert_eq!(value(model, 1, 1), if damaged { "" } else { "old label" });
            assert!(!model.get_cell_style(0, 1, 1).unwrap().font.u);
        }
        source.redo().unwrap();
        peer.apply_external_diffs(&source.flush_send_queue())
            .unwrap();
        for model in [&source, &peer] {
            assert_eq!(model.get_cell_link(0, 1, 1).unwrap(), Some(target.clone()));
            assert_eq!(value(model, 1, 1), label);
        }
    }
}

#[test]
fn blocked_literal_recovery_leaves_history_pending_and_rejects_the_queue_prefix() {
    let mut raw = new_empty_model();
    raw.set_user_array_formula(0, 2, 1, 3, 1, "={1,2,3}")
        .unwrap();
    let index = raw.workbook.shared_strings.len() as i32;
    raw.workbook.shared_strings.push("literal".into());
    raw.workbook.worksheets[0]
        .set_cell_with_string(2, 2, index, 0)
        .unwrap();
    let mut source = UserModel::from_model(raw);
    source.pause_evaluation();
    source.range_clear_contents(&area(2, 1, 3, 1)).unwrap();
    source.flush_send_queue();
    let mut peer = replay_peer(&source);
    let mut blocked_local = replay_peer(&source);
    // Give this second model the same clear in its local history.
    source.undo().unwrap();
    blocked_local
        .apply_external_diffs(&source.flush_send_queue())
        .unwrap();
    blocked_local
        .range_clear_contents(&area(2, 1, 3, 1))
        .unwrap();
    blocked_local.flush_send_queue();
    peer.set_user_input(0, 2, 2, "newer").unwrap();
    blocked_local
        .apply_external_diffs(&peer.flush_send_queue())
        .unwrap();
    let before = blocked_local.to_bytes();
    assert!(blocked_local.undo().unwrap_err().contains("saved values"));
    assert_eq!(blocked_local.to_bytes(), before);
    assert!(blocked_local.can_undo());
    assert!(!blocked_local.can_redo());

    source.redo().unwrap();
    source.flush_send_queue();
    let mut packet = vec![QueueDiffs {
        r#type: DiffType::Redo,
        list: vec![cell_diff(0, "prefix")],
    }];
    source.undo().unwrap();
    packet.extend(bitcode::decode::<Vec<QueueDiffs>>(&source.flush_send_queue()).unwrap());
    let before = peer.to_bytes();
    assert!(peer
        .apply_external_diffs(&bitcode::encode(&packet))
        .unwrap_err()
        .contains("saved values"));
    assert_eq!(peer.to_bytes(), before);
}

#[test]
fn peer_renames_rewrite_scalar_only_redo_and_unsent_writes() {
    use crate::{DefinedNameEntry, NamedFunctionEntry};

    for (kind, original, renamed) in [
        ("sheet", "=Sheet2!A1", "=Renamed!A1"),
        ("name", "=OldName", "=NewName"),
        ("function", "=OldFunc()", "=NewFunc()"),
    ] {
        let mut source = UserModel::from_model(new_empty_model());
        source.new_sheet().unwrap();
        source.set_user_input(1, 1, 1, "21").unwrap();
        source
            .new_defined_name(DefinedNameEntry::new("OldName", "21"))
            .unwrap();
        source
            .new_named_function(NamedFunctionEntry::new("OldFunc", "21"))
            .unwrap();
        source.flush_send_queue();
        let mut peer = replay_peer(&source);
        source.set_user_input(0, 1, 1, original).unwrap();
        source.set_user_input(0, 2, 1, original).unwrap();
        source.undo().unwrap();
        match kind {
            "sheet" => peer.rename_sheet(1, "Renamed").unwrap(),
            "name" => peer
                .update_defined_name("OldName", None, DefinedNameEntry::new("NewName", "21"))
                .unwrap(),
            "function" => peer
                .update_named_function("OldFunc", None, NamedFunctionEntry::new("NewFunc", "21"))
                .unwrap(),
            _ => unreachable!(),
        }
        source
            .apply_external_diffs(&peer.flush_send_queue())
            .unwrap();
        peer.apply_external_diffs(&source.flush_send_queue())
            .unwrap();
        assert_eq!(peer.get_cell_content(0, 1, 1).unwrap(), renamed);
        assert_eq!(value(&peer, 1, 1), "21");
        assert_eq!(value(&peer, 2, 1), "");
        source.redo().unwrap();
        peer.apply_external_diffs(&source.flush_send_queue())
            .unwrap();
        assert_eq!(peer.get_cell_content(0, 2, 1).unwrap(), renamed);
        assert_eq!(value(&peer, 2, 1), "21");
    }
}

#[test]
fn peer_renames_keep_array_history_and_unsent_writes_current() {
    use crate::{DefinedNameEntry, NamedFunctionEntry};

    for (kind, formula, renamed) in [
        ("sheet", "=Sheet2!$A$1*{1,2,3}", "=Renamed!$A$1*{1,2,3}"),
        ("name", "=OldName*{1,2,3}", "=NewName*{1,2,3}"),
        ("function", "=OldFunc()*{1,2,3}", "=NewFunc()*{1,2,3}"),
    ] {
        for undo_cut in [false, true] {
            let mut source = UserModel::from_model(new_empty_model());
            match kind {
                "sheet" => {
                    source.new_sheet().unwrap();
                    source.set_user_input(1, 1, 1, "21").unwrap();
                }
                "name" => source
                    .new_defined_name(DefinedNameEntry::new("OldName", "21").scope(0))
                    .unwrap(),
                "function" => source
                    .new_named_function(NamedFunctionEntry::new("OldFunc", "21").scope(0))
                    .unwrap(),
                _ => unreachable!(),
            }
            for row in [2, 3] {
                source
                    .set_user_array_formula(0, row, 1, 3, 1, formula)
                    .unwrap();
            }
            source.flush_send_queue();
            let mut peer = replay_peer(&source);
            if undo_cut {
                cut_cse(&mut source, (0, 5, 1));
            } else {
                source.range_clear_contents(&area(2, 1, 3, 2)).unwrap();
            }
            peer.apply_external_diffs(&source.flush_send_queue())
                .unwrap();

            // Keep an independent write unsent until after the rename.
            let mut queued = replay_peer(&source);
            queued
                .set_user_array_formula(0, 8, 1, 3, 1, formula)
                .unwrap();
            match kind {
                "sheet" => peer.rename_sheet(1, "Renamed").unwrap(),
                "name" => peer
                    .update_defined_name(
                        "OldName",
                        Some(0),
                        DefinedNameEntry::new("NewName", "21").scope(0),
                    )
                    .unwrap(),
                "function" => peer
                    .update_named_function(
                        "OldFunc",
                        Some(0),
                        NamedFunctionEntry::new("NewFunc", "21").scope(0),
                    )
                    .unwrap(),
                _ => unreachable!(),
            }
            let rename_packet = peer.flush_send_queue();
            source.apply_external_diffs(&rename_packet).unwrap();
            queued.apply_external_diffs(&rename_packet).unwrap();
            peer.apply_external_diffs(&queued.flush_send_queue())
                .unwrap();
            assert_eq!(peer.get_cell_content(0, 8, 1).unwrap(), renamed);
            assert_eq!(value(&peer, 8, 3), "63");
            source.undo().unwrap();
            peer.apply_external_diffs(&source.flush_send_queue())
                .unwrap();
            for model in [&source, &peer] {
                assert_eq!(model.get_cell_content(0, 2, 1).unwrap(), renamed);
                assert_eq!(value(model, 2, 3), "63");
                assert_spill_owners(model);
            }
            source.redo().unwrap();
            peer.apply_external_diffs(&source.flush_send_queue())
                .unwrap();
            assert_eq!(source.get_cell_content(0, 2, 1).unwrap(), "");
            if undo_cut {
                assert_eq!(peer.get_cell_content(0, 5, 1).unwrap(), renamed);
                assert_eq!(value(&peer, 5, 3), "63");

                source.undo().unwrap();
                peer.apply_external_diffs(&source.flush_send_queue())
                    .unwrap();
                peer.undo().unwrap();
                source
                    .apply_external_diffs(&peer.flush_send_queue())
                    .unwrap();
                source.redo().unwrap();
                peer.apply_external_diffs(&source.flush_send_queue())
                    .unwrap();
                assert_eq!(peer.get_cell_content(0, 5, 1).unwrap(), formula);
                assert_eq!(value(&peer, 5, 3), "63");
            }
        }
    }
}

#[test]
fn local_rename_keeps_earlier_queue_items_in_their_original_namespace() {
    let mut source = UserModel::from_model(new_empty_model());
    source.new_sheet().unwrap();
    source.set_user_input(1, 1, 1, "9").unwrap();
    source.flush_send_queue();
    let mut peer = replay_peer(&source);
    source
        .set_user_array_formula(0, 2, 1, 2, 1, "=Sheet2!$A$1*{1,2}")
        .unwrap();
    source.rename_sheet(1, "Renamed").unwrap();
    peer.apply_external_diffs(&source.flush_send_queue())
        .unwrap();
    assert_eq!(
        peer.get_cell_content(0, 2, 1).unwrap(),
        "=Renamed!$A$1*{1,2}"
    );
    assert_eq!(value(&peer, 2, 2), "18");
}

#[test]
fn hidden_formula_displacement_keeps_history_and_undo_localizes_formula_text() {
    let mut merger = UserModel::from_model(new_empty_model());
    merger.new_sheet().unwrap();
    merger.set_user_input(1, 1, 1, "11").unwrap();
    merger.set_user_input(1, 1, 2, "22").unwrap();
    merger.set_user_input(0, 3, 1, "=Sheet2!$A$1").unwrap();
    merger.set_user_input(0, 3, 2, "=Sheet2!$B$1").unwrap();
    merger.flush_send_queue();
    let mut writer = replay_peer(&merger);
    let mut observer = replay_peer(&merger);
    writer
        .set_user_array_formula(0, 3, 1, 3, 1, "={1,2,3}")
        .unwrap();
    observer
        .apply_external_diffs(&writer.flush_send_queue())
        .unwrap();
    observer.set_user_input(0, 10, 1, "=SEQUENCE(1,3)").unwrap();
    observer.pause_evaluation();
    observer.set_user_input(0, 10, 1, "10").unwrap();
    let history = observer
        .history
        .undo_stack
        .last()
        .unwrap()
        .display
        .cell_count();
    let formulas = observer.model.workbook.worksheets[0]
        .shared_formulas
        .clone();

    merger.insert_rows(1, 1, 1).unwrap();
    let insert = merger.flush_send_queue();
    writer.apply_external_diffs(&insert).unwrap();
    observer.apply_external_diffs(&insert).unwrap();
    assert_eq!(
        observer.model.workbook.worksheets[0].shared_formulas,
        formulas
    );
    assert!(history > 0);
    assert_eq!(
        observer
            .history
            .undo_stack
            .last()
            .unwrap()
            .display
            .cell_count(),
        history
    );
    observer.undo().unwrap();
    assert_eq!(value(&observer, 10, 2), "2");
    observer.resume_evaluation();

    merger.merge_cells(&area(3, 3, 2, 1)).unwrap();
    let merge = merger.flush_send_queue();
    writer.apply_external_diffs(&merge).unwrap();
    observer.apply_external_diffs(&merge).unwrap();
    assert_ne!(
        writer.model.workbook.worksheets[0]
            .cell(3, 1)
            .unwrap()
            .get_formula(),
        observer.model.workbook.worksheets[0]
            .cell(3, 1)
            .unwrap()
            .get_formula(),
    );
    writer.set_user_input(0, 3, 1, "123").unwrap();
    observer
        .apply_external_diffs(&writer.flush_send_queue())
        .unwrap();
    writer.undo().unwrap();
    observer
        .apply_external_diffs(&writer.flush_send_queue())
        .unwrap();
    assert_eq!(observer.get_cell_content(0, 3, 1).unwrap(), "=Sheet2!$A$2");
    assert_eq!(value(&observer, 3, 1), "11");

    writer.range_clear_contents(&area(3, 1, 2, 1)).unwrap();
    observer
        .apply_external_diffs(&writer.flush_send_queue())
        .unwrap();
    writer.undo().unwrap();
    observer
        .apply_external_diffs(&writer.flush_send_queue())
        .unwrap();
    assert_eq!(observer.get_cell_content(0, 3, 2).unwrap(), "=Sheet2!$B$2");
    assert_eq!(value(&observer, 3, 2), "22");
}

#[test]
fn hidden_formulas_follow_renames_without_being_interned() {
    use crate::{DefinedNameEntry, NamedFunctionEntry};
    let mut merger = UserModel::from_model(new_empty_model());
    merger.new_sheet().unwrap();
    merger.set_user_input(1, 1, 1, "41").unwrap();
    merger
        .new_defined_name(DefinedNameEntry::new("OldName", "2"))
        .unwrap();
    merger
        .new_named_function(NamedFunctionEntry::new("OldFunc", "3"))
        .unwrap();
    merger
        .set_user_input(0, 2, 1, "=Sheet2!$A$1+OldName+OldFunc()")
        .unwrap();
    merger.flush_send_queue();
    let mut writer = replay_peer(&merger);
    writer
        .set_user_array_formula(0, 2, 1, 3, 1, "={1,2,3}")
        .unwrap();
    merger.insert_rows(1, 1, 1).unwrap();
    merger.rename_sheet(1, "Inputs").unwrap();
    merger
        .update_defined_name("OldName", None, DefinedNameEntry::new("NewName", "2"))
        .unwrap();
    merger
        .update_named_function("OldFunc", None, NamedFunctionEntry::new("NewFunc", "3"))
        .unwrap();
    merger.merge_cells(&area(2, 3, 2, 1)).unwrap();
    writer
        .apply_external_diffs(&merger.flush_send_queue())
        .unwrap();
    assert_eq!(
        writer.get_cell_content(0, 2, 1).unwrap(),
        "=Inputs!$A$2+NewName+NewFunc()"
    );
    assert_eq!(value(&writer, 2, 1), "46");
}

#[test]
fn failed_axis_move_keeps_all_saved_cells_and_state() {
    for rows in [false, true] {
        let mut merger = UserModel::from_model(new_empty_model());
        merger.new_sheet().unwrap();
        merger.set_user_input(1, 2, 2, "17").unwrap();
        merger.flush_send_queue();
        let mut model = replay_peer(&merger);
        model
            .set_user_array_formula(1, 2, 1, 3, 1, "={1,2,3}")
            .unwrap();
        let (width, height, row, column) = if rows { (1, 2, 3, 1) } else { (2, 1, 1, 3) };
        model
            .set_user_array_formula(0, 1, 1, width, height, "=SEQUENCE(2)")
            .unwrap();
        model
            .set_user_array_formula(0, row, column, width, height, "=SEQUENCE(2)")
            .unwrap();
        let before = model.to_bytes();
        let history = model.history.undo_stack.len();
        model.flush_send_queue();
        let result = if rows {
            model.move_rows_action(0, 3, 2, -2)
        } else {
            model.move_columns_action(0, 3, 2, -2)
        };
        assert!(result.is_err());
        assert_eq!(model.to_bytes(), before);
        assert_eq!(model.history.undo_stack.len(), history);
        assert!(
            bitcode::decode::<Vec<QueueDiffs>>(&model.flush_send_queue())
                .unwrap()
                .is_empty()
        );

        merger
            .merge_cells(&Area {
                sheet: 1,
                ..area(2, 3, 2, 1)
            })
            .unwrap();
        model
            .apply_external_diffs(&merger.flush_send_queue())
            .unwrap();
        assert_eq!(model.get_cell_content(1, 2, 2).unwrap(), "17");
    }
}

#[test]
fn only_live_axis_moves_stage_a_copy_while_saved_cells_exist() {
    let stagings = |model: &UserModel<'_>| model.model.evaluation.display.structural_stagings;
    let mut model = UserModel::from_model(new_empty_model());
    model.set_user_input(0, 5, 2, "17").unwrap();
    model
        .set_user_array_formula(0, 5, 1, 3, 1, "={1,2,3}")
        .unwrap();
    assert!(model.model.workbook.worksheets[0]
        .sheet_data
        .has_cse_before_images());

    model.insert_rows(0, 20, 2).unwrap();
    model.delete_rows(0, 20, 2).unwrap();
    model.insert_columns(0, 10, 2).unwrap();
    model.delete_columns(0, 10, 2).unwrap();
    model.new_sheet().unwrap();
    model.rename_sheet(1, "Other").unwrap();
    model.duplicate_sheet(1).unwrap();
    model.move_sheet(2, 1).unwrap();
    model.delete_sheet(1).unwrap();
    assert_eq!(stagings(&model), 0);

    model.move_rows_action(0, 20, 1, 1).unwrap();
    assert_eq!(stagings(&model), 1);
    model.move_columns_action(0, 10, 1, 1).unwrap();
    assert_eq!(stagings(&model), 2);

    // A staged peer queue is already discarded on failure: no second copy.
    model.flush_send_queue();
    let mut peer = replay_peer(&model);
    peer.merge_cells(&area(30, 1, 2, 1)).unwrap();
    peer.move_rows_action(0, 20, 1, 1).unwrap();
    model
        .apply_external_diffs(&peer.flush_send_queue())
        .unwrap();
    assert_eq!(model.get_merged_cells(0).unwrap().len(), 1);
    assert_eq!(stagings(&model), 2);

    // The committed copy is live again, so local moves stay atomic.
    model.move_rows_action(0, 20, 1, 1).unwrap();
    assert_eq!(stagings(&model), 3);
    assert!(model.model.workbook.worksheets[0]
        .sheet_data
        .has_cse_before_images());
}

#[test]
fn raw_array_write_does_not_capture_displaced_values() {
    let mut raw = new_empty_model();
    raw._set("B2", "17");
    raw.set_user_array_formula(0, 2, 1, 3, 1, "={1,2,3}")
        .unwrap();
    assert!(!raw.workbook.worksheets[0]
        .sheet_data
        .has_cse_before_images());
}

#[test]
fn before_images_never_save_derived_spills_so_moves_need_no_anchor_remap() {
    let mut model = UserModel::from_model(new_empty_model());
    model.set_user_input(0, 1, 1, "=SEQUENCE(3)").unwrap();
    model.set_user_input(0, 3, 2, "kept").unwrap();
    assert!(matches!(
        model.model.workbook.worksheets[0].cell(2, 1).as_deref(),
        Some(Cell::SpillCell { a: (1, 1), .. })
    ));
    // The array covers the dynamic spill children A2:A3 and the value B3.
    model
        .set_user_array_formula(0, 2, 1, 2, 2, "={1,2;3,4}")
        .unwrap();
    model.insert_rows(0, 1, 1).unwrap();
    let image = model.model.workbook.worksheets[0]
        .sheet_data
        .cse_before_image(3, 1)
        .unwrap();
    // Relocation leaves saved values' contents alone: a saved spill would
    // keep a stale anchor, so captures must keep skipping them.
    assert_eq!(image.cells.len(), 1);
    assert!(matches!(
        image.cells.get(&(4, 2)),
        Some(crate::sheet_data::SavedCseCell::Value(
            Cell::SharedString { .. }
        ))
    ));
}

#[test]
fn retiring_blocked_arrays_restores_vacant_children_and_protects_conflicting_edits() {
    use crate::ExternalReplayError;
    let mut merger = UserModel::from_model(new_empty_model());
    merger.set_user_input(0, 2, 2, "17").unwrap();
    merger.flush_send_queue();
    for blocked_column in [2, 3] {
        let mut writer = replay_peer(&merger);
        writer
            .set_user_array_formula(0, 2, 1, 3, 1, "={1,2,3}")
            .unwrap();
        writer.model.workbook.worksheets[0]
            .update_cell(2, blocked_column, Cell::NumberCell { v: 9.0, s: 0 })
            .unwrap();
        writer.evaluate();
        assert_eq!(value(&writer, 2, 1), "#SPILL!");
        let mut source = replay_peer(&merger);
        source.set_user_input(0, 1, 26, "earlier edit").unwrap();
        source.merge_cells(&area(2, 3, 2, 1)).unwrap();
        let packet = source.flush_send_queue();
        let before = writer.to_bytes();
        if blocked_column == 2 {
            assert!(matches!(
                writer.apply_external_diffs_classified(&packet),
                Err(ExternalReplayError::RetryableConflict(message)) if message.contains("intervening")
            ));
            assert_eq!(writer.to_bytes(), before);
        } else {
            writer.apply_external_diffs(&packet).unwrap();
            assert_eq!(value(&writer, 2, 2), "17");
            assert_eq!(value(&writer, 2, 3), "9");
            assert_eq!(value(&writer, 1, 26), "earlier edit");
        }
    }
}

#[test]
fn blocked_local_merge_replay_can_skip_the_blocked_history_entry() {
    use crate::{HistoryConflict, LocalReplayError};
    let merge = area(2, 2, 2, 1);
    for (undo, resolve) in [(true, false), (false, false), (true, true), (false, true)] {
        let mut receiver = UserModel::from_model(new_empty_model());
        receiver
            .set_user_array_formula(0, 5, 1, 3, 1, "={1,2,3}")
            .unwrap();
        receiver.merge_cells(&merge).unwrap();
        receiver.set_user_input(0, 20, 1, "keep").unwrap();
        if undo {
            receiver.unmerge_cells(&merge).unwrap();
        } else {
            receiver.undo().unwrap();
            receiver.undo().unwrap();
        }
        receiver.flush_send_queue();
        let mut sender = replay_peer(&receiver);
        sender.set_selected_cell(5, 1).unwrap();
        sender.set_selected_range(5, 1, 5, 3).unwrap();
        let clip = sender.copy_to_clipboard().unwrap();
        sender.set_selected_cell(2, 1).unwrap();
        sender
            .paste_from_clipboard(0, clip.range, &clip.data, true)
            .unwrap();
        receiver
            .apply_external_diffs(&sender.flush_send_queue())
            .unwrap();
        let before = receiver.to_bytes();
        let replay = |model: &mut UserModel<'_>| {
            if undo {
                model.undo_classified()
            } else {
                model.redo_classified()
            }
        };
        let skip = |model: &mut UserModel<'_>, direction| {
            if direction {
                model.skip_blocked_undo()
            } else {
                model.skip_blocked_redo()
            }
        };

        assert!(!skip(&mut receiver, undo));
        for _ in 0..2 {
            assert_eq!(
                replay(&mut receiver),
                Err(LocalReplayError::SkippableConflict(
                    HistoryConflict::MergeResync
                ))
            );
            assert!(!skip(&mut receiver, !undo));
            assert_eq!(receiver.to_bytes(), before);
        }
        if resolve {
            let mut resolver = replay_peer(&receiver);
            resolver.range_clear_contents(&area(2, 1, 3, 1)).unwrap();
            receiver
                .apply_external_diffs(&resolver.flush_send_queue())
                .unwrap();
            assert!(!skip(&mut receiver, undo));
            replay(&mut receiver).unwrap();
            assert_eq!(receiver.get_merged_cells(0).unwrap().len(), 1);
            continue;
        }
        assert!(skip(&mut receiver, undo));
        assert!(!skip(&mut receiver, undo));
        assert_eq!(receiver.to_bytes(), before);
        assert!(
            bitcode::decode::<Vec<QueueDiffs>>(&receiver.flush_send_queue())
                .unwrap()
                .is_empty()
        );
        // A skipped undo stays applied, so the older "keep" edit still undoes.
        // The "keep" redo was recorded on top of the skipped merge: it goes too.
        assert!(receiver.can_undo());
        assert!(!receiver.can_redo());
        replay(&mut receiver).unwrap();
        assert_eq!(value(&receiver, 20, 1), "");
        assert_eq!(receiver.get_cell_content(0, 2, 1).unwrap(), "={1,2,3}");
    }
}

fn blocked_autofill_model(undo: bool) -> UserModel<'static> {
    let mut model = UserModel::from_model(new_empty_model());
    let source = area(1, 2, 2, 1);
    model.set_user_input(0, 1, 2, "1").unwrap();
    model.merge_cells(&source).unwrap();
    if undo {
        model
            .set_user_array_formula(0, 2, 2, 2, 1, "={1,2}")
            .unwrap();
    }
    model.set_user_input(0, 20, 1, "keep").unwrap();
    model.auto_fill_rows(&source, 2).unwrap();
    if !undo {
        model.set_user_input(0, 21, 1, "later").unwrap();
        model.undo().unwrap();
        model.undo().unwrap();
    }
    let mut peer = replay_peer(&model);
    if undo {
        peer.set_user_input(0, 2, 2, "peer edit").unwrap();
    } else {
        peer.set_user_array_formula(0, 2, 2, 2, 1, "={1,2}")
            .unwrap();
    }
    model
        .apply_external_diffs(&peer.flush_send_queue())
        .unwrap();
    model
}

#[test]
fn blocked_local_autofill_undo_and_redo_can_be_skipped() {
    use crate::{HistoryConflict, LocalReplayError};
    for undo in [true, false] {
        let mut model = blocked_autofill_model(undo);
        let expected_diffs = blocked_autofill_model(undo).flush_send_queue();
        let before = model.to_bytes();
        let undo_count = model.history.undo_stack.len();
        let redo_count = model.history.redo_stack.len();
        let (replayed, skipped) = if undo {
            let replayed = model.undo_classified();
            assert_eq!(model.to_bytes(), before);
            assert!(!model.skip_blocked_redo());
            (replayed, model.skip_blocked_undo())
        } else {
            assert_eq!(redo_count, 2);
            let replayed = model.redo_classified();
            assert_eq!(model.to_bytes(), before);
            assert!(!model.skip_blocked_undo());
            (replayed, model.skip_blocked_redo())
        };
        assert_eq!(
            replayed,
            Err(LocalReplayError::SkippableConflict(
                HistoryConflict::Autofill
            ))
        );
        assert!(skipped);
        assert_eq!(
            model.history.undo_stack.len(),
            undo_count - usize::from(undo)
        );
        assert!(!model.can_redo());
        assert_eq!(model.to_bytes(), before);
        assert_eq!(model.flush_send_queue(), expected_diffs);
        model.undo().unwrap();
        assert_eq!(value(&model, 20, 1), "");
    }
}

#[test]
fn blocked_autofill_redo_keeps_history_when_a_peer_resolves_the_conflict() {
    use crate::{HistoryConflict, LocalReplayError};
    let mut model = blocked_autofill_model(false);
    let expected_diffs = blocked_autofill_model(false).flush_send_queue();
    assert_eq!(
        model.redo_classified(),
        Err(LocalReplayError::SkippableConflict(
            HistoryConflict::Autofill
        ))
    );

    let mut peer = replay_peer(&model);
    peer.range_clear_contents(&area(2, 2, 2, 1)).unwrap();
    model
        .apply_external_diffs(&peer.flush_send_queue())
        .unwrap();
    let before = model.to_bytes();
    assert!(!model.skip_blocked_redo());
    assert_eq!(model.history.redo_stack.len(), 2);
    assert_eq!(model.to_bytes(), before);
    assert_eq!(model.flush_send_queue(), expected_diffs);

    model.redo().unwrap();
    assert_eq!(model.get_merged_cells(0).unwrap().len(), 2);
    model.redo().unwrap();
    assert_eq!(value(&model, 21, 1), "later");
}

fn blocked_paste_model(undo: bool) -> UserModel<'static> {
    let mut model = UserModel::from_model(new_empty_model());
    model.set_user_input(0, 1, 2, "1").unwrap();
    model.merge_cells(&area(1, 2, 2, 1)).unwrap();
    if undo {
        model
            .set_user_array_formula(0, 2, 2, 2, 1, "={1,2}")
            .unwrap();
    }
    model.set_user_input(0, 20, 1, "keep").unwrap();
    // Pasting the merged B1:C1 at B2 adds the merge B2:C2.
    model.set_selected_cell(1, 2).unwrap();
    model.set_selected_range(1, 2, 1, 3).unwrap();
    let clip = model.copy_to_clipboard().unwrap();
    model.set_selected_cell(2, 2).unwrap();
    model
        .paste_from_clipboard(0, clip.range, &clip.data, false)
        .unwrap();
    if !undo {
        model.set_user_input(0, 21, 1, "later").unwrap();
        model.undo().unwrap();
        model.undo().unwrap();
    }
    let mut peer = replay_peer(&model);
    if undo {
        peer.set_user_input(0, 2, 2, "peer edit").unwrap();
    } else {
        peer.set_user_array_formula(0, 2, 2, 2, 1, "={1,2}")
            .unwrap();
    }
    model
        .apply_external_diffs(&peer.flush_send_queue())
        .unwrap();
    model
}

#[test]
fn blocked_local_paste_undo_and_redo_can_be_skipped() {
    use crate::{HistoryConflict, LocalReplayError};
    for undo in [true, false] {
        let mut model = blocked_paste_model(undo);
        model.flush_send_queue();
        let before = model.to_bytes();
        let undo_count = model.history.undo_stack.len();
        let (replayed, skipped) = if undo {
            let replayed = model.undo_classified();
            assert_eq!(model.to_bytes(), before);
            assert!(!model.skip_blocked_redo());
            (replayed, model.skip_blocked_undo())
        } else {
            assert_eq!(model.history.redo_stack.len(), 2);
            let replayed = model.redo_classified();
            assert_eq!(model.to_bytes(), before);
            assert!(!model.skip_blocked_undo());
            (replayed, model.skip_blocked_redo())
        };
        assert_eq!(
            replayed,
            Err(LocalReplayError::SkippableConflict(
                HistoryConflict::Clipboard
            ))
        );
        assert!(skipped);
        assert_eq!(
            model.history.undo_stack.len(),
            undo_count - usize::from(undo)
        );
        assert!(!model.can_redo());
        assert_eq!(model.to_bytes(), before);
        assert!(
            bitcode::decode::<Vec<QueueDiffs>>(&model.flush_send_queue())
                .unwrap()
                .is_empty()
        );
        // The skipped paste stays applied, and the older edit still undoes.
        model.undo().unwrap();
        assert_eq!(value(&model, 20, 1), "");
    }

    // The string API names the conflict and how to get past it.
    let message = blocked_paste_model(true).undo().unwrap_err();
    assert!(message.starts_with("Clipboard replay is blocked"));
    assert!(message.ends_with("skip this history entry."));
}

#[test]
fn merge_changing_autofill_reports_its_own_atomic_conflict() {
    use crate::ExternalReplayError;
    let mut sender = UserModel::from_model(new_empty_model());
    sender.set_user_input(0, 1, 2, "1").unwrap();
    sender.set_user_input(0, 1, 3, "2").unwrap();
    let merge = area(2, 2, 2, 1);
    sender.merge_cells(&merge).unwrap();
    sender.flush_send_queue();
    let mut receiver = replay_peer(&sender);
    receiver.unmerge_cells(&merge).unwrap();
    receiver
        .set_user_array_formula(0, 2, 2, 2, 1, "={1,2}")
        .unwrap();
    sender.set_user_input(0, 1, 26, "earlier").unwrap();
    sender.auto_fill_rows(&area(1, 2, 2, 1), 2).unwrap();
    let packet = sender.flush_send_queue();
    let before = receiver.to_bytes();
    assert!(matches!(
        receiver.apply_external_diffs_classified(&packet),
        Err(ExternalReplayError::RetryableConflict(message)) if message.starts_with("Autofill")
    ));
    assert_eq!(receiver.to_bytes(), before);
    receiver.range_clear_contents(&merge).unwrap();
    receiver.apply_external_diffs(&packet).unwrap();
    assert_eq!(value(&receiver, 1, 26), "earlier");
    assert_eq!(value(&receiver, 2, 2), "1");
}

#[test]
fn merge_creating_autofill_rejects_a_peer_array_like_other_autofills() {
    use crate::ExternalReplayError;
    let mut sender = UserModel::from_model(new_empty_model());
    sender.set_user_input(0, 1, 2, "1").unwrap();
    sender.merge_cells(&area(1, 2, 2, 1)).unwrap();
    sender.flush_send_queue();
    let mut receiver = replay_peer(&sender);
    let target = area(2, 2, 2, 1);
    receiver
        .set_user_array_formula(0, 2, 2, 2, 1, "={1,2}")
        .unwrap();
    sender.set_user_input(0, 1, 26, "earlier").unwrap();
    // The fill only adds a merge (B2:C2); it removes none.
    sender.auto_fill_rows(&area(1, 2, 2, 1), 2).unwrap();
    assert_eq!(sender.get_merged_cells(0).unwrap().len(), 2);
    let packet = sender.flush_send_queue();
    let before = receiver.to_bytes();
    // Atomic, like every autofill: the peer's array is not retired.
    assert!(matches!(
        receiver.apply_external_diffs_classified(&packet),
        Err(ExternalReplayError::RetryableConflict(message)) if message.starts_with("Autofill")
    ));
    assert_eq!(receiver.to_bytes(), before);
    receiver.range_clear_contents(&target).unwrap();
    receiver.apply_external_diffs(&packet).unwrap();
    assert_eq!(value(&receiver, 1, 26), "earlier");
    assert_eq!(value(&receiver, 2, 2), "1");
    assert_eq!(receiver.get_merged_cells(0).unwrap().len(), 2);
}

#[test]
fn staged_external_renames_publish_history_and_pending_rewrites_only_on_success() {
    let mut receiver = UserModel::from_model(new_empty_model());
    receiver.new_sheet().unwrap();
    receiver.set_user_input(1, 1, 1, "11").unwrap();
    receiver.flush_send_queue();
    let mut sender = replay_peer(&receiver);
    receiver.set_user_input(0, 1, 1, "=Sheet2!A1").unwrap();
    receiver.set_user_input(0, 2, 1, "=Sheet2!A1").unwrap();
    receiver.undo().unwrap();
    let diffs = receiver.history.undo_stack.last().unwrap().diffs.as_ptr();
    sender.rename_sheet(1, "Intermediate").unwrap();
    sender.merge_cells(&area(2, 3, 2, 1)).unwrap();
    sender.rename_sheet(1, "Inputs").unwrap();
    let packet = sender.flush_send_queue();
    let mut rejected = bitcode::decode::<Vec<QueueDiffs>>(&packet).unwrap();
    rejected.push(QueueDiffs {
        r#type: DiffType::Redo,
        list: vec![cell_diff(u32::MAX, "invalid")],
    });
    let before = receiver.to_bytes();
    assert!(receiver
        .apply_external_diffs(&bitcode::encode(&rejected))
        .is_err());
    assert_eq!(receiver.to_bytes(), before);
    let failed_pending = receiver.flush_send_queue();
    let pending = bitcode::decode::<Vec<QueueDiffs>>(&failed_pending).unwrap();
    for item in pending {
        assert!(
            matches!(&item.list[0], Diff::SetCellValue { new_value, .. } if new_value == "=Sheet2!A1")
        );
    }
    assert_eq!(
        receiver.history.undo_stack.last().unwrap().diffs.as_ptr(),
        diffs
    );
    receiver.set_user_input(0, 8, 1, "=Sheet2!A1").unwrap();
    receiver.apply_external_diffs(&packet).unwrap();
    receiver.undo().unwrap();
    receiver.redo().unwrap();
    let pending = receiver.flush_send_queue();
    sender.apply_external_diffs(&pending).unwrap();
    assert_eq!(sender.get_cell_content(0, 8, 1).unwrap(), "=Inputs!A1");
    assert_eq!(value(&sender, 8, 1), "11");
    assert_eq!(receiver.get_cell_content(0, 1, 1).unwrap(), "=Inputs!A1");
}
