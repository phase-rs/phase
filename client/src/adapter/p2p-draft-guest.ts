import { isDraftRoomLaunchForSeat } from "../network/draftProtocol";
/**
 * P2P Draft Tournament Guest.
 *
 * Connects to a P2PDraftHost, receives filtered draft views, and
 * submits picks and deck lists. Persists the draft token in IndexedDB
 * for reconnection (P2P-04, P2P-07).
 *
 * Mirrors `P2PGuestAdapter` architecture: the guest holds no
 * authoritative state — everything is server-said (host-said).
 */

import { prepareWorkspacePolicy, workspacePolicyPrepared, type DraftPlayerView, type SeatPublicView, type SharedStackPileDecision } from "./draft-adapter";
import { DraftReconnectRejected, type DraftGuestRecoveryFailure } from "./draftGuestRecoveryFailure";
import {
  classifyDraft27Compatibility,
  Draft27IncompatibilityError,
} from "./draft-compatibility";
import {
  createDraftPeerSession,
  type DraftPeerSession,
} from "../network/draftPeerSession";
import {
  dialPeer,
  RECONNECT_DIAL_TIMEOUT_MS,
  parseRoomCode,
} from "../network/connection";
import type { TransportConnection, TransportPeer } from "../network/transport";
import {
  deckPayloadFingerprint,
  hasExactDraftDeckIntent,
  ownerArtRows,
  DRAFT_PROTOCOL_VERSION,
  isDraftFifoMessage,
  type DraftReconnectRejectionKind,
} from "../network/draftProtocol";
import type {
  AcceptedDraftDeckOwner,
  DraftDeckExactIntent,
  DraftCommanderLaunch,
  DraftFifoCarriedView,
  DraftFifoMessage,
  DraftMatchLaunch,
  DraftMatchSettlement,
  DraftReceivedMessage,
  DraftPauseReason,
} from "../network/draftProtocol";
import {
  saveDraftGuestSession,
  clearDraftGuestRecovery,
  clearDraftDeckSubmission,
  loadDraftDeckSubmission,
  loadDraftGuestCapability,
  saveDraftDeckSubmission,
  withActiveDraftPointer,
  ActiveDraftPointerUnavailableError,
} from "../services/draftPersistence";
import type {
  ActiveDraftGuestMeta,
  ActiveDraftPointerTxn,
  DraftGuestCapability,
  DraftGuestCapabilityOwner,
} from "../services/draftPersistence";
import type {
  DraftIntergameCommand,
  DraftIntergameCommandAck,
} from "../services/intergameCommandLedger";
import {
  validateWorkspaceState,
  type DraftWorkspaceState,
} from "../components/draft/workspace/types";
import { assertNever } from "../utils/assertNever";

// ── Types ──────────────────────────────────────────────────────────────

interface DeckOwnerConfirmation {
  matches: (record: AcceptedDraftDeckOwner) => boolean;
  confirm: () => void;
}

/**
 * The public pointer to a committed private recovery record. Only the
 * lifecycle owner publishes it; the guest hands it over, with the
 * recovery-pointer transaction it holds, and never writes it.
 */
export type DraftGuestRecoveryPointer = Readonly<Pick<ActiveDraftGuestMeta, "roomCode" | "displayName" | "hostPeerId">> & {
  readonly capabilityId: string;
};

export type DraftGuestEvent =
  | { type: "recoveryCommitted"; pointer: DraftGuestRecoveryPointer; recovery: ActiveDraftPointerTxn }
  | { type: "joined"; seatIndex: number; draftCode: string }
  | { type: "reconnected"; seatIndex: number }
  | { type: "workspaceRestored"; workspaceState: DraftWorkspaceState | null }
  | { type: "viewUpdated"; view: DraftPlayerView; acceptedDeckOwner?: AcceptedDraftDeckOwner; confirmDeckOwner?: DeckOwnerConfirmation }
  | { type: "pickAcknowledged"; view: DraftPlayerView }
  | { type: "deckSubmissionAcknowledged"; submissionId: string; view: DraftPlayerView }
  | { type: "recoveredDeckSubmissionAccepted"; mainDeck: string[]; commanders: string[]; companion?: string | null; view: DraftPlayerView }
  | { type: "lobbyUpdate"; seats: SeatPublicView[]; joined: number; total: number }
  | { type: "draftPaused"; reason: DraftPauseReason }
  | { type: "draftResumed" }
  | { type: "pairing"; round: number; table: number; opponentName: string; matchHostPeerId: string; matchId: string }
  | { type: "matchResult"; matchId: string; winnerSeat: number | null }
  | { type: "matchSettlementAcknowledged"; matchId: string; receiptId: string; revision: number }
  | { type: "timerSync"; remainingMs: number }
  | { type: "matchStart"; launch: DraftMatchLaunch }
  | { type: "commanderLaunch"; launch: DraftCommanderLaunch }
  | { type: "bo3SideboardPrompt"; matchId: string; gameNumber: number; score: { p0_wins: number; p1_wins: number; draws: number }; loserSeat: number | null; timerMs: number }
  | { type: "bo3ChoosePlayDraw"; matchId: string; gameNumber: number; score: { p0_wins: number; p1_wins: number; draws: number }; timerMs: number }
  | { type: "bo3GameStart"; matchId: string; gameNumber: number; firstPlayerSeat: number }
  | { type: "bo3AuthorizedCommand"; command: DraftIntergameCommand; acknowledgement: DraftIntergameCommandAck }
  | { type: "bo3ScoreUpdate"; matchId: string; scoreA: number; scoreB: number }
  | { type: "kicked"; reason: string }
  | { type: "hostLeft"; reason: string }
  | { type: "error"; message: string }
  | { type: "reconnecting"; attempt: number }
  | { type: "reconnectFailed"; failure: DraftGuestRecoveryFailure };

export type { DraftGuestRecoveryFailure } from "./draftGuestRecoveryFailure";

/** First contact is intentionally an exclusive choice, never token fallback. */
export type DraftGuestConnection =
  | {
      kind: "new";
      roomCode: string;
      displayName: string;
    }
  | {
      kind: "reconnect";
      roomCode: string;
      displayName: string;
      draftToken: string;
      capabilityId?: string | null;
    };

type DraftGuestEventListener = (event: DraftGuestEvent) => void;

/** Whether a deck-submission send is the awaited caller action or a reconnect's durable replay. */
type DeckSubmissionOrigin = "caller" | "replay";

/**
 * What a handshake rejection does with its session: retire it, or leave it to
 * a caller that retires it after settling the work the session still carries.
 */
type HandshakeSessionAction = "retire" | "callerRetires";

/** Which host message admitted the guest's durable records. */
type RecoveryAdmission = "welcome" | "reconnect";

const RECONNECT_BACKOFF_MS = [1_000, 2_000, 4_000, 8_000, 15_000, 30_000, 60_000];
const RECONNECT_STEADY_STATE_MS = 60_000;
/**
 * Budget for the *post-open* application handshake — the wait for the host's
 * `draft_welcome` / `draft_reconnect_ack` after `attachSession` on an already
 * open, ordered channel. Its cost is one application round trip, so it is not
 * ICE-sensitive and stays at 10s. The reconnect *dial* budget is a different
 * quantity and lives in `RECONNECT_DIAL_TIMEOUT_MS`.
 */
