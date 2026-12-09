export interface DraftInput {
  text: string;
  reference: { at: number; text: string; missing: boolean } | null;
}

export interface TextSelection {
  start: number;
  end: number;
}

export function displayDraft({ text, reference }: DraftInput): string {
  return reference
    ? text.slice(0, reference.at) + reference.text + text.slice(reference.at)
    : text;
}

// A browser input changes one span. Prefer the pre-input selection when it
// explains the result, including where repeated text makes a diff ambiguous.
function changedSpan(before: string, after: string, selection?: TextSelection) {
  if (selection) {
    const { start, end } = selection;
    const suffix = before.slice(end);
    if (
      after.length >= start + suffix.length &&
      after.startsWith(before.slice(0, start)) &&
      after.endsWith(suffix)
    ) {
      return {
        start,
        end,
        inserted: after.slice(start, after.length - suffix.length),
        exact: true,
      };
    }
  }

  let start = 0;
  let end = before.length;
  let afterEnd = after.length;
  while (start < end && start < afterEnd && before[start] === after[start]) {
    start += 1;
  }
  while (
    end > start &&
    afterEnd > start &&
    before[end - 1] === after[afterEnd - 1]
  ) {
    end -= 1;
    afterEnd -= 1;
  }
  return { start, end, inserted: after.slice(start, afterEnd), exact: false };
}

// Map the DOM selection through a rewrite of one token, using UTF-16 offsets.
export function mapSelection(
  selection: TextSelection,
  at: number,
  oldLength: number,
  newLength: number,
): TextSelection {
  const map = (offset: number) =>
    offset <= at
      ? offset
      : offset >= at + oldLength
        ? offset + newLength - oldLength
        : at + Math.min(offset - at, newLength);
  return { start: map(selection.start), end: map(selection.end) };
}

// A caret on a missing reference's placeholder edits the draft at its start
export function missingTokenAt(
  { reference }: DraftInput,
  cursor: number,
): number | null {
  return reference?.missing &&
    cursor >= reference.at &&
    cursor <= reference.at + reference.text.length
    ? reference.at
    : null;
}

export interface EditorSelection extends TextSelection {
  direction: "forward" | "backward" | "none";
}

export interface EditorDom {
  value: string;
  selection: EditorSelection;
  focused: boolean;
}

function editorCaret(at: number): EditorSelection {
  return { start: at, end: at, direction: "none" };
}

function partialReferenceOverlap(
  selection: TextSelection,
  start: number,
  end: number,
): "before" | "after" | "inside" | null {
  if (
    selection.start >= end ||
    selection.end <= start ||
    (selection.start <= start && selection.end >= end)
  ) {
    return null;
  }
  if (selection.end > end) {
    return "after";
  }
  return selection.start < start ? "before" : "inside";
}

// A deleted reference is atomic: a pending key replaces only the part of a
// selection beside it, or goes after it. Null when the selection is not
// partly on it. Offsets are from before `oldLength` became `newLength`.
function besideMissing(
  selection: EditorSelection,
  at: number,
  oldLength: number,
  newLength: number,
): EditorSelection | null {
  const overlap = partialReferenceOverlap(selection, at, at + oldLength);
  if (overlap === "after") {
    return {
      ...selection,
      start: at + newLength,
      end: selection.end + newLength - oldLength,
    };
  }
  if (overlap === "before") {
    return { ...selection, end: at };
  }
  return overlap === "inside" ? editorCaret(at + newLength) : null;
}

// Whether the textarea already shows `want`, accounting for browsers that
// coerce a requested neutral direction to forward.
export function sameSelection(
  want: EditorSelection,
  have: EditorSelection,
  coercesNoneToForward: boolean,
): boolean {
  return (
    want.start === have.start &&
    want.end === have.end &&
    (want.start === want.end ||
      want.direction === have.direction ||
      (coercesNoneToForward &&
        want.direction === "none" &&
        have.direction === "forward"))
  );
}

/**
 * Where an editor puts the selection when it shows `draft`; null leaves it.
 * `old` is the input this editor last showed for the same draft, `stored` the
 * draft's own cursor. A pending key passes `selectNewlyMissing: false`: a
 * placeholder selected under it would be replaced by the key's input.
 */
