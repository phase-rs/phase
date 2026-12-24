// The per-card printing consumers read one oracle's printings shard through
// `getCardPrintings` and choose the same printing the full catalog gave them:
// deck submission, the printing picker and the deck builder's finish printing.
// `scryfall.ts` stays real; only the engine adapter and runtime are doubled.
import { cleanup, render, renderHook, waitFor } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import { printingsFixtureFetch } from "./printingsFixture.ts";
import { WITNESS_DATA, WITNESS_ORACLE, WITNESS_ROWS } from "./realPrintingsFixtures.ts";

vi.mock("../../adapter/wasm-adapter", () => ({
  getSharedAdapter: () => ({
    getCardFaceData: async (name: string) => ({ name, round_trip_name: name, scryfall_oracle_id: WITNESS_ORACLE }),
    checkDeckPrintingsBounds: vi.fn(async () => undefined),
    resolveDeckPrintingFinishes: async () => [],
  }),
}));
vi.mock("../engineRuntime", () => ({ deckSupplyForFormat: async () => "HostPile" }));
// No pack is installed: every image is the remote source the hook resolved.
vi.mock("../visualPacks/repository.ts", () => ({
  visualPackRepository: {
    currentRevision: () => "0",
    subscribe: () => () => {},
    resolve: async ({ remote }: { remote: { src: string } }) => ({
      revision: "0",
      sources: [{ kind: "remote" as const, src: remote.src }, { kind: "fallback" as const, src: null }],
    }),
  },
}));

const SHARD = "/scryfall-printings-shard-3.json";
const FULL_CATALOG = "/scryfall-printings.json";

let fetchMock: ReturnType<typeof vi.fn>;

/** The oracle's shard was read, and the full catalog never was. */
function expectShardOnly() {
  const urls = fetchMock.mock.calls.map(([input]) => String(input));
  expect(urls).toContain(SHARD);
  expect(urls).not.toContain(FULL_CATALOG);
}

beforeEach(() => {
  // A fresh module graph per test: a resident list from an earlier test would
  // answer without a fetch and make the network assertions vacuous.
  vi.resetModules();
  fetchMock = vi.fn(printingsFixtureFetch({ [WITNESS_ORACLE]: WITNESS_ROWS }, (url) =>
    url === "/scryfall-data.json"
      ? Response.json({ "eternal witness": WITNESS_DATA, [WITNESS_ORACLE]: WITNESS_DATA })
      : Response.json({})));
  vi.stubGlobal("fetch", fetchMock);
});

afterEach(() => {
  cleanup();
  vi.unstubAllGlobals();
});

describe("deck submission reads printings from the oracle's shard", () => {
  it("selects the newest printing for a newest art chain", async () => {
    const { submitDeckList } = await import("../deckSubmission.ts");

    const submitted = await submitDeckList(
      { main_deck: ["Eternal Witness", "Eternal Witness"], sideboard: [] },
      { artChain: [{ type: "newest" }], artOverrides: {} },
    );

    expect(submitted.printings).toEqual([
      { section: "main_deck", name: "Eternal Witness", count: 2, printing: { set_code: "aa2", collector_number: "13" } },
    ]);
    expectShardOnly();
  });

  it("keeps an imported source printing, not its starred neighbour", async () => {
    const { submitParsedDeck } = await import("../deckSubmission.ts");
    const { detectAndParseDeck } = await import("../deckParser.ts");

    const submitted = await submitParsedDeck(
      detectAndParseDeck("Deck\n2 Eternal Witness (SLD) 1522"),
      { artChain: [], artOverrides: {} },
    );

    expect(submitted.printings?.map(({ printing }) => [printing.set_code, printing.collector_number]))
      .toEqual([["sld", "1522"]]);
    expectShardOnly();
  });

  it("honors a pinned printing override", async () => {
    const { submitDeckList } = await import("../deckSubmission.ts");
    const pinned = WITNESS_ROWS[5];

    const submitted = await submitDeckList(
      { main_deck: ["Eternal Witness"], sideboard: [] },
      {
        artChain: [],
        artOverrides: {
          [WITNESS_ORACLE]: { scryfallId: pinned.id, setCode: pinned.set, collectorNumber: pinned.collector_number },
        },
      },
    );

    expect(submitted.printings?.map(({ printing }) => [printing.set_code, printing.collector_number]))
      .toEqual([["wc04", "jn86"]]);
    expectShardOnly();
  });
});

describe("the printing picker reads printings from the oracle's shard", () => {
  it("lists every printing of the card", async () => {
    const { PrintingPickerModal } = await import("../../components/deck-builder/PrintingPickerModal.tsx");

    render(<PrintingPickerModal cardName="Eternal Witness" oracleId={WITNESS_ORACLE} onClose={() => {}} />);

    await waitFor(() => expect(document.body.querySelectorAll("img")).toHaveLength(WITNESS_ROWS.length));
    expectShardOnly();
  });
});

describe("the deck builder's finish printing reads printings from the oracle's shard", () => {
  it("resolves an imported source printing", async () => {
    const { useFinishPrinting } = await import("../../components/deck-builder/deckGrouping.ts");
    const entry = { name: "Eternal Witness", count: 1, sourcePrinting: { setCode: "SLD", collectorNumber: "1522" } };

    const { result } = renderHook(() => useFinishPrinting(entry, WITNESS_ORACLE));

    await waitFor(() => expect(result.current.art?.id).toBe("362b72b5-4f63-43e2-bd09-4398b6aef5f3"));
    expectShardOnly();
  });
});
