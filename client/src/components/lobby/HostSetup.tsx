import type { GameSleeveBindings } from "../../services/gameSleeves";
import { LanServers } from "./LanServers";
import { useCallback, useEffect, useId, useMemo, useRef, useState, type ReactNode } from "react";
import { useTranslation } from "react-i18next";

import type {
  CustomFormatDef,
  FormatConfig,
  FormatGroup,
  GameFormat,
  LoopDetectionMode,
  MatchType,
} from "../../adapter/types";
import { U8_MAX } from "../../adapter/types";
import { AI_DIFFICULTIES, isAiDifficulty } from "../../constants/ai";
import { FORMAT_REGISTRY, formatSuppliesDeck, isArchenemyFamilyFormat, isPlanechaseFamilyFormat } from "../../data/formatRegistry";
import {
  directoryLobbySources,
  FORMAT_DEFAULTS,
  isKnownFormat,
  isServerCompatible,
  lobbySources,
  useMultiplayerStore,
} from "../../stores/multiplayerStore";
import type {
  AiSeatConfig,
  ConnectionMode,
  HostingSettings,
  LobbySource,
} from "../../stores/multiplayerStore";
import { refreshServerDirectory, type DirectorySource } from "../../services/serverDirectory";
import type { HostSeed } from "../../pages/multiplayerPageState";
import { DEFAULT_MULTIPLAYER_SERVER_URL } from "../../config/multiplayerServer";
import { submitCandidateSeatDeck, useAiDeckCatalog } from "../../services/aiDeckCatalog";
import { useHordeSeating } from "../../hooks/useHordeSeating";
import {
  cedhSeatProblem,
  pickAiSeatDecks,
  resolveBracketDrawBase,
  resolveEffectiveAiRandomPool,
  type CedhSeatProblem,
} from "../../services/aiRandomPool";
import {
  summarizePoolSelection,
  withCatalogSavedNames,
} from "../../services/randomPoolSelection";
import { usePoolFolderIndex } from "../../hooks/usePoolFolderIndex";
import { CEDH_DIFFICULTY } from "../../services/cedhLock";
import { AI_DECK_RANDOM, usePreferencesStore, type AiDeckSelection } from "../../stores/preferencesStore";
import { bestOfThreeCeilingForFormat } from "../../services/engineRuntime";
import {
  deleteSavedCustomFormat,
  loadSavedCustomFormats,
  saveCustomFormat,
  type SavedCustomFormat,
} from "../../services/customFormats";
import { getHostAdapter } from "../../adapter/wasm-adapter";
import { isFormatConfigShape } from "../../adapter/format-config-shape";
import { captureSubmissionArtPreferences } from "../../services/deckSubmission";
import { AiDeckPicker } from "../menu/AiDeckPicker";
import { RandomPoolTree } from "../menu/RandomPoolTree";
import { menuButtonClass } from "../menu/buttonStyles";
import { PileSourceChoice } from "../menu/PileSourceChoice";
import { DEFAULT_PILE_CHOICE, pileSourceParam, suppliedAiDeckChoice, type PileChoice } from "../../services/pileSource";
import { ConnectionModeSwitch } from "./ConnectionModeSwitch";
import { IntegerField } from "../ui/IntegerField";
import { MenuSelect, type MenuSelectGroup } from "../ui/MenuSelect";

export type { AiSeatConfig };
export type HostSettings = HostingSettings;

interface HostSetupProps {
  /**
   * `serverUrl` is the server this submit chose to host on, and `null` means
   * exactly one thing: this submit chose no server, which is the P2P case.
   *
   * P2P broker selection happens when the parent executes the action, after
   * any deck-selection step. It is independent of this dedicated server pick.
   */
  onHost: (settings: HostSettings, serverUrl: string | null) => void | Promise<boolean>;
  onBack: () => void;
  /** Parent-owned epoch: capture before AI preparation; invalidate delegated work on source changes. */
  preparationEpoch: Readonly<{ current: number; invalidate: () => void }>;
  connectionMode: ConnectionMode;
  /** Host Game owns this choice; browsing and joining use either transport. */
  onConnectionModeChange: (mode: ConnectionMode) => void;
  /** When true, the host-submit button is disabled (e.g. live deck check
   * says the active deck is illegal for the chosen format, or a check is
   * still in flight). The parent surfaces the *reason* via the legality
   * chip above the form, so this only needs to gate the submit itself. */
  hostDisabled?: boolean;
  hostDisabledReason?: string;
  /** Discord-link prefill, applied once at mount. Fixes the connection mode,
   *  the server and the privacy settings; format and count are used when valid. */
  seed?: HostSeed;
}

// Format options derive from the engine-authored FORMAT_REGISTRY so new
// formats added in `crates/engine/src/types/format.rs` flow through to this
// picker automatically. Surface-specific guards live at submit/render
// boundaries below.
const FORMAT_OPTIONS: { format: GameFormat; label: string; description: string; group: FormatGroup }[] = FORMAT_REGISTRY.map((m) => ({
  format: m.format,
  label: m.label,
  description: m.description,
  group: m.group,
}));

// <optgroup> render order for the format <select>. New engine FormatGroup
// variants become a TS exhaustiveness error here.
const GROUP_ORDER: Record<FormatGroup, number> = {
  Constructed: 0,
  Commander: 1,
  Limited: 2,
  Multiplayer: 3,
};

const FFA_DECK_SIZE_OPTIONS = [60, 40] as const;

/** One row of the host-target picker. The two listing fields answer different
 *  questions and are keyed differently on purpose. */
