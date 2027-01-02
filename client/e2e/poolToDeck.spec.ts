import { expect, test, type Locator, type Page } from "@playwright/test";

const SET_CODE = "TST";
const SET_NAME = "Proof Set";
const SPELLS = ["Walking Corpse", "Grizzly Bears", "Wind Drake", "Silvercoat Lion"];
const NONBASIC = "Evolving Wilds";
const BASICS = ["Plains", "Island", "Swamp", "Mountain", "Forest"];
/**
 * Every basic land a standard event authorizes: the picker reads "Add Lands"
 * only once the card data confirms each of them is a land.
 */
const ADDABLE_BASICS = [...BASICS, "Wastes", ...BASICS.map((name) => `Snow-Covered ${name}`)];
/** A basic land's type line: Basic (and Snow), Land, and its basic land type. */
function basicCardType(name: string): Record<string, string[]> {
  const snow = name.startsWith("Snow-Covered ");
  const landType = name.replace("Snow-Covered ", "");
  return {
    supertypes: snow ? ["Basic", "Snow"] : ["Basic"],
    core_types: ["Land"],
    subtypes: BASICS.includes(landType) ? [landType] : [],
  };
}
/** Cube-only additions: a nonbasic land and a spell no booster here contains. */
const CUSTOM_LAND = "Academy Ruins";
const CUSTOM_SPELL = "Walking Corpse";
/** A card's Oracle cost: its generic amount and colored symbols (CR 202.1). */
interface OracleCost {
  generic: number;
  shards: string[];
}
/** Each nonbasic card's Oracle characteristics, as MTGJSON records them. */
interface CanonicalCard {
  cost: OracleCost | null;
  colors: string[];
  supertypes: string[];
  coreTypes: string[];
  subtypes: string[];
  keywords: string[];
}
const canonicalCreature = (cost: OracleCost, color: string, subtype: string, keywords: string[] = []): CanonicalCard => ({
  cost, colors: [color], supertypes: [], coreTypes: ["Creature"], subtypes: [subtype], keywords,
});
const canonicalLand = (supertypes: string[]): CanonicalCard => ({
  cost: null, colors: [], supertypes, coreTypes: ["Land"], subtypes: [], keywords: [],
});
// Every creature here is 2/2.
const CARDS: Record<string, CanonicalCard> = {
  "Walking Corpse": canonicalCreature({ generic: 1, shards: ["Black"] }, "B", "Zombie"),
  "Grizzly Bears": canonicalCreature({ generic: 1, shards: ["Green"] }, "G", "Bear"),
  "Wind Drake": canonicalCreature({ generic: 2, shards: ["Blue"] }, "U", "Drake", ["Flying"]),
  "Silvercoat Lion": canonicalCreature({ generic: 1, shards: ["White"] }, "W", "Cat"),
  "Evolving Wilds": canonicalLand([]),
  "Academy Ruins": canonicalLand(["Legendary"]),
};
/** CR 202.3: mana value is the total amount of mana in the cost. */
const manaValue = ({ cost }: CanonicalCard) => cost === null ? 0 : cost.generic + cost.shards.length;
const typeLine = ({ supertypes, coreTypes, subtypes }: CanonicalCard) =>
  [...supertypes, ...coreTypes].join(" ") + (subtypes.length > 0 ? ` — ${subtypes.join(" ")}` : "");
/** A booster sheet's entry for `name`. */
function sheetCard(name: string, collectorNumber: string): Record<string, unknown> {
  const card = CARDS[name];
  return {
    name, set_code: SET_CODE, collector_number: collectorNumber, rarity: "common", weight: 1,
    colors: card.colors, cmc: manaValue(card), type_line: typeLine(card),
  };
}
/** Each booster of the set: one nonbasic land and three creatures. */
const CARDS_PER_BOOSTER = 4;

/** The set's draft-pools.json entry. */
function draftPools(): Record<string, unknown> {
  return {
    [SET_CODE.toLowerCase()]: {
      code: SET_CODE,
      name: SET_NAME,
      release_date: null,
      pack_variants: [{
        contents: [
          { slot: "land", count: 1, choices: [{ sheet: "land", weight: 1 }] },
          { slot: "common", count: CARDS_PER_BOOSTER - 1, choices: [{ sheet: "common", weight: 1 }] },
        ],
        weight: 1,
      }],
      pack_variants_total_weight: 1,
      sheets: {
        land: {
          cards: [sheetCard(NONBASIC, "5")],
          total_weight: 1, foil: false, balance_colors: false,
        },
        common: {
          cards: SPELLS.map((name, index) => sheetCard(name, String(index + 1))),
          total_weight: SPELLS.length,
          foil: false,
          balance_colors: false,
        },
      },
      prints: [],
      basic_lands: [],
    },
  };
}

/** card-data.json for the cards in play, with each card's Oracle cost and types. */
function cardDatabase(): Record<string, unknown> {
  return Object.fromEntries([...Object.keys(CARDS), ...ADDABLE_BASICS].map((name) => {
    const card = CARDS[name];
    const creatureCard = card?.coreTypes.includes("Creature") === true;
    return [name.toLowerCase(), {
      name,
      mana_cost: card?.cost ? { type: "Cost", ...card.cost } : { type: "NoCost" },
      card_type: card
        ? { supertypes: card.supertypes, core_types: card.coreTypes, subtypes: card.subtypes }
        : basicCardType(name),
      power: creatureCard ? { type: "Fixed", value: 2 } : null,
      toughness: creatureCard ? { type: "Fixed", value: 2 } : null,
      loyalty: null,
      defense: null,
      oracle_text: null,
      abilities: [],
      triggers: [],
      static_abilities: [],
      replacements: [],
      keywords: card?.keywords ?? [],
      bracket_signals: { game_changer: false, mass_land_denial: false, extra_turn: false, efficient_tutor: false },
    }];
  }));
}

async function serveDraftData(page: Page): Promise<void> {
  await page.route("**/draft-pools.json", (route) => route.fulfill({ json: draftPools() }));
  await page.route("**/scryfall-sets.json", (route) => route.fulfill({ json: {} }));
  await page.route("**/card-data.json", (route) => route.fulfill({ json: cardDatabase() }));
}

async function startBuilder(page: Page, mode: "Sealed" | "Quick Draft", input: "mouse" | "touch") {
  await serveDraftData(page);
  await page.goto("/draft");
  await page.getByRole("button", { name: new RegExp(`^${mode}`) }).click();
  await page.getByRole("button", { name: `Add a pack of ${SET_NAME}` }).click();
  if (mode === "Sealed") {
    await page.getByRole("button", { name: `Fill the remaining 5 packs with ${SET_NAME}` }).click();
    await page.getByRole("button", { name: "Start Sealed", exact: true }).click();
    await page.getByRole("button", { name: "Open all packs", exact: true }).click();
    await page.getByRole("button", { name: "Build deck", exact: true }).click();
  } else {
    await page.getByRole("button", { name: "Start Draft", exact: true }).click();
    await page.getByRole("button", { name: "Start Drafting", exact: true }).click();
    for (let pick = 0; pick < CARDS_PER_BOOSTER * 3; pick += 1) {
      await expect(page.locator("[data-pack-toolbar]")).toContainText(
        `Pack ${Math.floor(pick / CARDS_PER_BOOSTER) + 1} Pick ${pick % CARDS_PER_BOOSTER + 1}`,
      );
      const cards = page.locator("[data-pack-card-activation]");
      // Take a land and a spell from fresh packs so the builder starts with both
      // regardless of what the bots leave in packs they pass.
      const choice = pick === 0
        ? cards.and(page.getByRole("button", { name: NONBASIC, exact: true }))
        : pick === CARDS_PER_BOOSTER
          ? cards.and(page.getByRole("button", { name: new RegExp(`^(${SPELLS.join("|")})$`) })).first()
          : cards.first();
      if (input === "touch") {
        await choice.tap();
        await page.locator("[data-mobile-pick-dock]").getByRole("button", { name: "Pool", exact: true }).tap();
      } else {
        await choice.click();
        await page.getByRole("button", { name: "Confirm Pick", exact: true }).click();
      }
    }
  }
  await expect(page.getByRole("button", { name: "Submit Deck", exact: true })).toBeVisible();
}

