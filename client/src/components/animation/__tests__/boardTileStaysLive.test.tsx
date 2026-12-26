import { readFileSync } from "node:fs";
import { join } from "node:path";

import { act, cleanup, fireEvent, render } from "@testing-library/react";
import type { ReactNode } from "react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import type { CombatState, GameEvent, GameObject, GameState, ObjectId, TargetRef } from "../../../adapter/types.ts";
import { faceKey, LANDING_ATTRIBUTE, LIVE_PARTS, refitOverhangHits, RING_ATTRIBUTE, TURN_OVERHANG_ATTRIBUTE, TURNING_ATTRIBUTE, UNPAINTED_ATTRIBUTE } from "../../../animation/cardTurn.ts";
import { flashCardArrival } from "../../../animation/cardLanding.ts";
import { cancelPresentationTails } from "../../../animation/presentationTail.ts";
import { dispatchAction } from "../../../game/dispatch.ts";
import { useAnimationStore } from "../../../stores/animationStore.ts";
import { useGameStore } from "../../../stores/gameStore.ts";
import { useMultiplayerStore } from "../../../stores/multiplayerStore.ts";
import { usePreferencesStore } from "../../../stores/preferencesStore.ts";
import { useUiStore } from "../../../stores/uiStore.ts";
import { gameObjectFactory } from "../../../test/factories/gameObjectFactory.ts";
import {
  buildPendingCast,
  buildTargetSelectionProgress,
  buildTargetSelectionSlot,
  buildTargetSelectionWaitingFor,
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

// The frame sets `--card-w` from a copy of itself, one element up. The test DOM reads variables without their scope, so
// computing a style under it never ends. It only sizes the card, and nothing has a size here.
vi.mock("../../board/MeldedCardFrame.tsx", () => ({
  MeldedCardFrame: ({ children }: { children: ReactNode }) => <>{children}</>,
}));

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
  /** Its first keyframe. */
  from: Keyframe | PropertyIndexedKeyframes;
  animation: { onfinish: (() => void) | null; cancel: () => void; finished: Promise<void> };
}
let played: Played[] = [];

const originals = ["animate", "decode"].map((key) => {
  const target = key === "animate" ? HTMLElement.prototype : HTMLImageElement.prototype;
  return { target, key, descriptor: Object.getOwnPropertyDescriptor(target, key) };
});

const css = readFileSync(join(__dirname, "../../../index.css"), "utf8");

/** The parts of a tile that carries `attribute` which `index.css` does not hide. */
const shownBy = (attribute: string) =>
  new RegExp(`^\\[${attribute}\\] > :not\\(([^)]*)\\) \\{\\s*opacity: 0 !important;`, "m").exec(css)![1]
    .split(",").map((selector) => selector.trim());

/** Whether `index.css` hides this part of a tile that carries `attribute`. */
const hiddenBy = (attribute: string, part: Element) =>
  part.parentElement!.hasAttribute(attribute) && !shownBy(attribute).some((selector) => part.matches(selector));

const tile = (id: ObjectId) => document.querySelector<HTMLElement>(`[data-permanent-card="${id}"]`)!;
const outline = (id: ObjectId) => tile(id).querySelector<HTMLElement>(":scope > [data-card-affordance-highlight]")!;
const copy = (id: ObjectId) => tile(id).querySelector<HTMLElement>(":scope > .card-turn-copy");
const part = (id: ObjectId, selector: string) => tile(id).querySelector<HTMLElement>(`:scope > ${selector}`)!;

/** What moves `element` on the screen: it, or anything it lies in, turns, grows or slides. */
const movedWith = (element: HTMLElement) => played.filter(({ element: moving, from }) =>
  moving.contains(element) && ["rotate", "scale", "translate", "transform"].some((property) => property in from));
const turns = (from: string) => played.filter((item) => item.from.rotate === from);
const lifts = () => played.filter((item) => "scale" in item.from);
/** Ends this half of the turn. */
const finish = (from: string) => act(() => { for (const { animation } of turns(from)) animation.onfinish?.(); });

