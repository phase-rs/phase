import "fake-indexeddb/auto";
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
