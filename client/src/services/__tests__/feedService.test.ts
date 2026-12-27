import { describe, it, expect, beforeEach, afterEach, vi } from "vitest";

vi.mock("idb-keyval", () => {
  const db = new Map<string, unknown>();
  return {
    createStore: vi.fn(() => ({})),
    get: vi.fn((key: string) => Promise.resolve(db.get(key) ?? undefined)),
    set: vi.fn((key: string, value: unknown) => {
      db.set(key, value);
      return Promise.resolve();
    }),
    del: vi.fn((key: string) => {
      db.delete(key);
      return Promise.resolve();
    }),
    entries: vi.fn(() => Promise.resolve([...db.entries()])),
    _db: db,
  };
});

import * as idbKeyval from "idb-keyval";
const getIdbDb = () => (idbKeyval as unknown as { _db: Map<string, unknown> })._db;

import {
  validateFeed,
  initializeFeeds,
  subscribe,
  unsubscribe,
  getDeckFeedOrigin,
  refreshFeed,
  refreshAllFeeds,
  adoptFeedDeck,
  feedDeckToParsedDeck,
  listSubscriptions,
  getCachedFeed,
  getFeedDecksByFeed,
  FEED_ERROR_KEYS,
} from "../feedService";
import { _resetFeedCacheForTests, setCachedFeed } from "../feedPersistence";
import {
  STORAGE_KEY_PREFIX,
  loadSavedDeck,
  ACTIVE_DECK_KEY,
  FEED_SUBSCRIPTIONS_KEY,
  bumpProfileReplacementGeneration,
} from "../../constants/storage";
import { set as idbSet, entries as idbEntries } from "idb-keyval";
import { useConnectivityStore } from "../../stores/connectivityStore";
import { FEED_REGISTRY } from "../../data/feedRegistry";
import type { FeedDeck, FeedSubscription } from "../../types/feed";
import {
  SavedDeckLibraryBusyError,
  setSavedDeckTxnLockWaitForTests,
  withSavedDeckLibrary,
  withSavedDeckLibraryOrSkip,
} from "../savedDeckTransaction";
import { installFifoWebLocks, uninstallWebLocks } from "../../test/helpers/webLocks";

const STARTER_FEED = {
  id: "starter-decks",
  name: "Starter Decks",
  version: 1,
  updated: "2026-03-20T00:00:00Z",
  decks: [
    {
      name: "Test Deck",
      colors: ["R"],
      main: [{ count: 4, name: "Lightning Bolt" }],
      sideboard: [],
    },
  ],
};

function makeMtgGoldfishFeed(id: string, format: string) {
  return {
    id,
    name: `${format} Meta`,
    version: 1,
    updated: "2026-03-20T00:00:00Z",
    decks: [
      {
        name: `[${format}] Top Deck`,
        colors: ["R"],
        main: [{ count: 4, name: "Lightning Bolt" }],
        sideboard: [],
      },
    ],
  };
}

const ALL_BUNDLED_FEEDS: Record<string, unknown> = {
  "starter-decks": STARTER_FEED,
  "mtggoldfish-standard": makeMtgGoldfishFeed("mtggoldfish-standard", "Standard"),
  "mtggoldfish-modern": makeMtgGoldfishFeed("mtggoldfish-modern", "Modern"),
  "mtggoldfish-pioneer": makeMtgGoldfishFeed("mtggoldfish-pioneer", "Pioneer"),
  "mtggoldfish-commander": makeMtgGoldfishFeed("mtggoldfish-commander", "Commander"),
};

const VALID_FEED = {
  id: "test-feed",
  name: "Test Feed",
  version: 1,
  updated: "2026-03-20T00:00:00Z",
  decks: [
    {
      name: "Test Deck",
      colors: ["R"],
      main: [{ count: 4, name: "Lightning Bolt" }],
      sideboard: [],
    },
    {
      name: "Another Deck",
      colors: ["U"],
      main: [{ count: 4, name: "Counterspell" }],
      sideboard: [],
    },
  ],
};

function mockFetch(data: unknown, ok = true) {
  global.fetch = vi.fn().mockResolvedValue({
    ok,
    status: ok ? 200 : 404,
    statusText: ok ? "OK" : "Not Found",
    json: () => Promise.resolve(data),
  });
}

beforeEach(() => {
  localStorage.clear();
  getIdbDb().clear();
  _resetFeedCacheForTests();
  vi.restoreAllMocks();
  useConnectivityStore.setState({ forcedOffline: false, browserOnline: true });
});

describe("validateFeed", () => {
  it("accepts a valid feed", () => {
    expect(validateFeed(VALID_FEED)).not.toBeNull();
  });

  it("rejects null", () => {
    expect(validateFeed(null)).toBeNull();
  });

  it("rejects missing id", () => {
    expect(validateFeed({ ...VALID_FEED, id: "" })).toBeNull();
  });

  it("rejects missing name", () => {
    expect(validateFeed({ ...VALID_FEED, name: "" })).toBeNull();
  });

  it("rejects non-number version", () => {
    expect(validateFeed({ ...VALID_FEED, version: "1" })).toBeNull();
  });

  it("rejects missing updated", () => {
    const { updated: _, ...noUpdated } = VALID_FEED;
    expect(validateFeed(noUpdated)).toBeNull();
  });

  it("rejects non-array decks", () => {
    expect(validateFeed({ ...VALID_FEED, decks: "not array" })).toBeNull();
  });

  it("rejects an empty feed so it cannot erase a valid cached catalog", () => {
    expect(validateFeed({ ...VALID_FEED, decks: [] })).toBeNull();
  });

  it("rejects deck with missing name", () => {
    const bad = {
      ...VALID_FEED,
      decks: [{ colors: ["R"], main: [], sideboard: [] }],
    };
    expect(validateFeed(bad)).toBeNull();
  });

  it("rejects deck with invalid main entry", () => {
    const bad = {
      ...VALID_FEED,
      decks: [{
        name: "Bad",
        colors: [],
        main: [{ count: "four", name: "Bolt" }],
        sideboard: [],
      }],
    };
    expect(validateFeed(bad)).toBeNull();
  });
});

describe("feedDeckToParsedDeck", () => {
  it("preserves separately printed rows from feed decks", () => {
    const main = [
      { count: 4, name: "Forest", sourcePrinting: { setCode: "one", collectorNumber: "276" } },
      { count: 3, name: "Forest", sourcePrinting: { setCode: "dmu", collectorNumber: "277" } },
      { count: 5, name: "Forest", sourcePrinting: { setCode: "neo", collectorNumber: "292" } },
    ];
    expect(feedDeckToParsedDeck({ name: "Split Forests", colors: ["G"], main, sideboard: [] }).main).toEqual(main);
  });

  it("removes the commander from main when the feed already identifies it", () => {
    const deck = feedDeckToParsedDeck({
      name: "Zimone, Infinite Analyst",
      colors: ["G", "U"],
      commander: ["Zimone, Infinite Analyst"],
      main: [
        { count: 1, name: "Zimone, Infinite Analyst" },
        { count: 1, name: "Sol Ring" },
      ],
      sideboard: [],
    });

    expect(deck.commander).toEqual(["Zimone, Infinite Analyst"]);
    expect(deck.main).toEqual([{ count: 1, name: "Sol Ring" }]);
  });

  it("strips MTGGoldfish card treatment and printing annotations", () => {
    const deck = feedDeckToParsedDeck({
      name: "Y'shtola, Night's Blessed",
      colors: ["W", "B"],
      commander: null,
      main: [
        { count: 1, name: "Y'shtola, Night's Blessed <surge foil> [FIC] (F)" },
        { count: 1, name: "Sol Ring" },
      ],
      sideboard: [
        { count: 1, name: "Krenko, Mob Boss <retro> [RVR] (F)" },
      ],
    });

    expect(deck.commander).toEqual(["Y'shtola, Night's Blessed"]);
    expect(deck.main).toEqual([{ count: 1, name: "Sol Ring" }]);
    expect(deck.sideboard).toEqual([{ count: 1, name: "Krenko, Mob Boss" }]);
  });

  it("keeps set-only printings and binds the commander's to its declaration", () => {
    const deck = feedDeckToParsedDeck({
      name: "Krenko, Mob Boss",
      colors: ["R"],
      commander: null,
      main: [
        { count: 1, name: "Krenko, Mob Boss", sourcePrinting: { setCode: "ddt" } },
        { count: 1, name: "Goblin King", sourcePrinting: { setCode: "10e" }, finishIntent: "foil" },
        { count: 30, name: "Mountain", sourcePrinting: { setCode: "10e", collectorNumber: "376" } },
      ],
      sideboard: [],
    });

    expect(deck.commander).toEqual([{ name: "Krenko, Mob Boss", sourcePrinting: { setCode: "ddt" } }]);
    expect(deck.main).toEqual([
      { count: 1, name: "Goblin King", sourcePrinting: { setCode: "10e" }, finishIntent: "foil" },
      { count: 30, name: "Mountain", sourcePrinting: { setCode: "10e", collectorNumber: "376" } },
    ]);
  });

  it("accepts a declared commander whose printing names only a set", () => {
    const commander = [{ name: "Krenko, Mob Boss", sourcePrinting: { setCode: "ddt" } }];
    expect(feedDeckToParsedDeck({ name: "Goblins", colors: ["R"], commander, main: [], sideboard: [] }).commander)
      .toEqual(commander);
  });
});

