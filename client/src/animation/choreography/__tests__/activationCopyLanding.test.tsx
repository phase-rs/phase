import { act, cleanup, render } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import type { GameEvent, GameState, TokenImageRef } from "../../../adapter/types.ts";
import { CastArcAnimation, CastCardImage } from "../../../components/animation/CastArcAnimation.tsx";
import { StackEntry } from "../../../components/stack/StackEntry.tsx";
import { useAnimationStore } from "../../../stores/animationStore.ts";
import { useGameStore } from "../../../stores/gameStore.ts";
import { usePreferencesStore } from "../../../stores/preferencesStore.ts";
import { buildObjectMap, gameObjectFactory } from "../../../test/factories/gameObjectFactory.ts";
import { buildGameState, buildStackEntry } from "../../../test/factories/gameStateFactory.ts";
import { normalizeEvents } from "../../eventNormalizer.ts";
import type { BoardArcRequest, ChoreographyContext } from "../../presenters/types.ts";
import { ACTIVATION_COPY_MS } from "../../boardMotion.ts";
import { presentActivationCopy } from "../activationCopy.ts";

const SOURCE = 100;
const ENTRY = 70;

/** A card's picture is told apart by the name it was looked up under; `loading` holds the lookup open. */
const lookup = vi.hoisted(() => ({ loading: false, noPicture: "", localized: {} as Record<string, string> }));
vi.mock("../../../hooks/useLocalizedCardContent.ts", () => ({
  useLocalizedCardContent: (name: string | null) => name && lookup.localized[name] ? { name: lookup.localized[name] } : null,
}));
vi.mock("../../../hooks/useCardImage.ts", () => ({
  useCardImage: (cardName: string, options?: { tokenImageRef?: { face_name?: string } | null }) => lookup.loading || cardName === lookup.noPicture
    ? { src: null, isLoading: lookup.loading }
    : { src: `/art/${encodeURIComponent(options?.tokenImageRef?.face_name ?? cardName)}.png`, isLoading: false },
}));
vi.mock("../../../hooks/useEngineCardData.ts", () => ({
  useEngineCardData: () => null,
  useCardParseDetails: () => null,
  useCardRulings: () => [],
}));

interface Copy { face: Parameters<typeof CastCardImage>[0]["snapshot"]; board: BoardArcRequest }
let copies: Copy[];
const context = () => ({
  stepEffects: [], snapshotSeq: 5, pace: 1, vfxQuality: "full", reduceMotion: false,
  classic: {
    spawnCastArc: (face: Copy["face"], _mode: string, _pace: number, board: BoardArcRequest) => copies.push({ face, board }),
  },
}) as unknown as ChoreographyContext;

const stackEntry = buildStackEntry({
  id: ENTRY, source_id: SOURCE, controller: 0,
  kind: { type: "ActivatedAbility", data: { source_id: SOURCE, ability: { targets: [], announced_source_incarnation: 2 } } },
});
const activated: GameEvent = { type: "AbilityActivated", data: { player_id: 0, source_id: SOURCE, kind: "Normal", stack_entry: ENTRY } };
const object = (name: string, zone: "Battlefield" | "Graveyard", incarnation: number) =>
  gameObjectFactory.withId(SOURCE).named(name).creature(1, 1)
    .params({ zone, incarnation, display_visible_to_viewer: true }).build();

function present(pre: GameState, post: GameState): void {
  useGameStore.setState({ gameState: pre });
  useAnimationStore.getState().setAnimationNewState(post);
  for (const effect of normalizeEvents([activated]).flatMap((step) => step.effects)) presentActivationCopy(effect, context());
}

beforeEach(() => {
  copies = [];
  lookup.loading = false;
  lookup.noPicture = "";
  lookup.localized = {};
  useGameStore.getState().reset();
  usePreferencesStore.setState({ battlefieldCardDisplay: "full_card" });
  const permanent = document.createElement("div");
  permanent.setAttribute("data-permanent-card", String(SOURCE));
  permanent.getBoundingClientRect = () => new DOMRect(300, 500, 90, 64);
  Object.defineProperty(permanent, "offsetWidth", { value: 90 });
  Object.defineProperty(permanent, "offsetHeight", { value: 64 });
  document.body.append(permanent);
});