/** A point inside the element that hit-testing reaches, `inset` px below its visible top. */
function hitPoint(locator: Locator, inset: number) {
  return locator.evaluate((element, inset) => {
    const rect = element.getBoundingClientRect();
    const x = rect.left + rect.width / 2;
    const top = Math.max(0, rect.top);
    const bottom = Math.min(window.innerHeight, rect.bottom);
    if (bottom <= top) return null;
    const y = top + Math.min((bottom - top) / 2, inset);
    return element.contains(document.elementFromPoint(x, y)) ? { x, y } : null;
  }, inset);
}

async function drag(page: Page, source: Locator, target: Locator) {
  const activation = source.locator(":scope > button");
  expect(await hitPoint(target, 24), "Drop surface must be hit-testable before scrolling").not.toBeNull();
  await activation.scrollIntoViewIfNeeded();
  const from = await hitPoint(activation, 6);
  const to = await hitPoint(target, 24);
  if (!from || !to) throw new Error("Workspace drag requires a visible source and drop point");
  await page.mouse.move(from.x, from.y);
  await page.mouse.down();
  await page.mouse.move(to.x, to.y, { steps: 8 });
  await page.mouse.up();
  // The dropped card stays hidden under its lifted copy until the copy lands.
  await expect(page.locator("[data-drag-projection]")).toHaveCount(0);
}

/** Picks a builder layout from the Layout menu and waits for it to show as chosen. */
async function chooseBuilderLayout(page: Page, name: string) {
  const control = page.locator("[data-builder-layout-switch]");
  await control.getByRole("button", { name: "Layout", exact: true }).click();
  await page.getByRole("option", { name, exact: true }).click();
  await expect(control.getByRole("button", { name: "Layout", exact: true })).toHaveText(name);
}

async function addForests(page: Page, count: number) {
  await page.getByRole("button", { name: /^(Add Lands|Lands)$/ }).click();
  const picker = page.getByRole("dialog", { name: "Add Lands" });
  // Each row increments once the engine has classified the authorized additions.
  await expect(picker.getByRole("button", { name: "Add Forest", exact: true })).toBeEnabled();
  await picker.getByRole("button", { name: "Add Forest", exact: true }).evaluate((button, n) => {
    for (let i = 0; i < n; i += 1) (button as HTMLButtonElement).click();
  }, count);
  await picker.getByRole("button", { name: "Done", exact: true }).click();
}

test("Quick Draft keeps both card lists usable and Submit reachable in a short desktop window", async ({ page }) => {
  await page.setViewportSize({ width: 1280, height: 720 });
  await startBuilder(page, "Quick Draft", "mouse");
  await page.setViewportSize({ width: 1280, height: 320 });

  const builder = page.locator('[data-responsive-builder-layout="desktop"]');
  const submit = builder.getByRole("button", { name: "Submit Deck", exact: true });
  const draftPage = page.locator(".shell-content > .menu-scene").filter({ has: builder });
  for (const zone of ["sideboard", "deck"]) {
    const board = builder.locator(`section[data-zone="${zone}"]`);
    await expect.poll(() => board.evaluate((element) => element.clientHeight)).toBeGreaterThanOrEqual(160);
    await expect.poll(() => board.locator("[data-card-area]").first().evaluate(
      (element) => element.getBoundingClientRect().height,
    )).toBeGreaterThan(0);
  }
  await expect(submit).not.toBeInViewport({ ratio: 1 });
  await expect(draftPage).toHaveCSS("overflow-y", "auto");
  await draftPage.evaluate((element) => element.scrollTo(0, element.scrollHeight));
  await expect.poll(() => draftPage.evaluate((element) => element.scrollTop)).toBeGreaterThan(0);
  await expect(submit).toBeInViewport({ ratio: 1 });
});

test("a solo Quick Draft samples hands, reviews its picks and revises its deck after submission", async ({ page }) => {
  await page.setViewportSize({ width: 1440, height: 900 });
  await startBuilder(page, "Quick Draft", "mouse");
  await addForests(page, 40);

  // CR 103.5: seven cards; a mulligan draws seven and puts one on the bottom.
  await page.getByRole("button", { name: "Sample Hand", exact: true }).click();
  const sample = page.getByRole("dialog", { name: "Sample opening hand" });
  const hand = sample.getByRole("list", { name: "Sample hand" }).getByRole("listitem");
  await expect(hand).toHaveCount(7);
  await sample.getByRole("button", { name: "Mulligan", exact: true }).click();
  await sample.getByRole("button", { name: "Put Forest on the bottom", exact: true }).first().click();
  await expect(sample.getByRole("status")).toHaveText("6 in hand, 34 in library");
  await sample.getByRole("button", { name: "Draw a card", exact: true }).click();
  await expect(hand).toHaveCount(7);
  await page.keyboard.press("Escape");

  await page.getByRole("button", { name: "Draft Log", exact: true }).click();
  const log = page.getByRole("dialog", { name: "Draft Log" });
  await expect(log.locator("[data-draft-log-card]")).toHaveCount(CARDS_PER_BOOSTER);
  await expect(log.locator('[data-draft-log-picked="true"]')).toContainText(NONBASIC);
  await page.context().grantPermissions(["clipboard-read", "clipboard-write"]);
  await log.getByRole("button", { name: "Copy log", exact: true }).click();
  await expect(log.getByRole("button", { name: "Copied", exact: true })).toBeVisible();
  const copied = await page.evaluate(() => navigator.clipboard.readText());
  expect(copied.match(/^Pack \d+ pick \d+:$/gm)).toHaveLength(CARDS_PER_BOOSTER * 3);
  expect(copied).toContain(`--> ${NONBASIC}`);
  await page.keyboard.press("Escape");

  await page.getByRole("button", { name: "Submit Deck", exact: true }).click();
  await page.getByRole("button", { name: "Edit Deck", exact: true }).click();
  await addForests(page, 1);
  await page.getByRole("button", { name: "Submit Deck", exact: true }).click();
  await expect(page.getByRole("button", { name: "Start Match", exact: true })).toBeVisible();

  // Leaving an edit keeps the 41 cards submitted last.
  await page.getByRole("button", { name: "Edit Deck", exact: true }).click();
  await addForests(page, 1);
  await expect(page.locator("[data-deck-status]").first()).toContainText("42 / 40 cards");
  await page.getByRole("button", { name: "Keep submitted deck", exact: true }).click();
  await page.getByRole("button", { name: "Edit Deck", exact: true }).click();
  await expect(page.locator("[data-deck-status]").first()).toContainText("41 / 40 cards");
});

test("Sealed desktop drag holds the card under the mouse and lands that exact copy in the Deck", async ({ page }) => {
  await page.setViewportSize({ width: 1280, height: 720 });
  await startBuilder(page, "Sealed", "mouse");
  const pool = page.locator('[data-workspace-composition="pool-first"] [data-zone="sideboard"]');
  const deck = page.locator('[data-workspace-composition="pool-first"] [data-zone="deck"]');
  const card = pool.locator("[data-instance-id]").first();
  const id = await card.getAttribute("data-instance-id");
  const exact = `[data-instance-id="${id}"]`;
  const activation = card.locator(":scope > button");
  await activation.scrollIntoViewIfNeeded();
  const from = await hitPoint(activation, 6);
  const to = await hitPoint(deck.locator("[data-card-area]").first(), 24);
  const cardBox = await activation.boundingBox();
  if (!from || !to || !cardBox) throw new Error("The drag needs a visible Pool card and Deck drop point");
  // The card stays where it was grabbed: this far from the mouse, for the whole drag.
  const grab = { x: cardBox.x - from.x, y: cardBox.y - from.y };
  const lifted = page.locator(`[data-drag-projection="${id}"]`);
  const nextFrame = () => page.evaluate(() => new Promise<void>((resolve) => {
    requestAnimationFrame(() => requestAnimationFrame(() => resolve()));
  }));

  await page.mouse.move(from.x, from.y);
  await page.mouse.down();
  const steps = 7;
  for (let step = 1; step <= steps; step += 1) {
    const point = {
      x: from.x + (to.x - from.x) * step / steps,
      y: from.y + (to.y - from.y) * step / steps,
    };
    await page.mouse.move(point.x, point.y);
    await expect(lifted).toHaveAttribute("data-lifted-drag-phase", "dragging");
    await nextFrame();
    const box = await lifted.boundingBox();
    if (!box) throw new Error("The lifted card is not rendered");
    expect(Math.abs(box.x - point.x - grab.x), `step ${step} horizontal offset`).toBeLessThanOrEqual(2);
    expect(Math.abs(box.y - point.y - grab.y), `step ${step} vertical offset`).toBeLessThanOrEqual(2);
  }
  await expect(lifted).toHaveCSS("will-change", "transform");
  await expect(pool.locator(exact)).toHaveAttribute("data-lifted-source", "ghost");
  await expect(deck.locator(`[data-drop-placeholder="${id}"]`)).toBeVisible();
  await page.mouse.up();

  // While the lifted copy lands, the dropped card holds its slot invisibly and
  // takes no pointer input: a point over its exposed area hits what is beneath.
  const landing = await page.evaluate((instanceId) => new Promise<{ sawHidden: boolean; hitHidden: boolean }>((resolve) => {
    const started = performance.now();
    const probe = () => {
      const hidden = document.querySelector<HTMLElement>(
        `[data-zone="deck"] [data-instance-id="${instanceId}"][data-lifted-source="hidden"]`,
      );
      if (hidden !== null) {
        const rect = hidden.getBoundingClientRect();
        const hit = document.elementFromPoint(rect.left + rect.width / 2, rect.top + 6);
        resolve({ sawHidden: true, hitHidden: hit !== null && hidden.contains(hit) });
        return;
      }
      if (performance.now() - started > 2000) resolve({ sawHidden: false, hitHidden: false });
      else requestAnimationFrame(probe);
    };
    probe();
  }), id);
  expect(landing.sawHidden, "the drop reached its landing presentation").toBe(true);
  expect(landing.hitHidden, "the hidden landed card is outside the hit path").toBe(false);

  await expect(page.locator("[data-drag-projection]")).toHaveCount(0);
  await expect(deck.locator(exact)).toBeVisible();
  // Revealed, the same exposed point reaches the card again.
  expect(await deck.locator(exact).evaluate((card) => {
    const rect = card.getBoundingClientRect();
    return card.contains(document.elementFromPoint(rect.left + rect.width / 2, rect.top + 6));
  })).toBe(true);
  await expect(deck.locator(exact)).not.toHaveAttribute("data-lifted-source");
  await expect(pool.locator(exact)).toHaveCount(0);
  await expect(page.locator("[data-drop-placeholder]")).toHaveCount(0);
});

