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

const ANGEL = 250;
const BOLT = 251;
const ELVES = 252;

function setExile(waitingFor: WaitingFor = buildPriorityWaitingFor()) {
  const angel = buildGameObject({ id: ANGEL, name: "Serra Angel", zone: "Exile", owner: 0, controller: 0, entered_battlefield_turn: null });
  const bolt = buildGameObject({ id: BOLT, name: "Lightning Bolt", zone: "Exile", owner: 0, controller: 0, entered_battlefield_turn: null });
  const elves = buildGameObject({ id: ELVES, name: "Llanowar Elves", zone: "Exile", owner: 1, controller: 1, entered_battlefield_turn: null });
  const gameState = buildGameState({
    players: buildPlayers([0, 1]),
    objects: buildObjectMap(angel, bolt, elves),
    battlefield: [],
    exile: [ANGEL, BOLT, ELVES],
    stack: [],
    waiting_for: waitingFor,
  });
  useGameStore.setState({ gameState, waitingFor, legalActionsByObject: {} });
}

/** Pull from Eternity: "Put target face-up exiled card into its owner's graveyard." */
function targetPrompt(...ids: number[]) {
  const legal = ids.map((id) => ({ Object: id }));
  return buildTargetSelectionWaitingFor({
    data: {
      player: 0,
      pending_cast: buildPendingCast(),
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
  it("rings each pile that holds a legal target in the battlefield's lime, and only those", () => {
    setExile(targetPrompt(BOLT));
    const { container } = render(<><ExilePile playerId={0} onClick={vi.fn()} /><ExilePile playerId={1} onClick={vi.fn()} /></>);

    expect(pileOf(container, 0)).toHaveClass(...classes(TARGET_MARK), ...classes(TARGET_MARK_GLIDE));
    expect(pileOf(container, 0)).not.toHaveClass("ring-amber-400/60");
    expect(pileOf(container, 1)).toHaveClass(...classes(TARGET_MARK_REST));
    expect(pileOf(container, 1)).not.toHaveClass("ring-lime-300");
  });

  it("rings the opponent's pile too when one of its cards is legal", () => {
    setExile(targetPrompt(ELVES));
    const { container } = render(<ExilePile playerId={1} onClick={vi.fn()} />);

    expect(pileOf(container, 1)).toHaveClass(...classes(TARGET_MARK));
  });

  it("rests in the same ring made transparent without a prompt, so lighting fades in", () => {
    setExile();
    const { container } = render(<ExilePile playerId={0} onClick={vi.fn()} />);

    expect(pileOf(container, 0)).toHaveClass(...classes(TARGET_MARK_REST), ...classes(TARGET_MARK_GLIDE));
    expect(pileOf(container, 0)).not.toHaveClass("ring-lime-300");
  });
});
