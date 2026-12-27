// The page callbacks below run in the browser; the Node project this spec is
// type-checked in has no DOM types of its own.
/// <reference lib="dom" />
import { readFileSync } from "node:fs";
import { expect, test, type Page } from "@playwright/test";

// One release contract for a card dragged from the hand: past the play line it
// is played, inside the fan it is reordered, without an engine offer it is
// refused and comes home, and a double-click does what the flick does.
// Real WASM adapter and the shipped Load Game State UI; printed card text only.

const contract: unknown = JSON.parse(readFileSync(new URL("../../fixtures/adapter-contract/state_update.json", import.meta.url), "utf8"));
const native = (contract as { data: { state: { players: Record<string, unknown>[] } & Record<string, unknown> } }).data.state;
const playerDefaults = native.players[0];

const printed = (name: string, mana_cost: unknown, core_types: string[], subtypes: string[], supertypes: string[], oracle_text: string) => ({
  name, mana_cost, card_type: { supertypes, core_types, subtypes }, power: null, toughness: null,
  loyalty: null, defense: null, oracle_text, abilities: [] as unknown[], triggers: [], static_abilities: [], replacements: [],
  keywords: [] as unknown[],
});
const database: Record<string, ReturnType<typeof printed>> = {
  forest: printed("Forest", { type: "NoCost" }, ["Land"], ["Forest"], ["Basic"], "({T}: Add {G}.)"),
  counterspell: printed("Counterspell", { type: "Cost", generic: 0, shards: ["Blue", "Blue"] }, ["Instant"], [], [], "Counter target spell."),
  island: printed("Island", { type: "NoCost" }, ["Land"], ["Island"], ["Basic"], "({T}: Add {U}.)"),
  "street wraith": {
    ...printed("Street Wraith", { type: "Cost", generic: 3, shards: ["Black", "Black"] }, ["Creature"], ["Wraith"], [],
      "Swampwalk (This creature can't be blocked as long as defending player controls a Swamp.)\nCycling\u2014Pay 2 life. (Pay 2 life, Discard this card: Draw a card.)"),
    keywords: [{ Landwalk: "Swamp" }, { Cycling: { type: "NonMana", data: { type: "PayLife", amount: { type: "Fixed", value: 2 } } } }],
    abilities: [{
      kind: "Activated", effect: { type: "Draw", count: { type: "Fixed", value: 1 }, target: { type: "Controller" } },
      cost: { type: "Composite", costs: [
        { type: "PayLife", amount: { type: "Fixed", value: 2 } },
        { type: "Discard", count: { type: "Fixed", value: 1 }, filter: null, random: false, self_ref: true },
      ] },
      sub_ability: null, duration: null, description: null, target_prompt: null, activation_zone: "Hand",
      ability_tag: { type: "Cycling" }, condition: null, optional_targeting: false, optional: false,
      forward_result: false, consumes_source: true,
    }],
  },
};
// With no mana and an empty stack the engine offers the lands and not Counterspell.
const HAND = ["counterspell", "forest", "counterspell", "island", "counterspell"];

function handObject(id: number, owner: number, key: string) {
  const c = database[key];
  return {
    id, card_id: id, owner, controller: owner, zone: "Hand", tapped: false, face_down: false, flipped: false, transformed: false,
    damage_marked: 0, dealt_deathtouch_damage: false, attached_to: null, attachments: [], counters: {},
    name: c.name, base_name: c.name, power: null, toughness: null, base_power: null, base_toughness: null, loyalty: null,
    card_types: c.card_type, base_card_types: c.card_type, mana_cost: c.mana_cost, base_mana_cost: c.mana_cost,
    keywords: c.keywords, abilities: c.abilities, trigger_definitions: [], replacement_definitions: [], static_definitions: [], color: [],
    base_keywords: c.keywords, base_color: [], base_abilities: c.abilities, base_trigger_definitions: [], base_replacement_definitions: [],
    base_static_definitions: [], timestamp: id, entered_battlefield_turn: null,
  };
}

function handState(seats: number, localHand: readonly string[], opponentGraveyard = false) {
  const objects: Record<number, ReturnType<typeof handObject>> = {};
  const hands: number[][] = [];
  let next = 1;
  for (let seat = 0; seat < seats; seat++) {
    hands[seat] = [];
    for (const key of seat === 0 ? localHand : ["island", "forest", "island"]) {
      objects[next] = handObject(next, seat, key);
      hands[seat].push(next++);
    }
  }
  const graveyards: number[][] = hands.map(() => []);
  if (opponentGraveyard) {
    objects[next] = { ...handObject(next, 1, "forest"), zone: "Graveyard" };
    graveyards[1].push(next++);
  }
  const ffa = seats > 2;
  return {
    ...native, rng_seed: 1, turn_number: 3, active_player: 0, phase: "PreCombatMain",
    format_config: { ...(native.format_config as object), format: ffa ? "FreeForAll" : "Standard", starting_life: ffa ? 40 : 20,
      min_players: 2, max_players: Math.max(seats, 2), team_based: false },
    players: Array.from({ length: seats }, (_, id) => ({ ...playerDefaults, id, life: ffa ? 40 : 20, library: [], hand: hands[id], graveyard: graveyards[id] })),
    seat_order: Array.from({ length: seats }, (_, id) => id), objects, battlefield: [], stack: [], exile: [], command_zone: [],
    next_object_id: next, priority_player: 0, waiting_for: { type: "Priority", data: { player: 0 } },
  };
}

async function loadHand(page: Page, seats: number, localHand = HAND, opponentGraveyard = false, smallFan = false) {
  await page.route("**/card-data.json", (route) => route.fulfill({ json: database }));
  await page.route("**/scryfall-data.json", (route) => route.fulfill({ json: {} }));
  await page.route("**/scryfall-sets.json", (route) => route.fulfill({ json: {} }));
  await page.addInitScript((smallFan) => {
    if (localStorage.getItem("phase-preferences") !== null) return;
    localStorage.setItem("phase-preferences", JSON.stringify({
      version: 42,
      state: {
        language: "en", multiplayerSplitLayoutNudgeDismissed: true, priorityPassingMode: "FullControl",
        masterVolume: 0, sfxVolume: 0, musicVolume: 0, boardBackground: "none", nativeEngineEnabled: false,
        animationSpeedMultiplier: 1,
        ...(smallFan && { cardSize: "small", logPanelLastChoice: "closed" }),
      },
    }));
  }, smallFan);
  await page.goto("/");
  await page.getByRole("button", { name: "Load Game State", exact: true }).click();
  await page.getByRole("textbox").fill(JSON.stringify(handState(seats, localHand, opponentGraveyard)));
  await page.getByRole("button", { name: "Load", exact: true }).click();
  await expect(page.getByTestId("player-area-0")).toBeVisible();
  // Sandbox tooltips can sit over the hand; they appear one after another.
  for (let i = 0; i < 5; i++) {
    await page.waitForTimeout(400);
    await page.getByRole("button", { name: "Dismiss", exact: true }).click({ timeout: 1000 }).catch(() => undefined);
  }
  await expect(page.locator("[data-hand-card]")).toHaveCount(localHand.length);
}

/** Hand object ids, left to right, as shown. */
const shownHand = (page: Page) =>
  page.locator("[data-hand-card]").evaluateAll((cards) => cards.map((c) => Number(c.getAttribute("data-object-id"))));

/** A point that really lands on the given card (the fan overlaps and bars cover its lower edge). */
async function pointOn(page: Page, id: number, from = 0.15) {
  const at = () => page.evaluate(({ objectId, from }) => {
    const card = document.querySelector(`[data-hand-card][data-object-id="${objectId}"]`);
    if (!card) return null;
    const r = card.getBoundingClientRect();
    for (let fy = from; fy <= 0.9; fy += 0.05) for (let fx = 0.1; fx <= 0.9; fx += 0.05) {
      const x = r.left + r.width * fx, y = r.top + r.height * fy;
      if (x < 0 || y < 0 || x > innerWidth - 1 || y > innerHeight - 1) continue;
      if (document.elementFromPoint(x, y)?.closest("[data-hand-card]") === card) return { x, y };
    }
    return null;
  }, { objectId: id, from });
  await expect.poll(at).not.toBeNull();
  return (await at())!;
}

async function mouseDrag(page: Page, from: { x: number; y: number }, to: { x: number; y: number }) {
  await page.mouse.move(from.x, from.y);
  await page.mouse.down();
  await page.mouse.move(to.x, to.y, { steps: 16 });
  await page.mouse.up();
}

/** The card's box once its return has stopped moving. */
async function restingBox(page: Page, id: number) {
  const card = page.locator(`[data-hand-card][data-object-id="${id}"]`);
  let last = "";
  await expect.poll(async () => {
    const box = JSON.stringify(await card.boundingBox());
    const still = box === last;
    last = box;
    return still;
  }, { intervals: [250] }).toBe(true);
  return (await card.boundingBox())!;
}

/** The size of the square, centred on the control, in which every probed point
 *  still hits it: what a finger can actually press, pseudo-elements included. */
const pressable = (page: Page, selector: string) =>
  page.locator(selector).first().evaluate((el) => {
    const r = el.getBoundingClientRect();
    const cx = r.left + r.width / 2, cy = r.top + r.height / 2;
    const hits = (x: number, y: number) => {
      const at = document.elementFromPoint(x, y);
      return at !== null && el.contains(at);
    };
    const span = (dx: number, dy: number) => {
      let n = 0;
      while (n < 60 && hits(cx + dx * (n + 0.5), cy + dy * (n + 0.5))) n++;
      return n;
    };
    return { width: span(-1, 0) + span(1, 0), height: span(0, -1) + span(0, 1) };
  });

async function expectTouchSized(page: Page, selector: string) {
  const size = await pressable(page, selector);
  expect(size.width).toBeGreaterThanOrEqual(44);
  expect(size.height).toBeGreaterThanOrEqual(44);
}

test.describe("iPad landscape, touch targets", () => {
  test.use({ viewport: { width: 1024, height: 768 }, hasTouch: true, isMobile: true });

  test("the hand organizer and its selects are 44px to a finger", async ({ page }) => {
    await loadHand(page, 2);
    const trigger = 'button[aria-label="Organize hand"]';
    await expectTouchSized(page, trigger);
    await page.locator(trigger).tap();
    // The organizer scales in from 90%: measured mid-way a 44px select reads 39px. Wait for it to rest.
    await expect.poll(() => page.locator("select").first().evaluate((select) => {
      for (let node: Element | null = select; node; node = node.parentElement) {
        if (getComputedStyle(node).transform !== "none") return false;
      }
      return true;
    }), { intervals: [100] }).toBe(true);
    await expectTouchSized(page, "select >> nth=0");
    await expectTouchSized(page, "select >> nth=1");
  });
});

