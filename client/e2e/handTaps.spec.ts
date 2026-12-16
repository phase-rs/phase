// The page callbacks below run in the browser; the Node project this spec is
// type-checked in has no DOM types of its own.
/// <reference lib="dom" />
// A hand card takes the tap on every part of it that shows. The action rail is a fixed box above the hand, full width in portrait, and
// its layout wrappers paint nothing: they used to take the tap from the cards seen through them (most of the hand in portrait, a strip
// beside the rail's controls in landscape and on desktop). Painted controls over a card still take their own taps.
//
// State: the shipped Load Game State UI and the real WASM adapter; printed names, types, costs and Oracle text.
import { readFileSync } from "node:fs";
import { expect, test, type Page } from "@playwright/test";
import { openOnlineFixture } from "./onlineGameFixture";

function readContract(name: string): Record<string, unknown> {
  const value: unknown = JSON.parse(readFileSync(new URL(`../../fixtures/adapter-contract/${name}`, import.meta.url), "utf8"));
  if (!value || typeof value !== "object" || Array.isArray(value)) throw new Error(`${name} is not an object`);
  return Object.fromEntries(Object.entries(value));
}
const envelope = readContract("state_update.json");
const nativeDefaults = (envelope.data as { state: Record<string, unknown> }).state;
const nativeObjectDefaults = readContract("game_object.json");
const nativePlayerDefaults = (nativeDefaults.players as Record<string, unknown>[])[0];

const noAbilities = { abilities: [], triggers: [], static_abilities: [], replacements: [], keywords: [] };
const card = (name: string, core: string, generic: number | null, shards: string[], oracle_text: string) => ({
  name, mana_cost: generic === null ? { type: "NoCost" } : { type: "Cost", generic, shards },
  card_type: { supertypes: [], core_types: [core], subtypes: [] },
  power: null, toughness: null, loyalty: null, defense: null, oracle_text, ...noAbilities,
});
const database = {
  island: card("Island", "Land", null, [], "({T}: Add {U}.)"),
  "sol ring": card("Sol Ring", "Artifact", 1, [], "{T}: Add {C}{C}."),
};

/** Cards the engine lets the viewer cast from outside the hand: they fan out as a wing on each side of it. */
const wingCards = {
  exile: {
    name: "Brazen Borrower", card_type: { supertypes: [], core_types: ["Creature"], subtypes: ["Faerie", "Rogue"] },
    mana_cost: { type: "Cost", generic: 1, shards: ["Blue", "Blue"] }, keywords: ["Flash", "Flying"],
  },
  graveyard: {
    name: "Think Twice", card_type: { supertypes: [], core_types: ["Instant"], subtypes: [] },
    mana_cost: { type: "Cost", generic: 1, shards: ["Blue"] },
    keywords: [{ Flashback: { type: "Mana", data: { type: "Cost", generic: 2, shards: ["Blue"] } } }],
  },
};

