import { act, cleanup, fireEvent, render, screen, within } from "@testing-library/react";
import type * as FramerMotion from "framer-motion";
import { afterEach, beforeEach, expect, it, vi } from "vitest";

import type { GameEvent } from "../../../adapter/types.ts";
import { normalizeEvents } from "../../../animation/eventNormalizer.ts";
import { trackFlight } from "../../../animation/presentationTail.ts";
import { useAnimationStore } from "../../../stores/animationStore.ts";
import { useGameStore } from "../../../stores/gameStore.ts";
import { useLibraryRiffleStore } from "../../../stores/libraryRiffleStore.ts";
import { usePreferencesStore } from "../../../stores/preferencesStore.ts";
import { gameObjectFactory } from "../../../test/factories/gameObjectFactory.ts";
import { buildLegalActionsResult, gameStateFactory } from "../../../test/factories/gameStateFactory.ts";
import { setGameStoreForTest } from "../../../test/helpers/gameStoreHelpers.ts";
import { AnimationOverlay } from "../../animation/AnimationOverlay.tsx";
import { LibraryPile } from "../LibraryPile.tsx";

const motion = vi.hoisted(() => ({ reduced: false }));
vi.mock("framer-motion", async (importOriginal) => ({
  ...(await importOriginal<typeof FramerMotion>()),
  useReducedMotion: () => motion.reduced,
}));
vi.mock("../../animation/ParticleCanvas.tsx", () => ({ ParticleCanvas: () => null }));
vi.mock("../../../hooks/useCardImage.ts", () => ({
  useCardImage: () => ({ src: null, isLoading: false }),
  useCardBackImage: () => ({ src: "back.png", isLoading: false }),
}));

const TOP = 11;
const RIFFLE = '[data-library-pile="0"] > [data-library-riffle]';
const containerRef = { current: null };
const riffle = () => document.querySelector<HTMLElement>(RIFFLE);
let now: number;
let seq: number;

beforeEach(() => {
  vi.useFakeTimers();
  now = 1000;
  seq = 0;
  motion.reduced = false;
  vi.spyOn(performance, "now").mockImplementation(() => now);
  usePreferencesStore.setState({
    animationSpeedMultiplier: 1, cardAnimationStyle: "classic", vfxQuality: "full",
    pacingMultipliers: { effects: 1, combat: 1, banners: 1 },
  });
});

afterEach(() => {
  cleanup();
  useAnimationStore.getState().clearQueue();
  useLibraryRiffleStore.setState({ bySeat: new Map() });
  useGameStore.getState().reset();
  vi.restoreAllMocks();
  vi.useRealTimers();
});

function tree(key = "focused") {
  return <><LibraryPile key={key} playerId={0} /><AnimationOverlay containerRef={containerRef} /></>;
}

function reportShuffle(playerId = 0) {
  act(() => {
    const animation = useAnimationStore.getState();
    if (animation.activeStep) animation.advanceStep();
    const event: GameEvent = { type: "PlayerPerformedAction", data: { player_id: playerId, action: "ShuffledLibrary" } };
    animation.enqueueSteps(normalizeEvents([event]), ++seq);
  });
}

function boardState(faceUp: boolean, count: number) {
  const top = gameObjectFactory.withId(TOP).named("Forest").ownedBy(0).inLibrary()
    .params({ display_visible_to_viewer: faceUp }).build();
  return gameStateFactory.withPlayers({ id: 0, library: [TOP, 12, 13].slice(0, count) }, { id: 1, library: [21, 22] })
    .withObjects(top).priority(0).build();
}

function seedBoard(faceUp = false, count = 3) {
  setGameStoreForTest({ gameMode: "local", gameState: boardState(faceUp, count) });
}

function start({ faceUp = false, count = 3, reportSeat = 0 } = {}) {
  seedBoard(faceUp, count);
  const rendered = render(tree());
  reportShuffle(reportSeat);
  return rendered;
}

it("renders eight inert shuffle backs on top of the resting back and removes them at animation end", () => {
  start();
  const backs = riffle()!;
  expect(backs).toHaveAttribute("inert");
  expect(backs).toHaveAttribute("aria-hidden", "true");
  expect(backs).toHaveClass("pointer-events-none");
  expect(backs.querySelectorAll("img")).toHaveLength(8);
  expect(backs.parentElement?.querySelector("button img")).toBeInTheDocument();
  expect(backs.style.getPropertyValue("--riffle-length")).toBe("600ms");
  fireEvent(backs, Object.assign(new Event("animationend", { bubbles: true }), { animationName: "library-riffle-bump" }));
  expect(riffle()).toBeNull();
  expect(useLibraryRiffleStore.getState().bySeat.has(0)).toBe(false);
});

