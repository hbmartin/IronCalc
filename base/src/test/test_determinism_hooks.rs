#![allow(clippy::unwrap_used, clippy::panic)]

use crate::{
    cell::CellValue,
    cf_types::{CfRuleInput, ValueOperator},
    determinism::{seeded_draw, RandomState},
    expressions::types::CellReferenceIndex,
    mock_time::{clock_reads, with_advancing_time},
    test::util::new_empty_model,
    types::{CalculationFailure, Dxf, DxfFont},
    Model,
};

/// 2024-01-01 12:00:00 UTC, serial 45292.5.
const PINNED: i64 = 1_704_110_400_000;
const PINNED_SERIAL: f64 = 45_292.5;
/// The mock wall clock starts here and moves a day on every read.
const WALL: i64 = 1_679_356_799_000;
const DAY: i64 = 86_400_000;
const SEED: u64 = 42;

fn number(model: &Model, cell: &str) -> f64 {
    match model
        .get_cell_value_by_ref(&format!("Sheet1!{cell}"))
        .unwrap()
    {
        CellValue::Number(value) => value,
        other => panic!("{cell}: {other:?}"),
    }
}

/// The UTC serial NOW() gives for an instant, at second precision.
fn serial(ms: i64) -> f64 {
    let seconds = ms.div_euclid(1000);
    (seconds.div_euclid(86_400) + 25_569) as f64 + seconds.rem_euclid(86_400) as f64 / 86_400.0
}

fn at(row: i32, column: i32) -> CellReferenceIndex {
    CellReferenceIndex {
        sheet: 0,
        row,
        column,
    }
}

/// Every value in A1:F8, in row-major order.
fn snapshot(model: &Model) -> Vec<CellValue> {
    let mut values = Vec::new();
    for row in 1..=8 {
        for column in 1..=6 {
            values.push(model.get_cell_value_by_index(0, row, column).unwrap());
        }
    }
    values
}

