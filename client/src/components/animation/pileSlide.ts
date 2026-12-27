// ─── A card slides out of its pile ───
// When a pile loses some of its cards at once, one of them, marked with how
// many went, slides out to a free spot beside the pile and leaves from there.
// The pile keeps its place and its count goes down as the card sets out.
//
// The card is a copy of the pile's own tile in a layer over the board, so the
// board can commit, regroup or remount underneath it. One `finish` ends
// everything this module starts.

import { cubicBezier } from "framer-motion";

import type { ObjectId } from "../../adapter/types.ts";
import { trackFlight } from "../../animation/presentationTail.ts";
import { RING_ATTRIBUTE, TURN_COPY_CLASS, TURN_RING_CLASS, TURNING_ATTRIBUTE } from "../../animation/cardTurn.ts";
import type { ChoreographyContext } from "../../animation/presenters/types.ts";
import { tileAngle } from "../../animation/tilePose.ts";
import { QUIET_REMOVAL_BOX_MS, QUIET_REMOVAL_FLIGHT_MS, QUIET_REMOVAL_LIFT_PX } from "../../animation/quietRemoval.ts";
import { useGameStore } from "../../stores/gameStore.ts";
import { CARD_SCROLLPORTS, type PresentingBounds } from "../../utils/visibleRect.ts";
import { swingHome } from "./CardSlamAnimation.tsx";
import { type CardPose, CARD_SURFACE_IDENTITY_ATTRIBUTES, faceImages, measureCardPose, permanentSurface } from "./cardVfx/cardAnchors.ts";
import type { StartPileCard } from "./cardVfx/cardVfxSpecs.ts";
import { drawSurface, measureSurfaceLayout } from "./cardVfx/surfaceTexture.ts";
import { playDeathShatter, SHATTER_PADDING } from "./deathShatterCanvas.ts";
import type { RGB } from "./particleSystem.ts";
import {
  measureSlideObstacles, overlapArea, pileSlideRest, poseAlong, poseBox, type SlideObstacle, stillNumberSpot,
} from "./pileSlidePlacement.ts";
import type { AnimationImageSnapshot } from "./ResolvedAnimationImage.tsx";

/** The slide out of the pile, before pace. */
const SLIDE_MS = 280;
/** Starts and settles without a jolt; the number and the card share it. */
const SLIDE_CURVE = [0.35, 0, 0.15, 1] as const;
const SLIDE_EASING = `cubic-bezier(${SLIDE_CURVE.join(",")})`;
const slideProgress = cubicBezier(...SLIDE_CURVE);
/** The slide's share of the step, after the frames that copy the card. The rest is the renderer's margin. */
const SLIDE_STEP_SHARE = 0.8;
const PREPARE_MS = 32;
/** Shorter than this a slide is a jump; the number shows without one. */
const SLIDE_MIN_MS = 50;
/** A number that does not move, before pace. */
const STILL_MS = 900;
/** The WebGL break reports its own end; this only catches one that never does. Before pace. */
const GL_BREAK_MAX_MS = 2500;
/** The number goes as its card does: with the cracks, the fragments or the dissolve. Before pace. */
const NUMBER_FADE = {
  glShatter: { from: 260, to: 460 },
  glDissolve: { from: 220, to: 560 },
  classic: { from: 150, to: 400 },
} as const;
/** Without a first frame by now the renderer is not coming; the copy must not stay. */
const FIRST_FRAME_MAX_MS = 250;
const FINISH_MARGIN_MS = 100;
/** Name plates the pieces keep off: those nearest the break, within the pieces' reach. */
const PLATES_MAX = 8;
const BREAK_REACH_PX = 400;
/** Main's burst of particles, its rings and their glow (`emitExplosion`). */
const BURST_REACH_PX = 150;
/** A dialog over the board: the battlefield, hand and zone drawers. */
const DRAWERS = '[aria-modal="true"]';
/** The pile count's own proportions, by its height and font size (`PermanentCountBadge`). */
const COUNT_PADDING = 0.1;
const COUNT_CORNER = 0.3;
const COUNT_RING = 0.05;
const DIGIT_EM = 0.72;
/** Above the board, below the fragments; the numbers lie above those. */
const CARD_LAYER_Z = "44";
const NUMBER_LAYER_Z = "47";