test.describe("iPad portrait, touch targets", () => {
  test.use({ viewport: { width: 768, height: 1024 }, hasTouch: true, isMobile: true });

  test("the drawer's close button and selects are 44px to a finger", async ({ page }) => {
    await loadHand(page, 2);
    await page.getByRole("button", { name: /^View full hand/ }).first().tap();
    const dialog = '[role="dialog"]';
    await expect(page.locator(dialog)).toBeVisible();
    await expectTouchSized(page, `${dialog} button:text-is("Close")`);
    await expectTouchSized(page, `${dialog} select >> nth=0`);
    await expectTouchSized(page, `${dialog} select >> nth=1`);
  });

  test("a tap on the drawer reorder controls moves the card without a drag", async ({ page }) => {
    await loadHand(page, 2);
    const before = await shownHand(page);
    await page.getByRole("button", { name: /^View full hand/ }).first().tap();
    const dialog = '[role="dialog"]';
    // The drawer slides up: measure the controls once they have stopped moving.
    const earlier = page.locator(`${dialog} button[aria-label="Move Forest earlier"]`);
    await expect(earlier).toBeVisible();
    let last = "";
    await expect.poll(async () => {
      const box = JSON.stringify(await earlier.boundingBox());
      const still = box === last;
      last = box;
      return still;
    }, { intervals: [250] }).toBe(true);
    for (const label of ["Move Forest earlier", "Drag Forest to reorder", "Move Forest later"]) {
      await expectTouchSized(page, `${dialog} button[aria-label="${label}"]`);
    }
    await page.getByRole("button", { name: "Move Forest later" }).tap();
    await expect.poll(() => shownHand(page)).toEqual([before[0], before[2], before[1], ...before.slice(3)]);
  });
});

test.describe("short phone, touch targets", () => {
  test.use({ viewport: { width: 390, height: 600 }, hasTouch: true, isMobile: true });

  test("the drawer's close button and both selects hit at least 44 by 44", async ({ page }) => {
    await loadHand(page, 2);
    await page.getByRole("button", { name: /^View full hand/ }).first().tap();
    const dialog = '[role="dialog"]';
    await expect(page.locator(dialog)).toBeVisible();
    for (const selector of [`${dialog} button:text-is("Close")`, `${dialog} select >> nth=0`, `${dialog} select >> nth=1`]) {
      // A visible drawer can still be sliding into the viewport.
      await expect.poll(async () => {
        const { width, height } = await pressable(page, selector);
        return width >= 44 && height >= 44;
      }).toBe(true);
    }
  });
});

test.describe("desktop card return while the pointer stays at the drop point", () => {
  test.use({ viewport: { width: 1440, height: 900 } });

  test("returns an unoffered card without waiting for another mouse movement", async ({ page }) => {
    await loadHand(page, 2);
    const [spell] = await shownHand(page);
    const card = page.locator(`[data-hand-card][data-object-id="${spell}"]`);
    const before = await restingBox(page, spell);
    const from = await pointOn(page, spell);
    await page.mouse.move(from.x, from.y);
    await page.mouse.down();
    await page.mouse.move(from.x, from.y - 250, { steps: 12 });
    await expect.poll(async () => before.y - (await card.boundingBox())!.y).toBeGreaterThan(120);
    await page.mouse.up();
    await expect.poll(async () => Math.abs((await card.boundingBox())!.y - before.y)).toBeLessThan(3);
    await expect(page.locator("[data-hand-card]")).toHaveCount(HAND.length);
  });

  test("the primary pointer cannot move the card again after a second contact cancels", async ({ page }) => {
    await loadHand(page, 2);
    const [, forest] = await shownHand(page);
    const card = page.locator(`[data-hand-card][data-object-id="${forest}"]`);
    const before = await restingBox(page, forest);
    const from = await pointOn(page, forest);
    await page.mouse.move(from.x, from.y);
    await page.mouse.down();
    await page.mouse.move(from.x, from.y - 220, { steps: 12 });
    await expect.poll(async () => before.y - (await card.boundingBox())!.y).toBeGreaterThan(120);
    await page.locator("body").dispatchEvent("pointerdown", {
      bubbles: true, pointerId: 17, pointerType: "touch", isPrimary: false,
    });
    // Keep the primary held and moving. A still-live Motion session overwrites
    // the return on this move, even when the app's release handler is disabled.
    await page.mouse.move(from.x + 120, from.y - 290, { steps: 12 });
    await expect.poll(async () => {
      const box = (await card.boundingBox())!;
      return Math.hypot(box.x - before.x, box.y - before.y);
    }).toBeLessThan(3);
    await page.mouse.up();
    await expect(page.locator("[data-hand-card]")).toHaveCount(HAND.length);
  });
});

test("short desktop: the carried hand card paints above a selected higher-index card", async ({ page }) => {
  await page.setViewportSize({ width: 1440, height: 490 });
  await loadHand(page, 2, new Array<string>(12).fill("forest"));
  await expect(page.locator("[data-player-bar-slot]")).toHaveCount(0);
  const ids = await shownHand(page);
  const [leftId, rightId] = [ids[4], ids[7]];
  const left = page.locator(`[data-hand-card][data-object-id="${leftId}"]`);
  const right = page.locator(`[data-hand-card][data-object-id="${rightId}"]`);
  const pick = await pointOn(page, rightId);
  await page.mouse.click(pick.x, pick.y);
  const from = await pointOn(page, leftId);
  await page.mouse.move(from.x, from.y);
  const home = await restingBox(page, leftId);
  const destination = (await right.boundingBox())!;
  await page.mouse.down();
  await page.mouse.move(destination.x + destination.width * 0.45, from.y - 12, { steps: 12 });
  await expect.poll(() => left.evaluate((el, { rightId, x }) => {
    const other = document.querySelector(`[data-hand-card][data-object-id="${rightId}"]`)!;
    const a = el.getBoundingClientRect(), b = other.getBoundingClientRect();
    if (a.x - x < 15) return false;
    const liftedFace = el.querySelector("[data-hand-card-face]")!;
    const selectedFace = other.querySelector("[data-hand-card-face]")!;
    const start = Math.max(a.left, b.left, 0);
    const end = Math.min(a.right, b.right, innerWidth);
    const bottom = Math.min(a.bottom, b.bottom, innerHeight);
    for (let y = Math.max(a.top, b.top, 0) + 4; y < bottom - 4; y += 8) {
      for (let x = start + 4; x < end - 4; x += 8) {
        const layers = document.elementsFromPoint(x, y);
        const carried = layers.findIndex((node) => liftedFace.contains(node));
        const selected = layers.findIndex((node) => selectedFace.contains(node));
        if (carried >= 0 && selected >= 0) return carried < selected;
      }
    }
    return false;
  }, { rightId, x: home.x })).toBe(true);
  await page.mouse.up();
});

test("4-player 4K: the moving return paints above the fan but below the overlapping slim bar", async ({ page }) => {
  // Step the glide frame by frame so even a busy 4K runner samples the bar.
  await page.clock.install();
  await page.setViewportSize({ width: 3840, height: 2160 });
  await loadHand(page, 4);
  const [, , spell] = await shownHand(page);
  const card = page.locator(`[data-hand-card][data-object-id="${spell}"]`);
  await expect(page.locator("[data-player-bar-slot] [data-player-bar-layout]")).toBeVisible();
  const before = await restingBox(page, spell);
  const from = await pointOn(page, spell);
  await page.mouse.move(from.x, from.y);
  // Let hover lift the card before pickup. Returning to that raised pose
  // and then dropping to the resting layer would put it under a neighbour
  // while it was still moving home.
  const layer = card.locator("..");
  await expect(layer).toHaveAttribute("data-hand-peek", "active");
  await page.mouse.down();
  // Held back over the bar, the carried card paints above it.
  await page.mouse.move(from.x, from.y - 40, { steps: 4 });
  await expect.poll(() => card.evaluate((el) => {
    const bar = document.querySelector("[data-player-bar-slot] [data-player-bar-layout]")!;
    const face = el.querySelector("[data-hand-card-face]")!;
    const rect = face.getBoundingClientRect();
    const barRect = bar.getBoundingClientRect();
    const left = Math.max(rect.left, barRect.left);
    const top = Math.max(rect.top, barRect.top);
    const width = Math.min(rect.right, barRect.right, innerWidth) - left;
    const height = Math.min(rect.bottom, barRect.bottom, innerHeight) - top;
    for (let fy = 0.1; fy < 1; fy += 0.2) {
      for (let fx = 0.1; fx < 1; fx += 0.2) {
        const layers = document.elementsFromPoint(left + width * fx, top + height * fy);
        const carried = layers.findIndex((node) => face.contains(node));
        const under = layers.findIndex((node) => bar.contains(node));
        if (carried >= 0 && under >= 0) return carried < under ? "card" : "bar";
      }
    }
    return "no overlap";
  })).toBe("card");
  await page.mouse.move(from.x, from.y - 900, { steps: 12 });
  await expect.poll(async () => before.y - (await card.boundingBox())!.y).toBeGreaterThan(500);

  const frames = await card.evaluateHandle((el, homeY) => {
    const bar = document.querySelector("[data-player-bar-slot] [data-player-bar-layout]")!;
    const face = el.querySelector("[data-hand-card-face]")!;
    const seen = { overlappingBar: false, overlappingFan: false, aboveBar: false, belowFan: false };
    document.addEventListener("pointerup", () => {
      let lastY = el.getBoundingClientRect().y;
      const deadline = performance.now() + 3000;
      const sample = () => {
        const y = el.getBoundingClientRect().y;
        if (!el.isConnected || performance.now() > deadline) return;
        // The arrival frame is read for the bar too, while the card still has its returning layer: a
        // slow machine can step straight past the overlap, and a resting card proves nothing. The fan
        // is judged only on the way, since later neighbours cover a card that has arrived.
        const home = y >= homeY - 1;
        // In the slim bar the layer lives on the card's wrapper, which clips and stacks it.
        if (home ? [el, el.parentElement!].some((node) => getComputedStyle(node).zIndex === "39") : y > lastY + 0.25) {
          const rect = face.getBoundingClientRect();
          const right = Math.min(rect.right, innerWidth);
          const bottom = Math.min(rect.bottom, innerHeight);
          // The bar is a thin row now: sample finely enough that a strip a few percent of the card tall is hit.
          for (let fy = 0.02; fy < 1; fy += 0.04) {
            for (let fx = 0.1; fx < 1; fx += 0.15) {
              const layers = document.elementsFromPoint(
                rect.left + (right - rect.left) * fx, rect.top + (bottom - rect.top) * fy,
              );
              const moving = layers.findIndex((node) => face.contains(node));
              if (moving < 0) continue;
              const barIndex = layers.findIndex((node) => bar.contains(node));
              if (barIndex >= 0) {
                seen.overlappingBar = true;
                if (barIndex > moving) seen.aboveBar = true;
              }
              const neighbor = layers.findIndex((node) => {
                const handFace = node.closest("[data-hand-card-face]");
                return handFace !== null && handFace !== face;
              });
              if (neighbor >= 0 && !home) {
                seen.overlappingFan = true;
                if (neighbor < moving) seen.belowFan = true;
              }
            }
          }
        }
        lastY = y;
        if (!home) requestAnimationFrame(sample);
      };
      requestAnimationFrame(sample);
    }, { capture: true, once: true });
    return seen;
  }, before.y);

  await page.mouse.up();
  // Motion defers drag end to the next frame. The shake uses the native
  // timeline, so finish it before stepping through the return.
  await expect.poll(async () => {
    await page.clock.runFor(16);
    return layer.evaluate(el => getComputedStyle(el).zIndex);
  }).not.toBe("45");
  await card.evaluate(async el => {
    const shake = el.getAnimations().find(({ effect }) =>
      effect instanceof KeyframeEffect && effect.getKeyframes().some(frame => "translate" in frame));
    await shake?.finished;
  });
  await page.clock.runFor(1200);
  expect(Math.abs((await card.boundingBox())!.y - before.y)).toBeLessThan(1);
  expect(await frames.jsonValue()).toEqual({ overlappingBar: true, overlappingFan: true, aboveBar: false, belowFan: false });
});

