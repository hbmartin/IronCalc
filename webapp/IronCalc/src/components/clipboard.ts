import type {
  Clipboard,
  ClipboardCutSource,
  Model,
  PortableClipboard,
} from "@ironcalc/wasm";

const clipboardVersion = 1;
export const workbookClipboardMimeType =
  "application/x-ironcalc-clipboard+json";
const markerAttribute = "data-ironcalc-clipboard-id";
const markerPattern =
  /^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$/;

type ClipboardArea = [number, number, number, number];

type ClipboardTable = {
  marker: string;
  cells: string[][];
};

/**
 * What a paste reads from the clipboard. `marker` comes from IronCalc's own
 * representation, `table` from its HTML table, which other applications
 * can keep after the table was edited there.
 */
export type ClipboardInput = {
  text: string;
  marker: string | null;
  table: ClipboardTable | null;
  copy: PortableClipboard | null;
};

export type WorkbookClipboard = {
  data: Clipboard;
  marker: string;
  cells: string[][];
  model: Model;
  sheetInstanceId: string;
  cut: boolean;
  cutSource?: ClipboardCutSource;
};

/**
 * A random version 4 UUID that identifies one copy or cut. `randomUUID` exists
 * only in secure contexts (HTTPS or localhost), so elsewhere the same kind of
 * UUID is built from `getRandomValues`.
 */
export function newClipboardMarker(
  crypto:
    | Partial<Pick<Crypto, "getRandomValues" | "randomUUID">>
    | undefined = globalThis.crypto,
): string | null {
  if (typeof crypto?.randomUUID === "function") {
    return crypto.randomUUID();
  }
  if (typeof crypto?.getRandomValues !== "function") {
    return null;
  }
  const bytes = crypto.getRandomValues(new Uint8Array(16));
  bytes[6] = (bytes[6] & 0x0f) | 0x40;
  bytes[8] = (bytes[8] & 0x3f) | 0x80;
  const hex = Array.from(bytes, (byte) =>
    byte.toString(16).padStart(2, "0"),
  ).join("");
  return [
    hex.slice(0, 8),
    hex.slice(8, 12),
    hex.slice(12, 16),
    hex.slice(16, 20),
    hex.slice(20),
  ].join("-");
}

function isObject(value: unknown): value is Record<string, unknown> {
  return typeof value === "object" && value !== null && !Array.isArray(value);
}

function isArea(value: unknown): value is ClipboardArea {
  return (
    Array.isArray(value) &&
    value.length === 4 &&
    value.every((item) => Number.isInteger(item))
  );
}

function parseJson(json: string): Record<string, unknown> | null {
  if (!json) {
    return null;
  }
  try {
    const payload: unknown = JSON.parse(json);
    return isObject(payload) ? payload : null;
  } catch {
    // Foreign or malformed JSON can still have a plain-text representation.
    return null;
  }
}

function markerFromPayload(payload: Record<string, unknown> | null) {
  const marker = payload?.ironcalcClipboardId;
  return typeof marker === "string" && markerPattern.test(marker)
    ? marker
    : null;
}

function copyFromPayload(
  payload: Record<string, unknown> | null,
): PortableClipboard | null {
  // Older IronCalc versions used the same JSON structure for copies and cuts.
  if (
    payload?.ironcalcClipboardVersion !== clipboardVersion ||
    payload.ironcalcCut !== false ||
    !markerFromPayload(payload)
  ) {
    return null;
  }
  const copy = payload.copy;
  if (
    !isObject(copy) ||
    !isArea(copy.range) ||
    !Array.isArray(copy.cells) ||
    !Array.isArray(copy.merges)
  ) {
    return null;
  }
  // The WASM decoder checks each cell, and the engine validates the paste area.
  return copy as unknown as PortableClipboard;
}

export function clipboardMarkerFromJson(json: string): string | null {
  return markerFromPayload(parseJson(json));
}

export function clipboardCopyFromJson(json: string): PortableClipboard | null {
  return copyFromPayload(parseJson(json));
}

function clipboardTableFromHtml(
  html: string,
  document: Document,
): ClipboardTable | null {
  if (!html) {
    return null;
  }
  const template = document.createElement("template");
  template.innerHTML = html;
  const tables = template.content.querySelectorAll("table");
  const table = tables[0];
  const marker = table?.getAttribute(markerAttribute);
  if (tables.length !== 1 || !marker || !markerPattern.test(marker)) {
    return null;
  }
  const cells: string[][] = [];
  for (const row of table.rows) {
    const values: string[] = [];
    for (const cell of row.cells) {
      if (cell.colSpan !== 1 || cell.rowSpan !== 1) {
        return null;
      }
      values.push(cell.textContent ?? "");
    }
    cells.push(values);
  }
  return { marker, cells };
}

function normalizeLineEndings(text: string): string {
  return text.replace(/\r\n?/g, "\n");
}

// Browsers rewrite whitespace in the HTML they read back from the system
// clipboard (Chrome's `clipboard.read()` sanitizes it): runs of spaces become
// non-breaking spaces, spaces at the ends of a cell are dropped and line
// breaks change. Table cells are compared without it.
function normalizeTableCell(text: string): string {
  return text.replace(/\s+/g, " ").trim();
}

