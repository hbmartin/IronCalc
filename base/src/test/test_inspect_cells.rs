#![allow(clippy::unwrap_used)]
//! Typed cell results, formula detection, clearing results, used ranges and
//! content counts of the embedding API.

use crate::expressions::token::Error;
use crate::inspect::{
    ApiError, ApiErrorKind, CellResult, ContentCounts, UsedRange, UsedRangeScope,
};
use crate::test::util::new_empty_model;
use crate::types::{CalculationPath, Cell, IncrementalFallback};
use crate::Model;

fn result(model: &Model, cell: &str) -> CellResult {
    let reference = model._parse_reference(cell);
    model
        .get_cell_result(reference.sheet, reference.row, reference.column)
        .unwrap()
}

/// A cell with a style and nothing else
fn style_only(model: &mut Model, sheet: u32, row: i32, column: i32) {
    let mut style = model.get_style_for_cell(sheet, row, column).unwrap();
    style.font.b = true;
    model.set_cell_style(sheet, row, column, &style).unwrap();
    assert!(matches!(
        model.workbook.worksheets[sheet as usize]
            .cell(row, column)
            .as_deref(),
        Some(Cell::EmptyCell { .. })
    ));
    assert!(model.get_style_for_cell(sheet, row, column).unwrap().font.b);
}

#[test]
fn text_that_looks_like_error_is_text() {
    let mut model = new_empty_model();
    model._set("A1", "'#N/A");
    model.update_cell_with_text(0, 2, 1, "#DIV/0!").unwrap();
    model._set("A3", "#N/A");
    model._set("A4", "=\"#REF!\"");
    model._set("A5", "hello");
    model.evaluate();
    assert_eq!(result(&model, "A1"), CellResult::Text("#N/A".to_string()));
    assert_eq!(
        result(&model, "A2"),
        CellResult::Text("#DIV/0!".to_string())
    );
    assert_eq!(
        result(&model, "A3"),
        CellResult::Error {
            error: Error::NA,
            message: None,
            origin: None
        }
    );
    assert_eq!(result(&model, "A4"), CellResult::Text("#REF!".to_string()));
    assert_eq!(result(&model, "A5"), CellResult::Text("hello".to_string()));
}

#[test]
fn values_of_each_kind() {
    let mut model = new_empty_model();
    model._set("A1", "3.5");
    model._set("A2", "TRUE");
    model._set("A3", "=A1*2");
    model._set("A4", "=A2");
    model._set("A5", "=\"x\"&A1");
    style_only(&mut model, 0, 6, 1);
    model.evaluate();
    assert_eq!(result(&model, "A1"), CellResult::Number(3.5));
    assert_eq!(result(&model, "A2"), CellResult::Boolean(true));
    assert_eq!(result(&model, "A3"), CellResult::Number(7.0));
    assert_eq!(result(&model, "A4"), CellResult::Boolean(true));
    assert_eq!(result(&model, "A5"), CellResult::Text("x3.5".to_string()));
    assert_eq!(result(&model, "A6"), CellResult::Empty);
    assert_eq!(result(&model, "A7"), CellResult::Empty);
}

#[test]
fn formula_error_carries_message_and_origin() {
    let mut model = new_empty_model();
    model._set("A1", "=1/0");
    model._set("B1", "=A1+1");
    model.evaluate();
    let CellResult::Error {
        error,
        message,
        origin,
    } = result(&model, "A1")
    else {
        panic!("expected an error");
    };
    assert_eq!(error, Error::DIV);
    assert!(message.is_some_and(|m| !m.is_empty()));
    assert_eq!(origin.as_deref(), Some("Sheet1!A1"));
    // A propagated error keeps the cell it comes from
    let CellResult::Error { error, origin, .. } = result(&model, "B1") else {
        panic!("expected an error");
    };
    assert_eq!(error, Error::DIV);
    assert_eq!(origin.as_deref(), Some("Sheet1!A1"));
}

#[test]
fn spilled_values_and_errors() {
    let mut model = new_empty_model();
    model._set("A1", "=1/{1,0,2}");
    model.evaluate();
    assert_eq!(result(&model, "A1"), CellResult::Number(1.0));
    assert!(matches!(
        result(&model, "B1"),
        CellResult::Error {
            error: Error::DIV,
            message: None,
            origin: None
        }
    ));
    assert_eq!(result(&model, "C1"), CellResult::Number(0.5));
}

