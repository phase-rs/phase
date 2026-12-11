/// <reference lib="dom" />
import { readFileSync } from "node:fs";
import { join } from "node:path";
import { expect, test, type Page } from "@playwright/test";

// No app imports: this spec is also checked by the DOM-less Node TS project.
// In Customize Layout the seam between the lands and support columns is a
// resize grip. A real mouse or finger pressing it must move it; this spec
// presses it where a player would, without any style injected to clear the way.
type NativeState = Record<string, unknown> & { players: Array<Record<string, unknown> & { id: number }> };
const contract = JSON.parse(readFileSync(new URL("../../fixtures/adapter-contract/state_update.json", import.meta.url), "utf8")) as { data: { state: NativeState } };
const objectContract = JSON.parse(readFileSync(new URL("../../fixtures/adapter-contract/game_object.json", import.meta.url), "utf8")) as Record<string, unknown>;

const forest = {
  name: "Forest", mana_cost: { type: "NoCost" }, card_type: { supertypes: ["Basic"], core_types: ["Land"], subtypes: ["Forest"] },
  power: null, toughness: null, loyalty: null, defense: null, oracle_text: "({T}: Add {G}.)",
  abilities: [], triggers: [], static_abilities: [], replacements: [], keywords: [],
};
// Sol Ring has no abilities here: the engine is not asked to play it, only to
// restore it, so that an artifact sits in the support column beside the lands.
const solRing = {
  name: "Sol Ring", mana_cost: { type: "Cost", shards: [], generic: 1 }, card_type: { supertypes: [], core_types: ["Artifact"], subtypes: [] },
  power: null, toughness: null, loyalty: null, defense: null, oracle_text: "{T}: Add {C}{C}.",
  abilities: [], triggers: [], static_abilities: [], replacements: [], keywords: [],
};
const database = { forest, "sol ring": solRing };

function object(id: number, card: typeof forest, owner: number, zone: string) {
  return {
    ...objectContract,
    id, card_id: id, owner, controller: owner, zone,
    name: card.name, base_name: card.name,
    card_types: card.card_type, base_card_types: card.card_type,
    mana_cost: card.mana_cost, base_mana_cost: card.mana_cost,
    power: null, base_power: null, toughness: null, base_toughness: null, loyalty: null, base_loyalty: null,
    color: [], base_color: [], keywords: [], base_keywords: [], abilities: [], base_abilities: [],
    trigger_definitions: [], base_trigger_definitions: [], static_definitions: [], base_static_definitions: [],
    replacement_definitions: [], base_replacement_definitions: [], counters: {}, timestamp: 1,
  };
}

function boardState(seats: number) {
  const native = contract.data.state;
  const template = native.players[0];
  let next = 1;
  const objects: Array<ReturnType<typeof object>> = [];
  const add = (card: typeof forest, owner: number, zone: string) => {
    const made = object(next++, card, owner, zone);
    objects.push(made);
    return made.id;
  };
  const players = Array.from({ length: seats }, (_, id) => {
    add(forest, id, "Battlefield");
    add(solRing, id, "Battlefield");
    return {
      ...template, id, graveyard: [],
      library: Array.from({ length: 5 }, () => add(forest, id, "Library")),
      hand: Array.from({ length: 6 }, () => add(forest, id, "Hand")),
    };
  });
  return {
    ...native,
    turn_number: 2, active_player: 0, phase: "PreCombatMain",
    players, seat_order: players.map((player) => player.id),
    objects: Object.fromEntries(objects.map((made) => [made.id, made])),
    battlefield: objects.filter((made) => made.zone === "Battlefield").map((made) => made.id),
    stack: [], exile: [], command_zone: [], next_object_id: next,
    priority_player: 0, priority_passing_modes: { 0: "FullControl" },
    waiting_for: { type: "Priority", data: { player: 0 } },
  };
}

async function load(page: Page, seats: number) {
  await page.emulateMedia({ reducedMotion: "reduce" });
  await page.route("**/card-data.json", (route) => route.fulfill({ json: database }));
  await page.route("**/scryfall-data.json", (route) => route.fulfill({ json: {} }));
  await page.route("**/scryfall-sets.json", (route) => route.fulfill({ json: {} }));
  await page.addInitScript((layout) => {
    localStorage.setItem("phase-preferences", JSON.stringify({
      version: 42,
      state: {
        language: "en", nativeEngineEnabled: false, animationSpeedMultiplier: 0, boardBackground: "none",
        multiplayerBoardLayout: layout, multiplayerSplitLayoutNudgeDismissed: true, priorityPassingMode: "FullControl",
        logPanelLastChoice: "closed", dismissedFlowHelpNudge: true, dismissedSandboxToolsNudge: true,
        masterVolume: 0, sfxVolume: 0, musicVolume: 0,
      },
    }));
  }, seats === 2 ? "focused" : "split");
  await page.goto("/");
  await page.getByRole("button", { name: "Load Game State", exact: true }).click();
  await page.getByRole("textbox").fill(JSON.stringify(boardState(seats)));
  await page.getByRole("button", { name: "Load", exact: true }).click();
  await expect(page.getByTestId("player-area-0")).toBeVisible();
}

