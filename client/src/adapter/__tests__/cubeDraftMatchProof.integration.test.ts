import "fake-indexeddb/auto";
import { clear as idbClear, set as idbSet } from "idb-keyval";
import { cleanup, fireEvent, render, screen, waitFor } from "@testing-library/react";
import { createElement } from "react";
import { readFileSync } from "node:fs";
import { readFile } from "node:fs/promises";
import { resolve } from "node:path";

import { beforeAll, describe, expect, it, vi } from "vitest";
import initDraft from "@wasm/draft";
import initEngine, {
  clear_game_state, export_game_state_json, get_legal_actions_js, submit_action, initialize_draft_match_game, initialize_game, load_card_database as loadEngineCards,
  get_card_face_data, search_cards_js,
} from "@wasm/engine";

const { hostRoom } = vi.hoisted(() => ({
  hostRoom: vi.fn(),
}));

vi.mock("../../network/connection", async (importOriginal) => ({
  ...(await importOriginal<typeof import("../../network/connection")>()),
  hostRoom,
}));

import fixture from "../../test/fixtures/draftMatchProof.json";
import {
  analyzeWorkspaceDeck,
  DraftAdapter,
  draftViewSessionId,
  draftViewPrompt,
  withDraftEngineOperation,
  type CubeDraftSettings,
  type DraftPlayerView,
  type LocalFifoSession,
} from "../draft-adapter";
import { P2PDraftHost } from "../p2p-draft-host";
import { formatMetadata } from "../../data/formatRegistry";
import {
  clearActiveDraftPod,
  getDraftStore,
  loadDraftHostSession,
  saveActiveDraftPod,
  type PersistedDraftHostSession,
} from "../../services/draftPersistence";
import type { CardPrinting, DeckPrinting, GameAction, GameState, ManaType } from "../types";
import type { AcceptedLimitedRegistrations } from "../engine-worker-client";
import { useMultiplayerDraftStore } from "../../stores/multiplayerDraftStore";

import { getSharedAdapter } from "../wasm-adapter";
import { CardInspector } from "../../components/draft/workspace/CardInspector";
import { LimitedDeckBuilder } from "../../components/draft/LimitedDeckBuilder";
import { createDraftWorkspaceState } from "../../components/draft/workspace/workspacePlacement";
import type { DraftWorkspaceState } from "../../components/draft/workspace/types";
import { createDefaultDraftWorkspacePreferences } from "../../components/draft/workspace/workspacePreferences";
import { clearQuickDraftSession, drainQuickDraftPersistence, loadQuickDraftSession, persistQuickDraftSnapshot } from "../../services/quickDraftPersistence";
import { useDraftStore } from "../../stores/draftStore";
import { CUSTOM_CUBE_SET_CODE } from "../draftKinds";

const wasmDir = resolve(__dirname, "../../wasm");
const cubeList = fixture.spells.map((name) => `15 ${name}`).join("\n");
/** The local runtime's explicit time for every call this file makes on it. */
const PROOF_NOW_MS = 1_700_000_000_000;
const FIXTURE_DIR = resolve(__dirname, "../../../../crates/engine/tests/fixtures/integration_cards");

/** Printed card records from the committed engine integration card fixture, keyed as the card export keys them. */
function fixtureCardRecords(names: readonly string[]): Array<readonly [string, unknown]> {
  return names.map((name) => {
    const key = name.toLowerCase();
    const rows = readFileSync(resolve(FIXTURE_DIR, `${key[0]}.jsonl`), "utf8");
    const entry = rows.split("\n").find((row) => row.startsWith(`{"key":"${key}",`));
    if (!entry) throw new Error(`No printed card fixture for ${name}`);
    const { card } = JSON.parse(entry) as { card: unknown };
    return [key, card] as const;
  });
}

const RUINS = "Academy Ruins";
const YORION = "Yorion, Sky Nomad";
const GYRUDA = "Gyruda, Doom of Depths";
/** Bala Ged Recovery // Bala Ged Sanctuary, by either face's name. */
const BALA_GED = ["Bala Ged Recovery", "Bala Ged Sanctuary"] as const;
/** Real printed records every card export in this file carries beside the synthetic cards. */
const PRINTED_RECORDS = fixtureCardRecords([...BALA_GED, GYRUDA, "Fire", "Ice", "Counterspell"]);

function cardData(): string {
  return JSON.stringify({ ...syntheticCardRecords(), ...Object.fromEntries(PRINTED_RECORDS) });
}

function syntheticCardRecords(): Record<string, unknown> {
  return Object.fromEntries([...fixture.spells, ...fixture.basics, YORION, RUINS].map((name) => [
    name.toLowerCase(),
    {
      name,
      mana_cost: { type: "NoCost" },
      card_type: {
        supertypes: name === RUINS ? ["Legendary"] : fixture.basics.includes(name) ? ["Basic"] : [],
        core_types: [name === RUINS || fixture.basics.includes(name) ? "Land" : "Creature"],
        subtypes: [],
      },
      power: fixture.basics.includes(name) ? null : "1",
      toughness: fixture.basics.includes(name) ? null : "1",
      loyalty: null,
      defense: null,
      oracle_text: null,
      abilities: [],
      triggers: [],
      static_abilities: [],
      replacements: [],
      // CR 702.139: Yorion's companion condition is "twenty cards more than the
      // minimum deck size" (the parser's `MinDeckSizeOver(20)`).
      keywords: name === YORION ? [{ Companion: { type: "MinDeckSizeOver", data: 20 } }] : [],
      bracket_signals: {
        game_changer: false, mass_land_denial: false, extra_turn: false, efficient_tutor: false,
      },
    },
  ]));
}

function settings(minDeckSize: number): CubeDraftSettings {
  return {
    pod_size: 2,
    pack_count: 2,
    cards_per_pack: 10,
    min_deck_size: minDeckSize,
    addable_cards: { policy: "StandardBasics", custom: [] },
  };
}

/**
 * A public cube start on the local FIFO runtime, drafted to deckbuilding by
 * one selection on each live prompt: the owner and the last view.
 */
async function draftTwenty(
  adapter: DraftAdapter,
  minimum: number,
  list = cubeList,
  cubeSettings = settings(minimum),
): Promise<LocalFifoSession> {
  const started = await adapter.initializeCube(
    list, "Twenty-card proof", cubeSettings, 0, 291, "EngineBots", PROOF_NOW_MS,
  );
  expect(typeof started.owner).toBe("number");
  expect(started.view.status).toBe("Drafting");
  expect(started.view.flow).toBe("FifoAsync");
  let view = started.view;
  for (let step = 0; step < 25 && view.status === "Drafting"; step += 1) {
    const prompt = draftViewPrompt(view);
    const card = view.current_pack?.[0];
    if (!prompt || !card) throw new Error(`Cube draft stalled at selection ${step}: ${view.status}`);
    view = await withDraftEngineOperation((lease) => lease.localFifoSelect(started.owner, {
      prompt_id: prompt,
      picked_card_instance_ids: [card.instance_id],
      burned_card_instance_ids: [],
      effect_card_instance_ids: [],
    }, PROOF_NOW_MS));
  }
  expect(view.status).toBe("Deckbuilding");
  expect(view.pool).toHaveLength(20);
  return { owner: started.owner, view };
}

/**
 * A two-seat legacy cube pod made by the P2P constructor, the one route that
 * still makes a legacy cube session now that a public cube start is local FIFO.
 */