function boardState(hand: number, seats: number, wings = false) {
  const ids = Array.from({ length: seats }, (_, id) => id);
  const object = (id: number, owner: number, zone: "Hand" | "Battlefield") => {
    const source = zone === "Hand" ? database["sol ring"] : database.island;
    return {
      ...nativeObjectDefaults, id, card_id: id, owner, controller: owner, zone, name: source.name, base_name: source.name,
      card_types: source.card_type, base_card_types: source.card_type, mana_cost: source.mana_cost, base_mana_cost: source.mana_cost,
      power: null, base_power: null, toughness: null, base_toughness: null, loyalty: null, base_loyalty: null,
      color: [], base_color: [], keywords: [], base_keywords: [], abilities: [], base_abilities: [],
      trigger_definitions: [], base_trigger_definitions: [], static_definitions: [], base_static_definitions: [],
      replacement_definitions: [], base_replacement_definitions: [], counters: {}, timestamp: 1, entered_battlefield_turn: 0,
    };
  };
  const inHand = Array.from({ length: hand }, (_, index) => object(100 + index, 0, "Hand"));
  const lands = ids.map((seat) => object(200 + seat, seat, "Battlefield"));
  // Island's own mana ability, as the card data publishes it, so the engine can pay for the wing cards.
  const tapForBlue = [{ kind: "Activated", effect: { type: "Mana", produced: { type: "Fixed", colors: ["Blue"] } }, cost: { type: "Tap" }, is_mana_ability: true }];
  const island = (id: number) => ({ ...object(id, 0, "Battlefield"), card_types: database.island.card_type, base_card_types: database.island.card_type, abilities: tapForBlue, base_abilities: tapForBlue });
  if (wings) lands.push(...([island(300), island(301), island(302)] as unknown as typeof lands));
  const wing = (id: number, zone: "Exile" | "Graveyard") => {
    const source = zone === "Exile" ? wingCards.exile : wingCards.graveyard;
    return {
      ...object(id, 0, "Hand"), zone, name: source.name, base_name: source.name, card_types: source.card_type, base_card_types: source.card_type,
      mana_cost: source.mana_cost, base_mana_cost: source.mana_cost, keywords: source.keywords, base_keywords: source.keywords,
      casting_permissions: zone === "Exile" ? [{ type: "AdventureCreature" }] : [],
    };
  };
  const exiled = wings ? [wing(400, "Exile")] : [];
  const graveyard = wings ? [wing(401, "Graveyard")] : [];
  const all = [...inHand, ...lands, ...exiled, ...graveyard];
  return {
    ...nativeDefaults,
    rng_seed: 1, turn_number: 3, active_player: 0, phase: "PreCombatMain",
    players: ids.map((id) => ({ ...nativePlayerDefaults, id, library: [], graveyard: id === 0 ? graveyard.map((entry) => entry.id) : [], hand: id === 0 ? inHand.map((entry) => entry.id) : [] })),
    seat_order: ids,
    objects: Object.fromEntries(all.map((entry) => [entry.id, entry])),
    battlefield: lands.map((entry) => entry.id),
    stack: [], exile: exiled.map((entry) => entry.id), command_zone: [], next_object_id: 5000,
    priority_player: 0, priority_passes: [],
    waiting_for: { type: "Priority", data: { player: 0 } },
    priority_passing_modes: { 0: "FullControl" },
  };
}

async function loadBoard(page: Page, hand: number, seats = 2, wings = false) {
  await page.emulateMedia({ reducedMotion: "reduce" });
  await page.route("**/card-data.json", (route) => route.fulfill({ json: database }));
  await page.route("**/scryfall-data.json", (route) => route.fulfill({ json: {} }));
  await page.route("**/scryfall-sets.json", (route) => route.fulfill({ json: {} }));
  await page.route("https://api.scryfall.com/**", (route) => route.fulfill({ json: { object: "list", total_cards: 0, has_more: false, data: [] } }));
  await page.addInitScript((layout) => {
    localStorage.setItem("phase-preferences", JSON.stringify({ version: 42, state: {
      language: "en", animationSpeedMultiplier: 0, masterVolume: 0, sfxVolume: 0, musicVolume: 0,
      cardPreviewMode: "side", boardBackground: "none", nativeEngineEnabled: false, priorityPassingMode: "FullControl",
      multiplayerBoardLayout: layout, multiplayerSplitLayoutNudgeDismissed: true,
    } }));
  }, seats > 2 ? "split" : "focused");
  await page.goto("/");
  await page.getByRole("button", { name: "Load Game State", exact: true }).click();
  await page.getByRole("textbox").fill(JSON.stringify(boardState(hand, seats, wings)));
  await page.getByRole("button", { name: "Load", exact: true }).click();
  await expect(page.getByTestId("player-area-0")).toBeVisible();
  await expect(page.locator("[data-hand-card]")).toHaveCount(hand);
  await page.waitForTimeout(2000);
}

/** Every point of every hand card (4px grid). Which card shows at a point is recorded first, with only the hand taking events: how
 *  many points reach that card, which reach another card, and which elements that paint nothing take the rest. */
