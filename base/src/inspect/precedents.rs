//! Direct precedents of a cell and the functions a workbook uses.

use std::collections::{BTreeMap, HashMap, HashSet};

use crate::expressions::parser::Node;
use crate::expressions::types::CellReferenceIndex;
use crate::functions::Function;
use crate::incremental::{criteria_reads, is_volatile};
use crate::language::get_default_language;
use crate::names::ParsedDefinedName;
use crate::types::Cell;
use crate::Model;

use super::{for_each_child, on_grid, ApiError};

/// How many defined names deep [`Model::precedents`] follows a name that
/// uses another name.
const MAX_NAME_DEPTH: usize = 64;

/// A rectangle of cells on one sheet, corners included. Rows and columns are
/// 1-based, and `first_row <= last_row`, `first_column <= last_column`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct CellRange {
    /// The sheet index.
    pub sheet: u32,
    /// The top row.
    pub first_row: i32,
    /// The left column.
    pub first_column: i32,
    /// The bottom row.
    pub last_row: i32,
    /// The right column.
    pub last_column: i32,
}

impl CellRange {
    /// Whether the range is a single cell.
    pub fn is_cell(&self) -> bool {
        self.first_row == self.last_row && self.first_column == self.last_column
    }

    /// Whether `cell` is in the range.
    pub fn contains(&self, cell: CellReferenceIndex) -> bool {
        cell.sheet == self.sheet
            && (self.first_row..=self.last_row).contains(&cell.row)
            && (self.first_column..=self.last_column).contains(&cell.column)
    }
}

/// What a cell reads directly, as [`Model::precedents`] finds it.
#[non_exhaustive]
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Precedents {
    /// The cells and ranges read, sorted and without repeats. A range is not
    /// merged with the ranges it overlaps.
    pub ranges: Vec<CellRange>,
    /// Whether `ranges` holds everything the cell can read. When `false`,
    /// some reads are only known by evaluating; treat any cell as a
    /// possible precedent.
    pub complete: bool,
    /// Whether the formula or a named function it calls uses NOW, TODAY, RAND,
    /// RANDBETWEEN, RANDARRAY, CELL or INFO.
    pub volatile: bool,
}

/// Walks a formula, collecting what it reads.
struct Walk<'m, 'a> {
    model: &'m Model<'a>,
    /// The cell whose formula is walked. Relative references, also those in
    /// the defined names it uses, count from it.
    cell: CellReferenceIndex,
    ranges: Vec<CellRange>,
    complete: bool,
    volatile: bool,
    /// The defined names being followed, as (scope, uppercase name),
    /// innermost last
    names: Vec<(Option<u32>, String)>,
    pending_functions: Vec<(Option<u32>, String)>,
    scanning_function_body: bool,
}

impl<'m, 'a> Walk<'m, 'a> {
    fn new(model: &'m Model<'a>, cell: CellReferenceIndex) -> Self {
        Walk {
            model,
            cell,
            ranges: Vec::new(),
            complete: true,
            volatile: false,
            names: Vec::new(),
            pending_functions: Vec::new(),
            scanning_function_body: false,
        }
    }

    /// Adds a rectangle, unless it is off the grid: such a reference is an
    /// error, not a read.
    fn push(&mut self, sheet: u32, row1: i32, column1: i32, row2: i32, column2: i32) {
        if self.scanning_function_body {
            return;
        }
        let first = CellReferenceIndex {
            sheet,
            row: row1.min(row2),
            column: column1.min(column2),
        };
        let last = CellReferenceIndex {
            sheet,
            row: row1.max(row2),
            column: column1.max(column2),
        };
        if on_grid(self.model, first) && on_grid(self.model, last) {
            self.ranges.push(CellRange {
                sheet,
                first_row: first.row,
                first_column: first.column,
                last_row: last.row,
                last_column: last.column,
            });
        }
    }