function mockFetchByUrl(feedMap: Record<string, unknown>) {
  global.fetch = vi.fn().mockImplementation((url: string) => {
    const data = Object.entries(feedMap).find(([pattern]) => url.includes(pattern))?.[1];
    return Promise.resolve({
      ok: !!data,
      status: data ? 200 : 404,
      statusText: data ? "OK" : "Not Found",
      json: () => Promise.resolve(data ?? {}),
    });
  });
}

function deferred<T>() {
  let resolve!: (value: T) => void;
  const promise = new Promise<T>((done) => { resolve = done; });
  return { promise, resolve };
}

async function seedFreshBundledSubscriptions(
  additionalSubscriptions: FeedSubscription[] = [],
): Promise<string> {
  const now = Date.now();
  const bundledSubscriptions = FEED_REGISTRY
    .filter((source) => source.type === "bundled")
    .map((source) => ({
      sourceId: source.id,
      url: source.url,
      type: source.type,
      subscribedAt: 1,
      lastRefreshedAt: now,
      lastVersion: 1,
    }));

  for (const sub of bundledSubscriptions) {
    await setCachedFeed(sub.sourceId, { ...STARTER_FEED, id: sub.sourceId, decks: [] });
  }

  const raw = JSON.stringify([...bundledSubscriptions, ...additionalSubscriptions]);
  localStorage.setItem(FEED_SUBSCRIPTIONS_KEY, raw);
  return raw;
}

