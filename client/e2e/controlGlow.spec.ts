/// <reference lib="dom" />
/// <reference lib="es2024.promise" />
import { readFileSync } from "node:fs";
import { expect, test, type Page } from "@playwright/test";
import { HIDDEN_CARD_NAME, type AttackTarget, type DerivedViews, type FormatMetadata, type GameAction, type GameEvent, type GameState } from "../src/adapter/types";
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

const playerOneTarget: AttackTarget = { type: "Player", data: 1 };
const emptyCombat = {
  attackers: [], blocker_assignments: {}, blocker_to_attacker: {}, blockers_declared_by: [],
  pending_blocker_declaration_events: [], damage_assignments: {}, first_strike_done: false,
  damage_step_index: null, pending_damage: [], regular_damage_done: false,
};
const priority = (player: number) => ({ type: "Priority", data: { player } });
const opponentPriority = {
  priority_player: 1, waiting_for: priority(1), priority_pass_count: 1, priority_passes: [0],
};
const handoff: GameEvent = { type: "PriorityPassed", data: { player_id: 1 } };

function manifestedBears(resolved: boolean) {
  const { name, card_type, mana_cost } = bears.data;
  const printed_ref = { oracle_id: bears.oracleId, face_name: name };
  const visibleName = resolved ? name : HIDDEN_CARD_NAME;
  const body = { supertypes: [], core_types: ["Creature"], subtypes: [] };
  const noCost = { type: "NoCost" };
  return {
    face_down: true, face_down_cause: "Manifest", display_visible_to_viewer: resolved,
    card_id: resolved ? BEARS : 0, name: visibleName, base_name: visibleName,
    printed_ref: resolved ? printed_ref : null, base_printed_ref: resolved ? printed_ref : null,
    color: [], base_color: [], mana_cost: noCost, base_mana_cost: noCost,
    card_types: body, base_card_types: body,
    back_face: resolved ? { name, printed_ref, card_types: card_type, mana_cost,
      power: 2, toughness: 2, keywords: [], abilities: [], color: ["Green"] } : null,
  };
}

function board(resolved: boolean, playerCount: number, faceDown = false) {
  const seatOrder = playerCount === 2 ? [1, 0] : [1, 2, 0];
  const turn = 12;
  return {
    ...nativeState, rng_seed: 0, turn_number: turn, active_player: 0, phase: "PreCombatMain", seat_order: seatOrder,
    next_timestamp: 10,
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
      graveyard: id === 0 && resolved ? [TREASON] : [],
      mana_pool: { mana: id === 0 && faceDown
        ? [1, 2].map((pip_id) => ({ color: "Green", pip_id, restrictions: [], snow: false, source_id: 0 }))
        : [] },
    })),
    objects: {
      [BEARS]: object(bears, BEARS, 1, { zone: "Battlefield", controller: resolved ? 0 : 1, incarnation: 1,
        entered_battlefield_turn: turn - playerCount + 1, has_summoning_sickness: true, keywords: resolved ? ["Haste"] : [],
        ...(faceDown ? manifestedBears(resolved) : {}) }),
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
    waiting_for: priority(0),
    spells_cast_this_turn: 1, spells_cast_this_game: { 0: 1, 1: 1 },
  };
}

