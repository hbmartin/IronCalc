#![allow(clippy::unwrap_used)]
//! Recalculation plans: what an edit set makes dirty is searched once per
//! dependency index and reused, and the results never depend on whether a
//! plan was reused.

use crate::expressions::types::Area;
use crate::test::util::new_empty_model;
use crate::types::CalculationPath;
use crate::Model;

type Key = (u32, i32, i32);

const A1: Key = (0, 1, 1);
const D1: Key = (0, 1, 4);

/// `A1 -> B1 -> C1` and `D1 -> E1`.
fn two_chains() -> Model<'static> {
    let mut m = new_empty_model();
    m._set("A1", "1");
    m._set("B1", "=A1*2");
    m._set("C1", "=B1+1");
    m._set("D1", "5");
    m._set("E1", "=D1*2");
    assert!(m.calculate().converged());
    m
}

fn recomputed(m: &mut Model, edits: &[Key]) -> usize {
    match m.calculate_incremental(edits).path {
        CalculationPath::Incremental { recomputed, .. } => recomputed,
        path => panic!("expected an incremental pass, got {path:?}"),
    }
}

fn counters(m: &Model) -> (usize, usize) {
    (m.evaluation.plan_cache_hits, m.evaluation.plan_cache_misses)
}

fn area(row: i32, column: i32, width: i32, height: i32) -> Area {
    Area {
        sheet: 0,
        row,
        column,
        width,
        height,
    }
}

/// Every cell of `expected` has the same value in `actual`, and the reports
/// are equal.
pub(crate) fn assert_matches_full(actual: &Model, expected: &Model, context: &str) {
    assert_eq!(
        actual.evaluation_report(),
        expected.evaluation_report(),
        "{context}"
    );
    assert_eq!(
        actual.evaluation_report().residual.to_bits(),
        expected.evaluation_report().residual.to_bits(),
        "{context}: residual bits"
    );
    for model in [actual, expected] {
        for cell in model.get_all_cells() {
            let (sheet, row, column) = (cell.index, cell.row, cell.column);
            let actual_value = actual.get_cell_value_by_index(sheet, row, column);
            let expected_value = expected.get_cell_value_by_index(sheet, row, column);
            match (&actual_value, &expected_value) {
                (Ok(crate::cell::CellValue::Number(a)), Ok(crate::cell::CellValue::Number(b))) => {
                    assert_eq!(
                        a.to_bits(),
                        b.to_bits(),
                        "{context}: ({sheet}, {row}, {column})"
                    );
                }
                _ => assert_eq!(
                    actual_value, expected_value,
                    "{context}: ({sheet}, {row}, {column})"
                ),
            }
        }
    }
}

#[test]
fn repeated_edit_sets_reuse_one_plan() {
    let mut m = two_chains();
    for value in 2..7 {
        m._set("A1", &value.to_string());
        assert_eq!(recomputed(&mut m, &[A1]), 2);
        assert_eq!(m._get_text("C1"), (value * 2 + 1).to_string());
    }
    assert_eq!(counters(&m), (4, 1));
    assert_eq!(m.evaluation.plans.len(), 1);
    // A full evaluation drops the index, and the plans with it.
    m.evaluate_headless();
    assert_eq!(m.evaluation.plans.len(), 0);
    m._set("A1", "10");
    assert_eq!(recomputed(&mut m, &[A1]), 2);
    assert_eq!(counters(&m), (4, 2));
    assert_eq!(m._get_text("C1"), "21");
}

#[test]
fn edit_order_and_duplicates_share_a_plan() {
    let mut m = two_chains();
    m._set("A1", "2");
    m._set("D1", "3");
    assert_eq!(recomputed(&mut m, &[A1, D1]), 3);
    m._set("A1", "3");
    m._set("D1", "4");
    assert_eq!(recomputed(&mut m, &[D1, A1, A1]), 3);
    assert_eq!(counters(&m), (1, 1));
    assert_eq!(m._get_text("C1"), "7");
    assert_eq!(m._get_text("E1"), "8");
    // Sorted with a repeat, as well.
    assert_eq!(recomputed(&mut m, &[A1, A1, D1, D1]), 3);
    assert_eq!(counters(&m), (2, 1));
    // The legacy API reports the same sorted cells.
    m._set("A1", "4");
    assert_eq!(
        m.evaluate_incremental_headless(&[D1, A1]).unwrap(),
        vec![(0, 1, 2), (0, 1, 3), (0, 1, 5)]
    );
    assert_eq!(counters(&m), (3, 1));
}

