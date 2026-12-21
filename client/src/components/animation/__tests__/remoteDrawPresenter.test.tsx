/**
 * An online opponent's and a spectator's draws, replayed from what the engine really sends them
 * and shown by the real presenter on mounted hands.
 *
 * `opponent-draw-wire.json` is written by the engine's own projection test
 * (`cr121_opponent_draw_projection.rs`). Each update goes through the client's remote update path
 * into the animation overlay, with the board's own hands and life plates mounted, so a draw that
 * the presenter turns down (a hand with no anchor) or a face it shows when the engine did not
 * disclose one fails here, and not only the event normalizer's output.
 */
import { act, cleanup, render } from "@testing-library/react";
import type { RefObject } from "react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import type { EngineSnapshot, GameEvent } from "../../../adapter/types.ts";
import { nextSnapshotSeq } from "../../../adapter/types.ts";
import { cancelPresentationTails } from "../../../animation/presentationTail.ts";
import { processRemoteUpdate } from "../../../game/dispatch.ts";
import { useAnimationStore } from "../../../stores/animationStore.ts";
import { nextGameSessionGeneration, useGameStore } from "../../../stores/gameStore.ts";
import { useMultiplayerStore } from "../../../stores/multiplayerStore.ts";
import { usePreferencesStore } from "../../../stores/preferencesStore.ts";
import { useUiStore } from "../../../stores/uiStore.ts";
import { buildEngineAdapterMock } from "../../../test/factories/engineAdapterFactory.ts";
import { buildGameObject, buildObjectMap } from "../../../test/factories/gameObjectFactory.ts";
import { buildGameState, buildLegalActionsResult, buildPlayers } from "../../../test/factories/gameStateFactory.ts";
import wire from "../../../test/fixtures/opponent-draw-wire.json";
import { OpponentHand } from "../../hand/OpponentHand.tsx";
import { PlayerHand } from "../../hand/PlayerHand.tsx";
import { OPPONENT_CARD_TURN } from "../../hand/handFanPresentation.ts";
import { AnimationOverlay } from "../AnimationOverlay.tsx";

vi.mock("../MillRevealAnimation.tsx", () => ({ MillRevealAnimation: () => null }));
vi.mock("../RippleRevealAnimation.tsx", () => ({ RippleRevealAnimation: () => null }));
vi.mock("../ParticleCanvas.tsx", async () => {
  const { forwardRef } = await import("react");
  return { ParticleCanvas: forwardRef(() => null) };
});
vi.mock("../../../hooks/useCardImage.ts", () => ({
  useCardImage: () => ({ src: null, isLoading: false, isRotated: false, isFlip: false, advanceFailedSource: () => {} }),
  useCardBackImage: () => ({ src: "back.png", isLoading: false }),
}));
vi.mock("../../../hooks/useEngineCardData.ts", () => ({ useEngineCardData: () => null }));

interface Seen {
  active_player: number;
  players: { id: number; hand: number[] }[];
  objects: Record<string, {
    id: number; owner: number; controller: number; zone: "Hand"; name?: string | null;
    face_down: boolean; display_visible_to_viewer: boolean;
  }>;
}
type Update = { before: Seen; after: Seen; events: unknown };
type Wire = Record<"divination" | "tutor" | "timetwister", Record<"opponent" | "spectator", Update>>;
const golden = wire as unknown as Wire;

const snapshotOf = (seen: Seen): EngineSnapshot => ({
  state: buildGameState({
    active_player: seen.active_player,
    players: buildPlayers(seen.players),
    objects: buildObjectMap(...Object.values(seen.objects).map(({ name, ...object }) =>
      buildGameObject({ ...object, name: name ?? "" }))),
  }),
  legalResult: buildLegalActionsResult({ actions: [] }),
  seq: nextSnapshotSeq(),
});

const containerRef = { current: null } as RefObject<HTMLDivElement | null>;

/** jsdom lays nothing out: every element gets a box, with the opponent's hand at the top of the
 *  screen under its life plate, and the bottom hand at the bottom. */
function layOutBoard() {
  const width = Object.getOwnPropertyDescriptor(HTMLElement.prototype, "offsetWidth");
  const height = Object.getOwnPropertyDescriptor(HTMLElement.prototype, "offsetHeight");
  Object.defineProperty(HTMLElement.prototype, "offsetWidth", { configurable: true, get: () => 80 });
  Object.defineProperty(HTMLElement.prototype, "offsetHeight", { configurable: true, get: () => 112 });
  vi.spyOn(HTMLElement.prototype, "getBoundingClientRect").mockImplementation(function (this: HTMLElement) {
    if (this.matches("[data-player-hud]")) return new DOMRect(300, 20, 200, 60);
    if (this.closest("[data-opponent-hand]")) return new DOMRect(300, 90, 80, 112);
    if (this.closest("[data-draw-hand], [data-player-hand]")) return new DOMRect(300, 600, 80, 112);
    return new DOMRect(10, 10, 40, 56);
  });
  return () => {
    if (width) Object.defineProperty(HTMLElement.prototype, "offsetWidth", width);
    if (height) Object.defineProperty(HTMLElement.prototype, "offsetHeight", height);
  };
}

interface Flight {
  /** The card turned as the opponent's resting cards do. */
  turned: boolean;
  /** Cut around the life plate on some frame. */
  underPlate: boolean;
  /** A card face (not only the back) was ever part of it. */
  face: boolean;
}

