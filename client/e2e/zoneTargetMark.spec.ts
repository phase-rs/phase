// Browser callbacks need DOM types in the Node-side e2e project.
/// <reference lib="dom" />
import { readdirSync, readFileSync } from "node:fs";
import { expect, test, type Locator, type Page } from "@playwright/test";

// A legal target in the graveyard lights the pile with the battlefield's lime
// ring, and the ring fades in and out instead of snapping.
//
// Restored through the shipped Load Game State UI and the real WASM adapter.
// Cards come from the engine's own typed fixtures, so Raise Dead carries its
// real targeting ability and the engine alone decides which cards are legal:
// "Return target creature card from your graveyard to your hand."
// https://api.scryfall.com/cards/named?exact=Raise%20Dead
type Json = Record<string, unknown>;
const fixtures = new URL("../../crates/engine/tests/fixtures/integration_cards/", import.meta.url);
function fixtureCard(key: string): Json {
  for (const file of readdirSync(fixtures)) {
    if (!file.endsWith(".jsonl")) continue;
    const line = readFileSync(new URL(file, fixtures), "utf8").split("\n").find((l) => l.startsWith(`{"key":${JSON.stringify(key)},`));
    if (line) return (JSON.parse(line) as { card: Json }).card;
  }
  throw new Error(`no fixture card ${key}`);
}
const contract = (name: string): Json => JSON.parse(readFileSync(new URL(`../../fixtures/adapter-contract/${name}`, import.meta.url), "utf8")) as Json;
const native = (contract("state_update.json").data as Json).state as Json;
const playerTemplate = (native.players as Json[])[0];
const objectDefaults = contract("game_object.json");

const fixed = (v: unknown) => (v == null ? null : typeof v === "object" ? (v as { value: number }).value : Number(v));
const database: Record<string, Json> = {};
function object(key: string, id: number, owner: number, zone: string): Json {
  const card = (database[key] ??= fixtureCard(key));
  const power = fixed(card.power), toughness = fixed(card.toughness);
  const color = (card.color_identity as string[] | undefined) ?? [];
  return {
    ...objectDefaults, id, card_id: id, owner, controller: owner, zone, name: card.name, base_name: card.name,
    card_types: card.card_type, base_card_types: card.card_type, mana_cost: card.mana_cost, base_mana_cost: card.mana_cost,
    power, base_power: power, toughness, base_toughness: toughness, loyalty: null, base_loyalty: null, color, base_color: color,
    keywords: card.keywords ?? [], base_keywords: card.keywords ?? [], abilities: card.abilities ?? [], base_abilities: card.abilities ?? [],
    trigger_definitions: card.triggers ?? [], base_trigger_definitions: card.triggers ?? [],
    static_definitions: card.static_abilities ?? [], base_static_definitions: card.static_abilities ?? [],
    replacement_definitions: card.replacements ?? [], base_replacement_definitions: card.replacements ?? [],
    counters: {}, timestamp: 1, entered_battlefield_turn: 0,
  };
}

/** The viewer's main phase: Raise Dead in hand, two Swamps, and a graveyard with three creature cards among a land and an instant. */
function raiseDeadBoard(): Json {
  const objects: Json[] = [
    object("raise dead", 10, 0, "Hand"),
    object("swamp", 100, 0, "Battlefield"), object("swamp", 101, 0, "Battlefield"),
    object("grizzly bears", 102, 1, "Battlefield"),
    object("runeclaw bear", 200, 0, "Graveyard"), object("lightning bolt", 201, 0, "Graveyard"),
    object("goblin guide", 202, 0, "Graveyard"), object("forest", 203, 0, "Graveyard"), object("gravedigger", 204, 0, "Graveyard"),
    ...[0, 1].flatMap((seat) => Array.from({ length: 6 }, (_, i) => object("forest", 300 + seat * 10 + i, seat, "Library"))),
  ];
  const zone = (name: string, seat: number) => objects.filter((o) => o.zone === name && o.owner === seat).map((o) => o.id);
  return {
    ...native, rng_seed: 1, turn_number: 3, active_player: 0, phase: "PreCombatMain",
    format_config: { ...(native.format_config as Json), min_players: 2, max_players: 2 },
    players: [0, 1].map((id) => ({ ...playerTemplate, id, graveyard: zone("Graveyard", id), library: zone("Library", id), hand: zone("Hand", id) })),
    seat_order: [0, 1], objects: Object.fromEntries(objects.map((o) => [o.id, o])),
    battlefield: objects.filter((o) => o.zone === "Battlefield").map((o) => o.id),
    stack: [], exile: [], command_zone: [], next_object_id: 900,
    priority_player: 0, priority_passes: [], waiting_for: { type: "Priority", data: { player: 0 } },
  };
}