fn bold_rule(formula: &str) -> CfRuleInput {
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

fn bold_at(model: &Model, row: i32, column: i32) -> bool {
    model
        .get_extended_style_for_cell(0, row, column)
        .unwrap()
        .style
        .font
        .b
}

#[test]
fn pinned_time_replaces_wall_clock_reads() {
    let mut model = new_empty_model();
    model._set("A1", "=NOW()");
    model._set("A2", "=TODAY()");
    model._set("A3", "=NOW(\"Pacific/Kiritimati\")");
    model._set("B1", "1");
    model._set("B2", "=A1+B1");
    assert_eq!(model.get_calculation_time(), None);
    model.set_calculation_time(Some(PINNED));
    assert_eq!(model.get_calculation_time(), Some(PINNED));
    with_advancing_time(WALL, DAY, || {
        model.evaluate();
        model.evaluate_headless();
        model.update_cell_with_number(0, 1, 2, 2.0).unwrap();
        assert!(model.evaluate_incremental(&[(0, 1, 2)]).is_some());
        assert_eq!(clock_reads(), 0);
    });
    assert_eq!(number(&model, "A1"), PINNED_SERIAL);
    assert_eq!(number(&model, "A2"), PINNED_SERIAL.floor());
    assert!((number(&model, "A3") - PINNED_SERIAL - 14.0 / 24.0).abs() < 1e-10);
    assert_eq!(number(&model, "B2"), PINNED_SERIAL + 2.0);
    assert_eq!(model.evaluation.display_timestamp, Some(PINNED));
}

#[test]
fn pinned_time_is_inherited_by_forks_and_can_be_released() {
    let mut model = new_empty_model();
    model._set("A1", "=NOW()");
    model.set_calculation_time(Some(PINNED));
    with_advancing_time(WALL, DAY, || {
        model.evaluate_headless();
        let mut fork = model.fork_evaluation_session().unwrap();
        assert_eq!(fork.get_calculation_time(), Some(PINNED));
        fork.evaluate_headless();
        assert!(fork.evaluate_incremental_headless(&[]).is_some());
        assert_eq!(number(&fork, "A1"), PINNED_SERIAL);
        assert_eq!(clock_reads(), 0);

        // Releasing invalidates nothing; the next calculation reads the clock.
        fork.set_calculation_time(None);
        assert_eq!(fork.get_calculation_time(), None);
        assert!(fork.evaluation_report().converged);
        assert!(fork.evaluate_incremental_headless(&[]).is_some());
        assert_eq!(number(&fork, "A1"), serial(WALL));
        assert_eq!(clock_reads(), 1);

        // The source keeps its pin.
        assert_eq!(model.get_calculation_time(), Some(PINNED));
        model.evaluate_headless();
        assert_eq!(number(&model, "A1"), PINNED_SERIAL);
        assert_eq!(clock_reads(), 1);

        // A fork of the released fork uses the wall clock too.
        let mut released = fork.fork_evaluation_session().unwrap();
        assert_eq!(released.get_calculation_time(), None);
        released.evaluate_headless();
        assert_eq!(number(&released, "A1"), serial(WALL + DAY));
        assert_eq!(clock_reads(), 2);

        // Pinning again takes effect at the next calculation.
        released.set_calculation_time(Some(PINNED + DAY));
        assert!(released.evaluation_report().converged);
        assert_eq!(number(&released, "A1"), serial(WALL + DAY));
        assert!(released.evaluate_incremental_headless(&[]).is_some());
        assert_eq!(number(&released, "A1"), PINNED_SERIAL + 1.0);
        assert_eq!(clock_reads(), 2);
    });
}

#[test]
fn pinned_time_feeds_formatting_and_display_timestamp() {
    let mut model = new_empty_model();
    model.set_calculation_time(Some(PINNED));
    model._set("A1", "=NOW()");
    model._set("B1", "1");
    // Creation took a wall-clock snapshot before the pin could be set; drop it.
    assert!(model.evaluation.display_timestamp.is_some());
    model.evaluation.display_timestamp = None;
    with_advancing_time(WALL, DAY, || {
        // A formatting snapshot of a model without one takes the pin.
        model
            .add_conditional_formatting(0, "B1", bold_rule("TODAY()=45292"))
            .unwrap();
        assert_eq!(model.evaluation.display_timestamp, Some(PINNED));
        assert!(bold_at(&model, 1, 2));

        model.evaluate();
        assert_eq!(number(&model, "A1"), PINNED_SERIAL);
        assert_eq!(model.evaluation.display_timestamp, Some(PINNED));
        assert!(bold_at(&model, 1, 2));

        // Redraws keep the instant of the displayed results...
        model.set_calculation_time(Some(PINNED + DAY));
        model.evaluate_conditional_formatting();
        assert_eq!(model.evaluation.display_timestamp, Some(PINNED));
        assert!(bold_at(&model, 1, 2));
        let mut fork = model.fork_evaluation_session().unwrap();
        fork.evaluate_conditional_formatting();
        assert!(bold_at(&fork, 1, 2));

        // ...until the next calculation.
        model.evaluate();
        assert_eq!(number(&model, "A1"), PINNED_SERIAL + 1.0);
        assert_eq!(model.evaluation.display_timestamp, Some(PINNED + DAY));
        assert!(!bold_at(&model, 1, 2));
        assert!(model.evaluate_incremental(&[]).is_some());
        assert!(!bold_at(&model, 1, 2));
        fork.evaluate();
        assert_eq!(fork.evaluation.display_timestamp, Some(PINNED + DAY));
        assert!(!bold_at(&fork, 1, 2));
        assert_eq!(clock_reads(), 0);
    });
}

#[test]
fn pinned_time_is_shared_by_iteration_and_fallbacks() {
    for cycle in ["=D1/2+A1", "=D1/2+INDIRECT(\"A1\")"] {
        let mut model = new_empty_model();
        model._set("A1", "=NOW()");
        model._set("D1", cycle);
        model.set_calculation_time(Some(PINNED));
        with_advancing_time(WALL, DAY, || {
            model.set_iterative_calculation(true, 100, 1e-9).unwrap();
            let report = model.evaluation_report();
            assert!(report.converged, "{cycle}: {report:?}");
            assert!(report.iterations > 1);
            assert_eq!(number(&model, "A1"), PINNED_SERIAL);
            assert!((number(&model, "D1") - 2.0 * PINNED_SERIAL).abs() < 2e-9);
            // Iterative workbooks fall back to full evaluation.
            assert!(model.evaluate_incremental(&[]).is_none());
            assert!(model.evaluation_report().converged);
            assert_eq!(number(&model, "A1"), PINNED_SERIAL);
            assert_eq!(clock_reads(), 0);
        });
    }

    // Spill restarts, cell-chain replay and the array fallback.
    let mut model = new_empty_model();
    model.set_max_evaluation_depth(1);
    model._set("A1", "=NOW()");
    model._set("B1", "=LET(x,C2,IF(x=0,RAND(),NOW()))");
    model._set("C1", "=SEQUENCE(2)");
    model._set("E1", "1");
    model._set("E2", "=E1+A1");
    model.set_calculation_time(Some(PINNED));
    with_advancing_time(WALL, DAY, || {
        model.evaluate_headless();
        assert!(model.evaluation_report().converged);
        assert!(model.evaluation.restarts_in_last_evaluation > 0);
        model.update_cell_with_number(0, 1, 5, 2.0).unwrap();
        assert!(model.evaluate_incremental_headless(&[(0, 1, 5)]).is_none());
        assert_eq!(number(&model, "A1"), PINNED_SERIAL);
        assert_eq!(number(&model, "B1"), PINNED_SERIAL);
        assert_eq!(number(&model, "E2"), PINNED_SERIAL + 2.0);
        assert_eq!(clock_reads(), 0);
    });
}

#[test]
fn seeded_draws_are_reproducible_across_models_forks_and_targets() {
    // Plain data. Test builds add a `Cell` counter, so only non-test models are `Sync`.
    fn assert_send<T: Send>() {}
    fn assert_plain<T: Copy + Send + Sync + 'static>() {}
    assert_send::<Model<'static>>();
    assert_plain::<crate::determinism::RandomState>();

    // Golden bits. The draw is integer arithmetic until the final exact
    // conversion, so every target, wasm32 included, must give these.
    for (seed, calculation, draw, bits) in [
        (SEED, 1, 0, 0x3FE6_AFB0_8958_8BFF_u64),
        (SEED, 1, 1, 0x3FE5_B058_47B2_18E5),
        (SEED, 2, 0, 0x3FE7_3F41_F54C_9C16),
        (7, 1, 0, 0x3FC1_5DEA_136C_23BC),
    ] {
        let value = seeded_draw(seed, calculation, at(1, 1), draw);
        assert_eq!(value.to_bits(), bits);
    }

    let build = || {
        let mut model = new_empty_model();
        model._set("A1", "=RAND()");
        model._set("A2", "=RAND()+RAND()");
        model._set("B1", "=RANDBETWEEN(1,1000000)");
        model._set("B2", "=SUM(RANDARRAY(2,3))");
        model._set("C1", "=A1*B1");
        model._set("D1", "1");
        model._set("D2", "=D1*RAND()");
        model.set_random_seed(Some(SEED));
        model
    };
    let mut model = build();
    model.evaluate_headless();
    assert_eq!(number(&model, "A1").to_bits(), 0x3FE6_AFB0_8958_8BFF);
    assert_eq!(
        number(&model, "A2"),
        seeded_draw(SEED, 1, at(2, 1), 0) + seeded_draw(SEED, 1, at(2, 1), 1)
    );
    let first = snapshot(&model);
    let mut other = build();
    other.evaluate_headless();
    assert_eq!(snapshot(&other), first);

    // A fork continues the calculation count of its source.
    let mut fork = model.fork_evaluation_session().unwrap();
    assert_eq!(fork.get_random_seed(), Some(SEED));
    fork.evaluate_headless();
    model.evaluate_headless();
    assert!(other.evaluate_incremental_headless(&[]).is_some());
    let second = snapshot(&model);
    assert_ne!(second, first);
    assert_eq!(snapshot(&fork), second);
    assert_eq!(snapshot(&other), second);
    assert_eq!(number(&model, "A1"), seeded_draw(SEED, 2, at(1, 1), 0));

    // Re-seeded per trial, a reused worker matches a fresh one.
    let mut reused = model.fork_evaluation_session().unwrap();
    for trial in [7_u64, 8, 9, 8] {
        let mut fresh = model.fork_evaluation_session().unwrap();
        for worker in [&mut reused, &mut fresh] {
            worker.set_random_seed(Some(trial));
            worker
                .update_cell_with_number(0, 1, 4, trial as f64)
                .unwrap();
            assert!(worker.evaluate_incremental_headless(&[(0, 1, 4)]).is_some());
        }
        assert_eq!(snapshot(&reused), snapshot(&fresh), "trial {trial}");
        assert_eq!(number(&fresh, "A1"), seeded_draw(trial, 1, at(1, 1), 0));
    }
}

#[test]
fn seeded_draws_do_not_depend_on_order_history_or_unwinding() {
    const FORMULAS: [(&str, &str); 11] = [
        ("A1", "=RAND()+B1"),
        ("B1", "=RAND()*2+C1"),
        ("C1", "=RANDBETWEEN(1,100)+RAND()"),
        ("D1", "=RAND()-RAND()+A1"),
        ("E1", "=RANDARRAY(2,2)"),
        ("A3", "=E2+RAND()"),
        ("B3", "=IF(RAND()<2,RAND(),0)+A1"),
        ("C3", "=LET(x,RAND(),x+RAND()+D1)"),
        ("D3", "=A3+B3+C3"),
        ("E4", "=F5+RAND()"),
        ("F5", "=RAND()"),
    ];
    let build = |reverse: bool, max_depth: Option<usize>| {
        let mut model = new_empty_model();
        if let Some(depth) = max_depth {
            model.set_max_evaluation_depth(depth);
        }
        let mut formulas = FORMULAS.to_vec();
        if reverse {
            formulas.reverse();
        }
        for (cell, formula) in formulas {
            model._set(cell, formula);
        }
        model.set_random_seed(Some(SEED));
        model.evaluate_headless();
        assert!(model.evaluation_report().converged);
        model
    };
    let model = build(false, None);
    let expected = snapshot(&model);

    // Each draw is keyed by its cell, whatever ran before or inside it.
    let draw = |row, column, index| seeded_draw(SEED, 1, at(row, column), index);
    let b1 = draw(1, 2, 0) * 2.0 + number(&model, "C1");
    assert_eq!(number(&model, "B1"), b1);
    assert_eq!(number(&model, "A1"), draw(1, 1, 0) + b1);
    assert_eq!(number(&model, "F2"), draw(1, 5, 3));
    assert_eq!(number(&model, "E4"), draw(5, 6, 0) + draw(4, 5, 0));

    assert_eq!(snapshot(&build(true, None)), expected);
    let unwound = build(false, Some(1));
    assert_eq!(snapshot(&unwound), expected);
    assert_eq!(snapshot(&build(true, Some(1))), expected);

    // Forks with different histories, seeded again, agree.
    let mut busy = model.fork_evaluation_session().unwrap();
    for seed in [1, 2, 3] {
        busy.set_random_seed(Some(seed));
        busy.evaluate_headless();
        busy.evaluate_headless();
    }
    busy.set_random_seed(Some(SEED));
    busy.evaluate_headless();
    let mut idle = unwound.fork_evaluation_session().unwrap();
    idle.set_random_seed(Some(SEED));
    assert!(idle.evaluate_incremental_headless(&[]).is_none());
    assert_eq!(snapshot(&busy), expected);
    assert_eq!(snapshot(&idle), expected);
}

#[test]
fn seeded_formatting_rules_repeat_across_redraws_and_priority_changes() {
    let mut model = new_empty_model();
    let state = RandomState {
        seed: Some(SEED),
        calculation: 1,
        draws: 0,
    };
    let draw = |rule, row, column, draw| {
        let rule_state = state.for_formatting_rule(0, rule);
        seeded_draw(rule_state.seed.unwrap(), 1, at(row, column), draw)
    };
    let first = draw(0, 1, 1, 0);
    let second = draw(0, 1, 1, 1);
    let midpoint = (first + second) / 2.0;
    assert!(midpoint > first.min(second) && midpoint < first.max(second));
    assert_ne!(first.to_bits(), draw(1, 1, 1, 0).to_bits());
    model._set("A1", "=RAND()");
    model.update_cell_with_number(0, 1, 2, midpoint).unwrap();
    model
        .update_cell_with_number(0, 1, 3, draw(1, 1, 1, 0))
        .unwrap();
    for row in 1..=2 {
        model
            .update_cell_with_number(0, row, 4, draw(2, row, 4, row as u32 - 1))
            .unwrap();
    }

    let threshold = |operator, formula2| CfRuleInput::CellIs {
        operator,
        formula: "RAND()".into(),
        formula2,
        format: Dxf {
            font: Some(DxfFont {
                b: Some(true),
                ..Default::default()
            }),
            ..Default::default()
        },
        stop_if_true: false,
    };
    model
        .add_conditional_formatting(
            0,
            "B1",
            threshold(ValueOperator::Between, Some("RAND()".into())),
        )
        .unwrap();
    model
        .add_conditional_formatting(0, "C1", threshold(ValueOperator::Equal, None))
        .unwrap();
    model
        .add_conditional_formatting(0, "D1:D2", bold_rule("RAND()=D1"))
        .unwrap();

    model.set_random_seed(Some(SEED));
    model.evaluate();
    for _ in 0..2 {
        for (row, column) in [(1, 2), (1, 3), (1, 4), (2, 4)] {
            assert!(bold_at(&model, row, column), "cell ({row}, {column})");
        }
        model.evaluate_conditional_formatting();
        model.raise_conditional_formatting_priority(0, 0).unwrap();
    }
    assert_eq!(
        number(&model, "A1").to_bits(),
        seeded_draw(SEED, 1, at(1, 1), 0).to_bits()
    );
    assert_eq!(model.get_random_seed(), Some(SEED));

    #[cfg(panic = "unwind")]
    {
        model.evaluation.display.cf_hook = Some(|| panic!("redraw interrupted"));
        assert!(std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            model.evaluate_conditional_formatting();
        }))
        .is_err());
        assert_eq!(model.get_random_seed(), Some(SEED));
    }
    model.calculate().check().unwrap();
    assert_eq!(
        number(&model, "A1").to_bits(),
        seeded_draw(SEED, 2, at(1, 1), 0).to_bits()
    );
}

