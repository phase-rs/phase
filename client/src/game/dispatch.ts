import type { AiActionProposal, EngineAdapter, EngineSnapshot, GameAction, GameEvent, GameLogEntry, GameState, LocalCheckpoint, LocalGamePosition, LocalMutationResult, ObjectId, PersistedGameState, RewindOption, UndoOutcome, WaitingFor } from "../adapter/types";
import type {
  InteractionPreview,
  InteractionPreviewRequest,
  InteractionSubmission,
} from "../adapter/generated/interaction";
import { actionRejectionError, AdapterError, AdapterErrorCode, LocalInstallationSuperseded, persistedGameStateView } from "../adapter/types";
import { clearAutomaticPassHolds, isAutomaticPassHeld } from "./automaticPassHold";
import { reportStructuredActionRejection } from "./actionRejectionReporter";
import { attemptOwnedStateRehydrate, attemptStateRehydrate, handleOwnedLocalEngineFailure, isEnginePanic, notifyEngineLost, routePanic } from "./engineRecovery";
import { normalizeEvents } from "../animation/eventNormalizer";
import { preparePhasingCues } from "../animation/phasingCues";
import { startRegenerationRings, type RegenerationRingTarget } from "../animation/regenerationRings";
import { splitTrailingReports } from "../animation/choreography/targetsIllegal";
import { announcedSince, arrivedNow, type EventArrival, type UpdateArrival } from "../animation/announcedEvents";
import { isMomentEvent, type MomentEvent } from "../animation/momentTable";
import { endTargetsIllegalHolds, targetsIllegalClearCount } from "../animation/targetsIllegalCues";
import { director } from "../animation/director";
import { skipsDrawMotion } from "../animation/cardFlightTiming";
import { commitPresentationTail, discardPresentationTail } from "../animation/presentationTail";
import { SPECTATOR_PLAYER_ID } from "../constants/game";
import { getPlayerId, waitingPlayer } from "../hooks/usePlayerId";
import { isSpectatorModeNow } from "../hooks/useSpectatorMode";
import { audioManager } from "../audio/AudioManager";
import { UNDOABLE_ACTIONS } from "../constants/game";
import { debugLog } from "./debugLog";
import { presentBatchOnce } from "./batchPresentation";
import i18n from "../i18n";
import { useAnimationStore } from "../stores/animationStore";
import { useAppNotificationStore } from "../stores/appToastStore";
import { refusePileLoss } from "../stores/pileLossStore";
import {
  canUndo,
  captureLocalMutation,
  captureOwnedLocalPosition,
  capturePlayableCheckpoint,
  captureTrustedCheckpoint,
  claimLocalImport,
  claimLocalInstallation,
  commitLocalGameSnapshot,
  getLocalGameBinding,
  isAuthorityRemote,
  isDeliveryRecorded,
  isLocalGameBindingCurrent,
  localMutationRejection,
  localMutationWasPublished,
  localReplacementSaveDelivery,
  nextGameSessionGeneration,
  publishLocalMutation,
  releaseLocalReplacementSave,
  releaseLocalUndoFence,
  requestLocalForwardRecovery,
  requestLocalMutationPublication,
  retainsLocalGameBinding,
  retireLocalGameBinding,
  submitLocalMutation,
  useGameStore,
  waitForLocalPublication,
  watchLocalMutationPublication,
  type GameStore,
  type LocalGameBinding,
  type LocalMutationWitness,
  type LocalReplacementSave,
  saveAuthoritativeGame,
} from "../stores/gameStore";
import { getOpponentDisplayName } from "../stores/multiplayerStore";
import { holdsFullControl, usePreferencesStore } from "../stores/preferencesStore";
import { autoPassBoundaryCrossed, effectivePriorityPassingMode } from "../stores/effectivePriorityPassingMode";
import { claimEngine, currentEngineClaim, isEngineRecovering, setLostStateHandler } from "../stores/engineRecoveryGate";
import { isCardGestureHeld, useUiStore } from "../stores/uiStore";
import { recordStackResolutions } from "../utils/stackThroughput";
import { applySpellPaymentPreference } from "./castPaymentMode";
import { isHostDialogPrompt } from "../viewmodel/dialogPrompts";
import { currentPass, currentPassTurn, needsBoundPass } from "../viewmodel/passAdmission";
import { isGameVictory } from "../viewmodel/gameResult";
import { autoPassKind, turnDisplayFor } from "../viewmodel/stateDisplay";

/** Localized, upper-cased turn-banner headline. The whole template goes
 *  through i18n so a translated player name never lands inside an English
 *  sentence. */
export function turnBannerText(turnPlayerId: number, isYourTurn: boolean): string {
  const text = isYourTurn
    ? i18n.t("turnBanner.yourTurn")
    : i18n.t("turnBanner.opponentTurn", { name: getOpponentDisplayName(turnPlayerId) });
  return text.toLocaleUpperCase(i18n.language);
}

function flashTurnBanner(state: GameState, { player_id, turn_number }: Extract<GameEvent, { type: "TurnStarted" }>["data"]): void {
  const me = getPlayerId();
  const spectating = isSpectatorModeNow();
  const { turn, turnOwner, turnSeats } = turnDisplayFor(state, me, spectating);
  if (turn === "none") return;
  const mine = turn === "mine" || (turn === "beforeGame" && !spectating && player_id === me);
  // A side of one (an archenemy) reads "Your turn", as in the status bar. Another side is named by the
  // seat whose turn count the banner shows.
  const text = mine && turnOwner?.type === "Team" && turnSeats.length > 1
    ? i18n.t("game:stateDisplay.turn.yourTeam").toLocaleUpperCase(i18n.language)
    : turnBannerText(player_id, mine);
  // CR 500: the engine increments the representative's turns_taken before TurnStarted.
  useUiStore.getState().flashTurnBanner(text, state.players[player_id]?.turns_taken ?? 1, mine, () => {
    const committed = useGameStore.getState().gameState;
    return committed?.turn_number === turn_number && committed.active_player === player_id;
  });
}

/**
 * Module-level position snapshot for AnimationOverlay position lookups.
 */
export let currentSnapshot = useAnimationStore.getState().captureSnapshot();

/**
 * Why a dispatch did not supply the snapshot that was committed. Each cause is
 * a disposition this module decides itself:
 *
 * - `duplicate`: the same action against the same prompt is already in flight
 *   or queued.
 * - `queue-dropped`: refused before it reached the engine because the prompt it
 *   answered had moved on (at dequeue, at the pre-send revalidation, or because
 *   the engine reported the proposal's capability stale).
 * - `card-gesture-held`: an automated pass gave way to a lifted card before
 *   reaching the engine.
 * - `abandoned`: a game-session or snapshot boundary discarded the work.
 * - `undo`: an undo discarded the work.
 * - `recovery`: an engine recovery (lost state, panic) discarded the work or
 *   refused it while the engine was being restored.
 * - `stale-commit`: the engine answered, but the revision gate (or a refused
 *   local publication) kept this action's pair from being the one shown, or a
 *   later action's board was accepted first and covers it.
 * - `state-withheld`: an online engine applied the action but sent this client no
 *   board for it (the state frame was withheld), so its effect is not shown.
 * - `no-op`: the command was acknowledged without a board for it (an accepted
 *   no-op, or a stale correlated completion the host answers with
 *   `action_noop`).
 * - `later-board`: a newer board than this action's own is the one read: a
 *   browser host ran the AI before answering, or a later frame answered this
 *   command, so the board shown includes effects that are not this action's.
 */
export type DispatchSupersededCause =
  | "duplicate"
  | "queue-dropped"
  | "card-gesture-held"
  | "abandoned"
  | "undo"
  | "recovery"
  | "stale-commit"
  | "state-withheld"
  | "no-op"
  | "later-board";

/**
 * The one settlement of a dispatch. `applied` means the store accepted the pair
 * this action produced; a resolved promise alone never means that, because the
 * dedup return, the dequeue drop, the abandonment sweep and the revision gate
 * all resolve callers whose action was never shown.
 */
export type DispatchOutcome =
  | { readonly status: "applied" }
  | { readonly status: "refused"; readonly error: unknown }
  | { readonly status: "superseded"; readonly cause: DispatchSupersededCause };

/** Publishes a decided outcome synchronously, at the site that decided it. */
type OutcomeObserver = (outcome: DispatchOutcome) => void;

/**
 * What a `PassPriority` is bound to when it is dispatched: the engine's own pass
 * submission when the connection binds passes, otherwise the prompt it answers.
 * A pass whose binding no longer matches the live offer is dropped, never
 * replayed against a newer prompt (CR 117.4).
 */
type PassBinding =
  | InteractionSubmission
  | { seq: number; prompt: WaitingFor };

type QueueDropCause = "queue-dropped" | "card-gesture-held";

/** An opaque Pass turn response shares action sequencing, never action reconstruction. */
type InteractionCommand = { type: "PassTurnInteraction" | "PromptInteraction"; submission: InteractionSubmission };
type DispatchCommand = GameAction | InteractionCommand;

function isInteractionCommand(action: DispatchCommand): action is InteractionCommand {
  return action.type === "PassTurnInteraction" || action.type === "PromptInteraction";
}

interface PendingLocalAction {
  kind: "local";
  action: DispatchCommand;
  actor: number;
  session: BoundGameSession | null;
  /** WaitingFor object that prompted this local action. */
  waitingFor: WaitingFor | null;
  /** The viewer's engine interaction ids this command answers (`viewerDecision`). */
  decision: string | undefined;
  selection?: DispatchSelection;
  retry?: DispatchRetry;
  proposal?: AiActionProposal;
  proposalOutcome?: (outcome: "applied" | "stale") => void;
  /** Loop-issued (auto-pass) rather than player-initiated: no undo checkpoint. */
  automated: boolean;
  pass?: PassBinding;
  /** Set for an outcome caller: published at the decision, before the promise settles. */
  observer?: OutcomeObserver;
  /** The submitting gesture owns its refusal feedback: no generic toast. */
  quiet: boolean;
  stopRun?: StopRun;
  /**
   * The submitter's own check that this command is still the one it wants sent,
   * asked when the queue reaches it: the request it was made for may have been
   * replaced while it waited behind other work. A command that is no longer
   * wanted is dropped, never sent.
   */
  stillWanted?: () => boolean;
  /** The next action of the run this entry belongs to (`dispatchActionRun`), read once this one is processed. */
  run?: () => GameAction | undefined;
  /** The one settlement of this action. Called exactly once, by the queue. */
  settle: (outcome: DispatchOutcome) => void;
  reject: (err: unknown) => void;
}

type SummonCue = Extract<GameEvent["type"], "SpellCast" | "TokenCreated">;

interface RewindPublication {
  seq: number;
  targets: RewindOption[];
}

interface PendingRemoteUpdate {
  kind: "remote";
  snapshot: EngineSnapshot;
  rewindPublication?: RewindPublication;
  /** Holds more than one caller's update; intermediate snapshots are gone. */
  merged: boolean;
  hiddenAtArrival: boolean;
  /** Each caller's update, with what was known when it arrived. */
  arrivals: UpdateArrival[];
  /** Arrivals before this index no longer owe their cast and token sounds. */
  cuesFrom: number;
  onlyPriorityPasses: boolean;
  /** Every caller merged into this entry; settled together, in arrival order. */
  waiters: RemoteWaiter[];
  resolve: () => void;
  reject: (err: unknown) => void;
}

interface RemoteWaiter {
  resolve: () => void;
  reject: (err: unknown) => void;
}

/**
 * One settlement shared by every caller merged into a queued remote entry.
 * Built outside `enqueueRemoteUpdate` so its closures retain only the waiter
 * list, never a superseded snapshot, and settle iteratively rather than
 * through a chain of nested callbacks.
 */
function sharedRemoteSettlement(waiters: RemoteWaiter[]): Pick<PendingRemoteUpdate, "resolve" | "reject"> {
  return {
    resolve: () => {
      for (const waiter of waiters.splice(0)) waiter.resolve();
    },
    reject: (err) => {
      for (const waiter of waiters.splice(0)) waiter.reject(err);
    },
  };
}

interface DispatchSelection {
  binding: LocalGameBinding;
  position: LocalGamePosition;
  claim: number;
  prompt: string;
  actor: number;
}

interface DispatchRetry {
  binding: LocalGameBinding;
  position: string;
}

/** A run's place in the queue: its first action is read when the queue reaches it (`dispatchActionRun`). */
interface PendingRun {
  kind: "run";
  actor: number;
  run: () => GameAction | undefined;
  settle: (outcome: DispatchOutcome) => void;
  reject: (err: unknown) => void;
}

type PendingWork = PendingLocalAction | PendingRemoteUpdate | PendingRun;
type IssuedLocalAction = Pick<PendingLocalAction, "action" | "actor" | "session" | "waitingFor" | "decision" | "automated">;

export type BoundGameSession = {
  adapter: EngineAdapter;
  generation: number;
};

type GameSessionPreferenceAction = Extract<
  GameAction,
  | { type: "SetPhaseStops" }
  | { type: "SetPriorityPassingMode" }
  | { type: "UnAction" }
  | { type: "SetLoopRecordingKey" }
>;

/** Module-level mutex — replaces useRef from the hook version. */
let isAnimating = false;

const dispatchIdleListeners = new Set<() => void>();

/** Subscribes to changes of `isDispatchIdle`, in `useSyncExternalStore`'s contract. */
export function subscribeDispatchIdle(listener: () => void): () => void {
  dispatchIdleListeners.add(listener);
  return () => {
    dispatchIdleListeners.delete(listener);
  };
}

function notifyDispatchIdle(): void {
  for (const listener of dispatchIdleListeners) listener();
}

/** The one writer of `isAnimating`: `isDispatchIdle` is false whenever it is set. */
function setAnimating(value: boolean): void {
  isAnimating = value;
  notifyDispatchIdle();
}

/**
 * Unified queue for local actions and remote state updates.
 *
 * Adjacent hidden remote updates share one snapshot, and so do adjacent
 * priority-only ones, which have nothing to show. Once the queue holds
 * MAX_ANIMATED_BACKLOG other entries, a visible remote update merges into a
 * remote tail. Local actions are ordering barriers: a remote update that follows one
 * always gets its own entry, so the queue can exceed that length. The queue is
 * therefore NOT strictly bounded: an alternating remote/local pattern keeps
 * adding entries, each holding its own snapshot.
 */
const pendingQueue: PendingWork[] = [];

/**
 * Queue length at which visible remote updates start merging into the tail
 * entry instead of getting their own. A merged batch carries only its latest
 * snapshot, so animating earlier updates' events against it can misplace their
 * objects (e.g. a token the later update already removed); any merged batch
 * therefore commits without animation steps or per-event notices.
 */
