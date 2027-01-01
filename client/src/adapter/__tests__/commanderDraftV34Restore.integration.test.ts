import "fake-indexeddb/auto";
import { cleanup, fireEvent, render, screen, waitFor } from "@testing-library/react";
import { createElement } from "react";
import { readFile } from "node:fs/promises";
import { resolve } from "node:path";
import { gunzipSync } from "node:zlib";
import { delMany, get, setMany } from "idb-keyval";
import { expect, it, vi } from "vitest";
import initDraft, { resolve_workspace_policy } from "@wasm/draft";

// The real draft WASM, with `resolve_workspace_policy` observed (it still runs
// the real export) so a test can read the exact request a repair made.
vi.mock("@wasm/draft", async (importOriginal) => {
  const actual = await importOriginal<typeof import("@wasm/draft")>();
  return { ...actual, resolve_workspace_policy: vi.fn(actual.resolve_workspace_policy) };
});
import { loadSavedDeck } from "../../constants/storage";
import { FakeDataConnection } from "../../network/__tests__/fakeDataConnection";
import * as connection from "../../network/connection";
import {
  decodeDraftWireMessage, encodeDraftWireMessage, type DraftP2PMessage, type DraftReceivedMessage,
} from "../../network/draftProtocol";
import type { TransportConnection, TransportPeer } from "../../network/transport";
import {
  getDraftStore,
  loadDraftDeckSubmission,
  loadDraftGuestSession,
  loadDraftHostSession,
} from "../../services/draftPersistence";
import { useMultiplayerDraftStore } from "../../stores/multiplayerDraftStore";
import {
  awaitSavedDeckLibraryIdle,
  installFifoWebLocks,
  resetSavedDeckLibraryForTests,
  uninstallWebLocks,
} from "../../test/helpers/webLocks";
import { DraftAdapter } from "../draft-adapter";
import { P2PDraftHost } from "../p2p-draft-host";
import { commanderDraftV34 } from "./fixtures/commanderDraftV34";

import { LimitedDeckBuilder } from "../../components/draft/LimitedDeckBuilder";
import { createDraftWorkspaceState } from "../../components/draft/workspace/workspacePlacement";
import { createDefaultDraftWorkspacePreferences } from "../../components/draft/workspace/workspacePreferences";
import { projectWorkspacePartition } from "../../components/draft/workspace/workspaceProjection";
import type { DraftCardPlacement, DraftWorkspaceState } from "../../components/draft/workspace/types";
import type { DraftDeckPayload } from "../../network/draftProtocol";
import * as deckCompatibility from "../../services/deckCompatibility";
import * as engineRuntime from "../../services/engineRuntime";
import { clearActiveDraftPod, saveActiveDraftPod, saveDraftHostSession } from "../../services/draftPersistence";
import type { DraftCardInstance } from "../draft-adapter";

class LinkedDraftConnection extends FakeDataConnection {
  other?: LinkedDraftConnection;

  constructor(readonly peer: string) {
    super();
  }

  override send(bytes: unknown): void {
    if (!(bytes instanceof Uint8Array)) throw new Error("Expected draft wire bytes");
    this.sentRaw.push(bytes);
    void this.other?.simulateData(bytes);
  }

  async draftMessages(): Promise<DraftReceivedMessage[]> {
    return Promise.all(this.sentRaw.map(decodeDraftWireMessage));
  }
}

/**
 * A host-to-guest link that can stand in one packet: the guest reads exactly
 * what the real host sent, except that `rewrite` may replace a decoded message
 * (re-encoded on the real wire format) before delivery. Order is preserved.
 */
class RewritingDraftConnection extends LinkedDraftConnection {
  rewrite?: (message: DraftReceivedMessage) => DraftP2PMessage | null;
  private delivery: Promise<void> = Promise.resolve();

  override send(bytes: unknown): void {
    if (!(bytes instanceof Uint8Array)) throw new Error("Expected draft wire bytes");
    this.sentRaw.push(bytes);
    const other = this.other;
    this.delivery = this.delivery.then(async () => {
      let out = bytes;
      if (this.rewrite) {
        const replacement = this.rewrite(await decodeDraftWireMessage(bytes));
        if (replacement) out = await encodeDraftWireMessage(replacement);
      }
      await other?.simulateData(out);
    });
  }
}

