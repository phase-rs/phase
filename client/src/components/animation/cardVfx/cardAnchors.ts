import type { GameEvent, GameState, ObjectId, PlayerId, Zone } from "../../../adapter/types.ts";
import { carryFace } from "../../../animation/cardCarry.ts";
import type { PositionSnapshot } from "../../../animation/types.ts";
import { skipsDrawMotion } from "../../../animation/cardFlightTiming.ts";
import { useAnimationStore } from "../../../stores/animationStore.ts";
import { usePreferencesStore } from "../../../stores/preferencesStore.ts";
import { useUiStore } from "../../../stores/uiStore.ts";
import { selectHandArea } from "../../../hooks/useHandArea.ts";
import { isCompactHeightViewport } from "../../../hooks/useIsCompactHeight.ts";
import { getPerspectivePlayerId } from "../../../hooks/usePlayerId.ts";
import {
  DRAWER_CARD_BOX_CLASS,
  DRAWER_REORDER_BUTTON_BOX_CLASS,
  DRAWER_REORDER_STRIP_CLASS,
  drawerOrderIsEditable,
  handOrganization,
  HAND_CARD_HEIGHT_SCALE,
  handFanGeometry,
  handFanVerticalMetrics,
  MULLIGAN_REVIEW_OVERLAP,
  OPPONENT_HAND_COUNT_BADGE_CLASS,
  OPPONENT_HAND_VERTICAL_SCALE,
  opponentHandShowsCount,
  playerHandFanSizingStyle,
  SLIM_HAND_RAISE_PX,
  slimHandRestingPose,
} from "../../hand/handFanPresentation.ts";
import { organizeCards } from "../../modal/cardChoice/gridSelection.ts";
import { useGameStore } from "../../../stores/gameStore.ts";
import { CARD_SCROLLPORTS, hasUnclippedAnchor, hasVisibleCardAnchor, type PresentingBounds, scrollportClip, visibleCardFraction, visibleRect } from "../../../utils/visibleRect.ts";
import { playerStruckSelectors } from "../../../utils/objectAnchorSelector.ts";
import { resolvePileSeat } from "../../../viewmodel/gameStateView.ts";
import { pendingCastForSeat, stillPendingCastId } from "../../../viewmodel/pendingCast.ts";
import type { CardFlightRoute, FlightDestination } from "./cardFlightSpecs.ts";

/** A card's on-screen pose in canvas-local CSS px: centre, laid-out size with
 *  every ancestor scale applied, and clockwise rotation in degrees. */
export interface CardPose {
  x: number;
  y: number;
  w: number;
  h: number;
  angleDeg: number;
}

/** What a flight aims at this frame. Only an `own` node — the flying object's
 *  own surface in its destination zone — may be landed on; it also reports its
 *  accumulated `opacity` (a fading or entering container), whether its face
 *  image has `faceImagesSettled`, and for a draw whether the whole hand fan is
 *  at rest (`settled`). A `provisional` aim with no element is a
 *  remembered pose. A `hold` aim has no DOM target; the flight hovers above
 *  its source. */
export type Aim =
  | { kind: "own"; el: HTMLElement; pose: CardPose; opacity: number; faceImagesSettled: boolean; settled?: boolean }
  | { kind: "provisional"; el: HTMLElement | null; pose: CardPose }
  | { kind: "hold" };

/** A face is the `<img>` covering at least this fraction of its own node's
 *  layout box. Every surface's face covers at least 0.42 of it, while mana
 *  pips cover under 0.01. */
export const FACE_IMAGE_MIN_AREA_FRACTION = 0.25;

/** The 2D linear part of a node's own zoom and transforms: its `zoom`, then
 *  its `rotate` and `scale` properties, applied after its `transform` (CSS
 *  Transforms 2), or `null` when it has none. A 3D `rotate` (an axis and an angle) is left out. */
function nodeLinear(style: CSSStyleDeclaration): Pick<DOMMatrixReadOnly, "a" | "b" | "c" | "d"> | null {
  const { transform } = style;
  const rotate = style.getPropertyValue("rotate");
  const scale = style.getPropertyValue("scale");
  const has = (value: string) => value !== "" && value !== "none";
  const zoomText = style.getPropertyValue("zoom");
  const zoom = parseFloat(zoomText) / (zoomText.endsWith("%") ? 100 : 1) || 1;
  if (!has(transform) && !has(rotate) && !has(scale)) {
    return zoom === 1 ? null : { a: zoom, b: 0, c: 0, d: zoom };
  }
  if (!has(rotate) && !has(scale) && transform.startsWith("matrix(")) {
    const [a, b, c, d] = transform.slice(7, -1).split(",").map(Number);
    return { a: a * zoom, b: b * zoom, c: c * zoom, d: d * zoom };
  }
  let m = new DOMMatrix().scale(zoom);
  if (has(rotate) && /^-?[\d.]+deg$/.test(rotate)) m = m.rotate(parseFloat(rotate));
  if (has(scale)) {
    const [sx, sy = sx] = scale.split(" ").map(Number);
    m = m.scale(sx, sy);
  }
  return has(transform) ? m.multiply(new DOMMatrixReadOnly(transform)) : m;
}

/** Measures `el` relative to `origin` (the overlay canvas rect). The centre
 *  comes from the viewport rect; size and angle come from layout size and the
 *  accumulated zoom and the 2D linear part of every transform from `el` up
 *  to the root, so a fanned, tapped, scaled or slamming card reports its own
 *  geometry rather than its bounding box.
 *  `opacity` is the product of every node's computed opacity from `el` up. */
export function measureSurface(
  el: HTMLElement,
  origin: DOMRectReadOnly,
): { pose: CardPose; opacity: number } {
  return measureCardSurface(el, origin, { kind: "any" });
}

export function measureUnclippedCardPose(
  el: HTMLElement,
  origin: DOMRectReadOnly,
  bounds: PresentingBounds = origin,
): CardPose | null {
  return measureCardSurface(el, origin, { kind: "unclipped", bounds })?.pose ?? null;
}

/** The clip a quiet-removal hand card must show through: the viewport, and for
 *  a card in the mobile hand drawer, also the drawer's scroll grid it lies in. */
function quietRemovalHandClip(el: HTMLElement): PresentingBounds {
  const viewport = { left: 0, top: 0, right: window.innerWidth, bottom: window.innerHeight };
  const grid = isDrawerHandCard(el) ? el.closest<HTMLElement>("[data-draw-drawer-hand]") : null;
  if (!grid) return viewport;
  const box = grid.getBoundingClientRect();
  return {
    left: Math.max(viewport.left, box.left),
    top: Math.max(viewport.top, box.top),
    right: Math.min(viewport.right, box.right),
    bottom: Math.min(viewport.bottom, box.bottom),
  };
}

/** A quiet removal's departure pose: a hand card is clipped by the viewport
 *  (and, inside the mobile drawer, by its grid) and needs enough of itself
 *  visible; every other zone must fit wholly inside `bounds`. */
