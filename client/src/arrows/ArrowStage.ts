import { closestPictured, coveredSeats, findPictured, picturedData, type CoveredSeat } from "../components/board/seatActivation.ts";
import { arrowAttachedToFocus, ARROW_DIMMED_OPACITY, ARROW_WAITING_OPACITY, type ArrowFocusTarget } from "../components/targeting/arrowVisuals.ts";
import { aimDecision } from "../game/boardAim.ts";
import { getPlayerId } from "../hooks/usePlayerId.ts";
import { useUiStore } from "../stores/uiStore.ts";
import { objectAnchorSelectors } from "../utils/objectAnchorSelector.ts";
import {
  cardsInMotion,
  keepPainted,
  outlined,
  shownRect,
  watchBoardMotion,
  type AnchorSelectors,
  type LiveRect,
} from "../hooks/useLiveElementRects.ts";
import {
  boxOf,
  cardTipPoint,
  contains,
  covers,
  chooseBow,
  cornersBetween,
  curveOf,
  drawnPart,
  fullBow,
  leanToward,
  outlinePath,
  plateEdge,
  plateTipPoint,
  pointAlong,
  stubPoint,
  tailPoint,
  uncovered,
  type Box,
  type Label,
  type Place,
  type Point,
} from "./arrowGeometry.ts";
import { useArrowDraftStore, type ArrowDraft, type ArrowEntry } from "./arrowEntries.ts";
import { ArrowDrawing, arrowSize, type ArrowPaint } from "./arrowLook.ts";
import type { ArrowRelation } from "./arrowRelations.ts";
import type { PlayerId } from "../adapter/types.ts";
import { visibleRect } from "../utils/visibleRect.ts";

const DRAW_MS = 260;
const FADE_MS = 150;
/** An end that passes from a card to the plate standing for it, or back, glides there. */
const GLIDE_MS = 200;
/** How fast arrows close up when a neighbour leaves. */
const CLOSE_UP_MS = 75;
/** A card can be off the page for a moment while the board is rebuilt around it. */
const LOST_MS = 250;
/** First strike and regular damage can follow each other closely. */
const STRIKE_HOLD_MS = 600;
/** A card on its way to a hit or back. How long that takes depends on its power and the
 *  player's animation speed, so it can outlast its step and the hold. */
const SWINGING = "[data-slamming]";
const STILL_FRAMES = 3;
/** An arrow counts as coming from another side once it lies this much more that way. */
const SIDE_MARGIN = 1.25;
/** A frame that took longer than this counts as this long. */
const LONGEST_FRAME_MS = 50;

export interface StageInput {
  readonly relations: readonly ArrowRelation[];
  /** What the player looks at closely: its arrows stay, the others step back. */
  readonly focus: ArrowFocusTarget | null;
  /** A panel that lies over the board, under the arrows: tips keep to what it leaves in view. */
  readonly cover?: string;
  /** 0 shows every change at once. */
  readonly motionScale: number;
  /** On either change, existing relations are already there instead of coming out again. */
  readonly generation: number;
  readonly rewind: number;
  /** Combat damage is on screen right now. */
  readonly striking: boolean;
  /** The presentation playing now; one run can deal damage in several steps. */
  readonly run: number | null;
  /** Changes when the player skips or the game drops a presentation. */
  readonly cancellation: number;
  /** This combat has dealt all its damage. */
  readonly damageDone: boolean;
}

interface FoundEnd {
  /** Null for a spot that no surface stands for. */
  readonly element: Element | null;
  readonly rect: LiveRect;
  /** A seat's plate rather than a card. */
  readonly plate: boolean;
  /** Where on it to point: a seat's life total, or the middle. */
  readonly aim: Point;
}

/** One end of an arrow: what it is attached to, and how far it still is from there. */
interface End {
  found: FoundEnd | null;
  /** The search came up empty this time; `found` is where it was before. */
  missing: boolean;
  /** Where it was drawn last, and whether that was on a plate. */
  point: Point | null;
  /** The same place as shares of the surface's size from its middle. */
  landing: Point | null;
  onPlate: boolean;
  /** Set while the end glides from `start`: to another surface, measured in pixels from
   *  where it goes, or to another place on this one (`onSurface`), in shares of its size. */
  glide: { readonly start: Point; readonly at: number; readonly onSurface: boolean } | null;
}

type EndAnchor = AnchorSelectors | Point;
type StageRelation = Omit<ArrowRelation, "to"> & { readonly to: EndAnchor };
type DragOwner = { readonly decision: string; readonly actor: PlayerId };

