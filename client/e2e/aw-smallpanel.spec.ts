// @ts-nocheck: scratch only, never pushed. The bottom-right action panel at each screen size: main, the combined
// slim bar + hand build, and the combined build with the smaller panel. Your turn (precombat main) and the
// opponent's turn with your priority. Card entries and abilities are the live card data.
/// <reference lib="dom" />
import { appendFileSync, mkdirSync, readFileSync } from "node:fs";
import { expect, test, type Page } from "@playwright/test";

const LABEL: string = "combined";
const OUT = `/tmp/aw-sp/${LABEL}`;
const CARDS = JSON.parse(readFileSync(new URL("./fixtures/aw-refine-cards.json", import.meta.url), "utf8"));
const envelope = JSON.parse(readFileSync(new URL("../../fixtures/adapter-contract/state_update.json", import.meta.url), "utf8"));
const native = envelope.data.state;
const HAND = ["Night's Whisper", "Revitalize", "Forest", "Island", "Forest", "Island", "Forest"];
const CREATURES = ["Grizzly Bears", "Runeclaw Bear", "Hill Giant", "Gray Ogre", "Craw Wurm", "Coral Eel"];
const CROWD_LANDS = ["Swamp", "Plains", "Forest", "Island", "Mountain", "Wastes"];

function state(seats: number, mine: boolean) {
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
  return { ...native, rng_seed: 1, turn_number: 4, active_player: mine ? 0 : 1, phase: "PreCombatMain", players,
    seat_order: players.map((p) => p.id), objects, battlefield, stack: [], exile: [], command_zone: [], next_object_id: next,
    format_config: { ...native.format_config, format: "FreeForAll", min_players: 2, max_players: seats },
    priority_player: 0, waiting_for: { type: "Priority", data: { player: 0 } } };
}

let catalog: unknown;
async function load(page: Page, mine: boolean) {
  if (!catalog) catalog = await (await page.request.get("https://data.phase-rs.dev/scryfall-data.json")).json();
  await page.emulateMedia({ reducedMotion: "reduce" });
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
  if (LABEL !== "main") await page.evaluate(() => { document.documentElement.dataset.strip = "1"; });
  await page.getByRole("button", { name: "Load Game State", exact: true }).click();
  await page.getByRole("textbox").fill(JSON.stringify(state(2, mine)));
  await page.getByRole("button", { name: "Load", exact: true }).click();
  await expect(page.locator("[data-hand-card]")).toHaveCount(HAND.length);
  await page.addStyleTag({ content: "[data-rail-nudge] { display: none !important }" });
  await expect.poll(() => page.evaluate(() => {
    const images = Array.from(document.querySelectorAll<HTMLImageElement>("[data-hand-card] img"));
    return images.length >= 1 && images.every((i) => i.complete && i.naturalWidth > 0);
  }), { timeout: 60_000 }).toBe(true);
}

const METRICS = () => {
  const R = (e: Element | null | undefined) => { if (!e) return null; const r = e.getBoundingClientRect(); return { l: Math.round(r.left), r: Math.round(r.right), t: Math.round(r.top), b: Math.round(r.bottom), w: Math.round(r.width), h: Math.round(r.height) }; };
  const rail = document.querySelector<HTMLElement>("[data-flex-zone='actionRail']");
  const parts = rail ? Array.from(rail.querySelectorAll("[data-testid='turn-status-line'], .corner-action-panel, [data-testid='action-rail-status-row'] > *"))
    .map((e) => e.getBoundingClientRect()).filter((r) => r.width && r.height) : [];
  const railLeft = parts.length ? Math.round(Math.min(...parts.map((r) => r.left))) : null;
  const railTop = parts.length ? Math.round(Math.min(...parts.map((r) => r.top))) : null;
  const area = document.querySelector<HTMLElement>("[data-testid='player-area-0']");
  const ar = area?.getBoundingClientRect();
  const rows = area ? Array.from(area.querySelectorAll<HTMLElement>("[data-rail-yield]")).map((e) => ({ ...R(e), padR: getComputedStyle(e).paddingRight })) : [];
  const perms = area ? Array.from(area.querySelectorAll("[data-permanent-card]")).map((e) => e.getBoundingClientRect()) : [];
  const hand = Array.from(document.querySelectorAll("[data-hand-card]")).map((e) => e.getBoundingClientRect());
  const panel = document.querySelector(".corner-action-panel");
  const buttons = panel ? Array.from(panel.querySelectorAll("button")).filter((b) => b.getBoundingClientRect().width).map((b) => ({ text: (b.textContent ?? "").trim().slice(0, 30), ...R(b), font: getComputedStyle(b).fontSize })) : [];
  const status = Array.from(document.querySelectorAll("[data-testid='action-rail-status-row'] > *")).filter((e) => e.getBoundingClientRect().width)
    .map((e) => ({ text: (e.textContent ?? "").trim().slice(0, 30), ...R(e), font: getComputedStyle(e).fontSize, clipped: e.scrollWidth > e.clientWidth + 1 || Array.from(e.querySelectorAll(".truncate")).some((t) => t.scrollWidth > t.clientWidth + 1) }));
  const page = document.querySelector<HTMLElement>("[data-corner-column]") ?? document.documentElement;
  const css = getComputedStyle(page);
  const col = document.querySelector("[data-mobile-action-right]");
  return {
    vw: innerWidth, vh: innerHeight,
    rail: R(rail), column: R(col), columnZoom: col ? getComputedStyle(col).zoom : null, panel: R(panel), buttons, status,
    railLeft, railTop,
    area: R(area), boardBesideRail: ar && railLeft !== null ? Math.round(railLeft - ar.left) : null,
    boardRightOfCards: ar && perms.length ? Math.round(ar.right - Math.max(...perms.map((r) => r.right))) : null,
    rows,
    handReserve: css.getPropertyValue("--corner-hand-reserve"), cornerZoom: css.getPropertyValue("--corner-zoom"),
    growCap: css.getPropertyValue("--corner-grow-cap"),
    handSpan: hand.length ? Math.round(Math.max(...hand.map((r) => r.right)) - Math.min(...hand.map((r) => r.left))) : null,
    handCardW: hand.length ? Math.round(hand[Math.floor(hand.length / 2)].width) : null,
    handRight: hand.length ? Math.round(Math.max(...hand.map((r) => r.right))) : null,
    barSlot: R(document.querySelector("[data-player-bar-slot]")), bar: R(document.querySelector("[data-two-mains]") ?? document.querySelector("[data-hud-plate]")),
  };
};

const SIZES = [[1024, 768, false], [1366, 768, false], [1920, 1080, false], [2560, 1440, false], [3840, 2160, false], [1366, 1024, true], [1024, 1366, true]] as const;
for (const [w, h, touch] of SIZES) for (const mine of [true, false]) {
  const tag = `${LABEL}_${mine ? "mine" : "theirs"}_${w}x${h}${touch ? "t" : ""}`;
  test(`awsp ${tag}`, async ({ browser }) => {
    test.setTimeout(300_000);
    mkdirSync(OUT, { recursive: true });
    const context = await browser.newContext({ viewport: { width: w, height: h }, deviceScaleFactor: 1, hasTouch: touch, isMobile: false });
    const page = await context.newPage();
    await load(page, mine);
    await page.mouse.move(2, Math.round(h / 2));
    await page.waitForTimeout(1500);
    const m = await page.evaluate(METRICS);
    appendFileSync(`${OUT}/metrics.jsonl`, JSON.stringify({ tag, ...m }) + "\n");
    await page.screenshot({ path: `${OUT}/${tag}.png` });
    await context.close();
  });
}
