import { useState } from "react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { act, cleanup, fireEvent, render, renderHook, screen, waitFor } from "@testing-library/react";

import type { CommanderCandidatesRequest } from "../../../services/engineRuntime";
import { CommanderPanel } from "../CommanderPanel";
import type { DeckEntry } from "../../../services/deckParser";
import type { ScryfallCard } from "../../../services/scryfall";
import type { GameFormat } from "../../../adapter/types";
import {
  evaluateDeckCompatibility,
  type DeckCompatibilityResult,
} from "../../../services/deckCompatibility";
import { getDeckMeta, STORAGE_KEY_PREFIX, loadSavedDeck, loadSavedDeckFormat, loadDeckOrigins, saveDeckOrigins } from "../../../constants/storage";

import {
  installFifoWebLocks,
  resetSavedDeckLibraryForTests,
  uninstallWebLocks,
} from "../../../test/helpers/webLocks";

const inference = vi.fn<(
  rows: readonly Pick<DeckEntry, "name" | "count">[],
  format?: GameFormat,
) => Promise<string | null>>();
const canonicalCardNames = vi.fn(async (names: string[]) => names);

const eligible = new Set<string>();
const partnerCandidates = vi.fn(async () => [] as string[]);
const cardDataCache = new Map<string, { name: string; cmc: number; color_identity: string[] }>();

const defaultOffers = async (request: CommanderCandidatesRequest) =>
  [...new Set(request.main_deck)].filter((name) => eligible.has(name) && !request.commander.includes(name));
const candidateQuery = vi.fn((request: CommanderCandidatesRequest, _composition: string) => defaultOffers(request));
const perName = vi.fn(async (name: string) => eligible.has(name));
const companionQuery = vi.fn(
  async (_request?: { main_deck?: string[]; companion?: string[] }) => [] as string[],
);
const formatGate = vi.fn(
  async (_deck?: { main: DeckEntry[]; commander?: unknown[] }) =>
    ({ compatible: true, reasons: [] as string[] }),
);
const signatureQuery = vi.fn(async (): Promise<import("../../../services/engineRuntime").SignatureSpellSelectionPolicy> => ({ type: "None" }));

function deferred<T>() {
  let resolve!: (value: T) => void;
  let reject!: (reason: Error) => void;
  const promise = new Promise<T>((yes, no) => { resolve = yes; reject = no; });
  return { promise, resolve, reject };
}

vi.mock("../../../services/engineRuntime", () => ({
  isCardCommanderEligibleForFormat: (name: string) => perName(name),
  commanderCandidates: (request: CommanderCandidatesRequest, composition: string) => candidateQuery(request, composition),
  commanderPartnerCandidates: (...args: unknown[]) =>
    (partnerCandidates as unknown as (...a: unknown[]) => Promise<string[]>)(...args),
  companionCandidates: (request: { main_deck?: string[]; companion?: string[] }) => companionQuery(request),
  inferCommander: (...args: Parameters<typeof inference>) => inference(...args),
  maxDeckCopies: vi.fn(async (name: string) => ["Forest", "Gandalf the Grey"].includes(name)
    ? { type: "Unlimited" }
    : { type: "Limited", data: 1 }),
  signatureSpellSelectionPolicy: () => signatureQuery(),
}));

vi.mock("../../../hooks/useDeckCardData", () => ({
  useDeckCardData: () => ({ cardDataCache, cacheCards: vi.fn() }),
}));

vi.mock("../../../hooks/useBracketEstimate", () => ({
  useBracketEstimate: () => ({ estimate: null, unsupported: true }),
}));

vi.mock("../../../hooks/useDecks", () => ({
  loadPreconDeckMap: vi.fn(async () => ({})),
}));

vi.mock("../../../services/deckCompatibility", () => ({
  evaluateDeckCompatibility: vi.fn(async () => null),
  evaluateDeckFormatGate: (...args: unknown[]) =>
    (formatGate as (...a: unknown[]) => Promise<unknown>)(...args),
}));

vi.mock("../../../adapter/wasm-adapter", () => ({
  getSharedAdapter: () => ({ canonicalCardNames }),
}));

import { useDeckBuilder } from "../useDeckBuilder";

/**
 * VM row 7 — CR 903.3. The designation "is not a characteristic of the object
 * ... it is an attribute of the card itself": a LABEL on one card, never a
 * removal of every copy. Designating one copy of a card the deck holds three of
 * must leave two.
 *
 * REVERT-PROBE: restore `prev.main.filter((e) => e.name !== cardName)` in
 * `handleSetCommander` and the first case finds NO `Legend` row in main at all.
 */
