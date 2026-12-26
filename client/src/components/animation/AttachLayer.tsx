import { cancelFrame, frame as motionFrame, visualElementStore } from "framer-motion";
import { useLayoutEffect, useRef, useState } from "react";
import { createPortal } from "react-dom";

import type { GameEvent, GameObject, GameState, ObjectId, Zone } from "../../adapter/types.ts";
import { BOARD_LAND_MS, BOARD_LAND_PRESS_MS, boardFlightFinished } from "../../animation/boardMotion.ts";
import {
  ATTACH_BELOW_MS,
  ATTACH_END_MS,
  ATTACH_FADE_FROM_MS,
  ATTACH_FADE_MS,
  ATTACH_GLOW_MS,
  ATTACH_NUDGE,
  ATTACH_NUDGE_MS,
  ATTACH_SINK_FROM_MS,
  attachedHosts,
  attachFrame,
  attachReadings,
  cutAround,
  isAttachedTo,
  leftHosts,
  type AttachFrame,
  type AttachPose,
} from "../../animation/cardAttach.ts";
import { subscribeDrawMotion } from "../../animation/cardFlightTiming.ts";
import { dropCardLanding } from "../../animation/cardLanding.ts";
import {
  animateTileParts,
  cloneTileCopy,
  detachedTileCopy,
  faceKey,
  findTurnTile,
  tileEffectPace,
  tilePaintsFace,
  TURN_PICTURE_WAIT_MS,
  turningObjects,
  type DetachedTileCopy,
  type TurningObject,
} from "../../animation/cardTurn.ts";
import { presentPowerToughnessChanged } from "../../animation/choreography/powerToughnessChanged.ts";
import { holdFlightVeil } from "../../animation/presenters/flightVeilHold.ts";
import { stackCardPose } from "../../animation/stackAnchor.ts";
import {
  endTileHolder,
  ownTile,
  releaseTile,
  tilesCoveredBefore,
  type TileOwner,
} from "../../animation/tileOwner.ts";
import { isPermanentTile, outermostTile, tileBox, tileZoom, type TileBox } from "../../animation/tilePose.ts";
import {
  ARRIVING_ATTRIBUTE,
  paintReach,
  partsBeyond,
  partShape,
  tileShape,
  type Shape,
  type TilePart,
} from "../../animation/tileShape.ts";
import { PT_GLOW_STEP_MS, type StepEffect } from "../../animation/types.ts";
import { useAnimationStore, type HeldPT } from "../../stores/animationStore.ts";
import { useGameStore } from "../../stores/gameStore.ts";
import { usePreferencesStore } from "../../stores/preferencesStore.ts";
import { visibleRect } from "../../utils/visibleRect.ts";
import { samePT } from "../../viewmodel/cardProps.ts";
import { closestPictured, coveredSeats, findPictured, picturedData, seatCoverFor, shownSurfaces, type CoveredSeat } from "../board/seatActivation.ts";
import { CardArtFallback } from "../card/CardArtFallback.tsx";
import { viewportCardPose, zoneSurface, type CardPose } from "./cardVfx/cardAnchors.ts";
import {
  paintedPermanentSnapshot,
  ResolvedAnimationImage,
  visibleAnimationImageSnapshot,
  type AnimationImageSnapshot,
} from "./ResolvedAnimationImage.tsx";

/** Cards the copy passes behind, whatever they do to each other. */
const OTHER_CARDS = "[data-permanent-card], [data-hand-card], [data-library-pile], [data-stack-entry]";
const OPPONENT_HAND_CARDS = "[data-opponent-hand-card]";
const OPPONENT_HAND_CLIP = "[data-opponent-hand-clip]";
const HAND_CARDS = `[data-hand-card], ${OPPONENT_HAND_CARDS}`;
const STACK_SINK_CARDS = `${OTHER_CARDS}, ${OPPONENT_HAND_CARDS}`;
/** How far a card's badges may reach past it. */
const BADGE_REACH_PX = 24;
const CARD_RADIUS_SHARE = 0.047;
/** Room in a copy's clip for its shadow. */
const CLIP_MARGIN_PX = 40;
/** How much of its host's size a full card ends at, so no edge of it shows. */
const HIDDEN_SCALE = 0.96;

/** One copy of the card on a screen-wide layer of its own, whose clip is in screen pixels. */
interface Mover {
  root: HTMLElement;
  card: HTMLElement;
  content: HTMLElement;
  face?: HTMLElement;
}

