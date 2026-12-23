import { create } from "zustand";
import { subscribeWithSelector } from "zustand/middleware";
import type {
  AbilityBlockEntry,
  EngineAdapter,
  EngineSnapshot,
  FormatConfig,
  GameAction,
  GameEvent,
  GameLogEntry,
  GameState,
  LegalActionsResult,
  LocalCaptureResult,
  LocalCheckpoint,
  LocalGamePosition,
  LocalMutationCommand,
  LocalMutationResult,
  LocalResumeExecution,
  LocalResumePreferences,
  ManaCost,
  MatchConfig,
  ObjectAction,
  ObjectId,
  PlayerId,
  PersistedGameState,
  PriorityPassingMode,
  StandingPriorityMode,
  RewindOption,
  RestoredStackAutomationPresentation,
  StuckDecisionDiagnostic,
  WaitingFor,
} from "../adapter/types";
import { actionRejectionError, AdapterError, AdapterErrorCode, LocalInstallationSuperseded, persistedGameStateView } from "../adapter/types";
import type { ViewerInteraction } from "../adapter/generated/interaction";
import { announcedSince, arrivedNow } from "../animation/announcedEvents";
import { MAX_UNDO_HISTORY, PLAYER_ID, UNDOABLE_ACTIONS } from "../constants/game";
import { presentBatchOnce } from "../game/batchPresentation";
import { audioManager } from "../audio/AudioManager";
import { applySpellPaymentPreference } from "../game/castPaymentMode";
import { handleOwnedLocalEngineFailure, isEnginePanic } from "../game/engineRecovery";
import { reportStructuredActionRejection } from "../game/actionRejectionReporter";
import { getPlayerId } from "../hooks/usePlayerId";
import i18n from "../i18n";
import { normalizeTerminalFinalView } from "../services/terminalView";
import { loadCheckpoints, loadGameForRecovery, saveAuthoritativeGame, saveAuthoritativeGameStrict, saveCheckpoints, saveOwnedLocalGame } from "../services/gamePersistence";
import { claimEngine, currentEngineClaim, isEngineRecovering, isStateLostError, recoverIfStateLost } from "./engineRecoveryGate";
import { resetStackThroughput } from "../utils/stackThroughput";
import { useAppNotificationStore } from "./appToastStore";
import { adoptLoadedReturnMode, priorityModeAtLoadStart } from "./loadedReturnMode";
import { usePreferencesStore } from "./preferencesStore";

/** Map a LegalActionsResult to the store fields it owns â€” single source of truth. */
export function legalResultState(result: LegalActionsResult): Pick<GameStoreState, "legalActions" | "autoPassRecommended" | "endContinuousEffectOffers" | "manaPaymentShortcutActions" | "spellCosts" | "legalActionsByObject" | "activationBlockReasons" | "stuckDiagnostic" | "viewerInteraction"> {
  return {
    legalActions: result.actions,
    autoPassRecommended: result.autoPassRecommended,
    endContinuousEffectOffers: result.endContinuousEffectOffers ?? [],
    manaPaymentShortcutActions: result.manaPaymentShortcutActions ?? [],
    spellCosts: result.spellCosts ?? {},
    legalActionsByObject: result.legalActionsByObject ?? {},
    activationBlockReasons: result.activationBlockReasons ?? {},
    stuckDiagnostic: result.stuckDiagnostic ?? null,
    viewerInteraction: result.viewerInteraction ?? null,
  };
}

// Re-export persistence API so existing imports keep working
export type { ActiveGameMeta, PersistedP2PHostSession } from "../services/gamePersistence";
export {
  saveGame,
  saveAuthoritativeGame,
  captureTrustedCheckpoint,
  loadGame,
  clearGame,
  saveCheckpoints,
  loadCheckpoints,
  saveActiveGame,
  loadActiveGame,
  clearActiveGame,
  saveP2PHostSession,
  loadP2PHostSession,
  clearP2PHostSession,
} from "../services/gamePersistence";

export type GameMode =
  | "ai"
  | "native-ai"
  | "online"
  | "local"
  | "p2p-host"
  | "p2p-join"
  | "draft-match"
  | "spectate";

/** Where the authoritative engine state lives. `"wire"` means some process
 *  other than this client owns it, so this client must never rewind: a local
 *  rewind desyncs from the authority on the next exchange. */
export type EngineAuthority = "client" | "wire";

/** Whether humans on OTHER clients share this game. `"solo"` covers hot-seat
 *  `local` too: two humans at one screen share one client and one state, so
 *  nothing they do can desync a peer or leak hidden info across a wire. */
export type TableCompany = "solo" | "remote-humans";

/** Where this client's OWN seat number comes from.
 *
 * `"seat-zero"` â€” a solo game. There is one local human and the engine seats
 * them at 0 by construction; nothing on a wire can say otherwise, so a stale
 * `activePlayerId` left behind by an earlier online game must not be read.
 *
 * `"wire-assigned"` â€” somebody else hands this client its seat: a server
 * (`playerIdentity` from `WebSocketAdapter`), a P2P host (`game_setup`'s
 * `assignedPlayerId`), or the pod that paired this match
 * (`setupDraftMatchAvatars`). `multiplayerStore.activePlayerId` carries it.
 *
 * `"no-seat"` â€” a spectator holds no seat at all. The two seat resolvers in
 * `usePlayerId.ts` deliberately answer this case differently; see the comment
 * there for the contract `HudBadges.tsx` depends on. */
export type SeatSource = "seat-zero" | "wire-assigned" | "no-seat";

interface GameModeTraits {
  readonly authority: EngineAuthority;
  readonly company: TableCompany;
  readonly seat: SeatSource;
  /** Whether this client can request the unredacted state from its authority. */
  readonly mayExportAuthoritativeState: boolean;
}

/**
 * The two questions the old `isMultiplayerMode` answered with one bit, split
 * and answered separately for every mode. Exhaustive by construction: a new
 * `GameMode` fails to compile until it declares both axes.
 *
 * This table is the census. Never widen a predicate with an `|| mode === "..."`
 * at a call site â€” that is how the conflation this file exists to undo comes
 * back, one call site at a time.
 *
 * `spectate` is `remote-humans` by the *game* it observes, not by the observer.
 */
export const GAME_MODE_TRAITS: Record<GameMode, GameModeTraits> = {
  "ai": { authority: "client", company: "solo", seat: "seat-zero", mayExportAuthoritativeState: true },
  "local": { authority: "client", company: "solo", seat: "seat-zero", mayExportAuthoritativeState: true },
  "native-ai": { authority: "wire", company: "solo", seat: "seat-zero", mayExportAuthoritativeState: true },
  "online": { authority: "wire", company: "remote-humans", seat: "wire-assigned", mayExportAuthoritativeState: false },
  "p2p-host": { authority: "wire", company: "remote-humans", seat: "seat-zero", mayExportAuthoritativeState: true },
  "p2p-join": { authority: "wire", company: "remote-humans", seat: "wire-assigned", mayExportAuthoritativeState: false },
  "draft-match": { authority: "wire", company: "remote-humans", seat: "wire-assigned", mayExportAuthoritativeState: false },
  "spectate": { authority: "wire", company: "remote-humans", seat: "no-seat", mayExportAuthoritativeState: false },
};

/** True when the authoritative engine state lives off this client â€” i.e. the
 *  authority is REMOTE. Such a client must not rewind its own view
 *  (`stateHistory`/`undoLastAction`); see `WebSocketAdapter.restoreState`, which rejects
 *  it at the transport. This is deliberately NOT "is this multiplayer":
 *  desktop solo-vs-AI (`native-ai`) is a wire-authoritative game with no other
 *  humans in it, and every one of this predicate's seven call sites wants the
 *  authority question, not the company one. */
export function isAuthorityRemote(mode: GameMode | null): boolean {
  return mode !== null && GAME_MODE_TRAITS[mode].authority === "wire";
}

/**
 * True when humans on other clients share this game. Local-only affordances
 * are safe when false â€” there is nobody else's game to disturb and no hidden
 * info to leak across a wire.
 *
 * **First and only production consumer: `GamePage`'s `takebackAudience`.**
 * `GamePage` passes `hasRemoteHumans(storeGameMode) ? "table" : "solo"` to
 * `GameMenu`, which is what makes the desktop solo-vs-AI menu entry read "Undo
 * Last Action" rather than "Request Takeback". That gate is the company
 * question, not the authority one: `native-ai` is `authority: "wire"` (the
 * sidecar owns the state) but has no other human at the table, and asking
 * `isAuthorityRemote` there would label a solo undo as a request to somebody.
 * That mislabelling is exactly what the merged predicate got wrong, and
 * splitting the two axes is the fix.
 *
 * Every *other* gate that reads `gameMode` still asks the authority question
 * above; keep it that way. Reach for this one only when the question really is
 * "are other humans watching?", and prefer calling it over appending an `||` to
 * a mode list â€” the string union is frozen taxonomy, and a hand-rolled list
 * silently misses the next mode added.
 *
 * Do not repurpose it for transport questions: `canRestoreCheckpoints`
 * (`DebugPanel.tsx`) looks like a company gate but is really "does this
 * adapter implement `restoreState`", and `native-ai`'s does not.
 */
export function hasRemoteHumans(mode: GameMode | null): boolean {
  return mode !== null && GAME_MODE_TRAITS[mode].company === "remote-humans";
}

/**
 * Whether this client may download the engine's unredacted persistence envelope.
 * Only the client that owns the P2P authority may export from a shared table.
 * Guests and spectators receive redacted views, while the host's local WASM
 * engine or native server owns the unredacted persistence envelope.
 */
export function canExportAuthoritativeState(mode: GameMode | null): boolean {
  return mode !== null && GAME_MODE_TRAITS[mode].mayExportAuthoritativeState;
}

/**
 * The seat axis of the census: where this client's own seat number comes from.
 *
 * Read this instead of testing `gameMode` against a list at the call site. The
 * list form is what seated a pod-draft guest at 0: `"draft-match"` joined the
 * union long after `usePlayerId`'s list was written, and nothing made the two
 * meet. A mode added to `GAME_MODE_TRAITS` cannot compile without declaring
 * its seat source, so it can never again default into somebody else's chair.
 *
 * `null` â€” no game yet â€” is `"seat-zero"`: nothing has assigned this client
 * anything.
 */
export function seatSource(mode: GameMode | null): SeatSource {
  return mode === null ? "seat-zero" : GAME_MODE_TRAITS[mode].seat;
}

/**
 * One step of the undo ring: a trusted pre-action checkpoint, and where the game
 * log stood when the action it precedes was committed.
 *
 * The log lives in this store, not in the engine state a restore puts back, so
 * undo rewinds it itself. Without the position, the log would keep the plays an
 * undo took back, and so would the history an LLM seat's prompt is built from.
 */
export interface UndoCheckpoint extends LocalCheckpoint {
  /**
   * The `seq` the action it precedes gave its first log entry when it was
   * committed (the next seq, if it logged none). Undo keeps only the entries
   * below it.
   */
  logSeq: number;
}

/**
 * The player's newest explicit pick of a priority mode in a game, of any mode.
 * It outlives the one-shot request that carried it and a same-game recovery
 * (which starts a new session generation), so a base-mode pick that the engine
 * never took, because the send was lost or refused, can still be made good: a live
 * Auto-pass the engine shows after a base-mode pick is one the player has left.
 * Another game does not inherit it.
 */
export interface PriorityPick {
  mode: PriorityPassingMode;
  gameId: string | null;
  /** The match game it was made in (`game_number`, 1 when the state has none). */
  gameNumber: number;
}

/** A priority mode the player just picked that the engine is to be told. */
export interface PriorityModeRequest {
  mode: PriorityPassingMode;
  /** The `gameSessionGeneration` it was picked in; another session drops it. */
  generation: number;
  /** Set when the send is handed off. A handed-off request is never sent again. */
  sent: boolean;
  /**
   * An Auto-pass pick: the viewer's expiry boundary (`Player.auto_pass_boundary`) on the
   * board the pick was made on. The pick lasts until its owner's next boundary, so
   * one that arrives after another began is dropped unsent, and the engine checks
   * the same number when it takes the pick.
   */
  boundary?: number;
  /**
   * An Auto-pass pick: the base mode that was saved when it was picked. The
   * engine is given it first, so a base mode chosen just before the pick is the
   * one it returns to even when the preference sync was still holding that write.
   */
  base?: StandingPriorityMode;
  /** Set on a base pick an Undo took off the queue and the sync put back: it is put back once. */
  putBack?: true;
}