describe("initializeFeeds", () => {
  it("subscribes to bundled feeds and seeds decks on first run", async () => {
    mockFetchByUrl(ALL_BUNDLED_FEEDS);

    await initializeFeeds();

    // Starter deck should be in localStorage
    const raw = localStorage.getItem(STORAGE_KEY_PREFIX + "Test Deck");
    expect(raw).not.toBeNull();
    const deck = JSON.parse(raw!);
    expect(deck.main[0].name).toBe("Lightning Bolt");

    // Origins tracked with registry IDs (not feed.id)
    expect(getDeckFeedOrigin("Test Deck")).toBe("starter-decks");

    // All bundled subscriptions created (one per mocked feed in ALL_BUNDLED_FEEDS)
    const subs = listSubscriptions();
    expect(subs).toHaveLength(5);

  });

  it("picks up new bundled feeds on subsequent calls", async () => {
    // First call subscribes to all bundled feeds
    mockFetchByUrl(ALL_BUNDLED_FEEDS);
    await initializeFeeds();
    expect(listSubscriptions()).toHaveLength(5);

    // Second call re-fetches for updates but should not create new subscriptions
    await initializeFeeds();
    expect(listSubscriptions()).toHaveLength(5);
  });

  it("does not overwrite existing user decks", async () => {
    // User already has a deck named "Test Deck"
    localStorage.setItem(
      STORAGE_KEY_PREFIX + "Test Deck",
      JSON.stringify({ main: [{ count: 1, name: "User Card" }], sideboard: [] }),
    );

    mockFetchByUrl(ALL_BUNDLED_FEEDS);
    await initializeFeeds();

    const raw = localStorage.getItem(STORAGE_KEY_PREFIX + "Test Deck")!;
    const deck = JSON.parse(raw);
    expect(deck.main[0].name).toBe("User Card");
  });

  it("hydrates and publishes every cached subscription offline without fetching or mutating subscriptions", async () => {
    const cached = { ...VALID_FEED, id: "cached" };
    await setCachedFeed("cached", cached);
    const subscriptions = [{
      sourceId: "cached",
      url: "https://example.com/cached.json",
      type: "remote" as const,
      subscribedAt: 1,
      lastRefreshedAt: 0,
      lastVersion: 1,
      error: "previous failure",
    }];
    localStorage.setItem(FEED_SUBSCRIPTIONS_KEY, JSON.stringify(subscriptions));
    global.fetch = vi.fn().mockRejectedValue(new Error("offline"));

    await initializeFeeds({ allowRefresh: false });

    expect(global.fetch).not.toHaveBeenCalled();
    expect(localStorage.getItem(STORAGE_KEY_PREFIX + "Test Deck")).not.toBeNull();
    expect(getDeckFeedOrigin("Test Deck")).toBe("cached");
    expect(JSON.parse(localStorage.getItem(FEED_SUBSCRIPTIONS_KEY)!)).toEqual(subscriptions);
  });

  it("hydrates durable cached subscriptions from a cold offline start without fetching", async () => {
    const cached = { ...VALID_FEED, id: "cached" };
    getIdbDb().set("cached", cached);
    localStorage.setItem(FEED_SUBSCRIPTIONS_KEY, JSON.stringify([{
      sourceId: "cached",
      url: "https://example.com/cached.json",
      type: "remote",
      subscribedAt: 1,
      lastRefreshedAt: 0,
      lastVersion: 1,
    }]));
    global.fetch = vi.fn();

    await initializeFeeds({ allowRefresh: false });

    expect(global.fetch).not.toHaveBeenCalled();
    expect(getCachedFeed("cached")).toEqual(cached);
    expect(localStorage.getItem(STORAGE_KEY_PREFIX + "Test Deck")).not.toBeNull();
    expect(getDeckFeedOrigin("Test Deck")).toBe("cached");
  });

  it("hydrates a restored subscription and records this device's refresh", async () => {
    const restoredFeed = {
      ...VALID_FEED,
      decks: [{ ...VALID_FEED.decks[0], name: "Restored Feed Deck" }],
    };
    const originalSubscriptions = await seedFreshBundledSubscriptions([{
      sourceId: "restored",
      url: "https://example.com/restored.json",
      type: "remote",
      subscribedAt: 1,
      lastRefreshedAt: Date.now(),
      lastVersion: 1,
    }]);
    mockFetchByUrl({ "restored.json": restoredFeed });

    await initializeFeeds();

    expect(getCachedFeed("restored")).toMatchObject({ id: "restored", decks: restoredFeed.decks });
    expect(localStorage.getItem(STORAGE_KEY_PREFIX + "Restored Feed Deck")).not.toBeNull();
    expect(getDeckFeedOrigin("Restored Feed Deck")).toBe("restored");
    const before = JSON.parse(originalSubscriptions) as FeedSubscription[];
    const refreshed = listSubscriptions().find((sub) => sub.sourceId === "restored")!;
    expect(refreshed.lastRefreshedAt).toBeGreaterThanOrEqual(
      before.find((sub) => sub.sourceId === "restored")!.lastRefreshedAt,
    );
  });

  it("persists refresh metadata after a stale subscription refresh", async () => {
    const staleSubscription = {
      sourceId: "stale",
      url: "https://example.com/stale.json",
      type: "remote" as const,
      subscribedAt: 1,
      lastRefreshedAt: 0,
      lastVersion: 1,
    };
    await seedFreshBundledSubscriptions([staleSubscription]);
    mockFetchByUrl({ "stale.json": { ...VALID_FEED, version: 2 } });

    await initializeFeeds();

    const refreshed = listSubscriptions().find((sub) => sub.sourceId === "stale")!;
    expect(refreshed.lastVersion).toBe(2);
    expect(refreshed.lastRefreshedAt).toBeGreaterThan(0);
    expect(localStorage.getItem(FEED_SUBSCRIPTIONS_KEY)).toContain('"lastVersion":2');
  });

  it("refreshes a changed bundled feed even when its timestamp is fresh and version is unchanged", async () => {
    const oldFeed = {
      ...STARTER_FEED,
      updated: "2026-03-19T00:00:00Z",
      decks: [{ ...STARTER_FEED.decks[0], name: "Old Default" }],
    };
    await setCachedFeed("starter-decks", oldFeed);
    await seedFreshBundledSubscriptions();
    await setCachedFeed("starter-decks", oldFeed);
    mockFetchByUrl(ALL_BUNDLED_FEEDS);

    await initializeFeeds();

    expect(global.fetch).toHaveBeenCalledWith("/feeds/starter-decks.json", { signal: undefined });
    expect(localStorage.getItem(STORAGE_KEY_PREFIX + "Old Default")).toBeNull();
    expect(localStorage.getItem(STORAGE_KEY_PREFIX + "Test Deck")).not.toBeNull();
    expect(getCachedFeed("starter-decks")?.updated).toBe(STARTER_FEED.updated);
  });

  it("persists refresh metadata when a subscription has no cache on this device", async () => {
    const lastRefreshedAt = Date.now();
    await seedFreshBundledSubscriptions([{
      sourceId: "restored",
      url: "https://example.com/restored.json",
      type: "remote",
      subscribedAt: 1,
      lastRefreshedAt,
      lastVersion: 1,
      error: "previous failure",
    }]);
    mockFetchByUrl({ "restored.json": { ...VALID_FEED, version: 2 } });

    await initializeFeeds();

    const refreshed = listSubscriptions().find((sub) => sub.sourceId === "restored")!;
    expect(refreshed.lastVersion).toBe(2);
    expect(refreshed.lastRefreshedAt).toBeGreaterThanOrEqual(lastRefreshedAt);
    expect(refreshed).not.toHaveProperty("error");
  });

  it("does not commit a deferred online fetch after its generation is aborted", async () => {
    const fetching = deferred<Response>();
    global.fetch = vi.fn(() => fetching.promise);
    const controller = new AbortController();
    const initialization = initializeFeeds({ signal: controller.signal });

    await vi.waitFor(() => expect(global.fetch).toHaveBeenCalledTimes(1));
    controller.abort();
    fetching.resolve(new Response(JSON.stringify(STARTER_FEED), { status: 200 }));

    await expect(initialization).rejects.toMatchObject({ name: "AbortError" });
    expect(getCachedFeed("starter-decks")).toBeNull();
    expect(localStorage.getItem(STORAGE_KEY_PREFIX + "Test Deck")).toBeNull();
    expect(listSubscriptions()).toEqual([]);
  });

  it("uses stale cached data after an ordinary online refresh failure", async () => {
    const cached = { ...VALID_FEED, id: "cached" };
    await setCachedFeed("cached", cached);
    localStorage.setItem(FEED_SUBSCRIPTIONS_KEY, JSON.stringify([{
      sourceId: "cached",
      url: "https://example.com/cached.json",
      type: "remote",
      subscribedAt: 1,
      lastRefreshedAt: 0,
      lastVersion: 1,
    }]));
    mockFetch({}, false);

    await initializeFeeds();

    expect(localStorage.getItem(STORAGE_KEY_PREFIX + "Test Deck")).not.toBeNull();
    expect(getDeckFeedOrigin("Test Deck")).toBe("cached");
  });

  it("stops after hydration when an aborted generation was waiting for the durable cache", async () => {
    const cached = { ...VALID_FEED, id: "cached" };
    getIdbDb().set("cached", cached);
    const subscriptions = [{
      sourceId: "cached",
      url: "https://example.com/cached.json",
      type: "remote",
      subscribedAt: 1,
      lastRefreshedAt: 0,
      lastVersion: 1,
    }];
    localStorage.setItem(FEED_SUBSCRIPTIONS_KEY, JSON.stringify(subscriptions));
    const reading = deferred<Array<[IDBValidKey, unknown]>>();
    vi.mocked(idbEntries).mockReturnValueOnce(reading.promise);
    global.fetch = vi.fn();
    const controller = new AbortController();
    const initialization = initializeFeeds({ signal: controller.signal });

    controller.abort();
    reading.resolve([["cached", cached]]);

    await expect(initialization).rejects.toMatchObject({ name: "AbortError" });
    expect(getCachedFeed("cached")).toEqual(cached);
    expect(global.fetch).not.toHaveBeenCalled();
    expect(localStorage.getItem(STORAGE_KEY_PREFIX + "Test Deck")).toBeNull();
    expect(localStorage.getItem(FEED_SUBSCRIPTIONS_KEY)).toBe(JSON.stringify(subscriptions));
  });

  it("finishes a staged local publication after aborting while cache persistence is pending", async () => {
    const persisting = deferred<void>();
    vi.mocked(idbSet).mockClear();
    vi.mocked(idbSet).mockReturnValueOnce(persisting.promise);
    mockFetch(STARTER_FEED);
    const controller = new AbortController();
    const initialization = initializeFeeds({ signal: controller.signal });

    await vi.waitFor(() => expect(vi.mocked(idbSet)).toHaveBeenCalled());
    controller.abort();
    persisting.resolve();

    await expect(initialization).rejects.toMatchObject({ name: "AbortError" });
    expect(getCachedFeed("starter-decks")).not.toBeNull();
    expect(localStorage.getItem(STORAGE_KEY_PREFIX + "Test Deck")).not.toBeNull();
    expect(listSubscriptions()).toHaveLength(1);
    expect(getDeckFeedOrigin("Test Deck")).toBe("starter-decks");
  });

  it("does not resurrect a subscription unsubscribed during the refresh loop's refetch, and does not publish its cache or decks", async () => {
    await seedFreshBundledSubscriptions([{
      sourceId: "stale-remote",
      url: "https://example.com/stale.json",
      type: "remote",
      subscribedAt: 1,
      lastRefreshedAt: 0,
      lastVersion: 1,
    }]);

    let resolveFetch!: (v: unknown) => void;
    global.fetch = vi.fn().mockImplementation((url: string) => {
      if (url.includes("stale.json")) return new Promise((resolve) => { resolveFetch = resolve; });
      return Promise.resolve({ ok: true, status: 200, statusText: "OK", json: () => Promise.resolve(STARTER_FEED) });
    });

    const initialization = initializeFeeds();
    await vi.waitFor(() => expect(resolveFetch).toBeDefined());

    await unsubscribe("stale-remote");

    resolveFetch({
      ok: true,
      status: 200,
      statusText: "OK",
      json: () => Promise.resolve({ ...VALID_FEED, id: "stale-remote", decks: [{ name: "Stale Remote Deck", colors: ["R"], main: [{ count: 4, name: "Shock" }], sideboard: [] }] }),
    });
    await initialization;

    expect(listSubscriptions().map((s) => s.sourceId)).not.toContain("stale-remote");
    expect(localStorage.getItem(STORAGE_KEY_PREFIX + "Stale Remote Deck")).toBeNull();
    expect(getDeckFeedOrigin("Stale Remote Deck")).toBeNull();
    expect(getCachedFeed("stale-remote")).toBeNull();
  });

  it("keeps a subscription added during the refresh loop's refetch", async () => {
    await seedFreshBundledSubscriptions([{
      sourceId: "stale-remote",
      url: "https://example.com/stale.json",
      type: "remote",
      subscribedAt: 1,
      lastRefreshedAt: 0,
      lastVersion: 1,
    }]);

    let resolveFetch!: (v: unknown) => void;
    global.fetch = vi.fn().mockImplementation((url: string) => {
      if (url.includes("stale.json")) return new Promise((resolve) => { resolveFetch = resolve; });
      if (url.includes("other.json")) {
        return Promise.resolve({
          ok: true,
          status: 200,
          statusText: "OK",
          json: () => Promise.resolve({ ...VALID_FEED, id: "other-remote", decks: [{ name: "Other Deck", colors: ["U"], main: [{ count: 4, name: "Counterspell" }], sideboard: [] }] }),
        });
      }
      return Promise.resolve({ ok: true, status: 200, statusText: "OK", json: () => Promise.resolve(STARTER_FEED) });
    });

    const initialization = initializeFeeds();
    await vi.waitFor(() => expect(resolveFetch).toBeDefined());

    await subscribe("https://example.com/other.json");

    resolveFetch({ ok: true, status: 200, statusText: "OK", json: () => Promise.resolve({ ...VALID_FEED, id: "stale-remote" }) });
    await initialization;

    expect(listSubscriptions().map((s) => s.sourceId)).toEqual(
      expect.arrayContaining(["stale-remote", "other-remote"]),
    );
  });

  it("leaves one subscription when the same bundled feed is subscribed concurrently with its own auto-subscribe fetch", async () => {
    const starter = FEED_REGISTRY.find((source) => source.type === "bundled")!;

    let resolveFetch!: (v: unknown) => void;
    global.fetch = vi.fn().mockImplementation((url: string) => {
      if (url === starter.url) return new Promise((resolve) => { resolveFetch = resolve; });
      return Promise.resolve({ ok: true, status: 200, statusText: "OK", json: () => Promise.resolve(STARTER_FEED) });
    });

    const initialization = initializeFeeds();
    await vi.waitFor(() => expect(resolveFetch).toBeDefined());

    vi.mocked(fetch).mockImplementationOnce(() =>
      Promise.resolve({ ok: true, status: 200, statusText: "OK", json: () => Promise.resolve({ ...STARTER_FEED, id: starter.id }) }) as never,
    );
    await subscribe(starter.id);

    resolveFetch({ ok: true, status: 200, statusText: "OK", json: () => Promise.resolve({ ...STARTER_FEED, id: starter.id }) });
    await initialization;

    expect(listSubscriptions().filter((s) => s.sourceId === starter.id)).toHaveLength(1);
  });

  it("keeps a subscription added while a bundled feed's auto-subscribe fetch is still pending", async () => {
    const starter = FEED_REGISTRY.find((source) => source.type === "bundled")!;

    let resolveFetch!: (v: unknown) => void;
    global.fetch = vi.fn().mockImplementation((url: string) => {
      if (url === starter.url) return new Promise((resolve) => { resolveFetch = resolve; });
      if (url.includes("other.json")) {
        return Promise.resolve({
          ok: true,
          status: 200,
          statusText: "OK",
          json: () => Promise.resolve({ ...VALID_FEED, id: "other-remote", decks: [{ name: "Other Deck", colors: ["U"], main: [{ count: 4, name: "Counterspell" }], sideboard: [] }] }),
        });
      }
      return Promise.resolve({ ok: true, status: 200, statusText: "OK", json: () => Promise.resolve(STARTER_FEED) });
    });

    const initialization = initializeFeeds();
    await vi.waitFor(() => expect(resolveFetch).toBeDefined());

    await subscribe("https://example.com/other.json");

    resolveFetch({ ok: true, status: 200, statusText: "OK", json: () => Promise.resolve({ ...STARTER_FEED, id: starter.id }) });
    await initialization;

    expect(listSubscriptions().some((s) => s.sourceId === "other-remote")).toBe(true);
  });
});