export function measureQuietRemovalCardPose(
  el: HTMLElement,
  origin: DOMRectReadOnly,
  from: Zone,
  bounds: PresentingBounds,
): CardPose | null {
  return from === "Hand"
    ? measureCardSurface(el, origin, { kind: "visible", clip: quietRemovalHandClip(el) })?.pose ?? null
    : measureUnclippedCardPose(el, origin, bounds);
}

type MeasuredSurface = { pose: CardPose; opacity: number };
type CardAnchorRule =
  | { kind: "any" }
  | { kind: "unclipped"; bounds: PresentingBounds }
  | { kind: "visible"; clip: PresentingBounds }
  /** Any part of the card on screen. */
  | { kind: "onScreen" };

function measureCardSurface(el: HTMLElement, origin: DOMRectReadOnly, anchor: { kind: "any" }): MeasuredSurface;
function measureCardSurface(
  el: HTMLElement, origin: DOMRectReadOnly, anchor: Exclude<CardAnchorRule, { kind: "any" }>,
): MeasuredSurface | null;
function measureCardSurface(
  el: HTMLElement,
  origin: DOMRectReadOnly,
  anchor: CardAnchorRule,
): MeasuredSurface | null {
  // Register and veil the slot, but measure the child that actually carries the
  // face of a hand or wing card. Its transform already includes the fan angle.
  const carried = el.matches("[data-hand-card], [data-zone-fan-card], [data-held-hand-card], [data-command-card]")
    ? carryFace(el) : null;
  // A hand card also slides aside inside its carry while another is reordered.
  const face = carried?.querySelector<HTMLElement>("[data-hand-card-face]")?.parentElement ?? carried;
  let rect = face?.getBoundingClientRect();
  if (face && rect?.width && rect.height) el = face;
  else rect = el.getBoundingClientRect();
  if (anchor.kind === "unclipped" && !hasUnclippedAnchor(el, anchor.bounds, rect)) return null;
  if (anchor.kind === "visible" && !hasVisibleCardAnchor(rect, anchor.clip)) return null;
  if (anchor.kind === "onScreen" && !rectOnScreen(rect)) return null;
  // Accumulated 2D linear map [[a c], [b d]]; an ancestor applies after its descendant.
  let a = 1;
  let b = 0;
  let c = 0;
  let d = 1;
  let opacity = 1;
  let selfStyle: CSSStyleDeclaration | null = null;
  for (let node: Element | null = el; node; node = node.parentElement) {
    const style = getComputedStyle(node);
    if (!selfStyle) selfStyle = style;
    // An empty value is the initial value (1), as an empty transform is `none`.
    opacity *= style.opacity === "" ? 1 : Number(style.opacity);
    const m = nodeLinear(style);
    if (!m) continue;
    [a, b, c, d] = [m.a * a + m.c * b, m.b * a + m.d * b, m.a * c + m.c * d, m.b * c + m.d * d];
  }
  let layoutW = el.offsetWidth;
  let layoutH = el.offsetHeight;
  if (selfStyle) {
    const pw = parseFloat(selfStyle.width);
    const ph = parseFloat(selfStyle.height);
    if (Number.isFinite(pw) && pw > 0) {
      if (selfStyle.boxSizing === "border-box") {
        layoutW = pw;
      } else {
        const pl = parseFloat(selfStyle.paddingLeft) || 0;
        const pr = parseFloat(selfStyle.paddingRight) || 0;
        const bl = parseFloat(selfStyle.borderLeftWidth) || 0;
        const br = parseFloat(selfStyle.borderRightWidth) || 0;
        layoutW = pw + pl + pr + bl + br;
      }
    }
    if (Number.isFinite(ph) && ph > 0) {
      if (selfStyle.boxSizing === "border-box") {
        layoutH = ph;
      } else {
        const pt = parseFloat(selfStyle.paddingTop) || 0;
        const pb = parseFloat(selfStyle.paddingBottom) || 0;
        const bt = parseFloat(selfStyle.borderTopWidth) || 0;
        const bb = parseFloat(selfStyle.borderBottomWidth) || 0;
        layoutH = ph + pt + pb + bt + bb;
      }
    }
  }
  // Some surfaces expose a viewport box before layout metrics are available.
  // Recover their untransformed dimensions from that box when the axes permit it.
  const determinant = Math.abs(a) * Math.abs(d) - Math.abs(b) * Math.abs(c);
  if ((!layoutW || !layoutH) && Math.abs(determinant) > 1e-6) {
    layoutW ||= Math.max(0, (rect.width * Math.abs(d) - rect.height * Math.abs(c)) / determinant);
    layoutH ||= Math.max(0, (rect.height * Math.abs(a) - rect.width * Math.abs(b)) / determinant);
  }
  return {
    pose: {
      x: rect.left + rect.width / 2 - origin.left,
      y: rect.top + rect.height / 2 - origin.top,
      w: layoutW * Math.hypot(a, b),
      h: layoutH * Math.hypot(c, d),
      angleDeg: (Math.atan2(b, a) * 180) / Math.PI,
    },
    opacity,
  };
}

export function measureCardPose(el: HTMLElement, origin: DOMRectReadOnly): CardPose {
  return measureSurface(el, origin).pose;
}

/** A viewport displacement in the axes CSS translate uses on `el`.
 * Translate precedes the element's own transform, so invert only ancestors. */
export function viewportVector(el: HTMLElement, x: number, y: number) {
  let a = 1, b = 0, c = 0, d = 1;
  for (let node = el.parentElement; node; node = node.parentElement) {
    const m = nodeLinear(getComputedStyle(node));
    if (m) [a, b, c, d] = [m.a * a + m.c * b, m.b * a + m.d * b, m.a * c + m.c * d, m.b * c + m.d * d];
  }
  const determinant = a * d - b * c;
  return determinant === 0
    ? { x: 0, y: 0 }
    : { x: (d * x - c * y) / determinant, y: (a * y - b * x) / determinant };
}

/** Whether `el` shows its face: it holds at least one face `<img>` (one whose
 *  layout box covers `FACE_IMAGE_MIN_AREA_FRACTION` of `el`'s) and every face
 *  `<img>` is `complete`. Layout boxes ignore transforms, so the image and its
 *  node compare in the same untransformed frame. `complete` is not painted: the
 *  first paint of a newly available image may trail it by about one decode. */
export function faceImagesSettled(el: HTMLElement): boolean {
  const faces = faceImages(el);
  return faces.length > 0 && faces.every((img) => img.complete);
}

/**
 * Every attribute an anchor selector in this module identifies a card surface
 * by, in one list. A copied surface — a lifted swing, a screenshot clone — must
 * strip all of them from its whole subtree, or a flight, tag or pile lookup
 * lands on the copy instead of the card. `id` is here for the element-id
 * lookups outside these selectors; the hover/preview markers are the pickers'
 * identity for the same reason.
 */
