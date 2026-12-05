//! Synthetic release benchmark; no workbook fixtures or wall-clock assertions.
//! Run: cargo run --release -p ironcalc_base --example calculation_benchmark
//!
//! Two sections. The first edits one cell of small synthetic sheets. The
//! second runs Monte Carlo trials the way an embedding server does: a primed
//! baseline is forked into two workers, and every trial writes nine inputs
//! and recalculates, fully or incrementally. Timings are indicative only; the
//! deterministic columns (fallbacks, cells recomputed, index rebuilds, failed
//! trials and the full-versus-incremental output comparison) are what a
//! regression check should read. `BENCH_TRIALS` sets a positive trial count per
//! worker (default 12), `BENCH_ONLY=mc` skips the first section and `BENCH_FILTER`
//! runs only the Monte Carlo scenarios whose name contains it.
#![allow(clippy::unwrap_used, clippy::print_stdout, clippy::expect_used)]
use ironcalc_base::cell::CellValue;
use ironcalc_base::types::{CalculationFailure, CalculationPath};
use ironcalc_base::Model;
use std::collections::BTreeMap;
use std::time::Instant;

fn model(kind: &str, rows: i32) -> Model<'static> {
    let mut m = Model::new_empty("benchmark", "en", "UTC", "en").unwrap();
    for row in 1..=rows {
        m.set_user_input(0, row, 1, "1".into()).unwrap();
        let formula = if kind.starts_with("running totals") {
            format!("=SUM(A$1:A{row})")
        } else {
            format!("=A{row}*2")
        };
        m.set_user_input(0, row, 2, formula).unwrap();
    }
    match kind {
        "scalar LET" => m.set_user_input(0, 1, 4, "=LET(x,A1,x*2)".into()).unwrap(),
        "real spill" => m.set_user_input(0, 1, 4, "=SEQUENCE(2)".into()).unwrap(),
        "small cycle" => {
            m.set_user_input(0, 1, 4, "=D1/2+10".into()).unwrap();
            m.set_iterative_calculation(true, 100, 1e-9).unwrap();
        }
        _ => {}
    }
    m.evaluate_headless();
    assert!(m.evaluation_report().converged);
    m
}
fn measure(base: &Model, incremental: bool, edits: i32, edited_row: i32) -> (f64, usize) {
    let mut times = Vec::new();
    let mut fallback = 0;
    for _ in 0..5 {
        let mut m = base.fork_evaluation_session().unwrap();
        if incremental {
            m.evaluate_incremental_headless(&[]);
        }
        let start = Instant::now();
        let mut n = 0;
        for edit in 0..edits {
            m.update_cell_with_number(0, edited_row, 1, (edit + 2) as f64)
                .unwrap();
            if incremental {
                n += usize::from(
                    m.evaluate_incremental_headless(&[(0, edited_row, 1)])
                        .is_none(),
                );
            } else {
                m.evaluate_headless();
            }
            assert!(m.evaluation_report().converged);
        }
        times.push(start.elapsed().as_secs_f64() * 1000.0);
        fallback = n;
    }
    times.sort_by(f64::total_cmp);
    (times[2], fallback)
}

// ---------------------------------------------------------------------------
// Monte Carlo section
// ---------------------------------------------------------------------------

type Key = (u32, i32, i32);

/// A forkable baseline, the cells every trial writes, and the cells it reads.
struct Scenario {
    name: &'static str,
    model: Model<'static>,
    inputs: Vec<Key>,
    outputs: Vec<Key>,
    seeded: bool,
    /// Some trials are expected to fail (a circular reference).
    allow_circular_reference: bool,
}

/// What the projection holds beside the model and its outputs.
#[derive(Clone, Copy, Default)]
struct Shape {
    /// `Output!B1`, a formula that reads itself; `B2 = B1*2` reads the loop.
    cycle: Option<&'static str>,
    /// `Output!C1` and `C2`, which read each other for some inputs only.
    occasional: Option<(&'static str, &'static str)>,
    iterative: bool,
    /// The inputs are read through seeded RAND noise.
    seeded: bool,
}