#[test]
fn formatting_draws_distinguish_sheets_even_with_equal_intermediate_seeds() {
    let rule = |seed, sheet| {
        RandomState {
            seed: Some(seed),
            calculation: 1,
            draws: 0,
        }
        .for_formatting_rule(sheet, 0)
        .seed
        .unwrap()
    };
    assert_eq!(rule(0, 0), rule(1, 1));
    for draw in 0..4 {
        let first = seeded_draw(rule(0, 0), 1, at(1, 1), draw);
        let second = seeded_draw(
            rule(1, 1),
            1,
            CellReferenceIndex {
                sheet: 1,
                ..at(1, 1)
            },
            draw,
        );
        assert_ne!(first.to_bits(), second.to_bits());
    }
}

#[test]
fn randbetween_draws_only_in_the_inclusive_integer_interval() {
    let mut model = new_empty_model();
    model._set("A1", "=RANDBETWEEN(3,2)");
    model._set("A2", "=RANDBETWEEN(1.5,2.5)");
    model._set("A3", "=RANDBETWEEN(1.2,1.8)");
    model._set("A4", "=RANDBETWEEN(-2.5,-0.5)");
    model._set("A5", "=RANDBETWEEN(5,5)");
    for seed in 0..32 {
        model.set_random_seed(Some(seed));
        model.evaluate_headless();
        assert_eq!(model._get_text("A1"), "#NUM!");
        assert_eq!(number(&model, "A2"), 2.0);
        assert_eq!(model._get_text("A3"), "#NUM!");
        assert!([-2.0, -1.0].contains(&number(&model, "A4")));
        assert_eq!(number(&model, "A5"), 5.0);
    }
}

