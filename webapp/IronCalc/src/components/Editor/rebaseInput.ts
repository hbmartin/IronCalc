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

// A collapsed beforeinput selection records only the caret. The native
// deletion direction and resulting value can identify the actual span.
function collapsedDeletionSpan(
  before: string,
  after: string,
  selection: TextSelection,
  beforeInput: TextSelection | undefined,
  inputType: string | undefined,
) {
  if (
    !beforeInput ||
    beforeInput.start !== beforeInput.end ||
    (inputType !== "deleteContentBackward" &&
      inputType !== "deleteContentForward")
  ) {
    return null;
  }
  const length = before.length - after.length;
  const caret = beforeInput.start;
  const start = inputType === "deleteContentBackward" ? caret - length : caret;
  const end = start + length;
  if (
    length <= 0 ||
    start < 0 ||
    end > before.length ||
    selection.start !== start ||
    selection.end !== start ||
    before.slice(0, start) + before.slice(end) !== after
  ) {
    return null;
  }
  return { start, end, inserted: "", exact: true };
}

function inferredEditTouchesReference(
  before: string,
  after: string,
  span: TextSelection,
  at: number,
  tokenEnd: number,
  includeEdgeCarets: boolean,
): boolean {
  const { start, end } = span;
  const edgeCaret = includeEdgeCarets && start === end;
  if (edgeCaret ? end < at : end <= at) {
    return false;
  }
  const lastStartThatTouches = edgeCaret ? tokenEnd : tokenEnd - 1;
  if (start <= lastStartThatTouches) {
    return true;
  }

  // The diff takes the longest prefix. Matching text at both ends of the
  // replacement lets that same edit slide left, potentially into the token.
  const afterEnd = end + after.length - before.length;
  for (let shift = 1; shift <= start - lastStartThatTouches; shift++) {
    if (before[end - shift] !== after[afterEnd - shift]) {
      return false;
    }
  }
  return true;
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

type DraftSelection = EditorSelection & { retry?: true };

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

function selectionOnPlaceholder(
  { start, end }: TextSelection,
  at: number,
  tokenEnd: number,
): boolean {
  return (
    (start < tokenEnd && end > at) ||
    (start === end && (start === at || start === tokenEnd))
  );
}

// Map a selection through a live reference a peer rewrote, one end at a
// time. An end in the qualifier or the address keeps its place in that part
// when the part kept its text. An end in a rewritten part has no counterpart:
// input over it must retry, and the end moves to the nearest place in the
// same part of the new reference.
function selectionThroughLiveReference(
  selection: EditorSelection,
  at: number,
  oldText: string,
  newText: string,
): DraftSelection {
  // Generated references have at most one qualifier, even for ranges. A
  // quoted sheet name may itself contain a bang.
  const oldAddress = oldText.lastIndexOf("!") + 1;
  const newAddress = newText.lastIndexOf("!") + 1;
  const sameQualifier =
    oldText.slice(0, oldAddress) === newText.slice(0, newAddress);
  const sameAddress = oldText.slice(oldAddress) === newText.slice(newAddress);
  let retry = false;
  const map = (offset: number) => {
    const inToken = offset - at;
    if (inToken <= 0) {
      return offset;
    }
    if (inToken >= oldText.length) {
      return offset + newText.length - oldText.length;
    }
    if (inToken <= oldAddress && sameQualifier) {
      return offset;
    }
    if (inToken >= oldAddress && sameAddress) {
      return offset + newAddress - oldAddress;
    }
    retry = true;
    return inToken < oldAddress
      ? at + Math.min(inToken, Math.max(0, newAddress - 1))
      : at +
          newAddress +
          Math.min(inToken - oldAddress, newText.length - newAddress);
  };
  // The old token starts at its address when it has no qualifier. A partial
  // selection starting there keeps its start in the address after a pick.
  const startsInUnqualifiedAddress =
    oldAddress === 0 &&
    newAddress > 0 &&
    selection.start === at &&
    selection.end > at &&
    selection.end < at + oldText.length;
  const start = startsInUnqualifiedAddress
    ? at + newAddress
    : map(selection.start);
  const end = map(selection.end);
  const direction = start === end ? "none" : selection.direction;
  return retry ? { start, end, direction, retry } : { start, end, direction };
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
 * `afterNativeKey` says a key the editor let act on the shown text left the
 * DOM selection there without input, e.g. one that moved the caret or
 * selected all: a first pick then keeps that selection instead of being
 * followed by the caret.
 */
export function draftSelection(
  draft: DraftInput,
  old: DraftInput | null,
  dom: EditorDom,
  stored: TextSelection,
  selectNewlyMissing: boolean,
  afterNativeKey = false,
): DraftSelection | null {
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
    afterNativeKey &&
    !oldToken &&
    token &&
    !token.missing &&
    old.text === draft.text &&
    dom.value === displayDraft(old)
  ) {
    // A caret at the pick follows the reference. A selection ending at the
    // pick still covers only the text before it.
    const shift = (offset: number) =>
      offset < token.at ? offset : offset + token.text.length;
    const { start: oldStart, end: oldEnd, direction } = dom.selection;
    const start = shift(oldStart);
    const end =
      oldStart < token.at && oldEnd === token.at ? oldEnd : shift(oldEnd);
    return {
      start,
      end,
      direction: start === end ? "none" : direction,
    };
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

  const { direction } = dom.selection;
  const oldEnd = oldToken.at + oldToken.text.length;
  // A pick that repairs the placeholder the user was on is followed by the
  // caret. A caret at either edge is on it, as missingTokenAt finds. A
  // selection that only touches an edge is of the text beside it, which the
  // user may still mean to replace: it keeps its place.
  const onPlaceholder =
    oldToken.missing &&
    !token.missing &&
    selectionOnPlaceholder(dom.selection, oldToken.at, oldEnd);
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
  if (!oldToken.missing && !token.missing && oldToken.text !== token.text) {
    return selectionThroughLiveReference(
      dom.selection,
      token.at,
      oldToken.text,
      token.text,
    );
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

/**
 * Where a redraw of `draft` over `old` puts the caret so that an unmodified
 * Backspace, or with `forward` Delete, removes the character it removes at
 * `caret` in the shown text. Null when that character has no single place in
 * the redraw: then only the shown text says what the key removes.
 */
export function redrawnDeletionCaret(
  draft: DraftInput,
  old: DraftInput,
  caret: number,
  forward: boolean,
): number | null {
  const shown = displayDraft(old);
  const redrawn = displayDraft(draft);
  if (shown === redrawn) {
    return caret;
  }

  const deletionAt = (offset: number, length: number): TextSelection =>
    forward
      ? { start: offset, end: Math.min(offset + 1, length) }
      : { start: Math.max(0, offset - 1), end: offset };
  const range = deletionAt(caret, shown.length);
  const moved = draftSelection(
    draft,
    old,
    {
      value: shown,
      selection: { ...range, direction: "none" },
      focused: true,
    },
    range,
    false,
  );
  if (!moved || moved.retry) {
    return null;
  }
  // The browser deletes beside the caret, so the caret goes on the side of
  // the moved span that the key deletes from. A span that collapsed, e.g. on
  // a repaired placeholder or before a first pick, has nothing to delete.
  const at = forward ? moved.start : moved.end;
  const target = deletionAt(at, redrawn.length);
  return target.start === moved.start &&
    target.end === moved.end &&
    shown.slice(range.start, range.end) ===
      redrawn.slice(target.start, target.end)
    ? at
    : null;
}

export const navigationKeys = new Set([
  "Escape",
  "ArrowLeft",
  "ArrowRight",
  "ArrowUp",
  "ArrowDown",
  "Home",
  "End",
  "PageUp",
  "PageDown",
]);

const modifierKeys = new Set([
  "Shift",
  "Control",
  "Alt",
  "AltGraph",
  "Meta",
  "CapsLock",
]);

/**
 * Whether a key leaves the text alone, or only inserts at the selection the
 * editor maps into a redraw. Other keys, e.g. Backspace, Ctrl+H on macOS or
 * an Android keyboard's "Unidentified", may delete text only the browser
 * knows of.
 */
export function keyActsOnRedraw({
  key,
  ctrlKey,
  metaKey,
}: {
  key: string;
  ctrlKey: boolean;
  metaKey: boolean;
}): boolean {
  return (
    navigationKeys.has(key) ||
    modifierKeys.has(key) ||
    key === "Enter" ||
    key === "Tab" ||
    key === "F4" ||
    (!ctrlKey && !metaKey && Array.from(key).length === 1)
  );
}

/**
 * Whether a chord selects all the text. A Latin layout names the letter in
 * `key`, e.g. AZERTY's "a" is on KeyQ. Other layouts report their own
 * character, e.g. "ф", so the physical key decides.
 */
export function selectsAll({
  key,
  code,
  altKey,
  ctrlKey,
  metaKey,
  shiftKey,
}: {
  key: string;
  code: string;
  altKey: boolean;
  ctrlKey: boolean;
  metaKey: boolean;
  shiftKey: boolean;
}): boolean {
  const letter = /^[a-z]$/i.test(key)
    ? key.toLowerCase() === "a"
    : code === "KeyA";
  return letter && ctrlKey !== metaKey && !altKey && !shiftKey;
}

type RebasedInput = {
  input: DraftInput;
  selection: TextSelection;
  restoreLiveReference?: true;
};

function restoreLiveReference(input: DraftInput, at: number): RebasedInput {
  return {
    input,
    selection: { start: at, end: at },
    restoreLiveReference: true,
  };
}

export function rebaseEditorInput(
  shown: DraftInput,
  current: DraftInput,
  value: string,
  selection: TextSelection,
  beforeInput?: TextSelection,
  deletionInputType?: string,
): RebasedInput {
  const token = current.reference;
  if (!token) {
    return { input: { text: value, reference: null }, selection };
  }

  const shownValue = displayDraft(shown);
  const oldToken = shown.reference;
  const oldAt = oldToken?.at ?? token.at;
  const oldLength = oldToken?.text.length ?? 0;
  const oldEnd = oldAt + oldLength;
  const redrawn =
    oldToken !== null &&
    oldToken.at === token.at &&
    shown.text === current.text &&
    oldToken.text !== token.text;
  const deletion =
    redrawn && !token.missing
      ? collapsedDeletionSpan(
          shownValue,
          value,
          selection,
          beforeInput,
          deletionInputType,
        )
      : null;
  const span = deletion ?? changedSpan(shownValue, value, beforeInput);
  const { start, end, inserted, exact } = span;
  const before = end <= oldAt && (start < oldAt || oldLength > 0);
  const after = start >= oldEnd;
  const coversReference = oldLength > 0 && start <= oldAt && end >= oldEnd;
  // Input over more than the reference replaces the selected text whole,
  // even when a pick repaired the placeholder it covers
  const coversMore = coversReference && end - start > oldLength;
  const repaired = redrawn && oldToken.missing && !token.missing;
  const deletionOverLiveRewrite =
    deletion !== null && !repaired && !before && !after;

  if (
    redrawn &&
    !token.missing &&
    !exact &&
    inferredEditTouchesReference(
      shownValue,
      value,
      span,
      oldAt,
      oldEnd,
      repaired,
    )
  ) {
    return restoreLiveReference(current, token.at + token.text.length);
  }

  // Use the pending key's selection for input over a redrawn token. A repair
  // also owns the edges of its placeholder, even for a collapsed caret.
  if (
    deletionOverLiveRewrite ||
    (redrawn &&
      exact &&
      !coversMore &&
      ((!before && !after && !coversReference) ||
        (repaired && selectionOnPlaceholder(span, oldAt, oldEnd))))
  ) {
    return replayEdit(
      shown,
      current,
      span,
      inserted,
      selection,
      deletionOverLiveRewrite,
    );
  }

  if (!before && !after) {
    // A live reference may be edited as ordinary text. A missing reference
    // is an atomic placeholder and only a full replacement repairs it.
    if (!token.missing || coversReference) {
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
  keepRewrittenText: boolean,
): RebasedInput {
  const shownValue = displayDraft(shown);
  const moved = draftSelection(
    current,
    shown,
    {
      value: shownValue,
      selection: { ...span, direction: "none" },
      focused: true,
    },
    span,
    false,
  );
  const currentValue = displayDraft(current);
  if (
    !moved ||
    moved.retry ||
    (keepRewrittenText &&
      shownValue.slice(span.start, span.end) !==
        currentValue.slice(moved.start, moved.end))
  ) {
    // A retry selection is near the user's place, but input that went
    // nowhere continues after the reference
    const token = current.reference;
    return restoreLiveReference(
      current,
      token ? token.at + token.text.length : (moved?.start ?? span.start),
    );
  }
  // A deletion the redraw left nothing to delete keeps the live reference,
  // e.g. one partly over a placeholder the user saw, which is refused
  // without a pick too
  if (
    !current.reference?.missing &&
    inserted === "" &&
    moved.start === moved.end
  ) {
    return restoreLiveReference(current, moved.start);
  }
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