test("Sealed Boards layout moves Pool copies into the full-width Deck by click and by drag", { tag: "@smoke" }, async ({ page }) => {
  await page.setViewportSize({ width: 1440, height: 900 });
  await startBuilder(page, "Sealed", "mouse");
  await expect(page.locator("[data-builder-layout-switch]").getByRole("button", { name: "Layout", exact: true }))
    .toHaveText("Deck rail");
  await chooseBuilderLayout(page, "Boards");
  // The choice is the viewer's saved preference.
  expect(await page.evaluate(() => JSON.parse(
    localStorage.getItem("phase-draft-workspace-preferences") ?? "{}",
  ).builderLayout)).toBe("boards");

  const boards = page.locator('[data-workspace-composition="pool-first"][data-builder-layout="boards"]');
  const deck = boards.locator(':scope > [data-zone="deck"]');
  const pool = boards.locator(':scope > [data-zone="sideboard"]');
  const deckBox = await deck.boundingBox();
  const poolBox = await pool.boundingBox();
  if (!deckBox || !poolBox) throw new Error("Both boards must render");
  // The Deck spans the width above the Pool.
  expect(deckBox.y + deckBox.height).toBeLessThanOrEqual(poolBox.y);
  expect(Math.abs(deckBox.width - poolBox.width)).toBeLessThanOrEqual(1);
  await expect(deck.getByRole("button", { name: "Submit Deck", exact: true })).toBeVisible();

  // Click moves the exact copy.
  const clicked = await pool.locator("[data-instance-id]").first().getAttribute("data-instance-id");
  await pool.locator(`[data-instance-id="${clicked}"]`).locator("button").click({ position: { x: 12, y: 6 } });
  await expect(deck.locator(`[data-instance-id="${clicked}"]`)).toBeVisible();
  await expect(pool.locator(`[data-instance-id="${clicked}"]`)).toHaveCount(0);
  const width = (locator: Locator) => locator.evaluate((element) => element.getBoundingClientRect().width);
  // The Pool shows smaller cards than the Deck.
  expect(await width(pool.locator("[data-instance-id]").first()))
    .toBeLessThan(await width(deck.locator(`[data-instance-id="${clicked}"]`)));

  // Drag moves the exact copy down into the Deck and back.
  const dragged = await pool.locator("[data-instance-id]").first().getAttribute("data-instance-id");
  const exact = `[data-instance-id="${dragged}"]`;
  await drag(page, pool.locator(exact), deck.locator("[data-card-area]").first());
  await expect(deck.locator(exact)).toBeVisible();
  await expect(pool.locator(exact)).toHaveCount(0);
  await drag(page, deck.locator(exact), pool.locator("[data-card-area]").first());
  await expect(pool.locator(exact)).toBeVisible();

  // The two boards share the window and scroll inside it; the page itself never scrolls.
  const draftPage = page.locator(".shell-content > .menu-scene").filter({ has: boards });
  expect(await draftPage.evaluate((element) => element.scrollHeight - element.clientHeight)).toBe(0);
  await expect(deck.getByRole("button", { name: "Submit Deck", exact: true })).toBeInViewport({ ratio: 1 });

  // The Pool folds away under its header and returns with its cards.
  const hide = pool.getByRole("button", { name: "Hide pool", exact: true });
  await expect(hide).toHaveAttribute("aria-expanded", "true");
  await hide.click();
  await expect(pool).toHaveCount(0);
  const show = boards.getByRole("button", { name: /^Show pool/ });
  await expect(show).toHaveAttribute("aria-expanded", "false");
  await show.click();
  await expect(pool.locator(exact)).toBeVisible();
});

test("Sealed Columns layout moves copies between the Pool row and the Deck by click and by drag", async ({ page }) => {
  await page.setViewportSize({ width: 1440, height: 900 });
  await startBuilder(page, "Sealed", "mouse");
  await chooseBuilderLayout(page, "Columns");

  const columns = page.locator('[data-workspace-composition="pool-first"][data-builder-layout="columns"]');
  const pool = columns.locator(':scope > [data-zone="sideboard"]');
  const deck = columns.locator(':scope > [data-zone="deck"]');
  const poolBox = await pool.boundingBox();
  const deckBox = await deck.boundingBox();
  if (!poolBox || !deckBox) throw new Error("Both boards must render");
  // The Pool row sits above the full-width Deck, and its cards share one line.
  expect(poolBox.y + poolBox.height).toBeLessThanOrEqual(deckBox.y);
  const tops = await pool.locator("[data-board-strip] [data-instance-id]").evaluateAll(
    (cards) => cards.map((card) => Math.round(card.getBoundingClientRect().top)),
  );
  expect(tops.length).toBeGreaterThan(1);
  expect(new Set(tops).size).toBe(1);
  await expect(deck.getByRole("button", { name: "Submit Deck", exact: true })).toBeVisible();

  // Click moves the exact copy down and back.
  const clicked = await pool.locator("[data-instance-id]").first().getAttribute("data-instance-id");
  await pool.locator(`[data-instance-id="${clicked}"]`).locator("button").click();
  await expect(deck.locator(`[data-instance-id="${clicked}"]`)).toBeVisible();
  await expect(pool.locator(`[data-instance-id="${clicked}"]`)).toHaveCount(0);
  await deck.locator(`[data-instance-id="${clicked}"]`).locator("button").click({ position: { x: 12, y: 6 } });
  await expect(pool.locator(`[data-instance-id="${clicked}"]`)).toBeVisible();

  // Drag moves the exact copy into the Deck and back into the row.
  const dragged = await pool.locator("[data-instance-id]").first().getAttribute("data-instance-id");
  const exact = `[data-instance-id="${dragged}"]`;
  await drag(page, pool.locator(exact), deck.locator("[data-card-area]").first());
  await expect(deck.locator(exact)).toBeVisible();
  await expect(pool.locator(exact)).toHaveCount(0);
  await drag(page, deck.locator(exact), pool.locator("[data-card-area]").first());
  await expect(pool.locator(exact)).toBeVisible();

  // The page itself never scrolls; the row scrolls sideways and the Deck down.
  const draftPage = page.locator(".shell-content > .menu-scene").filter({ has: columns });
  expect(await draftPage.evaluate((element) => element.scrollHeight - element.clientHeight)).toBe(0);
  await expect(deck.getByRole("button", { name: "Submit Deck", exact: true })).toBeInViewport({ ratio: 1 });
});

