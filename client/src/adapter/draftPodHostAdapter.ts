/**
 * Draft Pod Host Adapter.
 *
 * Lifecycle wrapper that creates a PeerJS peer, optionally registers with
 * the lobby broker, instantiates a `P2PDraftHost`, and exposes a clean
 * event-driven interface for the Zustand `multiplayerDraftStore`.
 *
 * Mirrors the pattern of `P2PHostAdapter` (game host), but the underlying
 * coordinator speaks the `DraftP2PMessage` protocol and manages an 8-seat
 * draft pod instead of a 2-4 player game.
 */

import { DraftAdapter, draftViewPresentation, withDraftEngineOperation } from "./draft-adapter";
import type { AcceptedDraftDeckOwner, DraftDeckExactIntent } from "../network/draftProtocol";
import type { DraftEngineSessionOwner, DraftKind, DraftPlayerView, MultiplayerDraftSettings, PairingView, PodPolicy, PoolInput, SeatPublicView, SharedStackPileDecision, TournamentFormat } from "./draft-adapter";
import { Draft27IncompatibilityError, draftEngineRefusal, requireDraft27HostValue } from "./draft-compatibility";
import type { DraftLobbyMetadata, MatchScore } from "./types";
import { P2PDraftHost, type DraftHostEvent, type DraftHostTerminalOutcome } from "./p2p-draft-host";
import { hostRoom, type HostResult } from "../network/connection";
import type { CommanderSeatDecks, DraftCommanderLaunch, DraftDeckPayload, DraftMatchDeckPayload, DraftMatchLaunch, DraftMatchSettlement, DraftPauseReason } from "../network/draftProtocol";
import type { BrokerClient, RegisterHostRequest } from "../services/brokerClient";
import {
  DraftHostLocatorUnavailable,
  loadDraftHostSession,
  prepareDraftHostSessionTransfer,
  publishDraftHostLocator,
  releaseDraftHostSession,
  reserveDraftHostSession,
  restoreDraftHostLocator,
  settleDraftHostLocator,
  type DraftHostLocatorPublication,
  type DraftHostSessionLoadResult,
  type DraftHostSessionRollback,
  type DraftHostSessionTransfer,
  type PersistedDraftHostSession,
} from "../services/draftPersistence";
import type { DraftIntergameCommand, DraftIntergameCommandAck } from "../services/intergameCommandLedger";
import type { DraftWorkspaceState } from "../components/draft/workspace/types";
import { assertNever } from "../utils/assertNever";

// ── Types ──────────────────────────────────────────────────────────────

export type DraftPodHostStatus =
  | "idle"
  | "connecting"
  | "lobby"
  | "drafting"
  | "review"
  | "deckbuilding"
  | "pairing"
  | "matchInProgress"
  | "roundComplete"
  | "complete"
  | "error";

export type DraftPodHostEvent =
  | { type: "statusChanged"; status: DraftPodHostStatus }
  | { type: "roomCreated"; roomCode: string }
  | { type: "workspaceRestored"; workspaceState: DraftWorkspaceState | null }
  | { type: "viewUpdated"; view: DraftPlayerView; acceptedDeckOwner?: AcceptedDraftDeckOwner }
  | { type: "deckOwnerAccepted"; view: DraftPlayerView; acceptedDeckOwner: AcceptedDraftDeckOwner }
  | { type: "lobbyUpdate"; seats: SeatPublicView[]; joined: number; total: number }
  | { type: "lobbyFull" }
  | { type: "draftStarted"; view: DraftPlayerView }
  /** `cardInstanceIds` = the cards this seat drafted in this step, on both the normal and the draft-effect path. */
  | { type: "pickReceived"; seatIndex: number; cardInstanceIds: string[] }
  | { type: "roundComplete" }
  | { type: "draftComplete" }
  | { type: "deckSubmitted"; seatIndex: number }
  | { type: "allDecksSubmitted" }
  | { type: "draftPaused"; reason: DraftPauseReason }
  | { type: "draftResumed" }
  | { type: "seatJoined"; seatIndex: number; displayName: string }
  | { type: "seatReconnected"; seatIndex: number }
  | { type: "seatDisconnected"; seatIndex: number }
  | { type: "seatKicked"; seatIndex: number; reason: DraftPauseReason | string }
  | { type: "pairingsGenerated"; round: number; pairings: PairingView[] }
  | { type: "matchStart"; launch: DraftMatchLaunch }
  /**
   * CR 903.13a: the completed Commander pod's launch into ONE shared N-seat
   * game. `handleHostEvent` in the store is typed on THIS union, not on
   * `DraftHostEvent`, so the member has to exist here for the host's own launch
   * to reach the store at all.
   */
  | { type: "commanderLaunch"; launch: DraftCommanderLaunch }
  | { type: "matchResultReceived"; matchId: string; winnerSeat: number | null }
  | { type: "roundAdvanced" }
  | { type: "timerExpired" }
  /** The pick clock's current reading, forwarded so the HOST'S OWN store can
   *  show it. Guests receive the same number over `draft_timer_sync`; the host
   *  holds no guest session, so this is the only path to it. */
  | { type: "timerTick"; remainingMs: number }
  | {
      type: "bo3SideboardPrompt";
      matchId: string;
      gameNumber: number;
      score: MatchScore;
      loserSeat: number | null;
      timerMs: number;
    }
  | {
      type: "bo3ChoosePlayDraw";
      matchId: string;
      gameNumber: number;
      score: MatchScore;
      timerMs: number;
    }
  | { type: "bo3GameStart"; matchId: string; gameNumber: number; firstPlayerSeat: number }
  | { type: "bo3SideboardPromptSent"; matchId: string }
  | { type: "bo3BothSideboardsSubmitted"; matchId: string }
  | { type: "bo3GameStarted"; matchId: string; gameNumber: number }
  | { type: "bo3AuthorizedCommand"; command: DraftIntergameCommand; acknowledgement: DraftIntergameCommandAck }
  | { type: "error"; message: string };