interface GameStoreState {
  gameId: string | null;
  gameMode: GameMode | null;
  /** Transport selected for the current solo-AI game. F.5 telemetry reads this
   * alongside `nativeEngineFallbackReason`; neither field drives game rules. */
  engineMode: "native" | "wasm" | null;
  nativeEngineFallbackReason: string | null;
  gameState: GameState | null;
  events: GameEvent[];
  /** The events that may be announced as news with the last accepted board,
   *  unanimated catch-up included. A stale reply's events, and those a lost
   *  connection or an undo overtook, reach only the history. */
  announcedEvents: readonly GameEvent[] | null;
  /** Presentation eligibility of `events`; history remains available when false. */
  eventsPresented: boolean;
  eventHistory: GameEvent[];
  logHistory: GameLogEntry[];
  nextLogSeq: number;
  adapter: EngineAdapter | null;
  /** Monotonically unique local game lifecycle identity. Unlike gameId, it
   * changes for a fresh init/resume/reset even when the adapter and id are
   * reused. Transient: never persisted or restored from engine snapshots. */
  gameSessionGeneration: number;
  waitingFor: WaitingFor | null;
  legalActions: GameAction[];
  autoPassRecommended: boolean;
  /** Ordered engine-authored CR 116.2c offers, rendered unchanged. */
  endContinuousEffectOffers: NonNullable<LegalActionsResult["endContinuousEffectOffers"]>;
  /** Exact engine-authored actions dispatched by the tap-all-mana shortcut. */
  manaPaymentShortcutActions: GameAction[];
  /** Effective mana costs for castable spells, keyed by object_id string. */
  spellCosts: Record<string, ManaCost>;
  /**
   * Engine-grouped per-object actions keyed by source object id.
   * May include mana actions that are intentionally absent from flat
   * `legalActions`; frontend "what can I do with this card?" lookups go
   * through this map instead of inferring action availability from objects.
   */
  legalActionsByObject: Record<string, ObjectAction[]>;
  /**
   * CR 118.3: acting-player-scoped read-out of activated abilities withheld
   * solely because their cost is unpayable right now, keyed by object_id
   * string. Display only â€” never dispatchable. Default `{}`, matching
   * `legalActionsByObject`.
   */
  activationBlockReasons: Record<string, AbilityBlockEntry[]>;
  /**
   * Engine-owned non-fatal progress-wedge diagnostic (an engine anomaly, not a
   * rules outcome) â€” present only when the current decision is wedged (no legal
   * action for any authorized submitter). `null` in normal play. Display-only
   * (drives `StuckDecisionToast`).
   */
  stuckDiagnostic: StuckDecisionDiagnostic | null;
  /** Viewer-scoped interaction projection from the same engine snapshot. */
  viewerInteraction: ViewerInteraction | null;
  /** Undo ring: engine-authored trusted checkpoints, never screen projections. */
  stateHistory: UndoCheckpoint[];
  /**
   * The undo in flight, from the moment `undoLastAction` begins it, before its
   * first await, until its board is committed or its failure handled; `null`
   * otherwise. Meanwhile the store still shows the state being undone while
   * the engine may already hold the restored one, so no choice made on that
   * board reaches the engine (standing preferences still go through), and
   * the AI controller drops the decision under way and starts none.
   * Transient: `reset` clears it.
   */
  pendingUndoId: number | null;
  /**
   * The game session generation under which engine recovery is restoring a
   * trusted save, or null. From the first await of that restore until its
   * commit the engine holds the restored game while the store still shows the
   * old board, so a choice made on that board must not reach the engine (its
   * commit would be dropped with the old session). Dispatch, interactions,
   * undo and the AI controller wait on it as they do on `pendingUndoId`, but
   * only while it names the current session (`isEngineRecovering`): a game
   * that replaces the session is not held back. Transient: `reset` clears it.
   */
  engineRecoverySession: number | null;
  /** The engine claim the recovery that owns `engineRecoverySession` began
   * under. A takeover (a restore, an import, a new game) moves the claim, which
   * ends the marker; a recovery clears only its own. Transient. */
  engineRecoveryClaim: number | null;
  /** Counts rewinds (an undo, a restore of a saved state, or an approved
   * takeback), so a presentation still waiting on an earlier play can drop it.
   * Transient. */
  rewindCount: number;
  /** Counts the moments a refused interaction preview may be asked again: a takeback vote that
   * ended (approved, declined, cancelled or withdrawn) and a paused game that resumed. The
   * transport refuses a preview while a vote is open or while the host holds the game paused for
   * an absent seat, and publishes no board when either ends without one, so this is the signal
   * that the same selection can be asked again. Transient. */
  previewRetryCount: number;
  /** The one-shot priority-mode pick the preference sync still has to send, or
   * has in flight (see `effectivePriorityPassingMode.ts`). Transient: `reset`
   * clears it. */
  priorityModeRequest: PriorityModeRequest | null;
  /** The newest explicit priority-mode pick of this game (see `PriorityPick`). */
  priorityPick: PriorityPick | null;
  /** Debug rewind targets: trusted envelopes for the same reason. */
  turnCheckpoints: LocalCheckpoint[];
  localPosition?: LocalGamePosition;
  /**
   * Server-published turn boundaries offered as rollback targets. Mirrors the
   * server exactly â€” never appended to client-side, never derived. Empty on
   * every transport that does not publish them (which is all of them except a
   * `SingleUser` phase-server sidecar).
   */
  rewindTargets: RewindOption[];
  /**
   * Pre-game P2P lobby fill state, populated by the `lobbyProgress` adapter
   * event and cleared when `game_setup` arrives (game starts). `null` when
   * not in a pre-game P2P lobby (i.e. during AI/online games or after the
   * game has started).
   */
  lobbyProgress: { joined: number; total: number } | null;
  /** One-shot engine-authored summary of automation completed during a restore. */
  restoredStackAutomation: RestoredStackAutomationPresentation | null;
  /**
   * Pure-data carrier for the starting-player d20 contest (CR 103.1): the
   * game-start batch carrying the `StartingPlayerContest` event, whose
   * `winner` the overlay reports. Set once by `initGame` (null when the starter
   * was chosen explicitly). A GamePage effect consumes it to drive the dice overlay and
   * clears it via `clearStartingContest`. The store holds only data â€” it never
   * calls the UI store, keeping the layer boundary clean.
   */
  startingContest: { events: GameEvent[] } | null;
  /**
   * PlayerIds bound to AI controllers this game. Client-owned lobby/session
   * config (NOT game-state derivation): set at game init from the resolved AI
   * seat bindings and cleared on `reset`. Empty for human-only games (online /
   * p2p). Consumed by telemetry `game_end` to classify `winner_kind`.
   */
  aiSeatIds: PlayerId[];
  /**
   * `EngineSnapshot.seq` of the most recently committed engine pair â€” the gate
   * `commitEngineSnapshot` uses to drop commits derived from an older engine
   * version than one already applied. Transient (never persisted); returns to 0
   * with the rest of `initialState` on `reset`.
   */
  lastCommittedSeq: number;
  /**
   * Monotonic local commit counter. Unlike `lastCommittedSeq`, this advances
   * for an accepted equal-sequence snapshot too, so asynchronous display
   * previews can prove they still describe the current engine snapshot.
   */
  engineCommitEpoch: number;
  /** Presentation events explicitly paired with the last accepted snapshot, not its history. */
  presentedEvents: ReadonlySet<GameEvent> | null;
  /**
   * Engine-returned mana sources for the spell currently being dragged. This
   * display state is cleared with every accepted engine snapshot.
   */
  manaPaymentPreviewSourceIds: ObjectId[];
}

/**
 * Fields written exclusively by `commitEngineSnapshot` from the snapshot's own
 * contents. `extraState` structurally EXCLUDES them: were they writable there,
 * a caller could smuggle an ungated pair field past the revision gate and
 * reintroduce exactly the mixed-epoch commit this authority exists to prevent.
 * `lastCommittedSeq` (the gate counter itself) is excluded for the same reason.
 */
type CommitExtraState = Partial<Omit<GameStoreState,
  | "gameState"
  | "announcedEvents"
  | "eventsPresented"
  | "localPosition"
  | "waitingFor"
  | "legalActions"
  | "autoPassRecommended"
  | "endContinuousEffectOffers"
  | "manaPaymentShortcutActions"
  | "spellCosts"
  | "legalActionsByObject"
  | "activationBlockReasons"
  | "stuckDiagnostic"
  | "lastCommittedSeq"
  | "engineCommitEpoch"
  | "presentedEvents"
  | "manaPaymentPreviewSourceIds">>;

interface GameStoreActions {
  initGame: (
    gameId: string,
    adapter: EngineAdapter,
    deckData?: unknown,
    formatConfig?: FormatConfig,
    playerCount?: number,
    matchConfig?: MatchConfig,
    firstPlayer?: number,
    initialSave?: "best-effort" | "strict",
    setup?: LocalGameSetup,
  ) => Promise<LocalInstallOutcome>;
  resumeGame: (gameId: string, adapter: EngineAdapter, savedState: PersistedGameState, setup?: LocalGameSetup) => Promise<LocalInstallOutcome>;
  /**
   * Resume a P2P host game. Distinct from `resumeGame` because the
   * adapter already loaded engine state internally via
   * `wasm.resumeMultiplayerHostState` in `initialize()` â€” calling
   * `adapter.restoreState(savedState)` here would hit the adapter's
   * "Undo not supported in P2P games" guard.
   */
  resumeP2PHost: (gameId: string, adapter: EngineAdapter) => Promise<void>;
  /**
   * Resume a native-engine solo (AI) game. Like `resumeP2PHost` the game is
   * server-authoritative â€” the local phase-server holds the state and the
   * reconnecting adapter's `initialize()` yields it â€” so there is no local
   * snapshot to `restoreState` and no undo history to rebuild.
   */
  resumeNativeSolo: (gameId: string, adapter: EngineAdapter) => Promise<void>;
  dispatch: (action: GameAction) => Promise<GameEvent[]>;
  /**
   * Replace the server-published rollback targets. Only `dispatch.ts` calls
   * this, and only from inside its generation gate â€” a superseded remote update
   * must not clobber the list with a stale one.
   */
  setRewindTargets: (targets: RewindOption[]) => void;
  reset: () => void;
  setAdapter: (adapter: EngineAdapter) => void;
  /**
   * THE single writer of the live-game engine pair (`gameState`, `waitingFor`,
   * and every `legalResultState(...)` field). Every live-game commit â€” local
   * dispatch, remote update, batch resolve, init, resume, undo, restore â€”
   * routes through here.
   *
   * Revision gate: the pair is applied iff `snapshot.seq >= lastCommittedSeq`,
   * so a commit derived from an OLDER engine version can never clobber a newer
   * one already applied. (Equal seq arises only from two reads of the same
   * cached wire snapshot, whose pairs are byte-identical, so `>=` is idempotent
   * and lets a remote update and a local read of that snapshot coexist.)
   * Returns false when the pair was dropped as stale.
   *
   * Events, log entries, and undo checkpoints are applied ALWAYS, even for a
   * dropped pair: history is ordered by arrival, not by engine epoch, and a
   * checkpoint is a pre-action state eligible while its game is still active.
   *
   * Known residue (documented, not fixed here): because history applies
   * unconditionally, a leftover cross-match commit can append game-1 entries
   * into game-2's histories after its pair is correctly dropped. Strictly less
   * wrong than the pre-fix behavior, where the whole stale pair clobbered.
   *
   * Documented exemptions from this authority (all write outside a live game,
   * or are immediately superseded by a newest-by-construction commit):
   * `replayStore` timeline scrubbing, the GameOver-only `waitingFor` writes in
   * `GamePage`, `sessionCleanup`'s session-boundary prompt clear, and the
   * teardown clears in `GameProvider`/`disposeMatchAdapter`.
   */
  commitEngineSnapshot: (
    snapshot: EngineSnapshot,
    opts?: {
      /** Replaces `events`; appended to `eventHistory`. Applied even when the pair is dropped. */
      events?: GameEvent[];
      /** False for catch-up batches retained as history without presentation. */
      presentEvents?: boolean;
      /** Events queued for presentation of this exact pair; omitted on bare or superseded commits. */
      presentedEvents?: readonly GameEvent[];
      /** The part of `events` that may be announced as news; all of it when omitted. */
      announcedEvents?: readonly GameEvent[];
      /** Seq-stamped and appended to `logHistory`. Applied even when the pair is dropped. */
      logEntries?: GameLogEntry[];
      /**
       * The trusted pre-action checkpoint this commit's action can be undone
       * to. Pushed onto the undo ring (capped at `MAX_UNDO_HISTORY`) with the
       * log position this commit's own entries start at. Applied even when the
       * pair is dropped if the checkpoint still belongs to the active game.
       */
      undoCheckpoint?: LocalCheckpoint;
      localDelivery?: { binding: LocalGameBinding; batch: LocalDeliveryBatch };
      /**
       * Called once, synchronously, at the commit boundary: after the pair is
       * accepted and before the store is written, so before any subscriber is
       * notified. A caller that records its disposition here cannot be
       * overtaken by work a subscriber starts on the new board.
       */
      onAccepted?: () => void;
      /** Trusted post-action envelope for the reported TurnStarted event. */
      turnCheckpoint?: Extract<LocalCaptureResult, { kind: "captured" }>;
      /**
       * Site-specific fields applied in the SAME `set()` â€” but only when the
       * pair commit is accepted, and after the base commit + history handling,
       * so init/resume/restore sites can atomically reset or seed history
       * fields alongside their pair.
       */
      extraState?: CommitExtraState;
      /** Prepared by commitLocalGameSnapshot for the accepted pair. */
      localInstall?: LocalGameBinding;
      /** The exact saved resume being published by this commit. */
      localResume?: LocalSavedResume;
      /** The in-flight local claim allowed to publish its own verified live pair. */
      localRecovery?: LocalInstallAttempt;
    },
  ) => boolean;
  setGameMode: (mode: GameMode) => void;
  setEngineMode: (mode: "native" | "wasm" | null, fallbackReason?: string | null) => void;
  setLobbyProgress: (progress: { joined: number; total: number } | null) => void;
  dismissRestoredStackAutomation: () => void;
  setManaPaymentPreviewSourceIds: (sourceIds: ObjectId[]) => void;
  clearManaPaymentPreview: () => void;
  /** Clear the starting-player contest after the overlay has consumed it. */
  clearStartingContest: () => void;
}

let latestGameSessionGeneration = 0;

export function nextGameSessionGeneration(): number {
  latestGameSessionGeneration += 1;
  return latestGameSessionGeneration;
}

export type GameStore = GameStoreState & GameStoreActions;

export type LocalInstallOutcome = "installed" | "superseded";

export interface LocalGameSetup {
  savedResume?: LocalSavedResume;
}

interface LocalInstallAttempt {
  adapter: EngineAdapter;
  setup: LocalGameSetup;
  importing?: boolean;
  recovering?: boolean;
  mayHaveInstalled?: boolean;
  retained?: LocalGameBinding;
  origin?: LocalImportOrigin;
}

interface LocalSavedResume {
  claim: LocalInstallAttempt;
  startupClaim: number;
  admitted: boolean;
  execution?: LocalResumeExecution;
  publishedGameId?: string;
  settleRetirement?: (execution: LocalResumeExecution) => void;
}

type LocalInstallationRetirement =
  | { kind: "ordinary"; adapter: EngineAdapter }
  | { kind: "published"; adapter: EngineAdapter; gameId: string }
  | { kind: "superseded" }
  | { kind: "unpublished"; backend?: {
      ready: Promise<LocalResumeExecution>;
      isCurrent: () => boolean;
      finish: () => void;
    } };