describe("subscribe", () => {
  it("normalizes MTGGoldfish commander feeds by moving deck-name commander out of main", async () => {
    mockFetch({
      id: "mtggoldfish-commander",
      name: "MTGGoldfish Commander",
      format: "commander",
      version: 1,
      updated: "2026-03-20T00:00:00Z",
      decks: [
        {
          name: "Zimone, Infinite Analyst",
          colors: ["G", "U"],
          main: [
            { count: 1, name: "Zimone, Infinite Analyst" },
            { count: 1, name: "Sol Ring" },
          ],
          sideboard: [],
        },
      ],
    });

    await subscribe("https://example.com/mtggoldfish-commander.json");

    const raw = localStorage.getItem(STORAGE_KEY_PREFIX + "Zimone, Infinite Analyst")!;
    const deck = JSON.parse(raw);
    expect(deck.commander).toEqual(["Zimone, Infinite Analyst"]);
    expect(deck.main).toEqual([{ count: 1, name: "Sol Ring" }]);
  });

  it.each([null, undefined, ["The Wandering Minstrel"], [{ wrong: "name" }]].map((commander) => ({ commander })))(
    "captures the consumed printing across remote, cache, publication and refresh (%j)",
    async ({ commander }) => {
      const name = "The Wandering Minstrel";
      const selected = { name, sourcePrinting: { setCode: "fin", collectorNumber: "403" }, finishIntent: "foil" };
      const forest = { count: 48, name: "Forest" };
      const island = { count: 48, name: "Island" };
      const competing = { count: 1, name, sourcePrinting: { setCode: "fin", collectorNumber: "249" } };
      const bare = { count: 1, name };
      const sideboard = [{ count: 1, name: "Lightning Bolt", sourcePrinting: { setCode: "m11", collectorNumber: "149" } }];
      const feed = {
        id: "minstrel-feed", name: "Minstrel feed", format: "commander", version: 1, updated: "2026-12-01",
        decks: [{ name, colors: ["G", "U"], main: [forest, { count: 1, ...selected }, island, competing, bare], sideboard, commander }],
      };
      const url = "https://example.com/minstrel.json";
      mockFetch(feed);
      const remote = await subscribe(url);
      expect(JSON.stringify(remote.decks[0].main)).toBe(JSON.stringify([forest, island, competing, bare]));
      expect(remote.decks[0].commander).toEqual([selected]);
      expect(getCachedFeed(feed.id)?.decks[0]).toEqual(remote.decks[0]);
      const getRaw = () => JSON.parse(localStorage.getItem(STORAGE_KEY_PREFIX + name)!);
      expect(JSON.stringify(getRaw().main)).toBe(JSON.stringify([forest, island, bare]));
      expect(JSON.stringify(getRaw().sideboard)).toBe(JSON.stringify(sideboard));
      expect(loadSavedDeck(name)?.commander).toEqual([selected]);
      expect(JSON.stringify(loadSavedDeck(name)?.main)).toBe(JSON.stringify([forest, island]));
      expect(getDeckFeedOrigin(name)).toBe(feed.id);
      mockFetch({ ...feed, version: 2 });
      await refreshFeed(feed.id);
      expect(getRaw().commander).toEqual([selected]);
      expect(JSON.stringify(getRaw().main)).toBe(JSON.stringify([forest, island, bare]));
    },
  );

  it("uses the same positive-copy binding for legacy cached feed entries", async () => {
    const name = "The Wandering Minstrel";
    const selected = { name, sourcePrinting: { setCode: "fin", collectorNumber: "403" }, finishIntent: "foil" as const };
    const cached: FeedDeck = {
      name, colors: ["G", "U"], commander: [`${name} (F)`], sideboard: [],
      main: [{ count: 1, ...selected }, { count: 99, name: "Forest" }],
    };
    await setCachedFeed("legacy-minstrel", {
      id: "legacy-minstrel", name: "Legacy Minstrel", version: 1, updated: "2026-12-01", decks: [cached],
    });
    const restored = getCachedFeed("legacy-minstrel")!.decks[0];
    expect(restored.commander).toEqual([`${name} (F)`]);
    const projected = feedDeckToParsedDeck(restored);
    expect(projected.commander).toEqual([selected]);
    expect(JSON.stringify(projected.main)).toBe('[{"count":99,"name":"Forest"}]');
  });

  it("fetches, caches, and seeds decks for a remote URL", async () => {
    mockFetch(VALID_FEED);

    const feed = await subscribe("https://example.com/feed.json");

    expect(feed.id).toBe("test-feed");
    expect(getCachedFeed("test-feed")).not.toBeNull();
    expect(getDeckFeedOrigin("Test Deck")).toBe("test-feed");

    const subs = listSubscriptions();
    expect(subs).toHaveLength(1);
    expect(subs[0].sourceId).toBe("test-feed");
    expect(subs[0].type).toBe("remote");
  });

  it("throws on malformed feed JSON", async () => {
    mockFetch({ bad: "data" });

    await expect(subscribe("https://example.com/bad.json")).rejects.toThrow(
      "Invalid feed format",
    );
  });

  it("throws on HTTP error", async () => {
    mockFetch({}, false);

    await expect(subscribe("https://example.com/404.json")).rejects.toThrow(
      "Failed to fetch feed",
    );
  });
});

