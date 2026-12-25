import {
  useCallback,
  useEffect,
  useRef,
  useState,
  type Dispatch,
  type MutableRefObject,
  type SetStateAction,
} from "react";
import type { TFunction } from "i18next";
import { useTranslation } from "react-i18next";
import { useLocation, useNavigate } from "react-router";

import type { GameFormat, JoinTargetInfo, UniversesBeyondPolicy } from "../adapter/types";
import { usePreferencesStore } from "../stores/preferencesStore";
import { roomUniversesBeyondMismatch } from "../services/universesBeyond";
import { useAudioContext } from "../audio/useAudioContext";
import { DiscordBadge } from "../components/chrome/DiscordBadge";
import { ScreenChrome } from "../components/chrome/ScreenChrome";
import { useInShell } from "../components/chrome/ShellContext";
import { BrokerOfflinePrompt } from "../components/lobby/BrokerOfflinePrompt";
import { HostSetup } from "../components/lobby/HostSetup";
import type { LobbyGame } from "../components/lobby/GameListItem";
import { JoinErrorDialog } from "../components/lobby/JoinErrorDialog";
import { LobbyView } from "../components/lobby/LobbyView";
import { QueuePanel } from "../components/lobby/QueuePanel";
import { PlayerIdentityBanner } from "../components/lobby/PlayerIdentityBanner";
import { ServerOfflinePrompt } from "../components/lobby/ServerOfflinePrompt";
import { ConnectionToast } from "../components/multiplayer/ConnectionToast";
import { MenuParticles } from "../components/menu/MenuParticles";
import { MenuPanel, MenuShell } from "../components/menu/MenuShell";
import { menuButtonClass } from "../components/menu/buttonStyles";
import { MyDecks } from "../components/menu/MyDecks";
import {
  ACTIVE_DECK_KEY,
  loadActiveDeck,
  touchDeckPlayed,
} from "../constants/storage";
import { formatSuppliesDeck, isPlanechaseFamilyFormat } from "../data/formatRegistry";
import { DEFAULT_PILE_SOURCE, pileSeatDeck, pileSourceParam } from "../services/pileSource";
import { withSavedDeckLibraryOrSkip } from "../services/savedDeckTransaction";
import { parseRoomCode, stripPeerIdPrefix } from "../network/connection";
import { evaluateDeckCompatibility } from "../services/deckCompatibility";
import type { ParsedDeck } from "../services/deckParser";
import { captureLaunchDeck, submitParsedDeck, type LaunchDeckSnapshot } from "../services/deckSubmission";
import { launchAiGame } from "../services/aiGameLaunch";
import { loopDetectionModeToQuery } from "../game/loopDetectionMode";
import { bracketToEngineTier } from "../types/bracketEstimate";
import type { ActionableBotLink, BotLink, HostSeed, LiveCheck, MultiplayerView } from "./multiplayerPageState";
import {
  classifyCompatResult,
  clearStashedBotLink,
  hasContinuedOnStaleBuild,
  hostLinkSearch,
  markContinuedOnStaleBuild,
  parseBotLink,
  readStashedBotLinkOnce,
  stashBotLink,
} from "./multiplayerPageState";
import {
  checkDeployedBuild,
  isBuildUpdateInFlight,
  reloadIfNoLiveGame,
  updateToLatestBuild,
} from "../pwa/registerServiceWorker";
import { clearWsSession } from "../services/multiplayerSession";
import { installServerMetricsLifecycle } from "../services/serverMetrics";
import {
  adHocLobbySource,
  dedicatedHostServer,
  findLobbyGameByCode,
  hostingLobbySource,
  isServerCompatible,
  lobbySources,
  FORMAT_DEFAULTS,
  useMultiplayerStore,
  type ConnectionMode,
  type LobbySource,
} from "../stores/multiplayerStore";
import { useQueueStore } from "../stores/queueStore";
import { refreshServerDirectory } from "../services/serverDirectory";
import { DEFAULT_MULTIPLAYER_SERVER_URL, OFFICIAL_MULTIPLAYER_SERVER_URL } from "../config/multiplayerServer";
import {
  bindJoinedDraftPodVisit,
  DRAFT_OFFLINE_ERROR,
  isMultiplayerDraftPodLive,
  useMultiplayerDraftStore,
  type DraftSessionOpenOutcome,
} from "../stores/multiplayerDraftStore";
import { storedDraftErrorMessage, useDraftPodStore } from "../stores/draftPodStore";
import { assertNever } from "../utils/assertNever";
import { useGameStore, saveActiveGame } from "../stores/gameStore";
import { useCardDataStore } from "../stores/cardDataStore";
import { AI_DECK_RANDOM } from "../stores/preferencesStore";
import { useEffectiveOffline } from "../stores/connectivityStore";
import type { HostSettings } from "../components/lobby/HostSetup";

/** How long a Discord-link arrival waits for the service worker to move the
 * tab onto the deployed build before offering Refresh / Continue anyway. */
const BUILD_UPDATE_DEADLINE_MS = 15_000;

type BuildUpdateDialog =
  | { status: "updating" }
  | { status: "manual"; link: ActionableBotLink; arrival: number };

/** The player builds no deck for this format (engine-fixed or host-supplied pile). */
function isSuppliedFormat(format: GameFormat | undefined): boolean {
  return format !== undefined && formatSuppliesDeck(format);
}

/**
 * What a failed server-hosted join shows: the lobby's own readings first (a
 * compatibility refusal in the player's language; an address the native route
 * cannot name, or an offline refusal, as a failed join), then the one mapping
 * of stored error keys, which shows an adapter's or a server's text as written.
 */
function nativeDraftJoinRefusal(
  outcome: Extract<DraftSessionOpenOutcome, { status: "failed" }>,
  t: TFunction<"multiplayer">,
  draftT: TFunction<"draft">,
): string {
  if (outcome.code !== undefined) return draftT("podError.incompatible");
  if (outcome.error === null || outcome.error === DRAFT_OFFLINE_ERROR) return t("page.failedToJoinDraft");
  return storedDraftErrorMessage(draftT, outcome.error);
}

function parseViewParam(value: string | null): MultiplayerView {
  if (value === "host-setup" || value === "deck-select") return value;
  return "lobby";
}

function bindHostSleeve(settings: HostSettings, selection: LaunchDeckSnapshot): HostSettings {
  return selection.localSleeve
    ? { ...settings, localSleeves: { ...settings.localSleeves, 0: selection.localSleeve } }
    : settings;
}

async function prepareHostDeck(settings: HostSettings, selection: LaunchDeckSnapshot) {
  const format = settings.formatConfig.format;
  const { parsedDeck, presentation, bracket, combo } = selection;
  if (formatSuppliesDeck(format)) {
    const deck = await pileSeatDeck(format, settings.pile ?? DEFAULT_PILE_SOURCE, undefined, parsedDeck);
    return deck ? { ...deck, ...presentation } : null;
  }
  if (!parsedDeck) return null;
  return {
    ...await submitParsedDeck(parsedDeck, undefined, presentation),
    bracket_tier: bracketToEngineTier(bracket),
    combo_declaration: combo,
  };
}

type PendingAction =
  | {
      type: "host";
      settings: HostSettings;
      connectionMode: ConnectionMode;
      /**
       * The server this host action chose, latched when the user submitted
       * host-setup. `null` is the P2P case — "this submit chose no server" —
       * and it deliberately reduces to the live `hostingServer` read below
       * rather than to a value captured at submit time.
       */
      serverUrl: string | null;
      /** The broker that paired a queue match; the host must register there. */
      queueBrokerUrl?: string;
    }
  | {
      type: "join";
      code: string;
      password?: string;
      format?: GameFormat;
      /** Issue #12701: the joined room's Universes Beyond policy (from its
       *  format_config at lookup), threaded to the deck gate hints. */
      universesBeyond?: UniversesBeyondPolicy | null;
      isP2P?: boolean;
      /**
       * The authority this join opens on, latched when the user acted. It
       * rides to the `/game` route as `?server=` and is never re-derived
       * from store state afterwards, so browsing one server and joining a
       * game listed on another cannot cross the wires.
       */
      origin: LobbySource | null;
      /**
       * Full lobby row, populated when the join originated from a lobby list
       * click (not from a typed code). Lets the deck-select view render
       * "Joining Alice's Commander game — 2/4" so the user doesn't lose the
       * thread between clicking a game and picking a deck.
       */
      context?: LobbyGame;
    }
  | {
      type: "queue";
      format: GameFormat;
      originUrl: string;
    };

