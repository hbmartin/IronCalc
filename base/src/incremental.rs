//! Conservative dependency invalidation, adapted from upstream PR #1435.
//! Demand evaluation decides runtime cycles; range edges never imply a cycle.
use crate::{
    evaluation::{scalar_calculation_cell, IterationBaseline, KeyBuild},
    expressions::{parser::Node, types::CellReferenceIndex},
    functions::Function,
    model::Model,
    types::{
        CalculationFailure, CalculationOutcome, CalculationPath, CalculationReport,
        IncrementalFallback,
    },
};
use std::borrow::Cow;
use std::collections::{HashMap, HashSet, VecDeque};
use std::ptr;
use std::sync::{Arc, Weak};

type Key = (u32, i32, i32);
type Rectangle = (u32, i32, i32, i32, i32);
type IndexedSpan = (i32, i32, usize);
/// What a successful incremental pass did.
struct IncrementalPass {
    /// The plan the pass ran: its `dirty` cells are the formula cells
    /// evaluated again, in sorted order.
    plan: Arc<RecalcPlan>,
    /// Whether the dependency index was built for this pass.
    index_rebuilt: bool,
}

/// How many recalculation plans a model keeps.
const PLAN_CACHE_CAPACITY: usize = 4;

/// What one set of edits makes dirty under one dependency index. It depends
/// on those two alone, so a loop that writes the same inputs again and again,
/// a Monte Carlo simulation, searches the index once.
pub(crate) struct RecalcPlan {
    /// The key: the edits sorted, without duplicates, pending clears included.
    edits: Vec<Key>,
    /// The formula cells to evaluate again, sorted.
    dirty: Vec<Key>,
    /// The order in which the dirty cells finished the first time the plan
    /// ran to success, recorded only if every one of them did. Evaluated in
    /// this order, each cell finds the cells it reads already done, so the
    /// recursion stays shallow and never unwinds. Only a hint: when branches
    /// change what a cell reads, evaluation still recurses on demand, and
    /// results never depend on the order.
    order: Option<Vec<Key>>,
}

impl RecalcPlan {
    /// Whether `order` is the dirty cells, each once.
    fn completes(&self, order: &[Key]) -> bool {
        if order.len() != self.dirty.len() {
            return false;
        }
        let mut sorted = order.to_vec();
        sorted.sort_unstable();
        sorted == self.dirty
    }

    #[cfg(test)]
    pub(crate) fn order(&self) -> Option<&[Key]> {
        self.order.as_deref()
    }
}

/// The plans made for the current dependency index, most recently used
/// first. Forks start with a copy of the list and extend their own.
#[derive(Clone, Default)]
pub(crate) struct PlanCache {
    /// The index the plans were made for. Only compared by address: a `Weak`
    /// keeps the allocation it points to, so no later index can have that
    /// address while this one is held.
    index: Weak<DependencyIndex>,
    plans: Vec<Arc<RecalcPlan>>,
}

impl PlanCache {
    /// Forgets the plans unless they were made for `index`.
    fn adopt(&mut self, index: &Arc<DependencyIndex>) {
        if !ptr::eq(self.index.as_ptr(), Arc::as_ptr(index)) {
            self.plans.clear();
            self.index = Arc::downgrade(index);
        }
    }

    /// The plan for `edits`, sorted but possibly repeated, moved to the front.
    fn get(&mut self, index: &Arc<DependencyIndex>, edits: &[Key]) -> Option<Arc<RecalcPlan>> {
        self.adopt(index);
        let position = self
            .plans
            .iter()
            .position(|plan| plan.edits.iter().eq(distinct(edits)))?;
        let plan = self.plans.remove(position);
        self.plans.insert(0, Arc::clone(&plan));
        Some(plan)
    }

    /// Adds `plan` in front, replacing any plan with the same edits and
    /// dropping the least recently used beyond the capacity.
    fn put(&mut self, index: &Arc<DependencyIndex>, plan: Arc<RecalcPlan>) {
        self.adopt(index);
        self.plans.retain(|known| known.edits != plan.edits);
        self.plans.insert(0, plan);
        self.plans.truncate(PLAN_CACHE_CAPACITY);
    }