#[test]
fn seeded_incremental_matches_seeded_full() {
    let build = || {
        let mut model = new_empty_model();
        for row in 1..=8 {
            model
                .update_cell_with_number(0, row, 1, f64::from(row))
                .unwrap();
        }
        model._set("B1", "=A1*RAND()");
        model._set("B2", "=RANDBETWEEN(A2,A3+10)");
        model._set("B3", "=SUM(A1:A8)+RAND()");
        model._set("B4", "=OFFSET(A1,MOD(A4,8),0)+RAND()");
        model._set("B5", "=SUM(OFFSET(A1,0,0,A5,1))");
        model._set("B6", "=B1+B2+B4");
        model._set("C1", "=A6*2");
        model._set("C2", "=IF(A7>4,RAND(),A8)");
        model._set("C3", "=RAND()-RAND()");
        model._set("C4", "=C1+B5");
        model.set_random_seed(Some(SEED));
        model.evaluate_headless();
        model
    };
    let mut full = build();
    let mut incremental = build();
    assert_eq!(snapshot(&incremental), snapshot(&full));
    let mut state = 0x2545_F491_4F6C_DD1D_u64;
    for _ in 0..40 {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        let row = (state % 8) as i32 + 1;
        let value = ((state >> 8) % 8 + 1) as f64;
        for model in [&mut full, &mut incremental] {
            model.update_cell_with_number(0, row, 1, value).unwrap();
        }
        full.evaluate_headless();
        assert!(incremental
            .evaluate_incremental_headless(&[(0, row, 1)])
            .is_some());
        assert_eq!(snapshot(&incremental), snapshot(&full));
    }

    // A fallback inside an incremental call takes one calculation number.
    for model in [&mut full, &mut incremental] {
        model._set("D1", "=SEQUENCE(2)+RAND()");
    }
    full.evaluate_headless();
    assert!(incremental
        .evaluate_incremental_headless(&[(0, 1, 4)])
        .is_none());
    assert_eq!(snapshot(&incremental), snapshot(&full));
    full.evaluate_headless();
    assert!(incremental.evaluate_incremental_headless(&[]).is_none());
    assert_eq!(snapshot(&incremental), snapshot(&full));
}

