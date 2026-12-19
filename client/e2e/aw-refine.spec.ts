// @ts-nocheck: scratch only, never pushed. Main against the slim bar on its own: your turn, opponent's turn, mode menu open.
// Night's Whisper ("You draw two cards and lose 2 life.") then Revitalize ("You gain 3 life. Draw a card."), each dragged
// from the hand as a player does and resolved with the main button. Card entries and abilities are the live card data.
/// <reference lib="dom" />
import { appendFileSync, mkdirSync, readFileSync, writeFileSync } from "node:fs";
import { expect, test, type Page } from "@playwright/test";

const SIDE: string = "strip";
const OUT = `/tmp/aw-refine`;
const CARDS = JSON.parse(readFileSync(new URL("./fixtures/aw-refine-cards.json", import.meta.url), "utf8"));
const envelope = JSON.parse(readFileSync(new URL("../../fixtures/adapter-contract/state_update.json", import.meta.url), "utf8"));
const native = envelope.data.state;
const HAND = ["Night's Whisper", "Revitalize", "Forest", "Island", "Forest", "Island", "Forest"];
const LANDS = ["Swamp", "Swamp", "Plains", "Plains", "Grizzly Bears", "Grizzly Bears"];


const CREATURES = ["Grizzly Bears", "Runeclaw Bear", "Hill Giant", "Gray Ogre", "Craw Wurm", "Coral Eel"];
const CROWD_LANDS = ["Swamp", "Plains", "Forest", "Island", "Mountain", "Wastes"];

function state(seats: number, tweak: (s: any) => any = (s) => s) {
  const objects = {}; let next = 1; const battlefield: number[] = [];
  const add = (owner: number, zone: string, name: string) => {
    const id = next++; const c = CARDS[name.toLowerCase()];
    objects[id] = {
      id, card_id: id, owner, controller: owner, zone, tapped: false, face_down: false, flipped: false, transformed: false,
      damage_marked: 0, dealt_deathtouch_damage: false, attached_to: null, attachments: [], counters: {}, name, base_name: name,
      power: c.power?.value ?? null, toughness: c.toughness?.value ?? null, base_power: c.power?.value ?? null, base_toughness: c.toughness?.value ?? null, loyalty: null,
      card_types: c.card_type, base_card_types: c.card_type, mana_cost: c.mana_cost, base_mana_cost: c.mana_cost, keywords: [],
      abilities: c.abilities, base_abilities: c.abilities,
      trigger_definitions: [], replacement_definitions: [], static_definitions: [], color: [], base_keywords: [], base_color: [],
      timestamp: id, entered_battlefield_turn: zone === "Battlefield" ? 1 : null,
    };
    if (zone === "Battlefield") battlefield.push(id);
    return id;
  };
  const players = Array.from({ length: seats }, (_, id) => {
    for (const name of CROWD_LANDS) add(id, "Battlefield", name);
    for (const name of CREATURES.slice(id % 2, id % 2 + 5)) add(id, "Battlefield", name);
    return { ...native.players[0], id, hand: id === 0 ? HAND.map((n) => add(0, "Hand", n)) : [],
      library: Array.from({ length: 12 }, (_, i) => add(id, "Library", i % 2 ? "Island" : "Forest")), graveyard: [] };
  });
  return tweak({ ...native, rng_seed: 1, turn_number: 4, active_player: 0, phase: "PreCombatMain", players,
    seat_order: players.map((p) => p.id), objects, battlefield, stack: [], exile: [], command_zone: [], next_object_id: next,
    format_config: { ...native.format_config, format: "FreeForAll", min_players: 2, max_players: seats },
    priority_player: 0, waiting_for: { type: "Priority", data: { player: 0 } } });
}

let catalog: unknown;
async function load(page: Page, seats: number, motion: "reduce" | "no-preference", tweak: (s: any) => any) {
  if (!catalog) catalog = await (await page.request.get("https://data.phase-rs.dev/scryfall-data.json")).json();
  await page.emulateMedia({ reducedMotion: motion });
  await page.route("**/card-data.json", (route) => route.fulfill({ json: CARDS }));
  await page.route("**/scryfall-data.json", (route) => route.fulfill({ json: catalog }));
  await page.route("**/scryfall-sets.json", (route) => route.fulfill({ json: {} }));
  await page.addInitScript(() => {
    localStorage.setItem("phase-preferences", JSON.stringify({ version: 41, state: {
      language: "en", animationSpeedMultiplier: 1, boardBackground: "none", nativeEngineEnabled: false, battlefieldCardDisplay: "art_crop",
      logPanelLastChoice: "closed", priorityPassingMode: "FullControl", dismissedFlowHelpNudge: true, dismissedSandboxToolsNudge: true,
      dismissedReportCardNudge: true, multiplayerSplitLayoutNudgeDismissed: true, masterVolume: 0, sfxVolume: 0, musicVolume: 0 } }));
  });
  await page.goto("/");
  if (SIDE === "strip") await page.evaluate(() => { document.documentElement.dataset.strip = "1"; });
  await page.getByRole("button", { name: "Load Game State", exact: true }).click();
  await page.getByRole("textbox").fill(JSON.stringify(state(seats, tweak)));
  await page.getByRole("button", { name: "Load", exact: true }).click();
  await expect(page.locator("[data-hand-card]")).toHaveCount(HAND.length);
  await page.addStyleTag({ content: "[data-rail-nudge] { display: none !important }" });
  await expect.poll(() => page.evaluate(() => {
    const images = Array.from(document.querySelectorAll<HTMLImageElement>("[data-hand-card] img"));
    return images.length >= 1 && images.every((i) => i.complete && i.naturalWidth > 0);
  }), { timeout: 60_000 }).toBe(true);
}

