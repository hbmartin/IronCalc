#![allow(clippy::unwrap_used)]
//! Strict formula validation and writing of the embedding API.

use crate::expressions::types::Area;
use crate::inspect::{ApiError, ApiErrorKind, CellResult};
use crate::test::util::new_empty_model;
use crate::types::{NamedFunctionParameter, Workbook};
use crate::{DefinedNameEntry, Model, NamedFunctionEntry};

/// What validation and strict writes must leave untouched
fn snapshot(model: &Model) -> (Workbook, Vec<usize>) {
    let parsed = model.parsed_formulas.iter().map(Vec::len).collect();
    (model.workbook.clone(), parsed)
}

fn rejection(model: &mut Model, formula: &str) -> ApiError {
    match model.validate_formula(0, 1, 1, formula) {
        Ok(()) => panic!("{formula} was accepted"),
        Err(error) => error,
    }
}

fn kind(model: &mut Model, formula: &str) -> ApiErrorKind {
    rejection(model, formula).kind()
}

fn model_with_names<'a>() -> Model<'a> {
    let mut model = new_empty_model();
    model.add_sheet("Data").unwrap();
    model
        .new_defined_name(DefinedNameEntry::new("Rate", "Sheet1!$A$1"))
        .unwrap();
    model
        .new_defined_name(DefinedNameEntry::new("Local", "Data!$B$2").scope(1))
        .unwrap();
    model
        .new_named_function(
            NamedFunctionEntry::new("Double", "x*2")
                .parameters(vec![NamedFunctionParameter::new("x")]),
        )
        .unwrap();
    model
        .new_named_function(
            NamedFunctionEntry::new("Triple", "x*3")
                .parameters(vec![NamedFunctionParameter::new("x")])
                .scope(1),
        )
        .unwrap();
    model
}

#[test]
fn syntax_error_reports_position_and_leaves_model_untouched() {
    let mut model = new_empty_model();
    model._set("A1", "=1+1");
    model._set("B1", "=SUM(A1, 2)");
    model.evaluate();
    let before = snapshot(&model);

    // The parser's position, counted in characters of the text given, `=`
    // included
    for (formula, position) in [
        ("=1+", 3),
        ("=1+*2", 3),
        ("=1+  <=2", 5),
        ("=\"é\"&  *2", 7),
        ("=\"ééé\"+", 7),
        ("=1+1 2", 6),
        ("=(1+", 4),
        ("=SUM(1,2))", 10),
        // Without `=` the sign is part of the formula
        ("-A1+", 4),
    ] {
        let error = rejection(&mut model, formula);
        assert_eq!(error.kind(), ApiErrorKind::FormulaSyntax, "{formula}");
        assert_eq!(error.position(), Some(position), "{formula}");
    }

    // Not formulas at all
    for (text, position) in [("SUM(1)", 0), ("=", 1), ("+5", 0), ("", 0)] {
        let error = rejection(&mut model, text);
        assert_eq!(error.kind(), ApiErrorKind::FormulaSyntax, "{text}");
        assert_eq!(error.position(), Some(position), "{text}");
    }

    for (sheet, row, column, formula) in [
        (0, 1, 1, "=1+*2"),
        (0, 3, 3, "=SUM(1,2))"),
        (0, 3, 3, "SUM(1)"),
        (0, 3, 3, "=Missing!A1"),
        (0, 3, 3, "=FOO(1)"),
        (0, 3, 3, "=Bar"),
    ] {
        assert!(model
            .update_cell_with_formula_strict(sheet, row, column, formula)
            .is_err());
    }
    assert_eq!(snapshot(&model), before);
    assert_eq!(model._get_formula("A1"), "=1+1");
}

