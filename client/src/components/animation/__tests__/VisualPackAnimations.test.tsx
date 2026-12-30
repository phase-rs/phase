import { act, cleanup, fireEvent, render, screen } from "@testing-library/react";
import type { RefObject } from "react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import type { GameObject, GameState } from "../../../adapter/types.ts";
import type { AnimationStep } from "../../../animation/types.ts";
import { audioManager } from "../../../audio/AudioManager.ts";
import { useCardImage } from "../../../hooks/useCardImage.ts";
import { currentSnapshot } from "../../../hooks/useGameDispatch.ts";
import { useAnimationStore } from "../../../stores/animationStore.ts";
import { useGameStore } from "../../../stores/gameStore.ts";
import { usePreferencesStore } from "../../../stores/preferencesStore.ts";
import { buildGameObject, buildObjectMap } from "../../../test/factories/gameObjectFactory.ts";
import { buildGameState, buildLegalActionsResult, buildPlayers } from "../../../test/factories/gameStateFactory.ts";
import { AnimationOverlay } from "../AnimationOverlay.tsx";
import { CastArcAnimation } from "../CastArcAnimation.tsx";
import type { ParticleCanvasHandle } from "../ParticleCanvas.tsx";
import { MillRevealAnimation } from "../MillRevealAnimation.tsx";
import { RippleRevealAnimation } from "../RippleRevealAnimation.tsx";
import { RevealOverlay } from "../RevealOverlay.tsx";
import type { OwnerImageFace } from "../../../hooks/useCardImage.ts";
import { ResolvedAnimationImage, visibleAnimationImageSnapshot } from "../ResolvedAnimationImage.tsx";
import { applyScreenShake } from "../ScreenShake.tsx";

const imageMock = vi.hoisted(() => ({
  calls: [] as Array<[string, Record<string, unknown> | undefined]>,
  results: new Map<string, {
    src: string | null;
    isLoading: boolean;
    isRotated: boolean;
    isFlip: boolean;
    advanceFailedSource?: (src: string) => void;
    ownerFace?: OwnerImageFace;
  }>(),
}));

vi.mock("../../../hooks/useCardImage.ts", () => ({
  useCardBackImage: () => ({ src: null, isLoading: false }),
  useCardImage: vi.fn((name: string, options?: Record<string, unknown>) => {
    imageMock.calls.push([name, options]);
    const key = String(options?.oracleId ?? name);
    return imageMock.results.get(key) ?? {
      src: null,
      isLoading: false,
      isRotated: false,
      isFlip: false,
    };
  }),
}));

const motionState = vi.hoisted(() => ({ reduced: false }));

vi.mock("framer-motion", async (importOriginal) => ({
  ...(await importOriginal<typeof import("framer-motion")>()),
  useReducedMotion: () => motionState.reduced,
}));

const particles = vi.hoisted(() => ({
  explosion: vi.fn(),
  projectile: vi.fn(),
  damageFlash: vi.fn(),
  playerDamage: vi.fn(),
  healEffect: vi.fn(),
  summonBurst: vi.fn(),
  blockClash: vi.fn(),
  attackBurst: vi.fn(),
  slamImpact: vi.fn(),
  forgeStrike: vi.fn(),
  forgeHeat: vi.fn(),
  damageFlurry: vi.fn(),
}) satisfies ParticleCanvasHandle);

vi.mock("../ParticleCanvas.tsx", async () => {
  const { forwardRef, useImperativeHandle } = await import("react");
  return {
    ParticleCanvas: forwardRef<ParticleCanvasHandle>((_props, ref) => {
      useImperativeHandle(ref, () => particles);
      return null;
    }),
  };
});

vi.mock("../ScreenShake.tsx", () => ({ applyScreenShake: vi.fn() }));

const containerRef = { current: null } as RefObject<HTMLDivElement | null>;

