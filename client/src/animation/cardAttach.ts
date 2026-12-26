/**
 * An Aura, Equipment or Fortification that becomes attached comes up from below
 * its host, shows itself in front of it, and sinks behind it.
 */
import type { GameEvent, GameState, ObjectId } from "../adapter/types.ts";
import type { TileBox } from "./tilePose.ts";
import { roundedBoxPath, type Shape } from "./tileShape.ts";

const TRAVEL_MS = 300;
const RISE_MS = 170;
const REST_MS = 140;
const SINK_MS = 200;
/** The card stands below its host. It goes no further without its tile's look. */
export const ATTACH_BELOW_MS = TRAVEL_MS;
/** The copy is still in front of its host, ready to sink into its tile. */
export const ATTACH_SINK_FROM_MS = TRAVEL_MS + RISE_MS + REST_MS;
export const ATTACH_END_MS = ATTACH_SINK_FROM_MS + SINK_MS;
/** A spell turns from the whole card into its tile's look late on its way. */
export const ATTACH_FADE_FROM_MS = 133;
export const ATTACH_FADE_MS = 67;
export const ATTACH_GLOW_MS = 300;
export const ATTACH_NUDGE_MS = 260;
export const ATTACH_NUDGE = "1.04";
/** How large the card rests in front of its host, so the host still frames it. */
const SHOWN_SCALE = 0.82;
const GAP_PX = 10;
const DIP_PX = 24;

/** The card's centre, its width as painted, and its angle. */
export type AttachPose = Pick<TileBox, "x" | "y" | "w" | "angleDeg">;

export interface AttachFrame {
  /** The card where its host covers it. */
  behind: { pose: AttachPose; opacity: number } | null;
  /** The card where it covers its host. */
  front: { pose: AttachPose; opacity: number } | null;
}

/** The hosts that this update's attach events put cards on, as the board now has them. */
export function attachedHosts(events: Iterable<GameEvent>, after: GameState): Map<ObjectId, ObjectId> {
  const hosts = new Map<ObjectId, ObjectId>();
  for (const event of events) {
    if (event.type !== "Attached" || !("Object" in event.data.target)) continue;
    const { attachment_id: id, target: { Object: hostId } } = event.data;
    if (isAttachedTo(after, id, hostId)) hosts.set(id, hostId);
  }
  return hosts;
}

type PowerToughnessEvent = Extract<GameEvent, { type: "PowerToughnessChanged" }>;

/**
 * The creatures that this update's attachments go to, or leave for another one,
 * each with the readings of its power and toughness. They are shown when the
 * card arrives or lifts off, not when the update is presented.
 */
export function attachReadings(events: readonly GameEvent[], after: GameState): Map<ObjectId, PowerToughnessEvent[]> {
  const readings = new Map<ObjectId, PowerToughnessEvent[]>();
  const hosts = attachedHosts(events, after);
  if (hosts.size === 0) return readings;
  for (const id of [...hosts.values(), ...leftHosts(events, hosts).values()]) readings.set(id, []);
  for (const event of events) {
    if (event.type === "PowerToughnessChanged" && event.data.kind === "BoundaryPresentation") {
      readings.get(event.data.object_id)?.push(event);
    }
  }
  return readings;
}

/** The hosts that the attachments in `hosts` came from, by attachment. */
export function leftHosts(
  events: readonly GameEvent[], hosts: ReadonlyMap<ObjectId, ObjectId>,
): Map<ObjectId, ObjectId> {
  const left = new Map<ObjectId, ObjectId>();
  for (const event of events) {
    if (event.type !== "Unattached" || !("Object" in event.data.old_target)) continue;
    const { attachment_id: id, old_target: { Object: hostId } } = event.data;
    if (hosts.has(id) && hosts.get(id) !== hostId && !left.has(id)) left.set(id, hostId);
  }
  return left;
}

export function isAttachedTo(state: GameState, id: ObjectId, hostId: ObjectId): boolean {
  const object = state.objects[id];
  return object?.zone === "Battlefield" && state.objects[hostId]?.zone === "Battlefield"
    && object.attached_to?.type === "Object" && object.attached_to.data === hostId;
}

/** A convex outline, its points clockwise on screen. */
type Polygon = [number, number][];

/** A rounded box as a polygon, each corner in `CORNER_STEPS` straight pieces. */
const CORNER_STEPS = 4;
const CORNERS = [[1, -1, -90], [1, 1, 0], [-1, 1, 90], [-1, -1, 180]];
function polygonOf({ x, y, w, h, angleDeg, radius }: Shape): Polygon {
  const angle = (angleDeg * Math.PI) / 180;
  const cos = Math.cos(angle);
  const sin = Math.sin(angle);
  const r = Math.min(radius, w / 2, h / 2);
  const polygon: Polygon = [];
  for (const [sx, sy, from] of CORNERS) {
    for (let step = 0; step <= CORNER_STEPS; step++) {
      const turn = ((from + (90 * step) / CORNER_STEPS) * Math.PI) / 180;
      const dx = sx * (w / 2 - r) + r * Math.cos(turn);
      const dy = sy * (h / 2 - r) + r * Math.sin(turn);
      polygon.push([x + dx * cos - dy * sin, y + dx * sin + dy * cos]);
    }
  }
  return polygon;
}