export type PileCardDeparture =
  | { look: "shatter" | "exile" | "sacrifice" }
  | { look: "flight"; to: () => CardPose | null; follow?: boolean };

export interface PileSlideRequest {
  /** The pile's one card, and the button that counts it. */
  pile: HTMLElement;
  count: HTMLElement;
  /** Still represented on the board when the commit replaces the pile's row. */
  survivors: readonly ObjectId[];
  lost: number;
  remaining: number;
  departure: PileCardDeparture;
  /** What the viewer saw of the card that leaves; `null` loads no picture. */
  face: AnimationImageSnapshot | null;
  /** The burst's colour, for a face the viewer may see. */
  color?: RGB;
  /** The creatures attacking and blocking, which the card keeps off. */
  inCombat: ReadonlySet<ObjectId>;
  /** Nothing moves: the number shows beside the count and fades. */
  still: boolean;
  pace: number;
  context: Pick<ChoreographyContext,
    "owningStepMs" | "snapshotSeq" | "vfxQuality" | "classic" | "cardVfx" | "presentationLifetime">;
}

export interface PileSlideEvents {
  /** The card sets out, and the pile's count goes down. Runs once, at the latest as the cue ends. */
  onDepart(): void;
  onFinish(): void;
}

/** Cards at rest beside their piles, for the next one to avoid. */
const resting = new Set<PresentingBounds>();

/** The pile's painted picture, or `null` while it has none. */
export function pilePicture(pile: HTMLElement): HTMLCanvasElement | null {
  // A tile that is still waiting for its own art shows the picture it was handed.
  const source = pile.querySelector<HTMLCanvasElement>("canvas[data-held-picture]") ?? faceImages(pile)[0];
  return source ? stillOf(source) : null;
}

function stillOf(source: HTMLImageElement | HTMLCanvasElement): HTMLCanvasElement | null {
  const [width, height] = source instanceof HTMLImageElement
    ? [source.complete ? source.naturalWidth : 0, source.naturalHeight] : [source.width, source.height];
  if (!(width > 0 && height > 0)) return null;
  const still = document.createElement("canvas");
  still.width = width;
  still.height = height;
  const context = still.getContext("2d");
  if (!context) return null;
  context.drawImage(source, 0, 0);
  return still;
}

function layerElement(kind: string, zIndex: string): HTMLElement {
  const layer = document.createElement("div");
  layer.setAttribute(kind, "");
  layer.setAttribute("aria-hidden", "true");
  layer.inert = true;
  Object.assign(layer.style, { position: "fixed", inset: "0", pointerEvents: "none", contain: "layout style", zIndex });
  return layer;
}

/** The variables a card's own layout reads, which it inherits from its row and seat. */
const CARD_VARIABLES = [
  "--card-w", "--card-h", "--art-crop-w", "--art-crop-h", "--deco-scale", "--card-size-scale", "--screen-scale",
  "--seat-zoom", "--row-zoom", "--paint-row-zoom",
];
const COPY_LEAVES_OUT =
  "[data-permanent-card], [data-exile-ghost], [data-pile-ring], [data-card-affordance-highlight], [data-attack-arrow], .permanent-status-lane,"
  // A tile that is still turning over: the card that slides shows the face it turns to.
  + ` .${TURN_COPY_CLASS}, .${TURN_RING_CLASS}`;

/** The pile's tile as it is painted now, laid out at `width`, in a slot like the pile's own:
 *  a counted card's markers take their places from it. */
