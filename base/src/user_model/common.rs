#![deny(missing_docs)]

use std::borrow::Cow;
use std::{collections::HashMap, fmt::Debug};

use serde::{Deserialize, Serialize};

use crate::{
    cf_types::ExtendedStyle,
    constants::{LAST_COLUMN, LAST_ROW},
    expressions::{
        parser::CompletionContext,
        types::Area,
        utils::{is_valid_column_number, is_valid_row},
    },
    model::{DefinedNameEntry, FmtSettings, Model, NamedFunctionCheck, NamedFunctionEntry},
    range_anchors::RangeAnchorPosition,
    types::{
        Alignment, ArrayKind, BorderItem, Cell, CellType, Col, Color, DateSystem, FontScheme,
        HorizontalAlignment, IterativeCalculation, MergedCell, SheetProperties, SheetState, Style,
        Theme, VerticalAlignment,
    },
};

use crate::user_model::history::{
    ColumnData, Diff, DiffList, DiffType, History, HistoryEntry, QueueDiffs, RowData,
};

use super::array_replay::{
    rename::{has_formula_writes, FormulaRename, ReplayFormulaRename},
    stage_merge_replay, ArrayReplay, AUTOFILL_CONFLICT, CLIPBOARD_CONFLICT, MERGE_RESTORE_CONFLICT,
    MERGE_RESYNC,
};
use super::border_utils::is_max_border;
use super::ui::WorkbookView;

/// Whether an external replay failure can be retried with the same packet.
#[derive(Debug, PartialEq, Eq)]
pub enum ExternalReplayError {
    /// A conflict rolled back atomically. The packet can be retried after resolving it.
    RetryableConflict(String),
    /// Retry is unsafe or requires collaboration state that is unavailable locally.
    ResyncRequired(String),
}

impl std::fmt::Display for ExternalReplayError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::RetryableConflict(message) | Self::ResyncRequired(message) => {
                f.write_str(message)
            }
        }
    }
}

impl std::error::Error for ExternalReplayError {}

/// The conflict that blocks a local history entry which can be skipped.
///
/// Each one is detected before replay changes the model.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HistoryConflict {
    /// A peer array covers a merge, and the values behind it were never saved.
    /// Resync to recover the missing values if they are available. Clearing
    /// the array can unblock a retry if it is safe to discard the array.
    MergeResync,
    /// A merge cannot restore the saved cells behind an array over an intervening edit.
    MergeRestore,
    /// A merge-changing autofill overlaps a conflicting edit.
    Autofill,
    /// A merge-changing paste is blocked by a conflicting edit.
    Clipboard,
    /// A peer's sheet change means the entry would remove or hide the last
    /// visible sheet (or remove the only sheet).
    SheetVisibility,
}

const SHEET_VISIBILITY_CONFLICT: &str =
    "History replay would leave the workbook without a visible sheet.";

impl HistoryConflict {
    fn from_message(message: &str) -> Option<Self> {
        match message {
            MERGE_RESYNC => Some(Self::MergeResync),
            MERGE_RESTORE_CONFLICT => Some(Self::MergeRestore),
            AUTOFILL_CONFLICT => Some(Self::Autofill),
            CLIPBOARD_CONFLICT => Some(Self::Clipboard),
            SHEET_VISIBILITY_CONFLICT => Some(Self::SheetVisibility),
            _ => None,
        }
    }
}

/// A local history failure, including a merge-changing edit that can be skipped explicitly.
#[derive(Debug, PartialEq, Eq)]
pub enum LocalReplayError {
    /// A conflicting edit blocks replay of a merge, of a merge-changing paste or
    /// autofill, or of a sheet change that would leave no visible sheet. The
    /// model is unchanged and the entry can be skipped.
    SkippableConflict(HistoryConflict),
    /// Another error occurred while replaying the history entry.
    Other(String),
}

impl std::fmt::Display for LocalReplayError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::SkippableConflict(conflict) => f.write_str(match conflict {
                HistoryConflict::MergeResync => {
                    "Merge replay cannot recover the values behind a fixed-size array. Resync if you need the missing values. If you can discard the array, clear it and retry. You can also skip this history entry."
                }
                HistoryConflict::MergeRestore => {
                    "Merge replay cannot restore the saved cells behind a fixed-size array over an intervening edit. Resolve the conflict or skip this history entry."
                }
                HistoryConflict::Autofill => {
                    "Autofill replay overlaps a conflicting edit. Clear the conflict or skip this history entry."
                }
                HistoryConflict::Clipboard => {
                    "Clipboard replay is blocked by a conflicting edit. Clear the conflict or skip this history entry."
                }
                HistoryConflict::SheetVisibility => {
                    "Sheet replay would leave the workbook without a visible sheet. Unhide another sheet or skip this history entry."
                }
            }),
            Self::Other(message) => f.write_str(message),
        }
    }
}

impl std::error::Error for LocalReplayError {}

#[derive(Serialize, Deserialize, PartialEq)]
pub enum CellArrayStructure {
    // It's just a single cell
    SingleCell,
    // It is part of a dynamic array
    // (anchor_row, anchor_column, width, height)
    DynamicChild(i32, i32, i32, i32),
    // Anchor of a dynamic array (width, height)
    DynamicAnchor(i32, i32),
    // It is part of an array formula
    ArrayChild(i32, i32, i32, i32),
    // Anchor of an array formula
    ArrayAnchor(i32, i32),
}

#[derive(Serialize, Deserialize, PartialEq)]
pub enum BorderType {
    All,
    Inner,
    Outer,
    Top,
    Right,
    Bottom,
    Left,
    CenterH,
    CenterV,
    None,
}

/// This is the struct for a border area
#[derive(Serialize, Deserialize)]
pub struct BorderArea {
    pub(crate) item: BorderItem,
    pub(crate) r#type: BorderType,
}

fn boolean(value: &str) -> Result<bool, String> {
    match value {
        "true" => Ok(true),
        "false" => Ok(false),
        _ => Err(format!("Invalid value for boolean: '{value}'.")),
    }
}

fn horizontal(value: &str) -> Result<HorizontalAlignment, String> {
    match value {
        "center" => Ok(HorizontalAlignment::Center),
        "centerContinuous" => Ok(HorizontalAlignment::CenterContinuous),
        "distributed" => Ok(HorizontalAlignment::Distributed),
        "fill" => Ok(HorizontalAlignment::Fill),
        "general" => Ok(HorizontalAlignment::General),
        "justify" => Ok(HorizontalAlignment::Justify),
        "left" => Ok(HorizontalAlignment::Left),
        "right" => Ok(HorizontalAlignment::Right),
        _ => Err(format!(
            "Invalid value for horizontal alignment: '{value}'."
        )),
    }
}

fn vertical(value: &str) -> Result<VerticalAlignment, String> {
    match value {
        "bottom" => Ok(VerticalAlignment::Bottom),
        "center" => Ok(VerticalAlignment::Center),
        "distributed" => Ok(VerticalAlignment::Distributed),
        "justify" => Ok(VerticalAlignment::Justify),
        "top" => Ok(VerticalAlignment::Top),
        _ => Err(format!("Invalid value for vertical alignment: '{value}'.")),
    }
}

fn update_style(old_value: &Style, style_path: &str, value: &str) -> Result<Style, String> {
    let mut style = old_value.clone();
    match style_path {
        "font.b" => {
            style.font.b = boolean(value)?;
        }
        "font.i" => {
            style.font.i = boolean(value)?;
        }
        "font.u" => {
            style.font.u = boolean(value)?;
        }
        "font.strike" => {
            style.font.strike = boolean(value)?;
        }
        "font.color" => {
            style.font.color = Color::from_param(value)?;
        }
        "font.name" => {
            // Excel keeps font names to 31 characters; a font chosen by name
            // no longer follows the theme's fonts.
            let name = value.trim();
            if name.is_empty() || name.chars().count() > 31 {
                return Err(format!("Invalid value for font name: '{value}'."));
            }
            style.font.name = name.to_string();
            style.font.scheme = FontScheme::None;
        }
        "font.size" => {
            let new_size: i32 = value
                .parse()
                .map_err(|_| format!("Invalid value for font size: '{value}'."))?;
            if new_size < 1 {
                return Err(format!("Invalid value for font size: '{new_size}'."));
            }
            style.font.sz = new_size;
        }
        "font.size_delta" => {
            // This is a special case, we need to add the value to the current size
            let size_delta: i32 = value
                .parse()
                .map_err(|_| format!("Invalid value for font size: '{value}'."))?;
            let new_size = style.font.sz + size_delta;
            if new_size < 1 {
                return Err(format!("Invalid value for font size: '{new_size}'."));
            }
            style.font.sz = new_size;
        }
        "fill.color" | "fill.bg_color" | "fill.fg_color" => {
            style.fill.color = Color::from_param(value)?;
        }
        "num_fmt" => {
            value.clone_into(&mut style.num_fmt);
        }
        "alignment" => {
            if !value.is_empty() {
                return Err(format!("Alignment must be empty, but found: '{value}'."));
            }
            style.alignment = None;
        }
        "alignment.horizontal" => match style.alignment {
            Some(ref mut s) => s.horizontal = horizontal(value)?,
            None => {
                let alignment = Alignment {
                    horizontal: horizontal(value)?,
                    ..Default::default()
                };
                style.alignment = Some(alignment)
            }
        },
        "alignment.vertical" => match style.alignment {
            Some(ref mut s) => s.vertical = vertical(value)?,
            None => {
                let alignment = Alignment {
                    vertical: vertical(value)?,
                    ..Default::default()
                };
                style.alignment = Some(alignment)
            }
        },
        "alignment.wrap_text" => match style.alignment {
            Some(ref mut s) => s.wrap_text = boolean(value)?,
            None => {
                let alignment = Alignment {
                    wrap_text: boolean(value)?,
                    ..Default::default()
                };
                style.alignment = Some(alignment)
            }
        },
        _ => {
            return Err(format!("Invalid style path: '{style_path}'."));
        }
    }
    Ok(style)
}

/// # A wrapper around [`Model`] for a spreadsheet end user.
/// UserModel is a wrapper around Model with undo/redo history, _diffs_, automatic evaluation and view management.
///
/// A diff in this context (or more correctly a _user diff_) is a change created by a user.
///
/// Automatic evaluation means that actions like setting a value on a cell or deleting a column
/// will evaluate the model if needed.
///
/// It is meant to be used by UI applications like Web IronCalc or TironCalc.
///
///
/// # Examples
///
/// ```rust
/// # use ironcalc_base::UserModel;
/// # fn main() -> Result<(), Box<dyn std::error::Error>> {
/// let mut model = UserModel::new_empty("model", "en", "UTC", "en")?;
/// model.set_user_input(0, 1, 1, "=1+1")?;
/// assert_eq!(model.get_formatted_cell_value(0, 1, 1)?, "2");
/// model.undo()?;
/// assert_eq!(model.get_formatted_cell_value(0, 1, 1)?, "");
/// model.redo()?;
/// assert_eq!(model.get_formatted_cell_value(0, 1, 1)?, "2");
/// # Ok(())
/// # }
/// ```
pub struct UserModel<'a> {
    pub(crate) model: Model<'a>,
    pub(super) history: History,
    send_queue: Vec<QueueDiffs>,
    deferred_replay_renames: Option<Vec<ReplayFormulaRename<'a>>>,
    blocked_history: Option<(DiffType, u64)>,
    pub(super) pause_evaluation: bool,
    /// What the user is looking at: selected sheet, selection and scroll
    /// position of each sheet, window size. Runtime state only: it is not
    /// part of the workbook and is not serialized.
    pub(crate) view: WorkbookView,
}

/// Given the index of the currently selected sheet, returns the index that same
/// sheet occupies after the worksheet at `from` is moved to `to`. This lets the
/// selection follow a sheet by identity across a reorder instead of pointing at
/// whichever sheet lands in the old slot.
pub(crate) fn selected_sheet_after_move(selected: u32, from: u32, to: u32) -> u32 {
    if selected == from {
        return to;
    }
    // Mirror `Model::move_sheet`: remove at `from`, then insert at `to`.
    let after_remove = if selected > from {
        selected - 1
    } else {
        selected
    };
    if after_remove >= to {
        after_remove + 1
    } else {
        after_remove
    }
}

impl<'a> Debug for UserModel<'a> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("UserModel").finish()
    }
}

impl<'a> UserModel<'a> {
    /// Creates a user model from an existing model
    pub fn from_model(model: Model) -> UserModel {
        let mut user_model = UserModel {
            model,
            history: History::default(),
            send_queue: vec![],
            deferred_replay_renames: None,
            blocked_history: None,
            pause_evaluation: false,
            view: WorkbookView::default(),
        };
        user_model.apply_focus_on_open();
        user_model
    }