describe("useDeckBuilder — CR 903.3 designation accounting", () => {
  const LEGEND = "Legend";
  const OTHER = "Other Legend";

  function setup(format: GameFormat = "Commander") {
    return renderHook(() =>
      useDeckBuilder({
        format,
        onFormatChange: vi.fn(),
        searchFilters: {} as never,
      }),
    );
  }

  /** Install a main deck and wait for the panel and row answers. */
  async function withMain(
    result: { current: ReturnType<typeof useDeckBuilder> },
    main: DeckEntry[],
  ) {
    act(() => {
      result.current.handleImport({ main, sideboard: [] });
    });
    await waitFor(() => {
      // The tests click through both entrances, each with its own engine answer.
      expect(result.current.isCommanderEligible(LEGEND)).toBe(true);
      expect(result.current.commanderCandidateNames).toContain(LEGEND);
    });
  }

  function mainCount(
    result: { current: ReturnType<typeof useDeckBuilder> },
    name: string,
  ): number | undefined {
    return result.current.deck.main.find((e) => e.name === name)?.count;
  }

  beforeEach(() => {
    candidateQuery.mockReset().mockImplementation(defaultOffers);
    perName.mockReset().mockImplementation(async (name) => eligible.has(name));
    companionQuery.mockReset().mockResolvedValue([]);
    signatureQuery.mockReset().mockResolvedValue({ type: "None" });
    eligible.clear();
    eligible.add(LEGEND);
    eligible.add(OTHER);
    partnerCandidates.mockReset();
    partnerCandidates.mockResolvedValue([]);
    cardDataCache.clear();
    localStorage.clear();
  });

  afterEach(() => {
    cleanup();
  });

  it("edits only the selected printing and adds by name to the first row", async () => {
    const { result } = setup();
    const one = { count: 4, name: "Forest", sourcePrinting: { setCode: "one", collectorNumber: "276" } };
    const dmu = { count: 3, name: "Forest", sourcePrinting: { setCode: "dmu", collectorNumber: "277" } };
    const sideOne = { ...one, count: 2 };
    await act(async () => result.current.handleImport({ main: [one, dmu], sideboard: [sideOne] }));
    expect(result.current.deck.main).toEqual([one, dmu]);
    expect(result.current.cardCounts.get("Forest")).toBe(7);

    act(() => result.current.handleIncrementCard(dmu, "main"));
    expect(result.current.deck.main).toEqual([one, { ...dmu, count: 4 }]);
    act(() => result.current.handleRemoveCard(dmu, "main"));
    expect(result.current.deck.main).toEqual([one, dmu]);

    act(() => result.current.handleMoveCard(dmu, "main"));
    expect(result.current.deck.main).toEqual([one, { ...dmu, count: 2 }]);
    expect(result.current.deck.sideboard).toEqual([sideOne, { ...dmu, count: 1 }]);
    act(() => result.current.handleMoveCard(dmu, "sideboard"));
    expect(result.current.deck.main).toEqual([one, dmu]);
    expect(result.current.deck.sideboard).toEqual([sideOne]);

    act(() => result.current.handleAddCard({ name: "Forest" } as ScryfallCard));
    expect(result.current.deck.main).toEqual([{ ...one, count: 5 }, dmu]);
  });

  it("projects both printings and uses outside composition even for Commander Draft", async () => {
    const { result } = setup("CommanderDraft");
    const name = "Isamaru, Hound of Konda";
    const control = "Yargle, Glutton of Urborg";
    const first = { count: 1, name, sourcePrinting: { setCode: "chk", collectorNumber: "19" } };
    const second = { count: 1, name, sourcePrinting: { setCode: "j22", collectorNumber: "201" } };
    const other = { count: 1, name: control };
    eligible.add(name);
    candidateQuery.mockImplementation(async ({ commander }) => commander.length === 0 ? [name, control] : [control]);
    act(() => result.current.handleImport({ main: [first, second, other], sideboard: [] }));
    await waitFor(() => expect(result.current.commanderCandidateNames).toEqual([name, control]));
    expect(result.current.deck.main).toEqual([first, second, other]);
    expect(candidateQuery).toHaveBeenLastCalledWith(expect.objectContaining({
      main_deck: [name, name, control], commander: [], selected_format: "CommanderDraft",
    }), "commanders-outside");
    act(() => result.current.handleSetCommander(name));
    await waitFor(() => expect(result.current.commanderCandidateNames).toEqual([control]));
    expect(candidateQuery).toHaveBeenLastCalledWith(expect.objectContaining({
      main_deck: [name, control], commander: [name], selected_format: "CommanderDraft",
    }), "commanders-outside");

    const main = result.current.deck.main;
    expect(main).toEqual([second, other]);
    expect(result.current.isCommanderEligible(name)).toBe(true);
    await act(async () => result.current.handleSetCommander(name));
    expect(result.current.commanders).toEqual([name]);
    expect(result.current.deck.main).toEqual(main);
    expect(partnerCandidates).not.toHaveBeenCalled();
    await act(async () => result.current.handleSetCommander(second));
    expect(partnerCandidates).toHaveBeenCalled();
    expect(result.current.commanders).toEqual([name]);
    expect(result.current.deck.main).toEqual([other, first]);
  });

  it("publishes only the current candidate answer across A to B to A", async () => {
    const { result } = setup();
    const lateSuccess = deferred<string[]>();
    const lateFailure = deferred<string[]>();
    const latest = deferred<string[]>();
    const importName = (name: string) =>
      act(() => result.current.handleImport({ main: [{ name, count: 1 }], sideboard: [] }));
    importName(LEGEND);
    await waitFor(() => expect(result.current.commanderCandidateNames).toEqual([LEGEND]));
    candidateQuery.mockReturnValueOnce(lateSuccess.promise)
      .mockReturnValueOnce(lateFailure.promise).mockReturnValueOnce(latest.promise);
    importName(OTHER);
    expect(result.current.commanderCandidateNames).toBeNull();
    importName(LEGEND);
    expect(result.current.commanderCandidateNames).toBeNull();
    importName(OTHER);
    expect(result.current.commanderCandidateNames).toBeNull();
    await act(async () => latest.resolve([OTHER]));
    await act(async () => lateSuccess.resolve([LEGEND]));
    await act(async () => lateFailure.reject(new Error("stale")));
    expect(result.current.commanderCandidateNames).toEqual([OTHER]);
  });

  it("sets the offered commander from the panel while per-name eligibility is pending", async () => {
    const pending = deferred<boolean>();
    perName.mockReturnValue(pending.promise);
    const name = "Isamaru, Hound of Konda";
    const offer = deferred<string[]>();
    candidateQuery.mockImplementation(({ main_deck }) => main_deck.includes(name) ? offer.promise : Promise.resolve([]));
    function Consumer() {
      const builder = useDeckBuilder({ format: "Commander", onFormatChange: vi.fn(), searchFilters: {} as never });
      return <>
        <button onClick={() => builder.handleImport({ main: [{ count: 1, name }], sideboard: [] })}>Load fixture</button>
        <CommanderPanel
          commanders={builder.commanders}
          deck={builder.deck.main}
          deckComposition="commanders-outside"
          cardDataCache={new Map()}
          deckSizeRule={builder.deckSizeRule}
          commanderCandidates={builder.commanderCandidateNames}
          onSetCommander={builder.handleSetCommander}
          onRemoveCommander={builder.handleRemoveCommander}
          commanderColorIdentity={builder.commanderColorIdentity}
        />
        <output>{builder.deck.main.length}</output>
      </>;
    }
    render(<Consumer />);
    fireEvent.click(screen.getByRole("button", { name: "Load fixture" }));
    expect(perName).toHaveBeenCalledWith(name);
    await act(async () => offer.resolve([name]));
    fireEvent.click(screen.getByRole("button", { name }));
    expect(await screen.findByRole("button", { name: "Remove" })).toBeInTheDocument();
    expect(screen.getByRole("status")).toHaveTextContent("0");
    await act(async () => pending.resolve(true));
  });

  it("moves the exact offered composite spelling", async () => {
    const { result } = setup();
    const composite = "Sheoldred // The True Scriptures";
    candidateQuery.mockResolvedValueOnce([composite]);
    act(() => result.current.handleImport({
      main: [{ count: 1, name: "Sheoldred" }, { count: 1, name: composite }],
      sideboard: [],
    }));
    await waitFor(() => expect(result.current.commanderCandidateNames).toEqual([composite]));
    await act(async () => result.current.handleSetCommander(composite));
    expect(result.current.commanders).toEqual([composite]);
    expect(result.current.deck.main).toEqual([{ count: 1, name: "Sheoldred" }]);
  });

  it("keeps companion and signature-spell answers when the candidate query rejects", async () => {
    const { result } = setup();
    await waitFor(() => expect(result.current.commanderCandidateNames).toEqual([]));
    const answer = deferred<string[]>();
    candidateQuery.mockReturnValueOnce(answer.promise);
    companionQuery.mockResolvedValueOnce(["Lurrus of the Dream-Den"]);
    signatureQuery.mockResolvedValueOnce({ type: "Required", data: { candidates: ["Lightning Bolt"] } });
    act(() => result.current.handleImport({ main: [{ count: 1, name: LEGEND }], sideboard: [] }));
    await act(async () => answer.reject(new Error("candidate failure")));
    expect(result.current.commanderCandidateNames).toBeNull();
    expect(result.current.signatureSpellCandidates).toEqual(["Lightning Bolt"]);
    expect(result.current.companionCandidateNames).toEqual(["Lurrus of the Dream-Den"]);
  });

  it("promotes a companion candidate from the sideboard (maybeboard) instead of silently failing", async () => {
    const { result } = setup();
    const lurrus = "Lurrus of the Dream-Den";
    companionQuery.mockResolvedValue([lurrus]);
    act(() => result.current.handleImport({
      main: [{ count: 1, name: LEGEND }],
      sideboard: [{ count: 1, name: lurrus }],
    }));
    await waitFor(() => expect(result.current.isCompanionEligible(lurrus, "sideboard")).toBe(true));

    await act(async () => result.current.handleSetCompanion(lurrus));
    expect(result.current.deck.companion).toBe(lurrus);
    expect(result.current.deck.sideboard).toEqual([]);
    expect(result.current.deck.main).toEqual([{ count: 1, name: LEGEND }]);
  });

  it("promotes the clicked sideboard printing via handleSetAsCompanion and returns the prior companion to main", async () => {
    const { result } = setup();
    const lurrus = { count: 1, name: "Lurrus of the Dream-Den" };
    const kaheera = { count: 1, name: "Kaheera, the Orphanguard" };
    companionQuery.mockResolvedValue([lurrus.name, kaheera.name]);
    act(() => result.current.handleImport({
      main: [lurrus],
      sideboard: [kaheera],
    }));
    await waitFor(() => expect(result.current.isCompanionEligible(kaheera.name, "sideboard")).toBe(true));

    await act(async () => result.current.handleSetAsCompanion(lurrus, "main"));
    expect(result.current.deck.companion).toBe(lurrus.name);
    expect(result.current.deck.main).toEqual([]);

    await waitFor(() => expect(result.current.isCompanionEligible(kaheera.name, "sideboard")).toBe(true));
    await act(async () => result.current.handleSetAsCompanion(kaheera, "sideboard"));
    expect(result.current.deck.companion).toBe(kaheera.name);
    expect(result.current.deck.sideboard).toEqual([]);
    expect(result.current.deck.main).toEqual([lurrus]);
  });

  it("does not drop a sideboard copy when the card is already in the companion slot or dirty on empty remove", async () => {
    const { result } = setup();
    const lurrus = { count: 1, name: "Lurrus of the Dream-Den" };
    companionQuery.mockResolvedValue([lurrus.name]);
    act(() => result.current.handleImport({
      main: [{ count: 1, name: LEGEND }],
      sideboard: [lurrus],
      companion: lurrus.name,
    }));
    await waitFor(() => expect(result.current.companionCandidateNames).toEqual([lurrus.name]));
    expect(result.current.isCompanionEligible(lurrus.name, "main")).toBe(false);
    expect(result.current.isCompanionEligible(lurrus.name, "sideboard")).toBe(false);

    await act(async () => result.current.handleSetAsCompanion(lurrus, "sideboard"));
    expect(result.current.deck.companion).toBe(lurrus.name);
    expect(result.current.deck.sideboard).toEqual([lurrus]);
    expect(result.current.deck.main).toEqual([{ count: 1, name: LEGEND }]);

    const clean = setup();
    expect(clean.result.current.dirty).toBe(false);
    await act(async () => clean.result.current.handleRemoveCompanion());
    expect(clean.result.current.dirty).toBe(false);
  });

  it("rejects promoting a sideboard copy when the engine rejects the resulting starting deck, while preserving main promotion", async () => {
    const { result } = setup();
    const lurrus = { count: 1, name: "Lurrus of the Dream-Den" };
    companionQuery.mockImplementation(async (request?: { main_deck?: string[]; companion?: string[] }) => {
      // Simulate CR 903.11a: reject when promoting leaves another copy in main.
      if (request?.companion?.includes(lurrus.name) && request?.main_deck?.includes(lurrus.name)) {
        return [];
      }
      return [lurrus.name];
    });
    act(() => result.current.handleImport({
      main: [{ count: 1, name: LEGEND }, lurrus],
      sideboard: [lurrus],
    }));
    await waitFor(() => expect(result.current.isCompanionEligible(lurrus.name, "main")).toBe(true));
    // Source-aware offer: sideboard copy must NOT be offered while main keeps a duplicate.
    await waitFor(() => expect(result.current.isCompanionEligible(lurrus.name, "sideboard")).toBe(false));

    await act(async () => result.current.handleSetAsCompanion(lurrus, "sideboard"));
    expect(result.current.deck.companion).toBeUndefined();
    expect(result.current.deck.main).toEqual([{ count: 1, name: LEGEND }, lurrus]);
    expect(result.current.deck.sideboard).toEqual([lurrus]);

    await act(async () => result.current.handleSetAsCompanion(lurrus, "main"));
    expect(result.current.deck.companion).toBe(lurrus.name);
    expect(result.current.deck.main).toEqual([{ count: 1, name: LEGEND }]);
    expect(result.current.deck.sideboard).toEqual([lurrus]);
  });

  it("refuses swapping in a main-deck companion when returning the current companion to main breaks its condition", async () => {
    const { result } = setup();
    const korvold = "Korvold, Fae-Cursed King";
    const umori = { count: 1, name: "Umori, the Collector" };
    const obosh = { count: 1, name: "Obosh, the Preypiercer" };
    // Answer from the submitted `main_deck` just like the engine's `companion_candidates`:
    // Obosh rejects Umori (MV 4) once Umori returns to main; Umori alone stays legal.
    companionQuery.mockImplementation(async (request?: { main_deck?: string[]; companion?: string[] }) => {
      const mainNames = request?.main_deck ?? [];
      if (mainNames.includes(umori.name)) {
        return request?.companion?.includes(umori.name) ? [umori.name] : [];
      }
      return [obosh.name];
    });
    act(() => result.current.handleImport({
      main: [{ count: 1, name: korvold }, obosh],
      sideboard: [],
      commander: [korvold],
      companion: umori.name,
    }));
    await waitFor(() => expect(result.current.companionCandidateNames).toEqual([obosh.name]));
    // Wait until the engine swap check for Obosh (with Umori returned to main) has actually run
    // so the negative assertion cannot pass vacuously while pending.
    await waitFor(() =>
      expect(companionQuery).toHaveBeenCalledWith(
        expect.objectContaining({
          main_deck: expect.arrayContaining([korvold, umori.name]),
          companion: [obosh.name],
        }),
      ),
    );
    await act(async () => {
      await Promise.resolve();
    });
    // Returning Umori (MV 4) to main breaks Obosh's odd-mana-value condition (CR 702.139a).
    expect(result.current.isCompanionEligible(obosh.name, "main")).toBe(false);

    await act(async () => result.current.handleSetAsCompanion(obosh, "main"));
    expect(result.current.deck.companion).toBe(umori.name);
    expect(result.current.deck.main).toEqual([{ count: 1, name: korvold }, obosh]);
  });

  it("refuses a maybeboard companion swap that would oversize the starting deck to 101", async () => {
    const { result } = setup();
    const muldrotha = "Muldrotha, the Gravetide";
    const gyruda = "Gyruda, Doom of Depths";
    const keruga = "Keruga, the Macrosage";
    // Keruga's companion condition is satisfied; only the 101-card starting
    // deck (CR 903.5a) blocks the swap: promoting Keruga from the maybeboard
    // returns Gyruda to main without removing a card.
    companionQuery.mockResolvedValue([keruga]);
    formatGate.mockImplementation(async (deck?: { main: DeckEntry[]; commander?: unknown[] }) => {
      const mainCount = (deck?.main ?? []).reduce((n, e) => n + e.count, 0);
      const starting = mainCount + (deck?.commander?.length ?? 0);
      return starting > 100
        ? { compatible: false, reasons: [`starting deck has ${starting} cards, expected 100`] }
        : { compatible: true, reasons: [] as string[] };
    });
    act(() => result.current.handleImport({
      main: [{ count: 99, name: "Forest" }],
      sideboard: [{ count: 1, name: keruga }],
      commander: [muldrotha],
      companion: gyruda,
    }));
    await waitFor(() => expect(result.current.companionCandidateNames).toEqual([keruga]));
    // Wait until the sideboard swap check (Gyruda returned to main) has
    // actually run so the negative assertion cannot pass vacuously while pending.
    await waitFor(() =>
      expect(formatGate).toHaveBeenCalledWith(
        expect.objectContaining({
          main: expect.arrayContaining([expect.objectContaining({ name: gyruda })]),
          companion: keruga,
        }),
        expect.anything(),
      ),
    );
    await act(async () => {
      await Promise.resolve();
    });
    // 99 Forest + Gyruda returned to main + Muldrotha is 101 starting cards.
    expect(result.current.isCompanionEligible(keruga, "sideboard")).toBe(false);

    await act(async () => result.current.handleSetAsCompanion({ count: 1, name: keruga }, "sideboard"));
    expect(result.current.deck.companion).toBe(gyruda);
    expect(result.current.deck.main).toEqual([{ count: 99, name: "Forest" }]);
    expect(result.current.deck.sideboard).toEqual([{ count: 1, name: keruga }]);

    companionQuery.mockResolvedValue([]);
    formatGate.mockImplementation(async () => ({ compatible: true, reasons: [] as string[] }));
  });

  it("decrements the main-deck copy count rather than removing every copy", async () => {
    const { result } = setup();
    await withMain(result, [{ count: 3, name: LEGEND }]);

    await act(async () => {
      result.current.handleSetCommander(LEGEND);
    });

    await waitFor(() => {
      expect(result.current.commanders).toEqual([LEGEND]);
    });
    // REVERT-FAILING: the base `filter` leaves `undefined` here.
    expect(mainCount(result, LEGEND)).toBe(2);
  });

  it("decrements only the selected commander printing", async () => {
    const { result } = setup();
    const first = { count: 3, name: LEGEND, sourcePrinting: { setCode: "one", collectorNumber: "12" } };
    const second = { count: 2, name: LEGEND, sourcePrinting: { setCode: "dmu", collectorNumber: "34" } };
    await withMain(result, [first, second]);

    await act(async () => {
      result.current.handleSetCommander(result.current.deck.main[1]);
    });

    expect(result.current.commanders).toEqual([LEGEND]);
    expect(result.current.deck.main).toEqual([first, { ...second, count: 1 }]);
  });

  it("takes a copy by name when the clicked printing row moves during the partner check", async () => {
    const { result } = setup();
    const first = { count: 3, name: LEGEND, sourcePrinting: { setCode: "one", collectorNumber: "12" } };
    const second = { count: 1, name: LEGEND, sourcePrinting: { setCode: "dmu", collectorNumber: "34" } };
    await withMain(result, [first, second, { count: 1, name: OTHER }]);
    await act(async () => {
      result.current.handleSetCommander(OTHER);
    });
    await waitFor(() => {
      expect(result.current.commanders).toEqual([OTHER]);
    });

    // CR 702.124h: the pairing answer is held open while the clicked row leaves main.
    let confirmPair: (names: string[]) => void = () => {};
    partnerCandidates.mockReturnValue(new Promise<string[]>((resolve) => { confirmPair = resolve; }));
    act(() => {
      result.current.handleSetCommander(second);
    });
    act(() => {
      result.current.handleMoveCard(second, "main");
    });
    expect(result.current.commanders).toEqual([OTHER]);
    await act(async () => {
      confirmPair([LEGEND]);
    });

    await waitFor(() => {
      expect(result.current.commanders).toEqual([OTHER, LEGEND]);
    });
    expect(result.current.deck.main).toEqual([{ ...first, count: 2 }]);
    expect(result.current.deck.sideboard).toEqual([second]);
  });

  const ardennEtched = {
    name: "Ardenn, Intrepid Archaeologist", sourcePrinting: { setCode: "cmr", collectorNumber: "549" },
    finishIntent: "etched" as const,
  };
  const rograkhEtched = {
    name: "Rograkh, Son of Rohgahh", sourcePrinting: { setCode: "cmr", collectorNumber: "575" },
    finishIntent: "etched" as const,
  };
  const gandalf207 = { count: 1, name: "Gandalf the Grey", sourcePrinting: { setCode: "ltr", collectorNumber: "207" } };
  const gandalf322 = { ...gandalf207, sourcePrinting: { setCode: "ltr", collectorNumber: "322" } };
  const gandalfFoil = { ...gandalf322, finishIntent: "foil" as const };
  const gandalfAfterEdit = { name: gandalf322.name, count: 1, sourcePrinting: gandalf322.sourcePrinting };
  const forest = { count: 48, name: "Forest" };
  const island = { count: 48, name: "Island" };
  const orderedMain = [forest, gandalf207, gandalfFoil, island];
  const sideboard = [{ count: 1, name: "Lightning Bolt", sourcePrinting: { setCode: "m11", collectorNumber: "149" } }];

  it.each(["printing sibling", "name", "two displacements"])("preserves ordered allocation bytes for %s", async (mode) => {
    const { result } = setup();
    eligible.add(gandalfFoil.name);
    const displaced = mode === "two displacements" ? [ardennEtched, rograkhEtched] : [rograkhEtched];
    act(() => result.current.handleImport({ main: orderedMain, sideboard, commander: displaced }));
    await waitFor(() => expect(result.current.isCommanderEligible(gandalfFoil.name)).toBe(true));

    const answer = deferred<string[]>();
    partnerCandidates.mockReturnValueOnce(answer.promise);
    act(() => result.current.handleSetCommander(gandalfFoil));
    if (mode !== "two displacements") {
      expect(partnerCandidates).toHaveBeenCalledWith(rograkhEtched.name, [gandalfFoil.name], []);
      act(() => {
        if (mode === "printing sibling") {
          result.current.handleChangePrinting({ section: "main", entry: gandalfFoil }, undefined);
        } else result.current.handleRemoveCard(gandalfFoil, "main");
      });
      if (mode === "printing sibling") {
        act(() => result.current.handleIncrementCard(gandalf322, "main"));
        expect(JSON.stringify(result.current.deck.main)).toBe(JSON.stringify([forest, gandalf207, { ...gandalfAfterEdit, count: 2 }, island]));
      }
      await act(async () => answer.resolve([]));
    }

    const returned = displaced.map(({ name, sourcePrinting, finishIntent }) =>
      ({ name, count: 1, sourcePrinting, finishIntent }));
    const expectedMain = mode === "printing sibling"
      ? [forest, gandalf207, gandalfAfterEdit, island, ...returned]
      : mode === "name" ? [forest, island, ...returned] : [forest, gandalf207, island, ...returned];
    expect(JSON.stringify(result.current.deck.main)).toBe(JSON.stringify(expectedMain));
    expect(JSON.stringify(result.current.deck.sideboard)).toBe(JSON.stringify(sideboard));
    const selected = mode === "printing sibling" ? gandalf322
      : mode === "name" ? gandalf207 : gandalfFoil;
    expect(result.current.currentDeck.commander).toEqual([{
      name: selected.name, sourcePrinting: selected.sourcePrinting,
      ...(mode === "two displacements" && { finishIntent: "foil" }),
    }]);
  });

  it("removes the first current occurrence through the name-only summary", () => {
    const { result } = setup();
    const normal = { name: rograkhEtched.name, sourcePrinting: { setCode: "cmr", collectorNumber: "197" } };
    const foil = { ...normal, finishIntent: "foil" as const };
    act(() => result.current.handleImport({ main: [forest], sideboard, commander: [normal, foil] }));
    const [, second] = result.current.commanderTargets;
    act(() => result.current.handleRemoveCommander(normal.name));
    expect(result.current.currentDeck.commander).toEqual([foil]);
    expect(result.current.commanderTargets[0]).toMatchObject({ id: second.id, index: 0 });
    expect(result.current.deck.main).toEqual([forest, { count: 1, ...normal }]);
  });

  it("keeps the last Rograkh removed when its pending pairing check succeeds", async () => {
    const { result } = setup();
    const rograkh = { count: 1, ...rograkhEtched };
    eligible.add(rograkh.name);
    act(() => result.current.handleImport({ main: [rograkh, forest], sideboard, commander: [ardennEtched] }));
    await waitFor(() => expect(result.current.isCommanderEligible(rograkh.name)).toBe(true));
    const answer = deferred<string[]>();
    partnerCandidates.mockReturnValueOnce(answer.promise);

    act(() => result.current.handleSetCommander(rograkh));
    expect(partnerCandidates).toHaveBeenCalledWith(ardennEtched.name, [rograkh.name], []);
    act(() => result.current.handleRemoveCard(rograkh, "main"));
    expect(result.current.deck.main).toEqual([forest]);
    await act(async () => answer.resolve([rograkh.name]));

    expect(result.current.currentDeck.commander).toEqual([ardennEtched]);
    expect(result.current.deck.main).toEqual([forest]);
  });

  it("rejects an affirmative pairing delivered after an in-editor demotion", async () => {
    const { result } = setup();
    const rograkh = { count: 1, name: rograkhEtched.name, sourcePrinting: { setCode: "cmr", collectorNumber: "197" } };
    eligible.add(rograkh.name);
    act(() => result.current.handleImport({ main: [rograkh, forest], sideboard, commander: [ardennEtched] }));
    await waitFor(() => expect(result.current.isCommanderEligible(rograkh.name)).toBe(true));
    const answer = deferred<string[]>();
    const delivered = vi.fn();
    partnerCandidates.mockReturnValueOnce(answer.promise.then((names) => { delivered(names); return names; }));
    act(() => result.current.handleSetCommander(rograkh));
    expect(partnerCandidates).toHaveBeenCalledWith(ardennEtched.name, [rograkh.name], []);
    act(() => result.current.handleRemoveCommander(result.current.commanderTargets[0]));
    const before = {
      deck: result.current.currentDeck, targets: result.current.commanderTargets, dirty: result.current.dirty,
    };
    await act(async () => answer.resolve([rograkh.name]));
    expect(delivered).toHaveBeenCalledWith([rograkh.name]);
    expect({
      deck: result.current.currentDeck, targets: result.current.commanderTargets, dirty: result.current.dirty,
    }).toEqual(before);
  });

  it("discards a pending partner answer after loading another deck", async () => {
    const { result } = setup();
    const rograkh = "Rograkh, Son of Rohgahh";
    const ardenn = "Ardenn, Intrepid Archaeologist";
    eligible.add(ardenn);
    const ardennRow = { name: ardenn, count: 1 };
    await act(async () => result.current.handleImport({
      main: [ardennRow],
      sideboard: [],
      commander: [rograkh],
    }));
    expect(result.current.commanders).toEqual([rograkh]);
    await waitFor(() => expect(result.current.isCommanderEligible(ardenn)).toBe(true));

    const pairing = deferred<string[]>();
    partnerCandidates.mockReturnValueOnce(pairing.promise);
    act(() => result.current.handleSetCommander(ardennRow));
    expect(partnerCandidates).toHaveBeenCalledWith(rograkh, [ardenn], []);

    const name = "Unmarked Commander";
    const main = [{ name: "Isamaru, Hound of Konda", count: 1 }, { name: "Plains", count: 99 }];
    localStorage.setItem(STORAGE_KEY_PREFIX + name, JSON.stringify({ main, sideboard: [], format: "Commander" }));
    await act(async () => expect(await result.current.handleLoad(name)).toBe(true));
    expect(result.current.deckName).toBe(name);

    await act(async () => pairing.resolve([ardenn]));

    expect(result.current.deck.main).toEqual(main);
    expect(result.current.commanders).toEqual([]);
    expect(result.current.dirty).toBe(false);
  });

  it("removes the row entirely when the last copy is designated", async () => {
    const { result } = setup();
    await withMain(result, [{ count: 1, name: LEGEND }]);

    await act(async () => {
      result.current.handleSetCommander(LEGEND);
    });

    await waitFor(() => {
      expect(result.current.commanders).toEqual([LEGEND]);
    });
    // Hostile sibling: `{count: 1}` must FILTER, not decrement to zero — a
    // naive `count - 1` everywhere leaves a `{count: 0}` ghost row.
    expect(mainCount(result, LEGEND)).toBeUndefined();
    expect(result.current.deck.main.some((e) => e.name === LEGEND)).toBe(false);
  });

  it("adding a partner does not disturb the first commander's accounting", async () => {
    const { result } = setup();
    await withMain(result, [
      { count: 3, name: LEGEND },
      { count: 2, name: OTHER },
    ]);

    await act(async () => {
      result.current.handleSetCommander(LEGEND);
    });
    await waitFor(() => {
      expect(result.current.commanders).toEqual([LEGEND]);
    });

    // CR 702.124h: the engine confirms the pair, so this is an ADD, not a swap.
    partnerCandidates.mockResolvedValue([OTHER]);
    await waitFor(() => expect(result.current.commanderCandidateNames).toContain(OTHER));
    await act(async () => {
      result.current.handleSetCommander(OTHER);
    });
    await waitFor(() => {
      expect(result.current.commanders).toEqual([LEGEND, OTHER]);
    });

    // Multi-authority: the second designation touches only its own card.
    expect(mainCount(result, LEGEND)).toBe(2);
    expect(mainCount(result, OTHER)).toBe(1);
  });

  it("designate-then-remove restores the exact prior multiset", async () => {
    const { result } = setup();
    await withMain(result, [{ count: 3, name: LEGEND }]);

    await act(async () => {
      result.current.handleSetCommander(LEGEND);
    });
    await waitFor(() => {
      expect(mainCount(result, LEGEND)).toBe(2);
    });

    act(() => {
      result.current.handleRemoveCommander(LEGEND);
    });

    // REVERT-FAILING on `handleRemoveCommander`: the base appends a bare
    // `{count: 1}` row, so main holds TWO `Legend` rows (2 and 1) rather than
    // one row of 3 — a duplicate the deduplicating inverse prevents.
    expect(result.current.deck.main.filter((e) => e.name === LEGEND)).toHaveLength(1);
    expect(mainCount(result, LEGEND)).toBe(3);
    expect(result.current.commanders).toEqual([]);
  });

  it("uses the engine distribution even when cached card data is absent or stale", async () => {
    cardDataCache.set("Azorius Pair", {
      name: "Azorius Pair",
      cmc: 2,
      color_identity: ["G"],
    });
    const distribution = [
      { color: "White" as const, count: 2, percentage: 40, display_percentage: 40 },
      { color: "Blue" as const, count: 2, percentage: 40, display_percentage: 40 },
      { color: "Red" as const, count: 1, percentage: 20, display_percentage: 20 },
    ];
    vi.mocked(evaluateDeckCompatibility).mockResolvedValue({
      standard: { compatible: true, reasons: [] },
      commander: { compatible: true, reasons: [] },
      bo3_ready: false,
      unknown_cards: [],
      selected_format_reasons: [],
      color_identity: ["W", "U", "R"],
      color_distribution: distribution,
    } satisfies DeckCompatibilityResult);
    const { result } = setup();

    act(() => {
      result.current.handleImport({
        main: [
          { name: "Azorius Pair", count: 2 },
          { name: "Red Card", count: 1 },
          { name: "Wastes", count: 1 },
          { name: "Uncached Card", count: 1 },
        ],
        sideboard: [],
      });
    });

    await waitFor(() => {
      expect(result.current.colorDistribution).toEqual(distribution);
    });
  });

  /**
   * CR 903.4b: The Prismatic Piper prints no color, and Grizzly Bears fixes its choice as green.
   * The panel shows the engine's commander identity only for the request it answers: after the
   * deck switches to The Second Doctor, the Piper deck's green never shows beside the Doctor,
   * neither while the Doctor's request is pending nor after it fails.
   */
  it("shows the engine commander identity only for the current request", async () => {
    const piper = "The Prismatic Piper";
    const doctor = "The Second Doctor";
    const piperDeck = {
      main: [{ name: "Grizzly Bears", count: 1 }, { name: "Forest", count: 98 }],
      sideboard: [],
      commander: [piper],
    };
    const doctorDeck = { main: [{ name: "Island", count: 99 }], sideboard: [], commander: [doctor] };
    const engineResult = (identity: DeckCompatibilityResult["commander_color_identity"]) => ({
      standard: { compatible: false, reasons: [] },
      commander: { compatible: true, reasons: [] },
      bo3_ready: false,
      unknown_cards: [],
      selected_format_reasons: [],
      color_identity: [],
      commander_color_identity: identity,
      color_distribution: [],
    } satisfies DeckCompatibilityResult);
    const doctorAnswer = deferred<DeckCompatibilityResult>();
    vi.mocked(evaluateDeckCompatibility).mockImplementation(async (request) =>
      request.commander?.includes(piper) ? engineResult(["Green"]) : doctorAnswer.promise);
    function Consumer() {
      const builder = useDeckBuilder({ format: "Commander", onFormatChange: vi.fn(), searchFilters: {} as never });
      return <>
        <button onClick={() => builder.handleImport(piperDeck)}>Load Piper</button>
        <button onClick={() => builder.handleImport(doctorDeck)}>Load Doctor</button>
        <CommanderPanel
          commanders={builder.commanders}
          deck={builder.deck.main}
          deckComposition="commanders-outside"
          cardDataCache={new Map()}
          deckSizeRule={builder.deckSizeRule}
          commanderCandidates={builder.commanderCandidateNames}
          onSetCommander={builder.handleSetCommander}
          onRemoveCommander={builder.handleRemoveCommander}
          commanderColorIdentity={builder.commanderColorIdentity}
        />
      </>;
    }
    const expectUnlit = (symbols: string[]) => {
      for (const symbol of symbols) {
        expect(screen.getByText(symbol)).toHaveClass("bg-gray-800", "text-gray-600");
      }
    };
    render(<Consumer />);

    fireEvent.click(screen.getByRole("button", { name: "Load Piper" }));
    await waitFor(() => expect(screen.getByText("G")).toHaveClass("bg-green-600"));

    fireEvent.click(screen.getByRole("button", { name: "Load Doctor" }));
    expect(await screen.findByText(doctor)).toBeInTheDocument();
    expectUnlit(["W", "U", "B", "R", "G"]);
    await waitFor(() => expect(evaluateDeckCompatibility).toHaveBeenLastCalledWith(
      expect.objectContaining({ commander: [doctor] }),
      { selectedFormat: "Commander" },
    ));
    expectUnlit(["W", "U", "B", "R", "G"]);

    await act(async () => doctorAnswer.reject(new Error("engine unavailable")));
    expectUnlit(["W", "U", "B", "R", "G"]);

    // A later request for the Doctor deck resolves white and blue.
    vi.mocked(evaluateDeckCompatibility).mockImplementation(async (request) =>
      engineResult(request.commander?.includes(piper) ? ["Green"] : ["White", "Blue"]));
    fireEvent.click(screen.getByRole("button", { name: "Load Doctor" }));
    await waitFor(() => expect(screen.getByText("W")).toHaveClass("bg-amber-100"));
    expect(screen.getByText("U")).toHaveClass("bg-blue-500");
    expectUnlit(["B", "R", "G"]);
  });
});

