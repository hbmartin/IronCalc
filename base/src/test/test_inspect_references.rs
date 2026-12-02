#![allow(clippy::unwrap_used)]
//! Sheet lookup, cell references and cell addresses of the embedding API.

use crate::expressions::types::CellReferenceIndex;
use crate::inspect::ApiErrorKind;
use crate::test::util::new_empty_model;
use crate::Model;

fn cell(sheet: u32, row: i32, column: i32) -> CellReferenceIndex {
    CellReferenceIndex { sheet, row, column }
}

fn model_with_sheets<'a>() -> Model<'a> {
    let mut model = new_empty_model();
    model.add_sheet("Bob's Data").unwrap();
    model.add_sheet("Input - Assumptions").unwrap();
    model.add_sheet("Übersicht").unwrap();
    model.add_sheet("My!Sheet").unwrap();
    model
}

fn error_kind(model: &Model, reference: &str) -> ApiErrorKind {
    match model.resolve_cell(reference) {
        Ok(cell) => panic!("{reference} resolved to {cell:?}"),
        Err(error) => error.kind(),
    }
}

#[test]
fn sheet_index_exact_match_wins_over_case_insensitive() {
    let mut model = model_with_sheets();
    assert_eq!(model.sheet_index_by_name("Sheet1"), Some(0));
    assert_eq!(model.sheet_index_by_name("SHEET1"), Some(0));
    assert_eq!(model.sheet_index_by_name("übersicht"), Some(3));
    assert_eq!(model.sheet_index_by_name("ÜBERSICHT"), Some(3));
    assert_eq!(model.sheet_index_by_name("Sheet"), None);
    assert_eq!(model.sheet_index_by_name(""), None);

    // Names differing only in case cannot be created, but can be written
    // directly: the exact one wins, then the first
    model.add_sheet("Data").unwrap();
    model.add_sheet("Other").unwrap();
    model.workbook.worksheets[6].name = "data".to_string();
    assert_eq!(model.sheet_index_by_name("Data"), Some(5));
    assert_eq!(model.sheet_index_by_name("data"), Some(6));
    assert_eq!(model.sheet_index_by_name("DATA"), Some(5));
}

#[test]
fn quoted_and_unquoted_sheet_names() {
    let model = model_with_sheets();
    assert_eq!(model.resolve_cell("Sheet1!A1").unwrap(), cell(0, 1, 1));
    assert_eq!(model.resolve_cell("'Sheet1'!A1").unwrap(), cell(0, 1, 1));
    assert_eq!(
        model.resolve_cell("'Bob''s Data'!C7").unwrap(),
        cell(1, 7, 3)
    );
    // Unquoted names are taken as written, spaces and quotes included
    assert_eq!(
        model.resolve_cell("Input - Assumptions!D3").unwrap(),
        cell(2, 3, 4)
    );
    assert_eq!(model.resolve_cell("Bob's Data!C7").unwrap(), cell(1, 7, 3));
    // The address is after the last `!`
    assert_eq!(model.resolve_cell("My!Sheet!B2").unwrap(), cell(4, 2, 2));
    assert_eq!(model.resolve_cell("'My!Sheet'!B2").unwrap(), cell(4, 2, 2));

    for unbalanced in ["'Bob's Data'!C7", "'Sheet1!A1", "'!A1", "'Bob''s Data''!C7"] {
        assert_eq!(
            error_kind(&model, unbalanced),
            ApiErrorKind::InvalidReference,
            "{unbalanced}"
        );
    }
    assert_eq!(error_kind(&model, "''!A1"), ApiErrorKind::InvalidReference);
    assert_eq!(error_kind(&model, "!A1"), ApiErrorKind::InvalidReference);
}

#[test]
fn dollar_variants_and_lowercase() {
    let model = model_with_sheets();
    for reference in [
        "Sheet1!B3",
        "Sheet1!$B3",
        "Sheet1!B$3",
        "Sheet1!$B$3",
        "Sheet1!b3",
        "Sheet1!$b$3",
        "sheet1!B3",
        "SHEET1!b$3",
    ] {
        assert_eq!(
            model.resolve_cell(reference).unwrap(),
            cell(0, 3, 2),
            "{reference}"
        );
    }
    assert_eq!(
        model.resolve_cell("Sheet1!xfd1048576").unwrap(),
        cell(0, 1_048_576, 16_384)
    );
}

