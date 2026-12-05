import { readFile } from "node:fs/promises";
import { resolve } from "node:path";
import { afterEach, beforeAll, expect, it, vi } from "vitest";
import init, * as engine from "@wasm/engine";
import { FakeDataConnection } from "../../network/__tests__/fakeDataConnection";
import { WIRE_PROTOCOL_VERSION, type P2PMessage } from "../../network/protocol";
import type { TransportConnection, TransportPeer } from "../../network/transport";
import { p2pFinalStateCommitment } from "../../services/p2pTerminalResult";
import { libraryBack, objectBack, resolveBack, sleeveAsset, type SleeveRef } from "../../services/sleeves";
import { FORMAT_DEFAULTS } from "../../stores/multiplayerStore";
import { P2PGuestAdapter, P2PHostAdapter } from "../p2p-adapter";
import type { GameAction, GameEvent, GameState } from "../types";
import { WasmAdapter } from "../wasm-adapter";

const forestOracle = "b34bb2dc-c1af-4d77-b0b3-a0fb342a5fc6";
const forest = {
  name: "Forest", scryfall_oracle_id: forestOracle, mana_cost: { type: "NoCost" },
  card_type: { supertypes: ["Basic"], core_types: ["Land"], subtypes: ["Forest"] },
  keywords: [], abilities: [], triggers: [], static_abilities: [], replacements: [],
};
const control = {
  ...forest, name: "Control", scryfall_oracle_id: "uncovered-control",
  card_type: { supertypes: [], core_types: ["Land"], subtypes: [] },
};
const deck = { main_deck: ["Forest", "Forest", "Forest", "Control"], sideboard: [], commander: [],
  printings: [{ section: "main_deck", name: "Forest", count: 1, printing: { set_code: "m21", collector_number: "272" } }],
};
const opponent = { main_deck: Array<string>(12).fill("Control"), sideboard: [], commander: [] };
const stamp = { set_code: "m21", collector_number: "272", automatic_art_catalog_version: 1 };

class LinkedConnection extends FakeDataConnection {
  readonly peer = "phase-art-test";
  other?: LinkedConnection;

  override send(bytes: unknown) {
    super.send(bytes);
    void this.other?.simulateData(bytes);
  }

  protected override onDecodedSend(_message: P2PMessage) {
    // The other production PeerSession answers keep-alive frames.
  }
}

function connectPair(accept: (connection: TransportConnection) => void) {
  const host = new LinkedConnection();
  const guest = new LinkedConnection();
  host.other = guest;
  guest.other = host;
  accept(host as unknown as TransportConnection);
  return { host, guest: guest as unknown as TransportConnection };
}

let cardDatabaseJson: string;

beforeAll(async () => {
  const fixture = await readFile(resolve(__dirname, "../../../../crates/engine/tests/fixtures/integration_cards/i.jsonl"), "utf8");
  const island = fixture.trimEnd().split("\n").map((line) => JSON.parse(line)).find((entry) => entry.key === "island")?.card;
  expect(island?.oracle_text).toBe("({T}: Add {U}.)");
  cardDatabaseJson = JSON.stringify({ forest, control, island });
  const bytes = await readFile(resolve(__dirname, "../../wasm/engine_wasm_bg.wasm"));
  const module = await WebAssembly.compile(bytes);
  expect((await init({ module_or_path: module })).memory).toBeInstanceOf(WebAssembly.Memory);
}, 60_000);

afterEach(() => {
  vi.restoreAllMocks();
  vi.unstubAllGlobals();
  engine.clear_game_state();
});

