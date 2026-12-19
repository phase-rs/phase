// @ts-nocheck: scratch only, never pushed. Counts the motions .corner-action-button starts per step change: every
// Element.animate call, transitionrun and animationstart, with the element it ran on (the live button or a fading copy).
/// <reference lib="dom" />
import { appendFileSync, mkdirSync, readFileSync } from "node:fs";
import { expect, test, type Page } from "@playwright/test";

const LABEL: string = "after2";
const OUT = `/tmp/aw-mp/${LABEL}`;
const CARDS = JSON.parse(readFileSync(new URL("./fixtures/aw-refine-cards.json", import.meta.url), "utf8"));
const envelope = JSON.parse(readFileSync(new URL("../../fixtures/adapter-contract/state_update.json", import.meta.url), "utf8"));
const native = envelope.data.state;
const HAND = ["Night's Whisper", "Revitalize", "Forest", "Island", "Forest", "Island", "Forest"];
const CREATURES = ["Grizzly Bears", "Runeclaw Bear", "Hill Giant", "Gray Ogre", "Craw Wurm"];
const LANDS = ["Swamp", "Plains", "Forest", "Island", "Mountain", "Wastes"];

function state() {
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
  const players = [0, 1].map((id) => {
    for (const name of LANDS) add(id, "Battlefield", name);
    for (const name of CREATURES) add(id, "Battlefield", name);
    return { ...native.players[0], id, hand: id === 0 ? HAND.map((n) => add(0, "Hand", n)) : [],
      library: Array.from({ length: 12 }, (_, i) => add(id, "Library", i % 2 ? "Island" : "Forest")), graveyard: [] };
  });
  return { ...native, rng_seed: 1, turn_number: 4, active_player: 0, phase: "Upkeep", players,
    seat_order: [0, 1], objects, battlefield, stack: [], exile: [], command_zone: [], next_object_id: next,
    format_config: { ...native.format_config, format: "FreeForAll", min_players: 2, max_players: 2 },
    priority_player: 0, waiting_for: { type: "Priority", data: { player: 0 } } };
}

async function load(page: Page) {
  await page.route("**/card-data.json", (route) => route.fulfill({ json: CARDS }));
  await page.route("**/scryfall-data.json", (route) => route.fulfill({ json: {} }));
  await page.route("**/scryfall-sets.json", (route) => route.fulfill({ json: {} }));
  await page.addInitScript(() => {
    localStorage.setItem("phase-preferences", JSON.stringify({ version: 41, state: {
      language: "en", animationSpeedMultiplier: 1, boardBackground: "none", nativeEngineEnabled: false, battlefieldCardDisplay: "art_crop",
      logPanelLastChoice: "closed", priorityPassingMode: "FullControl", dismissedFlowHelpNudge: true, dismissedSandboxToolsNudge: true,
      dismissedReportCardNudge: true, multiplayerSplitLayoutNudgeDismissed: true, masterVolume: 0, sfxVolume: 0, musicVolume: 0 } }));
    // The audit: every motion that starts on a .corner-action-button, live or a fading copy.
    const ids = new WeakMap<Element, number>(); let nextId = 1;
    const who = (el: Element) => {
      if (!ids.has(el)) ids.set(el, nextId++);
      return { id: ids.get(el), slot: el.getAttribute("data-corner-slot"), copy: !!el.closest(".corner-action-fading") || !el.closest("[data-action-button-panel]") || el.getAttribute("aria-hidden") === "true",
        text: (el.textContent ?? "").trim().slice(0, 24), connected: el.isConnected };
    };
    (window as any).__motions = [];
    const log = (e: object) => (window as any).__motions.push({ t: Math.round(performance.now()), ...e });
    const animate = Element.prototype.animate;
    Element.prototype.animate = function (keyframes: any, options: any) {
      const anim = animate.call(this, keyframes, options);
      if (this instanceof Element && this.matches(".corner-action-button")) {
        const frames = Array.isArray(keyframes) ? keyframes : [keyframes];
        const props = [...new Set(frames.flatMap((f: object) => Object.keys(f ?? {})).filter((k) => !["offset", "easing", "composite", "transformOrigin"].includes(k)))];
        const rec = { kind: "waapi", props, ...who(this), cancelled: false };
        log(rec);
        anim.addEventListener("cancel", () => { rec.cancelled = true; });
      }
      return anim;
    };
    for (const type of ["transitionrun", "transitionstart", "transitioncancel", "transitionend", "animationstart"]) {
      document.addEventListener(type, (event: any) => {
        const el = event.target as Element;
        if (el instanceof Element && el.matches(".corner-action-button")) log({ kind: type, props: [event.propertyName ?? event.animationName], ...who(el) });
      }, true);
    }
  });
  await page.goto("/");
  await page.evaluate(() => { document.documentElement.dataset.strip = "1"; });
  await page.getByRole("button", { name: "Load Game State", exact: true }).click();
  await page.getByRole("textbox").fill(JSON.stringify(state()));
  await page.getByRole("button", { name: "Load", exact: true }).click();
  await expect(page.locator("[data-hand-card]")).toHaveCount(HAND.length);
  await page.addStyleTag({ content: "[data-rail-nudge] { display: none !important }" });
}

for (const [w, h] of [[1920, 1080], [1366, 768]] as const) {
  test(`awmotion ${LABEL} ${w}x${h}`, async ({ page }) => {
    test.setTimeout(240_000);
    mkdirSync(OUT, { recursive: true });
    await page.setViewportSize({ width: w, height: h });
    await load(page);
    await page.mouse.move(2, Math.round(h / 2));
    await page.waitForTimeout(2500);
    const steps = [];
    for (let step = 0; step < 6; step++) {
      const main = page.locator("[data-action-button-panel] [data-corner-slot='main']");
      const before = (await main.textContent())?.trim();
      await page.evaluate(() => { (window as any).__motions = []; });
      await main.click();
      await page.waitForTimeout(1500);
      const after = (await main.textContent())?.trim();
      const motions = await page.evaluate(() => (window as any).__motions);
      steps.push({ step, before, after, motions });
    }
    appendFileSync(`${OUT}/motions.jsonl`, JSON.stringify({ size: `${w}x${h}`, steps }) + "\n");
  });
}