describe("manual feed actions while offline", () => {
  it("rejects registry and custom subscriptions without fetching or persisting", async () => {
    const fetch = vi.fn();
    global.fetch = fetch;
    useConnectivityStore.getState().setForcedOffline(true);

    await expect(subscribe("starter-decks")).rejects.toThrow(FEED_ERROR_KEYS.offline);
    await expect(subscribe("https://example.com/feed.json")).rejects.toThrow(FEED_ERROR_KEYS.offline);

    expect(fetch).not.toHaveBeenCalled();
    expect(listSubscriptions()).toEqual([]);
    expect(localStorage.getItem(FEED_SUBSCRIPTIONS_KEY)).toBeNull();
    expect(getIdbDb().size).toBe(0);
  });

  it("preserves validation precedence and cached subscription state while offline", async () => {
    mockFetch(VALID_FEED);
    await subscribe("https://example.com/feed.json");
    const beforeSubscriptions = localStorage.getItem(FEED_SUBSCRIPTIONS_KEY);
    const beforeDeck = localStorage.getItem(STORAGE_KEY_PREFIX + "Test Deck");
    const beforeCache = getCachedFeed("test-feed");
    const fetch = vi.fn();
    global.fetch = fetch;
    useConnectivityStore.getState().setForcedOffline(true);

    await expect(refreshFeed("missing-feed")).rejects.toThrow('Not subscribed to feed "missing-feed"');
    await expect(refreshFeed("test-feed")).rejects.toThrow(FEED_ERROR_KEYS.offline);

    expect(fetch).not.toHaveBeenCalled();
    expect(localStorage.getItem(FEED_SUBSCRIPTIONS_KEY)).toBe(beforeSubscriptions);
    expect(localStorage.getItem(STORAGE_KEY_PREFIX + "Test Deck")).toBe(beforeDeck);
    expect(getCachedFeed("test-feed")).toEqual(beforeCache);
  });

  it("returns per-feed offline errors without mutating subscriptions, and still unsubscribes locally", async () => {
    mockFetch(VALID_FEED);
    await subscribe("https://example.com/feed.json");
    const beforeSubscriptions = localStorage.getItem(FEED_SUBSCRIPTIONS_KEY);
    const beforeDeck = localStorage.getItem(STORAGE_KEY_PREFIX + "Test Deck");
    const fetch = vi.fn();
    global.fetch = fetch;
    useConnectivityStore.getState().setForcedOffline(true);

    const results = await refreshAllFeeds();

    expect(results.get("test-feed")).toMatchObject({ message: FEED_ERROR_KEYS.offline });
    expect(fetch).not.toHaveBeenCalled();
    expect(localStorage.getItem(FEED_SUBSCRIPTIONS_KEY)).toBe(beforeSubscriptions);
    expect(localStorage.getItem(STORAGE_KEY_PREFIX + "Test Deck")).toBe(beforeDeck);

    await unsubscribe("test-feed");

    expect(listSubscriptions()).toEqual([]);
    expect(localStorage.getItem(STORAGE_KEY_PREFIX + "Test Deck")).toBeNull();
    expect(getCachedFeed("test-feed")).toBeNull();
  });
});

describe("unsubscribe", () => {
  it("removes cached feed, seeded decks, and origins", async () => {
    mockFetch(VALID_FEED);
    await subscribe("https://example.com/feed.json");

    // Verify decks exist
    expect(localStorage.getItem(STORAGE_KEY_PREFIX + "Test Deck")).not.toBeNull();

    await unsubscribe("test-feed");

    // Decks removed
    expect(localStorage.getItem(STORAGE_KEY_PREFIX + "Test Deck")).toBeNull();
    expect(localStorage.getItem(STORAGE_KEY_PREFIX + "Another Deck")).toBeNull();

    // Cache removed
    expect(getCachedFeed("test-feed")).toBeNull();

    // Subscription removed
    expect(listSubscriptions()).toHaveLength(0);

    // Origins removed
    expect(getDeckFeedOrigin("Test Deck")).toBeNull();
  });

  it("clears active deck if it belonged to the unsubscribed feed", async () => {
    mockFetch(VALID_FEED);
    await subscribe("https://example.com/feed.json");
    localStorage.setItem(ACTIVE_DECK_KEY, "Test Deck");

    await unsubscribe("test-feed");

    expect(localStorage.getItem(ACTIVE_DECK_KEY)).toBeNull();
  });
});

describe("refreshFeed", () => {
  it("updates decks with new feed data", async () => {
    mockFetch(VALID_FEED);
    await subscribe("https://example.com/feed.json");

    const updatedFeed = {
      ...VALID_FEED,
      version: 2,
      decks: [
        {
          name: "Test Deck",
          colors: ["R"],
          main: [{ count: 4, name: "Shock" }],
          sideboard: [],
        },
      ],
    };
    mockFetch(updatedFeed);

    await refreshFeed("test-feed");

    // "Test Deck" updated
    const raw = localStorage.getItem(STORAGE_KEY_PREFIX + "Test Deck")!;
    expect(JSON.parse(raw).main[0].name).toBe("Shock");

    // "Another Deck" removed (no longer in feed)
    expect(localStorage.getItem(STORAGE_KEY_PREFIX + "Another Deck")).toBeNull();
    expect(getDeckFeedOrigin("Another Deck")).toBeNull();
  });

  it("throws if not subscribed", async () => {
    await expect(refreshFeed("nonexistent")).rejects.toThrow("Not subscribed");
  });

  it("records error on fetch failure", async () => {
    mockFetch(VALID_FEED);
    await subscribe("https://example.com/feed.json");

    mockFetch({}, false);
    await expect(refreshFeed("test-feed")).rejects.toThrow();

    const subs = listSubscriptions();
    expect(subs[0].error).toBeTruthy();
  });

  it("keeps a subscription added while refreshFeed's fetch is still pending", async () => {
    mockFetch(VALID_FEED);
    await subscribe("https://example.com/feed.json");

    let resolveFetch!: (v: unknown) => void;
    global.fetch = vi.fn().mockImplementation((url: string) => {
      if (url.includes("feed.json") && !url.includes("other")) {
        return new Promise((resolve) => {
          resolveFetch = resolve;
        });
      }
      return Promise.resolve({
        ok: true,
        status: 200,
        statusText: "OK",
        json: () => Promise.resolve(makeMtgGoldfishFeed("other-feed", "Modern")),
      });
    });

    const refreshing = refreshFeed("test-feed");
    await vi.waitFor(() => expect(resolveFetch).toBeDefined());

    await subscribe("https://example.com/other-feed.json");
    expect(listSubscriptions().map((s) => s.sourceId)).toContain("other-feed");

    resolveFetch({ ok: true, status: 200, statusText: "OK", json: () => Promise.resolve(VALID_FEED) });
    await refreshing;

    // Neither subscription was dropped by refreshFeed writing back a snapshot of the
    // subscription list taken before subscribe() committed its own entry.
    expect(listSubscriptions().map((s) => s.sourceId)).toEqual(
      expect.arrayContaining(["test-feed", "other-feed"]),
    );
  });

  it("does not resurrect a subscription unsubscribed while its fetch was pending, and does not publish its decks", async () => {
    mockFetch(VALID_FEED);
    await subscribe("https://example.com/feed.json");

    let resolveFetch!: (v: unknown) => void;
    global.fetch = vi.fn().mockImplementation(
      () =>
        new Promise((resolve) => {
          resolveFetch = resolve;
        }),
    );

    const refreshing = refreshFeed("test-feed");
    await vi.waitFor(() => expect(resolveFetch).toBeDefined());

    await unsubscribe("test-feed");
    expect(localStorage.getItem(STORAGE_KEY_PREFIX + "Test Deck")).toBeNull();

    const updatedFeed = {
      ...VALID_FEED,
      decks: [{ name: "Resurrected Deck", colors: ["R"], main: [{ count: 4, name: "Shock" }], sideboard: [] }],
    };
    resolveFetch({ ok: true, status: 200, statusText: "OK", json: () => Promise.resolve(updatedFeed) });
    await refreshing;

    expect(listSubscriptions().map((s) => s.sourceId)).not.toContain("test-feed");
    expect(localStorage.getItem(STORAGE_KEY_PREFIX + "Resurrected Deck")).toBeNull();
  });

  it("does not resurrect a subscription unsubscribed while its fetch was pending, when the fetch then rejects", async () => {
    mockFetch(VALID_FEED);
    await subscribe("https://example.com/feed.json");

    let rejectFetch!: (e: unknown) => void;
    global.fetch = vi.fn().mockImplementation(
      () =>
        new Promise((_resolve, reject) => {
          rejectFetch = reject;
        }),
    );

    const refreshing = refreshFeed("test-feed").catch((err: unknown) => err);
    await vi.waitFor(() => expect(rejectFetch).toBeDefined());

    await unsubscribe("test-feed");
    rejectFetch(new Error("network down"));
    await refreshing;

    expect(listSubscriptions().map((s) => s.sourceId)).not.toContain("test-feed");
  });
});