afterEach(() => {
  for (const { board } of copies) board.onSettled?.();
  cleanup();
  document.body.replaceChildren();
  useAnimationStore.getState().clearQueue();
  useGameStore.getState().reset();
  vi.restoreAllMocks();
});

describe("where the activation copy lands", () => {
  // Clone, entered as a copy of Bomat Courier, sacrifices itself for the Courier's ability: on the board it is
  // the Courier, and once it has left it is Clone again (CR 707.5, CR 400.7).
  it("leaves as the Courier the board shows and lands as the picture the stack row paints", async () => {
    let pending: FrameRequestCallback | undefined;
    vi.spyOn(window, "requestAnimationFrame").mockImplementation((callback) => { pending = callback; return 1; });
    vi.spyOn(window, "cancelAnimationFrame").mockImplementation(() => { pending = undefined; });
    vi.spyOn(performance, "now").mockReturnValue(0);
    const advance = (now: number) => act(() => { pending?.(now); });

    const post = buildGameState({ objects: buildObjectMap(object("Clone", "Graveyard", 3)), stack: [stackEntry] });
    present(buildGameState({ objects: buildObjectMap(object("Bomat Courier", "Battlefield", 2)), stack: [] }), post);
    expect(copies).toHaveLength(1);
    const [{ face, board }] = copies;

    useGameStore.setState({ gameState: post });
    const row = render(<StackEntry entry={stackEntry} index={0} isTop isPending={false} cardSize={{ width: 112, height: 156 }} />);
    const rowPicture = row.container.querySelector<HTMLImageElement>("img")!.getAttribute("src");
    expect(rowPicture).toBe("/art/Clone.png");
    row.unmount();

    const flight = { ...board, aim: () => ({ x: 600, y: 180, w: 112, h: 156, angleDeg: 0 }), holdLanding: () => false };
    const done = vi.fn();
    render(<CastArcAnimation snapshot={face} mode="activation-copy" board={flight} onComplete={done} />);
    const layers = () => Array.from(document.querySelector("[data-board-card-flight]")!.firstElementChild!.children) as HTMLElement[];
    const picture = (layer: HTMLElement) => layer.querySelector("img")!;
    for (const layer of layers()) {
      Object.defineProperties(picture(layer), { complete: { value: true }, naturalWidth: { value: 488 } });
      picture(layer).decode = () => Promise.resolve();
    }
    advance(0);
    advance(0);
    const [arrival, departure] = layers();
    expect(picture(departure).getAttribute("src")).toBe("/art/Bomat%20Courier.png");
    expect(departure.style.visibility).toBe("inherit");
    expect(arrival.style.visibility).toBe("hidden");

    // Every frame to the end of the flight, then whatever it takes for the pictures to cross over.
    for (let now = 10; now <= 270; now += 10) advance(now);
    await act(async () => { await Promise.resolve(); });
    for (let now = 280; now <= 600; now += 20) advance(now);
    expect(arrival.style.visibility).toBe("inherit");
    expect(departure.style.visibility).toBe("hidden");
    expect(picture(arrival).getAttribute("src")).toBe(rowPicture);
  });

  // A Clue token sacrificed for its own ability no longer exists (CR 704.5d): only the row's details say
  // what it looked like.
  it("lands a sacrificed token as the row's details show it", () => {
    const details = {
      source_name: "Clue", kind_label: "Ability",
      token_image_ref: { face_name: "Clue token" } as unknown as TokenImageRef,
    };
    const post = buildGameState({ objects: {}, stack: [stackEntry], derived: { stack_entry_details: { [ENTRY]: details } } });
    const clue = gameObjectFactory.withId(SOURCE).named("Clue")
      .params({ zone: "Battlefield", incarnation: 2, display_visible_to_viewer: true, display_source: "Token" }).build();
    present(buildGameState({ objects: buildObjectMap(clue), stack: [] }), post);
    const [{ board }] = copies;

    useGameStore.setState({ gameState: post });
    const row = render(<StackEntry entry={stackEntry} details={details} index={0} isTop isPending={false} cardSize={{ width: 112, height: 156 }} />);
    const rowPicture = row.container.querySelector<HTMLImageElement>("img")!.getAttribute("src");
    expect(rowPicture).toBe("/art/Clue%20token.png");
    row.unmount();

    render(<CastCardImage snapshot={board.endFace} />);
    expect(document.querySelector("img")!.getAttribute("src")).toBe(rowPicture);
  });

  it("fades from the leaving picture to the arriving one instead of switching", async () => {
    let pending: FrameRequestCallback | undefined;
    vi.spyOn(window, "requestAnimationFrame").mockImplementation((callback) => { pending = callback; return 1; });
    vi.spyOn(window, "cancelAnimationFrame").mockImplementation(() => { pending = undefined; });
    vi.spyOn(performance, "now").mockReturnValue(0);
    const advance = (now: number) => act(() => { pending?.(now); });
    const post = buildGameState({ objects: buildObjectMap(object("Clone", "Graveyard", 3)), stack: [stackEntry] });
    present(buildGameState({ objects: buildObjectMap(object("Bomat Courier", "Battlefield", 2)), stack: [] }), post);
    const [{ face, board }] = copies;
    render(<CastArcAnimation snapshot={face} mode="activation-copy" onComplete={vi.fn()}
      board={{ ...board, aim: () => ({ x: 600, y: 180, w: 112, h: 156, angleDeg: 0 }), holdLanding: () => false }} />);
    const layers = Array.from(document.querySelector("[data-board-card-flight]")!.firstElementChild!.children) as HTMLElement[];
    for (const layer of layers) {
      const img = layer.querySelector("img")!;
      Object.defineProperties(img, { complete: { value: true }, naturalWidth: { value: 488 } });
      img.decode = () => Promise.resolve();
    }
    advance(0);
    advance(0);
    for (let now = 10; now < 160; now += 10) advance(now);
    await act(async () => { await Promise.resolve(); });
    advance(170);
    advance(200);
    const [arrival, departure] = layers;
    expect(arrival.style.visibility).toBe("inherit");
    expect(Number(departure.style.opacity)).toBeGreaterThan(0);
    expect(Number(departure.style.opacity)).toBeLessThan(1);
  });

  it("covers the real stack row while its picture is loading, for at most 400 ms", () => {
    const pre = buildGameState({ objects: buildObjectMap(object("Giant Killer", "Battlefield", 2)), stack: [] });
    const post = buildGameState({ objects: buildObjectMap(object("Giant Killer", "Battlefield", 2)), stack: [stackEntry] });
    present(pre, post);
    const [{ board }] = copies;

    lookup.loading = true;
    useGameStore.setState({ gameState: post });
    const { container } = render(<StackEntry entry={stackEntry} index={0} isTop isPending={false} cardSize={{ width: 112, height: 156 }} />);
    // The row is on screen, whole.
    container.querySelector<HTMLElement>("[data-stack-entry]")!.getBoundingClientRect = () => new DOMRect(600, 100, 112, 156);
    const now = vi.spyOn(performance, "now").mockReturnValue(1_000);
    expect(board.holdLanding?.()).toBe(true);
    now.mockReturnValue(1_399);
    expect(board.holdLanding?.()).toBe(true);
    now.mockReturnValue(1_400);
    expect(board.holdLanding?.(), "a picture that never comes").toBe(false);
  });
});