async function treasonFixture(page: Page, playerCount = 2, faceDown = false) {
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
  const { deliver, sockets } = await openOnlineFixture(page, board(false, playerCount, faceDown), {
    database, images, playerCount,
    preferences: { animationSpeedMultiplier: 2, pacingMultipliers: { effects: 2, combat: 1, banners: 1 },
      multiplayerBoardLayout: playerCount === 2 ? "focused" : "split", battlefieldCardDisplay: "full_card",
      cardAnimationStyle: "classic", vfxQuality: "reduced" },
  });
  const selector = `[data-permanent-card="${BEARS}"]`;
  const source = page.getByTestId("player-area-1").locator(selector);
  await expect(source).toBeInViewport();
  if (!faceDown) {
    const art = source.locator('[data-painted-face] img[alt="Grizzly Bears"]');
    await expect(art).toHaveJSProperty("complete", true);
    await expect(art).toHaveAttribute("src", new RegExp(bears.printingId));
    await expect.poll(() => art.evaluate((img) => (img as HTMLImageElement).naturalWidth)).toBeGreaterThan(0);
  }
  await expect(page.locator(`[data-stack-entry="${TREASON}"]`)).toBeAttached();
  await expect(source.locator(":scope > .control-glow")).toHaveCount(0);

  return {
    source,
    destination: page.getByTestId("player-area-0").locator(selector),
    deliver,
    send: (frame: unknown) => sockets.at(-1)!.send(JSON.stringify(frame)),
    resolve: () => deliver(board(true, playerCount, faceDown), [
      { type: "ControllerChanged", data: { object_id: BEARS, old_controller: 1, new_controller: 0 } },
      { type: "ZoneChanged", data: { object_id: TREASON, from: "Stack", to: "Graveyard" } },
      { type: "StackResolved", data: { object_id: TREASON, outcome: "Resolved" } },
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
    // Rewind to the start for the paint check.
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
  // The viewer's seat starts empty: both initial fit passes settle in three frames each.
  await page.evaluate(async () => {
    for (let frame = 0; frame < 7; frame++) {
      const { promise, resolve } = Promise.withResolvers<number>();
      requestAnimationFrame(resolve);
      await promise;
    }
  });
  resolve();
  const sample = await destination.locator(":scope > .control-glow").evaluate((mark) => {
    const seat = mark.closest('[data-testid="player-area-0"]');
    const content = seat?.querySelector<HTMLElement>(":scope > [data-tap-through], :scope > .flex-col");
    if (!seat || !content) throw new Error("Missing seat fitter content");
    const pulse = (node: Element) => {
      const animation = node.getAnimations().find((entry) =>
        entry instanceof CSSAnimation && entry.animationName === "control-glow");
      if (!animation) throw new Error("Missing CSS control glow");
      return animation;
    };
    type Pulse = {
      opacity: number; elapsed: number; delay: number | undefined; start: Animation["startTime"];
      state: AnimationPlayState; rate: number;
    };
    const readPulse = (node: Element, animation: Animation): Pulse => {
      const opacity = Number(getComputedStyle(node).opacity);
      const time = animation.currentTime;
      const delay = animation.effect?.getTiming().delay;
      const elapsed = typeof time === "number" && delay !== undefined ? time - delay : NaN;
      return { opacity, elapsed, delay, start: animation.startTime, state: animation.playState, rate: animation.playbackRate };
    };
    const { promise, resolve, reject } = Promise.withResolvers<{ visible: boolean; live: Pulse; copy: Pulse }>();
    const observer = new MutationObserver(async () => {
      const copy = seat.querySelector(":scope > [data-seat-hold] .control-glow");
      if (!copy || !content.hasAttribute("data-seat-held")) return;
      observer.disconnect();
      try {
        const live = pulse(mark), carried = pulse(copy);
        // Attachment precedes the copy's first animation frame. Sample the two running
        // clocks together as soon as the copy starts, while the picture is still up.
        await Promise.all([live.ready, carried.ready]);
        if (!copy.isConnected || !content.hasAttribute("data-seat-held")) {
          throw new Error("Held seat disappeared before the pulse could be sampled");
        }
        const visible = copy.checkVisibility({ visibilityProperty: true, opacityProperty: true });
        resolve({ visible, live: readPulse(mark, live), copy: readPulse(copy, carried) });
      } catch (error) {
        reject(error);
      } finally {
        clearTimeout(timer);
      }
    });
    const timer = window.setTimeout(() => {
      observer.disconnect();
      reject(new Error("No running pulse sampled on a held seat"));
    }, 2500);
    observer.observe(seat, { childList: true });
    // Request the same full-size trial as opening a group in a zoomed seat.
    content.style.zoom = "0.9";
    content.setAttribute("data-expanded-groups", "opened");
    return promise;
  });
  expect(sample.visible).toBe(true);
  expect(sample.copy.state).toBe("running");
  expect(sample.copy.rate).toBe(1);
  expect(sample.copy.start, JSON.stringify(sample)).toBe(sample.live.start);
  expect(sample.copy.elapsed, JSON.stringify(sample)).toBeCloseTo(sample.live.elapsed, 2);
  expect(sample.copy.opacity).toBeGreaterThan(0);
  expect(sample.live.opacity).toBeGreaterThan(0);
  expect(sample.live.opacity).toBeLessThan(0.8);
  expect(Math.abs(sample.copy.opacity - sample.live.opacity)).toBeLessThan(0.05);
  await expect(page.locator('[data-testid="player-area-0"] > [data-seat-hold]')).toHaveCount(0);
  await expect(destination.locator(":scope > .control-glow")).toHaveCount(0);
});

test("a combat swing lifted out of its scroll row does not paint the copied pulse", async ({ page }) => {
  const { destination, resolve, deliver } = await treasonFixture(page);
  resolve();
  await expect(destination.locator(":scope > .control-glow")).toBeAttached();
  const resolved = board(true, 2);
  const beginCombat = { ...resolved, phase: "BeginCombat", combat: emptyCombat };
  deliver({ ...resolved, ...opponentPriority }, [handoff]);
  deliver(beginCombat, [{ type: "PhaseChanged", data: { phase: "BeginCombat" } }]);
  deliver({ ...beginCombat, ...opponentPriority }, [handoff]);
  const declareAttackers = { ...beginCombat, phase: "DeclareAttackers" };
  deliver({
    ...declareAttackers, waiting_for: { type: "DeclareAttackers", data: { player: 0, valid_attacker_ids: [BEARS] } },
  }, [{ type: "PhaseChanged", data: { phase: "DeclareAttackers" } }]);
  const attacking = {
    ...declareAttackers,
    objects: { ...resolved.objects, [BEARS]: { ...resolved.objects[BEARS], tapped: true } },
    combat: { ...emptyCombat, attackers: [{ object_id: BEARS, defending_player: 1, attack_target: playerOneTarget, band_id: null }] },
    players_attacked_this_step: [1], players_attacked_this_turn: [1], creatures_attacked_this_turn: [BEARS],
  };
  deliver(attacking, [
    { type: "PermanentTapped", data: { object_id: BEARS } },
    { type: "AttackersDeclared", data: { attacker_ids: [BEARS], defending_player: 1, attacks: [[BEARS, playerOneTarget]] } },
  ]);
  await expect(destination).toHaveAttribute("data-tap-angle", /.+/);
  // Select the scroll-row branch without a crowded fixture that would collapse the Bears.
  await destination.evaluate((card) => {
    const row = card.closest("[data-battlefield-row]");
    if (!row) throw new Error("Missing creature row");
    row.setAttribute("data-card-swing-clip", "");
  });
  deliver({ ...attacking, ...opponentPriority }, [handoff]);
  const declareBlockers = { ...attacking, phase: "DeclareBlockers", players_attacked_this_step: [] };
  deliver({
    ...declareBlockers, waiting_for: { type: "DeclareBlockers", data: { player: 1, valid_blocker_ids: [], valid_block_targets: {} } },
  }, [{ type: "PhaseChanged", data: { phase: "DeclareBlockers" } }]);
  const unblocked = { ...declareBlockers, combat: { ...attacking.combat, blockers_declared_by: [1] } };
  deliver(unblocked, [{ type: "BlockersDeclared", data: { assignments: [] } }]);
  deliver({ ...unblocked, ...opponentPriority }, [handoff]);
  deliver({
    ...unblocked, phase: "CombatDamage", combat: { ...unblocked.combat, regular_damage_done: true },
    players: unblocked.players.map((player) => player.id === 1 ? { ...player, life: 18, life_lost_this_turn: 2 } : player),
  }, [
    { type: "PhaseChanged", data: { phase: "CombatDamage" } },
    { type: "LifeChanged", data: { player_id: 1, amount: -2, new_total: { total: 18 }, damage_source: BEARS } },
    { type: "DamageDealt", data: { source_id: BEARS, target: { Player: 1 }, amount: 2, is_combat: true, source_incarnation: 1 } },
    { type: "CombatDamageDealtToPlayer", data: { player_id: 1, source_amounts: [[BEARS, 2]], total_damage: 2 } },
  ]);
  const copied = page.locator("[data-card-swing-surface] .control-glow");
  await expect(copied).toHaveCSS("display", "none");
});

test("turning the stolen manifested Bears keeps the pulse on the live tile, not its old face", async ({ page }) => {
  const { destination, resolve, deliver } = await treasonFixture(page, 2, true);
  resolve();
  const live = await destination.locator(":scope > .control-glow").elementHandle();

  const faceUp = board(true, 2);
  deliver({
    ...faceUp, next_timestamp: 11,
    objects: { ...faceUp.objects, [BEARS]: { ...faceUp.objects[BEARS], timestamp: 10 } },
  }, [{ type: "TurnedFaceUp", data: { object_id: BEARS, incarnation: 1, zone: "Battlefield" } }]);
  const sample = await destination.locator(":scope > .card-turn-copy").evaluate((copy, mark) => {
    const samePulse = copy.parentElement?.querySelector(":scope > .control-glow") === mark;
    const copied = copy.querySelectorAll(".control-glow").length;
    // The copier normally omits direct live marks. Probe the CSS backstop on the
    // real turning face with frozen paint, independently of that omission.
    const probe = mark.cloneNode(true) as HTMLElement;
    probe.style.animation = "none";
    probe.style.opacity = "1";
    copy.append(probe);
    const display = getComputedStyle(probe).display;
    probe.remove();
    return { copied, display, samePulse, liveOpacity: Number(getComputedStyle(mark).opacity) };
  }, live);
  await live.dispose();
  expect(sample.samePulse).toBe(true);
  expect(sample.copied).toBe(0);
  expect(sample.display).toBe("none");
  expect(sample.liveOpacity).toBeGreaterThan(0);
});

test("an approved seated takeback of the opponent's priority pass cancels the live pulse", async ({ page }) => {
  const { destination, resolve, deliver, send } = await treasonFixture(page);
  resolve();
  const glow = destination.locator(":scope > .control-glow");
  await expect(glow).toBeAttached();

  const resolved = board(true, 2);
  const beforePass = { ...resolved, ...opponentPriority };
  deliver(beforePass, [handoff]);
  deliver({ ...resolved, phase: "BeginCombat", combat: emptyCombat },
    [{ type: "PhaseChanged", data: { phase: "BeginCombat" } }]);
  // This fixture omits derived.turn, so the HUD omits the separate step-name slot.
  const phase = page.getByTestId("bar-phase-tiles").locator('[data-phase-now="true"] .two-mains-step-name');
  await expect(phase).toHaveText("Combat");
  send({ type: "TakebackRequested", data: { requester: 1, requester_name: "Rowan", voters: [0] } });
  await page.getByRole("button", { name: "Approve", exact: true }).press("Enter");

  // The seated server sends the eventless rolled-back state before approval.
  // This does not touch the permanent or controller, and must not clear the mark.
  deliver(beforePass, []);
  await expect(phase).toHaveText("Main 1");
  const remaining = await glow.evaluate((mark) => {
    const animation = mark.getAnimations().find((entry) =>
      entry instanceof CSSAnimation && entry.animationName === "control-glow");
    const timing = animation?.effect?.getTiming();
    if (!timing || typeof animation?.currentTime !== "number") throw new Error("Missing running control pulse");
    return Number(timing.duration) + (timing.delay ?? 0) - animation.currentTime;
  });
  expect(remaining).toBeGreaterThan(400);
  send({ type: "TakebackResolved", data: { resolution: "approved", resolved_by: 0 } });
  await expect(glow).toHaveCount(0, { timeout: 300 });
  await expect(destination).toHaveAttribute("data-object-incarnation", "1");
});

test.describe("published Resolve All batches", () => {
  const printed = Object.fromEntries(["island", "forest", "grizzly bears", "hill giant", "dominate", "planar incision"].map((key) => {
    const line = readFileSync(new URL(`../../crates/engine/tests/fixtures/integration_cards/${key[0]}.jsonl`, import.meta.url), "utf8")
      .split("\n").find((entry) => entry.startsWith(`{"key":${JSON.stringify(key)},`))!;
    const entry: { card: unknown } = JSON.parse(line);
    return [key, entry.card];
  }));

  test.beforeAll(async () => {
    await engine.default({ module_or_path: readFileSync(new URL("../src/wasm/engine_wasm_bg.wasm", import.meta.url)) });
    engine.load_card_database(new TextEncoder().encode(JSON.stringify(printed)));
  });

  for (const [scenario, name] of [
    ["blink", "a handoff report cannot light a blinked replacement"],
    ["round trip", "two handoffs with no net change do not light the Bears"],
    ["net handoff", "a same-occurrence net handoff lights the Bears"],
  ] as const) {
    test(name, async ({ page }) => {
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
        const { state, derived } = engine.get_filtered_game_state(0) as { state: GameState; derived: DerivedViews };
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
        const prompt = position.waiting_for;
        switch (prompt.type) {
          case "Priority": {
            const actor = prompt.data.player;
            const land = position.phase === "PreCombatMain" && actor === position.active_player && position.lands_played_this_turn === 0
              ? position.players[actor].hand.find((id) => position.objects[id].name === "Island")
              : undefined;
            submit(actor, land === undefined ? { type: "PassPriority" }
              : { type: "PlayLand", data: { object_id: land, card_id: position.objects[land].card_id } });
            break;
          }
          case "DeclareAttackers":
            submit(prompt.data.player, { type: "DeclareAttackers", data: { attacks: [] } });
            break;
          case "DiscardToHandSize":
            submit(prompt.data.player, { type: "SelectCards", data: { cards: prompt.data.cards.slice(0, prompt.data.count) } });
            break;
          default:
            throw new Error(`Unexpected prompt before turn 15: ${prompt.type}`);
        }
        position = state();
      }
      expect(position).toMatchObject({ turn_number: 15, phase: "PreCombatMain", waiting_for: { type: "Priority", data: { player: 0 } } });

      // Stage the position; casting, priority, resolution and all reports come from WASM.
      const staged = [
        ["Grizzly Bears", 0, "Battlefield"], ["Dominate", 0, "Hand"], ["Dominate", 1, "Hand"],
        ...(scenario === "net handoff"
          ? [["Hill Giant", 0, "Battlefield"], ["Planar Incision", 0, "Hand"]] as const
          : [["Planar Incision", 0, "Hand"]] as const),
      ] as const;
      for (const [card_name, owner, zone] of staged) {
        submit(0, { type: "Debug", data: { type: "CreateCard", data: { card_name, owner, zone, run_etb: false, nonlegendary: false, creation_kind: "Card", count: 1 } } });
      }
      const bearId = state().battlefield.find((id) => state().objects[id].name === "Grizzly Bears")!;
      const cast = (actor: number, name: "Dominate" | "Planar Incision", target = bearId) => {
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
        if (state().waiting_for.type === "TargetSelection") submit(actor, { type: "ChooseTarget", data: { target: { Object: target } } });
        const payment = state().waiting_for;
        if (payment.type === "ManaPayment") submit(payment.data.player, { type: "PassPriority" });
        expect(state().stack.at(-1)?.source_id).toBe(id);
      };

      if (scenario === "blink") {
        // P1 already controls P0's Bears. P0 recaptures them above Planar Incision.
        pass();
        cast(1, "Dominate");
        for (let step = 0; step < 2 && state().stack.length; step++) pass();
        expect(state().objects[bearId].controller).toBe(1);
        cast(0, "Planar Incision");
        cast(0, "Dominate");
      } else {
        if (scenario === "round trip") {
          // The lower Dominate can target P0's own Bears and takes them back from P1.
          cast(0, "Dominate");
        } else {
          // One real handoff in the same two-resolution delivery; the lower spell blinks someone else.
          const giant = state().battlefield.find((id) => state().objects[id].name === "Hill Giant")!;
          cast(0, "Planar Incision", giant);
        }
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
      const from = scenario === "blink" ? 1 : 0;
      const to = scenario === "net handoff" ? 1 : 0;
      expect(handoffs).toEqual(scenario === "round trip" ? [[0, 1], [1, 0]] : [[from, to]]);
      expect(before.objects[bearId].controller).toBe(from);
      expect(after.objects[bearId].controller).toBe(to);
      const sameOccurrence = after.objects[bearId].incarnation === before.objects[bearId].incarnation;
      expect(sameOccurrence).toBe(scenario !== "blink");

      await page.emulateMedia({ reducedMotion: "no-preference" });
      const { deliver } = await openOnlineFixture(page, before, {
        database: printed, playerCount: 2,
        preferences: { animationSpeedMultiplier: 2, pacingMultipliers: { effects: 2, combat: 1, banners: 1 } },
      });
      const stack = page.locator("[data-stack-entry]:not([data-stack-departing])");
      const selector = `[data-permanent-card="${bearId}"]`;
      await expect(stack).toHaveCount(2);
      await expect(page.getByTestId(`player-area-${from}`).locator(selector)).toBeAttached();
      // Child-list records capture even a mark mounted and removed before the next DOM sample.
      const watcher = await page.evaluateHandle(() => {
        const seen = new Set<Element>();
        const selector = ".control-glow[data-live-mark]";
        const capture = (node: Node) => {
          if (!(node instanceof Element)) return;
          if (node.matches(selector)) seen.add(node);
          node.querySelectorAll(selector).forEach((mark) => seen.add(mark));
        };
        const record = (changes: MutationRecord[]) => {
          for (const change of changes) {
            change.addedNodes.forEach(capture);
            change.removedNodes.forEach(capture);
          }
        };
        const observer = new MutationObserver(record);
        observer.observe(document.body, { childList: true, subtree: true });
        return {
          finish() {
            record(observer.takeRecords());
            observer.disconnect();
            return seen.size;
          },
        };
      });
      deliver(after, events);
      await expect(stack).toHaveCount(0);
      const settled = page.getByTestId(`player-area-${to}`).locator(selector);
      await expect(settled).toBeAttached();
      if (scenario === "net handoff") await expect(settled.locator(":scope > .control-glow")).toBeAttached();
      const count = await watcher.evaluate(async (watch) => {
        const frame = Promise.withResolvers<void>();
        requestAnimationFrame(() => requestAnimationFrame(() => frame.resolve()));
        await frame.promise;
        return watch.finish();
      });
      await watcher.dispose();
      expect(count).toBe(scenario === "net handoff" ? 1 : 0);
    });
  }
});