describe("useDeckBuilder — commander-only compatibility", () => {
  const ZUR = "Zur the Enchanter";
  const ZUR_CLAUSE =
    "Whenever Zur attacks, you may search your library for an enchantment card with mana value 3 or less, put it onto the battlefield, then shuffle.";
  const zurResult: DeckCompatibilityResult = {
    standard: { compatible: true, reasons: [] },
    commander: { compatible: true, reasons: [] },
    bo3_ready: false,
    unknown_cards: [],
    selected_format_reasons: [],
    color_identity: ["W", "U", "B"],
    color_distribution: [],
    coverage: {
      total_unique: 1,
      supported_unique: 0,
      unsupported_cards: [
        {
          name: ZUR,
          gaps: ["Misparse:wrong_object"],
          gap_details: [{ handler: "Misparse:wrong_object", source_text: ZUR_CLAUSE }],
          entry_names: [ZUR],
        },
      ],
    },
  };

  beforeEach(() => {
    candidateQuery.mockReset().mockImplementation(defaultOffers);
    perName.mockReset().mockImplementation(async (name) => eligible.has(name));
    companionQuery.mockReset().mockResolvedValue([]);
    signatureQuery.mockReset().mockResolvedValue({ type: "None" });
    eligible.clear();
    partnerCandidates.mockReset();
    partnerCandidates.mockResolvedValue([]);
    cardDataCache.clear();
    localStorage.clear();
    vi.mocked(evaluateDeckCompatibility).mockReset().mockResolvedValue(zurResult);
  });

  afterEach(() => {
    cleanup();
  });

  function setup() {
    return renderHook(() => useDeckBuilder({
      format: "Commander",
      onFormatChange: vi.fn(),
      searchFilters: {} as never,
    }));
  }

  it("evaluates compatibility for a pinned commander when main and sideboard are empty", async () => {
    const { result } = setup();

    await act(async () => {
      result.current.handleImport({ main: [], sideboard: [], commander: [ZUR] });
    });

    await waitFor(() => expect(result.current.compatibility).toEqual(zurResult));
    expect(evaluateDeckCompatibility).toHaveBeenCalledWith(
      expect.objectContaining({ main: [], sideboard: [], commander: [ZUR] }),
      { selectedFormat: "Commander" },
    );
  });

  it("skips compatibility when both the deck and the commander are empty", async () => {
    vi.useFakeTimers();
    try {
      const { result } = setup();

      await act(async () => {
        result.current.handleImport({ main: [], sideboard: [] });
      });
      // Advance past the 300 ms debounce: an absent guard would evaluate here.
      await act(async () => {
        await vi.advanceTimersByTimeAsync(350);
      });

      expect(evaluateDeckCompatibility).not.toHaveBeenCalled();
      expect(result.current.compatibility).toBeNull();
    } finally {
      vi.useRealTimers();
    }
  });
});

