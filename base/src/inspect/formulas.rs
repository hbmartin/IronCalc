//! Strict formula validation.

use crate::expressions::parser::stringify::{visit_free_names, NameUse};
use crate::expressions::parser::Node;
use crate::model::CellStructure;
use crate::Model;

use super::{for_each_child, ApiError, ApiErrorKind};

/// The message the parser gives a name qualified with a sheet that does not
/// exist (`Missing!Name`). The formula does not parse, but the problem is the
/// sheet. Pinned by `test_inspect_formulas`.
const SHEET_NOT_FOUND: &str = "sheet not found: ";

/// How serious a problem is: the most serious one found is reported.
fn severity(kind: ApiErrorKind) -> u8 {
    match kind {
        ApiErrorKind::FormulaSyntax => 0,
        ApiErrorKind::FormulaSheetReference => 1,
        ApiErrorKind::UnknownFunction => 2,
        _ => 3,
    }
}

/// The problems found in a formula, keeping the first of the most serious
/// kind.
#[derive(Default)]
struct Problems {
    worst: Option<ApiError>,
}

impl Problems {
    fn report(&mut self, kind: ApiErrorKind, message: String, position: Option<usize>) {
        let worse = match &self.worst {
            None => true,
            Some(worst) => severity(kind) < severity(worst.kind()),
        };
        if worse {
            self.worst = Some(ApiError::new(kind, message, position));
        }
    }
}