async function load(page: Page) {
  await page.route("**/card-data.json", (route) => route.fulfill({ json: database }));
  await page.route("**/scryfall-data.json", (route) => route.fulfill({ json: {} }));
  await page.route("**/scryfall-sets.json", (route) => route.fulfill({ json: {} }));
  await page.route("https://api.scryfall.com/**", (route) => route.fulfill({ json: { object: "list", total_cards: 0, has_more: false, data: [] } }));
  await page.addInitScript(() => {
    if (localStorage.getItem("phase-preferences") !== null) return;
    localStorage.setItem("phase-preferences", JSON.stringify({ version: 42, state: {
      language: "en", multiplayerSplitLayoutNudgeDismissed: true, dismissedFlowHelpNudge: true,
      dismissedSandboxToolsNudge: true, dismissedReportCardNudge: true, animationSpeedMultiplier: 1,
      masterVolume: 0, sfxVolume: 0, musicVolume: 0, logPanelLastChoice: "closed", nativeEngineEnabled: false,
      priorityPassingMode: "FullControl",
    } }));
  });
  const board = raiseDeadBoard();
  await page.goto("/");
  await page.getByRole("button", { name: "Load Game State", exact: true }).click();
  await page.getByRole("textbox").fill(JSON.stringify(board));
  await page.getByRole("button", { name: "Load", exact: true }).click();
  await expect(page.getByTestId("player-area-0")).toBeVisible({ timeout: 60_000 });
}

/** One shadow entry: its colour's alpha (0 when fully transparent, whatever the channels) and its geometry. */
type Shadow = { color: string; alpha: number; geometry: string };
type Sample = { t: number; retained: boolean; running: number; shadows: Shadow[] | null; outline: { style: string; width: string; color: string; alpha: number } | null };
type Run = { t: number; prop: string; duration: number | null };

/** Records, on every frame, the pile's computed shadow list and outline, and each transition the sampled pile starts. */
async function watchPile(page: Page) {
  await page.evaluate(() => {
    const w = window as unknown as { __pile: { samples: Sample[]; runs: Run[] } };
    w.__pile = { samples: [], runs: [] };
    const t0 = performance.now();
    // Sample the one pile node that was there at rest: a transition can only run on a node that stays.
    const node = document.querySelector<HTMLElement>('[data-graveyard-pile="0"]');
    if (!node) throw new Error("no graveyard pile");
    const pile = () => (node.isConnected ? node : null);
    // Chrome serializes a colour as rgb()/rgba() or, for Tailwind v4's palette, oklch()/oklab() with an optional "/ alpha".
    const colorPattern = /(?:rgba?|oklch|oklab)\([^)]*\)/;
    const alphaOf = (color: string) => {
      const legacy = /^rgba\([^)]*,\s*([\d.]+)\)$/.exec(color);
      if (legacy) return Number(legacy[1]);
      const modern = /\/\s*([\d.]+)\)$/.exec(color);
      return modern ? Number(modern[1]) : 1;
    };
    const parse = (value: string): Shadow[] => value === "none" ? [] : value.split(/,(?![^(]*\))/).map((entry) => {
      const color = colorPattern.exec(entry)?.[0] ?? "";
      return { color, alpha: alphaOf(color), geometry: entry.replace(color, "").trim() };
    });
    const tick = () => {
      const el = pile();
      const style = el ? getComputedStyle(el) : null;
      w.__pile.samples.push({
        t: performance.now() - t0,
        retained: el !== null,
        // Running CSS transitions on the pile itself (any other animation is not the mark).
        running: el ? el.getAnimations().filter((a) => a instanceof CSSTransition).length : -1,
        shadows: style ? parse(style.boxShadow) : null,
        outline: style ? { style: style.outlineStyle, width: style.outlineWidth, color: style.outlineColor, alpha: alphaOf(style.outlineColor) } : null,
      });
      requestAnimationFrame(tick);
    };
    requestAnimationFrame(tick);
    document.addEventListener("transitionrun", (event) => {
      const el = event.target as HTMLElement;
      if (el !== pile()) return;
      // The transition's real timing, not the declared style.
      const running = el.getAnimations().find((a) => (a as CSSTransition).transitionProperty === event.propertyName);
      const duration = running?.effect?.getComputedTiming().duration;
      w.__pile.runs.push({ t: performance.now() - t0, prop: event.propertyName, duration: typeof duration === "number" ? duration : null });
    }, true);
  });
  return async () => page.evaluate(() => (window as unknown as { __pile: { samples: Sample[]; runs: Run[] } }).__pile);
}

