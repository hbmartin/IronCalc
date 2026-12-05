#![allow(clippy::unwrap_used)]
//! Incremental calculation with iteration enabled: a converged iteration
//! remains usable while the edits cannot affect how any cycle evaluates.

use std::sync::Arc;

use crate::expressions::types::Area;
use crate::test::test_recalc_plan::{assert_matches_full, Lcg};
use crate::test::util::new_empty_model;
use crate::types::{CalculationPath, IncrementalFallback, NamedFunctionParameter};
use crate::{Model, NamedFunctionEntry};

type Key = (u32, i32, i32);

fn iterative(cells: &[(&str, &str)]) -> Model<'static> {
    let mut m = new_empty_model();
    for (cell, value) in cells {
        m._set(cell, value);
    }
    m.set_iterative_calculation(true, 200, 1e-12).unwrap();
    assert!(
        m.evaluation_report().converged,
        "{:?}",
        m.evaluation_report()
    );
    m
}

fn path(m: &mut Model, edits: &[Key]) -> CalculationPath {
    let outcome = m.calculate_incremental(edits);
    assert_eq!(&outcome.report, m.evaluation_report());
    outcome.path
}

fn fallback(reason: IncrementalFallback) -> CalculationPath {
    CalculationPath::Fallback { reason }
}

fn incremental(recomputed: usize) -> CalculationPath {
    CalculationPath::Incremental {
        recomputed,
        index_rebuilt: false,
    }
}

fn area(row: i32, column: i32) -> Area {
    Area {
        sheet: 0,
        row,
        column,
        width: 1,
        height: 1,
    }
}

const A1: Key = (0, 1, 1);
const B1: Key = (0, 1, 2);
const D1: Key = (0, 1, 4);
const F1: Key = (0, 1, 6);

#[test]
fn iterative_acyclic_workbooks_use_incremental() {
    let cells = [("A1", "1"), ("B1", "=A1*2"), ("C1", "=B1+1")];
    let mut m = iterative(&cells);
    let report = m.evaluation_report().clone();
    assert_eq!(report.iterations, 1);
    assert!(m.evaluation.iteration_baseline.is_some());
    let full_evaluations = m.evaluation.full_evaluations;
    // The first pass builds the index.
    assert!(matches!(
        path(&mut m, &[A1]),
        CalculationPath::Incremental { recomputed: 2, .. }
    ));
    for value in 2..6 {
        m._set("A1", &value.to_string());
        assert_eq!(path(&mut m, &[A1]), incremental(2));
        assert_eq!(m.evaluation_report(), &report);
        let mut fresh = iterative(&[("A1", &value.to_string()), cells[1], cells[2]]);
        assert!(fresh.calculate().converged());
        assert_matches_full(&m, &fresh, &format!("A1 = {value}"));
    }
    assert_eq!(m.evaluation.full_evaluations, full_evaluations);
}

#[test]
fn edits_outside_cycles_reuse_the_converged_baseline() {
    let cells = [
        ("A1", "=A1/2+10"),
        ("B1", "3"),
        ("C1", "=B1*2"),
        ("D1", "=A1+1"),
    ];
    let mut m = iterative(&cells);
    let report = m.evaluation_report().clone();
    assert!(report.iterations > 2 && report.had_circular_references);
    assert_eq!(
        m.evaluation.iteration_baseline.as_ref().unwrap().members,
        vec![A1]
    );
    let full_evaluations = m.evaluation.full_evaluations;
    for value in [7, 8, 9] {
        m._set("B1", &value.to_string());
        assert!(matches!(
            path(&mut m, &[B1]),
            CalculationPath::Incremental { recomputed: 1, .. }
        ));
        assert_eq!(m.evaluation_report(), &report);
        assert_eq!(m._get_text("C1"), (value * 2).to_string());
        let mut fresh = iterative(&[cells[0], ("B1", &value.to_string()), cells[2], cells[3]]);
        assert!(fresh.calculate().converged());
        assert_matches_full(&m, &fresh, &format!("B1 = {value}"));
    }
    assert_eq!(m.evaluation.full_evaluations, full_evaluations);
    // Forks stand on the same baseline.
    let mut fork = m.fork_evaluation_session().unwrap();
    assert!(Arc::ptr_eq(
        fork.evaluation.iteration_baseline.as_ref().unwrap(),
        m.evaluation.iteration_baseline.as_ref().unwrap()
    ));
    fork._set("B1", "1");
    assert_eq!(path(&mut fork, &[B1]), incremental(1));
    assert_eq!(fork.evaluation_report(), &report);
}