export const CARD_SURFACE_IDENTITY_ATTRIBUTES = [
  "data-object-id",
  "data-permanent-card",
  "data-grouped-ids",
  "data-exile-ghost",
  "data-zone-fan-card",
  "data-hand-card",
  "data-opponent-hand-card",
  "data-draw-hand-card",
  "data-library-pile",
  "data-graveyard-pile",
  "data-exile-pile",
  "data-stack-entry",
  "data-pending-cast-hold",
  "data-held-hand-card",
  "data-drawer-card",
  "data-command-card",
  "data-player-hud",
  "data-card-hover",
  "data-card-preview",
  "id",
] as const;

/** Card surfaces that can nest inside another: a permanent's attachments and
 *  the cards it holds in exile render inside its own node. Any attribute read
 *  here belongs in `CARD_SURFACE_IDENTITY_ATTRIBUTES`. */
const NESTED_SURFACES = "[data-permanent-card], [data-exile-ghost]";

/** The face `<img>`s in `el`: those whose layout box covers at least
 *  `FACE_IMAGE_MIN_AREA_FRACTION` of `el`'s, in document order, excluding the
 *  faces of card surfaces nested inside it. */
export function faceImages(el: HTMLElement): HTMLImageElement[] {
  const minArea = FACE_IMAGE_MIN_AREA_FRACTION * el.offsetWidth * el.offsetHeight;
  return [...el.querySelectorAll("img")].filter((img) => {
    const surface = img.closest(NESTED_SURFACES);
    const nested = surface !== null && surface !== el && el.contains(surface);
    return !nested && img.offsetWidth * img.offsetHeight >= minArea;
  });
}

/** The first match in document order that is laid out (non-zero width). A
 *  veiled surface is still laid out; a held or `display: none` card is not.
 *  Laid out is not the same as on screen: a collapsed stack translates its
 *  entries off its docked edge while their width stays positive, so a caller
 *  aiming at something visible must intersect the rect with its presenting
 *  frame (see `stackCardPose`). */
export function firstRendered(selector: string): HTMLElement | null {
  for (const el of document.querySelectorAll<HTMLElement>(selector)) {
    if (el.offsetWidth > 0) return el;
  }
  return null;
}

function lastRendered(selector: string): HTMLElement | null {
  const matches = [...document.querySelectorAll<HTMLElement>(selector)];
  return matches.reverse().find((el) => el.offsetWidth > 0) ?? null;
}

/** The first selector, in priority order, with a laid-out match. */
function firstRenderedOf(selectors: readonly string[]): HTMLElement | null {
  for (const selector of selectors) {
    const el = firstRendered(selector);
    if (el) return el;
  }
  return null;
}

/** The seat whose pile node holds `ownerId`'s `zone` cards: the shared pile's holder when the format shares it. */
const pileSeat = (zone: "library" | "graveyard", ownerId: PlayerId) =>
  resolvePileSeat(useGameStore.getState().gameState, zone, ownerId);

/** Permanent `id`'s card, else the collapsed group standing in for it. */
const permanentSelectors = (id: ObjectId) => [
  `[data-permanent-card="${id}"]`,
  `[data-permanent-card][data-grouped-ids~="${id}"]`,
];

// Zone-scoped anchors (the phase 1 anchor contract). The generic
// `[data-object-id]` matches one object in several zones at once.
/** Per-zone selectors in priority order. A hidden library card shows as its
 * pile, using the engine's shared-pile seat when supplied. */
const ZONE_SURFACES: Record<Zone, (id: ObjectId, ownerId: PlayerId) => readonly string[]> = {
  Hand: (id) => [`[data-pending-cast-hold="${id}"]`, `[data-held-hand-card="${id}"]`, `[data-drawer-card="${id}"]`, `[data-hand-card][data-object-id="${id}"]`, `[data-opponent-hand-card="${id}"]`],
  Library: (id, ownerId) => [
    `[data-library-pile] [data-grouped-ids~="${id}"]`,
    `[data-library-pile="${pileSeat("library", ownerId)}"]`,
  ],
  Graveyard: (id, ownerId) => [
    `[data-zone-fan-card="Graveyard"][data-object-id="${id}"]`,
    `[data-graveyard-pile="${pileSeat("graveyard", ownerId)}"][data-grouped-ids~="${id}"]`,
  ],
  // A face-down exiled card is only in its owner's pile's count.
  Exile: (id, ownerId) => [
    `[data-exile-ghost="${id}"]`,
    `[data-zone-fan-card="Exile"][data-object-id="${id}"]`,
    `[data-exile-pile="${ownerId}"]`,
  ],
  Stack: (id) => [`[data-stack-entry="${id}"]`, `[data-stack-entry][data-grouped-ids~="${id}"]`],
  Battlefield: permanentSelectors,
  Command: (id) => [`[data-command-card="${id}"]`],
};

/** Permanent `id`'s own laid-out surface, never a collapsed group's
 *  representative standing in for it: a board effect veils the node it
 *  replaces, and a representative's veil belongs to another object. */
export function ownPermanentSurface(id: ObjectId): HTMLElement | null {
  return firstRendered(`[data-permanent-card="${id}"]`);
}

/** Where an effect that veils nothing plays over permanent `id`: its own
 *  laid-out surface, else its collapsed group's representative. */
export function permanentSurface(id: ObjectId): HTMLElement | null {
  return firstRenderedOf(permanentSelectors(id));
}

/** The button standing for the creatures of a pile that have no card of their own. */
export function creaturePileButton(id: ObjectId): HTMLElement | null {
  return firstRendered(`[data-creature-pile-launcher][data-grouped-ids~="${id}"]`);
}

/** A collapsed battlefield zone or a creature pile's button, never another zone's pile or a card to veil. */
export function battlefieldSummary(id: ObjectId): HTMLElement | null {
  return creaturePileButton(id) ?? firstRendered(`[data-zone-summary] > button[data-grouped-ids~="${id}"]`);
}

/** The summary button a pile arrival may paint on: laid out, not hidden by
 *  computed (inherited) visibility, and showing through its scrollports. A
 *  summary wholly clipped by an opponent rows scroller cannot paint a cue. */
export function arrivalSummarySurface(id: ObjectId): HTMLElement | null {
  const summary = battlefieldSummary(id);
  if (!summary) return null;
  const { visibility } = getComputedStyle(summary);
  if (visibility === "hidden" || visibility === "collapse") return null;
  return showsThroughScrollport(summary) ? summary : null;
}

/** A refused arrival reveals the board tile, not a drawer copy or the whole row. */
export function pileArrivalRect(id: ObjectId): DOMRect | undefined {
  for (const selector of permanentSelectors(id)) {
    for (const tile of document.querySelectorAll<HTMLElement>(selector)) {
      if (!tile.offsetWidth || tile.closest('[role="dialog"], [data-battlefield-drawer]')) continue;
      const rect = visibleRect(tile, undefined, undefined, CARD_SCROLLPORTS);
      if (!rectOnScreen(rect)) continue;
      const { visibility } = getComputedStyle(tile);
      if (visibility !== "hidden" && visibility !== "collapse") return rect;
    }
  }
  const summary = arrivalSummarySurface(id);
  return summary ? visibleRect(summary, undefined, undefined, CARD_SCROLLPORTS) : undefined;
}

