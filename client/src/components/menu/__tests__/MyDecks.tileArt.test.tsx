// My Decks tile art through the real `useCardImage` and the deck-entry hooks
// (`MyDecks.test.tsx` mocks `useCardImage` at module level, so these rows live
// here). Every row asserts the tile's printing is answered from the per-oracle
// shard and that no whole-catalog file is requested.
import { cleanup, render, waitFor } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import { STORAGE_KEY_PREFIX } from "../../../constants/storage";
import type { ParsedDeck } from "../../../services/deckParser";
import { printingsFixtureFetch } from "../../../services/__tests__/printingsFixture";
import {
  SEEDSHIP_ORACLE,
  WITNESS_DATA,
  WITNESS_ORACLE,
  WITNESS_ROWS,
} from "../../../services/__tests__/realPrintingsFixtures";

vi.mock("../../../hooks/useBracketEstimate", () => ({
  useBracketEstimate: () => ({ estimate: null, loading: false, unsupported: false }),
}));
vi.mock("../../../adapter/wasm-adapter", () => ({ getSharedAdapter: () => ({}) }));
vi.mock("../../../hooks/useSetSymbols", () => ({
  useSetSymbol: () => ({ src: null, isLoading: false, advanceFailedSource: () => {} }),
}));
vi.mock("../../../services/deckCompatibility", async (importOriginal) => ({
  ...await importOriginal<typeof import("../../../services/deckCompatibility")>(),
  evaluateDeckCompatibilityBatch: vi.fn(async () => ({})),
}));
vi.mock("../../../hooks/useDecks", async (importOriginal) => ({
  ...await importOriginal<typeof import("../../../hooks/useDecks")>(),
  loadPreconDeckMap: vi.fn(async () => ({})),
  useDecks: () => ({ decks: null, status: "loading" as const }),
}));
vi.mock("../../../services/visualPacks/repository.ts", () => ({
  visualPackRepository: {
    currentRevision: () => "0",
    subscribe: () => () => {},
    resolve: async ({ remote }: { remote: { src: string } }) => ({
      revision: "0",
      sources: [{ kind: "remote" as const, src: remote.src }, { kind: "fallback" as const, src: null }],
    }),
  },
}));

// Seedship Agrarian (EOE 204): a single printing, absent from the printings catalog.
// jq -c '."seedship agrarian"' client/public/scryfall-data.json
const SEEDSHIP_DATA = {"oracle_id":"003d9c17-5d5c-469f-ad87-d78faf55e025","face_names":["seedship agrarian"],"faces":[{"normal":"https://cards.scryfall.io/normal/front/2/f/2fc7946d-37b0-4dc8-9daa-8d2204d8e4d2.jpg?1783905932","art_crop":"https://cards.scryfall.io/art_crop/front/2/f/2fc7946d-37b0-4dc8-9daa-8d2204d8e4d2.jpg?1783905932"}],"layout":"normal","name":"Seedship Agrarian","mana_cost":"{3}{G}","cmc":4.0,"type_line":"Creature — Insect Scientist","colors":["G"],"color_identity":["G"],"keywords":["Landfall"]};

const FULL = "/scryfall-printings.json";
const DATA = "/scryfall-data.json";

function stubFetch(failShard3 = false) {
  const helper = printingsFixtureFetch({ [WITNESS_ORACLE]: WITNESS_ROWS }, (url) => url === DATA
    ? Response.json({
      "eternal witness": WITNESS_DATA,
      [WITNESS_ORACLE]: WITNESS_DATA,
      "seedship agrarian": SEEDSHIP_DATA,
      [SEEDSHIP_ORACLE]: SEEDSHIP_DATA,
    })
    : new Response(null, { status: 404 }));
  const fetchMock = vi.fn(async (input: string | URL | Request) => {
    const url = typeof input === "string" ? input : input instanceof URL ? input.href : input.url;
    return failShard3 && url.endsWith("-shard-3.json") ? new Response(null, { status: 503 }) : helper(input);
  });
  vi.stubGlobal("fetch", fetchMock);
  return fetchMock;
}

