import { expect, test, type Locator, type Page } from "@playwright/test";

/**
 * The desktop drafting screen, in a browser on the built client and the real
 * draft engine: a 15-card booster shows whole in two rows with the workspace
 * still on screen beneath it, picks land on the Pool's card board, and the
 * summary beside it counts them as the engine classifies them. On a tablet the
 * Pool opens beside the Deck, and both stay in reach.
 */

const SET_CODE = "TST";
const SET_NAME = "Proof Set";
const CARDS_PER_BOOSTER = 15;
const COLOR_LETTER = { White: "W", Blue: "U", Black: "B", Red: "R", Green: "G" } as const;
type Color = keyof typeof COLOR_LETTER;

interface Card {
  name: string;
  /** Generic mana, or null for a land's absent mana cost. */
  generic: number | null;
  shards: Color[];
  coreTypes: string[];
  subtypes: string[];
}
const card = (name: string, generic: number | null, shards: Color[], coreTypes: string[], subtypes: string[] = []): Card => (
  { name, generic, shards, coreTypes, subtypes }
);
/** Exactly one booster of cards, so every pack shows each of them once. */
const CARDS: Card[] = [
  card("Walking Corpse", 1, ["Black"], ["Creature"], ["Zombie"]),
  card("Grizzly Bears", 1, ["Green"], ["Creature"], ["Bear"]),
  card("Wind Drake", 2, ["Blue"], ["Creature"], ["Drake"]),
  card("Silvercoat Lion", 1, ["White"], ["Creature"], ["Cat"]),
  card("Craw Wurm", 4, ["Green", "Green"], ["Creature"], ["Wurm"]),
  card("Air Elemental", 3, ["Blue", "Blue"], ["Creature"], ["Elemental"]),
  card("Hill Giant", 3, ["Red"], ["Creature"], ["Giant"]),
  card("Serra Angel", 3, ["White", "White"], ["Creature"], ["Angel"]),
  card("Ornithopter", 0, [], ["Artifact", "Creature"], ["Thopter"]),
  card("Shock", 0, ["Red"], ["Instant"]),
  card("Murder", 1, ["Black", "Black"], ["Instant"]),
  card("Naturalize", 1, ["Green"], ["Instant"]),
  card("Divination", 2, ["Blue"], ["Sorcery"]),
  card("Pacifism", 1, ["White"], ["Enchantment"], ["Aura"]),
  card("Evolving Wilds", null, [], ["Land"]),
];
const colors = ({ shards }: Card) => [...new Set(shards.map((shard) => COLOR_LETTER[shard]))];
/** CR 202.3: mana value is the total amount of mana in the cost. */
const manaValue = ({ generic, shards }: Card) => (generic ?? 0) + shards.length;

function draftPools(): Record<string, unknown> {
  return {
    [SET_CODE.toLowerCase()]: {
      code: SET_CODE,
      name: SET_NAME,
      release_date: null,
      pack_variants: [{
        contents: [{ slot: "common", count: CARDS_PER_BOOSTER, choices: [{ sheet: "common", weight: 1 }] }],
        weight: 1,
      }],
      pack_variants_total_weight: 1,
      sheets: {
        common: {
          cards: CARDS.map((entry, index) => ({
            name: entry.name, set_code: SET_CODE, collector_number: String(index + 1), rarity: "common", weight: 1,
            colors: colors(entry), cmc: manaValue(entry),
            type_line: entry.coreTypes.join(" ") + (entry.subtypes.length > 0 ? ` — ${entry.subtypes.join(" ")}` : ""),
          })),
          total_weight: CARDS.length,
          foil: false,
          balance_colors: false,
        },
      },
      prints: [],
      basic_lands: [],
    },
  };
}