const FIRST_CONTACT_TIMEOUT_MS = 10_000;
const LEAVE_ACK_TIMEOUT_MS = 10_000;

function reconnectFailureForRejection(
  kind: DraftReconnectRejectionKind,
  message: string,
): DraftGuestRecoveryFailure {
  switch (kind) {
    case "Kicked":
    case "UnknownToken":
      return { kind: "invalid", message };
    case "ProtocolMismatch":
      return { kind: "incompatible", message };
    case "NoReconnectWindow":
      return { kind: "retryable", message };
  }
}

interface DraftHandshake {
  session: DraftPeerSession;
  /** The admission this session's first contact asked for. */
  admission: RecoveryAdmission;
  route: GuestRecoveryRoute;
  resolve: () => void;
  reject: (reason: Error) => void;
  cleanup: () => void;
}

interface OwnedRetryWait {
  timer: ReturnType<typeof setTimeout>;
  resolve: () => void;
  reject: (reason: Error) => void;
  cleanup: () => void;
  settled: boolean;
}

interface GuestRecoveryRoute {
  generation: number;
  state: "active" | "cancelled";
  session: DraftPeerSession | null;
  retryWait: OwnedRetryWait | null;
}

interface DraftDeckSubmissionWaiter {
  exact: boolean;
  acknowledgement: Promise<void>;
  resolve: () => void;
  reject: (error: Error) => void;
  activeAttempts: number;
  mainDeck: string[];
  commanders: string[];
  companion?: string | null;
  callerAttempts: number;
  acknowledged: boolean;
  sessions: Set<DraftPeerSession>;
  routes: Set<GuestRecoveryRoute>;
}

// ── P2PDraftGuest ──────────────────────────────────────────────────────

export class P2PDraftGuest {
  private listeners: DraftGuestEventListener[] = [];
  private session: DraftPeerSession | null = null;
  private draftToken: string | null = null;
  private draftCode: string | null = null;
  private seatIndex: number | null = null;
  private terminated = false;
  /**
   * A host may explicitly revoke the persisted capability (kick, terminal
   * host shutdown, or an acknowledged leave).  This is intentionally
   * narrower than `terminated`: a protocol mismatch is terminal for this
   * transport attempt but should retain recovery for a refreshed client.
   */
  private recoveryRevoked = false;
  /** The one capability this guest's durable records belong to, bound once its private record is written. */
  private capability: DraftGuestCapability | null = null;
  private currentView: DraftPlayerView | null = null;
  private handshake: DraftHandshake | null = null;
  private reconnecting = false;
  /** One route owns both the admitted session and any reconnect continuation. */
  private recoveryRoute: GuestRecoveryRoute | null = null;
  private nextRecoveryGeneration = 0;
  private acceptedDeckOwnerSeat: number | null = null;
  // Keep the order of durable commands even after their waiters settle.
  private readonly deckSubmissionOrder = new Map<string, number>();
  private deckSubmissionWaiters = new Map<string, DraftDeckSubmissionWaiter>();
  private landSuggestionWaiters = new Map<
    string,
    {
      session: DraftPeerSession;
      resolve: (lands: Record<string, number>) => void;
      reject: (error: Error) => void;
    }
  >();
  /** Set synchronously so two UI clicks share one outbox command. */
  private pendingDeckSubmission: Promise<void> | null = null;
  private pendingLeave: Promise<void> | null = null;
  private leaveAcknowledgement: {
    session: DraftPeerSession;
    draftToken: string;
    resolve: () => void;
    reject: (error: Error) => void;
  } | null = null;

  constructor(
    private readonly guestPeer: TransportPeer,
    private readonly hostPeerId: string,
    private readonly initialConn: TransportConnection,
    private readonly connection: DraftGuestConnection,
  ) {
    if (connection.kind === "reconnect") {
      this.draftToken = connection.draftToken;
    }
  }

  // ── Event emitter ──────────────────────────────────────────────────

  onEvent(listener: DraftGuestEventListener): () => void {
    this.listeners.push(listener);
    return () => {
      this.listeners = this.listeners.filter((l) => l !== listener);
    };
  }

  private emit(event: DraftGuestEvent): void {
    for (const listener of this.listeners) {
      listener(event);
    }
  }

  // ── Initialization ─────────────────────────────────────────────────

  async initialize(signal?: AbortSignal, reconnectAttemptLimit = Number.POSITIVE_INFINITY): Promise<void> {
    // The workspace policy answers synchronously wherever the delivered
    // workspace is reconciled, so it is ready before any view can arrive.
    if (!workspacePolicyPrepared()) await prepareWorkspacePolicy();
    const route = this.beginRecoveryRoute();
    // A new guest gets exactly one join attempt. Only a persisted capability
    // may use retry, and every retry waits for a complete host acknowledgement.
    if (this.connection.kind === "new") {
      await this.handshakeOn(this.initialConn, signal, false, route);
      return;
    }

    let conn = this.initialConn;
    for (let attempt = 0; this.isCurrentRoute(route) && !this.terminated && attempt < reconnectAttemptLimit; attempt++) {
      try {
        await this.handshakeOn(conn, signal, true, route);
        return;
      } catch (err) {
        if (!this.isCurrentRoute(route) || this.terminated || signal?.aborted) throw asError(err);
        if (attempt + 1 >= reconnectAttemptLimit) throw asError(err);
        this.emit({ type: "reconnecting", attempt: attempt + 1 });
        await this.waitForRetry(route, attempt, signal);
        if (!this.isCurrentRoute(route) || this.terminated || signal?.aborted) throw abortError();
        conn = await this.openReconnectConnection(signal, route);
      }
    }
    throw abortError();
  }

  private beginRecoveryRoute(): GuestRecoveryRoute {
    const previous = this.recoveryRoute;
    if (previous) this.cancelRecoveryRoute(previous, abortError());
    const route: GuestRecoveryRoute = {
      generation: this.nextRecoveryGeneration++,
      state: "active",
      session: null,
      retryWait: null,
    };
    this.recoveryRoute = route;
    return route;
  }

  private isCurrentRoute(route: GuestRecoveryRoute): boolean {
    return this.recoveryRoute === route && route.state === "active";
  }

  private attachSession(conn: TransportConnection, route: GuestRecoveryRoute): DraftPeerSession {
    const session = createDraftPeerSession(conn, {
      onSessionEnd: () => {
        this.handleSessionEnd(session, route);
      },
    });
    this.session = session;
    route.session = session;
    session.onMessage((msg) => {
      // A timed-out or superseded connection must never promote a later
      // reconnect attempt with its delayed acknowledgement.
      if (this.session === session && this.isCurrentRoute(route) && route.session === session) {
        return this.handleHostMessage(msg, session);
      }
    });
    return session;
  }

