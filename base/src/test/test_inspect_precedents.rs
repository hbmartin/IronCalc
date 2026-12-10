#![allow(clippy::unwrap_used)]
//! Direct precedents and function usage of the embedding API.

use std::collections::BTreeMap;

use crate::expressions::types::CellReferenceIndex;
use crate::functions::Function;
use crate::incremental::{collect, Ref};
use crate::inspect::{ApiErrorKind, CellRange, Precedents};
use crate::language::get_language;
use crate::test::util::new_empty_model;
use crate::types::{Cell, NamedFunctionParameter};
use crate::{DefinedNameEntry, Model, NamedFunctionEntry};

fn range(
    sheet: u32,
    first_row: i32,
    first_column: i32,
    last_row: i32,
    last_column: i32,
) -> CellRange {
    CellRange {
        sheet,
        first_row,
        first_column,
        last_row,
        last_column,
    }
}

fn cell(sheet: u32, row: i32, column: i32) -> CellRange {
    range(sheet, row, column, row, column)
}

/// Writes `formula` in `at` (like `Sheet1!C3`) and returns its precedents
fn precedents_of(model: &mut Model, at: &str, formula: &str) -> Precedents {
    let reference = model._parse_reference(at);
    model
        .set_user_input(
            reference.sheet,
            reference.row,
            reference.column,
            formula.to_string(),
        )
        .unwrap();
    model
        .precedents(reference.sheet, reference.row, reference.column)
        .unwrap()
}

fn complete(ranges: Vec<CellRange>) -> Precedents {
    Precedents {
        ranges,
        complete: true,
        volatile: false,
    }
}

#[test]
fn relative_absolute_and_cross_sheet() {
    let mut model = new_empty_model();
    model.add_sheet("Data").unwrap();
    model.add_sheet("Other Sheet").unwrap();
    assert_eq!(
        precedents_of(&mut model, "C3", "=A1+$B$2+B$1+$A2"),
        complete(vec![
            cell(0, 1, 1),
            cell(0, 1, 2),
            cell(0, 2, 1),
            cell(0, 2, 2)
        ])
    );
    assert_eq!(
        precedents_of(&mut model, "D10", "=SUM(A1:B2, $C$4:C5, Data!E5:F1)"),
        complete(vec![
            range(0, 1, 1, 2, 2),
            range(0, 4, 3, 5, 3),
            range(1, 1, 5, 5, 6)
        ])
    );
    assert_eq!(
        precedents_of(
            &mut model,
            "Data!B2",
            "='Other Sheet'!A1*A1+Data!A1+A:A+3:3"
        ),
        complete(vec![
            cell(1, 1, 1),
            range(1, 1, 1, 1_048_576, 1),
            range(1, 3, 1, 3, 16_384),
            cell(2, 1, 1)
        ])
    );
    // Repeats are removed; ranges are not merged
    assert_eq!(
        precedents_of(&mut model, "E1", "=A1+A1+SUM(A1:A2)"),
        complete(vec![cell(0, 1, 1), range(0, 1, 1, 2, 1)])
    );
    // A formula reached by copying: relative references move
    model
        .update_cell_with_formula(0, 5, 5, "=D4+$A$1".to_string())
        .unwrap();
    model
        .update_cell_with_formula(0, 9, 7, "=F8+$A$1".to_string())
        .unwrap();
    assert_eq!(
        model.precedents(0, 9, 7).unwrap(),
        complete(vec![cell(0, 1, 1), cell(0, 8, 6)])
    );
    // LET and LAMBDA bodies are read, their variables are not references
    assert_eq!(
        precedents_of(
            &mut model,
            "F1",
            "=LET(x, A1, y, B1:B2, x+SUM(y)+LAMBDA(a, a+C1)(D1))"
        ),
        complete(vec![
            cell(0, 1, 1),
            range(0, 1, 2, 2, 2),
            cell(0, 1, 3),
            cell(0, 1, 4)
        ])
    );
}