const MAX_ANIMATED_BACKLOG = 4;

/** True while the tab is in the background, where timers are throttled and nobody watches. */
function isDocumentHidden(): boolean {
  return typeof document !== "undefined" && document.hidden;
}

// A merged queue entry replaces its winning snapshot. Keep the exact arrival
// association without retaining each replaced board in the queue.
const queuedArrivalsByBoard = new WeakMap<EngineSnapshot, WeakSet<UpdateArrival>>();

function advancedMomentReceipt(
  snapshot: EngineSnapshot,
  floor: number,
  own: EventArrival,
  ordered: boolean,
): readonly MomentEvent[] | undefined {
  const exact = ordered ? undefined : queuedArrivalsByBoard.get(snapshot);
  if (!ordered && !exact) return;
  let sources = ordered && own.events.some(isMomentEvent) ? [own] : undefined;
  for (const entry of pendingQueue) {
    if (entry.kind !== "remote") continue;
    for (const arrival of entry.arrivals) {
      // An unordered adapter can only speak for the exact cached frame.
      const onBoard = ordered ? arrival.seq <= snapshot.seq : exact?.has(arrival);
      if (!onBoard || arrival.seq < floor || arrival.events === own.events
        || isDeliveryRecorded(arrival) || (ordered && !arrival.events.some(isMomentEvent))) continue;
      (sources ??= []).push(arrival);
    }
  }
  // An empty receipt still fences off the reply's news if the arrivals were
  // overtaken by a disconnect or undo before this board could commit.
  return sources && announcedSince(...sources).filter(isMomentEvent);
}

/** Bind surviving cues to the occurrences on the board this batch publishes. */
function regeneratedObjects(events: readonly GameEvent[], state: GameState): RegenerationRingTarget[] {
  const pending = new Set<ObjectId>();
  for (const event of events) {
    if (event.type === "Regenerated") {
      pending.add(event.data.object_id);
    } else if (event.type === "ZoneChanged" && event.data.from === "Battlefield" && event.data.to !== "Battlefield") {
      // A later arrival can reuse the storage id. Only a fresh Regenerated can cue it.
      pending.delete(event.data.object_id);
    }
  }
  const targets: RegenerationRingTarget[] = [];
  for (const objectId of pending) {
    const object = state.objects[objectId];
    if (object?.zone === "Battlefield") targets.push({ objectId, incarnation: object.incarnation ?? 0 });
  }
  return targets;
}

/**
 * Identifies the game state for which the current dispatch pipeline is valid.
 * Restoring a saved game replaces the engine state wholesale, and a game-session
 * boundary abandons it outright, so work queued for the old state must neither
 * run nor release a newer dispatch's mutex. Bumped only by
 * `abandonPendingDispatches`, which replaces it.
 */
interface DispatchGeneration {
  /**
   * Outcome callers still awaiting a decision. Observers only, not work: a
   * boundary settles them with its own cause the moment it runs, so no later
   * continuation has to work out which boundary it lost to.
   */
  observers?: Set<OutcomeObserver>;
}

let dispatchGeneration: DispatchGeneration = {};

/**
 * Why work whose context is gone, with no boundary to name it, lost it: the
 * engine is restoring a save, or the bound session changed under it. A boundary
 * that replaced the generation has already settled every outcome caller of that
 * generation with its own cause (`abandonPendingDispatches`), so only callers
 * of the void API, which see no cause, reach this after one.
 */
function lostContextCause(): DispatchSupersededCause {
  return isEngineRecovering(useGameStore.getState()) ? "recovery" : "abandoned";
}

/** Event lists `runAction` animated. A native host's own reply also reaches the remote-update listener, which only commits it. */
const animatedBatches = new WeakSet<object>();

/** Replies whose board the store accepted at `runAction`'s snapshot commit, whatever their delivery cause. */
const boardAcceptedOutcomes = new WeakSet<DispatchOutcome>();

function publishOutcome(outcome: DispatchOutcome, observer?: OutcomeObserver): DispatchOutcome {
  observer?.(outcome);
  return outcome;
}
let cancelLocalPublication: (() => void) | undefined;
let refusedQueuedPosition: LocalGamePosition | undefined;

/**
 * The local action currently being processed (set while inside processAction),
 * paired with the seat and WaitingFor object it was issued against. Used with
 * pendingQueue to deduplicate rapid double-clicks.
 *
 * Actor preserves the #459 cross-seat priority case. WaitingFor preserves the
 * #1513 doubled-trigger case where two structurally identical choices are
 * responses to different engine prompts.
 */
let inFlightLocalAction: IssuedLocalAction | null = null;

function isCurrentDispatchGeneration(generation: DispatchGeneration): boolean {
  return generation === dispatchGeneration;
}

export function isBoundGameSessionCurrent(session: BoundGameSession | null): boolean {
  if (!session) return true;
  const game = useGameStore.getState();
  return (
    game.adapter === session.adapter
    && game.gameSessionGeneration === session.generation
    && game.gameState !== null
  );
}

function isDispatchContextCurrent(
  generation: DispatchGeneration,
  session: BoundGameSession | null,
): boolean {
  // A recovery changes the generation only when it publishes, so while it
  // restores a save the board this work would publish, save or present is the
  // one it is replacing.
  return isCurrentDispatchGeneration(generation)
    && isBoundGameSessionCurrent(session)
    && !isEngineRecovering(useGameStore.getState());
}

/**
 * A submission that found the engine's state lost (a choice answered through
 * the store, an interaction response) gets the same recovery as the pipeline's:
 * the old response is dropped, nothing is replayed, and a restore that fails
 * shows the reload prompt.
 */
async function recoverLostChoice(reason: string): Promise<void> {
  const recovered = await attemptStateRehydrate(abandonForRecovery);
  if (!recovered) notifyEngineLost(reason);
}
setLostStateHandler(recoverLostChoice);

/**
 * A takeover that fails (a rejected import) has already ended any recovery
 * that was running, and its own error is all the player would see. If the
 * engine is still lost, restore the game from the save or show the reload
 * prompt, as for any other lost choice.
 */
async function recoverIfStillLost(adapter: EngineAdapter, claim: number): Promise<void> {
  try {
    await adapter.getSnapshot();
  } catch (err) {
    // The claim is the failed takeover's own: a later import or restore that
    // took the engine over while this probe ran owns the recovery, not this.
    if (isStateLost(err) && useGameStore.getState().adapter === adapter && claim === currentEngineClaim()) {
      await recoverLostChoice("restore");
    }
  }
}

function sameBoundGameSession(
  a: BoundGameSession | null,
  b: BoundGameSession | null,
): boolean {
  return a?.adapter === b?.adapter && a?.generation === b?.generation;
}

/**
 * Discard every queued and in-flight dispatch and release the mutex.
 *
 * Callers each abandon the game state the pending work belongs to:
 * `restoreGameState` and `undoLastAction` (the engine state is replaced
 * wholesale), `clearPromptOverlayState` (a game-session boundary), and engine
 * recovery, which passes this function as the fence it runs just before it
 * publishes a board restored from the trusted save. Bumping
 * `dispatchGeneration` makes every downstream `isDispatchContextCurrent` guard
 * decline, so a `processAction` continuation still in flight can neither commit
 * nor release a newer dispatch's mutex. That covers the action and remote
 * dispatch pipelines. `restoreGameState` and `undoLastAction` still commit
 * without capturing the generation, so they remain unaffected by the bump and
 * can write.
 * Queued work is *settled*, not rejected: a caller awaiting an action in an
 * abandoned game has nothing to recover from and must not see a spurious
 * rejection. A caller that asked for the outcome learns `superseded:<cause>`
 * at once, queued or in flight, with the FIRST cause that invalidated it; the
 * adapter work behind an in-flight caller is not cancelled and a decision it
 * already published keeps its own disposition.
 */
export function abandonPendingDispatches({
  keepPresentation = false,
  cause = "abandoned",
}: {
  keepPresentation?: boolean;
  cause?: Extract<DispatchSupersededCause, "abandoned" | "undo" | "recovery">;
} = {}): void {
  const replaced = dispatchGeneration;
  dispatchGeneration = {};
  cancelLocalPublication?.();
  cancelLocalPublication = undefined;
  refusedQueuedPosition = undefined;
  // After the bump: settling the presentation resumes any in-flight `play()`,
  // whose continuation must see the new generation and decline to commit. A game
  // that just ended keeps its presentation, so the lethal hit still plays; its
  // snapshot will never commit, so record that a veil waiting on it must settle
  // when its effect lands rather than wait forever.
  if (keepPresentation) useAnimationStore.getState().abandonPendingSnapshotCommits();
  else director.abandon();
  inFlightLocalAction = null;
  setAnimating(false);
  while (pendingQueue.length > 0) {
    const discarded = pendingQueue.shift()!;
    if (discarded.kind === "remote") discarded.resolve();
    else discarded.settle({ status: "superseded", cause });
  }
  // `setAnimating(false)` notified before the drain, so notify again now that the queue is empty.
  notifyDispatchIdle();
  // Queued callers settled above, in order, ahead of the active one.
  clearAutomaticPassHolds();
  for (const observer of replaced.observers ?? []) observer({ status: "superseded", cause });
}

/** The fence an engine recovery runs just before it publishes a restored board. */
function abandonForRecovery(): void {
  abandonPendingDispatches({ cause: "recovery" });
}

/**
 * True while no local dispatch or remote update is in flight or queued.
 * The stale-screen watchdog gates on this: while work is pending, the
 * committed state legitimately lags the adapter's snapshot.
 */
export function isDispatchIdle(): boolean {
  return !isAnimating && pendingQueue.length === 0 && inFlightLocalAction === null;
}

/** True once the game loop's own pass has left the queue, until it settles: from then on it, not the player, answers its window. */
export function isAutomaticPassInFlight(): boolean {
  return inFlightLocalAction?.automated === true;
}

function releaseDispatchMutex(generation: DispatchGeneration): void {
  if (!isCurrentDispatchGeneration(generation)) return;

  if (pendingQueue.length > 0) {
    processQueue(generation).catch(() => {
      if (isCurrentDispatchGeneration(generation)) setAnimating(false);
    });
  } else {
    setAnimating(false);
  }
}

/** Actions that report a physical event (an Un-card touch, a loop-recording key
 *  edge) rather than answer a prompt: every submission is a separate instance. */
function isRepeatableEvent(action: DispatchCommand): boolean {
  return (action.type === "UnAction" && action.data.action.type === "TouchObject")
    || action.type === "SetLoopRecordingKey";
}

/** Structural equality for GameAction — action objects are small plain JSON. */
export function actionsEqual(a: DispatchCommand, b: DispatchCommand): boolean {
  return JSON.stringify(a) === JSON.stringify(b);
}

export function waitingForActorMatches(
  waitingFor: WaitingFor | null,
  gameState: GameState | null,
  actor: number,
): boolean {
  if (!waitingFor || !("data" in waitingFor)) return false;
  const data = waitingFor.data;
  if (typeof data !== "object" || data === null) return false;

  // `waitingPlayer` is the one authority for which field names the seat asked.
  // CR 724: under a turn-control effect (Emrakul, the Promised End;
  // Mindslaver; etc.) that seat can differ from the authenticated actor
  // actually submitting (the controller). The engine keeps
  // `gameState.priority_player` synced to the authorized submitter for every
  // single-actor variant but Resolve All consent, whose submitter is frozen at
  // the proposal (`sync_priority_player_from_waiting_for` in
  // `public_state.rs` runs off `WaitingFor::acting_player()`), so it must be
  // consulted too — otherwise a queued action for e.g. a flashback
  // sacrifice-cost PayCost prompt gets dropped as "stale" purely because the
  // controller's id doesn't match the controlled seat's id (#6431).
  const asked = waitingPlayer(waitingFor);
  if (asked !== null) return asked === actor || gameState?.priority_player === actor;

  const pending = (data as Record<string, unknown>).pending;
  return (
    Array.isArray(pending) &&
    pending.some((entry) => {
      if (typeof entry !== "object" || entry === null) return false;
      return (entry as Record<string, unknown>).player === actor;
    })
  );
}

/** The engine's interaction ids for the viewer's own decision: kept across a key edge, rotated by an answer. */
function viewerDecision(store: ReturnType<typeof useGameStore.getState>, actor: number): string | undefined {
  const ids = actor === getPlayerId() ? store.viewerInteraction?.interactionIds : undefined;
  return ids?.length ? ids.join(",") : undefined;
}

/** Decision ids decide when either side has them; otherwise the prompt object does. */
function sameDecision(
  entry: { decision: string | undefined; waitingFor: WaitingFor | null },
  decision: string | undefined,
  waitingFor: WaitingFor | null,
): boolean {
  return entry.decision !== undefined || decision !== undefined
    ? entry.decision === decision
    : Object.is(entry.waitingFor, waitingFor);
}

function passDropCause(pass: PassBinding | undefined, actor: number, automated: boolean): QueueDropCause | null {
  const store = useGameStore.getState();
  if (!pass || store.waitingFor?.type !== "Priority" || store.gameState?.derived?.pass_destination === null) {
    return "queue-dropped";
  }
  // A press deciding this window may be queued behind an older automatic pass:
  // the pass gives way, or it would take the press's decision first.
  if (
    automated &&
    (isAutomaticPassHeld() ||
      !store.autoPassRecommended ||
      actor !== getPlayerId() ||
      holdsFullControl(effectivePriorityPassingMode()))
  ) {
    return "queue-dropped";
  }
  if ("seq" in pass) {
    if (needsBoundPass(store) || store.lastCommittedSeq !== pass.seq || store.waitingFor !== pass.prompt) {
      return "queue-dropped";
    }
  } else {
    const live = currentPass(store, actor);
    if (!live || live.interactionId !== pass.interactionId ||
      live.response.type !== "choose" ||
      pass.response.type !== "choose" ||
      live.response.data.choiceId !== pass.response.data.choiceId) {
      return "queue-dropped";
    }
  }
  // A lifted card defers an otherwise-live pass without using a send attempt.
  return automated && isCardGestureHeld(useUiStore.getState()) ? "card-gesture-held" : null;
}

function passTurnStillApplies(submission: InteractionSubmission): boolean {
  const live = currentPassTurn(useGameStore.getState());
  return live?.interactionId === submission.interactionId
    && live.response.type === "choose" && submission.response.type === "choose"
    && live.response.data.choiceId === submission.response.data.choiceId;
}

/**
 * Whether an action whose send was lost to an engine failure is sent again on the
 * board the recovery restored. A one-shot priority-mode pick never is: the player
 * may have chosen again while the recovery ran, and an older Auto-pass the engine
 * then holds would outrank the newer pick. The preference sync sends the current
 * choice on the restored board, and the tile shows the mode the engine really holds.
 */
