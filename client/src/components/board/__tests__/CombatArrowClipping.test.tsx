import { act, cleanup, render } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import type { AttackTarget } from "../../../adapter/types.ts";
import { useGameStore } from "../../../stores/gameStore.ts";
import { usePreferencesStore } from "../../../stores/preferencesStore.ts";
import { useUiStore } from "../../../stores/uiStore.ts";
import { gameObjectFactory } from "../../../test/factories/gameObjectFactory.ts";
import { gameStateFactory } from "../../../test/factories/gameStateFactory.ts";
import { AttackTargetLines } from "../AttackTargetLines.tsx";
import { BlockAssignmentLines } from "../BlockAssignmentLines.tsx";
import { ARROW_CONCERNING_WIDTH, ARROW_ENDPOINT_GAP, ARROW_HEAD_TIP_PROJECTION } from "../../targeting/arrowVisuals.ts";

// Mount each independently wired production reader. Only browser layout and
// RAF delivery are controlled; visibleRect, hooks, stores and SVGs are real.
describe.each(["blocker pair", "attacker HUD", "blocker HUD"] as const)("%s clipping", (reader) => {
  let host: HTMLDivElement;
  let callbacks: Map<number, FrameRequestCallback>;
  let nextFrame: number;

  beforeEach(() => {
    host = document.createElement("div");
    document.body.append(host);
    callbacks = new Map();
    nextFrame = 0;
    vi.spyOn(window, "requestAnimationFrame").mockImplementation((callback) => {
      const id = ++nextFrame;
      callbacks.set(id, callback);
      return id;
    });
    vi.spyOn(window, "cancelAnimationFrame").mockImplementation((id) => { callbacks.delete(id); });
    usePreferencesStore.setState({ multiplayerBoardLayout: "focused", vfxQuality: "minimal" });
    useUiStore.setState({ focusedOpponent: 1, blockerAssignments: new Map(), combatMode: null });
    useGameStore.setState({ gameMode: "local" });
  });

  afterEach(() => {
    cleanup();
    host.remove();
    useGameStore.setState({ gameState: null, waitingFor: null });
    useUiStore.setState({ blockerAssignments: new Map(), combatMode: null });
    vi.restoreAllMocks();
  });

  function settlePolling() {
    // A real frame runs only the callbacks queued before that frame. Drain to
    // zero, not an arbitrary delay: the next scroll must restart idle polling.
    for (let frame = 0; callbacks.size > 0 && frame < 30; frame++) {
      const batch = [...callbacks.entries()];
      act(() => {
        for (const [id, callback] of batch) {
          if (!callbacks.delete(id)) continue;
          callback(frame * 16);
        }
      });
    }
    expect(callbacks.size).toBe(0);
  }

  it("clips partial and hidden endpoints and restarts after non-bubbling scrolls at rest", () => {
    // Grizzly Bears: 2/2, no Oracle abilities. Invasion of Kamigawa is a
    // Siege with defense 4. No invented creature abilities or synthetic names.
    const bear = gameObjectFactory.creature(2, 2).named("Grizzly Bears").onBattlefield();
    const attacker = bear.ownedBy(reader === "attacker HUD" ? 2 : 1).withId(100).tapped().build();
    const blocker = bear.ownedBy(reader === "blocker pair" ? 0 : 2).withId(20).build();
    const battle = gameObjectFactory.named("Invasion of Kamigawa").onBattlefield().ownedBy(1).withId(131)
      .withCost(["Blue"], 3).colored("Blue")
      .params({
        card_types: { core_types: ["Battle"], subtypes: ["Siege"] }, counters: { Defense: 4 },
        chosen_attributes: [{ type: "Player", value: 0 }],
      }).build();
    const attackTarget: AttackTarget = reader === "attacker HUD"
      ? { type: "Battle", data: 131 }
      : { type: "Player", data: reader === "blocker HUD" ? 2 : 0 };
    const gameState = gameStateFactory.withPlayers(0, 1, 2, 3).withObjects(attacker, blocker, battle)
      .activePlayer(reader === "attacker HUD" ? 2 : 1).priority(0).inPhase("DeclareBlockers").params({
        combat: {
          attackers: [{
            object_id: 100,
            defending_player: reader === "attacker HUD" ? 0 : reader === "blocker HUD" ? 2 : 0,
            attack_target: attackTarget,
          }],
          blocker_assignments: reader === "attacker HUD" ? {} : { 100: [20] },
          blocker_to_attacker: reader === "attacker HUD" ? {} : { 20: [100] },
          blockers_declared_by: [], pending_blocker_declaration_events: [], damage_assignments: {},
          first_strike_done: false, damage_step_index: null, pending_damage: [], regular_damage_done: false,
        },
        derived: {
          blocker_assignment_pairs: reader === "attacker HUD" ? [] : [[20, 100]],
          attack_targets: { 100: attackTarget },
        },
      }).build();
    act(() => { useGameStore.setState({ gameState, waitingFor: gameState.waiting_for }); });

    const scrollport = document.createElement("div");
    scrollport.setAttribute(reader === "attacker HUD" ? "data-opponent-rows-scroller" : "data-card-swing-clip", "");
    host.append(scrollport);
    vi.spyOn(scrollport, "getBoundingClientRect").mockReturnValue(new DOMRect(0, 100, 300, 100));
    let scrollOffset = 0;
    const target = document.createElement("div");
    target.dataset.objectId = reader === "attacker HUD" ? "131" : "100";
    scrollport.append(target);
    vi.spyOn(target, "getBoundingClientRect").mockImplementation(() => new DOMRect(200, 180 - scrollOffset, 40, 80));
    const source = document.createElement("div");
    if (reader === "blocker pair") {
      source.dataset.objectId = "20";
      scrollport.append(source);
      vi.spyOn(source, "getBoundingClientRect").mockImplementation(() => new DOMRect(20, 60 - scrollOffset, 40, 80));
    } else {
      // Seat 2 is NOT the focused opponent; its permanent has no DOM anchor.
      // Only its HUD can produce an arrow, so the on-screen branch cannot pass.
      source.dataset.playerHud = "2";
      host.append(source);
      vi.spyOn(source, "getBoundingClientRect").mockReturnValue(new DOMRect(20, 20, 40, 40));
      expect(document.querySelector(`[data-object-id="${reader === "attacker HUD" ? 100 : 20}"]`)).toBeNull();
    }
    // Premise: target's raw center is 220, outside the 100..200 scrollport;
    // only 180..200 is painted. A raw-rectangle reader must fail below.
    expect(target.getBoundingClientRect().bottom).toBe(260);
    expect(target.closest("[data-opponent-rows-scroller], [data-card-swing-clip]")).toBe(scrollport);

    render(reader === "attacker HUD"
      ? <AttackTargetLines />
      : <BlockAssignmentLines />);
    settlePolling();
    const marker = reader === "attacker HUD" ? "attack-arrow-head" : "block-arrow-head";
    const paths = document.querySelectorAll(`path[marker-end="url(#${marker})"]`);
    expect(paths).toHaveLength(1); // Only the foreground carries the arrowhead.
    const endpoint = () => {
      const path = document.querySelector(`[data-arrow-line]`);
      const values = path?.getAttribute("d")?.match(/-?\d+(?:\.\d+)?/g)?.map(Number);
      expect(values).toHaveLength(6);
      return { fromX: values![0], fromY: values![1], toX: values![4], toY: values![5] };
    };
    expect(endpoint().fromY).toBeGreaterThan(reader === "blocker pair" ? 100 : 40);
    expect(endpoint().toY).toBeGreaterThanOrEqual(170);
    expect(endpoint().toY).toBeLessThan(200);

    // No store/prop/resize update: only a captured, non-bubbling inner scroll.
    // Both readers have stopped scheduling frames before each scroll.
    scrollOffset = 120;
    act(() => { scrollport.dispatchEvent(new Event("scroll", { bubbles: false })); });
    settlePolling();
    // The visible part of the target is y 100-140. A block arrow lands a gap above its
    // visible top edge, at its centre; the path ends up to one head projection before that.
    expect(endpoint().toY).toBeGreaterThan(100 - ARROW_ENDPOINT_GAP - ARROW_HEAD_TIP_PROJECTION * ARROW_CONCERNING_WIDTH);
    expect(endpoint().toY).toBeLessThan(140);

    scrollOffset = 260;
    expect(target.getBoundingClientRect().bottom).toBeLessThan(100); // Wholly hidden above the viewport.
    act(() => { scrollport.dispatchEvent(new Event("scroll", { bubbles: false })); });
    settlePolling();
    expect(endpoint().toY).toBeGreaterThanOrEqual(90);
    // The visible tip lands a gap inside the clipped edge, as on a visible card's
    // edge; the path ends up to one head projection short of it.
    expect(endpoint().toY).toBeLessThanOrEqual(100 + ARROW_ENDPOINT_GAP + ARROW_HEAD_TIP_PROJECTION * ARROW_CONCERNING_WIDTH);
  });
});