describe("cross-tab saved-deck transactions", () => {
  beforeEach(() => {
    installFifoWebLocks();
  });
  afterEach(() => {
    uninstallWebLocks();
  });

  async function heldLock(): Promise<{ release: () => void; holder: Promise<void> }> {
    let release!: () => void;
    const held = new Promise<void>((resolve) => {
      release = resolve;
    });
    const holder = withSavedDeckLibrary(() => held);
    await vi.waitFor(async () => {
      expect((await navigator.locks.query()).held).toHaveLength(1);
    });
    return { release, holder };
  }

  async function pendingLocks(count: number): Promise<void> {
    await vi.waitFor(async () => {
      expect((await navigator.locks.query()).pending).toHaveLength(count);
    });
  }

  it("refreshFeed refused by a busy library does not record a feed error", async () => {
    mockFetch(VALID_FEED);
    await subscribe("https://example.com/feed.json");

    setSavedDeckTxnLockWaitForTests(20);
    const { release, holder } = await heldLock();
    await expect(refreshFeed("test-feed")).rejects.toBeInstanceOf(SavedDeckLibraryBusyError);
    expect(listSubscriptions()[0].error).toBeUndefined();
    setSavedDeckTxnLockWaitForTests(Number.POSITIVE_INFINITY);
    release();
    await holder;
  });

  it("refreshAllFeeds stops at a busy library", async () => {
    mockFetch(VALID_FEED);
    await subscribe("https://example.com/feed.json");
    mockFetch(makeMtgGoldfishFeed("second-feed", "Modern"));
    await subscribe("https://example.com/second-feed.json");

    const fetchSpy = vi.spyOn(global, "fetch");
    fetchSpy.mockClear();
    setSavedDeckTxnLockWaitForTests(20);
    const { release, holder } = await heldLock();
    await expect(refreshAllFeeds()).rejects.toBeInstanceOf(SavedDeckLibraryBusyError);
    // Only the first subscription's fetch (from refreshFeed, before the busy rejection) ran.
    expect(fetchSpy).toHaveBeenCalledTimes(1);
    setSavedDeckTxnLockWaitForTests(Number.POSITIVE_INFINITY);
    release();
    await holder;
  });

  it("initializeFeeds skips a busy library and syncs on its next run", async () => {
    mockFetch(VALID_FEED);
    await subscribe("https://example.com/feed.json");
    localStorage.removeItem(STORAGE_KEY_PREFIX + "Test Deck");
    localStorage.removeItem(STORAGE_KEY_PREFIX + "Another Deck");

    setSavedDeckTxnLockWaitForTests(20);
    const { release, holder } = await heldLock();
    await initializeFeeds({ allowRefresh: false });
    expect(localStorage.getItem(STORAGE_KEY_PREFIX + "Test Deck")).toBeNull();
    setSavedDeckTxnLockWaitForTests(Number.POSITIVE_INFINITY);
    release();
    await holder;

    await initializeFeeds({ allowRefresh: false });
    expect(localStorage.getItem(STORAGE_KEY_PREFIX + "Test Deck")).not.toBeNull();
  });

  function bundledSubs(): FeedSubscription[] {
    return FEED_REGISTRY.filter((source) => source.type === "bundled").map((source) => ({
      sourceId: source.id,
      url: source.url,
      type: source.type,
      subscribedAt: 1,
      lastRefreshedAt: Date.now(),
      lastVersion: 1,
    }));
  }

  it("aborts a cached-only sync without writing the deck when the abort lands while it waits for the saved-deck lock", async () => {
    await setCachedFeed("cached", { ...VALID_FEED, id: "cached" });
    localStorage.setItem(FEED_SUBSCRIPTIONS_KEY, JSON.stringify([{
      sourceId: "cached", url: "https://example.com/cached.json", type: "remote",
      subscribedAt: 1, lastRefreshedAt: Date.now(), lastVersion: 1,
    }]));
    const { release, holder } = await heldLock();
    const controller = new AbortController();
    const initialization = initializeFeeds({ allowRefresh: false, signal: controller.signal });
    await vi.waitFor(async () => expect((await navigator.locks.query()).pending).toHaveLength(1));

    controller.abort();
    release();
    await holder;

    await expect(initialization).rejects.toMatchObject({ name: "AbortError" });
    expect(localStorage.getItem(STORAGE_KEY_PREFIX + "Test Deck")).toBeNull();
  });

  it("aborts a first-run bundled feed fetch without writing the deck or its subscription when the abort lands while it waits for the saved-deck lock", async () => {
    mockFetchByUrl(ALL_BUNDLED_FEEDS);
    const { release, holder } = await heldLock();
    const controller = new AbortController();
    const initialization = initializeFeeds({ signal: controller.signal });
    await vi.waitFor(async () => expect((await navigator.locks.query()).pending).toHaveLength(1));

    controller.abort();
    release();
    await holder;

    await expect(initialization).rejects.toMatchObject({ name: "AbortError" });
    expect(localStorage.getItem(STORAGE_KEY_PREFIX + "Test Deck")).toBeNull();
    expect(listSubscriptions()).toEqual([]);
  });

  it("aborts a fresh cached subscription sync without writing the deck when the abort lands while it waits for the saved-deck lock", async () => {
    const cached = { ...VALID_FEED, id: "fresh-remote" };
    await setCachedFeed("fresh-remote", cached);
    localStorage.setItem(FEED_SUBSCRIPTIONS_KEY, JSON.stringify([
      { sourceId: "fresh-remote", url: "https://example.com/fresh.json", type: "remote",
        subscribedAt: 1, lastRefreshedAt: Date.now(), lastVersion: 1 },
      ...bundledSubs(),
    ]));
    const { release, holder } = await heldLock();
    const controller = new AbortController();
    const initialization = initializeFeeds({ signal: controller.signal });
    await vi.waitFor(async () => expect((await navigator.locks.query()).pending).toHaveLength(1));

    controller.abort();
    release();
    await holder;

    await expect(initialization).rejects.toMatchObject({ name: "AbortError" });
    expect(localStorage.getItem(STORAGE_KEY_PREFIX + "Test Deck")).toBeNull();
  });

  it("aborts a refetched subscription sync without writing the deck when the abort lands while it waits for the saved-deck lock", async () => {
    localStorage.setItem(FEED_SUBSCRIPTIONS_KEY, JSON.stringify([
      { sourceId: "stale-remote", url: "https://example.com/stale.json", type: "remote",
        subscribedAt: 1, lastRefreshedAt: 0, lastVersion: 1 },
      ...bundledSubs(),
    ]));
    mockFetchByUrl({ "stale.json": VALID_FEED });
    const { release, holder } = await heldLock();
    const controller = new AbortController();
    const initialization = initializeFeeds({ signal: controller.signal });
    await vi.waitFor(async () => expect((await navigator.locks.query()).pending).toHaveLength(1));

    controller.abort();
    release();
    await holder;

    await expect(initialization).rejects.toMatchObject({ name: "AbortError" });
    expect(localStorage.getItem(STORAGE_KEY_PREFIX + "Test Deck")).toBeNull();
  });

  it("aborts a cached fallback sync after a failed refetch without writing the deck when the abort lands while it waits for the saved-deck lock", async () => {
    const cached = { ...VALID_FEED, id: "cached-remote" };
    await setCachedFeed("cached-remote", cached);
    localStorage.setItem(FEED_SUBSCRIPTIONS_KEY, JSON.stringify([
      { sourceId: "cached-remote", url: "https://example.com/cached-remote.json", type: "remote",
        subscribedAt: 1, lastRefreshedAt: 0, lastVersion: 1 },
      ...bundledSubs(),
    ]));
    mockFetch({}, false);
    const { release, holder } = await heldLock();
    const controller = new AbortController();
    const initialization = initializeFeeds({ signal: controller.signal });
    await vi.waitFor(async () => expect((await navigator.locks.query()).pending).toHaveLength(1));

    controller.abort();
    release();
    await holder;

    await expect(initialization).rejects.toMatchObject({ name: "AbortError" });
    expect(localStorage.getItem(STORAGE_KEY_PREFIX + "Test Deck")).toBeNull();
  });

  it("skips a feed sync superseded by a profile replacement that lands while it waits for the saved-deck lock", async () => {
    localStorage.setItem(FEED_SUBSCRIPTIONS_KEY, JSON.stringify([
      { sourceId: "stale-remote", url: "https://example.com/stale.json", type: "remote",
        subscribedAt: 1, lastRefreshedAt: 0, lastVersion: 0 },
      ...bundledSubs(),
    ]));
    mockFetchByUrl({
      "stale.json": {
        ...VALID_FEED,
        id: "stale-remote",
        decks: [{ ...VALID_FEED.decks[0], name: "Stale Remote Deck" }],
      },
    });

    let release!: () => void;
    const held = new Promise<void>((resolve) => { release = resolve; });
    const restoredSubs = bundledSubs();
    // Shaped like cloudSyncStore.ts::applyRemote: holds the lock, then overwrites the
    // subscription list and bumps the profile-replacement generation from inside its body.
    const applyHolder = withSavedDeckLibraryOrSkip((txn) => {
      return held.then(() => {
        localStorage.setItem(FEED_SUBSCRIPTIONS_KEY, JSON.stringify(restoredSubs));
        bumpProfileReplacementGeneration(txn);
      });
    }, "run-unguarded");
    await vi.waitFor(async () => expect((await navigator.locks.query()).held).toHaveLength(1));

    const initialization = initializeFeeds();
    await vi.waitFor(async () => expect((await navigator.locks.query()).pending).toHaveLength(1));

    release();
    await applyHolder;

    await expect(initialization).rejects.toMatchObject({ name: "AbortError" });
    expect(localStorage.getItem(STORAGE_KEY_PREFIX + "Stale Remote Deck")).toBeNull();
    const subs = JSON.parse(localStorage.getItem(FEED_SUBSCRIPTIONS_KEY)!) as FeedSubscription[];
    expect(subs.map((s) => s.sourceId)).not.toContain("stale-remote");
  });

  const OLD_CACHED_FEED = {
    id: "stale-remote",
    name: "Stale Remote",
    version: 1,
    updated: "2026-01-01T00:00:00Z",
    decks: [{ name: "Old Deck", colors: ["R"], main: [{ count: 1, name: "Lightning Bolt" }], sideboard: [] }],
  };
  const NEWER_FEED = {
    id: "stale-remote",
    name: "Stale Remote",
    version: 2,
    updated: "2026-03-20T00:00:00Z",
    decks: [{ name: "New Deck", colors: ["U"], main: [{ count: 1, name: "Counterspell" }], sideboard: [] }],
  };

  async function seedRefetch() {
    await setCachedFeed("stale-remote", OLD_CACHED_FEED);
    localStorage.setItem(FEED_SUBSCRIPTIONS_KEY, JSON.stringify([
      { sourceId: "stale-remote", url: "https://example.com/stale.json", type: "remote",
        subscribedAt: 1, lastRefreshedAt: 0, lastVersion: 1 },
      ...bundledSubs(),
    ]));
    mockFetchByUrl({ "stale.json": NEWER_FEED });
  }

  afterEach(() => {
    setSavedDeckTxnLockWaitForTests(Number.POSITIVE_INFINITY);
  });

  it("a first-run bundled feed aborted while it waits for the saved-deck lock publishes neither its cache, decks nor subscription", async () => {
    mockFetchByUrl(ALL_BUNDLED_FEEDS);
    const { release, holder } = await heldLock();
    const controller = new AbortController();
    const initialization = initializeFeeds({ signal: controller.signal });
    await vi.waitFor(async () => expect((await navigator.locks.query()).pending).toHaveLength(1));

    controller.abort();
    release();
    await holder;

    await expect(initialization).rejects.toMatchObject({ name: "AbortError" });
    expect(getCachedFeed("starter-decks")).toBeNull();
    expect(localStorage.getItem(STORAGE_KEY_PREFIX + "Test Deck")).toBeNull();
    expect(listSubscriptions()).toEqual([]);
  });

  it("a refetched subscription aborted while it waits for the saved-deck lock keeps its previous cache and refresh metadata", async () => {
    await seedRefetch();
    const { release, holder } = await heldLock();
    const controller = new AbortController();
    const initialization = initializeFeeds({ signal: controller.signal });
    await vi.waitFor(async () => expect((await navigator.locks.query()).pending).toHaveLength(1));

    controller.abort();
    release();
    await holder;

    await expect(initialization).rejects.toMatchObject({ name: "AbortError" });
    expect(getCachedFeed("stale-remote")).toMatchObject({ version: 1 });
    expect(localStorage.getItem(STORAGE_KEY_PREFIX + "New Deck")).toBeNull();
    const subs = listSubscriptions();
    expect(subs.find((s) => s.sourceId === "stale-remote")?.lastVersion).toBe(1);
  });

  it("a refetched subscription superseded by a profile replacement while it waits keeps its previous cache", async () => {
    await seedRefetch();

    let release!: () => void;
    const held = new Promise<void>((resolve) => { release = resolve; });
    const restoredSubs = bundledSubs();
    // Shaped like the existing profile-replacement test: holds the lock, then overwrites the
    // subscription list and bumps the profile-replacement generation from inside its body.
    const applyHolder = withSavedDeckLibraryOrSkip((txn) => {
      return held.then(() => {
        localStorage.setItem(FEED_SUBSCRIPTIONS_KEY, JSON.stringify(restoredSubs));
        bumpProfileReplacementGeneration(txn);
      });
    }, "run-unguarded");
    await vi.waitFor(async () => expect((await navigator.locks.query()).held).toHaveLength(1));

    const initialization = initializeFeeds();
    await vi.waitFor(async () => expect((await navigator.locks.query()).pending).toHaveLength(1));

    release();
    await applyHolder;

    await expect(initialization).rejects.toMatchObject({ name: "AbortError" });
    expect(getCachedFeed("stale-remote")).toMatchObject({ version: 1 });
    expect(localStorage.getItem(STORAGE_KEY_PREFIX + "New Deck")).toBeNull();
  });

  it("a first-run bundled feed refused by a busy library publishes neither its cache, decks nor subscription", async () => {
    mockFetchByUrl(ALL_BUNDLED_FEEDS);
    setSavedDeckTxnLockWaitForTests(20);
    const { release, holder } = await heldLock();

    await initializeFeeds();

    release();
    await holder;

    expect(getCachedFeed("starter-decks")).toBeNull();
    expect(localStorage.getItem(STORAGE_KEY_PREFIX + "Test Deck")).toBeNull();
    expect(listSubscriptions()).toEqual([]);
  });

  it("a refetched subscription refused by a busy library keeps its previous cache, decks and refresh metadata", async () => {
    await seedRefetch();
    setSavedDeckTxnLockWaitForTests(20);
    const { release, holder } = await heldLock();

    await initializeFeeds();

    release();
    await holder;

    expect(getCachedFeed("stale-remote")).toMatchObject({ version: 1 });
    expect(localStorage.getItem(STORAGE_KEY_PREFIX + "New Deck")).toBeNull();
    const subs = listSubscriptions();
    expect(subs.find((s) => s.sourceId === "stale-remote")?.lastVersion).toBe(1);
  });

  it("publishes a first-run feed's decks and subscription without holding the saved-deck lock until its cache write settles", async () => {
    mockFetchByUrl(ALL_BUNDLED_FEEDS);
    vi.mocked(idbSet).mockClear();
    const persisting = deferred<void>();
    // Defer only the feed-cache write; the barrier's own "generation" write must keep the real
    // implementation.
    vi.mocked(idbSet).mockImplementation((key: unknown, value: unknown) => {
      if (key === "starter-decks") return persisting.promise;
      getIdbDb().set(key as string, value);
      return Promise.resolve();
    });

    const initialization = initializeFeeds();
    await vi.waitFor(() =>
      expect(vi.mocked(idbSet)).toHaveBeenCalledWith("starter-decks", expect.anything(), expect.anything()),
    );

    await expect(withSavedDeckLibrary(() => "next")).resolves.toBe("next");

    expect(localStorage.getItem(STORAGE_KEY_PREFIX + "Test Deck")).not.toBeNull();
    expect(listSubscriptions().map((s) => s.sourceId)).toContain("starter-decks");

    persisting.resolve();
    await initialization;
  });

  it("subscribe refused by a busy library leaves no cached feed or subscription", async () => {
    mockFetch(VALID_FEED);
    setSavedDeckTxnLockWaitForTests(20);
    const { release, holder } = await heldLock();

    await expect(subscribe("https://example.com/feed.json")).rejects.toBeInstanceOf(SavedDeckLibraryBusyError);

    release();
    await holder;

    expect(getCachedFeed("test-feed")).toBeNull();
    expect(listSubscriptions()).toEqual([]);
  });

  it("refreshFeed refused by a busy library keeps the previous cached feed and refresh metadata", async () => {
    await seedRefetch();
    setSavedDeckTxnLockWaitForTests(20);
    const { release, holder } = await heldLock();

    await expect(refreshFeed("stale-remote")).rejects.toBeInstanceOf(SavedDeckLibraryBusyError);

    release();
    await holder;

    expect(getCachedFeed("stale-remote")).toMatchObject({ version: 1 });
    const subs = listSubscriptions();
    expect(subs.find((s) => s.sourceId === "stale-remote")?.lastVersion).toBe(1);
  });

  it("refreshFeed with the library free publishes the refetched feed and its decks", async () => {
    await seedRefetch();

    await refreshFeed("stale-remote");

    expect(getCachedFeed("stale-remote")).toMatchObject({ version: 2 });
    expect(localStorage.getItem(STORAGE_KEY_PREFIX + "New Deck")).not.toBeNull();
  });

  it("subscribe records the new subscription before its cache write to IndexedDB settles", async () => {
    mockFetch(VALID_FEED);
    vi.mocked(idbSet).mockClear();
    const persisting = deferred<void>();
    vi.mocked(idbSet).mockImplementation((key: unknown, value: unknown) => {
      if (key === "test-feed") return persisting.promise;
      getIdbDb().set(key as string, value);
      return Promise.resolve();
    });

    const subscribing = subscribe("https://example.com/feed.json");
    await vi.waitFor(() =>
      expect(vi.mocked(idbSet)).toHaveBeenCalledWith("test-feed", expect.anything(), expect.anything()),
    );

    expect(listSubscriptions().map((s) => s.sourceId)).toContain("test-feed");

    persisting.resolve();
    await subscribing;
  });

  it("refreshFeed updates its refresh metadata before its cache write to IndexedDB settles", async () => {
    await seedRefetch();
    vi.mocked(idbSet).mockClear();
    const persisting = deferred<void>();
    vi.mocked(idbSet).mockImplementation((key: unknown, value: unknown) => {
      if (key === "stale-remote") return persisting.promise;
      getIdbDb().set(key as string, value);
      return Promise.resolve();
    });

    const refreshing = refreshFeed("stale-remote");
    await vi.waitFor(() =>
      expect(vi.mocked(idbSet)).toHaveBeenCalledWith("stale-remote", expect.anything(), expect.anything()),
    );

    expect(listSubscriptions().find((s) => s.sourceId === "stale-remote")?.lastVersion).toBe(2);

    persisting.resolve();
    await refreshing;
  });

  it("does not publish a cached-only allowRefresh:false sync's decks for a feed unsubscribed while the sync is queued behind a busy library", async () => {
    mockFetch(VALID_FEED);
    await subscribe("https://example.com/feed.json");

    const { release, holder } = await heldLock();
    const unsubscribing = unsubscribe("test-feed");
    await pendingLocks(1);

    const initialization = initializeFeeds({ allowRefresh: false });
    await pendingLocks(2);

    release();
    await holder;
    await unsubscribing;
    await initialization;

    expect(localStorage.getItem(STORAGE_KEY_PREFIX + "Test Deck")).toBeNull();
    expect(getDeckFeedOrigin("Test Deck")).toBeNull();
    expect(listSubscriptions().map((s) => s.sourceId)).not.toContain("test-feed");
  });

  it("does not publish a fresh cached remote sync's decks for a feed unsubscribed while the sync is queued behind a busy library", async () => {
    mockFetch(VALID_FEED);
    await subscribe("https://example.com/feed.json");
    const subs = JSON.parse(localStorage.getItem(FEED_SUBSCRIPTIONS_KEY)!) as FeedSubscription[];
    localStorage.setItem(FEED_SUBSCRIPTIONS_KEY, JSON.stringify([...subs, ...bundledSubs()]));
    // The bundled feeds are already-subscribed, so their own refetch below must not resolve to
    // the "Test Deck" / "Another Deck" fixture.
    mockFetchByUrl({
      ...ALL_BUNDLED_FEEDS,
      "starter-decks": { ...STARTER_FEED, decks: [{ ...STARTER_FEED.decks[0], name: "Bundled Starter Deck" }] },
    });

    const { release, holder } = await heldLock();
    const unsubscribing = unsubscribe("test-feed");
    await pendingLocks(1);

    const initialization = initializeFeeds();
    await pendingLocks(2);

    release();
    await holder;
    await unsubscribing;
    await initialization;

    expect(localStorage.getItem(STORAGE_KEY_PREFIX + "Test Deck")).toBeNull();
    expect(getDeckFeedOrigin("Test Deck")).toBeNull();
    expect(listSubscriptions().map((s) => s.sourceId)).not.toContain("test-feed");
  });

  it("does not publish a cached fallback's decks for a feed unsubscribed while its failed-refetch sync is queued behind a busy library", async () => {
    mockFetch(VALID_FEED);
    await subscribe("https://example.com/feed.json");
    const subs = JSON.parse(localStorage.getItem(FEED_SUBSCRIPTIONS_KEY)!) as FeedSubscription[];
    subs[0].lastRefreshedAt = 0;
    localStorage.setItem(FEED_SUBSCRIPTIONS_KEY, JSON.stringify([...subs, ...bundledSubs()]));

    // The bundled feeds are already-subscribed, so their own refetch below must not resolve to
    // the "Test Deck" / "Another Deck" fixture.
    const bundledFeeds: Record<string, unknown> = {
      ...ALL_BUNDLED_FEEDS,
      "starter-decks": { ...STARTER_FEED, decks: [{ ...STARTER_FEED.decks[0], name: "Bundled Starter Deck" }] },
    };
    let rejectFetch!: (e: unknown) => void;
    global.fetch = vi.fn().mockImplementation((url: string) => {
      if (url.includes("feed.json")) {
        return new Promise((_resolve, reject) => {
          rejectFetch = reject;
        });
      }
      const data = Object.entries(bundledFeeds).find(([pattern]) => url.includes(pattern))?.[1];
      return Promise.resolve({ ok: !!data, status: data ? 200 : 404, statusText: data ? "OK" : "Not Found", json: () => Promise.resolve(data ?? {}) });
    });

    const initialization = initializeFeeds();
    await vi.waitFor(() => expect(rejectFetch).toBeDefined());

    const { release, holder } = await heldLock();
    const unsubscribing = unsubscribe("test-feed");
    await pendingLocks(1);

    rejectFetch(new Error("network down"));
    await pendingLocks(2);

    release();
    await holder;
    await unsubscribing;
    await initialization;

    expect(localStorage.getItem(STORAGE_KEY_PREFIX + "Test Deck")).toBeNull();
    expect(getDeckFeedOrigin("Test Deck")).toBeNull();
    expect(listSubscriptions().map((s) => s.sourceId)).not.toContain("test-feed");
  });
});