test("short desktop: a stationary hand hover stays visible without taking the source's press", async ({ page }) => {
  await loadHand(page, 2);
  await page.setViewportSize({ width: 3440, height: 178 });
  const [, forest] = await shownHand(page);
  const card = page.locator(`[data-hand-card][data-object-id="${forest}"]`);
  const face = card.locator("[data-hand-card-face]");
  const detail = page.locator("[data-card-preview]");
  // Reach the short-fit fallback, not the regular hand zoom.
  await expect.poll(() => card.evaluate((el) =>
    (el as HTMLElement).offsetWidth > (innerHeight - 16) * 488 / 680,
  )).toBe(true);
  // Only the card's top edge shows in a window this short. Aim after the hand has settled:
  // a point taken while it is still moving is not on the card a moment later.
  await restingBox(page, forest);
  const at = await pointOn(page, forest, 0.005);
  await page.mouse.move(at.x, at.y);
  await expect(detail.locator('[alt="Forest"], [aria-label="Forest"]')).toBeVisible();
  await expect(face).toHaveCSS("opacity", "1");
  // Leave the cursor stationary past the second (first effective) dismiss poll.
  await page.waitForTimeout(700);
  await expect(detail).toBeVisible();
  await expect(face).toBeVisible();
  await expect(face).toHaveCSS("opacity", "1");
  expect(await card.evaluate((el, { x, y }) => el.contains(document.elementFromPoint(x, y)), at)).toBe(true);
  await page.mouse.dblclick(at.x, at.y);
  await expect(page.getByTestId("player-area-0").locator(`[data-object-id="${forest}"]`).first()).toBeVisible();
  await expect(page.locator("[data-hand-card]")).toHaveCount(HAND.length - 1);
});

test("short desktop: Alt replaces an open detail at full opacity in reduced motion", async ({ page }) => {
  await page.emulateMedia({ reducedMotion: "reduce" });
  await loadHand(page, 2);
  await page.setViewportSize({ width: 3440, height: 178 });
  const [, forest] = await shownHand(page);
  const card = page.locator(`[data-hand-card][data-object-id="${forest}"]`);
  const face = card.locator("[data-hand-card-face]");
  const preview = page.locator("[data-card-preview]");
  await expect.poll(() => card.evaluate((el) =>
    (el as HTMLElement).offsetWidth > (innerHeight - 16) * 488 / 680,
  )).toBe(true);
  await restingBox(page, forest);

  const at = await pointOn(page, forest, 0.005);
  await page.mouse.move(at.x, at.y);
  await expect(preview.locator('[alt="Forest"], [aria-label="Forest"]')).toBeVisible();
  await expect(face).toHaveCSS("opacity", "1");

  await page.keyboard.press("Alt");
  const panel = preview.filter({ hasText: "Engine Parse" });
  await expect(panel).toHaveCSS("opacity", "1");
  await expect(face).toBeVisible();
  await expect(face).toHaveCSS("opacity", "1");
});

for (const seats of [2, 4]) {
  for (const [name, width, height, hasTouch] of [
    ["desktop 1440", 1440, 900, false],
    ["desktop 4K", 3840, 2160, false],
    ["iPad landscape", 1024, 768, true],
  ] as const) {
    test.describe(`${seats} players, ${name}, drag`, () => {
      test.use({ viewport: { width, height }, hasTouch });

      test("a flick past the line plays the land, an unoffered card comes home, and a sideways drag reorders", async ({ page }) => {
        await loadHand(page, seats);
        const [spell, forest, , island] = await shownHand(page);
        const area = page.getByTestId("player-area-0");

        // No engine offer: the card is refused and returns to where it rested.
        const card = page.locator(`[data-hand-card][data-object-id="${spell}"]`);
        const rose = card.locator('[style*="232, 160, 168"]');
        const before = await restingBox(page, spell);
        const from = await pointOn(page, spell);
        await mouseDrag(page, from, { x: from.x, y: from.y - height * 0.45 });
        await expect(rose).toHaveCount(1);
        await page.mouse.move(width / 2, 8);
        await expect.poll(async () => {
          const box = (await card.boundingBox())!;
          return Math.hypot(box.x - before.x, box.y - before.y);
        }).toBeLessThan(3);
        // The faded rose edge leaves no inline shadow behind to override the card's own rings.
        await expect(rose).toHaveCount(0);
        await expect(page.locator("[data-hand-card]")).toHaveCount(HAND.length);

        // The flick plays the offered land.
        const land = await pointOn(page, forest);
        await mouseDrag(page, land, { x: land.x, y: land.y - height * 0.45 });
        await expect(area.locator(`[data-object-id="${forest}"]`).first()).toBeVisible();
        await expect(page.locator("[data-hand-card]")).toHaveCount(HAND.length - 1);

        // A drag that stays in the fan reorders and plays nothing. The fan
        // re-spreads after a play, so wait for it before aiming.
        await page.mouse.move(width / 2, 8);
        const order = await shownHand(page);
        await restingBox(page, order[0]);
        await restingBox(page, island);
        const left = await pointOn(page, order[0]);
        const right = await pointOn(page, island);
        await mouseDrag(page, left, { x: right.x + 20, y: left.y });
        await expect.poll(async () => (await shownHand(page))[0]).not.toBe(order[0]);
        await expect(page.locator("[data-hand-card]")).toHaveCount(HAND.length - 1);
      });

      test("a double-click plays the same land the flick would", async ({ page }) => {
        await loadHand(page, seats);
        const [, forest] = await shownHand(page);
        const land = await pointOn(page, forest);
        await page.mouse.dblclick(land.x, land.y);
        await expect(page.getByTestId("player-area-0").locator(`[data-object-id="${forest}"]`).first()).toBeVisible();
        await expect(page.locator("[data-hand-card]")).toHaveCount(HAND.length - 1);
      });
    });
  }
}

/** Record each hand face relative to the hand, during clock steps and after resuming. */
async function recordHandPaths(page: Page) {
  const recorder = await page.evaluateHandle(() => {
    const handPaths: Record<string, { x: number; y: number }[]> = {};
    const handPreviews: boolean[] = [];
    Object.assign(window, { handPaths, handPreviews });
    const read = () => {
      handPreviews.push(document.querySelector("[data-card-preview]") !== null);
      const hand = document.querySelector("[data-player-hand]")!.getBoundingClientRect();
      document.querySelectorAll("[data-hand-card]").forEach((card) => {
        const face = card.querySelector("[data-hand-card-face]")!.getBoundingClientRect();
        (handPaths[card.getAttribute("data-object-id")!] ??= []).push({ x: face.left + face.width / 2 - hand.left, y: face.top + face.height / 2 });
      });
    };
    let frame: number;
    const sample = () => {
      read();
      frame = requestAnimationFrame(sample);
    };
    return {
      read,
      start: () => { frame = requestAnimationFrame(sample); },
      stop: () => cancelAnimationFrame(frame),
    };
  });
  return {
    step: async () => {
      await page.clock.runFor(16);
      await recorder.evaluate(({ read }) => read());
    },
    start: () => recorder.evaluate(({ start }) => start()),
    stop: async () => {
      await recorder.evaluate(({ stop }) => stop());
      await recorder.dispose();
    },
  };
}

/** Per card: `extra`, how far it went sideways beyond the straight way from its first recorded place to its last,
 *  and `off`, how far above or below both places it got. */
const detours = (page: Page) => page.evaluate(() => {
  const { handPaths } = window as unknown as { handPaths: Record<string, { x: number; y: number }[]> };
  return Object.fromEntries(Object.entries(handPaths).map(([id, path]) => {
    const last = path[path.length - 1];
    const walked = path.slice(1).reduce((sum, { x }, i) => sum + Math.abs(x - path[i].x), 0);
    const ys = path.map(({ y }) => y);
    return [id, {
      extra: walked - Math.abs(last.x - path[0].x),
      off: Math.max(Math.min(path[0].y, last.y) - Math.min(...ys), Math.max(...ys) - Math.max(path[0].y, last.y)),
    }];
  }));
});

/** Observe just this drop, pairing the worker's result with the exact request on that worker. */
async function watchReorder(page: Page) {
  const reply = await page.evaluateHandle(() => {
    const seen: { order: number[]; status: string; published: number[] | null } = {
      order: [], status: "not sent", published: null,
    };
    // The production bundle exposes no store global. Observe Zustand's merge of an
    // accepted engine pair, not the worker snapshot or PlayerHand's optimistic state.
    type Position = { installation: string; position: string };
    let applied: Position | undefined;
    const assign = Object.assign;
    Object.assign = new Proxy(assign, {
      apply(target, receiver, args) {
        const state = Reflect.apply(target, receiver, args);
        if (applied && state?.commitEngineSnapshot && state.engineCommitEpoch > args[1]?.engineCommitEpoch
          && state.localPosition?.installation === applied.installation && state.localPosition.position === applied.position) {
          seen.published = state.gameState.players[0].hand;
          Object.assign = assign;
        }
        return state;
      },
    });
    const send = Worker.prototype.postMessage;
    Worker.prototype.postMessage = new Proxy(send, {
      apply(target, worker: Worker, args) {
        const message: { id: number; type: string; request?: {
          command?: { kind: string; action?: { type: string; data: { order: number[] } } };
        } } | null = args[0];
        const command = message?.request?.command;
        if (message?.type === "mutateLocal" && command?.kind === "action" && command.action?.type === "ReorderHand") {
          Worker.prototype.postMessage = send;
          seen.order = command.action.data.order;
          seen.status = "pending";
          const receive = ({ data }: MessageEvent<{
            id: number; type: string; data?: { kind: string; outcome: { status: string }; after?: Position };
          }>) => {
            if (data?.id !== message.id || (data.type !== "result" && data.type !== "error")) return;
            worker.removeEventListener("message", receive, true);
            seen.status = data.data?.kind === "completed" ? data.data.outcome.status : data.type;
            if (seen.status === "applied") applied = data.data?.after;
          };
          // Capture before the worker client's onmessage can resume the publishing dispatch.
          worker.addEventListener("message", receive, true);
        }
        return Reflect.apply(target, worker, args);
      },
    });
    return seen;
  });
  return async (order: number[]) => {
    await expect.poll(() => reply.jsonValue(), { timeout: 15_000 }).toEqual({ order, status: "applied", published: order });
    await reply.dispose();
  };
}

