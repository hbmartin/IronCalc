//! Typed cell results, used ranges and content counts.

use crate::expressions::token::Error;
use crate::types::{Cell, FormulaValue, SpillValue};
use crate::Model;

use super::ApiError;

/// What a cell holds after calculation, with errors kept apart from text:
/// `"#N/A"` typed as text is [`CellResult::Text`], the error is
/// [`CellResult::Error`]. New variants may be added.
#[non_exhaustive]
#[derive(Clone, Debug, PartialEq)]
pub enum CellResult {
    /// No value: an empty cell, or one with only a style.
    Empty,
    /// A number. Dates and times are numbers too.
    Number(f64),
    /// Text.
    Text(String),
    /// A boolean.
    Boolean(bool),
    /// An error value.
    Error {
        /// The error.
        error: Error,
        /// Why the formula failed, when the engine recorded a reason.
        message: Option<String>,
        /// The cell the error comes from, like `Sheet1!C4`, when recorded.
        origin: Option<String>,
    },
    /// A formula without a result: never calculated, or its results were
    /// cleared (see [`Model::clear_formula_results`]).
    NotCalculated,
}

/// The rectangle of cells a sheet uses. Rows and columns are 1-based.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct UsedRange {
    /// The first row with a counted cell.
    pub first_row: i32,
    /// The first column with a counted cell.
    pub first_column: i32,
    /// The last row with a counted cell.
    pub last_row: i32,
    /// The last column with a counted cell.
    pub last_column: i32,
}

/// Which cells [`Model::used_range`] counts. New scopes may be added.
#[non_exhaustive]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum UsedRangeScope {
    /// Cells with a value or a formula: not empty cells with only a style,
    /// nor empty text. Spilled values count.
    Content,
    /// Every stored cell, style-only cells included.
    AnyCell,
}

/// How many cells of each kind a workbook holds. See
/// [`Model::content_counts`].
#[non_exhaustive]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ContentCounts {
    /// Cells with a formula, array formula anchors included.
    pub formulas: usize,
    /// Cells with a constant value: not formulas, spilled values, empty
    /// cells, nor empty text.
    pub constants: usize,
    /// Cells holding a value spilled by an array formula, anchors excluded.
    pub spill_cells: usize,
}

fn error_result(error: &Error) -> CellResult {
    CellResult::Error {
        error: error.clone(),
        message: None,
        origin: None,
    }
}

fn non_empty(text: &str) -> Option<String> {
    (!text.is_empty()).then(|| text.to_string())
}

impl Model<'_> {
    /// The result held by the cell (`sheet`, `row`, `column`), typed.
    ///
    /// Unlike [`Model::get_cell_value_by_index`], errors are not returned as
    /// text, and a formula without a result is
    /// [`CellResult::NotCalculated`] rather than empty. Formula errors carry
    /// the message and origin the evaluation recorded, if any.
    pub fn get_cell_result(
        &self,
        sheet: u32,
        row: i32,
        column: i32,
    ) -> Result<CellResult, ApiError> {
        let worksheet = self.inspect_cell_sheet(sheet, row, column)?;
        let Some(cell) = worksheet.cell(row, column) else {
            return Ok(CellResult::Empty);
        };
        Ok(match &*cell {
            Cell::EmptyCell { .. } => CellResult::Empty,
            Cell::BooleanCell { v, .. } => CellResult::Boolean(*v),
            Cell::NumberCell { v, .. } => CellResult::Number(*v),
            Cell::ErrorCell { ei, .. } => error_result(ei),
            Cell::SharedString { si, .. } => CellResult::Text(
                self.workbook
                    .shared_strings
                    .get(*si as usize)
                    .cloned()
                    .unwrap_or_default(),
            ),
            Cell::CellFormula { v, .. } | Cell::ArrayFormula { v, .. } => match v {
                FormulaValue::Unevaluated => CellResult::NotCalculated,
                FormulaValue::Boolean(b) => CellResult::Boolean(*b),
                FormulaValue::Number(n) => CellResult::Number(*n),
                FormulaValue::Text(t) => CellResult::Text(t.clone()),
                FormulaValue::Error { ei, d } => CellResult::Error {
                    error: ei.clone(),
                    message: non_empty(&d.m),
                    origin: non_empty(&d.o),
                },
            },
            Cell::SpillCell { v, .. } => match v {
                SpillValue::Boolean(b) => CellResult::Boolean(*b),
                SpillValue::Number(n) => CellResult::Number(*n),
                SpillValue::Text(t) => CellResult::Text(t.clone()),
                SpillValue::Error(e) => error_result(e),
            },
        })
    }

    /// Whether the cell (`sheet`, `row`, `column`) holds a formula, the
    /// anchor of an array formula included. A cell a formula spills into has
    /// none. Cheaper than [`Model::get_cell_formula`]: the formula is not
    /// written out.
    pub fn has_formula(&self, sheet: u32, row: i32, column: i32) -> Result<bool, ApiError> {
        let worksheet = self.inspect_cell_sheet(sheet, row, column)?;
        Ok(worksheet
            .cell(row, column)
            .is_some_and(|cell| cell.get_formula().is_some()))
    }

    /// Forgets every formula result, so that no result of an earlier
    /// calculation can be read: formula cells hold
    /// [`CellResult::NotCalculated`] until the next calculation. The
    /// calculation is invalidated, so the next one is full, incremental
    /// calls included. Cells a formula spills into keep their values until
    /// the next calculation rewrites them.
    pub fn clear_formula_results(&mut self) {
        self.forget_formula_values();
        self.invalidate_calculation();
    }

    /// The smallest rectangle containing the cells of `sheet` that `scope`
    /// counts, or `None` if there are none.
    pub fn used_range(
        &self,
        sheet: u32,
        scope: UsedRangeScope,
    ) -> Result<Option<UsedRange>, ApiError> {
        let worksheet = self.inspect_sheet(sheet)?;
        let mut range: Option<UsedRange> = None;
        for (row, column, cell) in worksheet.sheet_data.cells() {
            let counted = match scope {
                UsedRangeScope::AnyCell => true,
                UsedRangeScope::Content => {
                    !matches!(&*cell, Cell::EmptyCell { .. }) && !self.is_empty_text(&cell)
                }
            };
            if !counted {
                continue;
            }
            range = Some(match range {
                None => UsedRange {
                    first_row: row,
                    first_column: column,
                    last_row: row,
                    last_column: column,
                },
                Some(r) => UsedRange {
                    first_row: r.first_row.min(row),
                    first_column: r.first_column.min(column),
                    last_row: r.last_row.max(row),
                    last_column: r.last_column.max(column),
                },
            });
        }
        Ok(range)
    }

    /// Counts the formulas, constants and spilled values of every sheet.
    pub fn content_counts(&self) -> ContentCounts {
        let mut counts = ContentCounts::default();
        for worksheet in &self.workbook.worksheets {
            for (_, _, cell) in worksheet.sheet_data.cells() {
                if cell.get_formula().is_some() {
                    counts.formulas += 1;
                } else if matches!(&*cell, Cell::SpillCell { .. }) {
                    counts.spill_cells += 1;
                } else if !matches!(&*cell, Cell::EmptyCell { .. }) && !self.is_empty_text(&cell) {
                    counts.constants += 1;
                }
            }
        }
        counts
    }

    /// Whether the cell is a shared string that is empty.
    fn is_empty_text(&self, cell: &Cell) -> bool {
        match cell {
            Cell::SharedString { si, .. } => self
                .workbook
                .shared_strings
                .get(*si as usize)
                .is_some_and(|text| text.is_empty()),
            _ => false,
        }
    }
}
