#![allow(clippy::unwrap_used)]

use crate::test::util::new_empty_model;

#[test]
fn test_match_array_row_vector() {
    let mut model = new_empty_model();
    model._set("A1", "=MATCH(69,{24,43.5,52.8,69,269,387,770},0)");
    model.evaluate();
    assert_eq!(model._get_text("A1"), "4");
}

#[test]
fn test_match_array_column_vector() {
    let mut model = new_empty_model();
    model._set("A1", "=MATCH(52.8,{24;43.5;52.8;69;269;387;770},0)");
    model.evaluate();
    assert_eq!(model._get_text("A1"), "3");
}

#[test]
fn test_match_array_exact_string() {
    let mut model = new_empty_model();
    model._set("A1", r#"=MATCH("banana",{"apple","banana","cherry"},0)"#);
    model.evaluate();
    assert_eq!(model._get_text("A1"), "2");
}

#[test]
fn test_match_array_not_found() {
    let mut model = new_empty_model();
    model._set("A1", "=MATCH(100,{24,43.5,52.8,69},0)");
    model.evaluate();
    assert_eq!(model._get_text("A1"), "#N/A");
}

#[test]
fn test_match_array_ascending_default() {
    let mut model = new_empty_model();
    // match_type 1 (default): largest value <= target in an ascending array
    model._set("A1", "=MATCH(70,{24,43.5,52.8,69,269,387,770})");
    model.evaluate();
    assert_eq!(model._get_text("A1"), "4");
}

#[test]
fn test_match_array_descending() {
    let mut model = new_empty_model();
    // match_type -1: smallest value >= target in a descending array.
    // Values >= 70 are 770, 387, 269; the smallest of those is 269 at position 3.
    model._set("A1", "=MATCH(70,{770,387,269,69,52.8,43.5,24},-1)");
    model.evaluate();
    assert_eq!(model._get_text("A1"), "3");
}

#[test]
fn test_match_array_wildcard() {
    let mut model = new_empty_model();
    model._set("A1", r#"=MATCH("ban*",{"apple","banana","cherry"},0)"#);
    model.evaluate();
    assert_eq!(model._get_text("A1"), "2");
}

#[test]
fn test_match_array_not_a_vector() {
    let mut model = new_empty_model();
    model._set("A1", "=MATCH(1,{1,2;3,4},0)");
    model.evaluate();
    assert_eq!(model._get_text("A1"), "#ERROR!");
}

#[test]
fn exact_text_lookups_take_regex_characters_literally() {
    let mut model = new_empty_model();
    for (cell, value) in [
        ("A1", "abc"),
        ("B1", "A.C"),
        ("C1", "a*c"),
        ("A2", "1"),
        ("B2", "2"),
        ("C2", "3"),
    ] {
        model._set(cell, value);
    }
    // "a.c" is plain text, "a~*c" escapes its wildcard and "a*c" uses it.
    for (row, text, expected) in [(4, "a.c", "2"), (5, "a~*c", "3"), (6, "a*c", "1")] {
        for (column, formula) in [
            ("A", format!(r#"=MATCH("{text}",A1:C1,0)"#)),
            ("B", format!(r#"=HLOOKUP("{text}",A1:C2,2,FALSE)"#)),
            (
                "C",
                format!(r#"=VLOOKUP("{text}",TRANSPOSE(A1:C2),2,FALSE)"#),
            ),
            ("D", format!(r#"=XMATCH("{text}",A1:C1,2)"#)),
            ("E", format!(r#"=XLOOKUP("{text}",A1:C1,A2:C2,"none",2)"#)),
        ] {
            model._set(&format!("{column}{row}"), &formula);
        }
        model.evaluate();
        for column in ["A", "B", "C", "D", "E"] {
            let cell = format!("{column}{row}");
            assert_eq!(model._get_text(&cell), expected, "{cell} {text}");
        }
    }
}

#[test]
fn numeric_near_ties_match_across_lookups() {
    let mut model = new_empty_model();
    for (cell, value) in [
        ("A1", "0.3"),
        ("B1", "1"),
        ("C1", "10"),
        ("A2", "100"),
        ("B2", "200"),
        ("C2", "300"),
        ("G1", "0.3"),
        ("H1", "100"),
        ("G2", "1"),
        ("H2", "200"),
        ("G3", "10"),
        ("H3", "300"),
    ] {
        model._set(cell, value);
    }

    // 0.1 + 0.2 matches 0.3 at 15 significant digits; 1 + 1e-15 matches 1,
    // while 1 + 1e-14 does not match 1 in exact lookup.
    model._set("A4", "=HLOOKUP(0.1+0.2,A1:C2,2,FALSE)");
    model._set("B4", "=VLOOKUP(0.1+0.2,G1:H3,2,FALSE)");
    model._set("C4", "=MATCH(0.1+0.2,A1:C1,1)");
    model._set("D4", "=XMATCH(0.1+0.2,A1:C1,0)");
    model._set("E4", r#"=XLOOKUP(0.1+0.2,A1:C1,A2:C2,"none",0)"#);

    model._set("A5", "=HLOOKUP(1+1E-15,A1:C2,2,FALSE)");
    model._set("B5", "=VLOOKUP(1+1E-15,G1:H3,2,FALSE)");
    model._set("C5", "=MATCH(1+1E-15,A1:C1,1)");
    model._set("D5", "=XMATCH(1+1E-15,A1:C1,0)");
    model._set("E5", r#"=XLOOKUP(1+1E-15,A1:C1,A2:C2,"none",0)"#);

    model._set("A6", "=HLOOKUP(1+1E-14,A1:C2,2,FALSE)");
    model._set("B6", "=VLOOKUP(1+1E-14,G1:H3,2,FALSE)");
    model._set("C6", "=XMATCH(1+1E-14,A1:C1,0)");
    model._set("D6", r#"=XLOOKUP(1+1E-14,A1:C1,A2:C2,"none",0)"#);

    model.evaluate();

    assert_eq!(model._get_text("A4"), "100");
    assert_eq!(model._get_text("B4"), "100");
    assert_eq!(model._get_text("C4"), "1");
    assert_eq!(model._get_text("D4"), "1");
    assert_eq!(model._get_text("E4"), "100");

    assert_eq!(model._get_text("A5"), "200");
    assert_eq!(model._get_text("B5"), "200");
    assert_eq!(model._get_text("C5"), "2");
    assert_eq!(model._get_text("D5"), "2");
    assert_eq!(model._get_text("E5"), "200");

    assert_eq!(model._get_text("A6"), "#N/A");
    assert_eq!(model._get_text("B6"), "#N/A");
    assert_eq!(model._get_text("C6"), "#N/A");
    assert_eq!(model._get_text("D6"), "none");
}
