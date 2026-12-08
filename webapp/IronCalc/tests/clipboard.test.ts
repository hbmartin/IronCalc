import type { Model } from "@ironcalc/wasm";
import { describe, expect, test } from "vitest";
import {
  type ClipboardInput,
  clipboardCopyFromJson,
  clipboardMarkerFromJson,
  isOwnClipboard,
  newClipboardMarker,
  readNativeClipboard,
  sameClipboardText,
  workbookClipboardMimeType,
  writeWorkbookClipboard,
} from "../src/components/clipboard";

const marker = "b751bd3f-bb9f-4df4-a67f-b9cf1daea42d";
const copy = {
  range: [1, 1, 1, 1],
  merges: [],
  cells: [
    {
      row: 1,
      column: 1,
      value: { Formula: "=1+1" },
      style: { num_fmt: "general" },
    },
  ],
};

function payload(overrides: Record<string, unknown> = {}) {
  return JSON.stringify({
    ironcalcClipboardVersion: 1,
    ironcalcClipboardId: marker,
    ironcalcCut: false,
    copy,
    ...overrides,
  });
}

describe("clipboardMarkerFromJson", () => {
  test("reads the marker of a copy or a cut", () => {
    expect(clipboardMarkerFromJson(payload())).toBe(marker);
    expect(clipboardMarkerFromJson(payload({ ironcalcCut: true }))).toBe(
      marker,
    );
  });

  test.each([
    "",
    "{",
    "null",
    "[]",
    '{"type":"cut","sheet":0,"area":[1,1,1,1],"sheetData":{}}',
    '{"ironcalcClipboardId":"old-session-id"}',
    '{"ironcalcClipboardId":1}',
  ])("ignores unrecognized clipboard JSON %j", (json) => {
    expect(clipboardMarkerFromJson(json)).toBeNull();
  });
});

describe("clipboardCopyFromJson", () => {
  test("reads a versioned copy", () => {
    expect(clipboardCopyFromJson(payload())).toEqual(copy);
  });

  test.each([
    ["a cut", payload({ ironcalcCut: true })],
    [
      "an ambiguous PR #37 operation",
      JSON.stringify({
        type: "copy",
        ironcalcClipboardId: marker,
        area: [1, 1, 1, 1],
        sheetData: { 1: { 1: { text: "=1+1" } } },
        sheet: 0,
      }),
    ],
    ["a version it cannot read", payload({ ironcalcClipboardVersion: 2 })],
    ["a missing operation type", payload({ ironcalcCut: undefined })],
    ["a missing marker", payload({ ironcalcClipboardId: undefined })],
    ["an invalid range", payload({ copy: { ...copy, range: [1, 1, 1] } })],
    ["malformed JSON", "{"],
    ["another application's JSON", '{"foo":1}'],
  ])("ignores %s", (_, json) => {
    expect(clipboardCopyFromJson(json)).toBeNull();
  });
});

describe("newClipboardMarker", () => {
  test("builds a marker without randomUUID, outside secure contexts", () => {
    let calls = 0;
    const crypto = {
      getRandomValues<T extends ArrayBufferView | null>(array: T): T {
        calls += 1;
        if (array instanceof Uint8Array) {
          array.fill(0xff);
        }
        return array;
      },
    };
    const generated = newClipboardMarker(crypto);
    expect(calls).toBe(1);
    expect(generated).toBe("ffffffff-ffff-4fff-bfff-ffffffffffff");
    expect(
      clipboardMarkerFromJson(
        JSON.stringify({ ironcalcClipboardId: generated }),
      ),
    ).toBe(generated);
  });

  test("uses randomUUID when there is one", () => {
    expect(newClipboardMarker({ randomUUID: () => marker })).toBe(marker);
  });

  test("returns null without any random source", () => {
    expect(newClipboardMarker({})).toBeNull();
  });
});

// A document whose HTML parser finds one marked table, or none
function htmlDocument(htmlMarker: string | null): Document {
  return {
    createElement: () => ({
      innerHTML: "",
      content: {
        querySelectorAll: () =>
          htmlMarker ? [{ getAttribute: () => htmlMarker }] : [],
      },
    }),
  } as unknown as Document;
}

function clipboardData(representations: Record<string, string>) {
  return {
    getData: (type: string) => representations[type] ?? "",
  } as unknown as DataTransfer;
}

