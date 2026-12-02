#![deny(missing_docs)]
//! The embedding API: typed errors, and [`Model`](crate::Model) methods for
//! programs that drive the engine without a user interface.
//!
//! * References: [`Model::sheet_index_by_name`], [`Model::resolve_cell`] and
//!   [`Model::cell_address`] convert between `Sheet1!A1` text and indices.
//! * Results: [`Model::get_cell_result`] returns a typed [`CellResult`], with
//!   errors kept apart from text; [`Model::has_formula`] tells formulas from
//!   constants.
//! * Formulas: [`Model::validate_formula`] and
//!   [`Model::update_cell_with_formula_strict`] reject formulas with syntax
//!   errors, missing sheets, unknown functions or unknown names.
//! * Contents: [`Model::clear_formula_results`], [`Model::used_range`] and
//!   [`Model::content_counts`].
//! * Dependencies: [`Model::precedents`] and [`Model::function_usage`].
//!
//! Methods that can reject a request return an [`ApiError`]. Its
//! [`ApiErrorKind`] has a stable snake_case [`code`](ApiErrorKind::code) that
//! callers can match on or send over the wire; the message is meant for
//! people and may change. A rejected request leaves the model unchanged.
//!
//! [`Model::sheet_index_by_name`]: crate::Model::sheet_index_by_name
//! [`Model::resolve_cell`]: crate::Model::resolve_cell
//! [`Model::cell_address`]: crate::Model::cell_address
//! [`Model::get_cell_result`]: crate::Model::get_cell_result
//! [`Model::has_formula`]: crate::Model::has_formula
//! [`Model::validate_formula`]: crate::Model::validate_formula
//! [`Model::update_cell_with_formula_strict`]: crate::Model::update_cell_with_formula_strict
//! [`Model::clear_formula_results`]: crate::Model::clear_formula_results
//! [`Model::used_range`]: crate::Model::used_range
//! [`Model::content_counts`]: crate::Model::content_counts
//! [`Model::precedents`]: crate::Model::precedents
//! [`Model::function_usage`]: crate::Model::function_usage

use std::fmt;

use crate::expressions::parser::Node;
use crate::expressions::types::CellReferenceIndex;
use crate::expressions::utils::{is_valid_column_number, is_valid_row};
use crate::names::ParsedDefinedName;
use crate::types::Worksheet;
use crate::Model;

mod cells;
mod formulas;
mod precedents;
mod references;

pub use cells::{CellResult, ContentCounts, UsedRange, UsedRangeScope};
pub use precedents::{CellRange, Precedents};

/// What kind of request was rejected. New kinds may be added: callers must
/// include a wildcard arm when matching this enum outside the engine crate.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum ApiErrorKind {
    /// No sheet has the given name or index.
    UnknownSheet,
    /// A cell reference could not be parsed, or lies outside the sheet.
    InvalidReference,
    /// Calculation settings are out of range.
    InvalidSettings,
    /// A formula could not be parsed.
    FormulaSyntax,
    /// A formula refers to a sheet that does not exist.
    FormulaSheetReference,
    /// A formula calls a function the engine does not know.
    UnknownFunction,
    /// A formula uses a name that is not defined.
    UnknownName,
    /// The cell cannot be edited, for example because it is part of an array.
    CellNotEditable,
}

impl ApiErrorKind {
    /// A stable snake_case identifier, suitable for logs and wire formats.
    /// Codes never change meaning; new kinds get new codes.
    pub fn code(&self) -> &'static str {
        match self {
            ApiErrorKind::UnknownSheet => "unknown_sheet",
            ApiErrorKind::InvalidReference => "invalid_reference",
            ApiErrorKind::InvalidSettings => "invalid_settings",
            ApiErrorKind::FormulaSyntax => "formula_syntax",
            ApiErrorKind::FormulaSheetReference => "formula_sheet_reference",
            ApiErrorKind::UnknownFunction => "unknown_function",
            ApiErrorKind::UnknownName => "unknown_name",
            ApiErrorKind::CellNotEditable => "cell_not_editable",
        }
    }
}

impl fmt::Display for ApiErrorKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.code())
    }
}

/// A rejected embedding request. A rejected request leaves the model
/// unchanged.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ApiError {
    kind: ApiErrorKind,
    message: String,
    position: Option<usize>,
}

