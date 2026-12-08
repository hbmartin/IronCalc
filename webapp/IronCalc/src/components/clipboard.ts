import type { Clipboard, ClipboardCell, Model } from "@ironcalc/wasm";

const markerAttribute = "data-ironcalc-clipboard-id";
const markerPattern =
  /^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$/;

type ClipboardArea = [number, number, number, number];

/** A copy made in another IronCalc instance, read from the clipboard's JSON. */
export type ClipboardCopy = {
  area: ClipboardArea;
  data: Map<number, Map<number, ClipboardCell>>;
};

/** What a paste reads from the clipboard. */
export type ClipboardInput = {
  text: string;
  /** The marker of an IronCalc copy or cut, or null for any other data. */
  marker: string | null;
  /** A copy (never a cut) that some IronCalc instance put on the clipboard. */
  copy: ClipboardCopy | null;
  /**
   * Only the plain text could be read. IronCalc always writes a marked HTML
   * table, so when the other formats can be read, a missing marker means the
   * data is not IronCalc's; here it is unknown.
   */
  textOnly: boolean;
};

export type WorkbookClipboard = {
  data: Clipboard;
  marker: string;
  model: Model;
  sheetInstanceId: string;
  cut: boolean;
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

/**
 * Reads the copy in IronCalc's clipboard JSON. A cut is never read: it only
 * moves cells through the live operation of the workbook that made it, and
 * older IronCalc versions wrote cuts as `type: "cut"`.
 */
function copyFromPayload(
  payload: Record<string, unknown> | null,
): ClipboardCopy | null {
  if (!payload) {
    return null;
  }
  const { type, ironcalcCut, area, sheetData } = payload;
  if (
    type !== "copy" ||
    ironcalcCut === true ||
    !isArea(area) ||
    !isObject(sheetData)
  ) {
    return null;
  }
  const data = new Map<number, Map<number, ClipboardCell>>();
  for (const [row, cells] of Object.entries(sheetData)) {
    if (!isObject(cells)) {
      return null;
    }
    const rowMap = new Map<number, ClipboardCell>();
    for (const [column, cell] of Object.entries(cells)) {
      if (!isObject(cell)) {
        return null;
      }
      const { text, is_spill, style, link } = cell;
      if (typeof text !== "string" || !isObject(style)) {
        return null;
      }
      // The model validates the style and the link when it pastes them.
      rowMap.set(Number(column), {
        text,
        is_spill: is_spill === true,
        style: style as unknown as ClipboardCell["style"],
        link: isObject(link)
          ? (link as unknown as ClipboardCell["link"])
          : null,
      });
    }
    data.set(Number(row), rowMap);
  }
  return { area, data };
}

export function clipboardMarkerFromJson(json: string): string | null {
  return markerFromPayload(parseJson(json));
}

export function clipboardCopyFromJson(json: string): ClipboardCopy | null {
  return copyFromPayload(parseJson(json));
}

function clipboardMarkerFromHtml(
  html: string,
  document: Document,
): string | null {
  if (!html) {
    return null;
  }
  const template = document.createElement("template");
  template.innerHTML = html;
  const tables = template.content.querySelectorAll(`table[${markerAttribute}]`);
  const marker = tables[0]?.getAttribute(markerAttribute);
  return tables.length === 1 && marker && markerPattern.test(marker)
    ? marker
    : null;
}

function normalizeClipboardText(text: string): string {
  return text.replace(/\r\n?/g, "\n").trimEnd();
}

/**
 * Whether the clipboard's plain text is the text of IronCalc's own copy or
 * cut. The system clipboard can change line endings and drop a final newline.
 * Empty text never matches: it says nothing about where it came from.
 */
export function sameClipboardText(clipboard: string, own: string): boolean {
  const text = normalizeClipboardText(clipboard);
  return text !== "" && text === normalizeClipboardText(own);
}

export function readNativeClipboard(
  data: DataTransfer | null,
  document: Document,
): ClipboardInput {
  if (!data) {
    return { text: "", marker: null, copy: null, textOnly: false };
  }
  const payload = parseJson(data.getData("application/json"));
  return {
    text: data.getData("text/plain"),
    marker:
      markerFromPayload(payload) ??
      clipboardMarkerFromHtml(data.getData("text/html"), document),
    copy: copyFromPayload(payload),
    textOnly: false,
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
    return { text: "", marker: null, copy: null, textOnly: false };
  }
  const text = item.types.includes("text/plain")
    ? await (await item.getType("text/plain")).text()
    : "";
  let marker: string | null = null;
  if (item.types.includes("text/html")) {
    try {
      const html = await (await item.getType("text/html")).text();
      marker = clipboardMarkerFromHtml(html, document);
    } catch {
      // Keep the text from this item if its HTML representation is unavailable.
    }
  }
  return { text, marker, copy: null, textOnly: false };
}

function escapeHtml(text: string): string {
  return text
    .replace(/&/g, "&amp;")
    .replace(/</g, "&lt;")
    .replace(/>/g, "&gt;")
    .replace(/"/g, "&quot;");
}

// The formatted values as an HTML table, for other applications and for the
// marker. One `getCellsBlock` call reads the values of the whole range.
function clipboardHtml(
  model: Model,
  sheet: number,
  range: ClipboardArea,
  marker: string,
): string {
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
    cells[row - firstRow][column - firstColumn] = escapeHtml(text);
  }
  const rows = cells.map((row) => `<tr><td>${row.join("</td><td>")}</td></tr>`);
  return `<table ${markerAttribute}="${marker}"><tbody>${rows.join("")}</tbody></table>`;
}

export function writeWorkbookClipboard(
  transfer: DataTransfer,
  model: Model,
  cut: boolean,
): WorkbookClipboard | null {
  const data = model.copyToClipboard();
  transfer.setData("text/plain", data.csv);
  const sheet = model.getSelectedSheet();
  const sheetInstanceId = model.getWorksheetsProperties()[sheet]?.instance_id;
  const marker = newClipboardMarker();
  if (!sheetInstanceId || !marker) {
    return null;
  }

  const sheetData = Object.fromEntries(
    [...data.data].map(([row, cells]) => [row, Object.fromEntries(cells)]),
  );
  transfer.setData(
    "application/json",
    JSON.stringify({
      // Older IronCalc versions treat a cut payload as permission to clear
      // cells in the receiving workbook. Only the live local operation can
      // move, so a cut is written as a copy that this version does not read.
      type: "copy",
      ironcalcCut: cut,
      area: data.range,
      sheetData,
      sheet,
      ironcalcClipboardId: marker,
    }),
  );
  transfer.setData(
    "text/html",
    clipboardHtml(model, sheet, data.range, marker),
  );
  return { data, marker, model, sheetInstanceId, cut };
}

/**
 * Whether the source of a cut still holds what was cut, so the paste can
 * move it. Builds without `clipboardSourceMatches` compare only the content,
 * leaving out spilled cells, whose values are recalculated.
 */
export function cutSourceMatches(
  model: Model,
  sheet: number,
  data: Clipboard,
): boolean {
  if (typeof model.clipboardSourceMatches === "function") {
    return model.clipboardSourceMatches(sheet, data.data);
  }
  for (const [row, cells] of data.data) {
    for (const [column, cell] of cells) {
      if (
        !cell.is_spill &&
        model.getCellContent(sheet, row, column) !== cell.text
      ) {
        return false;
      }
    }
  }
  return true;
}