/** Everything the presenter flew for one update, seen from the mounted board. */
async function presented(update: Update, viewer: "opponent" | "spectator", mutate?: (seen: Seen) => void) {
  if (mutate) mutate(update.after);
  const online = viewer === "opponent";
  const before = snapshotOf(update.before);
  useMultiplayerStore.setState({ activePlayerId: online ? 1 : null, isSpectator: !online });
  useGameStore.setState({
    gameMode: online ? "online" : "spectate",
    adapter: buildEngineAdapterMock(before.state),
    gameSessionGeneration: nextGameSessionGeneration(),
    aiSeatIds: [],
  });
  useGameStore.getState().commitEngineSnapshot(before, { events: [] });
  render(
    <>
      <PlayerHand />
      <OpponentHand />
      <div data-player-hud="0" />
      <div data-player-hud="1" />
      <AnimationOverlay containerRef={containerRef} />
    </>,
  );
  const seen = new Map<Element, Flight>();
  const sample = () => {
    for (const shell of document.querySelectorAll<HTMLElement>("[data-hand-draw-flight]")) {
      const flight = seen.get(shell) ?? { turned: false, underPlate: false, face: false };
      flight.turned ||= (shell.firstElementChild as HTMLElement | null)?.style.transform === OPPONENT_CARD_TURN;
      flight.underPlate ||= (shell.parentElement?.style.clipPath ?? "").startsWith("polygon(evenodd");
      flight.face ||= shell.querySelector('[style*="rotateY(180deg)"]') !== null;
      seen.set(shell, flight);
    }
  };
  let run!: Promise<unknown>;
  await act(async () => {
    run = processRemoteUpdate(snapshotOf(update.after), update.events as GameEvent[]);
  });
  for (let elapsed = 0; elapsed < 6000; elapsed += 50) {
    await act(async () => { await vi.advanceTimersByTimeAsync(50); });
    sample();
  }
  await act(async () => { await run; });
  return [...seen.values()];
}

let restoreLayout = () => {};

beforeEach(() => {
  vi.useFakeTimers();
  useAnimationStore.getState().clearQueue();
  usePreferencesStore.setState({
    cardAnimationStyle: "classic", vfxQuality: "full", animationSpeedMultiplier: 1, handSort: "none",
  });
  useUiStore.setState({ handFilter: "none", mobileHandOpen: false, boardChoiceLayerActive: false });
  restoreLayout = layOutBoard();
});

afterEach(() => {
  cancelPresentationTails();
  cleanup();
  document.body.replaceChildren();
  restoreLayout();
  useAnimationStore.getState().clearQueue();
  useGameStore.getState().reset();
  vi.restoreAllMocks();
  vi.useRealTimers();
});

const intoOpponentRow = (flights: Flight[]) => flights.filter(({ turned }) => turned);
const intoBottomHand = (flights: Flight[]) => flights.filter(({ turned }) => !turned);

describe("a draw the engine reports to the other seat, shown on the mounted board", () => {
  it("never discloses a drawn card: the engine's flag is false for every card of the drawer's hand", () => {
    for (const scenario of ["divination", "timetwister"] as const) {
      for (const viewer of ["opponent", "spectator"] as const) {
        const { after } = golden[scenario][viewer];
        const drawn = Object.values(after.objects).filter(({ owner }) => owner === 0);
        expect(drawn.length, `${scenario}/${viewer}`).toBeGreaterThan(0);
        expect(drawn.every((object) => object.display_visible_to_viewer === false), `${scenario}/${viewer}`).toBe(true);
      }
    }
  });

  it("flies Divination's two cards into the opponent's row, face down, under their life plate", async () => {
    const flights = await presented(golden.divination.opponent, "opponent");
    expect(flights).toHaveLength(2);
    expect(intoOpponentRow(flights)).toHaveLength(2);
    expect(flights.every(({ underPlate }) => underPlate)).toBe(true);
    expect(flights.some(({ face }) => face)).toBe(false);
  });

  it("flies seat 0's two cards into the spectator's bottom hand, face down", async () => {
    const flights = await presented(golden.divination.spectator, "spectator");
    expect(flights).toHaveLength(2);
    expect(intoBottomHand(flights)).toHaveLength(2);
    expect(flights.some(({ underPlate, face }) => underPlate || face)).toBe(false);
  });

  it("flies nothing for a search (Demonic Tutor), to either viewer", async () => {
    expect(await presented(golden.tutor.opponent, "opponent")).toHaveLength(0);
    cleanup();
    useGameStore.getState().reset();
    expect(await presented(golden.tutor.spectator, "spectator")).toHaveLength(0);
  });

  it("shows a face when the engine's flag says the card may be seen (so the check can fail)", async () => {
    const flights = await presented(golden.divination.opponent, "opponent", (after) => {
      for (const object of Object.values(after.objects)) object.display_visible_to_viewer = true;
    });
    expect(flights.some(({ face }) => face)).toBe(true);
  });

  it("flies all seven of Timetwister's draws, the two cards drawn again included", async () => {
    const flights = await presented(golden.timetwister.opponent, "opponent");
    // Seat 1's own seven go to the bottom hand; seat 0's seven go across the table, face down.
    expect(intoOpponentRow(flights)).toHaveLength(7);
    expect(intoOpponentRow(flights).some(({ face }) => face)).toBe(false);
    expect(intoOpponentRow(flights).every(({ underPlate }) => underPlate)).toBe(true);
  });

  it("flies fourteen for a spectator: seven into each hand, none showing a face", async () => {
    const flights = await presented(golden.timetwister.spectator, "spectator");
    expect(intoOpponentRow(flights)).toHaveLength(7);
    expect(intoBottomHand(flights)).toHaveLength(7);
    expect(flights.some(({ face }) => face)).toBe(false);
  });
});
