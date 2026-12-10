import { describe, expect, test } from "vitest";
import {
  type DraftInput,
  displayDraft,
  draftSelection,
  type EditorDom,
  keyActsOnRedraw,
  missingTokenAt,
  rebaseEditorInput,
  redrawnDeletionCaret,
  sameSelection,
  selectsAll,
} from "../src/components/Editor/rebaseInput";
import {
  applyListCompletion,
  type ListCompletion,
} from "../src/components/FormulaHelper/formulaCompletion";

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
    const result = rebaseEditorInput(shown, shown, "=1+Sour", caret(7));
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

  const picked = draft("=SUM(,B1)", 5, "Source!B1");
  const deleted = draft("=SUM(,B1)", 5, "#REF!", true);

  test("keeps input replacing part of the reference and the following comma", () => {
    const result = rebaseEditorInput(
      picked,
      deleted,
      "=SUM(Source!+B1)",
      { start: 12, end: 13 },
      { start: 12, end: 15 },
    );
    expect(result.input).toEqual(draft("=SUM(+B1)", 5, "#REF!", true));
    expect(result.selection).toEqual({ start: 10, end: 11 });
  });

  test("keeps input before the reference and moves the placeholder in UTF-16 offsets", () => {
    const result = rebaseEditorInput(
      picked,
      deleted,
      "=S😀rce!B1,B1)",
      caret(4),
      { start: 2, end: 8 },
    );
    expect(result.input).toEqual(draft("=S😀,B1)", 4, "#REF!", true));
    expect(result.selection).toEqual(caret(4));
  });

  test("keeps a deletion of text beside the reference", () => {
    const result = rebaseEditorInput(
      picked,
      deleted,
      "=SUM(Source!B1)",
      caret(12),
      { start: 12, end: 15 },
    );
    expect(result.input).toEqual(draft("=SUM(B1)", 5, "#REF!", true));
    expect(result.selection).toEqual(caret(10));
  });

  test("moves input wholly inside the old reference after the placeholder", () => {
    expect(
      rebaseEditorInput(picked, deleted, "=SUM(x!B1,B1)", caret(6), {
        start: 5,
        end: 11,
      }),
    ).toEqual({
      input: draft("=SUM(x,B1)", 5, "#REF!", true),
      selection: caret(11),
    });
  });

  test("still replaces the entire old reference when it was selected", () => {
    const selection = caret(7);
    expect(
      rebaseEditorInput(picked, deleted, "=SUM(C1,B1)", selection, {
        start: 5,
        end: 14,
      }),
    ).toEqual({ input: { text: "=SUM(C1,B1)", reference: null }, selection });
  });

  test("rejects a partial replacement that touches an already visible placeholder", () => {
    expect(
      rebaseEditorInput(deleted, deleted, "=SUM(#RE+B1)", caret(9), {
        start: 8,
        end: 11,
      }),
    ).toEqual({ input: deleted, selection: { start: 5, end: 10 } });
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

  test("rejects input over a deleted reference that a diff cannot place", () => {
    // Without the pre-input selection these read as edits inside "Source!B1"
    const rejected = { input: deleted, selection: { start: 5, end: 10 } };
    // "B2" pasted over "B1,"
    expect(
      rebaseEditorInput(picked, deleted, "=SUM(Source!B2B1)", caret(14)),
    ).toEqual(rejected);
    // "Sheet2!B1" pasted over the whole reference
    expect(
      rebaseEditorInput(picked, deleted, "=SUM(Sheet2!B1,B1)", caret(14)),
    ).toEqual(rejected);
    // "S" typed in front of the reference
    expect(
      rebaseEditorInput(picked, deleted, "=SUM(SSource!B1,B1)", caret(6)),
    ).toEqual(rejected);
  });

  test("places input beside a deleted reference by the pre-input selection", () => {
    expect(
      rebaseEditorInput(picked, deleted, "=SUM(Source!B2B1)", caret(14), {
        start: 12,
        end: 15,
      }),
    ).toEqual({
      input: draft("=SUM(B2B1)", 5, "#REF!", true),
      selection: caret(12),
    });
    expect(
      rebaseEditorInput(
        picked,
        deleted,
        "=SUM(SSource!B1,B1)",
        caret(6),
        caret(5),
      ),
    ).toEqual({
      input: draft("=SUM(S,B1)", 6, "#REF!", true),
      selection: caret(6),
    });
  });

  test("replays input over a renamed reference like a pending key", () => {
    // A pending key's selection of "B1," maps to "B1," in "X!B1,"
    const moved = draft("=SUM(,B1)", 5, "X!B1");
    expect(
      rebaseEditorInput(picked, moved, "=SUM(Source!+B1)", caret(13), {
        start: 12,
        end: 15,
      }),
    ).toEqual({
      input: { text: "=SUM(X!+B1)", reference: null },
      selection: caret(8),
    });
  });

  test.each([
    [6, "=SUM(Source!C1,B1)", 13],
    [7, "=SUM(C,B1)", 6],
  ])(
    "replays input with an added qualifier when the selection ends at %i",
    (end, text, offset) => {
      const original = draft("=SUM(,B1)", 5, "B1");
      const value = `=SUM(C${displayDraft(original).slice(end)}`;
      expect(
        rebaseEditorInput(original, picked, value, caret(6), {
          start: 5,
          end,
        }),
      ).toEqual({ input: { text, reference: null }, selection: caret(offset) });
    },
  );

  test.each([
    // "1," replaced by "2" keeps the row's place in the address
    [8, 10, "2", "=SUM(Destination!B2B1)", 19],
    // "SUM(S!B" replaced by "C"
    [1, 8, "C", "=C1,B1)", 2],
  ])(
    "maps input over %i–%i, partly in a renamed reference, by its address",
    (start, end, inserted, text, offset) => {
      const before = draft("=SUM(,B1)", 5, "S!B1");
      const current = draft("=SUM(,B1)", 5, "Destination!B1");
      const oldValue = displayDraft(before);
      const value = oldValue.slice(0, start) + inserted + oldValue.slice(end);
      expect(
        rebaseEditorInput(before, current, value, caret(start + 1), {
          start,
          end,
        }),
      ).toEqual({ input: { text, reference: null }, selection: caret(offset) });
    },
  );

  test("restores a live reference when a selection reaches into its rewritten qualifier", () => {
    // "UM(Sou" replaced by "+"
    const current = draft("=SUM(,B1)", 5, "X!B1");
    expect(
      rebaseEditorInput(picked, current, "=S+rce!B1,B1)", caret(3), {
        start: 2,
        end: 8,
      }),
    ).toEqual({
      input: current,
      selection: caret(9),
      restoreLiveReference: true,
    });
  });

  test.each([
    ["S!B1", "Destination!B1"],
    ["Source!B1", "X!B1"],
    ["S!A1:B1", "'😀 ! O''Brien'!A1:B1"],
  ])("keeps the edit in the address when %s becomes %s", (oldRef, newRef) => {
    const before = draft("=SUM(,B1)", 5, oldRef);
    const current = draft("=SUM(,B1)", 5, newRef);
    const end = 5 + oldRef.length;
    const oldValue = displayDraft(before);
    const value = `${oldValue.slice(0, end - 1)}2${oldValue.slice(end)}`;
    expect(
      rebaseEditorInput(before, current, value, caret(end), {
        start: end - 1,
        end,
      }),
    ).toEqual({
      input: { text: `=SUM(${newRef.slice(0, -1)}2,B1)`, reference: null },
      selection: caret(5 + newRef.length),
    });
  });

  test("restores a live reference when the selected part was rewritten", () => {
    expect(
      rebaseEditorInput(shown, renamed, "=1+Sour", caret(7), {
        start: 7,
        end: 12,
      }),
    ).toEqual({
      input: renamed,
      selection: caret(10),
      restoreLiveReference: true,
    });
    const moved = draft("=SUM(,B1)", 5, "Source!AA2");
    expect(
      rebaseEditorInput(picked, moved, "=SUM(Source!B3,B1)", caret(14), {
        start: 13,
        end: 14,
      }),
    ).toEqual({
      input: moved,
      selection: caret(15),
      restoreLiveReference: true,
    });
  });

  test("restores a redrawn live reference when the text diff could overlap it", () => {
    const current = draft("=SUM(,B1)", 5, "X!B1");
    for (const [value, offset] of [
      ["=SUM(Source!+B1)", 13],
      ["=SUM(7,B1)", 6],
      // A repeated digit can diff as an insertion after the old reference.
      ["=SUM(Source!B11,B1)", 14],
    ] as const) {
      expect(rebaseEditorInput(picked, current, value, caret(offset))).toEqual({
        input: current,
        selection: caret(9),
        restoreLiveReference: true,
      });
    }
  });

  test.each([
    ["deleteContentBackward", "=SUM(1,B1)", 5, "=SUM(Source!1,B1)", 12],
    ["deleteContentForward", "=SUM(B,B1)", 6, "=SUM(Source!B,B1)", 13],
  ])(
    "replays %s in the unchanged address",
    (inputType, value, at, text, moved) => {
      const original = draft("=SUM(,B1)", 5, "B1");
      expect(
        rebaseEditorInput(
          original,
          picked,
          value,
          caret(at),
          caret(6),
          inputType,
        ),
      ).toEqual({ input: { text, reference: null }, selection: caret(moved) });
    },
  );

  test("uses the old caret to distinguish repeated text in a deletion", () => {
    const original = draft("=SUM(B,B1)", 6, "B1");
    const current = draft("=SUM(B,B1)", 6, "Source!B1");
    // The first B belongs to the draft and the second B belongs to the pick.
    expect(
      rebaseEditorInput(
        original,
        current,
        "=SUM(B1,B1)",
        caret(6),
        caret(6),
        "deleteContentForward",
      ),
    ).toEqual({
      input: { text: "=SUM(BSource!1,B1)", reference: null },
      selection: caret(13),
    });
  });

  test("recovers a deletion of two UTF-16 code units in an unchanged qualifier", () => {
    const original = draft("=SUM(,B1)", 5, "'😀'!B1");
    const current = draft("=SUM(,B1)", 5, "'😀'!B2");
    expect(
      rebaseEditorInput(
        original,
        current,
        "=SUM(''!B1,B1)",
        caret(6),
        caret(8),
        "deleteContentBackward",
      ),
    ).toEqual({
      input: { text: "=SUM(''!B2,B1)", reference: null },
      selection: caret(6),
    });
  });

  test.each([
    ["deleteContentBackward", "=SUM(1,B1)", 6],
    ["deleteContentForward", "=SUM(1,B1)", 6],
    ["deleteWordBackward", "=SUM(1,B1)", 5],
  ])(
    "keeps the live reference when %s cannot establish the span",
    (inputType, value, at) => {
      const original = draft("=SUM(,B1)", 5, "B1");
      expect(
        rebaseEditorInput(
          original,
          picked,
          value,
          caret(at),
          caret(6),
          inputType,
        ),
      ).toEqual({
        input: picked,
        selection: caret(14),
        restoreLiveReference: true,
      });
    },
  );

  test("keeps the live reference when the recovered deletion covers rewritten text", () => {
    const current = draft("=SUM(,B1)", 5, "X!B1");
    expect(
      rebaseEditorInput(
        picked,
        current,
        "=SUM(B1,B1)",
        caret(5),
        caret(12),
        "deleteContentBackward",
      ),
    ).toEqual({
      input: current,
      selection: caret(9),
      restoreLiveReference: true,
    });
  });

  test("accepts an explicit replacement of the whole redrawn live reference", () => {
    const value = "=1+7";
    expect(
      rebaseEditorInput(shown, renamed, value, caret(4), { start: 3, end: 12 }),
    ).toEqual({ input: { text: value, reference: null }, selection: caret(4) });
  });

  test("keeps the live anchor if the only text deleted was the repaired placeholder", () => {
    const repaired = draft("=SUM(,B1)", 5, "C1");
    expect(
      rebaseEditorInput(deleted, repaired, "=SUM(,B1)", caret(5), {
        start: 5,
        end: 10,
      }),
    ).toEqual({
      input: repaired,
      selection: caret(7),
      restoreLiveReference: true,
    });
  });

  test("puts input after a reference that repairs the placeholder it overlapped", () => {
    expect(
      rebaseEditorInput(deleted, picked, "=SUM(#Rx,B1)", caret(8), {
        start: 7,
        end: 10,
      }),
    ).toEqual({
      input: { text: "=SUM(Source!B1x,B1)", reference: null },
      selection: caret(15),
    });
  });

  test.each([
    // "#REF!," replaced by "x"
    [5, 11, "x", "=SUM(xB1)"],
    // The whole formula replaced by "5"
    [0, 14, "5", "5"],
  ])(
    "replaces a selection %i–%i past a repaired placeholder whole",
    (start, end, inserted, text) => {
      const repaired = draft("=SUM(,B1)", 5, "C1");
      const oldValue = displayDraft(deleted);
      const value = oldValue.slice(0, start) + inserted + oldValue.slice(end);
      const selection = caret(start + inserted.length);
      expect(
        rebaseEditorInput(deleted, repaired, value, selection, { start, end }),
      ).toEqual({ input: { text, reference: null }, selection });
    },
  );

  test.each([
    // "M(#R" deleted
    [3, 7, "=SUEF!,B1)"],
    // "F!,B" deleted
    [8, 12, "=SUM(#RE1)"],
  ])(
    "refuses a deletion %i–%i partly over a placeholder a pick repairs",
    (start, end, value) => {
      const repaired = draft("=SUM(,B1)", 5, "C1");
      expect(
        rebaseEditorInput(deleted, repaired, value, caret(start), {
          start,
          end,
        }),
      ).toEqual({
        input: repaired,
        selection: caret(7),
        restoreLiveReference: true,
      });
    },
  );

  test("puts input after a repaired reference that a selection partly covered", () => {
    // "M(#R" replaced by "x"
    const repaired = draft("=SUM(,B1)", 5, "C1");
    expect(
      rebaseEditorInput(deleted, repaired, "=SUxEF!,B1)", caret(4), {
        start: 3,
        end: 7,
      }),
    ).toEqual({
      input: { text: "=SUM(C1x,B1)", reference: null },
      selection: caret(8),
    });
  });

  test.each([
    [5, 5, "=SUM(-1#REF!,B1)"],
    [10, 10, "=SUM(#REF!-1,B1)"],
    [5, 10, "=SUM(-1,B1)"],
  ])(
    "replays input at selection %i–%i after the repaired reference",
    (start, end, value) => {
      const repaired = draft("=SUM(,B1)", 5, "C1");
      expect(
        rebaseEditorInput(deleted, repaired, value, caret(start + 2), {
          start,
          end,
        }),
      ).toEqual({
        input: { text: "=SUM(C1-1,B1)", reference: null },
        selection: caret(9),
      });
    },
  );
});

