/**
 * A card that transforms or is turned face up turns over on its board tile:
 * what the tile painted before the update closes edge-on, and the tile's new
 * face opens from the other side.
 */
import type { GameEvent, GameObject, GameState, ObjectId } from "../adapter/types.ts";
import { cardImageLookup, tokenFiltersForObject } from "../services/cardImageLookup.ts";
import { combatCardCopy } from "../components/animation/CardSlamAnimation.tsx";
import { usePreferencesStore, type BattlefieldCardDisplay } from "../stores/preferencesStore.ts";
import { skipsDrawMotion } from "./cardFlightTiming.ts";
import { tileZoom } from "./tilePose.ts";

export const TURN_CLOSE_MS = 170;
export const TURN_OPEN_MS = 190;
/** The longest the old side waits for the new picture, in real time. */
export const TURN_PICTURE_WAIT_MS = 1500;
const LIFT = "1.08";
const PERSPECTIVE = "700px";

export const TURN_COPY_CLASS = "card-turn-copy";
/** Set on a tile while the copy lies over it; `index.css` hides what it covers. */
export const TURNING_ATTRIBUTE = "data-card-turning";
/** What the player may do with the card now, and what is chosen or attacked: a
 *  direct part of the tile that `PermanentCard` marks. It is about the card on
 *  the board, not the face, so no copy holds it, and it neither hides nor turns. */
const LIVE_MARK = "[data-live-mark]";
/** A turning tile whose face has marks sticking out past it at rest: `index.css`
 *  grows its click area over them. */
export const TURN_OVERHANG_ATTRIBUTE = "data-card-turn-overhang";
/** Parts that stand still while the card turns and lifts: other cards, each with a
 *  tile of its own to click and turn, the attack arrow and the live marks. */
const STILL_PARTS = `[data-attach-peek], [data-exile-ghost], [data-attack-arrow], ${LIVE_MARK}`;
/** The face's own marks that can sit past the tile's edges at rest. */
const OVERHANG_MARKS = `[data-permanent-pt], [data-loyalty-badge], [data-card-devotion]`;
/** Parts that stay live, so no copy holds them. The three rules in `index.css` that
 *  hide a tile's parts leave out all of these. A tap's flash is a wash over the
 *  card's face, so it turns with it. */
export const LIVE_PARTS = `${STILL_PARTS}, [data-tap-flash]`;
/** Keyword and status markers: styles that name their place in the tile, and
 *  measured fits in data attributes, decide how they look. */
const MARKERS = ".permanent-keyword-trigger, .counted-keyword-strip, .permanent-status-lane";
export const TURN_RING_CLASS = "card-turn-ring";
/** Set on a tile while its parts turn. Its ring paints its shadow and outline, and
 *  `index.css` stops the tile's own box from painting them and keeps its click area
 *  at rest: every point picks the card it picks before and after the turn. */
export const RING_ATTRIBUTE = "data-card-turn-ring";
/** Marks a tile that something else paints for. Unlike a veiled one it takes hits. */
export const UNPAINTED_ATTRIBUTE = "data-tile-unpainted";
/** Marks a tile whose picture still slides in from a meld; see `copyTileFace`. */
export const LANDING_ATTRIBUTE = "data-tile-landing";
export const TURN_CANVAS_CLASS = "card-turn-canvas";

export interface TurningObject {
  id: ObjectId;
  incarnation: number;
}

/** What the board tile shows of an object. Equal keys paint the same face. */
export function faceKey(object: GameObject): string {
  if (object.face_down) return "face-down";
  const { name, faceName, oracleId, faceIndex } = cardImageLookup(object);
  return JSON.stringify([name, faceName, oracleId, faceIndex]);
}

/** Whether a transform changes a face everyone may see, before and after. */
export function transformsInView(before: GameObject, after: GameObject): boolean {
  return !before.face_down && !after.face_down && faceKey(before) !== faceKey(after);
}

