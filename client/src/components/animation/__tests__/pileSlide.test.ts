import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import { cancelPresentationTails } from "../../../animation/presentationTail.ts";
import { type AnimateCall, boxed, cardOnBoard, choreographyContext, pileOnBoard, recordAnimations } from "../../../test/helpers/pileOnBoard.ts";
import type { PileCardSpec, StartPileCard } from "../cardVfx/cardVfxSpecs.ts";
import { useGameStore } from "../../../stores/gameStore.ts";
import { swingHome } from "../CardSlamAnimation.tsx";
import { pilePicture, type PileSlideRequest, planPileSlide, playPileSlide } from "../pileSlide.ts";

vi.mock("../CardSlamAnimation.tsx", async (importOriginal) => ({
  ...await importOriginal<typeof import("../CardSlamAnimation.tsx")>(),
  swingHome: vi.fn(() => undefined),
}));

const BEARS = [1, 2, 3, 4, 5, 6];
let animations: AnimateCall[];

const label = () => document.querySelector<HTMLElement>("[data-pile-loss]");
const slidingCard = () => document.querySelector<HTMLElement>("[data-pile-slide] > div");
const layers = () => document.querySelectorAll("[data-pile-slide], [data-pile-slide-numbers]");
/** Two frames to copy the card, then the slide. */
const SET_OUT_MS = 40;
const REST_MS = SET_OUT_MS + 285;

function play(overrides: Partial<PileSlideRequest> = {}, contextOverrides: Parameters<typeof choreographyContext>[0] = {}) {
  const onDepart = vi.fn();
  const onFinish = vi.fn();
  const harness = choreographyContext(contextOverrides);
  const { pile, count } = overrides;
  // A second pile on the same spot would be a neighbour the card avoids.
  const board = pile && count ? { pile, count } : pileOnBoard(BEARS);
  const plan = planPileSlide({
    ...board, survivors: [3, 4, 5, 6], lost: 2, remaining: 4, departure: { look: "shatter" },
    face: { objectId: 1, cardName: "Runeclaw Bear", faceIndex: 0, isToken: false },
    inCombat: new Set(), still: false, pace: 1, context: harness.context, ...overrides,
  });
  playPileSlide(plan!, { onDepart, onFinish });
  return { ...harness, onDepart, onFinish };
}

function plate(box: DOMRect) {
  const el = boxed(document.createElement("div"), box);
  el.setAttribute("data-player-hud", "1");
  document.body.append(el);
  return el;
}

beforeEach(() => {
  vi.useFakeTimers({ toFake: ["setTimeout", "clearTimeout", "requestAnimationFrame", "cancelAnimationFrame", "performance"] });
  Object.defineProperty(window, "innerWidth", { configurable: true, value: 1000 });
  Object.defineProperty(window, "innerHeight", { configurable: true, value: 800 });
  animations = recordAnimations();
  useGameStore.setState({ lastCommittedSeq: 0 });
});

afterEach(() => {
  cancelPresentationTails();
  document.body.replaceChildren();
  vi.useRealTimers();
});

