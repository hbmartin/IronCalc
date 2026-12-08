import test from 'node:test';
import assert from 'node:assert'
import { readFileSync } from 'node:fs';
import { Model } from "../pkg-nodejs/wasm.js";

const DEFAULT_ROW_HEIGHT = 25;

test('two-pass option defaults on, toggles, and resets on reload', () => {
    const model = new Model('comparison', 'en', 'UTC', 'en');
    assert.equal(model.getRequireTwoIterativePasses(), true);
    model.setRequireTwoIterativePasses(false);
    assert.equal(model.getRequireTwoIterativePasses(), false);
    const restored = Model.fromBytes(model.toBytes(), 'en');
    assert.equal(restored.getRequireTwoIterativePasses(), true);
    model.setRequireTwoIterativePasses(true);
    assert.equal(model.getRequireTwoIterativePasses(), true);
    assert.equal(model.canUndo(), false);
    const declarations = readFileSync(new URL('../pkg-nodejs/wasm.d.ts', import.meta.url), 'utf8');
    assert.match(declarations, /setRequireTwoIterativePasses\(required: boolean\): void/);
    assert.match(declarations, /getRequireTwoIterativePasses\(\): boolean/);
});

test('date formulas use one instant per calculation and refresh later', () => {
    const model = new Model('clock', 'en', 'UTC', 'en');
    model.pauseEvaluation();
    model.setUserInput(0, 1, 1, '=NOW()');
    model.setUserInput(0, 2, 1, '=NOW()');
    const originalNow = Date.now;
    let reads = 0;
    Date.now = () => 1679356799000 + reads++ * 86400000;
    try {
        model.evaluate();
        const first = model.getFormattedCellValue(0, 1, 1);
        assert.equal(model.getFormattedCellValue(0, 2, 1), first);
        assert.equal(reads, 1);
        model.evaluate();
        assert.notEqual(model.getFormattedCellValue(0, 1, 1), first);
        assert.equal(reads, 2);
    } finally {
        Date.now = originalNow;
    }
});

test('browser date conversion floors negative milliseconds to the previous second', () => {
    const model = new Model('negative-clock', 'en', 'UTC', 'en');
    model.pauseEvaluation();
    const originalNow = Date.now;
    try {
        for (const [ms, seconds] of [[-1, -1], [-999, -1], [-1000, -1], [-1500, -2], [-2000, -2], [0, 0], [1, 0]]) {
            Date.now = () => ms;
            const expected = 25569 + seconds / 86400;
            model.setUserInput(0, 1, 1, `=ABS(NOW()-(${expected}))<0.0000000001`);
            model.setUserInput(0, 2, 1, `=TODAY()=${Math.floor(expected)}`);
            model.evaluate();
            assert.equal(model.getFormattedCellValue(0, 1, 1), 'TRUE', `${ms}: NOW`);
            assert.equal(model.getFormattedCellValue(0, 2, 1), 'TRUE', `${ms}: TODAY`);
        }
    } finally {
        Date.now = originalNow;
    }
});

test('Frozen rows and columns', () => {
    let model = new Model('Workbook1', 'en', 'UTC', 'en');
    assert.strictEqual(model.getFrozenRowsCount(0), 0);
    assert.strictEqual(model.getFrozenColumnsCount(0), 0);

    model.setFrozenColumnsCount(0, 4);
    model.setFrozenRowsCount(0, 3)

    assert.strictEqual(model.getFrozenRowsCount(0), 3);
    assert.strictEqual(model.getFrozenColumnsCount(0), 4);
});

test('Row height', () => {
    let model = new Model('Workbook1', 'en', 'UTC', 'en');
    assert.strictEqual(model.getRowHeight(0, 3), DEFAULT_ROW_HEIGHT);

    model.setRowsHeight(0, 3, 3, 32);
    assert.strictEqual(model.getRowHeight(0, 3), 32);

    model.undo();
    assert.strictEqual(model.getRowHeight(0, 3), DEFAULT_ROW_HEIGHT);

    model.redo();
    assert.strictEqual(model.getRowHeight(0, 3), 32);

    model.setRowsHeight(0, 3, 3, 320);
    assert.strictEqual(model.getRowHeight(0, 3), 320);
});

test('Row and column sizes', () => {
    const model = new Model('Workbook1', 'en', 'UTC', 'en');
    assert.deepStrictEqual(model.getRowSizes(0), { default_size: 25, runs: [] });
    assert.deepStrictEqual(model.getColumnSizes(0), { default_size: 90, runs: [] });

    model.setRowsHeight(0, 3, 4, 40);
    model.setRowsHidden(0, 6, 6, true);
    model.setColumnsWidth(0, 2, 3, 120);
    model.setColumnsHidden(0, 5, 5, true);

    assert.deepStrictEqual(model.getRowSizes(0), {
        default_size: 25,
        runs: [
            { first: 3, last: 3, size: 40 },
            { first: 4, last: 4, size: 40 },
            { first: 6, last: 6, size: 0 },
        ],
    });
    const columns = model.getColumnSizes(0);
    assert.strictEqual(columns.default_size, 90);
    // The engine keeps one record per column
    assert.deepStrictEqual(columns.runs, [
        { first: 2, last: 2, size: 120 },
        { first: 3, last: 3, size: 120 },
        { first: 5, last: 5, size: 0 },
    ]);
    // The runs agree with the per-row and per-column queries
    for (let i = 1; i <= 8; i += 1) {
        const row = model.getRowSizes(0).runs.find((r) => r.first <= i && i <= r.last);
        assert.strictEqual(row ? row.size : 25, model.getRowHeight(0, i));
        const column = columns.runs.find((c) => c.first <= i && i <= c.last);
        assert.strictEqual(column ? column.size : 90, model.getColumnWidth(0, i));
    }

    assert.throws(() => model.getRowSizes(3));
});