/** The permanents whose shown face this update turns over. */
export function turningObjects(
  before: GameState,
  after: GameState,
  events: readonly GameEvent[],
): TurningObject[] {
  const turning = new Map<ObjectId, TurningObject>();
  for (const event of events) {
    if (event.type !== "Transformed" && event.type !== "TurnedFaceUp") continue;
    const id = event.data.object_id;
    const old = before.objects[id];
    const now = after.objects[id];
    if (old?.zone !== "Battlefield" || now?.zone !== "Battlefield") continue;
    const incarnation = now.incarnation ?? 0;
    if ((old.incarnation ?? 0) !== incarnation) continue;
    if (event.type === "Transformed") {
      if (!transformsInView(old, now)) continue;
    } else {
      const { zone, incarnation: named } = event.data;
      if (!old.face_down || now.face_down) continue;
      if ((zone !== undefined && zone !== "Battlefield") || (named !== undefined && named !== incarnation)) continue;
    }
    turning.set(id, { id, incarnation });
  }
  return [...turning.values()];
}

/** The lookup the board tile will make for this object's picture. */
export function tilePictureRequest(object: GameObject, display: BattlefieldCardDisplay) {
  const { name, faceIndex, oracleId, faceName, ownerPrinting } = cardImageLookup(object);
  const isToken = object.display_source === "Token";
  const size: "art_crop" | "normal" | "small" =
    display === "art_crop" ? (isToken ? "normal" : "art_crop") : "small";
  return {
    cardName: name,
    options: {
      size,
      faceIndex,
      isToken,
      tokenFilters: isToken ? tokenFiltersForObject(object) : undefined,
      // The full-card tile passes the ref for any object; art crop for tokens only.
      tokenImageRef: display === "art_crop" && !isToken ? undefined : object.token_image_ref,
      oracleId,
      faceName,
      ownerPrinting,
    },
  };
}

export type TilePictureRequest = ReturnType<typeof tilePictureRequest>;

/** What a tile effect's times are multiplied by, or null when nothing may play now. */
export function tileEffectPace(): number | null {
  const { animationSpeedMultiplier, pacingMultipliers } = usePreferencesStore.getState();
  const pace = animationSpeedMultiplier * pacingMultipliers.effects;
  return !(pace > 0) || skipsDrawMotion() || document.visibilityState === "hidden" ? null : pace;
}

/** How long one turn's halves last, or null when nothing may turn now. */
export function turnTiming(): { closeMs: number; openMs: number } | null {
  const pace = tileEffectPace();
  return pace === null ? null : { closeMs: TURN_CLOSE_MS * pace, openMs: TURN_OPEN_MS * pace };
}

/** The object's own tile, or the pile card standing in for it. */
export function findTurnTile({ id, incarnation }: TurningObject): HTMLElement | null {
  return document.querySelector<HTMLElement>(
    `[data-permanent-card="${id}"][data-object-incarnation="${incarnation}"]`,
  ) ?? document.querySelector<HTMLElement>(
    `[data-permanent-card][data-grouped-occurrences~="${id}:${incarnation}"]`,
  );
}

export function occurrenceKey({ id, incarnation }: TurningObject): string {
  return `${id}:${incarnation}`;
}

/** The occurrences under a tile: a pile's members, or its own card. */
export function tileMembers(tile: HTMLElement): string[] {
  return tile.dataset.groupedOccurrences?.split(" ")
    ?? [`${tile.dataset.permanentCard}:${tile.dataset.objectIncarnation ?? 0}`];
}

/** Holds a copied picture to the very file the original painted. A `srcset`
 *  would be chosen afresh, and could leave the copy blank behind a download. */
function pinPaintedSource(copy: HTMLImageElement, original: HTMLImageElement): void {
  const painted = original.currentSrc || original.getAttribute("src");
  if (!painted) return;
  for (const name of ["srcset", "sizes", "loading"]) copy.removeAttribute(name);
  copy.setAttribute("src", painted);
  copy.decoding = "sync";
}

/** The original's decoded pixels, painted at once: a new `img` is blank until
 *  the browser has loaded it again. The canvas is never read back. */
