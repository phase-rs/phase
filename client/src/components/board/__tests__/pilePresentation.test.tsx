import { act, cleanup, fireEvent, render, screen, within } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import type { AttackTarget, AttackerInfo, DerivedViews, GameObject } from "../../../adapter/types.ts";
import { useBoardAimStore } from "../../../game/boardAim.ts";
import { useGameStore } from "../../../stores/gameStore.ts";
import { usePreferencesStore } from "../../../stores/preferencesStore.ts";
import { useUiStore } from "../../../stores/uiStore.ts";
import { buildGameObject, buildObjectMap, gameObjectFactory } from "../../../test/factories/gameObjectFactory.ts";
import { buildGameState, buildPlayers } from "../../../test/factories/gameStateFactory.ts";
import { buildKeywordViews } from "../../../test/factories/keywordViews.ts";
import { groupByName } from "../../../viewmodel/battlefieldProps.ts";
import { BattlefieldRow } from "../BattlefieldRow.tsx";
import { BattlefieldZoneOverflow } from "../BattlefieldZoneOverflow.tsx";
import { BoardInteractionContext } from "../BoardInteractionContext.tsx";
import { AttackTargetPicker } from "../../controls/AttackTargetPicker.tsx";

vi.mock("../../../game/dispatch.ts", () => ({ dispatchAction: vi.fn() }));
vi.mock("../../card/CardImage.tsx", () => ({
  CardImage: ({ cardName }: { cardName: string }) => <div aria-label={cardName} />,
}));

const originalGame = useGameStore.getState();
const originalUi = useUiStore.getState();
const originalPreferences = usePreferencesStore.getState();

// Grizzly Bears has no rules text; a token copy has the same printed body.
// https://api.scryfall.com/cards/named?exact=Grizzly%20Bears
function bear(id: number, overrides: Partial<GameObject> = {}) {
  return buildGameObject({
    id, name: "Grizzly Bears", power: 2, toughness: 2, base_power: 2, base_toughness: 2,
    mana_cost: { type: "Cost", generic: 1, shards: ["Green"] },
    card_types: { supertypes: [], core_types: ["Creature"], subtypes: ["Bear"] },
    color: ["Green"], base_color: ["Green"], has_summoning_sickness: false,
    ...overrides,
  });
}

function row(objects: GameObject[], attackers: AttackerInfo[] = [], fitted = false, laneSize = { width: 1200, height: 600 }, targets: number[] = [], attackTargets: Record<string, AttackTarget> = Object.fromEntries(attackers.map(attacker => [String(attacker.object_id), attacker.attack_target] as const))) {
  const state = buildGameState({
    players: buildPlayers([0, 1, 2, 3, 4, 5, 6, 7]),
    objects: buildObjectMap(...objects), battlefield: objects.map(object => object.id),
    derived: { attack_targets: attackTargets },
    combat: {
      attackers, blocker_assignments: {}, blocker_to_attacker: {}, blockers_declared_by: [],
      pending_blocker_declaration_events: [], damage_assignments: {}, first_strike_done: false,
      damage_step_index: null, pending_damage: [], regular_damage_done: false,
    },
  });
  useGameStore.setState({ gameState: state, waitingFor: state.waiting_for, gameMode: "ai", legalActionsByObject: {} });
  const groups = groupByName(objects, undefined, undefined, undefined, false);
  // happy-dom has no layout. FittedCreatures reads the lane's client size
  // synchronously on mount, so attach a measured lane before rendering it.
  const container = fitted ? document.createElement("div") : undefined;
  if (container) {
    Object.defineProperties(container, {
      clientWidth: { get: () => laneSize.width },
      clientHeight: { get: () => laneSize.height },
    });
    container.getBoundingClientRect = () => new DOMRect(0, 0, laneSize.width, laneSize.height);
    document.body.append(container);
  }
  return render(<BoardInteractionContext.Provider value={{
    activatableObjectIds: new Set(), blockableAttackerIds: new Set(), boardChoiceObjectIds: new Set(),
    committedAttackerIds: new Set(attackers.map(attacker => attacker.object_id)), committedBlockerIds: new Set(),
    incomingAttackerCounts: new Map(), manaTappableObjectIds: new Set(), selectableSacrificeObjectIds: new Set(),
    selectableManaCostCreatureIds: new Set(), showActivationRings: true, undoableTapObjectIds: new Set(), validAttackerIds: new Set(), validTargetObjectIds: new Set(targets),
  }}><BattlefieldRow groups={groups} rowType="creatures" fitted={fitted} /></BoardInteractionContext.Provider>, { container });
}