it("delivers assigned art through fresh setup, live updates and reconnect", async () => {
  vi.stubGlobal("Worker", class {
    constructor() { throw new Error("force the production main-thread fallback"); }
  });
  const fetcher = vi.fn(async (input: RequestInfo | URL) =>
    String(input) === "/card-data.json"
      ? new Response(cardDatabaseJson)
      : new Response(null, { status: 404 }),
  );
  vi.stubGlobal("fetch", fetcher);
  const initHost = vi.spyOn(WasmAdapter.prototype, "initializeMultiplayerHostGame");
  const transition = vi.spyOn(WasmAdapter.prototype, "getViewerTransitionSnapshot");
  const snapshot = vi.spyOn(WasmAdapter.prototype, "getViewerSnapshot");
  const peer = { id: "phase-art-host", destroyed: false, disconnected: false,
    on() { return this; }, off() { return this; }, destroy() {},
  } as unknown as TransportPeer;
  let accept!: (connection: TransportConnection) => void;
  const host = new P2PHostAdapter({ player: deck, opponent }, peer, (handler) => {
    accept = handler;
    return () => {};
  }, 2, FORMAT_DEFAULTS.Freeform);
  const projection = vi.spyOn(host as unknown as {
    projectTransitionForViewer(viewer: number, events: GameEvent[], generation: number): Promise<{ fresh: boolean }>;
  }, "projectTransitionForViewer");
  let guest: P2PGuestAdapter | undefined;
  let reconnect: P2PGuestAdapter | undefined;
  try {
    const joined = vi.fn();
    host.onEvent((event) => {
      if (event.type === "roomFull") joined();
    });
    await host.initialize();
    const initial = connectPair(accept);
    guest = new P2PGuestAdapter({ player: opponent }, peer, peer.id, initial.guest);
    await guest.initialize();
    await vi.waitFor(() => expect(joined).toHaveBeenCalled());
    const random = vi.spyOn(Math, "random").mockReturnValue(4910 / Number.MAX_SAFE_INTEGER);
    try {
      await host.initializeGame();
    } finally {
      random.mockRestore();
    }
    await guest.initializeGame();
    expect(initHost).toHaveBeenCalledOnce();
    const setupResult = await initHost.mock.results[0].value;
    expect(setupResult.events.length).toBeGreaterThan(0);
    expect(transition).toHaveBeenCalledWith(1, setupResult.events);
    expect(projection).toHaveBeenCalledWith(1, setupResult.events, expect.any(Number));
    expect((await projection.mock.results[0].value).fresh).toBe(true);
    const setup = (await initial.host.getSentMessages() as P2PMessage[])
      .find((frame) => frame.type === "game_setup");
    expect(setup?.wireProtocolVersion).toBe(WIRE_PROTOCOL_VERSION);
    expect(setup?.assignedPlayerId).toBe(1);
    expect(setup?.state.players).toHaveLength(2);
    expect((await guest.getState()).waiting_for.type).toBe("ChooseStartingPlayer");
    expect(fetcher).toHaveBeenCalledWith("/card-data.json");

    const submit = (seat: number, action: GameAction) =>
      seat === 0 ? host.submitAction(action, 0) : guest!.submitAction(action, 1);
    const waiting = (await host.getState()).waiting_for;
    if (waiting.type !== "ChooseStartingPlayer") throw new Error("expected a starting-player choice");
    await submit(waiting.data.player, { type: "ChooseStartingPlayer", data: { player: 0 } });

    const wasm = initHost.mock.contexts[0] as WasmAdapter;
    const owner = await wasm.getViewerSnapshot(0);
    expect(owner.actions.some((action) => action.type === "MulliganDecision")).toBe(true);
    expect(owner.state.players[0].hand).toContain(1);
    const card = owner.state.objects[1];
    expect(card.name).toBe("Forest");
    expect(card.card_id).toBe(1);
    expect(card.printing).toEqual(stamp);
    expect(card).toHaveProperty("base_printing", stamp);
    await vi.waitFor(async () => {
      const hidden = (await guest!.getState()).objects[1];
      expect(hidden).toBeDefined();
      expect(hidden.name).toBe("Hidden Card");
      expect(hidden.printing).toBeUndefined();
      expect(hidden).not.toHaveProperty("base_printing");
    });

    for (const seat of [0, 1]) {
      await submit(seat, { type: "MulliganDecision", data: { choice: { type: "Keep" } } });
    }
    let play: GameAction | undefined;
    for (let i = 0; i < 8; i++) {
      const legal = await host.getLegalActions();
      play = legal.actions.find((action) => action.type === "PlayLand" && action.data.object_id === 1);
      if (play) break;
      const priority = (await host.getState()).waiting_for;
      if (priority.type !== "Priority") throw new Error("expected priority on the way to main phase");
      await submit(priority.data.player, { type: "PassPriority" });
    }
    if (!play) throw new Error("missing legal PlayLand for the stamped Forest");
    transition.mockClear();
    projection.mockClear();
    const live = await host.submitAction(play, 0);
    expect(live.events.length).toBeGreaterThan(0);
    expect(transition).toHaveBeenCalledWith(1, live.events);
    expect(projection).toHaveBeenCalledWith(1, live.events, expect.any(Number));
    expect((await projection.mock.results[0].value).fresh).toBe(true);
    function assertPublic(state: GameState) {
      const object = state.objects[1];
      expect(object).toMatchObject({
        card_id: card.card_id, name: "Forest", zone: "Battlefield",
        printing: stamp, base_printing: stamp,
      });
    }
    const update = (await initial.host.getSentMessages() as P2PMessage[])
      .find((frame) => frame.type === "state_update" && frame.state.objects[1]?.zone === "Battlefield");
    if (update?.type !== "state_update") throw new Error("missing public state update");
    assertPublic(update.state);
    await vi.waitFor(async () => assertPublic(await guest!.getState()));

    guest.dispose();
    initial.host.simulateClose();
    snapshot.mockClear();
    const resumed = connectPair(accept);
    if (!setup?.playerToken) throw new Error("game setup did not admit a reconnect token");
    reconnect = new P2PGuestAdapter({ player: opponent }, peer, peer.id, resumed.guest, setup.playerToken);
    await reconnect.initialize();
    await reconnect.initializeGame();
    expect(snapshot).toHaveBeenCalledWith(1);
    const ack = (await resumed.host.getSentMessages() as P2PMessage[]).find((frame) => frame.type === "reconnect_ack");
    if (ack?.type !== "reconnect_ack") throw new Error("missing reconnect acknowledgement");
    expect(ack.wireProtocolVersion).toBe(WIRE_PROTOCOL_VERSION);
    assertPublic(ack.state);
    const received = await reconnect.getState();
    assertPublic(received);
    const mutated = structuredClone(received);
    delete mutated.objects[1].printing!.automatic_art_catalog_version;
    expect(await p2pFinalStateCommitment(mutated)).not.toBe(await p2pFinalStateCommitment(received));
  } finally {
    reconnect?.dispose();
    guest?.dispose();
    host.dispose();
  }
}, 30_000);

