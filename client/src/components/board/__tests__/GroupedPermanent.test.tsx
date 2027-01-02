import { act, cleanup, fireEvent, render, screen, within } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import type { AttackerInfo, GameObject, GameState, KeywordView, PermanentStatusView, TargetRef, WaitingFor } from "../../../adapter/types.ts";
import { dispatchAction } from "../../../game/dispatch.ts";
import { useGameStore } from "../../../stores/gameStore.ts";
import { useMultiplayerStore } from "../../../stores/multiplayerStore.ts";
import { usePileLossStore } from "../../../stores/pileLossStore.ts";
import { usePreferencesStore } from "../../../stores/preferencesStore.ts";
import { useUiStore } from "../../../stores/uiStore.ts";
import {
  buildGameObject,
  buildObjectMap,
  gameObjectFactory,
} from "../../../test/factories/gameObjectFactory.ts";
import {
  buildGameState,
  buildPendingCast,
  buildPlayers,
  buildTargetSelectionProgress,
  buildTargetSelectionSlot,
  buildTargetSelectionWaitingFor,
  gameStateFactory,
} from "../../../test/factories/gameStateFactory.ts";
import { buildKeywordViews } from "../../../test/factories/keywordViews.ts";
import { toCardProps } from "../../../viewmodel/cardProps.ts";
import type { GroupedPermanent as GroupedPermanentType } from "../../../viewmodel/battlefieldProps.ts";
import { ActionButton } from "../ActionButton.tsx";
import { BattlefieldRow } from "../BattlefieldRow.tsx";
import { ArrowLayer } from "../../../arrows/ArrowLayer.tsx";
import { BoardInteractionContext } from "../BoardInteractionContext.tsx";
import { getGroupRenderMode, type BattlefieldRowType } from "../groupRenderMode.ts";
import { GroupedPermanentDisplay } from "../GroupedPermanent.tsx";
import { PermanentCard } from "../PermanentCard.tsx";
import { seedBlockRooms, setGameStoreForTest } from "../../../test/helpers/gameStoreHelpers.ts";

vi.mock("../../../game/dispatch.ts", () => ({
  dispatchAction: vi.fn(),
}));

const motionState = vi.hoisted(() => ({ reduced: false }));
vi.mock("framer-motion", async (importOriginal) => {
  const actual = await importOriginal<typeof import("framer-motion")>();
  return { ...actual, useReducedMotion: () => motionState.reduced };
});

// The rooms ride in the prompt (`block_draft_rooms`) and are bound by `seedBlockRooms` or ActionButton's own hook; nothing here loads a real engine.
vi.mock("../../../adapter/wasm-adapter", () => ({
  getSharedAdapter: () => ({ query: () => new Promise(() => {}) }),
}));
vi.mock("../../card/CardImage.tsx", () => ({
  CardImage: ({ cardName }: { cardName: string }) => (
    <div aria-label={cardName} style={{ height: "var(--card-h)", width: "var(--card-w)" }} />
  ),
}));

function makeObject(id: number, controller = 0): GameObject {
  return buildGameObject({
    id,
    card_id: 100,
    owner: controller,
    controller,
    name: "Saproling",
    power: 1,
    toughness: 1,
    card_types: { supertypes: [], core_types: ["Creature"], subtypes: ["Saproling"] },
    color: ["Green"],
    base_power: 1,
    base_toughness: 1,
    base_color: ["Green"],
    timestamp: id,
  });
}

function makeState(waitingFor: WaitingFor, controller = 0): GameState {
  const objects = buildObjectMap(
    ...[1, 2, 3, 4, 5].map((id) => makeObject(id, controller)),
  );
  return buildGameState({
    objects,
    battlefield: [1, 2, 3, 4, 5],
    waiting_for: waitingFor,
  });
}

function makeGroup(ids = [1, 2, 3, 4, 5]): GroupedPermanentType {
  return {
    name: "Saproling",
    ids,
    count: ids.length,
    representative: toCardProps(makeObject(1)),
    isUnboundedPile: false,
  };
}

function renderGroup(options: {
  boardChoiceObjectIds?: Set<number>;
  validAttackerIds?: Set<number>;
  validTargetObjectIds?: Set<number>;
  committedAttackerIds?: Set<number>;
  committedBlockerIds?: Set<number>;
  group?: GroupedPermanentType;
  rowType?: BattlefieldRowType;
  onExpand?: () => void;
  renderMode?: ReturnType<typeof getGroupRenderMode>;
} = {}) {
  const group = options.group ?? makeGroup();
  return render(
    <BoardInteractionContext.Provider
      value={{
        activatableObjectIds: new Set(),
        blockableAttackerIds: new Set(),
        boardChoiceObjectIds: options.boardChoiceObjectIds ?? new Set(),
        committedAttackerIds: options.committedAttackerIds ?? new Set(),
        committedBlockerIds: options.committedBlockerIds ?? new Set<number>(),
        incomingAttackerCounts: new Map(),
        manaTappableObjectIds: new Set(),
        selectableSacrificeObjectIds: new Set(),
        selectableManaCostCreatureIds: new Set(),
        showActivationRings: true,
        undoableTapObjectIds: new Set(),
        validAttackerIds: options.validAttackerIds ?? new Set(),
        validTargetObjectIds: options.validTargetObjectIds ?? new Set(),
      }}
    >
      <GroupedPermanentDisplay
        group={group}
        rowType={options.rowType ?? "creatures"}
        renderMode={options.renderMode ?? getGroupRenderMode(group, {
          manualExpanded: false,
          containsBlockableAttackerDuringBlockers: false,
        })}
        onExpand={options.onExpand ?? vi.fn()}
      />
    </BoardInteractionContext.Provider>,
  );
}

function renderCreatureRow() {
  return render(
    <BoardInteractionContext.Provider
      value={{
        activatableObjectIds: new Set(),
        blockableAttackerIds: new Set(),
        boardChoiceObjectIds: new Set(),
        committedAttackerIds: new Set(),
        committedBlockerIds: new Set<number>(),
        incomingAttackerCounts: new Map(),
        manaTappableObjectIds: new Set(),
        selectableSacrificeObjectIds: new Set(),
        selectableManaCostCreatureIds: new Set(),
        showActivationRings: true,
        undoableTapObjectIds: new Set(),
        validAttackerIds: new Set(),
        validTargetObjectIds: new Set(),
      }}
    >
      <BattlefieldRow groups={[makeGroup()]} rowType="creatures" />
    </BoardInteractionContext.Provider>,
  );
}