#[test]
fn edits_reaching_cycles_fall_back_with_reason() {
    let cells = [
        ("A1", "=A1/2+B1"),
        ("B1", "10"),
        ("C1", "=A1*2"),
        ("D1", "5"),
        ("E1", "=D1+C1"),
        ("F1", "1"),
        ("G1", "=F1*3"),
    ];
    let mut m = iterative(&cells);
    let check = |m: &Model, edited: &[(&str, &str)]| {
        let mut state: Vec<(&str, &str)> = cells.to_vec();
        for &(cell, value) in edited {
            state.iter_mut().find(|(c, _)| *c == cell).unwrap().1 = value;
        }
        let mut fresh = iterative(&state);
        assert!(fresh.calculate().converged());
        assert_matches_full(m, &fresh, &format!("{edited:?}"));
    };
    // B1 feeds the cycle.
    m._set("B1", "20");
    assert_eq!(
        path(&mut m, &[B1]),
        fallback(IncrementalFallback::EditsReachCycles)
    );
    check(&m, &[("B1", "20")]);
    // E1 depends on the cycle as well as on D1.
    m._set("D1", "6");
    assert_eq!(
        path(&mut m, &[D1]),
        fallback(IncrementalFallback::EditsReachCycles)
    );
    check(&m, &[("B1", "20"), ("D1", "6")]);
    // G1 does not.
    m._set("F1", "2");
    assert_eq!(path(&mut m, &[F1]), incremental(1));
    check(&m, &[("B1", "20"), ("D1", "6"), ("F1", "2")]);
    assert_eq!(m._get_text("G1"), "6");
}

#[test]
fn cycle_formed_by_edit_falls_back_and_matches_full_iteration() {
    let mut m = iterative(&[("A1", "5"), ("B1", "=A1/2+1"), ("C1", "=B1*2"), ("D1", "1")]);
    assert!(m
        .evaluation
        .iteration_baseline
        .as_ref()
        .unwrap()
        .members
        .is_empty());
    m._set("D1", "2");
    assert!(matches!(
        path(&mut m, &[D1]),
        CalculationPath::Incremental { recomputed: 0, .. }
    ));
    // A1 and B1 now read each other.
    m._set("A1", "=B1/2+1");
    assert_eq!(
        path(&mut m, &[A1]),
        fallback(IncrementalFallback::CycleDetected)
    );
    assert!(m.evaluation_report().converged);
    assert!(m.evaluation_report().had_circular_references);
    let cycle = [
        ("A1", "=B1/2+1"),
        ("B1", "=A1/2+1"),
        ("C1", "=B1*2"),
        ("D1", "2"),
    ];
    let mut fresh = iterative(&cycle);
    assert!(fresh.calculate().converged());
    assert_matches_full(&m, &fresh, "cycle formed");
    assert_eq!(
        m.evaluation.iteration_baseline.as_ref().unwrap().members,
        vec![A1, B1]
    );
    // The new cycle is the baseline now: D1 is still outside it.
    let report = m.evaluation_report().clone();
    m._set("D1", "3");
    assert_eq!(path(&mut m, &[D1]), incremental(0));
    assert_eq!(m.evaluation_report(), &report);
}

#[test]
fn range_clear_on_cyclic_baseline_keeps_iteration_baseline() {
    let mut m = iterative(&[
        ("A1", "=A1/2+A2"),
        ("A2", "4"),
        ("B1", "5"),
        ("C1", "=B1*2"),
    ]);
    let report = m.evaluation_report().clone();
    let baseline = m.evaluation.iteration_baseline.clone().unwrap();
    m.range_clear_contents(&area(1, 2)).unwrap();
    assert!(!m.evaluation_report().converged);
    assert!(Arc::ptr_eq(
        m.evaluation.iteration_baseline.as_ref().unwrap(),
        &baseline
    ));
    let full_evaluations = m.evaluation.full_evaluations;
    assert!(matches!(
        path(&mut m, &[]),
        CalculationPath::Incremental { recomputed: 1, .. }
    ));
    assert_eq!(m.evaluation_report(), &report);
    assert_eq!(m._get_text("C1"), "0");
    assert_eq!(m.evaluation.full_evaluations, full_evaluations);

    // Clearing the cycle's input is an edit that reaches it.
    m.range_clear_contents(&area(2, 1)).unwrap();
    assert_eq!(
        path(&mut m, &[]),
        fallback(IncrementalFallback::EditsReachCycles)
    );
    assert_eq!(m._get_text("A1"), "0");
}

