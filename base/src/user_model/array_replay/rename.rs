use std::collections::HashMap;

use crate::{
    expressions::{
        lexer::LexerMode,
        parser::{
            stringify::{to_localized_string, to_rc_format},
            Node, Parser,
        },
        types::CellReferenceRC,
    },
    language::get_default_language,
    locale::get_default_locale,
    Model,
};

use crate::user_model::history::Diff;

pub(in crate::user_model) fn has_formula_writes(diffs: &[Diff]) -> bool {
    diffs.iter().any(|diff| match diff {
        Diff::SetCellValue { new_value, .. } | Diff::SetArrayValue { new_value, .. } => {
            new_value.starts_with(['=', '+', '-'])
        }
        Diff::CseReplay(_) => true,
        _ => false,
    })
}

/// A rename rewrites shared formula slots in place. Capture the old namespace
/// so those same, scope-checked rewrites can be applied to history and diffs.
pub(in crate::user_model) struct FormulaRename<'a> {
    parser: Parser<'a>,
    worksheets: Vec<(String, Vec<String>)>,
}

impl<'a> FormulaRename<'a> {
    pub(in crate::user_model) fn capture(model: &Model<'a>) -> Self {
        Self {
            parser: model.parser.clone(),
            worksheets: model
                .workbook
                .worksheets
                .iter()
                .map(|ws| (ws.get_name(), ws.shared_formulas.clone()))
                .collect(),
        }
    }

    pub(in crate::user_model) fn rewrite<'b>(
        &mut self,
        model: &Model<'a>,
        lists: impl Iterator<Item = &'b mut Vec<Diff>>,
    ) {
        let changes: Vec<HashMap<&str, &str>> = self
            .worksheets
            .iter()
            .zip(&model.workbook.worksheets)
            .map(|((_, before), after)| {
                before
                    .iter()
                    .zip(&after.shared_formulas)
                    .filter(|(old, new)| old != new)
                    .map(|(old, new)| (old.as_str(), new.as_str()))
                    .collect()
            })
            .collect();
        if changes.iter().all(HashMap::is_empty) {
            return;
        }
        let mut internal = model.parser.clone();
        internal.set_locale(get_default_locale());
        internal.set_language(get_default_language());
        internal.set_lexer_mode(LexerMode::R1C1);
        for diffs in lists {
            let destinations: Vec<_> = if matches!(diffs.last(), Some(Diff::CseReplay(data)) if !data.moves.is_empty())
            {
                diffs
                    .iter()
                    .map(|diff| match diff {
                        Diff::SetArrayValue { sheet, .. } => Some(*sheet),
                        _ => None,
                    })
                    .collect()
            } else {
                Vec::new()
            };
            for diff in diffs {
                match diff {
                    Diff::CseReplay(data) => {
                        for (sheet, _, text) in &mut data.formulas {
                            replace(&changes, *sheet, text);
                        }
                        for movement in &mut data.moves {
                            if let Some(Some(sheet)) = destinations.get(movement.destination_write)
                            {
                                replace(&changes, *sheet, &mut movement.destination_formula);
                            }
                        }
                    }
                    Diff::SetArrayValue {
                        sheet,
                        row,
                        column,
                        new_value,
                        ..
                    }
                    | Diff::SetCellValue {
                        sheet,
                        row,
                        column,
                        new_value,
                        ..
                    } => {
                        let Some(formula) = model.formula_without_prefix(new_value) else {
                            continue;
                        };
                        let Some((name, _)) = self.worksheets.get(*sheet as usize) else {
                            continue;
                        };
                        let map = &changes[*sheet as usize];
                        if map.is_empty() {
                            continue;
                        }
                        let mut context = CellReferenceRC {
                            sheet: name.clone(),
                            row: *row,
                            column: *column,
                        };
                        let mut node = self.parser.parse(formula, &context);
                        if matches!(node, Node::ParseErrorKind { .. }) {
                            node = self.parser.parse(&format!("{formula})"), &context);
                        }
                        let key = to_rc_format(&node);
                        let Some(rewritten) = map.get(key.as_str()) else {
                            continue;
                        };
                        context.sheet = model.workbook.worksheets[*sheet as usize].get_name();
                        let node = internal.parse(rewritten, &context);
                        let localized =
                            to_localized_string(&node, &context, model.locale, model.language);
                        *new_value = if new_value.starts_with('=') {
                            format!("={localized}")
                        } else if localized.starts_with(['+', '-']) {
                            localized
                        } else {
                            format!("+{localized}")
                        };
                    }
                    _ => {}
                }
            }
        }
    }
}

fn replace(changes: &[HashMap<&str, &str>], sheet: u32, text: &mut String) {
    if let Some(rewritten) = changes
        .get(sheet as usize)
        .and_then(|map| map.get(text.as_str()))
    {
        *text = rewritten.to_string();
    }
}
