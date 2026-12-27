import { create } from "zustand";
import { persist } from "zustand/middleware";
import i18n from "i18next";

import { deckListIdentityKey } from "../multiplayer/deckListData";
import { activateGameSleeve, type GameSleeveBindings } from "../services/gameSleeves";

import type { PlayerAvatarIdentity } from "../services/playerAvatars.ts";

import type {
  BuiltInGameFormat,
  CustomGameFormat,
  FormatConfig,
  GameFormat,
  LobbyGame,
  LoopDetectionMode,
  MatchType,
  PairingId,
  PlayerId,
  PodOutcome,
  StateWithheldNotice,
  TournamentCreatedReply,
  TournamentCredentialRole,
  TournamentJoinedReply,
  TournamentSummary,
  TournamentUpdateReply,
} from "../adapter/types";
import { AdapterError, AdapterErrorCode, U8_MAX, isCustomGameFormat } from "../adapter/types";
import { isFormatConfigShape } from "../adapter/format-config-shape";
import { findSavedCustomFormat } from "../services/customFormats";
import { AI_DIFFICULTIES } from "../constants/ai";
import { FORMAT_REGISTRY, isArchenemyFamilyFormat, isPlanechaseFamilyFormat } from "../data/formatRegistry";
import {
  MIN_LOBBY_PROTOCOL_FOR_MATCH_TYPE,
  MIN_LOBBY_PROTOCOL_FOR_RECOVERABLE_ROTATION,
  serverProtocolRejection,
  type ServerInfo,
} from "../adapter/ws-adapter";
import {
  clearWsSession,
  loadWsSession,
  saveWsSession,
  type HostedAiSleeveBindings,
  type WsHostSessionData,
  type WsSessionData,
} from "../services/multiplayerSession";
import {
  BrokerRequestError,
  LobbyCapabilityError,
  lookupJoinTargetOver,
  openBrokerClient,
  resolveGuestOver,
  subscribeLobbyOver,
  type BrokerClient,
  type LookupJoinTargetResult,
  type RegisterHostRequest,
  type ResolveResult,
} from "../services/brokerClient";
import {
  createTournamentOver,
  dropFromTournamentOver,
  endTournamentOver,
  getTournamentOver,
  joinTournamentOver,
  matchTypeNeedsCapability,
  renewTournamentCredentialOver,
  reportMatchResultOver,
  startTournamentRoundOver,
  subscribeTournamentsOver,
  type CreateTournamentRequest,
  type TournamentRpcResult,
  type TournamentSubscriptionHandlers,
} from "../services/tournamentClient";
import {
  HandshakeError,
  openPhaseSocket,
  withReconnect,
  type PhaseSocket,
  type PhaseSocketTransport,
  type ReconnectHandle,
  type ReconnectState,
} from "../services/openPhaseSocket";
import { startSocketKeepalive } from "../services/socketKeepalive";
import {
  SERVER_PRESETS,
  isValidWebSocketUrl,
  parseWebSocketUrl,
  type ServerPreset,
} from "../services/serverDetection";
// TYPE-ONLY, and worth keeping that way: `verbatimModuleSyntax` erases it, so
// it costs this module nothing. It is NOT what keeps `serverDirectory` out of
// the store's runtime graph, though — the `serverMetrics` import below reaches
// it anyway (see there).
import type { DirectorySource } from "../services/serverDirectory";
import type { PileSource } from "../services/pileSource";
// A VALUE import, and with it a real runtime edge: `serverMetrics` value-imports
// `directoryUrl` from `serverDirectory`, which closes back on this store TWICE
// — directly (`serverDirectory.ts:23` imports `useMultiplayerStore`) and via
// `serverDetection`. The store must take this edge: it is the single authority
// for opening a lobby socket, so it is the only place a connect outcome can be
// observed.
//
// THE INVARIANT THAT ACTUALLY MATTERS, and that this cycle must keep: no module
// in it may reach INTO ANOTHER MODULE OF THE CYCLE during MODULE EVALUATION.
// Every cross-cycle access in `serverMetrics`, `serverDirectory` and
// `serverDetection` sits inside a function body, so the cycle is resolved by
// the time anything calls them. Intra-module top-level work is fine and does
// happen — `serverDetection.ts:37`'s `DEFAULT_SERVER = SERVER_PRESETS[0].url`
// reads a constant declared in its own file, which no cycle can starve.
// Module evaluation is the only window `create()`, `migrate` and `merge` care
// about, and this is what a change to any of those three files has to preserve:
// a top-level `useMultiplayerStore.getState()` — or a `SERVER_PRESETS` read
// from a file that does not declare it — is a temporal-dead-zone crash at boot,
// not a lint nit.
import { reportConnectOutcome } from "../services/serverMetrics";
import {
  DEFAULT_MULTIPLAYER_SERVER_URL,
  OFFICIAL_MULTIPLAYER_SERVER_URL,
  isOfficialMultiplayerServerUrl,
} from "../config/multiplayerServer";
import { saveActiveGame, useGameStore } from "./gameStore";
import { AI_DECK_RANDOM, usePreferencesStore, type AiDeckSelection } from "./preferencesStore";
import {
  canAttemptNativeEngine,
  ensureNativeEngine,
  nativeEngineKeyForCurrentOrigin,
} from "../services/nativeEngine";
import type { P2PHostAdapter } from "../adapter/p2p-adapter";
import type {
  DeckChoice,
  DeckListData,
  PlayerSlot,
  SeatMutation,
} from "../multiplayer/seatTypes";
export type { DeckChoice, PlayerSlot, SeatKind, SeatMutation } from "../multiplayer/seatTypes";

type ConnectionStatus = "disconnected" | "connecting" | "connected";
type HostingStatus = "idle" | "connecting" | "waiting";

/**
 * The transport a HOSTED multiplayer session runs over: a dedicated server, or
 * a direct peer-to-peer mesh. The player picks it explicitly on Host Game, so
 * it lives here rather than being derived from
 * {@link MultiplayerState.hostingServer}. Browsing and joining are NOT scoped
 * by it — the lobby serves both transports and a join is routed by the shape
 * of the code.
 */
export type ConnectionMode = "server" | "p2p";

interface ServerHostSocket {
  ws: PhaseSocketTransport;
  session: WsSessionData | null;
  publishedSlots?: PlayerSlot[];
  reconnecting?: true;
  seatRemovalTimer?: ReturnType<typeof setTimeout>;
  refreshingSeatLayout?: true;
}

let hostSocket: ServerHostSocket | null = null;
// Stops the keepalive on whichever hosting socket is current. The two
// store-owned teardowns below have no per-socket closure to read; the socket's
// own `onclose` uses its closure's stopper instead, so a superseded socket
// closing late cannot silence its replacement.
let hostPingStop: (() => void) | null = null;
// Module-level broker client for P2P LobbyOnly hosting. Survives page
// navigations so the lobby entry stays alive while the tile is showing.
let activeBroker: BrokerClient | null = null;
let activeBrokerGameCode: string | null = null;
// Only the latest `openBroker` call may publish its broker.
let brokerOpenAttempt = 0;
let activeP2PHostAdapter: P2PHostAdapter | null = null;
let activeP2PHostGameId: string | null = null;
let p2pHostingAttempt = 0;
// A server-host dial acts after its socket opens only while it is the latest.
let serverHostAttempt = 0;
// A host socket acts only while no `GameStarted` has handed the page off since it was dialed.
let hostHandoffs = 0;

function asDeckPayload(deck: HostingDeck): DeckListData {
  return {
    main_deck: deck.main_deck,
    sideboard: deck.sideboard,
    commander: deck.commander,
    planar_deck: deck.planar_deck ?? [],
    scheme_deck: deck.scheme_deck ?? [],
    // The engine reads an absent list as empty (`#[serde(default)]`), so each
    // remaining `DeckData` list rides only when it holds cards: a deck without
    // them is handed off byte-for-byte as before.
    ...(deck.companion?.length ? { companion: deck.companion } : {}),
    ...(deck.attraction_deck?.length ? { attraction_deck: deck.attraction_deck } : {}),
    ...(deck.contraption_deck?.length ? { contraption_deck: deck.contraption_deck } : {}),
    ...(deck.sticker_sheets?.length ? { sticker_sheets: deck.sticker_sheets } : {}),
    ...(deck.signature_spell?.length ? { signature_spell: deck.signature_spell } : {}),
    ...(deck.bracket_tier ? { bracket_tier: deck.bracket_tier } : {}),
    ...(deck.combo_declaration ? { combo_declaration: deck.combo_declaration } : {}),
    ...(deck.printings !== undefined ? { printings: deck.printings } : {}),
    ...(deck.sleeve ? { sleeve: deck.sleeve } : {}),
  };
}

function aiSeatDeckChoice(deckName: string | null): DeckChoice {
  if (!deckName || deckName.toLowerCase() === "random") {
    return { type: "Random" };
  }
  return { type: "Named", data: deckName };
}

/** The wire shape of an AI seat for `CreateGameWithSettings`: client-only
 *  fields such as `deckId` stay off the wire. */
function aiSeatRequest(seat: AiSeatConfig) {
  return {
    seatIndex: seat.seatIndex,
    difficulty: seat.difficulty,
    deckName: seat.deckName,
    ...(seat.deck ? { deck: seat.deck } : {}),
  };
}

function effectiveAiSeats(settings: HostingSettings): AiSeatConfig[] {
  return settings.formatConfig.team_based || isPlanechaseFamilyFormat(settings.formatConfig.format)
    ? []
    : settings.aiSeats;
}

// Prevents onclose from clearing session token after GameStarted
let gameStartedFired = false;
// Reconnection state for the hosting WebSocket
let hostReconnectAttempt = 0;
let hostReconnectTimer: ReturnType<typeof setTimeout> | null = null;
const HOST_MAX_RECONNECT_ATTEMPTS = 3;

/** Where a lobby source came from. `directory` entries are projected from the
 * official directory by `services/serverDirectory.ts`; they are derived each
 * session and never persisted. */
export type LobbySourceOrigin = "official" | "directory" | "user";

/**
 * One lobby authority the client browses. The client is a multi-authority
 * cache: every enabled source gets its own subscription socket and its rows
 * are merged into one list, tagged with the source that listed them.
 */
export interface LobbySource {
  /** Canonical `URL.href` of a `ws(s)://` endpoint. */
  readonly url: string;
  /** Display label — the URL host for built-in and hand-added sources. */
  readonly name: string;
  readonly origin: LobbySourceOrigin;
  /** Learned from the handshake's `ServerHello`; undefined until this
   * source's socket has opened at least once. */
  readonly kind?: ServerInfo["mode"];
  /** 0–100 health score, produced by `services/serverDirectory.ts` from a
   * listing's `score.value`; the list comparator treats `undefined` as the
   * lowest rank. Never the whole `WireScore` — the components stay on
   * `DirectorySource.row.score`. */
  readonly score?: number;
}

/** A lobby row together with the source that listed it. `LobbyGame` mirrors
 * an engine-authored wire type and must not grow an origin field, so the
 * origin rides beside it in this client-only wrapper. */
export interface LobbyGameEntry {
  game: LobbyGame;
  source: LobbySource;
}

/** Live connection state of one source's subscription channel. Reuses
 * `ReconnectState` rather than inventing a parallel status enum;
 * `"offline"` is the degraded state the UI reports. */
export interface LobbySourceStatus {
  state: ReconnectState;
  serverInfo: ServerInfo | null;
  /**
   * Last `PlayerCount` this source reported *on its current socket*, or
   * `null` when it has reported none. Required-and-nullable rather than
   * optional (mirrors `serverInfo`) so every construction site has to state
   * the count: the row is rebuilt on each state change, and a count that
   * outlived the socket that sent it would otherwise be advertised as live
   * for the rest of the session after a single reconnect.
   */
  playerCount: number | null;
}

/** Result of {@link MultiplayerActions.addUserLobbySource}. Mirrors the
 * `{ ok, reason }` result idiom used by the broker RPCs. */
export type AddLobbySourceResult =
  | { ok: true; source: LobbySource }
  | { ok: false; reason: "invalid_url" | "duplicate" | "cap_reached" };

/**
 * Bound on hand-added (`user`) lobby sources. Built-in presets are not
 * counted — they are not user-removable — and neither are directory listings,
 * which carry their own bound, so the dialed total is at most
 * `SERVER_PRESETS.length + MAX_USER_LOBBY_SOURCES +
 * MAX_DIRECTORY_LOBBY_SOURCES` (`services/serverDirectory.ts`). Hydration trims
 * to the same constant, so a persisted blob can never dial more than the add
 * path would allow.
 */
export const MAX_USER_LOBBY_SOURCES = 8;

/** Built-in source for a picker preset. */
export function presetLobbySource(preset: ServerPreset): LobbySource {
  return {
    url: preset.url,
    name: parseWebSocketUrl(preset.url)?.host ?? preset.url,
    origin: "official",
  };
}

/** A hand-added source, canonicalised through the URL parser. `null` when
 * the value is not a `ws(s)://` URL. */
export function userLobbySource(url: string): LobbySource | null {
  const parsed = parseWebSocketUrl(url.trim());
  if (!parsed) return null;
  return { url: parsed.href, name: parsed.host, origin: "user" };
}

/**
 * The origin of a `CODE@host` join: a one-off authority that is browsed by
 * nobody and persisted nowhere. Same shape as a hand-added source — the
 * distinct name is what makes the intent readable at the call sites.
 */
export function adHocLobbySource(url: string): LobbySource | null {
  return userLobbySource(url);
}

/**
 * The enabled lobby sources, derived at call time rather than persisted.
 *
 * Built-in presets are rebuilt every session (a build's default can move
 * between releases) and only `user` entries are stored, so `partialize` has
 * nothing to filter and `merge` has nothing to re-insert. Deriving here is
 * also what keeps `SERVER_PRESETS` out of the store's own module evaluation:
 * `serverDetection.ts` imports this module, so reading that `export const`
 * while this module evaluates (the `create()` initializer, or persist
 * hydration, which zustand runs synchronously inside `create()`) would hit
 * the import cycle's temporal dead zone.
 */
export function lobbySources(
  state: Pick<
    MultiplayerState,
    "userLobbySources" | "sourceStatus" | "directorySources" | "disabledDirectorySources"
  >,
): LobbySource[] {
  const presets = SERVER_PRESETS.map(presetLobbySource);
  const presetUrls = new Set(presets.map((preset) => preset.url));
  // A hand-added URL that is also a preset is dropped here rather than at
  // hydration: `merge` runs while this module evaluates and must not read
  // `SERVER_PRESETS` (import cycle, temporal dead zone).
  //
  // Precedence is presets → user → directory. Order matters beyond looks:
  // `findLobbyGameByCode` scans in derived order, so a code listed by both a
  // preset and a directory server still resolves to the preset.
  return [
    ...presets,
    ...state.userLobbySources.filter((source) => !presetUrls.has(source.url)),
    ...unshadowedDirectorySources(state)
      .filter((entry) => !state.disabledDirectorySources.includes(entry.source.url))
      .map((entry) => entry.source),
  ].map((source) => {
    const mode = state.sourceStatus.get(source.url)?.serverInfo?.mode;
    return mode === undefined ? source : { ...source, kind: mode };
  });
}

/**
 * Directory entries that are not already a preset or a hand-added source.
 *
 * Precedence is presets → user → directory, extending the existing
 * preset-beats-user rule: a hand-added entry is an explicit, persisted claim
 * and a listing is transient, so the user's own row wins and keeps its
 * `Remove` / `Use for hosting` affordances.
 *
 * Reads `SERVER_PRESETS` at CALL TIME, exactly as {@link lobbySources} does and
 * for the same reason — a build's preset set can move between releases, and
 * reading the constant during module evaluation would hit the
 * `serverDetection` ⇄ `multiplayerStore` cycle's temporal dead zone. All three
 * callers (`lobbySources`, `directoryLobbySources`, `ensureSubscriptionSocket`)
 * run after hydration; none is reachable from `create()`, `migrate` or `merge`.
 *
 * Both sides of every comparison are CANONICAL. A preset URL is a build-time
 * define, spelled by hand; a directory URL has been through
 * `parseWebSocketUrl(...).href`. Under every shipped define the two spellings
 * coincide, so comparing raw would pass today — and would silently stop
 * shadowing the official preset the day a pathless or otherwise non-canonical
 * URL is configured, which is exactly the duplicate-preset failure this helper
 * exists to prevent. `userUrls` needs no such call: every `userLobbySources`
 * entry was minted by `userLobbySource`, and hydration rebuilds each one
 * through the same function, so those URLs are canonical by construction.
 */
function unshadowedDirectorySources(
  state: Pick<MultiplayerState, "userLobbySources" | "directorySources">,
): DirectorySource[] {
  const presetUrls = new Set(
    SERVER_PRESETS.map((preset) => parseWebSocketUrl(preset.url)?.href ?? preset.url),
  );
  const userUrls = new Set(state.userLobbySources.map((source) => source.url));
  return state.directorySources.filter(
    (entry) => !presetUrls.has(entry.source.url) && !userUrls.has(entry.source.url),
  );
}

/**
 * The ANNOUNCED key for a URL this client dialed, or `null` when the URL is not
 * a directory listing this client can name to the directory.
 *
 * Two spellings of "that server" exist and they are not always the same string:
 * `entry.source.url` is the CLIENT key (`parseWebSocketUrl(...).href`) and
 * `entry.row.url` is the ANNOUNCED key — the `servers` PRIMARY KEY, and the
 * only spelling the Worker's fold will accept. The client key is not invertible
 * back to it, so a caller that has to name a server TO the directory must come
 * through here.
 *
 * `null` is returned for a preset, a hand-added source, a one-off join origin,
 * and for a listing SHADOWED by either — which is also what keeps a user's
 * private or LAN address off the wire, since only announced servers can match.
 */
function announcedUrlFor(
  state: Pick<MultiplayerState, "userLobbySources" | "directorySources">,
  url: string,
): string | null {
  return unshadowedDirectorySources(state).find((entry) => entry.source.url === url)?.row.url
    ?? null;
}

/** Every unshadowed directory entry with its enabled flag — including the
 * DISABLED ones, which {@link lobbySources} omits by construction. The picker
 * is the only place a disabled entry can be switched back on, so it needs the
 * set `lobbySources` filters away — but NOT the set it shadows: an entry a
 * preset or a hand-added source already claims renders as that row, not as a
 * second directory row. Built on `unshadowedDirectorySources`, the one
 * shadowing predicate this file has, so the three consumers (this,
 * `lobbySources`, and `ensureSubscriptionSocket`'s dial gate) cannot disagree
 * about what is shadowed. */
export function directoryLobbySources(
  state: Pick<
    MultiplayerState,
    "userLobbySources" | "sourceStatus" | "directorySources" | "disabledDirectorySources"
  >,
): { entry: DirectorySource; enabled: boolean }[] {
  return unshadowedDirectorySources(state).map((entry) => {
    // Same kind-from-status decoration `lobbySources` applies, so a row's kind
    // reads identically in both lists.
    const mode = state.sourceStatus.get(entry.source.url)?.serverInfo?.mode;
    return {
      entry: mode === undefined ? entry : { ...entry, source: { ...entry.source, kind: mode } },
      enabled: !state.disabledDirectorySources.includes(entry.source.url),
    };
  });
}

/** One row of the host-target picker. The two listing fields answer different
 *  questions and are keyed differently on purpose. */
export interface HostCandidate {
  source: LobbySource;
  /** The row announcing this URL, whoever owns the source. Supplies the `Full`
   *  mode hint only. */
  announced: DirectorySource | null;
  /** The listing whose protocol verdict applies to this source, or `null` when
   *  no directory listing owns it. */
  listing: DirectorySource | null;
}

/**
 * The servers this client may place a hosted game on, best-evidenced first.
 *
 * A candidate runs games: either its handshake reported `Full`, or its
 * directory row announces `mode: "Full"`. A `LobbyOnly` broker only brokers
 * peer ids — it cannot run a match however well it scores, which is why the
 * filter is on the mode and never on the rank.
 *
 * A candidate this client cannot handshake with is KEPT and rendered with its
 * reason, the way `ServerPicker` renders an incompatible listing, rather than
 * dropped: a server missing from the list reads as "not announced", while a
 * greyed one with its version reads as what it is. {@link hostRejection} is
 * what keeps it out of the submission.
 *
 * Ordering matches `compareLobbyGameEntries`' convention (`?? -1`), so an
 * unranked server sorts last rather than first.
 */
export function fullHostCandidates(
  state: Pick<
    MultiplayerState,
    "userLobbySources" | "sourceStatus" | "directorySources" | "disabledDirectorySources"
  >,
): HostCandidate[] {
  // The mode hint reads the RAW projection: an announcement that a URL runs
  // games is true whoever owns the source, and it only ever ADMITS a candidate.
  const announced = new Map(
    state.directorySources.map((entry) => [entry.source.url, entry]),
  );
  // The verdict reads the SHADOWING-AWARE list, because it EXCLUDES. A preset
  // or hand-added URL the directory also lists is judged at its handshake —
  // the same rule `ensureSubscriptionSocket`'s dial gate states, resolved
  // through the same single shadowing predicate.
  const owned = new Map(
    directoryLobbySources(state).map(({ entry }) => [entry.source.url, entry]),
  );
  return lobbySources(state)
    .map((source) => ({
      source,
      announced: announced.get(source.url) ?? null,
      listing: owned.get(source.url) ?? null,
    }))
    .filter(
      (candidate) =>
        candidate.source.kind === "Full" || candidate.announced?.row.mode === "Full",
    )
    .sort((a, b) => (b.source.score ?? -1) - (a.source.score ?? -1));
}

/**
 * Why this client cannot place a hosted game on `listing`, or `null` when it
 * can.
 *
 * BOTH surfaces, because hosting uses both: the lobby page opens the browse
 * socket (`ensureSubscriptionSocket`, LOBBY surface) before it hosts, and the
 * host's own socket (`openServerHostSocket` for a game, the native draft
 * adapter for a draft pod) then dials the same server on the FULL surface.
 * Neither verdict is computed here — both were produced by
 * `serverProtocolRejection` in `projectDirectoryRow` and are only read.
 */
export function hostRejection(listing: DirectorySource | null): string | null {
  if (!listing) return null;
  return listing.rejection ?? listing.fullRejection;
}

/**
 * The candidates a hosted game can be placed on now, in `candidates`' order:
 * no stored protocol verdict refuses them, and their socket is open on a
 * compatible `Full` server. Returns the same row objects it was given, so a
 * picker can test a row's membership by identity.
 */
export function selectableHostCandidates(
  candidates: readonly HostCandidate[],
  sourceStatus: MultiplayerState["sourceStatus"],
): HostCandidate[] {
  return candidates.filter((candidate) => {
    const status = sourceStatus.get(candidate.source.url);
    return hostRejection(candidate.listing) === null
      && status?.state === "open"
      && status.serverInfo?.mode === "Full"
      && isServerCompatible(status.serverInfo);
  });
}

/**
 * The dedicated server a hosted game or draft goes to by default: the anchor
 * (`hostingServer`) when it is selectable, else the best selectable
 * candidate, else `null` when no server can host. Host Game's default pick
 * and Host Draft's server.
 */
export function dedicatedHostServer(
  state: Pick<
    MultiplayerState,
    | "hostingServer"
    | "userLobbySources"
    | "sourceStatus"
    | "directorySources"
    | "disabledDirectorySources"
  >,
): string | null {
  const selectable = selectableHostCandidates(fullHostCandidates(state), state.sourceStatus);
  return selectable.find((candidate) => candidate.source.url === state.hostingServer)?.source.url
    ?? selectable[0]?.source.url
    ?? null;
}

/** The source games are hosted/registered on, as a `LobbySource`. `null` in
 * direct-codes mode. A hosting server that is not (or no longer) a browsed
 * source still resolves, as an ad-hoc origin. */