it("leaves this pile alone when a different seat shuffles", () => {
  start({ reportSeat: 1 });
  expect(useLibraryRiffleStore.getState().bySeat.has(1)).toBe(true);
  expect(riffle()).toBeNull();
});

it("does not put riffle backs on a one-card pile", () => {
  start({ count: 1 });
  expect(riffle()).toBeNull();
});

it("covers the stale searched face before the hidden top commits", () => {
  seedBoard(true, 2);
  render(tree());
  expect(screen.getByRole("img", { name: "Forest" })).toBeInTheDocument();
  act(() => useAnimationStore.getState().setAnimationNewState(boardState(false, 2)));
  reportShuffle();

  expect(riffle()).toBeInTheDocument();
  expect(within(riffle()!.parentElement!).getByRole("img", { name: "Card back" })).toBeInTheDocument();
  expect(screen.queryByRole("img", { name: "Forest" })).not.toBeInTheDocument();
});

it.each([
  { count: 3, faceUp: true },
  { count: 1, faceUp: false },
  { count: 0, faceUp: false },
])("retires a riffle after a later commit ($count cards, face up: $faceUp)", ({ count, faceUp }) => {
  const { container } = start();
  const legalResult = buildLegalActionsResult();
  const commit = (snapshotSeq: number, visible = false, cards = 3) => act(() => {
    useGameStore.getState().commitEngineSnapshot({ state: boardState(visible, cards), legalResult, seq: snapshotSeq });
  });

  commit(seq);
  expect(riffle()).toBeInTheDocument();
  now += 100;
  commit(seq + 1, faceUp, count);
  expect(riffle()).toBeNull();
  if (faceUp) expect(screen.getByRole("img", { name: "Forest" })).toBeInTheDocument();

  now += 100;
  commit(seq + 2);
  expect(container.querySelector("[data-pile-count]")).toHaveTextContent("3");
  expect(riffle()).toBeNull();
});

it.each([
  { faceUp: true, count: 2 },
  { faceUp: false, count: 1 },
])("never replays an ineligible shuffle on a later snapshot ($faceUp, $count)", ({ faceUp, count }) => {
  seedBoard(faceUp);
  render(tree());
  act(() => useAnimationStore.getState().setAnimationNewState(boardState(faceUp, count)));
  reportShuffle();
  expect(riffle()).toBeNull();
  if (faceUp) expect(screen.getByRole("img", { name: "Forest" })).toBeInTheDocument();

  act(() => useAnimationStore.getState().setAnimationNewState(boardState(false, 3)));
  seedBoard();
  expect(riffle()).toBeNull();
  expect(useLibraryRiffleStore.getState().bySeat.has(0)).toBe(false);
});

it.each([0, 1])("does not riffle when the shuffle refills a committed %i-card library", (count) => {
  seedBoard(false, count);
  const { container } = render(tree());
  const filled = boardState(false, 3);
  act(() => useAnimationStore.getState().setAnimationNewState(filled));
  reportShuffle();
  expect(container.querySelectorAll('[data-library-pile="0"]')).toHaveLength(count);
  expect(riffle()).toBeNull();

  now += 100;
  act(() => {
    useGameStore.getState().commitEngineSnapshot({ state: filled, legalResult: buildLegalActionsResult(), seq });
  });
  expect(container.querySelector("[data-pile-count]")).toHaveTextContent("3");
  expect(riffle()).toBeNull();
  reportShuffle();
  expect(riffle()).toBeInTheDocument();
});

it("keeps the running DOM and start time on an overlapping report, but replaces an expired entry", () => {
  start();
  const first = riffle();
  const entry = useLibraryRiffleStore.getState().bySeat.get(0);
  now += 250;
  reportShuffle();
  expect(riffle()).toBe(first);
  expect(useLibraryRiffleStore.getState().bySeat.get(0)).toBe(entry);
  now += 350;
  reportShuffle();
  expect(riffle()).not.toBe(first);
  expect(riffle()).toBeInTheDocument();
  expect(riffle()?.style.animationDelay).toBe("0ms");
});

