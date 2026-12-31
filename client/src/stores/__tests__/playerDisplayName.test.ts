import { afterEach, describe, expect, it, vi } from "vitest";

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

  it("reads at most 64 code points and one lookahead from a long name", () => {
    const raw = "🧙".repeat(512);
    useMultiplayerStore.setState({ playerNames: new Map([[1, raw]]) });
    const iterate = String.prototype[Symbol.iterator];
    let reads = 0;
    const spy = vi.spyOn(String.prototype, Symbol.iterator).mockImplementation(function (this: string) {
      const iterator = iterate.call(this);
      if (String.prototype.valueOf.call(this) === raw) {
        const next = iterator.next.bind(iterator);
        iterator.next = () => {
          reads++;
          return next();
        };
      }
      return iterator;
    });
    let shown: string;
    try {
      shown = getPlayerDisplayName(1, undefined, "seat");
    } finally {
      spy.mockRestore();
    }
    expect(shown).toBe(`${"🧙".repeat(64)}…`);
    expect(reads).toBeLessThanOrEqual(65);
  });

  it("does not leave a direction override open when it shortens a name", () => {
    expect(named(`${"W".repeat(63)}\u202e\u202c`)).toBe(`${"W".repeat(63)}…`);
    expect(named("\u202eAlex\u202c")).toBe("\u202eAlex\u202c");
  });
});