function rect(x = 10, y = 20): DOMRect {
  return {
    x,
    y,
    width: 80,
    height: 112,
    top: y,
    right: x + 80,
    bottom: y + 112,
    left: x,
    toJSON: () => ({}),
  } as DOMRect;
}

function state(objects: GameObject[], players = buildPlayers([0, 1])): GameState {
  return buildGameState({ objects: buildObjectMap(...objects), players });
}

function visibleObject(overrides: Partial<GameObject>): GameObject {
  return buildGameObject({ display_visible_to_viewer: true, ...overrides });
}

function snapshot(object: GameObject) {
  const value = visibleAnimationImageSnapshot(object);
  if (!value) throw new Error("visible fixture did not produce a snapshot");
  return value;
}

function step(
  event: AnimationStep["effects"][number]["event"],
  duration = 500,
): AnimationStep {
  return { effects: [{ event, duration }], duration };
}

function seedOverlay(preState: GameState, postState: GameState, animationStep: AnimationStep) {
  act(() => {
    useGameStore.setState({ gameState: preState });
    useAnimationStore.getState().setAnimationNewState(postState);
    useAnimationStore.getState().enqueueSteps([animationStep], 1);
  });
}

beforeEach(() => {
  imageMock.calls.length = 0;
  imageMock.results.clear();
  currentSnapshot.clear();
  motionState.reduced = false;
  usePreferencesStore.setState({ vfxQuality: "full", animationSpeedMultiplier: 1 });
});

afterEach(() => {
  cleanup();
  useAnimationStore.getState().clearQueue();
  useGameStore.getState().reset();
  currentSnapshot.clear();
  vi.clearAllMocks();
  vi.restoreAllMocks();
  vi.useRealTimers();
});

const MELD_STEP_MS = 3200;

/** Seeds a Gisela + Bruna → Brisela meld step, both fronts measured on the board. */
function seedMeld() {
  const gisela = visibleObject({
    id: 50,
    name: "Gisela, the Broken Blade",
    printed_ref: { oracle_id: "gisela-oracle", face_name: "Gisela, the Broken Blade" },
  });
  const bruna = visibleObject({
    id: 51,
    name: "Bruna, the Fading Light",
    printed_ref: { oracle_id: "bruna-oracle", face_name: "Bruna, the Fading Light" },
  });
  const melded = visibleObject({
    ...gisela,
    name: "Brisela, Voice of Nightmares",
    merge_kind: "Meld",
    merged_components: [gisela.id, bruna.id],
    printed_ref: { oracle_id: "brisela-oracle", face_name: "Brisela, Voice of Nightmares" },
  });
  currentSnapshot.set(gisela.id, rect(10, 20));
  currentSnapshot.set(bruna.id, rect(110, 20));
  seedOverlay(
    state([gisela, bruna]),
    state([melded]),
    step(
      { type: "Melded", data: { object_id: gisela.id, partner_id: bruna.id, controller: 0 } },
      MELD_STEP_MS,
    ),
  );
  return { gisela, bruna };
}

/** Renders a seeded meld step and runs it up to (not past) the step's end. */
function runMeldForge() {
  vi.useFakeTimers();
  const playSfx = vi.spyOn(audioManager, "playSfx").mockImplementation(() => undefined);
  seedMeld();
  const shakeTarget = { current: document.createElement("div") };
  render(<AnimationOverlay containerRef={shakeTarget} />);
  act(() => {
    vi.advanceTimersByTime(MELD_STEP_MS - 1);
  });
  return { playSfx, shakeTarget };
}

const STRIKE_SOUNDS = [
  ["DamageDealt", 0.7],
  ["DamageDealt", 0.7],
  ["DamageDealt", 1],
];

