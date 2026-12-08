#![allow(clippy::unwrap_used)]
use crate::{types::Color, HistoryConflict, LocalReplayError, UserModel};

use crate::{constants::DEFAULT_COLUMN_WIDTH, test::user_model::util::new_empty_user_model};

#[test]
fn add_undo_redo() {
    let mut model = new_empty_user_model();
    model.new_sheet().unwrap();
    model.set_user_input(1, 1, 1, "=1 + 1").unwrap();
    model.set_user_input(1, 1, 2, "=A1*3").unwrap();
    model
        .set_columns_width(1, 5, 5, 5.0 * DEFAULT_COLUMN_WIDTH)
        .unwrap();
    model.new_sheet().unwrap();
    model.set_user_input(2, 1, 1, "=Sheet2!B1").unwrap();

    model.undo().unwrap();
    model.undo().unwrap();

    assert!(model.get_formatted_cell_value(2, 1, 1).is_err());

    model.redo().unwrap();
    model.redo().unwrap();

    assert_eq!(model.get_formatted_cell_value(2, 1, 1), Ok("6".to_string()));

    model.delete_sheet(1).unwrap();
}

#[test]
fn set_sheet_color() {
    let mut model = new_empty_user_model();
    model
        .set_sheet_color(0, &Color::Rgb("#343434".to_string()))
        .unwrap();
    let worksheets_properties = model.get_worksheets_properties();
    assert_eq!(worksheets_properties.len(), 1);
    assert_eq!(
        worksheets_properties[0].color,
        Color::Rgb("#343434".to_owned())
    );
    model.undo().unwrap();
    assert_eq!(model.get_worksheets_properties()[0].color, Color::None);

    model.redo().unwrap();
    assert_eq!(
        model.get_worksheets_properties()[0].color,
        Color::Rgb("#343434".to_owned())
    );
    // changes the color if there is one
    model
        .set_sheet_color(0, &Color::Rgb("#2534FF".to_string()))
        .unwrap();
    assert_eq!(
        model.get_worksheets_properties()[0].color,
        Color::Rgb("#2534FF".to_owned())
    );
    // Setting it back to none
    model.set_sheet_color(0, &Color::None).unwrap();
    assert_eq!(model.get_worksheets_properties()[0].color, Color::None);
}

#[test]
fn new_sheet_propagates() {
    let mut model = new_empty_user_model();
    model.new_sheet().unwrap();

    let send_queue = model.flush_send_queue();

    let mut model2 = new_empty_user_model();
    model2.apply_external_diffs(&send_queue).unwrap();
    let worksheets_properties = model2.get_worksheets_properties();
    assert_eq!(worksheets_properties.len(), 2);
}

#[test]
fn delete_sheet_propagates() {
    let mut model = new_empty_user_model();
    model.new_sheet().unwrap();
    model.delete_sheet(0).unwrap();

    let send_queue = model.flush_send_queue();

    let mut model2 = new_empty_user_model();
    model2.apply_external_diffs(&send_queue).unwrap();
    let sheets_info = model2.get_worksheets_properties();
    assert_eq!(sheets_info.len(), 1);
}

#[test]
fn delete_last_sheet() {
    // Deleting the last sheet, selects the previous
    let mut model = new_empty_user_model();
    model.new_sheet().unwrap();
    model.new_sheet().unwrap();
    model.set_selected_sheet(2).unwrap();
    model.delete_sheet(2).unwrap();

    assert_eq!(model.get_selected_sheet(), 1);
}

#[test]
fn new_sheet_selects_it() {
    let mut model = new_empty_user_model();
    assert_eq!(model.get_selected_sheet(), 0);
    model.new_sheet().unwrap();
    assert_eq!(model.get_selected_sheet(), 1);
}

