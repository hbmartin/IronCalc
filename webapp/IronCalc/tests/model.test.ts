import { readFile } from "node:fs/promises";
import { initSync, Model } from "@ironcalc/wasm";
import { expect, test } from "vitest";

// This is a simple test that showcases how to load the wasm module in the tests

test("simple calculation", async () => {
  const buffer = await readFile("node_modules/@ironcalc/wasm/wasm_bg.wasm");
  initSync({ module: buffer });
  const model = new Model("workbook", "en", "UTC", "en");
  model.setUserInput(0, 1, 1, "=21*2");
  expect(model.getFormattedCellValue(0, 1, 1)).toBe("42");
});

test("a blocked merge undo exposes the guarded skip through WASM", async () => {
  const buffer = await readFile("node_modules/@ironcalc/wasm/wasm_bg.wasm");
  initSync({ module: buffer });
  const model = new Model("workbook", "en", "UTC", "en");
  const merge = { sheet: 0, row: 2, column: 2, width: 2, height: 1 };
  model.setUserArrayFormula(0, 5, 1, 3, 1, "={1,2,3}");
  model.mergeCells(merge);
  model.setUserInput(0, 10, 1, "older");
  model.unmergeCells(merge);
  model.flushSendQueue();
  const emptyQueue = model.flushSendQueue();
  const peer = Model.fromBytes(model.toBytes(), "en");
  peer.setSelectedCell(5, 1);
  peer.setSelectedRange(5, 1, 5, 3);
  const clipboard = peer.copyToClipboard();
  peer.setSelectedCell(2, 1);
  peer.pasteFromClipboard(0, clipboard.range, clipboard.data, true);
  model.applyExternalDiffs(peer.flushSendQueue());

  expect(model.skipBlockedUndo()).toBe(false);
  expect(() => model.undo()).toThrow(
    expect.objectContaining({ name: "IronCalcMergeHistoryConflict" }),
  );
  expect(model.skipBlockedRedo()).toBe(false);
  expect(model.skipBlockedUndo()).toBe(true);
  expect(model.skipBlockedUndo()).toBe(false);
  expect(model.flushSendQueue()).toEqual(emptyQueue);
  expect(model.getCellContent(0, 2, 1)).toBe("={1,2,3}");
  model.undo();
  expect(model.getCellContent(0, 10, 1)).toBe("");
});
