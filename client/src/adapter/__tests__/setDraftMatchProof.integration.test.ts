import { readFile } from "node:fs/promises";
import { resolve } from "node:path";

import { beforeAll, describe, expect, it, vi } from "vitest";
import initDraft, { apply_draft_action, export_draft_session, start_quick_cube_draft } from "@wasm/draft";
import initEngine, { export_game_state_json, initialize_game, load_card_database } from "@wasm/engine";

import fixture from "../../test/fixtures/draftMatchProof.json";
import {
  DraftAdapter,
  draftViewPrompt,
  withDraftEngineOperation,
  type DraftPlayerView,
  type LocalDraftRuntime,
  type PoolInput,
  type SetPackSequence,
} from "../draft-adapter";
import { P2PDraftHost } from "../p2p-draft-host";
import type { DraftMatchLaunch } from "../../network/draftProtocol";
import { createDraftWorkspaceState } from "../../components/draft/workspace/workspacePlacement";
import { addVirtualBasic, projectWorkspaceSubmission } from "../../components/draft/workspace/workspaceProjection";
import { formatMetadata } from "../../data/formatRegistry";

function spyOnHost(host: object, method: string) {
  return vi.spyOn(host as Record<string, (...args: never[]) => unknown>, method);
}

const wasmDir = resolve(__dirname, "../../wasm");
/** The local runtime's explicit time for every call this file makes on it. */
const PROOF_NOW_MS = 1_700_000_000_000;