test("desktop column designations keep their hover label", async ({ page }) => {
  await page.setViewportSize({ width: 1440, height: 900 });
  await startBuilder(page, "Sealed", "mouse");
  const designation = page.locator('[data-zone="sideboard"] [data-sort-designation]').first();
  await expect(designation).toBeVisible();
  await expect(designation).toHaveAttribute("title", /.+/);
  // The hover target at the badge's centre is the badge that owns the title.
  const hovered = await designation.evaluate((badge) => {
    const rect = badge.getBoundingClientRect();
    return badge.contains(document.elementFromPoint(rect.left + rect.width / 2, rect.top + rect.height / 2));
  });
  expect(hovered).toBe(true);
});

test.describe("Sealed tablet columns", () => {
  test.use({ viewport: { width: 1024, height: 768 }, hasTouch: true, isMobile: true });

  for (const layout of ["Stacks", "Inspector"] as const) {
    test(`${layout} keeps a full removal target at twenty columns`, async ({ page }) => {
      await startBuilder(page, "Sealed", "touch");
      await chooseBuilderLayout(page, layout);
      const stacks = layout === "Stacks";
      const board = page.locator(stacks
        ? '[data-builder-layout="stacks"] [data-zone="deck"]'
        : '[data-builder-layout="inspector"] > [data-zone="sideboard"]');
      const columns = board.locator("[data-board-column]");
      if (stacks) {
        await expect(board.locator("[data-row-headers]")).toBeVisible();
        await board.getByRole("button", { name: "Sort", exact: true }).tap();
      }
      const controls = stacks ? page.getByRole("dialog", { name: "Sort" }) : board;
      const initial = stacks ? 7 : 6;
      await expect(columns).toHaveCount(initial);
      for (let count = initial + 1; count <= 20; count++) {
        await controls.getByRole("button", { name: "Add column" }).tap();
        await expect(columns).toHaveCount(count);
      }
      if (stacks) {
        await page.keyboard.press("Escape");
        await expect(controls).toBeHidden();
      }
      await checkRemovalTarget(board);
      await expect(columns).toHaveCount(19);
    });
  }

  async function checkRemovalTarget(board: Locator) {
    const remove = board.getByRole("button", { name: "Remove column 20" });
    await remove.scrollIntoViewIfNeeded();
    // Intersection includes clipping by the header and the board scrollport.
    await expect(remove).toBeInViewport({ ratio: 1 });
    const box = await remove.boundingBox();
    expect(box?.width).toBeGreaterThanOrEqual(44);
    expect(box?.height).toBeGreaterThanOrEqual(44);
    // Every edge of the target takes the pointer, including where the
    // centred mana-value badge overlaps it. The points sit at each edge's
    // midpoint, clear of the rounded corners.
    const edgesHit = await remove.evaluate((button) => {
      const rect = button.getBoundingClientRect();
      const midX = rect.left + rect.width / 2;
      const midY = rect.top + rect.height / 2;
      const points = [
        [rect.left + 2, midY],
        [rect.right - 2, midY],
        [midX, rect.top + 2],
        [midX, rect.bottom - 2],
        [midX, midY],
      ];
      return points.every(([x, y]) => button.contains(document.elementFromPoint(x, y)));
    });
    expect(edgesHit).toBe(true);
    await remove.tap();
  }
});

test("Sealed Stacks layout keeps lands in its rail and moves spells between the stacks and the tray", async ({ page }) => {
  await page.setViewportSize({ width: 1440, height: 900 });
  await startBuilder(page, "Sealed", "mouse");
  await chooseBuilderLayout(page, "Stacks");

  const stacks = page.locator('[data-workspace-composition="pool-first"][data-builder-layout="stacks"]');
  const deck = stacks.locator('[data-zone="deck"]');
  const pool = stacks.locator(':scope > [data-zone="sideboard"]');
  const rail = stacks.getByRole("complementary", { name: "Deck summary" });
  await expect(deck.locator("[data-row-headers]")).toBeVisible();
  await expect(rail.getByRole("button", { name: "Submit Deck", exact: true })).toBeInViewport({ ratio: 1 });
  // Submit keeps its own space below the rail's scrolling content, and the
  // curve shows without scrolling the rail.
  const railScrollBox = await rail.locator("[data-deck-side-rail-scroll]").boundingBox();
  const submitBox = await rail.getByRole("button", { name: "Submit Deck", exact: true }).boundingBox();
  if (!railScrollBox || !submitBox) throw new Error("The rail must render its content and Submit");
  expect(railScrollBox.y + railScrollBox.height).toBeLessThanOrEqual(submitBox.y);
  await expect(rail.locator("[data-mana-curve]")).toBeInViewport({ ratio: 1 });
  await expect(deck.getByRole("button", { name: "Sort", exact: true })).toBeVisible();
  const deckBox = await deck.boundingBox();
  const railBox = await rail.boundingBox();
  const poolBox = await pool.boundingBox();
  if (!deckBox || !railBox || !poolBox) throw new Error("The stacks, rail and tray must render");
  expect(deckBox.x + deckBox.width).toBeLessThanOrEqual(railBox.x);
  expect(Math.max(deckBox.y + deckBox.height, railBox.y + railBox.height)).toBeLessThanOrEqual(poolBox.y);

  // A basic added from the rail counts in the Deck but stays out of the stacks.
  await rail.getByRole("button", { name: "Add Forest", exact: true }).click();
  await expect(rail.locator('[data-land-row="Forest"]')).toContainText("1");
  await expect(page.locator("[data-deck-status]")).toContainText("1 / 40 cards");
  await expect(deck.locator("[data-instance-id]")).toHaveCount(0);
  // So does a drafted nonbasic land, which the rail lists and sends back.
  const wilds = pool.locator("[data-instance-id]").filter({ has: page.getByRole("img", { name: NONBASIC, exact: true }) }).first();
  const wildsId = await wilds.getAttribute("data-instance-id");
  await wilds.locator("button").click();
  await expect(pool.locator(`[data-instance-id="${wildsId}"]`)).toHaveCount(0);
  await expect(deck.locator(`[data-instance-id="${wildsId}"]`)).toHaveCount(0);
  await rail.getByRole("button", { name: `Move ${NONBASIC} to Pool`, exact: true }).click();
  await expect(pool.locator(`[data-instance-id="${wildsId}"]`)).toBeVisible();

  // Spells move by click and by drag, both ways.
  const spell = pool.locator("[data-instance-id]").filter({
    has: page.getByRole("img", { name: new RegExp(`^(${SPELLS.join("|")})$`) }),
  }).first();
  const clicked = await spell.getAttribute("data-instance-id");
  await spell.locator("button").click();
  await expect(deck.locator(`[data-instance-id="${clicked}"]`)).toBeVisible();
  await deck.locator(`[data-instance-id="${clicked}"]`).locator("button").click({ position: { x: 12, y: 6 } });
  await expect(pool.locator(`[data-instance-id="${clicked}"]`)).toBeVisible();
  const exact = `[data-instance-id="${clicked}"]`;
  await drag(page, pool.locator(exact), deck.locator("[data-card-area]").first());
  await expect(deck.locator(exact)).toBeVisible();
  await drag(page, deck.locator(exact), pool.locator("[data-card-area]").first());
  await expect(pool.locator(exact)).toBeVisible();

  // The page itself never scrolls, and the tray folds away under its header.
  const draftPage = page.locator(".shell-content > .menu-scene").filter({ has: stacks });
  expect(await draftPage.evaluate((element) => element.scrollHeight - element.clientHeight)).toBe(0);
  await pool.getByRole("button", { name: "Hide pool", exact: true }).click();
  await expect(pool).toHaveCount(0);
  await expect(stacks.getByRole("button", { name: /^Show pool/ })).toHaveAttribute("aria-expanded", "false");
});