it("cancels a live riffle on tab hide after the step drains and on game reset", () => {
  start();
  act(() => useAnimationStore.getState().advanceStep());
  expect(riffle()).toBeInTheDocument();

  const hidden = vi.spyOn(document, "hidden", "get").mockReturnValue(true);
  act(() => { document.dispatchEvent(new Event("visibilitychange")); });
  expect(riffle()).toBeNull();
  expect(useLibraryRiffleStore.getState().bySeat.size).toBe(0);

  hidden.mockReturnValue(false);
  reportShuffle();
  expect(riffle()).toBeInTheDocument();
  act(() => useGameStore.getState().reset());
  expect(useLibraryRiffleStore.getState().bySeat.size).toBe(0);
});

it.each([
  { speed: 0.5, effects: 1, length: "600ms" },
  { speed: 1, effects: 2, length: "1200ms" },
])("sets riffle length to $length at speed $speed and effects pace $effects", ({ speed, effects, length }) => {
  usePreferencesStore.setState({
    animationSpeedMultiplier: speed, pacingMultipliers: { effects, combat: 1, banners: 1 },
  });
  start();
  expect(riffle()?.style.getPropertyValue("--riffle-length")).toBe(length);
});

it("keeps its launch length across pace changes, overlap and a pile rebuild, and never replays after expiry", () => {
  usePreferencesStore.setState({ animationSpeedMultiplier: 2 });
  const { rerender } = start();
  const first = riffle();
  act(() => usePreferencesStore.setState({ animationSpeedMultiplier: 1 }));
  now += 700;
  reportShuffle();
  expect(riffle()).toBe(first);
  rerender(tree("split"));
  expect(riffle()?.style.animationDelay).toBe("-700ms");
  expect(riffle()?.style.getPropertyValue("--riffle-length")).toBe("1200ms");
  now += 500;
  act(() => usePreferencesStore.setState({ pacingMultipliers: { effects: 2, combat: 1, banners: 1 } }));
  rerender(tree("focused"));
  expect(riffle()).toBeNull();
});

it.each(["instant preference", "media query", "effects pace"])("clears a running riffle when motion turns off via %s", (source) => {
  const query = Object.assign(new EventTarget(), { media: "(prefers-reduced-motion: reduce)", matches: false });
  const matchMedia = window.matchMedia.bind(window);
  vi.spyOn(window, "matchMedia").mockImplementation((media) =>
    media === query.media ? query as MediaQueryList : matchMedia(media));
  start();
  expect(riffle()).toBeInTheDocument();

  const setMotion = (enabled: boolean) => act(() => {
    if (source === "instant preference") {
      usePreferencesStore.setState({ animationSpeedMultiplier: enabled ? 1 : 0 });
    } else if (source === "effects pace") {
      usePreferencesStore.getState().setPacingMultiplier("effects", enabled ? 1 : 0);
    } else {
      query.matches = !enabled;
      query.dispatchEvent(new Event("change"));
    }
  });
  setMotion(false);
  expect(riffle()).toBeNull();
  setMotion(true);
  expect(riffle()).toBeNull();
});

it("does not restart the riffle while undo is pending", () => {
  start();
  expect(riffle()).toBeInTheDocument();
  act(() => useGameStore.setState({ pendingUndoId: 1 }));
  reportShuffle();
  expect(riffle()).toBeNull();
  expect(useLibraryRiffleStore.getState().bySeat.has(0)).toBe(false);

  act(() => useGameStore.setState({ pendingUndoId: null }));
  reportShuffle();
  expect(riffle()).toBeInTheDocument();
});

it("leaves other presentation tails alone when effects pace changes with motion off", () => {
  motion.reduced = true;
  render(tree());
  const cancel = vi.fn();
  const untrack = trackFlight(1, cancel);
  try {
    act(() => usePreferencesStore.getState().setPacingMultiplier("effects", 0));
    expect(cancel).not.toHaveBeenCalled();
  } finally {
    untrack();
  }
});

it.each(["reduced motion", "minimal VFX", "zero effects pace", "zero speed"])("does not record a shuffle at %s", (mode) => {
  motion.reduced = mode === "reduced motion";
  if (mode === "minimal VFX") usePreferencesStore.setState({ vfxQuality: "minimal" });
  if (mode === "zero effects pace") {
    usePreferencesStore.setState({ pacingMultipliers: { effects: 0, combat: 1, banners: 1 } });
  }
  if (mode === "zero speed") usePreferencesStore.setState({ animationSpeedMultiplier: 0 });
  start();
  expect(useLibraryRiffleStore.getState().bySeat.has(0)).toBe(false);
});