  private async handshakeOn(
    conn: TransportConnection,
    signal?: AbortSignal,
    reconnect = true,
    route: GuestRecoveryRoute = this.recoveryRoute ?? this.beginRecoveryRoute(),
  ): Promise<void> {
    if (signal?.aborted) throw abortError();
    if (!this.isCurrentRoute(route)) throw abortError();
    if (this.session) this.retireSession(this.session);
    if (!this.isCurrentRoute(route)) throw abortError();
    const session = this.attachSession(conn, route);
    await new Promise<void>((resolve, reject) => {
      const timer = setTimeout(() => {
        this.rejectHandshake(session, new Error("Draft host did not acknowledge connection"), "retire");
      }, FIRST_CONTACT_TIMEOUT_MS);
      const onAbort = () => this.rejectHandshake(session, abortError(), "retire");
      signal?.addEventListener("abort", onAbort, { once: true });
      this.handshake = {
        session,
        admission: reconnect ? "reconnect" : "welcome",
        route,
        resolve,
        reject,
        cleanup: () => {
          clearTimeout(timer);
          signal?.removeEventListener("abort", onAbort);
        },
      };
      void this.sendFirstContact(session, reconnect)
        .catch((err: unknown) => this.rejectHandshake(session, asError(err), "retire"));
    });
  }

  private sendFirstContact(session: DraftPeerSession, reconnect: boolean): Promise<void> {
    if (!reconnect) {
      return session.send({
        type: "draft_join",
        displayName: this.connection.displayName,
        draftProtocolVersion: DRAFT_PROTOCOL_VERSION,
      });
    }
    if (!this.draftToken) return Promise.reject(new Error("Draft reconnect token is unavailable"));
    return session.send({
      type: "draft_reconnect",
      draftToken: this.draftToken,
      draftProtocolVersion: DRAFT_PROTOCOL_VERSION,
    });
  }

  /**
   * Whether an acknowledgement answers the first contact this session still
   * waits on. A repeated one, or one of the kind it did not ask for, changes
   * nothing.
   */
  private answersFirstContact(session: DraftPeerSession, admission: RecoveryAdmission): boolean {
    return this.handshake?.session === session && this.handshake.admission === admission;
  }

  private resolveHandshake(session: DraftPeerSession): void {
    const handshake = this.handshake;
    if (
      !handshake
      || handshake.session !== session
      || !this.isCurrentRoute(handshake.route)
      || handshake.route.session !== session
    ) return;
    this.handshake = null;
    handshake.cleanup();
    handshake.resolve();
  }

  private rejectHandshake(session: DraftPeerSession, reason: Error, action: HandshakeSessionAction): void {
    const handshake = this.handshake;
    if (!handshake || handshake.session !== session) return;
    this.handshake = null;
    handshake.cleanup();
    if (action === "retire") this.retireSession(session);
    handshake.reject(reason);
  }

  private retireSession(session: DraftPeerSession): void {
    if (this.session === session) this.session = null;
    this.failLandSuggestionWaiters("Draft connection retired", session);
    if (this.recoveryRoute?.session === session) this.recoveryRoute.session = null;
    session.close("Draft reconnect attempt retired");
  }

  private handleSessionEnd(session: DraftPeerSession, route: GuestRecoveryRoute): void {
    if (this.session !== session || !this.isCurrentRoute(route) || route.session !== session) return;
    this.session = null;
    this.failLandSuggestionWaiters("Draft host disconnected", session);
    route.session = null;
    if (this.handshake?.session === session) {
      this.rejectHandshake(session, new Error("Draft host disconnected before acknowledging"), "retire");
    } else {
      if (this.leaveAcknowledgement?.session === session) {
        this.leaveAcknowledgement.reject(new Error("Draft host disconnected before acknowledging leave"));
        this.leaveAcknowledgement = null;
      }
      this.handleHostDisconnect(route);
    }
  }

  // ── Actions ────────────────────────────────────────────────────────

  /** Submit one whole CR 903.13b pick step — every card this seat drafts now. */
  async submitPick(cardInstanceIds: string[]): Promise<void> {
    if (!this.session) throw new Error("Not connected to draft host");
    await this.session.send({ type: "draft_pick", cardInstanceIds });
  }

  async submitPickWithDraftEffect(
    effectCardInstanceId: string,
    cardInstanceIds: string[],
  ): Promise<void> {
    if (!this.session) throw new Error("Not connected to draft host");
    await this.session.send({
      type: "draft_pick_with_draft_effect",
      effectCardInstanceId,
      cardInstanceIds,
    });
  }

  /**
   * Submit one whole shared-stack turn decision. Names no cards: the host
   * acknowledges with `draft_pick_ack`, whose view carries the engine's
   * `shared_stack.decisions` counter — the only acknowledgement signal a
   * decline can produce, since a decline adds nothing to any pool.
   *
   * `pile` is the guest's optimistic-concurrency check against the engine's
   * cursor. Legality is not consulted here or anywhere else on the client.
   */
  async submitSharedStackDecision(
    pile: number,
    decision: SharedStackPileDecision,
  ): Promise<void> {
    if (!this.session) throw new Error("Not connected to draft host");
    await this.session.send({ type: "draft_pile_decision", pile, decision });
  }

  suggestLands(): Promise<Record<string, number>> {
    const session = this.session;
    if (!session) return Promise.reject(new Error("Not connected to draft host"));
    const requestId = crypto.randomUUID();
    return new Promise<Record<string, number>>((resolve, reject) => {
      this.landSuggestionWaiters.set(requestId, { session, resolve, reject });
      void session.send({ type: "draft_suggest_lands", requestId }).catch((error: unknown) => {
        const waiter = this.landSuggestionWaiters.get(requestId);
        if (!waiter || waiter.session !== session) return;
        this.landSuggestionWaiters.delete(requestId);
        waiter.reject(asError(error));
      });
    });
  }

  submitDeck(
    mainDeck: string[], commanders: string[], companion?: string | null, intent: DraftDeckExactIntent = {},
    onQueued?: (submissionId: string) => void,
  ): Promise<void> {
    if (this.pendingDeckSubmission) return this.pendingDeckSubmission;
    const submission = this.submitDeckInner([...mainDeck], [...commanders], companion, {
      ...(intent.copySelection !== undefined ? { copySelection: [...intent.copySelection] } : {}),
      ...(intent.printings !== undefined ? { printings: ownerArtRows(intent.printings) } : {}),
    }, onQueued);
    this.pendingDeckSubmission = submission;
    void submission.then(
      () => {
        if (this.pendingDeckSubmission === submission) this.pendingDeckSubmission = null;
      },
      () => {
        if (this.pendingDeckSubmission === submission) this.pendingDeckSubmission = null;
      },
    );
    return submission;
  }

