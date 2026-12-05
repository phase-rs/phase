import { readFileSync } from "node:fs";
import { join } from "node:path";

import { describe, expect, it } from "vitest";

import type { WaitingFor } from "../../adapter/types.ts";
import {
  repoRoot,
  rustEnumVariants,
} from "../../adapter/__tests__/rustEnumVariants.ts";
import {
  buildGameState,
  buildPlayers,
  buildPriorityWaitingFor,
  buildStackEntry,
  waitingForFactory,
} from "../../test/factories/gameStateFactory.ts";
import {
  DECISION_BY_VARIANT,
  OWN_PRIORITY_PAUSE_MS,
  PRIORITY_PAUSE_MS,
  autoPassKind,
  priorityPauseThreshold,
  priorityWaitSeat,
  publishedPriorityActors,
  seatAttentionTone,
  stateDisplayFor,
  turnMarkerFor,
  waitingActors,
} from "../stateDisplay.ts";

const PRIORITY_MINE = buildPriorityWaitingFor({ data: { player: 0 } });
const PRIORITY_THEIRS = buildPriorityWaitingFor({ data: { player: 1 } });

function display(
  waitingFor: WaitingFor | null,
  overrides: Partial<Parameters<typeof stateDisplayFor>[0]> = {},
) {
  return stateDisplayFor({
    gameState: buildGameState({ turn_number: 4, active_player: 0, stack: [] }),
    waitingFor,
    perspective: 0,
    canActLocal: waitingFor?.type === "Priority" && waitingFor.data.player === 0,
    autoPass: null,
    spectating: false,
    ...overrides,
  });
}

const MULLIGAN_BOTH: WaitingFor = {
  type: "MulliganDecision",
  data: {
    pending: [
      { player: 1, mulligan_count: 0, phase: { type: "Declare" } },
      { player: 0, mulligan_count: 0, phase: { type: "Declare" } },
    ],
    free_first_mulligan: false,
  },
};

/** Three-player table where both remote seats still owe a mulligan decision. */
const MULLIGAN_REMOTE_PAIR: WaitingFor = {
  type: "MulliganDecision",
  data: {
    pending: [
      { player: 1, mulligan_count: 0, phase: { type: "Declare" } },
      { player: 2, mulligan_count: 0, phase: { type: "Declare" } },
    ],
    free_first_mulligan: false,
  },
};

