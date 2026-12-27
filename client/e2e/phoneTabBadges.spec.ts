/// <reference lib="dom" />
import { expect, test, type Locator, type Page } from "@playwright/test";

import { openSave, sceneState } from "./phoneLayoutState";

// Focused-layout phone opponent tabs: badges hang in a row under the tab over
// the board. Tapping the row opens all badges, including those hidden by "+N".

type BoardState = Record<string, unknown> & {
  format_config: { format: string; min_players: number };
  players: Record<string, unknown>[];
  objects: Record<string, Record<string, unknown>>;
  battlefield: number[];
};

function opponentIds(seats: number): number[] {
  return Array.from({ length: seats - 1 }, (_, index) => index + 1);
}

function bareState(seats: number): BoardState {
  const state = sceneState("board", seats) as unknown as BoardState;
  if (seats > 6) Object.assign(state.format_config, { format: "CommanderDraft", min_players: 3 });
  state.monarch = null;
  return state;
}

function crowdedState(seats: number): BoardState {
  const state = bareState(seats);
  const opponents = opponentIds(seats);
  // An Island is the base for an Aura that carries no statistics.
  const template = Object.values(state.objects).find((object) => object.name === "Island")!;
  const auraTypes = { supertypes: [], core_types: ["Enchantment"], subtypes: ["Aura"] };
  let nextId = Math.max(...Object.keys(state.objects).map(Number)) + 1;
  state.monarch = 1;
  state.initiative = 1;
  state.city_blessing = opponents;
  state.enduring_story = opponents;
  state.ring_level = Object.fromEntries(opponents.map((id) => [String(id), 2] as const));
  for (const id of opponents) {
    const auraId = nextId++;
    state.objects[auraId] = {
      ...template,
      id: auraId, card_id: auraId, owner: id, controller: id, zone: "Battlefield", tapped: false,
      name: "Curse of Opulence", base_name: "Curse of Opulence",
      card_types: auraTypes, base_card_types: auraTypes,
      attached_to: { type: "Player", data: id },
    };
    state.battlefield.push(auraId);
    Object.assign(state.players[id], {
      poison_counters: 3, energy: 4, speed: 2, player_counters: { Rad: 2, Experience: 3 },
    });
  }
  state.next_object_id = nextId;
  return state;
}

/** The tab with the most width inside the viewport (the middle one when the strip spills). */
async function onScreenTab(page: Page): Promise<Locator> {
  const tabs = page.locator("[data-opponent-strip] button[data-player-hud]");
  await expect(tabs.first()).toBeVisible();
  const id = await tabs.evaluateAll((tabs) => {
    let best = { id: -1, seen: -Infinity };
    for (const tab of tabs) {
      const box = tab.getBoundingClientRect();
      const seen = Math.min(box.right, window.innerWidth) - Math.max(box.left, 0);
      if (seen > best.seen) best = { id: Number(tab.getAttribute("data-player-hud")), seen };
    }
    return best.id;
  });
  return page.locator(`[data-opponent-strip] button[data-player-hud="${id}"]`);
}

async function expectRowHits(row: Locator, tab: Locator) {
  const seat = await tab.getAttribute("data-player-hud");
  const hits = await row.evaluate((button, seat) => {
    const box = button.getBoundingClientRect();
    const tab = button.closest("[data-hud-tab-badges]")!.parentElement!
      .querySelector(`button[data-player-hud="${seat}"]`);
    const misses = { top: [] as string[], bottom: [] as string[], cards: [] as string[] };
    for (let dx = 0.5; dx < box.width; dx++) {
      for (let dy = 0.5; dy < box.height; dy++) {
        const hit = document.elementFromPoint(box.left + dx, box.top + dy);
        const point = `${dx},${dy}`;
        if (dy < 4 && hit !== tab) misses.top.push(point);
        if (dy > box.height - 4 && hit !== button) misses.bottom.push(point);
        if (hit?.closest("[data-object-id], [data-permanent-card]")) misses.cards.push(point);
      }
    }
    return misses;
  }, seat);
  expect(hits, "the tab owns the top 4px, the row owns the bottom 4px, and no card takes a row tap")
    .toEqual({ top: [], bottom: [], cards: [] });
}

async function tapRow(page: Page, row: Locator) {
  const box = (await row.boundingBox())!;
  await page.touchscreen.tap(box.x + box.width / 2, box.y + box.height - 2);
}

