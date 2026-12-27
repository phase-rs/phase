/// <reference lib="dom" />
import { readFileSync } from "node:fs";
import { expect, test, type Locator } from "@playwright/test";
import type { GameObject } from "../src/adapter/types.ts";
import { gameObjectFactory } from "../src/test/factories/gameObjectFactory.ts";
import { gameStateFactory } from "../src/test/factories/gameStateFactory.ts";

interface PrintedCard {
  name: string;
  card_type: GameObject["card_types"];
  mana_cost: GameObject["mana_cost"];
  scryfall_oracle_id: string;
}

function loadPrinted(key: string): PrintedCard {
  const fixture = new URL(`../../crates/engine/tests/fixtures/integration_cards/${key[0]}.jsonl`, import.meta.url);
  const row = readFileSync(fixture, "utf8").split("\n").find((line) => line.startsWith(`{"key":${JSON.stringify(key)},`));
  if (!row) throw new Error(`Missing printed card fixture for ${key}`);
  return JSON.parse(row).card;
}

function cardObject(card: PrintedCard, id: number, owner: number, zone: "Battlefield" | "Library") {
  return gameObjectFactory.ownedBy(owner).withId(id).params({
    name: card.name, zone, timestamp: id, card_types: card.card_type, mana_cost: card.mana_cost,
    entered_battlefield_turn: zone === "Battlefield" ? 1 : null,
    printed_ref: { oracle_id: card.scryfall_oracle_id, face_name: card.name },
  }).build();
}

