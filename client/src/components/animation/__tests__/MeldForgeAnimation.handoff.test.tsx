import { readFileSync } from "node:fs";
import { join } from "node:path";

import { act, cleanup, fireEvent, render, screen } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import type { GameObject, GameState } from "../../../adapter/types.ts";
import { faceKey, LANDING_ATTRIBUTE, tilePictureRequest, UNPAINTED_ATTRIBUTE } from "../../../animation/cardTurn.ts";
import { presentMelded } from "../../../animation/choreography/melded.ts";
import type { ForgeCues, MeldForgeRequest } from "../../../animation/presenters/types.ts";
import { cancelDrawTails, cancelPresentationTails } from "../../../animation/presentationTail.ts";
import { audioManager } from "../../../audio/AudioManager.ts";
import { useCardImage } from "../../../hooks/useCardImage.ts";
import { useAnimationStore } from "../../../stores/animationStore.ts";
import { MELDED_CARD_SCALE } from "../../board/boardSizing.ts";
import { useGameStore } from "../../../stores/gameStore.ts";
import { usePreferencesStore } from "../../../stores/preferencesStore.ts";
import { buildGameObject, buildObjectMap } from "../../../test/factories/gameObjectFactory.ts";
import { buildGameState } from "../../../test/factories/gameStateFactory.ts";
import { ArtCropCard } from "../../card/ArtCropCard.tsx";
import { MeldForgeAnimation } from "../MeldForgeAnimation.tsx";
import { MeldPictureProbes } from "../MeldPictureProbes.tsx";

vi.mock("../../../hooks/useCardImage.ts", () => ({
  useCardBackImage: () => ({ src: "/back.png", isLoading: false }),
  useCardImage: vi.fn((name: string) => ({ src: `/${name}.png`, isLoading: false, advanceFailedSource: () => {} })),
}));

vi.mock("../../../hooks/useEngineCardData.ts", () => ({
  useEngineCardData: () => null,
  useLocalizedCardName: (name: string | null) => name,
}));

const motionPreference = vi.hoisted(() => ({ reduced: false }));

// Motion drives its own Web Animations; these cases record only the handoff's.
vi.mock("framer-motion", async () => {
  const actual = await vi.importActual<typeof import("framer-motion")>("framer-motion");
  const { createElement } = await vi.importActual<typeof import("react")>("react");
  const div = ({ initial: _initial, animate: _animate, transition: _transition, onAnimationComplete: _done, ...props }:
    Record<string, unknown>) => createElement("div", props);
  const motion = new Proxy(actual.motion, {
    get: (target, key) => (key === "div" ? div : Reflect.get(target, key)),
  });
  return { ...actual, motion, useReducedMotion: () => motionPreference.reduced };
});

const RESULT = "Brisela, Voice of Nightmares";
const SURVIVOR = 50;
const PARTNER = 51;
const SEQ = 7;
const LENGTH = 3200;

interface Played {
  element: HTMLElement;
  /** Its first keyframe. */
  from: Keyframe;
  animation: { onfinish: (() => void) | null; cancel: ReturnType<typeof vi.fn> };
}
let played: Played[] = [];

const originals = ["animate", "decode"].map((key) => {
  const target = key === "animate" ? HTMLElement.prototype : HTMLImageElement.prototype;
  return { target, key, descriptor: Object.getOwnPropertyDescriptor(target, key) };
});

function melded(extra: Partial<GameObject> = {}): GameObject {
  return buildGameObject({
    id: SURVIVOR, name: RESULT, zone: "Battlefield", incarnation: 2,
    merge_kind: "Meld", merged_components: [SURVIVOR, PARTNER], display_visible_to_viewer: true, ...extra,
  });
}

const stateWith = (object: GameObject): GameState =>
  buildGameState({ objects: buildObjectMap(object), battlefield: [object.id] });

const piece = { snapshot: null, offset: { x: 0, y: 0 }, tilt: 0, size: 1 };
const veiled = () => [...useAnimationStore.getState().flightVeiledObjectIds].sort();
const tile = () => document.querySelector<HTMLElement>(`[data-permanent-card="${SURVIVOR}"]`)!;