function copyCard(pile: HTMLElement, width: number): HTMLElement {
  const copy = pile.cloneNode(true) as HTMLElement;
  // A copied <img> decodes again and paints nothing until it has, and a copied
  // canvas is empty; what is on screen is ready now.
  const painted = pile.querySelectorAll<HTMLImageElement | HTMLCanvasElement>("img, canvas");
  copy.querySelectorAll<HTMLElement>("img, canvas").forEach((node, index) => {
    const source = painted[index];
    const still = source && stillOf(source);
    if (!still) return;
    const { objectFit, objectPosition } = getComputedStyle(source);
    still.className = node.className;
    still.style.cssText = node.style.cssText;
    Object.assign(still.style, { objectFit, objectPosition });
    node.replaceWith(still);
  });
  for (const node of copy.querySelectorAll(COPY_LEAVES_OUT)) node.remove();
  for (const node of [copy, ...copy.querySelectorAll<HTMLElement>("*")]) {
    for (const attribute of [...CARD_SURFACE_IDENTITY_ATTRIBUTES, "data-testid", TURNING_ATTRIBUTE, RING_ATTRIBUTE]) node.removeAttribute(attribute);
  }
  const slot = document.createElement("div");
  const pileSlot = pile.closest<HTMLElement>(".permanent-count-slot");
  if (pileSlot) slot.className = "permanent-count-slot";
  for (const name of Array.from(pileSlot?.style ?? []).filter((property) => property.startsWith("--"))) {
    slot.style.setProperty(name, pileSlot!.style.getPropertyValue(name));
  }
  const computed = getComputedStyle(pile);
  for (const name of CARD_VARIABLES) {
    const value = computed.getPropertyValue(name);
    if (value) slot.style.setProperty(name, value);
  }
  // A folded row sizes its cards by its own box, which the copy is not in.
  // The height follows from the width: a full card's tile is a little taller than its picture.
  const [face, shape] = pile.classList.contains("permanent-card-art-crop") ? ["--art-crop", 4 / 3] : ["--card", 5 / 7];
  slot.style.setProperty(`${face}-w`, `${width}px`);
  slot.style.setProperty(`${face}-h`, `${width / Number(shape)}px`);
  Object.assign(copy.style, {
    width: "100%", height: "100%", margin: "0", transform: "none", translate: "none", opacity: "1",
    visibility: "visible", animation: "none", transition: "none",
  });
  slot.append(copy);
  return slot;
}

/** The filters around the pile, which the copy loses on its way, or `null` where there are none. The copy is solid
 *  from its first frame, also where the pile is painted see-through. */
function lookFrames(pile: HTMLElement): Keyframe[] | null {
  // The tile's own filter is in the copy; those around it are not.
  const filters: string[] = [];
  for (let around = pile.parentElement; around; around = around.parentElement) {
    const { filter } = getComputedStyle(around);
    if (filter && filter !== "none") filters.push(filter);
  }
  return filters.length === 0 ? null : [{ filter: filters.join(" ") }, { filter: "none" }];
}

const lossText = (lost: number) => `−${lost}`;

function countFontPx(count: HTMLElement, pose: CardPose): number {
  const fontPx = parseFloat(getComputedStyle(count).fontSize) * (pose.h / (count.offsetHeight || pose.h));
  return fontPx > 0 ? fontPx : pose.h * 0.5;
}

/** A number in the pile count's own look, centred on the point it is moved to. */
function numberBadge(text: string, like: HTMLElement, pose: CardPose): HTMLElement {
  const badge = document.createElement("span");
  badge.textContent = text;
  Object.assign(badge.style, {
    position: "absolute", left: "0", top: "0", boxSizing: "border-box",
    height: `${pose.h}px`, minWidth: `${pose.h}px`, padding: `0 ${pose.h * COUNT_PADDING}px`,
    display: "flex", alignItems: "center", justifyContent: "center", borderRadius: `${pose.h * COUNT_CORNER}px`,
    background: "linear-gradient(#26304f, #0a0f20)", color: "#f6c453", fontWeight: "700", lineHeight: "1", whiteSpace: "nowrap",
    fontSize: `${countFontPx(like, pose)}px`, fontVariantNumeric: "tabular-nums",
    boxShadow: `0 0 0 ${pose.h * COUNT_RING}px #f6c453`,
  });
  return badge;
}