export function draftSelection(
  draft: DraftInput,
  old: DraftInput | null,
  dom: EditorDom,
  stored: TextSelection,
  selectNewlyMissing: boolean,
): EditorSelection | null {
  const value = displayDraft(draft);
  const token = draft.reference;
  const oldToken = old?.reference;
  const tokenEnd = token ? token.at + token.text.length : value.length;
  const newlyMissing = token?.missing && !oldToken?.missing;
  if (newlyMissing && selectNewlyMissing) {
    return { start: token.at, end: tokenEnd, direction: "none" };
  }

  if (!old) {
    if (dom.focused && dom.value === value) {
      // The user already placed the caret in this text, e.g. by clicking in
      // the formula bar to start the draft
      const { start, end } = dom.selection;
      const beside =
        newlyMissing &&
        besideMissing(
          dom.selection,
          token.at,
          token.text.length,
          token.text.length,
        );
      if (beside) {
        return beside;
      }
      return start === end ? editorCaret(start) : dom.selection;
    }
    return token ? editorCaret(tokenEnd) : { ...stored, direction: "none" };
  }

  if (dom.value === value) {
    return null;
  }
  if (
    !oldToken ||
    !token ||
    oldToken.at !== token.at ||
    old.text !== draft.text
  ) {
    // A picked reference is followed by the caret
    return editorCaret(tokenEnd);
  }

  const { start, end, direction } = dom.selection;
  const oldEnd = oldToken.at + oldToken.text.length;
  // A pick that repairs the placeholder the user was on is followed by the
  // caret. A caret at either edge is on it, as missingTokenAt finds. A
  // selection that only touches an edge is of the text beside it, which the
  // user may still mean to replace: it keeps its place.
  const onPlaceholder =
    oldToken.missing &&
    !token.missing &&
    ((start < oldEnd && end > oldToken.at) ||
      (start === end && (start === oldToken.at || start === oldEnd)));
  if (onPlaceholder) {
    return editorCaret(tokenEnd);
  }
  // Check coverage before mapping: a selection of just the sheet name
  // can span all of the shorter #REF! placeholder after mapping.
  const beside =
    newlyMissing &&
    besideMissing(
      dom.selection,
      token.at,
      oldToken.text.length,
      token.text.length,
    );
  if (beside) {
    return beside;
  }

  const mapped = mapSelection(
    dom.selection,
    token.at,
    oldToken.text.length,
    token.text.length,
  );
  return {
    ...mapped,
    direction: mapped.start === mapped.end ? "none" : direction,
  };
}

export function rebaseEditorInput(
  shown: DraftInput,
  current: DraftInput,
  value: string,
  selection: TextSelection,
  beforeInput?: TextSelection,
): { input: DraftInput; selection: TextSelection } {
  const token = current.reference;
  if (!token) {
    return { input: { text: value, reference: null }, selection };
  }

  const shownValue = displayDraft(shown);
  const oldToken = shown.reference;
  const oldAt = oldToken?.at ?? token.at;
  const oldLength = oldToken?.text.length ?? 0;
  const oldEnd = oldAt + oldLength;
  const { start, end, inserted, exact } = changedSpan(
    shownValue,
    value,
    beforeInput,
  );
  const before = end <= oldAt && (start < oldAt || oldLength > 0);
  const after = start >= oldEnd;

  if (!before && !after) {
    // A whole-reference replacement is ordinary text, and repairs a missing one
    if (oldLength > 0 && start <= oldAt && end >= oldEnd) {
      return { input: { text: value, reference: null }, selection };
    }
    // Input can arrive before the editor redraws a reference a peer changed,
    // for example during composition or a paste without a keydown. Replay it
    // as the keyboard path would. Only the pre-input selection says where the
    // edit was: a diff can place it anywhere in text the reference shares.
    const redrawn =
      oldToken &&
      oldToken.at === token.at &&
      shown.text === current.text &&
      shownValue !== displayDraft(current);
    const replayed =
      redrawn && exact
        ? replayEdit(shown, current, { start, end }, inserted, selection)
        : null;
    if (replayed) {
      return replayed;
    }
    // A live reference may be edited as ordinary text. A missing reference
    // is an atomic placeholder and only a full replacement repairs it.
    if (!token.missing) {
      return { input: { text: value, reference: null }, selection };
    }
    return {
      input: current,
      selection: { start: token.at, end: token.at + token.text.length },
    };
  }

  const delta = inserted.length - (end - start);
  const offset = after ? oldLength : 0;
  const text =
    current.text.slice(0, start - offset) +
    inserted +
    current.text.slice(end - offset);
  const reference = { ...token, at: token.at + (before ? delta : 0) };
  const mapped = mapSelection(
    selection,
    oldAt + (before ? delta : 0),
    oldLength,
    token.text.length,
  );
  return {
    input: token.missing
      ? { text, reference }
      : { text: displayDraft({ text, reference }), reference: null },
    selection: mapped,
  };
}

// Apply an edit of `shown` to `current`, which shows the same draft with
// its reference redrawn. The replaced span moves as a pending key's selection
// does, then the edit is rebased as if the redrawn text had been shown.
function replayEdit(
  shown: DraftInput,
  current: DraftInput,
  span: TextSelection,
  inserted: string,
  after: TextSelection,
): { input: DraftInput; selection: TextSelection } | null {
  const moved = draftSelection(
    current,
    shown,
    {
      value: displayDraft(shown),
      selection: { ...span, direction: "none" },
      focused: true,
    },
    span,
    false,
  );
  if (!moved) {
    return null;
  }
  const currentValue = displayDraft(current);
  const value =
    currentValue.slice(0, moved.start) +
    inserted +
    currentValue.slice(moved.end);
  // The selection after the input lies in the inserted text
  const place = (offset: number) =>
    moved.start + Math.max(0, Math.min(offset - span.start, inserted.length));
  return rebaseEditorInput(
    current,
    current,
    value,
    { start: place(after.start), end: place(after.end) },
    { start: moved.start, end: moved.end },
  );
}
