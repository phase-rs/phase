// The legacy hook over per-oracle locale shards, with the real Scryfall service:
// readiness and invalidation per oracle, the language latch, and the presentation
// that keeps a surface's last good art while its oracle's shard arrives.
import { act, cleanup, renderHook, waitFor } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import type { SupportedLng } from "../../i18n/resources.ts";
import { localeArtFixtureResponse } from "../../services/__tests__/localeArtFixture.ts";
import { printingsFixtureResponse } from "../../services/__tests__/printingsFixture.ts";
import { WITNESS_DATA, WITNESS_ORACLE, WITNESS_ROWS } from "../../services/__tests__/realPrintingsFixtures.ts";

// Brutal Cathar (shard 1): its real English printing and the real German one.
const CATHAR = "1ed2d8e0-462b-468e-8fd3-1f3c6d99fb8a";
const CATHAR_EN = "0dbac7ce-a6fa-466e-b6ba-173cf2dec98e";
const CATHAR_DE = "345a1cf0-e4de-42a9-9c72-ed16826b9067";
// Eternal Witness (shard 3): its canonical English printing and the real German one.
const WITNESS_EN = "39704000-65d3-4d39-849e-a3b617376bbc";
const WITNESS_DE_ID = "fa99063e-984c-464e-9890-27b600bfe9ec";
// Synthetic localized printings; only the oracle keys must be real, because they pick the shard.
const WITNESS_FR_ID = "f1f1f1f1-2222-4333-8444-555555555555";
const PICKED_DE = "d0d0d0d0-1111-4222-8333-444444444444";

const scryfallUrl = (id: string, size = "normal") =>
  `https://cards.scryfall.io/${size}/front/${id[0]}/${id[1]}/${id}.jpg`;
const entry = (id: string) => ({
  id, faces: [{ small: scryfallUrl(id, "small"), normal: scryfallUrl(id), art_crop: scryfallUrl(id, "art_crop") }],
});
/** Witness's stored English URL: what a card shows with no locale art applied. */
const ENGLISH = WITNESS_DATA.faces[0].normal;
/** An explicitly chosen Witness printing, and its stored English URL. */
const PICKED = WITNESS_ROWS[0].id;
const PICKED_ENGLISH = WITNESS_ROWS[0].faces[0].normal;
const art = (lang: string) => ({
  [WITNESS_ORACLE]: { [WITNESS_EN]: entry(lang === "fr" ? WITNESS_FR_ID : WITNESS_DE_ID), [PICKED]: entry(PICKED_DE) },
  [CATHAR]: { [CATHAR_EN]: entry(CATHAR_DE) },
});
const indexPage = () =>
  new Response("<!doctype html><html></html>", { status: 200, headers: { "Content-Type": "text/html" } });

type Answer = (url: string) => Response | undefined;

/**
 * Serves scryfall-data, Witness's printings and the locale shards; `shards` may answer a shard
 * first, anything else is a 404. Holds only the FIRST request of each `held` URL until
 * `release(url)`: a loaded install warms the language's family, which re-requests read URLs.
 */
function stubFetch(shards: Answer = () => undefined, held: readonly string[] = []) {
  const responders = new Map<string, () => void>();
  const fetchMock = vi.fn(async (input: RequestInfo | URL) => {
    const url = String(input);
    if (url === "/scryfall-data.json") {
      return new Response(JSON.stringify({ [WITNESS_ORACLE]: WITNESS_DATA, "eternal witness": WITNESS_DATA }));
    }
    const printings = printingsFixtureResponse({ [WITNESS_ORACLE]: WITNESS_ROWS }, url);
    if (printings) return printings;
    if (held.includes(url) && !responders.has(url)) {
      await new Promise<void>((resolve) => responders.set(url, resolve));
    }
    return shards(url) ?? localeArtFixtureResponse(art, url) ?? new Response(null, { status: 404 });
  });
  vi.stubGlobal("fetch", fetchMock);
  const calls = () => fetchMock.mock.calls.map(([url]) => String(url));
  return {
    calls,
    count: (url: string) => calls().filter((called) => called === url).length,
    release: (url: string) => act(async () => { responders.get(url)!(); }),
  };
}

/** Sets the UI language, then imports the hook and the service the tests drive. */
async function load(language: SupportedLng) {
  const { usePreferencesStore } = await import("../../stores/preferencesStore.ts");
  const setLanguage = (lng: SupportedLng) => usePreferencesStore.getState().setLanguage(lng);
  setLanguage(language);
  const { useCardImage } = await import("../useCardImage.ts");
  const service = await import("../../services/scryfall.ts");
  return { useCardImage, service, setLanguage };
}

const flush = () => act(async () => {
  for (let i = 0; i < 10; i += 1) await new Promise((resolve) => setTimeout(resolve, 0));
});