describe("draftSelection", () => {
  const sum = (token: string, missing = false) =>
    draft("=SUM(", 5, token, missing);
  const selection = (
    start: number,
    end = start,
    direction: EditorDom["selection"]["direction"] = "none",
  ): EditorDom["selection"] => ({ start, end, direction });
  const dom = (
    value: string,
    start: number,
    end = start,
    focused = true,
    direction: EditorDom["selection"]["direction"] = "none",
  ) => ({ value, selection: selection(start, end, direction), focused });
  const stored = caret(0);

  test("puts the caret after a reference that repairs a placeholder", () => {
    // A pick replaced the placeholder, which the redraw had selected
    expect(
      draftSelection(
        sum("C1"),
        sum("#REF!", true),
        dom("=SUM(#REF!", 5, 10),
        stored,
        true,
      ),
    ).toEqual(selection(7));
  });

  test("keeps the caret after later text when a pick repairs a placeholder", () => {
    const after = { text: "=SUM()", reference: null };
    const repaired = {
      ...after,
      reference: { at: 5, text: "C1", missing: false },
    };
    const deleted = {
      ...after,
      reference: { at: 5, text: "#REF!", missing: true },
    };
    expect(
      draftSelection(repaired, deleted, dom("=SUM(#REF!)", 11), stored, true),
    ).toEqual(selection(8));
    expect(
      draftSelection(repaired, deleted, dom("=SUM(#REF!)", 3), stored, true),
    ).toEqual(selection(3));
    // A caret at the placeholder's edge is on it
    expect(
      draftSelection(repaired, deleted, dom("=SUM(#REF!)", 10), stored, true),
    ).toEqual(selection(7));
  });

  test("preserves selections touching either edge of a repaired placeholder", () => {
    const repaired = draft("=SUM(,B1)", 5, "C1");
    const deleted = draft("=SUM(,B1)", 5, "#REF!", true);
    const value = displayDraft(deleted);
    expect(
      draftSelection(repaired, deleted, dom(value, 1, 5), stored, true),
    ).toEqual(selection(1, 5));
    expect(
      draftSelection(
        repaired,
        deleted,
        dom(value, 10, 14, true, "backward"),
        stored,
        true,
      ),
    ).toEqual(selection(7, 11, "backward"));
  });

  test("maps the caret through a renamed reference", () => {
    expect(
      draftSelection(
        sum("Data!B1"),
        sum("Source!B1"),
        dom("=SUM(Source!B1", 14),
        stored,
        true,
      ),
    ).toEqual(selection(12));
  });

  test("maps a backward selection through a renamed reference", () => {
    const original = draft("=SUM(,B1)", 5, "Source!B1");
    const updated = draft("=SUM(,B1)", 5, "X!B1");
    expect(
      draftSelection(
        updated,
        original,
        dom(displayDraft(original), 14, 17, true, "backward"),
        stored,
        true,
      ),
    ).toEqual(selection(9, 12, "backward"));
  });

  test("keeps a backward selection on the row digit through a longer rename", () => {
    const original = sum("S!B1");
    expect(
      draftSelection(
        sum("Destination!B1"),
        original,
        dom(displayDraft(original), 8, 9, true, "backward"),
        stored,
        false,
      ),
    ).toEqual(selection(18, 19, "backward"));
  });

  test("maps each end of a selection by the part of a renamed reference it is in", () => {
    const original = draft("=SUM(,B1)", 5, "S!B1");
    const renamed = draft("=SUM(,B1)", 5, "Destination!B1");
    const shown = displayDraft(original);
    const pending = (
      start: number,
      end: number,
      direction: EditorDom["selection"]["direction"] = "none",
    ) =>
      draftSelection(
        renamed,
        original,
        dom(shown, start, end, true, direction),
        stored,
        false,
      );
    // "1," keeps the row digit and the comma after the reference
    expect(pending(8, 10, "backward")).toEqual(selection(18, 20, "backward"));
    // "SUM(S!B" keeps the text before the reference and the column letter
    expect(pending(1, 8)).toEqual(selection(1, 18));
  });

  test("maps the beginning of a partial address selection past an added qualifier", () => {
    const original = sum("B1");
    const qualified = sum("Source!B1");
    const value = displayDraft(original);
    const pending = (
      start: number,
      end: number,
      direction: EditorDom["selection"]["direction"] = "none",
    ) =>
      draftSelection(
        qualified,
        original,
        dom(value, start, end, true, direction),
        stored,
        false,
      );
    expect(pending(5, 6, "forward")).toEqual(selection(12, 13, "forward"));
    expect(pending(5, 6, "backward")).toEqual(selection(12, 13, "backward"));
    expect(pending(4, 5)).toEqual(selection(4, 5));
    expect(pending(5, 5)).toEqual(selection(5));
    expect(pending(5, 7)).toEqual(selection(5, 14));
  });

  test("retries near its place a selection that reaches into a rewritten sheet name", () => {
    const original = draft("=SUM(,B1)", 5, "Source!B1");
    const renamed = draft("=SUM(,B1)", 5, "X!B1");
    const shown = displayDraft(original);
    const pending = (start: number, end = start) =>
      draftSelection(renamed, original, dom(shown, start, end), stored, false);
    // "UM(Sou": its end stays in the sheet name
    expect(pending(2, 8)).toEqual({ ...selection(2, 6), retry: true });
    // A caret in "Sou|rce"
    expect(pending(8)).toEqual({ ...selection(6), retry: true });
    // "ce!B": only its start is in the rewritten sheet name
    expect(pending(9, 13)).toEqual({ ...selection(6, 8), retry: true });
  });

  test("keeps a place in a sheet name when only the address moved", () => {
    const original = draft("=SUM(,B1)", 5, "Source!B1");
    const moved = draft("=SUM(,B1)", 5, "Source!B2");
    const shown = displayDraft(original);
    const pending = (start: number, end = start) =>
      draftSelection(moved, original, dom(shown, start, end), stored, false);
    expect(pending(8)).toEqual(selection(8));
    expect(pending(2, 8)).toEqual(selection(2, 8));
    // A caret in the rewritten address retries where it was
    expect(pending(13)).toEqual({ ...selection(13), retry: true });
  });

  test("keeps the caret after a deleted reference for a pending key", () => {
    const shown = dom("=SUM(Source!B1", 14);
    const deleted = sum("#REF!", true);
    expect(
      draftSelection(deleted, sum("Source!B1"), shown, stored, false),
    ).toEqual(selection(10));
    expect(
      draftSelection(deleted, sum("Source!B1"), shown, stored, true),
    ).toEqual(selection(5, 10));
  });

  test("moves a pending key out of a deleted reference", () => {
    const deleted = sum("#REF!", true);
    expect(
      draftSelection(
        deleted,
        sum("Source!B1"),
        dom("=SUM(Source!B1", 8),
        stored,
        false,
      ),
    ).toEqual(selection(10));
    expect(
      draftSelection(
        deleted,
        sum("Source!B1"),
        dom("=SUM(Source!B1", 5),
        stored,
        false,
      ),
    ).toEqual(selection(5));
    // The first six characters alone would map to the entire shorter token.
    expect(
      draftSelection(
        deleted,
        sum("Source!B1"),
        dom("=SUM(Source!B1", 5, 11),
        stored,
        false,
      ),
    ).toEqual(selection(10));
    // A selection of the whole reference is the user's to replace
    expect(
      draftSelection(
        deleted,
        sum("Source!B1"),
        dom("=SUM(Source!B1", 5, 14),
        stored,
        false,
      ),
    ).toEqual(selection(5, 10));
  });

  test("keeps the selected text beside a deleted reference for a pending key", () => {
    const original = draft("=SUM(,B1)", 5, "Source!B1");
    const deleted = draft("=SUM(,B1)", 5, "#REF!", true);
    const shown = displayDraft(original);
    const pending = (start: number, end: number) =>
      draftSelection(deleted, original, dom(shown, start, end), stored, false);
    // "B1," keeps its comma, after the placeholder
    expect(pending(12, 15)).toEqual(selection(10, 11));
    // However much of the reference the selection covers
    expect(
      draftSelection(
        deleted,
        original,
        dom(shown, 7, 15, true, "backward"),
        stored,
        false,
      ),
    ).toEqual(selection(10, 11, "backward"));
    // "UM(Sou" keeps "UM(", before the placeholder
    expect(pending(2, 8)).toEqual(selection(2, 5));
    // A new draft whose text already shows the placeholder
    expect(
      draftSelection(
        deleted,
        null,
        dom(displayDraft(deleted), 7, 12),
        stored,
        false,
      ),
    ).toEqual(selection(10, 12));
  });

  describe("after a key that acted on the text shown before a first pick", () => {
    const unpicked: DraftInput = { text: "=SUM(,B1)", reference: null };
    const picked = draft("=SUM(,B1)", 5, "B1");
    const value = displayDraft(unpicked);
    const afterKey = (
      start: number,
      end = start,
      direction: EditorDom["selection"]["direction"] = "none",
      afterNativeKey = true,
    ) =>
      draftSelection(
        picked,
        unpicked,
        dom(value, start, end, true, direction),
        stored,
        false,
        afterNativeKey,
      );

    test("keeps the caret the key moved", () => {
      // e.g. Ctrl+E on macOS, to the end of the line
      expect(afterKey(9)).toEqual(selection(11));
      // e.g. Ctrl+A on macOS, to the start of the line
      expect(afterKey(0)).toEqual(selection(0));
    });

    test("puts a caret the key left at the pick after the reference", () => {
      expect(afterKey(5)).toEqual(selection(7));
    });

    test("keeps a selection the key made, with its direction", () => {
      expect(afterKey(0, 9, "forward")).toEqual(selection(0, 11, "forward"));
    });

    test("keeps a selection ending at the pick before the reference", () => {
      expect(afterKey(0, 5, "backward")).toEqual(selection(0, 5, "backward"));
      expect(afterKey(4, 5, "forward")).toEqual(selection(4, 5, "forward"));
    });

    test("moves a selection starting at the pick past the reference", () => {
      expect(afterKey(5, 6, "forward")).toEqual(selection(7, 8, "forward"));
    });

    test("otherwise puts the caret after the pick", () => {
      expect(afterKey(9, 9, "none", false)).toEqual(selection(7));
    });
  });

  test("leaves the selection of an unchanged draft", () => {
    expect(
      draftSelection(sum("C1"), sum("C1"), dom("=SUM(C1", 6), stored, true),
    ).toBeNull();
  });

  test("keeps the caret the user placed in a new draft's text", () => {
    const text = { text: "=SUM(A1,B1)", reference: null };
    expect(
      draftSelection(text, null, dom("=SUM(A1,B1)", 7), caret(11), true),
    ).toEqual(selection(7));
    expect(
      draftSelection(
        text,
        null,
        dom("=SUM(A1,B1)", 7, 7, false),
        caret(11),
        true,
      ),
    ).toEqual(selection(11));
    expect(draftSelection(text, null, dom("=1", 2), caret(11), true)).toEqual(
      selection(11),
    );
  });

  test("keeps the backward selection the user placed in a new draft", () => {
    const text = { text: "=SUM(A1,B1)", reference: null };
    expect(
      draftSelection(
        text,
        null,
        dom(text.text, 5, 8, true, "backward"),
        caret(11),
        true,
      ),
    ).toEqual(selection(5, 8, "backward"));
  });
});