type LocalImportOwner = Pick<GameStoreState, "gameId" | "gameSessionGeneration" | "rewindCount">;
type LocalImportOrigin = LocalImportOwner & { installation: string };

type RejectedLocalImport =
  | { kind: "validation-only" }
  | { kind: "released"; binding: LocalGameBinding }
  | { kind: "surviving"; snapshot: EngineSnapshot }
  | { kind: "unverified"; error: unknown }
  | { kind: "superseded" };

let currentLocalInstall: LocalInstallAttempt | null = null;

type OwnedLocalReceipt = Extract<LocalMutationResult, { kind: "completed" }>;
type TrustedLocalCapture = Extract<LocalCaptureResult, { kind: "captured" }>;
type AcceptedLocalDelivery = { snapshot: EngineSnapshot; batch: LocalDeliveryBatch };
type LocalReplacementSaveOutcome = "applied" | "failed" | "superseded";
type LocalReplacementSaveEvidence =
  | { position: string; kind: "applied" }
  | { position: string; kind: "failed"; error: unknown };

export interface LocalReplacementSave {
  binding: LocalGameBinding;
  position: string;
  checkpoints: PersistedGameState[];
  evidence?: LocalReplacementSaveEvidence;
  outcome: Promise<LocalReplacementSaveOutcome>;
  settle: (outcome: LocalReplacementSaveOutcome) => void;
  ready?: LocalReplacementSaveOutcome;
}

type LocalDelivery = {
  outcome?: LocalMutationResult | "canceled" | "uncertain";
  observed?: boolean;
};

export interface LocalGameBinding {
  readonly retirement: AbortController;
  claim: LocalInstallAttempt;
  adapter: EngineAdapter;
  gameId: string | null;
  generation: number;
  rewindCount: number;
  installation: string;
  position: LocalGamePosition | null;
  lastVerifiedGameNumber: number;
  delivery: LocalDelivery[];
  capture?: { position: string; promise: Promise<TrustedLocalCapture | undefined> };
  deferredCapture?: AcceptedLocalDelivery;
  recoverySavePosition?: string;
  delivered: WeakMap<OwnedLocalReceipt, AcceptedLocalDelivery>;
  refusedDelivery: WeakSet<OwnedLocalReceipt>;
  publicationWaiters: Map<OwnedLocalReceipt, (accepted: boolean) => void>;
  /** Run at the commit boundary, before subscribers, when the store accepts the receipt's pair. */
  publicationAcceptors: Map<OwnedLocalReceipt, (exact: boolean) => void>;
  publicationWakeups: Set<() => void>;
  replacementSave?: LocalReplacementSave;
  trusted?: TrustedLocalCapture;
  producer?: OwnedLocalReceipt;
  pendingCapture?: OwnedLocalReceipt;
  submitted: Set<object>;
  owed: Map<OwnedLocalReceipt, { events: GameEvent[]; logEntries: GameLogEntry[] }>;
  forward?: {
    before: LocalGamePosition;
    onError: (error: unknown) => void;
    settlesMutation?: boolean;
    published?: AcceptedLocalDelivery;
  };
  readingForward: boolean;
  forwardSavedPosition?: string;
  writing?: { position: string; waiting: boolean; resume: () => void };
}

let localBinding: LocalGameBinding | undefined;
// A new verified binding can replace the board, but cannot revive a timed-out installation.
let expiredLocalRecovery: (LocalImportOwner & {
  adapter: EngineAdapter;
  installations: Set<string>;
}) | undefined;

export function retainsLocalGameBinding(binding: LocalGameBinding): boolean {
  const current = useGameStore.getState();
  return localBinding === binding
    && (currentLocalInstall === binding.claim || currentLocalInstall?.retained === binding)
    && current.adapter === binding.adapter && current.gameId === binding.gameId
    && current.gameSessionGeneration === binding.generation
    && current.rewindCount === binding.rewindCount
    && !isAuthorityRemote(current.gameMode);
}

export function isLocalGameBindingCurrent(binding: LocalGameBinding): boolean {
  return currentLocalInstall === binding.claim && retainsLocalGameBinding(binding);
}

export function retainsRecoveryBinding(binding: LocalGameBinding): boolean {
  return retainsLocalGameBinding(binding)
    && (currentLocalInstall === binding.claim || currentLocalInstall?.recovering === true);
}

export function getLocalGameBinding(): LocalGameBinding | undefined {
  return localBinding && isLocalGameBindingCurrent(localBinding) ? localBinding : undefined;
}

export function bindLocalGame(
  adapter: EngineAdapter,
  position: LocalGamePosition | undefined,
  trusted?: TrustedLocalCapture,
): LocalGameBinding | undefined {
  const current = useGameStore.getState();
  const claim = currentLocalInstall;
  if (!position || !claim || claim.adapter !== adapter || current.adapter !== adapter
    || !adapter.mutateLocal || isAuthorityRemote(current.gameMode)) return undefined;
  localBinding = createLocalGameBinding(claim, position, current, trusted);
  return localBinding;
}

/** The events whose sound an answer keeps: what it cast, made or played. */
const ANSWER_CUES: ReadonlySet<GameEvent["type"]> = new Set(["SpellCast", "TokenCreated", "LandPlayed"]);

/**
 * The sounds of an answer given through `dispatch`, which runs no animation: one
 * of each kind. A caller checks that no other presenter on this seat gets the
 * same events.
 */
function playAnsweredCues(events: GameEvent[]): void {
  if (typeof document !== "undefined" && document.hidden) return;
  for (const type of new Set(events.map((event) => event.type))) {
    if (ANSWER_CUES.has(type)) audioManager.playSfx(type);
  }
}

function createLocalGameBinding(
  claim: LocalInstallAttempt,
  position: LocalGamePosition,
  target: Pick<GameStoreState, "gameId" | "gameSessionGeneration" | "rewindCount">,
  trusted?: TrustedLocalCapture,
): LocalGameBinding {
  return {
    retirement: new AbortController(),
    claim, adapter: claim.adapter, gameId: target.gameId, generation: target.gameSessionGeneration,
    rewindCount: target.rewindCount, installation: position.installation, position,
    lastVerifiedGameNumber: position.gameNumber, delivery: [], delivered: new WeakMap(),
    refusedDelivery: new WeakSet(), publicationWaiters: new Map(), publicationAcceptors: new Map(),
    publicationWakeups: new Set(),
    trusted: trusted?.context.position === position.position ? trusted : undefined,
    submitted: new Set(), owed: new Map(), readingForward: false,
  };
}

export function commitLocalGameSnapshot(
  adapter: EngineAdapter,
  snapshot: EngineSnapshot,
  opts: NonNullable<Parameters<GameStoreActions["commitEngineSnapshot"]>[1]>,
  admit?: () => boolean,
  trusted?: TrustedLocalCapture,
  replacementCheckpoints?: PersistedGameState[],
): { accepted: boolean; binding?: LocalGameBinding; replacementSave?: LocalReplacementSave } {
  const current = useGameStore.getState();
  if (admit && !admit()) return { accepted: false };
  const claim = currentLocalInstall;
  const target = { ...current, ...opts.extraState };
  const binding = snapshot.localPosition && claim?.adapter === adapter && target.adapter === adapter
    && adapter.mutateLocal && !isAuthorityRemote(target.gameMode)
    ? createLocalGameBinding(claim, snapshot.localPosition, target, trusted)
    : undefined;
  const position = snapshot.localPosition;
  if (replacementCheckpoints && (!binding || !position?.installation || !position.position)) {
    return { accepted: false };
  }
  const replacementSave = replacementCheckpoints && binding && position
    ? prepareLocalReplacementSave(binding, position, replacementCheckpoints)
    : undefined;
  const accepted = current.commitEngineSnapshot(snapshot, binding ? { ...opts, localInstall: binding } : opts);
  if (replacementSave) {
    if (!accepted) settleLocalReplacementSave(replacementSave, "superseded");
    else wakeLocalReplacementSave(replacementSave.binding);
  }
  return {
    accepted,
    binding: accepted && binding && isLocalGameBindingCurrent(binding) ? binding : undefined,
    replacementSave: accepted ? replacementSave : undefined,
  };
}

function prepareLocalReplacementSave(
  binding: LocalGameBinding, position: LocalGamePosition, checkpoints: PersistedGameState[],
): LocalReplacementSave {
  const { promise, resolve } = Promise.withResolvers<LocalReplacementSaveOutcome>();
  const intent = {
    binding, position: position.position, checkpoints, outcome: promise, settle: resolve,
  };
  binding.replacementSave = intent;
  if (!binding.gameId || !position.resumable) settleLocalReplacementSave(intent, "applied");
  return intent;
}

function settleLocalReplacementSave(intent: LocalReplacementSave, outcome: LocalReplacementSaveOutcome): void {
  if (intent.ready) return;
  intent.ready = outcome;
  intent.settle(outcome);
}

export function releaseLocalReplacementSave(intent: LocalReplacementSave): void {
  if (intent.binding.replacementSave !== intent) return;
  intent.binding.replacementSave = undefined;
  settleLocalReplacementSave(intent, "superseded");
}

export function localReplacementSaveDelivery(intent: LocalReplacementSave): "current" | "retained" | "displaced" {
  const { binding } = intent;
  const position = useGameStore.getState().localPosition;
  if (binding.replacementSave !== intent || !retainsLocalGameBinding(binding)
    || position?.installation !== binding.installation) return "displaced";
  return localPublicationAllowed(binding) ? "current" : "retained";
}

export function retireLocalGameBinding(binding = localBinding): void {
  if (!binding || localBinding !== binding) return;
  binding.retirement.abort();
  binding.deferredCapture = undefined;
  binding.forward = undefined;
  binding.writing = undefined;
  binding.pendingCapture = undefined;
  binding.delivery.length = 0;
  binding.submitted.clear();
  binding.owed.clear();
  if (binding.replacementSave) releaseLocalReplacementSave(binding.replacementSave);
  for (const settle of binding.publicationWaiters.values()) settle(false);
  localBinding = undefined;
  for (const wake of binding.publicationWakeups) wake();
}

function observeLocalPosition(binding: LocalGameBinding, position: LocalGamePosition | null): void {
  const own = position?.installation === binding.installation ? position : null;
  if (!own || own.position !== binding.position?.position) {
    binding.trusted = undefined;
    binding.producer = undefined;
    binding.pendingCapture = undefined;
    binding.writing = undefined;
    binding.forwardSavedPosition = undefined;
    binding.capture = undefined;
    binding.deferredCapture = undefined;
    binding.recoverySavePosition = undefined;
  }
  if (own?.position !== binding.position?.position) binding.position = own;
  if (own) binding.lastVerifiedGameNumber = Math.max(binding.lastVerifiedGameNumber, own.gameNumber);
}

function releaseLocalAttempt(binding: LocalGameBinding): void {
  if (!isLocalGameBindingCurrent(binding) || binding.submitted.size) return;
  const capture = binding.deferredCapture;
  if (capture && localPublicationAllowed(binding)) {
    binding.deferredCapture = undefined;
    const published = useGameStore.getState().localPosition;
    const position = capture.snapshot.localPosition;
    if (position && binding.position?.position === position.position && published?.position === position.position
      && provenLocalDelivery(binding, published, position)) {
      void finishLocalDeliveryCapture(binding, capture.snapshot, capture.batch);
    }
  }
  if (useGameStore.getState().pendingUndoId === null) binding.writing?.resume();
  if (binding.forward) void recoverLocalForward(binding);
  wakeLocalReplacementSave(binding);
}

export function releaseLocalUndoFence(binding: LocalGameBinding | undefined): void {
  if (!binding) return;
  releaseLocalAttempt(binding);
  const receipt = binding.pendingCapture ?? binding.owed.keys().next().value;
  if (receipt) retryLocalMutationRead(binding, receipt);
}

export function wakeLocalRecoveryPublication(binding: LocalGameBinding): void {
  if (localPublicationAllowed(binding)) releaseLocalAttempt(binding);
}

export function discardTimedOutLocalPublication(binding: LocalGameBinding): void {
  if (!retainsRecoveryBinding(binding)) return;
  const installations = expiredLocalRecovery?.adapter === binding.adapter
    ? expiredLocalRecovery.installations : new Set<string>();
  installations.add(binding.installation);
  expiredLocalRecovery = {
    adapter: binding.adapter, gameId: binding.gameId, gameSessionGeneration: binding.generation,
    rewindCount: binding.rewindCount, installations,
  };
  retireLocalGameBinding(binding);
}

/**
 * `onAccepted` runs synchronously, at most once, at the store's commit boundary:
 * when the pair is accepted and before the store is written, so before any
 * subscriber is notified. A caller that records the acceptance there is not
 * overtaken by a boundary a subscriber starts on the new board. `exact` is
 * false when the accepted board is a later receipt's: it covers this receipt's
 * effect but is not the pair this receipt produced.
 */
export function watchLocalMutationPublication(
  binding: LocalGameBinding, receipt: OwnedLocalReceipt, owns: () => boolean, onAccepted?: (exact: boolean) => void,
) {
  const delivered = binding.delivered.get(receipt);
  if (delivered) {
    onAccepted?.(delivered.snapshot.localPosition?.position === receipt.after?.position);
    return { promise: Promise.resolve(true), cancel() {} };
  }
  if (!owns() || binding.refusedDelivery.has(receipt)
    || !binding.delivery.some(({ outcome }) => outcome === receipt)) {
    return { promise: Promise.resolve(false), cancel() {} };
  }
  let settle!: (accepted: boolean) => void;
  const unsubscribe = useGameStore.subscribe(() => {
    if (!owns()) settle(false);
  });
  const promise = new Promise<boolean>((resolve) => {
    settle = (accepted) => {
      unsubscribe();
      binding.publicationWaiters.delete(receipt);
      binding.publicationAcceptors.delete(receipt);
      resolve(accepted);
    };
  });
  binding.publicationWaiters.set(receipt, settle);
  if (onAccepted) binding.publicationAcceptors.set(receipt, onAccepted);
  return { promise, cancel: () => settle(false) };
}