  private async submitDeckInner(
    mainDeck: string[], commanders: string[], companion: string | null | undefined, intent: DraftDeckExactIntent,
    onQueued?: (submissionId: string) => void,
  ): Promise<void> {
    const session = this.session;
    const identity = this.deckSubmissionIdentity();
    if (!identity) throw new Error("Draft identity is unavailable");
    const existing = await loadDraftDeckSubmission(this.hostPeerId, identity);
    // CR 903.3: the designation is part of the payload's identity, not a
    // decoration on it. Fingerprinting `mainDeck` alone would let a resubmit
    // that changes only the commander read as "same payload" and silently
    // replay the STORED designation, discarding the player's change.
    const samePayload = existing !== null
      && deckPayloadFingerprint(existing.mainDeck, existing.commanders, existing.companion, existing)
        === deckPayloadFingerprint(mainDeck, commanders, companion, intent);
    if (!session || this.session !== session) throw new Error("Draft connection changed");
    if (existing && !samePayload) {
      throw new Error("A deck submission is still awaiting host confirmation");
    }
    const submissionId = existing?.submissionId ?? crypto.randomUUID();
    const payload = existing?.mainDeck ?? mainDeck;
    const designation = existing?.commanders ?? commanders;
    const companionDesignation = existing ? existing.companion : companion;
    if (!existing) {
      await saveDraftDeckSubmission(this.hostPeerId, {
        ...identity,
        draftCode: this.draftCode!,
        submissionId,
        mainDeck: payload,
        commanders: designation,
        companion: companionDesignation,
        ...intent,
      });
    }
    if (this.session !== session) throw new Error("Draft connection changed");
    onQueued?.(submissionId);
    await this.sendDeckSubmission(submissionId, payload, designation, companionDesignation, "caller", existing ?? intent);
  }

  private async sendDeckSubmission(
    submissionId: string,
    mainDeck: string[],
    commanders: string[],
    companion: string | null | undefined,
    origin: DeckSubmissionOrigin,
    intent: DraftDeckExactIntent,
  ): Promise<void> {
    const session = this.session;
    if (!session) throw new Error("Not connected to draft host");
    if (!this.deckSubmissionOrder.has(submissionId)) {
      this.deckSubmissionOrder.set(submissionId, this.deckSubmissionOrder.size);
    }
    const route = this.recoveryRoute;
    let waiter = this.deckSubmissionWaiters.get(submissionId);
    if (!waiter) {
      let resolve!: () => void;
      let reject!: (error: Error) => void;
      const acknowledgement = new Promise<void>((resolvePromise, rejectPromise) => {
        resolve = resolvePromise;
        reject = rejectPromise;
      });
      waiter = {
        exact: hasExactDraftDeckIntent(intent),
        acknowledgement, resolve, reject, activeAttempts: 0,
        mainDeck, commanders, companion, callerAttempts: 0, acknowledged: false,
        sessions: new Set(), routes: new Set(),
      };
      this.deckSubmissionWaiters.set(submissionId, waiter);
    }
    waiter.activeAttempts += 1;
    if (origin === "caller") waiter.callerAttempts += 1;
    waiter.sessions.add(session);
    if (route) waiter.routes.add(route);
    try {
      // Observe the receipt even if the session closes while encoding the send.
      await Promise.all([
        session.send({
          type: "draft_submit_deck",
          submissionId,
          mainDeck,
          commanders,
          ...(companion !== undefined ? { companion } : {}),
          ...(intent.copySelection !== undefined ? { copySelection: intent.copySelection } : {}),
          ...(intent.printings !== undefined ? { printings: ownerArtRows(intent.printings) } : {}),
        }),
        waiter.acknowledgement,
      ]);
    } catch (error) {
      // Once the host has acknowledged this submission, a failed send does not undo it. The decision is
      // made here, at settle time, rather than inside a callback on the send promise: this `catch` and the
      // `finally` below run as one synchronous block, which is what orders them against the ack arm.
      if (!waiter.acknowledged) throw error;
    } finally {
      if (origin === "caller") waiter.callerAttempts -= 1;
      // A failed replay must not remove the receipt route used by other attempts.
      waiter.activeAttempts -= 1;
      waiter.sessions.delete(session);
      if (route) waiter.routes.delete(route);
      if (waiter.activeAttempts === 0 && this.deckSubmissionWaiters.get(submissionId) === waiter) {
        this.deckSubmissionWaiters.delete(submissionId);
      }
    }
  }

  private failDeckSubmissionWaiters(
    reason: Error,
    session?: DraftPeerSession,
    route?: GuestRecoveryRoute,
  ): void {
    for (const waiter of this.deckSubmissionWaiters.values()) {
      if (!session || waiter.sessions.has(session) || (route !== undefined && waiter.routes.has(route))) {
        waiter.reject(reason);
      }
    }
    if (!session) this.deckSubmissionWaiters.clear();
  }

  private failLandSuggestionWaiters(reason: string, session?: DraftPeerSession): void {
    for (const [requestId, waiter] of this.landSuggestionWaiters) {
      if (session && waiter.session !== session) continue;
      this.landSuggestionWaiters.delete(requestId);
      waiter.reject(new Error(reason));
    }
  }

  /** A reconnect makes the participant-owned command eligible for replay. */
  private async replayDeckSubmission(): Promise<void> {
    const session = this.session;
    const identity = this.deckSubmissionIdentity();
    if (!identity) return;
    const pending = await loadDraftDeckSubmission(this.hostPeerId, identity);
    if (!pending || !session || this.session !== session) return;
    // Do not await here: the reconnect handshake must finish before normal
    // state consumers run, while its durable submission can wait for its ack.
    void this.sendDeckSubmission(pending.submissionId, pending.mainDeck, pending.commanders, pending.companion, "replay", pending)
      .catch((error: unknown) => this.emit({
        type: "error",
        message: error instanceof Error ? error.message : String(error),
      }));
  }

  private deckSubmissionIdentity(): { roomCode: string; draftToken: string } | null {
    const roomCode = parseRoomCode(this.connection.roomCode);
    if (!this.draftCode || !this.draftToken || !roomCode) return null;
    return { roomCode, draftToken: this.draftToken };
  }

  async updateWorkspace(state: DraftWorkspaceState): Promise<void> {
    const validated = validateWorkspaceState(state);
    if ("error" in validated) throw new Error(validated.error);
    if (!this.session) throw new Error("Not connected to draft host");
    await this.session.send({ type: "draft_workspace_update", workspaceState: validated });
  }

  sendMatchSettlement(settlement: DraftMatchSettlement): void {
    if (!this.session) return;
    void this.session.send({ type: "draft_match_settlement", settlement });
  }

  sendBetweenGames(
    matchId: string,
    gameNumber: number,
    score: { p0_wins: number; p1_wins: number; draws: number },
    loserSeat: number | null,
  ): void {
    if (!this.session) return;
    void this.session.send({ type: "draft_bo3_between_games", matchId, gameNumber, score, loserSeat });
  }

  sendAuthorizedIntergameCommand(command: DraftIntergameCommand): void {
    if (!this.session) return;
    void this.session.send({ type: "draft_bo3_intergame_command", command });
  }

  sendIntergameReceipt(acknowledgement: DraftIntergameCommandAck, receiptId: string): void {
    if (!this.session) return;
    void this.session.send({ type: "draft_bo3_intergame_receipt", acknowledgement, receiptId });
  }

  // ── Message handling ───────────────────────────────────────────────

  /** Returns true when the raw draft27 view was rejected before any carrier effects. */
  private rejectIncompatibleView(rawView: unknown, session: DraftPeerSession): boolean {
    const admission = classifyDraft27Compatibility(rawView);
    if (admission.ok) return false;
    this.rejectIncompatibleDelivery(session, new Draft27IncompatibilityError(admission.error));
    return true;
  }

