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
    language::{get_default_language, Language},
    locale::{get_default_locale, Locale},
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

    pub(in crate::user_model) fn finish(self, model: &Model<'a>) -> ReplayFormulaRename<'a> {
        let changes = self
            .worksheets
            .into_iter()
            .zip(&model.workbook.worksheets)
            .map(|((old_name, before), ws)| RenameSheet {
                old_name,
                new_name: ws.get_name(),
                formulas: before
                    .into_iter()
                    .zip(&ws.shared_formulas)
                    .filter(|(old, new)| old != *new)
                    .map(|(old, new)| (old, new.clone()))
                    .collect(),
            })
            .collect();
        let mut internal = model.parser.clone();
        internal.set_locale(get_default_locale());
        internal.set_language(get_default_language());
        internal.set_lexer_mode(LexerMode::R1C1);
        ReplayFormulaRename {
            before: self.parser,
            internal,
            changes,
            locale: model.locale,
            language: model.language,
        }
    }
}

struct RenameSheet {
    old_name: String,
    new_name: String,
    formulas: HashMap<String, String>,
}

pub(in crate::user_model) struct ReplayFormulaRename<'a> {
    before: Parser<'a>,
    internal: Parser<'a>,
    changes: Vec<RenameSheet>,
    locale: &'a Locale,
    language: &'a Language,
}

impl ReplayFormulaRename<'_> {
    pub(in crate::user_model) fn rewrite<'b>(
        &mut self,
        lists: impl Iterator<Item = &'b mut Vec<Diff>>,
    ) {
        if self.changes.iter().all(|sheet| sheet.formulas.is_empty()) {
            return;
        }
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
                            replace(&self.changes, *sheet, text);
                        }
                        for movement in &mut data.moves {
                            if let Some(Some(sheet)) = destinations.get(movement.destination_write)
                            {
                                replace(&self.changes, *sheet, &mut movement.destination_formula);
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
                        if !new_value.starts_with(['=', '+', '-']) {
                            continue;
                        }
                        let Some(sheet) = self.changes.get(*sheet as usize) else {
                            continue;
                        };
                        if sheet.formulas.is_empty() {
                            continue;
                        }
                        let formula = new_value.strip_prefix('=').unwrap_or(new_value);
                        let mut context = CellReferenceRC {
                            sheet: sheet.old_name.clone(),
                            row: *row,
                            column: *column,
                        };
                        let mut node = self.before.parse(formula, &context);
                        if matches!(node, Node::ParseErrorKind { .. }) {
                            node = self.before.parse(&format!("{formula})"), &context);
                        }
                        let key = to_rc_format(&node);
                        let Some(rewritten) = sheet.formulas.get(&key) else {
                            continue;
                        };
                        context.sheet.clone_from(&sheet.new_name);
                        let node = self.internal.parse(rewritten, &context);
                        let localized =
                            to_localized_string(&node, &context, self.locale, self.language);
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

fn replace(changes: &[RenameSheet], sheet: u32, text: &mut String) {
    if let Some(rewritten) = changes
        .get(sheet as usize)
        .and_then(|entry| entry.formulas.get(text.as_str()))
    {
        text.clone_from(rewritten);
    }
}