/** Which pictures have arrived, told apart by the URL an image paints. */
const unloaded = new Map<string, Array<() => void>>();
const paintedUrl = (image: HTMLImageElement) =>
  Object.hasOwn(image, "currentSrc") ? image.currentSrc : image.getAttribute("src") ?? "";
function arrives(url: string): void {
  const waiting = unloaded.get(url) ?? [];
  unloaded.delete(url);
  for (const resolve of waiting) resolve();
}

const flightLayers = () =>
  Array.from(document.querySelector("[data-board-card-flight]")!.firstElementChild!.children) as HTMLElement[];

/** The words a layer of the flight writes where nothing hides them. */
function visibleWords(layer: HTMLElement): string {
  return Array.from(layer.querySelectorAll<HTMLElement>("*"))
    .filter((element) => !element.children.length && !hiddenInFlight(element)).map((element) => element.textContent).join("");
}

function hiddenInFlight(element: HTMLElement | null): boolean {
  return element !== null && !element.hasAttribute("data-board-card-flight")
    && (element.style.visibility === "hidden" || hiddenInFlight(element.parentElement));
}

/** What the flight shows: its upper layer while that can be seen, else the one under it. */
function onScreenPicture(): string {
  const [under, over] = flightLayers();
  const layer = over.style.visibility !== "hidden" && over.style.opacity !== "0" ? over : under;
  const images = Array.from(layer.querySelectorAll("img")).filter((image) => !hiddenInFlight(image) && image.getAttribute("src"));
  return images.at(-1)?.getAttribute("src") ?? visibleWords(layer);
}

