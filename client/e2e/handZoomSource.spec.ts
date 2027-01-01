// The page callbacks below run in the browser; the Node project this spec is
// type-checked in has no DOM types of its own.
/// <reference lib="dom" />
import { readFileSync } from "node:fs";
import { expect, test, type Page } from "@playwright/test";

// The hand zoom grows out of the hovered (or held) hand card, so that one card
// must not draw a second copy behind it, while the rest of the fan stays put.
// Real WASM adapter and the shipped Load Game State UI; printed card text only.

const contract: unknown = JSON.parse(readFileSync(new URL("../../fixtures/adapter-contract/state_update.json", import.meta.url), "utf8"));
const native = (contract as { data: { state: { players: Record<string, unknown>[] } & Record<string, unknown> } }).data.state;
const playerDefaults = native.players[0];

const cost = (generic: number, shards: string[]) => ({ type: "Cost", generic, shards });
const noCost = { type: "NoCost" };
const printed = (name: string, mana_cost: unknown, core_types: string[], subtypes: string[], supertypes: string[],
  oracle_text: string | null, pt: [number, number] | null = null) => ({
  name, mana_cost, card_type: { supertypes, core_types, subtypes },
  power: pt ? { type: "Fixed", value: pt[0] } : null, toughness: pt ? { type: "Fixed", value: pt[1] } : null,
  loyalty: null, defense: null, oracle_text, abilities: [], triggers: [], static_abilities: [], replacements: [], keywords: [],
});
const database: Record<string, ReturnType<typeof printed>> = {
  "toxic deluge": printed("Toxic Deluge", cost(2, ["Black"]), ["Sorcery"], [], [], "As an additional cost to cast this spell, pay X life.\nAll creatures get -X/-X until end of turn."),
  "lightning bolt": printed("Lightning Bolt", cost(0, ["Red"]), ["Instant"], [], [], "Lightning Bolt deals 3 damage to any target."),
  counterspell: printed("Counterspell", cost(0, ["Blue", "Blue"]), ["Instant"], [], [], "Counter target spell."),
  "giant growth": printed("Giant Growth", cost(0, ["Green"]), ["Instant"], [], [], "Target creature gets +3/+3 until end of turn."),
  "serra angel": printed("Serra Angel", cost(3, ["White", "White"]), ["Creature"], ["Angel"], [], "Flying\nVigilance (Attacking doesn't cause this creature to tap.)", [4, 4]),
  island: printed("Island", noCost, ["Land"], ["Island"], ["Basic"], "({T}: Add {U}.)"),
  forest: printed("Forest", noCost, ["Land"], ["Forest"], ["Basic"], "({T}: Add {G}.)"),
};
const HAND = ["toxic deluge", "lightning bolt", "counterspell", "giant growth", "serra angel", "island", "forest"];

function handObject(id: number, owner: number, key: string) {
  const c = database[key];
  const p = c.power?.value ?? null, t = c.toughness?.value ?? null;
  return {
    id, card_id: id, owner, controller: owner, zone: "Hand", tapped: false, face_down: false, flipped: false, transformed: false,
    damage_marked: 0, dealt_deathtouch_damage: false, attached_to: null, attachments: [], counters: {},
    name: c.name, base_name: c.name, power: p, toughness: t, base_power: p, base_toughness: t, loyalty: null,
    card_types: c.card_type, base_card_types: c.card_type, mana_cost: c.mana_cost, base_mana_cost: c.mana_cost,
    keywords: [], abilities: [], trigger_definitions: [], replacement_definitions: [], static_definitions: [], color: [],
    base_keywords: [], base_color: [], base_abilities: [], base_trigger_definitions: [], base_replacement_definitions: [],
    base_static_definitions: [], timestamp: id, entered_battlefield_turn: null,
  };
}