const guestPrintingCases = ([
  { shape: "positional outer and inner", positionalRow: true, positionalPrinting: true },
  { shape: "positional outer and named inner", positionalRow: true, positionalPrinting: false },
  { shape: "named outer and positional inner", positionalRow: false, positionalPrinting: true },
  { shape: "named outer and inner", positionalRow: false, positionalPrinting: false },
] as const).flatMap((encoding) => [
  { set_code: "fic", collector_number: "479", submitted: "chocobo_track", expected: "chocobo_track" },
  { set_code: "fin", collector_number: "573", submitted: "surge", expected: "surge" },
  { set_code: "m21", collector_number: "265", submitted: "future-treatment", expected: "standard" },
].flatMap((printing) => [
  { ...encoding, ...printing, admission: "fresh join", rejectFirst: false },
  { ...encoding, ...printing, admission: "replacement after refusal", rejectFirst: true },
]));

it.each(guestPrintingCases)("admits $submitted in $shape guest printings on $admission", async ({
  positionalRow, positionalPrinting, rejectFirst, set_code, collector_number, submitted, expected,
}) => {
  vi.stubGlobal("Worker", class {
    constructor() { throw new Error("force the production main-thread fallback"); }
  });
  vi.stubGlobal("fetch", vi.fn(async (input: RequestInfo | URL) =>
    String(input) === "/card-data.json"
      ? new Response(cardDatabaseJson)
      : new Response(null, { status: 404 }),
  ));
  const initHost = vi.spyOn(WasmAdapter.prototype, "initializeMultiplayerHostGame");
  const peer = { id: "phase-finish-host", destroyed: false, disconnected: false,
    on() { return this; }, off() { return this; }, destroy() {},
  } as unknown as TransportPeer;
  let accept!: (connection: TransportConnection) => void;
  const islandDeck = { main_deck: Array<string>(7).fill("Island"), sideboard: [], commander: [] };
  const host = new P2PHostAdapter({ player: islandDeck, opponent: islandDeck }, peer, (handler) => {
    accept = handler;
    return () => {};
  }, 2, FORMAT_DEFAULTS.Freeform);
  const joined = vi.fn();
  host.onEvent((event) => { if (event.type === "roomFull") joined(); });
  let refusedGuest: P2PGuestAdapter | undefined;
  let validGuest: P2PGuestAdapter | undefined;
  const guestDeck = (finish: unknown) => {
    const pair = [set_code, collector_number, finish];
    const named = { set_code, collector_number, finish };
    const printing = positionalPrinting ? pair : named;
    const row = positionalRow
      ? ["main_deck", "Island", 7, printing]
      : { section: "main_deck", name: "Island", count: 7, printing };
    return { player: { ...islandDeck, printings: [row] } };
  };
  try {
    await host.initialize();
    if (rejectFirst) {
      const rejected = connectPair(accept);
      refusedGuest = new P2PGuestAdapter(guestDeck("a".repeat(255)), peer, peer.id, rejected.guest);
      await refusedGuest.initialize();
      const rejectedStart = refusedGuest.initializeGame().catch((error: unknown) => error);
      await vi.waitFor(async () => {
        expect(await rejected.host.getSentMessages()).toContainEqual(expect.objectContaining({
          type: "kick", reason: expect.stringContaining(".printing.finish must be at most 256 compact JSON bytes"),
        }));
      });
      expect(joined).not.toHaveBeenCalled();
      expect(host.getPlayerSlots()[1].kind.type).toBe("WaitingHuman");
      expect(initHost).not.toHaveBeenCalled();
      expect(String(await rejectedStart)).toContain(".printing.finish must be at most 256 compact JSON bytes");
    }

    const accepted = connectPair(accept);
    const finish = { foil: expected };
    const admitted = { set_code, collector_number, finish };
    validGuest = new P2PGuestAdapter(guestDeck({ foil: submitted }), peer, peer.id, accepted.guest);
    await validGuest.initialize();
    await vi.waitFor(() => expect(joined).toHaveBeenCalledOnce());
    await host.initializeGame();
    await validGuest.initializeGame();
    expect(initHost).toHaveBeenCalledOnce();
    expect(initHost.mock.calls[0][0]).toMatchObject({
      opponent: { printings: [{ section: "main_deck", name: "Island", count: 7, printing: admitted }] },
    });
    const setup = (await accepted.host.getSentMessages() as P2PMessage[])
      .find((frame) => frame.type === "game_setup");
    expect(setup?.assignedPlayerId).toBe(1);
    const waiting = (await host.getState()).waiting_for;
    if (waiting.type === "ChooseStartingPlayer") {
      const action: GameAction = { type: "ChooseStartingPlayer", data: { player: 0 } };
      if (waiting.data.player === 0) await host.submitAction(action, 0);
      else await validGuest.submitAction(action, 1);
    }
    await vi.waitFor(async () => {
      const state = await validGuest!.getState();
      const cards = state.players[1].hand.map((id) => state.objects[id]);
      expect(cards).toHaveLength(7);
      for (const card of cards) {
        expect(card).toMatchObject({ owner: 1, name: "Island", printing: { ...admitted, resolved_finish: finish } });
      }
    });
  } finally {
    validGuest?.dispose();
    refusedGuest?.dispose();
    host.dispose();
  }
}, 60_000);

