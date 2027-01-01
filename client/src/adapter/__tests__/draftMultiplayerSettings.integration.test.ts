import "fake-indexeddb/auto";
import { readFile } from "node:fs/promises";
import { resolve } from "node:path";
import { afterEach, beforeAll, beforeEach, describe, expect, it, vi } from "vitest";
import initDraft, * as draftWasm from "@wasm/draft";

import {
  DraftAdapter,
  drainDraftEngineOperations,
  withDraftEngineOperation,
  type DraftDelta,
  type MultiplayerDraftSettings,
  type PoolInput,
} from "../draft-adapter";
import * as connection from "../../network/connection";
import { FIFO_UNSUPPORTED_BY_RUNTIME } from "../../network/draftProtocol";
import type { TransportConnection, TransportPeer } from "../../network/transport";
import { loadDraftHostSession } from "../../services/draftPersistence";
import { useDraftPodStore } from "../../stores/draftPodStore";
import { useMultiplayerDraftStore } from "../../stores/multiplayerDraftStore";

const TEST_SET_POOL = {
  code: "TST",
  name: "Test Set",
  release_date: null,
  pack_variants: [
    {
      contents: [{ slot: "common", count: 4, choices: [{ sheet: "common", weight: 1 }] }],
      weight: 1,
    },
  ],
  pack_variants_total_weight: 1,
  sheets: {
    common: {
      cards: [
        { name: "Alpha", set_code: "TST", collector_number: "1", rarity: "common", weight: 1 },
        { name: "Beta", set_code: "TST", collector_number: "2", rarity: "common", weight: 1 },
        { name: "Gamma", set_code: "TST", collector_number: "3", rarity: "common", weight: 1 },
        { name: "Delta", set_code: "TST", collector_number: "4", rarity: "common", weight: 1 },
      ],
      total_weight: 4,
      foil: false,
      balance_colors: false,
    },
  },
  prints: [],
  basic_lands: [],
};

const TEST_SET_POOL_INPUT: PoolInput = {
  type: "Set",
  data: {
    pools: [TEST_SET_POOL],
    sequence: ["TST", "TST", "TST"],
  },
};

const TEST_CARD_DB = {
  alpha: {
    name: "Alpha",
    mana_cost: { type: "NoCost" },
    card_type: { supertypes: [], core_types: ["Creature"], subtypes: [] },
    power: "1",
    toughness: "1",
    loyalty: null,
    defense: null,
    oracle_text: null,
    abilities: [],
    triggers: [],
    static_abilities: [],
    replacements: [],
    keywords: [],
    bracket_signals: {
      game_changer: false,
      mass_land_denial: false,
      extra_turn: false,
      efficient_tutor: false,
    },
  },
  beta: {
    name: "Beta",
    mana_cost: { type: "NoCost" },
    card_type: { supertypes: [], core_types: ["Creature"], subtypes: [] },
    power: "1",
    toughness: "1",
    loyalty: null,
    defense: null,
    oracle_text: null,
    abilities: [],
    triggers: [],
    static_abilities: [],
    replacements: [],
    keywords: [],
    bracket_signals: {
      game_changer: false,
      mass_land_denial: false,
      extra_turn: false,
      efficient_tutor: false,
    },
  },
  gamma: {
    name: "Gamma",
    mana_cost: { type: "NoCost" },
    card_type: { supertypes: [], core_types: ["Creature"], subtypes: [] },
    power: "1",
    toughness: "1",
    loyalty: null,
    defense: null,
    oracle_text: null,
    abilities: [],
    triggers: [],
    static_abilities: [],
    replacements: [],
    keywords: [],
    bracket_signals: {
      game_changer: false,
      mass_land_denial: false,
      extra_turn: false,
      efficient_tutor: false,
    },
  },
  delta: {
    name: "Delta",
    mana_cost: { type: "NoCost" },
    card_type: { supertypes: [], core_types: ["Creature"], subtypes: [] },
    power: "1",
    toughness: "1",
    loyalty: null,
    defense: null,
    oracle_text: null,
    abilities: [],
    triggers: [],
    static_abilities: [],
    replacements: [],
    keywords: [],
    bracket_signals: {
      game_changer: false,
      mass_land_denial: false,
      extra_turn: false,
      efficient_tutor: false,
    },
  },
};