export function MultiplayerPage() {
  const effectiveOffline = useEffectiveOffline();
  const location = useLocation();
  const navigate = useNavigate();
  const [view, setView] = useState<MultiplayerView>(() => (
    parseViewParam(new URLSearchParams(location.search).get("view"))
  ));

  useEffect(() => {
    if (!effectiveOffline || view === "lobby") return;
    setView("lobby");
  }, [effectiveOffline, view]);

  // Lobby joins this route has started but not yet settled. The
  // `resolveP2PDialTarget` round trip and the `joinDraft` connection attempt
  // it feeds outlive a navigation away from `/multiplayer`, and an abandoned
  // one must not go on to seat this browser in a pod nobody is looking at.
  // Owned here rather than by `MultiplayerPageContent`, which unmounts and
  // remounts every time `effectiveOffline` flips — a join still in flight
  // when the browser goes offline mid-connect is exactly the one whose own
  // "failed" outcome should still surface, since `joinDraft` itself refuses
  // offline.
  const pendingLobbyJoins = useRef(new Set<AbortController>());
  useEffect(() => {
    const pending = pendingLobbyJoins.current;
    return () => {
      for (const join of pending) join.abort();
      pending.clear();
    };
  }, []);

  if (effectiveOffline) {
    return <MultiplayerOfflineUnavailable onHome={() => navigate("/")} />;
  }

  return <MultiplayerPageContent view={view} setView={setView} pendingLobbyJoins={pendingLobbyJoins} />;
}