    pub(crate) fn clear(&mut self) {
        *self = PlanCache::default();
    }

    #[cfg(test)]
    pub(crate) fn len(&self) -> usize {
        self.plans.len()
    }

    #[cfg(test)]
    pub(crate) fn plans(&self) -> &[Arc<RecalcPlan>] {
        &self.plans
    }
}

/// The cells the cycles of an iteration baseline reach under one dependency
/// index: its members and everything statically downstream of them. Both are
/// compared by address, as in `PlanCache`.
#[derive(Clone)]
pub(crate) struct CycleReach {
    index: Weak<DependencyIndex>,
    baseline: Weak<IterationBaseline>,
    cells: Arc<HashSet<Key, KeyBuild>>,
}

/// The keys of sorted `edits`, each once.
fn distinct(edits: &[Key]) -> impl Iterator<Item = &Key> + '_ {
    edits
        .iter()
        .enumerate()
        .filter(move |&(i, key)| i == 0 || edits[i - 1] != *key)
        .map(|(_, key)| key)
}
#[derive(Clone, Debug)]
pub(crate) enum Ref {
    Cell(u32, i32, i32),
    Range(u32, i32, i32, i32, i32),
}
#[derive(Default)]
pub(crate) struct DependencyIndex {
    formulas: HashMap<Key, Arc<Node>>,
    by_cell: HashMap<Key, Vec<Key>>,
    // Rectangles are deduplicated before column indexing. Thousands of lookups
    // can share one table range without thousands of duplicate containment tests.
    by_column: HashMap<(u32, i32), IntervalIndex>,
    wide: Vec<(Rectangle, usize)>,
    ranges: Vec<Vec<Key>>,
    volatile: HashSet<Key>,
    has_arrays: bool,
}
pub(crate) fn is_volatile(kind: &Function) -> bool {
    kind.is_random()
        || matches!(
            kind,
            Function::Now
                | Function::Today
                | Function::Indirect
                | Function::Offset
                | Function::Cell
                | Function::Info
        )
}

/// Collects what a formula at `cell` refers to. Returns true when the
/// references can only be known by evaluating (the formula is volatile).
pub(crate) fn collect(node: &Node, cell: Key, refs: &mut Vec<Ref>) -> bool {
    let (row0, column0) = (cell.1, cell.2);
    let many = |nodes: &[Node], refs: &mut Vec<Ref>| {
        let mut volatile = false;
        for n in nodes {
            volatile |= collect(n, cell, refs);
        }
        volatile
    };
    match node {
        Node::ReferenceKind {
            sheet_index,
            absolute_row,
            absolute_column,
            row,
            column,
            ..
        } => {
            let r = if *absolute_row { *row } else { row + row0 };
            let c = if *absolute_column {
                *column
            } else {
                column + column0
            };
            refs.push(Ref::Cell(*sheet_index, r, c));
            false
        }
        Node::RangeKind {
            sheet_index,
            absolute_row1,
            absolute_column1,
            row1,
            column1,
            absolute_row2,
            absolute_column2,
            row2,
            column2,
            ..
        } => {
            let r1 = if *absolute_row1 { *row1 } else { row1 + row0 };
            let r2 = if *absolute_row2 { *row2 } else { row2 + row0 };
            let c1 = if *absolute_column1 {
                *column1
            } else {
                column1 + column0
            };
            let c2 = if *absolute_column2 {
                *column2
            } else {
                column2 + column0
            };
            refs.push(Ref::Range(
                *sheet_index,
                r1.min(r2),
                c1.min(c2),
                r1.max(r2),
                c1.max(c2),
            ));
            false
        }
        Node::OpRangeKind { left, right } => {
            // A1:INDEX(...) is only known when evaluated
            collect(left, cell, refs);
            collect(right, cell, refs);
            true
        }
        Node::OpConcatenateKind { left, right }
        | Node::OpSumKind { left, right, .. }
        | Node::OpProductKind { left, right, .. }
        | Node::OpPowerKind { left, right }
        | Node::CompareKind { left, right, .. } => {
            let a = collect(left, cell, refs);
            collect(right, cell, refs) || a
        }
        Node::FunctionKind { kind, args } => many(args, refs) || is_volatile(kind),
        Node::LambdaDefKind { body, .. } => collect(body, cell, refs),
        Node::LambdaCallKind { lambda, args } => {
            let a = collect(lambda, cell, refs);
            many(args, refs) || a
        }
        Node::NamedFunctionKind { args, .. } => {
            many(args, refs);
            true
        }
        // A name or table may point anywhere, and can change
        Node::DefinedNameKind { .. } | Node::TableNameKind(_) => true,
        Node::ImplicitIntersection { child, .. }
        | Node::SpillRangeOperator { child }
        | Node::UnaryKind { right: child, .. } => collect(child, cell, refs),
        Node::BooleanKind(_)
        | Node::NumberKind(_)
        | Node::StringKind(_)
        | Node::WrongReferenceKind { .. }
        | Node::WrongRangeKind { .. }
        | Node::ArrayKind(_)
        | Node::NamedVariableKind { .. }
        | Node::ErrorKind(_)
        | Node::ParseErrorKind { .. }
        | Node::EmptyArgKind => false,
    }
}

