/// <reference lib="dom" />
import { readFileSync } from "node:fs";
import { join } from "node:path";
import { expect, test, type Page } from "@playwright/test";

interface SavedCard {
  id: number;
  name: string;
  zone: string;
  mana_cost: unknown;
  card_types: unknown;
  power: number | null;
  toughness: number | null;
  loyalty: number | null;
}

// Reuse printed permanents from a committed WASM save, but restore a neutral
// priority window: no stack, animations or first-run hints in the action rail.
const { state: saved } = JSON.parse(readFileSync(new URL("./fixtures/gameChromeDockSave.json", import.meta.url), "utf8")) as {
  state: { objects: Record<string, SavedCard>; format_config: object };
};
const { data: { state: defaults } } = JSON.parse(readFileSync(new URL("../../fixtures/adapter-contract/state_update.json", import.meta.url), "utf8")) as {
  data: { state: { players: object[] } };
};
const cards = [saved.objects[1], saved.objects[102], saved.objects[121], saved.objects[195], saved.objects[197]];
const database = Object.fromEntries(cards.map((card) => [card.name.toLowerCase(), {
  name: card.name, mana_cost: card.mana_cost, card_type: card.card_types,
  power: card.power === null ? null : String(card.power),
  toughness: card.toughness === null ? null : String(card.toughness),
  loyalty: card.loyalty === null ? null : String(card.loyalty), defense: null, oracle_text: null,
  abilities: [], triggers: [], static_abilities: [], replacements: [], keywords: [],
}]));

function boardState(seats: number) {
  let id = 1;
  const objects: SavedCard[] = [];
  const add = (card: SavedCard, owner: number, zone: string) => {
    const object = { ...card, id: id++, owner, controller: owner, zone };
    objects.push(object);
    return object.id;
  };
  const [forest, bears, needle, sorin, commander] = cards;
  const seatOrder = Array.from({ length: seats }, (_, seat) => seat);
  const players = seatOrder.map((seat) => {
    add(bears, seat, "Battlefield");
    add(forest, seat, "Battlefield");
    add(needle, seat, "Battlefield");
    if (seat === 0) add(sorin, seat, "Battlefield");
    add(commander, seat, "Command");
    return {
      ...defaults.players[0], id: seat, life: 40,
      library: Array.from({ length: 10 }, () => add(forest, seat, "Library")),
      hand: Array.from({ length: 6 }, () => add(forest, seat, "Hand")),
    };
  });
  return {
    ...defaults,
    format_config: { ...saved.format_config, max_players: seats },
    players, seat_order: seatOrder, next_object_id: id, turn_number: 2,
    priority_passing_modes: { 0: "FullControl" },
    objects: Object.fromEntries(objects.map((object) => [object.id, object])),
    battlefield: objects.filter((object) => object.zone === "Battlefield").map((object) => object.id),
    command_zone: objects.filter((object) => object.zone === "Command").map((object) => object.id),
  };
}

async function loadBoard(page: Page, seats: number, display: "full_card" | "art_crop") {
  await page.route("**/card-data.json", (route) => route.fulfill({ json: database }));
  await page.route("**/scryfall-data.json", (route) => route.fulfill({ json: {} }));
  await page.route("**/scryfall-sets.json", (route) => route.fulfill({ json: {} }));
  await page.addInitScript(({ layout, display }) => {
    localStorage.setItem("phase-preferences", JSON.stringify({
      version: 41,
      state: {
        language: "en", nativeEngineEnabled: false, animationSpeedMultiplier: 0,
        boardBackground: "none", battlefieldCardDisplay: display, cardSize: "medium",
        commandZoneDisplay: "inline", multiplayerBoardLayout: layout,
        multiplayerSplitLayoutNudgeDismissed: true, priorityPassingMode: "FullControl",
        logPanelLastChoice: "closed", dismissedFlowHelpNudge: true,
        dismissedSandboxToolsNudge: true, dismissedReportCardNudge: true,
      },
    }));
  }, { layout: seats === 2 ? "focused" : "split", display });
  await page.emulateMedia({ reducedMotion: "reduce" });
  await page.goto("/");
  await page.getByRole("button", { name: "Load Game State", exact: true }).click();
  await page.getByRole("textbox").fill(JSON.stringify(boardState(seats)));
  await page.getByRole("button", { name: "Load", exact: true }).click();
}

