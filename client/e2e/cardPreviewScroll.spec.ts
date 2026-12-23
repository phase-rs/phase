import { expect, test, type Locator, type Page } from "@playwright/test";
import type { GameObject, GameState } from "../src/adapter/types";
import { openOnlineFixture } from "./onlineGameFixture";
import { database, sceneState } from "./phoneLayoutState";

test.use({ viewport: { width: 1280, height: 520 }, reducedMotion: "reduce" });

const scrollTop = (element: Locator) => element.evaluate((el) => el.scrollTop);
// The creature row can scroll at this height. Use the ordinary, unscrolled
// land row to exercise wheel forwarding from the battlefield.
const cards = ["Forest", "Mountain"];

async function openBoard(page: Page, cardPreviewMode: "follow" | "side" | "shift", surface?: "keyword" | "log" | "lands" | "support") {
  const state = sceneState("board", 2);
  const objects = state.objects as Record<number, GameObject>;
  // Keep the hand fan clear of the land row at this height.
  const player = (state.players as GameState["players"])[0];
  for (const id of player.hand) objects[id].zone = "Library";
  player.library.push(...player.hand);
  player.hand = [];
  const [forest, mountain] = cards.map((name) => Object.values(objects).find((o) => o.name === name && o.zone === "Battlefield")!);
  // Both cards need enough lines to overflow, so switching cards tests the scroll reset.
  const choices = ["Forest", "Mountain", "Island", "Sol Ring", "Giant Growth", "Counterspell", "Lightning Bolt"];
  if (surface === "keyword") {
    forest.keywords = ["Flying", "Reach"];
    // Leave room to page again after the focused keyword has scrolled away.
    choices.push("Swamp", "Plains", "Llanowar Elves", "Serra Angel", "Grizzly Bears", "Opt", "Shock");
  }
  forest.chosen_attributes = mountain.chosen_attributes = choices.map((value) => ({ type: "CardName", value }));
  if (surface === "lands" || surface === "support") {
    const source = surface === "lands" ? forest
      : Object.values(objects).find((o) => o.name === "Sol Ring" && o.zone === "Battlefield")!;
    source.chosen_attributes = forest.chosen_attributes;
    for (let id = 200; id < 230; id++) {
      objects[id] = { ...source, id, card_id: id, name: `${source.name} ${id}` };
      (state.battlefield as number[]).push(id);
    }
  }
  const images = Object.fromEntries(cards.map((name, i) => [name.toLowerCase(), {
    name, mana_cost: "", cmc: 0, type_line: "", colors: [], color_identity: [], keywords: [],
    oracle_id: `00000000-0000-4000-8000-00000000000${i}`, face_names: [name.toLowerCase()],
    faces: [{ normal: `https://cards.scryfall.io/normal/front/0/0/${i}.jpg` }],
  }]));
  await page.route("https://{cards,backs}.scryfall.io/**", (route) => route.fulfill({
    contentType: "image/svg+xml", body: '<svg xmlns="http://www.w3.org/2000/svg" width="488" height="680"><rect width="488" height="680"/></svg>',
  }));
  const { deliver } = await openOnlineFixture(page, state, {
    database, images, playerCount: 2,
    preferences: {
      cardPreviewMode, logPanelLastChoice: surface === "log" ? "open" : "closed",
      collapseLands: surface === "lands" ? "on" : "off",
      collapseSupport: surface === "support" ? "on" : "off",
    },
  });
  const source = (card: GameObject) => page.locator(`[data-permanent-card="${card.id}"]`).filter({ visible: true }).first();
  if (surface !== "lands") await expect(source(forest)).toBeVisible();
  if (surface === "log") {
    deliver(state, [], Array.from({ length: 60 }, (_, i) => {
      const card = i % 2 ? mountain : forest;
      return {
        seq: i + 1, turn: 3, phase: "PreCombatMain", category: "Stack",
        presentation: { importance: "Essential", tone: "Informational", boundary: "None", visibility: "Public" },
        segments: [{ type: "CardName", value: { object_id: card.id, name: card.name } }],
      };
    }));
  }
  const preview = page.locator("[data-card-preview]");
  const info = preview.locator("[data-preview-info]");
  const hint = preview.getByText("PgUp / PgDn");
  return { preview, info, hint, first: source(forest), second: source(mountain) };
}