describe("useDeckBuilder — counted Commander inference", () => {
  const plains = [{ name: "Plains", count: 60 }];
  const unmarked = { main: plains, sideboard: [] };

  beforeEach(async () => {
    await resetSavedDeckLibraryForTests();
    installFifoWebLocks();
    inference.mockReset().mockResolvedValue(null);
    canonicalCardNames.mockReset().mockImplementation(async (names) => names);
  });

  afterEach(() => {
    cleanup();
    uninstallWebLocks();
  });

  function openBuilder() {
    return renderHook(() => useDeckBuilder({
      format: "Commander",
      onFormatChange: vi.fn(),
      searchFilters: {} as never,
    }));
  }

  it("keeps the first consumed printing through the second repair, Save, and keepMine", async () => {
    const title = "YoshiP";
    const key = STORAGE_KEY_PREFIX + title;
    const name = "The Wandering Minstrel";
    const selected = { name, sourcePrinting: { setCode: "fin", collectorNumber: "403" }, finishIntent: "foil" };
    const forest = { count: 48, name: "Forest" };
    const island = { count: 48, name: "Island" };
    const competing = { count: 1, name, sourcePrinting: { setCode: "fin", collectorNumber: "249" } };
    const bare = { count: 1, name };
    const sideboard = [{ count: 1, name: "Lightning Bolt", sourcePrinting: { setCode: "m11", collectorNumber: "149" } }];
    const raw = JSON.stringify({
      format: "Commander", commander: [name],
      main: [forest, { count: 1, ...selected }, island, competing, bare], sideboard,
    });
    localStorage.setItem(key, raw);
    saveDeckOrigins({ [title]: "minstrel-feed" });
    expect(JSON.stringify(loadSavedDeck(title)?.main)).toBe(JSON.stringify([forest, island, competing, bare]));
    const { result } = openBuilder();
    await act(async () => expect(await result.current.handleLoad(title)).toBe(true));
    expect(JSON.stringify(result.current.currentDeck.main)).toBe(JSON.stringify([forest, island, bare]));
    expect(result.current.currentDeck.commander).toEqual([selected]);
    const assertWrite = () => {
      const saved = JSON.parse(localStorage.getItem(key)!);
      expect(JSON.stringify(saved.main)).toBe(JSON.stringify([forest, island]));
      expect(JSON.stringify(saved.sideboard)).toBe(JSON.stringify(sideboard));
      expect(saved.commander).toEqual([selected]);
      expect(loadDeckOrigins()[title]).toBe("minstrel-feed");
    };
    await act(async () => expect(await result.current.handleSave()).toBe("saved"));
    assertWrite();
    const intervening = JSON.stringify({ format: "Commander", commander: [name], main: [forest], sideboard: [] });
    localStorage.setItem(key, intervening);
    await act(async () => expect(await result.current.handleSave()).toBe("refused"));
    expect(localStorage.getItem(key)).toBe(intervening);
    expect(result.current.saveConflict?.snapshot.raw).toBe(intervening);
    await act(async () => expect(await result.current.resolveSaveConflict("keepMine")).toBe("saved"));
    assertWrite();
  });

  it("leaves the clean cloned deck unchanged when an old Commander action is replayed", async () => {
    const name = "Partner clone";
    const commander = [{
      name: "Rograkh, Son of Rohgahh",
      sourcePrinting: { setCode: "cmr", collectorNumber: "197" },
    }];
    localStorage.setItem(STORAGE_KEY_PREFIX + name, JSON.stringify({
      main: [{ count: 99, name: "Mountain" }], sideboard: [], format: "Commander", commander,
    }));
    const { result } = openBuilder();
    await act(async () => expect(await result.current.handleLoad(name)).toBe(true));
    const target = result.current.commanderTargets[0];
    await act(async () => { await result.current.handleClone(); });
    expect(result.current.deckName).toBe(`${name} copy`);
    expect(loadSavedDeck(`${name} copy`)?.commander).toEqual(commander);
    expect(result.current.dirty).toBe(false);
    const cloned = result.current.currentDeck;
    act(() => result.current.handleChangePrinting(target, "foil"));
    expect(result.current.currentDeck).toBe(cloned);
    expect(result.current.dirty).toBe(false);
    act(() => result.current.handleChangePrinting(result.current.commanderTargets[0], "foil"));
    expect(result.current.currentDeck.commander).toEqual([{ ...commander[0], finishIntent: "foil" }]);
    expect(result.current.dirty).toBe(true);
  });

  it("clones saved commander printing and finish under a new key", async () => {
    const name = "YoshiP";
    const commander = [{
      name: "The Wandering Minstrel",
      sourcePrinting: { setCode: "fin", collectorNumber: "403" },
      finishIntent: "foil",
    }];
    const raw = JSON.stringify({ main: plains, sideboard: [], format: "Commander", commander });
    localStorage.setItem(STORAGE_KEY_PREFIX + name, raw);
    const { result } = openBuilder();
    await act(async () => expect(await result.current.handleLoad(name)).toBe(true));
    await act(async () => { await result.current.handleClone(); });
    const clone = result.current.deckName;
    expect(clone).not.toBe(name);
    expect(localStorage.getItem(STORAGE_KEY_PREFIX + name)).toBe(raw);
    expect(localStorage.getItem(STORAGE_KEY_PREFIX + clone)).not.toBeNull();
    await act(async () => expect(await result.current.handleLoad(clone)).toBe(true));
    expect(result.current.currentDeck.commander).toEqual(commander);
  });

  it("saves an unmarked 60-card deck when inference rejects", async () => {
    const name = "Saved Plains";
    const { result } = openBuilder();
    await act(async () => {
      result.current.handleImport(unmarked);
      result.current.handleDeckNameChange(name);
    });
    inference.mockRejectedValueOnce(new Error("engine initialization failed"));

    await act(async () => expect(await result.current.handleSave()).toBe("saved"));
    expect(inference.mock.calls).toEqual([[plains, "Commander"]]);
    const saved = loadSavedDeck(name);
    expect(saved?.main).toEqual(plains);
    expect(saved?.commander).toBeUndefined();
  });

  const commander = "Isamaru, Hound of Konda";
  const main = [{ name: commander, count: 1 }, { name: "Plains", count: 99 }];
  const commanderDeck = { main, sideboard: [] };

  function openStandardBuilder() {
    return renderHook(() => {
      const [format, onFormatChange] = useState<GameFormat>("Standard");
      const builder = useDeckBuilder({ format, onFormatChange, searchFilters: {} as never });
      return { ...builder, format };
    });
  }

  it("projects an import using the format selected by a saved-deck Load", async () => {
    const name = "Unmarked Commander";
    localStorage.setItem(STORAGE_KEY_PREFIX + name, JSON.stringify({ ...commanderDeck, format: "Commander" }));
    const { result } = openStandardBuilder();
    await act(async () => expect(await result.current.handleLoad(name)).toBe(true));
    expect(result.current.format).toBe("Commander");
    const imported = {
      main: main.slice(1),
      sideboard: [],
      commander: ["Elas il-Kor, Sadistic Pilgrim"],
      companion: "Lurrus of the Dream-Den",
    };
    await act(async () => result.current.handleImport(imported));
    expect(result.current.currentDeck).toEqual(expect.objectContaining(imported));
    expect(result.current.dirty).toBe(true);
  });

  it("opens an unmarked saved deck as stored and infers its commander on Save", async () => {
    const name = "Unmarked Commander";
    const raw = JSON.stringify(commanderDeck);
    localStorage.setItem(STORAGE_KEY_PREFIX + name, raw);
    const { result } = openBuilder();
    inference.mockResolvedValueOnce(commander);

    await act(async () => expect(await result.current.handleLoad(name)).toBe(true));
    expect(result.current.deckName).toBe(name);
    expect(result.current.deck.main).toEqual(main);
    expect(result.current.commanders).toEqual([]);
    expect(result.current.dirty).toBe(false);
    expect(inference).not.toHaveBeenCalled();
    expect(localStorage.getItem(STORAGE_KEY_PREFIX + name)).toBe(raw);

    await act(async () => expect(await result.current.handleSave()).toBe("saved"));
    expect(inference.mock.calls).toEqual([[main, "Commander"]]);
    expect(loadSavedDeck(name)).toMatchObject({ main: main.slice(1), commander: [commander] });
  });

  it("uses the loaded Pauper Commander format to infer and persist a valid commander", async () => {
    const name = "Unmarked Pauper Commander";
    const gollum = "Gollum, Silent Slinker";
    const sengir = "Sengir Vampire";
    const rows = [
      { name: gollum, count: 1 },
      { name: sengir, count: 1 },
      { name: "Relentless Rats", count: 58 },
      { name: "Swamp", count: 40 },
    ];
    localStorage.setItem(STORAGE_KEY_PREFIX + name, JSON.stringify({ main: rows, sideboard: [], format: "PauperCommander" }));
    const { result } = openStandardBuilder();
    inference.mockImplementation(async (_rows, format) => format === "PauperCommander" ? sengir : gollum);

    await act(async () => expect(await result.current.handleLoad(name)).toBe(true));
    expect(result.current.format).toBe("PauperCommander");
    expect(result.current.deck.main).toEqual(rows);
    expect(result.current.commanders).toEqual([]);
    expect(inference).not.toHaveBeenCalled();

    await act(async () => expect(await result.current.handleSave()).toBe("saved"));
    expect(loadSavedDeckFormat(name)).toBe("PauperCommander");
    expect(loadSavedDeck(name)).toMatchObject({
      main: [rows[0], ...rows.slice(2)],
      commander: [sengir],
    });
    expect(inference.mock.calls).toEqual([[rows, "PauperCommander"]]);
  });

  it("saves an explicitly marked Background pair without inferring a replacement", async () => {
    const name = "Marked Background pair";
    const pair = ["Sarevok, Deathbringer", "Agent of the Shadow Thieves"];
    const rows = [{ name: "Relentless Rats", count: 58 }, { name: "Swamp", count: 40 }];
    localStorage.setItem(STORAGE_KEY_PREFIX + name, JSON.stringify({ main: rows, sideboard: [], commander: pair, format: "Commander" }));
    const { result } = openStandardBuilder();

    await act(async () => expect(await result.current.handleLoad(name)).toBe(true));
    expect(result.current.commanders).toEqual(pair);
    await act(async () => expect(await result.current.handleSave()).toBe("saved"));
    expect(inference).not.toHaveBeenCalled();
    expect(loadSavedDeck(name)).toMatchObject({ main: rows, commander: pair });
  });
});