#[test]
fn unevaluated_formula_is_not_calculated() {
    let mut model = new_empty_model();
    model
        .update_cell_with_formula(0, 1, 1, "=1+1".to_string())
        .unwrap();
    assert_eq!(result(&model, "A1"), CellResult::NotCalculated);
    model.evaluate();
    assert_eq!(result(&model, "A1"), CellResult::Number(2.0));
}

#[test]
fn has_formula_matches_get_cell_formula() {
    let mut model = new_empty_model();
    model._set("A1", "1");
    model._set("A2", "text");
    model._set("A3", "=A1+1");
    model._set("A4", "=SEQUENCE(2)");
    model._set("C1", "'=not a formula");
    style_only(&mut model, 0, 7, 1);
    model
        .set_user_array_formula(0, 1, 4, 2, 2, "={1,2;3,4}")
        .unwrap();
    model.evaluate();
    for row in 1..=8 {
        for column in 1..=6 {
            assert_eq!(
                model.has_formula(0, row, column).unwrap(),
                model.get_cell_formula(0, row, column).unwrap().is_some(),
                "row {row}, column {column}"
            );
        }
    }
    assert!(model.has_formula(0, 4, 1).unwrap());
    // A spilled value has no formula
    assert!(!model.has_formula(0, 5, 1).unwrap());
    assert!(model.has_formula(0, 1, 4).unwrap());
    assert!(!model.has_formula(0, 2, 5).unwrap());
}

#[test]
fn errors_for_unknown_sheets_and_cells_off_the_grid() {
    let model = new_empty_model();
    let kind = |result: Result<CellResult, ApiError>| result.unwrap_err().kind();
    assert_eq!(
        kind(model.get_cell_result(1, 1, 1)),
        ApiErrorKind::UnknownSheet
    );
    assert_eq!(
        kind(model.get_cell_result(0, 0, 1)),
        ApiErrorKind::InvalidReference
    );
    assert_eq!(
        kind(model.get_cell_result(0, 1, 16_385)),
        ApiErrorKind::InvalidReference
    );
    assert_eq!(
        model.has_formula(1, 1, 1).unwrap_err().kind(),
        ApiErrorKind::UnknownSheet
    );
    assert_eq!(
        model.has_formula(0, 1_048_577, 1).unwrap_err().kind(),
        ApiErrorKind::InvalidReference
    );
    assert_eq!(
        model
            .used_range(1, UsedRangeScope::Content)
            .unwrap_err()
            .kind(),
        ApiErrorKind::UnknownSheet
    );
}

#[test]
fn clear_then_incremental_is_full_and_restores_values() {
    let mut model = new_empty_model();
    model._set("A1", "2");
    model._set("B1", "=A1*10");
    model._set("C1", "=SEQUENCE(1,2)");
    model.calculate().check().unwrap();
    assert_eq!(result(&model, "B1"), CellResult::Number(20.0));

    model.clear_formula_results();
    assert_eq!(result(&model, "A1"), CellResult::Number(2.0));
    assert_eq!(result(&model, "B1"), CellResult::NotCalculated);
    assert_eq!(result(&model, "C1"), CellResult::NotCalculated);
    assert_eq!(result(&model, "D1"), CellResult::Number(2.0));
    assert!(!model.evaluation_report().converged);

    let outcome = model.calculate_incremental(&[]);
    outcome.check().unwrap();
    assert_eq!(
        outcome.path,
        CalculationPath::Fallback {
            reason: IncrementalFallback::NotEvaluated
        }
    );
    assert_eq!(result(&model, "B1"), CellResult::Number(20.0));
    assert_eq!(result(&model, "C1"), CellResult::Number(1.0));
    assert_eq!(result(&model, "D1"), CellResult::Number(2.0));

    // Scalar formulas only: the next incremental call is incremental again
    let mut model = new_empty_model();
    model._set("A1", "2");
    model._set("B1", "=A1*10");
    model.calculate().check().unwrap();
    model.clear_formula_results();
    let outcome = model.calculate_incremental(&[]);
    assert!(matches!(outcome.path, CalculationPath::Fallback { .. }));
    model.update_cell_with_number(0, 1, 1, 3.0).unwrap();
    let outcome = model.calculate_incremental(&[(0, 1, 1)]);
    assert!(matches!(
        outcome.path,
        CalculationPath::Incremental { recomputed: 1, .. }
    ));
    assert_eq!(result(&model, "B1"), CellResult::Number(30.0));
}