async function pass(ms: number) {
  await act(() => vi.advanceTimersByTimeAsync(ms));
}

/** The picture that slides from the forge to the tile. */
const sliding = () => tile().querySelector<HTMLElement>(".card-turn-copy");

/** The melded tile's picture loads and decodes. */
async function arrive() {
  await act(async () => { fireEvent.load(tile().querySelector("img")!); });
}

/** The melded card's tile, rebuilt in another row when its controller changes. */
function SeatTile() {
  const controller = useGameStore((s) => s.gameState?.objects[SURVIVOR]?.controller);
  return (
    <div key={controller} data-permanent-card={SURVIVOR} data-object-incarnation={2}>
      <ArtCropCard objectId={SURVIVOR} keepsFace />
    </div>
  );
}

function forge(onComplete = vi.fn(), signal?: AbortSignal, cues: ForgeCues = { cancelled: false }) {
  const view = render(
    <>
      <SeatTile />
      <MeldForgeAnimation
        center={{ x: 200, y: 200 }}
        cardSize={{ width: 80, height: 112 }}
        source={piece}
        partner={piece}
        result={null}
        durationMs={LENGTH}
        survivorId={SURVIVOR}
        partnerId={PARTNER}
        snapshotSeq={SEQ}
        signal={signal}
        survivorIncarnation={2}
        tileFace={faceKey(melded())}
        tileRequest={tilePictureRequest(melded(), "art_crop")}
        tileSize={{ width: 112, height: 157 }}
        cues={cues}
        onComplete={onComplete}
      />
    </>,
  );
  return { ...view, onComplete, cues };
}

function commit(object: GameObject = melded()) {
  act(() => { useGameStore.setState({ gameState: stateWith(object), lastCommittedSeq: SEQ }); });
}

