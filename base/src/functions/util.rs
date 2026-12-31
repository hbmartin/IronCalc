#[cfg(all(target_arch = "wasm32", target_os = "unknown"))]
use regex_lite as regex;

use crate::number_format::parse_finite_number;
use crate::{
    calc_result::CalcResult,
    expressions::token::{is_english_error_string, Error},
    formatter::format::parse_date,
    locale::Locale,
    number_format::to_excel_precision,
    types::DateSystem,
};

/// If `s` looks like a date literal in the given locale, return its Excel
/// serial number as `f64`. Pure numeric strings are rejected here because the
/// numeric branch in `build_criteria` handles them already, and date parsing
/// must not shadow the simpler number path.
fn parse_date_criterion(s: &str, locale: &Locale, date_system: DateSystem) -> Option<f64> {
    let trimmed = s.trim();
    if trimmed.is_empty() || parse_finite_number(trimmed).is_some() {
        return None;
    }
    parse_date(trimmed, locale, date_system)
        .ok()
        .map(|(serial, _)| serial as f64)
}

fn error_sort_rank(e: &Error) -> u8 {
    match e {
        Error::NULL => 1,
        Error::DIV => 2,
        Error::VALUE => 3,
        Error::REF => 4,
        Error::NAME => 5,
        Error::NUM => 6,
        Error::NA => 7,
        _ => 8,
    }
}

/// Compares two strings case-insensitively using Unicode uppercasing, avoiding
/// heap allocations when both inputs are ASCII.
pub(crate) fn cmp_strings_ignore_case(a: &str, b: &str) -> std::cmp::Ordering {
    if a.is_ascii() && b.is_ascii() {
        return a
            .bytes()
            .map(|byte| byte.to_ascii_uppercase())
            .cmp(b.bytes().map(|byte| byte.to_ascii_uppercase()));
    }
    a.to_uppercase().cmp(&b.to_uppercase())
}

/// This test for exact match (modulo case).
///   * strings are not cast into bools or numbers
///   * empty cell is not cast into empty string or zero
pub(crate) fn values_are_equal(left: &CalcResult, right: &CalcResult) -> bool {
    match (left, right) {
        (CalcResult::Number(value1), CalcResult::Number(value2)) => {
            (value2 - value1).abs() < f64::EPSILON
        }
        (CalcResult::String(value1), CalcResult::String(value2)) => {
            if value1.is_ascii() && value2.is_ascii() {
                value1.eq_ignore_ascii_case(value2)
            } else {
                value1.to_uppercase() == value2.to_uppercase()
            }
        }
        (CalcResult::Boolean(value1), CalcResult::Boolean(value2)) => value1 == value2,
        (CalcResult::EmptyCell, CalcResult::EmptyCell) => true,
        // NOTE: Errors and Ranges are not covered
        (_, _) => false,
    }
}

/// Compares two numbers as Excel does, by their 15 significant digits.
///
/// Rounding goes through text, which is far slower than the comparison, and
/// lookups compare every value they search. Most pairs do not need it: rounding
/// keeps the order of two numbers and moves each by at most 5e-15 of itself
/// (plus the error of reading the digits back), so it cannot close a gap wider
/// than both moves together plus `compare_rounded_numbers`'s absolute
/// `f64::EPSILON` equality tolerance (which matters near zero and at scales
/// <= 1e-2 where 15 significant digits are finer than `f64::EPSILON`). Likewise,
/// pairs so close near zero that even the worst-case opposing rounding moves
/// cannot separate them by `f64::EPSILON` are immediately equal. Closer pairs,
/// and those that are not finite, are rounded.
fn compare_numbers(value1: f64, value2: f64) -> i32 {
    if value1 == value2 && value1.is_finite() {
        return 0;
    }
    let gap = (value2 - value1).abs();
    let rel = 1e-14 * (value1.abs() + value2.abs());
    // False if either is NaN or infinite, or if the sum overflows.
    if gap > rel + 4.0 * f64::EPSILON {
        return if value1 < value2 { -1 } else { 1 };
    }
    if gap + rel < 0.5 * f64::EPSILON {
        return 0;
    }
    compare_rounded_numbers(value1, value2)
}