export function hostingLobbySource(
  state: Pick<
    MultiplayerState,
    | "hostingServer"
    | "userLobbySources"
    | "sourceStatus"
    | "directorySources"
    | "disabledDirectorySources"
  >,
): LobbySource | null {
  const { hostingServer } = state;
  if (hostingServer === null) return null;
  return (
    // Hosting placement over a directory-listed server is now a supported
    // choice, disclosed in the host-setup picker, so a `hostingServer` that
    // matches a listing resolves AS that listing — carrying its name, kind and
    // score — instead of falling through to `adHocLobbySource`. The dial target
    // is unchanged either way: both spellings are the same URL, and a
    // `LobbySource` is consumed as a dial target by URL. What the listing adds
    // is its label and its stored compatibility verdict, so an incompatible
    // listed server is refused before the socket rather than at the handshake.
    lobbySources(state).find((source) => source.url === hostingServer)
    ?? adHocLobbySource(hostingServer)
  );
}

/**
 * Display order for the merged multi-authority list: official sources
 * first, then by source score (undefined ranks lowest), then oldest table
 * first so the longest-waiting host is at the top.
 *
 * This is presentation of a client-side cache — the engine has no ordering
 * opinion about rows that came from different authorities.
 */
export function compareLobbyGameEntries(a: LobbyGameEntry, b: LobbyGameEntry): number {
  const officialRank = (entry: LobbyGameEntry) => (entry.source.origin === "official" ? 0 : 1);
  const byOfficial = officialRank(a) - officialRank(b);
  if (byOfficial !== 0) return byOfficial;
  const byScore = (b.source.score ?? -1) - (a.source.score ?? -1);
  if (byScore !== 0) return byScore;
  return a.game.created_at - b.game.created_at;
}

/**
 * One lobby source's long-lived, reconnecting subscription channel. Opened
 * on first multiplayer-home entry via `ensureSubscriptionSocket`, not at app
 * boot: users who never touch multiplayer don't pay for a WS. Shared between
 * the lobby subscribe path (SubscribeLobby / LobbyUpdate traffic) and the
 * P2P guest resolution and tournament RPCs aimed at that authority. The `withReconnect`
 * wrapper re-handshakes on unexpected drops; `onStateChange` drives
 * pending-RPC rejection, per-source status and re-subscribe.
 */
interface SourceChannel {
  reconnect: ReconnectHandle | null;
  /** Awaiters of the first open — resolves once the handshake lands, or with
   * `null` if the factory exhausts all retries without ever connecting. */
  firstOpen: Promise<PhaseSocket | null> | null;
  /**
   * AbortControllers for in-flight `resolveGuest` calls on this channel,
   * and for every tournament RPC issued
   * through {@link runTournamentRpc} against this authority
   * (`createTournament`, `joinTournament`, `getTournament`,
   * `startTournamentRound`, `reportMatchResult`, `dropFromTournament`,
   * `endTournament`). On the socket's `reconnecting` transition we abort every
   * pending call so the caller gets a `connection_lost` / `aborted` result
   * immediately rather than waiting for its own timeout. New calls after
   * reconnect use fresh controllers.
   */
  pendingRpcAborts: Set<AbortController>;
  sharedLookups: Map<string, ReturnType<typeof lookupJoinTargetOver>>;
  /** Per-socket detach returned by `subscribeLobbyOver`. Re-bound on
   * reconnect; `null` when no listener is attached. */
  attachDetach: (() => void) | null;
  /** Per-socket detach for this channel's ambient-frame listener. Bound and
   * dropped in lockstep with `attachDetach` — both listen on the same
   * socket and must follow it across a reconnect. */
  ambientDetach: (() => void) | null;
  /** Most recent `LobbyUpdate` snapshot from this source, used to seed new
   * subscribers and to resolve a typed code to its listing authority. */
  snapshot: LobbyGame[] | null;
  /**
   * Per-socket detach for this channel's tournament-broadcast listener, bound
   * and dropped in lockstep with {@link SourceChannel.attachDetach} — the two
   * ride the same socket and the same `SubscribeLobby` frame, so they must
   * follow a reconnect together.
   *
   * Only ever non-null on the HOSTING channel: tournaments are a single-
   * authority feature (nothing in the tournament UI names a server, and
   * `onTournamentUpdate` is keyed by code alone), so fanning two authorities'
   * lists into one subscriber set would merge unrelated tournaments and let
   * two servers' codes collide. See {@link tournamentBroadcastUrl}.
   */
  tournamentDetach: (() => void) | null;
  /**
   * Most recent `TournamentListUpdate` from this source, used to seed
   * subscribers that attach after the push has already arrived.
   *
   * A verbatim cache, never a reduction: the broker sends the whole sorted
   * list every time (`tournament_summaries()`) and there are no add/update/
   * remove delta frames, so folding anything in here would be inventing a
   * delta protocol the server does not speak. In particular
   * `onTournamentRemoved` must NOT filter this array — a removed tournament
   * stays in the cached list until the server's next `TournamentListUpdate`
   * replaces it wholesale.
   */
  tournamentSnapshot: TournamentSummary[] | null;
}

const subscriptionChannels = new Map<string, SourceChannel>();

/**
 * Registered lobby subscribers. The store multiplexes one
 * `subscribeLobbyOver` attachment per channel across all of them: the first
 * subscriber attaches on every source, subsequent subscribers are seeded
 * from each channel's cached snapshot, and only the *last* subscriber
 * leaving sends `UnsubscribeLobby`. This prevents the ref-counting bug
 * where one caller's unsubscribe would silence every other caller.
 *
 * Whether a channel keeps that attachment spans this set **and**
 * {@link tournamentSubscribers}; see {@link shouldAttachListeners}.
 */
const lobbySubscribers: Set<(games: LobbyGame[], source: LobbySource) => void> = new Set();

/**
 * A frame a subscription socket carries outside the `LobbyUpdate` family.
 * Typed as a union rather than raw wire messages so consumers never parse
 * JSON and never see a frame they don't handle. Growing this union is a
 * compile error at every consumer that closes its `kind` switch with
 * `assertNever` — today that is `LobbyView`'s `subscribeAmbientLobby`
 * handler, the sole consumer, whose `default` arm is what turns a new
 * variant into a `type-check` failure instead of a frame the view drops.
 */
export type AmbientLobbyFrame =
  | { kind: "playerCount"; count: number }
  | { kind: "passwordRequired"; gameCode: string };

/** Registered ambient-frame subscribers, multiplexed over one listener per
 * channel exactly like {@link lobbySubscribers}. */
const ambientSubscribers: Set<
  (frame: AmbientLobbyFrame, source: LobbySource) => void
> = new Set();

function channelFor(url: string): SourceChannel {
  const existing = subscriptionChannels.get(url);
  if (existing) return existing;
  const channel: SourceChannel = {
    reconnect: null,
    firstOpen: null,
    pendingRpcAborts: new Set(),
    sharedLookups: new Map(),
    attachDetach: null,
    ambientDetach: null,
    snapshot: null,
    tournamentDetach: null,
    tournamentSnapshot: null,
  };
  subscriptionChannels.set(url, channel);
  return channel;
}

/** Tear one source's channel down: abort its RPCs, stop listening, close
 * the socket and drop its status row. */
function closeChannel(set: MultiplayerSet, get: MultiplayerGet, url: string): void {
  const channel = subscriptionChannels.get(url);
  if (!channel) return;
  for (const ac of channel.pendingRpcAborts) ac.abort();
  channel.pendingRpcAborts.clear();
  channel.attachDetach?.();
  channel.attachDetach = null;
  channel.ambientDetach?.();
  channel.ambientDetach = null;
  channel.tournamentDetach?.();
  channel.tournamentDetach = null;
  channel.snapshot = null;
  channel.tournamentSnapshot = null;
  channel.firstOpen = null;
  channel.reconnect?.close();
  channel.reconnect = null;
  subscriptionChannels.delete(url);
  const status = new Map(get().sourceStatus);
  if (status.delete(url)) set({ sourceStatus: status });
}

/** Show the shared toast for a `registerHost` refusal from
 * {@link LobbyCapabilityError}. A no-op for any other rejection. */
function toastLobbyCapabilityRefusal(get: MultiplayerGet, err: unknown): void {
  if (!(err instanceof LobbyCapabilityError)) return;
  get().showToast(
    i18n.t("multiplayer:lobbyCapability.formatNeedsNewerServer", {
      needed: err.neededLobbyVersion,
    }),
  );
}

function setSourceStatus(
  set: MultiplayerSet,
  get: MultiplayerGet,
  url: string,
  status: LobbySourceStatus,
): void {
  const next = new Map(get().sourceStatus);
  next.set(url, status);
  set({ sourceStatus: next });
}

/**
 * Attach this channel's `LobbyUpdate` listener and fan its snapshots out to
 * every subscriber, tagged with the source that listed them — and, on the
 * hosting channel only, the tournament-broadcast listener that rides the same
 * frame.
 *
 * The two statements below are in this order and must stay in it.
 * `SubscribeLobby` triggers exactly one `ToSelf(TournamentListUpdate)`, there
 * is no request that re-fetches the list, and the next list push only happens
 * when some other actor mutates a tournament. `subscribeLobbyOver`'s own
 * `ws.send` is what puts `SubscribeLobby` on the wire, so the tournament
 * listener is registered BEFORE it. Binding it afterwards would happen to work
 * only by relying on an unwritten, untested fact — that a `send` cannot
 * deliver its reply within the same synchronous execution block — which a
 * future refactor could quietly invalidate. This ordering makes the invariant
 * structural instead.
 */
function attachLobbyListener(
  set: MultiplayerSet,
  get: MultiplayerGet,
  channel: SourceChannel,
  url: string,
  socket: PhaseSocket,
): void {
  if (url === tournamentBroadcastUrl(get)) {
    attachTournamentListener(set, get, channel, socket);
  }
  channel.attachDetach = subscribeLobbyOver(socket, (games) => {
    channel.snapshot = games;
    const source = lobbySources(get()).find((s) => s.url === url);
    if (!source) return;
    for (const cb of lobbySubscribers) cb(games, source);
  });
}

/**
 * The authority tournament traffic is transacted against, or `null` in
 * direct-codes mode.
 *
 * Tournaments are single-authority: a tournament lives on one broker, and
 * nothing in the tournament UI names a server — `subscribeTournaments` takes
 * no source, `onTournamentUpdate` is keyed by code alone, and the four gated
 * actions carry only a code and a token. This resolves to the HOSTING server
 * because that is where this client registers games, and because it is the
 * declared successor of the single `serverAddress` this subsystem was written
 * against (see the v5 → v6 persist migration, `migrateServerAddressToSources`).
 * Reading it through one function keeps the subscription, the RPCs and the
 * reconnect re-attach from ever disagreeing about which broker owns the
 * tournament state.
 */
function tournamentBroadcastUrl(get: MultiplayerGet): string | null {
  return get().hostingServer;
}

/** Attach the hosting channel's tournament-broadcast listener. Sends nothing
 * by design — the `SubscribeLobby` frame that provokes the first list push
 * belongs to {@link attachLobbyListener}'s `subscribeLobbyOver` call. */
function attachTournamentListener(
  set: MultiplayerSet,
  get: MultiplayerGet,
  channel: SourceChannel,
  socket: PhaseSocket,
): void {
  channel.tournamentDetach = subscribeTournamentsOver(socket, {
    onListUpdate: (tournaments) => {
      channel.tournamentSnapshot = tournaments;
      for (const h of tournamentSubscribers) h.onListUpdate?.(tournaments);
    },
    onTournamentUpdate: (code, view) => {
      for (const h of tournamentSubscribers) h.onTournamentUpdate?.(code, view);
    },
    onTournamentRemoved: (code) => {
      // The tournament is gone server-side; its tokens can never authorize
      // anything again. Dropped here because this fan-out is the one place
      // every `TournamentRemoved` arrives, and it stays attached for the whole
      // life of the channel's subscription — so the cleanup happens even when
      // no page is currently subscribed. That lifetime is also why the helper
      // must not write when it holds nothing for `code`.
      //
      // Deliberately does NOT touch `tournamentSnapshot`: that cache is a
      // verbatim copy of the server's last list push, and filtering it here
      // would invent a delta protocol the broker does not speak.
      forgetTournamentCredential(set, get, code);
      for (const h of tournamentSubscribers) h.onTournamentRemoved?.(code);
    },
  });
}

/**
 * Whether this channel should carry the multiplexed listeners — the single
 * predicate behind both attaching them and releasing them.
 *
 * Two independent grounds, because the two subscriber kinds want different
 * channels: a lobby subscriber wants every BROWSED source (a channel opened
 * only to carry a `CODE@host` RPC is never fanned out as a listing), while a
 * tournament subscriber wants the hosting authority whether or not it is
 * browsed. Gating the tournament case on `lobbySources` would leave a
 * tournament page against a hand-typed hosting server silently dead.
 *
 * The grounds are OR-ed rather than counted separately because broker-side
 * `SubscribeLobby` / `UnsubscribeLobby` are per-CONNECTION, not per-subscriber:
 * `SubscribeLobby` inserts this connection's sender into one delivery set
 * (`AddSubscriber`) and `UnsubscribeLobby` removes it (`RemoveSubscriber`), so
 * a single removal silences every stream riding this socket regardless of how
 * many subscribes preceded it. On a channel both kinds ride, the last
 * subscriber of EITHER kind is the one that may release.
 *
 * Read from set membership rather than an incremented integer on purpose:
 * `add`/`delete` are idempotent, so a double-subscribe cannot inflate the
 * count and a double-release cannot drive it negative and strand the
 * subscription. Callers (including React cleanups that may run twice) need no
 * discipline for that to hold.
 */
function shouldAttachListeners(get: MultiplayerGet, url: string): boolean {
  return (
    (lobbySubscribers.size > 0
      && lobbySources(get()).some((source) => source.url === url))
    || (tournamentSubscribers.size > 0 && url === tournamentBroadcastUrl(get))
  );
}

/**
 * Drop the multiplexed listeners from every channel that no longer has a
 * reason to carry them. Call AFTER removing the departing subscriber from its
 * set.
 *
 * Tested per channel, against the same predicate that decides whether to
 * ATTACH, rather than against a single global count. The two subscriber kinds
 * ride different channels — a lobby subscriber every browsed source, a
 * tournament subscriber only the hosting authority — so a global gate would
 * hold every source's listeners open on behalf of a tournament page that reads
 * exactly one of them, and no `UnsubscribeLobby` would reach the rest. One
 * predicate for attach and release is also what keeps the two from drifting
 * into disagreement about which channel should be listening.
 *
 * `subscribeLobbyOver`'s detach is what sends `UnsubscribeLobby`; it no-ops on
 * a socket that is no longer OPEN. Both caches are per-socket-generation, so
 * they are dropped with the listeners rather than surviving to seed a
 * subscriber that attaches after a reconnect.
 */
function releaseLobbySubscription(get: MultiplayerGet): void {
  for (const [url, channel] of subscriptionChannels) {
    if (shouldAttachListeners(get, url)) continue;
    channel.attachDetach?.();
    channel.attachDetach = null;
    channel.ambientDetach?.();
    channel.ambientDetach = null;
    channel.tournamentDetach?.();
    channel.tournamentDetach = null;
    channel.snapshot = null;
    channel.tournamentSnapshot = null;
  }
}

/** Map a raw frame to the ambient union, or `null` for anything this
 * listener does not own — `LobbyUpdate`-family frames belong to the lobby
 * listener and RPC replies to their callers. */
function parseAmbientFrame(msg: {
  type: string;
  data?: unknown;
}): AmbientLobbyFrame | null {
  switch (msg.type) {
    case "PlayerCount":
      return { kind: "playerCount", count: (msg.data as { count: number }).count };
    case "PasswordRequired":
      return {
        kind: "passwordRequired",
        gameCode: (msg.data as { game_code: string }).game_code,
      };
    default:
      return null;
  }
}

/**
 * Attach this channel's ambient-frame listener and fan its frames out to
 * every subscriber, tagged with the source they arrived on. Bound on every
 * `"open"` alongside the lobby listener, so a reconnect's brand-new socket
 * keeps both flowing — a consumer that held a socket reference itself would
 * be listening to the pre-drop socket forever.
 *
 * `PlayerCount` is recorded on the source's own status row rather than
 * fanned out as the number to store: the count is per-source state the
 * store already owns a home for, and tying it to the status row is what
 * makes "this count is live" structural — every state change rewrites the
 * row, so a count can never outlive the socket that sent it.
 */
function attachAmbientListener(
  set: MultiplayerSet,
  get: MultiplayerGet,
  channel: SourceChannel,
  url: string,
  socket: PhaseSocket,
): void {
  const listener = (event: MessageEvent) => {
    let msg: { type: string; data?: unknown };
    try {
      msg = JSON.parse(event.data as string) as { type: string; data?: unknown };
    } catch {
      return;
    }
    const frame = parseAmbientFrame(msg);
    if (!frame) return;
    if (frame.kind === "passwordRequired") {
      for (const key of channel.sharedLookups.keys()) {
        if (key.startsWith(`${frame.gameCode}\n`)) return;
      }
    }
    if (frame.kind === "playerCount") {
      const status = get().sourceStatus.get(url);
      // No status row means this channel is not tracked (closed, or never
      // opened as a browsed source); a count with no live row to sit on is
      // dropped rather than resurrecting one.
      if (status) {
        setSourceStatus(set, get, url, { ...status, playerCount: frame.count });
      }
    }
    const source = lobbySources(get()).find((s) => s.url === url);
    if (!source) return;
    for (const cb of ambientSubscribers) cb(frame, source);
  };
  socket.ws.addEventListener("message", listener);
  channel.ambientDetach = () => {
    socket.ws.removeEventListener("message", listener);
  };
}

/** Lobby row for a game/draft code, with the source that listed it, from the
 * cached channel snapshots. Sources are scanned in derived order, so a code
 * listed by two authorities resolves to the first one browsed.
 *
 * `sourceUrl` scopes the search to one authority's snapshot. `game_code` is
 * unique per authority, not across the merged list, so any caller that
 * already knows which server it is talking to (a frame that arrived on a
 * specific socket) must scope: an unscoped rescan can otherwise return a
 * colliding row listed by a different server. Unscoped stays the right call
 * for a code the user typed, which names no authority. */
export function findLobbyGameByCode(
  code: string,
  sourceUrl?: string,
): LobbyGameEntry | undefined {
  const normalized = code.trim().toUpperCase();
  const sources = lobbySources(useMultiplayerStore.getState());
  const scoped =
    sourceUrl === undefined
      ? sources
      : sources.filter((source) => source.url === sourceUrl);
  for (const source of scoped) {
    const game = subscriptionChannels
      .get(source.url)
      ?.snapshot
      ?.find((g) => g.game_code.toUpperCase() === normalized);
    if (game) return { game, source };
  }
  return undefined;
}

/**
 * Registered tournament-broadcast subscribers. Handlers rather than one
 * callback because the three broadcast streams (`TournamentListUpdate`,
 * `TournamentUpdate`, `TournamentRemoved`) are independent and a caller
 * usually renders only one of them.
 *
 * One of the two subscriber kinds that keep a channel's listeners attached —
 * see {@link shouldAttachListeners}.
 */
const tournamentSubscribers: Set<TournamentSubscriptionHandlers> = new Set();

/**
 * Drops a tournament's credentials, and genuinely no-ops when nothing is held
 * for `code` — no `set` call, therefore no `persist` write.
 *
 * The presence test reads through `get` rather than being made inside the
 * updater. Returning `{}` from a zustand updater does leave the state
 * reference unchanged (so credential consumers do not re-render), but the
 * `set` still runs and `persist` still serializes the whole partition to
 * `localStorage`. This fan-out is attached for the entire life of the shared
 * subscription and fires for every `TournamentRemoved` on the server —
 * including the overwhelming majority this browser holds no credential for —
 * so the miss path has to be free.
 */
function forgetTournamentCredential(
  set: MultiplayerSet,
  get: MultiplayerGet,
  code: string,
): void {
  if (!(code in get().tournamentCredentials)) return;
  set((state) => {
    const next = { ...state.tournamentCredentials };
    delete next[code];
    return { tournamentCredentials: next };
  });
}

/**
 * Which authority a gated tournament RPC requires. A closed union naming the
 * domain concept, not the storage field: adding a third authority later is a
 * new member plus one compile error at the switch below, not a third runner.
 */
export type TournamentRole = "organizer" | "player";

/**
 * A gated action refused by THIS STORE, before any frame existed.
 *
 * Deliberately not `reason: "rejected"`. `TournamentRpcFailureReason` is the
 * WIRE vocabulary — each of its five members documents something the transport
 * or the broker did, and `"rejected"` specifically means "the broker refused
 * this request; `message` is its text verbatim"
 * (`services/tournamentClient.ts`). A local refusal contacted no broker and
 * carries client-authored copy, so filing it under `"rejected"` would both
 * falsify that contract and leave a consumer no way to tell the two apart
 * except by matching English message text. `role` is carried so a consumer can
 * pick its copy (and later, its i18n key) from a typed field rather than from
 * the message.
 *
 * It lives here rather than as a `TournamentRpcFailureReason` member because
 * **nothing was sent** and because its sole input — `tournamentCredentials` —
 * is a map this store itself owns and mutates. That is the axis the wire union
 * actually draws: *whose fact the predicate reads*, not who evaluated it. Three
 * of that union's members are evaluated client-side too, but each reads a
 * transport- or broker-owned fact. `"unsupported"` joined it on exactly those
 * grounds — the frame goes out, and the version it reads is advertised by the
 * broker's own `ServerHello`.
 *
 * (An earlier version of this note also grounded the placement in
 * `tournamentClient.ts` being frozen by the time this store was written. That
 * ground has lapsed — the correlation fix reopened and rewrote that file — and
 * is recorded here as lapsed so a future reader does not apply it. The two
 * grounds above stand on their own.)
 */
export interface TournamentNotAuthorized {
  ok: false;
  reason: "not_authorized";
  /** The authority that was required and not held. */
  role: TournamentRole;
  /** Human-readable fallback. Phase 3/5 replace this with a `t()` lookup keyed
   *  off {@link TournamentNotAuthorized.role}; see the i18n boundary note. */
  message: string;
}

/**
 * A `CreateTournament` request refused **locally, before any frame is sent**,
 * because the tournament broker's advertised lobby protocol cannot honor a
 * capability the request needs — today, an explicit Bo1 head-to-head structure
 * against a broker below {@link MIN_LOBBY_PROTOCOL_FOR_MATCH_TYPE}, which would
 * otherwise silently run as Bo3.
 *
 * Modelled on {@link TournamentNotAuthorized}: same `{ ok: false; reason;
 * message }` skeleton so `if (!r.ok)` narrows uniformly, plus a **typed**
 * `neededLobbyVersion` the UI can read instead of parsing the English message.
 * Like `not_authorized`, it is decided from a broker-advertised fact and puts
 * nothing on the wire — never read it as "the tournament was created".
 */
export interface TournamentIncompatible {
  ok: false;
  reason: "incompatible";
  /** The lobby protocol version the requested capability requires. */
  neededLobbyVersion: number;
  /** Human-readable fallback; the UI wraps it via an i18n key. */
  message: string;
}

/**
 * What a token-gated tournament action resolves to: the wire result, widened
 * by exactly one locally-produced failure member. Every failure member keeps
 * the same `{ ok: false; reason; message }` skeleton, so `if (!r.ok)`
 * narrowing works uniformly and `r.reason === "not_authorized"` narrows
 * further to the member carrying `role`.
 */
export type GatedTournamentRpcResult<T> =
  | TournamentRpcResult<T>
  | TournamentNotAuthorized;