test("Sealed List layout lists the Deck by the engine's sections and moves copies by click", async ({ page }) => {
  await page.setViewportSize({ width: 1440, height: 900 });
  await startBuilder(page, "Sealed", "mouse");
  await chooseBuilderLayout(page, "List");

  const list = page.locator('[data-workspace-composition="pool-first"][data-builder-layout="list"]');
  const pool = list.locator(':scope > [data-zone="sideboard"]');
  const rail = list.getByRole("complementary", { name: "Deck" });
  const poolBox = await pool.boundingBox();
  const railBox = await rail.boundingBox();
  if (!poolBox || !railBox) throw new Error("The Pool board and the Deck list must render");
  expect(poolBox.x + poolBox.width).toBeLessThanOrEqual(railBox.x);
  await expect(list.locator('[data-zone="deck"]')).toHaveCount(0);
  await expect(rail.getByRole("button", { name: "Submit Deck", exact: true })).toBeInViewport({ ratio: 1 });
  // The Pool board opens at the top of its cards, column headers in view.
  await expect(pool.locator("[data-board-column] header").first()).toBeInViewport({ ratio: 1 });

  // A Pool click adds a row in its section: every spell here is a creature.
  const named = (name: string | RegExp) => pool.locator("[data-instance-id]")
    .filter({ has: page.getByRole("img", { name, exact: typeof name === "string" }) }).first();
  const creature = named(new RegExp(`^(${SPELLS.join("|")})$`));
  const creatureName = await creature.getByRole("img").first().evaluate(
    (image) => image.getAttribute("alt") ?? image.getAttribute("aria-label") ?? "",
  );
  await creature.locator("button").click({ position: { x: 12, y: 6 } });
  await named(NONBASIC).locator("button").click({ position: { x: 12, y: 6 } });
  await expect(rail.getByRole("region", { name: "Creatures" }).getByRole("button", { name: `Move ${creatureName} to Pool`, exact: true }))
    .toBeVisible();
  await expect(rail.getByRole("region", { name: "Lands" }).getByRole("button", { name: `Move ${NONBASIC} to Pool`, exact: true }))
    .toBeVisible();
  await addForests(page, 2);
  const forests = rail.getByRole("region", { name: "Lands" }).getByRole("button", { name: "Remove Forest", exact: true });
  await expect(forests.locator("[data-deck-text-row-count]")).toHaveText("2");
  await expect(page.locator("[data-deck-status]")).toContainText("4 / 40 cards");

  // A row click returns one copy.
  await forests.click();
  await expect(forests.locator("[data-deck-text-row-count]")).toHaveText("1");
  await rail.getByRole("button", { name: `Move ${creatureName} to Pool`, exact: true }).click();
  await expect(rail.getByRole("region", { name: "Creatures" })).toHaveCount(0);
  await expect(named(creatureName)).toBeVisible();
  const draftPage = page.locator(".shell-content > .menu-scene").filter({ has: list });
  expect(await draftPage.evaluate((element) => element.scrollHeight - element.clientHeight)).toBe(0);
});

test("Sealed Inspector layout inspects the hovered card, filters from its rail and moves copies by click", async ({ page }) => {
  await page.setViewportSize({ width: 1440, height: 900 });
  await startBuilder(page, "Sealed", "mouse");
  await chooseBuilderLayout(page, "Inspector");

  const inspector = page.locator('[data-workspace-composition="pool-first"][data-builder-layout="inspector"]');
  const filters = inspector.getByRole("complementary", { name: "Filters" });
  const pool = inspector.locator(':scope > [data-zone="sideboard"]');
  const panel = inspector.getByRole("complementary", { name: "Card and Deck" });
  const [filtersBox, poolBox, panelBox] = await Promise.all([filters.boundingBox(), pool.boundingBox(), panel.boundingBox()]);
  if (!filtersBox || !poolBox || !panelBox) throw new Error("The filter rail, Pool board and panel must render");
  expect(filtersBox.x + filtersBox.width).toBeLessThanOrEqual(poolBox.x);
  expect(poolBox.x + poolBox.width).toBeLessThanOrEqual(panelBox.x);
  await expect(panel.getByRole("button", { name: "Submit Deck", exact: true })).toBeInViewport({ ratio: 1 });

  // Hovering a Pool card inspects it in the panel, with no floating preview.
  const creature = pool.locator("[data-instance-id]")
    .filter({ has: page.getByRole("img", { name: new RegExp(`^(${SPELLS.join("|")})$`) }) }).first();
  const name = await creature.getByRole("img").first().evaluate(
    (image) => image.getAttribute("alt") ?? image.getAttribute("aria-label") ?? "",
  );
  await creature.locator("button").hover({ position: { x: 12, y: 6 } });
  await expect(panel.locator("[data-card-inspector]")).toHaveAttribute("data-card-inspector", name);
  await expect(panel.locator("[data-card-inspector]").getByRole("heading", { name, exact: true })).toBeVisible();
  await expect(page.locator("[data-card-preview]")).toHaveCount(0);

  // A click adds it to the Deck tab's list; a row click returns it.
  await creature.locator("button").click({ position: { x: 12, y: 6 } });
  const row = panel.getByRole("tabpanel").getByRole("button", { name: `Move ${name} to Pool`, exact: true });
  await expect(row).toBeVisible();
  await expect(panel.getByRole("tab", { name: "Deck (1 card)", exact: true })).toHaveAttribute("aria-selected", "true");
  await panel.getByRole("tab", { name: "Stats", exact: true }).click();
  await expect(panel.getByRole("tabpanel").locator("[data-mana-curve]")).toBeVisible();
  await panel.getByRole("tab", { name: "Deck (1 card)", exact: true }).click();
  await row.click();
  await expect(row).toHaveCount(0);

  // The filter rail narrows the Pool board through the engine, by name or by
  // type line, and Reset restores it.
  const before = await pool.locator("[data-instance-id]").count();
  const search = filters.getByRole("searchbox", { name: "Search names, types and rules text" });
  const lands = pool.locator("[data-instance-id]").filter({ has: page.getByRole("img", { name: NONBASIC, exact: true }) });
  for (const query of [NONBASIC, "land"]) {
    await search.fill(query);
    await expect.poll(() => pool.locator("[data-instance-id]").count()).toBeLessThan(before);
    await expect(lands.first()).toBeVisible();
    expect(await lands.count()).toBe(await pool.locator("[data-instance-id]").count());
    await search.fill("");
    await expect.poll(() => pool.locator("[data-instance-id]").count()).toBe(before);
  }
  await search.fill(NONBASIC);
  await expect.poll(() => pool.locator("[data-instance-id]").count()).toBeLessThan(before);
  await filters.getByRole("button", { name: "Reset", exact: true }).click();
  await expect.poll(() => pool.locator("[data-instance-id]").count()).toBe(before);
  const draftPage = page.locator(".shell-content > .menu-scene").filter({ has: inspector });
  expect(await draftPage.evaluate((element) => element.scrollHeight - element.clientHeight)).toBe(0);
});

test.describe("Sealed phone Drawer layout", () => {
  test.use({ viewport: { width: 390, height: 844 }, hasTouch: true, isMobile: true });
  test("taps Pool cards into the Deck drawer and sends one copy back from its rows", async ({ page }) => {
    await startBuilder(page, "Sealed", "touch");
    const choice = page.locator("[data-phone-layout-switch]");
    await expect(choice.getByRole("button", { name: "Tabs", exact: true })).toHaveAttribute("aria-pressed", "true");
    await choice.getByRole("button", { name: "Drawer", exact: true }).tap();
    await expect(choice.getByRole("button", { name: "Drawer", exact: true })).toHaveAttribute("aria-pressed", "true");
    expect(await page.evaluate(() => JSON.parse(
      localStorage.getItem("phase-draft-workspace-preferences") ?? "{}",
    ).phoneBuilderLayout)).toBe("drawer");

    const pool = page.locator('[data-phone-builder-layout="drawer"] [data-zone="sideboard"]');
    const drawer = page.locator("[data-phone-deck-drawer]");
    const bar = drawer.locator("[data-phone-deck-drawer-bar]");
    await expect(pool.locator("[data-board-grid]")).toBeVisible();
    await expect(page.locator('[data-pool-tab]')).toHaveCount(0);
    // Three whole cards to a line.
    const lefts = await pool.locator("[data-board-grid] [data-board-row]").first().locator("[data-instance-id]")
      .evaluateAll((cards) => cards.slice(0, 4).map((card) => Math.round(card.getBoundingClientRect().left)));
    expect(new Set(lefts.slice(0, 3)).size).toBe(3);
    if (lefts.length === 4) expect(lefts[3]).toBe(lefts[0]);
    await expect(bar.getByRole("button", { name: "Submit Deck", exact: true })).toBeInViewport({ ratio: 1 });

    // Taps add the exact copies; the closed bar counts them.
    const tapFirst = async () => {
      const copy = pool.locator("[data-instance-id]").first();
      const id = await copy.getAttribute("data-instance-id");
      await copy.locator("button").first().tap();
      await expect(pool.locator(`[data-instance-id="${id}"]`)).toHaveCount(0);
    };
    await tapFirst();
    await tapFirst();
    await expect(bar.locator("[data-deck-status]")).toContainText("2 / 40 cards");

    // Open: rows with a − each, and the basic-land steppers.
    await bar.getByRole("button", { name: "View deck", exact: true }).tap();
    const sheet = drawer.getByRole("region", { name: "Deck", exact: true });
    await expect(sheet.getByRole("heading", { name: "Deck (2 cards)", exact: true })).toBeVisible();
    await sheet.locator('[data-land-row="Forest"]').getByRole("button", { name: "Add Forest", exact: true }).tap();
    await expect(bar.locator("[data-deck-status]")).toContainText("3 / 40 cards");
    const minus = sheet.getByRole("button", { name: /^Move .+ to Pool$/ }).first();
    await minus.tap();
    await expect(bar.locator("[data-deck-status]")).toContainText("2 / 40 cards");
    await bar.getByRole("button", { name: "Done", exact: true }).tap();
    await expect(drawer).toHaveAttribute("data-phone-deck-drawer", "closed");
  });
});