fn compare_rounded_numbers(value1: f64, value2: f64) -> i32 {
    let finite = value1.is_finite() && value2.is_finite();
    let value1 = to_excel_precision(value1, 15);
    let value2 = to_excel_precision(value2, 15);
    // Finite values within a few ULPs of f64::MAX / f64::MIN round to 15-digit
    // decimals that parse back as ±infinity; treat equal rounded finite values
    // as equal rather than letting (inf - inf).abs() produce NaN.
    if (finite && value1 == value2) || (value2 - value1).abs() < f64::EPSILON {
        return 0;
    }
    if value1 < value2 {
        return -1;
    }
    1
}

// In Excel there are two ways of comparing cell values.
// The old school comparison valid in formulas like D3 < D4 or HLOOKUP,... cast empty cells into empty strings or 0
// For the new formulas like XLOOKUP or SORT an empty cell is always larger than anything else.

// ..., -2, -1, 0, 1, 2, ..., A-Z, FALSE, TRUE;
pub(crate) fn compare_values(left: &CalcResult, right: &CalcResult) -> i32 {
    match (left, right) {
        (CalcResult::Number(value1), CalcResult::Number(value2)) => {
            compare_numbers(*value1, *value2)
        }
        (CalcResult::Number(_value1), CalcResult::String(_value2)) => -1,
        (CalcResult::Number(_value1), CalcResult::Boolean(_value2)) => -1,
        (CalcResult::String(value1), CalcResult::String(value2)) => {
            match cmp_strings_ignore_case(value1, value2) {
                std::cmp::Ordering::Less => -1,
                std::cmp::Ordering::Equal => 0,
                std::cmp::Ordering::Greater => 1,
            }
        }
        (CalcResult::String(_value1), CalcResult::Boolean(_value2)) => -1,
        (CalcResult::Boolean(value1), CalcResult::Boolean(value2)) => {
            if value1 == value2 {
                return 0;
            }
            if *value1 {
                return 1;
            }
            -1
        }
        (CalcResult::EmptyCell, CalcResult::String(value2)) => {
            if value2.is_empty() {
                0
            } else {
                -1
            }
        }
        (CalcResult::String(value1), CalcResult::EmptyCell) => {
            if value1.is_empty() {
                0
            } else {
                1
            }
        }
        (CalcResult::EmptyCell, CalcResult::Number(value2)) => compare_numbers(0.0, *value2),
        (CalcResult::Number(value1), CalcResult::EmptyCell) => compare_numbers(*value1, 0.0),
        (CalcResult::EmptyCell, CalcResult::Boolean(_)) => {
            compare_values(&CalcResult::Boolean(false), right)
        }
        (CalcResult::Boolean(_), CalcResult::EmptyCell) => {
            compare_values(left, &CalcResult::Boolean(false))
        }
        (CalcResult::EmptyCell, CalcResult::EmptyCell) => 0,
        // Errors sort after everything else, ordered by Excel's canonical rank
        (CalcResult::Error { error: e1, .. }, CalcResult::Error { error: e2, .. }) => {
            let r1 = error_sort_rank(e1);
            let r2 = error_sort_rank(e2);
            if r1 < r2 {
                -1
            } else if r1 > r2 {
                1
            } else {
                0
            }
        }
        (CalcResult::Error { .. }, _) => 1,
        (_, CalcResult::Error { .. }) => -1,
        (_, _) => 1,
    }
}

