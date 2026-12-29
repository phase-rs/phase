import { activateGameSleeve, activateOwnGameSleeve, type GameSleeveBindings } from "../services/gameSleeves";
import { createContext, useEffect, useRef, type ReactNode } from "react";
import { useTranslation } from "react-i18next";
import type { TFunction } from "i18next";

import {
  type FormatConfig,
  type GameAction,
  type MatchConfig,
  type MatchType,
  type PlayerId,
  type TokenImageRef,
  persistedGameStateView,
  type PersistedGameState,
} from "../adapter/types";
import { AdapterError, AdapterErrorCode } from "../adapter/types";
import { P2PHostAdapter, P2PGuestAdapter } from "../adapter/p2p-adapter";
import type { P2PAdapterEvent } from "../adapter/p2p-adapter";
import { WasmAdapter, getSharedAdapter } from "../adapter/wasm-adapter";
import { cutAnnouncements } from "../animation/announcedEvents";
import {
  NativeEngineVersionMismatchError,
  WebSocketAdapter,
  acknowledgeFullTerminalDelivery,
  readFullTerminalResult,
} from "../adapter/ws-adapter";
import { audioManager } from "../audio/AudioManager";
import type { NativeAiSeat, WsAdapterEvent } from "../adapter/ws-adapter";
import {
  ACTIVE_DECK_KEY,
  isRandomDeckSelection,
  loadActiveDeck,
  loadActiveDeckBracket,
  loadActiveDeckComboDeclaration,
} from "../constants/storage";
import type { ComboDeclaration, CommanderBracket } from "../types/bracket";
import { bracketToEngineTier, type CommanderBracketTier } from "../types/bracketEstimate";
import {
  buildLegalAiDeckCatalog,
  candidateDeclarations,
  candidateSeatDeck,
  submitCandidateSeatDeck,
  type AiDeckCandidate,
  type SeatDeclarations,
} from "../services/aiDeckCatalog";
import { pickRandomDeckCandidate } from "../services/randomDeckSelection";
import { withCatalogSavedNames } from "../services/randomPoolSelection";
import { cedhSeatProblem, pickAiSeatDecks, resolveRandomDrawPool } from "../services/aiRandomPool";
import { launchedAiSeats, resolveLocalAiSeatPlan, type LocalAiSeatPlan } from "../services/localAiSeatPlan";
import { adoptLoadedReturnMode, priorityModeAtLoadStart } from "../stores/loadedReturnMode";
import { AI_DECK_RANDOM, usePreferencesStore } from "../stores/preferencesStore";
import { CEDH_DIFFICULTY, effectiveAiDifficulty } from "../services/cedhLock";
import { createGameLoopController } from "../game/controllers/gameLoopController";
import { dispatchAction, processRemoteUpdate } from "../game/dispatch";
import { resyncFromAdapterSafely } from "../game/staleStateWatchdog";
import { debugLog } from "../game/debugLog";
import { clearPromptOverlayState } from "../game/sessionCleanup";
import { useGameplayPreferencesSync } from "../hooks/useGameplayPreferencesSync";
import { useLoopRecordingKey } from "../hooks/useLoopRecordingKey";
import { getPlayerId } from "../hooks/usePlayerId";
import { hostRoom, joinRoom } from "../network/connection";
import type { BrokerClient } from "../services/brokerClient";
import { loadP2PSession } from "../services/p2pSession";
import { loadP2PTerminalResult, type P2PTerminalResult } from "../services/p2pTerminalResult";
import type { ExpandedDeck, ParsedDeck } from "../services/deckParser";
import {
  captureActiveDeckSleeve,
  captureLaunchDeck,
  captureSeatSleeve,
  captureSubmissionArtPreferences,
  captureSubmissionSleeve,
  submitDeckList,
  submitParsedDeck,
  type LaunchDeckSnapshot,
  type SubmittedDeck,
  type SubmissionDeck,
} from "../services/deckSubmission";
import { formatSuppliesDeck } from "../data/formatRegistry";
import { emptySeatDeck, pileSeatDeck, pileSourceFromParam, type PileSource } from "../services/pileSource";
import { consumeRecentAutoUpdateMarker } from "../pwa/updateMarker";
import { inspectActiveQuickDraftLifecycle, loadDraftRun } from "../services/quickDraftPersistence";
import {
  CheckpointHistoryUnavailable,
  GameDiscarded,
  clearFullTerminalCleanupStrict,
  clearGameStrict,
  clearNativeSoloSession,
  clearOnlineSession,
  loadFullTerminalCleanupStrict,
  loadGameStrict,
  loadP2PHostSessionStrict,
  markNativeSoloSessionTerminal,
  type NativeSoloSessionIdentity,
  type AiSeatMeta,
} from "../services/gamePersistence";
import type { DraftRunState } from "../services/quickDraftPersistence";
import { draftSessionFormatConfig } from "../services/draftFormatConfig";
import { SPECTATOR_PLAYER_ID } from "../constants/game";
import { loadWsSession, saveWsSession } from "../services/multiplayerSession";
import { recoverFullTerminal } from "../services/fullTerminalRecovery";
import { detectServerUrl } from "../services/serverDetection";
import {
  canAttemptNativeEngine,
  ensureNativeEngine,
  nativeEngineKeyForCurrentOrigin,
} from "../services/nativeEngine";
import { NativeEngineSocket } from "../services/nativeEngineSocket";
import {
  clearGame,
  clearActiveGame,
  loadActiveGame,
  loadGame,
  hasLocalInstallation,
  retireLocalInstallation,
  nextGameSessionGeneration,
  saveActiveGame,
  useGameStore,
  type LocalGameSetup,
} from "../stores/gameStore";
import { presentTerminalResult } from "../stores/terminalResult";
import { currentEngineClaim } from "../stores/engineRecoveryGate";
import type { AISeatBinding } from "../game/controllers/aiController";
import { useMultiplayerStore } from "../stores/multiplayerStore";
import { useMultiplayerDraftStore, type DraftMatchPodReturn } from "../stores/multiplayerDraftStore";
import { isCoherentUnresolvedDraftStage, matchPayload } from "../stores/draftStore";
import {
  TURTLE_TEAMUP_SURVIVOR_IDENTITIES,
  assignRandomAvatars,
  avatarCardNameForName,
  fetchBossAvatarUrl,
} from "../services/playerAvatars";
import type { PlayerAvatarIdentity } from "../services/playerAvatars";
import { getSeatCount } from "../viewmodel/seatCount";
import { setSyntheticViewerName } from "../viewmodel/playerNames.ts";
import { releaseEngineOnLeave } from "../game/engineRecovery";

/** Build per-seat AI controller bindings for a game about to start. Reads
 *  the seats the game was launched with; falls back to a flat `difficulty`
 *  applied to every seat when there are none (e.g. resuming a pre-multi-AI
 *  save). */
function resolveAiSeatBindings(
  gameId: string,
  playerCount: number | undefined,
  fallbackDifficulty: string | undefined,
  launchAiSeats: AiSeatMeta[] | undefined,
): AISeatBinding[] | undefined {
  const count = playerCount ?? 2;
  const opponentCount = Math.max(0, count - 1);
  if (opponentCount === 0) return undefined;
  const snapshot = launchedAiSeats(gameId, launchAiSeats);
  const fallback = fallbackDifficulty ?? "Medium";
  return Array.from({ length: opponentCount }, (_, i) => ({
    playerId: i + 1,
    difficulty: snapshot?.[i]?.difficulty ?? fallback,
  }));
}

export function isDeckRejectedError(error: unknown): error is AdapterError {
  return error instanceof AdapterError && error.code === AdapterErrorCode.DECK_REJECTED;
}

function setupRandomAvatars(playerCount: number, seed: string, preservePlayerNames = false) {
  const avatars = assignRandomAvatars(playerCount, seed);
  const names = new Map<number, string>();
  const playerAvatars = new Map<number, PlayerAvatarIdentity>();
  setSyntheticViewerName(names, 0);
  for (const [playerId, avatar] of avatars.entries()) {
    if (playerId > 0) names.set(playerId, avatar.name);
    playerAvatars.set(playerId, { kind: "card", cardName: avatar.cardName });
  }
  useMultiplayerStore.setState(
    preservePlayerNames ? { playerAvatars } : { playerNames: names, playerAvatars },
  );
}

/**
 * Install one commander-derived identity per owner, and report whether it did.
 *
 * Derived from EVERY `is_commander` object in the state — deliberately NOT from
 * `command_zone`, which is only the cards sitting in the command zone at this
 * instant (`viewmodel/commanderColumn.ts` reads it that way). A commander that
 * has been cast, that died, or that was exiled is still its owner's commander
 * (CR 903.3), but it no longer appears in `command_zone` — so gating on that
 * list made a mid-game reload skip this derivation entirely and keep the random
 * planeswalker identities `setupRandomAvatars` seeded, swapping every seat's
 * name and avatar on refresh (issue #8053).
 *
 * A state with no commander object at all — a non-Commander game, or a snapshot
 * that has not loaded yet — writes NOTHING and answers `false`, so a caller's
 * existing fallback identities survive instead of being erased to empty maps.
 */
function setupCommanderAvatars(
  gameState: { objects: Record<number, { name: string; owner: number; is_commander?: boolean }> },
  preservePlayerNames = false,
): boolean {
  const names = new Map<number, string>();
  const commanderNames = new Map<number, string>();
  const playerAvatars = new Map<number, PlayerAvatarIdentity>();

  for (const obj of Object.values(gameState.objects)) {
    if (!obj?.is_commander) continue;
    if (commanderNames.has(obj.owner)) continue;
    commanderNames.set(obj.owner, obj.name);
  }

  if (commanderNames.size === 0) return false;

  for (const [playerId, cardName] of commanderNames) {
    names.set(playerId, cardName.split(",")[0].split(" //")[0]);
    playerAvatars.set(playerId, { kind: "card", cardName });
  }

  useMultiplayerStore.setState(
    preservePlayerNames ? { playerAvatars } : { playerNames: names, playerAvatars },
  );
  return true;
}

/**
 * Install Turtle Team-Up Horde seat identities, and report whether it did.
 *
 * Horde seats have no commander (boss-deck games are Constructed), so without
 * this the random fallback `setupRandomAvatars` seeds names the TMNT villains
 * after arbitrary planeswalkers ("Vivien") and gives survivors arbitrary
 * avatar art ("Karn"). Horde seats take the deployed Boss's short name and
 * pinned art instead; survivors take the Turtle roster in seat order.
 *
 * Seat and Boss SELECTION is the engine's (`derived.horde`, built from the
 * game-state authorities): this renders that projection and only formats it —
 * short names, Turtle theming, image lookup. It never scans `command_zone`
 * for a Boss and never classifies seats from the raw seat vector, so a
 * snapshot omitting that vector still resolves. The projection lists deployed
 * Bosses only — never the face-down Boss pile — so hidden Bosses cannot leak
 * through the seat identity. The Turtle-Team-Up gate below is presentation
 * theming (which avatar roster), not game-state derivation: other challenge
 * decks keep the existing random/commander identities.
 *
 * Like `setupCommanderAvatars`, writes NOTHING and answers `false` when this
 * isn't a Turtle Team-Up game or no Boss is deployed yet, so the caller's
 * fallback identities survive and the subscription keeps listening.
 */
function setupHordeAvatars(
  gameState: {
    format_config?: { format?: string; horde_ruleset?: { challenge_deck?: string } | null } | null;
    derived?: {
      horde?: {
        horde_seat_ids?: readonly number[];
        hero_player_ids?: readonly number[];
        deployed_boss_ids?: readonly number[];
      } | null;
    };
    objects: Record<number, { name: string; token_image_ref?: TokenImageRef | null }>;
  },
  gameId: string,
): boolean {
  if (gameState.format_config?.format !== "Horde") return false;
  if (gameState.format_config?.horde_ruleset?.challenge_deck !== "TurtleTeamUpHorde") {
    return false;
  }
  const horde = gameState.derived?.horde;
  const bossId = horde?.deployed_boss_ids?.[0];
  const boss = bossId != null ? gameState.objects[bossId] : undefined;
  if (!horde || bossId == null || !boss) return false;
  const hordeSeats = horde.horde_seat_ids ?? [];
  const names = new Map<number, string>();
  const playerAvatars = new Map<number, PlayerAvatarIdentity>();
  const bossShortName = boss.name.split(",")[0].split(" //")[0];
  for (const seatId of hordeSeats) {
    names.set(seatId, bossShortName);
  }
  (horde.hero_player_ids ?? []).forEach((seatId, survivorIndex) => {
    const turtle = TURTLE_TEAMUP_SURVIVOR_IDENTITIES[
      survivorIndex % TURTLE_TEAMUP_SURVIVOR_IDENTITIES.length
    ];
    names.set(seatId, turtle.name);
    playerAvatars.set(seatId, { kind: "card", cardName: turtle.cardName });
  });
  useMultiplayerStore.setState({ playerNames: names, playerAvatars });
  // Boss art resolves async through the token-image sidecar, so names never
  // wait on it. Merged into the stored map when it lands, bound to the game
  // id, the session generation, and the requested Boss: a debug import
  // replaces the session under the same route id (bumping only the
  // generation), and a stage clear replaces the Boss under the same session,
  // so an id-only fence would paint a stale portrait either way. A sidecar
  // miss leaves the seat without an avatar entry and the HUD renders the
  // initial tile.
  const bossRef = boss.token_image_ref;
  if (bossRef?.scryfall_id) {
    const generation = useGameStore.getState().gameSessionGeneration;
    void fetchBossAvatarUrl(bossRef).then((url) => {
      const current = useGameStore.getState();
      if (!url || current.gameId !== gameId) return;
      if (current.gameSessionGeneration !== generation) return;
      if (current.gameState?.derived?.horde?.deployed_boss_ids?.[0] !== bossId) return;
      const next = new Map(useMultiplayerStore.getState().playerAvatars);
      for (const seatId of hordeSeats) {
        next.set(seatId, { kind: "external", url });
      }
      useMultiplayerStore.setState({ playerAvatars: next });
    });
  }
  return true;
}

