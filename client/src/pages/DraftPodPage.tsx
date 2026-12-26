/**
 * Draft Pod Page — P2P multiplayer draft flow.
 *
 * Progressive flow:
 * 1. Setup: host creates or guest joins a pod
 * 2. Lobby: 8-seat grid with bot-fill controls (DraftPodLobby)
 * 3. Drafting: pack display + pool panel (reuses Quick Draft components)
 * 4. Deckbuilding: LimitedDeckBuilder (reuses Quick Draft component)
 */

import { AnimatePresence } from "framer-motion";
import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import { useTranslation } from "react-i18next";
import { useLocation, useNavigate, useNavigationType, useSearchParams } from "react-router";

import { ConfirmDialog } from "../components/ui/ConfirmDialog";
import { MenuSelect } from "../components/ui/MenuSelect";
import type { CardHoverInfo } from "../components/card/CardPreview";
import { HoverCardPreview } from "../components/card/HoverCardPreview";
import { ScreenChrome } from "../components/chrome/ScreenChrome";
import {
  useDraftShellChrome,
  useInShell,
  type DraftShellPhoneAction,
  type DraftShellTopAction,
} from "../components/chrome/ShellContext";
import { usePreferencesStore } from "../stores/preferencesStore";
import { CubeSetupPanel } from "../components/draft/CubeSetupPanel";
import { DraftIntro } from "../components/draft/DraftIntro";
import { DraftPodLobby } from "../components/draft/DraftPodLobby";
import { DraftProgress } from "../components/draft/DraftProgress";
import { EliminationBracket } from "../components/draft/EliminationBracket";
import { HostControls, NativeHostStrip, useHostDraftTopActions } from "../components/draft/HostControls";
import { DraftLogModal } from "../components/draft/DraftLogModal";
import { LimitedDeckBuilder } from "../components/draft/LimitedDeckBuilder";
import { PackDisplay, type PackDisplayController } from "../components/draft/PackDisplay";
import { PickTimer } from "../components/draft/PickTimer";
import { draftKindForEntry, type DraftKind } from "../components/draft/draftKind";
import { distinctJoined, draftViewPresentation, isSharedStackDistribution, type SharedStackPileDecision } from "../adapter/draft-adapter";
import type { DraftPauseReason } from "../network/draftProtocol";
import { PodIcon } from "../components/draft/PodIcon";
import { PoolPanel } from "../components/draft/PoolPanel";
import { ScoreBadge } from "../components/draft/ScoreBadge";
import { SeatStatusRing } from "../components/draft/SeatStatusRing";
import { SetSelector } from "../components/draft/SetSelector";
import { StandingsTable } from "../components/draft/StandingsTable";
import { WinstonPileTable } from "../components/draft/WinstonPileTable";
import { PodErrorBanner } from "../components/draft/PodErrorBanner";
import {
  getResponsiveDraftLayout,
  loadDraftWorkspacePreferences,
  repairDraftWorkspacePackScale,
  repairDraftWorkspacePileScale,
  saveDraftWorkspacePreferences,
  setArrivingCardBoardPreferences,
  withBuilderLayoutChoices,
  type DraftWorkspacePreferences,
  type ResponsiveDraftLayout,
} from "../components/draft/workspace/workspacePreferences";
import { useDraftWorkspacePreferences } from "../components/draft/workspace/useDraftWorkspacePreferences";
import { DraftWorkspace } from "../components/draft/workspace/DraftWorkspace";
import { resolveCandidatePackCards } from "../components/draft/workspace/useWorkspaceDeckAnalysis";
import type { WorkspaceOrderingSnapshot } from "../components/draft/workspace/usePoolOrdering";
import { DEFAULT_PHYSICAL_DRAFT_ZONE, NO_DECK_ONLY_IDS, resolveWorkspacePickPlacement } from "../components/draft/workspace/workspacePlacement";
import {
  useDraftWorkspaceDrag,
  type DraftDropRequest,
  type DraftPickInteractionSnapshot,
} from "../components/draft/workspace/useDraftWorkspaceDrag";
import {
  countProjectedNames,
  projectWorkspacePartition,
} from "../components/draft/workspace/workspaceProjection";
import { DialogShell } from "../components/modal/DialogShell";
import { menuButtonClass } from "../components/menu/buttonStyles";
import { MenuPanel, MenuShell } from "../components/menu/MenuShell";
import {
  presentRedirectedHostDeparture,
  takeRedirectedHostDeparture,
  scopeDraftPodTerminalPresentation,
  type DraftRoomLeaveReference,
  COMMANDER_P2P_SEAT_CEILING,
  currentDraftOwnerGeneration,
  DraftDeckNotSubmittedError,
  draftPodScreen,
  intergamePromptKey,
  isDraftPodWorkspacePhase,
  isMultiplayerDraftPodLive,
  podDeckRegistrationRoute,
  useMultiplayerDraftStore,
  type DraftPodScreen,
  type GuestDraftResumeOutcome,
} from "../stores/multiplayerDraftStore";
import type { DraftPickDestination, DraftPickPlacementHint } from "../stores/draftStore";
import {
  isDraftPodSessionHeld,
  isHostedPodRecoveryFailureCurrent,
  isHostedPodRecoveryInFlight,
  hostedPodRouteIdentity,
  LOBBY_HOST_NAME_MAX_CHARS,
  LOBBY_LABEL_MAX_CHARS,
  LOBBY_LISTING_MAX_SEATS,
  nativeDraftSetupRouteToken,
  podListingEligible,
  storedDraftErrorMessage,
  useDraftPodStore,
  type HostedPodRecoveryFailure,
  type NativeDraftSetup,
  type NativeEntryFailure,
} from "../stores/draftPodStore";
import { useEffectiveOffline } from "../stores/connectivityStore";

// ── Setup Mode ────────────────────────────────────────────────────────

type SetupMode = "choose" | "host" | "join";

/** The pod store's workspace when a pending re-sort is ready to commit. */
function readLatestWorkspace(): WorkspaceOrderingSnapshot | undefined {
  const { view, workspaceState, pickInteractionLocked, paused } = useMultiplayerDraftStore.getState();
  if (!view || !workspaceState) return undefined;
  return {
    workspace: workspaceState,
    pool: view.pool,
    groups: view.pool_groups,
    locked: paused || pickInteractionLocked || draftViewPresentation(view).isReadOnly,
    baseline: { view, workspace: workspaceState },
  };
}

function readPickInteraction(): DraftPickInteractionSnapshot {
  const state = useMultiplayerDraftStore.getState();
  return {
    interactionGeneration: state.interactionGeneration,
    interactionGenerationCause: state.interactionGenerationCause,
    pickInteractionLocked: state.pickInteractionLocked,
    pendingPickIntent: state.pendingPickIntent,
  };
}

function subscribePickInteraction(listener: () => void): () => void {
  return useMultiplayerDraftStore.subscribe((state, previous) => {
    if (
      state.interactionGeneration !== previous.interactionGeneration
      || state.pickInteractionLocked !== previous.pickInteractionLocked
      || state.pendingPickIntent !== previous.pendingPickIntent
    ) listener();
  });
}

/** Any entry of this length fits the lobby's byte bound for a password. */
const POD_PASSWORD_MAX_LENGTH = 32;

/** On compact layouts Pause/Resume is the shell's top row's, so the compact panel repeats no top action. */
const NO_COMPACT_HOST_TOP_ACTIONS: readonly DraftShellTopAction[] = [];

/** A stored error in the reader's language, through the one mapping of stored error keys. */
function usePodErrorMessage(error: string | null): string | null {
  const { t } = useTranslation("draft");
  return error === null ? null : storedDraftErrorMessage(t, error);
}

/** Awaits the leave an exit has just called; true when no owner was installed, left or reset while it waited. */
async function exitLeaveIsCurrent(leaving: Promise<void>): Promise<boolean> {
  const generation = currentDraftOwnerGeneration();
  await leaving;
  return generation === currentDraftOwnerGeneration();
}

/** What a failed host recovery shows: its message, and whether it offers a retry. */
function hostRecoveryFailurePresentation(kind: HostedPodRecoveryFailure["kind"]): {
  messageKey: "podError.incompatible" | "podError.unreadable" | "podError.connection";
  offersRetry: boolean;
} {
  switch (kind) {
    case "incompatible":
      return { messageKey: "podError.incompatible", offersRetry: true };
    // A retry reads the same saved draft, which the engine still cannot read.
    case "unreadable":
      return { messageKey: "podError.unreadable", offersRetry: false };
    case "readFailure":
    case "initializationFailure":
      return { messageKey: "podError.connection", offersRetry: true };
  }
}

/**
 * The pod setup forms. With `nativeSetup`, the server this navigation admitted,
 * they create and join on that server: sets only, no password and no room
 * name, each bound to the route entry `routeToken` reads when it starts.
 * `nativeEntryFailure` is that route entry's failure: any step's shows on the
 * choice screen, where a setup remounted after its failure lands; a create's
 * also shows on the host form and a join's on the join form, and the seat
 * recovery's on neither form.
 */