#[test]
fn deleting_an_earlier_sheet_preserves_the_selected_tab() {
    let mut model = new_empty_user_model();
    model.new_sheet().unwrap();
    model.new_sheet().unwrap();
    model.set_selected_cell(4, 7).unwrap();
    let selected = model.get_worksheet_instance_id(2);

    model.delete_sheet(1).unwrap();
    assert_eq!(model.get_selected_sheet(), 1);
    assert_eq!(model.get_worksheet_instance_id(1), selected);
    assert_eq!(model.get_selected_cell(), (1, 4, 7));

    model.undo().unwrap();
    model.set_selected_sheet(2).unwrap();
    model.redo().unwrap();
    assert_eq!(model.get_selected_sheet(), 1);
    assert_eq!(model.get_worksheet_instance_id(1), selected);
}

#[test]
fn deleting_the_selected_sheet_chooses_a_visible_tab() {
    let mut model = new_empty_user_model();
    model.new_sheet().unwrap();
    model.new_sheet().unwrap();
    model.new_sheet().unwrap();
    model.hide_sheet(2).unwrap();
    model.set_selected_sheet(1).unwrap();
    let next_visible = model.get_worksheet_instance_id(3);

    model.delete_sheet(1).unwrap();
    assert_eq!(model.get_selected_sheet(), 2);
    assert_eq!(model.get_worksheet_instance_id(2), next_visible);

    model.delete_sheet(2).unwrap();
    assert_eq!(model.get_selected_sheet(), 0);
}

#[test]
fn replacement_identities_survive_moves_and_peer_replay() {
    let mut model = new_empty_user_model();
    let mut peer = new_empty_user_model();
    model.new_sheet().unwrap();
    peer.apply_external_diffs(&model.flush_send_queue())
        .unwrap();
    let original = peer.get_worksheet_instance_id(1);
    let sheet_id = peer.get_worksheets_properties()[1].sheet_id;

    model.move_sheet(1, 0).unwrap();
    peer.apply_external_diffs(&model.flush_send_queue())
        .unwrap();
    assert!(original.is_some());
    assert_eq!(peer.get_worksheet_instance_id(0), original);

    model.delete_sheet(0).unwrap();
    model.new_sheet().unwrap();
    peer.apply_external_diffs(&model.flush_send_queue())
        .unwrap();
    let replacement = peer.get_worksheet_instance_id(1);
    assert_eq!(peer.get_worksheets_properties()[1].sheet_id, sheet_id);
    assert!(replacement.is_some());
    assert_ne!(replacement, original);

    model.undo().unwrap();
    model.undo().unwrap();
    peer.apply_external_diffs(&model.flush_send_queue())
        .unwrap();
    let restored = peer.get_worksheet_instance_id(0);
    assert!(restored.is_some());
    assert_ne!(restored, original);
    assert_ne!(restored, replacement);
}

#[test]
fn failed_delete_keeps_selection_identity_and_history() {
    let mut model = new_empty_user_model();
    let original = model.get_worksheet_instance_id(0);
    assert!(model.delete_sheet(0).is_err());
    assert_eq!(model.get_selected_sheet(), 0);
    assert_eq!(model.get_worksheet_instance_id(0), original);
    assert!(!model.can_undo());
    let mut peer = new_empty_user_model();
    peer.apply_external_diffs(&model.flush_send_queue())
        .unwrap();
    assert_eq!(peer.get_worksheets_properties().len(), 1);
}