for (const mode of ["side", "shift"] as const) {
  test(`${mode} preview fits a short window and pages only the details`, async ({ page }) => {
    const { preview, info, hint, first, second } = await openBoard(page, mode);
    if (mode === "shift") await page.keyboard.down("Shift");
    await first.hover();
    const image = preview.getByAltText(cards[0], { exact: true });
    await expect(image).toBeInViewport({ ratio: 1 });
    await expect(preview).toBeInViewport({ ratio: 1 });
    // The loaded face can replace the initial image node. Measure the live
    // image and its intrinsic dimensions together, after that replacement.
    await expect.poll(() => image.evaluateAll((images) => {
      const img = images[0] as HTMLImageElement | undefined;
      if (!img || img.naturalWidth !== 488 || img.naturalHeight !== 680) return 0;
      const { width, height } = img.getBoundingClientRect();
      return width / height;
    })).toBeCloseTo(488 / 680, 2);
    await expect(hint).toBeInViewport({ ratio: 1 });
    const last = info.getByText("Card name: Lightning Bolt");
    await expect(last).not.toBeInViewport();
    await page.mouse.wheel(0, 20);
    await expect.poll(() => scrollTop(info)).toBeGreaterThan(0);
    await page.keyboard.press("PageUp");
    await expect.poll(() => scrollTop(info)).toBe(0);
    await page.keyboard.press("PageDown");
    await expect.poll(() => scrollTop(info)).toBeGreaterThan(0);
    await page.mouse.wheel(0, 1000);
    await expect(last).toBeInViewport({ ratio: 1 });
    await expect(image).toBeInViewport({ ratio: 1 });

    await second.hover();
    await expect(preview.getByAltText(cards[1], { exact: true })).toBeVisible();
    await expect(hint).toBeVisible();
    await expect.poll(() => scrollTop(info)).toBe(0);
    await page.setViewportSize({ width: 1280, height: 1000 });
    await second.hover();
    await expect(last).toBeInViewport({ ratio: 1 });
    await expect(hint).toBeHidden();
  });
}

test("paging hides a focused keyword's tooltip until the keyword returns", async ({ page }) => {
  const { info, first } = await openBoard(page, "side", "keyword");
  await first.hover();
  const keywords = info.locator('[aria-describedby^="card-preview-keyword-"]');
  await keywords.first().focus();
  await page.keyboard.press("Tab");
  const keyword = keywords.nth(1);
  await expect(keyword).toBeFocused();
  const tooltip = page.locator(`#${await keyword.getAttribute("aria-describedby")}`);
  await expect(keyword).toBeInViewport();
  await expect(tooltip).toBeVisible();

  await page.keyboard.press("PageDown");
  await page.keyboard.press("PageDown");
  await expect(keyword).not.toBeInViewport();
  await expect(tooltip).toBeHidden();
  const before = await scrollTop(info);
  await page.keyboard.press("PageDown");
  await expect.poll(() => scrollTop(info)).toBeGreaterThan(before);
  await expect(keyword).toBeFocused();
  await expect(tooltip).toBeHidden();

  for (let i = 0; i < 3; i++) await page.keyboard.press("PageUp");
  await expect(keyword).toBeInViewport();
  await expect(tooltip).toBeVisible();
});

