import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { COMBAT_STRIKE_BANDS } from "../../../animation/combatStrike.ts";
import {
  applyCombatKnockback,
  applyCombatSlam,
  cancelCardSlams,
  travellingCard,
} from "../CardSlamAnimation.tsx";
import { measureSurface, viewportVector } from "../cardVfx/cardAnchors.ts";

const band = COMBAT_STRIKE_BANDS.heavy;

function surface(parent: HTMLElement = document.body, left = 100, top = 200): HTMLElement {
  const element = document.createElement("div");
  element.textContent = "Grizzly Bears 2/2";
  element.dataset.permanentCard = "1";
  element.style.width = "60px";
  element.style.height = "100px";
  Object.defineProperties(element, {
    offsetWidth: { configurable: true, value: 60 },
    offsetHeight: { configurable: true, value: 100 },
  });
  element.getBoundingClientRect = () => new DOMRect(left, top, 120, 200);
  parent.append(element);
  return element;
}

beforeEach(() => {
  vi.useFakeTimers({ toFake: ["setTimeout", "clearTimeout", "requestAnimationFrame", "cancelAnimationFrame", "performance"] });
});
afterEach(() => {
  cancelCardSlams();
  document.body.replaceChildren();
  vi.useRealTimers();
  vi.restoreAllMocks();
});