/** Permanent `id`'s card in an open battlefield drawer, which covers the board's own copy of it. */
export function drawerPermanentSurface(id: ObjectId): HTMLElement | null {
  return firstRenderedOf(permanentSelectors(id).map((selector) => `[role="dialog"] ${selector}`));
}

/** Player `id`'s HUD, where damage to them lands. */
export function playerHudSurface(id: PlayerId): HTMLElement | null {
  return firstRendered(`[data-player-hud="${id}"]`);
}

/** Where an attack on player `id` lands: their life total, else the plate of a
 *  seat that shows none. The viewer's plate is the whole bottom bar, whose middle
 *  is the phase button. */
export function playerStruckSurface(id: PlayerId): HTMLElement | null {
  return firstRenderedOf(playerStruckSelectors(id));
}

/** The part of that surface that shows. A seat scrolled out of the split band is hit at the band's edge, where its arrow ends. */
export function playerStruckRect(id: PlayerId): DOMRect | null {
  const struck = playerStruckSurface(id);
  return struck && visibleRect(struck);
}

/** Object `id`'s ghost under the permanent holding it in exile, veil-aware. */
export function exileGhostNode(id: ObjectId): HTMLElement | null {
  return firstRendered(`[data-exile-ghost="${id}"]`);
}

/** Nodes that stand in for a destination before the object's own node exists. */
const PROVISIONAL_SURFACES: Record<FlightDestination, (ownerId: PlayerId) => HTMLElement | null> = {
  Stack: () => lastRendered("[data-stack-entry]"),
  Graveyard: (ownerId) => firstRendered(`[data-graveyard-pile="${pileSeat("graveyard", ownerId)}"]`),
  Battlefield: () => null,
  Hand: () => null,
  // Their own surfaces fall back to the owner's pile, which stands in for itself.
  Library: () => null,
  Exile: () => null,
  Command: () => null,
};

/** Object `id`'s laid-out surface in `zone`: its veil-aware card, or the
 *  owner's pile standing in for it. */
export function zoneSurface(zone: Zone, id: ObjectId, ownerId: PlayerId): HTMLElement | null {
  if (zone === "Hand") {
    const card = drawerHandCard(id, ownerId);
    if (card) return card;
  }
  return firstRenderedOf(ZONE_SURFACES[zone](id, ownerId));
}

/** The card or token source in the flight's origin zone, if laid out. */
export function sourceElement(route: CardFlightRoute, sourceId: ObjectId): HTMLElement | null {
  return zoneSurface(route.from, sourceId, route.from === "Library" ? route.libraryPileSeat ?? route.ownerId : route.ownerId);
}

/** The object's own surface in the route's destination zone — the only node a
 *  flight lands on. It exists only once the engine commit has moved the object. */
export function ownNode(route: CardFlightRoute, id: ObjectId): HTMLElement | null {
  return zoneSurface(route.to, id, route.to === "Library" ? route.libraryPileSeat ?? route.ownerId : route.ownerId);
}

/** A node that stands in for the destination before the own node exists. */
export function provisionalNode(route: CardFlightRoute): HTMLElement | null {
  return PROVISIONAL_SURFACES[route.to](route.ownerId);
}

const viewportOrigin = { left: 0, top: 0 } as DOMRectReadOnly;

function rectOnScreen({ left, top, right, bottom, width, height }: DOMRectReadOnly): boolean {
  return width > 0 && height > 0 && right > 0 && bottom > 0 && left < window.innerWidth && top < window.innerHeight;
}

export function onScreen(el: HTMLElement): boolean {
  return rectOnScreen(el.getBoundingClientRect());
}

/** Whether any part of `el` shows through its scrollports and the window: a
 *  drawer copy can be laid out inside the window but wholly clipped away. */
export function showsThroughScrollport(el: HTMLElement): boolean {
  return visibleCardFraction(el.getBoundingClientRect(), scrollportClip(el)) > 0;
}

export function viewportCardPose(el: HTMLElement | null): CardPose | null {
  const pose = el && measureCardSurface(el, viewportOrigin, { kind: "onScreen" })?.pose;
  return pose && pose.w > 0 && pose.h > 0 ? pose : null;
}

/** Capture pile poses with the object rects, before submission can change the board. */
export function capturePositionSnapshot(): PositionSnapshot {
  const snapshot = useAnimationStore.getState().captureSnapshot();
  const { piles } = snapshot;
  for (const zone of ["graveyard", "exile", "library"]) {
    const attribute = `data-${zone}-pile`;
    for (const pile of document.querySelectorAll<HTMLElement>(`[${attribute}]`)) {
      const key = `${zone}:${pile.getAttribute(attribute)}`;
      if (piles.has(key) || !visibleCardFraction(pile.getBoundingClientRect(), scrollportClip(pile))) continue;
      const { visibility } = getComputedStyle(pile);
      if (visibility === "hidden" || visibility === "collapse") continue;
      const measured = measureCardSurface(pile, viewportOrigin, { kind: "onScreen" });
      if (measured && measured.opacity > 0 && measured.pose.w > 0 && measured.pose.h > 0) piles.set(key, measured.pose);
    }
  }
  return snapshot;
}

/** Pile arrivals depart from the pile itself, never a fan card or an exile ghost. */
export function pileDeparturePose(
  { data: { from, to, object_id, record } }: Extract<GameEvent, { type: "ZoneChanged" }>,
  pre: GameState | null | undefined, post: GameState, snapshot: PositionSnapshot,
): CardPose | null {
  if (to !== "Battlefield" || (from !== "Graveyard" && from !== "Exile" && from !== "Library")) return null;
  // A viewer may receive only the last hop of a multi-zone move.
  const source = pre?.objects[object_id];
  if (source?.zone !== from || (from === "Exile" && source.face_down)) return null;
  const entrant = post.objects[object_id];
  if (entrant?.zone !== to || entrant.attached_to != null || entrant.attachments.length > 0
    || record?.entered_incarnation == null || entrant.incarnation !== record.entered_incarnation) return null;
  const seat = from === "Exile" ? entrant.owner
    : from === "Graveyard" ? resolvePileSeat(pre, "graveyard", entrant.owner)
    : record.library_pile_seat ?? resolvePileSeat(pre, "library", entrant.owner);
  return snapshot.piles.get(`${from.toLowerCase()}:${seat}`) ?? null;
}

/** The least of a card that must show inside its scrollports for a flight to use it. */
const SHOWN_CARD_MIN_FRACTION = 0.4;

/** Where `el` stands, while enough of it shows: a card scrolled out of its seat
 *  or row still has a box on screen, hidden under what clips it. */