describe("redrawnDeletionCaret", () => {
  const original = draft("=SUM(,B1)", 5, "S!B1");
  const renamed = draft("=SUM(,B1)", 5, "Destination!B1");
  const moved = draft("=SUM(,B1)", 5, "S!B2");

  test("lets a deletion in an unchanged address act on the redraw", () => {
    // Backspace after "B1", Delete before "1", Backspace after "!B"
    expect(redrawnDeletionCaret(renamed, original, 9, false)).toBe(19);
    expect(redrawnDeletionCaret(renamed, original, 8, true)).toBe(18);
    expect(redrawnDeletionCaret(renamed, original, 8, false)).toBe(18);
  });

  test("lets a deletion beside the reference act on the redraw", () => {
    expect(redrawnDeletionCaret(renamed, original, 5, false)).toBe(5);
    expect(redrawnDeletionCaret(renamed, original, 9, true)).toBe(19);
    expect(redrawnDeletionCaret(renamed, original, 0, false)).toBe(0);
  });

  test("leaves a deletion of a rewritten character to the shown text", () => {
    // The bang and the sheet name were rewritten
    expect(redrawnDeletionCaret(renamed, original, 7, false)).toBeNull();
    expect(redrawnDeletionCaret(renamed, original, 5, true)).toBeNull();
    // The row digit itself changed
    expect(redrawnDeletionCaret(moved, original, 9, false)).toBeNull();
  });

  test("defers a deletion on a placeholder that a pick repaired", () => {
    const deleted = draft("=SUM(,B1)", 5, "#REF!", true);
    const repaired = draft("=SUM(,B1)", 5, "C1");
    expect(redrawnDeletionCaret(repaired, deleted, 7, false)).toBeNull();
    expect(redrawnDeletionCaret(repaired, deleted, 7, true)).toBeNull();
    // The caret goes before the repaired reference, not after it
    expect(redrawnDeletionCaret(repaired, deleted, 5, false)).toBe(5);
    expect(redrawnDeletionCaret(repaired, deleted, 10, true)).toBe(7);
  });

  test("deletes from the address a qualifier was added in front of", () => {
    const unqualified = draft("=SUM(,B1)", 5, "S1");
    const qualified = draft("=SUM(,B1)", 5, "Source!S1");
    // Both parts start with "S": either key deletes the address's "S"
    expect(redrawnDeletionCaret(qualified, unqualified, 5, true)).toBe(12);
    expect(redrawnDeletionCaret(qualified, unqualified, 6, false)).toBe(13);
  });

  test("defers every deletion over a first pick the user has not seen", () => {
    const unpicked: DraftInput = { text: "=SUM(,B1)", reference: null };
    const picked = draft("=SUM(,B1)", 5, "B1");
    expect(redrawnDeletionCaret(picked, unpicked, 5, false)).toBeNull();
    expect(redrawnDeletionCaret(picked, unpicked, 5, true)).toBeNull();
    expect(redrawnDeletionCaret(picked, unpicked, 0, false)).toBeNull();
    expect(redrawnDeletionCaret(picked, unpicked, 9, true)).toBeNull();
  });
});

