#![allow(clippy::unwrap_used)]
//! Typed calculation outcomes: which path a calculation took and why an
//! incremental calculation fell back to a full one.

use std::collections::HashSet;

use crate::inspect::ApiErrorKind;
use crate::test::util::new_empty_model;
use crate::types::{
    CalculationFailure, CalculationOutcome, CalculationPath, CalculationReport, IncrementalFallback,
};
use crate::Model;

type Edits = Vec<(u32, i32, i32)>;

/// Every fallback reason. The match fails to compile when a reason is added
/// without being listed here.
fn all_fallbacks() -> Vec<IncrementalFallback> {
    use IncrementalFallback::*;
    let all = vec![
        NotEvaluated,
        UnsuccessfulBaseline,
        ArrayFormulas,
        CircularBaseline,
        SettingsChanged,
        IterationBaselineUnavailable,
        EditsReachCycles,
        IterationReuseUnsafe,
        CycleDetected,
        SpillRestart,
        BecameArray,
        SpillChanged,
        RecursionLimit,
    ];
    for reason in &all {
        match reason {
            NotEvaluated
            | UnsuccessfulBaseline
            | ArrayFormulas
            | CircularBaseline
            | SettingsChanged
            | IterationBaselineUnavailable
            | EditsReachCycles
            | IterationReuseUnsafe
            | CycleDetected
            | SpillRestart
            | BecameArray
            | SpillChanged
            | RecursionLimit => {}
        }
    }
    all
}

fn all_failures() -> Vec<CalculationFailure> {
    use CalculationFailure::*;
    let all = vec![
        InvalidSettings,
        CircularReference,
        IterationLimit,
        NonNumericCycle,
        NonFiniteValue,
        CyclicArray,
        RecursionLimit,
        VolatileCycle,
        NotEvaluated,
    ];
    for failure in &all {
        match failure {
            InvalidSettings | CircularReference | IterationLimit | NonNumericCycle
            | NonFiniteValue | CyclicArray | RecursionLimit | VolatileCycle | NotEvaluated => {}
        }
    }
    all
}

fn all_api_error_kinds() -> Vec<ApiErrorKind> {
    use ApiErrorKind::*;
    let all = vec![
        UnknownSheet,
        InvalidReference,
        InvalidSettings,
        FormulaSyntax,
        FormulaSheetReference,
        UnknownFunction,
        UnknownName,
        CellNotEditable,
    ];
    for kind in &all {
        match kind {
            UnknownSheet
            | InvalidReference
            | InvalidSettings
            | FormulaSyntax
            | FormulaSheetReference
            | UnknownFunction
            | UnknownName
            | CellNotEditable => {}
        }
    }
    all
}

/// `=SUM(LAMBDA(x,LAMBDA(x,...)(1))(1))`, nine calls deep.
fn nested_lambdas() -> String {
    let mut body = "1".to_string();
    for _ in 0..9 {
        body = format!("LAMBDA(x,{body})(1)");
    }
    format!("SUM({body})")
}

fn never_evaluated() -> (Model<'static>, Edits) {
    let mut m = new_empty_model();
    m._set("A1", "1");
    m._set("B1", "=A1+1");
    (m, vec![(0, 1, 1)])
}

fn failed_baseline() -> (Model<'static>, Edits) {
    let mut m = new_empty_model();
    m.set_max_lambda_depth(8);
    m._set("A1", &format!("={}", nested_lambdas()));
    m.evaluate_headless();
    assert_eq!(
        m.evaluation_report().failure,
        Some(CalculationFailure::RecursionLimit)
    );
    m._set("Z1", "7");
    (m, vec![(0, 1, 26)])
}

fn spilling_baseline() -> (Model<'static>, Edits) {
    let mut m = new_empty_model();
    m._set("A1", "3");
    m._set("B1", "=SEQUENCE(A1)");
    m._set("C1", "=A1*2");
    m.evaluate_headless();
    m._set("A1", "4");
    (m, vec![(0, 1, 1)])
}

/// An array formula written after the calculation is found when the
/// dependency index is built.
fn array_added_after_calculation() -> (Model<'static>, Edits) {
    let mut m = new_empty_model();
    m._set("A1", "3");
    m._set("C1", "=A1+1");
    m.evaluate_headless();
    m.set_user_array_formula(0, 1, 2, 1, 1, "=A1*2").unwrap();
    (m, vec![(0, 1, 2)])
}