export function replaysAfterRecovery(action: DispatchCommand): boolean {
  return !isInteractionCommand(action) && action.type !== "SetPriorityPassingMode";
}

function isStandingLocalAction(action: DispatchCommand): boolean {
  return action.type === "SetPhaseStops" || action.type === "SetPriorityPassingMode"
    || action.type === "CancelAutoPass" || action.type === "SetMayTriggerAutoChoice"
    || action.type === "SetReplacementAutoChoice" || action.type === "SetLoopRecordingKey"
    // CR 104.3a: a player can concede the game at any time, so a concession answers no prompt.
    || action.type === "Concede";
}

/** A queued action selected at a position whose publication was refused. */
function selectedPositionRefused(next: PendingLocalAction): boolean {
  const selected = next.selection?.position;
  return !!selected && refusedQueuedPosition?.installation === selected.installation
    && refusedQueuedPosition.position === selected.position;
}

function queuedLocalActionDropCause(next: PendingLocalAction): QueueDropCause | null {
  if (!isBoundGameSessionCurrent(next.session)) return "queue-dropped";
  if (isInteractionCommand(next.action)) {
    if (selectedPositionRefused(next)) return "queue-dropped";
    return next.action.type === "PassTurnInteraction" && !passTurnStillApplies(next.action.submission) ? "queue-dropped" : null;
  }
  if (next.pass) {
    return selectedPositionRefused(next) ? "queue-dropped" : passDropCause(next.pass, next.actor, next.automated);
  }
  // An Auto-pass pick lasts until its owner's next expiry boundary. One queued
  // behind work that crossed that boundary, or whose request was replaced while
  // it waited, would otherwise start the mode on the very windows its player
  // was due back at: it is dropped, and the engine checks the boundary again.
  if (next.action.type === "SetPriorityPassingMode" && next.action.data.mode === "AutoPass"
    && (next.stillWanted?.() === false || autoPassBoundaryCrossed(next.action.data.boundary))) return "queue-dropped";
  if (isStandingLocalAction(next.action)) return null;
  if (next.action.type === "UnAction") {
    // CR 400.7: an Un-card touch must target the object's exact live incarnation.
    // A delayed touch queued across a prompt change (such as during Cloudshift)
    // must not trigger a returned permanent that is now a new object.
    if (next.action.data.action.type === "TouchObject") {
      const target = next.action.data.action.data.target;
      const { gameState } = useGameStore.getState();
      const touchable = gameState?.un_actions?.touchable;
      return touchable?.some(
        (t) => t.object_id === target.object_id && t.incarnation === target.incarnation,
      ) ? null : "queue-dropped";
    }
    return null;
  }
  const { gameState, legalActions, waitingFor, localPosition } = useGameStore.getState();
  if (selectedPositionRefused(next)) return "queue-dropped";
  const selected = next.selection?.position;
  const positionChanged = selected && (selected.installation !== localPosition?.installation
    || selected.position !== localPosition.position);
  if (next.decision !== undefined
    ? next.decision === viewerDecision(useGameStore.getState(), next.actor)
    : !positionChanged && Object.is(next.waitingFor, waitingFor)) return null;
  if (!waitingForActorMatches(waitingFor, gameState, next.actor)) return "queue-dropped";
  // A spoken-payment observation is a host-stamped decision the engine
  // validates itself: payment identity, monotonic sequence and the pace
  // deadline. A first click's reply can advance the prompt (fewer sayings
  // owed) while a second rapid click is still queued; that advance does not
  // make the second observation stale. `SayPhrase` is never a legal action the
  // engine mints (it carries host stamps the engine cannot produce), so it
  // cannot rely on the legal-action match below.
  if (
    next.action.type === "SayPhrase" &&
    waitingFor?.type === "UnlessPayment" &&
    waitingFor.data.cost.type === "SayPhrase"
  ) {
    return null;
  }
  if (legalActions.some((action) => actionsEqual(action, next.action))) return null;
  // Resolve All begins from Priority but is deliberately absent from normal
  // legal actions: it opens its own engine-authored consent protocol.
  return (
    next.action.type === "BeginResolveAll" &&
    waitingFor?.type === "Priority" &&
    gameState != null
  ) ? null : "queue-dropped";
}

function isStateLost(err: unknown): boolean {
  return err instanceof AdapterError && err.code === AdapterErrorCode.STATE_LOST;
}

/**
 * Legacy adapter failure for an engine worker that has already been classified
 * as unrecoverably unresponsive. Current worker watchdogs do not reject at 60s;
 * they notify the UI and keep the request alive so the user can continue
 * waiting for a late response.
 */
function isEngineUnresponsive(err: unknown): boolean {
  return err instanceof AdapterError && err.code === AdapterErrorCode.ENGINE_UNRESPONSIVE;
}

/**
 * A benign actor-authorization rejection: the click landed in the same tick
 * that priority/turn shifted, so the engine correctly refused the now-stale
 * action (CR 117 priority / CR 500 turn structure). Nothing mutated engine
 * state, so dispatch treats it as a no-op rather than propagating an error to
 * the many fire-and-forget UI `dispatchAction(...)` call sites (which would
 * otherwise surface as an `unhandledrejection` and pollute crash telemetry).
 */
function isStaleAction(err: unknown): boolean {
  return err instanceof AdapterError && err.code === AdapterErrorCode.STALE_ACTION;
}

function actionErrorMessage(err: unknown): string {
  if (err instanceof AdapterError && err.rejection) return err.rejection.message;
  if (err instanceof Error && err.message) return err.message;
  if (typeof err === "string" && err.length > 0) return err;
  return i18n.t("actionError.unknownEngineError");
}

function actionLabel(action: GameAction): string {
  if (action.type === "ChooseTarget" && action.data.target === null) {
    return i18n.t("actionError.skipTarget");
  }
  return i18n.t("actionError.genericAction");
}

function shouldShowActionError(err: unknown): boolean {
  return !isStateLost(err) && !isEnginePanic(err) && !isEngineUnresponsive(err) && !isStaleAction(err);
}

type StopRun = (state: GameStore) => boolean;

function captureStopRun(state: GameStore, actor: number): StopRun {
  const { gameId, gameSessionGeneration, rewindCount, gameState, viewerInteraction } = state;
  const turn = gameState?.turn_number;
  const mode = gameState?.auto_pass?.[actor];
  const kind = autoPassKind(mode);
  const seats = viewerInteraction?.passTurnCancelSeats ?? [];
  return (current) => {
    if (current.gameId !== gameId || current.gameSessionGeneration !== gameSessionGeneration
      || current.rewindCount !== rewindCount
      || current.waitingFor?.type === "GameOver") return false;
    // A reconnect can briefly have no board. Keep the notice until a new
    // committed board can tell us whether the original run is still armed.
    if (!current.gameState) return true;
    const liveMode = current.gameState.auto_pass?.[actor];
    const ownRun = kind !== "none" && autoPassKind(liveMode) === kind
      && (mode?.type !== "UntilStackEmpty" || (liveMode?.type === "UntilStackEmpty"
        && liveMode.initial_stack_len === mode.initial_stack_len));
    const liveInteraction = current.viewerInteraction;
    const sameTurn = current.gameState.turn_number === turn;
    if (kind === "stackResolving") return ownRun;
    if (!viewerInteraction) return ownRun && (kind !== "turnBoundary" || sameTurn);
    return seats.some((seat) => (!liveInteraction || liveInteraction.passTurnCancelSeats?.includes(seat))
      && (seat === actor ? ownRun && (kind !== "turnBoundary" || sameTurn) : sameTurn));
  };
}

export function reportActionError(err: unknown, action?: GameAction, stopRun?: StopRun): void {
  if (!shouldShowActionError(err)) return;
  if (action?.type === "CancelAutoPass" && err instanceof AdapterError
    && (err.code === AdapterErrorCode.ACTION_NOT_SENT
      || err.code === AdapterErrorCode.ACTION_OUTCOME_UNKNOWN || err.code === "WS_CLOSED")) {
    const stillRunning = stopRun ?? captureStopRun(useGameStore.getState(), getPlayerId());
    if (!stillRunning(useGameStore.getState())) return;
    const notification = {
      title: i18n.t("actionError.stopUnconfirmed"),
      description: i18n.t("actionError.stopAgain"),
      persistent: true,
    };
    useAppNotificationStore.getState().showNotification(notification);
    const stopWatchingGame = useGameStore.subscribe((state) => {
      if (!stillRunning(state)) useAppNotificationStore.getState().clearNotification(notification);
    });
    const stopWatchingToast = useAppNotificationStore.subscribe(({ notification: visible, suspendedNotification }) => {
      if (visible === notification || suspendedNotification === notification) return;
      stopWatchingGame();
      stopWatchingToast();
    });
    return;
  }
  const title = i18n.t("actionError.title", {
    action: action ? actionLabel(action) : i18n.t("actionError.genericAction"),
  });
  if (reportStructuredActionRejection(err, title) !== "not-structured") return;
  useAppNotificationStore.getState().showNotification({
    title,
    description: actionErrorMessage(err),
  });
}

/** Ends what a batch still shows when its snapshot will not become the board.
 *  The piles get their count back first, so that a cue ending here cannot lower it again. */
function refusePresentation(seq: number): void {
  refusePileLoss(seq);
  discardPresentationTail(seq);
}

/**
 * Run one local action and report what became of it. A throw is the refusal of
 * an outcome caller too: it is published here, before this promise rejects, so
 * a later reaction cannot leave a decided refusal outstanding.
 */
async function processAction(
  action: DispatchCommand,
  actor: number,
  generation: DispatchGeneration,
  session: BoundGameSession | null,
  proposal?: AiActionProposal,
  proposalOutcome?: (outcome: "applied" | "stale") => void,
  automated = false,
  selection?: DispatchSelection,
  retry?: DispatchRetry,
  queuedPosition?: string,
  pass?: PassBinding,
  observer?: OutcomeObserver,
): Promise<DispatchOutcome> {
  // The prompt this dispatch marked answered, if it did.
  let marked: WaitingFor | undefined;
  try {
    return await runAction(
      action, actor, generation, session, proposal, proposalOutcome, automated,
      selection, retry, queuedPosition, pass, observer, (prompt) => { marked = prompt; },
    );
  } catch (error) {
    observer?.(isDispatchContextCurrent(generation, session)
      ? { status: "refused", error }
      : { status: "superseded", cause: lostContextCause() });
    throw error;
  } finally {
    // No new board arrived, so the prompt still stands: its dialog comes back.
    const ui = useUiStore.getState();
    if (marked && ui.answeredPrompt === marked && marked === useGameStore.getState().waitingFor) ui.setAnsweredPrompt(null);
  }
}

/** True when `next` asks nobody a choice, so the answered prompt's dialog has no
 *  successor to stay up for. Another seat's prompt does not count: this player
 *  may still be the one answering it (a controlled turn, a delegated vote). */
function handsOver(next: WaitingFor): boolean {
  return next.type === "Priority" || next.type === "GameOver";
}