/** A stationary pointer alone doesn't mean the springs on the faces have stopped. */
async function steadyFaces(page: Page, count: number) {
  return page.evaluate(async (count) => {
    let last = "";
    let still = 0;
    const deadline = performance.now() + 5000;
    while (performance.now() < deadline) {
      await new Promise(requestAnimationFrame);
      const boxes = Array.from(document.querySelectorAll("[data-hand-card] [data-hand-card-face]"), (face) => {
        const { x, y, width, height } = face.getBoundingClientRect();
        return { x, y, width, height };
      });
      const next = JSON.stringify(boxes);
      still = boxes.length === count && next === last ? still + 1 : 0;
      if (still >= 3) return boxes;
      last = next;
    }
    throw new Error("hand faces still moving");
  }, count);
}

/** Watch the shared centre offset at its source, while this drag uses the real clock. */
async function recordCentreShift(page: Page) {
  const watch = await page.evaluateHandle(() => {
    const root = document.documentElement;
    const read = (style: CSSStyleDeclaration) => Number.parseFloat(style.getPropertyValue("--band-centre-shift")) || 0;
    const range = { min: read(root.style), max: read(root.style) };
    const previous = document.createElement("div").style;
    const observer = new MutationObserver((records) => {
      // One delivery can cover a shift and its reversal.
      for (const record of records) {
        previous.cssText = record.oldValue ?? "";
        const shift = read(previous);
        range.min = Math.min(range.min, shift);
        range.max = Math.max(range.max, shift);
      }
      const current = read(root.style);
      range.min = Math.min(range.min, current);
      range.max = Math.max(range.max, current);
    });
    observer.observe(root, { attributes: true, attributeFilter: ["style"], attributeOldValue: true });
    return { range, observer };
  });
  return async () => {
    try {
      return await watch.evaluate(({ range, observer }) => {
        observer.disconnect();
        return range.max - range.min;
      });
    } finally {
      await watch.dispose();
    }
  };
}

/** Whether the large preview showed while the card was still on its way. */
const previewedOnItsWay = (page: Page, id: number) => page.evaluate((id) => {
  const { handPaths, handPreviews } = window as unknown as { handPaths: Record<string, { x: number; y: number }[]>; handPreviews: boolean[] };
  const path = handPaths[id];
  const last = path[path.length - 1];
  return path.some(({ x, y }, i) => handPreviews[i] && Math.hypot(x - last.x, y - last.y) > 3);
}, id);

for (const [name, width, height, hasTouch] of [
  ["desktop", 1920, 1080, false], ["small window", 1100, 700, false], ["low window", 1200, 480, false], ["iPad landscape, finger", 1024, 768, true],
  ["large iPad, finger", 1366, 1024, true],
] as const) {
  test.describe(`${name}, reorder path`, () => {
    test.use({ viewport: { width, height }, hasTouch });

    /** Down, across and up, by mouse or by finger. */
    async function pointerOf(page: Page) {
      const cdp = hasTouch ? await page.context().newCDPSession(page) : null;
      const send = (type: string, x?: number, y?: number) =>
        cdp!.send("Input.dispatchTouchEvent", { type: type as "touchStart", touchPoints: x === undefined ? [] : [{ x, y: y! }] });
      let at = { x: 0, y: 0 };
      return {
        down: async (x: number, y: number) => {
          at = { x, y };
          if (cdp) await send("touchStart", x, y);
          else { await page.mouse.move(x, y); await page.mouse.down(); }
        },
        to: async (x: number, y: number) => {
          for (let i = 1; i <= 12; i++) {
            const [px, py] = [at.x + (x - at.x) * i / 12, at.y + (y - at.y) * i / 12];
            if (cdp) await send("touchMove", px, py);
            else await page.mouse.move(px, py);
          }
          at = { x, y };
        },
        up: () => (cdp ? send("touchEnd") : page.mouse.up()),
      };
    }

    /** Where every card of the hand rests. */
    async function restingHand(page: Page) {
      const order = await shownHand(page);
      for (const id of order) await restingBox(page, id);
      const boxes = await steadyFaces(page, order.length);
      expect(await shownHand(page)).toEqual(order);
      return boxes.map((box, i) => ({ ...box, id: order[i] }));
    }

    test("a dropped card goes straight to its new slot, and the others make way without turning round", async ({ page }) => {
      // The drop is stepped in frames of one length: how far a card leaves its path depends on how its turning
      // and its way across fall on the frames, and a busy machine's frames took it past the bound once.
      await page.clock.install();
      await loadHand(page, 2);
      const order = await shownHand(page);
      const [first, second, third, fourth, last] = order;
      const cardWidth = (await restingBox(page, first)).width;
      const from = await pointOn(page, first);
      const to = await pointOn(page, last);
      const pointer = await pointerOf(page);
      if (!hasTouch) {
        // Picked up from its preview, which must not come back at the drop.
        await page.mouse.move(from.x, from.y);
        await expect(page.locator("[data-card-preview]")).toBeVisible();
      }
      await pointer.down(from.x, from.y);
      await pointer.to(to.x + 5, from.y);
      const gap = await steadyFaces(page, order.length);
      // The insertion gap opens between the fourth and last painted faces, not their outer slots.
      expect(gap[4].x - gap[3].x - gap[3].width).toBeGreaterThan(cardWidth / 4);
      const applied = await watchReorder(page);
      await page.clock.pauseAt(await page.evaluate(() => Date.now() + 10_000));
      // A real clock moves on within a frame; on a frozen one Motion can leave a card's transform cleared.
      await page.evaluate(() => {
        const now = performance.now.bind(performance);
        let seen = -1;
        let calls = 0;
        performance.now = () => {
          const time = now();
          if (time !== seen) { seen = time; calls = 0; }
          return time + Math.min(++calls * 0.001, 8);
        };
      });
      const recorder = await recordHandPaths(page);
      const frames = async (count: number) => { for (let i = 0; i < count; i++) await recorder.step(); };
      // A few frames of the hand as it stands before the drop.
      await frames(3);
      await pointer.up();
      const expected = [second, third, fourth, first, last];
      const orderDeadline = Date.now() + 15_000;
      let current = await shownHand(page);
      while (current.join() !== expected.join() && Date.now() < orderDeadline) {
        await frames(1);
        current = await shownHand(page);
      }
      expect(current, "the reordered hand appeared").toEqual(expected);
      // Outlasts every movement: a card that turns round late has to be on the record too.
      await frames(90);
      await recorder.start();
      await page.clock.resume();
      await applied(expected);
      const faces = await restingHand(page);
      expect(await shownHand(page)).toEqual(expected);
      const centres = faces.map(({ x, width }) => x + width / 2);
      for (let i = 1; i < centres.length; i++) {
        expect(centres[i], `face ${faces[i].id} right of ${faces[i - 1].id}`).toBeGreaterThan(centres[i - 1]);
      }

      const extra = await detours(page);
      // Sent home to its old slot first, the card walks the length of the hand twice.
      for (const id of order) expect(extra[id].extra, id === first ? "the dropped card" : `card ${id}`).toBeLessThan(cardWidth / 4);
      // The arc and the turning take up to 1.4% of a card's width. A shift applied along a card's own tilt takes over 3.5%.
      for (const id of [second, third, fourth, last]) expect(extra[id].off, `card ${id} hopped`).toBeLessThan(cardWidth / 40);
      expect(await previewedOnItsWay(page, first), "the large preview flashed over the table").toBe(false);
      await recorder.stop();

      if (name !== "desktop") return;
      await test.step("a card on the board hovered before the dropped one has landed still shows its preview", async () => {
        // The spells in this hand are not offered, the forest is.
        const forest = second;
        const land = await pointOn(page, forest);
        await page.mouse.dblclick(land.x, land.y);
        const onBoard = page.getByTestId("player-area-0").locator(`[data-object-id="${forest}"]`).first();
        await expect(onBoard).toBeVisible();
        await expect(page.locator("[data-hand-card]")).toHaveCount(HAND.length - 1);
        await page.mouse.move(width / 2, 8);
        let before = "";
        await expect.poll(async () => {
          const box = JSON.stringify(await onBoard.boundingBox());
          const still = box === before;
          before = box;
          return still;
        }, { intervals: [250] }).toBe(true);
        await restingBox(page, third);
        const board = (await onBoard.boundingBox())!;
        const grab = await pointOn(page, third);
        const place = await pointOn(page, (await shownHand(page)).at(-1)!);
        await page.mouse.move(grab.x, grab.y);
        await page.mouse.down();
        await page.mouse.move(place.x + 5, grab.y, { steps: 12 });
        const atHover = await page.evaluateHandle(({ forest, third }) => {
          const seen = { faceX: null as number | null };
          document.addEventListener("pointerover", (event) => {
            if (seen.faceX !== null || !(event.target as Element).closest(`[data-object-id="${forest}"]`)) return;
            seen.faceX = document.querySelector(`[data-hand-card][data-object-id="${third}"] [data-hand-card-face]`)!.getBoundingClientRect().left;
          }, true);
          return seen;
        }, { forest, third });
        // Both at once: the pointer is over the land while the card still flies.
        await Promise.all([page.mouse.up(), page.mouse.move(board.x + board.width / 2, board.y + board.height / 2)]);
        await expect(page.locator("[data-card-preview]").locator('[alt="Forest"], [aria-label="Forest"]')).toBeVisible();
        await restingBox(page, third);
        const rest = (await page.locator(`[data-hand-card][data-object-id="${third}"] [data-hand-card-face]`).boundingBox())!.x;
        const { faceX } = await atHover.jsonValue();
        expect(faceX, "the pointer reached the land").not.toBeNull();
        expect(Math.abs(faceX! - rest), "the card was still on its way then").toBeGreaterThan(3);
      });
    });

    // With seven cards in the small window the hand is wider than the bar.
    for (const count of name === "small window" ? [5, 7] : [5]) test(`${count} cards: the hand and the bar stay where they are when a card is dropped at either end`, async ({ page }) => {
      await loadHand(page, 2, Array.from({ length: count }, (_, i) => HAND[i % HAND.length]));
      const order = await shownHand(page);
      const pointer = await pointerOf(page);
      const drop = async (id: number, on: number, past: number, expected: number[]) => {
        const from = await pointOn(page, id);
        const to = await pointOn(page, on);
        await pointer.down(from.x, from.y);
        await pointer.to(to.x + past, from.y);
        await steadyFaces(page, count);
        const centreMoved = await recordCentreShift(page);
        const applied = await watchReorder(page);
        await pointer.up();
        await applied(expected);
        await expect.poll(() => shownHand(page)).toEqual(expected);
        await steadyFaces(page, count);
        // Keep recording through useBandCentring's 600 ms remeasure after the accepted hand settles.
        await page.waitForTimeout(1000);
        await steadyFaces(page, count);
        expect(await shownHand(page)).toEqual(expected);
        return centreMoved();
      };
      const [first, second] = order;
      const last = order[count - 1];
      const right = await drop(first, last, 5, [...order.slice(1, -1), first, last]);
      await restingHand(page);
      const left = await drop(first, second, -5, order);
      expect({ right, left }).toEqual({ right: 0, left: 0 });
    });

    test("a dropped card caught on its way still ends in a slot, and so does every other card", async ({ page }) => {
      await loadHand(page, 2);
      const order = await shownHand(page);
      const before = await restingHand(page);
      const from = await pointOn(page, order[0]);
      // Just past the middle of the fourth card, whose place it takes: the pointer is on it in flight and at rest.
      const fourth = await restingBox(page, order[3]);
      const x = fourth.x + fourth.width / 2 + 2;
      const pointer = await pointerOf(page);
      await pointer.down(from.x, from.y);
      await pointer.to(x, from.y);
      await pointer.up();
      const under = await page.evaluate(([x, y]) => document.elementFromPoint(x, y)?.closest("[data-hand-card]")?.getAttribute("data-object-id"), [x, from.y]);
      expect(under, "the dropped card is under the pointer").toBe(String(order[0]));
      await pointer.down(x, from.y);
      await pointer.to(from.x - 20, from.y);
      await pointer.up();
      if (!hasTouch) await page.mouse.move(width / 2, 8);
      // Outlasts every movement: a card that leaves its slot again would be seen.
      await page.waitForTimeout(1000);

      // The engine's answer to the first drop ends a drag that is under way, so either order can stand.
      expect([order, [order[1], order[2], order[3], order[0], order[4]]]).toContainEqual(await shownHand(page));
      const after = await restingHand(page);
      for (const [i, box] of after.entries()) {
        expect(Math.hypot(box.x - before[i].x, box.y - before[i].y), `the card in slot ${i} rests there`).toBeLessThan(2);
      }
    });
  });
}