test('Evaluates correctly', (t) => {
    const model = new Model('Workbook1', 'en', 'UTC', 'en');
    model.setUserInput(0, 1, 1, "23");
    model.setUserInput(0, 1, 2, "=A1*3+1");

    const result = model.getFormattedCellValue(0, 1, 2);
    assert.strictEqual(result, "70");
});

const DEFAULT_STYLE = {
    num_fmt: 'general',
    fill: { },
    font: { sz: 12, name: 'Inter', family: 2, scheme: 'minor' },
    border: {},
    quote_prefix: false,
};

test('Styles work', () => {
    const model = new Model('Workbook1', 'en', 'UTC', 'en');
    let extended = model.getCellStyle(0, 1, 1);
    assert.deepEqual(extended.style, DEFAULT_STYLE);
    assert.strictEqual(extended.icon, undefined);
    assert.strictEqual(extended.data_bar, undefined);
    assert.strictEqual(extended.custom_icon, undefined);

    model.setUserInput(0, 1, 1, "'=1+1");
    extended = model.getCellStyle(0, 1, 1);
    assert.deepEqual(extended.style, { ...DEFAULT_STYLE, quote_prefix: true });
});

test("Add sheets", (t) => {
    const model = new Model('Workbook1', 'en', 'UTC', 'en');
    model.newSheet();
    model.renameSheet(1, "NewName");
    const props = model.getWorksheetsProperties().map(({ instance_id, ...sheet }) => sheet);
    assert.deepEqual(props, [{
        name: 'Sheet1',
        sheet_id: 1,
        state: 'visible'
    },
    {
        name: 'NewName',
        sheet_id: 2,
        state: 'visible'
    }
    ]);
});

test("invalid sheet index throws an exception", () => {
    const model = new Model('Workbook1', 'en', 'UTC', 'en');
    assert.throws(() => {
        model.setRowsHeight(1, 1, 1, 100);
    }, {
        name: 'Error',
        message: 'Invalid sheet index',
    });
});

test("invalid column throws an exception", () => {
    const model = new Model('Workbook1', 'en', 'UTC', 'en');
    assert.throws(() => {
        model.setRowsHeight(0, -1, 0, 100);
    }, {
        name: 'Error',
        message: "Row number '-1' is not valid.",
    });
});

test("floating column numbers get truncated", () => {
    const model = new Model('Workbook1', 'en', 'UTC', 'en');
    model.setRowsHeight(0.8, 5.2, 5.5, 125);

    assert.strictEqual(model.getRowHeight(0.11, 5.99), 125);
    assert.strictEqual(model.getRowHeight(0, 5), 125);
});

test("autofill", () => {
    const model = new Model('Workbook1', 'en', 'UTC', 'en');
    model.setUserInput(0, 1, 1, "23");
    model.autoFillRows({sheet: 0, row: 1, column: 1, width: 1, height: 1}, 2);

    const result = model.getFormattedCellValue(0, 2, 1);
    assert.strictEqual(result, "23");
});

test('insertRows shifts cells', () => {
    const model = new Model('Workbook1', 'en', 'UTC', 'en');
    model.setUserInput(0, 1, 1, '42');
    model.insertRows(0, 1, 1);

    assert.strictEqual(model.getCellContent(0, 1, 1), '');
    assert.strictEqual(model.getCellContent(0, 2, 1), '42');
});

test('insertColumns shifts cells', () => {
    const model = new Model('Workbook1', 'en', 'UTC', 'en');
    model.setUserInput(0, 1, 1, 'A');
    model.setUserInput(0, 1, 2, 'B');

    model.insertColumns(0, 2, 1);

    assert.strictEqual(model.getCellContent(0, 1, 2), '');
    assert.strictEqual(model.getCellContent(0, 1, 3), 'B');
});

test('deleteRows removes cells', () => {
    const model = new Model('Workbook1', 'en', 'UTC', 'en');
    model.setUserInput(0, 1, 1, '1');
    model.setUserInput(0, 2, 1, '2');

    model.deleteRows(0, 1, 1);

    assert.strictEqual(model.getCellContent(0, 1, 1), '2');
    assert.strictEqual(model.getCellContent(0, 2, 1), '');
});

test('deleteColumns removes cells', () => {
    const model = new Model('Workbook1', 'en', 'UTC', 'en');
    model.setUserInput(0, 1, 1, 'A');
    model.setUserInput(0, 1, 2, 'B');

    model.deleteColumns(0, 1, 1);

    assert.strictEqual(model.getCellContent(0, 1, 1), 'B');
    assert.strictEqual(model.getCellContent(0, 1, 2), '');
});

