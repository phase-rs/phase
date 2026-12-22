import { readFileSync } from "node:fs";
import { dirname, resolve } from "node:path";
import { fileURLToPath } from "node:url";

import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import { CARD_SLAM_FLIGHT_MS } from "../../../animation/types.ts";
import { COMBAT_STRIKE_BANDS } from "../../../animation/combatStrike.ts";
import { SWING_BOW_PX, swingPoseAt } from "../../../animation/swingPath.ts";
import { CARD_SURFACE_IDENTITY_ATTRIBUTES } from "../cardVfx/cardAnchors.ts";
import {
  applyCardKnockback,
  applyCardSlam,
  cancelCardSlams,
  paintedSwing,
  CARD_KNOCKBACK_MS,
} from "../CardSlamAnimation.tsx";

const FRAME_MS = 16;
const STYLESHEET = readFileSync(
  resolve(dirname(fileURLToPath(import.meta.url)), "../../../index.css"),
  "utf8",
);

function card(left = 0, top = 0) {
  const el = document.createElement("div");
  el.getBoundingClientRect = () => new DOMRect(left, top, 63, 88);
  document.body.appendChild(el);
  return el;
}

/** A card inside a marked clipping scroll box. */
function clippedCard() {
  const scroller = document.createElement("div");
  scroller.setAttribute("data-card-swing-clip", "");
  const el = card();
  scroller.appendChild(el);
  document.body.appendChild(scroller);
  return el;
}

/** The pixel offset `translate` holds, as [x, y]. */
function offset(el: HTMLElement): [number, number] {
  const [x = "0px", y = "0px"] = el.style.translate.split(" ");
  return [Number.parseFloat(x), Number.parseFloat(y)];
}

beforeEach(() => {
  vi.useFakeTimers({ toFake: ["requestAnimationFrame", "cancelAnimationFrame", "performance"] });
});

afterEach(() => {
  cancelCardSlams();
  vi.useRealTimers();
  document.body.replaceChildren();
});