#[test]
fn iteration_baseline_is_retired_by_settings_and_direct_mutation() {
    let mut m = iterative(&[("A1", "=A1/2+10"), ("B1", "3"), ("C1", "=B1*2")]);
    let baseline = |m: &Model| m.evaluation.iteration_baseline.clone();
    assert!(baseline(&m).is_some());

    // The switch invalidates the report, and the baseline with it.
    m.set_require_two_iterative_passes(false);
    assert!(baseline(&m).is_none());
    assert_eq!(
        path(&mut m, &[B1]),
        fallback(IncrementalFallback::NotEvaluated)
    );
    let current = baseline(&m).unwrap();
    assert!(!current.require_two);

    // A direct settings write: the fingerprint check comes first.
    m.workbook.settings.iterative_calculation.maximum_iterations = 150;
    assert_eq!(
        path(&mut m, &[B1]),
        fallback(IncrementalFallback::SettingsChanged)
    );
    let current = baseline(&m).unwrap();
    assert_eq!(current.settings.maximum_iterations, 150);
    assert!(matches!(
        path(&mut m, &[B1]),
        CalculationPath::Incremental { recomputed: 1, .. }
    ));

    // A crate-internal write that bypasses the setter.
    m.evaluation.require_two_iterative_passes = true;
    assert_eq!(
        path(&mut m, &[B1]),
        fallback(IncrementalFallback::IterationBaselineUnavailable)
    );
    assert!(baseline(&m).unwrap().require_two);

    // The deferred setter invalidates the calculation.
    assert!(m
        .set_iterative_calculation_deferred(true, 120, 1e-12)
        .unwrap());
    assert!(baseline(&m).is_none());
    assert_eq!(
        path(&mut m, &[B1]),
        fallback(IncrementalFallback::NotEvaluated)
    );
    assert!(baseline(&m).is_some());

    // A structural change invalidates it too.
    m.insert_rows(0, 10, 1).unwrap();
    assert!(baseline(&m).is_none());

    // A calculation without iteration retires it.
    let mut acyclic = iterative(&[("A1", "1"), ("B1", "=A1+1")]);
    assert!(baseline(&acyclic).is_some());
    acyclic
        .set_iterative_calculation(false, 100, 0.001)
        .unwrap();
    assert!(acyclic.evaluation_report().converged);
    assert!(baseline(&acyclic).is_none());
    acyclic._set("A1", "2");
    assert!(matches!(
        path(&mut acyclic, &[A1]),
        CalculationPath::Incremental { recomputed: 1, .. }
    ));
    assert!(baseline(&acyclic).is_none());
}

#[test]
fn indirect_reader_can_change_the_entry_to_an_existing_cycle() {
    let mut source = iterative(&[
        ("A1", "=INDIRECT(IF(C1=0,\"A2\",\"B2\"))"),
        ("C1", "0"),
        ("A2", "=IF(B2=0,1,B2)"),
        ("B2", "=IF(A2=0,2,A2)"),
    ]);
    let edit = [(0, 1, 3)];
    assert_eq!(source._get_text("A2"), "2");
    for warm in [false, true] {
        if warm {
            assert_eq!(
                path(&mut source, &edit),
                fallback(IncrementalFallback::IterationReuseUnsafe)
            );
            assert!(source.dependency_index.is_some());
        }
        let mut fork = source.fork_evaluation_session().unwrap();
        let mut full = source.fork_evaluation_session().unwrap();
        for m in [&mut fork, &mut full] {
            m._set("C1", "1");
        }
        assert_eq!(
            path(&mut fork, &edit),
            fallback(IncrementalFallback::IterationReuseUnsafe)
        );
        full.calculate().check().unwrap();
        assert_eq!(fork._get_text("A2"), "1");
        assert_matches_full(&fork, &full, "cycle entry");
    }
}

