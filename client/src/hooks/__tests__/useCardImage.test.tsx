import { act, renderHook, waitFor } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import { printingsFixtureFetch } from "../../services/__tests__/printingsFixture.ts";
import { WITNESS_DATA, WITNESS_ORACLE, WITNESS_ROWS } from "../../services/__tests__/realPrintingsFixtures.ts";
import { objectImageProps } from "../../services/cardImageLookup.ts";
import type { ArtChainEntry } from "../../stores/preferencesStore.ts";
import { buildGameObjectWithCoreTypes } from "../../test/factories/gameObjectFactory.ts";

function jsonResponse(data: unknown): Response {
  return new Response(JSON.stringify(data), {
    status: 200,
    headers: { "Content-Type": "application/json" },
  });
}

const calledUrls = (fetchMock: { mock: { calls: unknown[][] } }) =>
  fetchMock.mock.calls.map(([url]) => String(url));

/**
 * Serves Eternal Witness's real printing rows (`WITNESS_ROWS`) as the full
 * catalog and as its shard, and its scryfall-data entry, with no visual pack
 * installed. Returns the fetch mock.
 */
function stubWitnessPrintings() {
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
  const fetchMock = vi.fn(printingsFixtureFetch({ [WITNESS_ORACLE]: WITNESS_ROWS }, (url) =>
    url === "/scryfall-data.json" ? jsonResponse({ "eternal witness": WITNESS_DATA }) : jsonResponse({})));
  vi.stubGlobal("fetch", fetchMock);
  return fetchMock;
}

/** The card's printings shard was read, and the full catalog never was. */
function expectShardOnly(fetchMock: { mock: { calls: unknown[][] } }) {
  expect(calledUrls(fetchMock)).toContain("/scryfall-printings-shard-3.json");
  expect(calledUrls(fetchMock)).not.toContain("/scryfall-printings.json");
}

function installedSources(src: string) {
  return [{
    kind: "installed" as const,
    src,
    assetKey: "asset:v1:canonical_card:QQ",
    packId: "deck_library",
    catalogRoot: "a".repeat(64),
  }, { kind: "fallback" as const, src: null }];
}

function mockNoRemoteScryfall(
  resolveFaceIndexSync: (...args: unknown[]) => number | null = () => null,
  isCardImageRotatedSync: (...args: unknown[]) => boolean = () => false,
  isCardImageFlipLayoutSync: (...args: unknown[]) => boolean = () => false,
) {
  const remoteWork = vi.fn(() => Promise.reject(new Error("remote work must stay idle")));
  vi.doMock("../../services/scryfall.ts", () => ({
    deriveImageUrl: (url: string) => url,
    fetchCardImageAsset: remoteWork,
    fetchCardImageAssetByOracleId: remoteWork,
    fetchTokenImageAssetByRef: remoteWork,
    fetchTokenImageUrl: remoteWork,
    findPrintingById: vi.fn(),
    getCardPrintings: remoteWork,
    getCardPrintingsIfKnown: remoteWork,
    imageUrlSize: vi.fn(() => null),
    isCardImageFlipLayoutSync,
    isCardImageRotatedSync,
    isLocaleArtReady: vi.fn(() => true),
    loadLocaleArt: remoteWork,
    loadScryfallData: vi.fn().mockResolvedValue(null),
    resolveFaceIndexSync,
    resolveOracleIdSync: vi.fn(() => null),
    resolvePrintingImageUrl: vi.fn(),
  }));
  return remoteWork;
}

// The hook's lookup loads the visual pack backend on first use. After
// resetModules that is a cold import, which on a busy machine outlasts
// waitFor's second.
async function loadPictureBackend() {
  const { loadVisualPackBackend } = await import("../../services/platform.ts");
  await loadVisualPackBackend();
}