describe("visual-pack animation consumers", () => {
  it("forges the pre-meld pair and reveals the melded permanent's combined face", () => {
    const { gisela, bruna } = seedMeld();

    render(<AnimationOverlay containerRef={containerRef} />);

    expect(screen.getByTestId("meld-forge-animation")).toBeInTheDocument();
    expect([...useAnimationStore.getState().flightVeiledObjectIds].sort()).toEqual([gisela.id, bruna.id]);
    const requested = vi.mocked(useCardImage).mock.calls.map(([, options]) => options?.oracleId);
    expect(requested).toEqual(
      expect.arrayContaining(["gisela-oracle", "bruna-oracle", "brisela-oracle"]),
    );
  });

  it("heats, strikes, shakes, and bursts the forge at full motion", () => {
    const { playSfx, shakeTarget } = runMeldForge();

    expect(playSfx.mock.calls).toEqual(STRIKE_SOUNDS);
    expect(particles.forgeHeat).toHaveBeenCalledTimes(1);
    expect(particles.forgeStrike).toHaveBeenCalledTimes(3);
    expect(particles.summonBurst).toHaveBeenCalledTimes(1);
    expect(vi.mocked(applyScreenShake).mock.calls.map(([target, intensity]) => [target, intensity]))
      .toEqual([
        [shakeTarget.current, "light"],
        [shakeTarget.current, "light"],
        [shakeTarget.current, "medium"],
      ]);
  });

  it("keeps the three strike sounds but no moving effects under reduced motion", () => {
    motionState.reduced = true;

    const { playSfx } = runMeldForge();

    expect(screen.getByTestId("meld-forge-animation")).toBeInTheDocument();
    expect(playSfx.mock.calls).toEqual(STRIKE_SOUNDS);
    expect(particles.forgeHeat).not.toHaveBeenCalled();
    expect(particles.forgeStrike).not.toHaveBeenCalled();
    expect(particles.summonBurst).not.toHaveBeenCalled();
    expect(applyScreenShake).not.toHaveBeenCalled();
  });

  it("keeps the three strike sounds with no particles at minimal VFX", () => {
    usePreferencesStore.setState({ vfxQuality: "minimal" });

    const { playSfx } = runMeldForge();

    expect(playSfx.mock.calls).toEqual(STRIKE_SOUNDS);
    expect(particles.forgeHeat).not.toHaveBeenCalled();
    expect(particles.forgeStrike).not.toHaveBeenCalled();
    expect(particles.summonBurst).not.toHaveBeenCalled();
    expect(applyScreenShake).not.toHaveBeenCalled();
  });

  it("keeps a cast snapshot latched while advancing its exact normal source", () => {
    const object = visibleObject({
      id: 30,
      name: "Latched Cast Face",
      transformed: true,
      printed_ref: { oracle_id: "cast-oracle", face_name: "Latched Cast Face" },
    });
    const advance = vi.fn();
    imageMock.results.set("cast-oracle", {
      src: "cast-first.png",
      isLoading: false,
      isRotated: false,
      isFlip: false,
      advanceFailedSource: advance,
    });
    const castSnapshot = snapshot(object);
    const pose = { x: 10, y: 10, w: 80, h: 112, angleDeg: 0 };
    const board = {
      objectId: object.id, snapshotSeq: 1, from: pose, aim: () => ({ ...pose, x: 100 }),
      accepts: () => true, stillThere: () => true, endFace: null,
    };
    const { rerender } = render(
      <CastArcAnimation
        snapshot={castSnapshot}
        mode="cast"
        board={board}
        onComplete={vi.fn()}
      />,
    );

    expect(vi.mocked(useCardImage)).toHaveBeenLastCalledWith(
      "Latched Cast Face",
      expect.objectContaining({
        size: "normal",
        faceIndex: 1,
        oracleId: "cast-oracle",
        faceName: "Latched Cast Face",
      }),
    );
    const first = screen.getByAltText("Latched Cast Face");
    expect(first).not.toHaveAttribute("srcset");
    fireEvent.error(first);
    expect(advance).toHaveBeenCalledWith("cast-first.png");

    imageMock.results.set("cast-oracle", {
      src: "cast-next.png",
      isLoading: false,
      isRotated: false,
      isFlip: false,
    });
    useGameStore.setState({ gameState: state([]) });
    rerender(
      <CastArcAnimation
        snapshot={castSnapshot}
        mode="cast"
        board={board}
        onComplete={vi.fn()}
      />,
    );
    expect(screen.getByAltText("Latched Cast Face")).toHaveAttribute(
      "src",
      "cast-next.png",
    );
  });

  it("does not render the hidden pre-cast face or reveal a tucked spell's destination face", () => {
    // Shock — “Shock deals 2 damage to any target.”
    // Lightning Bolt — “Lightning Bolt deals 3 damage to any target.”
    // Opt — “Scry 1. Draw a card.”
    const hiddenPre = buildGameObject({
      id: 40,
      name: "Shock",
      zone: "Hand",
      display_visible_to_viewer: false,
      printed_ref: { oracle_id: "secret-pre", face_name: "Shock" },
    });
    const publicPost = visibleObject({
      ...hiddenPre,
      zone: "Stack",
      name: "Lightning Bolt",
      display_visible_to_viewer: true,
      printed_ref: { oracle_id: "public-post", face_name: "Lightning Bolt" },
    });
    imageMock.results.set("public-post", {
      src: "public-post.png",
      isLoading: false,
      isRotated: false,
      isFlip: false,
    });
    currentSnapshot.set(hiddenPre.id, rect());
    const cast = {
      type: "SpellCast",
      data: { card_id: publicPost.card_id, controller: 0, object_id: publicPost.id },
    } as const;
    const castState = state([publicPost]);
    seedOverlay(state([hiddenPre]), castState, step(cast));
    const { unmount } = render(<AnimationOverlay containerRef={containerRef} />);
    expect(screen.queryByAltText("Lightning Bolt")).toBeNull();
    act(() => {
      useGameStore.getState().commitEngineSnapshot(
        { state: castState, seq: 1, legalResult: buildLegalActionsResult() },
        { events: [cast], presentedEvents: [cast] },
      );
    });
    expect(screen.getByAltText("Lightning Bolt")).toHaveAttribute("src", "public-post.png");
    expect(screen.queryByAltText("Shock")).toBeNull();
    unmount();
    useAnimationStore.getState().clearQueue();
    imageMock.calls.length = 0;

    const stackSource = visibleObject({
      id: 41,
      zone: "Stack",
      name: "Opt",
      printed_ref: { oracle_id: "stack-pre", face_name: "Opt" },
    });
    imageMock.results.set("stack-pre", {
      src: "stack-pre.png",
      isLoading: false,
      isRotated: false,
      isFlip: false,
    });
    const tucked = { ...stackSource, zone: "Library" as const, display_visible_to_viewer: false };
    useGameStore.setState({ lastCommittedSeq: 0 });
    const tuck = {
      type: "ZoneChanged",
      data: { object_id: stackSource.id, from: "Stack", to: "Library" },
    } as const;
    const tuckState = state([tucked]);
    seedOverlay(state([stackSource]), tuckState, step(tuck));
    // The travel starts from the measured stack entry; the stack has no snapshot fallback.
    const entry = document.createElement("div");
    entry.setAttribute("data-stack-entry", String(stackSource.id));
    Object.defineProperty(entry, "offsetWidth", { value: 63 });
    Object.defineProperty(entry, "offsetHeight", { value: 88 });
    entry.getBoundingClientRect = () => new DOMRect(40, 270, 63, 88);
    document.body.appendChild(entry);
    render(<AnimationOverlay containerRef={containerRef} />);
    act(() => {
      useGameStore.getState().commitEngineSnapshot(
        { state: tuckState, seq: 1, legalResult: buildLegalActionsResult() },
        { events: [tuck], presentedEvents: [tuck] },
      );
    });
    expect(screen.getByAltText("Opt")).toHaveAttribute("src", "stack-pre.png");
    expect(vi.mocked(useCardImage)).toHaveBeenLastCalledWith(
      "Opt",
      expect.objectContaining({ size: "normal", faceIndex: 0, oracleId: "stack-pre" }),
    );
  });

  it("keeps same-name mill printings and token provenance distinct in event order", () => {
    vi.useFakeTimers();
    const first = visibleObject({
      id: 50,
      zone: "Graveyard",
      name: "Shared Name",
      printed_ref: { oracle_id: "mill-first", face_name: "Shared Name" },
    });
    const second = visibleObject({
      id: 51,
      zone: "Graveyard",
      name: "Shared Name",
      display_source: "Token",
      printed_ref: { oracle_id: "mill-token", face_name: "Shared Name" },
      token_image_ref: {
        scryfall_id: "mill-token-printing",
        scryfall_oracle_id: "mill-token",
        face_name: "Shared Name",
        preset_id: "mill-token-preset",
      },
    });
    imageMock.results.set("mill-first", {
      src: "mill-first.png",
      isLoading: false,
      isRotated: false,
      isFlip: false,
    });
    imageMock.results.set("mill-token", {
      src: "mill-token.png",
      isLoading: false,
      isRotated: false,
      isFlip: false,
    });
    const complete = vi.fn();
    const direct = render(
      <MillRevealAnimation
        cards={[
          { objectId: first.id, snapshot: snapshot(first), colors: ["#fff"] },
          { objectId: second.id, snapshot: snapshot(second), colors: ["#000"] },
        ]}
        timing={{ index: 0, size: 2, stepMs: 0 }}
        from={{ x: 0, y: 0 }}
        to={{ x: 100, y: 100 }}
        onComplete={complete}
      />,
    );

    expect(screen.getAllByAltText("Shared Name").map((image) => image.getAttribute("src"))).toEqual([
      "mill-first.png",
      "mill-token.png",
    ]);
    expect(imageMock.calls.map(([, options]) => options?.oracleId)).toEqual([
      "mill-first",
      "mill-token",
    ]);
    expect(imageMock.calls[1]?.[1]).toEqual(expect.objectContaining({
      size: "normal",
      isToken: true,
      tokenImageRef: expect.objectContaining({ scryfall_id: "mill-token-printing" }),
    }));
    act(() => vi.advanceTimersByTime(1000));
    expect(complete).toHaveBeenCalledTimes(1);

    direct.unmount();
    imageMock.calls.length = 0;
    const hiddenFirst = { ...first, zone: "Library" as const, display_visible_to_viewer: false };
    const hiddenSecond = { ...second, zone: "Library" as const, display_visible_to_viewer: false };
    seedOverlay(
      state([hiddenFirst, hiddenSecond]),
      state([first, second]),
      {
        effects: [
          {
            event: {
              type: "ZoneChanged",
              data: { object_id: first.id, from: "Library", to: "Graveyard" },
            },
            duration: 400,
          },
          {
            event: {
              type: "ZoneChanged",
              data: { object_id: second.id, from: "Library", to: "Graveyard" },
            },
            duration: 400,
          },
        ],
        duration: 400,
      },
    );
    render(<AnimationOverlay containerRef={containerRef} />);
    expect(screen.getAllByAltText("Shared Name").map((image) => image.getAttribute("src"))).toEqual([
      "mill-first.png",
      "mill-token.png",
    ]);
    expect(imageMock.calls.map(([, options]) => options?.oracleId)).toEqual([
      "mill-first",
      "mill-token",
    ]);
  });

  it("fans a Ripple reveal and completes after the hold", () => {
    vi.useFakeTimers();
    const cards = [70, 71, 72].map((id) =>
      visibleObject({
        id,
        zone: "Library",
        name: `Ripple Card ${id}`,
        printed_ref: { oracle_id: `ripple-${id}`, face_name: `Ripple Card ${id}` },
      }),
    );
    for (const card of cards) {
      imageMock.results.set(`ripple-${card.id}`, {
        src: `ripple-${card.id}.png`,
        isLoading: false,
        isRotated: false,
        isFlip: false,
      });
    }
    const complete = vi.fn();
    render(
      <RippleRevealAnimation
        cards={cards.map((card) => ({
          objectId: card.id,
          snapshot: snapshot(card),
          colors: ["#f59e0b"],
        }))}
        from={{ x: 0, y: 0 }}
        onComplete={complete}
      />,
    );

    expect(
      screen
        .getAllByAltText(/Ripple Card/)
        .map((image) => image.getAttribute("src")),
    ).toEqual(["ripple-70.png", "ripple-71.png", "ripple-72.png"]);

    act(() => vi.advanceTimersByTime(4000));
    expect(complete).toHaveBeenCalledTimes(1);
  });

  it("drives a Ripple fan from a CardsRevealed step effect", () => {
    vi.useFakeTimers();
    const cards = [80, 81].map((id) =>
      visibleObject({
        id,
        zone: "Library",
        name: `Revealed ${id}`,
        printed_ref: { oracle_id: `revealed-${id}`, face_name: `Revealed ${id}` },
      }),
    );
    for (const card of cards) {
      imageMock.results.set(`revealed-${card.id}`, {
        src: `revealed-${card.id}.png`,
        isLoading: false,
        isRotated: false,
        isFlip: false,
      });
    }
    seedOverlay(
      state(cards),
      state(cards),
      step({
        type: "CardsRevealed",
        data: {
          player: 0,
          card_ids: [80, 81],
          card_names: ["Revealed 80", "Revealed 81"],
        },
      }),
    );
    render(<AnimationOverlay containerRef={containerRef} />);
    expect(
      screen.getAllByAltText(/Revealed 8/).map((image) => image.getAttribute("src")),
    ).toEqual(["revealed-80.png", "revealed-81.png"]);
  });

  it("fans a CardsRevealed step by name when the engine withheld the ids", () => {
    // CR 401.2: the engine drops the ids of revealed cards that now sit in a
    // library at a hidden position and keeps their names; the fan still shows
    // every revealed card, from the names alone.
    vi.useFakeTimers();
    for (const name of ["Forest", "Three Drop"]) {
      imageMock.results.set(name, {
        src: `${name}.png`,
        isLoading: false,
        isRotated: false,
        isFlip: false,
      });
    }
    seedOverlay(
      state([]),
      state([]),
      step({
        type: "CardsRevealed",
        data: {
          player: 0,
          card_ids: [],
          card_names: ["Forest", "Three Drop"],
        },
      }),
    );
    render(<AnimationOverlay containerRef={containerRef} />);
    expect(
      screen
        .getAllByAltText(/^(Forest|Three Drop)$/)
        .map((image) => image.getAttribute("src")),
    ).toEqual(["Forest.png", "Three Drop.png"]);
  });

  it("filters hidden reveal identity before resolving two public small snapshots", () => {
    const publicA = visibleObject({
      id: 60,
      zone: "Library",
      name: "Public Reveal A",
      printed_ref: { oracle_id: "reveal-a", face_name: "Public Reveal A" },
    });
    const hidden = buildGameObject({
      id: 61,
      zone: "Library",
      name: "Secret Reveal",
      display_visible_to_viewer: false,
      printed_ref: { oracle_id: "secret-reveal", face_name: "Secret Face" },
      token_image_ref: {
        scryfall_id: "secret-token",
        scryfall_oracle_id: "secret-token-oracle",
        face_name: "Secret Token Face",
        preset_id: "secret-preset",
      },
    });
    const publicB = visibleObject({
      id: 62,
      zone: "Library",
      name: "Public Reveal B",
      printed_ref: { oracle_id: "reveal-b", face_name: "Public Reveal B" },
    });
    imageMock.results.set("reveal-a", {
      src: "reveal-a.png",
      isLoading: false,
      isRotated: false,
      isFlip: false,
    });
    imageMock.results.set("reveal-b", {
      src: "reveal-b.png",
      isLoading: false,
      isRotated: false,
      isFlip: false,
    });
    imageMock.results.set("secret-reveal", {
      src: "secret-now-public.png",
      isLoading: false,
      isRotated: false,
      isFlip: false,
    });
    useGameStore.setState({
      gameState: state(
        [publicA, hidden, publicB],
        buildPlayers([{ id: 0, library: [60, 61, 62] }, 1]),
      ),
    });
    useGameStore.setState((current) => ({
      gameState: current.gameState
        ? { ...current.gameState, revealed_cards: [60, 61, 62] }
        : null,
    }));
    const { container, rerender } = render(<RevealOverlay />);

    expect(screen.getByAltText("Public Reveal A")).toBeInTheDocument();
    expect(screen.getByAltText("Public Reveal B")).toBeInTheDocument();
    expect(container.innerHTML).not.toContain("Secret");
    expect(imageMock.calls).toHaveLength(2);
    for (const [, options] of imageMock.calls) {
      expect(options).toEqual(expect.objectContaining({ size: "small" }));
    }

    act(() => {
      useGameStore.setState((current) => ({
        gameState: current.gameState
          ? {
              ...current.gameState,
              objects: {
                ...current.gameState.objects,
                [hidden.id]: {
                  ...current.gameState.objects[hidden.id],
                  display_visible_to_viewer: true,
                },
              },
            }
          : null,
      }));
    });
    rerender(<RevealOverlay />);
    expect(screen.getByAltText("Secret Reveal")).toHaveAttribute(
      "src",
      "secret-now-public.png",
    );
    expect(vi.mocked(useCardImage)).toHaveBeenCalledWith(
      "Secret Reveal",
      expect.objectContaining({ size: "small", oracleId: "secret-reveal" }),
    );
  });
});