describe("a card sliding out of its pile", () => {
  it("takes the pile's count down as it sets out, not before", () => {
    const { onDepart } = play();
    expect(onDepart).not.toHaveBeenCalled();
    vi.advanceTimersByTime(SET_OUT_MS);
    expect(onDepart).toHaveBeenCalledTimes(1);
    expect(label()?.textContent).toBe("−2");
  });

  it("keeps −N unseen until it is clear of the count, and the count readable above the card", () => {
    play();
    expect(label()!.style.opacity).toBe("0");
    vi.advanceTimersByTime(SET_OUT_MS);
    const fade = animations.find(({ target, frames }) => target === label() && "opacity" in frames[0])!.frames;
    expect(fade[0].opacity).toBe(0);
    expect(fade[1].opacity).toBe(0);
    expect(fade[1].offset).toBeGreaterThan(0);
    expect(fade.at(-1)!.opacity).toBe(1);
    const countCopy = document.querySelector<HTMLElement>("[data-pile-slide] > span")!;
    expect(countCopy.textContent).toBe("×4");
    expect(animations.find(({ target }) => target === countCopy)!.frames[0].opacity).toBe(1);
  });

  it("carries no identity of the pile, so no lookup lands on the copy", () => {
    play();
    expect(document.querySelectorAll("[data-permanent-card]")).toHaveLength(1);
    expect(document.querySelectorAll("[data-permanent-count]")).toHaveLength(1);
  });

  it("keeps a survivor's status lane off the departing copy", () => {
    const board = pileOnBoard(BEARS);
    board.pile.innerHTML = '<div class="permanent-status-lane"><span data-permanent-status="goaded">Goaded</span></div>';
    play(board);
    vi.advanceTimersByTime(SET_OUT_MS);
    expect(slidingCard()!.textContent).not.toContain("Goaded");
    expect(board.pile.textContent).toBe("Goaded");
  });

  it("lies in a slot like the pile's, at the pile's own size", () => {
    const board = pileOnBoard(BEARS);
    const slot = document.createElement("div");
    slot.className = "permanent-count-slot relative flex";
    slot.style.setProperty("--permanent-count-tilt", "0deg");
    slot.style.setProperty("--card-h", "min(200px, 40cqh)");
    slot.style.top = "5px";
    board.pile.replaceWith(slot);
    slot.append(board.pile);
    play(board);
    const card = slidingCard()!;
    expect(card.className).toBe("permanent-count-slot");
    expect(card.style.getPropertyValue("--permanent-count-tilt")).toBe("0deg");
    expect(card.style.getPropertyValue("--card-w")).toBe("63px");
    expect(parseFloat(card.style.getPropertyValue("--card-h"))).toBeCloseTo(88.2);
    expect(card.style.top).not.toBe("5px");
  });

  it("shows the new face of a tile that is still turning over", () => {
    const board = pileOnBoard(BEARS);
    board.pile.setAttribute("data-card-turning", "");
    board.pile.innerHTML = '<div class="face"></div><div class="card-turn-copy"></div><div class="card-turn-ring"></div>';
    play(board);
    const copy = slidingCard()!.firstElementChild!;
    expect(copy.hasAttribute("data-card-turning")).toBe(false);
    expect([...copy.children].map((part) => part.className)).toEqual(["face"]);
  });

  describe.each([8, 12, 90])("out of a pile tapped at %i degrees", (angle) => {
    const angleOf = (transform: unknown) => Number(/ rotate\((-?[\d.]+)deg\)/.exec(String(transform))?.[1]);
    /** The angles a movement of the card starts and ends at. */
    const turnOf = (call: AnimateCall) => [call.frames[0], call.frames.at(-1)!].map(({ transform }) => angleOf(transform));
    const movesOf = (card: HTMLElement) => animations.filter(({ target, frames }) => target === card && "transform" in frames[0]);
    const turn = (angle * Math.PI) / 180;
    const painted = `matrix(${Math.cos(turn)}, ${Math.sin(turn)}, ${-Math.sin(turn)}, ${Math.cos(turn)}, 0, 0)`;

    function tappedPile(transform: string, artCrop = false) {
      const board = pileOnBoard(BEARS);
      board.pile.dataset.tapAngle = String(angle);
      board.pile.style.transform = transform;
      board.pile.classList.toggle("permanent-card-art-crop", artCrop);
      return board;
    }

    // Framer Motion takes the rotation off a tile while it measures its layout, until the tile next renders.
    it.each([
      ["painted, full card", painted, false], ["painted, art crop", painted, true],
      ["taken off for a layout measurement, full card", "none", false],
      ["taken off for a layout measurement, art crop", "none", true],
    ])("keeps the pile's angle from its first frame to its last (tilt %s)", (_name, transform, artCrop) => {
      play(tappedPile(transform, artCrop));
      const card = slidingCard()!;
      expect(angleOf(card.style.transform)).toBeCloseTo(angle);
      vi.advanceTimersByTime(REST_MS);
      const [slide] = movesOf(card);
      for (const at of turnOf(slide)) expect(at).toBeCloseTo(angle);
      expect(angleOf(card.style.transform)).toBeCloseTo(angle);
    });

    it("rests toward the table, also while the tilt is taken off the tile", () => {
      play(tappedPile("none"));
      vi.advanceTimersByTime(REST_MS);
      // The pile's centre is at 431.5, 144, in the upper half of the board.
      const [, x, y] = /translate\((-?[\d.]+)px, (-?[\d.]+)px\)/.exec(slidingCard()!.style.transform)!.map(Number);
      expect(x + 63 / 2).toBeCloseTo(431.5);
      expect(y + 88 / 2).toBeGreaterThan(144);
    });

    it.each(["shatter", "exile", "sacrifice"] as const)("hands the %s to the WebGL layer at that angle", (look) => {
      const start = vi.fn<StartPileCard>(() => true);
      const present = vi.fn((spec: PileCardSpec) => spec.ready(start, vi.fn()));
      play({ ...tappedPile("none"), departure: { look } },
        { cardVfx: { available: true, present: present as never, presentBlow: (_spec, run) => run } });
      vi.advanceTimersByTime(REST_MS);
      expect(start.mock.calls[0][0].angleDeg).toBeCloseTo(angle);
    });

    it.each([[0, 0], [angle, angle], [-175, 185]])("turns on its flight to a place at %i degrees, not before", (landing, end) => {
      play({
        ...tappedPile("none"),
        departure: { look: "flight", to: () => ({ x: 500, y: 780, w: 50, h: 70, angleDeg: landing }) },
      });
      const card = slidingCard()!;
      vi.advanceTimersByTime(REST_MS);
      const [slide, flight] = movesOf(card).map(turnOf);
      expect(slide[1]).toBeCloseTo(angle);
      expect(flight[0]).toBeCloseTo(angle);
      expect(flight[1]).toBeCloseTo(end);
    });

    it("keeps the angle where a flight has no place to land", () => {
      play({ ...tappedPile("none"), departure: { look: "flight", to: () => null } });
      const card = slidingCard()!;
      vi.advanceTimersByTime(REST_MS);
      for (const at of movesOf(card).flatMap(turnOf)) expect(at).toBeCloseTo(angle);
    });
  });

  it("rests toward the middle of the table from the lower half too", () => {
    play(pileOnBoard(BEARS, { top: 600 }));
    vi.advanceTimersByTime(REST_MS);
    // The pile's centre is at 431.5, 644, in the lower half of the board.
    const [, x, y] = /translate\((-?[\d.]+)px, (-?[\d.]+)px\)/.exec(slidingCard()!.style.transform)!.map(Number);
    expect(x + 63 / 2).toBeCloseTo(431.5);
    expect(y + 88 / 2).toBeLessThan(644);
  });

  it("never covers an attacker or blocker, though it may cover another creature", () => {
    const board = pileOnBoard(BEARS);
    // Plates above and on both sides of the pile, and a creature over the whole table below it.
    plate(new DOMRect(0, 0, 1000, 95));
    plate(new DOMRect(0, 0, 395, 800));
    plate(new DOMRect(468, 0, 532, 800));
    const creature = cardOnBoard(20);
    boxed(creature, new DOMRect(0, 200, 1000, 600));

    play({ ...board, inCombat: new Set([20]) });
    expect(slidingCard()).toBeNull();

    play(board);
    const card = slidingCard();
    expect(card).not.toBeNull();
    vi.advanceTimersByTime(REST_MS);
    const [, , y] = /translate\((-?[\d.]+)px, (-?[\d.]+)px\)/.exec(card!.style.transform)!.map(Number);
    expect(y + 88 / 2).toBeGreaterThan(200);
  });

  it.each([
    ["a small tilt or a phone", "0.85", "1", "none"],
    ["a dimmed seat too", "0.85", "0.5", "grayscale(100%)"],
    ["a grey seat only", "1", "1", "grayscale(100%)"],
    ["a plain pile", "1", "1", "none"],
  ])("is solid from the frame it sets out, and loses the seat's filter by its rest: %s", (_name, own, seat, filter) => {
    const board = pileOnBoard(BEARS);
    board.pile.style.opacity = own;
    Object.assign(board.pile.parentElement!.style, { opacity: seat, filter });
    play(board);
    const card = slidingCard()!;
    expect(card.style.opacity).toBe("0");
    vi.advanceTimersByTime(SET_OUT_MS);
    expect(card.style.opacity).toBe("1");
    const frames = animations.filter(({ target }) => target === card).flatMap((call) => call.frames);
    expect(frames.filter((frame) => "opacity" in frame)).toEqual([]);
    expect(frames.filter((frame) => "filter" in frame).map((frame) => frame.filter))
      .toEqual(filter === "none" ? [] : [filter, "none"]);
    // Never darker than the card itself, at any point: from the dimmed pile its brightness only rises.
    expect(card.style.filter).toBe("");
  });

  it("leaves a pile rocking from a hit at the pile's home, number and all", () => {
    const board = pileOnBoard(BEARS);
    // The hit has pushed the pile 30 px to the right; its count moves with it.
    boxed(board.pile, new DOMRect(430, 100, 63, 88));
    boxed(board.count, new DOMRect(434, 116, 20, 20));
    vi.mocked(swingHome).mockReturnValueOnce(new DOMRect(400, 100, 63, 88));
    play(board);
    expect(slidingCard()!.style.transform).toContain("translate(400px, 100px)");
    expect(label()!.style.transform).toContain("translate(414px, 126px)");
  });

  it.each([
    ["a resize", () => window.dispatchEvent(new Event("resize"))],
    ["a cancelled tail", () => cancelPresentationTails()],
  ])("ends at once and cleans up on %s", (_name, interrupt) => {
    const { onDepart, onFinish } = play();
    vi.advanceTimersByTime(SET_OUT_MS + 50);
    expect(layers()).toHaveLength(2);
    interrupt();
    expect(layers()).toHaveLength(0);
    vi.advanceTimersByTime(5000);
    expect(onDepart).toHaveBeenCalledTimes(1);
    expect(onFinish).toHaveBeenCalledTimes(1);
  });

  it.each([
    ["the board scrolls", (pile: HTMLElement) => pile.closest("[data-group-visual]")!.dispatchEvent(new Event("scroll"))],
    ["the pile regroups", (pile: HTMLElement) => { pile.dataset.groupedIds = "1 2 3 4"; }],
    ["the pile leaves the page", (pile: HTMLElement) => pile.remove()],
    ["a drawer opens", () => {
      const drawer = document.createElement("div");
      drawer.setAttribute("aria-modal", "true");
      document.body.append(drawer);
    }],
  ])("ends cleanly, the count lowered, when %s", (_name, disturb) => {
    const board = pileOnBoard(BEARS);
    const { onDepart, onFinish } = play(board);
    vi.advanceTimersByTime(SET_OUT_MS + 50);
    disturb(board.pile);
    vi.advanceTimersByTime(20);
    expect(layers()).toHaveLength(0);
    expect(onDepart).toHaveBeenCalledTimes(1);
    expect(onFinish).toHaveBeenCalledTimes(1);
    expect(animations.every(({ cancelled }) => cancelled)).toBe(true);
  });

  it("is not disturbed by another list that scrolls, nor by the pile changing with its own commit", () => {
    const board = pileOnBoard(BEARS);
    const { onFinish } = play(board);
    vi.advanceTimersByTime(SET_OUT_MS + 50);
    const log = document.createElement("div");
    document.body.append(log);
    log.dispatchEvent(new Event("scroll"));
    useGameStore.setState({ lastCommittedSeq: 1 });
    board.pile.dataset.groupedIds = "3 4 5 6";
    vi.advanceTimersByTime(40);
    expect(onFinish).not.toHaveBeenCalled();
    expect(layers()).toHaveLength(2);
  });

  it("still ends when the board scrolls after the commit has taken the pile's tile away", () => {
    const board = pileOnBoard(BEARS);
    const { onFinish } = play(board);
    vi.advanceTimersByTime(SET_OUT_MS + 50);
    const list = board.pile.parentElement!;
    useGameStore.setState({ lastCommittedSeq: 1 });
    board.pile.remove();
    vi.advanceTimersByTime(40);
    expect(onFinish).not.toHaveBeenCalled();
    list.dispatchEvent(new Event("scroll"));
    expect(onFinish).toHaveBeenCalledTimes(1);
    expect(layers()).toHaveLength(0);
  });

  it("ends on scroll of the replacement row after the commit, not another row", () => {
    const makeRow = (pile: HTMLElement) => {
      const row = document.createElement("div");
      row.dataset.battlefieldRow = "creatures";
      row.style.overflowY = "auto";
      row.append(pile.parentElement!);
      return row;
    };
    const board = pileOnBoard(BEARS);
    const row = makeRow(board.pile);
    document.body.append(row);
    const { onFinish } = play(board);
    vi.advanceTimersByTime(SET_OUT_MS + 50);

    useGameStore.setState({ lastCommittedSeq: 1 });
    const replacement = makeRow(pileOnBoard([3, 4, 5, 6]).pile);
    row.replaceWith(replacement);
    const other = makeRow(pileOnBoard([10, 11, 12]).pile);
    document.body.append(other);
    vi.advanceTimersByTime(40);
    other.dispatchEvent(new Event("scroll"));
    expect(layers()).toHaveLength(2);
    replacement.dispatchEvent(new Event("scroll"));
    expect(layers()).toHaveLength(0);
    expect(onFinish).toHaveBeenCalledTimes(1);
  });

  it("ends the cue, not the step, when copying the card fails", () => {
    const board = pileOnBoard(BEARS);
    board.pile.cloneNode = () => { throw new Error("no copy"); };
    const { onDepart, onFinish } = play(board);
    expect(onDepart).toHaveBeenCalledTimes(1);
    expect(onFinish).toHaveBeenCalledTimes(1);
    expect(layers()).toHaveLength(0);
  });

  it("answers no plan for a board that cannot be measured, and touches nothing", () => {
    const { pile, count } = pileOnBoard(BEARS);
    pile.getBoundingClientRect = () => { throw new Error("no box"); };
    const { context } = choreographyContext();
    expect(planPileSlide({
      pile, count, survivors: [2, 3, 4, 5, 6], lost: 1, remaining: 5, departure: { look: "exile" },
      face: null, inCombat: new Set(), still: false, pace: 1, context,
    })).toBeNull();
    expect(layers()).toHaveLength(0);
  });

  it("answers no plan while a drawer already lies over the board", () => {
    const { pile, count } = pileOnBoard(BEARS);
    const drawer = document.createElement("div");
    drawer.setAttribute("aria-modal", "true");
    document.body.append(drawer);
    const { context } = choreographyContext();
    expect(planPileSlide({
      pile, count, survivors: [2, 3, 4, 5, 6], lost: 1, remaining: 5, departure: { look: "exile" },
      face: null, inCombat: new Set(), still: false, pace: 1, context,
    })).toBeNull();
    expect(layers()).toHaveLength(0);
  });

  it("bursts no particles over a name plate", () => {
    plate(new DOMRect(300, 300, 200, 40));
    const { explosion } = play();
    vi.advanceTimersByTime(REST_MS + 200);
    expect(explosion).not.toHaveBeenCalled();
  });

  it("takes up the picture a tile was handed while its own is still to come", () => {
    vi.spyOn(HTMLCanvasElement.prototype, "getContext").mockReturnValue({ drawImage: vi.fn() } as never);
    const { pile } = pileOnBoard(BEARS);
    expect(pilePicture(pile)).toBeNull();
    const held = document.createElement("canvas");
    held.setAttribute("data-held-picture", "");
    held.width = 40;
    pile.append(held);
    expect(pilePicture(pile)?.width).toBe(40);
    vi.restoreAllMocks();
  });

  it("ends with the presentation it belongs to", () => {
    const lifetime = new AbortController();
    const { onFinish, explosion } = play({}, { presentationLifetime: lifetime.signal });
    lifetime.abort();
    expect(layers()).toHaveLength(0);
    expect(onFinish).toHaveBeenCalledTimes(1);
    vi.advanceTimersByTime(5000);
    expect(explosion).not.toHaveBeenCalled();
  });

  it("only shows −N beside the count when nothing may move", () => {
    const { onDepart, onFinish, present } = play({ still: true });
    expect(onDepart).toHaveBeenCalledTimes(1);
    expect(slidingCard()).toBeNull();
    expect(present).not.toHaveBeenCalled();
    expect(animations.every(({ frames }) => frames.every((frame) => !("transform" in frame)))).toBe(true);
    vi.advanceTimersByTime(1000);
    expect(onFinish).toHaveBeenCalledTimes(1);
    expect(layers()).toHaveLength(0);
  });

  it("draws no number where none can stand clear of a plate, and the count still goes down", () => {
    plate(new DOMRect(300, 0, 300, 400));
    const { onDepart, onFinish } = play();
    expect(label()).toBeNull();
    expect(layers()).toHaveLength(0);
    expect(onDepart).toHaveBeenCalledTimes(1);
    expect(onFinish).toHaveBeenCalledTimes(1);
  });

  it("does not try to slide in a step too short for it", () => {
    play({}, { owningStepMs: 40 });
    expect(slidingCard()).toBeNull();
    expect(label()?.textContent).toBe("−2");
  });

  it("rests before the step ends, and leaves no trace", () => {
    const { explosion, onFinish } = play();
    vi.advanceTimersByTime(399);
    expect(explosion).toHaveBeenCalledTimes(1);
    vi.advanceTimersByTime(3000);
    expect(onFinish).toHaveBeenCalledTimes(1);
    expect(layers()).toHaveLength(0);
  });

  it("minimal effects show the slide without particles or WebGL", () => {
    const harness = play({}, { vfxQuality: "minimal", cardVfx: { available: true, present: vi.fn(), presentBlow: (_spec, run) => run } });
    expect(slidingCard()).not.toBeNull();
    vi.advanceTimersByTime(REST_MS);
    expect(harness.explosion).not.toHaveBeenCalled();
    expect(harness.context.cardVfx.present).not.toHaveBeenCalled();
  });

  it("takes −N along with a card that flies to a hand", () => {
    play({ departure: { look: "flight", to: () => ({ x: 500, y: 780, w: 50, h: 70, angleDeg: 0 }) } });
    vi.advanceTimersByTime(SET_OUT_MS);
    const numberAtRest = label()!;
    animations.length = 0;
    vi.advanceTimersByTime(REST_MS);
    const last = (target: HTMLElement) => animations.filter((call) => call.target === target);
    const card = last(slidingCard()!);
    const number = last(numberAtRest);
    expect(number.map(({ duration }) => duration)).toEqual(card.map(({ duration }) => duration));
    expect(number.at(-1)!.frames).toEqual(card.at(-1)!.frames);
    expect(number.at(-1)!.frames.at(-1)!.opacity).toBe(0);
  });

  it("a second loss of the same pile rests clear of the first one's card", () => {
    const board = pileOnBoard(BEARS);
    play(board);
    play(board);
    vi.advanceTimersByTime(REST_MS);
    const [first, second] = [...document.querySelectorAll<HTMLElement>("[data-pile-slide] > div")]
      .map((card) => card.style.transform);
    expect(first).toContain("scale(0.85, 0.85)");
    expect(second).not.toBe(first);
  });
});

