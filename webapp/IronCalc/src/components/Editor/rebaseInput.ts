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