async function runAction(
  action: DispatchCommand,
  actor: number,
  generation: DispatchGeneration,
  session: BoundGameSession | null,
  proposal: AiActionProposal | undefined,
  proposalOutcome: ((outcome: "applied" | "stale") => void) | undefined,
  automated: boolean,
  selection: DispatchSelection | undefined,
  retry: DispatchRetry | undefined,
  queuedPosition: string | undefined,
  pass: PassBinding | undefined,
  observer: OutcomeObserver | undefined,
  onMarked?: (prompt: WaitingFor) => void,
): Promise<DispatchOutcome> {
  // One terminal outcome per dispatch: the first one decided is recorded and is
  // what every later `decide` returns, so a boundary that lands after the store
  // accepted the pair (see `onAccepted`) cannot rewrite it.
  let recorded: DispatchOutcome | undefined;
  const decide = (outcome: DispatchOutcome): DispatchOutcome => {
    recorded ??= outcome;
    return publishOutcome(recorded, observer);
  };
  // The work's context (generation, bound session, recovery) is gone.
  const lost = () => decide({ status: "superseded", cause: lostContextCause() });
  // Refused before anything reached the engine.
  const dropped = (cause: QueueDropCause = "queue-dropped") => decide({ status: "superseded", cause });
  // A failure the caller must see rejected. Publish the refusal here, where it
  // is decided: the rejection reaches this function's caller a few promise
  // hops later, and a boundary that runs in between must not rewrite it.
  const refuse = (error: unknown): never => {
    decide({ status: "refused", error });
    throw error;
  };
  if (!isDispatchContextCurrent(generation, session)) return lost();
  const { adapter, gameState, gameMode } = useGameStore.getState();
  if (!adapter || !gameState) {
    debugLog("processAction called with no adapter or gameState");
    throw new Error("Game not initialized");
  }

  // 1. Capture snapshot before WASM call
  const snapshot = useAnimationStore.getState().captureSnapshot();
  currentSnapshot = snapshot;
  const prompt = useGameStore.getState().waitingFor;

  // 2. Save undo history if applicable. Five conditions must hold:
  //    a) Action is unrevealed-information (UNDOABLE_ACTIONS).
  //    b) Single-player — rewinding one client desyncs multiplayer.
  //    c) Stack is currently empty. Checkpoints exist only at stack-empty
  //       boundaries so undo always lands before the activation/trigger
  //       sequence that put things on the stack, never mid-resolution.
  //    d) Actor is not an AI seat — machine passes would fill the ring with
  //       states the AI loop instantly re-applies, so undo would land nowhere.
  //    e) Not loop-automated (auto-pass) — same re-application one beat later.
  const { aiSeatIds } = useGameStore.getState();
  const shouldSaveHistory =
    UNDOABLE_ACTIONS.has(action.type) &&
    !isAuthorityRemote(gameMode) &&
    !aiSeatIds.includes(actor) &&
    !automated;

  const binding = getLocalGameBinding();
  if (!binding && adapter.mutateLocal && !isAuthorityRemote(gameMode)) return lost();
  if (binding && useGameStore.getState().pendingUndoId !== null) return decide({ status: "superseded", cause: "undo" });
  const checkpointPromise = !binding && shouldSaveHistory && gameState.stack.length === 0
    ? capturePlayableCheckpoint(adapter).catch(() => undefined)
    : null;
  let receipt: Extract<LocalMutationResult, { kind: "completed" }> | undefined;
  let result: Awaited<ReturnType<EngineAdapter["submitAction"]>>;
  let arrival: EventArrival;
  let snapshotResult: EngineSnapshot;
  const sentOwner = useGameStore.getState();
  const sentClaim = currentEngineClaim();
  const sentOwnerCurrent = () => {
    const current = useGameStore.getState();
    return sentClaim === currentEngineClaim() && current.adapter === adapter
      && current.gameId === sentOwner.gameId && current.gameSessionGeneration === sentOwner.gameSessionGeneration
      && current.rewindCount === sentOwner.rewindCount;
  };
  const typedOwnerRetained = () => !!binding && isCurrentDispatchGeneration(generation)
    && isBoundGameSessionCurrent(session) && retainsLocalGameBinding(binding)
    // A refused rewind can advance the scalar claim while preserving this
    // exact installation. Only a retained recovery needs the old sent claim.
    && (sentOwnerCurrent() || (isLocalGameBindingCurrent(binding) && !isEngineRecovering(useGameStore.getState())));
  const canPresentTyped = () => !!binding && typedOwnerRetained() && isLocalGameBindingCurrent(binding)
    && isDispatchContextCurrent(generation, session) && useGameStore.getState().pendingUndoId === null;
  // Not `animatedBatches`: a hidden tab asks for the banner but queues no animation.
  let boardPresented = false;
  let skipOwnPhasing = action.type === "SayPhrase";
  let startPhasing: (() => void) | undefined;
  // Steps 5-7 for this dispatch's own board, at most once (`boardPresented`).
  // `committed`: the store already shows the board, so its beats sound at once, as at instant speed, and nothing moves.
  const presentOwnBoard = async (events: GameEvent[], snapshot: EngineSnapshot, committed: boolean): Promise<RegenerationRingTarget[]> => {
    boardPresented = true;
    const newState = snapshot.state;
    const turnEvent = events.filter((e) => e.type === "TurnStarted").at(-1);

    // 5. Flash turn banner directly (bypasses animation queue for reliability)
    if (turnEvent) flashTurnBanner(newState, turnEvent.data);

    // A hidden tab (e.g. a P2P host whose AI keeps acting in the background)
    // skips presentation entirely: queued animation steps, notices and SFX would
    // only pile up behind throttled timers and replay stale on return.
    // SayPhrase actions are real-time spoken observations: skip presentation and animation
    // delays so subsequent sayings are not blocked behind earlier acknowledgements.
    const skipPresentation = isDocumentHidden() || action.type === "SayPhrase";
    skipOwnPhasing ||= skipPresentation;

    // 5b. Surface in-game dice/coin rolls out-of-band (DiceRollOverlay), the same
    // way the turn banner bypasses the animation queue. These events are marked
    // NON_VISUAL so normalizeEvents skips them below.
    // The same presentation runs when the store commits a delivered receipt
    // (a publication this dispatch did not make), once per batch.
    // A stale correlated reply carries an older board's events, so it shows none.
    if (!result.stale) presentBatchOnce(receipt ?? events, events);

    // 6. Normalize events into animation steps
    const pacingMultipliers = usePreferencesStore.getState().pacingMultipliers;
    const normalized = skipPresentation
      ? null
      : normalizeEvents(events, {
          pacingMultipliers,
          announcementState: newState,
          // `gameState` was read before the action was submitted: this is the pre-event state.
          preEventState: gameState,
          postEventState: newState,
          skipBoardMotion: skipsDrawMotion() || result.delivery !== undefined,
          skipDrawMotion: skipsDrawMotion(),
          quietRemovalPresentation: skipsDrawMotion() ? "instant" : useAnimationStore.getState().cardVfxReady ? "webgl" : "classic",
        });
    const steps = normalized ?? [];
    // A stale reply's events are not this board's. A board the store already shows still wears its rings.
    const pendingRegenerationRings = !normalized || result.stale
      ? []
      : regeneratedObjects(events, newState);

    // 7. Play animations through the Director, which owns the one clock. It
    //    applies speed × stack pressure once (so the snapshot cannot commit
    //    before the last beat of this action), plays each beat's SFX when that
    //    beat starts, and handles speed 0 and a hidden tab by queueing nothing.
    //    Trailing all-targets-illegal reports have no timed beat: show them last
    //    and commit without waiting for a step render or timer.
    const { timed, reports } = splitTrailingReports(steps);
    const clears = targetsIllegalClearCount();
    if (!skipPresentation) animatedBatches.add(events);
    if (committed) for (const step of timed) audioManager.playSfxForStep(step.effects);
    else if (timed.length > 0) {
      // The engine has taken the answer: the dialog need not sit over the animations.
      // Not for an old reply, whose events belong to an earlier board.
      if (prompt && isHostDialogPrompt(prompt, gameState.objects) && !result.stale && actor === getPlayerId()
        && waitingForActorMatches(prompt, gameState, actor) && handsOver(newState.waiting_for)) {
        useUiStore.getState().setAnsweredPrompt(prompt);
        onMarked?.(prompt);
      }
      await director.play({
        steps: timed, snapshotSeq: snapshot.seq, state: newState, events,
        legalActionsByObject: snapshot.legalResult.legalActionsByObject,
      });
    }
    // An undo, a lost connection or a newer board during those steps drops them.
    const lastSeq = useGameStore.getState().lastCommittedSeq;
    if (reports.length > 0 && isDispatchContextCurrent(generation, session)
      && targetsIllegalClearCount() === clears && lastSeq < snapshot.seq) {
      director.presentImmediately({ steps: reports, snapshotSeq: snapshot.seq, state: newState });
    }
    return pendingRegenerationRings;
  };
  let publication: ReturnType<typeof watchLocalMutationPublication> | undefined;
  const finishTyped = async (completed: Extract<LocalMutationResult, { kind: "completed" }>, events: GameEvent[]): Promise<DispatchOutcome> => {
    if (!binding || !publication) return lost();
    if (!typedOwnerRetained()) publication.cancel();
    else requestLocalMutationPublication(binding, completed);
    const accepted = await publication.promise;
    if (cancelLocalPublication === publication.cancel) cancelLocalPublication = undefined;
    if (!typedOwnerRetained()) return lost();
    if (!accepted) {
      // The engine took the action, but its pair was refused publication, so
      // nothing on screen carries its effect: not applied, whether or not the
      // pair could be read.
      refusedQueuedPosition = useGameStore.getState().localPosition;
      return decide({ status: "superseded", cause: "stale-commit" });
    }
    // A board the store published without this dispatch's presentation (a retried read).
    const shown = binding.delivered.get(completed)?.snapshot;
    if (shown && !boardPresented && shown.localPosition?.position === completed.after?.position && canPresentTyped()) {
      const presented = presentOwnBoard(events, shown, true);
      if (canPresentTyped() && !skipOwnPhasing) startPhasing?.();
      const rings = await presented;
      // Rings only while the board the store published is still the one shown.
      if (canPresentTyped() && useGameStore.getState().lastCommittedSeq === shown.seq) {
        startRegenerationRings(rings, shown.seq);
        commitPresentationTail(shown.seq);
      }
    }
    if (canPresentTyped() && !skipOwnPhasing) startPhasing?.();
    if (canPresentTyped()) playGameOverStinger(events);
    else if (events.some((event) => event.type === "GameOver")) {
      const presentationClaim = currentEngineClaim();
      void waitForLocalPublication(binding).then((allowed) => {
        if (allowed && presentationClaim === currentEngineClaim() && canPresentTyped()) {
          playGameOverStinger(events);
        }
      });
    }
    return decide({ status: "applied" });
  };
  if (retry && (binding !== retry.binding || binding.position?.position !== retry.position)) return dropped();
  if (queuedPosition && (binding !== selection?.binding || binding?.position?.position !== queuedPosition)) return dropped();
  // CR 117.4: a pass is revalidated against the live offer immediately before
  // it is sent; one whose offer has moved on is dropped.
  if (pass) {
    const cause = passDropCause(pass, actor, automated);
    if (cause) return dropped(cause);
  }
  if (action.type === "PassTurnInteraction" && !passTurnStillApplies(action.submission)) return dropped();
  const promptInteraction = action.type === "PromptInteraction";
  const failureReason = promptInteraction ? "interaction" : "submitAction";
  const resyncReason = promptInteraction ? "interaction-resync" : "action-resync";
  const interactionPass = isInteractionCommand(action)
    ? action.submission : pass && "interactionId" in pass ? pass : undefined;
  if (binding) {
    const before = binding.position ?? undefined;
    let trusted: LocalGameBinding["trusted"];
    const witness: LocalMutationWitness = { onPost: () => {
      const current = useGameStore.getState();
      if (isInteractionCommand(action) || proposal || retry || selection?.binding !== binding || selection.claim !== currentEngineClaim()
        || selection.actor !== actor || selection.position.position !== binding.position?.position
        || selection.position.position !== current.localPosition?.position
        || selection.prompt !== JSON.stringify(current.waitingFor)
        || !waitingForActorMatches(current.waitingFor, current.gameState, actor)
        || binding.submitted.size || binding.trusted?.context.position !== selection.position.position) return;
      trusted = binding.trusted;
    } };
    let localResult: LocalMutationResult;
    try {
      localResult = await submitLocalMutation(binding, isInteractionCommand(action)
        ? { kind: "interaction", actor, submission: action.submission }
        : proposal
          ? { kind: "proposal", proposal }
          : interactionPass
            ? { kind: "interaction", actor, submission: interactionPass }
            : { kind: "action", actor, action }, shouldSaveHistory, retry?.position ?? queuedPosition, witness);
    } catch (error) {
      if (witness.sentClaim !== undefined && (isEnginePanic(error) || isStateLost(error))) {
        await handleOwnedLocalEngineFailure(error, binding, failureReason, false, witness.sentClaim, abandonForRecovery);
        // The recovery that ran did not resubmit this action: a recovery that
        // fenced the work settled it first, otherwise it is refused with the failure.
        return isDispatchContextCurrent(generation, session) ? decide({ status: "refused", error }) : lost();
      }
      if (!isDispatchContextCurrent(generation, session) || !await waitForLocalPublication(binding)) return lost();
      await handleOwnedLocalEngineFailure(error, binding, failureReason);
      return refuse(error);
    }
    if (localResult.kind === "notApplied" && localResult.disposition === "lost" && witness.sentClaim !== undefined) {
      const recovery = await attemptOwnedStateRehydrate(binding, abandonForRecovery, witness.sentClaim, failureReason);
      const proof = recovery.kind === "installed" ? recovery.retryProof : undefined;
      if (replaysAfterRecovery(action)
        && recovery.kind === "installed" && trusted && selection && proof?.source === trusted
        && proof.oldPosition.installation === selection.position.installation
        && proof.oldPosition.position === selection.position.position
        && proof.oldPosition.gameNumber === proof.newPosition.gameNumber
        && proof.oldPosition.turnNumber === proof.newPosition.turnNumber
        && selection.prompt === JSON.stringify(persistedGameStateView(trusted.state).waiting_for)
        && selection.prompt === JSON.stringify(recovery.snapshot.state.waiting_for)
        && waitingForActorMatches(recovery.snapshot.state.waiting_for, recovery.snapshot.state, actor)
        && isLocalGameBindingCurrent(recovery.binding)) {
        // The recovery fence settled this caller as `recovery` before the replay
        // ran, so the replay's own outcome is not this caller's.
        return decide(await dispatchActionInternal(action, actor, { adapter, generation: recovery.binding.generation },
          undefined, proposalOutcome, automated, { binding: recovery.binding, position: proof.newPosition.position },
          observer !== undefined));
      }
      // The board was restored but this action was not resubmitted: not applied.
      return isDispatchContextCurrent(generation, session)
        ? decide({ status: "refused", error: localMutationRejection(localResult) })
        : lost();
    }
    if (localResult.kind === "completed" && localResult.outcome.status === "applied"
      && witness.sentClaim !== undefined && typedOwnerRetained()) {
      receipt = localResult;
      // The store accepting the pair is the decision: a boundary a subscriber
      // queues on seeing the new position runs before this function resumes
      // from the publication promise, and must not rewrite what was shown.
      const applied = localResult.outcome.result;
      const completed = localResult;
      publication = watchLocalMutationPublication(binding, completed, typedOwnerRetained, (exact) => {
        const delivered = binding.delivered.get(completed);
        if (exact && !skipOwnPhasing && !applied.stale && !applied.delivery && delivered?.batch.receipts.at(-1) === completed) {
          startPhasing = preparePhasingCues(delivered.snapshot, applied.events);
        }
        decide(exact ? { status: "applied" } : { status: "superseded", cause: "stale-commit" });
      });
      cancelLocalPublication = publication.cancel;
    } else if (!isDispatchContextCurrent(generation, session) || !await waitForLocalPublication(binding)
      || !isDispatchContextCurrent(generation, session)) return lost();
    const rejection = localMutationRejection(localResult);
    if (rejection) {
      if (isStaleAction(rejection)
        || (localResult.kind === "completed" && localResult.before.position !== localResult.after?.position)) {
        await requestLocalForwardRecovery(binding, before, (error) => {
          void handleOwnedLocalEngineFailure(error, binding, resyncReason, true);
        });
      }
      if (!isLocalGameBindingCurrent(binding)) return lost();
      if (isStaleAction(rejection)) {
        proposalOutcome?.("stale");
        return decide({ status: "refused", error: rejection });
      }
      return refuse(rejection);
    }
    if (!receipt || localResult.kind !== "completed" || localResult.outcome.status !== "applied") {
      proposalOutcome?.("stale");
      return dropped();
    }
    proposalOutcome?.("applied");
    result = localResult.outcome.result;
    arrival = arrivedNow(result.events);
    if (receipt.pair?.kind !== "read") return finishTyped(receipt, result.events);
    snapshotResult = receipt.pair.snapshot;
  } else {
    // Throws what the caller must see rejected; otherwise returns the outcome.
    const handleLost = async (error: unknown, reason: string): Promise<DispatchOutcome> => {
      if (!sentOwnerCurrent()) return lost();
      if (isEnginePanic(error)) {
        await routePanic(`${reason}-panic`, error.panic, abandonForRecovery, sentClaim);
        if (isDispatchContextCurrent(generation, session)) return refuse(error);
        return lost();
      }
      if (isStateLost(error)) {
        const recovered = await attemptStateRehydrate(abandonForRecovery, sentClaim);
        if (!recovered && sentOwnerCurrent() && isDispatchContextCurrent(generation, session)) {
          notifyEngineLost(reason);
          return refuse(error);
        }
        // The restored board is committed by the recovery; this action is not
        // resubmitted, so nothing shows its effect. The recovery's fence has
        // already settled outcome callers as `recovery`.
        return lost();
      }
      if (!isDispatchContextCurrent(generation, session)) return lost();
      if (isStaleAction(error)) return decide({ status: "refused", error });
      if (isEngineUnresponsive(error)) notifyEngineLost(`${reason}-timeout`);
      return refuse(error);
    };
    try {
      if (interactionPass) {
        if (!adapter.submitInteraction) {
          if (!promptInteraction) return dropped();
          return refuse(new AdapterError(
            AdapterErrorCode.UNSUPPORTED,
            "This game connection does not support interaction responses",
            false,
          ));
        }
        result = await adapter.submitInteraction(interactionPass, actor);
      } else if (!proposal) {
        if (isInteractionCommand(action)) return dropped();
        result = await adapter.submitAction(action, actor);
      } else {
        if (!adapter.submitAiActionProposal) {
          throw new Error("Current adapter cannot submit engine-issued AI proposals");
        }
        const outcome = await adapter.submitAiActionProposal(proposal);
        if (!sentOwnerCurrent() || !isDispatchContextCurrent(generation, session)) return lost();
        if (outcome.status === "stale") {
          proposalOutcome?.("stale");
          return dropped();
        }
        if (outcome.status === "rejected") throw actionRejectionError(outcome.rejection);
        result = outcome.result;
        proposalOutcome?.("applied");
      }
    } catch (error) {
      return handleLost(error, failureReason);
    }
    arrival = arrivedNow(result.events, result.stale);
    if (!sentOwnerCurrent() || !isDispatchContextCurrent(generation, session)) return lost();
    try {
      snapshotResult = await adapter.getSnapshot();
    } catch (error) {
      return handleLost(error, "getSnapshot");
    }
    if (!sentOwnerCurrent() || !isDispatchContextCurrent(generation, session)) return lost();
    const { gameId } = useGameStore.getState();
    if (gameId) void saveAuthoritativeGame(gameId, adapter, snapshotResult.state);
  }
  const { events } = result;
  if (binding && receipt && (!canPresentTyped() || localMutationWasPublished(binding, receipt))) {
    return finishTyped(receipt, events);
  }
  if (!isDispatchContextCurrent(generation, session)) return lost();
  const newState = snapshotResult.state;
  if (!automated && !aiSeatIds.includes(actor) && !result.stale
    && (gameState.stack.length !== newState.stack.length
      || gameState.stack.some((entry, index) => entry.id !== newState.stack[index].id))) {
    endTargetsIllegalHolds();
  }

  // 3c. Feed the throughput tracker: count stack entries that left the stack
  //     this action (resolved, countered, or otherwise removed), id-diffed so a
  //     resolution that spawns replacement triggers still counts even when net
  //     stack length is unchanged. Drives rate-based pacing for the
  //     low-depth-high-churn loops the depth signal can't see (Exquisite Blood +
  //     Sanguine Bond and friends). Single-dispatch resolves one item per pass;
  //     the batch path feeds its own gross count below.
  const nextStackIds = new Set(newState.stack.map((e) => e.id));
  const resolvedCount = gameState.stack.reduce(
    (n, e) => (nextStackIds.has(e.id) ? n : n + 1),
    0,
  );
  if (resolvedCount > 0) recordStackResolutions(resolvedCount);

  // 4. Checkpoint: save trusted post-action state on turn boundaries for
  // debug restore. Rendered screen states are viewer projections the restore
  // ingress rejects, so turn checkpoints capture the engine-authored envelope
  // like undo checkpoints do. Post-action: the TurnStarted event fired during
  // this action, so "saved at turn start" is the state where the new turn
  // began. Best-effort: a failed capture skips this boundary.
  const turnsStarted = events.filter((e) => e.type === "TurnStarted");
  const turnEvent = turnsStarted[turnsStarted.length - 1];
  const position = snapshotResult.localPosition;
  const turnCheckpoint = binding && receipt
    ? await captureLocalMutation(binding, receipt)
    : position?.scope && turnEvent?.data.turn_number === position.turnNumber
      ? await adapter.captureLocalCheckpoint?.(position.position).catch(() => undefined)
      : undefined;
  if (!binding && !adapter.mutateLocal && turnEvent && turnEvent.data.turn_number !== position?.turnNumber) {
    await captureTrustedCheckpoint(adapter).catch(() => null);
  }
  if (binding && receipt && (!canPresentTyped() || localMutationWasPublished(binding, receipt))) {
    return finishTyped(receipt, events);
  }
  if (!isDispatchContextCurrent(generation, session)) return lost();

  const pendingRegenerationRings = await presentOwnBoard(events, snapshotResult, false);

  // 8. Commit the snapshot captured in step 3b — the pair, together.
  //
  // There is deliberately NO second engine fetch here. Re-reading legal actions
  // after the animation window is what created the mixed-epoch pair in the first
  // place. Recovery for a state lost *during* the animation window is now lazy:
  // the next engine call classifies and recovers, exactly as it already does for
  // every other window between calls.
  //
  // The commit is revision-gated, so if a newer commit landed mid-animation
  // (a remote update, an AI-loop advance),
  // THIS older pair is dropped rather than clobbering it.
  if (binding && receipt) {
    const committedSeqBefore = useGameStore.getState().lastCommittedSeq;
    if (canPresentTyped()) {
      publishLocalMutation(binding, receipt, snapshotResult, turnCheckpoint?.kind === "captured" ? turnCheckpoint : undefined,
        result.delivery === undefined);
      if (canPresentTyped() && !skipOwnPhasing) startPhasing?.();
    }
    const outcome = await finishTyped(receipt, events);
    if (outcome.status === "applied" && useGameStore.getState().lastCommittedSeq === snapshotResult.seq
      && snapshotResult.seq > committedSeqBefore) {
      startRegenerationRings(pendingRegenerationRings, snapshotResult.seq);
      commitPresentationTail(snapshotResult.seq);
    } else refusePresentation(snapshotResult.seq);
    return outcome;
  } else {
    if (!isDispatchContextCurrent(generation, session)) {
      refusePresentation(snapshotResult.seq);
      return lost();
    }
    const checkpoint = checkpointPromise ? await checkpointPromise : null;
    if (!isDispatchContextCurrent(generation, session)) {
      refusePresentation(snapshotResult.seq);
      return lost();
    }
    // The engine applied this command, but this client was handed no board for
    // it: the snapshot read is the adapter's earlier one, so the command's effect
    // is not shown. The void caller still sees the legacy resolution below.
    // A no-op acknowledgement produced no board either: the snapshot read is the
    // adapter's previous one, whichever way the revision gate treats it.
    const shown: DispatchOutcome = result.delivery === "withheld"
      ? { status: "superseded", cause: "state-withheld" }
      : result.delivery === "no-op"
        ? { status: "superseded", cause: "no-op" }
        : result.delivery === "advanced"
          ? { status: "superseded", cause: "later-board" }
          : { status: "applied" };
    const committedSeqBefore = useGameStore.getState().lastCommittedSeq;
    const advancedMoments = snapshotResult.seq > committedSeqBefore
      ? advancedMomentReceipt(snapshotResult, committedSeqBefore, arrival,
        result.delivery === "advanced" && !result.stale && adapter.queuedMomentPublication === "ordered-authority")
      : undefined;
    // The disposition is recorded at the store's commit boundary, before any
    // subscriber hears of the new board, so work a subscriber starts on it
    // (even synchronously) cannot settle an accepted board as abandoned.
    const committed = useGameStore.getState().commitEngineSnapshot(snapshotResult, {
      deliveries: [{ events, logEntries: result.log_entries }],
      presentedEvents: shown.status === "applied" ? events : undefined,
      announcedEvents: announcedSince(arrival),
      advancedMoments,
      undoCheckpoint: checkpoint ?? undefined,
      turnCheckpoint: turnCheckpoint?.kind === "captured" ? turnCheckpoint : undefined,
      extraState: { restoredStackAutomation: null },
      onAccepted: () => {
        if (shown.status === "applied" && !skipOwnPhasing && !result.stale) {
          startPhasing = preparePhasingCues(snapshotResult, events);
        }
        boardAcceptedOutcomes.add(shown);
        decide(shown);
      },
    });
    if (committed && isDispatchContextCurrent(generation, session)) startPhasing?.();
    if (shown.status === "superseded") {
      debugLog(`processAction: ${action.type} answered without a board for it (${shown.cause})`, "warn");
    }
    // The engine applied this action, but the revision gate kept the pair out
    // while the presentation ran, because a newer one won: not the pair shown.
    const outcome = committed || shown.status === "superseded"
      ? decide(shown)
      : decide({ status: "superseded", cause: "stale-commit" });
    // The legacy terminal audio follows the commit attempt, not its disposition.
    playGameOverStinger(events, newState);
    if (committed) {
      if (shown.status === "applied" && snapshotResult.seq > committedSeqBefore) {
        startRegenerationRings(pendingRegenerationRings, snapshotResult.seq);
      }
      commitPresentationTail(snapshotResult.seq);
    } else refusePresentation(snapshotResult.seq);
    return outcome;
  }
}