export function shownCardPose(el: HTMLElement | null): CardPose | null {
  const rect = el?.getBoundingClientRect();
  if (!el || !rect || visibleCardFraction(rect, visibleRect(el, rect, undefined, CARD_SCROLLPORTS)) < SHOWN_CARD_MIN_FRACTION) return null;
  return viewportCardPose(el);
}

/** A destination that is not rendered falls back to the seat's HUD; only a hand
 *  destination may also fall back to the hand. */
function seatFallbackPose(ownerId: PlayerId, toHand: boolean): CardPose | null {
  const hand = toHand ? firstRendered(`[data-draw-hand="${ownerId}"]`) : null;
  const seat = viewportCardPose(hand) ?? viewportCardPose(playerHudSurface(ownerId));
  if (!seat) return null;
  const w = Math.min(80, seat.w);
  return { x: seat.x, y: seat.y, w, h: w * 1.4, angleDeg: 0 };
}

/** A seat-local pile, hand, or HUD—not the viewer's endpoint for a hidden seat.
 *  A hand return lands only inside the layer chosen at launch: above the open
 *  drawer or the review panel it lands in that layer's own card, never on the
 *  board hand or HUD hidden behind it. */
export function boardFlightEndpoint(route: CardFlightRoute, id: ObjectId, layer?: DrawHandLayer): CardPose | null {
  if (route.to === "Hand" && layer !== undefined) {
    const ownerId = route.ownerId;
    if (layer === "review") return viewportCardPose(reviewHandCard(id, ownerId));
    if (layer === "drawer") return viewportCardPose(drawerHandCard(id, ownerId));
    const own = boardHandSurface(id, ownerId);
    if (own) return viewportCardPose(own);
    const node = ownNode(route, id);
    if (node && !isDrawerHandCard(node)) return viewportCardPose(node);
    return seatFallbackPose(ownerId, true);
  }
  const own = route.to === "Hand" ? drawHandSurface(id, route.ownerId) ?? ownNode(route, id) : ownNode(route, id);
  const target = viewportCardPose(own) ?? viewportCardPose(provisionalNode(route));
  if (target) return target;
  return seatFallbackPose(route.ownerId, route.to === "Hand");
}

const reviewHandSelector = (ownerId: PlayerId) =>
  `[data-mulligan-panel="open"] [data-draw-review-hand="${ownerId}"]`;
const drawerHandSelector = (ownerId: PlayerId) => `[data-draw-drawer-hand="${ownerId}"]`;
const fanHandSelector = (ownerId: PlayerId) => `[data-draw-hand="${ownerId}"]`;
const drawerCardSelector = (ownerId: PlayerId, id: ObjectId) =>
  `${drawerHandSelector(ownerId)} [data-draw-hand-card="${id}"]`;

function drawerOpenFor(ownerId: PlayerId): boolean {
  return useUiStore.getState().mobileHandOpen && ownerId === getPerspectivePlayerId();
}

/** Whether `el` is a card in the mobile hand drawer, which paints above the
 *  board's overlays. */
export function isDrawerHandCard(el: HTMLElement): boolean {
  return el.closest("[data-draw-drawer-hand]") !== null;
}

function mulliganPhase(post: GameState | null | undefined, ownerId: PlayerId) {
  const waiting = post?.waiting_for;
  if (waiting?.type !== "MulliganDecision") return undefined;
  return waiting.data.pending.find((entry) => entry.player === ownerId)?.phase;
}

/** Whether `post` leaves this seat at a mulligan prompt (CR 103.5): the
 *  review row (`data-draw-review-hand`) or the bottom-cards prompt, never the
 *  board hand behind the overlay. */
function awaitsMulliganReview(post: GameState | null | undefined, ownerId: PlayerId): boolean {
  return mulliganPhase(post, ownerId) !== undefined;
}

export function drawerHand(ownerId: PlayerId): HTMLElement | null {
  if (!useUiStore.getState().mobileHandOpen) return null;
  const grid = firstRendered(drawerHandSelector(ownerId));
  return grid && onScreen(grid) ? grid : null;
}

/** Wait for the drawer to mount and slide in. A card clipped by the scroll
 * grid won't become visible just because the grid and card translate together. */
export function handReturnAwaitingDrawer(ownerId: PlayerId, id: ObjectId): boolean {
  if (!drawerOpenFor(ownerId)) return false;
  const drawer = firstRendered(drawerHandSelector(ownerId));
  if (!drawer) return true;
  const card = firstRendered(drawerCardSelector(ownerId, id));
  if (card) return card.getBoundingClientRect().top >= window.innerHeight && inDrawerViewport(card, drawer);
  return drawer.getBoundingClientRect().top >= window.innerHeight;
}

function drawerHandCard(id: ObjectId, ownerId: PlayerId): HTMLElement | null {
  const drawer = drawerHand(ownerId);
  if (!drawer) return null;
  const card = firstRendered(drawerCardSelector(ownerId, id));
  return card && onScreen(card) && inDrawerViewport(card, drawer) ? card : null;
}

function inDrawerViewport(card: HTMLElement, grid: HTMLElement): boolean {
  const box = card.getBoundingClientRect();
  const clip = grid.getBoundingClientRect();
  return box.bottom > clip.top && box.top < clip.bottom && box.right > clip.left && box.left < clip.right;
}

export type DrawHandLayer = "board" | "review" | "drawer";

function reviewHandCard(id: ObjectId, ownerId: PlayerId): HTMLElement | null {
  const card = firstRendered(`${reviewHandSelector(ownerId)} [data-draw-hand-card="${id}"]`);
  return card && onScreen(card) ? card : null;
}

/** The card on the board: the bottom hand's fan card, or an opponent row's card back. */
function boardHandSurface(id: ObjectId, ownerId: PlayerId): HTMLElement | null {
  const fan = firstRendered(`[data-draw-hand="${ownerId}"] [data-draw-hand-card="${id}"]`);
  if (fan) return onScreen(fan) && !fan.closest("[data-hand-held-source]") ? fan : null;
  const opponent = firstRendered(`[data-opponent-hand="${ownerId}"] [data-opponent-hand-card="${id}"]`);
  return opponent && onScreen(opponent) ? opponent : null;
}

export function drawHandSurface(id: ObjectId, ownerId: PlayerId): HTMLElement | null {
  const review = reviewHandCard(id, ownerId);
  if (review) return review;
  if (drawerHand(ownerId)) return drawerHandCard(id, ownerId);
  // An opponent's hand is a row of card backs, not the local fan.
  return boardHandSurface(id, ownerId);
}

export function measureDrawHandCard(el: HTMLElement, origin = viewportOrigin) {
  return measureSurface(el, origin);
}

/** A hand card moving less than this between samples is at rest. */
const HAND_SETTLE_PX = 0.25;
/** Aim functions can run twice in one frame; resample at most this often. */
const HAND_SETTLE_SAMPLE_MS = 4;

interface HandCardRect {
  left: number;
  top: number;
  width: number;
  height: number;
}