type DraftPodHostEventListener = (event: DraftPodHostEvent) => void;

function hostStatusForView(view: DraftPlayerView): DraftPodHostStatus {
  switch (draftViewPresentation(view).podPhase) {
    case "lobby":
      return "lobby";
    case "drafting":
      return "drafting";
    case "review":
      return "review";
    case "deckbuilding":
      return "deckbuilding";
    case "pairing":
      return "pairing";
    case "matchInProgress":
      return "matchInProgress";
    case "roundComplete":
      return "roundComplete";
    case "complete":
      return "complete";
    case "error":
      return "error";
  }
}

/** A lobby broker client paired with the request to register a draft pod on it. */
export interface DraftPodListing {
  broker: BrokerClient;
  request: Omit<RegisterHostRequest, "hostPeerId" | "draftMetadata"> & { draftMetadata: DraftLobbyMetadata };
}

export interface DraftPodHostConfig {
  poolInput: PoolInput;
  kind: Exclude<DraftKind, "Quick">;
  podSize: number;
  hostDisplayName: string;
  /** Swiss (3 rounds) or Single Elimination bracket. */
  tournamentFormat: TournamentFormat;
  /** Competitive (timed) or Casual (untimed, host-controlled). */
  podPolicy: PodPolicy;
  /** Optional multiplayer draft settings forwarded through host setup and recovery. */
  draftSettings?: MultiplayerDraftSettings;
  /**
   * When set, the adapter owns the broker client from `initialize` on: it
   * registers under the host peer, withdraws the listing and closes the
   * client when the draft starts, when the adapter is disposed, and when
   * initialization fails. A refused registration fails initialization.
   */
  listing?: DraftPodListing;
  /** Persistence ID for host crash recovery. */
  persistenceId?: string;
  /** Resume from a specific room code (re-hosts on the same PeerJS ID). */
  preferredRoomCode?: string;
  /** HTTP origin of the selected phase-server for best-effort P2P backups. */
  backupEndpoint?: string;
  /** Abort signal for cancellation during setup. */
  signal?: AbortSignal;
  /**
   * A lifecycle-owned recovery source that was loaded and captured before this
   * wrapper is entered.  Normal new hosts deliberately omit it.
   */
  recovery?: DraftPodHostRecoveryInput;
}

export interface DraftPodHostRecoveryInput {
  /** The parsed saved host session, which is all the restore reads. */
  session: PersistedDraftHostSession;
  /**
   * The lifecycle-owned attempt fence. It is deliberately optional so normal
   * host construction and legacy wrapper test doubles retain their shape.
   * Recovery checks it at every allocation boundary, before the wrapper can
   * make B discoverable.
   */
  isCurrent?: () => boolean;
}

export interface DraftPodHostPublication {
  readonly roomCode: string;
  readonly status: DraftPodHostStatus;
  readonly view: DraftPlayerView | null;
  readonly workspaceState: DraftWorkspaceState | null;
  readonly acceptedDeckOwner?: AcceptedDraftDeckOwner;
}

export interface DraftPodHostInstallation {
  readonly predecessor?: DraftPodHostAdapter | null;
  isPreparingCurrent(): boolean;
  enter(): Promise<() => void>;
  prepare(publication: DraftPodHostPublication): {
    readonly locator: DraftHostLocatorPublication | null;
    commit(): () => void;
  };
  isPublishedCurrent(locator: DraftHostLocatorPublication | null): boolean;
  /**
   * Marks the point of no return of an installation attempt: called once, in
   * the same synchronous step that decides the attempt will commit. After it,
   * an abort, supersession or dispose of the provisional host no longer tears
   * it down; the installation owner ends what it installs instead.
   */
  beginCommit(): void;
  block(error: unknown): void;
}

function admittedSession(value: DraftHostSessionLoadResult): PersistedDraftHostSession | null {
  switch (value.type) {
    case "absent":
      return null;
    case "admitted":
      return value.session;
    case "readFailure":
      throw value.error;
    case "invalid":
    case "terminal":
      throw new Error("Draft host recovery is unavailable");
    default:
      return assertNever(value);
  }
}

/** The draft engine reads a saved draft's session text as no draft session. */
export class UnreadableSavedDraftError extends Error {
  constructor() {
    super("The draft engine cannot read this saved draft.");
    this.name = "UnreadableSavedDraftError";
  }
}

export type DraftPodHostRecoveryPreflight =
  | { type: "admitted" }
  | { type: "incompatible"; error: Draft27IncompatibilityError }
  | { type: "unreadable"; error: UnreadableSavedDraftError };

/**
 * Allocation-free.  The lifecycle store awaits this before it detaches an
 * installed owner; initialize repeats it as its own boundary.  A started
 * session is decided by the draft engine's own multiplayer admission alone, asked
 * without restoring it.  A session the engine cannot read is refused here as
 * well, before any allocation: its restore could only fail, after the
 * handover.  A check that cannot answer rejects, so it admits nothing.
 */
export async function preflightDraftPodHostRecovery(
  recovery: DraftPodHostRecoveryInput | undefined,
): Promise<DraftPodHostRecoveryPreflight> {
  if (!recovery) return { type: "admitted" };
  const sessionJson = recovery.session.draftSessionJson;
  if (typeof sessionJson !== "string") return { type: "admitted" };
  const verdict = await new DraftAdapter().checkRestorableSession(sessionJson);
  switch (verdict.type) {
    case "Admitted":
      return { type: "admitted" };
    case "Unreadable":
      return { type: "unreadable", error: new UnreadableSavedDraftError() };
    case "Incompatible":
      return { type: "incompatible", error: draftEngineRefusal() };
    default:
      return assertNever(verdict);
  }
}

