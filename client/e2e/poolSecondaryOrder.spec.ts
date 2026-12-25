/// <reference lib="dom" />
import { expect, test, type Locator, type Page } from "@playwright/test";

const SET_CODE = "TST";
const SET_NAME = "Pool Order Set";
const CARDS = [
  { name: "Aster Golem", color: "U", shard: "Blue", cmc: 5, type: "Creature" },
  { name: "Zephyr Spark", color: "U", shard: "Blue", cmc: 1, type: "Instant" },
  { name: "Crimson Guard", color: "R", shard: "Red", cmc: 3, type: "Creature" },
] as const;
const [high, low, red] = CARDS;
const BASICS = ["Plains", "Island", "Swamp", "Mountain", "Forest"];

// Each booster contains one of every card. Serve the fixture catalogs locally;
// the production client still starts the event and projects the pool in WASM.
async function serveDraftData(page: Page): Promise<void> {
  const sheets = Object.fromEntries(CARDS.map((card, index) => [String(index), {
    cards: [{
      name: card.name, set_code: SET_CODE, collector_number: String(index + 1),
      rarity: "common", weight: 1, colors: [card.color], cmc: card.cmc, type_line: card.type,
    }],
    total_weight: 1,
    foil: false,
    balance_colors: false,
  }]));
  await page.route("**/draft-pools.json", (route) => route.fulfill({ json: {
    tst: {
      code: SET_CODE, name: SET_NAME, release_date: null, prints: [], basic_lands: [], sheets,
      pack_variants: [{
        weight: 1, contents: Object.keys(sheets).map((sheet) => ({
          slot: sheet, count: 1, choices: [{ sheet, weight: 1 }],
        })),
      }],
      pack_variants_total_weight: 1,
    },
  } }));
  await page.route("**/card-data.json", (route) => route.fulfill({ json: Object.fromEntries(
    [...CARDS.map((card) => card.name), ...BASICS].map((name) => {
      const card = CARDS.find((entry) => entry.name === name);
      const creature = card?.type === "Creature";
      return [name.toLowerCase(), {
        name,
        mana_cost: card ? { type: "Cost", shards: [card.shard], generic: card.cmc - 1 } : { type: "NoCost" },
        card_type: { supertypes: card ? [] : ["Basic"], core_types: [card?.type ?? "Land"], subtypes: [] },
        power: creature ? "1" : null, toughness: creature ? "1" : null,
        loyalty: null, defense: null, oracle_text: null,
        abilities: [], triggers: [], static_abilities: [], replacements: [], keywords: [],
        bracket_signals: { game_changer: false, mass_land_denial: false, extra_turn: false, efficient_tutor: false },
      }];
    }),
  ) }));
  for (const file of ["scryfall-data", "scryfall-sets", "scryfall-printings", "scryfall-printings-singletons"]) {
    await page.route(`**/${file}.json`, (route) => route.fulfill({ json: {} }));
  }
}

async function startSealed(page: Page): Promise<void> {
  await page.getByRole("button", { name: /^Sealed/ }).click();
  await page.getByRole("button", { name: `Add a pack of ${SET_NAME}` }).click();
  await page.getByRole("button", { name: `Fill the remaining 5 packs with ${SET_NAME}` }).click();
  await page.getByRole("button", { name: "Start Sealed", exact: true }).click();
  await page.getByRole("button", { name: "Open all packs", exact: true }).click();
  await page.getByRole("button", { name: "View your pool", exact: true }).click();
  await page.getByRole("button", { name: "Build deck", exact: true }).click();
}

async function startQuickDraft(page: Page): Promise<void> {
  await page.getByRole("button", { name: /^Quick Draft/ }).click();
  await page.getByRole("button", { name: `Add a pack of ${SET_NAME}` }).click();
  await page.getByRole("button", { name: "Start Draft", exact: true }).click();
  await page.getByRole("button", { name: "Start Drafting", exact: true }).click();

  const activation = page.locator("[data-pack-card-activation]");
  for (const [round, card] of CARDS.entries()) {
    for (let pick = 1; pick <= CARDS.length; pick++) {
      await expect(page.locator("[data-pack-toolbar]").getByText(
        `Pack ${round + 1} Pick ${pick}`, { exact: true },
      )).toBeVisible();
      // Pick one different card first each round, from the unopened booster.
      // Later picks may depend on what the bots took from the other boosters.
      const chosen = pick === 1
        ? activation.and(page.getByRole("button", { name: card.name, exact: true }))
        : activation.first();
      await chosen.click();
      await page.getByRole("button", { name: "Confirm Pick", exact: true }).click();
    }
  }
}

function inspect(board: Locator, name: string): Locator {
  return board.getByRole("button", { name: `Inspect ${name}`, exact: true });
}