/** The card's own picture, as a whole card: for one that comes from off the board,
 *  and for every move on a board of full cards. */
interface Whole {
  key: number;
  snapshot: AnimationImageSnapshot;
  /** Where it is drawn: under the host and, if it stays a whole card, over it. */
  hosts: HTMLElement[];
  /** A copy of the card's old tile lies under it, to be seen while it loads. */
  overArt: boolean;
}

/** What this update does to a creature's power and toughness, shown once every
 *  attachment in `waits` has arrived on it or lifted off it. */
interface Payoff {
  id: ObjectId;
  effects: StepEffect[];
  waits: Set<Move>;
  pace: number;
  hold?: HeldPT;
  releaseHold?: () => void;
}

interface Move extends TileOwner {
  id: ObjectId;
  incarnation: number;
  host: TurningObject;
  /** For the creature it leaves, at lift-off, and the one it arrives on. */
  leaves?: Payoff;
  arrives?: Payoff;
  /** Where the card visibly came from. Without it, it only rises at its host. */
  from: CardPose | null;
  fromStack: boolean;
  opponentHandClips?: WeakMap<Element, DOMRectReadOnly>;
  /** The face the attached tile will paint. */
  face: string;
  pace: number;
  /** When the wait for pictures ends. */
  deadline: number;
  /** Under its host, and over it: "behind" is a cut, so it needs a layer of its own. */
  behind: Mover;
  front: Mover;
  whole?: Whole;
  /** The board shows full cards, which squeezes an attached one to a line: the
   *  move is a whole card of the host's size that ends out of sight behind it. */
  full: boolean;
  /** What the movers show of the tile, one each, and the size it is laid out at. */
  art?: [DetachedTileCopy, DetachedTileCopy];
  /** Whether that is the attached tile, not the one it left. */
  settled: boolean;
  /** Hides the spell's own card on the stack. */
  releaseStack?: () => void;
  parts: WeakMap<HTMLElement, TilePart[]>;
  peek?: HTMLElement;
  placed: boolean;
  landed: boolean;
  waitingForGlide?: boolean;
  width?: number;
  height?: number;
  rasterWidth?: number;
  /** Unscaled time into the move, and into the whole card's fade. */
  clock: number;
  faded: number;
  last?: number;
  glow?: HTMLElement;
  frame?: number;
  animations: Animation[];
}

/** One picture for each side of the host. Reading a tile's styles is what costs, so the second is a copy
 *  of the first and not a second reading of the tile. */
function pictureTwice(tile: HTMLElement): [DetachedTileCopy, DetachedTileCopy] {
  const art = detachedTileCopy(tile);
  return [art, { ...art, node: cloneTileCopy(art.node) }];
}

function openMover(): Mover {
  const root = document.createElement("div");
  root.className = "card-attach-layer";
  root.setAttribute("aria-hidden", "true");
  const card = document.createElement("div");
  card.className = "card-attach-card";
  const content = document.createElement("div");
  content.className = "card-attach-content";
  card.append(content);
  root.append(card);
  document.body.append(root);
  return { root, card, content };
}

/** The spot on screen a card leaves, if the viewer sees it there. */
function visibleTile(tile: HTMLElement | null): HTMLElement | null {
  if (!tile || tile.classList.contains("invisible")) return null;
  const { width, height } = visibleRect(tile, undefined, picturedData(tile) ? closestPictured : undefined);
  return width > 0 && height > 0 ? tile : null;
}

/** The tile's geometry comes from the picture even if React has rebuilt its live element. */
function picturedTile(cover: CoveredSeat, { id, incarnation }: TurningObject): HTMLElement | null {
  const copy = findPictured(cover, `[data-permanent-card="${id}"][data-object-incarnation="${incarnation}"]`)[0]?.copy
    ?? findPictured(cover, `[data-permanent-card][data-grouped-occurrences~="${id}:${incarnation}"]`)[0]?.copy;
  return copy instanceof HTMLElement ? copy : null;
}

/** Where the card stood before this update brought it onto the battlefield. */
function entryPose(before: GameObject, events: readonly GameEvent[]): CardPose | null {
  const zone = events.reduce<Zone | null>((from, event) =>
    event.type === "ZoneChanged" && event.data.object_id === before.id && event.data.to === "Battlefield"
      ? event.data.from : from, null);
  if (!zone || zone !== before.zone) return null;
  return zone === "Stack" ? stackCardPose(before.id) : viewportCardPose(zoneSurface(zone, before.id, before.owner));
}