beforeEach(() => {
  vi.resetModules();
  vi.restoreAllMocks();
  vi.doUnmock("../../services/scryfall.ts");
  vi.doMock("../../services/visualPacks/repository.ts", () => ({
    visualPackRepository: {
      currentRevision: () => "0",
      subscribe: () => () => {},
      resolve: vi.fn(async ({ remote }: { remote: { src: string } }) => ({
        revision: "0",
        sources: [{ kind: "remote" as const, src: remote.src }, { kind: "fallback" as const, src: null }],
      })),
    },
  }));
});

afterEach(async () => {
  vi.unstubAllGlobals();
  cleanup();
  const { usePreferencesStore } = await import("../../stores/preferencesStore.ts");
  usePreferencesStore.getState().setLanguage("en");
});

describe("useCardImage over per-oracle locale shards", () => {
  it("resolves a non-English card already localized, from one shard read, and never blanks after", async () => {
    const { calls } = stubFetch();
    const { useCardImage, service } = await load("de");
    const seen: Array<string | null> = [];
    const { result } = renderHook(() => {
      const image = useCardImage("Eternal Witness", { oracleId: WITNESS_ORACLE });
      seen.push(image.src);
      return image;
    });

    await waitFor(() => expect(result.current.src).toBe(scryfallUrl(WITNESS_DE_ID)));
    await flush();
    expect(result.current.src).toBe(scryfallUrl(WITNESS_DE_ID));
    expect(seen).not.toContain(ENGLISH);
    const first = seen.findIndex((src) => src !== null);
    expect(seen[first]).toBe(scryfallUrl(WITNESS_DE_ID));
    expect(seen.slice(first)).not.toContain(null);
    expect(calls()).toContain(service.localeArtShardUrl("de", "3"));
  });

  it("resolves the same card in English with the stored URL (reach guard)", async () => {
    stubFetch();
    const { useCardImage } = await load("en");
    const { result } = renderHook(() => useCardImage("Eternal Witness", { oracleId: WITNESS_ORACLE }));
    await waitFor(() => expect(result.current.src).toBe(ENGLISH));
  });

  it("re-renders only the tiles of the oracle whose shard arrived; an unresolved card never broadcasts", async () => {
    const { useCardImage, service } = await load("de");
    const de3 = service.localeArtShardUrl("de", "3")!;
    const de1 = service.localeArtShardUrl("de", "1")!;
    const { release } = stubFetch(undefined, [de3, de1]);
    const renders = { witness: 0, cathar: 0, unknown: 0 };
    const witness = renderHook(() => {
      renders.witness += 1;
      return useCardImage("Eternal Witness", { oracleId: WITNESS_ORACLE });
    });
    // No scryfall-data entry, so its funnel errors; its shard read is still held.
    renderHook(() => {
      renders.cathar += 1;
      return useCardImage("Brutal Cathar", { oracleId: CATHAR });
    });
    // No oracle: its load moves the latch but must dispatch nothing.
    renderHook(() => {
      renders.unknown += 1;
      return useCardImage("Unknown Card");
    });
    await flush();
    const catharBefore = renders.cathar;

    await release(de3);
    await waitFor(() => expect(witness.result.current.src).toBe(scryfallUrl(WITNESS_DE_ID)));
    await flush();
    expect(renders.cathar).toBe(catharBefore);

    // Positive: Cathar's own shard re-renders Cathar.
    await release(de1);
    await flush();
    expect(renders.cathar).toBeGreaterThan(catharBefore);
  });

  it("an unresolved card that moves the language latch re-renders no other tile", async () => {
    const { useCardImage, service } = await load("de");
    const de1 = service.localeArtShardUrl("de", "1")!;
    stubFetch(undefined, [de1]);
    const renders = { cathar: 0 };
    renderHook(() => {
      renders.cathar += 1;
      return useCardImage("Brutal Cathar", { oracleId: CATHAR });
    });
    await flush();
    // Cathar's shard read is held; the "" oracle has no shard and is unready under "de".
    await service.loadLocaleArt("en", "");
    expect(service.isLocaleArtReady("de", "")).toBe(false);
    const catharBefore = renders.cathar;

    // No oracle: this tile's load is the one that moves the latch, and it must dispatch nothing.
    renderHook(() => useCardImage("Unknown Card"));
    await flush();
    // Reach guard: the unresolved card's load ran and made "" ready, so its dispatch guard was reached.
    expect(service.isLocaleArtReady("de", "")).toBe(true);
    expect(renders.cathar).toBe(catharBefore);
  });

  it("does not spin on a failed shard, and the card's next request asks again", async () => {
    let status = 503;
    const { useCardImage, service } = await load("de");
    const de3 = service.localeArtShardUrl("de", "3")!;
    const { count } = stubFetch((url) => (url === de3 && status !== 200 ? new Response(null, { status }) : undefined));
    const { result, rerender } = renderHook(
      ({ size }) => useCardImage("Eternal Witness", { oracleId: WITNESS_ORACLE, size }),
      { initialProps: { size: "normal" as "normal" | "small" } },
    );
    await waitFor(() => expect(result.current.src).toBe(ENGLISH));
    const n = count(de3);
    expect(n).toBeGreaterThan(0);
    for (let i = 0; i < 5; i += 1) await flush();
    expect(count(de3)).toBe(n);

    status = 200;
    rerender({ size: "small" });
    await waitFor(() => expect(result.current.src).toBe(scryfallUrl(WITNESS_DE_ID, "small")));
    expect(count(de3)).toBeGreaterThan(n);
  });

  it("remembers a shard the server does not serve for the tab", async () => {
    const { useCardImage, service } = await load("de");
    const de3 = service.localeArtShardUrl("de", "3")!;
    const { count } = stubFetch((url) => (url === de3 ? new Response(null, { status: 404 }) : undefined));
    const { result, rerender } = renderHook(
      ({ size }) => useCardImage("Eternal Witness", { oracleId: WITNESS_ORACLE, size }),
      { initialProps: { size: "normal" as "normal" | "small" } },
    );
    await waitFor(() => expect(result.current.src).toBe(ENGLISH));
    rerender({ size: "small" });
    await flush();
    expect(count(de3)).toBe(1);
  });

  it("keeps German art after de → fr → de while both reads are in flight", async () => {
    const { useCardImage, service, setLanguage } = await load("de");
    const de3 = service.localeArtShardUrl("de", "3")!;
    const fr3 = service.localeArtShardUrl("fr", "3")!;
    const { count, release } = stubFetch(undefined, [de3, fr3]);
    const seen: Array<string | null> = [];
    const { result } = renderHook(() => {
      const image = useCardImage("Eternal Witness", { oracleId: WITNESS_ORACLE });
      seen.push(image.src);
      return image;
    });
    await waitFor(() => expect(count(de3)).toBe(1));
    act(() => setLanguage("fr"));
    // French art is in the fixture and its shard is requested, so French could render.
    await waitFor(() => expect(count(fr3)).toBe(1));
    act(() => setLanguage("de"));
    await flush();
    const mark = seen.length;

    await release(fr3);
    await flush();
    await release(de3);
    await flush();
    await waitFor(() => expect(result.current.src).toBe(scryfallUrl(WITNESS_DE_ID)));
    await flush();
    expect(result.current.src).toBe(scryfallUrl(WITNESS_DE_ID));
    expect(seen.slice(mark)).not.toContain(scryfallUrl(WITNESS_FR_ID));
  });

  it("keeps an explicit printing's last art while its oracle's shard arrives (no null)", async () => {
    const { useCardImage, service } = await load("de");
    const de3 = service.localeArtShardUrl("de", "3")!;
    const { release } = stubFetch(undefined, [de3]);
    const seen: Array<string | null> = [];
    const { result } = renderHook(() => {
      const image = useCardImage("Eternal Witness", { oracleId: WITNESS_ORACLE, scryfallId: PICKED });
      seen.push(image.src);
      return image;
    });
    // The synchronous funnel resolves English while the shard is pending.
    await waitFor(() => expect(result.current.src).toBe(PICKED_ENGLISH));

    await release(de3);
    await waitFor(() => expect(result.current.src).toBe(scryfallUrl(PICKED_DE)));
    await flush();
    const first = seen.findIndex((src) => src !== null);
    expect(seen[first]).toBe(PICKED_ENGLISH);
    expect(seen.slice(first)).not.toContain(null);
  });

  it("reads no shard for a UI language without published art (de → pl), shows English, and settles", async () => {
    // A host that answers every unknown path with its index page.
    const { calls } = stubFetch((url) => (url.includes(".pl.") ? indexPage() : undefined));
    const { useCardImage, service, setLanguage } = await load("de");
    const { result } = renderHook(() => useCardImage("Eternal Witness", { oracleId: WITNESS_ORACLE }));
    // Reach guard: the hook reaches shards in this harness.
    await waitFor(() => expect(result.current.src).toBe(scryfallUrl(WITNESS_DE_ID)));

    act(() => setLanguage("pl"));
    await waitFor(() => expect(result.current.src).toBe(ENGLISH));
    await flush();
    const shardCalls = () => calls().filter((url) => url.includes(".shard-"));
    const n = shardCalls().length;
    await flush();
    await flush();
    expect(shardCalls()).toHaveLength(n);
    expect(shardCalls().filter((url) => url.includes(".pl."))).toEqual([]);
    expect(service.isLocaleArtReady("pl", WITNESS_ORACLE)).toBe(true);
    expect(result.current.src).toBe(ENGLISH);
  });
});