describe("useCardImage", () => {
  beforeEach(() => {
    vi.resetModules();
    vi.restoreAllMocks();
    vi.doUnmock("../../services/scryfall.ts");
    vi.doUnmock("../../services/visualPacks/repository.ts");
  });

  afterEach(() => {
    vi.unstubAllGlobals();
  });

  it("bounds presentation cache entries while retaining recently used values", async () => {
    const { BoundedCache } = await import("../useCardImage");
    const cache = new BoundedCache<string, string>(2);

    cache.set("first", "first value");
    cache.set("second", "second value");
    expect(cache.get("first")).toBe("first value");
    cache.set("third", "third value");

    expect(cache.get("second")).toBeUndefined();
    expect(cache.get("first")).toBe("first value");
    expect(cache.get("third")).toBe("third value");
  });

  it("hydrates an identical warmed request with its source on the first render", async () => {
    mockNoRemoteScryfall();
    vi.doMock("../../services/visualPacks/repository.ts", () => ({
      visualPackRepository: {
        currentRevision: () => "0",
        subscribe: () => () => {},
        resolve: vi.fn().mockResolvedValue({ revision: "0", sources: installedSources("/warm-card.jpg") }),
      },
    }));

    const { useCardImage } = await import("../useCardImage");
    const warmed = renderHook(() => useCardImage("Warm Card"));
    await waitFor(() => expect(warmed.result.current.src).toBe("/warm-card.jpg"));
    warmed.unmount();

    const { result } = renderHook(() => useCardImage("Warm Card"));
    expect(result.current.src).toBe("/warm-card.jpg");
  });

  it("shares the current source-art presentation after invalidation", async () => {
    const sourceImage = "https://img.example/source.jpg";
    const getCardPrintings = vi.fn().mockResolvedValue([{
      id: "source-printing",
      set: "tst",
      collector_number: "1",
      faces: [{ normal: sourceImage }],
    }]);
    vi.doMock("../../services/scryfall.ts", () => ({
      deriveImageUrl: (url: string) => url,
      fetchCardImageAsset: vi.fn(),
      fetchCardImageAssetByOracleId: vi.fn().mockResolvedValue({
        src: "https://img.example/default.jpg",
        isRotated: false,
        semantic: { oracleId: "oracle-shared", faceIndex: 0, alias: "shared card" },
      }),
      fetchTokenImageAssetByRef: vi.fn(),
      fetchTokenImageUrl: vi.fn(),
      findPrintingById: vi.fn(),
      getCardPrintings,
      getCardPrintingsIfKnown: getCardPrintings,
      imageUrlSize: vi.fn(() => null),
      isCardImageFlipLayoutSync: vi.fn(() => false),
      isCardImageRotatedSync: vi.fn(() => false),
      isLocaleArtReady: vi.fn(() => true),
      loadLocaleArt: vi.fn(),
      loadScryfallData: vi.fn().mockResolvedValue(null),
      resolveFaceIndexSync: vi.fn(() => null),
      resolveOracleIdSync: vi.fn(() => null),
      resolvePrintingImageUrl: vi.fn((printing) => printing.faces[0].normal),
    }));
    vi.doMock("../../services/visualPacks/repository.ts", () => ({
      visualPackRepository: {
        currentRevision: () => "0",
        subscribe: () => () => {},
        resolve: vi.fn(async ({ allowRemote, remote }: { allowRemote: boolean; remote?: { src: string } }) => ({
          revision: "0",
          sources: allowRemote
            ? [{ kind: "remote" as const, src: remote!.src }, { kind: "fallback" as const, src: null }]
            : [{ kind: "fallback" as const, src: null }],
        })),
      },
    }));

    const { useCardImage } = await import("../useCardImage");
    const options = {
      oracleId: "oracle-shared",
      sourcePrinting: { setCode: "TST", collectorNumber: "1" },
    };
    const warmed = renderHook(() => useCardImage("Shared Card", options));
    await waitFor(() => expect(warmed.result.current.src).toBe(sourceImage));

    const sibling = renderHook(() => useCardImage("Shared Card", options));
    expect(sibling.result.current.src).toBe(sourceImage);
    expect(getCardPrintings).toHaveBeenCalled();
  });

  it("keeps a matching presentation visible across refresh, but removes a failed seed before fresh sources resolve", async () => {
    let resolvePrintings: ((printings: Array<{
      id: string;
      faces: Array<{ normal: string }>;
    }>) => void) | undefined;
    let resolveFreshSources: ((result: {
      revision: string;
      sources: Array<{ kind: "remote"; src: string } | { kind: "fallback"; src: null }>;
    }) => void) | undefined;
    let remoteResolutionCount = 0;
    const getCardPrintings = vi.fn(() => new Promise<Array<{
      id: string;
      faces: Array<{ normal: string }>;
    }>>((resolve) => {
      resolvePrintings = resolve;
    }));
    vi.doMock("../../services/scryfall.ts", () => ({
      deriveImageUrl: (url: string) => url,
      fetchCardImageAsset: vi.fn(),
      fetchCardImageAssetByOracleId: vi.fn().mockResolvedValue({
        src: "seed.jpg",
        isRotated: false,
        semantic: { oracleId: "oracle-seed", faceIndex: 0, alias: "seed card" },
      }),
      fetchTokenImageAssetByRef: vi.fn(),
      fetchTokenImageUrl: vi.fn(),
      findPrintingById: vi.fn(),
      getCardPrintings,
      getCardPrintingsIfKnown: getCardPrintings,
      imageUrlSize: vi.fn(() => null),
      isCardImageFlipLayoutSync: vi.fn(() => false),
      isCardImageRotatedSync: vi.fn(() => false),
      isLocaleArtReady: vi.fn(() => true),
      loadLocaleArt: vi.fn(),
      loadScryfallData: vi.fn().mockResolvedValue(null),
      resolveFaceIndexSync: vi.fn(() => null),
      resolveOracleIdSync: vi.fn(() => null),
      resolvePrintingImageUrl: vi.fn((printing) => printing.faces[0].normal),
    }));
    vi.doMock("../../services/visualPacks/repository.ts", () => ({
      visualPackRepository: {
        currentRevision: () => "0",
        subscribe: () => () => {},
        resolve: vi.fn(({ allowRemote }: { allowRemote: boolean }) => {
          if (!allowRemote) {
            return Promise.resolve({
              revision: "0",
              sources: [{ kind: "fallback" as const, src: null }],
            });
          }
          remoteResolutionCount += 1;
          if (remoteResolutionCount === 1) {
            return Promise.resolve({
              revision: "0",
              sources: [
                { kind: "remote" as const, src: "seed.jpg" },
                { kind: "fallback" as const, src: null },
              ],
            });
          }
          return new Promise((resolve) => {
            resolveFreshSources = resolve;
          });
        }),
      },
    }));

    const { useCardImage } = await import("../useCardImage.ts");
    const options = {
      oracleId: "oracle-seed",
      faceName: "Seed Card",
      scryfallId: "printing-seed",
    };
    const warmed = renderHook(() => useCardImage("Seed Card", options));
    await waitFor(() => expect(warmed.result.current.src).toBe("seed.jpg"));

    await act(async () => resolvePrintings?.([{
      id: "printing-seed",
      faces: [{ normal: "fresh.jpg" }],
    }]));
    await waitFor(() => expect(remoteResolutionCount).toBe(2));
    expect(warmed.result.current.src).toBe("seed.jpg");
    expect(warmed.result.current.isLoading).toBe(true);

    warmed.unmount();
    const refreshed = renderHook(() => useCardImage("Seed Card", options));
    expect(refreshed.result.current.src).toBe("seed.jpg");
    expect(refreshed.result.current.isLoading).toBe(true);
    await waitFor(() => expect(remoteResolutionCount).toBe(3));

    act(() => refreshed.result.current.advanceFailedSource?.("seed.jpg"));
    expect(refreshed.result.current.src).toBeNull();
    expect(refreshed.result.current.isLoading).toBe(true);

    await act(async () => resolveFreshSources?.({
      revision: "0",
      sources: [
        { kind: "remote", src: "seed.jpg" },
        { kind: "remote", src: "successor.jpg" },
        { kind: "fallback", src: null },
      ],
    }));
    await waitFor(() => expect(refreshed.result.current.src).toBe("successor.jpg"));
  });

  it("does not reuse a warmed presentation for a different face request", async () => {
    mockNoRemoteScryfall();
    const resolve = vi.fn()
      .mockResolvedValueOnce({ revision: "0", sources: installedSources("/front-card.jpg") })
      .mockResolvedValueOnce({ revision: "0", sources: installedSources("/back-card.jpg") });
    vi.doMock("../../services/visualPacks/repository.ts", () => ({
      visualPackRepository: {
        currentRevision: () => "0",
        subscribe: () => () => {},
        resolve,
      },
    }));

    const { useCardImage } = await import("../useCardImage");
    const { result, rerender } = renderHook(
      ({ faceIndex }: { faceIndex: number }) => useCardImage("Two Faces", { faceIndex }),
      { initialProps: { faceIndex: 0 } },
    );
    await waitFor(() => expect(result.current.src).toBe("/front-card.jpg"));

    rerender({ faceIndex: 1 });
    expect(result.current.src).toBeNull();
    await waitFor(() => expect(result.current.src).toBe("/back-card.jpg"));
  });

  it("retains_failed_sources_when_hydrating_a_warmed_fallback_presentation", async () => {
    mockNoRemoteScryfall();
    const resolve = vi.fn().mockResolvedValue({
      revision: "0",
      sources: [
        ...installedSources("/failed-primary.jpg").slice(0, 1),
        ...installedSources("/fallback-card.jpg").slice(0, 1),
        { kind: "fallback" as const, src: null },
      ],
    });
    vi.doMock("../../services/visualPacks/repository.ts", () => ({
      visualPackRepository: {
        currentRevision: () => "0",
        subscribe: () => () => {},
        resolve,
      },
    }));

    const { useCardImage } = await import("../useCardImage");
    const warmed = renderHook(() => useCardImage("Fallback Card"));
    await waitFor(() => expect(warmed.result.current.src).toBe("/failed-primary.jpg"));
    act(() => warmed.result.current.advanceFailedSource?.("/failed-primary.jpg"));
    expect(warmed.result.current.src).toBe("/fallback-card.jpg");
    warmed.unmount();

    const { result } = renderHook(() => useCardImage("Fallback Card"));
    expect(result.current.src).toBe("/fallback-card.jpg");
    await waitFor(() => expect(resolve).toHaveBeenCalledTimes(2));
    await waitFor(() => expect(result.current.src).toBe("/fallback-card.jpg"));
  });

  it("uses imported source printing art by default when no art chain is configured", async () => {
    const fetchMock = stubWitnessPrintings();

    const { usePreferencesStore } = await import("../../stores/preferencesStore");
    usePreferencesStore.getState().setArtChain([]);
    usePreferencesStore.getState().clearAllArtOverrides();

    const { useCardImage } = await import("../useCardImage");
    const { result } = renderHook(() =>
      useCardImage("Eternal Witness", {
        sourcePrinting: { setCode: "SLD", collectorNumber: "1522" },
      })
    );

    await waitFor(() => {
      expect(result.current.src).toBe(WITNESS_ROWS[2].faces[0].normal);
    });
    expectShardOnly(fetchMock);
  });

  it("marks split-layout card images as rotated", async () => {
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
    vi.stubGlobal("fetch", vi.fn((url: string) => {
      if (url === "/scryfall-data.json") {
        return Promise.resolve(jsonResponse({
          "walk-in closet": {
            oracle_id: "oracle-room",
            face_names: ["walk-in closet", "forgotten cellar"],
            faces: [
              { normal: "https://img.example/room.jpg", art_crop: "https://img.example/room-art.jpg" },
              { normal: "https://img.example/room.jpg", art_crop: "https://img.example/room-art.jpg" },
            ],
            layout: "split",
            name: "Walk-In Closet // Forgotten Cellar",
            mana_cost: "{2}{G} // {3}{G}{G}",
            cmc: 8,
            type_line: "Enchantment — Room // Enchantment — Room",
            colors: ["G"],
            color_identity: ["G"],
            keywords: [],
          },
        }));
      }
      return Promise.resolve(jsonResponse({}));
    }));

    const { useCardImage } = await import("../useCardImage");
    const { result } = renderHook(() => useCardImage("Walk-In Closet", { size: "normal" }));

    await waitFor(() => {
      expect(result.current.src).toBe("https://img.example/room.jpg");
    });
    expect(result.current.isRotated).toBe(true);
  });

  it("falls back to token search when exact token image metadata is unusable", async () => {
    const fetchTokenImageAssetByRef = vi.fn().mockRejectedValue(new Error("missing image"));
    const fetchTokenImageUrl = vi.fn().mockResolvedValue("https://img.example/food.jpg");
    vi.doMock("../../services/scryfall.ts", () => ({
      deriveImageUrl: (url: string) => url,
      fetchCardImageAsset: vi.fn(),
      fetchCardImageAssetByOracleId: vi.fn(),
      fetchCardImageByOracleId: vi.fn(),
      fetchCardImageUrl: vi.fn(),
      fetchTokenImageAssetByRef,
      fetchTokenImageUrl,
      findPrintingById: vi.fn(),
      getCardPrintings: vi.fn().mockResolvedValue([]),
      getCardPrintingsIfKnown: vi.fn().mockResolvedValue([]),
      imageUrlSize: vi.fn().mockReturnValue(null),
      isCardImageFlipLayoutSync: vi.fn().mockReturnValue(false),
      isCardImageRotatedSync: vi.fn().mockReturnValue(false),
      // Report the art locale as already resolved so the hook's background
      // loader short-circuits — this test is about token fallback, not
      // localization.
      isLocaleArtReady: vi.fn().mockReturnValue(true),
      loadLocaleArt: vi.fn().mockResolvedValue(new Map()),
      loadScryfallData: vi.fn().mockResolvedValue(null),
      resolveFaceIndexSync: vi.fn().mockReturnValue(null),
      resolveOracleIdSync: vi.fn().mockReturnValue(null),
      resolvePrintingImageUrl: vi.fn(),
    }));

    const { useCardImage } = await import("../useCardImage");
    await loadPictureBackend();
    const { result } = renderHook(() =>
      useCardImage("Food", {
        isToken: true,
        tokenImageRef: {
          scryfall_id: "food-token-id",
          scryfall_oracle_id: "food-oracle-id",
          preset_id: "food-preset-id",
        },
      }),
    );

    await waitFor(() => {
      expect(result.current.src).toBe("https://img.example/food.jpg");
    });
    expect(fetchTokenImageUrl).toHaveBeenCalledWith("Food", "normal", {
      colors: undefined,
      hasAbilities: undefined,
      power: null,
      subtypes: undefined,
      toughness: null,
    });
  });

  it("never returns the previous card's image after a rapid request change", async () => {
    type TestAsset = {
      src: string;
      isRotated: boolean;
      source: { kind: "remote"; src: string };
      semantic: { faceIndex: number };
    };
    let resolveFirst: ((asset: TestAsset) => void) | undefined;
    let resolveSecond: ((asset: TestAsset) => void) | undefined;
    const fetchCardImageAsset = vi.fn((name: string) =>
      new Promise<TestAsset>((resolve) => {
        if (name === "First Card") resolveFirst = resolve;
        else resolveSecond = resolve;
      })
    );
    vi.doMock("../../services/scryfall.ts", () => ({
      deriveImageUrl: (url: string) => url,
      fetchCardImageAsset,
      fetchCardImageAssetByOracleId: vi.fn(),
      fetchTokenImageAssetByRef: vi.fn(),
      fetchTokenImageUrl: vi.fn(),
      findPrintingById: vi.fn(),
      getCardPrintings: vi.fn().mockResolvedValue([]),
      getCardPrintingsIfKnown: vi.fn().mockResolvedValue([]),
      imageUrlSize: vi.fn().mockReturnValue(null),
      isCardImageFlipLayoutSync: vi.fn().mockReturnValue(false),
      isCardImageRotatedSync: vi.fn().mockReturnValue(false),
      // See the note on the token-fallback mock above: the art locale is
      // reported ready so the background loader never runs here.
      isLocaleArtReady: vi.fn().mockReturnValue(true),
      loadLocaleArt: vi.fn().mockResolvedValue(new Map()),
      loadScryfallData: vi.fn().mockResolvedValue(null),
      pickOldestPrinting: vi.fn(),
      resolveFaceIndexSync: vi.fn().mockReturnValue(null),
      resolveOracleIdSync: vi.fn().mockReturnValue(null),
      resolvePrintingImageUrl: vi.fn(),
    }));

    const { useCardImage } = await import("../useCardImage");
    await loadPictureBackend();
    const { result, rerender } = renderHook(
      ({ name }) => useCardImage(name),
      { initialProps: { name: "First Card" } },
    );

    await waitFor(() => expect(fetchCardImageAsset).toHaveBeenCalledWith("First Card", 0, "normal"));
    await act(async () => {
      resolveFirst?.({
        src: "first.png",
        isRotated: false,
        source: { kind: "remote", src: "first.png" },
        semantic: { faceIndex: 0 },
      });
    });
    expect(result.current.src).toBe("first.png");

    rerender({ name: "Second Card" });
    expect(result.current.src).toBeNull();
    expect(result.current.isLoading).toBe(true);

    await waitFor(() => expect(fetchCardImageAsset).toHaveBeenCalledWith("Second Card", 0, "normal"));
    await act(async () => {
      resolveSecond?.({
        src: "second.png",
        isRotated: false,
        source: { kind: "remote", src: "second.png" },
        semantic: { faceIndex: 0 },
      });
    });
    expect(result.current.src).toBe("second.png");
  });
  it("resolves a face-down marker from tokenImageRef alone — no name, no oracle id (#7549)", async () => {
    // The #7535 marker request shape: cardName "" and only the ref naming the
    // printing. The hook must NOT short-circuit on the empty name — that
    // short-circuit is exactly what kept the merged marker feature from ever
    // loading in the live client (the component tests stubbed this hook, so
    // only a REAL-hook regression can hold the line).
    vi.stubGlobal("fetch", vi.fn((url: string) => {
      if (url === "/scryfall-token-images.json") {
        return Promise.resolve(jsonResponse({
          "oracle:8f92f8d7-ec89-426f-86dc-fbc259eb5559:morph": {
            scryfall_id: "morph-token-dtk",
            oracle_id: "8f92f8d7-ec89-426f-86dc-fbc259eb5559",
            face_names: ["morph"],
            faces: [{ normal: "https://img.example/morph.jpg", art_crop: "https://img.example/morph-art.jpg" }],
            name: "Morph",
            layout: "token",
          },
        }));
      }
      return Promise.resolve(jsonResponse({}));
    }));

    const { useCardImage } = await import("../useCardImage");
    await loadPictureBackend();
    const { result } = renderHook(() =>
      useCardImage("", {
        size: "normal",
        isToken: true,
        tokenImageRef: {
          scryfall_id: "",
          scryfall_oracle_id: "8f92f8d7-ec89-426f-86dc-fbc259eb5559",
          face_name: "morph",
          preset_id: "face-down-morph",
        },
      }),
    );

    await waitFor(() => expect(result.current.src).toBe("https://img.example/morph.jpg"));
  });

  it("shows TTMC #20 through real graveyard image props after the restore ref recovery (#10861 R4-F1)", async () => {
    // Its corrected-ref input below is the first-viewer-snapshot shape the
    // engine production-path test
    // `production_restore_repairs_revealed_smackdown_ref_for_first_viewer_snapshot`
    // pins (save -> deferred-rehydration restore -> `filter_state_for_viewer`),
    // so the restore-to-snapshot-to-pixels seam is covered end to end.
    // A pre-PR save pins Smackdown's ORIGINAL typo'd printing id
    // (`...b2fb-444-...`, `444` for `4a44`); the restore repair replaces
    // the whole ref through the stored preset identity, so the projected
    // graveyard object below carries the CORRECTED ref — the shape the
    // engine restore test pins. The object carries no abilities,
    // keywords, or rules text (the Event effect dispatches separately),
    // so the ordinary graveyard props built by objectImageProps (the
    // exact call GraveyardPile.TopCard makes) carry hasAbilities:false.
    // Both sidecars are production-shaped: the token-images table indexes
    // the CORRECTED printing id plus the oracle id suffixed with the
    // downcased card name (gen-scryfall-token-images.sh — no bare
    // `oracle:<id>:` key exists), and scryfall-data carries the `token:`
    // name entry WITH the printed oracle_text (gen-scryfall-images.sh) —
    // the text that makes the vanilla-only filter reject a stale ref.
    // Live Scryfall search cannot supply the image (empty search
    // results); the art CDN is reachable (sidecar URLs are CDN URLs).
    const CORRECTED_ID = "fac36345-b2fb-4a44-a499-f68bbe87e736";
    const PRESET_ID = "f13c9091-91b6-51b4-91d5-214180ff03ee";
    const ORACLE_ID = "4e7833c7-e9ff-4550-b2fd-36afe6087e0f";
    const NAME = "Event: Leatherhead's Smackdown";
    const EXPECTED_ART = `https://cards.scryfall.io/normal/front/f/a/${CORRECTED_ID}.jpg`;
    const smackdownEntry = {
      scryfall_id: CORRECTED_ID,
      oracle_id: ORACLE_ID,
      face_names: [NAME.toLowerCase()],
      faces: [{ normal: EXPECTED_ART, art_crop: EXPECTED_ART }],
      name: NAME,
      layout: "token",
    };
    const staleRef = {
      scryfall_id: "fac36345-b2fb-444-a499-f68bbe87e736",
      scryfall_oracle_id: ORACLE_ID,
      preset_id: PRESET_ID,
    };
    const correctedRef = {
      scryfall_id: CORRECTED_ID,
      scryfall_oracle_id: ORACLE_ID,
      preset_id: PRESET_ID,
    };
    vi.stubGlobal("fetch", vi.fn((url: string) => {
      if (url === "/scryfall-token-images.json") {
        return Promise.resolve(jsonResponse({
          [`scryfall:${CORRECTED_ID}`]: smackdownEntry,
          [`oracle:${ORACLE_ID}:${NAME.toLowerCase()}`]: smackdownEntry,
        }));
      }
      if (url === "/scryfall-data.json") {
        return Promise.resolve(jsonResponse({
          [`token:${NAME.toLowerCase()}`]: {
            oracle_id: ORACLE_ID,
            oracle_text: "As a team, the heroes choose a creature with the greatest power among creatures they control. Destroy it. The bosses lose life equal to that creature's power.",
            face_names: [NAME.toLowerCase()],
            faces: [{ normal: EXPECTED_ART, art_crop: EXPECTED_ART }],
            name: NAME,
            mana_cost: "",
            cmc: 0,
            type_line: "Token — Event",
            colors: [],
            color_identity: [],
            keywords: [],
          },
        }));
      }
      if (url.startsWith("https://api.scryfall.com")) {
        // Live search yields nothing usable (well-formed empty results,
        // so no retry backoff): the image must come from the sidecars.
        return Promise.resolve(jsonResponse({ data: [] }));
      }
      return Promise.resolve(jsonResponse({}));
    }));

    // The restored projection shape: Token routing from the repair, the
    // recovered corrected ref, and no stored abilities for the filter.
    const restoredEvent = buildGameObjectWithCoreTypes(["Event"], {
      id: 101,
      card_id: 101,
      owner: 1,
      controller: 1,
      zone: "Graveyard",
      name: NAME,
      power: null,
      toughness: null,
      color: [],
      keywords: [],
      abilities: [],
      timestamp: 1,
      entered_battlefield_turn: null,
      display_source: "Token",
      is_token: true,
      is_horde_deck_token: true,
      token_image_ref: correctedRef,
      tapped: false,
      face_down: false,
    });
    const props = objectImageProps(restoredEvent);
    expect(props.isToken).toBe(true);
    expect(props.tokenImageRef).toEqual(correctedRef);
    expect(props.tokenFilters?.hasAbilities).toBe(false);

    // The stale shape still misses both exact rungs against the shipped
    // key shapes (typo'd id, no face name). Re-adding a bare
    // `oracle:<id>:` fixture key reddens here.
    const { fetchTokenImageAssetByRef } = await import("../../services/scryfall.ts");
    await expect(fetchTokenImageAssetByRef(staleRef, "normal")).resolves.toBeNull();

    // Through the ordinary graveyard image path, the corrected ref
    // resolves through the exact scryfall rung with no live search: the
    // supply path is the restore recovery, not a name lookup.
    const { useCardImage } = await import("../useCardImage");
    await loadPictureBackend();
    const { result } = renderHook(() =>
      useCardImage(props.cardName, {
        size: "normal",
        faceIndex: props.faceIndex,
        isToken: props.isToken,
        tokenFilters: props.tokenFilters,
        tokenImageRef: props.tokenImageRef,
        oracleId: props.oracleId,
        faceName: props.faceName,
      }),
    );
    await waitFor(() => expect(result.current.src).toBe(EXPECTED_ART));

    // The same real filters and sidecars recover nothing for a stale ref:
    // both exact rungs miss, the name rung is vanilla-rejected by the
    // sidecar's oracle_text, and live search is unavailable. This is why
    // the restore must correct the ref — and it fails if the
    // corrected-ref supply above breaks.
    const { result: staleResult } = renderHook(() =>
      useCardImage(props.cardName, {
        size: "normal",
        faceIndex: props.faceIndex,
        isToken: props.isToken,
        tokenFilters: props.tokenFilters,
        tokenImageRef: staleRef,
      }),
    );
    await waitFor(() => expect(staleResult.current.isLoading).toBe(false));
    expect(staleResult.current.src).toBeNull();
  });

  it("fetches nothing for a token ref that names no printing — both ids empty (#7550 review)", async () => {
    // A `TokenImageRef` is only a pointer when it carries at least one id.
    // With BOTH `scryfall_id` and `scryfall_oracle_id` empty there is nothing
    // to resolve — the request must short-circuit exactly like the empty-name
    // case, not fall through to a `fetchTokenImageUrl("")` junk search.
    const fetchTokenImageAssetByRef = vi.fn().mockResolvedValue(null);
    const fetchTokenImageUrl = vi.fn().mockResolvedValue(null);
    vi.doMock("../../services/scryfall.ts", () => ({
      deriveImageUrl: (url: string) => url,
      fetchCardImageAsset: vi.fn(),
      fetchCardImageAssetByOracleId: vi.fn(),
      fetchCardImageByOracleId: vi.fn(),
      fetchCardImageUrl: vi.fn(),
      fetchTokenImageAssetByRef,
      fetchTokenImageUrl,
      findPrintingById: vi.fn(),
      getCardPrintings: vi.fn().mockResolvedValue([]),
      getCardPrintingsIfKnown: vi.fn().mockResolvedValue([]),
      imageUrlSize: vi.fn().mockReturnValue(null),
      isCardImageFlipLayoutSync: vi.fn().mockReturnValue(false),
      isCardImageRotatedSync: vi.fn().mockReturnValue(false),
      isLocaleArtReady: vi.fn().mockReturnValue(true),
      loadLocaleArt: vi.fn().mockResolvedValue(new Map()),
      loadScryfallData: vi.fn().mockResolvedValue(null),
      resolveFaceIndexSync: vi.fn().mockReturnValue(null),
      resolveOracleIdSync: vi.fn().mockReturnValue(null),
      resolvePrintingImageUrl: vi.fn(),
    }));

    const { useCardImage } = await import("../useCardImage");
    const { result } = renderHook(() =>
      useCardImage("", {
        size: "normal",
        isToken: true,
        tokenImageRef: {
          scryfall_id: "",
          scryfall_oracle_id: "",
          preset_id: "face-down-morph",
        },
      }),
    );

    await waitFor(() => expect(result.current.isLoading).toBe(false));
    expect(result.current.src).toBeNull();
    expect(fetchTokenImageAssetByRef).not.toHaveBeenCalled();
    expect(fetchTokenImageUrl).not.toHaveBeenCalled();
  });

  it("uses the token catalog's resolved DFC face index for installed candidates", async () => {
    const resolve = vi.fn(async ({ remote }: {
      groups: Array<{ requested: string[] }>;
      allowRemote?: boolean;
      remote?: { src: string };
    }) => ({
      revision: "0",
      sources: [{ kind: "remote" as const, src: remote?.src ?? "" }, { kind: "fallback" as const, src: null }],
    }));
    vi.doMock("../../services/visualPacks/repository.ts", () => ({
      visualPackRepository: {
        currentRevision: () => "0",
        subscribe: () => () => {},
        resolve,
      },
    }));
    vi.stubGlobal("fetch", vi.fn((url: string) => {
      if (url === "/scryfall-token-images.json") {
        return Promise.resolve(jsonResponse({
          "scryfall:44444444-4444-4444-8444-444444444444": {
            scryfall_id: "44444444-4444-4444-8444-444444444444",
            oracle_id: "55555555-5555-4555-8555-555555555555",
            face_names: ["front token", "back token"],
            faces: [
              { normal: "https://img.example/front.jpg", art_crop: "https://img.example/front-art.jpg" },
              { normal: "https://img.example/back.jpg", art_crop: "https://img.example/back-art.jpg" },
            ],
            layout: "transform",
            name: "Front Token // Back Token",
            mana_cost: "",
            cmc: 0,
            type_line: "Token Creature",
            colors: [],
            color_identity: [],
            keywords: [],
          },
        }));
      }
      return Promise.resolve(jsonResponse({}));
    }));

    const { decodeCandidateKey } = await import("../../services/visualPacks/candidateKeys.ts");
    const { useCardImage } = await import("../useCardImage");
    const { result } = renderHook(() => useCardImage("Back Token", {
      faceIndex: 0,
      isToken: true,
      tokenImageRef: {
        scryfall_id: "44444444-4444-4444-8444-444444444444",
        scryfall_oracle_id: "55555555-5555-4555-8555-555555555555",
        face_name: "back token",
        preset_id: "two-face-fixture",
      },
    }));

    await waitFor(() => expect(result.current.src).toBe("https://img.example/back.jpg"));
    const request = resolve.mock.calls.find(([value]) => value.allowRemote)?.[0] as {
      groups: Array<{ requested: string[] }>;
    };
    const [, tuple] = decodeCandidateKey(request.groups[0].requested[0]);
    expect(tuple[1]).toBe(1);
  });

  it("omits installed token art crops and keeps the remote crop fallback", async () => {
    const resolve = vi.fn(async ({ groups, remote }: { groups: unknown[]; remote: { src: string } }) => ({
      revision: "0",
      sources: groups.length === 0
        ? [{ kind: "remote" as const, src: remote.src }, { kind: "fallback" as const, src: null }]
        : [{ kind: "installed" as const, src: "must-not-be-used" }],
    }));
    vi.doMock("../../services/visualPacks/repository.ts", () => ({
      visualPackRepository: {
        currentRevision: () => "0",
        subscribe: () => () => {},
        resolve,
      },
    }));
    vi.stubGlobal("fetch", vi.fn((url: string) => {
      if (url === "/scryfall-token-images.json") {
        return Promise.resolve(jsonResponse({
          "scryfall:44444444-4444-4444-8444-444444444444": {
            scryfall_id: "44444444-4444-4444-8444-444444444444",
            oracle_id: "55555555-5555-4555-8555-555555555555",
            face_names: ["token"],
            faces: [{ normal: "https://img.example/token.jpg", art_crop: "https://img.example/token-art.jpg" }],
            layout: "token",
            name: "Token",
            mana_cost: "",
            cmc: 0,
            type_line: "Token Creature",
            colors: [],
            color_identity: [],
            keywords: [],
          },
        }));
      }
      return Promise.resolve(jsonResponse({}));
    }));

    const { useCardImage } = await import("../useCardImage");
    const { result } = renderHook(() => useCardImage("Token", {
      isToken: true,
      size: "art_crop",
      tokenImageRef: {
        scryfall_id: "44444444-4444-4444-8444-444444444444",
        scryfall_oracle_id: "55555555-5555-4555-8555-555555555555",
        face_name: "token",
        preset_id: "fixture",
      },
    }));

    await waitFor(() => expect(result.current.src).toBe("https://img.example/token-art.jpg"));
    expect(resolve).toHaveBeenCalledWith(expect.objectContaining({ groups: [] }));
  });

  it("prefers installed candidates, advances exactly once, and invalidates on revision", async () => {
    let revision = "0";
    let revisionListener: (() => void) | undefined;
    const resolve = vi.fn(async ({ remote }: { remote: { src: string } }) => ({
      revision,
      sources: [
        {
          kind: "installed" as const,
          src: `http://visual-pack.localhost/installed-${revision}`,
          rungs: {
            small: "http://visual-pack.localhost/small",
            normal: "http://visual-pack.localhost/normal",
          },
          assetKey: "asset:v1:canonical_card:QQ",
          packId: "core",
          catalogRoot: "a".repeat(64),
        },
        { kind: "remote" as const, src: remote.src },
        { kind: "fallback" as const, src: null },
      ],
    }));
    vi.doMock("../../services/visualPacks/repository.ts", () => ({
      visualPackRepository: {
        currentRevision: () => revision,
        subscribe: (listener: () => void) => {
          revisionListener = listener;
          return () => {};
        },
        resolve,
      },
    }));
    vi.stubGlobal("fetch", vi.fn((url: string) => {
      if (url === "/scryfall-data.json") {
        return Promise.resolve(jsonResponse({
          "offline card": {
            oracle_id: "11111111-1111-4111-8111-111111111111",
            face_names: ["offline card"],
            faces: [{ normal: "https://cards.scryfall.io/normal/front/a/a/offline.jpg", art_crop: "https://cards.scryfall.io/art_crop/front/a/a/offline.jpg" }],
            name: "Offline Card",
            mana_cost: "{1}",
            cmc: 1,
            type_line: "Artifact",
            colors: [],
            color_identity: [],
            keywords: [],
          },
        }));
      }
      return Promise.resolve(jsonResponse({}));
    }));

    const { useCardImage } = await import("../useCardImage");
    const { result } = renderHook(() => useCardImage("Offline Card"));
    await waitFor(() => expect(result.current.src).toBe("http://visual-pack.localhost/installed-0"));
    expect(result.current.rungs).toEqual({
      small: "http://visual-pack.localhost/small",
      normal: "http://visual-pack.localhost/normal",
    });

    act(() => result.current.advanceFailedSource?.("http://visual-pack.localhost/installed-0"));
    expect(result.current.src).toBe("https://cards.scryfall.io/normal/front/a/a/offline.jpg");
    act(() => result.current.advanceFailedSource?.("http://visual-pack.localhost/installed-0"));
    expect(result.current.src).toBe("https://cards.scryfall.io/normal/front/a/a/offline.jpg");
    act(() => result.current.advanceFailedSource?.("https://cards.scryfall.io/normal/front/a/a/offline.jpg"));
    expect(result.current.src).toBeNull();

    const resolvesBeforeRevision = resolve.mock.calls.length;
    revision = "2";
    act(() => revisionListener?.());
    expect(result.current.src).toBeNull();
    await waitFor(() => expect(result.current.src).toBe("http://visual-pack.localhost/installed-2"));
    expect(resolve.mock.calls.length).toBeGreaterThan(resolvesBeforeRevision);
  });

  /** An offline repository whose first revision has `/old.jpg` installed; later ones answer when released. */
  async function mockRevisedRepository(laterSources: ReturnType<typeof installedSources> | [{ kind: "fallback"; src: null }]) {
    let revision = "0";
    let listener: (() => void) | undefined;
    let release: (() => void) | undefined;
    vi.doMock("../../services/visualPacks/repository.ts", () => ({
      visualPackRepository: {
        currentRevision: () => revision,
        subscribe: (next: () => void) => { listener = next; return () => {}; },
        resolve: vi.fn(async () => {
          if (revision === "0") return { revision, sources: installedSources("/old.jpg") };
          await new Promise<void>((done) => { release = done; });
          return { revision, sources: laterSources };
        }),
      },
    }));
    const { useConnectivityStore } = await import("../../stores/connectivityStore.ts");
    useConnectivityStore.setState({ forcedOffline: true });
    return {
      bump() { revision = String(Number(revision) + 1); act(() => listener?.()); },
      async release() { await act(async () => release?.()); },
    };
  }

  it.each([
    ["is still installed", installedSources("/new.jpg"), "/new.jpg"],
    ["was uninstalled", [{ kind: "fallback" as const, src: null }] as [{ kind: "fallback"; src: null }], null],
  ])("keeps art on screen across a visual-pack revision until it answers that the card %s", async (_state, later, expected) => {
    mockNoRemoteScryfall();
    const repository = await mockRevisedRepository(later);
    const { useCardImage } = await import("../useCardImage");
    const seen: (string | null)[] = [];
    const { result } = renderHook(() => {
      const image = useCardImage("Kept");
      seen.push(image.src);
      return image;
    });
    await waitFor(() => expect(result.current.src).toBe("/old.jpg"));
    seen.length = 0;
    repository.bump();
    expect(new Set(seen)).toEqual(new Set(["/old.jpg"]));
    await repository.release();
    await waitFor(() => expect(result.current.src).toBe(expected));
    seen.length = 0;
    repository.bump();
    await repository.release();
    await waitFor(() => expect(result.current.isLoading).toBe(false));
    expect(new Set(seen)).toEqual(new Set([expected]));
  });

  it("seeds a new surface with the kept art after a revision, and drops it once it fails to load", async () => {
    mockNoRemoteScryfall();
    const repository = await mockRevisedRepository(installedSources("/new.jpg"));
    const { useCardImage } = await import("../useCardImage");
    const first = renderHook(() => useCardImage("Kept"));
    await waitFor(() => expect(first.result.current.src).toBe("/old.jpg"));
    repository.bump();
    const late = renderHook(() => useCardImage("Kept"));
    expect(late.result.current.src).toBe("/old.jpg");
    act(() => late.result.current.advanceFailedSource?.("/old.jpg"));
    expect(late.result.current.src).toBeNull();
  });

  it.each([
    ["sideways", "Fire // Ice", "isRotated"],
    ["flip", "Erayo, Soratami Ascendant", "isFlip"],
  ] as const)("keeps a %s card's layout across a visual-pack revision", async (_layout, cardName, flag) => {
    mockNoRemoteScryfall(() => null, () => flag === "isRotated", () => flag === "isFlip");
    const repository = await mockRevisedRepository(installedSources("/new.jpg"));
    const { useCardImage } = await import("../useCardImage");
    const seen: { src: string | null; hasLayout: boolean }[] = [];
    const { result } = renderHook(() => {
      const image = useCardImage(cardName);
      seen.push({ src: image.src, hasLayout: image[flag] });
      return image;
    });
    await waitFor(() => expect(result.current).toMatchObject({ src: "/old.jpg", [flag]: true }));
    seen.length = 0;
    repository.bump();
    await repository.release();
    await waitFor(() => expect(result.current.src).toBe("/new.jpg"));
    expect(seen.filter((image) => image.src !== null && !image.hasLayout)).toEqual([]);
  });

  it("resolves the fixed back without face identity and advances installed to remote to null", async () => {
    let revision = "0";
    let revisionListener: (() => void) | undefined;
    const resolve = vi.fn(async ({ groups, rung, remote }) => ({
      revision,
      sources: [
        {
          kind: "installed" as const,
          src: `http://visual-pack.localhost/back-${revision}`,
          assetKey: "asset:v1:card_back:W10",
          packId: "core",
          catalogRoot: "a".repeat(64),
        },
        { kind: "remote" as const, src: remote.src },
        { kind: "fallback" as const, src: null },
      ],
      request: { groups, rung, remote },
    }));
    vi.doMock("../../services/visualPacks/repository.ts", () => ({
      visualPackRepository: {
        currentRevision: () => revision,
        subscribe: (listener: () => void) => {
          revisionListener = listener;
          return () => {};
        },
        resolve,
      },
    }));
    const forbiddenFetch = vi.fn(() => Promise.reject(new Error("network forbidden")));
    vi.stubGlobal("fetch", forbiddenFetch);

    const { useCardBackImage } = await import("../useCardImage");
    const { result } = renderHook(() => useCardBackImage());

    await waitFor(() => expect(result.current.src).toBe("http://visual-pack.localhost/back-0"));
    expect(forbiddenFetch).not.toHaveBeenCalled();
    expect(resolve).toHaveBeenCalledWith({
      groups: [{
        requested: ["candidate:v1:card_back:WyJjYXJkX2JhY2siLFtdXQo"],
      }],
      rung: "normal",
      allowRemote: true,
      remote: {
        src: "https://backs.scryfall.io/normal/0/a/0aeebaf5-8c7d-4636-9e82-8c27447861f7.jpg",
      },
    });

    act(() => result.current.advanceFailedSource?.("stale-installed"));
    expect(result.current.src).toBe("http://visual-pack.localhost/back-0");
    act(() => result.current.advanceFailedSource?.("http://visual-pack.localhost/back-0"));
    const remote = result.current.src;
    expect(remote).toMatch(/^https:\/\/backs\.scryfall\.io\//);
    act(() => result.current.advanceFailedSource?.("http://visual-pack.localhost/back-0"));
    expect(result.current.src).toBe(remote);
    act(() => result.current.advanceFailedSource?.(remote!));
    expect(result.current.src).toBeNull();

    revision = "1";
    act(() => revisionListener?.());
    await waitFor(() => expect(result.current.src).toBe("http://visual-pack.localhost/back-1"));
  });

  it("resolves caller-owned ordinary semantic groups locally before remote metadata", async () => {
    const remoteWork = vi.fn(() => Promise.reject(new Error("remote metadata must stay idle")));
    const resolve = vi.fn(async ({ allowRemote }: {
      allowRemote: boolean;
      groups: Array<{ requested: string[]; packId?: string }>;
      remote?: { src: string };
    }) => ({
      revision: "0",
      sources: allowRemote
        ? [{ kind: "remote" as const, src: "remote" }, { kind: "fallback" as const, src: null }]
        : [{
            kind: "installed" as const,
            src: "installed",
            assetKey: "asset:v1:exact_printing:QQ",
            packId: "deck_library",
            catalogRoot: "a".repeat(64),
          }, { kind: "fallback" as const, src: null }],
    }));
    vi.doMock("../../services/visualPacks/repository.ts", () => ({
      visualPackRepository: { currentRevision: () => "0", subscribe: () => () => {}, resolve },
    }));
    vi.doMock("../../services/scryfall.ts", () => ({
      deriveImageUrl: (url: string) => url,
      fetchCardImageAsset: remoteWork,
      fetchCardImageAssetByOracleId: remoteWork,
      fetchTokenImageAssetByRef: remoteWork,
      fetchTokenImageUrl: remoteWork,
      findPrintingById: vi.fn(),
      getCardPrintings: remoteWork,
      getCardPrintingsIfKnown: remoteWork,
      imageUrlSize: vi.fn(() => null),
      isCardImageFlipLayoutSync: vi.fn(() => false),
      isCardImageRotatedSync: vi.fn(() => false),
      isLocaleArtReady: vi.fn(() => true),
      loadLocaleArt: remoteWork,
      loadScryfallData: vi.fn().mockResolvedValue(null),
      resolveFaceIndexSync: vi.fn(() => null),
      resolveOracleIdSync: vi.fn(() => null),
      resolvePrintingImageUrl: vi.fn(),
    }));

    const { decodeCandidateKey } = await import("../../services/visualPacks/candidateKeys.ts");
    const { useCardImage } = await import("../useCardImage.ts");
    const { result } = renderHook(() => useCardImage("Cárd", {
      oracleId: "11111111-1111-4111-8111-111111111111",
      faceName: "Cárd",
      scryfallId: "22222222-2222-4222-8222-222222222222",
      sourcePrinting: { setCode: "DMU", collectorNumber: "137" },
    }));

    await waitFor(() => expect(result.current.src).toBe("installed"));
    expect(resolve).toHaveBeenCalledTimes(1);
    expect(resolve).toHaveBeenCalledWith(expect.objectContaining({ allowRemote: false }));
    const request = resolve.mock.calls[0][0];
    expect(request.remote).toBeUndefined();
    expect(request.groups.map((group: { requested: string[] }) => decodeCandidateKey(group.requested[0])[0]))
      .toEqual(["english_printing", "source_printing", "oracle_face", "name_face"]);
    expect(request.groups.slice(1).every((group: { packId?: string }) => group.packId === "deck_library")).toBe(true);
    expect(remoteWork).not.toHaveBeenCalled();
  });

  it("resolves a face-down marker from its unambiguous token semantics while offline", async () => {
    const { decodeCandidateKey } = await import("../../services/visualPacks/candidateKeys.ts");
    const resolve = vi.fn(async ({ groups }: {
      groups: Array<{ requested: string[]; requireUnambiguousAsset?: boolean }>;
      allowRemote: boolean;
      remote?: { src: string };
    }) => {
      const kinds = groups.map((group) => decodeCandidateKey(group.requested[0])[0]);
      const oracle = groups[1] && decodeCandidateKey(groups[1].requested[0])[1];
      const name = groups[2] && decodeCandidateKey(groups[2].requested[0])[1];
      const hasFaceDownSemantics = kinds.join(",") === "token_reference,oracle_face,name_face"
        && oracle?.[1] === "morph"
        && name?.[0] === "morph"
        && !groups[0].requireUnambiguousAsset
        && groups.slice(1).every((group) => group.requireUnambiguousAsset);
      return {
        revision: "0",
        sources: hasFaceDownSemantics
          ? installedSources("installed-token")
          : [{ kind: "fallback" as const, src: null }],
      };
    });
    vi.doMock("../../services/visualPacks/repository.ts", () => ({
      visualPackRepository: { currentRevision: () => "0", subscribe: () => () => {}, resolve },
    }));
    const remoteWork = mockNoRemoteScryfall();

    const { useConnectivityStore } = await import("../../stores/connectivityStore.ts");
    useConnectivityStore.setState({ forcedOffline: true, browserOnline: true });
    const { useCardImage } = await import("../useCardImage.ts");
    const { result } = renderHook(() => useCardImage("", {
      isToken: true,
      tokenImageRef: {
        scryfall_id: "",
        scryfall_oracle_id: "11111111-1111-4111-8111-111111111111",
        face_name: "morph",
        preset_id: "",
      },
    }));

    await waitFor(() => expect(result.current.src).toBe("installed-token"));
    expect(resolve).toHaveBeenCalledWith(expect.objectContaining({ allowRemote: false }));
    expect(resolve.mock.calls[0][0].remote).toBeUndefined();
    expect(resolve.mock.calls[0][0].groups).toHaveLength(3);
    expect(remoteWork).not.toHaveBeenCalled();
    useConnectivityStore.setState({ forcedOffline: false, browserOnline: true });
  });

  it("uses normalized name-only semantics from Deck Catalog before remote metadata", async () => {
    const { decodeCandidateKey } = await import("../../services/visualPacks/candidateKeys.ts");
    const resolve = vi.fn(async ({ groups }: {
      groups: Array<{ requested: string[]; packId?: string }>;
      allowRemote: boolean;
      remote?: { src: string };
    }) => {
      const [kind, tuple] = decodeCandidateKey(groups[0]?.requested[0]);
      const valid = groups.length === 1
        && kind === "name_face"
        && tuple[0] === "cárd"
        && tuple[1] === "bäck"
        && groups[0].packId === "deck_library";
      return { revision: "0", sources: valid ? installedSources("name-only") : [{ kind: "fallback" as const, src: null }] };
    });
    vi.doMock("../../services/visualPacks/repository.ts", () => ({
      visualPackRepository: { currentRevision: () => "0", subscribe: () => () => {}, resolve },
    }));
    const remoteWork = mockNoRemoteScryfall();

    const { useConnectivityStore } = await import("../../stores/connectivityStore.ts");
    useConnectivityStore.setState({ forcedOffline: true, browserOnline: true });
    const { useCardImage } = await import("../useCardImage.ts");
    const { result } = renderHook(() => useCardImage("Cárd", { faceName: "Bäck" }));

    await waitFor(() => expect(result.current.src).toBe("name-only"));
    expect(resolve.mock.calls[0][0]).toEqual(expect.objectContaining({ allowRemote: false }));
    expect(resolve.mock.calls[0][0].remote).toBeUndefined();
    expect(remoteWork).not.toHaveBeenCalled();
    useConnectivityStore.setState({ forcedOffline: false, browserOnline: true });
  });

  it("orders token exact, reference, preset, and unambiguous semantic candidates", async () => {
    const { decodeCandidateKey } = await import("../../services/visualPacks/candidateKeys.ts");
    const resolve = vi.fn(async ({ groups }: { groups: Array<{ requested: string[]; requireUnambiguousAsset?: boolean }> }) => {
      const kinds = groups.map((group) => decodeCandidateKey(group.requested[0])[0]);
      const valid = kinds.join(",") === "english_printing,token_reference,token_alias,oracle_face,name_face"
        && !groups[0].requireUnambiguousAsset
        && !groups[1].requireUnambiguousAsset
        && !groups[2].requireUnambiguousAsset
        && groups[3].requireUnambiguousAsset
        && groups[4].requireUnambiguousAsset;
      return { revision: "0", sources: valid ? installedSources("token-identity") : [{ kind: "fallback" as const, src: null }] };
    });
    vi.doMock("../../services/visualPacks/repository.ts", () => ({
      visualPackRepository: { currentRevision: () => "0", subscribe: () => () => {}, resolve },
    }));
    const remoteWork = mockNoRemoteScryfall();

    const { useConnectivityStore } = await import("../../stores/connectivityStore.ts");
    useConnectivityStore.setState({ forcedOffline: true, browserOnline: true });
    const { useCardImage } = await import("../useCardImage.ts");
    const { result } = renderHook(() => useCardImage("Token", {
      isToken: true,
      faceIndex: 1,
      tokenImageRef: {
        scryfall_id: "22222222-2222-4222-8222-222222222222",
        scryfall_oracle_id: "11111111-1111-4111-8111-111111111111",
        face_name: "Back Token",
        preset_id: "fixture",
      },
    }));

    await waitFor(() => expect(result.current.src).toBe("token-identity"));
    expect(remoteWork).not.toHaveBeenCalled();
    useConnectivityStore.setState({ forcedOffline: false, browserOnline: true });
  });

  it("keeps a valid token preset tier when an optional token reference is malformed", async () => {
    const { decodeCandidateKey } = await import("../../services/visualPacks/candidateKeys.ts");
    const resolve = vi.fn(async ({ groups }: { groups: Array<{ requested: string[] }> }) => {
      const kinds = groups.map((group) => decodeCandidateKey(group.requested[0])[0]);
      const valid = kinds.join(",") === "token_alias,name_face";
      return { revision: "0", sources: valid ? installedSources("preset-survives") : [{ kind: "fallback" as const, src: null }] };
    });
    vi.doMock("../../services/visualPacks/repository.ts", () => ({
      visualPackRepository: { currentRevision: () => "0", subscribe: () => () => {}, resolve },
    }));
    const remoteWork = mockNoRemoteScryfall();

    const { useConnectivityStore } = await import("../../stores/connectivityStore.ts");
    useConnectivityStore.setState({ forcedOffline: true, browserOnline: true });
    const { useCardImage } = await import("../useCardImage.ts");
    const { result } = renderHook(() => useCardImage("", {
      isToken: true,
      tokenImageRef: {
        scryfall_id: "not-a-uuid",
        face_name: "Morph",
        preset_id: "face-down-morph",
      },
    }));

    await waitFor(() => expect(result.current.src).toBe("preset-survives"));
    expect(remoteWork).not.toHaveBeenCalled();
    useConnectivityStore.setState({ forcedOffline: false, browserOnline: true });
  });

  it("decides local-source rotation from the engine-resolved face, not the caller's face index (#9502)", async () => {
    // A battle's front face is printed landscape; its back face is portrait.
    const battleOracleId = "33333333-3333-4333-8333-333333333333";
    const resolveFaceIndexSync = vi.fn((_oracleId: unknown, faceName: unknown) =>
      faceName === "Awaken the Maelstrom" ? 1 : 0);
    const isCardImageRotatedSync = vi.fn((_oracleId: unknown, _cardName: unknown, faceIndex: unknown) =>
      faceIndex === 0);
    vi.doMock("../../services/visualPacks/repository.ts", () => ({
      visualPackRepository: {
        currentRevision: () => "0",
        subscribe: () => () => {},
        resolve: vi.fn().mockResolvedValue({ revision: "0", sources: installedSources("installed-battle") }),
      },
    }));
    const remoteWork = mockNoRemoteScryfall(resolveFaceIndexSync, isCardImageRotatedSync);

    const { useConnectivityStore } = await import("../../stores/connectivityStore.ts");
    useConnectivityStore.setState({ forcedOffline: true, browserOnline: true });
    const { useCardImage } = await import("../useCardImage.ts");
    // `transformed` stays false for the battle's back face, so the caller still passes face 0.
    const back = renderHook(() => useCardImage("Invasion of Alara", {
      oracleId: battleOracleId,
      faceName: "Awaken the Maelstrom",
      faceIndex: 0,
    }));
    const front = renderHook(() => useCardImage("Invasion of Alara", {
      oracleId: battleOracleId,
      faceName: "Invasion of Alara",
      faceIndex: 0,
    }));

    await waitFor(() => expect(back.result.current.src).toBe("installed-battle"));
    await waitFor(() => expect(front.result.current.src).toBe("installed-battle"));
    expect(back.result.current.isRotated).toBe(false);
    expect(front.result.current.isRotated).toBe(true);
    expect(remoteWork).not.toHaveBeenCalled();
    useConnectivityStore.setState({ forcedOffline: false, browserOnline: true });
  });

  it("decides printing-override rotation from the engine-resolved face (#9502)", async () => {
    // A battle's front face is printed landscape; its back face is portrait.
    const printing = {
      id: "battle-printing",
      set: "mom",
      collector_number: "1",
      faces: [{ normal: "https://img.example/battle-front.jpg" }, { normal: "https://img.example/battle-back.jpg" }],
    };
    vi.doMock("../../services/scryfall.ts", () => ({
      deriveImageUrl: (url: string) => url,
      fetchCardImageAsset: vi.fn(),
      fetchCardImageAssetByOracleId: vi.fn().mockResolvedValue({
        src: "https://img.example/default.jpg",
        isRotated: false,
        semantic: { oracleId: "oracle-battle", faceIndex: 1, alias: "invasion of alara" },
      }),
      fetchTokenImageAssetByRef: vi.fn(),
      fetchTokenImageUrl: vi.fn(),
      findPrintingById: vi.fn((printings: Array<{ id: string }>, id: string) =>
        printings.find((candidate) => candidate.id === id)),
      getCardPrintings: vi.fn().mockResolvedValue([printing]),
      getCardPrintingsIfKnown: vi.fn().mockResolvedValue([printing]),
      imageUrlSize: vi.fn(() => null),
      isCardImageFlipLayoutSync: vi.fn(() => false),
      isCardImageRotatedSync: vi.fn((_oracleId: unknown, _cardName: unknown, faceIndex: unknown) =>
        faceIndex === 0),
      isLocaleArtReady: vi.fn(() => true),
      loadLocaleArt: vi.fn(),
      loadScryfallData: vi.fn().mockResolvedValue(null),
      resolveFaceIndexSync: vi.fn((_oracleId: unknown, faceName: unknown) =>
        faceName === "Awaken the Maelstrom" ? 1 : 0),
      resolveOracleIdSync: vi.fn(() => null),
      resolvePrintingImageUrl: vi.fn((entry: typeof printing, faceIndex: number) => entry.faces[faceIndex].normal),
    }));
    vi.doMock("../../services/visualPacks/repository.ts", () => ({
      visualPackRepository: {
        currentRevision: () => "0",
        subscribe: () => () => {},
        resolve: vi.fn(async ({ allowRemote, remote }: { allowRemote: boolean; remote?: { src: string } }) => ({
          revision: "0",
          sources: allowRemote
            ? [{ kind: "remote" as const, src: remote!.src }, { kind: "fallback" as const, src: null }]
            : [{ kind: "fallback" as const, src: null }],
        })),
      },
    }));

    const { useCardImage } = await import("../useCardImage");
    // `transformed` stays false for the battle's back face, so the caller still passes face 0.
    const { result } = renderHook(() => useCardImage("Invasion of Alara", {
      oracleId: "oracle-battle",
      faceName: "Awaken the Maelstrom",
      faceIndex: 0,
      scryfallId: "battle-printing",
    }));

    await waitFor(() => expect(result.current.src).toBe("https://img.example/battle-back.jpg"));
    expect(result.current.isRotated).toBe(false);
  });

  it("uses the resolved MDFC back face and persisted printing override locally", async () => {
    const { decodeCandidateKey } = await import("../../services/visualPacks/candidateKeys.ts");
    const resolveFaceIndexSync = vi.fn(() => 1);
    const resolve = vi.fn(async ({ groups }: { groups: Array<{ requested: string[] }> }) => {
      const [kind, tuple] = decodeCandidateKey(groups[0]?.requested[0]);
      const valid = kind === "english_printing"
        && tuple[0] === "22222222-2222-4222-8222-222222222222"
        && tuple[1] === 1;
      return { revision: "0", sources: valid ? installedSources("persisted-back") : [{ kind: "fallback" as const, src: null }] };
    });
    vi.doMock("../../services/visualPacks/repository.ts", () => ({
      visualPackRepository: { currentRevision: () => "0", subscribe: () => () => {}, resolve },
    }));
    const remoteWork = mockNoRemoteScryfall(resolveFaceIndexSync);

    const { useConnectivityStore } = await import("../../stores/connectivityStore.ts");
    const { usePreferencesStore } = await import("../../stores/preferencesStore.ts");
    useConnectivityStore.setState({ forcedOffline: true, browserOnline: true });
    usePreferencesStore.getState().setArtOverride("11111111-1111-4111-8111-111111111111", {
      scryfallId: "22222222-2222-4222-8222-222222222222",
      setCode: "abc",
      collectorNumber: "1",
    });
    const { useCardImage } = await import("../useCardImage.ts");
    const { result } = renderHook(() => useCardImage("Front", {
      oracleId: "11111111-1111-4111-8111-111111111111",
      faceName: "Back",
      faceIndex: 0,
    }));

    await waitFor(() => expect(result.current.src).toBe("persisted-back"));
    expect(remoteWork).not.toHaveBeenCalled();
    usePreferencesStore.getState().clearAllArtOverrides();
    useConnectivityStore.setState({ forcedOffline: false, browserOnline: true });
  });

  it("keeps art crops strict and pairs responsive local rungs", async () => {
    const { decodeCandidateKey } = await import("../../services/visualPacks/candidateKeys.ts");
    const resolve = vi.fn(async ({ groups, rung }: {
      groups: Array<{ requested: string[]; small?: string[]; normal?: string[] }>;
      rung: string;
    }) => {
      const [kind, tuple] = decodeCandidateKey(groups[0]?.requested[0]);
      const crop = rung === "art_crop" && kind === "oracle_face" && tuple[3] === "art_crop"
        && groups[0].small === undefined && groups[0].normal === undefined;
      const responsive = rung === "large" && kind === "oracle_face" && tuple[3] === "normal"
        && groups[0].small !== undefined && groups[0].normal !== undefined;
      return { revision: "0", sources: crop || responsive ? installedSources(crop ? "crop" : "responsive") : [{ kind: "fallback" as const, src: null }] };
    });
    vi.doMock("../../services/visualPacks/repository.ts", () => ({
      visualPackRepository: { currentRevision: () => "0", subscribe: () => () => {}, resolve },
    }));
    mockNoRemoteScryfall();

    const { useConnectivityStore } = await import("../../stores/connectivityStore.ts");
    useConnectivityStore.setState({ forcedOffline: true, browserOnline: true });
    const { useCardImage } = await import("../useCardImage.ts");
    const initialProps: { size: "art_crop" | "large" } = { size: "art_crop" };
    const { result, rerender } = renderHook(({ size }: { size: "art_crop" | "large" }) => useCardImage("Card", {
      oracleId: "11111111-1111-4111-8111-111111111111",
      faceName: "Card",
      size,
    }), { initialProps });

    await waitFor(() => expect(result.current.src).toBe("crop"));
    rerender({ size: "large" });
    await waitFor(() => expect(result.current.src).toBe("responsive"));
    useConnectivityStore.setState({ forcedOffline: false, browserOnline: true });
  });

  it("selects the source row before the Deck Catalog primary oracle row", async () => {
    const { decodeCandidateKey } = await import("../../services/visualPacks/candidateKeys.ts");
    const resolve = vi.fn(async ({ groups }: { groups: Array<{ requested: string[]; packId?: string }> }) => {
      const kinds = groups.map((group) => decodeCandidateKey(group.requested[0])[0]);
      const validSource = kinds.join(",") === "source_printing,oracle_face,name_face"
        && groups.every((group) => group.packId === "deck_library");
      const validPrimary = kinds.join(",") === "oracle_face,name_face"
        && groups.every((group) => group.packId === "deck_library");
      return {
        revision: "0",
        sources: validSource
          ? installedSources("source-row")
          : validPrimary
            ? installedSources("primary-row")
            : [{ kind: "fallback" as const, src: null }],
      };
    });
    vi.doMock("../../services/visualPacks/repository.ts", () => ({
      visualPackRepository: { currentRevision: () => "0", subscribe: () => () => {}, resolve },
    }));
    mockNoRemoteScryfall();

    const { useConnectivityStore } = await import("../../stores/connectivityStore.ts");
    useConnectivityStore.setState({ forcedOffline: true, browserOnline: true });
    const { useCardImage } = await import("../useCardImage.ts");
    const initialProps: { sourcePrinting?: { setCode: string; collectorNumber: string } } = {
      sourcePrinting: { setCode: "ABC", collectorNumber: "1" },
    };
    const { result, rerender } = renderHook(({
      sourcePrinting,
    }: { sourcePrinting?: { setCode: string; collectorNumber: string } }) => useCardImage("Card", {
      oracleId: "11111111-1111-4111-8111-111111111111",
      faceName: "Card",
      sourcePrinting,
    }), { initialProps });

    await waitFor(() => expect(result.current.src).toBe("source-row"));
    rerender({ sourcePrinting: undefined });
  expect(result.current.src).toBeNull();
    await waitFor(() => expect(result.current.src).toBe("primary-row"));
    useConnectivityStore.setState({ forcedOffline: false, browserOnline: true });
  });

  it("keeps an offline local miss at null, then enables remote fallback only after a new local stage", async () => {
    let resolveRemoteAsset: ((asset: {
      src: string;
      isRotated: boolean;
      rungs: undefined;
      semantic: { oracleId: string; faceIndex: number; alias: string };
    }) => void) | undefined;
    const fetchCardImageAssetByOracleId = vi.fn(() => new Promise((resolve) => {
      resolveRemoteAsset = resolve;
    }));
    const fetchCardImageAsset = vi.fn();
    const fetchTokenImageAssetByRef = vi.fn();
    const fetchTokenImageUrl = vi.fn();
    const getCardPrintings = vi.fn();
    const loadLocaleArt = vi.fn();
    const resolve = vi.fn(async ({ allowRemote, remote }: {
      allowRemote: boolean;
      remote?: { src: string };
    }) => ({
      revision: "0",
      sources: allowRemote
        ? [{ kind: "remote" as const, src: remote!.src }, { kind: "fallback" as const, src: null }]
        : [{ kind: "fallback" as const, src: null }],
    }));
    vi.doMock("../../services/visualPacks/repository.ts", () => ({
      visualPackRepository: { currentRevision: () => "0", subscribe: () => () => {}, resolve },
    }));
    vi.doMock("../../services/scryfall.ts", () => ({
      deriveImageUrl: (url: string) => url,
      fetchCardImageAsset,
      fetchCardImageAssetByOracleId,
      fetchTokenImageAssetByRef,
      fetchTokenImageUrl,
      findPrintingById: vi.fn(),
      getCardPrintings,
      getCardPrintingsIfKnown: getCardPrintings,
      imageUrlSize: vi.fn(() => null),
      isCardImageFlipLayoutSync: vi.fn(() => false),
      isCardImageRotatedSync: vi.fn(() => false),
      isLocaleArtReady: vi.fn(() => true),
      loadLocaleArt,
      loadScryfallData: vi.fn().mockResolvedValue(null),
      resolveFaceIndexSync: vi.fn(() => null),
      resolveOracleIdSync: vi.fn(() => null),
      resolvePrintingImageUrl: vi.fn(),
    }));

    const { useConnectivityStore } = await import("../../stores/connectivityStore.ts");
    useConnectivityStore.setState({ forcedOffline: true, browserOnline: true });
    const { useCardImage } = await import("../useCardImage.ts");
    const { result } = renderHook(() => useCardImage("Card", {
      oracleId: "11111111-1111-4111-8111-111111111111",
      faceName: "Card",
    }));

    await waitFor(() => expect(result.current.isLoading).toBe(false));
    expect(result.current.src).toBeNull();
    expect(resolve).toHaveBeenCalledTimes(1);
    expect(resolve).toHaveBeenLastCalledWith(expect.objectContaining({ allowRemote: false }));
    expect(resolve.mock.calls[0][0].remote).toBeUndefined();
    expect(loadLocaleArt).not.toHaveBeenCalled();
    expect(getCardPrintings).not.toHaveBeenCalled();
    expect(fetchCardImageAsset).not.toHaveBeenCalled();
    expect(fetchCardImageAssetByOracleId).not.toHaveBeenCalled();
    expect(fetchTokenImageAssetByRef).not.toHaveBeenCalled();
    expect(fetchTokenImageUrl).not.toHaveBeenCalled();

    act(() => useConnectivityStore.getState().setForcedOffline(false));
    await waitFor(() => expect(fetchCardImageAssetByOracleId).toHaveBeenCalledTimes(1));
    expect(result.current.src).toBeNull();
    expect(result.current.isLoading).toBe(true);
    await act(async () => resolveRemoteAsset?.({
      src: "remote-card",
      isRotated: false,
      rungs: undefined,
      semantic: {
        oracleId: "11111111-1111-4111-8111-111111111111",
        faceIndex: 0,
        alias: "card",
      },
    }));
    await waitFor(() => expect(result.current.src).toBe("remote-card"));
    expect(resolve.mock.calls.map(([request]) => request.allowRemote)).toEqual([false, false, true]);

    act(() => useConnectivityStore.getState().setForcedOffline(true));
    await waitFor(() => expect(result.current.src).toBeNull());
    expect(resolve.mock.calls.map(([request]) => request.allowRemote)).toEqual([false, false, true, false]);
    useConnectivityStore.setState({ forcedOffline: false, browserOnline: true });
  });

  it("starts the online continuation only after every installed source fails", async () => {
    let resolveRemoteAsset: ((asset: {
      src: string;
      isRotated: boolean;
      rungs: undefined;
      semantic: { oracleId: string; faceIndex: number; alias: string };
    }) => void) | undefined;
    const fetchCardImageAssetByOracleId = vi.fn(() => new Promise((resolve) => {
      resolveRemoteAsset = resolve;
    }));
    const resolve = vi.fn(async ({ allowRemote, remote }: {
      allowRemote: boolean;
      remote?: { src: string };
    }) => ({
      revision: "0",
      sources: allowRemote
        ? [{ kind: "installed" as const, src: "metadata-installed" }, { kind: "remote" as const, src: remote!.src }, { kind: "fallback" as const, src: null }]
        : [{ kind: "installed" as const, src: "local-a" }, { kind: "installed" as const, src: "local-b" }, { kind: "fallback" as const, src: null }],
    }));
    vi.doMock("../../services/visualPacks/repository.ts", () => ({
      visualPackRepository: { currentRevision: () => "0", subscribe: () => () => {}, resolve },
    }));
    vi.doMock("../../services/scryfall.ts", () => ({
      deriveImageUrl: (url: string) => url,
      fetchCardImageAsset: vi.fn(),
      fetchCardImageAssetByOracleId,
      fetchTokenImageAssetByRef: vi.fn(),
      fetchTokenImageUrl: vi.fn(),
      findPrintingById: vi.fn(),
      getCardPrintings: vi.fn(),
      getCardPrintingsIfKnown: vi.fn(),
      imageUrlSize: vi.fn(() => null),
      isCardImageFlipLayoutSync: vi.fn(() => false),
      isCardImageRotatedSync: vi.fn(() => false),
      isLocaleArtReady: vi.fn(() => true),
      loadLocaleArt: vi.fn(),
      loadScryfallData: vi.fn().mockResolvedValue(null),
      resolveFaceIndexSync: vi.fn(() => null),
      resolveOracleIdSync: vi.fn(() => null),
      resolvePrintingImageUrl: vi.fn(),
    }));

    const { useConnectivityStore } = await import("../../stores/connectivityStore.ts");
    useConnectivityStore.setState({ forcedOffline: false, browserOnline: true });
    const { useCardImage } = await import("../useCardImage.ts");
    const { result } = renderHook(() => useCardImage("Card", {
      oracleId: "11111111-1111-4111-8111-111111111111",
      faceName: "Card",
    }));

    await waitFor(() => expect(result.current.src).toBe("local-a"));
    expect(fetchCardImageAssetByOracleId).not.toHaveBeenCalled();
    act(() => result.current.advanceFailedSource?.("local-a"));
    expect(result.current.src).toBe("local-b");
    expect(fetchCardImageAssetByOracleId).not.toHaveBeenCalled();
    act(() => result.current.advanceFailedSource?.("local-b"));
    await waitFor(() => expect(fetchCardImageAssetByOracleId).toHaveBeenCalledTimes(1));
    expect(result.current.src).toBeNull();
    expect(result.current.isLoading).toBe(true);
    act(() => result.current.advanceFailedSource?.("local-b"));
    expect(fetchCardImageAssetByOracleId).toHaveBeenCalledTimes(1);
    await act(async () => resolveRemoteAsset?.({
      src: "remote-card",
      isRotated: false,
      rungs: undefined,
      semantic: {
        oracleId: "11111111-1111-4111-8111-111111111111",
        faceIndex: 0,
        alias: "card",
      },
    }));
    await waitFor(() => expect(result.current.src).toBe("metadata-installed"));
    expect(resolve.mock.calls.map(([request]) => request.allowRemote)).toEqual([false, true]);
    act(() => result.current.advanceFailedSource?.("metadata-installed"));
    expect(result.current.src).toBe("remote-card");
    act(() => result.current.advanceFailedSource?.("remote-card"));
    expect(result.current.src).toBeNull();
  });

  it("does not publish a deferred continuation after identity or offline policy changes", async () => {
    type RemoteAsset = {
      src: string;
      isRotated: boolean;
      rungs: undefined;
      semantic: { oracleId: string; faceIndex: number; alias: string };
    };
    const pending: Array<(asset: RemoteAsset) => void> = [];
    const fetchCardImageAssetByOracleId = vi.fn(() => new Promise<RemoteAsset>((resolve) => {
      pending.push(resolve);
    }));
    const resolve = vi.fn(async ({ allowRemote, remote }: {
      allowRemote: boolean;
      remote?: { src: string };
    }) => ({
      revision: "0",
      sources: allowRemote
        ? [{ kind: "remote" as const, src: remote!.src }, { kind: "fallback" as const, src: null }]
        : [{ kind: "fallback" as const, src: null }],
    }));
    vi.doMock("../../services/visualPacks/repository.ts", () => ({
      visualPackRepository: { currentRevision: () => "0", subscribe: () => () => {}, resolve },
    }));
    vi.doMock("../../services/scryfall.ts", () => ({
      deriveImageUrl: (url: string) => url,
      fetchCardImageAsset: vi.fn(),
      fetchCardImageAssetByOracleId,
      fetchTokenImageAssetByRef: vi.fn(),
      fetchTokenImageUrl: vi.fn(),
      findPrintingById: vi.fn(),
      getCardPrintings: vi.fn(),
      getCardPrintingsIfKnown: vi.fn(),
      imageUrlSize: vi.fn(() => null),
      isCardImageFlipLayoutSync: vi.fn(() => false),
      isCardImageRotatedSync: vi.fn(() => false),
      isLocaleArtReady: vi.fn(() => true),
      loadLocaleArt: vi.fn(),
      loadScryfallData: vi.fn().mockResolvedValue(null),
      resolveFaceIndexSync: vi.fn(() => null),
      resolveOracleIdSync: vi.fn(() => null),
      resolvePrintingImageUrl: vi.fn(),
    }));

    const { useConnectivityStore } = await import("../../stores/connectivityStore.ts");
    useConnectivityStore.setState({ forcedOffline: false, browserOnline: true });
    const { useCardImage } = await import("../useCardImage.ts");
    const { result, rerender } = renderHook(({ name }) => useCardImage(name, {
      oracleId: "11111111-1111-4111-8111-111111111111",
      faceName: "Card",
    }), { initialProps: { name: "First" } });

    await waitFor(() => expect(fetchCardImageAssetByOracleId).toHaveBeenCalledTimes(1));
    rerender({ name: "Second" });
    await waitFor(() => expect(fetchCardImageAssetByOracleId).toHaveBeenCalledTimes(2));
    act(() => useConnectivityStore.getState().setForcedOffline(true));
    await waitFor(() => expect(result.current.isLoading).toBe(false));
    await act(async () => {
      pending[0]({
        src: "stale-first",
        isRotated: false,
        rungs: undefined,
        semantic: { oracleId: "11111111-1111-4111-8111-111111111111", faceIndex: 0, alias: "first" },
      });
      pending[1]({
        src: "stale-second",
        isRotated: false,
        rungs: undefined,
        semantic: { oracleId: "11111111-1111-4111-8111-111111111111", faceIndex: 0, alias: "second" },
      });
    });
    expect(result.current.src).toBeNull();
    expect(result.current.isLoading).toBe(false);
    useConnectivityStore.setState({ forcedOffline: false, browserOnline: true });
  });

  it("does not coalesce remote work across a warmed synchronous oracle and face authority", async () => {
    type RemoteAsset = {
      src: string;
      isRotated: boolean;
      rungs: undefined;
      semantic: { oracleId: string; faceIndex: number; alias: string };
    };
    let derivedOracleId = "11111111-1111-4111-8111-111111111111";
    let derivedFaceIndex = 0;
    const pending: Array<(asset: RemoteAsset) => void> = [];
    const fetchCardImageAsset = vi.fn(() => new Promise<RemoteAsset>((resolve) => {
      pending.push(resolve);
    }));
    const resolve = vi.fn(async ({ allowRemote, remote }: {
      allowRemote: boolean;
      remote?: { src: string };
    }) => ({
      revision: "0",
      sources: allowRemote
        ? [{ kind: "remote" as const, src: remote!.src }, { kind: "fallback" as const, src: null }]
        : [{ kind: "fallback" as const, src: null }],
    }));
    vi.doMock("../../services/visualPacks/repository.ts", () => ({
      visualPackRepository: { currentRevision: () => "0", subscribe: () => () => {}, resolve },
    }));
    vi.doMock("../../services/scryfall.ts", () => ({
      deriveImageUrl: (url: string) => url,
      fetchCardImageAsset,
      fetchCardImageAssetByOracleId: vi.fn(),
      fetchTokenImageAssetByRef: vi.fn(),
      fetchTokenImageUrl: vi.fn(),
      findPrintingById: vi.fn(),
      getCardPrintings: vi.fn(),
      getCardPrintingsIfKnown: vi.fn(),
      imageUrlSize: vi.fn(() => null),
      isCardImageFlipLayoutSync: vi.fn(() => false),
      isCardImageRotatedSync: vi.fn(() => false),
      isLocaleArtReady: vi.fn(() => true),
      loadLocaleArt: vi.fn(),
      loadScryfallData: vi.fn().mockResolvedValue(null),
      resolveFaceIndexSync: vi.fn(() => derivedFaceIndex),
      resolveOracleIdSync: vi.fn(() => derivedOracleId),
      resolvePrintingImageUrl: vi.fn(),
    }));

    const { useConnectivityStore } = await import("../../stores/connectivityStore.ts");
    useConnectivityStore.setState({ forcedOffline: false, browserOnline: true });
    const { useCardImage } = await import("../useCardImage.ts");
    const { result, rerender } = renderHook(({ tick }) => {
      void tick;
      return useCardImage("Card", { faceName: "Card", faceIndex: 0 });
    }, { initialProps: { tick: 0 } });

    await waitFor(() => expect(fetchCardImageAsset).toHaveBeenCalledTimes(1));
    derivedOracleId = "22222222-2222-4222-8222-222222222222";
    derivedFaceIndex = 1;
    rerender({ tick: 1 });
    await waitFor(() => expect(fetchCardImageAsset).toHaveBeenCalledTimes(2));
    await act(async () => pending[0]({
      src: "stale-derived",
      isRotated: false,
      rungs: undefined,
      semantic: { oracleId: "11111111-1111-4111-8111-111111111111", faceIndex: 0, alias: "card" },
    }));
    expect(result.current.src).toBeNull();
    expect(result.current.isLoading).toBe(true);
    await act(async () => pending[1]({
      src: "fresh-derived",
      isRotated: false,
      rungs: undefined,
      semantic: { oracleId: "22222222-2222-4222-8222-222222222222", faceIndex: 1, alias: "card" },
    }));
    await waitFor(() => expect(result.current.src).toBe("fresh-derived"));
  });

  it("synchronously gates a settled source when a same-length art chain is reordered", async () => {
    const fetchCardImageAssetByOracleId = vi.fn()
      .mockResolvedValueOnce({
        src: "old-chain-source",
        isRotated: false,
        rungs: undefined,
        semantic: { oracleId: "11111111-1111-4111-8111-111111111111", faceIndex: 0, alias: "card" },
      })
      .mockResolvedValueOnce({
        src: "new-chain-source",
        isRotated: false,
        rungs: undefined,
        semantic: { oracleId: "11111111-1111-4111-8111-111111111111", faceIndex: 0, alias: "card" },
      });
    const resolve = vi.fn(async ({ allowRemote, remote }: {
      allowRemote: boolean;
      remote?: { src: string };
    }) => ({
      revision: "0",
      sources: allowRemote
        ? [{ kind: "remote" as const, src: remote!.src }, { kind: "fallback" as const, src: null }]
        : [{ kind: "fallback" as const, src: null }],
    }));
    vi.doMock("../../services/visualPacks/repository.ts", () => ({
      visualPackRepository: { currentRevision: () => "0", subscribe: () => () => {}, resolve },
    }));
    vi.doMock("../../services/scryfall.ts", () => ({
      deriveImageUrl: (url: string) => url,
      fetchCardImageAsset: vi.fn(),
      fetchCardImageAssetByOracleId,
      fetchTokenImageAssetByRef: vi.fn(),
      fetchTokenImageUrl: vi.fn(),
      findPrintingById: vi.fn(),
      getCardPrintings: vi.fn(() => new Promise(() => {})),
      getCardPrintingsIfKnown: vi.fn(() => new Promise(() => {})),
      imageUrlSize: vi.fn(() => null),
      isCardImageFlipLayoutSync: vi.fn(() => false),
      isCardImageRotatedSync: vi.fn(() => false),
      isLocaleArtReady: vi.fn(() => true),
      loadLocaleArt: vi.fn(),
      loadScryfallData: vi.fn().mockResolvedValue(null),
      resolveFaceIndexSync: vi.fn(() => null),
      resolveOracleIdSync: vi.fn(() => null),
      resolvePrintingImageUrl: vi.fn(),
    }));

    const { useConnectivityStore } = await import("../../stores/connectivityStore.ts");
    const { usePreferencesStore } = await import("../../stores/preferencesStore.ts");
    useConnectivityStore.setState({ forcedOffline: false, browserOnline: true });
    usePreferencesStore.getState().setArtChain([{ type: "newest" }, { type: "oldest" }]);
    const { useCardImage } = await import("../useCardImage.ts");
    const { result } = renderHook(() => useCardImage("Card", {
      oracleId: "11111111-1111-4111-8111-111111111111",
      faceName: "Card",
    }));

    await waitFor(() => expect(result.current.src).toBe("old-chain-source"));
    act(() => usePreferencesStore.getState().setArtChain([{ type: "oldest" }, { type: "newest" }]));
    expect(result.current.src).toBeNull();
    expect(result.current.isLoading).toBe(true);
    await waitFor(() => expect(result.current.src).toBe("new-chain-source"));
    usePreferencesStore.getState().setArtChain([]);
  });

  it("treats same-length art-chain replacements as a new continuation generation", async () => {
    type RemoteAsset = {
      src: string;
      isRotated: boolean;
      rungs: undefined;
      semantic: { oracleId: string; faceIndex: number; alias: string };
    };
    const pending: Array<(asset: RemoteAsset) => void> = [];
    const fetchCardImageAssetByOracleId = vi.fn(() => new Promise<RemoteAsset>((resolve) => {
      pending.push(resolve);
    }));
    const resolve = vi.fn(async ({ allowRemote, remote }: {
      allowRemote: boolean;
      remote?: { src: string };
    }) => ({
      revision: "0",
      sources: allowRemote
        ? [{ kind: "remote" as const, src: remote!.src }, { kind: "fallback" as const, src: null }]
        : [{ kind: "fallback" as const, src: null }],
    }));
    vi.doMock("../../services/visualPacks/repository.ts", () => ({
      visualPackRepository: { currentRevision: () => "0", subscribe: () => () => {}, resolve },
    }));
    vi.doMock("../../services/scryfall.ts", () => ({
      deriveImageUrl: (url: string) => url,
      fetchCardImageAsset: vi.fn(),
      fetchCardImageAssetByOracleId,
      fetchTokenImageAssetByRef: vi.fn(),
      fetchTokenImageUrl: vi.fn(),
      findPrintingById: vi.fn(),
      getCardPrintings: vi.fn(() => new Promise(() => {})),
      getCardPrintingsIfKnown: vi.fn(() => new Promise(() => {})),
      imageUrlSize: vi.fn(() => null),
      isCardImageFlipLayoutSync: vi.fn(() => false),
      isCardImageRotatedSync: vi.fn(() => false),
      isLocaleArtReady: vi.fn(() => true),
      loadLocaleArt: vi.fn(),
      loadScryfallData: vi.fn().mockResolvedValue(null),
      resolveFaceIndexSync: vi.fn(() => null),
      resolveOracleIdSync: vi.fn(() => null),
      resolvePrintingImageUrl: vi.fn(),
    }));

    const { useConnectivityStore } = await import("../../stores/connectivityStore.ts");
    const { usePreferencesStore } = await import("../../stores/preferencesStore.ts");
    useConnectivityStore.setState({ forcedOffline: false, browserOnline: true });
    usePreferencesStore.getState().setArtChain([{ type: "newest" }]);
    const { useCardImage } = await import("../useCardImage.ts");
    const { result } = renderHook(() => useCardImage("Card", {
      oracleId: "11111111-1111-4111-8111-111111111111",
      faceName: "Card",
    }));

    await waitFor(() => expect(fetchCardImageAssetByOracleId).toHaveBeenCalledTimes(1));
    act(() => usePreferencesStore.getState().setArtChain([{ type: "oldest" }]));
    await waitFor(() => expect(fetchCardImageAssetByOracleId).toHaveBeenCalledTimes(2));
    await act(async () => {
      pending[0]({
        src: "old-chain",
        isRotated: false,
        rungs: undefined,
        semantic: { oracleId: "11111111-1111-4111-8111-111111111111", faceIndex: 0, alias: "card" },
      });
      pending[1]({
        src: "new-chain",
        isRotated: false,
        rungs: undefined,
        semantic: { oracleId: "11111111-1111-4111-8111-111111111111", faceIndex: 0, alias: "card" },
      });
    });
    await waitFor(() => expect(result.current.src).toBe("new-chain"));
    usePreferencesStore.getState().setArtChain([]);
    useConnectivityStore.setState({ forcedOffline: false, browserOnline: true });
  });

  // Regression anchor for the art-selection chain. Before these, the suite
  // configured only an EMPTY `artChain`, so `applyChain`/`applyChainEntry`
  // could be changed arbitrarily without a single test turning red. They must
  // stay at the `useCardImage` level: an extracted-function unit test asserts
  // the extracted function against itself and cannot show that the hook still
  // reaches it.
  describe("art precedence", () => {
    // Real Eternal Witness printing rows (`WITNESS_ROWS`): aa2 13 is the newest,
    // sld 1522★ the first borderless, sld 1522 its plain neighbour, 2x2 368 the
    // only 2x2, puma U16 the only extended art, wc04 jn86 a gold-border pin and
    // 5dn 86 the oldest, so every expectation below distinguishes the entry
    // under test from its neighbours. The scryfall-data face URL is a printing
    // outside the subset, so "the chain did nothing" is also distinguishable.
    const normalOf = (index: number) => WITNESS_ROWS[index].faces[0].normal;
    const WC04_PIN = WITNESS_ROWS[5].id;
    const SLD_1522 = { setCode: "SLD", collectorNumber: "1522" };

    it("retries art selection after a transient printings failure instead of caching no printings", async () => {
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
      let releaseCatalog!: () => void;
      const catalogGate = new Promise<void>((resolve) => { releaseCatalog = resolve; });
      let shardAttempts = 0;
      const served = printingsFixtureFetch({ [WITNESS_ORACLE]: WITNESS_ROWS }, (url) =>
        url === "/scryfall-data.json" ? jsonResponse({ "eternal witness": WITNESS_DATA }) : jsonResponse({}));
      const fetchMock = vi.fn(async (url: string) => {
        if (url === "/scryfall-data.json") {
          await catalogGate;
          return jsonResponse({ "eternal witness": WITNESS_DATA });
        }
        if (url.includes("scryfall-printings-shard-")) {
          shardAttempts += 1;
          if (shardAttempts === 1) return new Response(null, { status: 503 });
        }
        return served(url);
      });
      vi.stubGlobal("fetch", fetchMock);

      const { usePreferencesStore } = await import("../../stores/preferencesStore");
      usePreferencesStore.getState().clearAllArtOverrides();
      usePreferencesStore.getState().setArtChain([
        { type: "set", setCode: "2x2", label: "Double Masters 2022" },
      ]);

      const { useCardImage } = await import("../useCardImage");
      const { result } = renderHook(() =>
        useCardImage("Eternal Witness", { oracleId: WITNESS_ORACLE }));
      await waitFor(() => expect(shardAttempts).toBe(1));
      // Let the failed read settle before releasing the catalog so the post-
      // metadata override attempt is a genuine retry, not a coalesced read.
      await act(async () => {
        for (let index = 0; index < 10; index += 1) await Promise.resolve();
      });
      releaseCatalog();

      await waitFor(() => expect(result.current.src).toBe(normalOf(3)));
      expect(shardAttempts).toBe(2);
      expect(calledUrls(fetchMock)).not.toContain("/scryfall-printings.json");
      usePreferencesStore.getState().setArtChain([]);
    });

    it("walks past a chain entry that matches no printing and applies the next one", async () => {
      const fetchMock = stubWitnessPrintings();

      const { usePreferencesStore } = await import("../../stores/preferencesStore");
      usePreferencesStore.getState().clearAllArtOverrides();
      usePreferencesStore.getState().setArtChain([
        { type: "set", setCode: "zzz", label: "Nonexistent Set" },
        { type: "prefer_borderless" },
      ]);

      const { useCardImage } = await import("../useCardImage");
      const { result } = renderHook(() => useCardImage("Eternal Witness"));

      await waitFor(() => expect(result.current.src).toBe(normalOf(1)));
      expectShardOnly(fetchMock);
    });

    it("honors a set entry ahead of the rest of the chain", async () => {
      const fetchMock = stubWitnessPrintings();

      const { usePreferencesStore } = await import("../../stores/preferencesStore");
      usePreferencesStore.getState().clearAllArtOverrides();
      usePreferencesStore.getState().setArtChain([
        { type: "set", setCode: "2x2", label: "Double Masters 2022" },
        { type: "prefer_borderless" },
      ]);

      const { useCardImage } = await import("../useCardImage");
      const { result } = renderHook(() => useCardImage("Eternal Witness"));

      await waitFor(() => expect(result.current.src).toBe(normalOf(3)));
      expectShardOnly(fetchMock);
    });

    it("resolves a source_printing chain entry from the deck's printing", async () => {
      const fetchMock = stubWitnessPrintings();

      const { usePreferencesStore } = await import("../../stores/preferencesStore");
      usePreferencesStore.getState().clearAllArtOverrides();
      // `newest` sits behind `source_printing` and would pick aa2, so an sld
      // 1522 result can only come from the source-printing entry consuming the
      // caller's `sourcePrinting` (and not its starred neighbour 1522★).
      usePreferencesStore.getState().setArtChain([
        { type: "source_printing" },
        { type: "newest" },
      ]);

      const { useCardImage } = await import("../useCardImage");
      const { result } = renderHook(() =>
        useCardImage("Eternal Witness", { sourcePrinting: SLD_1522 })
      );

      await waitFor(() => expect(result.current.src).toBe(normalOf(2)));
      expectShardOnly(fetchMock);
    });

    // Precedence branch 4: with an EMPTY chain, a `sourcePrinting` still wins
    // over the canonical scryfall-data art. This is the default configuration,
    // so any planner that models only the chain disagrees with the renderer
    // for every default-config user.
    it("uses the source printing when the chain is empty", async () => {
      const fetchMock = stubWitnessPrintings();

      const { usePreferencesStore } = await import("../../stores/preferencesStore");
      usePreferencesStore.getState().clearAllArtOverrides();
      usePreferencesStore.getState().setArtChain([]);

      const { useCardImage } = await import("../useCardImage");
      const { result } = renderHook(() =>
        useCardImage("Eternal Witness", { sourcePrinting: SLD_1522 })
      );

      await waitFor(() => expect(result.current.src).toBe(normalOf(2)));
      expectShardOnly(fetchMock);
    });

    it("uses the set's one printing for a set-only source", async () => {
      const fetchMock = stubWitnessPrintings();

      const { usePreferencesStore } = await import("../../stores/preferencesStore");
      usePreferencesStore.getState().clearAllArtOverrides();
      usePreferencesStore.getState().setArtChain([]);

      const { useCardImage } = await import("../useCardImage");
      const { result } = renderHook(() =>
        useCardImage("Eternal Witness", { sourcePrinting: { setCode: "wc04" } })
      );

      await waitFor(() => expect(result.current.src).toBe(normalOf(5)));
      expectShardOnly(fetchMock);
    });

    // Precedence branch 2: a per-card override outranks the whole chain.
    it("prefers an art override over the chain", async () => {
      const fetchMock = stubWitnessPrintings();

      const { usePreferencesStore } = await import("../../stores/preferencesStore");
      usePreferencesStore.getState().clearAllArtOverrides();
      usePreferencesStore.getState().setArtChain([{ type: "prefer_borderless" }]);
      usePreferencesStore.getState().setArtOverride(WITNESS_ORACLE, {
        scryfallId: WC04_PIN,
        setCode: "wc04",
        collectorNumber: "jn86",
      });

      const { useCardImage } = await import("../useCardImage");
      const { result } = renderHook(() => useCardImage("Eternal Witness"));

      await waitFor(() => expect(result.current.src).toBe(normalOf(5)));
      expectShardOnly(fetchMock);
      usePreferencesStore.getState().clearAllArtOverrides();
    });

    // Pins the renderer's behavior that `services/artSelection.ts` must model:
    // `else if (artOverrides[oracleId])` gates on key PRESENCE, so a pin whose
    // scryfallId is no longer in the printings data consumes the branch and
    // yields no override URL — but with an EMPTY chain the async path is still
    // handed the source printing, so the deck's art is what renders. Neither
    // the canonical art nor nothing.
    it("still shows the deck's printing when a stale art override resolves to no printing", async () => {
      const fetchMock = stubWitnessPrintings();

      const { usePreferencesStore } = await import("../../stores/preferencesStore");
      usePreferencesStore.getState().clearAllArtOverrides();
      usePreferencesStore.getState().setArtChain([]);
      usePreferencesStore.getState().setArtOverride(WITNESS_ORACLE, {
        scryfallId: "00000000-0000-4000-8000-000000000000",
        setCode: "xxx",
        collectorNumber: "1",
      });

      const { useCardImage } = await import("../useCardImage");
      const { result } = renderHook(() =>
        useCardImage("Eternal Witness", { sourcePrinting: SLD_1522 })
      );

      await waitFor(() => expect(result.current.src).toBe(normalOf(2)));
      expectShardOnly(fetchMock);
      usePreferencesStore.getState().clearAllArtOverrides();
    });

    it.each([
      { name: "a newest chain picks the newest printing", chain: [{ type: "newest" }], expected: normalOf(0) },
      { name: "an oldest chain picks the earliest release", chain: [{ type: "oldest" }], expected: normalOf(6) },
      { name: "a prefer_extended chain picks the extended-art printing", chain: [{ type: "prefer_extended" }], expected: normalOf(4) },
      {
        name: "a scryfallId prop outranks the chain",
        chain: [{ type: "prefer_borderless" }],
        scryfallId: WC04_PIN,
        expected: normalOf(5),
      },
    ] satisfies { name: string; chain: ArtChainEntry[]; scryfallId?: string; expected: ReturnType<typeof normalOf> }[])(
      "$name",
      async ({ chain, scryfallId, expected }) => {
        const fetchMock = stubWitnessPrintings();

        const { usePreferencesStore } = await import("../../stores/preferencesStore");
        usePreferencesStore.getState().clearAllArtOverrides();
        usePreferencesStore.getState().setArtChain(chain);

        const { useCardImage } = await import("../useCardImage");
        const { result } = renderHook(() => useCardImage("Eternal Witness", { scryfallId }));

        await waitFor(() => expect(result.current.src).toBe(expected));
        expectShardOnly(fetchMock);
      },
    );

    it("shows the canonical art and reads no printings file when no preference applies", async () => {
      const fetchMock = stubWitnessPrintings();

      const { usePreferencesStore } = await import("../../stores/preferencesStore");
      usePreferencesStore.getState().clearAllArtOverrides();
      usePreferencesStore.getState().setArtChain([]);

      const { useCardImage } = await import("../useCardImage");
      const { result } = renderHook(() => useCardImage("Eternal Witness"));

      await waitFor(() => expect(result.current.src).toBe(WITNESS_DATA.faces[0].normal));
      expect(fetchMock).toHaveBeenCalledWith("/scryfall-data.json");
      expect(calledUrls(fetchMock).filter((url) => url.startsWith("/scryfall-printings"))).toEqual([]);
    });
  });

  it("resolves art from the oracle id alone when the card has no name (#8293)", async () => {
    // CR 709.5 + CR 709.5d: a copy of a Room enters with neither half
    // unlocked and so has no name, but its `printed_ref` still points at the
    // printing. The empty name alone must not short-circuit the lookup — the
    // bail-out requires the oracle id and the token ref to be absent too.
    const fetchCardImageAsset = vi.fn();
    const fetchCardImageAssetByOracleId = vi.fn().mockResolvedValue({
      src: "https://img.example/greenhouse.jpg",
      isRotated: false,
      source: { kind: "remote", src: "https://img.example/greenhouse.jpg" },
      semantic: { oracleId: "greenhouse-oracle", faceIndex: 0 },
    });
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
    vi.doMock("../../services/scryfall.ts", () => ({
      deriveImageUrl: (url: string) => url,
      fetchCardImageAsset,
      fetchCardImageAssetByOracleId,
      fetchCardImageByOracleId: vi.fn(),
      fetchCardImageUrl: vi.fn(),
      fetchTokenImageAssetByRef: vi.fn(),
      fetchTokenImageUrl: vi.fn(),
      findPrintingById: vi.fn(),
      getCardPrintings: vi.fn().mockResolvedValue([]),
      getCardPrintingsIfKnown: vi.fn().mockResolvedValue([]),
      imageUrlSize: vi.fn().mockReturnValue(null),
      isCardImageFlipLayoutSync: vi.fn().mockReturnValue(false),
      isCardImageRotatedSync: vi.fn().mockReturnValue(false),
      isLocaleArtReady: vi.fn().mockReturnValue(true),
      loadLocaleArt: vi.fn().mockResolvedValue(new Map()),
      loadScryfallData: vi.fn().mockResolvedValue(null),
      resolveFaceIndexSync: vi.fn().mockReturnValue(null),
      resolveOracleIdSync: vi.fn().mockReturnValue(null),
      resolvePrintingImageUrl: vi.fn(),
    }));

    const { useCardImage } = await import("../useCardImage");
    const { result } = renderHook(() =>
      useCardImage("", { size: "normal", oracleId: "greenhouse-oracle", faceName: "Greenhouse" }),
    );

    await waitFor(() => expect(result.current.src).toBe("https://img.example/greenhouse.jpg"));
    expect(fetchCardImageAssetByOracleId).toHaveBeenCalledWith(
      "greenhouse-oracle",
      "Greenhouse",
      "normal",
    );
    expect(fetchCardImageAsset).not.toHaveBeenCalled();
  });
});
