import { cleanup, fireEvent, render, screen } from "@testing-library/react";
import type { ReactNode } from "react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import type { GameObject, TargetRef, WaitingFor } from "../../../adapter/types.ts";
import { dispatchAction } from "../../../game/dispatch.ts";
import { useGameStore } from "../../../stores/gameStore.ts";
import { useMultiplayerStore } from "../../../stores/multiplayerStore.ts";
import { usePreferencesStore } from "../../../stores/preferencesStore.ts";
import { useUiStore } from "../../../stores/uiStore.ts";
import { buildGameObject, buildObjectMap } from "../../../test/factories/gameObjectFactory.ts";
import {
  buildGameState,
  buildPendingCast,
  buildPlayers,
  buildTargetSelectionProgress,
  buildTargetSelectionSlot,
  buildTargetSelectionWaitingFor,
} from "../../../test/factories/gameStateFactory.ts";
import { GameBoard } from "../GameBoard.tsx";

vi.mock("../../../game/dispatch.ts", () => ({
  dispatchAction: vi.fn(),
  dispatchActionWithOutcome: vi.fn(async () => ({ status: "applied" })),
  dispatchInteraction: vi.fn(),
}));
vi.mock("../../../hooks/useCardImage.ts", () => ({
  useCardImage: () => ({ src: "/test.png", isLoading: false }),
}));
vi.mock("../../../hooks/useEngineCardData.ts", () => ({
  useEngineCardData: () => null,
  useLocalizedCardName: (name: string) => name,
}));
vi.mock("../../card/CardImage.tsx", () => ({
  CardImage: ({ cardName }: { cardName: string }) => <div data-card-image={cardName} />,
}));
vi.mock("../OpponentSeatHeader.tsx", () => ({ OpponentSeatHeader: () => null }));
vi.mock("../ArchenemyPanel.tsx", () => ({ ArchenemyPanel: () => null }));
vi.mock("../CombatLine.tsx", () => ({ CombatLine: () => null }));
vi.mock("../PlanechasePanel.tsx", () => ({ PlanechasePanel: () => null }));
vi.mock("../../flexlayout/DraggableWidget.tsx", () => ({
  DraggableWidget: ({ children }: { children: ReactNode }) => <>{children}</>,
}));
vi.mock("../../hand/OpponentHand.tsx", () => ({ OpponentHand: () => null }));
vi.mock("../../zone/ExilePile.tsx", () => ({ ExilePile: () => null }));
vi.mock("../../zone/GraveyardPile.tsx", () => ({ GraveyardPile: () => null }));
vi.mock("../../zone/LibraryPile.tsx", () => ({ LibraryPile: () => null }));

const BOLT_ID = 10;
const BEAR_ID = 201;
const PILE_IDS = [301, 302, 303, 304, 305] as const;

