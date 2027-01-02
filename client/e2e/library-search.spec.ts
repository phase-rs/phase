/// <reference lib="dom" />
import { readFileSync } from "node:fs";
import { expect, test } from "@playwright/test";
import { strFromU8, unzipSync } from "fflate";
import type { FormatMetadata, GameAction, TrustedGameStateEnvelope } from "../src/adapter/types";
import * as engine from "../src/wasm/engine_wasm.js";

const vision = "Ancestral Vision";
const cases = [["Solemn Simulacrum", true], ["Path to Exile", false], ["Fierce Empath", true]] as const;
const deck = {
  main_deck: [...Array<string>(51).fill("Forest"), "Plains", "Grizzly Bears", ...Array<string>(4).fill("Shivan Dragon"), ...cases.map(([name]) => name)],
  commander: [], sideboard: [],
};
const cards = Object.fromEntries([...new Set([...deck.main_deck, vision, "Island"])].map(name => {
  const key = name.toLowerCase();
  const file = new URL(`../../crates/engine/tests/fixtures/integration_cards/${key[0]}.jsonl`, import.meta.url);
  const line = readFileSync(file, "utf8").split("\n").find(row => row.startsWith(`{"key":${JSON.stringify(key)},`));
  return [key, JSON.parse(line!).card];
}));

test.beforeAll(async () => {
  await engine.default({ module_or_path: readFileSync(new URL("../src/wasm/engine_wasm_bg.wasm", import.meta.url)) });
  engine.load_card_database(new TextEncoder().encode(JSON.stringify(cards)));
});

// Stage the board before casting so WASM creates the suspended frame and its bindings.
function checkpoint(name: string) {
  engine.clear_game_state();
  const legacy = (engine.getFormatRegistry() as FormatMetadata[]).find(f => f.format === "Legacy")!;
  const playerDeck = name === vision ? { ...deck, main_deck: [...Array<string>(59).fill("Island"), vision] } : deck;
  engine.initialize_game({ player: playerDeck, opponent: playerDeck, ai_decks: [] }, 5, legacy.default_config, { match_type: "Bo1" }, 2, 0);
  const read = (): TrustedGameStateEnvelope => JSON.parse(engine.export_game_state_json());
  const submit = (player: number, action: GameAction) =>
    expect(engine.submit_action(player, action), JSON.stringify(action)).toMatchObject({ status: "applied" });
  for (const player of [0, 1]) submit(player, { type: "MulliganDecision", data: { choice: { type: "Keep" } } });
  const pass = () => {
    const wait = read().state.waiting_for;
    if (wait.type !== "Priority") throw new Error(wait.type);
    submit(wait.data.player, { type: "PassPriority" });
  };
  for (let i = 0; i < 16 && read().state.phase !== "PreCombatMain"; i++) pass();
  const save = read();
  const { state } = save;
  const player = state.players[0];
  for (const id of player.hand.splice(0)) {
    state.objects[id].zone = "Library";
    player.library.push(id);
  }
  const stage = (card: string, zone: "Hand" | "Battlefield") => {
    const index = player.library.findIndex(id => state.objects[id].name === card);
    expect(index).toBeGreaterThanOrEqual(0);
    const [id] = player.library.splice(index, 1);
    state.objects[id].zone = zone;
    (zone === "Hand" ? player.hand : state.battlefield).push(id);
    return id;
  };
  const spell = stage(name, "Hand");
  if (name === vision) {
    stage("Island", "Battlefield");
    engine.restore_game_state(JSON.stringify(save));
    const suspend = (engine.get_legal_actions_js() as { actions: GameAction[] }).actions
      .find(a => a.type === "ActivateAbility" && a.data.source_id === spell);
    expect(suspend).toBeDefined();
    submit(0, suspend!);
    const upkeep = read();
    upkeep.state.objects[spell].counters.time = 1;
    upkeep.state.turn_number += 2;
    upkeep.state.phase = "Untap";
    engine.restore_game_state(JSON.stringify(upkeep));
    for (let i = 0; i < 16 && read().state.waiting_for.type === "Priority"; i++) pass();
    return engine.export_game_state_json();
  }
  for (const land of ["Forest", "Forest", "Forest", "Plains"]) stage(land, "Battlefield");
  const bears = stage("Grizzly Bears", "Battlefield");
  engine.restore_game_state(JSON.stringify(save));
  const cast = (engine.get_legal_actions_js() as { actions: GameAction[] }).actions
    .find(a => a.type === "CastSpell" && a.data.object_id === spell);
  expect(cast).toBeDefined();
  submit(0, cast!);
  if (read().state.waiting_for.type === "TargetSelection") submit(0, { type: "ChooseTarget", data: { target: { Object: bears } } });
  for (let i = 0; i < 8 && read().state.waiting_for.type === "Priority"; i++) pass();
  return engine.export_game_state_json();
}