impl Model<'_> {
    /// Checks `formula` as [`Model::update_cell_with_formula`] would write it
    /// in the cell (`sheet`, `row`, `column`), without writing it. The model
    /// is unchanged either way.
    ///
    /// The text must be a formula as the setter takes it (`=1+1`, or
    /// `+A1`/`-A1`), in the model's language and locale, and is parsed like
    /// the setter parses it: a formula missing only its closing parenthesis
    /// is accepted. The setter accepts any formula; this rejects, from most
    /// to least serious (the most serious problem is reported):
    ///
    /// * [`ApiErrorKind::FormulaSyntax`]: the formula does not parse. The
    ///   [position](ApiError::position) is a character offset into `formula`.
    /// * [`ApiErrorKind::FormulaSheetReference`]: a reference, at any depth,
    ///   to a sheet that does not exist. Sheet names in formulas are matched
    ///   case-sensitively.
    /// * [`ApiErrorKind::UnknownFunction`]: a call to a function that is
    ///   neither built in nor a named function of the workbook or the sheet.
    /// * [`ApiErrorKind::UnknownName`]: a name that is not a defined name, a
    ///   named function, a table, nor a LET or LAMBDA variable in scope.
    ///
    /// An unknown sheet index is [`ApiErrorKind::UnknownSheet`], a cell
    /// outside the grid [`ApiErrorKind::InvalidReference`].
    pub fn validate_formula(
        &mut self,
        sheet: u32,
        row: i32,
        column: i32,
        formula: &str,
    ) -> Result<(), ApiError> {
        self.inspect_cell_sheet(sheet, row, column)?;
        let Some(body) = self.formula_without_prefix(formula) else {
            let position = usize::from(formula.starts_with('='));
            return Err(ApiError::new(
                ApiErrorKind::FormulaSyntax,
                format!("not a formula: {formula}"),
                Some(position),
            ));
        };
        // The setter drops a leading `=`; positions are in the caller's text.
        let offset = formula.chars().count() - body.chars().count();
        let mut node = self
            .parse_cell_formula(sheet, row, column, body)
            .map_err(|message| ApiError::new(ApiErrorKind::UnknownSheet, message, None))?;
        let mut problems = Problems::default();
        self.find_formula_problems(&node, false, offset, &mut problems);
        if problems
            .worst
            .as_ref()
            .is_none_or(|error| severity(error.kind()) > severity(ApiErrorKind::UnknownFunction))
        {
            // Names a LET or a LAMBDA binds are fine. Other names must be
            // named functions: the parser has already taken defined names and
            // tables, and built-in functions.
            visit_free_names(&mut node, &mut Vec::new(), &mut |name, name_use| {
                let kind = match name_use {
                    NameUse::Variable => ApiErrorKind::UnknownName,
                    NameUse::Call => ApiErrorKind::UnknownFunction,
                    // See `find_formula_problems`
                    NameUse::Qualified(_) => return,
                };
                if self.get_parsed_named_function(name, Some(sheet)).is_none() {
                    let what = match kind {
                        ApiErrorKind::UnknownFunction => "unknown function",
                        _ => "unknown name",
                    };
                    problems.report(kind, format!("{what}: {name}"), None);
                }
            });
        }
        match problems.worst {
            Some(error) => Err(error),
            None => Ok(()),
        }
    }

    /// Writes `formula` in the cell (`sheet`, `row`, `column`) like
    /// [`Model::update_cell_with_formula`], once [`Model::validate_formula`]
    /// accepts it. A cell covered by a merged cell or inside an array formula
    /// is [`ApiErrorKind::CellNotEditable`]. Like
    /// [`Model::set_user_input`], writing over a dynamic array formula, or
    /// into its spill, removes the spill first. On error the model is
    /// unchanged.
    pub fn update_cell_with_formula_strict(
        &mut self,
        sheet: u32,
        row: i32,
        column: i32,
        formula: &str,
    ) -> Result<(), ApiError> {
        self.validate_formula(sheet, row, column, formula)?;
        let not_editable =
            |message: String| ApiError::new(ApiErrorKind::CellNotEditable, message, None);
        let worksheet = self.inspect_cell_sheet(sheet, row, column)?;
        if worksheet.is_covered_cell(row, column) {
            return Err(not_editable(
                "the cell is covered by a merged cell".to_string(),
            ));
        }
        match self
            .get_cell_structure(sheet, row, column)
            .map_err(not_editable)?
        {
            CellStructure::ArrayFormula { range: (1, 1) } => {}
            CellStructure::ArrayFormula { .. } | CellStructure::SpillArray { .. } => {
                return Err(not_editable(
                    "the cell is part of an array formula".to_string(),
                ));
            }
            CellStructure::SingleCell
            | CellStructure::DynamicFormula { .. }
            | CellStructure::SpillDynamic { .. } => {}
        }
        // Neither fails once the checks above pass
        self.prepare_cell_for_user_input(sheet, row, column)
            .map_err(not_editable)?;
        self.update_cell_with_formula(sheet, row, column, formula.to_string())
            .map_err(not_editable)
    }

    /// Reports the problems with sheets and with names qualified with a
    /// sheet. `call` says `node` is called (`Sheet1!MyFn(1)`).
    fn find_formula_problems(
        &self,
        node: &Node,
        call: bool,
        offset: usize,
        problems: &mut Problems,
    ) {
        match node {
            Node::ParseErrorKind {
                message, position, ..
            } => {
                if let Some(sheet) = message.strip_prefix(SHEET_NOT_FOUND) {
                    problems.report(
                        ApiErrorKind::FormulaSheetReference,
                        format!("the formula refers to a missing sheet: {sheet}"),
                        None,
                    );
                } else {
                    problems.report(
                        ApiErrorKind::FormulaSyntax,
                        message.clone(),
                        Some(offset + position),
                    );
                }
            }
            Node::WrongReferenceKind { sheet_name, .. }
            | Node::WrongRangeKind { sheet_name, .. } => {
                let sheet = sheet_name.as_deref().unwrap_or_default();
                problems.report(
                    ApiErrorKind::FormulaSheetReference,
                    format!("the formula refers to a missing sheet: {sheet}"),
                    None,
                );
            }
            // Resolved like the evaluation does: a defined name, or else a
            // named function
            Node::DefinedNameKind { name, scope, .. } => {
                let known = self.get_parsed_defined_name(name, *scope).is_some()
                    || self.get_parsed_named_function(name, *scope).is_some();
                if !known {
                    let (kind, what) = if call {
                        (ApiErrorKind::UnknownFunction, "unknown function")
                    } else {
                        (ApiErrorKind::UnknownName, "unknown name")
                    };
                    problems.report(kind, format!("{what}: {name}"), None);
                }
            }
            Node::LambdaCallKind { lambda, args } => {
                self.find_formula_problems(lambda, true, offset, problems);
                for arg in args {
                    self.find_formula_problems(arg, false, offset, problems);
                }
            }
            _ => for_each_child(node, &mut |child| {
                self.find_formula_problems(child, false, offset, problems)
            }),
        }
    }
}