function PodSetup({
  nativeSetup,
  routeToken,
  nativeEntryFailure,
}: {
  nativeSetup: NativeDraftSetup | null;
  routeToken: () => number;
  nativeEntryFailure: NativeEntryFailure | null;
}) {
  const { t } = useTranslation("draft");
  const effectiveOffline = useEffectiveOffline();
  const [mode, setMode] = useState<SetupMode>("choose");

  const config = useDraftPodStore((s) => s.config);
  const setConfig = useDraftPodStore((s) => s.setConfig);
  const hostDisplayName = useDraftPodStore((s) => s.hostDisplayName);
  const setHostDisplayName = useDraftPodStore((s) => s.setHostDisplayName);
  const guestDisplayName = useDraftPodStore((s) => s.guestDisplayName);
  const setGuestDisplayName = useDraftPodStore((s) => s.setGuestDisplayName);
  const adoptSavedDisplayName = useDraftPodStore((s) => s.adoptSavedDisplayName);
  const listing = useDraftPodStore((s) => s.listing);
  const setListing = useDraftPodStore((s) => s.setListing);
  const adoptRememberedListing = useDraftPodStore((s) => s.adoptRememberedListing);
  const [showPassword, setShowPassword] = useState(() => listing.password !== "");
  const joinCode = useDraftPodStore((s) => s.joinCode);
  const setJoinCode = useDraftPodStore((s) => s.setJoinCode);
  const createPod = useDraftPodStore((s) => s.createPod);
  const joinPod = useDraftPodStore((s) => s.joinPod);
  const configError = useDraftPodStore((s) => s.configError);
  const loadingPool = useDraftPodStore((s) => s.loadingPool);
  const poolMode = useDraftPodStore((s) => s.poolMode);
  const setPoolMode = useDraftPodStore((s) => s.setPoolMode);
  const setDraftMode = useDraftPodStore((s) => s.setDraftMode);
  const setSetDraftMode = useDraftPodStore((s) => s.setSetDraftMode);
  const setCubeForm = useDraftPodStore((s) => s.setCubeForm);
  const allowedPodSizes = useDraftPodStore((s) =>
    s.procedureCacheKey?.kind === s.config.kind
    && s.procedureCacheKey.tournamentFormat === s.config.tournamentFormat
      ? s.allowedPodSizes
      : null,
  );
  const packDistribution = useDraftPodStore((s) => s.packDistribution);
  const allowedSetLayouts = useDraftPodStore((s) => s.allowedSetLayouts);
  const postDraftPlay = useDraftPodStore((s) => s.postDraftPlay);
  // Only an engine-published TournamentPairings procedure plays rounds; unpublished is not offered.
  const playsRounds = postDraftPlay === "TournamentPairings";
  const packsPerPlayer = useDraftPodStore((s) => s.packsPerPlayer);
  const cubeMinDeckSize = useDraftPodStore((s) =>
    s.procedureCacheKey?.kind === s.config.kind
    && s.procedureCacheKey.tournamentFormat === s.config.tournamentFormat
      ? s.cubeMinDeckSize
      : null,
  );
  const refreshProcedure = useDraftPodStore((s) => s.refreshProcedure);

  // Seed both name inputs below from the saved multiplayer identity, so
  // hosting or joining a pod is not one more place to retype a name the player
  // already saved. On mount rather than per render: `adoptSavedDisplayName`
  // fills only an empty field, so re-seeding on every render would re-fill the
  // input mid-edit (measured: clearing it and typing "Bea" under a dependency-
  // less effect lands "AliceBea") instead of leaving it editable.
  useEffect(() => {
    adoptSavedDisplayName();
  }, [adoptSavedDisplayName]);

  useEffect(() => {
    adoptRememberedListing();
  }, [adoptRememberedListing]);

  // The kind radios record intent (`setConfig`) but publish nothing, so the
  // ENGINE's per-kind axes — booster count and allowed seat set — are re-read here
  // whenever the selected kind changes. Without this the set selector would
  // have no booster count to build a pack list against on the default entry,
  // which reaches this page with no `?kind=` deep link to load one.
  useEffect(() => {
    if (effectiveOffline) return;
    // A host recovery that can still commit publishes its own procedure, and
    // a refresh started here would supersede that recovery.
    if (isHostedPodRecoveryInFlight()) return;
    void refreshProcedure();
  }, [effectiveOffline, refreshProcedure, config.kind, config.tournamentFormat]);
  // Total over `DraftKind`: a future kind is a TS2741 at this literal rather than
  // a blank line under the radios. Values are already-resolved strings.
  const kindDescription: Record<Exclude<DraftKind, "Quick">, string> = {
    Premier: t("podSetup.kindPremierDesc"),
    Traditional: t("podSetup.kindTraditionalDesc"),
    Sealed: t("podSetup.kindSealedDesc"),
    CommanderDraft: t("podSetup.kindCommanderDraftDesc"),
    Winston: t("podSetup.kindWinstonDesc"),
  };
  const tournamentDescription = config.tournamentFormat === "Swiss"
    ? t("podSetup.tournamentSwissDesc")
    : t("podSetup.tournamentEliminationDesc");
  const policyDescription = config.podPolicy === "Competitive"
    ? (playsRounds ? t("podSetup.policyCompetitiveDesc") : t("podSetup.policyCompetitiveNoRoundsDesc"))
    : (playsRounds ? t("podSetup.policyCasualDesc") : t("podSetup.policyCasualNoRoundsDesc"));
  const podSizeDescription = t("podSetup.podSizeDesc", { count: config.podSize });
  const podSizeItems = useMemo(
    () => (allowedPodSizes ?? []).map((podSize) => ({
      value: String(podSize),
      label: t("podSetup.playerCount", { count: podSize }),
    })),
    [allowedPodSizes, t],
  );
  const podSizeLabel =
    podSizeItems.find((item) => item.value === String(config.podSize))?.label ??
    t("podSetup.playerCount", { count: config.podSize });
  const configErrorMessage = usePodErrorMessage(configError);
  const nativeEntryMessage = usePodErrorMessage(nativeEntryFailure?.error ?? null);
  const nativeCreateMessage = nativeEntryFailure?.step === "create" ? nativeEntryMessage : null;
  const nativeJoinMessage = nativeEntryFailure?.step === "join" ? nativeEntryMessage : null;
  // The native setup's create or join, bound to the route entry current when it starts.
  const nativeEntry = () => nativeSetup && { setup: nativeSetup, routeToken: routeToken() };
  // The seat ceiling is the lobby broker's; a server lists any pod it admits.
  const listingEligible = nativeSetup !== null || podListingEligible(config.podSize);
  const listed = listing.isPublic && listingEligible;
  const hostName = hostDisplayName.trim();

  if (effectiveOffline) {
    return (
      <div className="mx-auto flex w-full max-w-2xl flex-col gap-6">
        {mode !== "choose" && (
          <button
            onClick={() => setMode("choose")}
            className="w-fit text-sm text-white/50 hover:text-white/80"
          >
            {t("podSetup.back")}
          </button>
        )}
        <div className="rounded-card border border-amber-400/20 bg-amber-400/5 px-5 py-4 text-sm text-amber-100">
          {t("offline.unavailableDescription")}
        </div>
        {configErrorMessage && (
          <div className="rounded-lg border border-red-400/20 bg-red-400/5 px-4 py-3 text-sm text-red-300">
            {configErrorMessage}
          </div>
        )}
      </div>
    );
  }

  if (mode === "choose") {
    return (
      <div className="mx-auto flex w-full max-w-2xl flex-col gap-8">
        <div className="flex flex-col items-center gap-2">
          <h1 className="menu-display text-3xl text-white">{t("podSetup.title")}</h1>
          <p className="text-sm text-white/50">
            {t("podSetup.subtitle")}
          </p>
        </div>

        <div className="grid gap-4 sm:grid-cols-2">
          {/* Host card */}
          <button
            onClick={() => setMode("host")}
            className="group flex flex-col gap-3 rounded-card border border-jade/30 surface-card p-6 text-left transition-all duration-150 hover:-translate-y-[3px] hover:border-jade/50 hover:shadow-panel"
          >
            <div className="font-display text-lg font-semibold text-jade-text">{t("podSetup.hostCardTitle")}</div>
            <p className="text-sm leading-relaxed text-fg-card-body group-hover:text-fg-muted">
              {t("podSetup.hostCardDesc")}
            </p>
          </button>

          {/* Join card */}
          <button
            onClick={() => setMode("join")}
            className="group flex flex-col gap-3 rounded-card border border-arcane/30 surface-card p-6 text-left transition-all duration-150 hover:-translate-y-[3px] hover:border-arcane/50 hover:shadow-panel"
          >
            <div className="font-display text-lg font-semibold text-arcane-text">{t("podSetup.joinCardTitle")}</div>
            <p className="text-sm leading-relaxed text-fg-card-body group-hover:text-fg-muted">
              {t("podSetup.joinCardDesc")}
            </p>
          </button>
        </div>

        <div className="rounded-card border border-hairline-strong bg-surface-panel px-5 py-4">
          <div className="mb-2 text-[0.68rem] font-semibold uppercase tracking-[0.22em] text-fg-meta">
            {t("podSetup.howItWorksTitle")}
          </div>
          <ul className="space-y-1.5 text-sm leading-relaxed text-white/50">
            <li>{t("podSetup.howItWorks1")}</li>
            <li>{t("podSetup.howItWorks2")}</li>
            <li>{t("podSetup.howItWorks3")}</li>
            <li>{t("podSetup.howItWorks4")}</li>
          </ul>
        </div>

        {nativeEntryMessage && (
          <div className="rounded-lg border border-red-400/20 bg-red-400/5 px-4 py-3 text-sm text-red-300">
            {nativeEntryMessage}
          </div>
        )}
      </div>
    );
  }

  if (mode === "host") {
    return (
      <div className="mx-auto flex w-full max-w-4xl flex-col gap-6">
        <div className="flex items-center gap-4">
          <button
            onClick={() => setMode("choose")}
            className="text-sm text-white/50 hover:text-white/80"
          >
            {t("podSetup.back")}
          </button>
          <h1 className="menu-display text-3xl text-white">{t("podSetup.hostTitle")}</h1>
        </div>

        {/* Display name */}
        <div className="flex flex-col gap-1">
          <label className="text-sm font-medium text-white/60">
            {t("podSetup.displayName")}
          </label>
          <input
            type="text"
            value={hostDisplayName}
            onChange={(e) => setHostDisplayName(e.target.value)}
            placeholder={t("podSetup.namePlaceholder")}
            maxLength={LOBBY_HOST_NAME_MAX_CHARS}
            className="rounded-lg border border-white/10 bg-black/30 px-4 py-2 text-white placeholder-white/30 outline-none focus:border-emerald-400/40"
          />
        </div>

        {/* Draft type */}
        <div className="flex flex-col gap-1">
          <label className="text-sm font-medium text-white/60">
            {t("podSetup.draftType")}
          </label>
          <div className="flex flex-wrap gap-x-4 gap-y-1">
            <label className="flex min-h-11 items-center gap-2 py-2 text-sm text-white/70">
              <input
                type="radio"
                name="draftKind"
                checked={config.kind === "Premier"}
                onChange={() => setConfig({ kind: "Premier" })}
                className="accent-emerald-400"
              />
              {t("podSetup.kindPremier")}
            </label>
            <label className="flex min-h-11 items-center gap-2 py-2 text-sm text-white/70">
              <input
                type="radio"
                name="draftKind"
                checked={config.kind === "Traditional"}
                onChange={() => setConfig({ kind: "Traditional" })}
                className="accent-emerald-400"
              />
              {t("podSetup.kindTraditional")}
            </label>
            <label className="flex min-h-11 items-center gap-2 py-2 text-sm text-white/70">
              <input
                type="radio"
                name="draftKind"
                checked={config.kind === "Sealed"}
                onChange={() => setConfig({ kind: "Sealed" })}
                className="accent-emerald-400"
              />
              {t("podSetup.kindSealed")}
            </label>
            {/* A native setup offers no Commander Draft: the server refuses its launch. */}
            {nativeSetup === null && (
              <label className="flex min-h-11 items-center gap-2 py-2 text-sm text-white/70">
                <input
                  type="radio"
                  name="draftKind"
                  checked={config.kind === "CommanderDraft"}
                  onChange={() => setConfig({ kind: "CommanderDraft" })}
                  className="accent-emerald-400"
                />
                {t("podSetup.kindCommanderDraft")}
              </label>
            )}
            <label className="flex min-h-11 items-center gap-2 py-2 text-sm text-white/70">
              <input
                type="radio"
                name="draftKind"
                checked={config.kind === "Winston"}
                onChange={() => setConfig({ kind: "Winston" })}
                className="accent-emerald-400"
              />
              {t("podSetup.kindWinston")}
            </label>
          </div>
          <p className="text-xs text-white/40">{kindDescription[config.kind]}</p>
        </div>

        {/* Tournament Format (D-04) */}
        {playsRounds && (
          <div className="flex flex-col gap-1">
            <label className="text-sm font-medium text-white/60">
              {t("podSetup.tournamentFormat")}
            </label>
            <div className="flex gap-4">
              <label className="flex items-center gap-2 text-sm text-white/70">
                <input
                  type="radio"
                  name="tournamentFormat"
                  checked={config.tournamentFormat === "Swiss"}
                  onChange={() => setConfig({ tournamentFormat: "Swiss" })}
                  className="accent-emerald-400"
                />
                {t("podSetup.tournamentSwiss")}
              </label>
              <label className="flex items-center gap-2 text-sm text-white/70">
                <input
                  type="radio"
                  name="tournamentFormat"
                  checked={config.tournamentFormat === "SingleElimination"}
                  onChange={() =>
                    setConfig({ tournamentFormat: "SingleElimination" })
                  }
                  className="accent-emerald-400"
                />
                {t("podSetup.tournamentElimination")}
              </label>
            </div>
            <p className="text-xs text-white/40">{tournamentDescription}</p>
          </div>
        )}

        {/* Pod Policy (D-07) */}
        <div className="flex flex-col gap-1">
          <label className="text-sm font-medium text-white/60">
            {t("podSetup.podPolicy")}
          </label>
          <div className="flex gap-4">
            <label className="flex items-center gap-2 text-sm text-white/70">
              <input
                type="radio"
                name="podPolicy"
                checked={config.podPolicy === "Competitive"}
                onChange={() => setConfig({ podPolicy: "Competitive" })}
                className="accent-emerald-400"
              />
              {t("podSetup.policyCompetitive")}
            </label>
            <label className="flex items-center gap-2 text-sm text-white/70">
              <input
                type="radio"
                name="podPolicy"
                checked={config.podPolicy === "Casual"}
                onChange={() => setConfig({ podPolicy: "Casual" })}
                className="accent-emerald-400"
              />
              {t("podSetup.policyCasual")}
            </label>
          </div>
          <p className="text-xs text-white/40">{policyDescription}</p>
        </div>

        <div className="flex flex-col gap-1">
          <span className="text-sm font-medium text-white/60">{t("podSetup.podSize")}</span>
          <MenuSelect
            ariaLabel={t("podSetup.podSize")}
            label={podSizeLabel}
            selectedValue={String(config.podSize)}
            items={podSizeItems}
            disabled={allowedPodSizes === null}
            onSelect={(value) => setConfig({ podSize: Number(value) })}
            menuLayout="dropdown"
            fitContainer
            wrapperClassName="w-full max-w-[8rem]"
            className="min-h-[44px] !rounded-lg border border-white/10 !bg-black/30 px-3 !py-2 text-base text-white shadow-none !hover:bg-black/30 !focus-visible:ring-emerald-400/50"
          />
          <p className="text-xs text-white/40">{podSizeDescription}</p>
        </div>

        <div className="flex flex-col gap-2">
          {/* Above the seat ceiling the host's choice stays shown and
              applies again within it. */}
          <label
            className={`flex min-h-11 items-center gap-2 py-2 text-sm ${
              listingEligible ? "text-white/70" : "cursor-not-allowed text-white/40"
            }`}
          >
            <input
              type="checkbox"
              checked={listing.isPublic}
              disabled={!listingEligible}
              onChange={(e) => setListing({ isPublic: e.target.checked })}
              className="accent-emerald-400"
            />
            {t("podSetup.listInLobby")}
          </label>
          {!listingEligible && (
            <p className="text-xs text-white/40">
              {t("podSetup.listingSeatLimit", { max: LOBBY_LISTING_MAX_SEATS })}
            </p>
          )}
          {listed && nativeSetup === null && (
            <>
              <label className="flex min-h-11 items-center gap-2 py-2 text-sm text-white/70">
                <input
                  type="checkbox"
                  checked={showPassword}
                  onChange={(e) => {
                    const next = e.target.checked;
                    setShowPassword(next);
                    if (!next) setListing({ password: "" });
                  }}
                  className="accent-emerald-400"
                />
                {t("podSetup.setPassword")}
              </label>
              {showPassword && (
                <input
                  type="password"
                  value={listing.password}
                  onChange={(e) => setListing({ password: e.target.value })}
                  placeholder={t("podSetup.passwordPlaceholder")}
                  aria-label={t("podSetup.passwordPlaceholder")}
                  maxLength={POD_PASSWORD_MAX_LENGTH}
                  className="rounded-lg border border-white/10 bg-black/30 px-4 py-2 text-white placeholder-white/30 outline-none focus:border-emerald-400/40"
                />
              )}
              <div className="flex flex-col gap-1 pt-1">
                <label htmlFor="pod-setup-room-name" className="text-sm font-medium text-white/60">
                  {t("podSetup.roomName")} <span className="text-white/40">{t("podSetup.optional")}</span>
                </label>
                <input
                  id="pod-setup-room-name"
                  type="text"
                  value={listing.roomName}
                  onChange={(e) => setListing({ roomName: e.target.value })}
                  maxLength={LOBBY_LABEL_MAX_CHARS}
                  // It is the default `podListingRequest` sends for a blank room name.
                  placeholder={
                    hostName
                      ? t("hostSetup.roomNameDefaultPlaceholder", { ns: "multiplayer", name: hostName })
                      : t("podSetup.roomNamePlaceholder")
                  }
                  className="rounded-lg border border-white/10 bg-black/30 px-4 py-2 text-white placeholder-white/30 outline-none focus:border-emerald-400/40"
                />
                <p className="text-xs text-white/40">{t("podSetup.roomNameHelp")}</p>
              </div>
            </>
          )}
        </div>

        {/* Pool source: Set vs Cube tab switch. A native setup offers sets only. */}
        {nativeSetup === null && (
          <div className="flex gap-2 border-b border-white/10">
            <button
              type="button"
              onClick={() => setPoolMode("set")}
              className={
                poolMode === "set"
                  ? "border-b-2 border-emerald-400 px-4 py-2 text-sm font-medium text-white"
                  : "border-b-2 border-transparent px-4 py-2 text-sm text-white/50 hover:text-white/75"
              }
            >
              {t("podSetup.tabs.set")}
            </button>
            <button
              type="button"
              onClick={() => setPoolMode("cube")}
              disabled={packDistribution === "AllAtOnce"}
              className={
                poolMode === "cube"
                  ? "border-b-2 border-emerald-400 px-4 py-2 text-sm font-medium text-white"
                  : "border-b-2 border-transparent px-4 py-2 text-sm text-white/50 hover:text-white/75"
              }
            >
              {t("podSetup.tabs.cube")}
            </button>
          </div>
        )}

        {nativeSetup !== null || poolMode === "set" || packDistribution === "AllAtOnce" ? (
          <>
            {/* A Chaos pod draws each (seat, round) booster from its own
                privately-assigned set. A shared stack shuffles every booster
                together before the first decision, so no seat holds the packs
                generated for it and the assignment only hides which sets the
                pool is made of — `DraftProcedure::validate_source` refuses the
                pair outright.

                RENDER THE PUBLISHED CAPABILITY. `allowed_set_layouts` is the
                engine's own list, read by `validate_source` and by the server's
                admission guard, so what is offered here and what is accepted
                cannot disagree. This used to ask
                `isSharedStackDistribution(packDistribution)` and conclude "then
                no Chaos" — a second authority over a rule the engine owns,
                correct only while the rule happens to track the distribution.
                `null` means NOT PUBLISHED YET, and renders nothing: an absent
                contract is not permission, and offering a control the engine
                may refuse is the guessing this list exists to remove. The radio
                returns when the engine says Chaos is admitted. */}
            {(allowedSetLayouts?.includes("Chaos") ?? false) && (
              <div className="flex flex-col gap-1">
                <span className="text-sm font-medium text-white/60">{t("podSetup.setDraftMode")}</span>
                <div className="flex gap-4">
                  <label className="flex min-h-11 items-center gap-2 py-2 text-sm text-white/70">
                    <input
                      type="radio"
                      name="setDraftMode"
                      checked={setDraftMode === "uniform"}
                      onChange={() => setSetDraftMode("uniform")}
                      className="accent-emerald-400"
                    />
                    {t("podSetup.uniformPacks")}
                  </label>
                  <label className="flex min-h-11 items-center gap-2 py-2 text-sm text-white/70">
                    <input
                      type="radio"
                      name="setDraftMode"
                      checked={setDraftMode === "chaos"}
                      onChange={() => setSetDraftMode("chaos")}
                      className="accent-emerald-400"
                    />
                    {t("podSetup.chaosPacks")}
                  </label>
                </div>
                <p className="text-xs text-white/40">
                  {setDraftMode === "chaos"
                    ? t("podSetup.chaosSelectorHint")
                    : t("podSetup.setSelectorHint")}
                </p>
              </div>
            )}
            <div className="rounded-[16px] border border-white/8 bg-white/3 px-4 py-3 text-sm text-white/45">
              {setDraftMode === "chaos"
                ? t("podSetup.chaosSelectorDetail")
                : t("podSetup.setSelectorHint")}
            </div>
            {/* A Uniform pod carries a pack-ordered SEQUENCE to the host, so the host
                arranges one set per booster exactly as a local draft does. Chaos
                reuses this selector as a distinct candidate-set chooser; draft-wasm
                privately resolves the seat-by-round assignments from the host seed.
                `packsPerPlayer` is the ENGINE's per-kind booster count, so a
                Uniform Sealed pod asks for six and a Uniform draft pod for three
                without this page knowing either number; until it loads the list is
                locked at zero rather than guessing one. Deliberately NOT
                `fixedPackCount`: naming one set still fills every booster (a
                short sequence repeats its last entry), so the old one-click
                single-set pod survives alongside the arranged one. */}
            {packsPerPlayer === null ? (
              <div className="text-sm text-white/50">{t("podSetup.loadingPool")}</div>
            ) : (
              <SetSelector
                defaultPackCount={packsPerPlayer}
                startLabel={t("podSetup.createPod")}
                candidatePool={setDraftMode === "chaos"}
                onStartDraft={(packs) => {
                  if (packs.length === 0) return;
                  setConfig({
                    packs,
                    setCode: distinctJoined(packs.map((pack) => pack.code), "+"),
                    setName: distinctJoined(packs.map((pack) => pack.name), " · "),
                  });
                  void createPod(nativeEntry());
                }}
              />
            )}
          </>
        ) : (
          <CubeSetupPanel
            onStart={({ cubeName, cubeListText, settings }) => {
              setCubeForm({ cubeName, cubeListText, settings });
              void createPod();
            }}
            minimumDeckSize={cubeMinDeckSize ?? undefined}
            disabled={loadingPool || cubeMinDeckSize === null}
          />
        )}

        {/* Error */}
        {configErrorMessage && (
          <div className="rounded-lg border border-red-400/20 bg-red-400/5 px-4 py-3 text-sm text-red-300">
            {configErrorMessage}
          </div>
        )}
        {nativeCreateMessage && (
          <div className="rounded-lg border border-red-400/20 bg-red-400/5 px-4 py-3 text-sm text-red-300">
            {nativeCreateMessage}
          </div>
        )}

        {/* Loading */}
        {loadingPool && (
          <div className="text-sm text-white/50">{t("podSetup.loadingPool")}</div>
        )}
      </div>
    );
  }

  // mode === "join"
  return (
    <div className="mx-auto flex w-full max-w-lg flex-col gap-6">
      <div className="flex items-center gap-4">
        <button
          onClick={() => setMode("choose")}
          className="text-sm text-white/50 hover:text-white/80"
        >
          {t("podSetup.back")}
        </button>
        <h1 className="menu-display text-3xl text-white">{t("podSetup.joinTitle")}</h1>
      </div>

      {/* Display name */}
      <div className="flex flex-col gap-1">
        <label className="text-sm font-medium text-white/60">
          {t("podSetup.displayName")}
        </label>
        <input
          type="text"
          value={guestDisplayName}
          onChange={(e) => setGuestDisplayName(e.target.value)}
          placeholder={t("podSetup.namePlaceholder")}
          className="rounded-lg border border-white/10 bg-black/30 px-4 py-2 text-white placeholder-white/30 outline-none focus:border-emerald-400/40"
        />
      </div>

      {/* Room code */}
      <div className="flex flex-col gap-1">
        <label className="text-sm font-medium text-white/60">{t("podSetup.roomCode")}</label>
        <input
          type="text"
          value={joinCode}
          onChange={(e) => setJoinCode(e.target.value.toUpperCase())}
          placeholder={t("podSetup.roomCodePlaceholder")}
          className="rounded-lg border border-white/10 bg-black/30 px-4 py-2 font-mono text-lg tracking-wider text-white placeholder-white/30 outline-none focus:border-blue-400/40"
        />
      </div>

      {/* Error */}
      {configErrorMessage && (
        <div className="rounded-lg border border-red-400/20 bg-red-400/5 px-4 py-3 text-sm text-red-300">
          {configErrorMessage}
        </div>
      )}
      {nativeJoinMessage && (
        <div className="rounded-lg border border-red-400/20 bg-red-400/5 px-4 py-3 text-sm text-red-300">
          {nativeJoinMessage}
        </div>
      )}

      <button
        onClick={() => void joinPod(nativeEntry())}
        disabled={!joinCode.trim() || !guestDisplayName.trim()}
        className={menuButtonClass({
          tone: "blue",
          size: "md",
          disabled: !joinCode.trim() || !guestDisplayName.trim(),
        })}
      >
        {t("podSetup.joinPod")}
      </button>
    </div>
  );
}

