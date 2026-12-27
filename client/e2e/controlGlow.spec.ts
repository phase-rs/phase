/// <reference lib="dom" />
/// <reference lib="es2024.promise" />
import { readFileSync } from "node:fs";
import { expect, test, type Page } from "@playwright/test";
import type { DerivedViews, FormatMetadata, GameAction, GameEvent, GameState } from "../src/adapter/types";
import * as engine from "../src/wasm/engine_wasm.js";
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
  const turn = 12;
  return {
    ...nativeState, rng_seed: 1, turn_number: turn, active_player: 0, phase: "PreCombatMain", seat_order: seatOrder,
    current_starting_player: 1,
    format_config: playerCount === 2 ? {
      ...nativeState.format_config, format: "Legacy", poison_counter_threshold: 10,
      sideboard_policy: { type: "Limited", data: 15 }, default_deck_copy_limit: { type: "UpTo", data: 4 },
    } : {
      ...nativeState.format_config, format: "FreeForAll", max_players: 6, poison_counter_threshold: 10,
      sideboard_policy: { type: "Unlimited" }, default_deck_copy_limit: { type: "Unlimited" },
    },
    players: Array.from({ length: playerCount }, (_, id) => ({
      ...nativeState.players[id % nativeState.players.length], id, name: ["You", "Rowan", "Sam"][id], life: 20, hand: [], library: [],
      turns_taken: turn / playerCount,
      graveyard: id === 0 && resolved ? [TREASON] : [], mana_pool: { mana: [] },
    })),
    objects: {
      [BEARS]: object(bears, BEARS, 1, { zone: "Battlefield", controller: resolved ? 0 : 1, incarnation: 1,
        entered_battlefield_turn: turn - playerCount + 1, has_summoning_sickness: true, keywords: resolved ? ["Haste"] : [] }),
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

test("a split-seat refit paints the same fading pulse on the still picture", async ({ page }) => {
  const { destination, resolve } = await treasonFixture(page, 3);
  resolve();
  const sample = await destination.locator(":scope > .control-glow").evaluate((mark) => {
    const seat = mark.closest('[data-testid="player-area-0"]');
    const content = seat?.querySelector<HTMLElement>(":scope > [data-tap-through], :scope > .flex-col");
    if (!seat || !content) throw new Error("Missing seat fitter content");
    // Observe the switch itself: the still can disappear after only a few frames.
    const { promise, resolve, reject } = Promise.withResolvers<{ visible: boolean; liveOpacity: number; copyOpacity: number }>();
    const observer = new MutationObserver(() => {
      const copy = seat.querySelector(":scope > [data-seat-hold] .control-glow");
      if (!copy || !content.hasAttribute("data-seat-held")) return;
      observer.disconnect();
      clearTimeout(timer);
      resolve({
        visible: copy.checkVisibility({ visibilityProperty: true, opacityProperty: true }),
        liveOpacity: Number(getComputedStyle(mark).opacity),
        copyOpacity: Number(getComputedStyle(copy).opacity),
      });
    });
    const timer = window.setTimeout(() => {
      observer.disconnect();
      reject(new Error("No pulse on a held seat"));
    }, 2500);
    observer.observe(seat, { childList: true });
    // Request the same full-size trial as opening a group in a zoomed seat.
    content.style.zoom = "0.9";
    content.setAttribute("data-expanded-groups", "opened");
    return promise;
  });
  expect(sample.visible).toBe(true);
  expect(sample.copyOpacity).toBeGreaterThan(0);
  expect(sample.liveOpacity).toBeLessThan(0.8);
  expect(Math.abs(sample.copyOpacity - sample.liveOpacity)).toBeLessThan(0.12);
  await expect(page.locator('[data-testid="player-area-0"] > [data-seat-hold]')).toHaveCount(0);
  await expect(destination.locator(":scope > .control-glow")).toHaveCount(0);
});

test.describe("published Resolve All batches", () => {
  const printed = Object.fromEntries(["island", "forest", "grizzly bears", "dominate", "planar incision"].map((key) => {
    const line = readFileSync(new URL(`../../crates/engine/tests/fixtures/integration_cards/${key[0]}.jsonl`, import.meta.url), "utf8")
      .split("\n").find((entry) => entry.startsWith(`{"key":${JSON.stringify(key)},`))!;
    const entry: { card: unknown } = JSON.parse(line);
    return [key, entry.card];
  }));

  test.beforeAll(async () => {
    await engine.default({ module_or_path: readFileSync(new URL("../src/wasm/engine_wasm_bg.wasm", import.meta.url)) });
    engine.load_card_database(new TextEncoder().encode(JSON.stringify(printed)));
  });

  for (const blink of [true, false]) {
    test(blink ? "a handoff report cannot light a blinked replacement" : "two handoffs with no net change do not light the Bears", async ({ page }) => {
      engine.clear_game_state();
      const legacy = (engine.getFormatRegistry() as FormatMetadata[]).find((format) => format.format === "Legacy")!;
      const deck = {
        main_deck: [...Array<string>(56).fill("Island"), "Forest", "Grizzly Bears", "Dominate", "Planar Incision"],
        sideboard: [], commander: [],
      };
      engine.initialize_game({ player: deck, opponent: deck, ai_decks: [] }, 42,
        { ...legacy.default_config, allow_debug_actions: true }, { match_type: "Bo1" }, 2, 0);
      const state = () => {
        const save: { state: GameState } = JSON.parse(engine.export_game_state_json());
        return save.state;
      };
      const view = () => {
        const { state, derived } = engine.get_game_state() as { state: GameState; derived: DerivedViews };
        return { ...state, derived };
      };
      const submit = (actor: number, action: GameAction) => {
        const outcome = engine.submit_action(actor, action) as { status: string; result: { events: GameEvent[] } };
        expect(outcome, JSON.stringify(action)).toMatchObject({ status: "applied" });
        return outcome.result.events;
      };
      const holder = (waiting_for = state().waiting_for) => {
        if (waiting_for.type !== "Priority") throw new Error(`Unexpected prompt: ${waiting_for.type}`);
        return waiting_for.data.player;
      };
      const pass = () => submit(holder(), { type: "PassPriority" });
      for (const seat of [0, 1]) submit(seat, { type: "MulliganDecision", data: { choice: { type: "Keep" } } });
      // Play land drops before the staged exchange, without changing turn counters by hand.
      let position = state();
      for (let step = 0; step < 400 && (position.turn_number < 15 || position.phase !== "PreCombatMain"); step++) {
        const actor = holder(position.waiting_for);
        const land = position.phase === "PreCombatMain" && actor === position.active_player && position.lands_played_this_turn === 0
          ? position.players[actor].hand.find((id) => position.objects[id].name === "Island")
          : undefined;
        submit(actor, land === undefined ? { type: "PassPriority" }
          : { type: "PlayLand", data: { object_id: land, card_id: position.objects[land].card_id } });
        position = state();
      }
      expect(position).toMatchObject({ turn_number: 15, phase: "PreCombatMain", waiting_for: { type: "Priority", data: { player: 0 } } });

      // Stage the position; casting, priority, resolution and all reports come from WASM.
      for (const [card_name, owner, zone] of [
        ["Grizzly Bears", 0, "Battlefield"], ["Dominate", 0, "Hand"],
        ["Dominate", 1, "Hand"], ["Planar Incision", 0, "Hand"],
      ] as const) {
        submit(0, { type: "Debug", data: { type: "CreateCard", data: { card_name, owner, zone, run_etb: false, nonlegendary: false, creation_kind: "Card", count: 1 } } });
      }
      const bearId = state().battlefield.find((id) => state().objects[id].name === "Grizzly Bears")!;
      const cast = (actor: number, name: "Dominate" | "Planar Incision") => {
        const { legalActionsByObject } = engine.get_legal_actions_for_viewer_js(actor) as { legalActionsByObject: Record<string, GameAction[]> };
        const cost = name === "Dominate" ? 5 : 2;
        const mana = Object.values(legalActionsByObject).flat()
          .filter((action) => action.type === "TapLandForMana" && action.data.selection.mana_type === "Blue").slice(0, cost);
        expect(mana).toHaveLength(cost);
        for (const action of mana) submit(actor, action);
        const { players, objects } = state();
        const id = players[actor].hand.find((id) => objects[id].name === name)!;
        submit(actor, { type: "CastSpell", data: { object_id: id, card_id: objects[id].card_id, targets: [] } });
        if (state().waiting_for.type === "ChooseXValue") submit(actor, { type: "ChooseX", data: { value: 2 } });
        if (state().waiting_for.type === "TargetSelection") submit(actor, { type: "ChooseTarget", data: { target: { Object: bearId } } });
        if (state().waiting_for.type === "ManaPayment") pass();
        expect(state().stack.at(-1)?.source_id).toBe(id);
      };

      if (blink) {
        // P1 already controls P0's Bears. P0 recaptures them above Planar Incision.
        pass();
        cast(1, "Dominate");
        for (let step = 0; step < 2 && state().stack.length; step++) pass();
        expect(state().objects[bearId].controller).toBe(1);
        cast(0, "Planar Incision");
        cast(0, "Dominate");
      } else {
        // The lower Dominate can target P0's own Bears and takes them back from P1.
        cast(0, "Dominate");
        if (holder() === 0) pass();
        cast(1, "Dominate");
      }
      const before = view();
      expect(before.stack).toHaveLength(2);
      const proposer = holder();
      submit(proposer, { type: "BeginResolveAll", data: { max_resolutions: 2, scope: { type: "Shared" } } });
      const { waiting_for: consent } = state();
      if (consent.type !== "ResolveAllConsent") throw new Error(`Expected Resolve All consent, got ${consent.type}`);
      const events = submit(consent.data.representative, { type: "RespondResolveAllConsent", data: { epoch: consent.data.epoch, decision: { type: "Grant" } } });
      const after = view();
      expect(after.stack).toHaveLength(0);
      const handoffs = events.flatMap((event) =>
        event.type === "ControllerChanged" && event.data.object_id === bearId
          ? [[event.data.old_controller, event.data.new_controller]] : []);
      expect(handoffs).toEqual(blink ? [[1, 0]] : [[0, 1], [1, 0]]);
      expect(after.objects[bearId].controller).toBe(0);
      if (blink) {
        expect(before.objects[bearId].controller).toBe(1);
        expect(after.objects[bearId].incarnation).not.toBe(before.objects[bearId].incarnation);
      } else {
        expect(before.objects[bearId].controller).toBe(0);
        expect(after.objects[bearId].incarnation).toBe(before.objects[bearId].incarnation);
      }

      await page.emulateMedia({ reducedMotion: "no-preference" });
      const { deliver } = await openOnlineFixture(page, before, {
        database: printed, playerCount: 2,
        preferences: { animationSpeedMultiplier: 2, pacingMultipliers: { effects: 2, combat: 1, banners: 1 } },
      });
      const stack = page.locator("[data-stack-entry]:not([data-stack-departing])");
      const selector = `[data-permanent-card="${bearId}"]`;
      await expect(stack).toHaveCount(2);
      await expect(page.getByTestId(`player-area-${blink ? 1 : 0}`).locator(selector)).toBeAttached();
      deliver(after, events);
      await expect(stack).toHaveCount(0);
      const settled = page.getByTestId("player-area-0").locator(selector);
      await expect(settled).toBeAttached();
      await expect(settled.locator(":scope > .control-glow")).toHaveCount(0, { timeout: 100 });
    });
  }
});