/** Stop the installed clock, to step it from here on. */
async function stopClock(page: Page) {
  await page.clock.pauseAt(await page.evaluate(() => Date.now()) + 1_000);
  // A real clock moves on within a frame. Motion drops a render asked for twice at one timestamp, so on a
  // frozen clock it leaves the transform it cleared for measuring at "none".
  await page.evaluate(() => {
    const now = performance.now.bind(performance);
    let last = -1;
    let calls = 0;
    performance.now = () => {
      const time = now();
      if (time !== last) { last = time; calls = 0; }
      return time + Math.min(++calls * 0.001, 8);
    };
  });
}

interface GapFrame { fading: boolean; places: string; own: { x: number; y: number; width: number; opacity: number } }

/** Plays the Forest at `index` by a flick. Per frame: where the other cards' slots are, counted from the hand's middle, and
 *  where the played card's slot is while it is still shown. */
async function playForest(page: Page, index: number, height: number): Promise<GapFrame[]> {
  const forest = (await shownHand(page))[index];
  await restingBox(page, forest);
  const from = await pointOn(page, forest);
  await page.evaluate((forest) => {
    const seen: GapFrame[] = [];
    (window as unknown as { handGap: GapFrame[] }).handGap = seen;
    const hand = document.querySelector<HTMLElement>("[data-player-hand]")!;
    const place = (from: Element) => {
      const sum = { left: 0, top: 0 };
      for (let node: Element | null = from; node instanceof HTMLElement; node = node.offsetParent) {
        sum.left += node.offsetLeft;
        sum.top += node.offsetTop;
      }
      return sum;
    };
    const frame = () => {
      const middle = place(hand).left + hand.offsetWidth / 2;
      const others: number[] = [];
      let own = seen.at(-1)?.own ?? { x: 0, y: 0, width: 0, opacity: 1 };
      let fading = false;
      document.querySelectorAll<HTMLElement>("[data-hand-card]").forEach((card) => {
        if (card.dataset.objectId !== String(forest)) {
          others.push(Math.round(place(card).left - middle));
          return;
        }
        fading = true;
        const { left, top } = place(card);
        own = { x: left - middle, y: top + card.offsetHeight, width: card.offsetWidth, opacity: Number(getComputedStyle(card).opacity) };
      });
      seen.push({ fading, places: others.join(), own });
      requestAnimationFrame(frame);
    };
    frame();
  }, forest);
  await mouseDrag(page, from, { x: from.x, y: from.y - height * 0.45 });
  await expect(page.locator(`[data-hand-card][data-object-id="${forest}"]`)).toHaveCount(0);
  // Long enough to see a place that changes once the card is gone.
  await page.waitForTimeout(500);
  return page.evaluate(() => (window as unknown as { handGap: GapFrame[] }).handGap);
}

for (const [name, width, height] of [["desktop", 1920, 1080], ["small window", 1100, 700], ["low window, wide fan", 1200, 480]] as const) {
  test.describe(`${name}, a played card's gap`, () => {
    test.use({ viewport: { width, height } });

    for (const hand of [HAND, ["forest"]]) {
      test(`${hand.length} in hand: the others get their new places while the played card still fades where it was`, async ({ page }) => {
        await loadHand(page, 2, hand);
        const seen = await playForest(page, hand.indexOf("forest"), height);
        const last = seen.findLastIndex(({ fading }) => fading);
        expect(seen[last].own.opacity, "the played card was seen fading").toBeLessThan(0.9);
        if (hand.length > 1) expect(seen[last].places, "the hand got new places").not.toBe(seen[0].places);
        const starts = seen.findIndex(({ own }) => own.opacity < 1);
        expect(new Set(seen.slice(starts, last + 1).map(({ places }) => places)).size, "all have their places when its fade starts").toBe(1);
        expect(new Set(seen.slice(last).map(({ places }) => places)).size, "no place changes once the played card is gone").toBe(1);
        for (const { own } of seen) {
          expect(Math.abs(own.x - seen[0].own.x), "the played slot kept its horizontal offset from the hand centre").toBeLessThanOrEqual(1);
          expect(Math.abs(own.y - seen[0].own.y), "the played slot kept its bottom position").toBeLessThanOrEqual(1);
          expect(Math.abs(own.width - seen[0].own.width), "the played slot kept its layout width").toBeLessThanOrEqual(1);
        }
      });
    }
  });
}

for (const [name, width, height] of [["desktop", 1920, 1080], ["small window", 1100, 700], ["low window, wide fan", 1200, 480]] as const) {
  test.describe(`${name}, a played card's fade`, () => {
    test.use({ viewport: { width, height } });

    test("the others' painted cards slide while the played card fades", async ({ page }) => {
      // Stepped frame by frame: how far a card has got is read off the clock, not off a machine's speed.
      await page.clock.install();
      await loadHand(page, 2);
      const [, forest] = await shownHand(page);
      await restingBox(page, forest);
      const from = await pointOn(page, forest);
      /** Where the other cards are painted, from the hand's middle: its edges move when a card leaves. */
      const painted = () => page.evaluate((forest) => {
        const hand = document.querySelector("[data-player-hand]")!.getBoundingClientRect();
        return Array.from(document.querySelectorAll("[data-hand-card]:not([data-object-id='" + forest + "']) [data-hand-card-face]"), (face) => {
          const box = face.getBoundingClientRect();
          return box.left + box.width / 2 - (hand.left + hand.width / 2);
        });
      }, forest);
      const before = await painted();
      await stopClock(page);
      await page.mouse.move(from.x, from.y);
      await page.mouse.down();
      for (const part of [0.5, 1]) {
        await page.mouse.move(from.x, from.y - height * 0.45 * part);
        await page.clock.runFor(16);
      }
      await page.mouse.up();
      // The engine answers in real time; the fade starts with its answer.
      await expect.poll(async () => {
        await page.clock.runFor(16);
        return page.locator(`[inert] [data-hand-card][data-object-id="${forest}"]`).count();
      }, { intervals: [50] }).toBe(1);
      const start = await painted();
      await page.clock.runFor(250);
      const later = await painted();
      await page.clock.runFor(1_000);
      const end = await painted();

      const travels = before.map((x, i) => end[i] - x);
      expect(Math.max(...travels.map(Math.abs)), "a painted card moved").toBeGreaterThan(5);
      travels.forEach((travel, i) => {
        if (Math.abs(travel) <= 5) return;
        expect((start[i] - before[i]) / travel, "a painted card starts from its old place").toBeLessThan(0.5);
        expect((later[i] - before[i]) / travel, "a painted card is well on its way 250 ms into the fade").toBeGreaterThan(0.5);
      });
    });
  });
}

test.describe("desktop, a drop while a played card still fades", () => {
  test.use({ viewport: { width: 1920, height: 1080 } });

  test("the new order stands, and the leaving card is not measured", async ({ page }) => {
    // Stepped frame by frame: a fade is shorter than a slow machine's drag.
    await page.clock.install();
    await loadHand(page, 2);
    const order = await shownHand(page);
    const [first, forest, third, fourth, fifth] = order;
    const land = await pointOn(page, forest);
    await page.clock.pauseAt(await page.evaluate(() => Date.now()) + 1_000);
    // A drag starts and moves only in a frame, which the paused clock does not give by itself.
    await page.mouse.move(land.x, land.y);
    await page.mouse.down();
    for (const part of [0.5, 1]) {
      await page.mouse.move(land.x, land.y - 1080 * 0.45 * part);
      await page.clock.runFor(16);
    }
    await page.mouse.up();
    const leaving = `[inert] [data-hand-card][data-object-id="${forest}"]`;
    // The engine answers in real time; the fade starts with its answer, on the stepped clock.
    await expect.poll(async () => {
      await page.clock.runFor(16);
      return page.locator(leaving).count();
    }, { intervals: [50] }).toBe(1);
    // Take the points right before pressing, once the cards have their places across: the same in two frames.
    // Their height settles later than the played card's exit ends.
    let places = "";
    await expect.poll(async () => {
      await page.clock.runFor(16);
      const last = places;
      places = await page.locator("[data-hand-card]:not([inert] *)").evaluateAll((cards) => cards.map((card) => Math.round(card.getBoundingClientRect().left)).join());
      return places === last;
    }, { intervals: [16] }).toBe(true);
    const grab = await pointOn(page, fifth);
    // Between two cards in the middle of the row: there the leaving card, to the left of the point,
    // would move the slot by one if the drop counted it.
    const centre = async (id: number) => {
      const box = (await page.locator(`[data-hand-card][data-object-id="${id}"]`).boundingBox())!;
      return box.x + box.width / 2;
    };
    const target = (await centre(third) + await centre(fourth)) / 2;
    expect(await centre(forest), "the leaving card is left of the drop point").toBeLessThan(target);
    await page.evaluate((selector) => {
      const card = document.querySelector<HTMLElement>(selector)!;
      const offsetLeft = Object.getOwnPropertyDescriptor(HTMLElement.prototype, "offsetLeft")!.get!;
      const seen = { measured: 0 };
      Object.assign(window, { leavingCard: seen });
      Object.defineProperty(card, "offsetLeft", { configurable: true, get() { seen.measured++; return offsetLeft.call(card); } });
    }, leaving);
    await page.mouse.move(grab.x, grab.y);
    await page.mouse.down();
    for (const part of [0.5, 1]) {
      await page.mouse.move(grab.x + (target - grab.x) * part, grab.y);
      await page.clock.runFor(16);
    }
    await expect(page.locator(`[data-hand-carried] [data-hand-card][data-object-id="${fifth}"]`), "a drag of the other card began").toHaveCount(1);
    await expect(page.locator(leaving), "the played card still fades when the other is dropped").toHaveCount(1);
    await page.mouse.up();
    await page.clock.resume();
    await expect.poll(() => shownHand(page)).toEqual([first, third, fifth, fourth]);
    expect(await page.evaluate(() => (window as unknown as { leavingCard: { measured: number } }).leavingCard.measured)).toBe(0);
  });
});