function cardDatabase(): Record<string, unknown> {
  return Object.fromEntries(CARDS.map((entry) => {
    const creature = entry.coreTypes.includes("Creature");
    return [entry.name.toLowerCase(), {
      name: entry.name,
      mana_cost: entry.generic === null
        ? { type: "NoCost" }
        : { type: "Cost", generic: entry.generic, shards: entry.shards },
      card_type: { supertypes: [], core_types: entry.coreTypes, subtypes: entry.subtypes },
      power: creature ? { type: "Fixed", value: 2 } : null,
      toughness: creature ? { type: "Fixed", value: 2 } : null,
      loyalty: null,
      defense: null,
      oracle_text: null,
      abilities: [],
      triggers: [],
      static_abilities: [],
      replacements: [],
      keywords: [],
      bracket_signals: { game_changer: false, mass_land_denial: false, extra_turn: false, efficient_tutor: false },
    }];
  }));
}

async function startDraft(page: Page): Promise<void> {
  await page.route("**/draft-pools.json", (route) => route.fulfill({ json: draftPools() }));
  await page.route("**/scryfall-sets.json", (route) => route.fulfill({ json: {} }));
  await page.route("**/card-data.json", (route) => route.fulfill({ json: cardDatabase() }));
  await page.goto("/draft");
  await page.getByRole("button", { name: /^Quick Draft/ }).click();
  await page.getByRole("button", { name: `Add a pack of ${SET_NAME}` }).click();
  await page.getByRole("button", { name: "Start Draft", exact: true }).click();
  await page.getByRole("button", { name: "Start Drafting", exact: true }).click();
  await expect(page.locator("[data-pack-card-activation]")).toHaveCount(CARDS_PER_BOOSTER);
}

const packCard = (page: Page, name: string) => (
  page.locator("[data-pack-card-activation]").and(page.getByRole("button", { name, exact: true }))
);

/** The pack's first card that is not `picked`: a passed pack may hold another copy of it. */
const otherPackCard = (page: Page, picked: string) => (
  page.locator("[data-pack-card-activation]")
    .and(page.getByRole("button", { name: new RegExp(`^(?!${picked}$)`) }))
    .first()
);

async function centerOf(locator: Locator): Promise<{ x: number; y: number }> {
  const box = await locator.boundingBox();
  if (box === null) throw new Error("Expected a rendered element");
  return { x: box.x + box.width / 2, y: box.y + box.height / 2 };
}

for (const viewport of [{ width: 1440, height: 900 }, { width: 1280, height: 720 }, { width: 1920, height: 1080 }]) {
  test(`a 15-card booster fits two rows above the visible Pool at ${viewport.width}x${viewport.height}`, async ({ page }) => {
    await page.setViewportSize(viewport);
    await startDraft(page);

    const cards = page.locator("[data-pack-card-activation]");
    const rowTops = await cards.evaluateAll((elements) => (
      [...new Set(elements.map((element) => Math.round(element.getBoundingClientRect().top)))]
    ));
    expect(rowTops).toHaveLength(2);
    // The whole booster, the Pool's heading and the picks summary, unscrolled.
    for (const inView of await cards.all()) await expect(inView).toBeInViewport({ ratio: 1 });
    await expect(page.getByRole("heading", { name: "Pool (0 cards)" })).toBeInViewport({ ratio: 1 });
    await expect(page.locator("[data-draft-picks-summary]")).toBeInViewport({ ratio: 1 });
  });
}

test("with larger text the picks summary cuts off no curve bucket or color count", async ({ page }) => {
  await page.setViewportSize({ width: 1280, height: 720 });
  await startDraft(page);
  await page.addStyleTag({ content: "html { font-size: 24px; }" });
  const summary = page.locator("[data-draft-picks-summary]");
  const parts = summary.locator("[data-mana-curve-meter], [data-picks-color]");
  await expect(parts).toHaveCount(12);
  // The workspace clips what overflows it, so each part must lie inside the summary and the workspace.
  const cutOff = await parts.evaluateAll((elements) => elements.filter((element) => {
    const part = element.getBoundingClientRect();
    return ["[data-draft-picks-summary]", "[data-responsive-workspace-layout]"].some((container) => {
      const box = element.closest(container)!.getBoundingClientRect();
      return part.left < box.left - 0.5 || part.right > box.right + 0.5;
    });
  }).map((element) => element.getAttribute("data-mana-curve-meter") ?? element.getAttribute("data-picks-color")));
  expect(cutOff).toEqual([]);
});