// ── DraftPodHostAdapter ────────────────────────────────────────────────

export class DraftPodHostAdapter {
  private listeners: DraftPodHostEventListener[] = [];
  private host: P2PDraftHost | null = null;
  private hostResult: HostResult | null = null;
  private hostEventUnsub: (() => void) | null = null;
  /** Closes an in-flight local host before a replacement may be created. */
  private pendingDispose: (() => Promise<void>) | null = null;
  /** Settles only after a canceled initializer has released every local resource. */
  private pendingInitialization: Promise<void> | null = null;
  /** The landed locator publication that recorded a predecessor, settled on landing and again before its record is deleted. */
  private landedLocator: DraftHostLocatorPublication | null = null;
  private _status: DraftPodHostStatus = "idle";
  private _roomCode: string | null = null;
  private disposed = false;
  private terminalStatus:
    | { type: "idle" }
    | { type: "pending"; promise: Promise<void> }
    /** `givenUp` once the host makes no further try. */
    | { type: "failed"; givenUp?: true }
    | { type: "completed" } = { type: "idle" };
  private resourceSettlement: Promise<void> | null = null;
  private listingBroker: BrokerClient | null = null;
  private listingGameCode: string | null = null;

  onEvent(listener: DraftPodHostEventListener): () => void {
    this.listeners.push(listener);
    return () => {
      this.listeners = this.listeners.filter((l) => l !== listener);
    };
  }

  private emit(event: DraftPodHostEvent): void {
    for (const listener of this.listeners) {
      listener(event);
    }
  }

  private setStatus(status: DraftPodHostStatus): void {
    this._status = status;
    this.emit({ type: "statusChanged", status });
  }

  /** Withdraws a held lobby listing, if any. Safe to call more than once. */
  private releaseListing(): void {
    const broker = this.listingBroker;
    const gameCode = this.listingGameCode;
    this.listingBroker = null;
    this.listingGameCode = null;
    if (broker) {
      if (gameCode) {
        void broker.unregister(gameCode).catch(() => {});
      }
      broker.close();
    }
  }

  get status(): DraftPodHostStatus {
    return this._status;
  }

  get roomCode(): string | null {
    return this._roomCode;
  }

  // ── Initialization ─────────────────────────────────────────────────

