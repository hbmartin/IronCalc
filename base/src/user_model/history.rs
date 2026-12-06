use std::collections::HashMap;

use bitcode::{Decode, Encode};

use crate::{
    actions::DisplacedFormula,
    cf_types::CfRule,
    model::NamedFunctionEntry,
    types::{
        Cell, Col, Color, DateSystem, FocusOnOpen, IterativeCalculation, Link, MergedCell,
        NamedFunction, Row, SheetState, Style, StyleIncludes, Theme, Worksheet,
    },
};

#[derive(Clone, Encode, Decode)]
pub(crate) struct RowData {
    pub(crate) row: Option<Row>,
    pub(crate) data: HashMap<i32, Cell>,
}

#[derive(Clone, Encode, Decode)]
pub(crate) struct ColumnData {
    pub(crate) column: Option<Col>,
    pub(crate) data: HashMap<i32, Cell>,
}

#[derive(Clone, Encode, Decode)]
pub(crate) struct CseMove {
    pub(super) source_clear: usize,
    pub(super) target_clear: usize,
    pub(super) destination_write: usize,
    pub(super) destination_formula: String,
}

#[derive(Clone, Default, Encode, Decode)]
pub(crate) struct CseReplayMetadata {
    pub(super) formulas: Vec<(u32, i32, String)>,
    pub(super) strings: Vec<(i32, String)>,
    pub(super) moves: Vec<CseMove>,
}

#[derive(Clone, Encode, Decode)]
pub(crate) enum MergeEditOrigin {
    CsvPaste,
    Autofill,
}

