import type * as FramerMotion from "framer-motion";
import type { ReactNode } from "react";
import { act, cleanup, render, screen, waitFor, within } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import type { GameEvent, GameObject, GameState, StackEntry as StackEntryType, TargetRef } from "../../../adapter/types.ts";
import { nextSnapshotSeq } from "../../../adapter/types.ts";
import { StackDisplay } from "../StackDisplay.tsx";
import { abandonPendingDispatches, processRemoteUpdate } from "../../../game/dispatch.ts";
import { useAnimationStore } from "../../../stores/animationStore.ts";
import { useGameStore } from "../../../stores/gameStore.ts";
import { usePreferencesStore } from "../../../stores/preferencesStore.ts";
import { buildObjectMap, gameObjectFactory } from "../../../test/factories/gameObjectFactory.ts";
import { buildGameState, buildLegalActionsResult, buildStackEntry } from "../../../test/factories/gameStateFactory.ts";
import { resetStackThroughput } from "../../../utils/stackThroughput.ts";

vi.mock("framer-motion", async (importOriginal) => ({
  ...await importOriginal<typeof FramerMotion>(),
  // Only exit-animation retention is removed: StackDisplay, StackEntry and the copy peel stay real.
  AnimatePresence: ({ children }: { children: ReactNode }) => <>{children}</>,
  useReducedMotion: () => false,
}));
vi.mock("../../../hooks/useCardImage.ts", () => ({
  useCardImage: () => ({ src: "/test-card.png", isLoading: false }),
}));
vi.mock("../../../hooks/useEngineCardData.ts", () => ({
  useEngineCardData: () => null,
  useCardParseDetails: () => null,
  useCardRulings: () => [],
}));
vi.mock("../StackTargetArcs.tsx", () => ({
  StackTargetArcs: () => null,
}));
vi.mock("../../flexlayout/DraggableWidget.tsx", () => ({
  DraggableWidget: ({ children }: { children: ReactNode }) => <div>{children}</div>,
}));

const BOLT = 12;
const REVERBERATE = 15;
const COPY = 20;
const SECOND_COPY = 21;
const BEARS = 150;
// Card ids, shared by the objects of each spell and its copies.
const LIGHTNING_BOLT_CARD = 1;
const REVERBERATE_CARD = 2;
const GRAPESHOT_CARD = 3;

const motionQuery = Object.assign(new EventTarget(), { matches: false });
const happyDomAnimate = HTMLElement.prototype.animate ?? Element.prototype.animate;
const animateDescriptor = Object.getOwnPropertyDescriptor(HTMLElement.prototype, "animate");

interface PeelCall {
  target: HTMLElement;
  frames: Keyframe[];
  options: KeyframeAnimationOptions | number | undefined;
}
/** The hook's own animations, told apart from framer-motion's by the CSS `filter` glow only flights use. */
const peelFlights: PeelCall[] = [];

beforeEach(() => {
  cleanup();
  abandonPendingDispatches();
  useAnimationStore.getState().clearQueue();
  useGameStore.getState().reset();
  resetStackThroughput();
  usePreferencesStore.setState({ animationSpeedMultiplier: 1 });
  motionQuery.matches = false;
  vi.stubGlobal("matchMedia", () => motionQuery);
  peelFlights.length = 0;
  HTMLElement.prototype.animate = function (
    this: HTMLElement,
    frames: Keyframe[] | PropertyIndexedKeyframes | null,
    options?: number | KeyframeAnimationOptions,
  ) {
    const keyframes = Array.isArray(frames) ? frames as Keyframe[] : [];
    if (keyframes.length === 3 && keyframes.every((frame) => typeof frame.filter === "string" && frame.filter.startsWith("drop-shadow("))) {
      peelFlights.push({ target: this, frames: keyframes, options });
      return { cancel: vi.fn() } as unknown as Animation;
    }
    return happyDomAnimate.call(this, frames, options);
  } as unknown as HTMLElement["animate"];
});

afterEach(() => {
  cleanup();
  abandonPendingDispatches();
  useAnimationStore.getState().clearQueue();
  useGameStore.getState().reset();
  resetStackThroughput();
  vi.unstubAllGlobals();
  if (animateDescriptor) Object.defineProperty(HTMLElement.prototype, "animate", animateDescriptor);
  else Reflect.deleteProperty(HTMLElement.prototype, "animate");
});

const boltObject = (id: number, extra: Partial<GameObject> = {}) =>
  gameObjectFactory.withId(id).named("Lightning Bolt").instant().withCost(["Red"]).colored("Red")
    .params({
      card_id: LIGHTNING_BOLT_CARD,
      zone: "Stack",
      abilities: [{ description: "Lightning Bolt deals 3 damage to any target." }],
      ...extra,
    }).build();

const reverberateObject = (id: number) =>
  gameObjectFactory.withId(id).named("Reverberate").instant().withCost(["Red", "Red"]).colored("Red")
    .params({
      card_id: REVERBERATE_CARD,
      zone: "Stack",
      abilities: [{ description: "Copy target instant or sorcery spell. You may choose new targets for the copy." }],
    }).build();

const grapeshotObject = (id: number, extra: Partial<GameObject> = {}) =>
  gameObjectFactory.withId(id).named("Grapeshot").sorcery().withCost(["Red"], 1).colored("Red")
    .params({
      card_id: GRAPESHOT_CARD,
      zone: "Stack",
      abilities: [{ description: "Grapeshot deals 1 damage to any target. Storm" }],
      ...extra,
    }).build();

