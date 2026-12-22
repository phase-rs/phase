import { act, cleanup, fireEvent, render } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import type { GameEvent, GameObject, GameState, ObjectId } from "../../../adapter/types.ts";
import { useCardImage } from "../../../hooks/useCardImage.ts";
import { useAnimationStore } from "../../../stores/animationStore.ts";
import { useGameStore } from "../../../stores/gameStore.ts";
import { usePreferencesStore } from "../../../stores/preferencesStore.ts";
import { buildGameObject, buildObjectMap } from "../../../test/factories/gameObjectFactory.ts";
import { buildGameState } from "../../../test/factories/gameStateFactory.ts";
import { CardTurnLayer } from "../CardTurnLayer.tsx";

/** Card names whose art cannot be had: the tile shows text instead. */
const artless = vi.hoisted(() => new Set<string>());

vi.mock("../../../hooks/useCardImage.ts", () => ({
  useCardImage: vi.fn((name: string) => ({
    src: name === "" || artless.has(name) ? null : `/${name}.png`,
    isLoading: false,
    advanceFailedSource: () => {},
  })),
}));

const FRONT = "Delver of Secrets";
const BACK = "Insectile Aberration";

/** Whether pictures have arrived; the probe and the tile share it. */
let pictureArrives = true;
let reducedMotion = false;
let motionChanged: () => void = () => {};

interface Played {
  element: HTMLElement;
  keyframes: Keyframe[];
  animation: { onfinish: (() => void) | null; cancel: ReturnType<typeof vi.fn> };
}
let played: Played[] = [];

const originals = ["animate", "complete", "naturalWidth", "decode"].map((key) => {
  const target = key === "animate" ? HTMLElement.prototype : HTMLImageElement.prototype;
  return { target, key, descriptor: Object.getOwnPropertyDescriptor(target, key) };
});

function card(id: ObjectId, name: string, extra: Partial<GameObject> = {}): GameObject {
  return buildGameObject({ id, name, zone: "Battlefield", incarnation: 1, ...extra });
}

function stateOf(...objects: GameObject[]): GameState {
  return buildGameState({ objects: buildObjectMap(...objects), battlefield: objects.map((o) => o.id) });
}

/** A board tile as the layer reads one: its box, its face and its picture. */
function Tile({ id, members }: { id: ObjectId; members?: ObjectId[] }) {
  const objects = useGameStore((s) => s.gameState?.objects);
  const object = objects?.[id];
  if (!object || object.zone !== "Battlefield") return null;
  const covered = members ?? [id];
  return (
    <div
      data-permanent-card={id}
      data-object-incarnation={object.incarnation ?? 0}
      data-grouped-ids={covered.length > 1 ? covered.join(" ") : undefined}
      data-grouped-occurrences={members?.map((m) => `${m}:${objects?.[m]?.incarnation ?? 0}`).join(" ")}
    >
      <div className="z-10" id={`face-${id}`}>
        <img src={`/${object.name}.png`} alt={object.name} />
        <span data-name="">{object.face_down ? "Face-down" : object.name}</span>
      </div>
    </div>
  );
}

const tile = (id: ObjectId) => document.querySelector<HTMLElement>(`[data-permanent-card="${id}"]`)!;
const copies = () => document.querySelectorAll(".card-turn-copy");
const turning = () => document.querySelectorAll("[data-card-turning]");
const rotations = (from: string) =>
  played.filter(({ keyframes }) => keyframes[0].rotate === from);
const requestedNames = () => vi.mocked(useCardImage).mock.calls.map(([name]) => name);

async function pass(ms: number) {
  await act(() => vi.advanceTimersByTimeAsync(ms));
}

function commit(state: GameState, events: GameEvent[], extra: { rewindCount?: number } = {}) {
  act(() => {
    useGameStore.setState({ gameState: state, events, eventsPresented: true, ...extra });
  });
}

const transformed = (id: ObjectId): GameEvent => ({ type: "Transformed", data: { object_id: id } });

function finish(from: string) {
  act(() => {
    for (const { animation } of rotations(from)) animation.onfinish?.();
  });
}