#[test]
fn content_vs_any_cell_ranges() {
    let mut model = new_empty_model();
    model.add_sheet("Empty").unwrap();
    assert_eq!(model.used_range(1, UsedRangeScope::Content).unwrap(), None);
    assert_eq!(model.used_range(1, UsedRangeScope::AnyCell).unwrap(), None);

    model._set("C3", "1");
    model._set("E2", "=C3");
    model.update_cell_with_text(0, 9, 2, "").unwrap();
    style_only(&mut model, 0, 20, 30);
    style_only(&mut model, 0, 1, 1);
    model.evaluate();
    assert!(matches!(
        model.workbook.worksheets[0].cell(9, 2).as_deref(),
        Some(Cell::SharedString { .. })
    ));
    assert_eq!(
        model.used_range(0, UsedRangeScope::Content).unwrap(),
        Some(UsedRange {
            first_row: 2,
            first_column: 3,
            last_row: 3,
            last_column: 5
        })
    );
    assert_eq!(
        model.used_range(0, UsedRangeScope::AnyCell).unwrap(),
        Some(UsedRange {
            first_row: 1,
            first_column: 1,
            last_row: 20,
            last_column: 30
        })
    );

    // Spilled values are content
    model._set("F10", "=SEQUENCE(3)");
    model.evaluate();
    assert_eq!(
        model.used_range(0, UsedRangeScope::Content).unwrap(),
        Some(UsedRange {
            first_row: 2,
            first_column: 3,
            last_row: 12,
            last_column: 6
        })
    );

    // Only style-only cells
    style_only(&mut model, 1, 4, 4);
    assert_eq!(model.used_range(1, UsedRangeScope::Content).unwrap(), None);
    assert_eq!(
        model.used_range(1, UsedRangeScope::AnyCell).unwrap(),
        Some(UsedRange {
            first_row: 4,
            first_column: 4,
            last_row: 4,
            last_column: 4
        })
    );
}

/// The definition the backend uses (`cell_counts` in workbook-engine),
/// copied: formulas, and inputs that are neither empty, spilled nor empty text.
fn backend_cell_counts(model: &Model<'_>) -> (usize, usize) {
    let mut formulas = 0;
    let mut inputs = 0;
    for reference in model.get_all_cells() {
        if let Some(cell) = model.workbook.worksheets[reference.index as usize]
            .cell(reference.row, reference.column)
        {
            if cell.get_formula().is_some() {
                formulas += 1;
            } else if !matches!(&*cell, Cell::EmptyCell { .. } | Cell::SpillCell { .. })
                && !matches!(&*cell, Cell::SharedString { si, .. } if model.workbook.shared_strings[*si as usize].is_empty())
            {
                inputs += 1;
            }
        }
    }
    (formulas, inputs)
}

#[test]
fn counts_match_backend_definition() {
    let mut model = new_empty_model();
    model.add_sheet("Second").unwrap();
    model._set("A1", "1");
    model._set("A2", "text");
    model._set("A3", "TRUE");
    model._set("A4", "#N/A");
    model._set("A5", "'");
    model.update_cell_with_text(0, 6, 1, "").unwrap();
    model._set("B1", "=A1+1");
    model._set("B2", "=SEQUENCE(3)");
    model
        .set_user_array_formula(0, 1, 4, 2, 2, "={1,2;3,4}")
        .unwrap();
    style_only(&mut model, 0, 10, 10);
    model.set_user_input(1, 1, 1, "5".to_string()).unwrap();
    model.set_user_input(1, 2, 1, "=A1".to_string()).unwrap();
    model.evaluate();

    let counts = model.content_counts();
    assert_eq!(
        (counts.formulas, counts.constants),
        backend_cell_counts(&model)
    );
    // B1, B2, D1 and Second!A2; A1:A4 and Second!A1; B3:B4 and D2, E1, E2
    assert_eq!(
        counts,
        ContentCounts {
            formulas: 4,
            constants: 5,
            spill_cells: 5,
        }
    );
}