fn circular_baseline() -> (Model<'static>, Edits) {
    let mut m = new_empty_model();
    m._set("A1", "=A1+1");
    m._set("B1", "5");
    m._set("C1", "=B1");
    m.evaluate_headless();
    m._set("B1", "6");
    (m, vec![(0, 1, 2)])
}

fn settings_written_directly() -> (Model<'static>, Edits) {
    let mut m = new_empty_model();
    m._set("A1", "1");
    m._set("B1", "=A1+1");
    m.evaluate_headless();
    m.workbook.settings.iterative_calculation.maximum_iterations = 7;
    m._set("A1", "2");
    (m, vec![(0, 1, 1)])
}

/// B1 feeds the cycle in A1: only a new iteration can calculate it.
fn iteration_edit_reaches_cycle() -> (Model<'static>, Edits) {
    let mut m = new_empty_model();
    m._set("A1", "=A1/2+B1");
    m._set("B1", "10");
    m.set_iterative_calculation(true, 100, 1e-9).unwrap();
    assert!(m.evaluation_report().converged);
    m._set("B1", "20");
    (m, vec![(0, 1, 2)])
}

/// The converged iteration was retired without its report: here by a
/// crate-internal write that bypasses `set_require_two_iterative_passes`.
fn iteration_baseline_retired() -> (Model<'static>, Edits) {
    let mut m = new_empty_model();
    m._set("A1", "=A1/2+10");
    m._set("B1", "10");
    m._set("C1", "=B1*2");
    m.set_iterative_calculation(true, 100, 1e-9).unwrap();
    assert!(m.evaluation_report().converged);
    m.evaluation.require_two_iterative_passes = false;
    m._set("B1", "20");
    (m, vec![(0, 1, 2)])
}

/// The range in the formula always contains the formula, but only a lookup
/// that reaches it is a cycle.
fn lookup_reaches_itself() -> (Model<'static>, Edits) {
    let mut m = new_empty_model();
    m._set("A1", "1");
    m._set("B1", "2");
    m._set("A2", "10");
    m._set("B2", "=HLOOKUP(A3,A1:B2,2,FALSE)");
    m._set("A3", "1");
    m.evaluate_headless();
    m._set("A3", "2");
    (m, vec![(0, 3, 1)])
}

/// B1 is recalculated before D1 and reads where D1 then spills.
fn spill_over_an_earlier_read() -> (Model<'static>, Edits) {
    let mut m = new_empty_model();
    m._set("A1", "1");
    m._set("B1", "=A1+SUM(D2:D5)");
    m._set("D1", "=SEQUENCE(A1)");
    m.evaluate_headless();
    assert!(m.evaluation_report().converged);
    m._set("A1", "3");
    (m, vec![(0, 1, 1)])
}

#[test]
fn incremental_fallback_discards_speculative_spill_ownership() {
    use crate::cell::CellValue;
    use crate::types::Cell;

    let mut incremental = new_empty_model();
    incremental._set("A1", "=SUM(A2)");
    incremental._set("B1", "=SEQUENCE(D1,1,10)");
    incremental._set("A2", "=SEQUENCE(1,D1,20)");
    incremental._set("D1", "1");
    // C2 is an explicit blank and D2 is absent. Only the losing spill
    // would write either of them.
    incremental.workbook.worksheets[0]
        .sheet_data
        .set_cell(2, 3, Cell::EmptyCell { s: 1 });
    assert!(incremental.calculate().converged());
    let mut full = incremental.fork_evaluation_session().unwrap();
    incremental._set("D1", "4");
    full._set("D1", "4");
    let outcome = incremental.calculate_incremental(&[(0, 1, 4)]);
    assert_eq!(
        outcome.path,
        CalculationPath::Fallback {
            reason: IncrementalFallback::BecameArray,
        }
    );
    assert_eq!(outcome.report, full.calculate().report);
    let sheet = &incremental.workbook.worksheets[0];
    assert_eq!(
        incremental.get_cell_value_by_index(0, 2, 2).unwrap(),
        CellValue::Number(11.0)
    );
    assert_eq!(incremental._get_text("A2"), "#SPILL!");
    assert!(matches!(
        sheet.cell(2, 2).as_deref(),
        Some(Cell::SpillCell { a: (1, 2), .. })
    ));
    assert_eq!(sheet.cell(2, 3).as_deref(), Some(&Cell::EmptyCell { s: 1 }));
    assert!(sheet.cell(2, 4).is_none());
    assert_eq!(sheet.sheet_data, full.workbook.worksheets[0].sheet_data);
}