it("settles a v34 Commander Draft receipt and publishes the latest accepted commander after restore", async () => {
  const wasm = await readFile(resolve(__dirname, "../../wasm/draft_wasm_bg.wasm"));
  await initDraft({ module_or_path: await WebAssembly.compile(wasm) });

  const peerId = "phase2-ABCDE";
  const legacyCommander = "Halana, Kessig Ranger";
  const acceptedCommander = "Jared Carthalion, True Heir";
  const acceptedDeck = [acceptedCommander, ...Array<string>(59).fill("Forest")];
  const records = JSON.parse(gunzipSync(Buffer.from(commanderDraftV34, "base64")).toString("utf8")) as
    [string, { timestamp?: number }][];
  const disk = getDraftStore();
  // Replay within the original recovery window without rewriting any persisted fields.
  vi.spyOn(Date, "now").mockReturnValue(
    Math.max(...records.map(([, value]) => value.timestamp ?? 0)),
  );
  installFifoWebLocks();
  let host: P2PDraftHost | undefined;
  try {
    await resetSavedDeckLibraryForTests();
    await setMany(records, disk);
    const [saved, guest, outbox] = await Promise.all([
      loadDraftHostSession(peerId),
      loadDraftGuestSession(peerId),
      loadDraftDeckSubmission(peerId),
    ]);
    if (saved.type !== "admitted" || !guest || !outbox) throw new Error("Expected the v34 recovery records");
    expect(saved.session.acceptedDeckOwners).toBeUndefined();
    expect(outbox.commanders).toEqual([legacyCommander]);
    expect(saved.session.deckSubmissionReceipts).toEqual(expect.arrayContaining([
      expect.objectContaining({ seat: guest.seatIndex, submissionId: outbox.submissionId }),
    ]));

    let accept!: (conn: TransportConnection) => void;
    const peer = { id: peerId, destroy() {} } as unknown as TransportPeer;
    const session = saved.session;
    host = new P2PDraftHost(peer, (handler) => {
      accept = handler;
      return () => {};
    }, session.poolInput, session.kind, session.podSize, session.hostDisplayName,
    session.tournamentFormat, session.podPolicy, undefined, peerId, session.roomCode);
    const submit = vi.spyOn(DraftAdapter.prototype, "submitDeckForSeat");
    expect((await host.restoreFromPersisted(session))?.status).toBe("Deckbuilding");
    await host.initialize();

    const hostSide = new LinkedDraftConnection("guest");
    const guestSide = new LinkedDraftConnection(peerId);
    hostSide.other = guestSide;
    guestSide.other = hostSide;
    vi.spyOn(connection, "joinRoom").mockImplementation(async () => {
      accept(hostSide as unknown as TransportConnection);
      return {
        conn: guestSide as unknown as TransportConnection,
        peer: { id: "guest", destroy() {} } as unknown as TransportPeer,
        closeConn: () => guestSide.close(),
        destroyPeer: () => guestSide.close(),
      };
    });

    expect(await useMultiplayerDraftStore.getState().joinDraft({
      kind: "reconnect", hostPeerId: peerId, roomCode: guest.roomCode,
      draftToken: guest.draftToken, displayName: guest.displayName,
    })).toEqual({ status: "opened" });

    await vi.waitUntil(
      async () => (await get("phase-draft-deck-submission:" + peerId, disk)) === undefined,
      5_000,
    );
    expect((await guestSide.draftMessages()).filter(({ type }) => type === "draft_submit_deck")).toEqual([
      expect.objectContaining({
        submissionId: outbox.submissionId, mainDeck: outbox.mainDeck, commanders: [legacyCommander],
      }),
    ]);
    expect(submit).not.toHaveBeenCalled();
    const acknowledgements = (await hostSide.draftMessages()).filter(
      (message) => message.type === "draft_deck_submit_ack",
    );
    expect(acknowledgements).toHaveLength(1);
    expect(acknowledgements[0].submissionId).toBe(outbox.submissionId);
    expect(acknowledgements[0].acceptedDeckOwner).toMatchObject({
      seat: guest.seatIndex, submissionId: "later-accepted-deck",
      mainDeck: acceptedDeck, commanders: [acceptedCommander],
    });
    expect(useMultiplayerDraftStore.getState().submittedDeck).toEqual(acceptedDeck);
    await vi.waitUntil(() => loadSavedDeck("[Autosave] Commander Draft") !== null, 5_000);
    expect(loadSavedDeck("[Autosave] Commander Draft")?.commander).toEqual([acceptedCommander]);
  } finally {
    await useMultiplayerDraftStore.getState().leave(true);
    await host?.dispose();
    await awaitSavedDeckLibraryIdle();
    await delMany([...records.map(([key]) => key), "phase-active-draft-pod-generation"], disk);
    await resetSavedDeckLibraryForTests();
    uninstallWebLocks();
    vi.restoreAllMocks();
  }
}, 30_000);