describe("stateDisplay", () => {
  it("classifies every WaitingFor variant in both the TS union and Rust enum", () => {
    const source = readFileSync(
      join(repoRoot(), "crates/engine/src/types/game_state.rs"),
      "utf8",
    );
    expect(Object.keys(DECISION_BY_VARIANT).sort())
      .toEqual(rustEnumVariants(source, "WaitingFor").sort());
  });

  it("derives the actor for every documented exception", () => {
    expect(waitingActors(null)).toEqual([]);
    expect(waitingActors({ type: "GameOver", data: { winner: null } })).toEqual([]);
    expect(waitingActors(MULLIGAN_BOTH)).toEqual([1, 0]);
    expect(waitingActors({
      type: "OpeningHandBottomCards",
      data: {
        pending: [{ player: 1, count: 2 }, { player: 0, count: 1 }],
        reason: { type: "TinyLeadersMultiCommander" },
      },
    })).toEqual([1, 0]);
    expect(waitingActors({
      type: "ResolveAllConsent",
      data: { epoch: 3, representative: 1 },
    })).toEqual([1]);
    expect(waitingActors({
      type: "VoteChoice",
      data: { player: 0, actor: { type: "Delegated", data: 1 } },
    } as unknown as WaitingFor)).toEqual([1]);
    expect(waitingActors({
      type: "VoteChoice",
      data: { player: 0, actor: { type: "SubjectActs" } },
    } as unknown as WaitingFor)).toEqual([0]);
    expect(waitingActors({
      type: "AssistPayment",
      data: { caster: 0, chosen: 1 },
    } as unknown as WaitingFor)).toEqual([1]);
    expect(waitingActors({
      type: "LoopShortcut",
      data: { proposer: 1 },
    } as unknown as WaitingFor)).toEqual([1]);
    expect(waitingActors({
      type: "PrecastCopyShortcutOffer",
      data: { proposer: 1 },
    } as unknown as WaitingFor)).toEqual([1]);
    expect(waitingActors({
      type: "PhysicalContest",
      data: { contest: {}, source_id: 1 },
    } as unknown as WaitingFor)).toEqual([]);
    expect(waitingActors({
      type: "ResolveAllReady",
      data: { epoch: 3 },
    })).toEqual([]);
    expect(waitingActors(PRIORITY_MINE)).toEqual([0]);
  });

  it("keeps turn 0 before the first turn and hides the bead entirely", () => {
    const state = display(PRIORITY_MINE, {
      gameState: buildGameState({ turn_number: 0, active_player: 0, phase: "Untap" }),
    });
    expect(state.turn).toBe("beforeGame");
    expect(state.phase).toBe("Untap");
  });

  it("lights the local side emerald for local priority", () => {
    const state = display(PRIORITY_MINE);
    expect(state.act).toBe("me");
    expect(state.light).toEqual({ side: "bottom", tone: "emerald" });
    expect(state.status).toEqual({ kind: "priority", mine: true });
    expect(state.dock).toEqual({ kind: "priority", mine: true, stack: false });
  });

  it("lights the opponent side rose and keeps the dock inert", () => {
    const state = display(PRIORITY_THEIRS, { canActLocal: false });
    expect(state.act).toBe("them");
    expect(state.light).toEqual({ side: "top", tone: "rose" });
    expect(state.status).toEqual({ kind: "priority", mine: false });
    expect(state.dock).toEqual({ kind: "priority", mine: false, stack: false });
    expect(state.prioritySeat).toBe(1);
    expect(priorityWaitSeat(PRIORITY_THEIRS)).toBe(1);
  });

  it("keeps the underlying priority wait while an auto-pass recolours the light", () => {
    const state = display(PRIORITY_THEIRS, {
      canActLocal: false,
      autoPass: { type: "UntilTurnBoundary", until: "MyNextTurnStart" },
    });

    expect(state.status).toEqual({ kind: "autoPass", autoPass: "myNextTurn" });
    expect(state.light).toEqual({ side: "bottom", tone: "amber" });
    // The presentation changed, the wait did not: cancelling the auto-pass
    // must keep this pause running rather than restart it.
    expect(state.prioritySeat).toBe(1);
    expect(priorityWaitSeat(PRIORITY_THEIRS)).toBe(1);
  });

  it("has no priority wait for a real decision", () => {
    const decision = waitingForFactory.targetSelection({ player: 1 }).build();
    const state = display(decision, { canActLocal: false });
    expect(state.prioritySeat).toBeNull();
    expect(priorityWaitSeat(decision)).toBeNull();
  });

  it("adds Resolve All to the dock only when the stack is non-empty", () => {
    const state = display(PRIORITY_MINE, {
      gameState: buildGameState({
        turn_number: 4,
        active_player: 0,
        stack: [buildStackEntry({ id: 1 })],
      }),
    });
    expect(state.dock).toEqual({ kind: "priority", mine: true, stack: true });
  });

  it("treats a shared mulligan as both seats in amber", () => {
    const state = display(MULLIGAN_BOTH, { canActLocal: true });
    expect(state.act).toBe("both");
    expect(state.light).toEqual({ side: "both", tone: "amber" });
    expect(state.status).toEqual({ kind: "mulligan", mine: true });
    expect(state.dock).toEqual({ kind: "decision", decision: "mulligan", mine: true });
  });

  it("keeps a shared remote mulligan amber and pulses both waiting seats", () => {
    const state = display(MULLIGAN_REMOTE_PAIR, {
      canActLocal: false,
      gameState: buildGameState({
        turn_number: 4,
        active_player: 0,
        players: buildPlayers([0, 1, 2]),
      }),
    });

    expect(state.actors).toEqual([1, 2]);
    expect(state.act).toBe("both");
    expect(state.light).toEqual({ side: "both", tone: "amber" });
    expect(state.status).toEqual({ kind: "mulligan", mine: false });
    expect(seatAttentionTone(state, 0)).toBeNull();
    expect(seatAttentionTone(state, 1)).toBe("amber");
    expect(seatAttentionTone(state, 2)).toBe("amber");
  });

  it("reads a teammate's shared turn as the team's, in emerald", () => {
    const state = display(PRIORITY_THEIRS, {
      canActLocal: false,
      gameState: buildGameState({
        turn_number: 4,
        active_player: 1,
        players: buildPlayers([0, 1, 2, 3]),
        derived: { turn: { owner: { type: "Team", data: [0, 1] } } },
      }),
    });

    expect(state.turn).toBe("mine");
    expect(state.turnTone).toBe("emerald");
    expect(state.turnIsTeammate).toBe(true);
    expect(state.turnSeats).toEqual([0, 1]);
    expect(state.turnOwner).toEqual({ type: "Team", data: [0, 1] });

    // Turn mark style 1 lights EVERY seat of the shared turn; the team's own
    // seats read "yours", a seat outside it is not lit at all.
    expect(turnMarkerFor(state, 0, 0)).toEqual({ active: true, tag: "yours" });
    expect(turnMarkerFor(state, 0, 1)).toEqual({ active: true, tag: "yours" });
    expect(turnMarkerFor(state, 0, 2)).toEqual({ active: false, tag: null });
  });

  it("tags an individual opponent's active seat theirs and leaves every other board unlit", () => {
    const state = display(PRIORITY_THEIRS, {
      canActLocal: false,
      gameState: buildGameState({
        turn_number: 4,
        active_player: 2,
        players: buildPlayers([0, 1, 2, 3]),
        derived: { turn: { owner: { type: "Individual", data: 2 } } },
      }),
    });

    expect(turnMarkerFor(state, 0, 2)).toEqual({ active: true, tag: "theirs" });
    expect(turnMarkerFor(state, 0, 0)).toEqual({ active: false, tag: null });
    expect(turnMarkerFor(state, 0, 1)).toEqual({ active: false, tag: null });
  });

  it("keeps the lit board but drops the tag while spectating", () => {
    const state = display(PRIORITY_MINE, { spectating: true });

    expect(turnMarkerFor(state, 0, 0)).toEqual({ active: true, tag: null });
  });

  it("keeps an individual opponent's turn theirs, naming only its seat", () => {
    const state = display(PRIORITY_THEIRS, {
      canActLocal: false,
      gameState: buildGameState({
        turn_number: 4,
        active_player: 2,
        players: buildPlayers([0, 1, 2, 3]),
        derived: { turn: { owner: { type: "Individual", data: 2 } } },
      }),
    });

    expect(state.turn).toBe("theirs");
    expect(state.turnTone).toBe("rose");
    expect(state.turnIsTeammate).toBe(false);
    expect(state.turnSeats).toEqual([2]);
    expect(state.turnPlayer).toBe(2);
  });

  it("lights no seat before the opening chooser names the starting team", () => {
    const state = display(PRIORITY_MINE, {
      gameState: buildGameState({ turn_number: 0, active_player: 0, players: buildPlayers([0, 1, 2, 3]) }),
    });
    expect(state.turn).toBe("beforeGame");
    expect(state.turnPlayer).toBeNull();
    expect(state.turnSeats).toEqual([]);
    expect(turnMarkerFor(state, 0, 0)).toEqual({ active: false, tag: null });
  });

  it("falls back to active_player when the wire carries no turn owner", () => {
    const state = display(PRIORITY_MINE);
    expect(state.turn).toBe("mine");
    expect(state.turnOwner).toBeNull();
    expect(state.turnSeats).toEqual([0]);
    expect(state.turnIsTeammate).toBe(false);
  });

  it("publishes a neutral no-owner turn when the engine says the active player left", () => {
    // CR 800.4j: the turn continues without an active player. The present
    // view with `owner: null` must not fall back to the (now departed) seat.
    const state = display(PRIORITY_MINE, {
      gameState: buildGameState({
        turn_number: 4,
        active_player: 0,
        players: buildPlayers([0, 1, 2, 3]),
        derived: { turn: { owner: null } },
      }),
    });

    expect(state.turn).toBe("none");
    expect(state.turnTone).toBe("neutral");
    expect(state.turnPlayer).toBeNull();
    expect(state.turnOwner).toBeNull();
    expect(state.turnSeats).toEqual([]);
    expect(state.turnIsTeammate).toBe(false);
  });

  it("reads every legitimately unpassed owner from the engine's priority bindings", () => {
    const bindings = buildGameState({
      turn_number: 4,
      active_player: 0,
      players: buildPlayers([0, 1, 2, 3]),
      derived: {
        priority_decision_bindings: [
          { semantic_owner: 0, authorized_actor: 0 },
          { semantic_owner: 1, authorized_actor: 1 },
        ],
      },
    });

    expect(publishedPriorityActors(bindings, PRIORITY_MINE)).toEqual([0, 1]);
    // Non-priority windows and an omitted list keep the prompt's own actor.
    expect(publishedPriorityActors(bindings, MULLIGAN_BOTH)).toEqual([]);
    expect(publishedPriorityActors(buildGameState(), PRIORITY_MINE)).toEqual([]);

    const shared = display(PRIORITY_MINE, {
      canActLocal: true,
      gameState: bindings,
    });
    expect(shared.actors).toEqual([0, 1]);
    expect(shared.act).toBe("both");
    expect(shared.light).toEqual({ side: "both", tone: "amber" });
    expect(shared.status).toEqual({ kind: "priority", mine: true });
    expect(shared.dock).toEqual({ kind: "priority", mine: true, stack: false });
    expect(seatAttentionTone(shared, 0)).toBe("amber");
    expect(seatAttentionTone(shared, 1)).toBe("amber");
  });

  it("routes a shared team's parked window to the teammate still owing it", () => {
    // CR 805.5a: after the representative passes, the engine publishes only
    // the unpassed teammate. The teammate's own client must own the light and
    // the dock even though `waiting_for` still names seat 0; the engine's
    // published authorization (canActLocal true) is what gives it the controls.
    const state = stateDisplayFor({
      gameState: buildGameState({
        turn_number: 4,
        active_player: 0,
        players: buildPlayers([0, 1, 2, 3]),
        derived: {
          priority_decision_bindings: [{ semantic_owner: 1, authorized_actor: 1 }],
        },
      }),
      waitingFor: PRIORITY_MINE,
      perspective: 1,
      canActLocal: true,
      autoPass: null,
      spectating: false,
    });

    expect(state.actors).toEqual([1]);
    expect(state.act).toBe("me");
    expect(state.light).toEqual({ side: "bottom", tone: "emerald" });
    expect(state.status).toEqual({ kind: "priority", mine: true });
    expect(state.dock).toEqual({ kind: "priority", mine: true, stack: false });
    expect(seatAttentionTone(state, 1)).toBe("emerald");
    expect(seatAttentionTone(state, 0)).toBeNull();

    // The representative's own client sees the owed decision on the teammate.
    const representative = display(PRIORITY_MINE, {
      canActLocal: false,
      gameState: buildGameState({
        turn_number: 4,
        active_player: 0,
        players: buildPlayers([0, 1, 2, 3]),
        derived: {
          priority_decision_bindings: [{ semantic_owner: 1, authorized_actor: 1 }],
        },
      }),
    });
    expect(representative.actors).toEqual([1]);
    expect(representative.act).toBe("them");
    expect(representative.status).toEqual({ kind: "priority", mine: false });
    expect(representative.dock).toEqual({ kind: "priority", mine: false, stack: false });
    expect(seatAttentionTone(representative, 1)).toBe("rose");
    expect(seatAttentionTone(representative, 0)).toBeNull();

    // In the running client the representative may still submit: the dock keeps
    // its controls while the narration names the teammate.
    const authorized = display(PRIORITY_MINE, {
      canActLocal: true,
      gameState: buildGameState({
        turn_number: 4,
        active_player: 0,
        players: buildPlayers([0, 1, 2, 3]),
        derived: {
          priority_decision_bindings: [{ semantic_owner: 1, authorized_actor: 1 }],
        },
      }),
    });
    expect(authorized.actors).toEqual([1]);
    expect(authorized.status).toEqual({ kind: "priority", mine: false });
    expect(authorized.dock).toEqual({ kind: "priority", mine: true, stack: false });
  });

  it("turns the local light amber while an auto-pass session is armed", () => {
    const state = display(PRIORITY_THEIRS, {
      canActLocal: false,
      autoPass: { type: "UntilTurnBoundary", until: "EndOfCurrentTurn" },
    });
    expect(state.act).toBe("auto");
    expect(state.light).toEqual({ side: "bottom", tone: "amber" });
    expect(state.status).toEqual({ kind: "autoPass", autoPass: "turnBoundary" });
    expect(state.dock).toEqual({ kind: "autoPass", autoPass: "turnBoundary" });
  });

  it("keeps combat on the combat tone and offers Stop passing as the secondary", () => {
    const attackers: WaitingFor = {
      type: "DeclareAttackers",
      data: { player: 0, valid_attacker_ids: [] },
    };
    const state = display(attackers, {
      canActLocal: true,
      autoPass: { type: "UntilTurnBoundary", until: "EndOfCurrentTurn" },
    });
    expect(state.act).toBe("me");
    expect(state.light.tone).toBe("emerald");
    expect(state.status.kind).toBe("decision");
    expect(state.dock).toEqual({ kind: "attackers", mine: true });
    expect(state.autoPass).toBe("turnBoundary");
  });

  it("classifies auto-pass modes, ignoring the AI recheck policy", () => {
    expect(autoPassKind(null)).toBe("none");
    expect(autoPassKind({ type: "UntilTurnBoundary", until: "EndOfCurrentTurn" })).toBe("turnBoundary");
    expect(autoPassKind({ type: "UntilTurnBoundary", until: "MyNextTurnStart" })).toBe("myNextTurn");
    expect(autoPassKind({ type: "UntilStackEmpty", initial_stack_len: 1 })).toBe("stackResolving");
    expect(autoPassKind({
      type: "UntilStackEmpty",
      initial_stack_len: 1,
      policy: "RecheckNoMeaningfulPriorityAction",
    })).toBe("none");
  });

  it("puts a spectator on the acting seat's side in rose, with no local dock", () => {
    const top = display(PRIORITY_THEIRS, { spectating: true, canActLocal: false });
    expect(top.act).toBe("them");
    expect(top.light).toEqual({ side: "top", tone: "rose" });
    expect(top.dock).toEqual({ kind: "none" });

    const bottom = display(PRIORITY_MINE, { spectating: true, canActLocal: false });
    expect(bottom.act).toBe("me");
    expect(bottom.light).toEqual({ side: "bottom", tone: "rose" });
    expect(bottom.status).toEqual({ kind: "priority", mine: false });
  });

  it("shows Resolve All consent and Physical Contest without inventing a dock submit", () => {
    const consent = display({
      type: "ResolveAllConsent",
      data: { epoch: 2, representative: 0 },
    }, { canActLocal: false });
    expect(consent.status).toEqual({ kind: "resolveAllConsent", mine: true });
    // No answer was issued to this client, so the dock stays off.
    expect(consent.dock).toEqual({ kind: "resolveAllConsent", mine: false });

    const contest = display({
      type: "PhysicalContest",
      data: { contest: {}, source_id: 1 },
    } as unknown as WaitingFor, { canActLocal: false });
    expect(contest.act).toBe("both");
    expect(contest.light).toEqual({ side: "both", tone: "amber" });
    expect(contest.status).toEqual({ kind: "contest" });
    expect(contest.dock).toEqual({ kind: "none" });
  });

  it("pulses only the plate whose seat must act", () => {
    const both = display(MULLIGAN_BOTH, { canActLocal: false });
    expect(seatAttentionTone(both, 0)).toBe("amber");
    expect(seatAttentionTone(both, 1)).toBe("amber");
    expect(seatAttentionTone(display(PRIORITY_MINE), 0)).toBe("emerald");
    expect(seatAttentionTone(display(PRIORITY_MINE), 1)).toBeNull();
  });

  it("keeps the auto-pass pulse on the bottom plate, not the opponent holding priority", () => {
    const state = display(PRIORITY_THEIRS, {
      canActLocal: false,
      autoPass: { type: "UntilTurnBoundary", until: "EndOfCurrentTurn" },
    });

    expect(state.act).toBe("auto");
    expect(seatAttentionTone(state, 0)).toBe("amber");
    expect(seatAttentionTone(state, 1)).toBeNull();
  });

  it("shows a forced local decision instead of the amber auto-pass dock", () => {
    const discard: WaitingFor = {
      type: "DiscardChoice",
      data: { player: 0, count: 1, cards: [], source_id: 1, effect_kind: "Discard" },
    };
    const state = display(discard, {
      canActLocal: true,
      autoPass: { type: "UntilTurnBoundary", until: "EndOfCurrentTurn" },
    });

    expect(state.act).toBe("me");
    expect(state.light).toEqual({ side: "bottom", tone: "emerald" });
    expect(state.status).toEqual({ kind: "decision", decision: "discard", mine: true });
    expect(state.dock).toEqual({ kind: "decision", decision: "discard", mine: true });
    // The session is still armed, so the stop control remains available.
    expect(state.autoPass).toBe("turnBoundary");
  });

  it("resolves turn control against the rendered perspective, not the real seat", () => {
    const state = stateDisplayFor({
      gameState: buildGameState({
        turn_number: 4,
        active_player: 1,
        turn_decision_controller: 0,
        stack: [],
      }),
      waitingFor: PRIORITY_THEIRS,
      perspective: 1,
      canActLocal: true,
      autoPass: null,
      spectating: false,
    });

    expect(state.perspective).toBe(1);
    expect(state.act).toBe("me");
    expect(seatAttentionTone(state, 1)).toBe("emerald");
    expect(seatAttentionTone(state, 0)).toBeNull();
  });

  it("gives a Physical Contest's shared light to every rendered area without an actor", () => {
    const contest = display({
      type: "PhysicalContest",
      data: { contest: {}, source_id: 1 },
    } as unknown as WaitingFor, { canActLocal: false });

    expect(contest.actors).toEqual([]);
    expect(contest.act).toBe("both");
    expect(seatAttentionTone(contest, 0)).toBe("amber");
    expect(seatAttentionTone(contest, 1)).toBe("amber");
  });
});