async function openLog(page: Page) {
  await page.getByRole("button", { name: "Game menu", exact: true }).click();
  await page.getByRole("button", { name: "Open Game Log", exact: true }).click();
  await expect(page.getByRole("region", { name: "Game log panel", exact: true })).toBeVisible();
}

/** What the press at the seam's centre lands on, and where the seam is. */
const seamReading = (page: Page) => page.evaluate(() => {
  const handle = document.querySelector("[data-flex-splitter='lands-support']")!;
  const box = handle.getBoundingClientRect();
  const x = box.x + box.width / 2;
  const y = box.y + box.height / 2;
  const top = document.elementFromPoint(x, y);
  const describe = (element: Element | null) => element === null ? "nothing" : `${element.tagName.toLowerCase()}${
    element.getAttribute("data-flex-zone") ? `[data-flex-zone=${element.getAttribute("data-flex-zone")}]` : ""}${
    element.getAttribute("data-debug-label") ? `[${element.getAttribute("data-debug-label")}]` : ""}`;
  const lands = document.querySelector("[data-flex-zone='lands-col']")!.getBoundingClientRect();
  const support = document.querySelector("[data-flex-zone='support-col']")!.getBoundingClientRect();
  return {
    x, y, width: box.width, height: box.height,
    hits: handle.contains(top),
    covering: handle.contains(top) ? "the seam" : `${describe(top)} inside ${describe(top?.closest("[data-flex-zone]") ?? null)}`,
    landsWidth: lands.width, supportWidth: support.width,
  };
});

// The seam is a control a player really reaches: with the transparent resting
// hand strip lying over the battlefield's lowest row, a press near the bottom of
// the handle must still be the handle's (the strip lets presses outside its cards
// through), at every size from a tablet to 4K and on both pointers.
const sizes = [
  [1024, 768, true], [1366, 1024, true], [1024, 1366, true], [1440, 900, false], [1920, 1080, false], [3840, 2160, false],
] as const;
for (const [width, height, touch] of sizes) {
  test.describe(`${width}x${height}${touch ? " touch" : ""}`, () => {
    test.use({ viewport: { width, height }, hasTouch: touch });
    for (const log of ["closed", "open"] as const) {
      test(`the lands/support seam follows a drag of its grip with the log ${log}`, async ({ page }, testInfo) => {
        await load(page, 2);
        if (log === "open") await openLog(page);
        await page.keyboard.press("Control+Shift+L");
        const splitter = page.locator("[data-game-board-column] [data-flex-splitter='lands-support']");
        await expect(splitter).toBeVisible();
        const frames = process.env.SEAM_FRAMES;
        const frame = (name: string) => frames ? page.screenshot({ path: join(frames, `${width}x${height}-${log}-${name}.png`), animations: "disabled" }) : Promise.resolve(undefined);
        await frame("before");

        // Premise: the press lands on the seam, not on something lying over it.
        const before = await seamReading(page);
        await testInfo.attach("seam before", { body: JSON.stringify(before), contentType: "application/json" });
        expect(before.covering, "what a press at the seam's centre lands on").toBe("the seam");

        const targetX = before.x + Math.min(before.supportWidth, before.landsWidth) * 0.25;
        await page.mouse.move(before.x, before.y);
        await page.mouse.down();
        await page.mouse.move(targetX, before.y, { steps: 8 });
        const during = await seamReading(page);
        await frame("during");
        await page.mouse.up();
        await page.mouse.move(2, 2);
        await testInfo.attach("seam during", { body: JSON.stringify(during), contentType: "application/json" });
        // The seam follows the pointer (the store clamps and snaps near an even split).
        expect(Math.abs(during.x - targetX), "the seam ends within a few pixels of the pointer").toBeLessThanOrEqual(4);
        expect(Math.abs(during.landsWidth - before.landsWidth), "the columns changed width").toBeGreaterThan(5);
      });
    }
  });
}