async function sweepHand(page: Page) {
  return page.evaluate(() => {
    const only = document.createElement("style");
    const fan = "[data-hand-card], [data-zone-fan-card]";
    only.textContent = "* { pointer-events: none !important } :is([data-hand-card], [data-zone-fan-card]), :is([data-hand-card], [data-zone-fan-card]) * { pointer-events: auto !important }";
    const cards = Array.from(document.querySelectorAll<HTMLElement>(fan));
    const points: [number, number, HTMLElement][] = [];
    document.head.append(only);
    for (const card of cards) {
      const box = card.getBoundingClientRect();
      for (let y = box.top + 2; y < Math.min(box.bottom, innerHeight); y += 4) {
        for (let x = box.left + 2; x < Math.min(box.right, innerWidth); x += 4) {
          if (x >= 0 && card.contains(document.elementFromPoint(x, y))) points.push([x, y, card]);
        }
      }
    }
    only.remove();
    const fills = (node: Element) => {
      const style = getComputedStyle(node);
      return style.backgroundColor !== "rgba(0, 0, 0, 0)" || style.backgroundImage !== "none" || parseFloat(style.borderTopWidth) > 0;
    };
    // A button is one painted control, whatever part of its box its glyph or pill fills (the slim bar's 44px chips).
    const paints = (node: Element) => fills(node) || (node.matches("button") && Array.from(node.querySelectorAll("*")).some(fills));
    let tappable = 0;
    let highest: { x: number; y: number; id: string } | undefined;
    const unseen = new Set<string>();
    const wrong = new Set<string>();
    const overlapped = new Set<string>();
    for (const [x, y, card] of points) {
      const hit = document.elementFromPoint(x, y);
      const taken = hit?.closest<HTMLElement>(fan);
      if (taken && taken !== card) {
        wrong.add(`card ${card.dataset.objectId} gave its tap to card ${taken.dataset.objectId}`);
        continue;
      }
      if (taken) {
        tappable++;
        // A finger is not a pixel: a touch screen snaps a tap near an edge to the neighbouring card.
        const solid = card.matches("[data-hand-card]") && [[-12, 0], [12, 0], [0, 12], [0, -2]].every(([dx, dy]) => document.elementFromPoint(x + dx, y + dy)?.closest(fan) === card);
        if (card.matches("[data-zone-fan-card]") && cards.some((other) => {
          if (!other.matches("[data-hand-card]")) return false;
          const o = other.getBoundingClientRect();
          return x > o.left && x < o.right && y > o.top && y < o.bottom;
        })) overlapped.add(card.dataset.zoneFanCard!);
        if (solid && (!highest || y < highest.y)) highest = { x, y, id: card.dataset.objectId! };
        continue;
      }
      // A control inside a scaled rail can reach a fraction of a pixel past its buttons: that is the button's edge, not an empty box.
      if (hit && Array.from(hit.querySelectorAll("button"), (button) => button.getBoundingClientRect())
        .some((r) => x >= r.left - 1 && x <= r.right + 1 && y >= r.top - 1 && y <= r.bottom + 1)) continue;
      let node = hit;
      while (node && !node.contains(card) && !paints(node)) node = node.parentElement;
      if (!node || node.contains(card)) unseen.add(`${hit?.tagName.toLowerCase()}.${hit?.getAttribute("class")}`.slice(0, 120));
    }
    return { tappable, highest, unseen: [...unseen], wrong: [...wrong], overlapped: [...overlapped].sort() };
  });
}

/** Every button in the rail that shows takes the tap at its own centre. */
async function expectRailButtonsTappable(page: Page) {
  const missed = await page.evaluate(() => Array.from(document.querySelectorAll<HTMLButtonElement>('[data-flex-zone="actionRail"] button'))
    .filter((button) => button.checkVisibility() && !button.disabled)
    .filter((button) => {
      const box = button.getBoundingClientRect();
      return !button.contains(document.elementFromPoint(box.left + box.width / 2, box.top + box.height / 2));
    })
    .map((button) => button.getAttribute("aria-label") ?? button.textContent));
  expect(missed).toEqual([]);
}

