import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { flightVeilCovers, useAnimationStore } from "../../../stores/animationStore.ts";
import { useGameStore } from "../../../stores/gameStore.ts";
import { buildGameState } from "../../../test/factories/gameStateFactory.ts";
import { buildGameObject } from "../../../test/factories/gameObjectFactory.ts";
import { holdFlightVeil, releaseFlightVeilOnCommit } from "../flightVeilHold.ts";
import { releaseQuietRemovalVeil, veilQuietRemoval } from "../quietRemovalVeil.ts";

const OBJECT = 7;
const SEQ = 100;
const isVeiled = () => useAnimationStore.getState().flightVeiledObjectIds.has(OBJECT);
const coversHand = () => flightVeilCovers(useAnimationStore.getState(), OBJECT, "Hand");
const coversStack = () => flightVeilCovers(useAnimationStore.getState(), OBJECT, "Stack");

beforeEach(() => {
  vi.useFakeTimers();
  useGameStore.setState({ lastCommittedSeq: 0 });
  useAnimationStore.setState({ abandonedSnapshotSeq: 0 });
});

afterEach(() => {
  document.body.replaceChildren();
  vi.useRealTimers();
});

function destination() {
  const pile = document.createElement("div");
  pile.setAttribute("data-graveyard-pile", "4");
  pile.setAttribute("data-grouped-ids", `${OBJECT} 8`);
  document.body.append(pile);
}

describe("holdFlightVeil scope", () => {
  afterEach(() => {
    useAnimationStore.getState().clearQueue();
  });

  it("holds a stack-exempt veil without setting the full flight veil", () => {
    const release = holdFlightVeil(OBJECT, "except-Stack");
    expect(useAnimationStore.getState().flightVeilScopes.get(OBJECT)?.has("all")).toBe(false);
    expect(useAnimationStore.getState().flightVeilScopes.get(OBJECT)?.has("except-Stack")).toBe(true);
    expect(coversHand()).toBe(true);
    expect(coversStack()).toBe(false);
    release();
    expect(coversHand()).toBe(false);
    expect(coversStack()).toBe(false);
  });

  it("keeps the stack hidden while any full hold lives and narrows when it releases", () => {
    const releaseFull = holdFlightVeil(OBJECT);
    const releaseExceptStack = holdFlightVeil(OBJECT, "except-Stack");
    expect(coversHand()).toBe(true);
    expect(coversStack()).toBe(true);

    releaseFull();
    expect(coversHand()).toBe(true);
    expect(coversStack()).toBe(false);

    const releaseSecondFull = holdFlightVeil(OBJECT);
    expect(coversStack()).toBe(true);
    releaseExceptStack();
    expect(coversHand()).toBe(true);
    expect(coversStack()).toBe(true);
    expect(useAnimationStore.getState().flightVeilScopes.get(OBJECT)?.has("except-Stack")).toBe(false);
    releaseSecondFull();
    expect(coversHand()).toBe(false);
    expect(coversStack()).toBe(false);
  });

  it("keeps another holder's scope when an older hold is released", () => {
    const releaseOld = holdFlightVeil(OBJECT);
    const releaseNew = holdFlightVeil(OBJECT, "except-Stack");
    releaseOld();
    expect(coversHand()).toBe(true);
    expect(coversStack()).toBe(false);
    releaseOld();
    expect(coversHand()).toBe(true);
    releaseNew();
    expect(coversHand()).toBe(false);
    expect(coversStack()).toBe(false);
  });
});

