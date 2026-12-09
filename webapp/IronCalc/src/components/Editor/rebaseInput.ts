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
  return { start, end, inserted: after.slice(start, afterEnd) };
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

export interface EditorDom {
  value: string;
  selection: TextSelection;
  focused: boolean;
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
): TextSelection | null {
  const value = displayDraft(draft);
  const token = draft.reference;
  const oldToken = old?.reference;
  let selection: TextSelection | null = null;
  if (!old) {
    if (dom.focused && dom.value === value) {
      // The user already placed the caret in this text, e.g. by clicking in
      // the formula bar to start the draft
      selection = dom.selection;
    } else if (!token) {
      selection = stored;
    } else {
      const end = token.at + token.text.length;
      selection = { start: end, end };
    }
  } else if (dom.value !== value) {
    const tokenEnd = token ? token.at + token.text.length : value.length;
    if (
      oldToken &&
      token &&
      oldToken.at === token.at &&
      old.text === draft.text
    ) {
      const { start, end } = dom.selection;
      const onPlaceholder =
        oldToken.missing &&
        start <= oldToken.at + oldToken.text.length &&
        end >= oldToken.at;
      // A pick that repairs the placeholder the user was on is followed by
      // the caret. Otherwise the caret stays where it was in the text: a peer
      // renamed or deleted the reference, or the user was editing elsewhere.
      selection = onPlaceholder
        ? { start: tokenEnd, end: tokenEnd }
        : mapSelection(
            dom.selection,
            token.at,
            oldToken.text.length,
            token.text.length,
          );
    } else {
      // A picked reference is followed by the caret
      selection = { start: tokenEnd, end: tokenEnd };
    }
  }
  if (token?.missing && !oldToken?.missing) {
    const end = token.at + token.text.length;
    if (selectNewlyMissing) {
      selection = { start: token.at, end };
    } else if (
      selection &&
      selection.start < end &&
      selection.end > token.at &&
      !(selection.start <= token.at && selection.end >= end)
    ) {
      // The pending key would land inside the placeholder, which only a full
      // replacement can change: it goes after it
      selection = { start: end, end };
    }
  }
  return selection;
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
  const oldAt = shown.reference?.at ?? token.at;
  const oldLength = shown.reference?.text.length ?? 0;
  const oldEnd = oldAt + oldLength;
  const { start, end, inserted } = changedSpan(shownValue, value, beforeInput);
  const before = end <= oldAt && (start < oldAt || oldLength > 0);
  const after = start >= oldEnd;

  if (!before && !after) {
    // A live reference may be edited as ordinary text. A missing reference
    // is an atomic placeholder and only a full replacement repairs it.
    if (!token.missing || (oldLength > 0 && start <= oldAt && end >= oldEnd)) {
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