  /**
   * Create PeerJS peer, optionally register with broker, and start
   * accepting guest connections.
   */
  async initialize(
    config: DraftPodHostConfig,
    installation: DraftPodHostInstallation,
  ): Promise<void> {
    const draftSettings = config.draftSettings === undefined
      ? undefined
      : structuredClone(config.draftSettings);
    this.disposed = false;
    this.terminalStatus = { type: "idle" };
    this.resourceSettlement = null;
    this.setStatus("connecting");
    let recoveryPreflight: DraftPodHostRecoveryPreflight;
    try {
      recoveryPreflight = await preflightDraftPodHostRecovery(config.recovery);
    } catch (error) {
      this.setStatus("error");
      throw error;
    }
    switch (recoveryPreflight.type) {
      case "admitted":
        break;
      case "incompatible":
      case "unreadable":
        this.setStatus("error");
        throw recoveryPreflight.error;
      default:
        assertNever(recoveryPreflight);
    }
    let finishInitialization!: () => void;
    const initializationSettled = new Promise<void>((resolve) => {
      finishInitialization = resolve;
    });
    this.pendingInitialization = initializationSettled;
    let pendingHost: P2PDraftHost | null = null;
    let pendingHostDisposal: Promise<void> | null = null;
    let pendingHostResult: HostResult | null = null;
    let pendingHostResultDestroyed = false;

    const abortIfRequested = () => {
      if (
        config.signal?.aborted
        || this.disposed
        || config.recovery?.isCurrent?.() === false
        || !installation.isPreparingCurrent()
      ) {
        throw new Error("Draft pod host initialization aborted");
      }
    };
    const emitPostCommit = (event: DraftPodHostEvent) => {
      for (const listener of [...this.listeners]) {
        try {
          listener(event);
        } catch (observerError) {
          console.warn("[DraftPodHostAdapter] post-commit listener failed:", observerError);
        }
      }
    };
    const disposePending = async () => {
      this.releaseListing();
      if (this.hostEventUnsub) {
        this.hostEventUnsub();
        this.hostEventUnsub = null;
      }
      if (pendingHost && !pendingHostDisposal) {
        pendingHostDisposal = Promise.resolve(pendingHost.dispose());
      }
      try {
        if (pendingHostResult && !pendingHostResultDestroyed) {
          pendingHostResultDestroyed = true;
          pendingHostResult.destroy();
        }
      } finally {
        if (pendingHostResult) {
          if (this.hostResult === pendingHostResult) this.hostResult = null;
          pendingHostResult = null;
        }
        this._roomCode = null;
        if (pendingHostDisposal) {
          await pendingHostDisposal;
        }
      }
    };
    this.pendingDispose = disposePending;

    let activeAbortSignal: AbortSignal | undefined;
    const onAbort = () => {
      void disposePending().catch((error: unknown) => {
        console.warn("[DraftPodHostAdapter] provisional cleanup failed:", error);
      });
    };
    const bindAbortSignal = (signal: AbortSignal | undefined) => {
      activeAbortSignal?.removeEventListener("abort", onAbort);
      activeAbortSignal = signal;
      activeAbortSignal?.addEventListener("abort", onAbort, { once: true });
      if (activeAbortSignal?.aborted) onAbort();
    };
    bindAbortSignal(config.signal);

    try {
      if (config.listing) {
        this.listingBroker = config.listing.broker;
      }

      // 1. Create PeerJS host peer
      abortIfRequested();
      const hostResult = await hostRoom(config.signal, {
        preferredRoomCode: config.preferredRoomCode,
        bufferGuestFirstFrame: true,
      });
      pendingHostResult = hostResult;
      // `hostRoom` is only cancellation-aware while it is pending. Once it
      // resolves, every following async boundary must re-check before making
      // this peer discoverable or starting its local draft host.
      abortIfRequested();
      this.hostResult = hostResult;
      this._roomCode = hostResult.roomCode;
      this.emit({ type: "roomCreated", roomCode: hostResult.roomCode });

      // 2. Register with lobby broker if provided.
      if (config.listing) {
        const registered = await config.listing.broker.registerHost({
          ...config.listing.request,
          hostPeerId: hostResult.peerId,
        });
        if (this.listingBroker) {
          this.listingGameCode = registered.gameCode;
        } else {
          void config.listing.broker.unregister(registered.gameCode).catch(() => {});
        }
        abortIfRequested();
      }

      // 3. Two pod shapes need the WASM CARD_DB, for different reasons.
      //    A CUBE pod needs it before create_multiplayer_draft is invoked,
      //    which resolves cube cards against the database. A COMMANDERDRAFT
      //    pod needs it before get_bot_deck, which designates each bot seat's
      //    commander (CR 903.3) and constrains that seat's deck to the
      //    designation's colour identity (CR 903.5c) — both read off a
      //    `CardFace`, so with no database draft-wasm refuses rather than
      //    shipping an unjudged deck. A Set pool for any of the four
      //    CR 905.1a kinds still reads its pool from JSON and needs no
      //    database. A Chaos pool is set-backed too: draft-wasm resolves its
      //    private assignments from supplied pool JSON and needs no card DB.
      //
      //    The kind gate is required, not stylistic: widening this to all
      //    set-backed pools would turn the landed "skips the CARD_DB fetch for Set pods"
      //    row (fixture `kind: "Premier"`) red.
      if (config.poolInput.type === "Cube" || config.kind === "CommanderDraft") {
        const resp = await fetch(__CARD_DATA_URL__);
        abortIfRequested();
        if (!resp.ok) {
          throw new Error(`Failed to load card data: ${resp.status}`);
        }
        const cardData = new Uint8Array(await resp.arrayBuffer());
        abortIfRequested();
        await new DraftAdapter().loadCardDatabase(cardData);
        abortIfRequested();
      }

      // 4. Create P2PDraftHost
      abortIfRequested();
      const host = new P2PDraftHost(
        hostResult.peer,
        hostResult.onGuestConnected,
        config.poolInput,
        config.kind,
        config.podSize,
        config.hostDisplayName,
        config.tournamentFormat,
        config.podPolicy,
        undefined, // default grace period
        config.persistenceId,
        hostResult.roomCode,
        config.backupEndpoint,
        ...(draftSettings === undefined ? [] : [draftSettings]),
      );
      pendingHost = host;

      // 5. Nonexclusive pre-entry before acquiring the installation turn
      await host.prepareProcedure();
      abortIfRequested();
      const preflight: DraftHostSessionLoadResult | null = config.recovery
        ? { type: "admitted", session: config.recovery.session }
        : config.persistenceId
          ? await loadDraftHostSession(config.persistenceId)
          : null;
      abortIfRequested();
      const preflightSession = preflight ? admittedSession(preflight) : null;
      if (!config.recovery && preflightSession?.draftSessionJson) {
        const preflightVerdict = await preflightDraftPodHostRecovery({ session: preflightSession });
        abortIfRequested();
        switch (preflightVerdict.type) {
          case "admitted":
            break;
          case "incompatible":
          case "unreadable":
            throw preflightVerdict.error;
          default:
            assertNever(preflightVerdict);
        }
      }

      // 6. Owned installation transaction
      const releaseTurn = await installation.enter();
      try {
        const predecessor = installation.predecessor?.host ?? null;
        let quiesced = false;
        let engineEntered = false;
        let committed = false;
        try {
          abortIfRequested();
          if (predecessor) {
            await predecessor.quiesceInstallation();
            quiesced = true;
          }
          abortIfRequested();

          await withDraftEngineOperation(async (lease) => {
            if (predecessor) {
              await predecessor.captureInstallation(lease);
            }
            abortIfRequested();

            const engine = lease.beginInstallation();
            engineEntered = true;

            const reservation = config.persistenceId
              ? reserveDraftHostSession(config.persistenceId)
              : null;
            const priorOwner = predecessor?.installedStorageOwner ?? null;
            const sameKey = !!config.persistenceId && predecessor?.storageId === config.persistenceId;
            let transfer: DraftHostSessionTransfer | null = null;
            let locator: DraftHostLocatorPublication | null = null;

            try {
              transfer = reservation
                ? await prepareDraftHostSessionTransfer(reservation, sameKey ? priorOwner : null)
                : null;
              abortIfRequested();

              const session = transfer ? admittedSession(transfer.checkpoint()) : null;
              if (config.recovery && session === null) {
                throw new Error("Draft host recovery is unavailable");
              }

              const rawView = await host.prepareInstallation(lease, transfer, session);
              abortIfRequested();

              const view = rawView ? requireDraft27HostValue(rawView) : null;
              const acceptedDeckOwner = session?.acceptedDeckOwners?.find(({ seat }) => seat === 0);
              const publication: DraftPodHostPublication = {
                roomCode: hostResult.roomCode,
                status: view ? hostStatusForView(view) : "lobby",
                view,
                workspaceState: view && view.status !== "Lobby" ? host.getHostWorkspaceState() : null,
                ...(acceptedDeckOwner ? { acceptedDeckOwner } : {}),
              };
              const prepared = installation.prepare(publication);

              this.hostEventUnsub = host.onEvent((event) => {
                this.handleHostEvent(event);
              });

              transfer?.assertReady();
              engine.assertReady();
              abortIfRequested();

              if (prepared.locator) {
                locator = prepared.locator;
                try {
                  // The publication decides its recorded predecessor as it writes.
                  await publishDraftHostLocator(locator, (written) => {
                    locator = written;
                  });
                } catch (publishError) {
                  // A refused transaction wrote nothing, so there is nothing to restore.
                  if (publishError instanceof DraftHostLocatorUnavailable) locator = null;
                  throw publishError;
                }
              }

              // The point of no return. Everything that can still decline this
              // attempt is checked here, in one synchronous step that runs
              // inside the record promotion's decision (or directly when there
              // is no record); once it returns, the attempt lands and no
              // teardown trigger reaches the provisional host.
              const decideCommit = () => {
                engine.assertReady();
                if (!installation.isPublishedCurrent(locator) || config.signal?.aborted || this.disposed) {
                  throw new Error("Draft host installation publication superseded");
                }
                installation.beginCommit();
                bindAbortSignal(undefined);
                this.pendingDispose = null;
              };
              if (transfer) {
                await transfer.promote(decideCommit, locator?.predecessorToken ?? null);
              } else {
                decideCommit();
              }

              const owner = transfer?.commit() ?? null;
              host.activateInstallation(owner);
              this.host = host;
              this._status = publication.status;
              predecessor?.retireInstallation();
              engine.commit();
              const notify = prepared.commit();
              committed = true;
              if (locator?.predecessorToken) this.landedLocator = locator;

              pendingHost = null;
              pendingHostResult = null;
              if (this.pendingDispose === disposePending) this.pendingDispose = null;

              try {
                notify();
              } catch (observerError) {
                console.warn("[DraftPodHostAdapter] post-commit notify failed:", observerError);
              }
              emitPostCommit({ type: "statusChanged", status: publication.status });
              if (view) {
                emitPostCommit({ type: "workspaceRestored", workspaceState: publication.workspaceState });
                emitPostCommit({
                  type: "viewUpdated",
                  view,
                  ...(acceptedDeckOwner ? { acceptedDeckOwner } : {}),
                });
              }
              try {
                host.publishInstallation();
              } catch (observerError) {
                console.warn("[DraftPodHostAdapter] post-commit host publication failed:", observerError);
              }
            } catch (error) {
              if (!committed) {
                try {
                  await disposePending();
                } catch (disposeError) {
                  console.warn(
                    "[DraftPodHostAdapter] provisional cleanup failed during compensation:",
                    disposeError,
                  );
                }

                const errors: unknown[] = [];
                let rollback: DraftHostSessionRollback | null = null;
                let restoredOwner: DraftEngineSessionOwner | null = null;

                if (transfer) {
                  try {
                    rollback = await transfer.prepareRollback();
                  } catch (rollbackError) {
                    errors.push(rollbackError);
                  }
                }
                if (locator) {
                  try {
                    await restoreDraftHostLocator(locator);
                  } catch (locatorError) {
                    errors.push(locatorError);
                  }
                }
                try {
                  restoredOwner = engine.restore();
                } catch (engineError) {
                  errors.push(engineError);
                }

                if (errors.length > 0) {
                  const detail = errors
                    .map((item) => (item instanceof Error ? item.message : String(item)))
                    .join("; ");
                  const failure = new Error(`Draft host installation compensation failed: ${detail}`);
                  rollback?.block(failure);
                  engine.block();
                  predecessor?.blockInstallation();
                  installation.block(failure);
                  throw failure;
                }

                const storageOwner = rollback ? rollback.commit() : priorOwner;
                if (predecessor?.canResumeInstallation && !installation.predecessor?.disposed) {
                  predecessor.resumeInstallation(sameKey ? storageOwner : priorOwner, restoredOwner);
                } else if (storageOwner && (sameKey || storageOwner !== priorOwner)) {
                  releaseDraftHostSession(storageOwner);
                }
              }
              throw error;
            } finally {
              if (reservation) {
                releaseDraftHostSession(reservation);
              }
            }
          });
        } catch (error) {
          if (
            !engineEntered
            && quiesced
            && predecessor?.canResumeInstallation
            && !installation.predecessor?.disposed
          ) {
            try {
              await withDraftEngineOperation((lease) => {
                predecessor.resumeInstallation(
                  predecessor.installedStorageOwner,
                  lease.currentOwner(),
                );
              });
            } catch (resumeError) {
              predecessor.blockInstallation();
              installation.block(resumeError);
            }
          }
          throw error;
        }
        // The record has landed: settle the locator's recorded predecessor
        // while this installation still holds its turn. Best-effort; a reader
        // still finds the landed record while the predecessor stays stored.
        if (this.landedLocator) await this.settleHostLocator(this.landedLocator);
      } finally {
        releaseTurn();
      }
    } catch (err) {
      await disposePending();
      if (config.signal?.aborted || this.disposed) {
        this.setStatus("idle");
        throw err;
      }
      this.setStatus("error");
      const message = err instanceof Error ? err.message : String(err);
      this.emit({ type: "error", message });
      throw err;
    } finally {
      activeAbortSignal?.removeEventListener("abort", onAbort);
      activeAbortSignal = undefined;
      finishInitialization();
      if (this.pendingDispose === disposePending) this.pendingDispose = null;
      if (this.pendingInitialization === initializationSettled) {
        this.pendingInitialization = null;
      }
    }
  }

