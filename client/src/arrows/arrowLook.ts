import type { Box, Curve } from "./arrowGeometry.ts";
import { reachToward } from "./arrowGeometry.ts";
import type { ArrowTone } from "./arrowRelations.ts";

const SVG = "http://www.w3.org/2000/svg";
const COLORS: Record<ArrowTone, { line: string; bright: string }> = {
  attack: { line: "#fb923c", bright: "#ffe2c2" },
  block: { line: "#38bdf8", bright: "#d9f3ff" },
};
const SHADE = "#000";

/** Widths at scale 1, in px. */
const SHADE_WIDTH = 6.5;
const GLOW_WIDTH = 11;
const CORE_WIDTH = 3;
const FAINT_WIDTH = 2.4;
const HEAD_EDGE_WIDTH = 1.6;
/** On a phone the cards are small, so the line is thinner than its scale alone makes it. */
const PHONE_WIDTH = 700;
const PHONE_LINE_SHARE = 0.6;
/** An arrow between two other seats. */
const QUIET_SHARE = 0.75;
/** The line ends this far inside the head. */
const HEAD_OVERLAP = 12;
const BLOCKED_DASH = 7;

/** The size of lines, heads and spacing next to the cards of this screen. */
export function arrowScale(): number {
  return Math.max(0.75, window.innerWidth / 1920 + 0.15);
}

type Stop = readonly [offset: number, color: string, opacity: number];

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

/** The drawing of one arrow: it comes out of its card, glows, and ends in a bright head.
 *  Built once and only moved afterwards. */
export class ArrowDrawing {
  readonly group: SVGGElement;
  private readonly shade: SVGPathElement;
  private readonly glow: SVGPathElement;
  private readonly core: SVGPathElement;
  private readonly faint: SVGPathElement;
  private readonly head: SVGPathElement;
  private readonly gradients: SVGLinearGradientElement[] = [];

  constructor(parent: Element, tone: ArrowTone) {
    const { line, bright } = COLORS[tone];
    this.group = element("g", { opacity: 0 }, parent);
    const stroke = (stops: readonly Stop[], attributes: Record<string, string> = {}) => {
      const id = `arrow-paint-${++nextId}`;
      const gradient = element("linearGradient", { id, gradientUnits: "userSpaceOnUse" }, this.group);
      for (const [offset, color, opacity] of stops) {
        element("stop", { offset, "stop-color": color, "stop-opacity": opacity }, gradient);
      }
      this.gradients.push(gradient);
      return element("path", { fill: "none", stroke: `url(#${id})`, ...attributes }, this.group);
    };
    this.shade = stroke([[0, SHADE, 0], [0.4, SHADE, 0.45], [1, SHADE, 0.55]]);
    this.glow = stroke([[0, line, 0], [0.25, line, 0.4], [0.6, line, 0.45], [1, line, 0.55]]);
    this.faint = element("path", { fill: "none", stroke: line, "stroke-opacity": 0.45, "stroke-linecap": "round" }, this.group);
    this.core = stroke(
      [[0, line, 0], [0.12, line, 0.8], [0.35, line, 1], [0.75, bright, 1], [1, bright, 1]],
      { "data-arrow-line": "" },
    );
    this.head = element(
      "path",
      { "data-arrow-head": "", fill: bright, stroke: line, "stroke-width": HEAD_EDGE_WIDTH, "stroke-linejoin": "round" },
      this.group,
    );
  }

  /** `drawn` is the part of `whole` that has come out so far. */
  draw(
    whole: Curve,
    drawn: Curve,
    source: Box | null,
    look: { scale: number; blocked: boolean; concerning: boolean; minimal: boolean },
  ): void {
    const { scale } = look;
    const complete = drawn.tip === whole.tip;
    const { from, bend, tip } = drawn;
    const angle = Math.atan2(tip.y - bend.y, tip.x - bend.x);
    const length = Math.hypot(tip.x - from.x, tip.y - from.y);
    const back = Math.min(HEAD_OVERLAP * scale, length * 0.6);
    const path = `M ${from.x} ${from.y} Q ${bend.x} ${bend.y} ${tip.x - Math.cos(angle) * back} ${tip.y - Math.sin(angle) * back}`;
    const thickness = scale * (window.innerWidth < PHONE_WIDTH ? PHONE_LINE_SHARE : 1) * (look.concerning ? 1 : QUIET_SHARE);
    for (const [line, width] of [[this.shade, SHADE_WIDTH], [this.glow, GLOW_WIDTH], [this.core, CORE_WIDTH]] as const) {
      write(line, "d", path);
      write(line, "stroke-width", String(width * thickness));
      write(line, "stroke-linecap", look.blocked ? "butt" : "round");
      if (look.blocked) write(line, "stroke-dasharray", `${BLOCKED_DASH * scale} ${BLOCKED_DASH * scale}`);
      else line.removeAttribute("stroke-dasharray");
    }
    write(this.glow, "visibility", look.minimal ? "hidden" : "inherit");
    // The whole line can be read at once; coming out is only emphasis.
    write(this.faint, "visibility", complete ? "hidden" : "inherit");
    write(this.faint, "stroke-width", String(FAINT_WIDTH * thickness));
    write(this.faint, "d", `M ${whole.from.x} ${whole.from.y} Q ${whole.bend.x} ${whole.bend.y} ${whole.tip.x} ${whole.tip.y}`);
    const size = scale * (look.concerning ? 1 : QUIET_SHARE);
    write(this.head, "d", `M0 0L${-17 * size} ${-6.5 * size}L${-12.5 * size} 0L${-17 * size} ${6.5 * size}Z`);
    write(this.head, "transform", `translate(${tip.x} ${tip.y}) rotate(${angle * 180 / Math.PI})`);
    this.paint(whole, source);
  }

  /** The line is clear inside its own card and at full strength where it leaves it. */
  private paint({ from, bend, tip }: Curve, source: Box | null): void {
    const length = Math.hypot(tip.x - from.x, tip.y - from.y) || 1;
    const leaves = source ? Math.min(0.6, reachToward(source, bend) / length) : 0;
    const rest = 1 - leaves;
    const [shade, glow, core] = this.gradients;
    const place = (gradient: SVGLinearGradientElement, offsets: readonly number[]) => {
      write(gradient, "x1", String(from.x));
      write(gradient, "y1", String(from.y));
      write(gradient, "x2", String(tip.x));
      write(gradient, "y2", String(tip.y));
      offsets.forEach((offset, index) => write(gradient.children[index], "offset", String(offset)));
    };
    place(shade, [leaves * 0.35, leaves]);
    place(glow, [leaves * 0.35, leaves, leaves + rest * 0.45]);
    place(core, [leaves * 0.35, leaves, leaves + rest * 0.45, leaves + rest * 0.7]);
  }
}
