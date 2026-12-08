import "fake-indexeddb/auto";
import { readFile } from "node:fs/promises";
import { resolve } from "node:path";
import { cleanup, render, waitFor } from "@testing-library/react";
import { afterEach, expect, it, vi } from "vitest";
import initDraft from "@wasm/draft";
import initEngine, { export_game_state_json } from "@wasm/engine";

import type { SetPackSequence } from "../draft-adapter";
import type { GameState } from "../types";
import { formatMetadata } from "../../data/formatRegistry";
import { GameProvider } from "../../providers/GameProvider";
import { drainQuickDraftPersistence } from "../../services/quickDraftPersistence";
import { useDraftStore } from "../../stores/draftStore";
import { usePreferencesStore } from "../../stores/preferencesStore";

const corpse = {
  name: "Walking Corpse", set_code: "ISD", collector_number: "126", rarity: "common",
  weight: 1, colors: ["B"], cmc: 2, type_line: "Creature — Zombie",
};
const opened = { set_code: "ISD", collector_number: "126", finish: { foil: "standard" } };
const pools: SetPackSequence = {
  sequence: ["ISD"],
  pools: [{
    code: "ISD", name: "Innistrad", release_date: null, prints: [], basic_lands: [],
    sheets: {
      common: { cards: [corpse], total_weight: 1, foil: false, balance_colors: false },
      foil: { cards: [{ ...corpse, foil_finish: { foil: "standard" } }], total_weight: 1, foil: true, balance_colors: false },
    },
    pack_variants_total_weight: 1,
    pack_variants: [{
      weight: 1, contents: [
        { slot: "common", count: 1, choices: [{ sheet: "common", weight: 1 }] },
        { slot: "foil", count: 1, choices: [{ sheet: "foil", weight: 1 }] },
      ],
    }],
  }],
};

const basicNames = ["Plains", "Island", "Swamp", "Mountain", "Forest"];
const emptyAbilities = { keywords: [], abilities: [], triggers: [], static_abilities: [], replacements: [] };
const cardData = {
  ...Object.fromEntries(basicNames.map((name) => [name.toLowerCase(), {
    ...emptyAbilities,
    name, mana_cost: { type: "NoCost" },
    card_type: { supertypes: ["Basic"], core_types: ["Land"], subtypes: [name] },
  }])),
  "walking corpse": {
    ...emptyAbilities,
    name: corpse.name, mana_cost: { type: "Cost", shards: ["Black"], generic: 1 },
    card_type: { supertypes: [], core_types: ["Creature"], subtypes: ["Zombie"] },
    power: { type: "Fixed", value: 2 }, toughness: { type: "Fixed", value: 2 },
    scryfall_oracle_id: "fea95888-e16a-4209-9cd4-623f7f4d2f67",
  },
};

afterEach(async () => {
  cleanup();
  useDraftStore.getState().reset();
  await drainQuickDraftPersistence();
  usePreferencesStore.setState(usePreferencesStore.getInitialState());
  sessionStorage.clear();
  localStorage.clear();
  vi.unstubAllGlobals();
});

it("launches the first Sealed game from Pairing with the opened foil through GameProvider", async () => {
  const wasmDir = resolve(__dirname, "../../wasm");
  const [draftModule, engineModule] = await Promise.all(
    ["draft_wasm_bg.wasm", "engine_wasm_bg.wasm"].map(async (file) =>
      WebAssembly.compile(await readFile(resolve(wasmDir, file)))),
  );
  await initDraft({ module_or_path: draftModule });
  await initEngine({ module_or_path: engineModule });
  vi.stubGlobal("Worker", undefined);
  vi.stubGlobal("fetch", vi.fn(async (input: RequestInfo | URL) =>
    String(input).endsWith("/card-data.json") ? Response.json(cardData) : new Response(null, { status: 404 })));
  usePreferencesStore.setState({ nativeEngineEnabled: false, artChain: [], artOverrides: {} });

  const draft = useDraftStore.getState;
  await draft().startSealedDraft(JSON.stringify(pools), "ISD", "Innistrad", 0);
  expect(draft().view).toMatchObject({ kind: "Sealed", status: "Deckbuilding" });
  const pool = draft().view!.pool;
  expect(pool).toContainEqual(expect.objectContaining({
    name: corpse.name, printing: { set_code: "ISD", collector_number: "126" },
  }));
  const foil = pool.find((card) => card.name === corpse.name && card.printing?.finish);
  expect(foil?.printing).toMatchObject(opened);
  draft().completeSealedOpening();
  for (const [order, card] of pool.entries()) {
    draft().setWorkspacePlacement(card.instance_id, {
      zone: card === foil ? "deck" : "sideboard", row: 0, column: 0, order,
    });
  }
  for (let copy = 0; copy < 39; copy++) draft().addBasicLand("Swamp");
  await draft().submitDeck();
  expect(draft()).toMatchObject({
    phase: "launching",
    view: {
      status: "Pairing",
      submitted_main_printings: [{ section: "main_deck", name: corpse.name, count: 1, printing: opened }],
    },
  });

  const navigate = vi.fn<(path: string) => void>();
  await draft().launchMatch(navigate);
  expect(navigate).toHaveBeenCalledTimes(1);
  const url = new URL(navigate.mock.calls[0][0], document.baseURI);
  const gameId = url.pathname.split("/").at(-1)!;
  const source = url.searchParams.get("source");
  const draftId = url.searchParams.get("draftId");
  expect(source).toBe("draft");
  expect(draftId).toBe(draft().draftId);
  expect(url.searchParams.get("match")).toBe("bo1");
  const handoffKey = `phase:draft-deck:${gameId}`;
  expect(sessionStorage.getItem(handoffKey)).toEqual(expect.any(String));

  const onNoDeck = vi.fn();
  render(
    <GameProvider gameId={gameId} mode="ai" source={source!} draftId={draftId!}
      difficulty={url.searchParams.get("difficulty") ?? undefined}
      firstPlayer={0} playerCount={2} matchConfig={{ match_type: "Bo1" }}
      formatConfig={formatMetadata("Limited")!.default_config} onNoDeck={onNoDeck}>
      <div />
    </GameProvider>,
  );
  await waitFor(() => {
    expect(onNoDeck).not.toHaveBeenCalled();
    expect(sessionStorage.getItem(handoffKey)).toBeNull();
  }, { timeout: 10_000 });
  const { state } = JSON.parse(export_game_state_json()) as { state: GameState };
  const { hand, library } = state.players[0];
  const openingDeck = [...hand, ...library].map((id) => state.objects[id]);
  expect(openingDeck).toHaveLength(40);
  const copies = openingDeck.filter((object) => object.name === corpse.name);
  expect(copies).toHaveLength(1);
  expect(copies[0].printing).toMatchObject({ ...opened, resolved_finish: opened.finish });
}, 120_000);