test("move rows", () => {
    const model = new Model('Workbook1', 'en', 'UTC', 'en');
    model.setUserInput(0, 3, 5, "=G3");
    model.setUserInput(0, 4, 5, "=G4");
    model.setUserInput(0, 5, 5, "=SUM(G3:J3)");
    model.setUserInput(0, 6, 5, "=SUM(G3:G3)");
    model.setUserInput(0, 7, 5, "=SUM(G4:G4)");
    model.evaluate();

    model.moveRows(0, 3, 1, 1);
    model.evaluate();

    assert.strictEqual(model.getCellContent(0, 3, 5), "=G3");
    assert.strictEqual(model.getCellContent(0, 4, 5), "=G4");
    assert.strictEqual(model.getCellContent(0, 5, 5), "=SUM(G4:J4)");
    assert.strictEqual(model.getCellContent(0, 6, 5), "=SUM(G4:G4)");
    assert.strictEqual(model.getCellContent(0, 7, 5), "=SUM(G3:G3)");
});

test("move columns", () => {
    const model = new Model('Workbook1', 'en', 'UTC', 'en');
    model.setUserInput(0, 3, 5, "=G3");
    model.setUserInput(0, 4, 5, "=H3");
    model.setUserInput(0, 5, 5, "=SUM(G3:J7)");
    model.setUserInput(0, 6, 5, "=SUM(G3:G7)");
    model.setUserInput(0, 7, 5, "=SUM(H3:H7)");
    model.evaluate();

    model.moveColumns(0, 7, 1, 1);
    model.evaluate();

    assert.strictEqual(model.getCellContent(0, 3, 5), "=H3");
    assert.strictEqual(model.getCellContent(0, 4, 5), "=G3");
    assert.strictEqual(model.getCellContent(0, 5, 5), "=SUM(H3:J7)");
    assert.strictEqual(model.getCellContent(0, 6, 5), "=SUM(H3:H7)");
    assert.strictEqual(model.getCellContent(0, 7, 5), "=SUM(G3:G7)");
});

test('Cell links', () => {
    const model = new Model('Workbook1', 'en', 'UTC', 'en');
    assert.strictEqual(model.getCellLink(0, 2, 2), undefined);

    model.setCellLink(0, 2, 2, { type: "External", target: "https://www.ironcalc.com/" });
    const link = model.getCellLink(0, 2, 2);
    assert.strictEqual(link.type, "External");
    assert.strictEqual(link.target, "https://www.ironcalc.com/");

    model.setCellLink(0, 5, 1, { type: "Internal", location: "Sheet1!A30", tooltip: "Jump!" });
    const links = model.getLinks(0);
    assert.strictEqual(links.length, 2);
    assert.strictEqual(links[0].row, 2);
    assert.strictEqual(links[0].column, 2);
    assert.strictEqual(links[0].target, "https://www.ironcalc.com/");
    assert.strictEqual(links[1].row, 5);
    assert.strictEqual(links[1].column, 1);
    assert.strictEqual(links[1].location, "Sheet1!A30");
    assert.strictEqual(links[1].tooltip, "Jump!");

    // links are undoable
    model.undo();
    model.undo();
    assert.strictEqual(model.getCellLink(0, 2, 2), undefined);
    model.redo();
    assert.strictEqual(model.getCellLink(0, 2, 2).target, "https://www.ironcalc.com/");

    model.deleteCellLink(0, 2, 2);
    assert.strictEqual(model.getCellLink(0, 2, 2), undefined);

    // invalid cell
    assert.throws(() => model.setCellLink(0, 0, 1, { type: "External", target: "https://x" }));
});

test('Cell link label and style are one undo step', () => {
    const model = new Model('Workbook1', 'en', 'UTC', 'en');
    model.setCellLink(0, 2, 2, { type: "External", target: "https://www.ironcalc.com/" }, "IronCalc");
    assert.strictEqual(model.getFormattedCellValue(0, 2, 2), "IronCalc");
    assert.strictEqual(model.getCellStyle(0, 2, 2).style.font.u, true);

    // one undo reverts the link, the content and the style together
    model.undo();
    assert.strictEqual(model.getCellLink(0, 2, 2), undefined);
    assert.strictEqual(model.getFormattedCellValue(0, 2, 2), "");
    assert.ok(!model.getCellStyle(0, 2, 2).style.font.u);
    assert.strictEqual(model.canUndo(), false);

    // one redo restores everything
    model.redo();
    assert.strictEqual(model.getFormattedCellValue(0, 2, 2), "IronCalc");
    assert.strictEqual(model.getCellStyle(0, 2, 2).style.font.u, true);
    assert.strictEqual(model.getCellLink(0, 2, 2).target, "https://www.ironcalc.com/");
});