function playGameOverStinger(events: GameEvent[], state = useGameStore.getState().gameState): void {
  const gameOverEvent = events.find((e) => e.type === "GameOver");
  if (!gameOverEvent) return;
  const { winner } = gameOverEvent.data;
  const me = getPlayerId();
  if (winner === null || me === SPECTATOR_PLAYER_ID) {
    // A draw, or a spectator who neither won nor lost: just fade out.
    audioManager.stopMusic(2.0);
  } else {
    const won = isGameVictory(winner, me, state?.derived);
    audioManager.playStinger(won ? "victory" : "defeat");
  }
}

/** The decision an action is admitted against, read from the live store. */
function admissionContext(action: DispatchCommand, actor: number) {
  const store = useGameStore.getState();
  const binding = getLocalGameBinding();
  const position = store.localPosition;
  return {
    action: !isInteractionCommand(action) && actor === getPlayerId() ? applySpellPaymentPreference(action) : action,
    waitingFor: store.waitingFor,
    decision: viewerDecision(store, actor),
    selection: binding && position?.installation === binding.installation
      ? { binding, position, claim: currentEngineClaim(), actor, prompt: JSON.stringify(store.waitingFor) }
      : undefined,
  };
}

/** Queues a run's next action at the head, admitted against the decision it answers now; false once the run is over. */
function continueRun({ actor, run, settle, reject }: PendingLocalAction | PendingRun): boolean {
  const action = run?.();
  if (!action) return false;
  pendingQueue.unshift({ kind: "local", actor, session: null, automated: false, quiet: false, run, settle, reject, ...admissionContext(action, actor) });
  return true;
}

async function processQueue(generation: DispatchGeneration): Promise<void> {
  while (isCurrentDispatchGeneration(generation) && pendingQueue.length > 0) {
    const next = pendingQueue.shift()!;
    try {
      if (next.kind === "run") {
        if (!continueRun(next)) next.settle({ status: "superseded", cause: "queue-dropped" });
        continue;
      }
      if (next.kind === "local") {
        const cause = queuedLocalActionDropCause(next);
        if (cause) {
          debugLog(`dropping queued action ${next.action.type}: ${cause}`);
          next.settle({ status: "superseded", cause });
          continue;
        }
        // An action chosen on the board an undo is taking back, queued before
        // the press, must not reach the engine either: the undo's request may
        // already be ahead of it, so it would land on the restored game. This is
        // the refusal `dispatchAction` makes on entry (see `undoLastAction`),
        // made again here, since the queue drains while the engine answers.
        if (useGameStore.getState().pendingUndoId !== null
          && (next.session === null || isInteractionCommand(next.action))) {
          debugLog(`queued action refused during an undo: ${next.action.type}`, "info");
          next.settle({ status: "superseded", cause: "undo" });
          continue;
        }
        inFlightLocalAction = {
          action: next.action,
          actor: next.actor,
          session: next.session,
          waitingFor: next.waitingFor,
          decision: next.decision,
          automated: next.automated,
        };
        const position = useGameStore.getState().localPosition;
        const selected = next.selection?.position;
        const crossedPosition = selected && position && (selected.installation !== position.installation
          || selected.position !== position.position);
        const revalidatedPosition = crossedPosition && next.action.type !== "UnAction" && !isStandingLocalAction(next.action)
          ? position.position : undefined;
        try {
          const outcome = await processAction(
            next.action,
            next.actor,
            generation,
            next.session,
            next.proposal,
            next.proposalOutcome,
            next.automated,
            next.selection,
            next.retry,
            revalidatedPosition,
            next.pass,
            next.observer,
          );
          if (!(isCurrentDispatchGeneration(generation) && continueRun(next))) next.settle(outcome);
        } finally {
          if (isCurrentDispatchGeneration(generation)) inFlightLocalAction = null;
        }
        continue;
      }
      await processRemoteUpdateInner(
        next.snapshot,
        next.arrivals,
        generation,
        next.rewindPublication,
        next,
      );
      next.resolve();
    } catch (err) {
      if (!isCurrentDispatchGeneration(generation)) {
        if (next.kind === "remote") next.resolve();
        else next.settle({ status: "superseded", cause: lostContextCause() });
        return;
      }
      debugLog(`processQueue error (${next.kind}): ${err instanceof Error ? err.message : String(err)}`);
      if (next.kind === "local" && !next.quiet) {
        reportActionError(err, isInteractionCommand(next.action) ? undefined : next.action, next.stopRun);
      }
      next.reject(err);
      // If processAction escalated to Layer 3 (notifyEngineLost already
      // fired), drain the rest of the queue with the same error. Without
      // this, each remaining item would attempt its own recovery, each
      // one failing and re-firing notifyEngineLost — the modal is
      // de-duped but the log becomes noisy and we waste cycles on doomed
      // rehydrates. User is about to reload; nothing in this queue is
      // going to succeed.
      if (isStateLost(err) || isEnginePanic(err) || isEngineUnresponsive(err)) {
        // Drain on ENGINE_PANIC / ENGINE_UNRESPONSIVE too: each queued action
        // would otherwise hit its own catch + (no-op) recovery + re-throw,
        // doubling the noise for an unrecoverable failure. The first item
        // already fired notifyEngineLost (captured panic, or the timeout
        // recovery prompt) — a wedged worker won't service the rest either.
        while (pendingQueue.length > 0) {
          const stale = pendingQueue.shift()!;
          stale.reject(err);
        }
        break;
      }
    }
  }
  if (isCurrentDispatchGeneration(generation)) setAnimating(false);
}

/**
 * Standalone dispatch function with snapshot-animate-update flow.
 *
 * Flow per dispatch:
 * 1. Mutex gate — queue if already animating
 * 2. Capture snapshot of all card positions
 * 3. Call WASM via adapter.submitAction
 * 4. Normalize events into AnimationSteps
 * 5. Play animations (unless speed is 'instant')
 * 6. Update game state in gameStore
 * 7. Release mutex, process next queued action
 */