#[test]
fn constants_empty_cells_and_spills() {
    let mut model = new_empty_model();
    model._set("A1", "3");
    model._set("A2", "text");
    model._set("B1", "=SEQUENCE(3)");
    model.evaluate();
    assert_eq!(model.precedents(0, 1, 1).unwrap(), complete(vec![]));
    assert_eq!(model.precedents(0, 2, 1).unwrap(), complete(vec![]));
    assert_eq!(model.precedents(0, 50, 50).unwrap(), complete(vec![]));
    assert_eq!(model.precedents(0, 1, 2).unwrap(), complete(vec![]));
    // A spilled value comes from its anchor
    assert_eq!(
        model.precedents(0, 3, 2).unwrap(),
        complete(vec![cell(0, 1, 2)])
    );
    // A constant formula
    assert_eq!(precedents_of(&mut model, "C1", "=1+2"), complete(vec![]));
}

#[test]
fn references_off_the_grid_are_dropped() {
    let mut model = new_empty_model();
    model._set("B1", "=A1+C1");
    // The formula of B1, one column to the left: A1 points off the grid
    let formula = model.workbook.worksheets[0]
        .cell(1, 2)
        .unwrap()
        .get_formula()
        .unwrap();
    model.workbook.worksheets[0]
        .set_cell_with_formula(1, 1, formula, 0)
        .unwrap();
    assert_eq!(
        model.precedents(0, 1, 1).unwrap(),
        complete(vec![cell(0, 1, 2)])
    );
}

#[test]
fn errors_for_unknown_sheets_and_cells_off_the_grid() {
    let model = new_empty_model();
    assert_eq!(
        model.precedents(1, 1, 1).unwrap_err().kind(),
        ApiErrorKind::UnknownSheet
    );
    assert_eq!(
        model.precedents(0, 1, 0).unwrap_err().kind(),
        ApiErrorKind::InvalidReference
    );
}

#[test]
fn workbook_and_sheet_scoped_names_resolve() {
    let mut model = new_empty_model();
    model.add_sheet("Data").unwrap();
    for entry in [
        DefinedNameEntry::new("Rate", "Sheet1!$A$1"),
        DefinedNameEntry::new("Rate", "Data!$B$2").scope(1),
        DefinedNameEntry::new("Block", "Data!$A$1:$C$10"),
        DefinedNameEntry::new("Total", "SUM(Data!$D$1:$D$5)*Rate"),
        DefinedNameEntry::new("Twice", "Total*2+Sheet1!$Z$1"),
        DefinedNameEntry::new("Constant", "42"),
    ] {
        model.new_defined_name(entry).unwrap();
    }
    assert_eq!(
        precedents_of(&mut model, "C1", "=Rate"),
        complete(vec![cell(0, 1, 1)])
    );
    // The name local to the sheet wins there
    assert_eq!(
        precedents_of(&mut model, "Data!C1", "=Rate"),
        complete(vec![cell(1, 2, 2)])
    );
    // Qualified with a sheet: the local name of that sheet
    assert_eq!(
        precedents_of(&mut model, "C2", "=Data!Rate+Sheet1!Rate"),
        complete(vec![cell(0, 1, 1), cell(1, 2, 2)])
    );
    assert_eq!(
        precedents_of(&mut model, "C3", "=SUM(Block)"),
        complete(vec![range(1, 1, 1, 10, 3)])
    );
    // A formula name adds what it reads, its names included
    assert_eq!(
        precedents_of(&mut model, "C4", "=Twice"),
        complete(vec![cell(0, 1, 1), cell(0, 1, 26), range(1, 1, 4, 5, 4)])
    );
    // The names a formula name uses are those seen where it is defined
    assert_eq!(
        precedents_of(&mut model, "Data!C4", "=Total"),
        complete(vec![cell(0, 1, 1), range(1, 1, 4, 5, 4)])
    );
    assert_eq!(
        precedents_of(&mut model, "C5", "=Constant*2"),
        complete(vec![])
    );
    // A name that does not exist is #NAME?, not a read
    assert_eq!(
        precedents_of(&mut model, "C6", "=Missing+Sheet1!Missing"),
        complete(vec![])
    );
}

