import type { Model } from "@ironcalc/wasm";
import { describe, expect, test } from "vitest";
import {
  type EditingCell,
  WorkbookState,
} from "../src/components/workbookState";

type Sheet = { instance_id?: string; state: string };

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
    referencedRange: null,
    focus: "cell",
    activeRanges: [],
    mode: "accept",
    editorWidth: 100,
    editorHeight: 20,
  } satisfies Omit<EditingCell, "sheetInstanceId">);
  return state;
}

const visible = (instance_id?: string) => ({ instance_id, state: "visible" });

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

  test("keeps the index without instance ids while it names a sheet", () => {
    const model = fakeModel([visible(), visible()], 1);
    const state = editOn(model, 1);
    expect(state.syncEditingCell(model as unknown as Model)?.sheet).toBe(1);
    model.sheets = model.sheets.slice(0, 1);
    expect(state.syncEditingCell(model as unknown as Model)).toBeNull();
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

  test("returns to the edited sheet without instance ids", () => {
    const model = fakeModel([visible(), visible()], 0);
    const state = editOn(model, 0);
    model.selected = 1;
    state.cancelEditingCell(model as unknown as Model);
    expect(model.selected).toBe(0);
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
    model.sheets[1] = { instance_id: "b", state: "hidden" };
    state.cancelEditingCell(model as unknown as Model);
    expect(model.selected).toBe(0);
    expect(state.getEditingCell()).toBeNull();
  });
});