const CUBE_LIST_TEXT = [
  "4 Alpha",
  "4 Beta",
  "4 Gamma",
  "4 Delta",
].join("\n");

const FOUR_SEATS = [
  { type: "Human" as const, player_id: 0, display_name: "Host" },
  { type: "Bot" as const, name: "Bot 1" },
  { type: "Bot" as const, name: "Bot 2" },
  { type: "Bot" as const, name: "Bot 3" },
];

function makeFakePeer(id: string): TransportPeer {
  const peer: TransportPeer = {
    id,
    destroyed: false,
    disconnected: false,
    connect: () => {
      throw new Error("unexpected outbound connect");
    },
    destroy: () => {
      (peer as { destroyed: boolean }).destroyed = true;
    },
    reconnect: () => {},
    on: () => peer,
    once: () => peer,
    off: () => peer,
  };
  return peer;
}

function makeHostResult(roomCode: string): connection.HostResult {
  const peer = makeFakePeer(`phase-host-${roomCode}`);
  return {
    roomCode,
    peerId: peer.id,
    peer,
    onGuestConnected: (_handler: (conn: TransportConnection) => void) => () => {},
    destroy: () => peer.destroy(),
  };
}

function deferred(): { promise: Promise<void>; resolve: () => void } {
  let resolve!: () => void;
  const promise = new Promise<void>((res) => {
    resolve = res;
  });
  return { promise, resolve };
}

