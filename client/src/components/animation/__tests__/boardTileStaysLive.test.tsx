import { readFileSync } from "node:fs";
import { join } from "node:path";

import { act, cleanup, fireEvent, render } from "@testing-library/react";
import type { ReactNode } from "react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import type { GameEvent, GameObject, ObjectId, TargetRef } from "../../../adapter/types.ts";
import { faceKey, LANDING_ATTRIBUTE, TURNING_ATTRIBUTE, UNPAINTED_ATTRIBUTE } from "../../../animation/cardTurn.ts";
import { cancelPresentationTails } from "../../../animation/presentationTail.ts";
import { dispatchAction } from "../../../game/dispatch.ts";
import { useAnimationStore } from "../../../stores/animationStore.ts";
import { useGameStore } from "../../../stores/gameStore.ts";
import { useMultiplayerStore } from "../../../stores/multiplayerStore.ts";
import { usePreferencesStore } from "../../../stores/preferencesStore.ts";
import { useUiStore } from "../../../stores/uiStore.ts";
import { gameObjectFactory } from "../../../test/factories/gameObjectFactory.ts";
import {
  buildTargetSelectionProgress,
  buildTargetSelectionSlot,
  buildTriggerTargetSelectionWaitingFor,
  gameStateFactory,
} from "../../../test/factories/gameStateFactory.ts";
import { GameBoard } from "../../board/GameBoard.tsx";
import { CardTurnLayer } from "../CardTurnLayer.tsx";
import { MeldForgeAnimation } from "../MeldForgeAnimation.tsx";

/*
 * A card that turns or lands stays a live card: the real `GameBoard` and
 * `PermanentCard`, with the picture of the new face slow to load. The test DOM
 * lays nothing out, so what a real pointer hits is checked in
 * `e2e/meldClickTarget.spec.ts`.
 */

vi.mock("../../../game/dispatch.ts", () => ({
  dispatchAction: vi.fn(),
  dispatchActionWithOutcome: vi.fn(async () => ({ status: "applied" })),
  dispatchInteraction: vi.fn(),
}));
vi.mock("../../../hooks/useCardImage.ts", () => ({
  useCardBackImage: () => ({ src: "/back.png", isLoading: false }),
  useCardImage: (name: string) => ({ src: name ? `/${name}.png` : null, isLoading: false, advanceFailedSource: () => {} }),
}));
vi.mock("../../../hooks/useEngineCardData.ts", () => ({
  useEngineCardData: () => null,
  useLocalizedCardName: (name: string | null) => name,
}));
vi.mock("../../board/OpponentSeatHeader.tsx", () => ({ OpponentSeatHeader: () => null }));
vi.mock("../../board/ArchenemyPanel.tsx", () => ({ ArchenemyPanel: () => null }));
vi.mock("../../board/CombatLine.tsx", () => ({ CombatLine: () => null }));
vi.mock("../../board/PlanechasePanel.tsx", () => ({ PlanechasePanel: () => null }));
vi.mock("../../flexlayout/DraggableWidget.tsx", () => ({
  DraggableWidget: ({ children }: { children: ReactNode }) => <>{children}</>,
}));
vi.mock("../../hand/OpponentHand.tsx", () => ({ OpponentHand: () => null }));
vi.mock("../../zone/ExilePile.tsx", () => ({ ExilePile: () => null }));
vi.mock("../../zone/GraveyardPile.tsx", () => ({ GraveyardPile: () => null }));
vi.mock("../../zone/LibraryPile.tsx", () => ({ LibraryPile: () => null }));

// Motion drives its own Web Animations; these cases record only the layers'.
vi.mock("framer-motion", async () => {
  const actual = await vi.importActual<typeof import("framer-motion")>("framer-motion");
  const { createElement } = await vi.importActual<typeof import("react")>("react");
  const div = ({ initial: _initial, animate: _animate, transition: _transition, onAnimationComplete: _done, layoutId, ...props }:
    Record<string, unknown>) => createElement("div", { ...props, "data-layout-id": layoutId });
  const motion = new Proxy(actual.motion, {
    get: (target, key) => (key === "div" ? div : Reflect.get(target, key)),
  });
  return { ...actual, motion, useReducedMotion: () => false };
});