impl ApiError {
    pub(crate) fn new(
        kind: ApiErrorKind,
        message: impl Into<String>,
        position: Option<usize>,
    ) -> Self {
        ApiError {
            kind,
            message: message.into(),
            position,
        }
    }

    /// What kind of request was rejected.
    pub fn kind(&self) -> ApiErrorKind {
        self.kind
    }

    /// A human-readable explanation. Not a stable identifier: match on
    /// [`ApiError::kind`] instead.
    pub fn message(&self) -> &str {
        &self.message
    }

    /// Where in the input the problem was found, in characters, when the
    /// kind of error has a position (formula syntax errors).
    pub fn position(&self) -> Option<usize> {
        self.position
    }
}

impl fmt::Display for ApiError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for ApiError {}

/// For callers whose errors are strings, like the older `Model` methods.
impl From<ApiError> for String {
    fn from(error: ApiError) -> String {
        error.message
    }
}

impl Model<'_> {
    /// The worksheet `sheet`, if (`row`, `column`) is on its grid.
    pub(crate) fn inspect_cell_sheet(
        &self,
        sheet: u32,
        row: i32,
        column: i32,
    ) -> Result<&Worksheet, ApiError> {
        let worksheet = self.inspect_sheet(sheet)?;
        if !is_valid_row(row) || !is_valid_column_number(column) {
            return Err(ApiError::new(
                ApiErrorKind::InvalidReference,
                format!("row {row}, column {column} is outside the sheet"),
                None,
            ));
        }
        Ok(worksheet)
    }

    /// The worksheet `sheet`.
    pub(crate) fn inspect_sheet(&self, sheet: u32) -> Result<&Worksheet, ApiError> {
        self.workbook.worksheets.get(sheet as usize).ok_or_else(|| {
            ApiError::new(
                ApiErrorKind::UnknownSheet,
                format!("there is no sheet with index {sheet}"),
                None,
            )
        })
    }
}

/// Whether `cell` lies on the grid of an existing sheet.
pub(crate) fn on_grid(model: &Model<'_>, cell: CellReferenceIndex) -> bool {
    (cell.sheet as usize) < model.workbook.worksheets.len()
        && is_valid_row(cell.row)
        && is_valid_column_number(cell.column)
}

/// Calls `visit` on each node directly inside `node`, in order.
pub(crate) fn for_each_child<'n>(node: &'n Node, visit: &mut dyn FnMut(&'n Node)) {
    match node {
        Node::OpRangeKind { left, right }
        | Node::OpConcatenateKind { left, right }
        | Node::OpSumKind { left, right, .. }
        | Node::OpProductKind { left, right, .. }
        | Node::OpPowerKind { left, right }
        | Node::CompareKind { left, right, .. } => {
            visit(left);
            visit(right);
        }
        Node::FunctionKind { args, .. } | Node::NamedFunctionKind { args, .. } => {
            args.iter().for_each(&mut *visit)
        }
        Node::LambdaDefKind { body, .. } => visit(body),
        Node::LambdaCallKind { lambda, args } => {
            visit(lambda);
            args.iter().for_each(&mut *visit);
        }
        Node::ImplicitIntersection { child, .. }
        | Node::SpillRangeOperator { child }
        | Node::UnaryKind { right: child, .. } => visit(child),
        Node::BooleanKind(_)
        | Node::NumberKind(_)
        | Node::StringKind(_)
        | Node::ReferenceKind { .. }
        | Node::RangeKind { .. }
        | Node::WrongReferenceKind { .. }
        | Node::WrongRangeKind { .. }
        | Node::ArrayKind(_)
        | Node::DefinedNameKind { .. }
        | Node::TableNameKind(_)
        | Node::NamedVariableKind { .. }
        | Node::ErrorKind(_)
        | Node::ParseErrorKind { .. }
        | Node::EmptyArgKind => {}
    }
}

impl Model<'_> {
    /// The parsed defined name `name` with exactly the scope `scope`, as the
    /// evaluation finds it (names compared uppercased).
    pub(crate) fn find_parsed_defined_name(
        &self,
        name: &str,
        scope: Option<u32>,
    ) -> Option<&ParsedDefinedName> {
        let name_upper = name.to_uppercase();
        self.parsed_defined_names
            .iter()
            .find(|((key_scope, key_name), _)| {
                *key_scope == scope && key_name.to_uppercase() == name_upper
            })
            .map(|(_, parsed)| parsed)
    }
}