const badgeAt = (x: number, y: number, angleDeg: number) =>
  `translate(${x}px, ${y}px) translate(-50%, -50%) rotate(${angleDeg}deg)`;

function turned(x: number, y: number, angleDeg: number): { x: number; y: number } {
  const turn = (angleDeg * Math.PI) / 180;
  return { x: x * Math.cos(turn) - y * Math.sin(turn), y: x * Math.sin(turn) + y * Math.cos(turn) };
}

/** When, as a share of the slide, `boxAt` has left `count` for good; 1 if it never does. */
function clearOf(count: PresentingBounds, boxAt: (progress: number) => PresentingBounds): number {
  const SAMPLES = 40;
  let clear = 1;
  for (let sample = SAMPLES; sample >= 0; sample--) {
    const at = sample / SAMPLES;
    if (overlapArea(count, boxAt(slideProgress(at))) > 0) break;
    clear = at;
  }
  return clear;
}

/** The name plates within reach of a break at `x`, `y`, nearest first. */
function platesNear({ x, y }: CardPose): { plate: Element; away: number }[] {
  return [...document.querySelectorAll("[data-player-hud]")]
    .map((plate) => {
      const box = plate.getBoundingClientRect();
      return { plate, away: Math.hypot(Math.max(box.left - x, 0, x - box.right), Math.max(box.top - y, 0, y - box.bottom)) };
    })
    .filter(({ away }) => away < BREAK_REACH_PX)
    .sort((a, b) => a.away - b.away)
    .slice(0, PLATES_MAX);
}

/** Everything measured for one cue, before anything is claimed or shown. */
export interface PileSlidePlan extends PileSlideRequest {
  from: CardPose;
  /** `null` when nothing may move or no spot can be reached: the number stands beside the count. */
  rest: CardPose | null;
  slideMs: number;
  countPose: CardPose;
  countBox: PresentingBounds;
  labelWidth: number;
  labelOn(pose: CardPose): CardPose;
  /** Where the number stands then; `null` when no spot is free, and the count alone goes down. */
  stillSpot: { x: number; y: number } | null;
}

/** Measures the cue, or answers `null` when the board cannot be measured or a
 *  drawer already lies over it: the caller then keeps main's own look. */
export function planPileSlide(request: PileSlideRequest): PileSlidePlan | null {
  // The card would slide under an open drawer, which shows the count itself.
  if (document.querySelector(DRAWERS)) return null;
  try {
    return measurePlan(request);
  } catch {
    return null;
  }
}