fn scalar_grows_into_spill() -> (Model<'static>, Edits) {
    let mut m = new_empty_model();
    m._set("A1", "1");
    m._set("B1", "=SEQUENCE(A1)");
    m._set("D1", "=SUM(B1:B5)");
    m.evaluate_headless();
    m._set("A1", "3");
    (m, vec![(0, 1, 1)])
}

/// A spill outside the recalculated cells: B5 became a spilling formula
/// without being reported as an edit, and C1 reads it.
fn unreported_formula_spills() -> (Model<'static>, Edits) {
    let mut m = new_empty_model();
    m._set("A1", "1");
    m._set("B5", "0");
    m._set("C1", "=A1+B5");
    m.evaluate_headless();
    m._set("B5", "=SEQUENCE(2)");
    m._set("A1", "2");
    (m, vec![(0, 1, 1)])
}

fn lambda_recursion_after_edit() -> (Model<'static>, Edits) {
    let mut m = new_empty_model();
    m.set_max_lambda_depth(8);
    m._set("A1", "1");
    m._set("B1", &format!("=IF(A1=1,0,{})", nested_lambdas()));
    m.evaluate_headless();
    assert!(m.evaluation_report().converged);
    m._set("A1", "2");
    (m, vec![(0, 1, 1)])
}

#[test]
fn calculate_reports_full_path() {
    let mut m = new_empty_model();
    m._set("A1", "2");
    m._set("B1", "=A1*3");
    let outcome = m.calculate();
    assert_eq!(outcome.path, CalculationPath::Full);
    assert!(outcome.converged());
    assert_eq!(outcome.check(), Ok(()));
    assert_eq!(&outcome.report, m.evaluation_report());
    assert_eq!(m._get_text("B1"), "6");

    // An evaluated baseline still takes the full path.
    m._set("A1", "3");
    let outcome = m.calculate();
    assert_eq!(outcome.path, CalculationPath::Full);
    assert_eq!(m._get_text("B1"), "9");
    assert_eq!(m.evaluation.full_evaluations, 2);
}

#[test]
fn incremental_reports_recomputed_count_and_index_rebuild() {
    let mut m = new_empty_model();
    m._set("A1", "1");
    m._set("B1", "=A1+1");
    m._set("C1", "=B1+1");
    m._set("D1", "5");
    m._set("E1", "=D1*2");
    assert!(m.calculate().converged());

    m._set("A1", "2");
    let outcome = m.calculate_incremental(&[(0, 1, 1)]);
    assert_eq!(
        outcome.path,
        CalculationPath::Incremental {
            recomputed: 2,
            index_rebuilt: true,
        }
    );
    assert_eq!(outcome.check(), Ok(()));
    assert_eq!(&outcome.report, m.evaluation_report());
    assert_eq!(m._get_text("C1"), "4");

    m._set("A1", "3");
    let outcome = m.calculate_incremental(&[(0, 1, 1)]);
    assert_eq!(
        outcome.path,
        CalculationPath::Incremental {
            recomputed: 2,
            index_rebuilt: false,
        }
    );
    assert_eq!(m._get_text("C1"), "5");

    // Replacing a formula rebuilds the index.
    m._set("B1", "=A1*10");
    let outcome = m.calculate_incremental(&[(0, 1, 2)]);
    assert_eq!(
        outcome.path,
        CalculationPath::Incremental {
            recomputed: 2,
            index_rebuilt: true,
        }
    );
    assert_eq!(m._get_text("C1"), "31");

    let outcome = m.calculate_incremental(&[(0, 1, 4)]);
    assert_eq!(
        outcome.path,
        CalculationPath::Incremental {
            recomputed: 1,
            index_rebuilt: false,
        }
    );
    let outcome = m.calculate_incremental(&[]);
    assert_eq!(
        outcome.path,
        CalculationPath::Incremental {
            recomputed: 0,
            index_rebuilt: false,
        }
    );
    assert_eq!(m.evaluation.full_evaluations, 1);
    assert_eq!(m.evaluation.dependency_index_builds, 2);
}