it.each(["designated", "undesignated"] as const)(
  "submits a recovered Piper grant with the %s fixture through draft-core",
  async (fixture) => {
    const wasm = await readFile(resolve(__dirname, "../../wasm/draft_wasm_bg.wasm"));
    await initDraft({ module_or_path: await WebAssembly.compile(wasm) });

    const piper = "The Prismatic Piper";
    const alternate = "Halana, Kessig Ranger";
    const records = JSON.parse(gunzipSync(Buffer.from(commanderDraftV34, "base64")).toString("utf8")) as
      [string, unknown][];
    const disk = getDraftStore();
    const hostKey = "phase-draft-host:phase2-ABCDE";
    const peerId = "phase2-ABCDE";
    const pod = useMultiplayerDraftStore.getState;
    const preferences = createDefaultDraftWorkspacePreferences();
    const rejectsGrant = fixture === "undesignated";

    installFifoWebLocks();
    try {
      await resetSavedDeckLibraryForTests();
      await setMany(records.filter(([key]) => key === hostKey), disk);
      const saved = await loadDraftHostSession(peerId);
      if (saved.type !== "admitted") throw new Error("Expected the v34 host record");
      const session = saved.session;
      const exported = JSON.parse(session.draftSessionJson!) as { pools: DraftCardInstance[][] };
      const [original, spare] = exported.pools[0];
      expect(spare.name).toBe(alternate);
      const drafted = { ...original, name: piper, collector_number: "1", type_line: "Legendary Creature — Shapeshifter" };
      exported.pools[0] = [drafted, spare];
      const draftedPlacement: DraftCardPlacement = {
        zone: rejectsGrant ? "deck" : "sideboard", column: 2, row: 0, order: 0,
      };
      const sparePlacement: DraftCardPlacement = {
        zone: rejectsGrant ? "deck" : "sideboard", column: 3, row: 0, order: 0,
      };
      const forests = Array.from({ length: rejectsGrant ? 57 : 59 }, (_, order) => ({
        instanceId: `forest-${order}`, name: "Forest",
      }));
      const retained = {
        ...createDraftWorkspaceState(),
        placements: {
          ...Object.fromEntries(forests.map(({ instanceId }, order) => [
            instanceId, { zone: "deck" as const, column: 0, row: 0, order },
          ])),
          [drafted.instance_id]: draftedPlacement,
          [spare.instance_id]: sparePlacement,
          "displaced-grant": { zone: "sideboard" as const, column: 1, row: 0, order: 0 },
        },
        virtualBasics: [...forests, { instanceId: "displaced-grant", name: piper }],
      };
      await saveDraftHostSession(peerId, {
        ...session, draftSessionJson: JSON.stringify(exported), perSeatWorkspaceSnapshots: { 0: retained },
      });
      const persisted = await loadDraftHostSession(peerId);
      if (persisted.type !== "admitted") throw new Error("Expected persisted grant fixture");
      // A recovery resumes the pod the stored locator leads to, as the saved
      // pod resume does, so the locator names this record before resuming.
      saveActiveDraftPod({
        id: peerId, roomCode: session.roomCode!, kind: session.kind, podSize: session.podSize,
        hostDisplayName: session.hostDisplayName, tournamentFormat: session.tournamentFormat,
        podPolicy: session.podPolicy, phase: "deckbuilding", pickCount: 0, updatedAt: Date.now(),
      });

      vi.spyOn(connection, "hostRoom").mockResolvedValue({
        roomCode: session.roomCode!, peerId,
        peer: { id: peerId, destroy() {} } as unknown as TransportPeer,
        onGuestConnected: () => () => {},
        destroy: () => {},
      });
      const emptyAbilities = { keywords: [], abilities: [], triggers: [], static_abilities: [], replacements: [] };
      const legendary = { supertypes: ["Legendary"], core_types: ["Creature"], subtypes: [] };
      vi.stubGlobal("fetch", vi.fn(async () => Response.json({
        [piper.toLowerCase()]: { ...emptyAbilities, name: piper, mana_cost: { type: "NoCost" }, card_type: legendary },
        [alternate.toLowerCase()]: { ...emptyAbilities, name: alternate, mana_cost: { type: "NoCost" }, card_type: legendary },
      })));
      // The builder's separate card-data worker is a UI dependency. The host
      // submit below calls the real DraftAdapter and its WASM reducer.
      vi.spyOn(engineRuntime, "commanderCandidates").mockResolvedValue([piper]);
      vi.spyOn(engineRuntime, "isCardCompanion").mockResolvedValue(false);
      vi.spyOn(deckCompatibility, "evaluateDeckCompatibility").mockResolvedValue({
        standard: { compatible: false, reasons: [] }, commander: { compatible: true, reasons: [] },
        bo3_ready: false, unknown_cards: [], selected_format_compatible: true, selected_format_reasons: [],
        color_identity: [], color_distribution: [],
      });
      const restore = vi.spyOn(P2PDraftHost.prototype, "restoreFromPersisted");
      const submit = vi.spyOn(DraftAdapter.prototype, "submitDeckForSeat");
      expect(await pod().resumeHostedDraft({
        isCurrent: () => true,
        config: {
          poolInput: session.poolInput, kind: session.kind, podSize: session.podSize,
          hostDisplayName: session.hostDisplayName, tournamentFormat: session.tournamentFormat,
          podPolicy: session.podPolicy, persistenceId: peerId, preferredRoomCode: session.roomCode,
          recovery: { session: persisted.session },
        },
      })).toBe("resumed");
      expect(pod().view?.status).toBe("Deckbuilding");
      expect(pod().view?.grantable_commander_fillers).toContainEqual(expect.objectContaining({ card_name: piper }));
      const host = restore.mock.contexts[0] as P2PDraftHost;
      for (const workspace of [pod().workspaceState, host.getHostWorkspaceState()]) {
        expect(workspace?.placements[drafted.instance_id]).toEqual(draftedPlacement);
        expect(workspace?.placements).not.toHaveProperty("displaced-grant");
        expect(workspace?.virtualBasics).toEqual(forests);
      }

      await waitFor(async () => {
        const repaired = await loadDraftHostSession(peerId);
        expect(repaired.type === "admitted" && repaired.session.perSeatWorkspaceSnapshots?.[0])
          .toEqual(host.getHostWorkspaceState());
      });

      function Builder() {
        const state = useMultiplayerDraftStore();
        return createElement(LimitedDeckBuilder, {
          showSuggestions: false,
          local: {
            view: state.view!, workspace: state.workspaceState!, preferences,
            interactionLocked: false, onPreferencesChange: () => {},
            onWorkspaceChange: state.setWorkspaceState, onSubmitDeck: state.submitDeck,
            onWorkspaceTransaction: (next, baseline) => (state.setWorkspaceState(next, baseline)
              ? useMultiplayerDraftStore.getState().workspaceState
              : null),
            onAddBasicLand: state.addBasicLand, onRemoveBasicLand: state.removeBasicLand,
          },
        });
      }

      render(createElement(Builder));
      const grant = screen.getByRole("button", { name: `Add ${piper}` });
      expect(grant).toBeEnabled();
      fireEvent.click(grant);
      const workspace = pod().workspaceState!;
      const added = workspace.virtualBasics.filter(({ name }) => name === piper);
      expect(added).toHaveLength(1);
      expect(added[0].instanceId).not.toBe("displaced-grant");
      expect(workspace.placements[added[0].instanceId].zone).toBe("deck");
      expect(workspace.placements[drafted.instance_id]).toEqual(draftedPlacement);
      const { mainDeck, sideboard } = projectWorkspacePartition(workspace, pod().view!.pool);

      if (rejectsGrant) {
        expect(mainDeck.filter((name) => name === piper)).toHaveLength(2);
        expect(pod().view!.pool.filter(({ name }) => name === piper)).toHaveLength(1);
        // Submit the invalid request directly through the store so the builder's
        // local compatibility gate cannot conceal the authoritative rejection.
        await expect(pod().submitDeck([alternate])).rejects.toThrow(/1 copy\(ies\) added beyond the 1 drafted, but only 0 designated/);
        expect(submit).toHaveBeenCalledExactlyOnceWith(0, mainDeck, [alternate]);
        expect(pod().view?.seats[0].has_submitted_deck).toBe(false);
      } else {
        expect(mainDeck.filter((name) => name === piper)).toHaveLength(1);
        expect(sideboard).toEqual([piper, alternate]);
        fireEvent.click(await screen.findByRole("button", { name: piper }));
        const submitButton = screen.getByRole("button", { name: "Submit Deck" });
        await waitFor(() => expect(submitButton).toBeEnabled());
        fireEvent.click(submitButton);
        await waitFor(() => expect(pod().view?.seats[0].has_submitted_deck).toBe(true));
        expect(submit).toHaveBeenCalledExactlyOnceWith(0, mainDeck, [piper]);
        const hostSession = JSON.parse(await new DraftAdapter().exportSession()) as {
          submitted_decks: Record<string, { main_deck: string[]; commanders: string[] }>;
          pools: DraftCardInstance[][];
        };
        const submitted = hostSession.submitted_decks[0];
        expect(submitted.main_deck).toEqual(mainDeck);
        expect(submitted.commanders).toEqual([piper]);
        expect(submitted.main_deck.filter((name) => name === piper).length
          - hostSession.pools[0].filter(({ name }) => name === piper).length).toBe(0);
        const reconstruct = host as unknown as {
          submittedDeckForSeat(session: typeof hostSession, seat: number): DraftDeckPayload;
        };
        expect(reconstruct.submittedDeckForSeat(hostSession, 0).sideboard).toEqual([alternate]);
      }
    } finally {
      cleanup();
      await pod().leave(true);
      clearActiveDraftPod();
      await awaitSavedDeckLibraryIdle();
      await delMany([hostKey, "phase-active-draft-pod-generation"], disk);
      await resetSavedDeckLibraryForTests();
      uninstallWebLocks();
      vi.unstubAllGlobals();
      vi.restoreAllMocks();
    }
  }, 30_000,
);

