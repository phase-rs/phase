/// <reference lib="dom" />
import { readFileSync } from "node:fs";
import { expect, test } from "@playwright/test";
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

test("Evolving Wilds riffles without intercepting hits on the library pile", async ({ page }) => {
  page.setDefaultTimeout(15_000);
  const cards = ["evolving wilds", "forest", "mountain", "island", "plains"].map(loadPrinted);
  const [wilds, forest, mountain, island, plains] = cards;
  const base = JSON.parse(readFileSync(new URL("../../fixtures/adapter-contract/state_update.json", import.meta.url), "utf8")).data.state;
  const board = {
    ...base,
    ...gameStateFactory.withPlayers({ id: 0, library: [11, 12, 13, 14] }, { id: 1, library: [21, 22] })
      .withObjects(cardObject(wilds, 10, 0, "Battlefield"), cardObject(forest, 11, 0, "Library"),
        cardObject(mountain, 12, 0, "Library"), cardObject(island, 13, 0, "Library"), cardObject(plains, 14, 0, "Library"),
        cardObject(plains, 21, 1, "Library"), cardObject(island, 22, 1, "Library"))
      .onTurn(2).priority(0).build(),
    next_timestamp: 23,
  };
  await page.setViewportSize({ width: 1920, height: 1080 });
  await page.emulateMedia({ reducedMotion: "no-preference" });
  await page.route("**/card-data.json", (route) => route.fulfill({
    json: Object.fromEntries(cards.map((card) => [card.name.toLowerCase(), card])),
  }));
  await page.route("**/scryfall-*.json", (route) => route.fulfill({ json: {} }));
  await page.addInitScript(() => {
    localStorage.setItem("phase-preferences", JSON.stringify({ version: 43, state: {
      language: "en", nativeEngineEnabled: false, cardAnimationStyle: "classic", animationSpeedMultiplier: 2,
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
  const pileSelector = '[data-library-pile="0"]';
  const riffleSelector = `${pileSelector} > [data-library-riffle]`;
  // Arm before Confirm so slow test-driver round trips cannot miss the live frames.
  const observation = await page.evaluateHandle((selector) => {
    const proof = { appeared: false, ended: false, duration: 0, moved: false, hitsPile: false, intercepts: false };
    let wrapper: Element | null = null;
    let initialTransform: string | undefined;
    const deadline = performance.now() + 30_000;
    const sample = () => {
      if (wrapper && !wrapper.isConnected) {
        proof.ended = true;
        return;
      }
      wrapper ??= document.querySelector(selector);
      const back = wrapper?.lastElementChild;
      const pile = wrapper?.parentElement;
      if (wrapper && back && pile) {
        proof.appeared = true;
        proof.duration ||= Math.min(...getComputedStyle(wrapper).animationDuration.split(",").map(parseFloat));
        const transform = getComputedStyle(back).transform;
        initialTransform ??= transform;
        proof.moved ||= transform !== initialTransform;
        const { x, y, width, height } = pile.getBoundingClientRect();
        // The answered dialog host still sits above the board until commit.
        const hits = document.elementsFromPoint(x + width / 2, y + height / 2);
        proof.hitsPile ||= hits.some((hit) => hit.closest("[data-library-top-cast]")?.parentElement === pile);
        proof.intercepts ||= hits.some((hit) => hit.closest("[data-library-riffle]") != null)
          || getComputedStyle(wrapper).pointerEvents !== "none"
          || Array.from(wrapper.querySelectorAll("*")).some((node) => getComputedStyle(node).pointerEvents !== "none");
      }
      if (performance.now() < deadline) requestAnimationFrame(sample);
    };
    requestAnimationFrame(sample);
    return proof;
  }, riffleSelector);
  await search.getByRole("button", { name: "Confirm", exact: true }).click();
  await expect.poll(() => observation.evaluate((proof) => proof.appeared), {
    timeout: 10_000, message: "Confirming the library search should start a riffle",
  }).toBe(true);
  await expect.poll(() => observation.evaluate((proof) => proof.ended), {
    timeout: 5_000, message: "The riffle should leave the pile after playing",
  }).toBe(true);
  const proof = await observation.jsonValue();
  expect(proof).toMatchObject({ moved: true, hitsPile: true, intercepts: false });
  expect(proof.duration).toBeGreaterThanOrEqual(0.6);
  await expect(page.locator(`${pileSelector} [data-pile-count]`)).toHaveText("3");
  await expect(page.locator(riffleSelector)).toHaveCount(0);
});
