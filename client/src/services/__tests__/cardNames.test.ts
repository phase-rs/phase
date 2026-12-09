import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

const NAMES = ["Dragonlord Atarka", "Dragonlord Ojutai"];

const okResponse = (body: unknown) => ({ ok: true, json: () => Promise.resolve(body) });

const fetchMock = vi.fn();

// The module caches at module scope, so each test loads a fresh copy.
async function loadGetCardNames() {
  vi.resetModules();
  return (await import("../cardNames.ts")).getCardNames;
}

beforeEach(() => {
  fetchMock.mockReset();
  vi.stubGlobal("__CARD_NAMES_URL__", "/card-names.json");
  vi.stubGlobal("fetch", fetchMock);
});

afterEach(() => {
  vi.unstubAllGlobals();
});

describe("getCardNames", () => {
  it("shares one download among concurrent callers and caches the result", async () => {
    let respond!: (value: unknown) => void;
    const response = new Promise((resolve) => { respond = resolve; });
    fetchMock.mockReturnValue(response);
    const getCardNames = await loadGetCardNames();

    const first = getCardNames();
    const second = getCardNames();
    respond(okResponse(NAMES));

    await expect(first).resolves.toEqual(NAMES);
    await expect(second).resolves.toEqual(NAMES);
    await expect(getCardNames()).resolves.toEqual(NAMES);
    expect(fetchMock).toHaveBeenCalledExactlyOnceWith("/card-names.json");
  });

  it("resolves [] when the fetch rejects, and retries on the next call", async () => {
    fetchMock
      .mockRejectedValueOnce(new TypeError("Failed to fetch"))
      .mockResolvedValueOnce(okResponse(NAMES));
    const getCardNames = await loadGetCardNames();

    await expect(getCardNames()).resolves.toEqual([]);
    await expect(getCardNames()).resolves.toEqual(NAMES);
    expect(fetchMock).toHaveBeenCalledTimes(2);
  });

  it("resolves [] when the body is not JSON, and retries on the next call", async () => {
    fetchMock
      .mockResolvedValueOnce({ ok: true, json: () => Promise.reject(new SyntaxError("bad json")) })
      .mockResolvedValueOnce(okResponse(NAMES));
    const getCardNames = await loadGetCardNames();

    await expect(getCardNames()).resolves.toEqual([]);
    await expect(getCardNames()).resolves.toEqual(NAMES);
    expect(fetchMock).toHaveBeenCalledTimes(2);
  });

  it("resolves [] when the body is not an array, and retries on the next call", async () => {
    fetchMock
      .mockResolvedValueOnce(okResponse(null))
      .mockResolvedValueOnce(okResponse(NAMES));
    const getCardNames = await loadGetCardNames();

    await expect(getCardNames()).resolves.toEqual([]);
    await expect(getCardNames()).resolves.toEqual(NAMES);
    expect(fetchMock).toHaveBeenCalledTimes(2);
  });

  it("resolves [] for a non-ok response, and retries on the next call", async () => {
    fetchMock
      .mockResolvedValueOnce({ ok: false, json: () => Promise.resolve(null) })
      .mockResolvedValueOnce(okResponse(NAMES));
    const getCardNames = await loadGetCardNames();

    await expect(getCardNames()).resolves.toEqual([]);
    await expect(getCardNames()).resolves.toEqual(NAMES);
    expect(fetchMock).toHaveBeenCalledTimes(2);
  });
});