/**
 * Single authority for giving a tournament RPC its socket and its abort
 * registration.
 *
 * Delegates to {@link withOriginSocket}, which P2P guest resolution also uses: acquiring the channel,
 * registering an `AbortController` so a `reconnecting` transition or a
 * teardown cuts the wait short, and removing it in `finally` are exactly that
 * function's job, and a second copy is one edit away from disagreeing with it
 * about a channel's lifetime.
 *
 * The origin is {@link tournamentBroadcastUrl} — the hosting authority — for
 * every tournament RPC. `null` (direct-codes mode) is the same "no authority
 * to ask" condition a failed open is, and resolves the same way, so callers
 * keep one failure shape.
 */
async function runTournamentRpc<T>(
  set: MultiplayerSet,
  get: MultiplayerGet,
  send: (
    socket: PhaseSocket,
    signal: AbortSignal,
    origin: string,
  ) => Promise<TournamentRpcResult<T>>,
): Promise<TournamentRpcResult<T>> {
  // `url` is the broker authority captured ONCE, synchronously, at entry. It is
  // threaded to `send` as `origin` so nothing downstream re-reads the mutable
  // `hostingServer` — a host switch during socket acquisition cannot re-bind the
  // action or its renewal to a different broker than the one this socket is for.
  const url = tournamentBroadcastUrl(get);
  if (url === null) {
    return {
      ok: false,
      reason: "connection_lost",
      message: "Lobby connection unavailable. Check your server address.",
    };
  }
  return withOriginSocket(set, get, url, (socket, signal) =>
    send(socket, signal, url),
  );
}

/**
 * How long before a credential's `expires_at_ms` the client proactively rotates
 * it. Rotation MUST be driven from the client's own stored expiry and MUST land
 * while the credential is still valid: the broker refuses to renew an
 * already-expired credential (rotation extends nothing that has lapsed), and its
 * reject is a generic wire `Error` with no typed "expired" signal to react to.
 *
 * Sized against the broker's 7-day credential TTL (`TOURNAMENT_CREDENTIAL_TTL_MS`,
 * `crates/lobby-broker/src/tournament.rs`): a day of headroom means a genuinely
 * multi-day event refreshes on its organizer's next action well before the
 * window closes, while a normal same-day event — whose credential never enters
 * this margin — never spends a rotation round trip.
 *
 * Recovery does NOT depend on this margin: a lost renewal reply is recovered by
 * retrying with the same (token, nonce), which the broker replays regardless of
 * how long the organizer waited (see {@link maybeRenewNearExpiry}). The margin
 * only governs WHEN a proactive rotation is attempted, not whether a lost one
 * can be recovered.
 */
const TOURNAMENT_CREDENTIAL_RENEW_MARGIN_MS = 24 * 60 * 60 * 1000;

/**
 * The wire role (`crates/lobby-broker/src/tournament.rs::TournamentRole`) for a
 * store display role. The two spellings are wire-incompatible — the broker
 * rejects the lowercase form with a serde unknown-variant error. See
 * {@link TournamentCredentialRole}.
 */
function wireRoleFor(role: TournamentRole): TournamentCredentialRole {
  return role === "organizer" ? "Organizer" : "Player";
}

/** The stored expiry for `code`'s `role` token, or `undefined` when none is
 *  known (a pre-v6 broker minted it, or nothing is held for that authority). */
function tokenExpiryFor(
  credential: TournamentCredential | undefined,
  role: TournamentRole,
): number | undefined {
  return role === "organizer"
    ? credential?.organizerTokenExpiresAtMs
    : credential?.playerTokenExpiresAtMs;
}

/** The nonce a prior, not-yet-confirmed rotation of `code`'s `role` credential
 *  minted, or `undefined` when none is pending. Reusing it lets a retry REPLAY
 *  the committed secret instead of minting one the broker refuses. */
function pendingRotationNonceFor(
  credential: TournamentCredential | undefined,
  role: TournamentRole,
): string | undefined {
  return role === "organizer"
    ? credential?.organizerPendingRotationNonce
    : credential?.playerPendingRotationNonce;
}

/** A fresh, unguessable rotation nonce. Unguessability is what binds recovery to
 *  the initiator: a holder of a merely-superseded secret cannot present the
 *  matching nonce, so it cannot replay. */
function newRotationNonce(): string {
  return crypto.randomUUID();
}

/** Patch that records a pending rotation nonce for `role`. */
function pendingNoncePatch(
  role: TournamentRole,
  nonce: string,
): Omit<Partial<TournamentCredential>, "updatedAt"> {
  return role === "organizer"
    ? { organizerPendingRotationNonce: nonce }
    : { playerPendingRotationNonce: nonce };
}

/** Patch that adopts a freshly rotated secret + expiry for `role` and CLEARS the
 *  pending nonce (the rotation is confirmed, so a retry must not replay it). */
function adoptRotatedPatch(
  role: TournamentRole,
  token: string,
  expiresAtMs: number,
): Omit<Partial<TournamentCredential>, "updatedAt"> {
  return role === "organizer"
    ? {
        organizerToken: token,
        organizerTokenExpiresAtMs: expiresAtMs,
        organizerPendingRotationNonce: undefined,
      }
    : {
        playerToken: token,
        playerTokenExpiresAtMs: expiresAtMs,
        playerPendingRotationNonce: undefined,
      };
}

/**
 * Whether a credential should be proactively rotated now. Three conjuncts, each
 * a real boundary:
 *  - a known expiry (a pre-v6 broker minted none — nothing to rotate ahead of);
 *  - still valid (`> now`): an already-expired credential is UNRENEWABLE, so
 *    rotating it would only draw a refusal — leave it for the action itself;
 *  - within `marginMs` of lapsing: outside the margin costs a needless round trip.
 *
 * Pure and exported so the boundaries are tested directly, without a socket.
 */
export function shouldRenewCredential(
  expiresAtMs: number | undefined,
  now: number,
  marginMs: number = TOURNAMENT_CREDENTIAL_RENEW_MARGIN_MS,
): boolean {
  if (expiresAtMs === undefined) return false;
  if (expiresAtMs <= now) return false;
  return expiresAtMs - now <= marginMs;
}

/**
 * Proactive credential rotation, run once before a gated action goes out. When
 * the held `role` credential for `code` is still valid but within
 * {@link TOURNAMENT_CREDENTIAL_RENEW_MARGIN_MS} of its expiry, this rotates it
 * and returns the fresh secret; otherwise it returns `heldToken` untouched.
 *
 * **Gated on the broker's lobby protocol version.** Idempotent-replay recovery
 * only exists at or above {@link MIN_LOBBY_PROTOCOL_FOR_RECOVERABLE_ROTATION}:
 * there, a renewal reply lost after the server commits is recovered by retrying
 * with the SAME nonce (the broker replays the committed secret). Against an
 * older broker there is no replay, so proactive rotation is skipped entirely —
 * leaving the pre-rotation behavior (the credential simply lapses at its TTL)
 * rather than risking a strand on a superseded, unreplayable secret.
 *
 * Recovery, not best-effort-and-forget: the rotation mints a per-attempt nonce
 * (reusing a persisted one from a prior uncertain attempt), and on an uncertain
 * result retries with that same nonce so a lost reply is replayed rather than
 * re-minted. The nonce is persisted on the credential until a rotation confirms,
 * so even a give-up-then-later-action recovers instead of minting a fresh nonce
 * the broker would refuse against the now-superseded token. It never rotates a
 * credential with no known expiry (nothing to rotate ahead of) or one already
 * past expiry (the broker refuses it as unrenewable). `now` is injectable for
 * deterministic tests.
 *
 * Concurrent near-expiry actions on the same authority share a single rotation
 * (see {@link credentialRenewalsInFlight}), so two actions firing at once can
 * never rotate twice and strand the first on a superseded secret. That sharing
 * is scoped to the BROKER ORIGIN — an A->B host switch can never make a B action
 * await an A renewal — and the adopted result is compare-and-swapped against the
 * token this rotation started from, so a renewal that completes after a switch
 * cannot clobber the credential B has since stored under the same code.
 *
 * Exported for direct testing of the version gate, the lost-reply recovery path
 * (the composed failure the #8782 review asked be covered), and the concurrent-
 * rotation dedup — none reachable through {@link shouldRenewCredential} alone.
 */
export async function maybeRenewNearExpiry(
  set: MultiplayerSet,
  get: MultiplayerGet,
  socket: PhaseSocket,
  origin: string,
  code: string,
  role: TournamentRole,
  heldToken: string,
  signal: AbortSignal,
  now: number = Date.now(),
): Promise<string> {
  // Version gate first: without the broker's idempotent-nonce replay, a lost
  // renewal reply cannot be recovered (a retry with a superseded token is just
  // refused), so proactive rotation is only correct at or above the
  // recoverable-rotation floor. An absent version predates the floor.
  const brokerVersion = socket.serverInfo.lobbyProtocolVersion;
  if (
    brokerVersion === undefined ||
    brokerVersion < MIN_LOBBY_PROTOCOL_FOR_RECOVERABLE_ROTATION
  ) {
    return heldToken;
  }

  const expiry = tokenExpiryFor(get().tournamentCredentials[code], role);
  if (!shouldRenewCredential(expiry, now)) return heldToken;

  // Dedupe concurrent near-expiry rotations of the SAME authority. Two gated
  // actions firing at once each capture the same held token and would otherwise
  // BOTH rotate: the second's fresh secret supersedes the first's, so the first
  // action proceeds with a token that is now a mismatch and fails despite a
  // successful renewal. Sharing one in-flight renewal makes both actions settle
  // on the same surviving secret. The entry is cleared when the renewal settles
  // so a later, non-concurrent action starts fresh.
  //
  // Keyed on (BROKER ORIGIN, code, role), not just (code, role): the `origin` is
  // the broker this RPC was bound to at entry, threaded in IMMUTABLY (not re-read
  // from the mutable `hostingServer` here, which could have changed during socket
  // acquisition). Without it, an action against broker B after an A→B host switch
  // could await broker A's still-in-flight renewal and send A's bearer token to
  // B. `JSON.stringify` of the triple is the key so no origin, code, or role can
  // be spelled to collide with another triple (it escapes internal quotes).
  const key = JSON.stringify([origin, code, role]);
  const existing = credentialRenewalsInFlight.get(key);
  if (existing !== undefined) return existing;

  const inflight = performCredentialRotation(
    set,
    get,
    socket,
    code,
    role,
    heldToken,
    signal,
  );
  credentialRenewalsInFlight.set(key, inflight);
  try {
    return await inflight;
  } finally {
    if (credentialRenewalsInFlight.get(key) === inflight) {
      credentialRenewalsInFlight.delete(key);
    }
  }
}

/**
 * In-flight proactive renewals, keyed by `${code}:${role}`. The mechanism that
 * makes {@link maybeRenewNearExpiry} rotate at most once per authority even when
 * several near-expiry gated actions fire concurrently. Module-level because the
 * concurrent callers are independent action dispatches, not one shared caller.
 */
const credentialRenewalsInFlight = new Map<string, Promise<string>>();

/**
 * The actual rotation round trip behind {@link maybeRenewNearExpiry}, split out
 * so the in-flight dedup there wraps exactly one call.
 *
 * Nonce lifecycle — the heart of recoverable-yet-safe rotation. It reuses a
 * nonce persisted by a prior uncertain attempt (so a retry REPLAYS the committed
 * secret rather than minting a second one) or mints a fresh one, and persists it
 * BEFORE the attempt so a reconnect or a later action retries with the SAME
 * nonce. On an uncertain (non-aborted) result it retries once in-call with that
 * nonce, recovering a single lost reply within this action. On success it adopts
 * the fresh secret and CLEARS the pending nonce; on give-up it leaves the nonce
 * persisted and returns the held token, so the next proactive renewal recovers.
 */
async function performCredentialRotation(
  set: MultiplayerSet,
  get: MultiplayerGet,
  socket: PhaseSocket,
  code: string,
  role: TournamentRole,
  heldToken: string,
  signal: AbortSignal,
): Promise<string> {
  const existingNonce = pendingRotationNonceFor(
    get().tournamentCredentials[code],
    role,
  );
  const nonce = existingNonce ?? newRotationNonce();
  if (existingNonce === undefined) {
    // Persist the nonce before the attempt: if this call is torn down or its
    // reply is lost, the next attempt must reuse it to replay, not mint anew.
    set((state) => ({
      tournamentCredentials: rememberTournamentCredential(
        state.tournamentCredentials,
        code,
        pendingNoncePatch(role, nonce),
      ),
    }));
  }

  let result = await renewTournamentCredentialOver(
    socket,
    code,
    wireRoleFor(role),
    heldToken,
    nonce,
    { signal },
  );
  if (!result.ok && !signal.aborted) {
    // One in-call retry with the SAME nonce recovers a single lost reply: the
    // broker replays if the first attempt committed, or mints if it never
    // arrived. Skipped on abort — that is teardown, not a lost reply.
    result = await renewTournamentCredentialOver(
      socket,
      code,
      wireRoleFor(role),
      heldToken,
      nonce,
      { signal },
    );
  }
  if (!result.ok) {
    // Leave the pending nonce persisted; the next proactive renewal retries with
    // it. The held token flows through — the action may fail if it was already
    // superseded, and that next renewal recovers.
    return heldToken;
  }

  // Compare-and-swap before adopting: only overwrite the stored credential if it
  // is STILL the token this rotation started from. While the renewal was in
  // flight a host switch may have replaced the code-keyed credential with a
  // different broker's bearer (codes are only unique per broker), or a
  // concurrent path may have already rotated it. Adopting unconditionally would
  // clobber that newer authority with this (possibly other-broker) secret. The
  // returned token is still correct for THIS RPC's own socket; we simply do not
  // persist it over a credential that is no longer the one we rotated.
  const stillOurs =
    role === "organizer"
      ? get().tournamentCredentials[code]?.organizerToken === heldToken
      : get().tournamentCredentials[code]?.playerToken === heldToken;
  if (stillOurs) {
    set((state) => ({
      tournamentCredentials: rememberTournamentCredential(
        state.tournamentCredentials,
        code,
        adoptRotatedPatch(role, result.value.token, result.value.expires_at_ms),
      ),
    }));
  }
  return result.value.token;
}

/**
 * Single authority for token-gated tournament RPCs. Resolves the required
 * authority for `code` and refuses locally when it is absent — before any
 * socket is opened, so a call with no credential costs nothing and puts
 * nothing on the wire.
 *
 * Call sites never read `tournamentCredentials` themselves: a caller that
 * inspects which token an action needs is one refactor away from sending the
 * wrong tournament's token, and a caller that re-reads the map to explain a
 * failure has become a second authority that can disagree with this one (the
 * fan-out deletes entries asynchronously).
 *
 * Two distinguishable failure shapes, deliberately:
 *  - `{reason: "not_authorized", role}` — decided HERE, from this store's own
 *    map, with certainty. Nothing was sent.
 *  - any `TournamentRpcFailureReason` — decided by the transport or the
 *    broker. `"rejected"` IS now a reliable "the server refused me" signal: the
 *    four gated RPCs carry a `request_id` and settle only on a
 *    `TournamentActionRejected` echoing this caller's own correlator
 *    (`services/tournamentClient.ts`, module header part 4).
 *
 * Caution for consumers, in its corrected form: the reason a gated `{ok:false}`
 * still must not be read as "the action did not happen" is `"unsupported"`.
 * Against a broker below `MIN_LOBBY_PROTOCOL_FOR_TOURNAMENT_ACK` the frame is
 * sent and the broker very likely performs the action — this client just cannot
 * confirm it. The other four wire reasons keep their existing meanings exactly.
 * Nothing in this store mutates state on a gated failure, now as a layering
 * choice (the fan-out owns state, this function owns the call) rather than as
 * compensation for a signal that could not be trusted.
 */
async function runGatedTournamentRpc<T>(
  set: MultiplayerSet,
  get: MultiplayerGet,
  code: string,
  role: TournamentRole,
  send: (
    socket: PhaseSocket,
    token: string,
    signal: AbortSignal,
  ) => Promise<TournamentRpcResult<T>>,
): Promise<GatedTournamentRpcResult<T>> {
  // The broker authority this RPC will run against, captured synchronously here
  // (same tick `runTournamentRpc` will re-derive its socket url from), so the
  // credential check below and the socket acquisition agree on one origin.
  const rpcOrigin = tournamentBroadcastUrl(get);
  const held = get().tournamentCredentials[code];
  let token: string | undefined;
  let tokenOrigin: string | undefined;
  switch (role) {
    case "organizer":
      token = held?.organizerToken;
      tokenOrigin = held?.organizerOrigin;
      break;
    case "player":
      token = held?.playerToken;
      tokenOrigin = held?.playerOrigin;
      break;
  }
  if (token === undefined) {
    return {
      ok: false,
      reason: "not_authorized",
      role,
      message:
        role === "organizer"
          ? "You are not the organizer of this tournament."
          : "You are not entered in this tournament.",
    };
  }
  // Origin binding, PER ROLE and FAIL-CLOSED: a bearer minted against a DIFFERENT
  // broker must never be sent to this one (codes are only unique per broker, so
  // an A→B host switch could otherwise send A's token to B). The role's origin
  // must be present AND equal this RPC's origin, or nothing goes on the wire — an
  // origin-less token (a legacy blob that escaped the load-time drop) is refused,
  // not trusted. Skipped only when there is no origin to run against (`null`,
  // direct-codes mode), where `runTournamentRpc` returns `connection_lost`.
  if (rpcOrigin !== null && tokenOrigin !== rpcOrigin) {
    return {
      ok: false,
      reason: "not_authorized",
      role,
      message:
        "This credential was issued by a different server. Reconnect to that server to act on this tournament.",
    };
  }
  const heldToken = token;
  return runTournamentRpc(set, get, async (socket, signal, origin) => {
    // Proactive rotation before the action: a credential nearing its expiry is
    // refreshed while still valid, since an expired one cannot be renewed. A
    // fresh credential (or a broker below the recoverable-rotation floor) falls
    // straight through — `maybeRenewNearExpiry` returns the held token with no
    // round trip. `origin` is the immutable broker authority threaded from
    // `runTournamentRpc`, so the renewal binds to the same broker the action does.
    const freshToken = await maybeRenewNearExpiry(
      set,
      get,
      socket,
      origin,
      code,
      role,
      heldToken,
      signal,
    );
    return send(socket, freshToken, signal);
  });
}

export interface AiSeatConfig {
  seatIndex: number;
  difficulty: string;
  deckName: string | null;
  deck?: DeckChoice;
  /** The seat's deck selection: an AI deck catalog id, or the Random sentinel
   *  (which stays Random even after `deck` is resolved). Used by the host form and
   *  the all-AI local start and host lobby picker; it is never sent on the wire — `deck` carries
   *  the concrete decklist. */
  deckId?: AiDeckSelection;
}

/** The host's deck as handed off: every `DeckData` list the engine accepts. */
export type HostingDeck = DeckListData;

/** Persisted snapshot of the host-setup form so the lobby remembers the
 *  player's last choices across sessions instead of resetting to defaults.
 *  Deliberately excludes per-match / sensitive fields (room name, password):
 *  those are re-entered each time the player hosts. */
export interface RememberedHostConfig {
  format: GameFormat;
  formatConfig: FormatConfig;
  /**
   * WHICH saved custom-format definition `format` refers to, or `null` for a
   * built-in format.
   *
   * Not redundant with `format`/`formatConfig.custom_rules.id`: every Axis-A
   * lobby save carries the engine's reserved sentinel
   * `LOBBY_SAVE_CUSTOM_FORMAT_ID` (`CustomFormatId(0)`) by design, so the
   * engine id is `0` — and the format string `"Custom:0"` — for ALL of them and
   * can never distinguish two saved formats from each other. Only the
   * client-generated id from `services/customFormats.ts` can.
   */
  savedCustomFormatId: string | null;
  playerCount: number;
  matchType: MatchType;
  /** CR 732.2a: combo (infinite-loop) detector opt-in, chosen at match creation. */
  loopDetection: LoopDetectionMode;
  isPublic: boolean;
  startWhenFull: boolean;
  ranked: boolean;
  /** AI seat layout (seat index + difficulty). Deck choices are resolved fresh
   *  from the catalog at host time, so only the picker-level config persists. */
  aiSeats: AiSeatConfig[];
}

export interface HostingSettings {
  displayName: string;
  public: boolean;
  password: string;
  timerSeconds: number | null;
  formatConfig: FormatConfig;
  matchType: MatchType;
  /** CR 732.2a: combo (infinite-loop) detector opt-in, chosen at match creation. */
  loopDetection: LoopDetectionMode;
  aiSeats: AiSeatConfig[];
  localSleeves?: GameSleeveBindings;
  startWhenFull: boolean;
  /** Optional per-match label shown in the lobby, distinct from `displayName`
   * (the player's global identity). `null` means "use the player's name". */
  roomName: string | null;
  /** Enable ranked rating updates for the room. */
  ranked: boolean;
  /** Pre-minted `[A-Z0-9]{6}` game code from a Discord link. Absent → the
   *  broker/server mints one. */
  requestedCode?: string;
  /** The host's pile for a `HostPile` format; absent = the default pile. */
  pile?: PileSource;
}

/** The host room's locked format and device-local sleeve selections. */
export type HostSession = WsHostSessionData;

/** Single toast entry keyed by caller.
 *
 * `expiresAt` is always set (absolute wall-clock ms) — both plain and
 * countdown toasts auto-dismiss by comparing `expiresAt <= Date.now()`,
 * which is immune to Map-mutation re-renders that would otherwise reset a
 * relative `setTimeout`. Plain toasts use a fixed 5s window; countdown
 * toasts use `countdownSeconds` from the caller.
 *
 * `showCountdown` controls the "Ns to forfeit" suffix in the UI, keeping
 * the visual treatment (amber banner at top vs. red at bottom) orthogonal
 * to the dismissal mechanism.
 */
export interface Toast {
  message: string;
  expiresAt: number;
  showCountdown: boolean;
}

/** Default auto-dismiss window for plain toasts. */
const PLAIN_TOAST_DURATION_MS = 5000;

/** Stable key for opponent-disconnect toasts so multiple concurrent
 * disconnects in a 3+ player game stack instead of stomping each other. */
export function playerToastKey(playerId: number): string {
  return `player:${playerId}`;
}

/** Default slot for toasts that don't care about coexisting with others
 * (generic errors, own-reconnect banners). Matches the pre-map single-slot
 * behavior: repeated generic toasts replace each other. */
const GENERIC_TOAST_KEY = "generic";