function setupDraftMatchAvatars(seed: string) {
  const { matchPairing, commanderLaunch, commanderSeat, transport, nativeMatchSeat } = useMultiplayerDraftStore.getState();

  // A native seat's game is seated only from the match the server announced
  // and started for it, and only for that match's game: the seats are the
  // server's `your_player` and `opponent_player`, never the 1v1 derivation
  // below. A native session with no binding for this game writes nothing (as
  // the Commander branch: a missing seat is never 0).
  if (transport === "native") {
    if (nativeMatchSeat?.gameId === seed) {
      writeOneVsOneDraftMatchSeats(
        seed,
        nativeMatchSeat.yourPlayer,
        nativeMatchSeat.opponentPlayer,
        nativeMatchSeat.opponentName,
      );
    }
    return;
  }

  // CR 903.13a: a Commander pod launches ONE shared N-seat game, so none of the
  // pairwise derivation below applies — `matchPairing` is null by design and
  // `localPlayerId` would hand every one of the four players seat 0, each guest
  // then rendering and acting as the HOST's seat.
  //
  // Fenced on the game id because `commanderLaunch` outlives its game: unfenced,
  // a LATER draft-match game would take this branch on a stale launch. Keyed on
  // the launch and not on `matchPairing == null`, which would also swallow an
  // unpaired ordinary draft-match.
  //
  // Writes `activePlayerId` and NOTHING else — the names and avatars for an
  // N-seat commander game are the extended online/p2p avatar effect's, which
  // derives them from each player's own commander. Returning before the
  // wholesale `setState` below is what keeps that from being erased.
  //
  // Re-derived on every run rather than consumed once: this effect's cleanup
  // calls `clearWireAssignedSeat()`, so a one-shot write would leave the seat
  // null after any remount. A null seat writes NOTHING — falling back to 0 here
  // is the exact defect this branch exists to remove.
  if (commanderLaunch?.gameId === seed) {
    if (commanderSeat !== null) {
      useMultiplayerStore.getState().setActivePlayerId(commanderSeat);
    }
    return;
  }

  // A P2P pod's match game has two players, 0 and 1, and this client knows
  // its own from its pairing: the opponent is the other one.
  const localPlayerId = matchPairing?.type === "HumanGuest" ? 1 : 0;
  const opponentName = matchPairing
    ? matchPairing.type === "Bot"
      ? matchPairing.botName
      : matchPairing.opponentName
    : null;
  writeOneVsOneDraftMatchSeats(seed, localPlayerId, localPlayerId === 0 ? 1 : 0, opponentName);
}

/**
 * The seat, names and avatars of a 1v1 draft-match game: this client plays
 * `localPlayerId`, its opponent `opponentPlayerId` (each as the caller's
 * authority assigned them), named `knownOpponentName` (a seeded random name
 * when none is known).
 */
function writeOneVsOneDraftMatchSeats(
  seed: string,
  localPlayerId: number,
  opponentPlayerId: number,
  knownOpponentName: string | null,
) {
  const randomAvatars = assignRandomAvatars(2, seed);
  const names = new Map<number, string>();

  const opponentName = knownOpponentName ?? randomAvatars[1]?.name ?? "Opponent";
  setSyntheticViewerName(names, localPlayerId);
  names.set(opponentPlayerId, opponentName);

  const avatarCards = new Map<number, string | undefined>([
    [localPlayerId, randomAvatars[localPlayerId]?.cardName ?? randomAvatars[0]?.cardName],
    [
      opponentPlayerId,
      avatarCardNameForName(opponentName) ?? randomAvatars[opponentPlayerId]?.cardName ?? randomAvatars[1]?.cardName,
    ],
  ]);
  const playerAvatars = new Map<number, PlayerAvatarIdentity>();
  for (const [playerId, cardName] of avatarCards) {
    if (!cardName) continue;
    playerAvatars.set(playerId, { kind: "card", cardName });
  }
  useMultiplayerStore.setState({
    activePlayerId: localPlayerId,
    playerNames: names,
    playerAvatars,
  });
}

/**
 * Drop this client's wire-assigned seat when a game session tears down.
 *
 * `activePlayerId` is written only from a wire (`playerIdentity`, P2P
 * `game_setup`, `setupDraftMatchAvatars`) and had no clear, so it outlived the
 * game that assigned it. Two consecutive wire-assigned games therefore shared
 * one value: until the second game's assignment arrived, `resolveLocalSeat`
 * handed out the FIRST game's seat. `SeatSource` does not cover this — it is
 * keyed on mode (`"seat-zero"` makes a solo game ignore the field), not on
 * session, so online → online reads the stale seat.
 *
 * Safe against a remount (React StrictMode double-mounts in dev) because every
 * wire-assigned mode re-establishes the seat when its effect re-runs:
 * draft-match re-runs `setupDraftMatchAvatars`, and a fresh WS/P2P-guest
 * adapter re-emits `playerIdentity` from `GameStarted` / `reconnect_ack`. The
 * P2P HOST is the one path with no remount re-emit (it emits only from its
 * game-start flow and from a resumed `initialize`) — it is unaffected because
 * the host is always seat 0, which is exactly what `resolveLocalSeat` falls
 * back to.
 */
function clearWireAssignedSeat(): void {
  useMultiplayerStore.getState().setActivePlayerId(null);
}

function playerNamesRecordToMap(playerNames: Record<number, string>): Map<number, string> {
  const names = new Map<number, string>();
  for (const [playerId, name] of Object.entries(playerNames)) {
    names.set(Number(playerId), name);
  }
  return names;
}

type ExpandedDeckWithTier = SubmittedDeck<ExpandedDeck> & {
  /** The owner's declared bracket; `null` is undeclared (the engine plays the estimate). */
  bracket_tier: CommanderBracketTier | null;
  /** The deck owner's two-card-combo answer; omitted means unanswered (the engine's default). */
  combo_declaration?: ComboDeclaration;
  sleeve?: SubmissionDeck["sleeve"];
};
type DeckListPayload = {
  player: ExpandedDeckWithTier;
  opponent: ExpandedDeckWithTier;
  ai_decks: ExpandedDeckWithTier[];
  /** AI difficulty strings per seat (opponent first, then extra AI decks).
   *  Passed through to the engine's `DeckList.ai_difficulties` field so the
   *  WASM bridge can gate cEDH bracket validation on AI difficulty rather than
   *  deck bracket tier. */
  ai_difficulties: string[];
};

function hasExactKeys(value: unknown, required: readonly string[], optional: readonly string[] = []): value is Record<string, unknown> {
  if (typeof value !== "object" || value === null || Array.isArray(value)) return false;
  const keys = Object.keys(value);
  return required.every((key) => Object.prototype.hasOwnProperty.call(value, key))
    && keys.every((key) => required.includes(key) || optional.includes(key));
}

function sameStringArray(value: unknown, expected: readonly string[]): boolean {
  return Array.isArray(value) && value.length === expected.length
    && value.every((entry, index) => typeof entry === "string" && entry === expected[index]);
}

/** Validate the name-only publication before decorating a separate in-memory submission. */
function matchesPublishedDraftPayload(value: unknown, run: DraftRunState): boolean {
  if (!hasExactKeys(value, ["player", "opponent", "ai_decks"], ["booster_pack_pool"])) return false;
  const matchesDeck = (deck: unknown, mainDeck: string[], companion: readonly string[] = []) =>
    hasExactKeys(deck, ["main_deck", "sideboard", "commander"], ["companion"])
    && sameStringArray(deck.main_deck, mainDeck)
    && sameStringArray(deck.sideboard, [])
    && sameStringArray(deck.commander, [])
    // CR 702.139a: the designation is published (even when empty) for the seat
    // that drafted it; it must be exactly the stored run's, and an absent key
    // means no designation.
    && sameStringArray(deck.companion ?? [], companion);
  if (!matchesDeck(value.player, run.playerDeck, run.companion ? [run.companion] : [])
    || !matchesDeck(value.opponent, run.opponentDeck)
    || !Array.isArray(value.ai_decks) || value.ai_decks.length !== 0) return false;
  const pool = run.booster_pack_pool;
  if (pool === undefined) return !Object.prototype.hasOwnProperty.call(value, "booster_pack_pool");
  if (pool === null) return value.booster_pack_pool === null;
  return Array.isArray(pool) && sameStringArray(value.booster_pack_pool, pool);
}

function nativeAiSeatsFromDeckList(deckList: DeckListPayload): NativeAiSeat[] {
  return [deckList.opponent, ...deckList.ai_decks].map((deck, index) => ({
    seatIndex: index + 1,
    difficulty: deckList.ai_difficulties[index] ?? "Medium",
    deck,
  }));
}

/** One fresh handoff binds every locally configured seat without changing publication. */
async function submitLocalHandoff<T extends {
  player: SubmissionDeck;
  opponent: SubmissionDeck;
  ai_decks: SubmissionDeck[];
}>(
  payload: T,
  presentation: Pick<SubmissionDeck, "sleeve">,
  run: DraftRunState | null,
) {
  const snapshot = captureSubmissionArtPreferences();
  const human = { ...payload.player, sleeve: presentation.sleeve };
  const [player, opponent, ...ai_decks] = await Promise.all(
    [human, payload.opponent, ...payload.ai_decks].map((deck) => submitDeckList(deck, snapshot)),
  );
  // The loader consumes canonical copies first and clamps the following art
  // rows to the remaining section/name budget.
  const bindMainPrintings = (deck: typeof player, rows: DraftRunState["playerMainPrintings"]) =>
    rows === undefined ? deck : { ...deck, printings: [...rows, ...(deck.printings ?? [])] };
  return {
    ...payload,
    player: bindMainPrintings(player, run?.playerMainPrintings),
    opponent: bindMainPrintings(opponent, run?.opponentMainPrintings),
    ai_decks,
  };
}

/** Restores normal local resume behavior only after native setup has failed. */
function saveWasmAiResumePointer(
  gameId: string,
  fallbackDifficulty: string | undefined,
  playerCount: number | undefined,
  formatConfig: FormatConfig | undefined,
  pile: string | undefined,
  launchAiSeats: AiSeatMeta[] | undefined,
): void {
  // A start flow that chose this game's seats (Host Game's all-AI path, a deck
  // link) owns the per-seat difficulty and deck: keep it rather than
  // re-deriving the seats from single-player preferences.
  const existing = loadActiveGame();
  const launched = launchedAiSeats(gameId, launchAiSeats);
  if (launched && launched.length > 0) {
    saveActiveGame({
      id: gameId,
      mode: "ai",
      difficulty: launched[0].difficulty,
      aiSeats: launched,
      formatConfig: (existing?.id === gameId ? existing.formatConfig : undefined) ?? formatConfig,
      pile,
    });
    return;
  }
  const { aiSeats, cedhMode } = usePreferencesStore.getState();
  const opponentCount = Math.max(1, (playerCount ?? 2) - 1);
  const seats = Array.from({ length: opponentCount }, (_, index) => {
    const seat = aiSeats[index];
    return {
      difficulty: effectiveAiDifficulty(seat?.difficulty ?? fallbackDifficulty ?? "Medium", cedhMode),
      deckId: seat?.deckId === AI_DECK_RANDOM ? null : seat?.deckId ?? null,
    };
  });
  saveActiveGame({
    id: gameId,
    mode: "ai",
    difficulty: seats[0]?.difficulty ?? fallbackDifficulty ?? "Medium",
    aiSeats: seats,
    formatConfig,
    pile,
  });
}

function nativeFallbackReason(error: unknown): string {
  return error instanceof NativeEngineVersionMismatchError
    ? "server_version_mismatch"
    : "native_engine_unavailable";
}

// Server address of the shell-owned native engine; its sockets come from a factory.
const NATIVE_ENGINE_SERVER_URL = "native-engine";

// The empty decklist a seat submits when it has no deck to send.
const EMPTY_PARSED_DECK: ParsedDeck = { main: [], sideboard: [] };

function emptySeat(): ExpandedDeckWithTier {
  return { ...emptySeatDeck(), bracket_tier: null };
}

function buildPlayerOnlyDeckList(player: ExpandedDeckWithTier): DeckListPayload {
  return { player, opponent: emptySeat(), ai_decks: [], ai_difficulties: [] };
}