  /**
   * Compatibility refusal is route-local: it invalidates this session and its
   * continuations before any rejected promise can resume a reconnect catch.
   */
  private rejectIncompatibleDelivery(session: DraftPeerSession, reason: Draft27IncompatibilityError): void {
    const route = this.recoveryRoute;
    if (
      !route
      || !this.isCurrentRoute(route)
      || this.session !== session
      || route.session !== session
    ) return;

    // Make the route non-current before settling anything that can resume an
    // asynchronous continuation. A late frame from this session then cannot
    // close or mutate a newer recovery route.
    route.state = "cancelled";
    this.recoveryRoute = null;
    route.session = null;
    this.session = null;
    this.reconnecting = false;

    if (route.retryWait) this.settleRetryWait(route, route.retryWait, { kind: "reject", reason });
    this.rejectHandshake(session, reason, "callerRetires");
    this.failDeckSubmissionWaiters(reason, session, route);
    if (this.leaveAcknowledgement?.session === session) {
      const leave = this.leaveAcknowledgement;
      this.leaveAcknowledgement = null;
      leave.reject(reason);
    }
    this.retireSession(session);

    // The typed recovery event is deliberately first; the ordinary error is
    // the established bridge that settles an existing store pending pick.
    this.emit({ type: "reconnectFailed", failure: { kind: "incompatible", message: reason.message, code: reason.code } });
    this.emit({ type: "error", message: reason.message });
  }

  private publishView(view: DraftPlayerView, record: AcceptedDraftDeckOwner | undefined, confirmDeckOwner?: DeckOwnerConfirmation): void {
    const acceptedDeckOwner = this.draftToken && record?.seat === this.seatIndex ? record : undefined;
    if (acceptedDeckOwner) this.acceptedDeckOwnerSeat = acceptedDeckOwner.seat;
    this.emit({ type: "viewUpdated", view, ...(acceptedDeckOwner ? { acceptedDeckOwner, ...(confirmDeckOwner ? { confirmDeckOwner } : {}) } : {}) });
  }

  /** Gives the typed refusal for a FIFO carrier: its view's, or the one the decoder left in its place. */
  private refuseFifoCarriedView(carried: DraftFifoCarriedView, session: DraftPeerSession): void {
    if (carried.refusal === undefined) {
      this.rejectIncompatibleView(carried.view, session);
      return;
    }
    this.rejectIncompatibleDelivery(session, new Draft27IncompatibilityError(carried.refusal));
  }

  /**
   * This guest does not admit FIFO. A FIFO view reaches the typed refusal; a
   * result without a view changes nothing, because this guest never sends a
   * selection, so no pending command owns it.
   */
  private refuseFifoHostMessage(msg: DraftFifoMessage, session: DraftPeerSession): void {
    switch (msg.type) {
      case "draft_fifo_snapshot":
        this.refuseFifoCarriedView(msg, session);
        return;
      case "draft_fifo_selection_result":
        switch (msg.outcome.type) {
          case "Accepted":
            this.refuseFifoCarriedView(msg.outcome.data, session);
            return;
          case "Rejected":
          case "ResultUnsaved":
            return;
          default:
            return assertNever(msg.outcome);
        }
      case "draft_fifo_select":
        return;
      default:
        assertNever(msg);
    }
  }