/// Builds a scenario's baseline.
type Build = Box<dyn Fn() -> Scenario>;

/// Rows of the projection, each with ten formulas: 30,000 formulas in all.
const PERIODS: i32 = 3000;

/// Sheets, in order: `Output`, `Inputs`, `Model`. The output sheet comes
/// first, so evaluating in sheet order starts at the end of 3,000-period
/// chains and recurses through all of them. Four of the ten columns do not
/// depend on the inputs, like the schedules of a real model.
fn projection(shape: Shape) -> Scenario {
    let Shape {
        cycle,
        occasional,
        iterative,
        seeded,
    } = shape;
    let mut m = Model::new_empty("monte-carlo", "en", "UTC", "en").unwrap();
    m.rename_sheet("Sheet1", "Output").unwrap();
    m.add_sheet("Inputs").unwrap();
    m.add_sheet("Model").unwrap();
    let (output, inputs, sheet) = (0, 1, 2);
    let defaults = [0.002, 0.6, 0.25, 0.05, 10.0, 100.0, 0.001, 50.0, 0.001];
    for (i, value) in defaults.iter().enumerate() {
        let row = i as i32 + 1;
        m.set_user_input(inputs, row, 1, value.to_string()).unwrap();
        // The model reads column B: the input itself, or with seeded noise.
        let read = if seeded {
            format!("=A{row}*(0.95+0.1*RAND())")
        } else {
            format!("=A{row}")
        };
        m.set_user_input(inputs, row, 2, read).unwrap();
    }
    let last = PERIODS + 1;
    m.set_user_input(sheet, 2, 1, "1".into()).unwrap();
    for r in 2..=last {
        let p = r - 1;
        let mut set = |column: i32, formula: String| {
            m.set_user_input(sheet, r, column, formula).unwrap();
        };
        if r > 2 {
            set(1, format!("=A{p}+1"));
        }
        set(2, format!("=A{r}*12"));
        set(3, format!("=MOD(A{r},4)+1"));
        if r == 2 {
            set(4, "=Inputs!$B$6".into());
        } else {
            set(4, format!("=D{p}*(1+Inputs!$B$1)"));
        }
        set(5, format!("=Inputs!$B$5*(1+Inputs!$B$9)^A{r}"));
        set(6, format!("=D{r}*E{r}"));
        set(7, format!("=F{r}*(Inputs!$B$2+Inputs!$B$4)+Inputs!$B$8"));
        set(8, format!("=1000/(1+C{r})"));
        set(9, format!("=(F{r}-G{r}-H{r})*(1-Inputs!$B$3)"));
        if r == 2 {
            set(10, "=I2".into());
        } else {
            set(10, format!("=J{p}+I{r}/(1+Inputs!$B$7)^A{r}"));
        }
    }
    let outputs = [
        format!("=Model!J{last}"),
        format!("=SUM(Model!I2:I{last})"),
        format!("=MAX(Model!D2:D{last})"),
        format!("=Model!A{last}+Model!H{last}"),
    ];
    for (i, formula) in outputs.into_iter().enumerate() {
        m.set_user_input(output, i as i32 + 1, 1, formula).unwrap();
    }
    let mut read = vec![(0, 1, 1), (0, 2, 1), (0, 3, 1), (0, 4, 1)];
    if let Some(cycle) = cycle {
        // B1 reads itself; B2 reads the converged loop.
        m.set_user_input(output, 1, 2, cycle.into()).unwrap();
        m.set_user_input(output, 2, 2, "=B1*2".into()).unwrap();
        read.extend([(0, 1, 2), (0, 2, 2)]);
    }
    if let Some((c1, c2)) = occasional {
        m.set_user_input(output, 1, 3, c1.into()).unwrap();
        m.set_user_input(output, 2, 3, c2.into()).unwrap();
        read.push((0, 2, 3));
    }
    if iterative {
        m.set_iterative_calculation(true, 1000, 1e-6).unwrap();
    }
    m.evaluate_headless();
    assert!(
        m.evaluation_report().converged,
        "{:?}",
        m.evaluation_report()
    );
    Scenario {
        name: "",
        model: m,
        inputs: (1..=9).map(|row| (inputs, row, 1)).collect(),
        outputs: read,
        seeded,
        allow_circular_reference: occasional.is_some() && !iterative,
    }
}

