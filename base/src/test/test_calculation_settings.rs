#![allow(clippy::unwrap_used)]
//! Cached results are only valid for the settings they were computed under.
//! `Model::workbook` is public, so settings can change without a setter; the
//! incremental path and session forks must notice.

use crate::expressions::types::Area;
use crate::inspect::ApiErrorKind;
use crate::test::util::new_empty_model;
use crate::types::{CalculationFailure, CalculationPath, DateSystem, IncrementalFallback};
use crate::Model;

fn converged_cycle() -> Model<'static> {
    let mut m = new_empty_model();
    m._set("A1", "=A1/2+10");
    m._set("B1", "1");
    m._set("C1", "=B1+1");
    m.set_iterative_calculation(true, 100, 1e-9).unwrap();
    assert!(m.evaluation_report().converged);
    assert_ne!(m._get_text("A1"), "#CIRC!");
    m
}

#[test]
fn direct_iterative_disable_after_converged_cycle_forces_full_evaluation() {
    let mut m = converged_cycle();
    m.workbook.settings.iterative_calculation.enabled = false;
    m.update_cell_with_number(0, 1, 2, 2.0).unwrap();
    // The edit does not reach the cycle; without the settings check the stale
    // iterated value of A1 survived and the report claimed success.
    assert!(m.evaluate_incremental_headless(&[(0, 1, 2)]).is_none());
    let report = m.evaluation_report();
    assert!(!report.converged);
    assert_eq!(report.failure, Some(CalculationFailure::CircularReference));
    assert_eq!(m._get_text("A1"), "#CIRC!");
    assert_eq!(m._get_text("C1"), "3");
}

#[test]
fn direct_iterative_disable_with_no_edits_forces_full_evaluation() {
    let mut m = converged_cycle();
    m.workbook.settings.iterative_calculation.enabled = false;
    assert!(m.evaluate_incremental_headless(&[]).is_none());
    assert_eq!(
        m.evaluation_report().failure,
        Some(CalculationFailure::CircularReference)
    );
}

#[test]
fn direct_date_system_write_forces_full_evaluation() {
    let mut m = new_empty_model();
    m.workbook.settings.date_system = DateSystem::Excel1900;
    m._set("A1", "36526");
    m._set("B1", "=YEAR(A1)");
    m._set("C1", "5");
    m._set("D1", "=C1*2");
    m.evaluate_headless();
    assert_eq!(m._get_text("B1"), "2000");
    m.workbook.settings.date_system = DateSystem::Excel1904;
    m.update_cell_with_number(0, 1, 3, 6.0).unwrap();
    assert!(m.evaluate_incremental_headless(&[(0, 1, 3)]).is_none());
    let year = m._get_text("B1");
    assert_eq!(m._get_text("D1"), "12");
    m.evaluate_headless();
    assert_eq!(m._get_text("B1"), year);
    assert_eq!(year, "2004");
}

#[test]
fn unchanged_settings_write_keeps_incremental_path() {
    let mut m = new_empty_model();
    m._set("A1", "1");
    m._set("B1", "=A1+1");
    m.evaluate_headless();
    let settings = m.workbook.settings.iterative_calculation.clone();
    m.workbook.settings.iterative_calculation = settings;
    m.update_cell_with_number(0, 1, 1, 2.0).unwrap();
    assert!(m.evaluate_incremental_headless(&[(0, 1, 1)]).is_some());
    assert_eq!(m._get_text("B1"), "3");
}

#[test]
fn fork_rejects_baseline_whose_settings_changed() {
    let mut m = new_empty_model();
    m._set("A1", "1");
    m._set("B1", "=A1+1");
    m.evaluate_headless();
    m.workbook.settings.iterative_calculation.maximum_iterations = 7;
    assert!(m.fork_evaluation_session().is_err());
    m.evaluate_headless();
    assert!(m.fork_evaluation_session().is_ok());
}

#[test]
fn fork_copies_fingerprint_and_detects_later_direct_write() {
    let base = converged_cycle();
    let mut fork = base.fork_evaluation_session().unwrap();
    fork.update_cell_with_number(0, 1, 2, 4.0).unwrap();
    fork.evaluate_incremental_headless(&[(0, 1, 2)]);
    assert!(fork.evaluation_report().converged);
    assert_eq!(fork._get_text("C1"), "5");
    fork.workbook.settings.iterative_calculation.enabled = false;
    assert!(fork.evaluate_incremental_headless(&[]).is_none());
    assert_eq!(
        fork.evaluation_report().failure,
        Some(CalculationFailure::CircularReference)
    );
    // The source session is unaffected.
    assert!(base.evaluation_report().converged);
}

#[test]
fn acyclic_fork_stays_incremental_with_unchanged_settings() {
    let mut m = new_empty_model();
    m._set("A1", "1");
    m._set("B1", "=A1*3");
    m.evaluate_headless();
    let mut fork = m.fork_evaluation_session().unwrap();
    fork.update_cell_with_number(0, 1, 1, 2.0).unwrap();
    assert!(fork.evaluate_incremental_headless(&[(0, 1, 1)]).is_some());
    assert_eq!(fork._get_text("B1"), "6");
}