/** Every hand card `ownerId`'s active draw destination resolves to, keyed by
 *  its `data-draw-hand-card` id, in the same priority order as `drawHandSurface`:
 *  the mulligan review row, else the mobile drawer, else the board fan. */
function sampleDrawHandCards(ownerId: PlayerId): Map<string, HandCardRect> {
  const sample = new Map<string, HandCardRect>();
  const add = (card: HTMLElement) => {
    const id = card.getAttribute("data-draw-hand-card") ?? card.getAttribute("data-opponent-hand-card");
    if (id === null) return;
    const { left, top, width, height } = card.getBoundingClientRect();
    sample.set(id, { left, top, width, height });
  };
  const reviewCard = firstRendered(`${reviewHandSelector(ownerId)} [data-draw-hand-card]`);
  if (reviewCard && onScreen(reviewCard)) {
    for (const card of document.querySelectorAll<HTMLElement>(`${reviewHandSelector(ownerId)} [data-draw-hand-card]`)) {
      if (onScreen(card)) add(card);
    }
    return sample;
  }
  const drawer = drawerHand(ownerId);
  if (drawer) {
    for (const card of drawer.querySelectorAll<HTMLElement>("[data-draw-hand-card]")) {
      if (onScreen(card) && inDrawerViewport(card, drawer)) add(card);
    }
    return sample;
  }
  for (const card of document.querySelectorAll<HTMLElement>(`${fanHandSelector(ownerId)} [data-draw-hand-card]`)) {
    if (onScreen(card) && !card.closest("[data-hand-held-source]")) add(card);
  }
  if (sample.size > 0) return sample;
  // An opponent's hand is a row of card backs, not the local fan.
  for (const card of document.querySelectorAll<HTMLElement>(`[data-opponent-hand="${ownerId}"] [data-opponent-hand-card]`)) {
    if (onScreen(card)) add(card);
  }
  return sample;
}

/** Reports whether `ownerId`'s whole draw destination — every hand card the
 *  flight could resolve — is at rest: the same set of ids as the previous
 *  sample, each moving less than a quarter pixel. The first sample is never
 *  at rest; repeated calls within one frame reuse the cached answer. */
export function createHandSettleTracker(ownerId: PlayerId): () => boolean {
  let previous: Map<string, HandCardRect> | null = null;
  let sampledAt = -Infinity;
  let cached = false;
  return () => {
    const now = performance.now();
    if (now - sampledAt < HAND_SETTLE_SAMPLE_MS) return cached;
    sampledAt = now;
    const sample = sampleDrawHandCards(ownerId);
    if (previous === null) {
      previous = sample;
      cached = false;
      return false;
    }
    const before = previous;
    cached =
      before.size === sample.size &&
      [...sample].every(([id, rect]) => {
        const prior = before.get(id);
        return prior !== undefined &&
          Math.abs(prior.left - rect.left) < HAND_SETTLE_PX &&
          Math.abs(prior.top - rect.top) < HAND_SETTLE_PX &&
          Math.abs(prior.width - rect.width) < HAND_SETTLE_PX &&
          Math.abs(prior.height - rect.height) < HAND_SETTLE_PX;
      });
    previous = sample;
    return cached;
  };
}

function measureReviewHand(ownerId: PlayerId, ids: readonly ObjectId[], poses: Map<ObjectId, CardPose>): boolean {
  const live = firstRendered(reviewHandSelector(ownerId));
  const sample = live?.querySelector<HTMLElement>("[data-draw-hand-card]");
  if (!live || !onScreen(live) || !sample?.offsetWidth || !live.parentElement) return false;
  const row = live.cloneNode(false) as HTMLElement;
  row.removeAttribute("data-draw-review-hand");
  row.inert = true;
  Object.assign(row.style, { position: "absolute", top: "0", left: "0", visibility: "hidden" });
  const slots = ids.map((_, index) => {
    const slot = document.createElement("div");
    slot.style.width = `${sample.offsetWidth}px`;
    slot.style.height = `${sample.offsetHeight}px`;
    slot.style.flexShrink = "0";
    slot.style.marginLeft = index ? MULLIGAN_REVIEW_OVERLAP : "0";
    return slot;
  });
  row.append(...slots);
  live.parentElement.append(row);
  try {
    for (const [index, slot] of slots.entries()) {
      if (onScreen(slot)) poses.set(ids[index], measureCardPose(slot, viewportOrigin));
    }
  } finally {
    row.remove();
  }
  return true;
}

/** Project the organized hand into the live drawer grid's width and scroll position. */
function measureDrawerHand(
  grid: HTMLElement, ids: readonly ObjectId[], reorderStrip: HTMLElement | null, poses: Map<ObjectId, CardPose>,
): void {
  const projected = grid.cloneNode(false) as HTMLElement;
  projected.removeAttribute("data-draw-drawer-hand");
  projected.removeAttribute("data-aim-scroll");
  projected.inert = true;
  Object.assign(projected.style, { position: "absolute", top: "0", left: "0", right: "0", visibility: "hidden" });
  const cards = ids.map(() => {
    const slot = document.createElement("div");
    slot.className = "min-w-0";
    const card = document.createElement("div");
    card.className = DRAWER_CARD_BOX_CLASS;
    slot.append(card);
    if (reorderStrip) slot.append(reorderStrip.cloneNode(true));
    projected.append(slot);
    return card;
  });
  grid.append(projected);
  // The drawer may gain another row at commit, so the panel bounds the
  // prediction rather than the still-short pre-commit grid.
  const panel = grid.parentElement ?? grid;
  try {
    for (const [i, card] of cards.entries()) {
      if (onScreen(card) && inDrawerViewport(card, panel)) {
        poses.set(ids[i], measureCardPose(card, viewportOrigin));
      }
    }
  } finally {
    projected.remove();
  }
}

/** An opponent's committed hand row: one card back per engine-ordered hand object, laid out by
 *  the same fan geometry as `OpponentHand`, measured from an inert row inside the live container
 *  so the seat's own CSS sizing variables apply. */
function measureOpponentHand(container: HTMLElement, ids: readonly ObjectId[], poses: Map<ObjectId, CardPose>): void {
  if (ids.length === 0) return;
  const metrics = handFanVerticalMetrics(isCompactHeightViewport(), OPPONENT_HAND_VERTICAL_SCALE);
  const fan = handFanGeometry(ids.length, "--opponent-hand-card-w", metrics.arcScale);
  const row = document.createElement("div");
  row.inert = true;
  row.setAttribute("aria-hidden", "true");
  Object.assign(row.style, {
    display: "flex",
    alignItems: "start",
    justifyContent: "center",
    position: "absolute",
    left: "0",
    right: "0",
    top: getComputedStyle(container).paddingTop,
    height: "var(--opponent-hand-card-h)",
    visibility: "hidden",
    pointerEvents: "none",
  });
  const slots = ids.map((_, index) => {
    const slot = document.createElement("div");
    Object.assign(slot.style, {
      flexShrink: "0",
      width: "var(--opponent-hand-card-w)",
      height: "var(--opponent-hand-card-h)",
      marginLeft: index > 0 ? fan.overlap : "0",
      transform: `translateY(${-(metrics.restingY + fan.arc(index))}px) rotate(${-fan.rotation(index)}deg)`,
    });
    row.append(slot);
    return slot;
  });
  // The count badge beside a large hand shifts the centred fan, so the prediction carries one too.
  if (opponentHandShowsCount(ids.length)) {
    const badge = document.createElement("span");
    badge.className = OPPONENT_HAND_COUNT_BADGE_CLASS;
    badge.textContent = String(ids.length);
    row.append(badge);
  }
  container.append(row);
  try {
    for (const [index, slot] of slots.entries()) {
      const pose = measureCardPose(slot, viewportOrigin);
      if (pose.w > 0 && pose.h > 0) poses.set(ids[index], pose);
    }
  } finally {
    row.remove();
  }
}