test("Evolving Wilds riffles without blocking a board click", async ({ page }) => {
  const cards = ["evolving wilds", "forest", "mountain", "island", "plains", "terramorphic expanse"].map(loadPrinted);
  const [wilds, forest, mountain, island, plains, expanse] = cards;
  const base = JSON.parse(readFileSync(new URL("../../fixtures/adapter-contract/state_update.json", import.meta.url), "utf8")).data.state;
  const board = {
    ...base,
    ...gameStateFactory.withPlayers({ id: 0, library: [11, 12, 13, 14] }, { id: 1, library: [21, 22] })
      .withObjects(cardObject(wilds, 10, 0, "Battlefield"), cardObject(forest, 11, 0, "Library"),
        cardObject(mountain, 12, 0, "Library"), cardObject(island, 13, 0, "Library"), cardObject(plains, 14, 0, "Library"),
        cardObject(expanse, 16, 0, "Battlefield"), cardObject(plains, 21, 1, "Library"), cardObject(island, 22, 1, "Library"))
      .onTurn(2).priority(0).build(),
    next_timestamp: 23,
  };
  await page.clock.install();
  await page.setViewportSize({ width: 1920, height: 1080 });
  await page.emulateMedia({ reducedMotion: "no-preference" });
  await page.route("**/card-data.json", (route) => route.fulfill({
    json: Object.fromEntries(cards.map((card) => [card.name.toLowerCase(), card])),
  }));
  await page.route("**/scryfall-*.json", (route) => route.fulfill({ json: {} }));
  await page.addInitScript(() => {
    localStorage.setItem("phase-preferences", JSON.stringify({ version: 43, state: {
      language: "en", nativeEngineEnabled: false, cardAnimationStyle: "classic", animationSpeedMultiplier: 0.1,
      pacingMultipliers: { effects: 2, combat: 1, banners: 1 },
      priorityPassingMode: "FullControl", dismissedFlowHelpNudge: true, dismissedSandboxToolsNudge: true,
      multiplayerSplitLayoutNudgeDismissed: true, dismissedReportCardNudge: true, masterVolume: 0,
    } }));
  });
  await page.goto("/");
  await page.getByRole("button", { name: "Load Game State", exact: true }).click();
  await page.getByRole("textbox").fill(JSON.stringify(board));
  await page.getByRole("button", { name: "Load", exact: true }).click();

  const source = page.locator('[data-permanent-card="10"]');
  await expect(source).toBeVisible({ timeout: 60_000 });
  await source.click();
  await expect(source).toHaveCount(0);
  await page.getByRole("button", { name: "Resolve", exact: true }).filter({ visible: true }).click();
  const search = page.getByRole("dialog", { name: "Search Library", exact: true });
  await search.getByRole("button").filter({ has: page.getByRole("img", { name: "Forest", exact: true }) }).click();
  // Hold from the first CSS frame, before the report can mount the riffle.
  const pause = await page.addStyleTag({ content: "[data-library-riffle] { animation-play-state: paused !important; }" });
  await page.clock.pauseAt(await page.evaluate(() => Date.now() + 1000));
  // Native clicks do not need Playwright's actionability frames while the clock is stopped.
  const click = async (target: Locator) => {
    const box = await target.boundingBox();
    if (!box) throw new Error(`Missing click target: ${target}`);
    await page.mouse.click(box.x + box.width / 2, box.y + box.height / 2);
  };
  await click(search.getByRole("button", { name: "Confirm", exact: true }));

  const pile = page.locator('[data-library-pile="0"]');
  const riffle = pile.locator(":scope > [data-library-riffle]");
  // The count confirms the search has committed, not just that its dialog closed.
  await expect.poll(async () => {
    await page.clock.runFor(16);
    return [await riffle.count(), await pile.locator("[data-pile-count]").textContent(), await search.count()];
  }, { intervals: [20] }).toEqual([1, "3", 0]);
  const activeRiffle = await riffle.elementHandle();
  const { duration, moved, hitsPile } = await activeRiffle.evaluate(async (wrapper) => {
    const back = wrapper.firstElementChild!;
    const spread = wrapper.getAnimations().find((animation) =>
      animation instanceof CSSAnimation && animation.animationName === "library-riffle-spread");
    if (!spread?.effect) throw new Error("Riffle spread animation is missing");
    await spread.ready;
    const { delay, duration: spreadMs } = spread.effect.getComputedTiming();
    spread.currentTime = delay ?? null;
    const resting = getComputedStyle(back).transform;
    spread.currentTime = Number(delay ?? 0) + Number(spreadMs) * 0.4;
    const moved = getComputedStyle(back).transform !== resting;

    const pile = wrapper.parentElement!;
    const { x, y, width, height } = pile.getBoundingClientRect();
    const hit = document.elementFromPoint(x + width / 2, y + height / 2);
    return {
      duration: Math.min(...getComputedStyle(wrapper).animationDuration.split(",").map(parseFloat)),
      moved,
      hitsPile: hit?.closest("[data-library-pile]") === pile && !hit.closest("[data-library-riffle]"),
    };
  });
  expect(duration).toBeGreaterThanOrEqual(0.6);
  expect(moved).toBe(true);
  expect(hitsPile).toBe(true);
  const secondLand = page.locator('[data-permanent-card="16"]');
  const clickProof = await secondLand.evaluateHandle((land, { wrapper, duration }) => {
    const proof = { landedDuringRiffle: false };
    const startedAt = Number(wrapper.getAttribute("data-riffle-started-at") ?? NaN);
    land.addEventListener("click", (event) => {
      proof.landedDuringRiffle = event.isTrusted && wrapper.isConnected
        && performance.now() < startedAt + duration * 1000
        && wrapper.getAnimations().some(
          (animation) => animation.playState === "paused" && animation.effect?.getComputedTiming().progress != null,
        );
    }, { capture: true, once: true });
    return proof;
  }, { wrapper: activeRiffle, duration });
  await click(secondLand);
  expect((await clickProof.jsonValue()).landedDuringRiffle).toBe(true);
  await pause.evaluate((style) => style.remove());
  await page.clock.resume();
  await expect(secondLand).toHaveCount(0);
  await expect(riffle).toHaveCount(0);
});
