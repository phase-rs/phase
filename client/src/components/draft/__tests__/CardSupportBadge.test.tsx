import { useState } from "react";
import { act, cleanup, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import type {
  DraftCardInstance,
  DraftPlayerView,
  DraftPoolGroups,
  SeatPublicView,
  SharedStackView,
} from "../../../adapter/draft-adapter";
import type { DeckCompatibilityResult, UnsupportedCard } from "../../../services/deckCompatibility";
import { LONG_PRESS_DELAY_MS, OWNS_TAP_ATTRIBUTE } from "../../../hooks/useLongPress";
import { resetCardSupportCache } from "../../../services/cardSupport";
import { usePreferencesStore } from "../../../stores/preferencesStore";
import { useDraftStore } from "../../../stores/draftStore";
import { CardSupportBadge } from "../CardSupportBadge";
import { LimitedDeckBuilder } from "../LimitedDeckBuilder";
import { PackDisplay } from "../PackDisplay";
import { PoolPanel } from "../PoolPanel";
import { SealedPackOpening } from "../SealedPackOpening";
import { SetSelector } from "../SetSelector";
import { WinstonPileTable } from "../WinstonPileTable";
import { CardInspector } from "../workspace/CardInspector";
import { DeckTextList } from "../workspace/DeckTextList";
import { DraftWorkspace } from "../workspace/DraftWorkspace";
import { WorkspaceCard } from "../workspace/WorkspaceCard";
import type { DraftWorkspaceState } from "../workspace/types";
import { createDefaultDraftWorkspacePreferences } from "../workspace/workspacePreferences";

const adapterStub = vi.hoisted(() => ({
  cardDbLoaded: true,
  checkDeckCompatibility: vi.fn(),
}));

vi.unmock("../../../hooks/useCardSupport");

vi.mock("../../../adapter/wasm-adapter", () => ({
  getSharedAdapter: () => adapterStub,
  subscribeSharedCardDbReady: vi.fn(() => () => {}),
}));

vi.mock("../../../adapter/draft-adapter", async (importOriginal) => ({
  ...(await importOriginal<typeof import("../../../adapter/draft-adapter")>()),
  ...(await import("../../../test/helpers/draftWorkspaceEngineFake")).draftWorkspaceEngineFakeExports,
}));

vi.mock("../../../hooks/useEngineCardData", () => ({
  useEngineCardData: () => null,
  // The sealed pull's zoom reads these.
  useCardParseDetails: () => null,
  useCardRulings: () => [],
}));

vi.mock("../../../hooks/useCardImage", () => ({
  useCardImage: () => ({ src: "/card.png", isLoading: false }),
}));

// Real printed Conspiracy cards whose unimplemented draft clauses remain in
// `crates/phase-ast/data/confirmed-misparses.toml`.
const AGENT_CLAUSE =
  "Draft this card face up. / Instead of drafting a card from a booster pack, you may draft each card in that booster pack, one at a time. / If you do, turn this card face down and you can't draft cards for the rest of this draft round.";
const DEAL_BROKER_CLAUSE =
  "Draft this card face up. / Immediately after the draft, you may reveal a card in your card pool. / Each other player may offer you one card in their card pool in exchange. / You may accept any one offer.";
const LEOVOLDS_OPERATIVE_CLAUSE =
  "Draft this card face up. / As you draft a card, you may draft an additional card from that booster pack. / If you do, turn this card face down, then pass the next booster pack without drafting a card from it.";
const CANAL_DREDGER_CLAUSE =
  "Draft this card face up. / Each player passes the last card from each booster pack to a player who drafted a card named Canal Dredger.";

const UNSUPPORTED_BY_NAME: Record<string, UnsupportedCard> = {
  "Agent of Acquisitions": {
    name: "Agent of Acquisitions",
    entry_names: ["Agent of Acquisitions"],
    gaps: ["Misparse:missing_effect"],
    gap_details: [{ handler: "Misparse:missing_effect", source_text: AGENT_CLAUSE }],
  },
  "Deal Broker": {
    name: "Deal Broker",
    entry_names: ["Deal Broker"],
    gaps: ["Misparse:missing_effect"],
    gap_details: [{ handler: "Misparse:missing_effect", source_text: DEAL_BROKER_CLAUSE }],
  },
  "Leovold's Operative": {
    name: "Leovold's Operative",
    entry_names: ["Leovold's Operative"],
    gaps: ["Misparse:missing_effect"],
    gap_details: [{ handler: "Misparse:missing_effect", source_text: LEOVOLDS_OPERATIVE_CLAUSE }],
  },
  "Canal Dredger": {
    name: "Canal Dredger",
    entry_names: ["Canal Dredger"],
    gaps: ["Misparse:missing_effect"],
    gap_details: [{ handler: "Misparse:missing_effect", source_text: CANAL_DREDGER_CLAUSE }],
  },
};

const KNOWN_SUPPORTED = new Set(["Cogwork Librarian", "Shock", "Plains"]);

function evaluatePrintedCards(request: { main_deck?: string[] }): DeckCompatibilityResult {
  const unique = [...new Set(request.main_deck ?? [])];
  const unsupported_cards: UnsupportedCard[] = [];
  const unknown_cards: string[] = [];
  for (const name of unique) {
    const gap = UNSUPPORTED_BY_NAME[name];
    if (gap) unsupported_cards.push(gap);
    else if (!KNOWN_SUPPORTED.has(name)) unknown_cards.push(name);
  }
  return {
    standard: { compatible: true, reasons: [] },
    commander: { compatible: true, reasons: [] },
    bo3_ready: false,
    unknown_cards,
    selected_format_compatible: null,
    selected_format_reasons: [],
    color_identity: [],
    color_distribution: [],
    coverage: {
      total_unique: unique.length,
      supported_unique: unique.length - unsupported_cards.length - unknown_cards.length,
      unsupported_cards,
    },
  };
}

function makeCard(
  instanceId: string,
  name: string,
  collectorNumber = "1",
  cmc = 2,
): DraftCardInstance {
  return {
    instance_id: instanceId,
    name,
    set_code: "CNS",
    collector_number: collectorNumber,
    rarity: "uncommon",
    colors: [],
    cmc,
    type_line: "Artifact Creature — Construct",
  };
}

function makePoolGroups(cards: readonly DraftCardInstance[]): DraftPoolGroups {
  const entries = cards.map((card) => ({ card, count: 1, instance_ids: [card.instance_id] }));
  const group = { kind: "creature" as const, total: cards.length, cards: entries };
  const colorless = { kind: "colorless" as const, total: cards.length, cards: entries };
  const byCmc = { kind: "mana_value2" as const, total: cards.length, cards: entries };
  const byRarity = { kind: "uncommon" as const, total: cards.length, cards: entries };
  return {
    color_groups: [colorless],
    type_groups: [group],
    cmc_groups: [byCmc],
    rarity_groups: [byRarity],
    type_filter_options: ["creature"],
    color_filter_options: ["colorless"],
    color_counts: { white: 0, blue: 0, black: 0, red: 0, green: 0 },
    workspace_capabilities: { rarity_group_order: ["uncommon"] },
    workspace_row_classification: {
      creature_instance_ids: cards.map((c) => c.instance_id),
      noncreature_instance_ids: [],
    },
  };
}

let focusVisible = false;

// The tooltip adds its focus and tap listeners in effects, which can run after
// the badge is already in the page. It sets this attribute in the last of them.
async function waitForTooltipListeners(badge: HTMLElement) {
  await waitFor(() => expect(badge).toHaveAttribute(OWNS_TAP_ATTRIBUTE));
}

async function touchTap(element: HTMLElement) {
  await waitForTooltipListeners(element);
  fireEvent.pointerEnter(element, { pointerType: "touch" });
  fireEvent.pointerDown(element, { pointerType: "touch" });
  fireEvent.pointerUp(element, { pointerType: "touch" });
  fireEvent.pointerLeave(element, { pointerType: "touch" });
  act(() => element.focus());
  fireEvent.click(element);
}

beforeEach(() => {
  resetCardSupportCache();
  adapterStub.cardDbLoaded = true;
  adapterStub.checkDeckCompatibility.mockReset();
  adapterStub.checkDeckCompatibility.mockImplementation(async (request: { main_deck?: string[] }) =>
    evaluatePrintedCards(request),
  );
  focusVisible = false;
  const origMatches = Element.prototype.matches;
  vi.spyOn(Element.prototype, "matches").mockImplementation(function (this: Element, selector: string) {
    return selector === ":focus-visible" ? focusVisible : origMatches.call(this, selector);
  });
});

afterEach(() => {
  cleanup();
  vi.useRealTimers();
  vi.restoreAllMocks();
  vi.unstubAllGlobals();
  useDraftStore.setState({ view: null, poolPanelOpen: true, poolSortMode: "color" });
});

describe("draft card support surfaces (real lookup -> compatibility path)", () => {
  it("badges unsupported cards in PackDisplay, leaves Cogwork Librarian clean, and touch-opens details without picking", async () => {
    const agent = makeCard("agent-1", "Agent of Acquisitions", "54", 2);
    const librarian = makeCard("lib-1", "Cogwork Librarian", "58", 4);
    const selectCard = vi.fn();
    const confirmPick = vi.fn().mockResolvedValue(undefined);
    const view: DraftPlayerView = {
      status: "Drafting",
      kind: "Quick",
      launch_capability: "None",
      distribution: "PickAndPass",
      commanders_required: 0,
      current_pack_number: 0,
      pick_number: 0,
      pass_direction: "Left",
      current_pack: [agent, librarian],
      pool: [],
      draft_effects: [],
      pool_groups: makePoolGroups([]),
      seats: [],
      cards_per_pack: 15,
      required_pick_count: 1,
      pick_selection_mode: "Direct",
      pick_steps_per_pack: 15,
      pack_count: 3,
      min_deck_size: 40,
      addable_cards: [],
      timer_remaining_ms: null,
      standings: [],
      current_round: 0,
      next_pairing_round: 1,
      tournament_format: "Swiss",
      pod_policy: "Competitive",
      pairings: [],
      match_config: { match_type: "Bo1" },
    };

    const { container } = render(
      <PackDisplay
        controller={{
          kind: "pod-single-confirm",
          view,
          selectedCard: null,
          interactionLocked: false,
          selectCard,
          confirmPick,
          pickCardWithDraftEffect: vi.fn(),
          autoPickCard: vi.fn(),
        }}
        presentation={{ packScale: 1, setPackScale: () => {} }}
        onCardHover={() => {}}
      />,
    );

    const agentSlot = container.querySelector<HTMLElement>("[data-instance-id='agent-1']")!;
    const libSlot = container.querySelector<HTMLElement>("[data-instance-id='lib-1']")!;
    const badge = await within(agentSlot).findByRole("button", {
      name: /Instead of drafting a card from a booster pack/,
    });

    // Badge sits outside the card pick activation button.
    expect(badge.closest("[data-pack-card-activation]")).toBeNull();
    expect(libSlot.querySelector("[data-card-support]")).toBeNull();

    await touchTap(badge);
    expect(screen.getByRole("tooltip")).toBeVisible();
    expect(screen.getByRole("tooltip")).toHaveTextContent(AGENT_CLAUSE);
    expect(selectCard).not.toHaveBeenCalled();
    expect(confirmPick).not.toHaveBeenCalled();
  });

  it("says a card has no rules data in both the badge and CardInspector", async () => {
    render(
      <>
        <CardSupportBadge cardName="Card Absent From The Database" />
        <CardInspector card={{ name: "Card Absent From The Database" }} emptyLabel="" />
      </>,
    );

    const badge = await screen.findByRole("button", { name: "The engine has no rules data for this card." });
    expect(badge).toHaveAttribute("data-card-support", "unknown");
    const notice = document.querySelector<HTMLElement>("[data-card-inspector-support='unknown']")!;
    expect(notice).toHaveTextContent("The engine has no rules data for this card.");
    expect(within(notice).queryByTestId("unsupported-gap-list")).toBeNull();
  });

  it("does not open the sealed pull's zoom when a press on its badge is held", async () => {
    const agent = makeCard("sealed-hold", "Agent of Acquisitions", "54", 2);
    const view = {
      kind: "Sealed",
      pool: [agent],
      pool_groups: makePoolGroups([agent]),
      sealed_packs: [[agent]],
      pack_count: 1,
    } as unknown as DraftPlayerView;
    render(<SealedPackOpening view={view} onComplete={() => {}} />);
    fireEvent.click(screen.getByRole("button", { name: "Open pack" }));
    const badge = await screen.findByRole("button", {
      name: /Instead of drafting a card from a booster pack/,
    });
    await waitForTooltipListeners(badge);
    const zoom = () => document.querySelector("[data-card-preview]");

    usePreferencesStore.setState({ draftCardPreviewMode: "follow" });
    vi.useFakeTimers();
    fireEvent.pointerDown(badge, { pointerType: "touch", isPrimary: true, button: 0, pointerId: 1 });
    act(() => { vi.advanceTimersByTime(LONG_PRESS_DELAY_MS); });
    expect(zoom()).toBeNull();
    fireEvent.pointerUp(badge, { pointerType: "touch", isPrimary: true, button: 0, pointerId: 1 });

    // The same hold on the card itself does open it, so the check above can fail.
    fireEvent.pointerDown(screen.getByRole("img", { name: agent.name }), {
      pointerType: "touch", isPrimary: true, button: 0, pointerId: 2,
    });
    act(() => { vi.advanceTimersByTime(LONG_PRESS_DELAY_MS); });
    expect(zoom()).not.toBeNull();
  });

  it("exposes SealedPackOpening gap details to both keyboard and touch users", async () => {
    const agent = makeCard("sealed-agent", "Agent of Acquisitions", "54", 2);
    const shock = makeCard("sealed-shock", "Shock", "156", 1);
    const view: DraftPlayerView = {
      status: "Deckbuilding",
      kind: "Sealed",
      launch_capability: "None",
      distribution: "PickAndPass",
      commanders_required: 0,
      current_pack_number: 0,
      pick_number: 0,
      pass_direction: "Left",
      current_pack: null,
      required_pick_count: 0,
      pick_selection_mode: "Direct",
      pool: [agent, shock],
      draft_effects: [],
      pool_groups: makePoolGroups([agent, shock]),
      sealed_packs: [[agent, shock]],
      seats: [],
      cards_per_pack: 15,
      pick_steps_per_pack: 15,
      pack_count: 1,
      min_deck_size: 40,
      addable_cards: [],
      timer_remaining_ms: null,
      standings: [],
      current_round: 0,
      next_pairing_round: 1,
      tournament_format: "Swiss",
      pod_policy: "Competitive",
      pairings: [],
      match_config: { match_type: "Bo1" },
    };

    const { container } = render(<SealedPackOpening view={view} onComplete={() => {}} />);
    fireEvent.click(screen.getByRole("button", { name: "Open pack" }));

    const badge = await screen.findByRole("button", {
      name: /Instead of drafting a card from a booster pack/,
    });
    expect(container.querySelectorAll("[data-card-support]")).toHaveLength(1);

    // Keyboard user focuses the badge -> tooltip opens with gap details.
    await waitForTooltipListeners(badge);
    focusVisible = true;
    fireEvent.focusIn(badge);
    expect(screen.getByRole("tooltip")).toBeVisible();
    expect(screen.getByRole("tooltip")).toHaveTextContent(AGENT_CLAUSE);
    fireEvent.focusOut(badge);
    expect(screen.getByRole("tooltip", { hidden: true })).not.toBeVisible();

    // Touch user taps the badge -> tooltip opens without needing hover.
    focusVisible = false;
    await touchTap(badge);
    expect(screen.getByRole("tooltip")).toBeVisible();
    expect(screen.getByRole("tooltip")).toHaveTextContent(AGENT_CLAUSE);
  });

  it("lets a Winston touch user reveal gap details without lifting the card or deciding a pile", async () => {
    const agent = makeCard("w-agent", "Agent of Acquisitions", "54", 2);
    const shock = makeCard("w-shock", "Shock", "156", 1);
    const onDecide = vi.fn().mockResolvedValue(undefined);
    const seats: SeatPublicView[] = [
      {
        seat_index: 0,
        display_name: "Alice",
        is_bot: false,
        connected: true,
        has_submitted_deck: false,
        pick_status: "Pending",
        active_pack_count: 0,
        drafted_card_count: 0,
        face_up_draft_cards: [],
      },
    ];
    const sharedStack: SharedStackView = {
      main_stack_remaining: 40,
      total_cards: 42,
      active_seat: 0,
      active_pile: 0,
      decisions: 1,
      history: [],
      forced_draw: null,
      piles: [
        {
          index: 0,
          total: 2,
          revealed: [agent, shock],
          legality: [
            { decision: "Take", refusal: null },
            { decision: "Decline", refusal: null },
          ],
        },
      ],
    };

    const { container } = render(
      <WinstonPileTable
        sharedStack={sharedStack}
        seats={seats}
        viewerSeat={0}
        playFirstChooser={null}
        interactionLocked={false}
        onDecide={onDecide}
        pileScale={1}
        setPileScale={() => {}}
        responsiveLayout="phone-portrait"
      />,
    );

    const revealed = container.querySelector<HTMLElement>("[data-winston-revealed-card='w-agent']")!;
    const liftControl = revealed.querySelector<HTMLElement>("[data-winston-card-lift='w-agent']")!;
    const badge = await within(revealed).findByRole("button", {
      name: /Instead of drafting a card from a booster pack/,
    });

    expect(badge.closest("[data-winston-card-lift]")).toBeNull();
    expect(container.querySelector("[data-winston-revealed-card='w-shock'] [data-card-support]")).toBeNull();

    await touchTap(badge);
    expect(screen.getByRole("tooltip")).toBeVisible();
    expect(screen.getByRole("tooltip")).toHaveTextContent(AGENT_CLAUSE);
    expect(revealed).not.toHaveClass("z-10");
    expect(liftControl).toHaveAttribute("aria-pressed", "false");
    expect(onDecide).not.toHaveBeenCalled();
  });

  it("badges WorkspaceCard outside the card button and lists real gap clauses in CardInspector", async () => {
    const onActivate = vi.fn();
    const agent = makeCard("ws-agent", "Agent of Acquisitions", "54", 2);
    const shock = makeCard("ws-shock", "Shock", "156", 1);

    const { container } = render(
      <>
        <WorkspaceCard
          card={{
            key: agent.instance_id,
            instanceId: agent.instance_id,
            name: agent.name,
            sourcePrinting: { setCode: "CNS", collectorNumber: "54" },
            preview: { name: agent.name, sourcePrinting: { setCode: "CNS", collectorNumber: "54" } },
            placement: { zone: "deck", row: 0, column: 0, order: 0 },
            order: 0,
            isVirtualBasic: false,
            image: { cardName: agent.name, alt: agent.name, sourcePrinting: { setCode: "CNS", collectorNumber: "54" }, draggable: false },
          }}
          stackIndex={0}
          onActivate={onActivate}
        />
        <WorkspaceCard
          card={{
            key: shock.instance_id,
            instanceId: shock.instance_id,
            name: shock.name,
            sourcePrinting: { setCode: "CNS", collectorNumber: "156" },
            preview: { name: shock.name, sourcePrinting: { setCode: "CNS", collectorNumber: "156" } },
            placement: { zone: "deck", row: 0, column: 0, order: 1 },
            order: 1,
            isVirtualBasic: false,
            image: { cardName: shock.name, alt: shock.name, sourcePrinting: { setCode: "CNS", collectorNumber: "156" }, draggable: false },
          }}
          stackIndex={0}
          onActivate={onActivate}
        />
        <CardInspector card={{ name: "Agent of Acquisitions" }} emptyLabel="" />
      </>,
    );

    const agentWrapper = container.querySelector<HTMLElement>("[data-instance-id='ws-agent']")!;
    const shockWrapper = container.querySelector<HTMLElement>("[data-instance-id='ws-shock']")!;
    const badge = await within(agentWrapper).findByRole("button", {
      name: /Instead of drafting a card from a booster pack/,
    });
    expect(shockWrapper.querySelector("[data-card-support]")).toBeNull();

    await touchTap(badge);
    expect(screen.getByRole("tooltip")).toBeVisible();
    expect(screen.getByRole("tooltip")).toHaveTextContent(AGENT_CLAUSE);
    expect(onActivate).not.toHaveBeenCalled();

    expect(await screen.findByTestId("unsupported-gap-list")).toHaveTextContent(AGENT_CLAUSE);
  });

  it("warns and exposes gap details in both tabs of the default phone builder (PoolPanel)", async () => {
    const agent = makeCard("deck-agent", "Agent of Acquisitions", "54", 2);
    const broker = makeCard("pool-broker", "Deal Broker", "61", 3);
    const shock = makeCard("deck-shock", "Shock", "156", 1);
    const pool = [agent, broker, shock];
    const poolGroups = makePoolGroups(pool);
    const initialWorkspace: DraftWorkspaceState = {
      schemaVersion: 1,
      placements: {
        "deck-agent": { zone: "deck", row: 0, column: 0, order: 0 },
        "deck-shock": { zone: "deck", row: 0, column: 0, order: 1 },
        "pool-broker": { zone: "sideboard", row: 0, column: 0, order: 0 },
      },
      virtualBasics: [],
    };
    const defaultPrefs = createDefaultDraftWorkspacePreferences();
    expect(defaultPrefs.phoneBuilderLayout).toBe("tabs");

    function PhoneBuilderHarness() {
      const [workspace, setWorkspace] = useState(initialWorkspace);
      return (
        <DraftWorkspace
          pool={pool}
          poolGroups={poolGroups}
          workspace={workspace}
          preferences={defaultPrefs}
          deckOnlyIds={new Set()}
          responsiveLayout="phone-portrait"
          responsiveContext="builder"
          onWorkspaceChange={setWorkspace}
          onPreferencesChange={() => {}}
        />
      );
    }

    const { container } = render(<PhoneBuilderHarness />);

    // Verify Pool/Sideboard tab warns and exposes Deal Broker's gap details.
    const poolTab = container.querySelector<HTMLElement>('[data-pool-tab="sideboard"]')!;
    fireEvent.click(poolTab);
    const poolBadge = await screen.findByRole("button", {
      name: /Immediately after the draft, you may reveal a card in your card pool/,
    });
    await touchTap(poolBadge);
    expect(screen.getByRole("tooltip")).toBeVisible();
    expect(screen.getByRole("tooltip")).toHaveTextContent(DEAL_BROKER_CLAUSE);

    // Switch to the Deck tab and verify Agent of Acquisitions warns and exposes details.
    const deckTab = container.querySelector<HTMLElement>('[data-pool-tab="deck"]')!;
    fireEvent.click(deckTab);
    const deckBadge = await screen.findByRole("button", {
      name: /Instead of drafting a card from a booster pack/,
    });
    expect(
      container.querySelector("[data-instance-id='deck-shock'] [data-card-support]"),
    ).toBeNull();
    await touchTap(deckBadge);
    expect(screen.getByRole("tooltip")).toBeVisible();
    expect(screen.getByRole("tooltip")).toHaveTextContent(AGENT_CLAUSE);
  });

  it("also badges unsupported rows in legacy PoolPanel", async () => {
    const agent = makeCard("leg-agent", "Agent of Acquisitions", "54", 2);
    const shock = makeCard("leg-shock", "Shock", "156", 1);
    useDraftStore.setState({
      poolPanelOpen: true,
      poolSortMode: "type",
      view: {
        status: "Drafting",
        kind: "Quick",
        launch_capability: "None",
        distribution: "PickAndPass",
        commanders_required: 0,
        current_pack_number: 0,
        pick_number: 0,
        pass_direction: "Left",
        current_pack: null,
        required_pick_count: 1,
        pick_selection_mode: "Direct",
        pool: [agent, shock],
        draft_effects: [],
        pool_groups: makePoolGroups([agent, shock]),
        seats: [],
        cards_per_pack: 15,
        pick_steps_per_pack: 15,
        pack_count: 3,
        min_deck_size: 40,
        addable_cards: [],
        timer_remaining_ms: null,
        standings: [],
        current_round: 0,
        next_pairing_round: 1,
        tournament_format: "Swiss",
        pod_policy: "Competitive",
        pairings: [],
        match_config: { match_type: "Bo1" },
      },
    });

    const { container } = render(<PoolPanel />);

    expect(
      await screen.findByRole("button", { name: /Instead of drafting a card from a booster pack/ }),
    ).toBeInTheDocument();
    expect(container.querySelectorAll("[data-card-support]")).toHaveLength(1);
  });

  it.each(["row", "button"] as const)(
    "badges unsupported rows in DeckTextList (rowAction=%s) without firing row or preview actions",
    async (rowAction) => {
      const onRowActivate = vi.fn();
      const onCardHover = vi.fn();
      const { container } = render(
        <DeckTextList
          rowAction={rowAction}
          onCardHover={onCardHover}
          sections={[
            {
              key: "creatures",
              label: "Creatures",
              rows: [
                {
                  key: "deal-broker",
                  name: "Deal Broker",
                  count: 1,
                  instanceIds: ["db-1"],
                  colorClass: "bg-slate-400",
                  preview: { name: "Deal Broker" },
                  actionLabel: "Remove Deal Broker",
                  onActivate: onRowActivate,
                },
                {
                  key: "shock",
                  name: "Shock",
                  count: 1,
                  instanceIds: ["sh-1"],
                  colorClass: "bg-red-500",
                  preview: { name: "Shock" },
                  actionLabel: "Remove Shock",
                  onActivate: onRowActivate,
                },
              ],
            },
          ]}
        />,
      );

      const deckListBadge = await screen.findByRole("button", {
        name: /Immediately after the draft, you may reveal a card in your card pool/,
      });
      expect(container.querySelectorAll("[data-card-support]")).toHaveLength(1);
      expect(
        container.querySelector('[data-deck-text-row="Shock"] [data-card-support]'),
      ).toBeNull();
      await touchTap(deckListBadge);
      expect(screen.getByRole("tooltip")).toBeVisible();
      expect(screen.getByRole("tooltip")).toHaveTextContent(DEAL_BROKER_CLAUSE);
      expect(onRowActivate).not.toHaveBeenCalled();
      expect(onCardHover).not.toHaveBeenCalled();
    },
  );

  it("badges unsupported cards in the phone deck drawer (LimitedDeckBuilder rowAction=button)", async () => {
    const agent = makeCard("drawer-agent", "Agent of Acquisitions", "54", 2);
    const shock = makeCard("drawer-shock", "Shock", "156", 1);
    const broker = makeCard("drawer-broker", "Deal Broker", "61", 3);
    const pool = [agent, shock, broker];
    const view: DraftPlayerView = {
      status: "Deckbuilding",
      kind: "Quick",
      launch_capability: "None",
      distribution: "PickAndPass",
      commanders_required: 0,
      current_pack_number: 2,
      pick_number: 15,
      pass_direction: "Left",
      current_pack: null,
      required_pick_count: 0,
      pick_selection_mode: "Direct",
      pool,
      draft_effects: [],
      pool_groups: makePoolGroups(pool),
      seats: [],
      cards_per_pack: 15,
      pick_steps_per_pack: 15,
      pack_count: 3,
      min_deck_size: 40,
      addable_cards: [],
      timer_remaining_ms: null,
      standings: [],
      current_round: 0,
      next_pairing_round: 1,
      tournament_format: "Swiss",
      pod_policy: "Competitive",
      pairings: [],
      match_config: { match_type: "Bo1" },
    };

    const onWorkspaceChange = vi.fn();
    function PhoneDrawerHarness() {
      const [workspace, setWorkspace] = useState<DraftWorkspaceState>({
        schemaVersion: 1,
        placements: {
          "drawer-agent": { zone: "deck", row: 0, column: 0, order: 0 },
          "drawer-shock": { zone: "deck", row: 0, column: 0, order: 1 },
          "drawer-broker": { zone: "sideboard", row: 0, column: 0, order: 0 },
        },
        virtualBasics: [],
      });
      return (
        <LimitedDeckBuilder
          local={{
            view,
            workspace,
            preferences: {
              ...createDefaultDraftWorkspacePreferences(),
              phoneBuilderLayout: "drawer",
            },
            interactionLocked: false,
            onWorkspaceChange: (next) => {
              onWorkspaceChange(next);
              setWorkspace(next);
            },
            onPreferencesChange: () => {},
            onSubmitDeck: () => {},
            onWorkspaceTransaction: (next) => next,
            onAddBasicLand: () => {},
            onRemoveBasicLand: () => {},
          }}
          responsiveLayout="phone-portrait"
        />
      );
    }

    const { container } = render(<PhoneDrawerHarness />);
    // Let the workspace deck analysis settle so the drawer renders its Deck rows.
    await act(async () => {
      for (let tick = 0; tick < 5; tick += 1) await Promise.resolve();
    });

    const drawer = container.querySelector<HTMLElement>("[data-phone-deck-drawer]")!;
    fireEvent.click(within(drawer).getByRole("button", { name: "View deck" }));

    const sheet = within(drawer).getByRole("region", { name: "Deck" });
    const agentRow = sheet.querySelector<HTMLElement>('[data-deck-text-row="Agent of Acquisitions"]')!;
    const shockRow = sheet.querySelector<HTMLElement>('[data-deck-text-row="Shock"]')!;
    const badge = await within(agentRow).findByRole("button", {
      name: /Instead of drafting a card from a booster pack/,
    });
    expect(shockRow.querySelector("[data-card-support]")).toBeNull();

    await touchTap(badge);
    expect(screen.getByRole("tooltip")).toBeVisible();
    expect(screen.getByRole("tooltip")).toHaveTextContent(AGENT_CLAUSE);
    expect(onWorkspaceChange).not.toHaveBeenCalled();
  });

  it("displays the support notice in SetSelector", async () => {
    vi.stubGlobal(
      "fetch",
      vi.fn(async (url: string) => ({
        ok: true,
        json: async () =>
          url.includes("scryfall")
            ? { cns: { name: "Conspiracy", icon_svg_uri: "", released_at: "2014-06-06" } }
            : { cns: { name: "Conspiracy" } },
      })) as unknown as typeof fetch,
    );

    render(<SetSelector onStartDraft={() => {}} defaultPackCount={3} />);
    expect(
      await screen.findByText(
        "Some cards are not fully supported yet. They are marked with ! in your packs and pool.",
      ),
    ).toBeInTheDocument();
  });

  it("recovers a mounted badge automatically after a transient database failure without remounting", async () => {
    vi.useFakeTimers();
    adapterStub.checkDeckCompatibility
      .mockRejectedValueOnce(new Error("Card database failed to load"))
      .mockImplementation(async (request: { main_deck?: string[] }) => evaluatePrintedCards(request));

    const { container } = render(<CardSupportBadge cardName="Leovold's Operative" />);

    // Initial lookup fails transiently -> no badge yet.
    await act(async () => {
      await Promise.resolve();
      await Promise.resolve();
    });
    expect(container.querySelector("[data-card-support]")).toBeNull();

    // Retry timer fires on the same mounted component -> warning appears.
    await act(async () => {
      await vi.advanceTimersByTimeAsync(1_000);
    });
    const badge = screen.getByRole("button", {
      name: /pass the next booster pack without drafting a card from it/,
    });
    expect(badge).toHaveAttribute("data-card-support", "unsupported");
  });

  it("recovers a mounted badge immediately when another mount succeeds, and respects unmount/name-change guards", async () => {
    adapterStub.checkDeckCompatibility
      .mockRejectedValueOnce(new Error("Card database failed to load"))
      .mockImplementation(async (request: { main_deck?: string[] }) => evaluatePrintedCards(request));

    function Harness({ showPeer, cardName }: { showPeer: boolean; cardName: string }) {
      return (
        <>
          <div data-testid="primary">
            <CardSupportBadge cardName={cardName} />
          </div>
          {showPeer && (
            <div data-testid="peer">
              <CardSupportBadge cardName="Plains" />
            </div>
          )}
        </>
      );
    }

    const { rerender, unmount } = render(<Harness showPeer={false} cardName="Canal Dredger" />);
    await act(async () => {
      await Promise.resolve();
      await Promise.resolve();
    });
    expect(within(screen.getByTestId("primary")).queryByRole("button")).toBeNull();

    // Mounting an unrelated card triggers a successful lookup, waking the failed mounted card.
    rerender(<Harness showPeer={true} cardName="Canal Dredger" />);
    const recovered = await within(screen.getByTestId("primary")).findByRole("button", {
      name: /Each player passes the last card from each booster pack/,
    });
    expect(recovered).toHaveAttribute("data-card-support", "unsupported");

    // Switching cardName to a supported card immediately clears the warning.
    rerender(<Harness showPeer={true} cardName="Plains" />);
    expect(within(screen.getByTestId("primary")).queryByRole("button")).toBeNull();

    // Unmounting mid-flight leaves no uncaught error.
    unmount();
  });
});