/** Keep the first new order of the hand from the engine until `releaseReorder` is called. */
async function holdFirstReorder(page: Page) {
  await page.addInitScript(() => {
    const send = Worker.prototype.postMessage as (...args: unknown[]) => void;
    let seen = false;
    const held: (() => void)[] = [];
    Object.assign(window, { heldReorders: held, releaseReorder: () => held.forEach((post) => post()) });
    Worker.prototype.postMessage = function (this: Worker, ...args: unknown[]) {
      const message = args[0] as { type?: string; request?: { command?: { kind?: string; action?: { type?: string } } } } | null;
      const command = message?.type === "mutateLocal" ? message.request?.command : undefined;
      if (!seen && command?.kind === "action" && command.action?.type === "ReorderHand") {
        seen = true;
        held.push(() => send.apply(this, args));
        return;
      }
      send.apply(this, args);
    } as typeof Worker.prototype.postMessage;
  });
}

test.describe("desktop, a second drop during the first flight", () => {
  test.use({ viewport: { width: 1366, height: 1024 } });

  test("a card still on its way goes straight to the slot a second drop gives it", async ({ page }) => {
    // Stepped frame by frame, so that a slow machine still makes the second drop in time.
    await page.clock.install();
    await holdFirstReorder(page);
    // A full hand: its slots lie closer together than the first card still has to fly.
    await loadHand(page, 2, Array.from({ length: 24 }, (_, i) => HAND[i % HAND.length]));
    const order = await shownHand(page);
    const [first, second, third] = order;
    const [other, flying] = order.slice(-2);
    const between = order.slice(3, -2);
    const cardWidth = (await restingBox(page, flying)).width;
    /** The middle of a card's face, across the hand. */
    const faceX = (id: number) => page.evaluate((id) => {
      const face = document.querySelector(`[data-hand-card][data-object-id="${id}"] [data-hand-card-face]`)!.getBoundingClientRect();
      return face.left + face.width / 2 - document.querySelector("[data-player-hand]")!.getBoundingClientRect().left;
    }, id);
    /** The middle a drop is measured against: the card's slot, not the face that makes way. */
    const centre = async (id: number) => {
      const box = (await page.locator(`[data-hand-card][data-object-id="${id}"]`).boundingBox())!;
      return box.x + box.width / 2;
    };
    await restingBox(page, third);
    const thirdSlot = await faceX(third);

    // Held at its left edge just short of the middle of the second card, it has a long way left to go.
    const from = await pointOn(page, flying);
    await page.mouse.move(from.x, from.y);
    await page.mouse.down();
    await page.mouse.move(await centre(second) - 5, from.y, { steps: 12 });
    await page.waitForTimeout(500);
    await stopClock(page);

    /** Let go, and step to the frame that shows the new order. The card's place one frame before it. */
    const drop = async (expected: number[]) => {
      await page.mouse.up();
      let before = await faceX(flying);
      for (let i = 0; i < 10 && (await shownHand(page)).join() !== expected.join(); i++) {
        before = await faceX(flying);
        await page.clock.runFor(16);
      }
      expect(await shownHand(page)).toEqual(expected);
      return before;
    };
    await drop([first, flying, second, third, ...between, other]);
    const grab = await pointOn(page, other);
    // Just short of the middle of the first card, so in front of it.
    const target = await centre(first) - 5;
    await page.mouse.move(grab.x, grab.y);
    await page.mouse.down();
    for (const part of [0.5, 1]) {
      await page.mouse.move(grab.x + (target - grab.x) * part, grab.y);
      await page.clock.runFor(16);
    }
    const latest = [other, first, flying, second, third, ...between];
    const before = await drop(latest);

    const path = [await faceX(flying)];
    expect(Math.abs(path[0] - before), "it starts from where it is painted").toBeLessThan(cardWidth / 8);
    for (let i = 0; i < 90; i++) {
      await page.clock.runFor(16);
      path.push(await faceX(flying));
    }
    const walked = path.slice(1).reduce((sum, x, i) => sum + Math.abs(x - path[i]), 0);
    // Two movements at once carried the card 3 px past its slot and back: 7.2 px of walking to no end. One
    // spring passes its slot by a fraction of a pixel.
    expect(walked - Math.abs(path[path.length - 1] - path[0]), "it turned round on its way").toBeLessThan(2);
    expect(Math.abs(path[path.length - 1] - thirdSlot), "it rests in its latest slot").toBeLessThan(2);

    // All of it before the engine answered the first drop. That answer changes nothing on screen.
    expect(await page.evaluate(() => (window as unknown as { heldReorders: unknown[] }).heldReorders.length)).toBe(1);
    await page.clock.resume();
    await page.evaluate(() => (window as unknown as { releaseReorder: () => void }).releaseReorder());
    await page.waitForTimeout(1000);
    expect(await shownHand(page)).toEqual(latest);
  });
});

for (const seats of [2, 4]) {
  test.describe(`${seats} players, iPad portrait, touch hold`, () => {
    test.use({ viewport: { width: 768, height: 1024 }, hasTouch: true });

    test("holding a card and lifting it past the hand plays an offered land and refuses the rest", async ({ page }) => {
      await loadHand(page, seats);
      const [spell, forest] = await shownHand(page);
      const cdp = await page.context().newCDPSession(page);
      // Below 1024px the fan cards take no pointer events: the hand itself is
      // the touch surface and picks the card under the finger.
      const handPointFor = async (id: number) => {
        await restingBox(page, id);
        const at = () => page.evaluate((objectId) => {
          const r = document.querySelector(`[data-hand-card][data-object-id="${objectId}"]`)!.getBoundingClientRect();
          const x = r.left + r.width / 2;
          for (let y = r.top + 4; y < Math.min(r.bottom, innerHeight - 1); y += 4) {
            if (document.elementFromPoint(x, y)?.closest("[data-player-hand]")) return { x, y };
          }
          return null;
        }, id);
        await expect.poll(at).not.toBeNull();
        return (await at())!;
      };
      const holdAndLift = async (id: number) => {
        const from = await handPointFor(id);
        await cdp.send("Input.dispatchTouchEvent", { type: "touchStart", touchPoints: [{ x: from.x, y: from.y }] });
        await expect(page.locator("[data-card-preview]")).toBeVisible();
        for (let step = 1; step <= 10; step++) {
          await cdp.send("Input.dispatchTouchEvent", { type: "touchMove", touchPoints: [{ x: from.x, y: from.y - step * 40 }] });
        }
        await cdp.send("Input.dispatchTouchEvent", { type: "touchEnd", touchPoints: [] });
      };

      await holdAndLift(spell);
      await expect(page.locator('[data-mobile-held-card-state="refused"]')).toBeVisible();
      await expect(page.locator("[data-mobile-held-card]")).toHaveCount(0);
      await expect(page.locator("[data-hand-card]")).toHaveCount(HAND.length);

      await holdAndLift(forest);
      await expect(page.locator("[data-hand-card]")).toHaveCount(HAND.length - 1);
      await expect(page.getByTestId("player-area-0").locator(`[data-object-id="${forest}"]`).first()).toBeVisible();
    });
  });
}

test("desktop: the chooser a flicked card opens takes pointer hits while the card settles", async ({ page }) => {
  await page.setViewportSize({ width: 1440, height: 900 });
  await loadHand(page, 2, ["island", "street wraith", "island"]);
  const [, wraith] = await shownHand(page);
  await restingBox(page, wraith);
  const from = await pointOn(page, wraith);
  await page.mouse.move(from.x, from.y);
  await page.mouse.down();
  await page.mouse.move(from.x, from.y - 420, { steps: 12 });
  // Held or settling, the board is not raised: DialogHost and the game log stay above it.
  await expect(page.locator("[data-game-board-column]")).toHaveCSS("z-index", "auto");

  const hits = await page.evaluateHandle(() => {
    const seen = { sampledWhileCarried: false, blocked: false };
    document.addEventListener("pointerup", () => {
      const deadline = performance.now() + 2000;
      const sample = () => {
        if (performance.now() > deadline) return;
        const buttons = document.querySelectorAll("[role=dialog] button");
        if (buttons.length > 0 && document.querySelector("[data-card-carried]")) {
          seen.sampledWhileCarried = true;
          // Every control of the chooser owns the hit at its own centre.
          for (const button of Array.from(buttons)) {
            const r = button.getBoundingClientRect();
            const hit = document.elementFromPoint(r.left + r.width / 2, r.top + r.height / 2);
            if (!button.contains(hit)) seen.blocked = true;
          }
        }
        requestAnimationFrame(sample);
      };
      requestAnimationFrame(sample);
    }, { capture: true, once: true });
    return seen;
  });

  await page.mouse.up();
  await expect(page.getByRole("dialog")).toBeVisible();
  await expect(page.locator("[data-card-carried]")).toHaveCount(0);
  expect(await hits.jsonValue()).toEqual({ sampledWhileCarried: true, blocked: false });
});

