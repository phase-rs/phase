import type { Box, Curve } from "./arrowGeometry.ts";
import { reachToward } from "./arrowGeometry.ts";
import type { ArrowTone } from "./arrowRelations.ts";

const SVG = "http://www.w3.org/2000/svg";
/** An aim over nothing it may choose has no meaning yet, so it has no colour either. */
export type ArrowPaint = ArrowTone | "free";

const COLORS: Record<ArrowPaint, string> = { attack: "#fb923c", block: "#38bdf8", target: "#facc15", free: "#94a3b8" };
const SHADE = "#000";

/** Widths at size 1, in px. */
const LINE_WIDTH = 3.5;
/** The dark edge that keeps the line readable on card art, on both sides together. */
const EDGE_WIDTH = 2;
/** How strong the line is on its way, between its card and its tip. */
const MIDWAY_STRENGTH = 0.45;
/** In line widths. */
const HEAD = { length: 3.9, half: 2.2, notch: 1 };
const THINNEST = 1.2;
/** An arrow between two other seats. */
const QUIET_SHARE = 0.8;
const DASH = 2.6;

/** The width of a card whose arrows have size 1 on a 1920px screen. */
const CARD_WIDTH = 150;
/** The more arrows there are, the thinner each one: from the fourth on, down to this share. */
const CROWD_STEP = 0.035;
const CROWD_LEAST = 0.65;

/** How large lines, heads and spacing are next to cards this wide, with this many arrows. */
export function arrowSize(cardWidth: number, count: number): number {
  const card = Math.max(0.55, Math.min(cardWidth / CARD_WIDTH, Math.max(1, window.innerWidth / 1920)));
  return card * Math.max(CROWD_LEAST, 1 - Math.max(0, count - 3) * CROWD_STEP);
}

type Stop = readonly [offset: number, opacity: number];

function element<Name extends keyof SVGElementTagNameMap>(
  name: Name,
  attributes: Record<string, string | number>,
  parent: Element,
): SVGElementTagNameMap[Name] {
  const created = document.createElementNS(SVG, name);
  for (const [key, value] of Object.entries(attributes)) created.setAttribute(key, String(value));
  parent.append(created);
  return created;
}

/** Setting an attribute repaints, even to the same value; most are the same from frame to frame. */
function write(target: Element, name: string, value: string): void {
  if (target.getAttribute(name) !== value) target.setAttribute(name, value);
}

let nextId = 0;

/** The drawing of one arrow: it comes out of its card, is quiet on its way, and ends in a clear head.
 *  Built once and only moved afterwards. */
export class ArrowDrawing {
  readonly group: SVGGElement;
  private readonly shade: SVGPathElement;
  private readonly core: SVGPathElement;
  private readonly faint: SVGPathElement;
  private readonly head: SVGPathElement;
  private readonly gradients: SVGLinearGradientElement[] = [];
  /** What takes the colour of the arrow's meaning. */
  private readonly colored: (readonly [target: Element, attribute: string])[] = [];
  private painted: ArrowPaint | null = null;

  constructor(parent: Element) {
    this.group = element("g", { opacity: 0 }, parent);
    const stroke = (stops: readonly Stop[], fixed: string | null, attributes: Record<string, string> = {}) => {
      const id = `arrow-paint-${++nextId}`;
      const gradient = element("linearGradient", { id, gradientUnits: "userSpaceOnUse" }, this.group);
      for (const [offset, opacity] of stops) {
        const stop = element("stop", { offset, "stop-opacity": opacity }, gradient);
        if (fixed) stop.setAttribute("stop-color", fixed);
        else this.colored.push([stop, "stop-color"]);
      }
      this.gradients.push(gradient);
      return element("path", { fill: "none", stroke: `url(#${id})`, ...attributes }, this.group);
    };
    this.shade = stroke([[0, 0], [0.12, 0.5], [0.35, 0.35], [0.75, 0.35], [1, 0.5]], SHADE);
    this.faint = element("path", { fill: "none", "stroke-opacity": 0.45, "stroke-linecap": "round" }, this.group);
    this.core = stroke(
      [[0, 0], [0.12, 0.95], [0.35, MIDWAY_STRENGTH], [0.75, MIDWAY_STRENGTH], [1, 1]],
      null,
      { "data-arrow-line": "" },
    );
    this.head = element(
      "path",
      { "data-arrow-head": "", stroke: SHADE, "stroke-opacity": 0.5, "stroke-linejoin": "round", "paint-order": "stroke" },
      this.group,
    );
    this.colored.push([this.faint, "stroke"], [this.head, "fill"]);
  }

