import { describe, expect, it } from "vitest";

import type { StackEntryDisplay } from "../../adapter/types.ts";
import { gameObjectFactory } from "../../test/factories/gameObjectFactory.ts";
import {
  buildGameState,
  buildPendingCast,
  buildStackEntry,
  targetSelectionWaitingForFactory,
} from "../../test/factories/gameStateFactory.ts";
import { pendingCastForSeat, pendingCastObjectId } from "../pendingCast.ts";

const BOLT = 7;

/** Lightning Bolt — “Lightning Bolt deals 3 damage to any target.” */
const lightningBolt = () => gameObjectFactory.withId(BOLT).named("Lightning Bolt").instant().inHand().build();

function displayEntry(controller: number): StackEntryDisplay {
  return { source_name: "Lightning Bolt", kind_label: "Spell", controller };
}

describe("pending cast seat ownership", () => {
  it("takes the caster from engine stack entry details before the entry controller", () => {
    const waiting = targetSelectionWaitingForFactory
      .withData({ pending_cast: buildPendingCast({ object_id: BOLT }) })
      .build();
    const state = buildGameState({
      objects: { [BOLT]: lightningBolt() },
      stack: [buildStackEntry({ id: BOLT, source_id: BOLT, controller: 0 })],
      waiting_for: waiting,
      derived: { stack_entry_details: { [BOLT]: displayEntry(1) } },
    });

    expect(pendingCastObjectId(state)).toBe(BOLT);
    expect(pendingCastForSeat(state, 1)).toBe(BOLT);
    expect(pendingCastForSeat(state, 0)).toBeNull();
  });

  it("does not take a caster from the prompt's player when no stack entry names one", () => {
    const waiting = targetSelectionWaitingForFactory
      .withData({ player: 0, pending_cast: buildPendingCast({ object_id: BOLT }) })
      .build();
    const state = buildGameState({
      objects: { [BOLT]: lightningBolt() },
      stack: [],
      waiting_for: waiting,
    });

    expect(pendingCastObjectId(state)).toBe(BOLT);
    expect(pendingCastForSeat(state, waiting.data.player)).toBeNull();
  });
});