function handState(seats: number) {
  const objects: Record<number, ReturnType<typeof handObject>> = {};
  const hands: number[][] = [];
  let next = 1;
  for (let seat = 0; seat < seats; seat++) {
    hands[seat] = [];
    for (const key of seat === 0 ? HAND : ["island", "forest", "island"]) {
      objects[next] = handObject(next, seat, key);
      hands[seat].push(next++);
    }
  }
  const ffa = seats > 2;
  return {
    ...native, rng_seed: 1, turn_number: 3, active_player: 0, phase: "PreCombatMain",
    format_config: { ...(native.format_config as object), format: ffa ? "FreeForAll" : "Standard", starting_life: ffa ? 40 : 20,
      min_players: 2, max_players: Math.max(seats, 2), team_based: false },
    players: Array.from({ length: seats }, (_, id) => ({ ...playerDefaults, id, life: ffa ? 40 : 20, library: [], hand: hands[id], graveyard: [] })),
    seat_order: Array.from({ length: seats }, (_, id) => id), objects, battlefield: [], stack: [], exile: [], command_zone: [],
    next_object_id: next, priority_player: 0, waiting_for: { type: "Priority", data: { player: 0 } },
  };
}

async function loadHand(page: Page, seats: number, motion: "normal" | "reduced", speed = 1, cardPreviewMode: "follow" | "shift" = "follow") {
  await page.emulateMedia({ reducedMotion: motion === "reduced" ? "reduce" : "no-preference" });
  await page.route("**/card-data.json", (route) => route.fulfill({ json: database }));
  await page.route("**/scryfall-data.json", (route) => route.fulfill({ json: {} }));
  await page.route("**/scryfall-sets.json", (route) => route.fulfill({ json: {} }));
  await page.addInitScript(({ animationSpeedMultiplier, cardPreviewMode }) => {
    if (localStorage.getItem("phase-preferences") !== null) return;
    localStorage.setItem("phase-preferences", JSON.stringify({
      version: 42,
      state: {
        language: "en", multiplayerSplitLayoutNudgeDismissed: true, animationSpeedMultiplier,
        masterVolume: 0, sfxVolume: 0, musicVolume: 0, cardPreviewMode, boardBackground: "none", nativeEngineEnabled: false,
      },
    }));
  }, { animationSpeedMultiplier: speed, cardPreviewMode });
  await page.goto("/");
  await page.getByRole("button", { name: "Load Game State", exact: true }).click();
  await page.getByRole("textbox").fill(JSON.stringify(handState(seats)));
  await page.getByRole("button", { name: "Load", exact: true }).click();
  await expect(page.getByTestId("player-area-0")).toBeVisible();
  // Sandbox tooltips can sit over the hand; dismiss whatever is there.
  // They appear one after another, so give each a moment to show before looking for the next.
  for (let i = 0; i < 5; i++) {
    await page.waitForTimeout(400);
    await page.getByRole("button", { name: "Dismiss", exact: true }).click({ timeout: 1000 }).catch(() => undefined);
  }
  await expect(page.locator("[data-hand-card]")).toHaveCount(HAND.length);
}

/** Effective opacity of every hand card face, and of the zoom, as the product up the ancestor chain. */
function measure(page: Page) {
  return page.evaluate(() => {
    const eff = (el: Element) => {
      let o = 1;
      for (let n: Element | null = el; n; n = n.parentElement) o *= Number(getComputedStyle(n).opacity);
      return o;
    };
    return {
      faces: Array.from(document.querySelectorAll("[data-hand-card]")).map((c) => {
        const face = c.querySelector("[data-hand-card-face]");
        return face ? eff(face) : NaN;
      }),
      zoom: (() => {
        const z = document.querySelector("[data-card-preview]");
        return z ? eff(z) : null;
      })(),
    };
  });
}

/** A point that really lands on a hand card (not on an overlay laid over the hand). */
function handPoint(page: Page) {
  return page.evaluate(() => {
    const cards = Array.from(document.querySelectorAll("[data-hand-card]"));
    for (const [idx, c] of cards.entries()) {
      const r = c.getBoundingClientRect();
      for (let fy = 0.15; fy <= 0.9; fy += 0.1) for (let fx = 0.25; fx <= 0.75; fx += 0.1) {
        const x = r.left + r.width * fx, y = r.top + r.height * fy;
        if (x < 0 || y < 0 || x > innerWidth - 1 || y > innerHeight - 1) continue;
        const e = document.elementFromPoint(x, y);
        if (e && e.closest("[data-player-hand]")) return { idx, x, y };
      }
    }
    return null;
  });
}

const allVisible = (faces: number[]) => faces.every((f) => f === 1);