export function localMutationWasPublished(binding: LocalGameBinding, receipt: OwnedLocalReceipt): boolean {
  return binding.delivered.has(receipt);
}

function localPublicationAllowed(binding: LocalGameBinding): boolean {
  const current = useGameStore.getState();
  return isLocalGameBindingCurrent(binding) && current.pendingUndoId === null && !isEngineRecovering(current);
}

export async function waitForLocalPublication(binding: LocalGameBinding): Promise<boolean> {
  while (retainsLocalGameBinding(binding) && !localPublicationAllowed(binding)) {
    await new Promise<void>((resolve) => {
      const wake = () => {
        if (retainsLocalGameBinding(binding) && !localPublicationAllowed(binding)) return;
        unsubscribe();
        binding.publicationWakeups.delete(wake);
        resolve();
      };
      const unsubscribe = useGameStore.subscribe(wake);
      binding.publicationWakeups.add(wake);
    });
  }
  return localPublicationAllowed(binding);
}

export function localMutationSidecars(receipt: OwnedLocalReceipt) {
  const { outcome } = receipt;
  if (outcome.status === "applied") {
    return { events: outcome.result.events, logEntries: outcome.result.log_entries ?? [] };
  }
  if (outcome.status === "contest" && (outcome.result.step === "Updated" || outcome.result.step === "Settled")) {
    return { events: outcome.result.events, logEntries: outcome.result.log_entries };
  }
}

/** Observe resolved transport slots in posting order, independent of caller continuations. */
function observeLocalDeliveries(binding: LocalGameBinding): void {
  for (const entry of binding.delivery) {
    if (entry.observed) continue;
    const receipt = entry.outcome;
    if (!receipt) break;
    entry.observed = true;
    if (receipt === "canceled") continue;
    if (receipt === "uncertain") {
      observeLocalPosition(binding, null);
    } else if (receipt.kind === "completed") {
      const changed = receipt.after?.position !== receipt.before.position;
      observeLocalPosition(binding, receipt.after);
      if (receipt.checkpoint && !changed && receipt.after?.scope === receipt.checkpoint.scope) {
        binding.trusted = { kind: "captured", context: receipt.after, state: receipt.checkpoint.state };
      }
      const sidecars = localMutationSidecars(receipt);
      if (changed && binding.position) {
        if (sidecars) binding.producer = receipt;
        if (sidecars && receipt.pair?.kind === "failed") binding.pendingCapture = receipt;
      }
      if (sidecars && receipt.pair?.kind === "failed") binding.owed.set(receipt, sidecars);
    } else if (receipt.disposition === "stale") {
      observeLocalPosition(binding, receipt.before);
    } else {
      const trusted = binding.trusted;
      observeLocalPosition(binding, null);
      binding.trusted = trusted;
    }
  }
}

export interface LocalMutationWitness {
  sentClaim?: number;
  onPost?: () => void;
}

export async function submitLocalMutation(
  binding: LocalGameBinding,
  command: LocalMutationCommand,
  captureBefore = false,
  expectedPosition?: string,
  witness?: LocalMutationWitness,
): Promise<LocalMutationResult> {
  const attempt: LocalDelivery = {};
  const admit = () => localPublicationAllowed(binding);
  if (!admit()) return { kind: "notApplied", disposition: "stale", before: null };
  const settle = (outcome: NonNullable<LocalDelivery["outcome"]>) => {
    if (!binding.submitted.delete(attempt) || !retainsLocalGameBinding(binding)) return;
    if (outcome === "canceled" && witness) witness.sentClaim = undefined;
    attempt.outcome = outcome;
    observeLocalDeliveries(binding);
    releaseLocalAttempt(binding);
    // A parked live probe waits on physical settlements, not caller promises.
    if (currentLocalInstall?.recovering) useGameStore.setState({});
  };
  return binding.adapter.mutateLocal!({ command, installation: binding.installation, captureBefore, expectedPosition }, {
    admit,
    posted() {
      if (witness) {
        witness.sentClaim = currentEngineClaim();
        witness.onPost?.();
      }
      binding.submitted.add(attempt);
      binding.delivery.push(attempt);
    },
    settled: settle,
    failed: (mayHaveApplied) => settle(mayHaveApplied ? "uncertain" : "canceled"),
  });
}

function isForwardPosition(before: LocalGamePosition, after: LocalGamePosition): boolean {
  return !!before.scope && after.installation === before.installation
    && after.resumable && after.scope !== before.scope && after.gameNumber >= before.gameNumber;
}

export function requestLocalForwardRecovery(
  binding: LocalGameBinding,
  before: LocalGamePosition | undefined,
  onError: (error: unknown) => void,
  settlesMutation = false,
): Promise<void> {
  const position = before ?? useGameStore.getState().localPosition;
  if (!position || position.installation !== binding.installation || !retainsLocalGameBinding(binding)) {
    return Promise.resolve();
  }
  binding.forward ??= { before: position, onError };
  binding.forward.settlesMutation ||= settlesMutation;
  return recoverLocalForward(binding);
}

export function requestLocalMutationPublication(binding: LocalGameBinding, receipt: OwnedLocalReceipt): void {
  if (!retainsLocalGameBinding(binding)) return;
  const accepted = binding.delivered.get(receipt);
  if (accepted) {
    if (!binding.forward?.published && accepted.snapshot.localPosition?.position === binding.position?.position) {
      binding.deferredCapture = accepted;
      releaseLocalAttempt(binding);
    }
    return;
  }
  if (binding.refusedDelivery.has(receipt) || !binding.delivery.some(({ outcome }) => outcome === receipt)) return;
  const sentClaim = currentEngineClaim();
  void requestLocalForwardRecovery(binding, undefined, (error) => {
    void handleOwnedLocalEngineFailure(error, binding, "mutation-readback", false, sentClaim);
  }, true);
}

function refuseLocalDelivery(binding: LocalGameBinding): void {
  binding.forward = undefined;
  for (const { outcome } of binding.delivery) {
    if (typeof outcome !== "object" || outcome.kind !== "completed") continue;
    binding.refusedDelivery.add(outcome);
    binding.publicationWaiters.get(outcome)?.(false);
  }
  wakeLocalReplacementSave(binding);
}

async function recoverLocalForward(binding: LocalGameBinding): Promise<void> {
  const request = binding.forward;
  if (!request || !localPublicationAllowed(binding) || binding.submitted.size || binding.readingForward) return;
  const producer = binding.producer;
  if (!request.settlesMutation && producer?.after && producer.pair?.kind === "read"
    && producer.after.position === binding.position?.position && isForwardPosition(request.before, producer.after)
    && (producer.outcome.status !== "contest" || isForwardPosition(producer.before, producer.after))) {
    // An ordinary exact boundary publication already owns this legacy Undo read.
    binding.forward = undefined;
    return;
  }
  binding.readingForward = true;
  const lastObserved = binding.delivery.at(-1);
  const knownBeforeRead = binding.position;
  try {
    const snapshot = await binding.adapter.getSnapshot();
    if (binding.forward !== request) return;
    const after = snapshot.localPosition;
    if (request.published) {
      if (!localPublicationAllowed(binding)) return;
      binding.forward = undefined;
      if (binding.position?.position === after?.position
        && request.published.snapshot.localPosition?.position === after?.position) {
        void finishLocalDeliveryCapture(binding, request.published.snapshot, request.published.batch);
      }
      return;
    }
    if (!localPublicationAllowed(binding) || binding.submitted.size) return;
    if (!after || after.installation !== binding.installation) {
      refuseLocalDelivery(binding);
      return;
    }
    if (binding.position !== knownBeforeRead && binding.position?.position !== after.position) return;
    const current = useGameStore.getState();
    const batch = provenLocalDelivery(binding, current.localPosition, after);
    if (batch?.count) {
      if (!commitLocalDelivery(binding, snapshot, batch)) refuseLocalDelivery(binding);
      return;
    }
    // Undo and Debug can advance the engine through a command outside the
    // receipt pipeline. Only an empty or demonstrably inert chain permits it.
    if (binding.delivery.some(({ outcome }) => outcome !== "canceled"
      && !(typeof outcome === "object" && outcome.kind === "completed"
        && outcome.before.installation === binding.installation
        && (outcome.before.position === current.localPosition?.position || outcome.before.position === after.position)
        && outcome.before.position === outcome.after?.position && !localMutationSidecars(outcome)))) {
      refuseLocalDelivery(binding);
      return;
    }
    binding.forward = undefined;
    binding.delivery.length = 0;
    if (!current.commitEngineSnapshot(snapshot)) return;
    observeLocalPosition(binding, after);
    if (binding.gameId && binding.forwardSavedPosition !== after.position && isForwardPosition(request.before, after)) {
      binding.forwardSavedPosition = after.position;
      void captureOwnedLocalPosition(binding, after, true, []);
    }
  } catch (error) {
    if (localPublicationAllowed(binding) && binding.forward === request && !binding.submitted.size
      && binding.delivery.at(-1) === lastObserved) {
      refuseLocalDelivery(binding);
      request.onError(error);
    }
  } finally {
    binding.readingForward = false;
    if (binding.forward && (binding.position !== knownBeforeRead || binding.delivery.at(-1) !== lastObserved)) {
      releaseLocalAttempt(binding);
    }
    wakeLocalReplacementSave(binding);
  }
}

function reportLocalSaveFailure(error: unknown): void {
  console.warn("[local game save] Could not retain the current game", error);
  useAppNotificationStore.getState().showNotification({
    title: i18n.t("game:gameProvider.toasts.localSaveFailed"),
    description: "",
  });
}

function pendingLocalReplacementSave(binding: LocalGameBinding): LocalReplacementSave | undefined {
  const intent = binding.replacementSave;
  return intent && !intent.ready ? intent : undefined;
}

function wakeLocalReplacementSave(binding: LocalGameBinding): void {
  const intent = pendingLocalReplacementSave(binding);
  if (!intent || localReplacementSaveDelivery(intent) !== "current" || binding.submitted.size || binding.forward) return;
  const position = binding.position;
  const published = useGameStore.getState().localPosition;
  if (binding.delivery.some(({ outcome }) => typeof outcome === "object" && outcome.kind === "completed"
    && outcome.before.position !== outcome.after?.position && !binding.refusedDelivery.has(outcome))) return;
  const finish = (outcome: "applied" | "failed", error?: unknown) => {
    settleLocalReplacementSave(intent, outcome);
    if (outcome === "failed") reportLocalSaveFailure(error);
  };
  if (!position?.resumable || position.position !== published?.position || position.position !== intent.position) {
    finish("failed", new Error("Local replacement save has no eligible published position"));
  } else if (intent.evidence?.position === position.position) {
    const { evidence } = intent;
    finish(evidence.kind, evidence.kind === "failed" ? evidence.error : undefined);
  } else if (binding.capture?.position !== position.position) {
    const promise = captureOwnedLocalPosition(binding, position, true);
    binding.capture = { position: position.position, promise };
  }
}

export async function captureOwnedLocalPosition(
  binding: LocalGameBinding,
  position: LocalGamePosition,
  save: boolean | "ordinary",
  pruned?: PersistedGameState[] | ((capture: TrustedLocalCapture) => PersistedGameState[]),
  existing?: TrustedLocalCapture,
  awaitWrite = false,
  canPersist: () => boolean = () => true,
): Promise<TrustedLocalCapture | undefined> {
  const replacement = save ? pendingLocalReplacementSave(binding) : undefined;
  const ownsPosition = () => retainsLocalGameBinding(binding)
    && binding.position?.position === position.position;
  const recordReplacement = (evidence: LocalReplacementSaveEvidence) => {
    if (replacement && binding.replacementSave === replacement && ownsPosition()) {
      replacement.evidence = evidence;
      wakeLocalReplacementSave(binding);
    }
  };
  if (!ownsPosition() || !position.resumable) return undefined;
  let captured: LocalCaptureResult | undefined;
  try {
    captured = existing ?? await binding.adapter.captureLocalCheckpoint?.(position.position);
    if (!ownsPosition()) return undefined;
    if (captured?.kind === "stale") {
      if (replacement) {
        recordReplacement({ position: position.position, kind: "failed", error: new Error("Local replacement capture is stale") });
      } else observeLocalPosition(binding, null);
      return undefined;
    }
    if (captured?.kind !== "captured" || captured.context.position !== position.position
      || captured.context.installation !== binding.installation) {
      throw new Error("Local save capture has no matching position");
    }
    binding.trusted = captured;
    if (save && binding.gameId) {
      const gameId = binding.gameId;
      const state = save === "ordinary" && !replacement ? captured.json ?? captured.state : captured.state;
      const prunedCheckpoints = typeof pruned === "function" ? pruned(captured) : pruned;
      const writer = { position: position.position, waiting: false, resume };
      const canWrite = () => ownsPosition() && binding.writing === writer
        && (!replacement || (replacement === pendingLocalReplacementSave(binding)
          && replacement.position === position.position
          && useGameStore.getState().localPosition?.position === position.position))
        && !binding.submitted.size && canPersist() && (localPublicationAllowed(binding)
          || (binding.recoverySavePosition === position.position && isLocalGameBindingCurrent(binding)));
      function resume() {
        if (!writer.waiting || !canWrite()) return;
        writer.waiting = false;
        void write();
      }
      async function write() {
        const ownsWrite = () => {
          if (ownsPosition() && binding.writing === writer && !canWrite()) writer.waiting = true;
          return canWrite();
        };
        try {
          if (!ownsWrite()) return;
          // Publication can advance the replacement's checkpoint ring while this writer is parked.
          const checkpoints = prunedCheckpoints ?? replacement?.checkpoints;
          const saved = await saveOwnedLocalGame(gameId, state, ownsWrite, checkpoints, binding.retirement.signal);
          if (binding.writing === writer && !writer.waiting) {
            recordReplacement(saved
              ? { position: position.position, kind: "applied" }
              : { position: position.position, kind: "failed", error: new Error("Local replacement write was refused") });
          }
        } catch (error) {
          if (replacement && binding.writing === writer) {
            recordReplacement({ position: position.position, kind: "failed", error });
          } else if (canWrite()) reportLocalSaveFailure(error);
        } finally {
          if (!writer.waiting && binding.writing === writer) binding.writing = undefined;
          else if (writer.waiting) resume();
        }
      }
      binding.writing = writer;
      if (awaitWrite) await write();
      else void write();
    }
    return captured;
  } catch (error) {
    if (replacement) {
      recordReplacement({ position: position.position, kind: "failed", error });
    } else if (save && ownsPosition()) {
      void waitForLocalPublication(binding).then((allowed) => {
        if (allowed && ownsPosition()) reportLocalSaveFailure(error);
      });
    }
    return undefined;
  }
}