#[test]
fn formula_edits_rebuild_the_index_and_retire_plans() {
    let mut m = two_chains();
    assert_eq!(recomputed(&mut m, &[A1]), 2);
    assert_eq!(recomputed(&mut m, &[D1]), 1);
    assert_eq!(m.evaluation.plans.len(), 2);
    let index = m.dependency_index.clone().unwrap();

    m._set("B1", "=A1*3+D1");
    let outcome = m.calculate_incremental(&[(0, 1, 2)]);
    assert_eq!(
        outcome.path,
        CalculationPath::Incremental {
            recomputed: 2,
            index_rebuilt: true
        }
    );
    assert!(!std::sync::Arc::ptr_eq(
        &index,
        m.dependency_index.as_ref().unwrap()
    ));
    // Only the plan made for the new index is left.
    assert_eq!(m.evaluation.plans.len(), 1);
    assert_eq!(counters(&m), (0, 3));
    assert_eq!(m._get_text("C1"), "9");

    // D1 now also reaches B1 and C1: the old plan would have missed them.
    m._set("D1", "6");
    assert_eq!(recomputed(&mut m, &[D1]), 3);
    assert_eq!(counters(&m), (0, 4));
    assert_eq!(m._get_text("C1"), "10");
    assert_eq!(m._get_text("E1"), "12");
}

#[test]
fn pending_clears_are_part_of_the_plan_key() {
    let mut m = new_empty_model();
    m._set("A1", "1");
    m._set("A2", "2");
    m._set("B1", "=A1+10");
    m._set("B2", "=A2+20");
    assert!(m.calculate().converged());

    m._set("A1", "3");
    m.range_clear_contents(&area(2, 1, 1, 1)).unwrap();
    // The key is [A1, A2]: the edit and the pending clear.
    assert_eq!(recomputed(&mut m, &[A1]), 2);
    assert_eq!(m._get_text("B1"), "13");
    assert_eq!(m._get_text("B2"), "20");
    assert_eq!(counters(&m), (0, 1));

    // The same cells given as edits share that plan.
    m._set("A1", "4");
    m._set("A2", "5");
    assert_eq!(recomputed(&mut m, &[(0, 2, 1), A1]), 2);
    assert_eq!(counters(&m), (1, 1));
    assert_eq!(m._get_text("B2"), "25");

    // Without the clear, A1 alone is another plan.
    m._set("A1", "6");
    assert_eq!(recomputed(&mut m, &[A1]), 1);
    assert_eq!(counters(&m), (1, 2));
    assert_eq!(m._get_text("B1"), "16");
    assert_eq!(m._get_text("B2"), "25");
}

#[test]
fn plan_cache_is_bounded() {
    let mut m = new_empty_model();
    for row in 1..=5 {
        m._set(&format!("A{row}"), &row.to_string());
        m._set(&format!("B{row}"), &format!("=A{row}*2"));
    }
    assert!(m.calculate().converged());
    for row in 1..=5 {
        assert_eq!(recomputed(&mut m, &[(0, row, 1)]), 1);
    }
    assert_eq!(m.evaluation.plans.len(), 4);
    assert_eq!(counters(&m), (0, 5));
    // The most recent plans are kept; the first one was dropped.
    assert_eq!(recomputed(&mut m, &[(0, 5, 1)]), 1);
    assert_eq!(recomputed(&mut m, &[(0, 2, 1)]), 1);
    assert_eq!(counters(&m), (2, 5));
    assert_eq!(recomputed(&mut m, &[(0, 1, 1)]), 1);
    assert_eq!(counters(&m), (2, 6));
    assert_eq!(m.evaluation.plans.len(), 4);
}

#[test]
fn forks_inherit_plans_without_sharing_later_ones() {
    let mut source = two_chains();
    assert_eq!(recomputed(&mut source, &[A1]), 2);
    let mut fork = source.fork_evaluation_session().unwrap();
    assert_eq!(counters(&fork), (0, 0));
    fork._set("A1", "7");
    assert_eq!(recomputed(&mut fork, &[A1]), 2);
    assert_eq!(counters(&fork), (1, 0));
    assert_eq!(fork._get_text("C1"), "15");

    assert_eq!(recomputed(&mut fork, &[D1]), 1);
    assert_eq!(counters(&fork), (1, 1));
    assert_eq!(fork.evaluation.plans.len(), 2);
    assert_eq!(source.evaluation.plans.len(), 1);

    // The source makes its own plan for D1.
    assert_eq!(recomputed(&mut source, &[D1]), 1);
    assert_eq!(counters(&source), (0, 2));
    assert_eq!(source._get_text("C1"), "3");
}