// ── Phase Sub-Components ─────────────────────────────────────────────

function FormatStandings() {
  const tournamentFormat = useMultiplayerDraftStore(
    (s) => s.view?.tournament_format,
  );
  return tournamentFormat === "SingleElimination" ? (
    <EliminationBracket />
  ) : (
    <StandingsTable />
  );
}

function PairingPhaseView() {
  const { t } = useTranslation("draft");
  return (
    <div className="mx-auto flex w-full max-w-2xl flex-col gap-6 py-8">
      <PodErrorBanner />
      <h2 className="text-center text-xl font-medium text-white">
        {t("podPhaseView.tournamentPairings")}
      </h2>
      <FormatStandings />
    </div>
  );
}

function MatchInProgressView() {
  const { t } = useTranslation("draft");
  const draftCardPreviewMode = usePreferencesStore((s) => s.draftCardPreviewMode);
  const navigate = useNavigate();
  const matchPairing = useMultiplayerDraftStore((s) => s.matchPairing);
  // A native seat's match is the one the server announced and started for it.
  const nativeMatchSeat = useMultiplayerDraftStore((s) => s.nativeMatchSeat);
  const startMatch = useMultiplayerDraftStore((s) => s.startMatch);
  const [showPool, setShowPool] = useState(false);
  const [hoveredCard, setHoveredCard] = useState<CardHoverInfo | null>(null);
  const opponentName = matchPairing
    ? matchPairing.type === "Bot"
      ? matchPairing.botName
      : matchPairing.opponentName
    : nativeMatchSeat?.opponentName ?? null;
  const isBotMatch = matchPairing?.type === "Bot";
  const isHost = matchPairing?.type === "HumanHost";

  return (
    <div className="mx-auto flex w-full max-w-2xl flex-col gap-6 py-8">
      <PodErrorBanner />
      <h2 className="text-center text-xl font-medium text-white">
        {t("podPhaseView.matchesInProgress")}
      </h2>
      {matchPairing || nativeMatchSeat ? (
        <div className="rounded-xl border border-emerald-400/20 bg-emerald-400/5 p-4 text-center">
          <div className="text-sm text-white/50">{t("podPhaseView.yourMatch")}</div>
          <div className="text-lg text-white">
            {t("podPhaseView.versusOpponent", { name: opponentName })}
          </div>
          {matchPairing && !isBotMatch && (
            <div className="mb-3 mt-1 text-sm text-white/40">
              {isHost
                ? t("podPhaseView.youAreHosting")
                : t("podPhaseView.connectingOpponent")}
            </div>
          )}
          <button
            onClick={() => {
              void startMatch().then((gameId) => {
                if (gameId) navigate(`/game/${gameId}?mode=draft-match`);
              });
            }}
            className={menuButtonClass({
              tone: "emerald",
              size: "sm",
              className: isBotMatch ? "mt-3" : undefined,
            })}
          >
            {t("formatPicker.startMatch")}
          </button>
        </div>
      ) : (
        <div className="text-center text-white/50">
          {t("podPhaseView.waitingResults")}
        </div>
      )}
      <FormatStandings />
      {/* D-14: ability to review own pool/deck during match phase */}
      <div className="border-t border-white/10 pt-4">
        <button
          onClick={() => setShowPool((v) => !v)}
          className="text-sm text-emerald-400 transition-colors hover:text-emerald-300"
        >
          {showPool ? t("podPhaseView.hidePool") : t("podPhaseView.reviewPool")}
        </button>
        {showPool && <PoolPanel onCardHover={setHoveredCard} />}
      </div>
      <HoverCardPreview
        card={hoveredCard}
        mode={draftCardPreviewMode}
        hoverDelayMs={0}
        mobileLayout="compact"
        onDismiss={() => setHoveredCard(null)}
      />
    </div>
  );
}