  // ── Host event mapping ─────────────────────────────────────────────

  private handleHostEvent(event: DraftHostEvent): void {
    switch (event.type) {
      case "seatJoined":
        this.emit({
          type: "seatJoined",
          seatIndex: event.seatIndex,
          displayName: event.displayName,
        });
        break;
      case "seatReconnected":
        this.emit({ type: "seatReconnected", seatIndex: event.seatIndex });
        break;
      case "seatDisconnected":
        this.emit({ type: "seatDisconnected", seatIndex: event.seatIndex });
        break;
      case "seatKicked":
        this.emit({
          type: "seatKicked",
          seatIndex: event.seatIndex,
          reason: event.reason,
        });
        break;
      case "lobbyUpdate":
        this.emit({
          type: "lobbyUpdate",
          seats: event.seats,
          joined: event.joined,
          total: event.total,
        });
        if (this.listingBroker && this.listingGameCode) {
          this.listingBroker.updateMetadata(this.listingGameCode, event.joined, event.total);
        }
        break;
      case "lobbyFull":
        this.emit({ type: "lobbyFull" });
        break;
      case "draftStarted":
        this.releaseListing();
        this.setStatus(hostStatusForView(event.view));
        this.emit({ type: "draftStarted", view: event.view });
        break;
      case "pickReceived":
        this.emit({
          type: "pickReceived",
          seatIndex: event.seatIndex,
          cardInstanceIds: event.cardInstanceIds,
        });
        break;
      case "roundComplete":
        this.emit({ type: "roundComplete" });
        break;
      case "draftComplete":
        this.setStatus("deckbuilding");
        this.emit({ type: "draftComplete" });
        break;
      case "deckSubmitted":
        this.emit({ type: "deckSubmitted", seatIndex: event.seatIndex });
        break;
      case "allDecksSubmitted":
        // Shape B: no status is written here. `allDecksSubmitted` fires for
        // EVERY pod kind, and this arm cannot know which one — a
        // `PostDraftPlay::CompleteImmediately` pod is already `Complete`
        // (draft-core session.rs:902), so writing "pairing" here overwrote the
        // reducer's own answer. The `viewUpdated` the host broadcasts on the
        // next line of its funnel carries the engine-published status, and the
        // `viewUpdated` case below maps it through `hostStatusForView`.
        this.emit({ type: "allDecksSubmitted" });
        break;
      case "draftPaused":
        this.emit({ type: "draftPaused", reason: event.reason });
        break;
      case "draftResumed":
        this.emit({ type: "draftResumed" });
        break;
      case "error":
        this.emit({ type: "error", message: event.message });
        break;
      case "deckOwnerAccepted":
        this.emit(event);
        break;
      case "viewUpdated":
        // The engine-published view is the single status authority, matching
        // the restore path and `draftStarted`.
        // `setStatus` goes BEFORE the emit, so the store sees `statusChanged`
        // first (writing `phase` and a no-view `saveDraftPodProgress`) and
        // `viewUpdated` second (writing `phase` again and the VIEW-CARRYING
        // `saveDraftPodProgress`). That order is a readability choice, not a
        // correctness one: `saveDraftPodProgress` re-reads meta and writes
        // `view?.pool.length ?? meta.pickCount`, so the no-view form echoes
        // back whatever the view-carrying form persisted rather than clearing
        // it, and either order leaves the same record.
        this.setStatus(hostStatusForView(event.view));
        this.emit(event);
        break;
      case "pairingsGenerated":
        this.setStatus("matchInProgress");
        this.emit({ type: "pairingsGenerated", round: event.round, pairings: event.pairings });
        break;
      case "matchStart":
        this.setStatus("matchInProgress");
        this.emit({ type: "matchStart", launch: event.launch });
        break;
      case "commanderLaunch":
        // Shape B, deliberately UNLIKE `matchStart` above: no status is written
        // here. A Commander launch does not change pod phase — the pod stays
        // `complete`, and the host must stay on `CompleteView` so its
        // launch-in-flight state and Cancel control can render. Writing
        // "matchInProgress" here would be the same overwrite of the reducer's
        // own answer that `allDecksSubmitted` documents above.
        this.emit({ type: "commanderLaunch", launch: event.launch });
        break;
      case "matchResultReceived":
        this.emit({ type: "matchResultReceived", matchId: event.matchId, winnerSeat: event.winnerSeat });
        break;
      case "roundAdvanced":
        this.setStatus("pairing");
        this.emit({ type: "roundAdvanced" });
        break;
      case "timerTick":
        this.emit({ type: "timerTick", remainingMs: event.remainingMs });
        break;
      case "timerExpired":
        this.emit({ type: "timerExpired" });
        break;
      case "bo3SideboardPromptSent":
        this.emit({ type: "bo3SideboardPromptSent", matchId: event.matchId });
        break;
      case "bo3BothSideboardsSubmitted":
        this.emit({ type: "bo3BothSideboardsSubmitted", matchId: event.matchId });
        break;
      case "bo3GameStarted":
        this.emit({ type: "bo3GameStarted", matchId: event.matchId, gameNumber: event.gameNumber });
        break;
      case "bo3SideboardPrompt":
        this.emit({
          type: "bo3SideboardPrompt",
          matchId: event.matchId,
          gameNumber: event.gameNumber,
          score: event.score,
          loserSeat: event.loserSeat,
          timerMs: event.timerMs,
        });
        break;
      case "bo3ChoosePlayDraw":
        this.emit({
          type: "bo3ChoosePlayDraw",
          matchId: event.matchId,
          gameNumber: event.gameNumber,
          score: event.score,
          timerMs: event.timerMs,
        });
        break;
      case "bo3GameStart":
        this.emit({
          type: "bo3GameStart",
          matchId: event.matchId,
          gameNumber: event.gameNumber,
          firstPlayerSeat: event.firstPlayerSeat,
        });
        break;
      case "bo3AuthorizedCommand":
        this.emit({ type: "bo3AuthorizedCommand", command: event.command, acknowledgement: event.acknowledgement });
        break;
    }
  }

