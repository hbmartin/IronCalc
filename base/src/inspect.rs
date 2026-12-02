#![deny(missing_docs)]
//! Typed errors for embedding the engine.
//!
//! The embedding methods of [`Model`](crate::Model) reject a request with an
//! [`ApiError`]. Its [`ApiErrorKind`] has a stable snake_case
//! [`code`](ApiErrorKind::code) that callers can match on or send over the
//! wire; the message is meant for people and may change.

use std::fmt;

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