test("confirmed picks land on the Pool board and the summary counts them", async ({ page }) => {
  await page.setViewportSize({ width: 1440, height: 900 });
  await startDraft(page);
  const pool = page.locator('[data-workspace-composition="pool-first"] > [data-zone="sideboard"]');
  const summary = page.locator("[data-draft-picks-summary]");
  const deck = page.locator('[data-draft-deck-rail] [data-zone="deck"]');

  await packCard(page, "Serra Angel").click();
  // Before committing, the selected pack card previews its curve, type, avg MV and color impact.
  await expect(summary.locator('[data-mana-curve-meter="5"] [data-mana-curve-preview-bar]')).toBeVisible();
  await expect(summary.locator('[data-picks-type-delta="creatures"]')).toHaveText("+1");
  await expect(summary.locator('[data-picks-color-delta="white"]')).toHaveText("+1");
  await expect(summary.locator("[data-picks-avg-mv-preview]")).toHaveText("\u21925.0");

  await page.getByRole("button", { name: "Confirm Pick", exact: true }).click();
  // Open the full live DeckStatistics popover while still drafting.
  await summary.getByRole("button", { name: "Stats", exact: true }).click();
  const statsDialog = page.getByRole("dialog", { name: "Pick statistics" });
  await expect(statsDialog).toBeVisible();
  await expect(statsDialog.getByText("Average Mana Cost")).toBeVisible();
  await expect(statsDialog.getByText("5.00")).toBeVisible();
  await page.keyboard.press("Escape");
  await expect(statsDialog).toBeHidden();
  await expect(pool.locator("[data-board-column] [data-instance-id]")).toHaveCount(1);
  await expect(pool.getByRole("button", { name: "Inspect Serra Angel" })).toBeInViewport();
  await expect(summary.locator('[data-picks-type="creatures"] dd')).toHaveText("1");
  await expect(summary.locator('[data-picks-type="noncreature_spells"] dd')).toHaveText("0");
  await expect(summary.locator('[data-mana-curve-meter="5"]')).toHaveAttribute("aria-valuenow", "1");
  await expect(summary.getByRole("listitem", { name: "White: 1" })).toBeVisible();

  // A pack card dragged from the top row reaches the Pool without scrolling.
  await expect(page.locator("[data-pack-toolbar]")).toContainText("Pack 1 Pick 2");
  const dragged = otherPackCard(page, "Serra Angel");
  const from = await centerOf(dragged);
  const to = await centerOf(pool.locator("[data-board-column] [data-card-area]").nth(1));
  expect(to.y).toBeLessThan(900);
  await page.mouse.move(from.x, from.y);
  await page.mouse.down();
  await page.mouse.move(to.x, to.y, { steps: 8 });
  await page.mouse.up();
  await expect(pool.locator("[data-board-column] [data-instance-id]")).toHaveCount(2);

  // The Deck stays beside the Pool as a drop target for a card already chosen to play.
  await expect(page.locator("[data-drag-projection]")).toHaveCount(0);
  const angel = await centerOf(pool.getByRole("button", { name: "Inspect Serra Angel" }));
  const slot = await centerOf(deck.locator("[data-card-area]").first());
  await page.mouse.move(angel.x, angel.y);
  await page.mouse.down();
  await page.mouse.move(slot.x, Math.min(slot.y, 880), { steps: 8 });
  await page.mouse.up();
  await expect(deck.getByRole("button", { name: "Inspect Serra Angel" })).toBeVisible();
  await expect(pool.locator("[data-board-column] [data-instance-id]")).toHaveCount(1);
  // The summary still counts every pick, whichever zone holds it.
  await expect(summary.getByRole("listitem", { name: /^White: [12]$/ })).toBeVisible();
  await expect.poll(async () => {
    const counts = await summary.locator("[data-picks-type] dd").allTextContents();
    return counts.reduce((total, count) => total + Number(count), 0);
  }).toBe(2);
});

