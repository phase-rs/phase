import "fake-indexeddb/auto";
import { clear as idbClear, set as idbSet } from "idb-keyval";
import { readFile } from "node:fs/promises";
import { resolve } from "node:path";

import { afterEach, beforeAll, describe, expect, it, vi } from "vitest";
import initDraft from "@wasm/draft";

const { hostRoom } = vi.hoisted(() => ({
  hostRoom: vi.fn(),
}));

vi.mock("../../network/connection", async (importOriginal) => ({
  ...(await importOriginal<typeof import("../../network/connection")>()),
  hostRoom,
}));

import fixture from "../../test/fixtures/draftMatchProof.json";
import {
  DraftAdapter,
  DraftEngineOperationLease,
  draftViewPrompt,
  withDraftEngineOperation,
  type CubeDraftSettings,
} from "../draft-adapter";
import {
  getDraftStore,
  type PersistedDraftHostSession,
} from "../../services/draftPersistence";
import { drainQuickDraftPersistence, loadQuickDraftSession } from "../../services/quickDraftPersistence";
import { useDraftStore } from "../../stores/draftStore";
import { useMultiplayerDraftStore } from "../../stores/multiplayerDraftStore";

const wasmDir = resolve(__dirname, "../../wasm");
const cubeList = fixture.spells.map((name) => `15 ${name}`).join("\n");
const NOW_MS = 1_700_000_000_000;

const cubeSettings: CubeDraftSettings = {
  pod_size: 2,
  pack_count: 2,
  cards_per_pack: 10,
  min_deck_size: 20,
  addable_cards: { policy: "StandardBasics", custom: [] },
};

function cardData(): string {
  return JSON.stringify(Object.fromEntries([...fixture.spells, ...fixture.basics].map((name) => [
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
  ])));
}

function legacyCubePod(adapter: DraftAdapter, seed: number) {
  return adapter.createMultiplayerDraft(
    {
      type: "Cube",
      data: { cube_list_text: cubeList, cube_name: "Recovered pod", cube_draft_settings: cubeSettings },
    },
    [
      { type: "Human", player_id: 0, display_name: "Host" },
      { type: "Bot", name: "Bot 1" },
    ],
    "Premier",
    seed,
    "recovered-pod",
    "Swiss",
    "Casual",
    0,
  );
}

const endpoint = JSON.stringify({ provider: "OpenAiCompatible", baseUrl: "https://provider.test/api", model: "test" });