function urls(fetchMock: ReturnType<typeof stubFetch>) {
  return fetchMock.mock.calls.map(([input]) => String(input));
}

async function mountTile(deck: ParsedDeck) {
  localStorage.setItem(`${STORAGE_KEY_PREFIX}Tile Deck`, JSON.stringify(deck));
  const { MyDecks } = await import("../MyDecks");
  return render(<MyDecks mode="manage" activeDeckName={null} onCreateDeck={vi.fn()} onEditDeck={vi.fn()} />);
}

async function expectTileArt(container: HTMLElement, expected: string) {
  await waitFor(
    () => expect(container.querySelector(`img[src="${expected}"]`)).not.toBeNull(),
    { timeout: 4000 },
  );
}

const WITNESS_CANONICAL = WITNESS_DATA.faces[0].art_crop;
const settle = () => new Promise((resolve) => setTimeout(resolve, 50));

describe("My Decks tile art without the whole printings catalog", () => {
  beforeEach(() => {
    vi.resetModules();
    localStorage.clear();
    vi.stubGlobal("IntersectionObserver", class {
      observe() {} disconnect() {} unobserve() {} takeRecords() { return []; }
    });
  });
  afterEach(() => {
    cleanup();
    vi.unstubAllGlobals();
  });

  it("T-1 shows an imported printing's art from its shard", async () => {
    const fetchMock = stubFetch();
    const { printingsShardUrl } = await import("../../../services/scryfall");
    const { container } = await mountTile({
      main: [{ name: "Eternal Witness", count: 1, sourcePrinting: { setCode: "SLD", collectorNumber: "1522" } }],
      sideboard: [],
    });
    await expectTileArt(container, WITNESS_ROWS[2].faces[0].art_crop!);
    await settle();
    expect(urls(fetchMock)).toContain(printingsShardUrl("3"));
    expect(urls(fetchMock)).not.toContain(FULL);
  });

  it("T-2 shows an explicit selection's art from its shard", async () => {
    const fetchMock = stubFetch();
    const { printingsShardUrl } = await import("../../../services/scryfall");
    const { container } = await mountTile({
      main: [{
        name: "Eternal Witness",
        count: 1,
        sourcePrinting: { setCode: "WC04", collectorNumber: "jn86", selection: "explicit" },
      }],
      sideboard: [],
    });
    await expectTileArt(container, WITNESS_ROWS[5].faces[0].art_crop!);
    await settle();
    expect(urls(fetchMock)).toContain(printingsShardUrl("3"));
    expect(urls(fetchMock)).not.toContain(FULL);
  });

  it("T-3 fetches no printings file for a tile with no source printing", async () => {
    const fetchMock = stubFetch();
    const { container } = await mountTile({ main: [{ name: "Eternal Witness", count: 1 }], sideboard: [] });
    await expectTileArt(container, WITNESS_CANONICAL);
    await settle();
    expect(urls(fetchMock)).toEqual([DATA]);
  });

  it("T-4 shows the canonical art, and never the full catalog, when the shard fails", async () => {
    const fetchMock = stubFetch(true);
    const { printingsShardUrl } = await import("../../../services/scryfall");
    const { container } = await mountTile({
      main: [{ name: "Eternal Witness", count: 1, sourcePrinting: { setCode: "SLD", collectorNumber: "1522" } }],
      sideboard: [],
    });
    await expectTileArt(container, WITNESS_CANONICAL);
    await settle();
    expect(container.querySelector(`img[src="${WITNESS_ROWS[2].faces[0].art_crop}"]`)).toBeNull();
    expect(urls(fetchMock)).toContain(printingsShardUrl("3"));
    expect(urls(fetchMock)).not.toContain(FULL);
  });
});
