import type { InteractionResponseSpec, ViewerInteraction } from "../adapter/generated/interaction";
import type { GameAction, GameState, PlayerId, WaitingFor } from "../adapter/types";
import { PLAYER_ID, SPECTATOR_PLAYER_ID } from "../constants/game";
import type { GameMode } from "../stores/gameStore";
import { seatSource, useGameStore } from "../stores/gameStore";
import { useMultiplayerStore } from "../stores/multiplayerStore";

/**
 * The one seat resolver both entry points below share, so they cannot drift the
 * way the two hand-typed mode lists they replace did. Which modes take their
 * seat off a wire is the census's question, not this file's: see `seatSource`
 * in `stores/gameStore.ts`.
 *
 * `spectatorSeat` is the one place the two entry points legitimately differ,
 * and it is a parameter so that the difference is stated rather than repeated.
 * `getPlayerId()` answers `SPECTATOR_PLAYER_ID`, which `dispatch.ts` reads to
 * refuse submitting actions. `usePlayerId()` answers `PLAYER_ID`, because
 * display surfaces render a spectated game from seat 0's side — `HudBadges.tsx`
 * states that contract outright and gates its second-person copy on
 * `useSpectatorMode()` because of it. Widening the hook to 255 would empty
 * every `players[playerId]` lookup on the spectator board.
 */
function resolveLocalSeat(
  gameMode: GameMode | null,
  activePlayerId: PlayerId | null,
  spectatorSeat: PlayerId,
): PlayerId {
  switch (seatSource(gameMode)) {
    case "wire-assigned":
      // Seat not delivered yet (setup still in flight): seat 0 is what every
      // caller read before the assignment arrived, so this changes nothing.
      return activePlayerId ?? PLAYER_ID;
    case "no-seat":
      return spectatorSeat;
    case "seat-zero":
      return PLAYER_ID;
  }
}

function currentLocalPlayerId(): PlayerId {
  return resolveLocalSeat(
    useGameStore.getState().gameMode,
    useMultiplayerStore.getState().activePlayerId,
    SPECTATOR_PLAYER_ID,
  );
}

/**
 * The decision owner a viewer answers for on a DeclareAttackers prompt:
 * the binding whose authorized actor is the viewer, or null when the
 * viewer holds none (not their share to stage). The engine publishes one
 * scoped attacker list per living team member; the client looks the
 * viewer's owner up in that map instead of filtering by controller, so a
 * teammate sees their own creatures and a Mindslaver controller sees the
 * controlled seat's.
 */
export function resolveDeclareAttackersOwner(
  gameState: GameState | null | undefined,
  playerId: PlayerId,
): PlayerId | null {
  if (gameState?.waiting_for?.type !== "DeclareAttackers") return null;
  const bindings = gameState.derived?.declare_attackers_decision_bindings;
  return bindings?.find((binding) => binding.authorized_actor === playerId)?.semantic_owner ?? null;
}

/** React hook: the seat this client occupies. Solo modes are seat 0 by
 *  construction; every mode that takes its seat off a wire reads the assignment
 *  the server, P2P host, or draft pod delivered. */
export function usePlayerId(): PlayerId {
  const gameMode = useGameStore((s) => s.gameMode);
  const activePlayerId = useMultiplayerStore((s) => s.activePlayerId);

  return resolveLocalSeat(gameMode, activePlayerId, PLAYER_ID);
}

/** Non-React getter for use in plain functions (autoPass, gameLoopController). */
export function getPlayerId(): PlayerId {
  return currentLocalPlayerId();
}

/**
 * The seat that must act next for `waitingFor` — the *semantic* actor, which
 * differs from the engine's `priority_player` (the re-derived authorized
 * submitter). Resolves the variants that name their actor in another field
 * (Vote delegation, Assist, loop shortcuts, Resolve All consent); otherwise
 * the variant's `player`. Exported so display surfaces (e.g. `useTurnStatus`)
 * read this single authority instead of cloning the logic.
 */
