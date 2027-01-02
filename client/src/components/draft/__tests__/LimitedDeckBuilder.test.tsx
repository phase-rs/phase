import "fake-indexeddb/auto";
import { StrictMode, useRef, useState } from "react";
import { afterEach, beforeEach, describe, expect, it, onTestFinished, vi } from "vitest";
import { act, cleanup, fireEvent, render, screen, waitFor, within } from "@testing-library/react";

import type { DeckColorDistributionEntry } from "../../../services/deckCompatibility";
import type { DeckCompatibilityResult } from "../../../services/deckCompatibility";
import { LimitedDeckBuilder as LiveLimitedDeckBuilder } from "../LimitedDeckBuilder";
import { DraftAdapter, type DraftPlayerView } from "../../../adapter/draft-adapter";
import {
  addWorkspaceAddition,
  applyWorkspaceSuggestion,
  reconcileWorkspaceState,
  createDraftWorkspaceState,
} from "../workspace/workspacePlacement";
import i18next from "i18next";
import { addVirtualBasic, removeVirtualBasic } from "../workspace/workspaceProjection";
import {
  analyzeWorkspaceDeckFake,
  projectPoolListingFake,
  forgetFakeWorkspaceCards,
  registerFakeWorkspaceCards,
  resetFakeWorkspaceCards,
} from "../../../test/helpers/draftWorkspaceEngineFake";
import { deliverViewToDraftGuest } from "../../../test/helpers/draftGuestDelivery";
import cubeGuestLandsView from "../../../test/fixtures/cube-guest-lands-view.json";
import type { DraftWorkspaceDeckRequest } from "../../../adapter/draft-adapter";
import type { DraftWorkspaceState, WorkspaceEditBaseline } from "../workspace/types";
import { createDefaultDraftWorkspacePreferences } from "../workspace/workspacePreferences";

afterEach(cleanup);

// The draft engine's workspace policy and Deck analysis cannot load under
// vitest; contract-faithful fakes of draft-core's operations stand in for them.
// Every analysis request is recorded so tests can assert what the builder asked.
const analysisRequests = vi.hoisted(() => [] as DraftWorkspaceDeckRequest[]);
/** How the fake card database answers: at once, held until released, or failing to load. */
const analysisControl = vi.hoisted(() => ({
  mode: "answer" as "answer" | "hold" | "fail",
  held: [] as (() => void)[],
}));
vi.mock("../../../adapter/draft-adapter", async (importOriginal) => {
  const fake = (await import("../../../test/helpers/draftWorkspaceEngineFake")).draftWorkspaceEngineFakeExports;
  return {
    ...await importOriginal<typeof import("../../../adapter/draft-adapter")>(),
    ...fake,
    analyzeWorkspaceDeck: (request: DraftWorkspaceDeckRequest) => {
      analysisRequests.push(request);
      if (analysisControl.mode === "fail") return Promise.reject(new Error("card data unavailable"));
      if (analysisControl.mode === "hold") {
        return new Promise((resolve) => {
          analysisControl.held.push(() => resolve(fake.analyzeWorkspaceDeck(request)));
        });
      }
      return fake.analyzeWorkspaceDeck(request);
    },
  };
});
// The fixture view authorizes Academy Ruins; the fake card database knows it
// as the Legendary Land it is (tests that need it unknown forget it).
beforeEach(() => {
  registerFakeWorkspaceCards({ "Academy Ruins": { core_types: ["Land"], supertypes: ["Legendary"] } });
});
afterEach(() => {
  analysisRequests.length = 0;
  analysisControl.mode = "answer";
  analysisControl.held.length = 0;
  resetFakeWorkspaceCards();
});

/** Let the engine's (fake) Deck analysis for the current workspace arrive. */
async function settleWorkspaceAnalysis() {
  await act(async () => {
    for (let tick = 0; tick < 5; tick += 1) await Promise.resolve();
  });
}

/** A store that installs whatever Clear or its Undo proposes. */
const acceptTransaction = (next: DraftWorkspaceState) => next;