interface MultiplayerState {
  playerId: string;
  displayName: string;
  /**
   * Preferred lobby authority for direct-code lookup and custom P2P brokering.
   * A Full authority does not replace the official P2P broker. Dedicated games
   * choose their own endpoint per session; browsing subscribes to all sources.
   * `null` is a legacy direct-code preference migrated by MultiplayerPage.
   * Non-null URLs are validated by the setter and persistence boundary.
   */
  hostingServer: string | null;
  /**
   * The connection mode the player chose on Host Game, or `null` when they
   * have never chosen one. PERSISTED, so the choice survives a reload and the
   * ordinary lobby → game → lobby round trip.
   *
   * `null` is the load-bearing "absent" sentinel: `MultiplayerPage` falls back
   * to deriving the mode from {@link MultiplayerState.hostingServer} only
   * while this is `null`. A non-null initial would make "never chosen"
   * indistinguishable from "chose server" and destroy that preference. The
   * page also converts a legacy `null` anchor — the old "None (P2P only)"
   * pick — into an explicit `"p2p"` here as it seeds an anchor, so that
   * preference outlives the derivation it used to depend on.
   */
  connectionMode: ConnectionMode | null;
  /** Hand-added lobby authorities. Persisted; built-in presets are derived
   * per session by {@link lobbySources} and are never stored here. */
  userLobbySources: LobbySource[];
  /** Directory-listed authorities, as projected by
   * `services/serverDirectory.ts`. Rebuilt each session and never persisted; a
   * failed refresh leaves the last good list in place, which IS the last-good
   * fallback. */
  directorySources: DirectorySource[];
  /** When the last directory read completed (any HTTP status), or `null` when
   * none has. Owned here rather than in the service so tests reset it with the
   * same `setState` they reset every other store field with. */
  directoryFetchedAtMs: number | null;
  /** Directory sources the player switched off, by client-canonical URL.
   * PERSISTED: a disable is a preference, and it deliberately outlives the
   * entry vanishing from the directory and coming back. */
  disabledDirectorySources: string[];
  /** Per-source connection state, keyed by source URL. Ephemeral. */
  sourceStatus: Map<string, LobbySourceStatus>;
  connectionStatus: ConnectionStatus;
  activePlayerId: PlayerId | null;
  opponentDisplayName: string | null;
  /** Keyed toast stack. Iteration order = insertion order (Map guarantee),
   * so the UI renders them top-down in the order they were raised. */
  toasts: Map<string, Toast>;
  formatConfig: FormatConfig | null;
  /** Last host-setup form choices, persisted across sessions. `null` until the
   *  player has hosted at least once. See {@link RememberedHostConfig}. */
  lastHostConfig: RememberedHostConfig | null;
  /** The last "List in lobby" choice submitted from pod setup; `null` until
   *  one is made. */
  lastPodListingPublic: boolean | null;
  /**
   * Tournament code → bearer credentials this browser holds. Persisted:
   * `organizer_token` and `player_token` are minted once in a point reply and
   * never re-sent, so losing them is unrecoverable. A plain object, not a
   * `Map` — `partialize` runs through JSON, where a `Map` serializes to `{}`.
   * Bounded by {@link MAX_TOURNAMENT_CREDENTIALS}; entries are dropped on
   * `TournamentRemoved`.
   */
  tournamentCredentials: Record<string, TournamentCredential>;
  playerSlots: PlayerSlot[];
  spectators: string[];
  isSpectator: boolean;
  // PlayerId → display name, captured from playerSlots at game start (ephemeral — not persisted)
  playerNames: Map<number, string>;
  // PlayerId → semantic avatar identity (ephemeral — assigned at game start)
  playerAvatars: Map<number, PlayerAvatarIdentity>;
  compatibilityPlayerCount: number | null;
  // Per-player connection tracking (ephemeral — not persisted)
  disconnectedPlayers: Set<number>;
  // Action round-trip tracking (ephemeral — not persisted)
  actionPending: boolean;
  latencyMs: number | null;
  /** The server applied a state it could not send; shown until a state arrives. */
  stateWithheld: StateWithheldNotice | null;
  playerLatencies: Record<number, number | null>;
  // Hosting session (ephemeral — not persisted)
  hostGameCode: string | null;
  hostIsPublic: boolean;
  hostingStatus: HostingStatus;
  hostSession: HostSession | null;
  pendingGameRoute: string | null;
  // Server identity from the most recent ServerHello (ephemeral — not persisted).
  // null before the first hello; updated when the hosting WS or the game WS
  // completes its handshake.
  serverInfo: ServerInfo | null;
}

interface MultiplayerActions {
  setDisplayName: (name: string) => void;
  /** Choose the hosting/registration server, or `null` for direct codes.
   * Invalid URLs are ignored. Refreshes the global `serverInfo` from the
   * new target's live socket, if it has one. */
  setHostingServer: (url: string | null) => void;
  /** Record the player's explicit connection-mode choice. The single writer of
   * {@link MultiplayerState.connectionMode}; there is deliberately no action
   * that restores the `null` "never chosen" sentinel. */
  setConnectionMode: (mode: ConnectionMode) => void;
  /** Add a hand-added lobby source. Refuses malformed URLs, URLs already
   * derived as a source (presets included) and adds past the cap. */
  addUserLobbySource: (url: string) => AddLobbySourceResult;
  /** Remove a hand-added lobby source and close its channel. */
  removeUserLobbySource: (url: string) => void;
  /** Switch one directory listing on or off for this player. Disabling drops it
   * from the dialed set and tears its channel down; it does NOT delete the
   * listing, which the picker keeps showing so it can be switched back on. */
  setDirectorySourceEnabled: (url: string, enabled: boolean) => void;
  setConnectionStatus: (status: ConnectionStatus) => void;
  setActivePlayerId: (id: PlayerId | null) => void;
  setOpponentDisplayName: (name: string | null) => void;
  /**
   * Show a transient toast. When `opts.countdownSeconds` is provided, the
   * toast renders a live countdown and persists until it reaches zero or
   * is explicitly cleared; otherwise it auto-dismisses after 5 seconds.
   * `opts.key` lets concurrent toasts coexist (e.g. `playerToastKey(pid)`);
   * omitted keys all share the "generic" slot (old behavior).
   */
  showToast: (
    message: string,
    opts?: { countdownSeconds?: number; key?: string },
  ) => void;
  /** Clear one toast. No key → clear the generic slot only. */
  clearToast: (key?: string) => void;
  /** Clear only player-disconnect toasts (`player:*` keys). Leaves generic
   * toasts like connection errors intact. Use on `gameResumed`. */
  clearPlayerToasts: () => void;
  /** Clear every toast. Rarely needed — prefer `clearPlayerToasts()` or
   * keyed `clearToast()`. Retained for full-reset paths. */
  clearAllToasts: () => void;
  setFormatConfig: (config: FormatConfig | null) => void;
  setCompatibilityPlayerCount: (count: number | null) => void;
  rememberHostConfig: (config: RememberedHostConfig) => void;
  clearRememberedHostConfig: () => void;
  rememberPodListingPublic: (isPublic: boolean) => void;
  setPlayerSlots: (slots: PlayerSlot[]) => void;
  setSpectators: (names: string[]) => void;
  setIsSpectator: (value: boolean) => void;
  setPlayerDisconnected: (playerId: number) => void;
  setPlayerReconnected: (playerId: number) => void;
  setActionPending: (pending: boolean) => void;
  setLatency: (ms: number | null) => void;
  setStateWithheld: (notice: StateWithheldNotice | null) => void;
  // Hosting session actions
  /** `serverUrl` is the server THIS game is hosted on, chosen at host-setup
   *  submit. It is deliberately not `hostingServer`: that field is the P2P /
   *  browsing anchor and choosing a game server for one match must not move
   *  it. */
  startHosting: (settings: HostingSettings, deck: HostingDeck, serverUrl: string) => void;
  resumeServerHosting: () => boolean;
  cancelHosting: () => void;
  clearPendingGameRoute: () => void;
  setServerInfo: (info: ServerInfo | null) => void;
  openBroker: (
    req: RegisterHostRequest,
    signal?: AbortSignal,
  ) => Promise<{ broker: BrokerClient; gameCode: string } | null>;
  /** Closes `broker`, and clears the active slot only if it holds that broker. */
  closeBroker: (broker: BrokerClient) => void;
  getBroker: () => { broker: BrokerClient; gameCode: string } | null;
  startP2PHostingSession: (
    settings: HostingSettings,
    deck: HostingDeck,
    // The probed broker for this attempt; null explicitly opts out of the lobby.
    opts: { brokerUrl: string | null; roomName?: string | null },
  ) => Promise<boolean>;
  /**
   * Transfers the pre-game host adapter to the matching game route. Once
   * claimed, the game provider is its sole owner and lobby cleanup cannot
   * later leave a disposed adapter available for a remount.
   */
  takeActiveP2PHost: (gameId: string) => P2PHostAdapter | null;
  seatMutate: (mutation: SeatMutation) => void;
  /** Awaits P2P work; server sends are fire-and-forget. Deck selections pass
   * hashes or an empty list and an optional local catalog ID. Edits that
   * reuse the deck omit both arguments. */
  seatMutateAsync: (mutation: SeatMutation, localSleeve?: readonly string[], deckId?: string) => Promise<void>;
  /** Remove open seats, then start — mutations run in order (fixes Start-now races). */
  startLobbyWithCurrentPlayers: () => Promise<void>;
  /**
   * Lazily open one source's long-lived subscription socket and return the
   * `PhaseSocket`. Idempotent per URL: a second call while that channel's
   * open is in flight returns the same promise. Resolves `null` if the URL
   * is invalid or the handshake fails so callers can fall back rather than
   * crash.
   */
  ensureSubscriptionSocket: (url: string) => Promise<PhaseSocket | null>;
  /**
   * Choose and probe the broker a P2P registration uses. Preserve a custom
   * broker anchor; the official broker is the fallback. Unknown custom
   * endpoints are probed before deciding.
   */
  resolveP2PBroker: (anchor: string | null) => Promise<{ url: string; socket: PhaseSocket | null }>;
  /** Close and discard every source's subscription socket. Called on store
   * teardown. */
  closeSubscriptionSocket: () => void;
  /**
   * Send `JoinGameWithPassword` to `origin` and return a discriminated
   * `ResolveResult`. Opens that source's socket lazily if it's not yet
   * alive. Does NOT navigate — the caller inspects the result and handles
   * password retry, build mismatch, etc. before navigation.
   */
  resolveGuest: (
    code: string,
    origin: LobbySource,
    password?: string,
  ) => Promise<ResolveResult>;
  /**
   * Read-only typed-code lookup against `origin`. Returns format/routing
   * metadata without consuming a seat.
   */
  lookupJoinTarget: (
    code: string,
    origin: LobbySource,
    password?: string,
    opts?: { signal?: AbortSignal },
  ) => Promise<LookupJoinTargetResult>;
  /**
   * Subscribe to lobby-list updates across every enabled source. `onUpdate`
   * fires once per source per snapshot, tagged with the source that listed
   * the rows, so a degraded source never blocks the others. Returns a
   * cleanup function that detaches listeners and sends `UnsubscribeLobby`,
   * or `null` when *every* source failed to open so the caller can render
   * a fallback.
   */
  subscribeLobby: (
    onUpdate: (games: LobbyGame[], source: LobbySource) => void,
  ) => Promise<(() => void) | null>;
  /**
   * Subscribe to tournament broadcasts over the shared subscription socket.
   * Returns a detach function, or `null` when the socket could not be opened.
   *
   * Shares ONE `SubscribeLobby` reference count with {@link subscribeLobby}:
   * the first subscriber of either kind sends the frame and only the last one
   * of either kind sends `UnsubscribeLobby`. Callers should not await the
   * result before their cleanup can run — follow `LobbyView.tsx`'s
   * `if (cancelled) { detach?.(); return; }` idiom.
   */
  subscribeTournaments: (
    handlers: TournamentSubscriptionHandlers,
  ) => Promise<(() => void) | null>;
  /** Create a tournament and remember its organizer token. */
  createTournament: (
    req: CreateTournamentRequest,
  ) => Promise<
    TournamentRpcResult<TournamentCreatedReply> | TournamentIncompatible
  >;
  /** Join a tournament and remember its player token and player key. */
  joinTournament: (
    code: string,
    displayName?: string,
  ) => Promise<TournamentRpcResult<TournamentJoinedReply>>;
  /** Fetch one tournament's current view. Ungated — codes are public. */
  getTournament: (
    code: string,
  ) => Promise<TournamentRpcResult<TournamentUpdateReply>>;
  /**
   * Organizer-gated. When no organizer token is held for `code` this resolves
   * `{ok:false, reason:"not_authorized", role:"organizer"}` locally, with no
   * wire traffic — a shape distinct from every `TournamentRpcFailureReason`,
   * so a consumer can pick "you are not the organizer" copy without inspecting
   * `message`.
   */
  startTournamentRound: (
    code: string,
  ) => Promise<GatedTournamentRpcResult<TournamentUpdateReply>>;
  /** Organizer-gated, same local-refusal contract. */
  endTournament: (
    code: string,
  ) => Promise<GatedTournamentRpcResult<TournamentUpdateReply>>;
  /** Player-gated; local refusal carries `role: "player"`. */
  reportMatchResult: (
    code: string,
    pairingId: PairingId,
    outcome: PodOutcome,
  ) => Promise<GatedTournamentRpcResult<TournamentUpdateReply>>;
  /** Player-gated, same local-refusal contract. */
  dropFromTournament: (
    code: string,
  ) => Promise<GatedTournamentRpcResult<TournamentUpdateReply>>;
  /**
   * Subscribe to the ambient frames every source's subscription socket
   * carries beside its listings, tagged with the source they arrived on.
   * Synchronous and dial-free: it rides the channels `subscribeLobby`
   * opens, and each channel re-attaches its listener on every reconnect, so
   * a subscriber keeps receiving frames across a flap without ever holding
   * a socket reference. Player counts are recorded on `sourceStatus` as
   * well as fanned out — read them from there.
   *
   * Delivery is coupled to `subscribeLobby`, not to this registration: the
   * per-channel ambient listeners attach only once a lobby subscriber is
   * registered and are dropped when the *last* one leaves. So a caller that
   * registers here without a live `subscribeLobby` subscription receives
   * nothing — silently, with no error and no dial of its own; this action
   * never opens a channel on its own behalf. Detaching is still required in
   * that case: an un-detached callback would start receiving frames again
   * the moment some other consumer's `subscribeLobby` re-attaches the
   * listeners.
   */
  subscribeAmbientLobby: (
    onFrame: (frame: AmbientLobbyFrame, source: LobbySource) => void,
  ) => () => void;
}

function disposeActiveP2PHost(): void {
  if (activeP2PHostAdapter) {
    activeP2PHostAdapter.dispose();
    activeP2PHostAdapter = null;
    activeP2PHostGameId = null;
  }
}

function closeHostWebSocket(): void {
  serverHostAttempt += 1;
  if (hostReconnectTimer) {
    clearTimeout(hostReconnectTimer);
    hostReconnectTimer = null;
  }
  if (hostPingStop) {
    hostPingStop();
    hostPingStop = null;
  }
  if (hostSocket) {
    stopSeatRemovalRecovery(hostSocket);
    hostSocket.ws.close();
    hostSocket = null;
  }
}

const ABANDON_CLOSE_TIMEOUT_MS = 5_000;

// Closing a LAN bridge drops frames it has not yet written, so wait for the server's reply.
function abandonThenClose(ws: PhaseSocketTransport): void {
  const close = () => {
    clearTimeout(timer);
    ws.close();
  };
  const timer = setTimeout(close, ABANDON_CLOSE_TIMEOUT_MS);
  ws.onerror = null;
  ws.onclose = null;
  ws.onmessage = (event) => {
    if ((JSON.parse(event.data) as { type: string }).type === "GameAbandoned") close();
  };
  ws.send(JSON.stringify({ type: "AbandonGame" }));
}

function activeServerHostingSocket(get: () => MultiplayerState): ServerHostSocket | null {
  if (hostSocket) {
    if (hostSocket.ws.readyState !== WebSocket.OPEN) {
      throw new Error("Host connection is not active.");
    }
    return hostSocket;
  }
  if (
    get().hostingStatus === "waiting" &&
    get().hostGameCode != null &&
    !activeP2PHostAdapter
  ) {
    throw new Error("Host connection is not active.");
  }
  return null;
}

function hostedAiDeckKey(deck: DeckChoice): string | undefined {
  if (deck.type !== "DeckList") return;
  return JSON.stringify([deckListIdentityKey(deck.data), deck.data.sleeve?.pattern, deck.data.sleeve?.color]);
}

function pendingHostedSlotValues(pendingFrom: string | readonly string[] | undefined): readonly string[] {
  return typeof pendingFrom === "string" ? [pendingFrom] : pendingFrom ?? [];
}

function recordHostedAiSleeve(
  room: HostSession, seat: number, deck: DeckChoice, hashes: readonly string[], prior?: HostedSlot, deckId?: string,
): void {
  const identityKey = hostedAiDeckKey(deck) ?? "Ai";
  const previous = room.aiSleeves?.[seat];
  const pendingFrom = [...pendingHostedSlotValues(previous?.pendingFrom)];
  const published = prior && hostedSlotValue(prior);
  if (!pendingFrom.length && published !== undefined && published !== identityKey) {
    pendingFrom.push(published);
  }
  if (previous && previous.identityKey !== identityKey && previous.identityKey !== published) {
    pendingFrom.push(previous.identityKey);
  }
  // A hashless submission can still publish before the next deck selection.
  (room.aiSleeves ??= {})[seat] = {
    identityKey,
    hashes: deck.type === "DeckList" && deck.data.sleeve ? hashes : [],
    ...(deckId && deckId !== AI_DECK_RANDOM && { deckId }),
    ...(pendingFrom.length && { pendingFrom }),
  };
}

function captureHostSession(settings: HostingSettings, aiSeats: AiSeatConfig[]): HostSession {
  const ownSleeve = settings.localSleeves?.[0];
  const room: HostSession = {
    formatConfig: settings.formatConfig,
    timerSeconds: settings.timerSeconds,
    matchType: settings.matchType,
    ...(ownSleeve?.length && { localSleeves: { 0: ownSleeve } }),
  };
  for (const seat of aiSeats) {
    recordHostedAiSleeve(room, seat.seatIndex, seat.deck ?? aiSeatDeckChoice(seat.deckName),
      settings.localSleeves?.[seat.seatIndex] ?? [], undefined, seat.deckId);
  }
  return room;
}

type HostedSlot = Pick<PlayerSlot, "playerId" | "kind">;

function hostedSlotDeckKey({ kind }: HostedSlot): string | undefined {
  return kind.type === "Ai" ? hostedAiDeckKey(kind.data.deck) : undefined;
}

function hostedSlotValue(slot: HostedSlot): string {
  return hostedSlotDeckKey(slot) ?? slot.kind.type;
}

export function hostedAiDeckSelection(room: HostSession | null, slot: PlayerSlot): string | undefined {
  const binding = room?.aiSleeves?.[slot.playerId];
  if (slot.kind.type === "Ai" && binding?.identityKey === hostedSlotValue(slot)) return binding.deckId;
}

function discardUncertainHostedAiSleeves(room: HostSession, removals: readonly number[]): void {
  const firstUncertainSeat = Math.min(...removals);
  for (const seat of Object.keys(room.aiSleeves ?? {})) {
    if (Number(seat) >= firstUncertainSeat) delete room.aiSleeves?.[Number(seat)];
  }
}

function reconcileHostedAiSleeves(
  room: HostSession | null, slots: readonly HostedSlot[], prior: readonly HostedSlot[] = [], reconnecting?: boolean,
): boolean {
  if (!room || !slots.length) return false;
  const oldSize = room.sleeveLayoutSize;
  room.sleeveLayoutSize = slots.length;
  const shrink = Math.max(0, (oldSize ?? slots.length) - slots.length);
  const pending = room.sleeveRemovals;
  if (reconnecting && shrink > 0 && pending && shrink < pending.length) {
    // A partial shrink cannot identify which pending removals took effect.
    // A shrink larger than the pending count is handled below.
    discardUncertainHostedAiSleeves(room, pending);
  }
  // A shrink confirms a removal. Its submitted index distinguishes adjacent
  // identical AI decks, whose public slots alone cannot identify the survivor.
  const removals = pending?.splice(0, shrink) ?? [];
  if (!room.aiSleeves) return removals.length > 0;

  let previous = room.aiSleeves;
  for (const removed of removals) {
    const shifted: HostedAiSleeveBindings = {};
    for (const [seat, binding] of Object.entries(previous)) {
      const index = Number(seat);
      if (index !== removed) shifted[index > removed ? index - 1 : index] = binding;
    }
    previous = shifted;
  }

  const published = [...slots].sort((a, b) => a.playerId - b.playerId);
  const next: HostedAiSleeveBindings = {};
  if (shrink > removals.length) {
    if (removals.length === 0 && prior.length === oldSize) {
      // Equal-sized groups of identical decks preserve their relative order.
      // With fewer copies, the snapshot cannot identify which one survived.
      for (const key of new Set(published.map(hostedSlotDeckKey))) {
        if (key === undefined) continue;
        const before = prior.filter((slot) => hostedSlotDeckKey(slot) === key)
          .sort((a, b) => a.playerId - b.playerId);
        const after = published.filter((slot) => hostedSlotDeckKey(slot) === key);
        if (before.length !== after.length) continue;
        before.forEach((slot, index) => {
          const binding = previous[slot.playerId];
          if (binding?.identityKey === key && binding.pendingFrom === undefined
            && (binding.hashes.length || binding.deckId)) {
            next[after[index].playerId] = binding;
          }
        });
      }
    }
  } else {
    for (const slot of published) {
      const seat = slot.playerId;
      const binding = previous[seat];
      if (!binding) continue;
      const value = hostedSlotValue(slot);
      const pending = pendingHostedSlotValues(binding.pendingFrom);
      const earlier = pending.indexOf(value);
      if (earlier >= 0) {
        // Keep the last observed value for subsequent snapshots of the same deck.
        next[seat] = earlier === 0 ? binding : { ...binding, pendingFrom: pending.slice(earlier) };
      } else if (binding.identityKey === value && (binding.hashes.length || binding.deckId)) {
        const { pendingFrom, ...confirmed } = binding;
        next[seat] = pendingFrom === undefined ? binding : confirmed;
      }
    }
  }
  const changed = oldSize !== slots.length
    || Object.keys(next).length !== Object.keys(room.aiSleeves).length
    || Object.entries(next).some(([seat, binding]) => room.aiSleeves?.[Number(seat)] !== binding);
  room.aiSleeves = next;
  return changed;
}

function bindHostedGameSleeves(
  gameId: string, room: HostSession | null, slots: readonly HostedSlot[] | undefined,
): void {
  if (!room?.localSleeves && !room?.aiSleeves) return;
  const bindings: GameSleeveBindings = { 0: room.localSleeves?.[0] };
  if (slots) {
    reconcileHostedAiSleeves(room, slots);
    for (const slot of slots) {
      const binding = room.aiSleeves?.[slot.playerId];
      if (binding?.hashes.length && binding.identityKey === hostedSlotDeckKey(slot)) {
        bindings[slot.playerId] = binding.hashes;
      }
    }
  } else if (!room.sleeveRemovals?.length) {
    // A started-game reconnect skips the snapshot that would confirm seat indices.
    for (const [seat, binding] of Object.entries(room.aiSleeves ?? {})) {
      if (binding?.hashes.length && binding.pendingFrom === undefined) bindings[Number(seat)] = binding.hashes;
    }
  }
  activateGameSleeve(gameId, bindings);
}

function publishP2PHostSlots(
  adapter: P2PHostAdapter, set: (partial: Partial<MultiplayerState>) => void,
): void {
  const { hostSession, playerSlots } = useMultiplayerStore.getState();
  const slots = adapter.getPlayerSlots();
  reconcileHostedAiSleeves(hostSession, slots, playerSlots);
  set({ playerSlots: slots });
}

function requirePublishedServerSeats(room: HostSession | null): void {
  if (hostSocket && room?.sleeveRemovals?.length) {
    throw new Error(i18n.t("common:hostControl.seatRemovalPending"));
  }
}

const SEAT_REMOVAL_TIMEOUT_MS = 10_000;

function stopSeatRemovalRecovery(held: ServerHostSocket): void {
  clearTimeout(held.seatRemovalTimer);
  delete held.seatRemovalTimer;
  delete held.refreshingSeatLayout;
}