test.describe("short landscape with the game log stacked under the board", () => {
  // A large hand on a short screen overhangs the board's lower edge, where the log begins.
  test.use({ viewport: { width: 1000, height: 500 }, hasTouch: true });

  test("the log stays above the board while a touched card returns", async ({ page }) => {
    await loadHand(page, 2, Array<string>(12).fill("counterspell"));
    await page.getByRole("button", { name: "Game menu", exact: true }).click();
    await page.getByRole("button", { name: "Open Game Log", exact: true }).click();
    await expect(page.getByRole("region", { name: "Game log panel", exact: true })).toBeVisible();
    // Counterspell has no offer here, so lifting it past the hand sends it home.
    const spell = (await shownHand(page))[5];
    await restingBox(page, spell);
    const at = () => page.evaluate((objectId) => {
      const r = document.querySelector(`[data-hand-card][data-object-id="${objectId}"]`)!.getBoundingClientRect();
      const x = r.left + r.width / 2;
      for (let y = r.top + 4; y < Math.min(r.bottom, innerHeight - 1); y += 4) {
        if (document.elementFromPoint(x, y)?.closest("[data-player-hand]")) return { x, y };
      }
      return null;
    }, spell);
    await expect.poll(at).not.toBeNull();
    const from = (await at())!;

    const seen = await page.evaluateHandle(() => {
      const result = { overhanging: 0, stolen: 0, seen: 0, painted: 0 };
      document.addEventListener("touchend", () => {
        const sample = () => {
          if (document.querySelector("[data-card-carried]")) {
            // Where a resting card's bounds pass the board's lower edge, the board clips
            // its face there and the log owns the hit. The held card is a page-level
            // layer above the log by design, so it is not among these.
            const panel = document.querySelector<HTMLElement>('[role="region"][aria-label="Game log panel"]')!;
            const top = panel.getBoundingClientRect().top;
            for (const face of Array.from(document.querySelectorAll<HTMLElement>("[data-hand-card]:not([data-hand-held-source]) [data-card-carry]"))) {
              const box = face.getBoundingClientRect();
              if (box.width === 0 || box.bottom <= top + 8) continue;
              result.overhanging++;
              const x = box.x + box.width / 2;
              if (!panel.contains(document.elementFromPoint(x, top + 6))) result.stolen++;
              // Every layer under the point, so a face painted beneath the log still counts.
              const under = (y: number) => document.elementsFromPoint(x, y).some((el) => face.contains(el));
              if (under(top - 6)) result.seen++;
              if (under(top + 6)) result.painted++;
            }
          }
          requestAnimationFrame(sample);
        };
        requestAnimationFrame(sample);
      }, { capture: true, once: true });
      return result;
    });

    const cdp = await page.context().newCDPSession(page);
    await cdp.send("Input.dispatchTouchEvent", { type: "touchStart", touchPoints: [{ x: from.x, y: from.y }] });
    await expect(page.locator("[data-card-preview]")).toBeVisible();
    for (let step = 1; step <= 10; step++) {
      await cdp.send("Input.dispatchTouchEvent", { type: "touchMove", touchPoints: [{ x: from.x, y: Math.max(4, from.y - step * 30) }] });
    }
    await cdp.send("Input.dispatchTouchEvent", { type: "touchEnd", touchPoints: [] });
    await expect(page.locator('[data-mobile-held-card-state="refused"]')).toBeVisible();
    await expect(page.locator("[data-mobile-held-card]")).toHaveCount(0);
    await expect(page.locator("[data-card-carried]")).toHaveCount(0);
    const result = await seen.jsonValue();
    expect(result.overhanging).toBeGreaterThan(0);
    expect(result.seen).toBeGreaterThan(0);
    expect(result.painted).toBe(0);
    expect(result.stolen).toBe(0);
  });
});

test.describe("desktop with the game log docked beside the board", () => {
  test.use({ viewport: { width: 1440, height: 900 } });

  test("a carried card passes behind the log, which keeps its own pointer hits", async ({ page }) => {
    await loadHand(page, 2);
    // A desktop table this wide docks the log by itself.
    const panel = page.getByRole("region", { name: "Game log panel", exact: true });
    await expect(panel).toBeVisible();
    const card = (await shownHand(page))[2];
    await restingBox(page, card);
    const from = await pointOn(page, card);
    const to = (await panel.boundingBox())!;
    const resting = (await page.locator(`[data-hand-card][data-object-id="${card}"]`).boundingBox())!;
    await page.mouse.move(from.x, from.y);
    await page.mouse.down();
    // Carry the card's middle to the log's edge, wherever on the card the press landed.
    await page.mouse.move(to.x + from.x - (resting.x + resting.width / 2), to.y + to.height / 2, { steps: 12 });
    await expect(page.locator("[data-card-carried]")).toHaveCount(1);
    // The dragged face straddles the edge: it shows on the board side, the log on the other.
    await expect.poll(() => page.evaluate(({ id, edge }) => {
      const face = document.querySelector(`[data-hand-card][data-object-id="${id}"] [data-card-carry]`)!;
      const box = face.getBoundingClientRect();
      const y = box.top + box.height / 2;
      const log = document.querySelector('[role="region"][aria-label="Game log panel"]')!;
      return {
        straddles: box.left < edge - 8 && box.right > edge + 8,
        faceOnBoard: face.contains(document.elementFromPoint(edge - 6, y)),
        logOnLog: log.contains(document.elementFromPoint(edge + 6, y)),
      };
    }, { id: card, edge: to.x })).toEqual({ straddles: true, faceOnBoard: true, logOnLog: true });
    await page.mouse.up();
  });
});

test.describe("desktop with a pile widget moved over the docked log", () => {
  test.use({ viewport: { width: 1440, height: 900 } });

  test("the log keeps its pointer hits from a board widget during a carry", async ({ page }) => {
    await loadHand(page, 2, HAND, true);
    const panel = page.getByRole("region", { name: "Game log panel", exact: true });
    await expect(panel).toBeVisible();
    const log = (await panel.boundingBox())!;
    // A player can drag the pile widgets past the board's edge; nothing bounds their offset to it.
    const piles = page.locator('[data-flex-zone="opponentPiles"]');
    // The graveyard pile is the widget's last button: an empty pile draws nothing.
    const pile = piles.getByRole("button").last();
    const at = (await pile.boundingBox())!;
    await piles.evaluate((el, dx) => { (el as HTMLElement).style.translate = `${dx}px 0`; }, log.x + 16 - at.x);
    const moved = (await pile.boundingBox())!;
    const probe = { x: moved.x + moved.width / 2, y: moved.y + moved.height / 2 };
    expect(probe.x).toBeGreaterThan(log.x);
    const logOwnsProbe = () => page.evaluate(({ x, y }) =>
      document.querySelector('[role="region"][aria-label="Game log panel"]')!.contains(document.elementFromPoint(x, y)), probe);
    expect(await logOwnsProbe()).toBe(true);

    const card = (await shownHand(page))[2];
    await restingBox(page, card);
    const from = await pointOn(page, card);
    await page.mouse.move(from.x, from.y);
    await page.mouse.down();
    await page.mouse.move(from.x, from.y - 200, { steps: 8 });
    await expect(page.locator("[data-card-carried]")).toHaveCount(1);
    expect(await logOwnsProbe()).toBe(true);
    await page.mouse.up();
  });
});

test.describe("desktop armed drag", () => {
  test.use({ viewport: { width: 1440, height: 900 } });

  test("an armed card carries the cue and the board draws none", async ({ page }) => {
    await loadHand(page, 2);
    const forest = (await shownHand(page))[1];
    await restingBox(page, forest);
    const from = await pointOn(page, forest);
    await page.mouse.move(from.x, from.y);
    await page.mouse.down();
    await page.mouse.move(from.x, from.y - 420, { steps: 12 });
    const surface = page.locator("[data-play-surface][data-play-drag-over]");
    await expect(surface).toHaveCount(1);
    await expect(surface).toHaveCSS("outline-style", "none");
    await expect(surface).toHaveCSS("box-shadow", "none");
    await expect(page.locator("[data-play-drag-over]:not([data-play-surface])")).toHaveCSS("filter", /drop-shadow/);
    await page.mouse.up();
  });
});