interface Arrow {
  relation: StageRelation;
  readonly drawing: ArrowDrawing;
  paint: ArrowPaint;
  from: End;
  to: End;
  /** When it first had both its ends; null until then. */
  born: number | null;
  /** Comes out of its card, rather than having been there already. */
  comesOut: boolean;
  /** How much of the line has come out, 0 to 1. It never goes back. */
  out: number;
  /** The game gave it another target, and the tip has yet to glide there. */
  turned: boolean;
  /** It took over the line of a drag, bend included. */
  inherits: boolean;
  /** The accepted handoff while its tip glides to the target. */
  handoff: DragOwner | null;
  /** The tip has yet to glide to another place on the same card or plate. */
  shifted: boolean;
  /** Where on its target the tip belonged last, as shares of the target's size from its middle. */
  goal: Point | null;
  /** The edge of its plate that the tip is at. */
  edge: ReturnType<typeof plateEdge> | null;
  bow: number;
  /** It comes from beside its target rather than from above or below. */
  fromBeside: boolean;
  /** Its tip stands in a column, as those do that all come from beside. */
  sideways: boolean;
  /** Which side of its target its row stands on, -1 to 1. */
  lean: number;
  head: Place;
  tail: Place;
  strength: number;
  leaving: boolean;
  lostAt: number | null;
}

/** A tip whose place on its target changes by more than this at once glides there. */
const PART_CHANGE = 0.15;

const ease = (share: number) => 1 - (1 - Math.min(1, Math.max(0, share))) ** 3;
const freshEnd = (): End => ({ found: null, missing: true, point: null, landing: null, onPlate: false, glide: null });

function aimRelation({ source, to }: ArrowEntry): StageRelation {
  return {
    key: "aim",
    tone: "block",
    source,
    from: objectAnchorSelectors(source),
    to,
    blocked: false,
    concerning: true,
  };
}