for (const [name, accept] of [...cases, [vision, true] as const]) {
  const suspend = name === vision;
  test(`${suspend ? "Suspend" : "library search"} ${name} accept=${accept}`, async ({ page }) => {
    test.setTimeout(100_000);
    const saved = checkpoint(name);
    const before: TrustedGameStateEnvelope = JSON.parse(saved);
    const wait = before.state.waiting_for;
    if (wait.type !== "OptionalEffectChoice") throw new Error(wait.type);
    if (suspend) await page.setViewportSize({ width: 740, height: 360 });
    await page.emulateMedia({ reducedMotion: "reduce" });
    await page.route("**/card-data.json", route => route.fulfill({ json: cards }));
    await page.route("**/scryfall-*.json", route => route.fulfill({ json: {} }));
    await page.addInitScript(() => {
      Object.defineProperty(window, "showSaveFilePicker", { value: undefined });
      localStorage.setItem("phase-preferences", JSON.stringify({ version: 41, state: {
        language: "en", nativeEngineEnabled: false, animationSpeedMultiplier: 0, priorityPassingMode: "Standard",
      } }));
    });
    await page.goto("/");
    await page.getByRole("button", { name: "Load Game State", exact: true }).click();
    await page.getByRole("textbox").fill(saved);
    await page.getByRole("button", { name: "Load", exact: true }).click();
    const title = suspend ? "Cast Ancestral Vision without paying its mana cost?"
      : name === "Fierce Empath" ? "Search your library?" : "Search your library for a basic land?";
    const heading = page.getByRole("heading", { level: 2 }).filter({ hasText: title });
    const dialog = page.getByRole("dialog").filter({ has: heading });
    await expect(dialog).toBeVisible({ timeout: 60_000 });
    if (!suspend) await expect(heading.locator("xpath=following-sibling::p[1]")).toHaveText(wait.data.description!.replaceAll("~", name));
    const yes = dialog.getByRole("button").filter({ hasText: suspend ? "Cast Ancestral Vision" : "Search your library" });
    const no = dialog.getByRole("button").filter({ hasText: suspend ? "Leave Ancestral Vision in exile" : "Don't search" });
    for (const button of [yes, no]) {
      await expect(button).toBeVisible();
      await expect(button).not.toBeFocused();
    }
    await (accept ? yes : no).click();
    await expect(dialog).toHaveCount(0);
    const download = page.waitForEvent("download");
    await page.keyboard.press("Control+d");
    const [file] = Object.values(unzipSync(readFileSync(await (await download).path())));
    const { state }: TrustedGameStateEnvelope = JSON.parse(strFromU8(file));
    if (suspend) {
      expect(state.waiting_for).toMatchObject({ type: "TargetSelection", data: { pending_cast: { object_id: wait.data.source_id } } });
      return;
    }
    expect(state.waiting_for.type).toBe(accept ? "SearchChoice" : "Priority");
    if (state.waiting_for.type === "SearchChoice") {
      expect(state.waiting_for.data.cards.length).toBeGreaterThan(0);
      expect(state.objects[state.waiting_for.data.cards[0]].name).toBe(name === "Fierce Empath" ? "Shivan Dragon" : "Forest");
    } else expect(state.players[0].library).toEqual(before.state.players[0].library);
  });
}
