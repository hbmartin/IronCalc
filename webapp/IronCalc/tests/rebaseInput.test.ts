import { describe, expect, test } from "vitest";
import {
  type DraftInput,
  displayDraft,
  rebaseEditorInput,
} from "../src/components/Editor/rebaseInput";

const draft = (
  text: string,
  at: number,
  token: string,
  missing = false,
): DraftInput => ({
  text,
  reference: { at, text: token, missing },
});
const shown = draft("=1+", 3, "Source!B1");
const renamed = draft("=1+", 3, "Data!B1");
const missing = draft("=1+", 3, "#REF!", true);
const caret = (position: number) => ({ start: position, end: position });

describe("rebaseEditorInput", () => {
  test("uses the shown reference even after the model is already synchronized", () => {
    const result = rebaseEditorInput(
      shown,
      renamed,
      "=1+Source!B1*2",
      caret(14),
    );
    expect(result.input).toEqual({ text: "=1+Data!B1*2", reference: null });
    expect(result.selection).toEqual(caret(12));
  });

  test("preserves edits before the token and the selection in UTF-16 offsets", () => {
    const result = rebaseEditorInput(
      shown,
      renamed,
      "=😀1+Source!B1",
      caret(3),
      caret(1),
    );
    expect(result.input.text).toBe("=😀1+Data!B1");
    expect(result.selection).toEqual(caret(3));
  });

  test("keeps editing a live reference as literal text", () => {
    const result = rebaseEditorInput(shown, renamed, "=1+Sour", caret(7));
    expect(result.input).toEqual({ text: "=1+Sour", reference: null });
  });

  test("preserves input after a deleted reference without repairing it", () => {
    const result = rebaseEditorInput(
      shown,
      missing,
      "=1+Source!B1)",
      caret(13),
    );
    expect(result.input).toEqual(draft("=1+)", 3, "#REF!", true));
    expect(displayDraft(result.input)).toBe("=1+#REF!)");
    expect(result.selection).toEqual(caret(9));
  });

  test("moves the missing position after an edit before it", () => {
    const result = rebaseEditorInput(missing, missing, "=10+#REF!", caret(3));
    expect(result.input).toEqual(draft("=10+", 4, "#REF!", true));
  });

  test("accepts a whole-placeholder replacement or deletion", () => {
    const selection = { start: 3, end: 8 };
    expect(
      rebaseEditorInput(missing, missing, "=1+5", caret(4), selection).input,
    ).toEqual({ text: "=1+5", reference: null });
    expect(
      rebaseEditorInput(missing, missing, "=1+", caret(3), selection).input,
    ).toEqual({ text: "=1+", reference: null });
  });

  test("restores the placeholder after a partial edit", () => {
    const result = rebaseEditorInput(missing, missing, "=1+#REF", caret(7));
    expect(result).toEqual({ input: missing, selection: { start: 3, end: 8 } });
  });

  test("uses pre-input selection to distinguish identical text", () => {
    const original = draft("=SUM(A1:)", 5, "A1");
    const updated = draft("=SUM(A1:)", 5, "A2");
    const result = rebaseEditorInput(
      original,
      updated,
      "=SUM(A1A1A1:)",
      caret(7),
      caret(5),
    );
    expect(result.input.text).toBe("=SUM(A1A2A1:)");
  });
});