/** The pile's mark in one sample, by shadow geometry: the 4px ring, the outer glow and the inner glow. */
function mark(sample: Sample) {
  const find = (geometry: string) => sample.shadows?.find((s) => s.geometry === geometry);
  return { ring: find("0px 0px 0px 4px"), glow: find("0px 0px 18px 6px"), inner: find("0px 0px 18px 4px inset") };
}
const alpha = (shadow: Shadow | undefined) => shadow?.alpha ?? null;
// Settled: no transition is still running on the pile, and every value is exactly its endpoint.
const settledLit = (s: Sample) => {
  const m = mark(s);
  return s.running === 0 && alpha(m.ring) === 1 && alpha(m.glow) === 0.72 && alpha(m.inner) === 0.22
    && s.outline?.style === "solid" && s.outline.alpha === 0.8;
};
const settledClear = (s: Sample) => {
  const m = mark(s);
  return s.running === 0 && alpha(m.ring) === 0 && alpha(m.glow) === 0 && alpha(m.inner) === 0 && s.outline?.style === "none";
};
// Tailwind's lime-300, oklch(89.7% 0.196 126.665), as Chrome serializes it in either space.
const LIME_300 = /^(?:oklch\(0\.897 0\.196 126\.6\d*\)|oklab\(0\.897 -0\.11\d* 0\.15\d*\))$/;

/** Cast Raise Dead by dragging it from the hand onto the table; returns the graveyard viewer it opens. */
async function castRaiseDead(page: Page) {
  // Wait for the hand to settle: the card's whole box is the same on two reads in a row.
  const hand = page.locator("[data-hand-card]");
  await expect(hand).toHaveCount(1);
  let card = await hand.boundingBox();
  await expect.poll(async () => {
    const next = await hand.boundingBox();
    const same = card !== null && next !== null
      && (["x", "y", "width", "height"] as const).every((key) => Math.abs(next[key] - card![key]) < 0.5);
    card = next;
    return same;
  }).toBe(true);
  if (!card) throw new Error("Raise Dead is not in hand");
  await page.mouse.move(card.x + card.width / 2, card.y + 30);
  await page.mouse.down();
  await page.mouse.move(card.x + card.width / 2, card.y - 120, { steps: 8 });
  await page.mouse.move(683, 384, { steps: 8 });
  await page.mouse.up();
  // The engine asks for the target and opens the graveyard: the three creature cards are legal.
  const viewer = page.getByRole("dialog").filter({ has: page.locator("[data-object-id]") });
  await expect(viewer).toBeVisible({ timeout: 10_000 });
  await expect(viewer.locator("button[data-object-id]")).toHaveCount(3);
  return viewer;
}

/** Press Tab until this control has focus, as a keyboard player reaches it. */
async function tabTo(page: Page, control: Locator) {
  for (let index = 0; index < 60; index++) {
    if (await control.evaluate((element) => element === document.activeElement)) return;
    await page.keyboard.press("Tab");
  }
  await expect(control).toBeFocused();
}