#[derive(Clone, Encode, Decode)]
pub(crate) enum Diff {
    // Cell diffs
    SetCellValue {
        sheet: u32,
        row: i32,
        column: i32,
        new_value: String,
        old_value: Box<Option<Cell>>,
    },
    SetArrayValue {
        sheet: u32,
        row: i32,
        column: i32,
        width: i32,
        height: i32,
        new_value: String,
        old_values: Vec<Vec<Option<Cell>>>,
    },
    RangeClearContents {
        sheet: u32,
        row: i32,
        column: i32,
        width: i32,
        height: i32,
        old_value: Vec<Vec<Option<Cell>>>,
    },
    RangeClearAll {
        sheet: u32,
        row: i32,
        column: i32,
        width: i32,
        height: i32,
        old_value: Vec<Vec<Option<Cell>>>,
        old_style: Vec<Vec<Style>>,
    },
    CellClearFormatting {
        sheet: u32,
        row: i32,
        column: i32,
        old_style: Box<Option<Style>>,
    },
    SetCellStyle {
        sheet: u32,
        row: i32,
        column: i32,
        old_value: Box<Option<Style>>,
        new_value: Box<Style>,
    },
    // Unlike `SetCellStyle`, applying a named style is recorded by name so that
    // redo re-links the cell to the style instead of copying its formatting.
    ApplyNamedStyle {
        sheet: u32,
        row: i32,
        column: i32,
        old_value: Box<Option<Style>>,
        name: String,
    },
    // Column and Row diffs
    SetColumnWidth {
        sheet: u32,
        column: i32,
        new_value: f64,
        old_value: f64,
    },
    SetColumnHidden {
        sheet: u32,
        column: i32,
        new_value: bool,
        old_value: bool,
    },
    SetRowHeight {
        sheet: u32,
        row: i32,
        new_value: f64,
        old_value: f64,
    },
    SetRowHidden {
        sheet: u32,
        row: i32,
        new_value: bool,
        old_value: bool,
    },
    SetColumnStyle {
        sheet: u32,
        column: i32,
        old_value: Box<Option<Style>>,
        new_value: Box<Style>,
    },
    SetRowStyle {
        sheet: u32,
        row: i32,
        old_value: Box<Option<Style>>,
        new_value: Box<Style>,
    },
    DeleteColumnStyle {
        sheet: u32,
        column: i32,
        old_value: Box<Option<Style>>,
    },
    DeleteRowStyle {
        sheet: u32,
        row: i32,
        old_value: Box<Option<Style>>,
    },
    InsertRows {
        sheet: u32,
        row: i32,
        count: i32,
    },
    DeleteRows {
        sheet: u32,
        row: i32,
        count: i32,
        old_data: Vec<RowData>,
        /// Formulas elsewhere in the workbook that the delete rewrote
        old_formulas: Vec<DisplacedFormula>,
    },
    InsertColumns {
        sheet: u32,
        column: i32,
        count: i32,
    },
    DeleteColumns {
        sheet: u32,
        column: i32,
        count: i32,
        old_data: Vec<ColumnData>,
        /// Formulas elsewhere in the workbook that the delete rewrote
        old_formulas: Vec<DisplacedFormula>,
    },
    DeleteSheet {
        sheet: u32,
        old_data: Box<Worksheet>,
        /// The named functions local to the sheet, deleted with it
        named_functions: Vec<NamedFunction>,
    },
    SetFrozenRowsCount {
        sheet: u32,
        new_value: i32,
        old_value: i32,
    },
    SetFrozenColumnsCount {
        sheet: u32,
        new_value: i32,
        old_value: i32,
    },
    NewSheet {
        index: u32,
        name: String,
    },
    DuplicateSheet {
        /// Index of the sheet that was duplicated.
        source_index: u32,
        /// Index of the resulting copy (always `source_index + 1`).
        new_index: u32,
    },
    RenameSheet {
        index: u32,
        old_value: String,
        new_value: String,
    },
    MoveSheet {
        /// Index of the worksheet before the move.
        sheet_index: u32,
        /// Index the worksheet was moved to.
        new_index: u32,
    },
    SetSheetColor {
        index: u32,
        old_value: Color,
        new_value: Color,
    },
    SetSheetState {
        index: u32,
        old_value: SheetState,
        new_value: SheetState,
    },
    SetShowGridLines {
        sheet: u32,
        old_value: bool,
        new_value: bool,
    },
    SetTheme {
        old_value: Box<Theme>,
        new_value: Box<Theme>,
    },
    CreateDefinedName {
        name: String,
        scope: Option<u32>,
        value: String,
        hidden: bool,
        comment: String,
    },
    DeleteDefinedName {
        name: String,
        scope: Option<u32>,
        old_value: String,
        old_hidden: bool,
        old_comment: String,
    },
    /// A named function, with its body in the internal (English) form
    CreateNamedFunction {
        function: Box<NamedFunctionEntry>,
    },
    DeleteNamedFunction {
        function: Box<NamedFunctionEntry>,
    },
    UpdateNamedFunction {
        old: Box<NamedFunctionEntry>,
        new: Box<NamedFunctionEntry>,
    },
    UpdateDefinedName {
        name: String,
        scope: Option<u32>,
        old_formula: String,
        old_hidden: bool,
        old_comment: String,
        new_name: String,
        new_scope: Option<u32>,
        new_formula: String,
        new_hidden: bool,
        new_comment: String,
    },
    MoveColumns {
        sheet: u32,
        column: i32,
        column_count: i32,
        delta: i32,
    },
    MoveRows {
        sheet: u32,
        row: i32,
        row_count: i32,
        delta: i32,
    },
    SetLocale {
        old_value: String,
        new_value: String,
    },
    SetWorkbookName {
        old_value: String,
        new_value: String,
    },
    SetTimezone {
        old_value: String,
        new_value: String,
    },
    SetFocusOnOpen {
        old_value: Option<FocusOnOpen>,
        new_value: Option<FocusOnOpen>,
    },
    SetDateSystem {
        old_value: DateSystem,
        new_value: DateSystem,
    },
    // Named style diffs
    CreateNamedStyle {
        name: String,
        style: Box<Style>,
        includes: StyleIncludes,
    },
    DeleteNamedStyle {
        name: String,
        old_xf_id: i32,
    },
    UpdateNamedStyle {
        name: String,
        new_name: String,
        old_style: Box<Style>,
        new_style: Box<Style>,
        old_includes: StyleIncludes,
        new_includes: StyleIncludes,
    },
    // Conditional formatting diffs
    AddConditionalFormatting {
        sheet: u32,
        range: String,
        rule: Box<CfRule>,
        priority: u32,
    },
    DeleteConditionalFormatting {
        sheet: u32,
        index: u32,
        old_range: String,
        old_rule: Box<CfRule>,
        old_priority: u32,
    },
    UpdateConditionalFormatting {
        sheet: u32,
        index: u32,
        old_range: String,
        old_rule: Box<CfRule>,
        old_priority: u32,
        new_range: String,
        new_rule: Box<CfRule>,
    },
    /// Sets (`new_value` is `Some`) or deletes (`new_value` is `None`) the link
    /// attached to a cell. `old_value` is the link previously in the cell if any.
    SetCellLink {
        sheet: u32,
        row: i32,
        column: i32,
        old_value: Box<Option<Link>>,
        new_value: Box<Option<Link>>,
    },
    /// Swaps the priorities of the two CF rules at `index_a` and `index_b`.
    /// `priority_a`/`priority_b` are their priorities *before* the swap.
    SwapConditionalFormattingPriority {
        sheet: u32,
        index_a: u32,
        index_b: u32,
        priority_a: u32,
        priority_b: u32,
    },
    /// Records the before and after merge lists. Replay applies their delta.
    /// Structural actions (insert,
    /// delete or move of rows and columns) displace merged ranges on their own
    /// when they are replayed, but their undo cannot always reconstruct the
    /// original ranges; those actions push this diff with
    /// `old_value == new_value` (a no-op on apply) so that undo restores the
    /// exact previous list.
    SetMergedCells {
        sheet: u32,
        old_value: Vec<MergedCell>,
        new_value: Vec<MergedCell>,
    },
    // Append new variants: bitcode uses declaration-order discriminants.
    SetIterativeCalculation {
        old_value: IterativeCalculation,
        new_value: IterativeCalculation,
    },
    CseReplay(Box<CseReplayMetadata>),
    MergeEditOrigin(MergeEditOrigin),
}