interface LocalDeliveryBatch {
  count: number;
  receipts: OwnedLocalReceipt[];
  crossedBoundary: boolean;
}

/** A read can finish delivery only through exact engine-reported positions. */
function provenLocalDelivery(
  binding: LocalGameBinding, published: LocalGamePosition | undefined, position: LocalGamePosition,
): LocalDeliveryBatch | undefined {
  if (!published || published.installation !== binding.installation
    || position.installation !== binding.installation) return;
  let at = published;
  const batch: LocalDeliveryBatch = { count: 0, receipts: [], crossedBoundary: false };
  for (const { outcome } of binding.delivery) {
    if (!outcome || outcome === "uncertain") return;
    if (outcome !== "canceled") {
      if (outcome.kind === "notApplied") {
        if (outcome.disposition !== "stale" || outcome.before?.position !== at.position
          || outcome.before.installation !== binding.installation) return;
      } else {
        const { before, after } = outcome;
        if (before.position !== at.position || before.installation !== binding.installation
          || after?.installation !== binding.installation) return;
        batch.crossedBoundary ||= before.scope !== after.scope || before.gameNumber !== after.gameNumber;
        batch.receipts.push(outcome);
        at = after;
      }
    }
    batch.count++;
  }
  return at.position === position.position ? batch : undefined;
}

export async function captureLocalMutation(
  binding: LocalGameBinding,
  receipt: OwnedLocalReceipt,
): Promise<TrustedLocalCapture | undefined> {
  const after = receipt.after;
  if (!after || binding.position?.position !== after.position) return;
  const published = useGameStore.getState().localPosition;
  const batch = binding.delivered.get(receipt)?.batch ?? provenLocalDelivery(binding, published, after);
  if (!batch || !batch.receipts.includes(receipt) || binding.submitted.size) return;
  return captureLocalDelivery(binding, after, batch);
}

function captureLocalDelivery(
  binding: LocalGameBinding, after: LocalGamePosition, batch: LocalDeliveryBatch,
): Promise<TrustedLocalCapture | undefined> | undefined {
  const turn = !!after.scope && batch.receipts.some((receipt) =>
    receipt.after?.scope === after.scope && receipt.after.gameNumber === after.gameNumber
    && localMutationSidecars(receipt)?.events.some(
      (event) => event.type === "TurnStarted" && event.data.turn_number === after.turnNumber,
    ));
  const save = !!binding.gameId && (!!pendingLocalReplacementSave(binding) || batch.receipts.some((receipt) =>
    receipt.after && localMutationSidecars(receipt) && receipt.before.position !== receipt.after.position
    && (receipt.outcome.status !== "contest" || isForwardPosition(receipt.before, receipt.after))));
  if (!turn && !save) return;
  if (binding.capture?.position === after.position) return turn ? binding.capture.promise : undefined;
  const checkpoints = turn
    ? (captured: TrustedLocalCapture) => [
      ...useGameStore.getState().turnCheckpoints.filter(({ scope }) => scope === after.scope).map(({ state }) => state),
      captured.state,
    ].slice(-MAX_UNDO_HISTORY)
    : batch.crossedBoundary ? [] : undefined;
  // The original decision already covers this batch's ring intent. Any
  // additional posted slots must also prove a tail at this exact position.
  const canPersist = () => !!provenLocalDelivery(binding, useGameStore.getState().localPosition, after);
  const intent = save && !turn && !batch.crossedBoundary ? "ordinary" : save;
  const promise = captureOwnedLocalPosition(binding, after, intent, checkpoints, undefined, false, canPersist);
  binding.capture = { position: after.position, promise };
  if (turn) return promise;
}

function finishLocalDeliveryCapture(
  binding: LocalGameBinding, snapshot: EngineSnapshot, batch: LocalDeliveryBatch,
  turnCheckpoint?: TrustedLocalCapture,
): Promise<void> | undefined {
  const position = snapshot.localPosition;
  if (!position || turnCheckpoint || binding.position?.position !== position.position) return;
  return captureLocalDelivery(binding, position, batch)?.then((turn) => {
    const current = useGameStore.getState();
    if (turn && retainsLocalGameBinding(binding) && binding.position?.position === position.position
      && current.localPosition?.position === position.position
      && !current.turnCheckpoints.some(({ state }) => state === turn.state)) {
      current.commitEngineSnapshot(snapshot, { turnCheckpoint: turn });
    }
  });
}

function commitLocalDelivery(
  binding: LocalGameBinding, snapshot: EngineSnapshot, batch: LocalDeliveryBatch,
  turnCheckpoint?: TrustedLocalCapture,
  localRecovery?: LocalInstallAttempt,
  presentationReceipt?: OwnedLocalReceipt,
): boolean {
  if (snapshot.seq < useGameStore.getState().lastCommittedSeq || !retainsLocalGameBinding(binding)) return false;
  return useGameStore.getState().commitEngineSnapshot(snapshot, {
    localDelivery: { binding, batch },
    presentedEvents: presentationReceipt && batch.receipts.includes(presentationReceipt)
      && presentationReceipt.after?.position === snapshot.localPosition?.position
      ? localMutationSidecars(presentationReceipt)?.events : undefined,
    turnCheckpoint, localRecovery,
    extraState: { restoredStackAutomation: null },
  });
}

export function publishLocalMutation(
  binding: LocalGameBinding,
  receipt: OwnedLocalReceipt,
  snapshot: EngineSnapshot,
  turnCheckpoint?: TrustedLocalCapture,
  present = false,
): boolean {
  if (binding.delivered.has(receipt)) {
    requestLocalMutationPublication(binding, receipt);
    return true;
  }
  const position = snapshot.localPosition;
  if (localPublicationAllowed(binding) && position?.installation === binding.installation
    && binding.delivery.some(({ outcome }) => outcome === receipt)) {
    const batch = provenLocalDelivery(binding, useGameStore.getState().localPosition, position);
    if (batch && commitLocalDelivery(binding, snapshot, batch, turnCheckpoint, undefined, present ? receipt : undefined)) return true;
  }
  requestLocalMutationPublication(binding, receipt);
  return false;
}

export function retryLocalMutationRead(binding: LocalGameBinding, receipt: OwnedLocalReceipt): void {
  requestLocalMutationPublication(binding, receipt);
}

export function localMutationRejection(receipt: LocalMutationResult): AdapterError | undefined {
  if (receipt.kind === "notApplied") {
    return new AdapterError(
      receipt.disposition === "lost" ? AdapterErrorCode.STATE_LOST : AdapterErrorCode.STALE_ACTION,
      receipt.disposition === "lost" ? "The local engine state was lost" : "The local engine position has changed",
      false,
    );
  }
  if (receipt.outcome.status === "rejected") return actionRejectionError(receipt.outcome.rejection);
}


type RetryProof = {
  source: TrustedLocalCapture;
  oldPosition: LocalGamePosition;
  newPosition: LocalGamePosition;
};

export type LocalGameRecovery =
  | { kind: "current" | "installed"; binding: LocalGameBinding; snapshot: EngineSnapshot; retryProof?: RetryProof }
  | { kind: "superseded" | "failed" | "refused" };

function readLocalResumePreferences(): LocalResumePreferences {
  const { priorityPassingMode, phaseStops } = usePreferencesStore.getState();
  return { priorityPassingMode, phaseStops };
}

interface LocalRecoveryAdmission {
  admit: () => boolean;
  beforeCommit: () => void;
  gameNumber: number;
}

function waitForPhysicalSettlements(binding: LocalGameBinding, admit: () => boolean): Promise<void> {
  if (!binding.submitted.size || !admit()) return Promise.resolve();
  return new Promise((resolve) => {
    const unsubscribe = useGameStore.subscribe(() => {
      if (binding.submitted.size && admit()) return;
      unsubscribe();
      resolve();
    });
  });
}

export async function recoverLocalGame(
  binding: LocalGameBinding,
  flight: LocalRecoveryAdmission,
): Promise<LocalGameRecovery> {
  if (!isLocalGameBindingCurrent(binding)) return { kind: "superseded" };
  if (useGameStore.getState().pendingUndoId !== null || !binding.adapter.resumeLocalGame) return { kind: "failed" };
  const source = useGameStore.getState();
  const trusted = !binding.submitted.size && binding.trusted
    && binding.trusted.context.gameNumber === flight.gameNumber
    && (!binding.position || binding.trusted.context.position === binding.position.position)
    ? binding.trusted : undefined;
  const claim: LocalInstallAttempt = {
    adapter: binding.adapter, setup: binding.claim.setup, retained: binding, recovering: true,
  };
  currentLocalInstall = claim;
  const admit = () => flight.admit() && currentLocalInstall === claim && retainsLocalGameBinding(binding)
    && useGameStore.getState().pendingUndoId === null;
  const release = () => {
    if (currentLocalInstall === claim && localBinding === binding) {
      currentLocalInstall = binding.claim;
      useGameStore.setState({});
    }
  };
  const resume = binding.adapter.resumeLocalGame.bind(binding.adapter);
  const install = (seed: PersistedGameState | null, ring: readonly PersistedGameState[]) => resume(
    seed, ring, () => {
      if (!admit()) return false;
      if (seed) claim.mayHaveInstalled = true;
      return true;
    },
    { installation: binding.installation }, readLocalResumePreferences,
  );

  try {
    let ring = source.turnCheckpoints.filter(({ scope }) => scope === trusted?.context.scope).map(({ state }) => state);
    let outcome = await install(trusted?.state ?? null, ring);
    if (!admit() || outcome.kind === "superseded") return { kind: "superseded" };
    if (outcome.kind === "failed" && !trusted && binding.gameId) {
      const gameId = binding.gameId;
      const compatible = (saved: PersistedGameState | null | undefined): saved is PersistedGameState =>
        !!saved && (persistedGameStateView(saved).game_number ?? 1) === flight.gameNumber;
      const saved = await loadGameForRecovery(gameId);
      if (!admit()) return { kind: "superseded" };
      ring = await loadCheckpoints(gameId);
      if (!admit()) return { kind: "superseded" };
      const seed = compatible(saved) ? saved : [...ring].reverse().find(compatible);
      if (!seed) return { kind: "failed" };
      outcome = await install(seed, ring);
      if (!admit() || outcome.kind === "superseded") return { kind: "superseded" };
    }
    if (outcome.kind === "failed") return { kind: "failed" };
    if (outcome.kind === "current") {
      await waitForPhysicalSettlements(binding, admit);
      if (!admit()) return { kind: "superseded" };
      let { snapshot } = outcome;
      if (binding.delivery.length && binding.position
        && binding.position.position !== snapshot.localPosition?.position) {
        snapshot = await binding.adapter.getSnapshot();
        if (!admit()) return { kind: "superseded" };
      }
      const position = snapshot.localPosition;
      if (!position || position.installation !== binding.installation) {
        retireLocalGameBinding(binding);
        return { kind: "failed" };
      }
      const published = useGameStore.getState().localPosition;
      const batch = provenLocalDelivery(binding, published, position);
      if (binding.delivery.length && !batch) {
        retireLocalGameBinding(binding);
        return { kind: "failed" };
      }
      if (snapshot.seq < useGameStore.getState().lastCommittedSeq && published?.position !== position.position) {
        retireLocalGameBinding(binding);
        return { kind: "refused" };
      }
      observeLocalPosition(binding, position);
      if (batch?.count) {
        if (!commitLocalDelivery(binding, snapshot, batch, undefined, claim)) return { kind: "refused" };
      } else if (snapshot.seq >= useGameStore.getState().lastCommittedSeq
        && !useGameStore.getState().commitEngineSnapshot(snapshot, { localRecovery: claim })) return { kind: "refused" };
      binding.recoverySavePosition = position.position;
      release();
      if (batch?.count) {
        await finishLocalDeliveryCapture(binding, snapshot, batch);
      } else if (published && isForwardPosition(published, position)) {
        void captureOwnedLocalPosition(binding, position, true, []);
      }
      return { kind: "current", binding, snapshot };
    }
    const { snapshot, presentation, persistence, eligible, positionUnchanged } = outcome.result;
    const position = snapshot.localPosition;
    if (!position || position.gameNumber !== flight.gameNumber) {
      retireLocalGameBinding(binding);
      return { kind: "failed" };
    }
    const checkpoints = position.scope
      ? eligible.map((index) => ({ state: ring[index], scope: position.scope! }))
      : [];
    const captured = persistence.kind === "captured"
      ? { kind: "captured" as const, state: persistence.captured, context: position }
      : undefined;
    flight.beforeCommit();
    if (!admit()) return { kind: "superseded" };
    const { binding: successor } = commitLocalGameSnapshot(binding.adapter, snapshot, {
      extraState: {
        gameSessionGeneration: nextGameSessionGeneration(), stateHistory: [], turnCheckpoints: checkpoints,
        rewindTargets: [], events: [], eventHistory: [], restoredStackAutomation: presentation,
        logHistory: presentation.logEntries.map((entry, seq) => ({ ...entry, seq })),
        nextLogSeq: presentation.logEntries.length,
      },
    }, admit, captured);
    if (!successor) {
      retireLocalGameBinding(binding);
      return { kind: "refused" };
    }
    if (captured) {
      const pruned = checkpoints.length !== source.turnCheckpoints.length
        || checkpoints.some(({ state }, index) => state !== source.turnCheckpoints[index]?.state)
        ? checkpoints.map(({ state }) => state)
        : undefined;
      void captureOwnedLocalPosition(successor, position, true, pruned, captured);
    } else if (persistence.kind === "failed") reportLocalSaveFailure(persistence.message);
    return {
      kind: "installed", binding: successor, snapshot,
      retryProof: positionUnchanged && trusted && trusted.context.turnNumber === position.turnNumber
        ? { source: trusted, oldPosition: trusted.context, newPosition: position } : undefined,
    };
  } catch (error) {
    if (!admit()) return { kind: "superseded" };
    console.warn("[local game] Could not recover the current position", error);
    return { kind: "failed" };
  } finally {
    release();
    if (flight.admit()) releaseLocalAttempt(binding);
  }
}