function column(board: Locator, index: number): Locator {
  return board.locator(`[data-board-column="${index}"]`);
}

function cardLabels(stack: Locator): Promise<(string | null)[]> {
  return stack.locator("[data-instance-id] > button").evaluateAll(
    (cards) => cards.map((card) => card.getAttribute("aria-label")),
  );
}

function placement(board: Locator) {
  return board.locator("[data-board-row]").evaluateAll((rows) => rows.map((row) => ({
    column: row.closest("[data-board-column]")?.getAttribute("data-board-column"),
    row: row.getAttribute("data-board-row"),
    ids: Array.from(row.querySelectorAll("[data-instance-id]"), (card) => card.getAttribute("data-instance-id")),
  })));
}

async function chooseOrder(page: Page, board: Locator, label: string, choice: string): Promise<void> {
  const select = board.getByRole("button", { name: label, exact: true });
  await select.click();
  await page.getByRole("option", { name: choice, exact: true }).click();
  // Preferences update when the asynchronous engine ordering has committed.
  await expect(select).toHaveText(choice);
}

// Every drafted or opened copy starts in the Pool, whose board carries the
// grouping, the secondary order and the filters.
async function verifyPoolBoard(page: Page, total: number) {
  await expect(page.getByRole("button", { name: "Submit Deck", exact: true })).toBeVisible();
  const pool = page.locator('[data-workspace-composition="pool-first"] section[data-zone="sideboard"]');
  await expect(pool.locator("[data-board-row] [data-instance-id]")).toHaveCount(total);
  await expect(page.locator('[data-workspace-composition="pool-first"] section[data-zone="deck"] [data-instance-id]'))
    .toHaveCount(0);
  for (const card of CARDS) await expect(inspect(pool, card.name).first()).toBeVisible();
  const highCount = await inspect(pool, high.name).count();
  const lowCount = await inspect(pool, low.name).count();
  const redCount = await inspect(pool, red.name).count();
  const stacks = {
    high: Array<string>(highCount).fill(`Inspect ${high.name}`),
    low: Array<string>(lowCount).fill(`Inspect ${low.name}`),
    red: Array<string>(redCount).fill(`Inspect ${red.name}`),
  };

  await chooseOrder(page, pool, "Group by", "Type");
  await expect.poll(() => cardLabels(column(pool, 0))).toEqual([...stacks.red, ...stacks.high]);
  await chooseOrder(page, pool, "Then order by", "Name");
  await chooseOrder(page, pool, "Group by", "Color");
  await expect.poll(() => cardLabels(column(pool, 0))).toEqual([...stacks.high, ...stacks.low]);
  await chooseOrder(page, pool, "Then order by", "Mana value");
  await expect.poll(() => cardLabels(column(pool, 0))).toEqual([...stacks.low, ...stacks.high]);

  await pool.getByRole("button", { name: "Swap grouping and order", exact: true }).click();
  const group = pool.getByRole("button", { name: "Group by", exact: true });
  const order = pool.getByRole("button", { name: "Then order by", exact: true });
  await expect(group).toHaveText("Mana value");
  await expect(order).toHaveText("Color");
  await expect.poll(() => cardLabels(column(pool, 5))).toEqual(stacks.high);

  // Put a card in a different column from its calculated home. A re-layout
  // triggered by clearing filters would send it back to the mana value 1 column.
  await inspect(column(pool, 1), low.name).first().press("Control+ArrowRight");
  await expect(inspect(column(pool, 2), low.name)).toHaveCount(1);
  const before = await placement(pool);
  await pool.getByRole("button", { name: "Filters", exact: true }).click();
  const filters = pool.getByRole("group", { name: "Filters", exact: true });
  const count = (shown: number) => filters.getByText(`Showing ${shown} of ${total}`, { exact: true });
  const blue = filters.getByRole("button", { name: "Blue", exact: true });
  const creatures = filters.getByRole("button", { name: "Creature", exact: true });
  const minimum = filters.getByRole("combobox", { name: "Minimum mana value" });

  await creatures.click();
  await expect(count(highCount + redCount)).toBeVisible();
  await expect(inspect(pool, low.name)).toHaveCount(0);
  await creatures.click();
  await expect(count(total)).toBeVisible();
  await blue.click();
  await expect(count(highCount + lowCount)).toBeVisible();
  await expect(inspect(pool, red.name)).toHaveCount(0);
  await minimum.selectOption("5");
  await expect(count(highCount)).toBeVisible();
  await expect(inspect(pool, low.name)).toHaveCount(0);
  await creatures.click();
  await expect(creatures).toHaveAttribute("aria-pressed", "true");
  await expect(inspect(pool, high.name)).toHaveCount(highCount);

  await minimum.selectOption("0");
  await creatures.click();
  await blue.click();
  await expect(count(total)).toBeVisible();
  await expect.poll(() => placement(pool)).toEqual(before);

  await filters.getByRole("button", { name: "Reset", exact: true }).click();
  await expect(group).toHaveText("Color");
  await expect(order).toHaveText("Mana value");
  await expect.poll(() => cardLabels(column(pool, 0))).toEqual([...stacks.low, ...stacks.high]);
  await pool.getByRole("button", { name: "Filters", exact: true }).click();
  await expect(filters).toHaveCount(0);
  return { highCount, lowCount };
}