test("Layout settings opens Settings at the Deck builder section, and the builder follows a choice there", async ({ page }) => {
  await page.setViewportSize({ width: 1440, height: 900 });
  await startBuilder(page, "Sealed", "mouse");
  const control = page.locator("[data-builder-layout-switch]");
  await control.getByRole("button", { name: "Layout settings", exact: true }).click();
  const settings = page.getByRole("dialog", { name: "Settings" });
  const section = settings.locator('[data-settings-section="deck-builder"]');
  await expect(section).toBeInViewport();
  const wide = section.getByRole("group", { name: "Desktop and tablet layout" });
  await expect(wide.getByRole("radio", { name: "Deck rail", exact: true })).toBeChecked();
  await expect(section.getByRole("group", { name: "Phone layout" }).getByRole("radio")).toHaveCount(2);
  await wide.getByRole("radio", { name: "Boards", exact: true }).check();
  // The builder behind the popup follows at once, through the same saved preferences.
  await expect(page.locator('[data-workspace-composition="pool-first"][data-builder-layout="boards"]')).toHaveCount(1);
  expect(await page.evaluate(() => JSON.parse(
    localStorage.getItem("phase-draft-workspace-preferences") ?? "{}",
  ).builderLayout)).toBe("boards");
  await page.keyboard.press("Escape");
  await expect(settings).toHaveCount(0);
  await expect(control.getByRole("button", { name: "Layout", exact: true })).toHaveText("Boards");
});

// R3 / R10 through the real draft WASM: the status, curve and Deck Stats all
// read the engine's one classification of the projected Deck -- virtual basics
// and the drafted nonbasic land alike.
test("Sealed Deck Stats and status agree on the engine's land and spell counts", async ({ page }) => {
  await page.setViewportSize({ width: 1280, height: 720 });
  await startBuilder(page, "Sealed", "mouse");
  const pool = page.locator('[data-workspace-composition="pool-first"] [data-zone="sideboard"]');
  const deck = page.locator('[data-workspace-composition="pool-first"] [data-zone="deck"]');
  const move = async (name: string) => {
    const copy = pool.locator("[data-instance-id]").filter({ has: page.getByRole("img", { name, exact: true }) }).first();
    const copyId = await copy.getAttribute("data-instance-id");
    await copy.locator("button").first().click({ position: { x: 12, y: 6 } });
    await expect(deck.locator(`[data-instance-id="${copyId}"]`)).toBeVisible();
  };
  // Six boosters, each one Evolving Wilds and three of the four commons: the
  // land is always there, and so is at least one creature, but which creatures
  // depends on the seed. Take the first one this pool holds.
  await expect(pool.locator("[data-instance-id]")).toHaveCount(6 * CARDS_PER_BOOSTER);
  let spell: string | undefined;
  for (const name of SPELLS) {
    if (await pool.getByRole("img", { name, exact: true }).count() > 0) {
      spell = name;
      break;
    }
  }
  if (spell === undefined) throw new Error("A Sealed pool of six boosters holds at least one creature");
  const spellCard = CARDS[spell];
  await move(NONBASIC);
  await move(spell);
  await addForests(page, 2);
  await expect(deck.locator("[data-instance-id]")).toHaveCount(4);
  await expect(page.locator("[data-deck-status]")).toContainText("1 spell + 3 lands");
  await page.getByRole("button", { name: "Deck Stats", exact: true }).click();
  const stats = page.getByRole("dialog", { name: "Deck Stats" });
  const row = (label: string) => stats.getByRole("row").filter({ has: page.getByRole("rowheader", { name: label, exact: true }) });
  await expect(row("Land")).toContainText("3");
  await expect(row("Basic Land")).toContainText("2");
  await expect(row("Creature")).toContainText("1");
  // The creature's Oracle cost sets its bucket (CR 202.3: mana value 2 or 3
  // here) and its one colored symbol; the lands add neither.
  await expect(stats.getByRole("meter", { name: `Mana value ${manaValue(spellCard)}` })).toHaveAttribute("aria-valuenow", "1");
  await expect(stats.getByRole("meter", { name: "Mana value 0" })).toHaveAttribute("aria-valuenow", "0");
  const colorRows = stats.locator("table").first().locator("tbody tr");
  await expect(colorRows).toHaveCount(5);
  for (const [index, color] of ["W", "U", "B", "R", "G"].entries()) {
    await expect(colorRows.nth(index).locator("td")).toHaveText([
      spellCard.colors.includes(color) ? "1" : "0",
      color === "G" ? "2" : "0",
    ]);
  }
});

// R3 through the real draft WASM, for the additions the analysis must classify
// itself: a Custom-only cube authorizes a nonbasic land and a spell that no
// drafted card shares a name with, so nothing but the engine's reading of the
// virtual copies can put them in the land count, the curve, the type rows or
// the mana symbols. Leaving either addition out of the analysis fails here.
test("a cube's virtual nonbasic land and spell count in the status, curve and Deck Stats", async ({ page }) => {
  await page.setViewportSize({ width: 1280, height: 720 });
  await serveDraftData(page);
  await page.goto("/draft");
  await page.getByRole("button", { name: /^Cube Draft/ }).click();
  await page.getByLabel("Seats", { exact: true }).fill("2");
  await page.getByLabel("Packs", { exact: true }).fill("1");
  await page.getByLabel("Pack Size", { exact: true }).fill(String(CARDS_PER_BOOSTER));
  await page.getByRole("button", { name: "Deck Addables", exact: true }).click();
  await page.getByRole("option", { name: "Custom only", exact: true }).click();
  await page.getByLabel("Custom Addable Cards", { exact: true }).fill(`${CUSTOM_LAND}\n${CUSTOM_SPELL}`);
  // Two seats, one booster of four cards each, from cards other than the additions.
  await page.getByPlaceholder("1 Lightning Bolt").fill(`4 ${SPELLS[1]}\n4 ${NONBASIC}`);
  await page.getByRole("button", { name: "Start Cube Draft", exact: true }).click();
  await page.getByRole("button", { name: "Start Drafting", exact: true }).click();
  for (let pick = 0; pick < CARDS_PER_BOOSTER; pick += 1) {
    await expect(page.locator("[data-pack-toolbar]")).toContainText(`Pack 1 Pick ${pick + 1}`);
    await page.locator("[data-pack-card-activation]").first().click();
    await page.getByRole("button", { name: "Confirm Pick", exact: true }).click();
  }
  await expect(page.getByRole("button", { name: "Submit Deck", exact: true })).toBeVisible();

  const workspace = page.locator('[data-workspace-composition="pool-first"]');
  const deck = workspace.locator('[data-zone="deck"]');
  for (const name of [CUSTOM_LAND, CUSTOM_SPELL]) {
    await expect(workspace.getByRole("img", { name, exact: true })).toHaveCount(0);
  }
  await expect(deck.locator("[data-instance-id]")).toHaveCount(0);
  // The cube offers a spell, so the picker adds Cards.
  await page.getByRole("button", { name: "Add Cards", exact: true }).click();
  const picker = page.getByRole("dialog", { name: "Add Cards" });
  for (const name of [CUSTOM_LAND, CUSTOM_SPELL]) {
    const add = picker.getByRole("button", { name: `Add ${name}`, exact: true });
    await expect(add).toBeEnabled();
    await add.click();
  }
  await picker.getByRole("button", { name: "Done", exact: true }).click();
  for (const name of [CUSTOM_LAND, CUSTOM_SPELL]) {
    await expect(deck.getByRole("img", { name, exact: true })).toHaveCount(1);
  }
  await expect(deck.locator("[data-instance-id]")).toHaveCount(2);

  await expect(page.locator("[data-deck-status]")).toContainText("1 spell + 1 land");
  await page.getByRole("button", { name: "Deck Stats", exact: true }).click();
  const stats = page.getByRole("dialog", { name: "Deck Stats" });
  const row = (label: string) => stats.getByRole("row").filter({ has: page.getByRole("rowheader", { name: label, exact: true }) });
  await expect(row("Land")).toContainText("1");
  await expect(row("Basic Land")).toContainText("0");
  await expect(row("Creature")).toContainText("1");
  // Walking Corpse costs {1}{B}: mana value 2 (CR 202.3) and one black symbol.
  await expect(stats.getByRole("meter", { name: "Mana value 2" })).toHaveAttribute("aria-valuenow", "1");
  await expect(stats.getByRole("meter", { name: "Mana value 0" })).toHaveAttribute("aria-valuenow", "0");
  const colorRows = stats.locator("table").first().locator("tbody tr");
  await expect(colorRows).toHaveCount(5);
  for (const [index, color] of ["W", "U", "B", "R", "G"].entries()) {
    await expect(colorRows.nth(index).locator("th")).toContainText(color);
    await expect(colorRows.nth(index).locator("td")).toHaveText([color === "B" ? "1" : "0", "0"]);
  }
});