#[test]
fn peer_sheet_inserts_keep_the_peer_selection() {
    let mut model = new_empty_user_model();
    let mut peer = new_empty_user_model();
    model.new_sheet().unwrap();
    model.new_sheet().unwrap();
    peer.apply_external_diffs(&model.flush_send_queue())
        .unwrap();
    peer.set_selected_sheet(2).unwrap();
    let selected = peer.get_worksheet_instance_id(2);
    assert!(selected.is_some());

    // A peer duplicates a sheet before the selected one.
    model.duplicate_sheet(0).unwrap();
    peer.apply_external_diffs(&model.flush_send_queue())
        .unwrap();
    assert_eq!(peer.get_worksheets_properties().len(), 4);
    assert_eq!(peer.get_selected_sheet(), 3);
    assert_eq!(peer.get_worksheet_instance_id(3), selected);

    // A peer adds a sheet at the end.
    model.new_sheet().unwrap();
    peer.apply_external_diffs(&model.flush_send_queue())
        .unwrap();
    assert_eq!(peer.get_selected_sheet(), 3);
    assert_eq!(peer.get_worksheet_instance_id(3), selected);

    // A peer deletes the first sheet, then restores it.
    model.delete_sheet(0).unwrap();
    peer.apply_external_diffs(&model.flush_send_queue())
        .unwrap();
    assert_eq!(peer.get_selected_sheet(), 2);
    assert_eq!(peer.get_worksheet_instance_id(2), selected);
    model.undo().unwrap();
    peer.apply_external_diffs(&model.flush_send_queue())
        .unwrap();
    assert_eq!(peer.get_selected_sheet(), 3);
    assert_eq!(peer.get_worksheet_instance_id(3), selected);

    // The peer's redo of an add replays the insert, again without a jump.
    model.undo().unwrap();
    model.undo().unwrap();
    model.redo().unwrap();
    peer.apply_external_diffs(&model.flush_send_queue())
        .unwrap();
    assert_eq!(
        peer.get_worksheet_instance_id(peer.get_selected_sheet() as usize),
        selected
    );
}

#[test]
fn local_undo_of_a_delete_selects_the_restored_sheet() {
    let mut model = new_empty_user_model();
    model.new_sheet().unwrap();
    model.new_sheet().unwrap();
    model.set_selected_sheet(2).unwrap();
    model.delete_sheet(0).unwrap();
    model.undo().unwrap();
    assert_eq!(model.get_selected_sheet(), 0);
}

#[test]
fn deleting_the_last_visible_sheet_is_refused() {
    let mut model = new_empty_user_model();
    model.new_sheet().unwrap();
    model.hide_sheet(1).unwrap();
    assert_eq!(
        model.delete_sheet(0),
        Err("Cannot delete the last visible sheet".to_string())
    );
    assert_eq!(model.get_worksheets_properties().len(), 2);
    // The refused delete left no history entry: undo reverts the hide.
    model.undo().unwrap();
    assert_eq!(model.get_worksheets_properties()[1].state, "visible");
    model.redo().unwrap();

    model.delete_sheet(1).unwrap();
    assert_eq!(model.get_worksheets_properties().len(), 1);
    assert_eq!(model.get_selected_sheet(), 0);
}

#[test]
fn redo_cannot_delete_the_last_visible_sheet_after_a_peer_hides_the_other_sheet() {
    let mut model = new_empty_user_model();
    model.new_sheet().unwrap();
    model.delete_sheet(0).unwrap();
    model.undo().unwrap();
    model.flush_send_queue();

    let mut peer = UserModel::from_bytes(&model.to_bytes(), "en").unwrap();
    peer.hide_sheet(1).unwrap();
    model
        .apply_external_diffs(&peer.flush_send_queue())
        .unwrap();

    let selected = model.get_selected_sheet();
    let mut idle_peer = new_empty_user_model();
    assert_eq!(
        model.redo_classified(),
        Err(LocalReplayError::SkippableConflict(
            HistoryConflict::SheetVisibility
        ))
    );
    assert!(model.can_redo());
    assert_eq!(model.get_selected_sheet(), selected);
    assert_eq!(model.get_worksheets_properties().len(), 2);
    assert_eq!(model.flush_send_queue(), idle_peer.flush_send_queue());

    peer.unhide_sheet(1).unwrap();
    model
        .apply_external_diffs(&peer.flush_send_queue())
        .unwrap();
    model.redo().unwrap();
    assert_eq!(model.get_worksheets_properties().len(), 1);
}

