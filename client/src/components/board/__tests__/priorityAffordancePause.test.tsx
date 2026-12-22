import { act, cleanup, fireEvent, render, screen } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import type { ReactNode } from "react";

import type { GameAction } from "../../../adapter/types.ts";
import { dispatchAction } from "../../../game/dispatch.ts";
import { resetPriorityPauseClock } from "../../../hooks/useRosePriorityLight.ts";
import { useGameStore } from "../../../stores/gameStore.ts";
import { useMultiplayerStore } from "../../../stores/multiplayerStore.ts";
import { usePreferencesStore } from "../../../stores/preferencesStore.ts";
import { useUiStore } from "../../../stores/uiStore.ts";
import { buildObjectMap, gameObjectFactory } from "../../../test/factories/gameObjectFactory.ts";
import { buildGameState, buildPlayers, buildPriorityWaitingFor } from "../../../test/factories/gameStateFactory.ts";
import { OWN_PRIORITY_PAUSE_MS } from "../../../viewmodel/stateDisplay.ts";
import { buildPlayerBattlefieldView } from "../../../viewmodel/gameStateView.ts";
import { BattlefieldZoneOverflow } from "../BattlefieldZoneOverflow.tsx";
import { PlayerHand } from "../../hand/PlayerHand.tsx";
import { MobileHandDrawer } from "../../hand/MobileHandDrawer.tsx";
import { CommanderCardZone } from "../../zone/CommanderCardZone.tsx";
import { CommandZone } from "../../zone/CommandZone.tsx";
import { GameBoard } from "../GameBoard.tsx";
import { PermanentCard } from "../PermanentCard.tsx";

vi.mock("../../../game/dispatch.ts", () => ({
  dispatchAction: vi.fn(),
  dispatchActionWithOutcome: vi.fn(async () => ({ status: "applied" })),
  dispatchInteraction: vi.fn(),
}));
vi.mock("../../../hooks/useCardImage.ts", () => ({
  useCardImage: () => ({ src: "/test.png", isLoading: false }),
}));
vi.mock("../../../hooks/useEngineCardData.ts", () => ({
  useLocalizedCardName: (name: string) => name,
}));
vi.mock("../../card/CardImage.tsx", () => ({ CardImage: () => <div /> }));
vi.mock("../PlayerArea.tsx", () => ({
  PlayerArea: ({ hud }: { hud?: ReactNode }) => <>{hud}</>,
}));
vi.mock("../ArchenemyPanel.tsx", () => ({ ArchenemyPanel: () => null }));
vi.mock("../CombatLine.tsx", () => ({ CombatLine: () => null }));
vi.mock("../PlanechasePanel.tsx", () => ({ PlanechasePanel: () => null }));
vi.mock("../../flexlayout/DraggableWidget.tsx", () => ({
  DraggableWidget: ({ children }: { children: ReactNode }) => <>{children}</>,
}));

const tap: GameAction = {
  type: "TapLandForMana",
  data: { selection: {
    source: { object_id: 7, incarnation: 1 }, ability_index: null, mana_type: "Blue",
    output: { type: "Concrete", data: "Blue" }, atomic_combination: null,
    restrictions: [], penalty: "None", taps_for_mana: [],
  } },
};
const cast: GameAction = { type: "CastSpell", data: { object_id: 8, card_id: 8, targets: [] } };
const castCommander: GameAction = { type: "CastSpell", data: { object_id: 9, card_id: 9, targets: [] } };
const activateEmblem: GameAction = { type: "ActivateAbility", data: { source_id: 10, ability_index: 0 } };

function seed(seats = 2, controlled = false) {
  const owner = controlled ? 1 : 0;
  // Island: "({T}: Add {U}.)". Lightning Bolt: "Lightning Bolt deals 3 damage to any target."
  // Isamaru, Hound of Konda is a 2/2 with no rules text.
  const island = gameObjectFactory.land().onBattlefield().withId(7).ownedBy(owner).named("Island").params({ incarnation: 1 }).build();
  const bolt = gameObjectFactory.instant().inHand().withId(8).ownedBy(owner).named("Lightning Bolt").withCost(["Red"]).build();
  const commander = gameObjectFactory.commander().creature(2, 2).withId(9).ownedBy(owner).named("Isamaru, Hound of Konda").withCost(["White"]).build();
  // The Momir Basic emblem (Momir Vig, Simic Visionary Avatar): "{X}, Discard a card: Create a token that's a copy of a creature card with mana value X chosen at random. Activate only as a sorcery and only once each turn."
  const emblem = gameObjectFactory.inCommandZone().withId(10).ownedBy(owner).named("Momir Vig, Simic Visionary Avatar").params({ is_emblem: true }).build();
  const waitingFor = buildPriorityWaitingFor({ data: { player: owner } });
  const gameState = buildGameState({
    players: buildPlayers(Array.from({ length: seats }, (_, id) => id)).map((player) => ({ ...player, hand: player.id === owner ? [8] : [] })),
    objects: buildObjectMap(island, bolt, commander, emblem), battlefield: [7], command_zone: [9, 10],
    active_player: owner, priority_player: owner, turn_decision_controller: controlled ? 0 : null,
    waiting_for: waitingFor,
  });
  useGameStore.setState({
    gameMode: "local", gameState, waitingFor, viewerInteraction: null,
    legalActions: [tap, cast, castCommander, activateEmblem],
    legalActionsByObject: { 7: [tap], 8: [cast], 9: [castCommander], 10: [activateEmblem] },
  });
  return owner;
}

