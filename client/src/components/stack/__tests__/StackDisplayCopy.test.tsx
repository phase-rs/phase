import { readFileSync } from "node:fs";
import { dirname, resolve } from "node:path";
import { fileURLToPath } from "node:url";
import type * as FramerMotion from "framer-motion";
import { StrictMode, type ReactNode } from "react";
import { act, cleanup, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import type { GameEvent, GameObject, GameState, StackDisplayGroup, StackEntry as StackEntryType, TargetRef } from "../../../adapter/types.ts";
import { nextSnapshotSeq, unwrapClientGameState } from "../../../adapter/types.ts";
import { stackSlideCue, stackSlideWaitMs } from "../../../animation/boardMotion.ts";
import { StackDisplay } from "../StackDisplay.tsx";
import { abandonPendingDispatches, dispatchActionWithOutcome, processRemoteUpdate } from "../../../game/dispatch.ts";
import { useAnimationStore } from "../../../stores/animationStore.ts";
import { useGameStore } from "../../../stores/gameStore.ts";
import { usePreferencesStore } from "../../../stores/preferencesStore.ts";
import { buildEngineAdapterMock } from "../../../test/factories/engineAdapterFactory.ts";
import { buildObjectMap, gameObjectFactory } from "../../../test/factories/gameObjectFactory.ts";
import { buildGameState, buildLegalActionsResult, buildStackEntry } from "../../../test/factories/gameStateFactory.ts";
import { resetStackThroughput } from "../../../utils/stackThroughput.ts";

const motionState = vi.hoisted(() => ({ reduced: false }));
vi.mock("framer-motion", async (importOriginal) => ({
  ...await importOriginal<typeof FramerMotion>(),
  useReducedMotion: () => motionState.reduced,
}));
const dispatchActionMock = vi.hoisted(() => vi.fn().mockResolvedValue(undefined));
vi.mock("../../../game/dispatch.ts", async (importOriginal) => ({
  ...(await importOriginal<Record<string, unknown>>()),
  dispatchAction: dispatchActionMock,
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
const LATER_COPY = 22;
const BEARS = 150;
// Card ids, shared by the objects of each spell and its copies.
const LIGHTNING_BOLT_CARD = 1;
const REVERBERATE_CARD = 2;
const GRAPESHOT_CARD = 3;
const TRAIN_CARD = 4;
const TRAIN = 40;
const TRAIN_COPY = 41;

const motionQuery = Object.assign(new EventTarget(), { matches: false });
const happyDomAnimate = HTMLElement.prototype.animate ?? Element.prototype.animate;
const animateDescriptor = Object.getOwnPropertyDescriptor(HTMLElement.prototype, "animate");

interface PeelCall {
  target: HTMLElement;
  frames: Keyframe[];
  options: KeyframeAnimationOptions | number | undefined;
  animation: { onfinish: ((event: unknown) => void) | null; cancel: () => void };
}
/** The hook's own animations, told apart from framer-motion's by the CSS `filter` glow only flights use. */
const peelFlights: PeelCall[] = [];

beforeEach(() => {
  cleanup();
  abandonPendingDispatches();
  dispatchActionMock.mockClear();
  useAnimationStore.getState().clearQueue();
  useGameStore.getState().reset();
  resetStackThroughput();
  usePreferencesStore.setState({ animationSpeedMultiplier: 1 });
  motionState.reduced = false;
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
      const animation = { onfinish: null as ((event: unknown) => void) | null, cancel: vi.fn() };
      peelFlights.push({ target: this, frames: keyframes, options, animation });
      return animation as unknown as Animation;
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

const trainObject = (id: number, extra: Partial<GameObject> = {}) =>
  gameObjectFactory.withId(id).named("Train of Thought").sorcery().withCost(["Blue"], 1).colored("Blue")
    .params({
      card_id: TRAIN_CARD,
      zone: "Stack",
      abilities: [{
        description: "Draw a card.",
      }],
      ...extra,
    }).build();

const trainEntry = (id: number, manaSpent = 0): StackEntryType =>
  buildStackEntry({
    id, source_id: id, controller: 0,
    kind: { type: "Spell", data: { card_id: TRAIN_CARD, actual_mana_spent: manaSpent } },
  });

const bears = gameObjectFactory.withId(BEARS).named("Grizzly Bears").creature(2, 2)
  .params({ display_visible_to_viewer: true }).build();

/** The choice of new targets that follows each of a storm's copies. */
const choosingFor = (copyId: number): GameState["waiting_for"] => ({
  type: "CopyRetarget",
  data: { player: 0, copy_id: copyId, target_slots: [] },
});

const spellEntry = (id: number, cardId: number, target: TargetRef, manaSpent: number): StackEntryType =>
  buildStackEntry({
    id,
    source_id: id,
    controller: 0,
    kind: { type: "Spell", data: { card_id: cardId, ability: { targets: [target] }, actual_mana_spent: manaSpent } },
  });

const gameState = (
  stack: StackEntryType[],
  objects: GameObject[],
  extra: Partial<GameState> = {},
  groups: StackDisplayGroup[] = [],
): GameState => {
  const objectMap = buildObjectMap(...objects);
  const details = Object.fromEntries(stack.map((entry) => {
    const object = objectMap[String(entry.id)] ?? objectMap[String(entry.source_id)];
    return [String(entry.id), {
      source_name: object?.name ?? "",
      kind_label: "Spell",
      ...(object?.is_token || object?.is_copy ? { is_copy: true } : {}),
    }];
  }));
  return buildGameState({
    stack,
    objects: objectMap,
    derived: { stack_entry_details: details, ...(groups.length > 0 ? { stack_display_groups: groups } : {}) },
    ...extra,
  });
};

const snapshot = (state: GameState) => ({
  state,
  legalResult: buildLegalActionsResult(),
  seq: nextSnapshotSeq(),
});

function readOptCopyUpdate() {
  const path = resolve(dirname(fileURLToPath(import.meta.url)), "../../../../../fixtures/adapter-contract/stack_copy_identity.json");
  const fixture: { reverberate_copies_opt_copy?: {
    before: unknown;
    after: unknown;
    actor: number;
    events: GameEvent[];
  } } = JSON.parse(readFileSync(path, "utf8"));
  const update = fixture.reverberate_copies_opt_copy;
  if (!update) throw new Error("Regenerate stack_copy_identity.json with PHASE_UPDATE_STACK_COPY_FIXTURE=1");
  return {
    before: unwrapClientGameState(update.before),
    after: unwrapClientGameState(update.after),
    actor: update.actor,
    events: update.events,
  };
}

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

const group = (representative: number, ...member_ids: number[]): StackDisplayGroup => ({
  representative, count: member_ids.length, member_ids,
});

/**
 * Bolt 12, its first copy 20 already on the stack, and a second Reverberate copy
 * 21 arriving at the same target: the engine groups the two copies as
 * `[20, 21]` count 2.
 */
async function secondCopyOnTheStack(wrapper?: typeof StrictMode) {
  const bolt = spellEntry(BOLT, LIGHTNING_BOLT_CARD, { Player: 1 }, 1);
  const first = spellEntry(COPY, LIGHTNING_BOLT_CARD, { Player: 1 }, 1);
  await receive(gameState([bolt, first], [boltObject(BOLT), boltObject(COPY, { is_token: true })]));
  const view = render(<StackDisplay effectiveMultiplayerBoardLayout="focused" />, { wrapper });
  expect(cardAt(COPY)).toBeInTheDocument();

  const boltObject21 = boltObject(SECOND_COPY, { is_token: true });
  const second = spellEntry(SECOND_COPY, LIGHTNING_BOLT_CARD, { Player: 1 }, 1);
  await receive(
    gameState(
      [bolt, first, second],
      [boltObject(BOLT), boltObject(COPY, { is_token: true }), boltObject21],
      {},
      [group(BOLT, BOLT), group(COPY, COPY, SECOND_COPY)],
    ),
    [copied(SECOND_COPY, LIGHTNING_BOLT_CARD, COPY)],
  );
  return { view, bolt, first };
}

const landPeel = async (call: PeelCall) => {
  await act(async () => {
    call.animation.onfinish?.({});
  });
};

/**
 * Train of Thought cast with its replicate cost paid: the cast card stays and
 * its copies arrive together in one update, grouped as the engine sends them.
 */
async function replicatedTrainOfThought(copies: number) {
  await receive(gameState([trainEntry(TRAIN, 2)], [trainObject(TRAIN)]));
  render(<StackDisplay effectiveMultiplayerBoardLayout="focused" />);
  expect(cardAt(TRAIN)).toBeInTheDocument();
  return receiveTrainCopies(copies);
}

async function receiveTrainCopies(copies: number, alreadyOnStack = 0) {
  const copyIds = Array.from({ length: copies }, (_, index) => TRAIN_COPY + index);
  await receive(
    gameState(
      [trainEntry(TRAIN, 2), ...copyIds.map((id) => trainEntry(id))],
      [trainObject(TRAIN), ...copyIds.map((id) => trainObject(id, { is_token: true }))],
      {},
      [group(TRAIN, TRAIN), group(TRAIN_COPY, ...copyIds)],
    ),
    copyIds.slice(alreadyOnStack).map((id) => copied(id, TRAIN_CARD, TRAIN)),
  );
  return copyIds;
}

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
    expect(cardAt(REVERBERATE)).toHaveAttribute("data-stack-departing");
    await waitFor(() => expect(peelFlights).toHaveLength(1));
    expect(cardAt(REVERBERATE)).not.toBeInTheDocument();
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

  it("flies one of Grapeshot's storm copies made over several updates, and the copy of a later effect", async () => {
    const grapeshot = spellEntry(BOLT, GRAPESHOT_CARD, { Player: 1 }, 2);
    const first = spellEntry(COPY, GRAPESHOT_CARD, { Player: 1 }, 2);
    const second = spellEntry(SECOND_COPY, GRAPESHOT_CARD, { Object: BEARS }, 2);
    const later = spellEntry(LATER_COPY, GRAPESHOT_CARD, { Player: 0 }, 2);
    const objects = [grapeshotObject(BOLT), bears];
    await receive(gameState([grapeshot], objects));
    render(<StackDisplay effectiveMultiplayerBoardLayout="focused" />);

    objects.push(grapeshotObject(COPY, { is_token: true }));
    await receive(
      gameState([grapeshot, first], objects, { waiting_for: choosingFor(COPY) }),
      [copied(COPY, GRAPESHOT_CARD, BOLT)],
    );
    await waitFor(() => expect(peelFlights.map(({ target }) => target)).toEqual([cardAt(COPY)]));

    objects.push(grapeshotObject(SECOND_COPY, { is_token: true }));
    await receive(
      gameState([grapeshot, first, second], objects, { waiting_for: choosingFor(SECOND_COPY) }),
      [copied(SECOND_COPY, GRAPESHOT_CARD, BOLT)],
    );
    expect(cardAt(SECOND_COPY)).not.toHaveAttribute("data-copy-peel");
    await someFrames();
    expect(peelFlights).toHaveLength(1);
    for (const id of [COPY, SECOND_COPY]) {
      expect(within(cardAt(id)).getByTestId("stack-copy-badge")).toHaveTextContent("Copy");
    }

    // The storm is done and players have priority; then another effect copies the same spell.
    await receive(gameState([grapeshot, first, second], objects));
    objects.push(grapeshotObject(LATER_COPY, { is_token: true }));
    await receive(
      gameState([grapeshot, first, second, later], objects),
      [copied(LATER_COPY, GRAPESHOT_CARD, BOLT)],
    );
    await waitFor(() => expect(peelFlights.map(({ target }) => target)).toEqual([cardAt(COPY), cardAt(LATER_COPY)]));
  });

  it("does not fly a copy that came while the tab was hidden and is shown after the return", async () => {
    const bolt = spellEntry(BOLT, LIGHTNING_BOLT_CARD, { Player: 1 }, 1);
    const copy = spellEntry(COPY, LIGHTNING_BOLT_CARD, { Player: 0 }, 1);
    const before = gameState([bolt], [boltObject(BOLT)]);
    await receive(before);
    render(<StackDisplay effectiveMultiplayerBoardLayout="focused" />);

    let hidden = false;
    Object.defineProperty(document, "hidden", { configurable: true, get: () => hidden });
    try {
      await act(async () => {
        // The update before is still playing, so the copy's has to wait for it.
        const playing = processRemoteUpdate(snapshot(before), [{ type: "LifeChanged", data: { player_id: 1, amount: -2 } }]);
        hidden = true;
        const waiting = processRemoteUpdate(
          snapshot(gameState([bolt, copy], [boltObject(BOLT), boltObject(COPY, { is_token: true })])),
          [copied(COPY, LIGHTNING_BOLT_CARD, BOLT)],
        );
        hidden = false;
        expect(cardAt(COPY)).toBeNull();
        await Promise.all([playing, waiting]);
      });
      await waitFor(() => expect(cardAt(COPY)).toBeInTheDocument());

      expect(cardAt(COPY)).not.toHaveAttribute("data-copy-peel");
      expect(within(cardAt(COPY)).getByTestId("stack-copy-badge")).toHaveTextContent("Copy");
      await someFrames();
      expect(peelFlights).toHaveLength(0);
    } finally {
      Reflect.deleteProperty(document, "hidden");
    }
  });
});

describe("a copy joining an existing group", () => {
  it("peels the second Reverberate copy off its group and settles the two into one x2 row", async () => {
    await secondCopyOnTheStack();

    const groupCard = cardAt(COPY);
    const copyCard = cardAt(SECOND_COPY);
    expect(copyCard).toBeInTheDocument();
    expect(groupCard).not.toHaveAttribute("data-grouped-ids");
    expect(within(groupCard).queryByText("×2")).not.toBeInTheDocument();
    expect(copyCard).toHaveAttribute("data-copy-peel", "waiting");
    expect(groupCard.compareDocumentPosition(copyCard) & Node.DOCUMENT_POSITION_FOLLOWING).toBeTruthy();

    await waitFor(() => expect(peelFlights).toHaveLength(1));
    expect(peelFlights[0].target).toBe(copyCard);
    await landPeel(peelFlights[0]);

    // Gone where it stood: a leaving row would still be sliding out.
    await act(someFrames);
    expect(cardAt(SECOND_COPY)).not.toBeInTheDocument();
    expect(cardAt(COPY)).toHaveAttribute("data-grouped-ids", `${COPY} ${SECOND_COPY}`);
    expect(within(cardAt(COPY)).getByText("×2")).toBeInTheDocument();
    expect(cardAt(COPY)).not.toHaveAttribute("data-stack-departing");
    expect(peelFlights).toHaveLength(1);
  });

  it("joins at once when the flight is cancelled", async () => {
    await secondCopyOnTheStack();
    await waitFor(() => expect(peelFlights).toHaveLength(1));

    act(() => useAnimationStore.getState().cancelPresentation());

    await waitFor(() => expect(cardAt(SECOND_COPY)).not.toBeInTheDocument());
    expect(cardAt(COPY)).toHaveAttribute("data-grouped-ids", `${COPY} ${SECOND_COPY}`);
    expect(within(cardAt(COPY)).getByText("×2")).toBeInTheDocument();
  });

  it("joins at once when the game is undone", async () => {
    await secondCopyOnTheStack();
    await waitFor(() => expect(peelFlights).toHaveLength(1));

    act(() => useGameStore.setState({ pendingUndoId: 1 }));

    await waitFor(() => expect(cardAt(SECOND_COPY)).not.toBeInTheDocument());
    expect(cardAt(COPY)).toHaveAttribute("data-grouped-ids", `${COPY} ${SECOND_COPY}`);
    expect(within(cardAt(COPY)).getByText("×2")).toBeInTheDocument();
  });

  it.each([
    ["reduced motion", () => { motionState.reduced = true; }],
    ["animation speed 0", () => { usePreferencesStore.setState({ animationSpeedMultiplier: 0 }); }],
  ])("shows the x2 row at once under %s", async (_, before) => {
    before();
    await secondCopyOnTheStack();

    expect(cardAt(SECOND_COPY)).not.toBeInTheDocument();
    expect(cardAt(COPY)).toHaveAttribute("data-grouped-ids", `${COPY} ${SECOND_COPY}`);
    expect(within(cardAt(COPY)).getByText("×2")).toBeInTheDocument();
    await someFrames();
    expect(peelFlights).toHaveLength(0);
  });

  it("does not leave the copy apart after an announcement while the panel was collapsed", async () => {
    const bolt = spellEntry(BOLT, LIGHTNING_BOLT_CARD, { Player: 1 }, 1);
    const first = spellEntry(COPY, LIGHTNING_BOLT_CARD, { Player: 1 }, 1);
    await receive(gameState([bolt, first], [boltObject(BOLT), boltObject(COPY, { is_token: true })]));
    render(<StackDisplay effectiveMultiplayerBoardLayout="focused" />);
    fireEvent.click(screen.getByRole("button", { name: "Collapse stack panel" }));

    const second = spellEntry(SECOND_COPY, LIGHTNING_BOLT_CARD, { Player: 1 }, 1);
    await receive(
      gameState(
        [bolt, first, second],
        [boltObject(BOLT), boltObject(COPY, { is_token: true }), boltObject(SECOND_COPY, { is_token: true })],
        {},
        [group(BOLT, BOLT), group(COPY, COPY, SECOND_COPY)],
      ),
      [copied(SECOND_COPY, LIGHTNING_BOLT_CARD, COPY)],
    );
    expect(cardAt(SECOND_COPY)).toBeNull();

    // The freshness window passes while the pile is unread: the arrival is history.
    await act(async () => {
      await new Promise((resolve) => setTimeout(resolve, 1600));
    });
    fireEvent.click(screen.getByTestId("stack-collapsed-tab"));

    await waitFor(() => expect(cardAt(COPY)).toBeInTheDocument());
    expect(cardAt(SECOND_COPY)).not.toBeInTheDocument();
    expect(cardAt(COPY)).toHaveAttribute("data-grouped-ids", `${COPY} ${SECOND_COPY}`);
    expect(within(cardAt(COPY)).getByText("×2")).toBeInTheDocument();
  });

  it("removes the apart row when the copy is countered before it lands", async () => {
    const { bolt, first } = await secondCopyOnTheStack();
    await waitFor(() => expect(peelFlights).toHaveLength(1));
    expect(cardAt(SECOND_COPY)).toBeInTheDocument();

    await receive(
      gameState(
        [bolt, first],
        [boltObject(BOLT), boltObject(COPY, { is_token: true })],
        {},
        [group(BOLT, BOLT), group(COPY, COPY)],
      ),
    );

    await waitFor(() => expect(cardAt(SECOND_COPY)).not.toBeInTheDocument());
    expect(cardAt(COPY)).toBeInTheDocument();
    expect(within(cardAt(COPY)).queryByText("×2")).not.toBeInTheDocument();
  });

  it("lets a flight that started late finish", async () => {
    await secondCopyOnTheStack();
    await waitFor(() => expect(peelFlights).toHaveLength(1));

    // Longer than an announcement stays fresh.
    await act(async () => {
      await new Promise((resolve) => setTimeout(resolve, 1600));
    });
    expect(cardAt(SECOND_COPY)).toBeInTheDocument();

    await landPeel(peelFlights[0]);
    await waitFor(() => expect(cardAt(SECOND_COPY)).not.toBeInTheDocument());
  });

  it("keeps its row in StrictMode, which takes every new row out and puts it back", async () => {
    await secondCopyOnTheStack(StrictMode);
    await waitFor(() => expect(peelFlights).toHaveLength(1));
    expect(cardAt(SECOND_COPY)).toHaveAttribute("data-copy-peel", "flying");

    await landPeel(peelFlights[0]);
    await waitFor(() => expect(cardAt(SECOND_COPY)).not.toBeInTheDocument());
  });

  it("glides the panel to its new size when the copy joins", async () => {
    await secondCopyOnTheStack();
    await waitFor(() => expect(peelFlights).toHaveLength(1));
    const sized = () => [...document.querySelectorAll<HTMLElement>("[style*='transition']")]
      .filter((element) => element.style.transition.includes("height") && element.style.transition.includes("width"));
    expect(sized()).toHaveLength(0);

    await landPeel(peelFlights[0]);

    expect(sized()).toHaveLength(1);
  });

  it("does not take the focus when a group split for a target choice folds again", async () => {
    motionState.reduced = true;
    const { bolt, first } = await secondCopyOnTheStack();
    const second = spellEntry(SECOND_COPY, LIGHTNING_BOLT_CARD, { Player: 1 }, 1);
    const objects = [boltObject(BOLT), boltObject(COPY, { is_token: true }), boltObject(SECOND_COPY, { is_token: true })];
    const groups = [group(BOLT, BOLT), group(COPY, COPY, SECOND_COPY)];
    const choice = { type: "TargetSelection", data: {
      player: 0, target_slots: [{ legal_targets: [{ Object: COPY }, { Object: SECOND_COPY }], optional: false }],
      selection: { current_slot: 0, current_legal_targets: [{ Object: COPY }, { Object: SECOND_COPY }] },
    } } as unknown as GameState["waiting_for"];
    await receive(gameState([bolt, first, second], objects, { waiting_for: choice }, groups));
    act(() => cardAt(SECOND_COPY).focus());
    expect(cardAt(SECOND_COPY)).toHaveFocus();

    await receive(gameState([bolt, first, second], objects, {}, groups));

    await waitFor(() => expect(cardAt(SECOND_COPY)).not.toBeInTheDocument());
    expect(cardAt(COPY)).toHaveAttribute("data-grouped-ids", `${COPY} ${SECOND_COPY}`);
    expect(cardAt(COPY)).not.toHaveFocus();
  });

  it("moves focus from the apart row to the group row when it joins", async () => {
    await secondCopyOnTheStack();
    cardAt(SECOND_COPY).focus();
    expect(cardAt(SECOND_COPY)).toHaveFocus();
    await waitFor(() => expect(peelFlights).toHaveLength(1));

    await landPeel(peelFlights[0]);

    await waitFor(() => expect(cardAt(SECOND_COPY)).not.toBeInTheDocument());
    await waitFor(() => expect(cardAt(COPY)).toHaveFocus());
  });
});

describe("a click while a copy flies", () => {
  const bothTargets = {
    type: "TargetSelection",
    data: {
      player: 0,
      target_slots: [{ legal_targets: [{ Object: BOLT }, { Object: COPY }], optional: false }],
      selection: { current_slot: 0, current_legal_targets: [{ Object: BOLT }, { Object: COPY }] },
    },
  } as unknown as GameState["waiting_for"];

  async function flyingCopy() {
    const bolt = spellEntry(BOLT, LIGHTNING_BOLT_CARD, { Player: 1 }, 1);
    const extra = { waiting_for: bothTargets, turn_decision_controller: 0 };
    await receive(gameState([bolt], [boltObject(BOLT)], extra));
    render(<StackDisplay effectiveMultiplayerBoardLayout="focused" />);
    const original = cardAt(BOLT);

    const copy = spellEntry(COPY, LIGHTNING_BOLT_CARD, { Player: 1 }, 1);
    await receive(
      gameState([bolt, copy], [boltObject(BOLT), boltObject(COPY, { is_token: true })], extra),
      [copied(COPY, LIGHTNING_BOLT_CARD, BOLT)],
    );
    const copyCard = cardAt(COPY);
    await waitFor(() => expect(copyCard).toHaveAttribute("data-copy-peel", "flying"));
    // What the browser finds at a point, with the copy no longer letting the mouse through.
    const top = { element: copyCard as Element };
    document.elementFromPoint = () => copyCard.hasAttribute("data-copy-peel") ? original : top.element;
    return { original, copyCard, top };
  }
  afterEach(() => { Reflect.deleteProperty(document, "elementFromPoint"); });
  const press = (card: Element) => fireEvent.pointerDown(card, { clientX: 150, clientY: 150, pointerId: 1 });
  const click = (card: Element, detail = 1) => fireEvent.click(card, { clientX: 150, clientY: 150, detail });
  const chose = (id: number) => ({ type: "ChooseTarget", data: { target: { Object: id } } });

  it("drops a click on the original where the copy is seen, and only there", async () => {
    const { original, copyCard, top } = await flyingCopy();

    press(original);
    click(original);
    // A click whose press came before the flight.
    click(original);
    expect(dispatchActionMock).not.toHaveBeenCalled();
    expect(copyCard).toHaveAttribute("data-copy-peel", "flying");

    top.element = original;
    press(original);
    click(original);
    expect(dispatchActionMock).toHaveBeenCalledExactlyOnceWith(chose(BOLT));

    dispatchActionMock.mockClear();
    top.element = copyCard;
    click(original, 0);
    expect(dispatchActionMock).toHaveBeenCalledExactlyOnceWith(chose(BOLT));

    await landPeel(peelFlights[0]);
    dispatchActionMock.mockClear();
    press(copyCard);
    click(copyCard);
    expect(dispatchActionMock).toHaveBeenCalledExactlyOnceWith(chose(COPY));
  });

  it("leaves a button drawn above the copy its click", async () => {
    const { top } = await flyingCopy();
    const button = document.createElement("button");
    const pressed = vi.fn();
    button.addEventListener("click", pressed);
    document.body.append(button);
    top.element = button;

    press(button);
    click(button);

    expect(pressed).toHaveBeenCalledTimes(1);
    button.remove();
  });

  it("drops the click of a press on the copy that ends after the landing, and no later one", async () => {
    const { original } = await flyingCopy();

    press(original);
    await landPeel(peelFlights[0]);
    click(original);
    expect(dispatchActionMock).not.toHaveBeenCalled();

    click(original);
    expect(dispatchActionMock).toHaveBeenCalledExactlyOnceWith(chose(BOLT));
  });

  it("forgets a press held at the landing that ended without a click", async () => {
    const { original } = await flyingCopy();

    press(original);
    await landPeel(peelFlights[0]);
    press(original);
    click(original);

    expect(dispatchActionMock).toHaveBeenCalledExactlyOnceWith(chose(BOLT));
  });

  it("drops no click after a cancelled flight", async () => {
    const { original, copyCard } = await flyingCopy();

    act(() => useAnimationStore.getState().cancelPresentation());
    expect(copyCard).not.toHaveAttribute("data-copy-peel");
    click(original);

    expect(dispatchActionMock).toHaveBeenCalledExactlyOnceWith(chose(BOLT));
  });
});

describe("a copy arriving with the animations off", () => {
  it("shows a fresh stack of 100 entries as two visible rows without a peel", async () => {
    await receive(gameState([trainEntry(TRAIN, 2)], [trainObject(TRAIN)]));
    render(<StackDisplay effectiveMultiplayerBoardLayout="focused" />);
    await receiveTrainCopies(99);
    const expectVisibleGroup = () => {
      expect(screen.getAllByTestId("stack-copy-badge")).toHaveLength(1);
      expect(within(cardAt(TRAIN_COPY)).getByTestId("stack-copy-badge")).toBeInTheDocument();
      expect(within(cardAt(TRAIN_COPY)).getByText("×99")).toBeInTheDocument();
      // The row, not the badge: the panel around it is still fading in.
      expect(cardAt(TRAIN_COPY)).toHaveStyle({ opacity: "1" });
      expect(document.querySelector("[data-copy-peel]")).toBeNull();
      expect(peelFlights).toHaveLength(0);
    };
    expectVisibleGroup();
    await act(someFrames);
    expectVisibleGroup();
  });

  it("lands an active peel at once when the stack reaches 100 entries", async () => {
    const [copy] = await replicatedTrainOfThought(2);
    await waitFor(() => expect(peelFlights).toHaveLength(1));
    expect(cardAt(copy)).toHaveAttribute("data-copy-peel", "flying");

    await receiveTrainCopies(99, 2);

    expect(peelFlights[0].animation.cancel).toHaveBeenCalled();
    expect(document.querySelector("[data-copy-peel]")).toBeNull();
    expect(within(cardAt(copy)).getByText("×99")).toBeInTheDocument();
    expect(cardAt(copy)).toHaveStyle({ opacity: "1" });
    await act(someFrames);
    expect(peelFlights).toHaveLength(1);
  });

  it("stays in its group when motion comes on just after", async () => {
    usePreferencesStore.setState({ animationSpeedMultiplier: 0 });
    await secondCopyOnTheStack();
    expect(cardAt(SECOND_COPY)).not.toBeInTheDocument();
    expect(cardAt(COPY)).toHaveAttribute("data-grouped-ids", `${COPY} ${SECOND_COPY}`);

    await act(async () => {
      await new Promise((resolve) => setTimeout(resolve, 200));
    });
    usePreferencesStore.setState({ animationSpeedMultiplier: 1 });
    await someFrames();

    expect(cardAt(SECOND_COPY)).not.toBeInTheDocument();
    expect(cardAt(COPY)).toHaveAttribute("data-grouped-ids", `${COPY} ${SECOND_COPY}`);
    expect(within(cardAt(COPY)).getByText("×2")).toBeInTheDocument();
    expect(peelFlights).toHaveLength(0);
  });
});

describe("a copy replacing its resolving spell", () => {
  it.each(["local", "remote"])("keeps Reverberate's slot for the arriving Opt copy through %s dispatch", async (path) => {
    const { before, after, actor, events } = readOptCopyUpdate();
    const resolving = before.stack.at(-1)!.id;
    const arriving = after.stack.at(-1)!.id;
    const pass = { type: "PassPriority" } as const;
    await receive(before);
    const next = snapshot(after);
    const adapter = path === "local" ? buildEngineAdapterMock(before, {
      submitAction: vi.fn().mockResolvedValue({ events }),
      getSnapshot: vi.fn().mockResolvedValue(next),
    }) : null;
    useGameStore.setState({ adapter, gameMode: "ai", aiSeatIds: [] });
    usePreferencesStore.setState({
      showOwnerPrintings: false,
      pacingMultipliers: usePreferencesStore.getInitialState().pacingMultipliers,
    });
    render(<StackDisplay effectiveMultiplayerBoardLayout="focused" />);
    const panel = screen.getByTestId("stack-panel");
    const rect = vi.spyOn(panel, "getBoundingClientRect").mockReturnValue(new DOMRect(200, 100, 240, 400));
    const slotTop = cardAt(resolving).style.top;
    const panelHeight = Number.parseFloat(panel.style.height);
    expect(panelHeight).toBeGreaterThan(0);
    expect(cardAt(arriving)).toBeNull();
    const pre = useGameStore.getState().gameState;
    const departure = events.find((event) => event.type === "ZoneChanged"
      && event.data.object_id === resolving && event.data.from === "Stack");
    expect(departure).toBeDefined();

    vi.useFakeTimers({ toFake: ["setTimeout", "clearTimeout"] });
    try {
      let run: Promise<unknown>;
      await act(async () => {
        run = path === "local" ? dispatchActionWithOutcome(pass, actor) : processRemoteUpdate(next, events);
      });
      const resolvingStep = () => {
        const step = useAnimationStore.getState().activeStep;
        return step?.effects.some(({ event }) => event === departure) ? step : null;
      };
      for (let elapsed = 0; !resolvingStep() && elapsed < 2000; elapsed += 16) {
        await act(async () => { await vi.advanceTimersByTimeAsync(16); });
      }
      const step = resolvingStep();
      expect(step, "the director is presenting Reverberate's departure").not.toBeNull();
      const cue = stackSlideCue(step!.effects)!;
      expect(cue.delta).toBe(-1);

      // Sample when a shrink would have taken effect, while the old board is still live.
      const slideWait = stackSlideWaitMs(step!);
      await act(async () => { await vi.advanceTimersByTimeAsync(cue.delay * cue.pacing); });
      expect(useGameStore.getState().gameState).toBe(pre);
      expect(Number.parseFloat(panel.style.height), "the arriving copy keeps the top slot reserved").toBe(panelHeight);
      expect(slideWait).toBe(0);

      // A single large advance can run the entire departure before React paints the copy.
      for (let elapsed = 0; !cardAt(arriving) && elapsed < 2000; elapsed += 16) {
        await act(async () => { await vi.advanceTimersByTimeAsync(16); });
      }
      const departing = cardAt(resolving);
      const copy = cardAt(arriving);
      expect(departing).toHaveAttribute("data-stack-departing");
      expect(copy).toHaveAttribute("data-copy-peel", "waiting");
      // Capture the boundary synchronously: by the next poll both rows can have finished.
      const exits: boolean[] = [];
      const remove = copy.removeAttribute.bind(copy);
      vi.spyOn(copy, "removeAttribute").mockImplementation((name) => {
        if (name === "data-copy-peel" && copy.getAttribute(name) === "waiting") exits.push(departing.isConnected);
        remove(name);
      });
      const copiedOpt = events.find((event) => event.type === "SpellCopied" && event.data.object_id === arriving);
      if (copiedOpt?.type !== "SpellCopied") throw new Error("Missing Opt copy event");
      const source = cardAt(copiedOpt.data.original_id);
      // Give the real source a distinct origin in the layoutless DOM.
      vi.spyOn(source, "getBoundingClientRect").mockReturnValue(new DOMRect(20, 90, 80, 120));
      vi.spyOn(copy, "getBoundingClientRect").mockReturnValue(new DOMRect(20, 10, 80, 120));
      await act(async () => { await vi.advanceTimersByTimeAsync(2000); });
      expect(useGameStore.getState().lastCommittedSeq).toBe(next.seq);
      const outcome = await run!;
      if (adapter) {
        expect(adapter.submitAction).toHaveBeenCalledExactlyOnceWith(pass, actor);
        expect(outcome).toMatchObject({ status: "applied" });
      }
      // Motion's exit and the peel's frame loop run on the real animation clock.
      vi.useRealTimers();
      await waitFor(() => {
        expect(cardAt(resolving)).not.toBeInTheDocument();
        expect(cardAt(arriving)).toHaveAttribute("data-copy-peel", "flying");
      });
      expect(exits, "Reverberate was gone when the copy left waiting").toEqual([false]);
      expect(peelFlights).toHaveLength(1);
      expect(peelFlights[0].target).toBe(copy);
      expect(peelFlights[0].frames[0].translate).toBe("0px 80px");
      expect(cardAt(arriving).style.top).toBe(slotTop);
      expect(Number.parseFloat(panel.style.height)).toBe(panelHeight);
      expect(within(cardAt(arriving)).getByTestId("stack-next-badge")).toBeInTheDocument();
    } finally {
      act(abandonPendingDispatches);
      vi.useRealTimers();
      rect.mockRestore();
    }
  });
});

describe("Twinning Staff copies joining Train of Thought's existing copies", () => {
  it("reserves one row for Opt while the middle Train of Thought copy is flying", async () => {
    await replicatedTrainOfThought(2);
    await waitFor(() => expect(peelFlights).toHaveLength(1));
    await landPeel(peelFlights[0]);
    const [first, , flying, top] = await receiveTrainCopies(4, 2);
    await waitFor(() => expect(peelFlights).toHaveLength(2));
    expect(cardAt(flying)).toHaveAttribute("data-copy-peel", "flying");
    const liveRows = () => [...document.querySelectorAll("[data-stack-entry]:not([data-stack-departing])")];
    const trainRows = [TRAIN, first, flying, top].map(cardAt);
    expect(liveRows()).toEqual(trainRows);

    const pile = cardAt(TRAIN).parentElement!;
    const pileHeight = Number.parseFloat(pile.style.height);
    const cardHeight = () => Number.parseFloat(cardAt(TRAIN).querySelector<HTMLElement>(":scope > .overflow-hidden")!.style.height);
    const pilePadding = pileHeight - cardHeight() - Number.parseFloat(cardAt(top).style.top);
    const rowHeight = Number.parseFloat(cardAt(top).style.top) - Number.parseFloat(cardAt(flying).style.top);
    expect(rowHeight).toBeGreaterThan(0);
    const opt = 90;
    const optCard = 5;
    const cast: GameEvent = { type: "SpellCast", data: { object_id: opt, card_id: optCard, controller: 0 } };
    const pre = useGameStore.getState().gameState!;
    const next = snapshot(gameState(
      [...pre.stack, buildStackEntry({
        id: opt, source_id: opt, controller: 0,
        kind: { type: "Spell", data: { card_id: optCard, actual_mana_spent: 1 } },
      })],
      [...Object.values(pre.objects), gameObjectFactory.withId(opt).named("Opt").instant()
        .params({ card_id: optCard, zone: "Stack" }).build()],
      {},
      [...pre.derived!.stack_display_groups!, group(opt, opt)],
    ));

    const originalRect = HTMLElement.prototype.getBoundingClientRect;
    const rect = vi.spyOn(HTMLElement.prototype, "getBoundingClientRect").mockImplementation(function (this: HTMLElement) {
      return this.getAttribute("data-testid") === "stack-panel"
        ? new DOMRect(200, 100, 240, 400)
        : originalRect.call(this);
    });
    vi.useFakeTimers({ toFake: ["setTimeout", "clearTimeout"] });
    try {
      // Stage the next snapshot without committing it, so only the reservation can add room.
      act(() => {
        const animation = useAnimationStore.getState();
        animation.setAnimationNewState(next.state);
        animation.enqueueSteps([{ effects: [{ event: cast, duration: 0, boardFlightPacing: 1 }], duration: 0 }], next.seq);
      });
      const step = useAnimationStore.getState().activeStep!;
      expect(stackSlideWaitMs(step)).toBe(340);
      expect(Number.parseFloat(pile.style.height)).toBe(pileHeight);
      act(() => { vi.advanceTimersByTime(160); });
      expect(Number.parseFloat(pile.style.height)).toBe(pileHeight + rowHeight);
      expect(liveRows()).toEqual(trainRows);
      expect(cardAt(flying)).toHaveAttribute("data-copy-peel", "flying");

      await landPeel(peelFlights[1]);
      expect(liveRows()).toEqual([TRAIN, first].map(cardAt));
      const groupedTop = Number.parseFloat(cardAt(first).style.top);
      const groupedRowHeight = groupedTop - Number.parseFloat(cardAt(TRAIN).style.top);
      expect(Number.parseFloat(pile.style.height)).toBe(cardHeight() + groupedTop + pilePadding + groupedRowHeight);
    } finally {
      rect.mockRestore();
      vi.useRealTimers();
    }
  });

  it("keeps two rows reserved when the lower copy lands during the upper copy's battlefield resolution", async () => {
    const original: GameObject = { ...bears, zone: "Stack" };
    const lower = { ...original, id: COPY, is_token: true };
    const upper = { ...original, id: SECOND_COPY, is_token: true };
    const entry = (id: number) => buildStackEntry({
      id, source_id: id, controller: 0,
      kind: { type: "Spell", data: { card_id: BEARS, actual_mana_spent: 0 } },
    });
    const originalEntry = entry(BEARS);
    const lowerEntry = entry(lower.id);
    await receive(gameState([originalEntry], [original]));
    render(<StackDisplay effectiveMultiplayerBoardLayout="focused" />);
    await receive(gameState(
      [originalEntry, lowerEntry, entry(upper.id)],
      [original, lower, upper],
      {},
      [group(BEARS, BEARS), group(lower.id, lower.id, upper.id)],
    ), [copied(lower.id, BEARS, BEARS), copied(upper.id, BEARS, BEARS)]);
    await waitFor(() => expect(peelFlights.map(({ target }) => target)).toEqual([cardAt(lower.id)]));
    expect(cardAt(lower.id)).toHaveAttribute("data-copy-peel", "flying");

    const panel = screen.getByTestId("stack-panel");
    const pile = cardAt(BEARS).parentElement!;
    const liveRows = () => [...pile.querySelectorAll("[data-stack-entry]:not([data-stack-departing])")];
    expect(liveRows()).toEqual([BEARS, lower.id, upper.id].map(cardAt));
    const height = (element: HTMLElement) => Number.parseFloat(element.style.height);
    const cardHeight = () => height(cardAt(BEARS).querySelector<HTMLElement>(":scope > .overflow-hidden")!);
    const top = (id: number) => Number.parseFloat(cardAt(id).style.top);
    const rowHeight = () => top(lower.id) - top(BEARS);
    expect(rowHeight()).toBeGreaterThan(0);
    const threeRowHeight = cardHeight() + top(upper.id) - top(BEARS);
    const panelPadding = height(panel) - threeRowHeight;
    const pilePadding = height(pile) - threeRowHeight;

    const pre = useGameStore.getState().gameState;
    const next = snapshot(gameState(
      [originalEntry, lowerEntry],
      [original, lower, { ...upper, zone: "Battlefield" }],
      { battlefield: [upper.id] },
      [group(BEARS, BEARS), group(lower.id, lower.id)],
    ));
    const resolve: GameEvent = { type: "ZoneChanged", data: { object_id: upper.id, from: "Stack", to: "Battlefield" } };
    const originalRect = HTMLElement.prototype.getBoundingClientRect;
    const rect = vi.spyOn(HTMLElement.prototype, "getBoundingClientRect").mockImplementation(function (this: HTMLElement) {
      return this === panel ? new DOMRect(200, 100, 240, 400) : originalRect.call(this);
    });
    vi.useFakeTimers({ toFake: ["setTimeout", "clearTimeout"] });
    try {
      act(() => {
        const animation = useAnimationStore.getState();
        animation.setAnimationNewState(next.state);
        animation.enqueueSteps([{ effects: [{ event: resolve, duration: 0, boardFlightPacing: 1 }], duration: 0 }], next.seq);
      });
      const step = useAnimationStore.getState().activeStep!;
      expect(stackSlideWaitMs(step)).toBe(300);
      act(() => { vi.advanceTimersByTime(120); });
      expect(height(panel)).toBe(cardHeight() + rowHeight() + panelPadding);
      expect(cardAt(lower.id)).toHaveAttribute("data-copy-peel", "flying");

      await landPeel(peelFlights[0]);
      expect(useGameStore.getState().gameState).toBe(pre);
      expect(liveRows()).toEqual([BEARS, lower.id].map(cardAt));
      expect(cardAt(lower.id)).toHaveAttribute("data-grouped-ids", `${lower.id} ${upper.id}`);
      expect(rowHeight()).toBeGreaterThan(0);
      const twoRowHeight = cardHeight() + rowHeight();
      expect(height(panel)).toBe(twoRowHeight + panelPadding);
      expect(height(pile)).toBe(twoRowHeight + pilePadding);
    } finally {
      rect.mockRestore();
      vi.useRealTimers();
    }
  });

  it.each([
    { below: 1, above: 1 },
    { below: 1, above: 2 },
    { below: 2, above: 1 },
  ])("keeps $below settled below and $above new above the flying copy in stack order", async ({ below, above }) => {
    const [first] = await replicatedTrainOfThought(below);
    await waitFor(() => expect(peelFlights).toHaveLength(1));
    await landPeel(peelFlights[0]);
    const total = below + 1 + above;
    const copyIds = await receiveTrainCopies(total, below);
    const flying = copyIds[below];
    const top = copyIds[below + 1];
    const liveRows = () => [...document.querySelectorAll("[data-stack-entry]:not([data-stack-departing])")];
    const expectSplitRows = () => {
      expect(liveRows()).toEqual([TRAIN, first, flying, top].map(cardAt));
      expect(screen.getAllByTestId("stack-next-badge")).toEqual([within(cardAt(top)).getByTestId("stack-next-badge")]);
      for (const ids of [copyIds.slice(0, below), copyIds.slice(below + 1)]) {
        const row = cardAt(ids[0]);
        if (ids.length > 1) {
          expect(row).toHaveAttribute("data-grouped-ids", ids.join(" "));
          expect(within(row).getByTestId("stack-group-count")).toHaveTextContent("×2");
        } else {
          expect(row).not.toHaveAttribute("data-grouped-ids");
          expect(within(row).queryByTestId("stack-group-count")).not.toBeInTheDocument();
        }
      }
    };

    expect(cardAt(flying)).toHaveAttribute("data-copy-peel", "waiting");
    expectSplitRows();
    await waitFor(() => expect(peelFlights).toHaveLength(2));
    expect(peelFlights[1].target).toBe(cardAt(flying));
    expect(cardAt(flying)).toHaveAttribute("data-copy-peel", "flying");
    expectSplitRows();
    act(() => cardAt(top).focus());
    expect(cardAt(top)).toHaveFocus();

    await landPeel(peelFlights[1]);
    await waitFor(() => expect(screen.getAllByTestId("stack-next-badge")).toEqual([within(cardAt(first)).getByTestId("stack-next-badge")]));
    expect(liveRows()).toEqual([TRAIN, first].map(cardAt));
    expect(cardAt(first)).toHaveAttribute("data-grouped-ids", copyIds.join(" "));
    expect(within(cardAt(first)).getByTestId("stack-group-count")).toHaveTextContent(`×${total}`);
    expect(cardAt(first)).toHaveFocus();
  });
});

describe("several copies of one spell arriving together", () => {
  it("flies the representative copy alone and joins the rest once it lands", async () => {
    const [copy, rest] = await replicatedTrainOfThought(2);

    expect(cardAt(copy)).toHaveAttribute("data-copy-peel", "waiting");
    expect(cardAt(rest)).toBeInTheDocument();
    expect(cardAt(rest)).not.toHaveAttribute("data-copy-peel");
    expect(cardAt(TRAIN).compareDocumentPosition(cardAt(copy)) & Node.DOCUMENT_POSITION_FOLLOWING).toBeTruthy();
    expect(cardAt(copy).compareDocumentPosition(cardAt(rest)) & Node.DOCUMENT_POSITION_FOLLOWING).toBeTruthy();

    await waitFor(() => expect(peelFlights.map(({ target }) => target)).toEqual([cardAt(copy)]));
    expect(cardAt(copy)).toHaveAttribute("data-copy-peel", "flying");
    await landPeel(peelFlights[0]);
    await act(someFrames);

    expect(cardAt(rest)).not.toBeInTheDocument();
    expect(cardAt(TRAIN)).toBeInTheDocument();
    expect(cardAt(copy)).toHaveAttribute("data-grouped-ids", `${copy} ${rest}`);
    expect(within(cardAt(copy)).getByText("×2")).toBeInTheDocument();
    expect(peelFlights).toHaveLength(1);
  });

  it("hands the rest row's focus to the flying copy's row when it joins", async () => {
    const [copy, rest] = await replicatedTrainOfThought(2);
    cardAt(rest).focus();
    expect(cardAt(rest)).toHaveFocus();

    await waitFor(() => expect(peelFlights).toHaveLength(1));
    await landPeel(peelFlights[0]);

    await waitFor(() => expect(cardAt(rest)).not.toBeInTheDocument());
    await waitFor(() => expect(cardAt(copy)).toHaveFocus());
  });

  it("groups three copies: the rest shows x2, then the whole x3 after landing", async () => {
    const [copy, rest, more] = await replicatedTrainOfThought(3);

    expect(cardAt(rest)).toBeInTheDocument();
    expect(cardAt(more)).not.toBeInTheDocument();
    expect(cardAt(rest)).toHaveAttribute("data-grouped-ids", `${rest} ${more}`);
    expect(within(cardAt(rest)).getByText("×2")).toBeInTheDocument();

    await waitFor(() => expect(peelFlights).toHaveLength(1));
    await landPeel(peelFlights[0]);
    await act(someFrames);

    expect(cardAt(rest)).not.toBeInTheDocument();
    expect(cardAt(copy)).toHaveAttribute("data-grouped-ids", `${copy} ${rest} ${more}`);
    expect(within(cardAt(copy)).getByText("×3")).toBeInTheDocument();
  });

  it("shows one x2 row at once with animations off", async () => {
    usePreferencesStore.setState({ animationSpeedMultiplier: 0 });
    const [copy, rest] = await replicatedTrainOfThought(2);

    expect(cardAt(rest)).not.toBeInTheDocument();
    expect(cardAt(copy)).toHaveAttribute("data-grouped-ids", `${copy} ${rest}`);
    expect(within(cardAt(copy)).getByText("×2")).toBeInTheDocument();
    await someFrames();
    expect(peelFlights).toHaveLength(0);
  });

  it("joins the copies into one row when the game is undone during the flight", async () => {
    const [copy, rest] = await replicatedTrainOfThought(2);
    await waitFor(() => expect(peelFlights).toHaveLength(1));
    expect(cardAt(rest)).toBeInTheDocument();

    act(() => useGameStore.setState({ pendingUndoId: 1 }));

    await waitFor(() => expect(cardAt(rest)).not.toBeInTheDocument());
    expect(cardAt(TRAIN)).toBeInTheDocument();
    expect(cardAt(copy)).toHaveAttribute("data-grouped-ids", `${copy} ${rest}`);
    expect(within(cardAt(copy)).getByText("×2")).toBeInTheDocument();
  });
});