describe("priorityPauseThreshold", () => {
  it("gives the bottom actor 800ms and an opponent 2000ms", () => {
    expect(priorityPauseThreshold(display(PRIORITY_MINE))).toBe(OWN_PRIORITY_PAUSE_MS);
    expect(
      priorityPauseThreshold(display(PRIORITY_THEIRS, { canActLocal: false })),
    ).toBe(PRIORITY_PAUSE_MS);
  });

  it("waits 2000ms for an auto-pass however the presentation is coloured", () => {
    const armed = display(PRIORITY_THEIRS, {
      canActLocal: false,
      autoPass: { type: "UntilTurnBoundary", until: "MyNextTurnStart" },
    });
    expect(armed.status).toEqual({ kind: "autoPass", autoPass: "myNextTurn" });
    expect(priorityPauseThreshold(armed)).toBe(PRIORITY_PAUSE_MS);
  });

  it("has no pause for a real decision", () => {
    expect(
      priorityPauseThreshold(
        display(waitingForFactory.targetSelection({ player: 1 }).build(), {
          canActLocal: false,
        }),
      ),
    ).toBeNull();
    expect(priorityPauseThreshold(display(MULLIGAN_BOTH))).toBeNull();
  });

  it("uses the actor's short pause on a shared ordinary window", () => {
    const gameState = buildGameState({
      turn_number: 4,
      active_player: 0,
      players: buildPlayers([0, 1, 2, 3]),
      derived: {
        priority_decision_bindings: [
          { semantic_owner: 0, authorized_actor: 0 },
          { semantic_owner: 1, authorized_actor: 1 },
        ],
      },
    });
    const shared = display(PRIORITY_MINE, { gameState });
    expect(shared.act).toBe("both");
    expect(priorityPauseThreshold(shared)).toBe(OWN_PRIORITY_PAUSE_MS);

    const bystander = stateDisplayFor({
      gameState,
      waitingFor: PRIORITY_MINE,
      perspective: 2,
      canActLocal: false,
      autoPass: null,
      spectating: false,
    });
    expect(priorityPauseThreshold(bystander)).toBe(PRIORITY_PAUSE_MS);
  });

  it("tags every seat of the owning team yours for each member, the representative included", () => {
    // The representative (active_player 0) is the viewer: the other team seats
    // are still "yours". Five seats, so the team is not the whole table.
    const owned = (perspective: number) => display(PRIORITY_MINE, {
      perspective,
      canActLocal: false,
      gameState: buildGameState({
        turn_number: 4,
        active_player: 0,
        players: buildPlayers([0, 1, 2, 3, 4]),
        derived: { turn: { owner: { type: "Team", data: [0, 1, 2] } } },
      }),
    });
    for (const viewer of [0, 1, 2]) {
      const state = owned(viewer);
      for (const seat of [0, 1, 2]) {
        expect(turnMarkerFor(state, viewer, seat)).toEqual({ active: true, tag: "yours" });
      }
      for (const seat of [3, 4]) {
        expect(turnMarkerFor(state, viewer, seat)).toEqual({ active: false, tag: null });
      }
    }
    // A viewer outside the team sees every owning seat as theirs.
    const outsider = owned(3);
    for (const seat of [0, 1, 2]) {
      expect(turnMarkerFor(outsider, 3, seat)).toEqual({ active: true, tag: "theirs" });
    }
  });

  it("gives the dock to the seat that may submit, not to every semantic owner", () => {
    // Seats 0 and 1 both owe the window; the engine authorizes seat 2 for both.
    const gameState = buildGameState({
      turn_number: 4,
      active_player: 0,
      players: buildPlayers([0, 1, 2, 3]),
      derived: {
        priority_decision_bindings: [
          { semantic_owner: 0, authorized_actor: 2 },
          { semantic_owner: 1, authorized_actor: 2 },
        ],
      },
    });
    const viewed = (perspective: number, canActLocal: boolean) => display(PRIORITY_MINE, {
      perspective,
      canActLocal,
      gameState,
    });

    const owner = viewed(1, false);
    expect(owner.status).toEqual({ kind: "priority", mine: true });
    expect(owner.dock).toEqual({ kind: "priority", mine: false, stack: false });

    const submitter = viewed(2, true);
    expect(submitter.status).toEqual({ kind: "priority", mine: false });
    expect(submitter.dock).toEqual({ kind: "priority", mine: true, stack: false });
  });

  it("keeps the Resolve All consent dock off a seat the engine issued no answer to", () => {
    const consent: WaitingFor = { type: "ResolveAllConsent", data: { epoch: 2, representative: 0 } };
    const unissued = display(consent, { canActLocal: false });
    expect(unissued.status).toEqual({ kind: "resolveAllConsent", mine: true });
    expect(unissued.dock).toEqual({ kind: "resolveAllConsent", mine: false });
    expect(display(consent, { canActLocal: true }).dock)
      .toEqual({ kind: "resolveAllConsent", mine: true });
  });
});