#[test]
fn removing_last_cycle_member_retires_convergence_report() {
    for warm in [false, true] {
        for clear_range in [false, true] {
            let mut source = iterative(&[("A1", "=(A1+1)/2"), ("C1", "=2+3")]);
            if warm {
                assert!(matches!(
                    path(&mut source, &[]),
                    CalculationPath::Incremental { .. }
                ));
            }
            assert!(source.evaluation_report().had_circular_references);
            let mut fork = source.fork_evaluation_session().unwrap();
            let mut full = source.fork_evaluation_session().unwrap();
            for m in [&mut fork, &mut full] {
                if clear_range {
                    m.range_clear_contents(&area(1, 1)).unwrap();
                } else {
                    m._set("A1", "7");
                }
            }
            let edits: &[Key] = if clear_range { &[] } else { &[A1] };
            assert_eq!(
                path(&mut fork, edits),
                fallback(IncrementalFallback::EditsReachCycles)
            );
            full.calculate().check().unwrap();
            assert_eq!(fork.evaluation_report().iterations, 1);
            assert!(!fork.evaluation_report().had_circular_references);
            assert_matches_full(&fork, &full, "cycle removal");
        }
    }
}

#[test]
fn removing_a_formula_that_entered_a_cycle_recalculates_the_cycle() {
    let mut source = iterative(&[
        ("A1", "=B2"),
        ("A2", "=IF(B2=0,1,B2)"),
        ("B2", "=IF(A2=0,2,A2)"),
    ]);
    assert_eq!(source._get_text("A2"), "1");
    for warm in [false, true] {
        if warm {
            assert!(matches!(
                path(&mut source, &[]),
                CalculationPath::Incremental { .. }
            ));
        }
        let mut fork = source.fork_evaluation_session().unwrap();
        let mut full = source.fork_evaluation_session().unwrap();
        for m in [&mut fork, &mut full] {
            m.range_clear_contents(&area(1, 1)).unwrap();
        }
        assert_eq!(
            path(&mut fork, &[]),
            fallback(IncrementalFallback::IterationReuseUnsafe)
        );
        full.calculate().check().unwrap();
        assert_eq!(fork._get_text("A2"), "2");
        assert_matches_full(&fork, &full, "removed cycle reader");
    }
}

#[test]
fn named_function_values_refresh_in_noniterative_and_iterative_workers() {
    for enabled in [false, true] {
        let mut source = new_empty_model();
        source
            .new_named_function(
                NamedFunctionEntry::new("ReadInput", "acc+value+Sheet1!$C$1").parameters(vec![
                    NamedFunctionParameter::new("acc"),
                    NamedFunctionParameter::new("value"),
                ]),
            )
            .unwrap();
        source._set("A1", "=REDUCE(0,1,Sheet1!ReadInput)");
        source._set("B1", "=REDUCE(0,1,ReadInput)");
        source._set("C1", "10");
        source._set(
            "D1",
            "=LET(ReadInput,5,LAMBDA(ReadInput,ReadInput*2)(ReadInput))",
        );
        source.set_iterative_calculation(enabled, 100, 0.0).unwrap();
        let edits = [(0, 1, 3)];
        assert!(matches!(
            path(&mut source, &edits),
            CalculationPath::Incremental {
                recomputed: 2,
                index_rebuilt: true
            }
        ));

        let mut fork = source.fork_evaluation_session().unwrap();
        let mut full = source.fork_evaluation_session().unwrap();
        for m in [&mut fork, &mut full] {
            m._set("C1", "20");
        }
        assert_eq!(path(&mut fork, &edits), incremental(2));
        full.calculate().check().unwrap();
        assert_eq!(fork._get_text("A1"), "21");
        assert_eq!(fork._get_text("B1"), "21");
        assert_eq!(fork._get_text("D1"), "10");
        assert_matches_full(&fork, &full, "named function arguments");
    }
}

