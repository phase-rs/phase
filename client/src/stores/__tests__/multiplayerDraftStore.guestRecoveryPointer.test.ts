import "fake-indexeddb/auto";
import { clear as idbClear, get, set as idbSet } from "idb-keyval";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { FakeDraftDataConnection } from "../../network/__tests__/fakeDraftDataConnection";
import { decodeDraftWireMessage, DRAFT_PROTOCOL_VERSION, type AcceptedDraftDeckOwner, type DraftMatchLaunch } from "../../network/draftProtocol";
import type { ActiveDraftPointerTxn, DraftGuestCapability } from "../../services/draftPersistence";
import { setCrossTabTxnLockWaitForTests } from "../../services/crossTabTransaction";
import { watchPointerStepReads } from "../../test/helpers/pointerStepReads";
import { installFifoWebLocks, installRefusingWebLocks, uninstallWebLocks } from "../../test/helpers/webLocks";

/*
 * Who publishes a guest's public recovery pointer, on the real lifecycle
 * store, the real guest adapter and P2PDraftGuest, the real draft peer session
 * over a fake data connection, and real persistence on fake-indexeddb. Only
 * the room join is doubled; the private save, the revocation and the guest
 * publications of the recovery-pointer transaction's capability are wrapped
 * so each row can read the order in which the private commit, the public
 * pointer and any revocation happened.
 */
const harness = vi.hoisted(() => ({
  joinRoom: vi.fn(),
  log: [] as string[],
  /** One-shot: the next private save waits on it before writing. */
  privateSaveGate: null as Promise<void> | null,
}));

// draft-core's workspace operations cannot load under vitest; contract-faithful
// fakes stand in for them (and for the preparation that loads them).
vi.mock("../../adapter/draft-adapter", async (importOriginal) => ({
  ...await importOriginal<typeof import("../../adapter/draft-adapter")>(),
  ...(await import("../../test/helpers/draftWorkspaceEngineFake")).draftWorkspaceEngineFakeExports,
}));
vi.mock("../../network/connection", async (importOriginal) => ({
  ...(await importOriginal<typeof import("../../network/connection")>()),
  joinRoom: harness.joinRoom,
}));

vi.mock("../../services/draftPersistence", async (importOriginal) => {
  const actual = await importOriginal<typeof import("../../services/draftPersistence")>();
  return {
    ...actual,
    saveDraftGuestSession: async (...args: Parameters<typeof actual.saveDraftGuestSession>) => {
      harness.log.push("privateSave:enter");
      const gate = harness.privateSaveGate;
      harness.privateSaveGate = null;
      if (gate) await gate;
      await actual.saveDraftGuestSession(...args);
      harness.log.push("privateSave:committed");
    },
    withActiveDraftPointer: <T,>(body: (pointer: ActiveDraftPointerTxn) => T) =>
      actual.withActiveDraftPointer((pointer) => body({
        ...pointer,
        publishGuest: (...args) => {
          harness.log.push(`pointerWrite:${args[0].capabilityId}`);
          return pointer.publishGuest(...args);
        },
        republishGuest: (...args) => {
          const written = pointer.republishGuest(...args);
          harness.log.push(`${written === null ? "pointerRefused" : "pointerWrite"}:${args[1].capabilityId}`);
          return written;
        },
      })),
    clearDraftGuestRecovery: async (capability: DraftGuestCapability) => {
      harness.log.push("revoke:clear");
      await actual.clearDraftGuestRecovery(capability);
    },
  };
});

import { DRAFT_ENDING_ERROR, useMultiplayerDraftStore } from "../multiplayerDraftStore";
import { useConnectivityStore } from "../connectivityStore";
import {
  clearDraftDeckSubmission,
  draftMatchGameId,
  getDraftStore,
  inspectActiveDraftGuest,
  loadDraftDeckSubmission,
  loadDraftGuestSession,
  loadDraftRoomLaunch,
  saveActiveDraftGuest,
  saveDraftDeckSubmission,
  saveDraftGuestSession,
  saveDraftRoomLaunch,
} from "../../services/draftPersistence";

import { loadP2PSession, saveP2PSessionStrict } from "../../services/p2pSession";

const POINTER_KEY = "phase-active-draft-guest";
const NATIVE_ENDPOINT = "wss://native.example/ws";
const nativeRecordKey = (capabilityId: string) => `phase-native-draft-capability:${capabilityId}`;

const hostPeerIdFor = (roomCode: string) => `host-peer-${roomCode}`;
const recordKeyFor = (roomCode: string) => `phase-draft-guest:${hostPeerIdFor(roomCode)}`;

function rawMessage(message: Record<string, unknown>): Uint8Array {
  const json = new TextEncoder().encode(JSON.stringify(message));
  const bytes = new Uint8Array(json.length + 1);
  bytes.set(json, 1);
  return bytes;
}

function lobbyView(): Record<string, unknown> {
  return {
    status: "Lobby",
    kind: "Premier",
    launch_capability: "None",
    distribution: "PickAndPass",
    commanders_required: 0,
    current_pack_number: 0,
    pick_number: 0,
    pass_direction: "Left",
    current_pack: null,
    required_pick_count: 1,
    pick_selection_mode: "Direct",
    pool: [],
    draft_effects: [],
    pool_groups: { creatures: [], non_creatures: [], lands: [] },
    seats: [],
    cards_per_pack: 14,
    pick_steps_per_pack: 14,
    pack_count: 3,
    min_deck_size: 40,
    addable_cards: [],
    timer_remaining_ms: null,
    standings: [],
    current_round: 0,
    next_pairing_round: 1,
    tournament_format: "Swiss",
    pod_policy: "Competitive",
    pairings: [],
    match_config: { match_type: "Bo1" },
  };
}

const welcome = (draftToken = "guest-token") => ({
  type: "draft_welcome",
  draftProtocolVersion: DRAFT_PROTOCOL_VERSION,
  draftToken,
  seatIndex: 2,
  draftCode: "draft-xyz",
  workspaceState: null,
  view: lobbyView(),
});

const reconnectAck = () => ({
  type: "draft_reconnect_ack",
  draftProtocolVersion: DRAFT_PROTOCOL_VERSION,
  seatIndex: 2,
  draftCode: "draft-xyz",
  workspaceState: null,
  view: lobbyView(),
});

function deferred() {
  let resolve!: () => void;
  const promise = new Promise<void>((res) => { resolve = res; });
  return { promise, resolve };
}

function storedRecord(roomCode = "ABCDE"): Promise<Record<string, unknown> | undefined> {
  return get(recordKeyFor(roomCode), getDraftStore());
}

function storedPointer(): Record<string, unknown> | null {
  const raw = localStorage.getItem(POINTER_KEY);
  return raw === null ? null : JSON.parse(raw) as Record<string, unknown>;
}

function pointerWrites(): string[] {
  return harness.log.filter((entry) => entry.startsWith("pointerWrite:"));
}

/** Writes a pair the way builds before capability names wrote it. */
async function seedUnnamedPair(draftToken = "guest-token"): Promise<void> {
  await idbSet(recordKeyFor("ABCDE"), {
    hostPeerId: hostPeerIdFor("ABCDE"),
    draftToken,
    seatIndex: 2,
    draftCode: "draft-xyz",
    roomCode: "ABCDE",
    displayName: "Alice",
    timestamp: Date.now(),
  }, getDraftStore());
  localStorage.setItem(POINTER_KEY, JSON.stringify({
    roomCode: "ABCDE",
    displayName: "Alice",
    hostPeerId: hostPeerIdFor("ABCDE"),
    timestamp: Date.now(),
  }));
}

/** Lets every pending continuation run. */
async function flush(): Promise<void> {
  for (let turn = 0; turn < 5; turn++) await new Promise((resolve) => setTimeout(resolve, 0));
}

/** A named pair for room ABCDE, as a committed admission leaves it, with an empty log. */
async function seedNamedPair(capabilityId = "cap-S"): Promise<void> {
  await saveDraftGuestSession(hostPeerIdFor("ABCDE"), {
    draftToken: "guest-token",
    seatIndex: 2,
    draftCode: "draft-xyz",
    roomCode: "ABCDE",
    displayName: "Alice",
    capabilityId,
  });
  await saveActiveDraftGuest({ roomCode: "ABCDE", displayName: "Alice", hostPeerId: hostPeerIdFor("ABCDE"), capabilityId });
  harness.log.length = 0;
}

/**
 * Another tab's native publication: its record and its pointer. Returns the
 * record and the pointer text it stored.
 */
async function storeOtherNativeSeat(): Promise<{ record: Record<string, unknown>; text: string }> {
  const record = {
    capabilityId: "cap-B",
    endpoint: NATIVE_ENDPOINT,
    draftCode: "NAT002",
    playerToken: "tok-B",
    seatIndex: 1,
    participant: "guest",
    timestamp: Date.now(),
  };
  await idbSet(nativeRecordKey("cap-B"), record, getDraftStore());
  const text = JSON.stringify({
    transport: "native",
    capabilityId: "cap-B",
    endpoint: NATIVE_ENDPOINT,
    draftCode: "NAT002",
    seatIndex: 1,
    participant: "guest",
    timestamp: Date.now(),
  });
  localStorage.setItem(POINTER_KEY, text);
  return { record, text };
}

