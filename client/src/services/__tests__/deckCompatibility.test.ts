import { beforeEach, describe, expect, it, vi } from "vitest";

import type { ParsedDeck } from "../deckParser";

/**
 * CR 903.13f(3) reaches the deck-compatibility request. These rows drive the
 * real `evaluateDeckCompatibility`, so `buildRequest` and
 * `compatibilityCacheKey` both run unmocked; only the adapter is replaced, and
 * what it receives is the payload the engine worker would have received.
 *
 * Run with
 * `cd client && npx vitest run --coverage.enabled=false
 * src/services/__tests__/deckCompatibility.test.ts`.
 */

const adapterMock = vi.hoisted(() => ({
  cardDbLoaded: true,
  checkDeckCompatibility: vi.fn(),
  evaluateDeckFormatGate: vi.fn(),
}));

vi.mock("../../adapter/wasm-adapter", () => ({
  getSharedAdapter: () => adapterMock,
}));

const compatibleResult = () => ({
  standard: { compatible: true, reasons: [] },
  commander: { compatible: true, reasons: [] },
  bo3_ready: true,
  unknown_cards: [],
  selected_format_compatible: true,
  selected_format_reasons: [],
  color_identity: [],
  color_distribution: [],
});

const DECK: ParsedDeck = {
  main: [{ name: "Isamaru, Hound of Konda", count: 1 }, { name: "Plains", count: 59 }],
  sideboard: [],
  commander: ["Isamaru, Hound of Konda"],
};

/**
 * The four compatibility caches are module-scope `Map`s, so a fresh module
 * registry per test is what keeps one row's cached verdict out of the next
 * row's call count. Same `vi.resetModules()` + dynamic-import shape as
 * `loadRuntime` in client/src/services/__tests__/engineRuntime.test.ts.
 */
async function loadDeckCompatibility() {
  vi.resetModules();
  return import("../deckCompatibility.ts");
}

beforeEach(() => {
  adapterMock.cardDbLoaded = true;
  adapterMock.checkDeckCompatibility.mockReset();
  adapterMock.checkDeckCompatibility.mockImplementation(async () => compatibleResult());
  adapterMock.evaluateDeckFormatGate.mockReset();
  adapterMock.evaluateDeckFormatGate.mockImplementation(async () => ({ compatible: true, reasons: [] }));
});

