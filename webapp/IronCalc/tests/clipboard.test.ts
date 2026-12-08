import { describe, expect, test } from "vitest";
import { clipboardMarkerFromJson } from "../src/components/clipboard";

const marker = "b751bd3f-bb9f-4df4-a67f-b9cf1daea42d";

describe("clipboardMarkerFromJson", () => {
  test("reads the marker without trusting the serialized cell data", () => {
    expect(
      clipboardMarkerFromJson(
        JSON.stringify({
          type: "copy",
          ironcalcClipboardId: marker,
          sheetData: { 1: { 1: { text: "=1+1" } } },
        }),
      ),
    ).toBe(marker);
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