test('Named functions', () => {
    let model = new Model('Workbook1', 'en', 'UTC', 'en');
    model.newNamedFunction({
        name: "PROFIT",
        formula: "(revenue - cost) / revenue",
        parameters: [{ name: "revenue", description: "Total revenue" }, { name: "cost" }],
        description: "Profit margin",
    });
    model.setUserInput(0, 1, 1, "=PROFIT(200, 50)");
    assert.strictEqual(model.getFormattedCellValue(0, 1, 1), "0.75");
    const functions = model.getNamedFunctionList();
    assert.strictEqual(functions.length, 1);
    assert.strictEqual(functions[0].name, "PROFIT");
    assert.strictEqual(functions[0].formula, "(revenue-cost)/revenue");
    assert.deepStrictEqual(functions[0].parameters, [
        { name: "revenue", description: "Total revenue", optional: false },
        { name: "cost", description: "", optional: false },
    ]);
    assert.strictEqual(model.namedFunctionUsageCount("PROFIT", undefined), 1);

    const check = model.checkNamedFunction({ name: "profit", formula: "revenue - price", parameters: [{ name: "revenue" }] });
    assert.strictEqual(check.name, "A function or defined name called PROFIT already exists.");
    assert.deepStrictEqual(check.formula, ['"price" isn\'t an argument. Add it above or check the spelling.']);
    const ok = model.checkNamedFunction({ name: "profit", formula: "revenue", parameters: [{ name: "revenue" }] }, "PROFIT", undefined);
    assert.strictEqual(ok.name, undefined);

    model.updateNamedFunction("PROFIT", undefined, { name: "MARGIN", formula: "(revenue - cost) / revenue", parameters: [{ name: "revenue" }, { name: "cost" }] });
    assert.strictEqual(model.getCellContent(0, 1, 1), "=MARGIN(200,50)");
    model.undo();
    assert.strictEqual(model.getCellContent(0, 1, 1), "=PROFIT(200,50)");
    assert.strictEqual(model.getNamedFunctionList()[0].hidden, false);
    model.deleteNamedFunction("PROFIT", undefined);
    assert.strictEqual(model.getFormattedCellValue(0, 1, 1), "#NAME?");

    // A hidden function is called like any other
    model.newNamedFunction({ name: "TWICE", formula: "2*x", parameters: [{ name: "x" }], hidden: true });
    model.setUserInput(0, 2, 1, "=TWICE(21)");
    assert.strictEqual(model.getFormattedCellValue(0, 2, 1), "42");
    assert.strictEqual(model.getNamedFunctionList()[0].hidden, true);
});

test('Merged cells', () => {
    const model = new Model('Workbook1', 'en', 'UTC', 'en');
    model.setUserInput(0, 2, 2, "5");
    model.setUserInput(0, 3, 3, "hello");

    // merging a range where more than one cell has content fails
    assert.throws(
        () => model.mergeCells({ sheet: 0, row: 2, column: 2, width: 2, height: 2 }),
        /more than one cell has content/,
    );
    assert.deepEqual(model.getMergedCells(0), []);

    // with a single cell with content, its content moves to the anchor
    model.setUserInput(0, 2, 2, "");
    model.mergeCells({ sheet: 0, row: 2, column: 2, width: 2, height: 2 });
    assert.deepEqual(model.getMergedCells(0), [{ row: 2, column: 2, width: 2, height: 2 }]);
    assert.strictEqual(model.getFormattedCellValue(0, 2, 2), "hello");
    assert.strictEqual(model.getFormattedCellValue(0, 3, 3), "");
    // covered cells cannot be edited
    assert.throws(() => model.setUserInput(0, 3, 3, "42"));

    model.undo();
    assert.deepEqual(model.getMergedCells(0), []);
    assert.strictEqual(model.getFormattedCellValue(0, 2, 2), "");
    assert.strictEqual(model.getFormattedCellValue(0, 3, 3), "hello");

    model.redo();
    model.unmergeCells({ sheet: 0, row: 1, column: 1, width: 10, height: 10 });
    assert.deepEqual(model.getMergedCells(0), []);
    model.setUserInput(0, 3, 3, "42");
    assert.strictEqual(model.getFormattedCellValue(0, 3, 3), "42");
});

test('clipboardSourceMatches follows the copied cells', () => {
    const model = new Model('Workbook1', 'en', 'UTC', 'en');
    model.setUserInput(0, 1, 1, "=1+1");
    model.setUserInput(0, 1, 3, "1");
    model.setUserInput(0, 2, 1, "=SEQUENCE(2)*C1");
    model.setSelectedRange(1, 1, 3, 1);
    const clipboard = model.copyToClipboard();
    assert.strictEqual(clipboard.data.get(3).get(1).is_spill, true);
    assert.strictEqual(model.clipboardSourceMatches(0, clipboard.data), true);

    // A recalculated spill value still matches; edited content does not.
    model.setUserInput(0, 1, 3, "2");
    assert.strictEqual(model.clipboardSourceMatches(0, clipboard.data), true);
    model.setUserInput(0, 1, 1, "=1+2");
    assert.strictEqual(model.clipboardSourceMatches(0, clipboard.data), false);
});