/** Records `joinDraft`'s outcome in the order log once its promise settles. */
function observeJoin<T extends { status: string }>(joined: Promise<T>): Promise<T> {
  return joined.then((outcome) => {
    harness.log.push(`joinDraft:resolved:${outcome.status}`);
    return outcome;
  });
}

describe("guest recovery pointer publication", () => {
  /** Every room the store joined, newest last, by room code. */
  let rooms: Array<{ roomCode: string; conn: FakeDraftDataConnection; dials: FakeDraftDataConnection[] }> = [];
  const roomFor = (roomCode: string) => rooms.filter((room) => room.roomCode === roomCode).at(-1)!;
  const connFor = (roomCode: string) => roomFor(roomCode).conn;

  const openRoom = async (roomCode: string) => {
    const hostPeerId = hostPeerIdFor(roomCode);
    const conn = new FakeDraftDataConnection();
    (conn as unknown as { peer: string }).peer = hostPeerId;
    const room = { roomCode, conn, dials: [] as FakeDraftDataConnection[] };
    rooms.push(room);
    return {
      conn,
      peer: {
        id: `guest-peer-${roomCode}`,
        destroy: vi.fn(),
        connect: () => {
          const dial = new FakeDraftDataConnection();
          dial.open = false;
          (dial as unknown as { peer: string }).peer = hostPeerId;
          room.dials.push(dial);
          return dial;
        },
        on: vi.fn(),
        off: vi.fn(),
      },
      closeConn: vi.fn(),
      destroyPeer: vi.fn(),
    };
  };

  async function resetAll(): Promise<void> {
    await useMultiplayerDraftStore.getState().leave(true).catch(() => undefined);
  }

  beforeEach(async () => {
    vi.clearAllMocks();
    await resetAll();
    useMultiplayerDraftStore.getState().reset();
    useConnectivityStore.setState({ forcedOffline: false, browserOnline: true });
    localStorage.clear();
    await idbClear(getDraftStore());
    rooms = [];
    harness.privateSaveGate = null;
    harness.log.length = 0;
    harness.joinRoom.mockReset().mockImplementation((roomCode: string) => openRoom(roomCode));
  });

  afterEach(async () => {
    await resetAll();
    harness.privateSaveGate = null;
  });

  /** Starts a join and waits until its first contact is on the wire. The outcome stays pending. */
  async function startNewJoin(roomCode = "ABCDE", displayName = "Alice", signal?: AbortSignal) {
    const joined = observeJoin(useMultiplayerDraftStore.getState().joinDraft({ kind: "new", roomCode, displayName, signal }));
    await vi.waitFor(() => expect(rooms.some((room) => room.roomCode === roomCode)).toBe(true));
    await vi.waitFor(() => expect(connFor(roomCode).sentRaw.length).toBeGreaterThan(0));
    return { joined };
  }

  /** Starts a resume and waits until its reconnect request is on the wire. The outcome stays pending. */
  async function startResume() {
    const resumed = useMultiplayerDraftStore.getState().resumeDraft();
    await vi.waitFor(() => expect(rooms.length).toBeGreaterThan(0));
    await vi.waitFor(() => expect(connFor("ABCDE").sentRaw.length).toBeGreaterThan(0));
    return { resumed };
  }

  it.each(["missing", "uninstallable", "names-only", "unknown submission", "earlier submission", "earlier submission with a lower receipt revision", "wrong revision", "malformed revision"] as const)("keeps an exact outbox with a %s ACK owner", async (invalidOwner) => {
    const { joined } = await startNewJoin();
    const conn = connFor("ABCDE");
    await conn.receiveRaw(rawMessage(welcome()));
    await expect(joined).resolves.toEqual({ status: "opened" });
    const host = hostPeerIdFor("ABCDE");
    const identity = { roomCode: "ABCDE", draftToken: "guest-token" };
    const queue = (submissionId: string, name: string) => saveDraftDeckSubmission(host, {
      ...identity, draftCode: "draft-xyz", submissionId, mainDeck: [name], commanders: [], copySelection: [null],
    });
    const owner: AcceptedDraftDeckOwner = {
      seat: 2, revision: 3, submissionId: "second", mainDeck: ["Forest"], commanders: [],
      companion: null, copySelection: [null], sideboardCopyIds: [],
    };
    const ack = (submissionId: string, acceptedDeckOwner?: typeof owner, acceptedRevision?: unknown) => conn.receiveRaw(rawMessage({
      type: "draft_deck_submit_ack", submissionId, view: { ...lobbyView(), status: "Deckbuilding" },
      ...(acceptedDeckOwner ? { acceptedDeckOwner } : {}), acceptedRevision,
    }));
    const { copySelection: _main, sideboardCopyIds: _sideboard, ...namesOnly } = owner;
    const earlier = { ...owner, revision: 2, submissionId: "first", mainDeck: ["Island"] };
    const stale = invalidOwner.startsWith("earlier submission") || invalidOwner === "wrong revision";
    if (stale) {
      await conn.receiveRaw(rawMessage({
        type: "draft_state_update", acceptedDeckOwner: earlier, view: { ...lobbyView(), status: "Deckbuilding" },
      }));
      expect(useMultiplayerDraftStore.getState().submittedDeck).toEqual(["Island"]);
    }
    await queue("second", "Forest");
    const badOwner = {
      missing: undefined,
      uninstallable: { ...owner, sideboardCopyIds: ["missing-card"] },
      "names-only": namesOnly,
      "unknown submission": { ...namesOnly, revision: 4, submissionId: "third", mainDeck: ["Island"] },
      "earlier submission": earlier,
      "earlier submission with a lower receipt revision": earlier,
      "wrong revision": owner,
      "malformed revision": owner,
    };
    const revision = invalidOwner === "wrong revision" ? 4
      : invalidOwner === "malformed revision" ? "3"
      : invalidOwner === "earlier submission with a lower receipt revision" ? 1
      : invalidOwner === "earlier submission" ? 2 : 3;
    await ack("second", badOwner[invalidOwner], revision);
    await expect(loadDraftDeckSubmission(host, identity)).resolves.toMatchObject({ submissionId: "second" });
    expect(useMultiplayerDraftStore.getState().submittedDeck).toEqual(stale ? ["Island"] : []);
    if (invalidOwner === "earlier submission") {
      await ack("second", earlier);
      await expect(loadDraftDeckSubmission(host, identity)).resolves.toMatchObject({ submissionId: "second" });
    }
    if (invalidOwner === "earlier submission with a lower receipt revision") {
      // Even a projection naming B cannot settle it if the store retains A.
      await ack("second", { ...owner, revision: 1 }, 1);
      await expect(loadDraftDeckSubmission(host, identity)).resolves.toMatchObject({ submissionId: "second" });
    }
    await ack("second", owner, 3);
    await expect(loadDraftDeckSubmission(host, identity)).resolves.toBeNull();
    expect(useMultiplayerDraftStore.getState().submittedDeck).toEqual(["Forest"]);
  });

  it.each(
    (["own", "earlier", "later", "names-only", "missing", "bad sideboard IDs"] as const).flatMap((kind) =>
      ([["lower", 1], ["equal", 2], ["higher", 3]] as const).map(([relative, revision]) => ({
        kind, relative, revision,
        settles: (kind === "own" && relative === "equal") || (kind === "later" && relative === "higher"),
      })),
    ),
  )("checks exact receipt settlement: $kind record, $relative revision", async ({ kind, revision, settles }) => {
    const { joined } = await startNewJoin();
    const conn = connFor("ABCDE");
    await conn.receiveRaw(rawMessage(welcome()));
    await expect(joined).resolves.toEqual({ status: "opened" });
    const hostPeerId = hostPeerIdFor("ABCDE");
    const identity = { roomCode: "ABCDE", draftToken: "guest-token" };
    const view = { ...lobbyView(), status: "Deckbuilding", deck_submission_open: true, addable_cards: ["Plains", "Island", "Forest", "Mountain", "Swamp"] };
    await conn.receiveRaw(rawMessage({ type: "draft_state_update", view }));
    const store = useMultiplayerDraftStore.getState();

    async function queue(name: string) {
      // Fail the send after observing it, leaving the durable command and queue
      // order without installing an owner or keeping a caller in flight.
      const send = conn.send.bind(conn);
      const failSend = vi.spyOn(conn, "send").mockImplementation((bytes) => {
        send(bytes);
        throw new Error("Lost submission");
      });
      store.addBasicLand(name);
      const start = conn.sentRaw.length;
      try {
        await expect(store.submitDeck()).rejects.toThrow("Lost submission");
      } finally {
        failSend.mockRestore();
      }
      const pending = await loadDraftDeckSubmission(hostPeerId, identity);
      if (!pending) throw new Error("Expected a durable deck command");
      const messages = await Promise.all(conn.sentRaw.slice(start).map(decodeDraftWireMessage));
      expect(messages).toContainEqual(expect.objectContaining({
        type: "draft_submit_deck", submissionId: pending.submissionId, mainDeck: [name], copySelection: [null],
      }));
      await clearDraftDeckSubmission({ hostPeerId, ...identity }, pending.submissionId);
      store.removeBasicLand(name);
      return pending;
    }

    const earlier = await queue("Island");
    const own = await queue("Forest");
    const later = await queue("Mountain");
    await saveDraftDeckSubmission(hostPeerId, own);

    const record = kind === "own" ? own : kind === "earlier" ? earlier : later;
    const names = {
      seat: 2, revision, submissionId: record.submissionId, mainDeck: record.mainDeck, commanders: [],
      companion: null,
    };
    const projection: AcceptedDraftDeckOwner | undefined = kind === "missing" ? undefined
      : kind === "names-only" ? names
      : { ...names, copySelection: [null], sideboardCopyIds: kind === "bad sideboard IDs" ? ["missing-card"] : [] };
    if (projection) {
      await conn.receiveRaw(rawMessage({ type: "draft_state_update", acceptedDeckOwner: projection, view }));
    }
    const expectedDeck = kind === "missing" || kind === "bad sideboard IDs" ? [] : record.mainDeck;
    expect(useMultiplayerDraftStore.getState().submittedDeck).toEqual(expectedDeck);
    const pending = await loadDraftDeckSubmission(hostPeerId, identity);
    expect(pending).toMatchObject({ submissionId: own.submissionId, copySelection: [null] });
    await conn.receiveRaw(rawMessage({
      type: "draft_deck_submit_ack", submissionId: own.submissionId, acceptedDeckOwner: projection,
      acceptedRevision: 2, view,
    }));
    await expect(loadDraftDeckSubmission(hostPeerId, identity)).resolves.toEqual(settles ? null : pending);
    expect(useMultiplayerDraftStore.getState().submittedDeck).toEqual(expectedDeck);
  });

  it("settles older receipts while retaining a newer installed deck", async () => {
    const { joined } = await startNewJoin();
    const conn = connFor("ABCDE");
    await conn.receiveRaw(rawMessage(welcome()));
    await expect(joined).resolves.toEqual({ status: "opened" });
    const host = hostPeerIdFor("ABCDE");
    const identity = { roomCode: "ABCDE", draftToken: "guest-token" };
    const view = { ...lobbyView(), status: "Deckbuilding", deck_submission_open: true, addable_cards: ["Plains", "Island", "Forest", "Mountain", "Swamp"] };
    await conn.receiveRaw(rawMessage({ type: "draft_state_update", view }));

    async function submit(name: string) {
      const start = conn.sentRaw.length;
      useMultiplayerDraftStore.getState().addBasicLand(name);
      const settled = useMultiplayerDraftStore.getState().submitDeck();
      void settled.catch(() => undefined);
      const record = await vi.waitFor(async () => {
        const pending = await loadDraftDeckSubmission(host, identity);
        if (!pending) throw new Error("Waiting for queued deck");
        const messages = await Promise.all(conn.sentRaw.slice(start).map(decodeDraftWireMessage));
        expect(messages).toContainEqual(expect.objectContaining({
          type: "draft_submit_deck", submissionId: pending.submissionId, copySelection: [null],
        }));
        expect(pending.mainDeck).toEqual([name]);
        return pending;
      });
      return { record, settled };
    }

    const ack = (submissionId: string, acceptedDeckOwner: AcceptedDraftDeckOwner, acceptedRevision?: number) =>
      conn.receiveRaw(rawMessage({ type: "draft_deck_submit_ack", submissionId, acceptedDeckOwner, acceptedRevision, view }));
    const first = await submit("Island");
    const earlier: AcceptedDraftDeckOwner = {
      seat: 2, revision: 2, submissionId: first.record.submissionId, mainDeck: ["Island"], commanders: [],
      companion: null, copySelection: [null], sideboardCopyIds: [],
    };
    await ack(first.record.submissionId, earlier, 2);
    await first.settled;
    useMultiplayerDraftStore.getState().removeBasicLand("Island");
    const second = await submit("Forest");
    const later = { ...earlier, revision: 3, submissionId: second.record.submissionId, mainDeck: ["Forest"] };
    await ack(second.record.submissionId, earlier, 1);
    await expect(loadDraftDeckSubmission(host, identity)).resolves.toMatchObject({ submissionId: second.record.submissionId });
    expect(useMultiplayerDraftStore.getState().submittedDeck).toEqual(["Island"]);
    await ack(second.record.submissionId, later, 3);
    await second.settled;
    expect(useMultiplayerDraftStore.getState().submittedDeck).toEqual(["Forest"]);

    // Reintroduce the durable older command to exercise receipt replay on this guest.
    const { copySelection: _main, sideboardCopyIds: _sideboard, ...earlierNamesOnly } = earlier;
    for (const [projection, revision] of [[earlierNamesOnly, undefined], [later, 2]] as const) {
      await saveDraftDeckSubmission(host, first.record);
      await ack(first.record.submissionId, projection, revision);
      await expect(loadDraftDeckSubmission(host, identity)).resolves.toBeNull();
      expect(useMultiplayerDraftStore.getState().submittedDeck).toEqual(["Forest"]);
    }
  });

  it("publishes the committed pointer once", async () => {
    const { joined } = await startNewJoin();
    await connFor("ABCDE").receiveRaw(rawMessage(welcome()));
    await expect(joined).resolves.toEqual({ status: "opened" });

    const record = await storedRecord();
    const capabilityId = record?.capabilityId as string;
    expect(capabilityId).toEqual(expect.any(String));
    expect(harness.log).toEqual([
      "privateSave:enter",
      "privateSave:committed",
      `pointerWrite:${capabilityId}`,
      "joinDraft:resolved:opened",
    ]);
    const pointer = inspectActiveDraftGuest();
    expect(pointer.type).toBe("present");
    expect(pointer.type === "present" && pointer.meta.capabilityId).toBe(capabilityId);
  });

  it("an owner ended during the commit leaves no pointer", async () => {
    const save = deferred();
    harness.privateSaveGate = save.promise;
    const route = new AbortController();
    const { joined } = await startNewJoin("ABCDE", "Alice", route.signal);
    const received = connFor("ABCDE").receiveRaw(rawMessage(welcome()));
    await vi.waitFor(() => expect(harness.log).toContain("privateSave:enter"));

    route.abort();
    save.resolve();
    await received;
    await expect(joined).resolves.toEqual({ status: "superseded" });

    // Reach: the private record committed while its owner was gone.
    expect(harness.log).toContain("privateSave:committed");
    await expect(storedRecord()).resolves.toMatchObject({ draftToken: "guest-token", capabilityId: expect.any(String) });
    expect(inspectActiveDraftGuest().type).toBe("absent");
    expect(useMultiplayerDraftStore.getState()).toMatchObject({ role: null, phase: "idle" });
  });

  it("a stale owner's late commit keeps the newer pointer", async () => {
    const saveA = deferred();
    harness.privateSaveGate = saveA.promise;
    const { joined: joinedA } = await startNewJoin("ABCDE", "Alice");
    const receivedA = connFor("ABCDE").receiveRaw(rawMessage(welcome("token-A")));
    await vi.waitFor(() => expect(harness.log).toContain("privateSave:enter"));

    const { joined: joinedB } = await startNewJoin("FGHJK", "Bob");
    await connFor("FGHJK").receiveRaw(rawMessage(welcome("token-B")));
    await expect(joinedB).resolves.toEqual({ status: "opened" });

    saveA.resolve();
    await receivedA;
    await expect(joinedA).resolves.toEqual({ status: "superseded" });

    // Reach: the superseded owner's private record did commit, at its own host key.
    await expect(storedRecord("ABCDE")).resolves.toMatchObject({ draftToken: "token-A", hostPeerId: hostPeerIdFor("ABCDE") });
    expect(harness.log.filter((entry) => entry === "privateSave:committed")).toHaveLength(2);
    const recordB = await storedRecord("FGHJK");
    const pointer = inspectActiveDraftGuest();
    expect(pointer.type).toBe("present");
    if (pointer.type !== "present") return;
    expect({
      displayName: pointer.meta.displayName,
      hostPeerId: pointer.meta.hostPeerId,
      capabilityId: pointer.meta.capabilityId,
    }).toEqual({ displayName: "Bob", hostPeerId: hostPeerIdFor("FGHJK"), capabilityId: recordB?.capabilityId });
  });

  it("a kick queued behind the welcome removes the published pointer", async () => {
    const { joined } = await startNewJoin();
    const conn = connFor("ABCDE");
    const admitted = conn.receiveRaw(rawMessage(welcome()));
    const kicked = conn.receiveRaw(rawMessage({ type: "draft_kicked", reason: "Removed from draft" }));
    await Promise.all([admitted, kicked]);
    await joined;

    const written = harness.log.findIndex((entry) => entry.startsWith("pointerWrite:"));
    expect(written).toBeGreaterThanOrEqual(0);
    expect(written).toBeLessThan(harness.log.indexOf("revoke:clear"));
    expect(inspectActiveDraftGuest().type).toBe("absent");
    expect(useMultiplayerDraftStore.getState().phase).toBe("kicked");
  });

  it("a background reconnect republishes the same capability", { timeout: 15_000 }, async () => {
    const { joined } = await startNewJoin();
    await connFor("ABCDE").receiveRaw(rawMessage(welcome()));
    await expect(joined).resolves.toEqual({ status: "opened" });
    const first = storedPointer();
    expect(first).toMatchObject({ capabilityId: expect.any(String) });

    connFor("ABCDE").simulateClose();
    await new Promise((done) => setTimeout(done, 1_100));
    const dial = roomFor("ABCDE").dials.at(-1)!;
    dial.simulateOpen();
    await vi.waitFor(() => expect(dial.sentRaw.length).toBeGreaterThan(0));
    await dial.receiveRaw(rawMessage(reconnectAck()));

    expect(pointerWrites()).toEqual([`pointerWrite:${first!.capabilityId}`, `pointerWrite:${first!.capabilityId}`]);
    const latest = storedPointer();
    expect(latest).toMatchObject({ capabilityId: first!.capabilityId });
    expect(latest!.timestamp as number).toBeGreaterThan(first!.timestamp as number);
  });

  it("keeps a recovered pod installed when the match recovery deadline expires", async () => {
    await seedUnnamedPair();
    const deadline = new AbortController();
    const timeout = AbortSignal.timeout;
    const clock = vi.spyOn(AbortSignal, "timeout").mockImplementation((duration) =>
      duration === 30_000 ? deadline.signal : timeout(duration));
    try {
      const store = useMultiplayerDraftStore.getState;
      const recovery = store().recoverDraftMatch("draft-match-missing", new AbortController().signal);
      await vi.waitFor(() => expect(harness.joinRoom).toHaveBeenCalled());
      await connFor("ABCDE").receiveRaw(rawMessage(reconnectAck()));
      await vi.waitFor(() => expect(store().phase).toBe("lobby"));
      deadline.abort();
      expect(await recovery).toEqual({ status: "unavailable" });
      expect(store().role).toBe("guest");
      expect(store().phase).toBe("lobby");
    } finally {
      clock.mockRestore();
    }
  });

  function reservedGuestLaunch(podId: string, seat: number): Extract<DraftMatchLaunch, { type: "HumanGuest" }> {
    const binding = {
      podId, matchId: "pairing", round: 1, sessionKey: crypto.randomUUID(),
      lease: crypto.randomUUID(), nonce: crypto.randomUUID(), revision: 0, matchAuthoritySeat: 0,
    };
    return {
      type: "HumanGuest", matchId: binding.matchId, round: 1, localSeat: seat, opponentSeat: 0,
      opponentName: "Host", matchRoomCode: "FGAME", matchHostPeerId: "FGAME",
      localDeck: { main_deck: ["Forest"], sideboard: [], commander: [] },
      matchConfig: { match_type: "Bo1" }, binding,
      roomAdmission: {
        credential: crypto.randomUUID(),
        binding: {
          route: "OrdinaryLimited", roomCode: "FGAME", lifetime: crypto.randomUUID(), minimumDeckSize: 40,
          hostEndpoint: { roomId: `draft-endpoint-${crypto.randomUUID()}`, proofKey: crypto.randomUUID() },
          match: binding, gameToPod: [0, seat], podToGame: { 0: 0, [seat]: 1 },
        },
      },
    };
  }

  it("refuses a decoded reserved launch belonging to another pod or seat before publication", async () => {
    const { joined } = await startNewJoin();
    const conn = connFor("ABCDE");
    await conn.receiveRaw(rawMessage(welcome()));
    await expect(joined).resolves.toEqual({ status: "opened" });
    const publish = (podId: string, seat: number) => conn.receiveRaw(rawMessage({
      type: "draft_match_start", launch: reservedGuestLaunch(podId, seat),
    }));
    await publish("different-pod", 2);
    await publish("draft-xyz", 3);
    expect(useMultiplayerDraftStore.getState().matchPairing).toBeNull();
    const valid = reservedGuestLaunch("draft-xyz", 2);
    await conn.receiveRaw(rawMessage({
      type: "draft_match_start", launch: {
        ...valid, roomAdmission: { ...valid.roomAdmission!, credential: "x".repeat(36) },
      },
    }));
    expect(useMultiplayerDraftStore.getState().matchPairing).toBeNull();
    await publish("draft-xyz", 2);
    expect(useMultiplayerDraftStore.getState().matchPairing).toMatchObject({ type: "HumanGuest", localSeat: 2 });
  });

  it.each(["HumanHost", "HumanGuest"] as const)("refuses malformed %s launch fields before publication", async (type) => {
    const { joined } = await startNewJoin();
    const conn = connFor("ABCDE");
    await conn.receiveRaw(rawMessage(welcome()));
    await expect(joined).resolves.toEqual({ status: "opened" });

    const guest = reservedGuestLaunch("draft-xyz", 2);
    const { localDeck, roomAdmission, ...common } = guest;
    const room = roomAdmission!.binding;
    const printing = { set_code: "m21", collector_number: "274", automatic_art_catalog_version: 1, finish: { foil: "standard" } };
    const registration = {
      main_slots: [{ kind: "physical", name: "Forest", printing }, { kind: "virtual" }],
      sideboard: [{ name: "Island", printing }],
      companion_index: 0,
    };
    const deck = {
      ...localDeck, sideboard: ["Island"], commander: ["Forest"], companion: ["Island"],
      attraction_deck: ["Forest"], planar_deck: ["Forest"], scheme_deck: ["Forest"],
      contraption_deck: ["Forest"], sticker_sheets: ["Forest"], signature_spell: ["Forest"],
      bracket_tier: "core", combo_declaration: { kind: "intended", window: "early_game" },
      sleeve: { type: "Pattern", pattern: "Panel", color: "#171e2a" },
      printings: [{ section: "main_deck", name: "Forest", count: 1, printing: {
        set_code: printing.set_code, collector_number: printing.collector_number, finish: printing.finish,
      } }],
      acceptedRegistration: registration,
    };
    const matchConfig = { match_type: "Bo1", loop_detection: { type: "Interactive" } };
    const binding = { ...common.binding, matchAuthoritySeat: type === "HumanHost" ? 2 : 0 };
    const launch = type === "HumanHost" ? {
      ...common, type, binding, matchConfig,
      deckPayload: {
        player: deck, opponent: deck, ai_decks: [], ai_difficulties: ["Medium"],
        booster_pack_pool: ["Forest"], draft_set_codes: ["m21"],
      },
      roomAdmission: {
        binding: { ...room, match: binding, gameToPod: [2, 0], podToGame: { 0: 1, 2: 0 } },
        guestVerifier: "a".repeat(64), registrations: [registration, registration],
      },
    } : { ...guest, matchConfig, localDeck: deck };

    function wrongTypes(value: unknown, path: string[] = []): Array<{ path: string[]; wrong: unknown }> {
      // Finish is opaque JSON. Its non-JSON rejection is covered at the decoder.
      if (path.at(-1) === "finish") return [];
      const cases = path.length ? [{ path, wrong: typeof value === "number" ? "42" : 42 }] : [];
      if (value !== null && typeof value === "object") {
        return [...cases, ...Object.entries(value).flatMap(([key, entry]) => wrongTypes(entry, [...path, key]))];
      }
      return cases;
    }
    const send = (payload: unknown) => conn.receiveRaw(rawMessage({ type: "draft_match_start", launch: payload }));
    const baseline = JSON.stringify(launch);
    for (const { path, wrong } of wrongTypes(JSON.parse(baseline))) {
      const malformed = JSON.parse(baseline);
      const parent = path.slice(0, -1).reduce((value, key) => value[key], malformed);
      parent[path.at(-1)!] = wrong;
      await send(malformed);
      expect.soft(useMultiplayerDraftStore.getState().matchPairing === null, path.join(".")).toBe(true);
      useMultiplayerDraftStore.setState({ matchPairing: null });
    }

    if (launch.type === "HumanHost") {
      const { draft_set_codes: _setCodes, ...payload } = launch.deckPayload;
      await send({ ...launch, deckPayload: { ...payload, draft_set_code: 42 } });
      expect.soft(useMultiplayerDraftStore.getState().matchPairing === null, "deckPayload.draft_set_code").toBe(true);
      await send({ ...launch, deckPayload: { ...payload, draft_set_code: "m21" } });
      expect(useMultiplayerDraftStore.getState().matchPairing).toEqual(launch);
    }

    await send({ ...launch, ignoredLaunchField: 42 });
    expect(useMultiplayerDraftStore.getState().matchPairing).toEqual(launch);
  });

  it("keeps match startup on the mounted route after the pod recovery deadline", async () => {
    await seedUnnamedPair();
    const launch = reservedGuestLaunch("draft-xyz", 2);
    const gameId = draftMatchGameId(launch);
    const deadline = new AbortController();
    const route = new AbortController();
    const timeout = AbortSignal.timeout;
    const clock = vi.spyOn(AbortSignal, "timeout").mockImplementation((duration) =>
      duration === 30_000 ? deadline.signal : timeout(duration));
    const startup = deferred();
    const start = useMultiplayerDraftStore.getState().startMatchAttempt;
    const startMatchAttempt = vi.fn(async () => {
      await startup.promise;
      return { status: "started", gameId } as const;
    });
    useMultiplayerDraftStore.setState({ startMatchAttempt });
    try {
      const recover = useMultiplayerDraftStore.getState().recoverDraftMatch(gameId, route.signal);
      await vi.waitFor(() => expect(harness.joinRoom).toHaveBeenCalled());
      await connFor("ABCDE").receiveRaw(rawMessage(reconnectAck()));
      await vi.waitFor(() => expect(useMultiplayerDraftStore.getState().phase).toBe("lobby"));
      useMultiplayerDraftStore.setState({ matchPairing: launch });
      await vi.waitFor(() => expect(startMatchAttempt).toHaveBeenCalledExactlyOnceWith(route.signal));
      deadline.abort();
      expect(useMultiplayerDraftStore.getState().role).toBe("guest");
      expect(route.signal.aborted).toBe(false);
      startup.resolve();
      expect(await recover).toEqual({ status: "started", gameId });
    } finally {
      startup.resolve();
      clock.mockRestore();
      useMultiplayerDraftStore.setState({ startMatchAttempt: start });
    }
  });

  it.each([false, true])("clears the acknowledged guest's reserved records (successor: %s)", async (withSuccessor) => {
    const { joined } = await startNewJoin();
    const conn = connFor("ABCDE");
    await conn.receiveRaw(rawMessage(welcome()));
    await expect(joined).resolves.toEqual({ status: "opened" });
    const active = inspectActiveDraftGuest();
    if (active.type !== "present") throw new Error("Expected the guest capability");
    const owner = await loadDraftGuestSession(active.meta.hostPeerId, active.meta);
    if (!owner) throw new Error("Expected the private guest session");
    const launch = reservedGuestLaunch(owner.draftCode, owner.seatIndex);
    const binding = launch.binding;
    useMultiplayerDraftStore.setState({ matchPairing: launch });
    const gameId = draftMatchGameId(launch);
    const lifetime = launch.roomAdmission!.binding.lifetime;
    const key = `${owner.capabilityId}:${gameId}:${lifetime}`;
    await saveDraftRoomLaunch(owner, gameId, launch);
    await saveP2PSessionStrict(key, {
      playerToken: "match-token", playerId: 1,
      authority: { sessionKey: binding.sessionKey, hostIncarnation: "incarnation" },
    });
    expect(await loadDraftRoomLaunch(owner, gameId)).toEqual(launch);
    expect(await loadP2PSession(key)).toMatchObject({ playerToken: "match-token" });
    const sentBeforeLeave = conn.sentRaw.length;
    const leaving = useMultiplayerDraftStore.getState().leave();
    await vi.waitFor(() => expect(conn.sentRaw.length).toBeGreaterThan(sentBeforeLeave));
    const successor = withSuccessor ? {
      ...owner, hostPeerId: hostPeerIdFor("FGAME"), roomCode: "FGAME",
      capabilityId: crypto.randomUUID(), draftToken: "successor-draft-token",
    } : null;
    if (successor) {
      await saveDraftGuestSession(successor.hostPeerId, successor);
      await saveActiveDraftGuest(successor);
      await saveDraftRoomLaunch(successor, gameId, launch);
      await saveP2PSessionStrict(`${successor.capabilityId}:${gameId}:${lifetime}`, {
        playerToken: "successor-match-token", playerId: 1,
        authority: { sessionKey: binding.sessionKey, hostIncarnation: "replacement" },
      });
    }
    await conn.receiveRaw(rawMessage({
      type: "draft_leave_ack", draftProtocolVersion: DRAFT_PROTOCOL_VERSION, draftToken: owner.draftToken,
    }));
    await leaving;
    if (successor) {
      expect(inspectActiveDraftGuest()).toMatchObject({ type: "present", meta: { capabilityId: successor.capabilityId } });
      expect(await loadDraftRoomLaunch(successor, gameId)).toEqual(launch);
      expect(await loadP2PSession(`${successor.capabilityId}:${gameId}:${lifetime}`)).toMatchObject({
        playerToken: "successor-match-token",
      });
    } else {
      expect(inspectActiveDraftGuest().type).toBe("absent");
    }
    expect(await loadDraftRoomLaunch(owner, gameId)).toBeNull();
    expect(await loadP2PSession(key)).toBeNull();
  });

  it("a Leave that first reads its stored seat ends a parked match start as it begins", async () => {
    const { joined } = await startNewJoin();
    const conn = connFor("ABCDE");
    await conn.receiveRaw(rawMessage(welcome()));
    await expect(joined).resolves.toEqual({ status: "opened" });
    const active = inspectActiveDraftGuest();
    if (active.type !== "present") throw new Error("Expected the guest capability");
    const launch = reservedGuestLaunch("draft-xyz", 2);
    useMultiplayerDraftStore.setState({ matchPairing: launch });
    harness.joinRoom.mockImplementationOnce((_room: string, signal: AbortSignal) => new Promise((_resolve, reject) => {
      signal.addEventListener("abort", () => reject(signal.reason), { once: true });
    }));
    const starting = useMultiplayerDraftStore.getState().startMatch();
    await vi.waitFor(() => expect(harness.joinRoom).toHaveBeenCalledTimes(2));
    const dial = harness.joinRoom.mock.calls[1]![1] as AbortSignal;
    expect(dial.aborted).toBe(false);

    const leaving = useMultiplayerDraftStore.getState().leave(false, {
      capabilityId: active.meta.capabilityId!, gameId: "draft-match-earlier", lifetime: crypto.randomUUID(),
    });
    const endedAtOnce = dial.aborted;
    await expect(starting).resolves.toBeNull();
    await vi.waitFor(() => expect(conn.sentRaw.length).toBeGreaterThan(1));
    await conn.receiveRaw(rawMessage({
      type: "draft_leave_ack", draftProtocolVersion: DRAFT_PROTOCOL_VERSION, draftToken: "guest-token",
    }));
    await leaving;

    expect(endedAtOnce).toBe(true);
    expect(useMultiplayerDraftStore.getState()).toMatchObject({ role: null, phase: "idle", error: null });
  });

  it("a recovery on the game route opens no room while the seat's Leave is still under way after its pod route ended", async () => {
    const route = new AbortController();
    const { joined } = await startNewJoin("ABCDE", "Alice", route.signal);
    const conn = connFor("ABCDE");
    await conn.receiveRaw(rawMessage(welcome()));
    await expect(joined).resolves.toEqual({ status: "opened" });
    const active = inspectActiveDraftGuest();
    if (active.type !== "present") throw new Error("Expected the guest capability");
    const seat = (await loadDraftGuestSession(active.meta.hostPeerId, active.meta))!;
    const launch = reservedGuestLaunch("draft-xyz", 2);
    const gameId = draftMatchGameId(launch);
    await saveDraftRoomLaunch(seat, gameId, launch);
    const sent = conn.sentRaw.length;
    vi.useFakeTimers({ toFake: ["setTimeout", "clearTimeout"] });
    try {
      const leaving = useMultiplayerDraftStore.getState().leave(false)
        .then(() => "left", (error: Error) => error.message);
      await vi.waitFor(() => expect(conn.sentRaw.length).toBeGreaterThan(sent));
      route.abort();
      harness.joinRoom.mockClear();

      await expect(useMultiplayerDraftStore.getState().recoverDraftMatch(gameId, new AbortController().signal))
        .resolves.toEqual({ status: "unavailable" });

      // Reach: no owner is installed, the seat is still stored, and its Leave has not settled.
      expect(useMultiplayerDraftStore.getState()).toMatchObject({ role: null, error: DRAFT_ENDING_ERROR });
      expect(inspectActiveDraftGuest().type).toBe("present");
      expect(harness.joinRoom).not.toHaveBeenCalled();
      await vi.advanceTimersByTimeAsync(10_001);
      expect(await leaving).toBe("Draft host did not acknowledge leave");
      expect(useMultiplayerDraftStore.getState().error).toBeNull();

      // The Leave is over and the seat kept, so its room can be dialed again.
      const again = new AbortController();
      const recovering = useMultiplayerDraftStore.getState().recoverDraftMatch(gameId, again.signal);
      await vi.waitFor(() => expect(harness.joinRoom).toHaveBeenCalledOnce());
      again.abort();
      await recovering;
    } finally {
      vi.useRealTimers();
    }
  });

  it("a recovery of another tab's seat still dials its room while this tab's seat is being left", async () => {
    const route = new AbortController();
    const { joined } = await startNewJoin("ABCDE", "Alice", route.signal);
    const conn = connFor("ABCDE");
    await conn.receiveRaw(rawMessage(welcome()));
    await expect(joined).resolves.toEqual({ status: "opened" });
    const active = inspectActiveDraftGuest();
    if (active.type !== "present") throw new Error("Expected the guest capability");
    const seat = (await loadDraftGuestSession(active.meta.hostPeerId, active.meta))!;
    const sent = conn.sentRaw.length;
    vi.useFakeTimers({ toFake: ["setTimeout", "clearTimeout"] });
    try {
      const leaving = useMultiplayerDraftStore.getState().leave(false).catch(() => undefined);
      await vi.waitFor(() => expect(conn.sentRaw.length).toBeGreaterThan(sent));
      route.abort();
      const other = {
        ...seat, hostPeerId: hostPeerIdFor("FGAME"), roomCode: "FGAME", capabilityId: crypto.randomUUID(), draftToken: "other-token",
      };
      await saveDraftGuestSession(other.hostPeerId, other);
      await saveActiveDraftGuest(other);
      const launch = reservedGuestLaunch("draft-xyz", 2);
      const gameId = draftMatchGameId(launch);
      await saveDraftRoomLaunch(other, gameId, launch);
      harness.joinRoom.mockClear();

      const game = new AbortController();
      const recovering = useMultiplayerDraftStore.getState().recoverDraftMatch(gameId, game.signal);
      await vi.waitFor(() => expect(harness.joinRoom).toHaveBeenCalledOnce());
      expect(useMultiplayerDraftStore.getState().error).not.toBe(DRAFT_ENDING_ERROR);
      game.abort();
      await recovering;
      await vi.advanceTimersByTimeAsync(10_001);
      await leaving;
    } finally {
      vi.useRealTimers();
    }
  });

  it("resume names an unnamed pair and publishes it", async () => {
    await seedUnnamedPair();
    const { resumed } = await startResume();
    await connFor("ABCDE").receiveRaw(rawMessage(reconnectAck()));
    await expect(resumed).resolves.toBe("resumed");

    const capabilityId = (await storedRecord())?.capabilityId as string;
    expect(capabilityId).toEqual(expect.any(String));
    expect(capabilityId.length).toBeGreaterThan(0);
    expect(storedPointer()).toMatchObject({ capabilityId });
    expect(pointerWrites()).toEqual([`pointerWrite:${capabilityId}`]);
  });

  it("a refused attempt leaves the loaded pair as it was", async () => {
    await saveDraftGuestSession(hostPeerIdFor("ABCDE"), {
      draftToken: "guest-token",
      seatIndex: 2,
      draftCode: "draft-xyz",
      roomCode: "ABCDE",
      displayName: "Alice",
      capabilityId: "cap-S",
    });
    saveActiveDraftGuest({ roomCode: "ABCDE", displayName: "Alice", hostPeerId: hostPeerIdFor("ABCDE"), capabilityId: "cap-S" });
    const seededRecord = await storedRecord();
    const seededPointer = storedPointer();
    harness.log.length = 0;

    const { resumed } = await startResume();
    await connFor("ABCDE").receiveRaw(rawMessage({
      type: "draft_reconnect_rejected",
      kind: "ProtocolMismatch",
      reason: "Refresh both windows",
    }));
    await expect(resumed).resolves.toBe("failed");

    // Reach: only the protocol rejection's own arm reports this failure.
    expect(useMultiplayerDraftStore.getState().guestRecoveryFailure).toEqual({
      kind: "incompatible",
      message: "Refresh both windows",
    });
    await expect(storedRecord()).resolves.toEqual(seededRecord);
    expect(storedPointer()).toEqual(seededPointer);
    expect(harness.log).not.toContain("privateSave:enter");
    expect(pointerWrites()).toEqual([]);
  });

  it("a refusal before the acknowledgement removes the loaded pair", async () => {
    await seedUnnamedPair();
    const { resumed } = await startResume();
    await connFor("ABCDE").receiveRaw(rawMessage({
      type: "draft_reconnect_rejected",
      kind: "UnknownToken",
      reason: "Unknown token",
    }));
    await resumed;

    // Reach: the refusal revoked the loaded identity.
    expect(harness.log).toContain("revoke:clear");
    await expect(storedRecord()).resolves.toBeUndefined();
    expect(inspectActiveDraftGuest().type).toBe("absent");
    expect(harness.log).not.toContain("privateSave:enter");
  });

  it("after its acknowledgement commits, a kick removes the replacement", async () => {
    await seedUnnamedPair();
    const { resumed } = await startResume();
    const conn = connFor("ABCDE");
    await conn.receiveRaw(rawMessage(reconnectAck()));
    await expect(resumed).resolves.toBe("resumed");
    const capabilityId = (await storedRecord())?.capabilityId as string;
    expect(harness.log).toContain(`pointerWrite:${capabilityId}`);

    await conn.receiveRaw(rawMessage({ type: "draft_kicked", reason: "Removed from draft" }));

    await expect(storedRecord()).resolves.toBeUndefined();
    expect(inspectActiveDraftGuest().type).toBe("absent");
  });

  it.each(["a native seat's", "a guest seat's", "no pointer"] as const)(
    "a resumed guest's reconnect commit leaves another writer's pointer: %s",
    async (leg) => {
      await seedNamedPair("cap-S");
      const { resumed } = await startResume();
      // Reach: the reconnect is on the wire, and the guest's own pointer is still stored.
      expect(storedPointer()).toMatchObject({ capabilityId: "cap-S" });

      let otherText: string | null = null;
      let otherRecord: Record<string, unknown> | null = null;
      switch (leg) {
        case "a native seat's": {
          const other = await storeOtherNativeSeat();
          otherText = other.text;
          otherRecord = other.record;
          break;
        }
        case "a guest seat's":
          otherText = JSON.stringify({
            roomCode: "FGHJK",
            displayName: "Bob",
            hostPeerId: hostPeerIdFor("FGHJK"),
            timestamp: Date.now(),
            capabilityId: "cap-G",
          });
          localStorage.setItem(POINTER_KEY, otherText);
          break;
        case "no pointer":
          localStorage.removeItem(POINTER_KEY);
          break;
      }
      await connFor("ABCDE").receiveRaw(rawMessage(reconnectAck()));
      await expect(resumed).resolves.toBe("resumed");
      await flush();

      expect(localStorage.getItem(POINTER_KEY)).toBe(otherText);
      if (otherRecord) {
        await expect(get(nativeRecordKey("cap-B"), getDraftStore())).resolves.toEqual(otherRecord);
      }
      // Reach: the commit ran, then the republication ran and refused.
      expect(harness.log).toContain("privateSave:committed");
      expect(harness.log).toContain("pointerRefused:cap-S");
      expect(pointerWrites()).toEqual([]);
    },
  );

  it("a background reconnect republishes only over the pointer this guest published", { timeout: 15_000 }, async () => {
    const { joined } = await startNewJoin();
    await connFor("ABCDE").receiveRaw(rawMessage(welcome()));
    await expect(joined).resolves.toEqual({ status: "opened" });
    const capabilityId = storedPointer()?.capabilityId as string;
    expect(capabilityId).toEqual(expect.any(String));
    const other = await storeOtherNativeSeat();

    connFor("ABCDE").simulateClose();
    await new Promise((done) => setTimeout(done, 1_100));
    const dial = roomFor("ABCDE").dials.at(-1)!;
    dial.simulateOpen();
    await vi.waitFor(() => expect(dial.sentRaw.length).toBeGreaterThan(0));
    await dial.receiveRaw(rawMessage(reconnectAck()));
    // Reach: the reconnect's commit ran.
    await vi.waitFor(() => expect(harness.log.filter((entry) => entry === "privateSave:committed")).toHaveLength(2));
    await flush();

    expect(localStorage.getItem(POINTER_KEY)).toBe(other.text);
    await expect(get(nativeRecordKey("cap-B"), getDraftStore())).resolves.toEqual(other.record);
    expect(pointerWrites()).toEqual([`pointerWrite:${capabilityId}`]);
    expect(harness.log).toContain(`pointerRefused:${capabilityId}`);
  });

  it.each(["another capability", "another timestamp"] as const)(
    "a guest resume is superseded when its pointer changes during the record read: %s",
    async (leg) => {
      await seedNamedPair("cap-S");
      const pointer = storedPointer()!;
      let outcome: string | null = null;
      // Its first await is the record read, so this rewrite lands during it.
      const resumed = useMultiplayerDraftStore.getState().resumeDraft();
      localStorage.setItem(POINTER_KEY, JSON.stringify(leg === "another capability"
        ? { ...pointer, capabilityId: "cap-T" }
        : { ...pointer, timestamp: (pointer.timestamp as number) + 1 }));
      void resumed.then((value) => {
        outcome = value;
      });

      await vi.waitFor(() => expect(outcome !== null || harness.joinRoom.mock.calls.length > 0).toBe(true));
      expect(harness.joinRoom).not.toHaveBeenCalled();
      expect(outcome).toBe("superseded");
    },
  );

  it("a refused publication fails the join", async () => {
    const setItem = localStorage.setItem.bind(localStorage);
    const pointerKeys: string[] = [];
    const spy = vi.spyOn(localStorage, "setItem").mockImplementation((key: string, value: string) => {
      if (key === POINTER_KEY) {
        pointerKeys.push(key);
        throw new DOMException("Quota exceeded", "QuotaExceededError");
      }
      setItem(key, value);
    });
    const errors: Array<string | null> = [];
    const unsubscribe = useMultiplayerDraftStore.subscribe((state, previous) => {
      if (state.error !== previous.error) errors.push(state.error);
    });
    try {
      const { joined } = await startNewJoin();
      await connFor("ABCDE").receiveRaw(rawMessage(welcome()));
      await expect(joined).resolves.toMatchObject({ status: "failed" });

      // Reach: the private record committed and the publication reached storage.
      expect(harness.log).toContain("privateSave:committed");
      expect(pointerKeys).toEqual([POINTER_KEY]);
      expect(errors).toContain("Could not save draft recovery details");
      expect(inspectActiveDraftGuest().type).toBe("absent");
    } finally {
      unsubscribe();
      spy.mockRestore();
    }
  });

  it("a guest resume of an unreadable pointer keeps a pointer another context writes after reading it", async () => {
    localStorage.setItem(POINTER_KEY, "{not json");
    installFifoWebLocks();
    const getItem = localStorage.getItem.bind(localStorage);
    let spy: { mockRestore: () => void } | null = null;
    try {
      // Another same-origin tab: its own graph of the persistence authority,
      // sharing only localStorage, IndexedDB and the lock manager.
      vi.resetModules();
      const tab = await vi.importActual<typeof import("../../services/draftPersistence")>(
        "../../services/draftPersistence",
      );
      const pointerB = await tab.saveNativeDraftCapability({
        capabilityId: "cap-B",
        endpoint: NATIVE_ENDPOINT,
        draftCode: "NAT002",
        playerToken: "tok-B",
        seatIndex: 1,
        participant: "guest",
      });
      // It publishes at the resume's inspection read.
      let publishedB: Promise<void> | null = null;
      let fired = 0;
      spy = vi.spyOn(localStorage, "getItem").mockImplementation((key: string) => {
        const seen = getItem(key);
        if (key === POINTER_KEY && fired === 0) {
          fired += 1;
          publishedB = tab.publishActiveNativeDraft(pointerB);
        }
        return seen;
      });
      const outcome = await useMultiplayerDraftStore.getState().resumeDraft();
      await publishedB;
      spy.mockRestore();
      spy = null;

      expect(outcome).toBe("invalid");
      expect(storedPointer()).toMatchObject({ transport: "native", capabilityId: "cap-B" });
      // Reach: the trigger fired at the resume's read of the unreadable text.
      expect(fired).toBe(1);

      // With no other writer, a second resume of an unreadable text removes it.
      localStorage.setItem(POINTER_KEY, "{not json");
      await expect(useMultiplayerDraftStore.getState().resumeDraft()).resolves.toBe("invalid");
      expect(localStorage.getItem(POINTER_KEY)).toBeNull();
    } finally {
      spy?.mockRestore();
      uninstallWebLocks();
    }
  });

  describe("under the cross-tab recovery-pointer transaction", () => {
    const POINTER_LOCK = "phase-active-draft-pointer";
    type PersistenceModule = typeof import("../../services/draftPersistence");
    /** Another context's guest seat: its private record and the pointer it publishes. */
    const seatB = {
      roomCode: "FGHJK",
      displayName: "Bob",
      hostPeerId: hostPeerIdFor("FGHJK"),
      capabilityId: "cap-G",
    };

    afterEach(() => {
      vi.restoreAllMocks();
      setCrossTabTxnLockWaitForTests(null);
      uninstallWebLocks();
    });

    /**
     * Another same-origin tab: its own module graph of the persistence
     * authority, sharing only localStorage, IndexedDB and the lock manager.
     */
    async function otherTab(): Promise<PersistenceModule> {
      vi.resetModules();
      const tab = await vi.importActual<PersistenceModule>("../../services/draftPersistence");
      // Reach: a distinct graph, not this one.
      expect(tab.getDraftStore).not.toBe(getDraftStore);
      return tab;
    }

    /** Saves seat B's private record through `tab`, and returns it as stored. */
    async function saveSeatB(tab: PersistenceModule): Promise<Record<string, unknown> | undefined> {
      await tab.saveDraftGuestSession(seatB.hostPeerId, {
        draftToken: "token-G",
        seatIndex: 3,
        draftCode: "draft-G",
        roomCode: seatB.roomCode,
        displayName: seatB.displayName,
        capabilityId: seatB.capabilityId,
      });
      return storedRecord(seatB.roomCode);
    }

    /** Records the capability each pointer write names, in order, from now. */
    function recordPointerWrites(onWrite: (capabilityId: string) => void = () => {}): string[] {
      const setItem = localStorage.setItem.bind(localStorage);
      const written: string[] = [];
      vi.spyOn(localStorage, "setItem").mockImplementation((key: string, value: string) => {
        setItem(key, value);
        if (key !== POINTER_KEY) return;
        const capabilityId = (JSON.parse(value) as { capabilityId: string }).capabilityId;
        written.push(capabilityId);
        onWrite(capabilityId);
      });
      return written;
    }

    /** Holds the pointer lock as another tab's step would, until released. */
    function holdPointerLock(): { held: Promise<void>; release: () => void } {
      const gate = deferred();
      const holding = navigator.locks.request(POINTER_LOCK, { mode: "exclusive" }, () => gate.promise);
      return { held: holding, release: () => gate.resolve() };
    }

    async function pendingPointerRequests(): Promise<number> {
      const { pending } = await navigator.locks.query();
      return (pending ?? []).filter((request) => request.name === POINTER_LOCK).length;
    }

    it("a resumed guest's reconnect compares and writes in one step against another context's guest publication", async () => {
      installFifoWebLocks();
      await seedNamedPair("cap-S");
      const tab = await otherTab();
      const recordB = await saveSeatB(tab);
      harness.log.length = 0;

      // Another tab's guest seat publishes at the reconnect's comparison read:
      // the first read of the pointer its step's body makes, once its private
      // record has committed and its write-ahead has landed.
      let publishedB: Promise<void> | null = null;
      let fired = 0;
      watchPointerStepReads({
        nth: 1,
        after: () => harness.log.includes("privateSave:committed"),
        onRead: () => {
          fired += 1;
          publishedB = tab.saveActiveDraftGuest(seatB);
        },
      });
      const written = recordPointerWrites();

      const { resumed } = await startResume();
      await connFor("ABCDE").receiveRaw(rawMessage(reconnectAck()));
      await expect(resumed).resolves.toBe("resumed");
      await publishedB;
      await flush();

      expect(storedPointer()).toMatchObject({ roomCode: "FGHJK", hostPeerId: seatB.hostPeerId, capabilityId: "cap-G" });
      await expect(storedRecord("FGHJK")).resolves.toEqual(recordB);
      await expect(loadDraftGuestSession(seatB.hostPeerId)).resolves.toMatchObject({ draftToken: "token-G" });
      // Reach: the trigger fired once, the reconnect's comparison passed and it wrote.
      expect(fired).toBe(1);
      expect(written).toEqual(["cap-S", "cap-G"]);
      expect(harness.log).toContain("pointerWrite:cap-S");
    });

    it(
      "a new seat's welcome reads its standing pointer in the same step as its write, against another context's guest publication",
      { timeout: 15_000 },
      async () => {
        installFifoWebLocks();
        const tab = await otherTab();
        const recordB = await saveSeatB(tab);
        harness.log.length = 0;

        // Another tab's guest seat publishes right after the welcome's write.
        let publishedB: Promise<void> | null = null;
        let fired = 0;
        const written = recordPointerWrites((capabilityId) => {
          if (capabilityId === "cap-G" || fired > 0) return;
          fired += 1;
          publishedB = tab.saveActiveDraftGuest(seatB);
        });

        const { joined } = await startNewJoin();
        await connFor("ABCDE").receiveRaw(rawMessage(welcome()));
        await expect(joined).resolves.toEqual({ status: "opened" });
        await publishedB;
        const ownId = (await storedRecord())?.capabilityId as string;
        expect(ownId).toEqual(expect.any(String));

        connFor("ABCDE").simulateClose();
        await new Promise((done) => setTimeout(done, 1_100));
        const dial = roomFor("ABCDE").dials.at(-1)!;
        dial.simulateOpen();
        await vi.waitFor(() => expect(dial.sentRaw.length).toBeGreaterThan(0));
        await dial.receiveRaw(rawMessage(reconnectAck()));
        // Reach: the reconnect's commit ran.
        await vi.waitFor(() => expect(harness.log.filter((entry) => entry === "privateSave:committed")).toHaveLength(2));
        await flush();

        expect(storedPointer()).toMatchObject({ roomCode: "FGHJK", hostPeerId: seatB.hostPeerId, capabilityId: "cap-G" });
        await expect(storedRecord("FGHJK")).resolves.toEqual(recordB);
        await expect(tab.loadDraftGuestSession(seatB.hostPeerId)).resolves.toMatchObject({ draftToken: "token-G" });
        expect(harness.log).toContain(`pointerRefused:${ownId}`);
        // Reach: the trigger fired once, after the welcome's own write.
        expect(fired).toBe(1);
        expect(written).toEqual([ownId, "cap-G"]);
      },
    );

    it.each(["a new seat's welcome", "a resumed seat's reconnect"] as const)(
      "%s hands its pointer over only under the recovery-pointer lock",
      async (admission) => {
        installFifoWebLocks();
        if (admission === "a resumed seat's reconnect") await seedNamedPair("cap-S");
        const before = localStorage.getItem(POINTER_KEY);
        const holder = holdPointerLock();
        try {
          let outcome: unknown = null;
          let received: Promise<void>;
          if (admission === "a new seat's welcome") {
            const { joined } = await startNewJoin();
            void joined.then((value) => {
              outcome = value;
            });
            received = connFor("ABCDE").receiveRaw(rawMessage(welcome()));
          } else {
            const { resumed } = await startResume();
            void resumed.then((value) => {
              outcome = value;
            });
            received = connFor("ABCDE").receiveRaw(rawMessage(reconnectAck()));
          }

          await vi.waitFor(async () => expect(await pendingPointerRequests()).toBe(1));
          // Reach: the private record committed, and the hand-over waits for the lock.
          expect(harness.log).toContain("privateSave:committed");
          expect(pointerWrites()).toEqual([]);
          expect(localStorage.getItem(POINTER_KEY)).toBe(before);
          expect(outcome).toBeNull();

          holder.release();
          await holder.held;
          await received;
          await vi.waitFor(() => expect(outcome).not.toBeNull());
          expect(outcome).toEqual(admission === "a new seat's welcome" ? { status: "opened" } : "resumed");
          const capabilityId = (await storedRecord())?.capabilityId as string;
          expect(pointerWrites()).toEqual([`pointerWrite:${capabilityId}`]);
          expect(storedPointer()).toMatchObject({ capabilityId });
        } finally {
          holder.release();
        }
      },
    );

    it.each(["refused", "timed out"] as const)(
      "a new seat whose recovery-pointer transaction is %s fails its join and publishes nothing",
      async (refusal) => {
        let holder: { held: Promise<void>; release: () => void } | null = null;
        if (refusal === "refused") {
          installRefusingWebLocks(new DOMException("denied", "SecurityError"));
        } else {
          installFifoWebLocks();
          setCrossTabTxnLockWaitForTests(50);
          holder = holdPointerLock();
        }
        const errors: Array<string | null> = [];
        const unsubscribe = useMultiplayerDraftStore.subscribe((state, previous) => {
          if (state.error !== previous.error) errors.push(state.error);
        });
        try {
          const { joined } = await startNewJoin();
          await connFor("ABCDE").receiveRaw(rawMessage(welcome()));
          await expect(joined).resolves.toMatchObject({ status: "failed" });

          // Reach: the private record committed before the hand-over's transaction.
          expect(harness.log).toContain("privateSave:committed");
          expect(pointerWrites()).toEqual([]);
          expect(errors).toContain("Could not save draft recovery details");
          expect(storedPointer()).toBeNull();
        } finally {
          unsubscribe();
          holder?.release();
        }
      },
    );

    /**
     * Refuses every step's result write until restored: a put of the pointer's
     * record in a transaction that has not written its generation (a
     * write-ahead writes both in one transaction).
     */
    function refuseResultWrites(): { refused: () => number; restore: () => void } {
      const put = IDBObjectStore.prototype.put;
      const writesAhead = new WeakSet<IDBTransaction>();
      let refused = 0;
      const spy = vi.spyOn(IDBObjectStore.prototype, "put").mockImplementation(function (
        this: IDBObjectStore,
        value: unknown,
        key?: IDBValidKey,
      ) {
        if (key === "phase-active-draft-pointer-generation") writesAhead.add(this.transaction);
        if (key !== "phase-active-draft-pointer-record" || writesAhead.has(this.transaction)) {
          return put.call(this, value, key);
        }
        refused += 1;
        throw new DOMException("refused", "UnknownError");
      });
      return { refused: () => refused, restore: () => spy.mockRestore() };
    }

    it("a new seat whose pointer's result cannot be recorded fails its join and leaves no pointer", async () => {
      installFifoWebLocks();
      const fault = refuseResultWrites();
      const errors: Array<string | null> = [];
      const unsubscribe = useMultiplayerDraftStore.subscribe((state, previous) => {
        if (state.error !== previous.error) errors.push(state.error);
      });
      try {
        const { joined } = await startNewJoin();
        await connFor("ABCDE").receiveRaw(rawMessage(welcome()));
        await expect(joined).resolves.toMatchObject({ status: "failed" });
        expect(errors).toContain("Could not save draft recovery details");
        expect(storedPointer()).toBeNull();

        // Reach: the private record committed and the hand-over's body wrote the seat's pointer,
        // whose result writes were refused.
        expect(harness.log).toContain("privateSave:committed");
        expect(pointerWrites()).toHaveLength(1);
        expect(fault.refused()).toBeGreaterThanOrEqual(2);
      } finally {
        unsubscribe();
        fault.restore();
      }
    });

    it(
      "a reconnect whose pointer's result cannot be recorded leaves the pointer it stood on, and the next acknowledgement republishes over it",
      { timeout: 15_000 },
      async () => {
        installFifoWebLocks();
        let fault: { refused: () => number; restore: () => void } | null = null;
        const errors: Array<string | null> = [];
        const unsubscribe = useMultiplayerDraftStore.subscribe((state, previous) => {
          if (state.error !== previous.error) errors.push(state.error);
        });
        try {
          const { joined } = await startNewJoin();
          await connFor("ABCDE").receiveRaw(rawMessage(welcome()));
          await expect(joined).resolves.toEqual({ status: "opened" });
          const welcomed = localStorage.getItem(POINTER_KEY);
          const capabilityId = storedPointer()?.capabilityId as string;
          expect(capabilityId).toEqual(expect.any(String));

          connFor("ABCDE").simulateClose();
          await new Promise((done) => setTimeout(done, 1_100));
          const dial = roomFor("ABCDE").dials.at(-1)!;
          dial.simulateOpen();
          await vi.waitFor(() => expect(dial.sentRaw.length).toBeGreaterThan(0));
          fault = refuseResultWrites();
          await dial.receiveRaw(rawMessage(reconnectAck()));
          // The acknowledgement's commit ran, its hand-over wrote, and its step has ended.
          await vi.waitFor(() => expect(pointerWrites()).toHaveLength(2));
          await vi.waitFor(async () => expect((await navigator.locks.query()).held).toEqual([]));
          await flush();
          const refused = fault.refused();
          fault.restore();
          fault = null;

          // The faulted acknowledgement's write was undone.
          expect(localStorage.getItem(POINTER_KEY)).toBe(welcomed);
          // Reach: its commit ran, both of its step's result writes were refused, and its handshake failed.
          expect(harness.log.filter((entry) => entry === "privateSave:committed")).toHaveLength(2);
          expect(refused).toBe(2);
          await vi.waitFor(() => expect(errors).toContain("Could not save draft recovery details"));

          // The guest's loop dials again, and the next acknowledgement republishes over that pointer.
          await vi.waitFor(() => expect(roomFor("ABCDE").dials.length).toBeGreaterThan(1), { timeout: 8_000 });
          const redial = roomFor("ABCDE").dials.at(-1)!;
          redial.simulateOpen();
          await vi.waitFor(() => expect(redial.sentRaw.length).toBeGreaterThan(0));
          await redial.receiveRaw(rawMessage(reconnectAck()));
          await vi.waitFor(() => expect(harness.log.filter((entry) => entry === "privateSave:committed")).toHaveLength(3));
          await flush();

          expect(harness.log).not.toContain(`pointerRefused:${capabilityId}`);
          const latest = storedPointer()!;
          expect(latest).toMatchObject({ capabilityId });
          expect(latest.timestamp as number).toBeGreaterThan(JSON.parse(welcomed!).timestamp as number);
        } finally {
          unsubscribe();
          fault?.restore();
        }
      },
    );
  });
});