function createLegacyCubePod(adapter: DraftAdapter, cubeName: string, seed: number, list = cubeList): Promise<DraftPlayerView> {
  return adapter.createMultiplayerDraft(
    {
      type: "Cube",
      data: { cube_list_text: list, cube_name: cubeName, cube_draft_settings: settings(20) },
    },
    [
      { type: "Human", player_id: 0, display_name: "Host" },
      { type: "Bot", name: "Bot 1" },
    ],
    "Premier",
    seed,
    "cube-proof",
    "Swiss",
    "Casual",
    0,
  );
}

function installedDecks(): string[][] {
  const envelope = JSON.parse(export_game_state_json()) as { state: Record<string, unknown> };
  const state = envelope.state;
  const players = state.players as Array<{ library: unknown[]; hand: unknown[] }>;
  const objects = state.objects as Record<string, { name: string }> | Map<unknown, { name: string }>;
  return players.map(({ library, hand }) => [...library, ...hand].map((id) => {
    const card = objects instanceof Map ? objects.get(id) : objects[String(id)];
    if (!card) throw new Error(`Missing installed card object ${String(id)}`);
    return card.name;
  }));
}

describe("custom Cube submission to real Limited game", () => {
  beforeAll(async () => {
    const [draftBytes, engineBytes] = await Promise.all([
      readFile(resolve(wasmDir, "draft_wasm_bg.wasm")),
      readFile(resolve(wasmDir, "engine_wasm_bg.wasm")),
    ]);
    await initDraft({ module_or_path: await WebAssembly.compile(draftBytes) });
    await initEngine({ module_or_path: await WebAssembly.compile(engineBytes) });
    const data = new TextEncoder().encode(cardData());
    const adapter = new DraftAdapter();
    expect(await adapter.loadCardDatabase(data)).toBeGreaterThan(0);
    loadEngineCards(data);
  }, 300_000);

  it("shows both halves of a drafted Fire // Ice in Inspector", async () => {
    const { view } = await draftTwenty(new DraftAdapter(), 20, "40 Fire // Ice");
    // Use the database loaded above in place of the shared worker's database.
    const lookup = vi.spyOn(getSharedAdapter(), "getCardFaceData")
      .mockImplementation(async (name) => get_card_face_data(name));
    try {
      const { container } = render(createElement(CardInspector, {
        card: { name: view.pool[0].name }, emptyLabel: "",
      }));
      const caption = container.querySelector("figcaption")!;
      for (const [, record] of fixtureCardRecords(["Fire", "Ice"])) {
        const face = record as { name: string; oracle_text: string };
        await waitFor(() => expect(caption.textContent).toContain(face.oracle_text));
        expect(screen.getByRole("heading", { name: face.name })).toBeInTheDocument();
      }
      expect(screen.getAllByText("Instant")).toHaveLength(2);
    } finally {
      cleanup();
      lookup.mockRestore();
    }
  });

  it("resumes a mixed Cube workspace before clearing and restoring exact copies", async () => {
    const draft = useDraftStore.getState;
    const id = "cube-resume-clear";
    const preferences = createDefaultDraftWorkspacePreferences();
    vi.stubGlobal("fetch", vi.fn(async () => new Response(cardData())));
    try {
      const cubeSettings = { ...settings(20), addable_cards: { policy: "CustomOnly" as const, custom: [RUINS] } };
      const { owner, view } = await draftTwenty(new DraftAdapter(), 20, `40 ${RUINS}`, cubeSettings);
      const [physical, arrival, ...pooled] = view.pool;
      expect(physical.name).toBe(RUINS);
      expect(view.addable_cards).toContain(RUINS);
      const virtualId = "saved-virtual-ruins";
      const saved: DraftWorkspaceState = {
        ...createDraftWorkspaceState(),
        placements: {
          ...Object.fromEntries(pooled.map((card, order) => [
            card.instance_id, { zone: "sideboard", column: 2, row: 0, order },
          ])),
          [physical.instance_id]: { zone: "deck", column: 3, row: 0, order: 0 },
          [virtualId]: { zone: "deck", column: 4, row: 0, order: 0 },
        },
        virtualBasics: [{ instanceId: virtualId, name: RUINS }],
      };
      const sessionId = draftViewSessionId(view);
      if (sessionId === null) throw new Error("Expected the Cube FIFO session ID");
      const sessionJson = await withDraftEngineOperation((lease) => lease.exportLocalFifoSession(owner));
      await persistQuickDraftSnapshot(id, sessionJson, {
        phase: "deckbuilding", workspace: saved, mainDeck: [RUINS, RUINS], landCounts: {}, poolSortMode: "color", poolPanelOpen: true,
        deckRevision: draft().durableDeckRevision,
      }, {
        id, kind: "Quick", setCode: CUSTOM_CUBE_SET_CODE, difficulty: 0, phase: "deckbuilding",
        pickCount: view.pool.length, updatedAt: Date.now(), localFifoSessionId: sessionId,
      });
      expect((await loadQuickDraftSession(id))?.workspace).toEqual(saved);
      expect(await draft().resumeDraft()).toEqual({ status: "resumed", draftId: id });
      const restored = {
        ...saved,
        placements: {
          ...saved.placements,
          [arrival.instance_id]: { zone: "sideboard", column: 0, row: 0, order: 0 },
        },
      };
      expect(draft().workspaceState).toEqual(restored);

      function Builder() {
        const state = useDraftStore();
        return createElement(LimitedDeckBuilder, {
          responsiveLayout: "phone-portrait",
          showSuggestions: false,
          local: {
            view: state.view!, workspace: state.workspaceState!, preferences,
            interactionLocked: false, onPreferencesChange: () => {},
            onWorkspaceChange: state.setWorkspaceState, onSubmitDeck: state.submitDeck,
            onWorkspaceTransaction: (next, baseline) => (state.setWorkspaceState(next, baseline)
              ? useDraftStore.getState().workspaceState
              : null),
            onAddBasicLand: state.addBasicLand, onRemoveBasicLand: state.removeBasicLand,
          },
        });
      }

      render(createElement(Builder));
      // Clear acts on the real engine's classification of this workspace, so
      // it waits for that analysis (which loads the card data it needs).
      const clear = screen.getByRole("button", { name: "Clear deck" });
      await waitFor(() => expect(clear).toBeEnabled());
      fireEvent.click(clear);
      const clearedPlacements = { ...restored.placements };
      delete clearedPlacements[virtualId];
      clearedPlacements[physical.instance_id] = { zone: "sideboard", column: 3, row: 0, order: 0 };
      expect(draft().workspaceState).toEqual({ ...restored, placements: clearedPlacements, virtualBasics: [] });
      fireEvent.click(screen.getByRole("button", { name: "Undo" }));
      expect(draft().workspaceState).toEqual(restored);
    } finally {
      cleanup();
      draft().reset();
      await drainQuickDraftPersistence();
      await clearQuickDraftSession(id);
      vi.unstubAllGlobals();
    }
  });

  it("installs the exact exported 20-card submission as an engine game", async () => {
    const adapter = new DraftAdapter();
    const { owner, view } = await draftTwenty(adapter, 20);
    expect(view.min_deck_size).toBe(20);
    const submitted = view.pool.map((card) => card.name);
    expect(submitted).toHaveLength(20);
    const accepted = await withDraftEngineOperation((lease) =>
      lease.localFifoSubmitDeck(owner, submitted, [], PROOF_NOW_MS));
    expect(accepted.seats[0].has_submitted_deck).toBe(true);
    const session = JSON.parse(await withDraftEngineOperation((lease) => lease.exportLocalFifoSession(owner))) as {
      submitted_decks: Record<string, { seat: number; main_deck: string[] }>;
    };
    const exported = Object.values(session.submitted_decks).find((deck) => deck.seat === 0);
    expect(exported?.main_deck).toEqual(submitted);
    if (!exported) throw new Error("Accepted Cube deck was not exported");

    const payload = {
      player: { main_deck: exported.main_deck, sideboard: [], commander: [] },
      opponent: { main_deck: Array<string>(20).fill("Forest"), sideboard: [], commander: [] },
      ai_decks: [],
    };
    expect(payload.player.main_deck).toBe(exported.main_deck);
    const result = initialize_draft_match_game(
      payload, 291, formatMetadata("Limited")!.default_config, { match_type: "Bo1" }, 2, 0,
      // The draft-match initializer's authority: the session's resolved minimum.
      { session_min_deck_size: view.min_deck_size },
    ) as { error?: boolean; reasons?: string[] };
    expect(result.error, result.reasons?.join("; ")).not.toBe(true);
    const decks = installedDecks();
    expect(decks).toHaveLength(2);
    expect([...decks[0]].sort()).toEqual([...exported.main_deck].sort());
    expect(decks[1]).toHaveLength(20);
    expect((get_legal_actions_js() as { actions: unknown[] }).actions.length).toBeGreaterThan(0);
    console.info(`Cube proof: exported submission ${exported.main_deck.length}, game decks ${decks.map((deck) => deck.length).join("/")}`);

    const invalid = initialize_draft_match_game(
      { ...payload, player: { ...payload.player, main_deck: [...exported.main_deck.slice(1), "Unknown proof card"] } },
      291, formatMetadata("Limited")!.default_config, { match_type: "Bo1" }, 2, 0,
      { session_min_deck_size: view.min_deck_size },
    ) as { error?: boolean; reasons?: string[] };
    expect(invalid.error).toBe(true);
    expect(invalid.reasons?.join("; ")).toContain("Unknown proof card");
  }, 300_000);

  // CR 100.2b + CR 702.139: a Cube session's configured minimum deck size (20,
  // 50) is proven end to end through the REAL draft and engine WASM. The draft
  // submission applies the ordinary minimum and the Yorion-class companion
  // condition (twenty cards over the minimum); the match is then started
  // through the draft-match initializer, the only entry that confers the
  // session minimum on a Limited game.
  const cubeListWithYorion = `${cubeList}
8 ${YORION}`;

  async function draftWithYorion(
    adapter: DraftAdapter, minimum: number, seed: number,
  ): Promise<LocalFifoSession & { spells: string[] }> {
    const started = await adapter.initializeCube(
      cubeListWithYorion, "Yorion proof", settings(minimum), 0, seed, "EngineBots", PROOF_NOW_MS,
    );
    let view = started.view;
    for (let step = 0; step < 25 && view.status === "Drafting"; step += 1) {
      const prompt = draftViewPrompt(view);
      const pack = view.current_pack ?? [];
      const card = pack.find((c) => c.name === YORION) ?? pack[0];
      if (!prompt || !card) throw new Error(`Cube draft stalled at selection ${step}: ${view.status}`);
      view = await withDraftEngineOperation((lease) => lease.localFifoSelect(started.owner, {
        prompt_id: prompt,
        picked_card_instance_ids: [card.instance_id],
        burned_card_instance_ids: [],
        effect_card_instance_ids: [],
      }, PROOF_NOW_MS));
    }
    expect(view.status).toBe("Deckbuilding");
    const names = view.pool.map((card) => card.name);
    const yorionAt = names.indexOf(YORION);
    expect(yorionAt, "the pool holds a drafted Yorion").toBeGreaterThanOrEqual(0);
    // Every other drafted card is deck material; the Yorion copy is the one
    // "outside the game" (CR 702.139a), so it stays out of the deck.
    return { owner: started.owner, view, spells: names.filter((_, i) => i !== yorionAt) };
  }

  const submitLocalDeck = (owner: LocalFifoSession["owner"], deck: string[], companion?: string) =>
    withDraftEngineOperation((lease) => lease.localFifoSubmitDeck(owner, deck, [], PROOF_NOW_MS, companion));

  const deckOf = (spells: string[], size: number): string[] =>
    size <= spells.length ? spells.slice(0, size) : [...spells, ...Array<string>(size - spells.length).fill("Plains")];

  function launch(
    mainDeck: string[], minimum: number | undefined, config = formatMetadata("Limited")!.default_config,
  ): { error?: boolean; reasons?: string[] } {
    const payload = {
      player: { main_deck: mainDeck, sideboard: [], commander: [], companion: [YORION] },
      opponent: { main_deck: Array<string>(20).fill("Forest"), sideboard: [], commander: [] },
      ai_decks: [],
    };
    // `undefined` is an ordinary launch through the generic initializer, which
    // takes no minimum; a number is the accepted draft's match launch.
    return (minimum === undefined
      ? initialize_game(payload, 291, config, { match_type: "Bo1" }, 2, 0)
      : initialize_draft_match_game(
        payload, 291, config, { match_type: "Bo1" }, 2, 0, { session_min_deck_size: minimum },
      )
    ) as { error?: boolean; reasons?: string[] };
  }

  it.each([20, 50])("accepts exactly the %i-card Cube minimum and refuses one card fewer", async (minimum) => {
    const adapter = new DraftAdapter();
    const { owner, spells } = await draftWithYorion(adapter, minimum, 291);
    await expect(submitLocalDeck(owner, deckOf(spells, minimum - 1)))
      .rejects.toThrow(`minimum is ${minimum}`);
    const accepted = await submitLocalDeck(owner, deckOf(spells, minimum));
    expect(accepted.seats[0].has_submitted_deck).toBe(true);
  }, 300_000);

  it.each([20, 50])(
    "measures Yorion against a %i-card Cube minimum, at submission and at the draft-match initializer",
    async (minimum) => {
      const adapter = new DraftAdapter();
      const { owner, spells } = await draftWithYorion(adapter, minimum, 291);
      const threshold = minimum + 20;
      // One card short of "twenty more than the minimum": refused before the
      // draft acknowledges anything.
      await expect(submitLocalDeck(owner, deckOf(spells, threshold - 1), YORION))
        .rejects.toThrow("not a legal companion");
      expect((await withDraftEngineOperation((lease) => lease.localFifoView(owner)))
        .seats[0].has_submitted_deck).toBe(false);
      const accepted = await submitLocalDeck(owner, deckOf(spells, threshold), YORION);
      expect(accepted.seats[0].has_submitted_deck).toBe(true);
      expect(accepted.submitted_companion).toBe(YORION);

      // The engine agrees at match admission, under the draft authority.
      const base = formatMetadata("Limited")!.default_config;
      const exact = launch(deckOf(spells, threshold), minimum);
      expect(exact.error, exact.reasons?.join("; ")).not.toBe(true);
      const short = launch(deckOf(spells, threshold - 1), minimum);
      expect(short.error).toBe(true);
      expect(short.reasons?.join("; ")).toContain("not a legal companion");

      // The session minimum is conferred only by the initializer's parameter.
      if (minimum < 40) {
        // The registry's 40 would demand 60 cards, so this deck needs the session rule.
        const registry = launch(deckOf(spells, threshold), undefined);
        expect(registry.error).toBe(true);
        expect(registry.reasons?.join("; ")).toContain("not a legal companion");
      }
      const forged = launch(deckOf(spells, threshold), undefined, {
        ...base, deck_size: { type: "Minimum", data: minimum }, deck_size_origin: "DraftSession",
      });
      expect(forged.error).toBe(true);
      expect(forged.reasons?.join("; ")).toContain("conferred by a draft match");
      const handEdited = launch(deckOf(spells, threshold), undefined, {
        ...base, deck_size: { type: "Minimum", data: minimum },
      });
      expect(handEdited.error).toBe(true);
      expect(handEdited.reasons?.join("; ")).toContain("deserialization failed");
    },
    300_000,
  );

  /**
   * A public cube start drafted to deckbuilding, picking each of `wanted` once
   * when its pack offers it (else the pack's first card): the owner and view.
   */
  async function draftPicking(
    adapter: DraftAdapter, list: string, wanted: readonly string[],
  ): Promise<LocalFifoSession> {
    const started = await adapter.initializeCube(
      list, "Companion proof", settings(20), 0, 291, "EngineBots", PROOF_NOW_MS,
    );
    let view = started.view;
    const picked = new Set<string>();
    for (let step = 0; step < 25 && view.status === "Drafting"; step += 1) {
      const prompt = draftViewPrompt(view);
      const pack = view.current_pack ?? [];
      const card = pack.find((c) => wanted.includes(c.name) && !picked.has(c.name)) ?? pack[0];
      if (!prompt || !card) throw new Error(`Cube draft stalled at selection ${step}: ${view.status}`);
      picked.add(card.name);
      view = await withDraftEngineOperation((lease) => lease.localFifoSelect(started.owner, {
        prompt_id: prompt,
        picked_card_instance_ids: [card.instance_id],
        burned_card_instance_ids: [],
        effect_card_instance_ids: [],
      }, PROOF_NOW_MS));
    }
    expect(view.status).toBe("Deckbuilding");
    return { owner: started.owner, view };
  }

  function mockHostRoom() {
    hostRoom.mockImplementation(async (_signal: AbortSignal | undefined, options: { preferredRoomCode?: string } = {}) => {
      const roomCode = options.preferredRoomCode ?? "ABCDE";
      return {
        roomCode,
        peerId: `host-${roomCode}`,
        peer: { destroy: vi.fn() } as never,
        onGuestConnected: vi.fn(() => vi.fn()),
        destroy: vi.fn(),
      };
    });
  }

  it("restores an accepted back-face copy and its exact sideboard in an older Cube pod", async () => {
    const adapter = new DraftAdapter();
    const [front, back] = BALA_GED;
    const list = `40 ${back}`;
    const cubeName = "Back faces";
    await createLegacyCubePod(adapter, cubeName, 291, list);
    for (let pick = 0; pick < 20; pick++) {
      for (const seat of [0, 1]) {
        const { current_pack } = await adapter.getViewForSeat(seat);
        await adapter.submitPickForSeat(seat, [current_pack![0].instance_id]);
      }
    }
    const { pool } = await adapter.getViewForSeat(0);
    expect(pool[0].name).toBe(front);
    const id = pool[0].instance_id;
    const mainDeck = [front, ...Array<string>(19).fill("Forest")];
    const copySelection = [id, ...Array<null>(19).fill(null)];
    const { accepted_deck: accepted } = await adapter.submitDeckForSeat(0, mainDeck, [], null, copySelection);
    const sideboardCopyIds = pool.slice(1).map((card) => card.instance_id);
    expect(accepted?.sideboardCopyIds).toEqual(expect.arrayContaining(sideboardCopyIds));

    // Older imports stored the listed face throughout the session and owner record.
    const draftSessionJson = JSON.stringify(JSON.parse(await adapter.exportSession()), (_, value) =>
      value?.instance_id && value.name === front
        ? { ...value, name: back, type_line: "Land", cmc: 0, colors: [] }
        : value === front ? back : value);
    const savedMain = [back, ...mainDeck.slice(1)];
    const session: PersistedDraftHostSession = {
      persistenceId: "back-face", roomCode: "BBBBB", kind: "Premier", podSize: 2,
      hostDisplayName: "Host", tournamentFormat: "Swiss", podPolicy: "Casual",
      seatTokens: { 0: "host" }, seatNames: { 0: "Host" }, kickedTokens: [],
      draftStarted: true, draftCode: "cube-proof", draftSessionJson,
      poolInput: { type: "Cube", data: { cube_list_text: list, cube_name: cubeName, cube_draft_settings: settings(20) } },
      acceptedDeckOwners: [{ ...accepted!, seat: 0, revision: 1, mainDeck: savedMain }],
    };
    mockHostRoom();
    const store = useMultiplayerDraftStore.getState;
    vi.stubGlobal("fetch", vi.fn(async () => new Response(cardData())));
    try {
      await idbClear(getDraftStore());
      await idbSet(`phase-draft-host:${session.persistenceId}`, session, getDraftStore());
      // A recovery resumes the pod the stored locator leads to, as the saved
      // pod resume does, so the locator names this record before resuming.
      saveActiveDraftPod({
        id: session.persistenceId, roomCode: session.roomCode, kind: session.kind, podSize: session.podSize,
        hostDisplayName: session.hostDisplayName, tournamentFormat: session.tournamentFormat,
        podPolicy: session.podPolicy, phase: "deckbuilding", pickCount: 0, updatedAt: Date.now(),
      });
      expect(await store().resumeHostedDraft({
        config: { ...session, preferredRoomCode: session.roomCode, recovery: { session } },
        isCurrent: () => true, routeSignal: new AbortController().signal,
      })).toBe("resumed");
      expect(store().mainDeck).toEqual([back]);
      expect(store().landCounts).toEqual({ Forest: 19 });
      const placements = store().workspaceState!.placements;
      expect(placements[id].zone).toBe("deck");
      for (const sideId of sideboardCopyIds) expect(placements[sideId].zone).toBe("sideboard");
      expect((await adapter.getViewForSeat(0)).pool[0]).toMatchObject({ name: back, cmc: 3, type_line: "Sorcery" });
    } finally {
      await store().leave(true);
      clearActiveDraftPod();
      await idbClear(getDraftStore());
      vi.unstubAllGlobals();
    }
  });

  it("restores old single-face Cube copies with the fresh import's groups and filters", async () => {
    const adapter = new DraftAdapter();
    const { owner, view } = await draftPicking(adapter, "40 Fire", ["Fire"]);
    const json = await withDraftEngineOperation((lease) => lease.exportLocalFifoSession(owner));
    const singleFaceSave = (snapshot: string) => JSON.stringify(JSON.parse(snapshot), (_, value) =>
      value?.name === "Fire" && value.instance_id ? { ...value, cmc: 2, colors: ["R"] } : value);
    const legacy = singleFaceSave(json);
    expect(JSON.parse(legacy).pools[0][0]).toMatchObject({ name: "Fire", cmc: 2, colors: ["R"] });
    const restored = await withDraftEngineOperation((lease) => lease.importLocalFifoSession(legacy, 0));
    const listing = (pool: DraftPlayerView["pool"]) => adapter.projectPoolListing(pool, {
      grouping: "color", order: "mana_value",
      filter: { query: "", colors: ["multicolor"], types: [], rarities: [], mana_value: { min: 4, max: 4 } },
    });
    const result = await listing(restored.view.pool);
    expect(result.matching).toBe(20);
    expect(result).toEqual(await listing(view.pool));

    const pod = await createLegacyCubePod(adapter, "Split cards", 291, "40 Fire");
    const savedPod = singleFaceSave(await adapter.exportSession());
    const resumed = await adapter.importSession(savedPod, 0);
    expect(resumed.current_pack).toEqual(pod.current_pack);
    expect((await listing(resumed.current_pack ?? [])).matching).toBeGreaterThan(0);
  });

  it("reports blue for both drafted and added Counterspell rows", async () => {
    const { view } = await draftPicking(new DraftAdapter(), "40 Counterspell", ["Counterspell"]);
    for (const physical of [true, false]) {
      const analysis = await analyzeWorkspaceDeck({
        physical_deck: physical ? [view.pool[0]] : [],
        virtual_deck: physical ? [] : [{ instance_id: "added", name: "Counterspell", zone: "deck" }],
        authorized_addition_names: ["Counterspell"],
      });
      expect(analysis.sections.flatMap((section) => section.rows)).toMatchObject([
        { name: "Counterspell", colors: ["U"] },
      ]);
    }
  });

  // CR 712.8a: "While a double-faced card is outside the game or in a zone
  // other than the battlefield or stack, it has only the characteristics of its
  // front face." CR 702.139a: a companion's condition must be "fulfilled by
  // your starting deck". The Cube records Bala Ged Recovery (a {2}{G} sorcery,
  // "Return target card from your graveyard to your hand.") for a copy imported
  // as either Bala Ged Recovery or Bala Ged Sanctuary (its land back face).
  // Drafted beside Gyruda, Doom of Depths ("Your starting deck
  // contains only cards with even mana values."), either spelling plus Forests
  // shows the same Deck statistics -- one mana-value-3 sorcery -- and the public
  // submit action refuses Gyruda for it, while an all-Forest deck (mana value 0,
  // CR 202.3a) admits Gyruda. Real records from the engine's committed fixture.
  it("refuses Gyruda for a Bala Ged deck under either face's name, with identical statistics", async () => {
    const statistics = [];
    for (const name of BALA_GED) {
      const { owner, view } = await draftPicking(new DraftAdapter(), `20 ${name}\n20 ${GYRUDA}`, [BALA_GED[0], GYRUDA]);
      const copy = view.pool.find((card) => card.name === BALA_GED[0]);
      if (!copy) throw new Error(`${name} was not drafted`);
      expect(view.pool.some((card) => card.name === GYRUDA), "Gyruda is drafted, outside the deck").toBe(true);

      const analysis = await analyzeWorkspaceDeck({
        physical_deck: [copy],
        virtual_deck: Array.from({ length: 19 }, (_, index) => ({
          instance_id: `forest-${index}`, name: "Forest", zone: "deck" as const,
        })),
        authorized_addition_names: [],
      });
      statistics.push(analysis.statistics);

      const deck = [copy.name, ...Array<string>(19).fill("Forest")];
      await expect(submitLocalDeck(owner, deck, GYRUDA))
        .rejects.toThrow(`companion '${GYRUDA}' is not a legal companion for this starting deck`);
      expect((await withDraftEngineOperation((lease) => lease.localFifoView(owner)))
        .seats[0].has_submitted_deck).toBe(false);

      const control = await submitLocalDeck(owner, Array<string>(20).fill("Forest"), GYRUDA);
      expect(control.seats[0].has_submitted_deck).toBe(true);
      expect(control.submitted_companion).toBe(GYRUDA);
    }
    expect(statistics[0]).toEqual(statistics[1]);
    expect(statistics[0]).toMatchObject({
      lands: 19, spells: 1, curve: [0, 0, 0, 1, 0, 0, 0], color_pips: [0, 0, 0, 0, 1],
    });
    expect(statistics[0]?.type_rows.find((row) => row.core_type === "Sorcery")?.count).toBe(1);
  }, 300_000);

  // CR 712.8a + CR 105.2: the deck builder's search (the engine's search
  // export) reads one whole card per filter set: Bala Ged is a green sorcery,
  // never a green land, and either face's name finds it.
  it("searches Bala Ged as a green sorcery under either face's name", () => {
    const names = (query: Record<string, unknown>) =>
      (search_cards_js(query) as { results: Array<{ name: string }> }).results.map((card) => card.name);
    expect(names({ text: "bala ged", colors: ["G"], type_line: "land" })).toEqual([]);
    expect(names({ text: "bala ged", colors: ["G"], type_line: "sorcery" })).toEqual(["Bala Ged Recovery"]);
    for (const name of BALA_GED) {
      expect(names({ text: name, colors: ["G"] }), name).toEqual(["Bala Ged Recovery"]);
    }
  });

  it("rejects the adjacent 21-card Cube minimum after reaching Deckbuilding", async () => {
    const adapter = new DraftAdapter();
    const { owner, view } = await draftTwenty(adapter, 21);
    expect(view.min_deck_size).toBe(21);
    await expect(withDraftEngineOperation((lease) =>
      lease.localFifoSubmitDeck(owner, view.pool.map((card) => card.name), [], PROOF_NOW_MS)))
      .rejects.toThrow("deck has 20 cards, minimum is 21");
  }, 300_000);

  it("checks an exported session with the legacy admission without installing it", async () => {
    const adapter = new DraftAdapter();
    // Each leg exports and re-exports before the other installs a session:
    // a public cube start retires the legacy session, and the legacy export
    // refuses a local FIFO one.
    const started = await adapter.initializeCube(
      cubeList, "Admission proof", settings(20), 0, 291, "EngineBots", PROOF_NOW_MS,
    );
    const localExport = () => withDraftEngineOperation((lease) => lease.exportLocalFifoSession(started.owner));
    const local = await localExport();
    expect(await adapter.checkRestorableSession(local)).toEqual({ type: "Incompatible" });
    expect(await localExport()).toBe(local);

    // Reach: the P2P constructor made a legacy session.
    expect((await createLegacyCubePod(adapter, "Admission proof", 291)).status).toBe("Drafting");
    const exported = await adapter.exportSession();
    const session = JSON.parse(exported) as { config: Record<string, unknown> };

    // Reach: the session the engine exported passes the check.
    expect(await adapter.checkRestorableSession(exported)).toEqual({ type: "Admitted" });
    expect(await adapter.checkRestorableSession(JSON.stringify({
      ...session,
      config: { ...session.config, flow: "FifoAsync" },
    }))).toEqual({ type: "Incompatible" });
    expect(await adapter.checkRestorableSession(JSON.stringify({
      ...session,
      config: { ...session.config, selection_policy: { burns_per_pick: 1, discard_threshold: 0 } },
    }))).toEqual({ type: "Incompatible" });
    expect(await adapter.checkRestorableSession("{")).toEqual({ type: "Unreadable" });
    expect(await adapter.exportSession()).toBe(exported);
  }, 300_000);

  it("keeps a recovering host's saved session out of an installed host's draft engine session", async () => {
    const engine = new DraftAdapter();
    await createLegacyCubePod(engine, "Recovered pod", 401);
    const recoveredSession = await engine.exportSession();
    await createLegacyCubePod(engine, "Installed pod", 402);
    const installedSession = await engine.exportSession();
    const ownSession: Record<string, string> = {
      "installed-owner": installedSession,
      "recovered-host": recoveredSession,
    };
    // Reach: the engine exported two different sessions and holds the second.
    expect(recoveredSession).not.toBe(installedSession);
    expect(await engine.exportSession()).toBe(installedSession);

    mockHostRoom();
    const poolInput = { type: "Set" as const, data: { pools: [{ code: "TST" }], sequence: ["TST"] } };
    const started = vi.spyOn(P2PDraftHost.prototype, "prepareInstallation");
    const realImport = DraftAdapter.prototype.importSession;
    let releaseImport!: () => void;
    const importReleased = new Promise<void>((resolveRelease) => {
      releaseImport = resolveRelease;
    });
    let reachImport!: () => void;
    const importReached = new Promise<void>((resolveReach) => {
      reachImport = resolveReach;
    });
    let imports: ReturnType<typeof vi.spyOn> | null = null;
    try {
      await idbClear(getDraftStore());
      await expect(useMultiplayerDraftStore.getState().hostDraft({
        poolInput,
        kind: "Premier",
        podSize: 2,
        hostDisplayName: "Host",
        tournamentFormat: "Swiss",
        podPolicy: "Casual",
        persistenceId: "installed-owner",
      })).resolves.toEqual({ status: "opened" });
      const installed = started.mock.contexts[0] as P2PDraftHost;
      const boundAdapter = Reflect.get(installed, "boundAdapter") as DraftAdapter;
      await boundAdapter.importSession(installedSession, 2);
      Reflect.set(installed, "draftStarted", true);
      const saveInstalled = () =>
        (Reflect.get(installed, "persistSessionStrict") as () => Promise<void>).call(installed);
      // Each save carries a distinct draft code, so a landed save is told from
      // the bytes an earlier save left.
      Reflect.set(installed, "draftCode", "before-window-code");
      await saveInstalled();
      // Reach: the installed host's own save path saves its own session.
      const beforeSaved = await loadDraftHostSession("installed-owner");
      expect(beforeSaved.type).toBe("admitted");
      if (beforeSaved.type !== "admitted") throw new Error("the installed host's record was not admitted");
      expect(beforeSaved.session.draftSessionJson).toBe(installedSession);
      expect(beforeSaved.session.draftCode).toBe("before-window-code");
      const baseGeneration = beforeSaved.session.generation;
      expect(baseGeneration).toBeGreaterThan(0);

      const recovered: PersistedDraftHostSession = {
        persistenceId: "recovered-host",
        roomCode: "BBBBB",
        kind: "Premier",
        podSize: 2,
        hostDisplayName: "Host",
        tournamentFormat: "Swiss",
        podPolicy: "Casual",
        seatTokens: { 0: "host" },
        seatNames: { 0: "Host" },
        kickedTokens: [],
        draftStarted: true,
        draftCode: "recovered-host",
        draftSessionJson: recoveredSession,
        poolInput,
      };
      await idbSet("phase-draft-host:recovered-host", recovered, getDraftStore());

      // Holds the recovering host after its real import has installed its session.
      imports = vi.spyOn(DraftAdapter.prototype, "importSession").mockImplementation(
        async function (this: DraftAdapter, json: string, difficulty: number) {
          const view = await realImport.call(this, json, difficulty);
          reachImport();
          await importReleased;
          return view;
        },
      );

      let current = true;
      const outcome = useMultiplayerDraftStore.getState().resumeHostedDraft({
        config: {
          poolInput,
          kind: recovered.kind,
          podSize: recovered.podSize,
          hostDisplayName: recovered.hostDisplayName,
          tournamentFormat: recovered.tournamentFormat,
          podPolicy: recovered.podPolicy,
          persistenceId: recovered.persistenceId,
          preferredRoomCode: recovered.roomCode,
          recovery: { session: recovered },
        },
        isCurrent: () => current,
        routeSignal: new AbortController().signal,
      });
      await importReached;
      // Reach: the recovering host's restore imported its exact saved session.
      expect(imports.mock.calls.map((call: unknown[]) => call[0])).toEqual([recoveredSession]);

      Reflect.set(installed, "draftCode", "during-window-code");
      const saving = saveInstalled();
      current = false;
      releaseImport();
      await outcome;
      // The in-window save is an observed outcome: it lands.
      await expect(saving).resolves.toBeUndefined();

      const afterSaved = await loadDraftHostSession("installed-owner");
      expect(afterSaved.type).toBe("admitted");
      if (afterSaved.type !== "admitted") throw new Error("the installed host's record was not admitted");
      expect(afterSaved.session.draftCode).toBe("during-window-code");
      expect(afterSaved.session.draftSessionJson).not.toBe(recoveredSession);
      expect(afterSaved.session.draftSessionJson).toBe(installedSession);
      // Two writes landed in the window: the recovery's capture of the installed
      // host persists its record once, and the in-window save is the second.
      expect(afterSaved.session.generation).toBe(baseGeneration! + 2);

      // The recovery was superseded and compensated: the installed host still
      // owns its record and writes again.
      expect(Reflect.get(installed, "lifecycle")).toBe("installed");
      Reflect.set(installed, "draftCode", "after-rollback-code");
      await expect(saveInstalled()).resolves.toBeUndefined();
      const finalSaved = await loadDraftHostSession("installed-owner");
      expect(finalSaved.type).toBe("admitted");
      if (finalSaved.type !== "admitted") throw new Error("the installed host's record was not admitted");
      expect(finalSaved.session.draftCode).toBe("after-rollback-code");
      expect(finalSaved.session.draftSessionJson).toBe(installedSession);
      expect(finalSaved.session.generation).toBe(baseGeneration! + 3);
      const { hostPersistenceId } = useMultiplayerDraftStore.getState();
      expect(hostPersistenceId).toBe("installed-owner");
      expect(JSON.parse(await new DraftAdapter().exportSession())).toEqual(JSON.parse(ownSession[hostPersistenceId!]!));
    } finally {
      releaseImport();
      await useMultiplayerDraftStore.getState().leave(true);
      await idbClear(getDraftStore());
      vi.restoreAllMocks();
    }
  }, 300_000);

  it.each([
    ["in Review", (session: Record<string, unknown>) => ({ ...session, status: "Review" })],
    [
      "with a FIFO flow",
      (session: Record<string, unknown>) => ({ ...session, config: { ...(session.config as Record<string, unknown>), flow: "FifoAsync" } }),
    ],
  ] as const)("refuses a recovering host before any import when the draft engine refuses its exported session %s", async (_label, edit) => {
    const engine = new DraftAdapter();
    await createLegacyCubePod(engine, "Installed pod", 403);
    const installedSession = await engine.exportSession();
    const refusedSession = JSON.stringify(edit(JSON.parse(installedSession) as Record<string, unknown>));
    // Reach: the edit changed the session the engine exported, and the engine holds the export.
    expect(refusedSession).not.toBe(installedSession);
    expect(await engine.exportSession()).toBe(installedSession);
    hostRoom.mockImplementation(async (_signal: AbortSignal | undefined, options: { preferredRoomCode?: string } = {}) => {
      const roomCode = options.preferredRoomCode ?? "ABCDE";
      return {
        roomCode,
        peerId: `host-${roomCode}`,
        peer: { destroy: vi.fn() } as never,
        onGuestConnected: vi.fn(() => vi.fn()),
        destroy: vi.fn(),
      };
    });
    const poolInput = { type: "Set" as const, data: { pools: [{ code: "TST" }], sequence: ["TST"] } };
    const check = vi.spyOn(DraftAdapter.prototype, "checkRestorableSession");
    const imports = vi.spyOn(DraftAdapter.prototype, "importSession");
    try {
      await expect(useMultiplayerDraftStore.getState().hostDraft({
        poolInput,
        kind: "Premier",
        podSize: 2,
        hostDisplayName: "Host",
        tournamentFormat: "Swiss",
        podPolicy: "Casual",
        persistenceId: "installed-owner",
      })).resolves.toEqual({ status: "opened" });
      const refused: PersistedDraftHostSession = {
        persistenceId: "refused-host",
        roomCode: "CCCCC",
        kind: "Premier",
        podSize: 2,
        hostDisplayName: "Host",
        tournamentFormat: "Swiss",
        podPolicy: "Casual",
        seatTokens: { 0: "host" },
        seatNames: { 0: "Host" },
        kickedTokens: [],
        draftStarted: true,
        draftCode: "refused-host",
        draftSessionJson: refusedSession,
        poolInput,
      };

      const outcome = await useMultiplayerDraftStore.getState().resumeHostedDraft({
        config: {
          poolInput,
          kind: refused.kind,
          podSize: refused.podSize,
          hostDisplayName: refused.hostDisplayName,
          tournamentFormat: refused.tournamentFormat,
          podPolicy: refused.podPolicy,
          persistenceId: refused.persistenceId,
          preferredRoomCode: refused.roomCode,
          recovery: { session: refused },
        },
        isCurrent: () => true,
        routeSignal: new AbortController().signal,
      });

      // Reach: the real draft engine was asked once, with the exact saved session, and refused it.
      expect(check.mock.calls).toEqual([[refusedSession]]);
      await expect(check.mock.results[0]?.value).resolves.toEqual({ type: "Incompatible" });
      expect(outcome).toBe("incompatible");
      expect(imports).not.toHaveBeenCalled();
      expect(useMultiplayerDraftStore.getState().hostPersistenceId).toBe("installed-owner");
      expect(JSON.parse(await new DraftAdapter().exportSession())).toEqual(JSON.parse(installedSession));
    } finally {
      await useMultiplayerDraftStore.getState().leave(true);
      await idbClear(getDraftStore());
      vi.restoreAllMocks();
    }
  }, 300_000);

  it("lets_a_started_drafts_llm_seat_answer_its_own_head", async () => {
    const started = await new DraftAdapter().initializeCube(
      cubeList, "LLM seat proof", settings(20), 0, 291, "LlmSeats", PROOF_NOW_MS,
    );
    expect(started.view.seats[1].fifo_progress?.completed_steps).toBe(0);
    const endpoint = JSON.stringify({ provider: "OpenAiCompatible", baseUrl: "https://provider.test/v1", model: "test" });
    const entries = await withDraftEngineOperation((lease) =>
      lease.localFifoBuildLlmRequests(started.owner, endpoint, {}));
    // Exactly one: the bot seat holds its head for its own drafter.
    expect(entries.map((entry) => [entry.kind, entry.seat])).toEqual([["request", 1]]);
    const [request] = entries;
    if (request?.kind !== "request") throw new Error("Seat 1's head was not requested");

    // The choice is a 0-based index into the seat's projected head.
    const body = JSON.stringify({
      choices: [{ message: { role: "assistant", content: "{\"choice\": 0, \"reason\": \"proof\"}" } }],
    });
    const resolved = await withDraftEngineOperation((lease) => lease.localFifoResolveLlmPick(started.owner, {
      promptId: request.promptId,
      reply: { fingerprint: request.fingerprint, provider: "OpenAiCompatible", status: 200, body },
    }, PROOF_NOW_MS));
    expect(resolved.llmOutcome.seat).toBe(1);
    expect(resolved.llmOutcome.used, resolved.llmOutcome.error).toBe(true);
    expect(resolved.view.seats[1].fifo_progress?.completed_steps).toBe(1);
  }, 300_000);

  it("drafts_an_untimed_two_seat_cube_through_explicit_time_actions_alone", async () => {
    const started = await new DraftAdapter().initializeCube(
      cubeList, "Explicit-time proof", settings(20), 0, 291, "EngineBots", PROOF_NOW_MS,
    );
    let selections = 0;
    let botSelections = 0;
    for (; selections < 40; selections += 1) {
      const legal = await withDraftEngineOperation((lease) =>
        lease.legalDraftAutoSelection(started.owner, 0, PROOF_NOW_MS));
      if (legal === null) break;
      const deltas = await withDraftEngineOperation((lease) =>
        lease.applyDraftActionAt(started.owner, legal, PROOF_NOW_MS));
      const seats = deltas.flatMap((d) => (d.type === "SelectionAccepted" ? [d.data.seat] : []));
      expect(seats[0]).toBe(0);
      botSelections += seats.filter((seat) => seat === 1).length;
    }
    // The bot's selections arrive in the same calls, so the draft ends without a second driver.
    expect(botSelections).toBeGreaterThan(0);
    const view = await withDraftEngineOperation((lease) => lease.localFifoView(started.owner));
    expect(view.status).toBe("Deckbuilding");
    expect(view.pool).toHaveLength(20);
    expect(selections).toBe(view.pool.length);
  }, 300_000);

  it("keeps_an_llm_seats_head_through_an_explicit_time_selection", async () => {
    const started = await new DraftAdapter().initializeCube(
      cubeList, "LLM explicit-time proof", settings(20), 0, 291, "LlmSeats", PROOF_NOW_MS,
    );
    const legal = await withDraftEngineOperation((lease) =>
      lease.legalDraftAutoSelection(started.owner, 0, PROOF_NOW_MS));
    expect(legal).not.toBeNull();
    const deltas = await withDraftEngineOperation((lease) =>
      lease.applyDraftActionAt(started.owner, legal!, PROOF_NOW_MS));
    expect(deltas.flatMap((d) => (d.type === "SelectionAccepted" ? [d.data.seat] : []))).toEqual([0]);
    const endpoint = JSON.stringify({ provider: "OpenAiCompatible", baseUrl: "https://provider.test/v1", model: "test" });
    const entries = await withDraftEngineOperation((lease) =>
      lease.localFifoBuildLlmRequests(started.owner, endpoint, {}));
    expect(entries.map((entry) => [entry.kind, entry.seat])).toEqual([["request", 1]]);
  }, 300_000);
  it.each([true, false])("draft_wasm_gyruda_reveal_purchase_or_decline_then_living_wish (reveal=%s)", async (reveal) => {
    const gyruda = "Gyruda, Doom of Depths";
    const wish = "Living Wish";
    const cards = fixtureCardRecords(["Forest", gyruda, wish]);
    expect(loadEngineCards(new TextEncoder().encode(JSON.stringify(Object.fromEntries(cards))))).toBe(3);
    try {
      const stamp = (collector_number: string, finish: NonNullable<CardPrinting["resolved_finish"]>) => ({
        set_code: "iko", collector_number, finish,
      });
      const foil = stamp("351", { foil: "standard" });
      const nonfoil = stamp("221", "nonfoil");
      const wishCount = 4;
      const main_deck = [...Array<string>(wishCount).fill(wish), ...Array<string>(40 - wishCount).fill("Forest")];
      const sideboard = [gyruda, gyruda];
      const registrations: AcceptedLimitedRegistrations = [{
        main_slots: main_deck.map((name) => name === wish
          ? { kind: "physical", name, printing: { set_code: "a25", collector_number: "179" } }
          : { kind: "virtual" }),
        sideboard: [{ name: gyruda, printing: nonfoil }, { name: gyruda, printing: foil }],
        companion_index: 1,
      }, null];
      const payload = {
        player: { main_deck, sideboard, companion: [gyruda] },
        opponent: { main_deck: Array<string>(40).fill("Forest") },
      };
      const config = { ...formatMetadata("Limited")!.default_config, allow_debug_actions: true };
      // Seed 3 gives the declining player two Living Wishes in the kept opener.
      const result = initialize_draft_match_game(
        payload, 3, config, { match_type: "Bo1" }, 2, 0,
        { session_min_deck_size: 40, accepted_registrations: registrations },
      );
      expect(result.error, result.reasons?.join("; ")).not.toBe(true);

      const stateOf = () => (JSON.parse(export_game_state_json()) as {
        state: GameState & { deck_pools: Array<{ printings: { rows: DeckPrinting[] } }> };
      }).state;
      const act = (actor: number, action: GameAction) => {
        const outcome = submit_action(actor, action);
        expect(outcome.status, JSON.stringify({ action, outcome })).toBe("applied");
        expect(outcome.result?.disposition ?? "Applied").toBe("Applied");
        return stateOf();
      };
      const addMana = (mana: ManaType[]) =>
        act(0, { type: "Debug", data: { type: "AddMana", data: { player_id: 0, mana } } });
      const assertStamp = (printing: CardPrinting | null | undefined, expected: typeof foil) => {
        expect(printing).toMatchObject({ ...expected, resolved_finish: expected.finish });
      };
      const ownedInHand = (name: string) => Object.values(stateOf().objects).filter((object) =>
        object.owner === 0 && object.zone === "Hand" && object.name === name);
      const assertMainPriority = (state: GameState) => {
        expect(state.phase).toBe("PreCombatMain");
        expect(state.active_player).toBe(0);
        expect(state.waiting_for).toEqual({ type: "Priority", data: { player: 0 } });
        expect(state.stack).toHaveLength(0);
      };

      // CR 103.2b: The actor is offered the dedicated Gyruda before mulligans.
      const initial = stateOf();
      const opening = initial.waiting_for;
      if (opening.type !== "CompanionReveal") throw new Error(`Expected companion reveal, got ${opening.type}`);
      expect(opening.data.player).toBe(0);
      const [candidate] = opening.data.eligible_companions;
      expect(opening.data.eligible_companions).toEqual([{ name: gyruda, source: { type: "Dedicated" } }]);
      const rows = initial.deck_pools[0].printings.rows;
      const wishes = Object.values(initial.objects).filter((object) => object.owner === 0 && object.name === wish);
      expect(wishes).toHaveLength(wishCount);
      for (const card of wishes) {
        expect(card.printing).toMatchObject({ set_code: "a25", collector_number: "179" });
      }
      let state = act(0, { type: "DeclareCompanion", data: {
        choice: reveal ? { type: "Reveal", data: candidate } : { type: "Decline" },
      } });
      for (const actor of [0, 1]) {
        const waiting = state.waiting_for;
        if (waiting.type !== "MulliganDecision") throw new Error(`Expected mulligan for ${actor}`);
        expect(waiting.data.pending.map((entry) => entry.player)).toContain(actor);
        state = act(actor, { type: "MulliganDecision", data: { choice: { type: "Keep" } } });
      }
      for (let step = 0; step < 12 && state.phase !== "PreCombatMain"; step++) {
        const waiting = state.waiting_for;
        if (waiting.type !== "Priority") throw new Error(`Unexpected pre-main prompt ${waiting.type}`);
        state = act(waiting.data.player, { type: "PassPriority" });
      }
      assertMainPriority(state);
      expect(ownedInHand(gyruda)).toHaveLength(0);
      expect(ownedInHand(wish).length).toBeGreaterThanOrEqual(reveal ? 1 : 2);

      if (reveal) {
        // CR 116.2g: Pay for the revealed copy through the companion special action.
        addMana(["Green", "Green", "Green"]);
        assertMainPriority(act(0, { type: "CompanionToHand" }));
        const purchased = ownedInHand(gyruda);
        expect(purchased).toHaveLength(1);
        assertStamp(purchased[0].printing, foil);
      }

      const wishForCopy = (available: number, expected: typeof foil) => {
        const before = new Set(ownedInHand(gyruda).map((object) => object.id));
        const spell = ownedInHand(wish)[0];
        expect(spell, "Living Wish must be in the kept hand").toBeDefined();
        addMana(["Green", "Green"]);
        // CR 601.2: Cast through the public action and pass both priority windows.
        let current = act(0, { type: "CastSpell", data: {
          object_id: spell.id, card_id: spell.card_id, targets: [], payment_mode: { type: "Auto" },
        } });
        expect(current.stack.map((entry) => entry.source_id)).toEqual([spell.id]);
        for (const actor of [0, 1]) {
          expect(current.waiting_for).toEqual({ type: "Priority", data: { player: actor } });
          current = act(actor, { type: "PassPriority" });
        }
        const waiting = current.waiting_for;
        if (waiting.type !== "OutsideGameChoice") throw new Error(`Expected Wish choice, got ${waiting.type}`);
        expect(waiting.data).toMatchObject({ player: 0, source_id: spell.id, destination: "Hand" });
        const offers = waiting.data.choices.filter((entry) => entry.name === gyruda);
        expect(offers).toHaveLength(1);
        const [offered] = offers;
        // CR 400.11a: These copies are outside the game in the sideboard.
        expect(offered.count).toBe(available);
        if (offered.source.type !== "Sideboard") throw new Error("Expected a sideboard Gyruda");
        current = act(0, { type: "ChooseOutsideGameCards", data: {
          selections: [{ type: "Sideboard", data: { sideboard_index: offered.source.data.sideboard_index } }],
        } });
        assertMainPriority(current);
        expect(current.objects[spell.id]?.zone).toBe("Exile");
        const received = ownedInHand(gyruda).filter((object) => !before.has(object.id));
        expect(received).toHaveLength(1);
        assertStamp(received[0].printing, expected);
      };

      wishForCopy(reveal ? 1 : 2, nonfoil);
      if (!reveal) wishForCopy(1, foil);
      expect(rows.find((row) => row.section === "companion" && row.name === gyruda)?.printing).toEqual(foil);
      expect(rows.find((row) => row.section === "sideboard" && row.name === gyruda)?.printing).toEqual(nonfoil);

      const beforeRefusal = export_game_state_json();
      const refusal = initialize_draft_match_game(
        { ...payload, ai_decks: [payload.opponent] }, 3, config, { match_type: "Bo1" }, 2, 0,
        { session_min_deck_size: 40, accepted_registrations: [...registrations, null] },
      );
      expect(refusal).toMatchObject({ error: true, reasons: ["Accepted registrations do not match the game seats"] });
      expect(export_game_state_json()).toBe(beforeRefusal);
    } finally {
      clear_game_state();
      loadEngineCards(new TextEncoder().encode(cardData()));
    }
  });

});