#[test]
fn nested_missing_sheet_rejected() {
    let mut model = model_with_names();
    for formula in [
        "=Missing!A1",
        "=SUM(1, IF(TRUE, Missing!A1, 0))",
        "=SUM(Missing!A1:B2)",
        "=-(1+LET(x, Missing!$C$3, x))",
        "=MAP(A1:A2, LAMBDA(v, v+Missing!A1))",
        // The parser matches sheet names case-sensitively
        "=data!A1",
        // A name qualified with a missing sheet
        "=Missing!Rate",
    ] {
        assert_eq!(
            kind(&mut model, formula),
            ApiErrorKind::FormulaSheetReference,
            "{formula}"
        );
    }
    // More serious than unknown functions and names
    assert_eq!(
        kind(&mut model, "=FOO(Bar, Missing!A1)"),
        ApiErrorKind::FormulaSheetReference
    );
    // Less serious than syntax errors
    assert_eq!(
        kind(&mut model, "=Missing!A1+*"),
        ApiErrorKind::FormulaSyntax
    );
    assert!(model
        .validate_formula(0, 1, 1, "=Data!A1+'Data'!B2:C3")
        .is_ok());
}

#[test]
fn unknown_function_and_name() {
    let mut model = model_with_names();
    for (formula, expected) in [
        ("=FOO(1)", ApiErrorKind::UnknownFunction),
        ("=1+SUM(1, BAR(2))", ApiErrorKind::UnknownFunction),
        ("=_xlfn.BOGUS(1)", ApiErrorKind::UnknownFunction),
        ("=Sheet1!Nope(1)", ApiErrorKind::UnknownFunction),
        ("=Foo+1", ApiErrorKind::UnknownName),
        ("=SUM(Foo)", ApiErrorKind::UnknownName),
        ("=Sheet1!Nope", ApiErrorKind::UnknownName),
        ("=LET(x, 1, y)", ApiErrorKind::UnknownName),
        ("=LAMBDA(a, a+b)(1)", ApiErrorKind::UnknownName),
        // Unknown functions are more serious than unknown names
        ("=Foo+BAR(1)", ApiErrorKind::UnknownFunction),
        (
            "=Sheet1!MissingName+UnknownFn()",
            ApiErrorKind::UnknownFunction,
        ),
        (
            "=UnknownFn()+Sheet1!MissingName",
            ApiErrorKind::UnknownFunction,
        ),
        // The sheet-local name and function are not seen from Sheet1
        ("=Local", ApiErrorKind::UnknownName),
        ("=Triple(2)", ApiErrorKind::UnknownFunction),
    ] {
        assert_eq!(kind(&mut model, formula), expected, "{formula}");
    }
    let error = rejection(&mut model, "=FOO(1)");
    assert_eq!(error.position(), None);
    assert!(error.message().contains("FOO"));
    assert_eq!(error.kind().code(), "unknown_function");
}

#[test]
fn named_functions_and_let_lambda_bindings_accepted() {
    let mut model = model_with_names();
    for formula in [
        "=1+1",
        "=Rate*2",
        "=Sheet1!Rate",
        "=Data!Rate",
        "=Double(3)",
        "=double(3)",
        "=_xludf.Double(3)",
        "=MAP(A1:A3, Double)",
        "=LET(x, 1, y, x+1, y*2)",
        "=LAMBDA(a, b, a*b)(3, 4)",
        "=LET(f, LAMBDA(a, a*a), f(2))",
        "=MAP(A1:A3, LAMBDA(v, v*Rate))",
        "=TRUE()",
        "=SUM(A1:A3, Sheet1!B1, Data!C1:D4)",
    ] {
        assert_eq!(
            model.validate_formula(0, 1, 1, formula),
            Ok(()),
            "{formula}"
        );
    }
    // On the sheet they belong to, local names and functions resolve
    for formula in [
        "=Local*2",
        "=Triple(2)",
        "=Data!Triple(2)",
        "=MAP(A1:A2, Triple)",
    ] {
        assert_eq!(
            model.validate_formula(1, 1, 1, formula),
            Ok(()),
            "{formula}"
        );
    }
}

#[test]
fn auto_close_paren_accepted_like_setter() {
    let mut model = new_empty_model();
    assert_eq!(model.validate_formula(0, 1, 1, "=SUM(1,2"), Ok(()));
    model
        .update_cell_with_formula_strict(0, 1, 1, "=SUM(1,2")
        .unwrap();
    model
        .update_cell_with_formula(0, 1, 2, "=SUM(1,2".to_string())
        .unwrap();
    model.evaluate();
    assert_eq!(model._get_formula("A1"), "=SUM(1,2)");
    assert_eq!(model._get_formula("A1"), model._get_formula("B1"));
    assert_eq!(
        model.get_cell_result(0, 1, 1).unwrap(),
        CellResult::Number(3.0)
    );
}

