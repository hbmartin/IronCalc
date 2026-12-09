#![allow(clippy::unwrap_used)]

use crate::{
    constants::{LAST_COLUMN, LAST_ROW},
    test::user_model::util::new_empty_user_model,
    RangeAnchorPosition, UserModel,
};

fn at(
    sheet: u32,
    (row_start, column_start): (i32, i32),
    (row_end, column_end): (i32, i32),
) -> Option<RangeAnchorPosition> {
    Some(RangeAnchorPosition {
        sheet,
        row_start,
        row_end,
        column_start,
        column_end,
    })
}

fn peer_of(model: &UserModel<'_>) -> UserModel<'static> {
    UserModel::from_bytes(&model.to_bytes(), "en").unwrap()
}

#[test]
fn create_get_and_release() {
    let mut model = new_empty_user_model();
    let first = model.create_range_anchor(0, 5, 2, 5, 2).unwrap();
    let second = model.create_range_anchor(0, 1, 1, 3, 4).unwrap();
    assert_ne!(first, second);
    assert_eq!(model.get_range_anchor(first), at(0, (5, 2), (5, 2)));
    assert_eq!(model.get_range_anchor(second), at(0, (1, 1), (3, 4)));

    model.release_range_anchor(first);
    assert_eq!(model.get_range_anchor(first), None);
    assert_eq!(model.get_range_anchor(second), at(0, (1, 1), (3, 4)));
    // Unknown anchors are ignored
    model.release_range_anchor(first);
    model.release_range_anchor(1000);
}

#[test]
fn invalid_ranges_are_rejected() {
    let mut model = new_empty_user_model();
    assert!(model.create_range_anchor(1, 1, 1, 1, 1).is_err());
    assert!(model.create_range_anchor(0, 0, 1, 1, 1).is_err());
    assert!(model.create_range_anchor(0, 1, 0, 1, 1).is_err());
    assert!(model.create_range_anchor(0, 2, 1, 1, 1).is_err());
    assert!(model.create_range_anchor(0, 1, 2, 1, 1).is_err());
    assert!(model.create_range_anchor(0, 1, 1, LAST_ROW + 1, 1).is_err());
    assert!(model
        .create_range_anchor(0, 1, 1, 1, LAST_COLUMN + 1)
        .is_err());
    assert!(model
        .create_range_anchor(0, LAST_ROW, LAST_COLUMN, LAST_ROW, LAST_COLUMN)
        .is_ok());
}

#[test]
fn follows_row_inserts_and_deletes() {
    let mut model = new_empty_user_model();
    let cell = model.create_range_anchor(0, 5, 2, 5, 2).unwrap();
    let range = model.create_range_anchor(0, 5, 1, 8, 3).unwrap();

    model.insert_rows(0, 2, 3).unwrap();
    assert_eq!(model.get_range_anchor(cell), at(0, (8, 2), (8, 2)));
    assert_eq!(model.get_range_anchor(range), at(0, (8, 1), (11, 3)));

    // Below the anchors: nothing moves
    model.insert_rows(0, 20, 1).unwrap();
    assert_eq!(model.get_range_anchor(cell), at(0, (8, 2), (8, 2)));

    // Inside the range: it grows
    model.insert_rows(0, 10, 2).unwrap();
    assert_eq!(model.get_range_anchor(range), at(0, (8, 1), (13, 3)));

    model.delete_rows(0, 1, 2).unwrap();
    assert_eq!(model.get_range_anchor(cell), at(0, (6, 2), (6, 2)));
    assert_eq!(model.get_range_anchor(range), at(0, (6, 1), (11, 3)));

    // Deleting the first rows of the range shrinks it
    model.delete_rows(0, 5, 3).unwrap();
    assert_eq!(model.get_range_anchor(range), at(0, (5, 1), (8, 3)));
    // The cell was in a deleted row
    assert_eq!(model.get_range_anchor(cell), None);

    model.delete_rows(0, 5, 4).unwrap();
    assert_eq!(model.get_range_anchor(range), None);
}

#[test]
fn follows_column_inserts_and_deletes() {
    let mut model = new_empty_user_model();
    let cell = model.create_range_anchor(0, 2, 5, 2, 5).unwrap();
    let range = model.create_range_anchor(0, 1, 4, 3, 6).unwrap();

    model.insert_columns(0, 1, 2).unwrap();
    assert_eq!(model.get_range_anchor(cell), at(0, (2, 7), (2, 7)));
    assert_eq!(model.get_range_anchor(range), at(0, (1, 6), (3, 8)));

    // Deleting the last columns of the range shrinks it
    model.delete_columns(0, 8, 3).unwrap();
    assert_eq!(model.get_range_anchor(range), at(0, (1, 6), (3, 7)));
    assert_eq!(model.get_range_anchor(cell), at(0, (2, 7), (2, 7)));

    model.delete_columns(0, 7, 1).unwrap();
    assert_eq!(model.get_range_anchor(cell), None);
    assert_eq!(model.get_range_anchor(range), at(0, (1, 6), (3, 6)));
}

#[test]
fn inserts_clip_or_invalidate_anchors_at_grid_limits() {
    let mut model = new_empty_user_model();
    let last_row = model
        .create_range_anchor(0, LAST_ROW, 3, LAST_ROW, 3)
        .unwrap();
    let rows = model
        .create_range_anchor(0, LAST_ROW - 1, 2, LAST_ROW, 3)
        .unwrap();
    let last_column = model
        .create_range_anchor(0, 3, LAST_COLUMN, 3, LAST_COLUMN)
        .unwrap();
    let columns = model
        .create_range_anchor(0, 2, LAST_COLUMN - 1, 3, LAST_COLUMN)
        .unwrap();

    let mut peer = peer_of(&model);
    peer.insert_rows(0, 1, 1).unwrap();
    peer.insert_columns(0, 1, 1).unwrap();
    model
        .apply_external_diffs(&peer.flush_send_queue())
        .unwrap();

    assert_eq!(model.get_range_anchor(last_row), None);
    assert_eq!(model.get_range_anchor(last_column), None);
    assert_eq!(
        model.get_range_anchor(rows),
        at(0, (LAST_ROW, 3), (LAST_ROW, 4))
    );
    assert_eq!(
        model.get_range_anchor(columns),
        at(0, (3, LAST_COLUMN), (4, LAST_COLUMN))
    );
}

#[test]
fn follows_row_and_column_moves() {
    let mut model = new_empty_user_model();
    let moved = model.create_range_anchor(0, 5, 5, 5, 5).unwrap();
    let passed = model.create_range_anchor(0, 6, 6, 6, 6).unwrap();
    let still = model.create_range_anchor(0, 1, 1, 1, 1).unwrap();

    // Row 5 moves down past row 6
    model.move_rows_action(0, 5, 1, 1).unwrap();
    assert_eq!(model.get_range_anchor(moved), at(0, (6, 5), (6, 5)));
    assert_eq!(model.get_range_anchor(passed), at(0, (5, 6), (5, 6)));
    assert_eq!(model.get_range_anchor(still), at(0, (1, 1), (1, 1)));

    // Columns 5 and 6 move left past column 4
    model.move_columns_action(0, 5, 2, -1).unwrap();
    assert_eq!(model.get_range_anchor(moved), at(0, (6, 4), (6, 4)));
    assert_eq!(model.get_range_anchor(passed), at(0, (5, 5), (5, 5)));
    assert_eq!(model.get_range_anchor(still), at(0, (1, 1), (1, 1)));
}

#[test]
fn follows_its_worksheet() {
    let mut model = new_empty_user_model();
    model.new_sheet().unwrap();
    let first = model.create_range_anchor(0, 1, 1, 1, 1).unwrap();
    let second = model.create_range_anchor(1, 2, 2, 2, 2).unwrap();

    model.move_sheet(1, 0).unwrap();
    assert_eq!(model.get_range_anchor(first), at(1, (1, 1), (1, 1)));
    assert_eq!(model.get_range_anchor(second), at(0, (2, 2), (2, 2)));

    // Row edits only move the anchors of their own worksheet
    model.insert_rows(1, 1, 1).unwrap();
    assert_eq!(model.get_range_anchor(first), at(1, (2, 1), (2, 1)));
    assert_eq!(model.get_range_anchor(second), at(0, (2, 2), (2, 2)));

    model.delete_sheet(0).unwrap();
    assert_eq!(model.get_range_anchor(second), None);
    assert_eq!(model.get_range_anchor(first), at(0, (2, 1), (2, 1)));

    // The restored sheet is another instance
    model.undo().unwrap();
    assert_eq!(model.get_range_anchor(second), None);
    assert_eq!(model.get_range_anchor(first), at(1, (2, 1), (2, 1)));
}

#[test]
fn follows_undo_and_redo() {
    let mut model = new_empty_user_model();
    let cell = model.create_range_anchor(0, 5, 5, 5, 5).unwrap();

    model.insert_rows(0, 1, 2).unwrap();
    model.insert_columns(0, 1, 1).unwrap();
    assert_eq!(model.get_range_anchor(cell), at(0, (7, 6), (7, 6)));
    model.undo().unwrap();
    model.undo().unwrap();
    assert_eq!(model.get_range_anchor(cell), at(0, (5, 5), (5, 5)));
    model.redo().unwrap();
    assert_eq!(model.get_range_anchor(cell), at(0, (7, 5), (7, 5)));

    model.move_rows_action(0, 7, 1, -2).unwrap();
    assert_eq!(model.get_range_anchor(cell), at(0, (5, 5), (5, 5)));
    model.undo().unwrap();
    assert_eq!(model.get_range_anchor(cell), at(0, (7, 5), (7, 5)));

    // A deleted cell does not come back with its row
    model.delete_rows(0, 7, 1).unwrap();
    assert_eq!(model.get_range_anchor(cell), None);
    model.undo().unwrap();
    assert_eq!(model.get_range_anchor(cell), None);
}

#[test]
fn follows_edits_from_another_user() {
    let mut model = new_empty_user_model();
    model.new_sheet().unwrap();
    let mut peer = peer_of(&model);
    model.flush_send_queue();
    let cell = model.create_range_anchor(1, 5, 2, 5, 2).unwrap();

    peer.insert_rows(1, 1, 2).unwrap();
    peer.insert_rows(0, 1, 5).unwrap();
    peer.move_columns_action(1, 2, 1, 2).unwrap();
    model
        .apply_external_diffs(&peer.flush_send_queue())
        .unwrap();
    assert_eq!(model.get_range_anchor(cell), at(1, (7, 4), (7, 4)));

    peer.undo().unwrap();
    model
        .apply_external_diffs(&peer.flush_send_queue())
        .unwrap();
    assert_eq!(model.get_range_anchor(cell), at(1, (7, 2), (7, 2)));

    peer.delete_columns(1, 2, 1).unwrap();
    model
        .apply_external_diffs(&peer.flush_send_queue())
        .unwrap();
    assert_eq!(model.get_range_anchor(cell), None);
}

#[test]
fn survives_staged_edits() {
    let stagings = |model: &UserModel<'_>| model.model.evaluation.display.structural_stagings;
    let mut model = new_empty_user_model();
    // A CSE array over a value saves the value, so row moves stage a copy
    model.set_user_input(0, 5, 2, "17").unwrap();
    model
        .set_user_array_formula(0, 5, 1, 3, 1, "={1,2,3}")
        .unwrap();
    let cell = model.create_range_anchor(0, 20, 10, 20, 10).unwrap();

    model.move_rows_action(0, 20, 1, 1).unwrap();
    assert_eq!(stagings(&model), 1);
    assert_eq!(model.get_range_anchor(cell), at(0, (21, 10), (21, 10)));
    model.move_columns_action(0, 10, 1, 1).unwrap();
    assert_eq!(stagings(&model), 2);
    assert_eq!(model.get_range_anchor(cell), at(0, (21, 11), (21, 11)));

    // A packet with a merge is applied to a staged copy
    model.flush_send_queue();
    let mut peer = peer_of(&model);
    peer.merge_cells(&crate::expressions::types::Area {
        sheet: 0,
        row: 30,
        column: 1,
        width: 2,
        height: 1,
    })
    .unwrap();
    peer.move_rows_action(0, 21, 1, -1).unwrap();
    model
        .apply_external_diffs(&peer.flush_send_queue())
        .unwrap();
    assert_eq!(model.get_merged_cells(0).unwrap().len(), 1);
    assert_eq!(model.get_range_anchor(cell), at(0, (20, 11), (20, 11)));
}

#[test]
fn failed_edits_leave_anchors_in_place() {
    let mut model = new_empty_user_model();
    let cell = model.create_range_anchor(0, 5, 5, 5, 5).unwrap();
    model.set_user_input(0, LAST_ROW, 1, "last").unwrap();
    assert!(model.insert_rows(0, 1, 1).is_err());
    assert!(model.move_rows_action(0, 1, 1, -1).is_err());
    assert_eq!(model.get_range_anchor(cell), at(0, (5, 5), (5, 5)));
}

#[test]
fn insert_pushes_anchors_off_the_sheet() {
    // The empty edge cells don't stop the inserts
    let mut model = new_empty_user_model();
    let last_row = model
        .create_range_anchor(0, LAST_ROW, 1, LAST_ROW, 1)
        .unwrap();
    let rows = model
        .create_range_anchor(0, LAST_ROW - 1, 2, LAST_ROW, 2)
        .unwrap();
    let last_column = model
        .create_range_anchor(0, 1, LAST_COLUMN, 1, LAST_COLUMN)
        .unwrap();
    let columns = model
        .create_range_anchor(0, 2, LAST_COLUMN - 1, 2, LAST_COLUMN)
        .unwrap();

    model.insert_rows(0, 1, 1).unwrap();
    assert_eq!(model.get_range_anchor(last_row), None);
    assert_eq!(
        model.get_range_anchor(rows),
        at(0, (LAST_ROW, 2), (LAST_ROW, 2))
    );
    model.insert_columns(0, 1, 1).unwrap();
    assert_eq!(model.get_range_anchor(last_column), None);
    // Its row moved down with the inserted row
    assert_eq!(
        model.get_range_anchor(columns),
        at(0, (3, LAST_COLUMN), (3, LAST_COLUMN))
    );

    // The same when another user inserts
    let mut peer = peer_of(&model);
    model.flush_send_queue();
    let cell = model
        .create_range_anchor(0, LAST_ROW, 3, LAST_ROW, 3)
        .unwrap();
    peer.insert_rows(0, 2, 1).unwrap();
    model
        .apply_external_diffs(&peer.flush_send_queue())
        .unwrap();
    assert_eq!(model.get_range_anchor(cell), None);
}