#[test]
fn reseeding_restarts_the_calculation_sequence() {
    let mut model = new_empty_model();
    model._set("A1", "=RAND()");
    model._set("A2", "=RANDBETWEEN(1,1000000000)");
    assert_eq!(model.get_random_seed(), None);
    model.set_random_seed(Some(SEED));
    assert_eq!(model.get_random_seed(), Some(SEED));
    let run = |model: &mut Model| {
        model.evaluate_headless();
        snapshot(model)
    };
    let first: Vec<_> = (0..3).map(|_| run(&mut model)).collect();
    assert_ne!(first[0], first[1]);
    assert_ne!(first[1], first[2]);
    assert_eq!(number(&model, "A1"), seeded_draw(SEED, 3, at(1, 1), 0));

    // The same seed again restarts the sequence.
    model.set_random_seed(Some(SEED));
    let again: Vec<_> = (0..3).map(|_| run(&mut model)).collect();
    assert_eq!(again, first);

    // Seeding invalidates nothing.
    model.set_random_seed(Some(SEED));
    assert!(model.evaluation_report().converged);
    assert!(model.evaluate_incremental_headless(&[]).is_some());
    assert_eq!(snapshot(&model), first[0]);

    model.set_random_seed(Some(SEED + 1));
    assert_ne!(run(&mut model), first[0]);

    model.set_random_seed(None);
    assert_eq!(model.get_random_seed(), None);
    model.evaluate_headless();
    assert!((0.0..1.0).contains(&number(&model, "A1")));
}