/// `A1 = A2+1`, ..., the last row sums the nine inputs. Every formula reads
/// the one below it, so evaluating in row order recurses through all of them.
fn reverse_chain(rows: i32) -> Scenario {
    let mut m = Model::new_empty("reverse-chain", "en", "UTC", "en").unwrap();
    for row in 1..=9 {
        m.set_user_input(0, row, 3, row.to_string()).unwrap();
    }
    for row in 1..rows {
        m.set_user_input(0, row, 1, format!("=A{}+1", row + 1))
            .unwrap();
    }
    m.set_user_input(0, rows, 1, "=SUM(C1:C9)".into()).unwrap();
    m.evaluate_headless();
    assert!(m.evaluation_report().converged);
    Scenario {
        name: "",
        model: m,
        inputs: (1..=9).map(|row| (0, row, 3)).collect(),
        outputs: vec![(0, 1, 1)],
        seeded: false,
        allow_circular_reference: false,
    }
}

/// The input values of one trial: within 25% of the defaults, from an LCG
/// keyed by worker and trial, so the full and incremental runs see the same
/// sequence.
fn trial_values(worker: u64, trial: u64, count: usize) -> Vec<f64> {
    let mut state = (worker + 1)
        .wrapping_mul(0x9E37_79B9_7F4A_7C15)
        .wrapping_add(trial.wrapping_mul(0xBF58_476D_1CE4_E5B9));
    (0..count)
        .map(|_| {
            state = state
                .wrapping_mul(6_364_136_223_846_793_005)
                .wrapping_add(1_442_695_040_888_963_407);
            0.75 + 0.5 * ((state >> 11) as f64 / (1u64 << 53) as f64)
        })
        .collect()
}

#[derive(Default)]
struct WorkerResult {
    ms: f64,
    outputs: Vec<u64>,
    failures: Vec<Option<&'static str>>,
    fallbacks: BTreeMap<&'static str, usize>,
    incremental: usize,
    recomputed: usize,
    index_rebuilds: usize,
}

/// Reads numeric output as bits and represents nonnumeric output from a
/// failed trial with a marker.
fn read_number(m: &Model, (sheet, row, column): Key, trial_failed: bool) -> u64 {
    match m.get_cell_value_by_index(sheet, row, column).unwrap() {
        CellValue::Number(value) => value.to_bits(),
        _ if trial_failed => u64::MAX,
        other => panic!("({sheet},{row},{column}) is not a number: {other:?}"),
    }
}