const compatibilityHarness = vi.hoisted(() => ({
  evaluate: vi.fn(),
  cardDataCache: new Map<string, { name: string; cmc: number; color_identity: string[]; type_line?: string }>(),
  colorCaptures: [] as DeckColorDistributionEntry[][],
  hydrateDraftCards: false,
  fetchCardData: vi.fn(),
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
} satisfies DeckCompatibilityResult);

compatibilityHarness.evaluate.mockImplementation(async () => compatibleResult());

vi.mock("../../../services/deckCompatibility", () => ({
  evaluateDeckCompatibility: (...args: unknown[]) => compatibilityHarness.evaluate(...args),
}));

vi.mock("../../deck-builder/ColorDistribution", async (importOriginal) => {
  const actual = await importOriginal<typeof import("../../deck-builder/ColorDistribution")>();
  return {
    ColorDistribution: (props: {
      distribution: readonly DeckColorDistributionEntry[];
      presentation?: "default" | "compact";
    }) => {
      compatibilityHarness.colorCaptures.push([...props.distribution]);
      return <actual.ColorDistribution {...props} />;
    },
  };
});

vi.mock("../../../stores/draftStore", () => ({
  useDraftStore: (selector: (state: Record<string, unknown>) => unknown) =>
    selector({
      view: null,
      mainDeck: [],
      landCounts: {},
      addToDeck: () => {},
      removeFromDeck: () => {},
      setLandCount: () => {},
      autoSuggestDeck: async () => {},
      autoSuggestLands: async () => {},
      submitDeck: async () => {},
    }),
}));

// Exit animations would keep filtered-out pool tiles mounted past the
// assertion (#7507 rows); these tests are about which tiles the filter keeps,
// not how the others leave. Same idiom as NativeEngineProgressOverlay.test.
vi.mock("framer-motion", () => ({
  AnimatePresence: ({ children }: { children: React.ReactNode }) => <>{children}</>,
  motion: {
    div: ({
      children,
      layout: _layout,
      initial: _initial,
      animate: _animate,
      exit: _exit,
      transition: _transition,
      ...props
    }: {
      children?: React.ReactNode;
      layout?: unknown;
      initial?: unknown;
      animate?: unknown;
      exit?: unknown;
      transition?: unknown;
    } & Record<string, unknown>) => <div {...props}>{children}</div>,
  },
  useReducedMotion: () => false,
}));

// CR 903.3 / CR 702.124: the ENGINE is the eligibility and pairing authority.
// It cannot load under vitest, so both published surfaces are replaced with
// per-test controllable fakes. Every other engineRuntime export stays real.
type CandidateRequest = import("../../../services/engineRuntime").CommanderCandidatesRequest;
const engineCandidates = vi.fn(async (_request: CandidateRequest, _composition: string) => [] as string[]);

function offerCandidates(...names: string[]) {
  engineCandidates.mockImplementation(async ({ main_deck, commander }) =>
    names.filter((name) =>
      main_deck.filter((card) => card === name).length > commander.filter((card) => card === name).length,
    ),
  );
}
const enginePartnerCandidates = vi.fn(
  async (_first: string, _candidates: string[], _draftSetCodes: readonly string[]) =>
    [] as string[],
);
const engineIsCardCompanion = vi.fn(async (_name: string) => false);
vi.mock("../../../services/engineRuntime", async (importOriginal) => {
  const actual = await importOriginal<typeof import("../../../services/engineRuntime")>();
  return {
    ...actual,
    commanderCandidates: (request: CandidateRequest, composition: string) =>
      engineCandidates(request, composition),
    commanderPartnerCandidates: (
      first: string,
      candidates: string[],
      draftSetCodes: readonly string[],
    ) => enginePartnerCandidates(first, candidates, draftSetCodes),
    isCardCompanion: (name: string) => engineIsCardCompanion(name),
  };
});

// CR 702.139a + CR 100.4b: the ENGINE decides whether a designated companion is
// backed by a drafted pool copy the main deck does not use. Contract-faithful
// fake of draft-core's `companion_has_drafted_copy_outside_deck` (one entry per
// copy; backed iff the pool holds more copies than the deck uses).
vi.mock("../../../viewmodel/limitedCompanion", () => ({
  companionHasDraftedCopyOutsideDeck: async (
    poolNames: readonly string[],
    mainDeckNames: readonly string[],
    companion: string,
  ) => poolNames.filter((n) => n === companion).length
    > mainDeckNames.filter((n) => n === companion).length,
}));

vi.mock("../../../services/scryfall", async (importOriginal) => ({
  ...await importOriginal<typeof import("../../../services/scryfall")>(),
  fetchCardData: (...args: unknown[]) => compatibilityHarness.fetchCardData(...args),
}));

vi.mock("../../../hooks/useDeckCardData", async (importOriginal) => {
  const actual = await importOriginal<typeof import("../../../hooks/useDeckCardData")>();
  return {
    useDeckCardData: (names: string[]) => {
      const hydrated = actual.useDeckCardData(compatibilityHarness.hydrateDraftCards ? names : []);
      return compatibilityHarness.hydrateDraftCards ? hydrated : {
        cardDataCache: compatibilityHarness.cardDataCache,
        cacheCards: () => {},
      };
    },
  };
});

// The Inspector reads a card's engine face; the WASM card database cannot load
// here, so a test registers the faces it inspects.
const engineFaces = vi.hoisted(() => new Map<string, unknown>());
vi.mock("../../../hooks/useEngineCardData", async (importOriginal) => ({
  ...await importOriginal<typeof import("../../../hooks/useEngineCardData")>(),
  useEngineCardData: (name: string | null) => (name === null ? null : engineFaces.get(name) ?? null),
}));

// The real Settings popup has its own tests; here it records where the builder
// opens it, saves a layout as its Deck builder section does, and returns focus
// to its target when it closes, as its focus scope does.
vi.mock("../../settings/PreferencesModal", async () => {
  const { useEffect } = await import("react");
  const { saveDraftBuilderLayoutChoices } = await import("../workspace/workspacePreferences");
  return {
    PreferencesModal: ({ initialTab, highlight, onClose, returnFocusRef }: {
      initialTab?: string;
      highlight?: string;
      onClose(): void;
      returnFocusRef?: { current: HTMLElement | SVGElement | null };
    }) => {
      useEffect(() => () => { returnFocusRef?.current?.focus(); }, [returnFocusRef]);
      return (
        <div role="dialog" aria-label="Settings" data-initial-tab={initialTab} data-highlight={highlight}>
          <button type="button" onClick={() => saveDraftBuilderLayoutChoices({ builderLayout: "boards" })}>Choose Boards</button>
          <button type="button" onClick={onClose}>Close settings</button>
        </div>
      );
    },
  };
});

vi.mock("../../card/HoverCardPreview", () => ({
  HoverCardPreview: ({ card }: { card: { name: string } | null }) => (
    <div data-testid="hover-preview">{card?.name}</div>
  ),
}));

type BuilderView = DraftPlayerView;

type BuilderProps = Parameters<typeof LiveLimitedDeckBuilder>[0];
type DesignationFixture = Omit<BuilderProps, "local"> & {
  view: DraftPlayerView;
  mainDeck: string[];
  landCounts?: Record<string, number>;
  onAddToDeck?: (name: string) => void;
  onRemoveFromDeck?: (name: string) => void;
  onSetLandCount?: (name: string, count: number) => void;
  onSubmitDeck?: (commanders: string[], companion?: string | null) => void | Promise<void>;
};

// The old designation fixtures describe membership by name. Assign those
// requested copies to exact instance IDs before mounting the live controller.
function DesignationFixtureBuilder({
  view, mainDeck, landCounts = {}, onAddToDeck, onRemoveFromDeck, onSubmitDeck, ...props
}: DesignationFixture) {
  const [preferences, onPreferencesChange] = useState(createDefaultDraftWorkspacePreferences);
  const workspace = reconcileWorkspaceState(createDraftWorkspaceState(), view.pool);
  const remaining = [...mainDeck];
  for (const card of view.pool) {
    const index = remaining.indexOf(card.name);
    if (index < 0) continue;
    remaining.splice(index, 1);
    workspace.placements[card.instance_id] = { ...workspace.placements[card.instance_id], zone: "deck" };
  }
  let index = 0;
  let seeded = workspace;
  for (const name of [...remaining, ...Object.entries(landCounts).flatMap(([name, count]) => Array<string>(count).fill(name))]) {
    seeded = addVirtualBasic(seeded, view.pool, { name, instanceId: `fixture-${index++}` });
  }
  return <LiveLimitedDeckBuilder {...props} local={{
    view, workspace: seeded, preferences, onPreferencesChange,
    interactionLocked: false,
    onWorkspaceChange: (next) => {
      for (const card of view.pool) {
        const wasMain = seeded.placements[card.instance_id]?.zone === "deck";
        const isMain = next.placements[card.instance_id]?.zone === "deck";
        if (isMain && !wasMain) onAddToDeck?.(card.name);
        if (wasMain && !isMain) onRemoveFromDeck?.(card.name);
      }
    },
    onWorkspaceTransaction: acceptTransaction,
    onAddBasicLand: () => {},
    onRemoveBasicLand: () => {},
    onSubmitDeck: (commanders = [], companion) => companion
      ? onSubmitDeck?.(commanders, companion) : onSubmitDeck?.(commanders),
  }} />;
}

function LimitedDeckBuilder(props: BuilderProps | DesignationFixture) {
  return "local" in props ? <LiveLimitedDeckBuilder {...props} /> : <DesignationFixtureBuilder {...props} />;
}

const TEST_VIEW: BuilderView = {
  status: "Deckbuilding",
  kind: "Quick",
  launch_capability: "None",
  distribution: "PickAndPass",
  commanders_required: 0,
  current_pack_number: 1,
  pick_number: 1,
  pass_direction: "Left",
  current_pack: null,
  required_pick_count: 0,
  pick_selection_mode: "Direct",
  pool: [
    {
      instance_id: "card-1",
      name: "Wind Drake",
      set_code: "dmu",
      collector_number: "58",
      rarity: "common",
      colors: ["U"],
      cmc: 3,
      type_line: "Creature - Drake",
    },
  ],
  draft_effects: [],
  pool_groups: {
    color_groups: [],
    type_groups: [],
    cmc_groups: [],
    rarity_groups: [],
    type_filter_options: [],
    color_filter_options: [],
    color_counts: { white: 0, blue: 1, black: 0, red: 0, green: 0 },
    workspace_capabilities: { rarity_group_order: [] },
    workspace_row_classification: { creature_instance_ids: [], noncreature_instance_ids: [] },
  },
  seats: [],
  cards_per_pack: 14,
  pack_sizes: [14, 14, 14],
  pack_set_codes: ["TST", "TST", "TST"],
  pack_pick_steps: [14, 14, 14],
  pick_steps_per_pack: 14,
  pack_count: 3,
  min_deck_size: 40,
  addable_cards: ["Plains", "Island", "Academy Ruins"],
  timer_remaining_ms: null,
  standings: [],
  current_round: 0,
  next_pairing_round: 1,
  tournament_format: "Swiss",
  pod_policy: "Competitive",
  pairings: [],
  match_config: { match_type: "Bo1" },
};

function Harness() {
  const [mainDeck, setMainDeck] = useState<string[]>([]);

  return (
    <LimitedDeckBuilder
      view={TEST_VIEW}
      mainDeck={mainDeck}
      landCounts={{}}
      onAddToDeck={(cardName) => setMainDeck((prev) => [...prev, cardName])}
      onRemoveFromDeck={(cardName) =>
        setMainDeck((prev) => {
          const idx = prev.indexOf(cardName);
          if (idx < 0) return prev;
          const next = prev.slice();
          next.splice(idx, 1);
          return next;
        })
      }
      onSetLandCount={() => {}}
      onSubmitDeck={() => {}}
      showSuggestions={false}
    />
  );
}

describe("LimitedDeckBuilder", () => {
  afterEach(() => {
    cleanup();
    vi.useRealTimers();
    compatibilityHarness.evaluate.mockClear();
    compatibilityHarness.evaluate.mockImplementation(async () => compatibleResult());
    compatibilityHarness.cardDataCache.clear();
    compatibilityHarness.colorCaptures.length = 0;
  });

  it("updates mana curve when a card is added from pool", async () => {
    render(<Harness />);
    await settleWorkspaceAnalysis();

    expect(screen.getByRole("meter", { name: "Mana value 3" })).toHaveAttribute("aria-valuenow", "0");

    fireEvent.click(screen.getByRole("button", { name: /wind drake/i }));
    await settleWorkspaceAnalysis();

    expect(screen.getByRole("meter", { name: "Mana value 3" })).toHaveAttribute("aria-valuenow", "1");
  });

  it("adds_basic_lands_through_the_phone_compact_lands_picker", async () => {
    const onAddBasicLand = vi.fn();
    const onAutoSuggestLands = vi.fn();
    render(
      <LimitedDeckBuilder
        local={{
          view: TEST_VIEW,
          workspace: {
            schemaVersion: 1,
            placements: { "card-1": { zone: "deck", row: 0, column: 0, order: 0 } },
            virtualBasics: [],
          },
          preferences: createDefaultDraftWorkspacePreferences(),
          interactionLocked: false,
          onWorkspaceChange: () => {},
          onPreferencesChange: () => {},
          onSubmitDeck: () => {},
          onWorkspaceTransaction: acceptTransaction,
          onAddBasicLand,
          onRemoveBasicLand: () => {},
          onAutoSuggestLands,
        }}
        responsiveLayout="phone-portrait"
        showSuggestions
      />,
    );
    await settleWorkspaceAnalysis();

    const addLands = screen.getByRole("button", { name: "Add Lands" });
    expect(addLands).toHaveClass("min-h-11");
    const autoLands = screen.getByRole("button", { name: "Auto Lands" });
    expect(autoLands).toHaveClass("min-h-11");
    expect(screen.queryAllByRole("button", { name: "Auto Lands" })).toHaveLength(1);
    fireEvent.click(autoLands);
    expect(onAutoSuggestLands).toHaveBeenCalledOnce();
    fireEvent.click(addLands);
    const picker = screen.getByRole("dialog", { name: "Add Lands" });
    expect(within(picker).queryByRole("button", { name: "Auto Lands" })).toBeNull();
    fireEvent.click(within(picker).getByRole("button", { name: "Add Plains" }));
    expect(onAddBasicLand).toHaveBeenCalledWith("Plains");
  });

  it.each(["tablet-portrait", "tablet-landscape"] as const)(
    "uses Add lands in the %s Deck", async (responsiveLayout) => {
      const onAutoSuggestLands = vi.fn();
      render(
        <LimitedDeckBuilder
          local={{
            view: TEST_VIEW,
            workspace: {
              schemaVersion: 1,
              placements: { "card-1": { zone: "deck", row: 0, column: 0, order: 0 } },
              virtualBasics: [],
            },
            preferences: { ...createDefaultDraftWorkspacePreferences(), explicitView: "compact" },
            interactionLocked: false,
            onWorkspaceChange: () => {},
            onPreferencesChange: () => {},
            onSubmitDeck: () => {},
            onWorkspaceTransaction: acceptTransaction,
            onAddBasicLand: () => {},
            onRemoveBasicLand: () => {},
            onAutoSuggestLands,
          }}
          responsiveLayout={responsiveLayout}
        />,
      );
      await settleWorkspaceAnalysis();

      if (responsiveLayout === "tablet-portrait") fireEvent.click(screen.getByRole("button", { name: "Deck 1" }));
      const addLands = screen.getByRole("button", { name: "Add Lands" });
      expect(addLands).toHaveClass("min-h-11");
      expect(screen.queryByRole("button", { name: "Lands" })).not.toBeInTheDocument();
      const autoLands = screen.getByRole("button", { name: "Auto Lands" });
      expect(autoLands).toHaveClass("min-h-11");
      fireEvent.click(autoLands);
      expect(onAutoSuggestLands).toHaveBeenCalledOnce();
      fireEvent.click(addLands);
      const picker = screen.getByRole("dialog", { name: "Add Lands" });
      expect(within(picker).queryByRole("button", { name: "Auto Lands" })).toBeNull();
    },
  );

  it.each(["phone-portrait", "phone-landscape", "tablet-portrait", "tablet-landscape"] as const)(
    "puts the nonempty Pool first in the %s builder", (responsiveLayout) => {
    const sideboardCards = Array.from({ length: 4 }, (_, index) => ({
      ...TEST_VIEW.pool[0],
      instance_id: `side-${index}`,
      name: `Side ${index}`,
    }));
    render(
      <LimitedDeckBuilder
        local={{
          view: { ...TEST_VIEW, pool: sideboardCards },
          workspace: {
            schemaVersion: 1,
            placements: Object.fromEntries(sideboardCards.map((card, index) => [
              card.instance_id,
              { zone: "sideboard" as const, row: 0 as const, column: 0, order: index },
            ])),
            virtualBasics: [],
          },
          preferences: {
            ...createDefaultDraftWorkspacePreferences(),
            explicitView: "board",
            sideboardCollapsed: false,
            builderPhoneSideboardCollapsed: false,
          },
          interactionLocked: false,
          onWorkspaceChange: () => {},
          onPreferencesChange: () => {},
          onSubmitDeck: () => {},
          onWorkspaceTransaction: acceptTransaction,
          onAddBasicLand: () => {},
          onRemoveBasicLand: () => {},
        }}
        responsiveLayout={responsiveLayout}
      />,
    );

    if (responsiveLayout.startsWith("phone")) {
      expect(screen.getByRole("tab", { name: "Pool (4)" })).toHaveAttribute("aria-selected", "true");
      expect(screen.getByRole("tab", { name: "Deck (0)" })).toHaveAttribute("aria-selected", "false");
      expect(screen.getByRole("button", { name: "Move Side 0 to Deck" })).toBeVisible();
    } else {
      expect(screen.getByRole("region", { name: "Pool" })).toBeVisible();
      if (responsiveLayout === "tablet-portrait") {
        expect(screen.queryByRole("region", { name: "Deck" })).toBeNull();
        expect(screen.getByRole("button", { name: "Deck 0" })).toHaveAttribute("aria-expanded", "false");
      } else {
        expect(screen.getByRole("region", { name: "Deck" })).toBeVisible();
        expect(screen.getByRole("heading", { name: "Deck (0 cards)" })).toBeVisible();
      }
    }
  });

  it("keeps the tablet portrait generic summary and actions docked while leaving statistics tables on desktop", async () => {
      const suggestDeck = vi.fn();
      const rejectSubmission = vi.fn(async () => {
        throw new Error("submission rejected");
      });
      const land = {
        instance_id: "land-1",
        name: "Island",
        set_code: "dmu",
        collector_number: "259",
        rarity: "common" as const,
        colors: [],
        cmc: 0,
        type_line: "Basic Land - Island",
      };
      const view = {
        ...TEST_VIEW,
        min_deck_size: 1,
        pool: [...TEST_VIEW.pool, land],
      };
      const { container } = render(
        <LimitedDeckBuilder
          local={{
            view,
            workspace: {
              schemaVersion: 1,
              placements: {
                "card-1": { zone: "deck", row: 0, column: 0, order: 0 },
                "land-1": { zone: "deck", row: 0, column: 1, order: 0 },
              },
              virtualBasics: [],
            },
            preferences: { ...createDefaultDraftWorkspacePreferences(), explicitView: "compact" },
            interactionLocked: false,
            onWorkspaceChange: () => {},
            onPreferencesChange: () => {},
            onSubmitDeck: rejectSubmission,
            onWorkspaceTransaction: acceptTransaction,
            onAddBasicLand: () => {},
            onRemoveBasicLand: () => {},
            onAutoSuggestDeck: suggestDeck,
          }}
          responsiveLayout="tablet-portrait"
          showSuggestions={false}
        />,
      );
      await settleWorkspaceAnalysis();

      const dock = container.querySelector<HTMLElement>("[data-tablet-builder-dock]")!;
      expect(container.querySelector("[data-responsive-builder-layout='tablet-portrait']"))
        .toHaveClass("h-[calc(100dvh_-_4rem)]");
      expect(container.querySelector("[data-tablet-builder-board]")).toHaveClass("flex-1");
      expect(dock).toHaveClass("shrink-0");
      expect(container.querySelector("[data-tablet-builder-summary]")).toHaveClass("grid-cols-4");
      expect(within(dock).getByText("Mana Curve").closest("section")).toHaveClass("col-span-3");
      expect(within(dock).getByText("Average Mana Cost").closest("section")).toHaveClass("col-span-1");
      expect(within(dock).getByText("3.00")).toBeInTheDocument();
      expect(container.querySelectorAll("table")).toHaveLength(0);

      expect(within(dock).getByRole("button", { name: "Suggest Deck" })).toBeEnabled();
      expect(suggestDeck).not.toHaveBeenCalled();

      const actions = container.querySelector<HTMLElement>("[data-tablet-builder-actions]")!;
      expect(actions).toHaveClass("grid-cols-2");
      const submit = within(actions).getByRole("button", { name: "Submit Deck" });
      await waitFor(() => expect(submit).toBeEnabled());
      fireEvent.click(submit);
      expect(await screen.findByRole("alert")).toHaveTextContent("submission rejected");
      expect(container.querySelector("[data-tablet-builder-actions]")).toBe(actions);
      expect(container.querySelector("[data-tablet-landscape-builder-row]")).not.toBeInTheDocument();
    });

  it("shows the whole-deck status on the collapsed tablet portrait bar", async () => {
    const land = { ...TEST_VIEW.pool[0], name: "Evolving Wilds", type_line: "Land" };
    const view = { ...TEST_VIEW, pool: [land] };
    const workspace = addVirtualBasic({
      ...createDraftWorkspaceState(),
      placements: { [land.instance_id]: { zone: "deck", row: 0, column: 0, order: 0 } },
    }, view.pool, { name: "Forest", instanceId: "added-forest" });

    render(<LiveLimitedDeckBuilder
      responsiveLayout="tablet-portrait"
      local={{
        view, workspace,
        preferences: createDefaultDraftWorkspacePreferences(),
        interactionLocked: false,
        onWorkspaceChange: () => {},
        onPreferencesChange: () => {},
        onSubmitDeck: () => {},
        onWorkspaceTransaction: acceptTransaction,
        onAddBasicLand: () => {},
        onRemoveBasicLand: () => {},
      }}
    />);
    await settleWorkspaceAnalysis();
    const bar = screen.getByRole("button", { name: "Deck 2" });
    expect(bar).toHaveAttribute("aria-expanded", "false");
    expect(bar).toHaveAccessibleDescription(/2 \/ 40 cards.*0 spells \+ 2 lands.*38 more needed/);
  });

  it("uses container height unchanged for embedded tablet builders", () => {
    const { container } = render(
      <LimitedDeckBuilder
        local={{
          view: TEST_VIEW,
          workspace: { schemaVersion: 1, placements: {}, virtualBasics: [] },
          preferences: createDefaultDraftWorkspacePreferences(),
          interactionLocked: false,
          onWorkspaceChange: () => {},
          onPreferencesChange: () => {},
          onSubmitDeck: () => {},
          onWorkspaceTransaction: acceptTransaction,
          onAddBasicLand: () => {},
          onRemoveBasicLand: () => {},
        }}
        responsiveLayout="tablet-landscape"
        responsiveHeightMode="container"
      />,
    );

    expect(container.querySelector("[data-responsive-builder-layout='tablet-landscape']"))
      .toHaveClass("h-full");
    expect(container.querySelector("[data-responsive-builder-layout='tablet-landscape']"))
      .not.toHaveClass("h-[calc(100dvh_-_4rem)]");
  });

  it("uses one ordered four-cell tablet landscape dock regardless of the saved view preference", async () => {
    const suggestDeck = vi.fn();
    const rejectSubmission = vi.fn(async () => {
      throw new Error("submission rejected");
    });
    const preferences = { ...createDefaultDraftWorkspacePreferences(), explicitView: "compact" as const };
    const onPreferencesChange = vi.fn();
    const local = {
      view: { ...TEST_VIEW, min_deck_size: 1 },
      workspace: {
        schemaVersion: 1 as const,
        placements: { "card-1": { zone: "deck" as const, row: 0, column: 0, order: 0 } },
        virtualBasics: [],
      },
      preferences,
      interactionLocked: false,
      onWorkspaceChange: () => {},
      onPreferencesChange,
      onSubmitDeck: rejectSubmission,
      onWorkspaceTransaction: acceptTransaction,
      onAddBasicLand: () => {},
      onRemoveBasicLand: () => {},
      onAutoSuggestDeck: suggestDeck,
    };
    const { container, rerender } = render(
      <LimitedDeckBuilder local={local} responsiveLayout="tablet-landscape" showSuggestions />,
    );
    await settleWorkspaceAnalysis();

    const board = container.querySelector<HTMLElement>("[data-tablet-landscape-builder-board]")!;
    const dock = container.querySelector<HTMLElement>("[data-tablet-landscape-builder-dock]")!;
    const row = container.querySelector<HTMLElement>("[data-tablet-landscape-builder-row]")!;
    expect(board).toHaveClass("flex-1");
    expect(dock).toHaveClass("shrink-0");
    expect(row).toHaveClass(
      "grid-cols-[minmax(0,45fr)_minmax(0,15fr)_minmax(0,20fr)_minmax(0,20fr)]",
    );
    expect(row).not.toHaveClass("overflow-hidden");
    expect(Array.from(row.children).map((slot) => slot.getAttribute("data-tablet-landscape-builder-slot")))
      .toEqual(["curve", "average", "suggest", "submit"]);
    for (const slot of Array.from(row.children)) expect(slot).toHaveClass("min-w-0");
    const compactCurve = row.querySelector<HTMLElement>("[data-mana-curve-presentation='compact']")!;
    expect(compactCurve).toBeInTheDocument();
    expect(compactCurve.querySelectorAll("[data-mana-curve-count]")).toHaveLength(7);
    expect(Array.from(compactCurve.querySelectorAll("[data-mana-curve-bucket]"), (bucket) => bucket.textContent))
      .toEqual(["0", "1", "2", "3", "4", "5", "6+"]);
    expect(container.querySelector("[data-tablet-builder-summary]")).not.toBeInTheDocument();
    expect(container.querySelector("[data-tablet-builder-actions]")).not.toBeInTheDocument();

    expect(screen.getByRole("heading", { name: "Deck (1 card)" })).toBeVisible();
    expect(onPreferencesChange).not.toHaveBeenCalled();

    rerender(
      <LimitedDeckBuilder
        local={{ ...local, preferences: { ...preferences, explicitView: "board" } }}
        responsiveLayout="tablet-landscape"
        showSuggestions
      />,
    );
    expect(container.querySelector("[data-board-columns]")).toBeInTheDocument();
    expect(container.querySelectorAll("[data-mana-curve-presentation='compact'] [data-mana-curve-bucket]")).toHaveLength(7);
    expect(screen.queryByRole("button", { name: "Text builder" })).toBeNull();
    expect(onPreferencesChange).not.toHaveBeenCalled();

    const suggest = within(row).getByRole("button", { name: "Suggest Deck" });
    expect(suggest).toHaveClass("min-h-11", "px-4", "py-2", "text-sm");
    fireEvent.click(suggest);
    expect(suggestDeck).toHaveBeenCalledOnce();
    const submit = within(row).getByRole("button", { name: "Submit Deck" });
    expect(submit).toHaveClass("min-h-11", "px-4", "py-2", "text-sm");
    await waitFor(() => expect(submit).toBeEnabled());
    fireEvent.click(submit);
    const alert = await screen.findByRole("alert");
    expect(alert).toHaveTextContent("submission rejected");
    expect(row.compareDocumentPosition(alert) & Node.DOCUMENT_POSITION_FOLLOWING).not.toBe(0);
  });

  it("prevents concurrent workspace deck submissions", async () => {
    let resolveSubmission!: () => void;
    const submitDeck = vi.fn(() => new Promise<void>((resolve) => {
      resolveSubmission = resolve;
    }));
    render(
      <LimitedDeckBuilder
        local={{
          view: { ...TEST_VIEW, min_deck_size: 1 },
          workspace: {
            schemaVersion: 1,
            placements: { "card-1": { zone: "deck", row: 0, column: 0, order: 0 } },
            virtualBasics: [],
          },
          preferences: createDefaultDraftWorkspacePreferences(),
          interactionLocked: false,
          onWorkspaceChange: () => {},
          onPreferencesChange: () => {},
          onSubmitDeck: submitDeck,
          onWorkspaceTransaction: acceptTransaction,
          onAddBasicLand: () => {},
          onRemoveBasicLand: () => {},
        }}
        responsiveLayout="tablet-landscape"
        showSuggestions={false}
      />,
    );

    const submit = screen.getByRole("button", { name: "Submit Deck" });
    await waitFor(() => expect(submit).toBeEnabled());
    fireEvent.click(submit);
    expect(submitDeck).toHaveBeenCalledOnce();
    expect(submit).toBeDisabled();
    fireEvent.click(submit);
    expect(submitDeck).toHaveBeenCalledOnce();

    await act(async () => resolveSubmission());
    expect(submit).not.toBeDisabled();
  });

  it.each(["tablet-portrait", "phone-portrait", "phone-landscape", "desktop"] as const)(
    "does not emit tablet landscape markers in %s",
    (responsiveLayout) => {
      const { container } = render(
        <LimitedDeckBuilder
          local={{
            view: TEST_VIEW,
            workspace: {
              schemaVersion: 1,
              placements: { "card-1": { zone: "deck", row: 0, column: 0, order: 0 } },
              virtualBasics: [],
            },
            preferences: createDefaultDraftWorkspacePreferences(),
            interactionLocked: false,
            onWorkspaceChange: () => {},
            onPreferencesChange: () => {},
            onSubmitDeck: () => {},
            onWorkspaceTransaction: acceptTransaction,
            onAddBasicLand: () => {},
            onRemoveBasicLand: () => {},
          }}
          responsiveLayout={responsiveLayout}
        />,
      );

      expect(container.querySelector("[data-tablet-landscape-builder-board]")).not.toBeInTheDocument();
      expect(container.querySelector("[data-tablet-landscape-builder-dock]")).not.toBeInTheDocument();
      expect(container.querySelector("[data-tablet-landscape-builder-row]")).not.toBeInTheDocument();
      expect(container.querySelector("[data-tablet-landscape-builder-slot]")).not.toBeInTheDocument();
      if (responsiveLayout.startsWith("phone")) {
        fireEvent.click(screen.getByRole("tab", { name: /^Deck \(/ }));
        const mobileAnalysis = container.querySelector<HTMLElement>("[data-mobile-builder-analysis]")!;
        expect(mobileAnalysis.querySelector("[data-mana-curve-presentation='compact']"))
          .toBeInTheDocument();
        expect(container.querySelector("[data-desktop-builder-analysis]"))
          .not.toBeInTheDocument();
      } else {
        expect(container.querySelector("[data-mana-curve-presentation]")).toBeInTheDocument();
      }
    },
  );

  it("keeps the desktop DeckStatistics average nonland-only for the spell-and-land fixture", async () => {
    const land = {
      instance_id: "land-1",
      name: "Island",
      set_code: "dmu",
      collector_number: "259",
      rarity: "common" as const,
      colors: [],
      cmc: 0,
      type_line: "Basic Land - Island",
    };
    render(
      <LimitedDeckBuilder
        local={{
          view: { ...TEST_VIEW, min_deck_size: 1, pool: [...TEST_VIEW.pool, land] },
          workspace: {
            schemaVersion: 1,
            placements: {
              "card-1": { zone: "deck", row: 0, column: 0, order: 0 },
              "land-1": { zone: "deck", row: 0, column: 1, order: 0 },
            },
            virtualBasics: [],
          },
          preferences: createDefaultDraftWorkspacePreferences(),
          interactionLocked: false,
          onWorkspaceChange: () => {},
          onPreferencesChange: () => {},
          onSubmitDeck: () => {},
          onWorkspaceTransaction: acceptTransaction,
          onAddBasicLand: () => {},
          onRemoveBasicLand: () => {},
        }}
        responsiveLayout="desktop"
      />,
    );
    await settleWorkspaceAnalysis();

    expect(screen.queryByText("Average Mana Cost")).not.toBeInTheDocument();
    const controls = screen.getByRole("button", { name: "Deck Stats" }).closest("[data-desktop-deck-controls]")!;
    expect(Array.from(controls.querySelectorAll("button")).map((button) => button.textContent))
      .toEqual(["Add Lands", "Deck Stats", "Export", "Sample Hand", "Clear deck"]);

    fireEvent.click(screen.getByRole("button", { name: "Deck Stats" }));

    const dialog = screen.getByRole("dialog", { name: "Deck Stats" });
    expect(within(dialog).getByText("Mana Curve")).toBeInTheDocument();
    expect(within(dialog).getByText("Average Mana Cost")).toBeInTheDocument();
    expect(within(dialog).getByText("3.00")).toBeInTheDocument();
    expect(within(dialog).getAllByRole("table")).toHaveLength(2);
  });

  it.each([
    ["tablet-portrait", "[data-tablet-builder-actions]", ["Submit Deck"], "grid-cols-1"],
    ["tablet-landscape", "[data-tablet-landscape-builder-row]", ["Mana Curve", "Average Mana Cost", "Submit Deck"], "grid-cols-[minmax(0,55fr)_minmax(0,20fr)_minmax(0,25fr)]"],
  ] as const)("omits unsupported tablet Suggest Deck actions in %s", (
    responsiveLayout,
    containerSelector,
    controlNames,
    gridClass,
  ) => {
    const { container } = render(
      <LimitedDeckBuilder
        local={{
          view: { ...TEST_VIEW, min_deck_size: 1 },
          workspace: {
            schemaVersion: 1,
            placements: { "card-1": { zone: "deck", row: 0, column: 0, order: 0 } },
            virtualBasics: [],
          },
          preferences: createDefaultDraftWorkspacePreferences(),
          interactionLocked: false,
          onWorkspaceChange: () => {},
          onPreferencesChange: () => {},
          onSubmitDeck: () => {},
          onWorkspaceTransaction: acceptTransaction,
          onAddBasicLand: () => {},
          onRemoveBasicLand: () => {},
          capabilities: { kind: "editable-pool", suggestions: true },
        }}
        responsiveLayout={responsiveLayout}
        showSuggestions
      />,
    );

    const controls = container.querySelector<HTMLElement>(containerSelector)!;
    expect(controls).toHaveClass(gridClass);
    expect(within(controls).queryByRole("button", { name: "Suggest Deck" })).not.toBeInTheDocument();
    for (const controlName of controlNames) {
      expect(within(controls).getByText(controlName)).toBeInTheDocument();
    }
  });

  it("keeps desktop Deck actions and the submission footer outside the scrolling card area", async () => {
    const suggestDeck = vi.fn();
    const submitDeck = vi.fn();
    const { container } = render(
      <LimitedDeckBuilder
        local={{
          view: { ...TEST_VIEW, min_deck_size: 1 },
          workspace: {
            schemaVersion: 1,
            placements: { "card-1": { zone: "deck", row: 0, column: 0, order: 0 } },
            virtualBasics: [],
          },
          preferences: createDefaultDraftWorkspacePreferences(),
          interactionLocked: false,
          onWorkspaceChange: () => {},
          onPreferencesChange: () => {},
          onSubmitDeck: submitDeck,
          onWorkspaceTransaction: acceptTransaction,
          onAddBasicLand: () => {},
          onRemoveBasicLand: () => {},
          onAutoSuggestDeck: suggestDeck,
        }}
        responsiveLayout="desktop"
        showSuggestions
      />,
    );
    await settleWorkspaceAnalysis();

    const deckControls = container.querySelector<HTMLElement>("[data-desktop-deck-controls]")!;
    expect(Array.from(deckControls.querySelectorAll("button")).map((button) => button.textContent))
      .toEqual(["Add Lands", "Deck Stats", "Export", "Sample Hand", "Suggest Deck", "Clear deck"]);
    const deckRail = container.querySelector<HTMLElement>("[data-builder-deck-rail]")!;
    const heading = within(deckRail).getByRole("heading", { name: "Deck (1 card)" });
    const deckScroll = deckRail.querySelector("[data-builder-deck-scroll]")!;
    const footer = deckRail.querySelector<HTMLElement>("[data-builder-deck-footer]")!;
    const deckStatus = footer.querySelector("[data-deck-status]")!;
    const submit = within(footer).getByRole("button", { name: "Submit Deck" });
    const cardArea = deckRail.querySelector<HTMLElement>("[data-card-area]")!;
    expect(heading.compareDocumentPosition(deckControls) & Node.DOCUMENT_POSITION_FOLLOWING).not.toBe(0);
    expect(deckControls.compareDocumentPosition(deckScroll) & Node.DOCUMENT_POSITION_FOLLOWING).not.toBe(0);
    expect(deckRail).toHaveClass("flex", "flex-col");
    expect(deckScroll).toHaveClass("flex-1", "min-h-40", "overflow-auto", "[contain:size]");
    expect(deckScroll).toContainElement(cardArea);
    expect(deckScroll.compareDocumentPosition(footer) & Node.DOCUMENT_POSITION_FOLLOWING).not.toBe(0);
    expect(deckScroll).not.toContainElement(footer);
    expect(footer).toHaveClass("shrink-0");
    expect(footer.querySelector("[data-mana-curve]")).toBeInTheDocument();
    await waitFor(() => expect(submit).toHaveClass("w-full", "bg-emerald-950/56"));
    expect(within(deckControls).getByRole("button", { name: "Suggest Deck" }))
      .toHaveClass("bg-emerald-950/56");
    expect(deckStatus.compareDocumentPosition(submit) & Node.DOCUMENT_POSITION_FOLLOWING).not.toBe(0);
    expect(container.querySelector("[data-desktop-builder-analysis]")).not.toBeInTheDocument();

    fireEvent.click(within(deckControls).getByRole("button", { name: "Suggest Deck" }));
    await waitFor(() => expect(submit).toBeEnabled());
    fireEvent.click(submit);
    expect(suggestDeck).toHaveBeenCalledOnce();
    expect(submitDeck).toHaveBeenCalledWith([]);
  });

  it("places the Deck's actions, status and Submit in the Boards Deck header", async () => {
    const submitDeck = vi.fn();
    const { container } = render(
      <LimitedDeckBuilder
        local={{
          view: { ...TEST_VIEW, min_deck_size: 1 },
          workspace: {
            schemaVersion: 1,
            placements: { "card-1": { zone: "deck", row: 0, column: 0, order: 0 } },
            virtualBasics: [],
          },
          preferences: { ...createDefaultDraftWorkspacePreferences(), builderLayout: "boards" },
          interactionLocked: false,
          onWorkspaceChange: () => {},
          onPreferencesChange: () => {},
          onSubmitDeck: submitDeck,
          onWorkspaceTransaction: acceptTransaction,
          onAddBasicLand: () => {},
          onRemoveBasicLand: () => {},
        }}
        responsiveLayout="desktop"
      />,
    );
    await settleWorkspaceAnalysis();

    expect(container.querySelector("[data-builder-deck-rail]")).not.toBeInTheDocument();
    expect(container.querySelector("[data-builder-deck-footer]")).not.toBeInTheDocument();
    const deck = container.querySelector<HTMLElement>("[data-builder-layout='boards'] > [data-zone='deck']")!;
    const toolbar = within(deck).getByRole("toolbar", { name: "Board layout" });
    expect(within(toolbar).getByRole("heading", { name: "Deck (1 card)" })).toBeInTheDocument();
    expect(within(toolbar).getByRole("button", { name: "Group by" })).toBeInTheDocument();
    const deckControls = toolbar.querySelector<HTMLElement>("[data-desktop-deck-controls]")!;
    expect(Array.from(deckControls.querySelectorAll("button")).map((button) => button.textContent))
      .toEqual(["Add Lands", "Deck Stats", "Export", "Sample Hand", "Clear deck"]);
    const deckStatus = toolbar.querySelector("[data-deck-status]")!;
    const submit = within(toolbar).getByRole("button", { name: "Submit Deck" });
    expect(deckControls.compareDocumentPosition(deckStatus) & Node.DOCUMENT_POSITION_FOLLOWING).not.toBe(0);
    expect(deckStatus.compareDocumentPosition(submit) & Node.DOCUMENT_POSITION_FOLLOWING).not.toBe(0);
    expect(submit).not.toHaveClass("w-full");
    expect(screen.getAllByRole("button", { name: "Submit Deck" })).toHaveLength(1);
    expect(within(toolbar.querySelector<HTMLElement>("[data-builder-layout-switch]")!)
      .getByRole("button", { name: "Layout" })).toHaveTextContent("Boards");
    await waitFor(() => expect(submit).toBeEnabled());
    fireEvent.click(submit);
    expect(submitDeck).toHaveBeenCalledWith([]);
  });

  it("keeps the Stacks rail's status and curve above its lands, with Submit pinned below them", async () => {
    const { container } = render(
      <LimitedDeckBuilder
        local={{
          view: { ...TEST_VIEW, min_deck_size: 1 },
          workspace: {
            schemaVersion: 1,
            placements: { "card-1": { zone: "deck", row: 0, column: 0, order: 0 } },
            virtualBasics: [],
          },
          preferences: { ...createDefaultDraftWorkspacePreferences(), builderLayout: "stacks" },
          interactionLocked: false,
          onWorkspaceChange: () => {},
          onPreferencesChange: () => {},
          onSubmitDeck: () => {},
          onWorkspaceTransaction: acceptTransaction,
          onAddBasicLand: () => {},
          onRemoveBasicLand: () => {},
        }}
        responsiveLayout="desktop"
      />,
    );
    await settleWorkspaceAnalysis();

    const rail = screen.getByRole("complementary", { name: "Deck summary" });
    const scroll = rail.querySelector<HTMLElement>("[data-deck-side-rail-scroll]")!;
    const footer = rail.querySelector<HTMLElement>("[data-deck-side-rail-footer]")!;
    const [status, curve, lands] = ["[data-deck-status]", "[data-mana-curve]", "[data-stacks-lands]"]
      .map((selector) => scroll.querySelector(selector)!);
    expect(status.compareDocumentPosition(curve) & Node.DOCUMENT_POSITION_FOLLOWING).not.toBe(0);
    expect(curve.compareDocumentPosition(lands) & Node.DOCUMENT_POSITION_FOLLOWING).not.toBe(0);
    expect(within(footer).getByRole("button", { name: "Submit Deck" })).toBeInTheDocument();
    expect(within(scroll).queryByRole("button", { name: "Submit Deck" })).toBeNull();
    expect(screen.getAllByRole("button", { name: "Submit Deck" })).toHaveLength(1);
    expect(container.querySelector("[data-builder-layout='stacks']")).toContainElement(rail);
  });

  it("lists the Deck in the engine's creature, spell and land sections and returns one copy per click", async () => {
    const creature = { ...TEST_VIEW.pool[0], instance_id: "bears", name: "Grizzly Bears", colors: ["G"], cmc: 2, type_line: "Creature - Bear" };
    const spell = { ...TEST_VIEW.pool[0], instance_id: "shock", name: "Shock", colors: ["R"], cmc: 1, type_line: "Instant" };
    const wilds = { ...TEST_VIEW.pool[0], instance_id: "wilds", name: "Evolving Wilds", colors: [], cmc: 0, type_line: "Land" };
    const entry = (card: typeof creature) => ({ card, count: 1, instance_ids: [card.instance_id] });
    const view = {
      ...TEST_VIEW,
      pool: [creature, spell, wilds],
      pool_groups: {
        ...TEST_VIEW.pool_groups,
        // The engine's groups: mana value order, the exclusive Land type group
        // and the creature row classification.
        cmc_groups: [
          { kind: "mana_value0", total: 1, cards: [entry(wilds)] },
          { kind: "mana_value1", total: 1, cards: [entry(spell)] },
          { kind: "mana_value2", total: 1, cards: [entry(creature)] },
        ],
        type_groups: [
          { kind: "creature", total: 1, cards: [entry(creature)] },
          { kind: "instant", total: 1, cards: [entry(spell)] },
          { kind: "land", total: 1, cards: [entry(wilds)] },
        ],
        workspace_row_classification: { creature_instance_ids: ["bears"], noncreature_instance_ids: ["shock", "wilds"] },
      },
    } as BuilderView;
    const changes = vi.fn();
    function ListHarness() {
      const [workspace, setWorkspace] = useState<DraftWorkspaceState>({
        schemaVersion: 1,
        placements: {
          bears: { zone: "deck", row: 0, column: 0, order: 0 },
          shock: { zone: "deck", row: 0, column: 0, order: 1 },
          wilds: { zone: "deck", row: 0, column: 0, order: 2 },
          "plains-1": { zone: "deck", row: 0, column: 0, order: 3 },
          "plains-2": { zone: "deck", row: 0, column: 0, order: 4 },
        },
        virtualBasics: [{ instanceId: "plains-1", name: "Plains" }, { instanceId: "plains-2", name: "Plains" }],
      });
      return (
        <LimitedDeckBuilder
          local={{
            view,
            workspace,
            preferences: { ...createDefaultDraftWorkspacePreferences(), builderLayout: "list" },
            interactionLocked: false,
            onWorkspaceChange: (next) => { changes(next); setWorkspace(next); },
            onPreferencesChange: () => {},
            onSubmitDeck: () => {},
            onWorkspaceTransaction: acceptTransaction,
            onAddBasicLand: () => {},
            onRemoveBasicLand: () => {},
          }}
          responsiveLayout="desktop"
        />
      );
    }
    const { container } = render(<ListHarness />);
    await settleWorkspaceAnalysis();

    const rail = screen.getByRole("complementary", { name: "Deck" });
    const section = (name: string) => within(rail).getByRole("region", { name });
    await waitFor(() => expect(within(section("Lands")).getByRole("button", { name: "Remove Plains" })).toBeInTheDocument());
    expect([...rail.querySelectorAll("[data-deck-text-list-section]")].map((element) => element.getAttribute("data-deck-text-list-section")))
      .toEqual(["creatures", "noncreature_spells", "lands"]);
    expect(within(section("Creatures")).getByRole("button", { name: "Move Grizzly Bears to Pool" })).toBeInTheDocument();
    expect(within(section("Noncreature spells")).getByRole("button", { name: "Move Shock to Pool" })).toBeInTheDocument();
    expect(within(section("Lands")).getByRole("button", { name: "Move Evolving Wilds to Pool" })).toBeInTheDocument();
    const plains = within(section("Lands")).getByRole("button", { name: "Remove Plains" });
    expect(plains).toHaveClass("max-[1200px]:min-h-11", "max-[1200px]:min-w-11");
    expect(plains.querySelector("[data-deck-text-row-count]")).toHaveTextContent("2");
    // The rail: its Layout choice and the Deck's controls above, the list in the
    // middle, and the curve, counts and Submit pinned below it.
    expect(rail.querySelector("[data-builder-layout-switch]")).toBeInTheDocument();
    expect(within(rail).getByRole("button", { name: /^Add (Lands|Cards)$/ })).toBeInTheDocument();
    const footer = rail.querySelector<HTMLElement>("[data-deck-side-rail-footer]")!;
    expect(footer.querySelector("[data-mana-curve]")).toBeInTheDocument();
    expect(footer.querySelector("[data-deck-status]")).toBeInTheDocument();
    expect(within(footer).getByRole("button", { name: "Submit Deck" })).toBeInTheDocument();
    expect(container.querySelector("[data-builder-layout='list'] [data-zone='deck']")).toBeNull();

    // One click returns one copy: an added Plains goes first, a drafted copy back to the Pool.
    fireEvent.click(plains);
    expect(changes.mock.lastCall?.[0].virtualBasics).toEqual([{ instanceId: "plains-1", name: "Plains" }]);
    await waitFor(() => expect(within(section("Lands")).getByRole("button", { name: "Remove Plains" })
      .querySelector("[data-deck-text-row-count]")).toHaveTextContent("1"));
    fireEvent.click(within(section("Creatures")).getByRole("button", { name: "Move Grizzly Bears to Pool" }));
    expect(changes.mock.lastCall?.[0].placements.bears.zone).toBe("sideboard");
    await waitFor(() => expect(within(rail).queryByRole("region", { name: "Creatures" })).toBeNull());
    // The Pool board shows it, and a click there sends it back to the list.
    const pool = container.querySelector<HTMLElement>("[data-builder-layout='list'] [data-zone='sideboard']")!;
    fireEvent.click(pool.querySelector<HTMLButtonElement>('[data-instance-id="bears"] > button')!);
    expect(changes.mock.lastCall?.[0].placements.bears.zone).toBe("deck");
    await waitFor(() => expect(within(section("Creatures")).getByRole("button", { name: "Move Grizzly Bears to Pool" }))
      .toBeInTheDocument());
  });

  it("inspects the hovered Pool or Deck card in the Inspector panel above the Deck's two-column list", async () => {
    const drake = { ...TEST_VIEW.pool[0] };
    const bears = { ...TEST_VIEW.pool[0], instance_id: "card-2", name: "Grizzly Bears", colors: ["G"], cmc: 2, type_line: "Creature - Bear" };
    const view = {
      ...TEST_VIEW,
      pool: [drake, bears],
      pool_groups: {
        ...TEST_VIEW.pool_groups,
        cmc_groups: [
          { kind: "mana_value2", total: 1, cards: [{ card: bears, count: 1, instance_ids: ["card-2"] }] },
          { kind: "mana_value3", total: 1, cards: [{ card: drake, count: 1, instance_ids: ["card-1"] }] },
        ],
        workspace_row_classification: { creature_instance_ids: ["card-1", "card-2"], noncreature_instance_ids: [] },
      },
    } as BuilderView;
    for (const name of ["Grizzly Bears", "Wind Drake"]) {
      engineFaces.set(name, {
        name,
        card_type: { supertypes: [], core_types: ["Creature"], subtypes: [] },
        oracle_text: "Flying",
        keywords: [], abilities: [], triggers: [], static_abilities: [], replacements: [],
      });
    }
    onTestFinished(() => engineFaces.clear());
    const { container } = render(
      <LimitedDeckBuilder
        local={{
          view,
          workspace: {
            schemaVersion: 1,
            placements: {
              "card-1": { zone: "deck", row: 0, column: 0, order: 0 },
              "card-2": { zone: "sideboard", row: 0, column: 0, order: 0 },
            },
            virtualBasics: [],
          },
          preferences: { ...createDefaultDraftWorkspacePreferences(), builderLayout: "inspector" },
          interactionLocked: false,
          onWorkspaceChange: () => {},
          onPreferencesChange: () => {},
          onSubmitDeck: () => {},
          onWorkspaceTransaction: acceptTransaction,
          onAddBasicLand: () => {},
          onRemoveBasicLand: () => {},
        }}
        responsiveLayout="desktop"
      />,
    );
    await settleWorkspaceAnalysis();

    const panel = screen.getByRole("complementary", { name: "Card and Deck" });
    expect(within(panel).getByText("Hover or focus a card to inspect it.")).toBeInTheDocument();
    // A hovered Pool card fills the inspector and stays after the pointer leaves.
    const poolCard = container.querySelector<HTMLButtonElement>('[data-zone="sideboard"] [data-instance-id="card-2"] > button')!;
    fireEvent.mouseEnter(poolCard);
    fireEvent.mouseLeave(poolCard);
    const inspected = panel.querySelector("[data-card-inspector]")!;
    expect(inspected).toHaveAttribute("data-card-inspector", "Grizzly Bears");
    expect(within(inspected as HTMLElement).getByRole("heading", { name: "Grizzly Bears" })).toBeInTheDocument();
    expect(inspected).toHaveTextContent("Flying");
    // No floating preview while the panel shows the card.
    for (const preview of screen.getAllByTestId("hover-preview")) expect(preview).toBeEmptyDOMElement();

    // The Deck tab lists the Deck in two columns; hovering a row inspects it.
    const deckTab = within(panel).getByRole("tab", { name: "Deck (1 card)" });
    expect(deckTab).toHaveAttribute("aria-selected", "true");
    const tabPanel = within(panel).getByRole("tabpanel");
    expect(tabPanel.querySelector("ul")).toHaveClass("grid-cols-2");
    fireEvent.mouseEnter(within(tabPanel).getByRole("button", { name: "Move Wind Drake to Pool" }));
    expect(panel.querySelector("[data-card-inspector]")).toHaveAttribute("data-card-inspector", "Wind Drake");
    // The Stats tab shows the Deck's curve and statistics in its place.
    fireEvent.click(within(panel).getByRole("tab", { name: "Stats" }));
    expect(within(panel).getByRole("tab", { name: "Stats" })).toHaveAttribute("aria-selected", "true");
    expect(within(panel).getByRole("tabpanel").querySelector("[data-mana-curve]")).toBeInTheDocument();
    expect(within(panel).queryByRole("button", { name: "Move Wind Drake to Pool" })).toBeNull();
    // The footer keeps the status and Submit; the filters stand in their own rail.
    const footer = panel.querySelector<HTMLElement>("[data-deck-side-rail-footer]")!;
    expect(within(footer).getByRole("button", { name: "Submit Deck" })).toBeInTheDocument();
    expect(footer.querySelector("[data-deck-status]")).toBeInTheDocument();
    expect(screen.getByRole("complementary", { name: "Filters" })).toBeInTheDocument();
  });

  it("keeps the phone Drawer's Deck in a bar that opens to its rows, basic steppers and actions", async () => {
    const addBasic = vi.fn();
    const changes = vi.fn();
    function DrawerHarness() {
      const [workspace, setWorkspace] = useState<DraftWorkspaceState>({
        schemaVersion: 1,
        placements: { "card-1": { zone: "deck", row: 0, column: 0, order: 0 } },
        virtualBasics: [],
      });
      return (
        <LimitedDeckBuilder
          local={{
            view: { ...TEST_VIEW, min_deck_size: 1 },
            workspace,
            preferences: { ...createDefaultDraftWorkspacePreferences(), phoneBuilderLayout: "drawer" },
            interactionLocked: false,
            onWorkspaceChange: (next) => { changes(next); setWorkspace(next); },
            onPreferencesChange: () => {},
            onSubmitDeck: () => {},
            onWorkspaceTransaction: acceptTransaction,
            onAddBasicLand: addBasic,
            onRemoveBasicLand: () => {},
          }}
          responsiveLayout="phone-portrait"
        />
      );
    }
    const { container } = render(<DrawerHarness />);
    await settleWorkspaceAnalysis();

    const drawer = container.querySelector<HTMLElement>("[data-phone-deck-drawer]")!;
    expect(drawer).toHaveAttribute("data-phone-deck-drawer", "closed");
    expect(container.querySelector("[data-mobile-builder-submit-dock]")).toBeNull();
    // Closed: the count and type counts, a tiny curve, View deck and Submit.
    const bar = drawer.querySelector<HTMLElement>("[data-phone-deck-drawer-bar]")!;
    expect(bar.querySelector("[data-deck-status]")).toHaveTextContent("1");
    expect(bar.querySelector('[data-mana-curve-presentation="tiny"]')).toBeInTheDocument();
    const view = within(bar).getByRole("button", { name: "View deck" });
    expect(view).toHaveAttribute("aria-expanded", "false");
    expect(within(bar).getByRole("button", { name: "Submit Deck" })).toBeInTheDocument();
    expect(within(drawer).queryByRole("region", { name: "Deck" })).toBeNull();

    // Open: the Deck's rows with a − per row, the basic steppers and the actions.
    fireEvent.click(view);
    expect(drawer).toHaveAttribute("data-phone-deck-drawer", "open");
    const done = within(bar).getByRole("button", { name: "Done" });
    expect(done).toHaveAttribute("aria-expanded", "true");
    const sheet = within(drawer).getByRole("region", { name: "Deck" });
    expect(done).toHaveAttribute("aria-controls", sheet.id);
    expect(within(sheet).getByRole("heading", { name: "Deck (1 card)" })).toBeInTheDocument();
    const minus = within(sheet).getByRole("button", { name: "Move Wind Drake to Pool" });
    expect(minus).toHaveTextContent("−");
    expect(minus).toHaveClass("h-11", "w-11");
    expect(minus.previousElementSibling).toHaveClass("min-h-11", "min-w-11");
    await waitFor(() => expect(sheet.querySelector('[data-land-row="Plains"]')).toBeInTheDocument());
    fireEvent.click(within(sheet.querySelector<HTMLElement>('[data-land-row="Plains"]')!).getByRole("button", { name: "Add Plains" }));
    expect(addBasic).toHaveBeenCalledWith("Plains");
    expect(within(sheet).getByRole("button", { name: /^Add (Lands|Cards)$/ })).toBeInTheDocument();
    expect(within(sheet).getByRole("button", { name: "Clear deck" })).toBeInTheDocument();

    fireEvent.click(minus);
    expect(changes.mock.lastCall?.[0].placements["card-1"].zone).toBe("sideboard");
    // The engine's listing of the new Deck no longer holds it.
    await waitFor(() => expect(within(sheet).queryByRole("button", { name: "Move Wind Drake to Pool" })).toBeNull());

    // Escape closes it and returns focus to its toggle.
    fireEvent.keyDown(sheet, { key: "Escape" });
    expect(drawer).toHaveAttribute("data-phone-deck-drawer", "closed");
    expect(within(bar).getByRole("button", { name: "View deck" })).toHaveFocus();
  });

  it.each(["desktop", "phone-portrait"] as const)(
    "opens Settings at its Deck builder section from the %s layout choice", (responsiveLayout) => {
      render(
        <LimitedDeckBuilder
          local={{
            view: TEST_VIEW,
            workspace: { schemaVersion: 1, placements: {}, virtualBasics: [] },
            preferences: createDefaultDraftWorkspacePreferences(),
            interactionLocked: false,
            onWorkspaceChange: () => {},
            onPreferencesChange: () => {},
            onSubmitDeck: () => {},
            onWorkspaceTransaction: acceptTransaction,
            onAddBasicLand: () => {},
            onRemoveBasicLand: () => {},
          }}
          responsiveLayout={responsiveLayout}
        />,
      );
      expect(screen.queryByRole("dialog", { name: "Settings" })).toBeNull();
      const link = screen.getByRole("button", { name: "Layout settings" });
      fireEvent.click(link);
      const settings = screen.getByRole("dialog", { name: "Settings" });
      expect(settings).toHaveAttribute("data-initial-tab", "visual");
      expect(settings).toHaveAttribute("data-highlight", "deck-builder");
      fireEvent.click(within(settings).getByRole("button", { name: "Close settings" }));
      expect(screen.queryByRole("dialog", { name: "Settings" })).toBeNull();
    });

  it("fills a scrolling desktop page column with the editable builder at its content height", () => {
    const { container } = render(
      <LimitedDeckBuilder
        local={{
          view: TEST_VIEW,
          workspace: { schemaVersion: 1, placements: {}, virtualBasics: [] },
          preferences: createDefaultDraftWorkspacePreferences(),
          interactionLocked: false,
          onWorkspaceChange: () => {},
          onPreferencesChange: () => {},
          onSubmitDeck: () => {},
          onWorkspaceTransaction: acceptTransaction,
          onAddBasicLand: () => {},
          onRemoveBasicLand: () => {},
        }}
        responsiveLayout="desktop"
        responsiveHeightMode="container"
      />,
    );

    // Sized by its column rather than a percentage of it, so the column
    // above the builder does not push the Submit footer past the page's end.
    const builder = container.querySelector("[data-responsive-builder-layout='desktop']");
    expect(builder).toHaveClass("flex-1", "min-h-min");
    expect(builder).not.toHaveClass("h-full");
  });

  it("keeps the desktop Deck rail's board layout controls behind one Layout button", () => {
    const onPreferencesChange = vi.fn();
    const { container } = render(
      <LimitedDeckBuilder
        local={{
          view: TEST_VIEW,
          workspace: { schemaVersion: 1, placements: {}, virtualBasics: [] },
          preferences: createDefaultDraftWorkspacePreferences(),
          interactionLocked: false,
          onWorkspaceChange: () => {},
          onPreferencesChange,
          onSubmitDeck: () => {},
          onWorkspaceTransaction: acceptTransaction,
          onAddBasicLand: () => {},
          onRemoveBasicLand: () => {},
        }}
        responsiveLayout="desktop"
      />,
    );

    const pool = container.querySelector<HTMLElement>("[data-workspace-composition='pool-first'] > [data-zone='sideboard']")!;
    const deck = container.querySelector<HTMLElement>("[data-builder-deck-rail] [data-zone='deck']")!;
    // The wide Pool keeps its grouping, order and filter controls in the toolbar row.
    expect(within(pool).getByRole("button", { name: "Group by" })).toHaveTextContent("Color");
    expect(within(pool).getByRole("button", { name: "Then order by" })).toHaveTextContent("Mana value");
    expect(within(pool).getByRole("button", { name: "Filters" })).toBeInTheDocument();
    expect(within(pool).getByRole("group", { name: "Board rows" })).toBeInTheDocument();
    // The empty Deck's toolbar holds one button, and the card area follows it.
    const toolbar = within(deck).getByRole("toolbar", { name: "Board layout" });
    expect(within(toolbar).getAllByRole("button").map((button) => button.textContent)).toEqual(["Layout"]);
    expect(within(deck).queryByRole("button", { name: "Group by" })).not.toBeInTheDocument();
    expect(within(deck).queryByRole("button", { name: "Filters" })).not.toBeInTheDocument();
    expect(within(deck).queryByRole("group", { name: "Board rows" })).not.toBeInTheDocument();
    expect(within(deck).queryByRole("group", { name: "Board columns" })).not.toBeInTheDocument();
    expect(within(deck).queryByRole("checkbox", { name: "Show headers" })).not.toBeInTheDocument();
    expect(deck.querySelector("[data-card-area]")).toBeInTheDocument();

    const layout = within(toolbar).getByRole("button", { name: "Layout" });
    expect(layout).toHaveAttribute("aria-haspopup", "dialog");
    fireEvent.click(layout);
    const dialog = screen.getByRole("dialog", { name: "Layout" });
    expect(within(within(dialog).getByRole("group", { name: "Group by" })).getByRole("button", { name: "Color" }))
      .toHaveAttribute("aria-pressed", "true");
    expect(within(within(dialog).getByRole("group", { name: "Then order by" })).getByRole("button", { name: "Mana value" }))
      .toHaveAttribute("aria-pressed", "true");
    expect(within(dialog).getByRole("group", { name: "Board columns" })).toBeInTheDocument();
    expect(within(dialog).getByRole("checkbox", { name: "Show headers" })).toBeChecked();
    fireEvent.click(within(within(dialog).getByRole("group", { name: "Board rows" })).getByRole("button", { name: "Two rows" }));
    expect(onPreferencesChange).toHaveBeenLastCalledWith(expect.objectContaining({
      deck: expect.objectContaining({ rows: "two" }),
      sideboard: expect.objectContaining({ rows: "one" }),
    }));
  });

  it.each([
    ["desktop", "[data-desktop-deck-controls]", undefined],
    ["tablet-portrait", "[data-tablet-builder-actions]", "grid-cols-2"],
    [
      "tablet-landscape",
      "[data-tablet-landscape-builder-row]",
      "grid-cols-[minmax(0,45fr)_minmax(0,15fr)_minmax(0,20fr)_minmax(0,20fr)]",
    ],
  ] as const)("keeps Suggest Deck visible but disabled while %s is interaction-locked", (
    responsiveLayout,
    controlsSelector,
    expectedGridClass,
  ) => {
    const suggestDeck = vi.fn();
    const { container } = render(
      <LimitedDeckBuilder
        local={{
          view: { ...TEST_VIEW, min_deck_size: 1 },
          workspace: {
            schemaVersion: 1,
            placements: { "card-1": { zone: "deck", row: 0, column: 0, order: 0 } },
            virtualBasics: [],
          },
          preferences: createDefaultDraftWorkspacePreferences(),
          interactionLocked: true,
          onWorkspaceChange: () => {},
          onPreferencesChange: () => {},
          onSubmitDeck: () => {},
          onWorkspaceTransaction: acceptTransaction,
          onAddBasicLand: () => {},
          onRemoveBasicLand: () => {},
          onAutoSuggestDeck: suggestDeck,
        }}
        responsiveLayout={responsiveLayout}
        showSuggestions={false}
      />,
    );

    const controls = container.querySelector<HTMLElement>(controlsSelector)!;
    if (expectedGridClass) expect(controls).toHaveClass(expectedGridClass);
    const suggest = within(controls).getByRole("button", { name: "Suggest Deck" });
    expect(suggest).toBeDisabled();
    fireEvent.click(suggest);
    expect(suggestDeck).not.toHaveBeenCalled();
  });

  it("opens a keyboard preview without moving the Pool card", async () => {
    render(<Harness />);
    await settleWorkspaceAnalysis();
    const card = screen.getByRole("button", { name: /wind drake/i });
    fireEvent.keyDown(card, { key: "Enter" });
    expect(screen.getAllByTestId("hover-preview").some((preview) => preview.textContent === "Wind Drake")).toBe(true);
    expect(screen.getByRole("meter", { name: "Mana value 3" })).toHaveAttribute("aria-valuenow", "0");
  });

  it("does not suppress activation after a canceled long press", async () => {
    vi.useFakeTimers();
    render(<Harness />);
    await settleWorkspaceAnalysis();

    const card = screen.getByRole("button", { name: /wind drake/i });
    fireEvent.pointerDown(card, {
      button: 0,
      clientX: 10,
      clientY: 10,
      isPrimary: true,
      pointerId: 1,
      pointerType: "touch",
    });
    act(() => vi.advanceTimersByTime(500));
    fireEvent.pointerCancel(card, { pointerId: 1, pointerType: "touch" });
    fireEvent.click(card, { detail: 0 });
    await settleWorkspaceAnalysis();

    expect(screen.getByRole("meter", { name: "Mana value 3" })).toHaveAttribute(
      "aria-valuenow",
      "1",
    );
  });

  it("shows the engine validation reason when deck submission fails", async () => {
    render(
      <LimitedDeckBuilder
        view={TEST_VIEW}
        mainDeck={Array.from({ length: 40 }, () => "Wind Drake")}
        landCounts={{}}
        onAddToDeck={() => {}}
        onRemoveFromDeck={() => {}}
        onSetLandCount={() => {}}
        onSubmitDeck={async () => {
          throw new Error("card 'Watery Grave' is not in the drafted pool");
        }}
        showSuggestions={false}
      />,
    );

    const submit = screen.getByRole("button", { name: "Submit Deck" });
    await waitFor(() => expect(submit).toBeEnabled());
    fireEvent.click(submit);

    expect(await screen.findByRole("alert")).toHaveTextContent(
      "Deck needs attention: card 'Watery Grave' is not in the drafted pool",
    );
  });

  it.each(["desktop", "tablet-portrait", "phone-portrait"] as const)(
    "passes a 40-card Limited workspace through a rejected engine verdict in %s",
    async (responsiveLayout) => {
      const reason = "Can't be in a deck or sideboard unless the game is played for ante: Contract from Below";
      const submit = vi.fn();
      const local = (ante: boolean) => {
        const cards = Array.from({ length: 40 }, (_, index) => ({
          ...TEST_VIEW.pool[0],
          instance_id: `limited-${index}`,
          name: ante && index === 39 ? "Contract from Below" : "Wind Drake",
        }));
        return {
          view: { ...TEST_VIEW, pool: cards, draft_set_codes: ["TST"] },
          workspace: {
            schemaVersion: 1 as const,
            placements: Object.fromEntries(cards.map((card, index) => [
              card.instance_id,
              { zone: "deck" as const, row: 0, column: 0, order: index },
            ])),
            virtualBasics: [],
          },
          preferences: createDefaultDraftWorkspacePreferences(),
          interactionLocked: false,
          onWorkspaceChange: () => {},
          onPreferencesChange: () => {},
          onSubmitDeck: submit,
          onWorkspaceTransaction: acceptTransaction,
          onAddBasicLand: () => {},
          onRemoveBasicLand: () => {},
        };
      };
      compatibilityHarness.evaluate.mockResolvedValue({
        ...compatibleResult(), selected_format_compatible: false, selected_format_reasons: [reason],
      });
      const { rerender } = render(
        <LimitedDeckBuilder local={local(true)} responsiveLayout={responsiveLayout} showSuggestions={false} />,
      );

      await waitFor(() => expect(compatibilityHarness.evaluate).toHaveBeenCalledWith(
        {
          main: [{ name: "Wind Drake", count: 39 }, { name: "Contract from Below", count: 1 }],
          sideboard: [],
          commander: [],
        },
        { selectedFormat: null, draftSetCodes: ["TST"] },
      ));
      const button = screen.getByRole("button", { name: "Submit Deck" });
      expect(button).toBeEnabled();
      fireEvent.click(button);
      await waitFor(() => expect(submit).toHaveBeenCalledWith([]));

      rerender(<LimitedDeckBuilder local={local(false)} responsiveLayout={responsiveLayout} showSuggestions={false} />);
      await waitFor(() => expect(button).toBeEnabled());
      fireEvent.click(button);
      await waitFor(() => expect(submit).toHaveBeenCalledTimes(2));
    },
  );

  it.each(["pending", "rejected", "null", "false", "true"] as const)(
    "passes a 40-card Set-backed controlled deck through compatibility %s",
    async (outcome) => {
      if (outcome === "pending") compatibilityHarness.evaluate.mockImplementation(() => new Promise(() => {}));
      if (outcome === "rejected") compatibilityHarness.evaluate.mockRejectedValue(new Error("CARD_DB worker rejected request"));
      if (outcome === "null") compatibilityHarness.evaluate.mockResolvedValue({
        ...compatibleResult(), selected_format_compatible: null,
      });
      if (outcome === "false") compatibilityHarness.evaluate.mockResolvedValue({
        ...compatibleResult(), selected_format_compatible: false,
      });
      const submit = vi.fn();
      render(<LimitedDeckBuilder
        view={{ ...TEST_VIEW, draft_set_codes: ["TST"] }}
        mainDeck={Array.from({ length: 40 }, () => "Wind Drake")}
        landCounts={{}}
        onSubmitDeck={submit}
        showSuggestions={false}
      />);

      await waitFor(() => expect(compatibilityHarness.evaluate).toHaveBeenCalledWith(
        { main: [{ name: "Wind Drake", count: 40 }], sideboard: [], commander: [] },
        { selectedFormat: null, draftSetCodes: ["TST"] },
      ));
      const [, options] = compatibilityHarness.evaluate.mock.calls[
        compatibilityHarness.evaluate.mock.calls.length - 1
      ]!;
      expect(options).not.toHaveProperty("selectedMatchType");
      const button = screen.getByRole("button", { name: "Submit Deck" });
      expect(button).toBeEnabled();
      fireEvent.click(button);
      await waitFor(() => expect(submit).toHaveBeenCalledWith([]));
    },
  );

  it.each(["pending", "rejected", "null", "true"] as const)(
    "passes a 40-card Set-backed editable workspace through compatibility %s",
    async (outcome) => {
      if (outcome === "pending") compatibilityHarness.evaluate.mockImplementation(() => new Promise(() => {}));
      if (outcome === "rejected") compatibilityHarness.evaluate.mockRejectedValue(new Error("CARD_DB worker rejected request"));
      if (outcome === "null") compatibilityHarness.evaluate.mockResolvedValue({
        ...compatibleResult(), selected_format_compatible: null,
      });
      const submit = vi.fn();
      const cards = Array.from({ length: 40 }, (_, index) => ({
        ...TEST_VIEW.pool[0], instance_id: `editable-${index}`, set_code: "TST",
      }));
      render(<LimitedDeckBuilder
        local={{
          view: { ...TEST_VIEW, pool: cards, draft_set_codes: ["TST"] },
          workspace: {
            schemaVersion: 1,
            placements: Object.fromEntries(cards.map((card, index) => [
              card.instance_id, { zone: "deck" as const, row: 0, column: 0, order: index },
            ])),
            virtualBasics: [],
          },
          preferences: createDefaultDraftWorkspacePreferences(),
          interactionLocked: false,
          onWorkspaceChange: () => {},
          onPreferencesChange: () => {},
          onSubmitDeck: submit,
          onWorkspaceTransaction: acceptTransaction,
          onAddBasicLand: () => {},
          onRemoveBasicLand: () => {},
        }}
        responsiveLayout="desktop"
        showSuggestions={false}
      />);

      await waitFor(() => expect(compatibilityHarness.evaluate).toHaveBeenCalledWith(
        { main: [{ name: "Wind Drake", count: 40 }], sideboard: [], commander: [] },
        { selectedFormat: null, draftSetCodes: ["TST"] },
      ));
      const [, options] = compatibilityHarness.evaluate.mock.calls[
        compatibilityHarness.evaluate.mock.calls.length - 1
      ]!;
      expect(options).not.toHaveProperty("selectedMatchType");
      const button = screen.getByRole("button", { name: "Submit Deck" });
      expect(button).toBeEnabled();
      fireEvent.click(button);
      await waitFor(() => expect(submit).toHaveBeenCalledWith([]));
    },
  );
});

describe("LimitedDeckBuilder deck export", () => {
  const WIND_DRAKE = TEST_VIEW.pool[0];
  const SECOND_WIND_DRAKE = { ...WIND_DRAKE, instance_id: "card-2" };
  const ONE_DRAKE_IN_DECK: DraftWorkspaceState = {
    schemaVersion: 1,
    placements: { "card-1": { zone: "deck", row: 0, column: 0, order: 0 } },
    virtualBasics: [],
  };

  function editableLocal(
    view: BuilderView,
    workspace: DraftWorkspaceState,
    preferences = createDefaultDraftWorkspacePreferences(),
  ) {
    return {
      view,
      workspace,
      preferences,
      interactionLocked: false,
      onWorkspaceChange: () => {},
      onPreferencesChange: () => {},
      onSubmitDeck: () => {},
      onWorkspaceTransaction: acceptTransaction,
      onAddBasicLand: () => {},
      onRemoveBasicLand: () => {},
    };
  }

  async function openExportText() {
    fireEvent.click(screen.getByRole("button", { name: "Export deck" }));
    const dialog = await screen.findByRole("dialog", { name: "Export Deck" });
    return within(dialog).getByRole("textbox");
  }

  it("exports the deck zone as the main deck from the desktop builder", async () => {
    const { container } = render(
      <LimitedDeckBuilder
        local={editableLocal(TEST_VIEW, ONE_DRAKE_IN_DECK)}
        responsiveLayout="desktop"
        showSuggestions={false}
      />,
    );
    await settleWorkspaceAnalysis();

    expect(container.querySelector("[data-deck-status]")).toHaveTextContent("1 spell");
    expect(await openExportText()).toHaveValue("[Main]\n1 Wind Drake\n");
  });

  // Review F3, CR 100.4b: before a match the exported sideboard is the
  // registration's -- the unused drafted copies -- so additions staged in the
  // Pool (an Island, an Academy Ruins) stay in the workspace but not the export.
  const stagedAdditions: DraftWorkspaceState = {
    schemaVersion: 1,
    placements: {
      "card-1": { zone: "deck", row: 0, column: 0, order: 0 },
      "card-2": { zone: "sideboard", row: 0, column: 0, order: 0 },
      "island-1": { zone: "sideboard", row: 0, column: 0, order: 1 },
      "ruins-1": { zone: "sideboard", row: 0, column: 0, order: 2 },
    },
    virtualBasics: [
      { instanceId: "island-1", name: "Island" },
      { instanceId: "ruins-1", name: "Academy Ruins" },
    ],
  };

  it("exports the unused drafted copies as the sideboard, never a staged addition", async () => {
    render(
      <LimitedDeckBuilder
        local={editableLocal({ ...TEST_VIEW, pool: [WIND_DRAKE, SECOND_WIND_DRAKE] }, stagedAdditions)}
        responsiveLayout="desktop"
        showSuggestions={false}
      />,
    );

    expect(await openExportText()).toHaveValue(
      "[Main]\n1 Wind Drake\n[Sideboard]\n1 Wind Drake\n",
    );
  });

  // Fix review F1: a names-only pod registers by name, so its added Forest
  // accounts for the drafted Forest left in the Pool, and the exported
  // sideboard is the host's registration, not the drafted copy.
  it("exports a names-only registration's sideboard", async () => {
    const forest = { ...WIND_DRAKE, instance_id: "drafted-forest", name: "Forest", type_line: "Basic Land — Forest" };
    render(
      <LimitedDeckBuilder
        local={{
          ...editableLocal({ ...TEST_VIEW, pool: [WIND_DRAKE, forest] }, {
            schemaVersion: 1,
            placements: {
              "card-1": { zone: "deck", row: 0, column: 0, order: 0 },
              "drafted-forest": { zone: "sideboard", row: 0, column: 0, order: 0 },
              "added-forest": { zone: "deck", row: 0, column: 0, order: 1 },
            },
            virtualBasics: [{ instanceId: "added-forest", name: "Forest" }],
          }),
          registrationRoute: "names",
        }}
        responsiveLayout="desktop"
        showSuggestions={false}
      />,
    );

    expect(await openExportText()).toHaveValue("[Main]\n1 Wind Drake\n1 Forest\n");
  });

  // In a Bo3 match's sideboarding every added copy was registered, so a
  // registered addition sided out between games stays in the sideboard.
  it("exports a registered addition sided out between games in the sideboard", async () => {
    render(
      <LimitedDeckBuilder
        local={{
          ...editableLocal({ ...TEST_VIEW, pool: [WIND_DRAKE, SECOND_WIND_DRAKE] }, stagedAdditions),
          capabilities: { kind: "fixed-pool" },
        }}
        responsiveLayout="desktop"
        showSuggestions={false}
      />,
    );

    expect(await openExportText()).toHaveValue(
      "[Main]\n1 Wind Drake\n[Sideboard]\n1 Wind Drake\n1 Island\n1 Academy Ruins\n",
    );
  });

  it("offers export in the phone compact builder and disables it for an empty deck", () => {
    const { unmount } = render(
      <LimitedDeckBuilder
        local={editableLocal(TEST_VIEW, ONE_DRAKE_IN_DECK)}
        responsiveLayout="phone-portrait"
      />,
    );
    const enabled = screen.getByRole("button", { name: "Export deck" });
    expect(enabled).toBeEnabled();
    expect(enabled).not.toHaveClass("cursor-not-allowed");
    unmount();

    render(
      <LimitedDeckBuilder
        local={editableLocal(
          { ...TEST_VIEW, pool: [] },
          { schemaVersion: 1, placements: {}, virtualBasics: [] },
        )}
        responsiveLayout="phone-portrait"
      />,
    );
    const disabled = screen.getByRole("button", { name: "Export deck" });
    expect(disabled).toBeDisabled();
    expect(disabled).toHaveClass("cursor-not-allowed");
  });

  it("offers export in the phone compact fixed-pool builder, which has no land picker", () => {
    render(
      <LimitedDeckBuilder
        local={{
          view: TEST_VIEW,
          workspace: ONE_DRAKE_IN_DECK,
          preferences: createDefaultDraftWorkspacePreferences(),
          interactionLocked: false,
          capabilities: { kind: "fixed-pool" },
          onWorkspaceChange: () => {},
          onPreferencesChange: () => {},
          onSubmitDeck: () => {},
        }}
        responsiveLayout="phone-portrait"
      />,
    );

    expect(screen.queryByRole("button", { name: "Add Lands" })).not.toBeInTheDocument();
    expect(screen.getByRole("button", { name: "Export deck" })).toBeEnabled();
  });

  it.each(["phone-portrait", "tablet-landscape"] as const)(
    "offers export in the %s visual builder toolbar", async (responsiveLayout) => {
      render(
        <LimitedDeckBuilder
          local={editableLocal(TEST_VIEW, ONE_DRAKE_IN_DECK, {
            ...createDefaultDraftWorkspacePreferences(),
            explicitView: "board",
          })}
          responsiveLayout={responsiveLayout}
        />,
      );
      await settleWorkspaceAnalysis();

      if (responsiveLayout === "phone-portrait") fireEvent.click(screen.getByRole("tab", { name: "Deck (1)" }));
      expect(screen.getByRole("button", { name: "Add Lands" })).toBeInTheDocument();
      expect(screen.getByRole("button", { name: "Export deck" })).toBeEnabled();
    },
  );
});

// ── P8: CR 903.3 commander designation ──────────────────────────────────

const NO_LANDS: Record<string, number> = {};

const VEHICLE_COMMANDER = {
  instance_id: "cmd-1",
  name: "Vehicle Commander",
  // CR 903.3 admits Vehicles. A `type_line.includes("Legendary Creature")`
  // client-side check would wrongly refuse this card.
  type_line: "Legendary Artifact — Vehicle",
  set_code: "dmu",
  collector_number: "1",
  rarity: "rare",
  colors: ["W"],
  cmc: 4,
};

const DECOY_LEGEND = {
  instance_id: "cmd-2",
  name: "Decoy Legend",
  // Reads as a commander to a substring check; the engine says no.
  type_line: "Legendary Creature — Human",
  set_code: "dmu",
  collector_number: "2",
  rarity: "rare",
  colors: ["W"],
  cmc: 2,
};

const SECOND_COMMANDER = {
  instance_id: "cmd-3",
  name: "Second Commander",
  type_line: "Legendary Creature — Elf",
  set_code: "dmu",
  collector_number: "3",
  rarity: "rare",
  colors: ["G"],
  cmc: 3,
};

const PRISMATIC_PIPER = {
  instance_id: "cmd-4",
  // The OTHER CR 903.13e filler. Present in the pool so a pool-derived
  // implementation offers the wrong filler name (V9).
  name: "The Prismatic Piper",
  type_line: "Legendary Creature — Shapeshifter",
  set_code: "dmu",
  collector_number: "4",
  rarity: "common",
  colors: [],
  cmc: 3,
};

const SECOND_PRISMATIC_PIPER = {
  ...PRISMATIC_PIPER,
  instance_id: "cmd-5",
  collector_number: "5",
};

const COMMANDER_VIEW: BuilderView = {
  ...TEST_VIEW,
  kind: "CommanderDraft",
  commanders_required: 1,
  min_deck_size: 60,
  // CR 903.13f(3): the ENGINE-latched tokens. Every pool card below is printed
  // in "dmu", so an implementation reading a card's printing gets "dmu" here.
  draft_set_codes: ["CMM"],
  pool: [
    ...TEST_VIEW.pool,
    VEHICLE_COMMANDER,
    DECOY_LEGEND,
    SECOND_COMMANDER,
    PRISMATIC_PIPER,
  ],
};

// 60 cards: 59 spells plus one designatable card, all backed by the pool.
const SIXTY_CARD_DECK = [
  ...Array.from({ length: 59 }, () => "Wind Drake"),
  "Vehicle Commander",
];

function commanderPanelScope() {
  if (!screen.queryByRole("heading", { name: "Commander", level: 4 })) {
    fireEvent.click(screen.getByRole("button", { name: "Commander" }));
  }
  return within(
    screen.getByRole("heading", { name: "Commander", level: 4 })
      .parentElement as HTMLElement,
  );
}

function candidateScope() {
  return within(screen.getByText("Set as commander:").parentElement as HTMLElement);
}


describe("LimitedDeckBuilder — CR 903.3 commander designation", () => {
  afterEach(() => {
    cleanup();
    engineCandidates.mockReset();
    engineCandidates.mockResolvedValue([]);
    enginePartnerCandidates.mockReset();
    enginePartnerCandidates.mockResolvedValue([]);
    compatibilityHarness.evaluate.mockClear();
    compatibilityHarness.evaluate.mockImplementation(async () => compatibleResult());
    compatibilityHarness.cardDataCache.clear();
    compatibilityHarness.colorCaptures.length = 0;
  });

  function onlyVehicleIsEligible() {
    offerCandidates("Vehicle Commander");
  }

  it("preserves controlled duplicates in Commander Draft compatibility and renders raw reasons", async () => {
    onlyVehicleIsEligible();
    const submitSpy = vi.fn();
    const reason = "Cards outside commander's color identity: Wind Drake";
    compatibilityHarness.evaluate.mockImplementation(async () => ({
      ...compatibleResult(),
      selected_format_compatible: false,
      selected_format_reasons: [reason],
    }));
    render(
      <LimitedDeckBuilder
        view={COMMANDER_VIEW}
        mainDeck={SIXTY_CARD_DECK}
        landCounts={NO_LANDS}
        onAddToDeck={() => {}}
        onRemoveFromDeck={() => {}}
        onSetLandCount={() => {}}
        onSubmitDeck={submitSpy}
        showSuggestions={false}
      />,
    );

    fireEvent.click(await screen.findByRole("button", { name: "Vehicle Commander" }));
    await waitFor(() => expect(compatibilityHarness.evaluate).toHaveBeenLastCalledWith(
      {
        main: [
          { name: "Wind Drake", count: 59 },
          { name: "Vehicle Commander", count: 1 },
        ],
        sideboard: [],
        commander: ["Vehicle Commander"],
      },
      { selectedFormat: "CommanderDraft", draftSetCodes: ["CMM"] },
    ));

    // The panel's reason list and the shared readiness status both show it.
    expect((await screen.findAllByText(reason)).length).toBeGreaterThan(0);
    const submit = screen.getByRole("button", { name: "Submit Deck" });
    expect(submit).toBeDisabled();
    fireEvent.click(submit);
    expect(submitSpy).not.toHaveBeenCalled();
  });

  it("lights the engine's commander identity in the panel, not the cached printed one", async () => {
    // CR 903.4b: the panel shows the commanders' identity as the engine reports it, a pre-game
    // chosen color included. The cache says Vehicle Commander is black and the engine answers
    // green, so only green is lit.
    onlyVehicleIsEligible();
    compatibilityHarness.cardDataCache.set("Vehicle Commander", {
      name: "Vehicle Commander",
      cmc: 4,
      color_identity: ["B"],
    });
    compatibilityHarness.evaluate.mockImplementation(async () => ({
      ...compatibleResult(),
      commander_color_identity: ["Green"],
    }));
    render(
      <LimitedDeckBuilder
        view={COMMANDER_VIEW}
        mainDeck={SIXTY_CARD_DECK}
        landCounts={NO_LANDS}
        onAddToDeck={() => {}}
        onRemoveFromDeck={() => {}}
        onSetLandCount={() => {}}
        onSubmitDeck={() => {}}
        showSuggestions={false}
      />,
    );

    fireEvent.click(await screen.findByRole("button", { name: "Vehicle Commander" }));
    await waitFor(() =>
      expect(commanderPanelScope().getByText("G")).toHaveClass("bg-green-600"),
    );
    expect(commanderPanelScope().getByText("B")).toHaveClass("bg-gray-800", "text-gray-600");
  });

  it.each([
    [
      "pending",
      () => new Promise(() => {}),
      "Checking deck compatibility...",
    ],
    [
      "unavailable",
      () => Promise.reject(new Error("compatibility unavailable")),
      "Deck compatibility is unavailable right now — try again before submitting.",
    ],
    [
      "incompatible",
      () => Promise.resolve({
        ...compatibleResult(),
        selected_format_compatible: false,
        selected_format_reasons: ["Cards outside commander's color identity: Wind Drake"],
      }),
      "Cards outside commander's color identity: Wind Drake",
    ],
  ])("shows %s compatibility status in the phone submission dock", async (_state, evaluate, message) => {
    onlyVehicleIsEligible();
    compatibilityHarness.evaluate.mockImplementation(evaluate);
    const fixture = workspaceDeckFixture();
    const { container } = render(
      <LimitedDeckBuilder
        local={{
          view: { ...COMMANDER_VIEW, pool: fixture.cards },
          workspace: fixture.workspace,
          preferences: createDefaultDraftWorkspacePreferences(),
          interactionLocked: false,
          onWorkspaceChange: () => {},
          onPreferencesChange: () => {},
          onSubmitDeck: () => {},
          onWorkspaceTransaction: acceptTransaction,
          onAddBasicLand: () => {},
          onRemoveBasicLand: () => {},
        }}
        responsiveLayout="phone-portrait"
        showSuggestions={false}
      />,
    );

    fireEvent.click(await commanderPanelScope().findByRole("button", { name: "Vehicle Commander" }));
    const dock = container.querySelector<HTMLElement>("[data-mobile-builder-submit-dock]")!;
    await waitFor(() => expect(within(dock).getByText(message)).toBeInTheDocument());
  });

  it("enables controlled submission only for the current strict-true engine result", async () => {
    onlyVehicleIsEligible();
    const submitSpy = vi.fn();
    render(
      <LimitedDeckBuilder
        view={COMMANDER_VIEW}
        mainDeck={SIXTY_CARD_DECK}
        landCounts={NO_LANDS}
        onAddToDeck={() => {}}
        onRemoveFromDeck={() => {}}
        onSetLandCount={() => {}}
        onSubmitDeck={submitSpy}
        showSuggestions={false}
      />,
    );

    fireEvent.click(await screen.findByRole("button", { name: "Vehicle Commander" }));
    const submit = screen.getByRole("button", { name: "Submit Deck" });
    await waitFor(() => expect(submit).not.toBeDisabled());
    fireEvent.click(submit);
    await waitFor(() => expect(submitSpy).toHaveBeenCalledWith(["Vehicle Commander"]));
  });

  it.each(["Quick", "Sealed", "Premier", "Traditional"] as const)(
    "passes non-Commander %s submission through the compatibility evaluator",
    async (kind) => {
      const submitSpy = vi.fn();
      render(
        <LimitedDeckBuilder
          view={{ ...TEST_VIEW, kind, min_deck_size: 1 }}
          mainDeck={["Wind Drake"]}
          landCounts={NO_LANDS}
          onAddToDeck={() => {}}
          onRemoveFromDeck={() => {}}
          onSetLandCount={() => {}}
          onSubmitDeck={submitSpy}
          showSuggestions={false}
        />,
      );

      const submit = screen.getByRole("button", { name: "Submit Deck" });
      await waitFor(() => expect(submit).not.toBeDisabled());
      fireEvent.click(submit);
      await waitFor(() => expect(submitSpy).toHaveBeenCalledWith([]));
      expect(compatibilityHarness.evaluate).toHaveBeenCalledWith(
        expect.objectContaining({ main: [{ count: 1, name: "Wind Drake" }] }),
        { selectedFormat: null, draftSetCodes: [] },
      );
    },
  );

  it.each([null, undefined])(
    "fails closed when controlled compatibility is %s",
    async (selectedFormatCompatible) => {
      onlyVehicleIsEligible();
      compatibilityHarness.evaluate.mockImplementation(async () => {
        const result = compatibleResult();
        if (selectedFormatCompatible === null) {
          return { ...result, selected_format_compatible: null };
        }
        const { selected_format_compatible: _omitted, ...withoutField } = result;
        return withoutField;
      });
      render(
        <LimitedDeckBuilder
          view={COMMANDER_VIEW}
          mainDeck={SIXTY_CARD_DECK}
          landCounts={NO_LANDS}
          onAddToDeck={() => {}}
          onRemoveFromDeck={() => {}}
          onSetLandCount={() => {}}
          onSubmitDeck={() => {}}
          showSuggestions={false}
        />,
      );

      fireEvent.click(await screen.findByRole("button", { name: "Vehicle Commander" }));
      await waitFor(() => expect(compatibilityHarness.evaluate).toHaveBeenCalledTimes(2));
      expect(screen.getByRole("button", { name: "Submit Deck" })).toBeDisabled();
    },
  );

  function workspaceDeckFixture() {
    const cards = [
      ...Array.from({ length: 59 }, (_, index) => ({
        ...TEST_VIEW.pool[0],
        instance_id: `wind-${index}`,
      })),
      VEHICLE_COMMANDER,
    ];
    return {
      cards,
      workspace: {
        schemaVersion: 1 as const,
        placements: Object.fromEntries(cards.map((card, index) => [
          card.instance_id,
          { zone: "deck" as const, row: 0 as const, column: 0, order: index },
        ])),
        virtualBasics: [],
      },
    };
  }

  it("preserves workspace instances in compatibility and renders the raw named reason", async () => {
    const isamaru = "Isamaru, Hound of Konda";
    const yargle = "Yargle, Glutton of Urborg";
    offerCandidates(isamaru);
    const submitSpy = vi.fn();
    const reason = `Cards outside commander's color identity: ${yargle}`;
    const singleton = `Singleton violations: ${yargle} (2 copies)`;
    compatibilityHarness.evaluate.mockImplementation(async () => ({
      ...compatibleResult(),
      commander: { compatible: false, reasons: [singleton] },
      selected_format_compatible: false,
      selected_format_reasons: [reason],
    }));
    const fixture = workspaceDeckFixture();
    const pool = fixture.cards.map((card, index) => {
      if (card.instance_id === VEHICLE_COMMANDER.instance_id) {
        return { ...card, name: isamaru, type_line: "Legendary Creature — Dog", cmc: 1 };
      }
      if (index < 2) {
        return { ...card, name: yargle, type_line: "Legendary Creature — Frog Spirit", colors: ["B"], cmc: 5 };
      }
      return { ...card, name: "Plains", type_line: "Basic Land — Plains", colors: [], cmc: 0 };
    });
    const { container } = render(
      <LimitedDeckBuilder
        local={{
          view: { ...COMMANDER_VIEW, pool },
          workspace: fixture.workspace,
          preferences: createDefaultDraftWorkspacePreferences(),
          interactionLocked: false,
          onWorkspaceChange: () => {},
          onPreferencesChange: () => {},
          onSubmitDeck: submitSpy,
          onWorkspaceTransaction: acceptTransaction,
          onAddBasicLand: () => {},
          onRemoveBasicLand: () => {},
        }}
        responsiveLayout="desktop"
        showSuggestions={false}
      />,
    );

    fireEvent.click(await screen.findByRole("button", { name: isamaru }));
    await waitFor(() => expect(compatibilityHarness.evaluate).toHaveBeenLastCalledWith(
      {
        main: [
          { name: yargle, count: 2 },
          { name: "Plains", count: 57 },
          { name: isamaru, count: 1 },
        ],
        sideboard: [],
        commander: [isamaru],
      },
      { selectedFormat: "CommanderDraft", draftSetCodes: ["CMM"] },
    ));
    const heading = screen.getByRole("heading", { name: "Commander", level: 4 });
    const panel = within(heading.parentElement!);
    expect(await panel.findByText(reason, { exact: true })).toBeInTheDocument();
    expect(panel.queryByText(singleton, { exact: true })).not.toBeInTheDocument();
    const submits = within(container).getAllByRole("button", { name: "Submit Deck" });
    expect(submits).toHaveLength(1);
    expect(submits[0]).toBeDisabled();
    fireEvent.click(submits[0]);
    expect(submitSpy).not.toHaveBeenCalled();
  });

  it("enables active workspace submission only after a strict-true result", async () => {
    onlyVehicleIsEligible();
    const submitSpy = vi.fn();
    const fixture = workspaceDeckFixture();
    render(
      <LimitedDeckBuilder
        local={{
          view: { ...COMMANDER_VIEW, pool: fixture.cards },
          workspace: fixture.workspace,
          preferences: createDefaultDraftWorkspacePreferences(),
          interactionLocked: false,
          onWorkspaceChange: () => {},
          onPreferencesChange: () => {},
          onSubmitDeck: submitSpy,
          onWorkspaceTransaction: acceptTransaction,
          onAddBasicLand: () => {},
          onRemoveBasicLand: () => {},
        }}
        responsiveLayout="desktop"
        showSuggestions={false}
      />,
    );

    fireEvent.click(await screen.findByRole("button", { name: "Vehicle Commander" }));
    const submit = screen.getByRole("button", { name: "Submit Deck" });
    await waitFor(() => expect(submit).not.toBeDisabled());
    fireEvent.click(submit);
    await waitFor(() => expect(submitSpy).toHaveBeenCalledWith(["Vehicle Commander"]));
  });

  it("exports the designated commander under [Commander] and out of the main deck", async () => {
    const raff = {
      ...TEST_VIEW.pool[0],
      instance_id: "raff",
      name: "Raff Capashen, Ship's Mage",
      set_code: "cmm",
      collector_number: "351",
      rarity: "uncommon",
      colors: ["W", "U"],
      cmc: 4,
      type_line: "Legendary Creature — Human Wizard",
    };
    const cards = [
      ...Array.from({ length: 59 }, (_, index) => ({
        ...TEST_VIEW.pool[0],
        instance_id: `wind-${index}`,
      })),
      raff,
    ];
    offerCandidates(raff.name);
    render(
      <LimitedDeckBuilder
        local={{
          view: { ...COMMANDER_VIEW, pool: cards },
          workspace: {
            schemaVersion: 1,
            placements: Object.fromEntries(cards.map((card, index) => [
              card.instance_id,
              { zone: "deck" as const, row: 0 as const, column: 0, order: index },
            ])),
            virtualBasics: [],
          },
          preferences: createDefaultDraftWorkspacePreferences(),
          interactionLocked: false,
          onWorkspaceChange: () => {},
          onPreferencesChange: () => {},
          onSubmitDeck: () => {},
          onWorkspaceTransaction: acceptTransaction,
          onAddBasicLand: () => {},
          onRemoveBasicLand: () => {},
        }}
        responsiveLayout="desktop"
        showSuggestions={false}
      />,
    );

    fireEvent.click(await screen.findByRole("button", { name: raff.name }));
    await waitFor(() => {
      const panel = commanderPanelScope();
      expect(panel.getByText(raff.name)).toBeInTheDocument();
      expect(panel.getByRole("button", { name: "Remove" })).toBeInTheDocument();
    });

    fireEvent.click(screen.getByRole("button", { name: "Export deck" }));
    const dialog = await screen.findByRole("dialog", { name: "Export Deck" });
    expect(within(dialog).getByRole("textbox")).toHaveValue(
      "[Commander]\n1 Raff Capashen, Ship's Mage\n[Main]\n59 Wind Drake\n",
    );
  });

  it.each(["rejected", "false"] as const)("passes a 40-card Set-backed fixed-pool workspace through compatibility %s", async (outcome) => {
    if (outcome === "rejected") compatibilityHarness.evaluate.mockRejectedValue(new Error("CARD_DB worker rejected request"));
    if (outcome === "false") compatibilityHarness.evaluate.mockResolvedValue({
      ...compatibleResult(), selected_format_compatible: false,
    });
    const submitSideboard = vi.fn();
    const cards = Array.from({ length: 40 }, (_, index) => ({
      ...TEST_VIEW.pool[0], instance_id: `fixed-pool-${index}`, set_code: "TST",
    }));
    render(
      <LimitedDeckBuilder
        local={{
          view: {
            ...TEST_VIEW,
            commanders_required: 0,
            draft_set_codes: ["TST"],
            pool: cards,
          },
          workspace: {
            schemaVersion: 1,
            placements: Object.fromEntries(cards.map((card, index) => [
              card.instance_id, { zone: "deck" as const, row: 0, column: 0, order: index },
            ])),
            virtualBasics: [],
          },
          preferences: createDefaultDraftWorkspacePreferences(),
          interactionLocked: false,
          capabilities: { kind: "fixed-pool" },
          onWorkspaceChange: () => {},
          onPreferencesChange: () => {},
          onSubmitDeck: submitSideboard,
        }}
        responsiveLayout="desktop"
        showSuggestions={false}
      />,
    );

    const submit = screen.getByRole("button", { name: "Submit Deck" });
    await waitFor(() => expect(submit).not.toBeDisabled());
    fireEvent.click(submit);
    await waitFor(() => expect(submitSideboard).toHaveBeenCalledWith([]));
    expect(compatibilityHarness.evaluate).toHaveBeenCalledWith(
      { main: [{ count: 40, name: "Wind Drake" }], sideboard: [], commander: [] },
      { selectedFormat: null, draftSetCodes: ["TST"] },
    );
    const [, options] = compatibilityHarness.evaluate.mock.calls[
      compatibilityHarness.evaluate.mock.calls.length - 1
    ]!;
    expect(options).not.toHaveProperty("selectedMatchType");
  });

  it.each(["resolve", "reject"] as const)(
    "rejects a stale compatibility %s after the controlled deck key changes",
    async (settlement) => {
    onlyVehicleIsEligible();
    let settleOld!: () => void;
    compatibilityHarness.evaluate.mockImplementation((deck: { main: Array<{ count: number }> }) => {
      if (deck.main[0]?.count === 59) {
        return new Promise((resolve, reject) => {
          settleOld = settlement === "resolve"
            ? () => resolve(compatibleResult())
            : () => reject(new Error("Stale failure"));
        });
      }
      return Promise.resolve({
        ...compatibleResult(),
        selected_format_compatible: false,
        selected_format_reasons: ["Current rejection"],
      });
    });

    function CompatibilityLifecycleHarness() {
      const [windCopies, setWindCopies] = useState(59);
      return (
        <>
          <button onClick={() => setWindCopies(60)}>Change deck</button>
          <LimitedDeckBuilder
            view={COMMANDER_VIEW}
            mainDeck={[
              ...Array.from({ length: windCopies }, () => "Wind Drake"),
              "Vehicle Commander",
            ]}
            landCounts={NO_LANDS}
            onAddToDeck={() => {}}
            onRemoveFromDeck={() => {}}
            onSetLandCount={() => {}}
            onSubmitDeck={() => {}}
            showSuggestions={false}
          />
        </>
      );
    }

    render(<StrictMode><CompatibilityLifecycleHarness /></StrictMode>);
    fireEvent.click(await screen.findByRole("button", { name: "Vehicle Commander" }));
    fireEvent.click(screen.getByRole("button", { name: "Change deck" }));
    expect(screen.getByRole("button", { name: "Submit Deck" })).toBeDisabled();
    expect((await screen.findAllByText("Current rejection")).length).toBeGreaterThan(0);
    await act(async () => settleOld());
    expect(screen.getAllByText("Current rejection").length).toBeGreaterThan(0);
    expect(screen.getByRole("button", { name: "Submit Deck" })).toBeDisabled();
    },
  );

  it("renders the engine distribution instead of conflicting cached color metadata", async () => {
    const azorius = { ...TEST_VIEW.pool[0], instance_id: "azorius", name: "Azorius Pair" };
    const red = { ...TEST_VIEW.pool[0], instance_id: "red", name: "Red Card" };
    const uncached = { ...TEST_VIEW.pool[0], instance_id: "uncached", name: "Uncached Card" };
    const distribution = [
      { color: "White" as const, count: 2, percentage: 40, display_percentage: 40 },
      { color: "Blue" as const, count: 2, percentage: 40, display_percentage: 40 },
      { color: "Red" as const, count: 1, percentage: 20, display_percentage: 20 },
    ];
    compatibilityHarness.evaluate.mockResolvedValue({ ...compatibleResult(), color_distribution: distribution });
    compatibilityHarness.cardDataCache.set("Azorius Pair", { name: "Azorius Pair", cmc: 2, color_identity: ["G"] });
    compatibilityHarness.cardDataCache.set("Red Card", { name: "Red Card", cmc: 1, color_identity: ["G"] });
    compatibilityHarness.cardDataCache.set("Wastes", { name: "Wastes", cmc: 0, color_identity: [] });
    render(
      <LimitedDeckBuilder
        view={{ ...TEST_VIEW, pool: [azorius, red, uncached], addable_cards: ["Wastes"] }}
        mainDeck={["Azorius Pair", "Azorius Pair", "Red Card", "Uncached Card"]}
        landCounts={{ Wastes: 1 }}
        onAddToDeck={() => {}}
        onRemoveFromDeck={() => {}}
        onSetLandCount={() => {}}
        onSubmitDeck={() => {}}
        showSuggestions={false}
      />,
    );

    await waitFor(() => {
      expect(compatibilityHarness.colorCaptures).toContainEqual(distribution);
    });
    expect(screen.getByText("W 40%")).toBeInTheDocument();
    expect(screen.getByText("U 40%")).toBeInTheDocument();
    expect(screen.getByText("R 20%")).toBeInTheDocument();
  });

  it.each(["phone-portrait", "phone-landscape", "tablet-landscape", "desktop"] as const)(
    "forwards the engine distribution unchanged in %s",
    async (responsiveLayout) => {
    const azoriusCards = [0, 1].map((index) => ({
      ...TEST_VIEW.pool[0], instance_id: `azorius-${index}`, name: "Azorius Pair",
    }));
    const red = { ...TEST_VIEW.pool[0], instance_id: "red", name: "Red Card" };
    const uncached = { ...TEST_VIEW.pool[0], instance_id: "uncached", name: "Uncached Card" };
    const pool = [...azoriusCards, red, uncached];
    const distribution = [
      { color: "White" as const, count: 2, percentage: 40, display_percentage: 40 },
      { color: "Blue" as const, count: 2, percentage: 40, display_percentage: 40 },
      { color: "Red" as const, count: 1, percentage: 20, display_percentage: 20 },
    ];
    compatibilityHarness.evaluate.mockResolvedValue({ ...compatibleResult(), color_distribution: distribution });
    compatibilityHarness.cardDataCache.set("Azorius Pair", { name: "Azorius Pair", cmc: 2, color_identity: ["G"] });
    compatibilityHarness.cardDataCache.set("Red Card", { name: "Red Card", cmc: 1, color_identity: ["G"] });
    compatibilityHarness.cardDataCache.set("Wastes", { name: "Wastes", cmc: 0, color_identity: [] });
    const placements = Object.fromEntries(pool.map((card, index) => [
      card.instance_id,
      { zone: "deck" as const, row: 0 as const, column: 0, order: index },
    ]));
    placements.wastes = { zone: "deck", row: 0, column: 0, order: 4 };
    const { container } = render(
      <LimitedDeckBuilder
        local={{
          view: { ...TEST_VIEW, pool, min_deck_size: 1 },
          workspace: {
            schemaVersion: 1,
            placements,
            virtualBasics: [{ instanceId: "wastes", name: "Wastes" }],
          },
          preferences: createDefaultDraftWorkspacePreferences(),
          interactionLocked: false,
          onWorkspaceChange: () => {},
          onPreferencesChange: () => {},
          onSubmitDeck: () => {},
          onWorkspaceTransaction: acceptTransaction,
          onAddBasicLand: () => {},
          onRemoveBasicLand: () => {},
        }}
        responsiveLayout={responsiveLayout}
        showSuggestions={false}
      />,
    );

    if (responsiveLayout === "desktop") {
      fireEvent.click(screen.getByRole("button", { name: "Deck Stats" }));
    } else if (responsiveLayout.startsWith("phone")) {
      fireEvent.click(screen.getByRole("tab", { name: /^Deck \(/ }));
    }

    await waitFor(() => {
      expect(compatibilityHarness.colorCaptures).toContainEqual(distribution);
    });
    const layout = container.querySelector<HTMLElement>("[data-responsive-builder-layout]")!;
    const phone = responsiveLayout.startsWith("phone");
    const tablet = responsiveLayout === "tablet-landscape";
    const responsive = tablet
      ? layout
      : layout.querySelector<HTMLElement>("[data-responsive-workspace-layout]")!;
    const analysis = responsiveLayout === "desktop"
      ? screen.getByRole("dialog", { name: "Deck Stats" }).querySelector<HTMLElement>("[data-deck-stats-overlay]")!
      : tablet
      ? responsive.querySelector<HTMLElement>("[data-mana-curve]")!
      : responsive.querySelector<HTMLElement>(
        phone ? "[data-mobile-builder-analysis]" : "[data-desktop-builder-analysis]",
      )!;
    const curve = tablet
      ? analysis
      : analysis.querySelector<HTMLElement>("[data-mana-curve]")!;
    const colors = analysis.querySelector<HTMLElement>("[data-color-distribution]")!;
    const statisticsRoot = responsiveLayout === "desktop" ? analysis : container;
    expect(statisticsRoot.querySelectorAll("[data-mana-curve]")).toHaveLength(1);
    expect(statisticsRoot.querySelectorAll("[data-color-distribution]")).toHaveLength(1);
    if (phone) {
      expect(container.querySelector("[data-desktop-builder-analysis]")).toBeNull();
    } else {
      expect(container.querySelector("[data-mobile-builder-analysis]")).toBeNull();
      if (tablet) {
        expect(container.querySelector("[data-desktop-builder-analysis]")).toBeNull();
      }
    }
    if (responsiveLayout === "desktop") {
      expect(responsive.compareDocumentPosition(analysis) & Node.DOCUMENT_POSITION_CONTAINED_BY).toBe(0);
    } else {
      expect(responsive.compareDocumentPosition(analysis) & Node.DOCUMENT_POSITION_CONTAINED_BY).not.toBe(0);
    }
    expect(curve.compareDocumentPosition(colors) & Node.DOCUMENT_POSITION_CONTAINED_BY).not.toBe(0);
    const dock = container.querySelector<HTMLElement>("[data-mobile-builder-submit-dock]");
    if (phone) {
      expect(responsive.compareDocumentPosition(dock!) & Node.DOCUMENT_POSITION_FOLLOWING).not.toBe(0);
    } else {
      expect(dock).toBeNull();
    }
    expect(colors).toHaveTextContent("W 40%");
    expect(colors).toHaveTextContent("U 40%");
    expect(colors).toHaveTextContent("R 20%");
    },
  );

  it("keeps both Rograkh copies inside legacy requests through designation and submission", async () => {
    const name = "Rograkh, Son of Rohgahh";
    const first = { ...PRISMATIC_PIPER, name, set_code: "cmr", collector_number: "197" };
    const second = { ...SECOND_PRISMATIC_PIPER, name, set_code: "cmr", collector_number: "575" };
    const request = {
      main_deck: [name, name], selected_format: "CommanderDraft", draft_set_codes: [],
      sideboard: [], companion: [], signature_spell: [], planar_deck: [], scheme_deck: [], sticker_sheets: [],
      attraction_deck: [], contraption_deck: [],
    };
    engineCandidates.mockImplementation(async ({ commander }) => commander.length < 2 ? [name] : []);
    enginePartnerCandidates.mockResolvedValue([name]);
    const submit = vi.fn();
    render(<LimitedDeckBuilder
      view={{ ...COMMANDER_VIEW, commanders_required: 2, min_deck_size: 2, draft_set_codes: [], pool: [first, second] }}
      mainDeck={[name, name]}
      landCounts={NO_LANDS}
      onAddToDeck={() => {}}
      onRemoveFromDeck={() => {}}
      onSetLandCount={() => {}}
      onSubmitDeck={submit}
      showSuggestions={false}
    />);
    expect(engineCandidates).toHaveBeenLastCalledWith({ ...request, commander: [] }, "commanders-inside");
    fireEvent.click(await commanderPanelScope().findByRole("button", { name }));
    await waitFor(() => expect(engineCandidates).toHaveBeenLastCalledWith({ ...request, commander: [name] }, "commanders-inside"));
    fireEvent.click(await commanderPanelScope().findByRole("button", { name }));
    await waitFor(() =>
      expect(engineCandidates).toHaveBeenLastCalledWith({ ...request, commander: [name, name] }, "commanders-inside"),
    );
    expect(enginePartnerCandidates).toHaveBeenCalledWith(name, [name], []);
    expect(commanderPanelScope().getAllByRole("button", { name: "Remove" })).toHaveLength(2);
    expect(commanderPanelScope().queryByRole("button", { name })).not.toBeInTheDocument();
    const button = screen.getByRole("button", { name: "Submit Deck" });
    await waitFor(() => expect(button).toBeEnabled());
    fireEvent.click(button);
    await waitFor(() => expect(submit).toHaveBeenCalledWith([name, name]));
  });

  it("renders only the current workspace candidate answer and failure", async () => {
    const name = "Rograkh, Son of Rohgahh";
    const other = { ...PRISMATIC_PIPER, instance_id: "piper" };
    const view = {
      ...COMMANDER_VIEW,
      min_deck_size: 1,
      pool: [
        { ...PRISMATIC_PIPER, name, set_code: "cmr", collector_number: "197" },
        { ...SECOND_PRISMATIC_PIPER, name, set_code: "cmr", collector_number: "575" },
        { ...SECOND_PRISMATIC_PIPER, instance_id: "reserve", name, set_code: "sld", collector_number: "9996" },
        other,
      ],
    };
    const pending: {
      request: CandidateRequest;
      resolve: (names: string[]) => void;
      reject: (error: Error) => void;
    }[] = [];
    engineCandidates.mockImplementation((request) => new Promise((resolve, reject) => {
      pending.push({ request, resolve, reject });
    }));
    const initial: DraftWorkspaceState = {
      schemaVersion: 1,
      placements: {
        "cmd-4": { zone: "deck", row: 0, column: 0, order: 0 },
        "cmd-5": { zone: "deck", row: 0, column: 0, order: 1 },
        plains: { zone: "deck", row: 0, column: 0, order: 2 },
        piper: { zone: "deck", row: 0, column: 0, order: 3 },
      },
      virtualBasics: [{ instanceId: "plains", name: "Plains" }],
    };
    const renderBuilder = (workspace: DraftWorkspaceState) => <LimitedDeckBuilder local={{
      view, workspace,
      preferences: createDefaultDraftWorkspacePreferences(),
      interactionLocked: false,
      capabilities: { kind: "editable-pool", suggestions: false },
      onWorkspaceChange: vi.fn(),
      onPreferencesChange: vi.fn(),
      onSubmitDeck: vi.fn(),
      onWorkspaceTransaction: acceptTransaction,
      onAddBasicLand: vi.fn(),
      onRemoveBasicLand: vi.fn(),
    }} showSuggestions={false} />;
    const { rerender } = render(renderBuilder(initial));
    expect(engineCandidates).toHaveBeenLastCalledWith(expect.objectContaining({
      main_deck: [name, name, other.name, "Plains"], commander: [], selected_format: "CommanderDraft", draft_set_codes: ["CMM"],
    }), "commanders-inside");
    await act(async () => pending[0].resolve([name, other.name]));
    fireEvent.click(await commanderPanelScope().findByRole("button", { name }));
    expect(pending[1].request).toMatchObject({ main_deck: [name, name, other.name, "Plains"], commander: [name] });
    const oneCopy: DraftWorkspaceState = {
      ...initial, placements: { ...initial.placements, "cmd-5": { zone: "sideboard", row: 0, column: 0, order: 0 } },
    };
    rerender(renderBuilder(oneCopy));
    const oneCopyRequest = { main_deck: [name, other.name, "Plains"], commander: [name] };
    expect(pending[2].request).toMatchObject(oneCopyRequest);
    expect(commanderPanelScope().queryByRole("button", { name })).not.toBeInTheDocument();
    rerender(renderBuilder(initial));
    rerender(renderBuilder(oneCopy));
    expect(pending[4].request).toMatchObject(oneCopyRequest);
    const unavailable = /Commander designation is unavailable/;
    const expectCurrentOffer = () => {
      expect(commanderPanelScope().getByRole("button", { name: other.name })).toBeVisible();
      expect(commanderPanelScope().queryByRole("button", { name })).not.toBeInTheDocument();
      expect(screen.queryByText(unavailable)).not.toBeInTheDocument();
    };
    await act(async () => pending[4].resolve([other.name]));
    expectCurrentOffer();
    await act(async () => pending[1].resolve([name, other.name]));
    expectCurrentOffer();
    await act(async () => pending[2].reject(new Error("stale")));
    expectCurrentOffer();
    await act(async () => pending[3].reject(new Error("also stale")));
    expectCurrentOffer();

    rerender(renderBuilder(initial));
    await act(async () => pending[5].reject(new Error("current")));
    expect(screen.getByText(unavailable)).toBeVisible();
    rerender(renderBuilder(oneCopy));
    expect(pending[6].request).toMatchObject(oneCopyRequest);
    expect(commanderPanelScope().queryByRole("button", { name: other.name })).not.toBeInTheDocument();
    await act(async () => pending[6].resolve([other.name]));
    expectCurrentOffer();
    expect(commanderPanelScope().getAllByRole("button", { name: "Remove" })).toHaveLength(1);
  });

  /**
   * V1 — CR 903.3: submission is blocked until a commander is designated, even
   * though the card count already satisfies `min_deck_size`.
   *
   * The "ready to submit" marker is the positive reach-guard: `DeckStatus`
   * paints it purely on `spells + lands >= min`, so its presence proves the
   * SIZE gate is already satisfied and it is the DESIGNATION gate refusing.
   * Without it, `toBeDisabled()` would also pass on a builder whose size gate
   * simply had not been met.
   */
  it("blocks submission of a Commander Draft deck until a commander is designated", async () => {
    onlyVehicleIsEligible();
    render(
      <LimitedDeckBuilder
        view={COMMANDER_VIEW}
        mainDeck={SIXTY_CARD_DECK}
        landCounts={NO_LANDS}
        onAddToDeck={() => {}}
        onRemoveFromDeck={() => {}}
        onSetLandCount={() => {}}
        onSubmitDeck={() => {}}
        showSuggestions={false}
      />,
    );
    await settleWorkspaceAnalysis();

    // The deck meets its minimum, but the status says what Submit waits for
    // rather than "ready to submit".
    expect(screen.queryByText(/ready to submit/i)).toBeNull();
    expect(screen.getByRole("button", { name: "Submit Deck" })).toBeDisabled();
    expect(
      screen.getAllByText("Designate a commander from your pool to submit.").length,
    ).toBe(2);

    fireEvent.click(
      await screen.findByRole("button", { name: "Vehicle Commander" }),
    );

    await waitFor(() =>
      expect(screen.getByRole("button", { name: "Submit Deck" })).not.toBeDisabled(),
    );
    expect(screen.getByText(/ready to submit/i)).toBeInTheDocument();
  });

  /**
   * V2 — CR 903.3 eligibility comes from the engine's candidate list for
   * the deck. Filtering by legendary creature would offer the decoy and hide
   * the Vehicle.
   */
  it("offers only the commanders the engine says are eligible", async () => {
    onlyVehicleIsEligible();
    render(
      <LimitedDeckBuilder
        view={COMMANDER_VIEW}
        mainDeck={["Vehicle Commander", "Decoy Legend"]}
        landCounts={NO_LANDS}
        onAddToDeck={() => {}}
        onRemoveFromDeck={() => {}}
        onSetLandCount={() => {}}
        onSubmitDeck={() => {}}
        showSuggestions={false}
      />,
    );

    // Positive half — the Vehicle IS offered.
    expect(
      await screen.findByRole("button", { name: "Vehicle Commander" }),
    ).toBeInTheDocument();
    // Negative half, reach-guarded by the positive half in the same render.
    expect(
      candidateScope().queryByRole("button", { name: "Decoy Legend" }),
    ).toBeNull();
    // The format is passed through, not assumed: "Commander" would be wrong.
    expect(engineCandidates).toHaveBeenCalledWith(
      expect.objectContaining({
        main_deck: ["Vehicle Commander", "Decoy Legend"],
        commander: [],
        selected_format: "CommanderDraft",
        draft_set_codes: ["CMM"],
      }),
      "commanders-inside",
    );
  });

  /**
   * V3 — CR 702.124b / CR 903.5a: the designated card stays IN the main deck
   * (the opposite of the constructed builder, which filters it out of `main`),
   * and a designation whose last backing copy leaves the deck is dropped.
   */
  it("keeps a designated commander inside the main deck and drops it when its last copy leaves", async () => {
    onlyVehicleIsEligible();
    const removeSpy = vi.fn();

    function CommanderHarness() {
      const [mainDeck, setMainDeck] = useState<string[]>(SIXTY_CARD_DECK);
      return (
        <LimitedDeckBuilder
          view={COMMANDER_VIEW}
          mainDeck={mainDeck}
          landCounts={NO_LANDS}
          onAddToDeck={() => {}}
          onRemoveFromDeck={(cardName) => {
            removeSpy(cardName);
            setMainDeck((prev) => {
              const idx = prev.indexOf(cardName);
              if (idx < 0) return prev;
              const next = prev.slice();
              next.splice(idx, 1);
              return next;
            });
          }}
          onSetLandCount={() => {}}
          onSubmitDeck={() => {}}
          showSuggestions={false}
        />
      );
    }

    render(<CommanderHarness />);

    fireEvent.click(
      await screen.findByRole("button", { name: "Vehicle Commander" }),
    );
    await waitFor(() =>
      expect(commanderPanelScope().getByText("Vehicle Commander")).toBeInTheDocument(),
    );

    // (a) The designation did not remove the card from the deck.
    expect(removeSpy).not.toHaveBeenCalled();
    const deckTile = within(screen.getByRole("region", { name: "Deck" })).getByRole("button", {
      name: /vehicle commander/i,
    });
    expect(deckTile).toBeInTheDocument();

    // (b) Removing its last copy drops the designation and re-blocks submit.
    fireEvent.click(deckTile);
    await waitFor(() =>
      expect(screen.getByText("No commander selected")).toBeInTheDocument(),
    );
    expect(screen.getByRole("button", { name: "Submit Deck" })).toBeDisabled();
  });

  /**
   * V5 — CR 903.13f(3): the partner query receives the VIEW's latched set
   * codes, never a pool card's printing. Every pool card is printed in "dmu"
   * while the view says "CMM", so the two authorities disagree on purpose.
   */
  it("pairs a second commander under the drafted set's CR 903.13f(3) grant", async () => {
    offerCandidates("Vehicle Commander", "Second Commander");
    enginePartnerCandidates.mockImplementation(
      async (_first: string, candidates: string[], draftSetCodes: readonly string[]) =>
        draftSetCodes.includes("CMM") ? candidates : [],
    );

    render(
      <LimitedDeckBuilder
        view={COMMANDER_VIEW}
        mainDeck={["Vehicle Commander", "Second Commander"]}
        landCounts={NO_LANDS}
        onAddToDeck={() => {}}
        onRemoveFromDeck={() => {}}
        onSetLandCount={() => {}}
        onSubmitDeck={() => {}}
        showSuggestions={false}
      />,
    );

    fireEvent.click(await screen.findByRole("button", { name: "Vehicle Commander" }));
    fireEvent.click(await screen.findByRole("button", { name: "Second Commander" }));

    await waitFor(() =>
      expect(commanderPanelScope().getAllByRole("button", { name: "Remove" })).toHaveLength(2),
    );
    expect(enginePartnerCandidates).toHaveBeenCalledWith(
      "Vehicle Commander",
      ["Second Commander"],
      ["CMM"],
    );
  });

  /**
   * V5's paired sibling. With no latched set codes the engine grants no
   * partner, so the second designation SWAPS. Neither row discriminates alone:
   * without this one a hard-coded `["CMM"]` passes the row above.
   */
  it("swaps rather than pairs when the draft grants no partner ability", async () => {
    offerCandidates("Vehicle Commander", "Second Commander");
    enginePartnerCandidates.mockImplementation(
      async (_first: string, candidates: string[], draftSetCodes: readonly string[]) =>
        draftSetCodes.includes("CMM") ? candidates : [],
    );

    render(
      <LimitedDeckBuilder
        view={{ ...COMMANDER_VIEW, draft_set_codes: [] }}
        mainDeck={["Vehicle Commander", "Second Commander"]}
        landCounts={NO_LANDS}
        onAddToDeck={() => {}}
        onRemoveFromDeck={() => {}}
        onSetLandCount={() => {}}
        onSubmitDeck={() => {}}
        showSuggestions={false}
      />,
    );

    fireEvent.click(await screen.findByRole("button", { name: "Vehicle Commander" }));
    fireEvent.click(await screen.findByRole("button", { name: "Second Commander" }));

    await waitFor(() =>
      expect(commanderPanelScope().getByText("Second Commander")).toBeInTheDocument(),
    );
    expect(commanderPanelScope().getAllByRole("button", { name: "Remove" })).toHaveLength(1);
    expect(enginePartnerCandidates).toHaveBeenCalledWith(
      "Vehicle Commander",
      ["Second Commander"],
      [],
    );
  });

  /**
   * CR 903.13f(3) at the DECK-COMPATIBILITY gate. Crowning a second commander
   * and submitting the deck are two different engine calls off the same latched
   * value: the partner-candidate query already received the drafted set codes
   * and the compatibility request did not, which is the reported bug.
   *
   * The controller harness feeds each fixture view into the live builder.
   * The granting fixture catches dropped set codes, and the empty fixture
   * catches a client that hard-codes ["CMM"].
   */
  it("sends the drafted set codes with the controlled compatibility request", async () => {
    render(
      <LimitedDeckBuilder
        view={COMMANDER_VIEW}
        mainDeck={SIXTY_CARD_DECK}
        landCounts={NO_LANDS}
        onAddToDeck={() => {}}
        onRemoveFromDeck={() => {}}
        onSetLandCount={() => {}}
        onSubmitDeck={() => {}}
        showSuggestions={false}
      />,
    );

    await waitFor(() => expect(compatibilityHarness.evaluate).toHaveBeenLastCalledWith(
      expect.objectContaining({ commander: [] }),
      { selectedFormat: "CommanderDraft", draftSetCodes: ["CMM"] },
    ));
  });

  /** The paired sibling: a draft that latched no set codes sends none. */
  it("sends no set codes when the controlled view latched none", async () => {
    render(
      <LimitedDeckBuilder
        view={{ ...COMMANDER_VIEW, draft_set_codes: [] }}
        mainDeck={SIXTY_CARD_DECK}
        landCounts={NO_LANDS}
        onAddToDeck={() => {}}
        onRemoveFromDeck={() => {}}
        onSetLandCount={() => {}}
        onSubmitDeck={() => {}}
        showSuggestions={false}
      />,
    );

    await waitFor(() => expect(compatibilityHarness.evaluate).toHaveBeenLastCalledWith(
      expect.objectContaining({ commander: [] }),
      { selectedFormat: "CommanderDraft", draftSetCodes: [] },
    ));
  });

  /**
   * The new production-arm row for the reported bug. `local=` reaches
   * WorkspaceDeckBuilder, and DraftPodPage — the server-hosted pod the bug was
   * reported from — renders `<LimitedDeckBuilder>` with `local`. Regenerate the
   * render list with
   * `grep -rn -A2 "<LimitedDeckBuilder" client/src --include=*.tsx | grep -v __tests__`.
   */
  it("sends the drafted set codes from the workspace arm", async () => {
    const fixture = workspaceDeckFixture();
    render(
      <LimitedDeckBuilder
        local={{
          view: { ...COMMANDER_VIEW, pool: fixture.cards },
          workspace: fixture.workspace,
          preferences: createDefaultDraftWorkspacePreferences(),
          interactionLocked: false,
          onWorkspaceChange: () => {},
          onPreferencesChange: () => {},
          onSubmitDeck: () => {},
          onWorkspaceTransaction: acceptTransaction,
          onAddBasicLand: () => {},
          onRemoveBasicLand: () => {},
        }}
        responsiveLayout="desktop"
        showSuggestions={false}
      />,
    );

    await waitFor(() => expect(compatibilityHarness.evaluate).toHaveBeenLastCalledWith(
      expect.objectContaining({ commander: [] }),
      { selectedFormat: "CommanderDraft", draftSetCodes: ["CMM"] },
    ));
  });

  /**
   * CR 903.13f(3) conditions on what the draft CONTAINED, and the engine takes
   * the union over every set it contained — the `draft_set_codes` field doc on
   * the engine's `DeckCompatibilityRequest` says so ("a mixed-set draft carries
   * every set it contained and `commander_draft_partner_grant` takes the
   * union"). So the client forwards the whole array as published: one that
   * reduced it to the code it recognised, or lower-cased it, would send
   * something other than the literal asserted here.
   */
  it("forwards a mixed-set draft's codes whole from the workspace arm", async () => {
    const fixture = workspaceDeckFixture();
    render(
      <LimitedDeckBuilder
        local={{
          view: { ...COMMANDER_VIEW, pool: fixture.cards, draft_set_codes: ["CLB", "CMM"] },
          workspace: fixture.workspace,
          preferences: createDefaultDraftWorkspacePreferences(),
          interactionLocked: false,
          onWorkspaceChange: () => {},
          onPreferencesChange: () => {},
          onSubmitDeck: () => {},
          onWorkspaceTransaction: acceptTransaction,
          onAddBasicLand: () => {},
          onRemoveBasicLand: () => {},
        }}
        responsiveLayout="desktop"
        showSuggestions={false}
      />,
    );

    await waitFor(() => expect(compatibilityHarness.evaluate).toHaveBeenLastCalledWith(
      expect.objectContaining({ commander: [] }),
      { selectedFormat: "CommanderDraft", draftSetCodes: ["CLB", "CMM"] },
    ));
  });

  /**
   * Both re-render rows keep the SAME `workspace` and `preferences` references
   * and build the next view by spreading the first, so `view.pool` keeps its
   * identity and the compatibility `key` memo in useCommanderDraftCompatibility
   * is what decides whether the effect re-fires: dropping `draftSetCodes` from
   * that memo and its dependency array reds both rows. A row that rebuilt
   * `workspace` or `pool` would move the call count for an unrelated reason.
   */
  function commanderDraftWorkspaceController(
    view: BuilderView,
    fixture: ReturnType<typeof workspaceDeckFixture>,
    preferences: ReturnType<typeof createDefaultDraftWorkspacePreferences>,
  ) {
    return {
      view,
      workspace: fixture.workspace,
      preferences,
      interactionLocked: false,
      onWorkspaceChange: () => {},
      onPreferencesChange: () => {},
      onSubmitDeck: () => {},
      onWorkspaceTransaction: acceptTransaction,
      onAddBasicLand: () => {},
      onRemoveBasicLand: () => {},
    };
  }

  /**
   * The compatibility `key` memo in useCommanderDraftCompatibility fingerprints
   * the arguments of the call it guards, so changing the drafted set codes must
   * re-fire the evaluator and the NEW codes must reach it. The mount's 0 -> 1
   * transition is this test's positive reach guard.
   */
  it("re-evaluates compatibility when the drafted set codes change", async () => {
    const fixture = workspaceDeckFixture();
    const preferences = createDefaultDraftWorkspacePreferences();
    const firstView: BuilderView = { ...COMMANDER_VIEW, pool: fixture.cards };
    const { rerender } = render(
      <LimitedDeckBuilder
        local={commanderDraftWorkspaceController(firstView, fixture, preferences)}
        responsiveLayout="desktop"
        showSuggestions={false}
      />,
    );

    await waitFor(() => expect(compatibilityHarness.evaluate).toHaveBeenCalledTimes(1));

    rerender(
      <LimitedDeckBuilder
        local={commanderDraftWorkspaceController(
          { ...firstView, draft_set_codes: ["CLB", "CMM"] },
          fixture,
          preferences,
        )}
        responsiveLayout="desktop"
        showSuggestions={false}
      />,
    );

    await waitFor(() => expect(compatibilityHarness.evaluate).toHaveBeenCalledTimes(2));
    expect(compatibilityHarness.evaluate).toHaveBeenLastCalledWith(
      expect.objectContaining({ commander: [] }),
      { selectedFormat: "CommanderDraft", draftSetCodes: ["CLB", "CMM"] },
    );
  });

  /**
   * The sibling negative: a re-render carrying a DIFFERENT array of EQUAL
   * content must not re-fire the evaluator, because the codes ride in
   * useCommanderDraftCompatibility's `key` memo — a JSON.stringify result,
   * which React compares with Object.is, by value for strings — rather than in
   * the effect's own dependency array. Adding `draftSetCodes` to that
   * dependency array makes step (2) read 2 calls instead of 1.
   *
   * Step 3 is the reach guard for step 2's negative, and its POSITION AFTER the
   * negative is what makes it one: React commits updates to one root in the
   * order they are issued, so an observable commit from step 3 proves step 2's
   * re-render was delivered and flushed. Do not tidy it above the negative.
   * The three expectations opening step 2 are about the test's own fixtures:
   * they are what makes "a new array of equal content" a fact of this test
   * rather than an intention of its author.
   */
  it("does not re-evaluate for a new set-code array of equal content", async () => {
    const fixture = workspaceDeckFixture();
    const preferences = createDefaultDraftWorkspacePreferences();
    const firstView: BuilderView = { ...COMMANDER_VIEW, pool: fixture.cards };

    // (1) Mount.
    const { rerender } = render(
      <LimitedDeckBuilder
        local={commanderDraftWorkspaceController(firstView, fixture, preferences)}
        responsiveLayout="desktop"
        showSuggestions={false}
      />,
    );
    await waitFor(() => expect(compatibilityHarness.evaluate).toHaveBeenCalledTimes(1));

    // (2) THE NEGATIVE — a different array of equal content.
    const nextView: BuilderView = { ...firstView, draft_set_codes: ["CMM"] };
    expect(nextView).not.toBe(firstView);
    expect(nextView.draft_set_codes).not.toBe(firstView.draft_set_codes);
    expect(nextView.draft_set_codes).toEqual(firstView.draft_set_codes);
    rerender(
      <LimitedDeckBuilder
        local={commanderDraftWorkspaceController(nextView, fixture, preferences)}
        responsiveLayout="desktop"
        showSuggestions={false}
      />,
    );
    await act(async () => {});
    expect(compatibilityHarness.evaluate).toHaveBeenCalledTimes(1);

    // (3) THE REACH GUARD — different content on the same mounted component.
    rerender(
      <LimitedDeckBuilder
        local={commanderDraftWorkspaceController(
          { ...firstView, draft_set_codes: ["CLB", "CMM"] },
          fixture,
          preferences,
        )}
        responsiveLayout="desktop"
        showSuggestions={false}
      />,
    );
    await waitFor(() => expect(compatibilityHarness.evaluate).toHaveBeenCalledTimes(2));
  });

  /**
  * V6 — green tree: a view whose engine-published commander requirement is
  * zero renders without designation controls. Reach-guarded by asserting the
  * pool tile still renders, so a component that crashed could not satisfy the
  * negative.
   *
   * No CR is cited here on purpose. The repo's "four CR 905.1a kinds" idiom is
   * about cards-per-pick (CR 905.1a: "drafts one card"), which is not what this
   * row asserts, and CR 905 is the Conspiracy Draft section.
   */
  it("shows no commander section for a non-Commander draft", async () => {
    onlyVehicleIsEligible();
    render(
      <LimitedDeckBuilder
        view={TEST_VIEW}
        mainDeck={Array.from({ length: 40 }, () => "Wind Drake")}
        landCounts={NO_LANDS}
        onAddToDeck={() => {}}
        onRemoveFromDeck={() => {}}
        onSetLandCount={() => {}}
        onSubmitDeck={() => {}}
        showSuggestions={false}
      />,
    );

    expect(screen.getAllByRole("button", { name: /wind drake/i }).length).toBeGreaterThan(0);
    expect(screen.queryByRole("heading", { name: "Commander", level: 4 })).toBeNull();
    await waitFor(() => expect(screen.getByRole("button", { name: "Submit Deck" })).not.toBeDisabled());
    expect(engineCandidates).not.toHaveBeenCalled();
  });

  /**
   * V9 — CR 903.13e: the filler is offered by the name the ENGINE published.
   * The pool holds the OTHER filler, so a pool-derived implementation offers
   * the wrong name and a hard-coded one offers a name the engine did not grant.
   */
  it("offers the granted commander filler the engine names", async () => {
    onlyVehicleIsEligible();
    render(
      <LimitedDeckBuilder
        view={{
          ...COMMANDER_VIEW,
          grantable_commander_fillers: [{ card_name: "Faceless One", max_copies: 2 }],
        }}
        mainDeck={["Vehicle Commander"]}
        landCounts={NO_LANDS}
        onAddToDeck={() => {}}
        onRemoveFromDeck={() => {}}
        onSetLandCount={() => {}}
        onSubmitDeck={() => {}}
        showSuggestions={false}
      />,
    );

    expect(screen.getByRole("button", { name: "Add Faceless One" })).toBeInTheDocument();
    expect(
      await screen.findByText(
        "Your pool also includes up to 2 × Faceless One, usable only as your commander.",
      ),
    ).toBeInTheDocument();
  });

  it("offers no filler when the draft's set grants none", async () => {
    onlyVehicleIsEligible();
    render(
      <LimitedDeckBuilder
        view={COMMANDER_VIEW}
        mainDeck={["Vehicle Commander"]}
        landCounts={NO_LANDS}
        onAddToDeck={() => {}}
        onRemoveFromDeck={() => {}}
        onSetLandCount={() => {}}
        onSubmitDeck={() => {}}
        showSuggestions={false}
      />,
    );

    expect(commanderPanelScope().getByText("No commander selected")).toBeVisible();
    expect(screen.queryByRole("button", { name: /Add Faceless One/ })).toBeNull();
    expect(screen.queryByRole("button", { name: /Add The Prismatic Piper/ })).toBeNull();
  });

  /**
   * V11 — the designation is PASSED to the submit handler.
   *
   * This proves the seam exists at THIS surface; it does not itself prove the
   * value is consumed downstream. It now is: `multiplayerDraftStore.submitDeck`
   * forwards it to `DraftAction::SubmitDeck.commanders`, which
   * `submit_deck_inner_carries_the_designation_to_the_session` asserts at the
   * `draft-wasm` seam.
   */
  it("passes the designated commanders to the submit handler", async () => {
    onlyVehicleIsEligible();
    const submitSpy = vi.fn();
    render(
      <LimitedDeckBuilder
        view={COMMANDER_VIEW}
        mainDeck={SIXTY_CARD_DECK}
        landCounts={NO_LANDS}
        onAddToDeck={() => {}}
        onRemoveFromDeck={() => {}}
        onSetLandCount={() => {}}
        onSubmitDeck={submitSpy}
        showSuggestions={false}
      />,
    );

    fireEvent.click(await screen.findByRole("button", { name: "Vehicle Commander" }));
    await waitFor(() =>
      expect(screen.getByRole("button", { name: "Submit Deck" })).not.toBeDisabled(),
    );
    fireEvent.click(screen.getByRole("button", { name: "Submit Deck" }));

    await waitFor(() =>
      expect(submitSpy).toHaveBeenCalledWith(["Vehicle Commander"]),
    );
  });

  /**
   * V13 — CR 903.5a, the composition contract THROUGH the real caller. A
   * drafted Commander deck is commanders-INSIDE, so a designated card is a
   * label on a deck card and must be counted ONCE.
   *
   * V7 cannot reach this: it renders `CommanderPanel` with literal props in its
   * own file and never exercises the caller's declared composition.
   */
  it("counts a designated commander once, not twice, in the deck-size indicator", async () => {
    onlyVehicleIsEligible();
    render(
      <LimitedDeckBuilder
        view={COMMANDER_VIEW}
        mainDeck={SIXTY_CARD_DECK}
        landCounts={NO_LANDS}
        onAddToDeck={() => {}}
        onRemoveFromDeck={() => {}}
        onSetLandCount={() => {}}
        onSubmitDeck={() => {}}
        showSuggestions={false}
      />,
    );

    // Reach-guard: the indicator exists and already reads 60/60 undesignated,
    // so a render with no panel at all cannot pass the assertion below.
    expect(screen.getByText("60/60 cards")).toBeInTheDocument();

    fireEvent.click(await screen.findByRole("button", { name: "Vehicle Commander" }));
    await waitFor(() =>
      expect(commanderPanelScope().getByText("Vehicle Commander")).toBeInTheDocument(),
    );

    expect(screen.getByText("60/60 cards")).toHaveClass("text-green-400");
    expect(screen.queryByText("61/60 cards")).toBeNull();
  });

  /**
   * V13's false-green sibling. With 59 real cards plus one designation, the
   * commanders-OUTSIDE arithmetic paints the indicator GREEN at "60/60" while
   * `deckValid` (59 < 60) keeps Submit disabled — two adjacent indicators
   * contradicting each other, with the green one wrong.
   */
  it("does not let a designation paint an under-sized deck as complete", async () => {
    onlyVehicleIsEligible();
    render(
      <LimitedDeckBuilder
        view={COMMANDER_VIEW}
        mainDeck={SIXTY_CARD_DECK.slice(1)}
        landCounts={NO_LANDS}
        onAddToDeck={() => {}}
        onRemoveFromDeck={() => {}}
        onSetLandCount={() => {}}
        onSubmitDeck={() => {}}
        showSuggestions={false}
      />,
    );

    fireEvent.click(await screen.findByRole("button", { name: "Vehicle Commander" }));
    await waitFor(() =>
      expect(commanderPanelScope().getByText("Vehicle Commander")).toBeInTheDocument(),
    );

    expect(screen.getByText("59/60 cards")).toHaveClass("text-yellow-400");
    expect(screen.queryByText("60/60 cards")).toBeNull();
    expect(screen.getByRole("button", { name: "Submit Deck" })).toBeDisabled();
  });

  /**
   * The engine-unavailable path. A silent empty candidate list would leave
   * Submit permanently un-satisfiable with no explanation — a dead end, which
   * is worse than a degraded surface. Same standard as the pool filter's
   * `limitedDeck.filterUnavailable`.
   */
  it("announces that commander designation is unavailable when the engine rejects", async () => {
    engineCandidates.mockRejectedValue(new Error("engine unavailable"));
    render(
      <LimitedDeckBuilder
        view={COMMANDER_VIEW}
        mainDeck={SIXTY_CARD_DECK}
        landCounts={NO_LANDS}
        onAddToDeck={() => {}}
        onRemoveFromDeck={() => {}}
        onSetLandCount={() => {}}
        onSubmitDeck={() => {}}
        showSuggestions={false}
      />,
    );

    expect(await screen.findByRole("alert")).toHaveTextContent(
      "Commander designation is unavailable right now — the card database could not be loaded.",
    );
    // Reach-guard: the panel itself rendered; it simply offers nothing.
    expect(screen.getByText("No commander selected")).toBeInTheDocument();
  });

  /**
   * V12 — CR 702.124g: no partner ability or combination of them can ever let a
   * player have more than two commanders, INCLUDING when two designations race
   * inside one in-flight partner query.
   *
   * Both clicks land while the first query is still unresolved, so both read
   * the same captured `commanders` and both are answered "pairs". The gate that
   * runs BEFORE the await cannot see the other click; only a re-check against
   * live state at commit time can.
   *
   * Reach-guarded positively, in the same render, twice over: the query is
   * asked TWICE (so neither click was swallowed by an eligibility or
   * already-designated filter), and the first answer genuinely PAIRS to two
   * commanders (so the append path is the one under test, not a click that
   * quietly did nothing). A pre-fix build satisfies both guards and then shows
   * three commanders with Submit enabled.
   */
  it("cannot stack a third commander when two designations race one query", async () => {
    offerCandidates("Vehicle Commander", "Second Commander", "The Prismatic Piper");
    // Hold every partner query open, so both clicks land before either answer.
    const answer: Array<() => void> = [];
    enginePartnerCandidates.mockImplementation(
      (_first: string, candidates: string[]) =>
        new Promise<string[]>((resolve) => {
          answer.push(() => resolve(candidates));
        }),
    );

    render(
      <LimitedDeckBuilder
        view={COMMANDER_VIEW}
        mainDeck={["Vehicle Commander", "Second Commander", "The Prismatic Piper"]}
        landCounts={NO_LANDS}
        onAddToDeck={() => {}}
        onRemoveFromDeck={() => {}}
        onSetLandCount={() => {}}
        onSubmitDeck={() => {}}
        showSuggestions={false}
      />,
    );

    // The first designation takes the free slot: no partner query, no await.
    fireEvent.click(await screen.findByRole("button", { name: "Vehicle Commander" }));
    await waitFor(() =>
      expect(commanderPanelScope().getAllByRole("button", { name: "Remove" })).toHaveLength(1),
    );
    expect(enginePartnerCandidates).not.toHaveBeenCalled();

    // Two clicks inside ONE in-flight query. Neither re-renders the panel, so
    // both handlers close over the same single-commander value.
    fireEvent.click(screen.getByRole("button", { name: "Second Commander" }));
    fireEvent.click(screen.getByRole("button", { name: "The Prismatic Piper" }));
    await waitFor(() => expect(enginePartnerCandidates).toHaveBeenCalledTimes(2));

    // Resolve in reverse request order: the latest intent commits first.
    await act(async () => {
      answer[1]();
    });
    await waitFor(() =>
      expect(commanderPanelScope().getByText("The Prismatic Piper")).toBeInTheDocument(),
    );
    expect(
      commanderPanelScope().getAllByRole("button", { name: "Remove" }),
    ).toHaveLength(2);

    // The older response cannot overwrite that newer committed intent.
    await act(async () => {
      answer[0]();
    });
    expect(
      commanderPanelScope().getAllByRole("button", { name: "Remove" })
        .map((button) => button.parentElement?.textContent),
    ).toEqual(["Vehicle CommanderRemove", "The Prismatic PiperRemove"]);
  });

  it("invalidates an in-flight pairing response when its commander is removed", async () => {
    offerCandidates("Vehicle Commander", "Second Commander");
    let resolvePairing!: () => void;
    enginePartnerCandidates.mockImplementation(
      (_first: string, candidates: string[]) => new Promise<string[]>((resolve) => {
        resolvePairing = () => resolve(candidates);
      }),
    );

    render(
      <LimitedDeckBuilder
        view={COMMANDER_VIEW}
        mainDeck={["Vehicle Commander", "Second Commander"]}
        landCounts={NO_LANDS}
        onAddToDeck={() => {}}
        onRemoveFromDeck={() => {}}
        onSetLandCount={() => {}}
        onSubmitDeck={() => {}}
        showSuggestions={false}
      />,
    );

    fireEvent.click(await commanderPanelScope().findByRole("button", { name: "Vehicle Commander" }));
    await waitFor(() => expect(
      commanderPanelScope().getAllByRole("button", { name: "Remove" }),
    ).toHaveLength(1));
    const secondCandidate = await commanderPanelScope().findByRole(
      "button",
      { name: "Second Commander" },
    );
    fireEvent.click(secondCandidate);
    await waitFor(() => expect(enginePartnerCandidates).toHaveBeenCalledOnce());
    fireEvent.click(commanderPanelScope().getByRole("button", { name: "Remove" }));
    await act(async () => resolvePairing());

    expect(screen.getByText("No commander selected")).toBeInTheDocument();
    expect(commanderPanelScope().queryByRole("button", { name: "Remove" })).not.toBeInTheDocument();
  });

  it("rejects an in-flight pairing response after the candidate loses backing", async () => {
    offerCandidates("Vehicle Commander", "Second Commander");
    let resolvePairing!: () => void;
    enginePartnerCandidates.mockImplementation(
      (_first: string, candidates: string[]) => new Promise<string[]>((resolve) => {
        resolvePairing = () => resolve(candidates);
      }),
    );

    function BackingLossHarness() {
      const [mainDeck, setMainDeck] = useState(["Vehicle Commander", "Second Commander"]);
      return (
        <LimitedDeckBuilder
          view={COMMANDER_VIEW}
          mainDeck={mainDeck}
          landCounts={NO_LANDS}
          onAddToDeck={() => {}}
          onRemoveFromDeck={(cardName) => setMainDeck((current) => {
            const index = current.indexOf(cardName);
            return index < 0
              ? current
              : [...current.slice(0, index), ...current.slice(index + 1)];
          })}
          onSetLandCount={() => {}}
          onSubmitDeck={() => {}}
          showSuggestions={false}
        />
      );
    }

    render(<BackingLossHarness />);
    fireEvent.click(await commanderPanelScope().findByRole("button", { name: "Vehicle Commander" }));
    await waitFor(() => expect(
      commanderPanelScope().getAllByRole("button", { name: "Remove" }),
    ).toHaveLength(1));
    const secondCandidate = await commanderPanelScope().findByRole(
      "button",
      { name: "Second Commander" },
    );
    fireEvent.click(secondCandidate);
    await waitFor(() => expect(enginePartnerCandidates).toHaveBeenCalledOnce());
    fireEvent.click(within(screen.getByRole("region", { name: "Deck" })).getByRole("button", { name: /second commander/i }));
    await act(async () => resolvePairing());

    expect(commanderPanelScope().getByText("Vehicle Commander")).toBeInTheDocument();
    expect(commanderPanelScope().queryByText("Second Commander")).not.toBeInTheDocument();
    expect(commanderPanelScope().getAllByRole("button", { name: "Remove" })).toHaveLength(1);
  });

  it("invalidates an in-flight pairing response when designation is suspended and re-entered", async () => {
    offerCandidates("Vehicle Commander", "Second Commander");
    let resolvePairing!: () => void;
    enginePartnerCandidates.mockImplementation(
      (_first: string, candidates: string[]) => new Promise<string[]>((resolve) => {
        resolvePairing = () => resolve(candidates);
      }),
    );

    function LifecycleHarness() {
      const [designationEnabled, setDesignationEnabled] = useState(true);
      return (
        <>
          <button onClick={() => setDesignationEnabled(false)}>Suspend designation</button>
          <button onClick={() => setDesignationEnabled(true)}>Resume designation</button>
          <LimitedDeckBuilder
            view={designationEnabled
              ? COMMANDER_VIEW
              : { ...COMMANDER_VIEW, commanders_required: 0 }}
            mainDeck={["Vehicle Commander", "Second Commander"]}
            landCounts={NO_LANDS}
            onAddToDeck={() => {}}
            onRemoveFromDeck={() => {}}
            onSetLandCount={() => {}}
            onSubmitDeck={() => {}}
            showSuggestions={false}
          />
        </>
      );
    }

    render(<StrictMode><LifecycleHarness /></StrictMode>);

    fireEvent.click(await commanderPanelScope().findByRole("button", { name: "Vehicle Commander" }));
    await waitFor(() => expect(
      commanderPanelScope().getAllByRole("button", { name: "Remove" }),
    ).toHaveLength(1));
    const secondCandidate = await commanderPanelScope().findByRole(
      "button",
      { name: "Second Commander" },
    );
    fireEvent.click(secondCandidate);
    await waitFor(() => expect(enginePartnerCandidates).toHaveBeenCalledOnce());
    fireEvent.click(screen.getByRole("button", { name: "Suspend designation" }));
    expect(screen.queryByText("Choose Commander")).not.toBeInTheDocument();
    fireEvent.click(screen.getByRole("button", { name: "Resume designation" }));
    await commanderPanelScope().findByText("Vehicle Commander");
    await act(async () => resolvePairing());

    expect(commanderPanelScope().queryByRole("button", { name: "Remove" })).not.toBeInTheDocument();
  });

  it.each(["controlled", "workspace"] as const)(
    "clears commander state when engine authority becomes zero in the %s builder",
    async (mode) => {
      onlyVehicleIsEligible();
      const submitSpy = vi.fn();

      function AuthorityHarness() {
        const [commandersRequired, setCommandersRequired] = useState(1);
        const view = {
          ...COMMANDER_VIEW,
          commanders_required: commandersRequired,
          min_deck_size: 1,
          pool: [VEHICLE_COMMANDER],
        };
        return (
          <>
            <button onClick={() => setCommandersRequired(0)}>Disable designation</button>
            <button onClick={() => setCommandersRequired(1)}>Enable designation</button>
            {mode === "controlled" ? (
              <LimitedDeckBuilder
                view={view}
                mainDeck={["Vehicle Commander"]}
                landCounts={NO_LANDS}
                onAddToDeck={() => {}}
                onRemoveFromDeck={() => {}}
                onSetLandCount={() => {}}
                onSubmitDeck={submitSpy}
                showSuggestions={false}
              />
            ) : (
              <LimitedDeckBuilder
                local={{
                  view,
                  workspace: {
                    schemaVersion: 1,
                    placements: {
                      "cmd-1": { zone: "deck", row: 0, column: 0, order: 0 },
                    },
                    virtualBasics: [],
                  },
                  preferences: createDefaultDraftWorkspacePreferences(),
                  interactionLocked: false,
                  capabilities: { kind: "editable-pool", suggestions: false },
                  onWorkspaceChange: () => {},
                  onPreferencesChange: () => {},
                  onSubmitDeck: submitSpy,
                  onWorkspaceTransaction: acceptTransaction,
                  onAddBasicLand: () => {},
                  onRemoveBasicLand: () => {},
                }}
                responsiveLayout="desktop"
                showSuggestions={false}
              />
            )}
          </>
        );
      }

      render(<AuthorityHarness />);
      fireEvent.click(await commanderPanelScope().findByRole("button", { name: "Vehicle Commander" }));
      await waitFor(() => expect(
        commanderPanelScope().getAllByRole("button", { name: "Remove" }),
      ).toHaveLength(1));

      fireEvent.click(screen.getByRole("button", { name: "Disable designation" }));
      await waitFor(() => expect(
        screen.queryByRole("heading", { name: "Commander", level: 4 }),
      ).not.toBeInTheDocument());
      const submit = screen.getByRole("button", { name: "Submit Deck" });
      expect(submit).not.toBeDisabled();
      fireEvent.click(submit);
      await waitFor(() => expect(submitSpy).toHaveBeenCalledWith([]));

      fireEvent.click(screen.getByRole("button", { name: "Enable designation" }));
      expect(commanderPanelScope().queryByRole("button", { name: "Remove" })).not.toBeInTheDocument();
    },
  );

  it.each(["desktop", "tablet-portrait", "phone-portrait"] as const)(
    "designates and submits two backed copies of The Prismatic Piper on %s",
    async (responsiveLayout) => {
      offerCandidates("The Prismatic Piper");
      enginePartnerCandidates.mockResolvedValue(["The Prismatic Piper"]);
      const submitSpy = vi.fn();
      const view = {
        ...COMMANDER_VIEW,
        kind: "Premier" as const,
        commanders_required: 2,
        min_deck_size: 2,
        pool: [PRISMATIC_PIPER, SECOND_PRISMATIC_PIPER],
      };

      function WorkspaceHarness() {
        const [workspace, setWorkspace] = useState<DraftWorkspaceState>({
          schemaVersion: 1 as const,
          placements: {
            "cmd-4": { zone: "deck" as const, row: 0 as const, column: 0, order: 0 },
            "cmd-5": { zone: "deck" as const, row: 0 as const, column: 0, order: 1 },
          },
          virtualBasics: [],
        });
        return (
          <LimitedDeckBuilder
            local={{
              view,
              workspace,
              preferences: createDefaultDraftWorkspacePreferences(),
              interactionLocked: false,
              capabilities: { kind: "editable-pool", suggestions: false },
              onWorkspaceChange: setWorkspace,
              onPreferencesChange: () => {},
              onSubmitDeck: submitSpy,
              onWorkspaceTransaction: acceptTransaction,
              onAddBasicLand: () => {},
              onRemoveBasicLand: () => {},
            }}
            responsiveLayout={responsiveLayout}
            showSuggestions={false}
          />
        );
      }

      render(
        <StrictMode>
          <WorkspaceHarness />
        </StrictMode>,
      );
      fireEvent.click(await commanderPanelScope().findByRole("button", { name: "The Prismatic Piper" }));
      await waitFor(() => expect(commanderPanelScope().getAllByRole("button", { name: "Remove" })).toHaveLength(1));
      const submitButton = responsiveLayout === "phone-portrait"
        ? within(document.querySelector<HTMLElement>("[data-mobile-builder-submit-dock]")!)
          .getByRole("button", { name: "Submit Deck" })
        : screen.getByRole("button", { name: "Submit Deck" });
      expect(submitButton).toBeDisabled();
      fireEvent.click(await commanderPanelScope().findByRole("button", { name: "The Prismatic Piper" }));
      await waitFor(() => expect(commanderPanelScope().getAllByRole("button", { name: "Remove" })).toHaveLength(2));
      expect(enginePartnerCandidates).toHaveBeenCalledWith(
        "The Prismatic Piper",
        ["The Prismatic Piper"],
        ["CMM"],
      );

      await waitFor(() => expect(submitButton).not.toBeDisabled());
      fireEvent.click(submitButton);
      await waitFor(() => expect(submitSpy).toHaveBeenCalledWith([
        "The Prismatic Piper",
        "The Prismatic Piper",
      ]));

      fireEvent.click(commanderPanelScope().getAllByRole("button", { name: "Remove" })[0]);
      await waitFor(() => expect(commanderPanelScope().getAllByRole("button", { name: "Remove" })).toHaveLength(1));
    },
  );

  it("uses the engine count in the controlled builder independently of draft kind", async () => {
    offerCandidates("The Prismatic Piper");
    enginePartnerCandidates.mockResolvedValue(["The Prismatic Piper"]);
    const compatibilityResolvers: Array<(
      result: ReturnType<typeof compatibleResult>,
    ) => void> = [];
    compatibilityHarness.evaluate.mockImplementation(() => new Promise((resolve) => {
      compatibilityResolvers.push(resolve);
    }));
    const submitSpy = vi.fn();
    render(
      <LimitedDeckBuilder
        view={{
          ...COMMANDER_VIEW,
          kind: "Premier",
          commanders_required: 2,
          min_deck_size: 2,
          pool: [PRISMATIC_PIPER, SECOND_PRISMATIC_PIPER],
        }}
        mainDeck={["The Prismatic Piper", "The Prismatic Piper"]}
        landCounts={NO_LANDS}
        onAddToDeck={() => {}}
        onRemoveFromDeck={() => {}}
        onSetLandCount={() => {}}
        onSubmitDeck={submitSpy}
        showSuggestions={false}
      />,
    );

    fireEvent.click(await commanderPanelScope().findByRole("button", { name: "The Prismatic Piper" }));
    await waitFor(() => expect(compatibilityHarness.evaluate).toHaveBeenLastCalledWith(
      expect.objectContaining({ commander: ["The Prismatic Piper"] }),
      { selectedFormat: "CommanderDraft", draftSetCodes: ["CMM"] },
    ));
    await act(async () => {
      compatibilityResolvers[compatibilityResolvers.length - 1](compatibleResult());
    });
    const submit = screen.getByRole("button", { name: "Submit Deck" });
    expect(submit).toBeDisabled();
    fireEvent.click(await commanderPanelScope().findByRole("button", { name: "The Prismatic Piper" }));
    await waitFor(() => expect(compatibilityHarness.evaluate).toHaveBeenLastCalledWith(
      expect.objectContaining({
        commander: ["The Prismatic Piper", "The Prismatic Piper"],
      }),
      { selectedFormat: "CommanderDraft", draftSetCodes: ["CMM"] },
    ));
    await act(async () => {
      compatibilityResolvers[compatibilityResolvers.length - 1](compatibleResult());
    });
    await waitFor(() => expect(submit).not.toBeDisabled());
    fireEvent.click(submit);
    await waitFor(() => expect(submitSpy).toHaveBeenCalledWith([
      "The Prismatic Piper",
      "The Prismatic Piper",
    ]));
  });

  it.each(["controlled", "workspace"] as const)(
    "fails closed when the engine requires more commanders than %s supports",
    async (mode) => {
      offerCandidates("The Prismatic Piper");
      enginePartnerCandidates.mockResolvedValue(["The Prismatic Piper"]);
      const compatibilityResolvers: Array<(
        result: ReturnType<typeof compatibleResult>,
      ) => void> = [];
      compatibilityHarness.evaluate.mockImplementation(() => new Promise((resolve) => {
        compatibilityResolvers.push(resolve);
      }));
      const submitSpy = vi.fn();
      const view = {
        ...COMMANDER_VIEW,
        commanders_required: 3,
        min_deck_size: 2,
        pool: [PRISMATIC_PIPER, SECOND_PRISMATIC_PIPER],
      };

      render(mode === "controlled" ? (
        <LimitedDeckBuilder
          view={view}
          mainDeck={["The Prismatic Piper", "The Prismatic Piper"]}
          landCounts={NO_LANDS}
          onAddToDeck={() => {}}
          onRemoveFromDeck={() => {}}
          onSetLandCount={() => {}}
          onSubmitDeck={submitSpy}
          showSuggestions={false}
        />
      ) : (
        <LimitedDeckBuilder
          local={{
            view,
            workspace: {
              schemaVersion: 1,
              placements: {
                "cmd-4": { zone: "deck", row: 0, column: 0, order: 0 },
                "cmd-5": { zone: "deck", row: 0, column: 0, order: 1 },
              },
              virtualBasics: [],
            },
            preferences: createDefaultDraftWorkspacePreferences(),
            interactionLocked: false,
            capabilities: { kind: "editable-pool", suggestions: false },
            onWorkspaceChange: () => {},
            onPreferencesChange: () => {},
            onSubmitDeck: submitSpy,
            onWorkspaceTransaction: acceptTransaction,
            onAddBasicLand: () => {},
            onRemoveBasicLand: () => {},
          }}
          responsiveLayout="desktop"
          showSuggestions={false}
        />
      ));

      fireEvent.click(await commanderPanelScope().findByRole("button", { name: "The Prismatic Piper" }));
      fireEvent.click(await commanderPanelScope().findByRole("button", { name: "The Prismatic Piper" }));
      await waitFor(() => expect(
        commanderPanelScope().getAllByRole("button", { name: "Remove" }),
      ).toHaveLength(2));
      await waitFor(() => expect(compatibilityHarness.evaluate).toHaveBeenLastCalledWith(
        expect.objectContaining({
          commander: ["The Prismatic Piper", "The Prismatic Piper"],
        }),
        { selectedFormat: "CommanderDraft", draftSetCodes: ["CMM"] },
      ));
      await act(async () => {
        compatibilityResolvers[compatibilityResolvers.length - 1](compatibleResult());
      });
      const submit = screen.getByRole("button", { name: "Submit Deck" });
      expect(submit).toBeDisabled();
      fireEvent.click(submit);
      expect(submitSpy).not.toHaveBeenCalled();
    },
  );

  it("prunes duplicate designations to the currently backed copy count", async () => {
    offerCandidates("The Prismatic Piper");
    enginePartnerCandidates.mockResolvedValue(["The Prismatic Piper"]);
    const view = { ...COMMANDER_VIEW, pool: [PRISMATIC_PIPER, SECOND_PRISMATIC_PIPER] };

    function BackingHarness() {
      const [twoCopies, setTwoCopies] = useState(true);
      const workspace = {
        schemaVersion: 1 as const,
        placements: {
          "cmd-4": { zone: "deck" as const, row: 0 as const, column: 0, order: 0 },
          "cmd-5": { zone: (twoCopies ? "deck" : "sideboard") as "deck" | "sideboard", row: 0 as const, column: 0, order: 1 },
        },
        virtualBasics: [],
      };
      return (
        <>
          <button onClick={() => setTwoCopies(false)}>Reduce backing</button>
          <LimitedDeckBuilder
            local={{
              view,
              workspace,
              preferences: createDefaultDraftWorkspacePreferences(),
              interactionLocked: false,
              capabilities: { kind: "editable-pool", suggestions: false },
              onWorkspaceChange: () => {},
              onPreferencesChange: () => {},
              onSubmitDeck: () => {},
              onWorkspaceTransaction: acceptTransaction,
              onAddBasicLand: () => {},
              onRemoveBasicLand: () => {},
            }}
            responsiveLayout="desktop"
          />
        </>
      );
    }

    render(<BackingHarness />);
    fireEvent.click(await commanderPanelScope().findByRole("button", { name: "The Prismatic Piper" }));
    fireEvent.click(await commanderPanelScope().findByRole("button", { name: "The Prismatic Piper" }));
    await waitFor(() => expect(commanderPanelScope().getAllByRole("button", { name: "Remove" })).toHaveLength(2));
    fireEvent.click(screen.getByRole("button", { name: "Reduce backing" }));
    await waitFor(() => expect(commanderPanelScope().getAllByRole("button", { name: "Remove" })).toHaveLength(1));
  });

  it("does not let one copy back two designations", async () => {
    offerCandidates("The Prismatic Piper");
    enginePartnerCandidates.mockResolvedValue(["The Prismatic Piper"]);
    render(
      <LimitedDeckBuilder
        local={{
          view: { ...COMMANDER_VIEW, min_deck_size: 1, pool: [PRISMATIC_PIPER] },
          workspace: {
            schemaVersion: 1,
            placements: { "cmd-4": { zone: "deck", row: 0, column: 0, order: 0 } },
            virtualBasics: [],
          },
          preferences: createDefaultDraftWorkspacePreferences(),
          interactionLocked: false,
          capabilities: { kind: "editable-pool", suggestions: false },
          onWorkspaceChange: () => {},
          onPreferencesChange: () => {},
          onSubmitDeck: () => {},
          onWorkspaceTransaction: acceptTransaction,
          onAddBasicLand: () => {},
          onRemoveBasicLand: () => {},
        }}
        responsiveLayout="desktop"
      />,
    );

    fireEvent.click(await commanderPanelScope().findByRole("button", { name: "The Prismatic Piper" }));
    await waitFor(() => expect(commanderPanelScope().getAllByRole("button", { name: "Remove" })).toHaveLength(1));
    expect(commanderPanelScope().queryByRole("button", { name: "The Prismatic Piper" })).not.toBeInTheDocument();
    expect(enginePartnerCandidates).not.toHaveBeenCalled();
  });

  it("shows the commander requirement on phone when deck size is satisfied", async () => {
    offerCandidates("The Prismatic Piper");
    render(
      <LimitedDeckBuilder
        local={{
          view: { ...COMMANDER_VIEW, min_deck_size: 1, pool: [PRISMATIC_PIPER] },
          workspace: {
            schemaVersion: 1,
            placements: { "cmd-4": { zone: "deck", row: 0, column: 0, order: 0 } },
            virtualBasics: [],
          },
          preferences: createDefaultDraftWorkspacePreferences(),
          interactionLocked: false,
          capabilities: { kind: "editable-pool", suggestions: false },
          onWorkspaceChange: () => {},
          onPreferencesChange: () => {},
          onSubmitDeck: () => {},
          onWorkspaceTransaction: acceptTransaction,
          onAddBasicLand: () => {},
          onRemoveBasicLand: () => {},
        }}
        responsiveLayout="phone-portrait"
      />,
    );

    const status = document.querySelector<HTMLElement>("[data-mobile-deck-remaining]")!;
    expect(status).toHaveTextContent("Designate a commander from your pool to submit.");
    expect(status).not.toHaveTextContent("0 more needed");
  });

  it("counts only removable virtual copies in engine-granted filler controls", () => {
    const onAddBasicLand = vi.fn();
    const onRemoveBasicLand = vi.fn();
    const makeController = (includeVirtual: boolean) => ({
      view: {
        ...COMMANDER_VIEW,
        min_deck_size: 2,
        pool: [PRISMATIC_PIPER],
        grantable_commander_fillers: [
          { card_name: "The Prismatic Piper", max_copies: 2 },
        ],
      },
      workspace: {
        schemaVersion: 1 as const,
        placements: {
          "cmd-4": { zone: "deck" as const, row: 0 as const, column: 0, order: 0 },
          ...(includeVirtual
            ? { "piper-virtual-1": { zone: "deck" as const, row: 0 as const, column: 0, order: 1 } }
            : {}),
        },
        virtualBasics: includeVirtual
          ? [{ instanceId: "piper-virtual-1", name: "The Prismatic Piper" }]
          : [],
      },
      preferences: createDefaultDraftWorkspacePreferences(),
      interactionLocked: false,
      capabilities: { kind: "editable-pool" as const, suggestions: false },
      onWorkspaceChange: () => {},
      onPreferencesChange: () => {},
      onSubmitDeck: () => {},
      onWorkspaceTransaction: acceptTransaction,
      onAddBasicLand,
      onRemoveBasicLand,
    });
    const rendered = render(
      <LimitedDeckBuilder
        local={makeController(true)}
        responsiveLayout="desktop"
      />,
    );

    expect(screen.getByText(
      "Your pool also includes up to 2 × The Prismatic Piper, usable only as your commander.",
    )).toBeInTheDocument();
    const add = screen.getByRole("button", { name: "Add The Prismatic Piper" });
    const remove = screen.getByRole("button", { name: "Remove The Prismatic Piper" });
    expect(within(remove.parentElement!).getByText("1")).toBeInTheDocument();
    expect(remove).not.toBeDisabled();
    fireEvent.click(add);
    fireEvent.click(remove);
    expect(onAddBasicLand).toHaveBeenCalledWith("The Prismatic Piper");
    expect(onRemoveBasicLand).toHaveBeenCalledWith("The Prismatic Piper");

    rendered.rerender(
      <LimitedDeckBuilder local={makeController(false)} responsiveLayout="desktop" />,
    );
    const draftedOnlyRemove = screen.getByRole("button", { name: "Remove The Prismatic Piper" });
    expect(within(draftedOnlyRemove.parentElement!).getByText("0")).toBeInTheDocument();
    expect(draftedOnlyRemove).toBeDisabled();
    fireEvent.click(draftedOnlyRemove);
    expect(onRemoveBasicLand).toHaveBeenCalledTimes(1);
  });

  /**
   * V13 — one deck card, one candidate, when two disjoint SOURCES name it.
   *
   * The phase's headline case: the CR 903.13e grant offers *The Prismatic
   * Piper* as an addable row while the player also drafted a copy into the main
   * deck. The designation candidates are drawn from `deckGroups` (pool → main
   * deck) and from the addable rows, which cannot overlap as sources but can
   * collide by NAME. Unmerged, the same candidate renders twice under one React
   * key, and the prune effect's name-keyed Map sees only the last of the two.
   *
   * Reach-guard, positive and in the same render: a zero would THROW at
   * `getAllByRole` rather than pass, and the single-source commander beside it
   * is still offered exactly once — so this cannot go green on a panel that
   * stopped offering candidates.
   */
  it("offers one candidate for a name the deck and the granted filler both hold", async () => {
    offerCandidates("Vehicle Commander", "The Prismatic Piper");

    render(
      <LimitedDeckBuilder
        view={{
          ...COMMANDER_VIEW,
          grantable_commander_fillers: [{ card_name: "The Prismatic Piper", max_copies: 1 }],
        }}
        mainDeck={["Vehicle Commander", "The Prismatic Piper"]}
        // The granted copy, taken: the same name from the OTHER source.
        landCounts={{ "The Prismatic Piper": 1 }}
        onAddToDeck={() => {}}
        onRemoveFromDeck={() => {}}
        onSetLandCount={() => {}}
        onSubmitDeck={() => {}}
        showSuggestions={false}
      />,
    );

    await waitFor(() =>
      expect(
        candidateScope().getAllByRole("button", { name: "The Prismatic Piper" }),
      ).toHaveLength(1),
    );
    expect(
      candidateScope().getAllByRole("button", { name: "Vehicle Commander" }),
    ).toHaveLength(1);

    // The merge must SUM across the two sources, not merely dedupe across them,
    // and that is a separate property from the one above -- measured, not
    // asserted: making the land loop overwrite (`byName.set(name, count)`)
    // instead of add reds THIS line alone, with the two candidate assertions
    // above still green and the other 26 rows in this file untouched. No other
    // test here fixes a name held by BOTH sources, so nothing else can see it.
    //
    // What it protects is `in_deck` -- the quantity draft-core's
    // `validate_limited_deck` step 5 compares `designated` against. A merge
    // that dedupes without summing halves it for every collided name and
    // submits a deck the engine reads as short of copies. The panel renders
    // that sum directly (`commanders-inside`, so no designation is added on
    // top): a faithful merge reads 3 -- two main-deck cards plus the one
    // granted copy of a name the deck already holds -- and a non-summing one
    // reads 2.
    expect(screen.getByText("3/60 cards")).toBeInTheDocument();
  });
});

describe("Limited companion support", () => {
  const lurrusPoolCard = {
    instance_id: "lurrus-1",
    name: "Lurrus of the Dream-Den",
    set_code: "iko",
    collector_number: "226",
    rarity: "rare",
    colors: ["W", "B"],
    cmc: 3,
    type_line: "Legendary Creature — Cat Nightmare",
  };

  const poolWithLurrus = [
    ...TEST_VIEW.pool,
    lurrusPoolCard,
  ];

  it("does not render companion slot when no companion cards are in pool", async () => {
    engineIsCardCompanion.mockResolvedValue(false);
    render(
      <LimitedDeckBuilder
        view={TEST_VIEW}
        mainDeck={["Wind Drake"]}
        landCounts={{ Plains: 39 }}
        onAddToDeck={() => {}}
        onRemoveFromDeck={() => {}}
        onSetLandCount={() => {}}
        onSubmitDeck={() => {}}
      />,
    );

    // Reach guard: the engine lookup ran, so the absence below is its answer
    // rather than a render before the candidates resolved.
    await waitFor(() => {
      expect(engineIsCardCompanion).toHaveBeenCalled();
    });
    await waitFor(() => {
      expect(screen.queryByText(/companion/i)).not.toBeInTheDocument();
    });
  });

  it("renders companion slot and candidate when companion card is in pool", async () => {
    engineIsCardCompanion.mockImplementation(async (name) => name === "Lurrus of the Dream-Den");
    render(
      <LimitedDeckBuilder
        view={{ ...TEST_VIEW, pool: poolWithLurrus }}
        mainDeck={["Wind Drake"]}
        landCounts={{ Plains: 39 }}
        onAddToDeck={() => {}}
        onRemoveFromDeck={() => {}}
        onSetLandCount={() => {}}
        onSubmitDeck={() => {}}
      />,
    );

    await waitFor(() => {
      expect(screen.getByText("Companion")).toBeInTheDocument();
    });
    const section = screen.getByText("Companion").closest("section")!;
    expect(within(section).getByRole("button", { name: "Lurrus of the Dream-Den" })).toBeInTheDocument();
  });

  it("designates companion, displays requirement met badge when engine evaluates compatible, and passes companion to submitDeck", async () => {
    engineIsCardCompanion.mockImplementation(async (name) => name === "Lurrus of the Dream-Den");
    compatibilityHarness.evaluate.mockResolvedValue(compatibleResult());
    const onSubmitDeck = vi.fn();

    render(
      <LimitedDeckBuilder
        view={{ ...TEST_VIEW, pool: poolWithLurrus }}
        mainDeck={["Wind Drake"]}
        landCounts={{ Plains: 39 }}
        onAddToDeck={() => {}}
        onRemoveFromDeck={() => {}}
        onSetLandCount={() => {}}
        onSubmitDeck={onSubmitDeck}
      />,
    );

    await waitFor(() => {
      expect(screen.getByText("Companion")).toBeInTheDocument();
    });

    const section = screen.getByText("Companion").closest("section")!;
    fireEvent.click(within(section).getByRole("button", { name: "Lurrus of the Dream-Den" }));

    await waitFor(() => {
      expect(screen.getByText("Companion requirement met")).toBeInTheDocument();
    });

    const submitBtn = screen.getByRole("button", { name: /submit deck/i });
    expect(submitBtn).toBeEnabled();
    fireEvent.click(submitBtn);

    expect(onSubmitDeck).toHaveBeenCalledWith([], "Lurrus of the Dream-Den");
  });

  it("displays requirement not met badge and validation reasons when companion condition is violated", async () => {
    engineIsCardCompanion.mockImplementation(async (name) => name === "Lurrus of the Dream-Den");
    compatibilityHarness.evaluate.mockResolvedValue({
      ...compatibleResult(),
      selected_format_compatible: false,
      selected_format_reasons: [
        "Lurrus of the Dream-Den: each permanent card in your starting deck must have mana value 2 or less",
      ],
    });

    render(
      <LimitedDeckBuilder
        view={{ ...TEST_VIEW, pool: poolWithLurrus }}
        mainDeck={["Wind Drake"]}
        landCounts={{ Plains: 39 }}
        onAddToDeck={() => {}}
        onRemoveFromDeck={() => {}}
        onSetLandCount={() => {}}
        onSubmitDeck={() => {}}
      />,
    );

    await waitFor(() => {
      expect(screen.getByText("Companion")).toBeInTheDocument();
    });

    const section = screen.getByText("Companion").closest("section")!;
    fireEvent.click(within(section).getByRole("button", { name: "Lurrus of the Dream-Den" }));

    await waitFor(() => {
      expect(screen.getByText("Companion requirement not met")).toBeInTheDocument();
    });
    expect(
      within(section).getByText(
        "Lurrus of the Dream-Den: each permanent card in your starting deck must have mana value 2 or less",
      ),
    ).toBeInTheDocument();

    const submitBtn = screen.getByRole("button", { name: /submit deck/i });
    expect(submitBtn).toBeDisabled();
  });

  it("removes companion when remove button is clicked", async () => {
    engineIsCardCompanion.mockImplementation(async (name) => name === "Lurrus of the Dream-Den");
    compatibilityHarness.evaluate.mockResolvedValue(compatibleResult());
    const onSubmitDeck = vi.fn();

    render(
      <LimitedDeckBuilder
        view={{ ...TEST_VIEW, pool: poolWithLurrus }}
        mainDeck={["Wind Drake"]}
        landCounts={{ Plains: 39 }}
        onAddToDeck={() => {}}
        onRemoveFromDeck={() => {}}
        onSetLandCount={() => {}}
        onSubmitDeck={onSubmitDeck}
      />,
    );

    await waitFor(() => {
      expect(screen.getByText("Companion")).toBeInTheDocument();
    });

    const section = screen.getByText("Companion").closest("section")!;
    fireEvent.click(within(section).getByRole("button", { name: "Lurrus of the Dream-Den" }));

    await waitFor(() => {
      expect(screen.getByText("Companion requirement met")).toBeInTheDocument();
    });

    const removeBtn = within(section).getByRole("button", { name: "Remove companion" });
    fireEvent.click(removeBtn);

    await waitFor(() => {
      expect(within(section).getByRole("button", { name: "Lurrus of the Dream-Den" })).toBeInTheDocument();
    });

    const submitBtn = screen.getByRole("button", { name: /submit deck/i });
    fireEvent.click(submitBtn);
    expect(onSubmitDeck).toHaveBeenCalledWith([]);
  });

  it("workspace mode: designating the only copy moves it from the deck to the sideboard", async () => {
    engineIsCardCompanion.mockImplementation(async (name) => name === "Lurrus of the Dream-Den");
    compatibilityHarness.evaluate.mockResolvedValue(compatibleResult());
    const onWorkspaceChange = vi.fn();
    const onSubmitDeck = vi.fn();

    const initialWorkspace: DraftWorkspaceState = {
      schemaVersion: 1,
      placements: {
        "lurrus-1": { zone: "deck", row: 0, column: 0, order: 0 },
      },
      virtualBasics: Array.from({ length: 39 }, (_, i) => ({
        instanceId: `plains-virtual-${i}`,
        name: "Plains",
      })),
    };
    for (let i = 0; i < 39; i++) {
      initialWorkspace.placements[`plains-virtual-${i}`] = { zone: "deck", row: 0, column: 0, order: i + 1 };
    }

    render(
      <LimitedDeckBuilder
        local={{
          view: { ...TEST_VIEW, pool: poolWithLurrus },
          workspace: initialWorkspace,
          preferences: createDefaultDraftWorkspacePreferences(),
          interactionLocked: false,
          capabilities: { kind: "editable-pool", suggestions: false },
          onWorkspaceChange,
          onPreferencesChange: () => {},
          onSubmitDeck,
          onWorkspaceTransaction: acceptTransaction,
          onAddBasicLand: () => {},
          onRemoveBasicLand: () => {},
        }}
        responsiveLayout="desktop"
        showSuggestions={false}
      />,
    );

    await waitFor(() => {
      expect(screen.getByText("Companion")).toBeInTheDocument();
    });

    const section = screen.getByText("Companion").closest("section")!;
    fireEvent.click(within(section).getByRole("button", { name: "Lurrus of the Dream-Den" }));

    expect(onWorkspaceChange).toHaveBeenCalledWith(
      expect.objectContaining({
        placements: expect.objectContaining({
          "lurrus-1": expect.objectContaining({ zone: "sideboard" }),
        }),
      }),
    );
  });

  it("workspace mode: designates a sideboard companion and preserves it through export and submission", async () => {
    engineIsCardCompanion.mockImplementation(async (name) => name === "Lurrus of the Dream-Den");
    compatibilityHarness.evaluate.mockResolvedValue(compatibleResult());
    const onWorkspaceChange = vi.fn();
    const onSubmitDeck = vi.fn();
    const secondLurrus = { ...lurrusPoolCard, instance_id: "lurrus-2" };

    const workspace: DraftWorkspaceState = {
      schemaVersion: 1,
      placements: {
        "lurrus-1": { zone: "sideboard", row: 0, column: 0, order: 0 },
        "lurrus-2": { zone: "deck", row: 0, column: 0, order: 0 },
      },
      virtualBasics: Array.from({ length: 39 }, (_, i) => ({
        instanceId: `plains-virtual-${i}`,
        name: "Plains",
      })),
    };
    for (let i = 0; i < 39; i++) {
      workspace.placements[`plains-virtual-${i}`] = { zone: "deck", row: 0, column: 0, order: i + 1 };
    }

    render(
      <LimitedDeckBuilder
        local={{
          view: { ...TEST_VIEW, pool: [...poolWithLurrus, secondLurrus] },
          workspace,
          preferences: createDefaultDraftWorkspacePreferences(),
          interactionLocked: false,
          capabilities: { kind: "editable-pool", suggestions: false },
          onWorkspaceChange,
          onPreferencesChange: () => {},
          onSubmitDeck,
          onWorkspaceTransaction: acceptTransaction,
          onAddBasicLand: () => {},
          onRemoveBasicLand: () => {},
        }}
        responsiveLayout="desktop"
        showSuggestions={false}
      />,
    );

    await waitFor(() => {
      expect(screen.getByText("Companion")).toBeInTheDocument();
    });
    const section = screen.getByText("Companion").closest("section")!;
    fireEvent.click(within(section).getByRole("button", { name: "Lurrus of the Dream-Den" }));

    await waitFor(() => {
      expect(screen.getByText("Companion requirement met")).toBeInTheDocument();
    });
    // The deck copy stays in the deck: no workspace update moves it.
    for (const [next] of onWorkspaceChange.mock.calls as [DraftWorkspaceState][]) {
      expect(next.placements["lurrus-2"]?.zone).toBe("deck");
    }

    const submitBtn = screen.getByRole("button", { name: /submit deck/i });
    expect(submitBtn).toBeEnabled();
    fireEvent.click(submitBtn);
    await waitFor(() => {
      expect(onSubmitDeck).toHaveBeenCalledWith([], "Lurrus of the Dream-Den");
    });

    fireEvent.click(screen.getByRole("button", { name: "Export deck" }));
    const dialog = await screen.findByRole("dialog", { name: "Export Deck" });
    const text = within(dialog).getByRole<HTMLTextAreaElement>("textbox").value;
    expect(text).toContain("[Companion]\n1 Lurrus of the Dream-Den\n");
    expect(text).toMatch(/\[Sideboard\]\n(?:1 [^\n[]+\n)*1 Lurrus of the Dream-Den\n/);
  });

  describe("workspace mode: designation backing, Cube minimum and resubmission", () => {
    function lurrusWorkspace(lurrusZone: "deck" | "sideboard"): DraftWorkspaceState {
      const deckBasics = lurrusZone === "deck" ? 39 : 40;
      const workspace: DraftWorkspaceState = {
        schemaVersion: 1,
        placements: { "lurrus-1": { zone: lurrusZone, row: 0, column: 0, order: 0 } },
        virtualBasics: Array.from({ length: deckBasics }, (_, i) => ({
          instanceId: `plains-virtual-${i}`,
          name: "Plains",
        })),
      };
      for (let i = 0; i < deckBasics; i++) {
        workspace.placements[`plains-virtual-${i}`] = { zone: "deck", row: 0, column: 0, order: i + 1 };
      }
      return workspace;
    }

    function workspaceBuilder(
      workspace: DraftWorkspaceState,
      overrides: {
        onSubmitDeck?: (commanders?: string[], companion?: string | null) => void;
        initialCompanion?: string | null;
        minDeckSize?: number;
      } = {},
    ) {
      return (
        <LimitedDeckBuilder
          local={{
            view: { ...TEST_VIEW, pool: poolWithLurrus, min_deck_size: overrides.minDeckSize ?? 40 },
            workspace,
            preferences: createDefaultDraftWorkspacePreferences(),
            interactionLocked: false,
            capabilities: { kind: "editable-pool", suggestions: false },
            onWorkspaceChange: () => {},
            onPreferencesChange: () => {},
            onSubmitDeck: overrides.onSubmitDeck ?? (() => {}),
            initialCompanion: overrides.initialCompanion,
            onWorkspaceTransaction: acceptTransaction,
            onAddBasicLand: () => {},
            onRemoveBasicLand: () => {},
          }}
          responsiveLayout="desktop"
          showSuggestions={false}
        />
      );
    }

    async function exportedText(): Promise<string> {
      fireEvent.click(screen.getByRole("button", { name: "Export deck" }));
      const dialog = await screen.findByRole("dialog", { name: "Export Deck" });
      return within(dialog).getByRole<HTMLTextAreaElement>("textbox").value;
    }

    it("hands the session's minimum deck size to the engine's compatibility check", async () => {
      engineIsCardCompanion.mockImplementation(async (name) => name === "Lurrus of the Dream-Den");
      compatibilityHarness.evaluate.mockClear();
      compatibilityHarness.evaluate.mockResolvedValue(compatibleResult());

      render(workspaceBuilder(lurrusWorkspace("sideboard"), { minDeckSize: 50 }));
      await waitFor(() => expect(screen.getByText("Companion")).toBeInTheDocument());
      fireEvent.click(
        within(screen.getByText("Companion").closest("section")!)
          .getByRole("button", { name: "Lurrus of the Dream-Den" }),
      );

      await waitFor(() => {
        expect(compatibilityHarness.evaluate).toHaveBeenCalledWith(
          expect.objectContaining({ companion: "Lurrus of the Dream-Den" }),
          expect.objectContaining({ selectedFormat: "Limited", minDeckSize: 50 }),
        );
      });
    });

    it.each(["desktop", "phone-portrait"] as const)(
      "offers no companion designation in the fixed-pool %s editor, whose submission cannot carry one",
      async (responsiveLayout) => {
        engineIsCardCompanion.mockImplementation(async (name) => name === "Lurrus of the Dream-Den");
        compatibilityHarness.evaluate.mockResolvedValue(compatibleResult());
        engineIsCardCompanion.mockClear();

        render(
          <LimitedDeckBuilder
            local={{
              view: { ...TEST_VIEW, pool: poolWithLurrus },
              workspace: lurrusWorkspace("sideboard"),
              preferences: createDefaultDraftWorkspacePreferences(),
              interactionLocked: false,
              capabilities: { kind: "fixed-pool" },
              onWorkspaceChange: () => {},
              onPreferencesChange: () => {},
              onSubmitDeck: () => {},
              // An earlier accepted designation must not surface a control either.
              initialCompanion: "Lurrus of the Dream-Den",
            }}
            responsiveLayout={responsiveLayout}
            showSuggestions={false}
          />,
        );

        // Reach guard: the engine resolved Lurrus as a companion candidate, so the
        // absence below is the editor's decision rather than an unresolved lookup.
        await waitFor(() => expect(engineIsCardCompanion).toHaveBeenCalled());
        await waitFor(() => {
          expect(screen.queryByText("Companion")).not.toBeInTheDocument();
        });
        expect(screen.queryByRole("button", { name: "Lurrus of the Dream-Den" })).not.toBeInTheDocument();
        expect(screen.queryByRole("button", { name: "Remove companion" })).not.toBeInTheDocument();
        expect(screen.queryByText("Companion requirement met")).not.toBeInTheDocument();
      },
    );

    it("exports the companion while a drafted copy sits outside the deck", async () => {
      engineIsCardCompanion.mockImplementation(async (name) => name === "Lurrus of the Dream-Den");
      compatibilityHarness.evaluate.mockResolvedValue(compatibleResult());

      render(workspaceBuilder(lurrusWorkspace("sideboard"), {
        initialCompanion: "Lurrus of the Dream-Den",
      }));
      await waitFor(() => expect(screen.getByText("Companion requirement met")).toBeInTheDocument());

      const text = await exportedText();
      expect(text).toContain("[Companion]\n1 Lurrus of the Dream-Den\n");
      expect(text).toMatch(/\[Sideboard\]\n(?:1 [^\n[]+\n)*1 Lurrus of the Dream-Den\n/);
    });

    it("never exports or submits a companion once its only copy is moved back into the deck", async () => {
      engineIsCardCompanion.mockImplementation(async (name) => name === "Lurrus of the Dream-Den");
      compatibilityHarness.evaluate.mockResolvedValue(compatibleResult());
      const onSubmitDeck = vi.fn();

      const { rerender } = render(workspaceBuilder(lurrusWorkspace("sideboard"), { onSubmitDeck }));
      await waitFor(() => expect(screen.getByText("Companion")).toBeInTheDocument());
      fireEvent.click(
        within(screen.getByText("Companion").closest("section")!)
          .getByRole("button", { name: "Lurrus of the Dream-Den" }),
      );
      await waitFor(() => expect(screen.getByText("Companion requirement met")).toBeInTheDocument());

      // The player drags the only drafted copy back into the main deck.
      rerender(workspaceBuilder(lurrusWorkspace("deck"), { onSubmitDeck }));
      await waitFor(() => {
        expect(screen.queryByText("Companion requirement met")).not.toBeInTheDocument();
      });

      const text = await exportedText();
      expect(text).not.toContain("[Companion]");
      expect(text.match(/Lurrus of the Dream-Den/g)).toHaveLength(1);

      fireEvent.keyDown(document.body, { key: "Escape" });
      fireEvent.click(screen.getByRole("button", { name: /submit deck/i }));
      await waitFor(() => expect(onSubmitDeck).toHaveBeenCalledWith([]));
    });

    // The accepted designation can be restored from the host's authoritative
    // view after the editor has mounted (a rejoin completes its handshake late).
    it("adopts an accepted companion that arrives after the editor mounted", async () => {
      engineIsCardCompanion.mockImplementation(async (name) => name === "Lurrus of the Dream-Den");
      compatibilityHarness.evaluate.mockResolvedValue(compatibleResult());
      const onSubmitDeck = vi.fn();

      const { rerender } = render(workspaceBuilder(lurrusWorkspace("sideboard"), { onSubmitDeck }));
      await waitFor(() => expect(screen.getByText("Companion")).toBeInTheDocument());
      expect(screen.queryByText("Companion requirement met")).not.toBeInTheDocument();

      rerender(workspaceBuilder(lurrusWorkspace("sideboard"), {
        onSubmitDeck,
        initialCompanion: "Lurrus of the Dream-Den",
      }));
      await waitFor(() => expect(screen.getByText("Companion requirement met")).toBeInTheDocument());
      fireEvent.click(screen.getByRole("button", { name: /submit deck/i }));
      await waitFor(() => {
        expect(onSubmitDeck).toHaveBeenLastCalledWith([], "Lurrus of the Dream-Den");
      });
    });

    it("never overwrites an unsaved local companion edit with a late restore", async () => {
      engineIsCardCompanion.mockImplementation(async (name) => name === "Lurrus of the Dream-Den");
      compatibilityHarness.evaluate.mockResolvedValue(compatibleResult());
      const onSubmitDeck = vi.fn();

      const { rerender } = render(workspaceBuilder(lurrusWorkspace("sideboard"), { onSubmitDeck }));
      await waitFor(() => expect(screen.getByText("Companion")).toBeInTheDocument());
      // The player designates, then explicitly removes, before the rejoin
      // restore lands: the empty choice is an unsaved local edit.
      fireEvent.click(
        within(screen.getByText("Companion").closest("section")!)
          .getByRole("button", { name: "Lurrus of the Dream-Den" }),
      );
      await waitFor(() => expect(screen.getByText("Companion requirement met")).toBeInTheDocument());
      fireEvent.click(
        within(screen.getByText("Companion").closest("section")!)
          .getByRole("button", { name: "Remove companion" }),
      );
      await waitFor(() => {
        expect(screen.queryByText("Companion requirement met")).not.toBeInTheDocument();
      });

      // The host's previously accepted designation arrives late.
      rerender(workspaceBuilder(lurrusWorkspace("sideboard"), {
        onSubmitDeck,
        initialCompanion: "Lurrus of the Dream-Den",
      }));
      await waitFor(() => expect(screen.getByRole("button", { name: /submit deck/i })).toBeEnabled());
      fireEvent.click(screen.getByRole("button", { name: /submit deck/i }));
      await waitFor(() => expect(onSubmitDeck).toHaveBeenLastCalledWith([]));
    });

    it("resubmits an unchanged companion, and only the remove control clears it", async () => {
      engineIsCardCompanion.mockImplementation(async (name) => name === "Lurrus of the Dream-Den");
      compatibilityHarness.evaluate.mockResolvedValue(compatibleResult());
      const onSubmitDeck = vi.fn();

      render(workspaceBuilder(lurrusWorkspace("sideboard"), {
        onSubmitDeck,
        initialCompanion: "Lurrus of the Dream-Den",
      }));
      await waitFor(() => expect(screen.getByText("Companion requirement met")).toBeInTheDocument());

      // Reopened from the submitted deck: submitting again keeps the designation.
      fireEvent.click(screen.getByRole("button", { name: /submit deck/i }));
      await waitFor(() => {
        expect(onSubmitDeck).toHaveBeenLastCalledWith([], "Lurrus of the Dream-Den");
      });

      const section = screen.getByText("Companion").closest("section")!;
      fireEvent.click(within(section).getByRole("button", { name: "Remove companion" }));
      await waitFor(() => {
        expect(screen.queryByText("Companion requirement met")).not.toBeInTheDocument();
      });
      fireEvent.click(screen.getByRole("button", { name: /submit deck/i }));
      await waitFor(() => expect(onSubmitDeck).toHaveBeenLastCalledWith([]));
    });
  });
});

describe("Pool-first phone deckbuilding", () => {
  function PhoneBuilder({ view, initial = createDraftWorkspaceState(), add = () => {}, publish }: {
    view: BuilderView;
    initial?: DraftWorkspaceState;
    add?: (name: string) => void;
    publish?: (next: DraftWorkspaceState) => boolean | void;
  }) {
    const [workspace, setWorkspace] = useState(() => reconcileWorkspaceState(initial, view.pool));
    const [preferences, setPreferences] = useState(createDefaultDraftWorkspacePreferences);
    return <LiveLimitedDeckBuilder responsiveLayout="phone-portrait" local={{
      view, workspace, preferences, interactionLocked: false,
      onWorkspaceChange: (next) => {
        if (publish?.(next) === false) return false;
        setWorkspace(next);
        return true;
      },
      onPreferencesChange: setPreferences, onSubmitDeck: () => {},
      onWorkspaceTransaction: (next) => {
        if (publish?.(next) === false) return null;
        const installed = reconcileWorkspaceState(next, view.pool);
        setWorkspace(installed);
        return installed;
      },
      onAddBasicLand: (name) => {
        add(name);
        setWorkspace((current) => addWorkspaceAddition(current, view, name) ?? current);
      },
      onRemoveBasicLand: (name) => setWorkspace((current) => {
        const copy = current.virtualBasics.find((card) => card.name === name);
        return copy ? removeVirtualBasic(current, copy.instanceId) : current;
      }),
    }} />;
  }

  it("adds exact names absent from Deck through the land picker, including Wastes", async () => {
    const add = vi.fn();
    render(<PhoneBuilder view={{ ...TEST_VIEW, addable_cards: ["Plains", "Wastes", "Snow-Covered Island"] }} add={add} />);
    await settleWorkspaceAnalysis();
    expect(screen.getByRole("tab", { name: "Pool (1)" })).toHaveAttribute("aria-selected", "true");
    fireEvent.click(screen.getByRole("button", { name: "Add Lands" }));
    const picker = within(screen.getByRole("dialog", { name: "Add Lands" }));
    fireEvent.click(picker.getByRole("button", { name: "Add Wastes" }));
    expect(add).toHaveBeenCalledExactlyOnceWith("Wastes");
    fireEvent.click(picker.getByRole("button", { name: "Done" }));
    await settleWorkspaceAnalysis();
    // Review F6: the Deck tab counts its basics, and a basic-only Deck is not
    // empty: its land rows show the Wastes.
    fireEvent.click(screen.getByRole("tab", { name: "Deck (1)" }));
    expect(screen.getByText("Basic lands (1)")).toBeVisible();
    expect(screen.getByText("Wastes")).toBeVisible();
    expect(screen.queryByText("No cards in this view")).toBeNull();
    // Removing the basic moves the count back and empties the Deck.
    fireEvent.click(within(document.querySelector<HTMLElement>('[data-land-row="Wastes"]')!)
      .getByRole("button", { name: "Remove Wastes" }));
    await settleWorkspaceAnalysis();
    expect(screen.getByRole("tab", { name: "Deck (0)" })).toHaveAttribute("aria-selected", "true");
    expect(screen.getByText("No cards in this view")).toBeVisible();
  });

  it("shows the compact curve above the sticky Deck status on Pool and Deck", async () => {
    const { container } = render(<PhoneBuilder view={TEST_VIEW} />);
    await settleWorkspaceAnalysis();
    const dock = container.querySelector("[data-mobile-builder-submit-dock]")!;
    for (const tab of ["Pool (1)", "Deck (0)"]) {
      const button = screen.getByRole("tab", { name: tab });
      fireEvent.click(button);
      expect(button).toHaveAttribute("aria-selected", "true");
      const curves = container.querySelectorAll("[data-mana-curve]");
      expect(curves).toHaveLength(1);
      expect(curves[0]).toBeVisible();
      expect(curves[0]).toHaveAttribute("data-mana-curve-presentation", "compact");
      expect(curves[0].compareDocumentPosition(dock) & Node.DOCUMENT_POSITION_FOLLOWING).toBeTruthy();
    }
  });

  it("only offers admitted basics in a CustomOnly pool", async () => {
    const add = vi.fn();
    const view = { ...TEST_VIEW, draft_set_codes: ["custom-cube"], addable_cards: ["Plains"] } satisfies BuilderView;
    render(<PhoneBuilder view={view} add={add} />);
    await settleWorkspaceAnalysis();
    fireEvent.click(screen.getByRole("button", { name: "Add Lands" }));
    const picker = within(screen.getByRole("dialog", { name: "Add Lands" }));
    expect(picker.queryByRole("button", { name: "Add Wastes" })).toBeNull();
    expect(picker.queryByRole("checkbox")).toBeNull();
    fireEvent.click(picker.getByRole("button", { name: "Add Plains" }));
    expect(add).toHaveBeenCalledExactlyOnceWith("Plains");
  });

  // R3 / A4: with a Deck card the engine cannot classify, the known total and
  // the unresolved identity are reported and every aggregate is withheld;
  // once the card resolves, its row counts.
  it("withholds the Deck statistics while a Deck card is unresolved, and counts it once resolved", async () => {
    forgetFakeWorkspaceCards("Mystery Card");
    const mystery = { ...TEST_VIEW.pool[0], instance_id: "mystery", name: "Mystery Card", type_line: "", cmc: 0 };
    const view = { ...TEST_VIEW, pool: [mystery], addable_cards: ["Island"] };
    const initial = addVirtualBasic({
      ...createDraftWorkspaceState(),
      placements: { mystery: { zone: "deck", row: 0, column: 0, order: 0 } },
    }, view.pool, { name: "Walking Corpse", instanceId: "corpse" });
    registerFakeWorkspaceCards({ "Walking Corpse": { core_types: ["Creature"], subtypes: ["Zombie"], mana_value: 2, pips: [0, 0, 1, 0, 0] } });
    const { container, rerender } = render(<PhoneBuilder view={view} initial={initial} />);
    await settleWorkspaceAnalysis();
    const dock = container.querySelector("[data-mobile-builder-submit-dock]")!;
    expect(dock).toHaveTextContent("Deck 2 / 40 cards");
    expect(dock.querySelector("[data-mobile-deck-breakdown]")).toBeNull();
    expect(container.querySelector("[data-mana-curve-unavailable]")).toHaveTextContent(
      "Deck statistics are unavailable right now",
    );
    expect(container.querySelectorAll("[role='meter']")).toHaveLength(0);
    expect(analysisRequests.at(-1)?.physical_deck.map(({ instance_id }) => instance_id)).toEqual(["mystery"]);
    const unresolved = await analyzeWorkspaceDeckFake(analysisRequests.at(-1)!);
    expect(unresolved.unresolved_ids).toEqual(["mystery"]);
    expect(unresolved.total).toBe(2);
    expect(unresolved.statistics).toBeNull();

    // The card data now knows it: the next reading counts the known Creature row.
    registerFakeWorkspaceCards({ "Mystery Card": { core_types: ["Creature"], mana_value: 3, pips: [1, 0, 0, 0, 0] } });
    const resolved = { ...mystery, type_line: "Creature", cmc: 3 };
    rerender(<PhoneBuilder view={{ ...view, pool: [resolved] }} initial={initial} />);
    await settleWorkspaceAnalysis();
    expect(dock.querySelector("[data-mobile-deck-breakdown]")).toHaveTextContent("2 spells + 0 lands");
    expect(container.querySelector("[data-mana-curve-meter='2']")).toHaveAttribute("aria-valuenow", "1");
    expect(container.querySelector("[data-mana-curve-meter='3']")).toHaveAttribute("aria-valuenow", "1");
  });

  it("counts exact basic names and spends the virtual snow copy before the physical one", async () => {
    const snow = { ...TEST_VIEW.pool[0], instance_id: "snow", name: "Snow-Covered Island", type_line: "Basic Snow Land — Island" };
    const wastes = { ...snow, instance_id: "wastes", name: "Wastes", type_line: "Basic Land" };
    const ruins = { ...snow, instance_id: "ruins", name: "Academy Ruins", type_line: "Legendary Land" };
    const view = {
      ...TEST_VIEW, pool: [snow, wastes, ruins], min_deck_size: 7,
      draft_set_codes: ["custom-cube"], addable_cards: ["Snow-Covered Island", "Island"],
    };
    let initial: DraftWorkspaceState = {
      ...createDraftWorkspaceState(),
      placements: {
        snow: { zone: "deck", row: 0, column: 0, order: 0 },
        wastes: { zone: "deck", row: 0, column: 0, order: 1 },
        ruins: { zone: "deck", row: 0, column: 0, order: 2 },
      },
    };
    initial = addVirtualBasic(initial, view.pool, { name: snow.name, instanceId: "virtual-snow" });
    initial = addVirtualBasic(initial, view.pool, { name: "Island", instanceId: "virtual-island" });
    const { container } = render(<PhoneBuilder view={view} initial={initial} />);
    await settleWorkspaceAnalysis();
    // Every Deck card counts: three drafted and two added.
    fireEvent.click(screen.getByRole("tab", { name: "Deck (5)" }));
    const dock = container.querySelector("[data-mobile-builder-submit-dock]")!;
    const landRow = (name: string) => within(container.querySelector<HTMLElement>(`[data-land-row="${name}"]`)!);
    expect(landRow("Wastes").getByRole("button", { name: "Add Wastes" })).toBeDisabled();
    expect(dock).toHaveTextContent("5 lands");
    expect(dock).toHaveTextContent("2 more needed");
    const increment = landRow("Island").getByRole("button", { name: "Add Island" });
    fireEvent.click(increment);
    await settleWorkspaceAnalysis();
    expect(landRow("Island").getByText("2")).toBeVisible();
    expect(screen.getByText("Basic lands (5)")).toBeVisible();
    expect(dock).toHaveTextContent("6 lands");
    expect(dock).toHaveTextContent("1 more needed");
    fireEvent.click(increment);
    await settleWorkspaceAnalysis();
    expect(dock).toHaveTextContent("ready to submit");
    expect(screen.getByRole("tab", { name: "Deck (7)" })).toBeVisible();

    const removeSnow = landRow(snow.name).getByRole("button", { name: `Remove ${snow.name}` });
    fireEvent.click(removeSnow);
    await settleWorkspaceAnalysis();
    expect(landRow(snow.name).getByText("1")).toBeVisible();
    expect(screen.getByRole("tab", { name: "Pool (0)" })).toBeVisible();
    expect(dock).toHaveTextContent("1 more needed");
    fireEvent.click(removeSnow);
    await settleWorkspaceAnalysis();
    expect(container.querySelector(`[data-land-row="${snow.name}"]`)).toBeNull();
    fireEvent.click(screen.getByRole("tab", { name: "Pool (1)" }));
    expect(container.querySelector('[data-instance-id="snow"]')).toBeVisible();
    expect(dock).toHaveTextContent("5 lands");
    expect(dock).toHaveTextContent("2 more needed");
  });

  it("keeps membership and withholds Undo when Clear is rejected", async () => {
    const initial: DraftWorkspaceState = {
      ...createDraftWorkspaceState(),
      placements: { "card-1": { zone: "deck", row: 0, column: 0, order: 0 } },
    };
    const publish = vi.fn(() => false);
    render(<PhoneBuilder view={TEST_VIEW} initial={initial} publish={publish} />);
    await settleWorkspaceAnalysis();
    fireEvent.click(screen.getByRole("button", { name: "Clear deck" }));
    expect(publish).toHaveBeenCalledOnce();
    expect(screen.getByRole("tab", { name: "Deck (1)" })).toBeVisible();
    expect(screen.queryByRole("button", { name: "Undo" })).toBeNull();
  });

  it.each([
    { name: "Academy Ruins", typeLine: "Legendary Land", grant: false },
    { name: "The Prismatic Piper", typeLine: "Legendary Creature — Shapeshifter", grant: true },
  ])("clears and undoes the exact physical and virtual $name copies", async ({ name, typeLine, grant }) => {
    const physical = { ...TEST_VIEW.pool[0], instance_id: "drafted", name, type_line: typeLine };
    const view: BuilderView = {
      ...TEST_VIEW,
      pool: [physical],
      ...(grant ? {
        kind: "CommanderDraft",
        commanders_required: 1,
        grantable_commander_fillers: [{ card_name: name, max_copies: 1 }],
      } : {}),
    };
    const initial = addVirtualBasic({
      ...createDraftWorkspaceState(),
      placements: { drafted: { zone: "deck", row: 0, column: 2, order: 0 } },
    }, view.pool, { name, instanceId: "virtual" });
    const publish = vi.fn();
    render(<PhoneBuilder view={view} initial={initial} publish={publish} />);
    await settleWorkspaceAnalysis();
    fireEvent.click(screen.getByRole("button", { name: "Clear deck" }));
    expect(publish).toHaveBeenCalledOnce();
    expect(publish.mock.calls[0][0].placements.drafted.zone).toBe("sideboard");
    expect(publish.mock.calls[0][0].placements).not.toHaveProperty("virtual");
    expect(publish.mock.calls[0][0].virtualBasics).toEqual([]);
    expect(screen.getByText(/returned 1 card to pool/i)).toBeVisible();
    fireEvent.click(screen.getByRole("button", { name: "Undo" }));
    expect(publish).toHaveBeenCalledTimes(2);
    expect(publish.mock.calls[1][0]).toEqual(initial);
    expect(screen.queryByRole("button", { name: "Undo" })).toBeNull();
  });

  it("retires the accepted Clear after a subsequent Pool move", async () => {
    const initial: DraftWorkspaceState = {
      ...createDraftWorkspaceState(),
      placements: { "card-1": { zone: "deck", row: 0, column: 0, order: 0 } },
    };
    const publish = vi.fn();
    render(<PhoneBuilder view={TEST_VIEW} initial={initial} publish={publish} />);
    await settleWorkspaceAnalysis();
    fireEvent.click(screen.getByRole("button", { name: "Clear deck" }));
    expect(screen.getByRole("button", { name: "Undo" })).toBeVisible();
    fireEvent.click(screen.getByRole("button", { name: "Move Wind Drake to Deck" }));
    expect(publish).toHaveBeenCalledTimes(2);
    expect(screen.queryByRole("button", { name: "Undo" })).toBeNull();
  });

});

// ── Review round: engine-owned analysis, picker, Undo and readiness ─────

type ReviewLayout = "desktop" | "phone-portrait" | "tablet-portrait";
interface ReviewInstall {
  workspace: DraftWorkspaceState;
  install: (next: DraftWorkspaceState) => DraftWorkspaceState;
}

/**
 * An editable store stand-in: it reconciles and installs what the builder
 * proposes (refusing a transaction when `transaction` says so), adds through
 * the engine's capacity like both stores do, and hands suggestion callbacks
 * the live workspace.
 */
function ReviewBuilder({
  view, initial, initialPreferences, layout = "desktop", transaction, suggestDeck, suggestLands, submit, added, refuse,
}: {
  view: BuilderView;
  initial: DraftWorkspaceState;
  layout?: ReviewLayout;
  initialPreferences?: ReturnType<typeof createDefaultDraftWorkspacePreferences>;
  transaction?: (next: DraftWorkspaceState, baseline: WorkspaceEditBaseline) => boolean;
  suggestDeck?: (store: ReviewInstall) => Promise<void>;
  suggestLands?: (store: ReviewInstall) => Promise<void>;
  submit?: (commanders: string[] | undefined) => void;
  added?: (workspace: DraftWorkspaceState) => void;
  /** A store that refuses this addition outright (returns `false`). */
  refuse?: (name: string) => boolean;
}) {
  const [workspace, setWorkspace] = useState(() => reconcileWorkspaceState(initial, view.pool));
  const workspaceRef = useRef(workspace);
  workspaceRef.current = workspace;
  const [preferences, setPreferences] = useState(initialPreferences ?? createDefaultDraftWorkspacePreferences);
  const install = (next: DraftWorkspaceState) => {
    const installed = reconcileWorkspaceState(next, view.pool);
    workspaceRef.current = installed;
    setWorkspace(installed);
    return installed;
  };
  const store = () => ({ workspace: workspaceRef.current, install });
  return <LiveLimitedDeckBuilder responsiveLayout={layout} local={{
    view, workspace, preferences, interactionLocked: false,
    onWorkspaceChange: (next) => { install(next); return true; },
    onWorkspaceTransaction: (next, baseline) => (transaction?.(next, baseline) === false ? null : install(next)),
    onPreferencesChange: setPreferences,
    onSubmitDeck: (commanders) => submit?.(commanders),
    onAddBasicLand: (name, stack) => {
      if (refuse?.(name) === true) return false;
      const next = addWorkspaceAddition(workspaceRef.current, view, name, stack);
      if (next === null) return false;
      const installed = install(next);
      added?.(installed);
      return true;
    },
    onRemoveBasicLand: (name) => {
      const copy = [...workspaceRef.current.virtualBasics].reverse().find((basic) => basic.name === name
        && workspaceRef.current.placements[basic.instanceId]?.zone === "deck");
      if (copy) install(removeVirtualBasic(workspaceRef.current, copy.instanceId));
    },
    // Like the store, it arranges and reports only what the suggestion itself installs.
    ...(suggestDeck ? { onAutoSuggestDeck: async (arrange) => {
      const before = workspaceRef.current;
      let installed: DraftWorkspaceState | undefined;
      await suggestDeck({ workspace: before, install: (next) => (installed = install(arrange(next, view))) });
      return installed && { before, installed };
    } } : {}),
    ...(suggestLands ? { onAutoSuggestLands: () => suggestLands(store()) } : {}),
  }} />;
}

const deckAt = (order: number) => ({ zone: "deck" as const, row: 0, column: 0, order });
/** The Deck Stats row whose header reads exactly `label`. */
function statRow(stats: ReturnType<typeof within>, label: string) {
  const header = stats.getAllByRole("rowheader").find((cell: HTMLElement) => cell.textContent?.trim() === label);
  if (header === undefined) throw new Error(`No Deck Stats row ${label}`);
  return header.parentElement!;
}
const poolAt = (order: number) => ({ zone: "sideboard" as const, row: 0, column: 0, order });

describe("review round: Deck analysis from the engine", () => {
  const drake = TEST_VIEW.pool[0];
  const corpseTwin = { ...drake, instance_id: "corpse-physical", name: "Walking Corpse", cmc: 2, type_line: "Creature — Zombie" };

  function registerFixtureCards() {
    registerFakeWorkspaceCards({
      "Wind Drake": { core_types: ["Creature"], subtypes: ["Drake"], mana_value: 3, pips: [0, 1, 0, 0, 0] },
      "Academy Ruins": { core_types: ["Land"], supertypes: ["Legendary"] },
      "Walking Corpse": { core_types: ["Creature"], subtypes: ["Zombie"], mana_value: 2, pips: [0, 0, 1, 0, 0] },
    });
  }

  it.each(["boards", "columns", "stacks"] as const)("uses engine type counts for virtual spells on %s", async (builderLayout) => {
    registerFixtureCards();
    const view = { ...TEST_VIEW, addable_cards: ["Walking Corpse"] };
    const initial = addVirtualBasic(createDraftWorkspaceState(), view.pool, { name: "Walking Corpse", instanceId: "corpse" });
    const defaults = createDefaultDraftWorkspacePreferences();
    const { container } = render(<ReviewBuilder view={view} initial={initial} initialPreferences={{
      ...defaults, builderLayout, deck: { ...defaults.deck, sort: "cmc", rows: "two", columnCount: 7 },
    }} />);
    await settleWorkspaceAnalysis();
    const counts = within(container.querySelector<HTMLElement>("[data-deck-type-counts]")!);
    expect(counts.getByLabelText("1 Creature")).toBeInTheDocument();
    expect(counts.getByLabelText("0 Land")).toBeInTheDocument();
    expect(container.querySelector("[data-deck-status]")).toHaveTextContent("1 spell + 0 lands");
  });

  // R3: virtual Academy Ruins and Walking Corpse count by their engine type in
  // the footer, the curve, the type rows and the mana symbols alike.
  it("counts virtual custom additions identically in the status, curve and statistics", async () => {
    registerFixtureCards();
    const view = { ...TEST_VIEW, pool: [drake, corpseTwin], addable_cards: ["Academy Ruins", "Walking Corpse"] };
    const initial: DraftWorkspaceState = {
      ...createDraftWorkspaceState(),
      placements: {
        "card-1": deckAt(0), "corpse-physical": poolAt(0),
        ruins: deckAt(1), corpse: deckAt(2), "corpse-pool": poolAt(1),
      },
      virtualBasics: [
        { instanceId: "ruins", name: "Academy Ruins" },
        { instanceId: "corpse", name: "Walking Corpse" },
        { instanceId: "corpse-pool", name: "Walking Corpse" },
      ],
    };
    const { container } = render(<ReviewBuilder view={view} initial={initial} />);
    await settleWorkspaceAnalysis();
    expect(analysisRequests.at(-1)).toMatchObject({
      physical_deck: [expect.objectContaining({ instance_id: "card-1" })],
      virtual_deck: [
        { instance_id: "ruins", name: "Academy Ruins", zone: "deck" },
        { instance_id: "corpse", name: "Walking Corpse", zone: "deck" },
      ],
    });
    // The analysis reads the Deck alone: the Pool copy is not in the request.
    expect(analysisRequests.at(-1)).not.toHaveProperty("virtual_pool");
    expect(container.querySelector("[data-deck-status]")).toHaveTextContent("2 spells + 1 land");
    expect(screen.getByRole("meter", { name: "Mana value 2" })).toHaveAttribute("aria-valuenow", "1");
    expect(screen.getByRole("meter", { name: "Mana value 3" })).toHaveAttribute("aria-valuenow", "1");

    fireEvent.click(screen.getByRole("button", { name: "Deck Stats" }));
    const stats = within(screen.getByRole("dialog", { name: "Deck Stats" }));
    const row = (label: string) => statRow(stats, label);
    expect(row("Land")).toHaveTextContent("1");
    expect(row("Creature")).toHaveTextContent("2");
    expect(row("Basic Land")).toHaveTextContent("0");
    expect(row("U")).toHaveTextContent("1");
    expect(row("B")).toHaveTextContent("1");
    expect(stats.getByText("2.50")).toBeInTheDocument();
    expect(stats.getByRole("meter", { name: "Mana value 2" })).toHaveAttribute("aria-valuenow", "1");
  });

  it.each([
    {
      name: "Fire // Ice",
      card: { core_types: ["Instant"], mana_value: 4, pips: [0, 1, 0, 1, 0] as const },
      bucket: "4", rows: { Instant: "1", Sorcery: "0" }, pips: { U: "1", R: "1", G: "0" }, mean: "4.00",
    },
    {
      name: "Said // Done",
      card: { core_types: ["Sorcery", "Instant"], mana_value: 7, pips: [0, 2, 0, 0, 0] as const },
      bucket: "6+", rows: { Instant: "1", Sorcery: "1" }, pips: { U: "2", R: "0", G: "0" }, mean: "7.00",
    },
  ])("renders the engine's single reading of a split card ($name)", async ({ name, card, bucket, rows, pips, mean }) => {
    registerFakeWorkspaceCards({ [name]: card });
    const view = { ...TEST_VIEW, pool: [], addable_cards: [name] };
    const initial = addVirtualBasic(createDraftWorkspaceState(), [], { name, instanceId: "split" });
    const { container } = render(<ReviewBuilder view={view} initial={initial} />);
    await settleWorkspaceAnalysis();
    expect(container.querySelector("[data-deck-status]")).toHaveTextContent("1 spell + 0 lands");
    fireEvent.click(screen.getByRole("button", { name: "Deck Stats" }));
    const stats = within(screen.getByRole("dialog", { name: "Deck Stats" }));
    expect(stats.getByRole("meter", { name: `Mana value ${bucket}` })).toHaveAttribute("aria-valuenow", "1");
    const row = (label: string) => statRow(stats, label);
    for (const [type, count] of Object.entries(rows)) expect(row(type)).toHaveTextContent(count);
    for (const [color, count] of Object.entries(pips)) expect(row(color)).toHaveTextContent(count);
    expect(stats.getByText(mean)).toBeInTheDocument();
  });

  // Review 4 F1: while the next answer is pending, Deck Stats keeps showing the
  // previous snapshot -- its counts, percentages AND total together, never the
  // previous counts over the live card count ("2 lands, 200%, total 1").
  it("keeps every Deck Stats count, percentage and total on one snapshot while the next is pending", async () => {
    const view = { ...TEST_VIEW, pool: [], addable_cards: ["Forest"] };
    let initial = addVirtualBasic(createDraftWorkspaceState(), [], { name: "Forest", instanceId: "forest-1" });
    initial = addVirtualBasic(initial, [], { name: "Forest", instanceId: "forest-2" });
    // The store's next install drops one Forest.
    const suggestDeck = vi.fn(async (store: ReviewInstall) => {
      store.install(removeVirtualBasic(store.workspace, "forest-2"));
    });
    const { container } = render(<ReviewBuilder view={view} initial={initial} suggestDeck={suggestDeck} />);
    await settleWorkspaceAnalysis();
    expect(container.querySelector("[data-deck-status]")).toHaveTextContent("0 spells + 2 lands");

    analysisControl.mode = "hold";
    await act(async () => {
      fireEvent.click(screen.getByRole("button", { name: "Suggest Deck" }));
    });
    await settleWorkspaceAnalysis();
    expect(suggestDeck).toHaveBeenCalledOnce();
    expect(container.querySelector("[data-deck-status]")).toHaveTextContent("1 / 40 cards");
    fireEvent.click(screen.getByRole("button", { name: "Deck Stats" }));
    const stats = within(screen.getByRole("dialog", { name: "Deck Stats" }));
    const cells = (label: string) => [...statRow(stats, label).querySelectorAll("td")].map((cell) => cell.textContent);
    // The retained (two-Forest) reading, whole.
    expect(cells("Land")).toEqual(["2", "100%"]);
    expect(cells("Basic Land")).toEqual(["2", "100%"]);
    expect(cells("Total")).toEqual(["2", "100%"]);
    expect(stats.queryByText("200%")).toBeNull();

    await act(async () => {
      for (const release of analysisControl.held.splice(0)) release();
    });
    await settleWorkspaceAnalysis();
    expect(cells("Land")).toEqual(["1", "100%"]);
    expect(cells("Basic Land")).toEqual(["1", "100%"]);
    expect(cells("Total")).toEqual(["1", "100%"]);
  });

  // Review F4: Clear empties the Deck. An addition the player staged in the
  // Pool is theirs to keep, and once only it remains there is nothing to clear.
  it("clears Deck additions, keeps an addition staged in the Pool, then has nothing to clear", async () => {
    const view = { ...TEST_VIEW, pool: [], addable_cards: ["Academy Ruins"] };
    const initial: DraftWorkspaceState = {
      ...createDraftWorkspaceState(),
      placements: { "ruins-deck": deckAt(0), "ruins-pool": poolAt(0) },
      virtualBasics: [
        { instanceId: "ruins-deck", name: "Academy Ruins" },
        { instanceId: "ruins-pool", name: "Academy Ruins" },
      ],
    };
    const transaction = vi.fn((_next: DraftWorkspaceState) => true);
    render(<ReviewBuilder view={view} initial={initial} transaction={transaction} />);
    await settleWorkspaceAnalysis();
    const clear = screen.getByRole("button", { name: "Clear deck" });
    expect(clear).toBeEnabled();
    fireEvent.click(clear);
    expect(transaction).toHaveBeenCalledOnce();
    const cleared = transaction.mock.calls[0]![0];
    expect(cleared.virtualBasics).toEqual([{ instanceId: "ruins-pool", name: "Academy Ruins" }]);
    expect(cleared.placements["ruins-pool"]).toEqual(poolAt(0));
    await settleWorkspaceAnalysis();
    expect(screen.getByRole("button", { name: "Clear deck" })).toBeDisabled();
  });

  // Review F1: an event that authorizes no additions publishes an empty list,
  // and the builder opens on it, with nothing to add.
  it("opens with an empty addable list", async () => {
    render(<ReviewBuilder view={{ ...TEST_VIEW, addable_cards: [] }} initial={createDraftWorkspaceState()} />);
    await settleWorkspaceAnalysis();
    expect(screen.getByRole("button", { name: "Submit Deck" })).toBeInTheDocument();
    fireEvent.click(screen.getByRole("button", { name: "Add Lands" }));
    const picker = within(screen.getByRole("dialog", { name: "Add Lands" }));
    expect(picker.queryAllByRole("button", { name: /^Add (?!Lands$)/ })).toEqual([]);
  });

  it.each([
    { label: "an empty Deck", initial: () => createDraftWorkspaceState() },
    { label: "an all-land Deck", initial: () => addVirtualBasic(createDraftWorkspaceState(), [], { name: "Island", instanceId: "island" }) },
  ])("shows a 0.00 mean for $label", async ({ initial }) => {
    render(<ReviewBuilder view={{ ...TEST_VIEW, pool: [] }} initial={initial()} />);
    await settleWorkspaceAnalysis();
    fireEvent.click(screen.getByRole("button", { name: "Deck Stats" }));
    expect(within(screen.getByRole("dialog", { name: "Deck Stats" })).getByText("0.00")).toBeInTheDocument();
  });
});

describe("review round: authorized additions in the Add Lands picker", () => {
  const view: BuilderView = {
    ...TEST_VIEW,
    draft_set_codes: ["custom-cube"],
    // A CustomOnly cube: a custom nonbasic land, a custom spell, a snow basic
    // and an ordinary basic. Bojuka Bog is not authorized.
    addable_cards: ["Academy Ruins", "Walking Corpse", "Snow-Covered Forest", "Island"],
  };

  function openPicker(label: "Add Lands" | "Add Cards" = "Add Lands") {
    fireEvent.click(screen.getByRole("button", { name: label }));
    return within(screen.getByRole("dialog", { name: label }));
  }

  function mountedStacks(builderView: BuilderView, initial = createDraftWorkspaceState()) {
    const order = vi.spyOn(DraftAdapter.prototype, "projectPoolListing").mockImplementation(projectPoolListingFake());
    onTestFinished(() => { order.mockRestore(); });
    const defaults = createDefaultDraftWorkspacePreferences();
    const added = vi.fn();
    const { container, unmount } = render(<ReviewBuilder view={builderView} initial={initial} added={added}
      initialPreferences={{ ...defaults, builderLayout: "stacks", deck: { ...defaults.deck, sort: "cmc", rows: "two", columnCount: 7 } }}
    />);
    return { container, added, unmount, order, defaults };
  }

  async function addSpell(name: string) {
    const picker = openPicker("Add Cards");
    fireEvent.click(picker.getByRole("button", { name: `Add ${name}` }));
    fireEvent.click(picker.getByRole("button", { name: "Done" }));
    await settleWorkspaceAnalysis();
  }

  it.each([
    ["type", "Creature", "Instant"],
    ["color", "Black", "Blue"],
  ] as const)("labels virtual-only and mixed Deck columns by %s", async (sort, label, physicalLabel) => {
    registerFakeWorkspaceCards({ "Walking Corpse": { core_types: ["Creature"], colors: ["B"], mana_value: 2 } });
    const projection = vi.spyOn(DraftAdapter.prototype, "projectPoolListing").mockImplementation(projectPoolListingFake());
    onTestFinished(() => projection.mockRestore());
    const card = { ...view.pool[0], name: "Opt", type_line: "Instant", cmc: 1 };
    const cards = [{ card, count: 1, instance_ids: [card.instance_id] }];
    const defaults = createDefaultDraftWorkspacePreferences();
    const { container } = render(<ReviewBuilder
      view={{ ...view, pool: [card], pool_groups: {
        ...view.pool_groups,
        type_groups: [{ kind: "instant", total: 1, cards }],
        color_groups: [{ kind: "blue", total: 1, cards }],
      } }}
      initial={{
        ...createDraftWorkspaceState(),
        virtualBasics: ["alone", "mixed"].map((instanceId) => ({ instanceId, name: "Walking Corpse" })),
        placements: { alone: deckAt(0), mixed: { ...deckAt(1), column: 1 }, "card-1": { ...deckAt(0), column: 1 } },
      }}
      initialPreferences={{ ...defaults, builderLayout: "boards", deck: { ...defaults.deck, sort, showHeaders: true } }}
    />);
    await settleWorkspaceAnalysis();
    const header = (id: string) => container.querySelector(`[data-zone="deck"] [data-instance-id="${id}"]`)!
      .closest("[data-board-column]")!.querySelector("header")!;
    expect(header("alone")).toHaveAccessibleName(`Column 1: ${label}, 1 card`);
    const designation = header("alone").querySelector("[data-sort-designation]");
    expect(designation).toBeVisible();
    expect(designation).toHaveAttribute("title", label);
    expect(header("mixed")).toHaveAccessibleName(`Column 2: ${physicalLabel} and ${label}, 2 cards`);
    expect(header("mixed").querySelector("[data-sort-designation]")).toBeNull();
  });

  it.each(["drafted", "added"])("shows a blue bar for Counterspell in List (%s)", async (source) => {
    const name = "Counterspell";
    registerFakeWorkspaceCards({ [name]: { core_types: ["Instant"], colors: ["U"], mana_value: 2 } });
    const physical = { ...view.pool[0], name, colors: ["U"], type_line: "Instant", cmc: 2 };
    const drafted = source === "drafted";
    const id = drafted ? physical.instance_id : "added";
    const { container } = render(<ReviewBuilder
      view={{ ...view, pool: drafted ? [physical] : [], addable_cards: [name] }}
      initial={{ ...createDraftWorkspaceState(), placements: { [id]: deckAt(0) },
        virtualBasics: drafted ? [] : [{ instanceId: id, name }] }}
      initialPreferences={{ ...createDefaultDraftWorkspacePreferences(), builderLayout: "list" }}
    />);
    await settleWorkspaceAnalysis();
    expect(container.querySelector('[data-deck-text-row="Counterspell"] > span')).toHaveClass("bg-blue-400");
  });

  it("keeps the creature destination through a Stacks to List round trip", async () => {
    registerFakeWorkspaceCards({ "Walking Corpse": { core_types: ["Creature"], mana_value: 2 } });
    const { container, added } = mountedStacks(view);
    const choose = async (name: string) => {
      const control = container.querySelector<HTMLElement>("[data-builder-layout-switch]")!;
      fireEvent.click(within(control).getByRole("button", { name: "Layout" }));
      fireEvent.click(screen.getByRole("option", { name }));
      await settleWorkspaceAnalysis();
    };
    await settleWorkspaceAnalysis();
    await choose("List");
    expect(container.querySelector('[data-builder-layout="list"]')).toBeInTheDocument();
    await addSpell("Walking Corpse");
    await choose("Stacks");
    const id = added.mock.calls[0][0].virtualBasics[0].instanceId;
    expect(container.querySelector(`[data-builder-layout="stacks"] [data-zone="deck"] [data-board-column="2"] [data-board-row="0"] [data-instance-id="${id}"]`)).toBeInTheDocument();
  });

  it("aligns physical and virtual seven-mana spells before and after rebuilding eight columns", async () => {
    const name = "Sphinx of the Guildpact";
    registerFakeWorkspaceCards({ [name]: { core_types: ["Artifact", "Creature"], mana_value: 7 } });
    const physical = { ...view.pool[0], name, cmc: 7, type_line: "Artifact Creature — Sphinx" };
    const { container, added } = mountedStacks({
      ...view, pool: [physical], addable_cards: [name],
      pool_groups: { ...view.pool_groups, workspace_row_classification: {
        creature_instance_ids: [physical.instance_id], noncreature_instance_ids: [],
      } },
    }, { ...createDraftWorkspaceState(), placements: { [physical.instance_id]: deckAt(0) } });
    await settleWorkspaceAnalysis();
    const deck = container.querySelector<HTMLElement>('[data-zone="deck"]')!;
    const resize = async (label: string, size: number) => {
      if (!screen.queryByRole("dialog", { name: "Sort" })) fireEvent.click(within(deck).getByRole("button", { name: "Sort" }));
      fireEvent.click(within(screen.getByRole("dialog", { name: "Sort" })).getByRole("button", { name: label }));
      await waitFor(() => expect(deck.querySelectorAll("[data-card-count]")).toHaveLength(size));
      await settleWorkspaceAnalysis();
    };
    await resize("Add column", 8);
    fireEvent.keyDown(document, { key: "Escape" });
    await addSpell(name);
    const id = added.mock.calls[0][0].virtualBasics[0].instanceId;
    const expectBoth = () => {
      for (const copy of [physical.instance_id, id]) {
        expect(deck.querySelector(`[data-board-column="7"] [data-board-row="0"] [data-instance-id="${copy}"]`)).toBeInTheDocument();
      }
    };
    expectBoth();
    await resize("Remove final column", 7);
    await resize("Add column", 8);
    expectBoth();
  });

  it("keeps spell headers and mana badges unchanged when adding a rail basic", async () => {
    const { container } = mountedStacks(view);
    await settleWorkspaceAnalysis();
    const headers = () => [...container.querySelectorAll('[data-zone="deck"] header:has([data-card-count])')]
      .map((header) => [header.getAttribute("aria-label"), header.querySelector("[data-sort-designation]")?.getAttribute("title")]);
    const before = headers();
    expect(before).toHaveLength(7);
    expect(before[0][1]).toBeTruthy();
    const rail = container.querySelector<HTMLElement>("[data-stacks-lands]")!;
    fireEvent.click(within(rail).getByRole("button", { name: "Add Island" }));
    await settleWorkspaceAnalysis();
    expect(rail).toHaveTextContent("Basic lands (1)");
    expect(headers()).toEqual(before);
  });

  it.each(["Pool", "Deck"])("checks a pending Deck sort after a %s edit with an added Island", async (edit) => {
    const { container, order } = mountedStacks(view, {
      ...createDraftWorkspaceState(),
      virtualBasics: [{ instanceId: "added", name: "Island" }],
      placements: { added: deckAt(0), "card-1": { zone: "sideboard", row: 0, column: 0, order: 0 } },
    });
    await settleWorkspaceAnalysis();
    const deck = within(container.querySelector<HTMLElement>('[data-zone="deck"]')!);
    const openSort = () => {
      fireEvent.click(deck.getByRole("button", { name: "Sort" }));
      return within(screen.getByRole("dialog", { name: "Sort" })).getByRole("group", { name: "Then order by" });
    };
    let release!: () => void;
    const gate = new Promise<void>((resolve) => { release = resolve; });
    order.mockImplementationOnce(async (...args) => {
      await gate;
      return projectPoolListingFake()(...args);
    });
    fireEvent.click(within(openSort()).getByRole("button", { name: "Name" }));
    expect(order).toHaveBeenLastCalledWith(expect.any(Array), expect.objectContaining({ order: "name" }));
    fireEvent.keyDown(document, { key: "Escape" });
    const before = analysisRequests.length;
    const card = container.querySelector<HTMLButtonElement>('[data-zone="sideboard"] [data-instance-id="card-1"] > button')!;
    if (edit === "Pool") fireEvent.keyDown(card, { key: "ArrowRight", ctrlKey: true });
    else fireEvent.click(card);
    await settleWorkspaceAnalysis();
    const destination = edit === "Pool" ? '[data-zone="sideboard"] [data-board-column="1"]' : '[data-zone="deck"]';
    expect(container.querySelector(`${destination} [data-instance-id="card-1"]`)).toBeInTheDocument();
    const after = analysisRequests.length;
    await act(async () => release());
    expect(within(openSort()).getByRole("button", { name: "Name" })).toHaveAttribute("aria-pressed", String(edit === "Pool"));
    if (edit === "Pool") expect(after).toBe(before);
    else expect(after).toBeGreaterThan(before);
  });

  it("seats a virtual spell on addition and rebuilds its creature stack through the Deck listing", async () => {
    registerFakeWorkspaceCards({ "Walking Corpse": { core_types: ["Creature"], mana_value: 2 } });
    const first = mountedStacks(view);
    const { added, order, defaults } = first;
    await settleWorkspaceAnalysis();
    await addSpell("Walking Corpse");
    const installed: DraftWorkspaceState = added.mock.calls[0][0];
    const id = installed.virtualBasics[0].instanceId;
    const stack = `[data-zone="deck"] [data-board-column="2"] [data-board-row="0"] [data-instance-id="${id}"] > button`;
    expect(installed.placements[id]).toMatchObject({ column: 2, row: 0 });
    expect(first.container.querySelector(stack)).toBeInTheDocument();
    const counts = [...first.container.querySelectorAll('[data-zone="deck"] [data-card-count]')];
    expect(counts.map((count) => count.textContent)).toEqual(["0", "0", "1", "0", "0", "0", "0"]);
    first.unmount();

    const next = render(<ReviewBuilder view={view}
      initial={{ ...installed, placements: { ...installed.placements, [id]: deckAt(0) } }}
      initialPreferences={{ ...defaults, builderLayout: "stacks" }}
    />);
    await waitFor(() => expect(next.container.querySelector(stack)).toBeInTheDocument());
    expect(order).toHaveBeenCalledWith([expect.objectContaining({ instance_id: id, cmc: 2 })],
      expect.objectContaining({ grouping: "mana_value" }));
    fireEvent.click(next.container.querySelector(stack)!);
    await settleWorkspaceAnalysis();
    expect(next.container.querySelector(`[data-instance-id="${id}"]`)).toBeNull();
  });

  it("lists every authorized addition by its engine classification under both snow settings", async () => {
    registerFakeWorkspaceCards({
      "Academy Ruins": { core_types: ["Land"], supertypes: ["Legendary"] },
      "Walking Corpse": { core_types: ["Creature"], mana_value: 2 },
    });
    const added = vi.fn();
    render(<ReviewBuilder view={view} initial={createDraftWorkspaceState()} added={added} />);
    await settleWorkspaceAnalysis();
    // F6: with a spell among the choices the picker names its action "Add Cards".
    expect(screen.queryByRole("button", { name: "Add Lands" })).toBeNull();
    let picker = openPicker("Add Cards");
    expect(picker.getByRole("button", { name: "Add Academy Ruins" })).toBeEnabled();
    expect(picker.getByRole("button", { name: "Add Walking Corpse" })).toBeEnabled();
    expect(picker.getByRole("button", { name: "Add Island" })).toBeEnabled();
    expect(picker.queryByRole("button", { name: "Add Snow-Covered Forest" })).toBeNull();
    expect(picker.queryByRole("button", { name: "Add Bojuka Bog" })).toBeNull();

    fireEvent.click(picker.getByRole("checkbox", { name: "Snow-covered" }));
    expect(picker.getByRole("button", { name: "Add Snow-Covered Forest" })).toBeEnabled();
    expect(picker.queryByRole("button", { name: "Add Island" })).toBeNull();
    expect(picker.getByRole("button", { name: "Add Academy Ruins" })).toBeEnabled();
    expect(picker.getByRole("button", { name: "Add Walking Corpse" })).toBeEnabled();
    fireEvent.click(picker.getByRole("checkbox", { name: "Snow-covered" }));

    fireEvent.click(picker.getByRole("button", { name: "Add Academy Ruins" }));
    fireEvent.click(picker.getByRole("button", { name: "Add Walking Corpse" }));
    expect(added).toHaveBeenCalledTimes(2);
    expect(added.mock.lastCall![0].virtualBasics.map(({ name }: { name: string }) => name))
      .toEqual(["Academy Ruins", "Walking Corpse"]);
    fireEvent.click(picker.getByRole("button", { name: "Done" }));
    await settleWorkspaceAnalysis();
    picker = openPicker("Add Cards");
    expect(picker.getByRole("button", { name: "Add Island" })).toBeEnabled();
  });

  it("keeps a name the card data does not know visible and addable", async () => {
    forgetFakeWorkspaceCards("Walking Corpse");
    render(<ReviewBuilder view={view} initial={createDraftWorkspaceState()} />);
    await settleWorkspaceAnalysis();
    const picker = openPicker("Add Cards");
    expect(picker.getByRole("button", { name: "Add Walking Corpse" })).toBeEnabled();
    fireEvent.click(picker.getByRole("checkbox", { name: "Snow-covered" }));
    expect(picker.getByRole("button", { name: "Add Walking Corpse" })).toBeEnabled();
  });

  it("disables a row whose engine capacity is exhausted", async () => {
    const granted: BuilderView = {
      ...view,
      kind: "CommanderDraft",
      commanders_required: 1,
      addable_cards: ["Island", "The Prismatic Piper"],
      grantable_commander_fillers: [{ card_name: "The Prismatic Piper", max_copies: 1 }],
    };
    const initial = addVirtualBasic(createDraftWorkspaceState(), [], { name: "The Prismatic Piper", instanceId: "piper" });
    render(<ReviewBuilder view={granted} initial={initial} />);
    await settleWorkspaceAnalysis();
    const picker = openPicker("Add Cards");
    expect(picker.getByRole("button", { name: "Add The Prismatic Piper" })).toBeDisabled();
    expect(picker.getByRole("button", { name: "Add Island" })).toBeEnabled();
  });

  // A1: at the materialization ceiling, the capacity a displaced grant frees is
  // the engine's, and the accepted batch removes the displaced copy and installs
  // exactly the queued copy.
  it("uses the capacity a displaced grant frees at the materialization ceiling", async () => {
    const granted: BuilderView = {
      ...TEST_VIEW,
      kind: "CommanderDraft",
      commanders_required: 1,
      addable_cards: ["Plains"],
      grantable_commander_fillers: [{ card_name: "The Prismatic Piper", max_copies: 2 }],
    };
    let initial = createDraftWorkspaceState();
    const virtualBasics = Array.from({ length: 999 }, (_, index) => ({ instanceId: `plains-${index}`, name: "Plains" }));
    initial = {
      ...initial,
      placements: Object.fromEntries([
        ...virtualBasics.map(({ instanceId }, index) => [instanceId, deckAt(index)]),
        ["displaced", poolAt(0)],
      ]),
      virtualBasics: [...virtualBasics, { instanceId: "displaced", name: "The Prismatic Piper" }],
    };
    const added = vi.fn();
    render(<ReviewBuilder view={granted} initial={initial} added={added} />);
    await settleWorkspaceAnalysis();
    const picker = openPicker();
    const increment = picker.getByRole("button", { name: "Add Plains" });
    expect(increment).toBeEnabled();
    fireEvent.click(increment);
    expect(increment).toBeDisabled();
    expect(added).toHaveBeenCalledOnce();
    const installed: DraftWorkspaceState = added.mock.calls[0][0];
    expect(installed.virtualBasics).toHaveLength(1000);
    expect(installed.virtualBasics.some(({ instanceId }) => instanceId === "displaced")).toBe(false);
    expect(installed.placements).not.toHaveProperty("displaced");
    expect(installed.virtualBasics.filter(({ name }) => name === "Plains")).toHaveLength(1000);
    // The ceiling takes 1000 cards: rendering and updating them alone is about
    // 2 s on an idle machine, too close to the default limit on a busy one.
  }, 30_000);
});

describe("review round: Clear's Undo survives suggestions that change nothing", () => {
  const view = { ...TEST_VIEW, addable_cards: ["Island"] };
  const initial: DraftWorkspaceState = {
    ...createDraftWorkspaceState(),
    placements: { "card-1": deckAt(0) },
  };

  it.each(["Suggest Deck", "Auto Lands"] as const)(
    "keeps Undo when %s settles without changing the workspace",
    async (control) => {
      let settle!: () => void;
      const suggestion = vi.fn(() => new Promise<void>((resolve) => { settle = resolve; }));
      render(<ReviewBuilder
        view={view}
        initial={initial}
        {...(control === "Suggest Deck" ? { suggestDeck: suggestion } : { suggestLands: suggestion })}
      />);
      await settleWorkspaceAnalysis();
      fireEvent.click(screen.getByRole("button", { name: "Clear deck" }));
      expect(screen.getByRole("button", { name: "Undo" })).toBeVisible();

      fireEvent.click(screen.getByRole("button", { name: control }));
      expect(suggestion).toHaveBeenCalledOnce();
      expect(screen.getByRole("button", { name: "Undo" })).toBeVisible();
      // The store refused or found nothing to change: no workspace is installed.
      await act(async () => settle());
      await settleWorkspaceAnalysis();
      fireEvent.click(screen.getByRole("button", { name: "Undo" }));
      await settleWorkspaceAnalysis();
      expect(screen.queryByRole("button", { name: "Undo" })).toBeNull();
      expect(screen.getByRole("heading", { name: "Deck (1 card)" })).toBeVisible();
    },
  );

  it("retires Clear Undo when Auto Lands installs a changed workspace", async () => {
    const suggestLands = vi.fn(async ({ workspace, install }: ReviewInstall) => {
      install(addVirtualBasic(workspace, view.pool, { name: "Island", instanceId: "auto-island" }));
    });
    render(<ReviewBuilder view={view} initial={initial} suggestLands={suggestLands} />);
    await settleWorkspaceAnalysis();
    fireEvent.click(screen.getByRole("button", { name: "Clear deck" }));
    expect(screen.getByRole("button", { name: "Undo" })).toBeVisible();
    await act(async () => {
      fireEvent.click(screen.getByRole("button", { name: "Auto Lands" }));
    });
    expect(suggestLands).toHaveBeenCalledOnce();
    await waitFor(() => expect(screen.queryByRole("button", { name: "Undo" })).toBeNull());
  });

  it("replaces Clear Undo with Suggest Deck Undo when Suggest Deck installs a changed workspace", async () => {
    const suggestDeck = vi.fn(async ({ workspace, install }: ReviewInstall) => {
      install(addVirtualBasic(workspace, view.pool, { name: "Island", instanceId: "suggested-island" }));
    });
    render(<ReviewBuilder view={view} initial={initial} suggestDeck={suggestDeck} />);
    await settleWorkspaceAnalysis();
    fireEvent.click(screen.getByRole("button", { name: "Clear deck" }));
    expect(screen.getByRole("button", { name: "Undo" }).closest('[role="status"]'))
      .toHaveTextContent("Returned 1 card to Pool");
    await act(async () => {
      fireEvent.click(screen.getByRole("button", { name: "Suggest Deck" }));
    });
    expect(suggestDeck).toHaveBeenCalledOnce();
    await settleWorkspaceAnalysis();
    expect(screen.getByRole("heading", { name: "Deck (1 card)" })).toBeVisible();
    expect(screen.getByRole("button", { name: "Undo" }).closest('[role="status"]'))
      .toHaveTextContent("Deck suggested");
    // Undoing restores the cleared workspace that preceded Suggest Deck (not pre-Clear).
    fireEvent.click(screen.getByRole("button", { name: "Undo" }));
    await settleWorkspaceAnalysis();
    expect(screen.getByRole("heading", { name: "Deck (0 cards)" })).toBeVisible();
    expect(screen.queryByRole("button", { name: "Undo" })).toBeNull();
  });
});

describe("review round: Clear's Undo restores the Commander designation", () => {
  const view: BuilderView = { ...COMMANDER_VIEW, min_deck_size: 3 };
  const initial: DraftWorkspaceState = {
    ...createDraftWorkspaceState(),
    placements: { "card-1": deckAt(0), "cmd-1": deckAt(1), "cmd-3": deckAt(2) },
  };
  const designated = () => commanderPanelScope().queryAllByRole("button", { name: "Remove" }).length;
  /** The designated names, in order: each sits beside its Remove control. */
  const designatedNames = () => commanderPanelScope().queryAllByRole("button", { name: "Remove" })
    .map((remove) => remove.previousElementSibling?.textContent);

  afterEach(() => {
    engineCandidates.mockReset();
    enginePartnerCandidates.mockReset();
    enginePartnerCandidates.mockResolvedValue([]);
  });

  it("restores the pruned designation after an accepted Undo and submits it", async () => {
    offerCandidates("Vehicle Commander", "Second Commander");
    const submit = vi.fn();
    render(<ReviewBuilder view={view} initial={initial} submit={submit} />);
    await settleWorkspaceAnalysis();
    fireEvent.click(await screen.findByRole("button", { name: "Vehicle Commander" }));
    await waitFor(() => expect(designated()).toBe(1));

    fireEvent.click(screen.getByRole("button", { name: "Clear deck" }));
    await settleWorkspaceAnalysis();
    await waitFor(() => expect(designated()).toBe(0));

    fireEvent.click(screen.getByRole("button", { name: "Undo" }));
    await settleWorkspaceAnalysis();
    await waitFor(() => expect(designated()).toBe(1));
    expect(designatedNames()).toEqual(["Vehicle Commander"]);
    const submitButton = screen.getByRole("button", { name: "Submit Deck" });
    await waitFor(() => expect(submitButton).toBeEnabled());
    fireEvent.click(submitButton);
    expect(submit).toHaveBeenCalledWith(["Vehicle Commander"]);
  });

  // Review F5: another seat reconnecting makes the pod re-broadcast a fresh
  // view of the same draft. The cleared workspace is unchanged, so Clear's
  // Undo survives it and still restores the exact copies and the backed
  // designation, checked against the view the store holds now.
  it("keeps Undo through another seat's reconnect and restores the copies and designation", async () => {
    offerCandidates("Vehicle Commander", "Second Commander");
    const transaction = vi.fn((_next: DraftWorkspaceState, _baseline: WorkspaceEditBaseline) => true);
    const { rerender } = render(<ReviewBuilder view={view} initial={initial} transaction={transaction} />);
    await settleWorkspaceAnalysis();
    fireEvent.click(await screen.findByRole("button", { name: "Vehicle Commander" }));
    await waitFor(() => expect(designated()).toBe(1));
    fireEvent.click(screen.getByRole("button", { name: "Clear deck" }));
    await settleWorkspaceAnalysis();
    await waitFor(() => expect(designated()).toBe(0));
    const cleared = transaction.mock.calls[0]![0];

    // The re-broadcast, decoded afresh: the same draft and pool, new objects.
    const rebroadcast: BuilderView = {
      ...view,
      seats: [...view.seats],
      pool: view.pool.map((card) => ({ ...card })),
    };
    rerender(<ReviewBuilder view={rebroadcast} initial={initial} transaction={transaction} />);
    await settleWorkspaceAnalysis();
    const undo = screen.getByRole("button", { name: "Undo" });
    fireEvent.click(undo);
    await settleWorkspaceAnalysis();
    const [restored, baseline] = transaction.mock.calls[1]!;
    // The exact copies Clear took back in the Deck, against the view the store holds now.
    const deckIds = (workspace: DraftWorkspaceState) => Object.entries(workspace.placements)
      .filter(([, placement]) => placement.zone === "deck").map(([id]) => id).sort();
    expect(deckIds(restored)).toEqual(deckIds(initial));
    expect(deckIds(cleared)).not.toEqual(deckIds(initial));
    expect(baseline.view).toBe(rebroadcast);
    expect(baseline.workspace).toEqual(cleared);
    await waitFor(() => expect(designated()).toBe(1));
    expect(designatedNames()).toEqual(["Vehicle Commander"]);
  });

  it.each(["before", "after"] as const)(
    "restores only the completed designation when a pending partner answer resolves %s Undo",
    async (when) => {
      offerCandidates("Vehicle Commander", "Second Commander");
      let answer!: (names: string[]) => void;
      render(<ReviewBuilder view={view} initial={initial} />);
      await settleWorkspaceAnalysis();
      fireEvent.click(await screen.findByRole("button", { name: "Vehicle Commander" }));
      await waitFor(() => expect(designated()).toBe(1));
      enginePartnerCandidates.mockImplementation(() => new Promise((resolve) => { answer = resolve; }));
      fireEvent.click(await screen.findByRole("button", { name: "Second Commander" }));
      await waitFor(() => expect(enginePartnerCandidates).toHaveBeenCalledWith(
        "Vehicle Commander", ["Second Commander"], ["CMM"],
      ));

      fireEvent.click(screen.getByRole("button", { name: "Clear deck" }));
      await settleWorkspaceAnalysis();
      await waitFor(() => expect(designated()).toBe(0));
      if (when === "before") await act(async () => answer(["Second Commander"]));
      fireEvent.click(screen.getByRole("button", { name: "Undo" }));
      await settleWorkspaceAnalysis();
      if (when === "after") await act(async () => answer(["Second Commander"]));
      await waitFor(() => expect(designated()).toBe(1));
      expect(designatedNames()).toEqual(["Vehicle Commander"]);
    },
  );

  it("pairs the pending partner in the same flow without a Clear", async () => {
    offerCandidates("Vehicle Commander", "Second Commander");
    let answer!: (names: string[]) => void;
    render(<ReviewBuilder view={view} initial={initial} />);
    await settleWorkspaceAnalysis();
    fireEvent.click(await screen.findByRole("button", { name: "Vehicle Commander" }));
    await waitFor(() => expect(designated()).toBe(1));
    enginePartnerCandidates.mockImplementation(() => new Promise((resolve) => { answer = resolve; }));
    fireEvent.click(await screen.findByRole("button", { name: "Second Commander" }));
    await act(async () => answer(["Second Commander"]));
    await waitFor(() => expect(designated()).toBe(2));
  });

  it("does not restore over a designation the player made after Clear", async () => {
    // The card data does not know Second Commander, so Clear leaves it in the
    // Deck, where the player designates it.
    forgetFakeWorkspaceCards("Second Commander");
    offerCandidates("Vehicle Commander", "Second Commander");
    render(<ReviewBuilder view={view} initial={initial} />);
    await settleWorkspaceAnalysis();
    fireEvent.click(await screen.findByRole("button", { name: "Vehicle Commander" }));
    await waitFor(() => expect(designated()).toBe(1));
    fireEvent.click(screen.getByRole("button", { name: "Clear deck" }));
    await settleWorkspaceAnalysis();
    await waitFor(() => expect(designated()).toBe(0));
    fireEvent.click(await screen.findByRole("button", { name: "Second Commander" }));
    await waitFor(() => expect(designated()).toBe(1));
    fireEvent.click(screen.getByRole("button", { name: "Undo" }));
    await settleWorkspaceAnalysis();
    expect(designatedNames()).toEqual(["Second Commander"]);
  });

  it("keeps the entry and the current designation when the store refuses Undo", async () => {
    offerCandidates("Vehicle Commander", "Second Commander");
    let refuse = false;
    render(<ReviewBuilder view={view} initial={initial} transaction={() => !refuse} />);
    await settleWorkspaceAnalysis();
    fireEvent.click(await screen.findByRole("button", { name: "Vehicle Commander" }));
    await waitFor(() => expect(designated()).toBe(1));
    fireEvent.click(screen.getByRole("button", { name: "Clear deck" }));
    await settleWorkspaceAnalysis();
    await waitFor(() => expect(designated()).toBe(0));
    refuse = true;
    fireEvent.click(screen.getByRole("button", { name: "Undo" }));
    await settleWorkspaceAnalysis();
    expect(screen.getByRole("button", { name: "Undo" })).toBeVisible();
    expect(designated()).toBe(0);
  });
});

describe("review round: one readiness verdict for every status and Submit", () => {
  const view: BuilderView = { ...COMMANDER_VIEW, min_deck_size: 2 };
  const initial: DraftWorkspaceState = {
    ...createDraftWorkspaceState(),
    placements: { "card-1": deckAt(0), "cmd-1": deckAt(1) },
  };

  afterEach(() => {
    engineCandidates.mockReset();
    compatibilityHarness.evaluate.mockImplementation(async () => compatibleResult());
  });

  // R6: the collapsed tablet Deck bar never says "ready" while Submit waits for a commander.
  it("names the missing commander on the collapsed tablet bar until one is designated", async () => {
    offerCandidates("Vehicle Commander");
    render(<ReviewBuilder view={view} initial={initial} layout="tablet-portrait" />);
    await settleWorkspaceAnalysis();
    const bar = screen.getByRole("button", { name: "Deck 2" });
    expect(bar).toHaveAccessibleDescription(/2 \/ 2 cards.*Designate a commander from your pool to submit\./);
    expect(bar).not.toHaveAccessibleDescription(/ready to submit/);
    expect(screen.getByRole("button", { name: "Submit Deck" })).toBeDisabled();

    fireEvent.click(screen.getByRole("button", { name: "Commander" }));
    fireEvent.click(await screen.findByRole("button", { name: "Vehicle Commander" }));
    await waitFor(() => expect(screen.getByRole("button", { name: "Deck 2" }))
      .toHaveAccessibleDescription(/ready to submit/));
    await waitFor(() => expect(screen.getByRole("button", { name: "Submit Deck" })).toBeEnabled());
  });

  it("names what is missing first: the minimum, then compatibility", async () => {
    offerCandidates("Vehicle Commander");
    const { unmount } = render(<ReviewBuilder view={{ ...view, min_deck_size: 5 }} initial={initial} layout="tablet-portrait" />);
    await settleWorkspaceAnalysis();
    expect(screen.getByRole("button", { name: "Deck 2" })).toHaveAccessibleDescription(/3 more needed/);
    unmount();

    compatibilityHarness.evaluate.mockImplementation(() => new Promise(() => {}));
    render(<ReviewBuilder view={view} initial={initial} layout="tablet-portrait" />);
    await settleWorkspaceAnalysis();
    fireEvent.click(screen.getByRole("button", { name: "Commander" }));
    fireEvent.click(await screen.findByRole("button", { name: "Vehicle Commander" }));
    await waitFor(() => expect(screen.getByRole("button", { name: "Deck 2" }))
      .toHaveAccessibleDescription(/Checking deck compatibility/));
    expect(screen.getByRole("button", { name: "Submit Deck" })).toBeDisabled();
  });
});

describe("review round: Clear by the engine's basic-land identity", () => {
  // R10: CR 205.4c -- a land is basic by its Basic supertype in the card data,
  // not by its printed type line or by a list of names.
  it("keeps typed basic lands, returns the nonbasic land and is then a no-op", async () => {
    registerFakeWorkspaceCards({
      Savannah: { core_types: ["Land"], subtypes: ["Forest", "Plains"] },
      "Snow-Covered Wastes": { core_types: ["Land"], supertypes: ["Basic", "Snow"] },
    });
    const wastes = { ...TEST_VIEW.pool[0], instance_id: "wastes", name: "Wastes", type_line: "", cmc: 0 };
    const savannah = { ...TEST_VIEW.pool[0], instance_id: "savannah", name: "Savannah", type_line: "Land — Forest Plains", cmc: 0 };
    const view = { ...TEST_VIEW, pool: [wastes, savannah], addable_cards: ["Snow-Covered Wastes"] };
    const initial = addVirtualBasic({
      ...createDraftWorkspaceState(),
      placements: { wastes: deckAt(0), savannah: deckAt(1) },
    }, view.pool, { name: "Snow-Covered Wastes", instanceId: "snow-wastes" });
    const transaction = vi.fn((_next: DraftWorkspaceState, _baseline: WorkspaceEditBaseline) => true);
    const { container } = render(<ReviewBuilder view={view} initial={initial} transaction={transaction} />);
    await settleWorkspaceAnalysis();
    fireEvent.click(screen.getByRole("button", { name: "Clear deck" }));
    const cleared: DraftWorkspaceState = transaction.mock.calls[0][0];
    expect(cleared.placements.savannah.zone).toBe("sideboard");
    expect(cleared.placements.wastes.zone).toBe("deck");
    expect(cleared.placements["snow-wastes"].zone).toBe("deck");
    expect(cleared.virtualBasics).toEqual([{ instanceId: "snow-wastes", name: "Snow-Covered Wastes" }]);
    await settleWorkspaceAnalysis();
    expect(container.querySelector("[data-deck-status]")).toHaveTextContent("0 spells + 2 lands");
    expect(screen.getByRole("button", { name: "Clear deck" })).toBeDisabled();
  });
});

describe("implementation review round: picker queue, breakdown and card data", () => {
  const deckAtOrder = (order: number) => ({ zone: "deck" as const, row: 0, column: 0, order });

  // Capacity updates live while the picker is open: a slow Auto Lands starts
  // before the player opens the dialog, then finishes while it is open. The
  // Deck holds 24 drafted blue Wind Drakes and 984 authorized custom
  // Relentless Rats (retained by AutoLands), so the real suggester yields a
  // 16-Island plan that fills the remaining 16 slots and disables Add Island
  // before any further picker click.
  it("updates live counts and disables increment when capacity shrinks while the picker is open", async () => {
    registerFakeWorkspaceCards({
      "Wind Drake": { core_types: ["Creature"], subtypes: ["Bird"], mana_value: 3, colors: ["U"], pips: [0, 1, 0, 0, 0] },
      "Relentless Rats": { core_types: ["Creature"], subtypes: ["Rat"], mana_value: 3, colors: ["B"], pips: [0, 0, 2, 0, 0] },
    });
    const draftedDrakes = Array.from({ length: 24 }, (_, index) => ({
      ...TEST_VIEW.pool[0],
      instance_id: `drake-${index}`,
      name: "Wind Drake",
      colors: ["U"],
      cmc: 3,
      type_line: "Creature — Bird",
    }));
    const view: BuilderView = {
      ...TEST_VIEW,
      pool: draftedDrakes,
      addable_cards: ["Plains", "Island", "Relentless Rats"],
    };
    const withDrakes: DraftWorkspaceState = {
      ...createDraftWorkspaceState(),
      placements: Object.fromEntries(draftedDrakes.map((card, index) => [card.instance_id, deckAtOrder(index)])),
    };
    // 983 retained authorized additions plus the 984th through the real add
    // path prove the authority admits Relentless Rats and leaves 16 slots.
    const with983 = Array.from({ length: 983 }, (_, index) => ({
      instanceId: `rat-${index}`,
      name: "Relentless Rats",
    })).reduce(
      (workspace, copy) => addVirtualBasic(workspace, view.pool, copy),
      withDrakes,
    );
    const initial = addWorkspaceAddition(with983, view, "Relentless Rats");
    expect(initial).not.toBeNull();
    let finishSuggestLands!: () => void;
    const suggestLands = vi.fn(({ workspace, install }: ReviewInstall) => new Promise<void>((resolve) => {
      finishSuggestLands = () => {
        const next = applyWorkspaceSuggestion(workspace, view, "AutoLands", { Island: 16 });
        expect(next).not.toBeNull();
        install(next!);
        resolve();
      };
    }));
    render(<ReviewBuilder view={view} initial={initial!} suggestLands={suggestLands} />);
    await settleWorkspaceAnalysis();

    fireEvent.click(screen.getByRole("button", { name: "Auto Lands" }));
    expect(suggestLands).toHaveBeenCalledOnce();

    fireEvent.click(screen.getByRole("button", { name: "Add Cards" }));
    const picker = within(screen.getByRole("dialog", { name: "Add Cards" }));
    const island = () => picker.getByRole("button", { name: "Add Island" });
    expect(document.querySelector('[data-land-count="Island"]')).toHaveTextContent("0");
    expect(island()).toBeEnabled(); // 16 slots before the plan

    await act(async () => {
      finishSuggestLands();
    });
    await settleWorkspaceAnalysis();
    // The 16-land plan installed immediately: Island is at capacity before any
    // further picker click, so an open picker keeping its old capacity would fail.
    expect(document.querySelector('[data-land-count="Island"]')).toHaveTextContent("16");
    expect(island()).toBeDisabled();
    fireEvent.click(picker.getByRole("button", { name: "Done" }));
    expect(screen.queryByRole("dialog", { name: "Add Cards" })).toBeNull();
  }, 30_000);

  it("keeps the picker open with a refusal notice when the store refuses a live addition", async () => {
    const view = { ...TEST_VIEW, addable_cards: ["Island"] };
    const added = vi.fn();
    let accepted = 0;
    render(<ReviewBuilder view={view} initial={createDraftWorkspaceState()} added={added}
      refuse={() => accepted++ >= 2} />);
    await settleWorkspaceAnalysis();
    fireEvent.click(screen.getByRole("button", { name: "Add Lands" }));
    const picker = within(screen.getByRole("dialog", { name: "Add Lands" }));
    for (let copy = 0; copy < 3; copy += 1) fireEvent.click(picker.getByRole("button", { name: "Add Island" }));
    expect(added).toHaveBeenCalledTimes(2);
    const open = within(screen.getByRole("dialog", { name: "Add Lands" }));
    expect(open.getByText("2")).toBeInTheDocument();
    const refusalNotice = open.getAllByRole("status")
      .find((element) => element.hasAttribute("data-picker-queue-notice"));
    expect(refusalNotice).toHaveTextContent("That copy could not be added.");
  });

  // F2: while the answer for the current Deck is pending, the status shows no
  // breakdown mixed from an older snapshot (no "-1 spells").
  it("withholds the status breakdown until the current analysis arrives", async () => {
    const view = { ...TEST_VIEW, pool: [], addable_cards: ["Forest"] };
    const initial = addVirtualBasic(createDraftWorkspaceState(), [], { name: "Forest", instanceId: "forest" });
    const { container } = render(<ReviewBuilder view={view} initial={initial} layout="phone-portrait" />);
    await settleWorkspaceAnalysis();
    const dock = container.querySelector("[data-mobile-builder-submit-dock]")!;
    expect(dock.querySelector("[data-mobile-deck-breakdown]")).toHaveTextContent("0 spells + 1 land");
    analysisControl.mode = "hold";
    fireEvent.click(screen.getByRole("tab", { name: "Deck (1)" }));
    fireEvent.click(within(container.querySelector<HTMLElement>('[data-land-row="Forest"]')!)
      .getByRole("button", { name: "Remove Forest" }));
    await settleWorkspaceAnalysis();
    expect(dock).toHaveTextContent("Deck 0 / 40 cards");
    expect(dock).not.toHaveTextContent("-1");
    expect(dock.querySelector("[data-mobile-deck-breakdown]")).toBeNull();
    await act(async () => {
      for (const release of analysisControl.held.splice(0)) release();
    });
    await settleWorkspaceAnalysis();
    expect(dock.querySelector("[data-mobile-deck-breakdown]")).toHaveTextContent("0 spells + 0 lands");
  });

  // F3: authorization and capacity come from the stateless policy, so ordinary
  // additions do not wait on card data; what needs classification says so.
  it("adds an authorized basic while card data is still loading", async () => {
    analysisControl.mode = "hold";
    const view = { ...TEST_VIEW, addable_cards: ["Forest", "Snow-Covered Forest"] };
    const added = vi.fn();
    render(<ReviewBuilder view={view} initial={createDraftWorkspaceState()} added={added} />);
    await settleWorkspaceAnalysis();
    // F2: nothing is confirmed a land yet, so the picker says "Add Cards".
    fireEvent.click(screen.getByRole("button", { name: "Add Cards" }));
    const picker = within(screen.getByRole("dialog", { name: "Add Cards" }));
    expect(picker.getByRole("status")).toHaveTextContent("Loading card details");
    fireEvent.click(picker.getByRole("button", { name: "Add Forest" }));
    expect(added).toHaveBeenCalledOnce();
    expect(added.mock.calls[0][0].virtualBasics.map(({ name }: { name: string }) => name)).toEqual(["Forest"]);
    expect(screen.getByRole("button", { name: "Clear deck" })).toBeDisabled();
  });

  it("adds while card data failed to load and retries the load on request", async () => {
    analysisControl.mode = "fail";
    const view = { ...TEST_VIEW, addable_cards: ["Forest"] };
    const added = vi.fn();
    const initial: DraftWorkspaceState = { ...createDraftWorkspaceState(), placements: { "card-1": deckAtOrder(0) } };
    render(<ReviewBuilder view={view} initial={initial} added={added} />);
    await settleWorkspaceAnalysis();
    expect(screen.getByRole("button", { name: "Clear deck" })).toBeDisabled();
    const notice = screen.getAllByRole("alert").find((element) => element.hasAttribute("data-card-data-unavailable"))!;
    expect(notice).toHaveTextContent("Card details could not be loaded");
    // F2: after a failed load nothing is confirmed a land: "Add Cards".
    fireEvent.click(screen.getByRole("button", { name: "Add Cards" }));
    const picker = within(screen.getByRole("dialog", { name: "Add Cards" }));
    fireEvent.click(picker.getByRole("button", { name: "Add Forest" }));
    fireEvent.click(picker.getByRole("button", { name: "Done" }));
    expect(added).toHaveBeenCalledOnce();
    await settleWorkspaceAnalysis();

    analysisControl.mode = "answer";
    const requests = analysisRequests.length;
    fireEvent.click(within(notice.isConnected ? notice : screen.getAllByRole("alert")[0]).getByRole("button", { name: "Retry" }));
    await settleWorkspaceAnalysis();
    expect(analysisRequests.length).toBeGreaterThan(requests);
    expect(document.querySelector("[data-card-data-unavailable]")).toBeNull();
    expect(screen.getByRole("button", { name: "Clear deck" })).toBeEnabled();
    // Resolved: every authorized choice is a confirmed land.
    expect(screen.getByRole("button", { name: "Add Lands" })).toBeInTheDocument();
  });

  // Round 2 F3: the snow toggle is a display filter. It never empties the
  // queue, including when it first appears after a cold analysis resolves.
  it("keeps every queued copy through the snow toggle and installs the full batch", async () => {
    registerFakeWorkspaceCards({ "Walking Corpse": { core_types: ["Creature"], mana_value: 2 } });
    analysisControl.mode = "hold";
    const view = { ...TEST_VIEW, addable_cards: ["Forest", "Snow-Covered Forest", "Walking Corpse"] };
    const added = vi.fn();
    render(<ReviewBuilder view={view} initial={createDraftWorkspaceState()} added={added} />);
    await settleWorkspaceAnalysis();
    fireEvent.click(screen.getByRole("button", { name: "Add Cards" }));
    const picker = () => within(screen.getByRole("dialog", { name: "Add Cards" }));
    const row = (name: string) => within(document.querySelector<HTMLElement>(`[data-land-row="${name}"]`)!);
    fireEvent.click(picker().getByRole("button", { name: "Add Forest" }));
    fireEvent.click(picker().getByRole("button", { name: "Add Forest" }));
    fireEvent.click(picker().getByRole("button", { name: "Add Walking Corpse" }));
    expect(picker().queryByRole("checkbox", { name: "Snow-covered" })).toBeNull();

    // The cold analysis resolves: the snow partition (and its toggle) appears.
    analysisControl.mode = "answer";
    await act(async () => {
      for (const release of analysisControl.held.splice(0)) release();
    });
    await settleWorkspaceAnalysis();
    expect(row("Forest").getByText("2")).toBeInTheDocument();
    expect(row("Walking Corpse").getByText("1")).toBeInTheDocument();

    fireEvent.click(picker().getByRole("checkbox", { name: "Snow-covered" }));
    expect(row("Forest").getByText("2")).toBeInTheDocument();
    expect(row("Walking Corpse").getByText("1")).toBeInTheDocument();
    fireEvent.click(picker().getByRole("button", { name: "Add Snow-Covered Forest" }));
    fireEvent.click(picker().getByRole("checkbox", { name: "Snow-covered" }));
    expect(row("Snow-Covered Forest").getByText("1")).toBeInTheDocument();
    expect(row("Forest").getByText("2")).toBeInTheDocument();

    expect(added).toHaveBeenCalledTimes(4);
    expect(added.mock.lastCall![0].virtualBasics.map(({ name }: { name: string }) => name).sort())
      .toEqual(["Forest", "Forest", "Snow-Covered Forest", "Walking Corpse"]);
    fireEvent.click(picker().getByRole("button", { name: "Done" }));
    expect(screen.queryByRole("dialog", { name: "Add Cards" })).toBeNull();
  });
});

describe("issue #12343: live Lands dialog, top-level Auto Lands, Deck Stats Sources, and Suggest Deck Undo", () => {
  const deckAtOrder = (order: number) => ({ zone: "deck" as const, row: 0, column: 0, order });
  const landView: BuilderView = {
    ...TEST_VIEW,
    pool: [
      ...["u-spell", "u-spell-2"].map((instance_id) => (
        { ...TEST_VIEW.pool[0], instance_id, name: "Wind Drake", colors: ["U"], cmc: 3, type_line: "Creature — Drake" })),
      ...["g-spell", "g-spell-2", "g-spell-3"].map((instance_id) => (
        { ...TEST_VIEW.pool[0], instance_id, name: "Grizzly Bears", colors: ["G"], cmc: 2, type_line: "Creature — Bear" })),
      { ...TEST_VIEW.pool[0], instance_id: "phys-forest", name: "Forest", colors: [], cmc: 0, type_line: "Basic Land — Forest" },
    ],
    addable_cards: ["Plains", "Island", "Swamp", "Mountain", "Forest"],
  };

  /** Wind Drake costs {2}{U} and Grizzly Bears {1}{G}: one colored pip a copy. */
  const registerLandViewSpells = () => registerFakeWorkspaceCards({
    "Wind Drake": { core_types: ["Creature"], mana_value: 3, colors: ["U"], pips: [0, 1, 0, 0, 0] },
    "Grizzly Bears": { core_types: ["Creature"], mana_value: 2, colors: ["G"], pips: [0, 0, 0, 0, 1] },
  });

  it("displays live deck basic counts beside color pip totals and decrements virtual before physical copies", async () => {
    registerLandViewSpells();
    let initial: DraftWorkspaceState = {
      ...createDraftWorkspaceState(),
      placements: {
        "u-spell": deckAtOrder(0),
        "u-spell-2": deckAtOrder(1),
        "g-spell": deckAtOrder(2),
        "g-spell-2": deckAtOrder(3),
        "g-spell-3": deckAtOrder(4),
        "phys-forest": deckAtOrder(5),
      },
    };
    initial = addVirtualBasic(initial, landView.pool, { name: "Forest", instanceId: "virt-forest" });
    initial = addVirtualBasic(initial, landView.pool, { name: "Island", instanceId: "virt-island-1" });
    initial = addVirtualBasic(initial, landView.pool, { name: "Island", instanceId: "virt-island-2" });

    render(<ReviewBuilder view={landView} initial={initial} />);
    await settleWorkspaceAnalysis();

    fireEvent.click(screen.getByRole("button", { name: "Add Lands" }));
    const picker = within(screen.getByRole("dialog", { name: "Add Lands" }));
    expect(picker.getByText("Pips")).toBeVisible();
    expect(picker.getByText("In Deck")).toBeVisible();

    const row = (name: string) => within(document.querySelector<HTMLElement>(`[data-land-row="${name}"]`)!);
    // Live counts reflect both virtual and physical copies already in Deck.
    expect(document.querySelector('[data-land-count="Island"]')).toHaveTextContent("2");
    expect(document.querySelector('[data-land-count="Forest"]')).toHaveTextContent("2");
    expect(document.querySelector('[data-land-count="Plains"]')).toHaveTextContent("0");
    expect(row("Plains").getByRole("button", { name: "Remove Plains" })).toBeDisabled();

    // Color pip totals appear beside each basic land row.
    expect(document.querySelector('[data-land-pips="Island"]')).toHaveTextContent("2");
    expect(document.querySelector('[data-land-pips="Forest"]')).toHaveTextContent("3");
    expect(document.querySelector('[data-land-pips="Plains"]')).toHaveTextContent("0");

    // Decrement Forest twice: first removes the virtual copy, second returns the drafted copy to Pool.
    fireEvent.click(row("Forest").getByRole("button", { name: "Remove Forest" }));
    await settleWorkspaceAnalysis();
    expect(document.querySelector('[data-land-count="Forest"]')).toHaveTextContent("1");
    expect(screen.getByRole("heading", { name: "Pool (0 cards)" })).toBeVisible();

    fireEvent.click(row("Forest").getByRole("button", { name: "Remove Forest" }));
    await settleWorkspaceAnalysis();
    expect(document.querySelector('[data-land-count="Forest"]')).toHaveTextContent("0");
    expect(row("Forest").getByRole("button", { name: "Remove Forest" })).toBeDisabled();
    expect(screen.getByRole("heading", { name: "Pool (1 card)" })).toBeVisible();

    // Increment Plains live inside the same dialog.
    fireEvent.click(row("Plains").getByRole("button", { name: "Add Plains" }));
    await settleWorkspaceAnalysis();
    expect(document.querySelector('[data-land-count="Plains"]')).toHaveTextContent("1");
    expect(row("Plains").getByRole("button", { name: "Remove Plains" })).toBeEnabled();
  });

  it("exposes Auto Lands top-level on desktop alongside Add Lands and displays Sources in Deck Stats", async () => {
    registerLandViewSpells();
    let initial: DraftWorkspaceState = {
      ...createDraftWorkspaceState(),
      placements: { "u-spell": deckAtOrder(0), "u-spell-2": deckAtOrder(1), "phys-forest": deckAtOrder(2) },
    };
    initial = addVirtualBasic(initial, landView.pool, { name: "Island", instanceId: "virt-island-1" });
    initial = addVirtualBasic(initial, landView.pool, { name: "Island", instanceId: "virt-island-2" });
    const suggestLands = vi.fn();

    render(<ReviewBuilder view={landView} initial={initial} suggestLands={suggestLands} />);
    await settleWorkspaceAnalysis();

    const controls = screen.getByRole("button", { name: "Deck Stats" }).closest<HTMLElement>("[data-desktop-deck-controls]")!;
    expect(Array.from(controls.querySelectorAll("button")).map((button) => button.textContent))
      .toEqual(["Add Lands", "Auto Lands", "Deck Stats", "Export", "Sample Hand", "Clear deck"]);
    fireEvent.click(within(controls).getByRole("button", { name: "Auto Lands" }));
    expect(suggestLands).toHaveBeenCalledOnce();

    fireEvent.click(within(controls).getByRole("button", { name: "Deck Stats" }));
    const statsDialog = screen.getByRole("dialog", { name: "Deck Stats" });
    const [manaTable] = within(statsDialog).getAllByRole("table");
    expect(within(manaTable).getAllByRole("columnheader").map((th) => th.textContent))
      .toEqual(["Mana Color", "Count in Cost", "Sources"]);
    const tableRowByColor = (color: string) =>
      within(manaTable).getAllByRole("row").slice(1)
        .find((tr) => tr.querySelector("th")?.textContent?.trim() === color) as HTMLElement;
    expect(within(tableRowByColor("U")).getAllByRole("cell").map((td) => td.textContent)).toEqual(["2", "2"]);
    expect(within(tableRowByColor("G")).getAllByRole("cell").map((td) => td.textContent)).toEqual(["0", "1"]);
  });

  // A Custom-only cube that authorizes Island alone: the drafted Forest can go
  // back to the Pool, but no Forest can be added -- before the card details
  // arrive as well as after.
  it("lists a drafted basic the event does not let the player add, with removal only", async () => {
    registerLandViewSpells();
    analysisControl.mode = "hold";
    const view = { ...landView, addable_cards: ["Island"] };
    render(<ReviewBuilder view={view} initial={{
      ...createDraftWorkspaceState(),
      placements: { "g-spell": deckAtOrder(0), "g-spell-2": deckAtOrder(1), "phys-forest": deckAtOrder(2) },
    }} />);
    await settleWorkspaceAnalysis();
    fireEvent.click(screen.getByRole("button", { name: "Add Cards" }));
    const count = (name: string) => document.querySelector(`[data-land-count="${name}"]`);
    const expectRows = () => {
      expect([...document.querySelectorAll("[data-land-row]")].map((row) => row.getAttribute("data-land-row")))
        .toEqual(["Island", "Forest"]);
      expect(count("Forest")).toHaveTextContent("1");
      expect(screen.getByRole("button", { name: "Add Forest" })).toBeDisabled();
      expect(screen.getByRole("button", { name: "Remove Forest" })).toBeEnabled();
      expect(screen.getByRole("button", { name: "Add Island" })).toBeEnabled();
    };
    expectRows();

    analysisControl.mode = "answer";
    await act(async () => {
      for (const release of analysisControl.held.splice(0)) release();
    });
    await settleWorkspaceAnalysis();
    expectRows();
    expect(document.querySelector('[data-land-pips="Forest"]')).toHaveTextContent("2");

    fireEvent.click(screen.getByRole("button", { name: "Remove Forest" }));
    await settleWorkspaceAnalysis();
    expect(count("Forest")).toBeNull();
    expect(screen.getByRole("heading", { name: "Deck (2 cards)" })).toBeVisible();
  });

  // A multicolor nonbasic land labels each pip total with its own color, so a
  // Savannah row (White 1, Green 2) cannot be read as two unlabeled totals.
  it("labels each pip total with its color for a multicolor nonbasic land", async () => {
    registerFakeWorkspaceCards({
      "Silvercoat Lion": { core_types: ["Creature"], mana_value: 2, colors: ["W"], pips: [1, 0, 0, 0, 0] },
      "Grizzly Bears": { core_types: ["Creature"], mana_value: 2, colors: ["G"], pips: [0, 0, 0, 0, 1] },
      Savannah: { core_types: ["Land"], subtypes: ["Forest", "Plains"] },
    });
    const view: BuilderView = {
      ...TEST_VIEW,
      pool: [
        { ...TEST_VIEW.pool[0], instance_id: "phys-silver", name: "Silvercoat Lion", colors: ["W"], cmc: 2, type_line: "Creature — Cat" },
        { ...TEST_VIEW.pool[0], instance_id: "phys-bear-1", name: "Grizzly Bears", colors: ["G"], cmc: 2, type_line: "Creature — Bear" },
        { ...TEST_VIEW.pool[0], instance_id: "phys-bear-2", name: "Grizzly Bears", colors: ["G"], cmc: 2, type_line: "Creature — Bear" },
        { ...TEST_VIEW.pool[0], instance_id: "phys-savannah", name: "Savannah", colors: [], cmc: 0, type_line: "Land — Forest, Plains" },
      ],
      addable_cards: ["Plains", "Island", "Savannah"],
    };
    const initial: DraftWorkspaceState = {
      ...createDraftWorkspaceState(),
      placements: {
        "phys-silver": deckAtOrder(0),
        "phys-bear-1": deckAtOrder(1),
        "phys-bear-2": deckAtOrder(2),
        "phys-savannah": deckAtOrder(3),
      },
    };
    render(<ReviewBuilder view={view} initial={initial} />);
    await settleWorkspaceAnalysis();

    fireEvent.click(screen.getByRole("button", { name: "Add Lands" }));
    const row = document.querySelector<HTMLElement>('[data-land-row="Savannah"]')!;
    const pips = [...row.querySelectorAll<HTMLElement>("[data-land-pip]")];
    const draftT = i18next.getFixedT(null, "draft");
    const visibleText = (el: HTMLElement) => [...el.childNodes]
      .filter((node) => !(node instanceof HTMLElement && node.classList.contains("sr-only")))
      .map((node) => node.textContent ?? "")
      .join("");
    const accessibleText = (el: HTMLElement) => [...el.childNodes]
      .filter((node) => !(node instanceof HTMLElement && node.getAttribute("aria-hidden") === "true"))
      .map((node) => node.textContent ?? "")
      .join("");
    expect(pips.map((entry) => entry.getAttribute("data-land-pip"))).toEqual(["0", "4"]);
    // Generic spans do not carry aria-label; screen readers read the sr-only
    // localized color prefix + count while visual users see the mana symbol + count.
    expect(pips[0].hasAttribute("aria-label")).toBe(false);
    expect(pips[1].hasAttribute("aria-label")).toBe(false);
    expect(visibleText(pips[0])).toBe("W1");
    expect(accessibleText(pips[0])).toBe(`${draftT("pool.groups.white")} 1`);
    expect(visibleText(pips[1])).toBe("G2");
    expect(accessibleText(pips[1])).toBe(`${draftT("pool.groups.green")} 2`);
  });

  // CR 205.4c: a drafted Snow-Covered Wastes is recognized by the stateless
  // workspace policy even while card details are loading or unavailable, so
  // the dialog lists it with Remove enabled and Add disabled.
  it.each(["hold", "fail"] as const)(
    "lists a drafted Snow-Covered Wastes for removal when card details are unavailable (%s)",
    async (mode) => {
      analysisControl.mode = mode;
      const snowWastes = {
        ...TEST_VIEW.pool[0],
        instance_id: "phys-snow-wastes",
        name: "Snow-Covered Wastes",
        type_line: "",
      };
      const view: BuilderView = {
        ...TEST_VIEW,
        pool: [snowWastes],
        addable_cards: ["Island"],
      };
      render(<ReviewBuilder view={view} initial={{
        ...createDraftWorkspaceState(),
        placements: { "phys-snow-wastes": deckAtOrder(0) },
      }} />);
      await settleWorkspaceAnalysis();

      fireEvent.click(screen.getByRole("button", { name: "Add Cards" }));
      const count = (name: string) => document.querySelector(`[data-land-count="${name}"]`);
      expect([...document.querySelectorAll("[data-land-row]")].map((row) => row.getAttribute("data-land-row")))
        .toEqual(["Island", "Snow-Covered Wastes"]);
      expect(count("Snow-Covered Wastes")).toHaveTextContent("1");
      expect(screen.getByRole("button", { name: "Add Snow-Covered Wastes" })).toBeDisabled();
      expect(screen.getByRole("button", { name: "Remove Snow-Covered Wastes" })).toBeEnabled();

      fireEvent.click(screen.getByRole("button", { name: "Remove Snow-Covered Wastes" }));
      await settleWorkspaceAnalysis();
      expect(count("Snow-Covered Wastes")).toBeNull();
      expect(screen.getByRole("heading", { name: "Deck (0 cards)" })).toBeVisible();
    },
  );

  // CR 205.4c: a cube guest without a local card database learns which drafted
  // lands are basic from the host. draft-core recorded this pool as it published
  // it for a guest's seat (crates/draft-core/src/cube.rs,
  // `a_cube_guests_published_pool_carries_each_land_classification`). It reaches
  // the builder through the production host, draft wire and guest, so a
  // classification lost at any of them fails here or there. The carried fields
  // are asserted because the picker also knows Snow-Covered Wastes by name; no
  // fake card database entry is registered for either basic.
  it.each(["hold", "fail"] as const)(
    "lists a cube guest's drafted Barry's Land and Snow-Covered Wastes as the host delivered them, without a card database (%s)",
    async (mode) => {
      analysisControl.mode = mode;
      const published = await deliverViewToDraftGuest({
        ...TEST_VIEW,
        ...cubeGuestLandsView as Pick<BuilderView, "pool" | "addable_cards">,
      });
      expect(published).toHaveLength(2);
      for (const delivered of published) {
        expect(Object.fromEntries(delivered.pool.map((card) => [card.name, card.land_kind]))).toEqual({
          "Barry's Land": "basic",
          "Snow-Covered Wastes": "basic",
          Savannah: "nonbasic",
        });
      }
      const view = published[1];
      const id = (name: string) => view.pool.find((card) => card.name === name)!.instance_id;
      const [barryId, wastesId, savannahId] = ["Barry's Land", "Snow-Covered Wastes", "Savannah"].map(id);
      render(<ReviewBuilder view={view} initial={{
        ...createDraftWorkspaceState(),
        placements: {
          [barryId]: deckAtOrder(0),
          [wastesId]: deckAtOrder(1),
          [savannahId]: deckAtOrder(2),
        },
      }} />);
      await settleWorkspaceAnalysis();
      const inZone = (zone: "deck" | "sideboard", id: string) =>
        document.querySelector(`[data-zone="${zone}"] [data-instance-id="${id}"]`);

      fireEvent.click(screen.getByRole("button", { name: "Add Cards" }));
      const count = (name: string) => document.querySelector(`[data-land-count="${name}"]`);
      expect([...document.querySelectorAll("[data-land-row]")].map((row) => row.getAttribute("data-land-row")))
        .toEqual(["Island", "Barry's Land", "Snow-Covered Wastes"]);
      expect(count("Barry's Land")).toHaveTextContent("1");
      expect(count("Snow-Covered Wastes")).toHaveTextContent("1");
      expect(screen.getByRole("button", { name: "Add Barry's Land" })).toBeDisabled();
      expect(screen.getByRole("button", { name: "Remove Barry's Land" })).toBeEnabled();
      expect(screen.getByRole("button", { name: "Add Snow-Covered Wastes" })).toBeDisabled();
      expect(screen.getByRole("button", { name: "Remove Snow-Covered Wastes" })).toBeEnabled();

      fireEvent.click(screen.getByRole("button", { name: "Remove Barry's Land" }));
      await settleWorkspaceAnalysis();
      expect(count("Barry's Land")).toBeNull();
      expect(inZone("sideboard", barryId)).not.toBeNull();
      expect(inZone("deck", barryId)).toBeNull();
      expect(inZone("deck", wastesId)).not.toBeNull();
      expect(screen.getByRole("heading", { name: "Deck (2 cards)" })).toBeVisible();

      fireEvent.click(screen.getByRole("button", { name: "Remove Snow-Covered Wastes" }));
      await settleWorkspaceAnalysis();
      expect(count("Snow-Covered Wastes")).toBeNull();
      expect(inZone("sideboard", wastesId)).not.toBeNull();
      expect(inZone("deck", wastesId)).toBeNull();
      expect(inZone("deck", savannahId)).not.toBeNull();
      expect(screen.getByRole("heading", { name: "Deck (1 card)" })).toBeVisible();
    },
  );

  // Pip totals sit beside live Deck counts, so holding back deck analysis after
  // adding or removing a spell withholds the old pip total, indicates loading,
  // and keeps the dialog rows and buttons usable.
  it("withholds stale pip totals and shows loading while analysis is pending after adding and removing a spell", async () => {
    registerFakeWorkspaceCards({
      "Walking Corpse": { core_types: ["Creature"], subtypes: ["Zombie"], mana_value: 2, colors: ["B"], pips: [0, 0, 1, 0, 0] },
    });
    const view: BuilderView = {
      ...TEST_VIEW,
      pool: [],
      addable_cards: ["Swamp", "Walking Corpse"],
    };
    render(<ReviewBuilder view={view} initial={createDraftWorkspaceState()} />);
    await settleWorkspaceAnalysis();

    fireEvent.click(screen.getByRole("button", { name: "Add Cards" }));
    const picker = within(screen.getByRole("dialog", { name: "Add Cards" }));
    expect(document.querySelector('[data-land-count="Walking Corpse"]')).toHaveTextContent("0");
    expect(document.querySelector('[data-land-pips="Swamp"]')).toHaveTextContent("0");
    expect(document.querySelector("[data-picker-pips-pending]")).toBeNull();

    // Hold back analysis and add Walking Corpse: count updates immediately while
    // Swamp's pip cell never displays the stale 0 as current.
    analysisControl.mode = "hold";
    fireEvent.click(picker.getByRole("button", { name: "Add Walking Corpse" }));
    expect(document.querySelector('[data-land-count="Walking Corpse"]')).toHaveTextContent("1");
    expect(document.querySelector('[data-land-pips="Swamp"]')).toHaveTextContent("—");
    expect(document.querySelector('[data-land-pips="Swamp"]')).toHaveAttribute("aria-busy", "true");
    expect(document.querySelector("[data-picker-pips-pending]")).toHaveTextContent("Reading deck statistics...");

    // Rows and buttons stay usable while pips are loading.
    expect(picker.getByRole("button", { name: "Add Swamp" })).toBeEnabled();
    expect(picker.getByRole("button", { name: "Remove Walking Corpse" })).toBeEnabled();
    fireEvent.click(picker.getByRole("button", { name: "Add Swamp" }));
    expect(document.querySelector('[data-land-count="Swamp"]')).toHaveTextContent("1");
    expect(document.querySelector('[data-land-pips="Swamp"]')).toHaveTextContent("—");

    // Release analysis: current pip total (1) arrives and loading notice clears.
    analysisControl.mode = "answer";
    await act(async () => {
      for (const release of analysisControl.held.splice(0)) release();
    });
    await settleWorkspaceAnalysis();
    expect(document.querySelector('[data-land-pips="Swamp"]')).toHaveTextContent("1");
    expect(document.querySelector('[data-land-pips="Swamp"]')).not.toHaveAttribute("aria-busy");
    expect(document.querySelector("[data-picker-pips-pending]")).toBeNull();

    // Hold back analysis again and remove Walking Corpse: count drops to 0
    // immediately while Swamp never shows the stale 1 as current.
    analysisControl.mode = "hold";
    fireEvent.click(picker.getByRole("button", { name: "Remove Walking Corpse" }));
    expect(document.querySelector('[data-land-count="Walking Corpse"]')).toHaveTextContent("0");
    expect(document.querySelector('[data-land-pips="Swamp"]')).toHaveTextContent("—");
    expect(document.querySelector('[data-land-pips="Swamp"]')).toHaveAttribute("aria-busy", "true");
    expect(document.querySelector("[data-picker-pips-pending]")).toHaveTextContent("Reading deck statistics...");
    expect(picker.getByRole("button", { name: "Remove Swamp" })).toBeEnabled();

    analysisControl.mode = "answer";
    await act(async () => {
      for (const release of analysisControl.held.splice(0)) release();
    });
    await settleWorkspaceAnalysis();
    expect(document.querySelector('[data-land-pips="Swamp"]')).toHaveTextContent("0");
    expect(document.querySelector("[data-picker-pips-pending]")).toBeNull();
  });

  it("provides Undo for Suggest Deck that restores the prior workspace and commander designation", async () => {
    const cmdView: BuilderView = { ...COMMANDER_VIEW, min_deck_size: 3 };
    const initial: DraftWorkspaceState = {
      ...createDraftWorkspaceState(),
      placements: { "card-1": deckAtOrder(0), "cmd-1": deckAtOrder(1), "cmd-3": deckAtOrder(2) },
    };
    engineCandidates.mockResolvedValue(["Vehicle Commander", "Second Commander"]);
    const submit = vi.fn();
    const suggestDeck = vi.fn(async ({ workspace, install }: ReviewInstall) => {
      // Suggest Deck overwrites the deck with only card-1 and a basic Island, dropping cmd-1.
      const replaced = addVirtualBasic({
        ...workspace,
        placements: {
          "card-1": deckAtOrder(0),
          "cmd-1": { zone: "sideboard", row: 0, column: 0, order: 0 },
          "cmd-3": { zone: "sideboard", row: 0, column: 0, order: 1 },
        },
        virtualBasics: [],
      }, cmdView.pool, { name: "Island", instanceId: "suggested-island" });
      install(replaced);
    });

    const { rerender } = render(<ReviewBuilder view={cmdView} initial={initial} suggestDeck={suggestDeck} submit={submit} />);
    await settleWorkspaceAnalysis();

    const commanderScope = () => within(screen.getByRole("heading", { name: "Commander" }).closest("section")!);
    fireEvent.click(await screen.findByRole("button", { name: "Vehicle Commander" }));
    await waitFor(() => expect(commanderScope().queryAllByRole("button", { name: "Remove" })).toHaveLength(1));

    await act(async () => {
      fireEvent.click(screen.getByRole("button", { name: "Suggest Deck" }));
    });
    await settleWorkspaceAnalysis();
    expect(screen.getByRole("heading", { name: "Deck (2 cards)" })).toBeVisible();
    await waitFor(() => expect(commanderScope().queryAllByRole("button", { name: "Remove" })).toHaveLength(0));
    expect(screen.getByRole("button", { name: "Undo" })).toBeVisible();
    expect(screen.getByRole("button", { name: "Undo" }).closest('[role="status"]'))
      .toHaveTextContent("Deck suggested");

    // Undo survives a view re-broadcast with the same drafted pool.
    const rebroadcast: BuilderView = {
      ...cmdView,
      seats: [...cmdView.seats],
      pool: cmdView.pool.map((card) => ({ ...card })),
    };
    rerender(<ReviewBuilder view={rebroadcast} initial={initial} suggestDeck={suggestDeck} submit={submit} />);
    expect(screen.getByRole("button", { name: "Undo" })).toBeVisible();

    fireEvent.click(screen.getByRole("button", { name: "Undo" }));
    await settleWorkspaceAnalysis();
    expect(screen.queryByRole("button", { name: "Undo" })).toBeNull();
    expect(screen.getByRole("heading", { name: "Deck (3 cards)" })).toBeVisible();
    await waitFor(() => expect(commanderScope().queryAllByRole("button", { name: "Remove" })).toHaveLength(1));
    expect(commanderScope().getAllByRole("button", { name: "Remove" }).map((remove) => remove.previousElementSibling?.textContent)).toEqual(["Vehicle Commander"]);

    const submitButton = screen.getByRole("button", { name: "Submit Deck" });
    await waitFor(() => expect(submitButton).toBeEnabled());
    fireEvent.click(submitButton);
    expect(submit).toHaveBeenCalledWith(["Vehicle Commander"]);
    engineCandidates.mockReset();
  });

  it("retires Suggest Deck Undo after a subsequent manual edit and keeps it when Undo is refused", async () => {
    const initial: DraftWorkspaceState = {
      ...createDraftWorkspaceState(),
      placements: { "u-spell": deckAtOrder(0) },
    };
    const suggestDeck = vi.fn(async ({ workspace, install }: ReviewInstall) => {
      install(addVirtualBasic(workspace, landView.pool, { name: "Island", instanceId: "suggested-island" }));
    });
    let allowTransaction = false;
    render(
      <ReviewBuilder
        view={landView}
        initial={initial}
        suggestDeck={suggestDeck}
        transaction={() => allowTransaction}
      />,
    );
    await settleWorkspaceAnalysis();

    await act(async () => {
      fireEvent.click(screen.getByRole("button", { name: "Suggest Deck" }));
    });
    await settleWorkspaceAnalysis();
    expect(screen.getByRole("button", { name: "Undo" })).toBeVisible();

    // A refused Undo keeps the banner intact.
    fireEvent.click(screen.getByRole("button", { name: "Undo" }));
    expect(screen.getByRole("button", { name: "Undo" })).toBeVisible();

    // Adding a land manually retires Suggest Deck's Undo.
    fireEvent.click(screen.getByRole("button", { name: "Add Lands" }));
    fireEvent.click(within(screen.getByRole("dialog", { name: "Add Lands" })).getByRole("button", { name: "Add Plains" }));
    await settleWorkspaceAnalysis();
    expect(screen.queryByRole("button", { name: "Undo" })).toBeNull();
    allowTransaction = true;
  });

  it("does not misattribute a granted filler removal as Suggest Deck Undo while Suggest Deck is in flight", async () => {
    const grantedView: BuilderView = {
      ...COMMANDER_VIEW,
      addable_cards: ["Island"],
      grantable_commander_fillers: [{ card_name: "The Prismatic Piper", max_copies: 1 }],
    };
    const initial = addVirtualBasic(
      { ...createDraftWorkspaceState(), placements: { "card-1": deckAtOrder(0) } },
      grantedView.pool,
      { name: "The Prismatic Piper", instanceId: "piper-1" },
    );
    let resolveSuggest!: () => void;
    const suggestDeck = vi.fn(() => new Promise<void>((resolve) => { resolveSuggest = resolve; }));

    render(<ReviewBuilder view={grantedView} initial={initial} suggestDeck={suggestDeck} />);
    await settleWorkspaceAnalysis();

    fireEvent.click(screen.getByRole("button", { name: "Suggest Deck" }));
    expect(suggestDeck).toHaveBeenCalledOnce();

    // Removing a granted filler while Suggest Deck is pending changes the workspace, but the suggestion installs nothing.
    fireEvent.click(screen.getByRole("button", { name: "Remove The Prismatic Piper" }));
    await act(async () => resolveSuggest());
    await settleWorkspaceAnalysis();
    expect(screen.queryByRole("button", { name: "Undo" })).toBeNull();
  });

  it("shows Suggest Deck Undo in the tablet-portrait dock while the Deck drawer stays collapsed", async () => {
    const initial: DraftWorkspaceState = {
      ...createDraftWorkspaceState(),
      placements: { "u-spell": deckAtOrder(0) },
    };
    const suggestDeck = vi.fn(async ({ workspace, install }: ReviewInstall) => {
      install(addVirtualBasic(workspace, landView.pool, { name: "Island", instanceId: "suggested-island" }));
    });
    const { container } = render(
      <ReviewBuilder view={landView} initial={initial} suggestDeck={suggestDeck} layout="tablet-portrait" />,
    );
    await settleWorkspaceAnalysis();

    const dock = container.querySelector<HTMLElement>("[data-tablet-builder-dock]")!;
    await act(async () => {
      fireEvent.click(within(dock).getByRole("button", { name: "Suggest Deck" }));
    });
    await settleWorkspaceAnalysis();

    // Even with the Deck drawer collapsed, Undo is visible in the dock (and never duplicated).
    expect(within(dock).getByRole("button", { name: "Undo" })).toBeVisible();
    expect(screen.getAllByRole("button", { name: "Undo" })).toHaveLength(1);
    expect(within(dock).getByRole("button", { name: "Undo" }).closest('[role="status"]'))
      .toHaveTextContent("Deck suggested");

    fireEvent.click(within(dock).getByRole("button", { name: "Undo" }));
    await settleWorkspaceAnalysis();
    expect(screen.queryByRole("button", { name: "Undo" })).toBeNull();
  });
});

describe("review: the builder's layouts read the engine's Deck listing", () => {
  afterEach(() => localStorage.clear());
  const drake = TEST_VIEW.pool[0];
  const seat = { ...drake, instance_id: "seat", name: "Seat of the Synod", colors: [], cmc: 0, type_line: "Artifact Land" };
  const arbor = { ...drake, instance_id: "arbor", name: "Dryad Arbor", colors: ["G"], cmc: 0, type_line: "Land Creature — Forest Dryad" };
  const bears = { ...drake, instance_id: "bears", name: "Grizzly Bears", colors: ["G"], cmc: 2, type_line: "Creature — Bear" };
  const wilds = { ...drake, instance_id: "wilds", name: "Evolving Wilds", colors: [], cmc: 0, type_line: "Land" };
  const entry = (card: typeof drake) => ({ card, count: 1, instance_ids: [card.instance_id] });
  // The engine's pool groups: its EXCLUSIVE type groups put an artifact land
  // under Artifact and a land creature under Creature.
  const view: BuilderView = {
    ...TEST_VIEW,
    pool: [drake, seat, arbor, bears, wilds],
    pool_groups: {
      ...TEST_VIEW.pool_groups,
      type_groups: [
        { kind: "creature", total: 3, cards: [entry(drake), entry(arbor), entry(bears)] },
        { kind: "artifact", total: 1, cards: [entry(seat)] },
        { kind: "land", total: 1, cards: [entry(wilds)] },
      ],
      workspace_row_classification: {
        creature_instance_ids: ["card-1", "arbor", "bears"],
        noncreature_instance_ids: ["seat", "wilds"],
      },
    },
  };
  const stacksPreferences = () => {
    const defaults = createDefaultDraftWorkspacePreferences();
    return {
      ...defaults,
      builderLayout: "stacks" as const,
      deck: { ...defaults.deck, sort: "cmc" as const, order: "color" as const, rows: "two" as const, columnCount: 7 },
    };
  };
  function Builder({ placements, preferences, responsiveLayout = "desktop", viewOverride }: {
    placements: DraftWorkspaceState["placements"];
    preferences: ReturnType<typeof createDefaultDraftWorkspacePreferences>;
    responsiveLayout?: "desktop" | "phone-portrait";
    viewOverride?: DraftPlayerView;
  }) {
    const [workspace, setWorkspace] = useState<DraftWorkspaceState>({ schemaVersion: 1, placements, virtualBasics: [] });
    const [layout, setLayout] = useState(preferences);
    return (
      <LimitedDeckBuilder
        local={{
          view: viewOverride ?? view,
          workspace,
          preferences: layout,
          interactionLocked: false,
          onWorkspaceChange: setWorkspace,
          onPreferencesChange: setLayout,
          onSubmitDeck: () => {},
          onWorkspaceTransaction: (next) => { setWorkspace(next); return next; },
          onAddBasicLand: () => {},
          onRemoveBasicLand: () => {},
        }}
        responsiveLayout={responsiveLayout}
      />
    );
  }
  const placed = (deck: readonly string[]) => Object.fromEntries(view.pool.map(({ instance_id }, order) => [
    instance_id,
    { zone: deck.includes(instance_id) ? "deck" as const : "sideboard" as const, row: 0, column: 0, order },
  ]));
  const rowFor = (container: HTMLElement, instanceId: string) => [
    ...container.querySelectorAll<HTMLElement>("[data-deck-row-instance-ids]"),
  ].find((element) => element.dataset.deckRowInstanceIds?.split(" ").includes(instanceId));

  it("lists a multi-type land among the lands in every layout, never among the spells", async () => {
    const deck = ["seat", "arbor", "bears"];
    const { container, unmount } = render(<Builder
      placements={placed(deck)}
      preferences={{ ...createDefaultDraftWorkspacePreferences(), builderLayout: "list" }}
    />);
    await settleWorkspaceAnalysis();
    const rail = screen.getByRole("complementary", { name: "Deck" });
    const section = (name: string) => within(rail).getByRole("region", { name });
    // CR 300.2a: an artifact land and a land creature are played only as lands.
    expect(within(section("Lands")).getByRole("button", { name: "Move Seat of the Synod to Pool" })).toBeInTheDocument();
    expect(within(section("Lands")).getByRole("button", { name: "Move Dryad Arbor to Pool" })).toBeInTheDocument();
    expect(within(section("Creatures")).queryByRole("button", { name: "Move Dryad Arbor to Pool" })).toBeNull();
    expect(within(rail).queryByRole("region", { name: "Noncreature spells" })).toBeNull();
    expect(section("Lands")).toHaveTextContent("Lands (2)");
    expect(container.querySelector("[data-builder-layout='list'] [data-zone='deck']")).toBeNull();
    unmount();

    // Stacks keeps them out of its spell stacks and lists them in its rail.
    const stacks = render(<Builder placements={placed(deck)} preferences={stacksPreferences()} />);
    await settleWorkspaceAnalysis();
    const board = stacks.container.querySelector<HTMLElement>("[data-builder-layout='stacks'] [data-zone='deck']")!;
    expect(board.querySelector('[data-instance-id="seat"]')).toBeNull();
    expect(board.querySelector('[data-instance-id="arbor"]')).toBeNull();
    expect(board.querySelector('[data-instance-id="bears"]')).toBeInTheDocument();
    const otherLands = stacks.container.querySelector<HTMLElement>("[data-stacks-other-lands]")!;
    expect(within(otherLands).getByRole("button", { name: "Move Seat of the Synod to Pool" })).toBeInTheDocument();
    expect(within(otherLands).getByRole("button", { name: "Move Dryad Arbor to Pool" })).toBeInTheDocument();
  });

  function expectMoveAnnouncement(container: HTMLElement, message: string) {
    const moves = [...container.querySelectorAll('[aria-live="polite"]')]
      .map((region) => region.textContent).filter((text) => text?.startsWith("Moved "));
    expect(moves).toEqual([message]);
  }

  it.each([
    ["list", "card-1", "Moved Wind Drake to Deck (List)."],
    ["inspector", "card-1", "Moved Wind Drake to Deck (Inspector)."],
    ["stacks", "wilds", "Moved Evolving Wilds to Deck (Lands)."],
    ["drawer", "card-1", "Moved Wind Drake to Deck (Drawer)."],
  ] as const)("announces the actual Deck destination on Pool activation in %s", async (layout, id, message) => {
    const defaults = createDefaultDraftWorkspacePreferences();
    const { container } = render(<Builder
      placements={placed(["bears"])}
      preferences={layout === "drawer" ? { ...defaults, phoneBuilderLayout: "drawer" }
        : layout === "stacks" ? stacksPreferences() : { ...defaults, builderLayout: layout }}
      responsiveLayout={layout === "drawer" ? "phone-portrait" : "desktop"}
    />);
    await settleWorkspaceAnalysis();
    const selector = `[data-zone="sideboard"] [data-instance-id="${id}"] > button`;
    fireEvent.click(container.querySelector(selector)!);
    await settleWorkspaceAnalysis();
    expect(container.querySelector(selector)).toBeNull();
    expectMoveAnnouncement(container, message);
    if (layout === "drawer") {
      expect(screen.getByRole("button", { name: "View deck" })).not.toHaveFocus();
    } else {
      expect(rowFor(container, id)).toBeVisible();
      expect(rowFor(container, id)).not.toHaveFocus();
    }
  });

  it("gives a copy moved into the List Deck by keyboard its list row's focus", async () => {
    const { container } = render(<Builder
      placements={placed(["bears"])}
      preferences={{ ...createDefaultDraftWorkspacePreferences(), builderLayout: "list" }}
    />);
    await settleWorkspaceAnalysis();
    const card = container.querySelector<HTMLButtonElement>('[data-zone="sideboard"] [data-instance-id="card-1"] > button')!;
    card.focus();
    fireEvent.keyDown(card, { key: "ArrowRight", ctrlKey: true, shiftKey: true });
    await settleWorkspaceAnalysis();
    expect(rowFor(container, "card-1")).toHaveAccessibleName("Move Wind Drake to Pool");
    expect(rowFor(container, "card-1")).toHaveFocus();
    expectMoveAnnouncement(container, "Moved Wind Drake to Deck (List).");
  });

  it("reveals and focuses a keyboard move from Inspector Stats", async () => {
    const { container } = render(<Builder placements={placed(["bears"])}
      preferences={{ ...createDefaultDraftWorkspacePreferences(), builderLayout: "inspector" }} />);
    await settleWorkspaceAnalysis();
    fireEvent.click(screen.getByRole("tab", { name: "Stats" }));
    expect(rowFor(container, "bears")).toBeUndefined();
    const card = container.querySelector<HTMLButtonElement>('[data-zone="sideboard"] [data-instance-id="card-1"] > button')!;
    card.focus();
    fireEvent.keyDown(card, { key: "ArrowRight", ctrlKey: true, shiftKey: true });
    await settleWorkspaceAnalysis();
    expect(rowFor(container, "card-1")).toBeVisible();
    expect(rowFor(container, "card-1")).toHaveFocus();
    expectMoveAnnouncement(container, "Moved Wind Drake to Deck (Inspector).");
  });

  it("gives a land moved into the Stacks Deck by keyboard its rail row's focus", async () => {
    const { container } = render(<Builder placements={placed(["bears"])} preferences={stacksPreferences()} />);
    await settleWorkspaceAnalysis();
    const land = container.querySelector<HTMLButtonElement>('[data-zone="sideboard"] [data-instance-id="wilds"] > button')!;
    land.focus();
    fireEvent.keyDown(land, { key: "ArrowUp", ctrlKey: true, shiftKey: true });
    await settleWorkspaceAnalysis();
    expect(container.querySelector('[data-zone="deck"] [data-instance-id="wilds"]')).toBeNull();
    const row = rowFor(container, "wilds");
    expect(container.querySelector("[data-stacks-other-lands]")).toContainElement(row!);
    expect(row).toHaveFocus();
    expectMoveAnnouncement(container, "Moved Evolving Wilds to Deck (Lands).");
  });

  it("gives a copy moved into the phone Drawer's Deck by keyboard the drawer toggle's focus", async () => {
    const { container } = render(<Builder
      placements={placed(["bears"])}
      preferences={{ ...createDefaultDraftWorkspacePreferences(), phoneBuilderLayout: "drawer" }}
      responsiveLayout="phone-portrait"
    />);
    await settleWorkspaceAnalysis();
    const card = container.querySelector<HTMLButtonElement>('[data-zone="sideboard"] [data-instance-id="card-1"] > button')!;
    card.focus();
    fireEvent.keyDown(card, { key: "ArrowUp", ctrlKey: true, shiftKey: true });
    await settleWorkspaceAnalysis();
    expect(container.querySelector('[data-zone="sideboard"] [data-instance-id="card-1"]')).toBeNull();
    expect(screen.getByRole("button", { name: "View deck" })).toHaveFocus();
    expectMoveAnnouncement(container, "Moved Wind Drake to Deck (Drawer).");
  });

  it("returns focus to the Settings button on screen after a layout chosen in Settings moved it", async () => {
    render(<Builder placements={placed(["bears"])} preferences={createDefaultDraftWorkspacePreferences()} />);
    await settleWorkspaceAnalysis();
    const opener = screen.getByRole("button", { name: "Layout settings" });
    opener.focus();
    fireEvent.click(opener);
    fireEvent.click(screen.getByRole("button", { name: "Choose Boards" }));
    expect(document.querySelector("[data-builder-layout='boards']")).toBeInTheDocument();
    expect(opener.isConnected).toBe(false);
    fireEvent.click(screen.getByRole("button", { name: "Close settings" }));
    expect(screen.queryByRole("dialog", { name: "Settings" })).toBeNull();
    expect(screen.getByRole("button", { name: "Layout settings" })).toHaveFocus();
  });

  it("shows Clear's feedback and Undo once in the desktop Stacks layout", async () => {
    render(<Builder placements={placed(["card-1", "bears"])} preferences={stacksPreferences()} />);
    await settleWorkspaceAnalysis();
    fireEvent.click(screen.getByRole("button", { name: "Clear deck" }));
    expect(screen.getAllByRole("button", { name: "Undo" })).toHaveLength(1);
    expect(screen.getAllByText(/returned 2 cards to pool/i)).toHaveLength(1);
  });

  it("opens the Draft Log modal from the deck builder and restores focus on close", async () => {
    const viewWithLog: DraftPlayerView = {
      ...view,
      draft_log: {
        visibility: "OwnSeatUntilComplete",
        seats: [
          {
            seat_index: 0,
            packs: [
              {
                pack_number: 0,
                picks: [
                  {
                    pack_number: 0,
                    pick_number: 0,
                    pack_cards: [
                      { instance_id: "card-1", picked: true },
                      { instance_id: "bears", picked: false },
                    ],
                    picked_instance_ids: ["card-1"],
                  },
                ],
              },
            ],
          },
        ],
        cards: {
          "card-1": view.pool.find((c) => c.instance_id === "card-1")!,
          bears: view.pool.find((c) => c.instance_id === "bears")!,
        },
      },
    };
    render(<Builder viewOverride={viewWithLog} placements={placed(["card-1"])} preferences={createDefaultDraftWorkspacePreferences()} />);
    await settleWorkspaceAnalysis();
    const button = screen.getByRole("button", { name: "Draft Log" });
    button.focus();
    fireEvent.click(button);
    await act(() => new Promise<number>(requestAnimationFrame));
    const dialog = screen.getByRole("dialog", { name: "Draft Log" });
    expect(within(dialog).getByText("Pack 1, Pick 1")).toBeInTheDocument();
    expect(within(dialog).getByRole("button", { name: "Close" })).toHaveFocus();
    fireEvent.click(within(dialog).getByRole("button", { name: "Close" }));
    expect(screen.queryByRole("dialog", { name: "Draft Log" })).toBeNull();
    expect(button).toHaveFocus();
  });

  it("omits the Draft Log button when view.draft_log is absent", async () => {
    render(<Builder placements={placed(["card-1"])} preferences={createDefaultDraftWorkspacePreferences()} />);
    await settleWorkspaceAnalysis();
    expect(screen.queryByRole("button", { name: "Draft Log" })).toBeNull();
  });
});
