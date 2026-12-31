import { act, cleanup, render, screen } from "@testing-library/react";
import type { ReactNode } from "react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import type { GameAction, GameObject, WaitingFor } from "../../../adapter/types.ts";
import { useGameStore } from "../../../stores/gameStore.ts";
import { useMultiplayerStore } from "../../../stores/multiplayerStore";
import { usePreferencesStore } from "../../../stores/preferencesStore.ts";
import { useUiStore } from "../../../stores/uiStore.ts";
import { buildGameObject, buildObjectMap } from "../../../test/factories/gameObjectFactory.ts";
import {
  buildGameState,
  buildPlayers,
  buildPriorityWaitingFor,
} from "../../../test/factories/gameStateFactory.ts";
import { seedBlockRooms } from "../../../test/helpers/gameStoreHelpers.ts";
import { GameBoard } from "../GameBoard.tsx";
import { useBoardInteractionState } from "../BoardInteractionContext.tsx";

/**
 * V14w — WIRING, not parity (plan §7.0/§7.3).
 *
 * `deriveActivationAffordances` being correct as a function proves nothing
 * about the board: the value has to REACH the consumer. `GameBoard` publishes
 * it through `BoardInteractionContext`, and this row renders the real
 * `<GameBoard/>` with a child that reads `useBoardInteractionState()` under the
 * real provider, then asserts both sets BY CONTENT.
 *
 * Content, not size, is what makes the always-true side fail: a `.size` assert
 * passes under an "add every object" mutant.
 *
 * ---------------------------------------------------------------------------
 * EVIDENCE-LABEL CONVENTION (plan §7.2, binding on this module). Every comment
 * carrying a mutant/coverage claim is tagged, because an in-file label is
 * otherwise ambiguous between an INSTRUCTION and a PAST-TENSE REPORT:
 *
 *   MEASURED   past-tense report: this PR ran that arm; the quoted text is the
 *              assertion that flipped.
 *   QUOTED     past-tense report copied verbatim from a named harness log.
 *   POINTER    names a row/mutant whose measurement lives in the plan's
 *              evidence logs, not here.
 *
 * An untagged comment is prose and is evidence for nothing.
 *
 * NAMED UNMEASURED ANCHOR IN THIS FILE: this row observes the context boundary
 * only. The two OTHER consumers of the affordance pair are covered elsewhere —
 * `PermanentCard` by the V10–V13 rows in `PermanentCard.test.tsx`, and
 * `BattlefieldZoneOverflow` by the V24 row in its own file (claimed for
 * `activatableObjectIds` only; its `manaTappableObjectIds` read was already
 * guarded).
 * ---------------------------------------------------------------------------
 */

const AURA_ID = 408;
const LAND_ID = 500;

const probeState = vi.hoisted(() => ({ playerId: 0 }));

/** A child under the real provider — the consumer whose read is being proved. */
function AffordanceProbe() {
  const { activatableObjectIds, manaTappableObjectIds, blockableAttackerIds, validAttackerIds } =
    useBoardInteractionState();
  return (
    <div
      data-testid="affordance-probe"
      data-activatable={[...activatableObjectIds].sort((a, b) => a - b).join(",")}
      data-mana={[...manaTappableObjectIds].sort((a, b) => a - b).join(",")}
      data-blockable={[...blockableAttackerIds].sort((a, b) => a - b).join(",")}
      data-valid-attackers={[...validAttackerIds].sort((a, b) => a - b).join(",")}
    />
  );
}

vi.mock("../PlayerArea.tsx", () => ({
  PlayerArea: ({ playerId }: { playerId: number }) =>
    playerId === probeState.playerId ? (
      <AffordanceProbe />
    ) : (
      <div data-testid={`player-area-${playerId}`} />
    ),
}));

vi.mock("../ArchenemyPanel.tsx", () => ({ ArchenemyPanel: () => null }));
vi.mock("../CombatLine.tsx", () => ({ CombatLine: () => null }));
vi.mock("../PlanechasePanel.tsx", () => ({ PlanechasePanel: () => null }));
vi.mock("../OpponentSeatHeader.tsx", () => ({ OpponentSeatHeader: () => null }));
vi.mock("../../flexlayout/DraggableWidget.tsx", () => ({
  DraggableWidget: ({ children }: { children: ReactNode }) => <>{children}</>,
}));
vi.mock("../../hand/OpponentHand.tsx", () => ({ OpponentHand: () => null }));
vi.mock("../../zone/ExilePile.tsx", () => ({ ExilePile: () => null }));
vi.mock("../../zone/GraveyardPile.tsx", () => ({ GraveyardPile: () => null }));
vi.mock("../../zone/LibraryPile.tsx", () => ({ LibraryPile: () => null }));

