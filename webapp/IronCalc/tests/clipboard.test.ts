import { describe, expect, test } from "vitest";
import {
  clipboardCopyFromJson,
  clipboardMarkerFromJson,
  newClipboardMarker,
  readNativeClipboard,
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

describe("readNativeClipboard", () => {
  test("reads nothing from an event without clipboard data", () => {
    expect(readNativeClipboard(null, {} as Document)).toEqual({
      text: "",
      marker: null,
      copy: null,
    });
  });
});
