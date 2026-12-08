import { describe, expect, test } from "vitest";
import {
  clipboardCopyFromJson,
  clipboardMarkerFromJson,
  newClipboardMarker,
  readNativeClipboard,
  sameClipboardText,
} from "../src/components/clipboard";

const marker = "b751bd3f-bb9f-4df4-a67f-b9cf1daea42d";
const cell = { text: "=1+1", is_spill: false, style: { num_fmt: "general" } };

function payload(overrides: Record<string, unknown> = {}) {
  return JSON.stringify({
    type: "copy",
    ironcalcCut: false,
    area: [1, 1, 2, 1],
    sheetData: { 1: { 1: cell }, 2: { 1: { ...cell, text: "Text" } } },
    sheet: 3,
    ironcalcClipboardId: marker,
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
  test("reads another instance's copy", () => {
    const copy = clipboardCopyFromJson(payload());
    expect(copy?.area).toEqual([1, 1, 2, 1]);
    expect(copy?.data.get(1)?.get(1)).toEqual({ ...cell, link: null });
    expect(copy?.data.get(2)?.get(1)?.text).toBe("Text");
  });

  test("defaults a missing spill flag and keeps a link", () => {
    const link = { type: "External", target: "https://example.com" };
    const copy = clipboardCopyFromJson(
      payload({
        area: [1, 1, 1, 1],
        sheetData: { 1: { 1: { text: "Link", style: {}, link } } },
      }),
    );
    expect(copy?.data.get(1)?.get(1)).toEqual({
      text: "Link",
      is_spill: false,
      style: {},
      link,
    });
  });

  test.each([
    ["a cut", payload({ ironcalcCut: true })],
    ["an older version's cut", payload({ type: "cut" })],
    ["a bad area", payload({ area: [1, 1, 2] })],
    [
      "a cell without text",
      payload({ sheetData: { 1: { 1: { style: {} } } } }),
    ],
    [
      "a cell without a style",
      payload({ sheetData: { 1: { 1: { text: "1" } } } }),
    ],
    ["a row that is not an object", payload({ sheetData: { 1: [] } })],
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

describe("readNativeClipboard", () => {
  test("reads nothing from an event without clipboard data", () => {
    expect(readNativeClipboard(null, {} as Document)).toEqual({
      text: "",
      marker: null,
      copy: null,
      textOnly: false,
    });
  });
});