describe("keyActsOnRedraw", () => {
  const key = (name: string, { ctrlKey = false, metaKey = false } = {}) =>
    keyActsOnRedraw({ key: name, ctrlKey, metaKey });

  test("accepts characters, navigation, modifiers and editor keys", () => {
    for (const name of ["a", ")", " ", "å", "😀"]) {
      expect(key(name)).toBe(true);
    }
    for (const name of ["ArrowLeft", "Escape", "Shift", "Meta", "Enter"]) {
      expect(key(name)).toBe(true);
    }
    expect(key("F4")).toBe(true);
    expect(key("Tab")).toBe(true);
  });

  test("leaves deletions and unknown keys to the shown text", () => {
    for (const name of ["Backspace", "Delete", "Unidentified", "Process"]) {
      expect(key(name)).toBe(false);
    }
    // macOS text bindings, and paste
    expect(key("h", { ctrlKey: true })).toBe(false);
    expect(key("d", { ctrlKey: true })).toBe(false);
    expect(key("v", { metaKey: true })).toBe(false);
  });
});

describe("selectsAll", () => {
  const chord = (
    key: string,
    code: string,
    { altKey = false, ctrlKey = false, metaKey = false, shiftKey = false } = {},
  ) => selectsAll({ key, code, altKey, ctrlKey, metaKey, shiftKey });

  test("finds select-all by its letter on Latin layouts", () => {
    expect(chord("a", "KeyA", { ctrlKey: true })).toBe(true);
    // Caps Lock
    expect(chord("A", "KeyA", { metaKey: true })).toBe(true);
    // AZERTY's "a" and "q"
    expect(chord("a", "KeyQ", { ctrlKey: true })).toBe(true);
    expect(chord("q", "KeyA", { ctrlKey: true })).toBe(false);
  });

  test("finds select-all by its key on other layouts", () => {
    expect(chord("ф", "KeyA", { ctrlKey: true })).toBe(true);
    expect(chord("α", "KeyA", { metaKey: true })).toBe(true);
    expect(chord("й", "KeyQ", { ctrlKey: true })).toBe(false);
  });

  test("needs exactly one of Ctrl and Meta and no other modifier", () => {
    expect(chord("a", "KeyA")).toBe(false);
    expect(chord("a", "KeyA", { ctrlKey: true, metaKey: true })).toBe(false);
    expect(chord("a", "KeyA", { ctrlKey: true, altKey: true })).toBe(false);
    expect(chord("A", "KeyA", { ctrlKey: true, shiftKey: true })).toBe(false);
  });
});

