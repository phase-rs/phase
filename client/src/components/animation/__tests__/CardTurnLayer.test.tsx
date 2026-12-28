import { act, cleanup, fireEvent, render } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import type { GameEvent, GameObject, GameState, ObjectId } from "../../../adapter/types.ts";
import { animateTileParts } from "../../../animation/cardTurn.ts";
import { useCardImage } from "../../../hooks/useCardImage.ts";
import { useAnimationStore } from "../../../stores/animationStore.ts";
import { useGameStore } from "../../../stores/gameStore.ts";
import { usePreferencesStore } from "../../../stores/preferencesStore.ts";
import { buildGameObject, buildObjectMap, gameObjectFactory } from "../../../test/factories/gameObjectFactory.ts";
import { buildGameState } from "../../../test/factories/gameStateFactory.ts";
import { ArtCropCard } from "../../card/ArtCropCard.tsx";
import { CardImage } from "../../card/CardImage.tsx";
import { tileFaceOf } from "../../card/useTileFace.ts";
import { CardTurnLayer } from "../CardTurnLayer.tsx";

const pictures = vi.hoisted(() => ({
  /** Card names whose art cannot be had: the tile shows text instead. */
  artless: new Set<string>(),
  /** The one picture every request resolves to, or null for each card its own. */
  shared: null as string | null,
  /** Card names whose request has no URL yet. */
  unresolved: new Set<string>(),
  failed: vi.fn(),
}));

vi.mock("../../../hooks/useCardImage.ts", () => ({
  useCardBackImage: () => ({ src: "/back.png", isLoading: false }),
  useCardImage: vi.fn((name: string, options?: { size?: string }) => {
    const isLoading = pictures.unresolved.has(name);
    const found = name !== "" && !isLoading && !pictures.artless.has(name);
    const file = pictures.shared ?? name;
    return {
      src: found ? `/${file}.png` : null,
      rungs: found && options?.size === "small"
        ? { small: `/${file}-small.png`, normal: `/${file}.png` }
        : undefined,
      isLoading,
      advanceFailedSource: pictures.failed,
    };
  }),
}));

vi.mock("../../../hooks/useEngineCardData.ts", () => ({
  useEngineCardData: () => null,
  useLocalizedCardName: (name: string | null) => name,
}));

const FRONT = "Delver of Secrets";
const BACK = "Insectile Aberration";

/** What the next picture's decode does. */
let decode: () => Promise<void> = () => Promise.resolve();
let reducedMotion = false;
const motionListeners = new Set<(event: { matches: boolean }) => void>();
const motionChanged = () => {
  for (const listener of [...motionListeners]) listener({ matches: reducedMotion });
};

interface Played {
  element: HTMLElement;
  keyframes: Keyframe[];
  animation: { onfinish: (() => void) | null; cancel: ReturnType<typeof vi.fn> };
}
let played: Played[] = [];

const originals = ["animate", "decode"].map((key) => {
  const target = key === "animate" ? HTMLElement.prototype : HTMLImageElement.prototype;
  return { target, key, descriptor: Object.getOwnPropertyDescriptor(target, key) };
});

function card(id: ObjectId, name: string, extra: Partial<GameObject> = {}): GameObject {
  return buildGameObject({ id, name, zone: "Battlefield", incarnation: 1, ...extra });
}

function stateOf(...objects: GameObject[]): GameState {
  return buildGameState({ objects: buildObjectMap(...objects), battlefield: objects.map((o) => o.id) });
}

/** A board tile: the box the layer reads around the real card component. */
function Tile({ id, members }: { id: ObjectId; members?: ObjectId[] }) {
  const objects = useGameStore((s) => s.gameState?.objects);
  const fullCard = usePreferencesStore((s) => s.battlefieldCardDisplay === "full_card");
  const object = objects?.[id];
  if (!object || object.zone !== "Battlefield") return null;
  const covered = members ?? [id];
  return (
    <div
      className="permanent-card-face"
      data-permanent-card={id}
      data-object-incarnation={object.incarnation ?? 0}
      data-grouped-ids={covered.length > 1 ? covered.join(" ") : undefined}
      data-grouped-occurrences={members?.map((m) => `${m}:${objects?.[m]?.incarnation ?? 0}`).join(" ")}
    >
      <div className="z-10" id={`face-${id}`}>
        {fullCard
          ? <CardImage tileFace={tileFaceOf(object)} cardName={object.name} size="small" faceDown={object.face_down} />
          : <ArtCropCard objectId={id} keepsFace />}
      </div>
    </div>
  );
}