describe("evaluateDeckCompatibility — CR 903.13f(3) draft set codes", () => {
  it("forwards a non-Commander request through a rejected adapter and retries it", async () => {
    adapterMock.cardDbLoaded = false;
    adapterMock.checkDeckCompatibility
      .mockRejectedValueOnce(new Error("CARD_DB worker rejected request"))
      .mockResolvedValueOnce(compatibleResult());
    const statuses: string[] = [];
    const { evaluateDeckCompatibility } = await loadDeckCompatibility();

    await expect(evaluateDeckCompatibility(DECK, {
      selectedFormat: null,
      draftSetCodes: ["TST"],
      onStatus: (status) => statuses.push(status),
    })).rejects.toThrow("CARD_DB worker rejected request");
    expect(statuses).toEqual(["loading-card-database", "checking-deck"]);
    expect(adapterMock.checkDeckCompatibility).toHaveBeenLastCalledWith(expect.objectContaining({
      selected_format: null,
      draft_set_codes: ["TST"],
    }));

    await expect(evaluateDeckCompatibility(DECK, {
      selectedFormat: null,
      draftSetCodes: ["TST"],
    })).resolves.toEqual(compatibleResult());
    expect(adapterMock.checkDeckCompatibility).toHaveBeenCalledTimes(2);
  });

  it("sends the drafted set codes on the request the adapter receives", async () => {
    const { evaluateDeckCompatibility } = await loadDeckCompatibility();

    await evaluateDeckCompatibility(DECK, {
      selectedFormat: "CommanderDraft",
      draftSetCodes: ["CMM"],
    });

    expect(adapterMock.checkDeckCompatibility).toHaveBeenCalledTimes(1);
    expect(adapterMock.checkDeckCompatibility).toHaveBeenCalledWith(
      expect.objectContaining({ draft_set_codes: ["CMM"] }),
    );
  });

  /**
   * The paired sibling, stated as an exact value rather than a bare negative:
   * constructed play passes no codes and the engine must see an empty list,
   * which is what its `#[serde(default)]` would have produced anyway.
   */
  it("sends an empty list when the caller passes no codes", async () => {
    const { evaluateDeckCompatibility } = await loadDeckCompatibility();

    await evaluateDeckCompatibility(DECK, { selectedFormat: "Commander" });

    expect(adapterMock.checkDeckCompatibility).toHaveBeenCalledWith(
      expect.objectContaining({ draft_set_codes: [] }),
    );
  });

  /**
   * Hostile fixture: the engine owns set-code matching, so the client forwards
   * the token exactly as the view published it. A client that upper-cased
   * would send something other than the literal here.
   */
  it("forwards a lowercase set code unchanged", async () => {
    const { evaluateDeckCompatibility } = await loadDeckCompatibility();

    await evaluateDeckCompatibility(DECK, {
      selectedFormat: "CommanderDraft",
      draftSetCodes: ["cmm"],
    });

    expect(adapterMock.checkDeckCompatibility).toHaveBeenCalledWith(
      expect.objectContaining({ draft_set_codes: ["cmm"] }),
    );
  });

  /**
   * The cache-separation row the comment in `compatibilityCacheKey` names.
   * The 1 -> 2 transition is the in-test positive reach guard for the "still
   * twice" negative that follows it: without it, a row where nothing was ever
   * cached would satisfy the negative too.
   */
  it("separates cached verdicts on the drafted set codes", async () => {
    const { evaluateDeckCompatibility } = await loadDeckCompatibility();

    await evaluateDeckCompatibility(DECK, {
      selectedFormat: "CommanderDraft",
      draftSetCodes: ["CMM"],
    });
    expect(adapterMock.checkDeckCompatibility).toHaveBeenCalledTimes(1);

    // Same deck, same format, different codes — a miss, because the key names
    // the codes.
    await evaluateDeckCompatibility(DECK, {
      selectedFormat: "CommanderDraft",
      draftSetCodes: [],
    });
    expect(adapterMock.checkDeckCompatibility).toHaveBeenCalledTimes(2);

    // Back to the first codes — a hit, so the two verdicts are held apart
    // rather than one having overwritten the other.
    await evaluateDeckCompatibility(DECK, {
      selectedFormat: "CommanderDraft",
      draftSetCodes: ["CMM"],
    });
    expect(adapterMock.checkDeckCompatibility).toHaveBeenCalledTimes(2);
  });

  /**
   * `summary_only` stays out of the key on purpose: a summary request reads a
   * full request's cached verdict. The final different-codes call is this row's
   * positive reach guard — it shows the count can still move.
   */
  it("lets a summary request read the full request's cached verdict", async () => {
    const { evaluateDeckCompatibility } = await loadDeckCompatibility();

    await evaluateDeckCompatibility(DECK, {
      selectedFormat: "CommanderDraft",
      draftSetCodes: ["CMM"],
    });
    expect(adapterMock.checkDeckCompatibility).toHaveBeenCalledTimes(1);

    await evaluateDeckCompatibility(DECK, {
      selectedFormat: "CommanderDraft",
      draftSetCodes: ["CMM"],
      summaryOnly: true,
    });
    expect(adapterMock.checkDeckCompatibility).toHaveBeenCalledTimes(1);

    await evaluateDeckCompatibility(DECK, {
      selectedFormat: "CommanderDraft",
      draftSetCodes: ["CLB", "CMM"],
      summaryOnly: true,
    });
    expect(adapterMock.checkDeckCompatibility).toHaveBeenCalledTimes(2);
  });
});

/**
 * CR 100.2b + CR 702.139b: a Cube configures its own minimum deck size, which
 * Yorion's "twenty cards more than the minimum deck size" reads. The session's
 * value reaches the engine request and keeps verdicts for different minimums
 * apart in the cache.
 */