/** How far the hand's row still has to glide sideways (`--band-centre-shift` in index.css), in
 *  viewport pixels: a draw aims at where the hand is going, not at where it happens to be. */
function remainingHandGlide(container: HTMLElement): number {
  const row = container.closest<HTMLElement>("[data-flex-zone='playerHandRow']");
  const glide = row?.getAnimations?.().find((running) => (running as CSSTransition).transitionProperty === "left");
  if (!row || !glide) return 0;
  const end = parseFloat(String((glide.effect as KeyframeEffect | null)?.getKeyframes().at(-1)?.left));
  const left = parseFloat(getComputedStyle(row).left);
  if (!Number.isFinite(end) || !Number.isFinite(left)) return 0;
  return (end - left) * (row.offsetWidth ? row.getBoundingClientRect().width / row.offsetWidth : 1);
}

/** The predicted committed hand, measured without touching the live cards or
 * their pointer capture. The inert row stays in the seat's own CSS context. */
export function measureDrawHand(ownerId: PlayerId): ReadonlyMap<ObjectId, CardPose> {
  return measureDrawHandPoses(ownerId);
}

function measureDrawHandPoses(ownerId: PlayerId): ReadonlyMap<ObjectId, CardPose> {
  const poses = new Map<ObjectId, CardPose>();
  const { animationNewState: post, animationLegalActionsByObject: actions } = useAnimationStore.getState();
  const player = post?.players[ownerId];
  if (!post || !player) return poses;
  // A redraw bound for the review prompt has no board destination: before the
  // prompt mounts its row is absent, and the review plays its own entrance.
  // Once the new snapshot is at BottomCards the review row is departing, so
  // the old row is no destination either.
  const phase = mulliganPhase(post, ownerId);
  if (phase) {
    if (phase.type !== "BottomCards") measureReviewHand(ownerId, player.hand, poses);
    return poses;
  }
  if (measureReviewHand(ownerId, player.hand, poses)) return poses;
  const drawer = drawerHand(ownerId);
  const opponentRow = drawer ? null : firstRendered(`[data-opponent-hand="${ownerId}"]`);
  if (opponentRow && onScreen(opponentRow)) {
    measureOpponentHand(opponentRow, player.hand.filter((id) => post.objects[id]), poses);
    return poses;
  }
  const container = drawer ?? firstRendered(`[data-draw-hand="${ownerId}"]`);
  if (!container || !onScreen(container) || (!drawer && !container.hasAttribute("data-player-hand"))) return poses;
  const waiting = post.waiting_for;
  const { handSort, animationSpeedMultiplier } = usePreferencesStore.getState();
  // With motion on the targeted card keeps its place in the hand until the cast is confirmed.
  const stillPendingId = skipsDrawMotion() || animationSpeedMultiplier <= 0 ? stillPendingCastId(waiting) : null;
  const { gameMode } = useGameStore.getState();
  const { sort, filter } = handOrganization(handSort, useUiStore.getState().handFilter, gameMode);
  const area = selectHandArea(post, actions, ownerId, stillPendingId);
  const ids = organizeCards(area.hand, post.objects, {
    sort,
    filter,
    group: "none",
    query: "",
    playableIds: new Set(Object.keys(actions ?? {}).map(Number)),
    manaValues: post.derived?.mana_values ?? {},
  }).ordered;
  if (drawer) {
    let reorderStrip: HTMLElement | null = null;
    // The drawer's own lock: only this seat's cast hides its reorder strip.
    const locked = pendingCastForSeat(post, ownerId) !== null;
    if (!locked && ids.length === player.hand.length && drawerOrderIsEditable(sort, filter, ids.length, gameMode)) {
      reorderStrip = document.createElement("div");
      reorderStrip.className = DRAWER_REORDER_STRIP_CLASS;
      for (let control = 0; control < 3; control++) {
        const button = document.createElement("div");
        button.className = DRAWER_REORDER_BUTTON_BOX_CLASS;
        reorderStrip.append(button);
      }
    }
    measureDrawerHand(drawer, ids, reorderStrip, poses);
    return poses;
  }
  const handCount = ids.length;
  if (handCount === 0) return poses;
  const runs = Object.entries({ ...area, hand: ids });
  const total = runs.reduce((sum, [, cards]) => sum + cards.length, 0);
  const sections = runs.filter(([, cards]) => cards.length > 0).length;
  const metrics = handFanVerticalMetrics(isCompactHeightViewport());
  // The lowered (slim) hand sizes, spaces and drops its cards differently from main's
  // fan, so the prediction takes the same route as the hand itself.
  const slim = container.hasAttribute("data-slim-player-hand");
  const fan = handFanGeometry(total, "--hand-card-w", metrics.arcScale, sections, slim);
  const row = document.createElement("div");
  row.inert = true;
  row.setAttribute("aria-hidden", "true");
  const containerStyle = getComputedStyle(container);
  const lift = container.querySelector<HTMLElement>("[data-hand-lift]");
  const liftStyle = lift && getComputedStyle(lift);
  const topShift = parseFloat(liftStyle?.top ?? "") || 0;
  Object.assign(row.style, {
    display: "flex",
    alignItems: "end",
    justifyContent: "center",
    position: "absolute",
    left: "0",
    right: "0",
    // The real hand grows to its card row, but an empty hand's container is
    // still collapsed to its min-height and the player row is top-anchored.
    // Anchor the prediction to the same top + padding the grown container
    // will share, with the row's own height, so the empty container's
    // collapsed bottom never pulls the predicted slot upward.
    // The slim hand's band is bottom-anchored (`justify-end`), so a collapsed empty
    // hand grows upward: its cards stand on the container's bottom edge, not its top.
    ...(slim
      ? { bottom: `${parseFloat(containerStyle.paddingBottom) || 0}px` }
      : { top: `${(parseFloat(containerStyle.paddingTop) || 0) + topShift}px` }),
    height: "var(--hand-card-h)",
    transform: slim ? "none" : liftStyle?.transform || "none",
    visibility: "hidden",
    pointerEvents: "none",
  });
  for (const [key, value] of Object.entries(playerHandFanSizingStyle(total, sections, slim))) {
    row.style.setProperty(key, String(value));
  }
  let peekProbe: HTMLElement | null = null;
  if (slim) {
    // The row takes the hand's own CSS (--hand-card-peek follows the card size and the
    // screen) and its probe, so the drop is measured, not recomputed.
    row.setAttribute("data-slim-player-hand", "");
    row.style.setProperty("--hand-fan-max-arc", `min(${fan.arc(0)}px, calc(var(--hand-card-h) * 0.2))`);
    peekProbe = document.createElement("span");
    Object.assign(peekProbe.style, {
      position: "absolute",
      width: "var(--hand-card-w)",
      height: "var(--hand-card-peek)",
    });
    row.append(peekProbe);
  }
  const slots: { el: HTMLElement; position: number }[] = [];
  let position = 0;
  for (const [section, cards] of runs) {
    for (let i = 0; i < cards.length; i++, position++) {
      const slot = document.createElement("div");
      Object.assign(slot.style, {
        flexShrink: "0",
        width: "var(--hand-card-w)",
        height: "var(--hand-card-h)",
        // The slim hand's runs are one continuous fan: every seam overlaps like any other pair.
        marginLeft: (slim ? position === 0 : i === 0) ? "0" : fan.overlap,
      });
      row.append(slot);
      if (section === "hand") slots.push({ el: slot, position });
    }
  }
  container.append(row);
  const glide = remainingHandGlide(container);
  try {
    const probe = peekProbe?.getBoundingClientRect();
    const peek = probe ? { width: probe.width, drop: probe.width * HAND_CARD_HEIGHT_SCALE - probe.height } : null;
    for (const [i, { el: slot, position }] of slots.entries()) {
      const id = ids[i];
      // Measured unraised: the raise is read live (drawHandRaise), so a hand raised or lowered after
      // this prediction was taken moves the aim with it instead of leaving it where it was.
      const resting = peek ? slimHandRestingPose(fan, position, peek, 0) : null;
      const rotation = resting ? resting.rotation : fan.rotation(position);
      const y = resting ? resting.y : metrics.restingY + fan.arc(position);
      slot.style.transform = `translateY(${y}px) rotate(${rotation}deg)`;
      const pose = measureCardPose(slot, viewportOrigin);
      if (pose.w > 0 && pose.h > 0) poses.set(id, { ...pose, x: pose.x + glide });
    }
  } finally {
    row.remove();
  }
  return poses;
}

