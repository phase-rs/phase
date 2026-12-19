// @ts-nocheck: scratch only, never pushed. Main against the slim bar on its own: your turn, opponent's turn, mode menu open.
// Night's Whisper ("You draw two cards and lose 2 life.") then Revitalize ("You gain 3 life. Draw a card."), each dragged
// from the hand as a player does and resolved with the main button. Card entries and abilities are the live card data.
/// <reference lib="dom" />
import { appendFileSync, mkdirSync, readFileSync, writeFileSync } from "node:fs";
import { expect, test, type Page } from "@playwright/test";

const OUT = `/tmp/aw-c15`;
const CARDS = JSON.parse(readFileSync(new URL("./fixtures/aw-life-cards.json", import.meta.url), "utf8"));
const envelope = JSON.parse(readFileSync(new URL("../../fixtures/adapter-contract/state_update.json", import.meta.url), "utf8"));
const native = envelope.data.state;
const HAND = ["Night's Whisper", "Revitalize", "Forest", "Island", "Forest", "Island", "Forest"];
const LANDS = ["Swamp", "Swamp", "Plains", "Plains", "Grizzly Bears", "Grizzly Bears"];
const SEATS = 2;

function state(lands: string[] = LANDS, tweak: (s: any) => any = (s) => s) {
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
  const players = Array.from({ length: SEATS }, (_, id) => {
    if (id === 0) for (const name of lands) add(0, "Battlefield", name);
    return { ...native.players[0], id, hand: id === 0 ? HAND.map((n) => add(0, "Hand", n)) : [],
      library: Array.from({ length: 12 }, (_, i) => add(id, "Library", i % 2 ? "Island" : "Forest")), graveyard: [] };
  });
  return tweak({ ...native, rng_seed: 1, turn_number: 4, active_player: 0, phase: "PreCombatMain", players,
    seat_order: players.map((p) => p.id), objects, battlefield, stack: [], exile: [], command_zone: [], next_object_id: next,
    format_config: { ...native.format_config, format: "FreeForAll", min_players: 2, max_players: SEATS },
    priority_player: 0, waiting_for: { type: "Priority", data: { player: 0 } } });
}

let catalog: unknown;
async function load(page: Page, strip: number, motion: "reduce" | "no-preference", lands?: string[], tweak?: (s: any) => any, prefs: Record<string, unknown> = {}) {
  if (!catalog) catalog = await (await page.request.get("https://data.phase-rs.dev/scryfall-data.json")).json();
  await page.emulateMedia({ reducedMotion: motion });
  await page.route("**/card-data.json", (route) => route.fulfill({ json: CARDS }));
  await page.route("**/scryfall-data.json", (route) => route.fulfill({ json: catalog }));
  await page.route("**/scryfall-sets.json", (route) => route.fulfill({ json: {} }));
  await page.addInitScript((prefs) => {
    localStorage.setItem("phase-preferences", JSON.stringify({ version: 41, state: { ...prefs,
      language: "en", animationSpeedMultiplier: 1, boardBackground: "none", nativeEngineEnabled: false, battlefieldCardDisplay: "art_crop",
      logPanelLastChoice: "closed", priorityPassingMode: "FullControl", dismissedFlowHelpNudge: true, dismissedSandboxToolsNudge: true,
      dismissedReportCardNudge: true, multiplayerSplitLayoutNudgeDismissed: true, masterVolume: 0, sfxVolume: 0, musicVolume: 0 } }));
  }, prefs);
  await page.goto("/");
  await page.evaluate((n) => { document.documentElement.dataset.strip = String(n); }, strip);
  await page.getByRole("button", { name: "Load Game State", exact: true }).click();
  await page.getByRole("textbox").fill(JSON.stringify(state(lands, tweak)));
  await page.getByRole("button", { name: "Load", exact: true }).click();
  await expect(page.locator("[data-hand-card]")).toHaveCount(HAND.length);
  await page.addStyleTag({ content: "[data-rail-nudge] { display: none !important }" });
  await expect.poll(() => page.evaluate(() => {
    const images = Array.from(document.querySelectorAll<HTMLImageElement>("[data-hand-card] img"));
    // Every hand card's art has loaded (narrow screens may draw smaller images, so no size floor beyond "loaded").
    return images.length >= 1 && images.every((i) => i.complete && i.naturalWidth > 0);
  }), { timeout: 60_000 }).toBe(true);
}

const away = (page: Page) => page.mouse.move(2, Math.round((page.viewportSize()?.height ?? 1080) / 2));

const SIZES = [[1366, 768], [1920, 1080], [2560, 1080], [3440, 1440], [3840, 2160], [5120, 2160]] as const;
const SCENES = [
  ["1_your-turn", (s: any) => s],
  ["2_opponent-turn", (s: any) => ({ ...s, active_player: 1, priority_player: 0, waiting_for: { type: "Priority", data: { player: 0 } } })],
  ["3_menu-open", (s: any) => s],
] as const;
for (const strip of [1]) for (const [w, h] of SIZES) {
  for (const [name, tweak] of SCENES) {
    test(`awstrip${strip} ${w}x${h} ${name}`, async ({ browser }) => {
      test.setTimeout(240_000);
      mkdirSync(OUT, { recursive: true });
      const context = await browser.newContext({ viewport: { width: w, height: h }, deviceScaleFactor: 1, hasTouch: false });
      const page = await context.newPage();
      await load(page, strip, "reduce", undefined, tweak, {});
      await away(page);
      if (name === "3_menu-open") {
        await page.getByTestId("bar-mode-chip").filter({ visible: true }).first().click();
        await expect(page.getByRole("menu", { name: "Priority control" })).toBeVisible();
        await away(page);
      }
      await page.waitForTimeout(1500);
      await page.screenshot({ path: `${OUT}/d${strip}_${w}x${h}_${name}.png` });
      await context.close();
    });
  }
}
