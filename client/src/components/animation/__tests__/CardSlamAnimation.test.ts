import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import { CARD_SLAM_FLIGHT_MS } from "../../../animation/types.ts";
import { COMBAT_STRIKE_BANDS } from "../../../animation/combatStrike.ts";
import { applyCardKnockback, applyCardSlam, CARD_KNOCKBACK_MS } from "../CardSlamAnimation.tsx";

const FRAME_MS = 16;

function card() {
  const el = document.createElement("div");
  el.getBoundingClientRect = () => new DOMRect(0, 0, 63, 88);
  document.body.appendChild(el);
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
    const el = card();
    el.style.zIndex = "50";
    el.style.rotate = "45deg";
    el.style.filter = "blur(1px)";
    const ownRotate = el.style.rotate;
    const ownFilter = el.style.filter;
    const impact = vi.fn();
    applyCardSlam(el, 231.5, 44, 1, impact, performance.now());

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
    expect(applyCardSlam(el, 231.5, 44, 1, impact, performance.now())).toBe(true);
    vi.advanceTimersByTime(600);
  });

  it("creeps through a heavy wind-up and lands at the band's flight", () => {
    const el = card();
    const impact = vi.fn();
    const band = COMBAT_STRIKE_BANDS.heavy;
    applyCardSlam(el, 400, 0, 1, impact, performance.now(), band);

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

  it("lifts the card out of a clipping scroll box so the swing is not clipped", () => {
    const scroller = document.createElement("div");
    scroller.setAttribute("data-card-swing-clip", "");
    const el = card();
    el.setAttribute("data-object-id", "1");
    el.setAttribute("data-grouped-ids", "1 2");
    el.style.transform = "rotate(17deg)";
    const nested = document.createElement("div");
    nested.setAttribute("data-object-id", "2");
    el.appendChild(nested);
    scroller.appendChild(el);
    document.body.appendChild(scroller);

    const band = COMBAT_STRIKE_BANDS.light;
    expect(applyCardSlam(el, 400, 0, 1, vi.fn(), performance.now(), band)).toBe(true);

    const surface = document.querySelector<HTMLElement>("[data-card-swing-surface]");
    expect(surface).not.toBeNull();
    expect(surface!.style.position).toBe("fixed");
    // The copy must not answer for the card it copies.
    expect(surface!.hasAttribute("data-object-id")).toBe(false);
    expect(surface!.hasAttribute("data-grouped-ids")).toBe(false);
    expect(surface!.querySelector("[data-object-id]")).toBeNull();
    // The card stays laid out, just hidden behind its lifted copy.
    expect(el.style.visibility).toBe("hidden");
    expect(el.getAttribute("data-object-id")).toBe("1");

    vi.advanceTimersByTime(band.flightMs + band.returnMs + FRAME_MS);
    expect(document.querySelector("[data-card-swing-surface]")).toBeNull();
    expect(el.style.visibility).toBe("");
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
