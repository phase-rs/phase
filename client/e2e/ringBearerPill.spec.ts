/// <reference lib="dom" />
import { readFileSync } from "node:fs";
import { expect, test, type Locator, type Page } from "@playwright/test";
import { openOnlineFixture } from "./onlineGameFixture";

const BEARER = 101;
const CARD = "[data-permanent-card]";
const PILL = "[data-permanent-status=ring]";
const VIEWPORT = { width: 1024, height: 768 };
const { data: { state: nativeState } } = JSON.parse(readFileSync(new URL("../../fixtures/adapter-contract/state_update.json", import.meta.url), "utf8"));
const nativeObject = JSON.parse(readFileSync(new URL("../../fixtures/adapter-contract/game_object.json", import.meta.url), "utf8"));
const bear = {
  ...nativeObject, name: "Grizzly Bears", base_name: "Grizzly Bears", keywords: [], base_keywords: [],
};
const database = {
  "grizzly bears": {
    name: bear.name, mana_cost: bear.mana_cost, card_type: bear.card_types, oracle_text: null,
    power: "2", toughness: "2", loyalty: null, defense: null,
    abilities: [], triggers: [], replacements: [], static_abilities: [], keywords: [],
  },
};

type Display = "art_crop" | "full_card";

async function openBoard(page: Page, display: Display, tapped: boolean, count: number, withGoad = false) {
  await page.setViewportSize(VIEWPORT);
  await page.emulateMedia({ reducedMotion: "reduce" });
  // Distinct P/T values keep the tapped neighbours in individual slots. Put
  // the bearer among them, not at the edge of an otherwise untested strip.
  const creatures = Array.from({ length: count }, (_, index) => ({ ...bear, id: 110 + index, tapped: true, power: 3 + index }));
  creatures.splice(Math.floor(count / 2), 0, { ...bear, id: BEARER, tapped, power: 2 });
  await openOnlineFixture(page, {
    ...nativeState,
    objects: Object.fromEntries(creatures.map(card => [card.id, card])),
    battlefield: creatures.map(card => card.id),
    next_object_id: 200,
    ring_bearer: { 0: BEARER },
    derived: { battlefield_statuses: { [BEARER]: [
      ...(withGoad ? [{ kind: "goaded", players: [1] }] : []),
      { kind: "ring_bearer" },
    ] } },
  }, { database, playerCount: 2, preferences: { battlefieldCardDisplay: display, tapRotation: "mtga", cardSize: "medium" } });
  return page.locator(`[data-permanent-card="${BEARER}"]`).locator(PILL);
}

async function expectPill(pill: Locator, display: Display, tapped: boolean, count: number) {
  await expect(pill).toBeVisible();
  if (count === 0) await expect(pill.getByText("Ring-bearer", { exact: true })).toBeVisible();
  await expect(async () => {
    const geometry = await pill.evaluate((element, { selector, overhang }) => {
      const card = element.closest<HTMLElement>(selector)!;
      const row = card.closest<HTMLElement>("[data-battlefield-row]")!;
      const label = element.querySelector(".permanent-status-label")!;
      const matrix = (node: HTMLElement) => {
        const transform = getComputedStyle(node).transform;
        return new DOMMatrixReadOnly(transform === "none" ? undefined : transform);
      };
      const rotation = matrix(card);
      const angle = Math.atan2(rotation.b, rotation.a);
      const faceBounds = card.getBoundingClientRect();
      const cx = (faceBounds.left + faceBounds.right) / 2;
      const cy = (faceBounds.top + faceBounds.bottom) / 2;
      const c = Math.cos(angle), s = Math.sin(angle);
      const box = (node: HTMLElement, transform = rotation) => {
        const bounds = node.getBoundingClientRect();
        const style = getComputedStyle(node);
        const x = (bounds.left + bounds.right) / 2 - cx;
        const y = (bounds.top + bounds.bottom) / 2 - cy;
        const scale = (parseFloat(style.getPropertyValue("--status-paint-scale")) || 1) * node.currentCSSZoom;
        const w = parseFloat(style.width) * scale * Math.hypot(transform.a, transform.b);
        const h = parseFloat(style.height) * scale * Math.hypot(transform.c, transform.d);
        return { x: x * c + y * s, y: y * c - x * s, w, h, angle: Math.atan2(transform.b, transform.a) - angle };
      };
      const face = box(card);
      const drawn = box(element as HTMLElement);
      const pillBounds = element.getBoundingClientRect();
      const rotatedSizeError = Math.max(
        Math.abs(pillBounds.width - (drawn.w * Math.abs(c) + drawn.h * Math.abs(s))),
        Math.abs(pillBounds.height - (drawn.w * Math.abs(s) + drawn.h * Math.abs(c))),
      );
      // Separating axes for a rectangle in the bearer's frame and a rotated
      // neighbour: bounding rectangles alone count empty tilted corners.
      const overlaps = (a: typeof drawn, b: typeof drawn) => {
        const cb = Math.cos(b.angle), sb = Math.sin(b.angle);
        const dx = b.x - a.x, dy = b.y - a.y;
        return [[1, 0], [0, 1], [cb, sb], [-sb, cb]].every(([u, v]) => {
          const radius = (a.w * Math.abs(u) + a.h * Math.abs(v)
            + b.w * Math.abs(u * cb + v * sb) + b.h * Math.abs(v * cb - u * sb)) / 2;
          return Math.abs(dx * u + dy * v) < radius - 0.03;
        });
      };
      const neighbours = Array.from(row.querySelectorAll<HTMLElement>(selector))
        .filter(node => node !== card && node.closest("[data-battlefield-row]") === row)
        .map(node => ({ id: node.dataset.permanentCard, box: box(node, matrix(node)) }));
      const hitsCards = neighbours.filter(other => overlaps(drawn, other.box)).map(other => other.id);
      const pt = card.querySelector<HTMLElement>("[data-permanent-pt]")!;
      return {
        angle: angle * 180 / Math.PI,
        rotatedSizeError,
        nearBottom: Math.abs(drawn.x) + drawn.w / 2 <= face.w / 2 + 0.5
          && drawn.y - drawn.h / 2 >= -face.h / 2 - 0.5
          && drawn.y + drawn.h / 2 <= face.h / 2 + overhang + 0.5,
        clippedBy: label.scrollWidth - label.clientWidth,
        hitsPT: overlaps(drawn, box(pt)),
        hitsCards, neighbours: neighbours.length,
      };
    }, { selector: CARD, overhang: display === "art_crop" ? 4 : 0 });
    expect(geometry.angle).toBeCloseTo(tapped ? 8 : 0, 1);
    expect(geometry.neighbours).toBe(count);
    expect(geometry.rotatedSizeError).toBeLessThan(0.25);
    expect(geometry.nearBottom).toBe(true);
    expect(geometry.hitsPT).toBe(false);
    expect(geometry.hitsCards).toEqual([]);
    expect(geometry.clippedBy).toBeLessThanOrEqual(1);
  }).toPass();
}

