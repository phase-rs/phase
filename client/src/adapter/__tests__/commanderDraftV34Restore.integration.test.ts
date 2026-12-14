import "fake-indexeddb/auto";
import { cleanup, fireEvent, render, screen, waitFor } from "@testing-library/react";
import { createElement } from "react";
import { readFile } from "node:fs/promises";
import { resolve } from "node:path";
import { gunzipSync } from "node:zlib";
import { delMany, get, setMany } from "idb-keyval";
import { expect, it, vi } from "vitest";
import initDraft from "@wasm/draft";
import { loadSavedDeck } from "../../constants/storage";
import { FakeDataConnection } from "../../network/__tests__/fakeDataConnection";
import * as connection from "../../network/connection";
import { decodeDraftWireMessage, type DraftP2PMessage } from "../../network/draftProtocol";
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
import type { DraftCardPlacement } from "../../components/draft/workspace/types";
import type { DraftDeckPayload } from "../../network/draftProtocol";
import * as deckCompatibility from "../../services/deckCompatibility";
import * as engineRuntime from "../../services/engineRuntime";
import { saveDraftHostSession } from "../../services/draftPersistence";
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

  async draftMessages(): Promise<DraftP2PMessage[]> {
    return Promise.all(this.sentRaw.map(decodeDraftWireMessage));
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
    await delMany(records.map(([key]) => key), disk);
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
      await awaitSavedDeckLibraryIdle();
      await delMany([hostKey], disk);
      await resetSavedDeckLibraryForTests();
      uninstallWebLocks();
      vi.unstubAllGlobals();
      vi.restoreAllMocks();
    }
  }, 30_000,
);
