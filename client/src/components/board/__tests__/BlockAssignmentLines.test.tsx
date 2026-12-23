import { act, cleanup, fireEvent, render } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import type { GameState } from "../../../adapter/types.ts";
import { useGameStore } from "../../../stores/gameStore.ts";
import { usePreferencesStore } from "../../../stores/preferencesStore.ts";
import { useUiStore } from "../../../stores/uiStore.ts";
import { GAME_Z_LAYER } from "../../../constants/ui.ts";
import { parseArcRoutePath } from "../../../hooks/arrowRouteGlide.ts";
import { blockArrowEndpoints } from "../../targeting/arcPath.ts";
import {
  ARROW_ENDPOINT_GAP,
  ARROW_HEAD_TIP_PROJECTION,
  ARROW_QUIET_WIDTH,
} from "../../targeting/arrowVisuals.ts";
import {
  buildGameObject,
  buildObjectMap,
} from "../../../test/factories/gameObjectFactory.ts";
import {
  buildGameState,
  buildPlayers,
} from "../../../test/factories/gameStateFactory.ts";
import { BLOCK_ARROW_MIN_BEND, BlockAssignmentLines } from "../BlockAssignmentLines.tsx";

describe("BlockAssignmentLines", () => {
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
    useUiStore.setState({
      blockerAssignments: new Map(),
      combatMode: null,
      focusedOpponent: 1,
    });
  });

  afterEach(() => {
    cleanup();
    document.querySelectorAll("[data-object-id], [data-player-hud], [data-permanent-card]").forEach((element) => {
      element.remove();
    });
    vi.useRealTimers();
    vi.restoreAllMocks();
  });

  function flushAnimationFrames() {
    let timestamp = 0;
    for (let frame = 0; frame < 40; frame++) {
      const pending = rafCallbacks.splice(0);
      if (pending.length === 0) break;
      timestamp += 16;
      act(() => {
        for (const callback of pending) callback(timestamp);
      });
    }
  }

  it("renders the engine-derived multi-block pairs for an offscreen controller once each", () => {
    const blocker = buildGameObject({ name: "Arrow Test Permanent", id: 20, controller: 2 });
    const firstAttacker = buildGameObject({ name: "Arrow Test Permanent", id: 100, controller: 0 });
    const secondAttacker = buildGameObject({ name: "Arrow Test Permanent", id: 101, controller: 0 });
    const gameState = buildGameState({
      players: buildPlayers([0, 1, 2, 3]),
      seat_order: [0, 1, 2, 3],
      objects: buildObjectMap(blocker, firstAttacker, secondAttacker),
      combat: {
        attackers: [],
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
      derived: { blocker_assignment_pairs: [[20, 100], [20, 101]] },
    });
    useGameStore.setState({ gameState, waitingFor: gameState.waiting_for });
    useUiStore.setState({ blockerAssignments: new Map([[20, new Set([100])]]) });

    for (const id of [20, 100, 101]) {
      const anchor = document.createElement("div");
      anchor.dataset.objectId = String(id);
      document.body.append(anchor);
    }

    render(<BlockAssignmentLines />);
    act(() => {
      rafCallbacks.shift()?.(0);
    });

    const portal = document.querySelector("svg");
    expect(portal).toHaveClass(GAME_Z_LAYER.combatArrow);
    expect(portal).not.toHaveClass(GAME_Z_LAYER.dialogHost);
    // One head per arrow, on its foreground line only (the under-stroke is
    // wider, so a marker there would draw a larger duplicate head).
    expect(document.querySelectorAll('path[marker-end="url(#block-arrow-head)"]')).toHaveLength(2);
  });

  it("steps only the other block back while the mouse rests on a blocked attacker", () => {
    const gameState = buildGameState({
      players: buildPlayers([0, 1, 2, 3]),
      seat_order: [0, 1, 2, 3],
      objects: buildObjectMap(
        buildGameObject({ name: "Serra Angel", id: 20, controller: 2 }),
        buildGameObject({ name: "Grizzly Bears", id: 100, controller: 0 }),
        buildGameObject({ name: "Hill Giant", id: 101, controller: 0 }),
      ),
      combat: {
        attackers: [],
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
      derived: { blocker_assignment_pairs: [[20, 100], [20, 101]] },
    });
    useGameStore.setState({ gameState, waitingFor: { type: "Priority", data: { player: 0 } } });
    const anchors = [20, 100, 101].map((id) => {
      const card = document.createElement("div");
      card.dataset.objectId = String(id);
      return card;
    });
    document.body.append(...anchors);
    render(<BlockAssignmentLines />);
    act(() => {
      rafCallbacks.shift()?.(0);
    });
    const opacity = (key: string) => document.querySelector(`[data-arrow-key="${key}"]`)!.getAttribute("opacity");
    expect([opacity("20:100"), opacity("20:101")]).toEqual([null, null]);

    vi.useFakeTimers();
    vi.spyOn(document, "elementFromPoint").mockReturnValue(anchors[1]);
    fireEvent.pointerOver(anchors[1]);
    act(() => { vi.advanceTimersByTime(190); });
    act(() => { rafCallbacks.splice(0).forEach((frame) => frame(206)); });
    expect([opacity("20:100"), opacity("20:101")]).toEqual([null, null]);
    act(() => { vi.advanceTimersByTime(800); });
    // A rest counts once the next frame has come; this suite runs frames by hand.
    act(() => { rafCallbacks.splice(0).forEach((frame) => frame(1016)); });
    expect([opacity("20:100"), opacity("20:101")]).toEqual([null, "0.3"]);
  });

  it("draws an off-screen blocker's block from its seat plate", () => {
    const blocker = buildGameObject({ name: "Arrow Test Permanent", id: 20, controller: 2 });
    const attacker = buildGameObject({ name: "Arrow Test Permanent", id: 100, controller: 0 });
    const gameState = buildGameState({
      players: buildPlayers([0, 1, 2, 3]),
      seat_order: [0, 1, 2, 3],
      objects: buildObjectMap(blocker, attacker),
      combat: {
        attackers: [],
        blocker_assignments: { 100: [20] },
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

    const hud = document.createElement("div");
    hud.dataset.playerHud = "2";
    const attackerAnchor = document.createElement("div");
    attackerAnchor.dataset.objectId = "100";
    document.body.append(hud, attackerAnchor);

    render(<BlockAssignmentLines />);
    act(() => {
      rafCallbacks.shift()?.(0);
    });

    expect(document.querySelectorAll('path[marker-end="url(#block-arrow-head)"]')).toHaveLength(1);
    // The HUD arrow carries the block declaration's key, so it shares
    // identity with the creature-form arrow when the blocker becomes visible.
    expect(document.querySelector("[data-arrow-key]")).toHaveAttribute(
      "data-arrow-key",
      "20:100",
    );
  });

  it("draws a block on an off-screen attacker from the blocker to that seat's plate", () => {
    const blocker = buildGameObject({ name: "Arrow Test Permanent", id: 20, controller: 0 });
    const attacker = buildGameObject({ name: "Arrow Test Permanent", id: 100, controller: 2 });
    const gameState = buildGameState({
      players: buildPlayers([0, 1, 2, 3]),
      seat_order: [0, 1, 2, 3],
      objects: buildObjectMap(blocker, attacker),
      derived: { blocker_assignment_pairs: [[20, 100]] },
    });
    useGameStore.setState({ gameState, waitingFor: gameState.waiting_for });

    // The blocker is the viewer's (on screen); the attacker's seat 2 board is
    // not rendered, so only that seat's plate stands for the head anchor.
    const blockerAnchor = document.createElement("div");
    blockerAnchor.dataset.objectId = "20";
    const attackerSeatPlate = document.createElement("div");
    attackerSeatPlate.dataset.playerHud = "2";
    document.body.append(blockerAnchor, attackerSeatPlate);

    render(<BlockAssignmentLines />);
    act(() => {
      rafCallbacks.shift()?.(0);
    });

    const arrow = document.querySelector('[data-arrow-key="20:100"]');
    expect(arrow).not.toBeNull();
    expect(arrow?.querySelector("[data-arrow-line]")).toHaveAttribute("stroke-width", "2.5");
  });

  it("draws a block that concerns the viewer in sky at 6px with the glow and flow", () => {
    usePreferencesStore.setState({ vfxQuality: "full" });
    const blocker = buildGameObject({ name: "Arrow Test Permanent", id: 20, controller: 0 });
    const attacker = buildGameObject({ name: "Arrow Test Permanent", id: 100, controller: 1 });
    const gameState = buildGameState({
      players: buildPlayers([0, 1, 2, 3]),
      seat_order: [0, 1, 2, 3],
      objects: buildObjectMap(blocker, attacker),
      derived: { blocker_assignment_pairs: [[20, 100]] },
    });
    useGameStore.setState({ gameState, waitingFor: gameState.waiting_for });

    for (const id of [20, 100]) {
      const anchor = document.createElement("div");
      anchor.dataset.objectId = String(id);
      document.body.append(anchor);
    }

    render(<BlockAssignmentLines />);
    act(() => {
      rafCallbacks.shift()?.(0);
    });

    const line = document.querySelector("[data-arrow-line]");
    expect(line).toHaveAttribute("stroke", "#38bdf8");
    expect(line).toHaveAttribute("stroke-width", "2.5");
    expect(line).toHaveAttribute("opacity", "1");
    expect(line?.getAttribute("style")).toContain("drop-shadow");
    expect(document.querySelector("[data-arrow-flow]")).not.toBeNull();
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

    it("draws a block by the piloted seat at the concerning weight", () => {
      usePreferencesStore.setState({ vfxQuality: "full" });
      const blocker = buildGameObject({ name: "Arrow Test Permanent", id: 20, controller: 3 });
      const attacker = buildGameObject({ name: "Arrow Test Permanent", id: 100, controller: 1 });
      const gameState = buildGameState({
        ...turnControlSeat,
        objects: buildObjectMap(blocker, attacker),
        derived: { blocker_assignment_pairs: [[20, 100]] },
      });
      useGameStore.setState({ gameState, waitingFor: gameState.waiting_for });

      for (const id of [20, 100]) {
        const anchor = document.createElement("div");
        anchor.dataset.objectId = String(id);
        document.body.append(anchor);
      }

      render(<BlockAssignmentLines />);
      act(() => {
        rafCallbacks.shift()?.(0);
      });

      const line = document.querySelector("[data-arrow-line]");
      expect(line).toHaveAttribute("stroke-width", "2.5");
      expect(line?.getAttribute("style")).toContain("drop-shadow");
    });

    it("moves the real seat's off-screen block to its HUD indicator", () => {
      // Seat 0 is the real seat and is NOT rendered under the piloted seat 3;
      // only its opponent tab exists, so the block has no creature anchor.
      const blocker = buildGameObject({ name: "Arrow Test Permanent", id: 20, controller: 0 });
      const attacker = buildGameObject({ name: "Arrow Test Permanent", id: 100, controller: 1 });
      const gameState = buildGameState({
        ...turnControlSeat,
        objects: buildObjectMap(blocker, attacker),
        combat: {
          attackers: [],
          blocker_assignments: { 100: [20] },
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

      const blockerHud = document.createElement("div");
      blockerHud.dataset.playerHud = "0";
      const attackerAnchor = document.createElement("div");
      attackerAnchor.dataset.objectId = "100";
      document.body.append(blockerHud, attackerAnchor);

      render(<BlockAssignmentLines />);
      act(() => {
        rafCallbacks.shift()?.(0);
      });

      expect(document.querySelector("[data-arrow-key]")).toHaveAttribute(
        "data-arrow-key",
        "20:100",
      );
    });

    it("draws one HUD indicator per off-screen blocker of the same attacker", () => {
      // 3+ players: two different off-screen seats block the same attacker.
      const firstBlocker = buildGameObject({ name: "Arrow Test Permanent", id: 20, controller: 0 });
      const secondBlocker = buildGameObject({ name: "Arrow Test Permanent", id: 21, controller: 2 });
      const attacker = buildGameObject({ name: "Arrow Test Permanent", id: 100, controller: 1 });
      const gameState = buildGameState({
        ...turnControlSeat,
        objects: buildObjectMap(firstBlocker, secondBlocker, attacker),
        combat: {
          attackers: [],
          blocker_assignments: { 100: [20, 21] },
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

      const firstHud = document.createElement("div");
      firstHud.dataset.playerHud = "0";
      const secondHud = document.createElement("div");
      secondHud.dataset.playerHud = "2";
      const attackerAnchor = document.createElement("div");
      attackerAnchor.dataset.objectId = "100";
      document.body.append(firstHud, secondHud, attackerAnchor);

      render(<BlockAssignmentLines />);
      act(() => {
        rafCallbacks.shift()?.(0);
      });

      const keys = Array.from(
        document.querySelectorAll("[data-arrow-key]"),
        (element) => element.getAttribute("data-arrow-key"),
      );
      expect(keys.sort()).toEqual(["20:100", "21:100"]);
    });
  });

  it.each([1, 2])(
    "lands a bent block arrow's visible tip on its intended point at screen scale %i",
    (scale) => {
      const widthDescriptor = Object.getOwnPropertyDescriptor(window, "innerWidth");
      const heightDescriptor = Object.getOwnPropertyDescriptor(window, "innerHeight");
      Object.defineProperty(window, "innerWidth", { configurable: true, value: 1920 * scale });
      Object.defineProperty(window, "innerHeight", { configurable: true, value: 1080 * scale });
      try {
        usePreferencesStore.setState({ vfxQuality: "minimal" });
        const blocker = buildGameObject({ name: "Arrow Test Permanent", id: 20, controller: 2 });
        const attacker = buildGameObject({ name: "Arrow Test Permanent", id: 100, controller: 3 });
        const gameState = buildGameState({
          players: buildPlayers([0, 1, 2, 3]),
          seat_order: [0, 1, 2, 3],
          objects: buildObjectMap(blocker, attacker),
          derived: { blocker_assignment_pairs: [[20, 100]] },
        });
        useGameStore.setState({ gameState, waitingFor: gameState.waiting_for });

        const fromRect = new DOMRect(120, 220, 60, 84);
        const toRect = new DOMRect(420, 220, 60, 84);
        const blockerAnchor = document.createElement("div");
        blockerAnchor.dataset.objectId = "20";
        blockerAnchor.getBoundingClientRect = () => fromRect;
        const attackerAnchor = document.createElement("div");
        attackerAnchor.dataset.objectId = "100";
        attackerAnchor.getBoundingClientRect = () => toRect;
        // A third card's name band (y = 246..274) crosses the straight line
        // y = 262 between the blocker and the attacker, forcing a gentle bend.
        const nameBandCard = document.createElement("div");
        nameBandCard.dataset.permanentCard = "50";
        nameBandCard.getBoundingClientRect = () => new DOMRect(250, 246, 80, 140);
        document.body.append(blockerAnchor, attackerAnchor, nameBandCard);

        render(<BlockAssignmentLines />);
        flushAnimationFrames();

        const path = parseArcRoutePath(
          document.querySelector('[data-arrow-key="20:100"] [data-arrow-line]')?.getAttribute("d") ?? "",
        );
        expect(path).not.toBeNull();
        expect(Math.abs(path!.control.y - path!.to.y)).toBeGreaterThan(10);
        const chordLength = Math.hypot(
          path!.to.x - path!.from.x,
          path!.to.y - path!.from.y,
        );
        const chordX = path!.to.x - path!.from.x;
        const chordY = path!.to.y - path!.from.y;
        const offset = Math.abs(
          ((path!.control.x - path!.from.x) * -chordY
            + (path!.control.y - path!.from.y) * chordX) / chordLength,
        );
        expect(offset).toBeGreaterThan(0);
        expect(offset).toBeLessThan(chordLength * 0.3);
        const strokeWidth = ARROW_QUIET_WIDTH * scale;
        const tipProjection = ARROW_HEAD_TIP_PROJECTION * strokeWidth;
        const dx = path!.to.x - path!.control.x;
        const dy = path!.to.y - path!.control.y;
        const length = Math.hypot(dx, dy);
        const drawnTip = {
          x: path!.to.x + (dx / length) * tipProjection,
          y: path!.to.y + (dy / length) * tipProjection,
        };
        const intended = blockArrowEndpoints(fromRect, toRect, ARROW_ENDPOINT_GAP * scale).to;
        expect(drawnTip.x).toBeCloseTo(intended.x, 2);
        expect(drawnTip.y).toBeCloseTo(intended.y, 2);
      } finally {
        if (widthDescriptor) Object.defineProperty(window, "innerWidth", widthDescriptor);
        if (heightDescriptor) Object.defineProperty(window, "innerHeight", heightDescriptor);
      }
    },
  );

  it("lands two blocks into one pile apart, because both attackers are drawn as the pile", () => {
    usePreferencesStore.setState({ vfxQuality: "minimal" });
    const blocker = buildGameObject({ name: "Arrow Test Permanent", id: 20, controller: 2 });
    const first = buildGameObject({ name: "Arrow Test Permanent", id: 100, controller: 3 });
    const second = buildGameObject({ name: "Arrow Test Permanent", id: 101, controller: 3 });
    const gameState = buildGameState({
      players: buildPlayers([0, 1, 2, 3]),
      seat_order: [0, 1, 2, 3],
      objects: buildObjectMap(blocker, first, second),
      derived: { blocker_assignment_pairs: [[20, 100], [20, 101]] },
    });
    useGameStore.setState({ gameState, waitingFor: gameState.waiting_for });

    const blockerAnchor = document.createElement("div");
    blockerAnchor.dataset.objectId = "20";
    blockerAnchor.getBoundingClientRect = () => new DOMRect(400, 520, 60, 84);
    // Both attackers resolve to the one pile drawn on screen.
    const pile = new DOMRect(220, 220, 80, 110);
    for (const id of ["100", "101"]) {
      const anchor = document.createElement("div");
      anchor.dataset.objectId = id;
      anchor.getBoundingClientRect = () => pile;
      document.body.append(anchor);
    }
    document.body.append(blockerAnchor);

    render(<BlockAssignmentLines />);
    flushAnimationFrames();

    const ends = ["20:100", "20:101"].map((key) => {
      const path = parseArcRoutePath(
        document.querySelector(`[data-arrow-key="${key}"] [data-arrow-line]`)?.getAttribute("d") ?? "",
      );
      expect(path).not.toBeNull();
      return path!.to;
    });
    expect(Math.hypot(ends[0].x - ends[1].x, ends[0].y - ends[1].y)).toBeGreaterThanOrEqual(20);
  });

  it("lands two blocks into a pile beside the blocker apart", () => {
    usePreferencesStore.setState({ vfxQuality: "minimal" });
    const blocker = buildGameObject({ name: "Arrow Test Permanent", id: 20, controller: 2 });
    const first = buildGameObject({ name: "Arrow Test Permanent", id: 100, controller: 3 });
    const second = buildGameObject({ name: "Arrow Test Permanent", id: 101, controller: 3 });
    const gameState = buildGameState({
      players: buildPlayers([0, 1, 2, 3]),
      seat_order: [0, 1, 2, 3],
      objects: buildObjectMap(blocker, first, second),
      derived: { blocker_assignment_pairs: [[20, 100], [20, 101]] },
    });
    useGameStore.setState({ gameState, waitingFor: gameState.waiting_for });

    const blockerAnchor = document.createElement("div");
    blockerAnchor.dataset.objectId = "20";
    blockerAnchor.getBoundingClientRect = () => new DOMRect(420, 230, 60, 84);
    // The blocker sits beside the pile, level with it; both attackers resolve to the pile.
    const pile = new DOMRect(220, 220, 80, 110);
    for (const id of ["100", "101"]) {
      const anchor = document.createElement("div");
      anchor.dataset.objectId = id;
      anchor.getBoundingClientRect = () => pile;
      document.body.append(anchor);
    }
    document.body.append(blockerAnchor);

    render(<BlockAssignmentLines />);
    flushAnimationFrames();

    const ends = ["20:100", "20:101"].map((key) => {
      const path = parseArcRoutePath(
        document.querySelector(`[data-arrow-key="${key}"] [data-arrow-line]`)?.getAttribute("d") ?? "",
      );
      expect(path).not.toBeNull();
      return path!.to;
    });
    expect(Math.hypot(ends[0].x - ends[1].x, ends[0].y - ends[1].y)).toBeGreaterThanOrEqual(20);
  });

  it("lands two blocks into a turned pile beside the blocker apart, both on its visible side", () => {
    usePreferencesStore.setState({ vfxQuality: "minimal" });
    const blocker = buildGameObject({ name: "Arrow Test Permanent", id: 20, controller: 2 });
    const first = buildGameObject({ name: "Arrow Test Permanent", id: 100, controller: 3 });
    const second = buildGameObject({ name: "Arrow Test Permanent", id: 101, controller: 3 });
    const gameState = buildGameState({
      players: buildPlayers([0, 1, 2, 3]),
      seat_order: [0, 1, 2, 3],
      objects: buildObjectMap(blocker, first, second),
      derived: { blocker_assignment_pairs: [[20, 100], [20, 101]] },
    });
    useGameStore.setState({ gameState, waitingFor: gameState.waiting_for });

    // The pile is a 60x84 card turned a quarter: on screen it is 84 wide and
    // only 60 tall. The blocker beside it overlaps it in height near the corner.
    const pile = new DOMRect(220, 230, 84, 60);
    const blockerAnchor = document.createElement("div");
    blockerAnchor.dataset.objectId = "20";
    blockerAnchor.getBoundingClientRect = () => new DOMRect(420, 284, 60, 84);
    const pileAnchors = ["100", "101"].map((id) => {
      const anchor = document.createElement("div");
      anchor.dataset.objectId = id;
      Object.defineProperty(anchor, "offsetWidth", { configurable: true, value: 60 });
      Object.defineProperty(anchor, "offsetHeight", { configurable: true, value: 84 });
      anchor.getBoundingClientRect = () => pile;
      return anchor;
    });
    document.body.append(blockerAnchor, ...pileAnchors);
    for (const anchor of pileAnchors) anchor.style.transform = "matrix(0, 1, -1, 0, 0, 0)";

    render(<BlockAssignmentLines />);
    flushAnimationFrames();

    const ends = ["20:100", "20:101"].map((key) => {
      const path = parseArcRoutePath(
        document.querySelector(`[data-arrow-key="${key}"] [data-arrow-line]`)?.getAttribute("d") ?? "",
      );
      expect(path).not.toBeNull();
      return path!.to;
    });
    expect(Math.hypot(ends[0].x - ends[1].x, ends[0].y - ends[1].y)).toBeGreaterThanOrEqual(20);
    for (const end of ends) {
      expect(end.y).toBeGreaterThanOrEqual(pile.top);
      expect(end.y).toBeLessThanOrEqual(pile.bottom);
    }
  });

  it("arcs a block arrow by at least its least bend with nothing in the way", () => {
    usePreferencesStore.setState({ vfxQuality: "minimal" });
    const blocker = buildGameObject({ name: "Arrow Test Permanent", id: 20, controller: 2 });
    const attacker = buildGameObject({ name: "Arrow Test Permanent", id: 100, controller: 3 });
    const gameState = buildGameState({
      players: buildPlayers([0, 1, 2, 3]),
      seat_order: [0, 1, 2, 3],
      objects: buildObjectMap(blocker, attacker),
      derived: { blocker_assignment_pairs: [[20, 100]] },
    });
    useGameStore.setState({ gameState, waitingFor: gameState.waiting_for });

    // The blocker sits below and to the right of the attacker; no other card is on the board.
    const blockerAnchor = document.createElement("div");
    blockerAnchor.dataset.objectId = "20";
    blockerAnchor.getBoundingClientRect = () => new DOMRect(520, 520, 60, 84);
    const attackerAnchor = document.createElement("div");
    attackerAnchor.dataset.objectId = "100";
    attackerAnchor.getBoundingClientRect = () => new DOMRect(220, 220, 60, 84);
    document.body.append(blockerAnchor, attackerAnchor);

    render(<BlockAssignmentLines />);
    flushAnimationFrames();

    const path = parseArcRoutePath(
      document.querySelector('[data-arrow-key="20:100"] [data-arrow-line]')?.getAttribute("d") ?? "",
    );
    expect(path).not.toBeNull();
    const chordX = path!.to.x - path!.from.x;
    const chordY = path!.to.y - path!.from.y;
    const chordLength = Math.hypot(chordX, chordY);
    const offset = Math.abs(
      ((path!.control.x - path!.from.x) * -chordY + (path!.control.y - path!.from.y) * chordX) / chordLength,
    );
    // A straight-first route would put the control on the chord (offset 0). The
    // drawn path is trimmed at its head, so allow a little under the least bend.
    expect(offset).toBeGreaterThanOrEqual(chordLength * BLOCK_ARROW_MIN_BEND * 0.8);
    expect(offset).toBeLessThan(chordLength * 0.3);
  });

  it("leaves an ordinary block with the target straight above from the centre of the top edge", () => {
    usePreferencesStore.setState({ vfxQuality: "minimal" });
    const blocker = buildGameObject({ name: "Arrow Test Permanent", id: 20, controller: 2 });
    const attacker = buildGameObject({ name: "Arrow Test Permanent", id: 100, controller: 3 });
    const gameState = buildGameState({
      players: buildPlayers([0, 1, 2, 3]),
      seat_order: [0, 1, 2, 3],
      objects: buildObjectMap(blocker, attacker),
      derived: { blocker_assignment_pairs: [[20, 100]] },
    });
    useGameStore.setState({ gameState, waitingFor: gameState.waiting_for });

    const blockerAnchor = document.createElement("div");
    blockerAnchor.dataset.objectId = "20";
    blockerAnchor.dataset.permanentCard = "20";
    blockerAnchor.getBoundingClientRect = () => new DOMRect(300, 400, 60, 84);
    const attackerAnchor = document.createElement("div");
    attackerAnchor.dataset.objectId = "100";
    attackerAnchor.getBoundingClientRect = () => new DOMRect(300, 150, 60, 84);
    document.body.append(blockerAnchor, attackerAnchor);

    render(<BlockAssignmentLines />);
    flushAnimationFrames();

    const path = parseArcRoutePath(
      document.querySelector('[data-arrow-key="20:100"] [data-arrow-line]')?.getAttribute("d") ?? "",
    );
    expect(path).not.toBeNull();
    expect(path!.from.x).toBeCloseTo(330, 1);
    expect(path!.from.y).toBeLessThan(400);
    expect(path!.from.y).toBeGreaterThan(400 - 20);
  });

  it("keeps a far-left block's drawn path off a turned blocker's own name band", () => {
    usePreferencesStore.setState({ vfxQuality: "minimal" });
    const blocker = buildGameObject({ name: "Arrow Test Permanent", id: 20, controller: 2 });
    const attacker = buildGameObject({ name: "Arrow Test Permanent", id: 100, controller: 3 });
    const gameState = buildGameState({
      players: buildPlayers([0, 1, 2, 3]),
      seat_order: [0, 1, 2, 3],
      objects: buildObjectMap(blocker, attacker),
      derived: { blocker_assignment_pairs: [[20, 100]] },
    });
    useGameStore.setState({ gameState, waitingFor: gameState.waiting_for });

    // A blocker turned a quarter to the left after it blocked (Palace Guard
    // tapped by Icy Manipulator): its name band is now its left edge, facing
    // the attacker far to the left and a little lower.
    const blockerRect = new DOMRect(858, 270, 84, 60);
    const blockerAnchor = document.createElement("div");
    blockerAnchor.dataset.objectId = "20";
    blockerAnchor.dataset.permanentCard = "20";
    Object.defineProperty(blockerAnchor, "offsetWidth", { configurable: true, value: 60 });
    Object.defineProperty(blockerAnchor, "offsetHeight", { configurable: true, value: 84 });
    blockerAnchor.getBoundingClientRect = () => blockerRect;
    const attackerAnchor = document.createElement("div");
    attackerAnchor.dataset.objectId = "100";
    attackerAnchor.getBoundingClientRect = () => new DOMRect(100, 331, 80, 120);
    document.body.append(blockerAnchor, attackerAnchor);
    blockerAnchor.style.transform = "matrix(0, -1, 1, 0, 0, 0)";

    render(<BlockAssignmentLines />);
    flushAnimationFrames();

    const path = parseArcRoutePath(
      document.querySelector('[data-arrow-key="20:100"] [data-arrow-line]')?.getAttribute("d") ?? "",
    );
    expect(path).not.toBeNull();
    const inNameBand = (x: number, y: number) => (
      x >= blockerRect.left && x <= blockerRect.left + 84 * 0.2
      && y >= blockerRect.top && y <= blockerRect.bottom
    );
    for (let step = 0; step <= 200; step++) {
      const t = step / 200;
      const inv = 1 - t;
      const x = inv * inv * path!.from.x + 2 * inv * t * path!.control.x + t * t * path!.to.x;
      const y = inv * inv * path!.from.y + 2 * inv * t * path!.control.y + t * t * path!.to.y;
      expect(inNameBand(x, y)).toBe(false);
    }
  });

  it("keeps another pair's block at the quiet weight with no glow or flow", () => {
    usePreferencesStore.setState({ vfxQuality: "full" });
    const blocker = buildGameObject({ name: "Arrow Test Permanent", id: 20, controller: 2 });
    const attacker = buildGameObject({ name: "Arrow Test Permanent", id: 100, controller: 3 });
    const gameState = buildGameState({
      players: buildPlayers([0, 1, 2, 3]),
      seat_order: [0, 1, 2, 3],
      objects: buildObjectMap(blocker, attacker),
      derived: { blocker_assignment_pairs: [[20, 100]] },
    });
    useGameStore.setState({ gameState, waitingFor: gameState.waiting_for });

    for (const id of [20, 100]) {
      const anchor = document.createElement("div");
      anchor.dataset.objectId = String(id);
      document.body.append(anchor);
    }

    render(<BlockAssignmentLines />);
    act(() => {
      rafCallbacks.shift()?.(0);
    });

    const line = document.querySelector("[data-arrow-line]");
    expect(line).toHaveAttribute("stroke-width", "2");
    expect(line).toHaveAttribute("opacity", "1");
    expect(line?.getAttribute("style")).toBeNull();
    expect(document.querySelector("[data-arrow-flow]")).toBeNull();
  });
});
