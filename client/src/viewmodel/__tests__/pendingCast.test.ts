import { describe, expect, it } from "vitest";

import type { GameState, StackEntryDisplay } from "../../adapter/types.ts";
import { buildGameObject, buildObjectMap } from "../../test/factories/gameObjectFactory.ts";
import {
  buildGameState,
  buildPendingCast,
  buildStackEntry,
  payCostWaitingForFactory,
  targetSelectionWaitingForFactory,
} from "../../test/factories/gameStateFactory.ts";
import { pendingCastForSeat, pendingCastObjectId } from "../pendingCast.ts";

const BOLT = 7;

function pendingSpellDetails(overrides: Partial<StackEntryDisplay> = {}): StackEntryDisplay {
  return { source_name: "Lightning Bolt", kind_label: "Spell", is_pending: true, ...overrides };
}

/** Lightning Bolt, held in hand while its cast is pending on the stack. */
function pendingSpellState(overrides: Partial<GameState> = {}): GameState {
  return buildGameState({
    objects: buildObjectMap(buildGameObject({ id: BOLT, name: "Lightning Bolt", zone: "Hand" })),
    stack: [buildStackEntry({ id: BOLT, source_id: BOLT })],
    derived: { stack_entry_details: { [BOLT]: pendingSpellDetails() } },
    ...overrides,
  });
}

describe("pending cast from the engine's stack entry", () => {
  it("finds the pending spell at a target choice", () => {
    const waiting = targetSelectionWaitingForFactory
      .withData({ player: 0, pending_cast: buildPendingCast({ object_id: BOLT }) })
      .build();
    const pendingCast = buildPendingCast({ object_id: BOLT });
    const state = pendingSpellState({
      waiting_for: waiting,
      has_pending_cast: true,
      pending_cast: pendingCast,
    });

    expect(pendingCastObjectId(state)).toBe(BOLT);
  });

  it("finds the pending spell at a payment step", () => {
    const pendingCast = buildPendingCast({ object_id: BOLT });
    const waiting = payCostWaitingForFactory
      .withData({ resume: { type: "Spell", Spell: pendingCast } })
      .build();
    const state = pendingSpellState({
      waiting_for: waiting,
      has_pending_cast: true,
      pending_cast: pendingCast,
    });

    expect(pendingCastObjectId(state)).toBe(BOLT);
  });

  it.each(["ActivatedAbility", "TriggeredAbility"] as const)(
    "never returns a pending %s entry as the pending spell",
    (type) => {
      const entry = buildStackEntry({
        id: BOLT,
        source_id: BOLT,
        kind: type === "ActivatedAbility"
          ? { type, data: { source_id: BOLT, ability: { targets: [] } } }
          : { type, data: { source_id: BOLT, ability: { targets: [] }, source_name: "Lightning Bolt" } },
      });
      const state = pendingSpellState({
        stack: [entry],
        waiting_for: targetSelectionWaitingForFactory
          .withData({ pending_cast: buildPendingCast({ object_id: BOLT, activation_ability_index: 0 }) })
          .build(),
        derived: { stack_entry_details: { [BOLT]: pendingSpellDetails({ kind_label: "Ability" }) } },
      });

      expect(pendingCastObjectId(state)).toBeNull();
      expect(pendingCastForSeat(state, 0)).toBeNull();
    },
  );

  it("returns null when no stack entry is marked pending", () => {
    const pendingCast = buildPendingCast({ object_id: BOLT });
    const waiting = targetSelectionWaitingForFactory
      .withData({ player: 0, pending_cast: pendingCast })
      .build();
    const state = pendingSpellState({
      waiting_for: waiting,
      has_pending_cast: true,
      pending_cast: pendingCast,
      derived: { stack_entry_details: { [BOLT]: pendingSpellDetails({ is_pending: false }) } },
    });

    expect(pendingCastObjectId(state)).toBeNull();
  });

  it("locks the seat the engine names as the pending spell's controller", () => {
    const state = pendingSpellState({
      stack: [buildStackEntry({ id: BOLT, source_id: BOLT, controller: 0 })],
      waiting_for: targetSelectionWaitingForFactory
        .withData({ player: 0, pending_cast: buildPendingCast({ object_id: BOLT }) })
        .build(),
      has_pending_cast: true,
      derived: { stack_entry_details: { [BOLT]: pendingSpellDetails({ controller: 1 }) } },
    });

    expect(pendingCastObjectId(state)).toBe(BOLT);
    expect(pendingCastForSeat(state, 1)).toBe(BOLT);
    expect(pendingCastForSeat(state, 0)).toBeNull();
  });
});