impl Diff {
    pub(super) fn map_old_cells(&mut self, mut map: impl FnMut(u32, i32, i32, &mut Cell)) {
        match self {
            Self::SetCellValue {
                sheet,
                row,
                column,
                old_value,
                ..
            } => {
                if let Some(cell) = old_value.as_mut() {
                    map(*sheet, *row, *column, cell);
                }
            }
            Self::SetArrayValue {
                sheet,
                row,
                column,
                old_values,
                ..
            }
            | Self::RangeClearContents {
                sheet,
                row,
                column,
                old_value: old_values,
                ..
            }
            | Self::RangeClearAll {
                sheet,
                row,
                column,
                old_value: old_values,
                ..
            } => {
                for (r, cells) in old_values.iter_mut().enumerate() {
                    for (c, cell) in cells.iter_mut().enumerate() {
                        if let Some(cell) = cell {
                            map(*sheet, *row + r as i32, *column + c as i32, cell);
                        }
                    }
                }
            }
            _ => {}
        }
    }

    pub(super) fn visit_old_cells(&self, mut visit: impl FnMut(u32, i32, i32, &Cell)) {
        match self {
            Self::SetCellValue {
                sheet,
                row,
                column,
                old_value,
                ..
            } => {
                if let Some(cell) = old_value.as_ref() {
                    visit(*sheet, *row, *column, cell);
                }
            }
            Self::SetArrayValue {
                sheet,
                row,
                column,
                old_values,
                ..
            }
            | Self::RangeClearContents {
                sheet,
                row,
                column,
                old_value: old_values,
                ..
            }
            | Self::RangeClearAll {
                sheet,
                row,
                column,
                old_value: old_values,
                ..
            } => {
                for (r, cells) in old_values.iter().enumerate() {
                    for (c, cell) in cells.iter().enumerate() {
                        if let Some(cell) = cell {
                            visit(*sheet, *row + r as i32, *column + c as i32, cell);
                        }
                    }
                }
            }
            _ => {}
        }
    }
}

pub(crate) type DiffList = Vec<Diff>;

#[derive(Clone)]
pub(crate) struct HistoryEntry {
    pub(crate) diffs: DiffList,
    pub(crate) display: std::sync::Arc<crate::display::DisplayDelta>,
}

