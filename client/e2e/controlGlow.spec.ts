/// <reference lib="dom" />
import { readFileSync } from "node:fs";
import { expect, test, type Page } from "@playwright/test";
import { openOnlineFixture } from "./onlineGameFixture";

const BEARS = 101;
const TREASON = 102;
const nativeState = JSON.parse(readFileSync(new URL("../../fixtures/adapter-contract/state_update.json", import.meta.url), "utf8")).data.state as
  Record<string, unknown> & { players: Record<string, unknown>[]; format_config: Record<string, unknown> };
const nativeObject = JSON.parse(readFileSync(new URL("../../fixtures/adapter-contract/game_object.json", import.meta.url), "utf8")) as Record<string, unknown>;

function card(name: string, core: "Creature" | "Sorcery", subtypes: string[], generic: number, shard: "Green" | "Red",
  oracleId: string, printingId: string, updated: number, oracleText: string | null) {
  const image = (size: string) => `https://cards.scryfall.io/${size}/front/${printingId[0]}/${printingId[1]}/${printingId}.jpg?${updated}`;
  const stat = core === "Creature" ? { type: "Fixed", value: 2 } : null;
  const color = shard[0];
  return {
    oracleId, printingId,
    catalog: {
      oracle_id: oracleId, name, layout: "normal", face_names: [name.toLowerCase()],
      mana_cost: `{${generic}}{${color}}`, cmc: generic + 1,
      type_line: subtypes.length ? `${core} — ${subtypes.join(" ")}` : core,
      colors: [color], color_identity: [color], keywords: [],
      faces: [{ orientation: "portrait", normal: image("normal"), art_crop: image("art_crop") }],
    },
    data: {
      name, card_type: { supertypes: [], core_types: [core], subtypes }, mana_cost: { type: "Cost", generic, shards: [shard] },
      oracle_text: oracleText, power: stat, toughness: stat, loyalty: null, defense: null,
      abilities: [], triggers: [], replacements: [], static_abilities: [], keywords: [],
    },
  };
}

const bears = card("Grizzly Bears", "Creature", ["Bear"], 1, "Green", "14c8f55d-d177-4c25-a931-ebeb9e6062a0", "409f9b88-f03e-40b6-9883-68c14c37c0de", 1783943001, null);
const treason = card("Act of Treason", "Sorcery", [], 2, "Red", "9d08af23-9f4a-4097-9abc-3b17475ab744", "a1a9d323-fb40-411b-a0e7-64024bc6ba58", 1783913318,
  "Gain control of target creature until end of turn. Untap that creature. It gains haste until end of turn. (It can attack and {T} this turn.)");
const cards = [bears, treason];
const database = Object.fromEntries(cards.map(({ data }) => [data.name.toLowerCase(), data]));
const images = Object.fromEntries(cards.flatMap(({ oracleId, catalog }) => [[oracleId, catalog], [catalog.face_names[0], catalog]]));

function object(printed: typeof bears, id: number, owner: number, overrides: Record<string, unknown>) {
  const { name, card_type, mana_cost, power, toughness } = printed.data;
  return {
    ...nativeObject, id, card_id: id, owner, controller: owner, base_controller: owner, tapped: false,
    name, base_name: name, printed_ref: { oracle_id: printed.oracleId, face_name: name },
    card_types: card_type, base_card_types: card_type, mana_cost, base_mana_cost: mana_cost,
    color: mana_cost.shards, base_color: mana_cost.shards, keywords: [], base_keywords: [], counters: {},
    power: power?.value ?? null, base_power: power?.value ?? null, toughness: toughness?.value ?? null, base_toughness: toughness?.value ?? null,
    has_summoning_sickness: false, ...overrides,
  };
}