  private async handleHostMessage(msg: DraftReceivedMessage, session: DraftPeerSession): Promise<void> {
    // Classified before any effect, the version check included.
    if (isDraftFifoMessage(msg)) {
      this.refuseFifoHostMessage(msg, session);
      return;
    }
    // Protocol version check on first-contact messages
    if (msg.type === "draft_welcome" || msg.type === "draft_reconnect_ack") {
      if (msg.draftProtocolVersion !== DRAFT_PROTOCOL_VERSION) {
        const reason = `Draft protocol mismatch: host v${msg.draftProtocolVersion}, client v${DRAFT_PROTOCOL_VERSION}. Refresh both windows.`;
        console.error("[P2PDraftGuest]", reason);
        this.terminated = true;
        this.rejectHandshake(session, new Error(reason), "retire");
        this.emit({
          type: "reconnectFailed",
          failure: { kind: "incompatible", message: reason },
        });
        return;
      }
    }

    switch (msg.type) {
      case "draft_welcome": {
        // Classified first, so a refused view reaches its typed refusal whatever it answers.
        if (this.rejectIncompatibleView(msg.view, session)) break;
        if (!this.answersFirstContact(session, "welcome")) break;
        this.seatIndex = msg.seatIndex;
        this.draftToken = msg.draftToken;
        this.draftCode = msg.draftCode;
        this.currentView = msg.view;

        try {
          // The pointer to the committed record goes to the lifecycle owner
          // inside the admission, so a refused publication fails it exactly
          // like a refused private write.
          const pointer = await this.persistRecoveryIdentity({
            draftToken: msg.draftToken,
            seatIndex: msg.seatIndex,
            draftCode: msg.draftCode,
          }, "welcome", session);
          if (pointer === null || this.session !== session) return;
          if (!(await this.handOverRecoveryPointer(pointer, session))) return;
        } catch (err) {
          this.rejectHandshake(session, asError(err), "retire");
          this.emit({ type: "error", message: "Could not save draft recovery details" });
          break;
        }

        // Persistence can outlive a disconnected or retired handshake.
        if (this.session !== session) return;
        this.resolveHandshake(session);
        this.emit({ type: "workspaceRestored", workspaceState: msg.workspaceState });
        this.emit({ type: "joined", seatIndex: msg.seatIndex, draftCode: msg.draftCode });
        this.publishView(msg.view, msg.acceptedDeckOwner);
        void this.replayDeckSubmission();
        break;
      }

      case "draft_reconnect_ack": {
        if (this.rejectIncompatibleView(msg.view, session)) break;
        if (!this.answersFirstContact(session, "reconnect")) break;
        this.seatIndex = msg.seatIndex;
        this.draftCode = msg.draftCode;
        this.currentView = msg.view;

        if (this.draftToken) {
          try {
            const pointer = await this.persistRecoveryIdentity({
              draftToken: this.draftToken,
              seatIndex: msg.seatIndex,
              draftCode: msg.draftCode,
            }, "reconnect", session);
            if (pointer === null || this.session !== session) return;
            if (!(await this.handOverRecoveryPointer(pointer, session))) return;
          } catch (err) {
            this.rejectHandshake(session, asError(err), "retire");
            this.emit({ type: "error", message: "Could not save draft recovery details" });
            break;
          }
        }

        if (this.session !== session) return;
        this.resolveHandshake(session);
        this.emit({ type: "workspaceRestored", workspaceState: msg.workspaceState });
        this.emit({ type: "reconnected", seatIndex: msg.seatIndex });
        this.publishView(msg.view, msg.acceptedDeckOwner);
        void this.replayDeckSubmission();
        break;
      }

      case "draft_reconnect_rejected": {
        const failure = reconnectFailureForRejection(msg.kind, msg.reason);
        if (failure.kind !== "retryable") this.terminated = true;
        const revocation = failure.kind === "invalid" ? this.revokeRecovery() : undefined;
        this.rejectHandshake(session, new DraftReconnectRejected(failure), "retire");
        if (revocation) await revocation;
        this.emit({ type: "reconnectFailed", failure });
        break;
      }

      case "draft_leave_ack": {
        this.resolveLeaveAcknowledgement(session, msg.draftToken);
        break;
      }

      case "draft_state_update": {
        if (this.rejectIncompatibleView(msg.view, session)) break;
        this.currentView = msg.view;
        this.publishView(msg.view, msg.acceptedDeckOwner);
        break;
      }

      case "draft_pick_ack": {
        if (this.rejectIncompatibleView(msg.view, session)) break;
        this.currentView = msg.view;
        this.emit({ type: "pickAcknowledged", view: msg.view });
        break;
      }

      case "draft_deck_submit_ack": {
        if (this.rejectIncompatibleView(msg.view, session)) break;
        const ackWaiter = this.deckSubmissionWaiters.get(msg.submissionId);
        const identity = this.deckSubmissionIdentity();
        const pending = !ackWaiter && identity
          ? await loadDraftDeckSubmission(this.hostPeerId, identity)
          : null;
        const exact = ackWaiter?.exact
          ?? (pending?.submissionId === msg.submissionId && hasExactDraftDeckIntent(pending));
        if (exact && (!msg.acceptedDeckOwner || this.session !== session)) break;
        let installed = false;
        const projection = msg.acceptedDeckOwner;
        if (projection) {
          if (this.session !== session || projection.seat !== this.seatIndex) break;
          const sameSubmission = projection.submissionId === msg.submissionId;
          // Older peers only prove a revision when the projection names this command.
          const acceptedRevision = msg.acceptedRevision ?? (sameSubmission ? projection.revision : undefined);
          let confirmation: DeckOwnerConfirmation | undefined;
          if (exact) {
            if (acceptedRevision === undefined) break;
            const submissionOrder = this.deckSubmissionOrder.get(msg.submissionId);
            const matchesReceipt = (record: AcceptedDraftDeckOwner) => {
              if (record.seat !== projection.seat
                || record.copySelection === undefined || record.sideboardCopyIds === undefined) return false;
              if (record.submissionId === msg.submissionId) {
                return record.revision === acceptedRevision;
              }
              const recordOrder = record.submissionId === undefined
                ? undefined : this.deckSubmissionOrder.get(record.submissionId);
              return submissionOrder !== undefined && recordOrder !== undefined && recordOrder > submissionOrder
                && record.revision > acceptedRevision;
            };
            if (sameSubmission ? projection.revision !== acceptedRevision : !matchesReceipt(projection)) break;
            confirmation = {
              matches: matchesReceipt,
              confirm: () => { installed = true; },
            };
          }
          this.currentView = msg.view;
          this.publishView(msg.view, projection, confirmation);
        }
        if (exact && (!installed || this.session !== session)) break;
        const outboxOwner = this.recoveryOwner();
        if (outboxOwner && (ackWaiter || pending?.submissionId === msg.submissionId)) {
          await clearDraftDeckSubmission(outboxOwner, msg.submissionId);
        }
        ackWaiter?.resolve();
        if (ackWaiter && !ackWaiter.acknowledged) {
          ackWaiter.acknowledged = true;
          // A recovered receipt can settle after transport loss. View and owner publication still
          // belong to the installed session.
          if (ackWaiter.callerAttempts === 0) {
            this.emit({
              type: "recoveredDeckSubmissionAccepted",
              mainDeck: ackWaiter.mainDeck,
              commanders: ackWaiter.commanders,
              companion: ackWaiter.companion,
              view: msg.view,
            });
          }
        }
        // The durable receipt settles its caller even if the session closed,
        // but its old view must not be published into a reconnect attempt.
        if (this.session !== session) return;
        this.emit({ type: "deckSubmissionAcknowledged", submissionId: msg.submissionId, view: msg.view });
        if (this.acceptedDeckOwnerSeat !== this.seatIndex || this.acceptedDeckOwnerSeat === null) {
          this.currentView = msg.view;
          this.emit({ type: "viewUpdated", view: msg.view });
        }
        break;
      }

      case "draft_suggest_lands_result": {
        const waiter = this.landSuggestionWaiters.get(msg.requestId);
        if (!waiter || waiter.session !== session) break;
        this.landSuggestionWaiters.delete(msg.requestId);
        waiter.resolve(msg.lands);
        break;
      }

      case "draft_suggest_lands_rejected": {
        const waiter = this.landSuggestionWaiters.get(msg.requestId);
        if (!waiter || waiter.session !== session) break;
        this.landSuggestionWaiters.delete(msg.requestId);
        waiter.reject(new Error(msg.reason));
        break;
      }

      case "draft_error": {
        if (msg.submissionId) {
          const waiter = this.deckSubmissionWaiters.get(msg.submissionId);
          if (waiter) {
            if (msg.submissionDisposition !== "Retryable") {
              const outboxOwner = this.recoveryOwner();
              if (outboxOwner) await clearDraftDeckSubmission(outboxOwner, msg.submissionId);
            }
            waiter.reject(new Error(msg.reason));
          }
        }
        this.emit({ type: "error", message: msg.reason });
        break;
      }

      case "draft_kicked": {
        this.terminated = true;
        this.resolveLeaveAcknowledgement(session);
        await this.revokeRecovery();
        this.failDeckSubmissionWaiters(new Error(msg.reason));
        this.failLandSuggestionWaiters(msg.reason, session);
        this.emit({ type: "kicked", reason: msg.reason });
        break;
      }

      case "draft_pairing": {
        this.emit({
          type: "pairing",
          round: msg.round,
          table: msg.table,
          opponentName: msg.opponentName,
          matchHostPeerId: msg.matchHostPeerId,
          matchId: msg.matchId,
        });
        break;
      }

      case "draft_match_result": {
        this.emit({
          type: "matchResult",
          matchId: msg.matchId,
          winnerSeat: msg.winnerSeat,
        });
        break;
      }

      case "draft_match_settlement_ack": {
        this.emit({
          type: "matchSettlementAcknowledged",
          matchId: msg.matchId,
          receiptId: msg.receiptId,
          revision: msg.revision,
        });
        break;
      }

      case "draft_paused": {
        this.emit({ type: "draftPaused", reason: msg.reason });
        break;
      }

      case "draft_resumed": {
        this.emit({ type: "draftResumed" });
        break;
      }

      case "draft_lobby_update": {
        this.emit({
          type: "lobbyUpdate",
          seats: msg.seats,
          joined: msg.joined,
          total: msg.total,
        });
        break;
      }

      case "draft_timer_sync": {
        this.emit({ type: "timerSync", remainingMs: msg.remainingMs });
        break;
      }

      case "draft_match_start": {
        const launch = msg.launch;
        if (launch.type !== "Bot" && launch.roomAdmission
          && (this.session !== session || this.seatIndex === null || launch.binding.podId !== this.draftCode
            || !isDraftRoomLaunchForSeat(launch, this.seatIndex))) {
          console.warn("[P2PDraftGuest] Reserved launch refused for the current pod or seat");
          break;
        }
        this.emit({
          type: "matchStart",
          launch: msg.launch,
        });
        break;
      }

      case "draft_commander_launch": {
        this.emit({ type: "commanderLaunch", launch: msg.launch });
        break;
      }

      case "draft_host_left": {
        this.terminated = true;
        this.resolveLeaveAcknowledgement(session);
        const revocation = this.revokeRecovery();
        this.failDeckSubmissionWaiters(new Error(msg.reason));
        this.failLandSuggestionWaiters(msg.reason, session);
        this.emit({ type: "hostLeft", reason: msg.reason });
        await revocation;
        break;
      }

      case "draft_bo3_sideboard_prompt": {
        this.emit({
          type: "bo3SideboardPrompt",
          matchId: msg.matchId,
          gameNumber: msg.gameNumber,
          score: msg.score,
          loserSeat: msg.loserSeat,
          timerMs: msg.timerMs,
        });
        break;
      }

      case "draft_bo3_intergame_authorized": {
        this.emit({
          type: "bo3AuthorizedCommand",
          command: msg.command,
          acknowledgement: msg.acknowledgement,
        });
        break;
      }

      case "draft_bo3_play_draw_prompt": {
        this.emit({
          type: "bo3ChoosePlayDraw",
          matchId: msg.matchId,
          gameNumber: msg.gameNumber,
          score: msg.score,
          timerMs: msg.timerMs,
        });
        break;
      }

      case "draft_bo3_game_start": {
        this.emit({
          type: "bo3GameStart",
          matchId: msg.matchId,
          gameNumber: msg.gameNumber,
          firstPlayerSeat: msg.firstPlayerSeat,
        });
        break;
      }

      case "draft_bo3_score_update": {
        this.emit({
          type: "bo3ScoreUpdate",
          matchId: msg.matchId,
          scoreA: msg.scoreA,
          scoreB: msg.scoreB,
        });
        break;
      }

      default:
        break;
    }
  }