function scheduleSeatRemovalRecovery(
  held: ServerHostSocket, room: HostSession, set: MultiplayerSet, get: MultiplayerGet,
): void {
  if (held.seatRemovalTimer !== undefined || held.refreshingSeatLayout) return;
  held.seatRemovalTimer = setTimeout(() => {
    delete held.seatRemovalTimer;
    if (hostSocket !== held || get().hostSession !== room || held.ws.readyState !== WebSocket.OPEN) return;
    const { session } = held;
    const pending = room.sleeveRemovals;
    if (!session || !pending?.length) return;

    // A snapshot can establish the current layout but may not tell us which
    // identical seats survived a batch of removals with missing responses.
    discardUncertainHostedAiSleeves(room, pending);

    held.refreshingSeatLayout = true;
    saveWsSession({ ...session, hostSession: room }, session);
    // On the current socket, Reconnect runs after earlier seat mutations
    // and publishes GameCreated followed by the authoritative slots.
    held.ws.send(JSON.stringify({
      type: "Reconnect",
      data: {
        game_code: session.gameCode,
        player_token: session.playerToken,
        full_key: session.fullKey,
      },
    }));
    set({ hostSession: room });
  }, SEAT_REMOVAL_TIMEOUT_MS);
}

async function runHostedSeatMutation(
  mutation: SeatMutation, set: MultiplayerSet, get: MultiplayerGet, localSleeve?: readonly string[], deckId?: string,
): Promise<void> {
  const { hostSession: room, playerSlots } = get();
  const serverSocket = activeServerHostingSocket(get);
  if (serverSocket) {
    serverSocket.ws.send(JSON.stringify({
      type: "SeatMutate",
      data: { mutation },
    }));
  }

  const removal = mutation.type === "Remove" ? mutation.data.seatIndex : undefined;
  if (room) {
    const projectedSize = (room.sleeveLayoutSize ?? playerSlots.length)
      - (room.sleeveRemovals?.length ?? 0);
    if (removal !== undefined && removal > 0 && removal < projectedSize) {
      (room.sleeveRemovals ??= []).push(removal);
      if (serverSocket) scheduleSeatRemovalRecovery(serverSocket, room, set, get);
    }
    // Deck selections supply hashes or an empty list. Difficulty edits omit them.
    if (localSleeve !== undefined && mutation.type === "SetKind" && mutation.data.kind.type === "Ai") {
      recordHostedAiSleeve(room, mutation.data.seatIndex, mutation.data.kind.data.deck, localSleeve,
        playerSlots.find((slot) => slot.playerId === mutation.data.seatIndex), deckId);
    }
    const session = serverSocket?.session;
    if (session && (removal !== undefined || localSleeve !== undefined)) {
      saveWsSession({ ...session, hostSession: room }, session);
      // Local-only changes can leave the published slot values identical.
      set({ hostSession: room });
    }
  }

  if (!serverSocket) {
    try {
      await runP2PSeatMutation(mutation, set);
    } catch (error) {
      if (removal !== undefined) {
        const pending = room?.sleeveRemovals;
        const index = pending?.indexOf(removal) ?? -1;
        if (index !== -1) pending?.splice(index, 1);
      }
      throw error;
    }
  }
}

async function runP2PSeatMutation(
  mutation: SeatMutation,
  set: (partial: Partial<MultiplayerState>) => void,
): Promise<void> {
  const adapter = activeP2PHostAdapter;
  if (!adapter) {
    throw new Error("P2P host is not active.");
  }
  if (mutation.type === "Start") {
    adapter.startNow();
    await startActiveP2PHostGame(set);
  } else {
    await adapter.applySeatMutation(mutation);
    publishP2PHostSlots(adapter, set);
  }
}

async function startActiveP2PHostGame(
  setState: (partial: Partial<MultiplayerState>) => void,
): Promise<void> {
  const adapter = activeP2PHostAdapter;
  if (!adapter) return;

  await adapter.startPregameGame();
  const gameId = activeP2PHostGameId ?? crypto.randomUUID();
  const slots = adapter.getPlayerSlots();
  bindHostedGameSleeves(gameId, useMultiplayerStore.getState().hostSession, slots);
  saveActiveGame({ id: gameId, mode: "p2p-host", difficulty: "" });
  useGameStore.setState({ gameId });
  setState({
    activePlayerId: 0,
    // A replay opened during the start clears the names the host announced once.
    playerNames: new Map(slots.filter((slot) => slot.name).map((slot) => [slot.playerId, slot.name])),
    pendingGameRoute: `/game/${gameId}?mode=p2p-host`,
    hostGameCode: null,
    hostingStatus: "idle",
  });
}

/**
 * True when the client's wire-protocol can speak to `info` on the FULL-GAME
 * surface — the surface that decides whether a game can actually be played.
 * Delegates to `serverProtocolRejection` — the same decision the game
 * handshake makes — so the compatibility badge can never disagree with whether
 * the connection actually succeeds. A `LobbyOnly` server has no full-game
 * surface, so it is judged on its lobby version instead.
 */
export function isServerCompatible(info: ServerInfo | null): boolean {
  return info !== null && serverProtocolRejection(info) === null;
}

// Build the FORMAT_DEFAULTS map from the engine-authored FORMAT_REGISTRY.
// Adding a user-selectable format only needs a registry entry; its default
// config flows here automatically.
export const FORMAT_DEFAULTS: Record<GameFormat, FormatConfig> = Object.fromEntries(
  FORMAT_REGISTRY.map((m) => [m.format, m.default_config]),
) as Record<GameFormat, FormatConfig>;

function isRecord(value: unknown): value is Record<string, unknown> {
  return value !== null && typeof value === "object";
}

/**
 * Per-tournament bearer credentials this browser holds.
 *
 * The two token fields are independently optional on purpose, and this is NOT
 * a discriminated union waiting to be tidied into one: an organizer may also
 * join their own event, so one code can legitimately carry BOTH authorities at
 * once. This is the normal path, not an exotic one — `CreateTournament` does
 * not auto-join the creator, so an organizer who also wants to play issues a
 * separate `JoinTournament` on the same code. Each token is minted by the
 * broker in a point reply (`TournamentCreated.organizer_token`,
 * `TournamentJoined.player_token`) and is never broadcast — losing it is
 * unrecoverable, which is why this map is persisted rather than held in memory.
 */
export interface TournamentCredential {
  /** Organizer authority for this code. Present iff this browser created it. */
  organizerToken?: string;
  /**
   * When `organizerToken` stops being accepted (epoch ms), as the minting reply
   * reported it. Absent when a pre-v6 broker minted the token without an
   * expiry — that absence is itself the rotation capability gate: with no
   * expiry there is nothing to renew ahead of, so {@link maybeRenewNearExpiry}
   * never fires. Independent of the player token's expiry: the two secrets are
   * rotated separately.
   */
  organizerTokenExpiresAtMs?: number;
  /**
   * The nonce of an organizer rotation this browser started but has not yet
   * confirmed (its reply was lost or the attempt is mid-flight). Present only
   * between initiating a rotation and confirming one; reused so a retry REPLAYS
   * the committed secret rather than minting one the broker would refuse against
   * the now-superseded token. Persisted with the credential so recovery survives
   * a reconnect. See {@link maybeRenewNearExpiry}.
   */
  organizerPendingRotationNonce?: string;
  /** Entrant authority for this code. Present iff this browser joined it. */
  playerToken?: string;
  /** When `playerToken` stops being accepted (epoch ms). Same semantics as
   * {@link TournamentCredential.organizerTokenExpiresAtMs}. */
  playerTokenExpiresAtMs?: number;
  /** Pending player rotation nonce. Same semantics as
   * {@link TournamentCredential.organizerPendingRotationNonce}. */
  playerPendingRotationNonce?: string;
  /**
   * The `player_key` this browser joined under — the identity every later
   * `TournamentView` keys on (`PlayerSummary.player_key`). Stored beside the
   * token rather than re-derived from `playerId` at read time so "which entrant
   * am I in THIS event" stays answerable even if the ambient id ever changes.
   */
  playerKey?: string;
  /**
   * The broker origin (hosting-server URL) the ORGANIZER token was minted
   * against — bound PER ROLE, not per code, because one code can carry an
   * organizer authority from server A and a player authority from server B at
   * once (an organizer of an A event who also joined a same-code B event), and a
   * single per-code origin would let those overwrite each other. Bearer tokens
   * are broker-scoped: a gated organizer RPC refuses to send unless its resolved
   * origin matches this, so a token minted on A is never sent to B. A token
   * whose role-origin is missing is dropped on load (fail-closed) — see
   * {@link normalizeTournamentCredentials}.
   */
  organizerOrigin?: string;
  /** The broker origin the PLAYER token was minted against. Same per-role
   * binding and fail-closed handling as {@link TournamentCredential.organizerOrigin}. */
  playerOrigin?: string;
  /** ms epoch of the last write. The eviction key; never rendered. */
  updatedAt: number;
}

/**
 * Cap on retained tournament credentials. Bounded because this map is
 * persisted and grows once per event the player touches, with no natural
 * shrink other than `TournamentRemoved` (which only fires while subscribed).
 */
export const MAX_TOURNAMENT_CREDENTIALS = 32;

/**
 * Trims the credential map to {@link MAX_TOURNAMENT_CREDENTIALS}, evicting
 * least-recently-written first.
 *
 * `protect` is never evicted — without it a write made under a frozen or
 * coarse clock (every entry sharing one `updatedAt`) could evict the very
 * entry that caused the overflow, whenever that entry also happens to sort
 * first by `code`.
 *
 * Ordering is `(updatedAt, code)`. `updatedAt` is the real key and carries the
 * LRU semantics; `code` is a pure tiebreak, present so that a clock tie cannot
 * hand the decision to `Object.keys`. Key order is not a safe fallback: JS
 * enumerates *canonical array-index* string keys ("9", "40" — strings that
 * round-trip through `ToString(ToUint32(k))`) in ascending numeric order ahead
 * of every other key's insertion order, so an all-digit tournament code would
 * otherwise make eviction depend on how the code happens to spell a number.
 * Note this hazard applies only to unpadded codes: "0001" does not round-trip
 * and is therefore insertion-ordered like any other string.
 */
function capTournamentCredentials(
  map: Record<string, TournamentCredential>,
  protect?: string,
): Record<string, TournamentCredential> {
  const codes = Object.keys(map);
  const overflow = codes.length - MAX_TOURNAMENT_CREDENTIALS;
  if (overflow <= 0) return map;

  const victims = codes
    .filter((code) => code !== protect)
    .sort(
      (a, b) =>
        map[a].updatedAt - map[b].updatedAt || (a < b ? -1 : a > b ? 1 : 0),
    )
    .slice(0, overflow);

  const next = { ...map };
  for (const victim of victims) delete next[victim];
  return next;
}

/**
 * Returns a new credential map with `patch` merged into `code`'s entry.
 *
 * Merging, not replacing: create-then-join on the same code accumulates both
 * authorities (see {@link TournamentCredential}). `now` is injectable so the
 * eviction tests are deterministic.
 */
export function rememberTournamentCredential(
  existing: Readonly<Record<string, TournamentCredential>>,
  code: string,
  patch: Omit<Partial<TournamentCredential>, "updatedAt">,
  now: number = Date.now(),
): Record<string, TournamentCredential> {
  const merged: Record<string, TournamentCredential> = {
    ...existing,
    [code]: { ...existing[code], ...patch, updatedAt: now },
  };
  return capTournamentCredentials(merged, code);
}

/**
 * Rehydration guard. Persisted state is external input (see this store's
 * `merge`), so a blob may be hand-edited, truncated, or written by a build
 * whose shape or cap differed. Entries carrying no authority at all are
 * dropped: a credential with neither token is not a credential.
 *
 * Accepted edge case, stated rather than guarded: an array also satisfies the
 * object check `isRecord` performs, so `normalizeTournamentCredentials([...])`
 * clears the top-level guard and enumerates numeric indices as if they were
 * tournament codes. Each such "entry" would still have to be an object
 * carrying a string `organizerToken` or `playerToken` to survive the per-entry
 * validation below, so the result is a narrow, harmless edge case rather than
 * a functional gap.
 *
 * `isRecord` is deliberately NOT narrowed to fix this. It is file-local and in
 * this phase's scope, but it has five other callers —
 * `normalizeRememberedHostConfig`, the `formatConfig` / `deck_size` projection,
 * the `loopDetection` guard and the seat validation — whose current behavior,
 * array-acceptance included, is load-bearing for the remembered-host-config and
 * migration paths. Tightening a shared predicate for one new caller's benefit is
 * an unscoped behavior change to five unrelated call sites, which is not
 * something this change should do as a side effect of adding a sixth.
 */
export function normalizeTournamentCredentials(
  persisted: unknown,
): Record<string, TournamentCredential> {
  if (!isRecord(persisted)) return {};
  const out: Record<string, TournamentCredential> = {};
  for (const [code, raw] of Object.entries(persisted)) {
    if (!isRecord(raw)) continue;
    const playerKey =
      typeof raw.playerKey === "string" ? raw.playerKey : undefined;
    // The broker origin each token is bound to — preserved so the per-role
    // origin-binding check survives a sessionStorage round trip.
    const organizerOrigin =
      typeof raw.organizerOrigin === "string" ? raw.organizerOrigin : undefined;
    const playerOrigin =
      typeof raw.playerOrigin === "string" ? raw.playerOrigin : undefined;
    // FAIL CLOSED: a bearer with no recorded broker origin is DROPPED, not kept
    // unchecked — a legacy origin-less credential could otherwise be replayed
    // against an unintended broker, which is exactly the authority-partition
    // bypass this binding closes. A token survives only beside its role's origin.
    const organizerToken =
      organizerOrigin !== undefined && typeof raw.organizerToken === "string"
        ? raw.organizerToken
        : undefined;
    const playerToken =
      playerOrigin !== undefined && typeof raw.playerToken === "string"
        ? raw.playerToken
        : undefined;
    if (organizerToken === undefined && playerToken === undefined) continue;
    // An expiry is kept only beside a token that actually survived — a bare
    // expiry with no token is meaningless, and its token's absence already
    // dropped the authority above.
    const organizerTokenExpiresAtMs =
      organizerToken !== undefined && isFiniteNumber(raw.organizerTokenExpiresAtMs)
        ? raw.organizerTokenExpiresAtMs
        : undefined;
    const playerTokenExpiresAtMs =
      playerToken !== undefined && isFiniteNumber(raw.playerTokenExpiresAtMs)
        ? raw.playerTokenExpiresAtMs
        : undefined;
    // A pending rotation nonce is kept only beside a surviving token — like the
    // expiry — so a recovery in flight when the tab was backgrounded resumes.
    const organizerPendingRotationNonce =
      organizerToken !== undefined &&
      typeof raw.organizerPendingRotationNonce === "string"
        ? raw.organizerPendingRotationNonce
        : undefined;
    const playerPendingRotationNonce =
      playerToken !== undefined &&
      typeof raw.playerPendingRotationNonce === "string"
        ? raw.playerPendingRotationNonce
        : undefined;
    out[code] = {
      ...(organizerToken !== undefined ? { organizerToken } : {}),
      // The origin rides only beside a token that survived — dropping the token
      // drops its origin too.
      ...(organizerToken !== undefined ? { organizerOrigin } : {}),
      ...(organizerTokenExpiresAtMs !== undefined
        ? { organizerTokenExpiresAtMs }
        : {}),
      ...(organizerPendingRotationNonce !== undefined
        ? { organizerPendingRotationNonce }
        : {}),
      ...(playerToken !== undefined ? { playerToken } : {}),
      ...(playerToken !== undefined ? { playerOrigin } : {}),
      ...(playerTokenExpiresAtMs !== undefined
        ? { playerTokenExpiresAtMs }
        : {}),
      ...(playerPendingRotationNonce !== undefined
        ? { playerPendingRotationNonce }
        : {}),
      ...(playerKey !== undefined ? { playerKey } : {}),
      updatedAt:
        typeof raw.updatedAt === "number" && Number.isFinite(raw.updatedAt)
          ? raw.updatedAt
          : 0,
    };
  }
  return capTournamentCredentials(out);
}

function isIntegerInRange(value: unknown, upperBound: number): value is number {
  return typeof value === "number"
    && Number.isInteger(value)
    && value > 0
    && value <= upperBound;
}

/**
 * A finite `number`, no range bound. Credential expiries are epoch-ms `u64`s
 * that overflow i32, so the `isI32` family does not fit — but a persisted
 * `Infinity`/`NaN`/non-number must still be rejected before it reaches the
 * near-expiry arithmetic in {@link maybeRenewNearExpiry}.
 */
function isFiniteNumber(value: unknown): value is number {
  return typeof value === "number" && Number.isFinite(value);
}

function isI32(value: unknown): value is number {
  return isIntegerInRange(value, 2_147_483_647);
}

function isU16(value: unknown): value is number {
  return isIntegerInRange(value, 65_535);
}

function isU8(value: unknown): value is number {
  return isIntegerInRange(value, U8_MAX);
}

/**
 * True for a BUILT-IN format the engine registry knows. Deliberately false for
 * every `Custom:<id>` string: `FORMAT_DEFAULTS` is built from the built-in
 * registry and has no entry for one, so this is exactly the predicate that must
 * guard any `FORMAT_DEFAULTS[...]` lookup driven by a stored or user-selected
 * format. Exported because `HostSetup` needs the same guard before its own
 * seat-ceiling lookup.
 */
export function isKnownFormat(value: unknown): value is BuiltInGameFormat {
  return typeof value === "string"
    && Object.prototype.hasOwnProperty.call(FORMAT_DEFAULTS, value);
}

/**
 * Rebuilds the engine-authored part of a persisted host setting from the
 * current format registry. The browser is a durable storage boundary, so a
 * previous release's serialized `FormatConfig` must never be sent straight
 * back to a newer engine protocol.
 *
 * Only fields the host setup currently lets a player customize survive this
 * projection. Every structural/derived field comes from the current engine
 * default, which makes added and reshaped engine fields self-healing on the
 * next hydration rather than requiring a one-off migration per field.
 */
export function normalizeRememberedHostConfig(
  persisted: unknown,
): RememberedHostConfig | null {
  if (!isRecord(persisted)) return null;

  if (isKnownFormat(persisted.format)) {
    return normalizeBuiltInHostConfig(persisted, persisted.format);
  }
  if (isCustomGameFormat(persisted.format)) {
    return normalizeCustomHostConfig(persisted, persisted.format);
  }
  return null;
}

/**
 * Rehydration for a CUSTOM-format remembered config.
 *
 * Before this branch existed, `isKnownFormat` returned false for every
 * `Custom:<id>` string and the whole remembered config — player count, AI
 * seats, privacy, everything — was discarded whenever the player's last hosted
 * game used a custom format. That is silent data loss, not just a missing
 * format.
 *
 * The projection a built-in gets (rebuild from the current registry default,
 * keep only the customizable fields) is impossible here: a custom format has no
 * registry entry to rebuild from, and its only source of truth is its own saved
 * `CustomFormatRules`. Resolving those to a `FormatConfig` needs
 * `FormatConfig::for_custom_rules`, which lives in WASM — and this function
 * runs SYNCHRONOUSLY inside `set()` and cannot await. So instead:
 *
 *  1. Resolve WHICH saved definition this was, through `customFormats.ts`'s
 *     synchronous local read. Gone (deleted, or another device) → `null`.
 *  2. Structurally revalidate the persisted `FormatConfig` blob against today's
 *     client-side schema before trusting it back.
 *
 * Step 2 proves "this blob still matches today's serialization schema", NOT
 * "the engine still agrees these rules are legal". That is sufficient here
 * because a saved `CustomFormatRules` is immutable once saved in this phase —
 * no edit flow exists — and because the config is re-validated for real by the
 * engine's own `FormatConfig` deserializer at every boundary it later crosses.
 *
 * Any failure degrades to `null`, exactly like every other unresolvable case.
 */
function normalizeCustomHostConfig(
  persisted: Record<string, unknown>,
  format: CustomGameFormat,
): RememberedHostConfig | null {
  const savedCustomFormatId = persisted.savedCustomFormatId;
  if (typeof savedCustomFormatId !== "string") return null;
  if (!findSavedCustomFormat(savedCustomFormatId)) return null;

  // The shape guard names required fields but never rejects unknown ones,
  // so configs persisted when the removed experimental-dungeons flag still
  // existed keep validating with the stale key ignored.
  const storedFormatConfig = persisted.formatConfig;
  if (!isFormatConfigShape(storedFormatConfig)) return null;
  // The blob must describe the format it is filed under. `isFormatConfigShape`
  // already ties `format` to `custom_rules.id`; this ties both to the key the
  // rest of the remembered config is keyed on.
  if (storedFormatConfig.format !== format) return null;

  return finalizeRememberedHostConfig(
    persisted,
    format,
    storedFormatConfig,
    savedCustomFormatId,
  );
}

function normalizeBuiltInHostConfig(
  persisted: Record<string, unknown>,
  format: BuiltInGameFormat,
): RememberedHostConfig {
  const defaults = FORMAT_DEFAULTS[format];
  const storedFormatConfig = isRecord(persisted.formatConfig)
    ? persisted.formatConfig
    : {};
  const storedDeckSize = isRecord(storedFormatConfig.deck_size)
    ? storedFormatConfig.deck_size
    : null;
  const deckSize: FormatConfig["deck_size"] =
    storedDeckSize?.type === "Minimum"
    && defaults.deck_size.type === "Minimum"
    && isU16(storedDeckSize.data)
      ? { type: "Minimum", data: storedDeckSize.data }
      : storedDeckSize?.type === "Exactly"
        && defaults.deck_size.type === "Exactly"
        && isU16(storedDeckSize.data)
        ? { type: "Exactly", data: storedDeckSize.data }
        : defaults.deck_size;
  const commanderDamageThreshold =
    defaults.commander_damage_threshold !== null
    && isU8(storedFormatConfig.commander_damage_threshold)
      ? storedFormatConfig.commander_damage_threshold
      : defaults.commander_damage_threshold;
  const poisonCounterThreshold =
    defaults.poison_counter_threshold !== null
    && isU8(storedFormatConfig.poison_counter_threshold)
      ? storedFormatConfig.poison_counter_threshold
      : defaults.poison_counter_threshold;
  const archenemyPlayer =
    isArchenemyFamilyFormat(format)
    && isU8(storedFormatConfig.archenemy_player)
    && storedFormatConfig.archenemy_player < defaults.max_players
      ? storedFormatConfig.archenemy_player
      : defaults.archenemy_player;
  const formatConfig: FormatConfig = {
    ...defaults,
    deck_size: deckSize,
    starting_life: isI32(storedFormatConfig.starting_life)
      ? storedFormatConfig.starting_life
      : defaults.starting_life,
    commander_damage_threshold: commanderDamageThreshold,
    poison_counter_threshold: poisonCounterThreshold,
    archenemy_player: archenemyPlayer,
    allow_debug_actions: typeof storedFormatConfig.allow_debug_actions === "boolean"
      ? storedFormatConfig.allow_debug_actions
      : defaults.allow_debug_actions,
  };
  return finalizeRememberedHostConfig(persisted, format, formatConfig, null);
}

/**
 * The format-independent tail both branches share: clamp the player count to
 * what the resolved config can seat, normalize the retired loop-detection
 * variant, and filter AI seats. Factored out so the built-in and Custom
 * branches cannot drift apart on any of it.
 */
