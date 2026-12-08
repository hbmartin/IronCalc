import { readFileSync } from "node:fs";
import { initSync, type Model } from "@ironcalc/wasm";
import { beforeAll, describe, expect, test } from "vitest";
import { WorkbookState } from "../src/components/workbookState";

beforeAll(() => {
  initSync({
    module: readFileSync(
      new URL("../../../bindings/wasm/pkg/wasm_bg.wasm", import.meta.url),
    ),
  });
});

type Sheet = { instance_id?: string; name: string; state: string };

// The sheets of a workbook, which tests change as another user would
function fakeModel(sheets: Sheet[], selected = 0) {
  const model = {
    sheets,
    selected,
    getWorksheetsProperties: () => model.sheets,
    getSelectedSheet: () => model.selected,
    setSelectedSheet: (sheet: number) => {
      if (!model.sheets[sheet]) {
        throw new Error("Sheet not found");
      }
      model.selected = sheet;
    },
  };
  return model;
}

function editOn(model: ReturnType<typeof fakeModel>, sheet: number) {
  const state = new WorkbookState();
  state.startEditingCell(model as unknown as Model, {
    sheet,
    row: 1,
    column: 1,
    text: "Draft",
    cursorStart: 5,
    cursorEnd: 5,
    focus: "cell",
    activeRanges: [],
    mode: "accept",
    editorWidth: 100,
    editorHeight: 20,
  });
  return state;
}

const visible = (instance_id?: string, name = "Sheet") => ({
  instance_id,
  name,
  state: "visible",
});

describe("syncEditingCell", () => {
  test("follows the edited sheet when sheets move", () => {
    const model = fakeModel([visible("a"), visible("b"), visible("c")], 2);
    const state = editOn(model, 2);
    model.sheets = [model.sheets[2], model.sheets[0], model.sheets[1]];
    const cell = state.syncEditingCell(model as unknown as Model);
    expect(cell?.sheet).toBe(0);
    expect(state.getEditingCell()?.sheet).toBe(0);
  });

  test("drops the edit when its sheet is deleted", () => {
    const model = fakeModel([visible("a"), visible("b"), visible("c")], 2);
    const state = editOn(model, 2);
    model.sheets = model.sheets.slice(0, 2);
    expect(state.syncEditingCell(model as unknown as Model)).toBeNull();
    expect(state.getEditingCell()).toBeNull();
  });

  test("does not start a draft without a worksheet instance id", () => {
    const model = fakeModel([visible(), visible()], 1);
    const state = editOn(model, 1);
    expect(state.getEditingCell()).toBeNull();
  });

  test("drops a draft if the model changes even when worksheet ids match", () => {
    const original = fakeModel([visible("a")]);
    const replacement = fakeModel([visible("a")]);
    const state = editOn(original, 0);
    expect(state.syncEditingCell(replacement as unknown as Model)).toBeNull();
  });

  test("rebuilds a pending reference after the referenced sheet moves and is renamed", () => {
    const model = fakeModel([visible("a", "Edited"), visible("b", "Source")]);
    const state = editOn(model, 0);
    const range = {
      sheet: 1,
      rowStart: 1,
      rowEnd: 1,
      columnStart: 3,
      columnEnd: 3,
    };
    expect(state.setEditingReference(range, 1, 3)).toBe(true);
    model.sheets = [{ ...model.sheets[1], name: "Renamed" }, model.sheets[0]];
    expect(state.syncEditingCell(model as unknown as Model)).toMatchObject({
      sheet: 1,
      referencedRange: { range: { sheet: 0 }, str: "Renamed!C1" },
    });
  });

  test("keeps the text and caret when the reference sheet is replaced", () => {
    const model = fakeModel([visible("a", "Edited"), visible("b", "Source")]);
    const state = editOn(model, 0);
    const range = {
      sheet: 1,
      rowStart: 1,
      rowEnd: 1,
      columnStart: 3,
      columnEnd: 3,
    };
    expect(state.setEditingReference(range, 1, 3)).toBe(true);
    model.sheets[1] = visible("replacement", "Source");
    expect(state.syncEditingCell(model as unknown as Model)).toMatchObject({
      text: "Draft",
      cursorStart: 5,
      referencedRange: null,
      needsReplacementReference: true,
    });
    expect(state.getEditingText()).toBe("Draft");
    expect(state.setEditingReference(range, 1, 3)).toBe(true);
    expect(state.getEditingCell()?.needsReplacementReference).toBe(false);
  });
});

describe("cancelEditingCell", () => {
  test("returns to the edited sheet wherever it moved", () => {
    const model = fakeModel([visible("a"), visible("b"), visible("c")], 2);
    const state = editOn(model, 2);
    model.selected = 1;
    model.sheets = [model.sheets[2], model.sheets[0], model.sheets[1]];
    state.cancelEditingCell(model as unknown as Model);
    expect(model.selected).toBe(0);
    expect(state.getEditingCell()).toBeNull();
  });

  test("keeps the view when the edited sheet was deleted", () => {
    const model = fakeModel([visible("a"), visible("b"), visible("c")], 2);
    const state = editOn(model, 2);
    model.sheets = model.sheets.slice(0, 2);
    model.selected = 1;
    state.cancelEditingCell(model as unknown as Model);
    expect(model.selected).toBe(1);
    expect(state.getEditingCell()).toBeNull();
  });

  test("never leaves a hidden sheet selected", () => {
    const model = fakeModel([visible("a"), visible("b")], 1);
    const state = editOn(model, 1);
    model.sheets[1] = { ...model.sheets[1], state: "hidden" };
    state.cancelEditingCell(model as unknown as Model);
    expect(model.selected).toBe(0);
    expect(state.getEditingCell()).toBeNull();
  });
});