  // ── Disconnect / Reconnect ─────────────────────────────────────────

  private handleHostDisconnect(route: GuestRecoveryRoute): void {
    if (
      !this.isCurrentRoute(route)
      || this.terminated
      || this.reconnecting
      || this.leaveAcknowledgement
      || !this.draftToken
    ) return;
    this.reconnecting = true;
    void this.attemptReconnect(route, 0);
  }

  private async attemptReconnect(route: GuestRecoveryRoute, attemptIndex: number): Promise<void> {
    if (!this.isCurrentRoute(route) || this.terminated || !this.draftToken) return;

    this.emit({ type: "reconnecting", attempt: attemptIndex + 1 });
    try {
      await this.waitForRetry(route, attemptIndex);
      if (!this.isCurrentRoute(route) || this.terminated || !this.draftToken) return;
      const conn = await this.openReconnectConnection(undefined, route);
      if (!this.isCurrentRoute(route) || this.terminated || !this.draftToken) {
        try { conn.close(); } catch { /* best-effort */ }
        return;
      }
      await this.handshakeOn(conn, undefined, true, route);
      if (!this.isCurrentRoute(route)) return;
      this.reconnecting = false;
    } catch (err) {
      // Incompatibility and route replacement invalidate before rejecting the
      // handshake/wait, so neither can recursively schedule another dial.
      if (!this.isCurrentRoute(route) || this.terminated || !this.draftToken) return;
      console.warn(`[P2PDraftGuest] reconnect attempt ${attemptIndex + 1} failed:`, err);
      void this.attemptReconnect(route, attemptIndex + 1);
    }
  }

  // ── Cleanup ────────────────────────────────────────────────────────

  dispose(): void {
    this.terminated = true;
    if (this.recoveryRoute) this.cancelRecoveryRoute(this.recoveryRoute, abortError());
    this.failDeckSubmissionWaiters(new Error("Draft connection disposed"));
    this.failLandSuggestionWaiters("Draft connection disposed");
    if (this.handshake) this.rejectHandshake(this.handshake.session, abortError(), "retire");
    if (this.session) {
      this.retireSession(this.session);
      this.session = null;
    }
    this.currentView = null;
    this.listeners = [];
  }

  leave(): Promise<void> {
    if (this.pendingLeave) return this.pendingLeave;
    const leave = this.leaveInner();
    this.pendingLeave = leave;
    void leave.finally(() => {
      if (this.pendingLeave === leave) this.pendingLeave = null;
    }).catch(() => undefined);
    return leave;
  }

  private async leaveInner(): Promise<void> {
    const session = this.session;
    const draftToken = this.draftToken;
    if (!session || !draftToken) throw new Error("Draft leave requires an active session");

    const acknowledgement = new Promise<void>((resolve, reject) => {
      this.leaveAcknowledgement = { session, draftToken, resolve, reject };
    });
    const timeout = setTimeout(() => {
      if (this.leaveAcknowledgement?.session === session) {
        this.leaveAcknowledgement.reject(new Error("Draft host did not acknowledge leave"));
        this.leaveAcknowledgement = null;
      }
    }, LEAVE_ACK_TIMEOUT_MS);

    try {
      // Disconnect can reject the acknowledgement before encoding completes.
      await Promise.all([
        session.send({
          type: "draft_leave",
          draftProtocolVersion: DRAFT_PROTOCOL_VERSION,
          draftToken,
        }),
        acknowledgement,
      ]);
    } finally {
      clearTimeout(timeout);
      if (this.leaveAcknowledgement?.session === session) this.leaveAcknowledgement = null;
    }

    this.terminated = true;
    await this.revokeRecovery();
    this.dispose();
  }

  private resolveLeaveAcknowledgement(session: DraftPeerSession, draftToken?: string): void {
    const pending = this.leaveAcknowledgement;
    if (
      pending
      && pending.session === session
      && (!draftToken || pending.draftToken === draftToken)
    ) {
      this.leaveAcknowledgement = null;
      pending.resolve();
    }
  }

  // ── Accessors ──────────────────────────────────────────────────────

  get view(): DraftPlayerView | null {
    return this.currentView;
  }

  get seat(): number | null {
    return this.seatIndex;
  }

  get token(): string | null {
    return this.draftToken;
  }

  /** Whether no session can carry a leave to the host right now. */
  get hasNoLeaveSession(): boolean {
    return !this.session || !this.draftToken;
  }

  /** Whether the host has durably revoked this guest's reconnect capability. */
  get isRecoveryRevoked(): boolean {
    return this.recoveryRevoked;
  }

  private async revokeRecovery(): Promise<void> {
    const owner = this.recoveryOwner();
    let capability = this.capability;
    if (!capability && owner) {
      // Only a revocation that arrives before any admission was persisted holds
      // no capability; its token then names the record it owns, if any.
      try {
        const stored = await loadDraftGuestCapability(owner);
        const expected = this.connection.kind === "reconnect" ? this.connection.capabilityId : undefined;
        capability = stored && (expected === undefined || expected === stored.capabilityId) ? stored : null;
      } catch {
        capability = null;
      }
    }
    await Promise.allSettled([
      capability ? clearDraftGuestRecovery(capability) : Promise.resolve(),
      owner ? clearDraftDeckSubmission(owner) : Promise.resolve(),
    ]);
    this.recoveryRevoked = true;
  }