function board(resolved: boolean, playerCount: number) {
  const seatOrder = playerCount === 2 ? [1, 0] : [1, 2, 0];
  return {
    ...nativeState, rng_seed: 1, turn_number: 5, active_player: 0, phase: "PreCombatMain", seat_order: seatOrder,
    format_config: { ...nativeState.format_config, format: "Legacy", poison_counter_threshold: 10,
      sideboard_policy: { type: "Limited", data: 15 }, default_deck_copy_limit: { type: "UpTo", data: 4 } },
    players: Array.from({ length: playerCount }, (_, id) => ({
      ...nativeState.players[id % nativeState.players.length], id, name: ["You", "Rowan", "Sam"][id], life: 20, hand: [], library: [],
      turns_taken: id === 0 ? 3 : 2,
      graveyard: id === 0 && resolved ? [TREASON] : [], mana_pool: { mana: [] },
    })),
    objects: {
      [BEARS]: object(bears, BEARS, 1, { zone: "Battlefield", controller: resolved ? 0 : 1, incarnation: 1,
        entered_battlefield_turn: 4, has_summoning_sickness: !resolved, keywords: resolved ? ["Haste"] : [] }),
      [TREASON]: object(treason, TREASON, 0, { zone: resolved ? "Graveyard" : "Stack", incarnation: resolved ? 2 : 1, entered_battlefield_turn: null }),
    },
    derived: resolved ? {
      keyword_markers: { [BEARS]: 0 },
      keyword_lists: [[{ keyword: "Haste", origin: { kind: "granted", source_name: "Act of Treason" } }]],
    } : {},
    battlefield: [BEARS],
    stack: resolved ? [] : [{ id: TREASON, source_id: TREASON, controller: 0,
      kind: { type: "Spell", data: { card_id: TREASON, ability: { targets: [{ Object: BEARS }] } } },
    }],
    // P0 has priority immediately after casting and again after the spell resolves.
    exile: [], command_zone: [], next_object_id: 200, priority_player: 0,
    waiting_for: { type: "Priority", data: { player: 0 } },
    spells_cast_this_turn: 1, spells_cast_this_game: { 0: 1, 1: 1 },
  };
}

async function treasonFixture(page: Page, playerCount = 2) {
  await page.setViewportSize({ width: 1440, height: 900 });
  await page.emulateMedia({ reducedMotion: "no-preference" });
  await page.route("https://cards.scryfall.io/**", (route) => {
    const printing = cards.find(({ printingId }) => new URL(route.request().url()).pathname.endsWith(`/${printingId}.jpg`));
    if (!printing) return route.abort();
    const fill = printing === bears ? "#385540" : "#743829";
    return route.fulfill({
      contentType: "image/svg+xml",
      body: `<svg xmlns="http://www.w3.org/2000/svg" width="488" height="680"><rect width="488" height="680" fill="${fill}"/></svg>`,
    });
  });
  const { deliver } = await openOnlineFixture(page, board(false, playerCount), {
    database, images, playerCount,
    viewerInteraction: {
      waitingForKind: { code: "choose", terminal: false, simultaneous: null },
      authorizedSubmitters: [0], canSubmit: true, autoPassRecommended: false,
      opportunities: [], availability: { type: "inputRequired" }, attachmentFans: {}, attachmentViews: {},
    },
    preferences: { animationSpeedMultiplier: 2, pacingMultipliers: { effects: 2, combat: 1, banners: 1 },
      multiplayerBoardLayout: playerCount === 2 ? "focused" : "split", battlefieldCardDisplay: "full_card" },
  });
  const selector = `[data-permanent-card="${BEARS}"]`;
  const source = page.getByTestId("player-area-1").locator(selector);
  await expect(source).toBeInViewport();
  const art = source.locator('[data-painted-face] img[alt="Grizzly Bears"]');
  await expect(art).toHaveJSProperty("complete", true);
  await expect(art).toHaveAttribute("src", new RegExp(bears.printingId));
  await expect.poll(() => art.evaluate((img) => (img as HTMLImageElement).naturalWidth)).toBeGreaterThan(0);
  await expect(page.locator(`[data-stack-entry="${TREASON}"]`)).toBeAttached();
  await expect(source.locator(":scope > .control-glow")).toHaveCount(0);

  return {
    source,
    destination: page.getByTestId("player-area-0").locator(selector),
    resolve: () => deliver(board(true, playerCount), [
      { type: "ControllerChanged", data: { object_id: BEARS, old_controller: 1, new_controller: 0 } },
      { type: "ZoneChanged", data: { object_id: TREASON, from: "Stack", to: "Graveyard" } },
    ]),
  };
}

