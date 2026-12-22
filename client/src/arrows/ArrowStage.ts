import { arrowAttachedToFocus, ARROW_DIMMED_OPACITY, type ArrowFocusTarget } from "../components/targeting/arrowVisuals.ts";
import {
  cardsInMotion,
  shownRect,
  watchBoardMotion,
  type AnchorSelectors,
  type LiveRect,
} from "../hooks/useLiveElementRects.ts";
import {
  boxOf,
  cardLabels,
  cardTipPoint,
  chooseBow,
  curveOf,
  drawnPart,
  outlinePath,
  plateTipPoint,
  stubPoint,
  tailPoint,
  type Box,
  type Label,
  type Place,
  type Point,
} from "./arrowGeometry.ts";
import { ArrowDrawing, arrowScale } from "./arrowLook.ts";
import type { ArrowRelation } from "./arrowRelations.ts";

const DRAW_MS = 260;
const FADE_MS = 150;
/** An end that passes from a card to the plate standing for it, or back, glides there. */
const GLIDE_MS = 200;
/** How fast arrows close up when a neighbour leaves. */
const CLOSE_UP_MS = 75;
/** A card can be off the page for a moment while the board is rebuilt around it. */
const LOST_MS = 250;
/** Combat damage can come in several steps with short gaps between them. */
const STRIKE_GAP_MS = 250;
const STILL_FRAMES = 3;
/** A frame that took longer than this counts as this long. */
const LONGEST_FRAME_MS = 50;

export interface StageInput {
  readonly relations: readonly ArrowRelation[];
  /** What the player looks at closely: its arrows stay, the others step back. */
  readonly focus: ArrowFocusTarget | null;
  /** 0 shows every change at once. */
  readonly motionScale: number;
  readonly minimal: boolean;
  /** Changes with another game and with an undo: arrows there already don't come out again. */
  readonly session: string;
  /** Combat damage is on screen right now. */
  readonly striking: boolean;
  /** An animation of any kind is still to finish. */
  readonly presenting: boolean;
  /** This combat has dealt all its damage. */
  readonly damageDone: boolean;
}

interface FoundEnd {
  readonly element: Element;
  readonly rect: LiveRect;
}

/** One end of an arrow: what it is attached to, and how far it still is from there. */
interface End {
  found: FoundEnd | null;
  /** The surface it was drawn on last, and where. */
  attached: Element | null;
  point: Point | null;
  /** Set while the end glides to another surface. */
  glide: { readonly dx: number; readonly dy: number; readonly at: number } | null;
}

interface Arrow {
  relation: ArrowRelation;
  readonly drawing: ArrowDrawing;
  readonly from: End;
  readonly to: End;
  /** When it first had both its ends; null until then. */
  born: number | null;
  /** Comes out of its card, rather than having been there already. */
  comesOut: boolean;
  bow: number;
  sideways: boolean;
  head: Place;
  tail: Place;
  strength: number;
  leaving: boolean;
  lostAt: number | null;
}

const ease = (share: number) => 1 - (1 - Math.min(1, Math.max(0, share))) ** 3;
const freshEnd = (): End => ({ found: null, attached: null, point: null, glide: null });

/**
 * Draws every combat arrow. An arrow is born once, stays the same element for as long
 * as its relation lasts, and leaves once. Its ends are read from the page and written
 * straight to its element, so nothing renders again while a card moves.
 *
 * Frames are asked for only while something can change; the stage sleeps otherwise.
 */
export class ArrowStage {
  private readonly arrows = new Map<string, Arrow>();
  private input: StageInput | null = null;
  private frame = 0;
  private stillFrames = 0;
  private lastFrame = 0;
  private struckUntil = 0;
  private struck = false;
  private stopWatching: (() => void) | null = null;
  private shownLabels = "";

  /** `plane` holds the arrows; `labels` are the paths that make them see-through over text. */
  constructor(private readonly plane: SVGGElement, private readonly labels: readonly SVGPathElement[]) {}

