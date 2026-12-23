import { act, cleanup, fireEvent, render } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import type { GameState } from "../../../adapter/types.ts";
import { GAME_Z_LAYER } from "../../../constants/ui.ts";
import { useGameStore } from "../../../stores/gameStore.ts";
import { usePreferencesStore } from "../../../stores/preferencesStore.ts";
import { useUiStore } from "../../../stores/uiStore.ts";
import {
  buildGameObject,
  buildObjectMap,
} from "../../../test/factories/gameObjectFactory.ts";
import {
  buildGameState,
  buildFormatConfig,
  buildPlayers,
} from "../../../test/factories/gameStateFactory.ts";
import { AttackTargetLines } from "../AttackTargetLines.tsx";
import { ARROW_BLOCKED_DASH } from "../../targeting/arrowVisuals.ts";

describe("AttackTargetLines", () => {
  let rafCallbacks: FrameRequestCallback[];

  beforeEach(() => {
    rafCallbacks = [];
    vi.spyOn(window, "requestAnimationFrame").mockImplementation((callback) => {
      rafCallbacks.push(callback);
      return rafCallbacks.length;
    });
    // happy-dom lays nothing out: every node reports a 0x0 box, which the live
    // measurement loop reads as a hidden surface and skips. Give each arrow
    // anchor a real box so these tests exercise placement, not that skip.
    const originalRect = HTMLElement.prototype.getBoundingClientRect;
    vi.spyOn(HTMLElement.prototype, "getBoundingClientRect").mockImplementation(function (this: HTMLElement) {
      const objectId = this.dataset.objectId;
      if (objectId != null) {
        return new DOMRect(120 + (Number(objectId) % 10) * 70, 220, 60, 84);
      }
      const playerId = this.dataset.playerHud;
      if (playerId != null) {
        return new DOMRect(180 + (Number(playerId) % 4) * 110, 640, 120, 48);
      }
      return originalRect.call(this);
    });
    useGameStore.setState({ gameMode: "local" });
    useGameStore.setState((state) => ({
      gameSessionGeneration: state.gameSessionGeneration + 1,
    }));
    usePreferencesStore.setState({ multiplayerBoardLayout: "focused", vfxQuality: "minimal" });
    useUiStore.setState({ focusedOpponent: 1 });
  });

  afterEach(() => {
    cleanup();
    document.querySelectorAll("[data-object-id], [data-player-hud]").forEach((element) => {
      element.remove();
    });
    useGameStore.setState({ gameState: null, waitingFor: null });
    vi.useRealTimers();
    vi.restoreAllMocks();
  });

  it.each([2, 3, 4, 8])("renders player attacks for a %i-seat table without assuming a focused seat", (count) => {
    const players = Array.from({ length: count }, (_, id) => id);
    const gameState = buildGameState({
      players: buildPlayers(players), seat_order: players,
      objects: buildObjectMap(buildGameObject({ name: "Arrow Test Attacker", id: 100, controller: 1 })),
      derived: { attack_targets: { "100": { type: "Player", data: 0 } } },
      combat: { attackers: [{ object_id: 100, defending_player: 0, attack_target: { type: "Player", data: 0 } }],
        blocker_assignments: {}, blocker_to_attacker: {}, blockers_declared_by: [],
        pending_blocker_declaration_events: [], damage_assignments: {}, first_strike_done: false,
        damage_step_index: null, pending_damage: [], regular_damage_done: false },
    });
    useGameStore.setState({ gameState, waitingFor: gameState.waiting_for });
    for (const id of [0, 1]) {
      const plate = document.createElement("div");
      plate.dataset.playerHud = String(id);
      document.body.append(plate);
    }
    render(<AttackTargetLines />);
    act(() => { rafCallbacks.shift()?.(0); });
    expect(document.querySelectorAll("[data-arrow-key]")).toHaveLength(count === 2 ? 0 : 1);
  });

  it("draws a Two-Headed Giant attack using its engine-provided player target", () => {
    const gameState = buildGameState({
      players: buildPlayers([0, 1, 2, 3]), seat_order: [0, 1, 2, 3],
      format_config: buildFormatConfig({ format: "TwoHeadedGiant", team_based: true }),
      derived: {
        teammates: { 0: [1], 1: [0], 2: [3], 3: [2] },
        attack_targets: { "100": { type: "Player", data: 0 } },
      },
      objects: buildObjectMap(buildGameObject({ name: "Arrow Test Attacker", id: 100, controller: 2 })),
      combat: { attackers: [{ object_id: 100, defending_player: 0, attack_target: { type: "Player", data: 0 } }],
        blocker_assignments: {}, blocker_to_attacker: {}, blockers_declared_by: [],
        pending_blocker_declaration_events: [], damage_assignments: {}, first_strike_done: false,
        damage_step_index: null, pending_damage: [], regular_damage_done: false },
    });
    useGameStore.setState({ gameState, waitingFor: gameState.waiting_for });
    for (const id of [0, 2]) {
      const plate = document.createElement("div");
      plate.dataset.playerHud = String(id);
      document.body.append(plate);
    }
    render(<AttackTargetLines />);
    act(() => { rafCallbacks.shift()?.(0); });
    expect(document.querySelector("[data-arrow-key]")).toHaveAttribute("data-arrow-key", "100->p0");
  });

  it("portals attack arrows below the dialog host", () => {
    const attacker = buildGameObject({ name: "Arrow Test Permanent", id: 100, controller: 1 });
    const gameState = buildGameState({
      players: buildPlayers([0, 1, 2]),
      seat_order: [0, 1, 2],
      objects: buildObjectMap(attacker),
      derived: { attack_targets: { "100": { type: "Player", data: 0 } } },
      combat: {
        attackers: [
          {
            object_id: 100,
            defending_player: 0,
            attack_target: { type: "Player", data: 0 },
          },
        ],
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
    useGameStore.setState({ gameState, waitingFor: gameState.waiting_for });

    const attackerAnchor = document.createElement("div");
    attackerAnchor.dataset.objectId = "100";
    const defenderHud = document.createElement("div");
    defenderHud.dataset.playerHud = "0";
    document.body.append(attackerAnchor, defenderHud);

    render(<AttackTargetLines />);
    act(() => {
      rafCallbacks.shift()?.(0);
    });

    const portal = document.getElementById("attack-arrow-head")?.closest("svg");
    expect(portal).toHaveClass(GAME_Z_LAYER.combatArrow);
    expect(portal).not.toHaveClass(GAME_Z_LAYER.dialogHost);
  });

  it("draws a concerning attack in orange at the concerning weight, undimmed by a card without arrows", () => {
    usePreferencesStore.setState({ vfxQuality: "full" });
    const attacker = buildGameObject({ name: "Arrow Test Permanent", id: 100, controller: 1 });
    const gameState = buildGameState({
      players: buildPlayers([0, 1, 2]),
      seat_order: [0, 1, 2],
      objects: buildObjectMap(attacker),
      derived: { attack_targets: { "100": { type: "Player", data: 0 } } },
      combat: {
        attackers: [
          {
            object_id: 100,
            defending_player: 0,
            attack_target: { type: "Player", data: 0 },
          },
        ],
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
    useGameStore.setState({ gameState, waitingFor: gameState.waiting_for });

    const attackerAnchor = document.createElement("div");
    attackerAnchor.dataset.objectId = "100";
    const defenderHud = document.createElement("div");
    defenderHud.dataset.playerHud = "0";
    const unrelated = document.createElement("div");
    unrelated.dataset.objectId = "999";
    document.body.append(attackerAnchor, defenderHud, unrelated);

    render(<AttackTargetLines />);
    act(() => {
      rafCallbacks.shift()?.(0);
    });

    const arrow = () => document.querySelector("[data-arrow-key]");
    const line = arrow()?.querySelector("[data-arrow-line]");
    expect(line).toHaveAttribute("stroke", "#fb923c");
    expect(line).toHaveAttribute("stroke-width", "2.5");
    expect(line).toHaveAttribute("opacity", "1");
    expect(line?.getAttribute("style")).toContain("drop-shadow");
    expect(arrow()?.querySelector("[data-arrow-flow]")).not.toBeNull();
    expect(line?.closest("svg")).toHaveClass("pointer-events-none");

    vi.useFakeTimers();
    const under = vi.spyOn(document, "elementFromPoint").mockReturnValue(unrelated);
    fireEvent.pointerOver(unrelated);
    act(() => { vi.advanceTimersByTime(1000); });
    expect(arrow()).not.toHaveAttribute("opacity");

    under.mockReturnValue(attackerAnchor);
    fireEvent.pointerOver(attackerAnchor);
    act(() => { vi.advanceTimersByTime(1000); });
    expect(arrow()).not.toHaveAttribute("opacity");
  });

  it("steps only the other attack back while the mouse rests on an attacker", () => {
    const attack = (id: number) => ({ object_id: id, defending_player: 0, attack_target: { type: "Player" as const, data: 0 } });
    const gameState = buildGameState({
      players: buildPlayers([0, 1, 2]), seat_order: [0, 1, 2],
      objects: buildObjectMap(
        buildGameObject({ name: "Grizzly Bears", id: 100, controller: 1 }),
        buildGameObject({ name: "Hill Giant", id: 101, controller: 1 }),
      ),
      derived: { attack_targets: { "100": { type: "Player", data: 0 }, "101": { type: "Player", data: 0 } } },
      combat: { attackers: [attack(100), attack(101)],
        blocker_assignments: {}, blocker_to_attacker: {}, blockers_declared_by: [],
        pending_blocker_declaration_events: [], damage_assignments: {}, first_strike_done: false,
        damage_step_index: null, pending_damage: [], regular_damage_done: false },
    });
    useGameStore.setState({ gameState, waitingFor: { type: "Priority", data: { player: 0 } } });
    const anchors = [100, 101].map((id) => {
      const card = document.createElement("div");
      card.dataset.objectId = String(id);
      return card;
    });
    const plate = document.createElement("div");
    plate.dataset.playerHud = "0";
    document.body.append(...anchors, plate);
    render(<AttackTargetLines />);
    act(() => {
      rafCallbacks.shift()?.(0);
    });
    const opacity = (id: number) => document.querySelector(`[data-arrow-key^="${id}->"]`)!.getAttribute("opacity");
    expect([opacity(100), opacity(101)]).toEqual([null, null]);

    vi.useFakeTimers();
    vi.spyOn(document, "elementFromPoint").mockReturnValue(anchors[0]);
    fireEvent.pointerOver(anchors[0]);
    act(() => { vi.advanceTimersByTime(1000); });
    expect([opacity(100), opacity(101)]).toEqual([null, "0.3"]);
  });

  it("dashes a blocked attack 9 7 at 60% line opacity", () => {
    usePreferencesStore.setState({ vfxQuality: "full" });
    const attacker = buildGameObject({ name: "Arrow Test Permanent", id: 100, controller: 1 });
    const blocker = buildGameObject({ name: "Arrow Test Permanent", id: 20, controller: 1 });
    const gameState = buildGameState({
      players: buildPlayers([0, 1, 2]),
      seat_order: [0, 1, 2],
      objects: buildObjectMap(attacker, blocker),
      derived: { attack_targets: { "100": { type: "Player", data: 0 } } },
      combat: {
        attackers: [
          {
            object_id: 100,
            defending_player: 0,
            attack_target: { type: "Player", data: 0 },
            blocked: true,
          },
        ],
        blocker_assignments: { "100": [20] },
        blocker_to_attacker: { "20": [100] },
        blockers_declared_by: [],
        pending_blocker_declaration_events: [],
        damage_assignments: {},
        first_strike_done: false,
        damage_step_index: null,
        pending_damage: [],
        regular_damage_done: false,
      },
    });
    useGameStore.setState({ gameState, waitingFor: gameState.waiting_for });

    const attackerAnchor = document.createElement("div");
    attackerAnchor.dataset.objectId = "100";
    const defenderHud = document.createElement("div");
    defenderHud.dataset.playerHud = "0";
    document.body.append(attackerAnchor, defenderHud);

    render(<AttackTargetLines />);
    act(() => {
      rafCallbacks.shift()?.(0);
    });

    const line = document.querySelector("[data-arrow-line]");
    expect(line).toHaveAttribute("stroke-dasharray", "9 7");
    expect(line).toHaveAttribute("opacity", "0.6");
  });

  it("keeps an attack on another player at the quiet weight with no glow or flow", () => {
    usePreferencesStore.setState({ vfxQuality: "full" });
    const attacker = buildGameObject({ name: "Arrow Test Permanent", id: 100, controller: 1 });
    const gameState = buildGameState({
      players: buildPlayers([0, 1, 2]),
      seat_order: [0, 1, 2],
      objects: buildObjectMap(attacker),
      derived: { attack_targets: { "100": { type: "Player", data: 2 } } },
      combat: {
        attackers: [
          {
            object_id: 100,
            defending_player: 2,
            attack_target: { type: "Player", data: 2 },
          },
        ],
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
    useGameStore.setState({ gameState, waitingFor: gameState.waiting_for });

    const attackerAnchor = document.createElement("div");
    attackerAnchor.dataset.objectId = "100";
    const defenderHud = document.createElement("div");
    defenderHud.dataset.playerHud = "2";
    document.body.append(attackerAnchor, defenderHud);

    render(<AttackTargetLines />);
    act(() => {
      rafCallbacks.shift()?.(0);
    });

    const line = document.querySelector("[data-arrow-line]");
    expect(line).toHaveAttribute("stroke-width", "2");
    expect(line).toHaveAttribute("opacity", "1");
    expect(line?.getAttribute("style")).toBeNull();
    expect(document.querySelector("[data-arrow-flow]")).toBeNull();
  });

  it("keeps a blocked attacker dashed after the last blocker leaves (CR 509.1h)", () => {
    const attacker = buildGameObject({ name: "Arrow Test Permanent", id: 100, controller: 1 });
    const gameState = buildGameState({
      players: buildPlayers([0, 1, 2]),
      seat_order: [0, 1, 2],
      objects: buildObjectMap(attacker),
      derived: { attack_targets: { "100": { type: "Player", data: 0 } } },
      combat: {
        attackers: [
          {
            object_id: 100,
            defending_player: 0,
            attack_target: { type: "Player", data: 0 },
            // The blocker that made it blocked has left combat; the engine's
            // sticky flag is the only remaining record of the block.
            blocked: true,
          },
        ],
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
    useGameStore.setState({ gameState, waitingFor: gameState.waiting_for });

    const attackerAnchor = document.createElement("div");
    attackerAnchor.dataset.objectId = "100";
    const defenderHud = document.createElement("div");
    defenderHud.dataset.playerHud = "0";
    document.body.append(attackerAnchor, defenderHud);

    render(<AttackTargetLines />);
    act(() => {
      rafCallbacks.shift()?.(0);
    });

    const line = document.querySelector("[data-arrow-line]");
    expect(line).toHaveAttribute("stroke-dasharray", ARROW_BLOCKED_DASH);
    expect(line).toHaveAttribute("opacity", "0.6");
  });

  it("keys an off-screen HUD attack by its declaration, not by the anchor showing it", () => {
    useUiStore.setState({ focusedOpponent: 2 });
    const attacker = buildGameObject({ name: "Arrow Test Permanent", id: 100, controller: 1 });
    const gameState = buildGameState({
      players: buildPlayers([0, 1, 2]),
      seat_order: [0, 1, 2],
      objects: buildObjectMap(attacker),
      derived: { attack_targets: { "100": { type: "Player", data: 0 } } },
      combat: {
        attackers: [
          {
            object_id: 100,
            defending_player: 0,
            attack_target: { type: "Player", data: 0 },
          },
        ],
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
    useGameStore.setState({ gameState, waitingFor: gameState.waiting_for });

    // Controller 1 is off-screen; the arrow is drawn from that seat's HUD.
    const attackingHud = document.createElement("div");
    attackingHud.dataset.playerHud = "1";
    const defenderHud = document.createElement("div");
    defenderHud.dataset.playerHud = "0";
    document.body.append(attackingHud, defenderHud);

    render(<AttackTargetLines />);
    act(() => {
      rafCallbacks.shift()?.(0);
    });

    const arrow = document.querySelector("[data-arrow-key]");
    expect(arrow).not.toBeNull();
    // The same key the on-board creature arrow uses for `100` -> player `0`.
    expect(arrow).toHaveAttribute("data-arrow-key", "100->p0");
  });

  it("draws an attack on an off-screen opponent's planeswalker at that seat's plate", () => {
    usePreferencesStore.setState({ vfxQuality: "full" });
    const attacker = buildGameObject({ name: "Arrow Test Permanent", id: 100, controller: 0 });
    const walker = buildGameObject({ name: "Arrow Test Permanent", id: 200, controller: 2 });
    const gameState = buildGameState({
      players: buildPlayers([0, 1, 2]),
      seat_order: [0, 1, 2],
      objects: buildObjectMap(attacker, walker),
      derived: { attack_targets: { "100": { type: "Planeswalker", data: 200 } } },
      combat: {
        attackers: [
          {
            object_id: 100,
            defending_player: 2,
            attack_target: { type: "Planeswalker", data: 200 },
          },
        ],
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
    useGameStore.setState({ gameState, waitingFor: gameState.waiting_for });

    // The attacker is on the viewer's board; seat 2 is not the focused
    // opponent, so its planeswalker's card is not rendered at all.
    const attackerAnchor = document.createElement("div");
    attackerAnchor.dataset.objectId = "100";
    const walkerSeatPlate = document.createElement("div");
    walkerSeatPlate.dataset.playerHud = "2";
    document.body.append(attackerAnchor, walkerSeatPlate);

    render(<AttackTargetLines />);
    act(() => {
      rafCallbacks.shift()?.(0);
    });

    // Without the plate fallback this declaration had no head anchor and the
    // arrow was dropped silently.
    const arrow = document.querySelector('[data-arrow-key="100->o200"]');
    expect(arrow).not.toBeNull();
    const line = arrow?.querySelector("[data-arrow-line]");
    expect(line).toHaveAttribute("stroke-width", "2");
    expect(line?.getAttribute("style")).toBeNull();

    // A synthetic Siege is attacked by its controller and protected by seat 0.
    const siege = buildGameObject({ id: 200, controller: 2, name: "Arrow Test Siege",
      card_types: { core_types: ["Battle"], subtypes: ["Siege"], supertypes: [] } });
    act(() => useGameStore.setState({ gameState: {
      ...gameState, active_player: 2,
      objects: buildObjectMap({ ...attacker, controller: 2, name: "Arrow Test Bear",
        card_types: { core_types: ["Creature"], subtypes: ["Bear"], supertypes: [] } }, siege),
      derived: { attack_targets: { "100": { type: "Battle", data: 200 } } },
      combat: { ...gameState.combat!, attackers: [{
        object_id: 100, defending_player: 0, attack_target: { type: "Battle", data: 200 },
      }] },
    } }));
    act(() => { rafCallbacks.splice(0).forEach(frame => frame(16)); });
    expect(document.querySelector('[data-arrow-key="100->o200"] [data-arrow-line]'))
      .toHaveAttribute("stroke-width", "2.5");
  });

  it.each(["planeswalker", "battle"] as const)("draws no arrow for an attacker whose %s left combat (CR 506.4c)", (kind) => {
    const attacker = buildGameObject({ name: "Grizzly Bears", id: 100, controller: 1 });
    const target = kind === "planeswalker"
      ? { type: "Planeswalker" as const, data: 200 }
      : { type: "Battle" as const, data: 200 };
    const targetPermanent = kind === "planeswalker"
      ? buildGameObject({
        id: 200, controller: 2, name: "Ashiok, Nightmare Muse",
        card_types: { supertypes: [], core_types: ["Planeswalker"], subtypes: ["Ashiok"] },
      })
      : buildGameObject({
        id: 200, controller: 2, name: "Invasion of Kamigawa",
        card_types: { supertypes: [], core_types: ["Battle"], subtypes: ["Siege"] },
      });
    const gameState = buildGameState({
      players: buildPlayers([0, 1, 2]),
      seat_order: [0, 1, 2],
      objects: buildObjectMap(attacker, targetPermanent),
      // The engine omits an ended relation from derived.attack_targets; the
      // declaration target on combat.attackers is stale and must not be read.
      combat: {
        attackers: [{ object_id: 100, defending_player: 2, attack_target: target }],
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
    useGameStore.setState({ gameState, waitingFor: gameState.waiting_for });

    const attackerAnchor = document.createElement("div");
    attackerAnchor.dataset.objectId = "100";
    const defenderHud = document.createElement("div");
    defenderHud.dataset.playerHud = "2";
    document.body.append(attackerAnchor, defenderHud);

    render(<AttackTargetLines />);
    act(() => {
      rafCallbacks.shift()?.(0);
    });
    expect(document.querySelector("[data-arrow-key]")).toBeNull();
    expect(document.querySelector("[data-arrow-line]")).toBeNull();
  });

  // CR 723.1 / CR 723.3: turn control moves the RENDERED bottom seat to the
  // piloted player while the client keeps its real seat. Emphasis and
  // visibility are display facts, so both follow the rendered seat.
  describe("under a turn-control effect (CR 723.1 / CR 723.3)", () => {
    const turnControlSeat: Partial<GameState> = {
      players: buildPlayers([0, 1, 2, 3]),
      seat_order: [0, 1, 2, 3],
      turn_decision_controller: 0,
      active_player: 3,
    };

    it("draws an attack on the piloted seat at the concerning weight", () => {
      usePreferencesStore.setState({ vfxQuality: "full" });
      const attacker = buildGameObject({ name: "Arrow Test Permanent", id: 100, controller: 1 });
      const gameState = buildGameState({
        ...turnControlSeat,
        objects: buildObjectMap(attacker),
        derived: { attack_targets: { "100": { type: "Player", data: 3 } } },
        combat: {
          attackers: [
            {
              object_id: 100,
              defending_player: 3,
              attack_target: { type: "Player", data: 3 },
            },
          ],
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
      useGameStore.setState({ gameState, waitingFor: gameState.waiting_for });

      const attackerAnchor = document.createElement("div");
      attackerAnchor.dataset.objectId = "100";
      // Seat 3 is the piloted seat the board renders at the bottom.
      const pilotedHud = document.createElement("div");
      pilotedHud.dataset.playerHud = "3";
      document.body.append(attackerAnchor, pilotedHud);

      render(<AttackTargetLines />);
      act(() => {
        rafCallbacks.shift()?.(0);
      });

      const line = document.querySelector("[data-arrow-line]");
      expect(line).toHaveAttribute("stroke-width", "2.5");
      expect(line?.getAttribute("style")).toContain("drop-shadow");
    });

    it("moves the real seat's off-screen attack to its HUD indicator", () => {
      // Seat 0 is the real seat and is NOT rendered under the piloted seat 3:
      // its attacker has no board anchor, only the opponent tab.
      const attacker = buildGameObject({ name: "Arrow Test Permanent", id: 100, controller: 0 });
      const gameState = buildGameState({
        ...turnControlSeat,
        objects: buildObjectMap(attacker),
        derived: { attack_targets: { "100": { type: "Player", data: 1 } } },
        combat: {
          attackers: [
            {
              object_id: 100,
              defending_player: 1,
              attack_target: { type: "Player", data: 1 },
            },
          ],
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
      useGameStore.setState({ gameState, waitingFor: gameState.waiting_for });

      const attackingHud = document.createElement("div");
      attackingHud.dataset.playerHud = "0";
      const focusedHud = document.createElement("div");
      focusedHud.dataset.playerHud = "1";
      document.body.append(attackingHud, focusedHud);

      render(<AttackTargetLines />);
      act(() => {
        rafCallbacks.shift()?.(0);
      });

      // Without the perspective seat the real seat's board looked rendered, so
      // the arrow vanished: no creature anchor existed and no HUD was drawn.
      expect(document.querySelector("[data-arrow-key]")).toHaveAttribute(
        "data-arrow-key",
        "100->p1",
      );
    });
  });

  it("grows the orange arrow of the viewer's own fresh attack declaration", () => {
    // Three seats: a two-player game draws no arrow at a player (the one-on-one rule).
    const attacker = buildGameObject({ name: "Arrow Test Permanent", id: 100, controller: 0 });
    const combat = (attackers: { object_id: number; defending_player: number; attack_target: { type: "Player"; data: number } }[]) => ({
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
    });
    const before = buildGameState({
      players: buildPlayers([0, 1, 2]),
      seat_order: [0, 1, 2],
      objects: buildObjectMap(attacker),
      combat: combat([]),
    });
    useGameStore.setState({ gameState: before, waitingFor: before.waiting_for });

    const attackerAnchor = document.createElement("div");
    attackerAnchor.dataset.objectId = "100";
    const defenderHud = document.createElement("div");
    defenderHud.dataset.playerHud = "1";
    document.body.append(attackerAnchor, defenderHud);

    const animate = vi
      .spyOn(Element.prototype, "animate")
      .mockImplementation(() => ({ cancel: vi.fn() }) as unknown as Animation);

    render(<AttackTargetLines />);
    act(() => {
      rafCallbacks.shift()?.(0);
    });
    expect(document.querySelector("[data-arrow-line]")).toBeNull();

    // CR 508.1: the viewer declares the attack on the board that is already up.
    const after = buildGameState({
      ...before,
      derived: { attack_targets: { "100": { type: "Player", data: 1 } } },
      combat: combat([{ object_id: 100, defending_player: 1, attack_target: { type: "Player", data: 1 } }]),
    });
    act(() => {
      useGameStore.setState({ gameState: after, waitingFor: after.waiting_for });
    });
    act(() => {
      document.dispatchEvent(new Event("transitionend"));
    });
    act(() => {
      for (let frame = 0; frame < 10; frame++) rafCallbacks.shift()?.(0);
    });
    expect(document.querySelector("[data-arrow-line]")).not.toBeNull();
    // A new declaration grows in over the arrow's growth time instead of appearing already drawn.
    expect(animate).toHaveBeenCalled();
    const [, options] = animate.mock.calls[0] as [Keyframe[], KeyframeAnimationOptions];
    expect(options.duration).toBeGreaterThan(0);
  });

  it("does not regrow an attack whose anchor left the board past the retire window", () => {
    vi.useFakeTimers({ toFake: ["Date", "setTimeout", "clearTimeout"] });
    vi.setSystemTime(new Date(0));
    const attacker = buildGameObject({ name: "Arrow Test Permanent", id: 100, controller: 1 });
    const gameState = buildGameState({
      players: buildPlayers([0, 1, 2]),
      seat_order: [0, 1, 2],
      objects: buildObjectMap(attacker),
      derived: { attack_targets: { "100": { type: "Player", data: 0 } } },
      combat: {
        attackers: [
          {
            object_id: 100,
            defending_player: 0,
            attack_target: { type: "Player", data: 0 },
          },
        ],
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
    useGameStore.setState({ gameState, waitingFor: gameState.waiting_for });

    const attackerAnchor = document.createElement("div");
    attackerAnchor.dataset.objectId = "100";
    const defenderHud = document.createElement("div");
    defenderHud.dataset.playerHud = "0";
    document.body.append(attackerAnchor, defenderHud);

    const animate = vi
      .spyOn(Element.prototype, "animate")
      .mockImplementation(() => ({ cancel: vi.fn() }) as unknown as Animation);

    render(<AttackTargetLines />);
    act(() => {
      rafCallbacks.shift()?.(0);
    });
    expect(document.querySelector("[data-arrow-line]")).not.toBeNull();
    expect(animate).not.toHaveBeenCalled();

    // Another opponent is focused, so player 1's board — and the attacker's
    // card anchor with it — unmounts. The declaration in combat never ended.
    act(() => {
      attackerAnchor.remove();
      // A layout signal, so this does not depend on observer delivery order.
      document.dispatchEvent(new Event("transitionend"));
    });
    act(() => {
      rafCallbacks.shift()?.(0);
    });
    expect(document.querySelector("[data-arrow-line]")).toBeNull();
    act(() => {
      // Past both the retire grace window and the old 1.5 s session window.
      vi.advanceTimersByTime(2_000);
    });

    // Focus returns and the card is mounted again. The arrow is the same
    // declaration, so it must reappear already drawn instead of growing in.
    act(() => {
      document.body.append(attackerAnchor);
      document.dispatchEvent(new Event("transitionend"));
    });
    act(() => {
      for (let frame = 0; frame < 10; frame++) rafCallbacks.shift()?.(0);
    });
    expect(document.querySelector("[data-arrow-line]")).not.toBeNull();
    expect(animate).not.toHaveBeenCalled();
  });
});