function paintedCopy(clone: HTMLImageElement, original: HTMLImageElement): HTMLCanvasElement | null {
  const { complete, naturalWidth, naturalHeight } = original;
  if (!complete || !(naturalWidth > 0) || !(naturalHeight > 0)) return null;
  // A `srcset` picture reports its size in CSS pixels, not the file's.
  const density = original.srcset ? window.devicePixelRatio || 1 : 1;
  const canvas = document.createElement("canvas");
  canvas.width = Math.round(naturalWidth * density);
  canvas.height = Math.round(naturalHeight * density);
  const context = canvas.getContext("2d");
  if (!context) return null;
  context.drawImage(original, 0, 0, canvas.width, canvas.height);
  canvas.className = `${clone.className} ${TURN_CANVAS_CLASS}`;
  canvas.style.cssText = clone.style.cssText;
  return canvas;
}

/** An inert picture of what the tile paints now. It reads only the DOM, so it
 *  cannot hold anything that was not already on screen. */
export function copyTileFace(tile: HTMLElement): HTMLElement {
  const copy = document.createElement("div");
  copy.className = TURN_COPY_CLASS;
  copy.setAttribute("aria-hidden", "true");
  copy.setAttribute("inert", "");
  // Markers are copied in pixels, so they keep a box of the tile's size as it is now.
  const markers = document.createElement("div");
  markers.className = "card-turn-markers";
  markers.style.width = `${tile.offsetWidth}px`;
  markers.style.height = `${tile.offsetHeight}px`;
  for (const child of tile.children) {
    if (child.matches(LIVE_PARTS) || child.classList.contains(TURN_COPY_CLASS)
      || child.classList.contains(TURN_RING_CLASS) || child.classList.contains("card-attach-glow")) continue;
    if (child instanceof HTMLElement && child.matches(MARKERS)) {
      const marker = combatCardCopy(child);
      // Hidden with the tile or the forge that shows the copy, like the rest of it.
      for (const part of [marker, ...marker.querySelectorAll<HTMLElement>("*")]) part.style.removeProperty("visibility");
      markers.append(marker);
      continue;
    }
    let clone = child.cloneNode(true) as Element;
    const originals = [child, ...child.querySelectorAll("*")];
    for (const [index, element] of [clone, ...clone.querySelectorAll("*")].entries()) {
      for (const { name } of [...element.attributes]) {
        // The foil layers over a picture are styled by their data attributes.
        if (name === "data-card-foil" || name === "data-foil-motion") continue;
        if (name === "id" || name.startsWith("data-")) element.removeAttribute(name);
      }
      if (!(element instanceof HTMLImageElement)) continue;
      const original = originals[index] as HTMLImageElement;
      const canvas = paintedCopy(element, original);
      if (!canvas) pinPaintedSource(element, original);
      else if (element === clone) clone = canvas;
      else element.replaceWith(canvas);
    }
    copy.append(clone);
  }
  copy.append(markers);
  return copy;
}

/** A second copy of a pile's old side, for a card that left it. A cloned canvas
 *  is blank, so its pixels are painted again. */
export function cloneTileCopy(copy: HTMLElement): HTMLElement {
  const clone = copy.cloneNode(true) as HTMLElement;
  const painted = copy.querySelectorAll<HTMLCanvasElement>(`.${TURN_CANVAS_CLASS}`);
  for (const [index, canvas] of [...clone.querySelectorAll<HTMLCanvasElement>(`.${TURN_CANVAS_CLASS}`)].entries()) {
    canvas.getContext("2d")?.drawImage(painted[index], 0, 0);
  }
  return clone;
}

/** Sizes the copied markers to the tile the copy lies on: another row's tiles
 *  can be larger or smaller than the one it was taken from. */
export function fitMarkers(copy: HTMLElement, tile: HTMLElement): void {
  const markers = copy.querySelector<HTMLElement>(".card-turn-markers");
  const width = Number.parseFloat(markers?.style.width ?? "");
  if (markers && width > 0) markers.style.scale = `${tile.offsetWidth / width}`;
}

/**
 * Gives the ring what the tile's own box would paint now: its glow and outline
 * come from animations on the tile, which only the tile's computed style knows.
 */