/// The cells of the randomized workbooks: inputs `A1:A6`, a lookup table in
/// `D1:E3`, formulas in `B` and `C`, and `F1`, whose formula is rewritten.
fn randomized_workbook(inputs: &[Option<f64>; 6], f1: &str) -> Model<'static> {
    let mut m = new_empty_model();
    for (row, value) in inputs.iter().enumerate() {
        if let Some(value) = value {
            m.update_cell_with_number(0, row as i32 + 1, 1, *value)
                .unwrap();
        }
    }
    for row in 1..=3 {
        m._set(&format!("D{row}"), &row.to_string());
        m._set(&format!("E{row}"), &(row * 10).to_string());
    }
    m._set("B1", "=A1+A2");
    m._set("B2", "=IF(A3>500,B1,A4)");
    m._set("B3", "=SUM(A1:A6)");
    m._set("B4", "=B3*RAND()");
    m._set("B5", "=OFFSET(A1,MOD(A5,3),0)");
    m._set("C1", "=B1*B2+B5");
    m._set("C2", "=VLOOKUP(MOD(A6,3)+1,D1:E3,2,FALSE)");
    m._set("C3", "=C1+C2+B4+F1");
    m._set("F1", f1);
    m
}

/// A pseudo-random sequence for the randomized tests.
pub(crate) struct Lcg(pub(crate) u64);

impl Lcg {
    pub(crate) fn next(&mut self, bound: u64) -> u64 {
        self.0 = self
            .0
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1_442_695_040_888_963_407);
        (self.0 >> 33) % bound
    }
}

#[test]
fn randomized_plan_reuse_matches_full_evaluation() {
    let formulas = ["=A1*2", "=A2*3+B3", "=C2-1"];
    let edit_sets: [&[i32]; 6] = [
        &[1],
        &[1, 2],
        &[3, 4],
        &[5, 6],
        &[1, 2, 3, 4, 5, 6],
        &[2, 5],
    ];
    let mut inputs = [
        Some(1.0),
        Some(2.0),
        Some(600.0),
        Some(4.0),
        Some(5.0),
        Some(6.0),
    ];
    let mut f1 = formulas[0];
    let mut m = randomized_workbook(&inputs, f1);
    m.set_random_seed(Some(0));
    assert!(m.calculate().converged());
    let mut random = Lcg(42);
    let mut fallbacks = 0;
    for step in 1..=150 {
        let mut edits: Vec<Key> = Vec::new();
        for &row in edit_sets[random.next(edit_sets.len() as u64) as usize] {
            let value = random.next(1000) as f64;
            inputs[row as usize - 1] = Some(value);
            m.update_cell_with_number(0, row, 1, value).unwrap();
            edits.push((0, row, 1));
        }
        match random.next(12) {
            0 => {
                let row = 1 + random.next(6) as i32;
                inputs[row as usize - 1] = None;
                m.range_clear_contents(&area(row, 1, 1, 1)).unwrap();
            }
            1 => {
                f1 = formulas[random.next(formulas.len() as u64) as usize];
                m._set("F1", f1);
                edits.push((0, 1, 6));
            }
            _ => {}
        }
        // Order and repeats are the caller's business.
        if random.next(2) == 0 {
            edits.reverse();
        }
        if random.next(4) == 0 {
            edits.push(edits[0]);
        }
        m.set_random_seed(Some(step));
        let outcome = m.calculate_incremental(&edits);
        if matches!(outcome.path, CalculationPath::Fallback { .. }) {
            fallbacks += 1;
        }
        let mut fresh = randomized_workbook(&inputs, f1);
        fresh.set_random_seed(Some(step));
        assert!(fresh.calculate().converged());
        assert_matches_full(&m, &fresh, &format!("step {step}"));
    }
    assert_eq!(fallbacks, 0);
    let (hits, misses) = counters(&m);
    assert!(hits > 50, "hits {hits}, misses {misses}");
}

/// The order recorded in the plan for the most recent edit set.
fn recorded_order(m: &Model) -> Option<Vec<Key>> {
    m.evaluation.plans.plans()[0].order().map(<[Key]>::to_vec)
}