test("a legal graveyard target lights the pile's lime ring and clears it, gliding both ways", async ({ page }) => {
  test.setTimeout(120_000);
  await page.setViewportSize({ width: 1366, height: 768 });
  await load(page);
  const pile = page.locator('[data-graveyard-pile="0"]');
  await expect(pile).toBeVisible();
  const read = await watchPile(page);
  await expect.poll(async () => (await read()).samples.length).toBeGreaterThan(2);
  const before = (await read()).samples.length;

  const viewer = await castRaiseDead(page);
  await expect.poll(async () => settledLit((await read()).samples.at(-1)!), { timeout: 5_000 }).toBe(true);
  const litAt = (await read()).samples.length - 1;

  // Choosing Runeclaw Bear moves the prompt on, and the ring goes.
  await viewer.locator('button[data-object-id="200"]').click();
  await expect(viewer).toBeHidden({ timeout: 10_000 });
  await expect.poll(async () => settledClear((await read()).samples.at(-1)!), { timeout: 5_000 }).toBe(true);
  await page.waitForTimeout(300);
  const { samples, runs } = await read();
  const trace = (from: number, to: number) => JSON.stringify(samples.slice(from, to).map((s) => [Math.round(s.t), alpha(mark(s).glow)]));

  // The pile stayed the same node throughout, and every sample found the ring, the outer glow and the inner glow.
  expect(samples.filter((s) => !s.retained).length).toBe(0);
  const unread = samples.filter((s) => { const m = mark(s); return !m.ring || !m.glow || !m.inner; });
  expect(unread.length, `samples without the ring's shadows: ${JSON.stringify(unread.slice(0, 3))}`).toBe(0);
  // At rest before the cast: nothing painted, and no outline, so a focused pile keeps the browser's focus ring.
  const rest = samples[before - 1];
  expect(settledClear(rest)).toBe(true);
  expect(rest.outline?.style).toBe("none");
  // Lit: the battlefield's ring, solid 4px lime-300 (oklch L 0.897), the lime glows, and a 2px black outline at 80%.
  const lit = samples[litAt];
  expect(mark(lit).ring?.color).toMatch(LIME_300);
  expect(mark(lit).glow?.color).toMatch(/^rgba?\(190, 242, 100/);
  expect(mark(lit).inner?.color).toMatch(/^rgba?\(190, 242, 100/);
  expect(lit.outline).toMatchObject({ style: "solid", width: "2px", alpha: 0.8 });
  expect(lit.outline?.color).toMatch(/^(?:oklab\(0 0 0|rgba\(0, 0, 0)/);
  // Cleared: no ring, glow or outline left.
  const cleared = samples.at(-1)!;
  expect(settledClear(cleared)).toBe(true);
  expect(cleared.outline?.style).toBe("none");
  // Both ways the glow passed through values in between, rather than jumping. A jump between two
  // frames less than the 200ms transition apart is a snap; a longer gap means the runner stalled and
  // skipped the frames in between, which the 200ms transition checks below still cover.
  const glided = (from: number, to: number, start: number, end: number) => {
    const span = samples.slice(from, to);
    if (span.some((s) => { const a = alpha(mark(s).glow); return a !== null && a > 0 && a < 0.72; })) return true;
    const jump = span.findIndex((s, i) => i > 0 && alpha(mark(span[i - 1]).glow) === start && alpha(mark(s).glow) === end);
    return jump > 0 && span[jump].t - span[jump - 1].t >= 200;
  };
  expect(glided(before, litAt + 1, 0, 0.72), `glow while lighting: ${trace(before, litAt + 1)}`).toBe(true);
  expect(glided(litAt, samples.length, 0.72, 0), `glow while clearing: ${trace(litAt, samples.length)}`).toBe(true);
  // The sampled pile ran a 200ms shadow transition when it lit, and another when it cleared.
  const litTime = samples[litAt].t;
  const shadowRuns = runs.filter((r) => r.prop === "box-shadow");
  expect(shadowRuns.filter((r) => r.t <= litTime).map((r) => r.duration)).toContain(200);
  expect(shadowRuns.filter((r) => r.t > litTime).map((r) => r.duration)).toContain(200);
});

// Forced colors draws neither the ring nor the glow (both are box shadows) and repaints every
// outline in one system colour, so the focused lit card must differ in more than colour.
test("Tab between two lit cards shows which one is focused, in normal and forced colors", async ({ page }) => {
  test.setTimeout(120_000);
  await page.setViewportSize({ width: 1366, height: 768 });
  await load(page);
  const viewer = await castRaiseDead(page);
  const bear = viewer.locator('button[data-object-id="200"]');
  const goblin = viewer.locator('button[data-object-id="202"]');
  const outlineOf = (button: Locator) => button.evaluate((element) => {
    const style = getComputedStyle(element);
    return { style: style.outlineStyle, width: style.outlineWidth, offset: style.outlineOffset, color: style.outlineColor };
  });
  for (const colors of ["none", "active"] as const) {
    await page.emulateMedia({ forcedColors: colors, reducedMotion: "reduce" });
    expect(await page.evaluate(() => matchMedia("(forced-colors: active)").matches)).toBe(colors === "active");
    for (const [focused, other] of [[bear, goblin], [goblin, bear]] as const) {
      await tabTo(page, focused);
      await expect(focused).toBeFocused();
      // Focused: a solid 4px outline set 2px out; the other lit card keeps the thin 2px one.
      await expect.poll(() => outlineOf(focused)).toMatchObject({ style: "solid", width: "4px", offset: "2px" });
      expect(await outlineOf(other)).toMatchObject({ style: "solid", width: "2px", offset: "0px" });
      if (colors === "none") expect((await outlineOf(focused)).color).toMatch(/^(?:rgb\(255, 255, 255\)|oklab\(1 0 0\))$/);
    }
  }
});