// R11: a guest's legacy workspace from a mixed CMR + CLB Commander Draft -- a
// displaced virtual Piper saved in the Pool beside a drafted Piper (its genuine
// CMR #1 printing) and retained virtual Piper and Faceless One commanders --
// arrives through the real guest decoder carrying both max-two grants, is
// repaired by the real draft-core policy, published once to the real host,
// persisted, and survives a host reload and a guest reconnect unchanged.
it("repairs a guest's legacy grant through the real decoder and draft-core, and the repair survives host reload and reconnect", async () => {
  const wasm = await readFile(resolve(__dirname, "../../wasm/draft_wasm_bg.wasm"));
  await initDraft({ module_or_path: await WebAssembly.compile(wasm) });
  const policyCalls = vi.mocked(resolve_workspace_policy);
  policyCalls.mockClear();

  const piper = "The Prismatic Piper";
  const faceless = "Faceless One";
  const peerId = "phase2-ABCDE";
  const hostKey = "phase-draft-host:" + peerId;
  const guestKey = "phase-draft-guest:" + peerId;
  const records = JSON.parse(gunzipSync(Buffer.from(commanderDraftV34, "base64")).toString("utf8")) as
    [string, { timestamp?: number }][];
  const disk = getDraftStore();
  vi.spyOn(Date, "now").mockReturnValue(
    Math.max(...records.map(([, value]) => value.timestamp ?? 0)),
  );
  installFifoWebLocks();
  const hosts: P2PDraftHost[] = [];
  try {
    await resetSavedDeckLibraryForTests();
    await setMany(records.filter(([key]) => key === hostKey || key === guestKey), disk);
    const [saved, guest] = await Promise.all([loadDraftHostSession(peerId), loadDraftGuestSession(peerId)]);
    if (saved.type !== "admitted" || !guest) throw new Error("Expected the v34 host and guest records");
    const seat = guest.seatIndex;
    const exported = JSON.parse(saved.session.draftSessionJson!) as {
      config: { source: { type: string; data: { codes: string[] } } };
      pools: DraftCardInstance[][];
      submitted_decks?: Record<string, unknown>;
    };
    // The draft contained Commander Legends AND Battle for Baldur's Gate
    // boosters, so CR 903.13e grants both The Prismatic Piper and Faceless One.
    exported.config.source.data.codes = ["CMR", "CLB", "CMR"];
    const [, ...rest] = exported.pools[seat];
    // A drafted Piper with its genuine printing: Commander Legends #1.
    const twin: DraftCardInstance = {
      instance_id: "CMR-1-0-1", name: piper, set_code: "cmr", collector_number: "1", rarity: "special",
      printing: { set_code: "cmr", collector_number: "1" },
      colors: [], cmc: 5, type_line: "Legendary Creature — Shapeshifter",
    };
    exported.pools[seat] = [twin, ...rest];
    // The guest seat is still building: no accepted deck owns its workspace.
    if (exported.submitted_decks) delete exported.submitted_decks[String(seat)];
    await saveDraftHostSession(peerId, {
      ...saved.session,
      draftSessionJson: JSON.stringify(exported),
      deckSubmissionReceipts: (saved.session.deckSubmissionReceipts ?? []).filter((receipt) => receipt.seat !== seat),
      perSeatWorkspaceSnapshots: {},
    });

    const twinPlacement: DraftCardPlacement = { zone: "sideboard", column: 2, row: 0, order: 0 };
    const forests = Array.from({ length: 3 }, (_, order) => ({ instanceId: `forest-${order}`, name: "Forest" }));
    const retainedGrants = [
      { instanceId: "kept", name: piper },
      { instanceId: "faceless-kept", name: faceless },
    ];
    const legacy: DraftWorkspaceState = {
      ...createDraftWorkspaceState(),
      placements: {
        ...Object.fromEntries(forests.map(({ instanceId }, order) => [
          instanceId, { zone: "deck" as const, column: 0, row: 0, order },
        ])),
        [twin.instance_id]: twinPlacement,
        kept: { zone: "deck", column: 1, row: 0, order: 0 },
        "faceless-kept": { zone: "deck", column: 1, row: 0, order: 1 },
        displaced: { zone: "sideboard", column: 1, row: 0, order: 0 },
      },
      virtualBasics: [...forests, ...retainedGrants, { instanceId: "displaced", name: piper }],
    };

    const startHost = async () => {
      const persisted = await loadDraftHostSession(peerId);
      if (persisted.type !== "admitted") throw new Error("Expected the persisted host record");
      const session = persisted.session;
      let accept!: (conn: TransportConnection) => void;
      const peer = { id: peerId, destroy() {} } as unknown as TransportPeer;
      const host = new P2PDraftHost(peer, (handler) => {
        accept = handler;
        return () => {};
      }, session.poolInput, session.kind, session.podSize, session.hostDisplayName,
      session.tournamentFormat, session.podPolicy, undefined, peerId, session.roomCode);
      hosts.push(host);
      expect((await host.restoreFromPersisted(session))?.status).toBe("Deckbuilding");
      await host.initialize();
      const hostSide = new RewritingDraftConnection("guest");
      const guestSide = new LinkedDraftConnection(peerId);
      hostSide.other = guestSide;
      guestSide.other = hostSide;
      vi.spyOn(connection, "joinRoom").mockImplementation(async () => {
        accept(hostSide as unknown as TransportConnection);
        return {
          conn: guestSide as unknown as TransportConnection,
          peer: { id: "guest", destroy() {} } as unknown as TransportPeer,
          closeConn: () => guestSide.close(),
          destroyPeer: () => guestSide.close(),
        };
      });
      return { host, hostSide, guestSide };
    };
    const reconnect = async () => expect(await useMultiplayerDraftStore.getState().joinDraft({
      kind: "reconnect", hostPeerId: peerId, roomCode: guest.roomCode,
      draftToken: guest.draftToken, displayName: guest.displayName,
    })).toEqual({ status: "opened" });
    const updatesFrom = async (side: LinkedDraftConnection) => (await side.draftMessages())
      .filter((message) => message.type === "draft_workspace_update");
    const pod = useMultiplayerDraftStore.getState;
    const grants = [
      { card_name: piper, max_copies: 2 },
      { card_name: faceless, max_copies: 2 },
    ];
    const expectDecodedView = () => {
      const view = pod().view!;
      expect(view.grantable_commander_fillers).toEqual(expect.arrayContaining(grants));
      expect(view.grantable_commander_fillers).toHaveLength(2);
      expect(view.pool.find(({ instance_id }) => instance_id === twin.instance_id)).toMatchObject({
        name: piper, set_code: "cmr", collector_number: "1", printing: { set_code: "cmr", collector_number: "1" },
      });
    };

    // First contact: the host holds no snapshot for the seat; the legacy
    // workspace rides its reconnect acknowledgement, through the real decoder.
    const first = await startHost();
    first.hostSide.rewrite = (message) => (message.type === "draft_reconnect_ack"
      ? { ...message, workspaceState: legacy }
      : null);
    await reconnect();
    await vi.waitUntil(() => pod().workspaceState?.virtualBasics.every(({ instanceId }) => instanceId !== "displaced"), 5_000);
    expectDecodedView();

    // The repair the guest made: the actual request it sent to draft-core and
    // the answer it applied.
    const repairCalls = policyCalls.mock.calls
      .map(([json], index) => ({ request: JSON.parse(json) as { virtual_copies: { instance_id: string }[] }, index }))
      .filter(({ request }) => request.virtual_copies.some(({ instance_id }) => instance_id === "displaced"));
    expect(repairCalls.length).toBeGreaterThan(0);
    for (const { request, index } of repairCalls) {
      expect(request).toEqual({
        addable_cards: pod().view!.addable_cards,
        grantable_commander_fillers: expect.arrayContaining(grants),
        virtual_copies: [
          ...forests.map(({ instanceId, name }) => ({ instance_id: instanceId, name, zone: "deck" })),
          { instance_id: "kept", name: piper, zone: "deck" },
          { instance_id: "faceless-kept", name: faceless, zone: "deck" },
          { instance_id: "displaced", name: piper, zone: "pool" },
        ],
        drafted_deck: expect.any(Array),
      });
      const answer = policyCalls.mock.results[index].value as {
        remove_virtual_ids: string[];
        virtual_deck_only_ids: string[];
      };
      expect(answer.remove_virtual_ids).toEqual(["displaced"]);
      expect(answer.virtual_deck_only_ids).toEqual(["kept", "faceless-kept"]);
    }

    const repaired = pod().workspaceState!;
    expect(repaired.placements[twin.instance_id]).toEqual(twinPlacement);
    expect(repaired.placements).not.toHaveProperty("displaced");
    expect(repaired.virtualBasics).toEqual([...forests, ...retainedGrants]);
    expect(repaired.placements.kept).toEqual(legacy.placements.kept);
    expect(repaired.placements["faceless-kept"]).toEqual(legacy.placements["faceless-kept"]);

    // One repaired publish reaches the host, which persists it.
    await vi.waitUntil(async () => (await updatesFrom(first.guestSide)).length > 0, 5_000);
    const published = await updatesFrom(first.guestSide);
    expect(published).toHaveLength(1);
    expect((published[0] as { workspaceState: DraftWorkspaceState }).workspaceState).toEqual(repaired);
    await waitFor(async () => {
      const persisted = await loadDraftHostSession(peerId);
      expect(persisted.type === "admitted" && persisted.session.perSeatWorkspaceSnapshots?.[seat]).toEqual(repaired);
    });

    // Host reload and guest reconnect: the repaired workspace, both grants and
    // the twin's printing come back as they were, and nothing is repaired or
    // published again.
    await pod().leave(true);
    await first.host.dispose();
    vi.mocked(connection.joinRoom).mockRestore();
    const second = await startHost();
    await reconnect();
    await vi.waitUntil(async () => (await second.hostSide.draftMessages())
      .some((message) => message.type === "draft_reconnect_ack"), 5_000);
    const ack = (await second.hostSide.draftMessages()).find((message) => message.type === "draft_reconnect_ack") as
      { workspaceState: DraftWorkspaceState | null };
    expect(ack.workspaceState).toEqual(repaired);
    await vi.waitUntil(() => pod().workspaceState !== null && pod().view !== null, 5_000);
    expectDecodedView();
    expect(pod().workspaceState).toEqual(repaired);
    expect(await updatesFrom(second.guestSide)).toHaveLength(0);
  } finally {
    await useMultiplayerDraftStore.getState().leave(true);
    for (const host of hosts) await host.dispose();
    await awaitSavedDeckLibraryIdle();
    await delMany([hostKey, guestKey, "phase-active-draft-pod-generation"], disk);
    await resetSavedDeckLibraryForTests();
    uninstallWebLocks();
    vi.restoreAllMocks();
  }
}, 60_000);