describe("quiet removal veils", () => {
  it("keeps the old permanent hidden until the committed pile mounts and the old node exits", () => {
    const source = document.createElement("div");
    source.setAttribute("data-permanent-card", String(OBJECT));
    document.body.append(source);
    const release = veilQuietRemoval(OBJECT);
    releaseQuietRemovalVeil(OBJECT, "graveyard", SEQ, release, {
      departingZone: "Battlefield", waitForGraveyardSurface: true,
    });
    expect(isVeiled()).toBe(true);
    useGameStore.setState({ lastCommittedSeq: SEQ });
    vi.advanceTimersByTime(16);
    expect(isVeiled()).toBe(true);
    destination();
    vi.advanceTimersByTime(16);
    expect(isVeiled()).toBe(true);
    source.remove();
    vi.advanceTimersByTime(16);
    expect(isVeiled()).toBe(false);
  });

  it("unveils a reanimated permanent without waiting for a graveyard surface", () => {
    const original = useGameStore.getState().gameState;
    const permanent = buildGameObject({ id: OBJECT, zone: "Battlefield" });
    const gameState = buildGameState({ objects: { [OBJECT]: permanent } });
    useGameStore.setState({ gameState });
    const release = veilQuietRemoval(OBJECT);
    const cancel = releaseQuietRemovalVeil(OBJECT, "graveyard", SEQ, release, { waitForGraveyardSurface: true });
    try {
      expect(isVeiled()).toBe(true);
      useGameStore.setState({
        gameState: { ...gameState, objects: { [OBJECT]: { ...permanent, zone: "Graveyard" } } },
        lastCommittedSeq: SEQ,
      });
      expect(isVeiled()).toBe(true);

      useGameStore.setState({ gameState, lastCommittedSeq: SEQ + 1 });
      expect(isVeiled()).toBe(false);
    } finally {
      cancel();
      release();
      useGameStore.setState({ gameState: original });
    }
  });

  it.each(["abandonment", "session", "undo", "abort"] as const)("releases during a mount wait on %s", (reason) => {
    const controller = new AbortController();
    const release = vi.fn(veilQuietRemoval(OBJECT));
    releaseQuietRemovalVeil(OBJECT, "graveyard", SEQ, release, {
      waitForGraveyardSurface: true, signal: controller.signal,
    });
    useGameStore.setState({ lastCommittedSeq: SEQ });
    expect(isVeiled()).toBe(true);
    if (reason === "abandonment") useAnimationStore.setState({ abandonedSnapshotSeq: SEQ });
    else if (reason === "session") useGameStore.setState((state) => ({ gameSessionGeneration: state.gameSessionGeneration + 1 }));
    else if (reason === "undo") useGameStore.setState((state) => ({ rewindCount: state.rewindCount + 1 }));
    else controller.abort();
    expect(isVeiled()).toBe(false);
    destination();
    vi.advanceTimersByTime(5000);
    expect(release).toHaveBeenCalledTimes(1);
  });

  it("does not release an overlapping presenter's hold when an older wait is retired", () => {
    const releaseOld = holdFlightVeil(OBJECT);
    const releaseNew = veilQuietRemoval(OBJECT);
    const cancel = releaseFlightVeilOnCommit(SEQ, releaseOld);
    cancel();
    releaseOld();
    useGameStore.setState({ lastCommittedSeq: SEQ });
    expect(isVeiled()).toBe(true);
    releaseNew();
    expect(isVeiled()).toBe(false);
  });

  it("hides only the surface a departure leaves, never the destination surface", () => {
    const release = holdFlightVeil(OBJECT, "Graveyard");
    expect(flightVeilCovers(useAnimationStore.getState(), OBJECT, "Graveyard")).toBe(true);
    expect(flightVeilCovers(useAnimationStore.getState(), OBJECT, "Hand")).toBe(false);
    expect(flightVeilCovers(useAnimationStore.getState(), OBJECT, "Battlefield")).toBe(false);
    release();
    expect(useAnimationStore.getState().flightVeiledObjectIds.has(OBJECT)).toBe(false);
  });

  it("does not wait forever on an offscreen pile and handles direct previews with no snapshot", () => {
    releaseQuietRemovalVeil(OBJECT, "graveyard", SEQ, veilQuietRemoval(OBJECT), { waitForGraveyardSurface: true });
    useGameStore.setState({ lastCommittedSeq: SEQ });
    vi.advanceTimersByTime(5020);
    expect(isVeiled()).toBe(false);
    releaseQuietRemovalVeil(OBJECT, "exile", 0, veilQuietRemoval(OBJECT));
    expect(isVeiled()).toBe(false);
  });

  it.each(["Battlefield", "Hand", "Graveyard", "Stack"] as const)(
    "releases at a later commit that returns the object to its departed %s despite the old node",
    (departingZone) => {
      const source = document.createElement("div");
      source.setAttribute("data-permanent-card", String(OBJECT));
      source.setAttribute("data-hand-card", "");
      source.setAttribute("data-object-id", String(OBJECT));
      source.setAttribute("data-zone-fan-card", "Graveyard");
      source.setAttribute("data-stack-entry", String(OBJECT));
      document.body.append(source);
      const object = buildGameObject({ id: OBJECT, name: "Llanowar Elves", zone: departingZone });
      const gameState = buildGameState({ objects: { [OBJECT]: object } });
      const release = veilQuietRemoval(OBJECT);
      try {
        releaseQuietRemovalVeil(OBJECT, "exile", SEQ, release, { departingZone });
        expect(isVeiled()).toBe(true);
        useGameStore.setState({ gameState, lastCommittedSeq: SEQ });
        expect(isVeiled()).toBe(false);
      } finally {
        release();
      }
    },
  );
});