// The Lands picker through the real draft WASM: a Custom-only cube authorizes
// Island alone, so the drafted Forest's row can only come from the engine's
// Deck counts, and its pips from the engine's reading of the drafted Bear.
test("the Lands picker counts a drafted Forest a cube does not let the player add, beside the Deck's green pips", async ({ page }) => {
  await page.setViewportSize({ width: 1280, height: 720 });
  await serveDraftData(page);
  await page.goto("/draft");
  await page.getByRole("button", { name: /^Cube Draft/ }).click();
  await page.getByLabel("Seats", { exact: true }).fill("2");
  await page.getByLabel("Packs", { exact: true }).fill("1");
  await page.getByLabel("Pack Size", { exact: true }).fill(String(CARDS_PER_BOOSTER));
  await page.getByRole("button", { name: "Deck Addables", exact: true }).click();
  await page.getByRole("option", { name: "Custom only", exact: true }).click();
  await page.getByLabel("Custom Addable Cards", { exact: true }).fill("Island");
  const bear = "Grizzly Bears";
  await page.getByPlaceholder("1 Lightning Bolt").fill(`4 ${bear}\n4 Forest`);
  await page.getByRole("button", { name: "Start Cube Draft", exact: true }).click();
  await page.getByRole("button", { name: "Start Drafting", exact: true }).click();
  // Take whichever of the two cards is still missing: however the eight cards
  // fall into the two packs, four picks reach both.
  const missing = new Set(["Forest", bear]);
  for (let pick = 0; pick < CARDS_PER_BOOSTER; pick += 1) {
    await expect(page.locator("[data-pack-toolbar]")).toContainText(`Pack 1 Pick ${pick + 1}`);
    const cards = page.locator("[data-pack-card-activation]");
    await expect(cards.first()).toBeVisible();
    let choice = cards.first();
    for (const name of missing) {
      const wanted = cards.and(page.getByRole("button", { name, exact: true }));
      if (await wanted.count() === 0) continue;
      choice = wanted.first();
      missing.delete(name);
      break;
    }
    await choice.click();
    await page.getByRole("button", { name: "Confirm Pick", exact: true }).click();
  }
  expect([...missing]).toEqual([]);
  await expect(page.getByRole("button", { name: "Submit Deck", exact: true })).toBeVisible();

  const workspace = page.locator('[data-workspace-composition="pool-first"]');
  const deck = workspace.locator('[data-zone="deck"]');
  for (const name of ["Forest", bear]) {
    await workspace.locator('[data-zone="sideboard"] [data-instance-id]')
      .filter({ has: page.getByRole("img", { name, exact: true }) }).first()
      .locator("button").first().click({ position: { x: 12, y: 6 } });
    await expect(deck.getByRole("img", { name, exact: true })).toHaveCount(1);
  }

  await page.getByRole("button", { name: "Add Lands", exact: true }).click();
  const picker = page.getByRole("dialog", { name: "Add Lands" });
  await expect(picker.locator("[data-land-row]")).toHaveCount(2);
  // Grizzly Bears costs {1}{G}: one green symbol, and no blue one.
  await expect(picker.locator('[data-land-pips="Forest"] [data-land-pip="4"]')).toHaveText("Green G1");
  await expect(picker.locator('[data-land-pips="Forest"]')).toMatchAriaSnapshot("- text: Green 1");
  await expect(picker.locator('[data-land-pips="Island"] [data-land-pip="1"]')).toHaveText("Blue U0");
  await expect(picker.locator('[data-land-pips="Island"]')).toMatchAriaSnapshot("- text: Blue 0");
  await expect(picker.locator('[data-land-count="Forest"]')).toHaveText("1");
  await expect(picker.locator('[data-land-count="Island"]')).toHaveText("0");
  await expect(picker.getByRole("button", { name: "Add Forest", exact: true })).toBeDisabled();
  await picker.getByRole("button", { name: "Add Island", exact: true }).click();
  await expect(picker.locator('[data-land-count="Island"]')).toHaveText("1");
  await picker.getByRole("button", { name: "Remove Forest", exact: true }).click();
  await expect(picker.locator('[data-land-row="Forest"]')).toHaveCount(0);
  await expect(deck.getByRole("img", { name: "Forest", exact: true })).toHaveCount(0);
  await expect(deck.locator("[data-instance-id]")).toHaveCount(2);
});