/**
 * Dispatch `action` on behalf of `actor`. `actor` defaults to the local
 * human's seat (`getPlayerId()`); the AI controller overrides it with the
 * AI seat's PlayerId so the engine accepts the action as coming from that
 * seat instead of the human.
 *
 * The engine itself enforces `actor === authorized_submitter(state)`, so a
 * misrouted action fails cleanly rather than silently applying as the
 * wrong player.
 *
 * `automated` marks loop-issued passes (auto-pass) rather than
 * player-initiated actions; they skip undo checkpoints (the loop would
 * re-apply the restored state one beat later) but are otherwise identical.
 */
async function dispatchActionInternal(
  action: DispatchCommand,
  actor: number,
  session: BoundGameSession | null,
  proposal?: AiActionProposal,
  proposalOutcome?: (outcome: "applied" | "stale") => void,
  automated = false,
  retry?: DispatchRetry,
  quiet = false,
  observer?: OutcomeObserver,
  stillWanted?: () => boolean,
): Promise<DispatchOutcome> {
  try {
    return await admitAction(action, actor, session, proposal, proposalOutcome, automated, retry, quiet, observer, stillWanted);
  } catch (error) {
    // Also covers a failure before active processing begins.
    observer?.({ status: "refused", error });
    throw error;
  }
}

/** The refusals a local command meets on entry, before the decision it answers is read. */
function entryRefusal(action: DispatchCommand | undefined, actor: number, session: BoundGameSession | null): DispatchOutcome | undefined {
  if (!isBoundGameSessionCurrent(session)) return { status: "superseded", cause: "abandoned" };
  const { gameMode, pendingUndoId } = useGameStore.getState();
  const engineRecovering = isEngineRecovering(useGameStore.getState());
  if (gameMode === "spectate" || actor === SPECTATOR_PLAYER_ID) return { status: "superseded", cause: "abandoned" };
  // An action chosen on the board an undo is taking back must not reach the
  // engine, which may already hold the restored game (see `undoLastAction`).
  // Session-bound preferences on legacy adapters still go through. The local
  // adapter admits them after release of the owned Undo fence.
  const boardBound = session === null || (action !== undefined && isInteractionCommand(action));
  if (pendingUndoId !== null && boardBound) {
    debugLog(`dispatch refused during an undo: ${action?.type ?? "run"}`, "info");
    return { status: "superseded", cause: "undo" };
  }
  // The same holds while recovery restores a save: the engine already holds
  // the restored game and a click on the old board would be dropped with it.
  if (engineRecovering && boardBound) {
    debugLog(`dispatch refused during engine recovery: ${action?.type ?? "run"}`, "info");
    return { status: "superseded", cause: "recovery" };
  }
  return undefined;
}

async function admitAction(
  action: DispatchCommand,
  actor: number,
  session: BoundGameSession | null,
  proposal: AiActionProposal | undefined,
  proposalOutcome: ((outcome: "applied" | "stale") => void) | undefined,
  automated: boolean,
  retry: DispatchRetry | undefined,
  quiet: boolean,
  observer: OutcomeObserver | undefined,
  stillWanted: (() => boolean) | undefined,
): Promise<DispatchOutcome> {
  const decide = (outcome: DispatchOutcome) => publishOutcome(outcome, observer);
  const refused = entryRefusal(action, actor, session);
  if (refused) return decide(refused);

  // Snapshot the decision that caused this action. The same action from the
  // same actor is a duplicate only while it answers the same decision.
  const currentDecision = useGameStore.getState();
  const stopRun = action.type === "CancelAutoPass" ? captureStopRun(currentDecision, actor) : undefined;
  const { action: submittedAction, waitingFor: currentWaitingFor, decision, selection } = admissionContext(action, actor);
  // CR 117.4: a Priority pass answers the engine's current pass offer, not the
  // client's memory of it. Without an offer for this actor there is nothing to
  // send, so the pass is dropped rather than guessed.
  let pass: PassBinding | undefined;
  if (!proposal && action.type === "PassPriority" && currentWaitingFor?.type === "Priority") {
    pass = needsBoundPass(currentDecision)
      ? currentPass(currentDecision, actor)
      : { seq: currentDecision.lastCommittedSeq, prompt: currentWaitingFor };
    const cause = passDropCause(pass, actor, automated);
    if (cause) {
      debugLog(`dropping PassPriority: ${cause}`, "info");
      return decide({ status: "superseded", cause });
    }
  }
  if (action.type === "PassTurnInteraction" && !passTurnStillApplies(action.submission)) {
    return decide({ status: "superseded", cause: "queue-dropped" });
  }

  if (isAnimating) {
    if (submittedAction.type === "SayPhrase") {
      return processAction(
        submittedAction,
        actor,
        dispatchGeneration,
        session,
        proposal,
        proposalOutcome,
        automated,
      );
    }
    // A repeat of the actor's latest player-issued command answering the same
    // decision is a duplicate; a changed decision is new even when the payload
    // is structurally identical. An Un-card touch is an event, not a decision:
    // each one is its own instance, so it is never a duplicate.
    if (!isRepeatableEvent(submittedAction)) {
      const issued: IssuedLocalAction[] = inFlightLocalAction ? [inFlightLocalAction] : [];
      for (const pending of pendingQueue) if (pending.kind === "local") issued.push(pending);
      const mine = issued.filter((c) => c.actor === actor && sameBoundGameSession(c.session, session)
        && !c.automated && !isRepeatableEvent(c.action));
      const latest = mine[mine.length - 1];
      if (latest && actionsEqual(latest.action, submittedAction) && sameDecision(latest, decision, currentWaitingFor)) {
        return decide({ status: "superseded", cause: "duplicate" });
      }
    }
    if (isAnimating) debugLog(`dispatch queued (mutex held): ${submittedAction.type}, queue=${pendingQueue.length}`, "warn");
    const queued = new Promise<DispatchOutcome>((resolve, reject) => {
      pendingQueue.push({
        kind: "local",
        action: submittedAction,
        actor,
        session,
        waitingFor: currentWaitingFor,
        decision,
        selection, retry,
        proposal,
        proposalOutcome,
        automated,
        pass,
        observer,
        quiet,
        stopRun,
        stillWanted,
        // The decision reaches an outcome caller before the promise settles.
        settle: (outcome) => {
          observer?.(outcome);
          resolve(outcome);
        },
        reject: (error) => {
          observer?.({ status: "refused", error });
          reject(error);
        },
      });
    });
    if (!isAnimating) {
      setAnimating(true);
      releaseDispatchMutex(dispatchGeneration);
    }
    return queued;
  }

  const generation = dispatchGeneration;
  setAnimating(true);
  inFlightLocalAction = {
    action: submittedAction,
    actor,
    session,
    waitingFor: currentWaitingFor,
    decision,
    automated,
  };
  try {
    return await processAction(
      submittedAction, actor, generation, session, proposal, proposalOutcome, automated, selection, retry, undefined, pass,
      observer,
    );
  } catch (e) {
    if (!isDispatchContextCurrent(generation, session)) return decide({ status: "superseded", cause: lostContextCause() });
    debugLog(`dispatch error for ${submittedAction.type}: ${e instanceof Error ? e.message : String(e)}`);
    if (!quiet) reportActionError(e, isInteractionCommand(submittedAction) ? undefined : submittedAction, stopRun);
    throw e;
  } finally {
    if (isCurrentDispatchGeneration(generation)) inFlightLocalAction = null;
    releaseDispatchMutex(generation);
  }
}

export async function dispatchAction(
  action: GameAction,
  actor: number = getPlayerId(),
  opts?: { automated?: boolean; onCardGestureDrop?: () => void },
): Promise<void> {
  // The void signature keeps its meaning: a benign refusal (a stale click, a
  // lost-state recovery) and every supersession resolve; only a thrown failure rejects.
  const outcome = await dispatchActionInternal(action, actor, null, undefined, undefined, opts?.automated ?? false);
  if (outcome.status === "superseded" && outcome.cause === "card-gesture-held") opts?.onCardGestureDrop?.();
}

/** Dispatches the actions `next` yields, each read when the queue reaches it, in one queue place that settles with the run. */
export function dispatchActionRun(
  next: () => GameAction | undefined,
  actor: number = getPlayerId(),
): Promise<void> {
  if (entryRefusal(undefined, actor, null)) return Promise.resolve();
  return new Promise<void>((resolve, reject) => {
    pendingQueue.push({ kind: "run", actor, run: next, settle: () => resolve(), reject });
    if (!isAnimating) {
      setAnimating(true);
      releaseDispatchMutex(dispatchGeneration);
    }
  });
}

/**
 * Dispatch an action and report what became of its pair. A resolved promise is
 * not proof of application: the dedup return, the dequeue drop, the abandonment
 * sweep and the revision gate all resolve callers whose action was never shown.
 * `applied` is reported only once the store accepted this action's pair.
 *
 * Settlement is once, at the decision: an outcome decided before an undo or a
 * session boundary runs keeps its disposition, and a boundary settles a caller
 * still waiting with the first cause that invalidated it. The adapter work
 * behind an abandoned caller is not cancelled. A refusal (an engine rejection or
 * a transport failure) is returned, not thrown, and raises no generic toast: the
 * caller owns its own feedback. Engine panic and timeout recovery still run.
 */
export function dispatchActionWithOutcome(
  action: GameAction,
  actor: number = getPlayerId(),
): Promise<DispatchOutcome> {
  const generation = dispatchGeneration;
  const observers = generation.observers ??= new Set();
  return new Promise<DispatchOutcome>((resolve) => {
    const observer: OutcomeObserver = (outcome) => {
      if (!observers.delete(observer)) return;
      resolve(outcome);
    };
    observers.add(observer);
    dispatchActionInternal(action, actor, null, undefined, undefined, false, undefined, true, observer)
      .then(observer, (error: unknown) => observer({ status: "refused", error }));
  });
}

/** Dispatch an engine-issued AI proposal without ever reconstructing its action. */
export async function dispatchAiActionProposal(
  proposal: AiActionProposal,
): Promise<{ status: "applied" | "stale" }> {
  let outcome: "applied" | "stale" = "stale";
  await dispatchActionInternal(proposal.action, proposal.actor, null, proposal, (submitted) => {
    outcome = submitted;
  });
  return { status: outcome };
}

/**
 * Queue the captured Pass turn behind actions and remote presentation. Unlike
 * ordinary actions, an interaction is never replayed after recovery or rebound
 * to a replacement offer.
 */
export async function dispatchPassTurnInteraction(
  submission: InteractionSubmission,
  actor: number = getPlayerId(),
): Promise<void> {
  const { adapter, gameState, gameSessionGeneration } = useGameStore.getState();
  if (!adapter || !gameState) return;
  await dispatchActionInternal({ type: "PassTurnInteraction", submission }, actor,
    { adapter, generation: gameSessionGeneration });
}

/**
 * Queue an engine-authored interaction response behind actions and remote
 * presentation. The response is opaque: UI callers cannot materialize or
 * reinterpret a GameAction. It is `applied` iff the store accepted this
 * reply's board, whatever the delivery.
 */
export async function dispatchInteraction(
  submission: InteractionSubmission,
  actor: number = getPlayerId(),
): Promise<{ status: "applied" | "stale" }> {
  const { adapter, gameState, gameSessionGeneration } = useGameStore.getState();
  if (!adapter || !gameState) return { status: "stale" };
  try {
    const outcome = await dispatchActionInternal({ type: "PromptInteraction", submission }, actor,
      { adapter, generation: gameSessionGeneration });
    return { status: outcome.status === "applied" || boardAcceptedOutcomes.has(outcome) ? "applied" : "stale" };
  } catch (error) {
    if (isEnginePanic(error) || isStateLost(error)) return { status: "stale" };
    throw error;
  }
}

/**
 * Ask the active adapter to preview an interaction response. Resolving `null` means this
 * transport cannot preview, or the engine advanced while the request ran — in both cases the
 * caller renders its own defined no-answer state rather than an error. An adapter or transport
 * FAILURE rejects, exactly as the mana-payment preview does; the caller catches it.
 */
export async function previewInteractionResponse(
  request: InteractionPreviewRequest,
  actor: number = getPlayerId(),
): Promise<InteractionPreview | null> {
  const { adapter, gameState, gameMode } = useGameStore.getState();
  if (!adapter || !gameState || gameMode === "spectate" || actor === SPECTATOR_PLAYER_ID) {
    return null;
  }
  if (!adapter.previewInteraction) return null;
  const previewEpoch = useGameStore.getState().engineCommitEpoch;
  const preview = await adapter.previewInteraction(request, actor);
  return useGameStore.getState().engineCommitEpoch === previewEpoch ? preview : null;
}

/** Dispatch a standing preference only while its captured game lifecycle is
 * still current. A late response from a disposed or resumed session is dropped
 * before snapshot fetch/commit, so it cannot overwrite the replacement game.
 * Resolves true once the engine took it, whether or not that action's board
 * was shown (a refused or outdated pair, a withheld state frame): a standing
 * preference is an engine setting, and a send that was only unshown would
 * otherwise never be retried, since no later commit is guaranteed to notify the
 * sender. A send that was skipped (the session ended, an undo or a recovery was
 * running) resolves false and must not be remembered as sent. */
export async function dispatchActionForGameSession(
  action: GameSessionPreferenceAction,
  adapter: EngineAdapter,
  generation: number,
  actor: number = getPlayerId(),
  stillWanted?: () => boolean,
): Promise<boolean> {
  return reachedEngine(await dispatchActionInternal(
    action, actor, { adapter, generation }, undefined, undefined, false, undefined, false, undefined, stillWanted,
  ));
}

/** Whether the engine took the command, whether or not this client shows its board. */
export function reachedEngine(outcome: DispatchOutcome): boolean {
  return outcome.status === "applied"
    || (outcome.status === "superseded"
      && (outcome.cause === "stale-commit" || outcome.cause === "state-withheld" || outcome.cause === "no-op"
        || outcome.cause === "later-board"));
}

/**
 * Inner implementation for remote state updates — runs the animation pipeline.
 */