/// We convert an Excel wildcard into a Rust (Perl family) regex
pub(crate) fn from_wildcard_to_regex(
    wildcard: &str,
    exact: bool,
) -> Result<regex::Regex, regex::Error> {
    // 1. Escape all
    let reg = &regex::escape(wildcard);

    // 2. We convert the escaped '?' into '.' (matches a single character)
    let reg = &reg.replace("\\?", ".");
    // 3. We convert the escaped '*' into '.*' (matches anything)
    let reg = &reg.replace("\\*", ".*");

    // 4. We send '\\~\\~' to '??' that is an unescaped regular expression, therefore cannot be in reg
    let reg = &reg.replace("\\~\\~", "??");

    // 5. If the escaped and converted '*' is preceded by '~' then it's a raw '*'
    let reg = &reg.replace("\\~.*", "\\*");
    // 6. If the escaped and converted '.' is preceded by '~' then it's a raw '?'
    let reg = &reg.replace("\\~.", "\\?");
    // '~' is used in Excel to escape any other character.
    //    So ~x goes to x (whatever x is)
    // 7. Remove all the others '\\~d' --> 'd'
    let reg = &reg.replace("\\~", "");
    // 8. Put back the '\\~\\~'  as '\\~'
    let reg = &reg.replace("??", "\\~");

    // And we have a valid Perl regex! (As Kim Kardashian said before me: "I know, right?")
    if exact {
        return regex::Regex::new(&format!("^{reg}$"));
    }
    regex::Regex::new(reg)
}

// NUMBERS ///
//*********///

// It could be either the number or a string representation of the number
// In the rest of the cases calc_result needs to be a number (cannot be the string "23", for instance)
fn result_is_equal_to_number(calc_result: &CalcResult, target: f64) -> bool {
    match calc_result {
        CalcResult::Number(f) => (f - target).abs() < f64::EPSILON,
        CalcResult::String(s) => {
            if let Some(f) = parse_finite_number(s) {
                if (f - target).abs() < f64::EPSILON {
                    return true;
                }
                return false;
            }
            false
        }
        _ => false,
    }
}

fn result_is_less_than_number(calc_result: &CalcResult, target: f64) -> bool {
    match calc_result {
        CalcResult::Number(f) => *f < target,
        _ => false,
    }
}

fn result_is_less_or_equal_than_number(calc_result: &CalcResult, target: f64) -> bool {
    match calc_result {
        CalcResult::Number(f) => *f <= target,
        _ => false,
    }
}

fn result_is_greater_than_number(calc_result: &CalcResult, target: f64) -> bool {
    match calc_result {
        CalcResult::Number(f) => *f > target,
        _ => false,
    }
}

fn result_is_greater_or_equal_than_number(calc_result: &CalcResult, target: f64) -> bool {
    match calc_result {
        CalcResult::Number(f) => *f >= target,
        _ => false,
    }
}

fn result_is_not_equal_to_number(calc_result: &CalcResult, target: f64) -> bool {
    match calc_result {
        CalcResult::Number(f) => (f - target).abs() > f64::EPSILON,
        _ => true,
    }
}

// BOOLEANS ///
//**********///

// Booleans have to be "exactly" equal
fn result_is_equal_to_bool(calc_result: &CalcResult, target: bool) -> bool {
    match calc_result {
        CalcResult::Boolean(f) => target == *f,
        _ => false,
    }
}

fn result_is_not_equal_to_bool(calc_result: &CalcResult, target: bool) -> bool {
    match calc_result {
        CalcResult::Boolean(f) => target != *f,
        _ => true,
    }
}

// STRINGS ///
//*********///

// Note that strings are case insensitive. `target` must always be lower case.

pub(crate) fn result_matches_regex(calc_result: &CalcResult, reg: &regex::Regex) -> bool {
    match calc_result {
        CalcResult::String(s) => reg.is_match(&s.to_lowercase()),
        _ => false,
    }
}

fn str_eq_lowercased(s: &str, lower_target: &str) -> bool {
    if s.is_ascii() {
        s.eq_ignore_ascii_case(lower_target)
    } else {
        s.to_lowercase() == lower_target
    }
}