#[test]
fn conditional_aggregates_index_their_shifted_criteria_reads() {
    let mut source = iterative(&[
        ("A1", "=A1/2+10"),
        ("B1", "1"),
        ("B2", "0"),
        ("C1", "=SUMIF(B1,1,D1:D2)"),
        ("C2", "=COUNTIFS(D1:D2,\">0\",B1,1)"),
        ("D1", "10"),
        ("D2", "20"),
    ]);
    let edits = [(0, 2, 2)];
    assert!(matches!(
        path(&mut source, &edits),
        CalculationPath::Incremental {
            recomputed: 2,
            index_rebuilt: true
        }
    ));
    let mut fork = source.fork_evaluation_session().unwrap();
    let mut full = source.fork_evaluation_session().unwrap();
    for m in [&mut fork, &mut full] {
        m._set("B2", "1");
    }
    assert_eq!(path(&mut fork, &edits), incremental(2));
    full.calculate().check().unwrap();
    assert_eq!(fork._get_text("C1"), "30");
    assert_eq!(fork._get_text("C2"), "2");
    assert_matches_full(&fork, &full, "shifted criteria ranges");
}

#[test]
fn same_sheet_open_criteria_only_recalculate_for_input_edits() {
    for (formula, criteria, input, edited) in [
        ("=SUMIF(A:A,\"x\",B:B)", "A1", "B1", B1),
        ("=SUMIFS(2:2,1:1,\"x\")", "A1", "A2", (0, 2, 1)),
        ("=SUMIFS(B:B,A2,\"x\")", "A3", "B2", (0, 2, 2)),
    ] {
        for cyclic in [false, true] {
            let mut model = new_empty_model();
            model._set(criteria, "x");
            model._set(input, "3");
            model._set("F4", formula);
            model._set("G4", if cyclic { "=G4/2+F4" } else { "=F4*2" });
            if cyclic {
                model.set_iterative_calculation(true, 200, 1e-12).unwrap();
            }
            model.calculate().check().unwrap();
            let mut full = model.fork_evaluation_session().unwrap();
            for value in ["1", "2"] {
                for worker in [&mut model, &mut full] {
                    worker._set("Z20", value);
                }
                assert!(
                    matches!(
                        path(&mut model, &[(0, 20, 26)]),
                        CalculationPath::Incremental { recomputed: 0, .. }
                    ),
                    "{formula}"
                );
                full.calculate().check().unwrap();
                assert_matches_full(&model, &full, formula);
            }
            for worker in [&mut model, &mut full] {
                worker._set(input, "7");
            }
            if cyclic {
                assert_eq!(
                    path(&mut model, &[edited]),
                    fallback(IncrementalFallback::EditsReachCycles)
                );
            } else {
                assert_eq!(path(&mut model, &[edited]), incremental(2));
            }
            full.calculate().check().unwrap();
            assert_eq!(model._get_text("F4"), "7", "{formula}");
            assert_matches_full(&model, &full, formula);
        }
    }
}

#[test]
fn open_criteria_ranges_refresh_when_another_column_extends_the_used_area() {
    let mut model = new_empty_model();
    model.add_sheet("Data").unwrap();
    model._set("B1", "=COUNTIFS(A:A,\"\",Data!C:C,5)");
    model._set("Data!C2", "5");
    model.set_iterative_calculation(true, 100, 0.0).unwrap();
    assert_eq!(model._get_text("B1"), "0");
    let mut full = model.fork_evaluation_session().unwrap();
    for worker in [&mut model, &mut full] {
        worker._set("C2", "1");
    }
    assert!(matches!(
        path(&mut model, &[(0, 2, 3)]),
        CalculationPath::Incremental { recomputed: 1, .. }
    ));
    full.calculate().check().unwrap();
    assert_eq!(model._get_text("B1"), "1");
    assert_matches_full(&model, &full, "used-area change");
    for worker in [&mut model, &mut full] {
        // The used bounds include stored empty cells. Remove the last stored
        // cell in the row and supply its position to incremental calculation.
        worker.workbook.worksheets[0].sheet_data.remove_cell(2, 3);
        assert_eq!(worker.workbook.worksheets[0].dimension().max_row, 1);
    }
    assert!(matches!(
        path(&mut model, &[(0, 2, 3)]),
        CalculationPath::Incremental { recomputed: 1, .. }
    ));
    full.calculate().check().unwrap();
    assert_eq!(model._get_text("B1"), "0");
    assert_matches_full(&model, &full, "used-area shrinkage");
}