function overflowRow(objects: GameObject[], attackers: AttackerInfo[], derived: DerivedViews = {}) {
  const laneSize = { width: 120, height: 90 };
  const state = buildGameState({
    players: buildPlayers([0, 1, 2, 3, 4, 5, 6, 7]),
    objects: buildObjectMap(...objects), battlefield: objects.map(object => object.id),
    derived: { ...derived, attack_targets: Object.fromEntries(attackers.map(attacker => [String(attacker.object_id), attacker.attack_target] as const)) },
    combat: {
      attackers, blocker_assignments: {}, blocker_to_attacker: {}, blockers_declared_by: [],
      pending_blocker_declaration_events: [], damage_assignments: {}, first_strike_done: false,
      damage_step_index: null, pending_damage: [], regular_damage_done: false,
    },
  });
  useGameStore.setState({ gameState: state, waitingFor: state.waiting_for, gameMode: "ai", legalActionsByObject: {} });
  const groups = groupByName(objects, undefined, undefined, undefined, false);
  const container = document.createElement("div");
  Object.defineProperties(container, {
    clientWidth: { get: () => laneSize.width },
    clientHeight: { get: () => laneSize.height },
  });
  container.getBoundingClientRect = () => new DOMRect(0, 0, laneSize.width, laneSize.height);
  document.body.append(container);
  return render(<BoardInteractionContext.Provider value={{
    activatableObjectIds: new Set(), blockableAttackerIds: new Set(), boardChoiceObjectIds: new Set(),
    committedAttackerIds: new Set(attackers.map(attacker => attacker.object_id)), committedBlockerIds: new Set(),
    incomingAttackerCounts: new Map(), manaTappableObjectIds: new Set(), selectableSacrificeObjectIds: new Set(),
    selectableManaCostCreatureIds: new Set(), showActivationRings: true, undoableTapObjectIds: new Set(), validAttackerIds: new Set(), validTargetObjectIds: new Set(),
  }}><BattlefieldZoneOverflow groups={groups} zone="creatures" side="left" opponentCards multiplayerOpponent /></BoardInteractionContext.Provider>, { container });
}

beforeEach(() => {
  useUiStore.setState({ combatMode: null, selectedAttackers: [], attackTargetAssignments: new Map(), blockerAssignments: new Map(), selectedCardIds: [], pendingBlocker: null });
  usePreferencesStore.setState({ battlefieldCardDisplay: "art_crop", showKeywordStrip: false });
});
afterEach(() => {
  cleanup();
  useGameStore.setState(originalGame, true);
  useUiStore.setState(originalUi, true);
  usePreferencesStore.setState(originalPreferences, true);
});