function measurePlan(request: PileSlideRequest): PileSlidePlan {
  const { pile, count, lost, pace, context: { classic, owningStepMs } } = request;
  // A pile rocking from a hit gives up its card, and shows its count, at its home.
  const origin = new DOMRect();
  // Its tilt is the one the board gives it: the painted one can be off the tile for the moment (`tileAngle`).
  const measured = { ...measureCardPose(pile, origin), angleDeg: tileAngle(pile) };
  const home = swingHome(pile);
  const from = home ? { ...measured, x: home.x + home.width / 2, y: home.y + home.height / 2 } : measured;
  const swung = { x: from.x - measured.x, y: from.y - measured.y };
  const countNow = measureCardPose(count, origin);
  const countPose = { ...countNow, x: countNow.x + swung.x, y: countNow.y + swung.y };
  const { left, top, width, height } = count.getBoundingClientRect();
  const countBox = new DOMRect(left + swung.x, top + swung.y, width, height);

  const labelWidth = Math.max(countPose.h,
    lossText(lost).length * DIGIT_EM * countFontPx(count, countPose) + 2 * COUNT_PADDING * countPose.h);
  // The number keeps its place on the card, also on one that turns on its way.
  const offset = turned(countPose.x - from.x, countPose.y - from.y, -from.angleDeg);
  const labelOn = (pose: CardPose): CardPose => {
    const { x, y } = turned((offset.x * pose.w) / from.w, (offset.y * pose.h) / from.h, pose.angleDeg);
    return { x: pose.x + x, y: pose.y + y, w: labelWidth, h: countPose.h, angleDeg: countPose.angleDeg };
  };

  const bounds = classic.presentingBounds();
  const screen = {
    left: Math.max(0, bounds.left), top: Math.max(0, bounds.top),
    right: Math.min(window.innerWidth, bounds.right), bottom: Math.min(window.innerHeight, bounds.bottom),
  };
  const obstacles: SlideObstacle[] = [
    ...measureSlideObstacles(pile, request.inCombat, poseBox(from)), ...Array.from(resting, (box) => ({ box, hard: true })),
  ];
  const slideMs = Math.min(SLIDE_MS * pace, (owningStepMs - PREPARE_MS) * SLIDE_STEP_SHARE);
  const canMove = !request.still && slideMs >= SLIDE_MIN_MS && typeof pile.animate === "function" && from.w > 0 && from.h > 0;
  const rest = canMove
    ? pileSlideRest(from, from.y < (screen.top + screen.bottom) / 2 ? 1 : -1, screen, obstacles,
      { at: (pose) => poseBox(labelOn(pose)), count: countBox })
    : null;
  return {
    ...request, from, rest, slideMs, countPose, countBox, labelWidth, labelOn,
    stillSpot: rest ? null : stillNumberSpot(countBox, labelWidth, countPose.h, screen, obstacles),
  };
}