it("canonicalizes a valid sleeve and drops unusable cosmetics in the WASM decoder", () => {
  expect(engine.decodeDeckSleeve({ type: "Pattern", pattern: "Orbit", color: "#AbC123" }))
    .toEqual({ type: "Pattern", pattern: "Orbit", color: "#abc123" });
  for (const sleeve of [
    null,
    "Pattern",
    ["Pattern", "Orbit", "#abc123"],
    { type: "Future", pattern: "Orbit", color: "#abc123" },
    { type: "Pattern", pattern: "Orbit" },
    { type: "Pattern", pattern: "Orbit", color: null },
    { type: "Pattern", pattern: "Orbit", color: 42 },
  ]) {
    expect(engine.decodeDeckSleeve(sleeve), JSON.stringify(sleeve)).toBeNull();
  }
});

const nestedSleeveValue = Array.from({ length: 256 }).reduce<unknown>((inner) => [inner], null);

it.each([
  ["oversized", { type: "Pattern", pattern: "Orbit", color: "#".repeat(128 * 1024) }, undefined],
  ["deeply nested", { type: "Pattern", pattern: nestedSleeveValue, color: "#171e2a" }, undefined],
  ["known", { type: "Pattern", pattern: "Slash", color: "#763137" }, sleeveAsset("Slash", "#763137")],
  ["absent", undefined, undefined],
  ["unknown", { type: "Pattern", pattern: "Future", color: "#171e2a" }, undefined],
  ["wrong color type", { type: "Pattern", pattern: "Panel", color: 7 }, undefined],
  ["unknown type", { type: "Future", pattern: "Panel", color: "#171e2a" }, undefined],
  ["non-object", 42, undefined],
  ["malformed", { type: "Pattern", pattern: 7, color: "#171e2a" }, undefined],
] as const)("projects the guest's %s sleeve through browser admission and reconnect", async (kind, sleeve, asset) => {
  expect(typeof engine.decodeDeckSleeve, "regenerate the engine WASM to test sleeve admission").toBe("function");
  const decode = vi.spyOn(WasmAdapter.prototype, "decodeDeckSleeve");
  vi.stubGlobal("Worker", class {
    constructor() { throw new Error("force the production main-thread fallback"); }
  });
  vi.stubGlobal("fetch", vi.fn(async (input: RequestInfo | URL) =>
    String(input) === "/card-data.json"
      ? new Response(cardDatabaseJson)
      : new Response(null, { status: 404 }),
  ));
  const peer = { id: "phase-sleeve-host", destroyed: false, disconnected: false,
    on() { return this; }, off() { return this; }, destroy() {},
  } as unknown as TransportPeer;
  let accept!: (connection: TransportConnection) => void;
  const host = new P2PHostAdapter({
    player: { ...opponent, sleeve: { type: "Pattern", pattern: "Panel", color: "#171e2a" } }, opponent,
  }, peer, (handler) => {
    accept = handler;
    return () => {};
  }, 2, FORMAT_DEFAULTS.Freeform);
  let guest: P2PGuestAdapter | undefined;
  let reconnect: P2PGuestAdapter | undefined;
  try {
    const joined = vi.fn();
    host.onEvent((event) => { if (event.type === "roomFull") joined(); });
    await host.initialize();
    const initial = connectPair(accept);
    guest = new P2PGuestAdapter({
      player: { ...opponent, sleeve: sleeve as unknown as SleeveRef | undefined },
    }, peer, peer.id, initial.guest);
    await guest.initialize();

    const pendingSetup = guest.initializeGame();
    // A regression that kicks an admissible deck should fail without an
    // unrelated unhandled rejection obscuring the admission error.
    void pendingSetup.catch(() => {});
    await vi.waitFor(() => expect(joined).toHaveBeenCalledOnce());
    await host.initializeGame();
    await pendingSetup;
    const setup = (await initial.host.getSentMessages() as P2PMessage[])
      .find((frame) => frame.type === "game_setup");
    if (!setup) throw new Error("missing game setup");

    const assertBacks = (state: GameState) => {
      expect(state.players[1].sleeve).toEqual(kind === "known" ? sleeve : undefined);
      expect(resolveBack(libraryBack(state, 1), 1, true)).toEqual(asset);
      expect(resolveBack(libraryBack(state, 0), 1, true)).toEqual(sleeveAsset("Panel", "#171e2a"));
    };
    assertBacks(setup.state);
    assertBacks(await guest.getState());
    if (kind === "oversized" || kind === "deeply nested") expect(decode).not.toHaveBeenCalled();

    const waiting = (await host.getState()).waiting_for;
    if (waiting.type !== "ChooseStartingPlayer") throw new Error("expected a starting-player choice");
    const action = { type: "ChooseStartingPlayer", data: { player: 0 } } as const;
    if (waiting.data.player === 0) await host.submitAction(action, 0);
    else await guest.submitAction(action, 1);
    await vi.waitFor(async () => expect((await host.getState()).waiting_for.type).not.toBe("ChooseStartingPlayer"));

    guest.dispose();
    initial.host.simulateClose();
    const resumed = connectPair(accept);
    reconnect = new P2PGuestAdapter({ player: opponent }, peer, peer.id, resumed.guest, setup.playerToken);
    await reconnect.initialize();
    await reconnect.initializeGame();
    const ack = (await resumed.host.getSentMessages() as P2PMessage[])
      .find((frame) => frame.type === "reconnect_ack");
    if (!ack) throw new Error("missing reconnect acknowledgement");
    assertBacks(ack.state);
    const received = await reconnect.getState();
    assertBacks(received);
    const [guestCard] = received.players[1].hand;
    expect(guestCard).toBeDefined();
    expect(resolveBack(objectBack(received, guestCard), 1, true)).toEqual(asset);
  } finally {
    reconnect?.dispose();
    guest?.dispose();
    host.dispose();
  }
}, 30_000);