export function mirrorTilePaint(tile: HTMLElement, ring: HTMLElement): void {
  tile.removeAttribute(RING_ATTRIBUTE);
  const paint = window.getComputedStyle(tile);
  for (const name of ["boxShadow", "outlineStyle", "outlineColor", "outlineWidth", "outlineOffset", "borderRadius"] as const) {
    ring.style[name] = paint[name];
  }
  tile.setAttribute(RING_ATTRIBUTE, "");
}

/** Forgets the grown click area of a tile. */
export function dropOverhangHits(tile: HTMLElement): void {
  for (const { mark } of overhangs.get(tile)?.boxes ?? []) resizes?.unobserve(mark);
  overhangs.delete(tile);
  resizes?.unobserve(tile);
  tile.removeAttribute(TURN_OVERHANG_ATTRIBUTE);
  tile.style.removeProperty("--turn-hit-outset");
  tile.style.removeProperty("--turn-hit-clip");
}

/** What the grown click area was measured at, to draw it again when the tile's layout changes. */
export interface Overhang {
  layoutWidth: number;
  layoutHeight: number;
  width: number;
  height: number;
  radius: number;
  out: number;
  boxes: { left: number; top: number; width: number; height: number; mark: HTMLElement; layout: [number, number] }[];
}
const overhangs = new WeakMap<HTMLElement, Overhang>();
/** Tells of a resize once layout is done, so no frame has to force one to ask. */
let resizes: ResizeObserver | null = null;
function watchSize(tile: HTMLElement): void {
  if (typeof ResizeObserver === "undefined") return;
  resizes ??= new ResizeObserver((entries) => {
    for (const { target } of entries) {
      const tile = target.closest<HTMLElement>("[data-permanent-card]");
      if (tile) refitOverhangHits(tile);
    }
  });
  resizes.observe(tile);
}

/** An element's layout size, which its transforms leave alone. Not `offsetWidth`: that is in whole
 *  pixels, and a click area scaled by it can reach a pixel past its tile, where a touch finds it. */
function layoutSize(element: HTMLElement): [number, number] {
  const style = window.getComputedStyle(element);
  return [Number.parseFloat(style.width) || element.offsetWidth, Number.parseFloat(style.height) || element.offsetHeight];
}

/** The area grown by the largest overhang and clipped to the tile and the marks, at the scale of its layout. */
function drawOverhang(tile: HTMLElement, measured: Overhang, sx: number, sy: number): void {
  const px = (value: number) => Math.round(value * 100) / 100;
  const width = measured.width * sx;
  const height = measured.height * sy;
  const radius = px(measured.radius);
  const { out } = measured;
  // The tile's own rounded corners, then each mark, all drawn clockwise so they add up.
  const near = px(out);
  const right = px(out + width);
  const bottom = px(out + height);
  const corner = (x: number, y: number) => `A${radius} ${radius} 0 0 1 ${px(x)} ${px(y)}`;
  const face = `M${px(near + radius)} ${near}H${px(right - radius)}${corner(right, near + radius)}`
    + `V${px(bottom - radius)}${corner(right - radius, bottom)}H${px(near + radius)}${corner(near, bottom - radius)}`
    + `V${px(near + radius)}${corner(near + radius, near)}Z`;
  // A mark that sticks out keeps its overhang: it is set a fixed distance past the tile's edge.
  // Its own size is read from its layout, since its text is clamped and does not scale with the card.
  const along = (start: number, size: number, drawn: number, from: number, to: number, scale: number) =>
    start < 0 ? start : start + size > from ? to + (start + size - from) - drawn : start * scale;
  const rects = measured.boxes.map((box) => {
    const [markWidth, markHeight] = layoutSize(box.mark);
    const w = box.width * (markWidth / box.layout[0] || 1);
    const h = box.height * (markHeight / box.layout[1] || 1);
    const x = along(box.left, box.width, w, measured.width, width, sx);
    const y = along(box.top, box.height, h, measured.height, height, sy);
    return `M${px(out + x)} ${px(out + y)}h${px(w)}v${px(h)}h${px(-w)}Z`;
  });
  tile.style.setProperty("--turn-hit-outset", `${px(-out)}px`);
  tile.style.setProperty("--turn-hit-clip", `path("${face}${rects.join("")}")`);
}