/** The arrow key that points from one zone to the other as they are laid out on screen. */
async function arrowToward(from: Locator, to: Locator): Promise<string> {
  const [a, b] = [await from.boundingBox(), await to.boundingBox()];
  if (a === null || b === null) throw new Error("Expected both zones to be rendered");
  if (b.x >= a.x + a.width) return "ArrowRight";
  if (b.x + b.width <= a.x) return "ArrowLeft";
  return b.y > a.y ? "ArrowDown" : "ArrowUp";
}

/** Whether the element's visible center is what a tap there would reach. */
const uncovered = (locator: Locator) => locator.evaluate((element) => {
  const rect = element.getBoundingClientRect();
  const [top, bottom] = [Math.max(0, rect.top), Math.min(window.innerHeight, rect.bottom)];
  return bottom > top && element.contains(document.elementFromPoint(rect.left + rect.width / 2, (top + bottom) / 2));
});

test.describe("tablet drafting", () => {
  test.use({ hasTouch: true });

  for (const [name, width, height] of [
    ["portrait", 768, 1024], ["large portrait", 820, 1180], ["landscape", 1024, 768],
  ] as const) {
    test(`shows the picks beside a reachable Deck in tablet ${name} with no saved choice`, async ({ page }) => {
      await page.setViewportSize({ width, height });
      await startDraft(page);
      const layout = `tablet-${width > height ? "landscape" : "portrait"}`;
      await expect(page.locator(`[data-responsive-draft-layout="${layout}"]`)).toBeVisible();
      const pool = page.locator('[data-workspace-composition] > [data-zone="sideboard"]');
      const deck = page.locator('[data-workspace-composition] > [data-zone="deck"]');
      const inspect = (zone: Locator) => zone.locator("[data-instance-id]").getByRole("button", { name: /^Inspect / });
      const pick = async (offered: Locator, count: number) => {
        await offered.tap();
        await page.getByRole("button", { name: "Confirm Pick", exact: true }).tap();
        await expect(page.locator("[data-pack-toolbar]")).toContainText(`Pick ${count + 1}`);
      };

      await expect(page.locator("[data-draft-picks-summary]")).toBeVisible();
      await pick(packCard(page, "Serra Angel"), 1);
      await expect(inspect(pool)).toHaveAccessibleName("Inspect Serra Angel");
      await expect(inspect(pool)).toBeInViewport();
      expect(await uncovered(inspect(pool))).toBe(true);

      // The arrow pointing at the other board moves the card there and back,
      // and focus follows onto a card the player can see.
      for (const [from, to] of [[pool, deck], [deck, pool], [pool, deck]]) {
        await inspect(from).focus();
        await page.keyboard.press(`Control+Shift+${await arrowToward(from, to)}`);
        const moved = to.getByRole("button", { name: "Inspect Serra Angel", exact: true });
        await expect(moved).toBeFocused();
        await expect(moved).toBeInViewport({ ratio: 0.5 });
        expect(await uncovered(moved)).toBe(true);
      }

      // A finger drags the next pick from the open Pool onto the Deck. The Pool's
      // cards scroll with a vertical swipe, so the drag sets out sideways.
      await pick(otherPackCard(page, "Serra Angel"), 2);
      await expect(inspect(pool)).toHaveCount(1);
      const slot = deck.locator("[data-card-area]").nth(1);
      expect(await uncovered(slot)).toBe(true);
      const from = await centerOf(inspect(pool));
      const to = await centerOf(slot);
      const cdp = await page.context().newCDPSession(page);
      await cdp.send("Input.dispatchTouchEvent", { type: "touchStart", touchPoints: [from] });
      const sideways = { x: from.x + Math.sign(to.x - from.x) * 40, y: from.y };
      for (const [start, end] of [[from, sideways], [sideways, to]]) {
        for (let step = 1; step <= 5; step += 1) {
          await cdp.send("Input.dispatchTouchEvent", {
            type: "touchMove",
            touchPoints: [{ x: start.x + (end.x - start.x) * step / 5, y: start.y + (end.y - start.y) * step / 5 }],
          });
        }
      }
      await cdp.send("Input.dispatchTouchEvent", { type: "touchEnd", touchPoints: [] });
      await expect(inspect(deck)).toHaveCount(2);
      await expect(inspect(pool)).toHaveCount(0);
    });
  }
});