  update(input: StageInput): void {
    const present = input.session !== this.input?.session;
    this.input = input;
    const wanted = new Map(input.relations.map((relation) => [relation.key, relation]));
    const freed: Arrow[] = [];
    for (const [key, arrow] of this.arrows) {
      const relation = wanted.get(key);
      if (relation) {
        arrow.relation = relation;
        arrow.leaving = false;
      } else if (!arrow.leaving) {
        freed.push(arrow);
      }
    }
    for (const [key, relation] of wanted) {
      if (this.arrows.has(key)) continue;
      // The game can give an attack another target: the same arrow turns to it.
      const turned = relation.tone === "attack"
        ? freed.findIndex(({ relation: old }) => old.tone === "attack" && old.source === relation.source)
        : -1;
      if (turned >= 0) {
        const [arrow] = freed.splice(turned, 1);
        this.arrows.delete(arrow.relation.key);
        arrow.relation = relation;
        arrow.drawing.group.dataset.arrowKey = key;
        this.arrows.set(key, arrow);
      } else {
        this.arrows.set(key, this.create(relation, present));
      }
    }
    for (const arrow of freed) arrow.leaving = true;
    if (this.arrows.size > 0) this.wake();
  }

  dispose(): void {
    if (this.frame !== 0) cancelAnimationFrame(this.frame);
    this.frame = 0;
    this.sleep();
    for (const { drawing } of this.arrows.values()) drawing.group.remove();
    this.arrows.clear();
  }

  private create(relation: ArrowRelation, present: boolean): Arrow {
    const drawing = new ArrowDrawing(this.plane, relation.tone);
    drawing.group.dataset.arrowKey = relation.key;
    return {
      relation,
      drawing,
      from: freshEnd(),
      to: freshEnd(),
      born: null,
      comesOut: !present,
      bow: 0,
      sideways: false,
      head: { slot: 0, count: 1 },
      tail: { slot: 0, count: 1 },
      strength: 0,
      leaving: false,
      lostAt: null,
    };
  }

  private readonly wake = (): void => {
    this.stillFrames = 0;
    this.stopWatching ??= watchBoardMotion({ wake: this.wake, wakeAnimated: this.wake, wakeSettled: this.wake });
    if (this.frame === 0) this.frame = requestAnimationFrame(this.tick);
  };

  private sleep(): void {
    this.stopWatching?.();
    this.stopWatching = null;
  }

  private readonly tick = (now: number): void => {
    this.frame = 0;
    const input = this.input;
    if (!input) return;
    const elapsed = this.lastFrame === 0 ? 0 : Math.min(LONGEST_FRAME_MS, now - this.lastFrame);
    this.lastFrame = now;
    this.noteStrike(input, now);

    // All reading first, then all writing, so the page is laid out once.
    const seen = new Map<Element, LiveRect | null>();
    const matches = new Map<string, NodeListOf<Element>>();
    for (const arrow of this.arrows.values()) {
      arrow.from.found = findEnd(arrow.relation.from, matches, seen) ?? arrow.from.found;
      arrow.to.found = findEnd(arrow.relation.to, matches, seen) ?? arrow.to.found;
      const lost = !isSeen(arrow.from.found, seen) || !isSeen(arrow.to.found, seen);
      arrow.lostAt = lost ? arrow.lostAt ?? now : null;
    }
    const labels = this.arrows.size > 0 ? readLabels(seen) : [];
    this.shareEnds(input.motionScale === 0 ? 1 : 1 - Math.exp(-elapsed / CLOSE_UP_MS));

    let busy = false;
    for (const [key, arrow] of this.arrows) {
      if (this.drawArrow(arrow, labels, input, now, elapsed)) busy = true;
      if (arrow.leaving && arrow.strength === 0) {
        arrow.drawing.group.remove();
        this.arrows.delete(key);
      }
    }
    this.cutLabels(labels);

    if (this.arrows.size === 0) {
      this.lastFrame = 0;
      this.sleep();
      return;
    }
    this.stillFrames = busy || this.struck || cardsInMotion() ? 0 : this.stillFrames + 1;
    if (this.stillFrames < STILL_FRAMES) this.frame = requestAnimationFrame(this.tick);
    else this.lastFrame = 0;
  };