function surfaces(owner: number, hand = true) {
  return <GameBoard
    effectiveMultiplayerBoardLayout="focused"
    playerHud={<>
      <PermanentCard objectId={7} />
      {hand && <PlayerHand />}
      <CommanderCardZone playerId={owner} />
      <CommandZone playerId={owner} />
    </>}
  />;
}

function glows(container: HTMLElement) {
  return [
    container.querySelector('[data-permanent-card="7"] .ring-cyan-400') !== null,
    container.querySelector('[data-hand-card] .ring-cyan-400') !== null,
    Array.from(container.querySelectorAll('[data-object-id="9"] .ring-2')).some((el) => el.classList.contains("ring-amber-400/60")),
    container.querySelector('[data-testid="emblem-card"]')?.classList.contains("ring-amber-300/70") ?? false,
  ];
}

beforeEach(() => {
  vi.useFakeTimers();
  vi.stubGlobal("ResizeObserver", class {
    observe() {}
    unobserve() {}
    disconnect() {}
  });
  vi.setSystemTime(0);
  resetPriorityPauseClock();
  useGameStore.getState().reset();
  useMultiplayerStore.setState({ activePlayerId: 0, isSpectator: false });
  usePreferencesStore.setState({ ...usePreferencesStore.getInitialState(), battlefieldCardDisplay: "full_card", confirmActivations: false });
  useUiStore.setState({
    selectedObjectId: null, hoveredObjectId: null, inspectedObjectId: null,
    combatMode: null, selectedAttackers: [], pendingAbilityChoice: null,
    mobileHandOpen: false,
  });
  vi.mocked(dispatchAction).mockClear();
});
afterEach(() => {
  cleanup();
  resetPriorityPauseClock();
  useGameStore.getState().reset();
  usePreferencesStore.setState(usePreferencesStore.getInitialState());
  vi.unstubAllGlobals();
  vi.useRealTimers();
});

function drawerGlow(container: HTMLElement) {
  return container.querySelector('[data-object-id="8"]')?.classList.contains("ring-cyan-400") ?? false;
}