async function pass(ms: number) {
  await act(() => vi.advanceTimersByTimeAsync(ms));
}

/** Loads the picture of the card's own face; a card it exiled has one too, before it in the tile. */
async function arrive(id: ObjectId) {
  const picture = [...tile(id).querySelectorAll("img")]
    .find((image) => !image.closest(".card-turn-copy") && image.closest("[data-permanent-card]") === tile(id)
      && !image.closest("[data-exile-ghost]"))!;
  await act(async () => { fireEvent.load(picture); });
}

const BOOMERANG = 70;
// Boomerang {U}{U}, Instant. "Return target permanent to its owner's hand."
const boomerang = gameObjectFactory.instant().inHand().withId(BOOMERANG).named("Boomerang").colored("Blue")
  .withCost(["Blue", "Blue"]).params({ display_visible_to_viewer: true });

function show(objects: GameObject[], extra: {
  trigger?: ObjectId; cast?: boolean; events?: GameEvent[]; seq?: number; state?: Partial<GameState>;
} = {}) {
  const legal: TargetRef[] = objects.filter((object) => object.zone === "Battlefield").map(({ id }) => ({ Object: id }));
  const casting = extra.cast === true;
  const board = gameStateFactory.withPlayers(0, 1).activePlayer(0)
    .withObjects(...objects, ...(casting ? [boomerang.build()] : [])).build();
  const players = casting
    ? board.players.map((player) => (player.id === 0 ? { ...player, hand: [BOOMERANG] } : player))
    : board.players;
  const waitingFor = extra.trigger !== undefined
    ? buildTriggerTargetSelectionWaitingFor({
        data: {
          player: 0,
          trigger_controller: 0,
          trigger_event: extra.events?.find((event) => event.type === "TurnedFaceUp"),
          trigger_events: extra.events ?? [],
          source_id: extra.trigger,
          target_slots: [buildTargetSelectionSlot({ legal_targets: legal })],
          selection: buildTargetSelectionProgress({ current_legal_targets: legal }),
        },
      })
    : casting
      ? buildTargetSelectionWaitingFor({
          data: {
            player: 0,
            pending_cast: buildPendingCast({
              object_id: BOOMERANG,
              card_id: BOOMERANG,
              ability: { targets: [], description: "Return target permanent to its owner's hand." },
              cost: { type: "Cost", shards: ["Blue", "Blue"], generic: 0 },
            }),
            target_slots: [buildTargetSelectionSlot({ legal_targets: legal })],
            selection: buildTargetSelectionProgress({ current_legal_targets: legal }),
          },
        })
      : board.waiting_for;
  act(() => {
    useGameStore.setState({
      gameState: {
        ...board, players, ...extra.state,
        stack: casting
          ? [{ id: BOOMERANG, source_id: BOOMERANG, controller: 0, kind: { type: "Spell", data: { card_id: BOOMERANG } } }]
          : board.stack,
        waiting_for: waitingFor,
        has_pending_cast: casting,
      },
      waitingFor, legalActions: [], legalActionsByObject: {},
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
    value(this: HTMLElement, keyframes: Keyframe[] | PropertyIndexedKeyframes) {
      const from = Array.isArray(keyframes) ? keyframes[0] : keyframes;
      const animation = { onfinish: null, cancel: () => {}, finished: new Promise<void>(() => {}) };
      played.push({ element: this, from, animation });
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
      trigger: TRICKSTER,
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
      trigger: TRICKSTER,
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
    show([faceDown.build(), bears.build()], { cast: true });
    render(<>{boardView}<CardTurnLayer /></>);
    expect(outline(TRICKSTER)).not.toBeNull();

    show([trickster.build(), bears.build()], {
      events: [{ type: "TurnedFaceUp", data: { object_id: TRICKSTER, incarnation: 1, zone: "Battlefield" } }],
    });
    await pass(50);

    expect(copy(TRICKSTER)).not.toBeNull();
    expect(tile(TRICKSTER).querySelector(".ring-lime-300")).toBeNull();
  });

  it.each([
    ["turning", TURNING_ATTRIBUTE], ["waiting", UNPAINTED_ATTRIBUTE], ["sliding in", LANDING_ATTRIBUTE],
  ])("hides none of the parts that stay live on a %s tile", (_name, attribute) => {
    expect(shownBy(attribute)).toEqual(expect.arrayContaining(LIVE_PARTS.split(", ")));
  });

  // Rancor {G}, Aura. "Enchant creature. Enchanted creature gets +2/+0 and has trample."
  const RANCOR = 42;
  const rancorOn = (host: ObjectId) => gameObjectFactory.enchantment().onBattlefield().withId(RANCOR).named("Rancor").colored("Green")
    .withCost(["Green"]).params({
      incarnation: 1, display_visible_to_viewer: true, attached_to: { type: "Object", data: host }, card_types: { subtypes: ["Aura"] },
    }).build();

  it("leaves Rancor still, and open to a pick, through both halves of Coral Trickster's turn", async () => {
    const enchanted = { attachments: [RANCOR] };
    show([faceDown.build({ ...enchanted, power: 4, keywords: ["Trample"] }), rancorOn(TRICKSTER), bears.build()]);
    render(<>{boardView}<CardTurnLayer /></>);
    await arrive(RANCOR);
    // Measured as the old face stands, before the update repaints the tile.
    const rect = (left: number, top: number, right: number, bottom: number) => ({
      left, top, right, bottom, x: left, y: top, width: right - left, height: bottom - top, toJSON: () => ({}),
    }) as DOMRect;
    // The tile is 100×75; the P/T box reaches 3 px past its right and bottom edges.
    vi.spyOn(tile(TRICKSTER), "getBoundingClientRect").mockReturnValue(rect(100, 100, 200, 175));
    vi.spyOn(tile(TRICKSTER).querySelector<HTMLElement>("[data-permanent-pt]")!, "getBoundingClientRect")
      .mockReturnValue(rect(150, 150, 203, 178));
    show([trickster.build({ ...enchanted, power: 4, keywords: ["Trample"] }), rancorOn(TRICKSTER), bears.build()], {
      trigger: TRICKSTER,
      events: [{ type: "TurnedFaceUp", data: { object_id: TRICKSTER, incarnation: 1, zone: "Battlefield" } }],
    });
    await pass(50);
    const peek = part(TRICKSTER, "[data-attach-peek]");
    expect(peek.contains(tile(RANCOR))).toBe(true);
    const expectStill = () => {
      expect(movedWith(tile(RANCOR))).toEqual([]);
      expect(hiddenBy(TURNING_ATTRIBUTE, peek)).toBe(false);
      expect(outline(RANCOR)).toHaveClass("ring-lime-300");
      expectChooses(RANCOR);
    };
    /** The Trickster's click area lies still over its face's place: the tile and its overhanging P/T box stay the pick. */
    const expectFaceHeld = () => {
      expect(tile(TRICKSTER)).toHaveAttribute(RING_ATTRIBUTE);
      expect(movedWith(tile(TRICKSTER))).toEqual([]);
      expectChooses(TRICKSTER);
      expect(tile(TRICKSTER)).toHaveAttribute(TURN_OVERHANG_ATTRIBUTE);
    };
    const grown = (property: string) => tile(TRICKSTER).style.getPropertyValue(property);
    // The old face's marks keep their click area while the new picture is awaited.
    expect(tile(TRICKSTER)).toHaveAttribute(TURN_OVERHANG_ATTRIBUTE);
    expect(copy(TRICKSTER)!.textContent).not.toContain("Rancor");
    expect(tile(TRICKSTER)).not.toHaveAttribute(RING_ATTRIBUTE);
    expectStill();

    await arrive(TRICKSTER);
    await pass(50);
    expect(turns("y 0deg").map(({ element }) => element)).toContain(copy(TRICKSTER));
    expect(lifts().length).toBeGreaterThan(0);
    expectFaceHeld();
    // Grown by the 3 px overhang; the P/T box is 53×28 at 50,50 of the tile.
    expect(grown("--turn-hit-outset")).toBe("-3px");
    expect(grown("--turn-hit-clip")).toContain("M53 53h53v28h-53Z");
    expectStill();

    finish("y 0deg");
    expect(turns("y -90deg").length).toBeGreaterThan(0);
    expectFaceHeld();
    expectStill();

    finish("y -90deg");
    expect(tile(TRICKSTER)).not.toHaveAttribute(RING_ATTRIBUTE);
    expect(tile(TRICKSTER)).not.toHaveAttribute(TURN_OVERHANG_ATTRIBUTE);
    expect(grown("--turn-hit-clip")).toBe("");
  });

  it("carries the old face's click area to the tile its card is rebuilt on while the new picture is awaited", async () => {
    show([faceDown.build(), bears.build()]);
    render(<>{boardView}<CardTurnLayer /></>);
    const old = tile(TRICKSTER);
    const rect = (left: number, top: number, right: number, bottom: number) => ({
      left, top, right, bottom, x: left, y: top, width: right - left, height: bottom - top, toJSON: () => ({}),
    }) as DOMRect;
    vi.spyOn(old, "getBoundingClientRect").mockReturnValue(rect(100, 100, 200, 175));
    vi.spyOn(old.querySelector<HTMLElement>("[data-permanent-pt]")!, "getBoundingClientRect")
      .mockReturnValue(rect(150, 150, 203, 178));
    show([trickster.build(), bears.build()], {
      events: [{ type: "TurnedFaceUp", data: { object_id: TRICKSTER, incarnation: 1, zone: "Battlefield" } }],
    });
    await pass(50);
    expect(old).toHaveAttribute(TURN_OVERHANG_ATTRIBUTE);

    // Another player takes control of it, so its tile is rebuilt in their row.
    show([trickster.build({ controller: 1 }), bears.build()], { seq: 1 });
    await pass(50);
    expect(tile(TRICKSTER)).not.toBe(old);
    expect(tile(TRICKSTER)).toHaveAttribute(TURNING_ATTRIBUTE);
    expect(tile(TRICKSTER)).toHaveAttribute(TURN_OVERHANG_ATTRIBUTE);
    expect(old).not.toHaveAttribute(TURN_OVERHANG_ATTRIBUTE);
  });

  it("turns an attached card on its own tile when it turns while its host is still turning", async () => {
    // Neglected Heirloom: "When equipped creature transforms, transform this Equipment." It becomes Ashmouth Blade.
    const DELVER = 43;
    const HEIRLOOM = 44;
    const delver = gameObjectFactory.creature(1, 1).onBattlefield().withId(DELVER).named("Delver of Secrets").colored("Blue")
      .params({ incarnation: 1, attachments: [HEIRLOOM], display_visible_to_viewer: true, card_types: { subtypes: ["Human", "Wizard"] } });
    const heirloom = gameObjectFactory.artifact().onBattlefield().withId(HEIRLOOM).named("Neglected Heirloom").params({
      incarnation: 1, display_visible_to_viewer: true, attached_to: { type: "Object", data: DELVER }, card_types: { subtypes: ["Equipment"] },
    });
    // Delver of Secrets is 1/1; the Heirloom on it gives +1/+1.
    show([delver.build({ power: 2, toughness: 2 }), heirloom.build()]);
    render(<>{boardView}<CardTurnLayer /></>);
    await arrive(DELVER);
    await arrive(HEIRLOOM);

    // Delver transforms first; the Equipment's own trigger resolves in a later update.
    // Insectile Aberration is 3/2 with flying, and the still front-face-up Neglected Heirloom gives it +1/+1.
    const aberration = delver.named("Insectile Aberration").params({
      card_types: { subtypes: ["Human", "Insect"] }, keywords: ["Flying"], base_keywords: ["Flying"],
    });
    show([
      aberration.build({ power: 4, toughness: 3, base_power: 3, base_toughness: 2, transformed: true }),
      heirloom.build(),
    ], {
      seq: 1,
      events: [{ type: "Transformed", data: { object_id: DELVER } }],
    });
    await pass(50);
    const delverCopy = copy(DELVER)!;
    // The copy of the old face keeps no data attribute, so this is the live tile's box.
    const stats = () => tile(DELVER).querySelector<HTMLElement>("[data-permanent-pt]")?.textContent;
    expect(stats()).toBe("4/3");
    // Its new picture arrives, so its closing half runs while the Equipment's trigger is still to resolve.
    await arrive(DELVER);
    await pass(50);
    const delverClosings = () => played.filter(({ element, from }) => element === delverCopy && from.rotate === "y 0deg").length;
    expect(delverCopy.textContent).toContain("Delver of Secrets");
    expect(delverCopy.textContent).not.toContain("Neglected Heirloom");
    expect(movedWith(tile(HEIRLOOM))).toEqual([]);
    expect(delverClosings()).toBe(1);
    expect(copy(HEIRLOOM)).toBeNull();

    // That update arrives while Delver is still closing: its copy and closing half stay the ones already running.
    // Ashmouth Blade gives the equipped creature +3/+3 and first strike, so the transformed Insectile Aberration is 6/5.
    show([
      aberration.build({ power: 6, toughness: 5, base_power: 3, base_toughness: 2, transformed: true, keywords: ["Flying", "FirstStrike"] }),
      heirloom.named("Ashmouth Blade").build({ transformed: true }),
    ], {
      seq: 2,
      events: [{ type: "Transformed", data: { object_id: HEIRLOOM } }],
    });
    await pass(50);
    expect(copy(DELVER)).toBe(delverCopy);
    expect(delverClosings()).toBe(1);
    expect(stats()).toBe("6/5");
    expect(copy(HEIRLOOM)?.textContent).toContain("Neglected Heirloom");

    // The Equipment's own picture arrives; its own copy then turns, while Delver's is untouched.
    await arrive(HEIRLOOM);
    await pass(50);
    expect(turns("y 0deg").map(({ element }) => element)).toContain(copy(HEIRLOOM));
    expect(copy(DELVER)).toBe(delverCopy);
    expect(delverClosings()).toBe(1);
  });

  const attack = (...attackers: ObjectId[]): CombatState => ({
    attackers: attackers.map((attacker) => ({ object_id: attacker, defending_player: 1, attack_target: { type: "Player", data: 1 }, band_id: null, blocked: false })),
    blocker_assignments: {}, blocker_to_attacker: {}, blockers_declared_by: [], pending_blocker_declaration_events: [],
    damage_assignments: {}, first_strike_done: false, damage_step_index: null, pending_damage: [], regular_damage_done: false,
  });

  it("rescales the grown click area of a turning tile when its layout size changes, without ending the turn", async () => {
    const enchanted = { attachments: [RANCOR] };
    show([faceDown.build({ ...enchanted, power: 4, keywords: ["Trample"] }), rancorOn(TRICKSTER), bears.build()]);
    render(<>{boardView}<CardTurnLayer /></>);
    await arrive(RANCOR);
    const face = tile(TRICKSTER);
    const rect = (left: number, top: number, right: number, bottom: number) => ({
      left, top, right, bottom, x: left, y: top, width: right - left, height: bottom - top, toJSON: () => ({}),
    }) as DOMRect;
    // The tile is 100×75; the P/T box reaches 3 px past its right and bottom edges.
    vi.spyOn(face, "getBoundingClientRect").mockReturnValue(rect(100, 100, 200, 175));
    const mark = face.querySelector<HTMLElement>("[data-permanent-pt]")!;
    vi.spyOn(mark, "getBoundingClientRect").mockReturnValue(rect(150, 150, 203, 178));
    let markWidth = 50;
    let markHeight = 20;
    Object.defineProperty(mark, "offsetWidth", { configurable: true, get: () => markWidth });
    Object.defineProperty(mark, "offsetHeight", { configurable: true, get: () => markHeight });
    let width = 100;
    let height = 75;
    Object.defineProperty(face, "offsetWidth", { configurable: true, get: () => width });
    Object.defineProperty(face, "offsetHeight", { configurable: true, get: () => height });
    show([trickster.build({ ...enchanted, power: 4, keywords: ["Trample"] }), rancorOn(TRICKSTER), bears.build()], {
      trigger: TRICKSTER,
      events: [{ type: "TurnedFaceUp", data: { object_id: TRICKSTER, incarnation: 1, zone: "Battlefield" } }],
    });
    await pass(50);

    await arrive(TRICKSTER);
    await pass(50);
    expect(face).toHaveAttribute(TURN_OVERHANG_ATTRIBUTE);
    expect(face.style.getPropertyValue("--turn-hit-outset")).toBe("-3px");
    expect(face.style.getPropertyValue("--turn-hit-clip")).toContain("M53 53h53v28h-53Z");

    // A row that refits its cards grows the tile while it turns: the click area goes with it, and the turn goes on.
    width = 200;
    height = 150;
    // The box grows by its own layout, not by the card's scale.
    markWidth = 75;
    markHeight = 30;
    refitOverhangHits(face);
    expect(face).toHaveAttribute(TURN_OVERHANG_ATTRIBUTE);
    expect(face).toHaveAttribute(RING_ATTRIBUTE);
    expect(face).toHaveAttribute(TURNING_ATTRIBUTE);
    expect(copy(TRICKSTER)).not.toBeNull();
    expect(face.style.getPropertyValue("--turn-hit-outset")).toBe("-3px");
    expect(face.style.getPropertyValue("--turn-hit-clip")).toContain("M126.5 114h79.5v42h-79.5Z");
  });

  it("leaves the attack arrow still while Moonmist turns the attacker over", async () => {
    // Moonmist: "Transform all Humans." Village Ironsmith becomes Ironfang.
    const IRONSMITH = 45;
    const ironsmith = gameObjectFactory.creature(1, 1).onBattlefield().withId(IRONSMITH).named("Village Ironsmith").colored("Red").tapped()
      .params({
        incarnation: 1, display_visible_to_viewer: true, card_types: { subtypes: ["Human", "Werewolf"] },
        keywords: ["FirstStrike"], base_keywords: ["FirstStrike"],
      });
    const state = { combat: attack(IRONSMITH) };
    show([ironsmith.build()], { state });
    render(<>{boardView}<CardTurnLayer /></>);
    await arrive(IRONSMITH);
    // Ironfang is a 3/1 Werewolf with first strike.
    show([ironsmith.named("Ironfang").params({ card_types: { subtypes: ["Werewolf"] } })
      .build({ power: 3, toughness: 1, base_power: 3, base_toughness: 1, transformed: true })], {
      state, events: [{ type: "Transformed", data: { object_id: IRONSMITH } }],
    });
    await arrive(IRONSMITH);
    await pass(50);

    expect(turns("y 0deg").length).toBeGreaterThan(0);
    expect(movedWith(part(IRONSMITH, "[data-attack-arrow]"))).toEqual([]);
    expect(hiddenBy(TURNING_ATTRIBUTE, part(IRONSMITH, "[data-attack-arrow]"))).toBe(false);
    finish("y 0deg");
    expect(turns("y -90deg").length).toBeGreaterThan(0);
    expect(movedWith(part(IRONSMITH, "[data-attack-arrow]"))).toEqual([]);
  });

  it("leaves the card Brutal Cathar exiled still while Brutal Cathar turns over", async () => {
    // "Whenever this creature enters or transforms into Brutal Cathar, exile target creature an opponent controls until
    // this creature leaves the battlefield." At night it becomes Moonrage Brute.
    const CATHAR = 46;
    const cathar = gameObjectFactory.creature(2, 2).onBattlefield().withId(CATHAR).named("Brutal Cathar").colored("White")
      .params({ incarnation: 1, display_visible_to_viewer: true, card_types: { subtypes: ["Human", "Soldier", "Werewolf"] } });
    const exiled = bears.ownedBy(1).inExile().build();
    const state = { exile: [BEARS], derived: { linked_exile_ids: { [CATHAR]: [BEARS] } } };
    show([cathar.build(), exiled], { state });
    render(<>{boardView}<CardTurnLayer /></>);
    await arrive(CATHAR);
    // Moonrage Brute is a red 3/3 Werewolf with first strike and ward—pay 3 life.
    show([cathar.named("Moonrage Brute").params({
      card_types: { subtypes: ["Werewolf"] },
      keywords: ["FirstStrike", { Ward: { type: "PayLife", data: 3 } }],
      base_keywords: ["FirstStrike", { Ward: { type: "PayLife", data: 3 } }],
    }).build({ power: 3, toughness: 3, base_power: 3, base_toughness: 3, color: ["Red"], base_color: ["Red"], transformed: true }), exiled], {
      state, events: [{ type: "Transformed", data: { object_id: CATHAR } }],
    });
    await arrive(CATHAR);
    await pass(50);

    expect(turns("y 0deg").length).toBeGreaterThan(0);
    expect(part(CATHAR, "[data-exile-ghost]")).not.toBeNull();
    expect(movedWith(part(CATHAR, "[data-exile-ghost]"))).toEqual([]);
    finish("y 0deg");
    expect(turns("y -90deg").length).toBeGreaterThan(0);
    expect(movedWith(part(CATHAR, "[data-exile-ghost]"))).toEqual([]);
  });

  it("keeps the ring of a card that just arrived out of the copy of its old face", async () => {
    show([faceDown.build(), bears.build()]);
    render(<>{boardView}<CardTurnLayer /></>);
    flashCardArrival(tile(TRICKSTER), 1, 1);
    show([trickster.build(), bears.build()], {
      events: [{ type: "TurnedFaceUp", data: { object_id: TRICKSTER, incarnation: 1, zone: "Battlefield" } }],
    });
    await pass(50);

    const ring = part(TRICKSTER, "[data-arrival-flash]");
    expect(hiddenBy(TURNING_ATTRIBUTE, ring)).toBe(false);
    expect([...copy(TRICKSTER)!.children].map((child) => (child as HTMLElement).style.cssText)
      .filter((style) => style.includes("box-shadow"))).toEqual([]);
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

  /** The board, and the forge of `survivor` and `partner` into `result`. */
  function renderMeld(survivor: ObjectId, partner: ObjectId, result: GameObject) {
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
          survivorId={survivor}
          partnerId={partner}
          snapshotSeq={SEQ}
          survivorIncarnation={2}
          tileFace={faceKey(result)}
          tileRequest={null}
          tileSize={{ width: 112, height: 157 }}
          cues={{ cancelled: false }}
          onComplete={() => {}}
        />
      </>,
    );
  }

  it("leaves a melded permanent's tile in its place, open to clicks, while its picture loads and slides in", async () => {
    show([battlements.build(), garrison.build()]);
    renderMeld(BATTLEMENTS, GARRISON, township.build());
    const landTile = tile(BATTLEMENTS);

    show([township.build()], { cast: true, seq: SEQ });
    await pass(50);
    // Another card than the land whose id it keeps, so no layout glide starts at the land's place.
    expect(tile(BATTLEMENTS).dataset.layoutId).not.toBe(landTile.dataset.layoutId);
    expect(tile(BATTLEMENTS)).toHaveAttribute(UNPAINTED_ATTRIBUTE);
    expect(hiddenBy(UNPAINTED_ATTRIBUTE, outline(BATTLEMENTS))).toBe(false);
    expectChooses(BATTLEMENTS);

    await arrive(BATTLEMENTS);
    await pass(50);
    const picture = copy(BATTLEMENTS)!;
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

  it("shows the attack arrow of a meld that enters attacking while its picture loads and slides in", async () => {
    // Mishra, Claimed by Gix: "exile them, then meld them into Mishra, Lost to Phyrexia. It enters tapped and attacking."
    const MISHRA = 60;
    const ENGINE = 61;
    const mishra = gameObjectFactory.creature(3, 5).legendary().onBattlefield().withId(MISHRA).named("Mishra, Claimed by Gix")
      .colored("Black", "Red").tapped()
      .params({ incarnation: 1, display_visible_to_viewer: true, card_types: { subtypes: ["Phyrexian", "Human", "Artificer"] } });
    const engine = gameObjectFactory.creature(2, 2).onBattlefield().withId(ENGINE).named("Phyrexian Dragon Engine").tapped()
      .params({ incarnation: 1, display_visible_to_viewer: true, card_types: { core_types: ["Artifact", "Creature"], subtypes: ["Phyrexian", "Dragon"] } });
    const lost = gameObjectFactory.creature(9, 9).legendary().melded([MISHRA, ENGINE]).withId(MISHRA)
      .named("Mishra, Lost to Phyrexia").colored("Black", "Red").tapped().params({
        incarnation: 2, display_visible_to_viewer: true,
        card_types: { core_types: ["Artifact", "Creature"], subtypes: ["Phyrexian", "Artificer"] },
      }).build();
    show([mishra.build(), engine.build()], { state: { combat: attack(MISHRA, ENGINE) } });
    renderMeld(MISHRA, ENGINE, lost);
    show([lost], { seq: SEQ, state: { combat: attack(MISHRA) } });
    await pass(50);

    const arrow = () => part(MISHRA, "[data-attack-arrow]");
    expect(tile(MISHRA)).toHaveAttribute(UNPAINTED_ATTRIBUTE);
    expect(hiddenBy(UNPAINTED_ATTRIBUTE, arrow())).toBe(false);

    await arrive(MISHRA);
    await pass(50);
    expect(tile(MISHRA)).toHaveAttribute(LANDING_ATTRIBUTE);
    expect(copy(MISHRA)).not.toBeNull();
    expect(hiddenBy(LANDING_ATTRIBUTE, arrow())).toBe(false);
    expect(movedWith(arrow())).toEqual([]);
  });

  it("shows a card attached to a meld once, in its place, while the meld's picture still slides in", async () => {
    show([battlements.build(), garrison.build()]);
    renderMeld(BATTLEMENTS, GARRISON, township.build());
    show([township.build()], { seq: SEQ });
    await pass(50);
    expect(tile(BATTLEMENTS)).toHaveAttribute(UNPAINTED_ATTRIBUTE);

    // Rancor is cast on the Township while its meld picture is still loading, so the Aura is on the live tile
    // before the slide's copy of the face is taken.
    const enchanted = township.build({ attachments: [RANCOR], power: 9 });
    show([enchanted, rancorOn(BATTLEMENTS)], { seq: SEQ + 1 });
    await pass(50);
    expect(tile(BATTLEMENTS)).toHaveAttribute(UNPAINTED_ATTRIBUTE);

    const peek = () => part(BATTLEMENTS, "[data-attach-peek]");
    expect(peek().contains(tile(RANCOR))).toBe(true);
    expect(hiddenBy(UNPAINTED_ATTRIBUTE, peek())).toBe(false);

    await arrive(BATTLEMENTS);
    await pass(50);
    expect(tile(BATTLEMENTS)).toHaveAttribute(LANDING_ATTRIBUTE);
    // The copier skips live parts: the Aura stays on the tile and appears once across the tile and the slide.
    expect(tile(BATTLEMENTS).querySelectorAll("[data-attach-peek]")).toHaveLength(1);
    expect(peek().contains(tile(RANCOR))).toBe(true);
    expect(copy(BATTLEMENTS)!.textContent).toContain("Hanweir, the Writhing Township");
    expect(copy(BATTLEMENTS)!.textContent).not.toContain("Rancor");
    expect(copy(BATTLEMENTS)!.querySelector("[data-attach-peek]")).toBeNull();
    expect(hiddenBy(LANDING_ATTRIBUTE, peek())).toBe(false);
    expect(movedWith(tile(RANCOR))).toEqual([]);
  });
});
