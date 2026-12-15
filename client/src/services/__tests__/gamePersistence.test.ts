import { FifoWebLocks } from "../../test/helpers/fifoWebLocks";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import type {
  CustomFormatRules,
  EngineAdapter,
  FormatConfig,
  GameState,
  TrustedGameStateEnvelope,
} from "../../adapter/types";
import { persistedGameStateView } from "../../adapter/types";
import { ACTIVE_GAME_KEY, GAME_CHECKPOINTS_PREFIX, GAME_KEY_PREFIX } from "../../constants/storage";
import { buildEngineAdapterMock } from "../../test/factories/engineAdapterFactory";
import { gameObjectFactory } from "../../test/factories/gameObjectFactory";
import { buildGameState, buildPriorityWaitingFor, gameStateFactory } from "../../test/factories/gameStateFactory";
import type * as GamePersistence from "../gamePersistence";

vi.mock("idb-keyval", () => ({
  createStore: vi.fn(() => ({})),
  del: vi.fn().mockResolvedValue(undefined),
  get: vi.fn().mockResolvedValue(undefined),
  keys: vi.fn().mockResolvedValue([]),
  set: vi.fn().mockResolvedValue(undefined),
  setMany: vi.fn().mockResolvedValue(undefined),
}));

import { del as idbDel, get as idbGet, keys as idbKeys, set as idbSet, setMany as idbSetMany } from "idb-keyval";
import {
  clearFullTerminalCleanupStrict,
  clearGame,
  clearGameStrict,
  clearNativeSoloSession,
  clearOnlineSession,
  listFullTerminalCleanupStrict,
  markNativeSoloSessionTerminal,
  loadGame,
  loadFullTerminalCleanupStrict,
  loadGameStrict,
  loadCheckpoints,
  loadP2PHostSession,
  migratePersistedGameState,
  saveAuthoritativeGame,
  saveAuthoritativeGameStrict,
  saveFullTerminalCleanupStrict,
  saveGame,
  saveOwnedLocalGame,
  saveResumableGameStrict,
  saveP2PHostSession,
  saveActiveGame,
} from "../gamePersistence";
import { saveWsSession, type WsSessionData } from "../multiplayerSession";
import type { FullTerminalCleanupObligation } from "../gamePersistence";

function fixtureState(): GameState {
  return buildGameState({
    players: [],
    rng_seed: 42,
    waiting_for: buildPriorityWaitingFor(),
  });
}

function customCommandZoneMinimumRules(): CustomFormatRules {
  return {
    id: 7,
    structural: {
      starting_life: 20,
      min_players: 2,
      max_players: 4,
      deck_size: { type: "Minimum", data: 60 },
      singleton: false,
      command_zone_mode: {
        Enabled: {
          commander_damage_threshold: null,
          eligibility_rule: "FreeformAnyCastableCard",
        },
      },
      range_of_influence: null,
      team_based: false,
      sideboard_policy: { type: "Unlimited" },
      default_deck_copy_limit: { type: "Unlimited" },
    },
    legality: {
      legal_sets: null,
      banned: [],
      restricted: [],
      legacy: {
        mana_burn: "Modern",
        damage_timing: "Modern",
        wish_scope: "PostM10SideboardOnly",
        legend_rule_scope: "Modern",
      },
    },
  };
}