test("a reported Act of Treason paints a fading pulse in the new controller's seat color", async ({ page }) => {
  const { source, destination, resolve } = await treasonFixture(page);
  resolve();
  const glow = destination.locator(":scope > .control-glow");
  const sample = await glow.evaluate(async (mark) => {
    const animation = mark.getAnimations().find((entry) =>
      entry instanceof CSSAnimation && entry.animationName === "control-glow");
    if (!animation?.effect) throw new Error("No CSS control glow on the destination tile");
    animation.pause();
    await animation.ready;
    const { delay = 0, duration } = animation.effect.getTiming();
    const read = (fraction: number) => {
      animation.currentTime = delay + Number(duration) * fraction;
      return Number(getComputedStyle(mark).opacity);
    };
    // CSSAnimation.currentTime is nonnegative here, so sample the already elapsed first frame.
    animation.currentTime = 0;
    const start = Number(getComputedStyle(mark).opacity);
    const shadow = getComputedStyle(mark).boxShadow;
    const middle = read(0.5);
    const end = read(0.99);
    animation.currentTime = 0;
    const visible = mark.checkVisibility({ visibilityProperty: true, opacityProperty: true });
    const box = mark.getBoundingClientRect();
    const x = Math.max(0, Math.floor(box.left) - 6);
    const y = Math.max(0, Math.floor(box.top) - 6);
    const clip = { x, y,
      width: Math.min(innerWidth, Math.ceil(box.right) + 6) - x,
      height: Math.min(innerHeight, Math.ceil(box.bottom) + 6) - y };
    return { start, shadow, middle, end, duration, visible, clip };
  });
  expect(sample.visible).toBe(true);
  const screenshot = await page.screenshot({ clip: sample.clip, scale: "css" });
  const seatPixels = await page.evaluate(async (png) => {
    const image = new Image();
    image.src = `data:image/png;base64,${png}`;
    await image.decode();
    const canvas = document.createElement("canvas");
    canvas.width = image.width;
    canvas.height = image.height;
    const context = canvas.getContext("2d")!;
    context.drawImage(image, 0, 0);
    const { data } = context.getImageData(0, 0, image.width, image.height);
    let matches = 0;
    for (let i = 0; i < data.length; i += 4) {
      if (Math.abs(data[i] - 244) < 25 && Math.abs(data[i + 1] - 63) < 25 && Math.abs(data[i + 2] - 94) < 25) matches++;
    }
    return matches;
  }, screenshot.toString("base64"));
  expect(seatPixels).toBeGreaterThan(10);
  expect(sample.duration).toBe(1800);
  expect(sample.shadow).toBe("rgb(244, 63, 94) 0px 0px 0px 2px, rgb(244, 63, 94) 0px 0px 14px 5px");
  expect(sample.start).toBeGreaterThan(0.9);
  expect(sample.middle).toBeGreaterThan(0);
  expect(sample.middle).toBeLessThan(sample.start);
  expect(sample.end).toBeLessThan(0.05);
  await expect(source).toHaveCount(0);
  await expect(glow).toHaveCount(0);
  await expect(destination).toBeInViewport();
});

test("a split-seat refit's still picture does not paint or replay a live pulse", async ({ page }) => {
  const { destination, resolve } = await treasonFixture(page, 3);
  resolve();
  await destination.locator(":scope > .control-glow").evaluate((mark) => {
    const content = mark.closest('[data-testid="player-area-0"]')
      ?.querySelector<HTMLElement>(":scope > [data-tap-through], :scope > .flex-col");
    if (!content) throw new Error("Missing seat fitter content");
    // Request the same full-size trial as opening a group in a zoomed seat.
    content.style.zoom = "0.9";
    content.setAttribute("data-expanded-groups", "opened");
  });
  const picture = await page.waitForFunction(() => {
    const mark = document.querySelector('[data-testid="player-area-0"] > [data-seat-hold] .control-glow');
    if (!mark) return false;
    return { visible: mark.checkVisibility({ visibilityProperty: true, opacityProperty: true }),
      animations: mark.getAnimations().length };
  });
  expect(await picture.jsonValue()).toEqual({ visible: false, animations: 0 });
});