const bears = gameObjectFactory.withId(BEARS).named("Grizzly Bears").creature(2, 2)
  .params({ display_visible_to_viewer: true }).build();

const spellEntry = (id: number, cardId: number, target: TargetRef, manaSpent: number): StackEntryType =>
  buildStackEntry({
    id,
    source_id: id,
    controller: 0,
    kind: { type: "Spell", data: { card_id: cardId, ability: { targets: [target] }, actual_mana_spent: manaSpent } },
  });

const gameState = (stack: StackEntryType[], objects: GameObject[]): GameState =>
  buildGameState({ stack, objects: buildObjectMap(...objects) });

const snapshot = (state: GameState) => ({
  state,
  legalResult: buildLegalActionsResult(),
  seq: nextSnapshotSeq(),
});

async function receive(state: GameState, events: GameEvent[] = []): Promise<void> {
  await act(async () => {
    await processRemoteUpdate(snapshot(state), events);
  });
}

const copied = (objectId: number, cardId: number, originalId: number): GameEvent => ({
  type: "SpellCopied",
  data: { card_id: cardId, controller: 0, object_id: objectId, original_id: originalId },
});

const cardAt = (id: number) => document.querySelector<HTMLElement>(`[data-stack-entry="${id}"]`)!;

/** Longer than a new flight would need to start: it waits for three still frames. */
const someFrames = async () => {
  for (let i = 0; i < 8; i++) await new Promise(requestAnimationFrame);
};

describe("a copied spell's card on the real stack", () => {
  it("flies copy 20 off Lightning Bolt 12, called on 20 and never on 12, and tags 20 alone", async () => {
    const bolt = spellEntry(BOLT, LIGHTNING_BOLT_CARD, { Player: 1 }, 1);
    const reverberate = spellEntry(REVERBERATE, REVERBERATE_CARD, { Object: BOLT }, 2);
    await receive(gameState([bolt, reverberate], [boltObject(BOLT), reverberateObject(REVERBERATE)]));
    render(<StackDisplay effectiveMultiplayerBoardLayout="focused" />);
    expect(cardAt(BOLT)).toBeInTheDocument();
    expect(cardAt(REVERBERATE)).toBeInTheDocument();

    const copy = spellEntry(COPY, LIGHTNING_BOLT_CARD, { Player: 1 }, 1);
    await receive(
      gameState([bolt, copy], [boltObject(BOLT), boltObject(COPY, { is_token: true })]),
      [copied(COPY, LIGHTNING_BOLT_CARD, BOLT)],
    );

    const original = cardAt(BOLT);
    const copyCard = cardAt(COPY);
    expect(copyCard).toHaveAttribute("data-copy-peel", "waiting");
    await waitFor(() => expect(peelFlights).toHaveLength(1));
    await someFrames();

    expect(peelFlights).toHaveLength(1);
    expect(peelFlights[0].frames).toHaveLength(3);
    expect(peelFlights[0].target).toBe(copyCard);
    expect(peelFlights.map(({ target }) => target)).not.toContain(original);
    expect(within(copyCard).getByTestId("stack-copy-badge")).toHaveTextContent("Copy");
    expect(within(original).queryByTestId("stack-copy-badge")).not.toBeInTheDocument();
    expect(screen.getAllByTestId("stack-copy-badge")).toHaveLength(1);
  });

  it("flies only Grapeshot's first storm copy and tags both copies with different targets", async () => {
    const grapeshot = spellEntry(BOLT, GRAPESHOT_CARD, { Player: 1 }, 2);
    await receive(gameState([grapeshot], [grapeshotObject(BOLT)]));
    render(<StackDisplay effectiveMultiplayerBoardLayout="focused" />);
    expect(cardAt(BOLT)).toBeInTheDocument();

    const first = spellEntry(COPY, GRAPESHOT_CARD, { Player: 1 }, 2);
    const second = spellEntry(SECOND_COPY, GRAPESHOT_CARD, { Object: BEARS }, 2);
    await receive(
      gameState(
        [grapeshot, first, second],
        [
          grapeshotObject(BOLT),
          grapeshotObject(COPY, { is_token: true }),
          grapeshotObject(SECOND_COPY, { is_token: true }),
          bears,
        ],
      ),
      [copied(COPY, GRAPESHOT_CARD, BOLT), copied(SECOND_COPY, GRAPESHOT_CARD, BOLT)],
    );

    const original = cardAt(BOLT);
    const firstCard = cardAt(COPY);
    const secondCard = cardAt(SECOND_COPY);
    expect(firstCard).toHaveAttribute("data-copy-peel", "waiting");
    expect(secondCard).not.toHaveAttribute("data-copy-peel");
    await waitFor(() => expect(peelFlights).toHaveLength(1));
    await someFrames();

    expect(peelFlights).toHaveLength(1);
    expect(peelFlights[0].target).toBe(firstCard);
    expect(peelFlights.map(({ target }) => target)).not.toContain(original);
    expect(secondCard).not.toHaveAttribute("data-copy-peel");
    for (const copyCard of [firstCard, secondCard]) {
      expect(within(copyCard).getByTestId("stack-copy-badge")).toHaveTextContent("Copy");
    }
    expect(screen.getAllByTestId("stack-copy-badge")).toHaveLength(2);
  });
});