  private color(paint: ArrowPaint): void {
    if (paint === this.painted) return;
    this.painted = paint;
    for (const [target, attribute] of this.colored) target.setAttribute(attribute, COLORS[paint]);
  }

  /** `drawn` is the part of `whole` that has come out so far. */
  draw(
    whole: Curve,
    drawn: Curve,
    source: Box | null,
    look: { paint: ArrowPaint; size: number; dashed: boolean; concerning: boolean },
  ): void {
    this.color(look.paint);
    const width = Math.max(THINNEST, LINE_WIDTH * look.size * (look.concerning ? 1 : QUIET_SHARE));
    const { length: headLength, half, notch } = HEAD;
    const complete = drawn.tip === whole.tip;
    const { from, bend, tip } = drawn;
    const angle = Math.atan2(tip.y - bend.y, tip.x - bend.x);
    const length = Math.hypot(tip.x - from.x, tip.y - from.y);
    const back = Math.min((headLength - notch - 0.5) * width, length * 0.6);
    const path = `M ${from.x} ${from.y} Q ${bend.x} ${bend.y} ${tip.x - Math.cos(angle) * back} ${tip.y - Math.sin(angle) * back}`;
    for (const [line, stroke] of [[this.shade, width + EDGE_WIDTH * look.size], [this.core, width]] as const) {
      write(line, "d", path);
      write(line, "stroke-width", String(stroke));
      write(line, "stroke-linecap", look.dashed ? "butt" : "round");
      if (look.dashed) write(line, "stroke-dasharray", `${DASH * width} ${DASH * width}`);
      else line.removeAttribute("stroke-dasharray");
    }
    // The whole line can be read at once; coming out is only emphasis.
    write(this.faint, "visibility", complete ? "hidden" : "inherit");
    write(this.faint, "stroke-width", String(width));
    write(this.faint, "d", `M ${whole.from.x} ${whole.from.y} Q ${whole.bend.x} ${whole.bend.y} ${whole.tip.x} ${whole.tip.y}`);
    write(this.head, "stroke-width", String(EDGE_WIDTH * look.size));
    write(this.head, "d", `M0 0L${-headLength * width} ${-half * width}L${(notch - headLength) * width} 0L${-headLength * width} ${half * width}Z`);
    write(this.head, "transform", `translate(${tip.x} ${tip.y}) rotate(${angle * 180 / Math.PI})`);
    this.paint(whole, source);
  }

  /** The line is clear inside its own card and at full strength where it leaves it. */
  private paint({ from, bend, tip }: Curve, source: Box | null): void {
    const length = Math.hypot(tip.x - from.x, tip.y - from.y) || 1;
    const leaves = source ? Math.min(0.6, reachToward(source, bend) / length) : 0;
    const rest = 1 - leaves;
    const place = (gradient: SVGLinearGradientElement, offsets: readonly number[]) => {
      write(gradient, "x1", String(from.x));
      write(gradient, "y1", String(from.y));
      write(gradient, "x2", String(tip.x));
      write(gradient, "y2", String(tip.y));
      offsets.forEach((offset, index) => write(gradient.children[index], "offset", String(offset)));
    };
    for (const gradient of this.gradients) place(gradient, [leaves * 0.35, leaves, leaves + rest * 0.3, leaves + rest * 0.7]);
  }
}
