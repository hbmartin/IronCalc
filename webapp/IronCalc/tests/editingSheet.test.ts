import type { Model } from "@ironcalc/wasm";
import { describe, expect, test, vi } from "vitest";
import {
  canStartCellDrafts,
  WorkbookState,
} from "../src/components/workbookState";

// References are formatted with the engine's helpers: these stand-ins keep the
// test free of a built WASM package.
vi.mock("@ironcalc/wasm", () => ({
  quoteName: (name: string) =>
    /^[A-Za-z_][A-Za-z0-9_]*$/.test(name) ? name : `'${name}'`,
  columnNameFromNumber: (column: number) => {
    let name = "";
    for (let rest = column; rest > 0; rest = Math.floor((rest - 1) / 26)) {
      name = String.fromCharCode(65 + ((rest - 1) % 26)) + name;
    }
    return name;
  },
}));

type Sheet = { instance_id?: string; name: string; state: string };
type Anchor = {
  instance: string;
  rows: [number, number];
  columns: [number, number];
};

// The sheets of a workbook, which tests change as another user would. Range
// anchors follow their rows the way the engine moves them.
function fakeModel(sheets: Sheet[], selected = 0) {
  const anchors = new Map<number, Anchor>();
  let nextAnchor = 0;
  const onSheet = (sheet: number) =>
    [...anchors.values()].filter(
      (anchor) => anchor.instance === model.sheets[sheet].instance_id,
    );
  const model = {
    sheets,
    selected,
    anchors,
    getWorksheetsProperties: () => model.sheets,
    getSelectedSheet: () => model.selected,
    setSelectedSheet: (sheet: number) => {
      if (!model.sheets[sheet]) {
        throw new Error("Sheet not found");
      }
      model.selected = sheet;
    },
    createRangeAnchor: (
      sheet: number,
      rowStart: number,
      columnStart: number,
      rowEnd: number,
      columnEnd: number,
    ) => {
      const instance = model.sheets[sheet]?.instance_id;
      if (!instance || rowStart > rowEnd || columnStart > columnEnd) {
        throw new Error("Invalid range");
      }
      anchors.set(nextAnchor, {
        instance,
        rows: [rowStart, rowEnd],
        columns: [columnStart, columnEnd],
      });
      return nextAnchor++;
    },
    getRangeAnchor: (id: number) => {
      const anchor = anchors.get(id);
      const sheet = model.sheets.findIndex(
        (properties) => properties.instance_id === anchor?.instance,
      );
      if (!anchor || sheet === -1) {
        return undefined;
      }
      return {
        sheet,
        row_start: anchor.rows[0],
        row_end: anchor.rows[1],
        column_start: anchor.columns[0],
        column_end: anchor.columns[1],
      };
    },
    releaseRangeAnchor: (id: number) => {
      anchors.delete(id);
    },
    insertRows: (sheet: number, row: number, count: number) => {
      for (const anchor of onSheet(sheet)) {
        anchor.rows = anchor.rows.map((line) =>
          line >= row ? line + count : line,
        ) as [number, number];
      }
    },
    swapRows: (sheet: number, first: number, second: number) => {
      for (const anchor of onSheet(sheet)) {
        const [start, end] = anchor.rows.map((row) =>
          row === first ? second : row === second ? first : row,
        );
        anchor.rows = [Math.min(start, end), Math.max(start, end)];
      }
    },
    deleteRows: (sheet: number, row: number, count: number) => {
      const last = row + count - 1;
      for (const [id, anchor] of anchors) {
        if (anchor.instance !== model.sheets[sheet].instance_id) {
          continue;
        }
        const [first, end] = anchor.rows;
        if (first >= row && end <= last) {
          anchors.delete(id);
        } else {
          anchor.rows = [
            first < row ? first : first <= last ? row : first - count,
            end < row ? end : end <= last ? row - 1 : end - count,
          ];
        }
      }
    },
  };
  return model;
}

type FakeModel = ReturnType<typeof fakeModel>;
const asModel = (model: FakeModel) => model as unknown as Model;