test("a docked preview leaves the log clickable and scrollable", async ({ page }) => {
  const { preview, info } = await openBoard(page, "side", "log");
  const log = page.locator("[data-game-log-panel] [role=region]");
  const links = log.locator("button[data-segment=CardName]");
  await links.last().click();
  await expect(preview.getByAltText(cards[1], { exact: true })).toBeVisible();
  await expect.poll(() => info.evaluate((el) => el.scrollHeight - el.clientHeight)).toBeGreaterThan(0);
  const logLeft = await log.evaluate((el) => el.getBoundingClientRect().left);
  await expect.poll(() => info.evaluate((el) => el.getBoundingClientRect().right)).toBeLessThanOrEqual(logLeft);
  await info.hover();
  await page.mouse.wheel(0, 60);
  await expect.poll(() => scrollTop(info)).toBeGreaterThan(0);
  await links.nth(-2).click();
  await expect(preview.getByAltText(cards[0], { exact: true })).toBeVisible();
  const before = await scrollTop(log);
  await page.mouse.wheel(0, -180);
  await expect.poll(() => scrollTop(log)).toBeLessThan(before);
});

test("paging keys stay with the focused log filters", async ({ page }) => {
  const { info, hint, first } = await openBoard(page, "side", "log");
  const log = page.locator("[data-game-log-panel]");
  await log.getByRole("button", { name: /^Filters/ }).click();
  const filter = log.getByRole("button", { name: "Combat", exact: true });
  await filter.focus();
  await first.hover();
  await expect.poll(() => info.evaluate((el) => el.scrollHeight - el.clientHeight)).toBeGreaterThan(0);
  await expect(filter).toBeFocused();
  const categories = filter.locator("..");
  await page.keyboard.press("PageDown");
  await expect.poll(() => scrollTop(categories)).toBeGreaterThan(0);
  expect(await scrollTop(info)).toBe(0);
  await page.keyboard.press("PageUp");
  await expect.poll(() => scrollTop(categories)).toBe(0);
  await expect(hint).toBeHidden();
});

for (const [mode, zone] of [["side", "lands"], ["side", "support"], ["follow", "lands"], ["follow", "support"]] as const) {
  test(`${mode} preview from the ${zone} drawer pages to its last row while the wheel scrolls the drawer`, async ({ page }) => {
    const { info, hint } = await openBoard(page, mode, zone);
    const launcher = page.getByTestId("player-area-0").getByRole("button", { name: new RegExp(`^Open ${zone} drawer`) });
    // The library can cover the centre of the lands button. Its count
    // remains exposed on the right, even with the card back loaded.
    if (zone === "lands") await launcher.getByText(/^\d+$/).click();
    else await launcher.click();
    const dialog = page.getByRole("dialog");
    const drawer = dialog.locator("[data-card-swing-clip]").first();
    await expect(drawer).toBeVisible();
    await expect(dialog).toBeFocused();
    // Aim at the bottom of the visible cards, where the docked scroll body
    // would otherwise take the wheel before it could reach the right drawer.
    const point = await drawer.locator("[data-permanent-card]").evaluateAll((cards) =>
      cards.map((el) => el.getBoundingClientRect())
        .map((rect) => ({ x: rect.x + rect.width / 2, y: rect.y + rect.height / 2 }))
        .find(({ y }) => y > innerHeight - 90 && y < innerHeight - 16));
    expect(point).toBeDefined();
    await page.mouse.move(point!.x, point!.y);
    await expect.poll(() => info.evaluate((el) => el.scrollHeight - el.clientHeight)).toBeGreaterThan(0);
    expect(await drawer.evaluate((el) => el.scrollHeight - el.clientHeight)).toBeGreaterThan(0);
    await page.mouse.wheel(0, 180);
    await expect.poll(() => scrollTop(drawer)).toBeGreaterThan(0);

    // The wheel can bring another card under the pointer. Page the preview that is open now.
    const last = info.getByText("Card name: Lightning Bolt");
    await expect(last).not.toBeInViewport();
    const before = await scrollTop(drawer);
    for (let i = 0; i < 3; i++) await page.keyboard.press("PageDown");
    await expect(last).toBeInViewport({ ratio: 1 });
    await expect(hint).toBeInViewport({ ratio: 1 });
    expect(await scrollTop(drawer)).toBe(before);
    for (let i = 0; i < 3; i++) await page.keyboard.press("PageUp");
    await expect.poll(() => scrollTop(info)).toBe(0);
  });
}