#[test]
fn distinct_cells_and_calls_draw_distinct_values() {
    let mut model = new_empty_model();
    model._set("A1", "=RAND()-RAND()");
    model._set("B1", "=RAND()");
    model._set("C1", "=RAND()");
    model._set("A2", "=RANDARRAY(3,3)");
    model.set_random_seed(Some(SEED));
    model.evaluate_headless();
    assert_ne!(number(&model, "A1"), 0.0);
    assert_eq!(
        number(&model, "A1"),
        seeded_draw(SEED, 1, at(1, 1), 0) - seeded_draw(SEED, 1, at(1, 1), 1)
    );
    assert_ne!(number(&model, "B1"), number(&model, "C1"));

    // Row-major draws of the anchor.
    let mut values = Vec::new();
    for row in 2..=4 {
        for column in 1..=3 {
            let value = model.get_cell_value_by_index(0, row, column).unwrap();
            let CellValue::Number(value) = value else {
                panic!("{row}, {column}: {value:?}");
            };
            assert_eq!(value, seeded_draw(SEED, 1, at(2, 1), values.len() as u32));
            values.push(value);
        }
    }
    values.sort_by(f64::total_cmp);
    values.dedup();
    assert_eq!(values.len(), 9);

    let before = number(&model, "B1");
    model.evaluate_headless();
    assert_ne!(number(&model, "B1"), before);
}