const away = (page: Page) => page.mouse.move(2, Math.round((page.viewportSize()?.height ?? 1080) / 2));

const SIZES = [[1024, 768, false], [1366, 768, false], [1920, 1080, false], [3840, 2160, false], [1366, 1024, true]] as const;
const SCENES = [
  ["1_your-turn", (s: any) => s],
  ["2_opponent-turn", (s: any) => ({ ...s, active_player: 1, priority_player: 0, waiting_for: { type: "Priority", data: { player: 0 } } })],
  ["3_menu-open", (s: any) => s],
] as const;
for (const seats of [2, 4]) for (const [w, h, touch] of SIZES) {
  for (const [name, tweak] of SCENES) {
    const tag = `${SIDE}_${seats}p_${w}x${h}${touch ? "t" : ""}_${name}`;
    test(`awrefine ${tag}`, async ({ browser }) => {
      test.setTimeout(300_000);
      mkdirSync(OUT, { recursive: true });
      const context = await browser.newContext({ viewport: { width: w, height: h }, deviceScaleFactor: 1, hasTouch: touch });
      const page = await context.newPage();
      await load(page, seats, "reduce", tweak);
      await away(page);
      if (name === "3_menu-open") {
        await page.getByTestId("bar-mode-chip").filter({ visible: true }).first().click();
        await expect(page.getByRole("menu", { name: "Priority control" })).toBeVisible();
        await away(page);
      }
      await page.waitForTimeout(1500);
      const m = await page.evaluate(() => {
        const row = document.querySelector<HTMLElement>('[data-flex-zone="player-row"]');
        const r = row?.getBoundingClientRect();
        const hand = Array.from(document.querySelectorAll<HTMLElement>("[data-hand-card]")).map((c) => c.getBoundingClientRect());
        const rail = document.querySelector<HTMLElement>('[data-flex-zone="actionRail"]')?.getBoundingClientRect();
        const menu = document.querySelector<HTMLElement>('[role="menu"]')?.getBoundingClientRect();
        const strip = document.querySelector<HTMLElement>("[data-player-bar-slot] [data-hud-plate]")?.getBoundingClientRect();
        return { innerHeight: window.innerHeight, rowTop: r?.top ?? null, rowBottom: r?.bottom ?? null,
          handTop: hand.length ? Math.min(...hand.map((x) => x.top)) : null, stripTop: strip?.top ?? null, stripH: strip?.height ?? null,
          rail: rail ? { l: rail.left, t: rail.top, r: rail.right, b: rail.bottom } : null,
          menu: menu ? { l: menu.left, t: menu.top, r: menu.right, b: menu.bottom } : null };
      });
      appendFileSync(`${OUT}/metrics.jsonl`, JSON.stringify({ tag, ...m }) + "\n");
      await page.screenshot({ path: `${OUT}/${tag}.png` });
      await context.close();
    });
  }
}

// One take of a turn change: End step, pass, and the bar moves to the opponent's turn.
test(`awrefine clip ${SIDE}`, async ({ browser }) => {
  test.setTimeout(300_000);
  mkdirSync(OUT, { recursive: true });
  const context = await browser.newContext({ viewport: { width: 1920, height: 1080 }, deviceScaleFactor: 1, recordVideo: { dir: `${OUT}/clip-${SIDE}`, size: { width: 1920, height: 1080 } } });
  const page = await context.newPage();
  await load(page, 2, "no-preference", (s: any) => ({ ...s, phase: "End" }));
  await away(page);
  await page.waitForTimeout(1500);
  const main = page.locator('[data-testid="action-column"] button').first();
  await main.click({ timeout: 10_000 }).catch(() => undefined);
  await page.waitForTimeout(4000);
  await page.screenshot({ path: `${OUT}/clip-${SIDE}-after.png` });
  await context.close();
});
