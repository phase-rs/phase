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
import { presentActivationCopy } from "../activationCopy.ts";

const SOURCE = 100;
const ENTRY = 70;

/** A card's picture is told apart by the name it was looked up under; `loading` holds the lookup open. */
const lookup = vi.hoisted(() => ({ loading: false }));
vi.mock("../../../hooks/useCardImage.ts", () => ({
  useCardImage: (cardName: string, options?: { tokenImageRef?: { face_name?: string } | null }) => lookup.loading
    ? { src: null, isLoading: true }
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