interface Played {
  element: HTMLElement;
  animation: { onfinish: (() => void) | null; cancel: () => void; finished: Promise<void> };
}
let played: Played[] = [];

const originals = ["animate", "decode"].map((key) => {
  const target = key === "animate" ? HTMLElement.prototype : HTMLImageElement.prototype;
  return { target, key, descriptor: Object.getOwnPropertyDescriptor(target, key) };
});

const css = readFileSync(join(__dirname, "../../../index.css"), "utf8");

/** Whether `index.css` hides this part of a tile that carries `attribute`. */
function hiddenBy(attribute: string, part: Element): boolean {
  const excepted = new RegExp(`^\\[${attribute}\\] > :not\\(([^)]*)\\) \\{\\s*opacity: 0 !important;`, "m").exec(css)![1];
  return part.parentElement!.hasAttribute(attribute)
    && !excepted.split(",").some((selector) => part.matches(selector.trim()));
}

const tile = (id: ObjectId) => document.querySelector<HTMLElement>(`[data-permanent-card="${id}"]`)!;
const outline = (id: ObjectId) => tile(id).querySelector<HTMLElement>(":scope > [data-card-affordance-highlight]")!;
const copy = (id: ObjectId) => tile(id).querySelector<HTMLElement>(":scope > .card-turn-copy");

async function pass(ms: number) {
  await act(() => vi.advanceTimersByTimeAsync(ms));
}

async function arrive(id: ObjectId) {
  const picture = [...tile(id).querySelectorAll("img")].find((image) => !image.closest(".card-turn-copy"))!;
  await act(async () => { fireEvent.load(picture); });
}

function show(objects: GameObject[], extra: { targets?: ObjectId[]; events?: GameEvent[]; seq?: number } = {}) {
  const legal: TargetRef[] = (extra.targets ?? []).map((Object) => ({ Object }));
  const board = gameStateFactory.withPlayers(0, 1).activePlayer(0).withObjects(...objects).build();
  const waitingFor = legal.length > 0
    ? buildTriggerTargetSelectionWaitingFor({
        data: {
          player: 0,
          target_slots: [buildTargetSelectionSlot({ legal_targets: legal })],
          selection: buildTargetSelectionProgress({ current_legal_targets: legal }),
        },
      })
    : board.waiting_for;
  act(() => {
    useGameStore.setState({
      gameState: { ...board, waiting_for: waitingFor }, waitingFor, legalActions: [], legalActionsByObject: {},
      viewerInteraction: null, events: extra.events ?? [], eventsPresented: extra.events !== undefined,
      lastCommittedSeq: extra.seq ?? 0,
    });
  });
}

const boardView = <GameBoard effectiveMultiplayerBoardLayout="focused" oppHud={<div />} playerHud={<div />} />;

function expectChooses(id: ObjectId) {
  vi.mocked(dispatchAction).mockClear();
  fireEvent.click(tile(id));
  expect(dispatchAction).toHaveBeenCalledExactlyOnceWith({ type: "ChooseTarget", data: { target: { Object: id } } });
}

beforeEach(() => {
  vi.useFakeTimers({
    toFake: ["setTimeout", "clearTimeout", "requestAnimationFrame", "cancelAnimationFrame", "performance"],
  });
  vi.stubGlobal("ResizeObserver", class {
    observe() {}
    unobserve() {}
    disconnect() {}
  });
  useGameStore.getState().reset();
  useGameStore.setState({ gameMode: "online", pendingUndoId: null });
  useMultiplayerStore.setState({ activePlayerId: 0, isSpectator: false });
  useAnimationStore.getState().clearQueue();
  useAnimationStore.setState({ abandonedSnapshotSeq: 0, presentationSnapshotSeq: 0 });
  usePreferencesStore.setState({
    ...usePreferencesStore.getInitialState(), animationSpeedMultiplier: 1, battlefieldCardDisplay: "art_crop",
  });
  useUiStore.setState(useUiStore.getInitialState());
  vi.mocked(dispatchAction).mockReset();
  played = [];
  Object.defineProperty(HTMLElement.prototype, "animate", {
    configurable: true,
    value(this: HTMLElement) {
      const animation = { onfinish: null, cancel: () => {}, finished: new Promise<void>(() => {}) };
      played.push({ element: this, animation });
      return animation;
    },
  });
  Object.defineProperty(HTMLImageElement.prototype, "decode", { configurable: true, value: () => Promise.resolve() });
});