/** The part of `polygon` on one side of the line through `a` and `b`: inside a clockwise outline, or outside it. */
function halfPlane(polygon: Polygon, a: [number, number], b: [number, number], inside: boolean): Polygon {
  const side = ([x, y]: [number, number]) =>
    ((b[0] - a[0]) * (y - a[1]) - (b[1] - a[1]) * (x - a[0])) * (inside ? 1 : -1);
  const kept: Polygon = [];
  for (let i = 0; i < polygon.length; i++) {
    const point = polygon[i];
    const next = polygon[(i + 1) % polygon.length];
    const here = side(point);
    const there = side(next);
    if (here >= 0) kept.push(point);
    if (here * there < 0) {
      const at = here / (here - there);
      kept.push([point[0] + (next[0] - point[0]) * at, point[1] + (next[1] - point[1]) * at]);
    }
  }
  return kept;
}

function area(polygon: Polygon): number {
  return Math.abs(polygon.reduce((sum, [x, y], i) => {
    const [nextX, nextY] = polygon[(i + 1) % polygon.length];
    return sum + x * nextY - nextX * y;
  }, 0)) / 2;
}

/** `piece` without `hole`, as convex pieces that do not overlap. */
function without(piece: Polygon, hole: Polygon): Polygon[] {
  const out: Polygon[] = [];
  let rest = piece;
  for (let i = 0; i < hole.length && rest.length > 2; i++) {
    const a = hole[i];
    const b = hole[(i + 1) % hole.length];
    // A round end has no straight side.
    if (Math.hypot(b[0] - a[0], b[1] - a[1]) < 1e-6) continue;
    const beyond = halfPlane(rest, a, b, false);
    if (beyond.length > 2 && area(beyond) > 0.5) out.push(beyond);
    rest = halfPlane(rest, a, b, true);
  }
  // Where they do not meet, the piece stays whole.
  return rest.length > 2 && area(rest) > 0.5 ? out : [piece];
}

/**
 * One clip that shows a card everywhere in `bounds` but under `holes`, which may overlap. It is no larger than the
 * card and what it passes behind, so the browser masks that much and not the whole screen.
 */
export function cutAround(bounds: Pick<TileBox, "x" | "y">, reach: number, holes: readonly Shape[]): string {
  if (holes.length === 0) return "";
  const { x, y } = bounds;
  const paths = [`M ${x - reach} ${y - reach} H ${x + reach} V ${y + reach} H ${x - reach} Z`];
  const cut: Polygon[] = [];
  for (const hole of holes) {
    const outline = polygonOf(hole);
    // Under an even-odd fill a second hole over the first would show the card again: only what is new of it is cut.
    const pieces = cut.reduce((left, other) => left.flatMap((piece) => without(piece, other)), [outline]);
    if (pieces.length === 1 && pieces[0] === outline) paths.push(roundedBoxPath(hole));
    else paths.push(...pieces.map((piece) => `M ${piece.map(([px, py]) => `${px} ${py}`).join(" L ")} Z`));
    cut.push(outline);
  }
  return `path(evenodd, "${paths.join(" ")}")`;
}

const ease = (t: number) => (t < 0.5 ? 4 * t ** 3 : 1 - (2 - 2 * t) ** 3 / 2);
const easeOut = (t: number) => 1 - (1 - t) ** 3;
const mix = (from: number, to: number, at: number) => from + (to - from) * at;
const curve = (from: number, dip: number, to: number, at: number) =>
  (1 - at) ** 2 * from + 2 * (1 - at) * at * dip + at ** 2 * to;
const mixPose = (from: AttachPose, to: AttachPose, at: number): AttachPose => ({
  x: mix(from.x, to.x, at),
  y: mix(from.y, to.y, at),
  w: mix(from.w, to.w, at),
  angleDeg: mix(from.angleDeg, to.angleDeg, at),
});

/** Half the height of the upright box around a turned card. */
function halfHeight({ w, h, angleDeg }: TileBox): number {
  const angle = (angleDeg * Math.PI) / 180;
  return (w * Math.abs(Math.sin(angle)) + h * Math.abs(Math.cos(angle))) / 2;
}

/**
 * The card `clock` ms into the move, for a host and an attached tile that stand
 * where they do in this frame. Without a `from` it only rises, from
 * `ATTACH_BELOW_MS` on.
 */
export function attachFrame(from: AttachPose | null, host: TileBox, end: TileBox, clock: number): AttachFrame {
  const below: AttachPose = { ...end, y: host.y + halfHeight(host) + halfHeight(end) + GAP_PX };
  if (from && clock <= TRAVEL_MS) {
    const at = ease(clock / TRAVEL_MS);
    const pose = {
      x: curve(from.x, mix(from.x, below.x, 0.25), below.x, at),
      y: curve(from.y, Math.max(from.y, below.y) + DIP_PX, below.y, at),
      w: mix(from.w, below.w, at),
      angleDeg: mix(from.angleDeg, below.angleDeg, at),
    };
    return { behind: { pose, opacity: 1 }, front: null };
  }
  const covered: AttachPose = { ...end, x: host.x, y: host.y };
  const shown: AttachPose = { ...covered, w: end.w * SHOWN_SCALE };
  const sinking = clock - ATTACH_SINK_FROM_MS;
  if (sinking < 0) {
    const risen = easeOut(Math.min(1, Math.max(0, clock - TRAVEL_MS) / RISE_MS));
    return { behind: null, front: { pose: mixPose(below, shown, risen), opacity: from ? 1 : risen } };
  }
  const sunk = ease(Math.min(1, sinking / SINK_MS));
  return {
    behind: { pose: mixPose(covered, end, sunk), opacity: 1 },
    front: { pose: { ...shown, w: shown.w * (1 - 0.12 * sunk) }, opacity: 1 - sunk },
  };
}