for (const display of ["art_crop", "full_card"] as const) {
  for (const tapped of [false, true]) {
    const pose = tapped ? "tapped" : "upright";
    test(`${display} ${pose}: a roomy row fits the full pill at the bottom edge`, async ({ page }) => {
      const pill = await openBoard(page, display, tapped, 0);
      await expectPill(pill, display, tapped, 0);
    });
    test(`${display} ${pose}: a crowded row keeps the pill off its neighbours`, async ({ page }) => {
      const count = display === "art_crop" ? 6 : 10;
      const pill = await openBoard(page, display, tapped, count);
      await expectPill(pill, display, tapped, count);
    });
  }
}

test("the Ring-bearer stays on one line or falls back to its glyph", async ({ page }) => {
  const pill = await openBoard(page, "art_crop", false, 0, true);
  const label = pill.getByText("Ring-bearer", { exact: true });
  const icon = pill.locator(".permanent-status-icon");
  const goaded = page.locator(`[data-permanent-card="${BEARER}"] [data-permanent-status=goaded]`);
  await expect(label).toBeVisible();
  await expect.poll(() => label.evaluate((element) => {
    const range = document.createRange();
    range.selectNodeContents(element);
    return range.getClientRects().length;
  })).toBe(1);
  // Force only the lane width so this exercises label fitting, not the board fitter.
  await page.addStyleTag({ content: ".permanent-status-lane { width: 36px }" });
  await expect(label).toBeHidden();
  await expect(icon).toBeVisible();
  await expect(goaded.locator(".permanent-status-label")).toBeHidden();
  await expect(goaded.locator(".permanent-status-icon")).toBeVisible();
  await page.addStyleTag({ content: ".permanent-status-lane { width: calc(15px / var(--status-lane-zoom)) }" });
  await expect.poll(() => pill.evaluate((element) => {
    const lane = element.closest(".permanent-status-lane")!.getBoundingClientRect();
    return Array.from(element.parentElement!.querySelectorAll(".permanent-status-icon")).every((mark) => {
      const box = mark.getBoundingClientRect();
      return box.width > 0 && box.left >= lane.left - 0.5 && box.right <= lane.right + 0.5;
    });
  })).toBe(true);
  await page.addStyleTag({ content: ".permanent-status-lane { width: calc(4px / var(--status-lane-zoom)) }" });
  await expect(goaded).toBeHidden();
  await expect(icon).toBeVisible();
  await pill.click();
  await expect(page.getByRole("dialog", { name: "Statuses of Grizzly Bears", exact: true }).getByText("Ring-bearer", { exact: true })).toBeVisible();
});