function MultiplayerPageContent({
  view,
  setView,
  pendingLobbyJoins,
}: {
  view: MultiplayerView;
  setView: Dispatch<SetStateAction<MultiplayerView>>;
  pendingLobbyJoins: MutableRefObject<Set<AbortController>>;
}) {
  // Only the current page attempt may hand prepared decks to a transport.
  const preparationAttempt = useRef(0);
  useEffect(() => () => { preparationAttempt.current += 1; }, []);
  const { t } = useTranslation("multiplayer");
  const { t: draftT } = useTranslation("draft");
  useAudioContext("lobby");
  const navigate = useNavigate();
  const location = useLocation();
  // In the shell the rail's footer owns the Discord link; the page's fixed
  // top-left badge would collide with the left-aligned eyebrow, so drop it.
  const embedded = useInShell();

  // Warm the shared card DB so host-setup deck legality checks are instant.
  // Idempotent; closes the deep-link hole when opening /multiplayer directly.
  useEffect(() => {
    void useCardDataStore.getState().warm();
  }, []);

  // Not at app boot, for the same reason the lobby's directory read is not: a
  // player who never opens multiplayer registers no listeners and queues
  // nothing. Idempotent, so a remount installs one set of hooks.
  useEffect(() => {
    installServerMetricsLifecycle();
  }, []);

  const startHosting = useMultiplayerStore((s) => s.startHosting);
  const startP2PHostingSession = useMultiplayerStore((s) => s.startP2PHostingSession);
  const showToast = useMultiplayerStore((s) => s.showToast);

  const joinDraft = useMultiplayerDraftStore((s) => s.joinDraft);

  const [activeDeckName, setActiveDeckName] = useState<string | null>(() =>
    typeof localStorage === "undefined" ? null : localStorage.getItem(ACTIVE_DECK_KEY),
  );
  const [showSettings, setShowSettings] = useState(false);
  const [pendingAction, setPendingAction] = useState<PendingAction | null>(null);
  // Host settings from a Discord host link, applied to HostSetup at mount.
  const [hostSeed, setHostSeed] = useState<HostSeed | null>(null);
  // Shown when `LobbyView` detects the server is unreachable. The user picks
  // between staying in server mode (LobbyView remounts via `lobbyRetryKey` and
  // retries) or flipping to P2P for direct-code play. Tracked on this page,
  // not in the store, because it's scoped to the Multiplayer flow.
  const [serverOfflinePrompt, setServerOfflinePrompt] = useState(false);
  const [lobbyRetryKey, setLobbyRetryKey] = useState(0);
  // Capture the attempted endpoint so an unavailable broker is never reported
  // as the dedicated server the player also happens to be connected to.
  const [brokerOfflinePrompt, setBrokerOfflinePrompt] = useState<
    { settings: HostSettings; selection: LaunchDeckSnapshot; serverAddress: string | null } | null
  >(null);
  // Fatal guest-side errors (build mismatch especially) need more weight
  // than a transient toast — the user may need to act (refresh the page
  // to pick up a new build). State is null when no error is displayed.
  const [joinErrorDialog, setJoinErrorDialog] = useState<
    {
      title: string;
      message: string;
      primaryAction?: { label: string; onClick: () => void };
    } | null
  >(null);
  // The Discord-link version gate's dialog: "updating" while the tab waits to
  // reload onto the deployed build, "manual" when it did not.
  const [buildUpdate, setBuildUpdateState] = useState<BuildUpdateDialog | null>(null);
  // Written with the state, so an awaiting refresh can tell whether a bot-link
  // gate has since replaced its dialog.
  const buildUpdateRef = useRef<BuildUpdateDialog | null>(null);
  const setBuildUpdate = useCallback((dialog: BuildUpdateDialog | null) => {
    buildUpdateRef.current = dialog;
    setBuildUpdateState(dialog);
  }, []);
  // Where to return when the user enters deck-select *without* a pending
  // host/join action (i.e. clicked the "Change" affordance on the active-
  // deck banner). Before this, back/confirm both assumed pendingAction
  // was set, so leaving deck-select dumped the user into the lobby even
  // when they came from host-setup — and from lobby, another back escaped
  // multiplayer entirely.
  const [deckSelectReturn, setDeckSelectReturn] =
    useState<MultiplayerView>("lobby");
  const hostingServer = useMultiplayerStore((s) => s.hostingServer);
  const sourceStatus = useMultiplayerStore((s) => s.sourceStatus);
  const chosenConnectionMode = useMultiplayerStore((s) => s.connectionMode);
  const setConnectionMode = useMultiplayerStore((s) => s.setConnectionMode);
  const setHostingServer = useMultiplayerStore((s) => s.setHostingServer);
  // A lobby address says nothing about dedicated hosting availability.
  const connectionMode: ConnectionMode =
    chosenConnectionMode ?? "p2p";
  // HostSetup mirrors its in-flight format into the store on every change,
  // so reading it here lets both the deck-picker filter and the live
  // compatibility check react to the user's format choice without any
  // cross-component plumbing.
  const storeFormatConfig = useMultiplayerStore((s) => s.formatConfig);
  const compatibilityPlayerCount = useMultiplayerStore(
    (s) => s.compatibilityPlayerCount,
  );
  // The host-setup form's pile picker is the deck control for a supplied-deck format.
  const hostFormatSupplied = isSuppliedFormat(storeFormatConfig?.format);
  // Live deck-vs-format compatibility state, rendered as a chip under the
  // Active Deck banner on host-setup. `idle` suppresses the chip entirely
  // (no deck, no format, or not on host-setup). Evaluation runs through
  // the engine — the frontend never decides legality itself.
  const [liveCheck, setLiveCheck] = useState<LiveCheck>({ status: "idle" });

  useEffect(() => {
    const state = location.state as {
      deckRejected?: boolean;
      reason?: string;
      format?: string;
      joinCode?: string;
      /** The origin the rejected join was opened on, carried back by
       * `GamePage` so the retry re-joins the same server rather than
       * whichever one this client happens to host on. */
      server?: string;
    } | null;
    if (!state?.deckRejected) return;
    const action: PendingAction = {
      type: "join",
      code: state.joinCode ?? "",
      format: (state.format as GameFormat) ?? undefined,
      origin:
        (typeof state.server === "string" ? adHocLobbySource(state.server) : null)
        ?? hostingLobbySource(useMultiplayerStore.getState()),
    };
    navigate(location.pathname, { replace: true, state: null });
    // A supplied-deck format takes the empty submission, so a rejected join re-dials with it.
    if (isSuppliedFormat(action.format)) {
      void executeAction(action);
      return;
    }
    showToast(state.reason ?? t("page.deckRejected"));
    setPendingAction(action);
    setView("deck-select");
  }, []); // eslint-disable-line react-hooks/exhaustive-deps

  // Guarantee a lobby anchor. The lobby browses, joins and spectates through
  // it under BOTH transports, and the server chip — the only route back to
  // `ServerPicker` — renders empty without one. The sole way to still hold a
  // `null` anchor is a blob persisted before the picker's "None (P2P only)"
  // row was removed, so this is a one-shot migration on arrival: it ensures an
  // anchor exists and never clears one.
  useEffect(() => {
    const state = useMultiplayerStore.getState();
    if (state.hostingServer !== null) return;
    // That "None" pick was a TRANSPORT choice as much as an anchor one, and
    // the derivation above reads the anchor when nothing is stored. Record the
    // choice first, or seeding the anchor would silently move a deliberate
    // P2P-only player onto the official server.
    if (state.connectionMode === null) {
      setConnectionMode("p2p");
    }
    setHostingServer(DEFAULT_MULTIPLAYER_SERVER_URL);
  }, [setConnectionMode, setHostingServer]);

  // Stable identity is load-bearing, not a micro-optimisation: `LobbyView`
  // lists this callback in its subscription effect's dependency array, so an
  // inline arrow re-runs that effect on EVERY render of this page — tearing
  // down and re-dialling every lobby source each time, and, while they are
  // down, re-opening the prompt on the very re-render its own dismissal
  // causes. Until the switch moved to Host Game, P2P mode hid that by
  // short-circuiting the effect and suppressing this callback outright.
  const handleServerOffline = useCallback(() => setServerOfflinePrompt(true), []);

  // Live legality check: whenever the user is on host-setup with an active
  // deck and a chosen format, re-run the engine's compatibility check after
  // a short debounce. The debounce absorbs rapid format clicks so we don't
  // fire a WASM call per keypress-equivalent.
  useEffect(() => {
    if (view !== "host-setup" || !activeDeckName) {
      setLiveCheck({ status: "idle" });
      return;
    }
    const format = storeFormatConfig?.format;
    if (!format || isSuppliedFormat(format)) {
      setLiveCheck({ status: "idle" });
      return;
    }
    const deck = loadActiveDeck();
    if (!deck) {
      setLiveCheck({ status: "idle" });
      return;
    }

    setLiveCheck({ status: "checking", format });
    let cancelled = false;
    const handle = window.setTimeout(() => {
      evaluateDeckCompatibility(deck, {
        selectedFormat: format,
        playerCount:
          compatibilityPlayerCount ?? storeFormatConfig?.min_players ?? 2,
        universesBeyond: storeFormatConfig?.universes_beyond ?? null,
      })
        .then((result) => {
          if (cancelled) return;
          setLiveCheck(classifyCompatResult(format, result));
        })
        .catch(() => {
          if (!cancelled) setLiveCheck({ status: "idle" });
        });
    }, 250);

    return () => {
      cancelled = true;
      window.clearTimeout(handle);
    };
  }, [
    view,
    activeDeckName,
    compatibilityPlayerCount,
    storeFormatConfig?.format,
    storeFormatConfig?.min_players,
    storeFormatConfig?.universes_beyond,
  ]);

  // In deck-select, tapping a deck tile IS the confirmation — there's no
  // other use for the screen since we don't show deck contents. We persist
  // the choice, then either execute the pending host/join action or return
  // to wherever the user triggered the "Change" affordance from.
  const handleSelectDeck = (name: string) => {
    preparationAttempt.current += 1;
    setActiveDeckName(name);
    localStorage.setItem(ACTIVE_DECK_KEY, name);

    // Only auto-advance out of deck-select. When this handler fires from
    // other views (e.g. adopting an imported deck), we don't want to
    // navigate; we're just recording the active-deck choice.
    if (view !== "deck-select") return;

    if (pendingAction) {
      const action = pendingAction;
      const pending = executeAction(action, name);
      const attempt = preparationAttempt.current;
      void pending.then((ok) => {
        if (ok && attempt === preparationAttempt.current) {
          setPendingAction(null);
          if (action.type === "queue") setView("lobby");
        }
      });
      return;
    }
    setView(deckSelectReturn);
  };

  const handleEditDeck = useCallback((name: string) => {
    preparationAttempt.current += 1;
    setBrokerOfflinePrompt(null);
    // A Discord host flow must come back through the bot-link arrival: `view`
    // and `hostSeed` are component state, and the deck-builder route unmounts
    // this page.
    const seededReturn =
      hostSeed !== null
      && (view === "host-setup"
        || (pendingAction?.type === "host" && pendingAction.settings.requestedCode === hostSeed.code)
        // Change / Pick deck on the seeded host-setup screen open deck-select with no action.
        || (view === "deck-select" && pendingAction === null && deckSelectReturn === "host-setup"));
    let returnTo: string;
    if (seededReturn) {
      returnTo = `${location.pathname}?${hostLinkSearch(hostSeed)}`;
    } else {
      const returnParams = new URLSearchParams(location.search);
      if (view === "lobby") {
        returnParams.delete("view");
      } else {
        returnParams.set("view", view);
      }
      const returnSearch = returnParams.toString();
      returnTo = `${location.pathname}${returnSearch ? `?${returnSearch}` : ""}`;
    }
    const fmt = pendingAction?.type === "host"
      ? pendingAction.settings.formatConfig.format
      : pendingAction?.type === "join"
        ? pendingAction.format
        : storeFormatConfig?.format;
    const formatParam = fmt ? `&format=${fmt.toLowerCase()}` : "";
    navigate(
      `/deck-builder?deck=${encodeURIComponent(name)}${formatParam}&returnTo=${encodeURIComponent(returnTo)}`,
    );
  }, [
    deckSelectReturn,
    hostSeed,
    location.pathname,
    location.search,
    navigate,
    pendingAction,
    storeFormatConfig,
    view,
  ]);

  const resolveGuestFromStore = useMultiplayerStore((s) => s.resolveGuest);
  const lookupJoinTargetFromStore = useMultiplayerStore((s) => s.lookupJoinTarget);

  // The single user-driven reload site; never reloads a live game.
  const reloadOrToast = useCallback(() => {
    if (!reloadIfNoLiveGame()) showToast(t("page.refreshAfterGame"));
  }, [showToast, t]);

  // "Client out of date" Refresh. A current (or unknown) client reloads at
  // once: the host is the stale party, and a reload is all this ever offered.
  // A stale client waits for the updater first.
  const refreshToLatestBuild = useCallback(async () => {
    setJoinErrorDialog(null);
    if ((await checkDeployedBuild()) === "stale") {
      const updating: BuildUpdateDialog = { status: "updating" };
      setBuildUpdate(updating);
      if ((await updateToLatestBuild({ deadlineMs: BUILD_UPDATE_DEADLINE_MS })) === "reloading") return;
      // A bot-link gate that replaced this refresh's dialog overtook it: a
      // reload now would lose the link that gate applied or is gating.
      if (buildUpdateRef.current !== updating) return;
      setBuildUpdate(null);
    }
    reloadOrToast();
  }, [reloadOrToast, setBuildUpdate]);

  /**
   * Guest-path P2P resolve loop. Tries `resolveGuest` over the shared
   * subscription socket, prompts for a password on `password_required`
   * and retries on the same socket, surfaces explicit UI for
   * `build_mismatch` / `connection_lost` / etc., and returns the stripped
   * host peer id to dial on success, or `null` once the failure's own UI
   * has been shown. No `throw`-based control flow: failures come back as
   * a discriminated `ResolveResult`.
   *
   * `setJoinErrorDialog` is referenced as an identifier (stable across
   * renders via React).
   */
  const resolveP2PDialTarget = useCallback(
    async (
      code: string,
      origin: LobbySource,
      initialPassword?: string,
    ): Promise<string | null> => {
      let password = initialPassword;
      while (true) {
        const result = await resolveGuestFromStore(code, origin, password);
        if (result.ok) {
          if (roomUniversesBeyondMismatch(
            result.peerInfo.format_config,
            usePreferencesStore.getState().universesBeyondBanned,
          )) {
            showToast(t("page.roomUniversesBeyondMismatch"));
            return null;
          }
          return stripPeerIdPrefix(result.peerInfo.host_peer_id);
        }
        if (result.reason === "password_required") {
          const entered = window.prompt(t("page.passwordPrompt"));
          if (!entered) return null;
          password = entered;
          continue;
        }
        if (result.reason === "build_mismatch") {
          setJoinErrorDialog({
            title: t("page.joinErrorOutOfDateTitle"),
            message: result.message,
            primaryAction: {
              label: t("page.joinErrorRefresh"),
              onClick: () => void refreshToLatestBuild(),
            },
          });
          return null;
        }
        if (
          result.reason === "not_found" ||
          result.reason === "room_full"
        ) {
          setJoinErrorDialog({
            title: t("page.joinErrorCantJoinTitle"),
            message: result.message,
          });
          return null;
        }
        showToast(result.message);
        return null;
      }
    },
    [refreshToLatestBuild, resolveGuestFromStore, showToast, t],
  );

  const navigateDirectP2PJoin = useCallback(
    (roomCode: string, format?: GameFormat, launchDeck = captureLaunchDeck(null)) => {
      const gameId = crypto.randomUUID();
      useGameStore.setState({ gameId });
      const formatParam = format ? `&format=${encodeURIComponent(format)}` : "";
      navigate(`/game/${gameId}?mode=p2p-join&code=${roomCode}${formatParam}`, { state: { launchDeck } });
    },
    [navigate],
  );

  // Declared above `executeAction` so the deck-select → re-dispatch
  // path can route LobbyOnly joins through the broker too.
  const joinP2PRoom = useCallback(
    async (
      code: string,
      origin: LobbySource,
      initialPassword: string | undefined,
      format: GameFormat | undefined,
      launchDeck: LaunchDeckSnapshot,
      current: () => boolean,
    ): Promise<boolean> => {
      const roomCode = await resolveP2PDialTarget(code, origin, initialPassword);
      if (roomCode === null || !current()) return false;
      navigateDirectP2PJoin(roomCode, format, launchDeck);
      return true;
    },
    [navigateDirectP2PJoin, resolveP2PDialTarget],
  );

  // Execute a pending action (host or join) with the active deck, or with none for a supplied-deck format.
  //
  // Before routing, we validate the active deck against the chosen format
  // via the engine's `evaluateDeckCompatibility` (the only authority on
  // legality). If the deck fails, we surface the first engine-provided
  // reason as a toast and push the user to deck-select so they can pick a
  // compatible deck — rather than letting them host/join and fail server-
  // side after the room is already open.
  const executeAction = useCallback(
    async (action: PendingAction, selectedName: string | null = null): Promise<boolean> => {
      const attempt = ++preparationAttempt.current;
      const current = () => attempt === preparationAttempt.current;
      const validationFormat: GameFormat | undefined =
        action.type === "host"
          ? action.settings.formatConfig.format
          : action.format;
      const supplied = isSuppliedFormat(validationFormat);
      const pileSource = action.type === "host" ? action.settings.pile : undefined;
      const launchDeck = captureLaunchDeck(
        supplied ? (pileSource?.type === "SavedDeck" ? pileSource.name : null) : selectedName,
        supplied ? null : selectedName,
      );
      const { name: deckName, parsedDeck } = launchDeck;
      const checkDeck = async (deck: ParsedDeck, format: GameFormat): Promise<string | null | false> => {
        try {
          const compat = await evaluateDeckCompatibility(deck, {
            selectedFormat: format,
            playerCount: action.type === "host" ? action.settings.formatConfig.max_players : undefined,
            universesBeyond: action.type === "host"
              ? (action.settings.formatConfig.universes_beyond ?? null)
              : ("universesBeyond" in action ? (action.universesBeyond ?? null) : null),
          });
          return compat.selected_format_compatible === false
            ? (compat.selected_format_reasons[0] ?? t("page.deckNotLegal", { format }))
            : null;
        } catch (err) {
          if (!current()) return false;
          showToast(
            err instanceof Error
              ? t("page.deckCheckFailed", { error: err.message })
              : t("page.deckCheckFailedGeneric"),
          );
          return false;
        }
      };

      if (!supplied) {
        if (!deckName) {
          showToast(t("page.selectDeckFirst"));
          return false;
        }

        if (!parsedDeck) {
          showToast(t("page.couldNotLoadDeck"));
          return false;
        }

        if (validationFormat) {
          const refusal = await checkDeck(parsedDeck, validationFormat);
          if (!current()) return false;
          if (refusal === false) return false;
          if (refusal !== null) {
            showToast(refusal);
            setPendingAction(action);
            if (action.type === "queue") setDeckSelectReturn("lobby");
            setView("deck-select");
            return false;
          }
        }

        void withSavedDeckLibraryOrSkip((txn) => touchDeckPlayed(txn, deckName), "run-unguarded");
      } else if (action.type === "host" && action.settings.pile?.type === "SavedDeck") {
        // An unreadable pile is not checked here; the server/P2P host-deck read below, or the local AI start for an all-AI table, reports it.
        if (parsedDeck) {
          const refusal = await checkDeck(parsedDeck, action.settings.formatConfig.format);
          if (!current()) return false;
          if (refusal === false) return false;
          if (refusal !== null) {
            showToast(refusal);
            return false;
          }
        }
      }

      if (action.type === "queue") {
        return await useQueueStore.getState().join(action.format, action.originUrl);
      }

      if (action.type === "host") {
        const opponentCount = Math.max(0, action.settings.formatConfig.max_players - 1);
        const aiSeatIndexes = new Set(action.settings.aiSeats.map((seat) => seat.seatIndex));
        const allOpponentsAreAi =
          opponentCount > 0
          && !isPlanechaseFamilyFormat(action.settings.formatConfig.format)
          && Array.from({ length: opponentCount }, (_, i) => i + 1)
            .every((seatIndex) => aiSeatIndexes.has(seatIndex));
        if (allOpponentsAreAi) {
          const sortedAiSeats = [...action.settings.aiSeats]
            .sort((a, b) => a.seatIndex - b.seatIndex);
          // The seat snapshot is what the local start reads: `deckId` is the
          // seat's selection (a catalog id, or null for Random), so the host
          // form's per-seat deck (or Random) wins over the single-player
          // preferences and Random is drawn by the local start itself.
          const aiSeats = sortedAiSeats.map((seat) => ({
            difficulty: seat.difficulty,
            deckId: seat.deckId && seat.deckId !== AI_DECK_RANDOM ? seat.deckId : null,
            deckName: seat.deckName,
          }));
          const headDifficulty = aiSeats[0]?.difficulty ?? "Medium";
          clearWsSession();
          const pileName = action.settings.pile ? pileSourceParam(action.settings.pile) : null;
          const pileParam = pileName ? `&pile=${encodeURIComponent(pileName)}` : "";
          const loopMode = loopDetectionModeToQuery(action.settings.loopDetection);
          const loopParam = loopMode ? `&loop=${loopMode}` : "";
          launchAiGame(navigate, {
            formatConfig: action.settings.formatConfig,
            resume: { difficulty: headDifficulty, aiSeats, pile: pileName ?? undefined },
            query: `difficulty=${headDifficulty}&format=${action.settings.formatConfig.format}&players=${action.settings.formatConfig.max_players}&match=${action.settings.matchType.toLowerCase()}&source=multiplayer${pileParam}${loopParam}`,
            launchDeck,
          });
          return true;
        }
        const deck = await prepareHostDeck(action.settings, launchDeck);
        if (!current()) return false;
        if (!deck) {
          showToast(t("page.couldNotLoadDeck"));
          return false;
        }

        const store = useMultiplayerStore.getState();
        // A dedicated game server and the lobby broker can both be connected.
        // A Discord host (`requestedCode`) registers on the build's official
        // broker regardless of the browsing anchor: that is the broker its
        // guest links name.
        const resolved = action.connectionMode === "p2p"
          ? await store.resolveP2PBroker(
              action.queueBrokerUrl
                ?? (action.settings.requestedCode !== undefined
                  ? OFFICIAL_MULTIPLAYER_SERVER_URL
                  : store.hostingServer),
            )
          : {
              url: action.serverUrl,
              socket: action.serverUrl === null ? null : await store.ensureSubscriptionSocket(action.serverUrl),
            };
        if (!current()) return false;
        const target = resolved.url;
        const socket = resolved.socket;

        if (action.connectionMode === "p2p") {
          if (socket?.serverInfo.mode !== "LobbyOnly") {
            // "Continue without lobby" would host an unregistered room that no
            // Discord link can find, so a Discord host gets no such offer.
            if (action.settings.requestedCode !== undefined) {
              showToast(t("page.botLinkBrokerUnreachable"));
              return false;
            }
            setBrokerOfflinePrompt({ settings: action.settings, selection: launchDeck, serverAddress: target });
            return false;
          }
          const ok = await startP2PHostingSession(bindHostSleeve(action.settings, launchDeck), deck, {
            brokerUrl: target,
            roomName: action.settings.roomName,
          });
          if (!current() || !ok) {
            return false;
          }
          navigate("/");
        } else {
          // A dedicated choice must never silently start a player-hosted game.
          if (target === null || socket?.serverInfo.mode !== "Full") {
            showToast(t("serverOfflineDialog.couldNotConnect"));
            return false;
          }
          startHosting(bindHostSleeve(action.settings, launchDeck), deck, target);
          navigate("/");
        }
      } else {
        const { code, password, context, origin } = action;
        // The room's format rides a supplied-deck join so the guest submits nothing.
        const joinFormat = supplied ? action.format : undefined;

        if (origin !== null && (context?.is_p2p === true || action.isP2P === true)) {
          return joinP2PRoom(code, origin, password, joinFormat, launchDeck, current);
        }

        const p2pCode = parseRoomCode(code);
        if (p2pCode && code.trim().length === 5) {
          navigateDirectP2PJoin(p2pCode, joinFormat, launchDeck);
          return true;
        }

        // Reachable when a deck-rejected re-entry lands after the user
        // switched the picker to "None": there is no lobby authority left to
        // re-join through.
        if (origin === null) {
          showToast(t("page.joinNeedsServer"));
          return false;
        }

        clearWsSession();
        const gameId = crypto.randomUUID();
        saveActiveGame({ id: gameId, mode: "online", difficulty: "" });
        useGameStore.setState({ gameId });
        // The join origin rides on the route: `GamePage` reads it and
        // `GameProvider` opens the game socket on it, so the server that
        // listed the game is the server the join reaches.
        const params = new URLSearchParams({ mode: "join", code, server: origin.url });
        window.sessionStorage.removeItem(`phase-join-reservation:${code}`);
        if (password) {
          params.set("password", password);
        }
        if (joinFormat) {
          params.set("format", joinFormat);
        }
        navigate(`/game/${gameId}?${params.toString()}`, { state: { launchDeck } });
      }

      return true;
    },
    [startHosting, startP2PHostingSession, navigate, navigateDirectP2PJoin, showToast, joinP2PRoom, t],
  );

  // Host setup complete → execute immediately if a deck exists or the format supplies it, otherwise prompt
  const handleHostSetupComplete = useCallback(
    async (
      settings: HostSettings,
      serverUrl: string | null,
      queueBrokerUrl?: string,
    ): Promise<boolean> => {
      preparationAttempt.current += 1;
      const action: PendingAction = {
        type: "host", settings, serverUrl,
        connectionMode: serverUrl === null ? "p2p" : "server",
        queueBrokerUrl,
      };
      if (activeDeckName || isSuppliedFormat(settings.formatConfig.format)) {
        return executeAction(action, activeDeckName);
      }
      setPendingAction(action);
      setView("deck-select");
      return true;
    },
    [activeDeckName, executeAction],
  );

  const handleQueuePlay = useCallback(
    (format: GameFormat, originUrl: string) => {
      const action: PendingAction = { type: "queue", format, originUrl };
      if (activeDeckName) {
        void executeAction(action, activeDeckName);
        return;
      }
      setPendingAction(action);
      setDeckSelectReturn("lobby");
      setView("deck-select");
    },
    [activeDeckName, executeAction, setView],
  );

  // Host side of a queue match: the older queued player auto-hosts a normal
  // P2P room on the originating broker, then claims the pair with the private
  // token from QueueJoined. The handoff stays in this document so the queue
  // store keeps the live subscription and can settle its membership on claim.
  const queueHostHandoffPending = useQueueStore((s) => s.hostHandoffPending);
  useEffect(() => {
    if (!queueHostHandoffPending) return;
    const handoff = useQueueStore.getState().consumeHostHandoff();
    if (!handoff) return;
    const formatConfig = FORMAT_DEFAULTS[handoff.format];
    if (!formatConfig) return;
    const mp = useMultiplayerStore.getState();
    const settings: HostSettings = {
      displayName: mp.displayName || "Player",
      public: true,
      password: "",
      timerSeconds: null,
      formatConfig: { ...formatConfig, max_players: 2 },
      matchType: "Bo1",
      loopDetection: { type: "Off" },
      aiSeats: [],
      startWhenFull: true,
      ranked: false,
      roomName: null,
      queuePairId: handoff.pairId,
      queueClaimToken: handoff.claimToken,
    };
    void handleHostSetupComplete(settings, null, handoff.originUrl);
  }, [queueHostHandoffPending, handleHostSetupComplete]);

  // Host Draft follows the player's transport choice, as Host Game does. A
  // player-hosted or unmade choice opens the multiplayer draft setup page. A
  // dedicated choice opens the server-hosted setup route on the server Host
  // Game would place a game on, and never silently falls back to a
  // player-hosted pod: with no server able to host, the lobby says so.
  const handleHostDraft = useCallback(async () => {
    const attempt = ++preparationAttempt.current;
    const current = () => attempt === preparationAttempt.current;
    const store = useMultiplayerStore.getState();
    if (store.connectionMode !== "server") {
      navigate("/draft?mode=multiplayer");
      return;
    }
    // Host Game awaits its chosen server's socket, and its default choice is
    // the anchor whenever the anchor can host. So the anchor's socket is
    // awaited first, and a ready anchor is taken at once, waiting on no other
    // server. The directory refresh starts beside it and never throws.
    const anchor = store.hostingServer;
    const directory = refreshServerDirectory();
    if (anchor !== null) await store.ensureSubscriptionSocket(anchor);
    if (!current()) return;
    let serverUrl = dedicatedHostServer(useMultiplayerStore.getState());
    if (anchor === null || serverUrl !== anchor) {
      // The anchor cannot host here. Settle what Host Game's form shows before
      // choosing: the directory, then every other source's socket. The anchor
      // is not dialed again; its own wait has just settled.
      await directory;
      const settled = useMultiplayerStore.getState();
      await Promise.all(
        lobbySources(settled)
          .filter((source) => source.url !== anchor)
          .map((source) => settled.ensureSubscriptionSocket(source.url)),
      );
      if (!current()) return;
      serverUrl = dedicatedHostServer(useMultiplayerStore.getState());
    }
    if (serverUrl === null) {
      showToast(t("page.serverDraftHostUnavailable"));
      return;
    }
    const admission = useDraftPodStore.getState().admitNativeDraftSetup(serverUrl);
    switch (admission.type) {
      case "admitted":
        navigate(admission.to, { state: admission.state });
        return;
      case "refused":
        showToast(t("page.serverDraftHostUnavailable"));
        return;
      default:
        assertNever(admission);
    }
  }, [navigate, showToast, t]);

  // Join a draft pod from the lobby. A server-hosted row joins on the server
  // that lists it. A P2P row's `game_code` names the broker listing, not the
  // host's PeerJS room — the room to dial is the host peer the broker returns
  // from `resolveP2PDialTarget`.
  const handleJoinDraftFromLobby = useCallback(
    async (
      code: string,
      origin: LobbySource | null,
      password: string | undefined,
      target: Pick<LobbyGame, "is_p2p">,
    ) => {
      if (isMultiplayerDraftPodLive(useMultiplayerDraftStore.getState())) {
        showToast(t("page.alreadyInDraftPod"));
        return;
      }
      if (origin === null) {
        showToast(t("page.joinNeedsServer"));
        return;
      }
      // Rows from servers that predate `is_p2p` are server-run, as the lobby
      // reads them.
      if (target.is_p2p !== true) {
        // The row arrived over this origin's lobby socket, so its handshake is
        // in the store: a server this client cannot play on is refused here,
        // in the player's language, before any socket.
        const serverInfo = useMultiplayerStore.getState().sourceStatus.get(origin.url)?.serverInfo ?? null;
        if (serverInfo !== null && !isServerCompatible(serverInfo)) {
          showToast(draftT("podError.incompatible"));
          return;
        }
        const nativeJoin = new AbortController();
        pendingLobbyJoins.current.add(nativeJoin);
        let nativeOutcome: DraftSessionOpenOutcome;
        try {
          nativeOutcome = await useMultiplayerDraftStore.getState().joinNativeDraft({
            endpoint: origin.url,
            draftCode: code,
            // The server refuses a blank name.
            displayName: useMultiplayerStore.getState().displayName.trim() || "Player",
            password,
            signal: nativeJoin.signal,
          });
        } catch {
          showToast(t("page.failedToJoinDraft"));
          return;
        } finally {
          // As for the P2P join below: the unmount abort may end this attempt
          // before its install, never the session it opened.
          pendingLobbyJoins.current.delete(nativeJoin);
        }
        switch (nativeOutcome.status) {
          case "opened":
            // The route's seat recovery finds this live seat and keeps it.
            navigate("/draft-pod?entry=native");
            return;
          case "superseded":
            return;
          case "failed":
            showToast(nativeDraftJoinRefusal(nativeOutcome, t, draftT));
            return;
          default:
            assertNever(nativeOutcome);
        }
      }
      const join = new AbortController();
      pendingLobbyJoins.current.add(join);
      let outcome: DraftSessionOpenOutcome;
      try {
        const roomCode = await resolveP2PDialTarget(code, origin, password);
        // A pod session started during the broker round trip is newer than
        // this click, and `joinDraft` would replace it — the same is true of
        // the player having left this page while the round trip was in flight.
        if (roomCode === null || join.signal.aborted) return;
        if (isMultiplayerDraftPodLive(useMultiplayerDraftStore.getState())) return;
        const playerName = useMultiplayerStore.getState().displayName ?? "Player";
        outcome = await joinDraft(
          { kind: "new", roomCode, displayName: playerName, signal: join.signal },
          { failureReport: "caller" },
        );
      } catch {
        showToast(t("page.failedToJoinDraft"));
        return;
      } finally {
        // Before the switch below navigates: leaving `join` in the set past
        // this point would let the unmount effect's cleanup abort it, and on
        // an "opened" outcome that signal is now the session's own
        // route-abort listener — tearing the session back down right after
        // it opened.
        pendingLobbyJoins.current.delete(join);
      }
      switch (outcome.status) {
        case "opened":
          // `entry=guest`: a reload of `/draft-pod` then recovers this guest
          // seat, never a saved hosted pod.
          navigate("/draft-pod?entry=guest", {
            state: { joinedDraftPodVisit: bindJoinedDraftPodVisit(join.signal) },
          });
          return;
        case "superseded":
          return;
        case "failed":
          // A guest's compatibility refusal carries its code and shows the
          // translated message; its English stays in the outcome's error.
          showToast(
            outcome.code !== undefined
              ? t("podError.incompatible", { ns: "draft" })
              : outcome.error !== null && outcome.error !== DRAFT_OFFLINE_ERROR
                ? outcome.error
                : t("page.failedToJoinDraft"),
          );
          return;
        default:
          assertNever(outcome);
      }
    },
    [draftT, joinDraft, navigate, resolveP2PDialTarget, showToast, t],
  );

  const handleSpectate = useCallback(
    async (code: string, origin: LobbySource | null, context?: LobbyGame) => {
      preparationAttempt.current += 1;
      // Boundary guard: spectating needs an authority to watch through, so a
      // null origin here is nothing this page can open a socket on.
      if (origin === null) {
        showToast(t("page.joinNeedsServer"));
        return;
      }
      // Every spectate navigation carries the origin — the draft-spectator
      // socket opens on it exactly as the game socket does.
      const spectatorParams = new URLSearchParams({ code, server: origin.url });
      const watchDraft = (target: Pick<LobbyGame, "is_p2p">) => {
        if (target.is_p2p === true) {
          showToast(t("page.p2pDraftSpectateUnsupported"));
          return;
        }
        navigate(`/draft-spectator?${spectatorParams.toString()}`);
      };
      // Scoped to the authority being watched (non-null past the guard): a
      // `game_code` is unique per server, so an unscoped rescan could pick a
      // colliding row from another source and route a game to the draft
      // spectator (or the reverse).
      const resolved = context ?? findLobbyGameByCode(code, origin.url)?.game;
      if (resolved?.draft_metadata) {
        watchDraft(resolved);
        return;
      }
      // Past the branch above, `resolved` carries no draft metadata. A draft
      // that is not in the public lobby still resolves via SpectateDraft when
      // lookup reports not_found.
      const lookup = await lookupJoinTargetFromStore(code, origin);
      if (!lookup.ok && lookup.reason === "not_found") {
        navigate(`/draft-spectator?${spectatorParams.toString()}`);
        return;
      }
      if (!lookup.ok) {
        showToast(lookup.message);
        return;
      }
      if (lookup.info.draft_metadata) {
        watchDraft(lookup.info);
        return;
      }
      const gameId = crypto.randomUUID();
      useGameStore.setState({ gameId });
      navigate(
        `/game/${gameId}?mode=spectate&code=${encodeURIComponent(code)}&server=${encodeURIComponent(origin.url)}`,
      );
    },
    [navigate, lookupJoinTargetFromStore, showToast, t],
  );

  // Join from lobby → execute immediately if deck exists, otherwise prompt
  const handleJoinGame = useCallback(
    async (
      code: string,
      origin: LobbySource | null,
      password?: string,
      format?: GameFormat,
      context?: LobbyGame,
      onNotFound?: () => void,
    ) => {
      preparationAttempt.current += 1;
      const trimmedCode = code.trim();

      // Draft entries bypass the normal join-with-deck flow entirely — draft
      // pods handle their own deck building after the draft completes. A
      // row click already carries `context`; a typed code of a listed pod
      // is recovered from the join origin's own listing, mirroring
      // `handleSpectate`'s scoped `findLobbyGameByCode` lookup.
      const listed =
        context ?? (origin !== null ? findLobbyGameByCode(trimmedCode, origin.url)?.game : undefined);
      if (listed?.draft_metadata) {
        void handleJoinDraftFromLobby(trimmedCode, origin, password, listed);
        return;
      }

      const directP2PCode = parseRoomCode(trimmedCode);

      // Raw 5-character room codes are direct PeerJS joins with no server
      // metadata to query. Preserve the old flow and skip lookup entirely.
      if (!format && !context && directP2PCode && trimmedCode.length === 5) {
        // The room's format is unknowable before dialling: a deckless guest dials
        // with an empty submission and the host's guest gate answers it.
        if (!activeDeckName) {
          navigateDirectP2PJoin(directP2PCode);
          return;
        }
        setPendingAction({
          type: "join",
          code,
          password,
          format,
          origin,
        });
        setView("deck-select");
        return;
      }

      // Past the direct-code branch every path needs a lobby authority to
      // query, so refuse rather than silently falling back to this client's
      // own hosting server.
      if (origin === null) {
        showToast(t("page.joinNeedsServer"));
        return;
      }

      // The read-only `LookupJoinTarget` RPC lets the deck picker filter by format
      // without accidentally consuming a seat on Full servers.
      let resolvedPassword = password;
      let info: JoinTargetInfo;
      const first = await lookupJoinTargetFromStore(code, origin, resolvedPassword);
      if (first.ok) {
        info = first.info;
      } else if (first.reason === "password_required") {
        const entered = window.prompt(t("page.passwordPrompt"));
        if (!entered) return;
        resolvedPassword = entered;
        const retry = await lookupJoinTargetFromStore(code, origin, resolvedPassword);
        if (!retry.ok) {
          showToast(retry.message);
          return;
        }
        info = retry.info;
      } else if (first.reason === "not_found" && onNotFound) {
        onNotFound();
        return;
      } else {
        showToast(first.message);
        return;
      }
      if (info.draft_metadata) {
        void handleJoinDraftFromLobby(trimmedCode, origin, resolvedPassword, info);
        return;
      }
      if (roomUniversesBeyondMismatch(
        info.format_config,
        usePreferencesStore.getState().universesBeyondBanned,
      )) {
        showToast(t("page.roomUniversesBeyondMismatch"));
        return;
      }
      const action: PendingAction = {
        type: "join",
        code,
        password: resolvedPassword,
        format: info.format_config?.format ?? format,
        universesBeyond: info.format_config?.universes_beyond ?? null,
        isP2P: info.is_p2p,
        origin,
        context,
      };
      if (isSuppliedFormat(action.format)) {
        void executeAction(action);
        return;
      }
      setPendingAction(action);
      setView("deck-select");
    },
    [activeDeckName, executeAction, lookupJoinTargetFromStore, handleJoinDraftFromLobby, navigateDirectP2PJoin, showToast, t],
  );

  // Guest join from a Discord link. A room the host has not opened yet (or has
  // closed) is a wait, not an error, so "not found" offers Retry. The origin
  // is the link's, latched here and in the resulting pending join.
  const joinFromBotLink = (code: string, origin: LobbySource) => {
    setJoinErrorDialog(null);
    void handleJoinGame(code, origin, undefined, undefined, undefined, () =>
      setJoinErrorDialog({
        title: t("page.waitingForHostTitle"),
        message: t("page.waitingForHostMessage"),
        primaryAction: {
          label: t("connectionToast.retry"),
          onClick: () => joinFromBotLink(code, origin),
        },
      }),
    );
  };

  const applyBotLink = (link: BotLink) => {
    switch (link.kind) {
      case "invalid":
        showToast(t("page.invalidGameLink"));
        return;
      case "host":
        setJoinErrorDialog(null);
        setPendingAction(null);
        setHostSeed(link.seed);
        setView("host-setup");
        return;
      case "join": {
        const origin = adHocLobbySource(link.serverUrl);
        if (origin === null) {
          showToast(t("page.invalidGameLink"));
          return;
        }
        joinFromBotLink(link.code, origin);
        return;
      }
    }
  };

  // Bumped by every gated arrival. A gate that a newer arrival overtook while
  // it awaited neither applies its link nor touches the stash.
  const latestArrival = useRef(0);

  const proceedWithBotLink = (link: ActionableBotLink) => {
    clearStashedBotLink();
    setBuildUpdate(null);
    applyBotLink(link);
  };

  // "Continue anyway" on this build. While an update is in flight the stash
  // stays, so the reload that update causes re-applies (and re-gates) the
  // link. The decision holds for the rest of this document.
  const continueOnThisBuild = (link: ActionableBotLink) => {
    markContinuedOnStaleBuild();
    if (!isBuildUpdateInFlight()) {
      proceedWithBotLink(link);
      return;
    }
    setBuildUpdate(null);
    applyBotLink(link);
  };

  // Same-version gate: players on different builds cannot share a game, so a
  // stale tab first tries to reload onto the deployed build.
  const gateBotLink = async (link: ActionableBotLink) => {
    preparationAttempt.current += 1;
    const arrival = ++latestArrival.current;
    const superseded = () => arrival !== latestArrival.current;
    const build = await checkDeployedBuild();
    if (superseded()) return;
    if (build !== "stale") {
      proceedWithBotLink(link);
      return;
    }
    if (hasContinuedOnStaleBuild()) {
      continueOnThisBuild(link);
      return;
    }
    setJoinErrorDialog(null);
    setBuildUpdate({ status: "updating" });
    const outcome = await updateToLatestBuild({ deadlineMs: BUILD_UPDATE_DEADLINE_MS });
    if (superseded()) return;
    if (outcome === "manual") setBuildUpdate({ status: "manual", link, arrival });
  };

  // A manual dialog's actions do nothing once a newer arrival overtook it; that
  // arrival's gate replaces the dialog when its check returns.
  const unlessSuperseded = (arrival: number, action: () => void) => () => {
    if (arrival === latestArrival.current) action();
  };

  // Discord bot links (`?code=…` host, `?join=…` guest). One arrival = one
  // history entry: StrictMode (DevStrict wraps /multiplayer) re-runs this
  // effect with the same location in dev, and refs survive that re-run. The
  // strip is a new entry with an empty search, so its run is a no-op; the same
  // link opened again is a new entry and is handled again.
  //
  // A link is stashed before the strip so a reload onto a newer build still
  // finds it. Three read-frequency rules hold: the stash is read at most once
  // per document (on its first run here), the URL's params once per entry,
  // and each arrival is gated at most once.
  const handledArrival = useRef<string | null>(null);
  useEffect(() => {
    if (handledArrival.current === location.key) return;
    handledArrival.current = location.key;
    // Consulted on the document's first run even when this entry carries a
    // link, so the strip entry (and every later entry) never reads it as a new
    // arrival.
    const stashed = readStashedBotLinkOnce();
    const fromUrl = parseBotLink(location.search);
    if (fromUrl !== null) {
      preparationAttempt.current += 1;
      // Stash before strip: an autoUpdate reload after the strip must still
      // find the link.
      if (fromUrl.kind !== "invalid") stashBotLink(location.search);
      navigate(location.pathname, { replace: true });
      if (fromUrl.kind === "invalid") {
        // The newest arrival is unusable, so a stash read by this run is
        // stale. Only a stash read by this run is deleted: on a later run
        // `stashed` is null, and the stash belongs either to a pending gate or
        // to an update in flight after "Continue anyway".
        if (stashed !== null) clearStashedBotLink();
        applyBotLink(fromUrl);
        return;
      }
    }
    const link = fromUrl ?? stashed;
    if (link !== null) void gateBotLink(link);
  }, [location.key]); // eslint-disable-line react-hooks/exhaustive-deps

  const handleBack = () => {
    preparationAttempt.current += 1;
    setBrokerOfflinePrompt(null);
    if (view === "deck-select") {
      // With a pending action the user clearly came from a host/join
      // attempt; without one they came from the "Change Deck" affordance,
      // and `deckSelectReturn` remembers which view rendered that button.
      setView(
        pendingAction?.type === "host"
          ? "host-setup"
          : pendingAction?.type === "join" || pendingAction?.type === "queue"
            ? "lobby"
            : deckSelectReturn,
      );
      return;
    }
    if (view === "host-setup") {
      setView("lobby");
      return;
    }
    navigate("/");
  };

  // Derive the format the deck picker filters by.
  //
  // The happy paths (host-submit-without-deck, join-from-lobby-row) carry
  // the format on `pendingAction`. When the user clicks "Change Deck" out
  // of host-setup, `pendingAction` is null — we fall back to the same
  // `storeFormatConfig` the live-check effect uses above.
  const selectedFormat: GameFormat | undefined =
    pendingAction?.type === "host"
      ? pendingAction.settings.formatConfig.format
      : pendingAction?.type === "join"
        ? pendingAction.format
        : pendingAction?.type === "queue"
          ? pendingAction.format
          : storeFormatConfig?.format;

  const title =
    view === "lobby"
      ? t("page.titleLobby")
      : view === "host-setup"
        ? t("page.titleHostSetup")
        : t("page.titleDeckSelect");

  const description =
    view === "lobby"
      ? t("page.descriptionLobby")
      : view === "host-setup"
        ? t("page.descriptionHostSetup")
        : selectedFormat
          ? t("page.descriptionDeckSelectFormat", { format: selectedFormat })
          : t("page.descriptionDeckSelect");

  return (
    <div className="menu-scene relative flex min-h-screen flex-col overflow-hidden">
      {/* Inside the shell the scene + particles are rendered once by AppShell;
          only paint our own when standalone, matching the other embedded panes. */}
      {!embedded && <MenuParticles />}
      <ScreenChrome
        onBack={handleBack}
        settingsOpen={showSettings}
        onSettingsOpenChange={setShowSettings}
      />
      {!embedded && (
        <div className="fixed left-20 top-[calc(env(safe-area-inset-top)+1rem)] z-20 flex h-11 items-center">
          <DiscordBadge />
        </div>
      )}
      <div className="menu-scene__vignette" />
      <div className="menu-scene__sigil menu-scene__sigil--left" />
      <div className="menu-scene__sigil menu-scene__sigil--right" />
      <div className="menu-scene__haze" />

      <MenuShell
        eyebrow={t("page.eyebrow")}
        title={title}
        description={description}
        layout="stacked"
        contentWidthClass={view === "host-setup" ? "max-w-4xl" : "max-w-3xl"}
      >
        <div className="flex w-full flex-col items-start">
        {/* Player identity — always available on lobby/host-setup so users
            can edit their name without hunting in Preferences. */}
        {(view === "lobby" || view === "host-setup") && <PlayerIdentityBanner />}

        {/* Active deck indicator — host-setup only. Deck commitment is
            meaningless at the lobby level because no format is chosen yet;
            joining a table picks the deck against the host's format via
            the deck-select view. */}
        {view === "host-setup" && !hostFormatSupplied && activeDeckName && (
          <div className="mb-4 flex w-full max-w-3xl items-center justify-between gap-3 rounded-[10px] border border-white/10 bg-black/20 px-4 py-2.5 shadow-[0_8px_22px_rgba(0,0,0,0.18)] backdrop-blur-sm">
            <div className="min-w-0">
              <div className="text-[0.6rem] uppercase tracking-[0.22em] text-slate-500">
                {t("page.activeDeck")}
              </div>
              <div className="truncate text-sm font-medium text-white">{activeDeckName}</div>
            </div>
            <div className="flex shrink-0 items-center gap-3">
              <button
                onClick={() => handleEditDeck(activeDeckName)}
                className="text-xs text-slate-400 transition-colors hover:text-white"
              >
                {t("page.edit")}
              </button>
              <button
                onClick={() => {
                  preparationAttempt.current += 1;
                  setBrokerOfflinePrompt(null);
                  setDeckSelectReturn(view as MultiplayerView);
                  setPendingAction(null);
                  setView("deck-select");
                }}
                className="text-xs text-slate-400 transition-colors hover:text-white"
              >
                {t("page.change")}
              </button>
            </div>
          </div>
        )}

        {view === "host-setup" && !hostFormatSupplied && activeDeckName && liveCheck.status !== "idle" && (
          <DeckLegalityChip check={liveCheck} />
        )}

        {/* No deck warning — host-setup only, for the same reason as above. */}
        {view === "host-setup" && !hostFormatSupplied && !activeDeckName && (
          <div className="mb-4 flex w-full max-w-3xl items-center justify-between gap-3 rounded-[10px] border border-amber-400/20 bg-amber-500/[0.07] px-4 py-2.5 shadow-[0_8px_22px_rgba(0,0,0,0.18)] backdrop-blur-sm">
            <span className="text-xs text-amber-200">
              {t("page.noDeckWarning")}
            </span>
            <button
              onClick={() => {
                preparationAttempt.current += 1;
                setBrokerOfflinePrompt(null);
                setPendingAction(null);
                setDeckSelectReturn(view as MultiplayerView);
                setView("deck-select");
              }}
              className="shrink-0 rounded-lg border border-amber-400/20 bg-amber-400/10 px-3 py-1 text-xs font-medium text-amber-200 transition-colors hover:bg-amber-400/18"
            >
              {t("page.pickDeck")}
            </button>
          </div>
        )}

        {view === "lobby" && (
          <>
            <QueuePanel
              enabled={
                connectionMode === "p2p"
                && hostingServer !== null
                && sourceStatus.get(hostingServer)?.serverInfo?.queueEnabled === true
              }
              onPlay={handleQueuePlay}
            />
            <LobbyView
              // Remount on server change so local lobby state (playerCount,
              // game list) resets and the subscription effect re-runs against
              // the freshly-dialed socket — without this, switching servers
              // left the previous region's PlayerCount on screen. lobbyRetryKey
              // still drives the "Keep waiting" offline retry.
              key={`${hostingServer ?? "direct"}:${lobbyRetryKey}`}
              // Deliberately does NOT set a mode: the transport is chosen on
              // Host Game itself, so arriving there keeps whatever the player
              // last chose rather than silently overriding it.
              onHostGame={() => {
                preparationAttempt.current += 1;
                // The lobby's own Host Game never inherits a Discord seed.
                setHostSeed(null);
                setView("host-setup");
              }}
              onHostDraft={handleHostDraft}
              onJoinGame={handleJoinGame}
              onSpectate={handleSpectate}
              onServerOffline={handleServerOffline}
            />
          </>
        )}

        {view === "host-setup" && (
          <HostSetup
            // Remounts the form when a new Discord link arrives while it is
            // mounted, so the seed is applied once, at mount.
            key={hostSeed?.code ?? "manual"}
            seed={hostSeed ?? undefined}
            preparationEpoch={{
              get current() { return preparationAttempt.current; },
              invalidate: () => {
                preparationAttempt.current += 1;
                setPendingAction(null);
                setBrokerOfflinePrompt(null);
              },
            }}
            onHost={handleHostSetupComplete}
            onBack={handleBack}
            connectionMode={connectionMode}
            onConnectionModeChange={(mode) => {
              // HostSetup may already have delegated its human-deck preparation.
              preparationAttempt.current += 1;
              setConnectionMode(mode);
            }}
            hostDisabled={liveCheck.status === "illegal" || liveCheck.status === "checking"}
            hostDisabledReason={
              liveCheck.status === "illegal"
                ? t("page.deckNotLegal", { format: liveCheck.format })
                : liveCheck.status === "checking"
                  ? t("deckLegalityChip.checkingLegality")
                  : undefined
            }
          />
        )}

        {view === "deck-select" && (
          <>
            {pendingAction?.type === "join" && pendingAction.context && (
              <div className="mb-4 w-full max-w-3xl rounded-[10px] border border-cyan-400/20 bg-cyan-500/[0.07] px-4 py-2.5 shadow-[0_8px_22px_rgba(0,0,0,0.18)] backdrop-blur-sm">
                <div className="text-[0.6rem] uppercase tracking-[0.22em] text-cyan-300/70">
                  {t("page.joining")}
                </div>
                <div className="mt-1 text-sm text-cyan-100">
                  <span className="font-medium">
                    {pendingAction.context.host_name || t("page.anonymous")}
                  </span>
                  {pendingAction.context.format && (
                    <span className="text-cyan-200/70">
                      {" "}· {pendingAction.context.format}
                    </span>
                  )}
                  {pendingAction.context.max_players != null && (
                    <span className="text-cyan-200/70">
                      {" "}· {pendingAction.context.current_players ?? 1}/
                      {pendingAction.context.max_players}
                    </span>
                  )}
                </div>
              </div>
            )}
            {/* No `onConfirmSelection` / `confirmLabel` — clicking a deck
                tile IS the confirmation. `handleSelectDeck` saves the
                choice and either executes the pending action or returns
                to the caller view in one step. */}
            <MyDecks
              mode="select"
              selectedFormat={selectedFormat}
              onSelectDeck={handleSelectDeck}
              onEditDeck={handleEditDeck}
              activeDeckName={activeDeckName}
            />
          </>
        )}

        </div>
      </MenuShell>
      <ConnectionToast />
      {serverOfflinePrompt && view === "lobby" && (
        <ServerOfflinePrompt
          serverAddress={hostingServer ?? undefined}
          onUseDirect={() => {
            setConnectionMode("p2p");
            setServerOfflinePrompt(false);
          }}
          onKeepWaiting={() => {
            setServerOfflinePrompt(false);
            // Force LobbyView to unmount + remount with a fresh WebSocket
            // connection attempt. All local state in LobbyView resets, which
            // is intentional — we want a clean retry.
            setLobbyRetryKey((k) => k + 1);
          }}
        />
      )}
      {brokerOfflinePrompt && (
        <BrokerOfflinePrompt
          serverAddress={brokerOfflinePrompt.serverAddress ?? undefined}
          onCancel={() => {
            preparationAttempt.current += 1;
            setBrokerOfflinePrompt(null);
          }}
          onContinueWithoutLobby={() => {
            const attempt = ++preparationAttempt.current;
            const { settings, selection } = brokerOfflinePrompt;
            setBrokerOfflinePrompt(null);
            void (async () => {
              const deck = await prepareHostDeck(settings, selection);
              if (attempt !== preparationAttempt.current) return;
              if (!deck) {
                showToast(t("page.couldNotLoadDeck"));
                return;
              }
              if (await startP2PHostingSession(bindHostSleeve(settings, selection), deck, {
                brokerUrl: null,
                roomName: settings.roomName,
              }) && attempt === preparationAttempt.current) navigate("/");
            })();
          }}
        />
      )}
      {joinErrorDialog && (
        <JoinErrorDialog
          title={joinErrorDialog.title}
          message={joinErrorDialog.message}
          primaryAction={joinErrorDialog.primaryAction}
          onDismiss={() => setJoinErrorDialog(null)}
        />
      )}
      {buildUpdate?.status === "updating" && (
        <JoinErrorDialog title={t("page.updatingTitle")} message={t("page.updatingMessage")} />
      )}
      {buildUpdate?.status === "manual" && (
        <JoinErrorDialog
          title={t("page.updateFailedTitle")}
          message={t("page.updateFailedMessage")}
          primaryAction={{
            label: t("page.joinErrorRefresh"),
            onClick: unlessSuperseded(buildUpdate.arrival, reloadOrToast),
          }}
          dismissLabel={t("page.continueAnyway")}
          onDismiss={unlessSuperseded(buildUpdate.arrival, () => continueOnThisBuild(buildUpdate.link))}
          dismissOnBackdrop={false}
        />
      )}
    </div>
  );
}