beforeEach(() => {
  vi.useFakeTimers({
    toFake: ["setTimeout", "clearTimeout", "requestAnimationFrame", "cancelAnimationFrame", "performance"],
  });
  useGameStore.getState().reset();
  useGameStore.setState({ gameState: stateWith(melded()), lastCommittedSeq: 0 });
  useAnimationStore.getState().clearQueue();
  useAnimationStore.setState({ abandonedSnapshotSeq: 0 });
  usePreferencesStore.setState({ animationSpeedMultiplier: 1, battlefieldCardDisplay: "art_crop" });
  played = [];
  motionPreference.reduced = false;
  Object.defineProperty(HTMLElement.prototype, "animate", {
    configurable: true,
    value(this: HTMLElement, [from]: Keyframe[]) {
      const animation = { onfinish: null, cancel: vi.fn() };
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
  for (const { target, key, descriptor } of originals) {
    if (descriptor) Object.defineProperty(target, key, descriptor);
    else Reflect.deleteProperty(target, key);
  }
  vi.useRealTimers();
  vi.restoreAllMocks();
});

describe("MeldForgeAnimation handoff", () => {
  it("keeps both cards hidden past its step, for 5 s more and no longer", async () => {
    const { onComplete } = forge();

    await pass(LENGTH + 4900);
    expect(veiled()).toEqual([SURVIVOR, PARTNER]);
    expect(screen.getByTestId("meld-forge-animation")).toBeInTheDocument();
    expect(onComplete).not.toHaveBeenCalled();

    await pass(200);
    expect(veiled()).toEqual([]);
    expect(onComplete).toHaveBeenCalledTimes(1);
  });

  it("then fades as a picture of the tile moves to the tile's place, once the tile has painted", async () => {
    const { onComplete, cues } = forge();

    commit();
    await pass(100);
    expect(played).toHaveLength(0);
    tile().insertAdjacentHTML("beforeend", '<div class="permanent-status-lane">flying</div>');
    await arrive();
    await pass(100);

    expect(veiled()).toEqual([]);
    expect(sliding()).not.toBeNull();
    expect(tile()).toHaveAttribute(LANDING_ATTRIBUTE);
    // The markers come in with the picture; none waits alone on the empty place.
    expect(sliding()!.querySelector(".card-turn-markers")?.textContent).toContain("flying");
    const css = readFileSync(`${process.cwd()}/src/index.css`, "utf8");
    const seenWhileLanding = /^\[data-tile-landing\] > :not\(([^)]*)\) \{/m.exec(css)![1];
    expect(seenWhileLanding).not.toContain(".permanent-status-lane");
    expect(played.map(({ element }) => element)).toEqual([screen.getByTestId("meld-forge-animation"), sliding()]);
    act(() => { played[1].animation.onfinish?.(); });
    expect(sliding()).toBeNull();
    expect(tile()).not.toHaveAttribute(LANDING_ATTRIBUTE);
    expect(onComplete).toHaveBeenCalledTimes(1);
    expect(cues.cancelled).toBe(false);
  });

  it("under reduced motion shows the tile with the commit, however slow its picture", () => {
    motionPreference.reduced = true;
    const { onComplete } = forge();
    expect(veiled()).toEqual([SURVIVOR, PARTNER]);

    commit();

    expect(veiled()).toEqual([]);
    expect(played).toHaveLength(0);
    expect(onComplete).toHaveBeenCalledTimes(1);
  });

  it("waits at most 1.5 s for a slow picture", async () => {
    forge();

    commit();
    await pass(1300);
    expect(tile()).toHaveAttribute(UNPAINTED_ATTRIBUTE);
    expect(played).toHaveLength(0);

    await pass(300);
    expect(tile()).not.toHaveAttribute(UNPAINTED_ATTRIBUTE);
    expect(played).toHaveLength(2);
  });

  it("opens the tile to clicks with the commit, unseen until its picture is there", async () => {
    forge();
    expect(veiled()).toEqual([SURVIVOR, PARTNER]);

    commit();
    await pass(50);
    // A veiled tile is `visibility: hidden` and takes no click.
    expect(veiled()).toEqual([]);
    expect(tile()).toHaveAttribute(UNPAINTED_ATTRIBUTE);
    expect(screen.getByTestId("meld-forge-animation")).toBeInTheDocument();

    await arrive();
    await pass(50);
    expect(tile()).not.toHaveAttribute(UNPAINTED_ATTRIBUTE);
    expect(played).toHaveLength(2);
  });

  it("lets go when the melded card changes during the fade", async () => {
    const { onComplete } = forge();
    commit();
    await pass(50);
    await arrive();
    await pass(50);
    expect(played).toHaveLength(2);
    expect(onComplete).not.toHaveBeenCalled();

    act(() => { useGameStore.setState({ gameState: stateWith(melded({ name: "Grizzly Bears" })) }); });
    await pass(50);

    expect(played.every(({ animation }) => animation.cancel.mock.calls.length > 0)).toBe(true);
    expect(onComplete).toHaveBeenCalledTimes(1);
  });

  it("lets go when the melded card changes sides during the fade", async () => {
    const { onComplete } = forge();
    commit();
    await pass(50);
    await arrive();
    await pass(50);
    const landing = tile();
    const picture = sliding()!;
    expect(played).toHaveLength(2);

    act(() => { useGameStore.setState({ gameState: stateWith(melded({ controller: 1 })) }); });
    expect(tile()).not.toBe(landing);
    await pass(20);

    expect(landing.contains(picture)).toBe(false);
    expect(played.every(({ animation }) => animation.cancel.mock.calls.length > 0)).toBe(true);
    expect(onComplete).toHaveBeenCalledTimes(1);
    expect(screen.getByTestId("meld-forge-animation")).not.toBeVisible();
  });

  it("keeps the tile unseen when the melded card changes sides while its picture loads", async () => {
    const { onComplete } = forge();
    commit();
    await pass(50);
    const waiting = tile();

    act(() => { useGameStore.setState({ gameState: stateWith(melded({ controller: 1 })) }); });
    expect(tile()).not.toBe(waiting);
    // Frame callbacks run before the browser paints.
    await pass(20);

    expect(tile()).toHaveAttribute(UNPAINTED_ATTRIBUTE);
    expect(onComplete).not.toHaveBeenCalled();
    await arrive();
    await pass(50);
    expect(sliding()).not.toBeNull();
    expect(played.map(({ element }) => element)).toContain(sliding());
  });

  // Ending takes the fade back, and React removes the forge only after the next paint.
  it.each([
    ["has finished", () => { played[1].animation.onfinish?.(); }],
    ["is cut by a change of the card", () => {
      useGameStore.setState({ gameState: stateWith(melded({ name: "Grizzly Bears" })) });
    }],
  ])("keeps the finished card out of sight once its fade %s", async (_name, finish) => {
    const { onComplete } = forge();
    commit();
    await pass(50);
    await arrive();
    await pass(50);
    expect(screen.getByTestId("meld-forge-animation")).toBeVisible();

    act(finish);
    await pass(50);

    expect(played[0].animation.cancel).toHaveBeenCalled();
    expect(onComplete).toHaveBeenCalledTimes(1);
    expect(screen.getByTestId("meld-forge-animation")).not.toBeVisible();
  });

  it("slides the picture of a tapped tile from the same spot on the screen", async () => {
    forge();
    commit();
    await pass(50);
    // 100 px left of and below the forge's middle, a quarter turn, no board zoom.
    tile().dataset.tapAngle = "90";
    vi.spyOn(tile(), "getBoundingClientRect").mockReturnValue(new DOMRect(50, 250, 100, 100));
    await arrive();
    await pass(50);

    const [x, y] = String(played[1].from.translate).split(" ").map(Number.parseFloat);
    // Turned with the tile this is 100 px right and 100 px up again.
    expect(x).toBeCloseTo(-100);
    expect(y).toBeCloseTo(-100);
  });

  it("leaves only the live marks of a tile whose picture is loading", () => {
    const css = readFileSync(join(__dirname, "../../../index.css"), "utf8");
    const selector = /^(\[data-tile-unpainted\][^{]*)\{\s*opacity: 0 !important;/m.exec(css)![1].trim();
    render(
      <div data-tile-unpainted="">
        <div data-testid="face" />
        <div data-testid="outline" data-card-affordance-highlight="true" data-live-mark="" />
      </div>,
    );

    expect(screen.getByTestId("face").matches(selector)).toBe(true);
    expect(screen.getByTestId("outline").matches(selector)).toBe(false);
  });

  it("shows the tile when cut while its picture loads", async () => {
    const { onComplete } = forge();
    commit();
    await pass(50);
    expect(tile()).toHaveAttribute(UNPAINTED_ATTRIBUTE);

    act(() => { cancelPresentationTails(); });

    expect(tile()).not.toHaveAttribute(UNPAINTED_ATTRIBUTE);
    expect(onComplete).toHaveBeenCalledTimes(1);
  });

  it("lets go when the melded card becomes a copy of another while its picture loads", async () => {
    const { onComplete } = forge();
    commit();
    await pass(50);

    act(() => { useGameStore.setState({ gameState: stateWith(melded({ name: "Grizzly Bears" })) }); });
    await pass(50);

    expect(tile()).not.toHaveAttribute(UNPAINTED_ATTRIBUTE);
    expect(played).toHaveLength(0);
    expect(onComplete).toHaveBeenCalledTimes(1);
  });

  it.each([
    ["left and came back", melded({ incarnation: 3 })],
    ["left the battlefield", melded({ zone: "Graveyard" })],
    ["is no meld", melded({ merge_kind: undefined })],
  ])("does not land on a card that %s", async (_name, object) => {
    const { onComplete } = forge();

    commit(object);
    await pass(100);

    expect(veiled()).toEqual([]);
    expect(played).toHaveLength(0);
    expect(onComplete).toHaveBeenCalledTimes(1);
  });

  it.each([
    ["an undo", () => useGameStore.setState({ rewindCount: useGameStore.getState().rewindCount + 1 })],
    ["a new game", () => useGameStore.setState({ gameSessionGeneration: useGameStore.getState().gameSessionGeneration + 1 })],
    ["an abandoned action", () => useAnimationStore.setState({ abandonedSnapshotSeq: SEQ })],
    ["a cancelled presentation", () => cancelPresentationTails()],
  ])("shows the board again after %s", (_name, interrupt) => {
    const { onComplete, cues } = forge();

    act(() => { interrupt(); });

    expect(veiled()).toEqual([]);
    expect(onComplete).toHaveBeenCalledTimes(1);
    expect(cues.cancelled).toBe(true);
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

  /** The meld's choreography, with its forge and its timed blows. */
  function present(after: GameObject = melded()) {
    useAnimationStore.setState({ animationNewState: stateWith(after) });
    let request!: MeldForgeRequest;
    const particle = vi.fn();
    const shake = vi.fn();
    const ring = vi.spyOn(audioManager, "playSfx").mockImplementation(() => undefined);
    const classic = {
      objectRect: () => null,
      center: () => ({ x: 0, y: 0 }),
      spawnMeldForge: (next: MeldForgeRequest) => { request = next; },
      scheduleStepTimeout: (callback: () => void, delay: number) => { setTimeout(callback, delay); },
      particles: { forgeHeat: particle, forgeStrike: particle, summonBurst: particle },
      screenShake: shake,
    };
    presentMelded(
      {
        event: { type: "Melded", data: { object_id: SURVIVOR, partner_id: PARTNER, controller: 0 } },
        duration: LENGTH,
      },
      {
        classic, owningStepMs: LENGTH, reduceMotion: false, vfxQuality: "full", snapshotSeq: SEQ,
      } as unknown as Parameters<typeof presentMelded>[1],
    );
    return { request, particle, shake, ring };
  }

  it("fires no blow, spark or shake once cancelled", async () => {
    const { request, particle, shake, ring } = present();
    render(<MeldForgeAnimation {...request} onComplete={() => {}} />);

    act(() => { cancelPresentationTails(); });
    await pass(LENGTH);

    expect(ring).not.toHaveBeenCalled();
    expect(particle).not.toHaveBeenCalled();
    expect(shake).not.toHaveBeenCalled();
  });

  it("keeps ringing when only the draws in flight are cut", async () => {
    const { request, ring } = present();
    render(<MeldForgeAnimation {...request} onComplete={() => {}} />);

    act(() => { cancelDrawTails(); });
    await pass(LENGTH);

    expect(ring).toHaveBeenCalledTimes(3);
  });

  it("releases both cards at once when mounted after its signal aborted", () => {
    const lifetime = new AbortController();
    lifetime.abort();
    const { onComplete, cues } = forge(vi.fn(), lifetime.signal);

    expect(veiled()).toEqual([]);
    expect(onComplete).toHaveBeenCalled();
    expect(cues.cancelled).toBe(true);
  });

  const GISELA = "Gisela, the Broken Blade";
  const BRUNA = "Bruna, the Fading Light";
  const card = (id: number, name: string, extra: Partial<GameObject> = {}) =>
    buildGameObject({ id, name, zone: "Battlefield", display_visible_to_viewer: true, ...extra });
  const seedPair = (extra: Partial<GameObject> = {}) => useGameStore.setState({
    gameState: buildGameState({
      objects: buildObjectMap(card(SURVIVOR, GISELA, extra), card(PARTNER, BRUNA, extra)),
      battlefield: [SURVIVOR, PARTNER],
    }),
  });

  /** An art-crop tile on the board: a landscape box. */
  function boardTile() {
    render(<div data-permanent-card={SURVIVOR}><div>what the tile painted</div></div>);
    const element = tile();
    Object.defineProperty(element, "offsetWidth", { configurable: true, value: 140 });
    Object.defineProperty(element, "offsetHeight", { configurable: true, value: 100 });
  }

  it("forges upright cards from landscape tiles, and lands on the tile's own box", () => {
    seedPair();
    boardTile();
    const { request } = present();

    expect(request.cardSize).toEqual({ width: 100, height: 140 });
    expect(request.source.size).toBeCloseTo(1.4);
    expect(request.tileSize).toEqual({ width: 140 * MELDED_CARD_SCALE, height: 100 * MELDED_CARD_SCALE });
  });

  const picture = (name: string) =>
    screen.getByTestId("meld-forge-animation").querySelector(`img[alt="${name}"]`)!;

  it("keeps a card as its tile stood under its picture, also after the picture loads", () => {
    seedPair();
    boardTile();
    const { request } = present();
    render(<MeldForgeAnimation {...request} onComplete={() => {}} />);
    const standIns = () => [...document.querySelectorAll<HTMLElement>("[data-tile-stand-in]")];

    expect(standIns()).toHaveLength(1);
    expect(standIns()[0].textContent).toContain("what the tile painted");
    // As wide as the card it stands for, at the tile's own shape.
    expect(standIns()[0].style.transform).toContain(`scale(${request.cardSize.width / 140})`);

    // The picture is positioned after it, so it paints over it once it has pixels.
    const image = picture(GISELA) as HTMLImageElement;
    expect(image.style.position).toBe("relative");
    expect(standIns()[0].compareDocumentPosition(image)).toBe(Node.DOCUMENT_POSITION_FOLLOWING);

    // A better source can replace a loaded one, so nothing under it is dropped.
    fireEvent.load(image);
    expect(standIns()).toHaveLength(1);
  });

  it("leaves a pile's outline, and a status only some of it has, on the board when one of its cards melds", () => {
    seedPair();
    boardTile();
    tile().insertAdjacentHTML("beforeend", `<div data-pile-ring data-live-mark>ring</div><div class="permanent-status-lane"
      ><span class="permanent-status-pill">goaded<span class="permanent-status-count">×1</span></span></div>`);
    const { node } = present().request.source.standIn!;

    expect(node.textContent).toBe("what the tile painted");
    expect(tile().textContent).toBe("what the tile paintedringgoaded×1");
  });

  it("keeps the board's text look under the finished card's picture", () => {
    seedPair();
    boardTile();
    const { request } = present();
    render(<MeldForgeAnimation {...request} onComplete={() => {}} />);
    const textLook = () => screen.queryAllByRole("img", { name: RESULT, hidden: true })
      .filter((element) => element.tagName === "DIV");

    expect(textLook()).toHaveLength(1);
    fireEvent.load(picture(RESULT));
    expect(textLook()).toHaveLength(1);
    expect(textLook()[0].closest("[data-testid='card-art-fallback']")!
      .compareDocumentPosition(picture(RESULT))).toBe(Node.DOCUMENT_POSITION_FOLLOWING);
  });

  const meldStep = {
    effects: [{ event: { type: "Melded" as const, data: { object_id: SURVIVOR, partner_id: PARTNER, controller: 0 } }, duration: LENGTH }],
    duration: LENGTH,
    snapshotSeq: SEQ,
  };
  const lookedUp = () => new Set(vi.mocked(useCardImage).mock.calls.map(([name]) => name));

  it("loads a queued meld's pictures before its forge", () => {
    seedPair();
    vi.mocked(useCardImage).mockClear();
    useAnimationStore.setState({ animationNewState: stateWith(melded()), queue: [meldStep] });
    render(<MeldPictureProbes />);

    expect(lookedUp()).toEqual(new Set([GISELA, BRUNA, RESULT]));
  });

  // Face-down cards as meld inputs/result are a state the game cannot produce; kept only to prove no name is looked up.
  it("loads nothing of a face-down card ahead of the forge", () => {
    seedPair({ face_down: true });
    vi.mocked(useCardImage).mockClear();
    useAnimationStore.setState({ animationNewState: stateWith(melded()), activeStep: meldStep });
    render(<MeldPictureProbes />);

    expect(lookedUp()).toEqual(new Set([RESULT]));
  });

  it("shows and looks up nothing of face-down cards", () => {
    const hidden = (id: number, name: string) =>
      buildGameObject({ id, name, zone: "Battlefield", face_down: true, display_visible_to_viewer: true });
    useGameStore.setState({
      gameState: buildGameState({
        objects: buildObjectMap(hidden(SURVIVOR, "Secret Survivor"), hidden(PARTNER, "Secret Partner")),
        battlefield: [SURVIVOR, PARTNER],
      }),
    });
    const { request } = present(melded({ face_down: true }));
    vi.mocked(useCardImage).mockClear();

    const view = render(<MeldForgeAnimation {...request} onComplete={() => {}} />);

    expect(view.container.innerHTML).not.toContain("Secret");
    expect(view.container.innerHTML).not.toContain(RESULT);
    const looked = vi.mocked(useCardImage).mock.calls.map(([name]) => name);
    expect(looked.filter((name) => name === RESULT || name.startsWith("Secret"))).toEqual([]);
  });
});