describe("sameSelection", () => {
  const at = (
    start: number,
    end: number,
    direction: "forward" | "backward" | "none",
  ) => ({ start, end, direction });

  test("accepts a reported forward direction only when the browser coerces none", () => {
    const none = at(5, 10, "none");
    const forward = at(5, 10, "forward");
    expect(sameSelection(none, forward, true)).toBe(true);
    expect(sameSelection(none, forward, false)).toBe(false);
    expect(sameSelection(forward, none, false)).toBe(false);
    expect(sameSelection(forward, forward, false)).toBe(true);
    expect(sameSelection(none, none, false)).toBe(true);
  });

  test("tells a backward selection apart", () => {
    const backward = at(5, 10, "backward");
    expect(sameSelection(backward, at(5, 10, "forward"), true)).toBe(false);
    expect(sameSelection(at(5, 10, "none"), backward, true)).toBe(false);
    expect(sameSelection(backward, backward, false)).toBe(true);
  });

  test("ignores the direction of a caret but not its offsets", () => {
    expect(sameSelection(at(5, 5, "none"), at(5, 5, "backward"), false)).toBe(
      true,
    );
    expect(sameSelection(at(5, 5, "none"), at(6, 6, "none"), false)).toBe(
      false,
    );
    expect(sameSelection(at(5, 10, "none"), at(5, 9, "forward"), true)).toBe(
      false,
    );
  });
});

