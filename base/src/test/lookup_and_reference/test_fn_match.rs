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
