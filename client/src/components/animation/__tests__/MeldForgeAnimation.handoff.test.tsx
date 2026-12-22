import { act, cleanup, render, screen } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import { tilePictureRequest } from "../../../animation/cardTurn.ts";
import { cancelPresentationTails } from "../../../animation/presentationTail.ts";
import { useAnimationStore } from "../../../stores/animationStore.ts";
import { useGameStore } from "../../../stores/gameStore.ts";
import { buildGameObject } from "../../../test/factories/gameObjectFactory.ts";
import { MeldForgeAnimation } from "../MeldForgeAnimation.tsx";

vi.mock("../../../hooks/useCardImage.ts", () => ({
  useCardImage: (name: string) => ({ src: `/${name}.png`, isLoading: false, advanceFailedSource: () => {} }),
}));

const motionPreference = vi.hoisted(() => ({ reduced: false }));

// Motion drives its own Web Animations; these cases record only the handoff's.
vi.mock("framer-motion", async () => {
  const { createElement } = await vi.importActual<typeof import("react")>("react");
  const div = ({ initial: _initial, animate: _animate, transition: _transition, onAnimationComplete: _done, ...props }:
    Record<string, unknown>) => createElement("div", props);
  return { motion: { div }, useReducedMotion: () => motionPreference.reduced };
});

const RESULT = "Brisela, Voice of Nightmares";
const SURVIVOR = 50;
const PARTNER = 51;
const SEQ = 7;

/** Whether pictures have arrived. */
let pictureArrives = true;

interface Played {
  element: HTMLElement;
  animation: { onfinish: (() => void) | null; cancel: ReturnType<typeof vi.fn> };
}
let played: Played[] = [];

const originals = ["animate", "complete", "naturalWidth", "decode"].map((key) => {
  const target = key === "animate" ? HTMLElement.prototype : HTMLImageElement.prototype;
  return { target, key, descriptor: Object.getOwnPropertyDescriptor(target, key) };
});

const request = tilePictureRequest(
  buildGameObject({ id: SURVIVOR, name: RESULT, zone: "Battlefield" }),
  "art_crop",
);
const piece = { snapshot: null, offset: { x: 0, y: 0 }, tilt: 0, size: 1 };
const veiled = () => [...useAnimationStore.getState().flightVeiledObjectIds].sort();
const tile = () => document.querySelector<HTMLElement>(`[data-permanent-card="${SURVIVOR}"]`)!;

async function pass(ms: number) {
  await act(() => vi.advanceTimersByTimeAsync(ms));
}

function forge(onComplete = vi.fn(), signal?: AbortSignal) {
  const view = render(
    <>
      <div data-permanent-card={SURVIVOR}>
        <img src={`/${RESULT}.png`} alt="" />
      </div>
      <MeldForgeAnimation
        center={{ x: 200, y: 200 }}
        cardSize={{ width: 80, height: 112 }}
        source={piece}
        partner={piece}
        result={null}
        durationMs={3200}
        survivorId={SURVIVOR}
        partnerId={PARTNER}
        snapshotSeq={SEQ}
        signal={signal}
        tileRequest={request}
        onComplete={onComplete}
      />
    </>,
  );
  return { ...view, onComplete };
}

function commit() {
  act(() => { useGameStore.setState({ lastCommittedSeq: SEQ }); });
}

beforeEach(() => {
  vi.useFakeTimers({
    toFake: ["setTimeout", "clearTimeout", "requestAnimationFrame", "cancelAnimationFrame", "performance"],
  });
  useGameStore.getState().reset();
  useGameStore.setState({ lastCommittedSeq: 0 });
  useAnimationStore.getState().clearQueue();
  useAnimationStore.setState({ abandonedSnapshotSeq: 0 });
  played = [];
  pictureArrives = true;
  motionPreference.reduced = false;
  Object.defineProperty(HTMLElement.prototype, "animate", {
    configurable: true,
    value(this: HTMLElement) {
      const animation = { onfinish: null, cancel: vi.fn() };
      played.push({ element: this, animation });
      return animation;
    },
  });
  Object.defineProperty(HTMLImageElement.prototype, "complete", { configurable: true, get: () => pictureArrives });
  Object.defineProperty(HTMLImageElement.prototype, "naturalWidth", { configurable: true, get: () => 100 });
  Object.defineProperty(HTMLImageElement.prototype, "decode", { configurable: true, value: () => Promise.resolve() });
});

afterEach(() => {
  cleanup();
  cancelPresentationTails();
  useGameStore.getState().reset();
  for (const { target, key, descriptor } of originals) {
    if (descriptor) Object.defineProperty(target, key, descriptor);
    else Reflect.deleteProperty(target, key);
  }
  vi.useRealTimers();
});

describe("MeldForgeAnimation handoff", () => {
  it("keeps both cards hidden past its step, until the update commits", async () => {
    const { onComplete } = forge();

    await pass(10_000);

    expect(veiled()).toEqual([SURVIVOR, PARTNER]);
    expect(screen.getByTestId("meld-forge-animation")).toBeInTheDocument();
    expect(onComplete).not.toHaveBeenCalled();
  });

  it("then fades as the tile moves to its place, once the tile shows its picture", async () => {
    const { onComplete } = forge();

    commit();
    await pass(100);

    expect(veiled()).toEqual([]);
    expect(played.map(({ element }) => element)).toEqual([screen.getByTestId("meld-forge-animation"), tile()]);
    act(() => { played[1].animation.onfinish?.(); });
    expect(onComplete).toHaveBeenCalledTimes(1);
  });

  it("under reduced motion shows the tile with the commit, however slow its picture", () => {
    motionPreference.reduced = true;
    pictureArrives = false;
    const { onComplete } = forge();
    expect(veiled()).toEqual([SURVIVOR, PARTNER]);

    commit();

    expect(veiled()).toEqual([]);
    expect(played).toHaveLength(0);
    expect(onComplete).toHaveBeenCalledTimes(1);
  });

  it("waits at most 1.5 s for a slow picture", async () => {
    pictureArrives = false;
    forge();

    commit();
    await pass(1300);
    expect(veiled()).toEqual([SURVIVOR, PARTNER]);
    expect(played).toHaveLength(0);

    await pass(300);
    expect(veiled()).toEqual([]);
    expect(played).toHaveLength(2);
  });

  it.each([
    ["an undo", () => useGameStore.setState({ rewindCount: useGameStore.getState().rewindCount + 1 })],
    ["a new game", () => useGameStore.setState({ gameSessionGeneration: useGameStore.getState().gameSessionGeneration + 1 })],
    ["an abandoned action", () => useAnimationStore.setState({ abandonedSnapshotSeq: SEQ })],
    ["a cancelled presentation", () => cancelPresentationTails()],
  ])("shows the board again after %s", (_name, interrupt) => {
    const { onComplete } = forge();

    act(() => { interrupt(); });

    expect(veiled()).toEqual([]);
    expect(onComplete).toHaveBeenCalledTimes(1);
  });

  it("ends when its presentation is aborted, and releases its hold when unmounted", () => {
    const lifetime = new AbortController();
    const aborted = forge(vi.fn(), lifetime.signal);
    act(() => { lifetime.abort(); });
    expect(veiled()).toEqual([]);
    expect(aborted.onComplete).toHaveBeenCalledTimes(1);
    aborted.unmount();

    const unmounted = forge();
    expect(veiled()).toEqual([SURVIVOR, PARTNER]);
    unmounted.unmount();
    expect(veiled()).toEqual([]);
  });
});