interface HostCandidate {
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
function fullHostCandidates(
  state: Parameters<typeof lobbySources>[0] & { directorySources: DirectorySource[] },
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
 * BOTH surfaces, because hosting uses both: the parent opens the browse socket
 * (`ensureSubscriptionSocket`, LOBBY surface) before it hosts, and
 * `openServerHostSocket` then dials the same server on the FULL surface.
 * Neither verdict is computed here — both were produced by
 * `serverProtocolRejection` in `projectDirectoryRow` and are only read.
 */
function hostRejection(listing: DirectorySource | null): string | null {
  if (!listing) return null;
  return listing.rejection ?? listing.fullRejection;
}

/** P2P uses a hub-and-spoke topology (see `p2p-adapter.ts` `P2PHostAdapter`):
 * the host holds one connection per guest and fans out filtered state, which
 * scales linearly. The ceiling here matches the engine's Free-for-All maximum
 * (`format.rs` `free_for_all`, max_players 6) rather than a transport limit. */
const P2P_MAX_PEERS = 6;
/** The AI layout the lobby asks `useHordeSeating` with: its reservation never depends on it. */
const NO_AI_LAYOUT: readonly boolean[] = [];

/** Status message per reason a cEDH table's AI seats cannot be served. */
const CEDH_SEAT_PROBLEM_KEYS = {
  NoCedhDeckForRandom: "menu:aiOpponent.cedhPoolEmpty",
  PinnedDeckNotCedh: "menu:aiOpponent.cedhToggle.hint",
} as const satisfies Record<CedhSeatProblem, string>;

/** Uppercase field label + optional hint wrapper (mirrors the design mockup's
 *  Host-setup `Field`). Pure presentation. */
function Field({
  label,
  hint,
  htmlFor,
  children,
}: {
  label: string;
  hint?: string;
  htmlFor?: string;
  children: ReactNode;
}) {
  // A wrapping <label> would absorb the control's own text into its accessible
  // name (breaking getByLabelText and screen-reader labels). Render the label as
  // a sibling associated by htmlFor instead; fall back to a plain span for
  // control groups (segmented buttons) that have no single labelable target.
  return (
    <div className="flex flex-col gap-1.5">
      {htmlFor ? (
        <label htmlFor={htmlFor} className="text-[0.62rem] font-semibold uppercase tracking-[0.18em] text-fg-meta">
          {label}
        </label>
      ) : (
        <span className="text-[0.62rem] font-semibold uppercase tracking-[0.18em] text-fg-meta">
          {label}
        </span>
      )}
      {children}
      {hint && <span className="text-[11.5px] leading-4 text-fg-meta">{hint}</span>}
    </div>
  );
}

/** iOS-style toggle switch (mirrors the mockup's Host-setup `Toggle`). The
 *  on-state accent follows the connection mode (emerald server / cyan P2P). */
function Toggle({
  label,
  describedBy,
  on,
  onChange,
  accent,
}: {
  label: string;
  describedBy?: string;
  on: boolean;
  onChange: (next: boolean) => void;
  accent: "emerald" | "cyan";
}) {
  const onBg = accent === "cyan" ? "bg-cyan-400/50" : "bg-emerald-400/50";
  const knob = on ? (accent === "cyan" ? "bg-cyan-200" : "bg-emerald-200") : "bg-slate-400";
  return (
    <button
      type="button"
      role="switch"
      aria-label={label}
      aria-describedby={describedBy}
      aria-checked={on}
      onClick={() => onChange(!on)}
      className="flex min-h-11 min-w-11 shrink-0 items-center justify-center rounded-full"
    >
      <span aria-hidden="true" className={`flex h-6 w-[42px] items-center rounded-full p-0.5 transition-colors ${on ? onBg : "bg-white/12"}`}>
        <span className={`h-5 w-5 rounded-full transition-transform duration-150 ${knob} ${on ? "translate-x-[18px]" : ""}`} />
      </span>
    </button>
  );
}

/** A label + description row with a trailing {@link Toggle} (the mockup's
 *  privacy/timing option rows). */
function OptionRow({
  label,
  desc,
  on,
  onChange,
  accent,
}: {
  label: string;
  desc?: string;
  on: boolean;
  onChange: (next: boolean) => void;
  accent: "emerald" | "cyan";
}) {
  const descriptionId = useId();
  return (
    <div className="flex items-center justify-between gap-4">
      <div className="min-w-0">
        <div className="text-sm text-fg-card-body">{label}</div>
        {desc && <div id={descriptionId} className="mt-0.5 text-xs text-fg-meta">{desc}</div>}
      </div>
      <Toggle label={label} describedBy={desc ? descriptionId : undefined} on={on} onChange={onChange} accent={accent} />
    </div>
  );
}

/** Host, waiting-player, and AI seat glyphs for the Player Seats panel. */
function CrownGlyph({ className = "h-4 w-4" }: { className?: string }) {
  return (
    <svg aria-hidden="true" viewBox="0 0 24 24" className={`${className} fill-current`}>
      <path d="M3 7l4 4 5-6 5 6 4-4-1.5 11h-15L3 7Zm2.4 13h13.2v1.5H5.4V20Z" />
    </svg>
  );
}
function HumanGlyph({ className = "h-4 w-4" }: { className?: string }) {
  return (
    <svg aria-hidden="true" viewBox="0 0 24 24" className={`${className} fill-current`}>
      <path d="M12 12a4.5 4.5 0 1 0 0-9 4.5 4.5 0 0 0 0 9Zm0 2c-4.2 0-7.5 2.2-7.5 5v1h15v-1c0-2.8-3.3-5-7.5-5Z" />
    </svg>
  );
}
function BotGlyph({ className = "h-4 w-4" }: { className?: string }) {
  return (
    <svg aria-hidden="true" viewBox="0 0 24 24" className={`${className} fill-current`}>
      <path d="M12 2a1.5 1.5 0 0 1 1.5 1.5V5H17a3 3 0 0 1 3 3v8a3 3 0 0 1-3 3H7a3 3 0 0 1-3-3V8a3 3 0 0 1 3-3h3.5V3.5A1.5 1.5 0 0 1 12 2ZM9 10.5a1.5 1.5 0 1 0 0 3 1.5 1.5 0 0 0 0-3Zm6 0a1.5 1.5 0 1 0 0 3 1.5 1.5 0 0 0 0-3ZM2 11h1.5v4H2a1 1 0 0 1-1-1v-2a1 1 0 0 1 1-1Zm18.5 0H22a1 1 0 0 1 1 1v2a1 1 0 0 1-1 1h-1.5v-4Z" />
    </svg>
  );
}

/**
 * The engine's best-of-three ceiling for `format`, or `null` until it resolves
 * for exactly this format. A failed lookup answers `"Bo1"` so Bo3 is never
 * offered on an unknown ceiling.
 */
export function useBestOfThreeCeiling(format: GameFormat | null): MatchType | null {
  const [answer, setAnswer] = useState<{ format: GameFormat; ceiling: MatchType } | null>(null);
  useEffect(() => {
    if (format === null) return;
    let cancelled = false;
    void (async () => {
      let ceiling: MatchType;
      try {
        ceiling = await bestOfThreeCeilingForFormat(format);
      } catch {
        ceiling = "Bo1";
      }
      if (!cancelled) setAnswer({ format, ceiling });
    })();
    return () => {
      cancelled = true;
    };
  }, [format]);
  return format !== null && answer?.format === format ? answer.ceiling : null;
}

/** Bo3 is the one value the engine's answer admits; anything else plays Bo1. */
export function cappedMatchType(selected: MatchType, ceiling: MatchType | null): MatchType {
  return ceiling === "Bo3" ? selected : "Bo1";
}

export function HostSetup({
  onHost,
  onBack,
  preparationEpoch,
  connectionMode,
  onConnectionModeChange,
  hostDisabled = false,
  hostDisabledReason,
  seed,
}: HostSetupProps) {
  const { t } = useTranslation(["multiplayer", "menu", "common"]);
  // Player name is edited in `PlayerIdentityBanner` above this form (see
  // MultiplayerPage). We read it here only to submit it and to seed the
  // room-name placeholder — this form itself intentionally has no
  // player-name field to avoid the two-inputs-for-one-value confusion.
  const displayName = useMultiplayerStore((s) => s.displayName);
  const setFormatConfig = useMultiplayerStore((s) => s.setFormatConfig);
  const setCompatibilityPlayerCount = useMultiplayerStore(
    (s) => s.setCompatibilityPlayerCount,
  );
  const hostingStatus = useMultiplayerStore((s) => s.hostingStatus);
  // The host-target picker's inputs. Read through selectors rather than
  // `getState()` so a directory refresh re-renders the list.
  const hostingServer = useMultiplayerStore((s) => s.hostingServer);
  const userLobbySources = useMultiplayerStore((s) => s.userLobbySources);
  const sourceStatus = useMultiplayerStore((s) => s.sourceStatus);
  const directorySources = useMultiplayerStore((s) => s.directorySources);
  const disabledDirectorySources = useMultiplayerStore((s) => s.disabledDirectorySources);

  // Seed the format picker from whatever the user last selected (persisted
  // in the store). This means navigating away and back to host-setup keeps
  // the chosen format, and downstream views (the deck picker reached via
  // "Change Deck") can read the format from the store to filter decks.
  const storeFormatConfig = useMultiplayerStore((s) => s.formatConfig);
  const lastHostConfig = useMultiplayerStore((s) => s.lastHostConfig);
  const rememberHostConfig = useMultiplayerStore((s) => s.rememberHostConfig);
  const clearRememberedHostConfig = useMultiplayerStore((s) => s.clearRememberedHostConfig);

  const hostCandidates = useMemo(
    () => fullHostCandidates({
      userLobbySources, sourceStatus, directorySources, disabledDirectorySources,
    }),
    [userLobbySources, sourceStatus, directorySources, disabledDirectorySources],
  );
  const selectableCandidates = hostCandidates.filter((candidate) => {
    const status = sourceStatus.get(candidate.source.url);
    return hostRejection(candidate.listing) === null
      && status?.state === "open"
      && status.serverInfo?.mode === "Full"
      && isServerCompatible(status.serverInfo);
  });
  const dedicatedAvailable = selectableCandidates.length > 0;
  // A Discord link fixes the mode: a `server` param means a dedicated game.
  const isP2P = seed
    ? seed.serverUrl === null
    : connectionMode === "p2p" || !dedicatedAvailable;

  // Host setup is also a direct entry point. Discover and connect here as
  // well as in LobbyView, using the store's shared sockets and directory TTL.
  const sourceUrls = JSON.stringify(lobbySources({
    userLobbySources, sourceStatus, directorySources, disabledDirectorySources,
  }).map((source) => source.url).sort());
  const checkConnections = useCallback(() => {
    void refreshServerDirectory();
    const urls: string[] = JSON.parse(sourceUrls);
    for (const url of urls) {
      void useMultiplayerStore.getState().ensureSubscriptionSocket(url);
    }
  }, [sourceUrls]);
  useEffect(() => {
    checkConnections();
    const onVisible = () => {
      if (document.visibilityState === "visible") checkConnections();
    };
    document.addEventListener("visibilitychange", onVisible);
    return () => document.removeEventListener("visibilitychange", onVisible);
  }, [checkConnections]);

  // Persist the fallback so recovery never switches the form back underneath
  // the player. A submitted action separately retains its chosen transport.
  useEffect(() => {
    if (connectionMode === "server" && !dedicatedAvailable) {
      onConnectionModeChange("p2p");
    }
  }, [connectionMode, dedicatedAvailable, onConnectionModeChange]);

  // Restore the player's last host-setup choices across sessions — but only
  // when they're still hostable in this connection mode. A remembered format
  // whose minimum exceeds the P2P mesh ceiling can't run over P2P, so we drop
  // back to defaults rather than seed an unhostable configuration.
  //
  // `FORMAT_DEFAULTS` is built from the BUILT-IN registry and has no entry for
  // any `Custom:<id>` key, so indexing it with a remembered custom format
  // returns `undefined` and reading `.min_players` off that throws — a hard
  // crash on mount for anyone whose last hosted game used a custom format.
  // Guard with `isKnownFormat` (the same predicate `normalizeRememberedHostConfig`
  // uses) and fall back to the format's OWN already-resolved `FormatConfig`,
  // which for a custom format is the only source of truth for these fields.
  // A Discord seed's format and count apply only when this mode can host them;
  // otherwise they fall back to the defaults and the form says so.
  const seedFormat: FormatConfig | null =
    seed?.format != null
    && isKnownFormat(seed.format)
    && (!isP2P || FORMAT_DEFAULTS[seed.format].min_players <= P2P_MAX_PEERS)
      ? FORMAT_DEFAULTS[seed.format]
      : null;
  const seedPlayers: number | null =
    seedFormat !== null
    && seed?.playerCount != null
    && seed.playerCount >= seedFormat.min_players
    && seed.playerCount <= (isP2P ? Math.min(seedFormat.max_players, P2P_MAX_PEERS) : seedFormat.max_players)
      ? seed.playerCount
      : null;
  const seedIgnored =
    seed !== undefined
    && ((seed.format !== null && seedFormat === null) || (seed.playerCount !== null && seedPlayers === null));

  const rememberedMinPlayers =
    lastHostConfig == null
      ? null
      : isKnownFormat(lastHostConfig.format)
        ? FORMAT_DEFAULTS[lastHostConfig.format].min_players
        : lastHostConfig.formatConfig.min_players;
  // A Discord game must not inherit remembered AI seats, visibility or count.
  const remembered =
    seed === undefined
    && lastHostConfig != null
    && rememberedMinPlayers != null
    && (!isP2P || rememberedMinPlayers <= P2P_MAX_PEERS)
      ? lastHostConfig
      : null;
  const initialFormatConfig =
    seedFormat ?? remembered?.formatConfig ?? storeFormatConfig ?? FORMAT_DEFAULTS.Commander;
  // Clamp a remembered player count to what this mode/format can actually seat.
  const seatCeiling = isP2P
    ? Math.min(initialFormatConfig.max_players, P2P_MAX_PEERS)
    : initialFormatConfig.max_players;

  const [roomName, setRoomName] = useState(seed?.roomName?.slice(0, 40) ?? "");
  const [isPublic, setIsPublic] = useState(seed ? false : (remembered?.isPublic ?? true));
  const [showPassword, setShowPassword] = useState(false);
  const [password, setPassword] = useState("");
  const [selectedFormat, setSelectedFormat] = useState<GameFormat>(
    initialFormatConfig.format,
  );
  const [formatConfig, setLocalFormatConfig] =
    useState<FormatConfig>(initialFormatConfig);
  // Horde raises the count to the engine's seating floor once that answer
  // arrives (the `hordeSeating` effect below).
  const initialMinPlayers = initialFormatConfig.min_players;
  const [playerCount, setPlayerCount] = useState(
    seedPlayers ?? Math.min(Math.max(remembered?.playerCount ?? initialMinPlayers, initialMinPlayers), seatCeiling),
  );
  const [matchType, setMatchType] = useState<MatchType>(remembered?.matchType ?? "Bo1");
  // CR 732.2a: combo (infinite-loop) detector opt-in, chosen at match creation and
  // immutable during play. Available at every player count (Commander infinites).
  const [loopDetection, setLoopDetection] = useState<LoopDetectionMode>(
    remembered?.loopDetection ?? { type: "Off" },
  );
  const [aiSeats, setAiSeats] = useState<AiSeatConfig[]>(remembered?.aiSeats ?? []);
  const [startWhenFull, setStartWhenFull] = useState(remembered?.startWhenFull ?? true);
  const [isSubmitting, setIsSubmitting] = useState(false);
  const preparationAttempt = useRef(0);
  useEffect(() => {
    setIsSubmitting(false);
    return () => { preparationAttempt.current += 1; };
  }, [seed, connectionMode]);

  // ── Axis A: saved custom formats (client-persisted) ────────────────────
  // `savedCustomFormatId` is what identifies WHICH saved definition is active:
  // every Axis-A save carries the engine's reserved sentinel `CustomFormatId(0)`
  // by design, so `selectedFormat` is the string "Custom:0" for all of them and
  // cannot tell two apart.
  const [savedFormats, setSavedFormats] = useState<SavedCustomFormat[]>(() =>
    loadSavedCustomFormats(),
  );
  const [savedCustomFormatId, setSavedCustomFormatId] = useState<string | null>(
    remembered?.savedCustomFormatId ?? null,
  );
  const [customFormatName, setCustomFormatName] = useState("");
  /** True while a saved format's `FormatConfig` is being resolved by the engine.
   *  Gates the picker and the submit button so no partially-resolved config can
   *  be selected or hosted. */
  const [isResolvingFormat, setIsResolvingFormat] = useState(false);
  const [customFormatError, setCustomFormatError] = useState<string | null>(null);
  /** Monotonic token for format resolves. A resolve that finishes after a newer
   *  one started must not write its stale config into state. */
  const formatResolveSeq = useRef(0);
  const ceiling = useBestOfThreeCeiling(formatConfig.format);
  const effectiveMatchType = playerCount === 2 ? cappedMatchType(matchType, ceiling) : "Bo1";
  const bo3Disabled = playerCount !== 2 || ceiling !== "Bo3";
  const aiDeckCatalog = useAiDeckCatalog({
    selectedFormat: formatConfig.format,
    selectedMatchType: effectiveMatchType,
  });
  // A supplied-deck format's AI seats submit nothing, so no catalog deck is
  // needed and no per-seat deck picker is shown.
  const suppliesDeck = formatSuppliesDeck(formatConfig.format);
  // Random seats draw from the player's single-player pool preferences; Host Game
  // shows no filter controls of its own.
  const aiArchetypeFilter = usePreferencesStore((s) => s.aiArchetypeFilter);
  const aiCoverageFloor = usePreferencesStore((s) => s.aiCoverageFloor);
  const aiBracketFilter = usePreferencesStore((s) => s.aiBracketFilter);
  const aiPoolSelection = usePreferencesStore((s) => s.aiPoolSelection);
  // Reactive folder revision: the preview memos below resolve through this
  // index so a deck moved between folders recomputes instead of serving
  // stale membership.
  const poolFolderIndex = usePoolFolderIndex();
  const [pile, setPile] = useState<PileChoice>(DEFAULT_PILE_CHOICE);
  const handlePileChange = (next: PileChoice) => {
    // Legality refreshes allocate a new choice for the SAME source. Only a
    // source change abandons both local AI and delegated page preparation.
    if (pileSourceParam(next.source) !== pileSourceParam(pile.source)) {
      preparationAttempt.current += 1;
      setIsSubmitting(false);
      preparationEpoch.invalidate();
    }
    setPile(next);
  };
  // A pile is picked for one format; any format change returns to the default pile.
  const [pileFormat, setPileFormat] = useState(formatConfig.format);
  if (pileFormat !== formatConfig.format) {
    setPileFormat(formatConfig.format);
    setPile(DEFAULT_PILE_CHOICE);
  }
  // No AI seats in a Discord game: its seats are promised to the Discord
  // players, and an all-AI table would never register the requested code.
  const aiSeatsSupported =
    seed === undefined && !formatConfig.team_based && !isPlanechaseFamilyFormat(formatConfig.format);
  // Horde Magic: the engine resolves the roster's seating
  // (`FormatConfig::horde_seating`) — its survivor floor, and the seats a
  // hosted lobby reserves as the self-piloting Horde. Both transports refuse
  // a table with no AI run covering the roster, and seats cannot be added
  // once the room opens, so a hosted room is born with those seats reserved
  // rather than letting the host build an all-human table that Start then
  // refuses. The reservation never depends on the AI layout, so the hook is
  // asked with an empty one. `null` outside Horde and while pending.
  const { seating: hordeSeating, error: hordeSeatingError } = useHordeSeating(formatConfig, NO_AI_LAYOUT);
  // The reserved seats are applied (not state) so a seat the host toggles, a
  // count change, and a remembered config all land on the same reservation;
  // the panel locks the toggle on these seats. A Discord seed cannot staff
  // AI, so it reserves nothing. A remembered cEDH difficulty cannot survive
  // here: the server's bracket gate validates the seat's submitted deck, and
  // the Horde seat submits a placeholder the engine discards — a cEDH tag on
  // it would refuse every start.
  const hordeReservedSeats: readonly number[] = aiSeatsSupported
    ? (hordeSeating?.reserved_seats ?? [])
    : [];
  const hordeReservedSeat = (seatIndex: number) => hordeReservedSeats.includes(seatIndex);
  const effectiveAiSeats: AiSeatConfig[] = (() => {
    if (!aiSeatsSupported) return [];
    if (hordeReservedSeats.length === 0) return aiSeats;
    const reserved: AiSeatConfig[] = hordeReservedSeats.map((seatIndex) => {
      const existing = aiSeats.find((s) => s.seatIndex === seatIndex);
      return existing?.difficulty === CEDH_DIFFICULTY
        ? { ...existing, difficulty: "Medium" }
        : (existing ?? { seatIndex, difficulty: "Medium", deckName: null, deckId: AI_DECK_RANDOM });
    });
    return [...reserved, ...aiSeats.filter((s) => !hordeReservedSeat(s.seatIndex))];
  })();
  // AI seats that draw a catalog deck at submit. Horde-reserved seats submit
  // the supplied placeholder (the engine discards it and injects the
  // challenge library), so they skip the catalog gate, the cEDH seat check,
  // and the Random draw — a host with no survivor-compatible saved deck can
  // still host, and an empty catalog never blocks or crashes the submit.
  const catalogAiSeats = effectiveAiSeats.filter((s) => !hordeReservedSeat(s.seatIndex));
  // A remembered config can carry a CEDH seat; the table is then cEDH and its
  // Random pool is restricted to bracket 5 (Commander formats only).
  const hostCedh = catalogAiSeats.some((s) => s.difficulty === CEDH_DIFFICULTY);
  // Same layering as game start (`pickAiSeatDecks`): bracket with catalog
  // fallback, then the folder/deck curation (falling back when it matches
  // nothing), then the archetype + coverage soft preferences (falling back to
  // the curated pool) — resolved through the shared authority so the seat
  // pickers preview what Random seats can actually draw.
  const aiRandomPool = useMemo(
    () =>
      resolveEffectiveAiRandomPool(
        withCatalogSavedNames(aiDeckCatalog.candidates),
        {
          bracketFilter: aiBracketFilter,
          cedhMode: hostCedh,
          selectedFormat: formatConfig.format,
          poolSelection: aiPoolSelection,
          archetypeFilter: aiArchetypeFilter,
          coverageFloor: aiCoverageFloor,
        },
        poolFolderIndex,
      ),
    [
      aiDeckCatalog.candidates,
      aiBracketFilter,
      hostCedh,
      formatConfig.format,
      aiPoolSelection,
      aiArchetypeFilter,
      aiCoverageFloor,
      poolFolderIndex,
    ],
  );
  // The tree lists the full legal catalog (the curation is format-global),
  // but reports playable counts against the draw base — the same base
  // `pickAiSeatDecks` draws from — so a selection the bracket filter empties
  // warns instead of silently falling back.
  const poolTreeItems = useMemo(
    () => withCatalogSavedNames(aiDeckCatalog.candidates),
    [aiDeckCatalog.candidates],
  );
  // Group toggles clear overrides against the complete raw universe: the
  // curation is format-global, so an override on a currently-unlisted deck
  // must not survive a folder-wide unselect.
  const poolToggleItems = useMemo(
    () => withCatalogSavedNames(aiDeckCatalog.allCandidates),
    [aiDeckCatalog.allCandidates],
  );
  const poolBaseIds = useMemo(
    () =>
      new Set(
        resolveBracketDrawBase(aiDeckCatalog.candidates, {
          bracketFilter: aiBracketFilter,
          cedhMode: hostCedh,
          selectedFormat: formatConfig.format,
        }).map((candidate) => candidate.id),
      ),
    [aiDeckCatalog.candidates, aiBracketFilter, hostCedh, formatConfig.format],
  );
  // Decks are selected but none survive the bracket restriction, so Random
  // seats silently fall back to the full bracket pool. Say so next to the
  // seats (the tree warns too) — the "Random (N)" count alone hides the why.
  const poolConflictForHost = useMemo(() => {
    const summary = summarizePoolSelection(poolTreeItems, aiPoolSelection, poolBaseIds, poolFolderIndex);
    return summary.selected > 0 && summary.playable === 0 && summary.baseSize > 0 ? summary : null;
  }, [poolTreeItems, aiPoolSelection, poolBaseIds, poolFolderIndex]);
  // A cEDH table with an AI seat no bracket-5 deck can serve (a Random seat over
  // an empty bracket-5 pool, or a seat pinned to a non-bracket-5 deck) would be
  // refused by the engine's bracket gate, so block hosting.
  const cedhSeatProblemForHost: CedhSeatProblem | null =
    catalogAiSeats.length > 0 && !suppliesDeck && !aiDeckCatalog.loading
      ? cedhSeatProblem({
          catalog: aiDeckCatalog.candidates,
          requestedDeckIds: catalogAiSeats.map((s) => s.deckId ?? AI_DECK_RANDOM),
          bracketFilter: aiBracketFilter,
          cedhMode: hostCedh,
          selectedFormat: formatConfig.format,
        })
      : null;

  // Mirror the in-flight format to the store on every change so sibling
  // views (the deck picker shown when the user clicks "Change Deck" out
  // of this form) can filter by the format the user is actively
  // configuring — not just the one they submitted last time. Mirror the
  // format-level invariants only; `max_players` is the format's ceiling
  // here (not the user's chosen count), so overwriting it with the local
  // `playerCount` would collapse the picker on re-entry. The submission
  // payload injects `playerCount` via `finalConfig` below.
  useEffect(() => {
    setFormatConfig(formatConfig);
    setCompatibilityPlayerCount(playerCount);
  }, [formatConfig, playerCount, setCompatibilityPlayerCount, setFormatConfig]);

  const maxPlayers = isP2P
    ? Math.min(formatConfig.max_players, P2P_MAX_PEERS)
    : formatConfig.max_players;
  // Horde: the seat count holds one survivor plus the roster — the engine's
  // seating floor, applied whether or not this form may staff the roster
  // with AI (a Discord seed reserves nothing but still needs the seats).
  const minSeatCount = hordeSeating?.min_players ?? formatConfig.min_players;
  // Raise the count to that floor once the engine answers: a remembered
  // count from an older client, a Two Towers config inherited from
  // single-player, or a fresh format pick starts at the format's bare
  // minimum. A seeded room keeps its seeded count until the host picks
  // another format.
  const keepSeededCount = useRef(seedPlayers !== null);
  useEffect(() => {
    if (!hordeSeating || keepSeededCount.current) return;
    const floor = Math.min(hordeSeating.min_players, maxPlayers);
    setPlayerCount((count) => Math.max(count, floor));
  }, [hordeSeating, maxPlayers]);
  const accentTone = isP2P ? "cyan" : "emerald";
  /** Apply a freshly-resolved format config. Shared by the built-in picker and
   *  the saved-custom-format picker so both reset the same dependent state. */
  const applyResolvedFormat = (
    format: GameFormat,
    config: FormatConfig,
    savedId: string | null,
  ) => {
    setSelectedFormat(format);
    setLocalFormatConfig(config);
    setSavedCustomFormatId(savedId);
    // Let multi-seat formats start at their own minimum (e.g. Commander's
    // min is 2, so it still defaults to a duel but users can bump up to 4).
    // Horde is then raised to its engine seating floor by the effect above.
    keepSeededCount.current = false;
    const newCount = config.min_players;
    setPlayerCount(newCount);
    setCompatibilityPlayerCount(newCount);
    if (newCount !== 2) {
      setMatchType("Bo1");
    }
    setAiSeats([]);
  };

  const handleFormatSelect = (format: GameFormat) => {
    // Only built-in formats reach here: `formatMenuGroups` is built from
    // `availableFormats`, itself derived from the engine's built-in registry.
    // Guarded anyway so a future caller cannot reintroduce the
    // `FORMAT_DEFAULTS[custom]` crash.
    if (!isKnownFormat(format)) return;
    // A built-in selection supersedes any in-flight custom resolve.
    formatResolveSeq.current += 1;
    setIsResolvingFormat(false);
    setCustomFormatError(null);
    applyResolvedFormat(format, FORMAT_DEFAULTS[format], null);
  };

  /**
   * Select a saved custom format.
   *
   * Deliberately `async`, and NO state setter runs before the engine's resolver
   * has answered: `FormatConfig::for_custom_rules` is the single authority for
   * turning saved rules into an active config, and a half-applied selection
   * (new format string, old config) is exactly the mixed state that would be
   * submitted if the user clicked Host mid-resolve. While this is in flight the
   * picker and the submit button are disabled, and the pre-selection config
   * remains intact and hostable.
   */
  const handleSavedFormatSelect = async (saved: SavedCustomFormat) => {
    const token = formatResolveSeq.current + 1;
    formatResolveSeq.current = token;
    setIsResolvingFormat(true);
    setCustomFormatError(null);
    try {
      const resolved = await getHostAdapter().formatConfigForCustomRules(saved.def.rules);
      // A newer selection started while this was resolving — discard.
      if (formatResolveSeq.current !== token) return;
      if (!isFormatConfigShape(resolved)) {
        setCustomFormatError(t("hostSetup.customFormatResolveFailed"));
        return;
      }
      applyResolvedFormat(resolved.format, resolved, saved.id);
    } catch {
      if (formatResolveSeq.current !== token) return;
      setCustomFormatError(t("hostSetup.customFormatResolveFailed"));
    } finally {
      if (formatResolveSeq.current === token) setIsResolvingFormat(false);
    }
  };

  /**
   * Capture the current lobby setup as a saved custom format.
   *
   * The ENGINE builds the definition (`customFormatFromLobbyConfig`); this only
   * persists what it returns. Its rejection message is surfaced verbatim —
   * Planechase / Archenemy / Momir carry an auxiliary deck or component that
   * `StructuralRules` cannot represent, an already-custom source would silently
   * lose its own legality rules, and an empty name has nothing to label. The
   * frontend must not re-derive any of those conditions.
   */
  const handleSaveAsCustomFormat = async () => {
    const name = customFormatName.trim();
    setCustomFormatError(null);
    try {
      const def = await getHostAdapter().customFormatFromLobbyConfig(name, formatConfig);
      const saved = saveCustomFormat(name, def as CustomFormatDef);
      setSavedFormats(loadSavedCustomFormats());
      setCustomFormatName("");
      await handleSavedFormatSelect(saved);
    } catch (err) {
      setCustomFormatError(err instanceof Error ? err.message : String(err));
    }
  };

  const handleDeleteSavedFormat = (id: string) => {
    // A selection may still be resolving when its saved definition is removed.
    // Invalidate that resolver before changing the local record so its delayed
    // result cannot restore a definition that no longer exists.
    formatResolveSeq.current += 1;
    setIsResolvingFormat(false);
    deleteSavedCustomFormat(id);
    setSavedFormats(loadSavedCustomFormats());
    if (lastHostConfig?.savedCustomFormatId === id) {
      clearRememberedHostConfig();
    }
    // Deleting the active selection falls back to a built-in, so the form is
    // never left pointing at a definition that no longer exists.
    if (savedCustomFormatId === id) {
      handleFormatSelect("Commander");
    }
  };

  const handlePlayerCountChange = (count: number) => {
    setPlayerCount(count);
    setCompatibilityPlayerCount(count);
    if (count !== 2) {
      setMatchType("Bo1");
    }
    // Remove AI seats that exceed the new count (seat 0 is always the host)
    setAiSeats((prev) => prev.filter((s) => s.seatIndex < count));
    // A picked archenemy seat strands when the table shrinks below it. Clamp
    // to the last seat (a guest seat), preserving the "someone else is the
    // archenemy" intent rather than silently handing the role to the host.
    if (isArchenemyFamilyFormat(formatConfig.format) && (formatConfig.archenemy_player ?? 0) >= count) {
      setLocalFormatConfig((prev) => ({ ...prev, archenemy_player: count - 1 }));
    }
  };

  // A format whose MINIMUM exceeds the P2P ceiling cannot be clamped into
  // range — only replaced. The mount path above screens the REMEMBERED config
  // for this, but not the store `formatConfig` it falls back to, and it cannot
  // see a switch made while this form stays mounted — so this effect covers
  // both a store-seeded mount and the live flip. Without it the seat clamp
  // below drives `playerCount` under
  // `formatConfig.min_players`: the seat picker renders an empty range
  // (`Array.from` coerces the negative length to 0) and Host submits a
  // configuration the format itself rejects. Only a custom format can reach
  // this — every built-in one seats at most `P2P_MAX_PEERS` — so the fallback
  // is the same default the mount path uses, applied through
  // `applyResolvedFormat` so every dependent field resets with it. Both effects
  // run in the SAME commit, so the clamp below would otherwise read this
  // render's stale `playerCount` and overwrite the seat count set here —
  // landing on the ceiling rather than the replacement format's own minimum.
  // It yields to this guard instead; see its own comment.
  useEffect(() => {
    if (!isP2P || formatConfig.min_players <= P2P_MAX_PEERS) return;
    applyResolvedFormat("Commander", FORMAT_DEFAULTS.Commander, null);
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [isP2P, formatConfig.min_players]);

  // The mode switch above this form can lower the seat ceiling while the form
  // is mounted (P2P seats at most `P2P_MAX_PEERS`), and this component is not
  // remounted on a mode change — so the mount-time clamp on `playerCount`
  // above is not enough. Anchored to the LIVE ceiling (`maxPlayers`, which is
  // also what the seat buttons render from), and routed through
  // `handlePlayerCountChange` so the AI seats past the new count are pruned
  // with it rather than being submitted from `effectiveAiSeats`.
  //
  // Guarded on the comparison and depending on the VALUES it reads, never on
  // `handlePlayerCountChange`: that is a component-body function whose identity
  // changes every render, so depending on it would re-render forever.
  useEffect(() => {
    if (playerCount <= maxPlayers) return;
    // Yield to the format guard above when it is firing in this same commit:
    // it replaces the whole format and seats it at the replacement's own
    // minimum, and clamping to the ceiling here would overwrite that. The next
    // render re-evaluates both against the format that actually landed.
    if (isP2P && formatConfig.min_players > P2P_MAX_PEERS) return;
    handlePlayerCountChange(maxPlayers);
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [playerCount, maxPlayers, isP2P, formatConfig.min_players]);

  const handleDeckSizeChange = (deckSize: number) => {
    // Variant-preserving: the engine is the authority for whether the format's
    // rule is a minimum or an exact count (CR 100.5 / CR 903.5a); this picker
    // edits only the count.
    setLocalFormatConfig((prev) => ({ ...prev, deck_size: { ...prev.deck_size, data: deckSize } }));
  };

  const toggleAiSeat = (seatIndex: number) => {
    setAiSeats((prev) => {
      const existing = prev.find((s) => s.seatIndex === seatIndex);
      if (existing) {
        return prev.filter((s) => s.seatIndex !== seatIndex);
      }
      return [...prev, { seatIndex, difficulty: "Medium", deckName: null, deckId: AI_DECK_RANDOM }];
    });
  };

  const setAiDeckId = (seatIndex: number, deckId: AiDeckSelection) => {
    setAiSeats((prev) =>
      prev.map((s) => (s.seatIndex === seatIndex ? { ...s, deckId } : s)),
    );
  };

  const setAiDifficulty = (seatIndex: number, difficulty: string) => {
    // Horde-reserved seats are synthesized by `effectiveAiSeats` when `aiSeats`
    // has no entry for them, yet their difficulty menu is live — so a change
    // must insert the seat when it is missing, or the pick is silently dropped
    // and the game submits the synthesized Medium.
    setAiSeats((prev) => {
      if (!prev.some((s) => s.seatIndex === seatIndex)) {
        return [...prev, { seatIndex, difficulty, deckName: null, deckId: AI_DECK_RANDOM }];
      }
      return prev.map((s) => (s.seatIndex === seatIndex ? { ...s, difficulty } : s));
    });
  };

  /** Each AI seat paired with a concrete catalog decklist: Random seats are drawn
   *  from the single-player pool preferences, pinned seats keep their pick. The
   *  seat's `deckId` stays the user's selection (Random remains Random) so the
   *  all-AI local start can still apply its own Random draw and cEDH fail-fast.
   *  Horde-reserved seats submit the supplied placeholder instead — the engine
   *  discards it and injects the challenge library at load — so they stay out
   *  of the catalog draw (which has nothing Horde-tagged to offer and would
   *  hand back `undefined` over an empty catalog). */
  const resolveCatalogAiSeats = async (localSleeves: GameSleeveBindings): Promise<AiSeatConfig[]> => {
    const snapshot = captureSubmissionArtPreferences();
    const ordered = [...effectiveAiSeats].sort((a, b) => a.seatIndex - b.seatIndex);
    const catalogOrdered = ordered.filter((seat) => !hordeReservedSeat(seat.seatIndex));
    const requestedDeckIds = catalogOrdered.map((seat) => seat.deckId ?? AI_DECK_RANDOM);
    const picks = pickAiSeatDecks({
      catalog: aiDeckCatalog.candidates,
      requestedDeckIds,
      archetypeFilter: aiArchetypeFilter,
      coverageFloor: aiCoverageFloor,
      bracketFilter: aiBracketFilter,
      cedhMode: hostCedh,
      selectedFormat: formatConfig.format,
      poolSelection: aiPoolSelection,
    });
    const submittedBySeat = new Map<number, AiSeatConfig>();
    await Promise.all(catalogOrdered.map(async (seat, i) => {
      submittedBySeat.set(seat.seatIndex, {
        ...seat,
        deckId: requestedDeckIds[i],
        deck: {
          type: "DeckList" as const,
          data: await submitCandidateSeatDeck(picks[i], snapshot, requestedDeckIds[i], (hashes) => {
            localSleeves[seat.seatIndex] = hashes;
          }),
        },
      });
    }));
    return ordered.map(
      (seat) => submittedBySeat.get(seat.seatIndex) ?? { ...seat, deck: suppliedAiDeckChoice().choice },
    );
  };

  const handleHost = async () => {
    if (submitDisabled) return;
    // A format resolve in flight means `formatConfig` is still the previous
    // (valid) selection. `submitDisabled` already blocks the button; this is
    // the belt-and-braces guard for a programmatic form submit.
    if (isResolvingFormat) return;
    const attempt = ++preparationAttempt.current;
    const parentAttempt = preparationEpoch.current;
    setIsSubmitting(true);
    try {
      // The submission uses the chosen count; persistence keeps the format ceiling.
      let finalConfig = { ...formatConfig, max_players: playerCount };
      // Belt-and-braces: a stranded archenemy seat (a click beating the
      // clamp to the commit boundary) must not submit past the table edge.
      if (
        isArchenemyFamilyFormat(finalConfig.format) &&
        (finalConfig.archenemy_player ?? 0) >= playerCount
      ) {
        finalConfig = { ...finalConfig, archenemy_player: playerCount - 1 };
      }
      // Resolve Random locally: the server uses a different starter-deck pool.
      // The batch captures one art authority, while remembered seats stay selections.
      const localSleeves: GameSleeveBindings = {};
      const submittedAiSeats: AiSeatConfig[] = suppliesDeck
        ? effectiveAiSeats.map((seat) => ({ ...seat, deck: suppliedAiDeckChoice().choice }))
        : await resolveCatalogAiSeats(localSleeves);
      // A newer page action can supersede this still-mounted form.
      // Fence both remembered selections and delegation into a new page attempt.
      if (attempt !== preparationAttempt.current || parentAttempt !== preparationEpoch.current) return;
      const trimmedRoomName = roomName.trim();
      const resolvedRoomName =
        trimmedRoomName.length > 0
          ? trimmedRoomName
          : displayName
            ? `${displayName}'s table`
            : null;
      // A Discord game's pinned private settings must not become the defaults.
      // Room name and password are intentionally not persisted.
      if (!seed) {
        rememberHostConfig({
          format: selectedFormat,
          formatConfig,
          // Every Axis-A save uses Custom:0; this identifies the saved definition.
          savedCustomFormatId,
          playerCount,
          matchType,
          loopDetection,
          isPublic,
          startWhenFull,
          // Ranked rating updates are not implemented; transport retains the field.
          ranked: false,
          aiSeats: effectiveAiSeats,
        });
      }
      await onHost(
        {
          displayName,
          public: isPublic,
          password: showPassword ? password : "",
          timerSeconds: null,
          formatConfig: finalConfig,
          matchType: effectiveMatchType,
          loopDetection,
          aiSeats: submittedAiSeats,
          ...(Object.keys(localSleeves).length > 0 && { localSleeves }),
          startWhenFull,
          ranked: false,
          roomName: resolvedRoomName,
          pile: pile.source,
          ...(seed ? { requestedCode: seed.code } : {}),
        },
        // `null` in P2P — this submit chose no server, and the parent then
        // makes the same live `hostingServer` read it makes today. Passing the
        // anchor here instead would latch it at submit time, which is wrong for
        // a flow that can route through deck-select before it runs.
        isP2P ? null : selected,
      );
    } catch {
      // The parent surfaces the specific failure as a toast/dialog.
    } finally {
      // Every exit releases its own latch, including parent-epoch cancellation,
      // rejection and successful delegation. Never release a successor's latch;
      // the store's hostingStatus independently gates an opened/connecting room.
      if (attempt === preparationAttempt.current) setIsSubmitting(false);
    }
  };

  // Filter formats: P2P supports 2-6 players (hub-and-spoke, see P2P_MAX_PEERS),
  // so any format whose minimum is reachable from that ceiling is listable.
  // Formats requiring more seats than the ceiling are hidden here to avoid
  // advertising a configuration we can't actually host.
  const availableFormats = useMemo(
    () =>
      isP2P
        ? FORMAT_OPTIONS.filter(
            (f) => FORMAT_DEFAULTS[f.format].min_players <= P2P_MAX_PEERS,
          )
        : FORMAT_OPTIONS,
    [isP2P],
  );

  /**
   * The user's explicit pick, when they have made one. Session-local: choosing
   * a game server for one match must not repoint `hostingServer`, which is the
   * P2P broker target, the direct-codes sentinel and the browsing anchor all at
   * once.
   */
  const [hostServerUrl, setHostServerUrl] = useState<string>(
    () =>
      selectableCandidates.find((candidate) => candidate.source.url === hostingServer)
        ?.source.url
      ?? selectableCandidates[0]?.source.url
      ?? DEFAULT_MULTIPLAYER_SERVER_URL,
  );

  /** Retain an explicit pick while connected, otherwise use the best available
   * server. With no candidates, the form uses P2P and submits a null URL. */
  const selected =
    seed?.serverUrl
    ?? (selectableCandidates.some((candidate) => candidate.source.url === hostServerUrl)
      ? hostServerUrl
      : (selectableCandidates[0]?.source.url ?? DEFAULT_MULTIPLAYER_SERVER_URL));

  // Shared field-input grammar (mockup Host-setup inputs).
  const inp =
    "w-full rounded-[12px] border border-hairline bg-black/28 px-3.5 py-2.5 text-sm text-white placeholder-gray-500 outline-none transition-colors focus:border-hairline-hover";
  const segWrap = "flex rounded-[12px] bg-black/28 p-1 ring-1 ring-white/10";
  const seg = (on: boolean, extra = "") =>
    `flex-1 rounded-[9px] px-3 py-1.5 text-xs font-medium transition-colors ${
      on ? "bg-white/10 text-white" : "text-fg-meta hover:text-slate-200"
    } ${extra}`;
  const formatMeta = availableFormats.find((f) => f.format === selectedFormat);
  const activeSavedFormat = savedFormats.find((s) => s.id === savedCustomFormatId) ?? null;
  const availableSavedFormats = isP2P
    ? savedFormats.filter(
        (saved) => saved.def.rules.structural.min_players <= P2P_MAX_PEERS,
      )
    : savedFormats;
  // A custom format has no registry metadata, so its label/description come
  // from the engine-authored `CustomFormatDef` instead.
  const formatLabel = activeSavedFormat
    ? activeSavedFormat.def.label
    : (formatMeta?.label ?? selectedFormat);
  const formatDescription = activeSavedFormat
    ? activeSavedFormat.def.description
    : formatMeta?.description;
  const formatMenuGroups = useMemo((): MenuSelectGroup[] => {
    const groups: MenuSelectGroup[] = [];
    for (const group of (Object.keys(GROUP_ORDER) as FormatGroup[]).sort(
      (a, b) => GROUP_ORDER[a] - GROUP_ORDER[b],
    )) {
      const groupFormats = availableFormats.filter((f) => f.group === group);
      if (groupFormats.length === 0) continue;
      groups.push({
        label: group,
        items: groupFormats.map((opt) => ({
          value: opt.format,
          label: opt.label,
        })),
      });
    }
    return groups;
  }, [availableFormats]);
  const difficultyMenuItems = useMemo(
    () =>
      AI_DIFFICULTIES.map(({ id }) => ({
        value: id,
        label: t(`menu:aiDifficulty.levels.${id}`),
      })),
    [t],
  );
  // No CustomFormatRules deck-validation resolver exists yet (Phase 1d) —
  // `validate_deck_for_format` (the authoritative game-creation gate) rejects
  // EVERY Custom-format deck unconditionally, for any deck, so hosting or
  // joining with a saved custom format deterministically fails at
  // initialization today. The live-check chip reports this format as
  // "idle" (deliberately not "illegal" — the engine has no opinion, not a
  // rejection), so `hostDisabled` alone never catches this case. Block
  // submission locally instead of letting the user walk the full
  // save/select/deck-pick flow into a guaranteed dead end.
  const customFormatHostUnavailable = activeSavedFormat !== null;
  const submitDisabled =
    hostDisabled
    || customFormatHostUnavailable
    || isSubmitting
    || isResolvingFormat
    || hostingStatus !== "idle"
    || (catalogAiSeats.length > 0
      && !suppliesDeck
      && (aiDeckCatalog.loading || aiDeckCatalog.candidates.length === 0))
    || cedhSeatProblemForHost !== null
    || !pile.legal
    // Horde: hold Host until the engine's seating answer lands — the room
    // is born with its reserved Horde seats, and seats cannot be added once
    // it opens. A refused config also leaves no answer; the alert above the
    // button says why.
    || (formatConfig.format === "Horde" && hordeSeating === null);

  return (
    <form
      onSubmit={(e) => { e.preventDefault(); void handleHost(); }}
      className="relative z-10 flex w-full flex-col gap-5"
    >
      {/* Mode first: it changes what every control below it means, so it sits
          above format and seats rather than among the option rows. */}
      {seed ? (
        // A Discord game's connection and privacy come from the post.
        <div className="flex max-w-2xl flex-col gap-1 text-sm leading-6">
          <p className="text-slate-200">{t("hostSetup.botGameNotice", { code: seed.code })}</p>
          {seedIgnored && (
            <p role="status" className="text-amber-200">{t("hostSetup.botSeedIgnored")}</p>
          )}
        </div>
      ) : (
        <>
          <Field label={t("connectionMode.label")}>
            <div className="max-w-sm">
              <ConnectionModeSwitch
                value={isP2P ? "p2p" : "server"}
                onChange={onConnectionModeChange}
                dedicatedAvailable={dedicatedAvailable}
              />
            </div>
            {!dedicatedAvailable && (
              <div className="flex flex-wrap items-center gap-x-3 text-sm text-slate-400">
                <p role="status">{t("hostSetup.dedicatedUnavailable")}</p>
                <button type="button" onClick={checkConnections} className="min-h-11 px-2 text-slate-200 underline underline-offset-4 hover:text-white">
                  {t("connectionToast.retry")}
                </button>
              </div>
            )}
          </Field>

          <LanServers />
        </>
      )}

      <p className="max-w-2xl text-sm leading-6 text-slate-400">
        {/* A Discord game is listed by its post, so its copy drops the lobby sentence. */}
        {t(seed
          ? (isP2P ? "hostSetup.botP2PNotice" : "hostSetup.botServerNotice")
          : (isP2P ? "hostSetup.p2pNotice" : "hostSetup.hostServerHelp"))}
      </p>

      {/* Two-column table-setup grammar (design mockup HostScreen): form panel
          beside a sticky seat panel + primary CTA. Stacks to one column below lg. */}
      <div className="grid w-full grid-cols-1 gap-5 lg:grid-cols-[minmax(0,1fr)_260px] lg:items-start">
        {/* ----- left: configuration form ----- */}
        <div className="surface-card flex flex-col gap-4 rounded-panel border border-hairline p-5">
          {/* Room name — per-match label, distinct from the player's name
              (edited in the `PlayerIdentityBanner` above this form). Blank falls
              back to the player's name on the server side. */}
          <Field
            label={`${t("hostSetup.roomName")} (${t("hostSetup.optional")})`}
            htmlFor="host-setup-room"
            hint={`${t("hostSetup.roomNameHelp")}${displayName ? t("hostSetup.roomNameHelpDefault", { name: displayName }) : ""}`}
          >
            <input
              id="host-setup-room"
              type="text"
              value={roomName}
              onChange={(e) => setRoomName(e.target.value)}
              placeholder={
                displayName
                  ? t("hostSetup.roomNameDefaultPlaceholder", { name: displayName })
                  : t("hostSetup.roomNamePlaceholder")
              }
              maxLength={40}
              className={inp}
            />
          </Field>

          <div className="grid grid-cols-1 gap-4 sm:grid-cols-2">
            {/* Format — grouped MenuSelect mirrors the engine's FormatGroup
                taxonomy. fitContainer keeps the trigger inside the grid column;
                menuLayout="dropdown" anchors below the trigger on all widths. */}
            <Field label={t("hostSetup.format")} hint={formatDescription}>
              <MenuSelect
                ariaLabel={t("hostSetup.format")}
                label={isResolvingFormat ? t("hostSetup.loadingCustomFormat") : formatLabel}
                selectedValue={selectedFormat}
                groups={formatMenuGroups}
                onSelect={(value) => handleFormatSelect(value as GameFormat)}
                menuLayout="dropdown"
                fitContainer
                wrapperClassName="w-full min-w-0"
                className={`${inp} min-h-[44px] w-full cursor-pointer font-medium`}
              />
            </Field>

            {customFormatHostUnavailable && (
              <p role="status" className="text-xs text-amber-300 sm:col-span-2">
                {t("hostSetup.customFormatHostingUnavailable")}
              </p>
            )}

            <div className="sm:col-span-2 empty:hidden">
              <PileSourceChoice
                format={formatConfig.format}
                value={pile.source}
                onChange={handlePileChange}
              />
            </div>

            <Field label={t("hostSetup.startingLife")} htmlFor="host-setup-life">
              <IntegerField
                id="host-setup-life"
                value={formatConfig.starting_life}
                min={1}
                onCommit={(starting_life) =>
                  setLocalFormatConfig((prev) => ({ ...prev, starting_life }))
                }
                className={inp}
              />
            </Field>
          </div>

          <div className="grid grid-cols-1 gap-4 sm:grid-cols-2">
            {/* Player count — hidden for fixed-seat formats like Standard
                (min==max==2). `maxPlayers` already clamps to the P2P mesh
                ceiling so the picker never offers an unhostable seat. */}
            {minSeatCount !== maxPlayers && (
              <Field
                label={t(formatConfig.format === "Horde" ? "hostSetup.hordePlayers" : "hostSetup.players")}
                hint={formatConfig.format === "Horde" ? t("hostSetup.hordePlayersHint") : undefined}
              >
                <div className={segWrap}>
                  {Array.from(
                    { length: maxPlayers - minSeatCount + 1 },
                    (_, i) => minSeatCount + i,
                  ).map((count) => (
                    <button type="button" key={count} onClick={() => handlePlayerCountChange(count)} className={seg(playerCount === count)}>
                      {count}
                    </button>
                  ))}
                </div>
              </Field>
            )}

            {/* Archenemy seat (Archenemy family only). Seat numbers are 1-based
                to match the seat panel below and the lobby's `Player N` names;
                seat 0 is always the host. */}
            {isArchenemyFamilyFormat(formatConfig.format) && (
              <Field label={t("hostSetup.archenemySeat")}>
                <div className={segWrap}>
                  {Array.from({ length: playerCount }, (_, seat) => (
                    <button
                      type="button"
                      key={seat}
                      onClick={() => setLocalFormatConfig((prev) => ({ ...prev, archenemy_player: seat }))}
                      className={seg((formatConfig.archenemy_player ?? 0) === seat)}
                    >
                      {seat === 0 ? t("hostSetup.youHost") : t("hostSetup.seat", { number: seat + 1 })}
                    </button>
                  ))}
                </div>
              </Field>
            )}

            <Field label={t("hostSetup.matchType")}>
              <div className={segWrap}>
                <button type="button" onClick={() => setMatchType("Bo1")} className={seg(effectiveMatchType === "Bo1")}>
                  {t("hostSetup.bo1")}
                </button>
                <button
                  type="button"
                  onClick={() => setMatchType("Bo3")}
                  disabled={bo3Disabled}
                  className={seg(effectiveMatchType === "Bo3", bo3Disabled ? "cursor-not-allowed opacity-40" : "")}
                >
                  {t("hostSetup.bo3")}
                </button>
              </div>
            </Field>

            {/* CR 732.2a: combo (infinite-loop) detector opt-in, immutable once the
                match starts. Offered at every player count (Commander infinites). */}
            <Field label={t("common:comboDetector.label")}>
              <div className={segWrap} title={t("common:comboDetector.title")}>
                <button
                  type="button"
                  onClick={() => setLoopDetection({ type: "Off" })}
                  className={seg(loopDetection.type === "Off")}
                >
                  {t("common:comboDetector.off")}
                </button>
                <button
                  type="button"
                  onClick={() => setLoopDetection({ type: "Interactive" })}
                  className={seg(loopDetection.type === "Interactive")}
                >
                  {t("common:comboDetector.interactive")}
                </button>
              </div>
            </Field>
          </div>
          {/* The seat ceiling is a live consequence of the mode switch above,
              so say so rather than letting seats vanish from the picker. The
              number is `P2P_MAX_PEERS` — never a literal. */}
          {isP2P && formatConfig.max_players > P2P_MAX_PEERS && (
            <p role="status" className="-mt-1 text-xs text-fg-meta">
              {t("hostSetup.p2pSeatCap", { max: P2P_MAX_PEERS })}
            </p>
          )}
          {playerCount !== 2 && <p className="-mt-1 text-xs text-fg-meta">{t("hostSetup.bo3Note")}</p>}

          {/* Free-for-all deck size (FFA only) */}
          {selectedFormat === "FreeForAll" && (
            <Field label={t("hostSetup.deckSize")}>
              <div className={segWrap}>
                {FFA_DECK_SIZE_OPTIONS.map((deckSize) => (
                  <button type="button" key={deckSize} onClick={() => handleDeckSizeChange(deckSize)} className={seg(formatConfig.deck_size.data === deckSize)}>
                    {deckSize}
                  </button>
                ))}
              </div>
            </Field>
          )}

          {/* Commander damage threshold (Commander only) */}
          {formatConfig.commander_damage_threshold != null && (
            <Field label={t("hostSetup.commanderDamage")} htmlFor="host-setup-cmd-dmg">
              <IntegerField
                id="host-setup-cmd-dmg"
                value={formatConfig.commander_damage_threshold ?? 21}
                min={1}
                max={255}
                onCommit={(threshold) =>
                  setLocalFormatConfig((prev) => ({
                    ...prev,
                    commander_damage_threshold: threshold,
                  }))
                }
                className={inp}
              />
            </Field>
          )}

          {/* Individual poison-loss threshold (CR 704.5c; absent in Two-Headed Giant) */}
          {formatConfig.poison_counter_threshold != null && (
            <Field label={t("hostSetup.poisonCounters")} htmlFor="host-setup-poison">
              <IntegerField
                id="host-setup-poison"
                value={formatConfig.poison_counter_threshold}
                min={1}
                max={U8_MAX}
                onCommit={(poison_counter_threshold) =>
                  setLocalFormatConfig((prev) => ({
                    ...prev,
                    poison_counter_threshold,
                  }))
                }
                className={inp}
              />
            </Field>
          )}

          <div className="border-t border-hairline-strong" />

          {/* Axis A — save the current setup as a reusable custom format, and
              pick from previously saved ones. Definitions are built by the
              ENGINE and persisted client-side; there is no server registry. */}
          <div className="flex flex-col gap-2.5">
            <Field
              label={t("hostSetup.savedFormats")}
              htmlFor="host-setup-custom-format-name"
            >
              <div className="flex gap-2">
                <input
                  id="host-setup-custom-format-name"
                  type="text"
                  value={customFormatName}
                  onChange={(e) => setCustomFormatName(e.target.value)}
                  onKeyDown={(e) => {
                    // This field lives inside the Host Game <form>, whose
                    // onSubmit calls handleHost(). Without this, pressing
                    // Enter to confirm a format name would instead submit the
                    // form and start hosting immediately.
                    if (e.key !== "Enter") return;
                    e.preventDefault();
                    if (customFormatName.trim().length === 0 || isResolvingFormat) return;
                    void handleSaveAsCustomFormat();
                  }}
                  placeholder={t("hostSetup.customFormatNamePlaceholder")}
                  maxLength={40}
                  className={inp}
                />
                <button
                  type="button"
                  onClick={() => void handleSaveAsCustomFormat()}
                  disabled={customFormatName.trim().length === 0 || isResolvingFormat}
                  className={`${menuButtonClass({ tone: accentTone, size: "sm" })} shrink-0 whitespace-nowrap disabled:cursor-not-allowed disabled:opacity-50`}
                >
                  {t("hostSetup.saveAsCustomFormat")}
                </button>
              </div>
            </Field>

            {customFormatError && (
              <p role="alert" className="text-xs text-rose-300">
                {customFormatError}
              </p>
            )}

            {availableSavedFormats.length === 0 ? (
              <p className="text-xs text-fg-meta">{t("hostSetup.noSavedCustomFormats")}</p>
            ) : (
              <ul className="flex flex-col gap-1.5">
                {availableSavedFormats.map((saved) => (
                  <li
                    key={saved.id}
                    className="flex items-center gap-2.5 rounded-[12px] border border-hairline bg-black/20 px-3 py-2"
                  >
                    <div className="min-w-0 flex-1">
                      <div className="truncate text-[13px] text-fg-card-body">{saved.name}</div>
                      <div className="truncate text-[11px] text-fg-meta">
                        {saved.def.description}
                      </div>
                    </div>
                    <button
                      type="button"
                      onClick={() => void handleSavedFormatSelect(saved)}
                      disabled={isResolvingFormat || savedCustomFormatId === saved.id}
                      className={`${menuButtonClass({ tone: accentTone, size: "sm" })} shrink-0 disabled:cursor-not-allowed disabled:opacity-50`}
                    >
                      {savedCustomFormatId === saved.id
                        ? t("hostSetup.customFormatInUse")
                        : t("hostSetup.useCustomFormat")}
                    </button>
                    <button
                      type="button"
                      onClick={() => handleDeleteSavedFormat(saved.id)}
                      aria-label={t("hostSetup.deleteCustomFormat")}
                      className={`${menuButtonClass({ tone: "neutral", size: "sm" })} shrink-0`}
                    >
                      {t("hostSetup.deleteCustomFormat")}
                    </button>
                  </li>
                ))}
              </ul>
            )}
          </div>

          <div className="border-t border-hairline-strong" />

          {/* Host target — which server runs this match. Server mode only:
              P2P has no server to place the game on, so there is no selection
              to make and none is reported. */}
          {!isP2P && !seed && (
            <Field
              label={t("hostSetup.hostServer")}
            >
              <MenuSelect
                ariaLabel={t("hostSetup.hostServer")}
                label={
                  hostCandidates.find((candidate) => candidate.source.url === selected)
                    ?.source.name
                  ?? selected
                }
                selectedValue={selected}
                items={hostCandidates.map((candidate) => ({
                  value: candidate.source.url,
                  disabled: !selectableCandidates.includes(candidate),
                  // A rejected candidate reads as `ServerPicker` renders one —
                  // the same `serverPicker.incompatibleVersion` line, off the
                  // same announced version — in place of a rank it cannot be
                  // chosen on. Otherwise the score is the directory's own
                  // 0–100 rank, rendered rather than recomputed; `undefined` is
                  // its "unranked".
                  label: hostRejection(candidate.listing) !== null
                    ? `${candidate.source.name} — ${t("serverPicker.incompatibleVersion", {
                        version: candidate.listing?.row.server_version,
                      })}`
                    : !selectableCandidates.includes(candidate)
                      ? `${candidate.source.name} — ${t("connectionDot.disconnected")}`
                    : candidate.source.score === undefined
                      ? t("hostSetup.hostServerUnscored", { name: candidate.source.name })
                      : t("hostSetup.hostServerScore", {
                          name: candidate.source.name,
                          score: candidate.source.score,
                        }),
                }))}
                onSelect={setHostServerUrl}
                menuLayout="dropdown"
                fitContainer
                wrapperClassName="w-full min-w-0"
                className={`${inp} min-h-[44px] w-full cursor-pointer font-medium`}
              />
            </Field>
          )}

          {/* Visibility is independent of who runs the game. */}
          {!seed && (
            <OptionRow
              label={t("hostSetup.listInLobby")}
              on={isPublic}
              onChange={setIsPublic}
              accent={accentTone}
            />
          )}
          <OptionRow label={t("hostSetup.startWhenFull")} on={startWhenFull} onChange={setStartWhenFull} accent={accentTone} />
          {/* Sandbox mode — capability flag, orthogonal to format; lets the host
              submit debug actions. Off by default; immutable for the session. */}
          <OptionRow
            label={t("hostSetup.sandboxMode")}
            desc={t("hostSetup.sandboxModeHelp")}
            on={formatConfig.allow_debug_actions}
            onChange={(v) => setLocalFormatConfig((prev) => ({ ...prev, allow_debug_actions: v }))}
            accent={accentTone}
          />
          {!seed && (
            <div className="flex flex-col gap-2.5">
              <OptionRow
                label={t("hostSetup.setPassword")}
                on={showPassword}
                onChange={(v) => {
                  setShowPassword(v);
                  if (!v) setPassword("");
                }}
                accent={accentTone}
              />
              {showPassword && (
                <input
                  type="password"
                  value={password}
                  onChange={(e) => setPassword(e.target.value)}
                  placeholder={t("hostSetup.passwordPlaceholder")}
                  aria-label={t("hostSetup.passwordPlaceholder")}
                  maxLength={32}
                  className={inp}
                />
              )}
            </div>
          )}
        </div>

        {/* ----- right: seat panel + primary CTA (sticky on lg) ----- */}
        <div className="flex flex-col gap-4 lg:sticky lg:top-4">
          {playerCount > 1 && (
            <div className="surface-card rounded-panel border border-hairline p-4">
              <div className="mb-3 text-[0.62rem] font-semibold uppercase tracking-[0.18em] text-fg-meta">
                {t("hostSetup.playerSeats")}
              </div>
              <div className="flex flex-col gap-2">
                {/* Seat 0 is always the host */}
                <div className="flex items-center gap-2.5 rounded-[12px] border border-hairline bg-black/20 px-3 py-2">
                  <span className="w-3.5 shrink-0 text-center font-mono text-[11px] text-fg-meta">1</span>
                  <span className="flex h-7 w-7 shrink-0 items-center justify-center rounded-[9px] border border-ember/50 bg-ember/15 text-ember-soft">
                    <CrownGlyph />
                  </span>
                  <span className="text-[13px] font-medium text-amber-200">{t("hostSetup.youHost")}</span>
                </div>
                {/* Seats 1..playerCount-1 */}
                {Array.from({ length: playerCount - 1 }, (_, i) => i + 1).map((seatIndex) => {
                  const aiSeat = effectiveAiSeats.find((s) => s.seatIndex === seatIndex);
                  // Horde Magic: a reserved Horde seat is always AI — its toggle
                  // is a fixed badge, its deck picker is hidden (the seat
                  // submits the supplied placeholder the engine discards), and
                  // cEDH is not offered (the server's bracket gate would refuse
                  // the placeholder). Difficulty still applies: it drives the
                  // Horde's combat decisions.
                  const hordeSeat = hordeReservedSeat(seatIndex);
                  return (
                    <div key={seatIndex} className="flex flex-col gap-2 rounded-[12px] border border-hairline bg-black/20 px-3 py-2">
                      <div className="flex items-center gap-2.5">
                        <span className="w-3.5 shrink-0 text-center font-mono text-[11px] text-fg-meta">{seatIndex + 1}</span>
                        <span className="flex h-7 w-7 shrink-0 items-center justify-center rounded-[9px] border border-hairline bg-white/5 text-fg-meta">
                          {aiSeat ? <BotGlyph /> : <HumanGlyph />}
                        </span>
                        {hordeSeat ? (
                          <span className="shrink-0 whitespace-nowrap rounded-badge bg-amber-500/20 px-2 py-0.5 text-[11px] font-semibold text-amber-300">
                            {t("hostSetup.hordeSeat")}
                          </span>
                        ) : (
                          aiSeatsSupported && (
                            <button
                              type="button"
                              onClick={() => toggleAiSeat(seatIndex)}
                              className={`shrink-0 whitespace-nowrap rounded-badge px-2 py-0.5 text-[11px] font-semibold transition-colors ${
                                aiSeat ? "bg-amber-500/20 text-amber-300" : "bg-cyan-500/20 text-cyan-300"
                              }`}
                            >
                              {aiSeat ? t("hostSetup.ai") : t("hostSetup.human")}
                            </button>
                          )
                        )}
                        {aiSeat ? (
                          <MenuSelect
                            ariaLabel={t("menu:aiDifficulty.label")}
                            label={
                              difficultyMenuItems.find((item) => item.value === aiSeat.difficulty)?.label ??
                              (isAiDifficulty(aiSeat.difficulty)
                                ? t(`menu:aiDifficulty.levels.${aiSeat.difficulty}`)
                                : t("menu:aiDifficulty.label"))
                            }
                            selectedValue={aiSeat.difficulty}
                            items={hordeSeat ? difficultyMenuItems.filter((item) => item.value !== CEDH_DIFFICULTY) : difficultyMenuItems}
                            onSelect={(value) => setAiDifficulty(seatIndex, value)}
                            menuLayout="dropdown"
                            wrapperClassName="ml-auto min-w-0"
                            className="rounded-[8px] border border-hairline bg-black/30 px-1.5 py-1 text-[11px] font-medium text-white"
                          />
                        ) : (
                          <span className="ml-auto text-[11px] text-fg-meta">{t("hostSetup.waitingForPlayer")}</span>
                        )}
                      </div>
                      {aiSeat && !suppliesDeck && !hordeSeat && (
                        <AiDeckPicker
                          value={aiSeat.deckId ?? AI_DECK_RANDOM}
                          candidates={aiDeckCatalog.candidates}
                          randomPool={aiRandomPool}
                          onChange={(deckId) => setAiDeckId(seatIndex, deckId)}
                          wrapperClassName="w-full min-w-0"
                          className="rounded-[8px] border border-hairline bg-black/30 px-1.5 py-1 text-[11px] font-medium text-white"
                        />
                      )}
                    </div>
                  );
                })}
              </div>
              {hordeReservedSeats.length > 0 && (
                <p role="status" className="mt-3 text-xs text-fg-meta">
                  {t("hostSetup.hordeSeatHint")}
                </p>
              )}
              {cedhSeatProblemForHost !== null && (
                <p role="status" className="mt-3 text-xs text-amber-300">
                  {t(CEDH_SEAT_PROBLEM_KEYS[cedhSeatProblemForHost])}
                </p>
              )}
              {poolConflictForHost !== null && (
                <p role="status" className="mt-3 text-xs text-amber-300">
                  {t("hostSetup.poolBracketConflict", { selected: poolConflictForHost.selected, total: poolConflictForHost.baseSize })}
                </p>
              )}
            </div>
          )}
          {catalogAiSeats.length > 0 && !suppliesDeck && !aiDeckCatalog.loading && (
            <div className="surface-card rounded-panel border border-hairline p-4">
              <RandomPoolTree pool="ai" items={poolTreeItems} allItems={poolToggleItems} baseIds={poolBaseIds} />
            </div>
          )}

          {hordeSeatingError !== null && (
            <p role="alert" className="text-xs text-amber-300">
              {t("hostSetup.hordeSeatingRejected", { reason: hordeSeatingError })}
            </p>
          )}
          <button
            type="submit"
            disabled={submitDisabled}
            title={
              customFormatHostUnavailable
                ? t("hostSetup.customFormatHostingUnavailable")
                : hostDisabled
                  ? hostDisabledReason
                  : undefined
            }
            aria-disabled={submitDisabled || undefined}
            className={`${menuButtonClass({ tone: accentTone, size: "md" })} w-full disabled:cursor-not-allowed disabled:opacity-50`}
          >
            {isSubmitting || hostingStatus !== "idle"
              ? t("hostSetup.opening")
              : isP2P
                ? t("hostSetup.hostP2PGame")
                : t("hostSetup.hostGame")}
          </button>
          <button
            type="button"
            onClick={() => {
              preparationAttempt.current += 1;
              setIsSubmitting(false);
              onBack();
            }}
            className={`${menuButtonClass({ tone: "neutral", size: "sm" })} w-full`}
          >
            {t("hostSetup.back")}
          </button>
        </div>
      </div>
    </form>
  );
}