#[test]
fn recorded_order_eliminates_unwinds_on_repeat() {
    let mut m = new_empty_model();
    m.set_max_evaluation_depth(16);
    // A1 reads A2, ..., A300 reads B1: in row order, evaluating A1 first
    // recurses through the whole chain.
    for row in 1..300 {
        m._set(&format!("A{row}"), &format!("=A{}+1", row + 1));
    }
    m._set("A300", "=B1");
    m._set("B1", "1");
    assert!(m.calculate().converged());
    let b1 = (0, 1, 2);

    m._set("B1", "2");
    let unwinds = m.evaluation.unwinds;
    assert_eq!(recomputed(&mut m, &[b1]), 300);
    assert!(m.evaluation.unwinds > unwinds);
    assert_eq!(m._get_text("A1"), "301");
    let chain_bottom_up: Vec<Key> = (1..=300).rev().map(|row| (0, row, 1)).collect();
    assert_eq!(recorded_order(&m), Some(chain_bottom_up.clone()));

    for value in 3..6 {
        m._set("B1", &value.to_string());
        let unwinds = m.evaluation.unwinds;
        assert_eq!(recomputed(&mut m, &[b1]), 300);
        assert_eq!(m.evaluation.unwinds, unwinds, "B1 = {value}");
        assert_eq!(m._get_text("A1"), (value + 299).to_string());
    }
    assert_eq!(counters(&m), (3, 1));
    assert_eq!(recorded_order(&m), Some(chain_bottom_up));
}

#[test]
fn recorded_order_is_only_a_hint_when_branches_change() {
    fn build(a1: &str) -> Model<'static> {
        let mut m = new_empty_model();
        m._set("A1", a1);
        // B1 reads C1 only when A1 is not 1, C1 reads B1 only when it is.
        m._set("B1", "=IF($A$1=1,0,C1)");
        m._set("C1", "=IF($A$1=1,B1,0)+A1");
        m._set("D1", "=B1*10+C1");
        assert!(m.calculate().converged());
        m
    }
    let mut m = build("3");
    m._set("A1", "1");
    assert_eq!(recomputed(&mut m, &[A1]), 3);
    let recorded = vec![(0, 1, 2), (0, 1, 3), (0, 1, 4)];
    assert_eq!(recorded_order(&m), Some(recorded.clone()));
    assert_matches_full(&m, &build("1"), "A1 = 1");

    // Now B1 reads C1, which the recorded order evaluates after it.
    for value in ["2", "1", "5"] {
        m._set("A1", value);
        assert_eq!(recomputed(&mut m, &[A1]), 3);
        assert_matches_full(&m, &build(value), value);
        assert_eq!(recorded_order(&m), Some(recorded.clone()), "{value}");
    }
    assert_eq!(m._get_text("D1"), "55");
}

#[test]
fn recorded_order_is_discarded_on_fallback() {
    let mut m = new_empty_model();
    m._set("A1", "1");
    m._set("B1", "2");
    m._set("A2", "10");
    // The lookup reaches its own cell when A3 is 2.
    m._set("B2", "=HLOOKUP(A3,A1:B2,2,FALSE)");
    m._set("A3", "1");
    m._set("C1", "=A3*2");
    assert!(m.calculate().converged());
    let a3 = (0, 3, 1);

    m._set("A3", "2");
    let outcome = m.calculate_incremental(&[a3]);
    assert!(matches!(outcome.path, CalculationPath::Fallback { .. }));
    assert_eq!(counters(&m), (0, 1));
    // The fallback kept the index and the plan, but not what the failed
    // pass recorded.
    assert_eq!(m.evaluation.plans.len(), 1);
    assert_eq!(recorded_order(&m), None);

    // Back to a converged baseline (a fallback, as the last one failed),
    // then the first pass that succeeds records, on a plan reused.
    m._set("A3", "1");
    assert!(m.calculate_incremental(&[a3]).converged());
    assert_eq!(recorded_order(&m), None);
    assert_eq!(recomputed(&mut m, &[a3]), 2);
    assert_eq!(counters(&m), (1, 1));
    let order = recorded_order(&m).unwrap();
    assert_eq!(order.len(), 2);
    assert!(order.contains(&(0, 2, 2)) && order.contains(&(0, 1, 3)));
    assert_eq!(m._get_text("B2"), "10");
    assert_eq!(m._get_text("C1"), "2");
}

fn fallback_reason(outcome: crate::types::CalculationOutcome) -> crate::types::IncrementalFallback {
    match outcome.path {
        CalculationPath::Fallback { reason } => reason,
        path => panic!("expected a fallback, got {path:?}"),
    }
}

