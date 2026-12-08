import type { Clipboard, Model } from "@ironcalc/wasm";

const markerAttribute = "data-ironcalc-clipboard-id";
const markerPattern =
  /^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$/;

export type ClipboardInput = { text: string; marker: string | null };

export type WorkbookClipboard = {
  data: Clipboard;
  marker: string;
  sheetInstanceId: string;
  cut: boolean;
};

export function clipboardMarkerFromJson(json: string): string | null {
  if (!json) {
    return null;
  }
  try {
    const payload: unknown = JSON.parse(json);
    if (
      typeof payload === "object" &&
      payload !== null &&
      "ironcalcClipboardId" in payload &&
      typeof payload.ironcalcClipboardId === "string" &&
      markerPattern.test(payload.ironcalcClipboardId)
    ) {
      return payload.ironcalcClipboardId;
    }
  } catch {
    // Foreign or malformed JSON can still have a plain-text representation.
  }
  return null;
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

export function readNativeClipboard(
  data: DataTransfer,
  document: Document,
): ClipboardInput {
  return {
    text: data.getData("text/plain"),
    marker:
      clipboardMarkerFromJson(data.getData("application/json")) ??
      clipboardMarkerFromHtml(data.getData("text/html"), document),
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
    return { text: "", marker: null };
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
  return { text, marker };
}

export function writeWorkbookClipboard(
  transfer: DataTransfer,
  model: Model,
  document: Document,
  cut: boolean,
): WorkbookClipboard | null {
  const data = model.copyToClipboard();
  transfer.setData("text/plain", data.csv);
  const sheet = model.getSelectedSheet();
  const sheetInstanceId = model.getWorksheetsProperties()[sheet]?.instance_id;
  const marker = globalThis.crypto?.randomUUID?.();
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
      // cells in the receiving workbook. Only the live local operation can move.
      type: "copy",
      area: data.range,
      sheetData,
      sheet,
      ironcalcClipboardId: marker,
    }),
  );
  const table = document.createElement("table");
  table.setAttribute(markerAttribute, marker);
  const [firstRow, firstColumn, lastRow, lastColumn] = data.range;
  const body = table.createTBody();
  for (let row = firstRow; row <= lastRow; row++) {
    const htmlRow = body.insertRow();
    for (let column = firstColumn; column <= lastColumn; column++) {
      htmlRow.insertCell().textContent = model.getFormattedCellValue(
        sheet,
        row,
        column,
      );
    }
  }
  transfer.setData("text/html", table.outerHTML);
  return { data, marker, sheetInstanceId, cut };
}

export function cutSourceMatches(
  model: Model,
  sheet: number,
  data: Clipboard,
): boolean {
  for (const [row, cells] of data.data) {
    for (const [column, cell] of cells) {
      if (model.getCellContent(sheet, row, column) !== cell.text) {
        return false;
      }
    }
  }
  return true;
}
