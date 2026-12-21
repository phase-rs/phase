import { AI_BASE_DELAY_MS, AI_DELAY_VARIANCE_MS, PLAYER_ID } from "../../constants/game";
import { getLocalGameBinding, isAuthorityRemote, useGameStore } from "../../stores/gameStore";
import {
  boundProfileForSeat,
  profileForSeat,
  useLlmStore,
  type LlmState,
} from "../../stores/llmStore";
import { executeLlmRequest } from "../../services/llm/llmClient";
import { loadProviderCatalog } from "../../services/llm/catalog";
import { reportLlmFailure } from "../../services/llm/diagnostics";
import { recordLlmUsage } from "../../services/llm/usage";
import { resolvedEndpointOf } from "../../services/llm/endpoint";
import { endpointOf } from "../../services/llm/types";
import type { AiActionProposal, GameAction, GameState, WaitingFor } from "../../adapter/types";
import { AdapterError, AdapterErrorCode } from "../../adapter/types";
import { pressureMultiplier } from "../../utils/stackPressure";
import { effectiveStackPressure } from "../../utils/stackThroughput";
import {
  clearAiDecisionDiagnostic,
  recordAiDecisionDiagnostic,
} from "../aiDecisionDiagnostics";
import { debugLog } from "../debugLog";
import { abandonPendingDispatches, dispatchAiActionProposal, isDispatchIdle, processRemoteUpdate } from "../dispatch";
import { attemptStateRehydrate, handleOwnedLocalEngineFailure, isEnginePanic, notifyEngineLost, routePanic } from "../engineRecovery";
import { stateFingerprint } from "../staleStateWatchdog";
import { currentEngineClaim, isEngineRecovering } from "../../stores/engineRecoveryGate";
import type { OpponentController } from "./types";

const beforeRestoreCommit = () => abandonPendingDispatches({ cause: "recovery" });

/**
 * Hard stop on AI controller after this many total consecutive failures on
 * the same WaitingFor key — pre-fallback *and* post-fallback failures both
 * count. Previously the controller would spin indefinitely once post-fallback
 * failures started accumulating, generating 300k+ log lines per minute.
 */
const MAX_TOTAL_FAILURES = 6;

/** Per-seat config: each AI player has its own difficulty. Multiple seats
 *  can share a difficulty; the map is keyed by `playerId` so lookups match
 *  the `waiting_for.data.player` value that drives scheduling. */
export interface AISeatBinding {
  playerId: number;
  difficulty: string;
  /**
   * Index of this seat in `preferencesStore.aiSeats` / `llmStore.seatBindings`
   * (0 = first AI opponent). Present so the controller can look up an LLM
   * binding at DECISION time rather than copying one in: the player may edit or
   * delete a profile mid-game, and a stale copy would keep calling a key they
   * revoked.
   *
   * Absent for callers that do not configure per-seat opponents; such a seat is
   * always heuristic.
   */
  llmSeatIndex?: number;
}

export interface AIControllerConfig {
  seats: AISeatBinding[];
}

export interface AIController extends OpponentController {
  start(): void;
  stop(): void;
  dispose(): void;
}

function isStateLost(err: unknown): boolean {
  return err instanceof AdapterError && err.code === AdapterErrorCode.STATE_LOST;
}

/**
 * Recovers an engine that a proposal lookup found panicked or lost, unless the decision
 * that asked (`isCurrent`) or the engine it asked has since been replaced.
 */
async function recoverLostEngine(
  error: unknown,
  reason: string,
  sent: ReturnType<typeof useGameStore.getState>,
  sentClaim: ReturnType<typeof currentEngineClaim>,
  localOwner: ReturnType<typeof getLocalGameBinding>,
  isCurrent: (mayReportSentFailure?: boolean) => boolean,
): Promise<void> {
  const current = useGameStore.getState();
  if (!isCurrent(true) || sentClaim !== currentEngineClaim()
    || sent.adapter !== current.adapter || sent.gameId !== current.gameId || sent.rewindCount !== current.rewindCount) return;
  if (localOwner) {
    await handleOwnedLocalEngineFailure(error, localOwner, reason, false, sentClaim, beforeRestoreCommit);
  } else if (isEnginePanic(error)) {
    await routePanic(`${reason}-panic`, error.panic, beforeRestoreCommit, sentClaim);
  } else {
    const recovered = await attemptStateRehydrate(beforeRestoreCommit, sentClaim);
    if (!recovered && sentClaim === currentEngineClaim() && isCurrent()) notifyEngineLost(reason);
  }
}

function choiceTypeKey(choiceType: string | Record<string, unknown>): string {
  if (typeof choiceType === "string") return choiceType;
  return Object.keys(choiceType)[0] ?? "Unknown";
}

function describeAiCardPredicateGuess(
  action: GameAction,
  waitingFor: WaitingFor | null | undefined,
  _gameState: GameState | null | undefined,
): string | null {
  if (action.type !== "ChooseOption" || waitingFor?.type !== "NamedChoice") return null;
  if (choiceTypeKey(waitingFor.data.choice_type) !== "CardPredicateGuess") return null;

  const sourceName = waitingFor.data.source?.prompt.display_name ?? null;
  return sourceName == null
    ? `guesses ${action.data.choice}`
    : `guesses ${action.data.choice} for ${sourceName}`;
}

function waitingForFingerprint(waitingFor: WaitingFor | null | undefined): string {
  return JSON.stringify(waitingFor ?? null);
}