  /** Arrows make way for combat damage, and come back if the combat goes on. */
  private noteStrike({ striking, presenting }: StageInput, now: number): void {
    if (striking || (this.struck && presenting)) {
      this.struck = true;
      this.struckUntil = now + STRIKE_GAP_MS;
    } else if (now >= this.struckUntil) {
      this.struck = false;
    }
  }

  /** Tips on one card or plate stand side by side, in the order their arrows come from;
   *  so do the tails that leave one pile. */
  private shareEnds(share: number): void {
    const heads = new Map<Element, Arrow[]>();
    const tails = new Map<Element, Arrow[]>();
    const group = (groups: Map<Element, Arrow[]>, element: Element, arrow: Arrow) => {
      const members = groups.get(element);
      if (members) members.push(arrow);
      else groups.set(element, [arrow]);
    };
    for (const arrow of this.arrows.values()) {
      if (arrow.leaving || !arrow.from.found || !arrow.to.found) continue;
      group(heads, arrow.to.found.element, arrow);
      group(tails, arrow.from.found.element, arrow);
    }
    const order = (members: Arrow[], other: "from" | "to", end: "head" | "tail") => {
      const along = (arrow: Arrow) => {
        const { left, width, top, height } = arrow[other].found!.rect;
        return arrow.sideways && end === "head" ? top + height / 2 : left + width / 2;
      };
      members.sort((a, b) => along(a) - along(b) || (a.relation.key < b.relation.key ? -1 : 1));
      members.forEach((arrow, index) => {
        const slot = index - (members.length - 1) / 2;
        const was = arrow[end].slot;
        const next = arrow.born === null || Math.abs(slot - was) < 0.01 ? slot : was + (slot - was) * share;
        arrow[end] = { slot: next, count: members.length };
      });
    };
    for (const members of heads.values()) order(members, "from", "head");
    for (const members of tails.values()) order(members, "to", "tail");
  }

  /** Draws one arrow for this frame. True while it has further to go. */
  private drawArrow(arrow: Arrow, labels: readonly Label[], input: StageInput, now: number, elapsed: number): boolean {
    const { relation, from, to } = arrow;
    if (!from.found || !to.found) {
      if (arrow.leaving) arrow.strength = 0;
      return false;
    }
    const scale = arrowScale();
    const target = to.found.rect;
    const stub = from.found.element === to.found.element;
    const card: Box | null = stub ? null : boxOf(from.found.rect);
    if (arrow.born === null) {
      const start = card ?? stubPoint(target);
      const end = boxOf(target);
      arrow.sideways = Math.abs(end.x - start.x) > Math.abs(end.y - start.y);
    }
    const start = card ? tailPoint(card, arrow.tail, scale) : stubPoint(target);
    const isPlate = relation.seat !== undefined || to.found.element.hasAttribute("data-player-hud");
    const end = isPlate
      ? plateTipPoint(target, aimOf(to.found, relation.seat), start, arrow.head, scale)
      : cardTipPoint(boxOf(target), start, arrow.head, arrow.sideways, scale);
    if (arrow.born === null) {
      arrow.bow = stub ? 0 : chooseBow(start, end, labels, (relation.objectIds ?? []).map(String));
      arrow.born = now;
    }

    const fromMoves = settle(from, start, now, input.motionScale);
    const toMoves = settle(to, end, now, input.motionScale);
    const whole = curveOf(from.point!, to.point!, arrow.bow);
    const out = arrow.comesOut && input.motionScale > 0 ? ease((now - arrow.born) / (DRAW_MS * input.motionScale)) : 1;
    arrow.drawing.draw(whole, out < 1 ? drawnPart(whole, out) : whole, card, {
      scale,
      blocked: relation.blocked,
      concerning: relation.concerning,
      minimal: input.minimal,
    });

    const goal = this.strengthOf(arrow, input, now);
    if (arrow.born === now && !arrow.comesOut) arrow.strength = goal;
    const step = input.motionScale > 0 ? elapsed / (FADE_MS * input.motionScale) : 1;
    const change = goal - arrow.strength;
    arrow.strength = Math.abs(change) <= step ? goal : arrow.strength + Math.sign(change) * step;
    arrow.drawing.group.setAttribute("opacity", String(arrow.strength));
    return fromMoves || toMoves || out < 1 || arrow.strength !== goal
      || (arrow.lostAt !== null && now - arrow.lostAt <= LOST_MS)
      || [arrow.head, arrow.tail].some(({ slot, count }) => !Number.isInteger(slot + (count - 1) / 2));
  }