#[test]
fn internal_fallbacks_retain_a_validated_index() {
    use crate::types::IncrementalFallback::{CircularBaseline, CycleDetected};
    use std::sync::Arc;
    let mut m = new_empty_model();
    m._set("A1", "1");
    m._set("B1", "2");
    m._set("A2", "10");
    m._set("B2", "=HLOOKUP(A3,A1:B2,2,FALSE)");
    m._set("A3", "1");
    m._set("C1", "=A3*2");
    assert!(m.calculate().converged());
    let a3 = (0, 3, 1);
    assert_eq!(recomputed(&mut m, &[a3]), 2);
    let index = m.dependency_index.clone().unwrap();
    let builds = m.evaluation.dependency_index_builds;

    // The pass meets a cycle: the full evaluation keeps the index it was
    // given, and the plan made for it.
    m._set("A3", "2");
    assert_eq!(
        fallback_reason(m.calculate_incremental(&[a3])),
        CycleDetected
    );
    assert!(Arc::ptr_eq(&index, m.dependency_index.as_ref().unwrap()));
    assert_eq!(m.evaluation.plans.len(), 1);
    // A baseline fallback keeps it too, once checked against the edits.
    m._set("A3", "1");
    assert_eq!(
        fallback_reason(m.calculate_incremental(&[a3])),
        CircularBaseline
    );
    assert!(Arc::ptr_eq(&index, m.dependency_index.as_ref().unwrap()));
    assert_eq!(m._get_text("B2"), "10");
    m._set("A3", "1");
    let outcome = m.calculate_incremental(&[a3]);
    assert_eq!(
        outcome.path,
        CalculationPath::Incremental {
            recomputed: 2,
            index_rebuilt: false
        }
    );
    assert_eq!(m.evaluation.dependency_index_builds, builds);
    assert_eq!(counters(&m), (2, 1));

    // An edit the index does not match is not kept.
    m._set("A3", "2");
    assert_eq!(
        fallback_reason(m.calculate_incremental(&[a3])),
        CycleDetected
    );
    m._set("A3", "1");
    m._set("C1", "=A3*3");
    assert_eq!(
        fallback_reason(m.calculate_incremental(&[a3, (0, 1, 3)])),
        CircularBaseline
    );
    assert!(m.dependency_index.is_none());
    assert_eq!(m.evaluation.plans.len(), 0);
    assert_eq!(m._get_text("C1"), "3");
    let outcome = m.calculate_incremental(&[a3]);
    assert_eq!(
        outcome.path,
        CalculationPath::Incremental {
            recomputed: 2,
            index_rebuilt: true
        }
    );
    assert_eq!(m.evaluation.dependency_index_builds, builds + 1);
}

#[test]
fn public_full_evaluation_still_rebuilds_the_index() {
    let mut m = two_chains();
    assert_eq!(recomputed(&mut m, &[A1]), 2);
    assert!(m.dependency_index.is_some());
    m.evaluate_headless();
    assert!(m.dependency_index.is_none());
    assert_eq!(m.evaluation.plans.len(), 0);
    let outcome = m.calculate_incremental(&[A1]);
    assert_eq!(
        outcome.path,
        CalculationPath::Incremental {
            recomputed: 2,
            index_rebuilt: true
        }
    );
    assert!(m.calculate().converged());
    assert!(m.dependency_index.is_none());
    assert_eq!(m.evaluation.plans.len(), 0);
    let builds = m.evaluation.dependency_index_builds;
    let outcome = m.calculate_incremental(&[A1]);
    assert_eq!(
        outcome.path,
        CalculationPath::Incremental {
            recomputed: 2,
            index_rebuilt: true
        }
    );
    assert_eq!(m.evaluation.dependency_index_builds, builds + 1);
}

#[test]
fn fallback_to_arrays_drops_the_index() {
    let mut m = new_empty_model();
    m._set("A1", "1");
    m._set("B1", "=SEQUENCE(A1)");
    m._set("D1", "=SUM(B1:B5)");
    assert!(m.calculate().converged());
    assert_eq!(recomputed(&mut m, &[]), 0);
    assert!(m.dependency_index.is_some());
    assert_eq!(m.evaluation.plans.len(), 1);
    m._set("A1", "3");
    assert_eq!(
        fallback_reason(m.calculate_incremental(&[A1])),
        crate::types::IncrementalFallback::BecameArray
    );
    assert!(m.dependency_index.is_none());
    assert_eq!(m.evaluation.plans.len(), 0);
    assert_eq!(m._get_text("D1"), "6");
}