describe("readNativeClipboard", () => {
  test("reads nothing from an event without clipboard data", () => {
    expect(readNativeClipboard(null, {} as Document)).toEqual({
      text: "",
      marker: null,
      htmlMarker: null,
      copy: null,
    });
  });

  test("keeps the HTML marker apart from IronCalc's own representation", () => {
    const html = "<table></table>";
    expect(
      readNativeClipboard(
        clipboardData({ "text/plain": "2", "text/html": html }),
        htmlDocument(marker),
      ),
    ).toEqual({ text: "2", marker: null, htmlMarker: marker, copy: null });
    // The HTML is not parsed when the IronCalc representation has the marker
    const unparsed = {
      createElement: () => {
        throw new Error("HTML parsed");
      },
    } as unknown as Document;
    expect(
      readNativeClipboard(
        clipboardData({
          [workbookClipboardMimeType]: payload(),
          "text/plain": "2",
          "text/html": html,
        }),
        unparsed,
      ),
    ).toEqual({ text: "2", marker, htmlMarker: null, copy });
  });

  test("treats generic JSON as plain text even if it contains an IronCalc copy", () => {
    const representations = new Map([
      ["application/json", payload()],
      ["text/plain", "2 "],
    ]);
    const transfer = {
      getData: (type: string) => representations.get(type) ?? "",
    } as unknown as DataTransfer;
    expect(readNativeClipboard(transfer, {} as Document)).toEqual({
      text: "2 ",
      marker: null,
      htmlMarker: null,
      copy: null,
    });
  });
});

describe("sameClipboardText", () => {
  test("ignores line endings and a final newline", () => {
    expect(sameClipboardText("1\t2\r\n3\t4\r\n", "1\t2\n3\t4")).toBe(true);
    expect(sameClipboardText("1\r2", "1\n2")).toBe(true);
  });

  test("tells different text apart", () => {
    expect(sameClipboardText("1\t2", "1\t3")).toBe(false);
  });

  test("never matches empty text", () => {
    expect(sameClipboardText("", "")).toBe(false);
    expect(sameClipboardText("\n", "")).toBe(false);
  });
});

describe("isOwnClipboard", () => {
  const operation = { marker, data: { csv: "1\t2\n3\t4" } } as Parameters<
    typeof isOwnClipboard
  >[1];
  const input = (overrides: Partial<ClipboardInput>): ClipboardInput => ({
    text: "1\t2\r\n3\t4\r\n",
    marker: null,
    htmlMarker: null,
    copy: null,
    ...overrides,
  });

  test("trusts IronCalc's own representation whatever the text", () => {
    expect(isOwnClipboard(input({ marker, text: "edited" }), operation)).toBe(
      true,
    );
  });

  test("trusts the HTML marker only while the text is unchanged", () => {
    expect(isOwnClipboard(input({ htmlMarker: marker }), operation)).toBe(true);
    expect(
      isOwnClipboard(
        input({ htmlMarker: marker, text: "1\t2\n3\t5" }),
        operation,
      ),
    ).toBe(false);
    expect(
      isOwnClipboard(input({ htmlMarker: marker, text: "" }), operation),
    ).toBe(false);
  });

  test("ignores another operation's markers", () => {
    const other = "ffffffff-ffff-4fff-bfff-ffffffffffff";
    expect(isOwnClipboard(input({ marker: other }), operation)).toBe(false);
    expect(isOwnClipboard(input({ htmlMarker: other }), operation)).toBe(false);
    expect(isOwnClipboard(input({}), operation)).toBe(false);
  });
});

describe("writeWorkbookClipboard", () => {
  const cell = { text: "=1+1", is_spill: false, style: { num_fmt: "general" } };

  function fakeModel(cut: boolean): Model {
    const clipboard = {
      csv: "2",
      data: new Map([[1, new Map([[1, cell]])]]),
      sheet: 0,
      range: [1, 1, 1, 1],
    };
    return {
      captureWorkbookClipboard: () => ({
        clipboard,
        portable: copy,
        cut_source: cut ? { sheet_instance_id: "sheet-1" } : undefined,
      }),
      getSelectedSheet: () => 0,
      getWorksheetsProperties: () => [{ instance_id: "sheet-1" }],
      getCellsBlock: () => ({ texts: [{ row: 1, column: 1, text: "2" }] }),
    } as unknown as Model;
  }

  test.each([false, true])(
    "writes a versioned IronCalc representation (cut: %s)",
    (cut) => {
      const written = new Map<string, string>();
      const transfer = {
        setData: (type: string, value: string) => written.set(type, value),
        getData: (type: string) => written.get(type) ?? "",
      } as unknown as DataTransfer;
      const operation = writeWorkbookClipboard(transfer, fakeModel(cut), cut);
      expect(operation).not.toBeNull();
      expect(written.has("application/json")).toBe(false);
      expect(written.get("text/html")).toContain(
        `data-ironcalc-clipboard-id="${operation?.marker}"`,
      );
      const json = written.get(workbookClipboardMimeType) ?? "";
      expect(JSON.parse(json)).toEqual({
        ironcalcClipboardVersion: 1,
        ironcalcClipboardId: operation?.marker,
        ironcalcCut: cut,
        ...(!cut && { copy }),
      });
      expect(readNativeClipboard(transfer, {} as Document)).toEqual({
        text: "2",
        marker: operation?.marker,
        htmlMarker: null,
        copy: cut ? null : copy,
      });
    },
  );
});
