/// <reference lib="dom" />
import { expect, test, type Locator, type Page } from "@playwright/test";

import type { DungeonRoomView, WaitingFor } from "../src/adapter/types";
import { openOnlineFixture } from "./onlineGameFixture";
import { database, openSave, sceneState } from "./phoneLayoutState";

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

function crowdedState(seats: number, poison: number): BoardState {
  const state = bareState(seats);
  const opponents = opponentIds(seats);
  // An Island is the base for an Aura that carries no statistics.
  const template = Object.values(state.objects).find((object) => object.name === "Island")!;
  const auraTypes = { supertypes: [], core_types: ["Enchantment"], subtypes: ["Aura"] };
  const enchantPlayer = [{ Enchant: { type: "Player" } }];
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
      keywords: enchantPlayer, base_keywords: enchantPlayer,
      attached_to: { type: "Player", data: id },
    };
    state.battlefield.push(auraId);
    Object.assign(state.players[id], {
      poison_counters: poison, energy: 14, speed: 2, player_counters: { Rad: 12, Experience: 13 },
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

async function badgeListName(tab: Locator): Promise<string> {
  return `More badges for ${await tab.locator("[data-opponent-tab-name]").textContent()}`;
}

async function expectInside(inner: Locator, outer: Locator, measureText = false) {
  await expect(inner).toBeVisible();
  const box = await inner.evaluate((element, measureText) => {
    if (!measureText) return element.getBoundingClientRect().toJSON() as DOMRect;
    const range = document.createRange();
    range.selectNodeContents(element);
    return range.getBoundingClientRect().toJSON() as DOMRect;
  }, measureText);
  const bounds = (await outer.boundingBox())!;
  expect(box.x).toBeGreaterThanOrEqual(bounds.x);
  expect(box.y).toBeGreaterThanOrEqual(bounds.y);
  expect(box.right).toBeLessThanOrEqual(bounds.x + bounds.width);
  expect(box.bottom).toBeLessThanOrEqual(bounds.y + bounds.height);
  return box;
}

function dungeonState(seats: number): BoardState {
  const state = bareState(seats);
  const room = { index: 0, name: "Trapped Entry", text: "Each player loses 1 life." };
  const dungeon: DungeonRoomView = {
    dungeon: "TombOfAnnihilation",
    dungeon_name: "Tomb of Annihilation",
    room,
    room_count: 5,
    card: {
      oracle_id: "d2ea2605-0ca0-4782-851d-e706bd0114e4",
      scryfall_id: "70b284bd-7a8f-4b60-8238-f746bdc5b236",
      face_name: "Tomb of Annihilation",
    },
    rooms: [{ ...room, next_rooms: [1, 2], marker: { x_permille: 500, y_permille: 220 } }],
  };
  state.derived = { dungeon_rooms: Object.fromEntries(opponentIds(seats).map((id) => [id, dungeon])) };
  return state;
}

function pilePrompt(state: BoardState): WaitingFor {
  const [source_id, ...eligible] = state.battlefield.slice(0, 3);
  return {
    type: "SeparatePilesPartition",
    data: { player: 0, eligible, remaining_subjects: [], completed: [], chooser: { kind: "Seat", player: 1 }, source_id },
  };
}

test.describe("short landscape phone", () => {
  test.use({ viewport: { width: 640, height: 320 }, hasTouch: true, isMobile: true });

  test("one touch restores a peeked prompt through the leftmost badge list", async ({ page }) => {
    const state = crowdedState(4, 9);
    await page.emulateMedia({ reducedMotion: "reduce" });
    const { deliver } = await openOnlineFixture(page, state, {
      database, playerCount: 4, preferences: { multiplayerBoardLayout: "focused" },
    });
    const tab = page.locator("[data-opponent-strip] button[data-player-hud]").first();
    const row = tab.locator("..").getByTestId("tab-more-badges");

    deliver({ ...state, waiting_for: pilePrompt(state) }, []);
    const prompt = page.getByRole("dialog", { name: /^Separate into Two Piles/ });
    await prompt.getByRole("button", { name: "Move dialog out of the way" }).tap();
    const restore = page.getByRole("button", { name: "Restore dialog" });
    await expect(restore).toBeVisible();
    await expect(row).toBeEnabled();
    await tapRow(page, row);
    const list = page.getByRole("dialog", { name: await badgeListName(tab), exact: true });
    await expect(list).toBeVisible();

    const button = (await restore.boundingBox())!;
    const panel = (await list.boundingBox())!;
    const x = button.x + button.width / 2;
    const y = button.y + button.height / 2;
    expect(x).toBeGreaterThan(panel.x);
    expect(x).toBeLessThan(panel.x + panel.width);
    expect(y).toBeGreaterThan(panel.y);
    expect(y).toBeLessThan(panel.y + panel.height);
    await page.touchscreen.tap(x, y);

    await expect(restore).toHaveCount(0);
    await expect(prompt).toBeInViewport();
    await expect(row).toBeDisabled();
    await expect(list).toHaveCount(0);
  });
});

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
      const name = await badgeListName(tab);
      await expect(row).toHaveAccessibleName(name);
      await expect(row.locator("[data-hud-badge]")).toHaveCount(1);
      await expect(row).not.toHaveText(/\+\d+/);

      await expectRowHits(row, tab);
      await tapRow(page, row);
      const list = page.getByRole("dialog", { name, exact: true });
      await expect(list.getByRole("img", { name: "Monarch" })).toBeVisible();
      await expect(list.getByText("The Monarch — draws an extra card at end of turn")).toBeVisible();
    });

    test("two rad digits fit beside both the fallback glyph and the loaded art", async ({ page }) => {
      const state = bareState(seats);
      for (const id of opponentIds(seats)) state.players[id].player_counters = { Rad: 12, Experience: 123 };

      const artPath = "/test-radiation-art.svg";
      const { promise: art, resolve: releaseArt } = Promise.withResolvers<void>();
      await page.route(`**${artPath}`, async (route) => {
        await art;
        await route.fulfill({
          contentType: "image/svg+xml",
          body: '<svg xmlns="http://www.w3.org/2000/svg" width="8" height="8"><rect width="8" height="8" fill="orange"/></svg>',
        });
      });
      await openOnlineFixture(page, state, {
        database, playerCount: seats, preferences: { multiplayerBoardLayout: "focused" },
        images: {
          "token:radiation": {
            oracle_id: "radiation", name: "Radiation", mana_cost: "", cmc: 0, type_line: "Token",
            face_names: ["radiation"], faces: [{ art_crop: artPath }], colors: [], color_identity: [], keywords: [],
          },
        },
      });

      const tab = await onScreenTab(page);
      const row = tab.locator("..").getByTestId("tab-more-badges");
      const rad = row.locator('[aria-label="12 rad counters"]');
      const digits = rad.getByText("12", { exact: true });
      const fallbackGlyph = rad.locator(".tab-counter-glyph > :not(img)");
      const image = rad.locator("img");
      try {
        await expect(image).toBeAttached();
        await expect(image).toBeHidden();
        const glyphBox = await expectInside(fallbackGlyph, rad);
        const digitBox = await expectInside(digits, rad, true);
        expect(glyphBox.right).toBeLessThanOrEqual(digitBox.x);
      } finally {
        releaseArt();
      }
      await expect(fallbackGlyph).toHaveCount(0);
      const artBox = await expectInside(image, rad);
      const digitBox = await expectInside(digits, rad, true);
      expect(artBox.right).toBeLessThanOrEqual(digitBox.x);
      const capped = row.locator('[aria-label="123 experience counters"]');
      await expectInside(capped.getByText("99+", { exact: true }), capped, true);
    });

    test("the dungeon map keeps the badge list open until reconnect gates both", async ({ page }) => {
      const state = dungeonState(seats);
      const { promise: back, resolve: resume } = Promise.withResolvers<void>();
      await page.emulateMedia({ reducedMotion: "reduce" });
      const { sockets } = await openOnlineFixture(page, state, {
        database, playerCount: seats, resume: back, preferences: { multiplayerBoardLayout: "focused" },
      });
      const tab = await onScreenTab(page);
      const row = tab.locator("..").getByTestId("tab-more-badges");
      const list = page.getByRole("dialog", { name: await badgeListName(tab), exact: true });
      await expect(row).toBeVisible();
      await tapRow(page, row);

      const dungeonName = /^Venturing in Tomb of Annihilation, /;
      const explanation = list.getByText("Venturing in Tomb of Annihilation Trapped Entry — room 1 of 5 Each player loses 1 life.", { exact: true });
      await expect(explanation).toBeInViewport({ ratio: 1 });
      expect((await explanation.boundingBox())!.width).toBeGreaterThan(100);
      const dungeonButton = list.getByRole("button", { name: dungeonName });
      await dungeonButton.tap();
      const map = page.getByRole("dialog", { name: dungeonName });
      await map.tap();
      await expect(map).toBeVisible();
      await expect(list).toBeVisible();
      await dungeonButton.focus();
      await expect(dungeonButton).toBeFocused();

      await sockets[0].close();
      const reconnecting = page.getByText(/^Reconnecting… \(attempt/);
      await expect(reconnecting).toBeVisible();
      await expect(row).toBeDisabled();
      await expect(row).toHaveAttribute("aria-expanded", "false");
      await expect(list).toHaveCount(0);
      await expect(map).toHaveCount(0);
      await expect(tab).not.toBeFocused();
      await row.press("Enter");
      await row.press("Space");
      await expect(row).not.toBeFocused();
      await expect(list).toHaveCount(0);

      resume();
      await expect(reconnecting).toBeHidden();
      await expect(row).toBeEnabled();
      await expect(list).toHaveCount(0);
      await expect(map).toHaveCount(0);
      await row.press("Enter");
      await expect(list).toBeVisible();
    });

    test("an awaited remote seat closes the badge list and dungeon map", async ({ page }) => {
      const state = dungeonState(seats);
      await page.emulateMedia({ reducedMotion: "reduce" });
      const { sockets } = await openOnlineFixture(page, state, {
        database, playerCount: seats, preferences: { multiplayerBoardLayout: "focused" },
      });
      const tab = await onScreenTab(page);
      const row = tab.locator("..").getByTestId("tab-more-badges");
      const list = page.getByRole("dialog", { name: await badgeListName(tab), exact: true });
      const dungeonName = /^Venturing in Tomb of Annihilation, /;
      const map = page.getByRole("dialog", { name: dungeonName });

      await expect(row).toBeEnabled();
      await tapRow(page, row);
      await list.getByRole("button", { name: dungeonName }).tap();
      await expect(map).toBeVisible();
      await expect(list).toBeVisible();

      const full_key = { game_code: "GAME01", generation: 1 };
      sockets[0].send(JSON.stringify({
        type: "AwaitedSeats",
        data: { full_key, seats: [{ player: 2, grace_seconds: 60 }] },
      }));
      const overlay = page.getByRole("heading", { name: "Opponent Disconnected" });
      await expect(overlay).toBeVisible();
      await expect(row).toBeDisabled();
      await expect(row).toHaveAttribute("aria-expanded", "false");
      await expect(list).toHaveCount(0);
      await expect(map).toHaveCount(0);

      sockets[0].send(JSON.stringify({ type: "AwaitedSeats", data: { full_key, seats: [] } }));
      await expect(overlay).toHaveCount(0);
      await expect(row).toBeEnabled();
      await expect(list).toHaveCount(0);
      await expect(map).toHaveCount(0);
    });

    test("a blocking prompt dismisses the badge list and dungeon map, unlike targeting", async ({ page }) => {
      const state = dungeonState(seats);
      await page.emulateMedia({ reducedMotion: "reduce" });
      const { deliver } = await openOnlineFixture(page, state, {
        database, playerCount: seats, preferences: { multiplayerBoardLayout: "focused" },
      });
      const tab = await onScreenTab(page);
      const row = tab.locator("..").getByTestId("tab-more-badges");
      const list = page.getByRole("dialog", { name: await badgeListName(tab), exact: true });
      const dungeonName = /^Venturing in Tomb of Annihilation, /;
      const dungeonButton = list.getByRole("button", { name: dungeonName });
      const map = page.getByRole("dialog", { name: dungeonName });

      deliver({ ...state, waiting_for: sceneState("target", seats).waiting_for }, []);
      await expect(page.getByRole("dialog", { name: /target/i })).toBeVisible();
      await expect(row).toBeEnabled();
      await tapRow(page, row);
      await dungeonButton.tap();
      await expect(map).toBeVisible();
      await expect(list).toBeVisible();
      await dungeonButton.focus();
      await expect(dungeonButton).toBeFocused();

      deliver({ ...state, waiting_for: pilePrompt(state) }, []);
      await expect(page.getByRole("dialog", { name: /^Separate into Two Piles/ })).toBeVisible();
      await expect(row).toBeDisabled();
      await expect(row).toHaveAttribute("aria-expanded", "false");
      await expect(list).toHaveCount(0);
      await expect(map).toHaveCount(0);
      await expect(tab).not.toBeFocused();
      await expect(row).not.toBeFocused();
    });

    test("peeking a blocking prompt enables badges; restoring it closes the list", async ({ page }) => {
      const state = dungeonState(seats);
      await page.emulateMedia({ reducedMotion: "reduce" });
      const { deliver } = await openOnlineFixture(page, state, {
        database, playerCount: seats, preferences: { multiplayerBoardLayout: "focused" },
      });
      const tab = await onScreenTab(page);
      const row = tab.locator("..").getByTestId("tab-more-badges");
      const list = page.getByRole("dialog", { name: await badgeListName(tab), exact: true });

      deliver({ ...state, waiting_for: pilePrompt(state) }, []);
      const prompt = page.getByRole("dialog", { name: /^Separate into Two Piles/ });
      await expect(row).toBeDisabled();
      await prompt.getByRole("button", { name: "Move dialog out of the way" }).tap();
      const restore = page.getByRole("button", { name: "Restore dialog" });
      await expect(restore).toBeVisible();
      await expect(row).toBeEnabled();
      await tapRow(page, row);
      await expect(list).toBeVisible();

      // Keyboard activation leaves the list open until the prompt itself blocks
      // the board again; tapping Restore would also trigger outside-press close.
      await restore.press("Enter");
      await expect(restore).toHaveCount(0);
      await expect(row).toBeDisabled();
      await expect(row).toHaveAttribute("aria-expanded", "false");
      await expect(list).toHaveCount(0);
    });

    test("a blocking prompt removes a badge list already fading out", async ({ page }) => {
      const state = dungeonState(seats);
      await page.emulateMedia({ reducedMotion: "no-preference" });
      const { deliver } = await openOnlineFixture(page, state, {
        database, playerCount: seats, preferences: { multiplayerBoardLayout: "focused" },
      });
      // Keep the live exit fade well beyond the WebSocket round trip on slow runners.
      await page.addStyleTag({ content: `
        html:root { --menu-exit-ms: 60000; }
        html:root [data-popover-menu][data-state="closing"] { animation-duration: 60s; }
      ` });
      const tab = await onScreenTab(page);
      const row = tab.locator("..").getByTestId("tab-more-badges");
      // The closing copy is aria-hidden; query the DOM, not the accessibility tree.
      const list = page.locator("[data-popover-menu]");
      await tapRow(page, row);
      await expect(list).toHaveAttribute("data-state", "open");
      await page.keyboard.press("Escape");
      await expect(list).toHaveAttribute("data-state", "closing");

      deliver({ ...state, waiting_for: pilePrompt(state) }, []);
      await expect(page.getByRole("dialog", { name: /^Separate into Two Piles/ })).toBeVisible();
      await expect(row).toBeDisabled();
      await expect(list).toHaveCount(0);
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

      const poison = 9;
      await openSave(page, JSON.stringify(crowdedState(seats, poison)));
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
      const poisonChip = shown.first().locator(`[aria-label^="${poison} poison counters"]`);
      const face = poisonChip.getByText(String(poison), { exact: true });
      const glyph = poisonChip.getByText("☠", { exact: true });
      const faceBox = await expectInside(face, poisonChip, true);
      const glyphBox = await expectInside(glyph, poisonChip);
      expect(glyphBox.right).toBeLessThanOrEqual(faceBox.x);

      const expectedBadges = [
        [new RegExp(`^${poison} poison counters`), new RegExp(`^Poison counters: ${poison}\\s+A player with 10 or more`)],
        ["City's Blessing", /controls ten or more permanents \(Ascend\)/],
        ["Enduring Story", /gained by controlling a Storied permanent/],
        ["The Ring tempts you (level 2), Ring-bearer: none", /Ring-bearer is legendary/],
        ["14 energy counters", /Energy counters: 14\s+Energy counters are a player-held resource/],
        ["12 rad counters", /Rad counters: 12\s+At the beginning of that player's precombat main phase/],
        ["13 experience counters", /Experience counters: 13\s+Experience counters are player counters/],
        ["Speed 2", /Speed: 2\s+Speed tracks Start your engines progress/],
      ] as const;
      const isSeatOne = await tab.getAttribute("data-player-hud") === "1";
      const fixtureTotal = expectedBadges.length + (isSeatOne ? 2 : 0);
      await expect(tab.getByTestId("tab-more-badges"), "the row is outside the tab button").toHaveCount(0);
      await expect(row.locator("button, [role=button]")).toHaveCount(0);
      const hidden = fixtureTotal - await shown.count();
      expect(hidden).toBeGreaterThan(0);
      await expect(row.locator("[data-tab-badge-count]")).toHaveText(`+${hidden}`);
      const name = await badgeListName(tab);
      await expect(row).toHaveAccessibleName(`${name} +${hidden}`);
      await expectRowHits(row, tab);

      await tapRow(page, row);
      const dialog = page.getByRole("dialog", { name, exact: true });
      await expect(dialog, "one badge list opens").toHaveCount(1);
      for (const [badgeName, explanation] of expectedBadges) {
        await expect(dialog.getByRole("img", { name: badgeName })).toBeVisible();
        await expect(dialog.getByText(explanation)).toBeVisible();
      }
      if (isSeatOne) {
        await expect(dialog.getByRole("img", { name: "Monarch" })).toBeVisible();
        await expect(dialog.getByText(/draws an extra card at end of turn/)).toBeVisible();
        await expect(dialog.getByRole("img", { name: "Initiative" })).toBeVisible();
        await expect(dialog.getByText(/ventures into Undercity at start of upkeep/)).toBeVisible();
      }
      await expect(dialog.locator("[data-hud-badge]")).toHaveCount(fixtureTotal);
      const listBox = (await dialog.boundingBox())!;
      expect(
        { left: listBox.x >= 0, top: listBox.y >= 0, right: listBox.x + listBox.width <= width, bottom: listBox.y + listBox.height <= height },
        "the list stays on screen",
      ).toEqual({ left: true, top: true, right: true, bottom: true });

      await page.keyboard.press("Escape");
      await expect(dialog).toHaveCount(0);

      await tapRow(page, row);
      const seat = await tab.getAttribute("data-player-hud");
      const aura = tab.getByTestId(`opponent-aura-badge-${seat}`);
      await aura.focus();
      await expect(aura).toBeFocused();
      await expect(dialog).toBeVisible();
      await page.keyboard.press("Enter");
      const picker = page.getByRole("dialog").filter({ hasText: "Enchantments on Player" });
      await expect(picker).toBeVisible();
      await expect(dialog).toHaveCount(0);
      await picker.getByRole("button", { name: "Close", exact: true }).click();
      await expect(picker).toHaveCount(0);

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