/** Renders tiles showing `before`, with the layer beside them. */
function board(before: GameState, tiles: Array<{ id: ObjectId; members?: ObjectId[] }>) {
  act(() => { useGameStore.setState({ gameState: before, events: [], eventsPresented: false }); });
  return render(
    <>
      {tiles.map((props) => <Tile key={props.id} {...props} />)}
      <CardTurnLayer />
    </>,
  );
}

/** A Delver on the board, transforming: the copy lies on it, waiting. */
async function startTurn() {
  const view = board(stateOf(card(1, FRONT)), [{ id: 1 }]);
  pictureArrives = false;
  commit(stateOf(card(1, BACK, { transformed: true })), [transformed(1)]);
  await pass(50);
  expect(copies()).toHaveLength(1);
  return view;
}

function expectAtRest() {
  expect(copies()).toHaveLength(0);
  expect(turning()).toHaveLength(0);
  for (const { animation } of played) expect(animation.cancel).toHaveBeenCalled();
}

beforeEach(() => {
  vi.useFakeTimers({
    toFake: ["setTimeout", "clearTimeout", "requestAnimationFrame", "cancelAnimationFrame", "performance"],
  });
  useGameStore.getState().reset();
  useAnimationStore.setState({ activeStep: null, animationNewState: null });
  usePreferencesStore.setState({ animationSpeedMultiplier: 1, battlefieldCardDisplay: "art_crop" });
  vi.mocked(useCardImage).mockClear();
  artless.clear();
  played = [];
  pictureArrives = true;
  reducedMotion = false;
  vi.spyOn(window, "matchMedia").mockImplementation((query) => ({
    media: query,
    get matches() { return reducedMotion; },
    onchange: null,
    addEventListener: (_type: string, listener: () => void) => { motionChanged = listener; },
    removeEventListener: () => {},
    addListener: () => {},
    removeListener: () => {},
    dispatchEvent: () => false,
  }) as unknown as MediaQueryList);
  Object.defineProperty(HTMLElement.prototype, "animate", {
    configurable: true,
    value(this: HTMLElement, keyframes: Keyframe[]) {
      const animation = { onfinish: null, cancel: vi.fn() };
      played.push({ element: this, keyframes, animation });
      return animation;
    },
  });
  Object.defineProperty(HTMLImageElement.prototype, "complete", { configurable: true, get: () => pictureArrives });
  Object.defineProperty(HTMLImageElement.prototype, "naturalWidth", { configurable: true, get: () => 100 });
  Object.defineProperty(HTMLImageElement.prototype, "decode", { configurable: true, value: () => Promise.resolve() });
});

afterEach(() => {
  cleanup();
  useGameStore.getState().reset();
  for (const { target, key, descriptor } of originals) {
    if (descriptor) Object.defineProperty(target, key, descriptor);
    else Reflect.deleteProperty(target, key);
  }
  Reflect.deleteProperty(document, "visibilityState");
  vi.useRealTimers();
  vi.restoreAllMocks();
});