function editOn(model: FakeModel, sheet: number, row = 1) {
  const state = new WorkbookState();
  state.startEditingCell(asModel(model), {
    sheet,
    row,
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
    const cell = state.syncEditingCell(asModel(model));
    expect(cell?.sheet).toBe(0);
    expect(state.getEditingCell()?.sheet).toBe(0);
  });

  test("drops the edit when its sheet is deleted", () => {
    const model = fakeModel([visible("a"), visible("b"), visible("c")], 2);
    const state = editOn(model, 2);
    model.sheets = model.sheets.slice(0, 2);
    expect(state.syncEditingCell(asModel(model))).toBeNull();
    expect(state.getEditingCell()).toBeNull();
    expect(model.anchors.size).toBe(0);
  });

  test("follows the edited cell when rows are inserted above it", () => {
    const model = fakeModel([visible("a"), visible("b")]);
    const state = editOn(model, 1, 5);
    model.insertRows(0, 1, 3);
    model.insertRows(1, 2, 2);
    expect(state.syncEditingCell(asModel(model))).toMatchObject({
      sheet: 1,
      row: 7,
      column: 1,
      text: "Draft",
    });
  });

  test("drops the edit when its row is deleted", () => {
    const model = fakeModel([visible("a")]);
    const state = editOn(model, 0, 5);
    model.deleteRows(0, 4, 2);
    expect(state.syncEditingCell(asModel(model))).toBeNull();
    expect(model.anchors.size).toBe(0);
  });

  test("does not start a draft on a build without range anchors", () => {
    const model = fakeModel([visible("a")]);
    const older = { ...model, createRangeAnchor: undefined };
    expect(canStartCellDrafts(asModel(model))).toBe(true);
    expect(canStartCellDrafts(older as unknown as Model)).toBe(false);
    const state = editOn(older as unknown as FakeModel, 0);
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
    expect(state.syncEditingCell(asModel(replacement))).toBeNull();
    expect(original.anchors.size).toBe(0);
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
    expect(state.syncEditingCell(asModel(model))).toMatchObject({
      sheet: 1,
      referencedRange: { range: { sheet: 0 }, str: "Renamed!C1" },
    });
  });

  test("moves a pending reference with its rows and keeps the end it grows from", () => {
    const model = fakeModel([visible("a", "Edited"), visible("b", "Source")]);
    const state = editOn(model, 0);
    // Dragged up from C4 to C2
    const range = {
      sheet: 1,
      rowStart: 4,
      rowEnd: 2,
      columnStart: 3,
      columnEnd: 3,
    };
    expect(state.setEditingReference(range, 4, 3)).toBe(true);
    model.insertRows(1, 1, 2);
    expect(state.syncEditingCell(asModel(model))?.referencedRange).toEqual(
      expect.objectContaining({
        range: {
          sheet: 1,
          rowStart: 6,
          rowEnd: 4,
          columnStart: 3,
          columnEnd: 3,
        },
        anchorRow: 6,
        anchorColumn: 3,
        str: "Source!C4:C6",
      }),
    );
    expect(state.getEditingText()).toBe("DraftSource!C4:C6");

    // Deleting the rows the reference grows from shrinks it to the rest
    model.deleteRows(1, 6, 1);
    expect(state.syncEditingCell(asModel(model))?.referencedRange).toEqual(
      expect.objectContaining({
        range: {
          sheet: 1,
          rowStart: 5,
          rowEnd: 4,
          columnStart: 3,
          columnEnd: 3,
        },
        anchorRow: 5,
        str: "Source!C4:C5",
      }),
    );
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
    expect(state.syncEditingCell(asModel(model))).toMatchObject({
      text: "Draft",
      cursorStart: 5,
      referencedRange: null,
      missingReferenceAt: 5,
    });
    expect(state.getEditingText()).toBe("Draft#REF!");
    expect(state.setEditingReference(range, 1, 3)).toBe(true);
    expect(state.getEditingCell()?.missingReferenceAt).toBeNull();
  });

  test("keeps the fixed row attached to its cell when range endpoints cross", () => {
    const model = fakeModel([visible("a", "Edited"), visible("b", "Source")]);
    const state = editOn(model, 0);
    state.setEditingReference(
      {
        sheet: 1,
        rowStart: 4,
        rowEnd: 5,
        columnStart: 1,
        columnEnd: 1,
      },
      4,
      1,
    );
    model.swapRows(1, 4, 5);
    expect(
      state.syncEditingCell(asModel(model))?.referencedRange,
    ).toMatchObject({
      anchorRow: 5,
      anchorColumn: 1,
      str: "Source!A4:A5",
    });
  });

  test("releases the anchors of replaced and dropped references and of the draft", () => {
    const model = fakeModel([visible("a", "Edited"), visible("b", "Source")]);
    const state = editOn(model, 0);
    const range = () => ({
      sheet: 1,
      rowStart: 1,
      rowEnd: 1,
      columnStart: 3,
      columnEnd: 3,
    });
    state.setEditingReference(range(), 1, 3);
    state.setEditingReference(range(), 1, 3);
    expect(model.anchors.size).toBe(4);

    // Typing folds the reference into the text
    const cell = state.getEditingCell();
    if (cell) {
      state.updateEditingText(cell, "DraftSource!C1", 14, 14, null);
    }
    expect(model.anchors.size).toBe(1);

    state.setEditingReference(range(), 1, 3);
    state.clearEditingCell();
    expect(model.anchors.size).toBe(0);

    const replaced = editOn(model, 0);
    replaced.startEditingCell(asModel(model), {
      sheet: 1,
      row: 2,
      column: 2,
      text: "",
      cursorStart: 0,
      cursorEnd: 0,
      focus: "cell",
      activeRanges: [],
      mode: "accept",
      editorWidth: 100,
      editorHeight: 20,
    });
    expect(model.anchors.size).toBe(1);
    replaced.cancelEditingCell(asModel(model));
    expect(model.anchors.size).toBe(0);
  });

  test("releases a partially allocated range and keeps the prior reference", () => {
    const model = fakeModel([visible("a", "Edited"), visible("b", "Source")]);
    const state = editOn(model, 0);
    const range = {
      sheet: 1,
      rowStart: 4,
      rowEnd: 5,
      columnStart: 1,
      columnEnd: 1,
    };
    state.setEditingReference(range, 4, 1);
    const create = model.createRangeAnchor;
    const spy = vi
      .spyOn(model, "createRangeAnchor")
      .mockImplementationOnce(create)
      .mockImplementationOnce(() => {
        throw new Error("Anchor allocation failed");
      });
    expect(
      state.setEditingReference(
        { ...range, columnStart: 2, columnEnd: 2 },
        4,
        2,
      ),
    ).toBe(false);
    expect(model.anchors.size).toBe(4);
    expect(state.getEditingText()).toBe("DraftSource!A4:A5");
    spy.mockRestore();
  });
});