#[test]
fn unicode_case_insensitive_sheet() {
    let model = model_with_sheets();
    assert_eq!(model.resolve_cell("übersicht!A2").unwrap(), cell(3, 2, 1));
    assert_eq!(model.resolve_cell("'ÜBERSICHT'!A2").unwrap(), cell(3, 2, 1));
    assert_eq!(model.resolve_cell("bob's data!A2").unwrap(), cell(1, 2, 1));
}

#[test]
fn invalid_references_are_rejected() {
    let model = model_with_sheets();
    for reference in [
        "A1",
        "Sheet1",
        "Sheet1!",
        "Sheet1!XFE1",
        "Sheet1!A0",
        "Sheet1!A1048577",
        "Sheet1!A99999999999",
        "Sheet1!A1:B2",
        "Sheet1!A:A",
        "Sheet1!1:1",
        "Sheet1!A1 ",
        "Sheet1! A1",
        "Sheet1!A1B",
        "Sheet1!1A",
        "Sheet1!$$A1",
        "Sheet1!A$$1",
        "Sheet1!A1$",
        "Sheet1!$",
        "Sheet1!$1",
        "Sheet1!AAAA1",
        "Sheet1!R1C1",
        "Sheet1!Ä1",
        "Sheet1!A-1",
        "Sheet1!A+1",
    ] {
        assert_eq!(
            error_kind(&model, reference),
            ApiErrorKind::InvalidReference,
            "{reference}"
        );
    }
}

#[test]
fn unknown_sheet_is_reported() {
    let model = model_with_sheets();
    assert_eq!(error_kind(&model, "Missing!A1"), ApiErrorKind::UnknownSheet);
    assert_eq!(
        error_kind(&model, "'Sheet 1'!A1"),
        ApiErrorKind::UnknownSheet
    );
    // Leading spaces are part of an unquoted name
    assert_eq!(error_kind(&model, " Sheet1!A1"), ApiErrorKind::UnknownSheet);
    // A malformed address is reported before the sheet
    assert_eq!(
        error_kind(&model, "Missing!A0"),
        ApiErrorKind::InvalidReference
    );
}

#[test]
fn cell_address_is_quoted_and_round_trips() {
    let model = model_with_sheets();
    assert_eq!(model.cell_address(0, 1, 1).unwrap(), "'Sheet1'!A1");
    assert_eq!(model.cell_address(1, 7, 3).unwrap(), "'Bob''s Data'!C7");
    assert_eq!(
        model.cell_address(4, 1_048_576, 16_384).unwrap(),
        "'My!Sheet'!XFD1048576"
    );
    for sheet in 0..model.workbook.worksheets.len() as u32 {
        for (row, column) in [(1, 1), (10, 27), (1_048_576, 16_384), (345, 703)] {
            let address = model.cell_address(sheet, row, column).unwrap();
            assert_eq!(
                model.resolve_cell(&address).unwrap(),
                cell(sheet, row, column),
                "{address}"
            );
        }
    }
}

#[test]
fn cell_address_errors() {
    let model = model_with_sheets();
    let kind = |sheet, row, column| model.cell_address(sheet, row, column).unwrap_err().kind();
    assert_eq!(kind(9, 1, 1), ApiErrorKind::UnknownSheet);
    assert_eq!(kind(0, 0, 1), ApiErrorKind::InvalidReference);
    assert_eq!(kind(0, 1, 0), ApiErrorKind::InvalidReference);
    assert_eq!(kind(0, 1_048_577, 1), ApiErrorKind::InvalidReference);
    assert_eq!(kind(0, 1, 16_385), ApiErrorKind::InvalidReference);
}

#[test]
fn formula_parser_matches_sheet_names_case_sensitively() {
    // resolve_cell ignores case; formulas do not
    let mut model = new_empty_model();
    model.set_user_input(0, 1, 1, "5".to_string()).unwrap();
    model
        .set_user_input(0, 1, 2, "=sheet1!A1".to_string())
        .unwrap();
    model.evaluate();
    assert_eq!(model.resolve_cell("sheet1!A1").unwrap(), cell(0, 1, 1));
    assert_eq!(model._get_text("B1"), "#REF!");
}