function RoundCompleteView({ responsiveLayout }: { responsiveLayout: ResponsiveDraftLayout }) {
  const { t } = useTranslation("draft");
  const view = useMultiplayerDraftStore((s) => s.view);
  const podPolicy = view?.pod_policy;
  // A server-hosted pod opens its next round only on the host's Advance, on
  // every pod policy.
  const nativeSession = useMultiplayerDraftStore((s) => s.transport === "native");
  // Engine-published (MTR 7.3): true only where this pod may revise a deck
  // between rounds. Absent from older hosts, so nothing new renders there.
  const deckSubmissionOpen = view?.deck_submission_open === true;
  const [editing, setEditing] = useState(false);
  const [draftLogOpen, setDraftLogOpen] = useState(false);
  const draftLogOpenerRef = useRef<HTMLButtonElement | null>(null);
  const hasDraftLog = (view?.draft_log?.seats.length ?? 0) > 0;

  // On desktop a native host's controls sit in a strip at the top of this
  // screen, the standings and the between-rounds editor alike, so none covers
  // the editor's Deck footer or its Submit.
  const hostStrip = responsiveLayout === "desktop" && <NativeHostStrip />;

  if (deckSubmissionOpen && editing) {
    return (
      <div className="flex w-full flex-col gap-3">
        {hostStrip}
        <div className="flex flex-wrap items-center justify-between gap-3 px-2">
          <p className="text-sm text-white/60">{t("podPhaseView.editDeckHint")}</p>
          <button
            onClick={() => setEditing(false)}
            className={menuButtonClass({ tone: "neutral", size: "sm" })}
          >
            {t("podPhaseView.backToStandings")}
          </button>
        </div>
        <PodDeckBuilder
          responsiveLayout={responsiveLayout}
          mode={{ kind: "betweenRounds", onSubmitted: () => setEditing(false) }}
        />
      </div>
    );
  }

  return (
    <div className="mx-auto flex w-full max-w-2xl flex-col gap-6 py-8">
      {hostStrip}
      <PodErrorBanner />
      <h2 className="text-center text-xl font-medium text-white">
        {t("podPhaseView.roundComplete")}
      </h2>
      <FormatStandings />
      <p className="text-center text-sm text-white/50">
        {nativeSession || podPolicy === "Casual"
          ? t("podPhaseView.waitingNextRound")
          : t("podPhaseView.nextRoundShortly")}
      </p>
      <div className="flex flex-wrap items-center justify-center gap-3">
        {deckSubmissionOpen && (
          <button
            onClick={() => setEditing(true)}
            className={menuButtonClass({ tone: "emerald", size: "md" })}
          >
            {t("podPhaseView.editDeck")}
          </button>
        )}
        {hasDraftLog && (
          <button
            type="button"
            onClick={(event) => {
              draftLogOpenerRef.current = event.currentTarget;
              setDraftLogOpen(true);
            }}
            className={menuButtonClass({ tone: "neutral", size: "md" })}
          >
            {t("draftLog.openButton")}
          </button>
        )}
      </div>
      {draftLogOpen && view && hasDraftLog && (
        <DraftLogModal
          view={view}
          onClose={() => setDraftLogOpen(false)}
          returnFocusRef={draftLogOpenerRef}
        />
      )}
    </div>
  );
}

// ── Between Games View (Bo3) ─────────────────────────────────────────

function BetweenGamesView({
  responsiveLayout,
  fillEmbeddedHeight,
  onDismiss,
}: {
  responsiveLayout: ResponsiveDraftLayout;
  fillEmbeddedHeight: boolean;
  onDismiss: () => void;
}) {
  const { t } = useTranslation("draft");
  const sideboardPrompt = useMultiplayerDraftStore((s) => s.sideboardPrompt);
  const playDrawPrompt = useMultiplayerDraftStore((s) => s.playDrawPrompt);
  const sideboardSubmitted = useMultiplayerDraftStore((s) => s.sideboardSubmitted);
  const seatIndex = useMultiplayerDraftStore((s) => s.seatIndex);
  const submitSideboard = useMultiplayerDraftStore((s) => s.submitSideboard);
  const setIntergameWorkspaceState = useMultiplayerDraftStore((s) => s.setIntergameWorkspaceState);
  const choosePlayDraw = useMultiplayerDraftStore((s) => s.choosePlayDraw);
  const timerRemainingMs = useMultiplayerDraftStore((s) => s.timerRemainingMs);
  const submittedDeck = useMultiplayerDraftStore((s) => s.submittedDeck);
  const view = useMultiplayerDraftStore((s) => s.view);
  const intergameWorkspace = useMultiplayerDraftStore((s) => s.intergameWorkspaceState);
  const tabletLayout = responsiveLayout === "tablet-portrait" || responsiveLayout === "tablet-landscape";
  const [workspacePreferences, setWorkspacePreferences] = useDraftWorkspacePreferences();
  const handlePreferencesChange = useCallback((next: DraftWorkspacePreferences) => {
    setWorkspacePreferences(next);
    saveDraftWorkspacePreferences(next);
  }, [setWorkspacePreferences]);

  // Play/draw choice prompt (shown to the loser of the previous game)
  if (playDrawPrompt) {
    const timerSec = timerRemainingMs != null ? Math.ceil(timerRemainingMs / 1000) : null;
    return (
      <div className="mx-auto flex w-full max-w-md flex-col items-center gap-6 py-8">
        <PodErrorBanner />
        <h2 className="text-xl font-medium text-white">{t("betweenGames.game", { number: playDrawPrompt.gameNumber })}</h2>
        <ScoreBadge score={playDrawPrompt.score} player={seatIndex === 0 ? 0 : 1} size="md" />
        <p className="text-sm text-white/60">{t("betweenGames.lostPreviousGame")}</p>
        {timerSec != null && (
          <span className="text-xs tabular-nums text-amber-300">{t("betweenGames.seconds", { count: timerSec })}</span>
        )}
        <div className="flex gap-4">
          <button
            onClick={() => choosePlayDraw(playDrawPrompt.matchId, true)}
            className={menuButtonClass({ tone: "emerald", size: "md" })}
          >
            {t("betweenGames.playFirst")}
          </button>
          <button
            onClick={() => choosePlayDraw(playDrawPrompt.matchId, false)}
            className={menuButtonClass({ tone: "blue", size: "md" })}
          >
            {t("betweenGames.drawFirst")}
          </button>
        </div>
        <button onClick={onDismiss} className={menuButtonClass({ tone: "neutral", size: "xs" })}>
          {t("betweenGames.hideOverlay")}
        </button>
      </div>
    );
  }

  // Sideboard submitted — waiting for opponent
  if (sideboardSubmitted) {
    return (
      <div className="mx-auto flex w-full max-w-md flex-col items-center gap-6 py-8">
        <PodErrorBanner />
        <h2 className="text-xl font-medium text-white">{t("betweenGames.sideboarding")}</h2>
        {sideboardPrompt && (
          <ScoreBadge score={sideboardPrompt.score} player={seatIndex === 0 ? 0 : 1} size="md" />
        )}
        <p className="text-sm text-white/60">
          {t("betweenGames.waitingSideboard")}
        </p>
        {submittedDeck.length > 0 && (
          <p className="text-sm text-white/50">
            {submittedDeck.join(", ")}
          </p>
        )}
        <div className="h-6 w-6 animate-spin rounded-full border-2 border-white/20 border-t-emerald-400" />
        <button onClick={onDismiss} className={menuButtonClass({ tone: "neutral", size: "xs" })}>
          {t("betweenGames.hideOverlay")}
        </button>
      </div>
    );
  }

  // Sideboard editing (reuse deck from submitted or current mainDeck)
  if (sideboardPrompt && view && intergameWorkspace) {
    const promptKey = intergamePromptKey({ sideboardPrompt, playDrawPrompt });
    // A re-sort resolves against this prompt's workspace only: once the prompt
    // ends or the sideboard is submitted, its result is discarded.
    const readIntergameWorkspace = (): WorkspaceOrderingSnapshot | undefined => {
      const state = useMultiplayerDraftStore.getState();
      if (draftPodScreen(state) !== "betweenGames" || intergamePromptKey(state) !== promptKey
        || state.sideboardSubmitted || !state.view || !state.intergameWorkspaceState) return undefined;
      return {
        pool: state.view.pool,
        groups: state.view.pool_groups,
        workspace: state.intergameWorkspaceState,
        locked: false,
      };
    };
    const timerSec = timerRemainingMs != null ? Math.ceil(timerRemainingMs / 1000) : null;

    return (
      <div className={tabletLayout
        ? `mx-auto flex ${fillEmbeddedHeight ? "h-full flex-1" : "h-[calc(100dvh_-_4rem)]"} min-h-0 w-full max-w-none flex-col gap-4 overflow-hidden`
        : "mx-auto flex w-full max-w-4xl flex-col gap-4 py-8"}
      >
        <div className="flex items-center justify-between">
          <div className="flex items-center gap-3">
            <h2 className="text-xl font-medium text-white">
              {t("betweenGames.sideboardGame", { number: sideboardPrompt.gameNumber })}
            </h2>
            <ScoreBadge score={sideboardPrompt.score} player={seatIndex === 0 ? 0 : 1} size="md" />
          </div>
          {timerSec != null && (
            <span className="text-sm tabular-nums text-amber-300">{t("betweenGames.secondsRemaining", { count: timerSec })}</span>
          )}
        </div>
        <p className="text-sm text-white/50">
          {t("betweenGames.sideboardHint")}
        </p>
        <div className={tabletLayout ? "min-h-0 flex-1 overflow-hidden" : undefined}>
          <LimitedDeckBuilder
            key={promptKey}
            local={{
              view,
              workspace: intergameWorkspace,
              preferences: workspacePreferences,
              interactionLocked: false,
              capabilities: { kind: "fixed-pool" },
              readLatestWorkspace: readIntergameWorkspace,
              onWorkspaceChange: setIntergameWorkspaceState,
              onPreferencesChange: handlePreferencesChange,
              onSubmitDeck: (_commanders) => {
                const partition = projectWorkspacePartition(intergameWorkspace, view.pool);
                submitSideboard(
                  sideboardPrompt.matchId,
                  partition.mainDeck,
                  countProjectedNames(partition.sideboard),
                );
              },
            }}
            showSuggestions
            responsiveLayout={responsiveLayout}
            responsiveHeightMode={tabletLayout ? "container" : "viewport"}
          />
        </div>
      </div>
    );
  }

  // Fallback — unreachable BY CONSTRUCTION, and retained only for the function's
  // totality: `draftPodScreen` answers `"betweenGames"` only when
  // `sideboardPrompt !== null`, and the `sideboardSubmitted` branch above fires
  // before this one. It keeps the banner and the dismiss control so it cannot
  // become a dead end if the rule ever widens.
  return (
    <div className="mx-auto flex w-full max-w-md flex-col items-center gap-6 py-8">
      <PodErrorBanner />
      <p className="text-sm text-white/60">{t("betweenGames.preparingNext")}</p>
        <button onClick={onDismiss} className={menuButtonClass({ tone: "neutral", size: "xs" })}>
          {t("betweenGames.hideOverlay")}
        </button>
    </div>
  );
}