  // ── Draft actions ──────────────────────────────────────────────────

  async startDraft(botFillEmptySeats = true): Promise<void> {
    if (!this.host) throw new Error("Host not initialized");
    await this.host.startDraft(botFillEmptySeats);
  }

  async submitPick(cardInstanceIds: string[]): Promise<DraftPlayerView> {
    if (!this.host) throw new Error("Host not initialized");
    return this.host.submitHostPick(cardInstanceIds);
  }

  async submitPickWithDraftEffect(
    effectCardInstanceId: string,
    cardInstanceIds: string[],
  ): Promise<DraftPlayerView> {
    if (!this.host) throw new Error("Host not initialized");
    return this.host.submitHostPickWithDraftEffect(effectCardInstanceId, cardInstanceIds);
  }

  /**
   * One whole shared-stack turn decision for this pod's local seat. Seat-free
   * at this layer for the same reason `submitPick` is: the adapter owns the
   * local seat, and the caller states only the pile and the decision.
   */
  async submitSharedStackDecision(
    pile: number,
    decision: SharedStackPileDecision,
  ): Promise<DraftPlayerView> {
    if (!this.host) throw new Error("Host not initialized");
    return this.host.submitHostSharedStackDecision(pile, decision);
  }

  async submitDeck(
    mainDeck: string[], commanders: string[], companion?: string | null, intent?: DraftDeckExactIntent,
    onQueued?: (submissionId: string) => void,
  ): Promise<DraftPlayerView> {
    if (!this.host) throw new Error("Host not initialized");
    if (onQueued) return this.host.submitHostDeck(mainDeck, commanders, companion, intent, onQueued);
    if (intent !== undefined) return this.host.submitHostDeck(mainDeck, commanders, companion, intent);
    if (companion !== undefined) {
      return this.host.submitHostDeck(mainDeck, commanders, companion);
    }
    return this.host.submitHostDeck(mainDeck, commanders);
  }