export function waitingPlayer(waitingFor: WaitingFor | null): PlayerId | null {
  if (!waitingFor || waitingFor.type === "GameOver") return null;
  if (waitingFor.type === "LibraryTopArrangement") return waitingFor.data.chooser;
  // `VoteChoice.actor` names who submits the next `ChooseOption`. Classic
  // Council's-dilemma votes carry `{ type: "SubjectActs" }` so the current
  // subject (`player`) acts for themselves. Battlebond friend-or-foe (no
  // explicit CR section) carries `{ type: "Delegated", data: <controller> }`
  // so the spell controller is the authorized submitter while `player`
  // cycles through subjects. Resolving here makes
  // `useCanActForWaitingState` route the action to the correct seat.
  if (waitingFor.type === "VoteChoice") {
    const { actor, player } = waitingFor.data;
    return actor.type === "Delegated" ? actor.data : player;
  }
  // CR 702.132a: Assist payment — the CHOSEN helper acts on this step, not the
  // caster. The prompt carries `caster`/`chosen` (no `player` field), so route
  // authorization to `chosen` here. (`AssistChoosePlayer` carries `player` =
  // caster and falls through to the default below.)
  if (waitingFor.type === "AssistPayment") {
    return waitingFor.data.chosen;
  }
  // CR 732.2a: LoopShortcut routes authorization to the proposer, whose data
  // field is `proposer` (not `player`); mirror engine `acting_player()`
  // (game_state.rs). Without this the declare modal's actor gate returns false
  // and it never renders. `RespondToShortcut` carries `player` → default below.
  if (
    waitingFor.type === "LoopShortcut"
    || waitingFor.type === "PrecastCopyShortcutOffer"
  ) {
    return waitingFor.data.proposer;
  }
  // Resolve All consent names its actor `representative` (no `player` field);
  // mirror engine `WaitingFor::acting_authority()` (game_state.rs). Who may
  // answer is a separate question: see `consentAnswerIssued`.
  if (waitingFor.type === "ResolveAllConsent") {
    return waitingFor.data.representative;
  }
  return "player" in waitingFor.data ? waitingFor.data.player : null;
}

/**
 * Whether the engine issued this client an answer to the live Resolve All
 * consent prompt. The engine freezes the submitter at proposal time, which a
 * control effect (CR 723.5) makes differ from the `representative`, and the
 * client cannot see that record, so seat identity cannot decide this.
 */
function consentAnswerIssued(
  waitingFor: WaitingFor | null,
  legalActions: GameAction[],
): boolean {
  if (waitingFor?.type !== "ResolveAllConsent") return false;
  return legalActions.some(
    (action) =>
      action.type === "RespondResolveAllConsent" &&
      action.data.epoch === waitingFor.data.epoch,
  );
}

/**
 * Whether the engine issued this viewer a submittable schema of the given type.
 * CR 723.5 + CR 805.8: a player who controls another player's team makes that
 * player's decisions, so the engine's issued opportunity, not the named
 * chooser's seat, decides who answers. `undefined` when the projection is
 * absent, leaving authorization to the engine-projected submitter fields.
 */
function schemaOpportunityIssued(
  viewerInteraction: ViewerInteraction | null,
  specType: InteractionResponseSpec["type"],
): boolean | undefined {
  if (!viewerInteraction) return undefined;
  return viewerInteraction.canSubmit && viewerInteraction.opportunities.some(
    ({ response }) => response.type === "schema" && response.data.spec.type === specType,
  );
}

/**
 * Whether the engine issued this viewer a submission for the live ordinary
 * priority window. CR 805.5a: a team's window is parked on one seat, yet every
 * living teammate has priority with it, and the engine publishes who may
 * submit in the viewer projection (`canSubmit`) however the prompt rotated.
 * `undefined` when the projection is absent (an older wire path), leaving the
 * published bindings and the named seat to decide.
 */
function priorityIssued(
  viewerInteraction: ViewerInteraction | null,
  waitingFor: WaitingFor | null,
): boolean | undefined {
  if (waitingFor?.type !== "Priority" || !viewerInteraction) return undefined;
  return viewerInteraction.canSubmit;
}