  private strengthOf(arrow: Arrow, { focus, damageDone }: StageInput, now: number): number {
    if (arrow.leaving || this.struck || damageDone) return 0;
    if (arrow.lostAt !== null && now - arrow.lostAt > LOST_MS) return 0;
    return focus && !arrowAttachedToFocus(focus, arrow.relation) ? ARROW_DIMMED_OPACITY : 1;
  }

  private cutLabels(labels: readonly Label[]): void {
    const outline = labels.map(outlinePath).join("");
    if (outline === this.shownLabels) return;
    this.shownLabels = outline;
    for (const path of this.labels) path.setAttribute("d", outline);
  }
}

/** Where `element` shows, read once per frame. The still picture a seat shows while it
 *  finds its size repeats its cards; only the cards themselves count. */
function rectOf(element: Element, seen: Map<Element, LiveRect | null>): LiveRect | null {
  let rect = seen.get(element);
  if (rect === undefined) {
    rect = element.closest("[data-seat-hold]") ? null : shownRect(element);
    seen.set(element, rect);
  }
  return rect;
}

/** The first surface that shows, in the order the selectors name them. */
function findEnd(
  selectors: AnchorSelectors,
  matches: Map<string, NodeListOf<Element>>,
  seen: Map<Element, LiveRect | null>,
): FoundEnd | null {
  for (const selector of selectors) {
    let elements = matches.get(selector);
    if (!elements) {
      elements = document.querySelectorAll(selector);
      matches.set(selector, elements);
    }
    for (const element of elements) {
      const rect = rectOf(element, seen);
      if (rect) return { element, rect };
    }
  }
  return null;
}

function isSeen(end: FoundEnd | null, seen: ReadonlyMap<Element, LiveRect | null>): boolean {
  return end !== null && Boolean(seen.get(end.element));
}

/** Where on a plate to point: its life total, or its middle. */
function aimOf({ element, rect }: FoundEnd, seat: number | undefined): number {
  const life = seat === undefined ? null : element.querySelector(`[data-life-total="${seat}"]`)?.getBoundingClientRect();
  return life && life.width > 0 ? life.left + life.width / 2 : rect.left + rect.width / 2;
}

/** Moves an end to `point`: with its card at once, to another surface in a glide. True while gliding. */
function settle(end: End, point: Point, now: number, motionScale: number): boolean {
  const element = end.found!.element;
  if (end.attached !== element) {
    end.attached = element;
    end.glide = end.point && motionScale > 0
      ? { dx: end.point.x - point.x, dy: end.point.y - point.y, at: now }
      : null;
  }
  const left = end.glide ? 1 - ease((now - end.glide.at) / (GLIDE_MS * motionScale)) : 0;
  if (!end.glide || !(left > 0)) {
    end.glide = null;
    end.point = point;
    return false;
  }
  end.point = { x: point.x + end.glide.dx * left, y: point.y + end.glide.dy * left };
  return true;
}

function readLabels(seen: Map<Element, LiveRect | null>): Label[] {
  const labels: Label[] = [];
  for (const card of document.querySelectorAll("[data-permanent-card]")) {
    const rect = rectOf(card, seen);
    if (!rect || rect.height === 0) continue;
    const ids = [card.getAttribute("data-permanent-card") ?? "", ...(card.getAttribute("data-grouped-ids")?.split(/\s+/) ?? [])];
    labels.push(...cardLabels(boxOf(rect), ids));
  }
  for (const count of document.querySelectorAll("[data-pile-count], [data-pile-count-overhang]")) {
    const rect = rectOf(count, seen);
    if (rect) labels.push({ ...boxOf(rect), ids: [] });
  }
  return labels;
}
