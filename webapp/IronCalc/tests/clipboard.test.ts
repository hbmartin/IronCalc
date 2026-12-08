import { describe, expect, test } from "vitest";
import {
  parseClipboardJson,
  sameClipboardText,
} from "../src/components/clipboard";

const cell = { text: "1", style: {} };

function payload(overrides: Record<string, unknown> = {}) {
  return JSON.stringify({
    type: "copy",
    area: [1, 1, 2, 2],
    sheetData: { 1: { 1: cell, 2: cell }, 2: { 1: cell } },
    sheet: 0,
    clipboardId: "2026-12-07T00:00:00.000Z",
    ...overrides,
  });
}

describe("parseClipboardJson", () => {
  test("reads a copy made in IronCalc", () => {
    const parsed = parseClipboardJson(payload());
    expect(parsed).not.toBeNull();
    expect(parsed?.sheet).toBe(0);
    expect(parsed?.area).toEqual([1, 1, 2, 2]);
    expect(parsed?.cut).toBe(false);
    expect([...(parsed?.data.keys() ?? [])]).toEqual([1, 2]);
    expect(parsed?.data.get(1)?.get(2)).toEqual(cell);
  });

  test("reads a cut made in IronCalc", () => {
    expect(parseClipboardJson(payload({ type: "cut" }))?.cut).toBe(true);
  });

  test("rejects malformed JSON", () => {
    expect(parseClipboardJson("{not json")).toBeNull();
  });

  test("rejects another application's JSON", () => {
    expect(parseClipboardJson('{"foo":1}')).toBeNull();
    expect(parseClipboardJson("[1, 2, 3]")).toBeNull();
    expect(parseClipboardJson("null")).toBeNull();
    expect(parseClipboardJson('"text"')).toBeNull();
  });

  test("rejects a payload with the wrong shape", () => {
    expect(parseClipboardJson(payload({ type: "move" }))).toBeNull();
    expect(parseClipboardJson(payload({ sheet: "0" }))).toBeNull();
    expect(parseClipboardJson(payload({ sheet: -1 }))).toBeNull();
    expect(parseClipboardJson(payload({ area: [1, 1, 2] }))).toBeNull();
    expect(parseClipboardJson(payload({ area: [1, 1, 2, "2"] }))).toBeNull();
    expect(parseClipboardJson(payload({ sheetData: null }))).toBeNull();
    expect(parseClipboardJson(payload({ sheetData: { 1: null } }))).toBeNull();
  });
});

describe("sameClipboardText", () => {
  test("matches the same text", () => {
    expect(sameClipboardText("a\tb\nc\td", "a\tb\nc\td")).toBe(true);
  });

  test("ignores line endings and a final newline", () => {
    expect(sameClipboardText("a\r\nb\r\n", "a\nb")).toBe(true);
    expect(sameClipboardText("a\rb", "a\nb\n")).toBe(true);
  });

  test("tells different text apart", () => {
    expect(sameClipboardText("hello", "a\tb")).toBe(false);
  });

  test("never matches empty text", () => {
    expect(sameClipboardText("", "")).toBe(false);
    expect(sameClipboardText("\n", "")).toBe(false);
  });
});
