import { afterEach, describe, expect, it } from "vitest";

import { getPlayerDisplayName, useMultiplayerStore } from "../multiplayerStore";

const named = (name: unknown) => {
  useMultiplayerStore.setState({ playerNames: new Map([[1, name as string]]) });
  return getPlayerDisplayName(1, undefined, "seat");
};

afterEach(() => useMultiplayerStore.setState({ playerNames: new Map() }));

describe("getPlayerDisplayName", () => {
  it.each(["Alex", "محمد", "می‌خواهم", "さくら", "विवेकानन्द सिंह", "กิตติศักดิ์", "Nguyễn Thị Diệp", "👩‍🚀", "👩🏽‍❤️‍💋‍👨🏿".repeat(6), "...", "W".repeat(64)])("keeps the readable name %j", name => {
    expect(named(name)).toBe(name);
  });

  it.each(["", " \t", "\u200b", "\u2060\u202e", "\u3164", "\u2800", "\u200b".repeat(64) + "Alex", 42, null, {}])("falls back to the seat for %j", name => {
    expect(named(name)).toBe("Seat 2");
  });

  it("shortens an endless name without splitting a character", () => {
    expect(named("👩".repeat(65))).toBe(`${"👩".repeat(64)}…`);
  });

  it("does not leave a direction override open when it shortens a name", () => {
    expect(named(`${"W".repeat(63)}\u202e\u202c`)).toBe(`${"W".repeat(63)}…`);
    expect(named("\u202eAlex\u202c")).toBe("\u202eAlex\u202c");
  });
});