// A balanced immutable interval tree. Each node caches its subtree's maximum
// endpoint, so queries skip spans that cannot contain the edited row.
#[derive(Default)]
struct IntervalIndex {
    spans: Vec<IndexedSpan>,
    maxima: Vec<i32>,
}
impl IntervalIndex {
    fn push(&mut self, span: IndexedSpan) {
        self.spans.push(span);
    }
    fn finish(&mut self) {
        self.spans.sort_unstable();
        self.maxima.resize(self.spans.len(), 0);
        fn build(spans: &[IndexedSpan], maxima: &mut [i32]) -> i32 {
            if spans.is_empty() {
                return i32::MIN;
            }
            let mid = spans.len() / 2;
            let (left, right) = maxima.split_at_mut(mid);
            let max = spans[mid]
                .1
                .max(build(&spans[..mid], left))
                .max(build(&spans[mid + 1..], &mut right[1..]));
            right[0] = max;
            max
        }
        build(&self.spans, &mut self.maxima);
    }
    fn containing(&self, row: i32, mut emit: impl FnMut(usize)) {
        fn visit(spans: &[IndexedSpan], maxima: &[i32], row: i32, emit: &mut impl FnMut(usize)) {
            if spans.is_empty() {
                return;
            }
            let mid = spans.len() / 2;
            if maxima[mid] < row || spans[0].0 > row {
                return;
            }
            visit(&spans[..mid], &maxima[..mid], row, emit);
            let (first, last, id) = spans[mid];
            if first <= row && row <= last {
                emit(id);
            }
            if first <= row {
                visit(&spans[mid + 1..], &maxima[mid + 1..], row, emit);
            }
        }
        visit(&self.spans, &self.maxima, row, &mut emit);
    }
}

impl DependencyIndex {
    /// Whether the index found an array formula or a spill.
    pub(crate) fn has_arrays(&self) -> bool {
        self.has_arrays
    }

    /// Adds the formulas that read `cell` to `out`. `expanded` has one flag
    /// per rectangle: the formulas reading a rectangle are added only once.
    fn dependents(&self, cell: Key, expanded: &mut [bool], out: &mut Vec<Key>) {
        let (sheet, row, column) = cell;
        if let Some(deps) = self.by_cell.get(&cell) {
            out.extend(deps);
        }
        let mut emit = |id: usize| {
            if !expanded[id] {
                expanded[id] = true;
                out.extend(&self.ranges[id]);
            }
        };
        if let Some(ranges) = self.by_column.get(&(sheet, column)) {
            ranges.containing(row, &mut emit);
        }
        for &((s, r1, c1, r2, c2), id) in &self.wide {
            if s == sheet && r1 <= row && row <= r2 && c1 <= column && column <= c2 {
                emit(id);
            }
        }
    }