function addBlockedPasteUndo(model, row) {
    model.setUserArrayFormula(0, row, 2, 2, 1, "={1,2}");
    model.setSelectedCell(1, 2);
    model.setSelectedRange(1, 2, 1, 3);
    const clipboard = model.copyToClipboard();
    model.setSelectedCell(row, 2);
    model.pasteFromClipboard(0, clipboard.range, clipboard.data, false);
    model.flushSendQueue();

    const peer = Model.fromBytes(model.toBytes(), "en");
    peer.setUserInput(0, row, 2, "Peer edit");
    model.applyExternalDiffs(peer.flushSendQueue());

    let blockedError;
    assert.throws(() => model.undo(), error => {
        blockedError = error;
        return error instanceof Error
            && error.name === "IronCalcMergeHistoryConflict"
            && error.conflictKind === "clipboard";
    });
    return blockedError;
}

function newPasteModel() {
    const model = new Model("History guard", "en", "UTC", "en");
    model.setUserInput(0, 1, 2, "Source");
    model.mergeCells({ sheet: 0, row: 1, column: 2, width: 2, height: 1 });
    return model;
}

test('only the original error for the latest blocked history attempt can skip', () => {
    const model = newPasteModel();
    const first = addBlockedPasteUndo(model, 2);
    const current = addBlockedPasteUndo(model, 3);
    const other = newPasteModel();
    const otherError = addBlockedPasteUndo(other, 2);
    const copied = Object.assign(new Error(current.message), {
        name: current.name,
        conflictKind: current.conflictKind,
    });
    const before = model.toBytes();
    const emptyQueue = model.flushSendQueue();

    assert.equal(model.skipBlockedHistory(first), false);
    assert.equal(model.skipBlockedHistory(otherError), false);
    assert.equal(model.skipBlockedHistory(copied), false);
    assert.equal(model.skipBlockedHistory(current), true);
    assert.equal(model.skipBlockedHistory(current), false);
    assert.equal(other.skipBlockedHistory(otherError), true);
    assert.deepEqual(model.toBytes(), before);
    assert.deepEqual(model.flushSendQueue(), emptyQueue);

    // The skipped paste and both peer edits stay applied. Undo moves past
    // the second array write and reaches the first blocked paste again.
    model.undo();
    assert.throws(() => model.undo(), { conflictKind: "clipboard" });
});

test('undo that would remove the last visible sheet is a skippable conflict', () => {
    const model = new Model('Sheets', 'en', 'UTC', 'en');
    model.newSheet();
    model.flushSendQueue();
    const peer = Model.fromBytes(model.toBytes(), 'en');
    peer.hideSheet(0);
    model.applyExternalDiffs(peer.flushSendQueue());

    let blocked;
    assert.throws(() => model.undo(), error => {
        blocked = error;
        return error.name === 'IronCalcMergeHistoryConflict'
            && error.conflictKind === 'sheet-visibility';
    });
    assert.equal(model.getWorksheetsProperties().length, 2);
    assert.equal(model.skipBlockedHistory(blocked), true);
    assert.equal(model.getWorksheetsProperties().length, 2);
});

test('Merge cells variants', () => {
    const model = new Model('Workbook1', 'en', 'UTC', 'en');

    // merge & center: merging and centering are a single undo step
    model.setUserInput(0, 2, 2, "5");
    model.mergeCellsCenter({ sheet: 0, row: 2, column: 2, width: 2, height: 2 });
    assert.deepEqual(model.getMergedCells(0), [{ row: 2, column: 2, width: 2, height: 2 }]);
    assert.strictEqual(model.getCellStyle(0, 2, 2).style.alignment.horizontal, "center");
    model.undo();
    assert.deepEqual(model.getMergedCells(0), []);
    assert.strictEqual(model.getCellStyle(0, 2, 2).style.alignment, undefined);
    model.undo();

    // merge across: one merged cell per row, a single undo step
    model.mergeCellsAcross({ sheet: 0, row: 2, column: 2, width: 2, height: 3 });
    assert.deepEqual(model.getMergedCells(0), [
        { row: 2, column: 2, width: 2, height: 1 },
        { row: 3, column: 2, width: 2, height: 1 },
        { row: 4, column: 2, width: 2, height: 1 },
    ]);
    model.undo();
    assert.deepEqual(model.getMergedCells(0), []);

    // merge down: one merged cell per column, a single undo step
    model.mergeCellsDown({ sheet: 0, row: 2, column: 2, width: 2, height: 3 });
    assert.deepEqual(model.getMergedCells(0), [
        { row: 2, column: 2, width: 1, height: 3 },
        { row: 2, column: 3, width: 1, height: 3 },
    ]);
    model.undo();
    assert.deepEqual(model.getMergedCells(0), []);
});