#[test]
fn name_cycles_and_depth_mark_incomplete() {
    let mut model = new_empty_model();
    model
        .new_defined_name(DefinedNameEntry::new("Loop1", "Loop2+Sheet1!$A$1"))
        .unwrap();
    model
        .new_defined_name(DefinedNameEntry::new("Loop2", "Loop1+Sheet1!$B$1"))
        .unwrap();
    let precedents = precedents_of(&mut model, "C1", "=Loop1");
    assert!(!precedents.complete);
    assert_eq!(precedents.ranges, vec![cell(0, 1, 1), cell(0, 1, 2)]);

    // A chain of 64 names is followed, one of 65 is not
    let mut model = new_empty_model();
    model
        .new_defined_name(DefinedNameEntry::new("Link0", "Sheet1!$A$1+0"))
        .unwrap();
    for i in 1..=64 {
        model
            .new_defined_name(DefinedNameEntry::new(
                &format!("Link{i}"),
                &format!("Link{}+0", i - 1),
            ))
            .unwrap();
    }
    assert_eq!(
        precedents_of(&mut model, "C1", "=Link63"),
        complete(vec![cell(0, 1, 1)])
    );
    let precedents = precedents_of(&mut model, "C2", "=Link64");
    assert!(!precedents.complete);
    assert!(precedents.ranges.is_empty());
}

#[test]
fn dynamic_constructs_mark_incomplete() {
    let mut model = new_empty_model();
    model
        .new_named_function(
            NamedFunctionEntry::new("Double", "x*2")
                .parameters(vec![NamedFunctionParameter::new("x")]),
        )
        .unwrap();
    model
        .new_defined_name(DefinedNameEntry::new("Square", "LAMBDA(x, x*x)"))
        .unwrap();
    for (formula, expected) in [
        ("=INDIRECT(\"A1\")+B1", vec![cell(0, 1, 2)]),
        ("=SUM(OFFSET(A1, 1, 1))", vec![cell(0, 1, 1)]),
        (
            "=SUM(A1:INDEX(B1:B5, 2))",
            vec![cell(0, 1, 1), range(0, 1, 2, 5, 2)],
        ),
        ("=SUM(B1#)", vec![cell(0, 1, 2)]),
        ("=Double(A1)", vec![cell(0, 1, 1)]),
        ("=MAP(A1:A2, Double)", vec![range(0, 1, 1, 2, 1)]),
        ("=Sheet1!Double(A2)", vec![cell(0, 2, 1)]),
        ("=LET(f, LAMBDA(a, a*2), f(A3))", vec![cell(0, 3, 1)]),
        // A defined name that is a LAMBDA
        ("=MAP(A1:A2, Square)", vec![range(0, 1, 1, 2, 1)]),
    ] {
        let precedents = precedents_of(&mut model, "H1", formula);
        assert!(!precedents.complete, "{formula}");
        assert!(!precedents.volatile, "{formula}");
        assert_eq!(precedents.ranges, expected, "{formula}");
    }
    for formula in [
        "=NOW()+A1",
        "=TODAY()+A1",
        "=RAND()+A1",
        "=RANDBETWEEN(1, 2)+A1",
        "=CELL(\"row\", A1)",
        "=INFO(\"osversion\")&A1",
    ] {
        let precedents = precedents_of(&mut model, "H1", formula);
        assert!(precedents.complete, "{formula}");
        assert!(precedents.volatile, "{formula}");
        assert_eq!(precedents.ranges, vec![cell(0, 1, 1)], "{formula}");
    }
    // A LET variable named like a named function is a variable
    assert_eq!(
        precedents_of(&mut model, "H2", "=LET(Double, A1, Double*2)"),
        complete(vec![cell(0, 1, 1)])
    );
}

#[test]
fn criteria_ranges_include_the_cells_read_at_shifted_offsets() {
    let mut model = new_empty_model();
    let precedents = precedents_of(&mut model, "D1", "=SUMIF(B1,1,C1:C2)");
    assert!(precedents.complete);
    assert!(precedents.ranges.iter().any(|range| {
        range.contains(CellReferenceIndex {
            sheet: 0,
            row: 2,
            column: 2,
        })
    }));

    let precedents = precedents_of(&mut model, "D1", "=SUMIF(XFC1,1,A2:C2)");
    assert!(precedents.complete);
    assert!(precedents.ranges.iter().any(|range| {
        range.contains(CellReferenceIndex {
            sheet: 0,
            row: 1,
            column: crate::constants::LAST_COLUMN,
        })
    }));

    let precedents = precedents_of(&mut model, "D1", "=LET(r,B1,SUMIF(r,1,C1:C2))");
    assert!(!precedents.complete);
}

