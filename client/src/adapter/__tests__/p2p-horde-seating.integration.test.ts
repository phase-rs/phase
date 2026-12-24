import { readFile } from "node:fs/promises";
import { resolve } from "node:path";
import { afterEach, beforeAll, beforeEach, describe, expect, it, vi } from "vitest";
import initEngine, * as engine from "@wasm/engine";
import type * as EngineModule from "@wasm/engine";
import type * as WasmAdapterModule from "../wasm-adapter";
import type * as ConnectionModule from "../../network/connection";
import type * as PersistenceModule from "../../services/gamePersistence";
import type { DataConnection } from "peerjs";
import type { SeatMutation } from "../../multiplayer/seatTypes";
import { FakeDataConnection } from "../../network/__tests__/fakeDataConnection";
import { WIRE_PROTOCOL_VERSION } from "../../network/protocol";
import { runEngineQuery, type EngineQueryName } from "../engine-queries";
import { P2PHostAdapter } from "../p2p-adapter";
import type { ChallengeDeckMetadata, FormatConfig } from "../types";
import { AdapterError } from "../types";
import { FORMAT_DEFAULTS } from "../../stores/multiplayerStore";

const lifecycle = vi.hoisted(() => ({
  connect: null as null | ((connection: DataConnection) => void),
  initConfigs: [] as Array<{ format: string; archenemy_player?: number | null }>,
}));

/** Stops the start right after the engine is handed its config. */
const INSTALL_REACHED = "install reached";

// The seating query and the seat reducer are the real compiled Rust exports,
// reached through the same query table the worker and main-thread fallback
// run. Only the game install is replaced, to capture the config P2P Start
// hands the engine.
vi.mock("../wasm-adapter", async (original) => {
  const actual = await original<typeof WasmAdapterModule>();
  const real = await vi.importActual<typeof EngineModule>("@wasm/engine");
  const { runEngineQuery: run } = await vi.importActual<typeof import("../engine-queries")>("../engine-queries");
  return {
    ...actual,
    getHostAdapter: () => ({
      initialize: async () => {},
      projectSeatView: async (state: string) => real.project_seat_view(state),
      applySeatMutation: async (state: string, mutation: string) => real.apply_seat_mutation(state, mutation),
      evaluateDeckFormatGate: async () => ({ compatible: true, reasons: [] }),
      admitDeckPrintings: async (printings: unknown) => printings ?? [],
      query: async (name: EngineQueryName, ...args: unknown[]) => run(real, name, args as never),
      initializeMultiplayerHostGame: async (_decks: unknown, config: { format: string; archenemy_player?: number | null }) => {
        lifecycle.initConfigs.push(config);
        throw new Error(INSTALL_REACHED);
      },
      releaseHostSession: async () => {},
    }),
  };
});
vi.mock("../../network/connection", async (original) => ({
  ...await original<typeof ConnectionModule>(),
  hostRoom: async () => ({
    peer: { id: "horde-host", destroy: () => {} },
    destroy: () => {},
    roomCode: "HORDE1",
    onGuestConnected: (callback: (connection: DataConnection) => void) => {
      lifecycle.connect = callback;
      return () => { lifecycle.connect = null; };
    },
  }),
}));
vi.mock("../../services/gamePersistence", async (original) => ({
  ...await original<typeof PersistenceModule>(),
  saveP2PHostSession: async () => {},
}));

const deck = { main_deck: ["Forest"], sideboard: [], commander: [] };
const ai = { type: "Ai" as const, data: { difficulty: "Medium", deck: { type: "DeckList" as const, data: deck } } };
function fill(seatIndex: number): SeatMutation {
  return { type: "SetKind", data: { seatIndex, kind: ai, expectedKind: { type: "WaitingHuman" } } };
}

const hosts: P2PHostAdapter[] = [];
function makeHost(playerCount: number) {
  const host = new P2PHostAdapter(
    { player: deck, opponent: deck, ai_decks: [] },
    { id: "horde-host", destroy: () => {} } as never,
    (callback) => { lifecycle.connect = callback; return () => { lifecycle.connect = null; }; },
    playerCount,
    FORMAT_DEFAULTS.Horde,
  );
  hosts.push(host);
  return host;
}
const connections: FakeDataConnection[] = [];
async function join(host: P2PHostAdapter, name: string) {
  const connection = new FakeDataConnection();
  connections.push(connection);
  lifecycle.connect!(connection as unknown as DataConnection);
  await connection.simulateData({
    type: "guest_deck", displayName: name,
    deckData: { player: deck }, wireProtocolVersion: WIRE_PROTOCOL_VERSION,
  });
  await (host as unknown as { pregameOpQueue: Promise<void> }).pregameOpQueue;
}