describe("truthful combat piles", () => {
  it.each([2, 5])("expands %i matching creatures when only one is selected", count => {
    useUiStore.setState({ combatMode: "attackers", selectedAttackers: [1] });
    const { container } = row(Array.from({ length: count }, (_, i) => bear(i + 1)));
    expect(container.querySelectorAll("[data-permanent-card]")).toHaveLength(count);
    expect(container.querySelector("[data-group-visual]")).toBeNull();
    expect(container.querySelector("[data-staggered-group]")).toBeNull();
  });

  it.each([false, true])("expands different committed destinations, fitted=%s", fitted => {
    const objects = Array.from({ length: 5 }, (_, i) => bear(i + 1, { tapped: true }));
    const attackers: AttackerInfo[] = objects.map(object => ({
      object_id: object.id, defending_player: object.id === 1 ? 1 : 7,
      attack_target: { type: "Player", data: object.id === 1 ? 1 : 7 },
    }));
    const { container } = row(objects, attackers, fitted);
    expect(container.querySelectorAll("[data-permanent-card]")).toHaveLength(5);
    expect(container.querySelector("[data-group-visual]")).toBeNull();
  });

  it("keeps attacking creatures together when their planeswalker or battle targets left combat (CR 506.4c)", () => {
    const bears = Array.from({ length: 5 }, (_, i) => bear(i + 1));
    const attackers: AttackerInfo[] = bears.map((object, index): AttackerInfo => ({
      object_id: object.id, defending_player: 2,
      // Two different stale declaration targets: Ashiok, Nightmare Muse (50)
      // and Invasion of Kamigawa (51). Both left combat, so derived omits them.
      attack_target: index < 2
        ? { type: "Planeswalker", data: 50 }
        : { type: "Battle", data: 51 },
    }));
    const { container } = row(bears, attackers, false, undefined, [], {});
    expect(container.querySelectorAll("[data-permanent-card]")).toHaveLength(1);
    const visual = container.querySelector<HTMLElement>("[data-group-visual]");
    expect(visual).not.toBeNull();
    expect(visual?.style.transform).toContain("translateY(-30px)");
    expect(visual?.querySelector("[data-pile-ring]")).toHaveClass("ring-orange-400");
  });

  it("hides collapse and regroup on a pile combat opened for mixed targets, and it closes after combat", () => {
    const objects = Array.from({ length: 5 }, (_, i) => bear(i + 1));
    const attackers: AttackerInfo[] = objects.map((object, index): AttackerInfo => ({
      object_id: object.id, defending_player: index === 0 ? 1 : 7,
      attack_target: { type: "Player", data: index === 0 ? 1 : 7 },
    }));
    const { container } = row(objects, attackers);
    expect(container.querySelectorAll("[data-permanent-card]")).toHaveLength(5);
    expect(screen.queryByRole("button", { name: "Collapse Grizzly Bears group" })).toBeNull();
    expect(screen.queryByRole("button", { name: "Regroup duplicate creature groups" })).toBeNull();

    // Once combat ends nothing the player pressed can have left the pile open.
    const state = useGameStore.getState().gameState!;
    act(() => useGameStore.setState({
      gameState: {
        ...state,
        combat: { ...state.combat!, attackers: [] },
        derived: { ...(state.derived ?? {}), attack_targets: {} },
      },
    }));
    expect(container.querySelectorAll("[data-permanent-card]")).toHaveLength(1);
  });

  it("keeps a uniform committed pile moving as one representative", () => {
    const objects = Array.from({ length: 5 }, (_, i) => bear(i + 1));
    const attackers: AttackerInfo[] = objects.map(object => ({
      object_id: object.id, defending_player: 1, attack_target: { type: "Player", data: 1 },
    }));
    const { container } = row(objects, attackers);
    expect(container.querySelectorAll("[data-permanent-card]")).toHaveLength(1);
    expect(container.querySelector<HTMLElement>("[data-group-visual]")?.style.transform).toContain("translateY(-30px)");
  });

  it("turns a tapped pile once, its outline with its card", () => {
    const objects = Array.from({ length: 5 }, (_, i) => bear(i + 1, { tapped: true }));
    const attackers: AttackerInfo[] = objects.map(object => ({
      object_id: object.id, defending_player: 1, attack_target: { type: "Player", data: 1 },
    }));
    const { container } = row(objects, attackers);
    const visual = container.querySelector<HTMLElement>("[data-group-visual]")!;
    expect(visual.style.transform).toBe("translateY(-30px)");
    const face = visual.querySelector<HTMLElement>("[data-permanent-card]")!;
    expect(face).toHaveAttribute("data-tap-angle");
    expect(face.querySelector("[data-pile-ring]")).toHaveClass("ring-orange-400");
    expect(face.querySelector("[data-card-affordance-highlight]")).toBeNull();
  });

  it("keeps the target mark on an attacking pile", () => {
    const objects = Array.from({ length: 5 }, (_, i) => bear(i + 1, { tapped: true }));
    const attackers: AttackerInfo[] = objects.map(object => ({
      object_id: object.id, defending_player: 1, attack_target: { type: "Player", data: 1 },
    }));
    const { container } = row(objects, attackers, false, undefined, [1, 2, 3, 4, 5]);
    expect(container.querySelector("[data-pile-ring]")).toHaveClass("ring-orange-400");
    expect(container.querySelector("[data-card-affordance-highlight]")).toHaveClass("ring-lime-300");
  });

  it.each(["partial", "different targets"] as const)("keeps a %s pile front to one stationary representative in a constrained lane", mode => {
    const objects = [1, 2, 3, 4, 5].map(id => bear(id));
    const attackers: AttackerInfo[] = (mode === "partial" ? objects.slice(1, 2) : objects).map(object => ({
      object_id: object.id, defending_player: object.id === 2 ? 7 : 1,
      attack_target: { type: "Player", data: object.id === 2 ? 7 : 1 },
    }));
    const { container } = row(objects, attackers, true, { width: 120, height: 90 });
    const face = container.querySelector<HTMLElement>("[data-permanent-card]")!;
    expect(container.querySelectorAll("[data-permanent-card]")).toHaveLength(1);
    expect(face).toHaveAttribute("data-grouped-ids", "1 2 3 4 5");
    expect(face).toHaveAttribute("data-object-id", mode === "partial" ? "2" : "1");
    const pile = face.closest("[data-group-shell]")!;
    expect(pile).toHaveTextContent("×5");
    const visual = pile.querySelector<HTMLElement>("[data-group-visual]")!;
    expect(visual.querySelector("[data-pile-ring]")).toHaveClass("ring-orange-400");
    expect(visual.style.transform).not.toContain("translateY");
  });

  it("opens the drawer from a combat-opened pile's count without changing its saved expansion", () => {
    const objects = [1, 2, 3, 4, 5].map(id => bear(id));
    const attackers: AttackerInfo[] = objects.map((object, index) => ({
      object_id: object.id, defending_player: index === 0 ? 1 : 7,
      attack_target: { type: "Player", data: index === 0 ? 1 : 7 },
    }));
    const { container } = overflowRow(objects, attackers);
    expect(container.querySelectorAll("[data-permanent-card]")).toHaveLength(1);
    const count = screen.getByRole("button", { name: "Expand Grizzly Bears group" });
    expect(container.querySelectorAll("[data-permanent-count]")).toHaveLength(1);
    expect(count.previousElementSibling).toBe(container.querySelector("[data-permanent-card]"));
    expect(count).toHaveTextContent(/^×5$/);

    fireEvent.click(count);
    expect(screen.getByRole("dialog")).toBeInTheDocument();
    expect(within(screen.getByRole("dialog")).getByText("×5", { exact: true })).toBeVisible();

    const state = useGameStore.getState().gameState!;
    act(() => useGameStore.setState({
      gameState: {
        ...state,
        combat: { ...state.combat!, attackers: [] },
        derived: { ...(state.derived ?? {}), attack_targets: {} },
      },
    }));
    expect(container.querySelectorAll("[data-permanent-card]")).toHaveLength(1);
  });

  it("exposes different unsubmitted picker destinations and regroups when that draft closes", () => {
    const selected = [1, 2, 3, 4, 5];
    useUiStore.setState({ combatMode: "attackers", selectedAttackers: selected });
    const { container } = row(selected.map(id => bear(id)));
    expect(container.querySelectorAll("[data-permanent-card]")).toHaveLength(1);
    const picker = render(<AttackTargetPicker
      validTargets={[{ type: "Player", data: 1 }, { type: "Player", data: 7 }]}
      selectedAttackers={selected} onConfirm={vi.fn()} onCancel={vi.fn()}
    />);
    fireEvent.click(screen.getByRole("button", { name: "Distribute" }));
    fireEvent.click(screen.getByRole("button", { name: "Even Split All" }));
    expect(container.querySelectorAll("[data-permanent-card]")).toHaveLength(5);
    expect(container.querySelector("[data-group-visual]")).toBeNull();
    picker.unmount();
    expect(container.querySelectorAll("[data-permanent-card]")).toHaveLength(1);
  });
});