    /// `seeds` and every cell that depends on one of them, as far as the
    /// formulas say without being evaluated.
    fn downstream(&self, seeds: impl IntoIterator<Item = Key>) -> HashSet<Key, KeyBuild> {
        let mut seen = HashSet::default();
        let mut queue: VecDeque<Key> = seeds.into_iter().collect();
        let mut next = Vec::new();
        let mut expanded = vec![false; self.ranges.len()];
        while let Some(cell) = queue.pop_front() {
            if !seen.insert(cell) {
                continue;
            }
            next.clear();
            self.dependents(cell, &mut expanded, &mut next);
            queue.extend(next.iter().copied().filter(|d| !seen.contains(d)));
        }
        seen
    }

    /// The plan for `edits`, sorted but possibly repeated: the formulas that
    /// depend on an edit or on a volatile formula, or are one.
    fn plan(&self, edits: &[Key]) -> RecalcPlan {
        let seeds = edits.iter().chain(&self.volatile).copied();
        let mut dirty: Vec<Key> = self
            .downstream(seeds)
            .into_iter()
            .filter(|cell| self.formulas.contains_key(cell))
            .collect();
        dirty.sort_unstable();
        RecalcPlan {
            edits: distinct(edits).copied().collect(),
            dirty,
            order: None,
        }
    }
}