function challengeConfig(deckName: string): FormatConfig {
  const entries = engine.getChallengeDeckRegistry() as ChallengeDeckMetadata[];
  const entry = entries.find((candidate) => candidate.deck === deckName);
  if (!entry) throw new Error(`no ${deckName} challenge deck`);
  return entry.resolved_config;
}
const seatingFor = (config: FormatConfig, isAi: boolean[]) =>
  runEngineQuery(engine, "hordeSeatingForFormat", [config, isAi]);

beforeAll(async () => {
  const bytes = await readFile(resolve(__dirname, "../../wasm/engine_wasm_bg.wasm"));
  await initEngine({ module_or_path: await WebAssembly.compile(bytes) });
}, 300_000);
beforeEach(() => {
  lifecycle.initConfigs.length = 0;
});
afterEach(async () => {
  for (const host of hosts.splice(0)) host.dispose();
  // Disposal closes each guest channel once its queued sends (the disconnect
  // farewell included) flush; their logs must land before the worker tears down.
  for (const connection of connections.splice(0)) {
    await vi.waitFor(() => expect(connection.open).toBe(false), { timeout: 10_000 });
    await connection.getSentMessages();
  }
});

describe("hordeSeatingForFormat through the real WASM export", () => {
  it("reports every seating field and anchors on the lowest of two eligible runs", () => {
    expect(seatingFor(FORMAT_DEFAULTS.Horde, [false, true, false, true])).toEqual({
      roster_size: 1,
      min_players: 2,
      reserved_seats: [1],
      anchor: 1,
      designated_seats: [1],
    });
  });

  it("anchors a two-deck Horde on the lower of two full runs", () => {
    expect(seatingFor(challengeConfig("LotrTwoTowersHorde"), [false, true, true, false, true, true])).toEqual({
      roster_size: 2,
      min_players: 3,
      reserved_seats: [1, 2],
      anchor: 1,
      designated_seats: [1, 2],
    });
  });

  it("reports no anchor when no run covers the roster", () => {
    expect(seatingFor(challengeConfig("LotrTwoTowersHorde"), [false, true, false, true])).toMatchObject({
      roster_size: 2,
      anchor: null,
      designated_seats: [],
    });
  });

  it("rejects a config the engine refuses instead of answering", () => {
    // The host form surfaces this rejection beside Host (useHordeSeating).
    expect(() => seatingFor({ ...FORMAT_DEFAULTS.Horde, starting_life: 1_000_001 }, [false, true])).toThrow(/engine caps a declared starting life/);
  });

  it("answers null outside Horde", () => {
    expect(seatingFor(FORMAT_DEFAULTS.Commander, [false, true])).toBeNull();
  });
});

describe("P2P Start seats the Horde where the engine says", () => {
  it("hands the engine the lowest eligible AI seat as the Horde anchor", async () => {
    // [host, guest, AI, AI]: seats 2 and 3 are both eligible single-deck runs.
    const host = makeHost(4);
    await host.initialize();
    await join(host, "Guest");
    await host.applySeatMutation(fill(2));
    await host.applySeatMutation(fill(3));
    expect(host.getPlayerSlots().map((slot) => slot.kind.type)).toEqual(["HostHuman", "JoinedHuman", "Ai", "Ai"]);

    await expect(host.initializeGame()).rejects.toThrow(INSTALL_REACHED);
    expect(lifecycle.initConfigs).toHaveLength(1);
    expect(lifecycle.initConfigs[0]).toMatchObject({ format: "Horde", archenemy_player: 2 });
  });

  it("refuses to start, before any install, when no AI seat can hold the Horde", async () => {
    const host = makeHost(2);
    await host.initialize();
    await join(host, "Guest");
    expect(host.getPlayerSlots().map((slot) => slot.kind.type)).toEqual(["HostHuman", "JoinedHuman"]);

    const start = host.initializeGame();
    await expect(start).rejects.toBeInstanceOf(AdapterError);
    // The Horde refusal itself, not an earlier open-seat or deck refusal.
    await expect(start).rejects.toMatchObject({
      code: "P2P_ERROR",
      message: expect.stringMatching(/Cannot start Horde game|p2pHordeNoAiRun/),
    });
    expect(lifecycle.initConfigs).toHaveLength(0);
  });
});