/** Snap the live tile to its new host before the copy measures where to land. */
function endLayoutGlide(tile: HTMLElement): boolean {
  const projection = visualElementStore.get(tile)?.projection as
    { pendingAnimation?: Parameters<typeof cancelFrame>[0]; currentAnimation?: { complete(): void };
      mixTargetDelta?: (progress: number) => void; finishAnimation(): void } | undefined;
  if (!projection || (!projection.pendingAnimation && !projection.currentAnimation)) return false;
  if (projection.pendingAnimation) {
    cancelFrame(projection.pendingAnimation);
    projection.pendingAnimation = undefined;
    // The layout track runs from 0 to 1000. This one has no controls yet.
    projection.mixTargetDelta?.(1000);
    projection.finishAnimation();
  } else {
    projection.currentAnimation?.complete();
  }
  return true;
}

/**
 * Plays an attach after the update commits: the real tile is in its place from
 * the start, unseen until the copy has shown itself and sunk behind the host.
 */
export function AttachLayer() {
  const events = useGameStore((s) => s.events);
  const gameState = useGameStore((s) => s.gameState);
  const [wholes, setWholes] = useState<Whole[]>([]);
  const pictured = useRef(new Set<string>());
  const place = useRef<() => void>(() => {});
  const verify = useRef<() => void>(() => {});

  useLayoutEffect(() => {
    const ready = pictured.current;
    const moves = new Map<ObjectId, Move>();
    const payoffs = new Map<ObjectId, Payoff>();
    let numbers = new AbortController();
    let keys = 0;

    const sync = () => setWholes([...moves.values()].flatMap(({ whole }) => whole ?? []));
    const wholeReady = ({ key, hosts }: Whole) => hosts.every((_, index) => ready.has(`${key}:${index}`));
    const dropWhole = (move: Move) => {
      if (!move.whole) return;
      for (const [index, host] of move.whole.hosts.entries()) {
        ready.delete(`${move.whole.key}:${index}`);
        host.remove();
      }
      move.whole = undefined;
      if (move.fromStack) {
        if (move.behind.face) move.behind.face.style.opacity = "1";
        if (move.front.face) move.front.face.style.opacity = "1";
      }
      sync();
    };
    /** Shows the creature's new power and toughness, with their number and glow unless they are out of date. */
    const pay = (payoff: Payoff, timely = true) => {
      if (payoffs.get(payoff.id) !== payoff) return;
      payoffs.delete(payoff.id);
      payoff.releaseHold?.();
      if (!timely) return;
      for (const effect of payoff.effects) {
        presentPowerToughnessChanged(effect, {
          presentationLifetime: numbers.signal, stepEffects: payoff.effects, owningStepMs: PT_GLOW_STEP_MS,
          pace: payoff.pace, reduceMotion: false, vfxQuality: usePreferencesStore.getState().vfxQuality,
        });
      }
    };
    const payFor = (move: Move, payoff: Payoff | undefined, timely = true) => {
      if (!payoff?.waits.delete(move)) return;
      if (payoff.waits.size === 0 || !timely) pay(payoff, timely);
    };
    /** An arriving wrapper changes which parts its ancestor tiles paint. */
    const setArriving = (peek: HTMLElement | undefined, arriving: boolean) => {
      if (!peek || peek.hasAttribute(ARRIVING_ATTRIBUTE) === arriving) return;
      peek.toggleAttribute(ARRIVING_ATTRIBUTE, arriving);
      let card = peek.closest<HTMLElement>("[data-permanent-card]");
      while (card) {
        for (const move of moves.values()) move.parts.delete(card);
        card = card.parentElement?.closest<HTMLElement>("[data-permanent-card]") ?? null;
      }
    };
    /** Takes the copy off the page and shows the real tile. */
    const reveal = (move: Move) => {
      move.behind.root.remove();
      move.front.root.remove();
      setArriving(move.peek, false);
      move.peek = undefined;
      move.releaseStack?.();
      move.releaseStack = undefined;
      releaseTile(move);
      dropWhole(move);
    };
    /** Ends a move, finished or not. `timely`: the update it belongs to still stands. */
    const release = (move: Move, timely = true) => {
      if (moves.get(move.id) !== move) return;
      moves.delete(move.id);
      payFor(move, move.leaves, timely);
      payFor(move, move.arrives, timely);
      if (move.frame !== undefined) cancelAnimationFrame(move.frame);
      for (const animation of move.animations) animation.cancel();
      move.glow?.remove();
      reveal(move);
    };
    const releaseAll = () => {
      for (const move of [...moves.values()]) release(move, false);
      for (const payoff of [...payoffs.values()]) pay(payoff, false);
      numbers.abort();
      numbers = new AbortController();
    };

    /** The card is in place: its host glows once and gives a little. */
    const land = (move: Move, hostTile: HTMLElement) => {
      move.landed = true;
      payFor(move, move.leaves);
      payFor(move, move.arrives);
      reveal(move);
      // Another effect on the host, or another attachment's glow, is enough.
      if (typeof hostTile.animate !== "function" || !ownTile(move, hostTile, true)) {
        release(move);
        return;
      }
      const glow = document.createElement("div");
      glow.className = "card-attach-glow";
      glow.setAttribute("aria-hidden", "true");
      hostTile.append(glow);
      move.glow = glow;
      const fade = glow.animate([{ opacity: 1 }, { opacity: 0 }], {
        duration: ATTACH_GLOW_MS * move.pace, easing: "ease-out", fill: "forwards",
      });
      move.animations = [
        ...animateTileParts(hostTile, "scale", ["1", ATTACH_NUDGE, "1"], {
          duration: ATTACH_NUDGE_MS * move.pace, easing: "ease-out",
        }),
        fade,
      ];
      fade.onfinish = () => release(move);
    };

    /**
     * Whether the move may go on: its cards still stand on the board, and the
     * real tile is held and unseen, also when React has rebuilt it.
     */
    const check = (move: Move): HTMLElement | null => {
      const hostTile = findTurnTile(move.host);
      if (move.landed) {
        if (!hostTile || hostTile !== move.tile) release(move);
        return null;
      }
      const tile = findTurnTile(move);
      if (tile !== move.tile) releaseTile(move);
      if (!tile || !hostTile?.contains(tile) || !ownTile(move, tile)) {
        release(move);
        return null;
      }
      const peek = tile.closest<HTMLElement>("[data-attach-peek]") ?? tile;
      if (peek !== move.peek) setArriving(move.peek, false);
      move.peek = peek;
      setArriving(peek, true);
      return hostTile;
    };
    verify.current = () => {
      for (const move of [...moves.values()]) if (move.placed) check(move);
    };

    const addCardShapes = (shapes: Shape[], move: Move, card: HTMLElement, box: TileBox): void => {
      shapes.push(tileShape(box, tileZoom(card), paintReach(window.getComputedStyle(card))));
      let parts = move.parts.get(card);
      if (!parts) move.parts.set(card, parts = partsBeyond(card, box));
      for (const part of parts) {
        const shape = partShape(part);
        if (shape) shapes.push(shape);
      }
    };
    /** What of the cards around `at` the copy must stay behind. */
    const addCoverAround = (shapes: Shape[], move: Move, host: HTMLElement, at: AttachPose, cards: string, seats: readonly CoveredSeat[]) => {
      const id = String(move.id);
      for (const { shown: card } of shownSurfaces(cards, seats).showing) {
        if (!(card instanceof HTMLElement)) continue;
        // What hangs on another card is among that card's own parts.
        if (host.contains(card) || (card.parentElement && closestPictured(card.parentElement, "[data-permanent-card]"))
          || card.dataset.stackEntry === id) continue;
        const { left, top, right, bottom, width, height } = card.getBoundingClientRect();
        const distance = Math.hypot(left + width / 2 - at.x, top + height / 2 - at.y);
        if (!(width > 0) || !(distance < at.w + Math.hypot(width, height) / 2 + BADGE_REACH_PX)
          || window.getComputedStyle(card).visibility === "hidden") continue;
        if (isPermanentTile(card)) {
          addCardShapes(shapes, move, card, tileBox(card));
        } else {
          const strip = move.opponentHandClips && card.matches(OPPONENT_HAND_CARDS)
            ? card.closest(OPPONENT_HAND_CLIP) : null;
          const clip = strip && move.opponentHandClips?.get(strip);
          if (clip && (left < clip.left || top < clip.top || right > clip.right || bottom > clip.bottom)) {
            const x0 = Math.max(left, clip.left);
            const y0 = Math.max(top, clip.top);
            const x1 = Math.min(right, clip.right);
            const y1 = Math.min(bottom, clip.bottom);
            if (x1 > x0 && y1 > y0) {
              shapes.push({ x: (x0 + x1) / 2, y: (y0 + y1) / 2, w: x1 - x0, h: y1 - y0, angleDeg: 0, radius: 0 });
            }
            continue;
          }
          const pose = viewportCardPose(card);
          if (pose) shapes.push({ ...pose, radius: pose.w * CARD_RADIUS_SHARE });
        }
      }
    };

    const clipFor = (move: Move, outer: HTMLElement, pose: AttachPose, width: number, height: number,
      seats: readonly CoveredSeat[], host?: TileBox, cards = OTHER_CARDS) => {
      const cover: Shape[] = [];
      if (host) addCardShapes(cover, move, outer, host);
      addCoverAround(cover, move, outer, pose, cards, seats);
      // Include the whole card, its shadow and the parts around the tile.
      const reach = Math.max(pose.w, (pose.w * height) / width) * 1.2 + CLIP_MARGIN_PX;
      return cutAround(pose, reach, cover);
    };

    const sizeMover = (mover: Mover, width: number, height: number, rasterWidth: number, artWidth?: number) => {
      const scale = rasterWidth / width;
      mover.card.style.width = `${rasterWidth}px`;
      mover.card.style.height = `${height * scale}px`;
      mover.content.style.width = `${width}px`;
      mover.content.style.height = `${height}px`;
      mover.content.style.scale = String(scale);
      if (mover.face && artWidth) mover.face.style.scale = String(width / artWidth);
    };

    const draw = (mover: Mover, shown: AttachFrame["front"], width: number, height: number, clip: string, opacity?: number) => {
      mover.root.style.visibility = shown ? "visible" : "";
      if (!shown) return;
      const { pose: { x, y, w, angleDeg } } = shown;
      mover.card.style.opacity = String(opacity ?? shown.opacity);
      mover.card.style.transform = `translate(${x - width / 2}px, ${y - height / 2}px) rotate(${angleDeg}deg) scale(${w / width})`;
      mover.root.style.clipPath = clip;
    };

    const showArt = (move: Move, art: [DetachedTileCopy, DetachedTileCopy]) => {
      move.art = art;
      for (const [index, mover] of [move.behind, move.front].entries()) {
        const { node, width, height } = art[index];
        const face = document.createElement("div");
        face.className = "card-attach-face";
        face.style.width = `${width}px`;
        face.style.height = `${height}px`;
        if (move.fromStack && move.whole) face.style.opacity = "0";
        face.append(node);
        mover.face?.remove();
        mover.face = face;
        // Under the whole card until the picture changes.
        mover.content.prepend(face);
      }
    };

    /** Waits below for the tile's art and in front of the host for a place to sink. */
    const advance = (move: Move, now: number, waitingForTile: boolean) => {
      const passed = move.last === undefined ? 0 : (now - move.last) / move.pace;
      move.last = now;
      if (!move.fromStack && !move.full && move.whole && move.art && move.clock >= ATTACH_FADE_FROM_MS) move.faded += passed;
      const waits = !move.full && (!move.art || (!move.fromStack && move.whole && move.faded < ATTACH_FADE_MS));
      const next = move.clock + passed;
      move.clock = Math.min(waits ? ATTACH_BELOW_MS : waitingForTile ? ATTACH_SINK_FROM_MS : ATTACH_END_MS, next);
    };

    const step = (move: Move, now: number, seats: readonly CoveredSeat[]) => {
      const hostTile = check(move);
      if (!hostTile || move.waitingForGlide) return;
      const tile = move.tile!;
      const cover = seatCoverFor(hostTile, seats);
      const shownHost = cover ? picturedTile(cover, move.host) : hostTile;
      if (!shownHost) {
        if (move.last !== undefined) move.last = now;
        return;
      }
      const destination = cover ? picturedTile(cover, move) : tile;
      // The same card can be in the picture at its old spot, outside the new host.
      const waitingForTile = !!cover && (!destination || destination === shownHost || !shownHost.contains(destination));
      if (endLayoutGlide(tile)) {
        move.waitingForGlide = true;
        motionFrame.postRender(() => { move.waitingForGlide = false; });
        return;
      }
      const expired = now >= move.deadline;
      // A full card's attached tile is a line that never loads its picture.
      const painted = move.full || tilePaintsFace(tile, move.face);
      // A new tile is only a name until its picture has decoded.
      // The tile it left can be much smaller, and would look coarse at the new size.
      if (!move.full && !move.settled && (painted || (expired && !move.art))) {
        // The copy takes some of its look from the tile's styles, so not while they hide it.
        move.peek?.removeAttribute(ARRIVING_ATTRIBUTE);
        showArt(move, pictureTwice(tile));
        move.peek?.setAttribute(ARRIVING_ATTRIBUTE, "");
        move.settled = true;
      }
      if (move.last === undefined) {
        const loaded = move.whole !== undefined && wholeReady(move.whole);
        const pictureReady = move.full ? loaded || move.art !== undefined : move.whole ? loaded : move.art !== undefined;
        if (!pictureReady && !expired) return;
        if (move.fromStack) {
          // Capture the strips once so hand masking only reads live card geometry.
          move.opponentHandClips = new WeakMap();
          for (const strip of document.querySelectorAll(OPPONENT_HAND_CLIP)) {
            move.opponentHandClips.set(strip, strip.getBoundingClientRect());
          }
        }
        if (move.whole && (pictureReady || move.full)) move.releaseStack = holdFlightVeil(move.id, "Stack");
        else if (move.whole) {
          dropWhole(move);
          move.from = null;
        }
        if (!move.from) move.clock = ATTACH_BELOW_MS;
        payFor(move, move.leaves);
      }
      advance(move, now, waitingForTile);

      const outer = outermostTile(shownHost);
      const outerBox = tileBox(outer);
      const host = move.full || shownHost === outer ? outerBox : tileBox(shownHost);
      const end = move.full ? { ...host, w: host.w * HIDDEN_SCALE, h: host.h * HIDDEN_SCALE }
        : destination && !waitingForTile ? tileBox(destination) : host;
      const { behind, front } = attachFrame(move.from, host, end, move.clock);
      const width = move.full ? outer.offsetWidth : move.art?.[0].width ?? tile.offsetWidth;
      const height = move.full ? outer.offsetHeight : move.art?.[0].height ?? tile.offsetHeight;
      // The untransformed compositor layer covers the larger endpoint at native
      // resolution. Grow it only if live board geometry needs a larger backing.
      const rasterWidth = Math.max(move.rasterWidth ?? 0, width, move.from?.w ?? 0, end.w);
      // Both hands can paint below the body-mounted flight. Mask board cards
      // only on the copy sinking into the attachment strip.
      const approaches = move.fromStack && !front;
      const sinkCover = move.fromStack ? STACK_SINK_CARDS : OTHER_CARDS;
      const behindClip = behind ? clipFor(move, outer, behind.pose, width, height, seats,
        approaches ? undefined : outerBox, approaches ? HAND_CARDS : sinkCover) : "";
      const frontClip = front ? clipFor(move, outer, front.pose, width, height, seats,
        undefined, move.fromStack ? HAND_CARDS : OTHER_CARDS) : "";
      // The attached tile is part of its host, and as pale.
      const opacity = behind && front ? Number(window.getComputedStyle(outer).opacity || 1) : 1;
      if (width !== move.width || height !== move.height || rasterWidth !== move.rasterWidth) {
        const artWidth = move.full ? move.art?.[0].width : undefined;
        sizeMover(move.behind, width, height, rasterWidth, artWidth);
        sizeMover(move.front, width, height, rasterWidth, artWidth);
        move.width = width;
        move.height = height;
        move.rasterWidth = rasterWidth;
      }
      const rasterHeight = height * (rasterWidth / width);
      // Keep the stack picture in its original raster backing through the rise.
      // Only the two-sided sink needs the second copy.
      const riseOnFlightLayer = move.fromStack && !move.full && !behind;
      draw(move.behind, riseOnFlightLayer ? front : behind, rasterWidth, rasterHeight,
        riseOnFlightLayer ? frontClip : behindClip, riseOnFlightLayer ? undefined : opacity);
      draw(move.front, riseOnFlightLayer ? null : front, rasterWidth, rasterHeight, frontClip);
      const hosts = move.whole?.hosts;
      if (hosts && move.fromStack && !move.full) {
        const landedPicture = move.art !== undefined && boardFlightFinished(move.clock, BOARD_LAND_MS, BOARD_LAND_PRESS_MS);
        if (landedPicture && hosts[0].style.opacity !== "0") {
          hosts[0].style.opacity = "0";
          move.behind.face!.style.opacity = "1";
          move.front.face!.style.opacity = "1";
        }
      } else if (hosts) {
        const fade = String(1 - Math.min(1, move.faded / ATTACH_FADE_MS));
        for (const shown of hosts) shown.style.opacity = fade;
        // Behind its host for good, a shadow would still show round it.
        hosts[0].style.boxShadow = move.full && front ? "none" : "";
      }

      if (move.clock >= ATTACH_END_MS && (painted || expired)) land(move, hostTile);
    };

    const placeMove = (move: Move, seats: readonly CoveredSeat[]) => {
      const hostTile = findTurnTile(move.host);
      const tile = findTurnTile(move);
      if (!hostTile || hostTile.classList.contains("invisible") || tile?.classList.contains("invisible")) {
        release(move);
        return;
      }
      const cover = seatCoverFor(hostTile, seats);
      const shownHost = cover ? picturedTile(cover, move.host) : hostTile;
      // Behind a "+N" count, offscreen, or without a permitted full-card face,
      // only the glow plays. Wait if a still picture would hide it too.
      const glowOnly = !tile || (move.full && !move.whole) || (shownHost && !visibleTile(shownHost));
      if (glowOnly && cover) {
        if (tile) check(move);
        return;
      }
      move.placed = true;
      if (glowOnly) land(move, hostTile);
      else check(move);
    };

    const watch = (move: Move) => {
      const frame = () => {
        if (move.landed) check(move);
        else {
          const seats = coveredSeats();
          if (!move.placed) placeMove(move, seats);
          if (move.placed && !move.landed && moves.get(move.id) === move) step(move, performance.now(), seats);
        }
        if (moves.get(move.id) === move) move.frame = requestAnimationFrame(frame);
      };
      move.frame = requestAnimationFrame(frame);
    };

    place.current = () => {
      const seats = moves.size > 0 ? coveredSeats() : [];
      for (const move of [...moves.values()]) {
        if (move.frame !== undefined) continue;
        placeMove(move, seats);
        if (moves.get(move.id) === move) watch(move);
      }
      // No card moves for these: its tile was busy, or it turns over instead.
      for (const payoff of [...payoffs.values()]) if (payoff.waits.size === 0) pay(payoff);
    };

    /** Takes the card's place and look from the board as it was. */
    const capture = (before: GameState, after: GameState, id: ObjectId, hostId: ObjectId, pace: number, news: readonly GameEvent[]) => {
      const old = before.objects[id];
      const object = after.objects[id];
      const full = usePreferencesStore.getState().battlefieldCardDisplay !== "art_crop";
      const departure = { id, incarnation: old?.incarnation ?? 0 };
      const found = old?.zone === "Battlefield" ? findTurnTile(departure) : null;
      const cover = found && seatCoverFor(found, coveredSeats());
      const shownDeparture = cover ? picturedTile(cover, departure) : found;
      // An attached full card is out of sight behind its host: it comes out from there.
      const tile = found && full ? outermostTile(found) : found;
      const shown = visibleTile(shownDeparture && full ? outermostTile(shownDeparture) : shownDeparture);
      const entering = old && old.zone !== "Battlefield" && !old.face_down && !object.face_down && old.name
        ? visibleAnimationImageSnapshot(old) : null;
      const snapshot = full ? paintedPermanentSnapshot(object) : entering;
      const from = shown ? tileBox(shown) : old && snapshot && entryPose(old, news);
      const fromStack = from !== null && old?.zone === "Stack";
      const move: Move = {
        id, incarnation: object.incarnation ?? 0,
        host: { id: hostId, incarnation: after.objects[hostId].incarnation ?? 0 },
        from, fromStack, full, face: faceKey(object), pace, deadline: performance.now() + TURN_PICTURE_WAIT_MS,
        behind: openMover(), front: openMover(), parts: new WeakMap(),
        tile: null, settled: false, placed: false, landed: false, clock: 0, faded: 0, animations: [], end: () => release(move),
      };
      if (shown && tile && (!full || tile === found) && tilePaintsFace(tile, move.face)) {
        showArt(move, pictureTwice(tile));
      }
      if (snapshot && (full || from)) {
        const hosts = (full ? [move.behind, move.front] : [move.behind]).map((mover) => {
          const host = document.createElement("div");
          host.className = "card-attach-whole";
          if (fromStack && !full) host.style.opacity = "1";
          mover.content.append(host);
          return host;
        });
        move.whole = { key: ++keys, snapshot, hosts, overArt: move.art !== undefined };
      }
      moves.set(id, move);
      // The board's own arrival would fly the same card a second time.
      dropCardLanding(id);
      return move;
    };

    const unsubscribeGame = useGameStore.subscribe((next, previous) => {
      const covered = tilesCoveredBefore(next);
      if (next.gameSessionGeneration !== previous.gameSessionGeneration
        || next.rewindCount !== previous.rewindCount
        || (next.pendingUndoId !== previous.pendingUndoId && next.pendingUndoId !== null)) {
        releaseAll();
        return;
      }
      const before = previous.gameState;
      const after = next.gameState;
      const published = next.events !== previous.events && next.eventsPresented && next.pendingUndoId === null;
      const hosts = published && after ? attachedHosts(next.events, after) : new Map<ObjectId, ObjectId>();
      const moving = new Set([...moves.values()].flatMap(({ id, landed }) => (landed ? [] : [id])));
      if (after !== before) {
        for (const move of [...moves.values()]) {
          const object = after?.objects[move.id];
          if (!after || hosts.has(move.id) || !isAttachedTo(after, move.id, move.host.id)
            || (object?.incarnation ?? 0) !== move.incarnation || faceKey(object!) !== move.face
            || (after.objects[move.host.id].incarnation ?? 0) !== move.host.incarnation) release(move, false);
        }
        // Another change to the creature shows at once, so this one no longer waits.
        for (const payoff of [...payoffs.values()]) {
          const now = after?.objects[payoff.id];
          if (payoff.hold && !(now && samePT(now, payoff.hold.committed))) pay(payoff);
        }
      }
      const pace = tileEffectPace();
      if (!before || !after || hosts.size === 0 || pace === null) return;
      for (const [id, events] of attachReadings(next.events, after)) {
        const earlier = payoffs.get(id);
        if (earlier) pay(earlier);
        payoffs.set(id, { id, effects: events.map((event) => ({ event, duration: PT_GLOW_STEP_MS })), waits: new Set(), pace });
      }
      const left = leftHosts(next.events, hosts);
      const changing = new Set(turningObjects(before, after, next.events).map(({ id }) => id));
      for (const event of next.events) {
        if (event.type === "Melded") changing.add(event.data.object_id);
      }
      for (const [id, hostId] of hosts) {
        // Its new face or its meld is what the tile shows.
        if (changing.has(id)) continue;
        const tile = findTurnTile({ id, incarnation: before.objects[id]?.incarnation ?? 0 });
        // A second effect on a held tile ends the first and just shows the card.
        if (moving.has(id) || (tile && covered.has(tile))) {
          if (tile) endTileHolder(tile);
          continue;
        }
        const move = capture(before, after, id, hostId, pace, next.events);
        const from = left.get(id);
        move.leaves = from === undefined ? undefined : payoffs.get(from);
        move.arrives = payoffs.get(hostId);
        move.leaves?.waits.add(move);
        move.arrives?.waits.add(move);
      }
      for (const payoff of payoffs.values()) {
        const [shown, committed] = [before.objects[payoff.id], after.objects[payoff.id]];
        if (payoff.waits.size === 0 || payoff.hold || !shown || !committed || samePT(shown, committed)
          || (shown.incarnation ?? 0) !== (committed.incarnation ?? 0)) continue;
        payoff.hold = { shown, committed };
        payoff.releaseHold = useAnimationStore.getState().holdPT(payoff.id, payoff.hold);
      }
      sync();
    });

    const stopIfStill = () => {
      if (tileEffectPace() === null) releaseAll();
    };
    const unsubscribePreferences = usePreferencesStore.subscribe((next, previous) => {
      // The move was made for the other kind of tile.
      if (next.battlefieldCardDisplay !== previous.battlefieldCardDisplay) releaseAll();
      else stopIfStill();
    });
    const unsubscribeMotion = subscribeDrawMotion(stopIfStill);
    document.addEventListener("visibilitychange", stopIfStill);

    return () => {
      unsubscribeGame();
      unsubscribePreferences();
      unsubscribeMotion();
      document.removeEventListener("visibilitychange", stopIfStill);
      releaseAll();
    };
  }, []);

  // Both run in the commit that repainted the tiles, before the browser shows it.
  useLayoutEffect(() => place.current(), [events]);
  useLayoutEffect(() => verify.current(), [gameState]);

  return wholes.flatMap(({ key, snapshot, hosts, overArt }) => hosts.map((host, index) => {
    const text = overArt ? null : <CardArtFallback name={snapshot.cardName} className="absolute inset-0 h-full w-full" />;
    const shown = () => pictured.current.add(`${key}:${index}`);
    return createPortal(
      <ResolvedAnimationImage
        snapshot={snapshot}
        size="normal"
        alt=""
        draggable={false}
        fallback={text}
        decodingFallback={text}
        onReady={shown}
        onExhausted={shown}
      />,
      host,
      `${key}:${index}`,
    );
  }));
}