function normalizeClipboardText(text: string): string {
  // Allow the browser to add or drop one record terminator. Tabs and spaces
  // can distinguish cells even at the very end of the clipboard.
  return normalizeLineEndings(text).replace(/\n$/, "");
}

/**
 * Whether a paste is of `operation`, this workbook's own copy or cut. The HTML
 * marker alone is not enough: a table edited in another application can keep
 * it, so its text must also still be the text that was copied. The plain
 * text is compared exactly, the table cells without whitespace differences.
 */
export function isOwnClipboard(
  input: ClipboardInput,
  operation: Pick<WorkbookClipboard, "data" | "marker" | "cells">,
): boolean {
  if (input.marker !== null) {
    return input.marker === operation.marker;
  }
  const table = input.table;
  if (table?.marker !== operation.marker) {
    return false;
  }
  const text = normalizeClipboardText(input.text);
  const ownText = normalizeClipboardText(operation.data.csv);
  return (
    table.cells.length === operation.cells.length &&
    operation.cells.every((row, index) => {
      const pastedRow = table.cells[index];
      return (
        row.length === pastedRow.length &&
        row.every(
          (cell, column) =>
            normalizeTableCell(cell) === normalizeTableCell(pastedRow[column]),
        )
      );
    }) &&
    (text === ownText ||
      (text === "" &&
        operation.cells.every((row) => row.every((cell) => cell === ""))))
  );
}

export function readNativeClipboard(
  data: DataTransfer | null,
  document: Document,
): ClipboardInput {
  if (!data) {
    return { text: "", marker: null, table: null, copy: null };
  }
  const payload = parseJson(data.getData(workbookClipboardMimeType));
  const marker = markerFromPayload(payload);
  return {
    text: data.getData("text/plain"),
    marker,
    // The same copy writes both markers: the HTML is only parsed without one
    table: marker
      ? null
      : clipboardTableFromHtml(data.getData("text/html"), document),
    copy: copyFromPayload(payload),
  };
}

export async function readToolbarClipboard(
  clipboard: ClipboardItem[],
  document: Document,
): Promise<ClipboardInput> {
  const item = clipboard.find(
    ({ types }) => types.includes("text/plain") || types.includes("text/html"),
  );
  if (!item) {
    return { text: "", marker: null, table: null, copy: null };
  }
  const text = item.types.includes("text/plain")
    ? await (await item.getType("text/plain")).text()
    : "";
  let table: ClipboardTable | null = null;
  if (item.types.includes("text/html")) {
    try {
      const html = await (await item.getType("text/html")).text();
      table = clipboardTableFromHtml(html, document);
    } catch {
      // Keep the text from this item if its HTML representation is unavailable.
    }
  }
  return { text, marker: null, table, copy: null };
}

function escapeHtml(text: string): string {
  return text
    .replace(/&/g, "&amp;")
    .replace(/</g, "&lt;")
    .replace(/>/g, "&gt;")
    .replace(/"/g, "&quot;");
}

// Use the same displayed values for writing and verifying the HTML table.
function clipboardCells(
  model: Model,
  sheet: number,
  range: ClipboardArea,
): string[][] {
  const [firstRow, firstColumn, lastRow, lastColumn] = range;
  const width = lastColumn - firstColumn + 1;
  const height = lastRow - firstRow + 1;
  const { texts } = model.getCellsBlock(
    sheet,
    firstRow,
    firstColumn,
    width,
    height,
  );
  const cells: string[][] = Array.from({ length: height }, () =>
    new Array<string>(width).fill(""),
  );
  for (const { row, column, text } of texts) {
    cells[row - firstRow][column - firstColumn] = text;
  }
  return cells;
}

function clipboardHtml(cells: string[][], marker: string): string {
  const rows = cells.map(
    (row) => `<tr><td>${row.map(escapeHtml).join("</td><td>")}</td></tr>`,
  );
  return `<table ${markerAttribute}="${marker}"><tbody>${rows.join("")}</tbody></table>`;
}

export function writeWorkbookClipboard(
  transfer: DataTransfer,
  model: Model,
  cut: boolean,
): WorkbookClipboard | null {
  const capture =
    typeof model.captureWorkbookClipboard === "function"
      ? model.captureWorkbookClipboard(cut)
      : null;
  const data = capture?.clipboard ?? model.copyToClipboard();
  transfer.setData("text/plain", data.csv);
  const sheet = model.getSelectedSheet();
  const sheetInstanceId = model.getWorksheetsProperties()[sheet]?.instance_id;
  const marker = newClipboardMarker();
  if (!sheetInstanceId || !marker) {
    return null;
  }

  transfer.setData(
    workbookClipboardMimeType,
    JSON.stringify({
      ironcalcClipboardVersion: clipboardVersion,
      ironcalcClipboardId: marker,
      ironcalcCut: cut,
      copy: cut ? undefined : capture?.portable,
    }),
  );
  const cells = clipboardCells(model, sheet, data.range);
  transfer.setData("text/html", clipboardHtml(cells, marker));
  return {
    data,
    marker,
    cells,
    model,
    sheetInstanceId,
    cut,
    cutSource: capture?.cut_source,
  };
}