fn cmp_lowercased(lower_target: &str, s: &str) -> std::cmp::Ordering {
    if lower_target.is_ascii() && s.is_ascii() {
        lower_target
            .bytes()
            .cmp(s.bytes().map(|byte| byte.to_ascii_lowercase()))
    } else {
        lower_target.cmp(&s.to_lowercase())
    }
}

/// Matches text against the whole of `pattern`, ignoring case. The wildcards are
/// `*` and `?`, and `~` escapes them. Only text matches.
///
/// Building a regex costs far more than comparing the text, so a pattern
/// without any of the three is compared directly (and without allocating at all
/// when the pattern is ASCII).
pub(crate) enum WildcardMatcher<'a> {
    PlainAscii(&'a str),
    PlainUnicode(String),
    Regex(regex::Regex),
    Invalid,
}

impl<'a> WildcardMatcher<'a> {
    pub(crate) fn new(pattern: &'a str) -> Self {
        if !pattern.contains(['*', '?', '~']) {
            if pattern.is_ascii() {
                return Self::PlainAscii(pattern);
            }
            return Self::PlainUnicode(pattern.to_lowercase());
        }
        match from_wildcard_to_regex(&pattern.to_lowercase(), true) {
            Ok(reg) => Self::Regex(reg),
            Err(_) => Self::Invalid,
        }
    }

    pub(crate) fn matches(&self, value: &CalcResult) -> bool {
        match self {
            Self::PlainAscii(pattern) => match value {
                CalcResult::String(s) if s.is_ascii() => s.eq_ignore_ascii_case(pattern),
                CalcResult::String(s) => s.to_lowercase().eq_ignore_ascii_case(pattern),
                _ => false,
            },
            Self::PlainUnicode(pattern) => match value {
                CalcResult::String(s) => str_eq_lowercased(s, pattern),
                _ => false,
            },
            Self::Regex(reg) => result_matches_regex(value, reg),
            Self::Invalid => false,
        }
    }
}

fn result_is_equal_to_string(calc_result: &CalcResult, target: &str) -> bool {
    match calc_result {
        CalcResult::String(s) => str_eq_lowercased(s, target),
        CalcResult::EmptyCell => target.is_empty(),
        _ => false,
    }
}

fn result_is_not_equal_to_string(calc_result: &CalcResult, target: &str) -> bool {
    match calc_result {
        CalcResult::String(s) => !str_eq_lowercased(s, target),
        _ => false,
    }
}

fn result_is_less_than_string(calc_result: &CalcResult, target: &str) -> bool {
    match calc_result {
        CalcResult::String(s) => cmp_lowercased(target, s) == std::cmp::Ordering::Greater,
        _ => false,
    }
}

fn result_is_less_or_equal_than_string(calc_result: &CalcResult, target: &str) -> bool {
    match calc_result {
        CalcResult::String(s) => matches!(
            cmp_lowercased(target, s),
            std::cmp::Ordering::Less | std::cmp::Ordering::Equal
        ),
        _ => false,
    }
}

fn result_is_greater_than_string(calc_result: &CalcResult, target: &str) -> bool {
    match calc_result {
        CalcResult::String(s) => cmp_lowercased(target, s) == std::cmp::Ordering::Less,
        _ => false,
    }
}

fn result_is_greater_or_equal_than_string(calc_result: &CalcResult, target: &str) -> bool {
    match calc_result {
        CalcResult::String(s) => matches!(
            cmp_lowercased(target, s),
            std::cmp::Ordering::Greater | std::cmp::Ordering::Equal
        ),
        _ => false,
    }
}

// ERRORS ///
//********///

fn result_is_equal_to_error(calc_result: &CalcResult, target: &str) -> bool {
    match calc_result {
        CalcResult::Error { error, .. } => target == error.to_string(),
        _ => false,
    }
}