#[test]
fn named_calls_report_body_volatility() {
    let mut model = new_empty_model();
    model.add_sheet("Data").unwrap();
    model
        .new_named_function(
            NamedFunctionEntry::new("Roll", "x+RAND()+Sheet1!$B$1")
                .parameters(vec![NamedFunctionParameter::new("x")]),
        )
        .unwrap();
    model
        .new_named_function(
            NamedFunctionEntry::new("Roll", "x*2")
                .parameters(vec![NamedFunctionParameter::new("x")])
                .scope(1),
        )
        .unwrap();
    model
        .new_named_function(
            NamedFunctionEntry::new("Wrapper", "Roll(x)")
                .parameters(vec![NamedFunctionParameter::new("x")]),
        )
        .unwrap();
    model
        .new_named_function(
            NamedFunctionEntry::new("Counter", "IF(x>0, Counter(x-1), 0)")
                .parameters(vec![NamedFunctionParameter::new("x")]),
        )
        .unwrap();

    model
        .new_named_function(
            NamedFunctionEntry::new("Accum", "a+v+RAND()").parameters(vec![
                NamedFunctionParameter::new("a"),
                NamedFunctionParameter::new("v"),
            ]),
        )
        .unwrap();
    model
        .new_named_function(
            NamedFunctionEntry::new("FirstValue", "REDUCE(0,v,Accum)")
                .parameters(vec![NamedFunctionParameter::new("v")]),
        )
        .unwrap();

    for (address, formula, sheet, volatile) in [
        ("H1", "=rOlL(A1)", 0, true),
        ("H1", "=Wrapper(A1)", 0, true),
        ("H1", "=REDUCE(0,A1,Accum)", 0, true),
        ("H1", "=REDUCE(0,A1,Sheet1!Accum)", 0, true),
        ("H1", "=FirstValue(A1)", 0, true),
        ("H1", "=Data!Roll(A1)", 0, false),
        ("H1", "=Counter(A1)", 0, false),
        ("H1", "=LET(Roll,LAMBDA(x,x*2),Roll(A1))", 0, false),
        ("Data!H1", "=Sheet1!Roll(A1)", 1, true),
        ("Data!H1", "=Wrapper(A1)", 1, false),
    ] {
        assert_eq!(
            precedents_of(&mut model, address, formula),
            Precedents {
                ranges: vec![cell(sheet, 1, 1)],
                complete: false,
                volatile
            },
            "{address}: {formula}"
        );
    }
    assert_eq!(
        precedents_of(
            &mut model,
            "H1",
            "=LET(Accum,LAMBDA(a,v,a+v),REDUCE(0,A1,Accum))"
        ),
        complete(vec![cell(0, 1, 1)])
    );
}

/// The precedents `incremental::collect` finds, as `precedents` reports them
fn collected(model: &Model, sheet: u32, row: i32, column: i32) -> (Vec<CellRange>, bool) {
    let formula = model.workbook.worksheets[sheet as usize]
        .cell(row, column)
        .unwrap()
        .get_formula()
        .unwrap();
    let node = &model.parsed_formulas[sheet as usize][formula as usize].0;
    let dependencies = collect(model, node, (sheet, row, column));
    let dynamic = dependencies.volatile || dependencies.unresolved;
    let on_grid = |r: &CellRange| {
        (r.sheet as usize) < model.workbook.worksheets.len()
            && r.first_row >= 1
            && r.last_row <= 1_048_576
            && r.first_column >= 1
            && r.last_column <= 16_384
    };
    let mut ranges: Vec<CellRange> = dependencies
        .refs
        .into_iter()
        .map(|r| match r {
            Ref::Cell(s, r, c) => cell(s, r, c),
            Ref::Range(s, r1, c1, r2, c2) => range(s, r1, c1, r2, c2),
        })
        .filter(on_grid)
        .collect();
    ranges.sort_unstable();
    ranges.dedup();
    (ranges, dynamic)
}