  async updateWorkspace(state: DraftWorkspaceState): Promise<void> {
    if (!this.host) throw new Error("Host not initialized");
    await this.host.updateHostWorkspace(state);
  }

  async suggestLands(): Promise<Record<string, number>> {
    if (!this.host) throw new Error("Host not initialized");
    return this.host.suggestLandsForSeat(0);
  }

  async getHostView(): Promise<DraftPlayerView> {
    if (!this.host) throw new Error("Host not initialized");
    return this.host.getHostView();
  }

  // ── Match coordination ──────────────────────────────────────────────

  async generatePairings(): Promise<void> {
    if (!this.host) throw new Error("Host not initialized");
    await this.host.generatePairings();
  }

  async advanceRound(): Promise<void> {
    if (!this.host) throw new Error("Host not initialized");
    await this.host.advanceRound();
  }

  async overrideMatchResult(matchId: string, winnerSeat: number | null): Promise<void> {
    if (!this.host) throw new Error("Host not initialized");
    await this.host.overrideMatchResult(matchId, winnerSeat);
  }

  async submitMatchSettlement(settlement: DraftMatchSettlement): Promise<void> {
    if (!this.host) throw new Error("Host not initialized");
    await this.host.submitHostMatchSettlement(settlement);
  }

  /**
   * CR 903.13a: the N-seat deck payload a completed Commander pod launches a
   * LOCAL multiplayer game from, used above the P2P seat ceiling. The store
   * holds this wrapper, not the underlying `P2PDraftHost`, so every host call
   * goes through a delegate like this one.
   */
  async podCommanderDeckPayload(
    view: DraftPlayerView,
    localSeat: number,
  ): Promise<DraftMatchDeckPayload> {
    if (!this.host) throw new Error("Host not initialized");
    return this.host.podCommanderDeckPayload(view, localSeat);
  }

  /** Host-only cube source for the <=6-seat Commander game constructor. */
  async boosterPackPoolForGame(): Promise<string[] | null> {
    if (!this.host) throw new Error("Host not initialized");
    return this.host.boosterPackPoolForGame();
  }

  /**
   * CR 903.13a: prepare every deck once from a bound pod view. Sends nothing; the host
   * finalizer decides transport participation after the game is initialized.
   */
  async commanderSeatDecks(view: DraftPlayerView, localSeat: number): Promise<CommanderSeatDecks> {
    if (!this.host) throw new Error("Host not initialized");
    return this.host.commanderSeatDecks(view, localSeat);
  }

  /**
   * CR 903.13a: install engine seats and dispatch invitations using the host's current
   * transport roster. Resolves after all selected sends settle.
   */
  async sendCommanderLaunches(
    view: DraftPlayerView,
    gameId: string,
    roomCode: string,
    decks: CommanderSeatDecks,
    installEngineSeat: (seat: number, deck: DraftDeckPayload) => Promise<void>,
    signal: AbortSignal,
  ): Promise<void> {
    if (!this.host) throw new Error("Host not initialized");
    return this.host.sendCommanderLaunches(view, gameId, roomCode, decks, installEngineSeat, signal);
  }

  async replaceSeatWithBot(seat: number): Promise<void> {
    if (!this.host) throw new Error("Host not initialized");
    await this.host.replaceSeatWithBot(seat);
  }

  // ── Bo3 Between-Games forwarding ───────────────────────────────────