// Exported for the Horde payload regression tests; production callers go
// through the GameProvider start flow.
export async function buildLocalAiDeckList(
  t: TFunction<["game", "multiplayer"]>,
  deck: ParsedDeck | null,
  playerCount: number,
  formatConfig: FormatConfig | undefined,
  selectedMatchType: MatchType | undefined,
  playerBracket: CommanderBracket | null,
  comboDeclaration: ComboDeclaration,
  pileSource: PileSource,
  seats: readonly LocalAiSeatPlan[],
  launchDeck?: LaunchDeckSnapshot,
  localSleeves?: GameSleeveBindings,
): Promise<DeckListPayload> {
  const presentation = launchDeck?.presentation ?? (deck && !(formatConfig && formatSuppliesDeck(formatConfig.format))
    ? captureActiveDeckSleeve()
    : captureSubmissionSleeve());
  // Supplied-deck formats have no AI deck catalog: the pile seat submits the
  // host's pile (empty for the default or an engine-fixed deck) and every other
  // seat submits nothing, leaving the engine to load the shared or fixed deck.
  if (formatConfig && formatSuppliesDeck(formatConfig.format)) {
    const opponentCount = Math.max(1, playerCount - 1);
    const pile = await pileSeatDeck(formatConfig.format, pileSource, undefined, launchDeck?.parsedDeck);
    if (!pile) throw new Error(t("multiplayer:page.couldNotLoadDeck"));
    const aiDifficulties = seats.map((seat) => seat.difficulty);
    return {
      player: { ...pile, ...presentation, bracket_tier: null },
      opponent: emptySeat(),
      ai_decks: Array.from({ length: opponentCount - 1 }, emptySeat),
      ai_difficulties: aiDifficulties,
    };
  }

  // Horde: the human is a survivor bringing their own constructed deck; the
  // Horde seats are the self-piloting Horde, whose libraries are the
  // engine-supplied challenge decks injected by `load_horde_library`. No saved
  // deck is tagged "Horde", so Horde seats submit empty and must NOT be drawn
  // from the (empty) Horde-filtered catalog — but AI seats OUTSIDE the Horde
  // roster are allied survivors and need real decks from the unfiltered
  // catalog, or they start with an empty library and lose on their first draw.
  if (formatConfig && formatConfig.format === "Horde") {
    const { aiSeats, cedhMode } = usePreferencesStore.getState();
    const opponentCount = Math.max(1, playerCount - 1);
    // One catalog fetch serves the human Random fallback AND the AI survivor
    // seats: no format tag (the pool is unrestricted), but the picked
    // challenge deck, so the engine validates each candidate against the
    // challenge's survivor requirements (Commander shape for EDH hordes,
    // unrestricted for constructed-block hordes).
    const survivorCatalog = await buildLegalAiDeckCatalog({
      selectedMatchType,
      selectedChallengeDeck: formatConfig.horde_ruleset?.challenge_deck ?? null,
    });
    let hordePlayerDeck = deck;
    let hordePlayerDeclarations: SeatDeclarations = {
      bracket_tier: bracketToEngineTier(playerBracket),
      combo_declaration: comboDeclaration,
    };
    if (!hordePlayerDeck) {
      // Human chose "Random Deck": pick from the unfiltered catalog rather
      // than the Horde-tagged one (which is empty).
      const pick = pickRandomDeckCandidate(survivorCatalog.candidates, {});
      if (!pick) {
        throw new Error(t("gameProvider.noLegalAiDecks.generic"));
      }
      hordePlayerDeck = pick.deck;
      hordePlayerDeclarations = candidateDeclarations(pick);
    }
    // Seat map: player = seat 0 (human survivor), opponent = seat 1 (Horde
    // primary — the init path remaps archenemy_player onto the first AI seat),
    // ai_decks[i] = seat 2+i. The Horde roster is the primary plus one seat
    // per co-Horde deck; roster seats submit empty (the engine injects
    // challenge libraries), every other AI seat is an allied survivor.
    const hordeSeatCount =
      1 + (formatConfig.horde_ruleset?.co_horde_decks?.length ?? 0);
    const takenDeckIds = new Set<string>();
    const hordePicks: (AiDeckCandidate | null)[] = [];
    for (let i = 0; i < opponentCount - 1; i++) {
      if (i < hordeSeatCount - 1) {
        hordePicks.push(null);
        continue;
      }
      const pick = pickRandomDeckCandidate(survivorCatalog.candidates, {
        excludeIds: takenDeckIds,
      });
      if (!pick) {
        throw new Error(t("gameProvider.noLegalAiDecks.generic"));
      }
      takenDeckIds.add(pick.id);
      hordePicks.push(pick);
    }
    const aiDifficulties = Array.from({ length: opponentCount }, (_, i) =>
      effectiveAiDifficulty(aiSeats[i]?.difficulty ?? "Medium", cedhMode),
    );
    const snapshot = captureSubmissionArtPreferences();
    const [playerSubmitted, aiDecks] = await Promise.all([
      submitParsedDeck(hordePlayerDeck, snapshot, presentation),
      Promise.all(hordePicks.map(async (pick) => {
        if (!pick) return emptySeat();
        const submitted = await submitParsedDeck(pick.deck, snapshot);
        return candidateSeatDeck(pick, submitted);
      })),
    ]);
    return {
      player: {
        ...playerSubmitted,
        ...hordePlayerDeclarations,
      },
      opponent: emptySeat(),
      ai_decks: aiDecks,
      ai_difficulties: aiDifficulties,
    };
  }

  const {
    aiArchetypeFilter,
    aiCoverageFloor,
    aiBracketFilter,
    humanPoolSelection,
    aiPoolSelection,
  } = usePreferencesStore.getState();
  // The seat snapshot already maps table cEDH into each seat's difficulty, and
  // the engine's cEDH bracket gate fires per seat — so the table is cEDH
  // exactly when any seat plays at cEDH difficulty.
  const tableCedh = seats.some((seat) => seat.difficulty === CEDH_DIFFICULTY);
  const catalog = await buildLegalAiDeckCatalog({
    selectedFormat: formatConfig?.format,
    selectedMatchType,
  });
  if (catalog.candidates.length === 0) {
    throw new Error(
      formatConfig?.format
        ? t("gameProvider.noLegalAiDecks.withFormat", { format: formatConfig.format })
        : t("gameProvider.noLegalAiDecks.generic"),
    );
  }

  // The bracket/cEDH restriction is the same pool the setup page previews
  // (`restrictAiPoolByBracket`): Random seats draw from it, so a 1–3 filter
  // can never field a bracket-4+ deck. Pinned seats bypass the pool —
  // `pickAiSeatDecks` resolves explicit ids against the full catalog.
  const requestedDeckIds = seats.map((seat) => seat.deckId);
  // An empty pool means the table's bracket constraint excluded every legal
  // deck (the catalog itself is non-empty here). In cEDH mode the engine
  // rejects any non-bracket-5 deck at init (`validate_cedh_bracket`, gated
  // on CEDH AI difficulties), so there is no legal fallback: fail fast
  // unless every seat is pinned to an explicit deck. Otherwise (manual
  // filter) any legal deck plays fine — the setup page warns about the
  // empty pool (soft gate, Start stays enabled), so fall back to the full
  // legal catalog.
  // A pinned non-bracket-5 deck (`PinnedDeckNotCedh`) is left to the engine's own
  // cEDH bracket gate at init, which reports the specific bracket error.
  if (
    cedhSeatProblem({
      catalog: catalog.candidates,
      requestedDeckIds,
      bracketFilter: aiBracketFilter,
      cedhMode: tableCedh,
      selectedFormat: formatConfig?.format ?? null,
    }) === "NoCedhDeckForRandom"
  ) {
    throw new Error(
      formatConfig?.format
        ? t("gameProvider.noLegalAiDecks.withFormat", { format: formatConfig.format })
        : t("gameProvider.noLegalAiDecks.generic"),
    );
  }

  const excludeIds = new Set<string>();
  let playerDeck: ParsedDeck;
  let playerDeclarations: SeatDeclarations;
  if (deck) {
    playerDeck = deck;
    playerDeclarations = {
      bracket_tier: bracketToEngineTier(playerBracket),
      combo_declaration: comboDeclaration,
    };
  } else {
    // A deferred human Random pick draws from the shared bracket-then-curation
    // layering, so it lands in the same bracket(s) as the AI seats (falling
    // back the same way when the selection matches nothing).
    const playerPool = resolveRandomDrawPool(withCatalogSavedNames(catalog.candidates), {
      bracketFilter: aiBracketFilter,
      cedhMode: tableCedh,
      selectedFormat: formatConfig?.format,
      poolSelection: humanPoolSelection,
    }).pool;
    const playerPick = pickRandomDeckCandidate(playerPool, {
      selectedFormat: formatConfig?.format,
    });
    if (!playerPick) {
      throw new Error(
        formatConfig?.format
          ? t("gameProvider.noLegalAiDecks.withFormat", { format: formatConfig.format })
          : t("gameProvider.noLegalAiDecks.generic"),
      );
    }
    playerDeck = playerPick.deck;
    playerDeclarations = candidateDeclarations(playerPick);
    excludeIds.add(playerPick.id);
  }

  const picks = pickAiSeatDecks({
    catalog: catalog.candidates,
    requestedDeckIds,
    archetypeFilter: aiArchetypeFilter,
    coverageFloor: aiCoverageFloor,
    bracketFilter: aiBracketFilter,
    cedhMode: tableCedh,
    selectedFormat: formatConfig?.format,
    poolSelection: aiPoolSelection,
    excludeIds,
  });

  const snapshot = captureSubmissionArtPreferences();
  const [playerSubmitted, ...aiSubmitted] = await Promise.all([
    submitParsedDeck(playerDeck, snapshot, presentation),
    ...picks.map((candidate, index) => submitCandidateSeatDeck(candidate, snapshot, requestedDeckIds[index], (hashes) => {
      if (localSleeves) localSleeves[index + 1] = hashes;
    })),
  ]);
  // The opponent is PlayerId 1 and ai_decks starts at PlayerId 2. The
  // cEDH-mapped difficulties follow that same AI seat order.
  const aiDifficulties = seats.map((seat) => seat.difficulty);
  return {
    player: { ...playerSubmitted, ...playerDeclarations },
    opponent: aiSubmitted[0],
    ai_decks: aiSubmitted.slice(1),
    ai_difficulties: aiDifficulties,
  };
}

const GameDispatchContext = createContext<(action: GameAction) => Promise<void>>(
  () => {
    throw new Error("No GameProvider found in component tree");
  },
);

// Deferred store reset: cleanup schedules the store clear on a macrotask so that
// an immediate remount (StrictMode double-mount, or any dep-change re-run) can
// cancel it before it fires. Without this, every cleanup briefly sets
// gameState to null and GameBoard flashes "Waiting for game..." before the
// next initGame/resumeGame repopulates the store.
let pendingStoreReset: ReturnType<typeof setTimeout> | null = null;
let latestProviderSetup = 0;

/**
 * Fire a browser notification that an opponent joined the host's game.
 * Suppressed when the tab is focused (user already sees it) or when
 * permission is not granted. Silent on browsers that reject
 * `new Notification()` outside a ServiceWorker (Safari, some mobile).
 * Shared by the WS and P2P host-side join paths.
 */
function notifyOpponentJoined(t: TFunction<"game">, opponentName?: string): void {
  if (
    typeof Notification === "undefined"
    || Notification.permission !== "granted"
    || typeof document === "undefined"
    || document.visibilityState === "visible"
  ) {
    return;
  }
  try {
    const body = opponentName
      ? t("gameProvider.notification.opponentJoinedNamed", { name: opponentName })
      : t("gameProvider.notification.opponentJoined");
    const n = new Notification(t("gameProvider.notification.title"), { body });
    n.onclick = () => {
      window.focus();
      n.close();
    };
  } catch {
    // Silent fallback.
  }
}

function cancelPendingStoreReset(): void {
  if (pendingStoreReset !== null) {
    clearTimeout(pendingStoreReset);
    pendingStoreReset = null;
  }
}

function scheduleStoreReset(reset: () => void): void {
  cancelPendingStoreReset();
  pendingStoreReset = setTimeout(() => {
    pendingStoreReset = null;
    reset();
  }, 0);
}

export interface GameProviderProps {
  gameId: string;
  mode: "ai" | "online" | "local" | "p2p-host" | "p2p-join" | "draft-match" | "spectate";
  difficulty?: string;
  joinCode?: string;
  formatConfig?: FormatConfig;
  playerCount?: number;
  matchConfig?: MatchConfig;
  /** CR 103.1: 0 = human plays first, 1 = opponent plays first, undefined = random. */
  firstPlayer?: number;
  /**
   * When `mode === "p2p-host"`, whether to register the room with a
   * lobby-only broker so it appears in the public listing. `false` hosts
   * a pure-PeerJS room (room code shared out-of-band). Ignored outside
   * the P2P host flow.
   */
  useBroker?: boolean;
  roomName?: string;
  source?: string;
  draftId?: string;
  /**
   * The lobby authority this join or spectate was launched from, carried by
   * the route (`/game?...&server=`). Absent for flows with no explicit
   * origin, which fall back to the hosting server via `detectServerUrl()`.
   */
  serverUrl?: string;
  /** The saved-deck name the host picked as a `HostPile` format's pile; absent = the default pile. */
  pile?: string;
  /** Only the Start Match push that allocated this ID, never reload or Back. */
  freshAiLaunch?: boolean;
  launchDeck?: LaunchDeckSnapshot;
  /** The AI seats this game was launched with, used when its resume pointer could not be stored. */
  launchAiSeats?: AiSeatMeta[];
  onWsEvent?: (event: WsAdapterEvent) => void;
  onWatchFailed?: () => void;
  onP2PEvent?: (event: P2PAdapterEvent) => void;
  onReady?: () => void;
  onCardDataMissing?: () => void;
  /** Called when the game cannot start. `bracketViolation` is `true` when the
   *  engine rejected init because one or more decks are not bracket 5 at a
   *  cEDH table — lets callers show a typed modal rather than matching by
   *  string substring on the error message. */
  onNoDeck?: (reason?: string, bracketViolation?: boolean) => void;
  onDraftMatchReturn?: (outcome: DraftMatchPodReturn) => void;
  /** Called when a saved game could not be resumed and a fresh game was started instead. */
  onResumeReset?: (reason: string) => void;
  children: ReactNode;
}