function MultiplayerOfflineUnavailable({ onHome }: { onHome: () => void }) {
  const { t } = useTranslation(["multiplayer", "menu"]);
  const embedded = useInShell();

  return (
    <div className="menu-scene relative flex min-h-screen flex-col overflow-hidden">
      {!embedded && <MenuParticles />}
      <div className="menu-scene__vignette" />
      <div className="menu-scene__sigil menu-scene__sigil--left" />
      <div className="menu-scene__sigil menu-scene__sigil--right" />
      <div className="menu-scene__haze" />
      <MenuShell
        eyebrow={t("page.eyebrow", { ns: "multiplayer" })}
        title={t("page.offlineUnavailableTitle", { ns: "multiplayer" })}
        description={t("page.offlineUnavailableDescription", { ns: "multiplayer" })}
        layout="stacked"
      >
        <MenuPanel className="relative z-10 flex w-full max-w-3xl flex-col items-start gap-4 px-5 py-6">
          <button
            onClick={onHome}
            className={menuButtonClass({ tone: "neutral", size: "sm" })}
          >
            {t("nav.home", { ns: "menu" })}
          </button>
        </MenuPanel>
      </MenuShell>
    </div>
  );
}

function DeckLegalityChip({ check }: { check: LiveCheck }) {
  const { t } = useTranslation("multiplayer");
  if (check.status === "idle") return null;

  const base =
    "mb-4 flex w-full max-w-3xl items-start gap-3 rounded-[10px] border px-4 py-2.5 shadow-[0_8px_22px_rgba(0,0,0,0.18)] backdrop-blur-sm";

  if (check.status === "checking") {
    return (
      <div className={`${base} border-white/10 bg-black/20`}>
        <span className="text-xs text-slate-400">
          {t("deckLegalityChip.checking", { format: check.format })}
        </span>
      </div>
    );
  }

  if (check.status === "legal") {
    return (
      <div
        className={`${base} border-emerald-400/20 bg-emerald-500/[0.07]`}
        role="status"
      >
        <span className="text-xs font-medium text-emerald-200">
          {t("deckLegalityChip.legal", { format: check.format })}
        </span>
      </div>
    );
  }

  // illegal — surface up to the first two reasons from the engine so the
  // user knows why before they try to host.
  const reasons = check.reasons.slice(0, 2);
  return (
    <div
      className={`${base} flex-col border-rose-400/20 bg-rose-500/[0.07]`}
      role="alert"
    >
      <div className="text-xs font-medium text-rose-200">
        {t("deckLegalityChip.notLegal", { format: check.format })}
      </div>
      {reasons.length > 0 && (
        <ul className="mt-1 list-inside list-disc text-[11px] leading-5 text-rose-200/80">
          {reasons.map((reason, i) => (
            <li key={i}>{reason}</li>
          ))}
        </ul>
      )}
    </div>
  );
}
