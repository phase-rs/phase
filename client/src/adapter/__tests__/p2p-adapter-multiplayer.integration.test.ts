import "fake-indexeddb/auto";
import { EventEmitter } from "node:events";
import { readFile } from "node:fs/promises";
import { resolve } from "node:path";
import { afterEach, beforeAll, expect, it, vi } from "vitest";
import { createElement, lazy, Suspense } from "react";
import { act, render, type RenderResult } from "@testing-library/react";
import { Link, MemoryRouter, Route, Routes, useLocation, useNavigate } from "react-router";
import init, * as engine from "@wasm/engine";
import initDraft from "@wasm/draft";
import { DraftAdapter, type DraftCardInstance, type DraftKind, type DraftPlayerView, type PairingView, type PoolInput } from "../draft-adapter";
import { P2PDraftHost, usesExactP2PDraftDecks } from "../p2p-draft-host";
import type { DraftPeerSession } from "../../network/draftPeerSession";
import type { DraftMatchLaunch, DraftP2PMessage } from "../../network/draftProtocol";
import * as draftProtocol from "../../network/draftProtocol";
import { loadDraftHostSession, type PersistedDraftHostSession } from "../../services/draftPersistence";
import * as draftPersistence from "../../services/draftPersistence";
import * as gamePersistence from "../../services/gamePersistence";
import { clearP2PSession, loadP2PSession, P2P_SESSION_TTL_MS } from "../../services/p2pSession";
import * as p2pSession from "../../services/p2pSession";
import * as connection from "../../network/connection";
import * as scryfall from "../../services/scryfall";
import * as deckSubmission from "../../services/deckSubmission";
import { useConnectivityStore } from "../../stores/connectivityStore";
import { dispatchAction, isDispatchIdle } from "../../game/dispatch";
import { useGameStore } from "../../stores/gameStore";
import { usePreferencesStore } from "../../stores/preferencesStore";
import { useMultiplayerDraftStore, type DraftMatchRecoveryOutcome } from "../../stores/multiplayerDraftStore";
import { FakeDataConnection } from "../../network/__tests__/fakeDataConnection";
import { decodeWireMessage, WIRE_PROTOCOL_VERSION, type P2PMessage } from "../../network/protocol";
import { peerTransportFactory, type TransportConnection, type TransportPeer } from "../../network/transport";
import { p2pFinalStateCommitment } from "../../services/p2pTerminalResult";
import * as terminalPersistence from "../../services/p2pTerminalResult";
import { libraryBack, objectBack, resolveBack, sleeveAsset, type SleeveRef } from "../../services/sleeves";
import { FORMAT_DEFAULTS } from "../../stores/multiplayerStore";
import { readIntegrationCards } from "../../test/helpers/integrationCards";
import { P2PGuestAdapter, P2PHostAdapter } from "../p2p-adapter";
import type { GameAction, GameEvent, GameLogEntry, GameState } from "../types";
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
  constructor(readonly peer = "phase-art-test") {
    super();
  }
  other?: LinkedConnection;
  dropFrame?: (message: P2PMessage) => boolean;
  private readonly openEvents = new EventEmitter();

  override on(event: string, handler: (...args: unknown[]) => void): this {
    if (event === "open") this.openEvents.on(event, handler);
    else super.on(event, handler);
    return this;
  }

  signalOpen() {
    this.openEvents.emit("open");
  }

  override send(bytes: unknown) {
    super.send(bytes);
    const dropFrame = this.dropFrame;
    if (dropFrame && bytes instanceof Uint8Array) {
      void decodeWireMessage(bytes).then((message) => {
        if (!dropFrame(message)) return this.other?.simulateData(bytes);
      });
    } else {
      void this.other?.simulateData(bytes);
    }
  }

  protected override onDecodedSend(_message: P2PMessage) {
    // The other production PeerSession answers keep-alive frames.
  }
}

function connectPair(accept: (connection: TransportConnection) => void, hostPeerId?: string, guestPeerId?: string) {
  const host = new LinkedConnection(guestPeerId);
  const guest = new LinkedConnection(hostPeerId);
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
  const ratFixture = await readFile(resolve(__dirname, "../../../../crates/engine/tests/fixtures/integration_cards/t.jsonl"), "utf8");
  const rats = ratFixture.trimEnd().split("\n").map((line) => JSON.parse(line)).find((entry) => entry.key === "typhoid rats")?.card;
  expect(rats?.oracle_text).toBe("Deathtouch (Any amount of damage this deals to a creature is enough to destroy it.)");
  const elvesFixture = await readFile(resolve(__dirname, "../../../../crates/engine/tests/fixtures/integration_cards/l.jsonl"), "utf8");
  const elves = elvesFixture.trimEnd().split("\n").map((line) => JSON.parse(line)).find((entry) => entry.key === "llanowar elves")?.card;
  expect(elves?.oracle_text).toBe("{T}: Add {G}.");
  const corpseFixture = await readFile(resolve(__dirname, "../../../../crates/engine/tests/fixtures/integration_cards/w.jsonl"), "utf8");
  const corpse = corpseFixture.trimEnd().split("\n").map((line) => JSON.parse(line)).find((entry) => entry.key === "walking corpse")?.card;
  expect(corpse?.name).toBe("Walking Corpse");
  const faces = await readIntegrationCards();
  const loopCards = ["swamp", "phyrexian altar", "gravecrawler", "altar of the brood", "soul warden"];
  cardDatabaseJson = JSON.stringify({
    forest, control, island, "typhoid rats": rats, "llanowar elves": elves, "walking corpse": corpse,
    ...Object.fromEntries(loopCards.map((name) => [name, faces[name]])),
  });
  const bytes = await readFile(resolve(__dirname, "../../wasm/engine_wasm_bg.wasm"));
  const module = await WebAssembly.compile(bytes);
  expect((await init({ module_or_path: module })).memory).toBeInstanceOf(WebAssembly.Memory);
}, 60_000);

afterEach(() => {
  vi.restoreAllMocks();
  vi.unstubAllGlobals();
  engine.clear_game_state();
});