function DraftingPhaseContent({
  responsiveLayout,
  phoneLayout,
  mobileWorkspaceOpen,
  setMobileWorkspaceOpen,
}: {
  responsiveLayout: ResponsiveDraftLayout;
  phoneLayout: boolean;
  mobileWorkspaceOpen: boolean;
  setMobileWorkspaceOpen: (open: boolean) => void;
}) {
  const { t } = useTranslation("draft");
  const draftCardPreviewMode = usePreferencesStore((s) => s.draftCardPreviewMode);
  const draftDoubleClickConfirmPick = usePreferencesStore((s) => s.draftDoubleClickConfirmPick);
  const [hoveredCard, setHoveredCard] = useState<CardHoverInfo | null>(null);
  const [hoveredPackCardId, setHoveredPackCardId] = useState<string | null>(null);
  const [additionalSelectedIds, setAdditionalSelectedIds] = useState<readonly string[]>([]);
  const [activeEffectCardId, setActiveEffectCardId] = useState<string | null>(null);
  const [introDismissed, setIntroDismissed] = useState(false);
  const [workspacePreferences, setWorkspacePreferences] = useDraftWorkspacePreferences();
  const view = useMultiplayerDraftStore((s) => s.view);
  const selectedCard = useMultiplayerDraftStore((s) => s.selectedCard);
  const workspaceState = useMultiplayerDraftStore((s) => s.workspaceState);
  const pendingPickIntent = useMultiplayerDraftStore((s) => s.pendingPickIntent);
  const interactionGeneration = useMultiplayerDraftStore((s) => s.interactionGeneration);
  const pickInteractionLocked = useMultiplayerDraftStore((s) => s.pickInteractionLocked);
  const selectCard = useMultiplayerDraftStore((s) => s.selectCard);
  const paused = useMultiplayerDraftStore((s) => s.paused);
  const pauseReason = useMultiplayerDraftStore((s) => s.pauseReason);
  // THIS viewer's seat, for the shared-stack table's "is it my turn" test. The
  // engine publishes `active_seat` but no viewer identity, and `active_pile` is
  // public, so the comparison needs the seat the transport assigned us.
  const seatIndex = useMultiplayerDraftStore((s) => s.seatIndex);
  const presentation = view ? draftViewPresentation(view) : null;
  const hasSharedStack = view?.shared_stack != null;
  useEffect(() => {
    setHoveredPackCardId(null);
    setAdditionalSelectedIds([]);
    setActiveEffectCardId(null);
  }, [view?.current_pack_number, view?.pick_number, hasSharedStack]);
  const candidateCards = useMemo(() => {
    const shared = view?.shared_stack ?? null;
    if (shared !== null) {
      if (shared.active_seat !== seatIndex) return [];
      const activePile = shared.piles.find((pile) => pile.index === shared.active_pile);
      return activePile?.revealed ?? [];
    }
    return resolveCandidatePackCards(view?.current_pack, hoveredPackCardId, selectedCard, additionalSelectedIds);
  }, [additionalSelectedIds, hoveredPackCardId, seatIndex, selectedCard, view?.current_pack, view?.shared_stack]);
  const activatedEffectIds = useMemo(
    () => (!hasSharedStack && activeEffectCardId !== null ? [activeEffectCardId] : []),
    [activeEffectCardId, hasSharedStack],
  );
  const phoneToolbarPinned = phoneLayout && !mobileWorkspaceOpen;
  const handlePreferencesChange = useCallback((next: DraftWorkspacePreferences) => {
    if (useMultiplayerDraftStore.getState().pickInteractionLocked) {
      // Builder layout choices made in Settings move no card and are saved
      // already: a pick in flight defers every other change, never these.
      setWorkspacePreferences((current) => withBuilderLayoutChoices(current, next));
      return;
    }
    setWorkspacePreferences(next);
    saveDraftWorkspacePreferences(next);
    // SYNCHRONOUSLY, not from an effect. Cards reach the pool on paths that
    // resolve no placement of their own -- a shared-stack take collects a whole
    // pile, a timed-out seat's decision is applied by the host and broadcast --
    // so the store has to know which columns this board currently means. An
    // effect runs after commit, and a `viewUpdated` landing in that window made
    // `installEventView` place and publish the arrivals against the PREVIOUS
    // columns. This is the only path that changes `deck`: the scale setters
    // below spread `current` and touch one numeric field.
    setArrivingCardBoardPreferences(next.sideboard);
  }, [setWorkspacePreferences]);
  // Mount only. The change path publishes for itself, above.
  useEffect(() => {
    setArrivingCardBoardPreferences(loadDraftWorkspacePreferences().sideboard);
  }, []);
  const setPackScale = useCallback((next: number) => {
    setWorkspacePreferences((current) => {
      const updated = { ...current, packScale: repairDraftWorkspacePackScale(next) };
      saveDraftWorkspacePreferences(updated);
      return updated;
    });
  }, [setWorkspacePreferences]);
  // The pile surface's own scale, stored beside the pack surface's and never
  // shared with it: see `DRAFT_WORKSPACE_PILE_SCALE_DEFAULT`.
  const setPileScale = useCallback((next: number) => {
    setWorkspacePreferences((current) => {
      const updated = { ...current, pileScale: repairDraftWorkspacePileScale(next) };
      saveDraftWorkspacePreferences(updated);
      return updated;
    });
  }, [setWorkspacePreferences]);
  const handleDrop = useCallback((request: DraftDropRequest) => {
    const state = useMultiplayerDraftStore.getState();
    const outcome = request.source.kind === "pick"
      ? state.submitPick(request.source.instanceIds[0], request.destination, request.placementHint)
      : state.submitPickWithDraftEffect(
        request.source.authorityId,
        request.source.instanceIds,
        request.destination,
        request.placementHint,
      );
    return {
      requestToken: request.requestToken,
      interactionGeneration: request.interactionGeneration,
      outcome,
    };
  }, []);
  const resolveCollapsedSideboardColumn = useCallback((sourceInstanceId: string) => {
    const placement = useMultiplayerDraftStore.getState().workspaceState?.placements[sourceInstanceId];
    return Math.min(
      workspacePreferences.sideboard.columnCount - 1,
      Math.max(0, placement?.column ?? 0),
    );
  }, [workspacePreferences.sideboard.columnCount]);
  const interactionLocked = paused || pickInteractionLocked || presentation?.isReadOnly === true;
  // Read once, so the surface selection and the two gates above it cannot drift.
  const sharedStack = view?.shared_stack ?? null;
  const dragController = useDraftWorkspaceDrag({
    enabled: introDismissed && !interactionLocked,
    retainLastValidWorkspaceTarget: true,
    readPickInteraction,
    subscribePickInteraction,
    onDrop: handleDrop,
    resolveCollapsedSideboardColumn,
  });
  const handleConfirmPick = useCallback((
    destination: DraftPickDestination,
    placementHint?: DraftPickPlacementHint,
  ) => {
    const state = useMultiplayerDraftStore.getState();
    if (placementHint !== undefined) {
      return state.confirmPick(destination, placementHint);
    }
    const card = state.view?.current_pack?.find((entry) => entry.instance_id === state.selectedCard);
    const resolvedPlacement = card !== undefined && state.view !== null && state.workspaceState !== null
      ? resolveWorkspacePickPlacement(
        card,
        destination,
        state.view.pool,
        state.view.pool_groups,
        state.workspaceState,
        workspacePreferences[destination],
      )
      : { column: 0 };
    return state.confirmPick(destination, resolvedPlacement);
  }, [workspacePreferences]);
  const handleSharedStackDecision = useCallback((pile: number, decision: SharedStackPileDecision) => {
    void useMultiplayerDraftStore.getState().submitSharedStackDecision(pile, decision);
  }, []);
  const handleAutoPick = useCallback(() => {
    const state = useMultiplayerDraftStore.getState();
    const { view: currentView, workspaceState } = state;
    const placementHints = currentView !== null && currentView.current_pack !== null && workspaceState !== null
      ? Object.fromEntries(currentView.current_pack.map((card) => [
        card.instance_id,
        resolveWorkspacePickPlacement(
          card,
          DEFAULT_PHYSICAL_DRAFT_ZONE,
          currentView.pool,
          currentView.pool_groups,
          workspaceState,
          workspacePreferences.sideboard,
        ),
      ]))
      : undefined;
    return state.autoPickCard(placementHints);
  }, [workspacePreferences.sideboard]);
  const packController = useMemo<PackDisplayController>(() => ({
    kind: "local-workspace",
    view,
    selectedCard,
    pendingIntent: pendingPickIntent,
    interactionGeneration,
    interactionLocked,
    doubleClickPick: draftDoubleClickConfirmPick,
    dragController,
    selectCard,
    pickCard: (instanceId, destination, placementHint) => useMultiplayerDraftStore.getState().submitPick(instanceId, destination, placementHint),
    pickCardStep: (instanceIds, destination, placementHint) => useMultiplayerDraftStore.getState().submitPickStep(instanceIds, destination, placementHint),
    confirmPick: handleConfirmPick,
    pickCardWithDraftEffect: (effectInstanceId, instanceIds, destination, placementHint) => useMultiplayerDraftStore.getState().submitPickWithDraftEffect(effectInstanceId, instanceIds, destination, placementHint),
    autoPickCard: handleAutoPick,
  }), [
    dragController, handleAutoPick, handleConfirmPick, interactionGeneration, interactionLocked, pendingPickIntent,
    selectCard, selectedCard, view, draftDoubleClickConfirmPick,
  ]);

  if (!introDismissed) {
    // The engine procedure authorizes the Commander variant, and its seat list
    // supplies the player count. Both come from the view, never from
    // `draftPodStore.config` — a guest's local config is never populated from
    // the host's pod, so it still holds this client's own defaults. Reading a
    // kind label or the count from that config would render the wrong intro.
    //
    // `phase` can reach "drafting" from a `statusChanged` event that carries no view,
    // so `view` is genuinely nullable here. In that window the seat count is unknown
    // and nothing is rendered: an intro sentence stating a confident wrong number is
    // worse than a frame with no intro, and the following `viewUpdated` supplies it.
    if (!view) return null;

    // The DISTRIBUTION is asked first, ahead of the launch capability. A
    // shared-stack pod's capability is `None`, exactly like an ordinary pod's,
    // so a capability-first test falls through to the pod copy and explains a
    // Winston draft as opening packs and passing them — a procedure it does not
    // have. Both reads are engine-published procedure facts; only their order
    // makes one of them wrong.
    const sharedStack = isSharedStackDistribution(view.distribution)
      ? view.distribution.SharedStackPiles
      : null;

    return (
      <DraftIntro
        mode={sharedStack !== null
          ? "winston"
          : view.launch_capability === "CommanderMultiplayer"
            ? "commander"
            : "pod"}
        podSize={view.seats.length}
        packCount={view.pack_count}
        cardsPerPack={view.cards_per_pack}
        packSizes={view.pack_sizes}
        pileCount={sharedStack?.pile_count}
        minDeckSize={view.min_deck_size}
        onContinue={() => setIntroDismissed(true)}
      />
    );
  }

  // A total `Record` over `DraftPauseReason`, not an interpolated key. Same
  // device as `PICK_STATUS_KEY` and `REFUSAL_KEY`, for the reason measured
  // there: an interpolated `t()` does NOT typecheck its key, so a reason the
  // engine grows later would reach the banner as its own key text. This way it
  // is a TS2741 at this literal. The `??` is the "not paused for a named
  // reason" fallback, not a defence against an unknown variant -- the wire
  // refuses those.
  const PAUSE_REASON_KEY = {
    PlayerDisconnected: "podPhaseView.pauseReason.PlayerDisconnected",
    PausedByHost: "podPhaseView.pauseReason.PausedByHost",
    DisconnectGraceExpired: "podPhaseView.pauseReason.DisconnectGraceExpired",
  } as const satisfies Record<DraftPauseReason, string>;
  const pauseKey = pauseReason ?? "PausedByHost";

  return (
    <>
      {paused && (
        <div
          role="status"
          className="mb-3 rounded-lg border border-amber-400/40 bg-amber-500/10 px-4 py-3 text-sm text-amber-100"
        >
          ⚠ {t(PAUSE_REASON_KEY[pauseKey])}
        </div>
      )}
      <div
        data-responsive-draft-layout={responsiveLayout}
        className={responsiveLayout === "desktop"
          ? "flex w-full min-w-0 flex-col gap-4"
          : responsiveLayout === "phone-portrait"
            ? "relative flex h-[calc(100dvh_-_11rem)] min-h-0 w-full min-w-0 flex-col"
            : responsiveLayout === "phone-landscape"
              ? "relative block h-[calc(100dvh_-_4rem)] w-full min-w-0 overflow-hidden pb-[58px]"
              : responsiveLayout === "tablet-portrait"
                ? "grid h-[calc(100dvh_-_8rem)] w-full min-w-0 grid-rows-[minmax(0,56%)_minmax(0,44%)] gap-2"
                : "grid h-[calc(100dvh_-_8rem)] w-full min-w-0 grid-cols-[minmax(340px,40%)_minmax(0,60%)] gap-2"}
      >
        <div className={responsiveLayout === "desktop"
          ? "w-full min-w-0"
          : "h-full min-h-0 w-full min-w-0 overflow-hidden"}>
          {responsiveLayout === "desktop" && <SeatStatusRing />}
          {/* `DraftProgress` describes a PICK-AND-PASS step — a pack number and a
              pick step out of that pack's total — and neither exists under a
              shared stack: the turn is a whole-pile decision and the engine
              publishes no pick step for it. So it is gated on the same
              engine-published discriminator that selects the surface below,
              rather than rendering a frozen pack bar beside the piles.

              `PickTimer` IS NOT GATED, and the asymmetry is the point. The host
              re-arms the pick clock on every applied shared-stack decision
              (`P2PDraftHost.handleSharedStackDecision`) and expiry runs
              `autoDecideSharedStackTurn`, which applies the first legal decision
              for the active seat — it takes the pile for them. A player who
              cannot see that clock loses a turn with no warning, which is worse
              than the frozen-bar problem the gate above avoids. `PickTimer`
              self-gates on `pod_policy === "Competitive"` and a non-null
              remaining time, which is exactly the condition under which the
              sweep can fire, so rendering it unconditionally shows it precisely
              when it is real. */}
          {responsiveLayout === "desktop" && sharedStack === null && <DraftProgress view={view} />}
          <PickTimer />
          {sharedStack !== null && view !== null ? (
            /* The ENGINE's discriminator, not a kind check: `shared_stack` is
               status-gated to `Drafting` and present only under
               `PackDistribution::SharedStackPiles`, so a non-null value means
               exactly "a live pile turn", and `current_pack` — which drives
               `PackDisplay` — is null for every seat in such a draft. */
            <WinstonPileTable
              sharedStack={sharedStack}
              seats={view.seats}
              viewerSeat={seatIndex}
              playFirstChooser={view.play_first_chooser}
              interactionLocked={interactionLocked}
              onDecide={handleSharedStackDecision}
              pileScale={workspacePreferences.pileScale}
              setPileScale={setPileScale}
              responsiveLayout={responsiveLayout}
            />
          ) : (
            <PackDisplay
              controller={packController}
              presentation={{ packScale: workspacePreferences.packScale, setPackScale }}
              enableDraftEffects
              onCardHover={setHoveredCard}
              onPackCardHover={(card) => setHoveredPackCardId(card?.instance_id ?? null)}
              onAdditionalSelectedChange={setAdditionalSelectedIds}
              onActiveEffectChange={setActiveEffectCardId}
              responsiveLayout={responsiveLayout}
              phoneToolbarPinned={phoneToolbarPinned}
              mobileWorkspaceOpen={mobileWorkspaceOpen}
            />
          )}
        </div>
        {view && workspaceState && (
          <div className={responsiveLayout === "desktop"
            ? "w-full min-w-0"
            : phoneLayout
              ? "h-0 min-h-0 w-full min-w-0"
              : "h-full min-h-0 w-full min-w-0"}>
            <DraftWorkspace
              pool={view.pool}
              poolGroups={view.pool_groups}
              distribution={view.distribution}
              workspace={workspaceState}
              preferences={workspacePreferences}
              interactionLocked={interactionLocked}
              dragController={dragController}
              // Grants are never offered while drafting: the drafting phase's workspace
              // holds no Deck-only addition, so the capability is explicitly empty.
              deckOnlyIds={NO_DECK_ONLY_IDS}
              readLatestWorkspace={readLatestWorkspace}
              onWorkspaceChange={(next, baseline) => useMultiplayerDraftStore.getState().setWorkspaceState(next, baseline)}
              onPreferencesChange={handlePreferencesChange}
              onCardHover={setHoveredCard}
              responsiveLayout={responsiveLayout}
              mobileOverlay
              mobileWorkspaceOpen={mobileWorkspaceOpen}
              onMobileWorkspaceOpenChange={setMobileWorkspaceOpen}
              candidateCards={candidateCards}
              activatedEffectIds={activatedEffectIds}
            />
          </div>
        )}
      </div>
      <HoverCardPreview
        card={hoveredCard}
        mode={draftCardPreviewMode}
        hoverDelayMs={0}
      />
    </>
  );
}