test.describe("desktop fan hit areas", () => {
  test.use({ viewport: { width: 1440, height: 900 } });

  test("a tilted card's empty corner belongs to the card showing there", async ({ page }) => {
    await loadHand(page, 2, Array<string>(7).fill("counterspell"));
    const shown = await shownHand(page);
    await restingBox(page, shown[6]);
    // The rightmost card leans clockwise, so this point of its layout slot lies outside its face.
    const hit = await page.locator(`[data-hand-card][data-object-id="${shown[6]}"]`).evaluate((slot) => {
      const box = slot.getBoundingClientRect();
      const under = document.elementFromPoint(box.left + box.width * 0.04, box.top + box.height * 0.12);
      return under?.closest("[data-hand-card]")?.getAttribute("data-object-id");
    });
    expect(hit).toBe(String(shown[5]));
    // Its painted face still takes the pointer.
    const face = await page.locator(`[data-hand-card][data-object-id="${shown[6]}"]`).evaluate((slot) => {
      const box = slot.getBoundingClientRect();
      const under = document.elementFromPoint(box.left + box.width / 2, box.top + box.height * 0.12);
      return under?.closest("[data-hand-card]")?.getAttribute("data-object-id");
    });
    expect(face).toBe(String(shown[6]));
  });

  for (const [width, height] of [[1366, 1024], [1920, 1080]]) {
    test(`the middle hold patch leaves the tilted neighbour's exposed strip reachable at ${width}px`, async ({ page }) => {
      await page.setViewportSize({ width, height });
      await loadHand(page, 2, Array<string>(9).fill("counterspell"));
      const shown = await shownHand(page);
      const middle = page.locator(`[data-hand-card][data-object-id="${shown[4]}"]`);
      const box = await restingBox(page, shown[4]);
      const bar = (await page.locator("[data-player-bar-layout]").boundingBox())!;
      const x = box.x + box.width * 0.2;
      const y = Math.ceil(box.y);
      const points = await page.evaluate(({ x, y, bottom, neighbour }) => {
        const owner = (px: number, py: number) => document.elementFromPoint(px, py)?.closest("[data-hand-card]")?.getAttribute("data-object-id");
        const samples = [];
        for (let py = Math.floor(bottom) - 4; py > bottom - 24; py -= 4) {
          let px = Math.ceil(x);
          while (px < innerWidth && owner(px, py) !== neighbour) px++;
          if (px < innerWidth && owner(px + 2, py) === neighbour) samples.push({ x: px + 2, y: py });
        }
        return { start: owner(x, y), samples };
      }, { x, y, bottom: bar.y, neighbour: String(shown[5]) });
      expect(points.start).toBe(String(shown[4]));
      expect(points.samples.length).toBeGreaterThan(0);
      await page.mouse.move(x, y);
      await expect(middle.locator("..").locator("[data-hand-hold-patch]")).toHaveCount(1);
      const lifted = await restingBox(page, shown[4]);
      const exposed = points.samples.filter((p) => p.y > lifted.y + lifted.height + 1);
      expect(exposed.length).toBeGreaterThan(0);
      const hits = await page.evaluate((samples) => samples.map(({ x, y }) =>
        document.elementFromPoint(x, y)?.closest("[data-hand-card]")?.getAttribute("data-object-id")
      ), exposed);
      expect(hits).toEqual(exposed.map(() => String(shown[5])));
    });
  }

  test("the eighth card retains its exposed tip without taking the ninth strip", async ({ page }) => {
    await page.setViewportSize({ width: 1920, height: 1080 });
    await loadHand(page, 2, Array<string>(9).fill("counterspell"), false, true);
    const shown = await shownHand(page);
    const card = page.locator(`[data-hand-card][data-object-id="${shown[7]}"]`);
    const layer = card.locator("..");
    await restingBox(page, shown[7]);
    // A hovered card straightens and grows to 1.08x about its centre. Measure that grown face
    // from a real hover (it also lifts, so the face sits higher than the resting box); a point
    // inside it would hit the lifted card itself and make the post-hover containment check vacuous.
    const seed = await pointOn(page, shown[7]);
    await page.mouse.move(seed.x, seed.y);
    await expect(layer).toHaveAttribute("data-hand-peek", "active");
    const grown = await restingBox(page, shown[7]);
    await page.mouse.move(720, 200);
    await expect(layer).toHaveAttribute("data-hand-peek", "resting");
    await restingBox(page, shown[7]);
    const points = await card.evaluate((slot, { next, face }) => {
      const box = slot.getBoundingClientRect();
      const bar = document.querySelector("[data-player-bar-layout]")!.getBoundingClientRect();
      const owner = (x: number, y: number) => document.elementFromPoint(x, y)?.closest("[data-hand-card]");
      const below = bar.top - 8;
      // The point and the ninth strip column it must not take differ by at most this many px.
      const STRIP_OFFSET_MAX = 4;
      // Columns where the ninth card owns the strip just above the bar, and for each column
      // within STRIP_OFFSET_MAX of one the strip it ties to (the tie is to the point's own
      // column: the same column or a small offset, never an unrelated column far to the right).
      const stripByColumn = new Map<number, number>();
      for (let x = Math.floor(box.left) - STRIP_OFFSET_MAX; x <= Math.ceil(box.right) + STRIP_OFFSET_MAX; x++) {
        if (owner(x, below)?.getAttribute("data-object-id") !== next) continue;
        for (let dx = -STRIP_OFFSET_MAX; dx <= STRIP_OFFSET_MAX; dx++) {
          const column = x + dx;
          const known = stripByColumn.get(column);
          if (known === undefined || Math.abs(x - column) < Math.abs(known - column)) stripByColumn.set(column, x);
        }
      }
      let fallback: { x: number; y: number; strip: number; below: number; outsideGrownFace: boolean } | null = null;
      for (let y = Math.floor(box.top); y < bar.top - 30; y++) {
        for (let x = Math.ceil(box.right + box.width * 0.1); x > box.left; x--) {
          const strip = stripByColumn.get(x);
          if (strip === undefined) continue;
          if (owner(x, y) !== slot || owner(x, y + 4) !== slot) continue;
          const point = { x, y: y + 2, strip, below };
          // Prefer an exposed point outside the straightened grown face (1px clear of its
          // edge), so the lifted card cannot be what holds the pointer; keep the first inside
          // point only as a fallback.
          if (point.x < face.x - 1 || point.x > face.x + face.width + 1
            || point.y < face.y - 1 || point.y > face.y + face.height + 1) return { ...point, outsideGrownFace: true };
          fallback ??= { ...point, outsideGrownFace: false };
        }
      }
      return fallback;
    }, { next: String(shown[8]), face: grown });
    expect(points).not.toBeNull();
    await page.mouse.move(points!.x, points!.y);
    await expect(layer).toHaveAttribute("data-hand-peek", "active");
    await restingBox(page, shown[7]);
    // Only a point outside the grown face proves the layer's hold kept it: inside the face the
    // lifted card itself holds it, so the geometry must offer such an exposed point.
    expect(points!.outsideGrownFace, "the resting hand offers no exposed point outside the grown face").toBe(true);
    expect(await layer.evaluate((el, p) => el.contains(document.elementFromPoint(p.x, p.y)), points!)).toBe(true);
    expect(await page.evaluate((p) => document.elementFromPoint(p.strip, p.below)?.closest("[data-hand-card]")?.getAttribute("data-object-id"), points!)).toBe(String(shown[8]));
  });

  test("a straightened card holds its original strip and leaves the adjacent strip clickable", async ({ page }) => {
    await loadHand(page, 2, Array<string>(7).fill("counterspell"));
    const shown = await shownHand(page);
    const slot = page.locator(`[data-hand-card][data-object-id="${shown[6]}"]`);
    const layer = slot.locator("..");
    const patch = layer.locator("[data-hand-hold-patch]");
    await restingBox(page, shown[6]);
    const face = await pointOn(page, shown[6]);
    await page.mouse.move(face.x, face.y);
    await page.mouse.move(face.x + 1, face.y);
    await expect(patch).toHaveCount(1);
    const lifted = await restingBox(page, shown[6]);
    // The lifted card is now upright. The original hover point belongs
    // to its layer throughout the lift, including where the face moved away.
    await page.mouse.move(face.x, face.y);
    expect(await layer.evaluate((el, point) => el.contains(document.elementFromPoint(point.x, point.y)), face)).toBe(true);
    // Every frame of a dwell longer than the preview's dismissal poll keeps the lift.
    expect(await layer.evaluate((el) => new Promise<number>((done) => {
      let dropped = 0;
      const until = performance.now() + 800;
      const sample = () => {
        if (!el.querySelector("[data-hand-hold-patch]")) dropped++;
        if (performance.now() < until) requestAnimationFrame(sample);
        else done(dropped);
      };
      requestAnimationFrame(sample);
    }))).toBe(0);
    // Back on the face, its preview is open.
    await page.mouse.move(face.x, lifted.y + lifted.height * 0.4);
    await expect(page.locator("[data-card-preview]")).toBeVisible();
    // Coming back does not stretch the strip over the player bar.
    const bar = (await page.locator("[data-player-bar-layout]").boundingBox())!;
    const strip = (await patch.boundingBox())!;
    expect(strip.y + strip.height).toBeLessThanOrEqual(bar.y + 1);
    // The neighbouring strip must remain reachable. A press
    // there must go to that card, even after the pointer pauses to lift it.
    const neighbour = page.locator(`[data-hand-card][data-object-id="${shown[5]}"]`);
    const neighbourPatch = neighbour.locator("..").locator("[data-hand-hold-patch]");
    // Move horizontally along the exposed strips. A diagonal from the
    // lifted face can cross a third card above the arched neighbour.
    const near = (await neighbour.boundingBox())!;
    const y = bar.y - 10;
    await page.mouse.move(face.x, y);
    await page.mouse.move(near.x + near.width * 0.3, y, { steps: 40 });
    await expect(neighbourPatch).toHaveCount(1);
    await expect(patch).toHaveCount(0);
    await page.evaluate(() => window.addEventListener("pointerdown", (event) => {
      const layer = (event.target as Element).closest("[data-hand-peek]");
      document.body.dataset.pressed = layer?.querySelector("[data-hand-card]")?.getAttribute("data-object-id") ?? "none";
    }, { capture: true, once: true }));
    await page.mouse.down();
    await page.mouse.up();
    expect(await page.evaluate(() => document.body.dataset.pressed)).toBe(String(shown[5]));

    // Away from the card altogether, it lets go.
    await page.mouse.move(720, 200);
    await expect(neighbourPatch).toHaveCount(0);

    // A press on the face still grabs the lifted card.
    await restingBox(page, shown[6]);
    const again = await pointOn(page, shown[6]);
    await page.mouse.move(again.x, again.y);
    await page.mouse.move(again.x + 1, again.y);
    await expect(patch).toHaveCount(1);
    const from = await restingBox(page, shown[6]);
    const grab = await pointOn(page, shown[6]);
    await page.mouse.move(grab.x, grab.y);
    await page.mouse.down();
    await page.mouse.move(grab.x, grab.y - 200, { steps: 8 });
    await expect(page.locator("[data-card-carried]")).toHaveCount(1);
    await expect.poll(async () => (await slot.boundingBox())!.y).toBeLessThan(from.y - 100);
    await page.mouse.up();
  });
});

test("desktop: a zoom remounted in reduced motion leaves the fan card painted until it is opaque", async ({ page }) => {
  await page.emulateMedia({ reducedMotion: "reduce" });
  await page.setViewportSize({ width: 1440, height: 900 });
  await loadHand(page, 2);
  const [, forest] = await shownHand(page);
  const face = page.locator(`[data-hand-card][data-object-id="${forest}"] [data-hand-card-face]`);
  const preview = page.locator("[data-card-preview]");
  await restingBox(page, forest);
  const at = await pointOn(page, forest);
  await page.mouse.move(at.x, at.y);
  await expect(preview).toHaveCSS("opacity", "1");
  await expect(face).toHaveCSS("opacity", "0");

  // Hold this one inspection open: a short height also moves the hand, which would end it as the card
  // slid from under the pointer. Hover changes stop reaching the page and the dismiss poll keeps
  // finding a hovered card.
  await page.evaluate(() => {
    for (const type of ["mouseover", "mouseout", "pointerover", "pointerout"]) {
      window.addEventListener(type, (event) => event.stopImmediatePropagation(), true);
    }
    document.body.setAttribute("data-card-hover", "");
  });
  // Report a height below the fit threshold: the passive detail replaces the zoom.
  const setHeight = (height: number) => page.evaluate((value) => {
    Object.defineProperty(window, "innerHeight", { configurable: true, get: () => value });
    window.dispatchEvent(new Event("resize"));
  }, height);
  const zoomFrame = page.locator("[data-hand-preview-frame]");
  await expect(zoomFrame).toHaveCount(1);
  await setHeight(178);
  await expect(zoomFrame).toHaveCount(0);
  await expect(face).toHaveCSS("opacity", "1");
  // Past the dismiss poll: the inspection is still open.
  await page.waitForTimeout(700);
  await expect(preview).toBeVisible();

  const frames = await face.evaluateHandle((el) => {
    const seen = { sourceHidden: false, hiddenTooEarly: false };
    const deadline = performance.now() + 3000;
    const sample = () => {
      if (performance.now() > deadline) return;
      if (getComputedStyle(el).opacity === "0") {
        seen.sourceHidden = true;
        const zoom = document.querySelector("[data-card-preview]");
        if (!zoom || Number(getComputedStyle(zoom).opacity) < 0.99) seen.hiddenTooEarly = true;
      }
      requestAnimationFrame(sample);
    };
    requestAnimationFrame(sample);
    return seen;
  });
  await setHeight(900);
  await expect(face).toHaveCSS("opacity", "0");
  await expect(zoomFrame).toHaveCount(1);
  await expect(preview).toHaveCSS("opacity", "1");
  await expect.poll(async () => (await frames.jsonValue()).sourceHidden).toBe(true);
  expect(await frames.jsonValue()).toEqual({ sourceHidden: true, hiddenTooEarly: false });
});