/** A row may resize its cards during a turn, as when another permanent arrives: the click area goes
 *  with the tile. */
export function refitOverhangHits(tile: HTMLElement): void {
  const measured = overhangs.get(tile);
  if (!measured || !measured.layoutWidth || !measured.layoutHeight) return;
  const [layoutWidth, layoutHeight] = layoutSize(tile);
  drawOverhang(tile, measured, layoutWidth / measured.layoutWidth, layoutHeight / measured.layoutHeight);
}

/** The face's marks that lie past the tile at rest, measured while nothing of the
 *  tile is turned. Null when there are none. */
export function measureOverhang(tile: HTMLElement): Overhang | null {
  const marks = [...tile.querySelectorAll<HTMLElement>(OVERHANG_MARKS)].filter((mark) =>
    mark.closest("[data-permanent-card]") === tile
    && mark.closest(`[data-attach-peek], [data-exile-ghost], .${TURN_COPY_CLASS}`) === null);
  if (marks.length === 0) return null;
  // Their resting layout, without the tile's own tap rotation and under the board's zoom.
  const transform = tile.style.transform;
  tile.style.transform = "none";
  const tileBox = tile.getBoundingClientRect();
  // The zoom is read off the tile's own fractional layout: a wrapper's `offsetWidth` is in whole
  // pixels, and in a pile or a creature lane it is as narrow as the tile.
  const [layoutWidth, layoutHeight] = layoutSize(tile);
  const zoom = tileBox.width && layoutWidth ? tileBox.width / layoutWidth : tileZoom(tile);
  const width = tileBox.width / zoom;
  const height = tileBox.height / zoom;
  const boxes = marks.map((mark) => {
    const box = mark.getBoundingClientRect();
    return {
      left: (box.left - tileBox.left) / zoom,
      top: (box.top - tileBox.top) / zoom,
      width: box.width / zoom,
      height: box.height / zoom,
      mark,
      layout: layoutSize(mark),
    };
  });
  tile.style.transform = transform;
  const past = (box: (typeof boxes)[number]) =>
    Math.max(-box.left, -box.top, box.left + box.width - width, box.top + box.height - height);
  const over = boxes.filter((box) => box.width > 0 && box.height > 0 && past(box) > 0);
  if (over.length === 0) return null;
  return {
    layoutWidth,
    layoutHeight,
    width,
    height,
    radius: Number.parseFloat(window.getComputedStyle(tile).borderTopLeftRadius) || 0,
    out: Math.max(...over.map(past)),
    boxes: over,
  };
}

/** Keeps those marks inside the tile's click area: the area grows by the largest
 *  overhang and is clipped to the tile and the marks, so what peeks out beside them
 *  stays free. No node is added, so a press that outlasts the turn still clicks
 *  the tile. */
export function applyOverhang(tile: HTMLElement, measured: Overhang | null): void {
  dropOverhangHits(tile);
  if (!measured) return;
  overhangs.set(tile, measured);
  drawOverhang(tile, measured, 1, 1);
  refitOverhangHits(tile);
  watchSize(tile);
  for (const { mark } of measured.boxes) watchSize(mark);
  tile.setAttribute(TURN_OVERHANG_ATTRIBUTE, "");
}

/** A part of the tile that paints its glow and outline, so they turn with it. */
export function ringTile(tile: HTMLElement): HTMLElement {
  const ring = document.createElement("div");
  ring.className = TURN_RING_CLASS;
  ring.setAttribute("aria-hidden", "true");
  ring.setAttribute("inert", "");
  tile.append(ring);
  mirrorTilePaint(tile, ring);
  return ring;
}

/** A card that left its pile must not keep a status that only some of the pile had. */
export function dropPileParts(copy: HTMLElement): void {
  for (const count of copy.querySelectorAll(".permanent-status-count")) count.closest(".permanent-status-pill")?.remove();
}

/** What a tile paints now, to stand anywhere on the page. */
export interface DetachedTileCopy {
  node: HTMLElement;
  /** The tile's own layout size, which is the copy's. */
  width: number;
  height: number;
}