/** A deck submission held until the player answers the confirmation dialog. */
interface PendingDeckSubmission {
  commanders: string[];
  companion?: string | null;
  resolve: () => void;
  reject: (error: unknown) => void;
}

/**
 * The context `PodDeckBuilder` is rendered in, chosen by its caller. Land
 * suggestion is deckbuilding-only on both seams (the store's
 * `autoSuggestLands` and the host's `suggestLandsForSeatInner`), so the
 * between-rounds editor turns the builder's suggestion control off.
 */
type PodDeckBuilderMode =
  | { kind: "deckbuilding" }
  | { kind: "betweenRounds"; onSubmitted: () => void };

function PodDeckBuilder({
  responsiveLayout,
  mode,
  fillDesktopHeight = false,
}: {
  responsiveLayout: ResponsiveDraftLayout;
  mode: PodDeckBuilderMode;
  fillDesktopHeight?: boolean;
}) {
  const { t } = useTranslation("draft");
  const view = useMultiplayerDraftStore((s) => s.view);
  const workspace = useMultiplayerDraftStore((s) => s.workspaceState);
  const interactionLocked = useMultiplayerDraftStore((s) => s.pickInteractionLocked);
  const submitDeck = useMultiplayerDraftStore((s) => s.submitDeck);
  // CR 702.139a: reopening a submitted deck starts from its designation, so a
  // resubmission keeps an unchanged companion rather than silently clearing it.
  const submittedCompanion = useMultiplayerDraftStore((s) => s.submittedCompanion);
  const autoSuggestLands = useMultiplayerDraftStore((s) => s.autoSuggestLands);
  const submissionError = usePodErrorMessage(useMultiplayerDraftStore((s) => s.error));
  // The native server has no land-suggestion command, so its builder offers none.
  const nativeSession = useMultiplayerDraftStore((s) => s.transport === "native");
  const [preferences, setPreferences] = useDraftWorkspacePreferences();
  const [confirmOpen, setConfirmOpen] = useState(false);
  // Single-use: `ConfirmDialog` exits through `AnimatePresence`, which keeps
  // the exiting buttons clickable with their previous handlers. Each handler
  // takes and clears this ref, so a second click during the exit finds
  // nothing and the deck is submitted at most once.
  const pendingSubmission = useRef<PendingDeckSubmission | null>(null);
  const handlePreferencesChange = useCallback((next: DraftWorkspacePreferences) => {
    setPreferences(next);
    saveDraftWorkspacePreferences(next);
  }, [setPreferences]);

  if (!view || !workspace) return null;

  // The deck builder awaits this promise, so its submitting state and error
  // display stay in force until the player answers the dialog: Confirm settles
  // it with the store submission's outcome, Cancel resolves it unsubmitted.
  const confirmSubmitDeck = (commanders: string[] = [], companion?: string | null) =>
    new Promise<void>((resolve, reject) => {
      pendingSubmission.current = { commanders, companion, resolve, reject };
      setConfirmOpen(true);
    });
  const takePendingSubmission = () => {
    const pending = pendingSubmission.current;
    pendingSubmission.current = null;
    setConfirmOpen(false);
    return pending;
  };
  const handleConfirmSubmit = () => {
    const pending = takePendingSubmission();
    if (!pending) return;
    const submission = pending.companion
      ? submitDeck(pending.commanders, pending.companion)
      : submitDeck(pending.commanders);
    submission.then(() => {
      if (mode.kind === "betweenRounds") mode.onSubmitted();
      pending.resolve();
    }, (error: unknown) => {
      pending.reject(error instanceof DraftDeckNotSubmittedError ? new Error(t("limitedDeck.submitFailed")) : error);
    });
  };
  const handleCancelSubmit = () => takePendingSubmission()?.resolve();

  // Worded from engine-published facts only. A pod that plays no in-session
  // rounds (`CompleteImmediately`, e.g. Commander Draft) — or an older host
  // that omits `post_draft_play` — gets the wording that promises nothing.
  const confirmMessage = () => {
    if (view.post_draft_play !== "TournamentPairings") return t("deckSubmitConfirm.final");
    return view.pod_policy === "Competitive"
      ? t("deckSubmitConfirm.competitive")
      : t("deckSubmitConfirm.casual");
  };

  return (
    <>
      <LimitedDeckBuilder
        local={{
          view,
          workspace,
          preferences,
          interactionLocked,
          capabilities: { kind: "editable-pool", suggestions: mode.kind === "deckbuilding" && !nativeSession },
          registrationRoute: podDeckRegistrationRoute(nativeSession, view),
          readLatestWorkspace,
          onWorkspaceChange: (next, baseline) => useMultiplayerDraftStore.getState().setWorkspaceState(next, baseline),
          onWorkspaceTransaction: (next, baseline) => (useMultiplayerDraftStore.getState().setWorkspaceState(next, baseline)
            ? useMultiplayerDraftStore.getState().workspaceState
            : null),
          onPreferencesChange: handlePreferencesChange,
          onAddBasicLand: (name, stack) => useMultiplayerDraftStore.getState().addBasicLand(name, stack),
          onRemoveBasicLand: (name) => useMultiplayerDraftStore.getState().removeBasicLand(name),
          onAutoSuggestLands: autoSuggestLands,
          onSubmitDeck: confirmSubmitDeck,
          initialCompanion: submittedCompanion,
        }}
        submissionError={submissionError}
        showSuggestions
        responsiveLayout={responsiveLayout}
        responsiveHeightMode={fillDesktopHeight ? "container" : "viewport"}
      />
      <ConfirmDialog
        open={confirmOpen}
        tone="primary"
        title={t("deckSubmitConfirm.title")}
        message={confirmMessage()}
        confirmLabel={t("deckSubmitConfirm.confirm")}
        onConfirm={handleConfirmSubmit}
        onCancel={handleCancelSubmit}
      />
    </>
  );
}

function CompleteView({ onLeave }: { onLeave: () => void }) {
  const { t } = useTranslation("draft");
  const navigate = useNavigate();
  // Primitive selectors, matching this file's existing convention. The
  // component reads state and dispatches; it computes no game state. The seat
  // count the LAUNCH carries is still read inside the store from `view.seats` —
  // the read below is a transport-capability check against the store's own
  // exported ceiling, not a game-state derivation.
  const view = useMultiplayerDraftStore((s) => s.view);
  const role = useMultiplayerDraftStore((s) => s.role);
  const commanderLaunch = useMultiplayerDraftStore((s) => s.commanderLaunch);
  const launchCommanderGame = useMultiplayerDraftStore((s) => s.launchCommanderGame);
  const joinCommanderGame = useMultiplayerDraftStore((s) => s.joinCommanderGame);
  const cancelCommanderLaunch = useMultiplayerDraftStore((s) => s.cancelCommanderLaunch);
  const joinPending = useMultiplayerDraftStore((s) => s.commanderJoinPending);
  // Non-null exactly when this client may launch. The engine procedure
  // authorizes it — the page must not infer it from a draft-kind label — and
  // only the host holds the session the decks are assembled from. Carrying the
  // VIEW rather than a boolean is what lets the seat-ceiling read below narrow
  // without an optional chain, and keeps that read off every other role's path.
  const launchableView =
    view?.launch_capability === "CommanderMultiplayer" && role === "host" ? view : null;
  // `commanderLaunch` is written by the host's local event after the finalizer
  // awaits engine-seat installs and enqueues remote invitations. The whole
  // bring-up window before that write is covered by the store's
  // `commanderLaunchInFlight` re-entry guard rather than by this flag.
  const launchInFlight = commanderLaunch !== null;
  // The invitation IS the authorization: a guest holds a `commanderLaunch` only
  // because this pod's host addressed one to its seat. Nothing here is derived
  // from the pod view — the seat that joins arrives on the wire as
  // `playerIdentity`.
  const canJoin = role === "guest" && commanderLaunch !== null;
  // D5. The pod can legally seat more players than the P2P transport carries
  // (the engine's Commander Draft format allows eight, `P2PHostAdapter` throws
  // above six), and `launchCommanderGame` refuses such a pod outright. Showing
  // an enabled button whose only outcome is an error banner is the worse
  // failure, so the refusal is stated up front instead.
  const seatCount = launchableView?.seats.length ?? 0;
  const overSeatCeiling = seatCount > COMMANDER_P2P_SEAT_CEILING;
  // Only an IN-FLIGHT launch disables the button. Being over the transport's
  // seat ceiling does not: such a pod still has a playable outcome (a local
  // game against the engine, every drafted deck included), so the ceiling
  // changes WHICH game the button starts, not whether it starts one. Disabling
  // it here is what left 7- and 8-seat pods with no way to play at all.
  // One source for the two places a disabled button has to say so — the
  // attribute the browser enforces and the class that shows it.
  const launchDisabled = launchInFlight;
  const [draftLogOpen, setDraftLogOpen] = useState(false);
  const draftLogOpenerRef = useRef<HTMLButtonElement | null>(null);
  const hasDraftLog = (view?.draft_log?.seats.length ?? 0) > 0;
  return (
    <div className="mx-auto flex w-full max-w-2xl flex-col items-center gap-6 py-8">
      {/* `launchCommanderGame` reports a payload refusal by writing `error` and
          NOT navigating, so without this banner that failure is invisible and
          the launch button reads as dead. Same placement as the other phase
          views (`PairingPhaseView`, `MatchInProgressView`, ...).

          It is also the whole recovery path for a join that dials a room the
          host has already cancelled: `cancelCommanderLaunch` tears the game
          room down but reaches only sessions on the GAME adapter, so a guest
          that never pressed Join keeps its `commanderLaunch` and its Join
          button. That press rejects on a dead Peer and lands here. Nothing
          latches — the store clears its in-flight handle in a `finally` and
          deliberately leaves `commanderLaunch` set — so the guest can dismiss
          this banner and press Join again once the host relaunches (a relaunch
          overwrites `commanderLaunch` on the pod wire), or leave below. */}
      <PodErrorBanner />
      <h1 className="menu-display text-3xl text-white">{t("podComplete.title")}</h1>
      <FormatStandings />
      {launchableView && (
        <div className="flex w-full flex-col items-center gap-3">
          {launchInFlight && (
            // `role="status"` — a polite live region, because the launch button
            // goes disabled in the same render and a screen-reader user who
            // just pressed it would otherwise be told nothing. Styled as this
            // file's passive waiting prose (`RoundCompleteView`).
            <p role="status" className="text-center text-sm text-white/50">
              {t("podComplete.waitingForPlayers")}
            </p>
          )}
          <button
            onClick={() => void launchCommanderGame(navigate)}
            disabled={launchDisabled}
            className={menuButtonClass({ tone: "indigo", size: "md", disabled: launchDisabled })}
          >
            {overSeatCeiling
              ? t("podComplete.launchLocalCommanderGame")
              : t("podComplete.launchCommanderGame")}
          </button>
          {overSeatCeiling && (
            <p className="max-w-md text-center text-sm text-white/50">
              {t("podComplete.seatCeiling", { seats: seatCount, max: COMMANDER_P2P_SEAT_CEILING })}
            </p>
          )}
          {launchInFlight && (
            <button
              onClick={() => void cancelCommanderLaunch()}
              className={menuButtonClass({ tone: "neutral", size: "sm" })}
            >
              {t("podComplete.cancelCommanderLaunch")}
            </button>
          )}
        </div>
      )}
      {canJoin && (
        // The guest's mirror of the host's waiting block above, deliberately
        // the same shape. The join parks until every live seat has joined AND
        // the host starts the game, so without this the button is
        // indistinguishable from a dead one for minutes — which is the very
        // complaint this whole change exists to answer.
        <div className="flex w-full flex-col items-center gap-3">
          {joinPending && (
            // `role="status"`, as the host's is: the button goes disabled in
            // the same render, so a screen-reader user who just pressed it
            // would otherwise be told nothing at all.
            <p role="status" className="text-center text-sm text-white/50">
              {t("podComplete.joiningCommanderGame")}
            </p>
          )}
          <button
            onClick={() => void joinCommanderGame(navigate)}
            disabled={joinPending}
            className={menuButtonClass({ tone: "indigo", size: "md", disabled: joinPending })}
          >
            {t("podComplete.joinCommanderGame")}
          </button>
        </div>
      )}
      <div className="flex flex-wrap items-center justify-center gap-3">
        {hasDraftLog && (
          <button
            type="button"
            onClick={(event) => {
              draftLogOpenerRef.current = event.currentTarget;
              setDraftLogOpen(true);
            }}
            className={menuButtonClass({ tone: "neutral", size: "md" })}
          >
            {t("draftLog.openButton")}
          </button>
        )}
        <button
          onClick={onLeave}
          className={menuButtonClass({ tone: "emerald", size: "md" })}
        >
          {t("podComplete.returnToMenu")}
        </button>
      </div>
      {draftLogOpen && view && hasDraftLog && (
        <DraftLogModal
          view={view}
          onClose={() => setDraftLogOpen(false)}
          returnFocusRef={draftLogOpenerRef}
        />
      )}
    </div>
  );
}