function beginLocalInstallation(adapter: EngineAdapter, setup?: LocalGameSetup): LocalInstallAttempt {
  const previousSetup = currentLocalInstall?.adapter === adapter ? currentLocalInstall.setup : undefined;
  const attempt = { adapter, setup: setup ?? previousSetup ?? {} };
  retireLocalGameBinding();
  if (setup) setup.savedResume = undefined;
  currentLocalInstall = attempt;
  return attempt;
}

export function claimLocalInstallation(adapter: EngineAdapter, setup?: LocalGameSetup): () => boolean {
  const attempt = beginLocalInstallation(adapter, setup);
  return () => currentLocalInstall === attempt;
}

/** Keep the original published owner suspended across competing explicit imports. */
export function claimLocalImport(adapter: EngineAdapter) {
  const previous = currentLocalInstall;
  const owner = useGameStore.getState();
  if (previous?.adapter !== adapter || owner.adapter !== adapter
    || !adapter.mutateLocal || isAuthorityRemote(owner.gameMode)) {
    return undefined;
  }
  const sameOwner = (candidate: LocalImportOwner) => candidate.gameId === owner.gameId
    && candidate.gameSessionGeneration === owner.gameSessionGeneration && candidate.rewindCount === owner.rewindCount;
  const inherited = previous.importing && previous.origin && sameOwner(previous.origin) ? previous.origin : undefined;
  const source = previous.importing || previous.recovering ? previous.retained : getLocalGameBinding();
  const retained = source && retainsLocalGameBinding(source) ? source : undefined;
  const origin = inherited ?? (retained && {
    gameId: retained.gameId, gameSessionGeneration: retained.generation,
    rewindCount: retained.rewindCount, installation: retained.installation,
  });
  if (!retained) retireLocalGameBinding();
  const mayHaveInstalledRecovery = (previous.recovering || previous.importing) && previous.mayHaveInstalled;
  const attempt: LocalInstallAttempt = {
    adapter, setup: previous.setup, importing: true, retained, origin, mayHaveInstalled: mayHaveInstalledRecovery,
  };
  currentLocalInstall = attempt;
  const admit = () => {
    const current = useGameStore.getState();
    return currentLocalInstall === attempt && current.adapter === adapter && sameOwner(current)
      && !isAuthorityRemote(current.gameMode) && (!attempt.retained || retainsLocalGameBinding(attempt.retained));
  };
  const accept = () => {
    if (!admit()) return;
    const binding = attempt.retained;
    attempt.retained = undefined;
    if (binding) retireLocalGameBinding(binding);
    // Wake continuations even if the accepted installation's pair cannot be read.
    useGameStore.setState({});
  };

  let predecessorFailure: unknown;
  async function observePredecessor(): Promise<LocalGamePosition | undefined> {
    if (!inherited || mayHaveInstalledRecovery) return undefined;
    // Earlier restores that passed admission are ahead of these reads on the same backend.
    for (let read = 0; read < 2; read++) {
      if (!admit()) return undefined;
      let snapshot: EngineSnapshot;
      try {
        snapshot = await adapter.getSnapshot();
      } catch (error) {
        if (!admit()) return undefined;
        if (!isEnginePanic(predecessorFailure)) predecessorFailure = error;
        continue;
      }
      if (!admit()) return undefined;
      const position = snapshot.localPosition;
      if (!position?.installation || !position.position) continue;
      return position.installation === inherited.installation ? undefined : position;
    }
  }

  const unverified = (error: unknown): RejectedLocalImport => {
    attempt.origin = undefined;
    accept();
    return { kind: "unverified", error: error ?? new Error("Rejected import snapshot has no verified local position") };
  };

  return {
    admit,
    accept,
    observePredecessor: inherited ? observePredecessor : undefined,
    async reject(predecessor: LocalGamePosition | undefined): Promise<RejectedLocalImport> {
      if (!admit()) return { kind: "superseded" };
      const binding = attempt.retained;
      if (!binding && !predecessor) {
        return inherited ? unverified(predecessorFailure) : { kind: "validation-only" };
      }

      let failure: unknown = new Error("Rejected import snapshot has no verified local position");
      for (let read = 0; read < 2; read++) {
        if (!admit()) return { kind: "superseded" };
        const expected = binding?.position;
        let snapshot: EngineSnapshot;
        try {
          snapshot = await adapter.getSnapshot();
        } catch (error) {
          if (!admit()) return { kind: "superseded" };
          if (binding && isStateLostError(error) && !mayHaveInstalledRecovery
            && (previous.recovering || binding.position === null)) {
            const trusted = binding.trusted;
            observeLocalPosition(binding, null);
            binding.trusted = trusted;
            attempt.retained = undefined;
            currentLocalInstall = binding.claim;
            useGameStore.setState({});
            return { kind: "released", binding };
          }
          if (!isEnginePanic(failure)) failure = error;
          continue;
        }
        if (!admit()) return { kind: "superseded" };
        const position = snapshot.localPosition;
        if (!position?.installation || !position.position) continue;
        if (binding && position.installation === binding.installation) {
          const isLaterReceipt = binding.position !== expected && binding.position?.position !== position.position;
          const advanced = !isLaterReceipt && useGameStore.getState().localPosition?.position !== position.position;
          if (!isLaterReceipt) observeLocalPosition(binding, position);
          attempt.retained = undefined;
          currentLocalInstall = binding.claim;
          if (!isLaterReceipt && localPublicationAllowed(binding) && (advanced || binding.owed.size)) {
            const batch = provenLocalDelivery(binding, useGameStore.getState().localPosition, position);
            if (batch?.count) commitLocalDelivery(binding, snapshot, batch);
            else if (!binding.delivery.length) useGameStore.getState().commitEngineSnapshot(snapshot);
          } else {
            useGameStore.setState({});
          }
          releaseLocalUndoFence(binding);
          return { kind: "released", binding };
        }
        if (predecessor && position.installation === predecessor.installation && position.position === predecessor.position) {
          accept();
          return { kind: "surviving", snapshot };
        }
      }
      return unverified(failure);
    },
  };
}

/** Invalidate only this setup, including a command waiting before publication. */
export function retireLocalInstallation(setup: LocalGameSetup): LocalInstallationRetirement | undefined {
  const resume = setup.savedResume;
  if (resume && resume.publishedGameId === undefined) {
    if (currentLocalInstall !== resume.claim) return { kind: "unpublished" };
    currentLocalInstall = null;
    if (resume.execution ? resume.execution.kind !== "installed" : !resume.admitted) {
      return { kind: "unpublished" };
    }
    const ready = resume.execution
      ? Promise.resolve(resume.execution)
      : new Promise<LocalResumeExecution>((resolve) => { resume.settleRetirement = resolve; });
    const isCurrent = () => setup.savedResume === resume && currentLocalInstall === null
      && currentEngineClaim() === resume.startupClaim;
    return { kind: "unpublished", backend: {
      ready, isCurrent,
      finish: () => { if (isCurrent()) setup.savedResume = undefined; },
    } };
  }
  if (currentLocalInstall?.setup !== setup) return resume ? { kind: "superseded" } : undefined;
  const { adapter } = currentLocalInstall;
  currentLocalInstall = null;
  retireLocalGameBinding();
  if (expiredLocalRecovery?.adapter === adapter) expiredLocalRecovery = undefined;
  return resume?.publishedGameId === undefined
    ? { kind: "ordinary", adapter }
    : { kind: "published", adapter, gameId: resume.publishedGameId };
}

export function hasLocalInstallation(): boolean {
  return currentLocalInstall !== null;
}

export async function capturePlayableCheckpoint(adapter: EngineAdapter): Promise<LocalCheckpoint | undefined> {
  const capture = await adapter.captureLocalCheckpoint?.();
  if (capture?.kind === "captured" && capture.context.scope) {
    return { state: capture.state, scope: capture.context.scope };
  }
}

/**
 * Whether this client holds a checkpoint it may restore: it owns the engine
 * state, the ring is non-empty, and the game is unfinished. Once the game has
 * ended (CR 104.1) it is not rewound, following the engine, which refuses a
 * takeback (`game/takeback.rs`) and an undo (`undo_to_checkpoint`) after the
 * game has ended. The Undo affordance and `canUndo` both read this.
 */
export function hasUndoableHistory(
  store: Pick<GameStore, "adapter" | "gameMode" | "stateHistory" | "localPosition">,
): boolean {
  const checkpoint = store.stateHistory[store.stateHistory.length - 1];
  return (
    !isAuthorityRemote(store.gameMode)
    && store.adapter?.undoToCheckpoint !== undefined
    && !!checkpoint?.scope
    && checkpoint.scope === store.localPosition?.scope
  );
}

export function canUndo(
  store: GameStore,
): store is GameStore & { adapter: EngineAdapter & Required<Pick<EngineAdapter, "undoToCheckpoint">> } {
  return (
    store.adapter?.undoToCheckpoint !== undefined
    && store.pendingUndoId === null
    && !isEngineRecovering(store)
    && hasUndoableHistory(store)
  );
}

/** Install current local priority preferences before allowing a saved shortcut
 * to take its first window. Do not publish an actionable board during setup. */
export async function resumeWithGameplayPreferences(
  adapter: EngineAdapter,
  /** Asked before every send: false stops the helper, which then resumes nothing. */
  stillOwnsEngine: () => boolean = () => true,
) {
  if (!adapter.resumeRestoredGameState) return null;
  const restored = await adapter.getSnapshot();
  if (!stillOwnsEngine()) return null;
  // Local game loading can precede publication of the new mode/seat.
  const actor = PLAYER_ID;
  let installedMode = restored.state.priority_passing_modes?.[actor] ?? "Standard";
  let installedStops = restored.state.phase_stops?.[actor] ?? [];
  // A refused preference must not fail the load or the recovery: the restored
  // game is intact and the normal preference sync retries once it is live.
  try {
    for (;;) {
      if (!stillOwnsEngine()) return null;
      // The saved base mode goes in first: with a saved Full Control, a restored
      // Resolve All session must not pass for a player who holds priority on
      // purpose. A live Auto-pass the game holds stays; the preference is only
      // the base mode it gives way to.
      const { priorityPassingMode, phaseStops } = usePreferencesStore.getState();
      if (installedMode !== "AutoPass" && installedMode !== priorityPassingMode) {
        await adapter.submitAction({ type: "SetPriorityPassingMode", data: { mode: priorityPassingMode } }, actor);
        installedMode = priorityPassingMode;
      } else if (installedStops.length !== phaseStops.length || installedStops.some((s, i) =>
        s.phase !== phaseStops[i].phase || s.scope !== phaseStops[i].scope)) {
        await adapter.submitAction({ type: "SetPhaseStops", data: { stops: phaseStops } }, actor);
        installedStops = phaseStops;
      } else {
        break;
      }
    }
  } catch (err) {
    console.warn("[preferences] could not install gameplay preferences before resuming", err);
  }
  // A session replaced while a preference was sent must not run this game's
  // saved automation on the engine.
  if (!stillOwnsEngine()) return null;
  return adapter.resumeRestoredGameState();
}

/**
 * Seed the store from a server-authoritative adapter whose `initialize()` has
 * already produced the current game state (resumed P2P host, or a reconnected
 * native solo game). These games have no client-side undo history and no local
 * checkpoints â€” the server owns the state â€” so `stateHistory`/`turnCheckpoints`
 * stay empty. Shared by `resumeP2PHost` and `resumeNativeSolo`.
 */
async function seedResumedServerGame(
  get: () => GameStore,
  gameId: string,
  adapter: EngineAdapter,
): Promise<void> {
  // Reset stack-pacing throughput â€” resuming may load a different game than the
  // one just played; stale churn must not carry across.
  resetStackThroughput();
  claimEngine();
  const held = priorityModeAtLoadStart();
  await adapter.initialize();
  const resumed = await adapter.resumeRestoredGameState?.() ?? null;
  // P2P host initialization completes its persisted automation before a guest
  // reconnects. Consume that exact pair rather than making a second read.
  const snapshot = resumed?.snapshot ?? await adapter.getSnapshot();
  const accepted = get().commitEngineSnapshot(snapshot, {
    extraState: {
      gameId,
      adapter,
      gameSessionGeneration: nextGameSessionGeneration(),
      events: [],
      eventHistory: [],
      logHistory: [],
      nextLogSeq: 0,
      stateHistory: [],
      turnCheckpoints: [],
      rewindTargets: [],
      restoredStackAutomation: resumed?.presentation ?? null,
    },
  });
  if (accepted) adoptLoadedReturnMode(snapshot.state, getPlayerId(), held);
}

const initialState: GameStoreState = {
  gameId: null,
  gameMode: null,
  engineMode: null,
  nativeEngineFallbackReason: null,
  gameState: null,
  events: [],
  announcedEvents: null,
  eventsPresented: false,
  eventHistory: [],
  logHistory: [],
  nextLogSeq: 0,
  adapter: null,
  gameSessionGeneration: nextGameSessionGeneration(),
  waitingFor: null,
  legalActions: [],
  autoPassRecommended: false,
  endContinuousEffectOffers: [],
  manaPaymentShortcutActions: [],
  spellCosts: {},
  legalActionsByObject: {},
  activationBlockReasons: {},
  stuckDiagnostic: null,
  viewerInteraction: null,
  stateHistory: [],
  pendingUndoId: null,
  engineRecoverySession: null,
  engineRecoveryClaim: null,
  rewindCount: 0,
  previewRetryCount: 0,
  priorityModeRequest: null,
  priorityPick: null,
  turnCheckpoints: [],
  localPosition: undefined,
  rewindTargets: [],
  lobbyProgress: null,
  restoredStackAutomation: null,
  startingContest: null,
  aiSeatIds: [],
  lastCommittedSeq: 0,
  engineCommitEpoch: 0,
  presentedEvents: null,
  manaPaymentPreviewSourceIds: [],
};