async function processRemoteUpdateInner(
  snapshot: EngineSnapshot,
  arrivals: UpdateArrival[],
  generation: DispatchGeneration,
  rewindPublication?: RewindPublication,
  queued?: Pick<PendingRemoteUpdate, "hiddenAtArrival" | "merged" | "cuesFrom">,
): Promise<void> {
  if (!isCurrentDispatchGeneration(generation)) return;
  // One update keeps its own list, which `animatedBatches` and `presentBatchOnce` know it by.
  const events = arrivals.length === 1 ? arrivals[0].events : arrivals.flatMap((arrival) => arrival.events);
  const state = snapshot.state;
  const stale = snapshot.seq < useGameStore.getState().lastCommittedSeq;
  // Hidden and merged batches have no intermediate snapshots to present.
  const skipAnimation = isDocumentHidden() || queued?.hiddenAtArrival || queued?.merged || stale || animatedBatches.has(events);

  // 1. Capture positions before updating state (for lookups during animation)
  currentSnapshot = useAnimationStore.getState().captureSnapshot();

  // 2. A coalesced batch retains events in arrival order even when it keeps a
  // newer snapshot. Announce the turn that belongs to that snapshot.
  const turnEvent = events.find((event) => event.type === "TurnStarted"
    && event.data.turn_number === state.turn_number && event.data.player_id === state.active_player);
  if (!stale && turnEvent?.type === "TurnStarted") flashTurnBanner(state, turnEvent.data);

  // A catch-up or stale batch queues no per-event notices; history is retained.
  if (!skipAnimation) presentBatchOnce(events, events);

  // 3. Normalize events into animation steps
  const pacingMultipliers = usePreferencesStore.getState().pacingMultipliers;
  // The store has not committed this update yet (step 5): its gameState is the
  // state before `events`, while `state` is the post-update snapshot.
  const { gameState: preEventState } = useGameStore.getState();
  const normalized = skipAnimation
    ? null
    : normalizeEvents(events, {
        pacingMultipliers,
        announcementState: state,
        preEventState,
        postEventState: state,
        skipDrawMotion: skipsDrawMotion(),
        skipBoardMotion: skipsDrawMotion(),
        quietRemovalPresentation: skipsDrawMotion() ? "instant" : useAnimationStore.getState().cardVfxReady ? "webgl" : "classic",
      });
  const steps = normalized ?? [];
  const pendingRegenerationRings = normalized
    ? regeneratedObjects(events, state)
    : [];

  // 4. Play animations through the Director (the one clock, paced by speed ×
  //    stack pressure on this remote path too). Trailing all-targets-illegal
  //    reports are shown synchronously and do not delay the commit.
  const { timed, reports } = splitTrailingReports(steps);
  const clears = targetsIllegalClearCount();
  if (timed.length > 0) {
    await director.play({
      steps: timed, snapshotSeq: snapshot.seq, state, events, legalActionsByObject: snapshot.legalResult.legalActionsByObject,
    });
  }
  if (reports.length > 0 && isCurrentDispatchGeneration(generation)
    && targetsIllegalClearCount() === clears
    && useGameStore.getState().lastCommittedSeq < snapshot.seq) {
    director.presentImmediately({ steps: reports, snapshotSeq: snapshot.seq, state });
  }

  // 5. Commit the pair after animations complete — revision-gated, so a remote
  //    update that was superseded while its animation played is dropped rather
  //    than clobbering the newer state.
  // A recovery restoring a save owns the board: this update was queued or
  // animated for the one it is replacing.
  if (!isCurrentDispatchGeneration(generation) || isEngineRecovering(useGameStore.getState())) {
    refusePresentation(snapshot.seq);
    return;
  }
  const committedSeqBefore = useGameStore.getState().lastCommittedSeq;
  // This seat's own action comes back as an update too. The commit that answered it
  // recorded it and played its game-over stinger, even when it was not animated.
  const unrecorded = arrivals.filter((arrival) => !isDeliveryRecorded(arrival));
  let startPhasing: (() => void) | undefined;
  const committed = useGameStore.getState().commitEngineSnapshot(snapshot, {
    onAccepted: () => {
      if (!skipAnimation && unrecorded.length > 0) startPhasing = preparePhasingCues(snapshot, events);
    },
    deliveries: arrivals,
    presentEvents: !skipAnimation,
    presentedEvents: skipAnimation ? undefined : events,
    // Merged with a newer board, an update already overtaken by the shown one is
    // still only history, as it would be alone.
    announcedEvents: announcedSince(...arrivals.filter((arrival) => arrival.seq >= committedSeqBefore)),
    extraState: { restoredStackAutomation: null },
  });
  // Written INSIDE the generation gate, alongside the snapshot it describes:
  // outside it, a superseded update would clobber the list with a stale one.
  // A coalesced catch-up can carry a publication from a different snapshot.
  // Its source must still pass the same pre-commit revision floor.
  if (committed && rewindPublication && rewindPublication.seq >= committedSeqBefore) {
    useGameStore.getState().setRewindTargets(rewindPublication.targets);
  }
  if (!committed) {
    refusePresentation(snapshot.seq);
    return;
  }
  if (isCurrentDispatchGeneration(generation)) startPhasing?.();
  commitPresentationTail(snapshot.seq);
  if (!isCurrentDispatchGeneration(generation)) return;
  if (snapshot.seq > committedSeqBefore) startRegenerationRings(pendingRegenerationRings, snapshot.seq);

  if (queued?.merged && !stale && !isDocumentHidden()) {
    // `runAction` already sounded this seat's own animated action. One it recorded
    // silently (a hidden tab, a saying) still owes its sound here.
    const owed = arrivals.slice(queued.cuesFrom).filter((arrival) => arrival.owesCues && !animatedBatches.has(arrival.events)
      && arrival.seq >= committedSeqBefore);
    for (const cue of summonCues(owed)) audioManager.playSfx(cue);
  }

  // 6. Play victory/defeat stinger on GameOver
  playGameOverStinger(unrecorded.flatMap((arrival) => arrival.events), state);
}

/**
 * Process an incoming remote state update (opponent's action in multiplayer/P2P).
 * Shares the animation mutex with dispatchAction so remote updates queue behind
 * local actions and vice versa — no overlapping animations.
 */
export async function processRemoteUpdate(
  snapshot: EngineSnapshot,
  events: GameEvent[],
  logEntries?: GameLogEntry[],
  rewindTargets?: RewindOption[],
): Promise<void> {
  // Omission leaves the current rewind targets alone. An empty array clears them.
  const rewindPublication = rewindTargets === undefined ? undefined : { seq: snapshot.seq, targets: rewindTargets };
  const arrival: UpdateArrival = { ...arrivedNow(events), events, logEntries, seq: snapshot.seq, owesCues: !isDocumentHidden() };
  if (isAnimating) {
    return enqueueRemoteUpdate(snapshot, arrival, rewindPublication);
  }

  const generation = dispatchGeneration;
  setAnimating(true);
  try {
    await processRemoteUpdateInner(snapshot, [arrival], generation, rewindPublication);
  } finally {
    releaseDispatchMutex(generation);
  }
}

/** Each kind of cast or token sound the updates call for, once. */
function summonCues(arrivals: UpdateArrival[]): Set<SummonCue> {
  const cues = new Set<SummonCue>();
  for (const { events } of arrivals) {
    for (const event of events) {
      if (event.type === "SpellCast" || event.type === "TokenCreated") cues.add(event.type);
    }
  }
  return cues;
}

/**
 * Queue a remote update behind the work in flight. Consecutive priority-only
 * updates merge, take no slot from an animation and never join an update that
 * will still animate. Other updates merge when both arrived while hidden or the
 * backlog is full.
 *
 * Remote updates are full engine snapshots, so only the newest one matters for
 * state; the older ones contribute history. The merged entry therefore keeps
 * the higher-`seq` snapshot (the same ordering `commitEngineSnapshot` gates
 * on, so an out-of-order older update never wins), keeps every caller's update
 * in arrival order so the game log stays complete, and carries the
 * newest rewind publication with its own source revision. A queued local
 * action is never overtaken: coalescing only looks at the LAST entry, so a
 * `remote, local, remote` queue keeps all three in order.
 *
 * Every coalesced caller's promise settles together with the merged entry.
 */
function enqueueRemoteUpdate(
  snapshot: EngineSnapshot,
  arrival: UpdateArrival,
  rewindPublication: RewindPublication | undefined,
): Promise<void> {
  if (arrival.events.some(isMomentEvent)) {
    let exact = queuedArrivalsByBoard.get(snapshot);
    if (!exact) queuedArrivalsByBoard.set(snapshot, exact = new WeakSet());
    exact.add(arrival);
  }
  return new Promise<void>((resolve, reject) => {
    const last = pendingQueue[pendingQueue.length - 1];
    const hiddenAtArrival = isDocumentHidden();
    const onlyPriorityPasses = arrival.events.every((event) => event.type === "PriorityPassed");
    const backlog = pendingQueue.filter((entry) => entry.kind !== "remote" || !entry.onlyPriorityPasses).length;
    const mergesIntoLast = last?.kind === "remote" && (
      (hiddenAtArrival && last.hiddenAtArrival)
      || (onlyPriorityPasses && (last.onlyPriorityPasses || last.merged))
      || (!onlyPriorityPasses && backlog >= MAX_ANIMATED_BACKLOG)
    );
    if (!mergesIntoLast) {
      const waiters: RemoteWaiter[] = [{ resolve, reject }];
      pendingQueue.push({
        kind: "remote",
        snapshot,
        rewindPublication,
        merged: false,
        hiddenAtArrival,
        arrivals: [arrival],
        cuesFrom: 0,
        onlyPriorityPasses,
        waiters,
        ...sharedRemoteSettlement(waiters),
      });
      return;
    }

    // Merged updates play no animation. A foreground burst still gets its cast and
    // token sounds, except for an update older than the board the entry carries; a
    // hidden update that supplies the newest board retires the ones still owed.
    if (snapshot.seq >= last.snapshot.seq) {
      last.snapshot = snapshot;
      if (hiddenAtArrival) last.cuesFrom = last.arrivals.length;
    } else {
      arrival.owesCues = false;
    }
    last.arrivals.push(arrival);
    if (rewindPublication && (!last.rewindPublication || rewindPublication.seq >= last.rewindPublication.seq)) {
      last.rewindPublication = rewindPublication;
    }
    last.merged = true;
    last.onlyPriorityPasses &&= onlyPriorityPasses;
    last.waiters.push({ resolve, reject });
  });
}

/**
 * Restore a previously captured game-state snapshot or trusted persistence envelope.
 * Returns null on success, or an error message string on failure.
 */
export function restoreGameState(
  state: LocalCheckpoint,
  options: { preserveCheckpoints: true },
): Promise<string | null>;
export function restoreGameState(
  state: PersistedGameState,
  options?: { source?: "external"; preserveCheckpoints?: boolean },
): Promise<string | null>;
export async function restoreGameState(
  state: PersistedGameState | LocalCheckpoint,
  options: { preserveCheckpoints?: boolean; source?: "external" } = {},
): Promise<string | null> {
  const result = await restoreGameStateInternal(state, options);
  return result.kind === "failed" ? result.message : null;
}

type PublishedDebugRestore =
  | { kind: "applied"; replacement?: LocalReplacementSave }
  | { kind: "failed"; message: string; replacement?: LocalReplacementSave };

type DebugRestoreResult = PublishedDebugRestore | { kind: "superseded" };

const restoreApplied = { kind: "applied" } as const;
const restoreSuperseded = { kind: "superseded" } as const;
const restoreFailed = (message: string) => ({ kind: "failed" as const, message });

export async function restoreDebugGameState(
  state: PersistedGameState, source?: "external",
): Promise<DebugRestoreResult> {
  const installed = await restoreGameStateInternal(state, { source, durable: true });
  if (installed.kind !== "applied" || !installed.replacement) return installed;
  const { replacement } = installed;
  const saved = await replacement.outcome;
  if (saved === "superseded") return restoreSuperseded;
  while (localReplacementSaveDelivery(replacement) === "retained") {
    if (!await waitForLocalPublication(replacement.binding)) return restoreSuperseded;
  }
  if (localReplacementSaveDelivery(replacement) === "displaced") return restoreSuperseded;
  return saved === "applied" ? installed : {
    ...restoreFailed(i18n.t("game:gameProvider.toasts.localSaveFailed")), replacement,
  };
}

/** Check delivery again at the synchronous status update, after dispatch has returned. */
export async function deliverDebugRestoreResult(
  result: DebugRestoreResult,
  eligible: () => boolean,
  publish: (result: PublishedDebugRestore) => void,
): Promise<void> {
  if (result.kind === "superseded") return;
  const { replacement } = result;
  if (!replacement) {
    if (eligible()) publish(result);
    return;
  }
  try {
    while (eligible()) {
      const delivery = localReplacementSaveDelivery(replacement);
      if (delivery === "displaced") return;
      if (delivery === "current") {
        publish(result);
        return;
      }
      if (!await waitForLocalPublication(replacement.binding)) return;
    }
  } finally {
    releaseLocalReplacementSave(replacement);
  }
}