function PodErrorView({
  phase,
  onLeave,
  onRetry,
  hostRecoveryFailure,
}: {
  phase: "error" | "kicked" | "hostLeft";
  onLeave: () => void;
  onRetry: () => void;
  hostRecoveryFailure?: HostedPodRecoveryFailure | null;
}) {
  const { t } = useTranslation("draft");
  const recoveryFailure = useMultiplayerDraftStore((s) => s.guestRecoveryFailure);
  const reason = usePodErrorMessage(useMultiplayerDraftStore((s) => s.error));
  const hostPresentation = hostRecoveryFailure ? hostRecoveryFailurePresentation(hostRecoveryFailure.kind) : null;
  // A host recovery failure names itself: a session it covers keeps its own
  // messages for its own screen. A save the draft engine cannot read offers no
  // retry. A guest's recovery failure wins over the store error, because a
  // retry that fails offline writes the offline sentinel while the recovery
  // failure and its retry stay. A guest's compatibility refusal carries its
  // code and shows the translated incompatibility message instead; its English
  // message stays in the failure and the store error.
  const message =
    phase === "kicked"
      ? t("podError.kicked")
      : phase === "hostLeft"
        ? t("podError.hostLeft")
        : hostPresentation
          ? t(hostPresentation.messageKey)
          : recoveryFailure?.kind === "incompatible" && recoveryFailure.code !== undefined
            ? t("podError.incompatible")
            : recoveryFailure?.message ?? reason ?? t("podError.connection");
  return (
    <div className="flex flex-col items-center justify-center gap-4 py-24">
      <div className="text-xl font-medium text-red-300">{message}</div>
      {phase === "error" && (hostPresentation ? hostPresentation.offersRetry : recoveryFailure?.kind === "retryable") && (
        <button
          onClick={onRetry}
          className={menuButtonClass({ tone: "emerald", size: "md" })}
        >
          {t("podError.retry")}
        </button>
      )}
      <button
        onClick={onLeave}
        className={menuButtonClass({ tone: "neutral", size: "md" })}
      >
        {t("podComplete.returnToMenu")}
      </button>
    </div>
  );
}

// ── Phase-based Content ───────────────────────────────────────────────

function phaseContent(
  screen: DraftPodScreen,
  podSetup: React.ReactNode,
  onLeave: () => void,
  responsiveLayout: ResponsiveDraftLayout,
  fillEmbeddedHeight: boolean,
  phoneLayout: boolean,
  mobileWorkspaceOpen: boolean,
  setMobileWorkspaceOpen: (open: boolean) => void,
  onDismissOverlay: () => void,
  onRetry: () => void,
): React.ReactNode {
  // No `default` arm: `tsc` is what makes a future `DraftPodScreen` member
  // impossible to forget here.
  switch (screen) {
    case "idle":
    case "connecting":
      return podSetup;
    case "lobby":
      return <DraftPodLobby onLeave={onLeave} />;
    case "drafting":
    case "review":
      return (
        <DraftingPhaseContent
          responsiveLayout={responsiveLayout}
          phoneLayout={phoneLayout}
          mobileWorkspaceOpen={mobileWorkspaceOpen}
          setMobileWorkspaceOpen={setMobileWorkspaceOpen}
        />
      );
    case "deckbuilding":
      return (
        <>
          {/* A desktop build reserves a strip above the Deck rail for a native host's controls. */}
          {responsiveLayout === "desktop" && <NativeHostStrip />}
          <PodDeckBuilder
            responsiveLayout={responsiveLayout}
            mode={{ kind: "deckbuilding" }}
            fillDesktopHeight={fillEmbeddedHeight && responsiveLayout === "desktop"}
          />
        </>
      );
    case "betweenGames":
      return <BetweenGamesView responsiveLayout={responsiveLayout} fillEmbeddedHeight={fillEmbeddedHeight} onDismiss={onDismissOverlay} />;
    case "pairing":
      return <PairingPhaseView />;
    case "matchInProgress":
      return <MatchInProgressView />;
    case "roundComplete":
      return <RoundCompleteView responsiveLayout={responsiveLayout} />;
    case "complete":
      return <CompleteView onLeave={onLeave} />;
    case "error":
    case "kicked":
    case "hostLeft":
      return <PodErrorView phase={screen} onLeave={onLeave} onRetry={onRetry} />;
  }
}

// ── Page ───────────────────────────────────────────────────────────────

