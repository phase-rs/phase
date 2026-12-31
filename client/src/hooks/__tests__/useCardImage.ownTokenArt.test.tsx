import { existsSync } from "node:fs";
import { resolve } from "node:path";

import { renderHook, waitFor } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

/** The token lookup, with the Scryfall search answering as `search` does. */
async function renderToken(name: string, search: () => Promise<string>, hasAbilities?: boolean) {
  const fetchTokenImageUrl = vi.fn(search);
  vi.doMock("../../services/scryfall.ts", () => ({
    deriveImageUrl: (url: string) => url,
    fetchCardImageAsset: vi.fn(),
    fetchCardImageAssetByOracleId: vi.fn(),
    fetchCardImageByOracleId: vi.fn(),
    fetchCardImageUrl: vi.fn(),
    fetchTokenImageAssetByRef: vi.fn().mockResolvedValue(null),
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
  const tokenFilters = hasAbilities === undefined ? undefined : { hasAbilities };
  const hook = renderHook(() => useCardImage(name, { isToken: true, tokenFilters }));
  await waitFor(() => expect(fetchTokenImageUrl).toHaveBeenCalled());
  await waitFor(() => expect(hook.result.current.isLoading).toBe(false));
  return hook.result;
}

const noPrinting = () => Promise.reject(new Error("No token image found"));

describe("a token with no official printing", () => {
  beforeEach(() => {
    vi.resetModules();
  });

  afterEach(() => {
    vi.doUnmock("../../services/scryfall.ts");
  });

  it("shows our Banana", async () => {
    const result = await renderToken("Banana", noPrinting);

    await waitFor(() => expect(result.current.src).toBe("/token-art/banana.webp"));
    expect(existsSync(resolve(__dirname, "../../../public/token-art/banana.webp"))).toBe(true);
  });

  it("shows our Banana offline, where no lookup runs", async () => {
    const { useConnectivityStore } = await import("../../stores/connectivityStore.ts");
    useConnectivityStore.setState({ browserOnline: false });
    const { useCardImage } = await import("../useCardImage");

    const { result } = renderHook(() => useCardImage("Banana", { isToken: true }));

    await waitFor(() => expect(result.current.src).toBe("/token-art/banana.webp"));
  });

  it("leaves a creature that only shares the name as a text tile", async () => {
    const { ownTokenArt } = await import("../../services/ownTokenArt.ts");

    expect(ownTokenArt("Banana", null, true)).toBe("/token-art/banana.webp");
    expect(ownTokenArt("Banana", 1, true)).toBeNull();
  });

  // A token may be named anything, an object property's name included.
  it("finds nothing for a token named Constructor", async () => {
    const { ownTokenArt } = await import("../../services/ownTokenArt.ts");

    expect(ownTokenArt("Constructor", null, true)).toBeNull();
  });

  // A custom artifact named Banana with no rules of its own is not Kibo's.
  it("leaves a plain artifact that only shares the name as a text tile", async () => {
    const result = await renderToken("Banana", noPrinting, false);

    expect(result.current.src).toBeNull();
  });

  it("stays a text tile when we have drawn nothing for it", async () => {
    const result = await renderToken("Camarid", noPrinting);

    expect(result.current.src).toBeNull();
  });

  // The day a Banana is printed, the search finds it first.
  it("shows an official printing when the search finds one", async () => {
    const result = await renderToken("Banana", () => Promise.resolve("https://cards.example/banana.jpg"));

    await waitFor(() => expect(result.current.src).toBe("https://cards.example/banana.jpg"));
  });
});