type EnginePromptFence = { identity: string; revision: number };
type AttemptPrompt = { fence: EnginePromptFence | null; waitingFor: WaitingFor };

function enginePromptFence(state: GameState | null): EnginePromptFence | null {
  const identity = state?.derived?.waiting_for_identity;
  const revision = state?.derived?.state_revision;
  return identity == null || revision == null ? null : { identity, revision };
}

function sameAttemptPrompt(a: AttemptPrompt, b: AttemptPrompt): boolean {
  if (a.fence && b.fence) {
    return a.fence.identity === b.fence.identity && a.fence.revision === b.fence.revision;
  }
  return waitingForFingerprint(a.waitingFor) === waitingForFingerprint(b.waitingFor);
}

function waitingForDebugLabel(waitingFor: WaitingFor | null | undefined): string {
  if (waitingFor == null) return "none";
  const data = (waitingFor as { data?: { player?: number } }).data;
  const player = data?.player == null ? "unknown" : String(data.player);
  if (waitingFor.type !== "NamedChoice") return `${waitingFor.type} for player ${player}`;
  return `${waitingFor.type}/${choiceTypeKey(waitingFor.data.choice_type)} for player ${player}`;
}

/**
 * How many engine-authored log entries an LLM decision is given as history.
 *
 * The engine decides what of this it actually renders (by difficulty, via
 * `phase_llm::prompt::history_budget`): the turn cycle in progress verbatim and
 * the last few completed cycles as one line per turn, so the PROMPT stays
 * bounded however long the game runs. This is only the bound on what crosses
 * the boundary — sized to cover those cycles in a four-seat game, where a cycle
 * logs a few hundred entries — so a thousand-entry Commander game does not
 * serialize its whole log on every priority pass.
 */
const LLM_HISTORY_TRANSFER_LIMIT = 600;

/**
 * Consecutive LLM failures a seat may take before the controller stops trying
 * the provider for the rest of the session.
 *
 * Without this, a provider that is down, rate-limited, or simply hanging costs
 * the full request timeout on EVERY decision, turning one misconfiguration into
 * a permanently unplayable game. The seat keeps playing throughout — it just
 * plays with the engine AI, which is what it was already falling back to.
 */
const MAX_CONSECUTIVE_LLM_FAILURES = 3;

/**
 * How many times one decision is asked again after the provider declines to
 * continue the seat's message thread.
 *
 * A thread is best effort (the API drops one after five idle minutes), so a
 * thread error is recovery, not failure: the engine has already dropped the
 * seat's thread, and the resend goes out as a fresh, complete request inside
 * the same attempt, so a recovered thread error never counts toward
 * {@link MAX_CONSECUTIVE_LLM_FAILURES}. One resend is enough, because a fresh
 * request has no thread left to lose.
 */
const LLM_THREAD_RESENDS = 1;

/**
 * The provider settings an LLM seat's decisions are asked with, as one
 * comparable value: the endpoint of the profile bound to the seat (the
 * message-thread toggle included), or `null` when none is. The profile is
 * resolved as `profileForSeat` resolves it, but without the provider catalog,
 * which a store listener cannot wait for, so a change counts whether or not
 * the profile is usable.
 */
function seatProviderSettings(state: LlmState, seatIndex: number): string | null {
  const profile = boundProfileForSeat(state, seatIndex);
  return profile ? JSON.stringify(endpointOf(profile)) : null;
}

/**
 * Run one LLM-driven decision for `playerId`.
 *
 * Returns `null` for EVERY failure — no configured profile, an adapter without
 * the capability, a network or provider error, a reply the engine would not
 * bind to a legal option, a decision that moved on mid-flight. The caller then
 * takes the ordinary heuristic path, so an LLM seat degrades to a normal AI
 * seat rather than stalling the game.
 *
 * The engine owns everything of consequence here: it builds the prompt, it
 * builds the HTTP request, and it is the only thing that turns a reply back
 * into an action. This function performs the call and passes bytes along.
 *
 * `setCharged` says whether the outcome is the provider's: set once the
 * provider is in play, and withdrawn when the player's own settings change
 * ends the decision instead. `settingsRevision` reads the seat's settings
 * revision, which the controller advances at every change to the seat's
 * provider settings.
 */
