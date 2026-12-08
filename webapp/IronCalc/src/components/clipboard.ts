import type { ClipboardCell } from "@ironcalc/wasm";

export const getNewClipboardId = () => new Date().toISOString();
export const CLIPBOARD_ID_SESSION_STORAGE_KEY = "IronCalc-Clipboard";

/** A copy or cut made in IronCalc, as read back from the clipboard. */
export interface ClipboardPayload {
  sheet: number;
  area: [number, number, number, number];
  data: Map<number, Map<number, ClipboardCell>>;
  cut: boolean;
}

function isObject(value: unknown): value is Record<string, unknown> {
  return typeof value === "object" && value !== null && !Array.isArray(value);
}

function isArea(value: unknown): value is [number, number, number, number] {
  return (
    Array.isArray(value) &&
    value.length === 4 &&
    value.every((item) => Number.isInteger(item))
  );
}

/**
 * Reads the `application/json` that IronCalc puts on the clipboard when it
 * copies or cuts. Returns `null` for anything else, malformed JSON included,
 * so the paste can fall back to the clipboard's plain text.
 */
export function parseClipboardJson(value: string): ClipboardPayload | null {
  let source: unknown;
  try {
    source = JSON.parse(value);
  } catch {
    return null;
  }
  if (!isObject(source)) {
    return null;
  }
  const { type, sheet, area, sheetData } = source;
  if (
    (type !== "copy" && type !== "cut") ||
    typeof sheet !== "number" ||
    !Number.isInteger(sheet) ||
    sheet < 0 ||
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
      rowMap.set(Number(column), cell as ClipboardCell);
    }
    data.set(Number(row), rowMap);
  }
  return { sheet, area, data, cut: type === "cut" };
}

function normalizeClipboardText(text: string): string {
  return text.replace(/\r\n?/g, "\n").trimEnd();
}

/**
 * Whether the clipboard's plain text is still the text of IronCalc's own last
 * copy or cut. The system clipboard can change line endings and drop a final
 * newline. Empty text never matches: it says nothing about where it came from.
 */
export function sameClipboardText(
  clipboard: string,
  internal: string,
): boolean {
  const text = normalizeClipboardText(clipboard);
  return text !== "" && text === normalizeClipboardText(internal);
}