#[test]
fn reversed_stored_named_ranges_recalculate_on_edits_to_either_axis() {
    for (stored, formula, other_input, edited) in [
        ("Sheet1!$B$1:$A$1", "=COUNTIF(Inputs,1)", "B1", A1),
        ("Sheet1!$A$2:$A$1", "=COUNTIFS(Inputs,1)", "A2", A1),
        ("Sheet1!$B$2:$A$1", "=COUNTIFS(Inputs,1)", "B2", A1),
    ] {
        // Load the stored endpoints directly. The name editor normalizes
        // endpoints before it writes them to the workbook.
        let mut workbook = new_empty_model().workbook;
        workbook.defined_names.push(crate::types::DefinedName {
            name: "Inputs".into(),
            formula: stored.into(),
            sheet_id: None,
            hidden: false,
            comment: String::new(),
        });
        let mut model = Model::from_workbook(workbook, "en").unwrap();
        model._set("A1", "1");
        model._set(other_input, "1");
        model._set("D1", formula);
        model.calculate().check().unwrap();
        assert_eq!(model._get_text("D1"), "2");

        let mut full = model.fork_evaluation_session().unwrap();
        for worker in [&mut model, &mut full] {
            worker._set("A1", "0");
        }
        assert!(
            matches!(
                path(&mut model, &[edited]),
                CalculationPath::Incremental { recomputed: 1, .. }
            ),
            "{stored}"
        );
        full.calculate().check().unwrap();
        assert_eq!(model._get_text("D1"), "1", "{stored}");
        assert_matches_full(&model, &full, stored);
    }
}

#[test]
fn bounded_name_lambda_and_spill_reads_reuse_an_unrelated_cycle() {
    for formula in [
        "=Rate*B1",
        "=SUM(Rates)+B1",
        "=LET(LocalFn,LAMBDA(x,x+$C$1),LocalFn(B1))",
        "=SUM(C1#)+B1",
    ] {
        let mut model = new_empty_model();
        model
            .new_defined_name(crate::DefinedNameEntry::new("Rate", "Sheet1!$C$1"))
            .unwrap();
        model
            .new_defined_name(crate::DefinedNameEntry::new("Rates", "Sheet1!$C$1:$C$2"))
            .unwrap();
        model._set("A1", "=A1/2+10");
        model._set("B1", "1");
        model._set("C1", "=SEQUENCE(1,1,2)");
        model._set("C2", "3");
        model._set("Z1", formula);
        model.set_iterative_calculation(true, 200, 1e-12).unwrap();
        let mut full = model.fork_evaluation_session().unwrap();
        for worker in [&mut model, &mut full] {
            worker._set("B1", "4");
        }
        assert!(
            matches!(
                path(&mut model, &[(0, 1, 2)]),
                CalculationPath::Incremental { recomputed: 1, .. }
            ),
            "{formula}"
        );
        full.calculate().check().unwrap();
        assert_matches_full(&model, &full, formula);
    }
}

#[test]
fn direct_spill_reference_still_falls_back_when_the_anchor_grows() {
    let mut model = iterative(&[
        ("A1", "=A1/2+10"),
        ("B1", "1"),
        ("C1", "=SEQUENCE(B1)"),
        ("D1", "=SUM(C1#)"),
    ]);
    let mut full = model.fork_evaluation_session().unwrap();
    for worker in [&mut model, &mut full] {
        worker._set("B1", "2");
    }
    assert!(matches!(
        path(&mut model, &[(0, 1, 2)]),
        CalculationPath::Fallback { .. }
    ));
    full.calculate().check().unwrap();
    assert_eq!(model._get_text("D1"), "3");
    assert_matches_full(&model, &full, "spill growth");
}