function cardData(): string {
  const cards = Object.fromEntries([...fixture.spells, ...fixture.basics].map((name) => [
    name.toLowerCase(),
    {
      name,
      mana_cost: { type: "NoCost" },
      card_type: {
        supertypes: fixture.basics.includes(name) ? ["Basic"] : [],
        core_types: [fixture.basics.includes(name) ? "Land" : "Creature"],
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
      keywords: [],
      bracket_signals: {
        game_changer: false, mass_land_denial: false, extra_turn: false, efficient_tutor: false,
      },
    },
  ]));
  return JSON.stringify({
    ...cards,
    forest: {
      ...cards.forest,
      card_type: { supertypes: ["Basic"], core_types: ["Land"], subtypes: ["Forest"] },
    },
    "walking corpse": {
      ...cards[fixture.spells[0].toLowerCase()],
      name: "Walking Corpse",
      mana_cost: { type: "Cost", shards: ["Black"], generic: 1 },
      card_type: { supertypes: [], core_types: ["Creature"], subtypes: ["Zombie"] },
      power: "2", toughness: "2",
    },
  });
}

function setSequence(): SetPackSequence {
  const code = fixture.set_code;
  return {
    pools: [{
      code,
      name: "Proof Set",
      release_date: null,
      pack_variants: [{
        contents: [{ slot: "common", count: 4, choices: [{ sheet: "common", weight: 1 }] }],
        weight: 1,
      }],
      pack_variants_total_weight: 1,
      sheets: {
        common: {
          cards: fixture.spells.map((name, index) => ({
            name, set_code: code, collector_number: String(index + 1), rarity: "common", weight: 1,
          })),
          total_weight: fixture.spells.length,
          foil: false,
          balance_colors: false,
        },
      },
      prints: [],
      basic_lands: [],
    }],
    sequence: [code],
  };
}

function setPool(): PoolInput {
  return { type: "Set", data: setSequence() };
}

function sorted(cards: string[]): string[] {
  return [...cards].sort();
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

describe("Set draft to real bot match", () => {
  beforeAll(async () => {
    const [draftBytes, engineBytes] = await Promise.all([
      readFile(resolve(wasmDir, "draft_wasm_bg.wasm")),
      readFile(resolve(wasmDir, "engine_wasm_bg.wasm")),
    ]);
    await initDraft({ module_or_path: await WebAssembly.compile(draftBytes) });
    await initEngine({ module_or_path: await WebAssembly.compile(engineBytes) });
    load_card_database(new TextEncoder().encode(cardData()));
  }, 300_000);

  it("starts an emitted Premier Bot launch while draft CARD_DB is absent", async () => {
    // This reaches the loaded-database guard before any draft session is installed.
    expect(() => start_quick_cube_draft(
      "1 Forest", "absence probe", "", 0, 1, JSON.stringify("EngineBots"), BigInt(PROOF_NOW_MS),
    )).toThrow("Card database must be loaded before cube draft");

    const fetchSpy = vi.spyOn(globalThis, "fetch");
    const draftLoadSpy = vi.spyOn(DraftAdapter.prototype, "loadCardDatabase");
    const botDeckSpy = vi.spyOn(DraftAdapter.prototype, "getBotDeck");
    try {
      const source = setPool();
      const adapter = new DraftAdapter();
      const seats = [
        { type: "Human" as const, player_id: 0, display_name: "Host" },
        { type: "Bot" as const, name: "Bot 1" },
      ];
      let view = await adapter.createMultiplayerDraft(
        source, seats, "Premier", 117, "set-proof", "Swiss", "Competitive", 0,
      );
      expect(view.status).toBe("Drafting");
      for (let step = 0; step < 60 && view.status === "Drafting"; step += 1) {
        for (let seat = 0; seat < seats.length; seat += 1) {
          const seatView = await adapter.getViewForSeat(seat);
          if (seatView.current_pack?.length && seatView.seats[seat].pick_status === "Pending") {
            await adapter.submitPickForSeat(seat, [seatView.current_pack[0].instance_id]);
          }
        }
        view = await adapter.getViewForSeat(0);
      }
      expect(view.status).toBe("Deckbuilding");
      expect(view.pool.length).toBeGreaterThan(0);
      const humanDeck = [
        ...view.pool.map((card) => card.name),
        ...Array<string>(40 - view.pool.length).fill("Forest"),
      ];
      expect(humanDeck).toHaveLength(40);

      const deckbuildingSession = export_draft_session();
      const artRow = {
        section: "main_deck", name: view.pool[0].name, count: 1,
        printing: { set_code: view.pool[0].set_code, collector_number: view.pool[0].collector_number },
      };
      apply_draft_action(JSON.stringify({
        type: "SubmitDeck",
        data: {
          seat: 0, main_deck: humanDeck, commanders: [],
          printings: [{ ...artRow, printing: { ...artRow.printing, finish: "etched" } }],
        },
      }));
      const submitted = JSON.parse(export_draft_session()).submitted_decks["0"];
      expect(submitted.main_deck).toEqual(humanDeck);
      expect(submitted.printings).toEqual([artRow]);
      // Restore the draft before the host path submits the same deck.
      await adapter.importSession(deckbuildingSession, 0);

      const host = new P2PDraftHost(
        { id: "host" } as never, () => () => {}, source, "Premier", 2, "Host", "Swiss", "Competitive",
      );
      const privateHost = host as unknown as {
        adapter: DraftAdapter;
        draftStarted: boolean;
        paused: boolean;
        persistSessionStrict: () => Promise<void>;
        matchLaunches: Map<string, Map<number, DraftMatchLaunch>>;
      };
      privateHost.adapter = adapter;
      privateHost.draftStarted = true;
      privateHost.paused = false;
      privateHost.persistSessionStrict = async () => {};
      const launches: DraftMatchLaunch[] = [];
      host.onEvent((event) => {
        if (event.type === "matchStart") launches.push(event.launch);
      });

      await host.submitHostDeck(humanDeck, []);
      const pairedView: DraftPlayerView = await adapter.getViewForSeat(0);
      expect(pairedView.status).toBe("MatchInProgress");
      const pairing = pairedView.pairings.find((candidate) =>
        candidate.seat_a === 0 || candidate.seat_b === 0);
      expect(pairing).toBeDefined();
      const botSeat = pairing!.seat_a === 0 ? pairing!.seat_b : pairing!.seat_a;
      const botView = await adapter.getViewForSeat(botSeat);
      expect(botView.pool.length).toBeGreaterThan(0);
      expect(botDeckSpy).toHaveBeenCalledExactlyOnceWith(botSeat);
      const suggested = await adapter.getBotDeck(botSeat);
      const proposed = [
        ...suggested.main_deck,
        ...Object.entries(suggested.lands).flatMap(([name, count]) => Array<string>(count).fill(name)),
      ];
      expect(proposed).toHaveLength(40);
      await expect(adapter.getBotDeck(99)).rejects.toThrow("bot_seat is out of range");
      expect(launches).toHaveLength(1);
      const launch = launches[0];
      expect(launch.type).toBe("Bot");
      if (launch.type !== "Bot") throw new Error("Expected Bot launch");
      expect(launch.matchId).toBe(pairing!.match_id);
      expect(launch.localSeat).toBe(0);
      expect(launch.botSeat).toBe(botSeat);
      expect(sorted(launch.deckPayload.opponent.main_deck)).toEqual(sorted(proposed));
      expect(launch.deckPayload.player.main_deck).toEqual(humanDeck);
      expect(privateHost.matchLaunches.get(pairing!.match_id)?.get(0)).toEqual(launch);
      expect(draftLoadSpy).not.toHaveBeenCalled();
      expect(fetchSpy).not.toHaveBeenCalled();

      const result = initialize_game(
        launch.deckPayload, 117, formatMetadata("Limited")!.default_config,
        launch.matchConfig, 2, 0,
      ) as { error?: boolean; reasons?: string[] };
      expect(result.error, result.reasons?.join("; ")).not.toBe(true);
      const decks = installedDecks();
      expect(decks).toHaveLength(2);
      expect(sorted(decks[0])).toEqual(sorted(humanDeck));
      expect(sorted(decks[1])).toEqual(sorted(launch.deckPayload.opponent.main_deck));
      console.info(`Set proof: CARD_DB absent; pairing ${pairing!.match_id}, bot seat ${botSeat}, bot deck ${proposed.length}, game decks ${decks.map((deck) => deck.length).join("/")}`);
    } finally {
      fetchSpy.mockRestore();
      draftLoadSpy.mockRestore();
      botDeckSpy.mockRestore();
    }
  }, 300_000);

  it("starts_a_public_quick_set_draft_on_the_local_fifo_runtime", async () => {
    // No draft card database is loaded in this file: the set start needs none.
    const started = await new DraftAdapter().initialize(setSequence(), 0, 117, "EngineBots", PROOF_NOW_MS);
    expect(typeof started.owner).toBe("number");
    expect(started.view.status).toBe("Drafting");
    expect(started.view.flow).toBe("FifoAsync");

    let view = started.view;
    for (let step = 0; step < 15 && view.status === "Drafting"; step += 1) {
      const prompt = draftViewPrompt(view);
      const card = view.current_pack?.[0];
      if (!prompt || !card) throw new Error(`Set draft stalled at selection ${step}: ${view.status}`);
      view = await withDraftEngineOperation((lease) => lease.localFifoSelect(started.owner, {
        prompt_id: prompt,
        picked_card_instance_ids: [card.instance_id],
        burned_card_instance_ids: [],
        effect_card_instance_ids: [],
      }, PROOF_NOW_MS));
    }
    // Three 4-card boosters, one card a step.
    expect(view.status).toBe("Deckbuilding");
    expect(view.pool).toHaveLength(12);
  }, 300_000);

  it.each([
    { foil: true, sealed: false, proveBot: false },
    { foil: false, sealed: true, proveBot: false },
    { foil: true, sealed: false, proveBot: true },
    { foil: false, sealed: false, proveBot: true },
  ])(
    "binds ISD 126 through workspace submission and bot selection (foil=$foil, sealed=$sealed, bot=$proveBot)",
    async ({ foil, sealed, proveBot }) => {
      const code = "ISD";
      const corpse = {
        name: "Walking Corpse", set_code: code, collector_number: "126", rarity: "common",
        weight: 1, colors: ["B"], cmc: 2, type_line: "Creature — Zombie",
      };
      const forest = {
        name: "Forest", set_code: "OTJ", collector_number: "276", rarity: "common",
        weight: 1, colors: [], cmc: 0, type_line: "Basic Land — Forest",
      };
      const sheets = {
        ordinary: { cards: [corpse], total_weight: 1, foil: false, balance_colors: false },
        foil: { cards: [{ ...corpse, foil_finish: { foil: "standard" } }], total_weight: 1, foil: true, balance_colors: false },
        land: { cards: [{ ...forest, foil_finish: { foil: "standard" } }], total_weight: 1, foil: true, balance_colors: false },
      };
      const sequence: SetPackSequence = {
        sequence: [code],
        pools: [{
          code, name: "Innistrad", release_date: null, prints: [], basic_lands: [],
          sheets, pack_variants_total_weight: 1,
          pack_variants: [{
            weight: 1, contents: Object.keys(sheets)
              .filter((sheet) => !proveBot || sheet === "land" || sheet === (foil ? "foil" : "ordinary"))
              .map((sheet) => ({
                slot: sheet, count: 1, choices: [{ sheet, weight: 1 }],
              })),
          }],
        }],
      };
      const adapter = new DraftAdapter();
      const started = sealed ? null : await adapter.initialize(sequence, 0, 117, "EngineBots", PROOF_NOW_MS);
      const runtime: LocalDraftRuntime = started ? { kind: "local-fifo", owner: started.owner } : { kind: "legacy" };
      let view = started?.view ?? await adapter.initializeSealed(sequence, 0, 117);
      const twin = (started ? view.current_pack! : view.pool).find((card) =>
        card.name === corpse.name && (card.printing?.finish !== undefined) === foil);
      expect(twin?.printing).toMatchObject({ set_code: code, collector_number: "126" });
      if (started) {
        for (let step = 0; step < 20 && view.status === "Drafting"; step++) {
          const selected = step === 0 ? twin : view.current_pack?.find((card) => card.name === "Forest") ?? view.current_pack?.[0];
          if (!selected) throw new Error("Missing pending draft card");
          view = await withDraftEngineOperation((lease) => lease.localFifoSelect(started.owner, {
            prompt_id: draftViewPrompt(view)!,
            picked_card_instance_ids: [selected.instance_id],
            burned_card_instance_ids: [],
            effect_card_instance_ids: [],
          }, PROOF_NOW_MS));
        }
      }
      expect(view.status).toBe("Deckbuilding");
      const openedForest = view.pool.find((card) => card.name === "Forest");
      expect(openedForest?.printing?.finish).toEqual({ foil: "standard" });

      let workspace = createDraftWorkspaceState();
      for (const id of [twin!.instance_id, openedForest!.instance_id]) {
        workspace.placements[id] = { zone: "deck", row: 0, column: 0, order: 0 };
      }
      for (let copy = 0; copy < 38; copy++) {
        workspace = addVirtualBasic(workspace, view.pool, { instanceId: `workspace-basic:${copy}`, name: "Forest" });
      }
      const { mainDeck, mainCopySelection } = projectWorkspaceSubmission(workspace, view.pool);
      const accepted = await withDraftEngineOperation((lease) =>
        lease.quickSession(runtime).submitDeck(mainDeck, [], PROOF_NOW_MS, null, mainCopySelection));
      const submittedStatus = sealed ? "Pairing" : "Complete";
      expect(accepted.status).toBe(submittedStatus);
      expect(accepted.deck_submission_open).toBe(false);
      expect(accepted.submitted_main_deck).toEqual(mainDeck);
      const rows = accepted.submitted_main_printings!;
      expect(rows).toHaveLength(2);
      expect(rows.find((row) => row.name === corpse.name)?.printing).toEqual({
        set_code: code, collector_number: "126", ...(foil ? { finish: { foil: "standard" } } : {}),
      });
      await expect(withDraftEngineOperation((lease) =>
        lease.quickSession(runtime).submitDeck(mainDeck, [], PROOF_NOW_MS, null, mainCopySelection)))
        .rejects.toThrow(`invalid transition from ${submittedStatus}: SubmitDeck`);
      expect(await withDraftEngineOperation((lease) => started ? lease.localFifoView(started.owner) : lease.getView()))
        .toMatchObject({ status: submittedStatus, submitted_main_printings: rows });

      let opponent = { main_deck: Array<string>(40).fill("Forest"), sideboard: [], commander: [] };
      const bot = proveBot
        ? await withDraftEngineOperation((lease) => lease.quickSession(runtime).botDeck(1))
        : undefined;
      if (bot) {
        expect(view.seats[1]).toMatchObject({ seat_index: 1, is_bot: true });
        expect(bot.main_deck.length).toBeGreaterThan(0);
        expect(bot.main_printings).toEqual([{
          section: "main_deck", name: corpse.name, count: bot.main_deck.length,
          printing: { set_code: code, collector_number: "126", ...(foil ? { finish: { foil: "standard" } } : {}) },
        }]);
        opponent = {
          ...opponent,
          main_deck: [...bot.main_deck, ...Object.entries(bot.lands).flatMap(([name, count]) =>
            Array<string>(count).fill(name))],
        };
        expect(opponent.main_deck).toHaveLength(40);
      }

      const fallback = { section: "main_deck", name: "Forest", count: 39,
        printing: { set_code: "isd", collector_number: "262" } };
      const game = initialize_game({
        player: { main_deck: mainDeck, sideboard: [], commander: [], printings: [...rows, fallback] },
        opponent: { ...opponent, printings: bot?.main_printings },
        ai_decks: [],
      }, 117, formatMetadata("Limited")!.default_config, { match_type: "Bo1" }, 2, 0) as { error?: boolean };
      expect(game.error).not.toBe(true);
      expect(installedDecks()[0]).toHaveLength(40);
      const { state } = JSON.parse(export_game_state_json()) as {
        state: { objects: Record<string, {
          owner: number;
          name: string;
          printing?: { set_code: string; collector_number: string; finish?: unknown };
        }> };
      };
      if (bot) {
        expect(installedDecks()[1]).toHaveLength(40);
        const botCopies = Object.values(state.objects).filter(({ owner, name }) => owner === 1 && name === corpse.name);
        expect(botCopies).toHaveLength(bot.main_deck.length);
        for (const copy of botCopies) {
          expect(copy.printing).toMatchObject({ set_code: code, collector_number: "126" });
          expect(copy.printing?.finish).toEqual(foil ? { foil: "standard" } : undefined);
        }
      }
      const objects = Object.values(state.objects).filter(({ owner }) => owner === 0);
      const object = objects.find(({ name }) => name === corpse.name);
      expect(object?.printing).toMatchObject({ set_code: code, collector_number: "126" });
      expect(object?.printing?.finish).toEqual(foil ? { foil: "standard" } : undefined);
      const forests = objects.filter(({ name }) => name === "Forest");
      expect(forests).toHaveLength(39);
      expect(forests.filter(({ printing }) =>
        printing?.set_code === "isd" && printing.collector_number === "262" && printing.finish === undefined,
      )).toHaveLength(38);
      expect(forests.filter(({ printing }) => printing?.finish !== undefined)).toEqual([
        expect.objectContaining({ printing: expect.objectContaining({
          set_code: "OTJ", collector_number: "276", finish: { foil: "standard" },
        }) }),
      ]);
    }, 300_000);

  it("heals a failed save of a nonterminal pass and arms the next pick step once", async () => {
    vi.useFakeTimers({ toFake: ["setTimeout", "clearTimeout", "setInterval", "clearInterval", "Date"] });
    try {
      const adapter = new DraftAdapter();
      const source = setPool();
      await adapter.createMultiplayerDraft(source, [
        { type: "Human", player_id: 0, display_name: "Host" },
        { type: "Human", player_id: 1, display_name: "Guest" },
      ], "Premier", 117, "set-proof", "Swiss", "Competitive", 0);
      const host = new P2PDraftHost(
        { id: "host" } as never, () => () => {}, source, "Premier", 2, "Host", "Swiss", "Competitive",
        60_000, "real-pass-pod", "ABCDE",
      );
      const priv = host as unknown as {
        adapter: DraftAdapter; draftStarted: boolean; activePodSize: number;
        guestSessions: Map<number, unknown>; picksThisRound: Set<number>;
        startPickTimer: (pickNumber?: number, durationOverride?: number) => void;
        timerRemainingMs: number;
        mutationQueue: Promise<void>;
      };
      priv.adapter = adapter;
      // Installing a host loads the engine's pick clock setting; without it no
      // pick timer starts.
      await host.prepareProcedure();
      priv.draftStarted = true;
      priv.activePodSize = 2;
      priv.guestSessions.set(1, { send: vi.fn(async () => {}), close: vi.fn() });
      const events: string[] = [];
      const ticks: number[] = [];
      host.onEvent((event) => {
        events.push(event.type);
        if (event.type === "timerTick") ticks.push(event.remainingMs);
      });
      const save = spyOnHost(host, "saveOwnedSnapshot");
      save.mockRejectedValueOnce(new Error("idb busy") as never).mockResolvedValue(undefined as never);
      const hostReads = vi.spyOn(adapter, "allPicksSubmitted");
      const before = await adapter.getViewForSeat(0);
      // Read the host's schedule for the next pick before replacing it with the short expiry clock.
      priv.startPickTimer(before.pick_number + 1);
      const nextPickDurationMs = priv.timerRemainingMs;
      const startPickTimer = spyOnHost(host, "startPickTimer");
      priv.startPickTimer(0, 1_000);
      startPickTimer.mockClear();

      await vi.advanceTimersByTimeAsync(8_000);
      await priv.mutationQueue;

      const after = await adapter.getViewForSeat(0);
      expect(save.mock.calls.length).toBeGreaterThanOrEqual(2);
      expect(after.pick_number).toBe(before.pick_number + 1);
      expect(after.status).toBe("Drafting");
      // The engine's own completion read stays false for a nonterminal pass, and the host never asks it.
      expect(await adapter.allPicksSubmitted()).toBe(false);
      expect(hostReads.mock.calls.length - 1).toBe(0);
      expect([...priv.picksThisRound]).toEqual([]);
      // The short clock expires at zero. Recovery may already have run several new ticks.
      const tickCount = ticks.length;
      await vi.advanceTimersByTimeAsync(1_000);
      expect(ticks).toHaveLength(tickCount + 1);
      expect(ticks[tickCount]).toBeGreaterThan(0);
      expect(ticks.find((ms) => ms > 0)).toBe(nextPickDurationMs - 1_000);
      expect(startPickTimer).toHaveBeenCalledTimes(1);
      expect(events).not.toContain("roundComplete");
      await host.dispose();
    } finally {
      vi.useRealTimers();
    }
  }, 300_000);
});