    /// Walks `node`. `bound` holds the names bound by the enclosing LETs and
    /// LAMBDAs, with the scoping rules of `visit_free_names`. The coordinate
    /// arithmetic is that of `incremental::collect`.
    fn node(&mut self, node: &Node, bound: &mut Vec<String>) {
        let (row0, column0) = (self.cell.row, self.cell.column);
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
                self.push(*sheet_index, r, c, r, c);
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
                self.push(*sheet_index, r1, c1, r2, c2);
            }
            // A1:INDEX(...) is only known when evaluated
            Node::OpRangeKind { left, right } => {
                self.complete = false;
                self.node(left, bound);
                self.node(right, bound);
            }
            // The size of a spill is only known when evaluated
            Node::SpillRangeOperator { child } => {
                self.complete = false;
                self.node(child, bound);
            }
            // LET(name1, value1, ..., body): each name is bound from its
            // value on
            Node::FunctionKind {
                kind: Function::Let,
                args,
            } if args.len() >= 3 && args.len() % 2 == 1 => {
                let depth = bound.len();
                let pairs = (args.len() - 1) / 2;
                for i in 0..pairs {
                    match &args[2 * i] {
                        Node::NamedVariableKind { name, .. } => bound.push(name.clone()),
                        other => self.node(other, bound),
                    }
                    self.node(&args[2 * i + 1], bound);
                }
                self.node(&args[2 * pairs], bound);
                bound.truncate(depth);
            }
            Node::FunctionKind { kind, args } => {
                for arg in args {
                    self.node(arg, bound);
                }
                let reads = criteria_reads(
                    self.model,
                    kind,
                    args,
                    (self.cell.sheet, row0, column0),
                    |reference| {
                        let (sheet, row1, column1, row2, column2) = reference.bounds();
                        self.push(sheet, row1, column1, row2, column2);
                    },
                );
                self.complete &= !(reads.unresolved || reads.cross_sheet_clipping);
                if is_volatile(kind) {
                    if matches!(kind, Function::Indirect | Function::Offset) {
                        self.complete = false;
                    } else {
                        self.volatile = true;
                    }
                }
            }
            Node::LambdaDefKind { parameters, body } => {
                let depth = bound.len();
                bound.extend(parameters.iter().map(|p| p.name.clone()));
                self.node(body, bound);
                bound.truncate(depth);
            }
            Node::NamedFunctionKind { name, args, id } => {
                self.complete = false;
                for arg in args {
                    self.node(arg, bound);
                }
                if id.is_none() && !bound.contains(name) {
                    self.pending_functions
                        .push((Some(self.cell.sheet), name.to_lowercase()));
                }
            }
            Node::DefinedNameKind { name, scope, .. } => self.defined_name(name, *scope),
            Node::TableNameKind(_) => self.complete = false,
            // A free name is a named function used as a value, or #NAME?
            Node::NamedVariableKind { name, id: None } if !bound.contains(name) => {
                let scope = Some(self.cell.sheet);
                if self.model.get_parsed_named_function(name, scope).is_some() {
                    self.complete = false;
                    self.pending_functions.push((scope, name.to_lowercase()));
                }
            }
            _ => for_each_child(node, &mut |child| self.node(child, bound)),
        }
    }

    /// Follows a defined name the way the evaluation resolves it.
    fn defined_name(&mut self, name: &str, scope: Option<u32>) {
        let model = self.model;
        match model.get_parsed_defined_name(name, scope) {
            Some(ParsedDefinedName::CellReference(cell)) => {
                self.push(cell.sheet, cell.row, cell.column, cell.row, cell.column)
            }
            Some(ParsedDefinedName::RangeReference(range)) => self.push(
                range.left.sheet,
                range.left.row,
                range.left.column,
                range.right.row,
                range.right.column,
            ),
            // Evaluated in the context of the cell using the name
            Some(ParsedDefinedName::Formula(formula)) => {
                let key = (scope, name.to_uppercase());
                if self.names.contains(&key) || self.names.len() >= MAX_NAME_DEPTH {
                    self.complete = false;
                    return;
                }
                if matches!(formula, Node::LambdaDefKind { .. }) {
                    self.complete = false;
                }
                self.names.push(key);
                self.node(formula, &mut Vec::new());
                self.names.pop();
            }
            // #NAME?
            Some(ParsedDefinedName::InvalidDefinedNameFormula) => {}
            // A qualified named function used as a call or a value, or #NAME?
            None => {
                if model.get_parsed_named_function(name, scope).is_some() {
                    self.complete = false;
                    self.pending_functions.push((scope, name.to_lowercase()));
                }
            }
        }
    }

    fn finish(mut self) -> Precedents {
        // Check named function bodies for volatility only. A body is scanned
        // once per lookup scope so recursive calls cannot repeat the walk.
        self.scanning_function_body = true;
        let mut scanned = HashSet::new();
        while !self.volatile {
            let Some((scope, name)) = self.pending_functions.pop() else {
                break;
            };
            let Some((parameters, body)) = self.model.get_parsed_named_function(&name, scope)
            else {
                continue;
            };
            if scanned.insert((scope, name)) {
                let mut bound = parameters.iter().map(|p| p.name.clone()).collect();
                self.node(body, &mut bound);
            }
        }
        self.ranges.sort_unstable();
        self.ranges.dedup();
        Precedents {
            ranges: self.ranges,
            complete: self.complete,
            volatile: self.volatile,
        }
    }
}

/// Calls `found` with the English name of each built-in function call in
/// `node`, once per call. LAMBDA, LET-bound and named function calls are not
/// built-in calls.
fn function_calls(node: &Node, found: &mut dyn FnMut(&Function)) {
    if let Node::FunctionKind { kind, .. } = node {
        found(kind);
    }
    for_each_child(node, &mut |child| function_calls(child, found));
}