describe("GroupedPermanentDisplay collapsed creature groups", () => {
  beforeEach(() => {
    const waitingFor: WaitingFor = {
      type: "DeclareAttackers",
      data: { player: 0, valid_attacker_ids: [1, 2, 3, 4, 5] },
    };
    useGameStore.setState({
      gameState: makeState(waitingFor),
      waitingFor,
      legalActions: [],
      legalActionsByObject: {},
      manaPaymentPreviewSourceIds: [],
      spellCosts: {},
    });
    useUiStore.setState({
      selectedObjectId: null,
      hoveredObjectId: null,
      inspectedObjectId: null,
      combatMode: null,
      selectedAttackers: [],
      pendingBlocker: null,
      blockerAssignments: new Map(),
      combatClickHandler: null,
      selectedCardIds: [],
      pendingAbilityChoice: null,
    });
    motionState.reduced = false;
    usePreferencesStore.setState({
      battlefieldCardDisplay: "full_card",
      showKeywordStrip: false,
      tapRotation: "classic",
      animationSpeedMultiplier: 1,
    });
    vi.mocked(dispatchAction).mockClear();
  });

  afterEach(() => {
    cleanup();
    motionState.reduced = false;
    usePreferencesStore.setState({ animationSpeedMultiplier: 1 });
  });

  it("names a pile's flying source only when every member agrees", () => {
    const ids = [1, 2, 3, 4, 5];
    const bears = ids.map((id) => gameObjectFactory.creature(2, 2).onBattlefield().named("Grizzly Bears")
      .withId(id).params({ keywords: ["Flying"] }).build());
    const state = gameStateFactory.withPlayers(0, 1).withObjects(...bears).priority(0).build();
    const fromCharge: KeywordView = { keyword: "Flying", origin: { kind: "granted", source_name: "Zephyr Charge" } };
    const markers = Object.fromEntries(ids.map((id) => [id, [fromCharge]]));
    const update = (rows: Record<number, KeywordView[]>) => useGameStore.setState({
      gameState: { ...state, derived: buildKeywordViews(rows) },
    });
    update(markers);
    usePreferencesStore.setState({ showKeywordStrip: true });
    renderGroup({ group: { ...makeGroup(ids), name: bears[0].name, representative: toCardProps(bears[0]) } });
    fireEvent.click(screen.getByRole("button", { name: "Keywords of Grizzly Bears" }));
    const row = within(screen.getByRole("dialog")).getByRole("listitem");
    expect(row).toHaveTextContent("FlyingGranted(from Zephyr Charge)");

    act(() => update({ ...markers, 5: [fromCharge, { keyword: "Vigilance", origin: { kind: "granted", source_name: "Vigilance" } }] }));
    expect(row).toHaveTextContent("FlyingGranted(from Zephyr Charge)");
    act(() => update({ ...markers, 5: [{ keyword: "Flying", origin: { kind: "granted", source_name: "Jump" } }] }));
    expect(row).toHaveTextContent(/^FlyingGranted$/);
    act(() => update(markers));
    expect(row).toHaveTextContent("FlyingGranted(from Zephyr Charge)");
  });

  it("shows the ordered union once on the front of the fan, also when mana preview changes the front", () => {
    const gameState = useGameStore.getState().gameState!;
    const ids = [1, 2, 3, 4];
    useGameStore.setState({ gameState: {
      ...gameState, battlefield: ids,
      derived: { battlefield_statuses: {
        1: [{ kind: "suspected" }],
        2: [{ kind: "goaded", players: [0] }],
        3: [{ kind: "goaded", players: [0] }],
      } },
    } });
    renderGroup({ group: makeGroup(ids) });
    const expectUnionOn = (id: string) => {
      const trigger = screen.getByRole("button", { name: "Statuses of Saproling: Goaded, 2 of 4 and Suspected, 1 of 4" });
      expect(trigger.closest("[data-permanent-card]")).toHaveAttribute("data-permanent-card", id);
      expect(trigger).toHaveTextContent(/Goaded ×2.*Suspected ×1/);
    };
    expectUnionOn("4");
    act(() => useGameStore.setState({ manaPaymentPreviewSourceIds: [1, 2] }));
    expectUnionOn("2");
    act(() => useGameStore.setState({ manaPaymentPreviewSourceIds: [] }));
    expectUnionOn("4");
  });

  it("names affected copies and keeps their individual status details", () => {
    const gameState = useGameStore.getState().gameState!;
    const battlefield_statuses: Record<number, PermanentStatusView[]> = {
      1: [{ kind: "goaded", players: [0] }, { kind: "paired", partner_name: "Wingcrafter" }],
      2: [{ kind: "cant_be_blocked", source_name: "Rogue's Passage" }, { kind: "paired", partner_name: "Trusted Forcemage" }],
    };
    const ids = [1, 2, 3];
    useGameStore.setState({ gameState: {
      ...gameState, battlefield: ids, derived: { battlefield_statuses },
    } });
    renderGroup({ group: makeGroup(ids) });
    fireEvent.click(screen.getByRole("button", { name: /^Statuses of Saproling:/ }));
    const rows = within(screen.getByRole("dialog", { name: "Statuses of Saproling" })).getAllByRole("listitem");
    expect(rows.map((row) => row.textContent)).toEqual([
      "Goaded1 of 3Saproling #1 — Goaded by You",
      "Can't be blocked1 of 3Saproling #2 — (from Rogue's Passage)",
      "Paired2 of 3Saproling #1 — WingcrafterSaproling #2 — Trusted Forcemage",
    ]);
  });

  it("shows a status shared by every fan member without repeating names or details", () => {
    const gameState = useGameStore.getState().gameState!;
    const ids = [1, 2, 3];
    const goaded: PermanentStatusView = { kind: "goaded", players: [0] };
    useGameStore.setState({ gameState: {
      ...gameState, battlefield: ids,
      derived: { battlefield_statuses: Object.fromEntries(ids.map((id) => [id, [goaded]])) },
    } });
    renderGroup({ group: makeGroup(ids) });
    fireEvent.click(screen.getByRole("button", { name: "Statuses of Saproling" }));
    const rows = within(screen.getByRole("dialog", { name: "Statuses of Saproling" })).getAllByRole("listitem");
    expect(rows.map((row) => row.textContent)).toEqual(["GoadedGoaded by You"]);
  });

  it.each([
    { size: 3, goaded: [1] },
    { size: 3, goaded: [2] },
    { size: 3, goaded: [3] },
    { size: 5, goaded: [1] },
    { size: 5, goaded: [3] },
    { size: 5, goaded: [5] },
    { size: 5, goaded: [2, 4] },
    { size: 5, goaded: [1, 2, 3, 4, 5] },
  ])("lists only the goaded copies $goaded on a counted group of $size", ({ size, goaded }) => {
    const gameState = useGameStore.getState().gameState!;
    const ids = Array.from({ length: size }, (_, i) => i + 1);
    const row: PermanentStatusView = { kind: "goaded", players: [0] };
    useGameStore.setState({ gameState: {
      ...gameState, battlefield: ids,
      derived: { battlefield_statuses: Object.fromEntries(goaded.map((id) => [id, [row]])) },
    } });
    const { container } = renderGroup({ group: makeGroup(ids) });
    expect(container.querySelector("[data-permanent-count]")).toHaveTextContent(`×${size}`);
    const count = goaded.length;
    const mixed = count < size;
    const trigger = screen.getByRole("button", { name: mixed
      ? `Statuses of Saproling: Goaded, ${count} of ${size}`
      : "Statuses of Saproling" });
    expect(trigger.closest("[data-permanent-card]")).toHaveAttribute("data-permanent-card", size === 3 ? "3" : "1");
    expect(trigger).toHaveTextContent(mixed ? `Goaded ×${count}` : /^Goaded$/);
    if (mixed) {
      act(() => trigger.focus());
      const tooltip = screen.getByRole("tooltip");
      expect(tooltip).toBeVisible();
      expect(tooltip).toContainElement(document.getElementById(trigger.getAttribute("aria-describedby") ?? ""));
      expect(trigger).toHaveAccessibleDescription(new RegExp(`Saproling #${goaded[0]} — Goaded by You`));
    }
    fireEvent.click(trigger);
    const list = within(screen.getByRole("dialog", { name: "Statuses of Saproling" }));
    if (mixed) {
      expect(list.getByText(`${count} of ${size}`)).toBeVisible();
      expect(list.getAllByText(/^Saproling #/).map((member) => member.textContent))
        .toEqual(goaded.map((position) => `Saproling #${position} — Goaded by You`));
    } else {
      expect(list.getByText("Goaded by You")).toBeVisible();
      expect(list.queryByText(/of 5|Saproling #/)).not.toBeInTheDocument();
    }
  });

  it("counts only the cards that have not left the pile yet", () => {
    renderGroup({ group: makeGroup([1, 2, 3, 4, 5, 6, 7, 8]) });
    const count = () => document.querySelector("[data-permanent-count]")?.textContent;
    try {
      expect(count()).toBe("×8");
      act(() => usePileLossStore.setState({ departedIds: new Set([1, 4]) }));
      expect(count()).toBe("×6");
      // The commit takes the same cards out of the group: the number does not change again.
      cleanup();
      renderGroup({ group: makeGroup([2, 3, 5, 6, 7, 8]) });
      expect(count()).toBe("×6");
    } finally {
      act(() => usePileLossStore.setState({ departedIds: new Set() }));
    }
  });

  it.each(["collapsed", "staggered"] as const)("counts the statuses of the cards that are left in a %s pile", (renderMode) => {
    const gameState = useGameStore.getState().gameState!;
    const goaded: PermanentStatusView = { kind: "goaded", players: [0] };
    useGameStore.setState({ gameState: {
      ...gameState, derived: { battlefield_statuses: { 1: [goaded], 2: [goaded], 3: [goaded] } },
    } });
    renderGroup({ renderMode });
    const status = (count: string) => screen.getByRole("button", { name: `Statuses of Saproling: Goaded, ${count}` });
    try {
      expect(status("3 of 5")).toBeInTheDocument();
      act(() => usePileLossStore.setState({ departedIds: new Set([1, 2]) }));
      expect(status("1 of 3")).toBeInTheDocument();
    } finally {
      act(() => usePileLossStore.setState({ departedIds: new Set() }));
    }
  });

  it("draws no count once every card has been seen leaving, and keeps the same card", () => {
    renderGroup();
    const card = document.querySelector("[data-permanent-card]");
    try {
      expect(document.querySelector("[data-permanent-count]")).not.toBeNull();
      act(() => usePileLossStore.setState({ departedIds: new Set([1, 2, 3, 4, 5]) }));
      expect(document.querySelector("[data-permanent-count]")).toBeNull();
      expect(document.querySelector("[data-permanent-card]")).toBe(card);
    } finally {
      act(() => usePileLossStore.setState({ departedIds: new Set() }));
    }
  });

  it.each(["expanded", "staggered"] as const)("hides the picture of a departed card in an %s pile, which keeps its place and its clicks", (renderMode) => {
    const cards = () => [...document.querySelectorAll<HTMLElement>("[data-permanent-card]")];
    const room = () => document.querySelector<HTMLElement>("[data-staggered-group]")?.style.paddingRight;
    try {
      renderGroup({ renderMode });
      const before = cards();
      const roomBefore = room();
      act(() => usePileLossStore.setState({ departedIds: new Set([1, 4]) }));
      expect(cards()).toHaveLength(5);
      expect(cards().every((card, index) => card === before[index])).toBe(true);
      expect(cards().map((card) => card.closest<HTMLElement>("[style*=opacity]:not([data-permanent-card])")?.style.opacity ?? "")).toEqual(["0", "", "", "0", ""]);
      expect(room()).toBe(roomBefore);
      fireEvent.click(cards()[3]);
      expect(useUiStore.getState().selectedObjectId).toBe(4);
      if (renderMode === "staggered") expect(screen.getByRole("button", { name: "Expand Saproling group" })).toHaveTextContent("3");
    } finally {
      cleanup();
      act(() => usePileLossStore.setState({ departedIds: new Set() }));
    }
  });

  it.each([
    { label: "reduced motion", reduced: true, speed: 1 },
    { label: "game speed zero", reduced: false, speed: 0 },
  ])("puts a counted pile straight at its final position with $label alone", ({ reduced, speed }) => {
    motionState.reduced = reduced;
    usePreferencesStore.setState({ animationSpeedMultiplier: speed });
    const { container } = renderGroup({ committedAttackerIds: new Set([1, 2, 3, 4, 5]) });
    const visual = container.querySelector<HTMLElement>("[data-group-visual]")!;
    expect(visual.style.transform).toBe("translateY(-30px)");
    expect(visual.style.transition).toBe("none");
  });

  it("keeps the counted pile transition when motion is enabled", () => {
    const { container } = renderGroup({ committedAttackerIds: new Set([1, 2, 3, 4, 5]) });
    const visual = container.querySelector<HTMLElement>("[data-group-visual]")!;
    expect(visual.style.transition).toContain("transform 220ms");
  });

  it("marks a collapsed pile that may be declared as attackers with a dashed orange outline", () => {
    useUiStore.setState({ combatMode: "attackers" });

    const { container } = renderGroup({ validAttackerIds: new Set([1, 2, 3, 4, 5]) });

    const pileRing = container.querySelector<HTMLElement>('[class*="inset-[-3px]"]');
    expect(pileRing).not.toBeNull();
    expect(pileRing?.className).toContain("outline-dashed");
    expect(pileRing?.className).toContain("outline-orange-400");
  });

  it("keeps the solid orange ring once a pile is picked to attack", () => {
    useUiStore.setState({ combatMode: "attackers", selectedAttackers: [1] });

    const { container } = renderGroup({ validAttackerIds: new Set([1, 2, 3, 4, 5]) });

    const pileRing = container.querySelector<HTMLElement>('[class*="inset-[-3px]"]');
    expect(pileRing?.className).toContain("ring-orange-400");
    expect(pileRing?.className).not.toContain("outline-orange-400");
  });

  it("keeps the solid sky ring on a pile of committed blockers", () => {
    // Submitted blockers are engine facts: the UI's assignment map is already
    // cleared, so only the committed set can keep the pile marked.
    const { container } = renderGroup({ committedBlockerIds: new Set([1]) });

    const pileRing = container.querySelector<HTMLElement>('[class*="inset-[-3px]"]');
    expect(pileRing?.className).toContain("ring-sky-400");
    expect(pileRing?.className).not.toContain("outline-sky-400");
  });

  it("keeps the solid sky ring on a pile holding the picked blocker awaiting its assignment", () => {
    const waitingFor: WaitingFor = {
      type: "DeclareBlockers",
      data: {
        player: 0,
        valid_blocker_ids: [1, 2, 3, 4, 5],
        valid_block_targets: { 1: [10], 2: [10], 3: [10], 4: [10], 5: [10] },
        block_capacities: { 1: 1, 2: 1, 3: 1, 4: 1, 5: 1 },
      },
    };
    useGameStore.setState({ gameState: makeState(waitingFor), waitingFor });
    seedBlockRooms({ 1: [1], 2: [1], 3: [1], 4: [1], 5: [1] });
    useUiStore.setState({
      combatMode: "blockers",
      pendingBlocker: 1,
      combatClickHandler: vi.fn(),
      blockerAssignments: new Map(),
      selectedAttackers: [],
    });

    const { container } = renderGroup();

    // Candidate members are dashed; the one already picked keeps the solid
    // ring the entire pile now carries.
    const pileRing = container.querySelector<HTMLElement>('[class*="inset-[-3px]"]');
    expect(pileRing?.className).toContain("ring-sky-400");
    expect(pileRing?.className).not.toContain("outline-sky-400");
  });

  // DESIGN STEP 4 (∞-pile): an accepted object-growth loop's pile renders ∞, not ×N.
  it("renders five matching creatures as one representative with a prominent count badge", () => {
    const { container } = renderGroup();

    expect(container.querySelectorAll("[data-object-id]")).toHaveLength(1);
    expect(screen.getByRole("button", { name: "Expand Saproling group" })).toHaveTextContent("×5");
  });

  // DESIGN STEP 4 (∞-pile): an accepted object-growth loop's pile renders ∞, not ×N.
  it("renders ∞ instead of ×N for a collapsed unbounded-pile group", () => {
    renderGroup({ group: { ...makeGroup([1, 2, 3, 4, 5]), isUnboundedPile: true } });

    expect(
      screen.getByRole("button", { name: "Expand Saproling group" }),
    ).toHaveTextContent("∞");
  });

  // SHOULD-FIX #1 (singleton trap): count <= 1 → "single" mode renders no count
  // badge, but ∞ is COUNT-INDEPENDENT, so a 1-member pile must still show ∞.
  it("renders ∞ for a single-member unbounded-pile group", () => {
    const { container } = renderGroup({ group: { ...makeGroup([1]), isUnboundedPile: true } });
    const [badge] = container.querySelectorAll("[data-permanent-count]");
    expect(container.querySelectorAll("[data-permanent-count]")).toHaveLength(1);
    expect(badge).toHaveTextContent(/^∞$/);
    expect(badge?.previousElementSibling).toHaveAttribute("data-permanent-card", "1");
    expect(screen.queryByRole("button", { name: /Saproling group/ })).not.toBeInTheDocument();
  });

  it("renders a melded permanent inside the oversized melded frame", () => {
    const melded = gameObjectFactory
      .creature(9, 10)
      .named("Brisela, Voice of Nightmares")
      .withId(6)
      .melded([6, 7])
      .build();
    useGameStore.setState({
      gameState: buildGameState({ objects: buildObjectMap(melded), battlefield: [6] }),
    });

    const { container } = renderGroup({
      group: {
        name: melded.name,
        ids: [6],
        count: 1,
        representative: toCardProps(melded),
        isUnboundedPile: false,
      },
    });

    const frame = container.querySelector("[data-melded-card]");
    expect(frame).not.toBeNull();
    expect(frame?.querySelector('[data-object-id="6"]')).not.toBeNull();
  });

  it("renders an ordinary permanent at the row's card size", () => {
    const { container } = renderGroup({ group: makeGroup([1]) });

    expect(container.querySelector("[data-melded-card]")).toBeNull();
    expect(container.querySelector('[data-object-id="1"]')).not.toBeNull();
    expect(container.querySelector("[data-permanent-count]")).toBeNull();
  });

  it("renders ×N (not ∞) when a group is not an unbounded pile", () => {
    renderGroup({ group: makeGroup([1, 2, 3, 4, 5]) });

    const badge = screen.getByRole("button", { name: "Expand Saproling group" });
    expect(badge).toHaveTextContent("×5");
    expect(badge).not.toHaveTextContent("∞");
  });

  it("regroups manually expanded duplicate creature groups from a stable row control", () => {
    const { container } = renderCreatureRow();

    fireEvent.click(screen.getByRole("button", { name: "Expand Saproling group" }));

    expect(container.querySelectorAll("[data-object-id]")).toHaveLength(5);
    const collapse = screen.getByRole("button", { name: "Collapse Saproling group" });
    expect(collapse).toHaveTextContent(/^×5$/);
    expect(container.querySelectorAll("[data-permanent-count]")).toHaveLength(1);
    expect(collapse.previousElementSibling).toHaveAttribute("data-permanent-card", "1");
    fireEvent.click(collapse);
    expect(container.querySelectorAll("[data-object-id]")).toHaveLength(1);
    fireEvent.click(screen.getByRole("button", { name: "Expand Saproling group" }));

    fireEvent.click(screen.getByRole("button", { name: "Regroup duplicate creature groups" }));

    expect(container.querySelectorAll("[data-object-id]")).toHaveLength(1);
  });

  it.each([
    { size: 3, rowType: "creatures" },
    { size: 5, rowType: "lands" },
  ] as const)("shows one ×$size badge for the first $rowType face and expands on click", ({ size, rowType }) => {
    useUiStore.setState({ combatMode: "blockers" });
    const onExpand = vi.fn();
    const { container } = renderGroup({ group: makeGroup([1, 2, 3, 4, 5].slice(0, size)), rowType, onExpand });
    const badge = screen.getByRole("button", { name: "Expand Saproling group" });
    expect(container.querySelectorAll("[data-permanent-count]")).toHaveLength(1);
    expect(badge.parentElement?.querySelector("[data-permanent-count-anchor]")).toHaveAttribute("data-permanent-card", "1");
    expect(badge).toHaveTextContent(`×${size}`);
    if (size === 3) expect(badge).toHaveClass("ring-sky-400");
    fireEvent.click(badge);
    expect(onExpand).toHaveBeenCalledTimes(1);
  });

  it("takes a mouse press on the count without firing the card's primary click", () => {
    useUiStore.setState({ combatMode: "attackers" });
    const onExpand = vi.fn();
    renderGroup({ validAttackerIds: new Set([1, 2, 3, 4, 5]), onExpand });
    const badge = screen.getByRole("button", { name: "Expand Saproling group" });
    const card = badge.previousElementSibling as HTMLElement;
    expect(card).toHaveAttribute("data-permanent-card");
    const capture = vi.fn();
    Object.defineProperty(card, "setPointerCapture", { configurable: true, value: capture });
    Object.defineProperty(card, "releasePointerCapture", { configurable: true, value: vi.fn() });

    const mouse = { pointerType: "mouse", pointerId: 7, isPrimary: true, button: 0 } as const;
    fireEvent.pointerDown(badge, mouse);
    // A captured pointer sends the rest of the press and its click to the card, as a browser does.
    const target = capture.mock.calls.length > 0 ? card : badge;
    fireEvent.mouseDown(target, { button: 0 });
    fireEvent.pointerUp(target, { ...mouse, buttons: 0 });
    fireEvent.mouseUp(target, { button: 0 });
    fireEvent.click(target);

    expect(onExpand).toHaveBeenCalledTimes(1);
    // The pile's Pick control is always shown while attacking; the card's primary click would open its picker.
    expect(screen.getByRole("button", { name: "Choose Saproling token" })).toHaveAttribute("aria-expanded", "false");
    expect(useUiStore.getState().selectedObjectId).toBeNull();
  });

  it("lifts an engine-selected mana source above the other cards in a staggered group", () => {
    useGameStore.setState({ manaPaymentPreviewSourceIds: [1] });

    const { container } = renderGroup({ group: makeGroup([1, 2]) });

    const selectedSource = container.querySelector('[data-object-id="1"]') as HTMLElement;
    const coveredCard = container.querySelector('[data-object-id="2"]') as HTMLElement;

    expect(selectedSource.parentElement?.style.zIndex).toBe("2");
    expect(coveredCard.parentElement?.style.zIndex).toBe("1");
  });

  it("opens an attacker picker that replaces only this group's selected attackers", () => {
    useUiStore.setState({ combatMode: "attackers", selectedAttackers: [99] });
    renderGroup({ validAttackerIds: new Set([1, 2, 3, 4, 5]) });

    fireEvent.click(screen.getByRole("button", { name: "Choose Saproling token" }));
    fireEvent.click(screen.getByRole("button", { name: "+1" }));

    expect(useUiStore.getState().selectedAttackers).toEqual([99, 1]);

    fireEvent.click(screen.getByRole("button", { name: "All" }));

    expect(useUiStore.getState().selectedAttackers).toEqual([99, 1, 2, 3, 4, 5]);
  });

  it("dispatches a concrete target choice from the picker", () => {
    const waitingFor = buildTargetSelectionWaitingFor({
      data: {
        player: 0,
        pending_cast: buildPendingCast(),
        target_slots: [
          buildTargetSelectionSlot({
            legal_targets: [{ Object: 1 }, { Object: 2 }, { Object: 3 }],
          }),
        ],
        selection: buildTargetSelectionProgress({
          current_legal_targets: [{ Object: 1 }, { Object: 2 }, { Object: 3 }],
        }),
      },
    });
    useGameStore.setState({
      gameState: makeState(waitingFor),
      waitingFor,
    });
    renderGroup({ validTargetObjectIds: new Set([1, 2, 3]) });

    fireEvent.click(screen.getByRole("button", { name: "Choose Saproling token" }));
    fireEvent.click(screen.getByRole("button", { name: "#3" }));

    expect(dispatchAction).toHaveBeenCalledWith({
      type: "ChooseTarget",
      data: { target: { Object: 3 } },
    });
  });

  // CR 608.2d + CR 115.10a: a single-pick resolution choice is answered by one
  // board click, so a collapsed pile must offer its eligible members through the
  // picker. The identical payload as a multi-pick keeps the modal: no picker.
  it("dispatches a single-pick object selection from the collapsed picker", () => {
    const selection = (max: number | undefined): WaitingFor => ({
      type: "ChooseObjectsSelection",
      data: {
        player: 0,
        eligible: [
          { Object: 1 },
          { Object: 2 },
          { Object: 3 },
          { Object: 4 },
          { Object: 5 },
          { Player: 1 },
        ],
        min: 1,
        ...(max === undefined ? {} : { max }),
      },
    });

    for (const max of [2, undefined]) {
      const waitingFor = selection(max);
      useGameStore.setState({ gameState: makeState(waitingFor), waitingFor });
      renderGroup({ validTargetObjectIds: new Set([1, 2, 3, 4, 5]) });
      expect(
        screen.queryByRole("button", { name: "Choose Saproling token" }),
        `max ${max}`,
      ).toBeNull();
      cleanup();
    }
    expect(dispatchAction).not.toHaveBeenCalled();

    const waitingFor = selection(1);
    useGameStore.setState({ gameState: makeState(waitingFor), waitingFor });
    renderGroup({ validTargetObjectIds: new Set([1, 2, 3, 4, 5]) });

    fireEvent.click(screen.getByRole("button", { name: "Choose Saproling token" }));
    fireEvent.click(screen.getByRole("button", { name: "#3" }));

    expect(dispatchAction).toHaveBeenCalledWith({
      type: "ChooseTarget",
      data: { target: { Object: 3 } },
    });
  });

  it("dispatches a concrete equip target from the picker", () => {
    const waitingFor: WaitingFor = {
      type: "EquipTarget",
      data: {
        player: 0,
        equipment_id: 42,
        valid_targets: [1, 2, 3],
      },
    };
    useGameStore.setState({
      gameState: makeState(waitingFor),
      waitingFor,
    });
    renderGroup({ validTargetObjectIds: new Set([1, 2, 3]) });

    fireEvent.click(screen.getByRole("button", { name: "Choose Saproling token" }));
    fireEvent.click(screen.getByRole("button", { name: "#2" }));

    expect(dispatchAction).toHaveBeenCalledWith({
      type: "Equip",
      data: { equipment_id: 42, target_id: 2 },
    });
  });

  it("dispatches an immediate board choice from a collapsed group picker", () => {
    const waitingFor: WaitingFor = {
      type: "StationTarget",
      data: {
        player: 0,
        spacecraft_id: 42,
        eligible_creatures: [1, 2, 3],
      },
    };
    useGameStore.setState({
      gameState: makeState(waitingFor),
      waitingFor,
    });
    renderGroup({ boardChoiceObjectIds: new Set([1, 2, 3]) });

    fireEvent.click(screen.getByRole("button", { name: "Choose Saproling token" }));
    // All eligible creatures in a collapsed group are visually identical, so the
    // picker resolves with a single labelled action instead of a #1..#N list.
    fireEvent.click(screen.getByRole("button", { name: "Station" }));

    expect(dispatchAction).toHaveBeenCalledWith({
      type: "ActivateStation",
      data: { spacecraft_id: 42, creature_id: 1 },
    });
  });

  it("uses delegated untap authority for a collapsed group picker", () => {
    const waitingFor: WaitingFor = {
      type: "UntapChoice",
      data: { player: 1, candidates: [1] },
    };
    const gameState = {
      ...makeState(waitingFor),
      turn_decision_controller: 0,
      active_player: 1,
    };
    useGameStore.setState({ gameState, waitingFor });
    renderGroup({ boardChoiceObjectIds: new Set([1]) });

    fireEvent.click(screen.getByRole("button", { name: "Choose Saproling token" }));
    fireEvent.click(screen.getByRole("button", { name: "Untap" }));

    expect(dispatchAction).toHaveBeenCalledWith({
      type: "ChooseUntap",
      data: { object_id: 1, untap: true },
    });
  });

  it("sacrifices one of many identical tokens with a single action (no #1-#N list) — #4375", () => {
    const waitingFor: WaitingFor = {
      type: "EffectZoneChoice",
      data: {
        player: 0,
        cards: [1, 2, 3, 4, 5],
        count: 1,
        source_id: 99,
        effect_kind: "Sacrifice",
        zone: "Battlefield",
        destination: null,
      },
    };
    useGameStore.setState({
      gameState: makeState(waitingFor),
      waitingFor,
    });
    renderGroup({ boardChoiceObjectIds: new Set([1, 2, 3, 4, 5]) });

    fireEvent.click(screen.getByRole("button", { name: "Choose Saproling token" }));

    // No numbered per-token list — the indistinguishable tokens collapse to one
    // action button labelled by intent.
    expect(screen.queryByRole("button", { name: "#1" })).toBeNull();
    expect(screen.queryByRole("button", { name: "#5" })).toBeNull();
    fireEvent.click(screen.getByRole("button", { name: "Sacrifice" }));

    expect(dispatchAction).toHaveBeenCalledWith({
      type: "SelectCards",
      data: { cards: [1] },
    });
  });

  it("picks a quantity of identical tokens via the stepper for a multi sacrifice — #4375", () => {
    const waitingFor: WaitingFor = {
      type: "EffectZoneChoice",
      data: {
        player: 0,
        cards: [1, 2, 3, 4, 5],
        count: 2,
        source_id: 99,
        effect_kind: "Sacrifice",
        zone: "Battlefield",
        destination: null,
      },
    };
    useGameStore.setState({
      gameState: makeState(waitingFor),
      waitingFor,
    });
    renderGroup({ boardChoiceObjectIds: new Set([1, 2, 3, 4, 5]) });

    fireEvent.click(screen.getByRole("button", { name: "Choose Saproling token" }));

    // Count stepper replaces the #1..#N toggle grid.
    expect(screen.queryByRole("button", { name: "#1" })).toBeNull();
    fireEvent.click(screen.getByRole("button", { name: "+1" }));
    fireEvent.click(screen.getByRole("button", { name: "+1" }));
    fireEvent.click(screen.getByRole("button", { name: "Confirm" }));

    expect(dispatchAction).toHaveBeenCalledWith({
      type: "SelectCards",
      data: { cards: [1, 2] },
    });
  });

});

// Through BattlefieldRow, not GroupedPermanentDisplay directly: BattlefieldRow
// is the single computation of renderMode, and its `blockableAttackerIds`
// conjunct is what replaced the defect this suite used to encode — a group
// containing the defender's OWN valid blockers could never legitimately share
// a groupKey with a committed attacker (a group is per-controller).
describe("BattlefieldRow render mode during blocker declaration", () => {
  function renderRowWithContext(
    group: GroupedPermanentType,
    context: { blockableAttackerIds?: Set<number>; committedAttackerIds?: Set<number> } = {},
  ) {
    return render(
      <BoardInteractionContext.Provider
        value={{
          activatableObjectIds: new Set(),
          blockableAttackerIds: context.blockableAttackerIds ?? new Set(),
          boardChoiceObjectIds: new Set(),
          committedAttackerIds: context.committedAttackerIds ?? new Set(),
          committedBlockerIds: new Set<number>(),
          incomingAttackerCounts: new Map(),
          manaTappableObjectIds: new Set(),
          selectableSacrificeObjectIds: new Set(),
          selectableManaCostCreatureIds: new Set(),
          showActivationRings: true,
          undoableTapObjectIds: new Set(),
          validAttackerIds: new Set(),
          validTargetObjectIds: new Set(),
        }}
      >
        <BattlefieldRow groups={[group]} rowType="creatures" />
      </BoardInteractionContext.Provider>,
    );
  }

  beforeEach(() => {
    useUiStore.setState({ combatMode: "blockers" });
  });

  afterEach(() => {
    cleanup();
  });

  it("keeps a large blockable attacker pile collapsed during blocker declaration", () => {
    const ids = [1, 2, 3, 4, 5, 6];
    const { container } = renderRowWithContext(makeGroup(ids), {
      blockableAttackerIds: new Set(ids),
    });

    const cards = container.querySelectorAll("[data-object-id]");
    expect(cards).toHaveLength(1);
    expect(cards[0].getAttribute("data-grouped-ids")).toBe(ids.join(" "));
  });

  it("expands a small blockable attacker group during blocker declaration without offering a collapse it cannot close", () => {
    const ids = [1, 2, 3];
    const { container } = renderRowWithContext(makeGroup(ids), {
      blockableAttackerIds: new Set(ids),
    });

    expect(container.querySelectorAll("[data-object-id]")).toHaveLength(3);
    expect(screen.queryByRole("button", { name: "Collapse Saproling group" })).not.toBeInTheDocument();
  });

  it("does not expand a small group whose attackers this player cannot block", () => {
    const ids = [1, 2, 3];
    const { container } = renderRowWithContext(makeGroup(ids), {
      committedAttackerIds: new Set(ids),
    });

    // Staggered mode still mounts every member, so member count alone does
    // not distinguish the two; the badge does.
    expect(container.querySelectorAll("[data-object-id]")).toHaveLength(3);
    expect(screen.getByRole("button", { name: "Expand Saproling group" })).toBeInTheDocument();
    expect(screen.queryByRole("button", { name: "Collapse Saproling group" })).not.toBeInTheDocument();
  });
});

// Real component path: ActionButton's blocker click + Confirm, a uniform
// counted pile through BattlefieldRow, and the two blockers through
// PermanentCard. Mixed destinations have their own expanded-card regression
// below; they must no longer be used as the collapsed-picker fixture.
// Blocker 100 reaches 14..17, blocker 101 reaches 11..17. Member 15 must be
// blocked, and member 17 needs two blockers; each axis remains independently
// addressable through the uniform pile's picker.
describe("collapsed attacker pile blocker-assignment picker (integration)", () => {
  const PILE_IDS = [11, 12, 13, 14, 15, 16, 17];

  const DEFAULT_ATTACKERS: AttackerInfo[] = [
    { object_id: 11, defending_player: 0, attack_target: { type: "Player", data: 0 } },
    { object_id: 12, defending_player: 0, attack_target: { type: "Player", data: 0 } },
    { object_id: 13, defending_player: 0, attack_target: { type: "Player", data: 0 } },
    { object_id: 14, defending_player: 0, attack_target: { type: "Player", data: 0 } },
    { object_id: 15, defending_player: 0, attack_target: { type: "Player", data: 0 } },
    { object_id: 16, defending_player: 0, attack_target: { type: "Player", data: 0 } },
    { object_id: 17, defending_player: 0, attack_target: { type: "Player", data: 0 } },
  ];

  function attackerObject(id: number): GameObject {
    return buildGameObject({
      id,
      card_id: 900,
      name: "Scute Swarm",
      owner: 1,
      controller: 1,
      power: 1,
      toughness: 1,
      card_types: { supertypes: [], core_types: ["Creature"], subtypes: ["Insect"] },
      color: ["Green"],
      base_power: 1,
      base_toughness: 1,
      base_color: ["Green"],
      timestamp: id,
    });
  }

  function blockerObject(id: number, name: string, overrides: Partial<GameObject> = {}): GameObject {
    return buildGameObject({
      id,
      card_id: 901 + id,
      name,
      owner: 0,
      controller: 0,
      power: 2,
      toughness: 2,
      card_types: { supertypes: [], core_types: ["Creature"], subtypes: ["Bear"] },
      color: ["Green"],
      base_power: 2,
      base_toughness: 2,
      base_color: ["Green"],
      timestamp: id,
      ...overrides,
    });
  }

  // The engine's block-draft rooms for the default prompt: Grizzly Bears (100)
  // may block one attacker, Foriysian Brigade (101) two, indexed by held direct edges.
  const DEFAULT_ROOMS = { 100: [1], 101: [2, 1] };

  function pileGroup(): GroupedPermanentType {
    return {
      name: "Scute Swarm",
      ids: PILE_IDS,
      count: PILE_IDS.length,
      representative: toCardProps(attackerObject(PILE_IDS[0])),
      isUnboundedPile: false,
    };
  }

  function blockersPrompt(
    overrides: Partial<Extract<WaitingFor, { type: "DeclareBlockers" }>["data"]> = {},
  ): WaitingFor {
    return {
      type: "DeclareBlockers",
      data: {
        player: 0,
        valid_blocker_ids: [100, 101],
        valid_block_targets: { 100: [14, 15, 16, 17], 101: [11, 12, 13, 14, 15, 16, 17] },
        block_requirements: { 17: { count: 2 } },
        must_be_blocked_targets: { 100: [15], 101: [15] },
        // 100 is an ordinary one-blocker creature; 101 may block two.
        block_capacities: { 100: 1, 101: 2 },
        block_draft_rooms: DEFAULT_ROOMS,
        ...overrides,
      },
    };
  }

  function renderBoard(
    waitingFor: WaitingFor,
    attackers: AttackerInfo[] = DEFAULT_ATTACKERS,
    rooms: Record<string, number[]> | null = DEFAULT_ROOMS,
  ) {
    const objects = buildObjectMap(
      ...PILE_IDS.map(attackerObject),
      blockerObject(100, "Grizzly Bears"),
      // "This creature can block an additional creature each combat."
      blockerObject(101, "Foriysian Brigade", {
        toughness: 4,
        base_toughness: 4,
        card_types: { supertypes: [], core_types: ["Creature"], subtypes: ["Human", "Soldier"] },
        color: ["White"],
        base_color: ["White"],
      }),
    );
    const gameState = buildGameState({
      objects,
      battlefield: [...PILE_IDS, 100, 101],
      players: buildPlayers([{ id: 0 }, { id: 1 }]),
      waiting_for: waitingFor,
      derived: {
        attack_targets: Object.fromEntries(attackers.map(attacker => [String(attacker.object_id), attacker.attack_target] as const)),
      },
      combat: {
        attackers,
        blocker_assignments: {},
        blocker_to_attacker: {},
        blockers_declared_by: [],
        pending_blocker_declaration_events: [],
        damage_assignments: {},
        first_strike_done: false,
        damage_step_index: null,
        pending_damage: [],
        regular_damage_done: false,
      },
    });
    useGameStore.setState({ gameState, waitingFor, legalActions: [] });
    if (rooms) seedBlockRooms(rooms);

    return render(
      <BoardInteractionContext.Provider
        value={{
          activatableObjectIds: new Set(),
          blockableAttackerIds: new Set(PILE_IDS),
          boardChoiceObjectIds: new Set(),
          committedAttackerIds: new Set(PILE_IDS),
          committedBlockerIds: new Set<number>(),
          incomingAttackerCounts: new Map(),
          manaTappableObjectIds: new Set(),
          selectableSacrificeObjectIds: new Set(),
          selectableManaCostCreatureIds: new Set(),
          showActivationRings: true,
          undoableTapObjectIds: new Set(),
          validAttackerIds: new Set(),
          validTargetObjectIds: new Set(),
        }}
      >
        <ActionButton />
        <BattlefieldRow groups={[pileGroup()]} rowType="creatures" />
        <PermanentCard objectId={100} />
        <PermanentCard objectId={101} />
      </BoardInteractionContext.Provider>,
    );
  }

  function clickPermanent(container: HTMLElement, id: number) {
    fireEvent.click(container.querySelector(`[data-object-id="${id}"]`) as HTMLElement);
  }

  function groupWhere(predicate: (label: string) => boolean) {
    return screen.getAllByRole("group").find((g) => predicate(g.getAttribute("aria-label") ?? ""))!;
  }

  beforeEach(() => {
    useUiStore.setState({
      combatMode: null,
      selectedAttackers: [],
      pendingBlocker: null,
      blockerAssignments: new Map(),
      blockOffer: null,
      combatClickHandler: null,
    });
    vi.mocked(dispatchAction).mockClear();
  });

  afterEach(() => {
    cleanup();
  });

  it("offers no picker on the pile before a blocker is pending", () => {
    renderBoard(blockersPrompt());

    expect(screen.queryByRole("button", { name: "Choose Scute Swarm token" })).not.toBeInTheDocument();
  });

  it("stages no implicit edge from a click on the collapsed pile face while no offer is live, and opens the same picker once it is", () => {
    // Seven matching attackers stay collapsed (five or more). The prompt carries its own rooms, so the
    // offer binds with the first render; a seat that has no live offer (an undo pending, another
    // seat's turn) must never turn a face click into a block on the representative.
    const { container } = renderBoard(blockersPrompt(), DEFAULT_ATTACKERS, null);
    expect(useUiStore.getState().blockOffer?.rooms).toEqual(DEFAULT_ROOMS);
    act(() => useUiStore.setState({ blockOffer: null }));

    clickPermanent(container, 100);
    clickPermanent(container, PILE_IDS[0]);

    expect(useUiStore.getState().pendingBlocker).toBeNull();
    expect(useUiStore.getState().blockerAssignments.size).toBe(0);
    expect(screen.queryByRole("button", { name: "Choose Scute Swarm token" })).not.toBeInTheDocument();
    expect(dispatchAction).not.toHaveBeenCalled();

    // The ready board: the blocker picks, the face opens the picker, and nothing is staged until a choice is made.
    seedBlockRooms(DEFAULT_ROOMS);
    clickPermanent(container, 100);
    expect(useUiStore.getState().pendingBlocker).toBe(100);
    clickPermanent(container, PILE_IDS[0]);

    expect(useUiStore.getState().blockerAssignments.size).toBe(0);
    const mustBeBlockedGroup = groupWhere((label) => label.includes("Must be blocked"));
    fireEvent.click(within(mustBeBlockedGroup).getByRole("button", { name: "+1" }));
    fireEvent.click(screen.getByRole("button", { name: "Confirm Blockers (1)" }));
    expect(dispatchAction).toHaveBeenLastCalledWith({
      type: "DeclareBlockers",
      data: { assignments: [[100, 15]] },
    });
  });

  it("assigns the must-be-blocked stack member, not the lowest legal id", () => {
    const { container } = renderBoard(blockersPrompt());

    clickPermanent(container, 100);
    fireEvent.click(screen.getByRole("button", { name: "Choose Scute Swarm token" }));

    // 11-13 are illegal for blocker 100. Its ordinary stack chooses 14
    // before 16; member 15 stays separately reachable by its requirement.
    const plainYou = groupWhere((label) => label.startsWith("You") && !label.includes("Must be blocked"));
    expect(within(plainYou).getByText("0 / 1")).toBeInTheDocument();

    const mustBeBlockedGroup = groupWhere((label) => label.includes("Must be blocked"));
    fireEvent.click(within(mustBeBlockedGroup).getByRole("button", { name: "+1" }));
    fireEvent.click(screen.getByRole("button", { name: "Confirm Blockers (1)" }));

    expect(dispatchAction).toHaveBeenLastCalledWith({
      type: "DeclareBlockers",
      data: { assignments: [[100, 15]] },
    });
  });

  it("distinguishes must-be-blocked and minimum-blocker requirements within one attack destination", async () => {
    const { container } = renderBoard(blockersPrompt());
    clickPermanent(container, 100);
    fireEvent.click(screen.getByRole("button", { name: "Choose Scute Swarm token" }));

    const needsTwo = () => groupWhere((label) => label.includes("Needs 2"));
    const mustBeBlocked = () =>
      groupWhere((label) => label.includes("Must be blocked"));
    const plainYou = () =>
      groupWhere((label) => label.startsWith("You") && !label.includes("Must be blocked"));

    fireEvent.click(within(needsTwo()).getByRole("button", { name: "+1" }));
    await act(async () => { fireEvent.click(screen.getByRole("button", { name: /Confirm Blockers/ })); });
    expect(dispatchAction).toHaveBeenLastCalledWith({
      type: "DeclareBlockers",
      data: { assignments: [[100, 17]] },
    });

    fireEvent.click(within(needsTwo()).getByRole("button", { name: "-1" }));
    fireEvent.click(within(plainYou()).getByRole("button", { name: "+1" }));
    await act(async () => { fireEvent.click(screen.getByRole("button", { name: /Confirm Blockers/ })); });
    expect(dispatchAction).toHaveBeenLastCalledWith({
      type: "DeclareBlockers",
      data: { assignments: [[100, 14]] },
    });

    fireEvent.click(within(plainYou()).getByRole("button", { name: "-1" }));
    fireEvent.click(within(mustBeBlocked()).getByRole("button", { name: "+1" }));
    fireEvent.click(screen.getByRole("button", { name: /Confirm Blockers/ }));
    expect(dispatchAction).toHaveBeenLastCalledWith({
      type: "DeclareBlockers",
      data: { assignments: [[100, 15]] },
    });
  });

  it("makes differently aimed attackers individually clickable instead of opening a pile picker", () => {
    const attackers: AttackerInfo[] = DEFAULT_ATTACKERS.map(attacker =>
      attacker.object_id >= 16
        ? { ...attacker, attack_target: { type: "Planeswalker", data: 50 } }
        : attacker);
    const { container } = renderBoard(blockersPrompt(), attackers);
    expect(container.querySelectorAll("[data-permanent-card]")).toHaveLength(9);
    expect(container.querySelector("[data-group-visual]")).toBeNull();
    clickPermanent(container, 100);
    expect(screen.queryByRole("button", { name: "Choose Scute Swarm token" })).toBeNull();
    clickPermanent(container, 17);
    fireEvent.click(screen.getByRole("button", { name: "Confirm Blockers (1)" }));
    expect(dispatchAction).toHaveBeenLastCalledWith({
      type: "DeclareBlockers", data: { assignments: [[100, 17]] },
    });
  });

  it("keeps a prior assignment when switching the pending blocker, splitting out other-assigned blockers", async () => {
    const { container } = renderBoard(blockersPrompt());
    clickPermanent(container, 100);
    fireEvent.click(screen.getByRole("button", { name: "Choose Scute Swarm token" }));
    const plainYou = groupWhere((label) => label.startsWith("You") && !label.includes("Must be blocked"));
    fireEvent.click(within(plainYou).getByRole("button", { name: "+1" }));

    // Switch the pending blocker without confirming — 100 keeps its pick (14),
    // so switching to 101 must split its own-attack-target "You" stack around
    // 14 rather than merging it back in.
    clickPermanent(container, 101);

    const blockedByGroup = () => groupWhere((label) => label.includes("Blocked by Grizzly Bears"));
    const plainGroup = () =>
      groupWhere(
        (label) => label.startsWith("You") && !label.includes("Blocked by") && !label.includes("Must be blocked"),
      );
    expect(within(blockedByGroup()).getByText("0 / 1")).toBeInTheDocument();
    // 101 "Foriysian Brigade" may block two (block_capacities), so its own
    // unblocked stack of 4 candidates reads a ceiling of 2, not its size.
    expect(plainGroup().getAttribute("aria-label")).toContain("Unblocked");
    expect(within(plainGroup()).getByText("0 / 2")).toBeInTheDocument();

    fireEvent.click(within(plainGroup()).getByRole("button", { name: "+1" }));
    fireEvent.click(within(plainGroup()).getByRole("button", { name: "+1" }));
    expect(plainGroup().getAttribute("aria-label")).not.toContain("Unblocked");
    expect(within(plainGroup()).getByText("2 / 2")).toBeInTheDocument();
    fireEvent.click(within(plainGroup()).getByRole("button", { name: "-1" }));
    expect(within(plainGroup()).getByText("1 / 2")).toBeInTheDocument();

    await act(async () => { fireEvent.click(screen.getByRole("button", { name: /Confirm Blockers/ })); });
    expect(dispatchAction).toHaveBeenLastCalledWith({
      type: "DeclareBlockers",
      data: { assignments: [[100, 14], [101, 11]] },
    });

    // A second block on an attacker already assigned a blocker is not gated
    // client-side: 101 also blocks 14, which 100 already blocks — and this
    // stays within 101's own published capacity of 2 (11 and 14).
    fireEvent.click(within(blockedByGroup()).getByRole("button", { name: "+1" }));
    fireEvent.click(screen.getByRole("button", { name: /Confirm Blockers/ }));
    expect(dispatchAction).toHaveBeenLastCalledWith({
      type: "DeclareBlockers",
      data: { assignments: [[100, 14], [101, 11], [101, 14]] },
    });

    // 101 has now spent its whole capacity (11, 14), so its plain stack's
    // remaining member (12, 13) reads a ceiling of exactly its one assignment.
    expect(within(plainGroup()).getByText("1 / 1")).toBeInTheDocument();
    expect(within(plainGroup()).getByRole("button", { name: "+1" })).toBeDisabled();

    // The badge reflects both pile members with direct block selections (11, 14).
    expect(screen.getByText("block targets 2")).toBeInTheDocument();
  });

  it("assigns a blocker-side must-block requirement (no must-be-blocked axis)", () => {
    const { container } = renderBoard(
      blockersPrompt({
        must_be_blocked_targets: {},
        blocker_constraints: { 100: { kind: "MustBlock", attackers: [14] } },
      }),
    );
    clickPermanent(container, 100);
    fireEvent.click(screen.getByRole("button", { name: "Choose Scute Swarm token" }));

    const mustBlockGroup = groupWhere((label) => /Must block/.test(label));

    fireEvent.click(within(mustBlockGroup).getByRole("button", { name: "+1" }));
    fireEvent.click(screen.getByRole("button", { name: "Confirm Blockers (1)" }));

    expect(dispatchAction).toHaveBeenLastCalledWith({
      type: "DeclareBlockers",
      data: { assignments: [[100, 14]] },
    });
  });

  it("splits stacks by band membership (CR 702.22c)", () => {
    // Isolate the band axis: three of blocker 100's legal targets share every
    // other axis (Player target, no requirement, no must-block/must-be-blocked,
    // no other blocker assigned) but differ only by band.
    const bandedAttackers: AttackerInfo[] = DEFAULT_ATTACKERS.map((attacker) => {
      if (attacker.object_id === 14) return { ...attacker, band_id: 5 };
      if (attacker.object_id === 16) return { ...attacker, band_id: 2, attack_target: { type: "Player", data: 0 } };
      if (attacker.object_id === 17) return { ...attacker, band_id: null, attack_target: { type: "Player", data: 0 } };
      return attacker;
    });
    const { container } = renderBoard(
      blockersPrompt({
        valid_block_targets: { 100: [14, 16, 17], 101: [11, 12, 13, 14, 15, 16, 17] },
        block_requirements: {},
        must_be_blocked_targets: {},
      }),
      bandedAttackers,
    );
    clickPermanent(container, 100);
    fireEvent.click(screen.getByRole("button", { name: "Choose Scute Swarm token" }));

    // Band ids are relabelled to a 1-based ordinal over the distinct ids
    // present, ascending: band 2 (member 16) is "Band 1", band 5 (member 14)
    // is "Band 2".
    const bandOne = groupWhere((label) => label.includes("Band 1"));
    const bandTwo = groupWhere((label) => label.includes("Band 2"));
    const bandless = groupWhere((label) => label.startsWith("You") && !label.includes("Band"));
    expect(within(bandOne).getByText("0 / 1")).toBeInTheDocument();
    expect(within(bandTwo).getByText("0 / 1")).toBeInTheDocument();
    expect(within(bandless).getByText("0 / 1")).toBeInTheDocument();

    fireEvent.click(within(bandTwo).getByRole("button", { name: "+1" }));
    fireEvent.click(screen.getByRole("button", { name: "Confirm Blockers (1)" }));

    expect(dispatchAction).toHaveBeenLastCalledWith({
      type: "DeclareBlockers",
      data: { assignments: [[100, 14]] },
    });
  });

  it("shows a band-mate of another blocker's pick by its own direct assignments", async () => {
    // Attackers 14 and 15 share band 5 and both attack Player 0 (their
    // DEFAULT_ATTACKERS target already), isolating the band axis.
    const bandedAttackers: AttackerInfo[] = DEFAULT_ATTACKERS.map((attacker) =>
      attacker.object_id === 14 || attacker.object_id === 15
        ? { ...attacker, band_id: 5 }
        : attacker,
    );
    const { container } = renderBoard(
      blockersPrompt({
        valid_block_targets: { 100: [14, 15], 101: [14, 15] },
        block_requirements: {},
        must_be_blocked_targets: {},
      }),
      bandedAttackers,
    );

    // Blocker 101 directly assigns 14 (lowest-id member).
    clickPermanent(container, 101);
    fireEvent.click(screen.getByRole("button", { name: "Choose Scute Swarm token" }));
    const bandStackFor101 = groupWhere((label) => label.includes("Band 1"));
    fireEvent.click(within(bandStackFor101).getByRole("button", { name: "+1" }));
    await act(async () => { fireEvent.click(screen.getByRole("button", { name: "Confirm Blockers (1)" })); });

    // The pile's badge counts only the one direct block target (14); 15 has none.
    expect(screen.getByText("block targets 1")).toBeInTheDocument();

    // Blocker 100's picker shows 14 and 15 in two separate stacks (each keeps
    // its own direct assignments), both still carrying the "Band 1" chip.
    clickPermanent(container, 100);
    expect(screen.getAllByRole("group")).toHaveLength(2);
    const blockedGroup = groupWhere(
      (label) => label.includes("Band 1") && label.includes("Blocked by Foriysian Brigade"),
    );
    const neutralGroup = groupWhere(
      (label) => label.includes("Band 1") && !label.includes("Blocked by"),
    );
    expect(within(blockedGroup).getByText("0 / 1")).toBeInTheDocument();
    expect(neutralGroup.getAttribute("aria-label")).not.toContain("Unblocked");
    expect(within(neutralGroup).getByText("0 / 1")).toBeInTheDocument();

    fireEvent.click(within(blockedGroup).getByRole("button", { name: "All" }));
    fireEvent.click(screen.getByRole("button", { name: /Confirm Blockers/ }));
    expect(dispatchAction).toHaveBeenLastCalledWith({
      type: "DeclareBlockers",
      data: { assignments: [[101, 14], [100, 14]] },
    });

    expect(within(groupWhere((label) => label.includes("Blocked by Foriysian Brigade"))).getByText(
      "1 / 1",
    )).toBeInTheDocument();
    const stillNeutral = groupWhere((label) => label.includes("Band 1") && !label.includes("Blocked by"));
    expect(stillNeutral.getAttribute("aria-label")).not.toContain("Unblocked");
    expect(within(stillNeutral).getByText("0 / 0")).toBeInTheDocument();
    expect(within(stillNeutral).getByRole("button", { name: "+1" })).toBeDisabled();

    expect(screen.getByText("block targets 1")).toBeInTheDocument();
  });

  it("keeps a band's ordinal stable across different pending blockers instead of renumbering per picker (CR 702.22c)", () => {
    const bandedAttackers: AttackerInfo[] = DEFAULT_ATTACKERS.map((attacker) => {
      if (attacker.object_id === 14) return { ...attacker, band_id: 5 };
      if (attacker.object_id === 16) return { ...attacker, band_id: 2, attack_target: { type: "Player", data: 0 } };
      if (attacker.object_id === 17) return { ...attacker, band_id: null, attack_target: { type: "Player", data: 0 } };
      return attacker;
    });
    const { container } = renderBoard(
      blockersPrompt({
        // Blocker 100 never sees band 2 (member 16) at all — only band 5.
        valid_block_targets: { 100: [14, 17], 101: [14, 16, 17] },
        block_requirements: {},
        must_be_blocked_targets: {},
      }),
      bandedAttackers,
    );

    clickPermanent(container, 100);
    fireEvent.click(screen.getByRole("button", { name: "Choose Scute Swarm token" }));
    // Ordinals are assigned over every attacker in combat (ascending band id:
    // 2 then 5), not just this picker's own stacks — so band 5 (member 14)
    // reads "Band 2" even though blocker 100's picker has no "Band 1" stack.
    const bandTwoFor100 = groupWhere((label) => label.includes("Band 2"));
    expect(within(bandTwoFor100).getByText("0 / 1")).toBeInTheDocument();

    clickPermanent(container, 101);
    // Switching to blocker 101 (whose stacks add band 2, member 16) must not
    // renumber band 5: it stays "Band 2".
    const bandOneFor101 = groupWhere((label) => label.includes("Band 1"));
    const bandTwoFor101 = groupWhere((label) => label.includes("Band 2"));
    expect(within(bandOneFor101).getByText("0 / 1")).toBeInTheDocument();
    expect(within(bandTwoFor101).getByText("0 / 1")).toBeInTheDocument();
  });

  it("clamps 'All' to an ordinary blocker's published capacity", () => {
    const { container } = renderBoard(
      blockersPrompt({ block_capacities: { 100: 1, 101: 1 } }),
      DEFAULT_ATTACKERS,
      { 100: [1], 101: [1] },
    );
    clickPermanent(container, 101);
    fireEvent.click(screen.getByRole("button", { name: "Choose Scute Swarm token" }));

    const plainGroup = groupWhere(
      (label) => label.startsWith("You") && !label.includes("Blocked by") && !label.includes("Must be blocked"),
    );
    expect(plainGroup.getAttribute("aria-label")).toContain("Unblocked");
    expect(within(plainGroup).getByText("0 / 1")).toBeInTheDocument();

    fireEvent.click(within(plainGroup).getByRole("button", { name: "All" }));
    expect(plainGroup.getAttribute("aria-label")).not.toContain("Unblocked");
    expect(within(plainGroup).getByText("1 / 1")).toBeInTheDocument();
    expect(within(plainGroup).getByRole("button", { name: "+1" })).toBeDisabled();

    fireEvent.click(screen.getByRole("button", { name: "Confirm Blockers (1)" }));
    expect(dispatchAction).toHaveBeenLastCalledWith({
      type: "DeclareBlockers",
      data: { assignments: [[101, 11]] },
    });
  });

  it("keeps the pending blocker's own band pick and its band-mates in one stack, and counts only the direct pick", () => {
    const bandedAttackers: AttackerInfo[] = DEFAULT_ATTACKERS.map((attacker) =>
      attacker.object_id === 14 || attacker.object_id === 15 || attacker.object_id === 16
        ? { ...attacker, band_id: 5, attack_target: { type: "Player" as const, data: 0 } }
        : attacker,
    );
    const { container } = renderBoard(
      blockersPrompt({
        valid_block_targets: { 100: [14, 15, 16] },
        block_requirements: {},
        must_be_blocked_targets: {},
      }),
      bandedAttackers,
    );

    clickPermanent(container, 100);
    fireEvent.click(screen.getByRole("button", { name: "Choose Scute Swarm token" }));
    expect(screen.getAllByRole("group")).toHaveLength(1);
    expect(within(groupWhere(() => true)).getByText("0 / 1")).toBeInTheDocument();

    fireEvent.click(within(groupWhere(() => true)).getByRole("button", { name: "All" }));
    fireEvent.click(screen.getByRole("button", { name: "Confirm Blockers (1)" }));
    expect(dispatchAction).toHaveBeenLastCalledWith({
      type: "DeclareBlockers",
      data: { assignments: [[100, 14]] },
    });

    expect(screen.getAllByRole("group")).toHaveLength(1);
    const stack = groupWhere(() => true);
    expect(within(stack).getByText("1 / 1")).toBeInTheDocument();
    expect(within(stack).getByRole("button", { name: "+1" })).toBeDisabled();
    expect(stack.getAttribute("aria-label")).not.toContain("Unblocked");

    // The pile's badge counts only the direct pick (14).
    expect(screen.getByText("block targets 1")).toBeInTheDocument();

    fireEvent.click(within(stack).getByRole("button", { name: "-1" }));
    expect(screen.getAllByRole("group")).toHaveLength(1);
    expect(within(groupWhere(() => true)).getByText("0 / 1")).toBeInTheDocument();
  });

  it("enters both direct blocks a capacity-2 blocker owes a must-be-blocked band (CR 509.1c)", async () => {
    const bandedAttackers: AttackerInfo[] = DEFAULT_ATTACKERS.map((attacker) =>
      attacker.object_id === 14 || attacker.object_id === 15
        ? { ...attacker, band_id: 5, attack_target: { type: "Player" as const, data: 0 } }
        : attacker,
    );
    const { container } = renderBoard(
      blockersPrompt({
        valid_block_targets: { 101: [14, 15] },
        must_be_blocked_targets: { 101: [14, 15] },
        block_requirements: {},
      }),
      bandedAttackers,
    );

    clickPermanent(container, 101);
    fireEvent.click(screen.getByRole("button", { name: "Choose Scute Swarm token" }));
    const mustBeBlockedGroup = groupWhere((label) => label.includes("Must be blocked"));
    expect(within(mustBeBlockedGroup).getByText("0 / 2")).toBeInTheDocument();

    fireEvent.click(within(mustBeBlockedGroup).getByRole("button", { name: "All" }));
    await act(async () => { fireEvent.click(screen.getByRole("button", { name: "Confirm Blockers (2)" })); });
    expect(dispatchAction).toHaveBeenLastCalledWith({
      type: "DeclareBlockers",
      data: { assignments: [[101, 14], [101, 15]] },
    });
    expect(within(mustBeBlockedGroup).getByText("2 / 2")).toBeInTheDocument();

    fireEvent.click(within(mustBeBlockedGroup).getByRole("button", { name: "-1" }));
    expect(screen.getAllByRole("group")).toHaveLength(1);
    const stillMustBeBlocked = groupWhere((label) => label.includes("Must be blocked"));
    expect(within(stillMustBeBlocked).getByText("1 / 2")).toBeInTheDocument();
    expect(within(stillMustBeBlocked).getByRole("button", { name: "+1" })).toBeEnabled();

    await act(async () => { fireEvent.click(screen.getByRole("button", { name: "Confirm Blockers (1)" })); });
    expect(dispatchAction).toHaveBeenLastCalledWith({
      type: "DeclareBlockers",
      data: { assignments: [[101, 14]] },
    });

    fireEvent.click(within(groupWhere((label) => label.includes("Must be blocked"))).getByRole("button", { name: "+1" }));
    fireEvent.click(screen.getByRole("button", { name: "Confirm Blockers (2)" }));
    expect(dispatchAction).toHaveBeenLastCalledWith({
      type: "DeclareBlockers",
      data: { assignments: [[101, 14], [101, 15]] },
    });
  });

  // The drag case stubs the hit test.
  afterEach(() => { Reflect.deleteProperty(document, "elementFromPoint"); });

  it("draws no valid aim on a pile that the drag itself turns into a picker", () => {
    const { container } = renderBoard(blockersPrompt());
    // Foriysian Brigade: it may block the pile's face, Scute Swarm 11.
    const blocker = container.querySelector('[data-permanent-card="101"]')!;
    const face = container.querySelector('[data-permanent-card="11"]')!;
    expect(face).not.toHaveAttribute("data-click-opens");
    Object.defineProperty(document, "elementFromPoint", { value: () => face, configurable: true });
    const mouse = { button: 0, isPrimary: true, pointerId: 1, pointerType: "mouse", clientY: 10 };

    fireEvent.pointerDown(blocker, { ...mouse, clientX: 10 });
    fireEvent.pointerMove(blocker, { ...mouse, clientX: 40, buttons: 1 });

    expect(face).toHaveAttribute("data-click-opens");
    expect(document.querySelector("body > svg line[stroke-width='6']")).toHaveAttribute("stroke", "#e2e8f0");
    fireEvent.pointerUp(window, { ...mouse, clientX: 40 });
  });

  it("offers no picker on the pile when the prompt belongs to another player", () => {
    renderBoard(blockersPrompt({ player: 1 }));
    // Isolate the waitingForPlayer gate from the (also-null, since ActionButton
    // never enters "combat-blockers" mode for another player's prompt) combat
    // mode: force combatMode as if a blocker were already pending, flushed so
    // the picker's memo recomputes against it.
    act(() => {
      useUiStore.setState({ pendingBlocker: 100, combatMode: "blockers" });
    });

    expect(screen.queryByRole("button", { name: "Choose Scute Swarm token" })).not.toBeInTheDocument();
  });

  it("offers the picker on the pile when the prompt belongs to the local player", () => {
    renderBoard(blockersPrompt({ player: 0 }));
    act(() => {
      useUiStore.setState({ pendingBlocker: 100, combatMode: "blockers" });
    });

    expect(screen.getByRole("button", { name: "Choose Scute Swarm token" })).toBeInTheDocument();
  });

  it("shows two blocks into one collapsed pile as two arrows that land apart", () => {
    const waitingFor = blockersPrompt({
      block_requirements: {},
      must_be_blocked_targets: {},
      block_capacities: { 100: 1, 101: 2 },
      block_draft_rooms: DEFAULT_ROOMS,
    });
    const { container } = renderBoard(waitingFor);

    clickPermanent(container, 101);
    fireEvent.click(screen.getByRole("button", { name: "Choose Scute Swarm token" }));
    const plainGroup = () =>
      groupWhere(
        (label) =>
          label.startsWith("You") && !label.includes("Blocked by") && !label.includes("Must be blocked"),
      );
    expect(within(plainGroup()).getByText("0 / 2")).toBeInTheDocument();
    fireEvent.click(within(plainGroup()).getByRole("button", { name: "+1" }));
    fireEvent.click(within(plainGroup()).getByRole("button", { name: "+1" }));

    expect(useUiStore.getState().blockerAssignments.get(101)?.size).toBe(2);

    const pileRect = new DOMRect(300, 120, 60, 84);
    const blockerRect = new DOMRect(300, 320, 60, 84);
    const originalRect = HTMLElement.prototype.getBoundingClientRect;
    const rectSpy = vi.spyOn(HTMLElement.prototype, "getBoundingClientRect").mockImplementation(function (this: HTMLElement) {
      const objectId = this.dataset.objectId;
      if (objectId != null) {
        return PILE_IDS.includes(Number(objectId)) ? pileRect : blockerRect;
      }
      return originalRect.call(this);
    });
    const rafCallbacks: FrameRequestCallback[] = [];
    const rafSpy = vi.spyOn(window, "requestAnimationFrame").mockImplementation((callback) => {
      rafCallbacks.push(callback);
      return rafCallbacks.length;
    });

    try {
      render(<ArrowLayer />);
      let timestamp = 0;
      for (let frame = 0; frame < 40; frame++) {
        const pending = rafCallbacks.splice(0);
        if (pending.length === 0) break;
        timestamp += 16;
        act(() => {
          for (const callback of pending) callback(timestamp);
        });
      }

      const overlay = document.querySelector("[data-arrow-overlay]");
      expect(overlay).not.toBeNull();
      const arrows = overlay!.querySelectorAll("[data-arrow-key]");
      expect(arrows).toHaveLength(2);

      const ends = Array.from(arrows, (arrow) => {
        const place = arrow.querySelector("[data-arrow-head]")?.getAttribute("transform") ?? "";
        const [x, y] = place.match(/-?\d+(?:\.\d+)?/g)?.map(Number) ?? [];
        return { x, y };
      });
      expect(Math.hypot(ends[0].x - ends[1].x, ends[0].y - ends[1].y)).toBeGreaterThanOrEqual(12);
    } finally {
      rafSpy.mockRestore();
      rectSpy.mockRestore();
    }
  });
});

describe("GroupedPermanentDisplay target choice gate", () => {
  const BEAR_IDS = [401, 402, 403, 404, 405];

  function grizzlyBears(id: number, controller = 0): GameObject {
    return buildGameObject({
      id,
      card_id: 400 + id,
      owner: controller,
      controller,
      zone: "Battlefield",
      name: "Grizzly Bears",
      power: 2,
      toughness: 2,
      base_power: 2,
      base_toughness: 2,
      card_types: { supertypes: [], core_types: ["Creature"], subtypes: ["Bear"] },
      color: ["Green"],
      base_color: ["Green"],
      timestamp: id,
    });
  }

  function bearsGroup(): GroupedPermanentType {
    return {
      name: "Grizzly Bears",
      ids: BEAR_IDS,
      count: BEAR_IDS.length,
      representative: toCardProps(grizzlyBears(BEAR_IDS[0])),
      isUnboundedPile: false,
    };
  }

  function seedTargetChoice(player: number): void {
    const legal: TargetRef[] = [{ Object: BEAR_IDS[0] }];
    const waitingFor = buildTargetSelectionWaitingFor({
      data: {
        player,
        pending_cast: buildPendingCast({
          ability: { targets: [], description: "Lightning Bolt deals 3 damage to any target." },
        }),
        target_slots: [buildTargetSelectionSlot({ legal_targets: legal })],
        selection: buildTargetSelectionProgress({ current_legal_targets: legal }),
      },
    });
    const state = buildGameState({
      players: buildPlayers([{ id: 0, life: 40 }, { id: 1, life: 40 }, { id: 2, life: 40 }]),
      seat_order: [0, 1, 2],
      eliminated_players: [],
      objects: buildObjectMap(...BEAR_IDS.map((id) => grizzlyBears(id))),
      battlefield: BEAR_IDS,
      waiting_for: waitingFor,
    });
    useGameStore.setState({
      gameState: state,
      waitingFor,
      legalActions: [],
      legalActionsByObject: {},
      manaPaymentPreviewSourceIds: [],
      spellCosts: {},
    });
    useUiStore.setState({
      selectedObjectId: null,
      hoveredObjectId: null,
      inspectedObjectId: null,
      combatMode: null,
      selectedAttackers: [],
      pendingBlocker: null,
      blockerAssignments: new Map(),
      combatClickHandler: null,
      selectedCardIds: [],
      pendingAbilityChoice: null,
    });
    usePreferencesStore.setState({
      battlefieldCardDisplay: "full_card",
      showKeywordStrip: false,
      tapRotation: "classic",
    });
    vi.mocked(dispatchAction).mockClear();
  }

  afterEach(() => {
    cleanup();
    useGameStore.setState({ gameMode: null });
    useMultiplayerStore.setState({ activePlayerId: 0, isSpectator: false });
  });

  it("opens the target picker for seat 1 when seat 1 is choosing targets", () => {
    seedTargetChoice(1);
    useGameStore.setState({ gameMode: "online" });
    useMultiplayerStore.setState({ activePlayerId: 1, isSpectator: false });
    renderGroup({
      group: bearsGroup(),
      validTargetObjectIds: new Set(BEAR_IDS),
    });

    expect(screen.getByRole("button", { name: "Choose Grizzly Bears token" })).toBeInTheDocument();
  });

  it("keeps the target picker closed to a spectator watching seat 0 choose targets", () => {
    seedTargetChoice(0);
    useGameStore.setState({ gameMode: "spectate" });
    useMultiplayerStore.setState({ activePlayerId: 0, isSpectator: true });
    renderGroup({
      group: bearsGroup(),
      validTargetObjectIds: new Set(BEAR_IDS),
    });

    expect(screen.getByRole("button", { name: "Expand Grizzly Bears group" })).toBeInTheDocument();
    expect(screen.queryByRole("button", { name: "Choose Grizzly Bears token" })).toBeNull();
  });
});

describe("GroupedPermanentDisplay creature choice authority", () => {
  const BEAR_IDS = [501, 502, 503, 504, 505];
  const EQUIPMENT_ID = 42;

  function grizzlyBears(id: number, controller = 0): GameObject {
    return buildGameObject({
      id,
      card_id: 500 + id,
      owner: controller,
      controller,
      zone: "Battlefield",
      name: "Grizzly Bears",
      power: 2,
      toughness: 2,
      base_power: 2,
      base_toughness: 2,
      card_types: { supertypes: [], core_types: ["Creature"], subtypes: ["Bear"] },
      color: ["Green"],
      base_color: ["Green"],
      timestamp: id,
    });
  }

  function bearsGroup(): GroupedPermanentType {
    return {
      name: "Grizzly Bears",
      ids: BEAR_IDS,
      count: BEAR_IDS.length,
      representative: toCardProps(grizzlyBears(BEAR_IDS[0])),
      isUnboundedPile: false,
    };
  }

  function seedTapCost(player: number, authorizedSubmitter?: number): void {
    const waitingFor: WaitingFor = {
      type: "PayCost",
      data: {
        player,
        kind: { type: "TapCreatures", mode: "Fixed" },
        choices: [...BEAR_IDS],
        count: 1,
        min_count: 1,
        resume: { type: "Resolution" },
      },
    };
    seedChoice(waitingFor, player, authorizedSubmitter);
  }

  function seedChoice(waitingFor: WaitingFor, player: number, authorizedSubmitter?: number): void {
    const equipment = gameObjectFactory.withId(EQUIPMENT_ID).named("Bonesplitter").artifact()
      .params({ card_types: { subtypes: ["Equipment"] } }).ownedBy(player).onBattlefield().build();
    const gameState = buildGameState({
      players: buildPlayers([0, 1, 2]),
      seat_order: [0, 1, 2],
      eliminated_players: [],
      active_player: player,
      priority_player: authorizedSubmitter ?? player,
      objects: buildObjectMap(...BEAR_IDS.map((id) => grizzlyBears(id, player)), equipment),
      battlefield: [...BEAR_IDS, EQUIPMENT_ID],
      waiting_for: waitingFor,
      ...(authorizedSubmitter !== undefined && {
        turn_decision_controller: authorizedSubmitter,
        derived: { unique_authorized_submitter: authorizedSubmitter },
      }),
    });
    setGameStoreForTest({
      gameState,
      legalActions: [],
      legalActionsByObject: {},
      manaPaymentPreviewSourceIds: [],
      spellCosts: {},
    });
    useUiStore.setState({
      selectedObjectId: null,
      hoveredObjectId: null,
      inspectedObjectId: null,
      combatMode: null,
      selectedAttackers: [],
      pendingBlocker: null,
      blockerAssignments: new Map(),
      combatClickHandler: null,
      selectedCardIds: [],
      pendingAbilityChoice: null,
    });
    usePreferencesStore.setState({
      battlefieldCardDisplay: "full_card",
      showKeywordStrip: false,
      tapRotation: "classic",
    });
    vi.mocked(dispatchAction).mockClear();
  }

  afterEach(() => {
    cleanup();
    useGameStore.setState({ gameMode: null });
    useMultiplayerStore.setState({ activePlayerId: 0, isSpectator: false });
  });

  it("opens the tap picker for seat 1 when seat 1 is paying a tap-creatures cost", () => {
    seedTapCost(1);
    useGameStore.setState({ gameMode: "online" });
    useMultiplayerStore.setState({ activePlayerId: 1, isSpectator: false });
    renderGroup({ group: bearsGroup(), boardChoiceObjectIds: new Set(BEAR_IDS) });

    expect(screen.getByRole("button", { name: "Choose Grizzly Bears token" })).toBeInTheDocument();
  });

  it.each([
    { label: "seat 0", seat: 0, spectate: false },
    { label: "seat 2", seat: 2, spectate: false },
    { label: "a spectator", seat: 0, spectate: true },
  ])("keeps the tap picker closed to $label while seat 1 pays a tap-creatures cost", ({ seat, spectate }) => {
    seedTapCost(1);
    useGameStore.setState({ gameMode: spectate ? "spectate" : "online" });
    useMultiplayerStore.setState({ activePlayerId: seat, isSpectator: spectate });
    renderGroup({ group: bearsGroup() });

    expect(screen.getByRole("button", { name: "Expand Grizzly Bears group" })).toBeInTheDocument();
    expect(screen.queryByRole("button", { name: "Choose Grizzly Bears token" })).toBeNull();
  });

  it("keeps the tap picker closed to a spectator watching seat 0 pay a tap-creatures cost", () => {
    seedTapCost(0);
    useGameStore.setState({ gameMode: "spectate" });
    useMultiplayerStore.setState({ activePlayerId: 0, isSpectator: true });
    renderGroup({ group: bearsGroup() });

    expect(screen.getByRole("button", { name: "Expand Grizzly Bears group" })).toBeInTheDocument();
    expect(screen.queryByRole("button", { name: "Choose Grizzly Bears token" })).toBeNull();
  });

  it("submits a grouped tap-creatures cost for the authorized viewer during turn control", () => {
    seedTapCost(1, 0);
    useGameStore.setState({ gameMode: "online" });
    useMultiplayerStore.setState({ activePlayerId: 0, isSpectator: false });
    renderGroup({ group: bearsGroup(), boardChoiceObjectIds: new Set(BEAR_IDS) });

    fireEvent.click(screen.getByRole("button", { name: "Choose Grizzly Bears token" }));
    fireEvent.click(screen.getByRole("button", { name: "+1" }));
    fireEvent.click(screen.getByRole("button", { name: "Confirm" }));
    expect(dispatchAction).toHaveBeenCalledWith({ type: "SelectCards", data: { cards: [BEAR_IDS[0]] } });
  });

  const equipPrompt: WaitingFor = {
    type: "EquipTarget",
    data: { player: 1, equipment_id: EQUIPMENT_ID, valid_targets: BEAR_IDS },
  };

  it("dispatches a concrete grouped Equip target for the authorized viewer during turn control", () => {
    seedChoice(equipPrompt, 1, 0);
    useGameStore.setState({ gameMode: "online" });
    useMultiplayerStore.setState({ activePlayerId: 0, isSpectator: false });
    const { container } = renderGroup({ group: bearsGroup(), validTargetObjectIds: new Set(BEAR_IDS) });

    fireEvent.click(container.querySelector(`[data-object-id="${BEAR_IDS[0]}"]`)!);
    fireEvent.click(screen.getByRole("button", { name: "#2" }));
    expect(dispatchAction).toHaveBeenCalledWith({
      type: "Equip",
      data: { equipment_id: EQUIPMENT_ID, target_id: BEAR_IDS[1] },
    });
  });

  it("does not dispatch Equip from the group for a named seat that cannot act", () => {
    seedChoice(equipPrompt, 1, 0);
    useGameStore.setState({ gameMode: "online" });
    useMultiplayerStore.setState({ activePlayerId: 1, isSpectator: false });
    const { container } = renderGroup({ group: bearsGroup(), validTargetObjectIds: new Set(BEAR_IDS) });

    fireEvent.click(container.querySelector(`[data-object-id="${BEAR_IDS[0]}"]`)!);
    // The target set is handed in directly here; GameBoard leaves it empty for a seat that cannot
    // act, so a generic ChooseTarget from the card is not reachable in play. The grouped Equip
    // picker must stay closed on its own gate.
    expect(screen.queryByRole("button", { name: "Choose Grizzly Bears token" })).toBeNull();
    expect(screen.queryAllByRole("button", { name: /^#\d+$/ })).toHaveLength(0);
    expect(dispatchAction).not.toHaveBeenCalledWith(expect.objectContaining({ type: "Equip" }));
  });
});