export interface DrawAnchors {
  from: CardPose | null;
  to: CardPose;
  layer: DrawHandLayer;
  /** The card lands in an opponent's row on the board: it passes under their life plate and turns as
   *  their resting cards do, which only the Classic flight does. */
  opponentRow?: boolean;
}

/** Draws use the same on-screen drawer as the pose prediction. A commit-owned
 *  return can instead reserve the drawer layer and wait for it to slide in. */
export function handLandingLayer(ownerId: PlayerId, arrival: "draw" | "return" = "draw"): DrawHandLayer {
  const review = firstRendered(reviewHandSelector(ownerId));
  const reviewBound = awaitsMulliganReview(useAnimationStore.getState().animationNewState, ownerId);
  if ((review && onScreen(review)) || reviewBound) return "review";
  const landsInDrawer = arrival === "return" ? drawerOpenFor(ownerId) : drawerHand(ownerId) !== null;
  return landsInDrawer ? "drawer" : "board";
}

/** Whether `ownerId`'s hand is on screen as an opponent row. */
export function opponentHandRow(ownerId: PlayerId): boolean {
  return firstRendered(`[data-opponent-hand="${ownerId}"]`) !== null;
}

/** Use the actual library pile (including the engine's shared pile seat).
 * A missing pile can still show a local cue; a missing hand has no flight. */
export function drawAnchors(route: CardFlightRoute, id: ObjectId, to: CardPose): DrawAnchors {
  const source = sourceElement(route, id);
  const layer = handLandingLayer(route.ownerId);
  // Whose row the card lands in comes from the board, not from the viewer's seat: a spectator or a
  // controlled turn puts another seat's hand at the bottom.
  const opponentRow = layer === "board" && opponentHandRow(route.ownerId);
  return {
    from: source && onScreen(source) ? measureCardPose(source, viewportOrigin) : null,
    to,
    layer,
    ...(opponentRow && { opponentRow }),
  };
}

/** The vertical shift the hand fan carries right now (negative = raised), read where the hand sets it,
 *  so a flight's provisional aim follows a raise or lower while the card is still in the air. */
export function drawHandRaise(ownerId: PlayerId): number {
  const container = drawerHand(ownerId) ?? firstRendered(`[data-draw-hand="${ownerId}"]`);
  return container?.hasAttribute("data-hand-raised") ? -SLIM_HAND_RAISE_PX : 0;
}

/** Time constant of the aim's follow of a raise or lower: about the hand's own settle, so a flight
 *  bends toward the new pose over a few frames instead of jumping by the raise at once. */
const DRAW_RAISE_FOLLOW_MS = 90;

/** One draw's follower of the hand raise: call it once a frame for the raise to aim with. */
export function createDrawRaiseFollower(ownerId: PlayerId): () => number {
  let shown: number | null = null;
  let lastMs = 0;
  return () => {
    const target = drawHandRaise(ownerId);
    const now = performance.now();
    shown = shown === null ? target : shown + (target - shown) * Math.min(1, Math.max(0, now - lastMs) / DRAW_RAISE_FOLLOW_MS);
    lastMs = now;
    return shown;
  };
}

export function resolveDrawAim(
  route: CardFlightRoute,
  id: ObjectId,
  origin: DOMRectReadOnly,
  committed: boolean,
  to: CardPose,
  fan?: () => boolean,
  raise = 0,
): Aim {
  const own = committed ? drawHandSurface(id, route.ownerId) : null;
  if (own) {
    const measured = measureDrawHandCard(own, origin);
    return { kind: "own", el: own, ...measured, faceImagesSettled: faceImagesSettled(own), settled: fan?.() };
  }
  return { kind: "provisional", el: null, pose: { ...to, x: to.x - origin.left, y: to.y + raise - origin.top } };
}

/** This frame's aim for object `id` on `route`: its own node, else a
 *  provisional node, else — onto the stack — the last stack pose measured, else hold. */
export function resolveAim(
  route: CardFlightRoute,
  id: ObjectId,
  origin: DOMRectReadOnly,
  lastStackPose: CardPose | null,
): Aim {
  const own = ownNode(route, id);
  if (own) return { kind: "own", el: own, ...measureSurface(own, origin), faceImagesSettled: faceImagesSettled(own) };
  const provisional = provisionalNode(route);
  if (provisional) {
    return { kind: "provisional", el: provisional, pose: measureCardPose(provisional, origin) };
  }
  if (route.to === "Stack" && lastStackPose) {
    return { kind: "provisional", el: null, pose: lastStackPose };
  }
  return { kind: "hold" };
}