describe("priority affordance pause", () => {
  it.each([2, 3, 4])("holds permanent, hand, commander and emblem glows through quick passes at %i seats", (seats) => {
    const owner = seed(seats);
    const { container } = render(surfaces(owner));
    expect(glows(container)).toEqual([false, false, false, false]);
    act(() => vi.advanceTimersByTime(OWN_PRIORITY_PAUSE_MS - 1));
    expect(glows(container)).toEqual([false, false, false, false]);
    act(() => vi.advanceTimersByTime(1));
    expect(glows(container)).toEqual([true, true, true, true]);
  });

  it("keeps the drawer glow quiet through quick passes, then lights the parked window", () => {
    seed(4);
    useUiStore.setState({ mobileHandOpen: true });
    const { container } = render(<MobileHandDrawer />);
    expect(container.querySelector('[data-object-id="8"]')).not.toBeNull();
    expect(drawerGlow(container)).toBe(false);
    for (const player of [1, 0, 2, 0, 3, 0]) {
      act(() => useGameStore.setState({ waitingFor: buildPriorityWaitingFor({ data: { player } }) }));
      act(() => vi.advanceTimersByTime(260));
      expect(drawerGlow(container)).toBe(false);
    }
    act(() => vi.advanceTimersByTime(OWN_PRIORITY_PAUSE_MS - 260 - 1));
    expect(drawerGlow(container)).toBe(false);
    act(() => vi.advanceTimersByTime(1));
    expect(drawerGlow(container)).toBe(true);
  });

  it("keeps collapsed summary cues quiet through quick passes, lights a parked window, and opens drawers throughout", () => {
    seed(4);
    const source = gameObjectFactory.artifact().onBattlefield().withId(11).named("Activated permanent").build();
    const activate: GameAction = { type: "ActivateAbility", data: { source_id: 11, ability_index: 0 } };
    useGameStore.setState((state) => ({
      gameState: {
        ...state.gameState!, objects: { ...state.gameState!.objects, 11: source }, battlefield: [7, 11],
      },
      legalActions: [...state.legalActions, activate],
      legalActionsByObject: { ...state.legalActionsByObject, 11: [activate] },
    }));
    usePreferencesStore.setState({ collapseLands: "on", collapseSupport: "on" });
    const view = buildPlayerBattlefieldView(useGameStore.getState().gameState, 0, false);
    render(<GameBoard effectiveMultiplayerBoardLayout="focused" playerHud={<>
      <BattlefieldZoneOverflow groups={view.lands} zone="lands" side="left" />
      <BattlefieldZoneOverflow groups={view.support} zone="support" side="right" />
    </>} />);
    const lands = screen.getByRole("button", { name: /open lands drawer/i });
    const support = screen.getByRole("button", { name: /open support drawer/i });
    function expectCues(lit: boolean) {
      expect(lands.classList.contains("ring-cyan-300/40")).toBe(lit);
      expect(support.classList.contains("ring-cyan-300/40")).toBe(lit);
      expect(lands.querySelector(".bg-cyan-400") !== null).toBe(lit);
      expect(support.querySelector(".bg-indigo-400") !== null).toBe(lit);
    }
    function openDrawers() {
      for (const summary of [lands, support]) {
        fireEvent.click(summary);
        expect(screen.queryByRole("dialog")).not.toBeNull();
        fireEvent.keyDown(window, { key: "Escape" });
        expect(screen.queryByRole("dialog")).toBeNull();
      }
    }
    expectCues(false);
    openDrawers();
    for (const player of [1, 0, 2, 0, 3, 0]) {
      act(() => useGameStore.setState({ waitingFor: buildPriorityWaitingFor({ data: { player } }) }));
      act(() => vi.advanceTimersByTime(260));
      expectCues(false);
      openDrawers();
    }
    act(() => vi.advanceTimersByTime(OWN_PRIORITY_PAUSE_MS - 260 - 1));
    expectCues(false);
    act(() => vi.advanceTimersByTime(1));
    expectCues(true);
    openDrawers();
  });

  it("keeps the drawer playable and its chooser ring visible before the glow pause", () => {
    seed();
    useUiStore.setState({ mobileHandOpen: true, pendingAbilityChoice: { objectId: 8, actions: [cast] } });
    const { container } = render(<MobileHandDrawer />);
    const card = container.querySelector('[data-object-id="8"]')!;
    expect(drawerGlow(container)).toBe(false);
    expect(card.classList.contains("shadow-[0_0_0_2px_#67e8f9,0_0_14px_4px_rgba(103,232,249,0.55)]")).toBe(true);
    fireEvent.click(card);
    expect(dispatchAction).toHaveBeenCalledWith(cast);
  });

  it("never lights during a chain of automatic priority passes", () => {
    const owner = seed(4);
    const { container } = render(surfaces(owner));
    for (const player of [1, 0, 2, 0, 3, 0]) {
      act(() => {
        useGameStore.setState({ waitingFor: buildPriorityWaitingFor({ data: { player } }) });
      });
      act(() => vi.advanceTimersByTime(260));
      expect(glows(container)).toEqual([false, false, false, false]);
    }
  });

  it("uses the shared team window when priority is parked on a teammate", () => {
    const owner = seed(4);
    const waitingFor = buildPriorityWaitingFor({ data: { player: 1 } });
    useGameStore.setState((s) => ({
      waitingFor,
      gameState: s.gameState && {
        ...s.gameState,
        waiting_for: waitingFor,
        derived: {
          ...s.gameState.derived,
          priority_decision_bindings: [
            { semantic_owner: 0, authorized_actor: 0 },
            { semantic_owner: 1, authorized_actor: 1 },
          ],
        },
      },
    }));
    const { container } = render(surfaces(owner));
    expect(glows(container)).toEqual([false, false, false, false]);
    act(() => vi.advanceTimersByTime(OWN_PRIORITY_PAUSE_MS));
    expect(glows(container)).toEqual([true, true, true, true]);
  });

  it("gives a late-mounted hand the already elapsed shared pause", () => {
    const owner = seed();
    const { container, rerender } = render(surfaces(owner, false));
    act(() => vi.advanceTimersByTime(OWN_PRIORITY_PAUSE_MS));
    rerender(surfaces(owner));
    expect(glows(container)).toEqual([true, true, true, true]);
  });

  it("does not delay actions while their decorative glows are quiet", () => {
    const owner = seed();
    const { container } = render(surfaces(owner));
    expect(glows(container)).toEqual([false, false, false, false]);
    fireEvent.click(container.querySelector('[data-permanent-card="7"]')!);
    fireEvent.doubleClick(container.querySelector('[data-hand-card]')!);
    fireEvent.doubleClick(container.querySelector('[data-object-id="9"]')!);
    fireEvent.click(container.querySelector('[data-testid="emblem-card"]')!);
    expect(vi.mocked(dispatchAction).mock.calls.map(([action]) => action)).toEqual([tap, cast, castCommander, activateEmblem]);
  });

  it("uses the controlled seat's displayed priority pause", () => {
    const owner = seed(4, true);
    const { container } = render(surfaces(owner));
    expect(glows(container)).toEqual([false, false, false, false]);
    act(() => vi.advanceTimersByTime(OWN_PRIORITY_PAUSE_MS));
    expect(glows(container)).toEqual([true, true, true, true]);
  });
});