describe("applyCardSlam", () => {
  it("adds a perspective pitch over the card's own transform and cancels it at rest", () => {
    const el = card();
    const cancel = vi.fn();
    const animate = vi.fn(() => ({ cancel, startTime: null }) as unknown as Animation);
    el.animate = animate;
    const band = COMBAT_STRIKE_BANDS.heavy;

    applyCardSlam(el, 31.5, -400, 2, vi.fn(), performance.now(), band);

    const [frames, options] = animate.mock.calls[0] as unknown as [
      Keyframe[],
      KeyframeAnimationOptions,
    ];
    expect(options).toEqual({ duration: (band.flightMs + band.returnMs) * 2, composite: "add" });
    expect(String(frames[0].transform)).toMatch(/^perspective\([\d.]+px\) rotate3d\(1, 0, 0, 0\.00deg\)$/);
    expect(frames.some((frame) => !String(frame.transform).endsWith(" 0.00deg)"))).toBe(true);
    expect(cancel).not.toHaveBeenCalled();
    vi.advanceTimersByTime((band.flightMs + band.returnMs) * 2 + FRAME_MS);
    expect(cancel).toHaveBeenCalledOnce();
  });

  it("winds back, lands on the shared impact clock, and returns to rest", () => {
    const el = card(200, 200);
    el.style.zIndex = "50";
    el.style.rotate = "45deg";
    el.style.filter = "blur(1px)";
    const ownRotate = el.style.rotate;
    const ownFilter = el.style.filter;
    const impact = vi.fn();
    applyCardSlam(el, 431.5, 244, 1, impact, performance.now());

    vi.advanceTimersByTime(3 * FRAME_MS);
    expect(offset(el)[0]).toBeLessThan(0);
    // The raise grows the card and leans it.
    expect(Number.parseFloat(el.style.scale)).toBeGreaterThan(1);
    expect(Number.parseFloat(el.style.rotate)).toBeLessThan(0);
    expect(impact).not.toHaveBeenCalled();
    vi.advanceTimersByTime(CARD_SLAM_FLIGHT_MS - 3 * FRAME_MS);
    expect(impact).not.toHaveBeenCalled();
    vi.advanceTimersByTime(FRAME_MS);
    expect(impact).toHaveBeenCalledOnce();
    expect(offset(el)[0]).toBeGreaterThan(180);
    vi.advanceTimersByTime(4 * FRAME_MS);
    expect(offset(el)[0]).toBeLessThan(195);
    vi.advanceTimersByTime(300);
    expect(impact).toHaveBeenCalledOnce();
    // Every property written during the swing is restored exactly, including
    // ones the element already carried.
    expect([
      el.style.translate,
      el.style.scale,
      el.style.rotate,
      el.style.filter,
      el.style.zIndex,
    ]).toEqual(["", "", ownRotate, ownFilter, "50"]);
    expect(applyCardSlam(el, 431.5, 244, 1, impact, performance.now())).toBe(true);
    vi.advanceTimersByTime(600);
  });

  it("creeps through a heavy wind-up and lands at the band's flight", () => {
    const el = card(200, 200);
    const impact = vi.fn();
    const band = COMBAT_STRIKE_BANDS.heavy;
    applyCardSlam(el, 600, 200, 1, impact, performance.now(), band);

    vi.advanceTimersByTime(4 * FRAME_MS); // 64 ms: back into the wind-up
    expect(offset(el)[0]).toBeLessThan(0);

    vi.advanceTimersByTime(200); // 256 ms: still creeping, near its deepest
    expect(offset(el)[0]).toBeLessThan(-20);

    vi.advanceTimersByTime(144); // 400 ms: the lunge has crossed home
    expect(offset(el)[0]).toBeGreaterThan(0);
    expect(impact).not.toHaveBeenCalled();

    vi.advanceTimersByTime(144); // 544 ms: first frame past the 540 ms flight
    expect(impact).toHaveBeenCalledOnce();

    vi.advanceTimersByTime(band.flightMs + band.returnMs);
  });

  it("stops against the box it must not cover", () => {
    const el = card(200, 200);
    const life = new DOMRect(211, 600, 40, 20);
    applyCardSlam(el, 231.5, 610, 1, vi.fn(), performance.now(), COMBAT_STRIKE_BANDS.medium, undefined, life);
    let lowest = 0;
    for (let at = 0; at < COMBAT_STRIKE_BANDS.medium.flightMs + 32; at += FRAME_MS) {
      vi.advanceTimersByTime(FRAME_MS);
      lowest = Math.max(lowest, 200 + 88 + offset(el)[1]);
    }
    expect(lowest).toBeLessThanOrEqual(life.top);
    expect(lowest).toBeGreaterThan(life.top - 20);
  });

  it("paints the exact contact pose before onImpact even when no rAF frame lands on flightMs", () => {
    const el = card(200, 200);
    const band = COMBAT_STRIKE_BANDS.heavy; // 540 ms: fake rAF frames land at 528 and 544.
    const atImpact: [number, number][] = [];
    const impact = vi.fn(() => { atImpact.push(offset(el)); });
    applyCardSlam(el, 431.5, 244, 1, impact, performance.now(), band);

    vi.advanceTimersByTime(band.flightMs + FRAME_MS);

    const contact = swingPoseAt(band.flightMs, band);
    const bow = SWING_BOW_PX * (88 / 102) * contact.lift;
    // Horizontal travel puts across at (0, -1), so only the contact bow is off-axis.
    expect(band.flightMs % FRAME_MS).not.toBe(0);
    expect(contact.s).toBe(1);
    expect(impact).toHaveBeenCalledOnce();
    expect(atImpact).toHaveLength(1);
    expect(atImpact[0]![0]).toBeCloseTo(200 * contact.s, 6);
    expect(atImpact[0]![1]).toBeCloseTo(-bow, 6);
    expect(offset(el)[0]).toBeCloseTo(200 * contact.s, 6);
    expect(offset(el)[1]).toBeCloseTo(-bow, 6);
  });

  it("includes an attack arrow's reach in the stopAt contact point", () => {
    const el = card(200, 200);
    const arrow = document.createElement("div");
    arrow.setAttribute("data-attack-arrow", "");
    // The 88px card ends at y=288; its arrow reaches 42px farther, to 330.
    arrow.getBoundingClientRect = () => new DOMRect(200, 230, 63, 100);
    el.append(arrow);
    const stopAt = new DOMRect(211.5, 600, 40, 20);
    const band = COMBAT_STRIKE_BANDS.medium;
    const atImpact: [number, number][] = [];
    const impact = vi.fn(() => { atImpact.push(offset(el)); });
    applyCardSlam(el, 231.5, 610, 1, impact, performance.now(), band, undefined, stopAt);

    vi.advanceTimersByTime(band.flightMs + FRAME_MS);

    const fromY = 200 + 88 / 2;
    const arrowReach = 330 - (200 + 88);
    const halfH = (88 / 2) * 1.06 + arrowReach;
    const expectedTravelY = 610 - stopAt.height / 2 - halfH - fromY;
    expect(arrowReach).toBe(42);
    expect(impact).toHaveBeenCalledOnce();
    expect(atImpact).toHaveLength(1);
    expect(atImpact[0]![1]).toBeCloseTo(expectedTravelY, 6);
    expect(offset(el)[1]).toBeCloseTo(expectedTravelY, 6);
  });

  it("writes the zoomed ancestor's local travel so on-screen travel equals the viewport distance", () => {
    const ancestor = document.createElement("div");
    ancestor.style.setProperty("zoom", "2");
    document.body.append(ancestor);
    const el = card(100, 100);
    ancestor.append(el);
    const band = COMBAT_STRIKE_BANDS.heavy;
    const atImpact: [number, number][] = [];
    const impact = vi.fn(() => { atImpact.push(offset(el)); });
    const viewportTravel = 200;
    applyCardSlam(el, 131.5 + viewportTravel, 144, 1, impact, performance.now(), band);

    vi.advanceTimersByTime(band.flightMs + FRAME_MS);

    const contact = swingPoseAt(band.flightMs, band);
    const bow = SWING_BOW_PX * (88 / 102) * contact.lift;
    expect(impact).toHaveBeenCalledOnce();
    expect(atImpact).toHaveLength(1);
    // viewportVector divides the 200px viewport travel by the ancestor's zoom.
    expect(atImpact[0]![0]).toBeCloseTo(viewportTravel / 2, 6);
    expect(atImpact[0]![0] * 2).toBeCloseTo(viewportTravel, 6);
    expect(atImpact[0]![1]).toBeCloseTo(-bow / 2, 6);
    expect(offset(el)[0]).toBeCloseTo(viewportTravel / 2, 6);
  });

  it("draws back only as far as the board's edge", () => {
    // 8px from the window's left: the whole wind-up toward a far target is about 100px.
    const el = card(8, 300);
    applyCardSlam(el, 900, 344, 1, vi.fn(), performance.now(), COMBAT_STRIKE_BANDS.heavy);
    let back = 0;
    for (let frame = 0; frame < 20; frame++) {
      vi.advanceTimersByTime(FRAME_MS);
      back = Math.min(back, offset(el)[0]);
    }
    expect(back).toBeLessThan(0);
    expect(back).toBeGreaterThan(-8);
  });

  it("stretches the whole swing, impact included, by the pace", () => {
    const el = card();
    const impact = vi.fn();
    const band = COMBAT_STRIKE_BANDS.light;
    applyCardSlam(el, 400, 0, 2, impact, performance.now(), band);

    vi.advanceTimersByTime(band.flightMs * 2); // 600 ms: last frame before it
    expect(impact).not.toHaveBeenCalled();

    vi.advanceTimersByTime(FRAME_MS); // first frame past the paced flight
    expect(impact).toHaveBeenCalledOnce();

    vi.advanceTimersByTime((band.flightMs + band.returnMs) * 2);
  });

  it("cleans up an expired slam without replaying its damage feedback", () => {
    const frames: FrameRequestCallback[] = [];
    const raf = vi.spyOn(window, "requestAnimationFrame").mockImplementation((callback) => {
      frames.push(callback);
      return frames.length;
    });
    const el = card();
    const impact = vi.fn();
    const start = performance.now();
    applyCardSlam(el, 400, 0, 1, impact, start);
    frames.shift()!(start + 1000);
    expect(impact).not.toHaveBeenCalled();
    expect(el.style.translate).toBe("");
    raf.mockRestore();
  });

  it.each(["data-card-swing-clip", "data-battlefield-clip"])("lifts a swing out of %s and restores its source", (marker) => {
    const clip = document.createElement("div");
    clip.setAttribute(marker, "");
    const el = card();
    clip.append(el);
    document.body.append(clip);
    el.setAttribute("data-object-id", "1");
    el.setAttribute("data-grouped-ids", "1 2");
    el.style.transform = "rotate(17deg)";
    // A host card renders attachments and held-exile ghosts inside itself; the
    // copy must carry none of their identity either.
    const nested = document.createElement("div");
    for (const attribute of CARD_SURFACE_IDENTITY_ATTRIBUTES) nested.setAttribute(attribute, "2");
    el.appendChild(nested);

    const band = COMBAT_STRIKE_BANDS.light;
    expect(applyCardSlam(el, 400, 0, 1, vi.fn(), performance.now(), band)).toBe(true);

    const surface = document.querySelector<HTMLElement>("[data-card-swing-surface]");
    expect(surface).not.toBeNull();
    expect(surface!.style.position).toBe("fixed");
    expect(clip.contains(surface)).toBe(false);
    expect(paintedSwing(el)).toBe(surface);
    // The copy must not answer for any surface it copies, at any depth.
    for (const attribute of CARD_SURFACE_IDENTITY_ATTRIBUTES) {
      expect(surface!.hasAttribute(attribute)).toBe(false);
      expect(surface!.querySelector(`[${attribute}]`)).toBeNull();
    }
    // The card stays laid out, just hidden behind its lifted copy.
    expect(el.hasAttribute("data-swing-original")).toBe(true);
    expect(el.getAttribute("data-object-id")).toBe("1");

    // Another effect acquires the React-owned veil while the copy returns.
    el.style.visibility = "hidden";
    vi.advanceTimersByTime(band.flightMs + band.returnMs + FRAME_MS);
    expect(document.querySelector("[data-card-swing-surface]")).toBeNull();
    expect(paintedSwing(el)).toBe(el);
    expect(el.hasAttribute("data-swing-original")).toBe(false);
    expect(el.style.visibility).toBe("hidden");
  });

  it("drops a lifted copy when its card leaves the document, with no late hit", () => {
    const el = clippedCard();
    const impact = vi.fn();
    const band = COMBAT_STRIKE_BANDS.light;
    applyCardSlam(el, 400, 0, 1, impact, performance.now(), band);
    vi.advanceTimersByTime(FRAME_MS);

    el.remove();
    vi.advanceTimersByTime(band.flightMs + FRAME_MS);

    expect(impact).not.toHaveBeenCalled();
    expect(document.querySelector("[data-card-swing-surface]")).toBeNull();
    expect(el.hasAttribute("data-swing-original")).toBe(false);
    expect(el.style.visibility).toBe("");
  });

  it("cancelCardSlams removes the copy and drops the hit", () => {
    const el = clippedCard();
    const impact = vi.fn();
    applyCardSlam(el, 400, 0, 1, impact, performance.now());
    vi.advanceTimersByTime(FRAME_MS);

    cancelCardSlams();

    expect(document.querySelector("[data-card-swing-surface]")).toBeNull();
    expect(el.hasAttribute("data-swing-original")).toBe(false);
    expect(el.style.visibility).toBe("");
    vi.advanceTimersByTime(2000);
    expect(impact).not.toHaveBeenCalled();
    // The busy guard is cleared with the swing.
    expect(applyCardSlam(el, 400, 0, 1, vi.fn(), performance.now())).toBe(true);
  });

  it("cancelCardSlams restores a card the swing moved itself and drops the hit", () => {
    const el = card();
    const impact = vi.fn();
    applyCardSlam(el, 400, 0, 1, impact, performance.now());
    vi.advanceTimersByTime(FRAME_MS);
    expect(el.style.translate).not.toBe("");

    cancelCardSlams();

    expect(el.style.translate).toBe("");
    vi.advanceTimersByTime(2000);
    expect(impact).not.toHaveBeenCalled();
    expect(applyCardSlam(el, 400, 0, 1, vi.fn(), performance.now())).toBe(true);
  });

  it("refuses a card that is not in the document, so the caller can still show the hit", () => {
    const detached = document.createElement("div");
    const impact = vi.fn();

    expect(applyCardSlam(detached, 400, 0, 1, impact, performance.now())).toBe(false);
    vi.advanceTimersByTime(2000);

    expect(impact).not.toHaveBeenCalled();
    expect(detached.style.translate).toBe("");
  });
});

