import { act, cleanup, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import type { GameFormat } from "../../../adapter/types";
import type { DeckCompatibilityResult } from "../../../services/deckCompatibility";
import { deckEntryKey } from "../../../services/deckParser";
import type { CommanderTarget } from "../deckGrouping";
import { DeckList } from "../DeckList";
import { LONG_PRESS_DELAY_MS } from "../../../hooks/useLongPress";

const mocks = vi.hoisted(() => ({
  canonicalCardNames: vi.fn(
    async (names: string[]): Promise<(string | null)[]> => names.map(() => null),
  ),
  inferCommander: vi.fn<typeof import("../../../services/engineRuntime").inferCommander>(),
}));

vi.mock("../../../adapter/wasm-adapter", () => ({
  getSharedAdapter: () => ({ canonicalCardNames: mocks.canonicalCardNames }),
}));

vi.mock("../../../services/engineRuntime", () => ({
  inferCommander: mocks.inferCommander,
  sideboardPolicyForFormat: async () => ({ type: "Forbidden" }),
}));

beforeEach(() => {
  mocks.canonicalCardNames.mockReset();
  mocks.canonicalCardNames.mockImplementation(async (names: string[]) => names.map(() => null));
  mocks.inferCommander.mockReset();
  mocks.inferCommander.mockResolvedValue(null);
});

afterEach(cleanup);

const emptyDeck = { main: [], sideboard: [] };

it("labels marked list rows and dispatches the complete selected entry", () => {
  const witness = { count: 1, name: "Eternal Witness", sourcePrinting: { setCode: "cmm", collectorNumber: "286" } };
  const foil = { ...witness, finishIntent: "foil" as const };
  const onMoveCard = vi.fn();
  const onChooseArt = vi.fn();
  render(
    <DeckList deck={{ main: [
      witness, foil,
      { name: "Pearl Medallion", count: 1, finishIntent: "etched" },
      { name: "Squall, SeeD Mercenary", count: 1, finishIntent: "surge", sourcePrinting: { setCode: "fin", collectorNumber: "547" } },
    ], sideboard: [] }}
      onRemoveCard={vi.fn()} onIncrementCard={vi.fn()} canIncrementCard={() => true}
      onMoveCard={onMoveCard} onChooseArt={onChooseArt} onImport={vi.fn()} cardDataCache={new Map()} groupMode="type" />,
  );
  expect(screen.getByText("CMM 286")).toBeVisible();
  expect(screen.getByText("Etched")).toBeVisible();
  expect(screen.getByText("FIN 547 · Surge foil")).toBeVisible();
  fireEvent.click(screen.getByRole("button", { name: /^move (?:one )?Eternal Witness \(CMM 286 · Foil\)/i }));
  expect(onMoveCard).toHaveBeenCalledWith(foil, "main");
  fireEvent.contextMenu(screen.getByText("CMM 286 · Foil"), { clientX: 20, clientY: 30 });
  expect(onChooseArt).toHaveBeenCalledWith(foil, "main", 20, 30);
});

it("opens the row menu on touch hold without also previewing the card", () => {
  vi.useFakeTimers();
  try {
    const entry = { name: "Seal of Cleansing", count: 1 };
    const onChooseArt = vi.fn();
    const onCardHover = vi.fn();
    render(<DeckList deck={{ main: [entry], sideboard: [] }}
      onRemoveCard={vi.fn()} onIncrementCard={vi.fn()} canIncrementCard={() => true}
      onMoveCard={vi.fn()} onImport={vi.fn()} cardDataCache={new Map()} groupMode="type"
      onChooseArt={onChooseArt} onCardHover={onCardHover}
    />);
    const card = screen.getByText(entry.name);
    fireEvent.pointerDown(card, {
      isPrimary: true, pointerId: 1, pointerType: "touch", button: 0, clientX: 18, clientY: 35,
    });
    act(() => vi.advanceTimersByTime(LONG_PRESS_DELAY_MS));
    expect(onChooseArt).toHaveBeenCalledWith(entry, "main", 18, 35);
    fireEvent.pointerUp(card, { pointerId: 1, pointerType: "touch" });
    fireEvent.click(card);
    expect(onCardHover).not.toHaveBeenCalled();
  } finally {
    vi.useRealTimers();
  }
});

describe("DeckList commander section", () => {
  it("shows designated commanders in list view and demotes them via the remove button", () => {
    // The bug this guards: once set, a commander is filtered out of deck.main,
    // so without this pinned section it's invisible/unremovable in list view
    // (the Info-panel CommanderPanel is on a different tab on mobile).
    const onRemoveCommander = vi.fn();
    render(
      <DeckList
        deck={emptyDeck}
        onRemoveCard={vi.fn()}
        onIncrementCard={vi.fn()}
        canIncrementCard={() => true}
        onMoveCard={vi.fn()}
        onImport={vi.fn()}
        commanders={["Krenko, Mob Boss"]}
        onRemoveCommander={onRemoveCommander}
        cardDataCache={new Map()}
        groupMode="type"
      />,
    );

    expect(screen.getByText("Krenko, Mob Boss")).toBeInTheDocument();
    fireEvent.click(
      screen.getByRole("button", { name: /remove krenko, mob boss as commander/i }),
    );
    expect(onRemoveCommander).toHaveBeenCalledWith("Krenko, Mob Boss");
  });

  it("self-hides the commander section outside commander formats (no commanders)", () => {
    render(
      <DeckList
        deck={emptyDeck}
        onRemoveCard={vi.fn()}
        onIncrementCard={vi.fn()}
        canIncrementCard={() => true}
        onMoveCard={vi.fn()}
        onImport={vi.fn()}
        cardDataCache={new Map()}
        groupMode="type"
      />,
    );
    expect(screen.queryByText(/as commander/i)).not.toBeInTheDocument();
  });
});

describe("DeckList import modal", () => {
  it.each([
    ["asdasd", /couldn't find any cards/i],
    ["Deck\n1 Island\nAttractions\n201 Clown Extruder", /failed to import deck/i],
  ] as const)("shows an error and keeps the modal open when pasted text is invalid (%s)", async (text, error) => {
    const onImport = vi.fn();
    render(
      <DeckList
        deck={emptyDeck}
        onRemoveCard={vi.fn()}
        onIncrementCard={vi.fn()}
        canIncrementCard={() => true}
        onMoveCard={vi.fn()}
        onImport={onImport}
        cardDataCache={new Map()}
        groupMode="type"
      />,
    );

    fireEvent.click(screen.getByRole("button", { name: /^import$/i }));
    fireEvent.change(screen.getByPlaceholderText(/paste deck list/i), {
      target: { value: text },
    });
    fireEvent.click(screen.getByRole("button", { name: /^parse$/i }));

    expect(await screen.findByText(error)).toBeInTheDocument();
    expect(onImport).not.toHaveBeenCalled();
    expect(screen.getByRole("button", { name: /^parse$/i })).toBeInTheDocument();
  });

  it("imports pasted card names in the engine's canonical spelling", async () => {
    mocks.canonicalCardNames.mockImplementation(async (names: string[]) =>
      names.map((name) => (name === "Revival/Revenge" ? "Revival // Revenge" : null)),
    );
    const onImport = vi.fn();
    render(
      <DeckList
        deck={emptyDeck}
        onRemoveCard={vi.fn()}
        onIncrementCard={vi.fn()}
        canIncrementCard={() => true}
        onMoveCard={vi.fn()}
        onImport={onImport}
        cardDataCache={new Map()}
        groupMode="type"
      />,
    );

    fireEvent.click(screen.getByRole("button", { name: /^import$/i }));
    fireEvent.change(screen.getByPlaceholderText(/paste deck list/i), {
      target: { value: "1 Revival/Revenge" },
    });
    fireEvent.click(screen.getByRole("button", { name: /^parse$/i }));

    await waitFor(() => expect(onImport).toHaveBeenCalled());
    expect(onImport.mock.calls[0][0].main).toEqual([
      { count: 1, name: "Revival // Revenge" },
    ]);
  });
});

describe("DeckList commander inference on paste", () => {
  const gollum = { name: "Gollum, Silent Slinker", count: 1 };
  const sengir = { name: "Sengir Vampire", count: 1 };
  const filler = [
    { name: "Relentless Rats", count: 58 },
    { name: "Swamp", count: 40 },
  ];
  const rows = [gollum, sengir, ...filler];
  const paste = rows.map(({ count, name }) => `${count} ${name}`).join("\n");

  beforeEach(() => {
    // Same counted rows and answers as the real-WASM Commander integration.
    mocks.inferCommander.mockImplementation(async (_rows, format) =>
      format === "PauperCommander" ? sengir.name : gollum.name,
    );
  });

  function renderList(selectedFormat?: GameFormat) {
    const onImport = vi.fn();
    const list = (format?: GameFormat) => (
      <DeckList
        deck={emptyDeck}
        onRemoveCard={vi.fn()}
        onIncrementCard={vi.fn()}
        canIncrementCard={() => true}
        onMoveCard={vi.fn()}
        onImport={onImport}
        format={format ?? "Standard"}
        commanderInferenceFormat={format}
        cardDataCache={new Map()}
        groupMode="type"
      />
    );
    const { rerender } = render(list(selectedFormat));
    return { onImport, selectFormat: (format: GameFormat) => rerender(list(format)) };
  }

  function pasteCountedDeck() {
    fireEvent.click(screen.getByRole("button", { name: /^import$/i }));
    fireEvent.change(screen.getByPlaceholderText(/paste deck list/i), {
      target: { value: paste },
    });
    fireEvent.click(screen.getByRole("button", { name: /^parse$/i }));
  }

  it("imports the inferred commander for the selected format", async () => {
    const { onImport } = renderList("PauperCommander");
    pasteCountedDeck();

    await waitFor(() => expect(onImport).toHaveBeenCalledTimes(1));
    expect.soft(mocks.inferCommander.mock.calls).toEqual([[rows, "PauperCommander"]]);
    expect(onImport).toHaveBeenCalledWith(expect.objectContaining({
      commander: [sengir.name],
      main: [gollum, ...filler],
    }));
  });

  it("discovers an ordinary commander without an inference context", async () => {
    const { onImport } = renderList();
    pasteCountedDeck();

    await waitFor(() => expect(onImport).toHaveBeenCalledTimes(1));
    expect(mocks.inferCommander.mock.calls).toEqual([[rows]]);
    expect(onImport).toHaveBeenCalledWith(expect.objectContaining({
      commander: [gollum.name],
      main: [sengir, ...filler],
    }));
  });

  it("retires a pending inference when the selected format changes", async () => {
    let resolveInference!: (name: string) => void;
    mocks.inferCommander.mockReturnValueOnce(new Promise((resolve) => {
      resolveInference = resolve;
    }));
    const { onImport, selectFormat } = renderList("PauperCommander");
    pasteCountedDeck();
    await waitFor(() => expect(mocks.inferCommander.mock.calls).toEqual([[rows, "PauperCommander"]]));

    selectFormat("Commander");
    await act(async () => resolveInference(sengir.name));

    expect(onImport).not.toHaveBeenCalled();
    expect(screen.getByPlaceholderText(/paste deck list/i)).toHaveValue(paste);
    fireEvent.click(screen.getByRole("button", { name: /^parse$/i }));
    await waitFor(() => expect(onImport).toHaveBeenCalledTimes(1));
    expect(mocks.inferCommander.mock.calls).toEqual([[rows, "PauperCommander"], [rows, "Commander"]]);
    expect(onImport).toHaveBeenCalledWith(expect.objectContaining({
      commander: [gollum.name],
      main: [sengir, ...filler],
    }));
  });
});

describe("DeckList export", () => {
  it("leaves export to the deck builder toolbar", () => {
    render(
      <DeckList
        deck={{ main: [{ name: "Lightning Bolt", count: 4 }], sideboard: [] }}
        onRemoveCard={vi.fn()}
        onIncrementCard={vi.fn()}
        canIncrementCard={() => true}
        onMoveCard={vi.fn()}
        onImport={vi.fn()}
        cardDataCache={new Map()}
        groupMode="type"
      />,
    );

    expect(screen.getByRole("button", { name: "Import" })).toBeInTheDocument();
    expect(screen.queryByRole("button", { name: /export/i })).not.toBeInTheDocument();
  });
});

describe("DeckList unsupported card reasons", () => {
  const annexGap = {
    handler: "Misparse:wrong_player",
    source_text:
      "If you control a Demon, each opponent loses 2 life and you gain 2 life. / Otherwise, you lose 2 life.",
  };
  // Verbatim census clause for Lim-Dûl's Paladin (confirmed-misparses.toml;
  // also pinned by deck_compatibility_census_clauses_survive_alias_and_composite_spellings).
  const paladinGap = {
    handler: "Misparse:missing_effect",
    source_text:
      "Whenever this creature attacks and isn't blocked, it assigns no combat damage this turn and defending player loses 4 life.",
  };
  // Zur the Enchanter can legally be a commander, so it can pin a commander row;
  // the gap is only the engine's coverage for its printed attack trigger.
  const zurGap = {
    handler: "Misparse:wrong_object",
    source_text:
      "Whenever Zur attacks, you may search your library for an enchantment card with mana value 3 or less, put it onto the battlefield, then shuffle.",
  };

  function compatibilityResult(
    coverage: DeckCompatibilityResult["coverage"],
  ): DeckCompatibilityResult {
    return {
      standard: { compatible: true, reasons: [] },
      commander: { compatible: true, reasons: [] },
      bo3_ready: true,
      unknown_cards: [],
      selected_format_reasons: [],
      color_identity: [],
      color_distribution: [],
      coverage,
    };
  }

  // These are spellings a user may type into a deck request, resolved by the
  // engine to the printed card; they are inputs to name resolution, not printed names.
  const withEntryNames = compatibilityResult({
    total_unique: 6,
    supported_unique: 4,
    unsupported_cards: [
      {
        name: "Unholy Annex",
        gaps: [annexGap.handler],
        gap_details: [annexGap],
        entry_names: [
          "Unholy Annex",
          "Unholy Annex // Ritual Chamber",
          "Unholy Annex//Ritual Chamber",
          "Unholy Annex/Ritual Chamber",
        ],
      },
      {
        name: "Lim-Dûl's Paladin",
        gaps: [paladinGap.handler],
        gap_details: [paladinGap],
        entry_names: ["Lim-Dul's Paladin", "Lim-Dûl's Paladin"],
      },
    ],
  });

  const withZurCommander = compatibilityResult({
    total_unique: 1,
    supported_unique: 0,
    unsupported_cards: [
      {
        name: "Zur the Enchanter",
        gaps: [zurGap.handler],
        gap_details: [zurGap],
        entry_names: ["Zur the Enchanter"],
      },
    ],
  });

  function renderWithCompatibility(
    compatibility: DeckCompatibilityResult,
    names: string[],
  ): HTMLElement {
    const { container } = render(
      <DeckList
        deck={{ main: names.map((name) => ({ name, count: 1 })), sideboard: [] }}
        onRemoveCard={vi.fn()}
        onIncrementCard={vi.fn()}
        canIncrementCard={() => true}
        onMoveCard={vi.fn()}
        onImport={vi.fn()}
        compatibility={compatibility}
        cardDataCache={new Map()}
        groupMode="type"
      />,
    );
    return container;
  }

  function renderWithCommanders(
    compatibility: DeckCompatibilityResult,
    commanders: string[],
  ): HTMLElement {
    const { container } = render(
      <DeckList
        deck={emptyDeck}
        onRemoveCard={vi.fn()}
        onIncrementCard={vi.fn()}
        canIncrementCard={() => true}
        onMoveCard={vi.fn()}
        onImport={vi.fn()}
        commanders={commanders}
        compatibility={compatibility}
        cardDataCache={new Map()}
        groupMode="type"
      />,
    );
    return container;
  }

  function row(container: HTMLElement, name: string): HTMLElement {
    const element = container.querySelector(`[data-card-name="${name.toLowerCase()}"]`);
    if (!element) throw new Error(`the row for ${name} is rendered`);
    return element as HTMLElement;
  }

  function expectReasons(container: HTMLElement, name: string, reason: RegExp): void {
    const element = row(container, name);
    const expand = within(element).getByRole("button", { name: /expand details/i });
    fireEvent.click(expand);
    expect(within(element).getByText(reason)).toBeInTheDocument();
  }

  it("keys reasons by every entry spelling the engine reports", () => {
    // These are spellings a user may type into a deck request, resolved by the
    // engine to the printed card; they are inputs to name resolution, not printed names.
    // Glued "A//B", slash "A/B" and the accent-less alias resolve only because
    // the engine's entry_names keys them; the client does not derive names. The
    // plain and spaced rows are the positive controls, and the Lightning Bolt
    // row is the reach guard that the others are not rendering a reason by
    // accident.
    const container = renderWithCompatibility(withEntryNames, [
      "Unholy Annex",
      "Unholy Annex // Ritual Chamber",
      "Unholy Annex//Ritual Chamber",
      "Unholy Annex/Ritual Chamber",
      "Lim-Dul's Paladin",
      "Lightning Bolt",
    ]);

    for (const spelling of [
      "Unholy Annex",
      "Unholy Annex // Ritual Chamber",
      "Unholy Annex//Ritual Chamber",
      "Unholy Annex/Ritual Chamber",
    ]) {
      expectReasons(container, spelling, /each opponent loses 2 life/i);
    }
    expectReasons(container, "Lim-Dul's Paladin", /assigns no combat damage/i);

    expect(
      within(row(container, "Lightning Bolt")).queryByRole("button", {
        name: /expand details/i,
      }),
    ).toBeNull();
  });

  it("does not guess a composite entry's coverage on an engine without entry_names", () => {
    // Older engines omit entry_names; the client does not derive names, so the
    // engine's entry_names is the only association and only the exact resolved
    // name ("Unholy Annex") carries the reason. Both composite spellings must
    // stay uncovered.
    const olderEngine = compatibilityResult({
      total_unique: 2,
      supported_unique: 1,
      unsupported_cards: [
        {
          name: "Unholy Annex",
          gaps: [annexGap.handler],
          gap_details: [annexGap],
        },
      ],
    });
    const container = renderWithCompatibility(olderEngine, [
      "Unholy Annex",
      "Unholy Annex // Ritual Chamber",
      "Unholy Annex//Ritual Chamber",
    ]);

    expectReasons(container, "Unholy Annex", /each opponent loses 2 life/i);
    for (const spelling of [
      "Unholy Annex // Ritual Chamber",
      "Unholy Annex//Ritual Chamber",
    ]) {
      expect(
        within(row(container, spelling)).queryByRole("button", {
          name: /expand details/i,
        }),
      ).toBeNull();
    }
  });

  it("shows the reason panel on an unsupported commander row", () => {
    // The pinned commander section renders outside the main list, but commander
    // rows get the reason through the same unsupported map: without that lookup
    // an unsupported commander shows no reason.
    const container = renderWithCommanders(withZurCommander, ["Zur the Enchanter"]);

    expectReasons(container, "Zur the Enchanter", /search your library for an enchantment card/i);
  });

  it("leaves a supported commander row without an expand button", () => {
    // Reach guard: the unsupported commander in the same render must still
    // expand, so the absent button below is the supported card's own state.
    const container = renderWithCommanders(withZurCommander, [
      "Zur the Enchanter",
      "Krenko, Mob Boss",
    ]);

    expectReasons(container, "Zur the Enchanter", /search your library for an enchantment card/i);
    expect(
      within(row(container, "Krenko, Mob Boss")).queryByRole("button", {
        name: /expand details/i,
      }),
    ).toBeNull();
  });

  it("keeps a card's own reason when another card aliases its exact name", () => {
    // Synthetic cards: these names and clauses are invented, not real Magic
    // cards. Two-pass unsupportedMap: every exact name is keyed before any
    // entry_names spelling, so a card's own name is never handed another
    // card's gap. Synthetic Card Beta (B) lists Synthetic Card Alpha's exact
    // name as an alias; with B listed first, a first-write single pass over
    // the cards would key "Synthetic Card Alpha" to Beta. The mirrored order
    // below pins the other naive shape, last-write, which would let B's alias
    // overwrite Alpha when B is listed second.
    const alphaGap = {
      handler: "Misparse:wrong_player",
      source_text: "Synthetic clause alpha.",
    };
    const betaGap = {
      handler: "Misparse:missing_effect",
      source_text: "Synthetic clause beta.",
    };
    const alphaCard = {
      name: "Synthetic Card Alpha",
      gaps: [alphaGap.handler],
      gap_details: [alphaGap],
      entry_names: ["Synthetic Card Alpha"],
    };
    const betaCard = {
      name: "Synthetic Card Beta",
      gaps: [betaGap.handler],
      gap_details: [betaGap],
      entry_names: ["Synthetic Card Alpha", "Synthetic Card Beta"],
    };
    const names = ["Synthetic Card Alpha", "Synthetic Card Beta"];

    const betaFirst = renderWithCompatibility(
      compatibilityResult({
        total_unique: 2,
        supported_unique: 0,
        unsupported_cards: [betaCard, alphaCard],
      }),
      names,
    );
    expectReasons(betaFirst, "Synthetic Card Alpha", /synthetic clause alpha/i);
    expectReasons(betaFirst, "Synthetic Card Beta", /synthetic clause beta/i);

    const alphaFirst = renderWithCompatibility(
      compatibilityResult({
        total_unique: 2,
        supported_unique: 0,
        unsupported_cards: [alphaCard, betaCard],
      }),
      names,
    );
    expectReasons(alphaFirst, "Synthetic Card Alpha", /synthetic clause alpha/i);
    expectReasons(alphaFirst, "Synthetic Card Beta", /synthetic clause beta/i);
  });
});

it("keeps identical Commander rows independently addressable", () => {
  const entry = { name: "Rograkh, Son of Rohgahh", count: 1, sourcePrinting: { setCode: "cmr", collectorNumber: "197" } };
  const commanderTargets: CommanderTarget[] = [0, 1].map((index) => ({
    entry, section: "commander", id: index, index, editor: 1, revision: 0, expectedKey: deckEntryKey(entry),
  }));
  const onRemoveCommander = vi.fn();
  render(<DeckList deck={emptyDeck} commanderTargets={commanderTargets}
    onRemoveCommander={onRemoveCommander} onRemoveCard={vi.fn()} onIncrementCard={vi.fn()}
    canIncrementCard={() => true} onMoveCard={vi.fn()} onImport={vi.fn()} cardDataCache={new Map()} groupMode="type" />);
  const buttons = screen.getAllByRole("button", { name: `Remove ${entry.name} as commander` });
  fireEvent.click(buttons[1]);
  expect(onRemoveCommander).toHaveBeenCalledExactlyOnceWith(commanderTargets[1]);
});

it("previews a printed commander row with its own printing, not the canonical card", () => {
  const gandalf = { name: "Gandalf the Grey", count: 1, sourcePrinting: { setCode: "ltr", collectorNumber: "322" }, finishIntent: "foil" as const };
  const rograkh = { name: "Rograkh, Son of Rohgahh", count: 1 };
  const commanderTargets: CommanderTarget[] = [gandalf, rograkh].map((entry, index) => ({
    entry, section: "commander", id: index, index, editor: 1, revision: 0, expectedKey: deckEntryKey(entry),
  }));
  const cardDataCache = new Map([
    [gandalf.name, { id: "canonical-gandalf" }],
    [rograkh.name, { id: "canonical-rograkh" }],
  ]) as unknown as Map<string, never>;
  const onCardHover = vi.fn();
  render(<DeckList deck={emptyDeck} commanderTargets={commanderTargets} onCardHover={onCardHover}
    onRemoveCard={vi.fn()} onIncrementCard={vi.fn()} canIncrementCard={() => true} onMoveCard={vi.fn()}
    onImport={vi.fn()} cardDataCache={cardDataCache} groupMode="type" />);
  fireEvent.pointerEnter(screen.getByText(gandalf.name), { pointerType: "mouse" });
  expect(onCardHover).toHaveBeenLastCalledWith({ name: gandalf.name, sourcePrinting: gandalf.sourcePrinting });
  // A commander with no chosen printing keeps the canonical card.
  fireEvent.pointerEnter(screen.getByText(rograkh.name), { pointerType: "mouse" });
  expect(onCardHover).toHaveBeenLastCalledWith({ name: rograkh.name, scryfallId: "canonical-rograkh" });
});

it("renders the pinned companion section and lets eligible main/sideboard rows promote to companion", () => {
  const lurrus = { name: "Lurrus of the Dream-Den", count: 1 };
  const kaheera = { name: "Kaheera, the Orphanguard", count: 1 };
  const onSetAsCompanion = vi.fn();
  const onRemoveCompanion = vi.fn();
  const onCardHover = vi.fn();
  const cardDataCache = new Map([
    [lurrus.name, { id: "lurrus-id", type_line: "Legendary Creature — Cat Nightmare" }],
  ]) as unknown as Map<string, never>;
  render(
    <DeckList
      deck={{ main: [lurrus], sideboard: [kaheera] }}
      companion={lurrus.name}
      onRemoveCompanion={onRemoveCompanion}
      onSetAsCompanion={onSetAsCompanion}
      isCompanionEligible={(name) => name === lurrus.name || name === kaheera.name}
      onRemoveCard={vi.fn()}
      onIncrementCard={vi.fn()}
      canIncrementCard={() => true}
      onMoveCard={vi.fn()}
      onImport={vi.fn()}
      onCardHover={onCardHover}
      cardDataCache={cardDataCache}
      groupMode="type"
    />,
  );
  const companionSection = document.querySelector<HTMLElement>("[data-companion-section]");
  expect(companionSection).not.toBeNull();
  expect(within(companionSection!).getByText("Companion")).toBeInTheDocument();
  expect(within(companionSection!).getByText(lurrus.name)).toBeInTheDocument();
  // Companion does not count toward the main tab total (1x Lurrus in main).
  expect(screen.getByRole("button", { name: "Main (1)" })).toBeInTheDocument();
  fireEvent.pointerEnter(within(companionSection!).getByText(lurrus.name), { pointerType: "mouse" });
  expect(onCardHover).toHaveBeenLastCalledWith({ name: lurrus.name, scryfallId: "lurrus-id" });
  fireEvent.click(screen.getByRole("button", { name: `Remove ${lurrus.name} as companion` }));
  expect(onRemoveCompanion).toHaveBeenCalledOnce();

  fireEvent.click(screen.getByRole("button", { name: `Make ${lurrus.name} the companion` }));
  expect(onSetAsCompanion).toHaveBeenCalledWith(lurrus, "main");

  fireEvent.click(screen.getByRole("button", { name: "Sideboard (1)" }));
  fireEvent.click(screen.getByRole("button", { name: `Make ${kaheera.name} the companion` }));
  expect(onSetAsCompanion).toHaveBeenCalledWith(kaheera, "sideboard");
});

it("shows the unsupported reason control on a pinned companion listed in unsupported_cards", () => {
  const jegantha = "Jegantha, the Wellspring";
  const reason = "This mana can't be spent to pay generic mana costs.";
  render(
    <DeckList
      deck={emptyDeck}
      companion={jegantha}
      onRemoveCompanion={vi.fn()}
      compatibility={{
        standard: { compatible: true, reasons: [] },
        commander: { compatible: true, reasons: [] },
        bo3_ready: true,
        unknown_cards: [],
        selected_format_reasons: [],
        color_identity: [],
        color_distribution: [],
        coverage: {
          total_unique: 1,
          supported_unique: 0,
          unsupported_cards: [
            {
              name: jegantha,
              gaps: ["Misparse:missing_effect"],
              gap_details: [{ handler: "Misparse:missing_effect", source_text: reason }],
              entry_names: [jegantha],
            },
          ],
        },
      }}
      onRemoveCard={vi.fn()}
      onIncrementCard={vi.fn()}
      canIncrementCard={() => true}
      onMoveCard={vi.fn()}
      onImport={vi.fn()}
      cardDataCache={new Map()}
      groupMode="type"
    />,
  );
  const companionRow = document.querySelector<HTMLElement>("[data-companion-row]");
  expect(companionRow).not.toBeNull();
  const expand = within(companionRow!).getByRole("button", { name: /expand details/i });
  fireEvent.click(expand);
  expect(within(companionRow!).getByText(reason)).toBeInTheDocument();
});
