import ironcalc as ic
import pytest


def test_undo_redo_set_input(um):
    assert um.can_undo() is False
    um.set_user_input(0, 1, 1, "42")
    assert um.get_formatted_cell_value(0, 1, 1) == "42"
    assert um.can_undo() is True

    um.undo()
    assert um.get_formatted_cell_value(0, 1, 1) == ""
    assert um.can_redo() is True

    um.redo()
    assert um.get_formatted_cell_value(0, 1, 1) == "42"


def test_undo_style_change(um):
    um.update_range_style(0, 1, 1, 1, 1, "font.b", "true")
    assert um.get_cell_style(0, 1, 1)["font"]["b"] is True
    um.undo()
    # false booleans are omitted from the style dictionary
    assert um.get_cell_style(0, 1, 1)["font"].get("b") is not True


def test_undo_delete_rows_restores_content(um):
    um.set_user_input(0, 1, 1, "important")
    um.delete_rows(0, 1, 1)
    assert um.get_formatted_cell_value(0, 1, 1) == ""
    um.undo()
    assert um.get_formatted_cell_value(0, 1, 1) == "important"


def test_new_edit_clears_redo(um):
    um.set_user_input(0, 1, 1, "1")
    um.undo()
    um.set_user_input(0, 1, 1, "2")
    assert um.can_redo() is False


def test_pause_and_resume_evaluation(um):
    um.set_user_input(0, 1, 1, "1")
    um.pause_evaluation()
    um.set_user_input(0, 1, 2, "=A1+1")
    # not evaluated yet
    assert um.get_formatted_cell_value(0, 1, 2) != "2"
    um.resume_evaluation()
    um.evaluate()
    assert um.get_formatted_cell_value(0, 1, 2) == "2"


def _block_merge_history(um, undo):
    """Leave a merge entry on top of history that a peer's array blocks."""
    um.set_user_array_formula(0, 5, 1, 3, 1, "={1,2,3}")
    um.merge_cells(0, 2, 2, 2, 3)
    um.set_user_input(0, 10, 1, "later")
    if undo:
        um.unmerge_cells(0, 2, 2, 2, 3)
    else:
        um.undo()
        um.undo()
    um.flush_send_queue()
    peer = ic.create_user_model_from_bytes(um.to_bytes())
    peer.set_selected_cell(5, 1)
    peer.set_selected_range(5, 1, 5, 3)
    clipboard = peer.copy_to_clipboard()
    peer.set_selected_cell(2, 1)
    peer.paste_from_clipboard(
        clipboard["sheet"], tuple(clipboard["range"]), clipboard["data"], True
    )
    um.apply_external_diffs(peer.flush_send_queue())


def test_skip_blocked_history_without_a_block(um):
    um.set_user_input(0, 1, 1, "1")
    assert um.skip_blocked_undo() is False
    um.undo()
    assert um.skip_blocked_redo() is False
    assert um.can_redo() is True


@pytest.mark.parametrize("undo", [True, False])
def test_skip_blocked_merge_history(um, undo):
    _block_merge_history(um, undo)
    replay = um.undo if undo else um.redo
    skip = um.skip_blocked_undo if undo else um.skip_blocked_redo
    other = um.skip_blocked_redo if undo else um.skip_blocked_undo
    empty = um.flush_send_queue()

    assert skip() is False
    with pytest.raises(ic.WorkbookError, match="skip this history entry"):
        replay()
    assert other() is False
    assert skip() is True
    assert skip() is False
    assert um.flush_send_queue() == empty
    assert um.get_cell_content(0, 2, 1) == "={1,2,3}"
    # A skipped undo stays applied; the older edit still undoes. The later
    # redo was recorded on top of the skipped merge, so it is gone too.
    assert um.can_redo() is False
    if undo:
        um.undo()
    assert um.get_formatted_cell_value(0, 10, 1) == ""