it.each([
  "credential arrives after close",
  "credential arrives after the first close write fails",
  "challenge arrives during storage read",
  "challenge arrives before expiry and storage returns after expiry",
  "challenge arrives on time after a forward wall-clock jump during storage read",
  "challenge arrives late after a backward wall-clock jump during storage read",
  "challenge arrives on time with a forward wall-clock jump during the session hint read",
  "challenge arrives late with a backward wall-clock jump during the session hint read",
] as const)(
  "handles %s before the first admission", async (scenario) => {
    // Keep the storage/transport ordering independent of the printing lookup budget.
    vi.spyOn(deckSubmission, "submitDeckList").mockImplementation(async (deck) => deck);
    vi.stubGlobal("Worker", class {
      constructor() { throw new Error("force the production main-thread fallback"); }
    });
    vi.stubGlobal("fetch", vi.fn(async (input: RequestInfo | URL) =>
      String(input) === "/card-data.json" ? new Response(cardDatabaseJson) : new Response(null, { status: 404 })));
    const draftBytes = await readFile(resolve(__dirname, "../../wasm/draft_wasm_bg.wasm"));
    await initDraft({ module_or_path: await WebAssembly.compile(draftBytes) });
    const coordinator = { id: "pre-admission-coordinator", on() { return this; }, off() { return this; }, destroy() {} };
    const { hostLaunch, guestLaunch } = await freezeRatsPairing("Premier", coordinator as unknown as TransportPeer);
    const gameId = draftPersistence.draftMatchGameId(guestLaunch);
    const admission = guestLaunch.roomAdmission!;
    const roomCode = admission.binding.hostEndpoint!.roomId;
    const peerId = connection.peerIdForRoom(roomCode);
    const openHost = (peer: TransportPeer, subscribe: connection.HostResult["onGuestConnected"]) =>
      new P2PHostAdapter(hostLaunch.deckPayload, peer, subscribe, 2, FORMAT_DEFAULTS.Limited,
        hostLaunch.matchConfig, undefined, undefined, false, undefined,
        { gameId, roomCode: hostLaunch.matchRoomCode }, undefined, undefined, hostLaunch.roomAdmission);
    const predecessor = openHost(coordinator as unknown as TransportPeer, () => () => {});
    const store = useMultiplayerDraftStore.getState();
    store.reset();
    const recoveryAbort = new AbortController();
    let host: P2PHostAdapter | undefined;
    let endpoint: connection.HostResult | undefined;
    let resumeRead: (() => void) | undefined;
    let initializing: Promise<void> | undefined;
    let startingMatch: Promise<string | null> | undefined;
    let recovery: Promise<DraftMatchRecoveryOutcome> | undefined;
    let guest: P2PGuestAdapter | undefined;
    try {
      const failedCloseWrite = scenario === "credential arrives after the first close write fails";
      if (failedCloseWrite) {
        expect(await gamePersistence.loadP2PHostSessionStrict(gameId)).toBeNull();
        const save = vi.spyOn(gamePersistence, "saveDraftRoomHostStrict")
          .mockRejectedValueOnce(new Error("First close write failed"));
        await expect(predecessor.terminateGame()).rejects.toThrow("First close write failed");
        expect(save).toHaveBeenCalledExactlyOnceWith(
          expect.objectContaining({ draftRoom: expect.objectContaining({ closed: true }) }), expect.any(Function),
        );
        save.mockRestore();
        expect(await gamePersistence.loadP2PHostSessionStrict(gameId)).toBeNull();
        expect(gamePersistence.hasRetainedDraftRoomClosure(gameId, admission.binding.lifetime)).toBe(true);
      } else {
        await predecessor.initialize();
        await predecessor.terminateGame();
      }
      const closed = await gamePersistence.loadP2PHostSessionStrict(gameId);
      if (!failedCloseWrite) {
        expect(closed).toMatchObject({ draftRoom: { closed: true }, gameStarted: false });
        expect(closed?.playerTokens[1]).toBeUndefined();
      }

      const identity = {
        hostPeerId: coordinator.id, roomCode: "ABCDE",
        displayName: "Returning seat", capabilityId: crypto.randomUUID(),
      };
      await draftPersistence.saveDraftGuestSession(identity.hostPeerId, {
        ...identity, draftCode: guestLaunch.binding.podId, draftToken: crypto.randomUUID(), seatIndex: guestLaunch.localSeat,
      });
      await draftPersistence.saveActiveDraftGuest(identity);
      const owner = await draftPersistence.loadDraftGuestSession(identity.hostPeerId, identity);
      if (!owner) throw new Error("Expected the private draft capability");
      await draftPersistence.saveDraftRoomLaunch(owner, gameId, guestLaunch);
      const tokenKey = `${owner.capabilityId}:${gameId}:${admission.binding.lifetime}`;
      expect(await loadP2PSession(tokenKey)).toBeNull();

      const crossesExpiry = scenario === "challenge arrives before expiry and storage returns after expiry";
      const hintForward = scenario === "challenge arrives on time with a forward wall-clock jump during the session hint read";
      const hintBackward = scenario === "challenge arrives late with a backward wall-clock jump during the session hint read";
      const pendingHint = hintForward || hintBackward;
      const jumpsForward = hintForward || scenario === "challenge arrives on time after a forward wall-clock jump during storage read";
      const jumpsBackward = hintBackward || scenario === "challenge arrives late after a backward wall-clock jump during storage read";
      const pendingRead = crossesExpiry || jumpsForward || jumpsBackward
        || scenario === "challenge arrives during storage read";
      if (pendingRead) vi.useFakeTimers({ toFake: ["Date", "performance", "setTimeout", "clearTimeout"] });
      const recoverUntil = closed?.draftRoom?.recoverUntil;
      if (crossesExpiry || jumpsForward || jumpsBackward) {
        if (recoverUntil === undefined) throw new Error("Expected a retained deadline");
        vi.setSystemTime(recoverUntil - 500);
      }
      const signaling = Object.assign(new EventEmitter(), {
        id: peerId, destroyed: false, disconnected: false,
        destroy: vi.fn(() => { signaling.destroyed = true; signaling.emit("close"); }),
      });
      const transportFactory = {
        create() {
          queueMicrotask(() => signaling.emit("open"));
          return signaling as unknown as TransportPeer;
        },
      };
      const readReached = vi.fn();
      if (pendingHint) {
        const openRoom = connection.hostRoom;
        const open = vi.spyOn(connection, "hostRoom").mockResolvedValueOnce({
          peer: coordinator as unknown as TransportPeer, peerId: coordinator.id, roomCode: "ABCDE",
          onGuestConnected: () => () => {}, destroy: () => {},
        });
        expect(await store.hostDraft({
          poolInput: ratPools.Premier, kind: "Premier", podSize: 4, hostDisplayName: "Coordinator",
          tournamentFormat: "Swiss", podPolicy: "Competitive",
        })).toEqual({ status: "opened" });
        useMultiplayerDraftStore.setState({ matchPairing: hostLaunch, seatIndex: hostLaunch.localSeat });
        open.mockImplementationOnce(async (signal, options) => {
          endpoint = await openRoom(signal, { ...options, transportFactory });
          return endpoint;
        });
        const read = gamePersistence.loadDraftRoomHostSessionStrict;
        const gate = new Promise<void>((resolve) => { resumeRead = resolve; });
        vi.spyOn(gamePersistence, "loadDraftRoomHostSessionStrict").mockImplementationOnce(async (id) => {
          const hint = await read(id);
          readReached(id, hint?.draftRoom?.closed);
          await gate;
          return hint;
        });
        startingMatch = store.startMatch(recoveryAbort.signal);
      } else {
        endpoint = await connection.hostRoom(undefined, {
          preferredRoomCode: roomCode, bufferGuestFirstFrame: true, transportFactory,
        });
        host = openHost(endpoint.peer, endpoint.onGuestConnected);
        if (pendingRead) {
          const read = gamePersistence.loadDraftRoomHostStartStrict;
          const gate = new Promise<void>((resolve) => { resumeRead = resolve; });
          vi.spyOn(gamePersistence, "loadDraftRoomHostStartStrict").mockImplementationOnce(async (...args) => {
            const decision = await read(...args);
            readReached(decision.type);
            await gate;
            return decision;
          });
        }
        initializing = host.initialize();
      }
      const successor = host;
      const dispose = vi.fn(() => successor?.dispose());
      let delivery: Promise<void> | undefined;
      if (pendingRead) {
        await vi.waitFor(() => {
          if (pendingHint) expect(readReached).toHaveBeenCalledExactlyOnceWith(gameId, true);
          else expect(readReached).toHaveBeenCalledExactlyOnceWith("closed");
        });
        if (jumpsBackward) await vi.advanceTimersByTimeAsync(501);
        if ((jumpsForward && !hintForward) || jumpsBackward) {
          const elapsed = performance.now();
          vi.setSystemTime(recoverUntil! + (jumpsForward ? 1_000 : -1_000));
          expect(performance.now()).toBe(elapsed);
        }
      } else {
        await initializing;
        delivery = host!.waitForDraftRoomCloseDelivery().then(dispose);
        await new Promise<void>((resolve) => setTimeout(resolve, 0));
        expect(dispose).not.toHaveBeenCalled();
      }
      const accept = (conn: TransportConnection) => {
        signaling.emit("connection", conn);
        (conn as unknown as LinkedConnection).signalOpen();
      };
      const pair = connectPair(accept, peerId, coordinator.id);
      const guestWire = pair.guest as unknown as LinkedConnection;
      if (hintForward) pair.host.dropFrame = (message) => message.type === "draft_room_proof";
      if (pendingRead) {
        const receivedChallenge = vi.fn();
        pair.host.on("data", receivedChallenge);
        guest = new P2PGuestAdapter(
          { player: guestLaunch.localDeck }, coordinator as unknown as TransportPeer, peerId, pair.guest,
          undefined, undefined, admission.credential, gameId, undefined, false, { playerId: 1, binding: admission.binding },
        );
        const setup = guest.initializeGame().catch((error: unknown) => error);
        await guest.initialize();
        await vi.waitFor(() => expect(receivedChallenge).toHaveBeenCalledOnce());
        const firstFrames = await guestWire.getSentMessages();
        expect(firstFrames).toEqual([{ type: "draft_room_challenge", challenge: expect.any(String) }]);
        expect(await pair.host.getSentMessages()).toEqual([]);
        if (hintForward) {
          expect(Date.now()).toBeLessThan(recoverUntil!);
          const elapsed = performance.now();
          vi.setSystemTime(recoverUntil! + 1_000);
          expect(performance.now()).toBe(elapsed);
        }
        if (crossesExpiry) {
          expect(Date.now()).toBeLessThan(recoverUntil!);
          await vi.advanceTimersByTimeAsync(recoverUntil! - Date.now() + 1);
          expect(Date.now()).toBeGreaterThan(recoverUntil!);
        }
        resumeRead?.();
        await initializing;
        if (jumpsBackward) {
          if (pendingHint) {
            await vi.waitFor(() => expect(!pair.host.open || pair.host.sentRaw.length > 0).toBe(true));
          }
          expect(pair.host.open).toBe(false);
          expect(await pair.host.getSentMessages()).toEqual([]);
          expect(await guestWire.getSentMessages()).toEqual(firstFrames);
          if (startingMatch) {
            expect(await startingMatch).toBeNull();
            expect(signaling.destroyed).toBe(true);
          } else {
            const live = connectPair(accept, peerId, coordinator.id);
            expect(live.host.open).toBe(false);
            expect(await live.host.getSentMessages()).toEqual([]);
          }
          return;
        }
        if (hintForward) {
          await vi.waitFor(() => expect(!pair.host.open || pair.host.sentRaw.length > 0).toBe(true));
          const proof = (await pair.host.getSentMessages())[0];
          expect(proof).toMatchObject({ ...(firstFrames[0] as object), type: "draft_room_proof" });
          expect(await guestWire.getSentMessages()).toEqual(firstFrames);
          await guestWire.simulateData(proof);
        }
        await vi.waitFor(() => expect(pair.host.sent).toContainEqual(expect.objectContaining({
          type: "kick", roomClosed: true,
        })));
        expect(await setup).toMatchObject({ message: "Draft room is closed" });
      } else {
        const dial = vi.spyOn(connection, "joinRoom").mockResolvedValue({
          conn: pair.guest, peer: coordinator as unknown as TransportPeer,
          closeConn: () => pair.guest.close(), destroyPeer: () => {},
        });
        expect(draftPersistence.inspectActiveDraftGuest()).toMatchObject({ type: "present" });
        expect(await draftPersistence.loadDraftRoomLaunch(owner, gameId)).toEqual(guestLaunch);
        recovery = store.recoverDraftMatch(gameId, recoveryAbort.signal);
        await vi.waitFor(() => expect(dial).toHaveBeenCalledOnce());
        await vi.waitFor(() => expect(pair.host.sent).toContainEqual(expect.objectContaining({
          type: "kick", roomClosed: true,
        })), { timeout: 8_000 });
        expect(await recovery).toEqual({ status: "unavailable" });
        await vi.waitFor(async () => {
          expect(await draftPersistence.loadDraftRoomLaunch(owner, gameId)).toBeNull();
          expect(await loadP2PSession(tokenKey)).toBeNull();
        });
      }
      const admissionFrames = (await guestWire.getSentMessages() as P2PMessage[])
        .filter((message) => message.type !== "disconnect");
      expect(admissionFrames).toEqual([
        { type: "draft_room_challenge", challenge: expect.any(String) },
        expect.objectContaining({ type: "guest_deck", reservationToken: admission.credential }),
      ]);
      pair.host.close();
      if (delivery) {
        host!.dispose();
        await delivery;
      }
      if (startingMatch) {
        await vi.advanceTimersByTimeAsync(501);
        expect(await startingMatch).toBeNull();
      }
    } finally {
      recoveryAbort.abort();
      resumeRead?.();
      await initializing?.catch(() => {});
      await recovery?.catch(() => {});
      guest?.dispose();
      host?.dispose();
      endpoint?.destroy();
      if (startingMatch) {
        await vi.advanceTimersByTimeAsync(2_000);
        await startingMatch.catch(() => {});
      }
      predecessor.dispose();
      vi.useRealTimers();
      if (startingMatch) await store.leave();
      else store.reset();
      await draftPersistence.clearActiveDraftGuest();
      await gamePersistence.clearP2PHostSession(gameId);
      await gamePersistence.clearGame(gameId);
    }
  }, 45_000,
);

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
  const updateBroker = vi.fn();
  const broker = { updateMetadata: updateBroker, unregister: async () => {} } as never;
  const host = new P2PHostAdapter({ player: deck, opponent }, peer, (handler) => {
    accept = handler;
    return () => {};
  }, 2, FORMAT_DEFAULTS.Freeform, undefined, undefined, broker, false, "ordinary-broker");
  const projection = vi.spyOn(host as unknown as {
    projectTransitionForViewer(viewer: number, events: GameEvent[], logEntries: GameLogEntry[], generation: number): Promise<{ fresh: boolean }>;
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
    guest = new P2PGuestAdapter(
      { player: opponent }, peer, peer.id, initial.guest, undefined, undefined, "ordinary-reservation",
    );
    await guest.initialize();
    await vi.waitFor(() => expect(joined).toHaveBeenCalled());
    expect(updateBroker).toHaveBeenLastCalledWith("ordinary-broker", 2, 2, ["ordinary-reservation"]);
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

const ratName = "Typhoid Rats";
const ratPrinting = { set_code: "isd", collector_number: "120" };
const foilFinish = { foil: "standard" };
const virtualForestPrinting = { set_code: "otj", collector_number: "276" };
const ratBoosterCard = { name: ratName, ...ratPrinting, rarity: "common", weight: 1 };
const sealedRatPool = {
  type: "Set",
  data: {
    pools: [{
      code: "ISD",
      name: "Innistrad",
      release_date: null,
      pack_variants: [{
        contents: [
          { slot: "common", count: 1, choices: [{ sheet: "common", weight: 1 }] },
          { slot: "foil", count: 1, choices: [{ sheet: "foil", weight: 1 }] },
        ],
        weight: 1,
      }],
      pack_variants_total_weight: 1,
      sheets: {
        common: { cards: [ratBoosterCard], total_weight: 1, foil: false, balance_colors: false },
        foil: { cards: [{ ...ratBoosterCard, foil_finish: foilFinish }], total_weight: 1, foil: true, balance_colors: false },
      },
      prints: [],
      basic_lands: [],
    }],
    sequence: Array<string>(6).fill("ISD"),
  },
} satisfies PoolInput;
const draftRatPool = {
  ...sealedRatPool,
  data: { ...sealedRatPool.data, sequence: Array<string>(3).fill("ISD") },
} satisfies PoolInput;
const ratPools = { Premier: draftRatPool, Traditional: draftRatPool, Sealed: sealedRatPool };

function podPairing(id: string, first: number, second: number): PairingView {
  return {
    match_id: id, round: 1, seat_a: first, seat_b: second,
    name_a: `Seat ${first}`, name_b: `Seat ${second}`, status: "InProgress",
  } as PairingView;
}

async function openRatPools(kind: Extract<DraftKind, "Premier" | "Sealed" | "Traditional">) {
  const draftBytes = await readFile(resolve(__dirname, "../../wasm/draft_wasm_bg.wasm"));
  await initDraft({ module_or_path: await WebAssembly.compile(draftBytes) });
  const adapter = new DraftAdapter();
  let view = await adapter.createMultiplayerDraft(
    ratPools[kind],
    Array.from({ length: 4 }, (_, seat) => ({ type: "Human", player_id: seat, display_name: `Seat ${seat}` })),
    kind, 117, "room-proof", "Swiss", "Competitive", 0,
  );
  for (let step = 0; step < 24 && view.status === "Drafting"; step++) {
    for (const { seat_index: seat } of view.seats) {
      const seatView = await adapter.getViewForSeat(seat);
      if (seatView.current_pack?.length && seatView.seats[seat].pick_status === "Pending") {
        await adapter.submitPickForSeat(seat, [seatView.current_pack[0].instance_id]);
      }
    }
    view = await adapter.getViewForSeat(0);
  }
  expect(view.status).toBe("Deckbuilding");

  return { adapter, view };
}

it("restores a Premier Cube with legacy addables, accepts decks and launches by name", async () => {
  const draftBytes = await readFile(resolve(__dirname, "../../wasm/draft_wasm_bg.wasm"));
  await initDraft({ module_or_path: await WebAssembly.compile(draftBytes) });
  const adapter = new DraftAdapter();
  await adapter.loadCardDatabase(new TextEncoder().encode(cardDatabaseJson));
  const cube = (custom: string[]): PoolInput => ({
    type: "Cube",
    data: {
      cube_list_text: "4 Typhoid Rats",
      cube_name: "Restored Premier Cube",
      cube_draft_settings: {
        pod_size: 2, pack_count: 1, cards_per_pack: 2, min_deck_size: 40,
        addable_cards: { policy: "StandardBasicsPlusCustom", custom },
      },
    },
  });
  const open = (input: PoolInput) => adapter.createMultiplayerDraft(
    input,
    [0, 1].map((seat) => ({ type: "Human", player_id: seat, display_name: `Seat ${seat}` })),
    "Premier", 117, "cube-upgrade", "Swiss", "Competitive", 0,
  );
  const legacyCube = cube(["Walking Corpse"]);
  await expect(open(legacyCube)).rejects.toThrow("only add basic lands");
  let view = await open(cube([]));
  for (let pick = 0; pick < 2 && view.status === "Drafting"; pick++) {
    for (const seat of [0, 1]) {
      const seatView = await adapter.getViewForSeat(seat);
      await adapter.submitPickForSeat(seat, [seatView.current_pack![0].instance_id]);
    }
    view = await adapter.getViewForSeat(0);
  }
  expect(view.status).toBe("Deckbuilding");
  const predecessor = JSON.parse(await adapter.exportSession());
  predecessor.config.addable_cards.custom = ["Walking Corpse"];
  const peer = { id: "restored-cube", destroy() {} } as unknown as TransportPeer;
  const pod = new P2PDraftHost(peer, () => () => {}, legacyCube, "Premier", 2,
    "Host", "Swiss", "Competitive");
  const runtime = pod as unknown as {
    guestSessions: Map<number, DraftPeerSession>;
    handleGuestMessage(seat: number, msg: DraftP2PMessage, session: DraftPeerSession): Promise<void>;
  };
  const events = vi.fn();
  pod.onEvent(events);
  try {
    const restored = await pod.restoreFromPersisted({
      persistenceId: "legacy-cube", roomCode: "ABCDE", podSize: 2, hostDisplayName: "Host",
      tournamentFormat: "Swiss", podPolicy: "Competitive", poolInput: legacyCube,
      kind: "Premier", draftStarted: true, draftCode: "cube-upgrade",
      seatTokens: {}, seatNames: {}, kickedTokens: [],
      draftSessionJson: JSON.stringify(predecessor),
    });
    expect(restored?.status).toBe("Deckbuilding");
    if (!restored) throw new Error("Expected a restored Cube");
    const send = vi.fn(async (_message: DraftP2PMessage) => {});
    const guest: DraftPeerSession = { send, onMessage: () => () => {}, onDisconnect: () => () => {}, close() {} };
    runtime.guestSessions.set(1, guest);
    const deck = ["Typhoid Rats", ...Array<string>(39).fill("Forest")];
    const guestDeck = ["Walking Corpse", ...deck.slice(0, -1)];
    const intent = (seatView: DraftPlayerView) => usesExactP2PDraftDecks(restored)
      ? { copySelection: [seatView.pool[0].instance_id, ...Array<null>(39).fill(null)] } : undefined;
    await pod.submitHostDeck(deck, [], undefined, intent(restored));
    await runtime.handleGuestMessage(1, {
      type: "draft_submit_deck", submissionId: "guest-cube-deck",
      mainDeck: guestDeck, commanders: [], ...intent(await adapter.getViewForSeat(1)),
    }, guest);
    expect(send).toHaveBeenCalledWith(expect.objectContaining({
      type: "draft_deck_submit_ack", submissionId: "guest-cube-deck",
      acceptedDeckOwner: expect.objectContaining({ mainDeck: guestDeck }),
    }));
    expect(send).toHaveBeenCalledWith(expect.objectContaining({
      type: "draft_match_start", launch: expect.objectContaining({ type: "HumanGuest" }),
    }));
    const launch = send.mock.calls.map(([message]) => message)
      .find((message) => message.type === "draft_match_start")?.launch;
    const hostLaunch = events.mock.calls.map(([event]) => event)
      .find((event) => event.type === "matchStart")?.launch as DraftMatchLaunch | undefined;
    if (launch?.type !== "HumanGuest" || hostLaunch?.type !== "HumanHost") {
      throw new Error("Expected both legacy match launch payloads");
    }
    expect(launch.roomAdmission).toBeUndefined();
    expect(hostLaunch.roomAdmission).toBeUndefined();

    vi.stubGlobal("Worker", class {
      constructor() { throw new Error("force the production main-thread fallback"); }
    });
    vi.stubGlobal("fetch", vi.fn(async (input: RequestInfo | URL) =>
      String(input) === "/card-data.json" ? new Response(cardDatabaseJson) : new Response(null, { status: 404 })));
    let accept!: (connection: TransportConnection) => void;
    const matchHost = new P2PHostAdapter(hostLaunch.deckPayload, peer, (handler) => {
      accept = handler;
      return () => {};
    }, 2, FORMAT_DEFAULTS.Limited, hostLaunch.matchConfig);
    const roomFull = vi.fn();
    matchHost.onEvent(roomFull);
    let matchGuest: P2PGuestAdapter | undefined;
    try {
      await matchHost.initialize();
      matchGuest = new P2PGuestAdapter(
        { player: launch.localDeck }, peer, peer.id, connectPair(accept, peer.id, "legacy-cube-guest").guest,
      );
      await matchGuest.initialize();
      await vi.waitFor(() => expect(roomFull).toHaveBeenCalledWith(expect.objectContaining({ type: "roomFull" })));
      await matchHost.startPregameGame();
      await matchGuest.initializeGame();
      expect((await matchGuest.getState()).waiting_for.type).toBe("ChooseStartingPlayer");
    } finally {
      matchGuest?.dispose();
      matchHost.dispose();
      await clearP2PSession(peer.id);
    }
  } finally {
    await pod.dispose();
  }
}, 45_000);

async function freezeRatsPairing(kind: Extract<DraftKind, "Premier" | "Sealed">, peer: TransportPeer) {
  const { adapter } = await openRatPools(kind);
  // Select a fixed two-copy ordering before submission. The reducer still owns
  // validation and builds the accepted partition from these opened copies.
  const snapshot = JSON.parse(await adapter.exportSession());
  for (const seat of [2, 3]) {
    const cards = (await adapter.getViewForSeat(seat)).pool;
    const nonfoil = cards.find((card) => card.printing && card.printing.finish === undefined);
    const foil = cards.find((card) => typeof card.printing?.resolved_finish === "object");
    expect(nonfoil?.printing).toMatchObject(ratPrinting);
    expect(foil?.printing).toMatchObject({ ...ratPrinting, resolved_finish: foilFinish });
    snapshot.pools[seat] = [
      { ...nonfoil, printing: { ...ratPrinting, finish: "nonfoil" } },
      foil,
      ...cards.filter((card) => card !== nonfoil && card !== foil),
    ];
  }
  await adapter.importSession(JSON.stringify(snapshot), 0);

  const persistenceId = `room-proof-${kind}`;
  const pod = new P2PDraftHost(peer, () => () => {}, ratPools[kind], kind, 4, "Coordinator", "Swiss", "Competitive",
    undefined, persistenceId, "ABCDE");
  const runtime = pod as unknown as {
    adapter: DraftAdapter;
    draftStarted: boolean;
    draftCode: string;
    guestSessions: Map<number, DraftPeerSession>;
    handleGuestMessage(seat: number, msg: DraftP2PMessage, session: DraftPeerSession): Promise<void>;
    dispatchMatchLaunch(pairing: PairingView, view: DraftPlayerView, replaySeat?: number): Promise<void>;
    broadcastViews(): Promise<void>;
  };
  runtime.adapter = adapter;
  runtime.draftStarted = true;
  runtime.draftCode = "ABCDE";

  const mailboxes = new Map<number, DraftP2PMessage[]>();
  const save = draftPersistence.saveDraftHostSession;
  let committed: PersistedDraftHostSession["matchLaunches"];
  let failedFreeze: PersistedDraftHostSession["matchLaunches"];
  vi.spyOn(draftPersistence, "saveDraftHostSession").mockImplementation(async (id, snapshot) => {
    if (!failedFreeze && snapshot.matchLaunches?.some(({ matchId }) => matchId === "rats")) {
      failedFreeze = snapshot.matchLaunches;
      throw new Error("freeze write failed");
    }
    await save(id, snapshot);
    committed = snapshot.matchLaunches;
  });
  const launchCommitAtDelivery: Array<PersistedDraftHostSession["matchLaunches"]> = [];
  for (const seat of [1, 2, 3]) {
    const mailbox: DraftP2PMessage[] = [];
    mailboxes.set(seat, mailbox);
    const session: DraftPeerSession = {
      send: async (msg) => {
        if (msg.type === "draft_match_start") {
          launchCommitAtDelivery.push(committed);
        }
        mailbox.push(msg);
      },
      onMessage: () => () => {},
      onDisconnect: () => () => {},
      close: () => {},
    };
    runtime.guestSessions.set(seat, session);
  }

  const basics = kind === "Sealed" ? 1_000 : 39;
  const mainDeck = [ratName, ...Array<string>(basics).fill("Forest")];
  for (const seat of [2, 3]) {
    const { pool } = await adapter.getViewForSeat(seat);
    expect(pool.slice(0, 2).map((copy) => copy.printing?.resolved_finish)).toEqual(["nonfoil", foilFinish]);
    expect(pool[1].instance_id).not.toBe(pool[0].instance_id);
    const copySelection = [pool[1].instance_id, ...Array<null>(basics).fill(null)];
    await runtime.handleGuestMessage(seat, {
      type: "draft_submit_deck", submissionId: `submit-${seat}`, mainDeck, commanders: [], copySelection,
      printings: [{ section: "main_deck", name: "Forest", count: 1, printing: virtualForestPrinting }],
    }, runtime.guestSessions.get(seat)!);
    expect(mailboxes.get(seat)).toContainEqual(expect.objectContaining({
      type: "draft_state_update", acceptedDeckOwner: expect.objectContaining({ seat, copySelection }),
    }));
  }
  const view = await adapter.getViewForSeat(0);
  const pairing = podPairing("rats", 3, 2);
  const launchesFor = (seat: number) => mailboxes.get(seat)!.flatMap((msg) =>
    msg.type === "draft_match_start" ? [msg.launch] : []);
  await expect(runtime.dispatchMatchLaunch(pairing, view)).rejects.toThrow("freeze write failed");
  expect(launchesFor(2)).toEqual([]);
  expect(launchesFor(3)).toEqual([]);
  await runtime.dispatchMatchLaunch(pairing, view);
  await vi.waitFor(() => {
    expect(launchesFor(2)).toHaveLength(1);
    expect(launchesFor(3)).toHaveLength(1);
  });
  const hostLaunch = launchesFor(2)[0];
  const guestLaunch = launchesFor(3)[0];
  if (hostLaunch.type !== "HumanHost" || !hostLaunch.roomAdmission ||
      guestLaunch.type !== "HumanGuest" || !guestLaunch.roomAdmission) throw new Error("expected frozen pair");
  expect(hostLaunch.roomAdmission.binding).toMatchObject({ gameToPod: [2, 3], podToGame: { 2: 0, 3: 1 } });
  expect(guestLaunch.roomAdmission.binding).toEqual(hostLaunch.roomAdmission.binding);
  expect(hostLaunch.roomAdmission).not.toHaveProperty("credential");
  expect(hostLaunch.roomAdmission.registrations.map((registration) => registration?.sideboard[0].printing?.finish))
    .toEqual(["nonfoil", "nonfoil"]);
  expect(guestLaunch.roomAdmission).not.toHaveProperty("registrations");
  expect(guestLaunch.localDeck.main_deck).toEqual(mainDeck);
  const frozenLaunches = [
    { matchId: "rats", seat: 2, launch: hostLaunch },
    { matchId: "rats", seat: 3, launch: guestLaunch },
  ];
  expect(failedFreeze).toEqual(frozenLaunches);
  const privateSnapshot = await loadDraftHostSession(persistenceId);
  expect(privateSnapshot).toMatchObject({
    type: "admitted",
    session: {
      matchLaunches: frozenLaunches,
      acceptedDeckOwners: expect.arrayContaining([2, 3].map((seat) => expect.objectContaining({
        seat, mainDeck, copySelection: [expect.any(String), ...Array<null>(basics).fill(null)],
      }))),
    },
  });

  await runtime.broadcastViews();
  const thirdSeat = mailboxes.get(1)!;
  expect(thirdSeat).toContainEqual(expect.objectContaining({
    type: "draft_state_update",
    view: expect.objectContaining({
      seats: expect.arrayContaining([2, 3].map((seat) =>
        expect.objectContaining({ seat_index: seat, has_submitted_deck: true }))),
    }),
  }));
  expect(thirdSeat.every((message) => message.type !== "draft_match_start" && !("acceptedDeckOwner" in message))).toBe(true);
  expect(JSON.stringify(thirdSeat)).not.toContain(guestLaunch.roomAdmission.credential);
  expect(JSON.stringify(thirdSeat)).not.toContain(hostLaunch.roomAdmission.guestVerifier);
  expect(JSON.stringify(thirdSeat)).not.toContain("acceptedRegistration");
  expect(launchCommitAtDelivery).toEqual([frozenLaunches, frozenLaunches]);

  // Change both current reducer submissions, then target replay at one endpoint.
  for (const seat of [2, 3]) {
    const { pool } = await adapter.getViewForSeat(seat);
    await adapter.submitDeckForSeat(seat, mainDeck, [], undefined, [pool[0].instance_id, ...Array<null>(basics).fill(null)]);
  }
  await runtime.dispatchMatchLaunch(pairing, view, 3);
  await vi.waitFor(() => expect(launchesFor(3)).toEqual([guestLaunch, guestLaunch]));
  expect(launchesFor(2)).toEqual([hostLaunch]);

  // A second frozen room produces a credential that must not admit this pairing.
  for (const seat of [0, 1]) {
    await adapter.submitDeckForSeat(seat, [ratName, ...Array<string>(39).fill("Forest")], []);
  }
  await runtime.dispatchMatchLaunch(podPairing("other-rats", 0, 1), view);
  await vi.waitFor(() => expect(launchesFor(1)).toHaveLength(1));
  const crossed = launchesFor(1)[0];
  if (crossed.type !== "HumanGuest" || !crossed.roomAdmission) throw new Error("expected a second room");
  expect(crossed.localDeck).not.toHaveProperty("acceptedRegistration");
  expect(crossed.localDeck.sideboard.length).toBeGreaterThan(0);
  return {
    hostLaunch, guestLaunch, crossedCredential: crossed.roomAdmission.credential,
    matchHostView: await adapter.getViewForSeat(hostLaunch.localSeat), pod,
  };
}

it.each(["Traditional", "Premier"] as const)("retains the saved %s launch policy independently of current deck acceptance", async (kind) => {
  vi.stubGlobal("Worker", class {
    constructor() { throw new Error("force the production main-thread fallback"); }
  });
  vi.stubGlobal("fetch", vi.fn(async (input: RequestInfo | URL) =>
    String(input) === "/card-data.json" ? new Response(cardDatabaseJson) : new Response(null, { status: 404 })));

  const { adapter } = await openRatPools(kind);
  const peer = { id: "phase2-ABCDE", destroyed: false, disconnected: false,
    on() { return this; }, off() { return this; }, destroy() {},
  } as unknown as TransportPeer;
  const makePod = (id: string) => new P2PDraftHost(
    peer, () => () => {}, ratPools[kind], kind, 4, "Seat 0", "Swiss", "Competitive", undefined, id, "ABCDE",
  );
  const pod = makePod(`release-${kind}`);
  const runtime = pod as unknown as {
    adapter: DraftAdapter;
    draftStarted: boolean;
    draftCode: string;
    matchLaunches: Map<string, Map<number, DraftMatchLaunch>>;
    dispatchMatchLaunch(pairing: PairingView, view: DraftPlayerView): Promise<void>;
  };
  runtime.adapter = adapter;
  runtime.draftStarted = true;
  runtime.draftCode = "ABCDE";

  const mainDeck = [ratName, ...Array<string>(39).fill("Forest")];
  const foil = (await adapter.getViewForSeat(0)).pool.find((copy) => typeof copy.printing?.resolved_finish === "object");
  if (!foil) throw new Error("expected opened ISD foil");
  const copySelection = [foil.instance_id, ...Array<null>(39).fill(null)];
  const before = await adapter.exportSession();
  if (kind === "Traditional") {
    const submit = vi.spyOn(adapter, "submitDeckForSeat");
    await expect(pod.submitHostDeck(mainDeck, [], undefined, { copySelection })).rejects.toThrow("Exact submission is unavailable");
    expect(submit).not.toHaveBeenCalled();
    expect(await adapter.exportSession()).toBe(before);
    await pod.submitHostDeck(mainDeck, []);
    expect(submit).toHaveBeenCalledExactlyOnceWith(0, mainDeck, []);
    expect((await adapter.getViewForSeat(0)).submitted_main_deck).toEqual(mainDeck);
  }

  for (const seat of kind === "Traditional" ? [1, 2, 3] : [0, 1, 2, 3]) {
    const opened = (await adapter.getViewForSeat(seat)).pool.find((copy) => typeof copy.printing?.resolved_finish === "object");
    if (!opened) throw new Error("expected real foil in each participant pool");
    await adapter.submitDeckForSeat(seat, mainDeck, [], undefined, kind === "Premier"
      ? [opened.instance_id, ...Array<null>(39).fill(null)] : undefined);
  }
  const view = await adapter.generatePairings();
  const pairing = view.pairings.find((pair) => pair.seat_a === 0 || pair.seat_b === 0)!;
  const pId = pairing.match_id;
  await runtime.dispatchMatchLaunch(pairing, view);
  const launch = runtime.matchLaunches.get(pId)?.get(0);
  if (launch?.type !== "HumanHost") throw new Error("expected a real generated match for seat zero");
  const stored = await loadDraftHostSession(`release-${kind}`);
  if (stored.type !== "admitted") throw new Error("expected a persisted pairing");
  const saved = stored.session;
  const restored = makePod(`restore-${kind}`);
  const emitted: DraftMatchLaunch[] = [];
  restored.onEvent((event) => { if (event.type === "matchStart") emitted.push(event.launch); });
  let game: P2PHostAdapter | undefined;
  let guest: P2PGuestAdapter | undefined;
  try {
    if (kind === "Traditional") {
      expect(launch).not.toHaveProperty("roomAdmission");
      expect(launch.deckPayload.player).not.toHaveProperty("acceptedRegistration");
      expect(launch.matchConfig.match_type).toBe("Bo3");

      // Independently present contradictory persisted copy data to a fresh
      // launch. The real foil and sideboard come from the Traditional pool.
      const launchFixture = makePod("launch-traditional-exact-partition");
      const launchRuntime = launchFixture as unknown as typeof runtime;
      launchRuntime.adapter = adapter;
      launchRuntime.draftStarted = true;
      launchRuntime.draftCode = "ABCDE";
      const snapshot = JSON.parse(saved.draftSessionJson!);
      const physical = ({ instance_id, name, printing }: DraftCardInstance) => ({ instance_id, name, printing });
      const partition = {
        main_slots: [physical(foil), ...Array<null>(39).fill(null)],
        sideboard: view.pool.filter((copy) => copy.instance_id !== foil.instance_id).map(physical),
      };
      snapshot.submitted_decks[0].accepted_copy_partition = partition;
      try {
        const contradictoryView = await adapter.importSession(JSON.stringify(snapshot), 0);
        await launchRuntime.dispatchMatchLaunch(pairing, contradictoryView);
        const projected = launchRuntime.matchLaunches.get(pId)?.get(0);
        expect(projected).toMatchObject({ type: "HumanHost", deckPayload: launch.deckPayload, matchConfig: launch.matchConfig });
        expect(projected).not.toHaveProperty("roomAdmission");
        if (projected?.type !== "HumanHost") throw new Error("expected a Traditional host launch");
        expect(projected.deckPayload.player).not.toHaveProperty("acceptedRegistration");
      } finally {
        await launchFixture.dispose();
      }

      // A Bo1 exact room whose internal seat mapping and binding match the
      // stored launch. Restore must still refuse it under the Traditional pod.
      const conflicting = structuredClone(saved);
      conflicting.matchLaunches = conflicting.matchLaunches?.map((row) => {
        if (row.seat !== 0) return row;
        return {
          ...row,
          launch: {
            ...launch, matchConfig: { match_type: "Bo1" },
            roomAdmission: {
              binding: {
                route: "OrdinaryLimited", roomCode: launch.matchRoomCode, lifetime: "contradictory-exact-room",
                minimumDeckSize: 40, match: launch.binding,
                gameToPod: [0, launch.opponentSeat], podToGame: { 0: 0, [launch.opponentSeat]: 1 },
              },
              registrations: [{
                main_slots: [
                  { kind: "physical", name: ratName, printing: foil.printing },
                  ...Array.from({ length: 39 }, () => ({ kind: "virtual" as const })),
                ],
                sideboard: partition.sideboard,
              }, null],
              guestVerifier: "bad-route-witness",
            },
          },
        };
      });
      const refusing = makePod("refuse-traditional");
      try {
        await expect(refusing.restoreFromPersisted(conflicting)).rejects.toThrow("Retained draft room does not match the pod route");
      } finally {
        await refusing.dispose();
      }
    } else {
      expect(launch.roomAdmission?.registrations[0]).toBeDefined();
      // Historical ordinary launch records had no route marker or registration.
      // Keep a distinct frozen name list to detect a replay from current decks.
      saved.matchLaunches = saved.matchLaunches?.map(({ launch: source, ...row }) => {
        if (source.type === "Bot") return { ...row, launch: source };
        const { roomAdmission: _room, ...legacy } = source;
        if (legacy.type === "HumanGuest") return { ...row, launch: legacy };
        legacy.deckPayload = {
          ...legacy.deckPayload,
          player: { main_deck: Array<string>(40).fill("Forest"), sideboard: [], commander: [] },
          opponent: { main_deck: Array<string>(40).fill("Forest"), sideboard: [], commander: [] },
        };
        return { ...row, launch: legacy };
      });
    }

    expect((await restored.restoreFromPersisted(saved))?.status).toBe("MatchInProgress");
    expect(emitted).toEqual([saved.matchLaunches?.find(({ seat }) => seat === 0)?.launch]);
    const restoredLaunch = emitted[0];
    if (restoredLaunch?.type !== "HumanHost") throw new Error("expected the saved host launch");
    expect(restoredLaunch).not.toHaveProperty("roomAdmission");

    if (kind === "Traditional") {
      let accept!: (connection: TransportConnection) => void;
      const ready = vi.fn();
      game = new P2PHostAdapter(restoredLaunch.deckPayload, peer, (handler) => {
        accept = handler;
        return () => {};
      }, 2, FORMAT_DEFAULTS.Limited, restoredLaunch.matchConfig);
      game.onEvent((event) => { if (event.type === "roomFull") ready(); });
      await game.initialize();
      const { guest: conn } = connectPair(accept);
      guest = new P2PGuestAdapter({ player: restoredLaunch.deckPayload.opponent }, peer, peer.id, conn);
      const setup = guest.initializeGame();
      void setup.catch(() => {});
      await guest.initialize();
      await vi.waitFor(() => expect(ready).toHaveBeenCalledOnce());
      await game.startPregameGame();
      await setup;
      const waiting = (await game.getState()).waiting_for;
      if (waiting.type !== "ChooseStartingPlayer") throw new Error("expected a live Traditional pregame");
      const choose = { type: "ChooseStartingPlayer", data: { player: 0 } } as const;
      await (waiting.data.player === 0 ? game.submitAction(choose, 0) : guest.submitAction(choose, 1));
      const keep = { type: "MulliganDecision", data: { choice: { type: "Keep" } } } as const;
      await game.submitAction(keep, 0);
      await guest.submitAction(keep, 1);
      await game.submitAction({ type: "Concede", data: { player_id: 0 } }, 0);
      expect((await game.getState()).waiting_for.type).toBe("BetweenGamesSideboard");
    }
  } finally {
    guest?.dispose();
    game?.dispose();
    await restored.dispose();
    await pod.dispose();
  }
}, 30_000);

it.each([
  ["Premier", "prompt"],
  ["Sealed", "prompt"],
  ["Sealed", "proof across old cutoff"],
  ["Sealed", "late reconnect"],
  ["Sealed", "lost accepted close"],
  ["Sealed", "proof across recovery expiry"],
] as const)("binds a nonzero %s pairing to both frozen foil registrations (%s)", async (kind, timing) => {
  vi.stubGlobal("Worker", class {
    constructor() { throw new Error("force the production main-thread fallback"); }
  });
  vi.stubGlobal("fetch", vi.fn(async (input: RequestInfo | URL) =>
    String(input) === "/card-data.json" ? new Response(cardDatabaseJson) : new Response(null, { status: 404 })));

  const peer = { id: `phase-rats-${kind}`, destroyed: false, disconnected: false,
    on() { return this; }, off() { return this; }, destroy() {},
  } as unknown as TransportPeer;
  const { hostLaunch, guestLaunch, crossedCredential } = await freezeRatsPairing(kind, peer);
  const roomBinding = guestLaunch.roomAdmission!.binding;
  const endpoint = roomBinding.hostEndpoint!;
  const hostPeerId = connection.peerIdForRoom(endpoint.roomId);
  const updateBroker = vi.fn();
  const broker = { updateMetadata: updateBroker, unregister: async () => {} } as never;
  const initHost = vi.spyOn(WasmAdapter.prototype, "initializeMultiplayerHostGame");
  const gameId = draftPersistence.draftMatchGameId(guestLaunch);
  const persistence = { gameId, roomCode: hostLaunch.matchRoomCode };
  let accept!: (connection: TransportConnection) => void;
  function openHost(resumeData?: NonNullable<typeof savedResume>) {
    return new P2PHostAdapter(hostLaunch.deckPayload, peer, (handler) => {
      accept = handler;
      return () => {};
    }, 2, FORMAT_DEFAULTS.Limited, hostLaunch.matchConfig, undefined, broker, false, "broker-test",
    { ...persistence, resumeData }, { expectedServerVersion: "must-use-wasm" }, undefined, hostLaunch.roomAdmission);
  }
  let savedResume: {
    session: NonNullable<Awaited<ReturnType<typeof gamePersistence.loadP2PHostSession>>>;
    state: NonNullable<Awaited<ReturnType<typeof gamePersistence.loadGameStrict>>>;
  } | undefined;
  let host = openHost();
  expect(host).toHaveProperty("nativeBridge", null);
  const firstWaitingSeat = vi.spyOn(host as unknown as { firstWaitingSeat(): number | null }, "firstWaitingSeat");
  const roomFull = vi.fn();
  host.onEvent((event) => { if (event.type === "roomFull") roomFull(); });
  const guests: P2PGuestAdapter[] = [];
  function join(credential?: string, token?: string) {
    const pair = connectPair(accept, hostPeerId, peer.id);
    // A legal deck with no Rats, so successful initialization alone would miss
    // an admission path that trusts this payload.
    const guest = new P2PGuestAdapter({
      player: { main_deck: Array<string>(40).fill("Forest"), sideboard: [], commander: [] },
    }, peer, hostPeerId, pair.guest, token, undefined, credential, gameId, undefined, false, { playerId: 1, binding: roomBinding });
    void guest.initializeGame().catch(() => {});
    guests.push(guest);
    return { guest, pair };
  }

  try {
    await host.initialize();
    for (const credential of [undefined, crossedCredential]) {
      const { guest, pair } = join(credential);
      const setup = guest.initializeGame().catch((error: unknown) => error);
      await guest.initialize();
      await vi.waitFor(async () => expect(await pair.host.getSentMessages()).toContainEqual(
        expect.objectContaining({ type: "kick", reason: "Invalid draft room credential" }),
      ));
      expect(String(await setup)).toContain("Invalid draft room credential");
      expect(roomFull).not.toHaveBeenCalled();
      expect(host.getPlayerSlots()[1].kind.type).toBe("WaitingHuman");
    }
    const credential = guestLaunch.roomAdmission!.credential;
    const deadline = (await gamePersistence.loadP2PHostSession(gameId))?.draftRoom?.recoverUntil;
    expect(deadline).toBeGreaterThan(Date.now());
    const clock = vi.spyOn(Date, "now").mockReturnValue(deadline!);
    try {
      const expired = join(credential);
      await expired.guest.initialize();
      await vi.waitFor(async () => expect(await expired.pair.host.getSentMessages()).toContainEqual(
        expect.objectContaining({ type: "kick", reason: "Invalid draft room credential" }),
      ));
      expect(roomFull).not.toHaveBeenCalled();
    } finally {
      clock.mockRestore();
    }
    const save = gamePersistence.saveDraftRoomHostStrict;
    const strict = vi.spyOn(gamePersistence, "saveDraftRoomHostStrict").mockImplementationOnce(async () => {
      throw new Error("reservation write failed");
    });
    const failed = join(credential);
    await failed.guest.initialize();
    await vi.waitFor(() => expect(failed.pair.host.open).toBe(false));
    expect(await failed.pair.host.getSentMessages()).not.toContainEqual(expect.objectContaining({ type: "kick" }));
    expect((await gamePersistence.loadP2PHostSession(gameId))?.playerTokens[1]).toBeUndefined();
    expect(roomFull).not.toHaveBeenCalled();
    strict.mockImplementation(save);

    const beforeStart = join(credential);
    await beforeStart.guest.initialize();
    await vi.waitFor(() => expect(roomFull).toHaveBeenCalledOnce());
    const admitted = await gamePersistence.loadP2PHostSession(gameId);
    expect(admitted?.playerTokens[1]).toBeTruthy();
    expect(admitted?.gameStarted).toBe(false);
    expect(admitted?.draftRoom?.admission.binding.lifetime).toBe(hostLaunch.roomAdmission!.binding.lifetime);
    beforeStart.pair.host.close();
    beforeStart.guest.dispose();
    expect(host.getPlayerSlots()[1].kind.type).toBe("JoinedHuman");
    const lostSetup = join(credential);
    await lostSetup.guest.initialize();
    await vi.waitFor(() => expect(roomFull).toHaveBeenCalledTimes(2));
    expect(firstWaitingSeat).not.toHaveBeenCalled();
    expect(updateBroker).toHaveBeenLastCalledWith("broker-test", 2, 2, []);
    lostSetup.pair.host.other = undefined;
    await host.startPregameGame();
    expect(await lostSetup.pair.host.getSentMessages()).toContainEqual(expect.objectContaining({
      type: "game_setup", assignedPlayerId: 1, playerToken: admitted?.playerTokens[1],
    }));
    expect(await loadP2PSession(gameId)).toBeNull();

    const session = await gamePersistence.loadP2PHostSession(gameId);
    const state = await gamePersistence.loadGameStrict(gameId);
    expect(session?.gameStarted).toBe(true);
    if (!session || !state) throw new Error("Missing committed engine checkpoint");
    // Premier recovers against the running engine. Sealed independently
    // reloads the host and claims the same durable engine checkpoint first.
    if (kind === "Sealed") {
      lostSetup.pair.host.close();
      lostSetup.guest.dispose();
      savedResume = { session, state };
      host.dispose();
      host = openHost(savedResume);
      await host.initialize();
    }

    const ownerIdentity = {
      hostPeerId: `pod-coordinator-${kind}`, roomCode: "ABCDE",
      displayName: "Seat 3", capabilityId: crypto.randomUUID(),
    };
    await draftPersistence.saveDraftGuestSession(ownerIdentity.hostPeerId, {
      ...ownerIdentity, draftCode: guestLaunch.binding.podId, draftToken: crypto.randomUUID(), seatIndex: 3,
    });
    await draftPersistence.saveActiveDraftGuest(ownerIdentity);
    const owner = await draftPersistence.loadDraftGuestSession(ownerIdentity.hostPeerId, ownerIdentity);
    if (!owner) throw new Error("Missing private draft guest capability");
    await draftPersistence.saveDraftRoomLaunch(owner, gameId, guestLaunch);
    const tokenKey = `${owner.capabilityId}:${gameId}:${guestLaunch.roomAdmission!.binding.lifetime}`;
    const recoveredPair = connectPair(accept, hostPeerId, peer.id);
    const dial = vi.spyOn(connection, "joinRoom").mockResolvedValue({
      conn: recoveredPair.guest, peer, closeConn: () => recoveredPair.guest.close(), destroyPeer: () => {},
    });
    const store = useMultiplayerDraftStore.getState();
    const signal = new AbortController().signal;
    await draftPersistence.saveActiveDraftGuest({ ...ownerIdentity, capabilityId: crypto.randomUUID() });
    expect(await store.recoverDraftMatch(gameId, signal)).toEqual({ status: "unavailable" });
    expect(dial).not.toHaveBeenCalled();
    await draftPersistence.saveActiveDraftGuest(ownerIdentity);
    const loadLaunch = draftPersistence.loadDraftRoomLaunch;
    const staleRead = vi.spyOn(draftPersistence, "loadDraftRoomLaunch").mockImplementationOnce(async (...args) => {
      const launch = await loadLaunch(...args);
      store.reset();
      return launch;
    });
    expect(await store.recoverDraftMatch(gameId, signal)).toEqual({ status: "unavailable" });
    expect(staleRead).toHaveBeenCalledOnce();
    expect(dial).not.toHaveBeenCalled();
    let releaseTokenWrite!: () => void;
    const tokenWriteGate = new Promise<void>((resolve) => { releaseTokenWrite = resolve; });
    const saveToken = p2pSession.saveP2PSessionStrict;
    const tokenWrite = vi.spyOn(p2pSession, "saveP2PSessionStrict").mockImplementationOnce(async (key, data) => {
      await tokenWriteGate;
      await saveToken(key, data);
    });
    const recovery = store.recoverDraftMatch(gameId, signal);
    try {
      await vi.waitFor(() => expect(tokenWrite).toHaveBeenCalledWith(tokenKey, expect.objectContaining({
        playerId: 1, playerToken: admitted?.playerTokens[1],
      })), { timeout: 8_000 });
      expect(useMultiplayerDraftStore.getState().matchAdapter).toBeNull();
      expect(await loadP2PSession(tokenKey)).toBeNull();
    } finally {
      releaseTokenWrite();
    }
    expect(await recovery).toEqual({ status: "started", gameId });
    expect(dial).toHaveBeenCalledExactlyOnceWith(endpoint.roomId, expect.any(AbortSignal));
    expect(useMultiplayerDraftStore.getState().matchPairing?.localSeat).toBe(3);
    expect(await store.recoverDraftMatch("draft-match-different", signal)).toEqual({ status: "unavailable" });
    expect(useMultiplayerDraftStore.getState().matchPairing?.matchId).toBe(guestLaunch.matchId);
    expect(dial).toHaveBeenCalledTimes(1);
    expect(await recoveredPair.host.getSentMessages()).toContainEqual(expect.objectContaining({
      type: "game_setup", assignedPlayerId: 1, playerToken: admitted?.playerTokens[1],
    }));
    const token = await loadP2PSession(tokenKey);
    expect(token?.playerToken).toBe(admitted?.playerTokens[1]);
    expect(initHost).toHaveBeenCalledOnce();
    expect(lostSetup.pair.host.open).toBe(false);
    await vi.waitFor(async () => expect(
      await (recoveredPair.guest as unknown as FakeDataConnection).getSentMessages(),
    ).toContainEqual(expect.objectContaining({ type: "state_ack" })));
    expect((await gamePersistence.loadP2PHostSession(gameId))?.draftRoom?.tokenAuthenticated).toBeUndefined();
    recoveredPair.host.close();
    store.reset();

    const tokenPair = connectPair(accept, hostPeerId, peer.id);
    dial.mockResolvedValue({
      conn: tokenPair.guest, peer, closeConn: () => tokenPair.guest.close(), destroyPeer: () => {},
    });
    expect(await store.recoverDraftMatch(gameId, signal)).toEqual({ status: "started", gameId });
    const guest = useMultiplayerDraftStore.getState().matchAdapter as P2PGuestAdapter;
    expect(await tokenPair.host.getSentMessages()).toContainEqual(expect.objectContaining({
      type: "reconnect_ack", assignedPlayerId: 1,
    }));
    expect((await gamePersistence.loadP2PHostSession(gameId))?.draftRoom?.tokenAuthenticated).toBe(true);
    const stale = join(credential);
    await stale.guest.initialize();
    await vi.waitFor(async () => expect(await stale.pair.host.getSentMessages()).toContainEqual(
      expect.objectContaining({ type: "kick", reason: "Invalid draft room credential" }),
    ));

    const waiting = (await host.getState()).waiting_for;
    if (waiting.type !== "ChooseStartingPlayer") throw new Error("expected starting-player choice");
    const action: GameAction = { type: "ChooseStartingPlayer", data: { player: 0 } };
    // The guest has to get the new state from the normal delivery: the redelivery sweep would heal a frame
    // the host skipped within seconds, and the wait below is long enough for that.
    vi.spyOn(host as unknown as { queueLaggingRedeliveries(): void }, "queueLaggingRedeliveries")
      .mockImplementation(() => {});
    await (waiting.data.player === 0 ? host.submitAction(action, 0) : guest.submitAction(action, 1));

    const wasm = (host as unknown as { wasm: WasmAdapter }).wasm;
    const hostView = await wasm.getViewerSnapshot(0);
    expect(hostView.actions.some((candidate) => candidate.type === "MulliganDecision")).toBe(true);
    const authoritative = JSON.parse(await wasm.exportPersistenceState()).state as GameState;
    const ratIds = authoritative.players.map((player) => {
      const inventory = [...player.hand, ...player.library].map((id) => authoritative.objects[id]);
      expect(inventory.filter((card) => card.name === "Forest")).toHaveLength(kind === "Sealed" ? 1_000 : 39);
      expect(inventory).toContainEqual(expect.objectContaining({
        name: "Forest", printing: expect.objectContaining(virtualForestPrinting),
      }));
      const chosen = inventory.filter((card) => card.name === ratName).map((card) => card.id);
      expect(chosen).toHaveLength(1);
      const loaded = authoritative.objects[chosen[0]];
      const expected = { ...ratPrinting, resolved_finish: foilFinish };
      expect(loaded.printing).toMatchObject(expected);
      expect(loaded).toHaveProperty("base_printing", expect.objectContaining(expected));
      return chosen[0];
    });

    function assertHidden(state: GameState, id: number) {
      expect(state.objects[id]?.name).toBe("Hidden Card");
      expect(state.objects[id]).not.toHaveProperty("printing");
      expect(state.objects[id]).not.toHaveProperty("base_printing");
    }
    assertHidden(hostView.state, ratIds[1]);
    await vi.waitFor(async () => {
      const state = await guest.getState();
      expect(state.waiting_for.type).toBe("MulliganDecision");
      assertHidden(state, ratIds[0]);
    // A Sealed state holds two 1,000-card libraries, and on a busy host it takes more than the default second.
    }, { timeout: 8_000 });
    if (kind === "Premier") {
      const failure = vi.fn();
      guest.onEvent(failure);
      await (tokenPair.guest as unknown as FakeDataConnection).simulateData({
        type: "reconnect_rejected", reason: "Reconnect already in progress",
      });
      expect(failure).toHaveBeenCalledWith(expect.objectContaining({ type: "reconnectFailed" }));
      expect(await loadP2PSession(tokenKey)).toMatchObject({ playerToken: admitted?.playerTokens[1] });
      expect(await draftPersistence.loadDraftRoomLaunch(owner, gameId)).toEqual(guestLaunch);
    }
    useMultiplayerDraftStore.setState({ matchPairing: hostLaunch });
    await useMultiplayerDraftStore.getState().reportActiveMatchGameResult(1);
    expect(await draftPersistence.loadDraftSettlementOutbox(hostLaunch.binding)).toMatchObject({ winnerSeat: 3 });
    await draftPersistence.clearDraftSettlementOutbox(hostLaunch.binding);
    if (kind === "Sealed") {
      const currentSession = await gamePersistence.loadP2PHostSessionStrict(gameId);
      const currentState = await gamePersistence.loadGameStrict(gameId);
      if (!currentSession?.draftRoom || !currentState) throw new Error("Expected committed draft room");
      const { tokenAuthenticated: _authenticated, ...staleAdmission } = currentSession.draftRoom;
      const staleSession = { ...currentSession, draftRoom: staleAdmission };
      await gamePersistence.saveDraftRoomHostStrict(staleSession, () => true);
      expect((await gamePersistence.loadP2PHostSession(gameId))?.draftRoom?.tokenAuthenticated).toBe(true);
      host.dispose();
      host = openHost({ session: staleSession, state: currentState });
      await host.initialize();
      const refused = join(credential);
      const setup = refused.guest.initializeGame();
      void setup.catch(() => {});
      await refused.guest.initialize();
      await expect(setup).rejects.toThrow("Invalid draft room credential");
      store.reset();
      expect(await draftPersistence.loadDraftRoomLaunch(owner, gameId)).toEqual(guestLaunch);
      expect(await loadP2PSession(tokenKey)).toMatchObject({ playerToken: token?.playerToken });
    }
    await host.terminateGame();
    expect((await gamePersistence.loadP2PHostSession(gameId))?.draftRoom?.closed).toBe(true);
    if (kind === "Sealed") {
      // The retained guest missed the farewell on its dropped connection.
      // Re-enter through the store so the definitive wire response must
      // clear both pieces of recovery state.
      const saved = await gamePersistence.loadP2PHostSessionStrict(gameId);
      if (!saved?.draftRoom) throw new Error("Expected the closed room's recovery deadline");
      const { recoverUntil } = saved.draftRoom;
      const proofMargin = connection.RECONNECT_DIAL_TIMEOUT_MS / 3;
      vi.useFakeTimers({ toFake: ["Date", "performance", "setTimeout", "clearTimeout"] });
      if (timing === "proof across recovery expiry") {
        // Keep the guest token live: its recovery clock starts after the
        // host first set the room deadline.
        const retained = await loadP2PSession(tokenKey);
        if (!retained) throw new Error("Expected the returning guest token");
        vi.setSystemTime(recoverUntil - 2 * connection.RECONNECT_DIAL_TIMEOUT_MS);
        await p2pSession.saveP2PSessionStrict(tokenKey, retained);
        expect(await draftPersistence.loadDraftRoomLaunch(owner, gameId)).toEqual(guestLaunch);
      }
      host = openHost();
      const oldAccept = accept;
      await host.initialize();
      expect(accept).not.toBe(oldAccept);
      const release = vi.fn(() => host.dispose());
      const delivery = host.waitForDraftRoomCloseDelivery().then(release);
      if (timing === "late reconnect") {
        await vi.advanceTimersByTimeAsync(60_000);
      } else if (timing === "proof across old cutoff") {
        await vi.advanceTimersByTimeAsync(connection.RECONNECT_DIAL_TIMEOUT_MS - proofMargin);
      } else if (timing === "proof across recovery expiry") {
        await vi.advanceTimersByTimeAsync(recoverUntil - Date.now() - proofMargin);
      }
      const arrangeDial = () => {
        const pair = connectPair(accept, hostPeerId, peer.id);
        dial.mockResolvedValue({
          conn: pair.guest, peer, closeConn: () => pair.guest.close(), destroyPeer: () => {},
        });
        return pair;
      };
      if (timing === "lost accepted close") {
        const lost = arrangeDial();
        const drop = vi.fn((msg: P2PMessage) => msg.type === "reconnect_rejected" && msg.roomClosed === true);
        lost.host.dropFrame = drop;
        const abortLostAttempt = new AbortController();
        const lostAttempt = store.recoverDraftMatch(gameId, abortLostAttempt.signal);
        try {
          await vi.waitFor(() => expect(drop).toHaveBeenCalledWith(expect.objectContaining({
            type: "reconnect_rejected", roomClosed: true,
          })));
          lost.host.close();
        } finally {
          abortLostAttempt.abort();
          await lostAttempt;
        }
        expect(await draftPersistence.loadDraftRoomLaunch(owner, gameId)).toEqual(guestLaunch);
        expect(await loadP2PSession(tokenKey)).toMatchObject({ playerToken: expect.any(String) });
        expect(release).not.toHaveBeenCalled();
      }
      const returning = arrangeDial();
      const late = timing === "proof across recovery expiry" ? connectPair(accept, hostPeerId, peer.id) : undefined;
      if (late) expect(late.host.open).toBe(true);
      let resumeProof: (() => void) | undefined;
      const pausesProof = timing === "proof across old cutoff" || timing === "proof across recovery expiry";
      const createProof = draftProtocol.draftRoomHostProof;
      const proof = pausesProof ? vi.spyOn(draftProtocol, "draftRoomHostProof").mockImplementationOnce(async (...args) => {
        await new Promise<void>((resolve) => { resumeProof = resolve; });
        return createProof(...args);
      }) : undefined;
      const recoveryAbort = new AbortController();
      const recovery = store.recoverDraftMatch(gameId, recoveryAbort.signal);
      try {
        if (proof) {
          await vi.waitFor(() => expect(proof).toHaveBeenCalledOnce());
          await vi.advanceTimersByTimeAsync(proofMargin);
        }
        if (timing !== "prompt") expect(release).not.toHaveBeenCalled();
        if (timing === "proof across recovery expiry") {
          if (!late) throw new Error("Expected an already-open challenger");
          await late.host.simulateData({ type: "draft_room_challenge", challenge: crypto.randomUUID() });
          expect(await late.host.getSentMessages()).not.toContainEqual(expect.objectContaining({
            type: "draft_room_proof",
          }));
          expect(await late.host.getSentMessages()).not.toContainEqual(expect.objectContaining({ roomClosed: true }));
          expect(late.host.open).toBe(false);
          late.guest.close();
          const expired = connectPair(accept, hostPeerId, peer.id);
          expect(expired.host.open).toBe(false);
          expired.guest.close();
        }
      } catch (error) {
        recoveryAbort.abort();
        await recovery;
        throw error;
      } finally {
        resumeProof?.();
      }
      expect(await recovery).toEqual({ status: "unavailable" });
      expect(await returning.host.getSentMessages()).toContainEqual(expect.objectContaining({
        type: "reconnect_rejected", roomClosed: true,
      }));
      await vi.waitFor(async () => {
        expect(await draftPersistence.loadDraftRoomLaunch(owner, gameId)).toBeNull();
        expect(await loadP2PSession(tokenKey)).toBeNull();
      });
      expect(useMultiplayerDraftStore.getState().matchAdapter).toBeNull();
      returning.host.close();
      await vi.advanceTimersByTimeAsync(Math.max(0, recoverUntil - Date.now()) + 1);
      await delivery;
      expect(release).toHaveBeenCalledOnce();
    }
    await clearP2PSession(tokenKey);
  } finally {
    vi.useRealTimers();
    useMultiplayerDraftStore.getState().reset();
    await draftPersistence.clearActiveDraftGuest();
    for (const guest of guests) guest.dispose();
    host.dispose();
    await gamePersistence.clearP2PHostSession(gameId);
    await gamePersistence.clearGame(gameId);
    await clearP2PSession(gameId);
  }
}, 45_000);

it.each([
  "returns to the pod", "unmounts while recovery is pending", "resets after pod entry",
  "keeps the next match after guest pod entry", "keeps the next match after offline guest pod entry",
  "keeps the next match after host pod entry", "keeps the next match after native pod entry",
  "expires without a pod visit", "expires after an on-time proof without a pod visit",
  "shows departure received by the game route during lazy loading",
  "shows departure received during the blocked room read",
  "opens the restored board after a post-ACK coordinator departure",
  "opens the restored board after departure queued behind the reconnect ACK",
  "answers the opponent after departure queued behind the reconnect ACK",
  "shows departure received before the game route reconnect ACK for a closed room",
  "returns home on departure before the game route reconnect ACK for an open room",
  "shows departure received by the destination after responder expiry",
  "shows retryable recovery when the host departs inside the route gap",
  "retires an initially revoked destination seat",
  "retires an established destination seat after revocation",
  "redials after an established NoReconnectWindow refusal",
  "shows completed standings from the reconnect ACK and answers the opponent",
  "settles an opponent concession before the open room runtime installs",
  "clears the departed room after acknowledged standings exit",
  "clears the departed room when host departure acknowledges standings exit",
  "clears the departed room on departure during the standings guest read",
  "clears the departed room on departure during overlapping standings exits",
  "clears the departed room when leaving again from the departure screen",
  "keeps room recovery after a failed standings exit",
  "retries standings exit after a pre-send disconnect and a Leave ACK timeout",
  "clears the departed room on departure during the standings room read",
  "keeps the recovered pod while its lazy route loads past responder expiry",
  "refuses the recovered seat after its original coordinator grace expires",
  "answers the opponent after abandoning the lazy pod route before expiry",
  "answers the opponent after leaving an unrelated pod",
  "keeps the recovered pod when Back requests the lazy redirect again",
  "keeps the recovered pod when Back returns directly from Home",
] as const)(
  "cold reserved match recovery as a pod guest %s", async (scenario) => {
    vi.stubGlobal("Worker", class {
      constructor() { throw new Error("force the production main-thread fallback"); }
    });
    vi.stubGlobal("fetch", vi.fn(async (input: RequestInfo | URL) =>
      String(input) === "/card-data.json" ? new Response(cardDatabaseJson) : new Response(null, { status: 404 })));
    const draftBytes = await readFile(resolve(__dirname, "../../wasm/draft_wasm_bg.wasm"));
    await initDraft({ module_or_path: await WebAssembly.compile(draftBytes) });
    const graceExpiredBeforeEntry = scenario === "refuses the recovered seat after its original coordinator grace expires";
    const peer = {
      id: graceExpiredBeforeEntry ? connection.peerIdForRoom("ABCDE") : "cold-recovery-coordinator", on() { return this; }, off() { return this; }, destroy() {},
    } as unknown as TransportPeer;
    const { hostLaunch, guestLaunch, matchHostView, pod } = await freezeRatsPairing("Premier", peer);
    const admission = guestLaunch.roomAdmission!;
    const roomCode = admission.binding.hostEndpoint!.roomId;
    const hostPeerId = connection.peerIdForRoom(roomCode);
    const gameId = draftPersistence.draftMatchGameId(guestLaunch);
    let accept!: (conn: TransportConnection) => void;
    const host = new P2PHostAdapter(hostLaunch.deckPayload, peer, (handler) => {
      accept = handler;
      return () => {};
    }, 2, FORMAT_DEFAULTS.Limited, hostLaunch.matchConfig, undefined, undefined, false, undefined,
    { gameId, roomCode: hostLaunch.matchRoomCode }, undefined, undefined, hostLaunch.roomAdmission);
    const store = useMultiplayerDraftStore.getState();
    store.reset();
    const realCoordinator = graceExpiredBeforeEntry || scenario === "keeps the recovered pod while its lazy route loads past responder expiry"
      || scenario === "shows retryable recovery when the host departs inside the route gap";
    const coordinator = pod as unknown as {
      seatTokens: Map<number, string>;
      handleNewConnection: (conn: TransportConnection) => void;
      scheduleReconnectGrace: (seat: number, deadline: number) => void;
    };
    const firstPodPair = realCoordinator
      ? connectPair((conn) => coordinator.handleNewConnection(conn), peer.id) : undefined;
    const podLink = (firstPodPair?.guest as unknown as LinkedConnection | undefined) ?? new FakeDataConnection();
    const sendPodFrame = vi.spyOn(podLink, "send");
    if (!realCoordinator) sendPodFrame.mockImplementation(() => {});
    const destroyPod = vi.fn(() => {
      podLink.close();
      firstPodPair?.host.close();
    });
    const destroyMatch = vi.fn();
    const subscribeMatch = vi.fn((handler: typeof accept) => {
      accept = handler;
      return () => { accept = (conn) => conn.close(); };
    });
    let firstGuest: P2PGuestAdapter | undefined;
    let page: RenderResult | undefined;
    let tokenKey: string | undefined;
    let unblockRead: (() => void) | undefined;
    let unblockSnapshot: (() => void) | undefined;
    let unblockAckWrite: (() => void) | undefined;
    const proofWindow = connection.RECONNECT_DIAL_TIMEOUT_MS;
    const proofMargin = proofWindow / 3;
    const hostLeftBeforeEntry = scenario === "shows departure received by the game route during lazy loading";
    const hostLeftWithOpenRoom = scenario === "returns home on departure before the game route reconnect ACK for an open room";
    const hostLeftBeforeAck = hostLeftWithOpenRoom
      || scenario === "shows departure received before the game route reconnect ACK for a closed room";
    const opensAfterDeparture = scenario === "opens the restored board after a post-ACK coordinator departure";
    const opensAfterQueuedDeparture = scenario === "opens the restored board after departure queued behind the reconnect ACK";
    const closesAfterQueuedDeparture = scenario === "answers the opponent after departure queued behind the reconnect ACK";
    const queuesDepartureBehindAck = opensAfterQueuedDeparture || closesAfterQueuedDeparture;
    const hostLeftDuringRead = scenario === "shows departure received during the blocked room read";
    const hostLeftAfterExpiry = scenario === "shows departure received by the destination after responder expiry";
    const departsInGap = scenario === "shows retryable recovery when the host departs inside the route gap";
    const initiallyRevoked = scenario === "retires an initially revoked destination seat";
    const establishedRevoked = scenario === "retires an established destination seat after revocation";
    const retriesAfterExpiry = scenario === "redials after an established NoReconnectWindow refusal";
    const holdsProof = hostLeftBeforeEntry || scenario === "expires after an on-time proof without a pod visit";
    const departureAcknowledgesLeave = scenario === "clears the departed room when host departure acknowledges standings exit";
    const leavesDuringGuestRead = scenario === "clears the departed room on departure during the standings guest read";
    const repeatsStandingsExit = scenario === "clears the departed room on departure during overlapping standings exits";
    const exitsFromDeparture = scenario === "clears the departed room when leaving again from the departure screen";
    const failedStandingsExit = scenario === "keeps room recovery after a failed standings exit";
    const disconnectsDuringLeaveRead = scenario === "retries standings exit after a pre-send disconnect and a Leave ACK timeout";
    const leavesDuringRoomRead = repeatsStandingsExit || exitsFromDeparture || disconnectsDuringLeaveRead
      || scenario === "clears the departed room on departure during the standings room read";
    const leavesStandings = leavesDuringGuestRead || leavesDuringRoomRead || departureAcknowledgesLeave
      || failedStandingsExit || scenario === "clears the departed room after acknowledged standings exit";
    const completesBeforeEntry = leavesStandings || scenario === "shows completed standings from the reconnect ACK and answers the opponent";
    const concedesBeforeInstall = scenario === "settles an opponent concession before the open room runtime installs";
    const returnsFromHome = scenario === "keeps the recovered pod when Back returns directly from Home";
    const returnsViaBack = returnsFromHome || scenario === "keeps the recovered pod when Back requests the lazy redirect again";
    const delayedEntry = graceExpiredBeforeEntry || returnsViaBack || scenario === "keeps the recovered pod while its lazy route loads past responder expiry";
    const offlineEntry = scenario === "keeps the next match after offline guest pod entry";
    const explicitEntry = offlineEntry || scenario === "keeps the next match after guest pod entry" ? "guest"
      : scenario === "keeps the next match after host pod entry" ? "host"
      : scenario === "keeps the next match after native pod entry" ? "native"
      : null;
    const { browserOnline } = useConnectivityStore.getState();
    const abandonsLazyEntry = scenario === "expires without a pod visit";
    const leavesUnrelatedPod = scenario === "answers the opponent after leaving an unrelated pod";
    const abandonsBeforeExpiry = leavesUnrelatedPod || scenario === "answers the opponent after abandoning the lazy pod route before expiry";
    const competingHost = graceExpiredBeforeEntry || scenario === "keeps the recovered pod while its lazy route loads past responder expiry";
    const otherPodId = "competing-saved-host";
    const skipsPodPage = holdsProof && !hostLeftBeforeEntry;
    const lazyEntry = delayedEntry || abandonsLazyEntry || abandonsBeforeExpiry || hostLeftBeforeEntry
      || hostLeftAfterExpiry || departsInGap || initiallyRevoked;
    try {
      await host.initialize();
      const first = connectPair(accept, hostPeerId, peer.id);
      firstGuest = new P2PGuestAdapter({ player: guestLaunch.localDeck }, peer, hostPeerId, first.guest,
        undefined, undefined, admission.credential, gameId, undefined, false,
        { playerId: 1, binding: admission.binding });
      const full = vi.fn();
      host.onEvent(full);
      const setup = firstGuest.initializeGame();
      void setup.catch(() => {});
      await firstGuest.initialize();
      await vi.waitFor(() => expect(full).toHaveBeenCalledWith(expect.objectContaining({ type: "roomFull" })));
      await host.startPregameGame();
      await setup;
      const token = await loadP2PSession(gameId);
      if (!token) throw new Error("Expected the opponent's retained game token");
      first.host.close();
      firstGuest.dispose();
      const leavesRoomOpen = concedesBeforeInstall || hostLeftWithOpenRoom || opensAfterDeparture || opensAfterQueuedDeparture;
      if (leavesRoomOpen) host.dispose();
      else await host.terminateGame();
      const saved = await gamePersistence.loadP2PHostSessionStrict(gameId);
      if (!saved?.draftRoom) throw new Error("Expected the room's recovery deadline");
      expect(saved.draftRoom.closed === true).toBe(!leavesRoomOpen);
      const { recoverUntil } = saved.draftRoom;
      const coordinatorDeadline = recoverUntil + 2 * proofWindow;

      const retainSeat = async (launch: typeof hostLaunch | typeof guestLaunch) => {
        const identity = {
          hostPeerId: peer.id, roomCode: "ABCDE",
          displayName: `Seat ${launch.localSeat}`, capabilityId: crypto.randomUUID(),
        };
        await draftPersistence.saveDraftGuestSession(identity.hostPeerId, {
          ...identity, draftCode: launch.binding.podId, draftToken: crypto.randomUUID(), seatIndex: launch.localSeat,
        });
        await draftPersistence.saveActiveDraftGuest(identity);
        const owner = await draftPersistence.loadDraftGuestSession(identity.hostPeerId, identity);
        if (!owner) throw new Error("Expected the private pod capability");
        await draftPersistence.saveDraftRoomLaunch(owner, gameId, launch);
        return owner;
      };
      if (competingHost) {
        const otherHost = vi.spyOn(connection, "hostRoom").mockImplementation(async () => ({
          peer: { ...peer, id: "other-pod" }, peerId: "other-pod",
          roomCode: "FGHJK", onGuestConnected: () => () => {}, destroy: () => {},
        }));
        expect(await store.hostDraft({
          poolInput: ratPools.Premier, kind: "Premier", podSize: 4, hostDisplayName: "Competing host",
          tournamentFormat: "Swiss", podPolicy: "Competitive", persistenceId: otherPodId,
        })).toEqual({ status: "opened" });
        await store.leave(true);
        expect(draftPersistence.loadActiveDraftPod()).toMatchObject({ id: otherPodId });
        expect(await draftPersistence.loadDraftHostSession(otherPodId)).toMatchObject({ type: "admitted" });
        otherHost.mockClear();
      }
      const matchHost = await retainSeat(hostLaunch);
      expect(matchHost.seatIndex).toBe(2);
      const dial = vi.spyOn(connection, "joinRoom").mockResolvedValueOnce({
        conn: Object.assign(podLink, { peer: peer.id }) as unknown as TransportConnection,
        peer, closeConn: () => podLink.close(), destroyPeer: destroyPod,
      });
      const destinationPair = realCoordinator && !departsInGap && !graceExpiredBeforeEntry
        ? connectPair((conn) => coordinator.handleNewConnection(conn), peer.id) : undefined;
      const destinationLink = (destinationPair?.guest as unknown as LinkedConnection | undefined) ?? new FakeDataConnection();
      const sendDestinationFrame = vi.spyOn(destinationLink, "send");
      if (!destinationPair) sendDestinationFrame.mockImplementation(() => {});
      const destroyDestination = vi.fn(() => {
        destinationLink.close();
        destinationPair?.host.close();
      });
      const destinationConnection = {
        conn: Object.assign(destinationLink, { peer: peer.id }) as unknown as TransportConnection,
        peer: leavesStandings ? { ...peer, destroy: destroyDestination } : peer,
        closeConn: () => destinationLink.close(), destroyPeer: destroyDestination,
      };
      if (!departsInGap && !abandonsBeforeExpiry && !graceExpiredBeforeEntry
        && !hostLeftDuringRead && !queuesDepartureBehindAck) {
        dial.mockResolvedValueOnce(destinationConnection);
      }
      const openMatch = vi.spyOn(connection, "hostRoom").mockResolvedValueOnce({
        peer: { ...peer, destroy: destroyMatch },
        peerId: hostPeerId, roomCode, onGuestConnected: subscribeMatch, destroy: destroyMatch,
      });
      const read = gamePersistence.loadDraftRoomHostSessionStrict;
      const pendingRead = new Promise<void>((resolve) => { unblockRead = resolve; });
      const readClosure = vi.spyOn(gamePersistence, "loadDraftRoomHostSessionStrict").mockImplementationOnce(async (id) => {
        const row = await read(id);
        await pendingRead;
        return row;
      });
      const { GamePage } = await import("../../pages/GamePage");
      const loadPodPage = () => import("../../pages/DraftPodPage");
      const eagerPodPage = lazyEntry ? null : (await loadPodPage()).DraftPodPage;
      let loadDestination!: () => void;
      const destinationReady = new Promise<void>((resolve) => { loadDestination = resolve; });
      const loadLazyPodPage = vi.fn(async () => {
        await destinationReady;
        return { default: (await loadPodPage()).DraftPodPage };
      });
      const DraftPodPage = eagerPodPage ?? lazy(loadLazyPodPage);
      function BackDuringRedirect() {
        const navigate = useNavigate();
        const location = useLocation();
        return createElement("button", {
          "data-location-key": location.key,
          "data-pathname": location.pathname,
          onClick: () => { void navigate(-1); },
        }, "Browser Back");
      }
      vi.useFakeTimers({ toFake: ["Date", "performance", "setTimeout", "clearTimeout"] });
      vi.setSystemTime(recoverUntil - 2 * proofWindow);
      if (realCoordinator) {
        coordinator.seatTokens.set(matchHost.seatIndex, matchHost.draftToken);
        coordinator.scheduleReconnectGrace(matchHost.seatIndex, coordinatorDeadline);
      }
      page = render(createElement(MemoryRouter, { initialEntries: ["/", `/game/${gameId}?mode=draft-match`] },
        createElement(Link, { to: "/" }, "Go home"),
        createElement(BackDuringRedirect),
        createElement(function BackToLanding() {
          const navigate = useNavigate();
          return createElement("button", { onClick: () => { void navigate(-2); } }, "Browser Back to landing");
        }),
        createElement(Suspense, { fallback: "Loading destination" },
          createElement(Routes, {},
            createElement(Route, { path: "/game/:id", element: createElement(GamePage) }),
            createElement(Route, {
              path: "/draft-pod",
              element: createElement("div", { "data-testid": "pod-route" },
                skipsPodPage || explicitEntry ? null : hostLeftBeforeEntry ? createElement(DraftPodPage)
                  : createElement(Suspense, { fallback: "Loading pod page" }, createElement(DraftPodPage))),
            }),
            createElement(Route, { path: "/", element: createElement(Link, { to: "/draft-pod" }, "Pod Draft") }),
          ),
        ),
      ));
      const reconnect = await vi.waitFor(async () => {
        expect(sendPodFrame).toHaveBeenCalledOnce();
        const [bytes] = sendPodFrame.mock.calls[0];
        if (!(bytes instanceof Uint8Array)) throw new Error("Expected a draft wire frame");
        return draftProtocol.decodeDraftWireMessage(bytes);
      });
      expect(reconnect).toMatchObject({ type: "draft_reconnect", draftToken: matchHost.draftToken });
      const sendHostLeft = async (link: FakeDataConnection) => {
        await act(async () => {
          await link.simulateData(await draftProtocol.encodeDraftWireMessage({
            type: "draft_host_left", reason: "The coordinator ended the draft",
          }));
        });
      };
      if (hostLeftBeforeAck) {
        expect(podLink.open).toBe(true);
        expect(destroyPod).not.toHaveBeenCalled();
        expect(useMultiplayerDraftStore.getState()).toMatchObject({ phase: "connecting", seatIndex: null });
        await sendHostLeft(podLink);
        unblockRead?.();
        await vi.waitFor(() => expect(page!.getByRole("button", { name: "Browser Back" })).toHaveAttribute(
          "data-pathname", hostLeftWithOpenRoom ? "/" : "/draft-pod",
        ));
        if (hostLeftWithOpenRoom) expect(page.queryByText("Host left the draft")).not.toBeInTheDocument();
        else expect(page.getByText("Host left the draft")).toBeInTheDocument();
        expect(destroyPod).toHaveBeenCalledOnce();
        expect(dial).toHaveBeenCalledOnce();
        expect(openMatch).not.toHaveBeenCalled();
        return;
      }
      if (!realCoordinator) {
        const ack = await draftProtocol.encodeDraftWireMessage({
          type: "draft_reconnect_ack", draftProtocolVersion: draftProtocol.DRAFT_PROTOCOL_VERSION,
          seatIndex: matchHost.seatIndex, draftCode: matchHost.draftCode,
          view: completesBeforeEntry ? { ...matchHostView, status: "Complete" } : matchHostView, workspaceState: null,
        });
        if (queuesDepartureBehindAck) {
          const saveGuest = draftPersistence.saveDraftGuestSession;
          const ackWriteGate = new Promise<void>((resolve) => { unblockAckWrite = resolve; });
          const saveAck = vi.spyOn(draftPersistence, "saveDraftGuestSession").mockImplementationOnce(async (...args) => {
            await ackWriteGate;
            return saveGuest(...args);
          });
          const departure = await draftProtocol.encodeDraftWireMessage({
            type: "draft_host_left", reason: "The coordinator ended the draft",
          });
          expect(departure[0]).toBe(0);
          const committingAck = podLink.simulateData(ack);
          await vi.waitFor(() => expect(saveAck).toHaveBeenCalledExactlyOnceWith(
            matchHost.hostPeerId, expect.objectContaining({ draftToken: matchHost.draftToken, seatIndex: 2 }),
          ));
          const departing = podLink.simulateData(departure);
          expect(useMultiplayerDraftStore.getState()).toMatchObject({ phase: "connecting", seatIndex: null });
          expect(openMatch).not.toHaveBeenCalled();
          expect(destroyPod).not.toHaveBeenCalled();
          await act(async () => {
            unblockAckWrite?.();
            await Promise.all([committingAck, departing]);
          });
          saveAck.mockRestore();
        } else {
          await podLink.simulateData(ack);
        }
      }
      if (!queuesDepartureBehindAck) {
        await vi.waitFor(() => expect(readClosure).toHaveBeenCalledExactlyOnceWith(gameId));
        expect(useMultiplayerDraftStore.getState()).toMatchObject({ role: "guest", seatIndex: 2 });
        expect(subscribeMatch).not.toHaveBeenCalled();
      }
      const expectOpponentClosure = async () => {
        const opponent = await retainSeat(guestLaunch);
        tokenKey = `${opponent.capabilityId}:${gameId}:${admission.binding.lifetime}`;
        await p2pSession.saveP2PSessionStrict(tokenKey, token);
        expect(await loadP2PSession(tokenKey)).toMatchObject({ playerToken: token.playerToken });
        expect(await draftPersistence.loadDraftRoomLaunch(opponent, gameId)).toEqual(guestLaunch);

        // Give the returning player a separate tab's in-memory pod lifecycle.
        const opponentStoreModule = "../../stores/multiplayerDraftStore.ts?returningOpponent";
        const { useMultiplayerDraftStore: opponentStore }: typeof import("../../stores/multiplayerDraftStore") =
          await import(/* @vite-ignore */ opponentStoreModule);
        expect(opponentStore).not.toBe(useMultiplayerDraftStore);
        expect(Date.now()).toBeLessThan(recoverUntil);
        const returning = connectPair(accept, hostPeerId, peer.id);
        dial.mockResolvedValueOnce({
          conn: returning.guest, peer, closeConn: () => returning.guest.close(), destroyPeer: () => {},
        });
        try {
          expect(returning.host.open).toBe(true);
          expect(await opponentStore.getState().recoverDraftMatch(gameId, new AbortController().signal))
            .toEqual({ status: "unavailable" });
          expect(await returning.host.getSentMessages()).toContainEqual(expect.objectContaining({
            type: "reconnect_rejected", roomClosed: true,
          }));
          await vi.waitFor(async () => {
            expect(await draftPersistence.loadDraftRoomLaunch(opponent, gameId)).toBeNull();
            expect(await loadP2PSession(tokenKey!)).toBeNull();
          });
        } finally {
          returning.host.close();
          opponentStore.getState().reset();
        }
      };
      if (hostLeftDuringRead || closesAfterQueuedDeparture) {
        if (hostLeftDuringRead) {
          expect(destroyPod).not.toHaveBeenCalled();
          await sendHostLeft(podLink);
        }
        await vi.waitFor(() => expect(page!.getByText("Host left the draft")).toBeInTheDocument());
        expect(page.getByRole("button", { name: "Browser Back" })).toHaveAttribute("data-pathname", "/draft-pod");
        expect(destroyPod).toHaveBeenCalledOnce();
        expect(dial).toHaveBeenCalledOnce();
        if (hostLeftDuringRead) expect(subscribeMatch).not.toHaveBeenCalled();

        await act(async () => { unblockRead?.(); });
        await vi.waitFor(() => expect(subscribeMatch).toHaveBeenCalledOnce());
        expect(destroyMatch).not.toHaveBeenCalled();
        await expectOpponentClosure();
        expect(destroyPod).toHaveBeenCalledOnce();
        expect(page.getByText("Host left the draft")).toBeInTheDocument();
        return;
      }
      if (opensAfterQueuedDeparture) {
        expect(destroyPod).toHaveBeenCalledOnce();
        await act(async () => { unblockRead?.(); });
        await vi.waitFor(() => expect(page?.getByTestId("table-wash-host")).toBeInTheDocument());
        expect(useGameStore.getState()).toMatchObject({
          gameId, adapter: expect.any(P2PHostAdapter), gameState: { players: expect.anything() },
        });
        expect(page.getByRole("button", { name: "Browser Back" })).toHaveAttribute("data-pathname", `/game/${gameId}`);
        expect(destroyPod).toHaveBeenCalledOnce();
        return;
      }
      if (scenario === "unmounts while recovery is pending") {
        page.unmount();
        page = undefined;
        await vi.waitFor(() => expect(destroyPod).toHaveBeenCalledOnce());
        unblockRead?.();
        await vi.waitFor(() => expect(destroyMatch).toHaveBeenCalledOnce());
        expect(subscribeMatch).not.toHaveBeenCalled();
        expect(useMultiplayerDraftStore.getState()).toMatchObject({ role: null, matchAdapter: null });
        return;
      }

      if (!realCoordinator && !completesBeforeEntry && !concedesBeforeInstall) {
        // Replay the active launch after recovery has begun, as on a live reconnect.
        await podLink.simulateData(await draftProtocol.encodeDraftWireMessage({
          type: "draft_match_start", launch: hostLaunch,
        }));
      }
      if (opensAfterDeparture) {
        const resume = WasmAdapter.prototype.resumeMultiplayerHostState;
        const restoreGate = new Promise<void>((resolve) => { unblockSnapshot = resolve; });
        const restore = vi.spyOn(WasmAdapter.prototype, "resumeMultiplayerHostState")
          .mockImplementationOnce(async function (this: WasmAdapter, ...args) {
            await restoreGate;
            return resume.apply(this, args);
          });
        unblockRead?.();
        await vi.waitFor(() => expect(restore).toHaveBeenCalledOnce());
        expect(useGameStore.getState().gameState).toBeNull();
        await sendHostLeft(podLink);
        expect(destroyPod).toHaveBeenCalledOnce();
        await act(async () => { unblockSnapshot?.(); });
        await vi.waitFor(() => expect(useGameStore.getState()).toMatchObject({
          gameId, adapter: expect.any(P2PHostAdapter), gameState: { players: expect.anything() },
        }));
        await vi.waitFor(() => expect(page?.getByTestId("table-wash-host")).toBeInTheDocument());
        const back = page.getByRole("button", { name: "Browser Back" });
        expect(back).toHaveAttribute("data-pathname", `/game/${gameId}`);
        const adapter = useGameStore.getState().adapter;
        expect(useMultiplayerDraftStore.getState().matchAdapter).toBe(adapter);
        expect(destroyMatch).not.toHaveBeenCalled();
        const ownedAtRelease = vi.fn(() => useMultiplayerDraftStore.getState().matchAdapter);
        destroyMatch.mockImplementationOnce(ownedAtRelease);

        await act(async () => { back.click(); });
        expect(back).toHaveAttribute("data-pathname", "/");
        expect(destroyMatch).toHaveBeenCalledOnce();
        expect(ownedAtRelease).toHaveReturnedWith(adapter);
        expect(useGameStore.getState()).toMatchObject({ gameId: null, adapter: null, gameState: null });
        expect(useMultiplayerDraftStore.getState()).toMatchObject({ phase: "idle", matchAdapter: null });
        store.reset();
        expect(destroyMatch).toHaveBeenCalledOnce();
        expect(destroyPod).toHaveBeenCalledOnce();
        return;
      }
      if (concedesBeforeInstall) {
        const snapshot = P2PHostAdapter.prototype.getSnapshot;
        const snapshotGate = new Promise<void>((resolve) => { unblockSnapshot = resolve; });
        const pendingSnapshot = vi.spyOn(P2PHostAdapter.prototype, "getSnapshot").mockImplementationOnce(async function (this: P2PHostAdapter) {
          const result = await snapshot.call(this);
          await snapshotGate;
          return result;
        });
        unblockRead?.();
        await vi.waitFor(() => expect(pendingSnapshot).toHaveBeenCalledOnce());
        const returning = connectPair(accept, hostPeerId, peer.id);
        firstGuest = new P2PGuestAdapter({ player: guestLaunch.localDeck }, peer, hostPeerId, returning.guest,
          token.playerToken, undefined, admission.credential, gameId, undefined, true,
          { playerId: 1, binding: admission.binding });
        const setup = firstGuest.initializeGame();
        void setup.catch(() => {});
        await firstGuest.initialize();
        await setup;
        expect(await returning.host.getSentMessages()).toContainEqual(expect.objectContaining({ type: "reconnect_ack" }));
        expect(useMultiplayerDraftStore.getState().matchAdapter).toBeNull();

        firstGuest.sendMatchConcede();
        await vi.waitFor(async () => expect(await gamePersistence.loadP2PHostSessionStrict(gameId))
          .toMatchObject({ draftRoom: { closed: true } }));
        const frames = await Promise.all(sendPodFrame.mock.calls.map(([bytes]) =>
          draftProtocol.decodeDraftWireMessage(bytes as Uint8Array)));
        expect(frames.filter((frame) => frame.type === "draft_match_settlement")).toEqual([
          expect.objectContaining({
            settlement: expect.objectContaining({ binding: hostLaunch.binding, winnerSeat: hostLaunch.localSeat }),
          }),
        ]);
        expect(useMultiplayerDraftStore.getState().matchAdapter).toBeNull();
        return;
      }
      unblockRead?.();
      if (lazyEntry) await vi.waitFor(() => expect(loadLazyPodPage).toHaveBeenCalledOnce());
      await vi.waitFor(() => expect(subscribeMatch).toHaveBeenCalledOnce());

      const expireResponder = () => act(async () => {
        await vi.advanceTimersByTimeAsync(Math.max(0, recoverUntil - Date.now()) + 1);
      });
      const loadPod = () => act(async () => { loadDestination(); await loadPodPage(); });
      const expectSetupAfterBack = async () => {
        // Skip the game history entry when going back from the terminal visit.
        await act(async () => { page!.getByRole("button", { name: "Browser Back to landing" }).click(); });
        expect(page!.queryByText("Host left the draft")).not.toBeInTheDocument();
        expect(page!.queryByText("Unknown token")).not.toBeInTheDocument();
        await act(async () => { page!.getByRole("link", { name: "Pod Draft" }).click(); });
        await vi.waitFor(() => {
          expect(useMultiplayerDraftStore.getState()).toMatchObject({ phase: "idle", role: null });
          expect(page!.getByRole("heading", { name: "Pod Draft" })).toBeInTheDocument();
        });
      };

      if (hostLeftBeforeEntry) {
        expect(destroyPod).not.toHaveBeenCalled();
        expect(sendDestinationFrame).not.toHaveBeenCalled();
        await sendHostLeft(podLink);
        expect(destroyPod).toHaveBeenCalledOnce();
        await vi.advanceTimersByTimeAsync(recoverUntil - Date.now() - proofMargin);
        const pending = connectPair(accept, hostPeerId, peer.id);
        const challenge = crypto.randomUUID();
        await pending.host.simulateData({ type: "draft_room_challenge", challenge });
        expect(await pending.host.getSentMessages()).toContainEqual(expect.objectContaining({ type: "draft_room_proof", challenge }));
        await expireResponder();
        expect(destroyMatch).not.toHaveBeenCalled();
        await loadPod();
        await vi.waitFor(() => expect(page!.getByText("Host left the draft")).toBeInTheDocument());
        await vi.advanceTimersByTimeAsync(proofWindow);
        pending.guest.close();
        expect(destroyMatch).toHaveBeenCalledOnce();
        expect(destroyPod).toHaveBeenCalledOnce();
        expect(dial).toHaveBeenCalledOnce();
        await expectSetupAfterBack();
        return;
      }

      await vi.waitFor(() => expect(destroyPod).toHaveBeenCalledOnce());
      if (skipsPodPage || abandonsLazyEntry) {
        expect(sendDestinationFrame).not.toHaveBeenCalled();
        if (holdsProof) {
          await vi.advanceTimersByTimeAsync(recoverUntil - Date.now() - proofMargin);
          const pending = connectPair(accept, hostPeerId, peer.id);
          const challenge = crypto.randomUUID();
          await pending.host.simulateData({ type: "draft_room_challenge", challenge });
          expect(await pending.host.getSentMessages()).toContainEqual(expect.objectContaining({ type: "draft_room_proof", challenge }));
          await expireResponder();
          expect(destroyMatch).not.toHaveBeenCalled();
          await vi.advanceTimersByTimeAsync(proofWindow);
          pending.guest.close();
        } else await expireResponder();
        expect(destroyMatch).toHaveBeenCalledOnce();
        expect(dial).toHaveBeenCalledOnce();
        return;
      }
      if (explicitEntry) {
        page.unmount();
        if (offlineEntry) useConnectivityStore.setState({ browserOnline: false });
        page = render(createElement(MemoryRouter, { initialEntries: [`/draft-pod?entry=${explicitEntry}`] },
          createElement(Link, { to: "/draft-pod" }, "Enter recovered pod"),
          createElement(Routes, {},
            createElement(Route, { path: "/draft-pod", element: createElement(DraftPodPage) }),
          ),
        ));
        if (explicitEntry !== "guest" || offlineEntry) {
          const heading = offlineEntry ? "Multiplayer Draft is unavailable while offline." : "Pod Draft";
          await vi.waitFor(() => expect(page!.getByRole("heading", { name: heading })).toBeInTheDocument());
          expect(dial).toHaveBeenCalledOnce();
          expect(destroyPod).toHaveBeenCalledOnce();
          if (offlineEntry) {
            await act(async () => { useConnectivityStore.setState({ browserOnline: true }); });
          } else {
            await act(async () => { page!.getByRole("link", { name: "Enter recovered pod" }).click(); });
          }
        }
      }
      if (returnsViaBack) {
        const back = page.getByRole("button", { name: "Browser Back" });
        if (returnsFromHome) await act(async () => { page!.getByRole("link", { name: "Go home" }).click(); });
        await act(async () => { back.click(); });
        await vi.waitFor(() => expect(back).toHaveAttribute("data-pathname", "/draft-pod"));
      }
      if (delayedEntry || hostLeftAfterExpiry || initiallyRevoked || departsInGap) {
        await expireResponder();
        expect(destroyMatch).toHaveBeenCalledOnce();
      }
      if (graceExpiredBeforeEntry) {
        expect(page.getByText("Loading pod page")).toBeInTheDocument();
        expect(destroyPod).toHaveBeenCalledOnce();
        expect(dial).toHaveBeenCalledOnce();
        const coordinatorEvents = vi.fn();
        pod.onEvent(coordinatorEvents);
        await act(async () => { await vi.advanceTimersByTimeAsync(coordinatorDeadline - Date.now() + 1); });
        expect(Date.now()).toBeGreaterThan(coordinatorDeadline);
        await vi.waitFor(() => expect(coordinatorEvents).toHaveBeenCalledWith(expect.objectContaining({
          type: "seatKicked", seatIndex: matchHost.seatIndex,
        })));

        const attempts: ReturnType<typeof connectPair>[] = [];
        const signaling = new EventEmitter();
        const destroy = vi.fn(() => { signaling.emit("close"); });
        const connect = vi.fn((target: string) => {
          const pair = connectPair((conn) => coordinator.handleNewConnection(conn), target);
          attempts.push(pair);
          queueMicrotask(() => (pair.guest as unknown as LinkedConnection).signalOpen());
          return pair.guest;
        });
        const allocate = vi.spyOn(peerTransportFactory, "create").mockImplementation(() => {
          queueMicrotask(() => signaling.emit("open"));
          return Object.assign(signaling, { id: "destination-guest", connect, destroy }) as unknown as TransportPeer;
        });
        await loadPod();
        for (const [index, backoff] of [1_000, 2_000, 0].entries()) {
          await vi.waitFor(async () => {
            expect(attempts).toHaveLength(index + 1);
            const { host, guest } = attempts[index]!;
            const requests = await Promise.all((guest as unknown as LinkedConnection).sentRaw.map(draftProtocol.decodeDraftWireMessage));
            expect(requests).toContainEqual(expect.objectContaining({
              type: "draft_reconnect", draftToken: matchHost.draftToken,
            }));
            const replies = await Promise.all(host.sentRaw.map(draftProtocol.decodeDraftWireMessage));
            expect(replies).toEqual([expect.objectContaining({
              type: "draft_reconnect_rejected", kind: "NoReconnectWindow",
            })]);
          });
          if (backoff) await act(async () => { await vi.advanceTimersByTimeAsync(backoff); });
        }
        await vi.waitFor(() => expect(destroy).toHaveBeenCalledOnce());
        expect(allocate).toHaveBeenCalledOnce();
        expect(connect).toHaveBeenCalledTimes(3);
        expect(destroyPod).toHaveBeenCalledOnce();
        expect(dial).toHaveBeenCalledTimes(2);
        expect(page.getByRole("button", { name: "Browser Back" })).toHaveAttribute("data-pathname", "/draft-pod");
        expect(page.getByRole("button", { name: "Try Reconnecting" })).toBeInTheDocument();
        expect(page.queryByText("Host left the draft")).not.toBeInTheDocument();
        expect(page.queryByText("Tournament Pairings")).not.toBeInTheDocument();
        expect(useMultiplayerDraftStore.getState()).toMatchObject({
          phase: "error", view: null, seatIndex: null, guestRecoveryFailure: { kind: "retryable" },
        });
        expect(draftPersistence.loadActiveDraftGuest()).toMatchObject({ capabilityId: matchHost.capabilityId });
        return;
      }
      if (departsInGap) {
        expect(dial).toHaveBeenCalledOnce();
        expect(destroyPod).toHaveBeenCalledOnce();
        const stopHostPeer = vi.spyOn(peer, "destroy");
        await pod.terminateDraft();
        expect(stopHostPeer).toHaveBeenCalledOnce();
        const failedPeers: { connect: ReturnType<typeof vi.fn>; destroy: ReturnType<typeof vi.fn> }[] = [];
        vi.spyOn(peerTransportFactory, "create").mockImplementation(() => {
          const transport = new EventEmitter();
          const connect = vi.fn((target: string) => {
            const conn = new LinkedConnection(target);
            conn.open = false;
            queueMicrotask(() => conn.simulateError(new Error("Draft host unreachable")));
            return conn;
          });
          const destroy = vi.fn(() => { transport.emit("close"); });
          failedPeers.push({ connect, destroy });
          queueMicrotask(() => transport.emit("open"));
          return Object.assign(transport, { id: crypto.randomUUID(), connect, destroy }) as unknown as TransportPeer;
        });
        await loadPod();
        await act(async () => { await vi.advanceTimersByTimeAsync(10_000); });
        await vi.waitFor(() => expect(page!.getByText("Connection error: Draft host unreachable")).toBeInTheDocument());
        expect(failedPeers).toHaveLength(3);
        for (const failedPeer of failedPeers) {
          expect(failedPeer.connect).toHaveBeenCalledExactlyOnceWith(connection.peerIdForRoom(matchHost.roomCode), expect.any(Object));
          expect(failedPeer.destroy).toHaveBeenCalledOnce();
        }
        expect(page.queryByText("Host left the draft")).not.toBeInTheDocument();
        expect(sendDestinationFrame).not.toHaveBeenCalled();
        expect(dial).toHaveBeenCalledTimes(4);
        expect(destroyPod).toHaveBeenCalledOnce();
        expect(useMultiplayerDraftStore.getState().guestRecoveryFailure?.kind).toBe("retryable");
        expect(draftPersistence.loadActiveDraftGuest()).toMatchObject({ capabilityId: matchHost.capabilityId });
        return;
      }
      if (!abandonsBeforeExpiry) {
        if (lazyEntry) {
          expect(dial).toHaveBeenCalledOnce();
          await loadPod();
        }
        await vi.waitFor(async () => {
          expect(sendDestinationFrame).toHaveBeenCalledOnce();
          expect(await draftProtocol.decodeDraftWireMessage(sendDestinationFrame.mock.calls[0][0] as Uint8Array))
            .toMatchObject({ type: "draft_reconnect", draftToken: matchHost.draftToken });
        });
        expect(dial).toHaveBeenCalledTimes(2);
        if (initiallyRevoked) {
          await act(async () => { await destinationLink.simulateData(await draftProtocol.encodeDraftWireMessage({
            type: "draft_reconnect_rejected", kind: "UnknownToken", reason: "Unknown token",
          })); });
        } else if (!destinationPair) {
          await act(async () => {
            await destinationLink.simulateData(await draftProtocol.encodeDraftWireMessage({
              type: "draft_reconnect_ack", draftProtocolVersion: draftProtocol.DRAFT_PROTOCOL_VERSION,
              seatIndex: matchHost.seatIndex, draftCode: matchHost.draftCode,
              view: completesBeforeEntry ? { ...matchHostView, status: "Complete" } : matchHostView,
              workspaceState: null,
            }));
            if (!completesBeforeEntry) await destinationLink.simulateData(await draftProtocol.encodeDraftWireMessage({
              type: "draft_match_start", launch: hostLaunch,
            }));
          });
          await vi.waitFor(() => expect(useMultiplayerDraftStore.getState()).toMatchObject({
            role: "guest", seatIndex: 2,
            view: { pool: matchHostView.pool }, guestRecoveryFailure: null,
          }));
        }
      }
      if (hostLeftAfterExpiry) {
        await sendHostLeft(destinationLink);
        await vi.waitFor(() => expect(page!.getByText("Host left the draft")).toBeInTheDocument());
        expect(destroyDestination).toHaveBeenCalledOnce();
        await expectSetupAfterBack();
        return;
      }
      if (establishedRevoked || retriesAfterExpiry) {
        await expireResponder();
        const refused = new LinkedConnection(peer.id);
        const sendReconnect = vi.spyOn(refused, "send").mockImplementation(() => {});
        const retry = new LinkedConnection(peer.id);
        const reconnectDial = vi.spyOn(connection, "dialPeer")
          .mockReturnValueOnce(refused as unknown as TransportConnection)
          .mockReturnValueOnce(retry as unknown as TransportConnection);
        destinationLink.close();
        await vi.advanceTimersByTimeAsync(1_000);
        expect(reconnectDial).toHaveBeenCalledOnce();
        refused.signalOpen();
        await vi.waitFor(() => expect(sendReconnect).toHaveBeenCalledOnce());
        await act(async () => { await refused.simulateData(await draftProtocol.encodeDraftWireMessage({
          type: "draft_reconnect_rejected",
          kind: establishedRevoked ? "UnknownToken" : "NoReconnectWindow",
          reason: establishedRevoked ? "Unknown token" : "No grace window active for this seat",
        })); });
        if (retriesAfterExpiry) {
          await vi.waitFor(() => expect(page!.getByRole("button", { name: "Try Reconnecting" })).toBeInTheDocument());
          await vi.advanceTimersByTimeAsync(2_000);
          expect(reconnectDial).toHaveBeenCalledTimes(2);
          expect(destroyDestination).not.toHaveBeenCalled();
          page.unmount();
          await vi.waitFor(() => expect(destroyDestination).toHaveBeenCalledOnce());
          return;
        }
      }
      if (initiallyRevoked || establishedRevoked) {
        await vi.waitFor(async () => {
          expect(page!.getByText("Unknown token")).toBeInTheDocument();
          expect(useMultiplayerDraftStore.getState().guestRecoveryFailure?.kind).toBe("invalid");
          expect(destroyDestination).toHaveBeenCalledOnce();
          expect(draftPersistence.loadActiveDraftGuest()).toBeNull();
          expect(await draftPersistence.loadDraftGuestSession(matchHost.hostPeerId, matchHost)).toBeNull();
        });
        await expectSetupAfterBack();
        return;
      }
      if (completesBeforeEntry) {
        expect(page.getByRole("heading", { name: "Draft Complete" })).toBeInTheDocument();
        expect(page.queryByRole("button", { name: "Start Match" })).not.toBeInTheDocument();
      }
      if (leavesStandings) {
        await expireResponder();
        expect(destroyMatch).toHaveBeenCalledOnce();
        const roomTokenKey = (owner: typeof matchHost) =>
          `${owner.capabilityId}:${gameId}:${admission.binding.lifetime}`;
        tokenKey = roomTokenKey(matchHost);
        await p2pSession.saveP2PSessionStrict(tokenKey, token);
        const failedExitWarning = failedStandingsExit ? vi.spyOn(console, "warn") : undefined;
        const failedLeave = failedStandingsExit || disconnectsDuringLeaveRead ? undefined : expect(store.leave(false, {
          capabilityId: matchHost.capabilityId!, gameId, lifetime: admission.binding.lifetime,
        })).rejects.toThrow("Draft host did not acknowledge leave");
        if (failedStandingsExit) {
          await act(async () => { page?.getByRole("button", { name: "Return to Menu" }).click(); });
        }
        const leaveFrame = async (calls = sendDestinationFrame.mock.calls) => {
          const frames = await Promise.all(calls.map(([bytes]) =>
            draftProtocol.decodeDraftWireMessage(bytes as Uint8Array)));
          return frames.filter((frame) => frame.type === "draft_leave");
        };
        const initialLeaveCount = disconnectsDuringLeaveRead ? 0 : 1;
        if (initialLeaveCount) {
          await vi.waitFor(async () => expect(await leaveFrame()).toHaveLength(initialLeaveCount));
          await act(async () => { await vi.advanceTimersByTimeAsync(10_000); });
          await failedLeave;
        }
        if (failedExitWarning) {
          await vi.waitFor(() => expect(failedExitWarning).toHaveBeenCalledWith(
            "[DraftPodPage] Could not leave the draft:", expect.objectContaining({ message: "Draft host did not acknowledge leave" }),
          ));
          failedExitWarning.mockRestore();
        }
        expect(destroyDestination).not.toHaveBeenCalled();
        expect(await draftPersistence.loadDraftRoomLaunch(matchHost, gameId)).toEqual(hostLaunch);
        expect(await loadP2PSession(tokenKey)).not.toBeNull();
        expect(page.getByRole("heading", { name: "Draft Complete" })).toBeInTheDocument();

        let releaseLeaveRead: (() => void) | undefined;
        const leaveReadGate = new Promise<void>((resolve) => { releaseLeaveRead = resolve; });
        const loadGuest = draftPersistence.loadDraftGuestSession;
        const loadRoom = draftPersistence.loadDraftRoomLaunch;
        let releaseFirstRead: (() => void) | undefined;
        let firstRead: Promise<Awaited<ReturnType<typeof loadRoom>>> | undefined;
        if (repeatsStandingsExit) {
          const firstGate = new Promise<void>((resolve) => { releaseFirstRead = resolve; });
          vi.spyOn(draftPersistence, "loadDraftRoomLaunch").mockImplementationOnce((...args) => {
            firstRead = firstGate.then(() => loadRoom(...args));
            return firstRead;
          });
        }
        const leaveRead = leavesDuringGuestRead
          ? vi.spyOn(draftPersistence, "loadDraftGuestSession").mockImplementationOnce(async (...args) => {
            await leaveReadGate;
            return loadGuest(...args);
          })
          : leavesDuringRoomRead
            ? vi.spyOn(draftPersistence, "loadDraftRoomLaunch").mockImplementationOnce(async (...args) => {
              await leaveReadGate;
              return loadRoom(...args);
            })
            : null;
        const reconnectLink = disconnectsDuringLeaveRead ? new LinkedConnection(peer.id) : null;
        const sendReconnectFrame = reconnectLink ? vi.spyOn(reconnectLink, "send").mockImplementation(() => {}) : null;
        const reconnectDial = reconnectLink
          ? vi.spyOn(connection, "dialPeer").mockReturnValueOnce(reconnectLink as unknown as TransportConnection)
          : null;
        const disconnectedWarning = reconnectLink ? vi.spyOn(console, "warn").mockImplementation(() => {}) : null;
        await act(async () => { page?.getByRole("button", { name: "Return to Menu" }).click(); });
        if (leaveRead) {
          try {
            await vi.waitFor(() => expect(leaveRead).toHaveBeenCalledOnce());
            if (reconnectLink && sendReconnectFrame && reconnectDial && disconnectedWarning) {
              await act(async () => { destinationLink.close(); });
              await act(async () => { await vi.advanceTimersByTimeAsync(1_000); });
              expect(reconnectDial).toHaveBeenCalledOnce();
              await act(async () => { releaseLeaveRead?.(); });
              await vi.waitFor(() => {
                expect(disconnectedWarning.mock.calls.some(([message]) =>
                  message === "[DraftPodPage] Could not leave the draft:")
                  || page?.queryByRole("link", { name: "Pod Draft" })).toBeTruthy();
              });
              expect(page.getByRole("heading", { name: "Draft Complete" })).toBeInTheDocument();
              expect(destroyDestination).not.toHaveBeenCalled();
              expect(draftPersistence.loadActiveDraftGuest()).toMatchObject({ capabilityId: matchHost.capabilityId });
              expect(await loadRoom(matchHost, gameId)).toEqual(hostLaunch);
              expect(await loadP2PSession(tokenKey)).not.toBeNull();
              expect(await leaveFrame()).toHaveLength(initialLeaveCount);
              expect(sendReconnectFrame).not.toHaveBeenCalled();

              reconnectLink.signalOpen();
              await vi.waitFor(async () => {
                expect(sendReconnectFrame).toHaveBeenCalledOnce();
                expect(await draftProtocol.decodeDraftWireMessage(sendReconnectFrame.mock.calls[0][0] as Uint8Array))
                  .toMatchObject({ type: "draft_reconnect", draftToken: matchHost.draftToken });
              });
              await act(async () => { await reconnectLink.simulateData(await draftProtocol.encodeDraftWireMessage({
                type: "draft_reconnect_ack", draftProtocolVersion: draftProtocol.DRAFT_PROTOCOL_VERSION,
                seatIndex: matchHost.seatIndex, draftCode: matchHost.draftCode,
                view: { ...matchHostView, status: "Complete" }, workspaceState: null,
              })); });
            } else {
              if (repeatsStandingsExit) {
                expect(firstRead).toBeDefined();
                await act(async () => { page?.getByRole("button", { name: "Return to Menu" }).click(); });
                await vi.waitFor(() => expect(leaveRead).toHaveBeenCalledTimes(2));
                await act(async () => {
                  releaseFirstRead?.();
                  await firstRead;
                });
                expect(page.getByRole("heading", { name: "Draft Complete" })).toBeInTheDocument();
              }
              expect(await leaveFrame()).toHaveLength(1);
              await sendHostLeft(destinationLink);
              await vi.waitFor(() => expect(draftPersistence.loadActiveDraftGuest()).toBeNull());
            }
          } catch (error) {
            releaseFirstRead?.();
            releaseLeaveRead?.();
            throw error;
          } finally {
            disconnectedWarning?.mockRestore();
          }
        } else {
          await vi.waitFor(async () => expect(await leaveFrame()).toEqual([
            expect.objectContaining({ draftToken: matchHost.draftToken }),
            expect.objectContaining({ draftToken: matchHost.draftToken }),
          ]));
        }
        expect(await draftPersistence.loadDraftRoomLaunch(matchHost, gameId)).toEqual(hostLaunch);
        const successor = await retainSeat(hostLaunch);
        const successorKey = roomTokenKey(successor);
        await p2pSession.saveP2PSessionStrict(successorKey, token);
        try {
          if (reconnectLink && sendReconnectFrame) {
            // No ACK arrives on the first sent Leave, as after a coordinator rollback.
            const retryWarning = vi.spyOn(console, "warn").mockImplementation(() => {});
            try {
              await act(async () => { page?.getByRole("button", { name: "Return to Menu" }).click(); });
              await vi.waitFor(async () => expect(await leaveFrame(sendReconnectFrame.mock.calls)).toEqual([
                expect.objectContaining({ draftToken: matchHost.draftToken }),
              ]));
              await act(async () => { await vi.advanceTimersByTimeAsync(10_000); });
              expect(retryWarning).toHaveBeenCalledWith(
                "[DraftPodPage] Could not leave the draft:", expect.objectContaining({ message: "Draft host did not acknowledge leave" }),
              );
              expect(page.getByRole("heading", { name: "Draft Complete" })).toBeInTheDocument();
              expect(await loadRoom(matchHost, gameId)).toEqual(hostLaunch);
              expect(await loadP2PSession(tokenKey)).not.toBeNull();
              expect(destroyDestination).not.toHaveBeenCalled();
            } finally {
              retryWarning.mockRestore();
            }
            await act(async () => { page?.getByRole("button", { name: "Return to Menu" }).click(); });
            await vi.waitFor(async () => expect(await leaveFrame(sendReconnectFrame.mock.calls)).toEqual([
              expect.objectContaining({ draftToken: matchHost.draftToken }),
              expect.objectContaining({ draftToken: matchHost.draftToken }),
            ]));
            await reconnectLink.simulateData(await draftProtocol.encodeDraftWireMessage({
              type: "draft_leave_ack", draftProtocolVersion: draftProtocol.DRAFT_PROTOCOL_VERSION,
              draftToken: matchHost.draftToken,
            }));
          } else if (leaveRead) {
            if (exitsFromDeparture) {
              expect(page.getByText("Host left the draft")).toBeInTheDocument();
              await act(async () => { page?.getByRole("button", { name: "Return to Menu" }).click(); });
              expect(destroyDestination).toHaveBeenCalledOnce();
            }
            releaseLeaveRead?.();
          } else if (departureAcknowledgesLeave) {
            await sendHostLeft(destinationLink);
          } else {
            await destinationLink.simulateData(await draftProtocol.encodeDraftWireMessage({
              type: "draft_leave_ack", draftProtocolVersion: draftProtocol.DRAFT_PROTOCOL_VERSION,
              draftToken: matchHost.draftToken,
            }));
          }
          await vi.waitFor(() => expect(page?.getByRole("link", { name: "Pod Draft" })).toBeInTheDocument());
          expect(await draftPersistence.loadDraftRoomLaunch(matchHost, gameId)).toBeNull();
          expect(await loadP2PSession(tokenKey)).toBeNull();
          expect(await draftPersistence.loadDraftRoomLaunch(successor, gameId)).toEqual(hostLaunch);
          expect(await loadP2PSession(successorKey)).not.toBeNull();
          expect(draftPersistence.loadActiveDraftGuest()).toMatchObject({ capabilityId: successor.capabilityId });
          expect(destroyDestination).toHaveBeenCalledOnce();
        } finally {
          await clearP2PSession(successorKey);
        }
        return;
      }
      if (delayedEntry) {
        if (destinationPair) {
          expect(Date.now()).toBeLessThan(coordinatorDeadline);
          const replies = await vi.waitFor(async () => {
            const frames = await Promise.all(destinationPair.host.sentRaw.map(draftProtocol.decodeDraftWireMessage));
            expect(frames).toContainEqual(expect.objectContaining({
              type: "draft_reconnect_ack", draftCode: matchHost.draftCode, seatIndex: matchHost.seatIndex,
            }));
            return frames;
          });
          expect(replies).not.toContainEqual(expect.objectContaining({ type: "draft_reconnect_rejected" }));
          await vi.waitFor(() => expect(useMultiplayerDraftStore.getState()).toMatchObject({
            role: "guest", seatIndex: 2,
            view: { pool: matchHostView.pool }, guestRecoveryFailure: null,
          }));
          expect(page.getByText("Tournament Pairings")).toBeInTheDocument();
        } else {
          expect(page.getByText("You are hosting")).toBeInTheDocument();
        }
        expect(destroyDestination).not.toHaveBeenCalled();
        return;
      }
      if (explicitEntry) {
        const nextMatchId = "next-rats";
        const [playerRegistration, opponentRegistration] = hostLaunch.roomAdmission!.registrations;
        if (!playerRegistration || !opponentRegistration) throw new Error("Expected both accepted decks");
        const nextLaunch: DraftMatchLaunch = {
          type: "Bot", matchId: nextMatchId, round: hostLaunch.round + 1,
          localSeat: hostLaunch.localSeat, botSeat: hostLaunch.opponentSeat, botName: "Next opponent",
          deckPayload: {
            ...hostLaunch.deckPayload,
            player: { ...hostLaunch.deckPayload.player, acceptedRegistration: playerRegistration },
            opponent: { ...guestLaunch.localDeck, acceptedRegistration: opponentRegistration },
            ai_decks: [],
          },
          matchConfig: hostLaunch.matchConfig,
          binding: { ...hostLaunch.binding, matchId: nextMatchId, round: hostLaunch.round + 1, nonce: crypto.randomUUID() },
        };
        await act(async () => {
          await destinationLink.simulateData(await draftProtocol.encodeDraftWireMessage({ type: "draft_match_start", launch: nextLaunch }));
          expect(await store.startMatch()).toBe(draftPersistence.draftMatchGameId(nextLaunch));
        });
        const nextAdapter = useMultiplayerDraftStore.getState().matchAdapter;
        if (!(nextAdapter instanceof WasmAdapter)) throw new Error("Expected the next match to own a WASM adapter");
        await act(async () => { await vi.advanceTimersByTimeAsync(recoverUntil - Date.now() + 1); });
        expect(destroyMatch).toHaveBeenCalledOnce();
        expect(destroyDestination).not.toHaveBeenCalled();
        expect(useMultiplayerDraftStore.getState()).toMatchObject({
          role: "guest", seatIndex: 2, matchPairing: { matchId: nextMatchId }, matchAdapter: nextAdapter,
        });
        expect(useGameStore.getState().adapter).toBe(nextAdapter);
        expect(await nextAdapter.getState()).toMatchObject({ players: expect.any(Array) });
        return;
      }
      if (scenario === "resets after pod entry") {
        expect(page.getByText("You are hosting")).toBeInTheDocument();
        await act(async () => { store.reset(); });
        expect(destroyMatch).toHaveBeenCalledOnce();
        expect(destroyDestination).not.toHaveBeenCalled();
        return;
      }
      if (abandonsBeforeExpiry) {
        expect(Date.now()).toBeLessThan(recoverUntil);
        expect(destroyMatch).not.toHaveBeenCalled();
        await act(async () => { page?.getByRole("link", { name: "Go home" }).click(); });
        expect(page.getByRole("link", { name: "Pod Draft" })).toBeInTheDocument();
      }
      if (leavesUnrelatedPod) {
        const destroyOtherPod = vi.fn();
        openMatch.mockResolvedValueOnce({
          peer: { ...peer, id: "unrelated-coordinator", destroy: destroyOtherPod },
          peerId: "unrelated-coordinator", roomCode: "OTHER", onGuestConnected: () => () => {},
          destroy: () => {},
        });
        expect(await store.hostDraft({
          poolInput: ratPools.Premier, kind: "Premier", podSize: 4, hostDisplayName: "Other host",
          tournamentFormat: "Swiss", podPolicy: "Competitive",
        })).toEqual({ status: "opened" });
        await store.leave();
        expect(destroyOtherPod).toHaveBeenCalledOnce();
      }
      await expectOpponentClosure();
      expect(destroyMatch).not.toHaveBeenCalled();
      expect(destroyPod).toHaveBeenCalledOnce();
      expect(openMatch).toHaveBeenCalledTimes(leavesUnrelatedPod ? 2 : 1);
      expect(dial).toHaveBeenCalledTimes(abandonsBeforeExpiry ? 2 : 3);
      if (!completesBeforeEntry && !abandonsBeforeExpiry) expect(page.getByText("You are hosting")).toBeInTheDocument();
      await expireResponder();
      if (completesBeforeEntry) expect(page.getByRole("heading", { name: "Draft Complete" })).toBeInTheDocument();
      expect(destroyMatch).toHaveBeenCalledOnce();
      expect(destroyDestination).not.toHaveBeenCalled();
    } finally {
      store.reset();
      page?.unmount();
      if (realCoordinator) await pod.dispose();
      if (competingHost) {
        draftPersistence.clearActiveDraftPodFor(otherPodId);
        await draftPersistence.clearDraftHostSession(otherPodId);
      }
      if (offlineEntry) useConnectivityStore.setState({ browserOnline });
      unblockSnapshot?.();
      unblockRead?.();
      unblockAckWrite?.();
      vi.useRealTimers();
      firstGuest?.dispose();
      host.dispose();
      await draftPersistence.clearActiveDraftGuest();
      if (tokenKey) await clearP2PSession(tokenKey);
      await clearP2PSession(gameId);
      await gamePersistence.clearP2PHostSession(gameId);
      await gamePersistence.clearGame(gameId);
    }
  },
  45_000,
);

it.each([
  "disconnect controls", "setup retry", "failed close", "close takeover", "start takeover",
  "empty-row takeover", "start after empty read", "close after empty read", "start after lease",
  "terminal after lease", "close expires without reconnect", "close expires with stalled proof",
  "close expires after wall-clock rollback", "close expires with an idle live channel",
  "close responder disposed on leave", "close responder disposed on reset",
  "close responder survives pod route abort", "close responder survives cancelled pod replacement",
  "slow restore", "unverified reservation", "unverified token",
] as const)(
  "handles reserved room %s", async (scenario) => {
  vi.stubGlobal("Worker", class {
    constructor() { throw new Error("force the production main-thread fallback"); }
  });
  vi.stubGlobal("fetch", vi.fn(async (input: RequestInfo | URL) =>
    String(input) === "/card-data.json" ? new Response(cardDatabaseJson) : new Response(null, { status: 404 })));
  const draftBytes = await readFile(resolve(__dirname, "../../wasm/draft_wasm_bg.wasm"));
  await initDraft({ module_or_path: await WebAssembly.compile(draftBytes) });
  let accept!: (connection: TransportConnection) => void;
  const peer = {
    id: `phase-reserved-${scenario}`, on() { return this; }, off() { return this; }, destroy() {},
  } as unknown as TransportPeer;
  const { hostLaunch, guestLaunch } = await freezeRatsPairing("Premier", peer);
  const admission = guestLaunch.roomAdmission!;
  const hostPeerId = connection.peerIdForRoom(admission.binding.hostEndpoint!.roomId);
  const gameId = draftPersistence.draftMatchGameId(guestLaunch);
  const openHost = (resumeData?: {
    session: gamePersistence.PersistedP2PHostSession;
    state?: NonNullable<Awaited<ReturnType<typeof gamePersistence.loadGameStrict>>>;
  }) => new P2PHostAdapter(hostLaunch.deckPayload, peer, (handler) => {
    accept = handler;
    return () => {};
  }, 2, FORMAT_DEFAULTS.Limited, hostLaunch.matchConfig, undefined, undefined, false, undefined,
  { gameId, roomCode: hostLaunch.matchRoomCode, resumeData }, undefined, undefined, hostLaunch.roomAdmission);
  const predecessorStartedAt = Date.now();
  let host = openHost();
  const events = vi.fn();
  host.onEvent(events);
  let guest: P2PGuestAdapter | undefined;
  const store = useMultiplayerDraftStore.getState();
  const podAbort = new AbortController();
  const podConfig = {
    poolInput: ratPools.Premier, kind: "Premier", podSize: 4, hostDisplayName: "Coordinator",
    tournamentFormat: "Swiss", podPolicy: "Competitive",
  } satisfies Parameters<typeof store.hostDraft>[0];
  const takeoverAbort = new AbortController();
  let takeover: Promise<string | null> | undefined;
  let recoveringClosed: Promise<DraftMatchRecoveryOutcome> | undefined;
  let matchPage: RenderResult | undefined;
  const observesRoute = scenario === "close after empty read";
  const expires = scenario === "close expires without reconnect" || scenario === "close expires with stalled proof"
    || scenario === "close expires after wall-clock rollback" || scenario === "close expires with an idle live channel";
  const leavesDraft = scenario === "close responder disposed on leave";
  const resetsDraft = scenario === "close responder disposed on reset";
  const abortsPod = scenario === "close responder survives pod route abort";
  const cancelsReplacement = scenario === "close responder survives cancelled pod replacement";
  const endsDraft = leavesDraft || resetsDraft || abortsPod || cancelsReplacement;
  const closing = scenario === "close after empty read" || expires || endsDraft;
  const afterRead = scenario === "start after empty read" || closing;
  const afterLease = scenario === "start after lease" || scenario === "terminal after lease";
  const storeTakeover = scenario === "empty-row takeover" || afterRead || afterLease;
  let releaseSuccessor: (() => void) | undefined;
  let releasePredecessor: (() => void) | undefined;
  let predecessorWork: Promise<unknown> | undefined;
  let terminalKey: string | undefined;
  const subscribeSuccessor = vi.fn((handler: typeof accept) => { accept = handler; return () => {}; });
  const destroySuccessor = vi.fn(() => {});
  const destroyPod = vi.fn(() => {});
  try {
    if (storeTakeover) {
      const endpoint = {
        peer: { ...peer, destroy: destroySuccessor },
        peerId: hostPeerId, roomCode: admission.binding.hostEndpoint!.roomId,
        onGuestConnected: subscribeSuccessor,
        destroy: destroySuccessor,
      };
      const openEndpoint = vi.spyOn(connection, "hostRoom").mockResolvedValueOnce({
        ...endpoint, peer, peerId: peer.id, roomCode: "ABCDE", onGuestConnected: () => () => {},
        destroy: destroyPod,
      });
      if (closing) openEndpoint.mockRejectedValue(new Error("Unexpected additional host endpoint"));
      expect(await store.hostDraft({ ...podConfig, signal: podAbort.signal })).toEqual({ status: "opened" });
      useMultiplayerDraftStore.setState({ matchPairing: hostLaunch, seatIndex: hostLaunch.localSeat });
      const handoff = new Promise<void>((resolve) => { releaseSuccessor = resolve; });
      const observedRead = vi.fn();
      if (afterRead) {
        const read = gamePersistence.loadDraftRoomHostSessionStrict;
        vi.spyOn(gamePersistence, "loadDraftRoomHostSessionStrict").mockImplementationOnce(async (id) => {
          const row = await read(id);
          observedRead(row);
          await handoff;
          return row;
        });
      }
      openEndpoint.mockImplementationOnce(async () => {
        if (scenario === "empty-row takeover") await handoff;
        return endpoint;
      });
      expect(await gamePersistence.loadP2PHostSessionStrict(gameId)).toBeNull();
      if (!afterLease) {
        if (closing) {
          // Start the successor near expiry with both clocks already under test control.
          vi.useFakeTimers({ toFake: ["Date", "performance", "setTimeout", "clearTimeout"] });
          vi.setSystemTime(predecessorStartedAt + P2P_SESSION_TTL_MS - 2 * connection.RECONNECT_DIAL_TIMEOUT_MS);
        }
        if (observesRoute) {
          const { GamePage } = await import("../../pages/GamePage");
          matchPage = render(createElement(MemoryRouter, { initialEntries: [`/game/${gameId}?mode=draft-match`] },
            createElement(Routes, {},
              createElement(Route, { path: "/game/:id", element: createElement(GamePage) }),
              createElement(Route, { path: "/draft-pod", element: "Draft pod destination" }),
              createElement(Route, { path: "/", element: "Home destination" }),
            ),
          ));
        } else if (closing) {
          recoveringClosed = store.recoverDraftMatch(gameId, takeoverAbort.signal);
        } else {
          takeover = store.startMatch(takeoverAbort.signal);
        }
        await vi.waitFor(() => expect(openEndpoint).toHaveBeenCalledTimes(2));
        if (afterRead) await vi.waitFor(() => expect(observedRead).toHaveBeenCalledExactlyOnceWith(null));
        expect(await gamePersistence.loadP2PHostSessionStrict(gameId)).toBeNull();
      }
    }
    await host.initialize();
    if (scenario === "unverified reservation" || scenario === "unverified token") {
      const claimedHost = new LinkedConnection(hostPeerId);
      guest = new P2PGuestAdapter(
        { player: guestLaunch.localDeck }, peer, hostPeerId, claimedHost as unknown as TransportConnection,
        scenario === "unverified token" ? "retained-game-token" : undefined,
        undefined, admission.credential, gameId, undefined, false,
        { playerId: 1, binding: admission.binding },
      );
      const setup = guest.initializeGame();
      const refused = expect(setup).rejects.toThrow("host proof");
      await guest.initialize();
      const challenge = await vi.waitFor(async () => {
        const sent = (await claimedHost.getSentMessages() as P2PMessage[])
          .find((message) => message.type === "draft_room_challenge");
        if (!sent) throw new Error("Expected a credential-free challenge");
        return sent;
      });
      await claimedHost.simulateData({
        type: "draft_room_proof", challenge: challenge.challenge, proof: "0".repeat(64),
        authority: { sessionKey: "valid-shape", hostIncarnation: "impostor" },
      });
      await refused;
      expect(await claimedHost.getSentMessages()).not.toContainEqual(expect.objectContaining({ type: "guest_deck" }));
      expect(await claimedHost.getSentMessages()).not.toContainEqual(expect.objectContaining({ type: "reconnect" }));
      await expect(guest.getState()).rejects.toThrow();
      return;
    }
    const first = connectPair(accept, hostPeerId, peer.id);
    guest = new P2PGuestAdapter(
      { player: guestLaunch.localDeck }, peer, hostPeerId, first.guest, undefined, undefined,
      admission.credential, gameId, undefined, false, { playerId: 1, binding: admission.binding },
    );
    const setup = guest.initializeGame();
    void setup.catch(() => {});
    const dial = vi.spyOn(connection, "dialPeer").mockImplementation(() => connectPair(accept, hostPeerId, peer.id).guest);
    await guest.initialize();
    await vi.waitFor(() => expect(events).toHaveBeenCalledWith(expect.objectContaining({ type: "roomFull" })));
    if (closing) {
      await host.startPregameGame();
      await setup;
      const token = await loadP2PSession(gameId);
      if (!token) throw new Error("Expected the token delivered by Start");
      first.host.close();
      first.guest.close();
      guest.dispose();
      const restore = vi.spyOn(WasmAdapter.prototype, "resumeMultiplayerHostState");
      await host.terminateGame();
      expect(await first.host.getSentMessages()).not.toContainEqual(expect.objectContaining({ type: "host_left" }));
      expect(await gamePersistence.loadP2PHostSessionStrict(gameId)).toMatchObject({ draftRoom: { closed: true } });
      const closed = await gamePersistence.loadP2PHostSessionStrict(gameId);
      if (!closed?.draftRoom) throw new Error("Expected the closed room's recovery deadline");
      releaseSuccessor?.();
      await vi.waitFor(() => expect(subscribeSuccessor).toHaveBeenCalledOnce());
      // The route must get its result while the closed endpoint is still listening.
      if (matchPage) {
        await vi.waitFor(() => expect(matchPage?.container).toHaveTextContent("Draft pod destination"));
      } else {
        await expect(recoveringClosed).resolves.toEqual({ status: "closed" });
      }
      expect(destroySuccessor).not.toHaveBeenCalled();
      takeoverAbort.abort();
      expect(destroySuccessor).not.toHaveBeenCalled();
      expect(await store.startMatch()).toBeNull();
      expect(await store.recoverDraftMatch(gameId, new AbortController().signal)).toEqual({ status: "closed" });
      expect(connection.hostRoom).toHaveBeenCalledTimes(2); // pod and original match endpoint
      if (endsDraft) {
        if (leavesDraft) await store.leave();
        if (resetsDraft) store.reset();
        if (abortsPod) podAbort.abort();
        if (cancelsReplacement) {
          const replacementAbort = new AbortController();
          const replacement = store.hostDraft({ ...podConfig, signal: replacementAbort.signal });
          // hostDraft has retired the current owner and is awaiting its teardown.
          replacementAbort.abort();
          expect(await replacement).toEqual({ status: "superseded" });
        }
        if (abortsPod || cancelsReplacement) {
          await vi.waitFor(() => expect(destroyPod).toHaveBeenCalledOnce());
        }
        if (abortsPod || cancelsReplacement) {
          expect(destroySuccessor).not.toHaveBeenCalled();
          expect(await store.recoverDraftMatch(gameId, new AbortController().signal)).toEqual({ status: "closed" });
        } else {
          expect(destroySuccessor).toHaveBeenCalledOnce();
        }
        await vi.advanceTimersByTimeAsync(closed.draftRoom.recoverUntil - Date.now() + 1);
        expect(destroySuccessor).toHaveBeenCalledOnce();
        if (abortsPod || cancelsReplacement) {
          const inspectGuest = vi.spyOn(draftPersistence, "inspectActiveDraftGuest")
            .mockReturnValueOnce({ type: "absent" });
          vi.spyOn(draftPersistence, "loadActiveDraftPod").mockReturnValueOnce(null);
          expect(await store.recoverDraftMatch(gameId, new AbortController().signal)).toEqual({ status: "unavailable" });
          expect(inspectGuest).toHaveBeenCalledOnce();
          expect(connection.hostRoom).toHaveBeenCalledTimes(2);
        }
        return;
      }
      if (expires) {
        const stalled = scenario === "close expires with stalled proof";
        const proofWindow = connection.RECONNECT_DIAL_TIMEOUT_MS;
        const proofMargin = proofWindow / 3;
        const { recoverUntil } = closed.draftRoom;
        if (stalled) {
          await vi.advanceTimersByTimeAsync(recoverUntil - Date.now() - proofMargin);
          const pending = connectPair(accept, hostPeerId, peer.id);
          const challenge = crypto.randomUUID();
          await pending.host.simulateData({ type: "draft_room_challenge", challenge });
          expect(await pending.host.getSentMessages()).toContainEqual(expect.objectContaining({
            type: "draft_room_proof", challenge,
          }));
        }
        const untilDeadline = recoverUntil - Date.now();
        if (scenario === "close expires after wall-clock rollback") {
          vi.setSystemTime(Date.now() - 60_000);
        }
        await vi.advanceTimersByTimeAsync(untilDeadline - 1);
        const idle = scenario === "close expires with an idle live channel"
          ? connectPair(accept, hostPeerId, peer.id) : undefined;
        if (idle) expect(idle.host.open).toBe(true);
        expect(destroySuccessor).not.toHaveBeenCalled();
        await vi.advanceTimersByTimeAsync(1);
        if (stalled) {
          expect(destroySuccessor).not.toHaveBeenCalled();
          await vi.advanceTimersByTimeAsync(proofWindow - proofMargin);
        }
        expect(destroySuccessor).toHaveBeenCalledOnce();
        idle?.guest.close();
        expect(restore).not.toHaveBeenCalled();
        return;
      }
      const unknown = connectPair(accept, hostPeerId, peer.id);
      guest = new P2PGuestAdapter(
        { player: guestLaunch.localDeck }, peer, hostPeerId, unknown.guest, "unknown-token",
        undefined, admission.credential, gameId, token.authority, false, { playerId: 1, binding: admission.binding },
      );
      const invalid = expect(guest.initializeGame()).rejects.toThrow("Unknown token");
      await guest.initialize();
      await invalid;
      expect(await unknown.host.getSentMessages()).toContainEqual({
        type: "reconnect_rejected", reason: "Unknown token", authority: expect.any(Object),
      });
      expect(destroySuccessor).not.toHaveBeenCalled();
      guest.dispose();
      const returning = connectPair(accept, hostPeerId, peer.id);
      guest = new P2PGuestAdapter(
        { player: guestLaunch.localDeck }, peer, hostPeerId, returning.guest, token.playerToken,
        undefined, admission.credential, gameId, token.authority, false, { playerId: 1, binding: admission.binding },
      );
      const refused = expect(guest.initializeGame()).rejects.toThrow("Draft room is closed");
      await guest.initialize();
      await refused;
      expect(await returning.host.getSentMessages()).toContainEqual(expect.objectContaining({
        type: "reconnect_rejected", roomClosed: true,
      }));
      returning.host.close();
      await vi.advanceTimersByTimeAsync(closed.draftRoom.recoverUntil - Date.now() + 1);
      expect(destroySuccessor).toHaveBeenCalledOnce();
      expect(restore).not.toHaveBeenCalled();
      expect(useMultiplayerDraftStore.getState().error).toBeNull();
      return;
    }
    if (afterLease) {
      const retained = await gamePersistence.loadP2PHostSessionStrict(gameId);
      if (!retained) throw new Error("Expected the admitted predecessor");
      if (scenario === "start after lease") {
        const save = gamePersistence.saveDraftRoomHostStrict;
        const startGate = new Promise<void>((resolve) => { releasePredecessor = resolve; });
        const commitStart = vi.spyOn(gamePersistence, "saveDraftRoomHostStrict").mockImplementationOnce(async (...args) => {
          await startGate;
          return save(...args);
        });
        predecessorWork = host.startPregameGame();
        void predecessorWork.catch(() => {});
        await vi.waitFor(() => expect(commitStart).toHaveBeenCalledWith(
          expect.objectContaining({ gameStarted: true }), expect.any(Function), expect.anything(),
        ));
      } else {
        await host.startPregameGame();
        await setup;
        terminalKey = retained.sessionKey;
        const persist = terminalPersistence.commitP2PTerminalResult;
        const terminalGate = new Promise<void>((resolve) => { releasePredecessor = resolve; });
        const commitTerminal = vi.spyOn(terminalPersistence, "commitP2PTerminalResult").mockImplementationOnce(async (result) => {
          await terminalGate;
          return persist(result);
        });
        predecessorWork = host.submitAction({ type: "Concede", data: { player_id: 0 } }, 0);
        void predecessorWork.catch(() => {});
        await vi.waitFor(() => expect(commitTerminal).toHaveBeenCalledOnce());
      }
      const decide = gamePersistence.loadDraftRoomHostStartStrict;
      const decision = vi.spyOn(gamePersistence, "loadDraftRoomHostStartStrict").mockImplementationOnce(async (...args) => {
        await handoffForDecision;
        return decide(...args);
      });
      const handoffForDecision = new Promise<void>((resolve) => { releaseSuccessor = resolve; });
      takeover = store.startMatch(takeoverAbort.signal);
      await vi.waitFor(() => expect(decision).toHaveBeenCalledOnce());
      expect(decision.mock.calls[0][3]()).toBe(true);

      if (scenario === "start after lease") {
        releasePredecessor?.();
        await expect(predecessorWork).rejects.toThrow("Draft room authority is no longer current");
        expect(await gamePersistence.loadP2PHostSessionStrict(gameId)).toMatchObject({
          sessionKey: retained.sessionKey, gameStarted: false,
        });
        expect(await loadP2PSession(gameId)).toBeNull();
        takeoverAbort.abort();
        return;
      }
      releasePredecessor?.();
      await vi.waitFor(async () => expect(await terminalPersistence.loadP2PTerminalResult(retained.sessionKey)).not.toBeNull());
      releaseSuccessor?.();
      await expect(takeover).resolves.toBeNull();
      expect(subscribeSuccessor).not.toHaveBeenCalled();
      expect(destroySuccessor).toHaveBeenCalledOnce();
      return;
    }
    if (scenario === "empty-row takeover" || scenario === "start after empty read") {
      await host.startPregameGame();
      await setup;
      const committed = await gamePersistence.loadP2PHostSessionStrict(gameId);
      const retained = await loadP2PSession(gameId);
      expect(committed?.gameStarted).toBe(true);
      expect(retained?.playerToken).toBe(committed?.playerTokens[1]);
      if (!retained || !committed) throw new Error("Expected Start and its delivered token before handoff");
      guest.dispose();
      host.dispose();
      const restore = vi.spyOn(WasmAdapter.prototype, "resumeMultiplayerHostState");
      releaseSuccessor?.();
      await vi.waitFor(() => expect(restore).toHaveBeenCalledOnce());
      await expect(takeover).resolves.toBe(gameId);
      const returning = connectPair(accept, hostPeerId, peer.id);
      guest = new P2PGuestAdapter(
        { player: guestLaunch.localDeck }, peer, hostPeerId, returning.guest, retained.playerToken,
        undefined, admission.credential, gameId, retained.authority, false, { playerId: 1, binding: admission.binding },
      );
      const rejoined = guest.initializeGame();
      void rejoined.catch(() => {});
      await guest.initialize();
      await expect(rejoined).resolves.toMatchObject({ events: expect.any(Array) });
      expect((await guest.getState()).waiting_for.type).toBe("ChooseStartingPlayer");
      expect(await returning.host.getSentMessages()).toContainEqual(expect.objectContaining({
        type: "reconnect_ack", assignedPlayerId: 1,
      }));
      await expect(gamePersistence.saveDraftRoomHostStrict({
        ...committed, sessionKey: crypto.randomUUID(), gameStarted: false, playerTokens: {},
      }, () => true)).rejects.toThrow("Draft room authority is no longer current");
      expect(await gamePersistence.loadP2PHostSessionStrict(gameId)).toMatchObject({
        gameStarted: true, sessionKey: committed.sessionKey, playerTokens: committed.playerTokens,
      });
      return;
    }
    if (scenario === "start takeover" || scenario === "slow restore") {
      const stale = await gamePersistence.loadP2PHostSessionStrict(gameId);
      expect(stale?.gameStarted).toBe(false);
      if (!stale) throw new Error("Expected a saved pregame room");
      await host.startPregameGame();
      await setup;
      const saved = await gamePersistence.loadP2PHostSessionStrict(gameId);
      expect(saved?.gameStarted).toBe(true);
      const retained = await loadP2PSession(gameId);
      expect(retained?.playerToken).toBe(saved?.playerTokens[1]);
      if (!retained || !saved) throw new Error("Expected a committed room and guest token");
      guest.dispose();
      host.dispose();

      const resume = WasmAdapter.prototype.resumeMultiplayerHostState;
      let allowRestore!: () => void;
      const restoreGate = new Promise<void>((resolve) => { allowRestore = resolve; });
      const restore = vi.spyOn(WasmAdapter.prototype, "resumeMultiplayerHostState");
      if (scenario === "slow restore") {
        restore.mockImplementationOnce(async function (this: WasmAdapter, ...args) {
          await restoreGate;
          return resume.apply(this, args);
        });
      }
      const state = await gamePersistence.loadGameStrict(gameId);
      if (!state) throw new Error("Expected a committed checkpoint");
      host = openHost(scenario === "start takeover" ? { session: stale } : { session: saved, state });
      const initializing = host.initialize();
      void initializing.catch(() => {});
      try {
        if (scenario === "start takeover") {
          await initializing;
          expect(await host.resumeRestoredGameState()).toMatchObject({ snapshot: expect.any(Object) });
        } else {
          await vi.waitFor(() => expect(restore).toHaveBeenCalledOnce());
        }
        const returning = connectPair(accept, hostPeerId, peer.id);
        guest = new P2PGuestAdapter(
          { player: guestLaunch.localDeck }, peer, hostPeerId, returning.guest, retained.playerToken,
          undefined, admission.credential, gameId, retained.authority, false, { playerId: 1, binding: admission.binding },
        );
        const reconnecting = vi.fn();
        guest.onEvent(reconnecting);
        const rejoined = guest.initializeGame();
        void rejoined.catch(() => {});
        if (scenario === "slow restore") {
          vi.useFakeTimers({ toFake: ["setTimeout", "clearTimeout"] });
        }
        try {
          await guest.initialize();
          if (scenario === "slow restore") {
            const assertPrivateUntilProof = (conn: TransportConnection) => vi.waitFor(async () => {
              const messages = await (conn as unknown as FakeDataConnection).getSentMessages();
              expect(messages).toContainEqual(expect.objectContaining({ type: "draft_room_challenge" }));
              expect(messages).not.toContainEqual(expect.objectContaining({ type: "guest_deck" }));
              expect(messages).not.toContainEqual(expect.objectContaining({ type: "reconnect" }));
              expect(JSON.stringify(messages)).not.toContain(admission.credential);
            });
            await assertPrivateUntilProof(returning.guest);
            await vi.advanceTimersByTimeAsync(15_000);
            expect(reconnecting).toHaveBeenCalledWith(expect.objectContaining({ type: "reconnecting" }));
            expect(reconnecting).not.toHaveBeenCalledWith(expect.objectContaining({ type: "reconnectFailed" }));
            await vi.advanceTimersByTimeAsync(1_000);
            expect(dial).toHaveBeenCalledOnce();
            await assertPrivateUntilProof(dial.mock.results[0].value);
            allowRestore();
            await initializing;
          }
          await expect(rejoined).resolves.toMatchObject({ events: expect.any(Array) });
          expect((await guest.getState()).waiting_for.type).toBe("ChooseStartingPlayer");
          if (scenario === "start takeover") {
            expect(await returning.host.getSentMessages()).toContainEqual(expect.objectContaining({
              type: "reconnect_ack", assignedPlayerId: 1,
            }));
          }
        } finally {
          vi.useRealTimers();
        }
      } finally {
        allowRestore();
        await initializing.catch(() => {});
      }
      return;
    }
    if (scenario === "failed close" || scenario === "close takeover") {
      const stale = await gamePersistence.loadP2PHostSessionStrict(gameId);
      if (!stale) throw new Error("Expected the pre-close admission record");
      const dispose = vi.spyOn(host, "dispose");
      const guestEvents = vi.fn();
      guest.onEvent(guestEvents);
      if (scenario === "close takeover") {
        const save = gamePersistence.saveDraftRoomHostStrict;
        let resumeWrite!: () => void;
        const blocked = new Promise<void>((resolve) => { resumeWrite = resolve; });
        const write = vi.spyOn(gamePersistence, "saveDraftRoomHostStrict").mockImplementationOnce(async (...args) => {
          await blocked;
          return save(...args);
        });
        const close = expect(host.terminateGame()).rejects.toThrow("authority is no longer current");
        let successor: P2PHostAdapter | undefined;
        try {
          await vi.waitFor(() => expect(write).toHaveBeenCalledOnce());
          successor = openHost({ session: stale });
          await successor.initialize();
          expect(successor.isDraftRoomUnavailable()).toBe(true);
          expect.soft((await gamePersistence.loadP2PHostSessionStrict(gameId))?.draftRoom?.closed).toBe(true);
        } finally {
          resumeWrite();
          if (successor) host = successor;
          await close;
        }
      } else {
        vi.spyOn(gamePersistence, "saveDraftRoomHostStrict").mockRejectedValueOnce(new Error("close write failed"));
        await expect(host.terminateGame()).rejects.toThrow("close write failed");
      }
      expect(dispose).toHaveBeenCalledOnce();
      await vi.waitFor(() => expect(guestEvents).toHaveBeenCalledWith(expect.objectContaining({ type: "gameOver", roomClosed: true })));
      expect((await gamePersistence.loadP2PHostSession(gameId))?.draftRoom?.closed).toBe(true);
      guest.dispose();
      if (scenario === "failed close") {
        host = openHost({ session: stale });
        await host.initialize();
        expect(host.isDraftRoomUnavailable()).toBe(true);
      }
      const attempted = connectPair(accept, hostPeerId, peer.id);
      guest = new P2PGuestAdapter(
        { player: guestLaunch.localDeck }, peer, hostPeerId, attempted.guest, undefined, undefined,
        admission.credential, gameId, undefined, false, { playerId: 1, binding: admission.binding },
      );
      const refused = expect(guest.initializeGame()).rejects.toThrow("Draft room is closed");
      await guest.initialize();
      await refused;
      expect(await attempted.host.getSentMessages()).toContainEqual(expect.objectContaining({
        type: "kick", roomClosed: true,
      }));
      return;
    }
    if (scenario === "setup retry") {
      vi.spyOn(host as unknown as { sendGameSetup(): Promise<boolean> }, "sendGameSetup")
        .mockResolvedValueOnce(false);
      const close = first.host.close.bind(first.host);
      vi.spyOn(first.host, "close").mockImplementation(() => {
        close();
        first.guest.close();
      });
    } else {
      first.host.close();
      first.guest.close();
    }
    await host.startPregameGame();
    if (scenario === "disconnect controls") {
      const attached = vi.fn();
      host.onEvent(attached);
      host.publishPendingDisconnect(attached);
      expect(attached).toHaveBeenCalledWith(expect.objectContaining({ type: "opponentDisconnectedWithChoice", playerId: 1 }));
      expect(attached).not.toHaveBeenCalledWith(expect.objectContaining({ type: "gamePaused" }));
      await expect(setup).resolves.toMatchObject({ events: expect.any(Array) });
      await vi.waitFor(() => expect(attached).toHaveBeenCalledWith(expect.objectContaining({ type: "gameResumed" })));
    } else {
      await expect(setup).resolves.toMatchObject({ events: expect.any(Array) });
      expect(dial).toHaveBeenCalledOnce();
    }

  } finally {
    if (storeTakeover) {
      takeoverAbort.abort();
      releaseSuccessor?.();
      releasePredecessor?.();
      matchPage?.unmount();
      await takeover;
      await recoveringClosed;
      await predecessorWork?.catch(() => {});
      store.reset();
      if (terminalKey) await terminalPersistence.clearP2PTerminalResult(terminalKey);
    }
    if (closing) vi.useRealTimers();
    guest?.dispose();
    host.dispose();
    await gamePersistence.clearP2PHostSession(gameId);
    await gamePersistence.clearGame(gameId);
    await clearP2PSession(gameId);
  }
}, 45_000);

it.each([false, true])("loads the bot's selected occurrence and drives its opening prompt (reversed: %s)", async (reversed) => {
  vi.stubGlobal("Worker", class {
    constructor() { throw new Error("force the production main-thread fallback"); }
  });
  vi.stubGlobal("fetch", vi.fn(async (input: RequestInfo | URL) =>
    String(input) === "/card-data.json" ? new Response(cardDatabaseJson) : new Response(null, { status: 404 })));
  const draftBytes = await readFile(resolve(__dirname, "../../wasm/draft_wasm_bg.wasm"));
  await initDraft({ module_or_path: await WebAssembly.compile(draftBytes) });

  const peer = { id: "phase-draft-bot", destroyed: false, disconnected: false,
    on() { return this; }, off() { return this; }, destroy() {},
  } as unknown as TransportPeer;
  vi.spyOn(connection, "hostRoom").mockResolvedValue({
    peer, peerId: peer.id, roomCode: "ABCDE", onGuestConnected: () => () => {}, destroy() {},
  });
  const initialize = vi.spyOn(P2PDraftHost.prototype, "prepareInstallation");

  const store = useMultiplayerDraftStore.getState();
  const preferences = usePreferencesStore.getState();
  const forestArtId = "baf8a774-65f3-431e-b084-328ff1000895";
  usePreferencesStore.setState({
    artChain: [],
    artOverrides: {
      [forestOracle]: { scryfallId: forestArtId, setCode: "otj", collectorNumber: "276" },
    },
  });
  vi.spyOn(scryfall, "getCardPrintings").mockImplementation(async (oracleId) =>
    oracleId === forestOracle ? [{
      id: forestArtId, set: "otj", set_name: "Outlaws of Thunder Junction", collector_number: "276",
      released_at: "2024-04-19", border_color: "black", frame_effects: [], full_art: false, faces: [],
    }] : []);
  const submitAi = vi.spyOn(WasmAdapter.prototype, "submitAiActionProposal");
  try {
    expect(await store.hostDraft({
      poolInput: ratPools.Sealed, kind: "Sealed", podSize: 4, hostDisplayName: "Host",
      tournamentFormat: "Swiss", podPolicy: "Competitive",
    })).toEqual({ status: "opened" });
    const [pod] = initialize.mock.contexts;
    expect(pod).toBeInstanceOf(P2PDraftHost);

    const adapter = Reflect.get(pod as P2PDraftHost, "adapter") as DraftAdapter;
    const sealedPool: PoolInput = {
      ...ratPools.Sealed,
      data: {
        ...ratPools.Sealed.data,
        pools: ratPools.Sealed.data.pools.map((pool) => ({
          ...pool,
          pack_variants: pool.pack_variants.map((variant) => ({
            ...variant,
            contents: [
              ...variant.contents,
              ...Array.from({ length: 3 }, (_, index) => ({ ...variant.contents[0], slot: `extra-${index}` })),
            ],
          })),
        })),
      },
    };
    await adapter.createMultiplayerDraft(
      sealedPool, [{ type: "Human", player_id: 0, display_name: "Host" },
        { type: "Bot", name: "Bot 1" },
        { type: "Human", player_id: 2, display_name: "Retiring" },
        { type: "Bot", name: "Bot 3" }],
      "Sealed", 117, "bot-proof", "Swiss", "Competitive", 0,
    );
    const snapshot = JSON.parse(await adapter.exportSession());
    const elves = (id: string, set_code: string, collector_number: string, rarity: string,
      finish: "nonfoil" | { foil: string }): DraftCardInstance => ({
      instance_id: id, name: "Llanowar Elves", set_code, collector_number, rarity,
      printing: { set_code, collector_number, finish },
      colors: ["G"], cmc: 1, type_line: "Creature — Elf Druid",
    });
    // The two rare printings score above the common printings. The 23-slot
    // spell budget leaves both earlier copies outside the deck in either order.
    const lead = elves("lead", "m19", "314", "common", "nonfoil");
    const first = elves("common", "dom", "168", "common", reversed ? foilFinish : "nonfoil");
    const selected = elves("rare", "sld", "1129", "rare", reversed ? "nonfoil" : foilFinish);
    const fillers = Array.from({ length: 22 }, (_, index) => elves(`filler-${index}`, "sld", "800", "rare", "nonfoil"));
    const botPool = [lead, ...(reversed ? [selected, first] : [first, selected]), ...fillers];
    // Fill the rest of the required Sealed pool with lower-scoring copies of the
    // same card so an earlier test loading the card database can't change the picks.
    const reserves = Array.from({ length: snapshot.pools[1].length - botPool.length },
      (_, index) => ({ ...lead, instance_id: `reserve-${index}` }));
    snapshot.pools[1] = [...botPool, ...reserves];
    await adapter.importSession(JSON.stringify(snapshot), 0);
    const human = (await adapter.getViewForSeat(0)).pool.find((copy) =>
      typeof copy.printing?.resolved_finish === "object");
    if (!human) throw new Error("expected an opened human foil");
    await adapter.submitDeckForSeat(0, [ratName, ...Array<string>(39).fill("Forest")], [], undefined,
      [human.instance_id, ...Array<null>(39).fill(null)]);
    const retiring = (await adapter.getViewForSeat(2)).pool.find((copy) =>
      typeof copy.printing?.resolved_finish === "object");
    if (!retiring) throw new Error("expected an opened foil for the retiring seat");
    await adapter.submitDeckForSeat(2, [ratName, ...Array<string>(39).fill("Forest")], [], undefined,
      [retiring.instance_id, ...Array<null>(39).fill(null)]);
    const view = await adapter.replaceSeatWithBot(2, "Retiring's pilot");
    expect(view.seats[2].is_bot).toBe(true);
    expect(view.deck_submission_open).toBe(false);
    const before = await adapter.exportSession();

    const suggest = vi.spyOn(DraftAdapter.prototype, "getBotDeck");
    const runtime = pod as unknown as {
      dispatchMatchLaunch(pairing: PairingView, view: DraftPlayerView): Promise<void>;
    };
    await runtime.dispatchMatchLaunch(podPairing(`bot-${reversed}`, 0, 1), view);
    expect(suggest).toHaveBeenCalledExactlyOnceWith(1);
    const suggestion = await suggest.mock.results[0].value;
    expect(suggestion.main_copy_ids).toEqual([selected.instance_id, ...fillers.map((copy) => copy.instance_id)]);
    expect(suggestion.main_copy_ids?.[0]).toBe(snapshot.pools[1][reversed ? 1 : 2].instance_id);
    expect(suggestion.main_copy_ids).not.toContain(lead.instance_id);
    expect(suggestion.main_copy_ids).not.toContain(first.instance_id);
    expect(await adapter.exportSession()).toBe(before);

    const launch = useMultiplayerDraftStore.getState().matchPairing;
    if (launch?.type !== "Bot") throw new Error("expected a bot launch");
    expect(launch.deckPayload.player.acceptedRegistration?.main_slots[0]).toMatchObject({
      kind: "physical", name: ratName, printing: { finish: foilFinish },
    });
    // CR 100.4b: the unused physical copies remain in the Limited sideboard.
    expect(launch.deckPayload.opponent.acceptedRegistration?.sideboard.slice(0, 2)).toEqual(
      [lead, first].map(({ name, printing }) => expect.objectContaining({ name, printing: expect.objectContaining(printing!) })),
    );
    expect(launch.deckPayload.opponent.printings).toEqual(expect.arrayContaining([
      { section: "main_deck", name: "Forest", count: 17, printing: virtualForestPrinting },
    ]));
    usePreferencesStore.setState({ artOverrides: {} });
    await runtime.dispatchMatchLaunch(podPairing(`pilot-${reversed}`, 0, 2), view);
    const pilot = useMultiplayerDraftStore.getState().matchPairing;
    if (pilot?.type !== "Bot") throw new Error("expected a launch against the replaced seat");
    expect(pilot.deckPayload.opponent.acceptedRegistration?.main_slots[0]).toMatchObject({
      kind: "physical", name: ratName, printing: { finish: foilFinish },
    });
    expect(suggest).toHaveBeenCalledTimes(1);
    await runtime.dispatchMatchLaunch(podPairing(`bot-${reversed}`, 0, 1), view);
    expect(suggest).toHaveBeenCalledTimes(1);
    expect(useMultiplayerDraftStore.getState().matchPairing).toEqual(launch);

    expect(await store.startMatch()).toBe(`draft-match-${launch.matchId}`);
    const wasm = useMultiplayerDraftStore.getState().matchAdapter as WasmAdapter;
    const waiting = (await wasm.getState()).waiting_for;
    if (waiting.type === "ChooseStartingPlayer" && waiting.data.player === 0) {
      await dispatchAction({ type: "ChooseStartingPlayer", data: { player: 0 } });
      await vi.waitFor(() => expect(isDispatchIdle()).toBe(true));
    }
    await vi.waitFor(async () => {
      const index = submitAi.mock.calls.findIndex(([proposal]) =>
        proposal.actor === 1 && proposal.action.type === "MulliganDecision");
      expect(index).toBeGreaterThanOrEqual(0);
      await expect(submitAi.mock.results[index].value).resolves.toMatchObject({ status: "applied" });
    }, { timeout: 10_000 });

    const state = JSON.parse(await wasm.exportPersistenceState()).state as GameState;
    expect(state.waiting_for.type).toBe("MulliganDecision");
    const inventory = (seat: number) => [...state.players[seat].hand, ...state.players[seat].library]
      .map((id) => state.objects[id]);
    const expected = { set_code: "sld", collector_number: "1129", resolved_finish: selected.printing!.finish };
    expect(inventory(1)).toContainEqual(expect.objectContaining({
      name: selected.name, printing: expect.objectContaining(expected), base_printing: expect.objectContaining(expected),
    }));
    expect(inventory(1).filter((card) => card.name === selected.name)).toHaveLength(23);
    expect(inventory(1)).not.toContainEqual(expect.objectContaining({
      printing: expect.objectContaining({ set_code: "dom", collector_number: "168" }),
    }));
    expect(inventory(1)).toContainEqual(expect.objectContaining({
      name: "Forest", printing: expect.objectContaining(virtualForestPrinting),
    }));
    expect(inventory(0)).toContainEqual(expect.objectContaining({
      name: ratName, printing: expect.objectContaining({ ...ratPrinting, resolved_finish: foilFinish }),
    }));
  } finally {
    store.reset();
    usePreferencesStore.setState({ artChain: preferences.artChain, artOverrides: preferences.artOverrides });
  }
}, 40_000);

// Phyrexian Altar ("Sacrifice a creature: Add one mana of any color."), Gravecrawler ("You may cast this card from
// your graveyard as long as you control a Zombie."), Walking Corpse, Altar of the Brood and Soul Warden: casting
// Gravecrawler and sacrificing it to the Altar repeats a board state, which a held Tournament key records.
it.each([true, false])("keeps a key re-pressed during a disconnect pause from completing the first hold's loop after the reconnect (re-press %s)", async (repress) => {
  vi.stubGlobal("Worker", class {
    constructor() { throw new Error("force the production main-thread fallback"); }
  });
  vi.stubGlobal("fetch", vi.fn(async (input: RequestInfo | URL) =>
    String(input) === "/card-data.json" ? new Response(cardDatabaseJson) : new Response(null, { status: 404 })));
  const peer = { id: "phase-loop-host", destroyed: false, disconnected: false,
    on() { return this; }, off() { return this; }, destroy() {},
  } as unknown as TransportPeer;
  let accept!: (connection: TransportConnection) => void;
  const swamps = { main_deck: Array<string>(20).fill("Swamp"), sideboard: [], commander: [] };
  const host = new P2PHostAdapter({ player: swamps, opponent: swamps }, peer, (handler) => {
    accept = handler;
    return () => {};
  }, 2, { ...FORMAT_DEFAULTS.Freeform, allow_debug_actions: true }, { match_type: "Bo1", loop_detection: { type: "Tournament" } });
  type Trusted = { objects: Record<string, { name: string }>; stack: unknown[]; phase: string; waiting_for: { type: string; data?: { player?: number } } };
  const trusted = () => (JSON.parse(engine.export_game_state_json()) as { state: Trusted }).state;
  const named = (name: string) => Number(Object.entries(trusted().objects).find(([, object]) => object.name === name)![0]);
  const HELD: GameAction = { type: "SetLoopRecordingKey", data: { key: { Held: { scope: "AllTurns" } } } };
  const RELEASED: GameAction = { type: "SetLoopRecordingKey", data: { key: "Released" } };
  let guest: P2PGuestAdapter | undefined;
  let reconnect: P2PGuestAdapter | undefined;
  try {
    const joined = vi.fn();
    const away = vi.fn();
    host.onEvent((event) => {
      if (event.type === "roomFull") joined();
      if (event.type === "opponentDisconnectedWithChoice") away();
    });
    await host.initialize();
    const initial = connectPair(accept);
    guest = new P2PGuestAdapter({ player: swamps }, peer, peer.id, initial.guest);
    await guest.initialize();
    await vi.waitFor(() => expect(joined).toHaveBeenCalled());
    await host.initializeGame();
    await guest.initializeGame();
    const setup = (await initial.host.getSentMessages() as P2PMessage[]).find((frame) => frame.type === "game_setup");
    if (!setup?.playerToken) throw new Error("game setup did not admit a reconnect token");
    let seat1: P2PGuestAdapter = guest;
    const submit = (seat: number, action: GameAction) => seat === 0 ? host.submitAction(action, 0) : seat1.submitAction(action, 1);
    await submit(trusted().waiting_for.data!.player!, { type: "ChooseStartingPlayer", data: { player: 0 } });
    for (const seat of [0, 1]) await submit(seat, { type: "MulliganDecision", data: { choice: { type: "Keep" } } });
    for (let i = 0; i < 10; i++) {
      const state = trusted();
      if (state.phase === "PreCombatMain" && state.waiting_for.type === "Priority" && state.waiting_for.data!.player === 0) break;
      await submit(state.waiting_for.data!.player!, { type: "PassPriority" });
    }
    const create = (card_name: string, zone: string) => submit(0, { type: "Debug", data: { type: "CreateCard",
      data: { card_name, owner: 0, zone, run_etb: false, nonlegendary: false, creation_kind: "Card", count: 1 } } } as GameAction);
    for (const name of ["Phyrexian Altar", "Walking Corpse", "Swamp", "Altar of the Brood", "Soul Warden"]) await create(name, "Battlefield");
    await create("Gravecrawler", "Graveyard");
    const altar = named("Phyrexian Altar");
    const crawler = named("Gravecrawler");
    /** Plays the stack out; returns the prompt that ends it: an empty-stack priority or a loop offer. */
    const settle = async () => {
      for (let i = 0; i < 60; i++) {
        const { waiting_for: waiting, stack } = trusted();
        if (waiting.type === "LoopShortcut" || (waiting.type === "Priority" && stack.length === 0)) return waiting.type;
        if (waiting.type === "Priority") {
          await submit(waiting.data!.player!, { type: "PassPriority" });
          continue;
        }
        const legal = (await host.getLegalActions()).actions;
        const pick = legal.find((action) => JSON.stringify(action).includes('"Black"'))
          ?? legal.find((action) => JSON.stringify(action) === JSON.stringify({ type: "SelectCards", data: { cards: [crawler] } }))
          ?? legal[0];
        await submit(waiting.data?.player ?? 0, pick);
      }
      throw new Error("the stack never settled");
    };
    /** Even halves cast Gravecrawler from the graveyard; odd halves sacrifice it to Phyrexian Altar for mana. */
    const half = async (at: number) => {
      await submit(0, at % 2 === 0
        ? { type: "CastSpell", data: { object_id: crawler, card_id: crawler, targets: [], payment_mode: { type: "Auto" } } } as GameAction
        : { type: "ActivateAbility", data: { source_id: altar, ability_index: 0, payment_mode: { type: "Auto" } } } as GameAction);
      return settle();
    };

    await host.submitAction(HELD, 0);
    expect(await half(0)).toBe("Priority");
    guest.dispose();
    initial.host.simulateClose();
    await vi.waitFor(() => expect(away).toHaveBeenCalled());
    if (repress) {
      await host.submitAction(RELEASED, 0);
      await host.submitAction(HELD, 0);
    }
    const resumed = connectPair(accept);
    reconnect = new P2PGuestAdapter({ player: swamps }, peer, peer.id, resumed.guest, setup.playerToken);
    await reconnect.initialize();
    await reconnect.initializeGame();
    seat1 = reconnect;

    if (!repress) {
      expect(await half(1)).toBe("LoopShortcut");
      return;
    }
    expect(await half(1)).toBe("Priority");
    let offered = false;
    for (let at = 2; at < 16 && !offered; at++) offered = (await half(at)) === "LoopShortcut";
    expect(offered).toBe(true);
  } finally {
    reconnect?.dispose();
    guest?.dispose();
    host.dispose();
  }
}, 60_000);