#[test]
fn each_fallback_reason_is_reported() {
    use IncrementalFallback::*;
    type Setup = fn() -> (Model<'static>, Edits);
    let cases: [(IncrementalFallback, &str, Setup); 15] = [
        (NotEvaluated, "never evaluated", never_evaluated),
        (UnsuccessfulBaseline, "failed baseline", failed_baseline),
        (ArrayFormulas, "spilling baseline", spilling_baseline),
        (
            ArrayFormulas,
            "array added after calculation",
            array_added_after_calculation,
        ),
        (CircularBaseline, "circular baseline", circular_baseline),
        (
            SettingsChanged,
            "settings written directly",
            settings_written_directly,
        ),
        (
            IterationBaselineUnavailable,
            "iteration baseline retired",
            iteration_baseline_retired,
        ),
        (
            EditsReachCycles,
            "iteration edit reaches cycle",
            iteration_edit_reaches_cycle,
        ),
        (
            IterationReuseUnsafe,
            "changed formula beside a cycle",
            || {
                let mut m = new_empty_model();
                m._set("A1", "=A1/2+10");
                m._set("B1", "=1");
                m.set_iterative_calculation(true, 100, 1e-9).unwrap();
                m._set("B1", "=2");
                (m, vec![(0, 1, 2)])
            },
        ),
        (
            CycleDetected,
            "lookup reaches itself",
            lookup_reaches_itself,
        ),
        (
            SpillRestart,
            "spill over an earlier read",
            spill_over_an_earlier_read,
        ),
        (
            BecameArray,
            "scalar grows into spill",
            scalar_grows_into_spill,
        ),
        (
            SpillChanged,
            "unreported formula spills",
            unreported_formula_spills,
        ),
        (
            RecursionLimit,
            "lambda recursion after edit",
            lambda_recursion_after_edit,
        ),
        (NotEvaluated, "baseline without formulas", || {
            let mut m = new_empty_model();
            m._set("A1", "1");
            m.evaluate_headless();
            m._set("A1", "2");
            (m, vec![(0, 1, 1)])
        }),
    ];
    let mut reported = HashSet::new();
    for (reason, name, setup) in cases {
        let (mut incremental, edits) = setup();
        let full_evaluations = incremental.evaluation.full_evaluations;
        let outcome = incremental.calculate_incremental(&edits);
        assert_eq!(outcome.path, CalculationPath::Fallback { reason }, "{name}");
        assert_eq!(
            incremental.evaluation.full_evaluations,
            full_evaluations + 1,
            "{name}: exactly one full evaluation"
        );
        assert_eq!(&outcome.report, incremental.evaluation_report(), "{name}");
        // The fallback leaves what a full calculation leaves.
        let (mut full, _) = setup();
        let expected = full.calculate();
        assert_eq!(outcome.report, expected.report, "{name}");
        for cell in full.get_all_cells() {
            assert_eq!(
                incremental.get_cell_value_by_index(cell.index, cell.row, cell.column),
                full.get_cell_value_by_index(cell.index, cell.row, cell.column),
                "{name}: ({}, {}, {})",
                cell.index,
                cell.row,
                cell.column
            );
        }
        // The legacy API takes the same path and reports it as `None`.
        let (mut legacy, edits) = setup();
        assert!(
            legacy.evaluate_incremental_headless(&edits).is_none(),
            "{name}"
        );
        assert_eq!(legacy.evaluation_report(), &expected.report, "{name}");
        reported.insert(reason);
    }
    let expected: HashSet<_> = all_fallbacks().into_iter().collect();
    assert_eq!(reported, expected);
}

#[test]
fn outcome_check_returns_failure() {
    let mut m = new_empty_model();
    m._set("A1", "=A1+1");
    let outcome = m.calculate();
    assert!(!outcome.converged());
    assert_eq!(outcome.check(), Err(CalculationFailure::CircularReference));

    m.set_iterative_calculation(true, 3, 0.0).unwrap();
    let outcome = m.calculate_incremental(&[]);
    assert_eq!(
        outcome.path,
        CalculationPath::Fallback {
            reason: IncrementalFallback::UnsuccessfulBaseline
        }
    );
    assert_eq!(outcome.check(), Err(CalculationFailure::IterationLimit));

    // A report that did not converge without naming a failure counts as not
    // evaluated; a converged report passes.
    let mut outcome = CalculationOutcome {
        report: CalculationReport {
            failure: None,
            ..CalculationReport::default()
        },
        path: CalculationPath::Full,
    };
    assert_eq!(outcome.check(), Err(CalculationFailure::NotEvaluated));
    outcome.report.converged = true;
    assert_eq!(outcome.check(), Ok(()));
    let failure: Box<dyn std::error::Error> = Box::new(CalculationFailure::IterationLimit);
    assert!(failure.to_string().contains("iterations"));
}

#[test]
fn legacy_incremental_api_unchanged() {
    type Cell = (u32, i32, i32);
    // Fails to compile if the signature changes.
    let signature: fn(&mut Model<'static>, &[Cell]) -> Option<Vec<Cell>> =
        Model::evaluate_incremental_headless;
    let mut legacy = new_empty_model();
    let mut typed = new_empty_model();
    for m in [&mut legacy, &mut typed] {
        m._set("A1", "1");
        m._set("B1", "=A1+1");
        m._set("C1", "=B1*2");
        m._set("D1", "=Z9");
        m.evaluate_headless();
        m._set("A1", "5");
    }
    let dirty = signature(&mut legacy, &[(0, 1, 1)]).unwrap();
    assert_eq!(dirty, vec![(0, 1, 2), (0, 1, 3)]);
    let outcome = typed.calculate_incremental(&[(0, 1, 1)]);
    assert_eq!(
        outcome.path,
        CalculationPath::Incremental {
            recomputed: dirty.len(),
            index_rebuilt: true,
        }
    );
    assert_eq!(legacy.evaluation_report(), &outcome.report);
    assert_eq!(legacy._get_text("C1"), "12");
    assert_eq!(typed._get_text("C1"), "12");

    // The UI variant keeps its signature and result too.
    legacy._set("A1", "6");
    let dirty = legacy.evaluate_incremental(&[(0, 1, 1)]).unwrap();
    assert_eq!(dirty, vec![(0, 1, 2), (0, 1, 3)]);
    assert_eq!(legacy._get_text("C1"), "14");
}

#[test]
fn failure_codes_are_stable_unique_snake_case() {
    fn assert_snake_case(code: &str) {
        assert!(!code.is_empty());
        assert!(
            code.chars().all(|c| c.is_ascii_lowercase() || c == '_'),
            "{code}"
        );
        assert!(
            !code.starts_with('_') && !code.ends_with('_') && !code.contains("__"),
            "{code}"
        );
    }
    let failures: Vec<_> = all_failures()
        .into_iter()
        .map(|failure| {
            assert_snake_case(failure.code());
            let text = failure.to_string();
            assert!(!text.is_empty() && text != format!("{failure:?}"));
            failure.code()
        })
        .collect();
    assert_eq!(
        failures,
        [
            "invalid_settings",
            "circular_reference",
            "iteration_limit",
            "non_numeric_cycle",
            "non_finite_value",
            "cyclic_array",
            "recursion_limit",
            "volatile_cycle",
            "not_evaluated",
        ]
    );
    let fallbacks: Vec<_> = all_fallbacks()
        .into_iter()
        .map(|reason| {
            assert_snake_case(reason.code());
            let text = reason.to_string();
            assert!(!text.is_empty() && text != format!("{reason:?}"));
            reason.code()
        })
        .collect();
    assert_eq!(
        fallbacks,
        [
            "not_evaluated",
            "unsuccessful_baseline",
            "array_formulas",
            "circular_baseline",
            "settings_changed",
            "iteration_baseline_unavailable",
            "edits_reach_cycles",
            "iteration_reuse_unsafe",
            "cycle_detected",
            "spill_restart",
            "became_array",
            "spill_changed",
            "recursion_limit",
        ]
    );
    let kinds: Vec<_> = all_api_error_kinds()
        .into_iter()
        .map(|kind| {
            assert_snake_case(kind.code());
            assert_eq!(kind.to_string(), kind.code());
            kind.code()
        })
        .collect();
    assert_eq!(
        kinds,
        [
            "unknown_sheet",
            "invalid_reference",
            "invalid_settings",
            "formula_syntax",
            "formula_sheet_reference",
            "unknown_function",
            "unknown_name",
            "cell_not_editable",
        ]
    );
    for codes in [&failures, &fallbacks, &kinds] {
        let unique: HashSet<_> = codes.iter().collect();
        assert_eq!(unique.len(), codes.len());
    }
}