const tile = (id: ObjectId) => document.querySelector<HTMLElement>(`[data-permanent-card="${id}"]`)!;
const copies = () => document.querySelectorAll(".card-turn-copy");
const turning = () => document.querySelectorAll("[data-card-turning]");
const rotations = (from: string) =>
  played.filter(({ keyframes }) => keyframes[0].rotate === from);
const requestedNames = () => vi.mocked(useCardImage).mock.calls.map(([name]) => name).filter(Boolean);
/** The tile's own picture, not the copy's. */
const ownImage = (id: ObjectId) => [...tile(id).querySelectorAll("img")]
  .find((image) => !image.closest(".card-turn-copy"))!;
const probe = () => document.querySelector<HTMLImageElement>(".invisible.fixed img");

/** The tile's picture arrives, then decodes or fails to. */
async function arrive(id: ObjectId) {
  await act(async () => { fireEvent.load(ownImage(id)); });
}

async function pass(ms: number) {
  await act(() => vi.advanceTimersByTimeAsync(ms));
}

function commit(state: GameState, events: GameEvent[], extra: { rewindCount?: number; lastCommittedSeq?: number } = {}) {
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

/** Renders tiles showing `before`, painted, with the layer beside them. */
async function board(before: GameState, tiles: Array<{ id: ObjectId; members?: ObjectId[] }>) {
  act(() => { useGameStore.setState({ gameState: before, events: [], eventsPresented: false }); });
  const layout = (next: Array<{ id: ObjectId; members?: ObjectId[] }>) => (
    <>
      {next.map((props) => <Tile key={props.id} {...props} />)}
      <CardTurnLayer />
    </>
  );
  const view = render(layout(tiles));
  for (const { id } of tiles) {
    if (tile(id).querySelector("img")) await arrive(id);
  }
  return { ...view, regroup: (next: typeof tiles) => act(() => { view.rerender(layout(next)); }) };
}

/** A Delver on the board, transforming: the copy lies on it, waiting. */
async function startTurn() {
  const view = await board(stateOf(card(1, FRONT)), [{ id: 1 }]);
  commit(stateOf(card(1, BACK, { transformed: true })), [transformed(1)]);
  await pass(50);
  expect(copies()).toHaveLength(1);
  return view;
}

function expectAtRest() {
  expect(copies()).toHaveLength(0);
  expect(document.querySelectorAll(".card-turn-ring, [data-card-turn-ring]")).toHaveLength(0);
  expect(turning()).toHaveLength(0);
  for (const { animation } of played) expect(animation.cancel).toHaveBeenCalled();
}

beforeEach(() => {
  vi.useFakeTimers({
    toFake: ["setTimeout", "clearTimeout", "requestAnimationFrame", "cancelAnimationFrame", "performance"],
  });
  useGameStore.getState().reset();
  useGameStore.setState({ lastCommittedSeq: 0, pendingUndoId: null });
  useAnimationStore.getState().clearQueue();
  useAnimationStore.setState({ abandonedSnapshotSeq: 0, presentationSnapshotSeq: 0 });
  usePreferencesStore.setState({ animationSpeedMultiplier: 1, battlefieldCardDisplay: "art_crop" });
  vi.mocked(useCardImage).mockClear();
  pictures.artless.clear();
  pictures.shared = null;
  pictures.unresolved.clear();
  pictures.failed.mockClear();
  played = [];
  decode = () => Promise.resolve();
  reducedMotion = false;
  motionListeners.clear();
  vi.spyOn(window, "matchMedia").mockImplementation((query) => ({
    media: query,
    get matches() { return reducedMotion; },
    onchange: null,
    addEventListener: (_type: string, listener: (event: { matches: boolean }) => void) => {
      motionListeners.add(listener);
    },
    removeEventListener: (_type: string, listener: (event: { matches: boolean }) => void) => {
      motionListeners.delete(listener);
    },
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
  Object.defineProperty(HTMLImageElement.prototype, "decode", { configurable: true, value: () => decode() });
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

/** What a skip does to the store. */
const skip = () => useAnimationStore.getState().clearQueue({ keepFlightVeils: true });

const interruptions: Array<[string, () => void]> = [
  ["a skip", skip],
  ["an undo", () => useGameStore.setState({ rewindCount: useGameStore.getState().rewindCount + 1 })],
  ["a pending undo", () => useGameStore.setState({ pendingUndoId: 1 })],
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
];

describe("CardTurnLayer", () => {
  it("lays an inert copy of the old face over the tile while the new picture loads", async () => {
    await startTurn();

    const [copy] = copies();
    expect(tile(1).contains(copy)).toBe(true);
    expect(tile(1)).toHaveAttribute("data-card-turning");
    expect(copy).toHaveAttribute("aria-hidden", "true");
    expect(copy).toHaveAttribute("inert");
    expect(copy.textContent).toContain(FRONT);
    expect(copy.querySelectorAll("[id], [data-painted-face]")).toHaveLength(0);
    expect(played).toHaveLength(0);
  });

  it.each(["art_crop", "full_card"] as const)("waits until the %s tile has decoded the new picture", async (display) => {
    usePreferencesStore.setState({ battlefieldCardDisplay: display });
    await startTurn();
    await pass(500);
    expect(played).toHaveLength(0);

    let decoded!: () => void;
    decode = () => new Promise<void>((resolve) => { decoded = resolve; });
    await arrive(1);
    await pass(100);
    expect(played).toHaveLength(0);

    await act(async () => { decoded(); });
    await pass(50);
    expect(rotations("y 0deg").length).toBeGreaterThan(0);
  });

  it.each(["art_crop", "full_card"] as const)("turns to text on the %s tile when the picture fails to decode", async (display) => {
    usePreferencesStore.setState({ battlefieldCardDisplay: display });
    await startTurn();

    decode = () => Promise.reject(new Error("broken"));
    await arrive(1);
    await pass(50);

    expect(rotations("y 0deg").length).toBeGreaterThan(0);
    expect(ownImage(1).style.opacity).toBe("0");
    expect(pictures.failed).toHaveBeenCalledWith(`/${BACK}.png`);
  });

  /** The printed card: a 1/1 Human Wizard that transforms into a 3/2 Human Insect. */
  const delver = () => gameObjectFactory.creature(1, 1).onBattlefield().withId(1).named(FRONT).colored("Blue")
    .params({ incarnation: 1, card_types: { subtypes: ["Human", "Wizard"] } }).build();
  const aberration = () => gameObjectFactory.creature(3, 2).onBattlefield().withId(1).named(BACK).colored("Blue")
    .params({ incarnation: 1, transformed: true, keywords: ["Flying"], card_types: { subtypes: ["Human", "Insect"] } }).build();

  it("turns at once when the new face's request resolves to the picture already decoded", async () => {
    pictures.shared = "one-picture";
    await board(stateOf(delver()), [{ id: 1 }]);
    const decoded = ownImage(1);
    commit(stateOf(aberration()), [transformed(1)]);
    expect(copies()).toHaveLength(1);
    await pass(100);

    expect(requestedNames()).toEqual(expect.arrayContaining([FRONT, BACK]));
    expect(ownImage(1)).toBe(decoded);
    expect(rotations("y 0deg").length).toBeGreaterThan(0);
  });

  it("waits for the new face's picture to load when its request first has no URL, even for the same file", async () => {
    pictures.shared = "one-picture";
    await board(stateOf(delver()), [{ id: 1 }]);
    const decoded = ownImage(1);
    pictures.unresolved.add(BACK);
    commit(stateOf(aberration()), [transformed(1)]);
    await pass(100);
    expect(tile(1).textContent).toContain(BACK);
    expect(rotations("y 0deg")).toHaveLength(0);

    // The URL arrives, and with it another image element that has loaded nothing.
    pictures.unresolved.clear();
    act(() => { useGameStore.setState({ gameState: stateOf(aberration()) }); });
    await pass(100);
    expect(ownImage(1)).not.toBe(decoded);
    expect(ownImage(1)).toHaveAttribute("src", decoded.getAttribute("src"));
    expect(rotations("y 0deg")).toHaveLength(0);

    await arrive(1);
    await pass(50);
    expect(rotations("y 0deg").length).toBeGreaterThan(0);
  });

  it("holds the copy to the file the tile painted, not a new choice from its sizes", async () => {
    usePreferencesStore.setState({ battlefieldCardDisplay: "full_card" });
    await board(stateOf(card(1, FRONT)), [{ id: 1 }]);
    Object.defineProperty(ownImage(1), "currentSrc", { configurable: true, value: "small.png" });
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
    await startTurn();
    await arrive(1);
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
    expect(tile(1).textContent).toContain(BACK);
  });

  it("turns anyway once the picture has taken 1.5 s", async () => {
    await startTurn();

    await pass(1300);
    expect(played).toHaveLength(0);
    await pass(300);
    expect(rotations("y 0deg").length).toBeGreaterThan(0);
  });

  it("turns to the text fallback at once when the new art cannot be had", async () => {
    await board(stateOf(card(1, FRONT)), [{ id: 1 }]);
    pictures.artless.add(BACK);
    commit(stateOf(card(1, BACK, { transformed: true })), [transformed(1)]);
    await pass(100);

    expect(rotations("y 0deg").length).toBeGreaterThan(0);
  });

  it("asks for nothing about a face-down card until the update that turns it up", async () => {
    await board(stateOf(card(1, "", { face_down: true })), [{ id: 1 }]);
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
    expect(copies()[0].textContent).not.toContain("Willbender");
  });

  const offer = (events: GameEvent[], after: GameState) => act(() => {
    useAnimationStore.setState({
      animationNewState: after,
      activeStep: { effects: events.map((event) => ({ event, duration: 200 })), duration: 200, snapshotSeq: 1 },
    });
  });

  it("starts loading a transform's new face with its step, only for a card face up both ways", async () => {
    await board(stateOf(card(1, FRONT), card(2, "", { face_down: true })), [{ id: 1 }, { id: 2 }]);
    offer(
      [transformed(1), transformed(2)],
      stateOf(card(1, BACK, { transformed: true }), card(2, "Secret Back", { transformed: true })),
    );

    expect(requestedNames()).toContain(BACK);
    expect(requestedNames()).not.toContain("Secret Back");
    expect(copies()).toHaveLength(0);
  });

  it("loads nothing ahead for a card that will be a new object", async () => {
    await board(stateOf(card(1, FRONT)), [{ id: 1 }]);
    offer([transformed(1)], stateOf(card(1, BACK, { transformed: true, incarnation: 2 })));

    expect(requestedNames()).not.toContain(BACK);
  });

  it("warms the responsive source the full-card tile picks, in its box", async () => {
    usePreferencesStore.setState({ battlefieldCardDisplay: "full_card" });
    await board(stateOf(card(1, FRONT)), [{ id: 1 }]);
    Object.defineProperty(ownImage(1), "offsetWidth", { configurable: true, value: 90 });
    Object.defineProperty(ownImage(1), "offsetHeight", { configurable: true, value: 126 });
    offer([transformed(1)], stateOf(card(1, BACK, { transformed: true })));

    expect(probe()!.getAttribute("srcset")).toContain(`/${BACK}-small.png`);
    expect(probe()).toHaveAttribute("sizes", "auto, 200px");
    expect(probe()!.style.width).toBe("90px");
  });

  it.each([
    ["its update commits", () => useGameStore.setState({ lastCommittedSeq: 1 })],
    ["its update is abandoned", () => useAnimationStore.setState({ abandonedSnapshotSeq: 1 })],
    ["the queue drains without it", () => useAnimationStore.setState({ activeStep: null })],
  ])("retires the preload once %s", async (_name, end) => {
    await board(stateOf(card(1, FRONT)), [{ id: 1 }]);
    offer([transformed(1)], stateOf(card(1, BACK, { transformed: true })));
    expect(probe()).not.toBeNull();

    act(() => { end(); });

    expect(probe()).toBeNull();
  });

  it.each(interruptions)("shows the current card after %s while waiting", async (_name, interrupt) => {
    await startTurn();

    act(() => { interrupt(); });
    await pass(50);

    expectAtRest();
  });

  it.each(interruptions)("shows the current card after %s while closing", async (_name, interrupt) => {
    await startTurn();
    await arrive(1);
    await pass(100);
    expect(rotations("y 0deg").length).toBeGreaterThan(0);

    act(() => { interrupt(); });
    await pass(50);

    expectAtRest();
  });

  it.each(interruptions)("shows the current card after %s while opening", async (_name, interrupt) => {
    await startTurn();
    await arrive(1);
    await pass(100);
    finish("y 0deg");
    expect(rotations("y -90deg").length).toBeGreaterThan(0);

    act(() => { interrupt(); });
    await pass(50);

    expectAtRest();
  });

  it("turns the tile's own glow and outline with the card, in both halves", async () => {
    await startTurn();
    const ring = () => tile(1).querySelector<HTMLElement>(".card-turn-ring");
    tile(1).style.boxShadow = "0 0 24px 10px gold";
    await arrive(1);
    await pass(100);

    expect(ring()).not.toBeNull();
    expect(tile(1)).toHaveAttribute("data-card-turn-ring");
    expect(rotations("y 0deg").map(({ element }) => element)).toContain(ring());
    expect(ring()!.style.boxShadow).toContain("gold");

    // A glow that changes while the card turns is followed.
    tile(1).style.boxShadow = "0 0 4px 1px red";
    finish("y 0deg");
    await pass(50);
    expect(rotations("y -90deg").map(({ element }) => element)).toContain(ring());
    expect(ring()!.style.boxShadow).toContain("red");

    finish("y -90deg");
    expectAtRest();
  });

  it("paints the old picture's own pixels into the copy, so it is never blank while loading", async () => {
    const drawImage = vi.fn();
    vi.spyOn(HTMLCanvasElement.prototype, "getContext").mockReturnValue({ drawImage } as never);
    await board(stateOf(card(1, FRONT)), [{ id: 1 }]);
    const picture = ownImage(1);
    Object.defineProperty(picture, "complete", { configurable: true, value: true });
    Object.defineProperty(picture, "naturalWidth", { configurable: true, value: 626 });
    Object.defineProperty(picture, "naturalHeight", { configurable: true, value: 457 });
    commit(stateOf(card(1, BACK, { transformed: true })), [transformed(1)]);

    expect(copies()[0].querySelector("img")).toBeNull();
    const canvas = copies()[0].querySelector("canvas")!;
    expect(canvas.width).toBe(626);
    expect(canvas.className).toContain("object-cover");
    expect(drawImage).toHaveBeenCalledWith(picture, 0, 0, 626, 457);
  });

  it("keeps the old side's markers where and how the tile painted them", async () => {
    await board(stateOf(card(1, FRONT)), [{ id: 1 }]);
    // As the board styles them: by their place in the tile, and by a measured fit.
    const rules = document.createElement("style");
    rules.textContent = `.permanent-card-face > .counted-keyword-strip { top: 21px; }
      .permanent-status-pill[data-status-fit="icon"] { padding-left: 3px; visibility: visible; }`;
    document.head.append(rules);
    tile(1).insertAdjacentHTML("beforeend", `<div class="counted-keyword-strip"></div>
      <div class="permanent-status-lane"><span class="permanent-status-pill" data-status-fit="icon"></span></div>`);
    const offsetWidth = vi.spyOn(tile(1), "offsetWidth", "get").mockReturnValue(120);
    commit(stateOf(card(1, BACK, { transformed: true })), [transformed(1)]);

    const [copy] = copies();
    expect(getComputedStyle(copy.querySelector(".counted-keyword-strip")!).top).toBe("21px");
    expect(getComputedStyle(copy.querySelector(".permanent-status-pill")!).paddingLeft).toBe("3px");
    // The new face can stand in a row of smaller cards.
    offsetWidth.mockReturnValue(60);
    await pass(20);
    expect(copy.querySelector<HTMLElement>(".card-turn-markers")!.style.scale).toBe("0.5");
    // A swing hides the tile it copies for itself.
    tile(1).style.visibility = "hidden";
    expect(getComputedStyle(copy.querySelector(".permanent-status-pill")!).visibility).toBe("hidden");
    rules.remove();
  });

  it("turns a marker that undoes the board's zoom around the tile's own centre", () => {
    const board = document.createElement("div");
    board.innerHTML = "<div></div>";
    const marker = board.firstElementChild as HTMLElement;
    const measure = (element: HTMLElement, sizes: Record<string, number>) => {
      for (const [name, value] of Object.entries(sizes)) Object.defineProperty(element, name, { value });
    };
    measure(board, { offsetWidth: 200, offsetHeight: 140, currentCSSZoom: 0.5 });
    measure(marker, { offsetLeft: 4, offsetTop: 21, currentCSSZoom: 1 });
    animateTileParts(board, "rotate", ["y 0deg"], {});

    expect(played.map(({ keyframes }) => keyframes)).toEqual([[{ rotate: "y 0deg", transformOrigin: "46px 14px" }]]);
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
    await board(stateOf(card(1, FRONT)), [{ id: 1 }]);
    commit(stateOf(card(1, FRONT)), [transformed(1), transformed(1)]);
    await pass(100);

    expect(copies()).toHaveLength(0);
    expect(played).toHaveLength(0);
  });

  it.each([
    ["speed zero", () => usePreferencesStore.setState({ animationSpeedMultiplier: 0 })],
    ["reduced motion", () => { reducedMotion = true; }],
  ])("turns nothing at %s", async (_name, set) => {
    await board(stateOf(card(1, FRONT)), [{ id: 1 }]);
    set();
    commit(stateOf(card(1, BACK, { transformed: true })), [transformed(1)]);
    await pass(100);

    expect(copies()).toHaveLength(0);
    expect(played).toHaveLength(0);
  });

  it("turns nothing for an update skipped before it committed, and turns the next one", async () => {
    await board(stateOf(card(1, FRONT)), [{ id: 1 }]);
    act(() => {
      useAnimationStore.getState().enqueueSteps(
        [{ effects: [{ event: transformed(1), duration: 200 }], duration: 200 }], 1, 1,
      );
      skip();
    });
    commit(stateOf(card(1, BACK, { transformed: true })), [transformed(1)], { lastCommittedSeq: 1 });
    await pass(100);
    expect(copies()).toHaveLength(0);
    expect(played).toHaveLength(0);

    await arrive(1);
    commit(stateOf(card(1, FRONT)), [transformed(1)], { lastCommittedSeq: 2 });
    expect(copies()).toHaveLength(1);
  });

  it("keeps a turn going when the queue only drains", async () => {
    await startTurn();
    act(() => { useAnimationStore.getState().advanceStep(); });
    await pass(50);

    expect(copies()).toHaveLength(1);
  });

  /** Tile 1's picture counts as loaded, so a copy paints its pixels. */
  function paintable() {
    const drawImage = vi.fn();
    vi.spyOn(HTMLCanvasElement.prototype, "getContext").mockReturnValue({ drawImage } as never);
    const picture = ownImage(1);
    Object.defineProperty(picture, "complete", { configurable: true, value: true });
    Object.defineProperty(picture, "naturalWidth", { configurable: true, value: 626 });
    Object.defineProperty(picture, "naturalHeight", { configurable: true, value: 457 });
    return { drawImage, picture };
  }

  it("copies a pile's tile once, however many of its cards turn", async () => {
    const ids = Array.from({ length: 10 }, (_, index) => index + 1);
    await board(stateOf(...ids.map((id) => card(id, FRONT))), [{ id: 1, members: ids }]);
    const { drawImage } = paintable();
    commit(stateOf(...ids.map((id) => card(id, BACK, { transformed: true }))), ids.map(transformed));
    await pass(50);

    expect(copies()).toHaveLength(1);
    expect(drawImage).toHaveBeenCalledTimes(1);
  });

  it("gives each tile the old side when a pile splits as it turns", async () => {
    const view = await board(stateOf(card(1, FRONT), card(2, FRONT)), [{ id: 1, members: [1, 2] }]);
    const { drawImage, picture } = paintable();
    act(() => {
      bothTransform();
      view.regroup([{ id: 1 }, { id: 2 }]);
    });
    await pass(50);

    for (const id of [1, 2]) expect(tile(id).querySelector(".card-turn-copy")?.textContent).toContain(FRONT);
    // A cloned canvas is blank: the second is painted from the first.
    expect(drawImage.mock.calls.map(([source]) => source))
      .toEqual([picture, tile(1).querySelector(".card-turn-copy canvas")]);
  });

  const bothTransform = () => commit(
    stateOf(card(1, BACK, { transformed: true }), card(2, BACK, { transformed: true })),
    [transformed(1), transformed(2)],
  );

  it("turns a pile once when all of it transforms", async () => {
    await board(stateOf(card(1, FRONT), card(2, FRONT)), [{ id: 1, members: [1, 2] }]);
    bothTransform();
    await pass(50);

    expect(copies()).toHaveLength(1);
  });

  it("never turns a pile that still holds an unchanged card", async () => {
    await board(stateOf(card(1, FRONT), card(2, FRONT)), [{ id: 1, members: [1, 2] }]);
    commit(stateOf(card(1, FRONT), card(2, BACK, { transformed: true })), [transformed(2)]);
    await pass(100);

    expect(copies()).toHaveLength(0);
    expect(played).toHaveLength(0);
  });

  it("keeps one turn when two turning cards end up under one tile", async () => {
    const view = await board(stateOf(card(1, FRONT), card(2, FRONT)), [{ id: 1 }, { id: 2 }]);
    bothTransform();
    await pass(50);
    expect(copies()).toHaveLength(2);

    view.regroup([{ id: 1, members: [1, 2] }]);
    await pass(50);

    expect(copies()).toHaveLength(1);
    expect(tile(1)).toHaveAttribute("data-card-turning");
    await pass(1600);
    finish("y 0deg");
    finish("y -90deg");
    expectAtRest();
  });

  it("ends a turn when its pile gains an unchanged card while closing", async () => {
    const view = await board(
      stateOf(card(1, FRONT), card(2, FRONT), card(3, FRONT)),
      [{ id: 1, members: [1, 2] }],
    );
    commit(
      stateOf(card(1, BACK, { transformed: true }), card(2, BACK, { transformed: true }), card(3, FRONT)),
      [transformed(1), transformed(2)],
    );
    await pass(1600);
    expect(rotations("y 0deg").length).toBeGreaterThan(0);

    view.regroup([{ id: 1, members: [1, 2, 3] }]);
    await pass(50);

    expectAtRest();
  });

  it("ends a turn when a pile member comes back as a new object while closing", async () => {
    const view = await board(stateOf(card(1, FRONT), card(2, FRONT)), [{ id: 1, members: [1, 2] }]);
    bothTransform();
    await pass(1600);
    expect(rotations("y 0deg").length).toBeGreaterThan(0);

    // Card 2 left and returned: the same id, on the tile again, as another object.
    act(() => {
      useGameStore.setState({
        gameState: stateOf(card(1, BACK, { transformed: true }), card(2, BACK, { transformed: true, incarnation: 2 })),
      });
    });
    view.regroup([{ id: 1, members: [1, 2] }]);
    await pass(50);

    expectAtRest();
  });

  it("ends a pile's turn on a new turn of any card under it, and starts none there", async () => {
    const view = await board(stateOf(card(1, FRONT), card(2, FRONT)), [{ id: 1, members: [1, 2] }]);
    bothTransform();
    await pass(50);
    expect(copies()).toHaveLength(1);

    // The pile splits in the same update, so card 2 gets a tile of its own.
    act(() => {
      commit(stateOf(card(1, BACK, { transformed: true }), card(2, FRONT)), [transformed(2)]);
      view.regroup([{ id: 1 }, { id: 2 }]);
    });
    await pass(100);

    expect(tile(2)).not.toBeNull();
    expectAtRest();
  });

  it("starts no turn while an undo is pending", async () => {
    await board(stateOf(card(1, FRONT)), [{ id: 1 }]);
    act(() => { useGameStore.setState({ pendingUndoId: 1 }); });
    commit(stateOf(card(1, BACK, { transformed: true })), [transformed(1)]);
    await pass(100);

    expect(copies()).toHaveLength(0);
    expect(played).toHaveLength(0);
  });

  it.each([
    ["an undo is pending", () => useGameStore.setState({ pendingUndoId: 1 })],
    ["its update has committed", () => useGameStore.setState({ lastCommittedSeq: 1 })],
    ["its update was abandoned", () => useAnimationStore.setState({ abandonedSnapshotSeq: 1 })],
  ])("preloads nothing for a step that starts after %s", async (_name, first) => {
    await board(stateOf(card(1, FRONT)), [{ id: 1 }]);
    act(() => { first(); });
    offer([transformed(1)], stateOf(card(1, BACK, { transformed: true })));

    expect(probe()).toBeNull();
    expect(requestedNames()).not.toContain(BACK);
  });

  it("turns two cards at once, each waiting only for its own picture", async () => {
    await board(stateOf(card(1, FRONT), card(2, "Village Ironsmith")), [{ id: 1 }, { id: 2 }]);
    pictures.artless.add("Ironfang");
    commit(
      stateOf(card(1, BACK, { transformed: true }), card(2, "Ironfang", { transformed: true })),
      [transformed(1), transformed(2)],
    );
    await pass(100);

    expect(rotations("y 0deg").every(({ element }) => tile(2).contains(element))).toBe(true);
    expect(rotations("y 0deg").length).toBeGreaterThan(0);
    await arrive(1);
    await pass(100);
    expect(rotations("y 0deg").some(({ element }) => tile(1).contains(element))).toBe(true);
  });
});