afterEach(() => {
  cleanup();
  cancelPresentationTails();
  useGameStore.getState().reset();
  usePreferencesStore.setState(usePreferencesStore.getInitialState());
  useUiStore.setState(useUiStore.getInitialState());
  for (const { target, key, descriptor } of originals) {
    if (descriptor) Object.defineProperty(target, key, descriptor);
    else Reflect.deleteProperty(target, key);
  }
  vi.unstubAllGlobals();
  vi.useRealTimers();
  vi.restoreAllMocks();
});

describe("a card on the board stays live", () => {
  const TRICKSTER = 40;
  const BEARS = 41;
  // Coral Trickster {1}{U}, 2/1 Merfolk Rogue. "When this creature is turned face up, you may tap or untap target permanent."
  const trickster = gameObjectFactory.creature(2, 1).onBattlefield().withId(TRICKSTER).named("Coral Trickster").colored("Blue")
    .withCost(["Blue"], 1).params({ incarnation: 1, display_visible_to_viewer: true, card_types: { subtypes: ["Merfolk", "Rogue"] } });
  const faceDown = gameObjectFactory.creature(2, 2).onBattlefield().withId(TRICKSTER).named("")
    .params({ incarnation: 1, face_down: true, display_visible_to_viewer: true });
  const bears = gameObjectFactory.creature(2, 2).onBattlefield().withId(BEARS).named("Grizzly Bears").colored("Green")
    .withCost(["Green"], 1).params({ incarnation: 1, display_visible_to_viewer: true, card_types: { subtypes: ["Bear"] } });

  it("shows Coral Trickster's own target outline, and takes its pick, while its old face still shows", async () => {
    show([faceDown.build(), bears.build()]);
    render(<>{boardView}<CardTurnLayer /></>);

    show([trickster.build(), bears.build()], {
      targets: [TRICKSTER, BEARS],
      events: [{ type: "TurnedFaceUp", data: { object_id: TRICKSTER, incarnation: 1, zone: "Battlefield" } }],
    });
    // Its picture never loads here.
    await pass(500);

    const old = copy(TRICKSTER)!;
    expect(tile(TRICKSTER)).toHaveAttribute(TURNING_ATTRIBUTE);
    expect(old.textContent).not.toContain("Coral Trickster");
    expect(played.filter(({ element }) => tile(TRICKSTER).contains(element))).toEqual([]);
    // The art is covered; the outline is not, and is the one the other target has.
    const art = [...tile(TRICKSTER).children].find((part) => part.querySelector("[data-card-label]"))!;
    expect(hiddenBy(TURNING_ATTRIBUTE, art)).toBe(true);
    expect(hiddenBy(TURNING_ATTRIBUTE, outline(TRICKSTER))).toBe(false);
    expect(outline(TRICKSTER).className).toBe(outline(BEARS).className);
    expect(outline(TRICKSTER)).toHaveClass("ring-lime-300", "z-30");
    expectChooses(TRICKSTER);
  });

  it("keeps the outline still, facing the player, while the card under it turns", async () => {
    show([faceDown.build(), bears.build()]);
    render(<>{boardView}<CardTurnLayer /></>);
    show([trickster.build(), bears.build()], {
      targets: [TRICKSTER, BEARS],
      events: [{ type: "TurnedFaceUp", data: { object_id: TRICKSTER, incarnation: 1, zone: "Battlefield" } }],
    });
    await pass(50);
    await arrive(TRICKSTER);
    await pass(50);

    const turning = played.map(({ element }) => element);
    expect(turning).toContain(copy(TRICKSTER));
    expect(turning).not.toContain(outline(TRICKSTER));
    expectChooses(TRICKSTER);
  });

  it("leaves an outline the card had before out of the copy of its old face", async () => {
    show([faceDown.build(), bears.build()], { targets: [TRICKSTER, BEARS] });
    render(<>{boardView}<CardTurnLayer /></>);
    expect(outline(TRICKSTER)).not.toBeNull();

    show([trickster.build(), bears.build()], {
      events: [{ type: "TurnedFaceUp", data: { object_id: TRICKSTER, incarnation: 1, zone: "Battlefield" } }],
    });
    await pass(50);

    expect(copy(TRICKSTER)).not.toBeNull();
    expect(tile(TRICKSTER).querySelector(".ring-lime-300")).toBeNull();
  });

  const BATTLEMENTS = 50;
  const GARRISON = 51;
  const SEQ = 7;
  const LENGTH = 3200;
  const battlements = gameObjectFactory.land().onBattlefield().withId(BATTLEMENTS).named("Hanweir Battlements")
    .params({ incarnation: 1, display_visible_to_viewer: true });
  const garrison = gameObjectFactory.creature(2, 3).onBattlefield().withId(GARRISON).named("Hanweir Garrison").colored("Red")
    .withCost(["Red"], 2).params({ incarnation: 1, display_visible_to_viewer: true, card_types: { subtypes: ["Human", "Soldier"] } });
  const township = gameObjectFactory.creature(7, 4).legendary().melded([BATTLEMENTS, GARRISON]).withId(BATTLEMENTS)
    .named("Hanweir, the Writhing Township")
    .params({
      incarnation: 2, keywords: ["Trample", "Haste"], display_visible_to_viewer: true, card_types: { subtypes: ["Eldrazi", "Ooze"] },
    });

  it("leaves a melded permanent's tile in its place, open to clicks, while its picture loads and slides in", async () => {
    show([battlements.build(), garrison.build()]);
    const piece = { snapshot: null, offset: { x: 0, y: 0 }, tilt: 0, size: 1 };
    render(
      <>
        {boardView}
        <MeldForgeAnimation
          center={{ x: 200, y: 200 }}
          cardSize={{ width: 80, height: 112 }}
          source={piece}
          partner={piece}
          result={null}
          durationMs={LENGTH}
          survivorId={BATTLEMENTS}
          partnerId={GARRISON}
          snapshotSeq={SEQ}
          survivorIncarnation={2}
          tileFace={faceKey(township.build())}
          tileRequest={null}
          tileSize={{ width: 112, height: 157 }}
          cues={{ cancelled: false }}
          onComplete={() => {}}
        />
      </>,
    );
    const landTile = tile(BATTLEMENTS);

    show([township.build()], { targets: [BATTLEMENTS], seq: SEQ });
    await pass(50);
    // Another card than the land whose id it keeps, so no layout glide starts at the land's place.
    expect(tile(BATTLEMENTS).dataset.layoutId).not.toBe(landTile.dataset.layoutId);
    expect(tile(BATTLEMENTS)).toHaveAttribute(UNPAINTED_ATTRIBUTE);
    expect(hiddenBy(UNPAINTED_ATTRIBUTE, outline(BATTLEMENTS))).toBe(false);
    expectChooses(BATTLEMENTS);

    tile(BATTLEMENTS).insertAdjacentHTML("beforeend", '<div class="permanent-status-lane">flying</div>');
    const marker = tile(BATTLEMENTS).querySelector(":scope > .permanent-status-lane")!;
    await arrive(BATTLEMENTS);
    await pass(50);
    const picture = copy(BATTLEMENTS)!;
    // The markers come in with the picture; none waits alone on the empty place.
    expect(hiddenBy(LANDING_ATTRIBUTE, marker)).toBe(true);
    expect(picture.querySelector(".card-turn-markers")?.textContent).toContain("flying");
    expect(tile(BATTLEMENTS)).toHaveAttribute(LANDING_ATTRIBUTE);
    expect(picture.textContent).toContain("Hanweir, the Writhing Township");
    expect(picture).toHaveAttribute("inert");
    expect(/^\.card-turn-copy \{[^}]*pointer-events: none;/m.test(css)).toBe(true);
    expect(hiddenBy(LANDING_ATTRIBUTE, picture)).toBe(false);
    expect(hiddenBy(LANDING_ATTRIBUTE, outline(BATTLEMENTS))).toBe(false);
    const moving = played.map(({ element }) => element);
    expect(moving).toContain(picture);
    expect(moving).not.toContain(tile(BATTLEMENTS));
    expectChooses(BATTLEMENTS);

    act(() => { played.find(({ element }) => element === picture)!.animation.onfinish?.(); });
    expect(copy(BATTLEMENTS)).toBeNull();
    expect(tile(BATTLEMENTS)).not.toHaveAttribute(LANDING_ATTRIBUTE);
  });
});