function grizzlyBears(id: number, controller = 0): GameObject {
  return buildGameObject({
    id,
    card_id: 200 + id,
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

// Lightning Bolt: "Lightning Bolt deals 3 damage to any target."
function lightningBolt(): GameObject {
  return buildGameObject({
    id: BOLT_ID,
    card_id: BOLT_ID,
    owner: 1,
    controller: 1,
    zone: "Stack",
    name: "Lightning Bolt",
    card_types: { supertypes: [], core_types: ["Instant"], subtypes: [] },
    mana_cost: { type: "Cost", shards: ["Red"], generic: 0 },
    color: ["Red"],
    base_color: ["Red"],
  });
}

function targetSelectionFor(player: number, targetIds: number[]): WaitingFor {
  const legal: TargetRef[] = targetIds.map((Object) => ({ Object }));
  return buildTargetSelectionWaitingFor({
    data: {
      player,
      pending_cast: buildPendingCast({
        object_id: BOLT_ID,
        card_id: BOLT_ID,
        ability: { targets: [], description: "Lightning Bolt deals 3 damage to any target." },
      }),
      target_slots: [buildTargetSelectionSlot({ legal_targets: legal })],
      selection: buildTargetSelectionProgress({ current_legal_targets: legal }),
    },
  });
}

function seedTargetChoice(targets: GameObject[]): WaitingFor {
  const waitingFor = targetSelectionFor(1, targets.map((target) => target.id));
  const gameState = buildGameState({
    players: buildPlayers([{ id: 0, life: 40 }, { id: 1, life: 40 }, { id: 2, life: 40 }]),
    seat_order: [0, 1, 2],
    eliminated_players: [],
    active_player: 1,
    priority_player: 1,
    objects: buildObjectMap(lightningBolt(), ...targets),
    battlefield: targets.map((target) => target.id),
    waiting_for: waitingFor,
  });
  useGameStore.setState({
    gameState,
    waitingFor,
    legalActions: [],
    legalActionsByObject: {},
    viewerInteraction: null,
  });
  return waitingFor;
}

function renderForViewer(seat: number, spectate = false) {
  useGameStore.setState({ gameMode: spectate ? "spectate" : "online" });
  useMultiplayerStore.setState({ activePlayerId: seat, isSpectator: spectate });
  return render(
    <GameBoard effectiveMultiplayerBoardLayout="split" oppHud={<div />} playerHud={<div />} />,
  );
}

function targetGlow(container: HTMLElement, objectId: number): Element | null {
  return container.querySelector(
    `[data-object-id="${objectId}"] [data-card-affordance-highlight="true"]`,
  );
}

function seedTapCreatureCost(player: number): WaitingFor {
  const waitingFor: WaitingFor = {
    type: "PayCost",
    data: {
      player,
      kind: { type: "TapCreatures", mode: "Fixed" },
      choices: [BEAR_ID],
      count: 1,
      min_count: 1,
      resume: { type: "Resolution" },
    },
  };
  const gameState = buildGameState({
    players: buildPlayers([{ id: 0, life: 40 }, { id: 1, life: 40 }, { id: 2, life: 40 }]),
    seat_order: [0, 1, 2],
    eliminated_players: [],
    active_player: player,
    priority_player: player,
    objects: buildObjectMap(grizzlyBears(BEAR_ID, player)),
    battlefield: [BEAR_ID],
    waiting_for: waitingFor,
  });
  useGameStore.setState({
    gameState,
    waitingFor,
    legalActions: [],
    legalActionsByObject: {},
    viewerInteraction: null,
  });
  return waitingFor;
}

function seedEquipTarget(player: number): WaitingFor {
  const waitingFor: WaitingFor = {
    type: "EquipTarget",
    data: { player, equipment_id: 900, valid_targets: [BEAR_ID] },
  };
  const gameState = buildGameState({
    players: buildPlayers([{ id: 0, life: 40 }, { id: 1, life: 40 }, { id: 2, life: 40 }]),
    seat_order: [0, 1, 2],
    eliminated_players: [],
    active_player: player,
    priority_player: player,
    objects: buildObjectMap(grizzlyBears(BEAR_ID, player)),
    battlefield: [BEAR_ID],
    waiting_for: waitingFor,
  });
  useGameStore.setState({
    gameState,
    waitingFor,
    legalActions: [],
    legalActionsByObject: {},
    viewerInteraction: null,
  });
  return waitingFor;
}

describe("GameBoard target glow follows the seat answering the prompt", () => {
  beforeEach(() => {
    vi.stubGlobal("ResizeObserver", class {
      observe() {}
      unobserve() {}
      disconnect() {}
    });
    useGameStore.getState().reset();
    useMultiplayerStore.setState({ activePlayerId: 0, isSpectator: false });
    usePreferencesStore.setState({
      ...usePreferencesStore.getInitialState(),
      battlefieldCardDisplay: "full_card",
      confirmActivations: false,
      showOwnerPrintings: false,
      multiplayerBoardLayout: "split",
    });
    useUiStore.setState({
      ...useUiStore.getInitialState(),
      focusedOpponent: null,
      blockerAssignments: new Map(),
    });
    vi.mocked(dispatchAction).mockReset();
  });

  afterEach(() => {
    cleanup();
    useGameStore.getState().reset();
    useMultiplayerStore.setState({ activePlayerId: 0, isSpectator: false });
    usePreferencesStore.setState(usePreferencesStore.getInitialState());
    useUiStore.setState(useUiStore.getInitialState());
    vi.unstubAllGlobals();
  });

  it("glows on a legal permanent for seat 1, the seat choosing targets", () => {
    seedTargetChoice([grizzlyBears(BEAR_ID)]);
    const { container } = renderForViewer(1);

    expect(targetGlow(container, BEAR_ID)).toHaveClass("ring-lime-300");
  });

  it.each([
    { label: "seat 0", seat: 0, spectate: false },
    { label: "seat 2", seat: 2, spectate: false },
    { label: "a spectator", seat: 0, spectate: true },
  ])("shows no target glow to $label while seat 1 chooses targets", ({ seat, spectate }) => {
    seedTargetChoice([grizzlyBears(BEAR_ID)]);
    const { container } = renderForViewer(seat, spectate);

    expect(container.querySelector(`[data-object-id="${BEAR_ID}"]`)).not.toBeNull();
    expect(targetGlow(container, BEAR_ID)).toBeNull();
  });

  it("offers the target click only to the seat choosing targets", () => {
    seedTargetChoice([grizzlyBears(BEAR_ID)]);

    const nonChooser = renderForViewer(0);
    fireEvent.click(nonChooser.container.querySelector(`[data-object-id="${BEAR_ID}"]`)!);
    expect(dispatchAction).not.toHaveBeenCalled();
    cleanup();

    const chooser = renderForViewer(1);
    fireEvent.click(chooser.container.querySelector(`[data-object-id="${BEAR_ID}"]`)!);
    expect(dispatchAction).toHaveBeenCalledWith({
      type: "ChooseTarget",
      data: { target: { Object: BEAR_ID } },
    });
  });

  it("glows on a collapsed pile representative for seat 1, the seat choosing targets", () => {
    seedTargetChoice(PILE_IDS.map((id) => grizzlyBears(id)));
    const { container } = renderForViewer(1);

    expect(targetGlow(container, PILE_IDS[0])).toHaveClass("ring-lime-300");
    expect(screen.getByRole("button", { name: "Choose Grizzly Bears token" })).toBeInTheDocument();
  });

  it.each([
    { label: "seat 0", seat: 0, spectate: false },
    { label: "seat 2", seat: 2, spectate: false },
    { label: "a spectator", seat: 0, spectate: true },
  ])("shows no target glow or pile picker to $label while seat 1 chooses targets", ({ seat, spectate }) => {
    seedTargetChoice(PILE_IDS.map((id) => grizzlyBears(id)));
    const { container } = renderForViewer(seat, spectate);

    expect(screen.getByRole("button", { name: "Expand Grizzly Bears group" })).toBeInTheDocument();
    expect(targetGlow(container, PILE_IDS[0])).toBeNull();
    expect(screen.queryByRole("button", { name: "Choose Grizzly Bears token" })).toBeNull();
  });
});

describe("GameBoard tap-creatures cost and equip choices follow the seat answering the prompt", () => {
  beforeEach(() => {
    vi.stubGlobal("ResizeObserver", class {
      observe() {}
      unobserve() {}
      disconnect() {}
    });
    useGameStore.getState().reset();
    useMultiplayerStore.setState({ activePlayerId: 0, isSpectator: false });
    usePreferencesStore.setState({
      ...usePreferencesStore.getInitialState(),
      battlefieldCardDisplay: "full_card",
      confirmActivations: false,
      showOwnerPrintings: false,
      multiplayerBoardLayout: "split",
    });
    useUiStore.setState({
      ...useUiStore.getInitialState(),
      focusedOpponent: null,
      blockerAssignments: new Map(),
    });
    vi.mocked(dispatchAction).mockReset();
  });

  afterEach(() => {
    cleanup();
    useGameStore.getState().reset();
    useMultiplayerStore.setState({ activePlayerId: 0, isSpectator: false });
    usePreferencesStore.setState(usePreferencesStore.getInitialState());
    useUiStore.setState(useUiStore.getInitialState());
    vi.unstubAllGlobals();
  });

  it("glows on the tap-creatures cost choice and toggles it for seat 1 paying", () => {
    seedTapCreatureCost(1);
    const { container } = renderForViewer(1);

    expect(targetGlow(container, BEAR_ID)).toHaveClass("ring-emerald-300/70");
    fireEvent.click(container.querySelector(`[data-object-id="${BEAR_ID}"]`)!);
    expect(useUiStore.getState().selectedCardIds).toEqual([BEAR_ID]);
  });

  it.each([
    { label: "seat 0", seat: 0, spectate: false },
    { label: "seat 2", seat: 2, spectate: false },
    { label: "a spectator", seat: 0, spectate: true },
  ])("shows no tap-creatures cost glow to $label while seat 1 pays", ({ seat, spectate }) => {
    seedTapCreatureCost(1);
    const { container } = renderForViewer(seat, spectate);

    expect(container.querySelector(`[data-object-id="${BEAR_ID}"]`)).not.toBeNull();
    expect(targetGlow(container, BEAR_ID)).toBeNull();
  });

  it.each([
    { label: "seat 0", seat: 0, spectate: false },
    { label: "seat 2", seat: 2, spectate: false },
    { label: "a spectator", seat: 0, spectate: true },
  ])("does not toggle the tap-creatures cost choice for $label while seat 1 pays", ({ seat, spectate }) => {
    seedTapCreatureCost(1);
    const { container } = renderForViewer(seat, spectate);

    fireEvent.click(container.querySelector(`[data-object-id="${BEAR_ID}"]`)!);
    expect(useUiStore.getState().selectedCardIds).toEqual([]);
  });

  it("shows no tap-creatures cost glow to a spectator watching seat 0 pay", () => {
    seedTapCreatureCost(0);
    const { container } = renderForViewer(0, true);

    expect(container.querySelector(`[data-object-id="${BEAR_ID}"]`)).not.toBeNull();
    expect(targetGlow(container, BEAR_ID)).toBeNull();
  });

  it("does not toggle the tap-creatures cost choice for a spectator watching seat 0 pay", () => {
    seedTapCreatureCost(0);
    const { container } = renderForViewer(0, true);

    fireEvent.click(container.querySelector(`[data-object-id="${BEAR_ID}"]`)!);
    expect(useUiStore.getState().selectedCardIds).toEqual([]);
  });

  it("shows no equip target glow to a spectator watching seat 0 equip", () => {
    seedEquipTarget(0);
    const { container } = renderForViewer(0, true);

    expect(container.querySelector(`[data-object-id="${BEAR_ID}"]`)).not.toBeNull();
    expect(targetGlow(container, BEAR_ID)).toBeNull();
  });

  it("does not dispatch an equip target click for a spectator watching seat 0 equip", () => {
    seedEquipTarget(0);
    const { container } = renderForViewer(0, true);

    fireEvent.click(container.querySelector(`[data-object-id="${BEAR_ID}"]`)!);
    expect(dispatchAction).not.toHaveBeenCalled();
  });

  it("dispatches an equip target click for seat 0 paying for the equip", () => {
    seedEquipTarget(0);
    const { container } = renderForViewer(0);

    expect(targetGlow(container, BEAR_ID)).toHaveClass("ring-lime-300");
    fireEvent.click(container.querySelector(`[data-object-id="${BEAR_ID}"]`)!);
    expect(dispatchAction).toHaveBeenCalledWith({
      type: "Equip",
      data: { equipment_id: 900, target_id: BEAR_ID },
    });
  });
});