describe("missingTokenAt", () => {
  test("finds a caret on a missing placeholder", () => {
    const input = draft("=1+SU", 5, "#REF!", true);
    expect(missingTokenAt(input, 4)).toBeNull();
    expect(missingTokenAt(input, 5)).toBe(5);
    expect(missingTokenAt(input, 7)).toBe(5);
    expect(missingTokenAt(input, 10)).toBe(5);
    expect(missingTokenAt(input, 11)).toBeNull();
    expect(missingTokenAt(draft("=1+SU", 5, "B1"), 6)).toBeNull();
  });

  test("applies a completion in front of the placeholder", () => {
    const input = draft("=1+SU", 5, "#REF!", true);
    const list: ListCompletion = {
      kind: "list",
      prefix: "SU",
      matches: [{ kind: "builtin", name: "SUM", description: "" }],
      replaceFrom: 2,
    };
    const at = missingTokenAt(input, 10);
    expect(at).toBe(5);
    const result = applyListCompletion(displayDraft(input), at ?? 10, list, 0);
    expect(result).toEqual({ text: "=1+SUM(#REF!", cursor: 7 });
    const rebased = rebaseEditorInput(
      input,
      input,
      result.text,
      caret(result.cursor),
    );
    expect(rebased.input).toEqual(draft("=1+SUM(", 7, "#REF!", true));
    expect(rebased.selection).toEqual(caret(7));
  });
});