async function restoreGameStateInternal(
  state: PersistedGameState | LocalCheckpoint,
  options: { preserveCheckpoints?: boolean; source?: "external"; durable?: boolean },
): Promise<DebugRestoreResult> {
  const store = useGameStore.getState();
  const { adapter, gameId, localPosition } = store;
  if (!adapter) return restoreFailed("No adapter available");
  const checkpoint = options.preserveCheckpoints && "scope" in state ? state : undefined;
  const durableLocal = options.durable && adapter.mutateLocal && !isAuthorityRemote(store.gameMode);
  if (options.preserveCheckpoints && (adapter.mutateLocal || checkpoint)
    && (!checkpoint?.scope || checkpoint.scope !== localPosition?.scope)) {
    return restoreFailed(i18n.t("game:debugPanel.checkpointOutsideActiveGame"));
  }
  const restoreFailure = (error: string) => restoreFailed(i18n.t("game:gameProvider.resumeReset.restoreFailed", { error }));
  if (!checkpoint && !isAuthorityRemote(store.gameMode) && store.pendingUndoId !== null) {
    return restoreFailure(i18n.t("common:help.prompt.starting"));
  }
  const session = { adapter, generation: store.gameSessionGeneration };
  const binding = getLocalGameBinding();
  const provisional = checkpoint ? undefined : claimLocalImport(adapter);
  const admit = checkpoint ? undefined : provisional?.admit ?? claimLocalInstallation(adapter);
  const stillOwnsRestore = () => {
    if (restoreClaim !== currentEngineClaim()) return false;
    if (checkpoint) return isBoundGameSessionCurrent(session) && (!binding || isLocalGameBindingCurrent(binding));
    const current = useGameStore.getState();
    return current.adapter === adapter && current.gameSessionGeneration === session.generation
      && current.gameId === gameId && current.rewindCount === store.rewindCount && !!admit?.();
  };
  const refusal = () => restoreFailed(i18n.t("game:debugPanel.checkpointOutsideActiveGame"));
  if (checkpoint && (!adapter.undoToCheckpoint || store.pendingUndoId !== null)) return refusal();
  if (checkpoint && adapter.mutateLocal && !binding) return restoreSuperseded;
  const restoreClaim = claimEngine();
  const undoId = checkpoint ? ++latestUndoId : null;
  if (undoId !== null) useGameStore.setState({ pendingUndoId: undoId });

  const publishRestore = (snapshot: EngineSnapshot, saveReplacement = false): DebugRestoreResult => {
    if (!stillOwnsRestore()) return restoreSuperseded;
    const position = snapshot.localPosition;
    if (checkpoint && binding && position?.installation !== binding.installation) return restoreSuperseded;
    const preservedCheckpoints = options.preserveCheckpoints
      ? useGameStore.getState().turnCheckpoints.filter(({ scope }) => !checkpoint || scope === position?.scope)
      : [];
    const generation = options.preserveCheckpoints ? session.generation : nextGameSessionGeneration();
    const replacementCheckpoints = preservedCheckpoints.map(({ state }) => state);
    const { binding: successor, replacementSave } = commitLocalGameSnapshot(adapter, snapshot, {
      extraState: {
        gameSessionGeneration: generation,
        rewindCount: store.rewindCount + 1,
        events: [], eventHistory: [], logHistory: [], nextLogSeq: 0, stateHistory: [],
        turnCheckpoints: preservedCheckpoints, restoredStackAutomation: null,
      },
    }, stillOwnsRestore, undefined, saveReplacement ? replacementCheckpoints : undefined);
    if (saveReplacement) {
      return replacementSave ? { kind: "applied", replacement: replacementSave }
        : restoreFailure("Installed game snapshot could not be published");
    }
    if (successor && position) {
      void captureOwnedLocalPosition(successor, position, !!gameId, replacementCheckpoints);
    }
    return restoreApplied;
  };
  const notifyReadFailure = (error: unknown) => {
    if (isEnginePanic(error)) notifyEngineLost("restore-getSnapshot-panic", error.panic);
    else notifyEngineLost("restore-getSnapshot");
    return restoreFailure(error instanceof Error ? error.message : String(error));
  };

  let requiresForwardRecovery = false;
  let restoredCheckpoint = false;
  let predecessor: LocalGamePosition | undefined;
  try {
    try {
      if (checkpoint) {
        const outcome = await adapter.undoToCheckpoint!(checkpoint);
        if (!stillOwnsRestore()) return restoreSuperseded;
        if (outcome.status === "gameEnded") return refusal();
        restoredCheckpoint = true;
      } else {
        if ("scope" in state) throw new Error("Expected saved game state");
        if (provisional?.observePredecessor) {
          predecessor = await provisional.observePredecessor();
          if (!stillOwnsRestore()) return restoreSuperseded;
        }
        if (adapter.mutateLocal) await adapter.restoreState(state, options.source, stillOwnsRestore);
        else if (options.source) await adapter.restoreState(state, options.source);
        else await adapter.restoreState(state);
      }
    } catch (error) {
      if (error instanceof LocalInstallationSuperseded) return restoreSuperseded;
      if (!stillOwnsRestore()) {
        // The old importer can receive its own decoder error, but never read,
        // publish or restore over the new engine owner.
        if (!adapter.mutateLocal) return restoreFailed(error instanceof Error ? error.message
          : typeof error === "string" ? error : "Failed to restore state");
        return restoreSuperseded;
      }
      let readFailure: ReturnType<typeof restoreFailure> | undefined;
      if (provisional) {
        const disposition = await provisional.reject(predecessor);
        if (disposition.kind === "superseded") return restoreSuperseded;
        if (disposition.kind === "released") {
          if (!isLocalGameBindingCurrent(disposition.binding)) return restoreSuperseded;
        } else {
          if (!stillOwnsRestore()) return restoreSuperseded;
          if (disposition.kind === "surviving") {
            abandonPendingDispatches();
            publishRestore(disposition.snapshot);
          } else if (disposition.kind === "unverified") {
            readFailure = notifyReadFailure(disposition.error);
          }
        }
      }
      if (checkpoint && isStaleAction(error)) {
        requiresForwardRecovery = true;
        return refusal();
      }
      if (!checkpoint && !adapter.mutateLocal) await recoverIfStillLost(adapter, restoreClaim);
      if (!checkpoint && typeof error === "string") return restoreFailed(error);
      return error instanceof Error ? restoreFailed(error.message) : readFailure ?? restoreFailed("Failed to restore state");
    }
    if (!stillOwnsRestore()) return restoreSuperseded;
    abandonPendingDispatches();
    provisional?.accept();
    const previousInstallation = localPosition?.installation ?? binding?.installation;
    let snapshot: EngineSnapshot;
    for (let read = 0; ; read++) {
      if (!stillOwnsRestore()) return restoreSuperseded;
      try {
        snapshot = await adapter.getSnapshot();
        if (!stillOwnsRestore()) return restoreSuperseded;
        const position = snapshot.localPosition;
        if ((provisional || durableLocal) && (!position?.position || !position.installation || position.installation === previousInstallation
          || position.installation === predecessor?.installation)) {
          throw new Error("Installed game snapshot has no replacement local position");
        }
        break;
      } catch (error) {
        if (!stillOwnsRestore()) return restoreSuperseded;
        if (!provisional && !durableLocal) throw error;
        // The old binding is retired. Retry only the coherent read of the installed game.
        if (read === 0) continue;
        return notifyReadFailure(error);
      }
    }
    return publishRestore(snapshot, !!durableLocal);
  } finally {
    if (restoredCheckpoint && binding) retireLocalGameBinding(binding);
    if (undoId !== null && useGameStore.getState().pendingUndoId === undoId) {
      useGameStore.setState({ pendingUndoId: null });
      releaseLocalUndoFence(getLocalGameBinding());
    }
    if (requiresForwardRecovery) await recoverStaleCheckpoint(binding, localPosition);
  }
}

/** Numbers each undo begun, across games, so an undo clears only its own `pendingUndoId`. */
let latestUndoId = 0;

/**
 * Undo back to the newest checkpoint on the undo ring: the local player's last
 * undoable action, and anything still in flight after it. The one entry point
 * for the Undo button and the Z shortcut, and the one owner of an undo.
 *
 * The engine admits the undo, not this store: `undoToCheckpoint` refuses when
 * the game it would replace has ended (CR 104.1), in the same operation as the
 * restore. The store may still be presenting the board before the action that
 * ended the game, whose animation is playing, so its `waitingFor` cannot decide
 * this. A refused undo changes nothing: the action that ended the game commits
 * as usual, with its log lines and checkpoint, and the result and the replay
 * recording stand.
 *
 * Once the engine has restored, the undo abandons the dispatch pipeline's
 * queued and in-flight work, as `restoreGameState` does. A play still animating
 * would otherwise commit after the rewind: its log lines into the rewound log,
 * which the next LLM prompt is built from, and its checkpoint onto the ring,
 * where the next undo would redo it. Pressed while one of the player's own
 * undoable actions animates, the undo takes that action back too: the restored
 * checkpoint precedes it. Work that commits while the engine is answering needs
 * no fence: both engine transports answer in call order, and the undo's
 * commit takes their log lines and checkpoints back.
 *
 * While `pendingUndoId` is set, no choice made on the board reaches the
 * engine: the store still shows the board being undone, so an action chosen
 * on it could land on the restored game, and a failed read after the restore
 * would then re-sync a board holding that action while dropping its log line
 * and checkpoint. The pipeline refuses every such submit, and the AI
 * controller drops its decision and starts none. Standing preferences for an
 * owned local game sync after the restored pair commits and the fence clears.
 *
 * Nothing is abandoned when there is nothing to undo, or during an undo, so
 * such a press leaves the work in flight alone. Nothing is rethrown: the Undo
 * controls fire and forget.
 */
export async function undoLastAction(): Promise<void> {
  const store = useGameStore.getState();
  if (!canUndo(store)) return;
  const { adapter, stateHistory } = store;
  const session: BoundGameSession = { adapter, generation: store.gameSessionGeneration };
  const binding = getLocalGameBinding();
  if (adapter.mutateLocal && !binding) return;
  const stillOwnsUndo = () => isBoundGameSessionCurrent(session) && (!binding || isLocalGameBindingCurrent(binding));
  const previous = stateHistory[stateHistory.length - 1];

  // The restore rewinds the engine, not this store's log: drop every entry
  // from the undone action on, a line logged during the restore included, so
  // the log is read as it stands at the commit. `nextLogSeq` keeps counting, so
  // a seq still names one entry only, for anything that remembers one (the log
  // panel keys its rows by seq). The ring keeps step with the log: it is the
  // ring this undo found, less the checkpoint it restores, so a checkpoint
  // pushed during the restore goes too.
  const commitRestoredBoard = (snapshot: EngineSnapshot) => {
    if (binding && snapshot.localPosition?.installation !== binding.installation) return;
    const { logHistory } = useGameStore.getState();
    const { binding: successor } = commitLocalGameSnapshot(adapter, snapshot, {
      extraState: {
        events: [],
        rewindCount: store.rewindCount + 1,
        logHistory: logHistory.filter((entry) => entry.seq < previous.logSeq),
        stateHistory: stateHistory.slice(0, -1),
        restoredStackAutomation: null,
      },
    }, stillOwnsUndo);
    const position = snapshot.localPosition;
    if (successor && position) void captureOwnedLocalPosition(successor, position, !!store.gameId);
  };

  // Before the first await: from the restore on, the engine may hold the
  // restored state while the store still shows the one being undone.
  claimEngine();
  latestUndoId += 1;
  const undoId = latestUndoId;
  useGameStore.setState({ pendingUndoId: undoId });
  let requiresForwardRecovery = false;
  let restoredCheckpoint = false;
  try {
    let outcome: UndoOutcome;
    try {
      outcome = await adapter.undoToCheckpoint(previous);
    } catch (err) {
      if (!stillOwnsUndo()) return;
      if (isStaleAction(err)) {
        requiresForwardRecovery = true;
        return;
      }
      // The engine presumably holds what it held, abandoned work included.
      await recoverFromFailedUndo(err, session, stillOwnsUndo, (snapshot) => {
        useGameStore.getState().commitEngineSnapshot(snapshot);
      });
      return;
    }
    // The game has ended, and the engine kept it: leave the work in flight to
    // commit it.
    if (outcome.status === "gameEnded") return;
    // As above: a restore answered after its game was torn down or replaced
    // must not cancel the work of the game that replaced it.
    if (!stillOwnsUndo()) return;
    restoredCheckpoint = true;
    abandonPendingDispatches({ cause: "undo" });
    // Commit the snapshot's OWN state, not `previous`: post-restore the engine
    // is the source of truth, and taking both halves from one snapshot is what
    // keeps the pair coherent. Newest-by-construction, so it passes the gate.
    let snapshot: EngineSnapshot;
    try {
      snapshot = await adapter.getSnapshot();
    } catch (err) {
      // The engine holds the restored game, so the rewound history goes with
      // its board, once that board can be read.
      await recoverFromFailedUndo(err, session, stillOwnsUndo, commitRestoredBoard);
      return;
    }
    // A game torn down or replaced while the undo ran is not the one it
    // restored, and must not take its snapshot.
    if (!stillOwnsUndo()) return;
    commitRestoredBoard(snapshot);
  } finally {
    if (restoredCheckpoint && binding) retireLocalGameBinding(binding);
    // Cleared once the undo is over, its board committed or its failure
    // handled, and only by this undo: a newer game's undo may hold the field.
    if (useGameStore.getState().pendingUndoId === undoId) {
      useGameStore.setState({ pendingUndoId: null });
      releaseLocalUndoFence(getLocalGameBinding());
    }
    if (requiresForwardRecovery) await recoverStaleCheckpoint(binding, store.localPosition);
  }
}

async function recoverStaleCheckpoint(
  binding: LocalGameBinding | undefined,
  before: LocalGamePosition | undefined,
): Promise<void> {
  if (binding) await requestLocalForwardRecovery(binding, before, (error) => {
    void handleOwnedLocalEngineFailure(error, binding, "undo-resync", true);
  });
}

/**
 * Handle an undo that failed with the store still showing the undone board.
 * `commitBoard` commits the engine's board, with whatever history belongs to
 * it.
 *
 * A panic or a lost engine goes to the recovery path, which leaves the store
 * as it is: its board and its history still agree, and a reload resumes the
 * saved game. Any other failure is reported, and the engine's board is read
 * again and committed, so the board and every seat's next decision agree with
 * the engine. Abandoned work's log lines and checkpoint are lost, as under
 * `restoreGameState`.
 */
async function recoverFromFailedUndo(
  err: unknown,
  session: BoundGameSession,
  stillOwnsUndo: () => boolean,
  commitBoard: (snapshot: EngineSnapshot) => void,
): Promise<void> {
  // An undo whose game was torn down or replaced meanwhile has no board to
  // repair, and its failure (a disposed worker) is no news to the player. The
  // console, not the game log, which by now belongs to another game.
  if (!stillOwnsUndo()) {
    console.info(`[undo] failed after its game ended: ${err instanceof Error ? err.message : String(err)}`);
    return;
  }
  if (await recoverFromEngineFailure(err, "undo")) return;
  reportActionError(err);
  try {
    const snapshot = await session.adapter.getSnapshot();
    if (!stillOwnsUndo()) return;
    commitBoard(snapshot);
  } catch (resyncErr) {
    // The engine cannot be read, so the board cannot be shown as it is.
    if (stillOwnsUndo() && !(await recoverFromEngineFailure(resyncErr, "undo-resync"))) {
      notifyEngineLost("undo-resync");
    }
  }
}

/**
 * Hand an engine failure during an undo to the recovery path. An unresponsive
 * or lost engine goes straight to `notifyEngineLost`, and so does a panic:
 * `routePanic` refuses to probe or restore while `pendingUndoId` is set, because
 * the undo owns the engine until it commits and a restore would race it. The
 * player sees the engine-lost prompt, and a reload resumes from the save.
 * Unlike `processAction`, no rehydrate is tried for a lost engine, because the
 * store's board is the state being undone. Returns false for any other
 * failure, which the caller reports itself.
 */
async function recoverFromEngineFailure(err: unknown, reason: string): Promise<boolean> {
  if (isEnginePanic(err)) {
    await routePanic(`${reason}-panic`, err.panic, abandonForRecovery);
    return true;
  }
  if (isEngineUnresponsive(err) || isStateLost(err)) {
    notifyEngineLost(reason);
    return true;
  }
  return false;
}

/**
 * Begin the engine-owned Resolve All consent transaction. The final grant
 * installs and runs the shared stack-resolution session in the engine; the
 * browser never drains a Ready prefix or selects which future entries pass.
 */
export async function dispatchResolveAll(requester: number): Promise<void> {
  await dispatchAction(
    // CR 117.3d: the button is the requester's own pre-commitment. `Own` cannot
    // be blocked by a seat that declines or an AI seat that never answers;
    // `Shared` (the table-wide consent proposal the engine uses for stack
    // compression) is deliberately not reachable from this control.
    {
      type: "BeginResolveAll",
      data: { max_resolutions: 0, scope: { type: "Own" } },
    },
    requester,
  );
}