describe("the WebGL break beside the pile", () => {
  function playGl(started = true, overrides: Partial<PileSlideRequest> = {}) {
    const start = vi.fn<StartPileCard>(() => started);
    const discard = vi.fn();
    const present = vi.fn((spec: PileCardSpec) => spec.ready(start, discard));
    const harness = play(overrides, { cardVfx: { available: true, present: present as never, presentBlow: (_spec, run) => run } });
    return { ...harness, start, discard, hooks: () => start.mock.calls[0][1] };
  }

  it("starts at rest, hands over on its first frame, and card and number end when it reports its end", () => {
    const { start, explosion, hooks, onFinish } = playGl();
    vi.advanceTimersByTime(REST_MS);
    expect(start).toHaveBeenCalledTimes(1);
    const [pose] = start.mock.calls[0];
    expect(slidingCard()!.style.transform).toContain(`translate(${pose.x - 63 / 2}px`);
    hooks().onFirstFrame();
    expect(slidingCard()).toBeNull();
    expect(explosion).not.toHaveBeenCalled();
    vi.advanceTimersByTime(1500);
    expect(onFinish).not.toHaveBeenCalled();
    hooks().onDone();
    expect(onFinish).toHaveBeenCalledTimes(1);
    expect(layers()).toHaveLength(0);
  });

  it("plays the Classic break instead when it is lost before its first frame", () => {
    const { explosion, hooks, onFinish } = playGl();
    vi.advanceTimersByTime(REST_MS);
    hooks().onLost();
    expect(explosion).toHaveBeenCalledTimes(1);
    expect(hooks().cancelled()).toBe(true);
    expect(slidingCard()).not.toBeNull();
    vi.advanceTimersByTime(1000);
    expect(explosion).toHaveBeenCalledTimes(1);
    expect(onFinish).toHaveBeenCalledTimes(1);
  });

  it("lets no failure of that Classic break reach the layer that lost its context", () => {
    const { explosion, hooks, onFinish } = playGl();
    explosion.mockImplementation(() => { throw new Error("no particles"); });
    vi.advanceTimersByTime(REST_MS);
    expect(() => hooks().onLost()).not.toThrow();
    expect(onFinish).toHaveBeenCalledTimes(1);
    expect(layers()).toHaveLength(0);
  });

  it("does the same when no first frame comes", () => {
    const { explosion, hooks } = playGl();
    vi.advanceTimersByTime(REST_MS + 300);
    expect(explosion).toHaveBeenCalledTimes(1);
    // A frame that comes after all is not shown on top of it.
    expect(hooks().cancelled()).toBe(true);
  });

  it("ends card, pieces and number together when it is lost after its first frame", () => {
    const { explosion, hooks, onFinish } = playGl();
    vi.advanceTimersByTime(REST_MS);
    hooks().onFirstFrame();
    hooks().onLost();
    expect(layers()).toHaveLength(0);
    expect(onFinish).toHaveBeenCalledTimes(1);
    expect(explosion).not.toHaveBeenCalled();
  });

  it("falls back to the Classic break when the layer can no longer draw", () => {
    const { explosion } = playGl(false);
    vi.advanceTimersByTime(REST_MS);
    expect(explosion).toHaveBeenCalledTimes(1);
  });

  it("gives back a picture it never used", () => {
    const { start, discard } = playGl();
    window.dispatchEvent(new Event("resize"));
    expect(start).not.toHaveBeenCalled();
    expect(discard).toHaveBeenCalledTimes(1);
  });

  it("asks for clear plates only where one lies within reach", () => {
    const { hooks } = playGl();
    vi.advanceTimersByTime(REST_MS);
    expect(hooks().keepClear).toBeUndefined();
    document.body.replaceChildren();

    const near = plate(new DOMRect(300, 400, 200, 40));
    const second = playGl();
    vi.advanceTimersByTime(REST_MS);
    expect(second.hooks().keepClear!()).toEqual([near.getBoundingClientRect()]);
  });
});