/**
 * Draws the arrows of one plane. An arrow is born once, stays the same element for as long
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
  private drawnAt = 0;
  /** How large lines, heads and spacing are; null until the first arrow is drawn. */
  private size: number | null = null;
  private struckUntil = 0;
  private struckRun: number | null = null;
  private struck = false;
  private stopWatching: (() => void) | null = null;
  private shownLabels = "";
  private cover: { readonly element: Element; readonly rect: LiveRect } | null = null;
  private aim: Arrow | null = null;
  private draft: ArrowDraft = { aim: null, continues: null };
  private draftOwner: DragOwner | null = null;

  /** `plane` holds the arrows; `labels` are the paths that make them see-through over text,
   *  and `solid` the one that undoes that where the cover hides the text. */
  constructor(
    private readonly plane: SVGGElement,
    private readonly labels: readonly SVGPathElement[],
    private readonly solid: SVGPathElement,
  ) {}

  /** Follow the drag without a React render. Its staged arrow arrives before the next draw. */
  follow(draft: ArrowDraft): void {
    if (!draft.aim && !draft.continues && !this.draft.aim && !this.draft.continues) return;
    if (draft.aim && !this.draft.aim) {
      const decision = aimDecision();
      this.draftOwner = decision === null ? null : { decision, actor: getPlayerId() };
    } else if (!draft.aim && !draft.continues) {
      this.draftOwner = null;
    }
    this.draft = draft;
    if (draft.aim || draft.continues || this.arrows.size > 0) this.wake();
  }

  private ownsHandoff(owner: DragOwner): boolean {
    return owner.actor === getPlayerId() && owner.decision === aimDecision();
  }

  private discardDraft(): void {
    const { continues } = this.draft;
    this.draft = { aim: null, continues: null };
    this.draftOwner = null;
    if (continues && useArrowDraftStore.getState().continues === continues) {
      useArrowDraftStore.setState({ continues: null });
    }
  }

  private noteAim(): void {
    const { aim, continues: next } = this.draft;
    if (aim) {
      if (this.aim?.relation.source === aim.source) {
        this.aim.relation = { ...this.aim.relation, to: aim.to };
      } else {
        // A line still fading from the last drag makes way as well: they share a key.
        const relation = aimRelation(aim);
        this.arrows.get(relation.key)?.drawing.group.remove();
        this.aim = this.create(relation, true);
        this.arrows.set(relation.key, this.aim);
      }
      this.aim.paint = aim.state === "free" ? "free" : "block";
      return;
    }
    const line = this.aim;
    this.aim = null;
    if (!next) {
      if (line) line.leaving = true;
      return;
    }
    const owner = this.draftOwner;
    const heir = this.arrows.get(next.key);
    // One chance: a later click on the same pair is a different immutable assignment map.
    this.discardDraft();
    if (heir && !heir.leaving && owner && this.ownsHandoff(owner)
      && next.assignments === useUiStore.getState().blockerAssignments) {
      heir.comesOut = false;
      heir.turned = true;
      heir.handoff = owner;
      heir.to.point = next.lift;
      if (line && line.born !== null) {
        Object.assign(heir, { bow: line.bow, strength: line.strength, inherits: true });
      }
      // A moved block has a different key. Don't also fade its old line.
      for (const [key, old] of this.arrows) {
        if (old !== line && !(old.leaving && old.relation.tone === "block"
          && old.relation.source === heir.relation.source)) continue;
        old.drawing.group.remove();
        this.arrows.delete(key);
      }
      return;
    }
    if (line) line.leaving = true;
  }

  update(input: StageInput): void {
    const wanted = new Map(input.relations.map((relation) => [relation.key, relation]));
    const newGame = input.generation !== this.input?.generation;
    const present = newGame || input.rewind !== this.input?.rewind;
    if (present) this.startOver(wanted, newGame);
    if (input.cancellation !== this.input?.cancellation) this.struck = false;
    this.input = input;
    const freed: Arrow[] = [];
    for (const [key, arrow] of this.arrows) {
      if (arrow === this.aim) continue;
      const relation = wanted.get(key);
      if (relation) {
        // A spell can be given another target: the same arrow turns to it.
        const previous = arrow.relation.to;
        if ("x" in previous || relation.to[0] !== previous[0]) arrow.turned = true;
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
        arrow.turned = true;
        arrow.drawing.group.dataset.arrowKey = key;
        this.arrows.set(key, arrow);
      } else {
        this.arrows.set(key, this.create(relation, present));
      }
    }
    for (const arrow of freed) {
      arrow.leaving = true;
      arrow.handoff = null;
    }
    if (this.arrows.size > 0) this.wake();
  }

  dispose(): void {
    this.discardDraft();
    if (this.frame !== 0) cancelAnimationFrame(this.frame);
    this.frame = 0;
    this.sleep();
    for (const { drawing } of this.arrows.values()) drawing.group.remove();
    this.arrows.clear();
  }

  /** On a game or rewind reset, an arrow for the same pair keeps its element and is simply there. */
  private startOver(wanted: ReadonlyMap<string, ArrowRelation>, newGame: boolean): void {
    this.struck = false;
    // A late rewind notice need not end the restored decision's drag or glide.
    if (newGame || !this.draftOwner || !this.ownsHandoff(this.draftOwner)) {
      this.discardDraft();
      this.aim = null;
    } else if (this.draft.aim && this.aim?.relation.source !== this.draft.aim.source) {
      this.aim = null;
    }
    this.size = null;
    for (const [key, arrow] of this.arrows) {
      if (arrow === this.aim || (!newGame && arrow.handoff && !arrow.leaving
        && arrow.to.glide && wanted.has(key) && this.ownsHandoff(arrow.handoff))) continue;
      arrow.handoff = null;
      if (wanted.has(key)) {
        Object.assign(arrow, { from: freshEnd(), to: freshEnd(), born: null, comesOut: false, inherits: false, leaving: false, lostAt: null, goal: null });
      } else {
        arrow.drawing.group.remove();
        this.arrows.delete(key);
      }
    }
  }

  private create(relation: StageRelation, present: boolean): Arrow {
    const drawing = new ArrowDrawing(this.plane);
    drawing.group.dataset.arrowKey = relation.key;
    return {
      relation,
      drawing,
      paint: relation.tone,
      inherits: false,
      handoff: null,
      from: freshEnd(),
      to: freshEnd(),
      born: null,
      comesOut: !present,
      out: 0,
      turned: false,
      shifted: false,
      goal: null,
      edge: null,
      bow: 0,
      fromBeside: false,
      sideways: false,
      lean: 0,
      head: { slot: 0, count: 1 },
      tail: { slot: 0, count: 1 },
      strength: 0,
      leaving: false,
      lostAt: null,
    };
  }

  private readonly wake = (): void => {
    this.stillFrames = 0;
    if (!this.stopWatching) {
      this.stopWatching = watchBoardMotion({ wake: this.wake, wakeAnimated: this.wake, wakeSettled: this.wake });
      this.watchSeats();
    }
    if (this.frame === 0) this.frame = requestAnimationFrame(this.tick);
  };

  /** Reports after the page is laid out and before it is painted. Cards and plates can
   *  change size without anything else happening, and `tick` asks for a report each frame. */
  private readonly sizes = typeof ResizeObserver === "undefined" ? null : new ResizeObserver(() => this.catchUp());
  private readonly sized = new Set<Element>();
  /** A seat's still picture can come away after this frame's `tick`: its cards then show
   *  elsewhere at once, and nothing need have changed size. */
  private readonly seats = typeof MutationObserver === "undefined" ? null : new MutationObserver(() => {
    this.watchSeats();
    this.catchUp(true);
  });

  private watchSeats(): void {
    this.seats?.observe(document.body, { subtree: true, attributes: true, attributeFilter: ["data-seat-held"] });
    // After a press the seat is given back first, and its picture goes later.
    for (const { picture } of coveredSeats()) if (picture.parentElement) this.seats?.observe(picture.parentElement, { childList: true });
  }

  private watchSizes(): void {
    const wanted = new Set<Element>([document.documentElement, document.body]);
    for (const { from, to } of this.arrows.values()) {
      if (from.found?.element) wanted.add(from.found.element);
      if (to.found?.element) wanted.add(to.found.element);
    }
    for (const element of this.sized) {
      if (wanted.has(element)) continue;
      this.sized.delete(element);
      this.sizes?.unobserve(element);
    }
    for (const element of wanted) {
      if (this.sized.has(element)) continue;
      this.sized.add(element);
      this.sizes?.observe(element);
    }
  }

  private sleep(): void {
    this.sizes?.disconnect();
    this.sized.clear();
    this.seats?.disconnect();
    this.stopWatching?.();
    this.stopWatching = null;
  }

  /** The board fits its cards in frames of its own, which can come after this one's `tick`.
   *  Draws again then, so no arrow is painted where its card no longer is. With `anyway`
   *  also when no arrow's end moved: the names under a line can have. */
  private catchUp(anyway = false): void {
    if (!this.input || this.arrows.size === 0) return;
    if (this.showsSomething(this.input)) {
      const seen = glance();
      if (!this.findEnds(seen, this.drawnAt) && !anyway) return;
      this.draw(this.input, seen, this.drawnAt, 0);
    }
    this.wake();
  }

  /** Nothing of a combat that has dealt its damage shows, whatever moves meanwhile. A drag does. */
  private showsSomething({ damageDone }: StageInput): boolean {
    return this.aim !== null || !(damageDone || this.struck) || [...this.arrows.values()].some(({ strength }) => strength > 0);
  }

  private readonly tick = (now: number): void => {
    this.frame = 0;
    const input = this.input;
    if (!input) return;
    const elapsed = this.lastFrame === 0 ? 0 : Math.min(LONGEST_FRAME_MS, now - this.lastFrame);
    this.lastFrame = now;
    this.noteAim();
    this.noteStrike(input, now);

    if (!this.showsSomething(input)) {
      for (const [key, arrow] of this.arrows) {
        if (!arrow.leaving) continue;
        arrow.drawing.group.remove();
        this.arrows.delete(key);
      }
      this.rest(this.struck);
      return;
    }

    this.drawnAt = now;
    // All reading first, then all writing, so the page is laid out once.
    const seen = glance();
    this.findEnds(seen, now);
    const busy = this.draw(input, seen, now, elapsed);
    this.watchSizes();
    this.sizes?.unobserve(document.documentElement);
    this.sizes?.observe(document.documentElement);
    this.rest(busy || this.struck || input.run !== null);
  };

  /** Finds both ends of every arrow. True when one is on another surface or has moved. */
  private findEnds(seen: Seen, now: number): boolean {
    const cover = this.input?.cover ? document.querySelector(this.input.cover) : null;
    const rect = cover && rectOf(cover, seen);
    let changed = !sameRect(this.cover?.rect ?? null, rect);
    this.cover = cover && rect ? { element: cover, rect } : null;
    for (const arrow of this.arrows.values()) {
      if (arrow.handoff && !this.ownsHandoff(arrow.handoff)) arrow.handoff = null;
      // What it found belongs to the target it no longer has.
      if (arrow.turned) arrow.to.found = null;
      for (const [end, selectors, seat] of [
        [arrow.from, arrow.relation.from, undefined],
        [arrow.to, arrow.relation.to, arrow.relation.seat],
      ] as const) {
        const { found, missing } = end;
        if (arrow.leaving) follow(end, seen);
        else look(end, selectors, seat, seen, arrow.relation.tone === "target");
        if (end.missing !== missing || movedFrom(found, end.found)) changed = true;
      }
      // A spell's row that is hidden or folded away takes its arrows along at once.
      if (arrow.leaving && arrow.relation.tone === "target" && !isPainted(arrow.from.found?.element)) arrow.from = freshEnd();
      // Nothing shows its new target: it doesn't go on pointing at the old one.
      if (arrow.turned && arrow.to.missing) arrow.to = freshEnd();
      arrow.lostAt = arrow.from.missing || arrow.to.missing ? arrow.lostAt ?? now : null;
    }
    return changed;
  }

  /** Draws every arrow. True while one has further to go. */
  private draw(input: StageInput, seen: Seen, now: number, elapsed: number): boolean {
    const labels = (this.arrows.size > 0 ? readLabels(seen) : []).filter((label) => !this.cover || !covers(this.cover.rect, label));
    const share = input.motionScale === 0 ? 1 : 1 - Math.exp(-elapsed / CLOSE_UP_MS);
    const closingUp = this.shareEnds(share);

    let busy = this.fitSize(share) || closingUp;
    for (const [key, arrow] of this.arrows) {
      if (this.drawArrow(arrow, labels, input, now, elapsed)) busy = true;
      if (arrow.leaving && arrow.strength === 0) {
        arrow.drawing.group.remove();
        this.arrows.delete(key);
      }
    }
    this.cutLabels(labels);
    return busy;
  }

  /** Asks for the next frame, or stops until something moves again. */
  private rest(busy: boolean): void {
    if (this.arrows.size === 0) {
      this.lastFrame = 0;
      this.size = null;
      this.sleep();
      return;
    }
    this.stillFrames = busy || cardsInMotion() ? 0 : this.stillFrames + 1;
    if (this.stillFrames < STILL_FRAMES) this.frame = requestAnimationFrame(this.tick);
    else this.lastFrame = 0;
  }

  /** Arrows make way for combat damage, and come back if the combat goes on. */
  private noteStrike({ striking, run }: StageInput, now: number): void {
    if (striking || (this.struck && run !== null && run === this.struckRun)) {
      this.struck = true;
      this.struckRun = run;
      this.struckUntil = now + STRIKE_HOLD_MS;
    } else if (this.struck && now >= this.struckUntil && !document.querySelector(SWINGING)) {
      this.struck = false;
    }
  }

  /** Sizes all arrows alike: by the cards they come from, and by how many there are. */
  private fitSize(share: number): boolean {
    const arrows = [...this.arrows.values()].filter(({ leaving, from, to }) => !leaving && from.found && to.found);
    if (arrows.length === 0) return false;
    const widths = arrows.flatMap(({ from, to }) => [from.found!, to.found!].filter(({ plate }) => !plate).slice(0, 1))
      .map(({ rect }) => boxOf(rect).width).sort((a, b) => a - b);
    const goal = arrowSize(widths[Math.floor(widths.length / 2)] ?? 0, arrows.length);
    if (this.size === null || Math.abs(goal - this.size) < 0.005) {
      this.size = goal;
      return false;
    }
    this.size += (goal - this.size) * share;
    return true;
  }

  /** Tips on one card or plate stand side by side, in the order their arrows come from;
   *  so do the tails that leave one pile. True while they still close up. */
  private shareEnds(share: number): boolean {
    let closingUp = false;
    const heads = new Map<Element, Arrow[]>();
    const tails = new Map<Element, Arrow[]>();
    const group = (groups: Map<Element, Arrow[]>, element: Element | null, arrow: Arrow) => {
      if (!element) return;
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
        const goal = { slot: index - (members.length - 1) / 2, count: members.length };
        const { slot, count } = arrow[end];
        const there = Math.abs(goal.slot - slot) + Math.abs(goal.count - count) < 0.02;
        if (arrow.born !== null && !there) closingUp = true;
        // Place and number close up together, so the row never outgrows its card on the way.
        arrow[end] = arrow.born === null || there
          ? goal
          : { slot: slot + (goal.slot - slot) * share, count: count + (goal.count - count) * share };
      });
    };
    for (const members of heads.values()) {
      const to = boxOf(members[0].to.found!.rect);
      const sources = members.map((arrow) => boxOf(arrow.from.found!.rect));
      members.forEach((arrow, index) => {
        const beside = Math.abs(sources[index].x - to.x);
        const above = Math.abs(sources[index].y - to.y);
        // Near the diagonal it keeps its side, so a small move doesn't turn the row.
        const margin = arrow.born === null || arrow.turned ? 1 : SIDE_MARGIN;
        if (beside > above * margin) arrow.fromBeside = true;
        else if (above > beside * margin) arrow.fromBeside = false;
      });
      // One row for all of them, or neighbours from different sides would cross at the tip.
      const sideways = members.every(({ fromBeside }) => fromBeside);
      const lean = leanToward(to, sources, sideways);
      for (const arrow of members) {
        if (arrow.sideways !== sideways && arrow.born !== null) arrow.shifted = true;
        const there = arrow.born === null || arrow.turned || arrow.shifted || Math.abs(lean - arrow.lean) < 0.02;
        if (!there) closingUp = true;
        arrow.lean = there ? lean : arrow.lean + (lean - arrow.lean) * share;
        arrow.sideways = sideways;
      }
      order(members, "from", "head");
    }
    for (const members of tails.values()) order(members, "to", "tail");
    return closingUp;
  }

  /** Draws one arrow for this frame. True while it has further to go. */
  private drawArrow(arrow: Arrow, labels: readonly Label[], input: StageInput, now: number, elapsed: number): boolean {
    const { relation, from, to } = arrow;
    if (!from.found || !to.found) {
      // What is still drawn is from before an undo, or never came.
      arrow.strength = 0;
      arrow.drawing.group.setAttribute("opacity", "0");
      return false;
    }
    const scale = this.size ?? 1;
    const target = to.found.rect;
    const stub = from.found.element === to.found.element;
    const card: Box | null = stub ? null : boxOf(from.found.rect);
    const start = card ? tailPoint(card, arrow.tail, scale) : stubPoint(target);
    const end = !to.found.element ? to.found.aim : to.found.plate
      ? this.plateTip(to.found, start, arrow.head, scale)
      : cardTipPoint(this.inView(to.found), arrow.head, arrow.sideways, arrow.lean, scale);
    if (arrow === this.aim) arrow.bow = fullBow(Math.hypot(end.x - start.x, end.y - start.y));
    else if (arrow.born === null && !arrow.inherits) arrow.bow = stub ? 0 : this.bowFor(relation, start, end, labels);
    arrow.born ??= now;

    // The start is always on its card. The tip glides only to another target or between a
    // card and the plate standing for it; a card built anew takes its arrow along at once.
    from.point = start;
    const edge = to.found.plate ? plateEdge(target, start) : null;
    if (edge && arrow.edge && edge !== arrow.edge) arrow.shifted = true;
    arrow.edge = edge;
    const middle = boxOf(target);
    if (this.cover && middle.width > 0 && middle.height > 0) {
      const goal = { x: (end.x - middle.x) / middle.width, y: (end.y - middle.y) / middle.height };
      // The panel's edge has passed and another part of the target is the one in view.
      if (arrow.goal && Math.hypot(goal.x - arrow.goal.x, goal.y - arrow.goal.y) > PART_CHANGE) arrow.shifted = true;
      arrow.goal = goal;
    }
    if (!to.missing && (arrow.turned || to.onPlate !== to.found.plate)) {
      to.glide = to.point && { start: { x: to.point.x - end.x, y: to.point.y - end.y }, at: now, onSurface: false };
    } else if (!to.missing && arrow.shifted && to.landing) {
      // On the same card it glides from where it stood on it, wherever and however large the card is now.
      to.glide = { start: to.landing, at: now, onSurface: true };
    }
    to.onPlate = to.found.plate;
    const toMoves = glide(to, end, middle, scale, now, input.motionScale);
    to.landing = { x: (to.point!.x - middle.x) / (middle.width || 1), y: (to.point!.y - middle.y) / (middle.height || 1) };
    if (!to.missing) {
      arrow.turned = false;
      arrow.shifted = false;
    }
    if (!to.glide && !arrow.turned && !arrow.shifted) arrow.handoff = null;
    const whole = curveOf(start, to.point!, arrow.bow);
    arrow.out = arrow.comesOut && input.motionScale > 0 ? Math.min(1, arrow.out + elapsed / (DRAW_MS * input.motionScale)) : 1;
    arrow.drawing.draw(whole, arrow.out < 1 ? drawnPart(whole, ease(arrow.out)) : whole, card, {
      paint: arrow.paint,
      size: scale,
      dashed: relation.blocked || arrow.paint === "free",
      concerning: relation.concerning,
    });

    const goal = this.strengthOf(arrow, input, now);
    if (arrow.born === now && !arrow.comesOut) arrow.strength = goal;
    const step = input.motionScale > 0 ? elapsed / (FADE_MS * input.motionScale) : 1;
    const change = goal - arrow.strength;
    arrow.strength = Math.abs(change) <= step ? goal : arrow.strength + Math.sign(change) * step;
    arrow.drawing.group.setAttribute("opacity", String(arrow.strength));
    return toMoves || arrow.out < 1 || arrow.strength !== goal
      || (arrow.lostAt !== null && now - arrow.lostAt <= LOST_MS);
  }

  /** Beside the plate, or on the part of it that shows when a panel lies over that place. */
  private plateTip({ element, rect, aim }: FoundEnd, start: Point, head: Place, scale: number): Point {
    const tip = plateTipPoint(rect, aim, start, head, scale);
    if (!this.cover || this.cover.element.contains(element) || !covers(this.cover.rect, tip)) return tip;
    return cardTipPoint(uncovered(boxOf(rect), this.cover.rect), head, false, 0, scale);
  }

  /** The card a tip points at, or the part of it beside the panel that lies over it. */
  private inView({ element, rect }: FoundEnd): Box {
    const card = boxOf(rect.painted ?? rect);
    const cover = this.cover && !this.cover.element.contains(element) ? this.cover.rect : null;
    return uncovered(card, cover, rect.painted && rect);
  }

  /** Chosen once, when the arrow appears. Arrows that come or go later don't change it. */
  private bowFor(relation: StageRelation, start: Point, end: Point, labels: readonly Label[]): number {
    const drawn = [...this.arrows.values()].flatMap(({ leaving, born, bow, from, to }) =>
      (!leaving && born !== null && from.point && to.point ? [curveOf(from.point, to.point, bow)] : []));
    return chooseBow(start, end, labels, (relation.objectIds ?? []).map(String), drawn);
  }

  private strengthOf(arrow: Arrow, { focus, damageDone }: StageInput, now: number): number {
    if (arrow.lostAt !== null && now - arrow.lostAt > LOST_MS) return 0;
    if (arrow === this.aim) return 1;
    if (arrow.leaving || this.struck || damageDone) return 0;
    if (focus && !arrowAttachedToFocus(focus, arrow.relation)) return ARROW_DIMMED_OPACITY;
    return arrow.relation.waiting ? ARROW_WAITING_OPACITY : 1;
  }

  private cutLabels(labels: readonly Label[]): void {
    // A tip that keeps to the strip beside the panel can only stand on the card's name.
    const tips = this.cover ? [...this.arrows.values()].flatMap(({ to }) => (to.point && !to.glide ? [to.point] : [])) : [];
    const outline = labels.filter((label) => !tips.some((tip) => contains(label, tip))).map(outlinePath).join("");
    const cover = this.cover ? outlinePath(boxOf(this.cover.rect)) : "";
    if (outline + cover === this.shownLabels) return;
    this.shownLabels = outline + cover;
    for (const path of this.labels) path.setAttribute("d", outline);
    this.solid.setAttribute("d", cover);
  }
}

