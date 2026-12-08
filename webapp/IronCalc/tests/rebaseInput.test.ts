import { describe, expect, test } from "vitest";
import { rebaseEditorInput } from "../src/components/Editor/rebaseInput";

// The editor showed "=1+Source!B1" (the reference at the end of "=1+"), then
// the sheet was renamed to "Data" or deleted before the editor was redrawn.
const text = "=1+";
const slot = 3;
const shown = "Source!B1";

describe("rebaseEditorInput", () => {
  test("moves input after the reference onto the rebuilt reference", () => {
    expect(
      rebaseEditorInput(text, slot, shown, "Data!B1", "=1+Source!B1*2", 14),
    ).toEqual({ text: "=1+Data!B1*2", caret: 12 });
  });

  test("keeps input before the reference where it was", () => {
    expect(
      rebaseEditorInput(text, slot, shown, "Data!B1", "=10+Source!B1", 3),
    ).toEqual({ text: "=10+Data!B1", caret: 3 });
  });

  test("keeps the text around a reference in the middle of the formula", () => {
    expect(
      rebaseEditorInput(
        "=SUM(,C1)",
        5,
        shown,
        "Data!B1",
        "=SUM(Source!B1:B2,C1)",
        17,
      ),
    ).toEqual({ text: "=SUM(Data!B1:B2,C1)", caret: 15 });
  });

  test("drops a deleted reference and keeps the input", () => {
    expect(
      rebaseEditorInput(text, slot, shown, "", "=1+Source!B1*2", 14),
    ).toEqual({ text: "=1+*2", caret: 5 });
  });

  test("keeps an input that changed the reference itself as typed", () => {
    expect(
      rebaseEditorInput(text, slot, shown, "Data!B1", "=1+Sour", 7),
    ).toEqual({ text: "=1+Sour", caret: 7 });
  });
});