#[test]
fn undo_cannot_remove_the_last_visible_added_or_duplicated_sheet() {
    for duplicate in [false, true] {
        let mut model = new_empty_user_model();
        if duplicate {
            model.duplicate_sheet(0).unwrap();
        } else {
            model.new_sheet().unwrap();
        }
        model.flush_send_queue();

        let mut peer = UserModel::from_bytes(&model.to_bytes(), "en").unwrap();
        peer.hide_sheet(0).unwrap();
        model
            .apply_external_diffs(&peer.flush_send_queue())
            .unwrap();

        let selected = model.get_selected_sheet();
        assert_eq!(
            model.undo_classified(),
            Err(LocalReplayError::SkippableConflict(
                HistoryConflict::SheetVisibility
            ))
        );
        assert!(model.can_undo());
        assert!(!model.can_redo());
        assert_eq!(model.get_selected_sheet(), selected);
        assert_eq!(model.get_worksheets_properties().len(), 2);

        peer.unhide_sheet(0).unwrap();
        model
            .apply_external_diffs(&peer.flush_send_queue())
            .unwrap();
        model.undo().unwrap();
        assert_eq!(model.get_worksheets_properties().len(), 1);
    }
}

#[test]
fn replaying_a_hide_cannot_hide_the_last_visible_sheet() {
    // Redo of a hide, then undo of an unhide.
    for redo in [true, false] {
        let mut model = new_empty_user_model();
        model.new_sheet().unwrap();
        if redo {
            model.hide_sheet(0).unwrap();
            model.undo().unwrap();
        } else {
            model.hide_sheet(0).unwrap();
            model.unhide_sheet(0).unwrap();
        }
        model.flush_send_queue();

        let mut peer = UserModel::from_bytes(&model.to_bytes(), "en").unwrap();
        peer.hide_sheet(1).unwrap();
        model
            .apply_external_diffs(&peer.flush_send_queue())
            .unwrap();

        let before = model.to_bytes();
        let replay = if redo {
            model.redo_classified()
        } else {
            model.undo_classified()
        };
        assert_eq!(
            replay,
            Err(LocalReplayError::SkippableConflict(
                HistoryConflict::SheetVisibility
            ))
        );
        assert_eq!(model.to_bytes(), before);
        let states: Vec<String> = model
            .get_worksheets_properties()
            .into_iter()
            .map(|sheet| sheet.state)
            .collect();
        assert_eq!(states, ["visible", "hidden"]);

        // The blocked entry can be skipped, and sheet 0 stays visible.
        if redo {
            assert!(model.skip_blocked_redo());
            assert!(!model.can_redo());
        } else {
            assert!(model.skip_blocked_undo());
            assert!(model.can_undo());
        }
        assert_eq!(model.get_worksheets_properties()[0].state, "visible");
    }
}

#[test]
fn a_blocked_sheet_removal_can_be_skipped() {
    let mut model = new_empty_user_model();
    model.set_user_input(0, 1, 1, "Kept").unwrap();
    model.new_sheet().unwrap();
    model.flush_send_queue();

    let mut peer = UserModel::from_bytes(&model.to_bytes(), "en").unwrap();
    peer.hide_sheet(0).unwrap();
    model
        .apply_external_diffs(&peer.flush_send_queue())
        .unwrap();

    assert!(model.undo_classified().is_err());
    assert!(model.skip_blocked_undo());
    assert_eq!(model.get_worksheets_properties().len(), 2);
    // The older entry is reachable again.
    model.undo().unwrap();
    assert_eq!(model.get_cell_content(0, 1, 1).unwrap(), "");
}

#[test]
fn a_skip_needs_the_sheet_conflict_to_still_hold() {
    let mut model = new_empty_user_model();
    model.new_sheet().unwrap();
    model.flush_send_queue();

    let mut peer = UserModel::from_bytes(&model.to_bytes(), "en").unwrap();
    peer.hide_sheet(0).unwrap();
    model
        .apply_external_diffs(&peer.flush_send_queue())
        .unwrap();
    assert!(model.undo_classified().is_err());

    peer.unhide_sheet(0).unwrap();
    model
        .apply_external_diffs(&peer.flush_send_queue())
        .unwrap();
    assert!(!model.skip_blocked_undo());
    assert!(model.can_undo());
}