test("Sealed deckbuilding orders and filters physical pool cards in WASM", { tag: "@smoke" }, async ({ page }) => {
  await page.setViewportSize({ width: 1440, height: 1000 });
  await serveDraftData(page);
  await page.goto("/draft");
  await startSealed(page);
  const { highCount, lowCount } = await verifyPoolBoard(page, 6 * CARDS.length);

  // Commit Name order on the desktop board. The engine's Color groups list
  // Zephyr Spark (mana value 1) before Aster Golem (5), so the phone list shows
  // Aster Golem first only if it restores the committed order.
  const board = page.locator('[data-workspace-composition="pool-first"] section[data-zone="sideboard"]');
  await chooseOrder(page, board, "Then order by", "Name");

  // The phone builder's Pool tab carries the Pool's grouping, order and filters.
  await page.setViewportSize({ width: 390, height: 844 });
  const pool = page.getByRole("region", { name: "Card pool", exact: true });
  await expect(pool.getByRole("tab", { name: /^Pool/ })).toHaveAttribute("aria-selected", "true");
  const names = pool.locator("[data-instance-id] > button:first-child");
  const blueCards = names.filter({ hasText: /^(Aster Golem|Zephyr Spark)$/ });
  await expect(blueCards).toHaveText([
    ...Array<string>(highCount).fill(high.name), ...Array<string>(lowCount).fill(low.name),
  ]);
  await pool.getByRole("button", { name: "Group by", exact: true }).click();
  const dialog = page.getByRole("dialog", { name: "Group by", exact: true });
  await expect(dialog.getByRole("group", { name: "Group by" }).getByRole("button", { name: "Color", exact: true }))
    .toHaveAttribute("aria-pressed", "true");
  await expect(dialog.getByRole("group", { name: "Then order by" }).getByRole("button", { name: "Name", exact: true }))
    .toHaveAttribute("aria-pressed", "true");
  await dialog.getByRole("group", { name: "Then order by" })
    .getByRole("button", { name: "Mana value", exact: true }).click();
  await expect(blueCards).toHaveText([
    ...Array<string>(lowCount).fill(low.name), ...Array<string>(highCount).fill(high.name),
  ]);

  await pool.getByRole("button", { name: "Filters", exact: true }).click();
  const filters = pool.getByRole("group", { name: "Filters", exact: true });
  await filters.getByRole("button", { name: "Instant", exact: true }).click();
  await expect(filters.getByText(`Showing ${lowCount} of ${6 * CARDS.length}`, { exact: true })).toBeVisible();
  await expect(names).toHaveText(Array<string>(lowCount).fill(low.name));

  // Leave the Pool on Name, so a Deck tab sharing the Pool's order would show Name.
  await pool.getByRole("button", { name: "Group by", exact: true }).click();
  await dialog.getByRole("group", { name: "Then order by" }).getByRole("button", { name: "Name", exact: true }).click();
  await pool.getByRole("button", { name: "Group by", exact: true }).click();
  await expect(dialog.getByRole("group", { name: "Then order by" }).getByRole("button", { name: "Name", exact: true }))
    .toHaveAttribute("aria-pressed", "true");
  await page.keyboard.press("Escape");
  await expect(dialog).toHaveCount(0);

  // The Deck tab keeps its own grouping and has no Pool filters.
  await pool.getByRole("tab", { name: /^Deck/ }).click();
  await expect(pool.getByRole("button", { name: "Filters", exact: true })).toHaveCount(0);
  await pool.getByRole("button", { name: "Group by", exact: true }).click();
  await expect(page.getByRole("dialog", { name: "Group by", exact: true })
    .getByRole("group", { name: "Then order by" }).getByRole("button", { name: "Mana value", exact: true }))
    .toHaveAttribute("aria-pressed", "true");
});

test("Quick Draft deckbuilding orders and filters physical pool cards in WASM", async ({ page }) => {
  await page.setViewportSize({ width: 1440, height: 1000 });
  await serveDraftData(page);
  await page.goto("/draft");
  await startQuickDraft(page);
  await verifyPoolBoard(page, 3 * CARDS.length);
});
