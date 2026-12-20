import { cleanup, render } from "@testing-library/react";
import { afterEach, describe, expect, it, vi } from "vitest";

import type { WaitingFor } from "../../../adapter/types.ts";
import { useGameStore } from "../../../stores/gameStore.ts";
import { buildGameObject, buildObjectMap } from "../../../test/factories/gameObjectFactory.ts";
import {
  buildGameState,
  buildPendingCast,
  buildPlayers,
  buildPriorityWaitingFor,
  buildTargetSelectionProgress,
  buildTargetSelectionSlot,
  buildTargetSelectionWaitingFor,
} from "../../../test/factories/gameStateFactory.ts";
import { TARGET_MARK, TARGET_MARK_GLIDE, TARGET_MARK_REST } from "../../../viewmodel/boardAffordance.ts";
import { ExilePile } from "../ExilePile.tsx";

// Each player had a creature exiled by Swords to Plowshares; you may also hold an exiled
// Lightning Bolt, and the opponent may instead hold only a foretold Behold the Multiverse,
// exiled face down (CR 702.143a).
const ANGEL = 250;
const BOLT = 251;
const ELVES = 252;
const BEHOLD = 253;
const PULL = 260;

const exiled = {
  [ANGEL]: () => buildGameObject({
    id: ANGEL, name: "Serra Angel", zone: "Exile", owner: 0, controller: 0, entered_battlefield_turn: null,
    card_types: { supertypes: [], core_types: ["Creature"], subtypes: ["Angel"] }, power: 4, toughness: 4,
  }),
  [BOLT]: () => buildGameObject({
    id: BOLT, name: "Lightning Bolt", zone: "Exile", owner: 0, controller: 0, entered_battlefield_turn: null,
    card_types: { supertypes: [], core_types: ["Instant"], subtypes: [] },
  }),
  [ELVES]: () => buildGameObject({
    id: ELVES, name: "Llanowar Elves", zone: "Exile", owner: 1, controller: 1, entered_battlefield_turn: null,
    card_types: { supertypes: [], core_types: ["Creature"], subtypes: ["Elf", "Druid"] }, power: 1, toughness: 1,
  }),
  [BEHOLD]: () => buildGameObject({
    id: BEHOLD, name: "Behold the Multiverse", zone: "Exile", owner: 1, controller: 1, entered_battlefield_turn: null,
    card_types: { supertypes: [], core_types: ["Instant"], subtypes: [] }, face_down: true, foretold: true,
  }),
};

/** Pull from Eternity, being cast by player 0: it stays in the hand until the cast is finished. */
const pull = () => buildGameObject({
  id: PULL, name: "Pull from Eternity", zone: "Hand", owner: 0, controller: 0, entered_battlefield_turn: null,
  card_types: { supertypes: [], core_types: ["Instant"], subtypes: [] },
  mana_cost: { type: "Cost", shards: ["White"], generic: 0 },
});

function setExile(ids: (keyof typeof exiled)[], waitingFor: WaitingFor = buildPriorityWaitingFor()) {
  const gameState = buildGameState({
    players: buildPlayers([0, 1]),
    objects: buildObjectMap(pull(), ...ids.map((id) => exiled[id]())),
    battlefield: [],
    exile: ids,
    stack: [],
    waiting_for: waitingFor,
  });
  useGameStore.setState({ gameState, waitingFor, legalActionsByObject: {} });
}

/** Pull from Eternity's prompt: "Put target face-up exiled card into its owner's graveyard." */
function targetPrompt(...ids: number[]) {
  const legal = ids.map((id) => ({ Object: id }));
  return buildTargetSelectionWaitingFor({
    data: {
      player: 0,
      pending_cast: buildPendingCast({ object_id: PULL, card_id: PULL }),
      target_slots: [buildTargetSelectionSlot({ legal_targets: legal })],
      selection: buildTargetSelectionProgress({ current_legal_targets: legal }),
    },
  });
}

const classes = (value: string) => value.split(" ");
const pileOf = (container: HTMLElement, seat: number) => container.querySelector<HTMLElement>(`[data-exile-pile="${seat}"]`)!;

afterEach(() => {
  cleanup();
  useGameStore.setState({ gameState: null, waitingFor: null, legalActionsByObject: {} });
});

describe("ExilePile target mark", () => {
  it("rings both players' piles when Pull from Eternity offers each one's face-up exiled card", () => {
    setExile([ANGEL, ELVES], targetPrompt(ANGEL, ELVES));
    const { container } = render(<><ExilePile playerId={0} onClick={vi.fn()} /><ExilePile playerId={1} onClick={vi.fn()} /></>);

    for (const seat of [0, 1]) {
      expect(pileOf(container, seat)).toHaveClass(...classes(TARGET_MARK), ...classes(TARGET_MARK_GLIDE));
      expect(pileOf(container, seat)).not.toHaveClass("ring-amber-400/60");
    }
  });

  // Two face-up cards, so the engine asks for the target instead of choosing a lone one itself.
  it("leaves a pile holding only a face-down foretold card at rest, while the face-up cards' pile lights", () => {
    setExile([ANGEL, BOLT, BEHOLD], targetPrompt(ANGEL, BOLT));
    const { container } = render(<><ExilePile playerId={0} onClick={vi.fn()} /><ExilePile playerId={1} onClick={vi.fn()} /></>);

    expect(pileOf(container, 0)).toHaveClass(...classes(TARGET_MARK));
    // The opponent's pile is there, with its one card, and nothing in it is a legal target.
    expect(pileOf(container, 1)).toHaveTextContent("1");
    expect(pileOf(container, 1)).toHaveClass(...classes(TARGET_MARK_REST));
    expect(pileOf(container, 1)).not.toHaveClass("ring-lime-300");
  });

  it("rests in the same ring made transparent without a prompt, so lighting fades in", () => {
    setExile([ANGEL, ELVES]);
    const { container } = render(<ExilePile playerId={0} onClick={vi.fn()} />);

    expect(pileOf(container, 0)).toHaveClass(...classes(TARGET_MARK_REST), ...classes(TARGET_MARK_GLIDE));
    expect(pileOf(container, 0)).not.toHaveClass("ring-lime-300");
  });
});