export const useGameStore = create<GameStore>()(
  subscribeWithSelector((set, get) => ({
    ...initialState,

    commitEngineSnapshot: (snapshot, opts) => {
      // Decide the gate BEFORE `set`, so the updater stays a pure reducer.
      // Safe: `get()` â†’ `set()` runs synchronously with no `await` between, so
      // no other commit can land in the window.
      const previous = get();
      const installation = opts?.localInstall;
      if (installation && installation.claim !== currentLocalInstall) return false;
      const resume = opts?.localResume;
      if (resume && (currentLocalInstall !== resume.claim || resume.claim.setup.savedResume !== resume)) return false;
      const position = snapshot.localPosition;
      const expired = expiredLocalRecovery;
      if (expired && expired.adapter === (installation?.adapter ?? previous.adapter)
        && !isAuthorityRemote(previous.gameMode)) {
        if (position && expired.installations.has(position.installation)) return false;
        if (!installation && previous.gameId === expired.gameId
          && previous.gameSessionGeneration === expired.gameSessionGeneration && previous.rewindCount === expired.rewindCount
          && (!localBinding || !retainsLocalGameBinding(localBinding)
            || position?.installation !== localBinding.installation)) return false;
      }
      if (currentLocalInstall?.importing && currentLocalInstall.adapter === previous.adapter && !installation) return false;
      const recovering = currentLocalInstall?.recovering && currentLocalInstall.adapter === previous.adapter;
      if (recovering && !installation && opts?.localRecovery !== currentLocalInstall) return false;
      const accepted = snapshot.seq >= previous.lastCommittedSeq;
      const binding = opts?.localDelivery?.binding ?? getLocalGameBinding();
      const batch = opts?.localDelivery?.batch ?? (accepted && binding && position && localPublicationAllowed(binding)
        ? provenLocalDelivery(binding, previous.localPosition, position)
        : undefined);
      if (opts?.localDelivery && (!accepted || !binding || !retainsLocalGameBinding(binding))) return false;
      if (!installation && binding?.delivery.length && !batch && position?.installation === binding.installation
        && position.position !== previous.localPosition?.position) return false;

      const live = accepted ? snapshot.localPosition : previous.localPosition;
      const retired = accepted && (previous.localPosition?.scope !== live?.scope
        || previous.localPosition?.gameNumber !== live?.gameNumber);
      const checkpoints: { checkpoint: LocalCheckpoint; logOffset: number }[] = [];
      const events: GameEvent[] = [];
      const logs: GameLogEntry[] = [];
      const pendingRead = batch?.count && !opts?.localDelivery && binding?.readingForward ? binding.forward : undefined;
      let ownsCapture = !!opts?.localDelivery || !!binding?.forward
        || batch?.receipts.at(-1)?.pair?.kind !== "read";
      if (batch?.count && binding) {
        const replacement = pendingLocalReplacementSave(binding);
        if (replacement && position && batch.receipts.some((receipt) =>
          receipt.before.position !== receipt.after?.position && localMutationSidecars(receipt))) {
          replacement.position = position.position;
          replacement.checkpoints = retired || batch.crossedBoundary ? []
            : previous.turnCheckpoints.filter(({ scope }) => scope === position.scope).map(({ state }) => state);
          // Claim the batch's checkpoint ring before the generic replacement wake can capture this position.
          ownsCapture = true;
        }
        binding.delivery.splice(0, batch.count);
        if (pendingRead) pendingRead.published = { snapshot, batch };
        else binding.forward = undefined;
        for (const receipt of batch.receipts) {
          binding.delivered.set(receipt, { snapshot, batch });
          // Only the receipt whose own position is the board just accepted is shown by it; an
          // earlier receipt in the same chain is covered by a later board, not carried by it.
          binding.publicationAcceptors.get(receipt)?.(receipt.after?.position === position?.position);
          binding.owed.delete(receipt);
          if (binding.pendingCapture === receipt) binding.pendingCapture = undefined;
          const sidecar = localMutationSidecars(receipt);
          if (receipt.checkpoint?.scope && receipt.checkpoint.scope === live?.scope
            && receipt.before.gameNumber === live.gameNumber) {
            checkpoints.push({ checkpoint: receipt.checkpoint, logOffset: logs.length });
          }
          if (sidecar) {
            events.push(...sidecar.events);
            logs.push(...sidecar.logEntries);
          }
        }
        if (events.length || logs.length || opts?.localDelivery) {
          opts = { ...opts, events: [...events, ...(opts?.events ?? [])], logEntries: [...logs, ...(opts?.logEntries ?? [])] };
        }
      }
      if (opts?.undoCheckpoint?.scope && opts.undoCheckpoint.scope === live?.scope) {
        checkpoints.push({ checkpoint: opts.undoCheckpoint, logOffset: logs.length });
      }
      const turnCheckpoint = opts?.turnCheckpoint;
      const turnScope = turnCheckpoint?.context.scope;
      const addTurn = !!turnScope && turnScope === live?.scope
        && turnScope === snapshot.localPosition?.scope
        && turnCheckpoint.context.position === live.position
        && live.position === snapshot.localPosition.position;
      const nextTurnCheckpoints = addTurn
        ? [...(retired ? [] : previous.turnCheckpoints), { state: turnCheckpoint.state, scope: turnScope }].slice(-MAX_UNDO_HISTORY)
        : retired ? [] : previous.turnCheckpoints;

      if (accepted && installation) {
        retireLocalGameBinding();
        installation.claim.importing = false;
        // A recovery claim that installed a board has recovered: left set, it
        // refuses every later commit.
        installation.claim.recovering = false;
        installation.claim.origin = undefined;
        localBinding = installation;
      }
      if (accepted && resume && opts?.extraState?.gameId != null) {
        resume.publishedGameId = opts.extraState.gameId;
      }
      if (accepted) opts?.onAccepted?.();
      set((prev) => {
        // Seq-stamp incoming log entries against the CURRENT counter.
        let nextLogSeq = prev.nextLogSeq;
        const stampedLogEntries = (opts?.logEntries ?? []).map((entry) => ({
          ...entry,
          seq: nextLogSeq++,
        }));

        return {
          // 1. The engine pair â€” gated.
          ...(accepted
            ? {
                // P2P retains/authenticates the original snapshot; only its
                // terminal board presentation gets the compatibility view.
                gameState: snapshot.state.waiting_for.type === "GameOver"
                  ? normalizeTerminalFinalView(snapshot.state) : snapshot.state,
                localPosition: snapshot.localPosition,
                waitingFor: snapshot.state.waiting_for,
                ...legalResultState(snapshot.legalResult),
                lastCommittedSeq: snapshot.seq,
                engineCommitEpoch: prev.engineCommitEpoch + 1,
                // An init/resume/restore reset wins here just as it does for history.
                announcedEvents: opts?.extraState?.events === undefined ? opts?.announcedEvents ?? opts?.events ?? null : null,
                presentedEvents: opts?.presentedEvents?.length ? new Set(opts.presentedEvents) : null,
                manaPaymentPreviewSourceIds: [],
              }
            : {}),
          // 2. History â€” ordered by arrival, so applied unconditionally.
          ...(opts?.events
            ? {
                events: opts.events,
                // Visibility can change while the director is awaited. Fence publication,
                // including unmounted cards' pending tap edges, not just animation startup.
                eventsPresented: accepted && opts.presentEvents !== false
                  && (typeof document === "undefined" || !document.hidden),
                eventHistory: [...prev.eventHistory, ...opts.events].slice(-1000),
              }
            : {}),
          ...(opts?.logEntries
            ? {
                logHistory: [...prev.logHistory, ...stampedLogEntries].slice(-2000),
                nextLogSeq,
              }
            : {}),
          ...(checkpoints.length || retired
            ? {
                stateHistory: [
                  ...(retired ? [] : prev.stateHistory),
                  ...checkpoints.map(({ checkpoint, logOffset }) => ({ ...checkpoint, logSeq: prev.nextLogSeq + logOffset })),
                ].slice(-MAX_UNDO_HISTORY),
              }
            : {}),
          ...(addTurn || retired ? { turnCheckpoints: nextTurnCheckpoints } : {}),
          // 3. Site-specific fields last, so an init/resume/restore reset wins
          //    over the history append above.
          ...(accepted ? opts?.extraState : undefined),
        };
      });
      if (batch?.count && binding) {
        for (const receipt of batch.receipts) binding.publicationWaiters.get(receipt)?.(true);
        // Each delivered receipt's rolls, scry and Un-card gestures show once the
        // board they produced is committed, whichever route submitted it: a
        // modal's `dispatch` reaches the engine without `runAction`, which shows
        // its own receipts as it animates them (`presentBatchOnce` keeps one).
        for (const receipt of batch.receipts) {
          const sidecar = localMutationSidecars(receipt);
          if (sidecar) presentBatchOnce(receipt, sidecar.events);
        }
        if (!opts?.localRecovery && !pendingRead && ownsCapture) void finishLocalDeliveryCapture(binding, snapshot, batch, turnCheckpoint);
      }
      if (accepted && binding && !installation && pendingLocalReplacementSave(binding)) releaseLocalAttempt(binding);
      const current = get();
      if (!binding && !installation && !recovering && (addTurn || retired)
        && !(accepted && opts?.extraState?.turnCheckpoints !== undefined)
        && current.gameId !== null
        && current.gameId === previous.gameId
        && current.gameSessionGeneration === previous.gameSessionGeneration
        && current.turnCheckpoints === nextTurnCheckpoints) {
        void saveCheckpoints(current.gameId, nextTurnCheckpoints.map(({ state }) => state));
      }
      return accepted;
    },

    initGame: async (gameId, adapter, deckData, formatConfig, playerCount, matchConfig, firstPlayer, initialSave = "best-effort", setup) => {
      const admit = setup || adapter.resumeLocalGame ? claimLocalInstallation(adapter, setup) : undefined;
      // Clear the display-only stack-pacing tracker so a fast-churning end to a
      // prior game can't bleed stale resolution rate into this game's opening
      // pacing (rematch started within the throughput window).
      resetStackThroughput();
      claimEngine();
      const held = priorityModeAtLoadStart();
      let initResult: Awaited<ReturnType<EngineAdapter["initializeGame"]>>;
      let snapshot: EngineSnapshot;
      let trusted: TrustedLocalCapture | undefined;
      try {
        await adapter.initialize();
        if (admit && !admit()) return "superseded";
        // Network adapters can publish during initializeGame. Local installs
        // publish their adapter only together with an accepted engine pair.
        if (!admit) set({ adapter });
        const args = [deckData, formatConfig, playerCount, matchConfig, firstPlayer] as const;
        initResult = admit ? await adapter.initializeGame(...args, admit) : await adapter.initializeGame(...args);
        if (admit && !admit()) return "superseded";
        snapshot = await adapter.getSnapshot();
        if (admit && !admit()) return "superseded";
        if (initialSave === "strict") {
          if (admit && adapter.captureLocalCheckpoint) {
            const captured = await adapter.captureLocalCheckpoint(snapshot.localPosition?.position);
            if (!admit() || captured.kind === "stale") return "superseded";
            trusted = captured;
            if (!await saveOwnedLocalGame(gameId, captured.state, admit)) {
              if (!admit()) return "superseded";
              throw new Error("Fresh local game cannot be retained as resumable state");
            }
          } else {
            await saveAuthoritativeGameStrict(gameId, adapter, snapshot.state);
          }
          if (admit && !admit()) return "superseded";
        }
      } catch (error) {
        if ((admit && !admit()) || error instanceof LocalInstallationSuperseded) return "superseded";
        if (!admit && get().adapter === adapter) set({ adapter: null });
        throw error;
      }
      const initLogEntries = (initResult.log_entries ?? []).map((entry, i) => ({
        ...entry,
        seq: i,
      }));
      // CR 103.1: capture the starting-player d20 contest as pure data so the
      // dice overlay can animate the engine's authoritative result. Present only
      // when the engine rolled; absent for an explicit play/draw choice. The
      // overlay reads the roll winner from the event itself â€” never recomputed from
      // the rolls, and never taken from `current_starting_player`.
      const initEvents = initResult.events ?? [];
      // The engine emits a single StartingPlayerContest event (round structure +
      // winner) at the head of the game-start batch when it ran a roll-off
      // (random starter); absent for an explicit play/draw choice.
      const rolledStart = initEvents[0]?.type === "StartingPlayerContest";
      const startingContest = rolledStart ? { events: initEvents } : null;
      const { accepted, binding } = commitLocalGameSnapshot(adapter, snapshot, {
        extraState: {
          gameId,
          adapter,
          gameSessionGeneration: nextGameSessionGeneration(),
          events: [],
          eventHistory: [],
          logHistory: initLogEntries,
          nextLogSeq: initLogEntries.length,
          stateHistory: [],
          turnCheckpoints: [],
          rewindTargets: [],
          startingContest,
          restoredStackAutomation: null,
        },
      }, admit, trusted);
      if (!accepted || (admit && !admit())) return "superseded";
      // Joining a game already under way loads it, too.
      adoptLoadedReturnMode(snapshot.state, getPlayerId(), held);
      if (initialSave === "best-effort") {
        if (binding && snapshot.localPosition) {
          void captureOwnedLocalPosition(binding, snapshot.localPosition, true);
        } else if (!adapter.mutateLocal || isAuthorityRemote(get().gameMode)) {
          void saveAuthoritativeGame(gameId, adapter, snapshot.state);
        }
      }
      return "installed";
    },

    resumeGame: async (gameId, adapter, savedState, setup) => {
      const attempt = beginLocalInstallation(adapter, setup);
      const admit = () => currentLocalInstall === attempt;
      resetStackThroughput();
      const startupClaim = claimEngine();
      const held = priorityModeAtLoadStart();
      const resume: LocalSavedResume | undefined = setup && adapter.resumeLocalGame
        ? { claim: attempt, startupClaim, admitted: false }
        : undefined;
      if (setup && resume) setup.savedResume = resume;
      try {
        await adapter.initialize();
        if (!admit()) return "superseded";
        const savedCheckpoints = await loadCheckpoints(gameId);
        if (!admit()) return "superseded";
        if (!adapter.resumeLocalGame) {
          if (adapter.mutateLocal) throw new Error("The adapter cannot resume a local game");
          await adapter.restoreState(savedState);
          if (!admit()) return "superseded";
          const resumed = await resumeWithGameplayPreferences(adapter, admit);
          if (!admit()) return "superseded";
          const snapshot = resumed?.snapshot ?? await adapter.getSnapshot();
          if (!admit()) return "superseded";
          const scope = snapshot.localPosition?.scope;
          const accepted = get().commitEngineSnapshot(snapshot, {
            extraState: {
              gameId, adapter, gameSessionGeneration: nextGameSessionGeneration(),
              events: [], eventHistory: [], logHistory: [], nextLogSeq: 0, stateHistory: [],
              turnCheckpoints: scope ? savedCheckpoints.map((state) => ({ state, scope })) : [],
              rewindTargets: [], restoredStackAutomation: resumed?.presentation ?? null,
            },
          });
          if (!accepted) return "superseded";
          adoptLoadedReturnMode(persistedGameStateView(savedState), PLAYER_ID, held, snapshot.state);
          await saveAuthoritativeGame(gameId, adapter, snapshot.state);
          return admit() ? "installed" : "superseded";
        }
        const outcome = resume
          ? await adapter.resumeLocalGame(savedState, savedCheckpoints, admit, undefined, readLocalResumePreferences, {
              admitted: () => { resume.admitted = true; },
              settled: (execution) => {
                if (admit()) resume.execution = execution;
                else resume.settleRetirement?.(execution);
              },
            })
          : await adapter.resumeLocalGame(savedState, savedCheckpoints, admit, undefined, readLocalResumePreferences);
        if (!admit() || outcome.kind !== "installed") return "superseded";

        const { snapshot, eligible, persistence, presentation } = outcome.result;
        const position = snapshot.localPosition;
        if (!position) throw new Error("The resumed local game has no installed position");
        const scope = position.scope;
        const turnCheckpoints = scope
          ? eligible.map((index) => ({ state: savedCheckpoints[index], scope }))
          : [];
        const generation = nextGameSessionGeneration();
        const captured = persistence.kind === "captured"
          ? { kind: "captured" as const, state: persistence.captured, context: position }
          : undefined;
        const { accepted, binding } = commitLocalGameSnapshot(adapter, snapshot, {
          ...(resume && { localResume: resume }),
          extraState: {
            gameId, adapter, gameSessionGeneration: generation,
            events: [], eventHistory: [], logHistory: [], nextLogSeq: 0,
            stateHistory: [], turnCheckpoints, rewindTargets: [],
            restoredStackAutomation: presentation,
          },
        }, admit, captured);
        if (!accepted || !admit()) return "superseded";
        // From the saved game: its own automation may have run past the boundary.
        adoptLoadedReturnMode(persistedGameStateView(savedState), PLAYER_ID, held, snapshot.state);
        if (captured && binding) {
          const pruned = turnCheckpoints.length !== savedCheckpoints.length
            ? turnCheckpoints.map(({ state }) => state)
            : undefined;
          await captureOwnedLocalPosition(binding, position, true, pruned, captured, true);
        } else if (persistence.kind === "failed" && binding && localPublicationAllowed(binding)) {
          reportLocalSaveFailure(persistence.message);
        }
        return admit() ? "installed" : "superseded";
      } catch (error) {
        if (!admit()) return "superseded";
        throw error;
      }
    },

    resumeP2PHost: async (gameId, adapter) => {
      // `adapter.initialize()` on a resumed P2PHostAdapter already called
      // `wasm.resumeMultiplayerHostState(savedState)` â€” the engine is populated
      // and in multiplayer mode â€” so the shared helper just pulls the state out
      // and seeds the store. No stateHistory (multiplayer = no undo); no
      // checkpoints (P2P never saved them).
      await seedResumedServerGame(get, gameId, adapter);
    },

    resumeNativeSolo: async (gameId, adapter) => {
      // The reconnecting native adapter's `initialize()` sends a reconnect frame
      // and resolves once the phase-server replays the current GameStarted
      // state; the shared helper then seeds the store from that authority.
      await seedResumedServerGame(get, gameId, adapter);
    },

    dispatch: async (action) => {
      const submittedAction = applySpellPaymentPreference(action);
      const { adapter, gameState, gameId, gameMode, gameSessionGeneration, pendingUndoId } = get();
      if (!adapter || !gameState) {
        throw new Error("Game not initialized");
      }
      // An action chosen on the board an undo is taking back must not reach
      // the engine, which may already hold the restored game (see
      // `undoLastAction` in `dispatch.ts`).
      if (pendingUndoId !== null) {
        console.info(`[undo] dispatch refused during an undo: ${submittedAction.type}`);
        return [];
      }
      // Likewise for a choice made on the board a recovery is replacing.
      if (isEngineRecovering(get())) {
        console.info(`[recovery] dispatch refused during engine recovery: ${submittedAction.type}`);
        return [];
      }
      // The engine claim this request is SENT under (the capture and the
      // submit below follow without an await). A takeover that keeps the
      // adapter and the generation (a checkpoint restore) moves the claim, and
      // ends this dispatch: it commits, saves and reports nothing.
      const sentClaim = currentEngineClaim();
      const sessionCurrent = () => {
        const current = get();
        return current.adapter === adapter
          && current.gameSessionGeneration === gameSessionGeneration
          && currentEngineClaim() === sentClaim;
      };

      const binding = getLocalGameBinding();
      if (!binding && adapter.mutateLocal && !isAuthorityRemote(gameMode)) return [];
      if (binding) {
        const before = binding.position ?? undefined;
        const actor = getPlayerId();
        const captureBefore = UNDOABLE_ACTIONS.has(submittedAction.type);
        const witness: LocalMutationWitness = {};
        let receipt;
        try {
          receipt = await submitLocalMutation(binding, { kind: "action", action: submittedAction, actor }, captureBefore, undefined, witness);
        } catch (error) {
          if (witness.sentClaim !== undefined && (isEnginePanic(error) || isStateLostError(error))) {
            await handleOwnedLocalEngineFailure(error, binding, "standing-preference", false, witness.sentClaim);
            return [];
          }
          if (!isLocalGameBindingCurrent(binding)) return [];
          await handleOwnedLocalEngineFailure(error, binding, "standing-preference");
          if (!isLocalGameBindingCurrent(binding)) return [];
          throw error;
        }
        if (receipt.kind === "notApplied" && receipt.disposition === "lost" && witness.sentClaim !== undefined) {
          await handleOwnedLocalEngineFailure(localMutationRejection(receipt), binding, "standing-preference", false, witness.sentClaim);
          return [];
        }
        if (!await waitForLocalPublication(binding)) return [];
        const rejection = localMutationRejection(receipt);
        if (rejection) {
          const stale = reportStructuredActionRejection(rejection) === "stale";
          if (stale || (receipt.kind === "completed" && receipt.before.position !== receipt.after?.position)) {
            await requestLocalForwardRecovery(binding, before, (error) => {
              void handleOwnedLocalEngineFailure(error, binding, "standing-preference-resync", true);
            });
          }
          if (stale || !isLocalGameBindingCurrent(binding)) return [];
          throw rejection;
        }
        if (receipt.kind !== "completed" || receipt.outcome.status !== "applied") return [];
        // The sound follows the answer's own board, published by this read or a
        // retry. A refused board, or a later one that covers it, makes none.
        const { events } = receipt.outcome.result;
        watchLocalMutationPublication(binding, receipt, () => isLocalGameBindingCurrent(binding), (exact) => {
          if (exact) playAnsweredCues(events);
        });
        if (receipt.pair?.kind === "read") {
          const turn = await captureLocalMutation(binding, receipt);
          if (await waitForLocalPublication(binding)) publishLocalMutation(binding, receipt, receipt.pair.snapshot, turn);
        } else retryLocalMutationRead(binding, receipt);
        return events;
      }

      // Save current state for undo. Three conditions must hold:
      // 1. Action type is in UNDOABLE_ACTIONS (no hidden-info leaks).
      // 2. Single-player mode â€” multiplayer sessions can't undo because
      //    rewinding this client's view would desync from the authoritative
      //    game state on the wire.
      // 3. Stack is empty. Checkpoints exist only at stack-empty boundaries
      //    so undo always lands the player before the most recent
      //    activation/trigger sequence, never mid-resolution.
      const shouldSaveHistory =
        UNDOABLE_ACTIONS.has(submittedAction.type) &&
        !isAuthorityRemote(gameMode) &&
        gameState.stack.length === 0;

      // Fire the trusted-envelope capture WITHOUT awaiting it: both engine
      // transports execute requests strictly in call order (worker message
      // FIFO; fallback promise chain), so an export issued here runs before
      // the submit below and observes the pre-action state â€” while the action
      // itself pays no added latency. Awaited at commit time. A failed capture
      // degrades to no checkpoint for this action rather than failing it.
      const checkpointPromise = shouldSaveHistory
        ? capturePlayableCheckpoint(adapter).catch(() => undefined)
        : null;

      // `getPlayerId()` returns the local human's authenticated seat ID.
      // The engine rejects the action if this doesn't match the authorized
      // submitter â€” never trust the UI to route actions to the right seat.
      // A lost engine goes to recovery, which restores the trusted save and
      // never replays this choice: the caller gets no events, and recovery
      // itself reports a restore that fails. The snapshot reads await the
      // adapter directly: an extra wrapper would add microtask ticks and move
      // this commit behind an undo's.
      // A lost-state report is handed to recovery only while this dispatch's
      // claim is current; one that comes back after a restore or an import took
      // the engine over belongs to the old owner and starts nothing.
      let result: Awaited<ReturnType<EngineAdapter["submitAction"]>>;
      try {
        result = await adapter.submitAction(submittedAction, getPlayerId());
      } catch (err) {
        if (!sessionCurrent()) return [];
        if (reportStructuredActionRejection(err) === "stale") {
          let snapshot: EngineSnapshot;
          try {
            snapshot = await adapter.getSnapshot();
          } catch (snapshotErr) {
            // A lost-state error for a session that moved on is dropped.
            if (!sessionCurrent()) {
              if (isStateLostError(snapshotErr)) return [];
              throw snapshotErr;
            }
            if (await recoverIfStateLost(snapshotErr, "dispatch", sentClaim)) return [];
            throw snapshotErr;
          }
          if (!sessionCurrent() || isEngineRecovering(get())) return [];
          get().commitEngineSnapshot(snapshot, { events: [], logEntries: [] });
          if (gameId) void saveAuthoritativeGame(gameId, adapter, snapshot.state);
          return [];
        }
        if (await recoverIfStateLost(err, "dispatch", sentClaim)) return [];
        throw err;
      }
      const arrival = arrivedNow(result.events, result.stale);
      // ONE atomic pair â€” a separate getState()/getLegalActions() pair could
      // straddle an engine advance and commit a mismatched state/actions pair.
      let snapshot: EngineSnapshot;
      try {
        snapshot = await adapter.getSnapshot();
      } catch (err) {
        if (!sessionCurrent()) {
          if (isStateLostError(err)) return [];
          throw err;
        }
        if (await recoverIfStateLost(err, "dispatch", sentClaim)) return [];
        throw err;
      }

      const checkpoint = checkpointPromise ? await checkpointPromise : null;
      // The board, its events and its checkpoint describe the same session.
      // An old snapshot's delivery sequence can be newer than the new game's.
      // Recovery changes the generation only in its own commit, so a dispatch
      // that finishes while it runs would publish a board and history the
      // recovery then resets, or leaves behind if it is refused.
      if (!sessionCurrent() || isEngineRecovering(get())) return [];
      const accepted = get().commitEngineSnapshot(snapshot, {
        events: result.events,
        announcedEvents: announcedSince(arrival),
        logEntries: result.log_entries ?? [],
        undoCheckpoint: checkpoint ?? undefined,
        extraState: { restoredStackAutomation: null },
      });
      // A reply that settles this dispatch reaches no remote-update listener
      // (a P2P host's own roll, a WebSocket reply to a pending action), and a
      // modal answers through here without `runAction`. Show the batch's rolls
      // and scry once its board is committed; `result.events` is also what
      // `runAction` presents, so the board's own dispatch still shows it once.
      if (accepted && !result.stale) {
        presentBatchOnce(result.events, result.events);
        if (!adapter.presentsOwnReplies) playAnsweredCues(result.events);
      }

      if (gameId) void saveAuthoritativeGame(gameId, adapter, snapshot.state);

      return result.events;
    },

    setRewindTargets: (targets) => {
      set({ rewindTargets: targets });
    },

    reset: () => {
      claimEngine();
      currentLocalInstall = null;
      retireLocalGameBinding();
      expiredLocalRecovery = undefined;
      const { adapter } = get();
      if (adapter) {
        adapter.dispose();
      }
      set({ ...initialState, gameSessionGeneration: nextGameSessionGeneration() });
    },

    setAdapter: (adapter) => {
      set({ adapter });
    },

    setGameMode: (mode) => {
      set({ gameMode: mode });
    },

    setEngineMode: (mode, fallbackReason = null) => {
      set({ engineMode: mode, nativeEngineFallbackReason: fallbackReason });
    },

    setLobbyProgress: (progress) => {
      set({ lobbyProgress: progress });
    },

    dismissRestoredStackAutomation: () => {
      set({ restoredStackAutomation: null });
    },

    setManaPaymentPreviewSourceIds: (sourceIds) => {
      set({ manaPaymentPreviewSourceIds: sourceIds });
    },

    clearManaPaymentPreview: () => {
      set({ manaPaymentPreviewSourceIds: [] });
    },

    clearStartingContest: () => {
      set({ startingContest: null });
    },
  })),
);
