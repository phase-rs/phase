/// <reference lib="dom" />
import { expect, test, type Locator, type Page, type WebSocketRoute } from "@playwright/test";

import type { DungeonRoomView, WaitingFor } from "../src/adapter/types";
import { expectReach44 } from "./hitTargetReach";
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

async function expectAboveAtOverlap(upper: Locator, lower: Locator) {
  await expect(upper).toBeVisible();
  await expect(lower).toBeVisible();
  const [a, b] = await Promise.all([upper.boundingBox(), lower.boundingBox()]);
  const left = Math.max(a!.x, b!.x);
  const right = Math.min(a!.x + a!.width, b!.x + b!.width);
  const top = Math.max(a!.y, b!.y);
  const bottom = Math.min(a!.y + a!.height, b!.y + b!.height);
  expect(right, "the panels overlap horizontally").toBeGreaterThan(left);
  expect(bottom, "the panels overlap vertically").toBeGreaterThan(top);
  const point = { x: (left + right) / 2, y: (top + bottom) / 2 };
  await expect.poll(() => upper.evaluate((element, { x, y }) => {
    return element.contains(document.elementFromPoint(x, y));
  }, point), "the upper surface owns the tap at the overlap").toBe(true);
  return point;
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

function requestTakeback(page: Page, socket: WebSocketRoute, voters: number[]) {
  socket.send(JSON.stringify({
    type: "TakebackRequested",
    data: { requester: 1, requester_name: "Opponent", voters },
  }));
  return page.getByRole("dialog", { name: "Opponent requests a takeback" }).getByRole("button", { name: "Decline", exact: true });
}

function pilePrompt(state: BoardState): WaitingFor {
  const [source_id, ...eligible] = state.battlefield.slice(0, 3);
  return {
    type: "SeparatePilesPartition",
    data: { player: 0, eligible, remaining_subjects: [], completed: [], chooser: { kind: "Seat", player: 1 }, source_id },
  };
}

for (const [width, height] of [[375, 812], [390, 844]] as const) {
  test.describe(`badge list ${width}x${height}`, () => {
    test.use({ viewport: { width, height }, hasTouch: true, isMobile: true });

    test("the Dungeon button takes taps across 44px in the list", async ({ page }) => {
      await openOnlineFixture(page, dungeonState(4), {
        database, playerCount: 4, preferences: { multiplayerBoardLayout: "focused" },
      });
      const tab = await onScreenTab(page);
      await tapRow(page, tab.locator("..").getByTestId("tab-more-badges"));
      const list = page.getByRole("dialog", { name: await badgeListName(tab), exact: true });
      const dungeon = list.getByRole("button", { name: /^Venturing in Tomb of Annihilation, / });
      await expect(dungeon).toBeVisible();
      await expectReach44(dungeon);
    });
  });
}

test.describe("phone 320x568, 5 players", () => {
  test.use({ viewport: { width: 320, height: 568 }, hasTouch: true, isMobile: true });

  test("only fully visible tabs get a badge row, including after an elimination", async ({ page }, testInfo) => {
    const state = bareState(5);
    state.city_blessing = opponentIds(5);
    const { deliver } = await openOnlineFixture(page, state, {
      database, playerCount: 5, preferences: { multiplayerBoardLayout: "focused" },
    });
    const tabs = page.locator("[data-opponent-strip] button[data-player-hud]");
    await expect(tabs).toHaveCount(4);
    const row = (tab: Locator) => tab.locator("..").locator("[data-hud-tab-badges]");
    const badge = '[aria-label="City\'s Blessing"]';
    for (const tab of [tabs.first(), tabs.last()]) {
      await expect(tab).toBeInViewport();
      await expect(tab).not.toBeInViewport({ ratio: 1 });
      await expect(tab.locator(badge)).toBeVisible();
      await expect(row(tab)).toHaveCount(0);
    }
    for (const tab of [tabs.nth(1), tabs.nth(2)]) {
      await expect(tab).toBeInViewport({ ratio: 1 });
      await expect(row(tab).locator(badge)).toBeVisible();
      await expect(tab.locator(badge)).toHaveCount(0);
    }
    await page.screenshot({ path: testInfo.outputPath("320-four-opponents.png") });

    const middle = tabs.nth(2);
    await tapRow(page, row(middle).getByTestId("tab-more-badges"));
    const list = page.getByRole("dialog", { name: await badgeListName(middle), exact: true });
    await expect(list).toBeVisible();
    deliver({ ...state, eliminated_players: [2] }, []);
    await expect(tabs.nth(1)).toBeDisabled();
    await expect(list).toHaveCount(0);
    await expect(tabs.last()).toBeInViewport({ ratio: 1 });
    await expect(row(tabs.last()).locator(badge)).toBeVisible();
    await expect(tabs.last().locator(badge)).toHaveCount(0);
  });
});

test.describe("phone 412x915, fractional pixel ratio", () => {
  test.use({ viewport: { width: 412, height: 915 }, deviceScaleFactor: 2.625, hasTouch: true, isMobile: true });

  test("every tab in sight gets its badge row", async ({ page }) => {
    await openSave(page, JSON.stringify(crowdedState(4, 9)));
    const tabs = page.locator("[data-opponent-strip] button[data-player-hud]");
    await expect(tabs).toHaveCount(3);
    for (const tab of await tabs.all()) {
      await expect(tab).toBeInViewport({ ratio: 0.99 });
      await expect(tab.locator("..").getByTestId("tab-more-badges")).toBeVisible();
    }
  });
});

test.describe("short landscape phone", () => {
  test.use({ viewport: { width: 640, height: 320 }, hasTouch: true, isMobile: true });

  test("scrolling the dungeon button out of the badge list closes only the map", async ({ page }) => {
    const state = crowdedState(4, 9);
    state.derived = dungeonState(4).derived;
    await openOnlineFixture(page, state, {
      database, playerCount: 4, preferences: { multiplayerBoardLayout: "focused" },
    });
    const tab = await onScreenTab(page);
    const list = page.getByRole("dialog", { name: await badgeListName(tab), exact: true });
    await tapRow(page, tab.locator("..").getByTestId("tab-more-badges"));
    const name = /^Venturing in Tomb of Annihilation, /;
    const button = list.getByRole("button", { name });
    await button.tap();
    const map = page.getByRole("dialog", { name });
    await expect(map).toBeVisible();

    await list.evaluate((panel) => panel.scrollTo(0, panel.scrollHeight));
    await expect(button).not.toBeInViewport();
    await expect(map).toHaveCount(0);
    await expect(list).toBeVisible();
    await expect(button).toHaveAttribute("aria-expanded", "false");
  });

  test("Escape declines an arriving takeback without dismissing the open badge list", async ({ page }) => {
    await page.emulateMedia({ reducedMotion: "reduce" });
    const { sockets, takebackResponses } = await openOnlineFixture(page, crowdedState(4, 9), {
      database, playerCount: 4, preferences: { multiplayerBoardLayout: "focused" },
    });
    const tab = await onScreenTab(page);
    const row = tab.locator("..").getByTestId("tab-more-badges");
    const list = page.getByRole("dialog", { name: await badgeListName(tab), exact: true });
    await tapRow(page, row);
    await expect(list).toBeFocused();

    const decline = requestTakeback(page, sockets[0], [0, 2, 3]);
    await expect(decline).toBeFocused();
    await page.keyboard.press("Escape");
    await expect.poll(() => takebackResponses).toEqual([false]);
    await expect(decline).toBeHidden();
    await expect(list).toBeVisible();
    await expect(row).not.toBeFocused();
  });

  test("an arriving prompt takes taps where it overlaps the open badge list", async ({ page }) => {
    const state = crowdedState(4, 9);
    await page.emulateMedia({ reducedMotion: "reduce" });
    const { deliver } = await openOnlineFixture(page, state, {
      database, playerCount: 4, preferences: { multiplayerBoardLayout: "focused" },
    });
    const tab = page.locator("[data-opponent-strip] button[data-player-hud]").first();
    const row = tab.locator("..").getByTestId("tab-more-badges");
    const list = page.getByRole("dialog", { name: await badgeListName(tab), exact: true });
    await tapRow(page, row);
    await expect(list).toBeVisible();

    deliver({ ...state, waiting_for: pilePrompt(state) }, []);
    const prompt = page.getByRole("dialog", { name: /^Separate into Two Piles/ });
    const card = prompt.getByRole("button", { name: / — pile B$/ }).first();
    const { x, y } = await expectAboveAtOverlap(card, list);
    await page.touchscreen.tap(x, y);
    await expect(prompt.getByRole("button", { name: / — pile A$/ })).toBeVisible();
  });
});

test.describe("phone 390x844, 3 players", () => {
  test.use({ viewport: { width: 390, height: 844 }, hasTouch: true, isMobile: true });

  test("when either opponent concedes, focus leaves the badge list for the game menu but stays in a prompt", async ({ page }) => {
    await page.emulateMedia({ reducedMotion: "reduce" });
    const state = sceneState("board", 3);
    const { deliver, sockets } = await openOnlineFixture(page, state, {
      database, playerCount: 3, preferences: { multiplayerBoardLayout: "focused" },
    });
    const row = page.getByTestId("tab-more-badges");
    const list = page.getByRole("dialog", { name: /^More badges for / });
    const menu = page.getByRole("button", { name: "Game menu", exact: true });
    for (const [opponent, prompted] of [[1, false], [2, false], [2, true]] as const) {
      await row.press("Enter");
      await expect(list).toBeFocused();
      const target = prompted ? requestTakeback(page, sockets[0], [0, 2]) : menu;
      if (prompted) await expect(target).toBeFocused();
      deliver({ ...state, eliminated_players: [opponent] }, []);
      await expect(list).toHaveCount(0);
      await expect(row).toHaveCount(0);
      await expect(target).toBeFocused();
      if (!prompted) deliver(state, []);
    }
  });
});

test.describe("phone 390x844, 4 players", () => {
    const width = 390, height = 844, seats = 4;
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

    test("infinite mana fits both glyphs inside the painted tab face", async ({ page }) => {
      const state = bareState(seats);
      state.derived = { unbounded_families: opponentIds(seats).map((player) => ({ player, family: "mana" })) };
      await openOnlineFixture(page, state, {
        database, playerCount: seats, preferences: { multiplayerBoardLayout: "focused" },
      });
      const tab = await onScreenTab(page);
      const row = tab.locator("..").getByTestId("tab-more-badges");
      const face = row.locator('[role="img"]').filter({ hasText: "∞" });
      const infinity = face.getByText("∞", { exact: true });
      const resource = face.getByText("\u{1F48E}", { exact: true });
      const sign = await expectInside(infinity, face, true);
      const gem = await expectInside(resource, face, true);
      expect(sign.right).toBeLessThanOrEqual(gem.x);
      expect(gem.width).toBeGreaterThan(0);
      const slot = await expectInside(resource, face);
      expect(gem.width).toBeLessThanOrEqual(slot.width);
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

    test("clicking Dungeon artwork leaves Escape with the badge list or the focused prompt", async ({ page }) => {
      await page.emulateMedia({ reducedMotion: "reduce" });
      const state = { ...sceneState("target", seats), derived: dungeonState(seats).derived };
      const artPath = "/test-dungeon-map.svg";
      const oracleId = "d2ea2605-0ca0-4782-851d-e706bd0114e4";
      await page.route(`**${artPath}`, (route) => route.fulfill({
        contentType: "image/svg+xml",
        body: '<svg xmlns="http://www.w3.org/2000/svg" width="340" height="474"><rect width="340" height="474" fill="purple"/></svg>',
      }));
      const { actions, sockets, takebackResponses } = await openOnlineFixture(page, state, {
        database, playerCount: seats, preferences: { multiplayerBoardLayout: "focused" },
        legalActions: [{ type: "CancelCast" }],
        images: {
          [oracleId]: {
            oracle_id: oracleId, name: "Tomb of Annihilation", mana_cost: "", cmc: 0, type_line: "Dungeon",
            face_names: ["tomb of annihilation"], faces: [{ normal: artPath }], colors: [], color_identity: [], keywords: [],
          },
        },
      });
      await expect(page.getByRole("button", { name: "Cancel", exact: true })).toBeVisible();
      const tab = await onScreenTab(page);
      const row = tab.locator("..").getByTestId("tab-more-badges");
      const list = page.getByRole("dialog", { name: await badgeListName(tab), exact: true });
      const dungeonName = /^Venturing in Tomb of Annihilation, /;
      const map = page.getByRole("dialog", { name: dungeonName });
      const chip = list.getByRole("button", { name: dungeonName });
      const artwork = map.getByRole("img", { name: "Tomb of Annihilation" });
      const pinMap = async () => {
        await tapRow(page, row);
        await chip.tap();
        await expect(artwork).toBeVisible();
      };
      const cancellations = () => actions.filter(({ action }) => action.type === "CancelCast").length;

      await pinMap();
      await chip.focus();
      await expect(chip).toBeFocused();
      await artwork.click();
      await expect(chip).toBeFocused();
      await expect(list).toBeVisible();
      await page.keyboard.press("Escape");
      await expect(list).toHaveCount(0);
      await expect(map).toHaveCount(0);
      await expect(row).toBeFocused();
      expect(cancellations()).toBe(0);

      await pinMap();
      const decline = requestTakeback(page, sockets[0], [0, 2, 3]);
      await expect(decline).toBeFocused();
      await artwork.click();
      await expect(decline).toBeFocused();
      await page.keyboard.press("Escape");
      await expect.poll(() => takebackResponses).toEqual([false]);
      await expect(decline).toBeHidden();
      await expect(list).toBeVisible();
      await expect(map).toBeVisible();
      expect(cancellations()).toBe(0);

      await list.focus();
      await page.keyboard.press("Shift+Tab");
      await expect(list).toHaveCount(0);
      await expect(map).toHaveCount(0);
      await expect(page.locator("body :focus")).toHaveCount(1);
      await expect(row).not.toBeFocused();
      expect(cancellations()).toBe(0);
      await page.keyboard.press("Escape");
      await expect.poll(cancellations).toBe(1);
    });

    test("the first badge fits after the strip is dragged to the bottom and the saved spot returns", async ({ page }) => {
      await page.emulateMedia({ reducedMotion: "reduce" });
      const state = bareState(seats);
      const { deliver } = await openOnlineFixture(page, state, {
        database, playerCount: seats, preferences: { multiplayerBoardLayout: "focused" },
      });
      const board = page.locator("[data-game-board-column]");
      const tab = page.locator('[data-opponent-strip] button[data-player-hud="1"]');
      const row = tab.locator("..").getByTestId("tab-more-badges");
      const savedOffset = () => page.evaluate((): { dx: number; dy: number } | undefined =>
        JSON.parse(localStorage.getItem("phase-preferences")!).state.flexLayout?.opponentHudByTableSize?.multiplayer);
      const boardBottom = async () => {
        const box = (await board.boundingBox())!;
        return box.y + box.height;
      };
      await expect(row).toHaveCount(0);
      await page.getByRole("button", { name: "Game menu", exact: true }).click();
      await page.getByRole("button", { name: "Settings", exact: true }).click();
      const settings = page.getByRole("dialog", { name: "Settings", exact: true });
      await settings.getByRole("button", { name: "Visual", exact: true }).click();
      await settings.getByRole("button", { name: "Customize layout…", exact: true }).click();
      await expect(settings).toHaveCount(0);

      const box = (await tab.boundingBox())!;
      const x = box.x + box.width / 2;
      await page.mouse.move(x, box.y + box.height / 2);
      await page.mouse.down();
      await page.mouse.move(x, height - 1, { steps: 12 });
      await page.mouse.up();
      await expect.poll(async () => (await savedOffset())?.dy ?? 0).toBeGreaterThan(0);
      await page.getByRole("button", { name: "Done", exact: true }).click();
      await expect(page.getByRole("button", { name: "Done", exact: true })).toHaveCount(0);
      await expect.poll(async () => {
        const tabBox = (await tab.boundingBox())!;
        return Math.abs(await boardBottom() - tabBox.y - tabBox.height);
      }, { message: "the badge-free tab is at the board's lower edge" }).toBeLessThanOrEqual(4);
      const saved = await savedOffset();
      const bottomPosition = (await tab.boundingBox())!.y;

      deliver({ ...state, players: state.players.map((player, id) => id === 1 ? { ...player, poison_counters: 1 } : player) }, []);
      await expect.poll(async () => {
        const box = await row.boundingBox();
        return box ? box.y + box.height - await boardBottom() : Infinity;
      }, { message: "the entire badge face fits inside the board" }).toBeLessThanOrEqual(0);
      expect(await savedOffset()).toEqual(saved);
      await tapRow(page, row);
      const list = page.getByRole("dialog", { name: await badgeListName(tab), exact: true });
      await expect(list.getByRole("img", { name: /^1 poison counter/ })).toBeVisible();
      await page.keyboard.press("Escape");
      await expect(list).toHaveCount(0);

      deliver(state, []);
      await expect(row).toHaveCount(0);
      await expect.poll(async () => (await tab.boundingBox())!.y).toBeCloseTo(bottomPosition, 0);
      expect(await savedOffset()).toEqual(saved);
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
      await expectInside(row.getByText("\u{1F3F0}", { exact: true }), row.locator('[role="img"]'), true);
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

    test("Help returns to the list; another badge row or Priority control replaces it", async ({ page }) => {
      await openSave(page, JSON.stringify(crowdedState(seats, 9)));
      const rows = page.getByTestId("tab-more-badges");
      const list = page.getByRole("dialog", { name: /^More badges for / });
      await rows.first().press("Enter");
      await expect(list).toBeFocused();
      await page.keyboard.press("?");
      await expect(page.getByPlaceholder("Search help or shortcuts")).toBeFocused();
      await page.keyboard.down("Escape");
      await expect(list).toBeFocused();
      await page.keyboard.down("Escape");
      await page.keyboard.up("Escape");
      await expect(list).toBeFocused();

      await rows.nth(1).press("Enter");
      await expect(rows.first()).toHaveAttribute("aria-expanded", "false");
      await expect(list).toBeFocused();
      const mode = page.getByTestId("bar-mode-chip").filter({ visible: true });
      await mode.focus();
      await expect(list).toHaveCount(0);
      await expect(mode).toBeFocused();
      await page.keyboard.press("ArrowDown");
      const menu = page.getByRole("menu", { name: "Priority control" });
      await expect(menu).toBeVisible();
      await page.keyboard.press("Escape");
      await expect(menu).toHaveCount(0);
      await expect(mode).toBeFocused();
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

      await expect(dialog).toBeFocused();
      await page.keyboard.press("Escape");
      await expect(dialog).toHaveCount(0);

      await row.press("Enter");
      await expect(dialog).toBeFocused();
      await row.press("Escape");
      await expect(dialog).toHaveCount(0);

      await row.press("Enter");
      await expect(dialog).toBeFocused();
      const aura = tab.getByTestId(`opponent-aura-badge-${await tab.getAttribute("data-player-hud")}`);
      await aura.focus();
      await expect(dialog).toHaveCount(0);
      await expect(aura).toBeFocused();
      await page.keyboard.press("Enter");
      const picker = page.getByRole("dialog").filter({ hasText: "Enchantments on Player" });
      await expect(picker).toBeVisible();
      await page.keyboard.press("Escape");
      await expect(picker).toHaveCount(0);
      await expect(aura).toBeFocused();

      await tapRow(page, row);
      await expect(dialog).toBeFocused();
      await page.evaluate((seat) => {
        const button = document.querySelector(`[data-opponent-strip] button[data-player-hud="${seat}"]`)!;
        button.parentElement!.style.transform = "translateY(-200vh)";
      }, await tab.getAttribute("data-player-hud"));
      await expect(tab).not.toBeInViewport();
      await expect(dialog, "moving the tab out of view closes the list").toHaveCount(0);
      await expect(tab, "automatic dismissal does not focus the offscreen tab").not.toBeFocused();
    });
});