  handleMatchBetweenGames(
    matchId: string,
    gameNumber: number,
    score: MatchScore,
    loserSeat: number | null,
    seatA: number,
    seatB: number,
  ): void {
    if (!this.host) throw new Error("Host not initialized");
    this.host.handleMatchBetweenGames(matchId, gameNumber, score, loserSeat, seatA, seatB);
  }

  submitAuthorized(seat: number, command: DraftIntergameCommand): void {
    if (!this.host) throw new Error("Host not initialized");
    this.host.submitAuthorized(seat, command);
  }

  // ── Host controls ──────────────────────────────────────────────────

  kickPlayer(seat: number, reason?: string): void {
    if (!this.host) throw new Error("Host not initialized");
    this.host.kickPlayer(seat, reason);
  }

  requestPause(): void {
    if (!this.host) throw new Error("Host not initialized");
    this.host.requestPause();
  }

  requestResume(): void {
    if (!this.host) throw new Error("Host not initialized");
    this.host.requestResume();
  }

  get isFull(): boolean {
    return this.host?.isFull ?? false;
  }

  get isStarted(): boolean {
    return this.host?.isStarted ?? false;
  }

  get isPaused(): boolean {
    return this.host?.isPaused ?? false;
  }

  // ── Cleanup ────────────────────────────────────────────────────────

  private blockedHostSeen = false;

  /** A pod whose record is deleted has no authority left to lose. */
  get isInstallationBlocked(): boolean {
    return this.terminalStatus.type !== "completed"
      && (this.blockedHostSeen || (this.host?.installationBlocked ?? false));
  }

  /** Whether this pod's end or set-down has begun, however it comes out. */
  get isDisposed(): boolean {
    return this.disposed;
  }

  /** Whether an end of this pod failed and its host still tries again. */
  get isRetryingEnd(): boolean {
    return this.terminalStatus.type === "failed" && !this.terminalStatus.givenUp;
  }

  async dispose(rawOptions: { preserveSession?: boolean } = {}): Promise<void> {
    this.blockedHostSeen = this.isInstallationBlocked;
    const options = this.blockedHostSeen ? { ...rawOptions, preserveSession: true } : rawOptions;
    this.releaseListing();
    this.disposed = true;
    const pendingDispose = this.pendingDispose;
    const pendingInitialization = this.pendingInitialization;
    if (pendingDispose) await pendingDispose();
    if (pendingInitialization) await pendingInitialization;

    if (
      !options.preserveSession
      && this.host
      && (this.terminalStatus.type === "idle" || this.terminalStatus.type === "failed")
    ) {
      // The end settles the locator before the termination deletes the record,
      // so a stop between that delete and the locator clear leaves no
      // predecessor for a reader to follow. A refused settle ends the pod anyway.
      const host = this.host;
      const landed = this.landedLocator;
      const promise: Promise<void> = (landed
        ? this.settleHostLocator(landed).then(() => host.terminateDraft())
        : Promise.resolve(host.terminateDraft())).then(
        () => {
          if (this.terminalStatus.type === "pending" && this.terminalStatus.promise === promise) {
            this.terminalStatus = { type: "completed" };
          }
        },
        (error: unknown) => {
          if (this.terminalStatus.type === "pending" && this.terminalStatus.promise === promise) {
            this.terminalStatus = { type: "failed" };
          }
          throw error;
        },
      );
      this.terminalStatus = { type: "pending", promise };
    }

    let terminated = false;
    if (this.terminalStatus.type === "pending") {
      if (options.preserveSession) {
        await this.terminalStatus.promise.then(
          () => {
            terminated = true;
          },
          () => {},
        );
      } else {
        await this.terminalStatus.promise;
        terminated = true;
      }
    } else if (this.terminalStatus.type === "completed") {
      terminated = true;
    }

    await this.disposeResources(terminated);
    if (terminated) {
      this.host = null;
    }
  }

  /**
   * After an end that failed: waits until the host makes no further try of its
   * own, takes over the outcome and returns it. The caller then disposes this pod
   * as after any other end. Null when there is nothing to take over: no host is
   * held, or another end has taken the outcome over or is under way.
   */
  async settleRetriedEnd(): Promise<DraftHostTerminalOutcome | null> {
    const host = this.host;
    if (!host) return null;
    const outcome = await host.terminalOutcome;
    if (this.host !== host || this.terminalStatus.type !== "failed") return null;
    this.terminalStatus = outcome === "deleted" ? { type: "completed" } : { type: "failed", givenUp: true };
    return outcome;
  }

  /** Settles a landed publication's recorded predecessor; a refused or failed settle is only reported. */
  private async settleHostLocator(publication: DraftHostLocatorPublication): Promise<void> {
    try {
      await settleDraftHostLocator(publication);
    } catch (error) {
      console.warn("[DraftPodHostAdapter] host locator settle failed:", error);
    }
  }

  private disposeResources(hostAlreadyDisposed = false): Promise<void> {
    if (this.resourceSettlement) return this.resourceSettlement;
    const settlement: Promise<void> = (async () => {
      if (this.hostEventUnsub) {
        this.hostEventUnsub();
        this.hostEventUnsub = null;
      }
      const host = this.host;
      if (host && !hostAlreadyDisposed) {
        await host.dispose();
      }
      while (this.terminalStatus.type === "pending") {
        await this.terminalStatus.promise.catch(() => {});
      }
      if (this.host === host && this.terminalStatus.type !== "failed") {
        this.host = null;
      }
      if (this.hostResult) {
        this.hostResult.destroy();
        this.hostResult = null;
      }
      this.listeners = [];
      this._roomCode = null;
      this.setStatus("idle");
    })().catch((error: unknown) => {
      if (this.resourceSettlement === settlement) {
        this.resourceSettlement = null;
      }
      throw error;
    });
    this.resourceSettlement = settlement;
    return settlement;
  }
}