const traySelector = "[data-combat-phase-indicator]";
const geometry = (page: Page) => page.evaluate((tray) => {
  const visible = (selector: string) => Array.from(document.querySelectorAll(selector)).flatMap((element) => {
    const { x, y, width, height } = element.getBoundingClientRect();
    if (!width || !height || getComputedStyle(element).visibility === "hidden") return [];
    return [{
      name: element.getAttribute("data-object-id") ?? element.getAttribute("aria-label") ?? element.textContent?.trim(),
      x, y, width, height,
    }];
  });
  const cards = visible("[data-flex-zone='battlefield'] [data-permanent-card], [data-command-dock='player'] [data-object-id]");
  const hand = visible("[data-flex-zone='playerHandRow'] [data-object-id]");
  const trays = visible(tray);
  const controls = visible("[data-mobile-action-right] button, [data-mobile-action-left] button");
  const overlap = (a: typeof cards[number], b: typeof cards[number]) =>
    Math.max(0, Math.min(a.x + a.width, b.x + b.width) - Math.max(a.x, b.x)) *
    Math.max(0, Math.min(a.y + a.height, b.y + b.height) - Math.max(a.y, b.y));
  const overlaps = (items: typeof controls, surfaces: typeof cards) => items.flatMap((control) => surfaces.flatMap((card) => {
    const area = overlap(control, card);
    return area > 0.5 ? [{ control: control.name, card: card.name, area: +area.toFixed(2) }] : [];
  }));
  return { trays, controls, cards, hand, trayOverlaps: overlaps(trays, cards), controlOverlaps: overlaps(controls, cards), handOverlaps: overlaps([...trays, ...controls], hand) };
}, traySelector);

for (const [width, height, display = "full_card"] of [
  [1920, 1080], [2560, 1440], [3840, 2160], [1024, 768], [768, 1024], [1366, 1024], [1024, 1366],
  [1024, 768, "art_crop"],
] as const) {
  test.describe(`${width}x${height}${display === "art_crop" ? " art crop" : ""}`, () => {
    test.use({ viewport: { width, height }, hasTouch: width <= 1366 });
    for (const seats of [2, 4]) {
      test(`${seats} seats: corner controls clear battlefield and commander cards`, async ({ page }, testInfo) => {
        await loadBoard(page, seats, display);
        const ownArea = page.getByTestId("player-area-0");
        await expect(ownArea.locator("[data-command-dock='player'] [data-object-id]")).toBeVisible({ timeout: 30_000 });
        await expect(ownArea.locator("[data-flex-zone='support-col'] [data-permanent-card]")).toHaveCount(2);
        const tray = page.locator(traySelector);
        const phaseChip = page.getByRole("button", { name: /open phase stop settings/i });
        if (width >= 1024) {
          await expect(tray).toBeVisible();
          await expect(tray.getByRole("button")).toHaveCount(5);
        } else {
          // This layout exposes the same stops through the existing touch sheet.
          await expect(tray).toBeHidden();
          await expect(phaseChip).toBeVisible();
        }
        const logPanel = page.getByRole("region", { name: "Game log panel", exact: true });
        let closedCreatureHeight: number | undefined;
        for (const log of ["closed", "open"] as const) {
          if (log === "open") {
            await page.getByRole("button", { name: "Game menu", exact: true }).click();
            await page.getByRole("button", { name: "Open Game Log", exact: true }).click();
            await expect(logPanel).toBeVisible();
          } else {
            await expect(logPanel).toBeHidden();
          }
          if (width >= 1024) await expect(tray).toBeInViewport({ ratio: 1 });
          const layout = await geometry(page);
          await testInfo.attach(`${log} geometry`, { body: JSON.stringify(layout), contentType: "application/json" });
          const frames = process.env.CORNER_TRAY_FRAMES;
          if (frames) {
            const frame = `${width}x${height}-${seats}p-${log}${display === "art_crop" ? "-art" : ""}`;
            await page.screenshot({ path: join(frames, `${frame}.png`), animations: "disabled" });
          }
          expect(layout.cards.map((card) => card.name), `local cards, log ${log}`).toEqual(expect.arrayContaining(["1", "2", "3", "4", "5"]));
          expect.soft(layout.trayOverlaps, `tray, log ${log}`).toEqual([]);
          expect.soft(layout.controlOverlaps, `action buttons, log ${log}`).toEqual([]);
          if (display === "art_crop") {
            // With the right log open, support uses spare land width without
            // wrapping and taking height from the creature above it.
            const creature = (await ownArea.locator("[data-permanent-card='1']").boundingBox())!;
            if (closedCreatureHeight === undefined) closedCreatureHeight = creature.height;
            else expect.soft(creature.height, "opening the log preserves the creature's height").toBeGreaterThanOrEqual(closedCreatureHeight - 0.5);
          }
          if (width >= 1024 && width <= 1366) {
            for (const button of await tray.getByRole("button").all()) {
              const box = (await button.boundingBox())!;
              expect.soft(Math.min(box.width, box.height), `touch phase stop, log ${log}`).toBeGreaterThanOrEqual(44);
            }
          }
        }
      });
    }
  });
}