describe("game persistence", () => {
  beforeEach(() => {
    vi.clearAllMocks();
    localStorage.clear();
    vi.mocked(idbDel).mockResolvedValue(undefined);
    vi.mocked(idbGet).mockReset();
    vi.mocked(idbGet).mockResolvedValue(undefined);
    vi.mocked(idbKeys).mockReset();
    vi.mocked(idbKeys).mockResolvedValue([]);
    vi.mocked(idbSet).mockReset();
    vi.mocked(idbSet).mockResolvedValue(undefined);
    vi.mocked(idbSetMany).mockReset().mockResolvedValue(undefined);
  });

  it("rechecks ownership after the tombstone lookup within the write lock", async () => {
    let finishLookup!: () => void;
    vi.mocked(idbGet).mockImplementationOnce(() => new Promise((resolve) => {
      finishLookup = () => resolve(undefined);
    }));
    let owns = true;
    const writing = saveOwnedLocalGame("same-game", fixtureState(), () => owns, []);
    await vi.waitFor(() => expect(idbGet).toHaveBeenCalledOnce());
    owns = false;
    finishLookup();

    await expect(writing).resolves.toBe(false);
    expect(idbSet).not.toHaveBeenCalled();
    expect(idbSetMany).not.toHaveBeenCalled();
  });

  it("reports an atomic save and ring write failure to the current caller", async () => {
    const state = { state: fixtureState(), precast_shortcut_runtime: null };
    const error = new Error("quota exceeded");
    vi.mocked(idbSetMany).mockRejectedValueOnce(error);

    await expect(saveOwnedLocalGame("game", state, () => true, [])).rejects.toBe(error);
    expect(idbSetMany).toHaveBeenCalledExactlyOnceWith([
      [GAME_KEY_PREFIX + "game", state],
      [GAME_CHECKPOINTS_PREFIX + "game", []],
    ], expect.anything());
    expect(idbSet).not.toHaveBeenCalled();
  });

  describe("ordinary checkpoint worker", () => {
    const gameId = "ordinary";
    const key = GAME_KEY_PREFIX + gameId;
    const envelope = { state: fixtureState(), precast_shortcut_runtime: { private: true } };
    const json = JSON.stringify(envelope);
    let persistence: typeof GamePersistence;
    let save: typeof saveOwnedLocalGame;
    const worker = {
      onmessage: null as ((event: MessageEvent) => void) | null,
      onerror: null as (() => void) | null,
      postMessage: vi.fn<(request: { id: number; key: string; json: string }) => void>(),
      terminate: vi.fn(),
      reply(data: unknown) {
        this.onmessage?.(new MessageEvent("message", { data }));
      },
    };

    beforeEach(async () => {
      // Each case needs a fresh document-lifetime worker, not the static import's singleton.
      vi.resetModules();
      worker.onmessage = null;
      worker.onerror = null;
      vi.stubGlobal("Worker", function () { return worker; });
      vi.stubGlobal("navigator", { locks: new FifoWebLocks() });
      persistence = await import("../gamePersistence");
      save = persistence.saveOwnedLocalGame;
    });

    afterEach(() => vi.unstubAllGlobals());

    async function warmUp() {
      await expect(save(gameId, json, () => true)).resolves.toBe(true);
      expect(idbSet).toHaveBeenCalledExactlyOnceWith(key, envelope, expect.anything());
      vi.mocked(idbSet).mockClear();
      vi.mocked(idbGet).mockClear();
      worker.reply({ type: "ready" });
    }

    it("writes every authorized position in order without main-thread puts", async () => {
      await warmUp();
      const payloads = [1, 2, 3].map((turn_number) => JSON.stringify({ state: { ...envelope.state, turn_number } }));
      const writes = payloads.map((payload) => save(gameId, payload, () => true));
      for (const [index, payload] of payloads.entries()) {
        await vi.waitFor(() => expect(worker.postMessage).toHaveBeenCalledTimes(index + 1));
        const [request] = worker.postMessage.mock.calls[index];
        expect(request).toMatchObject({ key, json: payload });
        worker.reply({ type: "result", id: request.id, saved: true });
      }
      expect(await Promise.all(writes)).toEqual([true, true, true]);
      expect(idbSet).not.toHaveBeenCalled();
      expect(idbSetMany).not.toHaveBeenCalled();
    });

    async function holdDrawSave() {
      await warmUp();
      const card = gameObjectFactory.withId(10).ownedBy(0).inLibrary().build();
      const scry = gameStateFactory.withPlayers({ id: 0, library: [card.id] }, 1).withObjects(card)
        .waitingFor({ type: "ScryChoice", data: { player: 0, cards: [card.id] } }).build();
      const drawn = {
        state: gameStateFactory.withPlayers({ id: 0, hand: [card.id] }, 1)
          .withObjects({ ...card, zone: "Hand" }).build(),
      };
      const records = new Map<string, unknown>([[key, { state: scry }]]);
      vi.mocked(idbGet).mockImplementation(async (id) => records.get(String(id)));
      vi.mocked(idbSet).mockImplementation(async (id, value) => { records.set(String(id), value); });
      const writing = save(gameId, JSON.stringify(drawn), () => true);
      await vi.waitFor(() => expect(worker.postMessage).toHaveBeenCalledOnce());
      const [request] = worker.postMessage.mock.calls[0];
      return {
        drawn,
        records,
        commit() {
          records.set(request.key, JSON.parse(request.json));
          worker.reply({ type: "result", id: request.id, saved: true });
          return writing;
        },
      };
    }

    it("waits for admitted writes before reading the same game's save and ring", async () => {
      const { drawn, records, commit } = await holdDrawSave();
      records.set(GAME_CHECKPOINTS_PREFIX + gameId, [envelope]);
      const game = persistence.loadGame(gameId);
      const strict = persistence.loadGameStrict(gameId);
      const ring = persistence.loadCheckpoints(gameId);

      await expect(persistence.loadGame("other")).resolves.toBeNull();
      expect(idbGet).not.toHaveBeenCalledWith(key, expect.anything());
      expect(idbGet).not.toHaveBeenCalledWith(GAME_CHECKPOINTS_PREFIX + gameId, expect.anything());
      await expect(commit()).resolves.toBe(true);
      await expect(game).resolves.toEqual(drawn);
      await expect(strict).resolves.toEqual(drawn);
      await expect(ring).resolves.toEqual([envelope]);
    });

    it("resumes and re-saves the completed draw instead of reopening Scry", async () => {
      // Use the same fresh persistence queue for the provider read and the store's re-save.
      const { loadGame, useGameStore } = await import("../../stores/gameStore");
      const { drawn, commit } = await holdDrawSave();
      const engine = buildEngineAdapterMock();
      const adapter: EngineAdapter = {
        ...engine,
        mutateLocal: vi.fn(),
        async resumeLocalGame(saved) {
          if (!saved) throw new Error("Missing resume seed");
          engine.getState.mockResolvedValue(persistedGameStateView(saved));
          return {
            kind: "installed",
            result: {
              snapshot: await engine.getSnapshot(),
              presentation: { outcome: "noop", automatedResolutionCount: 0, omittedEventCount: 0, logEntries: [] },
              eligible: [], persistence: { kind: "captured", captured: saved },
            },
          };
        },
      };
      try {
        const resuming = loadGame(gameId).then((saved) => {
          if (!saved) throw new Error("Missing saved game");
          return useGameStore.getState().resumeGame(gameId, adapter, saved, {});
        });
        await expect(commit()).resolves.toBe(true);
        await expect(resuming).resolves.toBe("installed");
        expect(useGameStore.getState().gameState).toEqual(drawn.state);
        expect(idbSet).toHaveBeenCalledExactlyOnceWith(key, drawn, expect.anything());
        expect(await loadGame(gameId)).toEqual(drawn);
      } finally {
        useGameStore.getState().reset();
      }
    });

    it("refuses a lost owner or a cleanup tombstone before posting", async () => {
      await warmUp();
      let owns = true;
      vi.mocked(idbGet).mockImplementationOnce(async () => {
        owns = false;
        return undefined;
      });
      await expect(save(gameId, json, () => owns)).resolves.toBe(false);
      vi.mocked(idbGet).mockResolvedValueOnce({ gameId });
      await expect(save(gameId, json, () => true)).resolves.toBe(false);
      expect(worker.postMessage).not.toHaveBeenCalled();
      expect(idbSet).not.toHaveBeenCalled();
    });

    it("holds the same-game lock until acknowledgement and releases it on failure", async () => {
      await warmUp();
      const first = save(gameId, json, () => true);
      const second = save(gameId, json, () => true);
      const ring = save(gameId, envelope, () => true, []);
      await vi.waitFor(() => expect(worker.postMessage).toHaveBeenCalledOnce());
      expect(idbGet).toHaveBeenCalledOnce();
      worker.reply({ type: "result", id: worker.postMessage.mock.calls[0][0].id, saved: true });
      await expect(first).resolves.toBe(true);
      await vi.waitFor(() => expect(worker.postMessage).toHaveBeenCalledTimes(2));
      expect(idbSetMany).not.toHaveBeenCalled();
      worker.reply({ type: "error", id: worker.postMessage.mock.calls[1][0].id, message: "quota exceeded" });
      await expect(second).rejects.toThrow("quota exceeded");
      await expect(ring).resolves.toBe(true);
      expect(idbSetMany).toHaveBeenCalledExactlyOnceWith([
        [key, envelope], [GAME_CHECKPOINTS_PREFIX + gameId, []],
      ], expect.anything());
      expect(idbSet).not.toHaveBeenCalled();
    });

    it("keeps warmed ordinary saves on main without cross-tab locks", async () => {
      vi.stubGlobal("navigator", {});
      await expect(save(gameId, json, () => true)).resolves.toBe(true);
      worker.reply({ type: "ready" });
      await expect(save(gameId, json, () => true)).resolves.toBe(true);
      expect(worker.postMessage).not.toHaveBeenCalled();
      expect(idbSet).toHaveBeenCalledTimes(2);
    });

    it("writes on main when worker construction fails", async () => {
      vi.stubGlobal("Worker", function () { throw new Error("Worker blocked"); });
      await expect(save(gameId, json, () => true)).resolves.toBe(true);
      expect(idbSet).toHaveBeenCalledExactlyOnceWith(key, envelope, expect.anything());
    });

    it("writes on main during startup and after the worker cannot open storage", async () => {
      await expect(save(gameId, json, () => true)).resolves.toBe(true);
      worker.reply({ type: "unavailable" });
      await expect(save(gameId, json, () => true)).resolves.toBe(true);
      expect(worker.postMessage).not.toHaveBeenCalled();
      expect(idbSet).toHaveBeenCalledTimes(2);
      expect(idbSet).toHaveBeenLastCalledWith(key, envelope, expect.anything());
    });

    it("falls back on a synchronous post failure but never replays a posted write", async () => {
      await warmUp();
      worker.postMessage.mockImplementationOnce(() => { throw new Error("Not posted"); });
      await expect(save(gameId, json, () => true)).resolves.toBe(true);
      expect(idbSet).toHaveBeenCalledExactlyOnceWith(key, envelope, expect.anything());
      vi.mocked(idbSet).mockClear();
      const pending = save(gameId, json, () => true);
      await vi.waitFor(() => expect(worker.postMessage).toHaveBeenCalledTimes(2));
      worker.onerror?.();
      await expect(pending).rejects.toThrow("Game save worker failed");
      expect(idbSet).not.toHaveBeenCalled();
      await expect(save(gameId, json, () => true)).resolves.toBe(true);
      expect(idbSet).toHaveBeenCalledExactlyOnceWith(key, envelope, expect.anything());
      expect(worker.postMessage).toHaveBeenCalledTimes(2);
    });
  });

  it("deletes the three exact game records in order before clearing matching active metadata", async () => {
    saveActiveGame({ id: "target", mode: "ai", difficulty: "Medium" });
    const keys = [GAME_CHECKPOINTS_PREFIX + "target", "phase-p2p-host:target", GAME_KEY_PREFIX + "target"];
    const records = new Map<string, unknown>(keys.map((key) => [key, fixtureState()]));
    vi.mocked(idbGet).mockImplementation(async (key) => records.get(String(key)));
    const releases: Array<() => void> = [];
    let settled = false;
    vi.mocked(idbDel).mockImplementation((key) => new Promise((resolve) => {
      releases.push(() => { records.delete(String(key)); resolve(); });
    }));
    const pending = clearGameStrict("target");
    void pending.then(() => { settled = true; });
    for (let index = 0; index < keys.length; index += 1) {
      expect(idbDel).toHaveBeenCalledTimes(index + 1);
      expect(idbDel).toHaveBeenNthCalledWith(index + 1, keys[index], expect.anything());
      expect(localStorage.getItem(ACTIVE_GAME_KEY)).not.toBeNull();
      expect(records.has(keys[2])).toBe(true);
      expect(settled).toBe(false);
      releases[index]();
      await Promise.resolve();
    }
    await pending;
    expect(localStorage.getItem(ACTIVE_GAME_KEY)).toBeNull();
    expect(keys.every((key) => !records.has(key))).toBe(true);
    const calls = vi.mocked(idbDel).mock.calls;
    expect(calls[0][1]).toBe(calls[1][1]);
    expect(calls[1][1]).toBe(calls[2][1]);
    expect(calls.map(([key]) => key)).toEqual(keys);
  });

  it.each([0, 1, 2])("retains the game sentinel after delete index %i rejects, then retries safely", async (failedIndex) => {
    saveActiveGame({ id: "target", mode: "ai", difficulty: "Medium" });
    const keys = [GAME_CHECKPOINTS_PREFIX + "target", "phase-p2p-host:target", GAME_KEY_PREFIX + "target"];
    const otherKeys = keys.map((key) => key.replace("target", "other"));
    const snapshot = fixtureState();
    const records = new Map<string, unknown>([
      [keys[0], [snapshot]], [keys[1], { roomCode: "ABCDE" }], [keys[2], snapshot],
      [otherKeys[0], [snapshot]], [otherKeys[1], { roomCode: "OTHER" }], [otherKeys[2], snapshot],
    ]);
    vi.mocked(idbGet).mockImplementation(async (key) => records.get(String(key)));
    const original = new Error(`delete ${failedIndex} failed`);
    let rejectAt: number | null = failedIndex;
    vi.mocked(idbDel).mockImplementation(async (key) => {
      const index = vi.mocked(idbDel).mock.calls.length - 1;
      if (index === rejectAt) throw original; // rejected IDB transaction did not commit
      records.delete(String(key));
    });
    await expect(clearGameStrict("target")).rejects.toBe(original);
    expect(vi.mocked(idbDel).mock.calls.map(([key]) => key)).toEqual(keys.slice(0, failedIndex + 1));
    const calls = vi.mocked(idbDel).mock.calls;
    expect(calls.every(([, store]) => store === calls[0][1])).toBe(true);
    expect(records.has(keys[2])).toBe(true);
    expect(records.has(keys[0])).toBe(failedIndex === 0);
    expect(records.has(keys[1])).toBe(failedIndex < 2);
    expect(localStorage.getItem(ACTIVE_GAME_KEY)).not.toBeNull();
    await expect(loadGameStrict("target")).resolves.toEqual(snapshot);
    expect(idbGet).toHaveBeenLastCalledWith(keys[2], calls[0][1]);
    rejectAt = null;
    vi.mocked(idbDel).mockClear();
    await clearGameStrict("target");
    expect(vi.mocked(idbDel).mock.calls.map(([key]) => key)).toEqual(keys);
    expect(keys.every((key) => !records.has(key))).toBe(true);
    expect(otherKeys.every((key) => records.has(key))).toBe(true);
    expect(localStorage.getItem(ACTIVE_GAME_KEY)).toBeNull();
    await expect(loadGameStrict("target")).resolves.toBeNull();
  });

  it("propagates a strict read error and distinguishes missing from migrated state", async () => {
    const original = new Error("IndexedDB read failed");
    vi.mocked(idbGet).mockRejectedValueOnce(original);
    await expect(loadGameStrict("target")).rejects.toBe(original);
    expect(idbGet).toHaveBeenLastCalledWith(GAME_KEY_PREFIX + "target", expect.anything());
    vi.mocked(idbGet).mockResolvedValueOnce(undefined);
    await expect(loadGameStrict("target")).resolves.toBeNull();
    vi.mocked(idbGet).mockResolvedValueOnce(null as never);
    await expect(loadGameStrict("target")).rejects.toThrow(TypeError);
    const state = fixtureState();
    state.format_config = {
      ...state.format_config,
      format: "CommanderDraft",
      deck_size: 60 as never,
    } as FormatConfig;
    vi.mocked(idbGet).mockResolvedValueOnce(state);
    await expect(loadGameStrict("target")).resolves.toMatchObject({
      format_config: { deck_size: { type: "Minimum", data: 60 } },
    });
    expect((state.format_config as unknown as { deck_size: unknown }).deck_size).toBe(60);
    vi.mocked(idbGet).mockRejectedValueOnce(original);
    await expect(loadGame("target")).resolves.toBeNull();
  });

  it("keeps active metadata when best-effort cleanup cannot delete the record", async () => {
    saveActiveGame({ id: "other", mode: "ai", difficulty: "Medium" });
    await clearGameStrict("target");
    expect(localStorage.getItem(ACTIVE_GAME_KEY)).toContain("other");
    saveActiveGame({ id: "target", mode: "ai", difficulty: "Medium" });
    vi.mocked(idbDel).mockRejectedValueOnce(new Error("IDB deletion failed"));
    await expect(clearGame("target")).resolves.toBeUndefined();
    expect(localStorage.getItem(ACTIVE_GAME_KEY)).toContain("target");
    expect(idbDel).toHaveBeenCalledTimes(4); // No retry after admission.
    await clearGame("target");
    expect(localStorage.getItem(ACTIVE_GAME_KEY)).toBeNull();
    vi.mocked(idbGet).mockRejectedValueOnce(new Error("IDB read failed"));
    await expect(loadGame("target")).resolves.toBeNull();
  });

  it("retains a readable game after both cleanup lock attempts are refused", async () => {
    const locks = new FifoWebLocks();
    const refused = new DOMException("Lock refused", "SecurityError");
    const request = vi.spyOn(locks, "request").mockRejectedValueOnce(refused).mockRejectedValueOnce(refused);
    vi.stubGlobal("navigator", { locks });
    try {
      const state = fixtureState();
      saveActiveGame({ id: "target", mode: "ai", difficulty: "Medium" });
      vi.mocked(idbGet).mockImplementation(async (key) => key === GAME_KEY_PREFIX + "target" ? state : undefined);
      await clearGame("target");
      expect(request).toHaveBeenCalledTimes(2);
      expect(idbDel).not.toHaveBeenCalled();
      expect(localStorage.getItem(ACTIVE_GAME_KEY)).toContain("target");
      expect(await loadGameStrict("target")).toEqual(state);
    } finally {
      vi.unstubAllGlobals();
    }
  });

  it("retains the engine-authored trusted envelope in IndexedDB", async () => {
    const state = fixtureState();
    const envelope: TrustedGameStateEnvelope = {
      state,
      precast_shortcut_runtime: { opaque: true },
    };

    const adapter = {
      exportPersistenceState: vi.fn().mockResolvedValue(JSON.stringify(envelope)),
    } as unknown as EngineAdapter;
    await saveAuthoritativeGame("trusted-local", adapter, state);

    expect(adapter.exportPersistenceState).toHaveBeenCalledOnce();
    expect(idbSet).toHaveBeenCalledWith(
      GAME_KEY_PREFIX + "trusted-local",
      envelope,
      expect.anything(),
    );
    vi.mocked(idbGet).mockResolvedValueOnce(envelope);
    const restored = await loadGame("trusted-local");
    expect(restored).toEqual(envelope);
    expect(persistedGameStateView(restored!)).toEqual(state);
  });

  it("waits for the trusted initial envelope write and propagates its failure", async () => {
    const state = fixtureState();
    const envelope: TrustedGameStateEnvelope = {
      state,
      precast_shortcut_runtime: { opaque: true },
    };
    const adapter = {
      exportPersistenceState: vi.fn().mockResolvedValue(JSON.stringify(envelope)),
    } as unknown as EngineAdapter;
    let settleWrite!: (error?: Error) => void;
    vi.mocked(idbSet).mockImplementation(() => new Promise((resolve, reject) => {
      settleWrite = (error) => error ? reject(error) : resolve();
    }));
    let settled = false;
    const pending = saveAuthoritativeGameStrict("initial", adapter, state);
    void pending.finally(() => { settled = true; }).catch(() => {});
    await vi.waitFor(() => expect(idbSet).toHaveBeenCalledOnce());
    expect(idbSet).toHaveBeenCalledWith(GAME_KEY_PREFIX + "initial", envelope, expect.anything());
    expect(settled).toBe(false);
    settleWrite();
    await expect(pending).resolves.toBeUndefined();
    expect(settled).toBe(true);

    const original = new Error("IndexedDB initial write failed");
    const failed = saveAuthoritativeGameStrict("failed", adapter, state);
    await vi.waitFor(() => expect(idbSet).toHaveBeenCalledTimes(2));
    settleWrite(original);
    await expect(failed).rejects.toBe(original);

    vi.mocked(idbSet).mockRejectedValueOnce(original);
    const warning = vi.spyOn(console, "warn").mockImplementation(() => {});
    try {
      await expect(saveAuthoritativeGame("ordinary", adapter, state)).resolves.toBeUndefined();
      expect(warning).toHaveBeenCalledWith("[saveGame] IndexedDB write failed:", original);
    } finally {
      warning.mockRestore();
    }
  });

  it("migrates a legacy bare deck size before resume deserialization", async () => {
    const state = fixtureState();
    state.format_config = {
      ...state.format_config,
      format: "Commander",
      command_zone: true,
      deck_size: 100 as never,
    } as FormatConfig;
    vi.mocked(idbGet).mockResolvedValueOnce(state);

    await expect(loadGame("legacy-deck-size")).resolves.toMatchObject({
      format_config: { deck_size: { type: "Exactly", data: 100 } },
    });
  });

  it("uses the Commander Draft registry rule for a legacy command-zone save", async () => {
    const state = fixtureState();
    state.format_config = {
      ...state.format_config,
      format: "CommanderDraft",
      command_zone: true,
      deck_size: 60 as never,
    } as FormatConfig;
    vi.mocked(idbGet).mockResolvedValueOnce(state);

    await expect(loadGame("legacy-commander-draft-deck-size")).resolves.toMatchObject({
      format_config: { deck_size: { type: "Minimum", data: 60 } },
    });
  });

  it("uses engine-authored custom rules instead of command-zone inference", async () => {
    const state = fixtureState();
    state.format_config = {
      ...state.format_config,
      format: "Custom:7",
      command_zone: true,
      deck_size: 60 as never,
      custom_rules: customCommandZoneMinimumRules(),
    } as FormatConfig;
    vi.mocked(idbGet).mockResolvedValueOnce(state);

    await expect(loadGame("legacy-custom-minimum-deck-size")).resolves.toMatchObject({
      format_config: { deck_size: { type: "Minimum", data: 60 } },
    });
  });

  it("fails closed when no format authority can recover a legacy rule", async () => {
    const state = fixtureState();
    state.format_config = {
      ...state.format_config,
      format: "Custom:99",
      command_zone: true,
      deck_size: 60 as never,
      custom_rules: null,
    } as FormatConfig;
    vi.mocked(idbGet).mockResolvedValueOnce(state);

    await expect(loadGame("legacy-unknown-deck-size")).resolves.toBe(state);
    expect((state.format_config as unknown as { deck_size: unknown }).deck_size).toBe(60);
  });

  it("migrates legacy deck sizes when checkpoints are loaded", async () => {
    const checkpoint = fixtureState();
    checkpoint.format_config = {
      ...checkpoint.format_config,
      format: "CommanderDraft",
      command_zone: true,
      deck_size: 60 as never,
    } as FormatConfig;
    vi.mocked(idbGet).mockResolvedValueOnce([checkpoint]);

    await expect(loadCheckpoints("legacy-checkpoints")).resolves.toMatchObject([
      { format_config: { deck_size: { type: "Minimum", data: 60 } } },
    ]);
  });

  it("migrates the state inside a trusted envelope without dropping private fields", () => {
    const state = fixtureState();
    state.format_config = {
      ...state.format_config,
      format: "Standard",
      command_zone: false,
      deck_size: 60 as never,
    } as FormatConfig;
    const envelope = {
      state,
      precast_shortcut_runtime: { opaque: true },
    } as unknown as TrustedGameStateEnvelope;

    expect(migratePersistedGameState(envelope)).toMatchObject({
      state: { format_config: { deck_size: { type: "Minimum", data: 60 } } },
      precast_shortcut_runtime: { opaque: true },
    });
  });

  it("does not clear resumable storage for a terminal state before GameOver delivery", async () => {
    const state = fixtureState();
    state.match_phase = "Completed";

    await saveGame("terminal-pending", state);

    expect(idbSet).not.toHaveBeenCalled();
    expect(idbDel).not.toHaveBeenCalled();
  });

  it("fails closed when asked to retain a terminal state as resumable", async () => {
    const state = fixtureState();
    state.match_phase = "Completed";

    await expect(saveResumableGameStrict("terminal", state)).rejects.toThrow(
      "Refusing to retain a terminal game",
    );
    expect(idbSet).not.toHaveBeenCalled();
  });

  it("keeps resumable records when the cleanup owner cannot be written", async () => {
    const owner = cleanupObligation("owner-write-failure");
    const gameKey = GAME_KEY_PREFIX + owner.gameId;
    vi.mocked(idbGet).mockImplementation(async (key) =>
      String(key) === gameKey ? fixtureState() : undefined,
    );
    vi.mocked(idbSet).mockRejectedValueOnce(new Error("IndexedDB unavailable"));

    await expect(saveFullTerminalCleanupStrict(owner)).rejects.toThrow("IndexedDB unavailable");
    expect(idbDel).not.toHaveBeenCalled();
    await expect(loadGameStrict(owner.gameId)).resolves.toBeTruthy();
  });

  it("retains a discoverable cleanup-only owner after resume deletion and blocks late saves", async () => {
    const owner = cleanupObligation("cleanup-restart");
    const cleanupKey = "phase-full-terminal-cleanup:" + owner.gameId;
    const records = new Map<string, unknown>([
      [GAME_KEY_PREFIX + owner.gameId, fixtureState()],
      ["phase-p2p-host:" + owner.gameId, { gameStarted: true }],
      ["phase-game-checkpoints:" + owner.gameId, [fixtureState()]],
    ]);
    vi.mocked(idbGet).mockImplementation(async (key) => records.get(String(key)));
    vi.mocked(idbKeys).mockImplementation(async () => [...records.keys()]);
    vi.mocked(idbSet).mockImplementation(async (key, value) => {
      records.set(String(key), value);
    });
    vi.mocked(idbDel).mockImplementation(async (key) => {
      records.delete(String(key));
    });
    saveActiveGame({ id: owner.gameId, mode: "p2p-host", difficulty: "" });

    await saveFullTerminalCleanupStrict(owner);
    await clearGameStrict(owner.gameId);
    expect(records.has(cleanupKey)).toBe(true);
    expect(records.has(GAME_KEY_PREFIX + owner.gameId)).toBe(false);
    expect(localStorage.getItem(ACTIVE_GAME_KEY)).not.toBeNull();
    await expect(loadFullTerminalCleanupStrict(owner.gameId)).resolves.toEqual(owner);
    await expect(listFullTerminalCleanupStrict()).resolves.toEqual([owner]);

    await saveGame(owner.gameId, fixtureState());
    await saveP2PHostSession(owner.gameId, { gameId: owner.gameId } as never);
    await expect(saveResumableGameStrict(owner.gameId, fixtureState())).rejects.toThrow(
      "Terminal cleanup is pending",
    );
    expect(idbSet).toHaveBeenCalledTimes(1);

    vi.mocked(idbDel).mockRejectedValueOnce(new Error("final owner delete failed"));
    await expect(clearFullTerminalCleanupStrict(owner.gameId)).rejects.toThrow("final owner delete failed");
    expect(records.has(cleanupKey)).toBe(true);
    expect(localStorage.getItem(ACTIVE_GAME_KEY)).not.toBeNull();
    vi.mocked(idbDel).mockImplementation(async (key) => {
      records.delete(String(key));
    });
    await clearFullTerminalCleanupStrict(owner.gameId);
    expect(records.has(cleanupKey)).toBe(false);
    expect(localStorage.getItem(ACTIVE_GAME_KEY)).toBeNull();
  });

  it("propagates a strict resumable-write failure", async () => {
    vi.mocked(idbSet).mockRejectedValueOnce(new Error("IndexedDB unavailable"));

    await expect(saveResumableGameStrict("resume", fixtureState())).rejects.toThrow(
      "IndexedDB unavailable",
    );
  });

  it("rejects a legacy P2P host snapshot without a session key", async () => {
    vi.mocked(idbGet).mockResolvedValueOnce({
      gameId: "legacy-p2p",
      roomCode: "ABCDE",
    });

    await expect(loadP2PHostSession("legacy-p2p")).resolves.toBeNull();
  });

  describe("native solo recovery pointer", () => {
    const session = {
      gameCode: "NATIVE", playerId: 0, playerToken: "pre-terminal-token",
      fullKey: { game_code: "NATIVE", generation: 3 },
    };
    const pointer = { id: "native-game", mode: "ai" as const, difficulty: "Medium", nativeSession: session };
    const stored = () => JSON.parse(localStorage.getItem(ACTIVE_GAME_KEY) ?? "null");

    const clears = [["clearGame", clearGame], ["clearGameStrict", clearGameStrict]] as const;

    it.each(clears)("%s keeps a pointer saved for another game while it awaits IndexedDB", async (_name, clear) => {
      saveActiveGame(pointer);
      let release!: () => void;
      vi.mocked(idbDel).mockImplementationOnce(() => new Promise((resolve) => { release = () => resolve(); }));
      const pending = clear("native-game");
      const replacement = { id: "rematch-game", mode: "ai" as const, difficulty: "Medium" };
      saveActiveGame(replacement);
      release();
      await pending;
      expect(stored()).toEqual(replacement);
    });

    it.each(clears)("%s keeps a same-ID replacement pointer saved while it awaits IndexedDB", async (_name, clear) => {
      saveActiveGame(pointer);
      let release!: () => void;
      vi.mocked(idbDel).mockImplementationOnce(() => new Promise((resolve) => { release = () => resolve(); }));
      const pending = clear("native-game");
      const replacement = {
        id: "native-game",
        mode: "ai" as const,
        difficulty: "Medium",
        nativeSession: { ...session, gameCode: "REPLACEMENT", playerToken: "replacement-token" },
      };
      saveActiveGame(replacement);
      release();
      await pending;
      expect(stored()).toEqual(replacement);
    });

    it.each(clears)("%s keeps a same-ID pointer first written while it awaits IndexedDB", async (_name, clear) => {
      let release!: () => void;
      vi.mocked(idbDel).mockImplementationOnce(() => new Promise((resolve) => { release = () => resolve(); }));
      const pending = clear("native-game");
      const fresh = { id: "native-game", mode: "ai" as const, difficulty: "Medium" };
      saveActiveGame(fresh);
      release();
      await pending;
      expect(stored()).toEqual(fresh);
    });

    it.each(clears)("%s preserves IndexedDB cleanup and resolves when pointer storage is denied", async (_name, clear) => {
      vi.mocked(idbDel).mockClear();
      const getItemSpy = vi.spyOn(Storage.prototype, "getItem").mockImplementation(() => {
        throw new DOMException("Access denied", "SecurityError");
      });
      try {
        await expect(clear("native-game")).resolves.toBeUndefined();
        expect(idbDel).toHaveBeenCalled();
      } finally {
        getItemSpy.mockRestore();
      }
    });

    it.each(clears)("%s releases its own unchanged pointer", async (_name, clear) => {
      // Positive control for the replacement cases above.
      const own = { id: "native-game", mode: "ai" as const, difficulty: "Medium" };
      saveActiveGame(own);
      await clear("native-game");
      expect(stored()).toBeNull();
    });

    it.each(clears)("%s leaves any native session pointer to native terminal persistence", async (_name, clear) => {
      saveActiveGame(pointer);
      markNativeSoloSessionTerminal("native-game", session);
      expect(stored()).toEqual({ ...pointer, nativeSession: { ...session, terminalOnly: true } });
      await clear("native-game");
      expect(stored()).toEqual({ ...pointer, nativeSession: { ...session, terminalOnly: true } });
      // Playable native pointer is also preserved: native persistence owns identity-checked release.
      saveActiveGame(pointer);
      await clear("native-game");
      expect(stored()).toEqual(pointer);
    });

    it("marks and clears only the pointer holding the same game and session", () => {
      const replacements = [
        { ...pointer, id: "other-game" },
        { ...pointer, nativeSession: { ...session, playerToken: "other-token" } },
        { ...pointer, nativeSession: { ...session, fullKey: { game_code: "NATIVE", generation: 4 } } },
        { id: "native-game", mode: "ai" as const, difficulty: "Medium" },
      ];
      for (const replacement of replacements) {
        saveActiveGame(replacement);
        markNativeSoloSessionTerminal("native-game", session);
        expect(stored()).toEqual(replacement);
        clearNativeSoloSession("native-game", session);
        expect(stored()).toEqual(replacement);
      }
      saveActiveGame(pointer);
      markNativeSoloSessionTerminal("native-game", session);
      clearNativeSoloSession("native-game", session);
      expect(stored()).toBeNull();
    });

    it.each(clears)("%s leaves an online session pointer to online session persistence", async (_name, clear) => {
      const onlinePointer = { id: "online-game", mode: "online" as const, difficulty: "" };
      saveActiveGame(onlinePointer);
      await clear("online-game");
      expect(stored()).toEqual(onlinePointer);
    });

    it("clears an online session and its pointer only when matching identity", () => {
      const wsSession: WsSessionData = {
        gameCode: "ONLINE",
        playerId: 1,
        playerToken: "token-1",
        fullKey: { game_code: "ONLINE", generation: 1 },
        serverUrl: "wss://example.test/ws",
        timestamp: Date.now(),
        terminalOnly: true,
      };
      saveWsSession(wsSession);
      const onlinePointer = { id: "ONLINE", mode: "online" as const, difficulty: "" };
      saveActiveGame(onlinePointer);

      // Mismatched session identity does not clear the pointer or stored wsSession
      clearOnlineSession("ONLINE", {
        serverUrl: "wss://other.test/ws",
        playerToken: "token-1",
        fullKey: { game_code: "ONLINE", generation: 1 },
      });
      expect(stored()).toEqual(onlinePointer);

      // Matching identity clears both
      clearOnlineSession("ONLINE", wsSession);
      expect(stored()).toBeNull();
    });
  });
});

function cleanupObligation(gameId: string): FullTerminalCleanupObligation {
  const p2pResult = {
    key: "p2p-session",
    lease: { sessionKey: "p2p-session", hostIncarnation: "host-incarnation" },
    recipient: 0,
    revision: 12,
    terminalId: "terminal-result-id",
    finalStateCommitment: "sha256:committed-state",
    display: { winner: 0, reason: "Game complete" },
  };
  return {
    gameId,
    p2pSessionKey: p2pResult.key,
    p2pTerminalId: p2pResult.terminalId,
    p2pResult,
    fullKey: { game_code: "ABCDE", generation: 4 },
    terminalRevision: 12,
    deliveries: [
      { recipient: 0, deliveryId: "host-delivery", credential: "host-credential" },
      { recipient: 1, deliveryId: "guest-delivery", credential: "guest-credential" },
    ],
  };
}