const sizes = [
  { name: "iPad mini portrait", width: 744, height: 1133, hand: 12, touch: true },
  { name: "iPad mini portrait", width: 744, height: 1133, hand: 7, touch: true },
  { name: "iPad portrait", width: 768, height: 1024, hand: 7, touch: true },
  { name: "iPad portrait, 4 players split", width: 768, height: 1024, hand: 7, touch: true, seats: 4 },
  { name: "iPad Air portrait", width: 820, height: 1180, hand: 7, touch: true },
  { name: "iPad Pro portrait", width: 1024, height: 1366, hand: 7, touch: true },
  { name: "iPad landscape", width: 1180, height: 820, hand: 7, touch: true },
  { name: "desktop", width: 1920, height: 1080, hand: 7, touch: false },
];

// Every size runs with PHASE_E2E_FULL=1; the browser job has time for one iPad each way and the desktop.
const defaultSweeps = new Set(["768x1024 2", "1180x820 2", "1920x1080 2"]);
for (const size of sizes.filter((entry) => process.env.PHASE_E2E_FULL || defaultSweeps.has(`${entry.width}x${entry.height} ${entry.seats ?? 2}`))) {
  test.describe(`${size.name} ${size.width}x${size.height}`, () => {
    test.use({ viewport: { width: size.width, height: size.height }, hasTouch: size.touch, isMobile: size.touch });

    test(`every part of ${size.hand} hand cards that shows takes the tap`, async ({ page }) => {
      await loadBoard(page, size.hand, size.seats);
      const { tappable, highest, unseen, wrong } = await sweepHand(page);
      expect(wrong).toEqual([]);
      expect(unseen).toEqual([]);
      expect(tappable).toBeGreaterThan(500);
      await expectRailButtonsTappable(page);

      // A real tap on the highest tappable point of the fan (the strip the board and rail covered) reaches that card.
      await page.evaluate(() => addEventListener("pointerdown", (event) => {
        document.body.dataset.tapped = (event.target as Element).closest("[data-hand-card]")?.getAttribute("data-object-id") ?? "none";
      }, { capture: true, once: true }));
      if (size.touch) await page.touchscreen.tap(highest!.x, highest!.y);
      else await page.mouse.click(highest!.x, highest!.y);
      await expect(page.locator("body")).toHaveAttribute("data-tapped", highest!.id);
      // Below the desktop breakpoint a tap anywhere on the fan opens the full-hand drawer.
      if (size.width < 1024) await expect(page.getByText(`Hand (${size.hand})`, { exact: true })).toBeVisible();
    });
  });
}

test.describe("the rail keeps its own taps, portrait", () => {
  test.use({ viewport: { width: 744, height: 1133 }, hasTouch: true, isMobile: true });

  test("phase sheet, hand drawer and hint", async ({ page }) => {
    await loadBoard(page, 7);
    // One hint at a time: dismissing this one may bring the next, so watch this one's words.
    const hint = page.getByText("Phase skips are automatic.");
    await expect(hint).toBeVisible();
    await page.getByRole("button", { name: "Dismiss", exact: true }).tap();
    await expect(hint).toHaveCount(0);
    await page.getByRole("button", { name: /^Current phase/ }).tap();
    const row = page.getByRole("dialog").getByRole("button", { name: /^Upkeep step/ });
    await expect(row).toHaveAttribute("aria-pressed", "false");
    await row.tap();
    await expect(row).toHaveAttribute("aria-pressed", "true");
    await page.keyboard.press("Escape");
    await expect(page.getByRole("dialog")).toHaveCount(0);
    await page.getByRole("button", { name: "View full hand (7 cards)" }).tap();
    await expect(page.getByText("Hand (7)", { exact: true })).toBeVisible();
  });
});