async function llmActionProposal(
  playerId: number,
  difficulty: string,
  llmSeatIndex: number | undefined,
  signal: AbortSignal,
  isCurrent: () => boolean,
  setCharged: (charged: boolean) => void,
  settingsRevision: () => number,
  lookup: <T>(call: () => T | Promise<T>) => Promise<T | null>,
): Promise<AiActionProposal | null> {
  if (llmSeatIndex == null) return null;
  const catalog = await loadProviderCatalog();
  if (signal.aborted || !isCurrent()) return null;
  const profile = profileForSeat(useLlmStore.getState(), llmSeatIndex, catalog);
  if (!profile) return null;
  // Read with the profile: the revision the engine keeps the seat's message
  // thread under, and the one any change since is measured against.
  const revision = settingsRevision();

  const { adapter, logHistory } = useGameStore.getState();
  if (!adapter?.buildLlmDecisionRequest || !adapter.getAiActionProposalFromLlmResponse) {
    return null;
  }

  const history = (logHistory ?? []).slice(-LLM_HISTORY_TRANSFER_LIMIT);
  const endpointJson = JSON.stringify(resolvedEndpointOf(profile));
  const historyJson = JSON.stringify(history);
  // The seat's settings can change during any await below: message threads
  // turned off, or another endpoint, model or key. A request is built and sent
  // only for the configuration `endpointJson` captured, so the settings are
  // read again after each await that precedes a build or a send. A change
  // undone within one await, such as threads turned off and on again, still
  // advanced the seat's revision. When they changed, nothing more goes to the
  // provider, and the decision ends as the player's choice rather than the
  // provider's failure.
  const endedBySettingsChange = (): boolean => {
    const current = profileForSeat(useLlmStore.getState(), llmSeatIndex, catalog);
    if (
      settingsRevision() === revision
      && current
      && JSON.stringify(resolvedEndpointOf(current)) === endpointJson
    ) {
      return false;
    }
    console.info(`[LLM] seat ${llmSeatIndex}: the provider settings changed; not asking`);
    setCharged(false);
    return true;
  };
  for (let resends = 0; ; resends += 1) {
    const built = await lookup(() => adapter.buildLlmDecisionRequest!(
      difficulty,
      playerId,
      endpointJson,
      historyJson,
      revision,
      // Both clocks as the request is built. The request goes out no earlier,
      // so an idle time measured from this reading errs long.
      { wallMs: Date.now(), monotonicMs: performance.now() },
    ));
    if (signal.aborted || !isCurrent()) return null;
    // The engine builds nothing for a seat with no decision to make, such as
    // one that is not the decision's authorized actor. The provider was never
    // in play, so that does not count toward giving it up.
    if (built == null) return null;
    // A decision this provider cannot be asked at all (a forced move has no
    // question to pose) is not the provider failing: the heuristic plays it, and
    // it does not count toward giving the seat's provider up.
    if (built.errorKind?.kind === "unsupportedDecision") return null;
    // If the engine recognized a standing decision (e.g. PassPriority with no new
    // information), return the authorized proposal immediately without contacting
    // the provider or charging an attempt.
    if (built.proposal) {
      return built.proposal;
    }
    if (endedBySettingsChange()) return null;
    // From here the provider is in play, so an outcome without a proposal counts.
    setCharged(true);
    if (!built.request || !built.fingerprint) {
      // The engine's refusal text can carry a PROVIDER-authored diagnostic, and
      // the game log is prompt-renderable. Only the Phase-authored summary is
      // logged; the detail goes to the console.
      reportLlmFailure(`LLM opponent (seat ${llmSeatIndex}) could not build a request`, built.error);
      return null;
    }

    const { status, body } = await executeLlmRequest(built.request, { signal });
    if (signal.aborted || !isCurrent()) return null;
    // Status travels with the body so the engine can refuse a non-2xx reply
    // however it parses — an error page or gateway failure must never be bound to
    // a game action.
    // The thread turn travels back too, so the engine records the reply
    // against the request that produced it and no other.
    const fingerprint = built.fingerprint;
    const resolved = await lookup(() => adapter.getAiActionProposalFromLlmResponse!(
      playerId,
      fingerprint,
      built.threadTurn ?? null,
      profile.provider,
      status,
      body,
      // Both clocks as the reply arrived, no earlier than the API read the
      // request. A thread the reply reports lost is judged by its idle time up
      // to now, so a sleep while the request was built or out is counted, or
      // leaves the two clocks apart, which the engine reads as a thread that
      // may have expired.
      { wallMs: Date.now(), monotonicMs: performance.now() },
    ));
    // The call was paid for whether or not its reply is usable.
    recordLlmUsage("game", `seat ${llmSeatIndex}`, built.promptChars, resolved?.usage);
    // A decision that moved on while its reply was being read is never asked
    // again: a resend would build a request for whatever is current now.
    if (signal.aborted || !isCurrent()) return null;
    if (resolved?.proposal) {
      // The model's reasoning is deliberately NOT logged. `debugLog` writes a
      // `visibility: "Public"` entry into `logHistory` -- the shared game log,
      // which is also the history this engine feeds back into later prompts.
      // Publishing a seat's private deliberation there would leak it to every
      // player and echo it into subsequent decisions. It stays on
      // `resolved.reasoning` for a future private channel (the local-only AI
      // decision receipt is the established one).
      return resolved.proposal;
    }
    if (resolved?.errorKind?.kind === "threadUnavailable" && resends < LLM_THREAD_RESENDS) {
      // Settings changed while the request was out leave nothing to resend.
      if (endedBySettingsChange()) return null;
      // Console only, like every provider diagnostic: the game log is
      // prompt-renderable (see `diagnostics.ts`).
      console.info(
        `[LLM] seat ${llmSeatIndex}: the provider dropped its message thread; asking again`,
      );
      continue;
    }
    reportLlmFailure(`LLM opponent (seat ${llmSeatIndex}) reply was refused`, resolved?.error);
    return null;
  }
}