test('Cells block', () => {
    let model = new Model('Workbook1', 'en', 'UTC', 'en');
    model.setUserInput(0, 1, 1, 'hello');
    model.setUserInput(0, 2, 2, '=1+1');
    model.updateRangeStyle({ sheet: 0, row: 2, column: 1, width: 1, height: 1 }, 'fill.fg_color', '#FF0000');

    // A1:B2
    const block = model.getCellsBlock(0, 1, 1, 2, 2);
    assert.strictEqual(block.row, 1);
    assert.strictEqual(block.column, 1);
    assert.strictEqual(block.width, 2);
    assert.strictEqual(block.height, 2);
    // A1, B1, B2 are plain and share a style; A2 has its own
    assert.strictEqual(block.styles.length, 2);
    assert.strictEqual(block.style_indices.length, 4);
    assert.strictEqual(block.style_indices[0], block.style_indices[1]);
    assert.strictEqual(block.style_indices[1], block.style_indices[3]);
    assert.notStrictEqual(block.style_indices[2], block.style_indices[0]);
    const a2 = block.styles[block.style_indices[2]];
    assert.strictEqual(a2.style.fill.color, '#FF0000');
    assert.deepStrictEqual(a2, model.getCellStyle(0, 2, 1));
    assert.deepStrictEqual(block.texts, [
        { row: 1, column: 1, text: 'hello', cell_type: 2 },
        { row: 2, column: 2, text: '2', cell_type: 1 },
    ]);
    assert.deepStrictEqual(block.fills, [
        { row: 1, column: 1, width: 2, color: '' },
        { row: 2, column: 1, width: 1, color: '#FF0000' },
        { row: 2, column: 2, width: 1, color: '' },
    ]);

    assert.throws(() => model.getCellsBlock(0, 1, 1, 0, 1));
    assert.throws(() => model.getCellsBlock(3, 1, 1, 1, 1));
});

test('date system', () => {
    const model = new Model('Workbook1', 'en', 'UTC', 'en');
    assert.strictEqual(model.getDateSystem(), 'IronCalc');
    model.setUserInput(0, 1, 1, '=YEAR(0)');
    model.evaluate();
    assert.strictEqual(model.getFormattedCellValue(0, 1, 1), '1899');

    // The values do not change, their meaning does
    model.setDateSystem('Excel1904');
    assert.strictEqual(model.getDateSystem(), 'Excel1904');
    assert.strictEqual(model.getFormattedCellValue(0, 1, 1), '1904');

    model.undo();
    assert.strictEqual(model.getDateSystem(), 'IronCalc');
    assert.strictEqual(model.getFormattedCellValue(0, 1, 1), '1899');
    model.redo();
    assert.strictEqual(model.getDateSystem(), 'Excel1904');

    assert.throws(() => model.setDateSystem('Excel2000'));
    assert.strictEqual(model.getDateSystem(), 'Excel1904');

    // It is saved with the workbook
    const model2 = Model.fromBytes(model.toBytes(), 'en');
    assert.strictEqual(model2.getDateSystem(), 'Excel1904');
});

test('focus on open', () => {
    let model = new Model('Workbook1', 'en', 'UTC', 'en');
    assert.strictEqual(model.getFocusOnOpen(), undefined);
    model.newSheet();
    model.setFocusOnOpen(1, 5, 3);
    assert.deepStrictEqual(model.getFocusOnOpen(), { sheet: 1, row: 5, column: 3 });
    assert.throws(() => model.setFocusOnOpen(7, 1, 1));

    // The workbook opens on that cell
    model = Model.fromBytes(model.toBytes(), 'en');
    assert.deepStrictEqual(Array.from(model.getSelectedCell()), [1, 5, 3]);

    model.clearFocusOnOpen();
    assert.strictEqual(model.getFocusOnOpen(), undefined);
    model = Model.fromBytes(model.toBytes(), 'en');
    assert.deepStrictEqual(Array.from(model.getSelectedCell()), [0, 1, 1]);
});

test('worksheet identities survive moves and selection follows the surviving tab', () => {
    const model = new Model('worksheet identity', 'en', 'UTC', 'en');
    model.newSheet();
    model.newSheet();
    const original = model.getWorksheetsProperties().map(sheet => sheet.instance_id);
    assert.ok(original.every(id => typeof id === 'string'));
    assert.equal(new Set(original).size, 3);

    model.moveSheet(2, 0);
    assert.deepEqual(model.getWorksheetsProperties().map(sheet => sheet.instance_id), [
        original[2], original[0], original[1],
    ]);
    model.setSelectedSheet(2);
    model.deleteSheet(1);
    assert.equal(model.getSelectedSheet(), 1);
    assert.equal(model.getWorksheetsProperties()[1].instance_id, original[1]);

    const deleted = model.getWorksheetsProperties()[0];
    model.deleteSheet(0);
    model.newSheet();
    const replacement = model.getWorksheetsProperties()[1];
    assert.equal(replacement.sheet_id, deleted.sheet_id);
    assert.notEqual(replacement.instance_id, deleted.instance_id);
});