/** A card, plate or label on the page, and what the player sees of it: itself, or its
 *  part of the still picture that covers its seat. */
interface Surface {
  readonly element: Element;
  readonly shown: Element;
}

/** What one frame has read from the page, so nothing is read twice. */
interface Seen {
  readonly rects: Map<Element, LiveRect | null>;
  readonly surfaces: Map<string, { readonly showing: readonly Surface[]; readonly arriving: boolean }>;
  /** Seats that find their size: a still picture covers each, and the cards underneath are
   *  laid out unseen. */
  readonly covered: readonly CoveredSeat[];
}

const glance = (): Seen => ({ rects: new Map(), surfaces: new Map(), covered: coveredSeats() });

const isCovered = (element: Element, { covered }: Seen) => covered.some(({ content }) => content.contains(element));

/** Everything on screen that `selector` names. `arriving` when all there is lies under a
 *  picture taken before it came. */
function surfacesOf(selector: string, seen: Seen): { readonly showing: readonly Surface[]; readonly arriving: boolean } {
  let surfaces = seen.surfaces.get(selector);
  if (!surfaces) {
    const live = Array.from(document.querySelectorAll(selector));
    const showing = live.filter((element) => !isCovered(element, seen)).map((element) => ({ element, shown: element }));
    for (const seat of seen.covered) showing.push(...findPictured(seat, selector).map(({ copy, live: element }) => ({ element, shown: copy })));
    surfaces = { showing, arriving: showing.length === 0 && live.length > 0 };
    seen.surfaces.set(selector, surfaces);
  }
  return surfaces;
}