it("retires the loaded animation face with its snapshotted image", () => {
  const name = "Eternal Witness";
  const oracleId = "30b24e8e-3b0e-4d8e-90f3-f66eb7c1858c";
  const printingId = "39704000-65d3-4d39-849e-a3b617376bbc";
  const src = `https://cards.scryfall.io/normal/front/3/9/${printingId}.jpg?1783915632`;
  const printing = { set_code: "cmm", collector_number: "286", resolved_finish: { foil: "standard" } } as const;
  const printed_ref = { oracle_id: oracleId, face_name: name };
  const image = { src, isLoading: false, isRotated: false, isFlip: false };
  const ownerFace = { printing, oracleId, printingId, faceIndex: 0, generation: printingId, source: { kind: "remote", src } } as const;

  const object = visibleObject({ name, printed_ref, printing });
  imageMock.results.set(oracleId, { ...image, ownerFace });
  const { container, unmount } = render(<ResolvedAnimationImage snapshot={snapshot(object)} alt={name} size="normal" fallback={null} />);
  const node = screen.getByAltText(name);

    expect(node).toHaveAttribute("src", src);
    expect(node.nextElementSibling?.hasAttribute("data-card-foil") ?? false).toBe(false);
    Object.defineProperties(node, {
      decode: { value: undefined }, currentSrc: { value: src, configurable: true },
      complete: { value: true, configurable: true },
      naturalWidth: { value: 488, configurable: true }, naturalHeight: { value: 680, configurable: true },
    });
    fireEvent.load(node);
    expect(node.nextElementSibling).toHaveAttribute("data-card-foil", "standard");

  unmount();
  fireEvent.load(node);
  fireEvent.error(node);
  expect(container.querySelector("[data-card-foil]")).toBeNull();
});