#[test]
fn strict_write_matches_setter() {
    let mut model = model_with_names();
    model._set("A1", "4");
    model
        .update_cell_with_formula_strict(0, 2, 1, "=Double(A1)+Rate")
        .unwrap();
    model
        .update_cell_with_formula(0, 2, 2, "=Double(A1)+Rate".to_string())
        .unwrap();
    model.evaluate();
    assert_eq!(model._get_text("A2"), "12");
    assert_eq!(model._get_text("B2"), "12");
    assert_eq!(model._get_formula("A2"), "=Double(A1)+Rate");
    // A sign without `=` is a formula, as for the setter
    model
        .update_cell_with_formula_strict(0, 3, 1, "-A1")
        .unwrap();
    model.evaluate();
    assert_eq!(model._get_text("A3"), "-4");
}

#[test]
fn strict_write_rejects_merged_and_array_cells() {
    let mut model = new_empty_model();
    model
        .merge_cells(&Area {
            sheet: 0,
            row: 1,
            column: 1,
            width: 2,
            height: 2,
        })
        .unwrap();
    model
        .set_user_array_formula(0, 5, 1, 2, 2, "={1,2;3,4}")
        .unwrap();
    model.set_user_array_formula(0, 8, 1, 1, 1, "=1+1").unwrap();
    model._set("D1", "=SEQUENCE(3)");
    model.evaluate();
    let before = snapshot(&model);
    for (row, column) in [(1, 2), (2, 2), (5, 1), (5, 2), (6, 2)] {
        let error = model
            .update_cell_with_formula_strict(0, row, column, "=1")
            .unwrap_err();
        assert_eq!(
            error.kind(),
            ApiErrorKind::CellNotEditable,
            "{row}, {column}"
        );
    }
    assert_eq!(snapshot(&model), before);
    // A validation error is reported before the cell is checked
    assert_eq!(
        model
            .update_cell_with_formula_strict(0, 5, 1, "=FOO(1)")
            .unwrap_err()
            .kind(),
        ApiErrorKind::UnknownFunction
    );

    // The anchor of a merged cell, a single-cell array formula and a dynamic
    // array are editable
    model
        .update_cell_with_formula_strict(0, 1, 1, "=10")
        .unwrap();
    model
        .update_cell_with_formula_strict(0, 8, 1, "=20")
        .unwrap();
    model
        .update_cell_with_formula_strict(0, 2, 4, "=30")
        .unwrap();
    model.evaluate();
    assert_eq!(model._get_text("A1"), "10");
    assert_eq!(model._get_text("A8"), "20");
    assert_eq!(model._get_text("D2"), "30");
    assert_eq!(model._get_text("D1"), "#SPILL!");
    model
        .update_cell_with_formula_strict(0, 1, 4, "=40")
        .unwrap();
    model.evaluate();
    assert_eq!(model._get_text("D1"), "40");
    assert_eq!(model._get_text("D3"), "");
}

#[test]
fn unknown_sheet_and_cell_off_the_grid() {
    let mut model = new_empty_model();
    let before = snapshot(&model);
    assert_eq!(
        model.validate_formula(3, 1, 1, "=1").unwrap_err().kind(),
        ApiErrorKind::UnknownSheet
    );
    assert_eq!(
        model.validate_formula(0, 0, 1, "=1").unwrap_err().kind(),
        ApiErrorKind::InvalidReference
    );
    assert_eq!(
        model
            .update_cell_with_formula_strict(0, 1, 16_385, "=1")
            .unwrap_err()
            .kind(),
        ApiErrorKind::InvalidReference
    );
    assert_eq!(snapshot(&model), before);
}

#[test]
fn formulas_are_read_in_the_model_language() {
    let mut model = Model::new_empty("model", "en", "UTC", "es").unwrap();
    assert_eq!(model.validate_formula(0, 1, 1, "=SUMA(1,2)"), Ok(()));
    assert_eq!(kind(&mut model, "=SUM(1,2)"), ApiErrorKind::UnknownFunction);
}