#[test]
fn fork_inherits_the_effective_timezone_after_a_direct_settings_write() {
    let mut source = new_empty_model();
    // Noon UTC is already the next day in Kiritimati.
    source.set_calculation_time(Some(1_704_110_400_000));
    source._set("A1", "=TODAY()");
    source._set("B1", "=TODAY(\"Pacific/Kiritimati\")");
    source.calculate().check().unwrap();
    let expected = source.get_cell_result(0, 1, 1).unwrap();
    assert_ne!(expected, source.get_cell_result(0, 1, 2).unwrap());

    source.workbook.settings.tz = "Pacific/Kiritimati".to_string();
    let mut fork = source.fork_evaluation_session().unwrap();
    fork.calculate().check().unwrap();
    source.calculate().check().unwrap();
    assert_eq!(source.get_cell_result(0, 1, 1).unwrap(), expected);
    assert_eq!(fork.get_cell_result(0, 1, 1).unwrap(), expected);
}

#[test]
fn range_clear_after_full_evaluation_stays_incremental() {
    let mut m = new_empty_model();
    m._set("A1", "1");
    m._set("B1", "=A1+1");
    m.evaluate_headless();
    m.range_clear_contents(&Area {
        sheet: 0,
        row: 1,
        column: 1,
        width: 1,
        height: 1,
    })
    .unwrap();
    assert!(m.evaluate_incremental_headless(&[]).is_some());
    assert_eq!(m._get_text("B1"), "1");
}

#[test]
fn deferred_iterative_disable_falls_back_to_full_and_reports_circular() {
    let mut m = converged_cycle();
    assert_eq!(
        m.set_iterative_calculation_deferred(false, 100, 1e-9),
        Ok(true)
    );
    assert!(!m.get_iterative_calculation().enabled);
    // Nothing is calculated until asked.
    assert_eq!(
        m.evaluation_report().failure,
        Some(CalculationFailure::NotEvaluated)
    );
    assert_ne!(m._get_text("A1"), "#CIRC!");
    m.update_cell_with_number(0, 1, 2, 2.0).unwrap();
    let outcome = m.calculate_incremental(&[(0, 1, 2)]);
    assert_eq!(
        outcome.path,
        CalculationPath::Fallback {
            reason: IncrementalFallback::NotEvaluated
        }
    );
    assert_eq!(outcome.check(), Err(CalculationFailure::CircularReference));
    assert_eq!(m._get_text("A1"), "#CIRC!");
    assert_eq!(m._get_text("C1"), "3");
}

#[test]
fn deferred_setter_unchanged_is_noop() {
    let mut m = new_empty_model();
    m._set("A1", "1");
    m._set("B1", "=A1+1");
    m.evaluate_headless();
    let settings = m.get_iterative_calculation();
    let report = m.evaluation_report().clone();
    assert_eq!(
        m.set_iterative_calculation_deferred(
            settings.enabled,
            settings.maximum_iterations,
            settings.maximum_change
        ),
        Ok(false)
    );
    assert_eq!(m.get_iterative_calculation(), settings);
    assert_eq!(m.evaluation_report(), &report);
    assert!(m.evaluation_report().converged);
    m.update_cell_with_number(0, 1, 1, 2.0).unwrap();
    assert!(m.evaluate_incremental_headless(&[(0, 1, 1)]).is_some());
    assert_eq!(m._get_text("B1"), "3");

    // A converged iterative baseline is kept as well.
    let mut m = converged_cycle();
    let report = m.evaluation_report().clone();
    assert_eq!(
        m.set_iterative_calculation_deferred(true, 100, 1e-9),
        Ok(false)
    );
    assert_eq!(m.evaluation_report(), &report);
    assert!(m.fork_evaluation_session().is_ok());
}

#[test]
fn deferred_setter_rejects_invalid_without_mutation() {
    let mut m = converged_cycle();
    let settings = m.get_iterative_calculation();
    let report = m.evaluation_report().clone();
    for (enabled, maximum_iterations, maximum_change) in [
        (true, 0, 0.001),
        (false, 0, 0.001),
        (true, 32_768, 0.001),
        (true, 100, -1.0),
        (false, 100, f64::NAN),
        (true, 100, f64::INFINITY),
    ] {
        let error = m
            .set_iterative_calculation_deferred(enabled, maximum_iterations, maximum_change)
            .unwrap_err();
        assert_eq!(error.kind(), ApiErrorKind::InvalidSettings);
        assert_eq!(error.kind().code(), "invalid_settings");
        assert_eq!(error.position(), None);
        assert!(!error.message().is_empty());
        assert_eq!(error.to_string(), error.message());
        assert_eq!(String::from(error.clone()), error.to_string());
        assert_eq!(m.get_iterative_calculation(), settings);
        assert_eq!(m.evaluation_report(), &report);
    }
    assert!(m.fork_evaluation_session().is_ok());
    m.update_cell_with_number(0, 1, 2, 2.0).unwrap();
    assert!(m.calculate_incremental(&[(0, 1, 2)]).converged());
    assert_eq!(m._get_text("C1"), "3");
}

#[test]
fn deferred_setter_blocks_fork_until_recalculated() {
    let mut m = new_empty_model();
    m._set("A1", "1");
    m._set("B1", "=A1*2");
    m.evaluate_headless();
    assert!(m.fork_evaluation_session().is_ok());
    assert_eq!(
        m.set_iterative_calculation_deferred(false, 50, 0.01),
        Ok(true)
    );
    assert!(m.fork_evaluation_session().is_err());
    assert_eq!(m.calculate().check(), Ok(()));
    let mut fork = m.fork_evaluation_session().unwrap();
    assert_eq!(fork.get_iterative_calculation().maximum_iterations, 50);
    fork.update_cell_with_number(0, 1, 1, 4.0).unwrap();
    assert!(fork.evaluate_incremental_headless(&[(0, 1, 1)]).is_some());
    assert_eq!(fork._get_text("B1"), "8");
}