describe("CardTurnLayer", () => {
  it("lays an inert copy of the old face over the tile while the new picture loads", async () => {
    await startTurn();

    const [copy] = copies();
    expect(tile(1).contains(copy)).toBe(true);
    expect(tile(1)).toHaveAttribute("data-card-turning");
    expect(copy).toHaveAttribute("aria-hidden", "true");
    expect(copy).toHaveAttribute("inert");
    expect(copy.textContent).toBe(FRONT);
    expect(copy.querySelectorAll("[id], [data-name]")).toHaveLength(0);
    expect(played).toHaveLength(0);
  });

  it("holds the copy to the file the tile painted, not a new choice from its sizes", async () => {
    board(stateOf(card(1, FRONT)), [{ id: 1 }]);
    const painted = tile(1).querySelector("img")!;
    painted.setAttribute("srcset", "small.png 146w, normal.png 488w");
    painted.setAttribute("sizes", "auto, 200px");
    painted.setAttribute("loading", "lazy");
    Object.defineProperty(painted, "currentSrc", { configurable: true, value: "small.png" });
    pictureArrives = false;
    commit(stateOf(card(1, BACK, { transformed: true })), [transformed(1)]);

    const copied = copies()[0].querySelector("img")!;
    expect(copied).toHaveAttribute("src", "small.png");
    expect(copied).not.toHaveAttribute("srcset");
    expect(copied).not.toHaveAttribute("sizes");
  });

  it("drops the turn when the old face comes back before the rewind is reported", async () => {
    await startTurn();

    act(() => { useGameStore.setState({ gameState: stateOf(card(1, FRONT)) }); });

    expectAtRest();
  });

  it("turns what is inside the tile, never the tile's own box, and ends with the new face", async () => {
    board(stateOf(card(1, FRONT)), [{ id: 1 }]);
    commit(stateOf(card(1, BACK, { transformed: true })), [transformed(1)]);
    await pass(100);

    const closing = rotations("y 0deg");
    expect(closing.map(({ element }) => element)).toContain(copies()[0]);
    expect(closing.map(({ element }) => element)).not.toContain(tile(1));

    finish("y 0deg");
    expect(copies()).toHaveLength(0);
    expect(turning()).toHaveLength(0);
    expect(rotations("y -90deg").length).toBeGreaterThan(0);
    expect(rotations("y -90deg").map(({ element }) => element)).not.toContain(tile(1));

    finish("y -90deg");
    expectAtRest();
    expect(tile(1).textContent).toBe(BACK);
  });

  it("turns anyway once the picture has taken 1.5 s", async () => {
    await startTurn();

    await pass(1300);
    expect(played).toHaveLength(0);
    await pass(300);
    expect(rotations("y 0deg").length).toBeGreaterThan(0);
  });

  it("turns to the text fallback at once when the new art cannot be had", async () => {
    board(stateOf(card(1, FRONT)), [{ id: 1 }]);
    artless.add(BACK);
    pictureArrives = false;
    commit(stateOf(card(1, BACK, { transformed: true })), [transformed(1)]);
    await pass(100);

    expect(rotations("y 0deg").length).toBeGreaterThan(0);
  });

  it("asks for nothing about a face-down card until the update that turns it up", async () => {
    const hidden = card(1, "", { face_down: true });
    board(stateOf(hidden), [{ id: 1 }]);
    const up = stateOf(card(1, "Willbender"));
    act(() => {
      useAnimationStore.setState({
        animationNewState: up,
        activeStep: { effects: [{ event: { type: "TurnedFaceUp", data: { object_id: 1 } }, duration: 200 }], duration: 200, snapshotSeq: 1 },
      });
    });
    expect(requestedNames()).toEqual([]);
    expect(document.body.innerHTML).not.toContain("Willbender");

    commit(up, [{ type: "TurnedFaceUp", data: { object_id: 1, incarnation: 1, zone: "Battlefield" } }]);

    expect(requestedNames()).toContain("Willbender");
    expect(copies()[0].textContent).toBe("Face-down");
  });

  it("starts loading a transform's new face with its step, only for a card face up both ways", () => {
    board(stateOf(card(1, FRONT), card(2, "", { face_down: true })), [{ id: 1 }, { id: 2 }]);
    act(() => {
      useAnimationStore.setState({
        animationNewState: stateOf(card(1, BACK, { transformed: true }), card(2, "Secret Back", { transformed: true })),
        activeStep: {
          effects: [transformed(1), transformed(2)].map((event) => ({ event, duration: 200 })),
          duration: 200,
          snapshotSeq: 1,
        },
      });
    });

    expect(requestedNames()).toContain(BACK);
    expect(requestedNames()).not.toContain("Secret Back");
    expect(copies()).toHaveLength(0);
  });

  it.each([
    ["an undo", () => useGameStore.setState({ rewindCount: useGameStore.getState().rewindCount + 1 })],
    ["a new game", () => useGameStore.setState({ gameSessionGeneration: useGameStore.getState().gameSessionGeneration + 1 })],
    ["a hidden tab", () => {
      Object.defineProperty(document, "visibilityState", { configurable: true, value: "hidden" });
      document.dispatchEvent(new Event("visibilitychange"));
    }],
    ["speed zero", () => usePreferencesStore.setState({ animationSpeedMultiplier: 0 })],
    ["reduced motion switched on", () => { reducedMotion = true; motionChanged(); }],
    ["the card leaving", () => useGameStore.setState({
      gameState: stateOf(card(1, BACK, { zone: "Graveyard" })),
    })],
    ["a new incarnation", () => useGameStore.setState({
      gameState: stateOf(card(1, BACK, { incarnation: 2 })),
    })],
    ["a second turn", () => useGameStore.setState({
      gameState: stateOf(card(1, FRONT)), events: [transformed(1)],
    })],
  ])("shows the current card after %s, waiting or turning", async (_name, interrupt) => {
    const waiting = await startTurn();
    act(() => { interrupt(); });
    await pass(50);
    expectAtRest();
    waiting.unmount();

    useGameStore.getState().reset();
    Reflect.deleteProperty(document, "visibilityState");
    usePreferencesStore.setState({ animationSpeedMultiplier: 1 });
    reducedMotion = false;
    pictureArrives = true;
    played = [];
    board(stateOf(card(1, FRONT)), [{ id: 1 }]);
    commit(stateOf(card(1, BACK, { transformed: true })), [transformed(1)]);
    await pass(100);
    expect(rotations("y 0deg").length).toBeGreaterThan(0);
    act(() => { interrupt(); });
    await pass(50);
    expectAtRest();
  });

  it("drops its copy when it unmounts", async () => {
    const view = await startTurn();
    const element = tile(1);
    const copy = copies()[0];

    view.unmount();

    expect(copy.isConnected).toBe(false);
    expect(element).not.toHaveAttribute("data-card-turning");
  });

  it("turns nothing when the shown face is the same again", async () => {
    board(stateOf(card(1, FRONT)), [{ id: 1 }]);
    commit(stateOf(card(1, FRONT)), [transformed(1), transformed(1)]);
    await pass(100);

    expect(copies()).toHaveLength(0);
    expect(played).toHaveLength(0);
  });

  it.each([
    ["speed zero", () => usePreferencesStore.setState({ animationSpeedMultiplier: 0 })],
    ["reduced motion", () => { reducedMotion = true; }],
  ])("turns nothing at %s", async (_name, set) => {
    board(stateOf(card(1, FRONT)), [{ id: 1 }]);
    set();
    commit(stateOf(card(1, BACK, { transformed: true })), [transformed(1)]);
    await pass(100);

    expect(copies()).toHaveLength(0);
    expect(played).toHaveLength(0);
  });

  it("turns a pile once when all of it transforms", async () => {
    const members = [1, 2];
    board(stateOf(card(1, FRONT), card(2, FRONT)), [{ id: 1, members }]);
    pictureArrives = false;
    commit(
      stateOf(card(1, BACK, { transformed: true }), card(2, BACK, { transformed: true })),
      [transformed(1), transformed(2)],
    );
    await pass(50);

    expect(copies()).toHaveLength(1);
  });

  it("never turns a pile that still holds an unchanged card", async () => {
    board(stateOf(card(1, FRONT), card(2, FRONT)), [{ id: 1, members: [1, 2] }]);
    commit(stateOf(card(1, FRONT), card(2, BACK, { transformed: true })), [transformed(2)]);
    await pass(100);

    expect(copies()).toHaveLength(0);
    expect(played).toHaveLength(0);
  });

  it("turns two cards at once, each waiting only for its own picture", async () => {
    board(stateOf(card(1, FRONT), card(2, "Village Ironsmith")), [{ id: 1 }, { id: 2 }]);
    artless.add("Ironfang");
    pictureArrives = false;
    commit(
      stateOf(card(1, BACK, { transformed: true }), card(2, "Ironfang", { transformed: true })),
      [transformed(1), transformed(2)],
    );
    await pass(100);

    expect(rotations("y 0deg").every(({ element }) => tile(2).contains(element))).toBe(true);
    expect(rotations("y 0deg").length).toBeGreaterThan(0);
    pictureArrives = true;
    fireEvent.load(document.querySelector(`img[src="/${BACK}.png"][alt=""]`)!);
    await pass(100);
    expect(rotations("y 0deg").some(({ element }) => tile(1).contains(element))).toBe(true);
  });
});
