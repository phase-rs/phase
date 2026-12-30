import { afterEach, describe, expect, it, vi } from "vitest";

import { DECKS_CHANGED_EVENT } from "../../constants/storage";

async function loadDecksModule() {
  vi.resetModules();
  return import("../useDecks.ts");
}

function validDeckMap() {
  return {
    starter: {
      code: "S1",
      name: "Starter",
      type: "Commander Deck",
      coveragePct: 100,
      mainBoard: [{ name: "Island", count: 1 }],
    },
  };
}

/** Answers what a test queues no response for: the set list, read after a valid deck map. */
const noSetList = async (_url: string) => new Response("", { status: 404 });

afterEach(() => {
  vi.unstubAllGlobals();
});

describe("loadPreconDeckMap", () => {
  it("retries invalid loads, shares an in-flight retry, and keeps a successful map cached", async () => {
    const fetchMock = vi.fn(noSetList);
    vi.stubGlobal("fetch", fetchMock);
    const { loadPreconDeckMap } = await loadDecksModule();

    fetchMock.mockRejectedValueOnce(new Error("offline"));
    await expect(loadPreconDeckMap()).resolves.toBeNull();

    fetchMock.mockResolvedValueOnce(new Response("", { status: 503 }));
    await expect(loadPreconDeckMap()).resolves.toBeNull();

    fetchMock.mockResolvedValueOnce(new Response("not json", { status: 200 }));
    await expect(loadPreconDeckMap()).resolves.toBeNull();

    fetchMock.mockResolvedValueOnce(new Response("null", { status: 200 }));
    await expect(loadPreconDeckMap()).resolves.toBeNull();

    fetchMock.mockResolvedValueOnce(new Response("[]", { status: 200 }));
    await expect(loadPreconDeckMap()).resolves.toBeNull();

    fetchMock.mockResolvedValueOnce(new Response(JSON.stringify({}), { status: 200 }));
    await expect(loadPreconDeckMap()).resolves.toBeNull();

    fetchMock.mockResolvedValueOnce(new Response(JSON.stringify({
      starter: { ...validDeckMap().starter, code: 1 },
    }), { status: 200 }));
    await expect(loadPreconDeckMap()).resolves.toBeNull();

    fetchMock.mockResolvedValueOnce(new Response(JSON.stringify({
      starter: { ...validDeckMap().starter, releaseDate: 2026 },
    }), { status: 200 }));
    await expect(loadPreconDeckMap()).resolves.toBeNull();

    fetchMock.mockResolvedValueOnce(new Response(JSON.stringify({
      starter: { ...validDeckMap().starter, sideBoard: [{ name: "Island", count: "1" }] },
    }), { status: 200 }));
    await expect(loadPreconDeckMap()).resolves.toBeNull();

    let resolveFetch!: (response: Response) => void;
    fetchMock.mockReturnValueOnce(new Promise<Response>((resolve) => { resolveFetch = resolve; }));
    const first = loadPreconDeckMap();
    const second = loadPreconDeckMap();
    expect(second).toBe(first);
    expect(fetchMock).toHaveBeenCalledTimes(10);

    resolveFetch(new Response(JSON.stringify(validDeckMap()), { status: 200 }));
    await expect(first).resolves.toEqual(validDeckMap());
    await expect(second).resolves.toEqual(validDeckMap());
    await expect(loadPreconDeckMap()).resolves.toEqual(validDeckMap());
    expect(fetchMock.mock.calls.filter(([url]) => url === "/decks.json")).toHaveLength(10);
  });

  it("names the product of a loaded Duel Deck", async () => {
    const half = (name: string, card: string) => ({
      code: "DD1",
      name,
      type: "Duel Deck",
      coveragePct: 100,
      mainBoard: [{ name: card, count: 60 }],
    });
    vi.stubGlobal("fetch", vi.fn(async (url: string) => new Response(url === "/set-list.json"
      ? JSON.stringify({ DD1: { code: "DD1", name: "Duel Decks: Elves vs. Goblins", isOnlineOnly: false } })
      : JSON.stringify({ Elves_DD1: half("Elves", "Forest"), Goblins_DD1: half("Goblins", "Mountain") }))));
    const { loadPreconDeckMap } = await loadDecksModule();

    expect((await loadPreconDeckMap())?.Goblins_DD1.product).toBe("Elves vs. Goblins");
  });

  it("has the AI deck catalog scan again once a load succeeds after a failure", async () => {
    const changed = vi.fn();
    window.addEventListener(DECKS_CHANGED_EVENT, changed);
    const fetchMock = vi.fn(noSetList).mockRejectedValueOnce(new Error("offline"));
    vi.stubGlobal("fetch", fetchMock);
    const { loadPreconDeckMap } = await loadDecksModule();

    await expect(loadPreconDeckMap()).resolves.toBeNull();
    expect(changed).not.toHaveBeenCalled();

    fetchMock.mockResolvedValueOnce(new Response(JSON.stringify(validDeckMap()), { status: 200 }));
    await expect(loadPreconDeckMap()).resolves.not.toBeNull();
    await vi.waitFor(() => expect(changed).toHaveBeenCalledTimes(1));
    window.removeEventListener(DECKS_CHANGED_EVENT, changed);
  });
});