impl Model<'_> {
    fn incremental_node(&self, cell: Key) -> Option<Arc<Node>> {
        let formula = self
            .workbook
            .worksheets
            .get(cell.0 as usize)?
            .cell(cell.1, cell.2)?
            .get_formula()?;
        self.parsed_formulas
            .get(cell.0 as usize)?
            .get(formula as usize)
            .map(|(node, _)| Arc::clone(node))
    }

    fn build_dependency_index(&mut self) {
        #[cfg(test)]
        {
            self.evaluation.dependency_index_builds += 1;
        }
        let mut index = DependencyIndex::default();
        let mut rectangles: HashMap<Rectangle, usize> = HashMap::new();
        for (sheet, worksheet) in self.workbook.worksheets.iter().enumerate() {
            for (row, column, cell) in worksheet.sheet_data.cells() {
                index.has_arrays |= !scalar_calculation_cell(&cell);
                let Some(formula) = cell.get_formula() else {
                    continue;
                };
                let Some((node, _)) = self.parsed_formulas[sheet].get(formula as usize) else {
                    continue;
                };
                let key = (sheet as u32, row, column);
                let mut refs = Vec::new();
                if collect(node, key, &mut refs) {
                    index.volatile.insert(key);
                }
                index.formulas.insert(key, Arc::clone(node));
                for reference in refs {
                    match reference {
                        Ref::Cell(s, r, c) => {
                            index.by_cell.entry((s, r, c)).or_default().push(key);
                        }
                        Ref::Range(s, r1, c1, r2, c2) => {
                            let rectangle = (s, r1, c1, r2, c2);
                            let id = if let Some(id) = rectangles.get(&rectangle) {
                                *id
                            } else {
                                let id = index.ranges.len();
                                index.ranges.push(Vec::new());
                                rectangles.insert(rectangle, id);
                                if c2 - c1 < 1024 {
                                    for c in c1..=c2 {
                                        index
                                            .by_column
                                            .entry((s, c))
                                            .or_default()
                                            .push((r1, r2, id));
                                    }
                                } else {
                                    index.wide.push((rectangle, id));
                                }
                                id
                            };
                            index.ranges[id].push(key);
                        }
                    }
                }
            }
        }
        for spans in index.by_column.values_mut() {
            spans.finish();
        }
        self.dependency_index = Some(Arc::new(index));
    }

    /// Recalculate after edits to cell values/formulas, supplying every edited
    /// cell. Scalar clears from [`Model::range_clear_contents`] and
    /// [`Model::range_clear_all`] are included automatically. Other raw setters,
    /// including `set_user_input(cell, "")`, still require explicit edit positions.
    /// Structural model APIs automatically invalidate the baseline.
    /// Direct workbook mutations still require a full evaluation.
    /// `None` means the full evaluation path was selected. Inspect
    /// [`Model::evaluation_report`] to determine whether it completed successfully.
    pub fn evaluate_incremental(&mut self, edited: &[(u32, i32, i32)]) -> Option<Vec<Key>> {
        let changed = self.evaluate_incremental_headless(edited);
        self.evaluate_conditional_formatting();
        changed
    }

    /// Incremental calculation without UI caches. Array calculations, and
    /// iterative ones whose edits reach a cycle, conservatively retain the
    /// full evaluator and its convergence contract.
    /// [`Model::calculate_incremental`] also says which path was taken and why.
    pub fn evaluate_incremental_headless(
        &mut self,
        edited: &[(u32, i32, i32)],
    ) -> Option<Vec<Key>> {
        self.incremental_core(edited)
            .ok()
            .map(|pass| pass.plan.dirty.clone())
    }

    /// Recalculates after edits like [`Model::evaluate_incremental_headless`],
    /// and returns the report with the path that produced it: the number of
    /// formulas evaluated again, or why a full evaluation ran instead (see
    /// [`IncrementalFallback`] for the order in which reasons are checked).
    /// Supply every edited cell, as for `evaluate_incremental_headless`.
    ///
    /// # Examples
    ///
    /// ```
    /// # use ironcalc_base::Model;
    /// # use ironcalc_base::cell::CellValue;
    /// # use ironcalc_base::types::{CalculationPath, IncrementalFallback};
    /// # fn main() -> Result<(), Box<dyn std::error::Error>> {
    /// let mut model = Model::new_empty("model", "en", "UTC", "en")?;
    /// model.update_cell_with_number(0, 1, 1, 2.0)?;
    /// model.update_cell_with_formula(0, 1, 2, "=A1*10".to_string())?;
    /// model.update_cell_with_formula(0, 2, 2, "=7".to_string())?;
    ///
    /// // Nothing has been calculated yet: the first call is full.
    /// let outcome = model.calculate_incremental(&[]);
    /// outcome.check()?;
    /// assert_eq!(
    ///     outcome.path,
    ///     CalculationPath::Fallback { reason: IncrementalFallback::NotEvaluated }
    /// );
    ///
    /// // Only B1 reads A1.
    /// model.update_cell_with_number(0, 1, 1, 3.0)?;
    /// let outcome = model.calculate_incremental(&[(0, 1, 1)]);
    /// outcome.check()?;
    /// assert!(matches!(outcome.path, CalculationPath::Incremental { recomputed: 1, .. }));
    /// assert_eq!(model.get_cell_value_by_index(0, 1, 2)?, CellValue::Number(30.0));
    /// # Ok(())
    /// # }
    /// ```
    #[must_use = "a calculation can fail: inspect the outcome, e.g. with `check()`"]
    pub fn calculate_incremental(&mut self, edited: &[(u32, i32, i32)]) -> CalculationOutcome {
        let path = match self.incremental_core(edited) {
            Ok(pass) => CalculationPath::Incremental {
                recomputed: pass.plan.dirty.len(),
                index_rebuilt: pass.index_rebuilt,
            },
            Err(reason) => CalculationPath::Fallback { reason },
        };
        CalculationOutcome {
            report: self.evaluation.report.clone(),
            path,
        }
    }

    /// Runs the full evaluation in place of an incremental pass. `index`, if
    /// given, has been checked against the edits: the full evaluation keeps
    /// it when the workbook has no array, so the next pass need not build it.
    fn fall_back(
        &mut self,
        reason: IncrementalFallback,
        index: Option<Arc<DependencyIndex>>,
    ) -> IncrementalFallback {
        self.evaluate_full(index);
        reason
    }

    /// Why the last calculation cannot seed an incremental pass, if it cannot.
    /// The order is documented on [`IncrementalFallback`].
    fn baseline_fallback(&self) -> Option<IncrementalFallback> {
        let evaluation = &self.evaluation;
        let report = &evaluation.report;
        // A range clear retires the report but keeps a converged baseline.
        let retained = report.converged || evaluation.pending_scalar_clears.is_some();
        let reason = if !retained {
            match report.failure {
                Some(CalculationFailure::NotEvaluated) => IncrementalFallback::NotEvaluated,
                Some(CalculationFailure::CircularReference | CalculationFailure::CyclicArray) => {
                    IncrementalFallback::CircularBaseline
                }
                _ => IncrementalFallback::UnsuccessfulBaseline,
            }
        } else if evaluation.scalar_only.is_none()
            || evaluation.settings_fingerprint.is_none()
            || evaluation.cells.is_empty()
        {
            IncrementalFallback::NotEvaluated
        } else if evaluation.scalar_only == Some(false) {
            IncrementalFallback::ArrayFormulas
        } else if !evaluation.circular.is_empty() {
            IncrementalFallback::CircularBaseline
        } else if !self.settings_match_calculation() {
            // Settings written directly to the public workbook since the last
            // full evaluation (e.g. disabling iteration) invalidate its results.
            IncrementalFallback::SettingsChanged
        } else if self.workbook.settings.iterative_calculation.enabled
            && self.iteration_baseline().is_none()
        {
            IncrementalFallback::IterationBaselineUnavailable
        } else {
            return None;
        };
        Some(reason)
    }

    /// Why the results of an incremental pass cannot stand, if they cannot.
    fn pass_fallback(&self, dirty: &[Key]) -> Option<IncrementalFallback> {
        let evaluation = &self.evaluation;
        let became_array = || {
            dirty.iter().any(|&(s, r, c)| {
                self.workbook.worksheets[s as usize]
                    .cell(r, c)
                    .is_some_and(|cell| !scalar_calculation_cell(&cell))
            })
        };
        if !evaluation.circular.is_empty() {
            Some(IncrementalFallback::CycleDetected)
        } else if evaluation.restart.is_some() {
            Some(IncrementalFallback::SpillRestart)
        } else if became_array() {
            Some(IncrementalFallback::BecameArray)
        } else if evaluation.spill_changed {
            Some(IncrementalFallback::SpillChanged)
        } else if evaluation.recursion_limit_hit {
            Some(IncrementalFallback::RecursionLimit)
        } else {
            None
        }
    }

    /// The incremental calculation. Every `Err` has run the full evaluation,
    /// whose report then stands.
    fn incremental_core(&mut self, edited: &[Key]) -> Result<IncrementalPass, IncrementalFallback> {
        let _clock = self.start_calculation();
        let _writes = self.observe_calculation_writes();
        if let Some(reason) = self.baseline_fallback() {
            // The edits include the pending clears, which the full
            // evaluation discards.
            let pending = self.evaluation.pending_scalar_clears.iter().flatten();
            let edits = edited.iter().chain(pending);
            let index = (self.dependency_index.as_ref())
                .filter(|index| self.index_matches(index, edits))
                .cloned();
            return Err(self.fall_back(reason, index));
        }
        let mut index_rebuilt = false;
        if self.dependency_index.is_none() {
            self.build_dependency_index();
            index_rebuilt = true;
        }
        let edits = self.take_edits(edited);
        let edited = edits.as_ref();
        // Building always stores an index. Should that ever change, fall back
        // rather than leave the edits uncalculated.
        let Some(mut index) = self.dependency_index.clone() else {
            return Err(self.fall_back(IncrementalFallback::NotEvaluated, None));
        };
        if !self.index_matches(&index, edited) {
            self.build_dependency_index();
            index_rebuilt = true;
            let Some(rebuilt) = self.dependency_index.clone() else {
                return Err(self.fall_back(IncrementalFallback::NotEvaluated, None));
            };
            index = rebuilt;
        }
        if index.has_arrays {
            return Err(self.fall_back(IncrementalFallback::ArrayFormulas, None));
        }
        let plan = match self.evaluation.plans.get(&index, edited) {
            Some(plan) => {
                #[cfg(test)]
                {
                    self.evaluation.plan_cache_hits += 1;
                }
                plan
            }
            None => {
                #[cfg(test)]
                {
                    self.evaluation.plan_cache_misses += 1;
                }
                let plan = Arc::new(index.plan(edited));
                self.evaluation.plans.put(&index, Arc::clone(&plan));
                plan
            }
        };
        let dirty = &plan.dirty;
        // With iteration enabled, the baseline is the converged iteration:
        // it stands only if no cycle has a dirty input or result.
        let iteration = self.iteration_baseline();
        if let Some(baseline) = &iteration {
            if self.edits_reach_cycles(&index, baseline, dirty) {
                return Err(self.fall_back(IncrementalFallback::EditsReachCycles, Some(index)));
            }
        }
        for cell in dirty {
            self.evaluation.cells.remove(cell);
            self.remove_dynamic_link(cell);
        }
        for cell in edited {
            self.evaluation.cells.remove(cell);
        }
        self.evaluation.seen.clear();
        self.evaluation.seen_ranges.clear();
        self.evaluation.stack.clear();
        self.evaluation.restart = None;
        self.evaluation.depth = 0;
        self.evaluation.unwinding = false;
        self.evaluation.in_pass = true;
        // As in `run_pass`: reads are only recorded when a dynamic anchor
        // could contradict them.
        self.evaluation.record_reads = !self.evaluation.anchor_order.is_empty();
        self.evaluation.recursion_limit_hit = false;
        self.evaluation.recursion_failures.clear();
        self.evaluation.spill_changed = false;
        self.evaluation.lambda_depth = 0;
        self.clear_variable_stack();
        self.clear_lambdas();
        // Sorted order until a pass has recorded the order cells finish in.
        let roots = plan.order.as_deref().unwrap_or(dirty);
        self.evaluation.completion =
            (plan.order.is_none()).then(|| Vec::with_capacity(dirty.len()));
        for &(sheet, row, column) in roots {
            let cell = CellReferenceIndex { sheet, row, column };
            self.evaluation.root = Some(cell);
            self.evaluate_cell(cell);
            if self.evaluation.restart.is_some() || !self.evaluation.circular.is_empty() {
                break;
            }
        }
        self.evaluation.in_pass = false;
        self.evaluation.root = None;
        let completion = self.evaluation.completion.take();
        if let Some(reason) = self.pass_fallback(dirty) {
            return Err(self.fall_back(reason, Some(index)));
        }
        if let Some(order) = completion.filter(|order| plan.completes(order)) {
            let recorded = RecalcPlan {
                edits: plan.edits.clone(),
                dirty: plan.dirty.clone(),
                order: Some(order),
            };
            self.evaluation.plans.put(&index, Arc::new(recorded));
        }
        self.evaluation.report = match &iteration {
            // No cycle changed: the iteration would run again as it ran.
            Some(baseline) => baseline.report.clone(),
            None => {
                self.evaluation.iteration_baseline = None;
                CalculationReport {
                    converged: true,
                    iterations: 1,
                    residual: 0.0,
                    had_circular_references: false,
                    failure: None::<CalculationFailure>,
                }
            }
        };
        self.dependency_index = Some(index);
        self.record_display_timestamp();
        Ok(IncrementalPass {
            plan,
            index_rebuilt,
        })
    }

    /// The converged iterative calculation to stand on, if iteration is
    /// enabled and one was made under the current settings.
    fn iteration_baseline(&self) -> Option<Arc<IterationBaseline>> {
        let settings = &self.workbook.settings.iterative_calculation;
        let require_two = self.evaluation.require_two_iterative_passes;
        (self.evaluation.iteration_baseline.as_ref())
            .filter(|baseline| settings.enabled && baseline.matches(settings, require_two))
            .cloned()
    }

    /// Whether a dirty cell is on a cycle of `baseline` or downstream of one.
    fn edits_reach_cycles(
        &mut self,
        index: &Arc<DependencyIndex>,
        baseline: &Arc<IterationBaseline>,
        dirty: &[Key],
    ) -> bool {
        if baseline.members.is_empty() {
            return false;
        }
        let cached = (self.evaluation.cycle_reach.as_ref())
            .filter(|reach| {
                ptr::eq(reach.index.as_ptr(), Arc::as_ptr(index))
                    && ptr::eq(reach.baseline.as_ptr(), Arc::as_ptr(baseline))
            })
            .map(|reach| Arc::clone(&reach.cells));
        let reach = cached.unwrap_or_else(|| {
            let cells = Arc::new(index.downstream(baseline.members.iter().copied()));
            self.evaluation.cycle_reach = Some(CycleReach {
                index: Arc::downgrade(index),
                baseline: Arc::downgrade(baseline),
                cells: Arc::clone(&cells),
            });
            cells
        });
        // `dirty` is sorted: search it when the reach is the smaller.
        if reach.len() < dirty.len() {
            reach.iter().any(|cell| dirty.binary_search(cell).is_ok())
        } else {
            dirty.iter().any(|cell| reach.contains(cell))
        }
    }

    /// The edits sorted, pending scalar clears included; they are taken.
    /// Borrowed when there is nothing to add and the caller sorted them.
    fn take_edits<'e>(&mut self, edited: &'e [Key]) -> Cow<'e, [Key]> {
        let pending = self
            .evaluation
            .pending_scalar_clears
            .take()
            .filter(|pending| !pending.is_empty());
        if pending.is_none() && edited.is_sorted() {
            return Cow::Borrowed(edited);
        }
        #[cfg(test)]
        {
            self.evaluation.display.incremental_edit_allocations += 1;
        }
        let mut combined = edited.to_vec();
        combined.extend(pending.into_iter().flatten());
        combined.sort_unstable();
        combined.dedup();
        Cow::Owned(combined)
    }

    /// Whether `index` holds the formula each edited cell now has, the same
    /// parsed tree, or no formula where the cell has none.
    fn index_matches<'k>(
        &self,
        index: &DependencyIndex,
        edits: impl IntoIterator<Item = &'k Key>,
    ) -> bool {
        edits.into_iter().all(
            |key| match (index.formulas.get(key), self.incremental_node(*key)) {
                (None, None) => true,
                (Some(a), Some(b)) => Arc::ptr_eq(a, &b),
                _ => false,
            },
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn interval_queries_match_linear_containment() {
        let mut index = IntervalIndex::default();
        for id in 0..2000 {
            let start = (id * 193 % 4000) as i32;
            index.push((start, start + (id % 19) as i32, id));
        }
        index.finish();
        for row in [-1, 0, 1, 10, 999, 2000, 3999, 5000] {
            let mut actual = Vec::new();
            index.containing(row, |id| actual.push(id));
            actual.sort_unstable();
            let mut expected: Vec<_> = index
                .spans
                .iter()
                .filter(|&&(a, b, _)| a <= row && row <= b)
                .map(|&(_, _, id)| id)
                .collect();
            expected.sort_unstable();
            assert_eq!(actual, expected);
        }
    }

    #[test]
    fn rectangles_expand_once_across_columns_and_reads() {
        let mut index = DependencyIndex::default();
        index.ranges.push(vec![(0, 10, 10)]);
        for col in [1, 2] {
            let spans = index.by_column.entry((0, col)).or_default();
            spans.push((1, 10, 0));
            spans.finish();
        }
        let mut expanded = vec![false; index.ranges.len()];
        let mut out = Vec::new();
        for row in 1..=10 {
            for col in [1, 2] {
                index.dependents((0, row, col), &mut expanded, &mut out);
            }
        }
        assert_eq!(out, vec![(0, 10, 10)]);
    }
}