fn run_worker(
    mut m: Model<'static>,
    scenario: &Scenario,
    defaults: &[f64],
    worker: u64,
    trials: u64,
    incremental: bool,
) -> WorkerResult {
    let mut result = WorkerResult::default();
    let start = Instant::now();
    for trial in 0..trials {
        let factors = trial_values(worker, trial, scenario.inputs.len());
        for ((&(sheet, row, column), factor), default) in
            scenario.inputs.iter().zip(factors).zip(defaults)
        {
            m.update_cell_with_number(sheet, row, column, default * factor)
                .unwrap();
        }
        if scenario.seeded {
            m.set_random_seed(Some((worker << 32) | trial));
        }
        let outcome = if incremental {
            m.calculate_incremental(&scenario.inputs)
        } else {
            m.calculate()
        };
        let failure = outcome.check().err();
        if let Some(failure) = &failure {
            assert!(
                scenario.allow_circular_reference
                    && *failure == CalculationFailure::CircularReference,
                "{}: worker {worker}, trial {trial}: {outcome:?}",
                scenario.name
            );
        }
        result
            .failures
            .push(failure.as_ref().map(CalculationFailure::code));
        match outcome.path {
            CalculationPath::Incremental {
                recomputed,
                index_rebuilt,
            } => {
                result.incremental += 1;
                result.recomputed += recomputed;
                result.index_rebuilds += usize::from(index_rebuilt);
            }
            CalculationPath::Fallback { reason } => {
                *result.fallbacks.entry(reason.code()).or_default() += 1;
            }
            _ => {}
        }
        result.outputs.extend(
            scenario
                .outputs
                .iter()
                .map(|&cell| read_number(&m, cell, failure.is_some())),
        );
    }
    result.ms = start.elapsed().as_secs_f64() * 1000.0 / trials as f64;
    result
}

/// Runs `trials` per worker on two forked workers, in parallel.
fn run_workers(scenario: &Scenario, trials: u64, incremental: bool) -> Vec<WorkerResult> {
    let mut base = scenario.model.fork_evaluation_session().unwrap();
    if incremental {
        // Prime once so that the workers share the dependency index.
        let outcome = base.calculate_incremental(&scenario.inputs);
        assert!(outcome.converged());
    }
    let defaults: Vec<f64> = scenario
        .inputs
        .iter()
        .map(|&(sheet, row, column)| {
            match base.get_cell_value_by_index(sheet, row, column).unwrap() {
                CellValue::Number(value) => value,
                other => panic!("input is not a number: {other:?}"),
            }
        })
        .collect();
    let workers: Vec<Model<'static>> = (0..2)
        .map(|_| base.fork_evaluation_session().unwrap())
        .collect();
    std::thread::scope(|scope| {
        let handles: Vec<_> = workers
            .into_iter()
            .enumerate()
            .map(|(worker, m)| {
                let defaults = &defaults;
                scope.spawn(move || {
                    run_worker(m, scenario, defaults, worker as u64, trials, incremental)
                })
            })
            .collect();
        handles.into_iter().map(|h| h.join().unwrap()).collect()
    })
}

/// FNV-1a over the bits of every output of every trial.
fn checksum(results: &[WorkerResult]) -> u64 {
    let mut hash = 0xcbf2_9ce4_8422_2325_u64;
    for word in results.iter().flat_map(|r| &r.outputs) {
        for byte in word.to_le_bytes() {
            hash = (hash ^ u64::from(byte)).wrapping_mul(0x0100_0000_01b3);
        }
    }
    hash
}

/// Compare each trial before reporting a successful benchmark row.
fn assert_matching_trials(
    scenario: &str,
    outputs: &[Key],
    full: &[WorkerResult],
    incremental: &[WorkerResult],
) {
    assert_eq!(full.len(), incremental.len(), "{scenario}: worker count");
    for (worker, (full, incremental)) in full.iter().zip(incremental).enumerate() {
        let trials = full.failures.len();
        assert_eq!(
            trials,
            incremental.failures.len(),
            "{scenario}: worker {worker}"
        );
        for result in [full, incremental] {
            assert_eq!(
                result.outputs.len(),
                trials * outputs.len(),
                "{scenario}: worker {worker}: output count"
            );
        }
        for trial in 0..trials {
            assert_eq!(
                full.failures[trial], incremental.failures[trial],
                "{scenario}: worker {worker}, trial {trial}: full and incremental status"
            );
            for (offset, cell) in outputs.iter().enumerate() {
                let index = trial * outputs.len() + offset;
                assert_eq!(
                    full.outputs[index], incremental.outputs[index],
                    "{scenario}: worker {worker}, trial {trial}, output {cell:?}: full and incremental bits"
                );
            }
        }
    }
}