export function playPileSlide(plan: PileSlidePlan, { onDepart, onFinish }: PileSlideEvents): void {
  const { pile, count, lost, remaining, departure, face, color, pace, context, from, rest, slideMs, countPose, countBox, labelOn } = plan;
  const { classic, cardVfx, owningStepMs, presentationLifetime, snapshotSeq, vfxQuality } = context;
  const cards = layerElement("data-pile-slide", CARD_LAYER_Z);
  const numbers = layerElement("data-pile-slide-numbers", NUMBER_LAYER_Z);
  const timers = new Set<ReturnType<typeof setTimeout>>();
  const running = new Set<Animation>();
  const restBox = rest && poseBox(rest);
  let frame = 0;
  let watching = 0;
  let followFlight: (() => void) | undefined;
  let stopShatter: (() => void) | undefined;
  let gl: { start: StartPileCard; discard: () => void } | undefined;
  let untrack = () => {};
  let departed = false;
  let finished = false;

  const depart = () => {
    if (departed) return;
    departed = true;
    onDepart();
  };
  const onVisibility = () => {
    if (document.hidden) finish();
  };
  // Keep the original scroll ancestors even if the commit takes the tile off the page.
  const scrollers = new Set<EventTarget>([document]);
  for (let around: HTMLElement | null = pile; around; around = around.parentElement) scrollers.add(around);
  const onScroll = ({ target }: Event) => {
    if (target && scrollers.has(target)) finish();
    // A commit can replace a scrollport as well as the tile. Follow the members
    // that stayed, not every list on the board.
    else if (target instanceof Element && target.matches(CARD_SCROLLPORTS)
      && useGameStore.getState().lastCommittedSeq >= snapshotSeq
      && plan.survivors.some((id) => target.contains(permanentSurface(id)))) finish();
  };
  const cancelAnimations = () => {
    for (const animation of running) animation.cancel();
    running.clear();
  };
  const finish = () => {
    if (finished) return;
    finished = true;
    cancelAnimationFrame(frame);
    cancelAnimationFrame(watching);
    for (const timer of timers) clearTimeout(timer);
    untrack();
    presentationLifetime?.removeEventListener("abort", finish);
    window.removeEventListener("resize", finish);
    document.removeEventListener("scroll", onScroll, true);
    document.removeEventListener("visibilitychange", onVisibility);
    if (restBox) resting.delete(restBox);
    stopShatter?.();
    gl?.discard();
    cancelAnimations();
    cards.remove();
    numbers.remove();
    depart();
    onFinish();
  };
  /** Whatever fails ends the whole cue, never the step or the layer it runs in. */
  const guarded = (run: () => void) => () => {
    try {
      run();
    } catch {
      finish();
    }
  };
  const after = (ms: number, run: () => void) => {
    const timer = setTimeout(() => {
      timers.delete(timer);
      run();
    }, ms);
    timers.add(timer);
  };
  const animate = (part: HTMLElement, frames: Keyframe[], timing: KeyframeAnimationOptions) => {
    const animation = part.animate(frames, { fill: "forwards", ...timing });
    running.add(animation);
    return animation;
  };

  presentationLifetime?.addEventListener("abort", finish, { once: true });
  // The board's cards move on a resize or a scroll; the copy's spot would be another card's.
  window.addEventListener("resize", finish);
  document.addEventListener("scroll", onScroll, true);
  document.addEventListener("visibilitychange", onVisibility);
  document.body.append(cards, numbers);
  untrack = trackFlight(snapshotSeq, finish);

  // A regroup takes the pile away from under the card and a drawer covers it.
  // Once the snapshot commits, the pile is meant to change.
  const members = pile.dataset.groupedIds;
  const drawersAtStart = document.querySelectorAll(DRAWERS).length;
  const watch = () => {
    const regrouped = useGameStore.getState().lastCommittedSeq < snapshotSeq
      && (!pile.isConnected || pile.dataset.groupedIds !== members);
    if (regrouped || document.querySelectorAll(DRAWERS).length > drawersAtStart) finish();
    else {
      followFlight?.();
      if (!finished) watching = requestAnimationFrame(watch);
    }
  };
  watching = requestAnimationFrame(watch);

  guarded(() => {
    if (!rest && !plan.stillSpot) {
      finish();
      return;
    }
    const label = numberBadge(lossText(lost), count, countPose);
    label.style.width = `${plan.labelWidth}px`;
    label.setAttribute("data-pile-loss", "");
    numbers.append(label);

    if (!rest) {
      label.style.transform = badgeAt(plan.stillSpot!.x, plan.stillSpot!.y, 0);
      depart();
      if (typeof label.animate === "function") {
        animate(label, [{ opacity: 1 }, { opacity: 1, offset: 0.7 }, { opacity: 0 }], { duration: STILL_MS * pace });
      }
      after(STILL_MS * pace, finish);
      return;
    }

    resting.add(restBox!);
    const width = pile.offsetWidth || from.w;
    const height = pile.offsetHeight || from.h;
    const placed = (pose: CardPose) => `translate(${pose.x - width / 2}px, ${pose.y - height / 2}px)`
      + ` rotate(${pose.angleDeg}deg) scale(${pose.w / width}, ${pose.h / height})`;
    const card = copyCard(pile, width);
    Object.assign(card.style, {
      position: "absolute", left: "0", top: "0", width: `${width}px`, height: `${height}px`,
      transform: placed(from), opacity: "0", willChange: "transform",
    });
    // The pile's own count stays readable while the card passes over it.
    const countCopy = numberBadge(`×${remaining}`, count, countPose);
    countCopy.style.transform = badgeAt(countPose.x, countPose.y, countPose.angleDeg);
    countCopy.style.opacity = "0";
    cards.append(card, countCopy);

    const labelAt = (pose: CardPose) => {
      const { x, y, angleDeg } = labelOn(pose);
      return badgeAt(x, y, angleDeg);
    };
    label.style.transform = labelAt(from);
    label.style.opacity = "0";
    const cardClear = clearOf(countBox, (progress) => poseBox(poseAlong(from, rest, progress)));
    const labelClear = clearOf(countBox, (progress) => poseBox(labelOn(poseAlong(from, rest, progress))));

    const look = lookFrames(pile);

    let picture: HTMLCanvasElement | null = null;
    const canvasEffects = vfxQuality !== "minimal";
    if (departure.look !== "flight" && canvasEffects) {
      if (departure.look === "shatter") {
        const layout = measureSurfaceLayout(pile);
        const [image] = faceImages(pile);
        if (layout && image?.complete && image.naturalWidth > 0) picture = drawSurface(layout, image, 1);
      }
      if (cardVfx.available) {
        cardVfx.present({
          kind: "pileCard", look: departure.look, source: pile, face, pace, owningStepMs,
          ready: (start, discard) => {
            if (finished) discard();
            else gl = { start, discard };
          },
        }, () => {});
      }
    }

    const fadeNumber = ({ from: start, to: end }: { from: number; to: number }, scale: number) => {
      animate(label, [{ opacity: 1 }, { opacity: 1, offset: start / end }, { opacity: 0 }], { duration: end * scale });
    };
    const endAfter = (ms: number) => after(ms + FINISH_MARGIN_MS, finish);
    const plates = platesNear(rest);
    const plateBoxes = plates.length > 0 ? () => plates.map(({ plate }) => plate.getBoundingClientRect()) : undefined;

    const breakClassic = () => {
      if (canvasEffects && departure.look !== "exile" && !plates.some(({ away }) => away < BURST_REACH_PX)) {
        classic.particles.explosion(rest.x, rest.y, color);
      }
      if (picture) {
        const canvas = document.createElement("canvas");
        const position = { x: rest.x - rest.w / 2, y: rest.y - rest.h / 2, width: rest.w, height: rest.h };
        Object.assign(canvas.style, {
          position: "absolute", left: `${position.x - SHATTER_PADDING}px`, top: `${position.y - SHATTER_PADDING}px`,
          width: `${position.width + SHATTER_PADDING * 2}px`, height: `${position.height + SHATTER_PADDING * 2}px`,
        });
        cards.append(canvas);
        const timeScale = Math.min(1, pace);
        fadeNumber(NUMBER_FADE.classic, timeScale);
        stopShatter = playDeathShatter(canvas, {
          position, image: picture, timeScale, angleDeg: rest.angleDeg, keepClear: plateBoxes,
          onFirstFrame: () => card.remove(), onComplete: finish,
        });
        return;
      }
      // Without a picture to break, the copy goes as main's cards without one do.
      const gone = departure.look === "exile"
        ? { ...rest, y: rest.y - QUIET_REMOVAL_LIFT_PX } : { ...rest, w: rest.w * 0.8, h: rest.h * 0.8 };
      const duration = QUIET_REMOVAL_BOX_MS * pace;
      fadeNumber(NUMBER_FADE.classic, pace);
      animate(card, [{ transform: placed(rest), opacity: 1 }, { transform: placed(gone), opacity: 0 }], { duration, easing: "ease-out" });
      endAfter(duration);
    };

    /** Hands the card to the WebGL layer; false when that can no longer draw it. */
    const breakInGl = (): boolean => {
      const prepared = gl;
      gl = undefined;
      let painted = false;
      let givenUp = false;
      // Without a first frame the layer has shown nothing, and the copy is still here to break.
      const giveUp = () => {
        if (finished || givenUp) return;
        givenUp = true;
        guarded(breakClassic)();
      };
      const started = prepared?.start(rest, {
        cancelled: () => finished || givenUp,
        keepClear: plateBoxes,
        onFirstFrame: () => {
          if (finished || givenUp) return;
          painted = true;
          card.remove();
          fadeNumber(departure.look === "shatter" ? NUMBER_FADE.glShatter : NUMBER_FADE.glDissolve, pace);
        },
        onLost: () => (painted ? finish() : giveUp()),
        onDone: () => {
          if (painted) finish();
        },
      });
      if (!started) return false;
      after(FIRST_FRAME_MAX_MS, () => {
        if (!painted) giveUp();
      });
      after(GL_BREAK_MAX_MS * Math.max(1, pace), finish);
      return true;
    };

    const leave = () => {
      if (departure.look === "flight") {
        let target = departure.to();
        // It turns to the angle it lands at on the way, the shorter way round.
        const landing = (pose: CardPose | null) => pose
          ? { ...pose, angleDeg: rest.angleDeg + ((pose.angleDeg - rest.angleDeg + 540) % 360) - 180 }
          : { ...rest, w: rest.w * 0.8, h: rest.h * 0.8 };
        const to = landing(target);
        const timing = { duration: (target ? QUIET_REMOVAL_FLIGHT_MS : QUIET_REMOVAL_BOX_MS) * pace, easing: "ease-in-out" };
        const cardFrom = { transform: placed(rest) };
        const labelFrom = { transform: labelAt(rest) };
        const cardFlight = animate(card, [cardFrom, { transform: placed(to) }], timing);
        const labelFlight = animate(label, [labelFrom, { transform: labelAt(to) }], timing);
        if (departure.follow) {
          // Like a board return, aim at the live card as its fan settles. Keep the current
          // animation clocks so retargeting doesn't restart the flight or move the fade.
          followFlight = guarded(() => {
            if (useGameStore.getState().lastCommittedSeq < snapshotSeq) return;
            const live = departure.to();
            if (!live || (target && live.x === target.x && live.y === target.y
              && live.w === target.w && live.h === target.h && live.angleDeg === target.angleDeg)) return;
            target = live;
            const to = landing(live);
            (cardFlight.effect as KeyframeEffect).setKeyframes([cardFrom, { transform: placed(to) }]);
            (labelFlight.effect as KeyframeEffect).setKeyframes([labelFrom, { transform: labelAt(to) }]);
          });
          after(timing.duration, () => { followFlight = undefined; });
        }
        // The number rides on the card and is gone when it is.
        for (const part of [card, label]) {
          animate(part, [{ opacity: 1 }, { opacity: 1, offset: 0.6 }, { opacity: 0 }], { duration: timing.duration });
        }
        endAfter(timing.duration);
      } else if (!breakInGl()) breakClassic();
    };

    let landed = false;
    const land = () => {
      if (landed || finished) return;
      landed = true;
      // The resting pose exactly, wherever the last drawn frame was.
      card.style.transform = placed(rest);
      label.style.transform = labelAt(rest);
      label.style.opacity = "1";
      countCopy.remove();
      cancelAnimations();
      guarded(leave)();
    };
    const setOut = guarded(() => {
      if (finished || departed) return;
      depart();
      card.style.opacity = "1";
      const slide = { duration: slideMs, easing: SLIDE_EASING };
      const even = { duration: slideMs };
      animate(label, [{ transform: labelAt(from) }, { transform: labelAt(rest) }], slide);
      animate(label, [
        { opacity: 0 }, { opacity: 0, offset: labelClear }, { opacity: 1, offset: Math.min(1, labelClear + 0.15) }, { opacity: 1 },
      ], even);
      animate(countCopy, [
        { opacity: 1 }, { opacity: 1, offset: cardClear }, { opacity: 0, offset: cardClear }, { opacity: 0 },
      ], even);
      if (look) animate(card, look, even);
      animate(card, [{ transform: placed(from) }, { transform: placed(rest) }], slide).onfinish = land;
      // A tab that stops painting never finishes the movement.
      after(slideMs + FIRST_FRAME_MAX_MS, land);
    });
    // Copying the card and preparing its break can cost a frame or two; the
    // movement starts after them, so none of it is lost.
    frame = requestAnimationFrame(() => {
      frame = requestAnimationFrame(setOut);
    });
    after(PREPARE_MS + FIRST_FRAME_MAX_MS, setOut);
  })();
}