function DraftPodPageContent() {
  const { t } = useTranslation("draft");
  const phase = useMultiplayerDraftStore((s) => s.phase);
  const screen = useMultiplayerDraftStore(draftPodScreen);
  const promptKey = useMultiplayerDraftStore(intergamePromptKey);
  const playDrawPending = useMultiplayerDraftStore((s) => s.playDrawPrompt !== null);
  const [dismissedPromptKey, setDismissedPromptKey] = useState<string | null>(null);
  const sideboardPrompt = useMultiplayerDraftStore((s) => s.sideboardPrompt);
  const playDrawPrompt = useMultiplayerDraftStore((s) => s.playDrawPrompt);
  const sideboardSubmitted = useMultiplayerDraftStore((s) => s.sideboardSubmitted);
  const view = useMultiplayerDraftStore((s) => s.view);
  const intergameWorkspace = useMultiplayerDraftStore((s) => s.intergameWorkspaceState);
  const leave = useMultiplayerDraftStore((s) => s.leave);
  const resumeDraft = useMultiplayerDraftStore((s) => s.resumeDraft);
  const resetPod = useDraftPodStore((s) => s.reset);
  const resumeNativeDraftPod = useDraftPodStore((s) => s.resumeNativeDraftPod);
  const resumeHostedPod = useDraftPodStore((s) => s.resumeHostedPod);
  const retireHostedPodRecoveryFailure = useDraftPodStore((s) => s.retireHostedPodRecoveryFailure);
  const hostRecoveryFailure = useDraftPodStore((s) => s.hostRecoveryFailure);
  const enterKindForEntry = useDraftPodStore((s) => s.enterKindForEntry);
  const navigate = useNavigate();
  const location = useLocation();
  const navigationType = useNavigationType();
  const routeState = location.state as {
    draftRoomCleanup?: DraftRoomLeaveReference;
    draftDestinationVisit?: string;
    joinedDraftPodVisit?: string;
  } | null;
  const cleanup = routeState?.draftRoomCleanup;
  const guestCapabilityId = cleanup?.capabilityId;
  const joinedVisit = navigationType === "POP" ? undefined : routeState?.joinedDraftPodVisit;
  const destinationVisit = navigationType === "POP" ? undefined : routeState?.draftDestinationVisit;
  const visitController = useRef<AbortController | null>(null);
  const departureForVisit = useRef<{ visit: string; reason?: string } | null>(null);
  const [searchParams] = useSearchParams();
  const entryGeneration = useRef(0);
  const retryController = useRef<AbortController | null>(null);
  const entry = searchParams.get("entry");
  // One resolver over the slug map instead of a `<kind>Requested` boolean per kind:
  // the fifth kind adds a map entry in `draftKind.ts` and nothing here.
  const requestedKind = draftKindForEntry(searchParams.get("kind"));
  const resumeRequested = searchParams.get("resume") === "1";
  const requestedEntry = entry === "host" || entry === "guest" || entry === "auto" || entry === "native"
    ? entry
    : resumeRequested ? "host" : "auto";
  // A closed match's room reference names the guest capability to recover.
  const entryMode = guestCapabilityId ? "guest" : requestedEntry;
  // The URL names no server: a native setup has authority only when this
  // navigation's history state names the setup the pod store admitted.
  const routeSetupToken = entryMode === "native" ? nativeDraftSetupRouteToken(location.state) : null;
  // The pod a hosted entry was opened from, when its navigation names one.
  const shownHostedPod = useMemo(
    () => (entryMode === "host" ? hostedPodRouteIdentity(location.state) : null),
    [entryMode, location.state],
  );
  const nativeSetup = useDraftPodStore((s) =>
    routeSetupToken !== null && s.nativeSetup?.token === routeSetupToken ? s.nativeSetup : null,
  );
  const nativeEntryFailure = useDraftPodStore((s) => s.nativeEntryFailure);
  // Read when the setup starts a create or join, not at render: the entry
  // effect advances the route token after the first render.
  const currentRouteToken = useCallback(() => entryGeneration.current, []);
  const [responsiveViewport, setResponsiveViewport] = useState(() => ({
    width: window.innerWidth,
    height: window.innerHeight,
  }));
  const [podStatusOpen, setPodStatusOpen] = useState(false);
  const [mobileWorkspaceOpen, setMobileWorkspaceOpen] = useState(false);
  const endingDraftLatch = useRef(false);
  const [endingDraft, setEndingDraft] = useState(false);
  // A stored failure is not page state by itself. It is eligible only while
  // the route token, orchestration generation, and full active capture that
  // produced it still agree with this rendered route.
  const visibleHostRecoveryFailure = isHostedPodRecoveryFailureCurrent(
    hostRecoveryFailure,
    entryGeneration.current,
  ) ? hostRecoveryFailure : null;
  // Both conditions: route tokens restart with each page mount, so a later
  // mount's first token can equal an earlier mount's.
  const visibleNativeEntryFailure = entryMode === "native"
    && nativeEntryFailure?.routeToken === entryGeneration.current
    ? nativeEntryFailure
    : null;

  const responsiveLayout: ResponsiveDraftLayout = getResponsiveDraftLayout(
    responsiveViewport.width,
    responsiveViewport.height,
  );
  const phoneLayout = responsiveLayout === "phone-portrait" || responsiveLayout === "phone-landscape";
  const tabletLayout = responsiveLayout === "tablet-portrait" || responsiveLayout === "tablet-landscape";
  const compactHostControlsLayout = phoneLayout || tabletLayout;
  const nativeTransport = useMultiplayerDraftStore((s) => s.transport === "native");
  const workspacePhase = isDraftPodWorkspacePhase(phase);
  const phoneDrafting = workspacePhase && phoneLayout;
  const responsiveDrafting = workspacePhase && (phoneLayout || tabletLayout);
  const phoneDeckbuilding = phase === "deckbuilding" && phoneLayout;
  const handleEndDraft = useCallback(() => {
    if (endingDraftLatch.current) return;
    if (!window.confirm(t("hostControls.endDraftConfirm"))) return;

    endingDraftLatch.current = true;
    setEndingDraft(true);
    void (async () => {
      try {
        if (!(await exitLeaveIsCurrent(leave(false)))) {
          endingDraftLatch.current = false;
          setEndingDraft(false);
          return;
        }
        resetPod();
        navigate("/");
      } catch (err) {
        console.error("[DraftPodPage] failed to end draft:", err);
        endingDraftLatch.current = false;
        setEndingDraft(false);
      }
    })();
  }, [leave, navigate, resetPod, t]);
  const endDraftAction = useMemo<DraftShellTopAction>(() => ({
    id: "end-draft",
    label: t("hostControls.endDraft"),
    tone: "danger",
    disabled: endingDraft,
    onClick: handleEndDraft,
  }), [endingDraft, handleEndDraft, t]);
  const hostDraftTopActions = useHostDraftTopActions({
    enabled: workspacePhase || phase === "deckbuilding",
    endDraftAction,
  });
  const betweenGamesEditorActive = screen === "betweenGames"
    && sideboardPrompt !== null
    && view !== null
    && intergameWorkspace !== null
    && !sideboardSubmitted
    && playDrawPrompt === null;
  const tabletDeckbuilding = tabletLayout && (phase === "deckbuilding" || betweenGamesEditorActive);
  const desktopDeckbuilding = screen === "deckbuilding" && responsiveLayout === "desktop";
  const fillEmbeddedHeight = useInShell()
    && (responsiveDrafting || phoneDeckbuilding || tabletDeckbuilding || desktopDeckbuilding);

  useEffect(() => {
    const refreshViewport = () => setResponsiveViewport({
      width: window.innerWidth,
      height: window.innerHeight,
    });
    window.addEventListener("resize", refreshViewport);
    window.addEventListener("orientationchange", refreshViewport);
    return () => {
      window.removeEventListener("resize", refreshViewport);
      window.removeEventListener("orientationchange", refreshViewport);
    };
  }, []);

  useEffect(() => {
    if (!responsiveDrafting) {
      setPodStatusOpen(false);
    }
  }, [responsiveDrafting]);

  useEffect(() => {
    if (!phoneLayout) {
      setMobileWorkspaceOpen(false);
    }
  }, [phoneLayout]);

  const handleOpenPodStatus = useCallback(() => {
    setPodStatusOpen(true);
  }, []);

  const phoneAction: DraftShellPhoneAction | undefined = useMemo(() => {
    if (!responsiveDrafting) return undefined;
    return {
      icon: <PodIcon className="h-6 w-6 opacity-70" />,
      label: t("landing.podInProgress"),
      onClick: handleOpenPodStatus,
    };
  }, [handleOpenPodStatus, responsiveDrafting, t]);

  useDraftShellChrome(
    phoneDrafting
      ? "phone-drafting"
      : phoneDeckbuilding
        ? "phone-deckbuilding"
        : tabletDeckbuilding
          ? "tablet-deckbuilding"
          : desktopDeckbuilding
            ? "desktop-deckbuilding"
            : tabletLayout && workspacePhase
              ? "tablet-drafting"
              : "default",
    phoneAction,
    "pod",
    !phoneLayout,
    hostDraftTopActions,
  );

  useEffect(() => {
    const generation = entryGeneration;
    const routeToken = ++generation.current;
    const controller = new AbortController();
    visitController.current = controller;
    scopeDraftPodTerminalPresentation(controller.signal, joinedVisit);

    void (async () => {
      if (destinationVisit && departureForVisit.current?.visit !== destinationVisit) {
        departureForVisit.current = { visit: destinationVisit, reason: takeRedirectedHostDeparture(destinationVisit) };
      }
      const departure = departureForVisit.current;
      if (departure?.visit === destinationVisit && departure?.reason !== undefined
        && presentRedirectedHostDeparture(departure.reason, controller.signal)) return;
      if (entryMode === "native") {
        // The tab's own native seat, if it holds one. This entry starts no pod
        // operation; only an admitted setup's forms create or join.
        retireHostedPodRecoveryFailure();
        await resumeNativeDraftPod({ routeToken, signal: controller.signal });
        return;
      }
      if (entryMode === "host" || entryMode === "auto") {
        // A host locator gets first claim on automatic entry. A guest locator
        // is considered only after a terminal/invalid host locator has actually
        // been cleared, so a damaged host record cannot steal a guest's route.
        const outcome = await resumeHostedPod({
          silent: entryMode === "auto",
          entry: entryMode,
          routeToken,
          signal: controller.signal,
          shownPod: shownHostedPod ?? undefined,
        });
        if (generation.current !== routeToken) return;
        // The entry opened nothing: the stored locator no longer leads to the
        // pod it was opened from, or this tab is installing another pod. The
        // landing page reads the locator again and shows where it leads now.
        if (outcome === "moved") {
          navigate("/draft", { replace: true });
          return;
        }
        if (entryMode === "host" || outcome === "resumed" || outcome === "superseded") return;

        if (outcome === "absent" || outcome === "terminal" || outcome === "invalid") {
          const guestOutcome: GuestDraftResumeOutcome = await resumeDraft({
            routeToken,
            signal: controller.signal,
          });
          if (generation.current !== routeToken || guestOutcome === "superseded") return;
          if (guestOutcome === "resumed" || guestOutcome === "failed") return;
        }
      } else {
        // An intentional guest route retires any host error before it can
        // cover this route or lend its retry CTA to a different locator.
        retireHostedPodRecoveryFailure();
        const guestOutcome: GuestDraftResumeOutcome = await resumeDraft({
          routeToken,
          signal: controller.signal,
          capabilityId: guestCapabilityId,
        });
        if (generation.current !== routeToken || guestOutcome === "superseded") return;
        return;
      }
    })();
    return () => {
      controller.abort();
      visitController.current = null;
      retryController.current?.abort();
      retryController.current = null;
      if (generation.current === routeToken) generation.current++;
    };
  }, [destinationVisit, entryMode, guestCapabilityId, joinedVisit, location.key, location.pathname, location.search, navigate, resumeDraft, resumeHostedPod, resumeNativeDraftPod, retireHostedPodRecoveryFailure, shownHostedPod]);

  const retryGuestRecovery = useCallback(() => {
    retryController.current?.abort();
    const controller = new AbortController();
    retryController.current = controller;
    const routeToken = ++entryGeneration.current;
    // The explicit retry supersedes a pending automatic entry recovery, the
    // pod store's own steps included, and clears the failure it would leave.
    retireHostedPodRecoveryFailure();
    void resumeDraft({ routeToken, signal: controller.signal, ownerSignal: visitController.current?.signal, capabilityId: guestCapabilityId }).finally(() => {
      if (retryController.current === controller) retryController.current = null;
    });
  }, [guestCapabilityId, resumeDraft, retireHostedPodRecoveryFailure]);

  const retryHostedRecovery = useCallback((failure: HostedPodRecoveryFailure | null) => {
    if (!failure || !isHostedPodRecoveryFailureCurrent(failure, entryGeneration.current)) return;
    retryController.current?.abort();
    const controller = new AbortController();
    retryController.current = controller;
    const routeToken = ++entryGeneration.current;
    // A host failure retries the exact capture that rendered this button; it
    // never borrows guest recovery or re-probes a replacement host locator.
    // The controller stays until the next retry or the route's end, as an
    // entry's does: a host this retry committed is bound to its signal, whatever
    // outcome the retry reports, and nothing else listens to it once it settles.
    void resumeHostedPod({
      routeToken,
      signal: controller.signal,
      expectedFailure: failure,
      shownPod: shownHostedPod ?? undefined,
    }).then((outcome) => {
      if (outcome === "moved" && entryGeneration.current === routeToken) navigate("/draft", { replace: true });
    });
  }, [navigate, resumeHostedPod, shownHostedPod]);

  useEffect(() => {
    // A resumed pod's kind comes from its persisted session, which is the higher
    // authority — a URL intent must never overwrite it.
    if (resumeRequested) return;
    if (requestedKind === null) return;
    void enterKindForEntry(requestedKind);
  }, [requestedKind, enterKindForEntry, resumeRequested]);

  // An exit whose owner changed while it waited leaves the pod store and the
  // route to that successor.
  const handleLeave = useCallback(async () => {
    const leaving = exitLeaveIsCurrent(cleanup ? leave(false, cleanup) : leave(false));
    const exited = await (cleanup ? leaving.catch((error: unknown) => {
      console.warn("[DraftPodPage] Could not leave the draft:", error);
      return false;
    }) : leaving);
    if (!exited) return;
    resetPod();
    navigate("/");
  }, [cleanup, leave, resetPod, navigate]);

  // A host recovery failure is about a saved pod this tab is not running, so
  // its exit gives up nothing: a held session keeps running, with its recovery
  // and published setup. A session that has already failed ends with its
  // recovery kept, as the recovery's own handover would have ended it.
  const handleRecoveryFailureExit = useCallback(async () => {
    if (isDraftPodSessionHeld(useMultiplayerDraftStore.getState())) {
      retireHostedPodRecoveryFailure();
    } else {
      if (!(await exitLeaveIsCurrent(leave(true)))) return;
      resetPod();
    }
    navigate("/");
  }, [leave, navigate, resetPod, retireHostedPodRecoveryFailure]);
  const handleExit = visibleHostRecoveryFailure ? handleRecoveryFailureExit : handleLeave;

  // A dismissal is scoped to the prompt it was made about, so it expires by
  // construction when the next game's prompt — or the same game's play/draw
  // decision — arrives: no effect, no cleanup, and no latch that could outlive
  // the window it was hiding.
  const overlayDismissed = promptKey !== null && promptKey === dismissedPromptKey;
  const visibleScreen: DraftPodScreen = overlayDismissed ? phase : screen;

  // `showBack` stays on `phase`: it is `idle`/`connecting` only — both of which
  // `draftPodScreen` returns verbatim — and it is a session-level affordance,
  // not a screen-level one.
  const showBack = phase === "idle" || phase === "connecting";
  // The screens whose desktop layout carries a native host's controls inline.
  const desktopNativeHostStrip = nativeTransport && responsiveLayout === "desktop"
    && (visibleScreen === "deckbuilding" || visibleScreen === "roundComplete");

  return (
    // Setup clips only sideways: `overflow-hidden` would make this a scroll
    // container and unstick the set picker's pack bar.
    <div className={`menu-scene relative flex flex-col ${desktopDeckbuilding && fillEmbeddedHeight ? "overflow-y-auto" : visibleScreen === "idle" || visibleScreen === "connecting" ? "overflow-x-clip" : "overflow-hidden"} ${fillEmbeddedHeight ? "h-full min-h-0 flex-1" : phoneDrafting ? "h-dvh min-h-0 overscroll-none" : tabletLayout && workspacePhase ? "h-full min-h-0" : "min-h-screen"}`}>
      <ScreenChrome onBack={showBack ? handleExit : undefined} />

      {/* Centered MenuShell column — same responsive framing as every other
          out-of-match surface. Each phase view renders its own heading, so no
          MenuShell title is passed. */}
      <MenuShell
        layout="stacked"
        contentWidthClass="max-w-none"
        compactTopPadding={
          (phoneLayout && (workspacePhase || phase === "deckbuilding"))
          || tabletDeckbuilding
        }
        fillEmbeddedHeight={fillEmbeddedHeight}
        embeddedOverflow={desktopDeckbuilding ? "grow" : "contain"}
      >
        {/* The desktop builder page scrolls, so this column grows with the builder. */}
        <div className={`flex w-full flex-col ${fillEmbeddedHeight ? desktopDeckbuilding ? "flex-1" : "h-full min-h-0 flex-1" : ""}`}>
          {screen === "betweenGames" && overlayDismissed && (
            <div
              role="status"
              className="mb-3 flex items-center justify-between gap-3 rounded-xl border border-amber-400/25 bg-amber-400/10 px-4 py-2"
            >
              <span className="text-sm text-white/70">
                {t(playDrawPending ? "betweenGames.hiddenNoticePlayDraw" : "betweenGames.hiddenNotice")}
              </span>
              <button
                onClick={() => setDismissedPromptKey(null)}
                className={menuButtonClass({ tone: "neutral", size: "xs" })}
              >
                {t("betweenGames.showOverlay")}
              </button>
            </div>
          )}
          {visibleHostRecoveryFailure
            ? <PodErrorView
                phase="error"
                onLeave={handleExit}
                onRetry={() => retryHostedRecovery(visibleHostRecoveryFailure)}
                hostRecoveryFailure={visibleHostRecoveryFailure}
              />
            : phaseContent(
                visibleScreen,
                <PodSetup
                  nativeSetup={nativeSetup}
                  routeToken={currentRouteToken}
                  nativeEntryFailure={visibleNativeEntryFailure}
                />,
                handleLeave,
                responsiveLayout,
                fillEmbeddedHeight,
                phoneLayout,
                mobileWorkspaceOpen,
                setMobileWorkspaceOpen,
                () => setDismissedPromptKey(promptKey),
                retryGuestRecovery,
              )}
        </div>
      </MenuShell>

      <AnimatePresence>
        {podStatusOpen && (
          <DialogShell
            key="pod-status-dialog"
            title={t("landing.podInProgress")}
            onClose={() => setPodStatusOpen(false)}
            size="sm"
          >
            <SeatStatusRing />
          </DialogShell>
        )}
      </AnimatePresence>

      {/* The floating panel would cover the desktop Deck rail's Submit footer.
          A desktop build in the shell moves a P2P host's actions to the top
          row; a native host's controls sit in the strip a desktop deck build
          and the round-complete screen (its standings and between-rounds
          editor) reserve for them (`NativeHostStrip`), so neither mounts here. */}
      {desktopNativeHostStrip ? null
        : !(desktopDeckbuilding && fillEmbeddedHeight)
        && !((workspacePhase || phase === "deckbuilding") && compactHostControlsLayout) ? (
        <HostControls
          draftTopActions={hostDraftTopActions}
          endDraftAction={endDraftAction}
        />
      ) : nativeTransport && (
        <HostControls
          draftTopActions={NO_COMPACT_HOST_TOP_ACTIONS}
          endDraftAction={endDraftAction}
          placement="compact"
        />
      )}
    </div>
  );
}

function DraftPodOfflineUnavailable() {
  const { t } = useTranslation(["draft", "menu"]);
  const navigate = useNavigate();

  return (
    <div className="menu-scene relative flex min-h-screen flex-col overflow-hidden">
      <MenuShell
        title={t("offline.unavailableTitle", { ns: "draft" })}
        description={t("offline.unavailableDescription", { ns: "draft" })}
        layout="stacked"
      >
        <MenuPanel className="relative z-10 flex w-full max-w-3xl flex-col items-start gap-4 px-5 py-6">
          <button
            onClick={() => navigate("/")}
            className={menuButtonClass({ tone: "neutral", size: "sm" })}
          >
            {t("nav.home", { ns: "menu" })}
          </button>
        </MenuPanel>
      </MenuShell>
    </div>
  );
}

export function DraftPodPage() {
  const effectiveOffline = useEffectiveOffline();
  const draftPodLive = useMultiplayerDraftStore(isMultiplayerDraftPodLive);

  if (effectiveOffline && !draftPodLive) return <DraftPodOfflineUnavailable />;

  return <DraftPodPageContent />;
}