    /// Creates a new UserModel.
    ///
    /// See also:
    /// * [Model::new_empty]
    pub fn new_empty(
        name: &'a str,
        locale_id: &'a str,
        timezone: &'a str,
        language_id: &'a str,
    ) -> Result<UserModel<'a>, String> {
        let model = Model::new_empty(name, locale_id, timezone, language_id)?;
        Ok(UserModel {
            model,
            history: History::default(),
            send_queue: vec![],
            deferred_replay_renames: None,
            blocked_history: None,
            pause_evaluation: false,
            view: WorkbookView::default(),
        })
    }

    /// Creates a model from it's internal representation
    ///
    /// See also:
    /// * [Model::from_bytes]
    pub fn from_bytes(s: &[u8], language_id: &'a str) -> Result<UserModel<'a>, String> {
        let model = Model::from_bytes(s, language_id)?;
        Ok(UserModel::from_model(model))
    }

    /// Returns the internal representation of a model
    ///
    /// See also:
    ///  * [Model::to_bytes]
    pub fn to_bytes(&self) -> Vec<u8> {
        self.model.to_bytes()
    }

    /// Returns the internal model
    pub fn get_model(&self) -> &Model<'_> {
        &self.model
    }

    /// Returns the workbook name
    pub fn get_name(&self) -> String {
        self.model.workbook.name.clone()
    }

    /// Sets the name of a workbook
    pub fn set_name(&mut self, name: &str) {
        let old_value = self.model.workbook.name.clone();
        if old_value == name {
            return;
        }
        self.push_diff_list(vec![Diff::SetWorkbookName {
            old_value,
            new_value: name.to_string(),
        }]);
        self.model.workbook.name = name.to_string();
    }

    /// Undoes last change if any, places the change in the redo list and evaluates the model if needed.
    ///
    /// Paste and autofill edits that change merges, and standalone merge edits
    /// whose replay adds a merge, replay on a staged copy, so a failure leaves
    /// the model unchanged. Other undo operations may fail after partial
    /// mutation. In that case, applied changes invalidate the report and
    /// reconcile links and formatting from stored results without calculating
    /// formulas.
    ///
    /// See also:
    /// * [UserModel::redo]
    pub fn undo(&mut self) -> Result<(), String> {
        self.undo_classified().map_err(|error| error.to_string())
    }

    /// Redoes the last undone change, places the change in the undo list and evaluates the model if needed.
    ///
    /// Partial replay failures use the stored-result cleanup described by [`Self::undo`].
    ///
    /// See also:
    /// * [UserModel::redo]
    pub fn redo(&mut self) -> Result<(), String> {
        self.redo_classified().map_err(|error| error.to_string())
    }

    /// Undoes the last edit and identifies a skippable merge, paste, autofill or sheet conflict.
    pub fn undo_classified(&mut self) -> Result<(), LocalReplayError> {
        self.replay_history_classified(DiffType::Undo)
    }

    /// Redoes the last edit and identifies a skippable merge, paste, autofill or sheet conflict.
    pub fn redo_classified(&mut self) -> Result<(), LocalReplayError> {
        self.replay_history_classified(DiffType::Redo)
    }

    /// Discards the same undo entry after a merge, paste, autofill or sheet conflict, if still blocked.
    /// It acts on the latest blocked attempt, so a newer blocked undo replaces the entry it skips.
    pub fn skip_blocked_undo(&mut self) -> bool {
        self.skip_blocked_history(DiffType::Undo)
    }

    /// Discards the same redo entry after a merge, paste, autofill or sheet conflict, if still
    /// blocked, along with the later redo entries recorded on top of it.
    /// It acts on the latest blocked attempt, so a newer blocked redo replaces the entry it skips.
    pub fn skip_blocked_redo(&mut self) -> bool {
        self.skip_blocked_history(DiffType::Redo)
    }

    fn replay_history_classified(&mut self, direction: DiffType) -> Result<(), LocalReplayError> {
        self.blocked_history = None;
        match self.replay_history(direction.clone()) {
            Err(message) => match HistoryConflict::from_message(&message) {
                Some(conflict) => {
                    self.blocked_history = Some((direction, self.history.revision));
                    Err(LocalReplayError::SkippableConflict(conflict))
                }
                None => Err(LocalReplayError::Other(message)),
            },
            Ok(()) => Ok(()),
        }
    }

    fn skip_blocked_history(&mut self, direction: DiffType) -> bool {
        if self.blocked_history.as_ref() != Some(&(direction.clone(), self.history.revision)) {
            return false;
        }
        self.blocked_history = None;
        let Some(entry) = self.history.peek(&direction) else {
            return false;
        };
        let undo = matches!(direction, DiffType::Undo);
        if !self.sheet_visibility_conflict(&entry.diffs, undo) {
            let mut staged = self.model.stage_replay();
            if !matches!(ArrayReplay::prepare(&mut staged, &entry.diffs, undo), Err(message) if HistoryConflict::from_message(&message).is_some())
            {
                return false;
            }
        }
        self.history.discard_top(&direction);
        true
    }

    /// Whether replaying `diffs` locally would remove or hide the last visible
    /// sheet, or remove the only sheet. A peer's sheet change can bring this
    /// about; a peer's own replay is not checked (see `delete_sheet_and_update_view`).
    fn sheet_visibility_conflict(&self, diffs: &[Diff], undo: bool) -> bool {
        let worksheets = &self.model.workbook.worksheets;
        diffs.iter().any(|diff| {
            let (sheet, removed) = match (undo, diff) {
                (true, Diff::NewSheet { index, .. }) => (*index, true),
                (true, Diff::DuplicateSheet { new_index, .. }) => (*new_index, true),
                (false, Diff::DeleteSheet { sheet, .. }) => (*sheet, true),
                // Replaying a hide (a redo, or the undo of an unhide).
                (
                    true,
                    Diff::SetSheetState {
                        index,
                        old_value: state,
                        ..
                    },
                )
                | (
                    false,
                    Diff::SetSheetState {
                        index,
                        new_value: state,
                        ..
                    },
                ) if *state != SheetState::Visible => (*index, false),
                _ => return false,
            };
            // A missing sheet is left for the replay itself to report.
            let Some(worksheet) = worksheets.get(sheet as usize) else {
                return false;
            };
            (removed && worksheets.len() == 1)
                || (worksheet.state == SheetState::Visible
                    && !worksheets.iter().enumerate().any(|(index, ws)| {
                        index != sheet as usize && ws.state == SheetState::Visible
                    }))
        })
    }

    fn replay_history(&mut self, direction: DiffType) -> Result<(), String> {
        let undo = matches!(direction, DiffType::Undo);
        if self
            .history
            .peek(&direction)
            .is_some_and(|entry| self.sheet_visibility_conflict(&entry.diffs, undo))
        {
            return Err(SHEET_VISIBILITY_CONFLICT.to_string());
        }
        if let Some(entry) = self
            .history
            .peek(&direction)
            .filter(|entry| stage_merge_replay(&entry.diffs, undo))
        {
            // The entry stays in live history until display finalization succeeds.
            let mut staged = self.staged_replay_model();
            staged.with_user_display_edit(false, |this| {
                this.preflight_context_diffs(&entry.diffs, undo)?;
                let arrays = ArrayReplay::prepare(&mut this.model, &entry.diffs, undo)?;
                this.apply_history_entry(entry, &arrays, undo)
            })?;
            self.model = staged.model;
            self.model.evaluation.display.attach_after_replay();
            self.view = staged.view;
            if let Some(entry) = self.history.move_entry(&direction) {
                self.send_queue.push(QueueDiffs {
                    r#type: direction,
                    list: entry.diffs,
                });
            }
            Ok(())
        } else {
            self.with_user_display_edit(false, |this| {
                let Some(entry) = this.history.peek(&direction) else {
                    return Ok(());
                };
                this.preflight_context_diffs(&entry.diffs, undo)?;
                let arrays = ArrayReplay::prepare(&mut this.model, &entry.diffs, undo)?;
                if let Some(entry) = this.history.move_entry(&direction) {
                    this.apply_history_entry(&entry, &arrays, undo)?;
                    this.send_queue.push(QueueDiffs {
                        r#type: direction,
                        list: entry.diffs,
                    });
                }
                Ok(())
            })
        }
    }

    fn apply_history_entry(
        &mut self,
        entry: &HistoryEntry,
        arrays: &ArrayReplay,
        undo: bool,
    ) -> Result<(), String> {
        self.model.begin_spill_replay(Some((&entry.display, undo)));
        arrays.retire_cse_for_merges(&mut self.model)?;
        if undo {
            arrays.retire_dynamic(&mut self.model)?;
            self.apply_undo_diff_list(&entry.diffs, arrays, false)?;
            arrays.finish_undo(&mut self.model)?;
        } else {
            self.apply_diff_list(&entry.diffs, arrays, false)?;
        }
        arrays.apply_display_delta(&mut self.model, &entry.display, undo);
        Ok(())
    }

    /// Returns true if there are items to be undone
    pub fn can_undo(&self) -> bool {
        !self.history.undo_stack.is_empty()
    }

    /// Returns true if there are items to be redone
    pub fn can_redo(&self) -> bool {
        !self.history.redo_stack.is_empty()
    }

    /// Pauses automatic evaluation.
    ///
    /// See also:
    /// * [UserModel::evaluate]
    /// * [UserModel::resume_evaluation]
    pub fn pause_evaluation(&mut self) {
        self.pause_evaluation = true;
    }

    /// Resumes automatic evaluation.
    ///
    /// See also:
    /// * [UserModel::evaluate]
    /// * [UserModel::pause_evaluation]
    pub fn resume_evaluation(&mut self) {
        self.pause_evaluation = false;
    }

    /// Forces an evaluation of the model
    ///
    /// See also:
    /// * [Model::evaluate]
    /// * [UserModel::pause_evaluation]
    pub fn evaluate(&mut self) {
        self.model.evaluate()
    }

    /// Returns the list of pending diffs and removes them from the queue
    ///
    /// Retain the returned bytes until the receiving model successfully applies
    /// them. Use [Self::apply_external_diffs_classified] to tell whether the
    /// same bytes can be retried after resolving a conflict.
    ///
    /// History includes portable metadata for formulas saved in cell and range
    /// edits. Upgrade all collaborators together before exchanging packets.
    ///
    /// This is used together with [apply_external_diffs](UserModel::apply_external_diffs) to keep two remote models
    /// in sync.
    ///
    /// See also:
    /// * [UserModel::apply_external_diffs]
    pub fn flush_send_queue(&mut self) -> Vec<u8> {
        // This can never fail :O:
        let q = bitcode::encode(&self.send_queue);
        self.send_queue = vec![];
        q
    }

    /// Applies external diffs to the model.
    ///
    /// Use [Self::apply_external_diffs_classified] to distinguish retryable
    /// conflicts from failures that require a resync.
    /// Context validation runs before any packet item is applied. Packets with
    /// merge-changing clipboard or autofill edits, added standalone merges,
    /// fixed-size array cuts, or undo recovering an obstructed fixed-size array
    /// are replayed atomically.
    /// Explicit formatting diffs can apply independently when ordinary array
    /// content writes are skipped.
    /// Other failures may retain partial mutations; value/ownership writes then
    /// invalidate reports and reconcile stored-result formatting and links
    /// without calculating formulas or changing queue error semantics.
    ///
    /// This is used together with [flush_send_queue](UserModel::flush_send_queue) to keep two remote models in sync
    ///
    /// See also:
    /// * [UserModel::flush_send_queue]
    pub fn apply_external_diffs(&mut self, diff_list_str: &[u8]) -> Result<(), String> {
        self.apply_external_diffs_classified(diff_list_str)
            .map_err(|error| error.to_string())
    }

    /// Applies a collaboration packet and distinguishes atomic, retryable conflicts.
    ///
    /// Retain the same bytes on [ExternalReplayError::RetryableConflict] and retry
    /// after resolving the conflict. For context changes blocked by paused
    /// evaluation, resume evaluation first. Iteration-setting changes alone
    /// are allowed while paused. Invalid settings and missing merge recovery
    /// data return [ExternalReplayError::ResyncRequired].
    /// Rejected packets are never queued internally.
    pub fn apply_external_diffs_classified(
        &mut self,
        diff_list_str: &[u8],
    ) -> Result<(), ExternalReplayError> {
        use super::array_replay::{self, CSE_CUT_CONFLICT, CSE_RECOVERY_CONFLICT};
        use ExternalReplayError::{ResyncRequired, RetryableConflict};

        let queue = bitcode::decode::<Vec<QueueDiffs>>(diff_list_str)
            .map_err(|_| ResyncRequired("Error parsing diff list".into()))?;
        for item in &queue {
            array_replay::validate_wire(&item.list).map_err(ResyncRequired)?;
        }
        if self
            .preflight_context_queue(&queue)
            .map_err(ResyncRequired)?
            && self.pause_evaluation
        {
            return Err(RetryableConflict(
                super::display::PAUSED_CONTEXT_CHANGE.into(),
            ));
        }
        if queue.iter().any(|item| {
            let undo = matches!(item.r#type, DiffType::Undo);
            array_replay::has_cut(&item.list)
                || array_replay::stage_merge_replay(&item.list, undo)
                || (undo && array_replay::has_cse_recovery(&item.list))
        }) {
            self.apply_staged_external_queue(queue)
                .map_err(|message| match message.as_str() {
                    AUTOFILL_CONFLICT
                    | CLIPBOARD_CONFLICT
                    | CSE_CUT_CONFLICT
                    | CSE_RECOVERY_CONFLICT
                    | MERGE_RESTORE_CONFLICT => RetryableConflict(message),
                    _ => ResyncRequired(message),
                })
        } else {
            self.with_user_display_edit(false, |this| {
                let mut conflicts = crate::display::DisplayConflicts::default();
                let result = this.apply_external_queue(queue, &mut conflicts);
                this.discard_external_display_conflicts(&conflicts);
                result
            })
            .map_err(ResyncRequired)
        }
    }

    fn apply_staged_external_queue(&mut self, queue: Vec<QueueDiffs>) -> Result<(), String> {
        let mut staged = self.staged_replay_model();
        staged.deferred_replay_renames = Some(Vec::new());
        let mut conflicts = crate::display::DisplayConflicts::default();
        staged.with_user_display_edit(false, |this| {
            this.apply_external_queue(queue, &mut conflicts)
        })?;
        self.model = staged.model;
        self.model.evaluation.display.attach_after_replay();
        self.view = staged.view;
        if let Some(renames) = staged.deferred_replay_renames {
            for mut rename in renames {
                rename.rewrite(self.replay_formula_lists(true));
            }
        }
        self.discard_external_display_conflicts(&conflicts);
        Ok(())
    }

    fn staged_replay_model(&self) -> Self {
        Self {
            model: self.model.stage_replay(),
            history: History::default(),
            send_queue: Vec::new(),
            deferred_replay_renames: None,
            blocked_history: None,
            pause_evaluation: self.pause_evaluation,
            view: self.view.clone(),
        }
    }

    fn apply_external_queue(
        &mut self,
        queue: Vec<QueueDiffs>,
        conflicts: &mut crate::display::DisplayConflicts,
    ) -> Result<(), String> {
        self.model.begin_spill_replay(None);
        for item in queue {
            let undo = matches!(item.r#type, DiffType::Undo);
            let arrays =
                super::array_replay::ArrayReplay::prepare(&mut self.model, &item.list, undo)?;
            for area in arrays.merge_cse_retirements() {
                conflicts.area(&self.model, area);
            }
            arrays.retire_cse_for_merges(&mut self.model)?;
            if undo {
                arrays.retire_dynamic(&mut self.model)?;
                for (index, diff) in item.list.iter().enumerate().rev() {
                    if !arrays.skips_style(index) {
                        self.apply_external_display_diff(diff, true, &arrays, conflicts)?;
                    }
                }
                arrays.finish_undo(&mut self.model)?;
            } else {
                for (index, diff) in item.list.iter().enumerate() {
                    if !arrays.skips_style(index) {
                        self.apply_external_display_diff(diff, false, &arrays, conflicts)?;
                    }
                }
            }
        }
        Ok(())
    }

    /// Set the input in a cell
    ///
    /// See also:
    /// * [Model::set_user_input]
    pub fn set_user_input(
        &mut self,
        sheet: u32,
        row: i32,
        column: i32,
        value: &str,
    ) -> Result<(), String> {
        self.with_user_display_edit(true, |this| {
            this.set_user_input_in_display_edit(sheet, row, column, value)
        })
    }

    fn set_user_input_in_display_edit(
        &mut self,
        sheet: u32,
        row: i32,
        column: i32,
        value: &str,
    ) -> Result<(), String> {
        if !is_valid_column_number(column) {
            return Err("Invalid column".to_string());
        }
        if !is_valid_row(row) {
            return Err("Invalid row".to_string());
        }
        super::array_replay::validate_snapshot_area(
            &self.model,
            &Area {
                sheet,
                row,
                column,
                width: 1,
                height: 1,
            },
        )?;
        let ws = self.model.workbook.worksheet(sheet)?;
        let old_value =
            super::array_replay::CellTextBounds::new(ws, &self.model.workbook.shared_strings)
                .snapshot(ws.cell(row, column));
        // If it is a spill cell we want to save the old value as None, because the value of a spill cell is determined by the anchor cell
        let old_value = if matches!(old_value, Some(Cell::SpillCell { .. })) {
            None
        } else {
            old_value
        };
        let mut diff_list = vec![Diff::SetCellValue {
            sheet,
            row,
            column,
            new_value: value.to_string(),
            old_value: Box::new(old_value),
        }];
        self.set_user_input_with_link_diffs(sheet, row, column, value.to_string(), &mut diff_list)?;

        self.evaluate_if_not_paused();

        let style = self.model.get_style_for_cell(sheet, row, column)?;

        let line_count = value.split('\n').count() as f64;
        let row_height = self.model.get_row_height(sheet, row)?;
        // This is in sync with the front-end auto fit row
        let font_size = style.font.sz as f64;
        let line_height = font_size * 1.5;
        let cell_height = (line_count - 1.0) * line_height + 8.0 + font_size;
        if cell_height > row_height {
            diff_list.push(Diff::SetRowHeight {
                sheet,
                row,
                new_value: cell_height,
                old_value: row_height,
            });
            self.model.set_row_height(sheet, row, cell_height)?;
        }

        self.push_cell_diffs(diff_list)?;
        Ok(())
    }

    /// Calls [`Model::set_user_input`] and appends to `diff_list` the diffs for the
    /// side effects it has on the cell link: URL-like values are auto-linked (which
    /// also applies the link style when the cell was not linked before) and an empty
    /// input removes the link. The `SetCellValue` diff for the input itself is not
    /// added here.
    pub(super) fn set_user_input_with_link_diffs(
        &mut self,
        sheet: u32,
        row: i32,
        column: i32,
        value: String,
        diff_list: &mut Vec<Diff>,
    ) -> Result<(), String> {
        let old_link = self.model.get_cell_link(sheet, row, column)?;
        let old_style = self.model.get_cell_style_or_none(sheet, row, column)?;
        self.model.set_user_input(sheet, row, column, value)?;
        let new_link = self.model.get_cell_link(sheet, row, column)?;
        if new_link == old_link {
            return Ok(());
        }
        if old_link.is_none() {
            // a newly auto-created link also applies the link style to the cell
            let new_style = self.model.get_style_for_cell(sheet, row, column)?;
            diff_list.push(Diff::SetCellStyle {
                sheet,
                row,
                column,
                old_value: Box::new(old_style),
                new_value: Box::new(new_style),
            });
        }
        diff_list.push(Diff::SetCellLink {
            sheet,
            row,
            column,
            old_value: Box::new(old_link),
            new_value: Box::new(new_link),
        });
        Ok(())
    }

    /// Returns the content of a cell
    ///
    /// See also:
    /// * [Model::get_localized_cell_content]
    #[inline]
    pub fn get_cell_content(&self, sheet: u32, row: i32, column: i32) -> Result<String, String> {
        self.model.get_localized_cell_content(sheet, row, column)
    }

    /// Returns completion information for a formula being edited in a cell.
    ///
    /// `formula` is the raw cell input (it may start with `=`) and `cursor` is a
    /// char offset into it.
    ///
    /// See also:
    /// * [Model::formula_completion]
    #[inline]
    pub fn formula_completion(
        &mut self,
        sheet: u32,
        row: i32,
        column: i32,
        formula: &str,
        cursor: usize,
    ) -> Result<CompletionContext, String> {
        self.model
            .formula_completion(sheet, row, column, formula, cursor)
    }

    /// Cycles the references touched by the cursor through the four
    /// absolute/relative states, Excel F4 style: A1 -> $A$1 -> A$1 -> $A1 -> A1.
    /// Returns the new text together with the new cursor start and end.
    ///
    /// See also:
    /// * [Model::cycle_reference]
    #[inline]
    pub fn cycle_reference(
        &self,
        value: &str,
        start: usize,
        end: usize,
    ) -> Result<(String, i32, i32), String> {
        self.model.cycle_reference(value, start, end)
    }

    /// Returns the formatted value of a cell
    ///
    /// See also:
    /// * [Model::get_formatted_cell_value]
    #[inline]
    pub fn get_formatted_cell_value(
        &self,
        sheet: u32,
        row: i32,
        column: i32,
    ) -> Result<String, String> {
        self.model.get_formatted_cell_value(sheet, row, column)
    }

    /// Returns the type of the cell
    ///
    /// See also
    /// * [Model::get_cell_type]
    pub fn get_cell_type(&self, sheet: u32, row: i32, column: i32) -> Result<CellType, String> {
        self.model.get_cell_type(sheet, row, column)
    }

    /// Adds new sheet
    ///
    /// See also:
    /// * [Model::new_sheet]
    pub fn new_sheet(&mut self) -> Result<(), String> {
        self.with_user_display_edit(true, |this| this.new_sheet_in_display_edit())
    }

    fn new_sheet_in_display_edit(&mut self) -> Result<(), String> {
        let (name, index) = self.model.new_sheet();
        self.set_selected_sheet(index)?;
        self.push_diff_list(vec![Diff::NewSheet { index, name }]);
        Ok(())
    }

    /// Duplicates a sheet by index, placing the copy right after it and
    /// selecting it.
    ///
    /// See also:
    /// * [Model::duplicate_sheet]
    pub fn duplicate_sheet(&mut self, sheet: u32) -> Result<(), String> {
        self.with_user_display_edit(true, |this| this.duplicate_sheet_in_display_edit(sheet))
    }

    fn duplicate_sheet_in_display_edit(&mut self, sheet: u32) -> Result<(), String> {
        let (_name, new_index) = self.model.duplicate_sheet(sheet)?;
        self.set_selected_sheet(new_index)?;
        self.push_diff_list(vec![Diff::DuplicateSheet {
            source_index: sheet,
            new_index,
        }]);
        Ok(())
    }

    /// Deletes sheet by index
    ///
    /// See also:
    /// * [Model::delete_sheet]
    pub fn delete_sheet(&mut self, sheet: u32) -> Result<(), String> {
        self.with_user_display_edit(true, |this| this.delete_sheet_in_display_edit(sheet))
    }

    fn delete_sheet_in_display_edit(&mut self, sheet: u32) -> Result<(), String> {
        self.check_local_sheet_removal(sheet)?;
        let old_data = Box::new(self.model.workbook.worksheet(sheet)?.clone());
        let named_functions = self
            .model
            .workbook
            .named_functions
            .iter()
            .filter(|nf| nf.sheet_id == Some(old_data.sheet_id))
            .cloned()
            .collect();

        self.delete_sheet_and_update_view(sheet)?;
        self.push_diff_list(vec![Diff::DeleteSheet {
            sheet,
            old_data,
            named_functions,
        }]);
        Ok(())
    }

    fn check_local_sheet_removal(&self, sheet: u32) -> Result<(), String> {
        let worksheet = self.model.workbook.worksheet(sheet)?;
        let worksheets = &self.model.workbook.worksheets;
        if worksheets.len() == 1 {
            return Err("Cannot delete only sheet".to_string());
        }
        if worksheet.state == SheetState::Visible
            && !worksheets
                .iter()
                .enumerate()
                .any(|(index, ws)| index != sheet as usize && ws.state == SheetState::Visible)
        {
            return Err("Cannot delete the last visible sheet".to_string());
        }
        Ok(())
    }

    pub(super) fn delete_sheet_and_update_view(&mut self, sheet: u32) -> Result<(), String> {
        let sheet_id = self.model.workbook.worksheet(sheet)?.sheet_id;
        let selected = self.view.sheet;
        self.model.delete_sheet(sheet)?;
        self.view.sheets.remove(&sheet_id);
        self.view.sheet = match selected.cmp(&sheet) {
            std::cmp::Ordering::Less => selected,
            std::cmp::Ordering::Greater => selected - 1,
            std::cmp::Ordering::Equal => {
                let worksheets = &self.model.workbook.worksheets;
                let (before, after) = worksheets.split_at(sheet as usize);
                after
                    .iter()
                    .position(|sheet| sheet.state == SheetState::Visible)
                    .map(|index| sheet + index as u32)
                    .or_else(|| {
                        before
                            .iter()
                            .rposition(|sheet| sheet.state == SheetState::Visible)
                            .map(|index| index as u32)
                    })
                    .unwrap_or_else(|| sheet.min(worksheets.len() as u32 - 1))
            }
        };
        Ok(())
    }

    /// Updates the view after a replay inserted a sheet at `index`. A local
    /// undo or redo selects the sheet. A peer's replay leaves this user on the
    /// sheet they had selected, which moves one place right when the insert
    /// is at or before it.
    pub(super) fn update_view_after_sheet_insert(
        &mut self,
        index: u32,
        external: bool,
    ) -> Result<(), String> {
        if !external {
            return self.set_selected_sheet(index);
        }
        if self.view.sheet >= index {
            self.view.sheet += 1;
        }
        Ok(())
    }

    pub(super) fn with_replay_formula_rename(
        &mut self,
        renamed: bool,
        external: bool,
        apply: impl FnOnce(&mut Model<'a>) -> Result<(), String>,
    ) -> Result<(), String> {
        let defer = external && self.deferred_replay_renames.is_some();
        let snapshot = if renamed && (defer || self.replay_formula_lists(external).next().is_some())
        {
            Some(FormulaRename::capture(&self.model))
        } else {
            None
        };
        apply(&mut self.model)?;
        if let Some(snapshot) = snapshot {
            let mut rewrite = snapshot.finish(&self.model);
            if let Some(deferred) = self.deferred_replay_renames.as_mut().filter(|_| defer) {
                deferred.push(rewrite);
            } else {
                rewrite.rewrite(self.replay_formula_lists(external));
            }
        }
        Ok(())
    }

    fn replay_formula_lists(&mut self, external: bool) -> impl Iterator<Item = &mut Vec<Diff>> {
        let history = self
            .history
            .undo_stack
            .iter_mut()
            .chain(&mut self.history.redo_stack);
        let pending = self.send_queue.iter_mut().filter(move |_| external);
        history
            .map(|entry| &mut entry.diffs)
            .chain(pending.map(|item| &mut item.list))
            .filter(|list| has_formula_writes(list))
    }

    /// Renames a sheet by index
    ///
    /// See also:
    /// * [Model::rename_sheet_by_index]
    pub fn rename_sheet(&mut self, sheet: u32, new_name: &str) -> Result<(), String> {
        self.with_user_display_edit(true, |this| {
            this.rename_sheet_in_display_edit(sheet, new_name)
        })
    }

    fn rename_sheet_in_display_edit(&mut self, sheet: u32, new_name: &str) -> Result<(), String> {
        let old_value = self.model.workbook.worksheet(sheet)?.name.clone();
        if old_value == new_name {
            return Ok(());
        }
        self.with_replay_formula_rename(true, false, |model| {
            model.rename_sheet_by_index(sheet, new_name)
        })?;
        self.push_diff_list(vec![Diff::RenameSheet {
            index: sheet,
            old_value,
            new_value: new_name.to_string(),
        }]);
        Ok(())
    }

    /// Moves the worksheet at `sheet_index` to `new_index` within the workbook,
    /// shifting the other sheets to accommodate. The moved worksheet ends up at
    /// exactly `new_index`.
    ///
    /// The reorder is undoable/redoable, and the new order is preserved when the
    /// workbook is saved. Cross-sheet formula references stay valid across the
    /// move (sheet order is a position, not an identity — references key off the
    /// sheet name/id). The selection follows the same sheet across the move.
    ///
    /// Moving a sheet to its current position is a no-op (no history entry). Fails
    /// if either index is out of range.
    ///
    /// See also:
    /// * [Model::move_sheet]
    pub fn move_sheet(&mut self, sheet_index: u32, new_index: u32) -> Result<(), String> {
        self.with_user_display_edit(true, |this| {
            this.move_sheet_in_display_edit(sheet_index, new_index)
        })
    }

    fn move_sheet_in_display_edit(
        &mut self,
        sheet_index: u32,
        new_index: u32,
    ) -> Result<(), String> {
        let sheet_count = self.model.workbook.worksheets.len() as u32;
        if sheet_index >= sheet_count {
            return Err(format!("Invalid sheet index {sheet_index}"));
        }
        if new_index >= sheet_count {
            return Err(format!("Invalid target index {new_index}"));
        }
        if sheet_index == new_index {
            return Ok(());
        }
        let selected = self.get_selected_sheet();
        self.model.move_sheet(sheet_index, new_index)?;
        self.set_selected_sheet(selected_sheet_after_move(selected, sheet_index, new_index))?;
        self.push_diff_list(vec![Diff::MoveSheet {
            sheet_index,
            new_index,
        }]);
        Ok(())
    }

    /// Hides sheet by index
    ///
    /// See also:
    /// * [Model::set_sheet_state]
    /// * [UserModel::unhide_sheet]
    pub fn hide_sheet(&mut self, sheet: u32) -> Result<(), String> {
        self.with_user_display_edit(true, |this| this.hide_sheet_in_display_edit(sheet))
    }

    fn hide_sheet_in_display_edit(&mut self, sheet: u32) -> Result<(), String> {
        let sheet_count = self.model.workbook.worksheets.len() as u32;
        for index in 1..sheet_count {
            let sheet_index = (sheet + index) % sheet_count;
            if self.model.workbook.worksheet(sheet_index)?.state == SheetState::Visible {
                self.view.sheet = sheet_index;
                break;
            }
        }
        let old_value = self.model.workbook.worksheet(sheet)?.state.clone();
        self.push_diff_list(vec![Diff::SetSheetState {
            index: sheet,
            new_value: SheetState::Hidden,
            old_value,
        }]);
        self.model.set_sheet_state(sheet, SheetState::Hidden)?;
        Ok(())
    }

    /// Un hides sheet by index
    ///
    /// See also:
    /// * [Model::set_sheet_state]
    /// * [UserModel::hide_sheet]
    pub fn unhide_sheet(&mut self, sheet: u32) -> Result<(), String> {
        self.with_user_display_edit(true, |this| this.unhide_sheet_in_display_edit(sheet))
    }

    fn unhide_sheet_in_display_edit(&mut self, sheet: u32) -> Result<(), String> {
        let old_value = self.model.workbook.worksheet(sheet)?.state.clone();
        self.push_diff_list(vec![Diff::SetSheetState {
            index: sheet,
            new_value: SheetState::Visible,
            old_value,
        }]);
        self.model.set_sheet_state(sheet, SheetState::Visible)?;
        Ok(())
    }

    /// Sets sheet color
    ///
    /// Note: an empty string will remove the color
    ///
    /// See also
    /// * [Model::set_sheet_color]
    /// * [UserModel::get_worksheets_properties]
    pub fn set_sheet_color(&mut self, sheet: u32, color: &Color) -> Result<(), String> {
        self.with_user_display_edit(true, |this| {
            this.set_sheet_color_in_display_edit(sheet, color)
        })
    }

    fn set_sheet_color_in_display_edit(&mut self, sheet: u32, color: &Color) -> Result<(), String> {
        let old_value = self.model.workbook.worksheet(sheet)?.color.clone();
        self.model.set_sheet_color(sheet, color)?;
        self.push_diff_list(vec![Diff::SetSheetColor {
            index: sheet,
            old_value,
            new_value: color.clone(),
        }]);
        Ok(())
    }

    /// Removes cells contents and style
    ///
    /// See also:
    /// * [Model::range_clear_all]
    pub fn range_clear_all(&mut self, range: &Area) -> Result<(), String> {
        self.with_user_display_edit(true, |this| this.range_clear_all_in_display_edit(range))
    }

    fn range_clear_all_in_display_edit(&mut self, range: &Area) -> Result<(), String> {
        super::array_replay::validate_snapshot_area(&self.model, range)?;
        let sheet = range.sheet;
        // TODO: full rows/columns
        let mut old_value = Vec::new();
        let mut old_style = Vec::new();

        for row in range.row..range.row + range.height {
            let mut data_row = Vec::new();
            let mut style_row = Vec::new();
            for column in range.column..range.column + range.width {
                let old_value = self
                    .model
                    .workbook
                    .worksheet(sheet)?
                    .cell(row, column)
                    .map(Cow::into_owned);
                data_row.push(old_value);
                let old_style = self.model.get_style_for_cell(sheet, row, column)?;
                style_row.push(old_style);
            }
            old_value.push(data_row);
            old_style.push(style_row);
        }
        // Clearing the cells also removes their links: capture them for undo
        let link_diffs = self.range_link_diffs(range)?;
        self.model.range_clear_all(range)?;
        let mut diff_list = vec![Diff::RangeClearAll {
            sheet,
            row: range.row,
            column: range.column,
            width: range.width,
            height: range.height,
            old_value,
            old_style,
        }];
        diff_list.extend(link_diffs);

        self.push_cell_diffs(diff_list)?;
        self.evaluate_if_not_paused();
        Ok(())
    }

    /// Deletes the content in cells, but keeps the style
    ///
    /// See also:
    /// * [Model::range_clear_contents]
    pub fn range_clear_contents(&mut self, range: &Area) -> Result<(), String> {
        self.with_user_display_edit(true, |this| {
            this.range_clear_contents_in_display_edit(range)
        })
    }

    fn range_clear_contents_in_display_edit(&mut self, range: &Area) -> Result<(), String> {
        super::array_replay::validate_snapshot_area(&self.model, range)?;
        let sheet = range.sheet;
        // TODO: full rows/columns
        let mut old_value = Vec::new();
        for row in range.row..range.row + range.height {
            let mut data_row = Vec::new();
            for column in range.column..range.column + range.width {
                let old_value = self
                    .model
                    .workbook
                    .worksheet(sheet)?
                    .cell(row, column)
                    .map(Cow::into_owned);
                data_row.push(old_value);
            }
            old_value.push(data_row);
        }
        // Clearing the cells also removes their links: capture them for undo
        let link_diffs = self.range_link_diffs(range)?;
        self.model.range_clear_contents(range)?;
        let mut diff_list = vec![Diff::RangeClearContents {
            sheet,
            row: range.row,
            column: range.column,
            width: range.width,
            height: range.height,
            old_value,
        }];
        diff_list.extend(link_diffs);
        self.push_cell_diffs(diff_list)?;
        self.evaluate_if_not_paused();
        Ok(())
    }

    /// Returns the diffs that remove the links of the cells in `range`, so that
    /// undoing a clear operation restores them.
    pub(super) fn range_link_diffs(&self, range: &Area) -> Result<Vec<Diff>, String> {
        let mut diffs = Vec::new();
        for (&(row, column), link) in &self.model.workbook.worksheet(range.sheet)?.links {
            if row >= range.row
                && row < range.row + range.height
                && column >= range.column
                && column < range.column + range.width
            {
                diffs.push(Diff::SetCellLink {
                    sheet: range.sheet,
                    row,
                    column,
                    old_value: Box::new(Some(link.clone())),
                    new_value: Box::new(None),
                });
            }
        }
        Ok(diffs)
    }

    fn clear_column_formatting(
        &mut self,
        sheet: u32,
        column: i32,
        diff_list: &mut Vec<Diff>,
    ) -> Result<(), String> {
        let old_value = self.model.get_column_style(sheet, column)?;
        self.model.delete_column_style(sheet, column)?;
        diff_list.push(Diff::DeleteColumnStyle {
            sheet,
            column,
            old_value: Box::new(old_value),
        });

        let data_rows: Vec<i32> = self.model.workbook.worksheet(sheet)?.sheet_data.rows();
        let styled_rows = &self.model.workbook.worksheet(sheet)?.rows.clone();

        // Delete the formatting in all non empty cells
        for row in data_rows {
            if let Some(old_style) = self.model.get_cell_style_or_none(sheet, row, column)? {
                // We can always assume that style with style_index 0 exists and it is the default
                self.model
                    .workbook
                    .worksheet_mut(sheet)?
                    .set_cell_style(row, column, 0)?;
                diff_list.push(Diff::CellClearFormatting {
                    sheet,
                    row,
                    column,
                    old_style: Box::new(Some(old_style)),
                });
            } else {
                let old_style = self.model.get_style_for_cell(sheet, row, column)?;
                if old_style != Style::default() {
                    self.model
                        .workbook
                        .worksheet_mut(sheet)?
                        .set_cell_style(row, column, 0)?;
                    diff_list.push(Diff::CellClearFormatting {
                        sheet,
                        row,
                        column,
                        old_style: Box::new(None),
                    });
                }
            }
        }
        // Delete the formatting in all cells with a row style
        for row in styled_rows {
            if let Some(old_style) = self.model.get_cell_style_or_none(sheet, row.r, column)? {
                // We can always assume that style with style_index 0 exists and it is the default
                self.model
                    .workbook
                    .worksheet_mut(sheet)?
                    .set_cell_style(row.r, column, 0)?;
                diff_list.push(Diff::CellClearFormatting {
                    sheet,
                    row: row.r,
                    column,
                    old_style: Box::new(Some(old_style)),
                });
            } else {
                let old_style = self.model.get_style_for_cell(sheet, row.r, column)?;
                if old_style != Style::default() {
                    self.model
                        .workbook
                        .worksheet_mut(sheet)?
                        .set_cell_style(row.r, column, 0)?;
                    diff_list.push(Diff::CellClearFormatting {
                        sheet,
                        row: row.r,
                        column,
                        old_style: Box::new(None),
                    });
                }
            }
        }
        Ok(())
    }

    fn clear_row_formatting(
        &mut self,
        sheet: u32,
        row: i32,
        diff_list: &mut Vec<Diff>,
    ) -> Result<(), String> {
        let old_value = self.model.get_row_style(sheet, row)?;
        self.model.delete_row_style(sheet, row)?;
        diff_list.push(Diff::DeleteRowStyle {
            sheet,
            row,
            old_value: Box::new(old_value),
        });

        // Delete the formatting in all non empty cells
        let columns: Vec<i32> = self
            .model
            .workbook
            .worksheet(sheet)?
            .sheet_data
            .columns_in_row(row);
        for column in columns {
            if let Some(old_style) = self.model.get_cell_style_or_none(sheet, row, column)? {
                // We can always assume that style with style_index 0 exists and it is the default
                self.model
                    .workbook
                    .worksheet_mut(sheet)?
                    .set_cell_style(row, column, 0)?;
                diff_list.push(Diff::CellClearFormatting {
                    sheet,
                    row,
                    column,
                    old_style: Box::new(Some(old_style)),
                });
            } else {
                let old_style = self.model.get_style_for_cell(sheet, row, column)?;
                if old_style != Style::default() {
                    self.model
                        .workbook
                        .worksheet_mut(sheet)?
                        .set_cell_style(row, column, 0)?;
                    diff_list.push(Diff::CellClearFormatting {
                        sheet,
                        row,
                        column,
                        old_style: Box::new(None),
                    });
                }
            }
        }
        Ok(())
    }

    /// Removes cells styles and formatting, but keeps the content
    ///
    /// See also:
    /// * [UserModel::range_clear_all]
    /// * [UserModel::range_clear_contents]
    pub fn range_clear_formatting(&mut self, range: &Area) -> Result<(), String> {
        self.with_user_display_edit(true, |this| {
            this.range_clear_formatting_in_display_edit(range)
        })
    }

    fn range_clear_formatting_in_display_edit(&mut self, range: &Area) -> Result<(), String> {
        let sheet = range.sheet;
        let mut diff_list = Vec::new();
        if range.row == 1 && range.height == LAST_ROW {
            for column in range.column..range.column + range.width {
                self.clear_column_formatting(sheet, column, &mut diff_list)?;
            }
            self.push_diff_list(diff_list);
            return Ok(());
        }
        if range.column == 1 && range.width == LAST_COLUMN {
            for row in range.row..range.row + range.height {
                self.clear_row_formatting(sheet, row, &mut diff_list)?;
            }
            self.push_diff_list(diff_list);
            return Ok(());
        }
        for row in range.row..range.row + range.height {
            for column in range.column..range.column + range.width {
                if let Some(old_style) = self.model.get_cell_style_or_none(sheet, row, column)? {
                    // We can always assume that style with style_index 0 exists and it is the default
                    self.model
                        .workbook
                        .worksheet_mut(sheet)?
                        .set_cell_style(row, column, 0)?;
                    diff_list.push(Diff::CellClearFormatting {
                        sheet,
                        row,
                        column,
                        old_style: Box::new(Some(old_style)),
                    });
                } else {
                    let old_style = self.model.get_style_for_cell(sheet, row, column)?;
                    if old_style != Style::default() {
                        self.model
                            .workbook
                            .worksheet_mut(sheet)?
                            .set_cell_style(row, column, 0)?;
                        diff_list.push(Diff::CellClearFormatting {
                            sheet,
                            row,
                            column,
                            old_style: Box::new(None),
                        });
                    }
                }
            }
        }
        self.push_diff_list(diff_list);
        Ok(())
    }

    /// Inserts `row_count` blank rows starting at `row` (both 0-based).
    ///
    /// Parameters
    /// * `sheet` – worksheet index.
    /// * `row` – first row to insert.
    /// * `row_count` – number of rows (> 0).
    ///
    /// History: the method pushes `row_count` `Diff::InsertRow`
    /// items **all using the same `row` index**.  Replaying those diffs (undo / redo)
    /// is therefore immune to the row-shifts that happen after each individual
    /// insertion.
    ///
    /// See also [`Model::insert_rows`].
    pub fn insert_rows(&mut self, sheet: u32, row: i32, row_count: i32) -> Result<(), String> {
        self.with_user_display_edit(true, |this| {
            this.insert_rows_in_display_edit(sheet, row, row_count)
        })
    }

    fn insert_rows_in_display_edit(
        &mut self,
        sheet: u32,
        row: i32,
        row_count: i32,
    ) -> Result<(), String> {
        let old_merged_cells = self.model.get_merged_cells(sheet)?.to_vec();
        self.model.insert_rows(sheet, row, row_count)?;

        let mut diff_list = self.merged_cells_snapshot_diffs(sheet, old_merged_cells)?;
        diff_list.push(Diff::InsertRows {
            sheet,
            row,
            count: row_count,
        });
        self.push_diff_list(diff_list);
        self.evaluate_if_not_paused();
        Ok(())
    }

    /// Inserts `column_count` blank columns starting at `column` (0-based).
    ///
    /// Parameters
    /// * `sheet` – worksheet index.
    /// * `column` – first column to insert.
    /// * `column_count` – number of columns (> 0).
    ///
    /// History: pushes one `Diff::InsertColumn`
    /// per inserted column, all with the same `column` value, preventing index
    /// drift when the diffs are reapplied.
    ///
    /// See also [`Model::insert_columns`].
    pub fn insert_columns(
        &mut self,
        sheet: u32,
        column: i32,
        column_count: i32,
    ) -> Result<(), String> {
        self.with_user_display_edit(true, |this| {
            this.insert_columns_in_display_edit(sheet, column, column_count)
        })
    }

    fn insert_columns_in_display_edit(
        &mut self,
        sheet: u32,
        column: i32,
        column_count: i32,
    ) -> Result<(), String> {
        let old_merged_cells = self.model.get_merged_cells(sheet)?.to_vec();
        self.model.insert_columns(sheet, column, column_count)?;

        let mut diff_list = self.merged_cells_snapshot_diffs(sheet, old_merged_cells)?;
        diff_list.push(Diff::InsertColumns {
            sheet,
            column,
            count: column_count,
        });
        self.push_diff_list(diff_list);
        self.evaluate_if_not_paused();
        Ok(())
    }

    /// Deletes `row_count` rows starting at `row`.
    ///
    /// History: a `Diff::DeleteRow` is created for
    /// each row, ordered **bottom → top**.  Undo therefore recreates rows from
    /// top → bottom and redo removes them bottom → top, avoiding index drift.
    ///
    /// See also [`Model::delete_rows`].
    pub fn delete_rows(&mut self, sheet: u32, row: i32, row_count: i32) -> Result<(), String> {
        self.with_user_display_edit(true, |this| {
            this.delete_rows_in_display_edit(sheet, row, row_count)
        })
    }

    fn delete_rows_in_display_edit(
        &mut self,
        sheet: u32,
        row: i32,
        row_count: i32,
    ) -> Result<(), String> {
        let worksheet = self.model.workbook.worksheet(sheet)?;
        let mut old_data = Vec::new();
        // Collect data for all rows to be deleted
        for r in row..row + row_count {
            let mut row_data = None;
            for rd in &worksheet.rows {
                if rd.r == r {
                    row_data = Some(rd.clone());
                    break;
                }
            }
            // SpillCells are transient; save their style as EmptyCell so undo can
            // restore the style index, letting evaluate() recreate the SpillCell correctly.
            let data = worksheet
                .sheet_data
                .cells_in_row(r)
                .into_iter()
                .map(|(k, v)| {
                    let cell = if let Cell::SpillCell { s, .. } = &*v {
                        Cell::EmptyCell { s: *s }
                    } else {
                        v.into_owned()
                    };
                    (k, cell)
                })
                .collect();
            old_data.push(RowData {
                row: row_data,
                data,
            });
        }

        // The links of the deleted rows cannot be restored by re-inserting the
        // rows: capture them for undo. Links below the deleted rows just shift
        // with their cells, [`Model::delete_rows`] takes care of them.
        let link_diffs = self.range_link_diffs(&Area {
            sheet,
            row,
            column: 1,
            width: LAST_COLUMN,
            height: row_count,
        })?;

        let old_merged_cells = self.model.get_merged_cells(sheet)?.to_vec();
        let old_formulas = self.model.delete_rows_displacing(sheet, row, row_count)?;

        let mut diff_list = self.merged_cells_snapshot_diffs(sheet, old_merged_cells)?;
        diff_list.extend(link_diffs);
        diff_list.push(Diff::DeleteRows {
            sheet,
            row,
            count: row_count,
            old_data,
            old_formulas,
        });
        self.push_diff_list(diff_list);
        self.evaluate_if_not_paused();
        Ok(())
    }

    /// Deletes `column_count` columns starting at `column`.
    ///
    /// History: pushes one `Diff::DeleteColumn`
    /// per column, **right → left**, so replaying the list is always safe with
    /// respect to index shifts.
    ///
    /// See also [`Model::delete_columns`].
    pub fn delete_columns(
        &mut self,
        sheet: u32,
        column: i32,
        column_count: i32,
    ) -> Result<(), String> {
        self.with_user_display_edit(true, |this| {
            this.delete_columns_in_display_edit(sheet, column, column_count)
        })
    }

    fn delete_columns_in_display_edit(
        &mut self,
        sheet: u32,
        column: i32,
        column_count: i32,
    ) -> Result<(), String> {
        let worksheet = self.model.workbook.worksheet(sheet)?;
        let mut old_data = Vec::new();
        // Collect data for all columns to be deleted
        for c in column..column + column_count {
            let mut column_data = None;
            for col in &worksheet.cols {
                if c >= col.min && c <= col.max {
                    column_data = Some(Col {
                        min: c,
                        max: c,
                        width: col.width,
                        custom_width: col.custom_width,
                        style: col.style,
                        hidden: col.hidden,
                    });
                    break;
                }
            }

            // SpillCells are transient; save their style as EmptyCell so undo can
            // restore the style index, letting evaluate() recreate the SpillCell correctly.
            let mut data = HashMap::new();
            for row_idx in worksheet.sheet_data.rows() {
                if let Some(cell) = worksheet.cell(row_idx, c) {
                    let saved = if let Cell::SpillCell { s, .. } = &*cell {
                        Cell::EmptyCell { s: *s }
                    } else {
                        cell.into_owned()
                    };
                    data.insert(row_idx, saved);
                }
            }

            old_data.push(ColumnData {
                column: column_data,
                data,
            });
        }

        // The links of the deleted columns cannot be restored by re-inserting
        // the columns: capture them for undo. Links to the right of the deleted
        // columns just shift with their cells, [`Model::delete_columns`] takes
        // care of them.
        let link_diffs = self.range_link_diffs(&Area {
            sheet,
            row: 1,
            column,
            width: column_count,
            height: LAST_ROW,
        })?;

        let old_merged_cells = self.model.get_merged_cells(sheet)?.to_vec();
        let old_formulas = self
            .model
            .delete_columns_displacing(sheet, column, column_count)?;

        let mut diff_list = self.merged_cells_snapshot_diffs(sheet, old_merged_cells)?;
        diff_list.extend(link_diffs);
        diff_list.push(Diff::DeleteColumns {
            sheet,
            column,
            count: column_count,
            old_data,
            old_formulas,
        });
        self.push_diff_list(diff_list);
        self.evaluate_if_not_paused();
        Ok(())
    }

    /// Moves a column horizontally and adjusts formulas
    pub fn move_columns_action(
        &mut self,
        sheet: u32,
        column: i32,
        column_count: i32,
        delta: i32,
    ) -> Result<(), String> {
        if column_count <= 0 || delta == 0 {
            return Ok(());
        }
        self.with_user_display_edit(true, |this| {
            this.move_columns_action_in_display_edit(sheet, column, column_count, delta)
        })
    }

    fn move_columns_action_in_display_edit(
        &mut self,
        sheet: u32,
        column: i32,
        column_count: i32,
        delta: i32,
    ) -> Result<(), String> {
        if delta == 0 || column_count <= 0 {
            return Ok(());
        }
        // Adjust delta to skip hidden columns in the landing zone
        let mut new_delta = delta;
        let worksheet = self.model.workbook.worksheet(sheet)?;
        if delta > 0 {
            for col in column + column_count..=column + column_count + delta {
                if worksheet.is_column_hidden(col)? {
                    new_delta += 1;
                }
            }
        } else {
            for col in column + delta..column {
                if worksheet.is_column_hidden(col)? {
                    new_delta -= 1;
                }
            }
        }

        let old_merged_cells = self.model.get_merged_cells(sheet)?.to_vec();
        self.model
            .move_columns_action(sheet, column, column_count, new_delta)?;

        let mut diff_list = self.merged_cells_snapshot_diffs(sheet, old_merged_cells)?;
        diff_list.push(Diff::MoveColumns {
            sheet,
            column,
            column_count,
            delta: new_delta,
        });
        self.push_diff_list(diff_list);
        self.evaluate_if_not_paused();
        Ok(())
    }

    /// Moves a group of rows vertically and adjusts formulas
    pub fn move_rows_action(
        &mut self,
        sheet: u32,
        row: i32,
        row_count: i32,
        delta: i32,
    ) -> Result<(), String> {
        if row_count <= 0 || delta == 0 {
            return Ok(());
        }
        self.with_user_display_edit(true, |this| {
            this.move_rows_action_in_display_edit(sheet, row, row_count, delta)
        })
    }

    fn move_rows_action_in_display_edit(
        &mut self,
        sheet: u32,
        row: i32,
        row_count: i32,
        delta: i32,
    ) -> Result<(), String> {
        if delta == 0 || row_count <= 0 {
            return Ok(());
        }
        let mut new_delta = delta;
        let worksheet = self.model.workbook.worksheet(sheet)?;
        if delta > 0 {
            for r in row + row_count..=row + row_count + delta {
                if worksheet.is_row_hidden(r)? {
                    new_delta += 1;
                }
            }
        } else {
            for r in row + delta..row {
                if worksheet.is_row_hidden(r)? {
                    new_delta -= 1;
                }
            }
        }

        let old_merged_cells = self.model.get_merged_cells(sheet)?.to_vec();
        self.model
            .move_rows_action(sheet, row, row_count, new_delta)?;

        let mut diff_list = self.merged_cells_snapshot_diffs(sheet, old_merged_cells)?;
        diff_list.push(Diff::MoveRows {
            sheet,
            row,
            row_count,
            delta: new_delta,
        });
        self.push_diff_list(diff_list);
        self.evaluate_if_not_paused();
        Ok(())
    }

    /// Sets the width of a group of columns in a single diff list
    ///
    /// See also:
    /// * [Model::set_column_width]
    pub fn set_columns_width(
        &mut self,
        sheet: u32,
        column_start: i32,
        column_end: i32,
        width: f64,
    ) -> Result<(), String> {
        self.with_user_display_edit(true, |this| {
            this.set_columns_width_in_display_edit(sheet, column_start, column_end, width)
        })
    }

    fn set_columns_width_in_display_edit(
        &mut self,
        sheet: u32,
        column_start: i32,
        column_end: i32,
        width: f64,
    ) -> Result<(), String> {
        let mut diff_list = Vec::new();
        for column in column_start..=column_end {
            let old_value = self.model.get_column_width(sheet, column)?;
            diff_list.push(Diff::SetColumnWidth {
                sheet,
                column,
                new_value: width,
                old_value,
            });
            self.model.set_column_width(sheet, column, width)?;
        }
        self.push_diff_list(diff_list);
        Ok(())
    }

    /// Sets the hidden state of a range of columns in a single diff list
    ////
    /// See also:
    /// * [Model::set_column_hidden]
    pub fn set_columns_hidden(
        &mut self,
        sheet: u32,
        column_start: i32,
        column_end: i32,
        hidden: bool,
    ) -> Result<(), String> {
        self.with_user_display_edit(true, |this| {
            this.set_columns_hidden_in_display_edit(sheet, column_start, column_end, hidden)
        })
    }

    fn set_columns_hidden_in_display_edit(
        &mut self,
        sheet: u32,
        column_start: i32,
        column_end: i32,
        hidden: bool,
    ) -> Result<(), String> {
        let mut diff_list = Vec::new();
        for column in column_start..=column_end {
            let old_value = self
                .model
                .workbook
                .worksheet(sheet)?
                .is_column_hidden(column)?;
            diff_list.push(Diff::SetColumnHidden {
                sheet,
                column,
                new_value: hidden,
                old_value,
            });
            self.model.set_column_hidden(sheet, column, hidden)?;
        }
        // If we are hiding columns we might need to adjust the selected column
        if hidden && self.view.sheet == sheet {
            // We select the next visible column
            let mut column = column_end + 1;
            while self
                .model
                .workbook
                .worksheet(sheet)?
                .is_column_hidden(column)?
            {
                column += 1;
                if column > LAST_COLUMN {
                    break;
                }
            }
            if column > LAST_COLUMN {
                // We select the previous visible column
                column = column_start - 1;
                while self
                    .model
                    .workbook
                    .worksheet(sheet)?
                    .is_column_hidden(column)?
                {
                    column -= 1;
                    if column <= 0 {
                        // We can't find a visible column
                        column = 1;
                        break;
                    }
                }
            }
            self.set_selected_cell(1, column)?;
            self.set_selected_range(1, column, LAST_ROW, column)?;
        }
        self.push_diff_list(diff_list);
        Ok(())
    }

    /// Sets the hidden state of a range of rows in a single diff list
    ///// See also:
    /// * [Model::set_row_hidden]
    pub fn set_rows_hidden(
        &mut self,
        sheet: u32,
        row_start: i32,
        row_end: i32,
        hidden: bool,
    ) -> Result<(), String> {
        self.with_user_display_edit(true, |this| {
            this.set_rows_hidden_in_display_edit(sheet, row_start, row_end, hidden)
        })
    }

    fn set_rows_hidden_in_display_edit(
        &mut self,
        sheet: u32,
        row_start: i32,
        row_end: i32,
        hidden: bool,
    ) -> Result<(), String> {
        let mut diff_list = Vec::new();
        for row in row_start..=row_end {
            let old_value = self.model.workbook.worksheet(sheet)?.is_row_hidden(row)?;
            diff_list.push(Diff::SetRowHidden {
                sheet,
                row,
                new_value: hidden,
                old_value,
            });
            self.model.set_row_hidden(sheet, row, hidden)?;
        }
        // Select the next visible row if needed
        if hidden && self.view.sheet == sheet {
            // We select the next visible row
            let mut row = row_end + 1;
            while self.model.workbook.worksheet(sheet)?.is_row_hidden(row)? {
                row += 1;
                if row > LAST_ROW {
                    break;
                }
            }
            if row > LAST_ROW {
                // We select the previous visible row
                row = row_start - 1;
                while self.model.workbook.worksheet(sheet)?.is_row_hidden(row)? {
                    row -= 1;
                    if row <= 0 {
                        // We can't find a visible row
                        row = 1;
                        break;
                    }
                }
            }
            self.set_selected_cell(row, 1)?;
            self.set_selected_range(row, 1, row, LAST_COLUMN)?;
        }
        self.push_diff_list(diff_list);
        Ok(())
    }

    /// Sets the height of a range of rows in a single diff list
    ///
    /// See also:
    /// * [Model::set_row_height]
    pub fn set_rows_height(
        &mut self,
        sheet: u32,
        row_start: i32,
        row_end: i32,
        height: f64,
    ) -> Result<(), String> {
        self.with_user_display_edit(true, |this| {
            this.set_rows_height_in_display_edit(sheet, row_start, row_end, height)
        })
    }

    fn set_rows_height_in_display_edit(
        &mut self,
        sheet: u32,
        row_start: i32,
        row_end: i32,
        height: f64,
    ) -> Result<(), String> {
        let mut diff_list = Vec::new();
        for row in row_start..=row_end {
            let old_value = self.model.get_row_height(sheet, row)?;
            diff_list.push(Diff::SetRowHeight {
                sheet,
                row,
                new_value: height,
                old_value,
            });
            self.model.set_row_height(sheet, row, height)?;
        }
        self.push_diff_list(diff_list);
        Ok(())
    }

    /// Gets the height of a row
    ///
    /// See also:
    /// * [Model::get_row_height]
    #[inline]
    pub fn get_row_height(&self, sheet: u32, row: i32) -> Result<f64, String> {
        self.model.get_row_height(sheet, row)
    }

    /// Gets the width of a column
    ///
    /// See also:
    /// * [Model::get_column_width]
    #[inline]
    pub fn get_column_width(&self, sheet: u32, column: i32) -> Result<f64, String> {
        self.model.get_column_width(sheet, column)
    }

    /// Returns the number of frozen rows in the sheet
    ///
    /// See also:
    /// * [Model::get_frozen_rows_count()]
    #[inline]
    pub fn get_frozen_rows_count(&self, sheet: u32) -> Result<i32, String> {
        self.model.get_frozen_rows_count(sheet)
    }

    /// Returns the number of frozen columns in the sheet
    ///
    /// See also:
    /// * [Model::get_frozen_columns_count()]
    #[inline]
    pub fn get_frozen_columns_count(&self, sheet: u32) -> Result<i32, String> {
        self.model.get_frozen_columns_count(sheet)
    }

    /// Sets the number of frozen rows in sheet
    ///
    /// See also:
    /// * [Model::set_frozen_rows()]
    pub fn set_frozen_rows_count(&mut self, sheet: u32, frozen_rows: i32) -> Result<(), String> {
        self.with_user_display_edit(true, |this| {
            this.set_frozen_rows_count_in_display_edit(sheet, frozen_rows)
        })
    }

    fn set_frozen_rows_count_in_display_edit(
        &mut self,
        sheet: u32,
        frozen_rows: i32,
    ) -> Result<(), String> {
        let old_value = self.model.get_frozen_rows_count(sheet)?;
        self.push_diff_list(vec![Diff::SetFrozenRowsCount {
            sheet,
            new_value: frozen_rows,
            old_value,
        }]);
        self.model.set_frozen_rows(sheet, frozen_rows)
    }

    /// Sets the number of frozen columns in sheet
    ///
    /// See also:
    /// * [Model::set_frozen_columns()]
    pub fn set_frozen_columns_count(
        &mut self,
        sheet: u32,
        frozen_columns: i32,
    ) -> Result<(), String> {
        self.with_user_display_edit(true, |this| {
            this.set_frozen_columns_count_in_display_edit(sheet, frozen_columns)
        })
    }

    fn set_frozen_columns_count_in_display_edit(
        &mut self,
        sheet: u32,
        frozen_columns: i32,
    ) -> Result<(), String> {
        let old_value = self.model.get_frozen_columns_count(sheet)?;
        self.push_diff_list(vec![Diff::SetFrozenColumnsCount {
            sheet,
            new_value: frozen_columns,
            old_value,
        }]);
        self.model.set_frozen_columns(sheet, frozen_columns)
    }

    /// Paste `styles` in the selected area
    pub fn on_paste_styles(&mut self, styles: &[Vec<Style>]) -> Result<(), String> {
        self.with_user_display_edit(true, |this| this.on_paste_styles_in_display_edit(styles))
    }

    fn on_paste_styles_in_display_edit(&mut self, styles: &[Vec<Style>]) -> Result<(), String> {
        let styles_height = styles.len() as i32;
        let styles_width = styles[0].len() as i32;
        let sheet = self.view.sheet;
        let range = self.sheet_view(sheet)?.range;

        // If the pasted area is smaller than the selected area we increase it
        let [row_start, column_start, row_end, column_end] = range;
        let last_row = row_end.max(row_start + styles_height - 1);
        let last_column = column_end.max(column_start + styles_width - 1);

        let mut diff_list = Vec::new();
        for row in row_start..=last_row {
            for column in column_start..=last_column {
                let row_index = ((row - row_start) % styles_height) as usize;
                let column_index = ((column - column_start) % styles_width) as usize;
                let style = &styles[row_index][column_index];
                let old_value = self.model.get_cell_style_or_none(sheet, row, column)?;
                self.model.set_cell_style(sheet, row, column, style)?;
                diff_list.push(Diff::SetCellStyle {
                    sheet,
                    row,
                    column,
                    old_value: Box::new(old_value),
                    new_value: Box::new(style.clone()),
                });
            }
        }
        self.push_diff_list(diff_list);

        // select the pasted range
        let view = self.sheet_view_mut(sheet)?;
        view.range = [row_start, column_start, last_row, last_column];
        view.focus_row = last_row;
        view.focus_column = last_column;
        Ok(())
    }

    // Updates the style of a cell, adding the new style to the diff list
    fn update_single_cell_style(
        &mut self,
        sheet: u32,
        row: i32,
        column: i32,
        style_path: &str,
        value: &str,
        diff_list: &mut Vec<Diff>,
    ) -> Result<(), String> {
        // This is the value in the cell itself
        let old_value = self.model.get_cell_style_or_none(sheet, row, column)?;

        // This takes into account row or column styles. We use the base style (no CF overlay)
        // because we are writing back a persistent style, not a transient CF result.
        let old_style = self.model.get_style_for_cell(sheet, row, column)?;
        let new_style = update_style(&old_style, style_path, value)?;
        self.model.set_cell_style(sheet, row, column, &new_style)?;
        diff_list.push(Diff::SetCellStyle {
            sheet,
            row,
            column,
            old_value: Box::new(old_value),
            new_value: Box::new(new_style),
        });
        Ok(())
    }

    /// Updates the range with a cell style.
    /// See also:
    /// * [Model::set_cell_style]
    pub fn update_range_style(
        &mut self,
        range: &Area,
        style_path: &str,
        value: &str,
    ) -> Result<(), String> {
        self.with_user_display_edit(true, |this| {
            this.update_range_style_in_display_edit(range, style_path, value)
        })
    }

    fn update_range_style_in_display_edit(
        &mut self,
        range: &Area,
        style_path: &str,
        value: &str,
    ) -> Result<(), String> {
        let sheet = range.sheet;
        let mut diff_list = Vec::new();
        if range.row == 1 && range.height == LAST_ROW {
            // Full columns
            let styled_rows = &self.model.workbook.worksheet(sheet)?.rows.clone();
            // We need all the rows in the column to update the style
            // NB: This is too much, this is all the rows that have values
            let data_rows: Vec<i32> = self.model.workbook.worksheet(sheet)?.sheet_data.rows();
            for column in range.column..range.column + range.width {
                // we set the style of the full column
                let old_style = self.model.get_column_style(sheet, column)?;
                let style = match old_style.as_ref() {
                    Some(s) => s,
                    None => &Style::default(),
                };
                let style = update_style(style, style_path, value)?;
                self.model.set_column_style(sheet, column, &style)?;
                diff_list.push(Diff::SetColumnStyle {
                    sheet,
                    column,
                    old_value: Box::new(old_style),
                    new_value: Box::new(style),
                });

                // We need to update the styles in all cells that have a row style
                for row_s in styled_rows.iter() {
                    let row = row_s.r;
                    self.update_single_cell_style(
                        sheet,
                        row,
                        column,
                        style_path,
                        value,
                        &mut diff_list,
                    )?;
                }

                // Update style in all cells that have different styles
                // FIXME: We need a better way to transverse of cells in a column
                for &row in &data_rows {
                    if self
                        .model
                        .workbook
                        .worksheet(sheet)?
                        .cell(row, column)
                        .is_some()
                    {
                        // If the cell has non empty content it will always have some style
                        self.update_single_cell_style(
                            sheet,
                            row,
                            column,
                            style_path,
                            value,
                            &mut diff_list,
                        )?;
                    }
                }
            }
        } else if range.column == 1 && range.width == LAST_COLUMN {
            // Full rows
            let styled_columns = &self.model.workbook.worksheet(sheet)?.cols.clone();
            for row in range.row..range.row + range.height {
                // Now update style in all cells that are not empty
                let columns: Vec<i32> = self
                    .model
                    .workbook
                    .worksheet(sheet)?
                    .sheet_data
                    .columns_in_row(row);
                for column in columns {
                    self.update_single_cell_style(
                        sheet,
                        row,
                        column,
                        style_path,
                        value,
                        &mut diff_list,
                    )?;
                }

                // We need to go through all the cells that have a column style and merge the styles
                for col in styled_columns.iter() {
                    for column in col.min..col.max + 1 {
                        self.update_single_cell_style(
                            sheet,
                            row,
                            column,
                            style_path,
                            value,
                            &mut diff_list,
                        )?;
                    }
                }

                // Finally update the style of the row
                let old_style = self.model.get_row_style(sheet, row)?;
                let style = match old_style.as_ref() {
                    Some(s) => s,
                    None => &Style::default(),
                };
                let style = update_style(style, style_path, value)?;
                self.model.set_row_style(sheet, row, &style)?;
                diff_list.push(Diff::SetRowStyle {
                    sheet,
                    row,
                    old_value: Box::new(old_style),
                    new_value: Box::new(style),
                });
            }
        } else {
            for row in range.row..range.row + range.height {
                for column in range.column..range.column + range.width {
                    self.update_single_cell_style(
                        sheet,
                        row,
                        column,
                        style_path,
                        value,
                        &mut diff_list,
                    )?;
                }
            }
        }
        self.push_diff_list(diff_list);
        Ok(())
    }

    /// Returns the style for a cell
    ///
    /// Cells share a border, so the left border of B1 is the right border of A1
    /// In the object structure the borders of the cells might be difference,
    /// We always pick the "heaviest" border.
    ///
    /// See also:
    /// * [Model::get_style_for_cell]
    pub fn get_cell_style(&self, sheet: u32, row: i32, column: i32) -> Result<Style, String> {
        let mut style = self.model.get_style_for_cell(sheet, row, column)?;

        // We need to check if the adjacent cells have a "heavier" border
        let border_top = if row > 1 {
            self.model
                .get_style_for_cell(sheet, row - 1, column)?
                .border
                .bottom
        } else {
            None
        };

        let border_right = if column < LAST_COLUMN {
            self.model
                .get_style_for_cell(sheet, row, column + 1)?
                .border
                .left
        } else {
            None
        };

        let border_bottom = if row < LAST_ROW {
            self.model
                .get_style_for_cell(sheet, row + 1, column)?
                .border
                .top
        } else {
            None
        };

        let border_left = if column > 1 {
            self.model
                .get_style_for_cell(sheet, row, column - 1)?
                .border
                .right
        } else {
            None
        };

        if is_max_border(style.border.top.as_ref(), border_top.as_ref()) {
            style.border.top = border_top;
        }

        if is_max_border(style.border.right.as_ref(), border_right.as_ref()) {
            style.border.right = border_right;
        }

        if is_max_border(style.border.bottom.as_ref(), border_bottom.as_ref()) {
            style.border.bottom = border_bottom;
        }

        if is_max_border(style.border.left.as_ref(), border_left.as_ref()) {
            style.border.left = border_left;
        }

        Ok(style)
    }

    /// Returns the full extended style for a cell, including any conditional formatting overlay.
    ///
    /// Identical border-adjacency logic as [`Self::get_cell_style`] but applied to the CF-overlaid style.
    /// Use this when you need icon-set or data-bar decorations in addition to the base style.
    pub fn get_extended_cell_style(
        &self,
        sheet: u32,
        row: i32,
        column: i32,
    ) -> Result<ExtendedStyle, String> {
        let mut extended = self.model.get_extended_style_for_cell(sheet, row, column)?;

        let border_top = if row > 1 {
            self.model
                .get_style_for_cell(sheet, row - 1, column)?
                .border
                .bottom
        } else {
            None
        };

        let border_right = if column < LAST_COLUMN {
            self.model
                .get_style_for_cell(sheet, row, column + 1)?
                .border
                .left
        } else {
            None
        };

        let border_bottom = if row < LAST_ROW {
            self.model
                .get_style_for_cell(sheet, row + 1, column)?
                .border
                .top
        } else {
            None
        };

        let border_left = if column > 1 {
            self.model
                .get_style_for_cell(sheet, row, column - 1)?
                .border
                .right
        } else {
            None
        };

        if is_max_border(extended.style.border.top.as_ref(), border_top.as_ref()) {
            extended.style.border.top = border_top;
        }

        if is_max_border(extended.style.border.right.as_ref(), border_right.as_ref()) {
            extended.style.border.right = border_right;
        }

        if is_max_border(
            extended.style.border.bottom.as_ref(),
            border_bottom.as_ref(),
        ) {
            extended.style.border.bottom = border_bottom;
        }

        if is_max_border(extended.style.border.left.as_ref(), border_left.as_ref()) {
            extended.style.border.left = border_left;
        }

        Ok(extended)
    }

    /// Returns information about the sheets
    ///
    /// See also:
    /// * [Model::get_worksheets_properties]
    #[inline]
    pub fn get_worksheets_properties(&self) -> Vec<SheetProperties> {
        self.model.get_worksheets_properties()
    }

    /// Identifies a worksheet for the lifetime of this model instance.
    pub fn get_worksheet_instance_id(&self, index: usize) -> Option<u64> {
        self.model.worksheet_instances.get(index)
    }

    /// Remembers a range of the worksheet at index `sheet` for this model
    /// instance. The anchor follows its cells through row and column inserts,
    /// deletes and moves, local or from another user, and through undo and
    /// redo. It is not saved and not part of the history: release it with
    /// [UserModel::release_range_anchor] when it is no longer needed.
    pub fn create_range_anchor(
        &mut self,
        sheet: u32,
        row_start: i32,
        column_start: i32,
        row_end: i32,
        column_end: i32,
    ) -> Result<u32, String> {
        self.model
            .create_range_anchor(sheet, row_start, column_start, row_end, column_end)
    }

    /// Where the anchor is now, or `None` after its worksheet was deleted,
    /// all its rows or columns left the grid, or it was released.
    pub fn get_range_anchor(&self, anchor: u32) -> Option<RangeAnchorPosition> {
        self.model.get_range_anchor(anchor)
    }

    /// Forgets the anchor. Unknown anchors are ignored.
    pub fn release_range_anchor(&mut self, anchor: u32) {
        self.model.release_range_anchor(anchor);
    }

    /// Sets the workbook theme.
    pub fn set_theme(&mut self, theme: Theme) {
        let old_value = self.model.workbook.theme.clone();
        let new_value = theme.clone();
        self.model.set_theme(theme);
        self.push_diff_list(vec![Diff::SetTheme {
            old_value: Box::new(old_value),
            new_value: Box::new(new_value),
        }]);
    }

    /// Returns the current workbook theme.
    pub fn get_theme(&self) -> Theme {
        self.model.get_theme()
    }

    /// Resolves a `Color` value to a CSS hex string using the current workbook theme.
    /// Returns an empty string for `Color::None`.
    pub fn resolve_color(&self, color: &Color) -> String {
        color.to_rgb(&self.model.workbook.theme)
    }

    /// Set the gid lines in the worksheet to visible (`true`) or hidden (`false`)
    pub fn set_show_grid_lines(&mut self, sheet: u32, show_grid_lines: bool) -> Result<(), String> {
        self.with_user_display_edit(true, |this| {
            this.set_show_grid_lines_in_display_edit(sheet, show_grid_lines)
        })
    }

    fn set_show_grid_lines_in_display_edit(
        &mut self,
        sheet: u32,
        show_grid_lines: bool,
    ) -> Result<(), String> {
        let old_value = self.model.workbook.worksheet(sheet)?.show_grid_lines;
        self.model.set_show_grid_lines(sheet, show_grid_lines)?;

        self.push_diff_list(vec![Diff::SetShowGridLines {
            sheet,
            new_value: show_grid_lines,
            old_value,
        }]);
        Ok(())
    }

    /// Returns true in the grid lines for
    pub fn get_show_grid_lines(&self, sheet: u32) -> Result<bool, String> {
        Ok(self.model.workbook.worksheet(sheet)?.show_grid_lines)
    }

    /// Returns the largest column in the row less than a column whose cell has a non empty value.
    /// If there are none it returns `None`.
    /// This is useful when rendering a part of a worksheet to know which cells spill over
    pub fn get_last_non_empty_in_row_before_column(
        &self,
        sheet: u32,
        row: i32,
        column: i32,
    ) -> Result<Option<i32>, String> {
        let worksheet = self.model.workbook.worksheet(sheet)?;
        let mut last_column = None;
        // From left to right
        for (col, cell) in worksheet.sheet_data.cells_in_row(row) {
            if col < column {
                if matches!(*cell, Cell::EmptyCell { .. }) {
                    continue;
                }
                last_column = Some(col);
            }
        }
        Ok(last_column)
    }

    /// Returns the smallest column in the row larger than "column" whose cell has a non empty value.
    /// If there are none it returns `None`.
    /// This is useful when rendering a part of a worksheet to know which cells spill over
    pub fn get_first_non_empty_in_row_after_column(
        &self,
        sheet: u32,
        row: i32,
        column: i32,
    ) -> Result<Option<i32>, String> {
        let worksheet = self.model.workbook.worksheet(sheet)?;
        // From left to right
        for (col, cell) in worksheet.sheet_data.cells_in_row(row) {
            if col > column {
                if matches!(*cell, Cell::EmptyCell { .. }) {
                    continue;
                }
                return Ok(Some(col));
            }
        }
        Ok(None)
    }

    /// Returns the geometric structure of a cell
    pub fn get_cell_array_structure(
        &self,
        sheet: u32,
        row: i32,
        column: i32,
    ) -> Result<CellArrayStructure, String> {
        let cell = self
            .model
            .workbook
            .worksheet(sheet)?
            .cell(row, column)
            .map(Cow::into_owned)
            .unwrap_or_default();
        match cell {
            Cell::EmptyCell { .. }
            | Cell::BooleanCell { .. }
            | Cell::NumberCell { .. }
            | Cell::ErrorCell { .. }
            | Cell::SharedString { .. }
            | Cell::CellFormula { .. } => Ok(CellArrayStructure::SingleCell),
            Cell::SpillCell { a, .. } => {
                let (m_row, m_column) = a;
                let m_cell = self
                    .model
                    .workbook
                    .worksheet(sheet)?
                    .cell(m_row, m_column)
                    .map(Cow::into_owned)
                    .unwrap_or_default();
                let (width, height, is_dynamic) = match m_cell {
                    Cell::ArrayFormula {
                        r,
                        kind: ArrayKind::Dynamic,
                        ..
                    } => (r.0, r.1, true),
                    Cell::ArrayFormula {
                        r,
                        kind: ArrayKind::Cse,
                        ..
                    } => (r.0, r.1, false),
                    _ => return Err("Invalid structure".to_string()),
                };
                if is_dynamic {
                    Ok(CellArrayStructure::DynamicChild(
                        m_row, m_column, width, height,
                    ))
                } else {
                    Ok(CellArrayStructure::ArrayChild(
                        m_row, m_column, width, height,
                    ))
                }
            }
            Cell::ArrayFormula {
                r,
                kind: ArrayKind::Dynamic,
                ..
            } => Ok(CellArrayStructure::DynamicAnchor(r.0, r.1)),
            Cell::ArrayFormula {
                r,
                kind: ArrayKind::Cse,
                ..
            } => Ok(CellArrayStructure::ArrayAnchor(r.0, r.1)),
        }
    }

    /// Sets an array formula in the given range.
    pub fn set_user_array_formula(
        &mut self,
        sheet: u32,
        row: i32,
        column: i32,
        width: i32,
        height: i32,
        formula: &str,
    ) -> Result<(), String> {
        self.with_user_display_edit(true, |this| {
            this.set_user_array_formula_in_display_edit(sheet, row, column, width, height, formula)
        })
    }

    fn set_user_array_formula_in_display_edit(
        &mut self,
        sheet: u32,
        row: i32,
        column: i32,
        width: i32,
        height: i32,
        formula: &str,
    ) -> Result<(), String> {
        let area = Area {
            sheet,
            row,
            column,
            width,
            height,
        };
        super::array_replay::validate_portable_snapshot_area(&self.model, &area)?;
        let old_values =
            self.capture_area_values(&area, super::clipboard::SpillCapture::OmitDynamic)?;
        self.model.set_authored_array_formula(&area, formula)?;
        self.push_cell_diffs(vec![Diff::SetArrayValue {
            sheet,
            row,
            column,
            width,
            height,
            new_value: formula.to_string(),
            old_values,
        }])?;
        self.evaluate_if_not_paused();
        Ok(())
    }

    /// Returns the list of defined names
    pub fn get_defined_name_list(&self) -> Vec<DefinedNameEntry> {
        self.model.get_defined_name_list()
    }

    /// Delete an existing defined name
    pub fn delete_defined_name(&mut self, name: &str, scope: Option<u32>) -> Result<(), String> {
        self.with_user_display_edit(true, |this| {
            this.delete_defined_name_in_display_edit(name, scope)
        })
    }

    fn delete_defined_name_in_display_edit(
        &mut self,
        name: &str,
        scope: Option<u32>,
    ) -> Result<(), String> {
        let defined_name = self.model.get_defined_name(name, scope)?;
        let diff_list = vec![Diff::DeleteDefinedName {
            name: name.to_string(),
            scope,
            old_value: defined_name.formula.clone(),
            old_hidden: defined_name.hidden,
            old_comment: defined_name.comment.clone(),
        }];
        self.push_diff_list(diff_list);
        self.model.delete_defined_name(name, scope)?;
        self.evaluate_if_not_paused();
        Ok(())
    }

    /// Creates a new defined name. See [`DefinedNameEntry`] for the meaning
    /// of the fields.
    pub fn new_defined_name(&mut self, entry: DefinedNameEntry) -> Result<(), String> {
        self.with_user_display_edit(true, |this| this.new_defined_name_in_display_edit(entry))
    }

    fn new_defined_name_in_display_edit(&mut self, entry: DefinedNameEntry) -> Result<(), String> {
        let DefinedNameEntry {
            name,
            scope,
            hidden,
            comment,
            ..
        } = entry.clone();
        self.model.new_defined_name(entry)?;
        // A name defined as a LAMBDA is stored as a named function
        if let Ok(function) = self.model.get_named_function(&name, scope) {
            let function = Box::new(self.model.named_function_entry(function, false));
            self.push_diff_list(vec![Diff::CreateNamedFunction { function }]);
            self.evaluate_if_not_paused();
            return Ok(());
        }
        // Diffs store the internal (English) formula so undo/redo replays
        // correctly regardless of the active language at replay time. A
        // just-created name is guaranteed to be retrievable, so propagate any
        // (unexpected) error rather than masking it with a localized formula.
        let value = self.model.get_defined_name_formula(&name, scope)?;
        let diff_list = vec![Diff::CreateDefinedName {
            name,
            scope,
            value,
            hidden,
            comment,
        }];
        self.push_diff_list(diff_list);
        self.evaluate_if_not_paused();
        Ok(())
    }

    /// Returns the list of named functions
    pub fn get_named_function_list(&self) -> Vec<NamedFunctionEntry> {
        self.model.get_named_function_list()
    }

    /// Creates a new named function. See [`NamedFunctionEntry`] for the
    /// meaning of the fields.
    pub fn new_named_function(&mut self, entry: NamedFunctionEntry) -> Result<(), String> {
        self.with_user_display_edit(true, |this| this.new_named_function_in_display_edit(entry))
    }

    fn new_named_function_in_display_edit(
        &mut self,
        entry: NamedFunctionEntry,
    ) -> Result<(), String> {
        let name = entry.name.clone();
        let scope = entry.scope;
        self.model.new_named_function(entry)?;
        let function = self.model.get_named_function(&name, scope)?;
        let function = Box::new(self.model.named_function_entry(function, false));
        self.push_diff_list(vec![Diff::CreateNamedFunction { function }]);
        self.evaluate_if_not_paused();
        Ok(())
    }

    /// Deletes an existing named function
    pub fn delete_named_function(&mut self, name: &str, scope: Option<u32>) -> Result<(), String> {
        self.with_user_display_edit(true, |this| {
            this.delete_named_function_in_display_edit(name, scope)
        })
    }

    fn delete_named_function_in_display_edit(
        &mut self,
        name: &str,
        scope: Option<u32>,
    ) -> Result<(), String> {
        let function = self.model.get_named_function(name, scope)?;
        let function = Box::new(self.model.named_function_entry(function, false));
        self.push_diff_list(vec![Diff::DeleteNamedFunction { function }]);
        self.model.delete_named_function(name, scope)?;
        self.evaluate_if_not_paused();
        Ok(())
    }

    /// Replaces the named function `name` with scope `scope` by `new`: every
    /// field of the function takes the value in `new`.
    pub fn update_named_function(
        &mut self,
        name: &str,
        scope: Option<u32>,
        new: NamedFunctionEntry,
    ) -> Result<(), String> {
        self.with_user_display_edit(true, |this| {
            this.update_named_function_in_display_edit(name, scope, new)
        })
    }

    fn update_named_function_in_display_edit(
        &mut self,
        name: &str,
        scope: Option<u32>,
        new: NamedFunctionEntry,
    ) -> Result<(), String> {
        // Both entries in the diff carry the internal (English) body so
        // undo/redo replays correctly regardless of the active language.
        let old = Box::new(
            self.model
                .named_function_entry(self.model.get_named_function(name, scope)?, false),
        );
        let new_name = new.name.clone();
        let new_scope = new.scope;
        self.with_replay_formula_rename(old.name != new.name, false, |model| {
            model.update_named_function(name, scope, new)
        })?;
        let new = Box::new(
            self.model
                .named_function_entry(self.model.get_named_function(&new_name, new_scope)?, false),
        );
        self.push_diff_list(vec![Diff::UpdateNamedFunction { old, new }]);
        self.evaluate_if_not_paused();
        Ok(())
    }

    /// Checks a named function being created or, when `current` is the
    /// (name, scope) it replaces, edited. See [`Model::check_named_function`].
    pub fn check_named_function(
        &mut self,
        entry: &NamedFunctionEntry,
        current: Option<(&str, Option<u32>)>,
    ) -> NamedFunctionCheck {
        self.model.check_named_function(entry, current)
    }

    /// The number of cells whose formula uses the named function
    pub fn named_function_usage_count(
        &self,
        name: &str,
        scope: Option<u32>,
    ) -> Result<usize, String> {
        self.model.named_function_usage_count(name, scope)
    }

    /// Replaces the defined name `name` with scope `scope` by `new`: every
    /// field of the name takes the value in `new`.
    pub fn update_defined_name(
        &mut self,
        name: &str,
        scope: Option<u32>,
        new: DefinedNameEntry,
    ) -> Result<(), String> {
        self.with_user_display_edit(true, |this| {
            this.update_defined_name_in_display_edit(name, scope, new)
        })
    }

    fn update_defined_name_in_display_edit(
        &mut self,
        name: &str,
        scope: Option<u32>,
        new: DefinedNameEntry,
    ) -> Result<(), String> {
        // Both formulas in the diff are stored internally (in English) so
        // undo/redo replays correctly regardless of the active language.
        let old_defined_name = self
            .model
            .get_defined_name(name, scope)
            .map_err(|_| "General: Failed to get old name")?;
        let old_formula = old_defined_name.formula.clone();
        let old_hidden = old_defined_name.hidden;
        let old_comment = old_defined_name.comment.clone();
        let DefinedNameEntry {
            name: new_name,
            scope: new_scope,
            hidden: new_hidden,
            comment: new_comment,
            ..
        } = new.clone();
        self.with_replay_formula_rename(old_defined_name.name != new.name, false, |model| {
            model.update_defined_name(name, scope, new)
        })?;
        // A name updated to a LAMBDA is a named function from now on: the
        // defined name is gone and a function was created.
        if let Ok(function) = self.model.get_named_function(&new_name, new_scope) {
            let function = Box::new(self.model.named_function_entry(function, false));
            self.push_diff_list(vec![
                Diff::DeleteDefinedName {
                    name: name.to_string(),
                    scope,
                    old_value: old_formula,
                    old_hidden,
                    old_comment,
                },
                Diff::CreateNamedFunction { function },
            ]);
            self.evaluate_if_not_paused();
            return Ok(());
        }
        // Read back the canonical (English) formula that was just stored so the
        // diff stays canonical; a successful update guarantees it is retrievable.
        let new_formula_internal = self.model.get_defined_name_formula(&new_name, new_scope)?;
        let diff_list = vec![Diff::UpdateDefinedName {
            name: name.to_string(),
            scope,
            old_formula,
            old_hidden,
            old_comment,
            new_name,
            new_scope,
            new_formula: new_formula_internal,
            new_hidden,
            new_comment,
        }];
        self.push_diff_list(diff_list);
        self.evaluate_if_not_paused();
        Ok(())
    }

    /// validates a new defined name
    pub fn is_valid_defined_name(
        &mut self,
        name: &str,
        scope: Option<u32>,
        formula: &str,
    ) -> Result<Option<u32>, String> {
        self.model.is_valid_defined_name(name, scope, formula)
    }

    /// Sets the timezone and calculates once. Changed values are rejected while
    /// paused or when enabled iteration settings are invalid; history is unchanged.
    pub fn set_timezone(&mut self, timezone: &str) -> Result<(), String> {
        if self.get_timezone() == timezone {
            return Ok(());
        }
        self.with_user_display_edit(true, |this| this.set_timezone_in_display_edit(timezone))
    }

    fn set_timezone_in_display_edit(&mut self, timezone: &str) -> Result<(), String> {
        if self.get_timezone() == timezone {
            return Ok(());
        }
        if self.pause_evaluation {
            return Err("Cannot change timezone while evaluation is paused".into());
        }
        let old_value = self.get_timezone();
        self.model.set_timezone(timezone)?;
        let diff_list = vec![Diff::SetTimezone {
            old_value,
            new_value: timezone.to_string(),
        }];
        self.push_diff_list(diff_list);
        Ok(())
    }

    /// Sets the locale and calculates once. Changed values are rejected while
    /// paused or when enabled iteration settings are invalid; history is unchanged.
    pub fn set_locale(&mut self, locale: &str) -> Result<(), String> {
        if self.get_locale() == locale {
            return Ok(());
        }
        self.with_user_display_edit(true, |this| this.set_locale_in_display_edit(locale))
    }

    fn set_locale_in_display_edit(&mut self, locale: &str) -> Result<(), String> {
        if self.get_locale() == locale {
            return Ok(());
        }
        if self.pause_evaluation {
            return Err("Cannot change locale while evaluation is paused".into());
        }
        let old_value = self.get_locale();
        self.model.set_locale(locale)?;
        let diff_list = vec![Diff::SetLocale {
            old_value,
            new_value: locale.to_string(),
        }];
        self.push_diff_list(diff_list);
        Ok(())
    }

    /// Returns the cell the workbook focuses on when it is opened, as
    /// `(sheet, row, column)`, or `None` if the setting is off.
    ///
    /// See also:
    /// * [Model::get_focus_on_open]
    pub fn get_focus_on_open(&self) -> Option<(u32, i32, i32)> {
        self.model.get_focus_on_open()
    }

    /// Sets the cell the workbook focuses on when it is opened, as
    /// `(sheet, row, column)`. With `None` the workbook opens on its first
    /// visible sheet with A1 selected.
    ///
    /// See also:
    /// * [Model::set_focus_on_open]
    pub fn set_focus_on_open(&mut self, focus: Option<(u32, i32, i32)>) -> Result<(), String> {
        let old_value = self.model.workbook.settings.focus_on_open;
        self.model.set_focus_on_open(focus)?;
        let new_value = self.model.workbook.settings.focus_on_open;
        if old_value != new_value {
            self.push_diff_list(vec![Diff::SetFocusOnOpen {
                old_value,
                new_value,
            }]);
        }
        Ok(())
    }

    /// Returns the date system of the workbook
    ///
    /// See also:
    /// * [Model::get_date_system]
    pub fn get_date_system(&self) -> DateSystem {
        self.model.get_date_system()
    }

    /// Sets the date system of the workbook. The stored values do not change,
    /// so existing dates are read in the new system. Like locale and timezone,
    /// a change is rejected while paused or when enabled iteration settings
    /// are invalid; history is then unchanged.
    ///
    /// See also:
    /// * [Model::set_date_system]
    pub fn set_date_system(&mut self, date_system: DateSystem) -> Result<(), String> {
        if self.model.get_date_system() == date_system {
            return Ok(());
        }
        self.with_user_display_edit(true, |this| {
            this.set_date_system_in_display_edit(date_system)
        })
    }

    fn set_date_system_in_display_edit(&mut self, date_system: DateSystem) -> Result<(), String> {
        let old_value = self.model.get_date_system();
        if old_value == date_system {
            return Ok(());
        }
        if self.pause_evaluation {
            return Err("Cannot change calculation context while evaluation is paused".into());
        }
        self.model.set_date_system(date_system)?;
        self.push_diff_list(vec![Diff::SetDateSystem {
            old_value,
            new_value: date_system,
        }]);
        Ok(())
    }

    /// Sets the iterative calculation settings of the workbook. See [Model::set_iterative_calculation]
    pub fn set_iterative_calculation(
        &mut self,
        enabled: bool,
        maximum_iterations: u32,
        maximum_change: f64,
    ) -> Result<(), String> {
        self.with_user_display_edit(true, |this| {
            this.set_iterative_calculation_in_display_edit(
                enabled,
                maximum_iterations,
                maximum_change,
            )
        })
    }

    fn set_iterative_calculation_in_display_edit(
        &mut self,
        enabled: bool,
        maximum_iterations: u32,
        maximum_change: f64,
    ) -> Result<(), String> {
        IterativeCalculation {
            enabled,
            maximum_iterations,
            maximum_change,
        }
        .validate()?;
        let diff_list = vec![Diff::SetIterativeCalculation {
            old_value: self.get_iterative_calculation(),
            new_value: IterativeCalculation {
                enabled,
                maximum_iterations,
                maximum_change,
            },
        }];
        self.push_diff_list(diff_list);
        self.model.set_iterative_calculation_without_evaluation(
            enabled,
            maximum_iterations,
            maximum_change,
        )?;
        self.evaluate_if_not_paused();
        Ok(())
    }

    /// Require two completed passes for circular convergence (default true).
    /// This local runtime option is not saved, sent as a diff, or added to history.
    /// A change evaluates once unless evaluation is paused; the same value is a no-op.
    pub fn set_require_two_iterative_passes(&mut self, required: bool) {
        if self.model.update_require_two_iterative_passes(required) && !self.pause_evaluation {
            self.model.evaluate();
        }
    }

    /// Whether circular convergence requires two completed passes (default true).
    pub fn get_require_two_iterative_passes(&self) -> bool {
        self.model.get_require_two_iterative_passes()
    }

    /// Gets the iterative calculation settings of the workbook
    pub fn get_iterative_calculation(&self) -> IterativeCalculation {
        self.model.get_iterative_calculation()
    }

    /// Gets the timezone of the model
    pub fn get_timezone(&self) -> String {
        self.model.get_timezone()
    }

    /// Gets the locale of the model
    pub fn get_locale(&self) -> String {
        self.model.get_locale()
    }

    /// Get the language for the model
    pub fn get_language(&self) -> String {
        self.model.get_language()
    }

    /// Sets the language for the model
    pub fn set_language(&mut self, language: &str) -> Result<(), String> {
        self.model.set_language(language)
    }

    /// Gets the formatting settings for the model
    pub fn get_fmt_settings(&self) -> FmtSettings {
        self.model.get_fmt_settings()
    }

    // **** Private methods ****** //

    /// Returns a snapshot diff of the merged cells of the sheet when the
    /// current list differs from `old_merged_cells`, and nothing otherwise.
    ///
    /// Structural actions (insert, delete or move of rows and columns) displace
    /// merged ranges on their own when they are (re)played, but their undo
    /// cannot always reconstruct the original ranges (a fully deleted merge is
    /// gone, deleting rows above a merge and re-inserting them displaces it).
    /// The snapshot has `old_value == new_value` — a no-op when applied — and
    /// must go *before* the structural diff in the list, so that on undo
    /// (replayed in reverse) it runs last and restores the exact original list.
    pub(super) fn merged_cells_snapshot_diffs(
        &self,
        sheet: u32,
        old_merged_cells: Vec<MergedCell>,
    ) -> Result<Vec<Diff>, String> {
        if self.model.get_merged_cells(sheet)? != old_merged_cells.as_slice() {
            Ok(vec![Diff::SetMergedCells {
                sheet,
                old_value: old_merged_cells.clone(),
                new_value: old_merged_cells,
            }])
        } else {
            Ok(vec![])
        }
    }

    pub(super) fn push_cell_diffs(&mut self, mut diff_list: DiffList) -> Result<(), String> {
        super::array_replay::record_metadata(&self.model, &mut diff_list, Vec::new())?;
        self.push_diff_list(diff_list);
        Ok(())
    }

    pub(crate) fn push_diff_list(&mut self, diff_list: DiffList) {
        self.send_queue.push(QueueDiffs {
            r#type: DiffType::Redo,
            list: diff_list.clone(),
        });
        self.history.push(diff_list);
    }

    pub(super) fn evaluate_if_not_paused(&mut self) {
        if !self.pause_evaluation {
            self.model.evaluate();
        } else {
            self.model.invalidate_calculation();
        }
    }
}

#[cfg(test)]
mod tests {
    use crate::{
        types::{HorizontalAlignment, VerticalAlignment},
        user_model::common::{horizontal, selected_sheet_after_move, vertical},
    };

    #[test]
    fn test_selected_sheet_after_move() {
        // The moved sheet is followed to its destination.
        assert_eq!(selected_sheet_after_move(0, 0, 2), 2);
        assert_eq!(selected_sheet_after_move(3, 3, 0), 0);

        // A sheet between the source and destination shifts by one.
        // [A,B,C,D], select C (2), move A (0) -> 2 => [B,C,A,D], C is at 1.
        assert_eq!(selected_sheet_after_move(2, 0, 2), 1);
        // [A,B,C,D], select A (0), move C (2) -> 0 => [C,A,B,D], A is at 1.
        assert_eq!(selected_sheet_after_move(0, 2, 0), 1);

        // A sheet outside the moved span keeps its index.
        // [A,B,C,D], select D (3), move B (1) -> 2 => [A,C,B,D], D still at 3.
        assert_eq!(selected_sheet_after_move(3, 1, 2), 3);
    }

    #[test]
    fn test_vertical() {
        let all = vec![
            VerticalAlignment::Bottom,
            VerticalAlignment::Center,
            VerticalAlignment::Distributed,
            VerticalAlignment::Justify,
            VerticalAlignment::Top,
        ];
        for a in all {
            assert_eq!(vertical(&format!("{a}")), Ok(a));
        }
    }

    #[test]
    fn test_horizontal() {
        let all = vec![
            HorizontalAlignment::Center,
            HorizontalAlignment::CenterContinuous,
            HorizontalAlignment::Distributed,
            HorizontalAlignment::Fill,
            HorizontalAlignment::General,
            HorizontalAlignment::Justify,
            HorizontalAlignment::Left,
            HorizontalAlignment::Right,
        ];
        for a in all {
            assert_eq!(horizontal(&format!("{a}")), Ok(a));
        }
    }
}