test("desktop drag takeover dismisses the open hand zoom without travelling across the lifted card", async ({ page }) => {
  await page.setViewportSize({ width: 1440, height: 900 });
  await loadHand(page, 2, "normal");
  const at = (await handPoint(page))!;
  await page.mouse.move(at.x, at.y);
  const zoom = page.locator("[data-card-preview]");
  await expect.poll(async () => (await measure(page)).faces[at.idx]).toBe(0);
  // At its resting pose the zoom has no transform. Measure only its exit.
  await expect(zoom).toHaveCSS("transform", "none");
  const travel = await zoom.evaluateHandle((el) => {
    const start = el.getBoundingClientRect();
    const seen = { distance: 0 };
    const sample = () => {
      if (!el.isConnected) return;
      if (Number(getComputedStyle(el).opacity) > 0.1) {
        const box = el.getBoundingClientRect();
        seen.distance = Math.max(seen.distance, Math.hypot(box.x - start.x, box.y - start.y, box.width - start.width));
      }
      requestAnimationFrame(sample);
    };
    requestAnimationFrame(sample);
    return seen;
  });

  const card = page.locator("[data-hand-card]").nth(at.idx);
  const home = (await card.boundingBox())!;
  await page.mouse.down();
  await page.mouse.move(at.x, at.y - 180, { steps: 8 });
  await expect.poll(async () => home.y - (await card.boundingBox())!.y).toBeGreaterThan(120);
  await expect(zoom).toHaveCount(0);
  await expect.poll(async () => (await measure(page)).faces[at.idx]).toBe(1);
  expect(await travel.jsonValue()).toEqual({ distance: 0 });
  await page.mouse.up();
});

test("desktop drag interrupts a hand zoom already shrinking toward its source", async ({ page }) => {
  await page.setViewportSize({ width: 1440, height: 900 });
  // Shift can dismiss the zoom without moving the pointer away from the card;
  // stretch the exit so a real drag can begin while it is travelling.
  await loadHand(page, 2, "normal", 8, "shift");
  const at = (await handPoint(page))!;
  await page.keyboard.down("Shift");
  await page.mouse.move(at.x, at.y);
  const zoom = page.locator("[data-card-preview]");
  await expect.poll(async () => (await measure(page)).faces[at.idx]).toBe(0);
  await expect(zoom).toHaveCSS("transform", "none");
  const exiting = (await zoom.elementHandle())!;
  await page.keyboard.up("Shift");
  await expect(zoom).not.toHaveCSS("transform", "none");
  expect(await exiting.isVisible()).toBe(true);

  const card = page.locator("[data-hand-card]").nth(at.idx);
  const y = (await card.boundingBox())!.y;
  await page.mouse.down();
  await page.mouse.move(at.x, at.y - 120, { steps: 4 });
  await expect.poll(async () => y - (await card.boundingBox())!.y, { timeout: 600 }).toBeGreaterThan(75);
  expect(await exiting.isVisible()).toBe(false);
  await page.mouse.up();
});