function canActForWaitingState(
  gameMode: GameMode | null,
  isSpectator: boolean,
  playerId: PlayerId,
  gameState: GameState | null,
  waitingFor: WaitingFor | null,
  answerIssued: boolean,
  arrangementIssued: boolean | undefined,
  priorityAnswer: boolean | undefined,
): boolean {
  if (gameMode === "spectate" || isSpectator) return false;
  if (!gameState || playerId === SPECTATOR_PLAYER_ID) return false;

  if (waitingFor?.type === "LibraryTopArrangement") {
    const authorizedSubmitter = gameState.derived?.unique_authorized_submitter ?? gameState.priority_player;
    return arrangementIssued ?? (authorizedSubmitter === playerId);
  }
  const semanticPlayer = waitingPlayer(waitingFor);
  if (semanticPlayer == null) return false;
  if (waitingFor?.type === "ResolveAllConsent") return answerIssued;
  // The engine's own answer to "may this viewer submit": it covers a rotated
  // team window and a controlled seat alike (CR 805.5a, CR 723.5).
  if (priorityAnswer !== undefined) return priorityAnswer;
  // CR 723.5 + CR 805.8: when the engine projects a unique authorized
  // submitter (single-actor prompts including UntapChoice, ChooseUntapSubset,
  // ChooseDrawStepOrder, and controlled shared-team turns), defer to it rather
  // than comparing against active_player — a controlled teammate's prompt names
  // the teammate, not the team's active representative.
  if (gameState.derived?.unique_authorized_submitter != null) {
    return gameState.derived.unique_authorized_submitter === playerId;
  }
  // CR 805.5a + CR 723.5: on a shared-team priority window `waitingFor` names
  // only the parked representative. The engine publishes every unpassed owner
  // with its authorized submitter, and that submitter may act too. This only
  // adds: the holder keeps the controls it had, which the engine still accepts.
  // Who the display says is deciding is the published list alone
  // (`stateDisplay`).
  const owesDecision = waitingFor?.type === "Priority"
    && (gameState.derived?.priority_decision_bindings ?? []).some(
      (candidate) => candidate.authorized_actor === playerId,
    );
  if (owesDecision || semanticPlayer === playerId) return true;
  // CR 805.10b: the combined attack declaration is team-owned — the engine
  // publishes every living member entitled to submit it while the window sits
  // on the representative. Membership alone cannot decide this: a departed
  // teammate stays listed in `derived.teammates` but is never bound.
  if (waitingFor?.type === "DeclareAttackers") {
    const bindings = gameState.derived?.declare_attackers_decision_bindings;
    if (bindings?.length) {
      return bindings.some((binding) => binding.authorized_actor === playerId);
    }
  }
  return gameState.turn_decision_controller === playerId && semanticPlayer === gameState.active_player;
}

/** Synchronous authorization check for event handlers that must read the latest stores. */
export function getCanActForWaitingState(): boolean {
  const gameStore = useGameStore.getState();
  const multiplayerStore = useMultiplayerStore.getState();
  const playerId = resolveLocalSeat(
    gameStore.gameMode,
    multiplayerStore.activePlayerId,
    SPECTATOR_PLAYER_ID,
  );

  return canActForWaitingState(
    gameStore.gameMode,
    multiplayerStore.isSpectator,
    playerId,
    gameStore.gameState,
    gameStore.waitingFor,
    consentAnswerIssued(gameStore.waitingFor, gameStore.legalActions),
    schemaOpportunityIssued(gameStore.viewerInteraction, "libraryTopArrangement"),
    priorityIssued(gameStore.viewerInteraction, gameStore.waitingFor),
  );
}

function perspectivePlayerId(playerId: PlayerId, gameState: GameState | null): PlayerId {
  return gameState?.turn_decision_controller === playerId ? gameState.active_player : playerId;
}

export function usePerspectivePlayerId(): PlayerId {
  const playerId = usePlayerId();
  return useGameStore((s) => perspectivePlayerId(playerId, s.gameState));
}

/** The board's bottom seat at the instant a presentation launches. */
export function getPerspectivePlayerId(): PlayerId {
  const { gameMode, gameState } = useGameStore.getState();
  const { activePlayerId } = useMultiplayerStore.getState();
  return perspectivePlayerId(resolveLocalSeat(gameMode, activePlayerId, PLAYER_ID), gameState);
}

export function useCanActForWaitingState(): boolean {
  const gameMode = useGameStore((s) => s.gameMode);
  const isSpectator = useMultiplayerStore((s) => s.isSpectator);
  const playerId = usePlayerId();
  const gameState = useGameStore((s) => s.gameState);
  const waitingFor = useGameStore((s) => s.waitingFor);
  const answerIssued = useGameStore((s) => consentAnswerIssued(s.waitingFor, s.legalActions));
  const arrangementIssued = useGameStore((s) =>
    schemaOpportunityIssued(s.viewerInteraction, "libraryTopArrangement"),
  );

  const priorityAnswer = useGameStore((s) => priorityIssued(s.viewerInteraction, s.waitingFor));

  return canActForWaitingState(
    gameMode,
    isSpectator,
    playerId,
    gameState,
    waitingFor,
    answerIssued,
    arrangementIssued,
    priorityAnswer,
  );
}