/** Where `shown` is on screen, read once per frame. */
function rectOf(shown: Element, seen: Seen): LiveRect | null {
  // A spell copy waiting to lift off has a reserved box but no visible surface.
  if (shown.getAttribute("data-copy-peel") === "waiting") return null;
  let rect = seen.rects.get(shown);
  if (rect === undefined) {
    rect = shownRect(shown, picturedData(shown) ? picturedRect : undefined);
    seen.rects.set(shown, rect);
  }
  return rect;
}

/** The box of a card in a still picture, held to its row's edge as the live card's is. */
function picturedRect(copy: Element): LiveRect {
  const whole = copy.getBoundingClientRect();
  const rect = visibleRect(copy, whole, closestPictured);
  const { left, top, width, height } = rect;
  return sameBox(rect, whole) ? outlined(copy, { left, top, width, height }) : keepPainted(copy, { left, top, width, height }, whole);
}

const sameBox = (a: DOMRect, b: DOMRect) => a.left === b.left && a.top === b.top && a.width === b.width && a.height === b.height;

function movedFrom(before: FoundEnd | null, now: FoundEnd | null): boolean {
  if (!before || !now) return before !== now;
  return before.element !== now.element || Math.abs(before.aim.x - now.aim.x) + Math.abs(before.aim.y - now.aim.y) > 0.1
    || !sameRect(before.rect, now.rect);
}

