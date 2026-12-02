//! Converting between `Sheet1!A1` text and cell indices.

use crate::expressions::types::CellReferenceIndex;
use crate::expressions::utils::{number_to_column, parse_reference_a1};
use crate::Model;

use super::{ApiError, ApiErrorKind};

fn invalid_reference(message: String) -> ApiError {
    ApiError::new(ApiErrorKind::InvalidReference, message, None)
}

/// The sheet name in the sheet part of a reference: `'Bob''s'` is `Bob's`,
/// anything not starting with a quote is the name as written.
fn unquote_sheet_name(text: &str, reference: &str) -> Result<String, ApiError> {
    let Some(quoted) = text.strip_prefix('\'') else {
        return Ok(text.to_string());
    };
    let unbalanced = || invalid_reference(format!("unbalanced quotes in sheet name: {reference}"));
    let inner = quoted.strip_suffix('\'').ok_or_else(unbalanced)?;
    let mut name = String::with_capacity(inner.len());
    let mut chars = inner.chars();
    while let Some(c) = chars.next() {
        if c == '\'' && chars.next() != Some('\'') {
            return Err(unbalanced());
        }
        name.push(c);
    }
    Ok(name)
}

/// Whether `address` is `A1` with optional `$` signs: letters, then digits.
fn is_cell_address(address: &str) -> bool {
    let rest = address.strip_prefix('$').unwrap_or(address);
    let letters = rest.len()
        - rest
            .trim_start_matches(|c: char| c.is_ascii_alphabetic())
            .len();
    let rest = &rest[letters..];
    let rest = rest.strip_prefix('$').unwrap_or(rest);
    letters > 0 && !rest.is_empty() && rest.bytes().all(|b| b.is_ascii_digit())
}

impl Model<'_> {
    /// The index of the sheet called `name`. An exact match wins; otherwise
    /// the name is compared ignoring case (Unicode case folding by
    /// uppercasing, as when sheet names are checked for uniqueness).
    ///
    /// The formula parser still matches sheet names case-sensitively:
    /// `=sheet1!A1` does not refer to `Sheet1`.
    pub fn sheet_index_by_name(&self, name: &str) -> Option<u32> {
        let worksheets = &self.workbook.worksheets;
        if let Some(index) = worksheets.iter().position(|ws| ws.name == name) {
            return Some(index as u32);
        }
        let upper = name.to_uppercase();
        worksheets
            .iter()
            .position(|ws| ws.name.to_uppercase() == upper)
            .map(|index| index as u32)
    }

    /// Resolves a single-cell reference like `Sheet1!A1`, `'My Sheet'!$B$2` or
    /// `Input - Assumptions!d3` to its cell.
    ///
    /// * The text is split at its last `!`; the sheet is required.
    /// * A sheet name in single quotes is unquoted, `''` standing for `'`.
    ///   Any other sheet name is taken as written, spaces included.
    /// * The sheet is found with [`Model::sheet_index_by_name`]: exactly, or
    ///   else ignoring case. The formula parser, by contrast, matches sheet
    ///   names case-sensitively.
    /// * The address is a column and a row, each optionally preceded by `$`.
    ///   Column letters may be lowercase. Ranges, other text and cells
    ///   outside the grid (`XFE1`, `A0`) are rejected.
    ///
    /// Errors are [`ApiErrorKind::InvalidReference`] for malformed text and
    /// [`ApiErrorKind::UnknownSheet`] for a well-formed reference to a sheet
    /// that does not exist.
    ///
    /// # Examples
    ///
    /// ```
    /// # use ironcalc_base::Model;
    /// # use ironcalc_base::expressions::types::CellReferenceIndex;
    /// # use ironcalc_base::inspect::ApiErrorKind;
    /// # fn main() -> Result<(), Box<dyn std::error::Error>> {
    /// let mut model = Model::new_empty("model", "en", "UTC", "en")?;
    /// model.add_sheet("Bob's Data")?;
    /// let cell = model.resolve_cell("'Bob''s Data'!$C$7")?;
    /// assert_eq!(cell, CellReferenceIndex { sheet: 1, row: 7, column: 3 });
    /// assert_eq!(model.resolve_cell("sheet1!b2")?.column, 2);
    /// assert_eq!(model.cell_address(1, 7, 3)?, "'Bob''s Data'!C7");
    ///
    /// let error = model.resolve_cell("Sheet1!A1:B2").unwrap_err();
    /// assert_eq!(error.kind(), ApiErrorKind::InvalidReference);
    /// let error = model.resolve_cell("Missing!A1").unwrap_err();
    /// assert_eq!(error.kind(), ApiErrorKind::UnknownSheet);
    /// # Ok(())
    /// # }
    /// ```
    pub fn resolve_cell(&self, reference: &str) -> Result<CellReferenceIndex, ApiError> {
        let (sheet_text, address) = reference.rsplit_once('!').ok_or_else(|| {
            invalid_reference(format!(
                "a cell reference needs a sheet, like Sheet1!A1: {reference}"
            ))
        })?;
        let sheet_name = unquote_sheet_name(sheet_text, reference)?;
        if sheet_name.is_empty() {
            return Err(invalid_reference(format!(
                "the sheet name is empty: {reference}"
            )));
        }
        if address.contains(':') {
            return Err(invalid_reference(format!(
                "a range is not a single cell: {reference}"
            )));
        }
        let parsed = if is_cell_address(address) {
            parse_reference_a1(&address.to_ascii_uppercase())
        } else {
            None
        };
        let parsed = parsed.ok_or_else(|| {
            invalid_reference(format!("not a cell on the sheet grid: {reference}"))
        })?;
        let sheet = self.sheet_index_by_name(&sheet_name).ok_or_else(|| {
            ApiError::new(
                ApiErrorKind::UnknownSheet,
                format!("there is no sheet called {sheet_name}"),
                None,
            )
        })?;
        Ok(CellReferenceIndex {
            sheet,
            row: parsed.row,
            column: parsed.column,
        })
    }

    /// The reference to a cell, always written `'Sheet name'!A1`: the sheet
    /// name in quotes, with any `'` doubled, and a relative address.
    /// [`Model::resolve_cell`] reads it back.
    pub fn cell_address(&self, sheet: u32, row: i32, column: i32) -> Result<String, ApiError> {
        let worksheet = self.inspect_cell_sheet(sheet, row, column)?;
        let column_name = number_to_column(column)
            .ok_or_else(|| invalid_reference(format!("column {column} is outside the sheet")))?;
        Ok(format!(
            "'{}'!{column_name}{row}",
            worksheet.name.replace('\'', "''")
        ))
    }
}