describe("multiplayer draft settings and explicit-time WASM integration", () => {
  beforeAll(async () => {
    const wasmBytes = await readFile(resolve(__dirname, "../../wasm/draft_wasm_bg.wasm"));
    await initDraft({ module_or_path: await WebAssembly.compile(wasmBytes) });
  });

  beforeEach(async () => {
    await drainDraftEngineOperations();
    localStorage.clear();
    useDraftPodStore.getState().reset();
    vi.stubGlobal("__DRAFT_POOLS_URL__", "/draft-pools.json");
    vi.stubGlobal("__CARD_DATA_URL__", "/card-data.json");
  });

  afterEach(async () => {
    await useMultiplayerDraftStore.getState().leave(false);
    useDraftPodStore.getState().reset();
    await drainDraftEngineOperations();
    vi.restoreAllMocks();
    vi.unstubAllGlobals();
  });

  it("strictly decodes settings, checks clock bounds before legacy refusal, and preserves installed state", async () => {
    const adapter = new DraftAdapter();
    const zeroSettings: MultiplayerDraftSettings = {
      selection_policy: { burns_per_pick: 0, discard_threshold: 0 },
      review_seconds: 0,
    };

    const view = await adapter.createMultiplayerDraft(
      TEST_SET_POOL_INPUT,
      FOUR_SEATS,
      "Premier",
      42,
      "LEGACY-OK",
      "Swiss",
      "Competitive",
      2,
      zeroSettings,
    );
    expect(view.status).toBe("Drafting");
    const baselineJson = await adapter.exportSession();
    const parsedBaseline = JSON.parse(baselineJson) as { config: { flow?: string }; fifo?: unknown };
    expect(parsedBaseline.config.flow).toBeUndefined();
    expect(parsedBaseline.fifo).toBeUndefined();

    // Raw JSON hostile settings payloads refuse without mutating the installed session.
    const poolJson = JSON.stringify(TEST_SET_POOL_INPUT);
    const seatsJson = JSON.stringify(FOUR_SEATS);
    for (const rawBad of [
      '{"review_seconds":0,"review_seconds":0}',
      '{"review_seconds":0,"review\\u005fseconds":0}',
      '{"flow":"FifoAsync"}',
      '{"selection_policy":[0,0]}',
      '{"selection_policy":{"burns_per_pick":0}}',
      "[]",
      "{}{}",
    ]) {
      expect(() =>
        draftWasm.create_multiplayer_draft(
          poolJson,
          seatsJson,
          1,
          99,
          "BAD-JSON",
          "Swiss",
          "Competitive",
          0,
          rawBad,
        ),
      ).toThrow(/Invalid draft settings/);
      expect(await adapter.exportSession()).toBe(baselineJson);
    }

    // Core clock bounds check runs before legacy runtime refusal.
    await expect(
      adapter.createMultiplayerDraft(
        TEST_SET_POOL_INPUT,
        FOUR_SEATS,
        "Premier",
        99,
        "BOUNDS-BAD",
        "Swiss",
        "Competitive",
        0,
        { review_seconds: 86_401 },
      ),
    ).rejects.toThrow("draft clock or counter is outside its bounds");
    expect(await adapter.exportSession()).toBe(baselineJson);

    // Valid nonzero FIFO settings stay refused by legacy multiplayer admission.
    for (const nonzero of [
      { review_seconds: 1 },
      { selection_policy: { burns_per_pick: 1, discard_threshold: 0 } },
      { selection_policy: { burns_per_pick: 0, discard_threshold: 1 } },
    ] satisfies MultiplayerDraftSettings[]) {
      await expect(
        adapter.createMultiplayerDraft(
          TEST_SET_POOL_INPUT,
          FOUR_SEATS,
          "Premier",
          99,
          "FIFO-CLOSED",
          "Swiss",
          "Competitive",
          0,
          nonzero,
        ),
      ).rejects.toThrow("FIFO drafting is not supported by this runtime");
      expect(await adapter.exportSession()).toBe(baselineJson);
    }
  });

  it("owns a multiplayer session it creates or restores and keeps the public form public", async () => {
    const poolJson = JSON.stringify(TEST_SET_POOL_INPUT);
    const seatsJson = JSON.stringify(FOUR_SEATS);
    const ownedCreate = (code: string, nowMs: number, settings?: string) =>
      draftWasm.create_multiplayer_draft(
        poolJson,
        seatsJson,
        1,
        42,
        code,
        "Swiss",
        "Competitive",
        2,
        settings,
        JSON.stringify({ now_ms: nowMs }),
      ) as { owner: number; view: { status: string } };

    // The engine owns the session it creates with a context: its live owner
    // exports the installed session.
    const first = ownedCreate("OWNED-1", 1_000);
    expect(draftWasm.export_multiplayer_session(first.owner)).toBe(draftWasm.export_draft_session());
    expect(Object.keys(first).sort()).toEqual(["owner", "view"]);
    expect(Number.isInteger(first.owner) && first.owner > 0).toBe(true);
    expect(first.view.status).toBe("Drafting");

    // A later owned create retires the earlier owner.
    const second = ownedCreate("OWNED-2", 2_000);
    expect(() => draftWasm.export_multiplayer_session(first.owner)).toThrow(
      /no longer the active draft/,
    );
    const saved = draftWasm.export_multiplayer_session(second.owner);

    // Public FIFO stays refused on the owned create, and the live session is unchanged.
    expect(() => ownedCreate("OWNED-FIFO", 3_000, JSON.stringify({ review_seconds: 1 }))).toThrow(
      "FIFO drafting is not supported by this runtime",
    );
    expect(draftWasm.export_multiplayer_session(second.owner)).toBe(saved);

    // The owned restore issues a new owner, whose export is the saved text.
    const restored = draftWasm.import_multiplayer_session(saved, 2) as { owner: number };
    expect(restored.owner).not.toBe(second.owner);
    expect(draftWasm.export_multiplayer_session(restored.owner)).toBe(saved);
    expect(() => draftWasm.export_multiplayer_session(second.owner)).toThrow(
      /no longer the active draft/,
    );

    // Without a context the create returns the public view, with no owner.
    const bare = draftWasm.create_multiplayer_draft(
      poolJson,
      seatsJson,
      1,
      42,
      "BARE-1",
      "Swiss",
      "Competitive",
      2,
      undefined,
    ) as Record<string, unknown>;
    expect(bare).not.toHaveProperty("owner");
    expect(bare.status).toBe("Drafting");

    // The adapter exports the session it owns, and a create without a context
    // retires that owner.
    const adapter = new DraftAdapter();
    await adapter.createMultiplayerDraft(
      TEST_SET_POOL_INPUT,
      FOUR_SEATS,
      "Premier",
      42,
      "ADAPTER-1",
      "Swiss",
      "Competitive",
      2,
    );
    expect(await adapter.exportSession()).toBe(draftWasm.export_draft_session());
    draftWasm.create_multiplayer_draft(poolJson, seatsJson, 1, 42, "BARE-2", "Swiss", "Competitive", 2);
    await expect(adapter.exportSession()).rejects.toThrow(/no longer the active draft/);

    // End on an adapter create, so the adapter's record names the installed session.
    await adapter.createMultiplayerDraft(
      TEST_SET_POOL_INPUT,
      FOUR_SEATS,
      "Premier",
      42,
      "ADAPTER-2",
      "Swiss",
      "Competitive",
      2,
    );
    expect(await adapter.exportSession()).toBe(draftWasm.export_draft_session());
  });

  it("refuses a FIFO selection on the shared runtime with the text the P2P refusal carries", () => {
    let threw = false;
    let thrown: unknown;
    try {
      // Core refuses a FIFO-only action before it reads any session.
      draftWasm.apply_draft_action(JSON.stringify({
        type: "Select",
        data: {
          seat: 0,
          prompt_id: { session_id: "incarnation-one", seat: 0, generation: 1 },
          picked_card_instance_ids: [],
          burned_card_instance_ids: [],
          effect_card_instance_ids: [],
        },
      }));
    } catch (error) {
      threw = true;
      thrown = error;
    }
    // Reach: the call threw a non-empty refusal.
    expect(threw).toBe(true);
    const message = thrown instanceof Error ? thrown.message : String(thrown);
    expect(message.length).toBeGreaterThan(0);
    expect(message).toBe(FIFO_UNSUPPORTED_BY_RUNTIME);
  });

  it("captures, clones, persists, forwards, and recovers draftSettings across Set, Chaos, and Cube pods", async () => {
    const cases: Array<{
      label: string;
      roomCode: string;
      poolMode: "set" | "cube";
      setDraftMode: "uniform" | "chaos";
      reviewSeconds?: number;
      selectionPolicy?: { burns_per_pick: number; discard_threshold: number };
      expectedSettings: MultiplayerDraftSettings;
      holdTarget: "fetch" | "hostRoom";
    }> = [
      {
        label: "Set",
        roomCode: "SET23",
        poolMode: "set",
        setDraftMode: "uniform",
        reviewSeconds: 0,
        selectionPolicy: { burns_per_pick: 0, discard_threshold: 0 },
        expectedSettings: {
          selection_policy: { burns_per_pick: 0, discard_threshold: 0 },
          review_seconds: 0,
        },
        holdTarget: "fetch",
      },
      {
        label: "Chaos",
        roomCode: "CHS24",
        poolMode: "set",
        setDraftMode: "chaos",
        reviewSeconds: 0,
        expectedSettings: {
          review_seconds: 0,
        },
        holdTarget: "fetch",
      },
      {
        label: "Cube",
        roomCode: "CUB25",
        poolMode: "cube",
        setDraftMode: "uniform",
        reviewSeconds: 0,
        selectionPolicy: { burns_per_pick: 0, discard_threshold: 0 },
        expectedSettings: {
          selection_policy: { burns_per_pick: 0, discard_threshold: 0 },
          review_seconds: 0,
        },
        holdTarget: "hostRoom",
      },
    ];

    for (const tc of cases) {
      await useMultiplayerDraftStore.getState().leave(false);
      useDraftPodStore.getState().reset();
      localStorage.clear();

      const gateEntered = deferred();
      const gateRelease = deferred();
      let heldOnce = false;

      vi.spyOn(connection, "hostRoom").mockImplementation(async (_signal, options) => {
        if (tc.holdTarget === "hostRoom" && !heldOnce) {
          heldOnce = true;
          gateEntered.resolve();
          await gateRelease.promise;
        }
        return makeHostResult(options?.preferredRoomCode ?? tc.roomCode);
      });

      const poolsResponse = () =>
        new Response(JSON.stringify({ tst: TEST_SET_POOL }), {
          status: 200,
          headers: { "Content-Type": "application/json" },
        });
      const cardDbResponse = () =>
        new Response(JSON.stringify(TEST_CARD_DB), {
          status: 200,
          headers: { "Content-Type": "application/json" },
        });

      vi.stubGlobal(
        "fetch",
        vi.fn(async (input: string | URL | Request) => {
          const url = typeof input === "string" ? input : input instanceof URL ? input.toString() : input.url;
          if (url.includes("draft-pools")) {
            if (tc.holdTarget === "fetch" && !heldOnce) {
              heldOnce = true;
              gateEntered.resolve();
              await gateRelease.promise;
            }
            return poolsResponse();
          }
          if (url.includes("card-data")) {
            return cardDbResponse();
          }
          return new Response("not found", { status: 404 });
        }),
      );

      const mutablePolicy = tc.selectionPolicy ? { ...tc.selectionPolicy } : undefined;
      useDraftPodStore.setState((state) => ({
        ...state,
        hostDisplayName: `Host-${tc.label}`,
        poolMode: tc.poolMode,
        setDraftMode: tc.setDraftMode,
        cubeForm: tc.poolMode === "cube"
          ? {
              cubeName: "Mini Cube",
              cubeListText: CUBE_LIST_TEXT,
              settings: {
                pod_size: 4,
                pack_count: 1,
                cards_per_pack: 4,
                min_deck_size: 40,
                addable_cards: { policy: "StandardBasics", custom: [] },
              },
            }
          : null,
        config: {
          ...state.config,
          kind: "Premier",
          podSize: 4,
          tournamentFormat: "Swiss",
          podPolicy: "Competitive",
          packs: tc.poolMode === "set"
            ? [
                { code: "TST", name: "Test Set" },
                { code: "TST", name: "Test Set" },
                { code: "TST", name: "Test Set" },
              ]
            : [],
          setCode: tc.poolMode === "set" ? "TST" : "CUBE",
          setName: tc.poolMode === "set" ? "Test Set" : "Mini Cube",
          ...(tc.reviewSeconds === undefined ? {} : { reviewSeconds: tc.reviewSeconds }),
          ...(mutablePolicy === undefined ? {} : { selectionPolicy: mutablePolicy }),
        },
      }));

      const createPromise = useDraftPodStore.getState().createPod();
      await gateEntered.promise;
      // Mutate caller-held policy object & config during held async boundary.
      if (mutablePolicy) {
        mutablePolicy.burns_per_pick = 7;
        mutablePolicy.discard_threshold = 7;
      }
      useDraftPodStore.getState().config.reviewSeconds = 9;
      gateRelease.resolve();
      await createPromise;

      const persistenceId = useMultiplayerDraftStore.getState().hostPersistenceId;
      expect(persistenceId, `${tc.label}: hostPersistenceId`).toBeTruthy();
      expect(useMultiplayerDraftStore.getState().phase, `${tc.label}: lobby phase`).toBe("lobby");

      const savedLobby = await loadDraftHostSession(persistenceId!);
      expect(savedLobby.type, `${tc.label}: saved lobby`).toBe("admitted");
      if (savedLobby.type === "admitted") {
        expect(savedLobby.session.draftSettings).toEqual(tc.expectedSettings);
      }

      // Start the draft through real draft-wasm.
      await useMultiplayerDraftStore.getState().startDraft(true);
      expect(useMultiplayerDraftStore.getState().phase, `${tc.label}: drafting phase`).toBe("drafting");

      const savedStarted = await loadDraftHostSession(persistenceId!);
      expect(savedStarted.type).toBe("admitted");
      if (savedStarted.type === "admitted") {
        expect(savedStarted.session.draftStarted).toBe(true);
        expect(savedStarted.session.draftSettings).toEqual(tc.expectedSettings);
      }

      // Suspend host (preserving IndexedDB session) and recover via resumeHostedPod.
      await useMultiplayerDraftStore.getState().leave(true);
      useDraftPodStore.getState().reset();
      const resumed = await useDraftPodStore.getState().resumeHostedPod();
      expect(resumed, `${tc.label}: resume outcome`).toBe("resumed");

      const recoveredConfig = useDraftPodStore.getState().config;
      expect(recoveredConfig.reviewSeconds).toBe(tc.reviewSeconds);
      expect(recoveredConfig.selectionPolicy).toEqual(tc.selectionPolicy);
      expect(useMultiplayerDraftStore.getState().phase).toBe("drafting");
    }
  });

  it("refuses nonzero multiplayer settings cleanly at startDraft and rolls back to lobby", async () => {
    vi.spyOn(connection, "hostRoom").mockImplementation(async () => makeHostResult("NFF26"));
    vi.stubGlobal(
      "fetch",
      vi.fn(async () =>
        new Response(JSON.stringify({ tst: TEST_SET_POOL }), {
          status: 200,
          headers: { "Content-Type": "application/json" },
        }),
      ),
    );

    useDraftPodStore.setState((state) => ({
      ...state,
      hostDisplayName: "Host",
      poolMode: "set",
      setDraftMode: "uniform",
      config: {
        ...state.config,
        kind: "Premier",
        podSize: 4,
        tournamentFormat: "Swiss",
        podPolicy: "Competitive",
        packs: [
          { code: "TST", name: "Test Set" },
          { code: "TST", name: "Test Set" },
          { code: "TST", name: "Test Set" },
        ],
        setCode: "TST",
        setName: "Test Set",
        reviewSeconds: 1,
        selectionPolicy: { burns_per_pick: 1, discard_threshold: 0 },
      },
    }));

    await useDraftPodStore.getState().createPod();
    const persistenceId = useMultiplayerDraftStore.getState().hostPersistenceId;
    expect(persistenceId).toBeTruthy();
    expect(useMultiplayerDraftStore.getState().phase).toBe("lobby");

    await expect(useMultiplayerDraftStore.getState().startDraft(true)).resolves.toBeUndefined();
    expect(useMultiplayerDraftStore.getState().error).toContain(
      "FIFO drafting is not supported by this runtime",
    );
    expect(useMultiplayerDraftStore.getState().phase).toBe("lobby");

    const savedAfterFailure = await loadDraftHostSession(persistenceId!);
    expect(savedAfterFailure.type).toBe("admitted");
    if (savedAfterFailure.type === "admitted") {
      expect(savedAfterFailure.session.draftStarted).toBe(false);
    }
  });

  it("runs explicit-time clocks, legal auto-selection, re-import owner invalidation, and adapter binding on real WASM", async () => {
    const adapterA = new DraftAdapter();
    const setSelection = {
      pools: [TEST_SET_POOL],
      sequence: ["TST", "TST"],
    };
    const quick = await adapterA.initialize(setSelection, 2, 42, "EngineBots", 1_000);
    const baseExport = await withDraftEngineOperation((lease) => lease.exportLocalFifoSession(quick.owner));

    // Patch exported Quick FIFO session into a valid timed + burn-1 snapshot and import it.
    const parsed = JSON.parse(baseExport) as {
      config: {
        selection_policy: { burns_per_pick: number; discard_threshold: number };
        clock_policy: { pick: { type: "Fixed"; duration_ms: number }; review_duration_ms: number };
      };
      fifo: {
        seats: Array<{
          prompt: {
            id: { session_id: string; seat: number; generation: number };
            pack_id: number;
            clock: unknown;
          } | null;
        }>;
      };
    };
    parsed.config.selection_policy = { burns_per_pick: 1, discard_threshold: 0 };
    parsed.config.clock_policy = {
      pick: { type: "Fixed", duration_ms: 1_000 },
      review_duration_ms: 2_000,
    };
    for (const seatState of parsed.fifo.seats) {
      if (seatState.prompt) {
        seatState.prompt.clock = {
          target: { type: "Pick", prompt_id: seatState.prompt.id },
          state: { type: "Running", deadline_ms: 2_000 },
        };
      }
    }
    const timedJson = JSON.stringify(parsed);

    const importedA = await withDraftEngineOperation((lease) => lease.importLocalFifoSession(timedJson, 2));
    const ownerA = importedA.owner;

    // Bind adapterA to the imported local FIFO session via DraftAdapter? Note: importLocalFifoSession ran on lease;
    // re-bind via DraftAdapter.initialize or use lease directly, and also test DraftAdapter binding below.
    // Let's drive via a fresh lease and via DraftAdapter bound to a real session.
    const freezeDeltas: DraftDelta[] = await withDraftEngineOperation((lease) =>
      lease.freezeDraftClock(ownerA, "PausedByHost", 1_200),
    );
    expect(freezeDeltas).toContainEqual({ type: "TransitionedTo", data: { status: "Paused" } });
    await expect(
      withDraftEngineOperation((lease) => lease.legalDraftAutoSelection(ownerA, 0, 1_300)),
    ).resolves.toBeNull();

    const resumeDeltas = await withDraftEngineOperation((lease) => lease.resumeDraftClock(ownerA, 6_000));
    expect(resumeDeltas).toContainEqual({ type: "TransitionedTo", data: { status: "Drafting" } });

    // Open before 6_800, null at 6_800, no expiry at 6_799, single expiry at 6_800, idempotent afterwards.
    const openBefore = await withDraftEngineOperation((lease) =>
      lease.legalDraftAutoSelection(ownerA, 0, 6_500),
    );
    expect(openBefore).not.toBeNull();
    expect(openBefore?.data.burned_card_instance_ids).toHaveLength(1);
    expect(openBefore?.data.effect_card_instance_ids).toEqual([]);

    await expect(
      withDraftEngineOperation((lease) => lease.legalDraftAutoSelection(ownerA, 0, 6_800)),
    ).resolves.toBeNull();
    await expect(
      withDraftEngineOperation((lease) => lease.advanceDraftClock(ownerA, 6_799)),
    ).resolves.toEqual([]);

    const expired = await withDraftEngineOperation((lease) => lease.advanceDraftClock(ownerA, 6_800));
    const acceptedSeats = expired.flatMap((d) => (d.type === "SelectionAccepted" ? [d.data.seat] : []));
    expect(acceptedSeats).toEqual([0, 1]);

    await expect(
      withDraftEngineOperation((lease) => lease.advanceDraftClock(ownerA, 6_800)),
    ).resolves.toEqual([]);
    await expect(
      withDraftEngineOperation((lease) => lease.advanceDraftClock(ownerA, 1)),
    ).resolves.toEqual([]);

    // Next head is open; apply legal auto-selection through applyDraftActionAt.
    const nextLegal = await withDraftEngineOperation((lease) =>
      lease.legalDraftAutoSelection(ownerA, 0, 7_000),
    );
    expect(nextLegal).not.toBeNull();
    const applied = await withDraftEngineOperation((lease) =>
      lease.applyDraftActionAt(ownerA, nextLegal!, 7_000),
    );
    expect(applied.some((d) => d.type === "SelectionAccepted")).toBe(true);

    // Re-importing the exact same JSON invalidates ownerA (same session_id, new LocalOwner).
    const snapshotBeforeReimport = await withDraftEngineOperation((lease) =>
      lease.exportLocalFifoSession(ownerA),
    );
    const ownerB = (
      await withDraftEngineOperation((lease) => lease.importLocalFifoSession(snapshotBeforeReimport, 2))
    ).owner;
    expect(ownerB).not.toBe(ownerA);
    await expect(
      withDraftEngineOperation((lease) => lease.legalDraftAutoSelection(ownerA, 0, 7_100)),
    ).rejects.toThrow("This local draft is no longer the active draft");
    await expect(
      withDraftEngineOperation((lease) => lease.advanceDraftClock(ownerA, 7_100)),
    ).rejects.toThrow("This local draft is no longer the active draft");
    await expect(
      withDraftEngineOperation((lease) => lease.advanceDraftClock(ownerB, 7_100)),
    ).resolves.toEqual([]);

    // Competing adapter replacement behind a held barrier retires adapter1 while leaving adapter2's session intact.
    const onInvalidated = vi.fn();
    const adapter1 = new DraftAdapter({ onInvalidated });
    const session1 = await adapter1.initialize(setSelection, 2, 100, "EngineBots", 1_000);
    const entered = deferred();
    const release = deferred();
    const barrier = withDraftEngineOperation(async () => {
      entered.resolve();
      await release.promise;
    });
    await entered.promise;

    const adapter2 = new DraftAdapter({ onInvalidated: vi.fn() });
    const start2 = adapter2.initialize(setSelection, 2, 200, "EngineBots", 2_000);
    const staleAdvance = adapter1.advanceDraftClock(session1.owner, 2_100);
    release.resolve();
    await barrier;
    const session2 = await start2;
    const export2Before = await withDraftEngineOperation((lease) =>
      lease.exportLocalFifoSession(session2.owner),
    );
    await expect(staleAdvance).rejects.toThrow(/stale|replaced/i);
    expect(onInvalidated).toHaveBeenCalledOnce();
    const export2After = await withDraftEngineOperation((lease) =>
      lease.exportLocalFifoSession(session2.owner),
    );
    expect(export2After).toBe(export2Before);
  });
});