function sameRect(one: LiveRect | null, other: LiveRect | null): boolean {
  if (!one || !other) return one === other;
  return Math.abs(one.left - other.left) + Math.abs(one.top - other.top)
    + Math.abs(one.width - other.width) + Math.abs(one.height - other.height) <= 0.1;
}

const isPainted = (element: Element | null | undefined) =>
  !!element?.isConnected && getComputedStyle(element).visibility !== "hidden";

/** Finds the first surface that shows, in the order the selectors name them. With
 *  `boardFirst` one in an open window counts only when the board has none: the window
 *  lies over the arrows. */
function look(end: End, selectors: EndAnchor, seat: PlayerId | undefined, seen: Seen, boardFirst: boolean): void {
  if ("x" in selectors) {
    end.found = { element: null, rect: { left: selectors.x, top: selectors.y, width: 0, height: 0 }, plate: false, aim: selectors };
    end.missing = false;
    return;
  }
  let arriving = false;
  let inWindow: FoundEnd | null = null;
  for (const selector of selectors) {
    const plate = selector.includes("[data-player-hud=");
    // A card on its way is no reason to point at its player.
    if (plate && arriving) break;
    const surfaces = surfacesOf(selector, seen);
    arriving ||= surfaces.arriving;
    for (const { element, shown } of surfaces.showing) {
      const rect = rectOf(shown, seen);
      if (!rect) continue;
      const found = { element, rect, plate, aim: plate ? aimOf(shown, rect, seat, seen) : middleOf(rect) };
      if (boardFirst && element.closest('[aria-modal="true"]')) {
        inWindow ??= found;
        continue;
      }
      end.found = found;
      end.missing = false;
      return;
    }
  }
  if (inWindow) end.found = inWindow;
  // Until the picture that doesn't have it yet comes away, an arrow stays where it was.
  end.missing = !inWindow && !(arriving && end.found);
}