/** A copy of one card's tile that no longer needs the board around it. */
export function detachedTileCopy(tile: HTMLElement): DetachedTileCopy {
  const node = copyTileFace(tile);
  // One card leaves, so its copy must not carry a status only some of its pile has.
  dropPileParts(node);
  const { offsetWidth: width, offsetHeight: height } = tile;
  const paint = window.getComputedStyle(tile);
  node.style.opacity = paint.opacity;
  // Out of the board, the copy no longer inherits the board's card sizes.
  for (const name of ["--card-w", "--art-crop-w"]) node.style.setProperty(name, `${width}px`);
  for (const name of ["--card-h", "--art-crop-h"]) node.style.setProperty(name, `${height}px`);
  for (const name of ["--screen-scale", "--deco-scale"]) {
    node.style.setProperty(name, paint.getPropertyValue(name));
  }
  return { node, width, height };
}

/** Whether the tile's own card has painted this face. A copy carries no mark,
 *  and the marks of attached cards and exile ghosts are their own. */
export function tilePaintsFace(tile: HTMLElement, face: string): boolean {
  for (const card of tile.querySelectorAll<HTMLElement>("[data-painted-face]")) {
    if (card.dataset.paintedFace !== face || card.closest("[data-permanent-card]") !== tile) continue;
    const other = card.closest("[data-exile-ghost], [data-attach-peek]");
    if (other === null || !tile.contains(other)) return true;
  }
  return false;
}

/** A child's own `translate`, which `offsetLeft` and `offsetTop` leave out. */
function ownTranslate(element: HTMLElement): [number, number] {
  const [x = "0", y = "0"] = (window.getComputedStyle(element).translate || "").split(" ");
  const px = (value: string, size: number) => {
    const number = Number.parseFloat(value) || 0;
    return value.endsWith("%") ? (number / 100) * size : number;
  };
  return [px(x, element.offsetWidth), px(y, element.offsetHeight)];
}

/**
 * Animates what is inside the tile, every part around the tile's own centre,
 * but those that are not of the card's face: a target outline or an attached card
 * must not go edge-on with it.
 * The tile's box never moves, so the board's measurements stay true. A resting
 * pointer stays on the card through `RING_ATTRIBUTE`: the face turns from under it.
 * The individual `rotate` and `scale` properties compose with whatever `transform`
 * a part already has.
 */
export function animateTileParts(
  tile: HTMLElement,
  property: "rotate" | "scale",
  values: readonly string[],
  options: KeyframeAnimationOptions,
): Animation[] {
  return Array.from(tile.children).flatMap((child) => {
    if (!(child instanceof HTMLElement) || typeof child.animate !== "function" || child.matches(STILL_PARTS)) return [];
    const [x, y] = ownTranslate(child);
    // Markers undo the board's zoom: their offsets and their origin count in their own pixels.
    const zoom = (child.currentCSSZoom || 1) / (tile.currentCSSZoom || 1);
    // In shares of the part's own size where it has one, so the centre holds when a row resizes its cards mid-turn.
    const along = (length: number, size: number) => (size ? `${Math.round((length / size) * 10_000) / 100}%` : `${length}px`);
    const transformOrigin = `${along(tile.offsetWidth / 2 / zoom - child.offsetLeft - x, child.offsetWidth)} `
      + along(tile.offsetHeight / 2 / zoom - child.offsetTop - y, child.offsetHeight);
    return [child.animate(values.map((value) => ({ [property]: value, transformOrigin })), options)];
  });
}

export function liftTileParts(tile: HTMLElement, durationMs: number): Animation[] {
  return animateTileParts(tile, "scale", ["1", LIFT, "1"], { duration: durationMs, easing: "ease-in-out" });
}

/** Depth for the parts' rotation; an animation, so cancelling removes it. */
export function giveDepth(tile: HTMLElement, durationMs: number): Animation[] {
  if (typeof tile.animate !== "function") return [];
  return [tile.animate(
    [{ perspective: PERSPECTIVE }, { perspective: PERSPECTIVE }],
    { duration: durationMs },
  )];
}