describe("combat surface geometry", () => {
  it("shares ancestor zoom, scaling and tap geometry with the pose measure", () => {
    const ancestor = document.createElement("div");
    ancestor.style.transform = "matrix(0, 2, -3, 0, 0, 0)";
    ancestor.style.setProperty("zoom", "1.25");
    document.body.append(ancestor);
    const card = surface(ancestor);
    card.style.transform = "matrix(0, 1, -1, 0, 0, -30)";
    const pose = measureSurface(card, new DOMRect(0, 0, 1000, 800)).pose;
    expect(pose).toMatchObject({ x: 160, y: 300, w: 225, h: 250 });
    expect(Math.abs(pose.angleDeg)).toBeCloseTo(180);
    // The card's own tap is excluded from translate's axes; only the parent is inverted.
    const local = viewportVector(card, 30, -20);
    expect(local.x).toBeCloseTo(-8);
    expect(local.y).toBeCloseTo(-8);
  });

  it("starts from the painted centre and unturned dimensions of an advanced tapped card", () => {
    const ancestor = document.createElement("div");
    ancestor.style.transform = "matrix(2, 0, 0, 2, 0, 0)";
    document.body.append(ancestor);
    const card = surface(ancestor, 170, 80);
    card.style.transform = "matrix(0, 1, -1, 0, 0, -30)";
    const impact = vi.fn();
    applyCombatSlam(card, 1, 700, 400, 1, band, impact);
    const layer = document.querySelector<HTMLElement>('[data-combat-strike="1"]')!;
    const motion = layer.children[1] as HTMLElement;
    expect(layer.parentElement).toBe(document.body);
    expect([motion.style.left, motion.style.top, motion.style.width, motion.style.height]).toEqual(["170px", "80px", "120px", "200px"]);
    expect((motion.firstElementChild as HTMLElement).style.transform).toBe("rotate(90deg)");
    expect(card).toHaveAttribute("data-swing-original");
    vi.advanceTimersByTime(band.flightMs);
    expect(impact).toHaveBeenCalledOnce();
    expect(travellingCard(1)).toMatchObject({ x: expect.any(Number), y: expect.any(Number) });
    vi.advanceTimersByTime(band.returnMs);
    expect(card).not.toHaveAttribute("data-swing-original");
    expect(travellingCard(1)).toBeUndefined();
    expect(document.querySelector("[data-combat-strike]")).toBeNull();
    expect(vi.getTimerCount()).toBe(0);
  });

  it.each([
    { name: "upright", transform: "", halfH: 50 },
    // A quarter turn: the card lies on its side, so it reaches half its width down.
    { name: "turned", transform: "matrix(0, 1, -1, 0, 0, 0)", halfH: 30 },
  ])("stops an $name card against the box it must not cover", ({ transform, halfH }) => {
    const card = surface(document.body, 300, 100);
    card.style.transform = transform;
    const life = new DOMRect(340, 700, 40, 20);
    applyCombatSlam(card, 1, 360, 710, 1, band, vi.fn(), undefined, life);
    vi.advanceTimersByTime(band.flightMs);
    const bottom = travellingCard(1)!.y + halfH;
    expect(bottom).toBeLessThanOrEqual(life.top);
    expect(bottom).toBeGreaterThan(life.top - 10);
  });

  it("stops an attacker with the tip of its arrow against that box", () => {
    const card = surface(document.body, 300, 100);
    const arrow = document.createElement("div");
    arrow.dataset.attackArrow = "down";
    // The card's box ends at 300; the arrow stands out 40px below it.
    arrow.getBoundingClientRect = () => new DOMRect(304, 290, 112, 50);
    card.append(arrow);
    const life = new DOMRect(340, 700, 40, 20);
    applyCombatSlam(card, 1, 360, 710, 1, band, vi.fn(), undefined, life);
    vi.advanceTimersByTime(band.flightMs);
    const tip = travellingCard(1)!.y + 50 + 40;
    expect(tip).toBeLessThanOrEqual(life.top);
    expect(tip).toBeGreaterThan(life.top - 10);
  });

  it("draws a card at the edge of the board back no further than the edge", () => {
    // The board starts 60px in, beside a docked log.
    const grid = document.createElement("div");
    grid.dataset.boardGrid = "";
    grid.getBoundingClientRect = () => new DOMRect(60, 0, 964, 768);
    document.body.append(grid);
    const card = surface(grid, 70, 80);
    applyCombatSlam(card, 1, 900, 700, 1, band, vi.fn());
    const home = 70 + 120 / 2;
    let back = 0;
    for (let at = 0; at < band.flightMs / 2; at += 16) {
      vi.advanceTimersByTime(16);
      // The sideways bow moves the card toward the middle of the board, never past the edge.
      back = Math.min(back, travellingCard(1)!.x - home);
    }
    expect(back).toBeGreaterThan(-10);
  });

  it("lifts from clipped piles without duplicating anchor or SVG identities", () => {
    const scroller = document.createElement("div");
    scroller.dataset.cardSwingClip = "";
    document.body.append(scroller);
    const card = surface(scroller);
    card.innerHTML = '<svg><defs><linearGradient id="combat-ink" /></defs><path fill="url(#combat-ink)" /></svg><div data-permanent-card="2" data-card-hover></div>';
    applyCombatSlam(card, 1, 700, 400, 1, band, vi.fn());
    const layer = document.querySelector<HTMLElement>("[data-combat-strike]")!;
    expect(scroller.contains(layer)).toBe(false);
    expect(layer.querySelector("[data-permanent-card], [data-card-hover]")).toBeNull();
    expect(layer.querySelector("#combat-ink")).toBeNull();
    const gradient = layer.querySelector("linearGradient")!;
    expect(layer.querySelector("path")!.getAttribute("fill")).toBe(`url(#${gradient.id})`);
    cancelCardSlams();
    expect(card).not.toHaveAttribute("data-swing-original");
  });

  it("lets non-rendered members swing independently while their counted launcher remains", () => {
    const row = document.createElement("div");
    row.dataset.battlefieldRow = "creatures";
    document.body.append(row);
    const card = surface(row);
    // A true counted group: the front card stands for every covered member.
    card.dataset.groupedIds = "1 2 3 4 5";
    const launcher = document.createElement("button");
    launcher.type = "button";
    launcher.dataset.creaturePileLauncher = "";
    launcher.dataset.groupedIds = "1 2 3 4 5";
    launcher.setAttribute("aria-label", "Open creatures drawer (5)");
    launcher.textContent = "Creatures · 5";
    launcher.getBoundingClientRect = () => new DOMRect(400, 300, 80, 24);
    row.append(launcher);
    const first = vi.fn(), second = vi.fn();
    applyCombatSlam(launcher, 2, 700, 400, 1, band, first);
    applyCombatSlam(launcher, 5, 300, 400, 1, band, second);
    expect(document.querySelectorAll("[data-combat-strike]")).toHaveLength(2);
    expect(launcher.style.visibility).toBe("");
    expect(card).not.toHaveAttribute("data-swing-original");
    for (const layer of document.querySelectorAll("[data-combat-strike]")) {
      expect(layer.textContent).toBe("Grizzly Bears 2/2");
      expect(layer.querySelector("button")).toBeNull();
    }
    expect(travellingCard(2)).toMatchObject({ x: 440, y: 312, w: 60, h: 100 });
    expect(travellingCard(5)).toMatchObject({ x: 440, y: 312, w: 60, h: 100 });
    vi.advanceTimersByTime(band.flightMs);
    expect(first).toHaveBeenCalledOnce();
    expect(second).toHaveBeenCalledOnce();
    vi.advanceTimersByTime(band.returnMs);
    expect(document.querySelectorAll("[data-combat-strike]")).toHaveLength(0);
    expect(vi.getTimerCount()).toBe(0);
  });

  it("does not swing an unrelated creature's face from an overflow launcher", () => {
    const row = document.createElement("div");
    row.dataset.battlefieldRow = "creatures";
    document.body.append(row);
    // Grizzly Bears is the row's visible front card; Hill Giant (5) sits
    // behind the same launcher.
    const grizzly = surface(row);
    const launcher = document.createElement("button");
    launcher.type = "button";
    launcher.dataset.creaturePileLauncher = "";
    launcher.dataset.groupedIds = "1 5 6";
    launcher.getBoundingClientRect = () => new DOMRect(400, 300, 80, 24);
    row.append(launcher);
    const impact = vi.fn();

    expect(applyCombatSlam(launcher, 5, 700, 400, 1, band, impact)).toBeNull();

    expect(document.querySelector("[data-combat-strike]")).toBeNull();
    expect(document.querySelector('[data-combat-strike="5"]')).toBeNull();
    expect(grizzly).not.toHaveAttribute("data-swing-original");
    expect(travellingCard(5)).toBeUndefined();
    expect(launcher.style.visibility).toBe("");
    expect(impact).not.toHaveBeenCalled();
  });

  it("keeps a singleton veiled until all concurrent strikes release it", () => {
    const card = surface();
    const first = applyCombatSlam(card, 1, 700, 400, 1, band, vi.fn());
    const second = applyCombatSlam(card, 1, 300, 400, 1, band, vi.fn());
    first?.();
    expect(card).toHaveAttribute("data-swing-original");
    expect(travellingCard(1)).toBeDefined();
    second?.();
    expect(card).not.toHaveAttribute("data-swing-original");
    expect(travellingCard(1)).toBeUndefined();
    expect(vi.getTimerCount()).toBe(0);
  });

  it("leaves a veil that another effect lifts or lowers during the swing alone", () => {
    const card = surface();
    card.style.visibility = "hidden";
    const stop = applyCombatSlam(card, 1, 700, 400, 1, band, vi.fn());
    card.style.visibility = "";
    stop?.();
    expect(card.style.visibility).toBe("");
    const again = applyCombatSlam(card, 1, 700, 400, 1, band, vi.fn());
    card.style.visibility = "hidden";
    again?.();
    expect(card.style.visibility).toBe("hidden");
  });

  it("gives each strike of one card its own copy, so a step that ends before the return never shares a surface", () => {
    const card = surface();
    applyCombatSlam(card, 1, 700, 400, 1, band, vi.fn());
    vi.advanceTimersByTime(band.flightMs + 40);
    // The first strike is still returning when the next one of the same card starts.
    applyCombatSlam(card, 1, 300, 400, 1, band, vi.fn());
    const layers = [...document.querySelectorAll<HTMLElement>("[data-combat-strike]")];
    expect(layers).toHaveLength(2);
    expect(layers[0]).not.toBe(layers[1]);
    expect(layers[0].contains(layers[1])).toBe(false);
  });

  it.each(["abort", "game end", "seat leaves", "board remount"])("cancels cleanly when %s interrupts contact", (reason) => {
    const card = surface();
    card.style.visibility = "visible";
    const impact = vi.fn();
    const signal = new AbortController();
    applyCombatSlam(card, 1, 700, 400, 1, band, impact, signal.signal);
    vi.advanceTimersByTime(32);
    if (reason === "abort") signal.abort();
    else if (reason === "game end") cancelCardSlams();
    else card.remove();
    vi.advanceTimersByTime(band.flightMs + band.returnMs);
    // A called-off presentation lands nothing; a card that left the page still lands its hit, once, so nothing waits on it.
    if (reason === "abort" || reason === "game end") expect(impact).not.toHaveBeenCalled();
    else expect(impact).toHaveBeenCalledOnce();
    expect(card.style.visibility).toBe("visible");
    expect(card).not.toHaveAttribute("data-swing-original");
    expect(document.querySelector("[data-combat-strike]")).toBeNull();
    expect(travellingCard(1)).toBeUndefined();
    expect(vi.getTimerCount()).toBe(0);
  });

  it("lands the hit when the first frame arrives only after the whole swing, ahead of its overdue contact timer", () => {
    const frames: FrameRequestCallback[] = [];
    vi.spyOn(window, "requestAnimationFrame").mockImplementation((callback) => frames.push(callback));
    const card = surface();
    const impact = vi.fn();
    applyCombatSlam(card, 1, 700, 400, 1, band, impact);
    // The thread stalled: the frame callback runs after flight and return have both passed, before the contact timer is serviced.
    frames.shift()!(performance.now() + band.flightMs + band.returnMs + 50);
    expect(impact).toHaveBeenCalledOnce();
    vi.advanceTimersByTime(band.flightMs + band.returnMs);
    expect(impact).toHaveBeenCalledOnce();
    expect(document.querySelector("[data-combat-strike]")).toBeNull();
  });

  it("lands the hit when the tab is hidden at contact, and says so when no swing could start", () => {
    const card = surface();
    const impact = vi.fn();
    vi.spyOn(document, "visibilityState", "get").mockReturnValue("hidden");
    applyCombatSlam(card, 1, 700, 400, 1, band, impact);
    vi.advanceTimersByTime(band.flightMs + band.returnMs);
    expect(impact).toHaveBeenCalledOnce();
    // `null` tells the caller to land the hit itself.
    const empty = document.createElement("div");
    expect(applyCombatSlam(empty, 9, 700, 400, 1, band, impact)).toBeNull();
    expect(impact).toHaveBeenCalledOnce();
  });

  it("restores the card by its deadline even when no RAF is delivered", () => {
    vi.spyOn(window, "requestAnimationFrame").mockReturnValue(123);
    const card = surface();
    const impact = vi.fn();
    applyCombatSlam(card, 1, 700, 400, 1, band, impact);
    vi.advanceTimersByTime(band.flightMs + band.returnMs);
    expect(impact).toHaveBeenCalledOnce();
    expect(card).not.toHaveAttribute("data-swing-original");
    expect(document.querySelector("[data-combat-strike]")).toBeNull();
    expect(vi.getTimerCount()).toBe(0);
  });

  it("does not start an aborted, detached or zero-pace swing", () => {
    const signal = new AbortController();
    signal.abort();
    const card = surface();
    const impact = vi.fn();
    applyCombatSlam(card, 1, 700, 400, 1, band, impact, signal.signal);
    applyCombatSlam(card, 1, 700, 400, 0, band, impact);
    card.remove();
    applyCombatSlam(card, 1, 700, 400, 1, band, impact);
    expect(document.querySelector("[data-combat-strike]")).toBeNull();
    expect(impact).not.toHaveBeenCalled();
    expect(vi.getTimerCount()).toBe(0);
  });
});

describe("combat recoil ownership", () => {
  it("composes concurrent blows in the turned parent's axes and restores all original styles", () => {
    const ancestor = document.createElement("div");
    ancestor.style.transform = "matrix(0, 2, -2, 0, 0, 0)";
    document.body.append(ancestor);
    const card = surface(ancestor);
    card.style.translate = "3px 4px";
    card.style.rotate = "5deg";
    card.style.scale = "1.1 0.9";
    const original = [card.style.translate, card.style.rotate, card.style.scale];
    const first = applyCombatKnockback(card, 100, 0, band, 1);
    const second = applyCombatKnockback(card, 100, 0, band, 1);
    vi.advanceTimersByTime(64);
    expect(card.style.translate).toContain("calc(3px + 0px)");
    expect(card.style.translate).toMatch(/calc\(4px \+ -[\d.]+px\)/);
    const combined = card.style.translate;
    first?.();
    expect(card.style.translate).not.toBe(combined);
    second?.();
    expect([card.style.translate, card.style.rotate, card.style.scale]).toEqual(original);
    expect(vi.getTimerCount()).toBe(0);
  });
});