test('range anchors follow their cells through structural edits', () => {
    const model = new Model('range anchors', 'en', 'UTC', 'en');
    model.newSheet();
    const peer = Model.fromBytes(model.toBytes(), 'en');
    model.flushSendQueue();

    const cell = model.createRangeAnchor(1, 5, 2, 5, 2);
    const range = model.createRangeAnchor(1, 2, 1, 4, 3);
    assert.equal(typeof cell, 'number');
    assert.deepStrictEqual(model.getRangeAnchor(cell), {
        sheet: 1, row_start: 5, row_end: 5, column_start: 2, column_end: 2,
    });
    assert.throws(() => model.createRangeAnchor(2, 1, 1, 1, 1));
    assert.throws(() => model.createRangeAnchor(1, 2, 1, 1, 1));

    // Another user inserts rows above the cell and moves its sheet
    peer.insertRows(1, 1, 2);
    peer.moveSheet(1, 0);
    model.applyExternalDiffs(peer.flushSendQueue());
    assert.deepStrictEqual(model.getRangeAnchor(cell), {
        sheet: 0, row_start: 7, row_end: 7, column_start: 2, column_end: 2,
    });

    model.deleteRows(0, 7, 1);
    assert.equal(model.getRangeAnchor(cell), undefined);
    model.releaseRangeAnchor(range);
    assert.equal(model.getRangeAnchor(range), undefined);
    model.releaseRangeAnchor(range);

    const declarations = readFileSync(new URL('../pkg-nodejs/wasm.d.ts', import.meta.url), 'utf8');
    assert.match(declarations, /createRangeAnchor\(sheet: number, row_start: number, column_start: number, row_end: number, column_end: number\): number/);
    assert.match(declarations, /getRangeAnchor\(anchor: number\): RangeAnchor \| undefined/);
    assert.match(declarations, /releaseRangeAnchor\(anchor: number\): void/);
});

function portableCopy(model) {
    // Go through the JSON representation used by native clipboard events.
    return JSON.parse(JSON.stringify(model.captureWorkbookClipboard(false).portable));
}

test('foreign clipboard leaves unrelated destination merges and cells alone', () => {
    const source = new Model('Source', 'en', 'UTC', 'en');
    const target = new Model('Target', 'en', 'UTC', 'en');
    source.setUserInput(0, 1, 1, '=1+1');
    target.mergeCells({ sheet: 0, row: 1, column: 1, width: 2, height: 1 });
    target.setUserInput(0, 1, 5, 'Keep E1');
    target.setSelectedCell(1, 4);

    target.pastePortableClipboard(portableCopy(source));

    assert.equal(target.getCellContent(0, 1, 4), '=1+1');
    assert.equal(target.getCellContent(0, 1, 5), 'Keep E1');
    assert.deepEqual(target.getMergedCells(0), [{ row: 1, column: 1, width: 2, height: 1 }]);
});

test('foreign merges include covered blanks, replay, and reject partial footprints atomically', () => {
    const source = new Model('Source', 'en', 'UTC', 'en');
    const target = new Model('Target', 'en', 'UTC', 'en');
    source.setUserInput(0, 1, 1, 'Merged source');
    source.mergeCells({ sheet: 0, row: 1, column: 1, width: 3, height: 1 });
    source.setSelectedCell(1, 1);
    const clipboard = portableCopy(source);
    assert.deepEqual(clipboard.range, [1, 1, 1, 3]);
    assert.equal(clipboard.cells.length, 3);

    target.setUserInput(0, 1, 5, 'Replace E1');
    target.setUserInput(0, 1, 7, 'Keep G1');
    target.setSelectedCell(1, 4);
    target.flushSendQueue();
    const before = target.toBytes();
    const peer = Model.fromBytes(before, 'en');
    // A copy that is not usable (its merges do not fit its range, or this
    // build cannot decode a cell) pastes nothing, so the host pastes its text.
    const [first, ...rest] = clipboard.cells;
    const [merge] = clipboard.merges;
    for (const unusable of [
        { ...clipboard, range: [1, 1, 1, 2] },
        { ...clipboard, cells: [{ ...first, value: { Unknown: 1 } }, ...rest] },
        { ...clipboard, cells: [{ ...first, value: { Number: null } }, ...rest] },
        { ...clipboard, merges: [{ ...merge, width: 1 }] },
        { ...clipboard, merges: [merge, merge] },
        { ...clipboard, merges: [merge, { ...merge, column: 2, width: 2 }] },
        {
            ...clipboard,
            cells: clipboard.cells.map(cell => cell.column === 2
                ? { ...cell, value: { Text: 'Covered content' } }
                : cell),
        },
    ]) {
        assert.equal(target.pastePortableClipboard(unusable), false);
        assert.deepEqual(target.toBytes(), before);
        assert.deepEqual(target.flushSendQueue(), peer.flushSendQueue());
    }
    // The earlier cell edit stays at the top of the undo stack.
    target.undo();
    assert.equal(target.getCellContent(0, 1, 7), '');
    target.redo();
    assert.deepEqual(target.toBytes(), before);
    target.flushSendQueue();

    target.setSelectedCell(1, 16384);
    const atSheetEdge = target.toBytes();
    assert.throws(() => target.pastePortableClipboard(clipboard), /boundaries/);
    assert.deepEqual(target.toBytes(), atSheetEdge);

    target.setSelectedCell(1, 4);
    assert.equal(target.pastePortableClipboard(clipboard), true);
    const translated = [{ row: 1, column: 4, width: 3, height: 1 }];
    assert.deepEqual(target.getMergedCells(0), translated);
    peer.applyExternalDiffs(target.flushSendQueue());
    assert.deepEqual(peer.getMergedCells(0), translated);
    assert.equal(peer.getCellContent(0, 1, 5), '');
    assert.equal(target.getCellContent(0, 1, 5), '');
    assert.equal(target.getCellContent(0, 1, 7), 'Keep G1');

    target.undo();
    peer.applyExternalDiffs(target.flushSendQueue());
    assert.deepEqual(peer.getMergedCells(0), []);
    assert.equal(peer.getCellContent(0, 1, 5), 'Replace E1');
    assert.deepEqual(target.getMergedCells(0), []);
    assert.equal(target.getCellContent(0, 1, 5), 'Replace E1');
    target.redo();
    peer.applyExternalDiffs(target.flushSendQueue());
    assert.deepEqual(peer.getMergedCells(0), translated);
    assert.deepEqual(target.getMergedCells(0), translated);
    assert.equal(target.getCellContent(0, 1, 5), '');
    assert.equal(target.getCellContent(0, 1, 7), 'Keep G1');
});

