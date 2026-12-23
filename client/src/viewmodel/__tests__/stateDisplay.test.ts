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
import { passWindowEnvelopes } from "../../test/factories/passTurnEnvelopes";
import {
  DECISION_BY_VARIANT,
  OWN_PRIORITY_PAUSE_MS,
  PRIORITY_PAUSE_MS,
  autoPassKind,
  decisionFor,
  priorityPauseThreshold,
  priorityWaitSeat,
  publishedPriorityActors,
  seatTurnTone,
  stateDisplayFor,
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

const WAITING_TEAMMATE: WaitingFor = { type: "Priority", data: { player: 2 } };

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

  it("classifies the entry-blocking attacker choice as a target pick", () => {
    expect(decisionFor({
      type: "EntryBlockingAttackerChoice",
      data: { player: 0, object_id: 42, valid_attackers: [10, 11] },
    })).toBe("targets");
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

  it("lights the local side emerald for local priority", () => {
    const state = display(PRIORITY_MINE);
    expect(state.act).toBe("me");
    expect(state.light).toEqual({ side: "bottom", tone: "emerald" });
    expect(state.mine).toBe(true);
  });

  it("lights the opponent side rose and the underlying wait on that seat", () => {
    const state = display(PRIORITY_THEIRS, { canActLocal: false });
    expect(state.act).toBe("them");
    expect(state.light).toEqual({ side: "top", tone: "rose" });
    expect(state.mine).toBe(false);
    expect(state.prioritySeat).toBe(1);
    expect(priorityWaitSeat(PRIORITY_THEIRS)).toBe(1);
  });

  it("lights a named seat the engine gave no submission to as waited on, not as the local actor", () => {
    // CR 723.5: under Mindslaver the controlled seat is named by the prompt and
    // the controller submits. The named seat sees its table waiting on someone
    // else (rose, top); only the client that may submit reads emerald.
    const controlled = display(PRIORITY_MINE, { canActLocal: false });
    expect(controlled.mine).toBe(false);
    expect(controlled.act).toBe("them");
    expect(controlled.light).toEqual({ side: "top", tone: "rose" });
    // The pause the controlled seat waits is the long one, not its own 800 ms.
    expect(priorityPauseThreshold(controlled)).toBe(PRIORITY_PAUSE_MS);

    const controller = display(PRIORITY_MINE, { canActLocal: true });
    expect(controller.mine).toBe(true);
    expect(controller.light).toEqual({ side: "bottom", tone: "emerald" });
    expect(priorityPauseThreshold(controller)).toBe(OWN_PRIORITY_PAUSE_MS);
  });

  it("keeps the underlying priority wait while an auto-pass recolours the light", () => {
    const state = display(PRIORITY_THEIRS, {
      canActLocal: false,
      autoPass: { type: "UntilTurnBoundary", until: "MyNextTurnStart" },
    });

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

  it("lights the opening-hand prompts for the one local seat still pending, whatever canActLocal says", () => {
    // `waitingPlayer` names no seat for these prompts, so the real
    // `useCanActForWaitingState` is false for them; the engine's `pending`
    // roster is the answer.
    const only = (type: "MulliganDecision" | "OpeningHandBottomCards"): WaitingFor => (type === "MulliganDecision"
      ? { type, data: { pending: [{ player: 0, mulligan_count: 0, phase: { type: "Declare" } }], free_first_mulligan: false } }
      : { type, data: { pending: [{ player: 0, count: 1 }], reason: { type: "TinyLeadersMultiCommander" } } }) as WaitingFor;
    for (const type of ["MulliganDecision", "OpeningHandBottomCards"] as const) {
      const state = display(only(type), { canActLocal: false });
      expect(state.mine).toBe(true);
      expect(state.act).toBe("me");
      expect(state.light).toEqual({ side: "bottom", tone: "emerald" });
      // A seat that is not on the roster is only waiting.
      expect(display(only(type), { perspective: 1, canActLocal: false }).act).toBe("them");
    }
  });

  it("treats a shared mulligan as both seats in amber", () => {
    const state = display(MULLIGAN_BOTH, { canActLocal: true });
    expect(state.act).toBe("both");
    expect(state.light).toEqual({ side: "both", tone: "amber" });
    expect(state.mine).toBe(true);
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
    expect(state.mine).toBe(false);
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
    expect(shared.mine).toBe(true);
  });

  it("routes a shared team's parked window to the teammate still owing it", () => {
    // CR 805.5a: after the representative passes, the engine publishes only
    // the unpassed teammate. The teammate's own client must own the light and
    // the light even though `waiting_for` still names seat 0; the engine's
    // published authorization (canActLocal true) is what makes it the actor.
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
    expect(state.mine).toBe(true);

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
    expect(representative.mine).toBe(false);

    // In the running client the representative may still submit while the
    // narration names the teammate.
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
    expect(authorized.mine).toBe(false);
  });

  it("keeps the waiting teammate as the actor after the representative passes (CR 805.5a)", () => {
    // The production snapshot after the representative's pass: the prompt names
    // the teammate, the engine publishes no singleton binding (the owner is the
    // holder) and no unique submitter (both teammates may submit), yet the
    // representative's client still holds `canSubmit`.
    const rotated = WAITING_TEAMMATE;
    const gameState = buildGameState({
      turn_number: 4,
      active_player: 0,
      players: buildPlayers([0, 1, 2, 3]),
      derived: {},
    });
    const representative = display(rotated, { canActLocal: true, perspective: 0, gameState });
    expect(representative.actors).toEqual([2]);
    expect(representative.mine).toBe(false);
    expect(representative.act).toBe("them");
    expect(representative.light).toEqual({ side: "top", tone: "rose" });

    const teammate = display(rotated, { canActLocal: true, perspective: 2, gameState });
    expect(teammate.actors).toEqual([2]);
    expect(teammate.mine).toBe(true);
    expect(teammate.light).toEqual({ side: "bottom", tone: "emerald" });
  });

  it("lights the pending owner, not the controller's rendered seat, on a controlled team turn (CR 805.8)", () => {
    // Four-player Two-Headed Giant: P2 controls the P0/P1 team (Mindslaver) and
    // has passed for both controlled seats and for self. The engine names P3 as
    // the pending owner, publishes no singleton binding, and authorizes both P2
    // and P3, so it publishes no unique submitter. The turn-control latch still
    // names P2.
    const gameState = buildGameState({
      turn_number: 4,
      active_player: 0,
      turn_decision_controller: 2,
      players: buildPlayers([0, 1, 2, 3]),
      derived: {},
    });
    const rotated: WaitingFor = { type: "Priority", data: { player: 3 } };

    // P2's client renders P0's seat (the controlled player) at the bottom and may still submit.
    const controller = display(rotated, { gameState, perspective: 0, canActLocal: true });
    expect(controller.actors).toEqual([3]);
    expect(controller.mine).toBe(false);
    expect(controller.act).toBe("them");
    expect(controller.light).toEqual({ side: "top", tone: "rose" });

    // P3's own client.
    const owner = display(rotated, { gameState, perspective: 3, canActLocal: true });
    expect(owner.actors).toEqual([3]);
    expect(owner.mine).toBe(true);
    expect(owner.light).toEqual({ side: "bottom", tone: "emerald" });
  });

  it("turns the local light amber while an auto-pass session is armed", () => {
    const state = display(PRIORITY_THEIRS, {
      canActLocal: false,
      autoPass: { type: "UntilTurnBoundary", until: "EndOfCurrentTurn" },
    });
    expect(state.act).toBe("auto");
    expect(state.light).toEqual({ side: "bottom", tone: "amber" });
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

  it("puts a spectator on the acting seat's side in rose", () => {
    const top = display(PRIORITY_THEIRS, { spectating: true, canActLocal: false });
    expect(top.act).toBe("them");
    expect(top.light).toEqual({ side: "top", tone: "rose" });

    const bottom = display(PRIORITY_MINE, { spectating: true, canActLocal: false });
    expect(bottom.act).toBe("me");
    expect(bottom.light).toEqual({ side: "bottom", tone: "rose" });
    expect(bottom.mine).toBe(false);
  });

  it("lights Resolve All consent only for the seat the engine issued an answer to, and a Physical Contest for both", () => {
    const consent = display({
      type: "ResolveAllConsent",
      data: { epoch: 2, representative: 0 },
    }, { canActLocal: false });
    // The representative is named, but no answer was issued to this client.
    expect(consent.mine).toBe(false);
    expect(consent.light).toEqual({ side: "top", tone: "rose" });

    const contest = display({
      type: "PhysicalContest",
      data: { contest: {}, source_id: 1 },
    } as unknown as WaitingFor, { canActLocal: false });
    expect(contest.act).toBe("both");
    expect(contest.light).toEqual({ side: "both", tone: "amber" });
  });

  it("shows a forced local decision instead of the amber auto-pass light", () => {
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
    // The session is still armed, so the stop control remains available.
    expect(state.autoPass).toBe("turnBoundary");
  });

  it("resolves turn control against the rendered perspective, not the real seat", () => {
    const state = stateDisplayFor({
      gameState: buildGameState({
        turn_number: 4,
        active_player: 1,
        turn_decision_controller: 0,
        derived: { unique_authorized_submitter: 0 },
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
  });

  it("gives a Physical Contest's shared light to every rendered area without an actor", () => {
    const contest = display({
      type: "PhysicalContest",
      data: { contest: {}, source_id: 1 },
    } as unknown as WaitingFor, { canActLocal: false });

    expect(contest.actors).toEqual([]);
    expect(contest.act).toBe("both");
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

});

describe("stateDisplay turn model (CR 805.4a, CR 800.4j, CR 103.8)", () => {
  const players4 = buildPlayers([0, 1, 2, 3]);

  function turnDisplay(
    overrides: Parameters<typeof buildGameState>[0],
    input: Partial<Parameters<typeof stateDisplayFor>[0]> = {},
  ) {
    return stateDisplayFor({
      gameState: buildGameState({ turn_number: 4, stack: [], ...overrides }),
      waitingFor: null,
      perspective: 0,
      canActLocal: false,
      autoPass: null,
      spectating: false,
      ...input,
    });
  }

  it("names the viewer's own individual turn", () => {
    const view = turnDisplay({
      players: players4,
      active_player: 0,
      derived: { turn: { owner: { type: "Individual", data: 0 } } },
    });
    expect(view).toMatchObject({
      turn: "mine",
      turnTone: "emerald",
      turnSeats: [0],
    });
  });

  it("reads a teammate's shared turn as the viewer's team turn, for both seats", () => {
    // 2HG: seats 0 and 1 are one team. Seat 1 is active; the engine publishes
    // the whole team as the owner.
    const derived = { turn: { owner: { type: "Team" as const, data: [0, 1] } } };
    const view = turnDisplay({ players: players4, active_player: 1, derived });
    expect(view).toMatchObject({
      turn: "mine",
      turnTone: "emerald",
      turnSeats: [0, 1],
    });
    expect(seatTurnTone(view, 0)).toBe("emerald");
    expect(seatTurnTone(view, 1)).toBe("emerald");
    expect(seatTurnTone(view, 2)).toBeNull();
    expect(seatTurnTone(view, 3)).toBeNull();
  });

  it("marks every seat of the opposing team rose and nobody else", () => {
    const view = turnDisplay({
      players: players4,
      active_player: 2,
      derived: { turn: { owner: { type: "Team", data: [2, 3] } } },
    });
    expect(view).toMatchObject({ turn: "theirs", turnTone: "rose" });
    expect([0, 1, 2, 3].map((seat) => seatTurnTone(view, seat))).toEqual([
      null,
      null,
      "rose",
      "rose",
    ]);
  });

  it("names no seat on a turn with no active player, whatever active_player still says", () => {
    // CR 800.4j: `active_player` still holds the departed seat's id.
    const view = turnDisplay({
      players: players4,
      active_player: 2,
      derived: { turn: { owner: null } },
    });
    expect(view).toMatchObject({
      turn: "none",
      turnTone: "neutral",
      turnOwner: null,
      turnSeats: [],
    });
    expect([0, 1, 2, 3].map((seat) => seatTurnTone(view, seat))).toEqual([null, null, null, null]);
  });

  it("marks nobody while the engine publishes no turn view, whatever active_player says", () => {
    // Mulligans and begin-game actions (CR 103.5, CR 103.6), or a payload without the view.
    for (const derived of [undefined, {}, { pass_destination: null }]) {
      const view = turnDisplay({ players: players4, active_player: 1, turn_number: 3, derived });
      expect(view).toMatchObject({ turn: "beforeGame", turnTone: "neutral", turnOwner: null, turnSeats: [] });
      expect([0, 1, 2, 3].map((seat) => seatTurnTone(view, seat))).toEqual([null, null, null, null]);
    }
  });

  describe("a published turn view is the only source of marks", () => {
    const marker = { pass_destination: null };
    const tones = (view: ReturnType<typeof turnDisplay>) => [0, 1, 2, 3].map((seat) => seatTurnTone(view, seat));
    const individual = {
      players: players4,
      active_player: 1,
      turn_number: 3,
      derived: { ...marker, turn: { owner: { type: "Individual", data: 1 } } },
    } as never;
    const team = {
      players: players4,
      active_player: 0,
      turn_number: 3,
      derived: { ...marker, turn: { owner: { type: "Team", data: [0, 1] } } },
    } as never;
    const ownerless = {
      players: players4,
      active_player: 1,
      turn_number: 3,
      derived: { ...marker, turn: { owner: null } },
    } as never;

    it("Individual owner: that seat only, from the owner's, an opponent's and a controlled seat's view", () => {
      expect(tones(turnDisplay(individual, { perspective: 0 }))).toEqual([null, "rose", null, null]);
      expect(tones(turnDisplay(individual, { perspective: 1 }))).toEqual([null, "emerald", null, null]);
      // A controlled seat is just the rendered perspective (it takes the owner's place).
      expect(tones(turnDisplay(individual, { perspective: 1, canActLocal: true }))).toEqual([null, "emerald", null, null]);
    });

    it("Team owner: both teammates, emerald for the viewer's side and rose for the other", () => {
      expect(tones(turnDisplay(team, { perspective: 0 }))).toEqual(["emerald", "emerald", null, null]);
      expect(tones(turnDisplay(team, { perspective: 1 }))).toEqual(["emerald", "emerald", null, null]);
      expect(tones(turnDisplay(team, { perspective: 2 }))).toEqual(["rose", "rose", null, null]);
    });

    it("ownerless view: a live turn nobody owns marks nobody, with the marker present", () => {
      const view = turnDisplay(ownerless, { perspective: 0 });
      expect(view.turn).toBe("none");
      expect(tones(view)).toEqual([null, null, null, null]);
    });

    it("spectators see the same marks: bottom seat emerald, others rose", () => {
      expect(tones(turnDisplay(individual, { spectating: true, perspective: 1 }))).toEqual([null, "emerald", null, null]);
      expect(tones(turnDisplay(individual, { spectating: true, perspective: 0 }))).toEqual([null, "rose", null, null]);
      expect(tones(turnDisplay(team, { spectating: true, perspective: 0 }))).toEqual(["emerald", "rose", null, null]);
    });
  });

  it("reads the viewer's side from the published owner, not from active_player", () => {
    const view = turnDisplay(
      { players: players4, active_player: 0, derived: { turn: { owner: { type: "Individual", data: 2 } } } } as never,
      { perspective: 0 },
    );
    expect(view).toMatchObject({ turn: "theirs", turnSeats: [2] });
    expect(seatTurnTone(view, 0)).toBeNull();
  });

  it("keeps a spectator's bottom seat emerald and every other turn seat rose", () => {
    const state = { players: players4, active_player: 2, derived: { turn: { owner: { type: "Individual", data: 2 } } } } as never;
    const spectated = turnDisplay(state, { spectating: true, perspective: 2 });
    expect(seatTurnTone(spectated, 2)).toBe("emerald");
    const other = turnDisplay(state, { spectating: true, perspective: 0 });
    expect(seatTurnTone(other, 2)).toBe("rose");
    expect(seatTurnTone(other, 0)).toBeNull();
  });

  it("resolves a controlled seat's turn against the rendered perspective", () => {
    // CR 723: the viewer controls seat 1's turn and renders seat 1 at the bottom.
    const view = turnDisplay(
      { players: players4, active_player: 1, derived: { turn: { owner: { type: "Individual", data: 1 } } } } as never,
      { perspective: 1 },
    );
    expect(view.turn).toBe("mine");
    expect(seatTurnTone(view, 0)).toBeNull();
  });
});

describe("a Pass turn the engine holds for a response", () => {
  const TURN_BOUNDARY = { type: "UntilTurnBoundary", until: "EndOfCurrentTurn" } as const;
  const stacked = () => buildGameState({
    turn_number: 4,
    active_player: 0,
    stack: [buildStackEntry({ id: 1, source_id: 1, controller: 1 })],
  });

  it("is an ordinary priority window in every projection the board reads", () => {
    const held = display(PRIORITY_MINE, { gameState: stacked(), autoPass: TURN_BOUNDARY, passTurnResponseTo: 1 });
    const plain = display(PRIORITY_MINE, { gameState: stacked(), autoPass: null });

    expect(held.autoPass).toBe("none");
    expect(held.act).toBe("me");
    expect(held.light).toEqual({ side: "bottom", tone: "emerald" });
    expect(held.mine).toBe(true);
    expect(held).toEqual(plain);
  });

  // CR 723.5 + CR 805.5b: a controller of a team decides for owners other than
  // the seat the board renders (the perspective is the controlled active seat).
  describe("a controller of a controlled team", () => {
    const team = (owners: Array<[number, number]>) => buildGameState({
      turn_number: 4,
      active_player: 0,
      players: buildPlayers([0, 1, 2, 3]),
      stack: [buildStackEntry({ id: 1, source_id: 1, controller: 3 })],
      derived: { priority_decision_bindings: owners.map(([semantic_owner, authorized_actor]) => ({ semantic_owner, authorized_actor })) },
    });

    it("owns the decision when it is the authorized actor for every unpassed owner (perspective: the controller's own seat)", () => {
      const state = display(PRIORITY_MINE, {
        gameState: team([[0, 2], [1, 2]]), perspective: 2, actingSeat: 2, canActLocal: true,
        autoPass: TURN_BOUNDARY, passTurnResponseTo: 1,
      });

      expect(state.mine).toBe(true);
      expect(state.autoPass).toBe("none");
      expect(state.light.tone).toBe("amber");
      expect(state.light.side).toBe("both");
    });

    it("owns the decision for the one owner left after the representative passed (perspective: the controlled active seat)", () => {
      const state = display(PRIORITY_MINE, {
        gameState: team([[1, 2]]), perspective: 0, actingSeat: 2, canActLocal: true,
        autoPass: TURN_BOUNDARY, passTurnResponseTo: 1,
      });

      expect(state.mine).toBe(true);
      expect(state.act).toBe("me");
      expect(state.light).toEqual({ side: "bottom", tone: "emerald" });
      expect(state.autoPass).toBe("none");
    });

    it("does not own the decision of the controlled owner it renders (perspective is the owner, the actor is another seat)", () => {
      const state = display(PRIORITY_MINE, {
        gameState: team([[1, 2]]), perspective: 1, actingSeat: 1, canActLocal: false,
      });

      expect(state.mine).toBe(false);
      expect(state.light).not.toEqual({ side: "bottom", tone: "emerald" });
      expect(state.act).not.toBe("me");
    });

    describe("when the engine collapsed the holder's own binding (empty list)", () => {
      const collapsed = buildGameState({ turn_number: 4, active_player: 1, stack: [] });

      it("a controlled owner that still holds priority renders its seat but does not own the decision", () => {
        const state = display(PRIORITY_THEIRS, {
          gameState: collapsed, perspective: 1, actingSeat: 1, canActLocal: false,
        });

        expect(state.mine).toBe(false);
        expect(state.light).not.toEqual({ side: "bottom", tone: "emerald" });
        expect(state.act).not.toBe("me");
      });

      it("its controller, who is the authorized submitter, owns that same window", () => {
        const state = display(PRIORITY_THEIRS, {
          gameState: collapsed, perspective: 1, actingSeat: 2, canActLocal: true,
        });

        expect(state.mine).toBe(true);
        expect(state.light).toEqual({ side: "bottom", tone: "emerald" });
      });

      it("a spectator owns neither", () => {
        const state = display(PRIORITY_THEIRS, {
          gameState: collapsed, perspective: 1, actingSeat: 1, canActLocal: false, spectating: true,
        });

        expect(state.mine).toBe(false);
      });

      it("a controlled 2HG holder left alone after its teammate passed does not own the decision", () => {
        const state = display(PRIORITY_THEIRS, {
          gameState: collapsed, perspective: 1, actingSeat: 1, canActLocal: false,
          autoPass: null,
        });

        expect(state.mine).toBe(false);
        expect(state.act).not.toBe("me");
      });
    });

    describe("a controlled owner's single-owner prompt that is not a priority window", () => {
      const controlled = buildGameState({ turn_number: 4, active_player: 1, stack: [] });
      const prompts: Array<[string, WaitingFor]> = [
        ["a mana payment", { type: "ManaPayment", data: { player: 1 } }],
        ["a discard choice", {
          type: "DiscardChoice",
          data: { player: 1, count: 1, cards: [], source_id: 1, effect_kind: "Discard" },
        }],
      ];

      it.each(prompts)("%s: the owner it renders does not decide, its controller does, a spectator neither", (_label, prompt) => {
        const owner = display(prompt, { gameState: controlled, perspective: 1, actingSeat: 1, canActLocal: false });
        const controller = display(prompt, { gameState: controlled, perspective: 1, actingSeat: 0, canActLocal: true });
        const spectator = display(prompt, {
          gameState: controlled, perspective: 1, actingSeat: 1, canActLocal: false, spectating: true,
        });

        expect(owner.mine).toBe(false);
        expect(owner.light).not.toEqual({ side: "bottom", tone: "emerald" });
        expect(owner.act).not.toBe("me");
        expect(controller.mine).toBe(true);
        expect(controller.light).toEqual({ side: "bottom", tone: "emerald" });
        expect(spectator.mine).toBe(false);
      });
    });

    it("the last local mulligan decider stays the owner of its simultaneous prompt (the hook cannot resolve an authority for it)", () => {
      const last: WaitingFor = {
        type: "MulliganDecision",
        data: {
          pending: [{ player: 0, mulligan_count: 0, phase: { type: "Declare" } }],
          free_first_mulligan: false,
        },
      } as WaitingFor;
      const state = display(last, { perspective: 0, actingSeat: 0, canActLocal: false });

      expect(state.mine).toBe(true);
      expect(state.light).toEqual({ side: "bottom", tone: "emerald" });
    });

    it("the last local opening-hand bottoming participant stays the owner too", () => {
      const last: WaitingFor = {
        type: "OpeningHandBottomCards",
        data: { pending: [{ player: 0, count: 1 }] },
      } as unknown as WaitingFor;
      const state = display(last, { perspective: 0, actingSeat: 0, canActLocal: false });

      expect(state.mine).toBe(true);
    });

    it("does not own a decision whose authorized actor is another seat", () => {
      const state = display(PRIORITY_MINE, {
        gameState: team([[1, 3]]), perspective: 0, actingSeat: 2, canActLocal: false,
      });

      expect(state.mine).toBe(false);
    });
  });

  it("is still automation without the engine's signal", () => {
    const armed = display(PRIORITY_MINE, { gameState: stacked(), autoPass: TURN_BOUNDARY });

    expect(armed.autoPass).toBe("turnBoundary");
    expect(armed.act).toBe("auto");
    expect(armed.light).toEqual({ side: "bottom", tone: "amber" });
  });

  it("is a priority window whatever request the viewer's own seat carries (a controller's own next-turn request)", () => {
    const next = display(PRIORITY_MINE, {
      gameState: stacked(),
      autoPass: { type: "UntilTurnBoundary", until: "MyNextTurnStart" },
      passTurnResponseTo: 1,
    });

    expect(next.autoPass).toBe("none");
    expect(next).toEqual(display(PRIORITY_MINE, { gameState: stacked(), autoPass: null }));
  });

  it("keeps its automation presentation without the signal, and for a spectator", () => {
    const next = display(PRIORITY_MINE, {
      gameState: stacked(),
      autoPass: { type: "UntilTurnBoundary", until: "MyNextTurnStart" },
    });
    const resolving = display(PRIORITY_MINE, {
      gameState: stacked(),
      autoPass: { type: "UntilStackEmpty", initial_stack_len: 1 },
    });
    const spectator = display(PRIORITY_MINE, {
      gameState: stacked(), autoPass: TURN_BOUNDARY, passTurnResponseTo: 1, spectating: true,
    });

    expect(next.autoPass).toBe("myNextTurn");
    expect(resolving.autoPass).toBe("stackResolving");
    expect(spectator.autoPass).toBe("none");
  });

  it("is not a window the viewer cannot act on", () => {
    const theirs = display(PRIORITY_THEIRS, {
      gameState: stacked(), autoPass: TURN_BOUNDARY, passTurnResponseTo: 1, canActLocal: false,
    });

    expect(theirs.autoPass).toBe("turnBoundary");
  });
});

// The engine's projection of the window its loop guard hands back: it names the
// trigger, so the window reads as the viewer's decision and lights as one.
describe("the window handed back from a Pass turn loop", () => {
  it("lights as the viewer's own priority, not as auto-passing", () => {
    const held = passWindowEnvelopes.loopHandedBack.viewerInteraction.passTurnResponseTo!;
    expect(held).toBeDefined();
    const state = display(PRIORITY_MINE, {
      gameState: buildGameState({
        turn_number: 4,
        active_player: 0,
        stack: [buildStackEntry({ id: held, source_id: held, controller: 1 })],
      }),
      autoPass: { type: "UntilTurnBoundary", until: "EndOfCurrentTurn" },
      passTurnResponseTo: held,
    });

    expect(state.autoPass).toBe("none");
    expect(state.light).toEqual({ side: "bottom", tone: "emerald" });
  });
});