fn monte_carlo_scenarios() -> [(&'static str, Build); 9] {
    let iterative = Shape {
        iterative: true,
        ..Shape::default()
    };
    // A loop between C1 and C2 for about 30% of the trials.
    let occasional = Some(("=IF(Inputs!$B$1>0.0022,C2,0)", "=C1+1"));
    let converging = Some(("=IF(Inputs!$B$1>0.0022,C2/2+1,0)", "=C1+1"));
    [
        ("mc deep", Box::new(|| projection(Shape::default()))),
        ("reverse chain", Box::new(|| reverse_chain(20_000))),
        (
            "mc occasional cycle",
            Box::new(move || {
                projection(Shape {
                    occasional,
                    ..Shape::default()
                })
            }),
        ),
        (
            "mc iterative acyclic",
            Box::new(move || projection(iterative)),
        ),
        (
            "mc iterative cycle off edits",
            Box::new(move || {
                projection(Shape {
                    cycle: Some("=B1/2+Model!B2"),
                    ..iterative
                })
            }),
        ),
        (
            "mc iterative cycle on edits",
            Box::new(move || {
                projection(Shape {
                    cycle: Some("=B1/2+Inputs!B1"),
                    ..iterative
                })
            }),
        ),
        (
            "mc iterative occasional cycle",
            Box::new(move || {
                projection(Shape {
                    occasional: converging,
                    ..iterative
                })
            }),
        ),
        (
            "mc seeded rand",
            Box::new(|| {
                projection(Shape {
                    seeded: true,
                    ..Shape::default()
                })
            }),
        ),
        (
            "mc seeded rand iterative",
            Box::new(move || {
                projection(Shape {
                    seeded: true,
                    ..iterative
                })
            }),
        ),
    ]
}

fn monte_carlo(trials: u64, scenarios: impl IntoIterator<Item = (&'static str, Build)>) {
    println!();
    println!(
        "scenario,formulas,workers,trials,full_ms_per_trial,incremental_ms_per_trial,\
         fallbacks,avg_recomputed,index_rebuilds,failed_trials,checksum,outputs_match"
    );
    for (name, build) in scenarios {
        let mut scenario = build();
        scenario.name = name;
        let formulas = scenario
            .model
            .get_all_cells()
            .iter()
            .filter(|c| {
                matches!(
                    scenario.model.get_cell_formula(c.index, c.row, c.column),
                    Ok(Some(_))
                )
            })
            .count();
        let full = run_workers(&scenario, trials, false);
        let incremental = run_workers(&scenario, trials, true);
        let mean = |results: &[WorkerResult]| {
            results.iter().map(|r| r.ms).sum::<f64>() / results.len() as f64
        };
        let mut fallbacks: BTreeMap<&str, usize> = BTreeMap::new();
        for result in &incremental {
            for (reason, count) in &result.fallbacks {
                *fallbacks.entry(reason).or_default() += count;
            }
        }
        let fallbacks = if fallbacks.is_empty() {
            "0".to_string()
        } else {
            fallbacks
                .iter()
                .map(|(reason, count)| format!("{reason}:{count}"))
                .collect::<Vec<_>>()
                .join(" ")
        };
        let passes: usize = incremental.iter().map(|r| r.incremental).sum();
        let recomputed: usize = incremental.iter().map(|r| r.recomputed).sum();
        let avg = if passes == 0 {
            "-".to_string()
        } else {
            format!("{:.0}", recomputed as f64 / passes as f64)
        };
        let rebuilds: usize = incremental.iter().map(|r| r.index_rebuilds).sum();
        let failed = incremental
            .iter()
            .flat_map(|r| &r.failures)
            .flatten()
            .count();
        assert_matching_trials(name, &scenario.outputs, &full, &incremental);
        println!(
            "{name},{formulas},2,{trials},{:.2},{:.2},{fallbacks},{avg},{rebuilds},{failed},\
             {:016x},true",
            mean(&full),
            mean(&incremental),
            checksum(&incremental),
        );
    }
}

fn parse_trials(value: Option<&str>) -> Result<u64, String> {
    let Some(value) = value else { return Ok(12) };
    value
        .parse()
        .ok()
        .filter(|&count| count > 0)
        .ok_or_else(|| format!("BENCH_TRIALS must be a positive integer, got {value:?}"))
}

fn benchmark() -> Result<(), String> {
    fn env(name: &str) -> Result<Option<String>, String> {
        match std::env::var(name) {
            Ok(value) => Ok(Some(value)),
            Err(std::env::VarError::NotPresent) => Ok(None),
            Err(_) => Err(format!("{name} must be valid UTF-8")),
        }
    }
    let trials = parse_trials(env("BENCH_TRIALS")?.as_deref())?;
    let filter = env("BENCH_FILTER")?.unwrap_or_default();
    let mut scenarios = monte_carlo_scenarios()
        .into_iter()
        .filter(|(name, _)| name.contains(&filter))
        .peekable();
    if scenarios.peek().is_none() {
        return Err(format!("BENCH_FILTER matches no scenario: {filter:?}"));
    }
    if std::env::var("BENCH_ONLY").is_ok_and(|only| only == "mc") {
        monte_carlo(trials, scenarios);
        return Ok(());
    }
    println!("scenario,formulas,edits,full_ms,incremental_ms,fallbacks");
    for (kind, rows, edits) in [
        ("scalar", 20000, 10),
        ("scalar LET", 20000, 10),
        ("real spill", 20000, 10),
        ("running totals", 2000, 3),
        ("running totals late", 2000, 3),
        ("small cycle", 20000, 3),
    ] {
        let base = model(kind, rows);
        let edited_row = if kind.ends_with("late") { rows } else { 1 };
        let (full, _) = measure(&base, false, edits, edited_row);
        let (incremental, fallbacks) = measure(&base, true, edits, edited_row);
        println!("{kind},{rows},{edits},{full:.3},{incremental:.3},{fallbacks}");
    }
    monte_carlo(trials, scenarios);
    Ok(())
}

fn main() {
    if let Err(error) = benchmark() {
        eprintln!("{error}");
        std::process::exit(2);
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn trials_default_only_when_absent() {
        assert_eq!(super::parse_trials(None).unwrap(), 12);
        assert_eq!(super::parse_trials(Some("4")).unwrap(), 4);
        for value in ["0", "-1", "fifteen", ""] {
            assert!(super::parse_trials(Some(value)).is_err());
        }
    }
    use super::*;

    #[test]
    #[should_panic(expected = "(0,1,1) is not a number")]
    fn converged_trial_requires_numeric_outputs_when_circular_failures_are_expected() {
        let mut model = Model::new_empty("benchmark", "en", "UTC", "en").unwrap();
        model.set_user_input(0, 1, 1, "=1/0".into()).unwrap();
        model.evaluate_headless();
        assert!(model.evaluation_report().converged);
        let scenario = Scenario {
            name: "expected cycle",
            model,
            inputs: Vec::new(),
            outputs: vec![(0, 1, 1)],
            seeded: false,
            allow_circular_reference: true,
        };
        let worker = scenario.model.fork_evaluation_session().unwrap();
        run_worker(worker, &scenario, &[], 0, 1, false);
    }
    #[test]
    #[should_panic(expected = "worker 0, trial 0: full and incremental status")]
    fn matching_failure_totals_can_hide_a_failure_on_the_wrong_trial() {
        let full = WorkerResult {
            failures: vec![Some("circular_reference"), None],
            outputs: vec![7, 7],
            ..WorkerResult::default()
        };
        let incremental = WorkerResult {
            failures: vec![None, Some("circular_reference")],
            outputs: vec![7, 7],
            ..WorkerResult::default()
        };
        assert_matching_trials("status comparison", &[(0, 1, 1)], &[full], &[incremental]);
    }
}