describe("cancelEditingCell", () => {
  test("returns to the edited sheet wherever it moved", () => {
    const model = fakeModel([visible("a"), visible("b"), visible("c")], 2);
    const state = editOn(model, 2);
    model.selected = 1;
    model.sheets = [model.sheets[2], model.sheets[0], model.sheets[1]];
    state.cancelEditingCell(asModel(model));
    expect(model.selected).toBe(0);
    expect(state.getEditingCell()).toBeNull();
  });

  test("keeps the view when the edited sheet was deleted", () => {
    const model = fakeModel([visible("a"), visible("b"), visible("c")], 2);
    const state = editOn(model, 2);
    model.sheets = model.sheets.slice(0, 2);
    model.selected = 1;
    state.cancelEditingCell(asModel(model));
    expect(model.selected).toBe(1);
    expect(state.getEditingCell()).toBeNull();
  });

  test("never leaves a hidden sheet selected", () => {
    const model = fakeModel([visible("a"), visible("b")], 1);
    const state = editOn(model, 1);
    model.sheets[1] = { ...model.sheets[1], state: "hidden" };
    state.cancelEditingCell(asModel(model));
    expect(model.selected).toBe(0);
    expect(state.getEditingCell()).toBeNull();
  });
});

describe("setEditingSelection", () => {
  test("follows the caret without changing the input", () => {
    const model = fakeModel([visible("a")]);
    const state = editOn(model, 0);
    const cell = state.getEditingCell();
    if (!cell) {
      throw new Error("Expected a draft");
    }
    const revision = cell.inputRevision;
    state.setEditingSelection(cell, 1, 3);
    expect(cell).toMatchObject({ cursorStart: 1, cursorEnd: 3 });
    expect(cell.inputRevision).toBe(revision);
  });

  test("keeps a pending reference where it is drawn", () => {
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
    const cell = state.getEditingCell();
    if (!cell) {
      throw new Error("Expected a draft");
    }
    state.setEditingSelection(cell, 1, 1);
    expect(cell).toMatchObject({ cursorStart: 5, cursorEnd: 5 });
    expect(state.getEditingText()).toBe("DraftSource!C1");
  });
});
