//! Conservative dependency invalidation, adapted from upstream PR #1435.
//! Demand evaluation decides runtime cycles; range edges never imply a cycle.
use crate::{
    constants::{LAST_COLUMN, LAST_ROW},
    evaluation::{scalar_calculation_cell, FormulaIdentity, IterationBaseline, KeyBuild},
    expressions::{parser::Node, types::CellReferenceIndex},
    functions::Function,
    inspect::for_each_child,
    model::Model,
    names::ParsedDefinedName,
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

/// Keeps speculative spill writes out of a subsequent full evaluation.
struct IncrementalSpillScope<'s, 'a> {
    model: &'s mut Model<'a>,
}

impl<'s, 'a> IncrementalSpillScope<'s, 'a> {
    fn new(model: &'s mut Model<'a>) -> Self {
        model.evaluation.incremental_spill_snapshots = Some(Vec::new());
        Self { model }
    }

    fn restore(&mut self) {
        if let Some(snapshots) = self.model.evaluation.incremental_spill_snapshots.take() {
            for (sheet, data) in snapshots {
                self.model.workbook.worksheets[sheet as usize].sheet_data = data;
            }
        }
    }
}

impl Drop for IncrementalSpillScope<'_, '_> {
    fn drop(&mut self) {
        self.model.evaluation.incremental_spill_snapshots = None;
    }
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
    always_dirty: HashSet<Key>,
    has_unresolved_reads: bool,
    clipped_drivers: HashMap<u32, (bool, bool)>,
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

/// A cell or rectangle written directly in the formula.
fn static_reference(node: &Node, (_, row0, column0): Key) -> Option<Ref> {
    let row_at = |row, absolute| if absolute { row } else { row + row0 };
    let col_at = |column, absolute| if absolute { column } else { column + column0 };
    match node {
        Node::ReferenceKind {
            sheet_index,
            absolute_row,
            absolute_column,
            row,
            column,
            ..
        } => Some(Ref::Cell(
            *sheet_index,
            row_at(*row, *absolute_row),
            col_at(*column, *absolute_column),
        )),
        Node::RangeKind {
            sheet_index,
            absolute_row1,
            absolute_column1,
            absolute_row2,
            absolute_column2,
            row1,
            column1,
            row2,
            column2,
            ..
        } => {
            let r1 = row_at(*row1, *absolute_row1);
            let r2 = row_at(*row2, *absolute_row2);
            let c1 = col_at(*column1, *absolute_column1);
            let c2 = col_at(*column2, *absolute_column2);
            Some(Ref::Range(
                *sheet_index,
                r1.min(r2),
                c1.min(c2),
                r1.max(r2),
                c1.max(c2),
            ))
        }
        _ => None,
    }
}

impl Ref {
    pub(crate) fn bounds(&self) -> Rectangle {
        match *self {
            Ref::Cell(s, r, c) => (s, r, c, r, c),
            Ref::Range(s, r1, c1, r2, c2) => (s, r1, c1, r2, c2),
        }
    }
}

fn bounded_reference(model: &Model<'_>, node: &Node, cell: Key) -> Option<Ref> {
    if let Node::DefinedNameKind { name, scope, .. } = node {
        return match model.get_parsed_defined_name(name, *scope)? {
            ParsedDefinedName::CellReference(c) => Some(Ref::Cell(c.sheet, c.row, c.column)),
            ParsedDefinedName::RangeReference(range) => Some(Ref::Range(
                range.left.sheet,
                range.left.row.min(range.right.row),
                range.left.column.min(range.right.column),
                range.left.row.max(range.right.row),
                range.left.column.max(range.right.column),
            )),
            _ => None,
        };
    }
    static_reference(node, cell)
}

/// The conditional aggregates walk the driving range and read each criteria
/// range at the same offsets. Their reads may extend past a criteria range's
/// written bounds. The driver may be clipped to the sheet's used bounds.
#[derive(Default)]
pub(crate) struct CriteriaReads {
    pub unresolved: bool,
    pub cross_sheet_clipping: bool,
    driver: Option<(u32, bool, bool)>,
}

pub(crate) fn criteria_reads(
    model: &Model<'_>,
    kind: &Function,
    args: &[Node],
    cell: Key,
    mut add: impl FnMut(Ref),
) -> CriteriaReads {
    let (driver, first, step) = match kind {
        Function::Countifs if args.len() >= 2 && args.len().is_multiple_of(2) => (0, 2, 2),
        Function::Sumif | Function::Averageif if args.len() == 3 => (2, 0, 3),
        Function::Sumifs | Function::Averageifs | Function::Minifs | Function::Maxifs
            if args.len() >= 3 && !args.len().is_multiple_of(2) =>
        {
            (0, 1, 2)
        }
        _ => return CriteriaReads::default(),
    };
    let Some(driving_range) = bounded_reference(model, &args[driver], cell) else {
        return CriteriaReads {
            unresolved: true,
            ..Default::default()
        };
    };
    let (driver_sheet, top, left, bottom, right) = driving_range.bounds();
    let clip_rows = top == 1 && bottom == LAST_ROW;
    let clip_columns = left == 1 && right == LAST_COLUMN;
    let mut reads = CriteriaReads {
        driver: (clip_rows || clip_columns).then_some((driver_sheet, clip_rows, clip_columns)),
        ..Default::default()
    };
    for criteria_range in args[first..].iter().step_by(step) {
        if let Some(reference) = bounded_reference(model, criteria_range, cell) {
            let (sheet, r1, c1, r2, c2) = reference.bounds();
            // The driving sheet's used area limits the reads in other
            // sheets and can grow after an edit outside the written ranges.
            reads.cross_sheet_clipping |= reads.driver.is_some() && sheet != driver_sheet;
            let first_row = r1.max(1);
            let first_column = c1.max(1);
            let last_row = (r1 + (bottom - top)).min(LAST_ROW);
            let last_column = (c1 + (right - left)).min(LAST_COLUMN);
            if (last_row > r2 || last_column > c2)
                && first_row <= last_row
                && first_column <= last_column
            {
                add(Ref::Range(
                    sheet,
                    first_row,
                    first_column,
                    last_row,
                    last_column,
                ));
            }
        } else {
            reads.unresolved = true;
        }
    }
    reads
}

#[derive(Default)]
pub(crate) struct FormulaDependencies {
    pub(crate) refs: Vec<Ref>,
    pub(crate) volatile: bool,
    pub(crate) unresolved: bool,
    clipped_drivers: Vec<(u32, bool, bool)>,
}

/// Collects the formula's statically bounded reads separately from either
/// reason the formula must run again on every calculation.
pub(crate) fn collect(model: &Model<'_>, node: &Node, cell: Key) -> FormulaDependencies {
    let mut dependencies = FormulaDependencies::default();
    collect_node(model, node, cell, &mut Vec::new(), &mut dependencies);
    dependencies
}

fn collect_node<'n>(
    model: &Model<'_>,
    node: &'n Node,
    cell: Key,
    bound: &mut Vec<(&'n str, bool)>,
    dependencies: &mut FormulaDependencies,
) {
    if let Some(reference) = bounded_reference(model, node, cell) {
        dependencies.refs.push(reference);
        return;
    }
    match node {
        Node::FunctionKind {
            kind: Function::Let,
            args,
        } if args.len() >= 3 && !args.len().is_multiple_of(2) => {
            let depth = bound.len();
            let (bindings, body) = args.split_at(args.len() - 1);
            for [variable, value] in bindings.as_chunks::<2>().0 {
                if let Node::NamedVariableKind { name, .. } = variable {
                    bound.push((name, matches!(value, Node::LambdaDefKind { .. })));
                }
                collect_node(model, value, cell, bound, dependencies);
            }
            collect_node(model, &body[0], cell, bound, dependencies);
            bound.truncate(depth);
            return;
        }
        Node::LambdaDefKind { parameters, body } => {
            let depth = bound.len();
            bound.extend(
                parameters
                    .iter()
                    .map(|parameter| (parameter.name.as_str(), false)),
            );
            collect_node(model, body, cell, bound, dependencies);
            bound.truncate(depth);
            return;
        }
        Node::FunctionKind { kind, args } => {
            if matches!(kind, Function::Indirect | Function::Offset) {
                dependencies.unresolved = true;
            } else {
                dependencies.volatile |= is_volatile(kind);
            }
            let reads = criteria_reads(model, kind, args, cell, |reference| {
                dependencies.refs.push(reference)
            });
            dependencies.unresolved |= reads.unresolved;
            if reads.cross_sheet_clipping {
                dependencies.clipped_drivers.extend(reads.driver);
            }
        }
        Node::SpillRangeOperator { child } => {
            if let Some(reference @ Ref::Cell(..)) = static_reference(child, cell) {
                // In a scalar pass the anchor has no other results. The pass
                // falls back if it acquires children or becomes blocked.
                dependencies.refs.push(reference);
                return;
            }
            dependencies.unresolved = true;
        }
        Node::NamedFunctionKind { name, .. } => {
            // The evaluator assigns LET variable ids when it runs. Match the
            // nearest declaration in the stored AST by the same name.
            let direct_lambda = bound
                .iter()
                .rev()
                .find(|(binding, _)| binding == name)
                .is_some_and(|(_, lambda)| *lambda);
            dependencies.unresolved |= !direct_lambda;
        }
        Node::OpRangeKind { .. } | Node::TableNameKind(_) | Node::DefinedNameKind { .. } => {
            dependencies.unresolved = true
        }
        Node::NamedVariableKind { name, id: None }
            if !model.parsed_named_functions.is_empty()
                && !bound.iter().any(|(binding, _)| binding == name) =>
        {
            // A free variable may be a named function passed as a value, e.g.
            // REDUCE(0, A1, MyFn). Its body may read cells absent from the call.
            dependencies.unresolved |= model
                .get_parsed_named_function(name, Some(cell.0))
                .is_some();
        }
        _ => {}
    }
    for_each_child(node, &mut |child| {
        collect_node(model, child, cell, bound, dependencies)
    });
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
        let seeds = edits.iter().chain(&self.always_dirty).copied();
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
                let dependencies = collect(self, node, key);
                if dependencies.volatile
                    || dependencies.unresolved
                    || !dependencies.clipped_drivers.is_empty()
                {
                    index.always_dirty.insert(key);
                }
                for (sheet, rows, columns) in dependencies.clipped_drivers {
                    let driver = index.clipped_drivers.entry(sheet).or_default();
                    driver.0 |= rows;
                    driver.1 |= columns;
                }
                index.has_unresolved_reads |= dependencies.unresolved;
                index.formulas.insert(key, Arc::clone(node));
                for reference in dependencies.refs {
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

    /// Captures sheet contents lazily, only when a spill may write children.
    pub(crate) fn snapshot_before_spill_write(&mut self, sheet: u32) {
        if let Some(snapshots) = &mut self.evaluation.incremental_spill_snapshots {
            if !snapshots.iter().any(|(saved, _)| *saved == sheet) {
                snapshots.push((
                    sheet,
                    self.workbook.worksheets[sheet as usize].sheet_data.clone(),
                ));
            }
        }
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
        let iteration = self.iteration_baseline();
        if let Some(baseline) = &iteration {
            if let Some(reason) = self.iteration_fallback(&index, baseline, &plan) {
                return Err(self.fall_back(reason, Some(index)));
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
        let fallback = {
            let mut spill_scope = IncrementalSpillScope::new(self);
            let model = &mut *spill_scope.model;
            for &(sheet, row, column) in roots {
                let cell = CellReferenceIndex { sheet, row, column };
                model.evaluation.root = Some(cell);
                model.evaluate_cell(cell);
                if model.evaluation.restart.is_some() || !model.evaluation.circular.is_empty() {
                    break;
                }
            }
            model.evaluation.in_pass = false;
            model.evaluation.root = None;
            let fallback = model.pass_fallback(dirty);
            if fallback.is_some() {
                spill_scope.restore();
            }
            fallback
        };
        let completion = self.evaluation.completion.take();
        if let Some(reason) = fallback {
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

    fn iteration_fallback(
        &mut self,
        index: &Arc<DependencyIndex>,
        baseline: &Arc<IterationBaseline>,
        plan: &RecalcPlan,
    ) -> Option<IncrementalFallback> {
        if baseline.members.is_empty() {
            return None;
        }
        // A deleted cycle member is still in the edits, even when it no longer
        // contributes to the dirty formula set.
        if plan
            .edits
            .iter()
            .any(|key| baseline.members.binary_search(key).is_ok())
            || self.edits_reach_cycles(index, baseline, &plan.dirty)
        {
            return Some(IncrementalFallback::EditsReachCycles);
        }
        // A formula that no longer reads a cycle can disappear from its
        // downstream graph. An unresolved reader can enter the cycle through
        // a different member without any change to the cycle's own inputs.
        let topology_changed = plan.edits.iter().any(|&(sheet, row, column)| {
            let original = baseline
                .formulas
                .binary_search_by_key(&(sheet, row, column), |&(key, _)| key)
                .ok()
                .map(|position| baseline.formulas[position].1);
            let current = self
                .workbook
                .worksheets
                .get(sheet as usize)
                .and_then(|worksheet| worksheet.cell(row, column))
                .and_then(|cell| FormulaIdentity::of(&cell));
            original != current
        });
        let clipped_bounds_changed =
            index
                .clipped_drivers
                .iter()
                .any(|(&sheet, &(rows, columns))| {
                    let (Some(ws), Some(&(max_row, max_column))) = (
                        self.workbook.worksheets.get(sheet as usize),
                        baseline.sheet_bounds.get(sheet as usize),
                    ) else {
                        return true;
                    };
                    let bounds = ws.dimension();
                    (rows && bounds.max_row != max_row)
                        || (columns && bounds.max_column != max_column)
                });
        (index.has_unresolved_reads || topology_changed || clipped_bounds_changed)
            .then_some(IncrementalFallback::IterationReuseUnsafe)
    }

    /// Whether a dirty cell is on a cycle of `baseline` or downstream of one.
    fn edits_reach_cycles(
        &mut self,
        index: &Arc<DependencyIndex>,
        baseline: &Arc<IterationBaseline>,
        dirty: &[Key],
    ) -> bool {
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