describe("folded creature row totals", () => {
  // The +1/+1 counters keep the back row crowded with distinct groups.
  const distinctBears = (firstId: number) => Array.from({ length: 12 }, (_, i) =>
    bear(firstId + i, { counters: { P1P1: i + 1 }, power: 3 + i, toughness: 3 + i }));

  const foldedRow = () => overflowRow([
    ...Array.from({ length: 5 }, (_, i) => bear(i + 1)),
    ...distinctBears(6),
  ], []);

  it("shows the total instead of the front group's own gold count", () => {
    const { container } = foldedRow();
    const front = container.querySelector("[data-grouped-ids='1 2 3 4 5']");
    expect(front).toBeInTheDocument();
    const total = front?.nextElementSibling;
    expect(container.querySelectorAll("[data-permanent-count]")).toHaveLength(1);
    expect(total).toHaveAttribute("data-permanent-count");
    expect(total).toHaveTextContent(/^×17$/);
    expect(screen.queryByRole("button", { name: "Expand Grizzly Bears group" })).not.toBeInTheDocument();
  });

  it.each(["total", "launcher"])("shows the front group's own count in the drawer opened by the %s", (opener) => {
    const { container } = foldedRow();
    const trigger = container.querySelector(opener === "total" ? "[data-permanent-count]" : "[data-creature-pile-launcher]");
    expect(trigger).toBeInTheDocument();
    fireEvent.click(trigger!);
    const drawer = screen.getByRole("dialog", { name: "Creatures (17)" });
    const count = within(drawer).getByRole("button", { name: "Expand Grizzly Bears group" });
    expect(count).toHaveTextContent("×5");
    fireEvent.click(count);
    expect(within(drawer).getByRole("button", { name: "Collapse Grizzly Bears group" })).toBeVisible();
  });

  it("advertises an offered creature on the live board but not inside the drawer", () => {
    const { container, unmount } = foldedRow();
    const offered = useGameStore.getState().gameState!.objects[6];
    const face = `[data-permanent-card="${offered.id}"]`;
    const ring = `${face} [data-card-affordance-highlight][class*="ring-lime-300"]`;
    fireEvent.click(container.querySelector("[data-creature-pile-launcher]")!);
    const drawer = screen.getByRole("dialog", { name: "Creatures (17)" });
    expect(drawer.querySelector(face)).toBeInTheDocument();
    act(() => useBoardAimStore.setState({ aim: { source: 100, objects: new Set([offered.id]) } }));
    try {
      expect(drawer.querySelector(ring)).not.toBeInTheDocument();
      unmount();
      expect(row([offered]).container.querySelector(ring)).toBeInTheDocument();
    } finally {
      act(() => useBoardAimStore.setState({ aim: null }));
    }
  });

  it("keeps the front card's printed keywords while counting statuses across the folded row", () => {
    const serra = gameObjectFactory.creature(4, 4).onBattlefield().named("Serra Angel").withId(1).colored("White")
      .params({ keywords: ["Flying", "Vigilance"], base_keywords: ["Flying", "Vigilance"] }).build();
    usePreferencesStore.setState({ showKeywordStrip: true });
    const { container } = overflowRow([serra, ...distinctBears(2)], [], {
      ...buildKeywordViews({
        1: [
          { keyword: "Flying", origin: { kind: "printed" } },
          { keyword: "Vigilance", origin: { kind: "printed" } },
        ],
      }),
      battlefield_statuses: { 2: [{ kind: "goaded", players: [1] }] },
    });

    expect(container.querySelector("[data-permanent-count='row-total']")).toHaveTextContent(/^×13$/);
    expect(screen.getByRole("button", { name: "Statuses of Serra Angel: Goaded, 1 of 13" })).toHaveTextContent("Goaded ×1");

    fireEvent.click(screen.getByRole("button", { name: "Keywords of Serra Angel" }));
    const list = within(screen.getByRole("dialog", { name: "Keywords of Serra Angel" }));
    for (const keyword of ["Flying", "Vigilance"]) {
      const row = list.getByText(keyword, { exact: true }).closest("li");
      expect(row).toHaveTextContent("Printed");
      expect(row?.querySelector("[data-marker-shape]")).toHaveAttribute("data-marker-shape", "circle");
    }
    expect(list.queryByText("Granted")).not.toBeInTheDocument();
  });

  it("shows plain Granted when the front pile's members have different granters", () => {
    const front = [bear(1, { keywords: ["Flying"] }), bear(2, { keywords: ["Flying"] })];
    usePreferencesStore.setState({ showKeywordStrip: true });
    const { container } = overflowRow([...front, ...distinctBears(3)], [], buildKeywordViews({
      1: [{ keyword: "Flying", origin: { kind: "granted", source_name: "Jump" } }],
      2: [{ keyword: "Flying", origin: { kind: "granted", source_name: "Leap" } }],
    }));

    const total = container.querySelector("[data-permanent-count='row-total']");
    expect(total).toHaveTextContent(/^×14$/);
    expect(total?.previousElementSibling).toHaveAttribute("data-grouped-ids", "1 2");

    fireEvent.click(screen.getByRole("button", { name: "Keywords of Grizzly Bears" }));
    const row = within(screen.getByRole("dialog", { name: "Keywords of Grizzly Bears" })).getByRole("listitem");
    expect(row).toHaveTextContent(/^FlyingGranted$/);
  });
});