#[test]
fn matches_incremental_collect_for_name_free_formulas() {
    let mut model = new_empty_model();
    model.add_sheet("Data").unwrap();
    let formulas = [
        "=1",
        "=A1",
        "=$A$1+B$2+$C3",
        "=SUM(A1:C3)*Data!$B$2",
        "=SUM(C3:A1)",
        "=Data!A1:B2",
        "=A:A",
        "=SUM(2:3)",
        "=IF(A1>0, B1, C1)",
        "=-A1%+A2^2&A3",
        "=VLOOKUP(A1, Data!$A$1:$D$100, 2, FALSE)",
        "=SUM(A1:INDEX(B1:B9, 3))",
        "=INDIRECT(\"A1\")",
        "=OFFSET(A1, 1, 1)",
        "=NOW()",
        "=RAND()*A1",
        "=@A1:A3",
        "=LAMBDA(a, a+B7)(A7)",
        "=MAP(A1:A3, LAMBDA(v, v*$B$1))",
        "=SUM({1,2;3,4})",
        "=#REF!+A1",
    ];
    for (i, formula) in formulas.iter().enumerate() {
        let (row, column) = (2 + i as i32 * 3, 2 + (i as i32 % 5));
        model
            .set_user_input(0, row, column, formula.to_string())
            .unwrap();
        let precedents = model.precedents(0, row, column).unwrap();
        let (ranges, dynamic) = collected(&model, 0, row, column);
        assert_eq!(precedents.ranges, ranges, "{formula}");
        assert_eq!(
            dynamic,
            !precedents.complete || precedents.volatile,
            "{formula}"
        );
    }
}

#[test]
fn function_usage_is_english_under_other_language() {
    let mut model = Model::new_empty("model", "en", "UTC", "es").unwrap();
    let spanish = get_language("es").unwrap();
    let name = |function: Function| function.to_localized_name(spanish);
    let (sum, if_, let_, sequence, now) = (
        name(Function::Sum),
        name(Function::If),
        name(Function::Let),
        name(Function::Sequence),
        name(Function::Now),
    );
    assert_ne!(sum, "SUM");
    model
        .new_named_function(
            NamedFunctionEntry::new("Doble", "x*2")
                .parameters(vec![NamedFunctionParameter::new("x")]),
        )
        .unwrap();
    model._set("A1", "1");
    let shared = format!("={sum}(A1, {sum}(1, 2))+{if_}(A1>0, 1, 0)");
    model._set("B1", &shared);
    model._set("B2", &shared);
    model._set("B3", &format!("={let_}(f, LAMBDA(a, a*2), f(1))+Doble(A1)"));
    model._set("B4", &format!("={sequence}(2)"));
    model.add_sheet("Hoja2").unwrap();
    model.set_user_input(1, 1, 1, format!("={now}()")).unwrap();
    model.evaluate();
    // Spilled values have no formula
    assert!(matches!(
        model.workbook.worksheets[0].cell(5, 2).as_deref(),
        Some(Cell::SpillCell { .. })
    ));
    let expected: BTreeMap<String, usize> = [
        ("SUM", 4),
        ("IF", 2),
        ("LET", 1),
        ("SEQUENCE", 1),
        ("NOW", 1),
    ]
    .into_iter()
    .map(|(name, count)| (name.to_string(), count))
    .collect();
    assert_eq!(model.function_usage(), expected);
}

#[test]
fn cell_range_helpers() {
    let r = range(1, 2, 3, 4, 5);
    assert!(!r.is_cell());
    assert!(cell(0, 7, 7).is_cell());
    let at = |sheet, row, column| CellReferenceIndex { sheet, row, column };
    assert!(r.contains(at(1, 2, 3)));
    assert!(r.contains(at(1, 4, 5)));
    assert!(r.contains(at(1, 3, 4)));
    assert!(!r.contains(at(0, 3, 4)));
    assert!(!r.contains(at(1, 1, 4)));
    assert!(!r.contains(at(1, 3, 6)));
}

#[test]
fn union_and_intersection_operands_are_precedents() {
    let mut model = new_empty_model();
    assert_eq!(
        precedents_of(&mut model, "E1", "=SUM((A1:A2,C1:C2))"),
        complete(vec![range(0, 1, 1, 2, 1), range(0, 1, 3, 2, 3)])
    );
    // An intersection reads at most what both operands cover
    assert_eq!(
        precedents_of(&mut model, "E2", "=SUM(A1:C3 B2:D4)"),
        complete(vec![range(0, 1, 1, 3, 3), range(0, 2, 2, 4, 4)])
    );
}