for (const { width, height, seats } of [
  { width: 390, height: 844, seats: 4 },
  { width: 320, height: 568, seats: 8 },
] as const) {
  test.describe(`phone ${width}x${height}, ${seats} players`, () => {
    test.use({ viewport: { width, height }, hasTouch: true, isMobile: true });

    test("one badge opens its explanation below the tab hit area", async ({ page }) => {
      await openSave(page, JSON.stringify(bareState(seats)));
      const tab = await onScreenTab(page);
      const state = bareState(seats);
      state.monarch = Number(await tab.getAttribute("data-player-hud"));
      await openSave(page, JSON.stringify(state));
      const row = tab.locator("..").getByTestId("tab-more-badges");
      await expect(row).toHaveAccessibleName("More badges");
      await expect(row.locator("[data-hud-badge]")).toHaveCount(1);
      await expect(row).not.toHaveText(/\+\d+/);
      await expectRowHits(row, tab);
      await tapRow(page, row);
      const list = page.getByRole("dialog", { name: "More badges" });
      await expect(list.getByRole("img", { name: "Monarch" })).toBeVisible();
      await expect(list.getByText("The Monarch — draws an extra card at end of turn")).toBeVisible();
    });

    test("the badge row hangs below the tab and opens all badges", async ({ page }) => {
      const boardTop = async () => (await page.getByTestId("player-area-1").boundingBox())!.y;

      await openSave(page, JSON.stringify(bareState(seats)));
      const tabs = page.locator("[data-opponent-strip] button[data-player-hud]");
      await expect(tabs.first()).toBeVisible();
      const tabCount = await tabs.count();
      await expect(page.locator("[data-hud-tab-badges]"), "a badge row per tab, even when empty").toHaveCount(tabCount);
      await expect(page.getByTestId("tab-more-badges")).toHaveCount(0);
      const cleanTop = await boardTop();

      await openSave(page, JSON.stringify(crowdedState(seats)));
      await expect(page.getByTestId("tab-more-badges").first()).toBeVisible();
      await expect.poll(async () => Math.abs((await boardTop()) - cleanTop), { message: "no badge reserves board height" })
        .toBeLessThanOrEqual(1);

      const tab = await onScreenTab(page);
      const row = tab.locator("..").getByTestId("tab-more-badges");
      const tabBox = (await tab.boundingBox())!;
      const rowBox = (await row.boundingBox())!;
      expect(rowBox.y, "the row hangs below its tab").toBeGreaterThanOrEqual(tabBox.y + tabBox.height - 1);
      expect(rowBox.y + rowBox.height, "the row lies over the board").toBeGreaterThan(cleanTop);

      const shown = row.locator("[data-hud-badge]");
      await expect(shown.first(), "the first shown badge is poison").toBeVisible();
      await expect(shown.first().locator('[aria-label*="poison counter"]')).toHaveCount(1);

      await expect(tab.getByTestId("tab-more-badges"), "the row is outside the tab button").toHaveCount(0);
      await expect(row.locator("button, [role=button]")).toHaveCount(0);
      const moreText = (await row.locator("[data-tab-badge-count]").textContent())?.trim() ?? "";
      expect(moreText).toMatch(/^\+\d+$/);
      const hidden = Number(moreText.slice(1));
      expect(hidden).toBeGreaterThan(0);
      await expect(row).toHaveAccessibleName(`More badges +${hidden}`);
      await expectRowHits(row, tab);

      await tapRow(page, row);
      const dialog = page.getByRole("dialog", { name: "More badges" });
      await expect(dialog, "one badge list opens").toHaveCount(1);
      await expect(dialog.locator("[data-hud-badge]"), "the list holds visible and hidden badges").toHaveCount(hidden + await shown.count());
      await expect(dialog.getByText(/Ring-bearer is legendary/)).toBeVisible();
      const listBox = (await dialog.boundingBox())!;
      expect(
        { left: listBox.x >= 0, top: listBox.y >= 0, right: listBox.x + listBox.width <= width, bottom: listBox.y + listBox.height <= height },
        "the list stays on screen",
      ).toEqual({ left: true, top: true, right: true, bottom: true });

      await page.keyboard.press("Escape");
      await expect(dialog).toHaveCount(0);

      await tapRow(page, row);
      await expect(dialog).toHaveCount(1);
      await page.evaluate((seat) => {
        const button = document.querySelector(`[data-opponent-strip] button[data-player-hud="${seat}"]`)!;
        button.parentElement!.style.transform = "translateY(-200vh)";
      }, await tab.getAttribute("data-player-hud"));
      await expect(tab).not.toBeInViewport();
      await expect(dialog, "moving the tab out of view closes the list").toHaveCount(0);
      await expect(tab).toBeFocused();
    });
  });
}