describe("a Quick Draft that outlives a rolled-back installation", () => {
  beforeAll(async () => {
    const draftBytes = await readFile(resolve(wasmDir, "draft_wasm_bg.wasm"));
    await initDraft({ module_or_path: await WebAssembly.compile(draftBytes) });
    expect(await new DraftAdapter().loadCardDatabase(new TextEncoder().encode(cardData()))).toBeGreaterThan(0);
  }, 300_000);

  afterEach(async () => {
    vi.unstubAllGlobals();
    vi.restoreAllMocks();
    await useMultiplayerDraftStore.getState().leave(true);
    await useDraftStore.getState().abandonDraft();
    await idbClear(getDraftStore());
  });

  it("keeps_the_running_quick_draft_pickable_and_persisted_after_a_cancelled_recovery", async () => {
    vi.stubGlobal("fetch", vi.fn(async () => new Response(cardData())));
    const engine = new DraftAdapter();
    await legacyCubePod(engine, 401);
    const recoveredSession = await engine.exportSession();

    await useDraftStore.getState().startCubeDraft(cubeList, "Rollback proof", cubeSettings, 0);
    const quick = useDraftStore.getState();
    // Reach: the Quick draft runs on the local runtime and takes a pick before the install.
    if (quick.runtime?.kind !== "local-fifo" || quick.draftId === null) throw new Error("Expected a local Quick draft");
    const { owner } = quick.runtime;
    const draftId = quick.draftId;
    const firstCard = quick.view?.current_pack?.[0];
    if (!firstCard) throw new Error("Expected a pack to pick from");
    await expect(useDraftStore.getState().pickCard(firstCard.instance_id)).resolves.toEqual({ status: "acknowledged" });
    expect(useDraftStore.getState().view?.pool).toHaveLength(1);
    const exportBeforeInstall = await withDraftEngineOperation((lease) => lease.exportLocalFifoSession(owner));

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

    // Holds the recovery after its real import has replaced the engine's session.
    const realImport = DraftAdapter.prototype.importSession;
    let releaseImport!: () => void;
    const importReleased = new Promise<void>((resolveRelease) => {
      releaseImport = resolveRelease;
    });
    let reachImport!: () => void;
    const importReached = new Promise<void>((resolveReach) => {
      reachImport = resolveReach;
    });
    const imports = vi.spyOn(DraftAdapter.prototype, "importSession").mockImplementation(
      async function (this: DraftAdapter, json: string, difficulty: number) {
        const view = await realImport.call(this, json, difficulty);
        reachImport();
        await importReleased;
        return view;
      },
    );

    let current = true;
    try {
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
      // Reach: the recovery imported its exact saved session over the Quick draft.
      expect(imports.mock.calls.map((call: unknown[]) => call[0])).toEqual([recoveredSession]);

      current = false;
      releaseImport();
      await expect(outcome).resolves.toBe("superseded");
    } finally {
      releaseImport();
    }

    // The rolled-back session answers to the owner the store holds.
    await expect(withDraftEngineOperation((lease) => lease.localFifoView(owner))).resolves.toMatchObject({
      status: "Drafting",
    });
    expect(await withDraftEngineOperation((lease) => lease.exportLocalFifoSession(owner))).toBe(exportBeforeInstall);

    const nextCard = useDraftStore.getState().view?.current_pack?.[0];
    if (!nextCard) throw new Error("Expected a pack to pick from after the rollback");
    await expect(useDraftStore.getState().pickCard(nextCard.instance_id)).resolves.toEqual({ status: "acknowledged" });
    expect(useDraftStore.getState().view?.pool).toHaveLength(2);

    const exportAfterPick = await withDraftEngineOperation((lease) => lease.exportLocalFifoSession(owner));
    expect(exportAfterPick).not.toBe(exportBeforeInstall);
    await vi.waitFor(async () => {
      await drainQuickDraftPersistence();
      expect((await loadQuickDraftSession(draftId))?.sessionJson).toBe(exportAfterPick);
    });
  }, 300_000);

  it.each(["EngineBots", "LlmSeats"] as const)(
    "keeps_a_seats_bot_routing_after_a_rollback_under_%s",
    async (drafting) => {
      const held = drafting === "LlmSeats";
      const botSteps = (view: { seats: Array<{ fifo_progress?: { completed_steps: number } | null }> }) =>
        view.seats[1].fifo_progress?.completed_steps ?? -1;

      await withDraftEngineOperation((lease) => {
        const started = lease.initializeCube(cubeList, "Seat routing proof", cubeSettings, 0, 291, drafting, NOW_MS);
        const { owner } = started;
        const exportBeforeInstall = lease.exportLocalFifoSession(owner);
        const stepsBeforeInstall = botSteps(started.view);
        const requestsBeforeInstall = lease.localFifoBuildLlmRequests(owner, endpoint, {});
        // Reach: the declaration under test is observable before the install.
        expect(requestsBeforeInstall.map((entry) => [entry.kind, entry.seat])).toEqual(held ? [["request", 1]] : []);

        const installation = lease.beginInstallation();
        installedPod(lease);
        installation.restore();

        expect(lease.exportLocalFifoSession(owner)).toBe(exportBeforeInstall);
        const requests = lease.localFifoBuildLlmRequests(owner, endpoint, {});
        expect(requests.map((entry) => [entry.kind, entry.seat])).toEqual(held ? [["request", 1]] : []);

        const view = lease.localFifoView(owner);
        const prompt = draftViewPrompt(view);
        const card = view.current_pack?.[0];
        if (!prompt || !card) throw new Error("Expected a live prompt after the rollback");
        const selected = lease.localFifoSelect(owner, {
          prompt_id: prompt,
          picked_card_instance_ids: [card.instance_id],
          burned_card_instance_ids: [],
          effect_card_instance_ids: [],
        }, NOW_MS);
        if (held) {
          // The seat's head stays held for its drafter: the engine bot did not draft it.
          expect(botSteps(selected)).toBe(stepsBeforeInstall);
          const [request] = lease.localFifoBuildLlmRequests(owner, endpoint, {});
          if (request?.kind !== "request") throw new Error("Seat 1's head was not requested");
          // The call the store makes with the owner it was issued answers the held head.
          const body = JSON.stringify({
            choices: [{ message: { role: "assistant", content: "{\"choice\": 0, \"reason\": \"proof\"}" } }],
          });
          const resolved = lease.localFifoResolveLlmPick(owner, {
            promptId: request.promptId,
            reply: { fingerprint: request.fingerprint, provider: "OpenAiCompatible", status: 200, body },
          }, NOW_MS);
          expect(resolved.llmOutcome.used, resolved.llmOutcome.error).toBe(true);
          expect(botSteps(resolved.view)).toBe(stepsBeforeInstall + 1);
        } else {
          // The paired control: under engine bots the seat does draft.
          expect(botSteps(selected)).toBeGreaterThan(stepsBeforeInstall);
        }
      });
    },
    300_000,
  );
});

function installedPod(lease: DraftEngineOperationLease) {
  return lease.createMultiplayerDraft(
    {
      type: "Cube",
      data: { cube_list_text: cubeList, cube_name: "Installed pod", cube_draft_settings: cubeSettings },
    },
    [
      { type: "Human", player_id: 0, display_name: "Host" },
      { type: "Bot", name: "Bot 1" },
    ],
    "Premier",
    403,
    "installed-pod",
    "Swiss",
    "Casual",
    0,
  );
}