describe("useDeckBuilder sleeves", () => {
  beforeEach(async () => {
    localStorage.clear();
    await resetSavedDeckLibraryForTests();
    installFifoWebLocks();
  });

  afterEach(async () => {
    cleanup();
    await resetSavedDeckLibraryForTests();
    uninstallWebLocks();
  });

  it("persists saved-deck sleeve picks and resets without saving pending deck edits", async () => {
    const name = "Immediate sleeve";
    const raw = JSON.stringify({ main: [{ name: "Forest", count: 24 }], sideboard: [] });
    localStorage.setItem(STORAGE_KEY_PREFIX + name, raw);
    const { result } = renderHook(() => useDeckBuilder({
      format: "Freeform", onFormatChange: vi.fn(), searchFilters: {} as never,
    }));
    await act(async () => expect(await result.current.handleLoad(name)).toBe(true));
    expect(result.current.dirty).toBe(false);
    await act(async () => result.current.handleSleeveChange({ pattern: "Panel", color: "#213626" }));
    const picked = getDeckMeta(name)?.sleeve;
    expect(picked).toEqual({ choice: { pattern: "Panel", color: "#213626" }, updatedAt: expect.any(Number) });
    expect(result.current.dirty).toBe(false);

    act(() => {
      result.current.handleImport({ main: [{ name: "Mountain", count: 8 }], sideboard: [] });
      result.current.handleDeckNameChange("Unsaved rename");
    });
    await act(async () => result.current.handleSleeveChange(null));
    const reset = getDeckMeta(name)?.sleeve;
    expect(reset).toEqual({ choice: "profileDefault", updatedAt: expect.any(Number) });
    expect(reset!.updatedAt).toBeGreaterThan(picked!.updatedAt);
    expect(result.current.dirty).toBe(true);
    expect(localStorage.getItem(STORAGE_KEY_PREFIX + name)).toBe(raw);
    expect(getDeckMeta("Unsaved rename")).toBeNull();
  });

  it("stages the sleeve of a new deck until the first save", async () => {
    const { result } = renderHook(() => useDeckBuilder({
      format: "Freeform", onFormatChange: vi.fn(), searchFilters: {} as never,
    }));
    act(() => {
      result.current.handleDeckNameChange("First sleeve");
      result.current.handleImport({ main: [{ name: "Forest", count: 24 }], sideboard: [] });
    });
    await act(async () => result.current.handleSleeveChange({ pattern: "Orbit", color: "#1b183e" }));
    expect(getDeckMeta("First sleeve")).toBeNull();
    await act(async () => expect(await result.current.handleSave()).toBe("saved"));
    expect(getDeckMeta("First sleeve")?.sleeve?.choice).toEqual({ pattern: "Orbit", color: "#1b183e" });
  });
});