function finalizeRememberedHostConfig(
  persisted: Record<string, unknown>,
  format: GameFormat,
  formatConfig: FormatConfig,
  savedCustomFormatId: string | null,
): RememberedHostConfig {
  const playerCount = isU8(persisted.playerCount)
    ? Math.min(Math.max(persisted.playerCount, formatConfig.min_players), formatConfig.max_players)
    : formatConfig.min_players;
  const loopDetectionType = isRecord(persisted.loopDetection)
    ? persisted.loopDetection.type
    : "Off";
  const loopDetection: LoopDetectionMode = loopDetectionType === "Interactive" || loopDetectionType === "On"
    ? { type: "Interactive" }
    : loopDetectionType === "Tournament"
      ? { type: "Tournament" }
      : { type: "Off" };
  const aiSeats: AiSeatConfig[] = [];
  if (Array.isArray(persisted.aiSeats)) {
    for (const seat of persisted.aiSeats) {
      if (
        !isRecord(seat)
        || !isU8(seat.seatIndex)
        || seat.seatIndex >= playerCount
        || aiSeats.some((existing) => existing.seatIndex === seat.seatIndex)
        || !(
          AI_DIFFICULTIES.some((difficulty) => difficulty.id === seat.difficulty)
          || seat.difficulty === "CEDH"
        )
        || typeof seat.difficulty !== "string"
        || (typeof seat.deckName !== "string" && seat.deckName !== null)
        || (seat.deckId !== undefined && typeof seat.deckId !== "string")
      ) {
        continue;
      }
      aiSeats.push({
        seatIndex: seat.seatIndex,
        difficulty: seat.difficulty,
        deckName: seat.deckName,
        ...(seat.deckId !== undefined ? { deckId: seat.deckId } : {}),
      });
    }
  }

  // A remembered archenemy seat strands when the resolved table is smaller
  // than the seat it names. Clamp to the last seat, like the live form does
  // when the table shrinks.
  const clampedFormatConfig =
    isArchenemyFamilyFormat(format) && (formatConfig.archenemy_player ?? 0) >= playerCount
      ? { ...formatConfig, archenemy_player: playerCount - 1 }
      : formatConfig;

  return {
    format,
    formatConfig: clampedFormatConfig,
    savedCustomFormatId,
    playerCount,
    matchType: playerCount === 2 && persisted.matchType === "Bo3" ? "Bo3" : "Bo1",
    loopDetection,
    isPublic: typeof persisted.isPublic === "boolean" ? persisted.isPublic : true,
    startWhenFull: typeof persisted.startWhenFull === "boolean" ? persisted.startWhenFull : true,
    ranked: false,
    aiSeats,
  };
}

export function migrateOfficialServerAddress(
  address: unknown,
  targetAddress: string,
): unknown {
  return typeof address === "string" && isOfficialMultiplayerServerUrl(address)
    ? targetAddress
    : address;
}

// The host-setup selector retired its standalone "On" loop-detection choice
// in favor of "Interactive" (its surviving semantics). A `lastHostConfig`
// persisted before that change may still carry `{ type: "On" }`; forward it
// to Interactive rather than silently dropping to Off, which would turn the
// detector off for a player who had chosen it on.
export function migrateLegacyLoopDetectionOn(lastHostConfig: unknown): unknown {
  if (!lastHostConfig || typeof lastHostConfig !== "object") return lastHostConfig;
  const config = lastHostConfig as Record<string, unknown>;
  const loopDetection = config.loopDetection as { type?: unknown } | undefined;
  if (loopDetection?.type !== "On") return lastHostConfig;
  return { ...config, loopDetection: { type: "Interactive" } };
}

/**
 * v5 → v6: the single persisted `serverAddress` becomes a `hostingServer`
 * plus, for a hand-typed address, one `user` lobby source. An official or
 * build-default address is already derived as a preset, so it yields no
 * user source; the `""` direct-codes sentinel becomes `null`.
 */
export function migrateServerAddressToSources(serverAddress: unknown): {
  hostingServer: string | null;
  userLobbySources: LobbySource[];
} {
  if (serverAddress === "") {
    return { hostingServer: null, userLobbySources: [] };
  }
  const source = typeof serverAddress === "string" ? userLobbySource(serverAddress) : null;
  if (!source) {
    return { hostingServer: DEFAULT_MULTIPLAYER_SERVER_URL, userLobbySources: [] };
  }
  const isBuiltIn =
    isOfficialMultiplayerServerUrl(source.url)
    || source.url === DEFAULT_MULTIPLAYER_SERVER_URL;
  return {
    hostingServer: source.url,
    userLobbySources: isBuiltIn ? [] : [source],
  };
}

/**
 * Persisted user sources are external input: rebuild every entry through
 * the URL canonicaliser, drop anything that is not a valid `user` row,
 * dedupe, and trim to the same cap the add path enforces so a hydrated blob
 * can never dial more sources than a user could have added.
 */
export function normalizeUserLobbySources(persisted: unknown): LobbySource[] {
  if (!Array.isArray(persisted)) return [];
  const sources: LobbySource[] = [];
  for (const entry of persisted) {
    if (!isRecord(entry) || entry.origin !== "user" || typeof entry.url !== "string") {
      continue;
    }
    const source = userLobbySource(entry.url);
    if (!source || sources.some((existing) => existing.url === source.url)) continue;
    sources.push(source);
    if (sources.length === MAX_USER_LOBBY_SOURCES) break;
  }
  return sources;
}

/**
 * Persisted disable preferences are external input, like every other persisted
 * field: rebuild each entry through `userLobbySource` — the same canonicaliser
 * the URLs were minted with — drop anything that is not a `ws(s)://` URL, and
 * dedupe.
 *
 * Deliberately UNCAPPED, unlike `userLobbySources`: every entry requires a
 * deliberate click on a row the directory listed, so the list is bounded by
 * user action, and a cap would silently start re-enabling the oldest disabled
 * server.
 */
export function normalizeDisabledDirectorySources(persisted: unknown): string[] {
  if (!Array.isArray(persisted)) return [];
  const urls: string[] = [];
  for (const entry of persisted) {
    if (typeof entry !== "string") continue;
    const source = userLobbySource(entry);
    if (!source || urls.includes(source.url)) continue;
    urls.push(source.url);
  }
  return urls;
}

export function migratePersistedMultiplayerState(
  persisted: unknown,
  version: number,
): unknown {
  if (!persisted || typeof persisted !== "object") return persisted;
  const migrated = persisted as Record<string, unknown>;
  // v6 → v7: tournament bearer credentials moved OFF localStorage. They are
  // secrets that must not sit at rest in localStorage (readable by any
  // same-origin script for the life of the profile); a dedicated sessionStorage
  // sync owns them going forward and `partialize` no longer writes them here.
  // Strip any a pre-v7 build persisted.
  //
  // Placed BEFORE the `version < 6` arm below, which returns early when a legacy
  // `serverAddress` is present — a strip that ran after it could be skipped.
  if (version < 7 && "tournamentCredentials" in migrated) {
    delete migrated.tournamentCredentials;
  }
  if (version < 3) {
    migrated.serverAddress = migrateOfficialServerAddress(
      migrated.serverAddress,
      DEFAULT_MULTIPLAYER_SERVER_URL,
    );
  }
  if (version < 4 && "lastHostConfig" in migrated) {
    migrated.lastHostConfig = migrateLegacyLoopDetectionOn(migrated.lastHostConfig);
  }
  if (version < 5 && "lastHostConfig" in migrated) {
    migrated.lastHostConfig = normalizeRememberedHostConfig(migrated.lastHostConfig);
  }
  if (version < 6 && "serverAddress" in migrated) {
    const legacyAddress = migrated.serverAddress;
    delete migrated.serverAddress;
    return { ...migrated, ...migrateServerAddressToSources(legacyAddress) };
  }
  return migrated;
}

type MultiplayerSet = (
  partial:
    | Partial<MultiplayerState>
    | ((state: MultiplayerState) => Partial<MultiplayerState>),
) => void;
type MultiplayerGet = () => MultiplayerState & MultiplayerActions;

function resetServerHostSession(set: MultiplayerSet): void {
  clearWsSession();
  set({
    hostGameCode: null,
    hostIsPublic: false,
    hostingStatus: "idle",
    hostSession: null,
    playerSlots: [],
  });
}

function savePregameHostSession(
  get: MultiplayerGet,
  data: { game_code: string; player_token: string; full_key?: { game_code: string; generation: number } },
  serverUrl: string,
  held: ServerHostSocket,
): void {
  if (!data.full_key || data.full_key.game_code !== data.game_code) return;
  const previous = held.session;
  const existing = loadWsSession();
  const hostSession = get().hostSession ?? existing?.hostSession;
  held.session = {
    gameCode: data.game_code,
    playerToken: data.player_token,
    fullKey: data.full_key,
    serverUrl,
    timestamp: Date.now(),
    ...(hostSession ? { hostSession } : {}),
    ...(hostSession ? { hostIsPublic: get().hostIsPublic } : {}),
  };
  // Guard only a live record: an expired one is renewed, another room's is kept.
  saveWsSession(held.session, existing ? previous ?? undefined : undefined);
}

function clearPregameHostMetadataFromWsSession(held: ServerHostSocket): void {
  const session = held.session;
  if (!session) return;
  saveWsSession({
    gameCode: session.gameCode,
    playerToken: session.playerToken,
    fullKey: session.fullKey,
    serverUrl: session.serverUrl,
    timestamp: Date.now(),
  });
}

function handleServerHostMessage(
  set: MultiplayerSet,
  get: MultiplayerGet,
  held: ServerHostSocket,
  msg: { type: string; data?: unknown },
  serverUrl: string,
  requestedCode?: string,
  immediateStartSlots?: readonly Pick<PlayerSlot, "playerId" | "kind">[],
): void {
  if (msg.type === "GameCreated") {
    const data = msg.data as {
      game_code: string;
      player_token: string;
      full_key?: { game_code: string; generation: number };
    };
    // A pre-10 server drops `requested_code` and mints its own code, which no
    // Discord guest link names.
    if (requestedCode !== undefined && data.game_code !== requestedCode) {
      get().showToast(i18n.t("multiplayer:botLink.codeUnsupported"));
      get().cancelHosting();
      return;
    }
    if (held.refreshingSeatLayout) held.reconnecting = true;
    savePregameHostSession(get, data, serverUrl, held);
    // Reset reconnect counter on successful (re)connection.
    hostReconnectAttempt = 0;
    set({ hostGameCode: data.game_code, hostingStatus: "waiting" });
  } else if (msg.type === "GameStarted") {
    gameStartedFired = true;
    hostHandoffs += 1;
    stopSeatRemovalRecovery(held);
    clearPregameHostMetadataFromWsSession(held);
    held.ws.close();
    if (hostSocket && hostSocket !== held) hostSocket.ws.close();
    hostSocket = null;
    // This arm performs the handoff itself and never routes through
    // `closeHostWebSocket`, so the keepalive has to be stopped here.
    if (hostPingStop) {
      hostPingStop();
      hostPingStop = null;
    }
    const gameId = crypto.randomUUID();
    const { hostSession } = get();
    // A dedicated server can accept a fully AI-filled create and start
    // atomically, before there is a lobby slot publication.
    bindHostedGameSleeves(gameId, hostSession,
      held.publishedSlots ?? immediateStartSlots ?? (held.reconnecting ? undefined : []));
    saveActiveGame({ id: gameId, mode: "online", difficulty: "" });
    useGameStore.setState({ gameId });
    const names = new Map<number, string>();
    for (const slot of get().playerSlots) {
      if (slot.name) names.set(slot.playerId, slot.name);
    }
    set({
      hostGameCode: null,
      hostingStatus: "idle",
      hostSession: null,
      playerNames: names,
      playerSlots: [],
      pendingGameRoute: `/game/${gameId}?mode=host`,
    });
  } else if (msg.type === "PlayerSlotsUpdate") {
    const data = msg.data as { slots: PlayerSlot[] };
    const prior = get().playerSlots;
    const newJoiners = data.slots.filter((slot) => {
      if (slot.kind.type !== "JoinedHuman") return false;
      const before = prior.find((p) => p.playerId === slot.playerId);
      return !before || before.kind.type !== "JoinedHuman";
    });
    const room = get().hostSession;
    const sleevesChanged = reconcileHostedAiSleeves(room, data.slots, prior, held.reconnecting);
    const unconfirmedRemovals = held.reconnecting && room?.sleeveRemovals?.length;
    // The first reconnect snapshot settles the old connection's removals.
    if (held.reconnecting && room) delete room.sleeveRemovals;
    delete held.reconnecting;
    if (!room?.sleeveRemovals?.length) stopSeatRemovalRecovery(held);
    if ((sleevesChanged || unconfirmedRemovals) && held.session && room) {
      saveWsSession({ ...held.session, hostSession: room }, held.session);
    }
    held.publishedSlots = data.slots;
    set({ playerSlots: data.slots });
    for (const joiner of newJoiners) {
      get().showToast(`${joiner.name} joined the game.`);
    }
  } else if (msg.type === "Error") {
    const data = msg.data as { message: string; code?: string };
    // These reducer errors are specific to Remove. A refused removal has
    // no slot publication, so retire its index without shifting bindings.
    if (data.message === "Seat mutation failed: SeatClaimed"
      || data.message === "Seat mutation failed: BelowFormatMin") {
      const room = get().hostSession;
      if (room?.sleeveRemovals?.shift() !== undefined) {
        if (!room.sleeveRemovals.length) stopSeatRemovalRecovery(held);
        if (held.session) saveWsSession({ ...held.session, hostSession: room }, held.session);
        set({ hostSession: room });
      }
    }
    console.error("Host error:", data.message);
    get().showToast(
      data.code === "code_in_use"
        ? i18n.t("multiplayer:botLink.codeInUse")
        : data.message || "Failed to create game.",
    );
    if (get().hostingStatus !== "waiting") {
      get().cancelHosting();
    }
  }
}

async function openServerHostSocket(
  set: MultiplayerSet,
  get: MultiplayerGet,
  setupFrame: () => unknown,
  onReopen: () => void,
  serverUrl: string,
  dialed: WsSessionData | null,
  requestedCode?: string,
  immediateStartSlots?: readonly Pick<PlayerSlot, "playerId" | "kind">[],
): Promise<void> {
  // The dialed URL arrives as an argument rather than being read from store
  // state, and every caller supplies the one the session records: every frame
  // this socket sends, and the session it records, must belong to the URL we
  // actually dialed. `startHosting` passes the host's choice for this game;
  // both re-dial paths pass `session.serverUrl`, which IS the record of what
  // was dialed — so a `setHostingServer` mid-game moves nothing here.
  const url = serverUrl;
  if (!isValidWebSocketUrl(url)) {
    resetServerHostSession(set);
    get().showToast("Invalid server address. Update it in Settings.");
    return;
  }

  const attempt = ++serverHostAttempt;
  const handoffs = hostHandoffs;
  let socket;
  try {
    socket = await openPhaseSocket(url, { requireFull: true });
  } catch (err) {
    if (attempt !== serverHostAttempt) return;
    if (
      err instanceof HandshakeError &&
      err.kind === "protocol_mismatch"
    ) {
      get().showToast(err.message);
      get().cancelHosting();
      return;
    }
    if (!gameStartedFired) {
      hostSocket = null;
      onReopen();
    }
    return;
  }
  if (attempt !== serverHostAttempt || handoffs !== hostHandoffs) {
    socket.ws.close();
    return;
  }

  set({ serverInfo: socket.serverInfo });
  const stopPing = startSocketKeepalive(socket.ws);
  hostPingStop = stopPing;

  // Each host socket carries the session it dialed, so `GameStarted`
  // re-stamps this socket's game even if the stored copy expired or was refused.
  const held: ServerHostSocket = {
    ws: socket.ws,
    session: dialed,
    ...(dialed && { reconnecting: true }),
  };
  hostSocket = held;
  socket.ws.onmessage = (event) => {
    if (handoffs !== hostHandoffs) {
      socket.ws.close();
      return;
    }
    const msg = JSON.parse(event.data as string) as {
      type: string;
      data?: unknown;
    };
    handleServerHostMessage(set, get, held, msg, url, requestedCode, immediateStartSlots);
  };
  socket.ws.onerror = () => {
    if (!gameStartedFired && hostSocket === held) {
      stopSeatRemovalRecovery(held);
      hostSocket = null;
      onReopen();
    }
  };
  socket.ws.onclose = () => {
    stopSeatRemovalRecovery(held);
    stopPing();
    if (!gameStartedFired && hostSocket === held) {
      hostSocket = null;
      onReopen();
    }
  };

  socket.ws.send(JSON.stringify(setupFrame()));
}

function attemptServerHostReconnect(
  set: MultiplayerSet,
  get: MultiplayerGet,
): void {
  if (gameStartedFired) return;
  const session = loadWsSession();
  if (!session || hostReconnectAttempt >= HOST_MAX_RECONNECT_ATTEMPTS) {
    resetServerHostSession(set);
    get().showToast("Connection to server lost.");
    return;
  }

  hostReconnectAttempt++;
  const delay = Math.pow(2, hostReconnectAttempt - 1) * 1000;
  hostReconnectTimer = setTimeout(() => {
    hostReconnectTimer = null;
    if (gameStartedFired) return;
    void openServerHostSocket(
      set,
      get,
      () => ({
        type: "Reconnect",
        data: {
          game_code: session.gameCode,
          player_token: session.playerToken,
          full_key: session.fullKey,
        },
      }),
      () => attemptServerHostReconnect(set, get),
      // The session, never `hostingServer`: this is the live re-dial after a
      // mid-game host-socket drop, and it must return to the server the game
      // is actually on even if the browsing anchor has since moved.
      session.serverUrl,
      session,
    );
  }, delay);
}

/** The shared "we could not reach that authority" result, structurally
 * compatible with both broker RPC result types. */
type ConnectionLostResult = {
  ok: false;
  reason: "connection_lost";
  message: string;
};

function canOpenLobbySocket(state: MultiplayerState, url: string): boolean {
  if (!isValidWebSocketUrl(url)) return false;
  const listed = unshadowedDirectorySources(state).find((entry) => entry.source.url === url);
  return !listed || listed.rejection === null;
}

/**
 * Run an RPC on a specific authority's shared lobby channel.
 *
 * Opens (or reuses) that source's channel, registers an abort controller on
 * it so a mid-RPC `reconnecting` transition cuts the wait short, and — when
 * the URL is a one-off join origin rather than a browsed source — closes the
 * channel once the last RPC on it settles, so a `CODE@host` join leaves no
 * lingering reconnect loop behind.
 */
async function withOriginSocket<T>(
  set: MultiplayerSet,
  get: MultiplayerGet,
  url: string,
  run: (socket: PhaseSocket, signal: AbortSignal) => Promise<T>,
): Promise<T | ConnectionLostResult> {
  const socket = await get().ensureSubscriptionSocket(url);
  if (!socket) {
    // The failed open still created the channel and wrote an "offline"
    // status row. Tear both down on the same condition the success path
    // uses, or a mistyped host — the likeliest way to reach this branch —
    // accumulates a dead reconnect handle and a phantom status row per try.
    if (!lobbySources(get()).some((source) => source.url === url)) {
      closeChannel(set, get, url);
    }
    return {
      ok: false,
      reason: "connection_lost",
      message: "Lobby connection unavailable. Check your server address.",
    };
  }
  const channel = channelFor(url);
  const ac = new AbortController();
  channel.pendingRpcAborts.add(ac);
  try {
    return await run(socket, ac.signal);
  } finally {
    channel.pendingRpcAborts.delete(ac);
    // The `attachDetach` test is what keeps a tournament page alive against a
    // hand-typed hosting server. Such a URL is not in `lobbySources`, so
    // without it the first tournament RPC to settle would tear down the very
    // channel the page's `subscribeTournaments` is listening on. It narrows
    // the existing condition and changes nothing for the join-adjacent
    // callers: a channel that carries listeners is a browsed source for them,
    // so that clause was already false.
    if (
      channel.pendingRpcAborts.size === 0
      && channel.attachDetach === null
      && !lobbySources(get()).some((source) => source.url === url)
    ) {
      closeChannel(set, get, url);
    }
  }
}

