/**
 * The mobile fan's release gate.
 *
 * A release on a hand card must offer the same next step a tap does: one
 * engine action for an unambiguous card, the choice modal for a card with
 * several. Gating the release on a *single direct* action made a multi-action
 * card unreleasable, so releasing did nothing while tapping opened the chooser.
 *
 * The scrub hook is doubled here on purpose: it has its own pointer-level
 * tests, and this test is about the options `PlayerHand` hands it.
 */
import { act, cleanup, render } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

const scrub = vi.hoisted(() => ({
  options: null as null | {
    isPlayable?: (objectId: number) => boolean;
    canReleaseToCast?: (objectId: number) => boolean;
    onReleaseToCast?: (objectId: number) => Promise<unknown> | void;
  },
}));

vi.mock("../useHandScrubPreview.ts", () => ({
  useHandScrubPreview: (
    _ref: unknown,
    _enabled: boolean,
    options: typeof scrub.options,
  ) => {
    scrub.options = options;
    return { handlers: {}, consumeClick: () => false, invalidateScrub: vi.fn() };
  },
}));

vi.mock("../../../hooks/useCardImage.ts", () => ({
  useCardImage: () => ({ src: "card.png", isLoading: false, isRotated: false, isFlip: false }),
  useCardBackImage: () => ({ src: "back.png", isLoading: false }),
}));

vi.mock("../../../hooks/useEngineCardData.ts", async (importOriginal) => ({
  ...await importOriginal<typeof import("../../../hooks/useEngineCardData.ts")>(),
  useLocalizedCardName: (name: string | null) => name,
}));

import type { GameAction } from "../../../adapter/types.ts";
import { useGameStore, nextGameSessionGeneration } from "../../../stores/gameStore.ts";
import { usePreferencesStore } from "../../../stores/preferencesStore.ts";
import { useUiStore } from "../../../stores/uiStore.ts";
import { buildEngineAdapterMock } from "../../../test/factories/engineAdapterFactory.ts";
import { gameObjectFactory } from "../../../test/factories/gameObjectFactory.ts";
import { gameStateFactory } from "../../../test/factories/gameStateFactory.ts";
import { PlayerHand } from "../PlayerHand.tsx";

const HAND_CARD = 302;

function castSpell(objectId: number): GameAction {
  return { type: "CastSpell", data: { object_id: objectId, card_id: 1, targets: [] } };
}

function activate(objectId: number): GameAction {
  return { type: "ActivateAbility", data: { source_id: objectId, ability_index: 0 } };
}

/** A hand card the engine offers two actions for (cast, or activate). */
function seedMultiActionHand(): GameAction[] {
  const card = gameObjectFactory.withId(HAND_CARD).inHand().named("Flexible Card").build();
  const state = gameStateFactory
    .withPlayers({ id: 0, hand: [HAND_CARD], graveyard: [] }, 1)
    .withObjects(card)
    .build();
  const actions = [castSpell(HAND_CARD), activate(HAND_CARD)];
  usePreferencesStore.setState({ spellPaymentMode: "auto", handSort: "none" });
  useGameStore.setState({
    gameMode: "local",
    adapter: buildEngineAdapterMock(state),
    gameState: state,
    waitingFor: state.waiting_for,
    legalActions: actions,
    legalActionsByObject: { [String(HAND_CARD)]: actions },
    gameSessionGeneration: nextGameSessionGeneration(),
    pendingUndoId: null,
    lastCommittedSeq: 0,
    aiSeatIds: [],
    spellCosts: {},
    stateHistory: [],
    eventHistory: [],
    logHistory: [],
    nextLogSeq: 0,
  });
  useUiStore.setState({
    inspectedObjectId: null,
    boardChoiceLayerActive: false,
    pendingAbilityChoice: null,
    handFilter: "none",
  });
  return actions;
}

beforeEach(() => {
  scrub.options = null;
});

afterEach(() => {
  cleanup();
  useUiStore.setState({ mobileHandGesture: null, pendingAbilityChoice: null });
});

describe("PlayerHand mobile release", () => {
  it("arms a card with several actions and opens the chooser on release", async () => {
    const actions = seedMultiActionHand();
    render(<PlayerHand />);

    const options = scrub.options;
    expect(options).not.toBeNull();
    expect(options?.canReleaseToCast?.(HAND_CARD)).toBe(true);

    await act(async () => {
      await options?.onReleaseToCast?.(HAND_CARD);
    });
    expect(useUiStore.getState().pendingAbilityChoice).toMatchObject({
      objectId: HAND_CARD,
      actions,
    });
  });

  it("keeps a card the engine offers no action for from arming", () => {
    seedMultiActionHand();
    useGameStore.setState({ legalActionsByObject: {} });
    render(<PlayerHand />);
    expect(scrub.options?.canReleaseToCast?.(HAND_CARD)).toBe(false);
  });
});
