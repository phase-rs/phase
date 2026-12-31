import { afterEach, describe, expect, it, vi } from "vitest";

import { deleteRetiredCaches } from "../retiredCaches";

function fakeCacheStorage(names: string[]) {
  const stored = new Set(names);
  const remove = vi.fn(async (name: string) => stored.delete(name));
  return { stored, remove, storage: { delete: remove } };
}

afterEach(() => {
  vi.unstubAllGlobals();
});

describe("deleteRetiredCaches", () => {
  it("deletes the retired locale-map cache and leaves current caches alone", async () => {
    const fake = fakeCacheStorage(["card-art-locale-maps", "card-art-locale-shards", "data-json"]);
    vi.stubGlobal("caches", fake.storage);

    await deleteRetiredCaches();

    expect(fake.remove.mock.calls).toEqual([["card-art-locale-maps"]]);
    expect([...fake.stored]).toEqual(["card-art-locale-shards", "data-json"]);
  });

  it("is a no-op without CacheStorage", async () => {
    vi.stubGlobal("caches", undefined);

    await expect(deleteRetiredCaches()).resolves.toBeUndefined();
  });

  it("resolves when deleting a cache rejects or throws", async () => {
    const rejecting = vi.fn(async () => {
      throw new DOMException("blocked", "SecurityError");
    });
    vi.stubGlobal("caches", { delete: rejecting });
    await expect(deleteRetiredCaches()).resolves.toBeUndefined();
    expect(rejecting).toHaveBeenCalledWith("card-art-locale-maps");

    const throwing = vi.fn(() => {
      throw new DOMException("blocked", "SecurityError");
    });
    vi.stubGlobal("caches", { delete: throwing });
    await expect(deleteRetiredCaches()).resolves.toBeUndefined();
    expect(throwing).toHaveBeenCalledWith("card-art-locale-maps");
  });
});