describe("evaluateDeckCompatibility — Universes Beyond policy (issue #12701)", () => {
  it("sends the policy on the request and keeps verdicts apart in the cache", async () => {
    const { evaluateDeckCompatibility } = await loadDeckCompatibility();

    await evaluateDeckCompatibility(DECK, { selectedFormat: "Commander", universesBeyond: "banned" });
    expect(adapterMock.checkDeckCompatibility).toHaveBeenLastCalledWith(
      expect.objectContaining({ universes_beyond: "banned" }),
    );
    expect(adapterMock.checkDeckCompatibility).toHaveBeenCalledTimes(1);

    // No policy named -> explicit null (the engine falls back to the format config).
    await evaluateDeckCompatibility(DECK, { selectedFormat: "Commander" });
    expect(adapterMock.checkDeckCompatibility).toHaveBeenLastCalledWith(
      expect.objectContaining({ universes_beyond: null }),
    );
    expect(adapterMock.checkDeckCompatibility).toHaveBeenCalledTimes(2);

    // Back to banned: a cache hit, so the two policies cannot share one verdict.
    await evaluateDeckCompatibility(DECK, { selectedFormat: "Commander", universesBeyond: "banned" });
    expect(adapterMock.checkDeckCompatibility).toHaveBeenCalledTimes(2);
  });

  it("evaluateDeckFormatGate forwards the policy too", async () => {
    const { evaluateDeckFormatGate } = await loadDeckCompatibility();
    await evaluateDeckFormatGate(DECK, {
      selectedFormat: "Commander",
      universesBeyond: "banned",
    });
    expect(adapterMock.evaluateDeckFormatGate).toHaveBeenCalledWith(
      expect.objectContaining({ universes_beyond: "banned" }),
    );
  });
});

describe("evaluateDeckCompatibility — draft session minimum deck size", () => {
  const LIMITED_DECK: ParsedDeck = {
    main: [{ name: "Plains", count: 60 }],
    sideboard: [],
    companion: "Yorion, Sky Nomad",
  };

  it("sends the session minimum on the request the adapter receives", async () => {
    const { evaluateDeckCompatibility } = await loadDeckCompatibility();
    await evaluateDeckCompatibility(LIMITED_DECK, { selectedFormat: "Limited", minDeckSize: 50 });
    expect(adapterMock.checkDeckCompatibility).toHaveBeenCalledWith(
      expect.objectContaining({ min_deck_size: 50, companion: ["Yorion, Sky Nomad"] }),
    );
  });

  it("sends no minimum when the caller has none", async () => {
    const { evaluateDeckCompatibility } = await loadDeckCompatibility();
    await evaluateDeckCompatibility(LIMITED_DECK, { selectedFormat: "Limited" });
    expect(adapterMock.checkDeckCompatibility).toHaveBeenCalledWith(
      expect.objectContaining({ min_deck_size: null }),
    );
  });

  it("separates cached verdicts on the session minimum", async () => {
    const { evaluateDeckCompatibility } = await loadDeckCompatibility();
    await evaluateDeckCompatibility(LIMITED_DECK, { selectedFormat: "Limited", minDeckSize: 50 });
    await evaluateDeckCompatibility(LIMITED_DECK, { selectedFormat: "Limited", minDeckSize: 20 });
    expect(adapterMock.checkDeckCompatibility).toHaveBeenCalledTimes(2);
    await evaluateDeckCompatibility(LIMITED_DECK, { selectedFormat: "Limited", minDeckSize: 50 });
    expect(adapterMock.checkDeckCompatibility).toHaveBeenCalledTimes(2);
  });
});

it.each(["attraction_deck", "contraption_deck", "sticker_sheets"] as const)(
  "separates pending and cached registrations by %s",
  async (section) => {
    const { evaluateDeckCompatibility } = await loadDeckCompatibility();
    const first = { ...DECK, [section]: ["first"] };
    const second = { ...DECK, [section]: ["second"] };
    const options = { selectedFormat: "Freeform" } as const;
    const full = evaluateDeckCompatibility(first, options);
    const shared = evaluateDeckCompatibility(first, { ...options, summaryOnly: true });
    const different = evaluateDeckCompatibility(second, options);
    expect(adapterMock.checkDeckCompatibility).toHaveBeenCalledTimes(2);
    expect(adapterMock.checkDeckCompatibility).toHaveBeenLastCalledWith(expect.objectContaining({ [section]: ["second"] }));
    await Promise.all([full, shared, different]);
    await evaluateDeckCompatibility(first, options);
    await evaluateDeckCompatibility(second, options);
    expect(adapterMock.checkDeckCompatibility).toHaveBeenCalledTimes(2);
    await evaluateDeckCompatibility({ ...DECK, [section]: [] }, options);
    expect(adapterMock.checkDeckCompatibility).toHaveBeenCalledTimes(3);
  },
);