describe("adoptFeedDeck", () => {
  it("removes feed origin tracking", async () => {
    mockFetch(VALID_FEED);
    await subscribe("https://example.com/feed.json");

    expect(getDeckFeedOrigin("Test Deck")).toBe("test-feed");

    await adoptFeedDeck("Test Deck");

    expect(getDeckFeedOrigin("Test Deck")).toBeNull();
    // Deck data still exists
    expect(localStorage.getItem(STORAGE_KEY_PREFIX + "Test Deck")).not.toBeNull();
  });

  it("copies deck to new name", async () => {
    mockFetch(VALID_FEED);
    await subscribe("https://example.com/feed.json");

    const result = await adoptFeedDeck("Test Deck", "My Copy");

    expect(result).toBe("My Copy");
    expect(localStorage.getItem(STORAGE_KEY_PREFIX + "My Copy")).not.toBeNull();
    expect(getDeckFeedOrigin("My Copy")).toBeNull();
  });
});

describe("getFeedDecksByFeed", () => {
  it("groups deck names by feed ID", async () => {
    mockFetch(VALID_FEED);
    await subscribe("https://example.com/feed.json");

    const result = getFeedDecksByFeed();
    expect(result.get("test-feed")).toEqual(
      expect.arrayContaining(["Test Deck", "Another Deck"]),
    );
  });
});

describe("validateFeed — a deck entry count must be a positive integer", () => {
  const feedWithMainCount = (count: unknown) => ({
    ...VALID_FEED,
    decks: [
      { ...VALID_FEED.decks[0], main: [{ count, name: "Lightning Bolt" }] },
      VALID_FEED.decks[1],
    ],
  });

  it("accepts a positive integer count", () => {
    expect(validateFeed(feedWithMainCount(3))).not.toBeNull();
  });

  it.each([0, -1, 2.5, NaN])(
    "rejects a non-positive / fractional / NaN count from untrusted feed JSON: %s",
    (count) => {
      expect(validateFeed(feedWithMainCount(count))).toBeNull();
    },
  );
});