test('foreign clipboard rebases localized formulas and keeps scalar types, styles and links', () => {
    const source = new Model('Source', 'fr', 'UTC', 'fr');
    const target = new Model('Target', 'en', 'UTC', 'en');
    source.setUserInput(0, 1, 1, '=SOMME(B1;1,5;$A$10)');
    source.setUserInput(0, 1, 2, '1,5');
    const link = { type: 'External', target: 'https://example.com/' };
    source.setCellLink(0, 1, 2, link);
    source.setSelectedRange(1, 1, 1, 2);

    target.setUserInput(0, 10, 1, '1');
    target.setSelectedCell(1, 4);
    target.pastePortableClipboard(portableCopy(source));

    assert.equal(target.getCellContent(0, 1, 4), '=SUM(E1,1.5,$A$10)');
    assert.equal(target.getFormattedCellValue(0, 1, 4), '4');
    assert.equal(target.getCellContent(0, 1, 5), '1.5');
    assert.equal(target.getCellType(0, 1, 5), source.getCellType(0, 1, 2));
    assert.equal(target.getCellStyle(0, 1, 5).style.num_fmt, source.getCellStyle(0, 1, 2).style.num_fmt);
    assert.deepEqual(target.getCellLink(0, 1, 5), { ...link, tooltip: undefined });
});

test('foreign clipboard resolves explicit sheets and names in the destination workbook', () => {
    const source = new Model('Source', 'en', 'UTC', 'en');
    const target = new Model('Target', 'en', 'UTC', 'en');
    source.newSheet();
    source.renameSheet(1, 'Inputs');
    source.setUserInput(1, 1, 1, '1');
    source.newDefinedName({ name: 'Multiplier', formula: '=2' });
    source.setSelectedSheet(0);
    source.setUserInput(0, 1, 1, '=Inputs!$A$1*Multiplier');

    target.newSheet();
    target.newSheet();
    target.renameSheet(2, 'Inputs');
    target.setUserInput(2, 1, 1, '5');
    target.newDefinedName({ name: 'Multiplier', formula: '=3' });
    target.setSelectedSheet(0);
    target.setSelectedCell(1, 4);
    target.pastePortableClipboard(portableCopy(source));

    assert.equal(target.getCellContent(0, 1, 4), '=Inputs!$A$1*Multiplier');
    assert.equal(target.getFormattedCellValue(0, 1, 4), '15');
});

test('guarded cut rejects changed source merges and replaced spill children', () => {
    const mergeModel = new Model('Changed merge', 'en', 'UTC', 'en');
    mergeModel.setUserInput(0, 1, 1, 'Source');
    const mergeCut = mergeModel.captureWorkbookClipboard(true);
    mergeModel.mergeCells({ sheet: 0, row: 1, column: 1, width: 2, height: 1 });
    mergeModel.setUserInput(0, 1, 5, 'Keep E1');
    mergeModel.setSelectedCell(1, 4);
    assert.equal(mergeModel.pasteCutFromClipboardIfCurrent(0, mergeCut.clipboard, mergeCut.cut_source), false);
    assert.equal(mergeModel.getCellContent(0, 1, 5), 'Keep E1');
    assert.equal(mergeModel.getCellContent(0, 1, 1), 'Source');

    const spillModel = new Model('Changed spill', 'en', 'UTC', 'en');
    spillModel.setUserInput(0, 1, 1, '=SEQUENCE(2)');
    spillModel.setSelectedRange(1, 1, 2, 1);
    const spillCut = spillModel.captureWorkbookClipboard(true);
    spillModel.setUserInput(0, 2, 1, 'Peer edit');
    spillModel.setSelectedCell(1, 3);
    assert.equal(spillModel.pasteCutFromClipboardIfCurrent(0, spillCut.clipboard, spillCut.cut_source), false);
    assert.equal(spillModel.getCellContent(0, 2, 1), 'Peer edit');
});

test('guarded cut moves a recalculated spill with unchanged ownership and extent', () => {
    const model = new Model('Spill cut', 'en', 'UTC', 'en');
    model.setUserInput(0, 1, 5, '1');
    model.setUserInput(0, 1, 1, '=SEQUENCE(2)*$E$1');
    model.setSelectedRange(1, 1, 2, 1);
    const cut = model.captureWorkbookClipboard(true);
    model.setUserInput(0, 1, 5, '2');
    model.setSelectedCell(1, 3);

    assert.equal(model.pasteCutFromClipboardIfCurrent(0, cut.clipboard, cut.cut_source), true);
    assert.equal(model.getCellContent(0, 1, 1), '');
    assert.equal(model.getFormattedCellValue(0, 2, 3), '4');
});