export function GameProvider({
  gameId,
  mode,
  difficulty,
  joinCode,
  formatConfig,
  playerCount,
  matchConfig,
  firstPlayer,
  useBroker = false,
  roomName,
  source,
  draftId,
  serverUrl: originUrl,
  pile,
  launchDeck,
  launchAiSeats,
  freshAiLaunch = false,
  onWsEvent,
  onWatchFailed,
  onP2PEvent,
  onReady,
  onCardDataMissing,
  onNoDeck,
  onDraftMatchReturn,
  onResumeReset,
  children,
}: GameProviderProps) {
  const { t } = useTranslation(["game", "common", "draft", "multiplayer"]);

  // Sync persistent gameplay preferences into engine-owned state so the
  // engine remains the single authority for priority recommendations.
  useGameplayPreferencesSync();
  // CR 733.2a: report the local seat's loop-recording key under Tournament loop detection.
  useLoopRecordingKey();

  // Refs for callback props — these are notifications that should never
  // cause the game setup effect to re-run.
  const onWsEventRef = useRef(onWsEvent);
  const onWatchFailedRef = useRef(onWatchFailed);
  const onP2PEventRef = useRef(onP2PEvent);
  const onReadyRef = useRef(onReady);
  const onCardDataMissingRef = useRef(onCardDataMissing);
  const onNoDeckRef = useRef(onNoDeck);
  const onDraftMatchReturnRef = useRef(onDraftMatchReturn);
  const onResumeResetRef = useRef(onResumeReset);
  // `t` is referenced inside the game-setup effect. Keep it in a ref (like the
  // callback props above) so the effect dep array stays free of it — a language
  // switch must not re-run the heavy initGame/resumeGame pipeline.
  const tRef = useRef(t);
  onWsEventRef.current = onWsEvent;
  onWatchFailedRef.current = onWatchFailed;
  onP2PEventRef.current = onP2PEvent;
  onReadyRef.current = onReady;
  onCardDataMissingRef.current = onCardDataMissing;
  onNoDeckRef.current = onNoDeck;
  onDraftMatchReturnRef.current = onDraftMatchReturn;
  onResumeResetRef.current = onResumeReset;
  tRef.current = t;

  useEffect(() => {
    // A Commander pod's launched game is admitted here for its names and
    // avatars, and ONLY for those — its seat stays with `setupDraftMatchAvatars`
    // in the effect below, whose cleanup is what nulls the seat, so writer and
    // cleanup have to share an effect. This is a deliberate re-division of the
    // name/avatar authority `setupDraftMatchAvatars` holds for 1v1 pod matches,
    // not the repair of an oversight: the modes above take their names from a
    // LOBBY or the server (hence `preservePlayerNames`), and a 1v1 pod match has neither a
    // lobby nor more than two seats. An N-seat Commander game has no lobby names
    // either — it has commanders, which is exactly what `setupCommanderAvatars`
    // already derives an N-player identity map from.
    //
    // Same session fence as the seat branch, and for the same reason:
    // `commanderLaunch` outlives its game.
    const commanderLaunch = useMultiplayerDraftStore.getState().commanderLaunch;
    const isCommanderDraftMatch = mode === "draft-match" && commanderLaunch?.gameId === gameId;
    if (
      mode !== "online" && mode !== "p2p-host" && mode !== "p2p-join"
      && !isCommanderDraftMatch
    ) return;
    const state = useGameStore.getState().gameState;
    const count = state?.players.length ?? playerCount ?? 2;
    setupRandomAvatars(count, gameId, true);
    if (isCommanderDraftMatch) {
      // `useMultiplayerStore` is module-level, so a PREVIOUS draft-match's
      // `{0: "You", 1: …}` survives into this game — and on a seat-2 client
      // `getOpponentDisplayName(0)` would then label the HOST's seat "You".
      // Cleared here in the effect body, exactly once: inside
      // `applyCommanderAvatars` it would re-blank the map on every store update
      // until the commanders land, and after that gate it would be dead code.
      // An absent name renders as the viewer-relative fallback instead, and the
      // viewer's own name is computed from their identity, never read from here.
      useMultiplayerStore.setState({ playerNames: new Map() });
    }
    let appliedCommanderAvatars = false;
    const applyCommanderAvatars = (gameState: typeof state) => {
      if (!gameState?.format_config?.uses_commander) return;
      // Same zone-independent derivation as the AI path: `command_zone` is
      // empty as soon as a commander is on the battlefield, and gating on it
      // made a mid-game reload keep the random identities (issue #8053).
      // The lobby modes keep their names; the Commander pod game has none to
      // keep and takes commander-derived ones for every seat. Never `false` for
      // `setupRandomAvatars` above — that one would write a literal "You".
      if (setupCommanderAvatars(gameState, !isCommanderDraftMatch)) {
        appliedCommanderAvatars = true;
      }
    };
    applyCommanderAvatars(state);
    const unsub = useGameStore.subscribe((next) => {
      if (appliedCommanderAvatars) return;
      applyCommanderAvatars(next.gameState);
    });
    return unsub;
  }, [mode, gameId, playerCount]);

  // A late lobby handshake is irrelevant to the lifetime of a local game.
  const hostBroker = mode === "p2p-host" && useBroker;
  const consumedLaunch = useRef<string | null>(null);
  useEffect(() => {
    const providerSetup = ++latestProviderSetup;
    // A prior cleanup may have deferred a store reset. Cancel it — this mount
    // is about to populate the store via initGame/resumeGame, and a fire from
    // the previous cleanup would null out the state we just wrote.
    cancelPendingStoreReset();
    // Issue #2369: convoke ManaPayment + pendingAbilityChoice must not survive
    // across sessions while initGame/resumeGame is still in flight — canceling
    // the deferred reset alone leaves stale overlays clickable until the engine
    // responds.
    clearPromptOverlayState();

    const {
      initGame,
      resumeGame,
      resumeP2PHost,
      resumeNativeSolo,
      reset,
      setEngineMode,
      setGameMode,
    } = useGameStore.getState();
    const nativeEngineKey = nativeEngineKeyForCurrentOrigin();
    const shouldUseNativeAi =
      mode === "ai"
      && source !== "draft"
      && source !== "multiplayer"
      && firstPlayer === undefined
      && canAttemptNativeEngine(usePreferencesStore.getState().nativeEngineEnabled)
      && nativeEngineKey !== null;
    const shouldUseNativeP2P =
      mode === "p2p-host"
      && canAttemptNativeEngine(usePreferencesStore.getState().nativeEngineEnabled)
      && nativeEngineKey !== null;
    setGameMode(mode);
    setEngineMode(mode === "ai" ? (shouldUseNativeAi ? null : "wasm") : null);

    const isOnline = mode === "online" || mode === "spectate";
    const isSpectate = mode === "spectate";
    const isP2P = mode === "p2p-host" || mode === "p2p-join";
    if (!isOnline && !isP2P) {
      if (mode === "ai") {
        if (!shouldUseNativeAi) {
          setupRandomAvatars(playerCount ?? 2, gameId);
        }
      } else if (mode !== "draft-match") {
        useMultiplayerStore.setState({ playerNames: new Map(), playerAvatars: new Map() });
      }
    }
    // Names are not kept per game. A waiting room gets its own only with
    // GameStarted, and must not show the last game's until then.
    if (isOnline) useMultiplayerStore.setState({ playerNames: new Map(), opponentDisplayName: null });
    const hasSession = !isSpectate && loadWsSession() !== null;
    const isReconnect = isOnline && !joinCode && hasSession;

    // AbortController threaded through the P2P setup pipeline (below).
    // Component unmount calls `ac.abort()` in the cleanup; each `await`
    // inside `setupP2P` rechecks via `signal.throwIfAborted()`, so
    // teardown converges on a single `catch` regardless of which step was
    // in flight when the user navigated away.
    //
    // The non-P2P branches (AI, online, local) retain the `cancelled`
    // flag pattern — migrating them to AbortController is out of scope
    // for this change and carries regression risk in flows that work.
    // `cancelled` is declared inside those branches; the P2P branch uses
    // `signal.aborted` exclusively.
    const ac = new AbortController();
    const { signal } = ac;

    let wsUnsubscribe: (() => void) | null = null;
    let p2pUnsubscribe: (() => void) | null = null;
    // Per plan §4 "Peer ownership": the adapter's `dispose()` is the SOLE
    // caller of `hostPeer.destroy()` / guest `peer.destroy()`. GameProvider
    // holds only the adapter reference and calls `dispose()` on unmount;
    // direct `peer.destroy()` calls would double-destroy and also skip the
    // per-session cleanup that `dispose()` performs.
    let p2pAdapter: P2PHostAdapter | P2PGuestAdapter | null = null;
    let nativeAdapter: WebSocketAdapter | null = null;
    let controller: ReturnType<typeof createGameLoopController> | null = null;

    if (mode === "draft-match") {
      const existing = useGameStore.getState();
      const ready = () => {
        setupDraftMatchAvatars(gameId);
        const attached = useGameStore.getState().adapter;
        if (attached instanceof P2PHostAdapter || attached instanceof P2PGuestAdapter) {
          const listener = (event: P2PAdapterEvent) => onP2PEventRef.current?.(event);
          p2pUnsubscribe = attached.onEvent(listener);
          if (attached instanceof P2PHostAdapter) attached.publishPendingDisconnect(listener);
        }
        activateGameSleeve(gameId);
        onReadyRef.current?.();
        audioManager.setContext("battlefield");
      };
      if (existing.gameId !== gameId || !existing.adapter || !existing.gameState) {
        void useMultiplayerDraftStore.getState().recoverDraftMatch(gameId, signal).then((recovered) => {
          if (signal.aborted) return;
          if (recovered.status === "started" && recovered.gameId === gameId) ready();
          else if (recovered.status === "closed" || recovered.status === "hostLeft") onDraftMatchReturnRef.current?.(recovered);
          else onNoDeckRef.current?.();
        }).catch(() => {
          if (!signal.aborted) onNoDeckRef.current?.();
        });
      } else {
        ready();
      }
      return () => {
        p2pUnsubscribe?.();
        ac.abort();
        audioManager.setContext("menu");
        clearPromptOverlayState();
        clearWireAssignedSeat();
      };
    }

    if (isP2P) {
      // A supplied-deck format reads no active deck; the host's guest gate, not
      // the guest, decides whether a guest's submission fits the room. The
      // host's no-deck refusal waits until pending terminal cleanup has run:
      // finishing a retained cleanup needs no deck.
      const suppliedFormat = formatConfig && formatSuppliesDeck(formatConfig.format) ? formatConfig.format : null;
      const parsedDeck = suppliedFormat ? null : launchDeck ? launchDeck.parsedDeck : loadActiveDeck();
      const selection = launchDeck ?? captureSeatSleeve(parsedDeck ? localStorage.getItem(ACTIVE_DECK_KEY) : null);
      const { presentation } = selection;
      activateGameSleeve(gameId);
      // Keep the active deck's bracket bound to the same pre-preparation selection.
      const playerBracket = suppliedFormat ? null : launchDeck ? launchDeck.bracket : loadActiveDeckBracket();
      const playerComboDeclaration = suppliedFormat ? undefined : launchDeck ? launchDeck.combo : loadActiveDeckComboDeclaration();

      let freshGuestSleeve: readonly string[] | undefined;
      const wireP2PEvents = (adapter: P2PHostAdapter | P2PGuestAdapter) => {
        // Host-only: proactively request notification permission while the
        // user is at the "waiting for opponent" screen so the later
        // `guestConnected` event can fire a notification (Bug 2).
        if (
          mode === "p2p-host"
          && typeof Notification !== "undefined"
          && Notification.permission === "default"
        ) {
          void Notification.requestPermission().catch(() => {});
        }
        p2pUnsubscribe = adapter.onEvent((event) => {
          if (event.type === "playerLatencies") {
            useMultiplayerStore.setState({ playerLatencies: event.latencies });
          }
          if (event.type === "playerIdentity") {
            useMultiplayerStore.getState().setActivePlayerId(event.playerId);
            if (!signal.aborted) activateOwnGameSleeve(gameId, event.playerId, freshGuestSleeve);
            freshGuestSleeve = undefined;
            if (event.playerNames) {
              useMultiplayerStore.setState({
                playerNames: playerNamesRecordToMap(event.playerNames),
              });
            }
          }
          if (event.type === "stateChanged") {
            processRemoteUpdate(event.snapshot, event.events, event.logEntries).catch((err) => {
              debugLog(`p2p remote update failed: ${err instanceof Error ? err.message : String(err)}`);
              resyncFromAdapterSafely("delivery rejected");
            });
          }
          if (event.type === "stateDelivery") {
            useMultiplayerStore.getState().setStateWithheld(event.withheld);
          }
          if (event.type === "guestConnected") {
            notifyOpponentJoined(tRef.current);
          }
          // An engine fault ends a peer-to-peer game without a loss event.
          if (event.type === "error") cutAnnouncements();
          if (event.type === "terminalResult"
            && !(adapter instanceof P2PHostAdapter && adapter.usesNativeEngine())) {
            void clearGame(gameId);
          }
          onP2PEventRef.current?.(event);
        });
      };

      const setupP2P = async () => {
        const effectivePlayerCount = playerCount ?? 2;
        let nativeTerminalContinuation: P2PTerminalResult | undefined;

        // Resources that may need undoing on abort/error. `broker` is
        // closed unconditionally when set; `serverGameCode` gates the
        // compensating `unregister` call — we only un-do a registration
        // that actually landed.
        let broker: BrokerClient | null = null;
        let serverGameCode: string | null = null;
        let hostPeerHandle: { destroy: () => void } | null = null;

        try {
          if (mode === "p2p-host") {
            let cleanup;
            try {
              cleanup = await loadFullTerminalCleanupStrict(gameId);
            } catch (error) {
              onP2PEventRef.current?.({
                type: "terminalUnavailable",
                message: error instanceof Error ? error.message : "Terminal cleanup could not be read",
              });
              return;
            }
            if (cleanup) {
              // This row contains ACK credentials only, never a playable
              // snapshot. Show its saved result before retrying idempotent ACKs.
              onP2PEventRef.current?.({ type: "terminalResult", result: cleanup.p2pResult });
              try {
                // The owner is written before the resume records are deleted,
                // so a restart can land between the two. Finish that deletion
                // before any ACK; if it fails, the owner stays for the next try.
                await clearGameStrict(gameId);
                if (!nativeEngineKey) {
                  throw new Error("The local native engine is unavailable for terminal cleanup.");
                }
                await ensureNativeEngine(nativeEngineKey);
                signal.throwIfAborted();
                for (const delivery of cleanup.deliveries) {
                  const current = await readFullTerminalResult(
                    "native-engine://phase-server",
                    delivery.credential,
                    () => new NativeEngineSocket(),
                  );
                  if (
                    !current
                    || current.key.game_code !== cleanup.fullKey.game_code
                    || current.key.generation !== cleanup.fullKey.generation
                    || current.terminalRevision !== cleanup.terminalRevision
                    || current.deliveryId !== delivery.deliveryId
                    || current.credential !== delivery.credential
                  ) {
                    throw new Error("Full terminal cleanup authority no longer matches");
                  }
                  if (!(await acknowledgeFullTerminalDelivery(
                    "native-engine://phase-server",
                    delivery.deliveryId,
                    delivery.credential,
                    () => new NativeEngineSocket(),
                  ))) {
                    throw new Error("Full terminal cleanup acknowledgement was rejected");
                  }
                }
                await clearFullTerminalCleanupStrict(gameId);
              } catch (error) {
                onP2PEventRef.current?.({
                  type: "terminalUnavailable",
                  message: error instanceof Error ? error.message : "Terminal cleanup remains pending",
                });
              }
              return;
            }
          }
          signal.throwIfAborted();

          if (mode === "p2p-host") {
            // Browser P2P hosts always own seat zero. Do this before claiming
            // a pre-game adapter: its one-shot identity event may already have
            // fired while the lobby was starting the game.
            useMultiplayerStore.getState().setActivePlayerId(0);
            const adapter = useMultiplayerStore.getState().takeActiveP2PHost(gameId);
            if (adapter) {
              p2pAdapter = adapter;
              // A replay loaded since the names were announced has cleared them.
              useMultiplayerStore.setState({
                playerNames: new Map(
                  adapter.getPlayerSlots().filter((slot) => slot.name).map((slot) => [slot.playerId, slot.name]),
                ),
              });
              wireP2PEvents(adapter);
              await resumeP2PHost(gameId, adapter);
              signal.throwIfAborted();
            } else {
            // WASM hosts persist the engine state plus P2P metadata. Native
            // hosts persist only P2P metadata and local phase-server tokens:
            // the server owns the authoritative game state.
            const savedSession = await loadP2PHostSessionStrict(gameId);
            signal.throwIfAborted();
            if (savedSession?.draftRoom) {
              onNoDeckRef.current?.();
              return;
            }

            const isNativeResume = savedSession?.nativeSession !== undefined;
            if (savedSession) {
              const terminal = await loadP2PTerminalResult(savedSession.sessionKey);
              signal.throwIfAborted();
              if (terminal) {
                if (!isNativeResume) {
                  void clearGame(gameId);
                  onP2PEventRef.current?.({ type: "terminalResult", result: terminal });
                  return;
                }
                nativeTerminalContinuation = terminal;
              }
            }

            const savedState = isNativeResume ? null : await loadGameStrict(gameId);
            signal.throwIfAborted();
            const isWasmResume =
              !isNativeResume
              && savedState !== null
              && savedSession !== null
              && savedSession.gameStarted;
            const isResume = isNativeResume || isWasmResume;
            if (!isNativeResume && (savedState !== null) !== (savedSession !== null)) {
              // These reads can straddle another tab publishing a valid pair.
              // Neither deletion nor fresh initialization is safe on a mismatch.
              throw new Error(tRef.current("gameProvider.toasts.hostCheckpointMismatch"));
            }
            if (!isResume) activateOwnGameSleeve(gameId, 0, selection.localSleeve);

            // Native P2P state belongs to the local phase-server, never the
            // browser's WASM snapshot. For a fresh room, start that binary
            // before publishing a PeerJS lobby entry; if it cannot start, the
            // established WASM host remains the fallback for this attempt.
            let nativeP2P: { expectedServerVersion?: string } | undefined;
            if (((shouldUseNativeP2P && !isWasmResume) || isNativeResume) && nativeEngineKey) {
              try {
                await ensureNativeEngine(nativeEngineKey);
                signal.throwIfAborted();
                nativeP2P = {
                  expectedServerVersion:
                    "release" in nativeEngineKey ? nativeEngineKey.release.version : undefined,
                };
              } catch (err) {
                if (isNativeResume) {
                  if (nativeTerminalContinuation) {
                    onP2PEventRef.current?.({
                      type: "terminalResult",
                      result: nativeTerminalContinuation,
                    });
                    return;
                  }
                  throw new Error(
                    `The local native engine is required to resume this hosted game: ${err instanceof Error ? err.message : String(err)}`,
                  );
                }
                console.warn("[P2P] native engine unavailable; using WASM host", err);
              }
            }
            if (isNativeResume && !nativeP2P) {
              if (nativeTerminalContinuation) {
                onP2PEventRef.current?.({
                  type: "terminalResult",
                  result: nativeTerminalContinuation,
                });
                return;
              }
              throw new Error("The local native engine is unavailable for this hosted game.");
            }
            if (!isResume && !parsedDeck && !suppliedFormat) {
              onNoDeckRef.current?.();
              return;
            }
            let deckList: unknown = savedSession?.hostDeckData;
            if (!isResume) {
              const prepared = suppliedFormat
                ? await pileSeatDeck(suppliedFormat, pileSourceFromParam(pile), undefined, launchDeck?.parsedDeck)
                : await submitParsedDeck(parsedDeck!, undefined, presentation);
              signal.throwIfAborted();
              if (!prepared) {
                onNoDeckRef.current?.(tRef.current("multiplayer:page.couldNotLoadDeck"));
                return;
              }
              deckList = buildPlayerOnlyDeckList({
                ...prepared,
                ...presentation,
                bracket_tier: bracketToEngineTier(playerBracket),
                combo_declaration: playerComboDeclaration,
              });
            }

            // Only open a fresh broker client when starting a fresh
            // game. Resume deliberately skips broker re-registration:
            // resume requires `savedSession.gameStarted`, and once the
            // game has started `handleNewGuest` rejects every new joiner
            // ("Game already in progress"). A re-registered lobby entry
            // would advertise a room that rejects its own click-throughs,
            // which is worse than letting the original entry expire via
            // the broker's 5-min TTL. Returning guests dial the host
            // directly via their cached peer-id + token; they never go
            // through the lobby list for reconnect.
            const host = await hostRoom(signal, {
              preferredRoomCode: isResume ? savedSession.roomCode : undefined,
            });
            // Before the adapter takes ownership of the Peer, `host.destroy`
            // is the only way to tear it down; once the adapter owns it,
            // `adapter.dispose()` is the sole teardown path.
            hostPeerHandle = host;
            signal.throwIfAborted();

            if (hostBroker && !isResume) {
              const store = useMultiplayerStore.getState();
              const result = await store.openBroker({
                hostPeerId: host.peer.id,
                displayName: store.displayName || "Host",
                public: true,
                password: null,
                timerSeconds: null,
                playerCount: effectivePlayerCount,
                matchConfig: matchConfig ?? { match_type: "Bo1" },
                formatConfig: formatConfig ?? null,
                roomName: roomName ?? null,
                draftMetadata: null,
              }, signal);
              // Owned before the abort check, so the catch releases a broker that resolved late.
              if (result) {
                broker = result.broker;
                serverGameCode = result.gameCode;
              }
              signal.throwIfAborted();
            }

            // Only show the lobby tile for fresh hosts waiting for guests.
            // Resume flows skip this — the game is already started and the
            // tile re-appearing on a live game page is confusing.
            if (!isResume) {
              onP2PEventRef.current?.({
                type: "roomCreated",
                roomCode: host.roomCode,
              });
              onP2PEventRef.current?.({ type: "waitingForGuest" });
            }

            // The adapter owns the host Peer reference and subscribes to
            // guest connections via `hostRoom()`'s documented
            // `onGuestConnected`. `hostRoom()` buffers connections that
            // arrive before subscribe, so guests who dial during the
            // gap between `hostRoom()` returning and `initialize()`
            // subscribing are not dropped.
            const adapter = new P2PHostAdapter(
              deckList,
              host.peer,
              host.onGuestConnected,
              effectivePlayerCount,
              formatConfig,
              matchConfig,
              undefined,
              broker ?? undefined,
              false,
              serverGameCode ?? undefined,
              {
                gameId,
                roomCode: host.roomCode,
                hostDisplayName: useMultiplayerStore.getState().displayName || undefined,
                resumeData: isResume && savedSession
                  ? isNativeResume
                    ? {
                      session: savedSession,
                      ...(nativeTerminalContinuation ? { terminalResult: nativeTerminalContinuation } : {}),
                    }
                    : savedState
                      ? { state: savedState, session: savedSession }
                      : undefined
                  : undefined,
              },
              nativeP2P,
            );
            p2pAdapter = adapter;
            // Ownership of the Peer transfers to the adapter here; don't
            // double-destroy in the compensating cleanup below.
            hostPeerHandle = null;

            wireP2PEvents(adapter);

            if (isResume) {
              // The adapter restores either the WASM snapshot or reconnects
              // its local phase-server viewers, then resumeP2PHost seeds the
              // store from that authority. No second initializeGame call.
              await resumeP2PHost(gameId, adapter);
            } else {
              await initGame(gameId, adapter, undefined, formatConfig, effectivePlayerCount, matchConfig);
              // Mark as the active resumeable game only after setup
              // succeeds — storing the meta earlier would surface a
              // stale Resume button if construction fails mid-flight.
              saveActiveGame({ id: gameId, mode: "p2p-host", difficulty: "" });
            }
            signal.throwIfAborted();
            }
          } else {
            // p2p-join
            const code = joinCode!;
            // Two deliberately-decoupled identifiers:
            //  - sessionKey: the IndexedDB key for the persisted reconnect
            //    token, held on the legacy `phase-` prefix so tokens saved
            //    before the bump still resolve. IndexedDB (not sessionStorage)
            //    means a guest whose tab crashed can reopen and rejoin with
            //    their original seat.
            const sessionKey = `phase-${code}`;
            const existing = await loadP2PSession(sessionKey);
            signal.throwIfAborted();
            if (!existing) freshGuestSleeve = selection.localSleeve;
            if (existing) {
              const terminal = await loadP2PTerminalResult(existing.authority.sessionKey);
              signal.throwIfAborted();
              if (terminal) {
                void clearGame(gameId);
                onP2PEventRef.current?.({ type: "terminalResult", result: terminal });
                return;
              }
            }
            // Dial target: `conn.peer` is the actual current host peer id;
            // reconnect reuses it rather than reconstructing a prefix.
            // No timeout override: `joinRoom`'s 30s default is sized for a
            // relayed ICE negotiation. A 10s budget aborted TURN-relayed joins
            // mid-negotiation, and it bought nothing for a mistyped code —
            // that path rejects immediately on `peer-unavailable`, never on the
            // timeout.
            const { conn, peer } = await joinRoom(code, signal);
            hostPeerHandle = peer;
            signal.throwIfAborted();
            const player = existing || suppliedFormat
              ? { ...emptySeat(), ...presentation }
              : {
                  ...await submitParsedDeck(parsedDeck ?? EMPTY_PARSED_DECK, undefined, presentation),
                  bracket_tier: bracketToEngineTier(playerBracket),
                  combo_declaration: playerComboDeclaration,
                };
            signal.throwIfAborted();
            const deckList = buildPlayerOnlyDeckList(player);
            const adapter = new P2PGuestAdapter(
              deckList,
              peer,
              conn.peer,
              conn,
              existing?.playerToken,
              useMultiplayerStore.getState().displayName || undefined,
              undefined,
              sessionKey,
              existing?.authority,
            );
            p2pAdapter = adapter;
            hostPeerHandle = null;

            wireP2PEvents(adapter);

            await initGame(gameId, adapter, undefined, undefined, undefined, matchConfig);
            signal.throwIfAborted();
            saveActiveGame({ id: gameId, mode: "p2p-join", difficulty: "", p2pRoomCode: code });
          }

          controller = createGameLoopController({ mode: "online" });
          controller.start();
          onReadyRef.current?.();
          audioManager.setContext("battlefield");
        } catch (err) {
          // Compensating teardown — fires for both aborts (unmount) and
          // real errors. Each branch is idempotent so the shape matches
          // whichever step of the pipeline failed.
          if (serverGameCode && broker) {
            // Registration landed but a later step failed; unwind the
            // server-side lobby entry. Best-effort; the server's 5-minute
            // expiry is the backstop if this itself fails.
            await broker.unregister(serverGameCode).catch(() => {
              /* best-effort */
            });
          }
          if (broker) useMultiplayerStore.getState().closeBroker(broker);
          hostPeerHandle?.destroy();
          if (signal.aborted) return;
          if (nativeTerminalContinuation) {
            onP2PEventRef.current?.({
              type: "terminalResult",
              result: nativeTerminalContinuation,
            });
            return;
          }
          const message = err instanceof Error ? err.message : String(err);
          const peerErrorType = (err as { peerErrorType?: string }).peerErrorType;
          if (peerErrorType === "unavailable-id") {
            onP2PEventRef.current?.({
              type: "hostingFailed",
              reason: "room_still_claimed",
              message,
            });
          } else if (message.includes("Deck rejected:") || message.includes("Deck not legal")) {
            const sepIdx = message.indexOf("||format:");
            onP2PEventRef.current?.({
              type: "deckRejected",
              reason: sepIdx >= 0 ? message.slice(0, sepIdx) : message,
              format: sepIdx >= 0 ? message.slice(sepIdx + 9) : undefined,
            });
          } else {
            onP2PEventRef.current?.({ type: "error", message });
          }
        }
      };

      void setupP2P();

      return () => {
        ac.abort();
        if (controller) controller.dispose();
        if (p2pUnsubscribe) p2pUnsubscribe();
        useMultiplayerStore.setState({ playerLatencies: {} });
        useMultiplayerStore.getState().setStateWithheld(null);
        // `adapter.dispose()` is the SOLE tear-down path for the host/guest
        // Peer (see plan §4 "Peer ownership"). It also closes per-guest
        // sessions, clears timers, and disposes the WASM engine.
        if (p2pAdapter) p2pAdapter.dispose();
        audioManager.setContext("menu");
        clearPromptOverlayState();
        clearWireAssignedSeat();
        reset();
      };
    }

    let cancelled = false;

    if (isOnline || isReconnect) {

      const mpStore = useMultiplayerStore.getState();
      mpStore.setConnectionStatus("connecting");
      if (isSpectate) {
        mpStore.setIsSpectator(true);
      }

      const wsMode = isSpectate ? "spectate" : joinCode ? "join" : "host";
      // Reconnect/spectator authority carries no fresh deck; select only at a new join.
      const suppliedJoin = formatConfig !== undefined && formatSuppliesDeck(formatConfig.format);
      const parsedDeck = wsMode === "join" && !suppliedJoin
        ? (launchDeck ? launchDeck.parsedDeck : loadActiveDeck())
        : null;
      const playerBracket = parsedDeck ? (launchDeck ? launchDeck.bracket : loadActiveDeckBracket()) : null;
      const combo = parsedDeck ? (launchDeck ? launchDeck.combo : loadActiveDeckComboDeclaration()) : undefined;
      const selection = launchDeck ?? captureSeatSleeve(parsedDeck ? localStorage.getItem(ACTIVE_DECK_KEY) : null);
      const { presentation } = selection;
      activateGameSleeve(gameId);
      let freshJoinSleeve = wsMode === "join" && !isReconnect ? selection.localSleeve : undefined;
      const bindFreshJoinSleeve = (seat: PlayerId | undefined) => {
        if (cancelled || seat === undefined || seat === SPECTATOR_PLAYER_ID || !freshJoinSleeve) return;
        activateOwnGameSleeve(gameId, seat, freshJoinSleeve);
        freshJoinSleeve = undefined;
      };

      // Track adapter for cleanup (needed for StrictMode double-mount)
      let wsAdapter: WebSocketAdapter | null = null;
      let watchBootstrapped = false;
      let watchRefusal: string | undefined;
      const failWatch = () => {
        wsAdapter?.dispose();
        wsAdapter = null;
        mpStore.setConnectionStatus("disconnected");
        mpStore.showToast(watchRefusal ?? tRef.current("gameProvider.toasts.connectionFailed"));
        onWatchFailedRef.current?.();
      };

      // Password bridging: prefer sessionStorage over URL params so the
      // password never appears in the URL bar, browser history, or
      // outbound Referer headers. Fall back to URL params for first-load
      // compatibility, and immediately strip the password from the URL
      // via history.replaceState if we find it there.
      const urlParams = new URLSearchParams(window.location.search);
      const sessionKey = `phase-join-password:${joinCode ?? ""}`;
      let password: string | undefined =
        (joinCode && window.sessionStorage.getItem(sessionKey)) || undefined;
      if (joinCode) {
        window.sessionStorage.removeItem(`phase-join-reservation:${joinCode}`);
      }
      if (!password && urlParams.has("password")) {
        password = urlParams.get("password") ?? undefined;
        if (password && joinCode) {
          window.sessionStorage.setItem(sessionKey, password);
        }
        urlParams.delete("password");
        const stripped = urlParams.toString();
        const newPath =
          window.location.pathname
          + (stripped ? `?${stripped}` : "")
          + window.location.hash;
        window.history.replaceState(window.history.state, "", newPath);
      }

      // Use smart server detection for initial connection
      const setupWs = async () => {
        if (cancelled) return;
        const reconnectSession = isReconnect ? loadWsSession() : null;
        if (!joinCode && !reconnectSession) {
          // Online play is entered by a join code or a saved session, watching only by the code; without them
          // there is no game to attach to.
          if (isSpectate) {
            failWatch();
            return;
          }
          useMultiplayerStore.getState().setConnectionStatus("disconnected");
          useMultiplayerStore.getState().showToast(tRef.current("gameProvider.toasts.connectionFailed"));
          onWsEventRef.current?.({ type: "reconnectFailed" });
          return;
        }
        if (reconnectSession) {
          // A legacy save predates the recorded player id. It is not seat 0: the
          // only authority for this client's seat is the wire, so leave the seat
          // unknown until `playerIdentity` delivers it (a terminal-only recovery
          // never does).
          useMultiplayerStore.getState().setActivePlayerId(reconnectSession.playerId ?? null);
          const outcome = await recoverFullTerminal(
            {
              serverUrl: reconnectSession.serverUrl,
              fullKey: reconnectSession.fullKey,
              playerToken: reconnectSession.playerToken,
              terminalOnly: reconnectSession.terminalOnly === true,
            },
            {
              isCancelled: () => cancelled,
              emit: (event) => onWsEventRef.current?.(event),
              onFailure: () => useMultiplayerStore.getState().setConnectionStatus("disconnected"),
              unreadableMessage: tRef.current("gameProvider.toasts.retainedTerminalUnreadable"),
              retainTerminalRoute: () =>
                saveWsSession({ ...reconnectSession, terminalOnly: true }, reconnectSession),
              releaseTerminalRoute: () => clearOnlineSession(gameId, reconnectSession),
            },
          );
          if (outcome === "settled") return;
        }
        // Origin precedence: an explicit build override wins; then the
        // server a resumable session was recorded on (that server holds the
        // session); then the origin the route carried; and only with none of
        // those, this client's hosting server.
        const serverUrl =
          import.meta.env.VITE_WS_URL
          ?? reconnectSession?.serverUrl
          ?? originUrl
          ?? await detectServerUrl();
        if (cancelled) return;
        const deck = parsedDeck
          ? {
              ...await submitParsedDeck(parsedDeck, undefined, presentation),
              bracket_tier: bracketToEngineTier(playerBracket),
              combo_declaration: combo,
            }
          : { ...emptySeatDeck(), ...presentation };
        if (cancelled) return;

        wsAdapter = new WebSocketAdapter(
          serverUrl,
          wsMode,
          deck,
          // A watcher names the game too: the adapter sends it in `SpectatorJoin`.
          wsMode === "host" ? undefined : joinCode,
          wsMode === "join" ? password : undefined,
          undefined,
          useMultiplayerStore.getState().displayName || "Player",
        );

        // The identity this online game's pointer holds. The adapter decides
        // when the session becomes terminal-only and when it ends; this listener
        // is owned by the adapter's persistent session lifecycle and survives
        // unmount while terminal cleanup is pending.
        let adapterSession: ReturnType<typeof loadWsSession> = reconnectSession ?? null;
        wsAdapter.onEvent((event) => {
          if (event.type === "sessionChanged") {
            if (event.session) {
              bindFreshJoinSleeve(event.session.playerId);
              const previousSession = adapterSession;
              adapterSession = event.session;
              saveWsSession(event.session, event.session.terminalOnly
                ? previousSession ?? event.session : undefined);
            } else if (adapterSession) {
              clearOnlineSession(gameId, adapterSession);
              adapterSession = null;
            }
          }
        });

        // A reload rejoins through `tryReconnect`, which loads this game with no
        // store action: its first board is the load.
        let rejoinedOn = isReconnect ? priorityModeAtLoadStart() : undefined;
        wsUnsubscribe = wsAdapter.onEvent((event) => {
          // The initialization rejection owns the watch failure and redirect.
          // Capture the server's reason before that promise settles.
          if (isSpectate && !watchBootstrapped) {
            if (event.type === "error" || event.type === "operationFailed") {
              watchRefusal ??= event.message;
              return;
            }
            if (event.type === "passwordRequired") {
              watchRefusal ??= tRef.current("multiplayer:lobbyView.passwordRequired");
              return;
            }
            if (event.type === "reconnectFailed") return;
          }
          if (event.type === "playerIdentity") {
            useMultiplayerStore.getState().setActivePlayerId(event.playerId);
            bindFreshJoinSleeve(event.playerId);
            if (isSpectate || event.playerId === SPECTATOR_PLAYER_ID) {
              useMultiplayerStore.getState().setIsSpectator(true);
            }
            useMultiplayerStore.getState().setOpponentDisplayName(event.opponentName);
            if (event.playerNames) {
              useMultiplayerStore.setState({
                playerNames: playerNamesRecordToMap(event.playerNames),
              });
            }
          }
          if (event.type === "actionPendingChanged") {
            useMultiplayerStore.getState().setActionPending(event.pending);
          }
          if (event.type === "stateDelivery") {
            useMultiplayerStore.getState().setStateWithheld(event.withheld);
          }
          if (event.type === "latencyChanged") {
            useMultiplayerStore.getState().setLatency(event.latencyMs);
          }
          if (event.type === "stateChanged") {
            // Ensure adapter is set before animating so state updates land correctly
            const needAdapter = !useGameStore.getState().adapter && wsAdapter;
            if (needAdapter) {
              useGameStore.setState({ adapter: wsAdapter });
            }
            if (rejoinedOn !== undefined) {
              adoptLoadedReturnMode(event.snapshot.state, getPlayerId(), rejoinedOn);
              rejoinedOn = undefined;
            }
            processRemoteUpdate(event.snapshot, event.events, event.logEntries, event.rewindTargets).catch((err) => {
              debugLog(`remote update failed: ${err instanceof Error ? err.message : String(err)}`);
              resyncFromAdapterSafely("delivery rejected");
            });
            useMultiplayerStore.getState().setConnectionStatus("connected");
            const wsState = event.snapshot.state;
            // A watcher's active game is one of their own, not the one that ended here.
            if (
              !isSpectate && (
                wsState.match_phase === "Completed"
                || (!wsState.match_phase && wsState.waiting_for.type === "GameOver")
              )
            ) {
              clearActiveGame();
            }
          }
          if (event.type === "gameCreated") {
            // Host-side: proactively request browser notification permission
            // while the user is staring at the "waiting for opponent" screen
            // so we can fire a notification the moment a guest joins (Bug 2).
            // No-op if already granted/denied or if unsupported (mobile,
            // http: origins). Ignoring the permission result is intentional —
            // we fall back silently on `opponentJoined`.
            if (typeof Notification !== "undefined" && Notification.permission === "default") {
              void Notification.requestPermission().catch(() => {});
            }
          }
          if (event.type === "opponentJoined") {
            notifyOpponentJoined(tRef.current, event.opponentName);
          }
          if (event.type === "passwordRequired") {
            // Server rejected the join because the room is password-protected
            // and we sent no / wrong password. Stash the new password in
            // sessionStorage (same key `setupWs` reads from) and reload —
            // the reload re-mounts GameProvider which re-reads the stash.
            // We deliberately avoid putting the password in the URL: that
            // would land it in browser history and in outbound Referer
            // headers to any image CDN / Scryfall / analytics request.
            const entered = window.prompt(tRef.current("gameProvider.passwordPrompt"));
            if (entered && joinCode) {
              window.sessionStorage.setItem(
                `phase-join-password:${joinCode}`,
                entered,
              );
              window.location.reload();
            } else {
              if (joinCode) {
                window.sessionStorage.removeItem(
                  `phase-join-password:${joinCode}`,
                );
              }
              useMultiplayerStore.getState().setConnectionStatus("disconnected");
              window.location.href = "/multiplayer";
            }
          }
          if (event.type === "error" || event.type === "reconnectFailed") {
            useMultiplayerStore.getState().setConnectionStatus("disconnected");
            useMultiplayerStore.getState().showToast(tRef.current("gameProvider.toasts.connectionFailed"));
          }
          if (event.type === "operationFailed" && !onWsEventRef.current) {
            useMultiplayerStore.getState().showToast(event.message);
          }
          if (event.type === "reconnecting") {
            useMultiplayerStore.getState().setConnectionStatus("connecting");
          }
          if (event.type === "reconnected") {
            useMultiplayerStore.getState().setConnectionStatus("connected");
            onReadyRef.current?.();
            // A hosting reconnect resumes into the lobby, which is not battlefield audio.
            if (event.inGame) audioManager.setContext("battlefield");
          }
          if (event.type === "playerEliminated" && event.becameSpectator) {
            useMultiplayerStore.getState().setIsSpectator(true);
            useMultiplayerStore.getState().showToast(tRef.current("gameProvider.toasts.eliminatedSpectating"));
          }
          onWsEventRef.current?.(event);
        });

        // Start auto-pass controller for multiplayer (safe before game state
        // exists — onWaitingForChanged returns early when waitingFor is null)
        if (!isSpectate) {
          controller = createGameLoopController({ mode: "online" });
          controller.start();
        }

        if (isReconnect) {
          const session = loadWsSession();
          if (session) {
            wsAdapter.tryReconnect(session);
          }
        } else {
          initGame(gameId, wsAdapter, undefined, undefined, undefined, matchConfig).then(() => {
            if (cancelled) return;
            watchBootstrapped = true;
            useMultiplayerStore.getState().setConnectionStatus("connected");
            onReadyRef.current?.();
            audioManager.setContext("battlefield");
          }).catch((err) => {
            if (cancelled) return;
            if (isSpectate) {
              failWatch();
              return;
            }
            useMultiplayerStore.getState().setConnectionStatus("disconnected");
            if (isDeckRejectedError(err)) {
              onWsEventRef.current?.({ type: "deckRejected", reason: err.message });
            } else {
              useMultiplayerStore.getState().showToast(tRef.current("gameProvider.toasts.connectionFailed"));
            }
          });
        }
      };

      if (isSpectate) {
        void setupWs().catch(() => {
          if (!cancelled) failWatch();
        });
      } else {
        void setupWs();
      }

      return () => {
        cancelled = true;
        if (controller) controller.dispose();
        if (wsUnsubscribe) wsUnsubscribe();
        if (wsAdapter) wsAdapter.dispose();
        useMultiplayerStore.getState().setConnectionStatus("disconnected");
        useMultiplayerStore.getState().setActionPending(false);
        useMultiplayerStore.getState().setStateWithheld(null);
        useMultiplayerStore.getState().setLatency(null);
        useMultiplayerStore.getState().setIsSpectator(false);
        useMultiplayerStore.getState().setSpectators([]);
        audioManager.setContext("menu");
        clearPromptOverlayState();
        clearWireAssignedSeat();
        reset();
      };
    }

    const activeDeckName = launchDeck ? launchDeck.name : localStorage.getItem(ACTIVE_DECK_KEY);
    const randomPlayerDeck = isRandomDeckSelection(activeDeckName);
    const suppliesDeck = formatConfig ? formatSuppliesDeck(formatConfig.format) : false;
    const suppliedPile = pileSourceFromParam(pile);
    const localSelection = launchDeck ?? (suppliesDeck
      ? captureLaunchDeck(suppliedPile.type === "SavedDeck" ? suppliedPile.name : null, null)
      : {
          name: activeDeckName,
          parsedDeck: randomPlayerDeck ? null : loadActiveDeck(),
          bracket: loadActiveDeckBracket(),
          combo: loadActiveDeckComboDeclaration(),
          ...captureSeatSleeve(randomPlayerDeck ? null : activeDeckName),
        });
    activateGameSleeve(gameId);
    const buildLocalDeckList = async () => {
      const localSleeves: GameSleeveBindings = { 0: localSelection.localSleeve };
      const list = await buildLocalAiDeckList(
        tRef.current,
        randomPlayerDeck ? null : (localSelection.parsedDeck ?? EMPTY_PARSED_DECK),
        playerCount ?? 2,
        formatConfig,
        matchConfig?.match_type,
        localSelection.bracket,
        localSelection.combo,
        suppliedPile,
        resolveLocalAiSeatPlan(gameId, playerCount ?? 2, launchAiSeats),
        localSelection,
        localSleeves,
      );
      if (!cancelled) activateGameSleeve(gameId, localSleeves);
      return list;
    };

    // AI or local mode — async setup (loadGame is async due to IndexedDB)
    //
    // Uses the shared singleton adapter so the WASM worker (and its V8 TurboFan-
    // optimized code, card database, and AI worker pool) persist across game sessions.
    // On cleanup, we clear the WASM game state but keep the worker alive.
    const localSetup: LocalGameSetup = {};
    const fresh = freshAiLaunch && mode === "ai" && source !== "draft" && consumedLaunch.current !== gameId;
    const start = async (setup: () => Promise<void>) => {
      if (fresh) {
        // Let StrictMode retire its throwaway effect before claiming the ID.
        // Native fallback belongs to this same attempt, not a second launch.
        await Promise.resolve();
        if (cancelled) return;
        consumedLaunch.current = gameId;
      }
      await setup();
    };
    const setupLocal = async (preparedDeckList?: DeckListPayload, verifiedSave?: PersistedGameState) => {
      if (cancelled) return;
      const adapter = getSharedAdapter();
      const soloDraft = source === "draft" && !!draftId;
      const draftDeckKey = `phase:draft-deck:${gameId}`;
      const reportLocalSetupError = (error: unknown) => {
        if (cancelled) return;
        if (error instanceof GameDiscarded) return onNoDeckRef.current?.();
        onNoDeckRef.current?.(error instanceof CheckpointHistoryUnavailable
          ? tRef.current("gameProvider.toasts.turnHistoryUnavailable")
          : error instanceof Error ? error.message : String(error));
      };
      const unavailableDraftStage = () => new Error(tRef.current("draft:run.resumeUnavailable"));
      const loadExactDraftRun = async (): Promise<DraftRunState> => {
        const meta = await inspectActiveQuickDraftLifecycle("inspect");
        if (!meta || meta.id !== draftId) throw unavailableDraftStage();
        const run = await loadDraftRun(draftId!);
        if (!run) throw unavailableDraftStage();
        if (!isCoherentUnresolvedDraftStage(run, draftId!, gameId)
          || (meta.setCode === "custom-cube" && !Array.isArray(run.booster_pack_pool))) {
          throw unavailableDraftStage();
        }
        return run;
      };
      // CR 100.2b + CR 702.139b: the draft match runs under the session's own
      // minimum deck size, recorded on the run at launch.
      const draftMatchFormatConfig = (run: DraftRunState | null) =>
        formatConfig && run
          ? draftSessionFormatConfig(formatConfig, run.min_deck_size)
          : formatConfig;
      const startDraftDeck = async (raw: string) => {
        const { presentation, localSleeve } = captureSeatSleeve();
        activateOwnGameSleeve(gameId, 0, localSleeve);
        try {
          const deckList = JSON.parse(raw) as DeckListPayload;
          let run: DraftRunState | null = null;
          if (soloDraft) {
            run = await loadExactDraftRun();
            if (cancelled) return;
            if (!matchesPublishedDraftPayload(deckList, run)) throw unavailableDraftStage();
          }
          const submission = await submitLocalHandoff(deckList, presentation, run);
          if (cancelled) return;
          const outcome = await initGame(
            gameId,
            adapter,
            submission,
            draftMatchFormatConfig(run),
            playerCount,
            matchConfig,
            firstPlayer,
            soloDraft ? "strict" : "best-effort",
            localSetup,
          );
          if (cancelled || outcome !== "installed") return;
          controller = createGameLoopController({
            mode: mode === "local" ? "local" : "ai", difficulty,
            aiSeats: resolveAiSeatBindings(gameId, playerCount, difficulty, launchAiSeats), playerCount,
          });
          controller.start();
          if (cancelled) return;
          audioManager.setContext("battlefield");
        } catch (error) {
          console.error("Draft deck validation failed:", error);
          reportLocalSetupError(error);
          return;
        }
        try {
          if (sessionStorage.getItem(draftDeckKey) === raw) sessionStorage.removeItem(draftDeckKey);
        } catch (error) {
          // A playable game has started. Keep the handoff for a later cleanup
          // attempt when storage is unavailable instead of reporting a failed start.
          console.warn("Could not consume draft deck handoff:", error);
        }
      };
      const startExactDraftStage = async () => {
        const { presentation, localSleeve } = captureSeatSleeve();
        activateOwnGameSleeve(gameId, 0, localSleeve);
        try {
          const run = await loadExactDraftRun();
          if (cancelled) return;
          const submission = await submitLocalHandoff(matchPayload(run), presentation, run);
          if (cancelled) return;
          const outcome = await initGame(
            gameId, adapter, submission, draftMatchFormatConfig(run), playerCount, matchConfig, firstPlayer, "strict", localSetup,
          );
          if (cancelled || outcome !== "installed") return;
          controller = createGameLoopController({
            mode: mode === "local" ? "local" : "ai", difficulty,
            aiSeats: resolveAiSeatBindings(gameId, playerCount, difficulty, launchAiSeats), playerCount,
          });
          controller.start();
          if (!cancelled) audioManager.setContext("battlefield");
        } catch (error) {
          console.error("Draft IDB deck fallback failed:", error);
          reportLocalSetupError(error);
        }
      };
      let draftDeckRaw: string | null = null;
      let savedState;
      try {
        savedState = verifiedSave ?? (fresh ? null : await (soloDraft ? loadGameStrict(gameId) : loadGame(gameId)));
      } catch (error) {
        if (cancelled) return;
        reportLocalSetupError(error);
        return;
      }
      if (cancelled) return;

      // Horde: the archenemy (Horde) seat is an AI, never the local human (who
      // is always seat 0 in solo Play-vs-AI). Remap the registry default
      // (archenemy_player: 0) onto the first AI seat (seat 1) so
      // `load_horde_library` injects the challenge deck under the AI, not the
      // player — otherwise the human is dealt the Cyberman library (the
      // seat-inversion bug). Mirrors the P2PHostAdapter remap on the host path.
      const initFormatConfig =
        formatConfig?.format === "Horde"
          ? { ...formatConfig, archenemy_player: 1 }
          : formatConfig;
      if (soloDraft) {
        try {
          draftDeckRaw = sessionStorage.getItem(draftDeckKey);
        } catch (error) {
          if (!savedState) {
            reportLocalSetupError(error);
            return;
          }
          console.warn("Could not read draft deck handoff during saved-game restore:", error);
        }
      }

      if (soloDraft) {
        if (!savedState) {
          if (draftDeckRaw !== null) await startDraftDeck(draftDeckRaw);
          else await startExactDraftStage();
          return;
        }
        try {
          await loadExactDraftRun();
          if (cancelled) return;
        } catch (error) {
          reportLocalSetupError(error);
          return;
        }
        try {
          const outcome = await resumeGame(gameId, adapter, savedState, localSetup);
          if (outcome !== "installed") return;
        } catch (error) {
          if (cancelled) return;
          console.warn("Failed to resume saved draft game:", error);
          reportLocalSetupError(error);
          return;
        }
        if (cancelled) return;
        try {
          const resumedPlayerCount = persistedGameStateView(savedState).players.length;
          controller = createGameLoopController({
            mode: mode === "local" ? "local" : "ai", difficulty,
            aiSeats: resolveAiSeatBindings(gameId, resumedPlayerCount, difficulty, launchAiSeats),
            playerCount: resumedPlayerCount,
          });
          controller.start();
          if (cancelled) return;
          audioManager.setContext("battlefield");
        } catch (error) {
          reportLocalSetupError(error);
          return;
        }
        if (draftDeckRaw !== null) {
          try {
            if (sessionStorage.getItem(draftDeckKey) === draftDeckRaw) sessionStorage.removeItem(draftDeckKey);
          } catch (error) {
            console.warn("Could not consume draft deck handoff:", error);
          }
        }
        return;
      }

      if (savedState) {
        try {
          // WasmAdapter.restoreState() loads the card DB into its shared worker
          // before rehydrating. Do not also initialize the main-thread runtime:
          // that duplicates both the WASM module and full card corpus, which can
          // exceed the WebContent memory budget on iOS.
          const outcome = await resumeGame(gameId, adapter, savedState, localSetup);
          if (cancelled || outcome !== "installed") return;
          // Derive player count from the restored state — the URL param may be
          // absent on resume (e.g. navigating directly to a saved game URL).
          const resumedPlayerCount = persistedGameStateView(savedState).players.length;
          controller = createGameLoopController({
            mode: mode === "local" ? "local" : "ai",
            difficulty,
            aiSeats: resolveAiSeatBindings(gameId, resumedPlayerCount, difficulty, launchAiSeats),
            playerCount: resumedPlayerCount,
          });
          controller.start();
          audioManager.setContext("battlefield");
        } catch (err) {
          if (cancelled) return;
          if (err instanceof CheckpointHistoryUnavailable || err instanceof GameDiscarded) {
            reportLocalSetupError(err);
            return;
          }
          if (err instanceof AdapterError && err.code === AdapterErrorCode.ENGINE_OCCUPIED) {
            // An occupied engine has not inspected the save. Keep it and its
            // checkpoints intact so the same URL can resume after host exit.
            onNoDeckRef.current?.(err.message);
            return;
          }
          if (err instanceof AdapterError && err.code === AdapterErrorCode.RESTORE_INCOMPATIBLE) {
            // The save is intact, but this version cannot continue it. Deleting
            // it is the player's decision, so keep it and its checkpoints and
            // show the engine's explanation.
            onNoDeckRef.current?.(err.message);
            return;
          }
          console.warn("Failed to resume saved game, starting fresh:", err);
          const wasAutoUpdate = consumeRecentAutoUpdateMarker();
          const reason = wasAutoUpdate
            ? tRef.current("gameProvider.resumeReset.appUpdated")
            : tRef.current("gameProvider.resumeReset.restoreFailed", {
                error: err instanceof Error ? err.message : String(err),
              });
          onResumeResetRef.current?.(reason);
          clearGame(gameId);
          if (!localSelection.parsedDeck && !suppliesDeck && !randomPlayerDeck) {
            onNoDeckRef.current?.();
            return;
          }
          let deckList: DeckListPayload;
          try {
            deckList = preparedDeckList ?? await buildLocalDeckList();
          } catch (deckErr) {
            onNoDeckRef.current?.(deckErr instanceof Error ? deckErr.message : String(deckErr));
            return;
          }
          if (cancelled) return;
          try {
            const outcome = await initGame(gameId, adapter, deckList, initFormatConfig, playerCount, matchConfig, firstPlayer, "best-effort", localSetup);
            if (cancelled || outcome !== "installed") return;
            if (!adapter.cardDbLoaded) {
              onCardDataMissingRef.current?.();
            }
            controller = createGameLoopController({
              mode: mode === "local" ? "local" : "ai",
              difficulty,
              aiSeats: resolveAiSeatBindings(gameId, playerCount, difficulty, launchAiSeats),
              playerCount,
            });
            controller.start();
            audioManager.setContext("battlefield");
          } catch (initErr) {
            console.error("Deck validation failed:", initErr);
            if (!cancelled) {
              const isBracketViolation =
                initErr instanceof AdapterError &&
                initErr.code === AdapterErrorCode.BRACKET_VIOLATION;
              onNoDeckRef.current?.(
                initErr instanceof Error ? initErr.message : String(initErr),
                isBracketViolation,
              );
            }
          }
        }
        return;
      }

      // No saved state — start a new game.
      // Quick drafts and local Commander pods publish their full engine payload
      // in sessionStorage, including opaque original cube metadata.
      if (!soloDraft) {
        try {
          draftDeckRaw = sessionStorage.getItem(draftDeckKey);
        } catch (error) {
          reportLocalSetupError(error);
          return;
        }
      }
      if (draftDeckRaw !== null) {
        await startDraftDeck(draftDeckRaw);
        return;
      }

      if (!localSelection.parsedDeck && !suppliesDeck && !randomPlayerDeck) {
        onNoDeckRef.current?.();
        return;
      }

      let deckList: DeckListPayload;
      try {
        deckList = preparedDeckList ?? await buildLocalDeckList();
      } catch (deckErr) {
        onNoDeckRef.current?.(deckErr instanceof Error ? deckErr.message : String(deckErr));
        return;
      }
      if (cancelled) return;
      try {
        const outcome = await initGame(
          gameId,
          adapter,
          deckList,
          initFormatConfig,
          playerCount,
          matchConfig,
          firstPlayer,
          "best-effort",
          localSetup,
        );
        if (cancelled || outcome !== "installed") return;
        if (!adapter.cardDbLoaded) {
          onCardDataMissingRef.current?.();
        }
        controller = createGameLoopController({
          mode: mode === "local" ? "local" : "ai",
          difficulty,
          aiSeats: resolveAiSeatBindings(gameId, playerCount, difficulty, launchAiSeats),
          playerCount,
        });
        controller.start();
        audioManager.setContext("battlefield");
      } catch (err) {
        console.error("Deck validation failed:", err);
        if (!cancelled) {
          const isBracketViolation =
            err instanceof AdapterError &&
            err.code === AdapterErrorCode.BRACKET_VIOLATION;
          onNoDeckRef.current?.(
            err instanceof Error ? err.message : String(err),
            isBracketViolation,
          );
        }
      }
    };

    const resetLocalStore = () => {
      // Clear store state but keep the shared WASM worker alive — its V8
      // TurboFan-compiled code, card database, and AI pool persist for reuse.
      const retirement = retireLocalInstallation(localSetup);
      if (retirement?.kind === "superseded") return;
      if (retirement?.kind === "unpublished") {
        const backend = retirement.backend;
        if (!backend) return;
        const stillRetiring = () => providerSetup === latestProviderSetup && backend.isCurrent();
        void backend.ready.then(async (execution) => {
          if (execution.kind !== "installed" || !stillRetiring()) return;
          if (await execution.clearIfCurrent() && stillRetiring()) backend.finish();
        }).catch((error: unknown) => {
          if (stillRetiring()) console.warn("Could not clear the unpublished saved game", error);
        });
        return;
      }
      if (!retirement && hasLocalInstallation()) return;
      const owner = useGameStore.getState();
      const adapter = retirement?.adapter ?? owner.adapter;
      if (retirement?.kind === "published" && (providerSetup !== latestProviderSetup
        || owner.adapter !== adapter || owner.gameId !== retirement.gameId)) return;
      if (adapter instanceof WasmAdapter) {
        // Not awaited (cleanup can't be async), but safe: resetGame is posted
        // to the same worker's FIFO message queue, so it executes before any
        // subsequent initializeGame call from the next game session.
        // Claims the engine too, so a recovery still reading its save cannot
        // restore the old game into the worker just cleared.
        if (retirement) releaseEngineOnLeave(adapter);
        else void adapter.resetGameState();
        const cleanupClaim = currentEngineClaim();
        // Defer the store clear so a StrictMode remount or dep-change re-run
        // can cancel it before it fires. On real unmount (user navigates
        // away), the timeout fires on the next macrotask and clears the store.
        scheduleStoreReset(() => {
          if (hasLocalInstallation()) return;
          if (retirement?.kind === "published") {
            const current = useGameStore.getState();
            if (providerSetup !== latestProviderSetup || currentEngineClaim() !== cleanupClaim
              || current.adapter !== adapter || current.gameId !== retirement.gameId
              || current.gameSessionGeneration !== owner.gameSessionGeneration) return;
          }
          useGameStore.setState({
            gameId: null,
            gameState: null,
            events: [],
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
            stateHistory: [],
            turnCheckpoints: [],
            localPosition: undefined,
          });
        });
      } else {
        scheduleStoreReset(reset);
      }
      if (shouldUseNativeAi) useMultiplayerStore.getState().setStateWithheld(null);
      // Issue #2369: the next mount can cancel the timer, so clear the
      // departing owner's prompt overlays synchronously.
      clearPromptOverlayState();
    };

    if (shouldUseNativeAi && nativeEngineKey) {
      const setupNativeAi = async () => {
        // A native socket that dies before the session is live is not a lost
        // connection the player can act on — the `catch` below silently falls
        // back to WASM, so surfacing GamePage's terminal connection-lost banner
        // would paint it over a healthy local game that plays on underneath.
        let nativeSessionLive = false;
        // A native pointer marks a server-authoritative game held by the local
        // phase-server; it is resumed by reconnecting, not by loading a local
        // snapshot. Presence of `nativeSession` on this game's active pointer is
        // the resume signal (fresh games have no pointer yet at this point).
        const activePointer = loadActiveGame();
        const nativeResume =
          activePointer?.id === gameId ? activePointer.nativeSession : undefined;
        // A storage refusal is not a native startup failure. Retry one strict
        // probe before deciding that this ID has no local checkpoint. Reuse
        // the verified save so a second lookup cannot turn a resume into init.
        if (!nativeResume && (!fresh || activePointer?.id === gameId)) {
          let saved: PersistedGameState | null;
          try {
            saved = await loadGameStrict(gameId);
          } catch (firstError) {
            if (cancelled) return;
            if (firstError instanceof GameDiscarded) return onNoDeckRef.current?.();
            try {
              saved = await loadGameStrict(gameId);
            } catch (error) {
              if (cancelled) return;
              if (error instanceof GameDiscarded) return onNoDeckRef.current?.();
              onNoDeckRef.current?.(error instanceof Error ? error.message : String(error));
              return;
            }
          }
          if (cancelled) return;
          if (saved) {
            setEngineMode("wasm");
            await setupLocal(undefined, saved);
            return;
          }
        }
        // Populated only for a fresh game; a reconnect ignores the deck entirely.
        let deckList: DeckListPayload | undefined;
        try {
          if (!nativeResume) {
            if (!localSelection.parsedDeck && !suppliesDeck && !randomPlayerDeck) {
              onNoDeckRef.current?.();
              return;
            }

            try {
              deckList = await buildLocalDeckList();
            } catch (deckErr) {
              if (!cancelled) {
                onNoDeckRef.current?.(deckErr instanceof Error ? deckErr.message : String(deckErr));
              }
              return;
            }
            if (cancelled) return;
          }

          await ensureNativeEngine(nativeEngineKey);
          if (cancelled) return;

          // The pointer is this game's only link to a result the server has
          // retained, and a finished game's key no longer reconnects. Recover
          // that result through the same terminal-only flow as online seats;
          // only a seat the server reports as live resumes play.
          if (nativeResume) {
            useMultiplayerStore.getState().setActivePlayerId(nativeResume.playerId ?? 0);
            const outcome = await recoverFullTerminal(
              {
                serverUrl: NATIVE_ENGINE_SERVER_URL,
                fullKey: nativeResume.fullKey,
                playerToken: nativeResume.playerToken,
                terminalOnly: nativeResume.terminalOnly === true,
                socketFactory: () => new NativeEngineSocket(),
              },
              {
                isCancelled: () => cancelled,
                emit: (event) => onWsEventRef.current?.(event),
                unreadableMessage: tRef.current("gameProvider.toasts.retainedTerminalUnreadable"),
                retainTerminalRoute: () => markNativeSoloSessionTerminal(gameId, nativeResume),
                releaseTerminalRoute: () => clearNativeSoloSession(gameId, nativeResume),
              },
            );
            if (outcome === "settled") {
              if (!cancelled) setEngineMode("native");
              return;
            }
          }

          const expectedServerVersion =
            "release" in nativeEngineKey ? nativeEngineKey.release.version : undefined;
          nativeAdapter = new WebSocketAdapter(
            NATIVE_ENGINE_SERVER_URL,
            "host",
            deckList?.player ?? emptySeatDeck(),
            undefined,
            undefined,
            undefined,
            "Player",
            nativeResume
              ? {
                  nativePregame: {
                    kind: "reconnect",
                    gameCode: nativeResume.gameCode,
                    playerId: nativeResume.playerId,
                    playerToken: nativeResume.playerToken,
                    fullKey: nativeResume.fullKey,
                    socketFactory: () => new NativeEngineSocket(),
                    expectedServerVersion,
                  },
                }
              : {
                  nativeAi: {
                    socketFactory: () => new NativeEngineSocket(),
                    aiSeats: nativeAiSeatsFromDeckList(deckList!),
                    playerCount: playerCount ?? 2,
                    formatConfig,
                    matchConfig,
                    expectedServerVersion,
                  },
                },
          );

          // The identity this game's pointer holds. The adapter decides when
          // the session becomes terminal-only and when it ends; the pointer is
          // the durable copy of that decision, so a result whose ACK never
          // completed is recovered on the next open. This listener is owned by
          // the adapter's persistent session lifecycle and survives unmount
          // while terminal cleanup is pending.
          let pointerSession: NativeSoloSessionIdentity | null = nativeResume ?? null;
          nativeAdapter.onEvent((event: WsAdapterEvent) => {
            if (event.type === "sessionChanged") {
              if (event.session) {
                pointerSession = event.session;
                if (event.session.terminalOnly) markNativeSoloSessionTerminal(gameId, event.session);
              } else if (pointerSession) {
                clearNativeSoloSession(gameId, pointerSession);
                pointerSession = null;
              }
            }
          });

          const handleNativeEvent = (event: WsAdapterEvent) => {
            if (event.type === "stateDelivery") {
              useMultiplayerStore.getState().setStateWithheld(event.withheld);
            }
            if (event.type === "stateChanged") {
              const adapter = nativeAdapter;
              if (!useGameStore.getState().adapter && adapter) {
                useGameStore.setState({ adapter });
              }
              processRemoteUpdate(event.snapshot, event.events, event.logEntries, event.rewindTargets).catch((err) => {
                debugLog(`remote update failed: ${err instanceof Error ? err.message : String(err)}`);
                resyncFromAdapterSafely("delivery rejected");
              });
            }
            if (event.type === "gameOver") {
              useGameStore.setState({
                waitingFor: { type: "GameOver", data: { winner: event.winner } },
              });
              controller?.dispose();
              controller = null;
              if (nativeSessionLive) onWsEventRef.current?.(event);
            }
            if (event.type === "terminalDelivery") {
              presentTerminalResult(event.delivery.display.winner, event.delivery.finalView);
              controller?.dispose();
              controller = null;
              if (nativeSessionLive) onWsEventRef.current?.(event);
            }
            if (event.type === "terminalUnavailable") {
              if (nativeSessionLive) onWsEventRef.current?.(event);
            }
            if (event.type === "requestRejected" || event.type === "operationFailed") {
              // Application failures leave transport and adapter ownership intact.
              // (An AI driver fault is not one: the adapter follows it with a
              // terminal `error`, handled below.)
              if (nativeSessionLive) {
                if (onWsEventRef.current) onWsEventRef.current(event);
                else useMultiplayerStore.getState().showToast(
                  event.type === "requestRejected" ? event.reason : event.message,
                );
              }
            }
            if (event.type === "reconnectFailed" || event.type === "error") {
              // An error ends a native game's connection without a loss event.
              cutAnnouncements();
              const adapter = nativeAdapter;
              nativeAdapter = null;
              useMultiplayerStore.getState().setStateWithheld(null);
              controller?.dispose();
              controller = null;
              adapter?.dispose();
              if (useGameStore.getState().adapter === adapter) {
                useGameStore.setState({ adapter: null });
              }
              // GamePage's existing reconnect-failed/error surface is terminal
              // and provides the Return-to-Menu action for this native session.
              // Setup failures instead reject the pending init, which the
              // `catch` turns into a fallback with no banner.
              if (nativeSessionLive) onWsEventRef.current?.(event);
            }
          };

          setEngineMode("native");
          if (nativeResume) {
            // Reconnect and seed from the server's authoritative state. Events
            // are wired AFTER this: `initialize()` emits the initial
            // `stateChanged` synchronously, which `resumeNativeSolo`'s snapshot
            // fetch already captures — a listener here would double-apply it.
            await resumeNativeSolo(gameId, nativeAdapter);
            if (cancelled) {
              nativeAdapter.dispose();
              return;
            }
            wsUnsubscribe = nativeAdapter.onEvent(handleNativeEvent);
          } else {
            wsUnsubscribe = nativeAdapter.onEvent(handleNativeEvent);
            await initGame(
              gameId,
              nativeAdapter,
              undefined,
              formatConfig,
              playerCount,
              matchConfig,
            );
            if (cancelled) {
              nativeAdapter.dispose();
              return;
            }
          }

          setGameMode("native-ai");
          controller = createGameLoopController({ mode: "online" });
          controller.start();
          nativeSessionLive = true;
          // Persist the resume pointer only now that the session is live — an
          // earlier write would strand a Resume button if setup failed midway.
          // Suspending (navigating away) keeps this pointer. It is released
          // only through the `sessionChanged` listener above, once the game has
          // ended and its terminal result is acknowledged (a Concede ends the
          // game the same way). The player token lives only here — it is the
          // reconnect credential.
          const session = nativeAdapter.nativeSession;
          if (session) {
            saveActiveGame(
              nativeResume && activePointer
                ? { ...activePointer, nativeSession: session }
                : {
                    id: gameId,
                    mode: "ai",
                    difficulty: difficulty ?? "Medium",
                    aiSeats: deckList
                      ? nativeAiSeatsFromDeckList(deckList).map((seat) => ({
                          difficulty: seat.difficulty,
                        }))
                      : undefined,
                    formatConfig,
                    pile,
                    nativeSession: session,
                  },
            );
          }
          audioManager.setContext("battlefield");
        } catch (error) {
          // Setup failed before the session went live — suspend (never concede);
          // there is nothing authoritative to end.
          nativeAdapter?.dispose();
          nativeAdapter = null;
          if (cancelled) return;

          if (nativeResume) {
            // A resume has no local snapshot to fall back to — the state lives
            // only in the phase-server. Surface the failure via the terminal
            // reconnect/error banner instead of silently starting a fresh WASM
            // game (which would look like the suspended game vanished). The
            // pointer is kept so the player can retry once the engine is back.
            setGameMode("ai");
            setEngineMode("native", nativeFallbackReason(error));
            onWsEventRef.current?.({
              type: "error",
              message: error instanceof Error ? error.message : String(error),
            });
            return;
          }

          const fallbackReason = nativeFallbackReason(error);
          setGameMode("ai");
          setEngineMode("wasm", fallbackReason);
          // Losing the native engine is otherwise invisible — the game simply
          // plays slower. EngineModeBadge carries the standing signal; this is
          // the one-shot that says it happened just now.
          useMultiplayerStore.getState().showToast(
            tRef.current(
              fallbackReason === "server_version_mismatch"
                ? "common:engineBadge.versionMismatchTooltip"
                : "common:engineBadge.inBrowserTooltip",
            ),
          );
          saveWasmAiResumePointer(gameId, difficulty, playerCount, formatConfig, pile, launchAiSeats);
          await setupLocal(deckList);
        }
      };

      void start(setupNativeAi);

      return () => {
        cancelled = true;
        if (controller) controller.dispose();
        if (wsUnsubscribe) wsUnsubscribe();
        // Suspend, don't concede: leaving the game page keeps the server-side
        // session alive and resumable via the persisted native pointer. Only an
        // explicit Concede (useConcedeHandler) ends the game. `dispose()` still
        // tears down the socket/loop; it just omits the concede frame.
        nativeAdapter?.dispose();
        audioManager.setContext("menu");
        resetLocalStore();
      };
    }

    void start(setupLocal);

    return () => {
      cancelled = true;
      if (controller) controller.dispose();
      audioManager.setContext("menu");
      resetLocalStore();
    };
  }, [gameId, mode, difficulty, joinCode, formatConfig, playerCount, matchConfig, firstPlayer, hostBroker, roomName, source, draftId, originUrl, pile, launchDeck, launchAiSeats, freshAiLaunch]);

  // Seat identities derive AFTER the setup effect above: setup re-seeds the
  // random fallback on every mount, so a derivation placed before it would
  // lose on a remount with loaded state (and the Horde continuity key would
  // then suppress every later snapshot as "unchanged"). Deriving last, the
  // mount run wins over the seed and continuous play and a remount agree.
  useEffect(() => {
    if (mode !== "ai") return;
    // Horde games with themed seats take Horde identities; everything else
    // falls through to the commander derivation. The commander branch is
    // one-shot per session — it applies as soon as the state carries a
    // commander, in whatever zone it is in (see `setupCommanderAvatars`
    // for why the command zone is the wrong gate). The Horde branch is
    // continuous: a stage clear replaces the deployed Boss under the same
    // session, so the seat must re-derive whenever the engine's projected
    // identity changes. Neither branch unsubscribes: a debug import can
    // replace the session under this same route (bumping only the session
    // generation), and a Turtle→Cyberman or Commander→Turtle replacement
    // must reselect identities instead of keeping the previous game's.
    let commanderDone = false;
    let lastHordeKey: string | null = null;
    let lastGeneration = useGameStore.getState().gameSessionGeneration;
    // A generation change is a session replacement, never continuous play
    // (engine snapshots commit without bumping it — only init, resume,
    // and import do). Reset both branches and reseed the random fallback
    // for the replacement snapshot's seats, so a replacement neither
    // branch claims sheds the previous game's themed maps instead of
    // keeping them.
    const reselectOnReplace = (state: ReturnType<typeof useGameStore.getState>) => {
      if (state.gameId !== gameId || state.gameSessionGeneration === lastGeneration) return;
      lastGeneration = state.gameSessionGeneration;
      commanderDone = false;
      lastHordeKey = null;
      // The count comes from the INSTALLED replacement snapshot, never the
      // mounted route: a debug import replaces the session under the same
      // route id without navigating, and the replacement game can seat more
      // players than the route's count — reseeding from the route would
      // leave the extra seats with generic labels instead of identities.
      const replacementSeats = state.gameState ? getSeatCount(state.gameState) : 0;
      setupRandomAvatars(replacementSeats > 0 ? replacementSeats : (playerCount ?? 2), gameId);
    };
    // The projected Horde identity this snapshot themes, or null when no
    // themed seats apply (non-Horde format, other challenge deck, or no
    // Boss deployed yet). Bound to the game id and the session generation
    // as well as the projection: a debug import replaces the session under
    // the same route id and can reuse the same object ids, so an id-only
    // key would match a different game and keep its stale names.
    const hordeKeyFor = (
      gameState: NonNullable<ReturnType<typeof useGameStore.getState>["gameState"]>,
      generation: number,
    ): string | null => {
      if (gameState.format_config?.format !== "Horde") return null;
      if (gameState.format_config?.horde_ruleset?.challenge_deck !== "TurtleTeamUpHorde") {
        return null;
      }
      const horde = gameState.derived?.horde;
      if (!horde || (horde.deployed_boss_ids?.length ?? 0) === 0) return null;
      return JSON.stringify([
        gameId,
        generation,
        horde.horde_seat_ids ?? [],
        horde.hero_player_ids ?? [],
        horde.deployed_boss_ids ?? [],
      ]);
    };
    const applyCommanderAvatars = (state: ReturnType<typeof useGameStore.getState>) => {
      if (commanderDone || state.gameId !== gameId || !state.gameState) return false;
      return setupCommanderAvatars(state.gameState);
    };
    const applyHordeAvatars = (state: ReturnType<typeof useGameStore.getState>) => {
      if (state.gameId !== gameId || !state.gameState) return false;
      const key = hordeKeyFor(state.gameState, state.gameSessionGeneration);
      if (key === null) return false;
      // Identity unchanged: themed seats are already active, so neither a
      // rewrite (which would clobber a user rename) nor a refetch is due.
      // Returning true keeps the commander fallback short-circuited.
      if (key === lastHordeKey) return true;
      if (!setupHordeAvatars(state.gameState, gameId)) return false;
      lastHordeKey = key;
      return true;
    };
    const unsub = useGameStore.subscribe((state) => {
      reselectOnReplace(state);
      if (applyHordeAvatars(state)) return;
      if (applyCommanderAvatars(state)) {
        commanderDone = true;
      }
    });
    const state = useGameStore.getState();
    reselectOnReplace(state);
    if (!applyHordeAvatars(state) && applyCommanderAvatars(state)) {
      commanderDone = true;
    }
    return unsub;
  }, [mode, gameId, playerCount]);

  return (
    <GameDispatchContext.Provider value={dispatchAction}>
      {children}
    </GameDispatchContext.Provider>
  );
}