#[test]
fn clipped_criteria_reuse_cycles_until_the_driver_sheet_grows() {
    for formula in [
        "=COUNTIFS(Sheet1!A:A,7,B:B,1)",
        "=SUMIFS(Sheet1!A:A,B:B,1)",
        "=AVERAGEIFS(Sheet1!A:A,B:B,1)",
        "=MINIFS(Sheet1!A:A,B:B,1)",
        "=MAXIFS(Sheet1!A:A,B:B,1)",
    ] {
        let mut model = new_empty_model();
        model.add_sheet("Data").unwrap();
        model._set("A1", "7");
        model._set("C3", "=C3/2+10");
        model._set("Z2", "1");
        model._set("Data!A1", formula);
        model._set("Data!B1", "1");
        model._set("Data!B5", "=A1");
        model.set_iterative_calculation(true, 200, 1e-12).unwrap();
        let mut full = model.fork_evaluation_session().unwrap();
        for worker in [&mut model, &mut full] {
            worker._set("Z2", "2");
        }
        assert!(
            matches!(
                path(&mut model, &[(0, 2, 26)]),
                CalculationPath::Incremental { .. }
            ),
            "{formula}"
        );
        full.calculate().check().unwrap();
        assert_matches_full(&model, &full, "unchanged driver bounds");
        for worker in [&mut model, &mut full] {
            worker._set("Z5", "1");
        }
        assert_eq!(
            path(&mut model, &[(0, 5, 26)]),
            fallback(IncrementalFallback::IterationReuseUnsafe)
        );
        full.calculate().check().unwrap();
        assert_matches_full(&model, &full, "extended driver bounds");
    }
}

/// Inputs in `A1:A6`; a cycle fed by A1, an isolated cycle in B2 with a
/// dependent that A2 also feeds, acyclic formulas on A3:A6, seeded RAND, and
/// F1, whose formula is rewritten, sometimes into a cycle of its own.
fn randomized_workbook(inputs: &[Option<f64>; 6], f1: &str, seed: u64) -> Model<'static> {
    let mut m = new_empty_model();
    for (row, value) in inputs.iter().enumerate() {
        if let Some(value) = value {
            m.update_cell_with_number(0, row as i32 + 1, 1, *value)
                .unwrap();
        }
    }
    m._set("B1", "=B1/2+A1");
    m._set("B2", "=B2/3+7");
    m._set("B3", "=B2+A2");
    m._set("C1", "=A3*2");
    m._set("C2", "=C1+A4");
    m._set("C3", "=SUM(A3:A5)");
    m._set("C4", "=A6*RAND()");
    m._set("C5", "=IF(A5>500,C1,C2)+C4");
    m._set("F1", f1);
    m.set_iterative_calculation(true, 200, 1e-9).unwrap();
    m.set_random_seed(Some(seed));
    m
}

#[test]
fn randomized_iterative_incremental_matches_full() {
    let formulas = ["=A3+1", "=F1/2+A4", "=C3*2"];
    let edit_sets: [&[i32]; 6] = [&[1], &[2], &[3], &[3, 4], &[5, 6], &[4, 5, 6]];
    let mut inputs = [
        Some(1.0),
        Some(2.0),
        Some(3.0),
        Some(4.0),
        Some(600.0),
        Some(6.0),
    ];
    let mut f1 = formulas[0];
    let mut m = randomized_workbook(&inputs, f1, 0);
    assert!(m.calculate().converged());
    let mut random = Lcg(7);
    let mut paths = std::collections::BTreeMap::new();
    for step in 1..=150 {
        let mut edits: Vec<Key> = Vec::new();
        for &row in edit_sets[random.next(edit_sets.len() as u64) as usize] {
            let value = random.next(1000) as f64;
            inputs[row as usize - 1] = Some(value);
            m.update_cell_with_number(0, row, 1, value).unwrap();
            edits.push((0, row, 1));
        }
        match random.next(10) {
            0 => {
                let row = 1 + random.next(6) as i32;
                inputs[row as usize - 1] = None;
                m.range_clear_contents(&area(row, 1)).unwrap();
            }
            1 => {
                f1 = formulas[random.next(formulas.len() as u64) as usize];
                m._set("F1", f1);
                edits.push(F1);
            }
            _ => {}
        }
        m.set_random_seed(Some(step));
        let outcome = m.calculate_incremental(&edits);
        let name = match outcome.path {
            CalculationPath::Incremental { .. } => "incremental",
            CalculationPath::Fallback { reason } => reason.code(),
            _ => "full",
        };
        *paths.entry(name).or_insert(0) += 1;
        let mut fresh = randomized_workbook(&inputs, f1, step);
        assert!(fresh.calculate().converged());
        assert_matches_full(&m, &fresh, &format!("step {step}"));
    }
    for expected in [
        "incremental",
        "edits_reach_cycles",
        "iteration_reuse_unsafe",
    ] {
        assert!(paths.contains_key(expected), "{paths:?}");
    }
    assert!(paths["incremental"] > 30, "{paths:?}");
}