export const useMultiplayerStore = create<MultiplayerState & MultiplayerActions>()(
  persist(
    (set, get) => ({
      playerId: crypto.randomUUID(),
      displayName: "",
      hostingServer: DEFAULT_MULTIPLAYER_SERVER_URL as string | null,
      connectionMode: null as ConnectionMode | null,
      userLobbySources: [] as LobbySource[],
      directorySources: [] as DirectorySource[],
      directoryFetchedAtMs: null as number | null,
      disabledDirectorySources: [] as string[],
      sourceStatus: new Map<string, LobbySourceStatus>(),
      connectionStatus: "disconnected",
      activePlayerId: null,
      opponentDisplayName: null,
      toasts: new Map(),
      formatConfig: null,
      lastHostConfig: null,
      lastPodListingPublic: null as boolean | null,
      tournamentCredentials: {},
      playerSlots: [],
      spectators: [],
      isSpectator: false,
      playerNames: new Map(),
      playerAvatars: new Map(),
      compatibilityPlayerCount: null,
      disconnectedPlayers: new Set(),
      actionPending: false,
      latencyMs: null,
      stateWithheld: null,
      playerLatencies: {},
      hostGameCode: null,
      hostIsPublic: false,
      hostingStatus: "idle" as HostingStatus,
      hostSession: null,
      pendingGameRoute: null,
      serverInfo: null,

      setServerInfo: (info) => set({ serverInfo: info }),
      setDisplayName: (name) => set({ displayName: name }),
      setHostingServer: (url) => {
        if (url !== null && !isValidWebSocketUrl(url)) return;
        if (url === get().hostingServer) return;
        // The tournament stream is bound to the OUTGOING authority's channel
        // (see `tournamentBroadcastUrl`). Leaving it attached would fan the old
        // broker's tournaments out to subscribers whose RPCs now go to the new
        // one — two authorities disagreeing inside one view. The lobby and
        // ambient listeners are deliberately untouched: those follow every
        // browsed source, not the hosting one. The next channel attach on the
        // incoming authority re-binds the stream.
        const outgoing = get().hostingServer;
        const previous = outgoing === null ? undefined : subscriptionChannels.get(outgoing);
        if (previous) {
          previous.tournamentDetach?.();
          previous.tournamentDetach = null;
          previous.tournamentSnapshot = null;
        }
        // `serverInfo` is the hosting server's handshake identity (the
        // LobbyOnly-vs-Full branch reads it). Re-point it at the new
        // target's live socket, or clear it until that socket opens.
        const live = url === null
          ? null
          : subscriptionChannels.get(url)?.reconnect?.current() ?? null;
        set({ hostingServer: url, serverInfo: live?.serverInfo ?? null });
      },

      setConnectionMode: (mode) => set({ connectionMode: mode }),

      addUserLobbySource: (url) => {
        const source = userLobbySource(url);
        if (!source) return { ok: false, reason: "invalid_url" };
        // Duplicates are judged against presets and hand-added entries only,
        // so a preset URL cannot be re-added as a user entry; the cap counts
        // user entries only, so the allowance does not shift with the preset
        // count. A directory listing is transient and is SHADOWED by a user
        // entry (see `unshadowedDirectorySources`), so pinning a
        // currently-listed server as your own is the intended use, not a
        // duplicate.
        if (
          lobbySources(get()).some(
            (existing) => existing.origin !== "directory" && existing.url === source.url,
          )
        ) {
          return { ok: false, reason: "duplicate" };
        }
        if (get().userLobbySources.length >= MAX_USER_LOBBY_SOURCES) {
          return { ok: false, reason: "cap_reached" };
        }
        set({ userLobbySources: [...get().userLobbySources, source] });
        return { ok: true, source };
      },

      removeUserLobbySource: (url) => {
        set({
          userLobbySources: get().userLobbySources.filter((s) => s.url !== url),
        });
        // Hosting on a source the user no longer browses is unreachable: the
        // removed URL is absent from `lobbySources`, so the player's own
        // hosted game drops off the merged list and the picker's hosting
        // section (the presets) shows no active selection to change.
        // Fall back to this build's official server through `setHostingServer`
        // so `serverInfo` is re-pointed with the choice.
        if (url === get().hostingServer) {
          get().setHostingServer(DEFAULT_MULTIPLAYER_SERVER_URL);
        }
        // The URL may still be browsed as a directory listing once the user
        // entry that shadowed it is gone; only tear the channel down when
        // nothing lists it, or the source would survive in `lobbySources` with
        // no socket until the next `LobbyView` mount.
        if (!lobbySources(get()).some((s) => s.url === url)) closeChannel(set, get, url);
      },

      setDirectorySourceEnabled: (url, enabled) => {
        const disabled = get().disabledDirectorySources;
        if (enabled) {
          set({ disabledDirectorySources: disabled.filter((entry) => entry !== url) });
          return;
        }
        if (!disabled.includes(url)) {
          set({ disabledDirectorySources: [...disabled, url] });
        }
        // A source the player switched off must stop holding a socket.
        // `closeChannel` also drops its `sourceStatus` row, so the picker stops
        // showing a stale status line for a source it is no longer dialing.
        closeChannel(set, get, url);
      },
      setConnectionStatus: (status) => set({ connectionStatus: status }),
      setActivePlayerId: (id) => set({ activePlayerId: id }),
      setOpponentDisplayName: (name) => {
        const activeId = get().activePlayerId;
        const oppId = activeId != null ? (activeId === 0 ? 1 : 0) : null;
        const next = new Map(get().playerNames);
        if (name && oppId != null) next.set(oppId, name);
        const selfName = get().displayName;
        if (selfName && activeId != null) next.set(activeId, selfName);
        set({ opponentDisplayName: name, playerNames: next });
      },
      showToast: (message, opts) =>
        set((state) => {
          const key = opts?.key ?? GENERIC_TOAST_KEY;
          const isCountdown = opts?.countdownSeconds != null;
          const expiresAt = isCountdown
            ? Date.now() + opts!.countdownSeconds! * 1000
            : Date.now() + PLAIN_TOAST_DURATION_MS;
          const next = new Map(state.toasts);
          next.set(key, { message, expiresAt, showCountdown: isCountdown });
          return { toasts: next };
        }),
      clearToast: (key) =>
        set((state) => {
          const k = key ?? GENERIC_TOAST_KEY;
          if (!state.toasts.has(k)) return {};
          const next = new Map(state.toasts);
          next.delete(k);
          return { toasts: next };
        }),
      /** Clear every player-disconnect toast. Used on `gameResumed`, which is
       * a server-wide resume — any per-player countdown is moot, but generic
       * toasts (errors, connection warnings) should survive. */
      clearPlayerToasts: () =>
        set((state) => {
          let changed = false;
          const next = new Map(state.toasts);
          for (const key of state.toasts.keys()) {
            if (key.startsWith("player:")) {
              next.delete(key);
              changed = true;
            }
          }
          return changed ? { toasts: next } : {};
        }),
      clearAllToasts: () =>
        set((state) =>
          state.toasts.size === 0 ? {} : { toasts: new Map() },
        ),
      setFormatConfig: (config) => set({ formatConfig: config }),
      setCompatibilityPlayerCount: (count) =>
        set({ compatibilityPlayerCount: count }),
      rememberHostConfig: (config) => set({
        lastHostConfig: normalizeRememberedHostConfig(config),
      }),
      clearRememberedHostConfig: () => set({ lastHostConfig: null }),
      rememberPodListingPublic: (isPublic) => set({ lastPodListingPublic: isPublic }),
      setPlayerSlots: (slots) => set({ playerSlots: slots }),
      setSpectators: (names) => set({ spectators: names }),
      setIsSpectator: (value) => set({ isSpectator: value }),
      setPlayerDisconnected: (pid) =>
        set((state) => {
          if (state.disconnectedPlayers.has(pid)) return {};
          const next = new Set(state.disconnectedPlayers);
          next.add(pid);
          return { disconnectedPlayers: next };
        }),
      setPlayerReconnected: (pid) =>
        set((state) => {
          if (!state.disconnectedPlayers.has(pid)) return {};
          const next = new Set(state.disconnectedPlayers);
          next.delete(pid);
          return { disconnectedPlayers: next };
        }),
      setActionPending: (pending) => set({ actionPending: pending }),
      setLatency: (ms) => set({ latencyMs: ms }),
      setStateWithheld: (notice) => set({ stateWithheld: notice }),

      startHosting: (settings, deck, serverUrl) => {
        const aiSeats = effectiveAiSeats(settings);
        const hostSession = captureHostSession(settings, aiSeats);
        // Clean up any existing hosting session (server or P2P).
        closeHostWebSocket();
        disposeActiveP2PHost();
        if (activeBroker) {
          if (activeBrokerGameCode) {
            void activeBroker.unregister(activeBrokerGameCode).catch(() => {});
          }
          activeBroker.close();
          activeBroker = null;
          activeBrokerGameCode = null;
        }
        clearWsSession();
        gameStartedFired = false;
        hostReconnectAttempt = 0;

        set({
          hostIsPublic: settings.public,
          hostingStatus: "connecting",
          hostGameCode: null,
          hostSession,
          playerSlots: [],
          pendingGameRoute: null,
        });

        void openServerHostSocket(
          set,
          get,
          () => ({
            type: "CreateGameWithSettings",
            data: {
              deck: asDeckPayload(deck),
              display_name: settings.displayName,
              public: settings.public,
              password: settings.password || null,
              timer_seconds: settings.timerSeconds,
              player_count: settings.formatConfig.max_players,
              match_config: {
                match_type: settings.matchType,
                loop_detection: settings.loopDetection,
              },
              format_config: settings.formatConfig,
              ai_seats: aiSeats.map(aiSeatRequest),
              room_name: settings.roomName,
              start_when_full: settings.startWhenFull,
              ranked: settings.ranked,
              requested_code: settings.requestedCode ?? null,
            },
          }),
          () => attemptServerHostReconnect(set, get),
          serverUrl,
          null,
          settings.requestedCode,
          aiSeats.length === settings.formatConfig.max_players - 1 ? aiSeats.map((seat) => ({
            playerId: seat.seatIndex,
            kind: {
              type: "Ai",
              data: { difficulty: seat.difficulty, deck: seat.deck ?? aiSeatDeckChoice(seat.deckName) },
            },
          })) : undefined,
        );
      },

      resumeServerHosting: () => {
        if (hostSocket || get().hostingStatus !== "idle") {
          return get().hostingStatus !== "idle";
        }

        const session = loadWsSession();
        // No comparison against `hostingServer`: the persisted session IS the
        // record of which server this game was hosted on, and a game hosted on
        // a server other than the browsing anchor is now an ordinary case, not
        // a reason to refuse the resume.
        if (!session?.hostSession) {
          return false;
        }

        gameStartedFired = false;
        hostReconnectAttempt = 0;
        set({
          hostIsPublic: session.hostIsPublic ?? false,
          hostingStatus: "connecting",
          hostGameCode: null,
          hostSession: session.hostSession,
          pendingGameRoute: null,
          playerSlots: [],
        });

        void openServerHostSocket(
          set,
          get,
          () => ({
            type: "Reconnect",
            data: {
              game_code: session.gameCode,
              player_token: session.playerToken,
              full_key: session.fullKey,
            },
          }),
          () => attemptServerHostReconnect(set, get),
          session.serverUrl,
          session,
        );

        return true;
      },

      cancelHosting: () => {
        p2pHostingAttempt += 1;
        // A closed host socket leaves the room alive for the reconnect grace.
        if (hostSocket?.ws.readyState === WebSocket.OPEN) {
          stopSeatRemovalRecovery(hostSocket);
          abandonThenClose(hostSocket.ws);
          hostSocket = null;
        }
        closeHostWebSocket();
        disposeActiveP2PHost();
        if (activeBroker) {
          if (activeBrokerGameCode) {
            void activeBroker.unregister(activeBrokerGameCode).catch(() => {});
          }
          activeBroker.close();
          activeBroker = null;
          activeBrokerGameCode = null;
        }
        gameStartedFired = false;
        hostReconnectAttempt = 0;
        clearWsSession();
        set({
          hostGameCode: null,
          hostIsPublic: false,
          hostingStatus: "idle",
          hostSession: null,
          playerSlots: [],
          pendingGameRoute: null,
        });
      },

      clearPendingGameRoute: () => set({ pendingGameRoute: null }),

      openBroker: async (req, signal) => {
        const attempt = ++brokerOpenAttempt;
        const isStale = () => attempt !== brokerOpenAttempt || signal?.aborted === true;
        if (activeBroker) {
          activeBroker.close();
          activeBroker = null;
          activeBrokerGameCode = null;
        }
        const url = get().hostingServer;
        if (url === null) {
          console.error("[openBroker] no hosting server selected");
          return null;
        }
        let broker: BrokerClient | null = null;
        try {
          broker = await openBrokerClient(url);
          if (isStale()) {
            broker.close();
            return null;
          }
          const registered = await broker.registerHost(req);
          if (isStale()) {
            broker.close();
            return null;
          }
          activeBroker = broker;
          activeBrokerGameCode = registered.gameCode;
          return { broker, gameCode: registered.gameCode };
        } catch (err) {
          // registerHost can reject after openBrokerClient already opened the
          // socket; activeBroker is only assigned once both succeed, so
          // closing here is what closeBroker() would otherwise never reach.
          broker?.close();
          console.error("[openBroker] failed:", err);
          toastLobbyCapabilityRefusal(get, err);
          return null;
        }
      },

      closeBroker: (broker) => {
        broker.close();
        if (activeBroker === broker) {
          activeBroker = null;
          activeBrokerGameCode = null;
        }
      },

      getBroker: () => {
        if (activeBroker && activeBrokerGameCode) {
          return { broker: activeBroker, gameCode: activeBrokerGameCode };
        }
        return null;
      },

      startP2PHostingSession: async (settings, deck, opts) => {
        const attempt = ++p2pHostingAttempt;
        const isCurrentAttempt = () => p2pHostingAttempt === attempt;
        const aiSeats = effectiveAiSeats(settings);
        const hostSession = captureHostSession(settings, []);
        closeHostWebSocket();
        clearWsSession();
        gameStartedFired = false;
        hostReconnectAttempt = 0;

        const resetFailedHosting = () => {
          if (!isCurrentAttempt()) return;
          set({
            hostIsPublic: false,
            hostingStatus: "idle",
            hostGameCode: null,
            hostSession: null,
            playerSlots: [],
          });
        };

        set({
          hostIsPublic: opts.brokerUrl !== null && settings.public,
          hostingStatus: "connecting",
          hostGameCode: null,
          hostSession,
          pendingGameRoute: null,
        });

        let broker: BrokerClient | null = null;
        let brokerGameCode: string | null = null;
        let destroyHostedRoom: (() => void) | null = null;
        let adapter: P2PHostAdapter | null = null;
        const releaseAttempt = () => {
          if (adapter) {
            if (activeP2PHostAdapter === adapter) {
              disposeActiveP2PHost();
            } else {
              adapter.dispose();
            }
          } else {
            destroyHostedRoom?.();
          }
          if (broker) {
            if (brokerGameCode) {
              void broker.unregister(brokerGameCode).catch(() => {});
            }
            broker.close();
            if (activeBroker === broker) {
              activeBroker = null;
              activeBrokerGameCode = null;
            }
          }
        };

        try {
          const [{ hostRoom }, { P2PHostAdapter }] = await Promise.all([
            import("../network/connection"),
            import("../adapter/p2p-adapter"),
          ]);
          if (!isCurrentAttempt()) return false;

          if (activeP2PHostAdapter) {
            activeP2PHostAdapter.dispose();
            activeP2PHostAdapter = null;
            activeP2PHostGameId = null;
          }

          let nativeP2P: { expectedServerVersion?: string } | undefined;
          const nativeEngineKey = nativeEngineKeyForCurrentOrigin();
          if (
            nativeEngineKey
            && canAttemptNativeEngine(usePreferencesStore.getState().nativeEngineEnabled)
          ) {
            try {
              await ensureNativeEngine(nativeEngineKey);
              if (!isCurrentAttempt()) return false;
              nativeP2P = {
                expectedServerVersion:
                  "release" in nativeEngineKey ? nativeEngineKey.release.version : undefined,
              };
            } catch (err) {
              console.warn("[P2P] native engine unavailable; using WASM host", err);
            }
          }
          if (!isCurrentAttempt()) return false;

          const host = await hostRoom(undefined, {});
          destroyHostedRoom = () => host.destroy();
          if (!isCurrentAttempt()) {
            releaseAttempt();
            return false;
          }
          if (opts.brokerUrl !== null) {
            broker = await openBrokerClient(opts.brokerUrl);
            if (!isCurrentAttempt()) {
              releaseAttempt();
              return false;
            }
            const registered = await broker.registerHost({
              hostPeerId: host.peer.id,
              displayName: get().displayName || "Host",
              public: settings.public,
              password: settings.password || null,
              timerSeconds: null,
              playerCount: settings.formatConfig.max_players,
              matchConfig: {
                match_type: settings.matchType,
                loop_detection: settings.loopDetection,
              },
              formatConfig: settings.formatConfig,
              roomName: opts.roomName ?? null,
              draftMetadata: null,
              startWhenFull: settings.startWhenFull,
              ranked: settings.ranked,
              requestedCode: settings.requestedCode,
            });
            brokerGameCode = registered.gameCode;
            if (!isCurrentAttempt()) {
              releaseAttempt();
              return false;
            }
            // A pre-10 broker drops `requested_code` and mints its own code,
            // which no Discord guest link names: withdraw that listing.
            if (
              settings.requestedCode !== undefined
              && registered.gameCode !== settings.requestedCode
            ) {
              get().showToast(i18n.t("multiplayer:botLink.codeUnsupported"));
              releaseAttempt();
              resetFailedHosting();
              return false;
            }
            activeBroker = broker;
            activeBrokerGameCode = registered.gameCode;
          }

          const gameId = crypto.randomUUID();
          const p2pAdapter = new P2PHostAdapter(
            {
              player: asDeckPayload(deck),
              opponent: { main_deck: [], sideboard: [], commander: [], planar_deck: [], scheme_deck: [] },
              ai_decks: [],
            },
            host.peer,
            host.onGuestConnected,
            settings.formatConfig.max_players,
            settings.formatConfig,
            { match_type: settings.matchType, loop_detection: settings.loopDetection },
            undefined,
            broker ?? undefined,
            false,
            brokerGameCode ?? undefined,
            {
              gameId,
              roomCode: host.roomCode,
              hostDisplayName: get().displayName || undefined,
            },
            nativeP2P,
          );
          adapter = p2pAdapter;

          p2pAdapter.onEvent((event) => {
            if (!isCurrentAttempt()) return;
            if (event.type === "playerSlotsUpdated" || event.type === "lobbyProgress") {
              publishP2PHostSlots(p2pAdapter, set);
            } else if (event.type === "playerIdentity") {
              const names = new Map<number, string>();
              for (const [playerId, name] of Object.entries(event.playerNames ?? {})) {
                names.set(Number(playerId), name);
              }
              set({ playerNames: names });
            } else if (event.type === "roomFull") {
              if (settings.startWhenFull) {
                void startActiveP2PHostGame(set).catch((err) => {
                  get().showToast(err instanceof Error ? err.message : String(err));
                });
              } else {
                get().showToast("Room full — ready to start!");
              }
            } else if (event.type === "error") {
              get().showToast(event.message);
            }
          });

          activeP2PHostAdapter = p2pAdapter;
          activeP2PHostGameId = gameId;

          await p2pAdapter.initialize();
          if (!isCurrentAttempt()) {
            releaseAttempt();
            return false;
          }
          destroyHostedRoom = null;

          publishP2PHostSlots(p2pAdapter, set);
          set({
            hostIsPublic: opts.brokerUrl !== null && settings.public,
            hostingStatus: "waiting",
            hostGameCode: host.roomCode,
            hostSession,
            // P2P/broker hosting has no advertised game-server URL. Clear any
            // serverInfo left by a prior online-host session so the P2P share
            // string is the bare room code, never a stale `code@<old-server>`.
            serverInfo: null,
          });

          for (const seat of aiSeats) {
            const choice = seat.deck ?? aiSeatDeckChoice(seat.deckName);
            recordHostedAiSleeve(hostSession, seat.seatIndex, choice,
              settings.localSleeves?.[seat.seatIndex] ?? [], undefined, seat.deckId);
            // An admitted human keeps this seat; a stale AI assignment succeeds
            // without seating that AI, and setup continues with the other seats.
            await p2pAdapter.applySeatMutation({
              type: "SetKind",
              data: {
                seatIndex: seat.seatIndex,
                expectedKind: { type: "WaitingHuman" },
                kind: {
                  type: "Ai",
                  data: {
                    difficulty: seat.difficulty,
                    deck: choice,
                  },
                },
              },
            });
            if (!isCurrentAttempt()) {
              releaseAttempt();
              return false;
            }
          }

          return true;
        } catch (err) {
          releaseAttempt();
          if (!isCurrentAttempt()) return false;
          console.error("[startP2PHostingSession] failed:", err);
          if (
            err instanceof AdapterError
            && err.code === AdapterErrorCode.NOT_INITIALIZED
          ) {
            get().showToast(err.message);
          } else if (
            err instanceof BrokerRequestError
            && err.code === "code_in_use"
          ) {
            get().showToast(i18n.t("multiplayer:botLink.codeInUse"));
          }
          toastLobbyCapabilityRefusal(get, err);
          resetFailedHosting();
          return false;
        }
      },

      takeActiveP2PHost: (gameId) => {
        if (!activeP2PHostAdapter || activeP2PHostGameId !== gameId) return null;

        const adapter = activeP2PHostAdapter;
        activeP2PHostAdapter = null;
        activeP2PHostGameId = null;
        return adapter;
      },

      seatMutateAsync: async (mutation, localSleeve, deckId) => {
        if (mutation.type !== "Start") requirePublishedServerSeats(get().hostSession);
        await runHostedSeatMutation(mutation, set, get, localSleeve, deckId);
      },

      seatMutate: (mutation) => {
        void get()
          .seatMutateAsync(mutation)
          .catch((err) => {
            console.error("[seatMutate]", mutation.type, err);
            get().showToast(err instanceof Error ? err.message : String(err));
          });
      },

      startLobbyWithCurrentPlayers: async () => {
        requirePublishedServerSeats(get().hostSession);
        const waiting = get()
          .playerSlots.filter((slot) => slot.kind.type === "WaitingHuman")
          .sort((a, b) => b.playerId - a.playerId);
        // Removing from highest to lowest keeps the remaining indices valid.
        for (const slot of waiting) {
          await runHostedSeatMutation({ type: "Remove", data: { seatIndex: slot.playerId } }, set, get);
        }
        await runHostedSeatMutation({ type: "Start" }, set, get);
      },

      ensureSubscriptionSocket: async (url) => {
        // The protocol window, decided before the socket. A directory-listed
        // authority arrives with its versions already confirmed against that
        // server's own `/info` at announce time, so a verdict exists before any
        // handshake — and opening a socket to a server whose lobby version this
        // client cannot speak, ON THE VERSIONS THAT SERVER LAST ANNOUNCED, can
        // only produce a rejected handshake and a toast. The qualifier is load
        // bearing: the verdict is a snapshot, so a server that upgrades is
        // refused for up to the announce interval plus the directory TTL after
        // the next `LobbyView` mount (~6 min today); there is no timer, so a
        // session that never remounts the lobby keeps the verdict. That is the
        // cost of deciding before the socket, and the escape hatch below is
        // what makes it recoverable. The verdict is READ here, never recomputed:
        // `serverProtocolRejection` stays the only protocol-window authority
        // and `serverDirectory.ts` is the only place it is applied to a row.
        //
        // Keyed through `unshadowedDirectorySources`, NOT through the raw
        // `directorySources` field. The field is the unfiltered projection, so
        // a URL the user hand-added — or a preset URL — that the directory also
        // lists would otherwise be matched here and refused a socket,
        // contradicting the rule that preset and hand-added sources are judged
        // at the handshake. Pinning a listed server as your own is the
        // deliberate escape hatch: you opt back into the handshake's verdict,
        // which is the same authority applied to the identity the server
        // actually presents rather than the one it announced.
        //
        // Placed BEFORE `channelFor`: no channel is created and no
        // `sourceStatus` row is written, so a gated server does not read as
        // "offline" and does not light the degraded-sources chip.
        if (!canOpenLobbySocket(get(), url)) return null;
        const channel = channelFor(url);
        // Fast path: handle is live and currently has a connected socket.
        const existing = channel.reconnect?.current();
        if (existing && existing.ws.readyState === WebSocket.OPEN) {
          return existing;
        }
        // Deduped first-open promise: concurrent callers await the same
        // `withReconnect` bootstrapping without racing handshakes.
        if (channel.firstOpen) return channel.firstOpen;

        channel.firstOpen = new Promise<PhaseSocket | null>((resolve) => {
          let settled = false;
          const settle = (val: PhaseSocket | null) => {
            if (settled) return;
            settled = true;
            resolve(val);
          };

          channel.reconnect = withReconnect(
            (attempt) => {
              // The announced key for this dial, resolved BEFORE the socket is
              // opened and latched into whatever report follows. `null` for a
              // preset, a hand-added source or a shadowed listing — those are
              // never reported, both because the directory would drop them and
              // because a private address must not leave this machine.
              const announced = announcedUrlFor(get(), url);
              // The full handshake round trip, not a ping: `openPhaseSocket`
              // resolves only after `ServerHello` is parsed, validated against
              // the protocol window, and `ClientHello` is sent. That is the
              // quantity the directory's histogram edges are scaled for.
              const startedAt = Date.now();
              // The shared subscription socket carries lobby frames only —
              // `SubscribeLobby`, P2P guest resolution and tournament RPCs. Declaring
              // the surface keeps it usable against a server whose full-game
              // protocol has drifted from this build's, which is the whole point
              // of versioning the lobby separately. Server-run hosting and
              // joining open their own sockets and keep the exact-match window.
              return openPhaseSocket(url, { surface: "lobby" })
                .then((socket) => {
                  // This socket is idle in both directions between room
                  // churn, so the edge closes it and `withReconnect` re-dials
                  // — blanking the visible player count each cycle.
                  const stopKeepalive = startSocketKeepalive(socket.ws);
                  socket.ws.addEventListener("close", stopKeepalive, {
                    once: true,
                  });
                  // FIRST attempt only. `scheduleRetry` bumps the index before
                  // re-invoking this factory, and a successful open resets it
                  // to 0 — so a re-dial always arrives as `attempt >= 1` and
                  // reports NOTHING. The cadence is therefore one outcome per
                  // channel HANDLE, recorded at its first open, and none on any
                  // re-dial: a flapping server contributes one report per
                  // handle rather than drowning the window in identical
                  // retries.
                  if (announced !== null && attempt === 0) {
                    reportConnectOutcome(announced, "connect_ok", Date.now() - startedAt);
                  }
                  return socket;
                })
                .catch((err) => {
                  if (announced !== null && attempt === 0) {
                    reportConnectOutcome(announced, "connect_fail");
                  }
                  // Protocol mismatch is not retryable — surface the toast
                  // on the *first* handshake attempt, then let
                  // `withReconnect` treat subsequent attempts as plain
                  // errors (they'll keep rejecting until "offline" fires).
                  if (
                    err instanceof HandshakeError &&
                    err.kind === "protocol_mismatch"
                  ) {
                    get().showToast(err.message);
                  }
                  throw err;
                });
            },
            {
              // One retry on the initial open (~500ms to "offline") so the
              // user sees the `ServerOfflinePrompt` quickly when the server
              // is down, rather than after 6.5s of exponential backoff. The
              // prompt's "Keep trying" button remounts `LobbyView` and
              // starts a fresh retry cycle — recovery stays available.
              attempts: 1,
              onStateChange: (state) => {
                if (state === "open") {
                  const socket = channel.reconnect?.current() ?? null;
                  if (socket) {
                    setSourceStatus(set, get, url, {
                      state,
                      serverInfo: socket.serverInfo,
                      // A reconnect hands us a brand-new socket that has
                      // sent no `PlayerCount` yet. Carrying the pre-drop
                      // number over would advertise a count no live socket
                      // is backing; the next frame fills it in.
                      playerCount: null,
                    });
                    // `serverInfo` is the *hosting* server's identity — the
                    // LobbyOnly-vs-Full host branch reads it. Another
                    // source's handshake must not overwrite it.
                    if (url === get().hostingServer) {
                      set({ serverInfo: socket.serverInfo });
                    }
                    // Re-attach this channel's multiplexed listeners if any
                    // subscriber still wants them — see
                    // `shouldAttachListeners` for why a tournament subscriber
                    // alone is reason enough, and why a channel opened only to
                    // carry a `CODE@host` RPC is not. The first snapshot from
                    // the server overwrites the cached ones; stale data is not
                    // authoritative across a reconnect.
                    if (shouldAttachListeners(get, url)) {
                      attachLobbyListener(set, get, channel, url, socket);
                      // Same socket, same condition, same lifetime: the
                      // ambient listener has to follow the reconnect too,
                      // or this source silently stops reporting its player
                      // count and its `PasswordRequired` frames.
                      attachAmbientListener(set, get, channel, url, socket);
                    }
                  }
                  settle(socket);
                } else if (state === "reconnecting") {
                  // The row is rewritten, not merged: leaving `"open"` drops
                  // this source's `serverInfo` AND its player count, because
                  // the socket that reported them is gone.
                  setSourceStatus(set, get, url, {
                    state,
                    serverInfo: null,
                    playerCount: null,
                  });
                  // In-flight RPCs would otherwise hang until their own
                  // timeout. Abort them now so the caller can branch
                  // immediately. New RPCs registered after this point
                  // use fresh controllers and are unaffected.
                  for (const ac of channel.pendingRpcAborts) ac.abort();
                  channel.pendingRpcAborts.clear();
                  // Drop the handles to the old socket's listeners; all three
                  // are re-bound on the next "open". Not invoked: the old
                  // socket is gone, and `subscribeLobbyOver`'s detach is
                  // `readyState`-guarded, so calling it could only remove
                  // listeners from a socket that is being discarded anyway.
                  channel.attachDetach = null;
                  channel.ambientDetach = null;
                  channel.tournamentDetach = null;
                  // Both caches are per-socket-generation; a reconnect must not
                  // seed a new subscriber from a pre-drop snapshot.
                  channel.snapshot = null;
                  channel.tournamentSnapshot = null;
                } else if (state === "offline") {
                  // Reconnect exhausted. This source is degraded; the others
                  // keep streaming. `ensureSubscriptionSocket` resolves
                  // `null` so the caller renders a fallback. Also drain any
                  // stragglers that joined between reconnecting and offline.
                  setSourceStatus(set, get, url, {
                    state,
                    serverInfo: null,
                    playerCount: null,
                  });
                  for (const ac of channel.pendingRpcAborts) ac.abort();
                  channel.pendingRpcAborts.clear();
                  settle(null);
                }
              },
            },
          );
        }).finally(() => {
          channel.firstOpen = null;
        });

        return channel.firstOpen;
      },

      resolveP2PBroker: async (anchor) => {
        let url = anchor !== null && get().sourceStatus.get(anchor)?.serverInfo?.mode !== "Full"
          ? anchor
          : OFFICIAL_MULTIPLAYER_SERVER_URL;
        let socket = await get().ensureSubscriptionSocket(url);
        if (socket?.serverInfo.mode === "Full") {
          url = OFFICIAL_MULTIPLAYER_SERVER_URL;
          socket = await get().ensureSubscriptionSocket(url);
        }
        return { url, socket };
      },

      closeSubscriptionSocket: () => {
        lobbySubscribers.clear();
        ambientSubscribers.clear();
        // Unconditional teardown, all three subscriber kinds. `closeChannel`
        // aborts each channel's RPCs and drops its listeners and caches.
        tournamentSubscribers.clear();
        for (const url of [...subscriptionChannels.keys()]) {
          closeChannel(set, get, url);
        }
      },
      resolveGuest: async (code, origin, password) =>
        withOriginSocket(set, get, origin.url, (socket, signal) =>
          resolveGuestOver(socket, code, password, {
            signal,
            // The broker rejects a blank display_name on the resolve frame
            // (required-label rule) and the worker shell drops it without a
            // reply — the guest then times out at deck-select. Always carry
            // the player's name so the frame validates.
            displayName: get().displayName || "Player",
          }),
        ),

      lookupJoinTarget: async (code, origin, password, { signal } = {}) => {
        const unavailable: ConnectionLostResult = {
          ok: false,
          reason: "connection_lost",
          message: "Lobby connection unavailable. Check your server address.",
        };
        if (signal?.aborted || !canOpenLobbySocket(get(), origin.url)) return unavailable;
        // Bare Error replies carry no game code, so prefer a socket owned by
        // this lookup. A full server can refuse the extra WebSocket upgrade.
        let socket: PhaseSocket;
        try {
          socket = await openPhaseSocket(origin.url, { surface: "lobby", signal });
        } catch (err) {
          if (signal?.aborted || (err instanceof HandshakeError && err.kind === "aborted")) {
            return unavailable;
          }
          const channel = subscriptionChannels.get(origin.url);
          const shared = channel?.reconnect?.current();
          if (channel && shared?.ws.readyState === WebSocket.OPEN) {
            // The lookup handles its own password response, so the ambient
            // dialog stays shut. No signal here: the reply still arrives after
            // the caller has moved on (the caller ignores it), and it must
            // stay owned. A repeat of the same request waits for that reply.
            const key = `${code}\n${password ?? ""}`;
            let pending = channel.sharedLookups.get(key);
            if (!pending) {
              pending = lookupJoinTargetOver(shared, code, password)
                .catch(() => unavailable)
                .finally(() => channel.sharedLookups.delete(key));
              channel.sharedLookups.set(key, pending);
            }
            return pending;
          }
          if (err instanceof HandshakeError && err.kind === "protocol_mismatch") {
            get().showToast(err.message);
          }
          return unavailable;
        }

        // An abort closes the transport before a superseding Watch dials.
        let closed = false;
        const close = () => {
          if (closed) return;
          closed = true;
          socket.close();
        };
        try {
          const lookup = lookupJoinTargetOver(socket, code, password, { signal });
          signal?.addEventListener("abort", close, { once: true });
          if (signal?.aborted) close();
          return await lookup;
        } catch {
          return unavailable;
        } finally {
          signal?.removeEventListener("abort", close);
          close();
        }
      },

      subscribeAmbientLobby: (onFrame) => {
        ambientSubscribers.add(onFrame);
        return () => {
          ambientSubscribers.delete(onFrame);
        };
      },

      subscribeLobby: async (onUpdate) => {
        // Register before dialing: each channel's "open" handler attaches its
        // own listener when subscribers exist, so a source that connects
        // while we are still awaiting a slower one starts streaming at once.
        lobbySubscribers.add(onUpdate);
        const sources = lobbySources(get());
        const sockets = await Promise.all(
          sources.map((source) => get().ensureSubscriptionSocket(source.url)),
        );

        let anyOpen = false;
        sources.forEach((source, index) => {
          const socket = sockets[index];
          if (!socket) return;
          anyOpen = true;
          const channel = channelFor(source.url);
          // First subscriber attaches this channel's listener. Later
          // subscribers ride the same upstream attachment — sending
          // `SubscribeLobby` again per subscriber, then detaching on their
          // own cleanup, would send `UnsubscribeLobby` on the shared socket
          // and silence every other subscriber (the ref-counting bug this
          // structure fixes) — and are seeded from the cached snapshot so
          // they don't wait on the next server push to render anything.
          // The attach test is on the LOBBY handle specifically: a
          // tournament subscriber may already have attached this channel's
          // listeners, in which case re-attaching would re-send
          // `SubscribeLobby` on a socket that is already in the broker's
          // delivery set. Either way a cached snapshot seeds this subscriber
          // so it renders without waiting for the next server push.
          if (channel.attachDetach === null) {
            attachLobbyListener(set, get, channel, source.url, socket);
            attachAmbientListener(set, get, channel, source.url, socket);
          } else if (channel.snapshot) {
            onUpdate(channel.snapshot, source);
          }
        });

        // Only "every source is unreachable" is an offline lobby. A single
        // degraded authority leaves the rest browsable. This waits for the
        // slowest source's first open before answering, which is bounded by
        // the handshake timeout; listings from faster sources have already
        // streamed to the subscriber by then.
        if (!anyOpen) {
          lobbySubscribers.delete(onUpdate);
          return null;
        }

        return () => {
          lobbySubscribers.delete(onUpdate);
          // Releases only the channels this departure actually frees — see
          // `shouldAttachListeners`.
          releaseLobbySubscription(get);
        };
      },

      subscribeTournaments: async (handlers) => {
        // One authority, not every browsed source — see
        // `tournamentBroadcastUrl`. Registering before dialing mirrors
        // `subscribeLobby`: the channel's "open" handler consults
        // `shouldAttachListeners`, which has to see this subscriber.
        const url = tournamentBroadcastUrl(get);
        if (url === null) return null;
        tournamentSubscribers.add(handlers);
        const socket = await get().ensureSubscriptionSocket(url);
        if (!socket) {
          tournamentSubscribers.delete(handlers);
          return null;
        }
        const channel = channelFor(url);
        // First subscriber of EITHER kind puts `SubscribeLobby` on the wire.
        // That frame is not optional for tournaments: `AddSubscriber` is the
        // only path into the broker's delivery set, and its
        // `ToSelf(TournamentListUpdate)` is the only way this client ever
        // learns the list without waiting on someone else's mutation. When a
        // lobby subscriber already attached this channel, the frame is
        // already sent and the cached list seeds this subscriber instead.
        if (channel.attachDetach === null) {
          attachLobbyListener(set, get, channel, url, socket);
          attachAmbientListener(set, get, channel, url, socket);
        } else if (channel.tournamentSnapshot) {
          handlers.onListUpdate?.(channel.tournamentSnapshot);
        }
        return () => {
          tournamentSubscribers.delete(handlers);
          releaseLobbySubscription(get);
        };
      },

      createTournament: async (req) => {
        // `runTournamentRpc` is inlined here (its whole body is this url check
        // plus `withOriginSocket`) so the pre-send capability gate below can read
        // the SOCKET's negotiated `lobbyProtocolVersion` — the same authority the
        // gated RPCs read — and return the locally-produced `TournamentIncompatible`
        // that the generic `runTournamentRpc<T>` return shape cannot carry.
        const url = tournamentBroadcastUrl(get);
        if (url === null) {
          return {
            ok: false,
            reason: "connection_lost",
            message: "Lobby connection unavailable. Check your server address.",
          };
        }
        return withOriginSocket(set, get, url, async (socket, signal) => {
          // Refuse a match structure this broker cannot honor BEFORE any frame
          // is sent, so an explicit Bo1 head-to-head choice is never silently
          // run as Bo3 by a pre-v8 broker (which discards `match_type`). Reads
          // the exact socket's advertised version; an absent one predates v8, so
          // it fails closed. Mirrors the local `not_authorized` refusal — a
          // broker-advertised fact, nothing on the wire.
          const version = socket.serverInfo.lobbyProtocolVersion;
          if (
            matchTypeNeedsCapability(req.arity, req.matchType) &&
            (version === undefined || version < MIN_LOBBY_PROTOCOL_FOR_MATCH_TYPE)
          ) {
            return {
              ok: false,
              reason: "incompatible",
              neededLobbyVersion: MIN_LOBBY_PROTOCOL_FOR_MATCH_TYPE,
              // Non-localized fallback for logs/non-UI consumers. The user-facing
              // copy is rendered from the typed `neededLobbyVersion` via the
              // `errors.incompatible` catalog entry, not from this string.
              message: `The selected match structure needs a server speaking lobby protocol ${MIN_LOBBY_PROTOCOL_FOR_MATCH_TYPE}; this one speaks ${version ?? "an older version"} and would apply its default structure instead. Nothing was sent.`,
            };
          }
          const result = await createTournamentOver(socket, req, { signal });
          if (result.ok) {
            // Keyed by the code in the REPLY: `CreateTournament` carries no
            // client-chosen code (the broker mints it), so the reply is the
            // only authority for which tournament this token opens.
            set((state) => ({
              tournamentCredentials: rememberTournamentCredential(
                state.tournamentCredentials,
                result.value.code,
                {
                  organizerToken: result.value.organizer_token,
                  // The broker this organizer token was minted against — `url` is
                  // the socket's origin, captured at RPC entry. Binds the bearer
                  // so a later host switch cannot send it to a different server.
                  organizerOrigin: url,
                  // Guarded, not merely read: the reply TYPE marks
                  // `expires_at_ms` required, but a pre-v6 broker omits it and
                  // the field is `undefined` at this trust boundary. No expiry
                  // stored means rotation never fires for this credential.
                  ...(isFiniteNumber(result.value.expires_at_ms)
                    ? { organizerTokenExpiresAtMs: result.value.expires_at_ms }
                    : {}),
                },
              ),
            }));
          }
          return result;
        });
      },

      joinTournament: async (code, displayName) =>
        runTournamentRpc(set, get, async (socket, signal, origin) => {
          // Captured BEFORE the await so the credential records the key that
          // was actually sent, not whatever `playerId` reads as afterwards.
          const playerKey = get().playerId;
          const result = await joinTournamentOver(
            socket,
            code,
            playerKey,
            displayName || get().displayName || "Player",
            { signal },
          );
          if (result.ok) {
            set((state) => ({
              tournamentCredentials: rememberTournamentCredential(
                state.tournamentCredentials,
                result.value.code,
                {
                  playerToken: result.value.player_token,
                  playerKey,
                  // The broker this entrant token was minted against — binds the
                  // bearer to its origin (same reasoning as the organizer mint).
                  playerOrigin: origin,
                  // Guarded for the same reason as the organizer mint above.
                  ...(isFiniteNumber(result.value.expires_at_ms)
                    ? { playerTokenExpiresAtMs: result.value.expires_at_ms }
                    : {}),
                },
              ),
            }));
          }
          return result;
        }),

      getTournament: async (code) =>
        runTournamentRpc(set, get, (socket, signal) =>
          getTournamentOver(socket, code, { signal }),
        ),

      startTournamentRound: async (code) =>
        runGatedTournamentRpc(set, get, code, "organizer", (socket, token, signal) =>
          startTournamentRoundOver(socket, code, token, { signal }),
        ),

      endTournament: async (code) =>
        runGatedTournamentRpc(set, get, code, "organizer", (socket, token, signal) =>
          endTournamentOver(socket, code, token, { signal }),
        ),

      reportMatchResult: async (code, pairingId, outcome) =>
        runGatedTournamentRpc(set, get, code, "player", (socket, token, signal) =>
          reportMatchResultOver(socket, code, pairingId, token, outcome, {
            signal,
          }),
        ),

      dropFromTournament: async (code) =>
        runGatedTournamentRpc(set, get, code, "player", (socket, token, signal) =>
          dropFromTournamentOver(socket, code, token, { signal }),
        ),
    }),
    {
      name: "phase-multiplayer",
      version: 7,
      // v0/v1 → v2: official hosted lobby addresses are deployment defaults,
      // not user intent. A self-hosted build must move returning browsers from
      // the official lobby to its configured default while preserving explicit
      // custom/self-hosted addresses.
      //
      // v2 → v3: same rule, re-applied because the official set now spans a
      // broker PER RELEASE CHANNEL. Without this bump a returning preview
      // browser keeps its persisted production address, and detectServerUrl
      // honours any valid stored address, so it would silently stay pinned to a
      // lobby its build cannot handshake with. Re-running the same migration
      // repoints it at this channel's broker; a user-typed non-official address
      // is still preserved.
      //
      // v3 → v4: the host-setup selector dropped its standalone "On"
      // loop-detection choice. A `lastHostConfig.loopDetection` of `{ type:
      // "On" }` persisted under an older build is forwarded to `Interactive`
      // (its surviving semantics) rather than left to silently fall back to
      // `Off` on next read.
      //
      // v4 → v5: persisted host configurations used to retain a serialized
      // `FormatConfig`. Project it onto the current engine registry while
      // retaining only user-editable fields, so engine protocol shape changes
      // (such as `deck_size: 100` becoming `{ type: "Exactly", data: 100 }`)
      // cannot leave hosting stuck before GameCreated.
      //
      // v5 → v6: the single `serverAddress` splits into `hostingServer` (where
      // this client hosts and registers) and `userLobbySources` (the
      // authorities it browses). A hand-typed address becomes both; an
      // official or build-default address is already derived as a preset, so
      // it becomes the hosting server only.
      //
      // v6 → v7: tournament bearer credentials leave this localStorage-backed
      // persist for sessionStorage (secrets must not sit at rest in
      // localStorage). The migration strips any a pre-v7 build wrote here;
      // `partialize` no longer emits them and a dedicated sessionStorage sync
      // (below the store) owns them.
      migrate: migratePersistedMultiplayerState,
      // Persisted state is external input. Migration only runs when the schema
      // version changes, so hydrate current-version blobs through the same
      // normalizer before the store exposes them to host setup.
      merge: (persisted, current) => {
        const saved = persisted && typeof persisted === "object"
          ? persisted as Partial<MultiplayerState>
          : {};
        return {
          ...current,
          ...saved,
          displayName:
            typeof saved.displayName === "string"
              ? saved.displayName
              : current.displayName,
          lastHostConfig: normalizeRememberedHostConfig(saved.lastHostConfig),
          // Tournament credentials are NEVER hydrated from this localStorage
          // blob (v7): they live in sessionStorage now. Forcing the in-memory
          // initial here — after `...saved` — guarantees a stray or
          // pre-migration localStorage copy cannot win;
          // `hydrateSessionTournamentCredentials` (below the store) fills the
          // real value right after creation.
          tournamentCredentials: current.tournamentCredentials,
          userLobbySources: normalizeUserLobbySources(saved.userLobbySources),
          disabledDirectorySources: normalizeDisabledDirectorySources(
            saved.disabledDirectorySources,
          ),
          // `null` is a meaningful stored value (direct-codes mode), so it is
          // honoured; anything else that is not a valid URL falls back to the
          // initial hosting server rather than leaving the store unusable.
          hostingServer:
            typeof saved.hostingServer === "string" && isValidWebSocketUrl(saved.hostingServer)
              ? saved.hostingServer
              : saved.hostingServer === null
                ? null
                : current.hostingServer,
          // Only the two modes are accepted; anything else (including an
          // absent key) reads as "never chosen", so the page's
          // `hostingServer`-derived fallback still applies.
          connectionMode:
            saved.connectionMode === "server" || saved.connectionMode === "p2p"
              ? saved.connectionMode
              : null,
          lastPodListingPublic:
            typeof saved.lastPodListingPublic === "boolean"
              ? saved.lastPodListingPublic
              : null,
        };
      },
      partialize: (state) => ({
        playerId: state.playerId,
        displayName: state.displayName,
        hostingServer: state.hostingServer,
        connectionMode: state.connectionMode,
        userLobbySources: state.userLobbySources,
        // No persist version bump: an absent key hydrates through `merge` to
        // the initial `[]`, and an older build reading a newer blob spreads a
        // key it never reads and drops it on its next write. A bump would only
        // force `migratePersistedMultiplayerState` to grow an arm that does
        // nothing. `directorySources` / `directoryFetchedAtMs` stay out — the
        // projection is rebuilt each session, never persisted.
        disabledDirectorySources: state.disabledDirectorySources,
        lastHostConfig: state.lastHostConfig,
        lastPodListingPublic: state.lastPodListingPublic,
        // `tournamentCredentials` is deliberately ABSENT: these are bearer
        // secrets and must not be written to localStorage. They persist to
        // sessionStorage instead — see `hydrateSessionTournamentCredentials`
        // and the subscription just below the store.
      }),
    },
  ),
);