/** A leaving arrow stays with the surfaces it had. Its card may show up in another zone,
 *  and the arrow has no business there. */
function follow(end: End, seen: Seen): void {
  if (!end.found?.element?.isConnected || isCovered(end.found.element, seen)) return;
  const rect = rectOf(end.found.element, seen);
  if (!rect) return;
  const { rect: before, aim } = end.found;
  end.found = { ...end.found, rect, aim: { x: aim.x + rect.left - before.left, y: aim.y + rect.top - before.top } };
}

/** Where on a plate to point: its life total, or its middle. */
function aimOf(plate: Element, rect: LiveRect, seat: PlayerId | undefined, seen: Seen): Point {
  const selector = `[data-life-total="${seat}"]`;
  const life = seat === undefined
    ? undefined
    : surfacesOf(selector, seen).showing.find(({ shown }) => plate.contains(shown))?.shown.getBoundingClientRect();
  return middleOf(life && life.width > 0 ? life : rect);
}

const middleOf = ({ left, top, width, height }: LiveRect): Point => ({ x: left + width / 2, y: top + height / 2 });

/** Puts an end at `point` on `surface`, or on its way there: straight over a card, round
 *  the outside of a plate. True while gliding. */
function glide(end: End, point: Point, surface: Box, scale: number, now: number, motionScale: number): boolean {
  const left = end.glide && motionScale > 0 ? 1 - ease((now - end.glide.at) / (GLIDE_MS * motionScale)) : 0;
  if (!end.glide || !(left > 0)) {
    end.glide = null;
    end.point = point;
    return false;
  }
  const { start, onSurface } = end.glide;
  const from = onSurface
    ? { x: surface.x + start.x * surface.width, y: surface.y + start.y * surface.height }
    : { x: point.x + start.x, y: point.y + start.y };
  const round = onSurface && end.found?.plate ? cornersBetween(end.found.rect, from, point, scale) : [];
  end.point = pointAlong([from, ...round, point], 1 - left);
  return true;
}