  /** The owner of this guest's durable records, once it holds a token for a parseable room. */
  private recoveryOwner(): DraftGuestCapabilityOwner | null {
    if (!this.draftToken || !parseRoomCode(this.connection.roomCode)) return null;
    return {
      hostPeerId: this.hostPeerId,
      draftToken: this.draftToken,
      roomCode: this.connection.roomCode,
      displayName: this.connection.displayName,
    };
  }

  private async admissionCapabilityId(
    owner: DraftGuestCapabilityOwner,
    admission: RecoveryAdmission,
  ): Promise<string> {
    switch (admission) {
      case "welcome":
        return crypto.randomUUID();
      case "reconnect": {
        const held = this.capability;
        if (held?.draftToken === owner.draftToken && held.capabilityId !== null) return held.capabilityId;
        // A record written before records carried a name gains one here, once.
        return (await loadDraftGuestCapability(owner))?.capabilityId ?? crypto.randomUUID();
      }
    }
  }

  /**
   * Commits the private record and returns the pointer the owner publishes; writes no pointer.
   * Returns null, writing nothing, when the admitting session was retired or this guest was
   * terminated while it looked up its capability's name.
   */
  private async persistRecoveryIdentity(
    data: { draftToken: string; seatIndex: number; draftCode: string },
    admission: RecoveryAdmission,
    session: DraftPeerSession,
  ): Promise<DraftGuestRecoveryPointer | null> {
    const owner: DraftGuestCapabilityOwner = {
      hostPeerId: this.hostPeerId,
      draftToken: data.draftToken,
      roomCode: this.connection.roomCode,
      displayName: this.connection.displayName,
    };
    const capabilityId = await this.admissionCapabilityId(owner, admission);
    if (this.session !== session || this.terminated) return null;
    await saveDraftGuestSession(this.hostPeerId, {
      ...data,
      roomCode: owner.roomCode,
      displayName: owner.displayName,
      capabilityId,
    });
    this.capability = { ...owner, capabilityId };
    return {
      roomCode: owner.roomCode,
      displayName: owner.displayName,
      hostPeerId: owner.hostPeerId,
      capabilityId,
    };
  }

  /**
   * Hands the committed pointer to the lifecycle owner inside one
   * recovery-pointer transaction this guest holds, so the owner's publication
   * is ordered against every other tab's pointer step. A session retired while
   * the transaction waited hands over nothing and returns false. A transaction
   * that cannot run, or whose result cannot be recorded, throws, as a refused
   * write does.
   */
  private async handOverRecoveryPointer(pointer: DraftGuestRecoveryPointer, session: DraftPeerSession): Promise<boolean> {
    const handedOver = await withActiveDraftPointer((recovery) => {
      if (this.session !== session) return false;
      this.emit({ type: "recoveryCommitted", pointer, recovery });
      return true;
    });
    if (handedOver.status === "skipped") throw new ActiveDraftPointerUnavailableError(handedOver.reason);
    if (handedOver.status === "reverted") throw new ActiveDraftPointerUnavailableError("result-unrecorded");
    return handedOver.value;
  }

  private cancelRecoveryRoute(route: GuestRecoveryRoute, reason: Error): void {
    if (route.state === "cancelled") return;
    route.state = "cancelled";
    if (this.recoveryRoute === route) this.recoveryRoute = null;
    this.reconnecting = false;
    const session = route.session;
    route.session = null;
    if (this.session === session) this.session = null;
    if (route.retryWait) this.settleRetryWait(route, route.retryWait, { kind: "reject", reason });
    if (this.handshake?.route === route) {
      this.rejectHandshake(this.handshake.session, reason, "retire");
    } else if (session) {
      session.close("Draft recovery route cancelled");
    }
  }

  private settleRetryWait(
    route: GuestRecoveryRoute,
    wait: OwnedRetryWait,
    outcome: { kind: "resolve" } | { kind: "reject"; reason: Error },
  ): void {
    if (wait.settled) return;
    wait.settled = true;
    clearTimeout(wait.timer);
    wait.cleanup();
    if (route.retryWait === wait) route.retryWait = null;
    if (outcome.kind === "resolve") wait.resolve();
    else wait.reject(outcome.reason);
  }

  private waitForRetry(
    route: GuestRecoveryRoute,
    attemptIndex: number,
    signal?: AbortSignal,
  ): Promise<void> {
    if (!this.isCurrentRoute(route)) return Promise.reject(abortError());
    if (signal?.aborted) return Promise.reject(abortError());
    const delay = attemptIndex < RECONNECT_BACKOFF_MS.length
      ? RECONNECT_BACKOFF_MS[attemptIndex]
      : RECONNECT_STEADY_STATE_MS;
    return new Promise((resolve, reject) => {
      const onTimer = () => this.settleRetryWait(route, wait, { kind: "resolve" });
      const onAbort = () => {
        this.settleRetryWait(route, wait, { kind: "reject", reason: abortError() });
      };
      signal?.addEventListener("abort", onAbort, { once: true });
      const wait: OwnedRetryWait = {
        timer: setTimeout(onTimer, delay),
        resolve,
        reject,
        cleanup: () => signal?.removeEventListener("abort", onAbort),
        settled: false,
      };
      route.retryWait = wait;
      if (!this.isCurrentRoute(route)) {
        this.settleRetryWait(route, wait, { kind: "reject", reason: abortError() });
      }
    });
  }

  private openReconnectConnection(
    signal?: AbortSignal,
    route: GuestRecoveryRoute = this.recoveryRoute ?? this.beginRecoveryRoute(),
  ): Promise<TransportConnection> {
    if (signal?.aborted) return Promise.reject(abortError());
    if (!this.isCurrentRoute(route)) return Promise.reject(abortError());
    // Ordered delivery is not the default: without `reliable: true` PeerJS
    // builds this channel with `ordered: false`, which a TURN relay will
    // actually exercise.
    const conn = dialPeer(this.guestPeer, this.hostPeerId, RECONNECT_DIAL_TIMEOUT_MS, signal);
    return new Promise((resolve, reject) => {
      const timeout = setTimeout(
        () => finish(() => reject(new Error("connect timed out"))),
        RECONNECT_DIAL_TIMEOUT_MS,
      );
      const onAbort = () => finish(() => reject(abortError()));
      const onOpen = () => finish(() => {
        if (!this.isCurrentRoute(route)) {
          try { conn.close(); } catch { /* best-effort */ }
          reject(abortError());
          return;
        }
        resolve(conn);
      });
      const onError = (err: Error) => finish(() => reject(err));
      const finish = (complete: () => void) => {
        clearTimeout(timeout);
        signal?.removeEventListener("abort", onAbort);
        complete();
      };
      signal?.addEventListener("abort", onAbort, { once: true });
      conn.on("open", onOpen);
      conn.on("error", onError);
    });
  }
}

function asError(value: unknown): Error {
  return value instanceof Error ? value : new Error(String(value));
}

function abortError(): Error {
  return new DOMException("Draft reconnect aborted", "AbortError");
}