#[derive(Clone, Default)]
pub(crate) struct History {
    pub(crate) undo_stack: Vec<HistoryEntry>,
    pub(crate) redo_stack: Vec<HistoryEntry>,
    pub(super) revision: u64,
}

impl History {
    pub fn push(&mut self, diff_list: DiffList) {
        self.revision += 1;
        self.undo_stack.push(HistoryEntry {
            diffs: diff_list,
            display: Default::default(),
        });
        self.redo_stack = vec![];
    }

    pub fn peek(&self, direction: &DiffType) -> Option<&HistoryEntry> {
        match direction {
            DiffType::Undo => self.undo_stack.last(),
            DiffType::Redo => self.redo_stack.last(),
        }
    }

    /// Drop a blocked entry. A skipped undo stays applied, so older undo
    /// entries remain valid; later redo entries were recorded on top of a
    /// skipped redo, so they are dropped with it, as after a new edit.
    pub fn discard_top(&mut self, direction: &DiffType) {
        match direction {
            DiffType::Undo => {
                self.undo_stack.pop();
            }
            DiffType::Redo => self.redo_stack.clear(),
        }
        self.revision += 1;
    }

    pub fn move_entry(&mut self, direction: &DiffType) -> Option<HistoryEntry> {
        let (from, to) = match direction {
            DiffType::Undo => (&mut self.undo_stack, &mut self.redo_stack),
            DiffType::Redo => (&mut self.redo_stack, &mut self.undo_stack),
        };
        let entry = from.pop()?;
        self.revision += 1;
        to.push(entry.clone());
        Some(entry)
    }
}

#[derive(Clone, PartialEq, Eq, Encode, Decode)]
pub enum DiffType {
    Undo,
    Redo,
}

#[derive(Clone, Encode, Decode)]
pub struct QueueDiffs {
    pub r#type: DiffType,
    pub list: DiffList,
}

#[cfg(test)]
mod wire_tests {
    use super::*;

    #[test]
    fn pre_iteration_variant_discriminants_are_stable() {
        // These positions are from upstream 3289535d, before iterative settings
        // were added. In particular, style/CF/link/merge variants must not move.
        let variants = [
            (
                15,
                Diff::InsertRows {
                    sheet: 0,
                    row: 1,
                    count: 1,
                },
            ),
            (
                40,
                Diff::SetTimezone {
                    old_value: "UTC".into(),
                    new_value: "UTC".into(),
                },
            ),
            (
                44,
                Diff::DeleteNamedStyle {
                    name: "x".into(),
                    old_xf_id: 0,
                },
            ),
            (
                49,
                Diff::SetCellLink {
                    sheet: 0,
                    row: 1,
                    column: 1,
                    old_value: Box::new(None),
                    new_value: Box::new(None),
                },
            ),
            (
                50,
                Diff::SwapConditionalFormattingPriority {
                    sheet: 0,
                    index_a: 0,
                    index_b: 1,
                    priority_a: 1,
                    priority_b: 2,
                },
            ),
            (
                51,
                Diff::SetMergedCells {
                    sheet: 0,
                    old_value: vec![],
                    new_value: vec![],
                },
            ),
            (
                52,
                Diff::SetIterativeCalculation {
                    old_value: IterativeCalculation::default(),
                    new_value: IterativeCalculation::default(),
                },
            ),
            (53, Diff::CseReplay(Box::default())),
        ];
        for (discriminant, variant) in variants {
            let bytes = bitcode::encode(&variant);
            assert_eq!(bytes[0], discriminant);
            assert!(bitcode::decode::<Diff>(&bytes).is_ok());
        }
        // A complete pre-iteration payload, not generated by this enum.
        let merged = [51, 4, 0, 0, 0];
        assert_eq!(
            bitcode::encode(&Diff::SetMergedCells {
                sheet: 0,
                old_value: vec![],
                new_value: vec![]
            }),
            merged
        );
        assert!(matches!(
            bitcode::decode::<Diff>(&merged),
            Ok(Diff::SetMergedCells { sheet: 0, .. })
        ));
    }
}