fn result_is_not_equal_to_error(calc_result: &CalcResult, target: &str) -> bool {
    match calc_result {
        CalcResult::Error { error, .. } => target != error.to_string(),
        _ => true,
    }
}

// EMPTY ///
//*******///

// Note that these two are not inverse of each other.
// In particular, you can never match an empty cell.

fn result_is_not_equal_to_empty(calc_result: &CalcResult) -> bool {
    !matches!(calc_result, CalcResult::EmptyCell)
}

fn result_is_equal_to_empty(calc_result: &CalcResult) -> bool {
    match calc_result {
        CalcResult::Number(f) => (f - 0.0).abs() < f64::EPSILON,
        _ => false,
    }
}

/// This returns a function (closure) of signature fn(&CalcResult) -> bool
/// It is Boxed because it returns different closures, so the size cannot be known at compile time
/// The lifetime (a) of value has to be longer or equal to the lifetime of the returned closure
///
/// `locale` is used to recognise date literals in the criterion string (e.g.
/// "<7/31/2023" or "<31/7/2023" depending on the locale's short date format).
/// When the post-operator string is not parseable as a number, we try to parse
/// it as a date and, on success, fall back to numeric comparison against the
/// resulting Excel serial. This is what lets COUNTIF/SUMIF/AVERAGEIF (and the
/// *IFS variants) match date-serial cells with date-string criteria.
pub(crate) fn build_criteria<'a>(
    value: &'a CalcResult,
    locale: &'a Locale,
    date_system: DateSystem,
) -> Box<dyn Fn(&CalcResult) -> bool + 'a> {
    match value {
        CalcResult::String(s) => {
            if let Some(v) = s.strip_prefix("<=") {
                // TODO: I am not implementing <= ERROR or <= BOOLEAN
                if let Some(f) = parse_finite_number(v) {
                    Box::new(move |x| result_is_less_or_equal_than_number(x, f))
                } else if v.is_empty() {
                    Box::new(move |_x| false)
                } else if let Some(f) = parse_date_criterion(v, locale, date_system) {
                    Box::new(move |x| result_is_less_or_equal_than_number(x, f))
                } else {
                    let target = v.to_lowercase();
                    Box::new(move |x| result_is_less_or_equal_than_string(x, &target))
                }
            } else if let Some(v) = s.strip_prefix(">=") {
                // TODO: I am not implementing >= ERROR or >= BOOLEAN
                if let Some(f) = parse_finite_number(v) {
                    Box::new(move |x| result_is_greater_or_equal_than_number(x, f))
                } else if v.is_empty() {
                    Box::new(move |_x| false)
                } else if let Some(f) = parse_date_criterion(v, locale, date_system) {
                    Box::new(move |x| result_is_greater_or_equal_than_number(x, f))
                } else {
                    let target = v.to_lowercase();
                    Box::new(move |x| result_is_greater_or_equal_than_string(x, &target))
                }
            } else if let Some(v) = s.strip_prefix("<>") {
                if let Some(f) = parse_finite_number(v) {
                    Box::new(move |x| result_is_not_equal_to_number(x, f))
                } else if let Ok(b) = v.to_lowercase().parse::<bool>() {
                    Box::new(move |x| result_is_not_equal_to_bool(x, b))
                } else if is_english_error_string(v) {
                    Box::new(move |x| result_is_not_equal_to_error(x, v))
                } else if v.contains('*') || v.contains('?') {
                    if let Ok(reg) = from_wildcard_to_regex(&v.to_lowercase(), true) {
                        Box::new(move |x| !result_matches_regex(x, &reg))
                    } else {
                        Box::new(move |_| false)
                    }
                } else if v.is_empty() {
                    Box::new(result_is_not_equal_to_empty)
                } else if let Some(f) = parse_date_criterion(v, locale, date_system) {
                    Box::new(move |x| result_is_not_equal_to_number(x, f))
                } else {
                    let target = v.to_lowercase();
                    Box::new(move |x| result_is_not_equal_to_string(x, &target))
                }
            } else if let Some(v) = s.strip_prefix('<') {
                // TODO: I am not implementing < ERROR or < BOOLEAN
                if let Some(f) = parse_finite_number(v) {
                    Box::new(move |x| result_is_less_than_number(x, f))
                } else if v.is_empty() {
                    Box::new(move |_x| false)
                } else if let Some(f) = parse_date_criterion(v, locale, date_system) {
                    Box::new(move |x| result_is_less_than_number(x, f))
                } else {
                    let target = v.to_lowercase();
                    Box::new(move |x| result_is_less_than_string(x, &target))
                }
            } else if let Some(v) = s.strip_prefix('>') {
                // TODO: I am not implementing > ERROR or > BOOLEAN
                if let Some(f) = parse_finite_number(v) {
                    Box::new(move |x| result_is_greater_than_number(x, f))
                } else if v.is_empty() {
                    Box::new(move |_x| false)
                } else if let Some(f) = parse_date_criterion(v, locale, date_system) {
                    Box::new(move |x| result_is_greater_than_number(x, f))
                } else {
                    let target = v.to_lowercase();
                    Box::new(move |x| result_is_greater_than_string(x, &target))
                }
            } else {
                let v = if let Some(a) = s.strip_prefix('=') {
                    a
                } else {
                    s
                };
                if let Some(f) = parse_finite_number(v) {
                    Box::new(move |x| result_is_equal_to_number(x, f))
                } else if let Ok(b) = v.to_lowercase().parse::<bool>() {
                    Box::new(move |x| result_is_equal_to_bool(x, b))
                } else if is_english_error_string(v) {
                    Box::new(move |x| result_is_equal_to_error(x, v))
                } else if v.contains('*') || v.contains('?') {
                    if let Ok(reg) = from_wildcard_to_regex(&v.to_lowercase(), true) {
                        Box::new(move |x| result_matches_regex(x, &reg))
                    } else {
                        Box::new(move |_| false)
                    }
                } else if let Some(f) = parse_date_criterion(v, locale, date_system) {
                    Box::new(move |x| result_is_equal_to_number(x, f))
                } else {
                    let target = v.to_lowercase();
                    Box::new(move |x| result_is_equal_to_string(x, &target))
                }
            }
        }
        CalcResult::Number(target) => Box::new(move |x| result_is_equal_to_number(x, *target)),
        CalcResult::Boolean(b) => Box::new(move |x| result_is_equal_to_bool(x, *b)),
        CalcResult::Error { error, .. } => {
            // An error will match an error (never a string that is an error)
            Box::new(move |x| result_is_equal_to_error(x, &error.to_string()))
        }
        CalcResult::Range { left: _, right: _ } => Box::new(move |_x| false),
        CalcResult::Array(_) | CalcResult::Lambda(_) | CalcResult::Union(_) => {
            Box::new(move |_x| false)
        }
        CalcResult::EmptyCell | CalcResult::EmptyArg => Box::new(result_is_equal_to_empty),
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;

    #[test]
    fn numbers_compare_as_their_rounded_values() {
        let check = |a: f64, b: f64| {
            for (a, b) in [(a, b), (b, a), (-a, -b), (a, -b)] {
                assert_eq!(
                    compare_numbers(a, b),
                    compare_rounded_numbers(a, b),
                    "{a:e} {b:e}"
                );
            }
        };
        for (a, b) in [
            (0.0, -0.0),
            (0.0, f64::from_bits(1)),
            (0.0, f64::MIN_POSITIVE),
            (f64::MIN_POSITIVE, f64::MIN_POSITIVE * 1.5),
            (0.0, 1e-17),
            (1e-20, 2e-20),
            (0.0, f64::EPSILON),
            (0.0, 1e-300),
            (0.01, 0.01 + 2e-16),
            (0.010_000_000_000_000_05, 0.010_000_000_000_000_349),
            (0.1 + 0.2, 0.3),
            (0.999_999_999_999_999_5, 1.000_000_000_000_004_9),
            (1.000_000_000_000_004_9, 1.000_000_000_000_005),
            (1.000_000_000_000_005, 1.000_000_000_000_014_9),
            (1.0, 1.0 + 1e-14),
            (1.0, 1.0 + 1e-15),
            (123_456_789_012_345.0, 123_456_789_012_345.4),
            (123_456_789_012_345.0, 123_456_789_012_346.0),
            (f64::MAX / 2.0, (f64::MAX / 2.0) * (1.0 + 1e-14)),
            (f64::MAX / 2.0, (f64::MAX / 2.0) * (1.0 + 3e-14)),
            (1.0, f64::MAX),
            (f64::MAX, f64::INFINITY),
            (1.0, f64::INFINITY),
            (f64::INFINITY, f64::INFINITY),
            (f64::NEG_INFINITY, f64::INFINITY),
            (1.0, f64::NAN),
            (f64::NAN, f64::NAN),
        ] {
            check(a, b);
        }

        // Neighbours across the full finite exponent range, including
        // opposing-rounding midpoints near powers of ten.
        let mut state = 0x9E37_79B9_7F4A_7C15_u64;
        let mut next = || {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            state
        };
        for i in 0..20_000 {
            let exp = (next() % 615) as i32 - 307;
            let mantissa = if i % 4 == 0 {
                1.0 + 5e-15 + (next() % 200) as f64 * 1e-16
            } else {
                1.0 + (next() % 9_000_000) as f64 / 1e6
            };
            let a = mantissa * 10f64.powi(exp);
            if !a.is_finite() {
                continue;
            }
            let b1 = a * (1.0 + (next() % 400) as f64 * 1e-16);
            if b1.is_finite() {
                check(a, b1);
            }
            let b2 = a + (next() % 64) as f64 * f64::EPSILON / 4.0;
            if b2.is_finite() {
                check(a, b2);
            }
            let b3 = f64::from_bits(a.to_bits() + next() % 200);
            if b3.is_finite() {
                check(a, b3);
            }
        }
    }

    #[test]
    fn overflow_band_near_max_compares_symmetrically() {
        // Finite values within a few ULPs of f64::MAX / f64::MIN format to
        // 15 significant digits that parse back as ±infinity.
        let mut band = Vec::new();
        let mut x = f64::MAX;
        while to_excel_precision(x, 15).is_infinite() {
            band.push(x);
            x = f64::from_bits(x.to_bits() - 1);
        }
        let below = x;
        assert!(band.len() >= 2);
        for &a in &band {
            assert_eq!(compare_numbers(a, a), 0);
            assert_eq!(compare_numbers(-a, -a), 0);
            assert_eq!(compare_numbers(below, a), -1);
            assert_eq!(compare_numbers(a, below), 1);
            assert_eq!(compare_numbers(-a, -below), -1);
            assert_eq!(compare_numbers(-below, -a), 1);
            for &b in &band {
                assert_eq!(compare_numbers(a, b), 0);
                assert_eq!(compare_numbers(-a, -b), 0);
                assert_eq!(compare_numbers(a, b), compare_rounded_numbers(a, b));
                assert_eq!(compare_numbers(-a, -b), compare_rounded_numbers(-a, -b));
            }
        }
    }

    #[test]
    fn plain_text_matches_as_its_regex_does() {
        let texts = [
            "",
            " ",
            "apple",
            "APPLE",
            "Apple ",
            "apple\n",
            "pineapple",
            "a.c",
            "abc",
            "A.C",
            "(x)+[y]{2}|^$\\d",
            "x",
            "#1 & 2-3",
            "é",
            "É",
            "e\u{301}",
            "straße",
            "STRASSE",
            "STRAßE",
            "İ",
            "i\u{307}",
            "K",
            "\u{212A}",
            "s",
            "\u{017F}",
            "ΟΔΟΣ",
            "οδος",
            "οδοσ",
            "長壽",
        ];
        for pattern in texts {
            let matcher = WildcardMatcher::new(pattern);
            let reg = from_wildcard_to_regex(&pattern.to_lowercase(), true).unwrap();
            for text in texts {
                let value = CalcResult::String(text.to_string());
                assert_eq!(
                    matcher.matches(&value),
                    result_matches_regex(&value, &reg),
                    "{pattern:?} {text:?}"
                );
            }
            for value in [
                CalcResult::EmptyCell,
                CalcResult::Number(1.0),
                CalcResult::Boolean(true),
            ] {
                assert!(!matcher.matches(&value), "{pattern:?}");
            }
        }
    }

    #[test]
    fn wildcards_and_escapes_still_match() {
        let matches = |pattern: &str, text: &str| {
            WildcardMatcher::new(pattern).matches(&CalcResult::String(text.into()))
        };
        assert!(matches("a*e", "APPLE"));
        assert!(!matches("a*e", "apples"));
        assert!(matches("b?t", "Bat"));
        assert!(!matches("b?t", "boat"));
        assert!(matches("a~*", "A*"));
        assert!(!matches("a~*", "ab"));
        assert!(matches("a~?", "A?"));
        assert!(!matches("a~?", "ab"));
        assert!(matches("a~~b", "a~b"));
        assert!(matches("a~b", "ab"));
        assert!(!matches("a~b", "a~b"));
        assert!(matches("abc~", "abc"));
        assert!(!matches("abc~", "abc~"));
        assert!(matches("caf*", "CAFÉ"));
        assert!(matches("caf?", "CAFÉ"));
    }

    #[test]
    fn string_comparisons_match_unicode_case_folding() {
        let texts = [
            "", "a", "A", "apple", "APPLE", "banana", "é", "É", "straße", "STRASSE", "K",
            "\u{212A}", "s", "\u{017F}", "ΟΔΟΣ", "οδος", "οδοσ", "長壽",
        ];
        for a in texts {
            let a_res = CalcResult::String(a.to_string());
            let expected_empty = "".cmp(&a.to_uppercase());
            let empty_cmp = compare_values(&CalcResult::EmptyCell, &a_res);
            assert_eq!(empty_cmp.cmp(&0), expected_empty, "empty vs {a:?}");
            assert_eq!(
                compare_values(&a_res, &CalcResult::EmptyCell).cmp(&0),
                expected_empty.reverse(),
                "{a:?} vs empty"
            );

            let lower_a = a.to_lowercase();
            for b in texts {
                let b_res = CalcResult::String(b.to_string());
                let expected_ord = a.to_uppercase().cmp(&b.to_uppercase());
                assert_eq!(cmp_strings_ignore_case(a, b), expected_ord, "{a:?} {b:?}");
                assert_eq!(
                    compare_values(&a_res, &b_res).cmp(&0),
                    expected_ord,
                    "{a:?} {b:?}"
                );
                assert_eq!(a_res.cmp(&b_res), expected_ord, "{a:?} {b:?}");
                assert_eq!(
                    values_are_equal(&a_res, &b_res),
                    expected_ord == std::cmp::Ordering::Equal,
                    "{a:?} {b:?}"
                );
                assert_eq!(
                    str_eq_lowercased(b, &lower_a),
                    b.to_lowercase() == lower_a,
                    "{a:?} {b:?}"
                );
                assert_eq!(
                    cmp_lowercased(&lower_a, b),
                    lower_a.cmp(&b.to_lowercase()),
                    "{a:?} {b:?}"
                );
            }
        }
    }
}