const AURA_TAP: GameAction = {
  type: "ActivateAbility",
  data: { source_id: AURA_ID, ability_index: 0 },
};
const AURA_UNTAP: GameAction = {
  type: "ActivateAbility",
  data: { source_id: AURA_ID, ability_index: 1 },
};
const TAP_LAND: GameAction = {
  type: "TapLandForMana",
  data: {
    selection: {
      source: { object_id: LAND_ID, incarnation: 1 },
      ability_index: null,
      mana_type: "Blue",
      output: { type: "Concrete", data: "Blue" },
      atomic_combination: null,
      restrictions: [],
      penalty: "None",
      taps_for_mana: [],
    },
  },
};

function battlefieldObject(overrides: Partial<GameObject>): GameObject {
  return buildGameObject({
    zone: "Battlefield",
    owner: 0,
    controller: 0,
    entered_battlefield_turn: null,
    ...overrides,
  });
}

describe("GameBoard publishes the shared activation affordances to its consumers", () => {
  beforeEach(() => {
    const aura = battlefieldObject({
      id: AURA_ID,
      card_id: 4080,
      name: "Freed from the Real",
      card_types: { supertypes: [], core_types: ["Enchantment"], subtypes: ["Aura"] },
      abilities: [
        { effect: { type: "Tap" } },
        { effect: { type: "Untap" } },
      ] as GameObject["abilities"],
    });
    const land = battlefieldObject({
      id: LAND_ID,
      card_id: 5000,
      name: "Island",
      card_types: { supertypes: ["Basic"], core_types: ["Land"], subtypes: ["Island"] },
      abilities: [
        { is_mana_ability: true, effect: { type: "Mana" } },
      ] as GameObject["abilities"],
    });
    const waitingFor = buildPriorityWaitingFor();
    useGameStore.setState({
      gameMode: "local",
      gameState: buildGameState({
        players: buildPlayers([0, 1]),
        objects: buildObjectMap(aura, land),
        battlefield: [AURA_ID, LAND_ID],
        exile: [],
        stack: [],
        seat_order: [0, 1],
        eliminated_players: [],
        waiting_for: waitingFor,
      }),
      waitingFor,
      legalActions: [],
      legalActionsByObject: {
        [String(AURA_ID)]: [AURA_TAP, AURA_UNTAP],
        [String(LAND_ID)]: [TAP_LAND],
      },
      viewerInteraction: null,
    });
    useUiStore.setState({ focusedOpponent: 1, blockerAssignments: new Map() });
    usePreferencesStore.setState({ multiplayerBoardLayout: "focused" });
  });

  afterEach(() => {
    cleanup();
  });

  // V14w — WIRING, not parity: the affordance pair reaches a real child consumer
  // NON-EMPTY, through the real provider.
  // Assertion ORDER: `data-activatable` first, then `data-mana`.
  //
  // QUOTED (drop side — deleting the Priority arm inside the authority):
  //   `REV6WIRE[A2_dropPriorityArm] activatable="" mana="500"` ⇒
  //   `REV6ARM[A2_dropPriorityArm] AssertionError: expected '' to be '408'`
  // QUOTED (always side): `REV6WIRE[A3_alwaysTrue] activatable="408,500"
  //   mana="408,500"` ⇒ `REV6ARM[A3_alwaysTrue] AssertionError: expected
  //   '408,500' to be '408'` — the activatable assert fails first.
  // QUOTED (non-domination of the SECOND assert, so it is not merely dominated
  //   by the first): `REV6WIRE[A7_dropManaArm] activatable="408" mana=""` —
  //   that mutant is invisible to the activatable assert and kills on the mana
  //   assert alone.
  it("reaches a child consumer with both sets populated by content at Priority", () => {
    render(
      <GameBoard effectiveMultiplayerBoardLayout="focused" oppHud={<div />} playerHud={<div />} />,
    );

    const probe = screen.getByTestId("affordance-probe");
    expect(probe.getAttribute("data-activatable")).toBe("408");
    expect(probe.getAttribute("data-mana")).toBe("500");
  });

  // V14w (negative arm) — the board's own timing gate, observed at the same
  // boundary: this proves the assertion above reads a live value, not a constant.
  it("reaches the same consumer with both sets EMPTY when the viewer cannot act", () => {
    const waitingFor = { type: "Priority", data: { player: 1 } } as const;
    useGameStore.setState({
      gameState: { ...useGameStore.getState().gameState!, waiting_for: waitingFor },
      waitingFor,
    });

    render(
      <GameBoard effectiveMultiplayerBoardLayout="focused" oppHud={<div />} playerHud={<div />} />,
    );

    const probe = screen.getByTestId("affordance-probe");
    expect(probe.getAttribute("data-activatable")).toBe("");
    expect(probe.getAttribute("data-mana")).toBe("");
  });

  // CR 509.1a: `combat.rs::get_valid_block_targets_for_player` keeps only
  // attackers this defender's blockers may legally block, so the union of the prompt's
  // `valid_block_targets` values is already seat-scoped. Attacker 999 is a
  // real `combat.attackers` entry (aimed at a different opponent) that
  // appears in no `valid_block_targets` value, so it must be absent from the
  // published set even though it is a live attacker this turn.
  it("publishes blockableAttackerIds as the union of valid_block_targets, excluding an attacker aimed elsewhere", () => {
    const waitingFor: WaitingFor = {
      type: "DeclareBlockers",
      data: {
        player: 0,
        valid_blocker_ids: [AURA_ID],
        valid_block_targets: { [AURA_ID]: [1, 2] },
        block_capacities: { [AURA_ID]: 1 },
      },
    };
    useGameStore.setState({
      gameState: {
        ...useGameStore.getState().gameState!,
        waiting_for: waitingFor,
        combat: {
          attackers: [
            { object_id: 1, defending_player: 0, attack_target: { type: "Player", data: 0 } },
            { object_id: 2, defending_player: 0, attack_target: { type: "Player", data: 0 } },
            { object_id: 999, defending_player: 1, attack_target: { type: "Player", data: 1 } },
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
      },
      waitingFor,
    });
    seedBlockRooms({ [AURA_ID]: [1] });

    render(
      <GameBoard effectiveMultiplayerBoardLayout="focused" oppHud={<div />} playerHud={<div />} />,
    );

    const probe = screen.getByTestId("affordance-probe");
    expect(probe.getAttribute("data-blockable")).toBe("1,2");

    // Once the one-block creature holds attacker 1, only that edge (a removal)
    // is still a click target: the engine's rooms leave no slot for attacker 2.
    act(() => {
      useUiStore.setState({
        pendingBlocker: AURA_ID,
        blockerAssignments: new Map([[AURA_ID, new Set([1])]]),
      });
    });
    expect(probe.getAttribute("data-blockable")).toBe("1");
  });

  // CR 805.10b + CR 508.1a: the engine publishes one scoped attacker list
  // per living team member, and the board clicks the list for the decision
  // owner this viewer answers for — the same list Attack with All uses, so
  // both controls offer the same creatures. Each head holds a ready Bear;
  // the prompt parks on the first head while both can act.
  function declareAttackersPrompt(): WaitingFor {
    const target = { type: "Player", data: 2 } as const;
    return {
      type: "DeclareAttackers",
      data: {
        player: 0,
        valid_attacker_ids: [100, 101],
        declarer_valid_attacker_ids: [100],
        valid_attacker_ids_by_owner: { "0": [100], "1": [101] },
        valid_attack_targets: [target],
        valid_attack_targets_by_attacker: { "100": [target], "101": [target] },
      },
    };
  }

  function twoBearsState(waitingFor: WaitingFor) {
    const hostBear = battlefieldObject({ id: 100, controller: 0, owner: 0 });
    const allyBear = battlefieldObject({ id: 101, controller: 1, owner: 1 });
    return buildGameState({
      players: buildPlayers([0, 1]),
      objects: buildObjectMap(hostBear, allyBear),
      battlefield: [100, 101],
      exile: [],
      stack: [],
      seat_order: [0, 1],
      eliminated_players: [],
      waiting_for: waitingFor,
    });
  }

  it("clicks the teammate's own Bear for the second head before either submits", () => {
    const waitingFor = declareAttackersPrompt();
    useGameStore.setState({
      gameMode: "online",
      gameState: {
        ...twoBearsState(waitingFor),
        derived: {
          declare_attackers_decision_bindings: [
            { semantic_owner: 0, authorized_actor: 0 },
            { semantic_owner: 1, authorized_actor: 1 },
          ],
        },
      },
      waitingFor,
      legalActions: [],
    });
    useMultiplayerStore.setState({ activePlayerId: 1, actionPending: false });

    render(
      <GameBoard effectiveMultiplayerBoardLayout="focused" oppHud={<div />} playerHud={<div />} />,
    );

    // The prompt holder's Bear is not clickable here; the viewer's own is.
    expect(screen.getByTestId("affordance-probe").getAttribute("data-valid-attackers")).toBe("101");
  });

  it("clicks each controlled head's creatures in turn with the perspective switch active", () => {
    const target = { type: "Player", data: 0 } as const;
    const hostBear = battlefieldObject({ id: 101, controller: 1, owner: 1 });
    const allyBear = battlefieldObject({ id: 102, controller: 2, owner: 2 });

    const firstPrompt: WaitingFor = {
      type: "DeclareAttackers",
      data: {
        player: 1,
        valid_attacker_ids: [101, 102],
        declarer_valid_attacker_ids: [101],
        valid_attacker_ids_by_owner: { "1": [101], "2": [102] },
        valid_attack_targets: [target],
        valid_attack_targets_by_attacker: { "101": [target], "102": [target] },
      },
    };
    const baseState = buildGameState({
      players: buildPlayers([0, 1, 2]),
      objects: buildObjectMap(hostBear, allyBear),
      battlefield: [101, 102],
      exile: [],
      stack: [],
      seat_order: [0, 1, 2],
      eliminated_players: [],
      waiting_for: firstPrompt,
    });
    useGameStore.setState({
      gameMode: "online",
      gameState: {
        ...baseState,
        phase: "DeclareAttackers",
        active_player: 1,
        turn_decision_controller: 0,
        derived: {
          declare_attackers_decision_bindings: [
            { semantic_owner: 1, authorized_actor: 0 },
            { semantic_owner: 2, authorized_actor: 0 },
          ],
        },
      },
      waitingFor: firstPrompt,
      legalActions: [],
    });
    useMultiplayerStore.setState({ activePlayerId: 0, actionPending: false });
    probeState.playerId = 1;
    try {
      const { rerender } = render(
        <GameBoard effectiveMultiplayerBoardLayout="focused" oppHud={<div />} playerHud={<div />} />,
      );

      // With perspective switched to active_player (1) while the local actor is
      // 0, the board must look up by the authenticated actor (0) and offer the
      // first controlled head's Bear.
      expect(screen.getByTestId("affordance-probe").getAttribute("data-valid-attackers")).toBe("101");

      // After the first head submits, active_player stays 1 while the prompt and
      // binding hand off to the second controlled head (2). Keeping decoy `101`
      // in `valid_attacker_ids` and omitting `declarer_valid_attacker_ids`
      // guarantees the lookup must use the authenticated local seat (0 -> owner
      // 2) rather than perspective seat (1 -> null -> fallback `[101, 102]`).
      const secondPrompt: WaitingFor = {
        type: "DeclareAttackers",
        data: {
          player: 2,
          valid_attacker_ids: [101, 102],
          valid_attacker_ids_by_owner: { "1": [], "2": [102] },
          valid_attack_targets: [target],
          valid_attack_targets_by_attacker: { "101": [target], "102": [target] },
        },
      };
      act(() => {
        useGameStore.setState({
          gameState: {
            ...baseState,
            phase: "DeclareAttackers",
            active_player: 1,
            turn_decision_controller: 0,
            waiting_for: secondPrompt,
            derived: {
              declare_attackers_decision_bindings: [{ semantic_owner: 2, authorized_actor: 0 }],
            },
          },
          waitingFor: secondPrompt,
        });
      });
      rerender(
        <GameBoard effectiveMultiplayerBoardLayout="focused" oppHud={<div />} playerHud={<div />} />,
      );

      // Omitting `declarer_valid_attacker_ids` here proves the lookup used the
      // authenticated local seat (0 -> owner 2) rather than perspective seat (1).
      expect(screen.getByTestId("affordance-probe").getAttribute("data-valid-attackers")).toBe("102");
    } finally {
      probeState.playerId = 0;
    }
  });
});