for (const seats of [2, 4]) {
  for (const motion of ["normal", "reduced"] as const) {
    test.describe(`${seats} players, ${motion} motion, mouse`, () => {
      test.use({ viewport: { width: 1440, height: 900 } });

      test("the zoomed card leaves the fan, its neighbours stay, and it returns afterwards", async ({ page }) => {
        await loadHand(page, seats, motion);
        const at = await handPoint(page);
        expect(at).not.toBeNull();
        await page.mouse.move(at!.x, at!.y);

        await expect.poll(async () => (await measure(page)).faces[at!.idx]).toBe(0);
        const during = await measure(page);
        expect(during.zoom).toBe(1);
        expect(during.faces.filter((_, i) => i !== at!.idx).every((f) => f === 1)).toBe(true);

        await page.mouse.move(720, 250);
        await expect.poll(async () => allVisible((await measure(page)).faces)).toBe(true);
        await expect.poll(async () => (await measure(page)).zoom).toBeNull();
      });
    });
  }

  test.describe(`${seats} players, reduced motion, re-entry mid-exit`, () => {
    test.use({ viewport: { width: 1440, height: 900 } });

    test("the card stays visible until the returning zoom is fully opaque", async ({ page }) => {
      // The exit fade is stretched (speed 8: about 0.64 s) so that the pointer can really come back
      // while the zoom is part-transparent, instead of racing a fixed delay against an 80 ms fade.
      await loadHand(page, seats, "reduced", 8);
      const at = await handPoint(page);
      expect(at).not.toBeNull();
      await page.mouse.move(at!.x, at!.y);
      await expect.poll(async () => (await measure(page)).faces[at!.idx], { timeout: 20_000 }).toBe(0);
      await expect.poll(async () => (await measure(page)).zoom).toBe(1);

      // Leave; frame by frame, wait until the exit is genuinely under way, and pin that very element.
      await page.mouse.move(720, 250);
      const interrupted = await page.waitForFunction(() => {
        const z = document.querySelector("[data-card-preview]");
        if (!z) return null;
        let o = 1;
        for (let n: Element | null = z; n; n = n.parentElement) o *= Number(getComputedStyle(n).opacity);
        if (o <= 0.1 || o >= 0.9) return null;
        (window as unknown as { __zoom: Element }).__zoom = z;
        return o;
      }, undefined, { polling: "raf", timeout: 20_000 });
      expect(await interrupted.jsonValue()).toBeGreaterThan(0.1);

      // Record every frame from here on, then bring the pointer back mid-exit.
      await page.evaluate((idx) => {
        type Frame = { face: number; zoom: number | null; same: boolean };
        const w = window as unknown as { __zoom: Element; __frames: Frame[]; __stop: boolean };
        w.__frames = [];
        w.__stop = false;
        const eff = (el: Element) => {
          let o = 1;
          for (let n: Element | null = el; n; n = n.parentElement) o *= Number(getComputedStyle(n).opacity);
          return o;
        };
        const tick = () => {
          const z = document.querySelector("[data-card-preview]");
          const face = document.querySelectorAll("[data-hand-card]")[idx]?.querySelector("[data-hand-card-face]");
          w.__frames.push({ face: face ? eff(face) : NaN, zoom: z ? eff(z) : null, same: z === w.__zoom });
          if (!w.__stop) requestAnimationFrame(tick);
        };
        requestAnimationFrame(tick);
      }, at!.idx);
      await page.mouse.move(at!.x, at!.y);
      await expect.poll(async () => (await measure(page)).faces[at!.idx], { timeout: 20_000 }).toBe(0);
      await page.evaluate(() => { (window as unknown as { __stop: boolean }).__stop = true; });

      const frames = await page.evaluate(
        () => (window as unknown as { __frames: { face: number; zoom: number | null; same: boolean }[] }).__frames,
      );
      expect(frames.every((f) => f.zoom === null || f.same)).toBe(true); // the same preview came back
      const translucent = frames.filter((f) => f.zoom !== null && f.zoom < 0.99);
      test.info().annotations.push({ type: "translucent frames", description: String(translucent.length) });
      // The card is visible in every frame in which the returning zoom is part-transparent...
      expect(translucent.map((f) => f.face)).toEqual(translucent.map(() => 1));
      // ...and that was not vacuous: at 8x the fade-in spans a couple of dozen frames, so a handful is a floor.
      expect(translucent.length).toBeGreaterThanOrEqual(10);
      // ...and ends up hidden under the opaque zoom.
      expect(frames[frames.length - 1]).toMatchObject({ face: 0, zoom: 1 });
    });
  });
}