test.describe("the rail keeps its own taps, desktop", () => {
  test.use({ viewport: { width: 1920, height: 1080 } });

  test("layout editing still drags the rail by its empty space", async ({ page }) => {
    await loadBoard(page, 7);
    await page.mouse.click(300, 400, { button: "right" });
    await page.getByText("Customize layout…", { exact: true }).click();
    const rail = page.locator('[data-flex-zone="actionRail"]');
    const before = (await rail.boundingBox())!;
    // The rail's lower left corner is left of the narrower action panel: no control there.
    const from = { x: before.x + 12, y: before.y + before.height - 12 };
    await page.mouse.move(from.x, from.y);
    await page.mouse.down();
    await page.mouse.move(from.x - 200, from.y - 100, { steps: 10 });
    await page.mouse.up();
    await expect.poll(async () => Math.round(before.x - (await rail.boundingBox())!.x)).toBeGreaterThan(150);
  });
});

for (const [name, viewport, touch] of [["iPad portrait", { width: 768, height: 1024 }, true], ["desktop", { width: 1920, height: 1080 }, false]] as const) {
  test.describe(`${name} with a castable card in exile and in the graveyard`, () => {
    test.use({ viewport, hasTouch: touch, isMobile: touch });

    test("each point where a wing and the hand overlap goes to the card painted on top", async ({ page }) => {
      await loadBoard(page, 7, 2, true);
      await expect(page.locator("[data-zone-fan-card]")).toHaveCount(2);
      const { unseen, wrong, overlapped } = await sweepHand(page);
      expect(overlapped).toEqual(["Exile", "Graveyard"]);
      expect(wrong).toEqual([]);
      expect(unseen).toEqual([]);
    });

    test("a drag from the graveyard card casts it through the mounted hand", async ({ page }) => {
      await loadBoard(page, 7, 2, true);
      const card = page.locator('[data-zone-fan-card="Graveyard"]');
      await expect(card).toBeVisible();
      await page.waitForTimeout(1000);
      if (!touch) {
        const box = (await card.boundingBox())!;
        const from = { x: box.x + box.width / 2, y: box.y + 20 };
        await page.mouse.move(from.x, from.y);
        await page.mouse.down();
        await page.mouse.move(from.x, from.y - viewport.height * 0.5, { steps: 20 });
        await page.mouse.up();
        await expect(card).toHaveCount(0);
        return;
      }
      // Points where a painted wing face and a painted hand face lie on each other, by which is on top.
      const shared = await page.evaluate(() => {
        const found: Record<string, { x: number; y: number; name: string }[]> = {};
        const fan = "[data-hand-card], [data-zone-fan-card]";
        for (let x = 0; x < innerWidth; x += 4) for (let y = innerHeight * 0.6; y < innerHeight; y += 4) {
          const under = [...new Set(document.elementsFromPoint(x, y).map((node) => node.closest<HTMLElement>(fan)).filter((entry): entry is HTMLElement => entry !== null))];
          if (!under.some((entry) => entry.dataset.zoneFanCard) || !under.some((entry) => entry.matches("[data-hand-card]"))) continue;
          const top = under[0];
          // Only the Graveyard card stands for the wing: it is the one the drag below is checked on.
          const kind = top.dataset.zoneFanCard === "Graveyard" ? "wing" : top.dataset.zoneFanCard ? "other" : "hand";
          (found[kind] ??= []).push({ x, y, name: top.querySelector("img")?.alt || top.textContent || "" });
        }
        return found;
      });
      expect(Object.keys(shared), "faces overlap with each kind on top").toEqual(expect.arrayContaining(["hand", "wing"]));
      const touches = await page.context().newCDPSession(page);
      // A real hold at a shared point previews the card painted on top there. A hand card's preview closes on release; a wing card's
      // stays until the next gesture.
      for (const [points, closes] of [[shared.hand, true], [shared.wing, false]] as const) {
        const point = points[Math.floor(points.length / 2)];
        await touches.send("Input.dispatchTouchEvent", { type: "touchStart", touchPoints: [point] });
        const preview = page.locator("[data-card-preview]").first();
        await expect(preview).toBeVisible();
        expect(await preview.innerHTML()).toContain(point.name.trim().split(/\n|\{/)[0].slice(0, 12));
        await touches.send("Input.dispatchTouchEvent", { type: "touchEnd", touchPoints: [] });
        if (closes) await expect(page.locator("[data-card-preview]")).toHaveCount(0);
      }
      // And a drag that starts on the shared point of the wing completes over the hand: the card is cast.
      // (On a fresh board: the first touch after a wing preview only closes it.)
      await loadBoard(page, 7, 2, true);
      await page.waitForTimeout(1000);
      const from = shared.wing[Math.floor(shared.wing.length / 2)];
      expect(await page.evaluate(({ x, y }) => document.elementFromPoint(x, y)?.closest<HTMLElement>("[data-zone-fan-card]")?.dataset.zoneFanCard, from))
        .toBe("Graveyard");
      await touches.send("Input.dispatchTouchEvent", { type: "touchStart", touchPoints: [from] });
      for (let step = 1; step <= 20; step++) {
        await touches.send("Input.dispatchTouchEvent", { type: "touchMove", touchPoints: [{ x: from.x, y: from.y - (viewport.height * 0.5 * step) / 20 }] });
        await page.waitForTimeout(16);
      }
      await touches.send("Input.dispatchTouchEvent", { type: "touchEnd", touchPoints: [] });
      await expect(card).toHaveCount(0);
    });
  });
}

test.describe("the hand's own gestures, iPad portrait", () => {
  test.use({ viewport: { width: 768, height: 1024 }, hasTouch: true, isMobile: true });

  test("holding a fanned card previews it, and releasing does not open the drawer", async ({ page }) => {
    await loadBoard(page, 7);
    const card = page.locator("[data-hand-card]").last();
    const box = (await card.boundingBox())!;
    const point = { x: box.x + box.width / 2, y: box.y + 24 };
    const touch = await page.context().newCDPSession(page);
    await touch.send("Input.dispatchTouchEvent", { type: "touchStart", touchPoints: [point] });
    await expect(card).toHaveAttribute("data-hand-touch-active", "true");
    await expect(page.locator("[data-card-preview]").first()).toBeVisible();
    await touch.send("Input.dispatchTouchEvent", { type: "touchEnd", touchPoints: [] });
    await expect(page.locator("[data-card-preview]")).toHaveCount(0);
    await expect(page.getByText("Hand (7)", { exact: true })).toHaveCount(0);
  });

  test("a rail control that covers a hand card keeps its own tap", async ({ page }) => {
    await loadBoard(page, 12);
    // Portrait now reserves a separate row. Move the rail over the fan
    // through the editor so all four controls really compete for the tap.
    const rail = page.locator('[data-flex-zone="actionRail"]');
    await page.keyboard.press("Control+Shift+L");
    await expect(rail.getByRole("slider")).toBeVisible();
    const box = (await rail.boundingBox())!;
    const from = { x: box.x + box.width / 2, y: box.y + box.height - 30 };
    await page.mouse.move(from.x, from.y);
    await page.mouse.down();
    // Detaching releases the portrait band, so the fan returns to the
    // bottom edge. Keep the controls near that edge after release.
    await page.mouse.move(from.x, from.y - 32, { steps: 8 });
    await page.mouse.up();
    await page.keyboard.press("Escape");
    await expect(rail.getByRole("slider")).toHaveCount(0);
    // Every enabled rail button that shares area with a fanned card, at a point inside both.
    const readShared = () => page.evaluate(() => Array.from(document.querySelectorAll<HTMLButtonElement>('[data-flex-zone="actionRail"] button'))
      .filter((button) => button.checkVisibility() && !button.disabled)
      .flatMap((button) => {
        const b = button.getBoundingClientRect();
        for (const card of Array.from(document.querySelectorAll("[data-hand-card]"))) {
          const c = card.getBoundingClientRect();
          const left = Math.max(b.left, c.left), right = Math.min(b.right, c.right), top = Math.max(b.top, c.top), bottom = Math.min(b.bottom, c.bottom);
          if (right - left < 8 || bottom - top < 8) continue;
          const x = (left + right) / 2, y = (top + bottom) / 2;
          return [{ x, y, name: button.getAttribute("aria-label") ?? button.textContent ?? "", own: button.contains(document.elementFromPoint(x, y)) }];
        }
        return [];
      }));
    // A control can be disabled or relabelled for a moment after the board loads: read once all four that act are there.
    const acting = [/^Priority control/, /^Manual$/, /^View full hand/, /^Pass turn$/];
    let shared = await readShared();
    await expect.poll(async () => {
      shared = await readShared();
      return acting.filter((pattern) => !shared.some((entry) => pattern.test(entry.name))).map(String);
    }, { message: "rail controls that act, covering the fan" }).toEqual([]);
    expect(shared.length, "a rail control covers the fan").toBeGreaterThan(0);
    expect(shared.filter((entry) => !entry.own)).toEqual([]);

    // And they act: a real tap at the shared point of each control opens or switches what it should.
    const at = (pattern: RegExp) => shared.find((entry) => pattern.test(entry.name))!;
    const mode = at(/^Priority control/), manual = at(/^Manual$/), drawer = at(/^View full hand/), pass = at(/^Pass turn$/);
    const modeChip = page.getByRole("button", { name: /^Priority control/ });
    await page.touchscreen.tap(mode.x, mode.y);
    await expect(modeChip).toHaveAttribute("aria-expanded", "true");
    await page.keyboard.press("Escape");
    await expect(modeChip).toHaveAttribute("aria-expanded", "false");
    const manualButton = page.getByRole("button", { name: "Manual", exact: true });
    const before = await manualButton.getAttribute("aria-pressed");
    await page.touchscreen.tap(manual.x, manual.y);
    await expect.poll(() => manualButton.getAttribute("aria-pressed")).not.toBe(before);
    await page.touchscreen.tap(pass.x, pass.y);
    await expect(page.getByRole("button", { name: "Pass turn", exact: true })).toHaveCount(0);
    await page.touchscreen.tap(drawer.x, drawer.y);
    await expect(page.getByText("Hand (12)", { exact: true })).toBeVisible();
  });
});

test("the landscape hand stays above the gesture strip with a zero safe inset", async ({ page }) => {
  await page.setViewportSize({ width: 812, height: 375 });
  await loadBoard(page, 7);
  const hand = page.locator('[data-flex-zone="playerHandRow"]');
  await expect(hand.locator("[data-hand-card]")).toHaveCount(7);
  const clearance = await hand.evaluate((el) => {
    const clip = el.parentElement!.getBoundingClientRect();
    return (innerHeight - clip.bottom) / parseFloat(getComputedStyle(document.documentElement).fontSize);
  });
  expect(clearance).toBeGreaterThanOrEqual(1.25);
});

// Hold the server reply while checking the gated page, independent of the
// adapter's reconnect delay. Releasing it resumes the same online game.
async function onlineHand(page: Page) {
  let resume!: () => void;
  const reply = new Promise<void>(resolve => { resume = resolve; });
  const { sockets } = await openOnlineFixture(page, boardState(7, 2), {
    database, playerCount: 2, resume: reply,
  });
  const banner = page.getByText(/^Reconnecting… \(attempt/);
  const dock = page.locator("[data-action-dock]");
  await expect(page.locator("[data-hand-card]")).toHaveCount(7);
  return {
    async disconnect() {
      expect(sockets).toHaveLength(1);
      await sockets[0].close();
      await expect(banner).toBeVisible();
      await expect(dock).toHaveAttribute("inert", "");
    },
    async recover() {
      resume();
      await expect.poll(() => sockets.length).toBe(2);
      await expect(banner).toBeHidden();
      await expect(dock).not.toHaveAttribute("inert", "");
    },
  };
}

for (const [name, viewport, touch] of [["touch", { width: 768, height: 1024 }, true], ["mouse", { width: 1920, height: 1080 }, false]] as const) {
  test.describe(`the reconnect gate, ${name}`, () => {
    test.use({ viewport, hasTouch: touch, isMobile: touch });

    test("enabled rail buttons and tooltip groups yield to the reconnect gate", async ({ page }) => {
      const connection = await onlineHand(page);
      const grid = page.locator("[data-board-grid]");
      const rail = grid.locator('[data-flex-zone="actionRail"]');
      // Keep the inert controls in the query during reconnect. Portrait
      // and landscape render separate copies, only one of which is visible.
      const button = (name: RegExp) => rail.getByRole("button", { name, includeHidden: true }).filter({ visible: true });
      const triggers = [
        button(/^Pass Priority/),
        button(/^Pass turn$/),
        rail.getByTestId("turn-status-line").filter({ visible: true }),
        button(/^View full hand/),
        ...(touch ? [
          button(/^Priority control/),
          button(/^Manual$/),
          button(/^Current phase/),
        ] : []),
      ];
      // A hint that still works cannot stand in for a missing priority
      // button. Check the named controls and every other live trigger.
      const checkGate = async (gated: boolean) => {
        for (const trigger of triggers) {
          await expect(trigger).toBeVisible();
          if (!gated) {
            await expect(trigger).toBeEnabled();
            expect(await trigger.evaluate(el => el.closest("[inert]") === null), trigger.toString()).toBe(true);
          }
          if (gated) await expect(trigger).toHaveCSS("pointer-events", "none");
          else await expect(trigger).not.toHaveCSS("pointer-events", "none");
        }
        const mismatches = await rail.locator(":is(button:enabled, .group):visible").evaluateAll((nodes, blocked) =>
          nodes.filter((node) => (getComputedStyle(node).pointerEvents === "none") !== blocked)
            .map((node) => node.getAttribute("aria-label") ?? node.textContent), gated);
        expect(mismatches).toEqual([]);
      };
      await checkGate(false);
      await connection.disconnect();
      await checkGate(true);
      await connection.recover();
      await checkGate(false);
    });

    test("an opponent's card and the hand take nothing while gated, and work again after", async ({ page }) => {
      const connection = await onlineHand(page);
      const card = page.getByTestId("player-area-1").locator("[data-permanent-card]").first();
      const box = (await card.boundingBox())!;
      const at = { x: box.x + box.width / 2, y: box.y + box.height / 2 };
      const takers = () => page.evaluate(({ x, y }) => {
        const hit = document.elementFromPoint(x, y);
        const handCard = document.querySelector("[data-hand-card]:last-of-type") ?? document.querySelector("[data-hand-card]")!;
        const h = handCard.getBoundingClientRect();
        return {
          card: Boolean(hit?.closest("[data-permanent-card]")),
          hand: Boolean(document.elementFromPoint(h.left + h.width / 2, h.top + 24)?.closest("[data-player-hand]")),
        };
      }, at);
      const press = () => (touch ? page.touchscreen.tap(at.x, at.y) : page.mouse.click(at.x, at.y));
      await page.evaluate(() => addEventListener("pointerdown", (event) => {
        document.body.dataset.pressed = (event.target as Element).closest("[data-permanent-card]") ? "card" : "other";
      }, { capture: true }));
      await connection.disconnect();
      expect(await takers()).toEqual({ card: false, hand: false });
      await press();
      await expect(page.locator("body")).toHaveAttribute("data-pressed", "other");
      await connection.recover();
      expect(await takers()).toEqual({ card: true, hand: true });
      await press();
      await expect(page.locator("body")).toHaveAttribute("data-pressed", "card");
    });

    if (!touch) {
      test("the slim HUD plate takes nothing while gated, and works again after", async ({ page }) => {
        await loadBoard(page, 7);
        const grid = page.locator("[data-board-grid]");
        const plate = grid.locator("[data-player-bar-slot] [data-hud-plate]");
        const box = (await plate.boundingBox())!;
        const at = { x: box.x + box.width / 2, y: box.y + box.height / 2 };
        const takesPointer = () => page.evaluate(({ x, y }) =>
          Boolean(document.elementFromPoint(x, y)?.closest("[data-hud-plate]")), at);

        expect(await takesPointer()).toBe(true);
        await grid.evaluate((element, classes) => element.classList.add(...classes), RECONNECT_GATE);
        expect(await takesPointer()).toBe(false);
        await grid.evaluate((element, classes) => element.classList.remove(...classes), RECONNECT_GATE);
        expect(await takesPointer()).toBe(true);
      });
    }
  });
}