/** The picture the arriving layer would show, whatever covers it. */
function arrivingPicture(): string {
  const under = document.querySelector("[data-board-card-flight]")!.firstElementChild!.children[0] as HTMLElement;
  const images = Array.from(under.querySelectorAll("img"))
    .filter((image) => image.getAttribute("src") && image.style.visibility !== "hidden");
  return images.at(-1)?.getAttribute("src") ?? "";
}

describe("the handover to the stack row", () => {
  let clock = 0;
  let pending: FrameRequestCallback | undefined;
  beforeEach(() => {
    clock = 0;
    pending = undefined;
    unloaded.clear();
    vi.spyOn(window, "requestAnimationFrame").mockImplementation((callback) => { pending = callback; return 1; });
    vi.spyOn(window, "cancelAnimationFrame").mockImplementation(() => { pending = undefined; });
    vi.spyOn(performance, "now").mockImplementation(() => clock);
    const loaded = (image: HTMLImageElement) => !!image.getAttribute("src") && !unloaded.has(paintedUrl(image));
    vi.spyOn(HTMLImageElement.prototype, "complete", "get").mockImplementation(function (this: HTMLImageElement) { return loaded(this); });
    vi.spyOn(HTMLImageElement.prototype, "naturalWidth", "get").mockImplementation(function (this: HTMLImageElement) { return loaded(this) ? 488 : 0; });
    HTMLImageElement.prototype.decode = function (this: HTMLImageElement) {
      const waiting = unloaded.get(paintedUrl(this));
      return waiting ? new Promise<void>((resolve) => waiting.push(resolve)) : Promise.resolve();
    };
  });
  afterEach(() => { Reflect.deleteProperty(HTMLImageElement.prototype, "decode"); });

  /** Clone, on the board as Bomat Courier, activates the Courier's ability; its row is on the stack. */
  function cloneActivates() {
    const post = buildGameState({ objects: buildObjectMap(object("Clone", "Graveyard", 3)), stack: [stackEntry] });
    present(buildGameState({ objects: buildObjectMap(object("Bomat Courier", "Battlefield", 2)), stack: [] }), post);
    useGameStore.setState({ gameState: post });
    const [copy] = copies;
    const row = render(<StackEntry entry={stackEntry} index={0} isTop isPending={false} cardSize={{ width: 112, height: 156 }} />);
    const element = row.container.querySelector<HTMLElement>("[data-stack-entry]")!;
    element.getBoundingClientRect = () => new DOMRect(600, 100, 112, 156);
    /** Draws the row again, as when something it reads has loaded. */
    const redraw = () => row.rerender(<StackEntry entry={stackEntry} index={0} isTop isPending={false} cardSize={{ width: 112, height: 156 }} />);
    return { ...copy, element, redraw };
  }

  /** Runs the flight as the app does: it is gone as soon as it says it is done. */
  async function fly({ face, board }: Copy, onFrame: () => void = () => {}) {
    let doneAt: number | undefined;
    let askedAt: number | undefined;
    const flight = render(<CastArcAnimation snapshot={face} mode="activation-copy" onComplete={() => { doneAt ??= clock; }}
      board={{ ...board, holdLanding: () => { askedAt ??= clock; return board.holdLanding!(); } }} />);
    let shown = "";
    for (; doneAt === undefined && clock <= 2_000; clock += 10) {
      await act(async () => {
        onFrame();
        const frame = pending;
        pending = undefined;
        frame?.(clock);
        // What the frame itself put on screen: React may commit later than the next one.
        if (doneAt === undefined) shown = onScreenPicture();
        await Promise.resolve();
      });
      if (doneAt !== undefined) break;
    }
    flight.unmount();
    return { shown, doneAt, askedAt };
  }

  it("arrives with the row's small picture while the flight's own is still loading", async () => {
    unloaded.set("/art/Clone.png", []);
    const copy = cloneActivates();
    Object.defineProperty(copy.element.querySelector("img")!, "currentSrc", { value: "/art/Clone-small.png" });
    const seen: string[] = [];
    const { shown, doneAt } = await fly(copy, () => {
      if (document.querySelector("[data-board-card-flight]")) seen.push(onScreenPicture());
    });
    expect(doneAt).toBeDefined();
    expect(seen).toContain("/art/Bomat%20Courier.png");
    expect(shown).toBe("/art/Clone-small.png");
  });

  it("stays with its own picture when that loads before the row's", async () => {
    unloaded.set("/art/row.png", []);
    const copy = cloneActivates();
    Object.defineProperty(copy.element.querySelector("img")!, "currentSrc", { value: "/art/row.png" });
    const seen = new Set<string>();
    const { shown, doneAt } = await fly(copy, () => {
      if (document.querySelector("[data-board-card-flight]")) seen.add(onScreenPicture());
      if (clock === 350) arrives("/art/row.png");
    });
    expect(doneAt).toBeGreaterThanOrEqual(350);
    expect(shown).toBe("/art/Clone.png");
    expect(seen).not.toContain("/art/row.png");
  });

  it("keeps the row's picture when its own loads during the fade", async () => {
    unloaded.set("/art/Clone.png", []);
    const copy = cloneActivates();
    Object.defineProperty(copy.element.querySelector("img")!, "currentSrc", { value: "/art/Clone-small.png" });
    const before: string[] = [];
    const after: string[] = [];
    let arrived = false;
    await fly(copy, () => {
      const flight = document.querySelector("[data-board-card-flight]");
      if (!flight) return;
      const leaving = flight.firstElementChild!.children[1] as HTMLElement;
      const fading = Number(leaving.style.opacity) > 0 && Number(leaving.style.opacity) < 1;
      if (arrived) after.push(arrivingPicture());
      else if (fading) before.push(arrivingPicture());
      if (fading && !arrived) {
        arrived = true;
        arrives("/art/Clone.png");
      }
    });
    expect(before).toContain("/art/Clone-small.png");
    expect(after.length).toBeGreaterThan(1);
    expect(new Set(after)).toEqual(new Set(["/art/Clone-small.png"]));
  });

  // The frame that first paints the landing is followed by a long one.
  it("counts the limit from the first landed frame, across a long frame after it", async () => {
    unloaded.set("/art/Clone.png", []);
    unloaded.set("/art/row.png", []);
    const copy = cloneActivates();
    Object.defineProperty(copy.element.querySelector("img")!, "currentSrc", { value: "/art/row.png" });
    // The clock starts on the second frame, at 10, and the flight lands on the first frame past its length.
    const landedAt = Math.ceil((10 + ACTIVATION_COPY_MS) / 10) * 10;
    const { doneAt } = await fly(copy, () => {
      if (clock === landedAt + 10) clock += 50;
      if (clock >= landedAt + 380) arrives("/art/Clone.png");
    });
    expect(doneAt).toBeGreaterThanOrEqual(landedAt + 390);
    expect(doneAt).toBeLessThanOrEqual(landedAt + 416);
  });

  it("writes the name the row writes when neither has a picture", async () => {
    lookup.noPicture = "Clone";
    lookup.localized = { Clone: "Klon" };
    const { shown, doneAt } = await fly(cloneActivates());
    expect(doneAt).toBeDefined();
    expect(shown).toBe("Klon");
  });

  it("writes the row's name when its translation loads during the fade", async () => {
    lookup.noPicture = "Clone";
    const copy = cloneActivates();
    let translated = false;
    const { shown } = await fly(copy, () => {
      if (translated || !document.querySelector("[data-board-card-flight]")) return;
      const [arriving, leaving] = flightLayers();
      const opacity = Number(leaving.style.opacity || 1);
      if (opacity === 0 || opacity === 1) return;
      expect(visibleWords(arriving)).toBe("Clone");
      translated = true;
      lookup.localized = { Clone: "Klon" };
      copy.redraw();
    });
    expect(translated).toBe(true);
    expect(copy.element.textContent).toContain("Klon");
    expect(shown).toBe("Klon");
  });

  it("shows a translation that loads as the flight is about to go", async () => {
    lookup.noPicture = "Clone";
    const copy = cloneActivates();
    const landedAt = Math.ceil((10 + ACTIVATION_COPY_MS) / 10) * 10;
    const { shown, doneAt } = await fly(copy, () => {
      // Drawn once the landed frame has been painted, and so first read by the frame the flight would go on.
      if (clock !== landedAt) return;
      expect(onScreenPicture()).toBe("Clone");
      lookup.localized = { Clone: "Klon" };
      copy.redraw();
    });
    expect(shown).toBe("Klon");
    expect(doneAt).toBe(landedAt + 20);
  });

  it("goes on fading to the row's name when the stack collapses during the fade", async () => {
    lookup.noPicture = "Clone";
    lookup.localized = { Clone: "Klon" };
    const copy = cloneActivates();
    const leaving: number[] = [];
    const names: string[] = [];
    let collapsed = false;
    await fly(copy, () => {
      const flight = document.querySelector("[data-board-card-flight]");
      if (!flight) return;
      const opacity = Number((flight.firstElementChild!.children[1] as HTMLElement).style.opacity || 1);
      leaving.push(opacity);
      if (collapsed) names.push(visibleWords(flightLayers()[0]));
      if (!collapsed && opacity > 0 && opacity < 1) {
        collapsed = true;
        const tab = document.createElement("div");
        tab.setAttribute("data-testid", "stack-collapsed-tab");
        tab.getBoundingClientRect = () => new DOMRect(900, 200, 40, 90);
        document.body.append(tab);
      }
    });
    expect(collapsed).toBe(true);
    expect(leaving).toEqual([...leaving].sort((a, b) => b - a));
    expect(names.length).toBeGreaterThan(1);
    expect(new Set(names)).toEqual(new Set(["Klon"]));
  });

  it("ends the hold and a late fade at the same deadline", async () => {
    unloaded.set("/art/Clone.png", []);
    unloaded.set("/art/row.png", []);
    const copy = cloneActivates();
    Object.defineProperty(copy.element.querySelector("img")!, "currentSrc", { value: "/art/row.png" });
    let asked: number | undefined;
    const holdLanding = copy.board.holdLanding!;
    copy.board.holdLanding = () => { asked ??= clock; return holdLanding(); };
    const { doneAt, askedAt } = await fly(copy, () => {
      if (asked !== undefined && clock >= asked + 380) arrives("/art/Clone.png");
    });
    expect(doneAt).toBeGreaterThanOrEqual(askedAt! + 390);
    expect(doneAt).toBeLessThanOrEqual(askedAt! + 416);
  });

  it("crosses to Clone over a collapsed stack, which shows no row", async () => {
    const copy = cloneActivates();
    const tab = document.createElement("div");
    tab.setAttribute("data-testid", "stack-collapsed-tab");
    tab.getBoundingClientRect = () => new DOMRect(900, 200, 40, 90);
    document.body.append(tab);
    const { shown } = await fly(copy);
    expect(shown).toBe("/art/Clone.png");
  });

  it("arrives as the name tile when the row has no picture", async () => {
    lookup.noPicture = "Clone";
    const { shown, doneAt } = await fly(cloneActivates());
    expect(doneAt).toBeDefined();
    expect(shown).toContain("Clone");
  });

  // The fitted creature row scrolls with these attributes and no other mark.
  it("sends no copy from a creature the fitted row has scrolled out of sight", () => {
    const row = document.createElement("div");
    row.setAttribute("data-battlefield-row", "creatures");
    row.style.overflowY = "auto";
    row.getBoundingClientRect = () => new DOMRect(0, 250, 800, 100);
    const permanent = document.querySelector<HTMLElement>("[data-permanent-card]")!;
    row.append(permanent);
    document.body.append(row);
    const activate = () => present(
      buildGameState({ objects: buildObjectMap(object("Giant Killer", "Battlefield", 2)), stack: [] }),
      buildGameState({ objects: buildObjectMap(object("Giant Killer", "Battlefield", 2)), stack: [stackEntry] }),
    );
    permanent.getBoundingClientRect = () => new DOMRect(300, 380, 90, 64);
    activate();
    expect(copies).toHaveLength(0);
    permanent.getBoundingClientRect = () => new DOMRect(300, 260, 90, 64);
    activate();
    expect(copies).toHaveLength(1);
  });
});
