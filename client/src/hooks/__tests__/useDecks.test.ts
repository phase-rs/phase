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

const setList = () => new Response(JSON.stringify({
  DD1: { code: "DD1", name: "Duel Decks: Elves vs. Goblins", isOnlineOnly: false },
}));

/** Answers what a test queues no response for: the set list, read after a valid deck map. */
const answerSetList = async (_url: string) => setList();

afterEach(() => {
  vi.unstubAllGlobals();
});

describe("loadPreconDeckMap", () => {
  it("retries invalid loads, shares an in-flight retry, and keeps a successful map cached", async () => {
    const fetchMock = vi.fn(answerSetList);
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

  it("has the deck catalogs read again once a load succeeds after a failure", async () => {
    const changed = vi.fn();
    window.addEventListener(DECKS_CHANGED_EVENT, changed);
    const fetchMock = vi.fn(answerSetList).mockRejectedValueOnce(new Error("offline"));
    vi.stubGlobal("fetch", fetchMock);
    const { loadPreconDeckMap } = await loadDecksModule();

    await expect(loadPreconDeckMap()).resolves.toBeNull();
    expect(changed).not.toHaveBeenCalled();

    fetchMock.mockResolvedValueOnce(new Response(JSON.stringify(validDeckMap()), { status: 200 }));
    await expect(loadPreconDeckMap()).resolves.not.toBeNull();
    await vi.waitFor(() => expect(changed).toHaveBeenCalledTimes(1));
    window.removeEventListener(DECKS_CHANGED_EVENT, changed);
  });

  it.each([
    ["is refused", () => new Response("", { status: 503 })],
    ["is not a set list", () => new Response(JSON.stringify({ error: "unavailable" }))],
    ["does not name their set yet", () => new Response(JSON.stringify({
      S1: { code: "S1", name: "Starter Set", isOnlineOnly: false },
    }))],
  ])("holds the Duel Decks back while the set list %s, and asks only for it again", async (_when, failure) => {
    const changed = vi.fn();
    window.addEventListener(DECKS_CHANGED_EVENT, changed);
    let setListAnswer = failure;
    const fetchMock = vi.fn(async (url: string, _init?: RequestInit) => (url === "/set-list.json"
      ? setListAnswer()
      : new Response(JSON.stringify({
        ...validDeckMap(),
        Elves_DD1: { ...validDeckMap().starter, code: "DD1", name: "Elves", type: "Duel Deck" },
      }))));
    vi.stubGlobal("fetch", fetchMock);
    const { loadPreconDeckMap } = await loadDecksModule();

    await expect(loadPreconDeckMap()).resolves.toEqual(validDeckMap());
    await expect(loadPreconDeckMap("complete")).resolves.toBeNull();
    expect(changed).not.toHaveBeenCalled();

    setListAnswer = setList;
    expect((await loadPreconDeckMap("complete"))?.Elves_DD1.product).toBe("Elves vs. Goblins");
    await vi.waitFor(() => expect(changed).toHaveBeenCalledTimes(1));
    expect(fetchMock.mock.calls.filter(([url]) => url === "/decks.json")).toHaveLength(1);
    // Past the browser's cache, which could answer with the list that fell short.
    expect(fetchMock).toHaveBeenLastCalledWith("/set-list.json", { cache: "no-cache" });
    window.removeEventListener(DECKS_CHANGED_EVENT, changed);
  });

  it("announces the decks when they recover before the set list, and again with the Duel Decks", async () => {
    const changed = vi.fn();
    window.addEventListener(DECKS_CHANGED_EVENT, changed);
    let online: string[] = [];
    vi.stubGlobal("fetch", vi.fn(async (url: string) => {
      if (!online.includes(url)) return new Response("", { status: 503 });
      return url === "/set-list.json" ? setList() : new Response(JSON.stringify({
        ...validDeckMap(),
        Elves_DD1: { ...validDeckMap().starter, code: "DD1", name: "Elves", type: "Duel Deck" },
      }));
    }));
    const { loadPreconDeckMap } = await loadDecksModule();
    const load = async () => {
      const decks = await loadPreconDeckMap();
      await Promise.resolve();
      return decks;
    };

    expect(await load()).toBeNull();
    expect(changed).not.toHaveBeenCalled();

    online = ["/decks.json"];
    expect(await load()).toEqual(validDeckMap());
    expect(changed).toHaveBeenCalledTimes(1);
    await load();
    expect(changed).toHaveBeenCalledTimes(1);

    online = ["/decks.json", "/set-list.json"];
    await load();
    expect(changed).toHaveBeenCalledTimes(2);
    await load();
    expect(changed).toHaveBeenCalledTimes(2);
    window.removeEventListener(DECKS_CHANGED_EVENT, changed);
  });

  it("keeps the Duel Decks it could title while it waits for the others", async () => {
    const changed = vi.fn();
    window.addEventListener(DECKS_CHANGED_EVENT, changed);
    const duelDeck = (code: string, name: string) => ({ ...validDeckMap().starter, code, name, type: "Duel Deck" });
    let setListAnswer: () => Response = setList;
    vi.stubGlobal("fetch", vi.fn(async (url: string) => (url === "/set-list.json"
      ? setListAnswer()
      : new Response(JSON.stringify({ Elves_DD1: duelDeck("DD1", "Elves"), Jace_DD2: duelDeck("DD2", "Jace") })))));
    const { loadPreconDeckMap } = await loadDecksModule();

    expect(Object.keys((await loadPreconDeckMap()) ?? {})).toEqual(["Elves_DD1"]);
    setListAnswer = () => new Response("", { status: 503 });
    expect(Object.keys((await loadPreconDeckMap()) ?? {})).toEqual(["Elves_DD1"]);
    await expect(loadPreconDeckMap("complete")).resolves.toBeNull();
    expect(changed).not.toHaveBeenCalled();

    setListAnswer = () => new Response(JSON.stringify({
      DD1: { code: "DD1", name: "Duel Decks: Elves vs. Goblins", isOnlineOnly: false },
      DD2: { code: "DD2", name: "Duel Decks: Jace vs. Chandra", isOnlineOnly: false },
    }));
    expect(Object.keys((await loadPreconDeckMap("complete")) ?? {})).toEqual(["Elves_DD1", "Jace_DD2"]);
    await vi.waitFor(() => expect(changed).toHaveBeenCalledTimes(1));
    window.removeEventListener(DECKS_CHANGED_EVENT, changed);
  });
});