describe("applyCardKnockback", () => {
  it("V12-3: the struck card is pushed along the blow, rocks, and comes back to rest with its styles cleared", () => {
    const el = card();
    expect(applyCardKnockback(el, 30, 0, 3, 1)).toBe(true);

    vi.advanceTimersByTime(4 * FRAME_MS);
    const [x, y] = offset(el);
    expect(x).toBeGreaterThan(1);
    expect(Math.abs(y)).toBeLessThan(0.01);
    expect(el.style.rotate).not.toBe("");
    expect(Number.parseFloat(el.style.scale)).toBeLessThan(1);

    vi.advanceTimersByTime(CARD_KNOCKBACK_MS);
    expect([el.style.translate, el.style.rotate, el.style.scale]).toEqual(["", "", ""]);
  });

  it.each([card, clippedCard])("a returning card swings again, one still on its way does not (%o)", (make) => {
    const el = make();
    const band = COMBAT_STRIKE_BANDS.medium;
    const first = vi.fn();
    const second = vi.fn();
    expect(applyCardSlam(el, 400, 0, 1, first, performance.now(), band)).toBe(true);
    vi.advanceTimersByTime(band.flightMs / 2);
    expect(applyCardSlam(el, 0, 400, 1, second, performance.now(), band)).toBe(false);

    vi.advanceTimersByTime(band.flightMs / 2 + band.returnMs / 2);
    expect(first).toHaveBeenCalledOnce();
    expect(applyCardSlam(el, 0, 400, 1, second, performance.now(), band)).toBe(true);
    expect(document.querySelectorAll("[data-card-swing-surface]")).toHaveLength(make === clippedCard ? 1 : 0);
    vi.advanceTimersByTime(band.flightMs + band.returnMs + 2 * FRAME_MS);
    expect(first).toHaveBeenCalledOnce();
    expect(second).toHaveBeenCalledOnce();
    expect(el.style.translate).toBe("");
    expect(el.hasAttribute("data-swing-original")).toBe(false);
    expect(document.querySelector("[data-card-swing-surface]")).toBeNull();
  });

  it("hides the original of a lifted card in the stylesheet", () => {
    expect(STYLESHEET).toMatch(/\[data-swing-original\]\s*\{\s*visibility:\s*hidden;\s*\}/);
  });

  it("V12-3: a card mid-slam is not knocked back, and a knocked-back card does not slam until it rests", () => {
    const slamming = card();
    expect(applyCardSlam(slamming, 400, 0, 1, () => {}, performance.now())).toBe(true);
    expect(applyCardKnockback(slamming, 1, 0, 3, 1)).toBe(false);

    const struck = card();
    expect(applyCardKnockback(struck, 1, 0, 3, 1)).toBe(true);
    expect(applyCardSlam(struck, 400, 0, 1, () => {}, performance.now())).toBe(false);
    vi.advanceTimersByTime(CARD_KNOCKBACK_MS + FRAME_MS);
    expect(applyCardSlam(struck, 400, 0, 1, () => {}, performance.now())).toBe(true);
    vi.advanceTimersByTime(CARD_SLAM_FLIGHT_MS + 1000);
  });

  it("V12-3: the knockback lasts as long as the pace makes it", () => {
    const el = card();
    applyCardKnockback(el, 0, 30, 3, 2);
    vi.advanceTimersByTime(CARD_KNOCKBACK_MS + FRAME_MS);
    expect(el.style.translate).not.toBe("");
    vi.advanceTimersByTime(CARD_KNOCKBACK_MS);
    expect(el.style.translate).toBe("");
  });
});