// ── Tournament credentials: sessionStorage, not localStorage ───────────────
//
// Bearer secrets (`organizer_token` / `player_token`) must not sit at rest in
// localStorage, where any same-origin script can read them for the life of the
// browser profile. They live in sessionStorage instead: preserved across a
// refresh (an organizer keeps authority), cleared when the tab closes. This is
// a separate persistence from the localStorage-backed `persist` above — the
// store's `partialize` omits the credentials and its `merge` never hydrates
// them from localStorage.

const TOURNAMENT_CREDENTIALS_SESSION_KEY = "phase-tournament-credentials";

/** Reads and validates the credential map from sessionStorage. Any failure
 *  (absent, quota, disabled, malformed) yields an empty map — credentials then
 *  simply do not survive, exactly as a fresh tab. */
function readSessionTournamentCredentials(): Record<string, TournamentCredential> {
  try {
    const raw = sessionStorage.getItem(TOURNAMENT_CREDENTIALS_SESSION_KEY);
    if (raw === null) return {};
    return normalizeTournamentCredentials(JSON.parse(raw));
  } catch {
    return {};
  }
}

/** Writes the credential map to sessionStorage, removing the key entirely when
 *  the map is empty so a cleared session leaves nothing behind. */
function writeSessionTournamentCredentials(
  credentials: Record<string, TournamentCredential>,
): void {
  try {
    if (Object.keys(credentials).length === 0) {
      sessionStorage.removeItem(TOURNAMENT_CREDENTIALS_SESSION_KEY);
      return;
    }
    sessionStorage.setItem(
      TOURNAMENT_CREDENTIALS_SESSION_KEY,
      JSON.stringify(credentials),
    );
  } catch {
    // Non-fatal: with no sessionStorage the credentials just do not survive a
    // refresh, which is a strictly safer failure than persisting them anyway.
  }
}

/**
 * Loads sessionStorage-persisted credentials into the store. Runs once at
 * module load, after `create` has finished localStorage hydration, so it is the
 * final word on the initial `tournamentCredentials` value. Idempotent and
 * exported so a test can drive it against a seeded sessionStorage.
 */
export function hydrateSessionTournamentCredentials(): void {
  const hydrated = readSessionTournamentCredentials();
  if (Object.keys(hydrated).length > 0) {
    useMultiplayerStore.setState({ tournamentCredentials: hydrated });
  }
}

hydrateSessionTournamentCredentials();

// Mirror every later change to the credential map back to sessionStorage. Keyed
// on identity: `rememberTournamentCredential` and the fan-out both return a new
// object only when the map actually changed, so unrelated store updates do not
// touch storage.
useMultiplayerStore.subscribe((state, prev) => {
  if (state.tournamentCredentials !== prev.tournamentCredentials) {
    writeSessionTournamentCredentials(state.tournamentCredentials);
  }
});

/** Longer than any real seat name; the lobby allows 20 characters. */
const MAX_SHOWN_NAME_LENGTH = 64;
const INVISIBLE_CHARACTERS = /[\p{Cc}\p{Cf}\p{Cs}\p{Z}\p{Default_Ignorable_Code_Point}\u2800]/gu;

/**
 * A direct P2P peer names itself without the lobby's checks, so its name can be
 * any JSON value, blank to the eye, or endless. `undefined` means the part that
 * would be shown has nothing to read. A shortened name loses its direction
 * controls, because the cut could drop the one that ends an override.
 */
function readableName(name: unknown): string | undefined {
  if (typeof name !== "string") return undefined;
  const characters = [...name];
  const shown = characters.slice(0, MAX_SHOWN_NAME_LENGTH).join("");
  if (!shown.replace(INVISIBLE_CHARACTERS, "")) return undefined;
  return characters.length > MAX_SHOWN_NAME_LENGTH ? `${shown.replace(/\p{Bidi_Control}/gu, "")}…` : name;
}

export function getPlayerDisplayName(
  playerId: number,
  myId?: number,
  fallback: "opponent" | "seat" = "opponent",
): string {
  if (playerId === myId) return i18n.t("game:player.you");
  const state = useMultiplayerStore.getState();
  const name = readableName(state.playerNames.get(playerId));
  if (name) return name;
  return i18n.t(`game:player.${fallback}`, { seat: playerId + 1 });
}

export function getOpponentDisplayName(playerId: number): string {
  return getPlayerDisplayName(playerId);
}