#[test]
fn seeded_random_in_cycles_still_reports_volatile_cycle() {
    for cycle in [
        "=A1/2+RAND()",
        "=A1/2+RANDBETWEEN(1,10)",
        "=A1/2+SUM(RANDARRAY(2))",
    ] {
        let mut model = new_empty_model();
        model._set("A1", cycle);
        model.set_random_seed(Some(SEED));
        model.set_iterative_calculation(true, 100, 1e-9).unwrap();
        assert_eq!(
            model.evaluation_report().failure,
            Some(CalculationFailure::VolatileCycle),
            "{cycle}"
        );
    }

    // A draw outside the cycle keeps its value across passes.
    let mut model = new_empty_model();
    model._set("A1", "=RAND()");
    model._set("B1", "=B1/2+1");
    model.set_random_seed(Some(SEED));
    model.set_iterative_calculation(true, 100, 1e-9).unwrap();
    assert!(model.evaluation_report().converged);
    assert!(model.evaluation_report().iterations > 1);
    assert_eq!(number(&model, "A1"), seeded_draw(SEED, 1, at(1, 1), 0));
}

#[test]
fn seed_is_runtime_only() {
    let mut model = new_empty_model();
    model._set("A1", "=RAND()");
    model._set("A2", "=NOW()");
    model.evaluate();
    let bytes = model.to_bytes();
    model.set_random_seed(Some(SEED));
    model.set_calculation_time(Some(PINNED));
    assert_eq!(model.to_bytes(), bytes);

    model.evaluate();
    let loaded = Model::from_bytes(&model.to_bytes(), "en").unwrap();
    assert_eq!(loaded.get_random_seed(), None);
    assert_eq!(loaded.evaluation.random.calculation, 0);
    assert_eq!(loaded.get_calculation_time(), None);
    assert_eq!(number(&loaded, "A1"), number(&model, "A1"));
}