const PERMANENT = "data-permanent-card";

/** The data attribute an element has, or had when the still picture it belongs to was taken. */
const dataOf = (shown: Element, name: string) => picturedData(shown)?.get(name) ?? shown.getAttribute(name);

/** What the labels on one card have in common. */
interface LabelledCard {
  readonly ids: readonly string[];
  readonly angleDeg: number;
  /** How much of the card and what sticks out of it its row and the window let show. */
  readonly view: LiveRect | null;
}

/** A label sticks out of its card by less than this much of the card's width. */
const OVERHANG = 0.5;

function readCard(card: Element): LabelledCard {
  const whole = card.getBoundingClientRect();
  const { left, top, width, height } = whole;
  const out = width * OVERHANG;
  // Looked up once for a card: going through everything around each label costs far more.
  const view = shownRect(card, () => visibleRect(
    card, new DOMRect(left - out, top - out, width + 2 * out, height + 2 * out), picturedData(card) ? closestPictured : undefined,
  ));
  return {
    ids: [dataOf(card, PERMANENT) ?? "", ...(dataOf(card, "data-grouped-ids")?.split(/\s+/) ?? [])],
    angleDeg: outlined(card, { left, top, width, height }).outline?.angleDeg ?? 0,
    view,
  };
}

function readLabels(seen: Seen): Label[] {
  const labels: Label[] = [];
  for (const { shown } of surfacesOf("[data-pile-count], [data-permanent-count]", seen).showing) {
    const rect = rectOf(shown, seen);
    if (rect) labels.push({ ...boxOf(rect), ids: [] });
  }
  const cards = new Map<Element, LabelledCard>();
  for (const { shown } of surfacesOf("[data-card-label], [data-loyalty-badge='total']", seen).showing) {
    const element = picturedData(shown) ? closestPictured(shown, `[${PERMANENT}]`) : shown.closest(`[${PERMANENT}]`);
    if (!element) continue;
    let card = cards.get(element);
    if (!card) cards.set(element, card = readCard(element));
    const rect = card.view && within(turnedRect(shown, card.angleDeg), card.view);
    if (rect) labels.push({ ...boxOf(rect), ids: card.ids });
  }
  return labels;
}

/** The part of `rect` inside `view`, or null when there is none. */
function within(rect: LiveRect, view: LiveRect): LiveRect | null {
  const left = Math.max(rect.left, view.left);
  const top = Math.max(rect.top, view.top);
  const width = Math.min(rect.left + rect.width, view.left + view.width) - left;
  const height = Math.min(rect.top + rect.height, view.top + view.height) - top;
  if (width <= 0 || height <= 0) return null;
  // A label cut short no longer has its own middle to turn about.
  return width < rect.width - 0.01 || height < rect.height - 0.01 ? { left, top, width, height } : rect;
}

/** The box of something on a card that lies turned by `angleDeg`. Working out the turn of
 *  each part by itself would read the styles of everything around it, every frame. */
function turnedRect(part: Element, angleDeg: number): LiveRect {
  const { left, top, width, height } = part.getBoundingClientRect();
  const bounds = { left, top, width, height };
  if (angleDeg === 0 || !(part instanceof HTMLElement)) return bounds;
  const cos = Math.abs(Math.cos(angleDeg * Math.PI / 180));
  const sin = Math.abs(Math.sin(angleDeg * Math.PI / 180));
  const across = part.offsetWidth * cos + part.offsetHeight * sin;
  if (across === 0) return bounds;
  // The seat's zoom scales what is drawn, not the size it was laid out at.
  const zoom = width / across;
  return { ...bounds, outline: { width: part.offsetWidth * zoom, height: part.offsetHeight * zoom, angleDeg } };
}