for (const mode of ["Sealed", "Quick Draft"] as const) {
  test(`${mode} builds from an empty desktop Deck by exact copy`, async ({ page }) => {
    await page.setViewportSize({ width: 1280, height: 720 });
    await startBuilder(page, mode, "mouse");
    const pool = page.locator('[data-workspace-composition="pool-first"] [data-zone="sideboard"]');
    const deck = page.locator('[data-workspace-composition="pool-first"] [data-zone="deck"]');
    const submit = page.getByRole("button", { name: "Submit Deck", exact: true });
    const deckStatus = page.locator("[data-deck-status]");
    const draftPage = page.locator(".shell-content > .menu-scene").filter({ has: submit });
    const expectFooterInViewport = async (count: number) => {
      await expect(deckStatus).toContainText(`${count} / 40 cards`);
      await expect(deckStatus).toBeInViewport({ ratio: 1 });
      await expect(submit).toBeInViewport({ ratio: 1 });
      expect(await draftPage.evaluate((element) => element.scrollHeight - element.clientHeight)).toBe(0);
      expect(await page.evaluate(() => window.scrollY)).toBe(0);
    };
    const card = pool.locator("[data-instance-id]").first();
    await expect(card).toBeVisible();
    const id = await card.getAttribute("data-instance-id");
    const exact = `[data-instance-id="${id}"]`;
    await expect(deck.locator("[data-instance-id]")).toHaveCount(0);
    await expectFooterInViewport(0);
    await drag(page, pool.locator(exact), deck.locator("[data-card-area]").first());
    await expect(deck.locator(exact)).toBeVisible();
    await drag(page, deck.locator(exact), pool.locator("[data-card-area]").first());
    await expect(pool.locator(exact)).toBeVisible();
    // The drop decides where the copy lands in the Pool, so address it exactly.
    await pool.locator(exact).locator("button").click({ position: { x: 12, y: 6 } });
    await expect(deck.locator(exact)).toBeVisible();
    await deck.locator(exact).locator("button").click({ position: { x: 12, y: 6 } });
    await expect(pool.locator(exact)).toBeVisible();
    // Three distinct physical copies of any type: the Quick Draft pool only
    // guarantees one land and one spell.
    const addFirstPoolCopy = async () => {
      const copy = pool.locator("[data-instance-id]").first();
      const copyId = await copy.getAttribute("data-instance-id");
      await copy.locator("button").click({ position: { x: 12, y: 6 } });
      await expect(deck.locator(`[data-instance-id="${copyId}"]`)).toBeVisible();
      await expect(pool.locator(`[data-instance-id="${copyId}"]`)).toHaveCount(0);
      return copyId;
    };
    const firstCopyId = await addFirstPoolCopy();
    if (mode === "Sealed") {
      await page.getByRole("button", { name: "Clear deck", exact: true }).click();
      await expect(deck.locator("[data-instance-id]")).toHaveCount(0);
      await page.getByRole("button", { name: "Undo", exact: true }).click();
      await expect(deck.locator(`[data-instance-id="${firstCopyId}"]`)).toBeVisible();
    }
    const copyIds = new Set([firstCopyId, await addFirstPoolCopy(), await addFirstPoolCopy()]);
    expect(copyIds.size).toBe(3);
    await expect(deck.locator("[data-instance-id]")).toHaveCount(3);
    await addForests(page, 36);
    await expectFooterInViewport(39);
    await expect(submit).toBeDisabled();
    await addForests(page, 1);
    await expect(submit).toBeEnabled();
    await submit.click();
    await expect(page.getByRole("button", { name: /^Full Run/ })).toBeVisible();
  });

  test.describe(`${mode} touch builder`, () => {
    test.use({ viewport: { width: 390, height: 844 }, hasTouch: true, isMobile: true });
    test("moves the nonbasic land and counts each basic copy in the Deck tab", async ({ page }) => {
      await startBuilder(page, mode, "touch");
      const poolTab = page.locator('[data-pool-tab="sideboard"]');
      const deckTab = page.locator('[data-pool-tab="deck"]');
      const dock = page.locator("[data-mobile-builder-submit-dock]");
      await expect(poolTab).toHaveAttribute("aria-selected", "true");
      await expect(deckTab).toHaveText("Deck (0)");
      const addLand = page.getByRole("button", { name: `Move ${NONBASIC} to Deck`, exact: true }).first();
      const id = await addLand.locator("..").getAttribute("data-instance-id");
      await addLand.tap();
      await deckTab.tap();
      const exact = page.locator(`[data-instance-id="${id}"]`);
      await expect(exact).toBeVisible();
      await exact.getByRole("button", { name: `Move ${NONBASIC} to Pool`, exact: true }).tap();
      await expect(deckTab).toHaveText("Deck (0)");
      await poolTab.tap();
      await exact.getByRole("button", { name: `Move ${NONBASIC} to Deck`, exact: true }).tap();
      const addSpell = page.getByRole("button", { name: /^Move (Walking Corpse|Grizzly Bears|Wind Drake|Silvercoat Lion) to Deck$/ }).first();
      await addSpell.tap();
      await deckTab.tap();
      // The two physical copies contribute one land and one spell.
      await addForests(page, 37);
      const forest = page.locator('[data-land-row="Forest"]');
      const submit = dock.getByRole("button", { name: "Submit Deck" });
      await expect(dock).toContainText("39 / 40 cards");
      await expect(dock).toContainText("1 spell + 38 lands");
      await expect(dock).toContainText("1 more needed");
      await expect(submit).toBeDisabled();
      await forest.getByRole("button", { name: "Add Forest" }).tap();
      await expect(forest).toContainText("38");
      await expect(page.getByText("Basic lands (38)")).toBeVisible();
      await expect(dock).toContainText("40 / 40 cards");
      await expect(dock).toContainText("1 spell + 39 lands");
      await expect(dock).toContainText("ready to submit");
      // Review F6: the Deck tab counts the whole zone, basics included.
      await expect(deckTab).toHaveText("Deck (40)");
      await expect(submit).toBeEnabled();
      await forest.getByRole("button", { name: "Remove Forest" }).tap();
      await expect(forest).toContainText("37");
      await expect(deckTab).toHaveText("Deck (39)");
      await expect(dock).toContainText("1 spell + 38 lands");
      await expect(submit).toBeDisabled();
      await forest.getByRole("button", { name: "Add Forest" }).tap();
      expect(await page.evaluate(() => document.documentElement.scrollWidth)).toBeLessThanOrEqual(390);
      await submit.tap();
      await expect(page.getByRole("button", { name: /^Full Run/ })).toBeVisible();
    });
  });
}

for (const { orientation, viewport } of [
  { orientation: "portrait", viewport: { width: 768, height: 1024 } },
  { orientation: "landscape", viewport: { width: 1024, height: 768 } },
] as const) {
  test.describe(`Sealed tablet ${orientation}`, () => {
    test.use({ viewport, hasTouch: true, isMobile: true });
    test("shows the updated Deck count without scrolling", async ({ page }) => {
      await startBuilder(page, "Sealed", "touch");
      const builder = page.locator(`[data-responsive-builder-layout="tablet-${orientation}"]`);
      const pool = builder.locator('[data-zone="sideboard"]');
      const deck = builder.locator('[data-zone="deck"]');
      const count = (cards: number) => orientation === "portrait"
        ? builder.getByRole("button", { name: `Deck ${cards}`, exact: true })
        : builder.getByRole("heading", { name: `Deck (${cards} ${cards === 1 ? "card" : "cards"})`, exact: true });

      await expect(count(0)).toBeInViewport({ ratio: 1 });
      if (orientation === "portrait") await expect(count(0)).toHaveAttribute("aria-expanded", "false");
      const card = pool.locator("[data-instance-id]").first();
      const id = await card.getAttribute("data-instance-id");
      const activation = card.locator(":scope > button");
      // Use the exposed top edge of a card in a stack, without scrolling the Pool.
      const box = await activation.boundingBox();
      if (!box) throw new Error("Missing tablet Pool card");
      await page.touchscreen.tap(box.x + 12, box.y + 6);
      await expect(count(1)).toBeInViewport({ ratio: 1 });
      if (orientation === "portrait") await expect(count(1)).toHaveAttribute("aria-expanded", "true");
      await expect(deck.locator(`[data-instance-id="${id}"]`)).toBeVisible();
    });
  });
}

for (const viewport of [{ width: 320, height: 700 }, { width: 390, height: 844 }]) {
  test.describe(`phone pod draft at ${viewport.width}px`, () => {
    test.use({ viewport, hasTouch: true, isMobile: true });

    test("host chrome and pick dock each own their touch targets", async ({ page }) => {
      await serveDraftData(page);
      // The local host and bot seats run the real draft. Stub the signaling
      // handshake so the test doesn't depend on a public PeerJS server.
      await page.routeWebSocket(/peerjs/, (socket) => {
        socket.send(JSON.stringify({ type: "OPEN" }));
        socket.onMessage(() => {});
      });
      await page.route("**/turn-credentials", (route) => route.fulfill({
        headers: { "access-control-allow-origin": "*" },
        json: { iceServers: [{ urls: "turn:proof.invalid:3478", username: "proof", credential: "proof" }] },
      }));
      await page.goto("/draft-pod");
      await page.getByRole("button", { name: /^Host a Pod/ }).tap();
      await page.getByPlaceholder("Enter your name...").fill("Draft host");
      // The default eight-seat pod exceeds the listing limit and hosts by room code.
      await expect(page.getByRole("checkbox", { name: "List in lobby" })).toBeDisabled();
      await page.getByRole("button", { name: `Add a pack of ${SET_NAME}` }).tap();
      await page.getByRole("button", { name: "Create Pod", exact: true }).tap();
      await expect(page.getByRole("checkbox", { name: "Fill empty seats with bots" })).toBeChecked();
      await page.getByRole("button", { name: "Start Draft", exact: true }).tap();
      // The pod shows the same draft intro as Quick Draft before the first pack.
      await page.getByRole("button", { name: "Start Drafting", exact: true }).tap();

      const top = page.locator("[data-shell-top-row]");
      await page.locator("[data-pack-card-activation]").first().tap();
      const dock = page.locator("[data-mobile-pick-dock]");
      await expect(top.getByRole("button", { name: "Enter fullscreen" })).toBeVisible();
      const targets = [
        top.getByRole("link", { name: "Home", exact: true }),
        top.getByRole("button", { name: "Pod Draft in Progress" }),
        top.getByRole("button", { name: "Pause Draft", exact: true }),
        top.getByRole("button", { name: "End Draft", exact: true }),
        top.getByRole("button", { name: "Enter fullscreen" }),
        dock.getByRole("button", { name: "Pool", exact: true }),
        dock.getByRole("button", { name: "Deck", exact: true }),
      ];
      for (const target of targets) {
        await expect(target).toBeEnabled();
        await expect.poll(() => target.evaluate((element) => {
          const { left, top, width, height } = element.getBoundingClientRect();
          return [0.1, 0.5, 0.9].every((x) => [0.1, 0.5, 0.9].every((y) =>
            element.contains(document.elementFromPoint(left + x * width, top + y * height)),
          ));
        })).toBe(true);
      }
    });
  });
}
