/// <reference lib="dom" />
import { expect, test, type Locator, type Page } from "@playwright/test";

import { openSave, sceneState } from "./phoneLayoutState";

// Focused-layout phone opponent tabs: badges hang in a row under the tab over
// the board, and those that do not fit open from "+N". Built from the state the
// phone specs already load, plus counters and one player-attached Aura per
// opponent.

type BoardState = Record<string, unknown> & {
  players: Record<string, unknown>[];
  objects: Record<string, Record<string, unknown>>;
  battlefield: number[];
};

function opponentIds(seats: number): number[] {
  return Array.from({ length: seats - 1 }, (_, index) => index + 1);
}

function bareState(seats: number): BoardState {
  const state = sceneState("board", seats) as unknown as BoardState;
  state.monarch = null;
  return state;
}

function crowdedState(seats: number): BoardState {
  const state = sceneState("board", seats) as unknown as BoardState;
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
  const id = await page.locator("[data-opponent-strip] button[data-player-hud]").evaluateAll((tabs) => {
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

/** The visible match of `selector` whose centre sits closest to `anchor`'s centre. */
async function nearest(page: Page, anchor: Locator, selector: string): Promise<Locator> {
  const box = (await anchor.boundingBox())!;
  const centre = box.x + box.width / 2;
  const matches = page.locator(selector).filter({ visible: true });
  const count = await matches.count();
  let best = 0;
  let distance = Infinity;
  for (let index = 0; index < count; index++) {
    const match = (await matches.nth(index).boundingBox())!;
    const next = Math.abs(match.x + match.width / 2 - centre);
    if (next < distance) { distance = next; best = index; }
  }
  return matches.nth(best);
}

/** Scroll a scrollable ancestor until the tab's box is out of its clip and the viewport. */
async function scrollTabOutOfView(tab: Locator): Promise<boolean> {
  return tab.evaluate((element) => {
    const gone = () => {
      const box = element.getBoundingClientRect();
      if (box.right <= 0 || box.left >= window.innerWidth || box.bottom <= 0 || box.top >= window.innerHeight) return true;
      for (let ancestor = element.parentElement; ancestor; ancestor = ancestor.parentElement) {
        const style = getComputedStyle(ancestor);
        if (style.overflowX === "visible" && style.overflowY === "visible") continue;
        const clip = ancestor.getBoundingClientRect();
        if (box.right <= clip.left || box.left >= clip.right || box.bottom <= clip.top || box.top >= clip.bottom) return true;
      }
      return false;
    };
    const ancestors: Element[] = [];
    for (let node = element.parentElement; node; node = node.parentElement) ancestors.push(node);
    if (document.scrollingElement) ancestors.push(document.scrollingElement);
    for (const ancestor of ancestors) {
      if (ancestor.scrollWidth <= ancestor.clientWidth + 1 && ancestor.scrollHeight <= ancestor.clientHeight + 1) continue;
      const targets: [number, number][] = [
        [ancestor.scrollWidth, ancestor.scrollTop],
        [0, ancestor.scrollTop],
        [ancestor.scrollLeft, ancestor.scrollHeight],
        [ancestor.scrollLeft, 0],
      ];
      for (const [left, top] of targets) {
        ancestor.scrollLeft = left;
        ancestor.scrollTop = top;
        if (gone()) return true;
      }
    }
    return false;
  });
}

for (const { width, height, seats } of [
  { width: 390, height: 844, seats: 4 },
  { width: 320, height: 568, seats: 8 },
] as const) {
  test.describe(`phone ${width}x${height}, ${seats} players`, () => {
    test.use({ viewport: { width, height }, hasTouch: true, isMobile: true });

    test("the badge row hangs below the tab and the rest open from +N", async ({ page }) => {
      const boardTop = async () => (await page.getByTestId("player-area-1").boundingBox())!.y;

      await openSave(page, JSON.stringify(bareState(seats)));
      const tabs = page.locator("[data-opponent-strip] button[data-player-hud]");
      await expect(tabs.first()).toBeVisible();
      const tabCount = await tabs.count();
      await expect(page.locator("[data-hud-tab-badges]"), "a badge row per tab, even when empty").toHaveCount(tabCount);
      const cleanTop = await boardTop();

      await openSave(page, JSON.stringify(crowdedState(seats)));
      await expect(page.getByTestId("tab-more-badges").first()).toBeVisible();
      await expect.poll(async () => Math.abs((await boardTop()) - cleanTop), { message: "no badge reserves board height" })
        .toBeLessThanOrEqual(1);

      const tab = await onScreenTab(page);
      const row = await nearest(page, tab, "[data-hud-tab-badges]");
      const more = await nearest(page, tab, '[data-testid="tab-more-badges"]');
      const tabBox = (await tab.boundingBox())!;
      const rowBox = (await row.boundingBox())!;
      expect(rowBox.y, "the row hangs below its tab").toBeGreaterThanOrEqual(tabBox.y + tabBox.height - 1);
      expect(rowBox.y + rowBox.height, "the row lies over the board").toBeGreaterThan(cleanTop);

      const shown = row.locator("[data-hud-badge]");
      await expect(shown.first(), "the first shown badge is poison").toBeVisible();
      await expect(shown.first().getByRole("img", { name: /poison counters?/ })).toHaveCount(1);

      await expect(tab.getByTestId("tab-more-badges"), "+N stands outside the tab button").toHaveCount(0);
      const moreText = (await more.textContent())?.trim() ?? "";
      expect(moreText).toMatch(/^\+\d+$/);
      const hidden = Number(moreText.slice(1));
      expect(hidden).toBeGreaterThan(0);

      await more.click();
      const list = page.locator("[data-more-badges]:visible");
      await expect(list, "one badge list opens").toHaveCount(1);
      await expect(list.locator("[data-hud-badge]"), "the list holds every hidden badge").toHaveCount(hidden);
      const listBox = (await list.boundingBox())!;
      expect(
        { left: listBox.x >= 0, top: listBox.y >= 0, right: listBox.x + listBox.width <= width, bottom: listBox.y + listBox.height <= height },
        "the list stays on screen",
      ).toEqual({ left: true, top: true, right: true, bottom: true });

      await page.keyboard.press("Escape");
      await expect(page.locator("[data-more-badges]:visible")).toHaveCount(0);

      await more.click();
      await expect(list).toHaveCount(1);
      expect(await scrollTabOutOfView(tab), "premise: the tab scrolls out of view").toBe(true);
      await expect(page.locator("[data-more-badges]:visible"), "scrolling the tab away closes the list").toHaveCount(0);
    });
  });
}