export function createAIController(config: AIControllerConfig): AIController {
  let active = false;
  let pending = false;
  let timeoutId: ReturnType<typeof setTimeout> | null = null;
  let unsubscribe: (() => void) | null = null;
  let attemptGeneration = 0;

  interface AIAttempt {
    generation: number;
    gameSessionGeneration: number;
    /** The engine claim the decision was asked under; a takeover ends it. */
    claim: number;
    prompt: AttemptPrompt;
    playerId: number;
  }

  // Failure tracking on the same WaitingFor state to break infinite loops.
  // `MAX_CONSECUTIVE_FAILURES` gates the normal→fallback transition; the
  // separate `MAX_TOTAL_FAILURES` hard-stops the controller so post-fallback
  // failures (e.g., engine rejecting even the safe fallback) cannot spin.
  let lastWaitingForKey: string | null = null;
  let consecutiveFailures = 0;
  let totalFailures = 0;
  let lastDispatchError: string | null = null;
  const MAX_CONSECUTIVE_FAILURES = 3;

  const difficultyByPlayerId = new Map(config.seats.map((s) => [s.playerId, s.difficulty]));
  // Only the INDEX is retained, never the profile: the lookup happens at
  // decision time so an edited or deleted profile takes effect immediately.
  const llmSeatIndexByPlayerId = new Map(
    config.seats.map((s) => [s.playerId, s.llmSeatIndex]),
  );
  const aiPlayerIds = new Set(difficultyByPlayerId.keys());
  /** Aborts an in-flight LLM call whose decision is no longer current. */
  let llmAbort: AbortController | null = null;
  /** Consecutive LLM failures per seat, reset by the first success. */
  const llmFailures = new Map<number, number>();
  /** Seats whose provider has failed enough to be given up on this session. */
  const llmDisabled = new Set<number>();
  /**
   * Each LLM seat's settings revision, advanced at every change to the
   * provider settings its decisions are asked with
   * ({@link seatProviderSettings}). The engine keeps a seat's message thread
   * only under the revision it was opened under, so a change no decision saw,
   * such as message threads turned off and on again between two decisions,
   * still starts the seat's next thread over.
   */
  const llmSettingsRevisions = new Map<number, number>();
  let unsubscribeLlmSettings: (() => void) | null = null;

  function watchLlmSettings(): void {
    unsubscribeLlmSettings?.();
    unsubscribeLlmSettings = useLlmStore.subscribe((state, previous) => {
      for (const [playerId, seatIndex] of llmSeatIndexByPlayerId) {
        if (seatIndex == null) continue;
        if (seatProviderSettings(state, seatIndex) === seatProviderSettings(previous, seatIndex)) {
          continue;
        }
        llmSettingsRevisions.set(playerId, (llmSettingsRevisions.get(playerId) ?? 0) + 1);
      }
    });
  }

  function recordLlmOutcome(playerId: number, succeeded: boolean): void {
    if (succeeded) {
      llmFailures.delete(playerId);
      return;
    }
    const failures = (llmFailures.get(playerId) ?? 0) + 1;
    llmFailures.set(playerId, failures);
    if (failures >= MAX_CONSECUTIVE_LLM_FAILURES) {
      llmDisabled.add(playerId);
      debugLog(
        `LLM opponent (player ${playerId}) failed ${failures} times in a row; `
          + "this seat will use the engine AI for the rest of the game",
        "warn",
      );
    }
  }

  /**
   * Stable identity key for a WaitingFor — type + player so Priority{0} ≠ Priority{1}.
   *
   * For simultaneous-mulligan states (`MulliganDecision`,
   * `OpeningHandBottomCards`)
   * `data.player` is undefined, so falling back to -1 would collapse every
   * pending seat to the same key. We instead key by the AI seat that the
   * controller is currently driving, so failure counters reset between seats
   * and a failing P0 submission does not consume P1's budget.
   */
  function waitingForKey(wf: WaitingFor, drivingPlayerId: number | null): string {
    const data = (wf as { data?: { player?: number } }).data;
    const player = drivingPlayerId ?? data?.player ?? -1;
    return `${wf.type}:${player}`;
  }

  /**
   * CR 103.5: For simultaneous mulligan states, return the first AI-controlled
   * player in `pending` so the AI controller can act for them. Returns null
   * if no AI player is pending (the local human still owes a decision).
   */
  function aiPendingForMulligan(wf: {
    type: string;
    data?: { pending?: { player: number }[] };
  }): number | null {
    if (
      wf.type !== "MulliganDecision" &&
      wf.type !== "OpeningHandBottomCards"
    ) {
      return null;
    }
    const pending = wf.data?.pending ?? [];
    for (const entry of pending) {
      if (entry.player !== PLAYER_ID && aiPlayerIds.has(entry.player)) {
        return entry.player;
      }
    }
    return null;
  }

  function authorizedAiPlayer(
    waitingFor: WaitingFor,
    state: GameState,
  ): number | null {
    const mulliganPid = aiPendingForMulligan(
      waitingFor as { type: string; data?: { pending?: { player: number }[] } },
    );
    if (mulliganPid !== null) return mulliganPid;
    if (
      waitingFor.type === "MulliganDecision" ||
      waitingFor.type === "OpeningHandBottomCards"
    ) {
      return null;
    }
    if (waitingFor.type === "ResolveAllConsent") {
      const { representative } = waitingFor.data;
      return aiPlayerIds.has(representative) ? representative : null;
    }
    // CR 805.5a + CR 723.5: on a shared-team priority window the parked
    // representative is not the only seat that may act. Drive the first
    // non-local AUTHORIZED ACTOR among the engine-authored pending decision
    // bindings so an AI teammate stays eligible while the window sits on
    // its representative, an AI controller of humans is scheduled, and a
    // human controller of AI stays manual. Falls back to the holder when
    // the list is absent: it names only the holder, or derived views are
    // missing (legacy wire paths).
    if (waitingFor.type === "Priority") {
      const bindings = state.derived?.priority_decision_bindings;
      if (bindings?.length) {
        return (
          bindings.find((b) => b.authorized_actor !== PLAYER_ID)?.authorized_actor ?? null
        );
      }
    }
    // CR 805.10b: the combined attack declaration is team-owned like
    // priority — drive the first non-local authorized actor among the
    // engine-authored attack bindings so an AI teammate stays eligible
    // while the window sits on its representative.
    if (waitingFor.type === "DeclareAttackers") {
      const bindings = state.derived?.declare_attackers_decision_bindings;
      if (bindings?.length) {
        return (
          bindings.find((b) => b.authorized_actor !== PLAYER_ID)?.authorized_actor ?? null
        );
      }
    }
    if (
      !("data" in waitingFor) ||
      !waitingFor.data ||
      (!("player" in waitingFor.data) &&
        waitingFor.type !== "LoopShortcut" &&
        waitingFor.type !== "PrecastCopyShortcutOffer")
    ) {
      return null;
    }
    return state.priority_player === PLAYER_ID ? null : state.priority_player;
  }

  function beginAttempt(state: GameState, playerId: number): AIAttempt {
    const store = useGameStore.getState();
    const attempt: AIAttempt = {
      generation: ++attemptGeneration,
      gameSessionGeneration: store.gameSessionGeneration,
      claim: currentEngineClaim(),
      prompt: { fence: enginePromptFence(state), waitingFor: state.waiting_for },
      playerId,
    };
    pending = true;
    return attempt;
  }

  function isAttemptCurrent(attempt: AIAttempt, mayReportSentFailure = false): boolean {
    if (!active || attempt.generation !== attemptGeneration) return false;
    const store = useGameStore.getState();
    if (store.gameSessionGeneration !== attempt.gameSessionGeneration) return false;
    // A restore or an import that kept the generation and left the prompt
    // identical still took the engine over.
    if (attempt.claim !== currentEngineClaim()) return false;
    // Recovery is replacing the game this decision was made for. Its work (a
    // provider request included) stops here; the subscription decides again
    // when recovery ends.
    if (!mayReportSentFailure && isEngineRecovering(store)) return false;
    const state = store.gameState;
    const waitingFor = state?.waiting_for ?? null;
    if (!state || !waitingFor) return false;
    if (!sameAttemptPrompt(attempt.prompt, { fence: enginePromptFence(state), waitingFor })) return false;
    if (authorizedAiPlayer(waitingFor, state) !== attempt.playerId) return false;
    return true;
  }

  function finishAttempt(attempt: AIAttempt): boolean {
    if (attempt.generation !== attemptGeneration) return false;
    pending = false;
    return true;
  }

  function invalidateAttempt(): void {
    attemptGeneration++;
    pending = false;
    clearAiDecisionDiagnostic();
    // A decision that moved on must not keep a provider call alive: the engine
    // would refuse the stale reply anyway, and the socket is worth reclaiming.
    llmAbort?.abort();
    llmAbort = null;
    if (timeoutId != null) {
      clearTimeout(timeoutId);
      timeoutId = null;
    }
  }

  /** The prompt whose loop-recording key check the engine answered with no proposal. */
  let loopKeyCheckedPrompt: unknown = null;

  function promptKey(state: GameState): unknown {
    const fence = enginePromptFence(state);
    return fence ? `${fence.identity}:${fence.revision}` : state;
  }

  /**
   * CR 732.2a: under Tournament loop detection an AI seat reports its loop-recording key as a
   * human client does; the engine decides which key is due. Returns whether a check started,
   * so no decision is scheduled until the engine has no key proposal for this prompt.
   */
  function checkLoopKey(state: GameState): boolean {
    if (state.loop_detection?.type !== "Tournament") return false;
    const adapter = useGameStore.getState().adapter;
    if (!adapter?.getAiLoopKeyProposal) return false;
    const prompt = promptKey(state);
    if (prompt === loopKeyCheckedPrompt) return false;
    pending = true;
    const generation = ++attemptGeneration;
    const localOwner = adapter.mutateLocal ? getLocalGameBinding() : undefined;
    const sentClaim = currentEngineClaim();
    const sent = useGameStore.getState();
    void (async () => {
      // A lost engine is left to recovery, whose restored board schedules the next check.
      let engineLost = false;
      try {
        const proposal = await adapter.getAiLoopKeyProposal!([...aiPlayerIds]);
        if (!active || generation !== attemptGeneration) return;
        if (proposal) await dispatchAiActionProposal(proposal);
        else loopKeyCheckedPrompt = prompt;
      } catch (e) {
        if (isEnginePanic(e) || isStateLost(e)) {
          engineLost = true;
          await recoverLostEngine(
            e, "ai-loopKey", sent, sentClaim, localOwner,
            () => active && generation === attemptGeneration,
          );
        } else {
          debugLog(`AI loop-recording key check failed: ${e instanceof Error ? e.message : String(e)}`, "warn");
          loopKeyCheckedPrompt = prompt;
        }
      } finally {
        if (generation === attemptGeneration) {
          pending = false;
          if (active && !engineLost) checkAndSchedule();
        }
      }
    })();
    return true;
  }

  function checkAndSchedule() {
    if (!active || pending) return;

    const { gameState: state, pendingUndoId } = useGameStore.getState();
    // Nothing starts while engine recovery restores a save; the subscription
    // schedules again when it ends.
    if (isEngineRecovering(useGameStore.getState())) return;
    // Nothing starts while an undo runs: until it commits, the store shows the
    // state being undone and the engine may already hold the restored one, so
    // a request built now could render another seat's decision. The store
    // subscription calls back here once the undo settles.
    if (pendingUndoId !== null) return;
    if (!state?.waiting_for) return;

    const waitingFor = state.waiting_for;

    // Game over -- stop scheduling
    if (waitingFor.type === "GameOver") return;

    if (checkLoopKey(state)) return;

    // CR 103.5: Simultaneous mulligan — pending may contain multiple players;
    // route to the first AI seat that still owes a decision/bottom selection.
    // For all other states, the engine-authored `priority_player` is the
    // authorized submitter, including controlled turns (CR 723.5).
    const mulliganPid = aiPendingForMulligan(
      waitingFor as { type: string; data?: { pending?: { player: number }[] } },
    );
    const waitingPlayerId = authorizedAiPlayer(waitingFor, state);
    if (waitingPlayerId === null) return;

    // Reset failure counters when the WaitingFor state changes (type or player).
    // `consecutiveFailures` gates normal→fallback escalation; `totalFailures`
    // is the absolute hard stop that kills the controller.
    const key = waitingForKey(waitingFor, mulliganPid);
    if (key !== lastWaitingForKey) {
      lastWaitingForKey = key;
      consecutiveFailures = 0;
      totalFailures = 0;
      lastDispatchError = null;
    }

    // Hard stop: if we've burned through both the normal and fallback paths
    // on the same key without progress, the engine is unrecoverably stuck
    // for this seat. Surface to the user instead of spinning. Previously
    // there was no absolute cap — fallback failures could loop indefinitely,
    // generating log storms.
    if (totalFailures >= MAX_TOTAL_FAILURES) {
      debugLog(
        `AI controller halting: ${totalFailures} failures on ${waitingFor.type}`,
        "error",
      );
      notifyEngineLost(`ai-controller-stuck:${waitingFor.type}`);
      stop();
      return;
    }

    const useTacticalFallback = consecutiveFailures >= MAX_CONSECUTIVE_FAILURES;
    if (useTacticalFallback && !useGameStore.getState().adapter?.getAiTacticalActionProposal) {
      debugLog(
        `AI controller halted after ${MAX_CONSECUTIVE_FAILURES} failed proposals on ${waitingFor.type}; no tactical fallback is available`,
        "error",
      );
      notifyEngineLost(`ai-controller-stuck:${waitingFor.type}`);
      stop();
      return;
    }

    scheduleAction(waitingPlayerId, useTacticalFallback);
  }

  function scheduleAction(playerId: number, useTacticalFallback: boolean) {
    if (pending) return;

    // Start computing immediately — in parallel with the artificial delay.
    // This turns additive latency (delay + compute) into max(delay, compute),
    // which matters most for deeper engine-owned searches.
    const { adapter, gameMode, gameState } = useGameStore.getState();
    const proposalAdapter = adapter;
    const localOwner = adapter?.mutateLocal ? getLocalGameBinding() : undefined;
    if (!localOwner && adapter?.mutateLocal && !isAuthorityRemote(gameMode)) return;
    // Each seat has its own difficulty — a controller driving three AI players
    // can simultaneously run Easy, Medium, and VeryHard policies.
    const difficulty = difficultyByPlayerId.get(playerId) ?? "Medium";
    const waitingForType = gameState?.waiting_for?.type;
    const scheduledWaitingFor = gameState?.waiting_for ?? null;
    if (!gameState || !scheduledWaitingFor) return;
    const getProposal = useTacticalFallback
      ? adapter?.getAiTacticalActionProposal
      : adapter?.getAiActionProposal;
    if (!getProposal) return;
    const attempt = beginAttempt(gameState, playerId);
    const waitingFor = waitingForDebugLabel(scheduledWaitingFor);
    recordAiDecisionDiagnostic({
      stage: "awaiting-proposal",
      playerId,
      difficulty,
      waitingFor,
    });
    // Defer invocation into the promise chain. `Promise.resolve(call())`
    // evaluates `call()` first, so a synchronous adapter exception used to
    // bypass the timeout callback's catch/finally and strand `pending = true`.
    let lookupFailed = false;
    const lookup = async <T>(call: () => T | Promise<T>): Promise<T | null> => {
      if (!isAttemptCurrent(attempt)) return null;
      const sentClaim = currentEngineClaim();
      const sent = useGameStore.getState();
      try {
        return await call();
      } catch (error) {
        if (!isEnginePanic(error) && !isStateLost(error)) throw error;
        lookupFailed = true;
        await recoverLostEngine(
          error, "ai-getAction", sent, sentClaim, localOwner,
          (mayReportSentFailure) => isAttemptCurrent(attempt, mayReportSentFailure),
        );
        return null;
      }
    };
    const heuristicProposal = (): Promise<AiActionProposal | null> =>
      Promise.resolve().then(() => lookup(() => getProposal.call(adapter, difficulty, playerId)));
    // An LLM seat is tried first and falls back to the heuristic AI on any
    // failure. The tactical-fallback path deliberately skips the LLM entirely:
    // it exists to recover a seat whose proposals keep failing, and adding a
    // network round trip to a recovery path is the wrong trade.
    const llmSeatIndex = llmSeatIndexByPlayerId.get(playerId);
    const llmState = useLlmStore.getState();
    const seatChoice = llmSeatIndex == null ? null : llmState.seatBindings[llmSeatIndex];
    const candidateId = seatChoice === undefined ? llmState.defaultOpponentProfileId : seatChoice;
    let proposalPromise: Promise<AiActionProposal | null>;
    if (useTacticalFallback || llmSeatIndex == null || !candidateId || llmDisabled.has(playerId)) {
      proposalPromise = heuristicProposal();
    } else {
      llmAbort?.abort();
      const abort = new AbortController();
      llmAbort = abort;
      let chargedToProvider = false;
      proposalPromise = llmActionProposal(
        playerId,
        difficulty,
        llmSeatIndex,
        abort.signal,
        () => isAttemptCurrent(attempt),
        (charged) => { chargedToProvider = charged; },
        () => llmSettingsRevisions.get(playerId) ?? 0,
        lookup,
      )
        .catch((error) => {
          if (abort.signal.aborted || !isAttemptCurrent(attempt)) return null;
          reportLlmFailure(
            `LLM opponent (player ${playerId}) failed; using the engine AI`,
            error,
          );
          return null;
        })
        .then((proposal) => {
          if (lookupFailed || !isAttemptCurrent(attempt)) return null;
          // A cancelled call is not the provider's fault — the decision simply
          // moved on — so it must not count toward giving up on the seat.
          if (!abort.signal.aborted && chargedToProvider) {
            recordLlmOutcome(playerId, proposal != null);
          }
          return proposal ?? heuristicProposal();
        });
    }
    // Suppress unhandled-rejection warnings if stop() cancels the timeout
    // before it fires and nothing else awaits this promise.
    proposalPromise.catch(() => {});

    // Mulligan is a binary keep/mulligan decision with no strategic complexity to
    // humanize — skip the artificial delay so the decision resolves as soon as the
    // engine returns (computation is near-instant after our optimizations).
    const isMulligan =
      waitingForType === "MulliganDecision" ||
      waitingForType === "OpeningHandBottomCards";
    // Stack pressure scales only the artificial humanization delay; it never
    // owns or skips the AI decision. Rate-driven pressure keeps low-depth,
    // high-churn loops from paying a full 500–900ms beat on every cycle
    // (Rapid → ~75ms).
    const stackLen = gameState?.stack?.length ?? 0;
    const baseDelay = isMulligan ? 0 : AI_BASE_DELAY_MS + Math.random() * AI_DELAY_VARIANCE_MS;
    const delay = Math.round(baseDelay * pressureMultiplier(effectiveStackPressure(stackLen)));
    timeoutId = setTimeout(async () => {
      timeoutId = null;
      let failed = false;
      let waitForReplacement = false;
      try {
        const proposal = await proposalPromise;
        if (lookupFailed) {
          waitForReplacement = true;
          return;
        }
        // Re-check the complete attempt identity after every await. A matching
        // WaitingFor payload in a new game/session is still stale.
        if (!isAttemptCurrent(attempt)) {
          const currentWaitingFor = useGameStore.getState().gameState?.waiting_for ?? null;
          debugLog(
            `AI ignored stale ${proposal?.action.type ?? "proposal"} for player ${playerId + 1}: waitingFor changed from ${waitingForDebugLabel(scheduledWaitingFor)} to ${waitingForDebugLabel(currentWaitingFor)}`,
            "info",
          );
          return;
        }
        const currentGameState = useGameStore.getState().gameState;
        const currentWaitingFor = currentGameState?.waiting_for ?? null;
        if (proposal == null) {
          debugLog(
            `AI returned no engine-bounded proposal for player ${playerId} (waitingFor: ${currentWaitingFor?.type ?? "none"})`,
            "warn",
          );
          failed = true;
          return;
        }
        // CR 805.5a + CR 723.5: on a shared-team window a proposal owned by
        // an unpassed teammate is live — not a sign the engine advanced — so
        // the holder-mismatch reconcile admits the parked holder OR an exact
        // engine-authored (owner, actor) pair, never a stale pairing.
        const scheduledBindings = currentGameState?.derived?.priority_decision_bindings;
        if (
          scheduledWaitingFor.type === "Priority"
          && proposal.semanticOwner !== scheduledWaitingFor.data.player
          && !scheduledBindings?.some(
            (b) =>
              b.semantic_owner === proposal.semanticOwner &&
              b.authorized_actor === proposal.actor,
          )
        ) {
          // The live engine may have advanced beyond the displayed prompt.
          // Reconcile its atomic snapshot before scheduling another decision.
          if (!proposalAdapter || useGameStore.getState().adapter !== proposalAdapter) return;
          const snapshot = await proposalAdapter.getSnapshot();
          if (!isAttemptCurrent(attempt)) return;
          const currentStore = useGameStore.getState();
          if (currentStore.adapter !== proposalAdapter || !currentStore.gameState) return;
          if (stateFingerprint(snapshot.state) !== stateFingerprint(currentStore.gameState)) {
            // Do not queue a snapshot that could outlive this game session.
            // With no events, an idle dispatch commits synchronously.
            if (!isDispatchIdle()) return;
            await processRemoteUpdate(snapshot, []);
            return;
          }
          failed = true;
          return;
        }
        const guess = describeAiCardPredicateGuess(proposal.action, currentWaitingFor, currentGameState);
        if (guess != null) {
          debugLog(`AI player ${playerId + 1} randomly ${guess}`, "info");
        }
        // The proposal carries the engine-derived authorized actor. The UI
        // never substitutes `playerId` or reconstructs an action from the
        // prompt, which keeps controlled turns and simultaneous decisions in
        // the authority boundary.
        if (!isAttemptCurrent(attempt)) return;
        recordAiDecisionDiagnostic({
          stage: "submitting-proposal",
          playerId,
          difficulty,
          waitingFor,
        });
        const submission = await dispatchAiActionProposal(proposal);
        if (!isAttemptCurrent(attempt)) return;
        // The proposal boundary returns a tagged stale result without mutating
        // the store. That is a normal race, not a failed AI decision: leave
        // the counters untouched and let the final scheduler re-query the
        // engine's newly issued finite domain.
        if (submission.status === "stale") {
          debugLog(`AI proposal was stale for player ${playerId + 1}; re-querying`, "info");
          return;
        }
      } catch (e) {
        if (!isAttemptCurrent(attempt)) return;
        lastDispatchError = e instanceof Error ? e.message : String(e);
        recordAiDecisionDiagnostic({
          stage: "failed",
          playerId,
          difficulty,
          waitingFor,
          error: lastDispatchError,
        });
        debugLog(`AI error choosing action: ${lastDispatchError}`);
        failed = true;
      } finally {
        if (finishAttempt(attempt)) {
          if (failed) {
            consecutiveFailures++;
            totalFailures++;
          }
          if (active && !waitForReplacement && useGameStore.getState().gameSessionGeneration === attempt.gameSessionGeneration) {
            checkAndSchedule();
            if (!pending) clearAiDecisionDiagnostic();
          }
        }
      }
    }, delay);
  }

  function start() {
    active = true;
    clearAiDecisionDiagnostic();
    if (unsubscribe) {
      unsubscribe();
      unsubscribe = null;
    }
    watchLlmSettings();
    debugLog(`AI controller started (configured seats: [${[...aiPlayerIds].join(",")}], dynamic for all non-human)`, "warn");
    // Event-driven design: subscribe to WaitingFor changes and let each
    // seat's turn naturally surface via the store. This means reconnect
    // is implicit — whichever seat holds priority after a reconnect
    // triggers `checkAndSchedule`, regardless of how many AI seats the
    // controller supervises. No per-seat iteration needed; the bug that
    // previously stalled P3/P4 was caused by an action-only API accepting a
    // default `playerId` elsewhere, not by this loop.
    const initialStore = useGameStore.getState();
    let observedWaitingFor = initialStore.waitingFor;
    let observedFence = enginePromptFence(initialStore.gameState);
    let observedSessionGeneration = initialStore.gameSessionGeneration;
    let observedPendingUndoId = initialStore.pendingUndoId;
    let observedRecovering = isEngineRecovering(initialStore);
    let observedActor = initialStore.gameState
      ? authorizedAiPlayer(initialStore.gameState.waiting_for, initialStore.gameState)
      : null;
    unsubscribe = useGameStore.subscribe(
      (s) => s,
      () => {
        if (!active) return;
        const store = useGameStore.getState();
        const fence = enginePromptFence(store.gameState);
        const actor = store.gameState
          ? authorizedAiPlayer(store.gameState.waiting_for, store.gameState)
          : null;
        const promptChanged = observedFence && fence
          ? observedFence.identity !== fence.identity || observedFence.revision !== fence.revision || actor !== observedActor
          : store.waitingFor !== observedWaitingFor;
        const sessionChanged = store.gameSessionGeneration !== observedSessionGeneration;
        // An undo beginning ends the decision under way before the restore's
        // first await, so its reply, which the engine would refuse as stale,
        // is never read or counted against the seat's provider. One settling,
        // committed or failed, lets the seats decide again.
        const undoChanged = store.pendingUndoId !== observedPendingUndoId;
        observedWaitingFor = store.waitingFor;
        observedFence = fence;
        observedSessionGeneration = store.gameSessionGeneration;
        observedPendingUndoId = store.pendingUndoId;
        // A recovery that ended without a new prompt or session (it failed, or
        // its session was replaced) still lets the seats decide again. The
        // attempt that raised it is left alone: it reports its own failure.
        const recovering = isEngineRecovering(store);
        const recoveryEnded = observedRecovering && !recovering;
        observedRecovering = recovering;
        observedActor = actor;

        if (promptChanged || sessionChanged || undoChanged) {
          invalidateAttempt();
          // A new snapshot gets a fresh failure budget even for an A→A
          // transition whose serialized WaitingFor payload is identical.
          lastWaitingForKey = null;
          // The store binds a newly published local installation in the
          // same synchronous task as its coherent snapshot.
          if (sessionChanged) queueMicrotask(checkAndSchedule);
          else checkAndSchedule();
        } else if (recoveryEnded) {
          checkAndSchedule();
        }
      },
    );
    checkAndSchedule();
  }

  function stop() {
    active = false;
    invalidateAttempt();
    clearAiDecisionDiagnostic();
  }

  function dispose() {
    stop();
    if (unsubscribe) {
      unsubscribe();
      unsubscribe = null;
    }
    unsubscribeLlmSettings?.();
    unsubscribeLlmSettings = null;
  }

  return { start, stop, dispose };
}