impl Model<'_> {
    /// The cells and ranges the cell (`sheet`, `row`, `column`) reads
    /// directly, without evaluating anything.
    ///
    /// References are resolved from the cell, relative ones included.
    /// Defined names are followed: a name for a cell or a range is that cell
    /// or range, and a name for a formula adds what the formula reads, as if
    /// it were written in the cell (names using names are followed up to 64
    /// deep). References off the grid are errors, not reads, and are left
    /// out. A constant or empty cell has no precedents; a cell a formula
    /// spills into has the formula's anchor.
    ///
    /// [`Precedents::complete`] is `false` when some reads are only known by
    /// evaluating: INDIRECT, OFFSET, a range built with `:` from an
    /// expression (`A1:INDEX(...)`), a spill reference (`A1#`), criteria
    /// ranges whose bounds cannot be resolved, a call to a named function
    /// or a LET-bound LAMBDA, a table, a name that is a LAMBDA or a named
    /// function, and names that use themselves.
    /// [`Precedents::volatile`] is set by NOW, TODAY, RAND, RANDBETWEEN,
    /// RANDARRAY, CELL and INFO, including calls in a known named function's
    /// body.
    ///
    /// # Examples
    ///
    /// ```
    /// # use ironcalc_base::Model;
    /// # use ironcalc_base::inspect::CellRange;
    /// # fn main() -> Result<(), Box<dyn std::error::Error>> {
    /// let mut model = Model::new_empty("model", "en", "UTC", "en")?;
    /// model.add_sheet("Rates")?;
    /// model.set_user_input(0, 3, 3, "=SUM(A1:B2)*Rates!$A$1+C2".to_string())?;
    /// let precedents = model.precedents(0, 3, 3)?;
    /// assert!(precedents.complete);
    /// assert!(!precedents.volatile);
    /// let cell = |sheet, row, column| CellRange {
    ///     sheet,
    ///     first_row: row,
    ///     first_column: column,
    ///     last_row: row,
    ///     last_column: column,
    /// };
    /// let a1_b2 = CellRange { sheet: 0, first_row: 1, first_column: 1, last_row: 2, last_column: 2 };
    /// assert_eq!(precedents.ranges, vec![a1_b2, cell(0, 2, 3), cell(1, 1, 1)]);
    ///
    /// model.set_user_input(0, 4, 3, "=INDIRECT(\"A1\")".to_string())?;
    /// assert!(!model.precedents(0, 4, 3)?.complete);
    /// # Ok(())
    /// # }
    /// ```
    pub fn precedents(&self, sheet: u32, row: i32, column: i32) -> Result<Precedents, ApiError> {
        let worksheet = self.inspect_cell_sheet(sheet, row, column)?;
        let mut walk = Walk::new(self, CellReferenceIndex { sheet, row, column });
        let cell = worksheet.cell(row, column);
        match cell.as_deref() {
            Some(Cell::SpillCell {
                a: (anchor_row, anchor_column),
                ..
            }) => walk.push(
                sheet,
                *anchor_row,
                *anchor_column,
                *anchor_row,
                *anchor_column,
            ),
            Some(cell) => {
                if let Some(formula) = cell.get_formula() {
                    match self
                        .parsed_formulas
                        .get(sheet as usize)
                        .and_then(|formulas| formulas.get(formula as usize))
                    {
                        Some((node, _)) => walk.node(node, &mut Vec::new()),
                        None => walk.complete = false,
                    }
                }
            }
            None => {}
        }
        Ok(walk.finish())
    }

    /// How many times each built-in function is called, by its English name
    /// (`SUM`), whatever the model's language. Every formula cell counts,
    /// also cells sharing a formula, and a function called twice in a
    /// formula counts twice. LAMBDA and calls to named functions are not
    /// counted.
    pub fn function_usage(&self) -> BTreeMap<String, usize> {
        let language = get_default_language();
        let mut usage = BTreeMap::new();
        for (sheet, worksheet) in self.workbook.worksheets.iter().enumerate() {
            let Some(formulas) = self.parsed_formulas.get(sheet) else {
                continue;
            };
            // Cells sharing a formula are walked once
            let mut cells_per_formula: HashMap<i32, usize> = HashMap::new();
            for (_, _, cell) in worksheet.sheet_data.cells() {
                if let Some(formula) = cell.get_formula() {
                    *cells_per_formula.entry(formula).or_default() += 1;
                }
            }
            for (formula, cells) in cells_per_formula {
                if let Some((node, _)) = formulas.get(formula as usize) {
                    function_calls(node, &mut |kind| {
                        *usage.entry(kind.to_localized_name(language)).or_default() += cells;
                    });
                }
            }
        }
        usage
    }
}
