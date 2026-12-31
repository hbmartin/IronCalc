# Calculation fork

Base: upstream `main` at `cbb40012a4e3a69a989058ce0e24e17438668522` (after 0.9.1),
rebased December 10, 2026. The fork originally branched from
`eb9ca75bd99160c17902359d2d87225c4571c468` (0.9.1).

Iterative settings and the repeated-evaluation approach adapt the unmerged
[upstream PR #1466](https://github.com/ironcalc/IronCalc/pull/1466), by
SahilRajputdotexe. Upstream has not approved these semantics.

## Calculation contract

The fork preserves disabled/100/0.001 defaults and XLSX `calcPr` properties.
Iteration counts range from 1 to 32,767. Tolerances must be finite and nonnegative;
zero requires exact numeric equality, and positive tolerances require a strictly
smaller numeric change. Every iterative calculation starts from zero.

Circular calculations require at least two completed passes by default, so the
first pass establishes a baseline. `maximum_iterations` remains the total pass
budget: a cycle with a one-pass budget reports `IterationLimit`, while acyclic
workbooks still succeed in one pass. Every current cycle participant needs a
comparison value from the preceding completed pass.

Use `set_require_two_iterative_passes(false)` to restore first-pass comparison
with zero; `get_require_two_iterative_passes()` reads the option. Rust and Python
use these names, while JavaScript uses `setRequireTwoIterativePasses` and
`getRequireTwoIterativePasses`. The switch is local runtime configuration: forks
inherit it, structural changes and history retain it, and loading a workbook
resets it to true. It is absent from workbook serialization, undo history, and
collaboration diffs. Raw Model changes invalidate only the report without
calculating, even when iteration is disabled. Formula caches, dependency indexes,
hyperlinks, formatting caches and their display timestamp remain available until
recalculation. An invalidated report still prevents forking a session. UserModel
changes calculate once unless paused. Setting the same value is a complete no-op.

Convergence means the configured change threshold was met, not that a
mathematical limit has been established. For `A1=A1+0.0001` and tolerance `0.001`,
the default mode succeeds on pass two (value `0.0002`), and legacy comparison
succeeds on pass one (value `0.0001`). A tighter or zero tolerance makes that
example exhaust its pass budget. The first-pass residual remains the change
from the zero seed, even when that pass cannot establish convergence.

Scalar numeric and Boolean cycles are supported, including 1×1 dynamic anchors
produced by defined names, INDEX, LET, INDIRECT and LAMBDA. Boolean values must
match exactly, independently of tolerance; numeric/Boolean transitions require
another pass. Text cycles, genuine multi-cell spills, blocked multi-cell spills,
and CSE array cycles remain unsupported. The dynamic identity of scalar anchors
is preserved so later edits can still make them spill.

Consumers must inspect `Model::evaluation_report()` and reject unsuccessful
reports; reaching the iteration cap is not convergence. `residual` is the largest
numeric delta, with a minimum of 1 for Boolean/type changes. An incremental call
following an unsuccessful report performs full evaluation before reporting a new
result. Ordinary spreadsheet errors remain cell values; a successful report is
not a guarantee that every cell is error-free.

Newly created, loaded and invalidated models report `converged=false`,
`iterations=0`, and `failure=Some(CalculationFailure::NotEvaluated)`. A successful
calculation has `failure=None`. `NotEvaluated` is appended to the public Rust
enum and the enum is non-exhaustive: downstream matches must include a wildcard
arm to allow future failure kinds. Reports are runtime state and do not change
workbook or collaboration encodings.

Only executed RAND, RANDBETWEEN and RANDARRAY calls feeding a runtime cycle cause
`VolatileCycle`. Random values are not frozen. Unrelated or downstream-only
volatile formulas, inactive branches, unused named functions and deleted
formulas do not block convergence. Runtime dependency tracking includes cached
reads, ranges and spill anchors; abandoned passes do not contribute dependencies
or failure diagnostics.

TODAY and NOW use one timestamp captured at the outermost calculation entry.
Every iterative pass, spill restart, cell replay, incremental fallback and
conditional-format evaluation belonging to that calculation shares the same
instant, converted using each function's requested timezone. Date-dependent
cycles can therefore converge. Later full or incremental calculations capture a
fresh timestamp; forks begin without an active timestamp. This is per calculation,
not per simulation run. Native and browser implementations preserve the existing
second precision. TODAY and NOW remain volatile for incremental invalidation.

Conditional formatting reads stored cell results. References, ranges, spill
references, names and INDIRECT never calculate workbook cells during a redraw;
formatting expressions cannot attach dynamic hyperlinks or change the calculation
report. Rule expressions themselves retain their normal function behavior.

A separate runtime display timestamp survives after the active clock scope
closes. Standalone formatting refreshes, including theme changes, reuse it without
reading the clock. Completed formula calculations replace it even when
convergence fails. Invalid settings before any pass preserve an existing display
timestamp; if none exists, initial formatting establishes one. Full and
incremental evaluation rebuild formatting for current rules and cell locations
at that retained instant. Headless calculation owns the active scope; formatting
runs after it closes. Forks copy display time but begin without an active clock.

Loading is permissive and formats saved results without evaluating formulas.
Saved formula and spill values are retained, missing results remain unevaluated,
and the report stays `NotEvaluated` until explicit calculation. Initial formatting
captures a fresh snapshot; later redraws reuse it. Timestamps and dynamic links
are not serialized, so time-based rules can differ from saved date values until
calculation, and formula-generated links are recreated by calculation. Manual
links remain workbook metadata. Native and browser conversions floor negative
timestamps to the preceding second.

XLSX files can ask to be recalculated when opened (`calcPr/@fullCalcOnLoad`,
which IronCalc's own export always writes). The Rust loaders `load_from_xlsx`
and `load_from_xlsx_bytes`, and the Python and Node bindings built on them,
ignore the request: they keep the saved values and report `NotEvaluated`, so a
host sets its seed and clock before calculating once.
`load_from_xlsx_bytes_with_full_calc_on_load` also returns the request without
acting on it. The web app honours it: the browser `fromXlsx` and the
app.ironcalc.com upload server evaluate such a file once on open, before the
user edits it.

Structural edits invalidate reports, dependency indexes and calculation scratch
without discarding displayed results. Cached formula values and dynamic links
follow their owning cells through row, column, cut and sheet operations, even
when calculation fails or is paused. Formatting refreshes once at the outer edit
or history boundary, using retained values. Intact spill groups move as groups;
a partially broken dynamic spill loses its children and resets its extent while
retaining a surviving anchor's cached value until calculation. Partial CSE edits
remain restricted; complete cuts preserve array identity. These are retained results, not a successful new calculation.

Local undo/redo keeps sparse runtime display deltas alongside existing history,
restoring cached values, spills and dynamic links without calculation. The deltas
are not serialized or sent to collaborators. A runtime cell-storage journal
captures each touched position before its first write and remains active through
the final calculation, including spill restarts and failed convergence. Routine
edits inspect only these positions when building history, rather than copying
the workbook before and after every edit. Structural remapping retains its
broader snapshots. Journals do not affect encoded bytes or equality, and clones,
loads and forks start without active observation.

Structural remapping and cell movement mark only positions whose ownership moves
or disappears, plus their destinations and complete affected spill groups.
Splitting or collapsing a spill captures identity-mapped children and vacant
mapped positions too, so paused replay neither loses equal children nor leaves
phantom spill values. Replay removes obsolete children before restoring anchors,
children and links. Runtime supplements authorize spill removal and replacement
by owner separately for undo and redo, including temporary remapped owners.
Vacant entries cannot delete children of unrelated arrays. A later calculation's
new array extent, outside both recorded completed states, is retained with its
children rather than replaced by an older extent. Remote conflicts retire their
authorization with the affected group. An absent dynamic-link entry is retained
when replay needs it to remove a temporarily remapped link, even if both
completed states lack one.

Identity restoration skips unchanged payloads. Unrelated equal caches are not
retained in structural history. User formula replacement/recreation, including
identical formula text and delete/recreate operations, retains equal cached
results and associated spill/link ownership. Explicit owned write scopes
distinguish recreation, structural reference rewriting, calculation, styles and
spill reshaping. Reference rewriting updates the expected formula identity
without forcing equal caches into history; a paused structural undo therefore
preserves current dependent values after a collaborator changes their inputs.
Calculation and style writes continue omitting equal payloads. One journal entry
holds the original cell, expected formula identity and replay metadata for each
touched position, without a second per-position formula map. Storage captures
original array groups before mutable access, replacement, removal or row
replacement. User replacement declares recreation; low-level formula storage
preserves its caller's explicit intent without silently substituting another.
Reference rewrites do not force equal results into history. Spill ownership
footprints are deduplicated within the edit; activity-only scopes skip history
expansion. Finalization and replay resolve sheet IDs through one lookup map per
operation. Merge operations transfer cached formula results and dynamic links to
their anchor. Paused autofill marks calculation out of date. A dynamic spill that
becomes blocked while paused can keep its cached top-left value until the next
calculation shows `#SPILL!`.

All outer edit scopes observe mutation activity, including raw batches and
undo/redo/external replay that do not record local history. Unrecorded scopes
release their observation after mutation cleanup and before final calculation;
formula calculation performs no journal lookup or locking in those scopes.
Recorded journals remain attached through calculation and publication. A failed
live batch may retain partial mutations; it does not roll them back or publish a
completed undo/redo batch. Applied value/ownership writes
invalidate reports and dependencies even when a later diff fails, including
merge-list changes that write no cell. Identical merge lists remain no-ops.
Failure cleanup reconciles orphaned dynamic links and rebuilds conditional
formatting from stored results. Replayed theme and rule changes queue their
formatting effect when applied, so a later failure cannot discard that redraw;
these display-only changes retain the calculation report and dependencies.
Cleanup runs no formula calculation and reuses an existing display timestamp.
Rejected edits with no writes or pending effects skip cleanup and leave reports,
dependencies, overlays, links and clocks unchanged. History and collaboration
error semantics remain otherwise unchanged.

Display supplements share immutable storage across undo/redo. Remote conflict
pruning uses copy-on-write, preserving exact volatile results without copying
their vectors each time an entry changes stacks. History remains unbounded.
Edit guards own their mutable borrow through final calculation and publication.
If an edit panics, unwinding releases nesting, pending effects and observers and
marks calculation out of date. This cleanup does not roll back partial mutations
or run calculation/formatting. Conditional-formatting rebuilds publish only a
complete overlay; unwinding retains the last complete overlay and schedules
repair at the next successful edit or explicit refresh. Ordinary validation
errors retain their existing atomicity guarantees.

Calculation and formatting requests are separate. Rule changes refresh formatting
without invalidating reports or dependencies, including during local history and
external replay. Width, height, ordinary style, gridline and frozen-pane edits do
not reevaluate rules. Theme changes refresh theme-dependent overlays. Relevant
nested edits refresh formatting once at the outermost boundary, and explicit
calculation still refreshes formatting even when settings are invalid.

External diffs preserve available state but cannot restore runtime metadata
absent from their payload; calculation recreates it. Explicit remote writes
retire conflicting display supplements from both local history stacks, including
spill owners/children and dynamic links; unrelated supplements and ordinary undo
entries survive. Same-text formula replacement still changes ownership.
Structural remote edits retire supplements on affected sheets and sheets with
rewritten formulas; global calculation-context and defined-name changes retire
all display supplements. This does not rebase encoded collaborative history.
Deleted or replaced formulas lose their associated runtime links.

Clipboard paste validates its source/destination, CSE restrictions, merge
footprint, finite inputs and formula/name/formatting rewrites before entering a
mutating edit scope. Rejected pastes preserve saved bytes, cached values, spills,
links, formatting, reports, dependency state, clocks, selection, history and
queues. Successful paste publishes its history after the prepared operations and
selection are applied. Invalid translated merges remain skipped. Nonpositive
row/column moves and zero displacements are no-ops before display remapping.
Partial-spill clearing finds owners through affected spill cells, without a
full-sheet scan. `display_edit_benchmark` measures paused population and large
cuts in release mode; CI uses deterministic touched-position/owner-visit counts
rather than timing thresholds.

Changed timezone/locale setters reject enabled-invalid iteration settings before
mutation; UserModel also rejects these changes while paused. Rejection leaves
context, results, display state, history and queues untouched, including through
undo/redo and external batches. Unchanged settings are no-ops. A successful
unpaused context change calculates once, including calculations that complete
with nonconvergence. Resuming automatic evaluation does not itself calculate.

Flushing outgoing diffs is not an acknowledgement of delivery. Callers retain
the bytes until the receiver applies them successfully. A rejected incoming
context batch applies nothing and is not queued internally; retry the same bytes
after resuming evaluation or repairing settings, preserving delivery order.
The regional-settings drawer validates selections before invoking setters and
keeps the drawer and selections open with an inline error after rejection.
Unchanged selections skip setters, and language-only changes remain available
when evaluation is paused.

XLSX import preserves valid iteration settings, including zero tolerance. When
iteration is disabled, malformed/out-of-range fields individually default to
100 iterations or 0.001 tolerance. Invalid enabled settings reject import;
there is no silent clamping. API setters validate settings even when disabled.

## Incremental calculation and sessions

Incremental invalidation adapts the AST dependency extraction from unmerged
[upstream PR #1435](https://github.com/ironcalc/IronCalc/pull/1435), by svettypoo.
Rectangle ranges are deduplicated and indexed by immutable per-column interval
trees. Each matched rectangle expands its dependents once per recalculation.
Wide ranges retain a separate containment path. Dense dependency graphs can
still require quadratic work.

Incremental evaluation supports scalar formulas and 1×1 dynamic anchors, with
iteration enabled or not (see "Monte Carlo performance" for iterative
workbooks). Edits that reach a cycle, genuine arrays, blocked spills, spill
changes and unsuccessful baselines use full headless evaluation. Array eligibility is cached before
index construction, avoiding repeated index builds during fallback. Removing
arrays allows incremental evaluation again after the next full calculation.
Scalar range clears remember populated positions and include them automatically
in the next incremental call, even when its explicit edit list is empty. Repeated
clears accumulate; cleared formulas participate in dependency-index rebuilding.
Pass every other edited cell to incremental calls. Structural model APIs invalidate
cached state automatically; direct mutations of public workbook internals still
require explicit full evaluation, except direct writes to the iterative or
date-system settings, which are detected (see below).

`fork_evaluation_session()` shares immutable parsed formulas and dependency
indexes while isolating values and scratch state. It preserves dynamic
hyperlinks and all resource limits. The baseline must have completed a
successful evaluation before it is forked.

`set_max_lambda_depth()` / `get_max_lambda_depth()` configure the native LAMBDA
call-depth ceiling (default 256, minimum 1). The existing evaluation stack-byte
budget also applies and may stop recursion sooner. Cell chains unwind/replay;
a LAMBDA that cannot fit within a single cell's budget returns `#NUM!` and
`RecursionLimit`. Raising the depth ceiling alone does not increase the byte
budget. Size both limits for the worker's actual stack and build profile.
Defaults remain 256 LAMBDA calls and a 256 KiB evaluation stack budget. Stored
`#NUM!` errors identify either the configured call-depth limit or the configured
stack-byte budget; the report retains `RecursionLimit` for both.

Changing the effective LAMBDA-depth ceiling or stack-byte budget resets only the
calculation report to `NotEvaluated`, retaining result caches and display time.
These raw Rust setters do not recalculate; reevaluate before forking a session.
Unchanged effective values are no-ops, including LAMBDA depths clamped to one.
The cell-evaluation-depth setting only controls unwind/replay, so changing it
retains the report and results.

An explicit native configuration tested with `FACTORIAL(70)` is:

```rust
let worker = std::thread::Builder::new()
    .stack_size(32 * 1024 * 1024)
    .spawn(|| {
        let mut model = ironcalc_base::Model::new_empty("model", "en", "UTC", "en")
            .unwrap();
        model.set_max_evaluation_stack(8 * 1024 * 1024);
        // Keep the default 256-call LAMBDA ceiling.
        model.new_defined_name(ironcalc_base::DefinedNameEntry::new(
            "FACTORIAL", "LAMBDA(n,IF(n=0,1,n*FACTORIAL(n-1)))"
        )).unwrap();
        model.set_user_input(0, 1, 1, "=FACTORIAL(70)".into()).unwrap();
        model.evaluate_headless();
        assert!(model.evaluation_report().converged);
    }).unwrap();
worker.join().unwrap();
```

This does not increase engine defaults or application worker stacks. Resource
limit configuration remains a Rust API; binding additions cover the comparison
switch only.

The public Model iteration setter still evaluates immediately;
`set_iterative_calculation_deferred` (below) does not. UserModel
setting changes and undo/redo respect paused evaluation and evaluate at most
once per diff batch. Resuming evaluation retains the existing behavior: it
re-enables automatic evaluation without itself triggering a calculation.

## Settings detection, typed outcomes and stable codes

Results record the iterative and date-system settings they were computed
under. After a direct write to `workbook.settings.iterative_calculation` or
`workbook.settings.date_system`, the next incremental call runs a full
evaluation (`SettingsChanged`) and `fork_evaluation_session()` refuses the
baseline until a calculation. Timezone and locale stay setter-only: evaluation
reads their parsed values, which only their setters update. Forks inherit the
source's effective timezone. Range clears keep the recorded settings.

`set_iterative_calculation_deferred(enabled, maximum_iterations, maximum_change)
-> Result<bool, ApiError>` stores settings without calculating. Invalid settings
return `ApiErrorKind::InvalidSettings` and change nothing. Settings equal to the
current ones (tolerance compared bit for bit) return `Ok(false)` and change
nothing. Otherwise it invalidates the calculation like the UserModel setter and
returns `Ok(true)`: the report is `NotEvaluated`, forks are refused, and the next
calculation, incremental or not, is full. `ApiError` (`ironcalc_base::inspect`)
has a non-exhaustive `kind()` with a stable `code()`, a `message()` and an
optional `position()`; it implements `Display`, `std::error::Error` and
`Into<String>`.

`calculate()` runs a headless full evaluation; `calculate_incremental(edited)`
an incremental one. Both are `#[must_use]` and return a non-exhaustive
`CalculationOutcome { report, path }`, with `path` one of `Full`,
`Incremental { recomputed, index_rebuilt }` or `Fallback { reason }`.
`index_rebuilt` reports whether this pass built the dependency index. An explicit
full calculation drops the index. A compatible incremental fallback can retain
it for the next pass. `check()` returns the report's `CalculationFailure`,
or `NotEvaluated` for an unsuccessful report naming none. A fallback has already
run the full evaluation; its report stands. `evaluate()`, `evaluate_headless()`
and `evaluate_incremental_headless()` keep their signatures and behavior; the
last returns `None` exactly when `calculate_incremental` reports `Fallback`.

`CalculationFailure` and `IncrementalFallback` have `code()` and a
human-readable `Display`; `CalculationFailure` is also a `std::error::Error`.
Both enums are non-exhaustive. Codes are a stable contract: a code never changes
meaning, and new variants get new codes.

| `CalculationFailure` | Code |
| --- | --- |
| `InvalidSettings` | `invalid_settings` |
| `CircularReference` | `circular_reference` |
| `IterationLimit` | `iteration_limit` |
| `NonNumericCycle` | `non_numeric_cycle` |
| `NonFiniteValue` | `non_finite_value` |
| `CyclicArray` | `cyclic_array` |
| `RecursionLimit` | `recursion_limit` |
| `VolatileCycle` | `volatile_cycle` |
| `NotEvaluated` | `not_evaluated` |

| `IncrementalFallback` | Code | Reported when |
| --- | --- | --- |
| `NotEvaluated` | `not_evaluated` | Nothing calculated since the last invalidation, or no formula results |
| `UnsuccessfulBaseline` | `unsuccessful_baseline` | The last calculation failed, other than below |
| `CircularBaseline` | `circular_baseline` | It failed with `CircularReference` or `CyclicArray` |
| `ArrayFormulas` | `array_formulas` | The baseline or the dependency index has arrays or spills |
| `SettingsChanged` | `settings_changed` | Settings were written directly since the last calculation |
| `IterationBaselineUnavailable` | `iteration_baseline_unavailable` | Iteration is enabled, and no converged iteration under the current settings is retained |
| `EditsReachCycles` | `edits_reach_cycles` | An edit touched a cycle member, or a dirty formula is on or downstream of a cycle of the converged iteration |
| `IterationReuseUnsafe` | `iteration_reuse_unsafe` | A cyclic baseline has a formula change, unresolved reads, or a change to the used bounds that clip a conditional aggregate |
| `CycleDetected` | `cycle_detected` | The pass found a circular reference |
| `SpillRestart` | `spill_restart` | A spill contradicted an earlier read of the pass |
| `BecameArray` | `became_array` | A recalculated formula now spills or is blocked |
| `SpillChanged` | `spill_changed` | A spill changed outside the recalculated cells |
| `RecursionLimit` | `recursion_limit` | A recalculated formula reached a recursion limit |

Reasons before the pass are checked in table order through
`IterationBaselineUnavailable`, followed by `EditsReachCycles` and
`IterationReuseUnsafe` once the cells to recalculate are known. Reasons after
the pass start at `CycleDetected`. The first that
applies is reported, so a direct settings write on a failed baseline reports
the failure. Through the public API `IterationBaselineUnavailable` is now
effectively unreachable: everything that retires the converged iteration also
invalidates the report, which reports an earlier reason. It stays as a guard.

Iteration compares cycle members in `(sheet, row, column)` order. When several
members fail, the reported failure and the residual up to it no longer depend
on hash order. Cycle, volatility and runtime-read sets use the fixed position
hasher.

`Error::NIMPL` displays as `#N/IMPL!`, its English name, which
`get_error_by_english_name` and `is_english_error_string` expect; it printed
`#N/IMPL`. Cell text already showed `#N/IMPL!`. Criteria matching and text
conversion of the error, which use `Display`, now agree with it.

## Determinism hooks

`set_calculation_time(Some(ms))` pins the instant TODAY and NOW use, in
milliseconds since the Unix epoch; `get_calculation_time()` reads it. Pinned
calculations never read the wall clock. The pin applies from the next full or
incremental calculation, shared by its passes, restarts, replays and fallbacks.
Formatting redraws keep the displayed results' instant. `None` restores the
wall clock.

`set_random_seed(Some(seed))` makes RAND, RANDBETWEEN and RANDARRAY
reproducible; `get_random_seed()` reads it. Draws are keyed by cell, not taken
from a stream: a splitmix64 chain absorbs the seed, calculation number, sheet
index, row, column and the draw's index within the cell's formula run
(RANDARRAY in row-major order), and the top 53 bits map to `[0, 1)`. Integer
arithmetic gives identical bits natively and in wasm. Values do not depend on
evaluation order, restarts or unwind/replay, so full and incremental
calculations, and reused and fresh forks, agree given the same seed and edits.
The calculation number increments once per outermost full or incremental
calculation (a fallback inside an incremental call takes no second number) and
restarts at zero whenever a seed is set, even the same one. Reseed per trial to
make a worker's history irrelevant. Iterative passes repeat their calculation's
draws. Random cells feeding a cycle still report `VolatileCycle`.
Conditional-formatting rules use separate streams keyed by the seed, calculation
number, sheet, and rule's storage index. Draws within a rule are numbered in
evaluation order, including separate draws for each threshold. Redraws and
priority changes retain the draw sequence for each rule. Deleting a rule or
sheet can shift the indexes of later rules or sheets and change their draws.
`None` restores the platform generator.

Both hooks are local runtime options. Setting them invalidates nothing; forks
inherit them, the seed with its calculation number; loading resets them. They
are absent from workbook serialization, history and collaboration. Rust only;
bindings are unchanged.

## Embedding API

`Model` methods in `ironcalc_base::inspect` (`base/src/inspect.rs` and
`inspect/`) for hosts that drive the engine headless. Rejections are `ApiError`
with a stable `code()` and leave the model unchanged. Rust only; bindings are
unchanged.

References: `sheet_index_by_name(name)` matches exactly, then ignoring case
(uppercased, as sheet-name uniqueness is checked). `resolve_cell(text)` splits
at the last `!`: `'...'` names are unquoted (`''` is `'`, a lone quote is an
error), other names are taken as written, spaces included. The address may use
`$` and lowercase letters. A missing sheet part, ranges, other text and cells
off the grid are `invalid_reference`; a well-formed reference to a missing
sheet is `unknown_sheet`. `cell_address(sheet, row, column)` always writes
`'Name'!A1` and round-trips. Formulas still match sheet names case-sensitively:
`=sheet1!A1` is `#REF!`.

Results: `get_cell_result` returns a non-exhaustive `CellResult`: `Empty`,
`Number`, `Text`, `Boolean`, `Error { error, message, origin }` or
`NotCalculated` (a formula without a result). Text that looks like an error is
`Text`. Formula errors carry the recorded message and origin when non-empty;
error constants and spilled errors carry neither. `has_formula` does not write
the formula out. `CellValue` is unchanged.

Formulas: `validate_formula(sheet, row, column, text)` parses like
`update_cell_with_formula` (same prefix rule, model language, `)` retry) and
reports the most serious problem: `formula_syntax` (the parser's position, in
characters of the text given), `formula_sheet_reference` (a missing sheet at
any depth, `Missing!Name` included), `unknown_function` (a call that is neither
built in nor a named function seen from the sheet), then `unknown_name` (a free
name that is no defined name, named function, table, or LET/LAMBDA variable in
scope). `update_cell_with_formula_strict` validates, rejects cells covered by a
merge or inside a multi-cell CSE array (`cell_not_editable`), clears a dynamic
spill it writes into, as `set_user_input` does, then writes like the setter.

Contents: `clear_formula_results()` makes every formula `NotCalculated` and
invalidates the calculation, so the next one is full, incremental calls
included; spilled values stay until then. `used_range(sheet, scope)`: `Content`
skips style-only cells and empty text, `AnyCell` counts every stored cell.
`content_counts()` returns `formulas`, `constants` and `spill_cells`;
`constants` is the backend's `cell_counts` input definition: not a formula,
spill, empty cell or empty text.

Dependencies: `precedents(sheet, row, column)` returns sorted, deduplicated
`CellRange`s, with the coordinate arithmetic of `incremental::collect`. Defined
names resolve as in evaluation: cell and range names are their reference;
formula names are walked from the using cell, at most 64 names deep.
`complete` is false for INDIRECT, OFFSET, `:` over an expression, `A1#`, calls
to named functions or LET-bound LAMBDAs, tables, names that are LAMBDAs or
named functions, name cycles and the depth cap. NOW, TODAY, RAND, RANDBETWEEN,
RANDARRAY, CELL and INFO set `volatile`, including when found in known named
functions called directly or passed as values. Off-grid references are dropped;
constants and empty cells have no precedents; a spilled value has its anchor.
`function_usage()` counts built-in calls by English name in every formula
cell, as the backend's `distill` walker does: LET counts, LAMBDA and named
functions do not.

## Monte Carlo performance

A simulation writes the same few inputs on every trial and recalculates
incrementally, in workers forked from one baseline. Four incremental changes
make the trials after the first cheap, and a fifth removes text-conversion and
allocation overhead from lookups and value comparisons.

**Recalculation plans.** What an edit set makes dirty depends only on the
dependency index and the edits. `calculate_incremental` keeps up to four
plans, most recently used first, keyed by the edits sorted and deduplicated,
pending range clears included, and by the identity of the index. The order of
the edits and repeats do not matter. A formula edit rebuilds the index, which
retires its plans; `evaluate_headless()`, `calculate()` and structural
invalidation drop them. Forks start with a copy of the list and extend their
own. The search itself hashes positions with the fixed position hasher and
marks expanded rectangles in a flat vector.

**Recorded order.** The first successful pass of a plan records the order in
which its dirty cells finished, if every one of them did. Later passes evaluate
in that order, so each cell finds what it reads already done: the recursion
stays shallow and never unwinds and replays. The order is a hint. Results never
depend on it, and when branches change what a cell reads, evaluation still
recurses on demand. A pass that falls back records nothing.

**Index kept across fallbacks.** An incremental call that falls back hands its
dependency index to the full evaluation, once it has checked the index against
the edits (each edited or cleared cell holds the formula the index has, or
none). The full evaluation keeps it, with its plans, when the workbook still
has no arrays, so the next trial does not rebuild it. The public
`evaluate_headless()` and `calculate()` still drop it: after a direct mutation
of workbook internals, a public full evaluation still rebuilds everything.

**Iteration baseline.** A converged full iteration retains its settings,
the require-two switch, the members of every cycle observed during iteration,
and its report. A scalar cyclic baseline also retains formula identities so
that a later edit can be checked even before the dependency index is built.
Forks share the baseline.

An edit to a cycle member, including a range clear or replacement with a
constant, requires full iteration. A dirty formula on or downstream of a cycle
also requires full iteration (`EditsReachCycles`). The latter protects the
order in which a full pass enters the cycle: an early reader can choose a
different first member even when the cycle's formulas and inputs stay the same.
Formula additions, replacements, and removals or any unresolved reference
footprint also require full iteration on a cyclic baseline
(`IterationReuseUnsafe`). For example, INDIRECT can change where an early
reader enters a cycle, and removing a formula can remove the reader entirely.

The dependency index recalculates formulas with unresolved reads, including
named functions passed as values, and walks their dependents just as it does
for formulas that recalculate because they use RAND, NOW, or another volatile
function. When a cyclic baseline passes these checks, its cycles are
unaffected by the edits, so the incremental pass can reuse their results and
report. A cycle formed during the pass still triggers a full calculation
(`CycleDetected`). A failed or non-iterative calculation, a settings or
require-two change, or explicit invalidation retires the baseline.

The `calculation_benchmark` example's second section measures those four
incremental changes: nine inputs per trial and two forked workers. Each trial
compares the calculation status and the numeric output bits between full and
incremental evaluation. Its projection has 30,012 formulas on three sheets, the
output sheet first, so that evaluating in sheet order recurses through
3,000-period chains; 18,012 of them depend on the inputs. The variants add a
loop that some trials close (`occasional`), a self-referencing cell beside the
chains or fed by an input (`cycle off edits`, `cycle on edits`), iteration, and
inputs read through seeded `RAND()`. `reverse chain` is 20,000 formulas that
each read the row below. `BENCH_FILTER` must match at least one scenario,
and `BENCH_TRIALS` must be positive.

Milliseconds per trial, medians of four interleaved runs of 24 trials (two for
the two slowest), before these changes and after, on a heavily loaded machine:
indicative only. Checksums are identical before and after, and full and
incremental outputs match bit for bit in every run.

| Scenario | Full | Incremental before | Incremental after | Fallbacks after |
| --- | ---: | ---: | ---: | --- |
| mc deep | 10.6 | 11.7 | 7.0 | none |
| reverse chain | 10.1 | 11.6 | 5.7 | none |
| mc occasional cycle | 9.5 | 12.7 | 8.6 | 8 circular baseline, 2 cycle detected (as before) |
| mc iterative acyclic | 18.7 | 20.9, every trial falls back | 6.7 | none |
| mc iterative cycle off edits | 356 | 566, every trial falls back | 6.6 | none |
| mc iterative cycle on edits | 201 | 181, every trial falls back | 324 | 24 edits reach cycles |
| mc iterative occasional cycle | 158 | 136, every trial falls back | 158 | 8 edits reach cycles, 2 cycle detected |
| mc seeded rand | 10.1 | 11.9 | 5.8 | none |
| mc seeded rand iterative | 15.7 | 14.8, every trial falls back | 6.1 | none |

The counters behind the times are deterministic. A trial of `mc deep` unwinds
and replays 46 times without a recorded order and never with one;
`reverse chain`, 312 times and never. In `mc occasional cycle`, two trials
rebuilt the dependency index after a fallback before; now none does. In the
first section, `small cycle` (a self-referencing cell beside the edited ones,
iteration on) fell back on every edit and now recalculates incrementally.

**Lookups and comparisons without text conversion.** Numbers compare by their
15 significant digits, which means printing and reading back both.
`compare_values` does so only for numbers close enough for the rounding to
matter (and returns equal directly for near-zero pairs that rounding cannot
separate). Lookups that accept wildcards build a regex only for text with `*`,
`?` or `~`; other text is compared directly, ignoring case without allocating
when the pattern is ASCII. Case-insensitive string comparisons in
`compare_values`, `values_are_equal`, `CalcResult::cmp`, and criteria
evaluation likewise avoid allocations for ASCII text. This speeds up full
calculations too (the synthetic `calculation_benchmark` workbook above has no
lookup formulas, so these gains show up on lookup-heavy workbooks).

## Compatibility and validation

The internal bitcode workbook format changed with calculation settings.
Use XLSX as the interchange format; do not assume old `.icalc` files load.
`WorkbookSettings` implements `PartialEq`, but not `Eq`, because its tolerance
is a floating-point value.

Collaboration diff variants, including `SetIterativeCalculation` and
`MergeEditOrigin`, are appended to preserve existing variant positions.
Upgrade communicating clients together before exchanging packets. There is no
mixed-version compatibility guarantee.

The toolchain and calculation CI use Rust 1.99.1. Synthetic regressions cover
report correctness, resource limits, scalar/Boolean cycles, volatility,
structural changes, spill transitions, serialization and import normalization.
Run the reproducible performance sample with:

```sh
cargo run --release -p ironcalc_base --example calculation_benchmark --locked
```

It reports medians of five runs, with index warmup outside the timer. Timings
are informational, not CI thresholds. Test-only counters check index reuse and
cycle-only snapshots deterministically.

Release measurements on macOS arm64, Rust 1.99.1, November 6, 2026, comparing
`226b7d4` with these fixes. Times below are milliseconds for the entire edit
batch, medians of five runs; both revisions use the same benchmark source.

| Scenario | Formulas | Edits | Full before / after | Incremental before / after | Fallbacks before / after |
| --- | ---: | ---: | ---: | ---: | ---: |
| Sparse scalar edits | 20,000 | 10 | 16.254 / 19.085 | 0.004 / 0.008 | 0 / 0 |
| One scalar LET anchor | 20,000 + 1 | 10 | 16.224 / 18.491 | 42.002 / 0.011 | 10 / 0 |
| Genuine spill | 20,000 + 1 | 10 | 16.224 / 17.499 | 40.836 / 17.434 | 10 / 10 |
| Running totals, first input | 2,000 | 3 | 43.873 / 41.394 | 44.129 / 41.334 | 0 / 0 |
| Running totals, last input | 2,000 | 3 | 42.853 / 40.688 | 0.047 / 0.042 | 0 / 0 |
| One cycle amid scalar formulas | 20,000 + 1 | 3 | 240.531 / 219.877 | 242.316 / 218.594 | 3 / 3 |

Scalar anchors now retain incremental execution; genuine arrays avoid wasted
index builds before falling back. Editing the first running-total input still
affects every formula and requires dense range evaluation. The additional
eligibility checks add full-evaluation overhead in the sparse scalar sample;
these measurements are not a claim that every workload becomes faster.

Only generic calculation changes and synthetic tests belong here. Application
code and proprietary financial workbook fixtures stay in the private backend.

### Clipboard preparation and display ownership

Clipboard operations are prepared on isolated state containing only affected
cells, complete touched spill groups, and required formula rewrites. Ordinary
setters provide input and permission validation; preparation never evaluates
formulas or reads the clock. Metadata needed to resolve formulas/styles is
copied, but unrelated cell storage is not. Unit inference shares the ordinary
setter implementation and reads affected styles from the stage, with untouched
styles read from the full original model. Inferred styles are explicit diffs. Resolver forwarding includes signed-formula
scalar fallbacks. Pasted CSE anchors record their final copied style once;
dependent CSE rewrites retain their inferred-style diffs.
Every observed cell or link write is checked against the prepared footprint
before publication. Footprint lookups use primary source/destination bounds and
a deduplicated per-sheet spatial index, without expanding tall rectangles into
individual rows. Complete manual-link validation still scans worksheet link
maps, including untouched sheets: it catches direct metadata writes outside the
cell journal. This cost is retained with the metadata-copy strategy. Workbook-wide metadata copies and a broader read-through
staging redesign remain deferred; preparation is not constant-cost in workbook
metadata size. Commit publishes the prepared cells,
metadata and existing diffs without repeating fallible input validation. Rejected
preparation changes no live values, reports, caches, selection, history or queues.
Translated merges determine which formulas survive; invalid translated merges
continue to be skipped. Destination contents are captured before clearing and
sent as grouped clears before writes, preserving nonempty destinations through
undo/redo and allowing peers to replace existing CSE groups. Complete CSE cuts
and dependent CSE rewrites retain their
array kind and extent through grouped clears and existing array diffs, including
1x1 CSE formulas moved by merging. Partial CSE edits remain rejected. A moved
dynamic merge anchor retains its value but starts with a 1x1 cached extent.
Cross-sheet cuts retain references to cells outside the cut on their source
sheet (for example, `=C5` becomes `=Sheet1!C5` after moving to Sheet2).

Remote display conflicts are classified exhaustively, accumulated in application
order and pruned once per batch from both history stacks. Empty footprints skip
history traversal; unaffected shared supplements retain their handles. Merge
geometry, old/new spill owners and newly created or restored sheet identities
retire stale ownership, including reused sheet IDs. Ordinary encoded history
still is not rebased. Missing remote runtime results are not synthesized.

Merge recovery restores the cells a CSE array covered only for arrays written
through `UserModel`; the raw `Model::set_user_array_formula` keeps none, so a
peer merge over such an array requires a resync (`MERGE_RESYNC`). Every
autofill that changes merges replays atomically and rejects a peer array under
its merges as a retryable `AUTOFILL_CONFLICT`. Local merge, paste and
autofill conflicts can be skipped; a blocked CSE cut stays pending until the
conflict is cleared. Skipping a blocked redo clears all pending redo
entries. While saved CSE cells exist,
row and column moves run on a staged model copy, so a failed move changes
nothing; inserts, deletes and sheet edits validate first and run in place.

Scalar clears mark reports NotEvaluated and block forks while retaining an
internal baseline and accumulated clear positions eligible for incremental
evaluation. Report invalidation retires this baseline centrally. This automatic tracking
covers `range_clear_contents` and `range_clear_all`; other raw setters, including
`set_user_input(cell, "")`, require explicit incremental edit positions. Calls
without pending clear positions borrow the caller's edit list; eligible range
clear invalidation collects positions and detects arrays in one scan. Structural, spill/array,
settings/resource-limit and failed-calculation invalidation remain conservative.
Neutral and no-op edits do not carry pending formatting effects into later edits;
recovery from an earlier panic is the exception that repairs formatting.
Raw Model conditional-formatting mutations rebuild overlays without formula
calculation or report invalidation. Updates validate sheet and rule ownership
before adding a differential format, so rejected updates do not alter saved styles. Actual priority swaps refresh; boundary
no-ops do not. Failed live edits reconcile links and pending formatting from
stored results without calculating; partial mutations retain existing error
semantics. A failed edit can therefore leave a dependent formula's retained
result out of date, with `NotEvaluated`; its formatting reflects that displayed
result until calculation. Rejected no-op edits skip orphan-link scanning and
formatting. Isolated failed clipboard preparation still changes no live state.
Rewritten formulas and their array children/links retain equal cache supplements
when replay would recreate them. Unrelated equal values remain filtered.

Regional settings keep separate setter history and calculations. All selectable
values are validated before the first setter. If an unexpected later setter
fails, applied changes remain saved and redraw, while the drawer retains pending
selections and displays a translated error. No combined settings API is added.
Known rejections use exact canonical error strings; unexpected errors use the
translated fallback. Formula-language IDs come from a committed generated
TypeScript module derived from the engine generator JSON, without bundling its
formula translations or adding a binding API. Run `npm run generate:language-ids`
in the workbook package to regenerate it. Build/check workflows detect stale
output without rewriting it. Direct source imports need no Vite-injected globals
or consumer configuration.
Locale/timezone transition preflight rejects a whole incoming batch while paused
or when enabled iteration settings are invalid at that transition; iteration
setting changes alone remain allowed while paused. The Python retry example
catches WorkbookError and lets unrelated failures propagate.

The clipboard footprint is built through a consuming builder: membership queries
are available only after its spatial index is finalized. CSE discovery returns
only array ownership; operation counts are measured by test-only callers. The
shared invalid-iteration binary fixture belongs to `base/tests/fixtures`; Rust
and real-WASM tests read the same bytes. A native package smoke check verifies
that the packaged base tests compile without the surrounding webapp checkout.
The extracted crate is temporary; compilation honors `CARGO_TARGET_DIR` and
otherwise shares the repository target directory so dependency artifacts remain
cacheable. Python API documentation is also checked with Sphinx warnings treated
as errors, using the normal documentation logo assets.
