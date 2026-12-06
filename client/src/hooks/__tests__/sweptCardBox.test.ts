import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import { sweptCardBox, type Box } from "../useNudgeYieldsToOpponentRows.ts";

/**
 * An Aura drawn inside its host (as PermanentCard renders an attachment),
 * centered the first attachment offset (22 px) right of the host's center.
 * happy-dom lays nothing out: each card reports the rectangle and the
 * untransformed size a test sets.
 */
const rects = new Map<Element, Box>();
const sizes = new Map<Element, { width: number; height: number }>();

beforeEach(() => {
  vi.spyOn(Element.prototype, "getBoundingClientRect").mockImplementation(function (this: Element) {
    const box = rects.get(this) ?? { left: 0, right: 0, top: 0, bottom: 0 };
    return new DOMRect(box.left, box.top, box.right - box.left, box.bottom - box.top);
  });
  vi.spyOn(HTMLElement.prototype, "offsetWidth", "get").mockImplementation(function (this: HTMLElement) {
    return sizes.get(this)?.width ?? 0;
  });
  vi.spyOn(HTMLElement.prototype, "offsetHeight", "get").mockImplementation(function (this: HTMLElement) {
    return sizes.get(this)?.height ?? 0;
  });
});

afterEach(() => {
  document.body.replaceChildren();
  rects.clear();
  sizes.clear();
  vi.restoreAllMocks();
});

const RADIANS = Math.PI / 180;

/** The viewport box of a centered `width` x `height` card turned `degrees` about `center`. */
function turned(center: { x: number; y: number }, width: number, height: number, degrees: number): Box {
  const cos = Math.abs(Math.cos(degrees * RADIANS));
  const sin = Math.abs(Math.sin(degrees * RADIANS));
  const halfWidth = (width * cos + height * sin) / 2;
  const halfHeight = (width * sin + height * cos) / 2;
  return { left: center.x - halfWidth, right: center.x + halfWidth, top: center.y - halfHeight, bottom: center.y + halfHeight };
}

function card(id: string, parent: Element, width: number, height: number) {
  const element = document.createElement("div");
  element.setAttribute("data-permanent-card", id);
  element.setAttribute("data-tap-sweep", "17");
  parent.appendChild(element);
  sizes.set(element, { width, height });
  return element;
}

// A full card face is tall (5:7); an art crop is wide.
const faces = [
  { face: "full card", width: 100, height: 140 },
  { face: "art crop", width: 120, height: 90 },
] as const;

describe("sweptCardBox for an attachment", () => {
  for (const { face, width, height } of faces) {
    it(`${face}: measured untapped on a host tapped to 17 degrees, it holds the Aura at every host and own angle (34 degrees at most)`, () => {
      const hostCenter = { x: 500, y: 400 };
      const offset = 22;
      const host = card("1", document.body, width, height);
      rects.set(host, turned(hostCenter, width, height, 17));
      const aura = card("2", host, width, height);
      // The host stands at 17 degrees, so the Aura's center sits 22 px out along
      // that angle and the Aura, untapped itself, is drawn at 17 degrees too.
      const at = (hostDegrees: number) => ({
        x: hostCenter.x + offset * Math.cos(hostDegrees * RADIANS),
        y: hostCenter.y + offset * Math.sin(hostDegrees * RADIANS),
      });
      rects.set(aura, turned(at(17), width, height, 17));

      const box = sweptCardBox(aura, { x: 1, y: 1 });
      // Every pose: the host anywhere from untapped to tapped, the Aura anywhere
      // from untapped to tapped inside it; 17 + 17 is the reviewed counterexample.
      for (let hostDegrees = 0; hostDegrees <= 17; hostDegrees += 1) {
        for (let ownDegrees = 0; ownDegrees <= 17; ownDegrees += 1) {
          const pose = turned(at(hostDegrees), width, height, hostDegrees + ownDegrees);
          const where = `host ${hostDegrees}, own ${ownDegrees}`;
          expect(box.left, where).toBeLessThanOrEqual(pose.left + 1e-9);
          expect(box.right, where).toBeGreaterThanOrEqual(pose.right - 1e-9);
          expect(box.top, where).toBeLessThanOrEqual(pose.top + 1e-9);
          expect(box.bottom, where).toBeGreaterThanOrEqual(pose.bottom - 1e-9);
        }
      }
    });
  }

  it("keeps a card on its own to its own tap sweep, not the circle round its corners", () => {
    const alone = card("3", document.body, 100, 140);
    rects.set(alone, { left: 450, right: 550, top: 330, bottom: 470 });
    const box = sweptCardBox(alone, { x: 1, y: 1 });
    // The 17 degree sweep with overshoot is about 82 px each way vertically;
    // the circle would be 86 px.
    expect(box.bottom - 400).toBeLessThan(Math.hypot(100, 140) / 2 - 2);
    expect(box.bottom - 400).toBeGreaterThan(turned({ x: 500, y: 400 }, 100, 140, 17).bottom - 400);
  });
});