test.describe("iPad landscape, touch hold", () => {
  test.use({ viewport: { width: 1024, height: 768 }, hasTouch: true });

  // From 1024 px up a held card opens through the generic long press; a finger
  // gets the same bottom-anchored, viewport-sized hold as the sub-1024 scrub.
  test("a held card opens at the bottom over its card and closes when the finger lifts", async ({ page }) => {
    await loadHand(page, 2, "normal");
    await expect.poll(() => handPoint(page)).not.toBeNull();
    const at = await handPoint(page);
    // Where the held card stands before the finger touches it.
    // The card under the finger: a tilted neighbour can cover handPoint's card.
    const under = await page.evaluateHandle(([x, y]) => document.elementFromPoint(x, y)!.closest("[data-hand-card]")!, [at!.x, at!.y]);
    const origin = await under.evaluate((card) => {
      const rect = card.getBoundingClientRect();
      const log = getComputedStyle(card).getPropertyValue("--game-log-width").trim();
      const logPx = (Number.parseFloat(log) || 0)
        * (log.endsWith("rem") ? Number.parseFloat(getComputedStyle(document.documentElement).fontSize) : 1);
      return { centerX: rect.left + rect.width / 2, boardRight: innerWidth - logPx };
    });
    const cdp = await page.context().newCDPSession(page);
    await cdp.send("Input.dispatchTouchEvent", { type: "touchStart", touchPoints: [{ x: at!.x, y: at!.y }] });

    // Wait for the HOLD, not a docked hover preview that a hybrid touch surface
    // may open before the 500 ms long press.
    await expect.poll(async () => {
      const held = await page.evaluate(() =>
        document.querySelector<HTMLElement>("[data-card-preview]")?.style.bottom === "0px");
      return held && (await measure(page)).zoom === 1;
    }).toBe(true);
    // It grows out of the hand card: measure once it has reached its size.
    await expect.poll(async () => Math.abs(await page.evaluate(() =>
      document.querySelector("[data-card-preview] [data-preview-face]")?.getBoundingClientRect().height ?? 0) - 537.6 * 0.85))
      .toBeLessThanOrEqual(2);
    const box = await page.evaluate(() => {
      const face = document.querySelector("[data-card-preview] [data-preview-face]");
      if (!face) return null;
      const r = face.getBoundingClientRect();
      // The bottom edge is the whole preview's: a hint line sits under the face.
      const bottom = face.closest("[data-card-preview]")!.getBoundingClientRect().bottom;
      return { left: r.left, right: r.right, bottom, width: r.width, height: r.height };
    });
    expect(box).not.toBeNull();
    // On the screen's bottom edge, over the held card; 85% of 70% of the 768px
    // height with the 5:7 card ratio.
    const left = Math.max(16, Math.min(origin.centerX - box!.width / 2, origin.boardRight - box!.width - 16));
    expect(Math.abs(box!.left - left)).toBeLessThanOrEqual(2);
    expect(Math.abs(box!.bottom - 768)).toBeLessThanOrEqual(2);
    expect(Math.abs(box!.height - 537.6 * 0.85)).toBeLessThanOrEqual(2);
    expect(Math.abs(box!.width - (537.6 * 0.85 * 5) / 7)).toBeLessThanOrEqual(2);

    await cdp.send("Input.dispatchTouchEvent", { type: "touchEnd", touchPoints: [] });
    // The lift alone closes it, and the mouse events the browser synthesizes do not reopen it.
    await expect.poll(async () => (await measure(page)).zoom).toBeNull();
    await page.waitForTimeout(300);
    expect((await measure(page)).zoom).toBeNull();
  });
});

test.describe("phone, release while the held card fades into the drag", () => {
  test.use({ viewport: { width: 390, height: 844 }, hasTouch: true, isMobile: true });

  test("the zoom keeps fading and does not brighten again", async ({ page }) => {
    // Slowed eight times, so the lift lands well inside the handoff.
    await loadHand(page, 2, "normal", 8);
    await expect.poll(() => handPoint(page)).not.toBeNull();
    const at = (await handPoint(page))!;
    const cdp = await page.context().newCDPSession(page);
    await cdp.send("Input.dispatchTouchEvent", { type: "touchStart", touchPoints: [{ x: at.x, y: at.y }] });
    await expect.poll(async () => (await measure(page)).zoom, { timeout: 15_000 }).toBe(1);
    await cdp.send("Input.dispatchTouchEvent", { type: "touchMove", touchPoints: [{ x: at.x, y: at.y - 60 }] });
    await expect.poll(async () => (await measure(page)).zoom ?? 1, { intervals: [30] }).toBeLessThan(0.8);

    await page.evaluate(() => {
      const seen: number[] = [];
      (window as unknown as { __zoom: number[] }).__zoom = seen;
      const tick = () => {
        const zoom = document.querySelector("[data-card-preview]");
        if (!zoom) return;
        seen.push(Number(getComputedStyle(zoom).opacity));
        requestAnimationFrame(tick);
      };
      tick();
    });
    await cdp.send("Input.dispatchTouchEvent", { type: "touchEnd", touchPoints: [] });
    await expect.poll(async () => (await measure(page)).zoom, { timeout: 15_000 }).toBeNull();

    const seen = await page.evaluate(() => (window as unknown as { __zoom: number[] }).__zoom);
    expect(seen.length).toBeGreaterThan(1);
    // Against the lowest seen so far: a slow climb is small from one frame to the next.
    let lowest = 1;
    for (const opacity of seen) {
      expect(opacity).toBeLessThanOrEqual(lowest + 0.05);
      lowest = Math.min(lowest, opacity);
    }
  });
});
