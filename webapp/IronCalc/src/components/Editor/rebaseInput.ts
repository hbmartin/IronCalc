/**
 * Applies text the user entered in the editor to the draft after its pending
 * reference was rebuilt (another user renamed, moved or deleted its sheet)
 * before the editor showed the new reference.
 *
 * The editor showed `text` with `shownReference` inserted at `slot`. The user
 * changed that to `value`, leaving the caret at `caret`. The result is `value`
 * with `reference` in place of `shownReference`, so the input lands as if the
 * editor had shown the new reference already. An input that changed the shown
 * reference itself is kept as typed.
 */
export function rebaseEditorInput(
  text: string,
  slot: number,
  shownReference: string,
  reference: string,
  value: string,
  caret: number,
): { text: string; caret: number } {
  const prefix = text.slice(0, slot);
  const suffix = text.slice(slot);
  const tail = shownReference + suffix;
  const head = prefix + shownReference;
  const editedPrefixLength = value.length - tail.length;
  if (
    editedPrefixLength >= 0 &&
    value.endsWith(tail) &&
    caret <= editedPrefixLength
  ) {
    // The input was before the reference
    return {
      text: value.slice(0, editedPrefixLength) + reference + suffix,
      caret,
    };
  }
  if (value.startsWith(head) && caret >= head.length) {
    // The input was after the reference
    return {
      text: prefix + reference + value.slice(head.length),
      caret: caret + reference.length - shownReference.length,
    };
  }
  return { text: value, caret };
}
