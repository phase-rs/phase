import {
  type CSSProperties,
  type RefObject,
  useCallback,
  useEffect,
  useId,
  useLayoutEffect,
  useMemo,
  useRef,
  useState,
} from "react";
import { createPortal } from "react-dom";
import { useLocation, useNavigate, useNavigationType, useParams, useSearchParams } from "react-router";
import { AnimatePresence, motion } from "framer-motion";
import { Trans, useTranslation } from "react-i18next";
import type { ParseKeys, TFunction } from "i18next";

import type {
  ChallengeDeck,
  CompanionRevealChoice,
  DeckCardCount,
  FormatConfig,
  GameFormat,
  MatchConfig,
  ObjectAction,
  ObjectId,
  PhrasePace,
  PlayDrawPosition,
  SayPhrasePayment,
  SerializedAbilityCost,
  AiDecisionDiagnosticReceipt,
  TakebackEvent,
  TakebackResolution,
} from "../adapter/types";
import {
  AdapterError,
  AdapterErrorCode,
  supportsAiDecisionDiagnostics,
  supportsDebugHandReveal,
  supportsMatchConcede,
  supportsTakeback,
} from "../adapter/types";
import type {
  InteractionManaRestriction,
  InteractionManaSpellProperty,
  InteractionPresentationSurface,
  ViewerInteraction,
} from "../adapter/generated/interaction";
import { useDraftStore } from "../stores/draftStore";
import { loadActiveQuickDraft } from "../services/quickDraftPersistence";
import type { DraftMatchResult } from "../services/quickDraftPersistence";
import { useRailDragBounds } from "../hooks/useRailDragBounds.ts";
import { requestBarRefit } from "../components/hud/barRefit";
import { usePlayerHudBounds } from "../hooks/usePlayerHudBounds.ts";
import { useFittingRailNudge } from "../hooks/useNudgeYieldsToOpponentRows.ts";
import { HAND_BAND_FLOOR, useResolvedGridRows, useResolvedSplitGridRows } from "../hooks/useResolvedGridRows.ts";
import { useHandBandFloor } from "../hooks/useHandBandFloor.ts";
import { useUndoClearOfFan } from "../hooks/useUndoClearOfFan.ts";
import { useBandCentring } from "../hooks/useBandCentring.ts";
import { observeViewportSize, screenScale } from "../utils/screenScale.ts";
import { useDebugHandReveal } from "../hooks/useDebugHandReveal";
import { usePublishBoardInsets } from "../hooks/boardColumnInsets";
import { downloadGameLog } from "../services/logExport";
import { downloadCurrentReplay, hasExportableReplay } from "../services/replayExport";
import type { LaunchDeckSnapshot } from "../services/deckSubmission";
import type { AiSeatMeta } from "../services/gamePersistence";
import { isGameVictory, isOnSameSide } from "../viewmodel/gameResult";
import { filterLogByView } from "../viewmodel/logFormatting";
import { useIsMobile } from "../hooks/useIsMobile.ts";
import { useIsSlimBar } from "../hooks/useIsSlimBar.ts";
import { useMediaQuery } from "../hooks/useMediaQuery.ts";
import { useIsCompactHeight } from "../hooks/useIsCompactHeight.ts";
import { useDockRoom, useReachesRow } from "../hooks/useDockRoom.ts";
import { useMeasuredChild } from "../hooks/useMeasuredChild.ts";
import { useStripRoom } from "../hooks/useStripRoom.ts";
import { seatClockText } from "../hooks/useHordeClock.ts";
import { useLocalizedCardContent } from "../hooks/useLocalizedCardContent.ts";
import { CardTextReference } from "../components/card/CardTextReference.tsx";
import { useGameViewportLock } from "../hooks/useGameViewportLock.ts";
import { FlexEditOverlay } from "../components/flexlayout/FlexEditOverlay.tsx";
import { DraggableWidget } from "../components/flexlayout/DraggableWidget.tsx";
import { BetweenGamesSideboardModal } from "../components/multiplayer/BetweenGamesSideboardModal.tsx";
import { audioManager } from "../audio/AudioManager.ts";
import { useAudioContext } from "../audio/useAudioContext.ts";
import { AnimationOverlay } from "../components/animation/AnimationOverlay.tsx";
import { TriggerTagLayer } from "../components/animation/TriggerTagLayer.tsx";
import { CardTurnLayer } from "../components/animation/CardTurnLayer.tsx";
import { AttachLayer } from "../components/animation/AttachLayer.tsx";
import { MeldPictureProbes } from "../components/animation/MeldPictureProbes.tsx";
import { TargetsIllegalAnnouncer } from "../components/stack/TargetsIllegalAnnouncer.tsx";
import { MomentAnnouncer } from "../components/hud/MomentAnnouncer.tsx";
import { TargetsIllegalNoticeLayer } from "../components/stack/TargetsIllegalNoticeLayer.tsx";
import { PreventionShieldLayer } from "../components/animation/PreventionShieldLayer.tsx";
import { clearTargetsIllegalCues } from "../animation/targetsIllegalCues.ts";
import { RevealOverlay } from "../components/animation/RevealOverlay.tsx";
import { TurnBanner } from "../components/animation/TurnBanner.tsx";
import { DiceRollOverlay } from "../components/animation/DiceRollOverlay.tsx";
import { UnActionsHost } from "../components/unactions/UnActionsHost.tsx";
import { ScryOutcomeOverlay } from "../components/animation/ScryOutcomeOverlay.tsx";
import { flashStartingPlayerContest } from "../game/diceContest.ts";
import { loopDetectionModeFromQuery, loopDetectionModeToQuery } from "../game/loopDetectionMode.ts";
import { BattlefieldBackground } from "../components/board/BattlefieldBackground.tsx";
import { BoardContextMenu } from "../components/board/BoardContextMenu.tsx";
import { DebugCardContextMenu } from "../components/chrome/DebugCardContextMenu.tsx";
import { DebugLibraryViewer } from "../components/chrome/DebugLibraryViewer.tsx";
import { ArrowLayer } from "../arrows/ArrowLayer.tsx";
import { BlockRequirementBadges } from "../components/combat/BlockRequirementBadges.tsx";
import { AttackRequirementBadges } from "../components/combat/AttackRequirementBadges.tsx";
import { BlockerConstraintBadges } from "../components/combat/BlockerConstraintBadges.tsx";
import { BoardInputGatedContext } from "../components/board/BoardInteractionContext.tsx";
import { GameBoard } from "../components/board/GameBoard.tsx";
import { CardImage } from "../components/card/CardImage.tsx";
import { GameCardPreview } from "../components/card/GameCardPreview.tsx";
import { CardReportDialog } from "../components/card/CardReportDialog.tsx";
import { isFocusTargetAvailable } from "../components/ui/focusTarget.ts";
import { ActionButton } from "../components/board/ActionButton.tsx";
import { ActionRailStatusRow } from "../components/board/ActionRailStatusRow.tsx";
import { CommanderRailTab } from "../components/board/CommanderRailTab.tsx";
import { PriorityModeChip } from "../components/controls/PriorityModeChip.tsx";
import { CombatPhaseIndicator, PhaseTickTrack } from "../components/controls/PhaseStopBar.tsx";
import { MobilePhaseChip } from "../components/controls/MobilePhaseChip.tsx";
import { MayTriggerAutoChoiceList } from "../components/board/MayTriggerAutoChoiceList.tsx";
import { PriorityYieldList } from "../components/board/PriorityYieldList.tsx";
import { OpponentHand } from "../components/hand/OpponentHand.tsx";
import { MobileHandDrawer } from "../components/hand/MobileHandDrawer.tsx";
import { HandBadge } from "../components/hand/HandBadge.tsx";
import { PlayerHand } from "../components/hand/PlayerHand.tsx";
import { FlowHelpNudge } from "../components/help/FlowHelpNudge.tsx";
import { ReportCardNudge } from "../components/help/ReportCardNudge.tsx";
import { SandboxToolsNudge } from "../components/help/SandboxToolsNudge.tsx";
import { HelpSheet } from "../components/help/HelpSheet.tsx";
import { GameLogPanel } from "../components/log/GameLogPanel.tsx";
import { ChooseXValueUI } from "../components/mana/ChooseXValueUI.tsx";
import { AssistPaymentUI } from "../components/mana/AssistPaymentUI.tsx";
import { ManaPaymentUI, ManaSourceSelectionUI } from "../components/mana/ManaPaymentUI.tsx";
import { PayAmountChoiceUI } from "../components/mana/PayAmountChoiceUI.tsx";
import { RichLabel } from "../components/mana/RichLabel.tsx";
import { CardDataMissingModal } from "../components/modal/CardDataMissingModal.tsx";
import { UnhandledWaitingForModal } from "../components/modal/UnhandledWaitingForModal.tsx";
import { AdventureCastModal } from "../components/modal/AdventureCastModal.tsx";
import { CascadeChoiceModal } from "../components/modal/CascadeChoiceModal.tsx";
import { RippleRevealChoiceModal } from "../components/modal/RippleRevealChoiceModal.tsx";
import { FreeCastWindowModal } from "../components/modal/FreeCastWindowModal.tsx";
import { ModalFaceModal } from "../components/modal/ModalFaceModal.tsx";
import { AlternativeCostModal } from "../components/modal/AlternativeCostModal.tsx";
import { CastingVariantModal } from "../components/modal/CastingVariantModal.tsx";
import { MiracleRevealModal } from "../components/modal/MiracleRevealModal.tsx";
import { SpliceOfferModal } from "../components/modal/SpliceOfferModal.tsx";
import { CardChoiceModal } from "../components/modal/CardChoiceModal.tsx";
import { retryRefusedPreviews } from "../game/previewRetry.ts";
import { ChoiceModal } from "../components/modal/ChoiceModal.tsx";
import { promptOccurrence } from "../viewmodel/promptOccurrence.ts";
import { OptionalEffectModalContent } from "../components/modal/OptionalEffectModal.tsx";
import { ResolutionOptionalPaymentModalContent } from "../components/modal/ResolutionOptionalPaymentModal.tsx";
import { OptionalCostModalContent } from "../components/modal/OptionalCostModal.tsx";
import { ChooseOneOfBranchModal } from "../components/modal/ChooseOneOfBranchModal.tsx";
import { LifeRedistributionModal } from "../components/modal/LifeRedistributionModal.tsx";
import { ModeChoiceModal } from "../components/modal/ModeChoiceModal.tsx";
import {
  DeclareShortcutModal,
  RespondToShortcutModal,
  RespondToShortcutWatchOverlay,
} from "../components/modal/LoopShortcutModal.tsx";
import {
  PrecastCopyShortcutOfferModal,
  RespondToPrecastCopyShortcutModal,
} from "../components/modal/PrecastCopyShortcutModal.tsx";
import { ReplacementModal } from "../components/modal/ReplacementModal.tsx";
import { ResolveAllConsentModal } from "../components/modal/ResolveAllConsentModal.tsx";
import { PlacementOrderStrip } from "../components/modal/reorder/PlacementOrderStrip";
import { isReorderOf } from "../components/modal/reorder/useReorderList";
import { TriggerOrderModal } from "../components/modal/TriggerOrderModal.tsx";
import { CostReductionOrderModal } from "../components/modal/CostReductionOrderModal.tsx";
import { PeekTab } from "../components/modal/DialogShell.tsx";
import { PeekRestoreTab } from "../components/modal/DialogHost.tsx";
import { useModalPeek } from "../components/modal/useModalPeek.ts";
import { BattleProtectorModal } from "../components/modal/BattleProtectorModal.tsx";
import { AssistChoosePlayerModal } from "../components/modal/AssistChoosePlayerModal.tsx";
import { ClashOpponentModal } from "../components/modal/ClashOpponentModal.tsx";
import { ZoneOpponentChooserModal } from "../components/modal/ZoneOpponentChooserModal.tsx";
import { PileOpponentModal } from "../components/modal/PileOpponentModal.tsx";
import { AnnouncingOpponentModal } from "../components/modal/AnnouncingOpponentModal.tsx";
import { GiftRecipientModal } from "../components/modal/GiftRecipientModal.tsx";
import { DrawStepOrderModal } from "../components/modal/DrawStepOrderModal.tsx";
import { EntryControllerModal } from "../components/modal/EntryControllerModal.tsx";
import { ReplacementDecisionOrderModal } from "../components/modal/ReplacementDecisionOrderModal.tsx";
import { TributeModal } from "../components/modal/TributeModal.tsx";
import { CombatTaxModal } from "../components/modal/CombatTaxModal.tsx";
import { TopOrBottomChoiceModalContent } from "../components/modal/TopOrBottomChoiceModal.tsx";
import { MutateMergeChoiceModalContent } from "../components/modal/MutateMergeChoiceModal.tsx";
import { CipherEncodeChoiceModalContent } from "../components/modal/CipherEncodeChoiceModal.tsx";
import { ContestOverlay } from "../components/contest/ContestOverlay.tsx";
import { useContestStore } from "../stores/contestStore.ts";
import { DialogHost, isClickThroughWaitingFor } from "../components/modal/DialogHost.tsx";
import { PermanentTypeSlotModal } from "../components/modal/PermanentTypeSlotModal.tsx";
import { StackDisplay } from "../components/stack/StackDisplay.tsx";
import { TargetingOverlay } from "../components/targeting/TargetingOverlay.tsx";
import { PlayerHud } from "../components/hud/PlayerHud.tsx";
import { OpponentHud } from "../components/hud/OpponentHud.tsx";
import { TurnStatusLine } from "../components/hud/TurnStatusLine.tsx";
import { DayNightBadge } from "../components/hud/HudBadges.tsx";
import { GraveyardPile } from "../components/zone/GraveyardPile.tsx";
import { LibraryPile } from "../components/zone/LibraryPile.tsx";
import { CommandDock } from "../components/zone/CommandDock.tsx";
import { ExilePile } from "../components/zone/ExilePile.tsx";
import { ZoneViewer } from "../components/zone/ZoneViewer.tsx";
import {
  PreferencesModal,
  type SettingsHighlight,
  type SettingsTabId,
} from "../components/settings/PreferencesModal.tsx";
import { DebugPanel } from "../components/chrome/DebugPanel.tsx";
import { AiDecisionOverlay } from "../components/chrome/AiDecisionOverlay.tsx";
import { GameMenu } from "../components/chrome/GameMenu.tsx";
import { ConcedeDialog } from "../components/multiplayer/ConcedeDialog.tsx";
import { TakebackRequestDialog } from "../components/multiplayer/TakebackRequestDialog.tsx";
import { ConnectionToast } from "../components/multiplayer/ConnectionToast.tsx";
import { EmoteOverlay } from "../components/multiplayer/EmoteOverlay.tsx";
import { ResolutionProgressOverlay } from "../components/board/ResolutionProgressOverlay.tsx";
import { LobbyProgress } from "../components/multiplayer/LobbyProgress.tsx";
import { DisconnectChoiceDialog } from "../components/hud/DisconnectChoiceDialog.tsx";
import { PlayerEnchantmentsDialog } from "../components/hud/PlayerEnchantmentsDialog.tsx";
import { SchemesDialog } from "../components/board/SchemesDialog.tsx";
import { AttachmentFan } from "../components/board/AttachmentFan.tsx";
import { PausedBanner } from "../components/chrome/PausedBanner.tsx";
import { P2PHostAdapter, type P2PAdapterEvent } from "../adapter/p2p-adapter.ts";
import { WebSocketAdapter } from "../adapter/ws-adapter.ts";
import type { WsAdapterEvent } from "../adapter/ws-adapter.ts";
import { MANA_PAYMENT_WAITING_FOR_TYPES } from "../game/waitingForRegistry.ts";
import { sayPhraseHostClockMs } from "../game/sayPhraseClock.ts";
import { useGameDispatch } from "../hooks/useGameDispatch.ts";
import { useInspectHoverProps } from "../hooks/useInspectHoverProps.ts";
import { useKeyboardShortcuts } from "../hooks/useKeyboardShortcuts.ts";
import { usePriorityAttentionController } from "../hooks/usePriorityAttention.ts";
import { usePriorityChime } from "../hooks/usePriorityChime.ts";
import { usePriorityTabTitle } from "../hooks/usePriorityTabTitle.ts";
import { clearPromptOverlayState } from "../game/sessionCleanup.ts";
import {
  clearGame,
  hasRemoteHumans,
  loadActiveGame,
  seatSource,
  useGameStore,
} from "../stores/gameStore.ts";
import { presentTerminalResult } from "../stores/terminalResult.ts";
import { CONFIRM_ACTIVATION_GUARD_MS, PLAYER_ID, SPECTATOR_PLAYER_ID } from "../constants/game";
import { useAnimationStore } from "../stores/animationStore.ts";
import { useUiStore } from "../stores/uiStore.ts";
import { usePreferencesStore } from "../stores/preferencesStore.ts";
import { skipsDrawMotion } from "../animation/cardFlightTiming.ts";
import { applyAwaitedSeats, useClearEndedAbsences } from "../game/seatAbsence.ts";
import { MULLIGAN_REVIEW_OVERLAP } from "../components/hand/handFanPresentation.ts";
import {
  FORMAT_DEFAULTS,
  getOpponentDisplayName,
  getPlayerDisplayName,
  playerToastKey,
  useMultiplayerStore,
  type PlayerSlot,
} from "../stores/multiplayerStore.ts";
import { formatMetadata, isSetupFormat } from "../data/formatRegistry.ts";
import { withChallengeDeck } from "../data/challengeDeckRegistry.ts";
import { useMultiplayerDraftStore } from "../stores/multiplayerDraftStore.ts";
import { assertNever } from "../utils/assertNever.ts";
import { SpectatorChrome } from "../components/spectator/SpectatorChrome.tsx";
import { useSpectatorMode } from "../hooks/useSpectatorMode.ts";
import { useExitAfterConcede } from "../hooks/useConcedeHandler.ts";
import { GameProvider } from "../providers/GameProvider.tsx";
import { useCanActForWaitingState, usePerspectivePlayerId, usePlayerId } from "../hooks/usePlayerId.ts";
import { ABILITY_BLOCK_REASON_KEY } from "../viewmodel/abilityBlockReason.ts";
import { collectObjectActions, delveActionsForObject } from "../viewmodel/cardActionChoice.ts";
import {
  abilityChoiceLabel,
  abilityLabel,
  formatAbilityCost,
  formatBlightCost,
  loyaltyBadge,
  stripCostPrefix,
  stripLoyaltyCostPrefix,
  unlessDrawCostLabel,
  unlessPaymentCanBeDeclined,
} from "../viewmodel/costLabel.ts";
import { renderDescription } from "../utils/description.ts";
import { LoyaltyBadge } from "../components/ui/LoyaltyBadge.tsx";
import {
  getBoardChoiceView,
  getOpponentIds,
  getSeatCount,
  getSharedPileHolder,
  getWaitingForObjectChoiceIds,
  getZoneViewerPile,
  isSplitBoardActive,
  resolveMultiplayerBoardLayout,
  resolveFocusedOpponent,
  resolvePileSeat,
  shouldRenderFocusedOpponentTopRow,
} from "../viewmodel/gameStateView.ts";
import { gameButtonClass } from "../components/ui/buttonStyles.ts";
import { GAME_Z, GAME_Z_LAYER } from "../constants/ui.ts";

type ZoneRailStyle = CSSProperties & {
  "--card-w": string;
  "--card-h": string;
};

function isDirectSoloRouteMode(rawMode: string | null): boolean {
  return ![
    "p2p-host",
    "p2p-join",
    "draft-match",
    "spectate",
    "host",
    "join",
  ].includes(rawMode ?? "");
}

function isDirectSetupFormat(format: GameFormat): boolean {
  const metadata = formatMetadata(format);
  return Boolean(metadata && isSetupFormat(metadata));
}

function directSetupFormatConfig(format: GameFormat | null) {
  if (!format) return undefined;
  if (!isDirectSetupFormat(format)) return undefined;
  return FORMAT_DEFAULTS[format];
}

/**
 * i18n keys for user-facing messages keyed by
 * `P2PAdapterEvent.hostingFailed.reason`. Typed as `Record<ReasonUnion, string>`
 * so adding a new reason to the adapter event union without adding a key here is
 * a compile error — the idiomatic TS replacement for a `switch`-with-`never`-default
 * when the union has a single arm today but will grow.
 */
const HOSTING_FAILURE_MESSAGE_KEYS = {
  room_still_claimed: "gamePage.toasts.roomStillClaimed",
} as const satisfies Record<Extract<P2PAdapterEvent, { type: "hostingFailed" }>["reason"], ParseKeys<"game">>;

/** The toast each takeback resolution shows; an approval's feedback is the restored board. */
const TAKEBACK_RESOLUTION_TOAST_KEYS = {
  approved: null,
  declined: "takebackDialog.declinedToast",
  cancelled: "takebackDialog.cancelledToast",
  withdrawn: "takebackDialog.withdrawnToast",
} as const satisfies Record<TakebackResolution, ParseKeys<"multiplayer"> | null>;

/** The route's normalized game mode — the census key `seatSource` classifies. */
type GamePageMode =
  | "ai"
  | "online"
  | "local"
  | "p2p-host"
  | "p2p-join"
  | "draft-match"
  | "spectate";

const DRAFT_POD_PATH = "/draft-pod";

export function GamePage() {
  const { t } = useTranslation(["game", "multiplayer"]);
  const navigate = useNavigate();
  const { id: gameId } = useParams<{ id: string }>();
  const [searchParams] = useSearchParams();
  const location = useLocation();
  const navigationType = useNavigationType();
  // `useBroker` is threaded through React Router's location state from
  // `MultiplayerPage` — intentionally not a URL param, so a hard refresh
  // re-evaluates broker reachability instead of pinning the "no lobby"
  // choice silently. On hard-refresh the location state is absent; fall
  // back to the store's cached `serverInfo.mode` so the user only gets
  // broker registration when the reachable server is actually `LobbyOnly`.
  // Without this gate, refreshing `/game/<id>?mode=p2p-host` against a
  // Full-mode server would attempt `openBrokerClient` and surface an
  // "Expected LobbyOnly server, got Full" error to the user.
  const locationState = location.state as
    | { useBroker?: boolean; formatConfig?: FormatConfig; freshAiGameId?: string }
    | null;
  const cachedServerMode = useMultiplayerStore((s) => s.serverInfo?.mode);
  const useBroker = locationState?.useBroker ?? (cachedServerMode === "LobbyOnly");
  const rawMode = searchParams.get("mode");
  const difficulty = searchParams.get("difficulty") ?? "Medium";
  const joinCode = searchParams.get("code") ?? "";
  const formatParam = searchParams.get("format") as GameFormat | null;
  // Which self-piloting Horde deck the survivors face (Horde format only).
  const hordeDeckParam = searchParams.get("hordeDeck") as ChallengeDeck | null;
  const playersParam = searchParams.get("players");
  const matchParam = searchParams.get("match");
  const loopParam = searchParams.get("loop");
  const firstParam = searchParams.get("first");
  const roomNameParam = searchParams.get("roomName");
  const sourceParam = searchParams.get("source") ?? undefined;
  const draftIdParam = searchParams.get("draftId") ?? undefined;
  const pileParam = searchParams.get("pile") ?? undefined;
  // The lobby authority this join/spectate was launched from. Produced by
  // our own navigation from a canonical `LobbySource.url`; a hand-edited
  // value surfaces through the adapter's existing handshake error path, the
  // same way a hand-edited `code` does.
  const serverParam = searchParams.get("server") ?? undefined;
  const playerCount = playersParam ? Number(playersParam) : undefined;
  const activeGameMeta = useMemo(
    () => (gameId ? loadActiveGame() : null),
    [gameId],
  );
  const savedFormatConfig =
    activeGameMeta && activeGameMeta.id === gameId
      ? activeGameMeta.formatConfig
      : undefined;
  // The setup screen's edited config (starting life), handed over on the
  // navigation that started this game. `GameSetupPage`'s native-engine route
  // writes no resume pointer, so router state is the only channel that
  // reaches both engine routes; `savedFormatConfig` still wins because it
  // survives a hard refresh, and the two agree whenever both are present.
  const setupFormatConfig = locationState?.formatConfig;
  // Memoize so the `GameProvider` `useEffect` dep array doesn't
  // tear-down/rebuild the P2P session on every parent re-render. Without
  // `useMemo`, each render constructs a fresh object reference from
  // `FORMAT_DEFAULTS[formatParam]` (its lookup returns a stable reference,
  // but TypeScript's narrowing produces a fresh binding that the linter
  // treats as new). The explicit memo makes the stability guarantee
  // self-documenting.
  const formatConfig = useMemo(() => {
    const base = (() => {
      if (isDirectSoloRouteMode(rawMode)) {
        if (savedFormatConfig && isDirectSetupFormat(savedFormatConfig.format)) {
          return savedFormatConfig;
        }
        return setupFormatConfig ?? directSetupFormatConfig(formatParam);
      }
      return savedFormatConfig ?? (formatParam ? FORMAT_DEFAULTS[formatParam] : undefined);
    })();
    // Horde: apply the challenge deck picked on the setup screen. The engine owns
    // each deck's rules, so this swaps in that deck's whole `HordeRuleset` (wave
    // policy, setup turns, life deltas) rather than only the deck id — see
    // `withChallengeDeck`. No-ops for non-Horde formats and unknown decks.
    return base && hordeDeckParam ? withChallengeDeck(base, hordeDeckParam) : base;
  }, [formatParam, rawMode, savedFormatConfig, setupFormatConfig, hordeDeckParam]);
  // CR 103.1: 0 = play first, 1 = draw first, undefined = random
  const firstPlayer = firstParam === "play" ? 0 : firstParam === "draw" ? 1 : undefined;
  const matchConfig = useMemo<MatchConfig>(
    () => ({
      match_type: matchParam?.toLowerCase() === "bo3" ? "Bo3" : "Bo1",
      // CR 733.2a: combo (infinite-loop) detector opt-in carried from the local
      // game-setup screen; immutable once the game starts (engine default Off).
      loop_detection: loopDetectionModeFromQuery(loopParam),
    }),
    [matchParam, loopParam],
  );

  // Map URL modes to GameProvider modes
  const mode: GamePageMode =
    rawMode === "p2p-host"
      ? "p2p-host"
      : rawMode === "p2p-join"
        ? "p2p-join"
        : rawMode === "draft-match"
          ? "draft-match"
          : rawMode === "spectate"
            ? "spectate"
            : rawMode === "host" || rawMode === "join"
              ? "online"
              : rawMode === "ai"
                ? "ai"
                : "local";
  const isOnlineMode = mode === "online" || mode === "spectate";

  const [showCardDataMissing, setShowCardDataMissing] = useState(false);

  // cEDH bracket-violation blocking modal: set when the engine rejects a game
  // init because one or more decks are not declared cEDH at a cEDH table.
  const [bracketViolationError, setBracketViolationError] = useState<string | null>(null);

  // Online multiplayer state
  const [hostGameCode, setHostGameCode] = useState<string | null>(null);
  const [waitingForOpponent, setWaitingForOpponent] = useState(false);
  const [opponentDisconnected, setOpponentDisconnected] = useState(false);
  const [reconnectState, setReconnectState] = useState<
    | { status: "idle" }
    | { status: "reconnecting"; attempt: number; maxAttempts: number }
    | { status: "failed" }
  >({ status: "idle" });
  useClearEndedAbsences(gameId, useCallback(() => setOpponentDisconnected(false), []));

  // P2P 3-4p multiplayer additions
  const [disconnectChoice, setDisconnectChoice] = useState<
    { playerId: number; gracePeriodMs: number } | null
  >(null);
  const [pauseReason, setPauseReason] = useState<string | null>(null);

  // Multiplayer UX state
  const [showConcedeDialog, setShowConcedeDialog] = useState(false);
  const [receivedEmote, setReceivedEmote] = useState<string | null>(null);
  const receivedEmoteTimerRef = useRef<ReturnType<typeof setTimeout> | null>(
    null,
  );
  const [timerRemaining, setTimerRemaining] = useState<Record<number, number>>(
    {},
  );
  const [gameStartedAt, setGameStartedAt] = useState<number | null>(null);
  const [terminalReason, setTerminalReason] = useState<string | null>(null);
  const hasConcededRef = useRef(false);
  // The id of the game whose terminal result has been displayed. Keyed by game
  // rather than a bare flag: Rematch navigates to a new game id on this same
  // mounted page, and a transport failure of that new game must still surface
  // the Connection Lost banner.
  const endedGameIdRef = useRef<string | null>(null);
  const markGameOver = useCallback(() => {
    endedGameIdRef.current = gameId ?? null;
  }, [gameId]);
  const isGameOver = useCallback(
    () => gameId !== undefined && endedGameIdRef.current === gameId,
    [gameId],
  );
  // GH #1507: "request takeback" — the table-wide pending request, if any.
  const [pendingTakeback, setPendingTakeback] = useState<
    { requester: number; requesterName: string; voters: number[] } | null
  >(null);

  const handleTakebackEvent = useCallback((event: TakebackEvent) => {
    switch (event.type) {
      case "takebackRequested":
        setPendingTakeback({
          requester: event.requester,
          requesterName: event.requesterName,
          voters: event.voters,
        });
        break;
      case "takebackResolved": {
        setPendingTakeback(null);
        retryRefusedPreviews();
        if (event.resolution === "approved") {
          useGameStore.setState((s) => ({ rewindCount: s.rewindCount + 1 }));
        }
        const toastKey = TAKEBACK_RESOLUTION_TOAST_KEYS[event.resolution];
        if (toastKey !== null) {
          useMultiplayerStore.getState().showToast(t(toastKey, { ns: "multiplayer" }));
        }
        break;
      }
      case "requestRejected":
        // The authority refused a request; the session is intact. Deliberately
        // does NOT touch `reconnectState` — that is the whole point of this
        // case existing beside `error` rather than being folded into it.
        // `event.reason` is authority-authored and so passes through raw, per
        // `client/src/i18n/README.md` ("a string gets `t()` if and only if the
        // frontend authored it").
        useMultiplayerStore.getState().showToast(event.reason);
        break;
    }
  }, [t]);

  const handleWsEvent = useCallback((event: WsAdapterEvent) => {
    switch (event.type) {
      case "gameCreated":
        setHostGameCode(event.gameCode);
        break;
      case "waitingForOpponent":
        setWaitingForOpponent(true);
        break;
      case "awaitedSeats":
        setOpponentDisconnected(
          applyAwaitedSeats(event.seats, (seat) =>
            t("gamePage.toasts.playerDisconnected", { name: getPlayerDisplayName(seat) }),
          ),
        );
        break;
      // The old notices stay for announcement cuts; AwaitedSeats is the only wait list.
      case "opponentDisconnected":
      case "opponentReconnected":
        break;
      case "reconnecting":
        setReconnectState({
          status: "reconnecting",
          attempt: event.attempt,
          maxAttempts: event.maxAttempts,
        });
        break;
      case "reconnected":
        setReconnectState({ status: "idle" });
        break;
      case "reconnectFailed":
        if (!isGameOver()) {
          setReconnectState({ status: "failed" });
        }
        break;
      case "stateChanged":
        // Record game start time on first state update
        setGameStartedAt((prev) => prev ?? Date.now());
        break;
      case "conceded":
        // If WE conceded, navigate to menu immediately
        if (event.player === useMultiplayerStore.getState().activePlayerId) {
          hasConcededRef.current = true;
          clearPromptOverlayState();
          if (gameId) void clearGame(gameId);
          navigate("/");
        }
        break;
      case "gameOver":
        // Skip if we already navigated away from a self-concede — the server sends
        // both Conceded and GameOver to all players, so this would race with navigate.
        if (hasConcededRef.current) break;
        markGameOver();
        // Server-initiated game end (concede, disconnect timeout, etc.)
        // Map the server's authoritative winner into the store so GameOverScreen renders.
        clearPromptOverlayState({ keepPresentation: true });
        if (gameId) clearGame(gameId);
        useGameStore.setState({
          waitingFor: { type: "GameOver", data: { winner: event.winner } },
        });
        break;
      case "terminalDelivery":
        markGameOver();
        clearPromptOverlayState({ keepPresentation: true });
        if (gameId) clearGame(gameId);
        setTerminalReason(event.delivery.display.reason);
        presentTerminalResult(event.delivery.display.winner, event.delivery.finalView);
        break;
      case "terminalUnavailable":
        useMultiplayerStore.getState().showToast(event.message);
        break;
      case "emoteReceived":
        setReceivedEmote(event.emote);
        if (receivedEmoteTimerRef.current)
          clearTimeout(receivedEmoteTimerRef.current);
        receivedEmoteTimerRef.current = setTimeout(
          () => setReceivedEmote(null),
          3000,
        );
        break;
      case "contestProgress":
        useContestStore.getState().setProgress(event.contest, event.clicks);
        break;
      case "timerUpdate":
        setTimerRemaining((prev) => ({
          ...prev,
          [event.player]: event.remainingSeconds,
        }));
        break;
      case "takebackRequested":
      case "takebackResolved":
      case "requestRejected":
        handleTakebackEvent(event);
        break;
      case "bootstrapDelivered":
        setPendingTakeback(null);
        break;
      case "playerDisconnected":
        // Multiplayer (3+ players): a specific player disconnected
        setOpponentDisconnected(true);
        useMultiplayerStore.getState().setPlayerDisconnected(event.playerId);
        useMultiplayerStore.getState().showToast(
          t("gamePage.toasts.playerDisconnected", { name: getPlayerDisplayName(event.playerId) }),
          {
            countdownSeconds: event.graceSeconds,
            key: playerToastKey(event.playerId),
          },
        );
        break;
      case "playerReconnected":
        useMultiplayerStore.getState().setPlayerReconnected(event.playerId);
        useMultiplayerStore.getState().clearToast(playerToastKey(event.playerId));
        if (useMultiplayerStore.getState().disconnectedPlayers.size === 0) {
          setOpponentDisconnected(false);
        }
        break;
      case "gamePaused":
        setOpponentDisconnected(true);
        useMultiplayerStore.getState().setPlayerDisconnected(event.disconnectedPlayer);
        useMultiplayerStore.getState().showToast(
          t("gamePage.toasts.gamePausedPlayerDisconnected", {
            name: getPlayerDisplayName(event.disconnectedPlayer),
          }),
          {
            countdownSeconds: event.timeoutSeconds,
            key: playerToastKey(event.disconnectedPlayer),
          },
        );
        break;
      case "gameResumed":
        retryRefusedPreviews();
        setOpponentDisconnected(false);
        // Clear per-player disconnect toasts only. Generic toasts (errors,
        // connection warnings) are independent of the pause/resume cycle.
        useMultiplayerStore.getState().clearPlayerToasts();
        break;
      case "playerEliminated":
        // Store-level side effects (isSpectator, toast) already handled in ws-adapter
        break;
      case "spectatorJoined":
        useMultiplayerStore.setState((s) => ({
          spectators: s.spectators.includes(event.name)
            ? s.spectators
            : [...s.spectators, event.name],
        }));
        break;
      case "operationFailed":
        useMultiplayerStore.getState().showToast(event.message);
        break;
      case "error":
        // Also the terminal surface for a native AI driver fault (the adapter
        // emits `aiDriverFault`, then this `error`): the game cannot continue.
        useMultiplayerStore.getState().showToast(event.message);
        // Native failures have no retry episode to publish the persistent banner.
        if (!isOnlineMode && !isGameOver()) {
          setReconnectState({ status: "failed" });
        }
        break;
      case "deckRejected":
        navigate("/multiplayer", {
          state: {
            deckRejected: true,
            reason: event.reason,
            joinCode,
            // Carry the origin back: the retry must re-join the same server,
            // not whichever one this client hosts on.
            server: serverParam,
          },
        });
        break;
    }
  }, [gameId, navigate, joinCode, serverParam, isOnlineMode, mode, t, handleTakebackEvent, markGameOver, isGameOver]);

  const handleP2PEvent = useCallback((event: P2PAdapterEvent) => {
    switch (event.type) {
      case "takebackRequested":
      case "takebackResolved":
      case "requestRejected":
        handleTakebackEvent(event);
        break;
      case "bootstrapDelivered":
        setPendingTakeback(null);
        break;
      case "roomCreated": {
        setHostGameCode(event.roomCode);
        const effectivePlayerCount = playerCount ?? formatConfig?.max_players ?? 2;
        const slots: PlayerSlot[] = [
          {
            playerId: 0,
            name: useMultiplayerStore.getState().displayName || "Host",
            kind: { type: "HostHuman" },
          },
          ...Array.from({ length: effectivePlayerCount - 1 }, (_, i) => ({
            playerId: i + 1,
            name: "",
            kind: { type: "WaitingHuman" as const },
          })),
        ];
        useMultiplayerStore.setState({
          hostGameCode: event.roomCode,
          hostingStatus: "waiting",
          hostSession: formatConfig
            ? {
                formatConfig,
                timerSeconds: null,
                matchType: matchConfig?.match_type === "Bo3" ? "Bo3" : "Bo1",
              }
            : null,
          playerSlots: slots,
        });
        break;
      }
      case "waitingForGuest":
        setWaitingForOpponent(true);
        break;
      case "guestConnected":
        break;
      case "roomFull":
        useMultiplayerStore.getState().showToast(t("gamePage.toasts.roomFull"));
        break;
      case "opponentDisconnected":
        setOpponentDisconnected(true);
        break;
      case "opponentDisconnectedWithChoice":
        setDisconnectChoice({
          playerId: event.playerId,
          gracePeriodMs: event.gracePeriodMs,
        });
        setPauseReason(
          t("gamePage.toasts.playerDisconnected", { name: getPlayerDisplayName(event.playerId) }),
        );
        break;
      case "playerReconnected":
        // Dismiss the disconnect modal if it was waiting on this player.
        setDisconnectChoice((cur) => (cur?.playerId === event.playerId ? null : cur));
        break;
      case "gamePaused":
        setPauseReason(event.reason);
        break;
      case "gameResumed":
        // The authority refused interaction previews while play was paused; ask again.
        retryRefusedPreviews();
        setPauseReason(null);
        setDisconnectChoice(null);
        setOpponentDisconnected(false);
        break;
      case "playerKicked":
        // If this was the player whose disconnect was prompting the dialog,
        // dismiss it now that they're conceded.
        setDisconnectChoice((cur) => (cur?.playerId === event.playerId ? null : cur));
        break;
      case "lobbyProgress": {
        const { setLobbyProgress } = useGameStore.getState();
        setLobbyProgress({ joined: event.joined, total: event.total });
        // When all seats arrive, clear lobby UI — game_setup is about to fire.
        if (event.joined >= event.total) {
          setLobbyProgress(null);
          setWaitingForOpponent(false);
          useMultiplayerStore.setState({
            hostGameCode: null,
            hostingStatus: "idle",
          });
        }
        break;
      }
      case "playerConceded":
        // Treat conceded players the same as kicked for dialog dismissal.
        setDisconnectChoice((cur) => (cur?.playerId === event.playerId ? null : cur));
        break;
      case "playerIdentity":
        setReconnectState({ status: "idle" });
        useMultiplayerStore.getState().clearToast();
        break;
      case "reconnecting":
        setReconnectState({
          status: "reconnecting",
          attempt: event.attempt,
          maxAttempts: 0,
        });
        useMultiplayerStore.getState().showToast(
          t("gamePage.toasts.hostReconnecting", { attempt: event.attempt }),
        );
        break;
      case "reconnectFailed":
        if (!isGameOver()) {
          setReconnectState({ status: "failed" });
        }
        break;
      case "playerSlotsUpdated":
        useMultiplayerStore.setState({ playerSlots: event.slots });
        break;
      case "gameOver":
        markGameOver();
        clearPromptOverlayState({ keepPresentation: true });
        if (gameId) clearGame(gameId);
        useGameStore.setState({
          waitingFor: { type: "GameOver", data: { winner: event.winner } },
        });
        break;
      case "terminalResult":
        markGameOver();
        clearPromptOverlayState({ keepPresentation: true });
        // Display is independent of native guest convergence. The provider /
        // adapter owns deletion after durable cleanup ownership is established.
        setTerminalReason(event.result.display.reason);
        presentTerminalResult(event.result.display.winner);
        break;
      case "terminalUnavailable":
        useMultiplayerStore.getState().showToast(event.message);
        break;
      case "deckRejected":
        navigate("/multiplayer", {
          state: {
            deckRejected: true,
            reason: event.reason,
            format: event.format,
            joinCode,
          },
        });
        break;
      case "operationFailed":
        useMultiplayerStore.getState().showToast(event.message);
        break;
      case "error":
        useMultiplayerStore.getState().showToast(event.message);
        if (!isGameOver()) {
          setReconnectState({ status: "failed" });
        }
        break;
      case "hostingFailed": {
        // Pre-game setup failure — distinct from `error` (catch-all for
        // connection drops mid-game) because we haven't entered a game
        // yet and `setReconnectState` would be semantically wrong (no
        // connection to reconnect). Show the user what happened and
        // send them back to the menu; the Resume button remains because
        // `clearP2PHostSession` was NOT called — the persisted state is
        // still valid, the signaling server just needs a moment.
        //
        // `HOSTING_FAILURE_MESSAGE_KEYS` is typed as `Record<ReasonUnion, string>`
        // so adding a new `reason` to the P2PAdapterEvent union without
        // adding a key here is a compile error.
        useMultiplayerStore
          .getState()
          .showToast(t(HOSTING_FAILURE_MESSAGE_KEYS[event.reason]));
        navigate("/");
        break;
      }
    }
  }, [navigate, formatConfig, matchConfig, playerCount, gameId, joinCode, t, handleTakebackEvent, markGameOver, isGameOver]);

  const handleReady = useCallback(() => {
    setWaitingForOpponent(false);
  }, []);

  const handleNoDeck = useCallback((reason?: string, bracketViolation?: boolean) => {
    if (sourceParam === "draft" && draftIdParam) {
      navigate("/draft/quick?resume=1", {
        state: { draftStartError: reason ?? null, draftId: draftIdParam },
      });
      return;
    }
    if (reason) {
      // cEDH bracket lock: surface as a blocking modal rather than navigating
      // away, so the user can read the explanation before going back to setup.
      // Match by the typed flag from GameProvider — not by string substring —
      // so a reformatted error message can never silently break this modal.
      if (bracketViolation) {
        setBracketViolationError(reason);
        return;
      }
      navigate("/setup", { state: { setupError: reason } });
      return;
    }
    navigate("/");
  }, [navigate, sourceParam, draftIdParam]);

  const handleCardDataMissing = useCallback(() => {
    setShowCardDataMissing(true);
  }, []);

  const [resumeResetReason, setResumeResetReason] = useState<string | null>(null);
  const handleResumeReset = useCallback((reason: string) => {
    setResumeResetReason(reason);
  }, []);

  const routesWsEvents = mode === "ai" || mode === "online" || mode === "spectate";
  const routesP2PEvents = mode === "p2p-host" || mode === "p2p-join" || mode === "draft-match";

  // A native seat's draft match whose socket closed shows the connection-loss
  // screen, unless the game is already over; its exit is the native route's
  // recovery. The store owns the loss, scoped to the seat's installed match.
  const nativeMatchLost = useMultiplayerDraftStore((s) => mode === "draft-match"
    && s.nativeMatchSeat !== null
    && s.nativeMatchSeat.gameId === gameId
    && s.nativeMatchSeat.connection === "lost");
  const gameOver = useGameStore((s) => s.waitingFor?.type === "GameOver");
  const showsNativeMatchLoss = nativeMatchLost && !gameOver;

  if (!gameId) return null;

  return (
    <GameProvider
      gameId={gameId}
      mode={mode}
      difficulty={difficulty}
      joinCode={joinCode || undefined}
      formatConfig={formatConfig}
      playerCount={playerCount}
      matchConfig={matchConfig}
      firstPlayer={firstPlayer}
      useBroker={useBroker}
      roomName={roomNameParam ?? undefined}
      source={sourceParam}
      draftId={draftIdParam}
      serverUrl={serverParam}
      pile={pileParam}
      launchDeck={location.state?.launchDeck}
      launchAiSeats={location.state?.aiSeats}
      freshAiLaunch={navigationType === "PUSH" && locationState?.freshAiGameId === gameId}
      onWsEvent={routesWsEvents ? handleWsEvent : undefined}
      onWatchFailed={() => navigate("/multiplayer", { replace: true })}
      onP2PEvent={routesP2PEvents ? handleP2PEvent : undefined}
      onReady={
        mode === "online" || mode === "spectate" || mode === "p2p-host" || mode === "p2p-join"
          ? handleReady
          : undefined
      }
      onCardDataMissing={handleCardDataMissing}
      onNoDeck={handleNoDeck}
      onDraftMatchReturn={({ cleanup, destinationVisit }) => navigate(DRAFT_POD_PATH, {
        state: { draftRoomCleanup: cleanup, draftDestinationVisit: destinationVisit },
      })}
      onResumeReset={handleResumeReset}
    >
      <GamePageContent
        gameId={gameId}
        mode={rawMode}
        seatMode={mode}
        isOnlineMode={isOnlineMode}
        receivesAdapterEvents={routesWsEvents || routesP2PEvents}
        hostGameCode={hostGameCode}
        waitingForOpponent={waitingForOpponent}
        opponentDisconnected={opponentDisconnected}
        reconnectState={showsNativeMatchLoss ? NATIVE_MATCH_LOST : reconnectState}
        connectionLostExit={nativeMatchLost ? "draftSeat" : "menu"}
        showCardDataMissing={showCardDataMissing}
        onDismissCardDataMissing={() => setShowCardDataMissing(false)}
        resumeResetReason={resumeResetReason}
        onDismissResumeReset={() => setResumeResetReason(null)}
        showConcedeDialog={showConcedeDialog}
        onShowConcedeDialog={() => setShowConcedeDialog(true)}
        onHideConcedeDialog={() => setShowConcedeDialog(false)}
        receivedEmote={receivedEmote}
        timerRemaining={timerRemaining}
        gameStartedAt={gameStartedAt}
        terminalReason={terminalReason}
        pendingTakeback={pendingTakeback}
        onCloseTakebackDialog={() => setPendingTakeback(null)}
        disconnectChoice={disconnectChoice}
        onDismissDisconnectChoice={() => setDisconnectChoice(null)}
        pauseReason={pauseReason}
        isP2PHost={mode === "p2p-host"}
        bracketViolationError={bracketViolationError}
        onDismissBracketViolation={() => {
          setBracketViolationError(null);
          navigate("/setup");
        }}
      />
    </GameProvider>
  );
}

/** The connection-loss screen a native seat's lost draft match shows. */
const NATIVE_MATCH_LOST: { status: "failed" } = { status: "failed" };

/** Where the connection-loss banner leads: the menu, or the native route's recovery of the draft seat. */
type ConnectionLostExit = "menu" | "draftSeat";

function connectionLostExitLink(exit: ConnectionLostExit): {
  to: string;
  label: "gamePage.actions.returnToMenu" | "gamePage.gameOver.backToDraft";
} {
  switch (exit) {
    case "menu":
      return { to: "/", label: "gamePage.actions.returnToMenu" };
    case "draftSeat":
      return { to: "/draft-pod?entry=native", label: "gamePage.gameOver.backToDraft" };
    default:
      return assertNever(exit);
  }
}

interface GamePageContentProps {
  gameId: string;
  mode: string | null;
  /** The normalized mode, for seat derivation a raw route mode cannot answer. */
  seatMode: GamePageMode;
  isOnlineMode: boolean;
  /** Whether this page routes its adapter's events to a handler. */
  receivesAdapterEvents: boolean;
  hostGameCode: string | null;
  waitingForOpponent: boolean;
  opponentDisconnected: boolean;
  reconnectState:
    | { status: "idle" }
    | { status: "reconnecting"; attempt: number; maxAttempts: number }
    | { status: "failed" };
  /** Where the connection-loss banner leads: the menu, or a native seat's recovery. */
  connectionLostExit: ConnectionLostExit;
  showCardDataMissing: boolean;
  onDismissCardDataMissing: () => void;
  resumeResetReason: string | null;
  onDismissResumeReset: () => void;
  showConcedeDialog: boolean;
  onShowConcedeDialog: () => void;
  onHideConcedeDialog: () => void;
  receivedEmote: string | null;
  timerRemaining: Record<number, number>;
  gameStartedAt: number | null;
  terminalReason: string | null;
  pendingTakeback: { requester: number; requesterName: string; voters: number[] } | null;
  onCloseTakebackDialog: () => void;
  // 3-4p P2P additions
  disconnectChoice: { playerId: number; gracePeriodMs: number } | null;
  onDismissDisconnectChoice: () => void;
  pauseReason: string | null;
  isP2PHost: boolean;
  /** Set when the engine rejected game init because a deck is not declared cEDH at a cEDH table. */
  bracketViolationError: string | null;
  /** Navigate back to setup and clear the bracket-violation modal. */
  onDismissBracketViolation: () => void;
}

/** The slim bar's narrowest arrangement that still shows every control, in HUD px. */
const MIN_BAR_BESIDE_RAIL_PX = 265;

/** What the narrow rail must not grow over: the player's cards and piles. The commander in the rail's home is part of the rail, not the board. */
function railSurfaceSelector(playerId: number): string {
  const area = `[data-testid="player-area-${playerId}"]`;
  return `${area} [data-permanent-card], ${area} [data-zone-summary], ` +
    `[data-command-dock="player"] [data-object-id]:not([data-commander-home] *), ` +
    `[data-command-dock="player"] button:not([data-commander-home] *)`;
}

/**
 * The largest scale at which the docked rail's controls stay off the player's own battlefield.
 * The rail grows up and left from its bottom-right corner, so a control meets a card only once
 * the scale carries it past both the card's right and bottom edges. Measured from the rail's
 * docked position: dragging it does not change its size.
 */
function railScaleClearingBoard(rail: HTMLElement, playerId: number): number {
  const box = rail.getBoundingClientRect();
  if (!rail.offsetWidth || !box.width) return Infinity;
  const scale = box.width / rail.offsetWidth;
  const { transform } = getComputedStyle(rail);
  const { e, f } = new DOMMatrixReadOnly(transform === "none" ? undefined : transform);
  const bottom = box.bottom - f;
  const right = box.right - e;
  // The offer list stands for its buttons: scrolled-out offers are not on screen. The status line
  // and the panel's own box reach further than the buttons do.
  const controls = Array.from(
    rail.querySelectorAll("[data-mobile-action-right] button:not(.corner-action-offers button), [data-mobile-action-right] .corner-action-offers, " +
      "[data-mobile-action-right] .corner-action-panel, [data-mobile-action-right] [data-testid='turn-status-line'], " +
      // The commander's home grows with the rail too.
      "[data-commander-home] > *"),
    (control) => control.getBoundingClientRect(),
  )
    .filter((control) => control.height > 0)
    .map((control) => ({ x: (box.right - control.left) / scale, y: (box.bottom - control.top) / scale }));
  const surfaces = Array.from(
    document.querySelectorAll(railSurfaceSelector(playerId)),
    (surface) => surface.getBoundingClientRect(),
  ).filter((surface) => surface.height > 0);
  let cap = Infinity;
  for (const surface of surfaces) {
    for (const control of controls) {
      cap = Math.min(cap, Math.max((right - surface.right) / control.x, (bottom - surface.bottom) / control.y));
    }
  }
  return Math.floor(cap * 100) / 100;
}

function GamePageContent({
  gameId,
  mode,
  seatMode,
  isOnlineMode,
  receivesAdapterEvents,
  hostGameCode,
  waitingForOpponent: _waitingForOpponent,
  opponentDisconnected,
  reconnectState,
  connectionLostExit,
  showCardDataMissing,
  onDismissCardDataMissing,
  resumeResetReason,
  onDismissResumeReset,
  showConcedeDialog,
  onShowConcedeDialog,
  onHideConcedeDialog,
  receivedEmote,
  timerRemaining,
  gameStartedAt,
  terminalReason,
  pendingTakeback,
  onCloseTakebackDialog,
  disconnectChoice,
  onDismissDisconnectChoice,
  pauseReason,
  isP2PHost,
  bracketViolationError,
  onDismissBracketViolation,
}: GamePageContentProps) {
  const { t } = useTranslation("game");
  const navigate = useNavigate();
  const containerRef = useRef<HTMLDivElement>(null);
  // The body portal below spans the window; the board column is narrower when
  // the game log docks beside it. Board cues centre on the column through the
  // edges published on this wrapper (`game-board-x`, `game-board-center-x`).
  const overlayRootRef = useRef<HTMLDivElement>(null);
  usePublishBoardInsets(containerRef, overlayRootRef);
  // The board paints its table wash into this background layer, behind the
  // hand row and every rail, instead of inside the battlefield row (which
  // stacks above the hand). A callback ref re-renders once when it mounts.
  const [tableWashHost, setTableWashHost] = useState<HTMLDivElement | null>(null);

  const waitingFor = useGameStore((s) => s.waitingFor);
  const gameOver = waitingFor?.type === "GameOver";
  // The results wait for the board to finish telling how the game ended: an online, P2P or native game delivers its end
  // straight to the store while the lethal update's steps are still playing. The screen mounts at once all the same, so
  // the draft result is recorded even if the page is left before the steps finish.
  const endingPresented = useAnimationStore((s) => !s.isPlaying);
  const lobbyProgress = useGameStore((s) => s.lobbyProgress);
  const dispatch = useGameDispatch();
  const isMobile = useIsMobile();
  // The docked slim bar draws on anything wider than a phone (tablets held
  // upright included). Phones, either way up, keep the stacked HUD in the board.
  const slimBar = useIsSlimBar();
  const isCompactHeight = useIsCompactHeight();
  // The query the rail strip's CSS reads (`max-lg:landscape`), so the copy that shows is the one with the tick.
  const railStripShown = useMediaQuery("(width < 64rem) and (orientation: landscape)");
  const cardCarried = useUiStore((s) => s.isDragging || s.cardCarrySettleOwners.size > 0);
  useGameViewportLock();
  const focusedGridTemplateRows = useResolvedGridRows(HAND_BAND_FLOOR, slimBar);
  const splitGridTemplateRows = useResolvedSplitGridRows(HAND_BAND_FLOOR, slimBar);
  useHandBandFloor(slimBar);
  useBandCentring(slimBar);
  useUndoClearOfFan(slimBar);
  const gameState = useGameStore((s) => s.gameState);
  const isBestOfThree = gameState?.match_config?.match_type === "Bo3";
  const draftMatchPairing = useMultiplayerDraftStore((s) => s.matchPairing);
  const submitIntergameCommand = useMultiplayerDraftStore((s) => s.submitIntergameCommand);
  const objects = useGameStore((s) => s.gameState?.objects);
  const turnNumber = useGameStore((s) => s.gameState?.turn_number);
  // Store `waitingFor`, not `gameState.waiting_for`: only the store's own field is
  // committed atomically with the waiting state.
  const engineWaitingFor = useGameStore((s) => s.waitingFor);
  const deckPools = useGameStore((s) => s.gameState?.deck_pools);
  const stackLength = useGameStore((s) => s.gameState?.stack?.length ?? 0);
  const isSandboxGame = useGameStore(
    (s) => s.gameState?.format_config?.allow_debug_actions === true,
  );

  // CR 103.1: present the starting-player d20 contest once on game load. The
  // store holds it as pure data; this presentation-layer effect drives the dice
  // overlay with the engine's authoritative winner and clears the carrier. The
  // identity-ref latch makes the consume idempotent under React StrictMode's
  // double-invoke and after the clear (the re-run sees `null`).
  const startingContest = useGameStore((s) => s.startingContest);
  const consumedContestRef = useRef<typeof startingContest>(null);
  useEffect(() => {
    if (!startingContest || consumedContestRef.current === startingContest) return;
    consumedContestRef.current = startingContest;
    flashStartingPlayerContest(startingContest.events);
    useGameStore.getState().clearStartingContest();
  }, [startingContest]);
  // CR 103.1 before CR 103.5: the starting-player contest must finish before the
  // mulligan UI appears (the roll-off precedes drawing opening hands). True from `initGame` setting the carrier through the
  // dice overlay's full life — the store hands `startingContest` off to
  // `uiStore.diceRoll` atomically, so there's no gap. Degrades to `false`
  // immediately for instant speed and explicit play/draw (no contest).
  const startingContestDiceActive = useUiStore(
    (s) => s.diceRoll?.context === "startingPlayer",
  );
  const startingContestActive = startingContest !== null || startingContestDiceActive;
  const [showAiHand, setShowAiHand] = useState(false);
  const [showDebugBounds, setShowDebugBounds] = useState(false);
  const [viewingZone, setViewingZone] = useState<{
    zone: "graveyard" | "exile" | "library";
    playerId: number;
  } | null>(null);
  const [preferencesOpen, setPreferencesOpen] = useState<
    null | { tab?: SettingsTabId; highlight?: SettingsHighlight }
  >(null);
  const gameMenuTriggerRef = useRef<HTMLButtonElement>(null);
  const preferencesReturnFocusRef = useRef<HTMLElement | SVGElement | null>(null);
  const zoneViewerReturnFocusRef = useRef<HTMLElement | SVGElement | null>(null);
  const resolvedZoneViewerReturnFocusRef = useMemo<
    RefObject<HTMLElement | SVGElement | null>
  >(
    () => ({
      get current() {
        const exactLauncher = zoneViewerReturnFocusRef.current;
        // A manually opened pile is the most precise return target, but the
        // final card can leave that pile while the viewer is open. Resolve at
        // restoration time so the persistent game-menu trigger remains a
        // connected fallback instead of allowing focus to fall to <body>.
        return isFocusTargetAvailable(exactLauncher)
          ? exactLauncher
          : gameMenuTriggerRef.current;
      },
    }),
    [],
  );
  const openPreferences = useCallback(
    (request: { tab?: SettingsTabId; highlight?: SettingsHighlight } = {}) => {
      // Toast and context-menu launchers unmount as settings opens. Hand focus
      // to the persistent game-menu button first, and make that same durable
      // element the modal's explicit restoration target.
      const returnTarget = gameMenuTriggerRef.current;
      preferencesReturnFocusRef.current = returnTarget;
      returnTarget?.focus();
      setPreferencesOpen(request);
    },
    [],
  );
  const [boardContextMenu, setBoardContextMenu] = useState<{ x: number; y: number } | null>(null);

  const playerId = usePlayerId();
  const perspectivePlayerId = usePerspectivePlayerId();
  const isSpectatorMode = useSpectatorMode();
  // Card-report picker is valid in a live, participating game (never spectate).
  const canReportCard = gameState != null && !isSpectatorMode;
  const canActForWaitingState = useCanActForWaitingState();
  // `usePlayerId()` answers seat 0 for a watcher, so the pre-game and between-games prompts
  // need this too. Not `useSpectatorMode()`: a knocked-out player still has their own.
  const watching = mode === "spectate";
  const boardChoiceLayerActive = useMemo(() => {
    const choice = getBoardChoiceView(waitingFor, objects, gameState?.allows_cancel_cast);
    return canActForWaitingState && choice != null;
  }, [canActForWaitingState, gameState?.allows_cancel_cast, objects, waitingFor]);
  // Publish the overlay flag for card surfaces outside this subtree (the
  // command-zone rail and the hand fan's wings) so an already-active drag can
  // refuse its release behind the overlay.
  const setBoardChoiceLayerActive = useUiStore((s) => s.setBoardChoiceLayerActive);
  useEffect(() => {
    setBoardChoiceLayerActive(boardChoiceLayerActive);
    return () => setBoardChoiceLayerActive(false);
  }, [boardChoiceLayerActive, setBoardChoiceLayerActive]);
  const helpSheetOpen = useUiStore((s) => s.helpSheetOpen);
  // While the layout is being edited the commander in the rail's home is part of what the
  // player grabs to move the rail, so its own card gesture stands down.
  const flexEditMode = useUiStore((s) => s.flexEditMode);
  const setHelpSheetOpen = useUiStore((s) => s.setHelpSheetOpen);
  const dismissedFlowHelpNudge = usePreferencesStore((s) => s.dismissedFlowHelpNudge);
  const dismissedSandboxToolsNudge = usePreferencesStore((s) => s.dismissedSandboxToolsNudge);
  const dismissedReportCardNudge = usePreferencesStore((s) => s.dismissedReportCardNudge);
  const cardReportDialogOpen = useUiStore((s) => s.cardReportDialogOpen);
  const multiplayerBoardLayout = usePreferencesStore((s) => s.multiplayerBoardLayout);
  const setMultiplayerBoardLayout = usePreferencesStore((s) => s.setMultiplayerBoardLayout);
  const multiplayerSplitLayoutNudgeDismissed = usePreferencesStore(
    (s) => s.multiplayerSplitLayoutNudgeDismissed,
  );
  const setMultiplayerSplitLayoutNudgeDismissed = usePreferencesStore(
    (s) => s.setMultiplayerSplitLayoutNudgeDismissed,
  );
  const debugPanelOpen = useUiStore((s) => s.debugPanelOpen);
  const debugClickModeButtonVisible = useUiStore((s) => s.debugClickModeButtonVisible);
  const debugInteractionMode = useUiStore((s) => s.debugInteractionMode);
  const toggleDebugInteractionMode = useUiStore((s) => s.toggleDebugInteractionMode);
  const logPanelOpen = useUiStore((s) => s.logPanelOpen);
  const toggleDebugClickModeButtonVisible = useUiStore(
    (s) => s.toggleDebugClickModeButtonVisible,
  );
  const opponentDisplayName = useMultiplayerStore((s) => s.opponentDisplayName);
  const stateWithheld = useMultiplayerStore((s) => s.stateWithheld);
  const adapter = useGameStore((s) => s.adapter);
  const aiDecisionCaptureEnabled = useUiStore((s) => s.aiDecisionCaptureEnabled);
  const setAiDecisionCaptureEnabled = useUiStore((s) => s.setAiDecisionCaptureEnabled);
  const [aiDecisionReceipt, setAiDecisionReceipt] = useState<AiDecisionDiagnosticReceipt | null>(null);
  // GamePage owns the only local diagnostic subscription. Adapter events remain
  // gameplay-only so no receipt can enter P2P/server state or wire traffic.
  useEffect(() => {
    setAiDecisionReceipt(null);
    if (!supportsAiDecisionDiagnostics(adapter)) {
      return;
    }
    adapter.setAiDecisionDiagnosticsEnabled(aiDecisionCaptureEnabled);
    if (!aiDecisionCaptureEnabled) {
      return;
    }
    const unsubscribe = adapter.subscribeAiDecisionDiagnostics(setAiDecisionReceipt);
    return () => {
      unsubscribe();
      adapter.setAiDecisionDiagnosticsEnabled(false);
    };
  }, [adapter, aiDecisionCaptureEnabled]);
  useDebugHandReveal(showAiHand);
  // The AUTHORITATIVE game mode. The URL-derived `mode` prop structurally
  // cannot contain `native-ai` (desktop solo arrives as `rawMode === "ai"`), so
  // it cannot answer "is anyone else at this table?".
  const storeGameMode = useGameStore((s) => s.gameMode);
  const focusedOpponent = useUiStore((s) => s.focusedOpponent);
  const opponents = useMemo(() => {
    return getOpponentIds(gameState, perspectivePlayerId);
  }, [gameState, perspectivePlayerId]);
  const activeOpponentId =
    resolveFocusedOpponent(focusedOpponent, opponents) ?? opponents[0] ?? null;
  const seatCount = getSeatCount(gameState);
  const resolvedMultiplayerBoardLayout = resolveMultiplayerBoardLayout(
    multiplayerBoardLayout,
    seatCount,
    isMobile,
  );
  const untapForcedSplit =
    seatCount > 2 &&
    canActForWaitingState &&
    getBoardChoiceView(waitingFor, objects, gameState?.allows_cancel_cast)?.intent === "untap";
  const effectiveMultiplayerBoardLayout = untapForcedSplit
    ? "split"
    : resolvedMultiplayerBoardLayout;
  const splitBoardActive = isSplitBoardActive(effectiveMultiplayerBoardLayout, seatCount);
  const renderFocusedOpponentTopRow = shouldRenderFocusedOpponentTopRow(
    effectiveMultiplayerBoardLayout,
    seatCount,
  );
  // The focused opponent's command dock sits under their piles wherever the top
  // row renders and the page has room for it (the slim bar's layouts); a window below `lg`
  // or a short one keeps it in the opponent's middle row. So does a saved Customize Layout
  // offset on the opponent's piles or HUD: the clearances below are held at the places the
  // layout puts them, and do not follow a moved one.
  // In an Archenemy game the scheme panel holds that corner of the board, so the dock stays inline too.
  // It is the dock of one seat, so the board hands the seat's own area the same id: a seat the
  // page did not draw (the eliminated opponent of a finished 1v1) keeps drawing its own dock.
  const opponentAnchorsHome = usePreferencesStore((s) =>
    [s.flexLayout.widgets.opponentPiles, s.flexLayout.opponentHudByTableSize[seatCount === 2 ? "oneVsOne" : "multiplayer"]]
      .every((offset) => !offset || (offset.dx === 0 && offset.dy === 0)));
  // And where the seat strip cannot give up the dock's width (many seats on a narrow board).
  // The key is everything the dock is drawn from, so a narrower dock gets another look.
  // `showOwnerPrintings` splits or groups the emblem chips; `language` sets the labels' widths.
  const dockPreferences = usePreferencesStore((s) =>
    [s.commandZoneDisplay, s.cardSize, s.battlefieldCardDisplay, s.showOwnerPrintings, s.language].join());
  const stripRoom = useStripRoom([
    activeOpponentId, seatCount, gameState?.eliminated_players?.length, effectiveMultiplayerBoardLayout, slimBar,
    dockPreferences, gameState?.command_zone?.join(), gameState?.commander_damage?.map((entry) => entry.damage).join(),
  ].join(":"));
  const opponentDockPlayerId =
    renderFocusedOpponentTopRow && slimBar && opponentAnchorsHome && !gameState?.derived?.archenemy && stripRoom.fits
      ? activeOpponentId : null;
  // Its measured width is what the board holds back for it, as right padding on the seat strip and
  // on the opponent's rows the dock reaches; their own command cell is left empty.
  const [opponentDockHost, setOpponentDockHost] = useState<HTMLElement | null>(null);
  const opponentDockBox = useMeasuredChild(opponentDockHost, `${opponentDockPlayerId}:${stripRoom.at}`);
  const opponentDockDrawn = opponentDockPlayerId != null && opponentDockBox.w > 0;
  // A dock taller than what is left of the opponent's half (many commander-damage badges, a short
  // window) scrolls inside that room, where `main`'s dock sat, instead of running off the board.
  // The half's height does not follow its cards, so an empty board does not squeeze the dock.
  const opponentDockRoom = useDockRoom(opponentDockHost, `[data-play-surface="${opponentDockPlayerId}"]`, opponentDockPlayerId);
  // The width the strip will be asked for, scrollbar included.
  stripRoom.noteDockWidth(opponentDockBox.w > 0 ? opponentDockBox.w + (opponentDockRoom?.scrollbar ?? 0) : 0);
  // Its creature row lies under the bottom of a tall dock; only then does that row give up the width too.
  const opponentDockReachesCreatures = useReachesRow(opponentDockHost, `[data-play-surface="${opponentDockPlayerId}"] [data-creature-row]`, opponentDockPlayerId);
  // One object until the measurements change: the board is memoized.
  const commandReserve = useMemo(() => ({
    ...opponentDockBox,
    w: opponentDockBox.w + (opponentDockRoom?.scrollbar ?? 0),
    reachesCreatures: opponentDockReachesCreatures,
  }), [opponentDockBox, opponentDockRoom?.scrollbar, opponentDockReachesCreatures]);
  const handleToggleMultiplayerBoardLayout = useCallback(() => {
    setMultiplayerBoardLayout(
      resolvedMultiplayerBoardLayout === "split" ? "focused" : "split",
    );
  }, [resolvedMultiplayerBoardLayout, setMultiplayerBoardLayout]);
  const handleTryMultiplayerSplitLayout = useCallback(() => {
    setMultiplayerBoardLayout("split");
  }, [setMultiplayerBoardLayout]);
  const handleDismissMultiplayerSplitLayoutNudge = useCallback(() => {
    setMultiplayerSplitLayoutNudgeDismissed(true);
  }, [setMultiplayerSplitLayoutNudgeDismissed]);
  const showMultiplayerSplitLayoutNudge =
    seatCount > 2 &&
    !isMobile &&
    multiplayerBoardLayout === "focused" &&
    !untapForcedSplit &&
    !multiplayerSplitLayoutNudgeDismissed;
  const gridTemplateRows = splitBoardActive ? splitGridTemplateRows : focusedGridTemplateRows;
  // The table wash is painted in the battlefield row's box and starts at the
  // screen's bottom: publish the room between that row and the grid's bottom.
  // Neither element changes size when the board layout is reset (the rows
  // move, keeping their heights), so a change of the resolved rows measures
  // again too.
  useEffect(() => {
    const host = tableWashHost;
    const grid = host?.parentElement;
    if (!host || !grid) return;
    const publish = () => {
      const hostBox = host.getBoundingClientRect();
      const scale = host.offsetHeight > 0 ? hostBox.height / host.offsetHeight : 1;
      const below = Math.max(0, grid.getBoundingClientRect().bottom - hostBox.bottom) / (scale || 1);
      host.style.setProperty("--wash-below", `${below}px`);
    };
    publish();
    const observer = new ResizeObserver(publish);
    observer.observe(host);
    observer.observe(grid);
    window.addEventListener("resize", publish);
    return () => {
      observer.disconnect();
      window.removeEventListener("resize", publish);
    };
  }, [tableWashHost, gridTemplateRows]);
  const handleKickPlayer = useCallback((pid: number) => {
    const adapter = useGameStore.getState().adapter as
      | { kickPlayer?: (pid: number) => Promise<void> }
      | null;
    void adapter?.kickPlayer?.(pid);
  }, []);
  const handleResumeP2P = useCallback(() => {
    if (adapter instanceof P2PHostAdapter) adapter.requestResume();
  }, [adapter]);

  // Memoize the HUD elements passed to GameBoard. GameBoard is wrapped in
  // React.memo, which shallow-compares props; without stable element
  // references these inline JSX nodes would be new on every GamePageContent
  // render, defeating the memo. Stable refs let GameBoard skip re-rendering
  // when GamePageContent re-renders for reasons that don't touch these props.
  const oppHud = useMemo(
    () => (
      <OpponentHud
        opponentName={isOnlineMode ? opponentDisplayName : undefined}
        splitOverview={splitBoardActive}
        onKickPlayer={isP2PHost ? handleKickPlayer : undefined}
      />
    ),
    [handleKickPlayer, isOnlineMode, opponentDisplayName, isP2PHost, splitBoardActive],
  );
  // At every size, unlike the desktop hand reserve: the column clips, so a rail outside it takes focus unseen.
  const { limits: railDragBounds, fitScale: railFitScale } = useRailDragBounds(!isSpectatorMode);
  // Use the mounted bottom HUD for overlay geometry, not the acting seat:
  // controlling another player's turn puts that player's plate here.
  const [playerHudElement, setPlayerHudElement] = useState<HTMLDivElement | null>(null);
  const [sideControlsHost, setSideControlsHost] = useState<HTMLDivElement | null>(null);
  // With the slim bar the action rail stops growing where the bar beside it
  // would no longer hold its controls; the saved scale is left alone.
  const [railMaxScale, setRailMaxScale] = useState(Infinity);
  // The one drawn cap the rail, its status row and the HUD's docked buttons share:
  // the layout's own cap and the largest scale whose content still fits the board.
  const drawnRailScale = Math.min(railMaxScale, railFitScale);
  const playerHud = useMemo(
    () => <PlayerHud ref={setPlayerHudElement} sideControlsHost={sideControlsHost} railMaxScale={drawnRailScale} />,
    [sideControlsHost, drawnRailScale],
  );

  useAudioContext("battlefield");

  // Update battlefield music phase based on turn progression
  useEffect(() => {
    if (!turnNumber) return;
    const turn = turnNumber;
    const bp = audioManager.getPhaseBreakpoints();
    const phase = turn >= bp.late ? "late" : turn >= bp.mid ? "mid" : "early";
    audioManager.setBattlefieldPhase(phase);
  }, [turnNumber]);

  const handleConcede = useCallback(() => {
    if (adapter) {
      if (adapter instanceof WebSocketAdapter) {
        adapter.sendConcede();
      } else if ("sendConcede" in adapter && typeof adapter.sendConcede === "function") {
        void (adapter.sendConcede as () => void | Promise<void>)();
      }
    }
    onHideConcedeDialog();
  }, [adapter, onHideConcedeDialog]);

  const handleMatchConcede = useCallback(() => {
    if (supportsMatchConcede(adapter)) {
      adapter.sendMatchConcede();
    }
    onHideConcedeDialog();
  }, [adapter, onHideConcedeDialog]);

  const handleSendEmote = useCallback(
    (emote: string) => {
      if (adapter && adapter instanceof WebSocketAdapter) {
        adapter.sendEmote(emote);
      }
    },
    [adapter],
  );

  // GH #1507: "request takeback" — ask every other human player to approve
  // rolling the game back to before this player's last action.
  const handleRequestTakeback = useCallback(() => {
    if (supportsTakeback(adapter)) {
      adapter.sendRequestTakeback();
    }
  }, [adapter]);

  const handleRespondTakeback = useCallback(
    (approve: boolean) => {
      if (supportsTakeback(adapter)) {
        adapter.sendRespondTakeback(approve);
      }
      onCloseTakebackDialog();
    },
    [adapter, onCloseTakebackDialog],
  );

  const handleCancelTakeback = useCallback(() => {
    if (supportsTakeback(adapter)) {
      adapter.sendCancelTakeback();
    }
    onCloseTakebackDialog();
  }, [adapter, onCloseTakebackDialog]);

  // Issue #311 safety net: when the engine emits a WaitingFor variant the
  // frontend has no UI for, this handler is the user's escape hatch.
  // - Online: concede (server forfeits the seat, opponents see GameOver).
  // - AI / local: clear local state + navigate home (no opponent to notify).
  const handleUnhandledExit = useCallback(() => {
    if (isOnlineMode) {
      handleConcede();
      return;
    }
    clearPromptOverlayState();
    if (gameId) {
      void clearGame(gameId);
    }
    navigate("/");
  }, [isOnlineMode, gameId, handleConcede, navigate]);

  const sandboxToolsAvailable = mode === "ai" || mode === "local" || isSandboxGame;
  useKeyboardShortcuts({ sandboxToolsAvailable });

  // Priority-attention cues: one controller writes the store; each cue reads it.
  usePriorityAttentionController();
  usePriorityChime();
  usePriorityTabTitle();

  // Toggle debug layout bounds with Ctrl+Shift+D
  useEffect(() => {
    const handler = (e: KeyboardEvent) => {
      if (e.ctrlKey && e.shiftKey && e.key === "D") {
        e.preventDefault();
        setShowDebugBounds((v) => !v);
      }
    };
    window.addEventListener("keydown", handler);
    return () => window.removeEventListener("keydown", handler);
  }, []);

  useEffect(() => {
    const style = document.documentElement.style;
    const stop = observeViewportSize(() => {
      style.setProperty("--screen-scale", String(screenScale()));
    });
    return () => {
      stop();
      style.removeProperty("--screen-scale");
    };
  }, []);

  // Sync card size preference to CSS custom properties
  const cardSize = usePreferencesStore((s) => s.cardSize);
  // Keys BattlefieldBackground so a mode/seat change remounts it with a fresh
  // lock (see BattlefieldBackground) instead of resetting refs during render.
  const boardBackground = usePreferencesStore((s) => s.boardBackground);
  useEffect(() => {
    const root = document.documentElement;
    const scale = cardSize === "small" ? 0.8 : cardSize === "large" ? 1.25 : 1;
    root.style.setProperty("--card-size-scale", String(scale));
  }, [cardSize]);

  // Register dev-mode console helpers (tree-shaken in production)
  useEffect(() => {
    if (import.meta.env.DEV) {
      import("../dev/devTools.ts");
    }
  }, []);

  // Auto-open graveyard/exile viewer when the engine is waiting for an object
  // choice in that zone (e.g. SelectObjects for Reanimate / Regrowth), and
  // close it once that pile stops offering one.
  const legalActionsByObject = useGameStore((s) => s.legalActionsByObject);
  const choicePilesRef = useRef<ReadonlySet<string>>(new Set());
  useEffect(() => {
    if (!objects) {
      return;
    }

    // Collect distinct (zone, owner) groupings so we don't trap the user in one
    // graveyard when the effect can target either player's graveyard (e.g. Soul-Guide Lantern).
    const groups = new Set<string>();
    let firstHit: { zone: "graveyard" | "exile"; playerId: number } | null = null;
    const choiceIds = canActForWaitingState
      ? getWaitingForObjectChoiceIds(engineWaitingFor)
      : [];
    for (const objectId of choiceIds) {
      const obj = objects[objectId];
      if (!obj) continue;
      const pile = getZoneViewerPile(gameState, obj);
      if (!pile) continue;
      groups.add(`${pile.zone}:${pile.playerId}`);
      if (!firstHit) firstHit = pile;
    }
    // CR 702.66a: a graveyard also offers its cards while they can pay for a
    // spell with delve (Teval, Arbiter of Virtue casting Regrowth). That keeps an
    // open viewer open but does not open one, since the mana payment prompt it
    // would cover can be answered without it.
    const offeringPiles = new Set(groups);
    if (canActForWaitingState) {
      for (const objectId of Object.keys(legalActionsByObject)) {
        const obj = objects[objectId];
        if (!obj) continue;
        if (delveActionsForObject(engineWaitingFor, legalActionsByObject, obj).length === 0) continue;
        const pile = getZoneViewerPile(gameState, obj);
        if (pile) offeringPiles.add(`${pile.zone}:${pile.playerId}`);
      }
    }
    const previousPiles = choicePilesRef.current;
    choicePilesRef.current = offeringPiles;
    // The viewer paints above every prompt, so leaving it up after its choice is
    // answered hides the next step (e.g. the sacrifice cost that follows
    // Slimefoot and Squee's graveyard target). A pile that never offered a
    // choice is one the player is just browsing, and a viewer opened for
    // browsing stays open through prompts that do not auto-open a different
    // pile.
    setViewingZone((current) => {
      if (!current) return current;
      const key = `${current.zone}:${current.playerId}`;
      return previousPiles.has(key) && !offeringPiles.has(key) ? null : current;
    });
    // Only auto-open when there's a single zone+owner to open. Otherwise the
    // zone control glow prompts the user to pick.
    if (groups.size === 1 && firstHit) {
      zoneViewerReturnFocusRef.current = gameMenuTriggerRef.current;
      setViewingZone(firstHit);
    }
  }, [canActForWaitingState, engineWaitingFor, legalActionsByObject, objects, gameState]);

  const handleZoneViewerClose = useCallback(() => {
    setViewingZone(null);
  }, []);

  const prepareZoneViewerActionClose = useCallback(() => {
    // A cast/play action can remove the final card only after its asynchronous
    // engine dispatch resolves. Choose the durable launcher before the viewer
    // closes so focus never lands on a pile that disappears moments later.
    zoneViewerReturnFocusRef.current = gameMenuTriggerRef.current;
  }, []);

  const handleDeclareCompanion = useCallback(
    (choice: CompanionRevealChoice | null) => {
      dispatch({
        type: "DeclareCompanion",
        data: {
          choice: choice
            ? { type: "Reveal", data: choice }
            : { type: "Decline" },
        },
      });
    },
    [dispatch],
  );

  // CR 103.5 + 103.5b: `id` encodes the four branches of MulliganChoice.
  // "keep"           → MulliganChoice::Keep
  // "mulligan"       → MulliganChoice::Mulligan
  // "freeReveal"     → MulliganChoice::FreeReveal
  // "powder:<oid>"   → MulliganChoice::UseSerumPowder { object_id: <oid> }
  const handleMulliganChoice = useCallback(
    (id: string) => {
      if (id === "freeReveal") {
        dispatch({
          type: "MulliganDecision",
          data: { choice: { type: "FreeReveal" } },
        });
        return;
      }
      if (id.startsWith("powder:")) {
        const objectId = Number(id.slice("powder:".length));
        dispatch({
          type: "MulliganDecision",
          data: { choice: { type: "UseSerumPowder", data: { object_id: objectId } } },
        });
        return;
      }
      dispatch({
        type: "MulliganDecision",
        data: { choice: { type: id === "keep" ? "Keep" : "Mulligan" } },
      });
    },
    [dispatch],
  );

  const handleBottomCards = useCallback(
    (id: string) => {
      const cards = id.split(",").map(Number).filter(Boolean);
      dispatch({ type: "SelectCards", data: { cards } });
    },
    [dispatch],
  );

  const handleSubmitSideboard = useCallback(
    (main: DeckCardCount[], sideboard: DeckCardCount[]) => {
      if (draftMatchPairing?.matchConfig.match_type === "Bo3") {
        void submitIntergameCommand({ type: "SubmitSideboard", main, sideboard });
        return;
      }
      dispatch({
        type: "SubmitSideboard",
        data: { main, sideboard },
      });
    },
    [dispatch, draftMatchPairing, submitIntergameCommand],
  );

  const handleChoosePlayDraw = useCallback(
    (playFirst: boolean) => {
      if (draftMatchPairing?.matchConfig.match_type === "Bo3") {
        void submitIntergameCommand({ type: "ChoosePlayDraw", playFirst });
        return;
      }
      dispatch({
        type: "ChoosePlayDraw",
        data: { play_first: playFirst },
      });
    },
    [dispatch, draftMatchPairing, submitIntergameCommand],
  );



  // Flex Layout's scale is independent of the screen-scaled layout width.
  const playerPilesScale = usePreferencesStore((s) => s.flexLayout.scales?.playerPiles ?? 1);

  // Desktop corner column: the action rail owns the bottom-right corner, so the
  // hand row pads its right by the rail's measured width and the fan's budget
  // (index.css) subtracts the same reserve; it can never run under the rail.
  // The rail's width is read, not assumed: a different rail layout or a widget
  // scale moves the reserve with it. Zero below `lg` and for a spectator (who
  // has no action buttons), so mobile geometry is unchanged.
  const reservesRail = !isMobile && !isSpectatorMode;
  const playerHudBounds = usePlayerHudBounds(slimBar);
  // The docked log and the piles' scale change the room beside the bar: it refits in this commit, before paint.
  useLayoutEffect(() => { requestBarRefit(); }, [logPanelOpen, playerPilesScale]);
  useLayoutEffect(() => {
    const page = containerRef.current;
    if (!page || !reservesRail) return;
    const rail = document.querySelector<HTMLElement>('[data-flex-zone="actionRail"]');
    if (!rail) return;
    const slot = document.querySelector<HTMLElement>("[data-player-bar-slot]");
    // Set by CSS on the narrow rail only (index.css).
    const railClearsBoard = () => {
      const column = rail.querySelector("[data-corner-controls]");
      return column !== null && getComputedStyle(column).getPropertyValue("--rail-clears-board").trim() === "1";
    };
    const publish = () => {
      const FAN_EDGE_SELECTOR =
        "[data-flex-zone='playerHandRow'] :is([data-hand-card], [data-card-hover], [data-fan-edge])";
      // The corner column grows with the screen (index.css), but the rail keeps
      // the limits it has at its base size: room, scale cap and hand reserve are
      // all taken from the column without that growth, which is then held to the
      // room left beside the bar and the fan.
      const column = rail.querySelector<HTMLElement>("[data-corner-controls]");
      const grown = column ? Number.parseFloat(getComputedStyle(column).zoom) || 1 : 1;
      const baseOffsetWidth = rail.offsetWidth / grown;
      let roomForRail = Infinity;
      let widthCap = Infinity;
      const hud = slot?.querySelector<HTMLElement>("[data-player-hud]");
      if (slot && hud?.offsetHeight && rail.offsetWidth) {
        const screenScale = hud.getBoundingClientRect().height / hud.offsetHeight;
        // The slot's width, less its pile reserve, the 16px and 8px kept
        // beside the rail, and the narrowest bar.
        const room = slot.clientWidth - parseFloat(getComputedStyle(slot).paddingLeft)
          - 24 - MIN_BAR_BESIDE_RAIL_PX * screenScale;
        widthCap = room / baseOffsetWidth;
        roomForRail = room;
      }
      // On the narrow rail the enlargement also stops short of the battlefield.
      const boardCap = railClearsBoard()
        ? railScaleClearingBoard(rail, perspectivePlayerId)
        : Infinity;
      setRailMaxScale(Math.max(1, Math.min(widthCap, boardCap)));
      // A drag of the battlefield's split moves its cards without resizing the board around them.
      const ownArea = document.querySelector(`[data-testid="player-area-${perspectivePlayerId}"]`);
      if (ownArea) observer.observe(ownArea);
      const box = rail.getBoundingClientRect();
      const baseWidth = box.width / grown;
      page.style.setProperty("--corner-column-width", `${baseWidth}px`);
      page.style.setProperty("--corner-hand-reserve", `${baseWidth + 16}px`);
      let fanCap = Infinity;
      let fanRight = -Infinity;
      // The fan's right edge includes the graveyard wing and the companion, which are not hand cards.
      for (const card of document.querySelectorAll(FAN_EDGE_SELECTOR)) {
        fanRight = Math.max(fanRight, card.getBoundingClientRect().right);
      }
      if (Number.isFinite(fanRight) && baseWidth > 0) {
        const spare = box.right - 16 - fanRight;
        fanCap = spare / baseWidth;
      }
      // Beside the bar, a rail already at its scale cap has no room to grow.
      const railScaleNow = box.width / rail.offsetWidth;
      const barCap = Number.isFinite(roomForRail) && railScaleNow > 0 ? roomForRail / (railScaleNow * baseOffsetWidth) : Infinity;
      const cap = Math.min(fanCap, barCap);
      // A hand card that is lifted, grown or spread by the pointer moves the fan's right edge for the moment it is held:
      // the panel keeps the size it had, and looks again when the pointer leaves (the card observers fire as it settles).
      const handHeld = document.querySelector(`[data-flex-zone='playerHandRow'] :is([data-hand-card], [data-card-hover]):hover`) !== null;
      if (handHeld) return;
      // The reserve beside the bar is written: the bar refits now, before this frame is painted.
      requestBarRefit();
      if (Number.isFinite(cap)) page.style.setProperty("--corner-grow-cap", String(Math.max(1, Math.floor(cap * 100) / 100)));
      else page.style.removeProperty("--corner-grow-cap");
      // Cards size and slide to their places after a change, and each card's own
      // size is part of the fan's edge: watch them, and look again once settled.
      for (const card of document.querySelectorAll(FAN_EDGE_SELECTOR)) {
        if (!watchedCards.has(card)) {
          watchedCards.add(card);
          observer.observe(card);
        }
      }
      window.clearTimeout(settle);
      settle = window.setTimeout(publishSettled, 500);
    };
    // One more look after the fan has settled; it schedules no further look.
    let settle = 0;
    const watchedCards = new WeakSet<Element>();
    const publishSettled = () => {
      const before = page.style.getPropertyValue("--corner-grow-cap");
      publish();
      window.clearTimeout(settle);
      if (page.style.getPropertyValue("--corner-grow-cap") !== before) settle = window.setTimeout(publishSettled, 500);
    };
    // The look writes the properties that size the rail and the fan it watches; taking it on the next frame keeps a write
    // from resizing what is observed within the same delivery (a ResizeObserver loop error).
    let look = 0;
    const observer = new ResizeObserver(() => {
      cancelAnimationFrame(look);
      look = requestAnimationFrame(publish);
    });
    publish();
    observer.observe(rail);
    if (slot) observer.observe(slot);
    // The fan's right edge moves with its cards and the row's width.
    const handRow = document.querySelector<HTMLElement>("[data-flex-zone='playerHandRow']");
    const handObserver = new MutationObserver(publish);
    if (handRow) {
      observer.observe(handRow);
      handObserver.observe(handRow, { childList: true, subtree: true });
    }
    // The look skipped while a card was held: take it once the pointer has left the fan and the cards have settled.
    let afterHold = 0;
    const lookAfterHold = () => { window.clearTimeout(afterHold); afterHold = window.setTimeout(publish, 450); };
    handRow?.addEventListener("pointerleave", lookAfterHold);
    // Flex Layout scales and moves the rail with a transform, which resizes
    // nothing; it arrives as a style write.
    const styleObserver = new MutationObserver(publish);
    styleObserver.observe(rail, { attributes: true, attributeFilter: ["style"] });
    // Cards entering or leaving the battlefield change how far the narrow rail may grow.
    const board = document.querySelector<HTMLElement>("[data-game-board-column]");
    if (board) {
      observer.observe(board);
      handObserver.observe(board, { childList: true, subtree: true });
    }
    // A surface can also move without anything resizing, mounting or leaving: the layout
    // editor's cell alignment only changes a class. Only a surface or a box holding one can
    // move it, so decoration that animates every frame is ignored. Looked at once per frame.
    let frame = 0;
    const surfaceObserver = new MutationObserver((records) => {
      if (frame || !railClearsBoard()) return;
      const surfaces = railSurfaceSelector(perspectivePlayerId);
      const moves = records.some(({ target }) =>
        target instanceof Element && (target.matches(surfaces) || target.querySelector(surfaces) !== null));
      if (!moves) return;
      frame = window.requestAnimationFrame(() => {
        frame = 0;
        publish();
      });
    });
    if (board) surfaceObserver.observe(board, { attributes: true, attributeFilter: ["class", "style"], subtree: true });
    return () => {
      observer.disconnect();
      styleObserver.disconnect();
      handObserver.disconnect();
      surfaceObserver.disconnect();
      window.cancelAnimationFrame(frame);
      cancelAnimationFrame(look);
      window.clearTimeout(settle);
      window.clearTimeout(afterHold);
      handRow?.removeEventListener("pointerleave", lookAfterHold);
      page.style.removeProperty("--corner-grow-cap");
      page.style.removeProperty("--corner-column-width");
      page.style.removeProperty("--corner-hand-reserve");
      // A limit measured for this layout does not carry into one without the desktop rail.
      setRailMaxScale(Infinity);
    };
  }, [reservesRail, slimBar, perspectivePlayerId]);

  const isReconnecting = reconnectState.status !== "idle";
  const connectionLost = isReconnecting || opponentDisconnected || pauseReason !== null;
  useEffect(() => {
    if (connectionLost) clearTargetsIllegalCues();
  }, [connectionLost]);
  useEffect(() => () => clearTargetsIllegalCues(), []);
  const connectionLostLink = connectionLostExitLink(connectionLostExit);
  const topOverlayOffsetPx = reconnectState.status === "idle" ? 0 : 56;
  const gamePageStyle = {
    "--game-top-overlay-offset": `${topOverlayOffsetPx}px`,
    "--game-split-safe-top": "0px",
    "--game-left-rail-offset": "0px",
    // Where the targeting prompt starts, which is the only part of its
    // placement this page can state: the split layout puts seat panes at the
    // very top of the board, so the prompt clears them. How TALL the block is
    // stays the block's own business — see TargetingOverlay.
    "--game-targeting-prompt-top": splitBoardActive
      ? isMobile ? "4.25rem" : "4.75rem"
      : "0.25rem",
    // CSS composes the desktop hand-fan budget from these on this element.
    // Below `lg` the pile cluster keeps its previous geometry: only the desktop
    // hand row and fan budget reserve it.
    ...(isMobile
      ? { "--hand-piles-reserve": "0px" }
      : {
          "--player-piles-widget-scale": `${playerPilesScale}`,
        }),
  } as CSSProperties & Record<`--${string}`, string>;
  const playerZoneRailStyle: ZoneRailStyle = isMobile
    ? { "--card-w": "28px", "--card-h": "39px" }
    : { "--card-w": "max(clamp(45px, 4.5vw, 70px), min(6.48vh, 3.65vw))", "--card-h": "max(clamp(63px, 6.3vw, 98px), min(9.07vh, 5.11vw))" };
  const pileSize = isMobile
    ? { width: "38px", height: "53px" }
    : { width: "var(--card-w)", height: "var(--card-h)" };
  const handleViewZone = useCallback(
    (
      zone: "graveyard" | "exile" | "library",
      zonePlayerId: number,
      launcher?: HTMLButtonElement,
    ) => {
      zoneViewerReturnFocusRef.current =
        launcher ?? gameMenuTriggerRef.current;
      // A shared pile has one identity whichever seat opens it: the holder that
      // `getZoneViewerPile` reports for its cards. Keeping the opener's seat
      // would hide the pile from the check that closes the viewer.
      const { gameState: currentGameState } = useGameStore.getState();
      setViewingZone({
        zone,
        playerId:
          zone === "exile" ? zonePlayerId : resolvePileSeat(currentGameState, zone, zonePlayerId),
      });
    },
    [],
  );
  const showFlowHelpNudge =
    !dismissedFlowHelpNudge &&
    !helpSheetOpen &&
    (mode === "ai" || mode === "local") &&
    viewingZone == null &&
    preferencesOpen == null &&
    boardContextMenu == null &&
    !showCardDataMissing &&
    resumeResetReason == null &&
    !showConcedeDialog &&
    disconnectChoice == null &&
    pauseReason == null &&
    reconnectState.status === "idle" &&
    waitingFor?.type === "Priority" &&
    waitingFor.data.player === playerId &&
    canActForWaitingState &&
    stackLength === 0;

  // Next in the first-run hint order. Same calm-moment guards as the flow nudge,
  // plus: hidden once the panel is already open (nothing left to advertise).
  const showSandboxToolsNudge =
    !dismissedSandboxToolsNudge &&
    !debugPanelOpen &&
    !helpSheetOpen &&
    (mode === "ai" || mode === "local") &&
    viewingZone == null &&
    preferencesOpen == null &&
    boardContextMenu == null &&
    !showCardDataMissing &&
    resumeResetReason == null &&
    !showConcedeDialog &&
    disconnectChoice == null &&
    pauseReason == null &&
    reconnectState.status === "idle" &&
    waitingFor?.type === "Priority" &&
    waitingFor.data.player === playerId &&
    canActForWaitingState &&
    stackLength === 0;

  // Last in the first-run hint order. Same calm-moment guards, plus: gated on the
  // report affordance being available and hidden once the dialog is already open.
  const showReportCardNudge =
    !dismissedReportCardNudge &&
    canReportCard &&
    !cardReportDialogOpen &&
    !debugPanelOpen &&
    !helpSheetOpen &&
    (mode === "ai" || mode === "local") &&
    viewingZone == null &&
    preferencesOpen == null &&
    boardContextMenu == null &&
    !showCardDataMissing &&
    resumeResetReason == null &&
    !showConcedeDialog &&
    disconnectChoice == null &&
    pauseReason == null &&
    reconnectState.status === "idle" &&
    waitingFor?.type === "Priority" &&
    waitingFor.data.player === playerId &&
    canActForWaitingState &&
    stackLength === 0;

  // One first-run hint at a time: the first that would not push the action rail
  // over an opponent's or the viewer's own cards (measured). One passed over is
  // not dismissed and gets its turn later.
  const railNudge = useFittingRailNudge(
    [
      showFlowHelpNudge && "flow",
      showSandboxToolsNudge && "sandbox",
      showReportCardNudge && "report",
    ].filter((id): id is string => id !== false),
    effectiveMultiplayerBoardLayout,
  );

  return (
    <div
      // The desktop hand fan and docked preview both need the log column's width (lg:w-80).
      style={{ "--game-log-width": !isMobile && logPanelOpen ? "20rem" : "0px" } as CSSProperties}
      className={`game-no-select flex h-[100dvh] w-full flex-col bg-gray-950 lg:flex-row${showDebugBounds ? " debug-bounds" : ""}`}
    >
      <div
        ref={containerRef}
        data-log-open={logPanelOpen ? "" : undefined}
        // Where focus lands when an ability chooser closes and the control that
        // opened it is gone (a drawer or viewer that closed as it opened it).
        data-focus-fallback=""
        tabIndex={-1}
        data-game-board-column=""
        data-connection-banner={isReconnecting ? "" : undefined}
        // Clip, not hidden: a hidden box can still be scrolled by focus() or
        // scrollIntoView, and nothing here scrolls it back. Older Safari keeps hidden.
        className="relative min-h-0 min-w-0 flex-1 overflow-hidden supports-[overflow:clip]:overflow-clip contain-paint outline-none"
        data-corner-column=""
        // A marker the browser tests read to sample frames while a card is carried.
        data-card-carried={cardCarried || undefined}
        style={gamePageStyle}
      onContextMenu={(e) => {
        e.preventDefault();
        const target = e.target as HTMLElement | null;
        // Cards, buttons, HUD, and the menu itself "own" their right-clicks.
        // Anything else is considered the board background.
        if (
          target?.closest(
            "button, a, input, select, textarea, [role='menuitem'], [role='menu'], [data-card-hover], [data-card-preview], [data-context-menu-ignore]",
          )
        ) {
          return;
        }
        setBoardContextMenu({ x: e.clientX, y: e.clientY });
      }}
    >
      <SpectatorChrome />
      <BattlefieldBackground key={`${boardBackground}-${playerId}`} />
      <StackDisplay effectiveMultiplayerBoardLayout={effectiveMultiplayerBoardLayout} />

      {/* Persistent Sandbox banner — visible to all players whenever the
          game's format_config has debug actions enabled. Not dismissible. */}
      {isSandboxGame && (
        <div
          className="pointer-events-none fixed left-0 right-0 top-0 z-30 select-none bg-amber-600 px-4 py-1 text-center text-xs font-bold uppercase tracking-wider text-white shadow-md"
          role="status"
          aria-label={t("gamePage.sandbox.bannerAria")}
        >
          {t("gamePage.sandbox.banner")}
        </div>
      )}

      {/* Adapter-supplied reason, shown raw; non-interactive so the menu stays reachable. */}
      {stateWithheld && (
        <div
          className="pointer-events-none fixed left-0 right-0 top-0 z-30 select-none bg-amber-600 px-4 py-1 text-center text-xs font-bold text-white shadow-md"
          role="status"
          data-testid="state-withheld-banner"
        >
          {stateWithheld.reason}
        </div>
      )}

      {/* Reconnecting banner */}
      {reconnectState.status === "reconnecting" && (
        <div className="fixed left-0 right-0 top-0 z-40 bg-amber-600 px-4 py-2 text-center text-sm font-semibold text-white">
          {reconnectState.maxAttempts > 0
            ? t("gamePage.reconnect.bannerWithMax", {
                attempt: reconnectState.attempt,
                maxAttempts: reconnectState.maxAttempts,
              })
            : t("gamePage.reconnect.banner", { attempt: reconnectState.attempt })}
        </div>
      )}

      {/* Connection lost banner */}
      {reconnectState.status === "failed" && (
        <div className="fixed left-0 right-0 top-0 z-40 flex items-center justify-center gap-4 bg-red-700 px-4 py-2 text-sm font-semibold text-white">
          <span>{t("gamePage.reconnect.connectionLost")}</span>
          <button
            onClick={() => navigate(connectionLostLink.to)}
            className="rounded bg-white/20 px-3 py-1 text-xs font-semibold hover:bg-white/30"
          >
            {t(connectionLostLink.label)}
          </button>
        </div>
      )}

      <DebugModeBanner />

      {/* Full-screen board layout — CSS Grid with 3 rows: opp hand, battlefield, player hand.
          Board choices lift the grid above normal HUD rails, but must stay below
          DialogHost/TargetingOverlay so confirm controls are not hidden behind
          the player hand. Keep this ordering in GAME_Z_LAYER. */}
      <div
        data-board-grid=""
        className={`relative ${boardChoiceLayerActive && !isReconnecting ? GAME_Z_LAYER.boardChoiceGrid : GAME_Z_LAYER.board} grid min-w-0 h-full${isReconnecting ? " pointer-events-none [--tap-through-events:none]" : ""}`}
        style={{
          paddingTop: "var(--game-top-overlay-offset, 0px)",
          gridTemplateRows,
          gridTemplateColumns: "1fr",
        }}
      >
        {/* Background layer for the table wash: the battlefield row's own box,
            painted under every row, so the wash sits behind the hand, the slim
            bar and all controls. Absolute, so it takes no grid track. */}
        <div
          ref={setTableWashHost}
          aria-hidden
          data-testid="table-wash-host"
          className="pointer-events-none absolute inset-0 z-0"
          style={{ gridArea: "2 / 1 / 3 / 2" }}
        />

        {/* Row 1: Opponent hand + zone piles. When the page draws the opponent's command
            dock under the piles, the dock reaches down into the battlefield's rows, so it
            rises to z-[31] above the battlefield (z-30) and the row gives up its own z-20 so
            that rise is not trapped under it; the pile row takes that z-20 itself, and the hand
            is isolated, which keeps its per-card z-indexes inside its own box. While the viewer's
            own commander is carried the dock drops the rise, so the card passes over it; other
            carried cards paint above the dock already, and it keeps taking the pointer. With no dock the row is
            exactly as it was. While a swing lifts the battlefield to z-[32], the dock rises to z-[33]
            with it, so it stays above the battlefield it reaches into. Equal flexible side tracks keep
            the focused hand centered on the viewport while the piles remain
            right-aligned; split layouts render their hands inside seat panes. */}
        <div
          className={`relative ${opponentDockDrawn ? "" : "z-20"} min-w-0 w-full ${renderFocusedOpponentTopRow ? "grid grid-cols-[minmax(0,1fr)_auto_minmax(0,1fr)]" : "flex"} ${splitBoardActive ? "overflow-hidden" : "overflow-visible"}`}
          data-flex-zone="opp-row"
        >
          {renderFocusedOpponentTopRow && (
            <>
              <div aria-hidden />
              {/* Isolated: each hand card carries its own z-index, which must stay inside this row
                  now that the row is no stacking context of its own. */}
              <div className={`min-w-0 ${opponentDockDrawn ? "isolate" : ""}`}>
                <OpponentHand />
              </div>
              <DraggableWidget
                target={{ kind: "widget", key: "opponentPiles" }}
                flexZone="opponentPiles"
                // With the dock over the board, the widget takes taps only where it draws: the dock is narrower than
                // the pile row above it, and the room beside it belongs to the battlefield. The board's reconnect
                // gate (`--tap-through-events`) keeps what it draws switched off too.
                className={`${opponentDockDrawn ? "pointer-events-none *:[pointer-events:var(--tap-through-events,auto)] " : ""}flex flex-col items-end justify-self-end gap-2 px-1 py-1`}
                style={playerZoneRailStyle}
              >
                {activeOpponentId != null ? (
                  <>
                    <div data-pile-row="" className={`flex items-start gap-1.5 ${opponentDockDrawn ? "relative z-20" : ""}`}>
                    <ExilePile
                      playerId={activeOpponentId}
                      size={pileSize}
                      onClick={(launcher) =>
                        handleViewZone("exile", activeOpponentId, launcher)
                      }
                    />
                    {getSharedPileHolder(gameState, "library") == null && (
                      <LibraryPile
                        playerId={activeOpponentId}
                        size={pileSize}
                        onView={(launcher) =>
                          handleViewZone("library", activeOpponentId, launcher)
                        }
                      />
                    )}
                    {getSharedPileHolder(gameState, "graveyard") == null && (
                      <GraveyardPile
                        playerId={activeOpponentId}
                        size={pileSize}
                        onClick={(launcher) =>
                          handleViewZone("graveyard", activeOpponentId, launcher)
                        }
                      />
                    )}
                    </div>
                    {opponentDockPlayerId != null && (
                      // The margin keeps the pile row's count badges clear of the badge on the dock card's top edge (the tax).
                      // The action rail's first-run hint keeps clear of the dock as of an opponent's cards.
                      // While it scrolls, the padding keeps the top-edge badge above the card and the damage badge beside it
                      // inside the scroll box, which ends at the board column's edge so its scrollbar shows.
                      <div
                        ref={setOpponentDockHost}
                        data-opponent-cards=""
                        className={`relative z-[31] [body:has([data-slamming])_&]:z-[33] [body:has([data-command-dock=player]_[data-command-card-carried]:not([data-command-card-home]))_&]:z-auto mt-[calc(0.5rem*var(--screen-scale))] flex flex-col items-end ${opponentDockRoom == null ? "" : "thin-scrollbar -mr-1 touch-pan-y overflow-y-auto overscroll-contain pl-2 pr-1 pt-[calc(1rem*var(--screen-scale))]"} ${opponentDockRoom?.more ? "[mask-image:linear-gradient(to_bottom,black_calc(100%_-_1.5rem*var(--screen-scale)),transparent)]" : ""}`}
                        style={opponentDockRoom == null ? undefined : { maxHeight: opponentDockRoom.height }}
                        {...(opponentDockRoom == null ? {} : { "data-opponent-dock-scroller": "", role: "region", tabIndex: 0, "aria-label": t("zone.commandZone") })}
                      >
                        <CommandDock playerId={opponentDockPlayerId} isMirrored underPiles />
                      </div>
                    )}
                  </>
                ) : null}
              </DraggableWidget>
            </>
          )}
        </div>

        {/* Row 2: Battlefield — takes remaining space; HUDs passed inline to PlayerAreas. While a combat
            swing runs it rises to z-[32], over the slim player row (z-[31]: the hand and the viewer's plate),
            so the swinging card passes over the hand rather than under it. */}
        <div
          className="relative z-30 flex min-h-0 min-w-0 flex-col has-[[data-slamming]]:z-[32]"
          data-flex-zone="battlefield"
          data-tap-through
        >
          <BoardInputGatedContext.Provider value={isReconnecting}>
            {(!watching || reconnectState.status !== "failed" || gameState) && (
              <GameBoard
                effectiveMultiplayerBoardLayout={effectiveMultiplayerBoardLayout}
                oppHud={oppHud}
                playerHud={slimBar ? undefined : playerHud}
                commandUnderPilesFor={opponentDockPlayerId}
                commandReserve={commandReserve}
                commandInRail={slimBar && !isSpectatorMode}
                onKickPlayer={isP2PHost ? handleKickPlayer : undefined}
                onViewZone={handleViewZone}
                tableWashHost={tableWashHost}
              />
            )}
          </BoardInputGatedContext.Provider>
        </div>

        {/* Row 3: Player hand + zones. The hand is top-anchored in this row, so
            if the row stretched with its (resizable) band track, resizing the
            band would drag the hand vertically. Instead we give the row a
            CONSTANT height equal to the DEFAULT band and pin it to the track's
            bottom (`self-end`, the viewport edge, which never moves). The height
            uses the shared `--game-player-row-height` contract (also consumed by
            board-choice controls) to mirror the resolver's default track. It is
            computed in viewport units so it ignores the LIVE (resized) track,
            which a plain percentage on a grid item would track instead. The hand
            thus keeps its default resting position and stays put on resize; a
            grown band opens empty space ABOVE the row (trading with the
            battlefield) rather than shoving the hand up. */}
        <div
          className={`relative min-w-0 self-end overflow-visible ${slimBar ? "pointer-events-none z-[31]" : ""}`}
          style={{ height: "var(--game-player-row-height)" }}
          data-flex-zone="player-row"
        >
          {/* The fan reserves the desktop corner column on its right and the
              bottom-left pile cluster on its left, so it never runs under
              either. Both tokens are zero below `lg`, so mobile geometry is
              unchanged.

              With the slim bar the hand band is lifted so its bottom edge is the
              bar's top edge; cards keep their resting geometry and simply run
              on behind the bar, so the part of every resting card visible above
              the bar is exactly what was visible on screen before the bar. The
              band is NOT clipped. A hovered, selected or carried card draws
              itself above the bar through its own stacking layer (see
              PlayerHand); resting cards stay below it. */}
          <div
            // The row lifts both the hand and HUD above the board. Don't give
            // the band its own layer: card z-indices must interleave with the HUD.
            data-slim-hand-band={slimBar || undefined}
            className={slimBar ? "absolute inset-x-0 flex flex-col justify-end" : undefined}
            style={slimBar
              ? {
                  // The band's bottom edge is the plate's top. The hand sets its own resting
                  // peek (`--hand-card-peek`) above it; the rest of each card runs on behind.
                  bottom: "var(--hand-plate-rise, var(--player-bar-clearance, 0px))",
                  height: "var(--game-player-row-height)",
                }
              : undefined}
          >
            <div
              className="flex items-end justify-center"
              data-flex-zone="playerHandRow"
              style={{
                paddingLeft: "var(--hand-piles-reserve, 0px)",
                paddingRight: "var(--corner-hand-reserve, 0px)",
              }}
            >
              {/* Castable graveyard/exile cards now render as colored wings inside
                  PlayerHand's own fan (see ZoneFanCard), so the row is just the hand.
                  The `playerHandRow` flex-zone hook drives the mobile hand-lift
                  transform in index.css. */}
              <PlayerHand interactionDisabled={boardChoiceLayerActive} slimBar={slimBar} />
            </div>
          </div>
          <DraggableWidget
            target={{ kind: "widget", key: "playerPiles" }}
            flexZone="playerPiles"
            scaleKey="playerPiles"
            className="pointer-events-none absolute left-0 top-0 bottom-0 z-10 flex w-fit flex-col items-start justify-end gap-0.5 p-1 lg:gap-1 lg:p-3 [&>*]:pointer-events-auto [&>div>*]:pointer-events-auto"
            // Anchor box-scale to the bottom-left dock corner. No left-rail
            // offset here: this pile is absolutely positioned inside the board
            // grid, whose padding already accounts for a left-docked log panel.
            style={{
              ...playerZoneRailStyle,
              transformOrigin: "bottom left",
            }}
          >
            <div className="flex items-end gap-2">
              <ExilePile
                playerId={perspectivePlayerId}
                size={pileSize}
                onClick={(launcher) =>
                  handleViewZone("exile", perspectivePlayerId, launcher)
                }
              />
              <GraveyardPile
                playerId={perspectivePlayerId}
                size={pileSize}
                onClick={(launcher) =>
                  handleViewZone("graveyard", perspectivePlayerId, launcher)
                }
              />
              <LibraryPile
                playerId={perspectivePlayerId}
                size={pileSize}
                onView={(launcher) =>
                  handleViewZone("library", perspectivePlayerId, launcher)
                }
                phoneHitArea
              />
            </div>
          </DraggableWidget>
          {/* The slim bar, docked under the hand and centred on the same centre
              as the hand: the layer pads by the same two reserves the hand row
              uses, so the bar's centre and the fan's centre coincide at every
              width (including the docked game log, whose width the board
              column already excludes). It stays a Flex Layout widget. It sits
              at `GAME_Z.slimBar`, above every resting hand card and below a
              hovered, selected or carried one. */}
          {slimBar && (
            <div
              data-player-bar-slot=""
              className="@container pointer-events-none absolute inset-x-0 flex justify-center"
              style={{
                bottom: "var(--player-bar-bottom, 0px)",
                // This container's content width excludes only the piles and
                // action rail; the side buttons reserve nothing in it.
                paddingLeft: "var(--hand-piles-reserve, 0px)",
                // The same reserve the hand row pads by (its 16px already keeps the
                // bar clear of the action panel), so the two centres coincide.
                paddingRight: "var(--corner-hand-reserve, 0px)",
                zIndex: GAME_Z.slimBar,
              }}
            >
              <DraggableWidget
                target={{ kind: "widget", key: "playerHud" }}
                flexZone="playerHud"
                offsetBounds={playerHudBounds}
                // Only the bar and its buttons take the pointer: the boxes
                // around them would take it from a card showing past the
                // bar's rounded corners.
                className="pointer-events-none w-fit min-w-0 max-w-full [&_[data-hud-plate]]:[pointer-events:var(--tap-through-events,auto)]"
              >
                {playerHud}
              </DraggableWidget>
            </div>
          )}
        </div>
      </div>

      {/* Bottom UI: portrait separates phase/mode chips (left) from pass (right). */}
      <DraggableWidget
        target={{ kind: "widget", key: "actionRail" }}
        flexZone="actionRail"
        scaleKey="actionRail"
        maxScale={drawnRailScale}
        releaseLimits={railDragBounds}
        resizeCorner="bl"
        // The rail spans the middle of tablet boards. Only its actual controls
        // and its tooltip triggers (`.group`) should intercept pointer input; Flex
        // Layout makes the whole rail draggable.
        className="pointer-events-none fixed z-30 flex flex-col items-end gap-1.5 max-lg:portrait:w-full max-lg:portrait:flex-row max-lg:portrait:items-end max-lg:portrait:justify-between max-lg:portrait:gap-2 [&_button:enabled]:pointer-events-auto [&_.group]:pointer-events-auto"
        style={{
          bottom: "calc(env(safe-area-inset-bottom) + var(--action-btn-bottom))",
          right: "calc(env(safe-area-inset-right) + var(--game-edge-right) + var(--game-right-rail-offset, 0px))",
          // Anchor box-scale to the docked corner so it grows inward, not off-screen.
          transformOrigin: "bottom right",
        }}
      >
        {slimBar && !isSpectatorMode && (
          // Outside data-mobile-action-right: growing upward from
          // the fixed bottom moves no existing chip, action or first-run hint,
          // nor does it change the hint's independently measured footprint.
          // Empty means display:none, so there is no unused row or flex gap.
          // Zero width keeps control labels out of the rail/hand width reserve.
          // Portaled controls follow the rail's drag/scale, not the HUD's drag.
          <div
            ref={setSideControlsHost}
            data-player-hud-side-host=""
            className="pointer-events-none flex w-0 flex-col items-end empty:hidden"
          />
        )}
        {/* The commander's home sits under the side controls' host: Undo arriving there grows
            the rail upward from its fixed bottom and never moves the commander. */}
        {slimBar && !isSpectatorMode && <CommanderRailTab />}
        {slimBar && !isSpectatorMode && (
          <div
            data-commander-home=""
            data-tap-through
            // Reconnecting: the board is out of date, so the commander takes no input of any kind.
            inert={isReconnecting}
            className={`pointer-events-none flex w-full justify-end empty:hidden ${flexEditMode ? "[&_*]:!pointer-events-none" : "[&>*]:[pointer-events:var(--tap-through-events,auto)]"}`}
          >
            <CommandDock playerId={perspectivePlayerId} isMirrored={false} inactive={flexEditMode || isReconnecting} railHome />
          </div>
        )}
        {!isSpectatorMode && (
          <div
            data-mobile-action-left
            data-tap-through
            // On a phone the hand chip's tap area reaches below it: the summaries keep clear.
            className="hidden flex-col gap-1 max-lg:portrait:flex max-lg:portrait:min-w-0 touch-phone:gap-3"
          >
            <div data-tap-through className="flex flex-col gap-1 max-lg:gap-1 touch-phone:gap-3">
              <div data-tap-through className="flex items-center gap-1.5">
                {!slimBar && <MobilePhaseChip compact />}
                {isMobile && !slimBar && <PriorityModeChip />}
              </div>
              <HandBadge className="w-full" />
              <DayNightBadge />
            </div>
            {/* With nothing to summarize the row takes no gap on a phone either. */}
            <div data-tap-through className="flex items-center gap-1.5 touch-phone:empty:hidden">
              <PriorityYieldList />
              <MayTriggerAutoChoiceList />
            </div>
          </div>
        )}
        <div
          data-mobile-action-right
          data-corner-controls=""
          data-slim-corner={slimBar ? "" : undefined}
          data-tap-through
          // Beside the slim bar the column's width is fixed, since the bar is
          // placed from it: a wider one-time tip overhangs to the left instead.
          className={`game-scaled-chrome flex flex-col items-end gap-1.5 max-lg:min-w-0 max-lg:portrait:items-stretch lg:items-end ${slimBar ? "w-(--corner-panel-width) [&>[data-rail-nudge]]:w-max" : "tight-rail:w-[12.5rem]"} tight-rail:gap-0.5 tight-rail:[&>*]:max-w-full`}
        >
          {railNudge === "flow" && <FlowHelpNudge />}
          {railNudge === "sandbox" && <SandboxToolsNudge />}
          {railNudge === "report" && <ReportCardNudge />}
          {/* Combat steps live on the slim bar (or beside the stacked plate on a
              short desktop); only landscape phones keep this copy in the rail.
              On a short screen the strip hides itself (its steps are the status
              row's chip), so only a strip that shows carries the tick. */}
          <div data-tap-through className="hidden max-lg:landscape:block">
            {/* Where the slim bar is on (a larger default font can show both), its strip keeps the tick. */}
            <PhaseTickTrack enabled={railStripShown && !isCompactHeight && !slimBar}><CombatPhaseIndicator /></PhaseTickTrack>
          </div>
          {isSpectatorMode ? (
            <div data-tap-through className="flex flex-row items-center gap-1.5">
              <TurnStatusLine />
              <DayNightBadge />
            </div>
          ) : (
            <>
              <div data-tap-through className="hidden max-lg:portrait:block max-lg:portrait:w-full">
                <TurnStatusLine />
              </div>
              <ActionRailStatusRow playerHud={playerHudElement} railMaxScale={drawnRailScale} />
              <div
                data-testid="action-column"
                data-tap-through
                // Beside the slim bar the column is one width whatever the button
                // says: the bar is placed from it.
                className={`flex ${slimBar ? "w-full" : "min-w-[15rem] w-fit"} flex-col gap-1.5 max-lg:portrait:w-full max-lg:portrait:min-w-0 tight-rail:w-full tight-rail:min-w-0`}
              >
                {!slimBar && !isMobile && (
                  <div className="flex justify-end">
                    <PriorityModeChip />
                  </div>
                )}
                <ActionButton />
              </div>
            </>
          )}
        </div>
      </DraggableWidget>

      <MobileHandDrawer interactionDisabled={boardChoiceLayerActive} />
      <FlexEditOverlay />

      {/* Game menu — top-left hamburger */}
      <GameMenu
        gameId={gameId}
        isAiMode={mode === "ai" && supportsDebugHandReveal(adapter)}
        isOnlineMode={isOnlineMode}
        showAiHand={showAiHand}
        onToggleAiHand={() => setShowAiHand((v) => !v)}
        logPanelOpen={logPanelOpen}
        onToggleGameLog={() => useUiStore.getState().toggleLogPanel()}
        multiplayerBoardLayout={
          seatCount > 2 && !untapForcedSplit ? resolvedMultiplayerBoardLayout : undefined
        }
        splitBoardActive={splitBoardActive}
        onToggleMultiplayerBoardLayout={
          seatCount > 2 && !untapForcedSplit ? handleToggleMultiplayerBoardLayout : undefined
        }
        showMultiplayerSplitLayoutNudge={showMultiplayerSplitLayoutNudge}
        onTryMultiplayerSplitLayout={
          showMultiplayerSplitLayoutNudge ? handleTryMultiplayerSplitLayout : undefined
        }
        onDismissMultiplayerSplitLayoutNudge={
          showMultiplayerSplitLayoutNudge ? handleDismissMultiplayerSplitLayoutNudge : undefined
        }
        onSettingsClick={() => openPreferences()}
        menuTriggerRef={gameMenuTriggerRef}
        onHelpClick={() => setHelpSheetOpen(true)}
        onConcede={onShowConcedeDialog}
        // CR 104.1 + CR 104.3a: conceding makes a player leave and lose the
        // game, and once the game has ended there is no game left to leave; the
        // engine refuses `Concede` at GameOver (`check_actor_authorization`). The menu
        // stays usable after the game for its log and replay export, so it must
        // not offer Concede then, nor a draft exit that records a loss or leaves
        // the pod before the results screen has recorded the real result.
        gameOver={gameOver}
        watching={watching}
        // Offered when the adapter carries takeback and this page renders its
        // takeback events, while the game is unfinished: the engine refuses a
        // takeback after the game has ended (`game/takeback.rs`).
        onRequestTakeback={
          supportsTakeback(adapter) && receivesAdapterEvents && mode !== "spectate" && !gameOver
            ? handleRequestTakeback
            : undefined
        }
        takebackAudience={hasRemoteHumans(storeGameMode) ? "table" : "solo"}
        showSandboxTools={sandboxToolsAvailable}
        onSandboxToolsClick={() => useUiStore.getState().openSandboxTools()}
        debugInteractionMode={debugInteractionMode}
        onToggleDebugInteractionMode={sandboxToolsAvailable ? toggleDebugInteractionMode : undefined}
        debugClickModeButtonVisible={debugClickModeButtonVisible}
        onToggleDebugClickModeButtonVisible={toggleDebugClickModeButtonVisible}
        showReportCard={canReportCard}
        onReportCardClick={() => useUiStore.getState().openCardReportDialog()}
      />
      {/* Share the viewport stacking order with arrow portals while keeping
          the board's paint containment and the overlay subtree mounted. */}
      {createPortal(
        <div ref={overlayRootRef} className="game-no-select text-white" style={gamePageStyle}>
          <HelpSheet />
          <CardReportDialog returnFocusRef={gameMenuTriggerRef} />

          {/* The page's toast surface, not an online-only one: solo games raise
              toasts too (the native-engine fallback notice). Only online games get
              a Retry — reloading re-dials the server, but a solo game has nothing
              to re-dial and would just restart itself. */}
          <ConnectionToast
            onRetry={isOnlineMode ? () => window.location.reload() : undefined}
            onSettings={() => openPreferences()}
          />



          {/*
            Opponent-disconnected overlay for server (WS) games. The live
            "N seconds to forfeit" countdown lives on `ConnectionToast`, keyed
            by player — this modal just communicates the blocking/paused state
            of the game screen. P2P games use `DisconnectChoiceDialog` +
            `PausedBanner` instead (see adapter §4).
          */}
          {opponentDisconnected && !pauseReason && (
            <div className="fixed inset-0 z-50 flex items-center justify-center">
              <div className="absolute inset-0 bg-black/60" />
              <div className="relative z-10 w-full max-w-sm rounded-[12px] border border-yellow-400/30 bg-[#0b1020] p-6 text-center shadow-[0_18px_48px_rgba(0,0,0,0.48)]">
                <h2 className="mb-2 text-lg font-bold text-yellow-400">
                  {t("gamePage.opponentDisconnected.title")}
                </h2>
                <p className="text-sm text-gray-300">
                  {t("gamePage.opponentDisconnected.body")}
                </p>
              </div>
            </div>
          )}

          {/* P2P pause banner — visible to everyone while paused. */}
          <PausedBanner
            isVisible={pauseReason !== null}
            reason={pauseReason ?? ""}
            onResume={isP2PHost && adapter instanceof P2PHostAdapter ? handleResumeP2P : undefined}
          />

          {/* P2P host-only disconnect decision modal. */}
          {(isP2PHost || (mode === "draft-match" && adapter instanceof P2PHostAdapter)) && disconnectChoice !== null && (
            <DisconnectChoiceDialog
              isOpen
              playerLabel={getOpponentDisplayName(disconnectChoice.playerId)}
              gracePeriodMs={disconnectChoice.gracePeriodMs}
              onPauseAndWait={() => {
                const adapter = useGameStore.getState().adapter as
                  | { holdForReconnect?: (pid: number) => void }
                  | null;
                adapter?.holdForReconnect?.(disconnectChoice.playerId);
              }}
              onContinueWithout={() => {
                const adapter = useGameStore.getState().adapter as
                  | { concedeDisconnected?: (pid: number) => Promise<void> }
                  | null;
                void adapter?.concedeDisconnected?.(disconnectChoice.playerId);
              }}
              onDismiss={onDismissDisconnectChoice}
            />
          )}

          {/* Pre-game lobby progress (3-4p P2P only). */}
          {lobbyProgress !== null && (
            <LobbyProgress
              joined={lobbyProgress.joined}
              total={lobbyProgress.total}
              roomCode={hostGameCode ?? undefined}
            />
          )}

          {/* Card data missing modal */}
          {showCardDataMissing && (
            <CardDataMissingModal onContinue={onDismissCardDataMissing} />
          )}

          {/* cEDH bracket-violation blocking modal.
              Shown when the engine refuses game init because one or more decks
              are not declared cEDH (bracket 5) at a cEDH table.
              Covers the entire page — no game state is accessible behind it
              because the engine never initialised. */}
          {bracketViolationError && (
            <div
              className="fixed inset-0 z-50 flex items-center justify-center bg-black/80"
              role="dialog"
              aria-modal="true"
              aria-label={t("gameSetup.bracketViolation.title")}
              data-testid="bracket-violation-modal"
            >
              <div className="mx-4 max-w-md rounded-xl bg-gray-900 p-6 shadow-2xl ring-1 ring-rose-700/60">
                <h2 className="mb-2 text-lg font-bold text-rose-400">
                  {t("gameSetup.bracketViolation.title")}
                </h2>
                <p className="mb-4 text-sm text-gray-300">{bracketViolationError}</p>
                <p className="mb-6 text-xs text-gray-500">
                  {t("gameSetup.bracketViolation.body")}
                </p>
                <button
                  onClick={onDismissBracketViolation}
                  className="w-full rounded-lg bg-rose-700 py-2 text-sm font-semibold text-white transition hover:bg-rose-600"
                >
                  {t("gameSetup.bracketViolation.returnToSetup")}
                </button>
              </div>
            </div>
          )}

          {/* Resume-failed banner */}
          <AnimatePresence>
            {resumeResetReason && (
              <motion.div
                className="game-board-center-x fixed top-4 z-50 flex -translate-x-1/2 items-center gap-3 rounded-lg bg-amber-950 px-4 py-3 shadow-2xl ring-1 ring-amber-700/50"
                initial={{ opacity: 0, y: -20 }}
                animate={{ opacity: 1, y: 0 }}
                exit={{ opacity: 0, y: -20 }}
                transition={{ duration: 0.25 }}
              >
                <span className="text-sm text-amber-200">
                  {t("gamePage.resumeReset.message", { reason: resumeResetReason })}
                </span>
                <button
                  onClick={onDismissResumeReset}
                  className="rounded bg-amber-800 px-2.5 py-1 text-xs font-semibold text-amber-100 transition hover:bg-amber-700"
                >
                  {t("gamePage.actions.ok")}
                </button>
              </motion.div>
            )}
          </AnimatePresence>

          {/* Overlay layers */}
          <DebugPanel
            aiDecisionDiagnosticsAvailable={supportsAiDecisionDiagnostics(adapter)}
          />
          <AiDecisionOverlay
            receipt={aiDecisionReceipt}
            visible={aiDecisionCaptureEnabled}
            onClose={() => setAiDecisionCaptureEnabled(false)}
          />
          <ResolutionProgressOverlay />
          <RespondToShortcutWatchOverlay />

          {preferencesOpen && (
            <PreferencesModal
              onClose={() => setPreferencesOpen(null)}
              initialTab={preferencesOpen.tab}
              highlight={preferencesOpen.highlight}
              returnFocusRef={preferencesReturnFocusRef}
            />
          )}

          {boardContextMenu && (
            <BoardContextMenu
              x={boardContextMenu.x}
              y={boardContextMenu.y}
              onClose={() => setBoardContextMenu(null)}
              onChangeBackground={() =>
                openPreferences({ tab: "gameplay", highlight: "board-background" })
              }
              onCustomizeLayout={() => useUiStore.getState().setFlexEditMode(true)}
              onToggleGameLog={() => useUiStore.getState().toggleLogPanel()}
              onToggleDebugLog={() => useUiStore.getState().toggleDebugPanel()}
              onReportCard={
                canReportCard ? () => useUiStore.getState().openCardReportDialog() : undefined
              }
            />
          )}

          <DebugCardContextMenu surface="game" />
          <DebugLibraryViewer returnFocusRef={gameMenuTriggerRef} />

          {/* Animation overlay (above board, below modals) */}
          <AnimationOverlay containerRef={containerRef} />
          {/* Committed triggered-ability tags on their battlefield sources */}
          <TriggerTagLayer />
          {/* Transformed and turned-face-up cards turning over on the board */}
          <CardTurnLayer />
          {/* Attachments showing themselves on their host, then sinking behind it */}
          <AttachLayer />
          <MeldPictureProbes />
          <TargetsIllegalNoticeLayer />
          <PreventionShieldLayer />
          <TargetsIllegalAnnouncer />
          <MomentAnnouncer />
          {/* Multi-card top-of-library reveal (CR 701.20b), e.g. Lead the Stampede */}
          <RevealOverlay />
          <TurnBanner />
          <DiceRollOverlay />
          <ScryOutcomeOverlay />
          <UnActionsHost />

          <ArrowLayer />
          {/* Per-attacker "needs N blockers" badges (menace / "blocked by N or more").
              Self-gates: renders nothing unless the local player is assigning blockers
              to attackers that carry a minimum-blocker requirement. */}
          <BlockRequirementBadges />

          {/* Per-creature must-attack / can't-attack and must-block / can't-block
              badges (CR 508.1c/d, CR 509.1b/c). Each self-gates: renders nothing
              unless the local player is at the matching declare step and the engine
              supplied constraints. Display-only. */}
          <AttackRequirementBadges />
          <BlockerConstraintBadges />

          {/* WaitingFor-driven prompt overlays (only for human player).
              Wrapped in DialogHost so any active dialog can be peeked away to
              reveal the battlefield underneath; peek state resets on every
              new WaitingFor so a fresh prompt is always visible. */}
          {/* Eye to Eye / Mouth to Mouth: real-time clicking contest + result banner. */}
          <ContestOverlay />

          <DialogHost
            viewers={
              <>
                {/* Ability choice picker (planeswalkers, multi-ability permanents) */}
                <AbilityChoiceModal />

                {/* Player-attached Aura viewer (Curse cycle, Paradox Haze, etc.).
                    Mounted here — not from inside HudPlate where the badge lives —
                    so the dialog's `fixed inset-0` shell anchors to the viewport
                    instead of HudPlate's transform-CB bounding box. */}
                <PlayerEnchantmentsDialog />

                {/* Archenemy scheme viewer, opened from ArchenemyPanel. */}
                <SchemesDialog />
              </>
            }
          >
            {waitingFor != null &&
              isClickThroughWaitingFor(waitingFor, objects) &&
              canActForWaitingState && <TargetingOverlay boardRef={containerRef} playerHud={playerHudElement} />}
            {waitingFor != null &&
              MANA_PAYMENT_WAITING_FOR_TYPES.has(waitingFor.type) &&
              canActForWaitingState && <ManaPaymentUI />}
            {waitingFor?.type === "ManaSourceSelection" &&
              canActForWaitingState && <ManaSourceSelectionUI />}
            {waitingFor?.type === "ChooseXValue" &&
              canActForWaitingState && <ChooseXValueUI />}
            {waitingFor?.type === "PayAmountChoice" &&
              canActForWaitingState && <PayAmountChoiceUI />}
            {waitingFor?.type === "AssistPayment" &&
              canActForWaitingState && <AssistPaymentUI />}
            {waitingFor?.type === "ReplacementChoice" &&
              canActForWaitingState && <ReplacementModal />}
            {canActForWaitingState && <ResolveAllConsentModal />}
            {waitingFor?.type === "OrderTriggers" &&
              canActForWaitingState && <TriggerOrderModal />}
            {waitingFor?.type === "OrderCostReductions" &&
              canActForWaitingState && <CostReductionOrderModal />}
            <BattleProtectorModal />
            <MeldChoiceModal />
            <AssistChoosePlayerModal />
            <ClashOpponentModal />
            <ZoneOpponentChooserModal />
            <PileOpponentModal />
            <AnnouncingOpponentModal />
            <GiftRecipientModal />
            <DrawStepOrderModal />
            <EntryControllerModal />
            <ReplacementDecisionOrderModal />
            <TributeModal />
            <CombatTaxModal />
            <AlternativeCostModal />
            <CastingVariantModal />
            <PermanentTypeSlotModal />
            <ModeChoiceModal />
            <DeclareShortcutModal />
            <RespondToShortcutModal />
            <PrecastCopyShortcutOfferModal />
            <RespondToPrecastCopyShortcutModal />
            <ChooseOneOfBranchModal />
            <LifeRedistributionModal />
            <AdventureCastModal />
            <CascadeChoiceModal />
            <RippleRevealChoiceModal />
            <SpellbookDraftModal />
            <FreeCastWindowModal />
            <ModalFaceModal />
            <MiracleRevealModal />
            {waitingFor?.type === "SpliceOffer" &&
              canActForWaitingState && (
                <SpliceOfferModal />
              )}

            {/* Scry/Dig/Surveil card choice modal */}
            <CardChoiceModal />

            {/* Permanent-attachment fan (Equipment / Aura / Fortification on a
                battlefield object): a centered spread of the host + attachments,
                each with its live selection affordance. Opened by clicking a
                permanent-with-attachments during a target/board-choice prompt or by
                the host's ⧉ badge. Self-portals to document.body, so its mount point
                here is incidental. */}
            <AttachmentFan />

            {/* Optional additional cost choice (kicker, blight, "or pay") */}
            {waitingFor?.type === "OptionalCostChoice" &&
              canActForWaitingState && (
                <OptionalCostModal />
              )}

            {/* Defiler cycle — optional life payment for mana reduction */}
            {waitingFor?.type === "DefilerPayment" &&
              canActForWaitingState && (
                <DefilerPaymentModal />
              )}

            {/* Optional effect choice ("You may X") / Opponent may choice */}
            {(waitingFor?.type === "OptionalEffectChoice" || waitingFor?.type === "OpponentMayChoice") &&
              canActForWaitingState && (
                <OptionalEffectModal />
              )}

            {/* Optional immediate payment branch ("discard a card or pay {2}") */}
            {waitingFor?.type === "ResolutionOptionalPaymentChoice" && (
              <ResolutionOptionalPaymentModal />
            )}

            {/* CR 401.4: Owner puts permanent on top or bottom of library */}
            {(waitingFor?.type === "TopOrBottomChoice" || waitingFor?.type === "ClashCardPlacement") &&
              canActForWaitingState && (
                <TopOrBottomModal />
              )}

            {/* CR 702.140c + CR 731.2a: mutate spell controller chooses top/bottom */}
            {waitingFor?.type === "MutateMergeChoice" &&
              canActForWaitingState && (
                <MutateMergeModal />
              )}

            {/* CR 702.99a: cipher spell controller chooses a creature to encode on */}
            {waitingFor?.type === "CipherEncodeChoice" &&
              canActForWaitingState && (
                <CipherEncodeModal />
              )}

            {/* CR 701.43d: Optional "exert as it attacks" choice (Combat Celebrant). */}
            {waitingFor?.type === "ExertChoice" &&
              canActForWaitingState && (
                <ExertChoiceModal />
              )}

            {/* CR 702.154a: Optional Enlist tap choice during declare attackers. */}
            {waitingFor?.type === "EnlistChoice" &&
              canActForWaitingState && (
                <EnlistChoiceModal />
              )}

            {/* Unless payment choice ("Counter unless you pay {X}") */}
            {waitingFor?.type === "UnlessPayment" &&
              canActForWaitingState && (
                <UnlessPaymentPanel />
              )}

            {/* CR 118.12a: Disjunctive unless-cost choice (Tergrid's Lantern). */}
            {waitingFor?.type === "UnlessPaymentChooseCost" &&
              canActForWaitingState && (
                <UnlessPaymentChooseCostModal />
              )}
            {waitingFor?.type === "ActivationCostOneOfChoice" &&
              canActForWaitingState && (
                <ActivationCostOneOfChoiceModal />
              )}
          </DialogHost>

          {/* Graveyard/exile viewer mounts after DialogHost so its z-[60] shell
              paints above prompt overlays (issue #2387: retrace / graveyard cast). */}
          {viewingZone && (
            <ZoneViewer
              zone={viewingZone.zone}
              playerId={viewingZone.playerId}
              onClose={handleZoneViewerClose}
              onPrepareActionClose={prepareZoneViewerActionClose}
              returnFocusRef={resolvedZoneViewerReturnFocusRef}
            />
          )}

          {!watching && waitingFor?.type === "CompanionReveal" &&
            waitingFor.data.player === playerId && (
              <CompanionRevealPrompt
                eligibleCompanions={waitingFor.data.eligible_companions}
                onChoose={handleDeclareCompanion}
              />
            )}

          {/* CR 103.5: Simultaneous mulligan — render this player's modal iff
              they are in the pending set. Each player decides independently.
              Held back until the CR 103.1 starting-player contest finishes so the
              dice aren't hidden behind this modal. */}
          {!watching && waitingFor?.type === "MulliganDecision" &&
            !startingContestActive &&
            (() => {
              const entry = waitingFor.data.pending.find(
                (e) => e.player === playerId,
              );
              if (!entry) return null;
              // CR 103.5b: bottoming is folded into the MulliganDecision variant as
              // a per-entry BottomCards sub-phase resolved at this player's own
              // declare point.
              if (entry.phase.type === "BottomCards") {
                return (
                  <MulliganBottomCardsPrompt
                    playerId={entry.player}
                    count={entry.phase.count}
                    openingHandBottom={false}
                    excludedCardId={
                      entry.phase.then.type === "UseSerumPowder"
                        ? entry.phase.then.object_id
                        : undefined
                    }
                    onChoose={handleBottomCards}
                  />
                );
              }
              return (
                <MulliganDecisionPrompt
                  playerId={entry.player}
                  mulliganCount={entry.mulligan_count}
                  freeFirstMulligan={waitingFor.data.free_first_mulligan}
                  onChoose={handleMulliganChoice}
                />
              );
            })()}

          {!watching && waitingFor?.type === "MulliganDecision" &&
            !startingContestActive &&
            !waitingFor.data.pending.some((e) => e.player === playerId) && (
              <div className="fixed inset-0 z-50 flex items-center justify-center">
                <div className="absolute inset-0 bg-[radial-gradient(circle_at_top,rgba(31,41,55,0.55),rgba(2,6,23,0.92)_58%,rgba(2,6,23,0.98))]" />
                <div className="relative text-center">
                  <p className="text-base font-semibold text-white">
                    {t("gamePage.mulligan.opponentDeciding")}
                  </p>
                </div>
              </div>
            )}

          {!watching && waitingFor?.type === "OpeningHandBottomCards" &&
            (() => {
              const entry = waitingFor.data.pending.find(
                (e) => e.player === playerId,
              );
              if (!entry) return null;
              return (
                <MulliganBottomCardsPrompt
                  playerId={entry.player}
                  count={entry.count}
                  openingHandBottom
                  onChoose={handleBottomCards}
                />
              );
            })()}

          {!watching && waitingFor?.type === "BetweenGamesSideboard" &&
            waitingFor.data.player === playerId &&
            (() => {
              const pool = deckPools?.find((p) => p.player === playerId);
              if (!pool) return null;
              return (
                <BetweenGamesSideboardModal
                  pool={pool}
                  gameNumber={waitingFor.data.game_number}
                  score={waitingFor.data.score}
                  minMainDeckSize={waitingFor.data.min_main_deck_size}
                  maxSideboardSize={waitingFor.data.max_sideboard_size}
                  onSubmit={handleSubmitSideboard}
                />
              );
            })()}

          {waitingFor?.type === "BetweenGamesChoosePlayDraw" &&
            canActForWaitingState && (
              <ChoiceModal
                title={t("gamePage.playDraw.title", { gameNumber: waitingFor.data.game_number })}
                subtitle={t("gamePage.playDraw.matchScore", {
                  p0Wins: waitingFor.data.score.p0_wins,
                  p1Wins: waitingFor.data.score.p1_wins,
                })}
                options={[
                  {
                    id: "play",
                    label: t("gamePage.playDraw.playFirst"),
                    description: t("gamePage.playDraw.playFirstDescription"),
                  },
                  {
                    id: "draw",
                    label: t("gamePage.playDraw.drawFirst"),
                    description: t("gamePage.playDraw.drawFirstDescription"),
                  },
                ]}
                onChoose={(id) => handleChoosePlayDraw(id === "play")}
              />
            )}

          {/* CR 103.1: the chooser names the seat that takes the first turn, once
              the starting-player contest has finished. */}
          {waitingFor?.type === "ChooseStartingPlayer" &&
            !startingContestActive &&
            canActForWaitingState && (
              <ChoiceModal
                title={t("gamePage.startingPlayer.title")}
                options={waitingFor.data.candidates.map((seat) =>
                  seat === playerId
                    ? {
                        id: String(seat),
                        label: t("gamePage.playDraw.playFirst"),
                        description: t("gamePage.playDraw.playFirstDescription"),
                      }
                    : {
                        id: String(seat),
                        label: t("gamePage.startingPlayer.playerPlaysFirst", {
                          name: getOpponentDisplayName(seat),
                        }),
                      },
                )}
                onChoose={(id) =>
                  dispatch({ type: "ChooseStartingPlayer", data: { player: Number(id) } })
                }
              />
            )}

          {!watching && waitingFor?.type === "ChooseStartingPlayer" &&
            !startingContestActive &&
            !canActForWaitingState && (
              <div className="fixed inset-0 z-50 flex items-center justify-center">
                <div className="absolute inset-0 bg-[radial-gradient(circle_at_top,rgba(31,41,55,0.55),rgba(2,6,23,0.92)_58%,rgba(2,6,23,0.98))]" />
                <div className="relative text-center">
                  <p className="text-base font-semibold text-white">
                    {t("gamePage.startingPlayer.opponentChoosing", {
                      name: getOpponentDisplayName(waitingFor.data.player),
                    })}
                  </p>
                </div>
              </div>
            )}

          {/* Multiplayer UX overlays */}
          <TakebackRequestDialog
            isOpen={pendingTakeback !== null
              && (pendingTakeback.requester === playerId || pendingTakeback.voters.includes(playerId))}
            requesterName={pendingTakeback?.requesterName ?? ""}
            isOwnRequest={pendingTakeback?.requester === playerId}
            onApprove={() => handleRespondTakeback(true)}
            onDecline={() => handleRespondTakeback(false)}
            onCancel={handleCancelTakeback}
          />
          {isOnlineMode && (
            <>
              <ConcedeDialog
                isOpen={showConcedeDialog}
                gameAction={{
                  kind: "game",
                  consequence: isBestOfThree ? "best-of-three-game" : "ordinary-game",
                  onConfirm: handleConcede,
                }}
                matchAction={
                  supportsMatchConcede(adapter) && isBestOfThree
                    ? { kind: "match", onConfirm: handleMatchConcede }
                    : undefined
                }
                onCancel={onHideConcedeDialog}
                returnFocusRef={gameMenuTriggerRef}
              />
              {!isSpectatorMode && (
                <EmoteOverlay
                  onSendEmote={handleSendEmote}
                  receivedEmote={receivedEmote}
                />
              )}
              {/* Per-player timer display */}
              {Object.entries(timerRemaining).map(([pid, secs]) =>
                secs > 0 ? (
                  <div
                    key={pid}
                    className={`fixed z-30 text-xs font-mono font-bold ${
                      Number(pid) === playerId
                        ? "game-board-center-x bottom-40 -translate-x-1/2 text-amber-400"
                        : "game-board-center-x top-16 -translate-x-1/2 text-red-400"
                    }`}
                  >
                    {Math.floor(secs / 60)}:{String(secs % 60).padStart(2, "0")}
                  </div>
                ) : null,
              )}
            </>
          )}

          {gameOver && (
            <GameOverScreen
              presented={endingPresented}
              winner={waitingFor.data.winner}
              mode={mode}
              seatMode={seatMode}
              isOnlineMode={isOnlineMode}
              gameStartedAt={gameStartedAt}
              terminalReason={terminalReason}
            />
          )}

          {/* Issue #311: Fail-loud safety net for orphan WaitingFor states.
              Renders only when (a) the engine is waiting on the local player
              and (b) the WaitingFor type has no UI handler in the frontend.
              Without this, an unknown WaitingFor would silently hang the game
              with no way to escape — see UnhandledWaitingForModal for details. */}
          <UnhandledWaitingForModal
            onExit={handleUnhandledExit}
            exitLabel={isOnlineMode ? t("gamePage.actions.concedeGame") : t("gamePage.actions.returnToMenuLower")}
          />
        </div>,
        document.body,
      )}
      </div>
      <GameLogPanel />
      {/* This is a peer of the board and log columns: a preview opened from a
          log card must not be clipped by the paint-contained board column. */}
      <GameCardPreview />
    </div>
  );
}

// ── Mulligan Bottom Cards ─────────────────────────────────────────────────

interface MulliganBottomCardsPromptProps {
  playerId: number;
  count: number;
  openingHandBottom?: boolean;
  // CR 103.5b: when this bottom obligation completes into UseSerumPowder, the
  // earmarked Powder object must stay in hand to be exiled by its own effect,
  // so it is not selectable as a bottomed card (the engine rejects it too).
  excludedCardId?: ObjectId;
  onChoose: (id: string) => void;
}

interface MulliganDecisionPromptProps {
  playerId: number;
  mulliganCount: number;
  freeFirstMulligan: boolean;
  onChoose: (id: string) => void;
}

// CR 103.1: engine-provided play/draw label keys; `satisfies` makes a new
// engine variant a type error here.
const PLAY_DRAW_LABEL_KEYS = {
  OnThePlay: "gamePage.mulligan.onThePlay",
  OnTheDraw: "gamePage.mulligan.onTheDraw",
} as const satisfies Record<PlayDrawPosition, ParseKeys<"game">>;

/** The viewer's engine-provided opening turn position (CR 103.1). Formats only. */
function OpeningTurnPosition() {
  const { t } = useTranslation("game");
  const playDraw = useGameStore((s) => s.gameState?.derived?.viewer_play_draw);
  const turnNumber = useGameStore((s) => s.gameState?.derived?.viewer_turn_number);
  const label = playDraw
    ? t(PLAY_DRAW_LABEL_KEYS[playDraw])
    : turnNumber != null
      ? t("gamePage.mulligan.takeTurn", { turn: turnNumber })
      : null;
  if (!label) return null;
  return (
    <div className="mulligan-turn-position mt-1 inline-flex w-fit items-center rounded-full border border-cyan-400/30 bg-cyan-400/10 px-2.5 py-0.5 text-xs font-semibold text-cyan-200">
      {label}
    </div>
  );
}

interface MulliganPanelProps {
  eyebrow: string;
  title: string;
  subtitle: string;
  children: React.ReactNode;
  footer?: React.ReactNode;
  scale?: "screen";
  dealing?: boolean;
}

function MulliganPanel({
  eyebrow,
  title,
  subtitle,
  children,
  footer,
  scale,
  dealing = false,
}: MulliganPanelProps) {
  // Reuse the DialogHost peek affordance so the player can slide the (large)
  // mulligan modal out of the way to see the table — identical collapse
  // muscle-memory to engine dialogs, via the shared slide math + tab components.
  const { peeked, togglePeek, setPeeked, isNarrow, slideTransform } = useModalPeek();
  const titleId = useId();

  return (
    <>
    <div
      className="fixed inset-0 z-50 overflow-x-hidden overflow-y-auto pl-[calc(0.5rem_+_env(safe-area-inset-left,0px))] pr-[calc(0.5rem_+_env(safe-area-inset-right,0px))] py-2 lg:pl-[calc(1rem*var(--mulligan-panel-scale)_+_env(safe-area-inset-left,0px))] lg:pr-[calc(1rem*var(--mulligan-panel-scale)_+_env(safe-area-inset-right,0px))] lg:py-[calc(1.5rem*var(--mulligan-panel-scale))]"
      data-mulligan-panel={peeked ? "peeked" : "open"}
      style={{
        pointerEvents: peeked ? "none" : undefined,
        "--mulligan-panel-scale": scale === "screen" ? "var(--screen-scale)" : 1,
      } as React.CSSProperties}
    >
      <motion.div
        className="absolute inset-0 bg-[radial-gradient(circle_at_top,rgba(31,41,55,0.55),rgba(2,6,23,0.92)_58%,rgba(2,6,23,0.98))]"
        animate={{ opacity: peeked ? 0 : 1 }}
        transition={{ duration: 0.24, ease: "easeOut" }}
      />
      <div className="relative flex min-h-full items-center justify-center pb-[env(safe-area-inset-bottom)] pt-[env(safe-area-inset-top)]">
        {/* Grow with the card row so a whole hand shows without scrolling when
            the viewport fits it, with a minimum of 72rem before scaling.
            Below that, cap the dialog at the viewport and scroll the row. */}
        {/* A non-modal dialog, so useKeyboardShortcuts leaves Enter/Space to
            the panel's controls; no aria-modal because it can be peeked away. */}
        <motion.div
          className="card-scale-reset pointer-events-auto relative z-10 w-fit min-w-[min(100%,calc(72rem*var(--mulligan-panel-scale)))] max-w-full"
          role="dialog"
          aria-labelledby={titleId}
          initial={{ opacity: 0, y: 18, scale: 0.98 }}
          animate={{ opacity: 1, scale: 1, ...slideTransform }}
          transition={{ duration: 0.24, ease: "easeOut" }}
        >
          {/* The capped card faces scale with their chrome. Keep the peek
              transform outside the zoom (it moves in viewport coordinates),
              and don't zoom nested chrome such as the art fallback twice. */}
          <div className={`relative [zoom:var(--mulligan-panel-scale)] ${scale === "screen" ? "[--screen-scale:1]" : ""}`}>
            <div className="flex w-full flex-col overflow-hidden rounded-[12px] border border-white/10 bg-[#0b1020] shadow-[0_18px_48px_rgba(0,0,0,0.48)]">
              <div className="modal-header-compact mulligan-header border-b border-white/10">
                <div className="modal-eyebrow uppercase tracking-[0.24em] text-slate-500">
                  {eyebrow}
                </div>
                <h2 id={titleId} className="font-semibold text-white">
                  {title}
                </h2>
                <p className="modal-subtitle max-w-2xl text-slate-400">
                  {subtitle}
                </p>
                <OpeningTurnPosition />
              </div>

              <div inert={dealing} className="flex flex-1 flex-col px-2 py-2 lg:px-5 lg:py-5 [@media(min-width:640px)]:pr-[1.75rem] [@media(min-width:640px)]:pointer-coarse:pr-[max(36px,1.75rem_+_8px)]">{children}</div>

              {footer && (
                <div inert={dealing} className="border-t border-white/10 bg-black/15 px-3 py-2 lg:px-6 lg:py-4">
                  {footer}
                </div>
              )}
            </div>
            <PeekTab
              direction={isNarrow ? "bottom" : "right"}
              placement="mulligan"
              onClick={togglePeek}
            />
          </div>
        </motion.div>
      </div>
    </div>
    {/* Sibling of the (pointer-events:none while peeked) overlay so the restore
        tab itself stays clickable and board taps pass through behind it. */}
    {peeked && (
      <PeekRestoreTab
        direction={isNarrow ? "bottom" : "right"}
        onClick={() => setPeeked(false)}
      />
    )}
    </>
  );
}

/** Decorative fade and chevron over a card row edge: no pointer events, no focus stop.
 *  Kept below the selected (z-40) and hovered (z-50) cards so the selection badge stays clear. */
function RowEdgeHint({ side }: { side: "left" | "right" }) {
  return (
    <div
      aria-hidden="true"
      data-card-row-edge={side}
      className={`pointer-events-none absolute inset-y-0 z-30 hidden w-10 items-center touch-phone:flex ${
        side === "left"
          ? "left-0 justify-start bg-gradient-to-r from-[#0b1020] to-transparent pl-1"
          : "right-0 justify-end bg-gradient-to-l from-[#0b1020] to-transparent pr-1"
      }`}
    >
      <svg viewBox="0 0 20 20" fill="currentColor" className="h-4 w-4 text-white/75">
        <path
          fillRule="evenodd"
          clipRule="evenodd"
          d={side === "left"
            ? "M11.78 5.22a.75.75 0 0 1 0 1.06L8.06 10l3.72 3.72a.75.75 0 1 1-1.06 1.06l-4.25-4.25a.75.75 0 0 1 0-1.06l4.25-4.25a.75.75 0 0 1 1.06 0Z"
            : "M8.22 5.22a.75.75 0 0 1 1.06 0l4.25 4.25a.75.75 0 0 1 0 1.06l-4.25 4.25a.75.75 0 1 1-1.06-1.06L11.94 10 8.22 6.28a.75.75 0 0 1 0-1.06Z"}
        />
      </svg>
    </div>
  );
}

/** The frame matches the scroll viewport's edges, without the modal card area's padding. */
function OpeningHandCardRow({ children, scrollerClassName = "" }: {
  children: React.ReactNode;
  scrollerClassName?: string;
}) {
  const row = useRef<HTMLDivElement>(null);
  const [left, setLeft] = useState(false);
  const [right, setRight] = useState(false);

  // Track overflow at any size; only the CSS variant decides when hints are visible.
  useEffect(() => {
    const el = row.current;
    if (!el) return;
    const update = () => {
      // The row's own padding holds no card.
      const inset = 1 + parseFloat(getComputedStyle(el.firstElementChild ?? el).paddingLeft);
      setLeft(el.scrollLeft > inset);
      setRight(el.scrollLeft < el.scrollWidth - el.clientWidth - inset);
    };
    update();
    el.addEventListener("scroll", update, { passive: true });
    const observer = typeof ResizeObserver === "undefined" ? null : new ResizeObserver(update);
    if (observer) {
      observer.observe(el);
      for (const child of Array.from(el.children)) observer.observe(child);
    }
    return () => {
      el.removeEventListener("scroll", update);
      observer?.disconnect();
    };
  }, []);

  return (
    <div className="relative w-full min-w-0">
      <div ref={row} className={`overflow-x-auto ${scrollerClassName}`}>{children}</div>
      {left && <RowEdgeHint side="left" />}
      {right && <RowEdgeHint side="right" />}
    </div>
  );
}

function MulliganDecisionPrompt({
  playerId,
  mulliganCount,
  freeFirstMulligan,
  onChoose,
}: MulliganDecisionPromptProps) {
  const { t } = useTranslation("game");
  const player = useGameStore((s) => s.gameState?.players[playerId]);
  const objects = useGameStore((s) => s.gameState?.objects);
  const legalActions = useGameStore((s) => s.legalActions);
  const hoverProps = useInspectHoverProps(undefined, "pointerHover");
  const drawVeils = useAnimationStore((s) => s.drawVeils);
  const instant = usePreferencesStore((s) => s.animationSpeedMultiplier <= 0) || skipsDrawMotion();
  // Key the completion to the dealt hand, so redraws lock immediately even
  // when this prompt stays mounted (free reveals and Serum Powder included).
  // Buttons show once every card has landed, or at once for an empty hand.
  // Keyed by occurrence (id + incarnation, CR 400.7): a card that left and came
  // back under the same id is a new card and deals again.
  const handKey = player?.hand.map((id) => `${id}:${objects?.[id]?.incarnation ?? 0}`).join(",") ?? "";
  // Each new hand key remounts the cards and replays the deal, so a completion
  // recorded for an earlier generation of the same key (A → B → A) is dropped.
  const [dealGeneration, setDealGeneration] = useState(handKey);
  // A card arrives by its own entrance, or by the draw flight that stands in for it.
  const [arrived, setArrived] = useState<{ hand: string; ids: ReadonlySet<ObjectId> }>({ hand: handKey, ids: new Set() });
  const arrive = (ids: readonly ObjectId[]) => setArrived((previous) => previous.hand === handKey
    ? { hand: handKey, ids: new Set([...previous.ids, ...ids]) }
    : previous);
  if (dealGeneration !== handKey) {
    setDealGeneration(handKey);
    setArrived({ hand: handKey, ids: new Set() });
  }
  const dealt = player?.hand.filter((id) => objects?.[id]) ?? [];
  const flying = dealt.filter((id) => drawVeils.has(id));
  if (arrived.hand === handKey && flying.some((id) => !arrived.ids.has(id))) arrive(flying);
  const buttonsVisible = flying.length === 0 && (
    instant || (arrived.hand === handKey && dealt.every((id) => arrived.ids.has(id)))
  );

  // Engine rule (CR 103.5 + 103.5c): bottom_count_on_keep = mulligan_count - (free_first ? 1 : 0).
  // The *next* mulligan is "free" iff applying that formula at mulligan_count + 1 yields 0.
  const bottomOnKeep = Math.max(0, mulliganCount - (freeFirstMulligan ? 1 : 0));
  const nextMulliganFree = freeFirstMulligan && mulliganCount === 0;
  const nextHandSize = 7 - Math.max(0, mulliganCount + 1 - (freeFirstMulligan ? 1 : 0));

  // CR 103.5b + Serum Powder Oracle text: surface one button per legal
  // `UseSerumPowder` action the engine has already enumerated. The engine
  // (`ai_support::candidates::serum_powders_in_hand`) is the single authority
  // for which hand object qualifies — the FE must not duplicate the
  // name-match check. Each candidate carries an `object_id` whose display
  // name comes from `objects[id]?.name`.
  const serumPowderIds: number[] = legalActions
    .map((a) =>
      a.type === "MulliganDecision" && a.data.choice.type === "UseSerumPowder"
        ? a.data.choice.data.object_id
        : null,
    )
    .filter((oid): oid is number => oid !== null);

  // CR 103.5 as modified by the Dandan free-reveal rule: the engine
  // (`mulligan::free_reveal_offered`) decides whether the hand qualifies and
  // enumerates the action; the FE only shows the button for an issued action.
  const freeRevealOffered = legalActions.some(
    (a) => a.type === "MulliganDecision" && a.data.choice.type === "FreeReveal",
  );

  if (!player || !objects) {
    const fallbackOptions = [
      {
        id: "keep",
        label: t("gamePage.mulligan.keepHand"),
        description:
          bottomOnKeep > 0
            ? t("gamePage.mulligan.putOnBottom", { count: bottomOnKeep })
            : t("gamePage.mulligan.noCardsToBottom"),
      },
      {
        id: "mulligan",
        label: nextMulliganFree
          ? t("gamePage.mulligan.freeMulligan")
          : t("gamePage.mulligan.mulligan"),
        description: nextMulliganFree
          ? t("gamePage.mulligan.shuffleDrawSevenFree")
          : t("gamePage.mulligan.shuffleDrawSevenAgain"),
      },
      ...(freeRevealOffered
        ? [
            {
              id: "freeReveal",
              label: t("gamePage.mulligan.freeReveal"),
              description: t("gamePage.mulligan.freeRevealDescription"),
            },
          ]
        : []),
      // CR 103.5b: A Powder option per legal `UseSerumPowder` candidate the
      // engine emitted. The button label uses the object's engine-provided
      // name so the FE never re-evaluates which hand objects qualify.
      ...serumPowderIds.map((oid) => ({
        id: `powder:${oid}`,
        label: t("gamePage.mulligan.usePowder", {
          name: objects?.[oid]?.name ?? "Serum Powder",
        }),
        description: t("gamePage.mulligan.powderDescription"),
      })),
    ];
    return (
      <ChoiceModal
        title={t("gamePage.mulligan.londonTitle", { count: mulliganCount })}
        options={fallbackOptions}
        onChoose={onChoose}
      />
    );
  }

  const handObjects = player.hand.map((id) => objects[id]).filter(Boolean);
  return (
    <MulliganPanel
      scale="screen"
      dealing={!buttonsVisible}
      eyebrow={
        mulliganCount > 0
          ? t("gamePage.mulligan.eyebrowMulligan", { count: mulliganCount })
          : t("gamePage.mulligan.eyebrowOpening")
      }
      title={t("gamePage.mulligan.reviewTitle")}
      subtitle={
        mulliganCount > 0
          ? bottomOnKeep > 0
            ? t("gamePage.mulligan.subtitleKeepWithBottom", { count: bottomOnKeep })
            : t("gamePage.mulligan.subtitleKeepFree")
          : nextMulliganFree
            ? t("gamePage.mulligan.subtitleOpeningFree")
            : t("gamePage.mulligan.subtitleOpeningOne")
      }
      footer={
        <AnimatePresence key={handKey}>
          {buttonsVisible && (
            <motion.div
              className="flex w-full flex-row items-center justify-end gap-2 lg:gap-3"
              initial={{ opacity: 0, y: 20 }}
              animate={{ opacity: 1, y: 0 }}
              transition={{ duration: 0.22 }}
            >
              <button
                onClick={() => onChoose("mulligan")}
                className="rounded-[10px] border border-white/12 bg-white/5 px-3 py-1.5 text-xs font-semibold text-slate-200 transition hover:bg-white/8 hover:text-white touch-phone:min-h-11 lg:min-h-11 lg:rounded-[16px] lg:px-5 lg:py-3 lg:text-base"
              >
                {nextMulliganFree
                  ? t("gamePage.mulligan.freeMulligan")
                  : t("gamePage.mulligan.mulliganTo", { count: nextHandSize })}
              </button>
              {freeRevealOffered && (
                <button
                  onClick={() => onChoose("freeReveal")}
                  className="rounded-[10px] border border-white/12 bg-white/5 px-3 py-1.5 text-xs font-semibold text-slate-200 transition hover:bg-white/8 hover:text-white touch-phone:min-h-11 lg:min-h-11 lg:rounded-[16px] lg:px-5 lg:py-3 lg:text-base"
                  title={t("gamePage.mulligan.freeRevealDescription")}
                >
                  {t("gamePage.mulligan.freeReveal")}
                </button>
              )}
              {/* CR 103.5b: One button per legal `UseSerumPowder` candidate
                  the engine surfaced. Name comes from engine-provided state. */}
              {serumPowderIds.map((oid) => (
                <button
                  key={oid}
                  onClick={() => onChoose(`powder:${oid}`)}
                  className="rounded-[10px] border border-amber-500/40 bg-amber-500/10 px-3 py-1.5 text-xs font-semibold text-amber-200 transition hover:bg-amber-500/20 hover:text-amber-100 touch-phone:min-h-11 lg:min-h-11 lg:rounded-[16px] lg:px-5 lg:py-3 lg:text-base"
                  title={t("gamePage.mulligan.powderTooltip")}
                >
                  {t("gamePage.mulligan.usePowder", {
                    name: objects?.[oid]?.name ?? "Serum Powder",
                  })}
                </button>
              ))}
              <button
                onClick={() => onChoose("keep")}
                className="rounded-[10px] bg-cyan-500 px-3 py-1.5 text-xs font-semibold text-slate-950 shadow-[0_14px_34px_rgba(6,182,212,0.28)] transition hover:bg-cyan-400 touch-phone:min-h-11 lg:min-h-11 lg:rounded-[16px] lg:px-5 lg:py-3 lg:text-base"
              >
                {t("gamePage.mulligan.keepHand")}
              </button>
            </motion.div>
          )}
        </AnimatePresence>
      }
    >
      <div
        className="modal-card-area relative flex min-h-0 flex-1 items-center justify-center"
        style={
          {
            "--card-w": "clamp(140px, 18vw, 257px)",
            "--card-h": "clamp(196px, 25.2vw, 360px)",
          } as React.CSSProperties
        }
      >
        <OpeningHandCardRow scrollerClassName="relative">
          <div data-draw-review-hand={playerId} className="mx-auto flex w-max min-w-full items-center justify-center px-2 sm:px-4">
            {handObjects.map((obj, index) => (
              <motion.div
                // Keyed to the deal too: a redraw that keeps a card (even the
                // last one) re-deals it, so its completion unlocks this hand.
                key={`${handKey}:${obj.id}`}
                data-draw-hand-card={obj.id}
                className="cursor-pointer flex-shrink-0 rounded-[18px] transition-shadow duration-200 hover:z-50 hover:shadow-[0_0_24px_rgba(56,189,248,0.22)]"
                style={{
                  marginLeft: index === 0 ? 0 : MULLIGAN_REVIEW_OVERLAP,
                  visibility: drawVeils.has(obj.id) ? "hidden" : undefined,
                }}
                initial={instant || drawVeils.has(obj.id) ? false : { opacity: 0, y: 80, scale: 0.8 }}
                animate={{ opacity: 1, y: 0, scale: 1 }}
                transition={{
                  delay: 0.1 + index * 0.08,
                  duration: 0.4,
                  ease: "easeOut",
                }}
                whileHover={buttonsVisible ? { scale: 1.06, y: -12 } : undefined}
                onAnimationComplete={() => {
                  // The entrances are staggered, so the last one completes the deal.
                  arrive(index === handObjects.length - 1 ? handObjects.map(({ id }) => id) : [obj.id]);
                }}
                {...(buttonsVisible ? hoverProps(obj.id) : {})}
              >
                <CardImage
                  cardName={obj.name}
                  ownerPrinting={obj.printing}
                  ownerPrintedRef={obj.printed_ref}
                  size="normal"
                  className="mulligan-card h-[clamp(200px,40vh,360px)] w-[clamp(143px,28.6vh,257px)]"
                />
              </motion.div>
            ))}
          </div>
        </OpeningHandCardRow>
      </div>
    </MulliganPanel>
  );
}

interface CompanionRevealPromptProps {
  eligibleCompanions: CompanionRevealChoice[];
  onChoose: (choice: CompanionRevealChoice | null) => void;
}

function CompanionRevealPrompt({
  eligibleCompanions,
  onChoose,
}: CompanionRevealPromptProps) {
  const { t } = useTranslation("game");
  const [buttonsVisible, setButtonsVisible] = useState(
    eligibleCompanions.length === 0,
  );

  return (
    <MulliganPanel
      eyebrow={t("gamePage.companion.eyebrow")}
      title={t("gamePage.companion.title")}
      subtitle={t("gamePage.companion.subtitle")}
      footer={
        <AnimatePresence>
          {buttonsVisible && (
            <motion.div
              className="flex w-full flex-row items-center justify-end gap-2 lg:gap-3"
              initial={{ opacity: 0, y: 20 }}
              animate={{ opacity: 1, y: 0 }}
              transition={{ duration: 0.22 }}
            >
              <button
                onClick={() => onChoose(null)}
                className="min-h-11 rounded-[10px] border border-white/12 bg-white/5 px-3 py-1.5 text-xs font-semibold text-slate-200 transition hover:bg-white/8 hover:text-white focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-amber-300 active:bg-white/12 lg:rounded-[16px] lg:px-5 lg:py-3 lg:text-base"
              >
                {t("gamePage.companion.decline")}
              </button>
              {eligibleCompanions.map((choice) => (
                <button
                  key={`${choice.name}-${choice.source.type}`}
                  onClick={() => onChoose(choice)}
                  className="min-h-11 rounded-[16px] bg-amber-500 px-5 py-3 text-sm font-semibold text-slate-950 shadow-[0_14px_34px_rgba(245,158,11,0.28)] transition hover:bg-amber-400 focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-amber-200 active:bg-amber-300 sm:text-base"
                >
                  {t("gamePage.companion.reveal", { name: choice.name })}
                </button>
              ))}
            </motion.div>
          )}
        </AnimatePresence>
      }
    >
      <div
        className="modal-card-area relative flex min-h-0 flex-1 items-center justify-center"
        style={
          {
            "--card-w": "clamp(140px, 18vw, 257px)",
            "--card-h": "clamp(196px, 25.2vw, 360px)",
          } as React.CSSProperties
        }
      >
        <OpeningHandCardRow>
          <div className="mx-auto flex w-max min-w-full items-center justify-center px-2 sm:px-4">
            {eligibleCompanions.map((choice, index) => (
              <motion.div
                key={`${choice.name}-${choice.source.type}`}
                className="flex-shrink-0 rounded-[18px] transition-shadow duration-200 hover:z-50 hover:shadow-[0_0_24px_rgba(245,158,11,0.22)]"
                style={{
                  marginLeft: index === 0 ? 0 : "clamp(-26px, -3vw, -16px)",
                }}
                initial={{ opacity: 0, y: 80, scale: 0.8 }}
                animate={{ opacity: 1, y: 0, scale: 1 }}
                transition={{
                  delay: 0.1 + index * 0.08,
                  duration: 0.4,
                  ease: "easeOut",
                }}
                whileHover={{ scale: 1.06, y: -12 }}
                onAnimationComplete={() => {
                  if (index === eligibleCompanions.length - 1)
                    setButtonsVisible(true);
                }}
              >
                <CardImage
                  cardName={choice.name}
                  size="normal"
                  className="mulligan-card h-[clamp(200px,40vh,360px)] w-[clamp(143px,28.6vh,257px)]"
                />
              </motion.div>
            ))}
          </div>
        </OpeningHandCardRow>
      </div>
    </MulliganPanel>
  );
}

function MulliganBottomCardsPrompt({
  playerId,
  count,
  openingHandBottom = false,
  excludedCardId,
  onChoose,
}: MulliganBottomCardsPromptProps) {
  const { t } = useTranslation("game");
  const player = useGameStore((s) => s.gameState?.players[playerId]);
  const objects = useGameStore((s) => s.gameState?.objects);
  const selectedCardIds = useUiStore((s) => s.selectedCardIds);
  // The shared selection keeps click age for capped eviction.
  const [placementOrder, setPlacementOrder] = useState<ObjectId[]>([]);
  const cycleSelectedCard = useUiStore((s) => s.cycleSelectedCard);
  const clearSelectedCards = useUiStore((s) => s.clearSelectedCards);
  const hoverProps = useInspectHoverProps(undefined, "pointerHover");
  // Cards whose deal animation has finished, by id. Tracking ids rather than
  // the last display index keeps the lock order-independent: a card dragged to
  // the end mid-deal cannot strand it. A card stays landed while it stays in
  // hand (its element is kept, so it never deals again); a card that joins the
  // hand, as a sandbox draw can, must land before the prompt unlocks.
  // Keyed by occurrence (id + incarnation, CR 400.7), so a card that leaves and
  // returns under the same id, even between two rendered snapshots, deals again.
  const [landedIds, setLandedIds] = useState<ReadonlySet<string>>(() => new Set());
  const toggleSelectedCard = useUiStore((s) => s.toggleSelectedCard);
  const handOccurrences = player?.hand.map((id) => `${id}:${objects?.[id]?.incarnation ?? 0}`).join(",") ?? "";
  const committedOccurrences = useRef(handOccurrences);

  // Issue #1546: `selectedCardIds` is a single store array shared with targeting,
  // convoke, and tap-for-mana overlays. If a prior overlay left a stale selection
  // (e.g. an Opening-Hand bottom prompt immediately followed by a Mulligan bottom
  // prompt, or game 2+ of a match), the bottoming selection starts already at the
  // cap and clicks appear unresponsive. Clear the shared selection on mount and
  // unmount, mirroring `TargetingOverlay`, so bottoming always begins empty.
  useEffect(() => {
    clearSelectedCards();
    return () => clearSelectedCards();
  }, [clearSelectedCards]);
  // A selection belongs to the occurrence that was clicked (CR 400.7). When a
  // selected card leaves the hand (a sandbox removal), or leaves and returns
  // under the same id, its choice is dropped, so Confirm never submits a card
  // the player did not choose in its current form. Reads the store at the time
  // of the hand change, so it cannot re-add an id the mount clear removed.
  useEffect(() => {
    const before = new Set(committedOccurrences.current.split(",").filter(Boolean));
    committedOccurrences.current = handOccurrences;
    const now = new Map(handOccurrences.split(",").filter(Boolean)
      .map((key) => [Number(key.split(":")[0]), key] as const));
    for (const id of useUiStore.getState().selectedCardIds) {
      const key = now.get(id);
      if (key === undefined || !before.has(key)) toggleSelectedCard(id);
    }
  }, [handOccurrences, toggleSelectedCard]);

  useEffect(() => {
    const currentSelection = useUiStore.getState().selectedCardIds;
    setPlacementOrder((previous) => [
      ...previous.filter((id) => currentSelection.includes(id)),
      ...currentSelection.filter((id) => !previous.includes(id)),
    ]);
  }, [selectedCardIds, handOccurrences]);

  if (!player || !objects) return null;

  // CR 103.5b: the earmarked Serum Powder object stays in hand to be exiled by
  // its own effect, so it is excluded from the selectable bottom-cards set (the
  // engine rejects any selection containing it).
  const handObjects = player.hand
    .filter((id) => id !== excludedCardId)
    .map((id) => objects[id])
    .filter(Boolean);
  // A card that leaves the hand forgets its landing, so if it returns (and
  // remounts) it must land again.
  const occurrence = (obj: { id: number; incarnation?: number }) => `${obj.id}:${obj.incarnation ?? 0}`;
  const inHand = new Set(handObjects.map(occurrence));
  if ([...landedIds].some((key) => !inHand.has(key))) {
    setLandedIds(new Set([...landedIds].filter((key) => inHand.has(key))));
  }
  const buttonsVisible = handObjects.every((obj) => landedIds.has(occurrence(obj)));
  const markLanded = (key: string) => {
    setLandedIds((prev) => (prev.has(key) ? prev : new Set(prev).add(key)));
  };
  const handIdSet = new Set(handObjects.map((obj) => obj.id));
  const order = placementOrder.filter((id) => selectedCardIds.includes(id) && handIdSet.has(id));
  const isReady = buttonsVisible && selectedCardIds.length === count && order.length === count;

  const reorder = (next: ObjectId[]) => {
    // The callback may outlive the selected occurrences it was rendered with.
    const state = useGameStore.getState().gameState;
    const currentSelection = useUiStore.getState().selectedCardIds;
    if (!isReorderOf(currentSelection, next)) return;
    if (!next.every((id) => state?.players[playerId]?.hand.includes(id)
      && state.objects[id]?.incarnation === objects[id]?.incarnation)) return;
    setPlacementOrder(next);
  };

  const handleConfirm = () => {
    onChoose(order.join(","));
  };

  return (
    <MulliganPanel
      scale="screen"
      dealing={!buttonsVisible}
      eyebrow={
        openingHandBottom
          ? t("gamePage.bottomCards.eyebrowTinyLeaders")
          : t("gamePage.bottomCards.eyebrowLondon")
      }
      title={t("gamePage.bottomCards.title", { count })}
      subtitle={
        openingHandBottom
          ? t("gamePage.bottomCards.subtitleOpening", { count })
          : t("gamePage.bottomCards.subtitleMulligan", { count })
      }
      footer={
        <motion.div
          className="mulligan-bottom-footer flex w-full flex-col gap-3 sm:flex-row sm:items-center sm:justify-between"
          initial={{ opacity: 0, y: 20 }}
          animate={{ opacity: 1, y: 0 }}
          transition={{ delay: 0.12, duration: 0.22 }}
        >
          <div className="text-sm text-slate-400">
            {t("gamePage.bottomCards.selectedOf", {
              selected: selectedCardIds.length,
              count,
            })}
          </div>
          <button
            onClick={handleConfirm}
            disabled={!isReady}
            className={`min-h-11 rounded-[16px] px-5 py-3 text-sm font-semibold transition sm:text-base ${
              isReady
                ? "bg-cyan-500 text-slate-950 shadow-[0_14px_34px_rgba(6,182,212,0.28)] hover:bg-cyan-400"
                : "cursor-not-allowed border border-white/8 bg-white/5 text-slate-500"
            }`}
          >
            {t("gamePage.bottomCards.confirmSelection")}
          </button>
        </motion.div>
      }
    >
      <div
        className="modal-card-area relative flex min-h-0 flex-1 items-center justify-center"
        style={
          {
            "--card-w": "clamp(140px, 18vw, 257px)",
            "--card-h": "clamp(196px, 25.2vw, 360px)",
          } as React.CSSProperties
        }
      >
        <OpeningHandCardRow>
          <div className="mx-auto flex w-max min-w-full items-center justify-center px-2 sm:px-4">
            {handObjects.map((obj, index) => {
              const position = order.indexOf(obj.id) + 1;
              const isSelected = selectedCardIds.includes(obj.id);
              return (
                <motion.button
                  key={occurrence(obj)}
                  onClick={() => cycleSelectedCard(obj.id, count)}
                  disabled={!buttonsVisible}
                  className={`relative flex-shrink-0 rounded-[18px] p-1 transition hover:z-50 ${
                    isSelected
                      ? "z-40 ring-2 ring-cyan-300 shadow-[0_0_0_1px_rgba(103,232,249,0.55)] opacity-75"
                      : "hover:shadow-[0_0_24px_rgba(56,189,248,0.22)]"
                  }`}
                  style={{
                    marginLeft: index === 0 ? 0 : "clamp(-26px, -3vw, -16px)",
                  }}
                  initial={{ opacity: 0, y: 80, scale: 0.8 }}
                  animate={{ opacity: isSelected ? 0.75 : 1, y: 0, scale: 1 }}
                  transition={{
                    delay: 0.1 + index * 0.08,
                    duration: 0.4,
                    ease: "easeOut",
                  }}
                  whileHover={buttonsVisible ? { scale: 1.06, y: -12 } : undefined}
                  onAnimationComplete={() => markLanded(occurrence(obj))}
                  {...(buttonsVisible ? hoverProps(obj.id) : {})}
                >
                  <CardImage
                    cardName={obj.name}
                    ownerPrinting={obj.printing}
                    ownerPrintedRef={obj.printed_ref}
                    size="normal"
                    className="mulligan-card mulligan-card-bottom h-[clamp(200px,40vh,360px)] w-[clamp(143px,28.6vh,257px)]"
                  />
                  {position > 0 && (
                    <span className="pointer-events-none absolute left-2 top-2 rounded-full bg-sky-700 px-2 py-0.5 text-xs font-bold text-white">
                      {position}
                    </span>
                  )}
                </motion.button>
              );
            })}
          </div>
        </OpeningHandCardRow>
      </div>
      <PlacementOrderStrip order={order} onReorder={reorder} end="mulliganBottom" />
    </MulliganPanel>
  );
}

// ── Game Over Screen ──────────────────────────────────────────────────────

// Golden floating particles for victory screen
function VictoryParticles() {
  const particles = Array.from({ length: 24 }, (_, i) => ({
    id: i,
    left: `${5 + Math.random() * 90}%`,
    size: 2 + Math.random() * 4,
    delay: Math.random() * 3,
    duration: 3 + Math.random() * 4,
    opacity: 0.3 + Math.random() * 0.5,
  }));

  return (
    <div className="pointer-events-none absolute inset-0 overflow-hidden">
      {particles.map((p) => (
        <motion.div
          key={p.id}
          className="absolute rounded-full"
          style={{
            left: p.left,
            bottom: "-10px",
            width: p.size,
            height: p.size,
            backgroundColor: "#C9B037",
          }}
          animate={{
            y: [0, -window.innerHeight - 20],
            opacity: [0, p.opacity, p.opacity, 0],
          }}
          transition={{
            duration: p.duration,
            delay: p.delay,
            repeat: Infinity,
            ease: "linear",
          }}
        />
      ))}
    </div>
  );
}

export function GameOverScreen({
  winner,
  mode,
  seatMode,
  isOnlineMode = false,
  gameStartedAt,
  terminalReason,
  presented = true,
}: {
  winner: number | null;
  mode: string | null;
  seatMode: GamePageMode;
  isOnlineMode?: boolean;
  gameStartedAt?: number | null;
  terminalReason?: string | null;
  /** Whether the board has finished showing how the game ended. Until then the screen is mounted but draws nothing:
   * the result is recorded at once, so leaving mid-animation still hands it over. */
  presented?: boolean;
}) {
  const { t } = useTranslation(["game", "common"]);
  const navigate = useNavigate();
  const [searchParams] = useSearchParams();
  const launchState = useLocation().state as
    | { launchDeck?: LaunchDeckSnapshot; aiSeats?: AiSeatMeta[] }
    | null;
  const difficulty = searchParams.get("difficulty") ?? "Medium";
  const gameState = useGameStore((s) => s.gameState);
  const players = gameState?.players;
  const [buttonsVisible, setButtonsVisible] = useState(false);
  const adapter = useGameStore((s) => s.adapter);
  const [replayAdapter, setReplayAdapter] = useState<typeof adapter>(null);
  const [saveStatus, setSaveStatus] = useState<string | null>(null);
  useEffect(() => {
    if (isOnlineMode || !adapter) return;
    let current = true;
    void hasExportableReplay().then((available) => {
      if (current) setReplayAdapter(available ? adapter : null);
    }).catch(() => {
      if (current) setReplayAdapter(null);
    });
    return () => { current = false; };
  }, [adapter, isOnlineMode]);
  const canSaveReplay = !isOnlineMode && adapter !== null && replayAdapter === adapter;

  const saveExport = async (kind: "log" | "replay") => {
    setSaveStatus(null);
    const failure = kind === "replay"
      ? t("common:help.status.replayExportFailed")
      : t("engineLost.exportFailed");
    try {
      const result = kind === "replay"
        ? await downloadCurrentReplay()
        : await downloadGameLog(filterLogByView(useGameStore.getState().logHistory, "diagnostics"));
      if (!result) setSaveStatus(t("common:help.status.replayExportUnavailable"));
      else if (result.kind === "failed") setSaveStatus(failure);
      else if (result.kind === "requested") {
        setSaveStatus(t("common:help.status.exportRequested", { filename: result.filename }));
      } else if (result.path) {
        setSaveStatus(t("common:help.status.exportedTo", { path: result.path }));
      } else {
        const key = kind === "replay" ? "common:help.status.replayExported" : "common:help.status.exported";
        setSaveStatus(t(key, { filename: result.filename }));
      }
    } catch (error) {
      if (!(error instanceof DOMException && error.name === "AbortError")) setSaveStatus(failure);
    }
  };
  // Collapses the results overlay into a banner so the final board, the game
  // log and the game menu (Help → Export Replay) stay reachable after the game.
  // The screen stays mounted while collapsed: the draft result reporting below
  // must run whether or not the player is looking at the board.
  const [reviewingBoard, setReviewingBoard] = useState(false);
  // The board behind this screen is the final board only when the engine's
  // state installed in the store is itself the terminal one. A result delivered
  // as a summary alone (a reopened online game whose final view is still being
  // fetched, or never comes) leaves no board, or the last one seen in play, so
  // there is nothing to review until a final view is installed.
  const finalBoardAvailable = gameState?.waiting_for.type === "GameOver";
  const showingBoard = reviewingBoard && finalBoardAvailable;
  // The game menu's dropdown opens under the board's paint containment, below
  // this screen's portal, so the review banner steps aside while it is open.
  const gameMenuOpen = useUiStore((s) => s.gameMenuOpen);
  const reviewBoard = () => {
    // Close the menu first: a keyboard user can reach View Board with the
    // dropdown still open, and the banner (with its focus target) must render.
    useUiStore.getState().setGameMenuOpen(false);
    setReviewingBoard(true);
  };
  const viewBoardButtonRef = useRef<HTMLButtonElement>(null);
  const showResultsButtonRef = useRef<HTMLButtonElement>(null);
  useEffect(() => {
    // The button the player pressed has just unmounted, so hand focus to its
    // counterpart. On mount this is inert: View Board only renders once the
    // title animation completes, after this effect has run.
    (showingBoard ? showResultsButtonRef : viewBoardButtonRef).current?.focus();
  }, [showingBoard]);
  // The game's length is fixed when it ends, not each time the results render:
  // reviewing the board re-renders this screen.
  const [endedAt] = useState(() => Date.now());

  // Which seat this client holds is the mode census's answer, never a default:
  // a wire-assigned seat is authoritative only once the wire has delivered it.
  // A legacy online save carries no player id, so a recovered result must not be
  // labelled from seat 0's perspective while the seat is unknown.
  const assignedSeat = useMultiplayerStore((s) => s.activePlayerId);
  const seatOrigin = seatSource(seatMode);
  const localSeat = seatOrigin === "seat-zero" ? PLAYER_ID : assignedSeat;
  // A watcher's 255 is no seat either.
  const seatKnown = localSeat !== null && localSeat !== SPECTATOR_PLAYER_ID;
  const activePlayerId = localSeat ?? PLAYER_ID;

  // Horde-aware: a seat with no life total shows its remaining library ("Library
  // (N cards)"), never the frozen `life` field, which would read as a real total.
  const formatLibrary = (count: number) => t("zone.libraryCount", { count });
  const playerLife = gameState && seatKnown
    ? seatClockText(gameState, activePlayerId, formatLibrary)
    : null;
  const opponentId = seatKnown
    ? players?.find((p) => !isOnSameSide(activePlayerId, p.id, gameState?.derived))?.id
    : undefined;
  const opponentLife =
    gameState && seatKnown && opponentId !== undefined
      ? seatClockText(gameState, opponentId, formatLibrary)
      : null;

  const isVictory = isGameVictory(winner, localSeat, gameState?.derived);
  const isDraw = winner == null;
  // A winner is neither the victory nor the defeat of a client with no known seat, or of a spectator.
  const outcomeUnknown = winner != null && !seatKnown;

  const turnCount = gameState?.turn_number ?? 0;
  const gameDuration = gameStartedAt
    ? Math.floor((endedAt - gameStartedAt) / 1000)
    : null;

  const titleText = isDraw
    ? t("gamePage.gameOver.draw")
    : outcomeUnknown
      ? t("gamePage.gameOver.complete")
      : isVictory
        ? t("gamePage.gameOver.victory")
        : t("gamePage.gameOver.defeat");
  const titleColor = isDraw || outcomeUnknown ? "#B0B0B0" : isVictory ? "#C9B037" : "#991B1B";
  // The review banner's small title has no glow behind it, so defeat takes a
  // lighter red there to stay readable on the banner's dark ground.
  const bannerTitleColor = !isDraw && !outcomeUnknown && !isVictory ? "#F87171" : titleColor;

  const glowColor = isDraw || outcomeUnknown
    ? "rgba(176,176,176,0.5)"
    : isVictory
      ? "rgba(201,176,55,0.8)"
      : "rgba(153,27,27,0.8)";

  const textShadow = `0 0 20px ${glowColor}, 0 0 40px ${glowColor.replace(/[\d.]+\)$/, "0.5)")}, 0 0 80px ${glowColor.replace(/[\d.]+\)$/, "0.3)")}`;

  const bgGradient = isDraw || outcomeUnknown
    ? "radial-gradient(ellipse at center, rgba(50,50,50,0.6) 0%, rgba(0,0,0,0.95) 70%)"
    : isVictory
      ? "radial-gradient(ellipse at center, rgba(60,50,10,0.6) 0%, rgba(0,0,0,0.95) 70%)"
      : "radial-gradient(ellipse at center, rgba(60,10,10,0.5) 0%, rgba(0,0,0,0.95) 70%)";

  const source = searchParams.get("source");
  const draftId = searchParams.get("draftId");
  const isDraft = source === "draft" && !!draftId;
  const isDraftPodMatch = mode === "draft-match";
  const gameId = useGameStore((s) => s.gameId);

  const exitAfterConcede = useExitAfterConcede(gameId);
  const [resultRecorded, setResultRecorded] = useState(false);
  const [runOver, setRunOver] = useState(false);

  useEffect(() => {
    if (!isDraft || !gameId || resultRecorded || !seatKnown) return;
    const result: DraftMatchResult = isDraw ? "draw" : isVictory ? "win" : "loss";
    useDraftStore.getState().recordMatchResult(gameId, result).then(() => {
      setResultRecorded(true);
      const meta = loadActiveQuickDraft();
      if (meta?.phase === "complete") setRunOver(true);
    });
  }, [isDraft, gameId, isDraw, isVictory, resultRecorded, seatKnown]);

  useEffect(() => {
    if (!isDraftPodMatch || resultRecorded || !seatKnown) return;
    void useMultiplayerDraftStore
      .getState()
      .reportActiveMatchGameResult(winner)
      .then(() => setResultRecorded(true))
      .catch((err) => {
        console.error("[GameOverScreen] failed to report draft pod match result:", err);
      });
  }, [isDraftPodMatch, resultRecorded, winner, seatKnown]);

  const handleRematch = () => {
    const newId = crypto.randomUUID();
    // Preserve the original launch configuration (format, players,
    // first, source, draftId, …) by copying the current URL's searchParams.
    // Only drop params that are bound to this specific game instance — the
    // P2P join code and per-room name don't apply to a fresh game.
    const params = new URLSearchParams(searchParams);
    params.delete("code");
    params.delete("roomName");
    if (mode) params.set("mode", mode);
    params.set("difficulty", difficulty);
    // A resumed game's URL carries no `match` or `loop`; the engine's config is
    // what this game ran with.
    const matchConfig = gameState?.match_config;
    if (matchConfig) {
      params.set("match", matchConfig.match_type.toLowerCase());
      const loop = loopDetectionModeToQuery(matchConfig.loop_detection ?? { type: "Off" });
      if (loop) params.set("loop", loop);
      else params.delete("loop");
    }
    // `format` names the format but carries none of its edited knobs, and the
    // saved active-game record is keyed to the game id we are leaving — so a
    // custom starting life would revert to the format default here. Hand over
    // the config the engine actually played with, on the same router-state
    // channel `GameSetupPage` uses to start a game.
    navigate(`/game/${newId}?${params.toString()}`, {
      state: {
        formatConfig: gameState?.format_config,
        freshAiGameId: mode === "ai" ? newId : undefined,
        // The decks this game was launched with. Without them the new game reads
        // the active deck and the AI seat preferences, which may name others.
        ...(launchState?.launchDeck && { launchDeck: launchState.launchDeck }),
        ...(launchState?.aiSeats && { aiSeats: launchState.aiSeats }),
      },
    });
  };

  const handleBackToDraft = () => {
    navigate("/draft/quick?resume=1");
  };

  /**
   * There are TWO "back to pod" affordances in a `draft-match` game — this
   * game-over button and the in-game menu's "Back to draft"
   * (`GameMenu.tsx`) — and a third exit through Concede
   * (`useConcedeHandler`). All three ask the same question, so all three ask
   * `endCommanderSession`, which owns the answer and the reasoning: a pairwise
   * pod match must survive being left, a Commander launch must not.
   *
   * `finally`, not `then` — a teardown that rejects must not strand the player
   * on the game-over screen.
   */
  const handleBackToPod = () => {
    void useMultiplayerDraftStore
      .getState()
      .endCommanderSession()
      .finally(() => navigate(DRAFT_POD_PATH));
  };

  if (!presented) return null;

  if (showingBoard) {
    if (gameMenuOpen) return null;
    return (
      <div
        role="region"
        aria-label={t("gamePage.gameOver.reviewBanner")}
        className={`game-board-center-x fixed ${GAME_Z_LAYER.dialogHost} flex max-w-[calc(100vw_-_var(--game-board-left,0px)_-_var(--game-board-right,0px)_-_7rem*var(--screen-scale,1))] -translate-x-1/2 items-center gap-3 rounded-[10px] border border-white/10 bg-slate-950/90 py-1.5 pl-4 pr-1.5 shadow-[0_12px_32px_rgba(0,0,0,0.38)] backdrop-blur-sm`}
        // Placed where the targeting prompt is: the page's top offset clears
        // the split layout's seat panes. The width cap keeps clear of the game
        // menu trigger at the top left, which stays usable beside it; the
        // trigger zooms with `--screen-scale`, so the cap's 7rem does too. In a
        // sandbox game it covers the Click Mode toggle (`DebugModeBanner`), as
        // the targeting prompt does; `K` and the game menu still toggle it.
        style={{ top: "var(--game-targeting-prompt-top, 0.25rem)" }}
      >
        {/* The title gives way on a narrow screen; the way back never does. */}
        <span
          className="min-w-0 truncate text-sm font-black tracking-[0.2em]"
          style={{ color: bannerTitleColor }}
        >
          {titleText}
        </span>
        <button
          ref={showResultsButtonRef}
          type="button"
          onClick={() => setReviewingBoard(false)}
          className={gameButtonClass({ tone: "neutral", size: "sm", className: "shrink-0" })}
        >
          {t("gamePage.gameOver.showResults")}
        </button>
      </div>
    );
  }

  return (
    <div
      className="fixed inset-0 z-50 flex flex-col items-center overflow-x-hidden overflow-y-auto px-4 [justify-content:safe_center]"
      style={{ background: bgGradient }}
    >
      {isVictory && <VictoryParticles />}

      <motion.h2
        className="game-over-title relative z-10 text-4xl font-black tracking-[0.24em] text-center sm:text-6xl sm:tracking-widest"
        style={{ color: titleColor, textShadow }}
        initial={{ scale: 0.5, opacity: 0 }}
        animate={{ scale: 1, opacity: 1 }}
        transition={{
          type: "spring",
          stiffness: 200,
          damping: 12,
          duration: 0.6,
        }}
        onAnimationComplete={() => setButtonsVisible(true)}
      >
        {titleText}
      </motion.h2>

      <AnimatePresence>
        {buttonsVisible && (
          <motion.div
            className="game-over-summary relative z-10 mt-6 rounded-[10px] border border-white/10 bg-slate-950/82 px-5 py-4 text-center"
            initial={{ opacity: 0, y: 10 }}
            animate={{ opacity: 1, y: 0 }}
            transition={{ duration: 0.4 }}
          >
            {terminalReason && <p className="mb-2 text-sm text-slate-300">{terminalReason}</p>}
            {gameState && seatKnown && playerLife !== null && opponentLife !== null && (
              <p className="text-base text-gray-200 sm:text-lg">
                <Trans
                  i18nKey="gamePage.gameOver.lifeSummary"
                  t={t}
                  values={{ playerLife, opponentLife }}
                  components={{
                    player: <span className="font-bold text-white" />,
                    sep: <span className="mx-3 text-gray-500" />,
                    opponent: <span className="font-bold text-white" />,
                  }}
                />
              </p>
            )}
            {(turnCount > 0 || gameDuration !== null) && (
              <p className="mt-2 text-xs text-gray-400 sm:text-sm">
                {turnCount > 0 && <span>{t("gamePage.gameOver.turns", { count: turnCount })}</span>}
                {turnCount > 0 && gameDuration !== null && (
                  <span className="mx-2 text-gray-600">|</span>
                )}
                {gameDuration !== null && (
                  <span>
                    {t("gamePage.gameOver.duration", {
                      time: `${Math.floor(gameDuration / 60)}:${String(gameDuration % 60).padStart(2, "0")}`,
                    })}
                  </span>
                )}
              </p>
            )}
          </motion.div>
        )}
      </AnimatePresence>

      <AnimatePresence>
        {buttonsVisible && (
          <motion.div
            className="game-over-actions relative z-10 mt-8 flex w-full max-w-[min(28rem,calc(100vw-2rem))] flex-col gap-3 rounded-[10px] border border-white/10 bg-[#0b1020] p-2 shadow-[0_12px_32px_rgba(0,0,0,0.38)] sm:w-auto sm:max-w-fit sm:flex-row sm:flex-wrap sm:items-center sm:justify-center"
            // A held Enter would press the button again and again, saving a file each time.
            onKeyDown={(event) => {
              if (event.repeat && event.key === "Enter") event.preventDefault();
            }}
            initial={{ opacity: 0, y: 20 }}
            animate={{ opacity: 1, y: 0 }}
            transition={{ delay: 0.15, duration: 0.3 }}
          >
            {isDraft ? (
              <button
                disabled={!resultRecorded}
                onClick={handleBackToDraft}
                className={gameButtonClass({
                  tone: isVictory ? "emerald" : "slate",
                  size: "lg",
                  disabled: !resultRecorded,
                  className: "w-full justify-center sm:w-auto sm:min-w-[12rem]",
                })}
              >
                {runOver
                  ? t("gamePage.gameOver.backToDraft")
                  : t("gamePage.gameOver.continueRun")}
              </button>
            ) : isDraftPodMatch ? (
              <button
                disabled={!resultRecorded}
                onClick={handleBackToPod}
                className={gameButtonClass({
                  tone: isVictory ? "amber" : "slate",
                  size: "lg",
                  disabled: !resultRecorded,
                  className: "w-full justify-center sm:w-auto sm:min-w-[12rem]",
                })}
              >
                {t("gamePage.gameOver.backToDraft")}
              </button>
            ) : isOnlineMode ? (
              <button
                onClick={() => navigate("/?view=lobby")}
                className={gameButtonClass({
                  tone: isVictory ? "amber" : "slate",
                  size: "lg",
                  className: "w-full justify-center sm:w-auto sm:min-w-[12rem]",
                })}
              >
                {t("gamePage.gameOver.backToLobby")}
              </button>
            ) : (
              <>
                <button
                  onClick={() => exitAfterConcede(() => navigate("/"))}
                  className={gameButtonClass({
                    tone: isVictory ? "amber" : "slate",
                    size: "lg",
                    className: "w-full justify-center sm:w-auto sm:min-w-[12rem]",
                  })}
                >
                  {t("gamePage.actions.returnToMenu")}
                </button>
                <button
                  onClick={() => exitAfterConcede(handleRematch)}
                  className={gameButtonClass({
                    tone: isVictory ? "emerald" : "neutral",
                    size: "lg",
                    className: "w-full justify-center sm:w-auto sm:min-w-[12rem]",
                  })}
                >
                  {t("gamePage.gameOver.rematch")}
                </button>
              </>
            )}
            {/* Without a final board, say so rather than offer the last board
                seen in play, or an empty one, as the board the game ended on. */}
            <button
              ref={viewBoardButtonRef}
              type="button"
              disabled={!finalBoardAvailable}
              onClick={reviewBoard}
              className={gameButtonClass({
                tone: "neutral",
                size: "lg",
                disabled: !finalBoardAvailable,
                className: "w-full justify-center sm:w-auto sm:min-w-[12rem]",
              })}
            >
              {finalBoardAvailable
                ? t("gamePage.gameOver.viewBoard")
                : t("gamePage.gameOver.finalBoardUnavailable")}
            </button>
            <button
              type="button"
              onClick={() => void saveExport("log")}
              className={gameButtonClass({
                tone: "neutral",
                size: "lg",
                className: "w-full justify-center sm:w-auto sm:min-w-[12rem]",
              })}
            >
              {t("gamePage.gameOver.saveLog")}
            </button>
            {canSaveReplay && (
              <button
                type="button"
                onClick={() => void saveExport("replay")}
                className={gameButtonClass({
                  tone: "neutral",
                  size: "lg",
                  className: "w-full justify-center sm:w-auto sm:min-w-[12rem]",
                })}
              >
                {t("gamePage.gameOver.saveReplay")}
              </button>
            )}
            {saveStatus && (
              <p role="status" className="w-0 min-w-full break-words text-center text-xs text-slate-300">
                {saveStatus}
              </p>
            )}
          </motion.div>
        )}
      </AnimatePresence>
    </div>
  );
}

// ── Ability Choice Modal ──────────────────────────────────────────────────

export function manaRestrictionLabel(
  t: TFunction<"game">,
  restriction: InteractionManaRestriction,
): string {
  switch (restriction.type) {
    case "onlyForTypeSpellsOrAbilities": {
      const { ability, spellType } = restriction.data;
      const labelKeys = {
        ofSpellType: "gamePage.manaRestrictions.onlyForTypeSpellsOrAbilitiesOfSpellType",
        any: "gamePage.manaRestrictions.onlyForTypeSpellsOrAbilitiesAny",
        anyNonSpellPayment: "gamePage.manaRestrictions.cannotCastSpellsOutsideType",
      } as const;
      return t(labelKeys[ability], { spellType });
    }
    case "onlyForSpell":
      return t("gamePage.manaRestrictions.onlyForSpell");
    case "onlyForActivation":
      return t("gamePage.manaRestrictions.onlyForActivation");
    case "onlyForSpellType":
      return t("gamePage.manaRestrictions.onlyForSpellType", restriction.data);
    case "onlyForCreatureType":
      return t("gamePage.manaRestrictions.onlyForCreatureType", restriction.data);
    case "onlyForTaggedActivation":
      return t("gamePage.manaRestrictions.onlyForTaggedActivation", restriction.data);
    case "onlyForXCosts":
      return t("gamePage.manaRestrictions.onlyForXCosts");
    case "onlyForSpellWithKeywordKind":
      return t("gamePage.manaRestrictions.onlyForSpellWithKeywordKind", restriction.data);
    case "onlyForSpellWithKeywordKindFromZone":
      return t("gamePage.manaRestrictions.onlyForSpellWithKeywordKindFromZone", restriction.data);
    case "onlyForSpellWithManaValue":
      return t("gamePage.manaRestrictions.onlyForSpellWithManaValue", restriction.data);
    case "onlyForSpellMatchingCostCriteria":
      return t("gamePage.manaRestrictions.onlyForSpellMatchingCostCriteria", {
        spellType: restriction.data.spellType ?? t("gamePage.manaRestrictions.anySpell"),
        criteria: restriction.data.criteria.map((criterion) => {
          switch (criterion.type) {
            case "manaValue":
              return t("gamePage.manaRestrictions.manaValueCriterion", criterion.data);
            case "hasXInCost":
              return t("gamePage.manaRestrictions.hasXInCostCriterion");
          }
        }).join(", "),
      });
    case "onlyForSpellWithColorCount":
      return t("gamePage.manaRestrictions.onlyForSpellWithColorCount", restriction.data);
    case "onlyForSpellColor":
      return t("gamePage.manaRestrictions.onlyForSpellColor", restriction.data);
    case "onlyForSpellFromZone":
      return t("gamePage.manaRestrictions.onlyForSpellFromZone", restriction.data);
    case "cannotCastSpellFromZone":
      return t("gamePage.manaRestrictions.cannotCastSpellFromZone", restriction.data);
    case "onlyForFaceDownSpell":
      return t("gamePage.manaRestrictions.onlyForFaceDownSpell");
    case "onlyForAny":
      return t("gamePage.manaRestrictions.onlyForAny", {
        restrictions: restriction.data.restrictions
          .map((nested) => manaRestrictionLabel(t, nested))
          .join(" "),
      });
    case "onlyForSpecialAction":
      return t("gamePage.manaRestrictions.onlyForSpecialAction", restriction.data);
    case "onlyForSpellProperty": {
      const propertyKeys = {
        commander: "gamePage.manaRestrictions.spellProperty.commander",
        notOwnedByCaster: "gamePage.manaRestrictions.spellProperty.notOwnedByCaster",
        noAbilities: "gamePage.manaRestrictions.spellProperty.noAbilities",
        withoutXInManaCost: "gamePage.manaRestrictions.spellProperty.withoutXInManaCost",
        noncreature: "gamePage.manaRestrictions.spellProperty.noncreature",
        kicked: "gamePage.manaRestrictions.spellProperty.kicked",
      } as const satisfies Record<InteractionManaSpellProperty, ParseKeys<"game">>;
      return t("gamePage.manaRestrictions.onlyForSpellProperty", {
        property: t(propertyKeys[restriction.data.property]),
      });
    }
    case "impossible":
      return t("gamePage.manaRestrictions.impossible");
    case "convokePayment":
      return t("gamePage.manaRestrictions.convokePayment");
  }
}

// The two restrictions AND together, so together they mean abilities of that type's sources.
function manaRestrictionLabels(t: TFunction<"game">, restrictions: InteractionManaRestriction[]): string[] {
  const ofTypeSources = restrictions.some((restriction) => restriction.type === "onlyForActivation")
    ? restrictions.find(
        (restriction): restriction is Extract<InteractionManaRestriction, { type: "onlyForTypeSpellsOrAbilities" }> =>
          restriction.type === "onlyForTypeSpellsOrAbilities" && restriction.data.ability === "ofSpellType",
      )
    : undefined;
  if (!ofTypeSources) return restrictions.map((restriction) => manaRestrictionLabel(t, restriction));
  return [
    t("gamePage.manaRestrictions.onlyForActivationOfTypeSources", { spellType: ofTypeSources.data.spellType }),
    ...restrictions
      .filter((restriction) => restriction.type !== "onlyForActivation" && restriction !== ofTypeSources)
      .map((restriction) => manaRestrictionLabel(t, restriction)),
  ];
}

export function projectedManaChoiceLabel(t: TFunction<"game">, surfaces: InteractionPresentationSurface[]): {
  label: string;
  description?: string;
} {
  const units = surfaces.filter(
    (surface): surface is Extract<InteractionPresentationSurface, { type: "mana" }> =>
      surface.type === "mana" && surface.data.role === "producedMana",
  );
  if (units.length === 0) return { label: t("gamePage.manaRestrictions.tapForMana") };

  const grouped = new Map<string, { symbols: string[]; restrictions: InteractionManaRestriction[]; count: number }>();
  for (const unit of units) {
    const key = JSON.stringify([unit.data.symbols, unit.data.restrictions]);
    const group = grouped.get(key);
    if (group) {
      group.count += 1;
    } else {
      grouped.set(key, {
        symbols: unit.data.symbols,
        restrictions: unit.data.restrictions,
        count: 1,
      });
    }
  }
  const groups = [...grouped.values()].map((group) => {
    const mana = group.symbols.map((symbol) => `{${symbol}}`).join("");
    return {
      mana: group.count === 1 ? mana : `${mana} × ${group.count}`,
      restrictions: [...new Set(manaRestrictionLabels(t, group.restrictions))].join(" "),
    };
  });
  const label = groups.map((group) => group.mana).join(" + ");
  // With several groups, each sentence names its own mana so it isn't read as covering the rest.
  const restrictions = groups
    .filter((group) => group.restrictions)
    .map((group) =>
      groups.length === 1
        ? group.restrictions
        : t("gamePage.manaRestrictions.forMana", { mana: group.mana, restrictions: group.restrictions }),
    );
  return {
    label: t("gamePage.manaRestrictions.tapFor", { mana: label }),
    description: restrictions.length > 0 ? restrictions.join(" ") : undefined,
  };
}

export function projectedManaChoices(
  interaction: ViewerInteraction | null,
  objectId: ObjectId,
): Map<string, InteractionPresentationSurface[]> {
  const choices = new Map<string, InteractionPresentationSurface[]>();
  if (!interaction) return choices;
  for (const opportunity of interaction.opportunities) {
    if (opportunity.response.type !== "exactChoices") continue;
    for (const choice of opportunity.response.data.choices) {
      const action = choice.surfaces.find(
        (surface): surface is Extract<InteractionPresentationSurface, { type: "action" }> =>
          surface.type === "action" && surface.data.code === "tapLandForMana",
      );
      const isSource = choice.surfaces.some(
        (surface) => surface.type === "object"
          && surface.data.role === "source"
          && surface.data.reference === String(objectId),
      );
      if (action?.data.actionId && isSource) choices.set(action.data.actionId, choice.surfaces);
    }
  }
  return choices;
}

/**
 * Whether every action a chooser offers is still one the engine publishes for
 * its object. Actions are compared by value: the engine's published entries
 * are plain serialized data, and a card that changed zones may publish a
 * different action under the same id (CR 400.7).
 */
function pendingActionsStillPublished(
  offered: readonly ObjectAction[],
  published: readonly ObjectAction[],
): boolean {
  const live = new Set(published.map((a) => JSON.stringify(a)));
  return offered.every((a) => live.has(JSON.stringify(a)));
}

function AbilityChoiceModal() {
  const { t } = useTranslation("game");
  const dispatch = useGameDispatch();
  const pending = useUiStore((s) => s.pendingAbilityChoice);
  const setPending = useUiStore((s) => s.setPendingAbilityChoice);
  const obj = useGameStore((s) =>
    pending ? s.gameState?.objects[pending.objectId] : undefined,
  );
  const hasGameState = useGameStore((s) => s.gameState != null);
  const promptSeq = useUiStore((s) => s.abilityChoicePromptSeq);
  const localized = useLocalizedCardContent(obj?.name ?? null);
  const objects = useGameStore((s) => s.gameState?.objects);
  const webSlingingCosts = useGameStore(
    (s) => s.gameState?.derived?.web_slinging_costs,
  );
  // CR 709.5b: engine-published Room halves, already resolved through the
  // COPIED halves for a permanent that copies a Room.
  const roomHalfIdentities = useGameStore(
    (s) => s.gameState?.derived?.room_half_identities,
  );
  const viewerInteraction = useGameStore((s) => s.viewerInteraction);
  // CR 118.3: the engine-authored "can't pay this cost right now" read-out.
  // Read from the store slice (not from `uiStore.pendingAbilityChoice`) so the
  // rows stay live against the current state rather than latched to whatever
  // was true when the choice was queued.
  // `?? {}` is load-bearing, not defensive noise: a store SNAPSHOT that predates
  // this slice (a restored session, or any consumer holding an older store
  // shape) yields `undefined`, and subscripting it would crash the whole game
  // page for a display-only feature. Mirrors `legalResultState`'s own
  // `result.activationBlockReasons ?? {}` default.
  const activationBlockReasons = useGameStore((s) => s.activationBlockReasons) ?? {};

  // The prompt names an object the board no longer has (an undo or restore
  // replaced the game underneath it), or one the engine no longer publishes any
  // action for (destroyed into the graveyard, left the hand). Drop it: an open
  // prompt makes the keyboard shortcuts leave Enter/Space alone, so a stale one
  // would leave them dead, or offer an ability the engine would refuse. Every
  // chooser opener (board, hand, command zone, library, zone viewer) builds its
  // actions from this same published map.
  //
  // A card can also leave and come back under the same id with different
  // actions (a destroyed Fatestitcher offers Unearth from the graveyard), so
  // "has some action" is not enough: the prompt stays only while every action
  // it offers is still one the engine publishes for the object, and while it is
  // the same incarnation of the object that the prompt opened on (CR 400.7: a
  // flickered permanent returns as a new object in the same zone).
  const legalActionsByObject = useGameStore((s) => s.legalActionsByObject);
  const openedOn = useRef<{ seq: number; incarnation: number | undefined } | null>(null);
  if (pending != null && obj != null && openedOn.current?.seq !== promptSeq) {
    openedOn.current = { seq: promptSeq, incarnation: obj.incarnation };
  }
  const sourceGone =
    pending != null
    && hasGameState
    && (obj == null
      || (openedOn.current?.seq === promptSeq
        && openedOn.current.incarnation !== obj.incarnation)
      || !pendingActionsStillPublished(
        pending.actions,
        collectObjectActions(legalActionsByObject, pending.objectId),
      ));
  useEffect(() => {
    if (sourceGone) setPending(null);
  }, [sourceGone, setPending]);

  if (!pending || !obj) return null;

  // CR 702.190a: When every pending action is a Sneak cast, reframe the
  // modal's subtitle — the user is choosing which attacker to return as the
  // cost-payment creature, not activating an ability.
  const onlyPreparedCopy =
    pending.actions.length === 1 && pending.actions[0]?.type === "CastPreparedCopy";
  const allSneak = pending.actions.every((a) => a.type === "CastSpellAsSneak");
  const allPlayOrCast = pending.actions.every((a) =>
    a.type === "CastSpell"
    || a.type === "CastSpellForFree"
    || a.type === "CastSpellAsMiracle"
    || a.type === "CastSpellAsMadness"
    || a.type === "CastSpellAsSneak"
    || a.type === "CastSpellAsWebSlinging"
    || a.type === "CastPreparedCopy"
    || a.type === "PlayLand"
  );
  // #506: a single pending action is a confirmation, not a choice — the modal
  // surfaces a lone card-consuming ability (cycling / Channel) so the player
  // explicitly opts in rather than auto-firing it.
  const subtitle = allSneak
    ? t("gamePage.abilityChoice.subtitleSneak")
    : onlyPreparedCopy
      ? t("gamePage.abilityChoice.subtitlePreparedCopy")
      : pending.actions.length === 1
        ? t("gamePage.abilityChoice.subtitleActivate")
        : allPlayOrCast
          ? t("gamePage.abilityChoice.subtitlePlay")
          : t("gamePage.abilityChoice.subtitleChoose");
  const manaChoices = projectedManaChoices(viewerInteraction, pending.objectId);

  return (
    <ChoiceModal
      // A new prompt remounts the chooser, so its pointer-guard window starts
      // over rather than inheriting the previous prompt's. The prompt's own
      // sequence is the identity: choosing the same permanent again is a new
      // prompt too.
      key={promptSeq}
      title={localized?.name || obj.name}
      // The opening click must not accept any ability chooser.
      pointerGuardMs={CONFIRM_ACTIVATION_GUARD_MS}
      autoFocusFirstOption
      trapFocus
      footer={<CardTextReference text={localized?.oracle_text} />}
      subtitle={subtitle}
      previewCardName={obj.name}
      previewObjectId={obj.id}
      previewCardTypes={obj.card_types}
      options={[
        ...pending.actions.map((action, i) => {
        let { label, description } = abilityChoiceLabel(
          action,
          obj,
          objects,
          webSlingingCosts,
          roomHalfIdentities,
        );
        if (action.type === "TapLandForMana") {
          const surfaces = action.interactionActionId
            ? manaChoices.get(action.interactionActionId)
            : undefined;
          if (surfaces) ({ label, description } = projectedManaChoiceLabel(t, surfaces));
        }
        // CR 606.1: prefix a loyalty badge for planeswalker ability costs,
        // reading the structured Loyalty cost (never parsing the label string).
        const ability =
          action.type === "ActivateAbility"
            ? obj.abilities[action.data.ability_index]
            : undefined;
        // A lone runtime-granted action with no published ability entry still
        // dispatches directly. In a mixed bucket its row shows the label helper's
        // fallback above; no kind or cost is inferred for it.
        const badge = loyaltyBadge(ability?.cost);
        if (badge) {
          return {
            id: String(i),
            // The ability effect is the option's primary content. The loyalty
            // badge already expresses its cost, so keeping the effect in the
            // secondary description would visually detach it from that badge.
            label: description ?? stripLoyaltyCostPrefix(label),
            // `as const`: a spread element no longer receives `ChoiceOption[]`
            // as its contextual type, so this would otherwise widen to `string`.
            labelTone: "secondary" as const,
            icon: (
              <LoyaltyBadge amount={badge.amount} kind="cost" />
            ),
          };
        }
        return { id: String(i), label, description };
        }),
        // CR 118.3: display-only rows for abilities the engine is withholding
        // solely because the cost is unpayable right now. Appended AFTER the
        // action rows so the positional `id = String(i)` <-> `pending.actions[Number(id)]`
        // contract above is preserved byte-for-byte.
        //
        // No de-duplication against the offered rows is needed: the engine's
        // read-out and its offered set are produced by the SAME
        // `activation_verdict` core, so an ability is in exactly one of them.
        ...(activationBlockReasons[String(pending.objectId)] ?? []).map((entry) => {
          // CR 201.5: `~` is the engine's self-reference token; bind it to the
          // host object, the idiom both shipped consumers use. A runtime-granted
          // index has no printed description, so the row falls back to the
          // reason alone (matching `PermanentCard`'s badge).
          const ability = entry.ability_index < obj.abilities.length
            ? obj.abilities[entry.ability_index]
            : undefined;
          const reason = t(ABILITY_BLOCK_REASON_KEY[entry.type]);
          // Same label/description split the OFFERED rows above get from
          // `abilityChoiceLabel` (`costLabel.ts`: `abilityLabel` for the label,
          // `stripCostPrefix` for the description). A blocked `{3}` and an
          // offered `{3}` therefore render identically in the same list and
          // differ only by the disabled styling — which is the comparison the
          // reported defect is about, since the card face shows both. Reusing
          // the shipped helpers rather than re-deriving the split here keeps the
          // two row kinds from drifting apart. `RichLabel` inside `ChoiceModal`
          // renders `{3}` as a real mana pip, so no cost plumbing is needed.
          const effect = ability?.description
            ? renderDescription(stripCostPrefix(ability.description), obj.name)
            : undefined;
          return {
            id: `blocked:${entry.ability_index}`,
            label: ability ? renderDescription(abilityLabel(ability), obj.name) : reason,
            description: effect ? `${effect} — ${reason}` : ability ? reason : undefined,
            disabled: true,
          };
        }),
      ]}
      onChoose={(id) => {
        // CR 118.3: blocked rows are display-only and carry a non-numeric id.
        // Without this guard `Number("blocked:0")` is `NaN`, so
        // `pending.actions[NaN]` is `undefined` and a malformed dispatch
        // reaches the engine.
        if (id.startsWith("blocked:")) return;
        const action = pending.actions[Number(id)];
        if (!action) return;
        dispatch(action);
        setPending(null);
      }}
      onClose={() => setPending(null)}
    />
  );
}

// ── Prompt modals ───────────────────────────────────────────────────────
//
// Every modal below reads the store's `waitingFor` — the SAME authority its
// outer mount gate uses, and the one `commitEngineSnapshot` writes atomically
// with the legal actions. Do NOT reach for `gameState.waiting_for` here: that
// re-opens the split-authority gap where the outer gate opens a modal while the
// inner component sees a different prompt and renders nothing.

function SpellbookDraftModal() {
  const { t } = useTranslation("game");
  const canActForWaitingState = useCanActForWaitingState();
  const dispatch = useGameDispatch();
  const waitingFor = useGameStore((s) => s.waitingFor);
  const source = useGameStore((s) =>
    waitingFor?.type === "SpellbookDraft"
      ? s.gameState?.objects[waitingFor.data.source_id]
      : undefined,
  );

  if (waitingFor?.type !== "SpellbookDraft") return null;
  if (!canActForWaitingState) return null;

  return (
    <ChoiceModal
      title={t("cardChoice.dig.title")}
      subtitle={source?.name}
      previewCardName={source?.name}
      previewCardTypes={source?.card_types}
      previewObjectId={waitingFor.data.source_id}
      options={waitingFor.data.options.map((name) => ({
        id: name,
        label: name,
      }))}
      onChoose={(card) =>
        dispatch({ type: "SubmitSpellbookDraft", data: { card } })
      }
    />
  );
}

// ── Optional Cost Choice Modal ──────────────────────────────────────────

export function OptionalCostModal() {
  const derived = useGameStore((s) => s.gameState?.derived);
  const opportunity = useGameStore((s) => s.viewerInteraction?.opportunities[0]?.interactionId);
  const presentation = derived?.choice_presentation;
  const dispatch = useGameDispatch();
  const waitingFor = useGameStore((s) => s.waitingFor);

  if (waitingFor?.type !== "OptionalCostChoice") return null;

  // React coerces keys before the modal can reject a malformed presentation.
  const id = promptOccurrence(presentation?.interaction_id);
  const opportunityId = promptOccurrence(opportunity);
  const valid = id === presentation?.interaction_id && opportunityId === opportunity;
  return (
    <OptionalCostModalContent
      key={id ?? opportunityId ?? promptOccurrence(derived?.waiting_for_identity)}
      waitingFor={waitingFor}
      presentation={valid ? presentation : undefined}
      opportunity={opportunity}
      dispatch={dispatch}
    />
  );
}

// ── Defiler Payment Modal ────────────────────────────────────────────

function DefilerPaymentModal() {
  const { t } = useTranslation("game");
  const dispatch = useGameDispatch();
  const waitingFor = useGameStore((s) => s.waitingFor);

  if (waitingFor?.type !== "DefilerPayment") return null;

  const { life_cost } = waitingFor.data;

  return (
    <ChoiceModal
      title={t("gamePage.defiler.title")}
      subtitle={t("gamePage.defiler.subtitle", { lifeCost: life_cost })}
      options={[
        { id: "0", label: t("gamePage.defiler.payLife", { lifeCost: life_cost }) },
        { id: "1", label: t("gamePage.defiler.decline") },
      ]}
      onChoose={(id) =>
        dispatch({ type: "DecideOptionalCost", data: { index: id === "0" ? 0 : 1 } })
      }
      onClose={() => dispatch({ type: "CancelCast" })}
    />
  );
}

// ── Optional Effect Choice Modal ────────────────────────────────────────

function OptionalEffectModal() {
  const derived = useGameStore((s) => s.gameState?.derived);
  const dispatch = useGameDispatch();
  const waitingFor = useGameStore((s) => s.waitingFor);
  const objects = useGameStore((s) => s.gameState?.objects);

  if (waitingFor?.type !== "OptionalEffectChoice" && waitingFor?.type !== "OpponentMayChoice") return null;

  return (
    <OptionalEffectModalContent
      waitingFor={waitingFor}
      submitter={derived?.unique_authorized_submitter}
      objects={objects}
      dispatch={dispatch}
      presentation={derived?.choice_presentation}
      promptIdentity={derived?.waiting_for_identity}
    />
  );
}

function ResolutionOptionalPaymentModal() {
  const dispatch = useGameDispatch();
  const waitingFor = useGameStore((s) => s.waitingFor);
  const canActForWaitingState = useCanActForWaitingState();

  if (waitingFor?.type !== "ResolutionOptionalPaymentChoice") return null;

  return (
    <ResolutionOptionalPaymentModalContent
      waitingFor={waitingFor}
      canActForWaitingState={canActForWaitingState}
      dispatch={dispatch}
    />
  );
}

// ── Top or Bottom Choice Modal (CR 401.4) ──────────────────────────────

function TopOrBottomModal() {
  const dispatch = useGameDispatch();
  const waitingFor = useGameStore((s) => s.waitingFor);
  const objects = useGameStore((s) => s.gameState?.objects);

  if (waitingFor?.type !== "TopOrBottomChoice" && waitingFor?.type !== "ClashCardPlacement") return null;

  return <TopOrBottomChoiceModalContent waitingFor={waitingFor} objects={objects} dispatch={dispatch} />;
}

// ── Mutate Merge Choice Modal (CR 702.140c + CR 731.2a) ────────────────

function MutateMergeModal() {
  const dispatch = useGameDispatch();
  const waitingFor = useGameStore((s) => s.waitingFor);
  const objects = useGameStore((s) => s.gameState?.objects);

  if (waitingFor?.type !== "MutateMergeChoice") return null;

  return <MutateMergeChoiceModalContent waitingFor={waitingFor} objects={objects} dispatch={dispatch} />;
}

function CipherEncodeModal() {
  const dispatch = useGameDispatch();
  const waitingFor = useGameStore((s) => s.waitingFor);
  const objects = useGameStore((s) => s.gameState?.objects);

  if (waitingFor?.type !== "CipherEncodeChoice") return null;

  return <CipherEncodeChoiceModalContent waitingFor={waitingFor} objects={objects} dispatch={dispatch} />;
}

// ── Exert Choice Modal (CR 701.43d: exert as it attacks) ────────────────

function ExertChoiceModal() {
  const { t } = useTranslation("game");
  const dispatch = useGameDispatch();
  const waitingFor = useGameStore((s) => s.waitingFor);
  const objects = useGameStore((s) => s.gameState?.objects);

  if (waitingFor?.type !== "ExertChoice") return null;

  const objectId = waitingFor.data.attacker;
  const object = objects?.[objectId];
  const name = object?.name ?? t("gamePage.exert.creatureFallback");

  return (
    <ChoiceModal
      title={t("gamePage.exert.title", { name })}
      subtitle={t("gamePage.exert.subtitle")}
      previewCardName={object?.name}
      previewCardTypes={object?.card_types}
      previewObjectId={objectId}
      options={[
        {
          id: "exert",
          label: t("gamePage.exert.exert"),
          description: t("gamePage.exert.exertDescription", { name }),
        },
        {
          id: "decline",
          label: t("gamePage.exert.decline"),
          description: t("gamePage.exert.declineDescription", { name }),
        },
      ]}
      onChoose={(id) =>
        dispatch({
          type: "ChooseExert",
          data: { exert: id === "exert" },
        })
      }
    />
  );
}

// ── Enlist Choice Modal (CR 702.154a: enlist as it attacks) ─────────────

function EnlistChoiceModal() {
  const { t } = useTranslation("game");
  const dispatch = useGameDispatch();
  const waitingFor = useGameStore((s) => s.waitingFor);
  const objects = useGameStore((s) => s.gameState?.objects);

  if (waitingFor?.type !== "EnlistChoice") return null;

  const attackerId = waitingFor.data.attacker;
  const attacker = objects?.[attackerId];
  const attackerName = attacker?.name ?? t("gamePage.enlist.attackerFallback");
  const creatureFallback = t("gamePage.enlist.creatureFallback");
  const options = [
    ...waitingFor.data.eligible.map((id) => {
      const enlisted = objects?.[id];
      const name = enlisted?.name ?? creatureFallback;
      return {
        id: String(id),
        label: name,
        description: t("gamePage.enlist.tapDescription", { name, attacker: attackerName }),
      };
    }),
    {
      id: "decline",
      label: t("gamePage.enlist.decline"),
      description: t("gamePage.enlist.declineDescription", { attacker: attackerName }),
    },
  ];

  return (
    <ChoiceModal
      title={t("gamePage.enlist.title", { name: attackerName })}
      subtitle={t("gamePage.enlist.subtitle")}
      previewCardName={attacker?.name}
      previewCardTypes={attacker?.card_types}
      previewObjectId={attackerId}
      options={options}
      onChoose={(id) =>
        dispatch({
          type: "ChooseEnlist",
          data: { target: id === "decline" ? null : Number(id) },
        })
      }
    />
  );
}

// ── Unless Payment Modal (CR 118.12) ────────────────────────────────────

function formatManaCost(cost: { type: string; shards?: string[]; generic?: number }): string {
  if (cost.type === "NoCost") return "0";
  const parts: string[] = [];
  if (cost.generic && cost.generic > 0) parts.push(`{${cost.generic}}`);
  for (const shard of cost.shards ?? []) {
    parts.push(`{${shard}}`);
  }
  return parts.join("") || "0";
}

function formatUnlessCost(
  cost:
    // CR 702.21a + CR 122.1 + CR 104.3d: Ward's player-counter cost is a real
    // discriminated variant with required fields (the engine's
    // `AbilityCost::GetPlayerCounters` always sends both) — rendered
    // unchanged, not reinterpreted (no lowercasing, no fallback defaults).
    | {
        type: "GetPlayerCounters";
        count: number;
        counter_kind: "Poison" | "Experience" | "Rad" | "Ticket";
      }
    | {
        type: string;
        cost?: { type: string; shards?: string[]; generic?: number };
        amount?: number;
        count?: number;
        /** Un-card `SayPhrase` cost: the phrase the payer says. */
        phrase?: string;
        /** CR 702.24a: how many times it must be said (Toy Boat: one per age counter). */
        repetitions?: number;
        /** Delivery pace; a `Quickly` pace carries the engine's window. */
        pace?: PhrasePace;
      },
  t: TFunction<"game">,
): string {
  // `"counter_kind" in cost` narrows via property presence rather than a
  // `cost.type` literal comparison — the sibling union member's `type: string`
  // is too wide for a `switch (cost.type)`/`cost.type === "GetPlayerCounters"`
  // check to exclude it, so `cost.counter_kind` would otherwise fail to
  // type-check inside that branch. The exhaustive switch below maps each
  // engine value to its i18n key explicitly rather than interpolating
  // `cost.counter_kind` directly into the key template — that would make the
  // display layer depend on the engine's serde string matching the locale
  // JSON's key names, an implicit coupling the compiler can't check. This way
  // a future `PlayerCounterKind` variant fails to compile here instead of
  // silently rendering a missing translation.
  if ("counter_kind" in cost) {
    const kindKey: "Poison" | "Experience" | "Rad" | "Ticket" = (() => {
      switch (cost.counter_kind) {
        case "Poison":
          return "Poison";
        case "Experience":
          return "Experience";
        case "Rad":
          return "Rad";
        case "Ticket":
          return "Ticket";
      }
    })();
    const kind = t(`gamePage.cost.playerCounterKind.${kindKey}`);
    return t("gamePage.cost.playerCounters", { count: cost.count, kind });
  }
  switch (cost.type) {
    case "Blight":
      return formatBlightCost(cost.count) ?? t("gamePage.cost.generic");
    // Legacy `UnlessCost` JSON (pre-2026-05-09 fold) — preserved for
    // saved-game compat.
    case "SayPhrase": {
      const times = cost.repetitions ?? 1;
      const phrase = cost.phrase ?? "";
      return times > 1
        ? t("unActions.sayPhrase.sayTimes", { phrase, count: times })
        : t("unActions.sayPhrase.say", { phrase });
    }
    case "Fixed":
      return cost.cost ? formatManaCost(cost.cost) : "0";
    case "DiscardCard":
      return t("gamePage.cost.discardCard");
    // Unified `AbilityCost` JSON (post-fold). Used by all newly produced
    // unless-payments, including the per-branch entries of `OneOf`.
    case "Mana":
      return cost.cost ? formatManaCost(cost.cost) : "0";
    case "Discard":
      return t("gamePage.cost.discardCard");
    case "PayLife": {
      const amount = typeof cost.amount === "number"
        ? cost.amount
        : (cost as { amount?: { type: string; value?: number } }).amount?.value ?? 0;
      return t("gamePage.cost.life", { amount });
    }
    case "Sacrifice": {
      const n = cost.count ?? 1;
      return t("gamePage.cost.sacrifice", { count: n });
    }
    case "ReturnToHand": {
      const n = cost.count ?? 1;
      return t("gamePage.cost.returnToHand", { count: n });
    }
    case "PayEnergy":
      return t("gamePage.cost.energy", { amount: cost.amount ?? 0 });
    default:
      return t("gamePage.cost.generic");
  }
}

/** The authority did not apply the submission: its bytes never left this
 *  host, or the authority refused it. Anything else may have been applied. */
function isDefinitivePaymentRefusal(err: unknown): boolean {
  return (
    err instanceof AdapterError &&
    (err.code === AdapterErrorCode.ACTION_NOT_SENT || err.code === AdapterErrorCode.ACTION_REJECTED)
  );
}

/** How often a closed spoken-payment window is re-reported while the engine,
 *  judging on its own clock, has not yet lapsed it. */
const SAY_PHRASE_EXPIRY_RETRY_MS = 250;

/**
 * The say-it prompt for a `SayPhrase` unless-cost. Answering "pay" says the
 * phrase. Toy Boat's cumulative upkeep asks for the phrase once per age counter
 * *quickly*: the engine publishes both the repetition count (CR 702.24a) and the
 * pace window, and this panel's only job is to collect that many clicks and time
 * them. A lapsed window is reported as declining the payment (CR 118.12a), so the
 * engine -- not the client -- produces the sacrifice.
 */
function SayPhrasePanel({
  phrase,
  repetitions,
  quickWindowMs,
  sayPayment,
  effect,
}: {
  phrase: string;
  /** Sayings the engine still owes an answer for (one click each). */
  repetitions: number;
  /** Present for a "quickly" payment: each click must land inside the window. */
  quickWindowMs?: number;
  /** The engine-owned instance of this payment, when it is a timed one. */
  sayPayment?: SayPhrasePayment | null;
  effect?: string;
}) {
  const { t } = useTranslation("game");
  const dispatch = useGameDispatch();
  // The ENGINE owns this payment. `sayPayment` is the instance it minted for
  // this prompt: how many sayings it has actually accepted and the host instant
  // by which the next one must arrive. Each click is a host-stamped observation
  // (`SayPhrase`) that the engine validates against that deadline, so a pause is
  // judged by the engine and this panel only renders the result.
  const said = sayPayment?.said ?? 0;
  const total = Math.max(1, sayPayment?.owed ?? repetitions);
  const required = total;
  const paymentId = sayPayment?.id ?? 0;
  // Continue the host sequence the engine already accepted. A client that
  // reconnects mid-payment must not replay a sequence number: the engine rejects
  // it as a duplicate (`SayPhrasePayment::observe`).
  const seq = useRef(sayPayment?.last_seq ?? 0);
  // The host instant of this payment's most recent click. It is what the
  // engine validates, so the window is armed from it rather than from an
  // acknowledgement (a slow round trip must not shorten the player's window).
  const lastSaidAt = useRef<number | null>(null);
  // Sayings submitted by this panel that the engine has not accepted yet,
  // keyed by the host sequence they carry. A definite no-send retracts exactly
  // the attempt it settled, and the engine's accepted count below is the
  // authority for progress.
  const [inFlight, setInFlight] = useState<Map<number, number>>(() => new Map());
  const inFlightRef = useRef(inFlight);
  inFlightRef.current = inFlight;
  const paymentIdRef = useRef(paymentId);
  paymentIdRef.current = paymentId;
  // A phrase paid at the payer's own pace has no host stamps: its clicks are
  // counted locally until the engine's prompt closes.
  const [quietReported, setQuietReported] = useState(said);
  // Identifies the latest untimed click. An untimed payment has no engine
  // instance to fence by, so a completion only reconciles the count while its
  // click is still the latest one this panel made for the current payment.
  const quietAttempt = useRef(0);
  const reported =
    quickWindowMs === undefined ? quietReported : said + inFlight.size;
  // Increment this to force the timer effect to re-evaluate when local click
  // state changes (lastSaidAt/current inFlight). The effect is the single
  // authority for starting/stopping the timer; say() only updates refs.
  const [timerTrigger, setTimerTrigger] = useState(0);

  // A fresh engine instance is a fresh payment; local progress restarts from
  // it.
  useEffect(() => {
    seq.current = sayPayment?.last_seq ?? 0;
    lastSaidAt.current = null;
    setInFlight(new Map());
    setQuietReported(said);
    quietAttempt.current += 1;
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [paymentId]);

  useEffect(() => {
    if (quickWindowMs === undefined) {
      setQuietReported((current) => Math.max(current, said));
    }
  }, [quickWindowMs, said]);

  // Drop attempts the engine has accepted. Until this runs, the local suffix
  // keeps a rapid click from over-reporting past the payment's requirement.
  // `last_seq` is the published sequence authority; `said` covers a state that
  // predates it (or a stand-in engine that only publishes the count), where
  // the accepted attempts are exactly the first `said` sequences.
  const lastAcceptedSeq = Math.max(sayPayment?.last_seq ?? 0, said);
  useEffect(() => {
    setInFlight((current) => {
      let next: Map<number, number> | null = null;
      for (const attemptSeq of current.keys()) {
        if (attemptSeq > lastAcceptedSeq) continue;
        next ??= new Map(current);
        next.delete(attemptSeq);
      }
      return next ?? current;
    });
  }, [lastAcceptedSeq]);

  // Toy Boat's digital timing policy measures the pace: the window times the pause
  // *between* sayings, so it only starts once a saying has been made: a single
  // required saying has no pause to measure and must never expire before it is
  // made. It is armed from the host instant of the player's own click, so only
  // an actual pause can lapse it, and a saying still awaiting an
  // acknowledgement holds it (the engine already has that answer). A payment
  // restored after a reload or reconnect has no click from this panel, so it is
  // armed from the deadline the engine retained (same epoch-millisecond domain).
  //
  // A closed window is reported as an EXPIRY, never as a saying: the engine
  // lapses the payment only once its clock is past the deadline, and an expiry
  // never counts toward the payment. The report is sent strictly after the
  // deadline and repeated until the engine closes the prompt, because the
  // engine judges it on its own (possibly server) clock.
  const retainedDeadline = sayPayment?.deadline_ms;
  // Track the current deadline in a ref. The timer callback reads this ref
  // directly so it always uses the latest deadline without needing to be
  // restarted on every local saying.
  const deadlineRef = useRef<number | null>(null);
  const timerRef = useRef<ReturnType<typeof setTimeout> | undefined>(undefined);
  const mountedRef = useRef(true);

  useEffect(() => {
    mountedRef.current = true;
    return () => {
      mountedRef.current = false;
      if (timerRef.current) {
        clearTimeout(timerRef.current);
        timerRef.current = undefined;
      }
      deadlineRef.current = null;
    };
  }, []);

  // Compute the current deadline based on latest click or retained deadline.
  const computeDeadline = (): number | null => {
    const hasLocalClick = lastSaidAt.current !== null;
    const hasRestoredDeadline = said > 0 && retainedDeadline !== undefined && retainedDeadline !== null;
    if (quickWindowMs === undefined || (!hasLocalClick && !hasRestoredDeadline)) return null;
    return lastSaidAt.current !== null ? lastSaidAt.current + quickWindowMs : retainedDeadline!;
  };

  // Start the expiry timer. The callback reads deadlineRef.current so it
  // automatically uses the latest deadline (updated by `say` on each click
  // or by this effect on engine acknowledgement).
  const startTimer = () => {
    if (timerRef.current) clearTimeout(timerRef.current);
    const check = () => {
      if (!mountedRef.current) return;
      if (paymentIdRef.current !== paymentId) return;
      const deadline = deadlineRef.current;
      if (deadline === null) return;
      const now = sayPhraseHostClockMs();
      if (now <= deadline) {
        timerRef.current = setTimeout(check, deadline - now + 1);
        return;
      }
      void dispatch({
        type: "SayPhrase",
        data: { payment: paymentId, seq: 0, at_ms: now, report: "Expiry" },
      }).catch(() => {});
      if (!mountedRef.current || paymentIdRef.current !== paymentId) return;
      timerRef.current = setTimeout(check, SAY_PHRASE_EXPIRY_RETRY_MS);
    };
    const deadline = deadlineRef.current;
    if (deadline !== null) {
      timerRef.current = setTimeout(check, Math.max(0, deadline - sayPhraseHostClockMs() + 1));
    }
  };

  // Effect: compute deadline and start/stop timer when engine acknowledges a saying
  // (said changes), payment/retained deadline changes, or local click state changes
  // (timerTrigger). The effect is the single authority for the timer; say() and
  // the rejection handler only update refs and increment timerTrigger.
  //
  // The timer only arms AFTER the first saying (said > 0 or a local click).
  // A fresh prompt with said = 0 has no pause to measure; the window starts
  // on the first click. A restored payment (said > 0) arms from the engine's
  // retained deadline_ms.
  //
  // The digital window measures the gap BETWEEN sayings. A payment requiring
  // only one saying (required === 1) has no gap to measure and must never
  // expire before that saying is made. Once said >= required the payment is
  // complete and no timer runs.
  useEffect(() => {
    // Toy Boat's reminder text forbids pausing between sayings, and the window's
    // length is this client's digital timing policy. With one saying owed there
    // is no gap to time, so the expiry report is never scheduled. The engine
    // judges every report against its own deadline.
    const hasGapToMeasure = required > 1 && (said > 0 || lastSaidAt.current !== null);
    const isComplete = said >= required;

    if (!hasGapToMeasure || isComplete) {
      if (timerRef.current) {
        clearTimeout(timerRef.current);
        timerRef.current = undefined;
      }
      deadlineRef.current = null;
      return;
    }

    const deadline = computeDeadline();
    if (deadline === null) {
      if (timerRef.current) {
        clearTimeout(timerRef.current);
        timerRef.current = undefined;
      }
      deadlineRef.current = null;
      return;
    }
    deadlineRef.current = deadline;
    startTimer();
    return () => {
      if (timerRef.current) clearTimeout(timerRef.current);
    };
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [dispatch, paymentId, quickWindowMs, retainedDeadline, said, required, timerTrigger]);

  const submitSaying = (at: number, retriesLeft: number) => {
    seq.current += 1;
    const attemptSeq = seq.current;
    const attemptPayment = paymentId;
    const nextInFlight = new Map(inFlightRef.current);
    nextInFlight.set(attemptSeq, at);
    inFlightRef.current = nextInFlight;
    setInFlight(nextInFlight);
    void dispatch({
      type: "SayPhrase",
      data: { payment: attemptPayment, seq: attemptSeq, at_ms: at, report: "Saying" },
    }).catch((err) => {
      // Fence the settlement by the payment and sequence that issued it: a
      // rejection from an older payment must never decrement a replacement's
      // count, and a stale attempt must not retract a newer one.
      if (paymentIdRef.current !== attemptPayment) return;
      const updatedInFlight = new Map(inFlightRef.current);
      updatedInFlight.delete(attemptSeq);
      inFlightRef.current = updatedInFlight;
      setInFlight(updatedInFlight);
      const remainingCount = updatedInFlight.size;

      if (err instanceof AdapterError && err.code === AdapterErrorCode.ACTION_NOT_SENT && retriesLeft > 0) {
        // Definite no-send: the bytes never left this host. Retry the SAME
        // spoken instant as a fresh sequence. The engine requires a newer
        // sequence, and an observation that never arrived cannot consume one
        // of the sayings.
        submitSaying(at, retriesLeft - 1);
        return;
      }

      if (isDefinitivePaymentRefusal(err) || retriesLeft === 0) {
        if (remainingCount === 0) {
          lastSaidAt.current = null;
        } else {
          lastSaidAt.current = Math.max(...updatedInFlight.values());
        }
        // Notify the timer effect to re-evaluate.
        setTimerTrigger((t) => t + 1);
      }
    });
  };

  const say = () => {
    // One click is one saying, and the engine accepts no more than the payment
    // requires (a rapid double click must not over-report).
    if (reported >= total) return;
    if (quickWindowMs === undefined) {
      quietAttempt.current += 1;
      const attempt = quietAttempt.current;
      setQuietReported((current) => current + 1);
      void dispatch({ type: "PayUnlessCost", data: { pay: true } }).catch((err) => {
        // A later click or a fresh payment owns the count now.
        if (quietAttempt.current !== attempt) return;
        // The payment was definitely not made — the bytes never left, or the
        // authority refused it (e.g. while a takeback vote was pending) — so
        // the prompt may still be current: reopen the saying. A rejection in
        // doubt leaves the count, since the engine may have taken the saying.
        if (isDefinitivePaymentRefusal(err)) {
          setQuietReported((current) => Math.max(said, current - 1));
        }
      });
      return;
    }
    const at = sayPhraseHostClockMs();
    lastSaidAt.current = at;
    // Update the deadline ref. The timer effect will pick up the new deadline
    // and (re)start the timer.
    deadlineRef.current = at + quickWindowMs;
    // Notify the timer effect that local click state changed.
    setTimerTrigger((t) => t + 1);
    submitSaying(at, 2);
  };

  return (
    <AnimatePresence>
      <motion.div
        className="game-board-x fixed bottom-0 z-40 flex justify-center px-2 pb-4"
        initial={{ y: 80, opacity: 0 }}
        animate={{ y: 0, opacity: 1 }}
        exit={{ y: 80, opacity: 0 }}
        transition={{ duration: 0.25 }}
      >
        <div className="w-full max-w-md rounded-xl border border-fuchsia-300/30 bg-gray-900/95 p-4 shadow-2xl ring-1 ring-gray-700">
          <h3 className="mb-3 text-center text-sm font-semibold text-gray-300">
            {t("unActions.sayPhrase.title")}
          </h3>
          {effect && (
            <p className="mb-2 text-center text-xs text-gray-400">{effect}</p>
          )}
          {quickWindowMs !== undefined && required > 1 && (
            <p className="mb-2 text-center text-xs font-semibold text-fuchsia-200">
              {t("unActions.sayPhrase.quickly")}
            </p>
          )}
          <div className="flex flex-col items-center gap-3">
            {/* The text box that says the phrase: one click per repetition. */}
            <button
              type="button"
              onClick={say}
              aria-label={t("unActions.sayPhrase.say", { phrase })}
              className="w-full rounded-lg border-2 border-fuchsia-300/40 bg-gray-950 px-4 py-3 text-center font-mono text-lg font-semibold text-fuchsia-100 shadow-inner transition hover:border-fuchsia-300/70 active:scale-[0.98]"
            >
              {phrase}
            </button>
            {required > 1 && (
              <p className="text-center text-xs text-gray-400">
                {t("unActions.sayPhrase.progress", { said, required })}
              </p>
            )}
            <button
              type="button"
              onClick={() =>
                dispatch({ type: "PayUnlessCost", data: { pay: false } })
              }
              className="min-h-11 rounded-lg bg-gray-700 px-4 py-1.5 text-sm font-semibold text-gray-200 transition hover:bg-gray-600"
            >
              {t("unActions.sayPhrase.stayQuiet")}
            </button>
          </div>
        </div>
      </motion.div>
    </AnimatePresence>
  );
}

function PriorUnlessPollChoices() {
  const { t } = useTranslation("game");
  const poll = useGameStore((s) => s.gameState?.pending_player_scope_unless_punishment);
  const objects = useGameStore((s) => s.gameState?.objects);

  if (!poll || (poll.payments.length === 0 && poll.declining_players.length === 0)) {
    return null;
  }

  return (
    <div className="mb-3 space-y-1 rounded-lg border border-white/10 bg-black/25 px-3 py-2 text-xs text-gray-300">
      {poll.payments.map((payment) => {
        const choice =
          payment.action === "Sacrifice"
            ? payment.objects
                .map((pin) => objects?.[pin.object_id]?.name)
                .filter((name): name is string => Boolean(name))
                .join(", ") || t("gamePage.cost.sacrifice_one")
            : t("gamePage.cost.discardCard");
        return (
          <div key={`pay-${payment.player}`}>
            {t("gamePage.unlessPayment.priorChoice", { id: payment.player + 1, choice })}
          </div>
        );
      })}
      {poll.declining_players.map((playerId) => (
        <div key={`decline-${playerId}`}>
          {t("gamePage.unlessPayment.priorChoice", {
            id: playerId + 1,
            choice: t("gamePage.unlessPayment.dontPay"),
          })}
        </div>
      ))}
    </div>
  );
}

function UnlessPaymentPanel() {
  const { t } = useTranslation("game");
  const dispatch = useGameDispatch();
  const waitingFor = useGameStore((s) => s.waitingFor);
  const sayPayment = useGameStore((s) => s.gameState?.say_payment ?? null);
  // CR 118.12a: the engine names the object the payment decides (each revealed
  // card of a Sword-Point Diplomacy loop), so the payer knows what they protect.
  const affectedObjectId =
    waitingFor?.type === "UnlessPayment" ? waitingFor.data.affected_object : undefined;
  const affectedObject = useGameStore((s) =>
    affectedObjectId != null ? s.gameState?.objects[affectedObjectId] : undefined,
  );
  const inspectHoverProps = useInspectHoverProps();
  const drawCost = useGameStore((s) => s.gameState?.derived?.unless_draw_cost);

  if (waitingFor?.type !== "UnlessPayment") return null;

  const description = waitingFor.data.effect_description ?? t("gamePage.unlessPayment.defaultEffect");
  const effect = description.charAt(0).toUpperCase() + description.slice(1);

  // Un-card say-it payment (Rod of Spanking's "unless that player says ..."):
  // the "payment" is a spoken phrase, so it gets its own button and gag.
  if (waitingFor.data.cost.type === "SayPhrase") {
    const sayCost = waitingFor.data.cost;
    return (
      <SayPhrasePanel
        phrase={sayCost.phrase}
        repetitions={sayCost.repetitions ?? 1}
        quickWindowMs={
          sayCost.pace?.type === "Quickly" ? sayCost.pace.max_gap_ms : undefined
        }
        sayPayment={sayPayment}
        effect={effect}
      />
    );
  }

  const costDisplay = drawCost
    ? unlessDrawCostLabel(drawCost)
    : formatUnlessCost(waitingFor.data.cost, t);

  return (
    <AnimatePresence>
      <motion.div
        className="game-board-x fixed bottom-0 z-40 flex justify-center px-2 pb-4"
        initial={{ y: 80, opacity: 0 }}
        animate={{ y: 0, opacity: 1 }}
        exit={{ y: 80, opacity: 0 }}
        transition={{ duration: 0.25 }}
      >
        <div className="w-full max-w-md rounded-xl border border-white/10 bg-gray-900/95 p-4 shadow-2xl ring-1 ring-gray-700">
          <h3 className="mb-3 text-center text-sm font-semibold text-gray-300">
            <RichLabel
              text={t("gamePage.unlessPayment.title", { effect })}
              size="sm"
            />
          </h3>
          {affectedObject && affectedObjectId != null && (
            <p
              className="-mt-2 mb-3 text-center text-xs font-medium text-gray-400"
              {...inspectHoverProps(affectedObjectId)}
            >
              {affectedObject.name}
            </p>
          )}
          <PriorUnlessPollChoices />
          <div className="flex justify-center gap-3">
            <button
              onClick={() =>
                dispatch({ type: "PayUnlessCost", data: { pay: true } })
              }
              className={gameButtonClass({ tone: "emerald", size: "md" })}
            >
              <RichLabel
                text={t("gamePage.cost.pay", { cost: costDisplay })}
                size="sm"
              />
            </button>
            {unlessPaymentCanBeDeclined(drawCost) && (
              <button
                onClick={() =>
                  dispatch({ type: "PayUnlessCost", data: { pay: false } })
                }
                className="rounded-lg bg-gray-700 px-4 py-1.5 text-sm font-semibold text-gray-200 transition hover:bg-gray-600"
              >
                {t("gamePage.unlessPayment.dontPay")}
              </button>
            )}
          </div>
        </div>
      </motion.div>
    </AnimatePresence>
  );
}

// CR 118.12a: Disjunctive unless-cost choice \u2014 the player picks **which**
// sub-cost branch to pay (or declines all branches). Mirrors
// `UnlessPaymentModal` but enumerates one option per sub-cost plus a
// decline. Drives Tergrid's Lantern's "sacrifice ... or discard ..."
// punisher pattern.
function UnlessPaymentChooseCostModal() {
  const { t } = useTranslation("game");
  const dispatch = useGameDispatch();
  const waitingFor = useGameStore((s) => s.waitingFor);
  const objects = useGameStore((s) => s.gameState?.objects);

  if (waitingFor?.type !== "UnlessPaymentChooseCost") return null;

  const affectedObjectId = waitingFor.data.affected_object;
  const affectedObject =
    affectedObjectId != null ? objects?.[affectedObjectId] : undefined;
  const costs = waitingFor.data.costs as Array<{
    type: string;
    cost?: { type: string; shards?: string[]; generic?: number };
    amount?: number;
    count?: number;
  }>;
  const description = waitingFor.data.effect_description ?? t("gamePage.unlessPayment.defaultChooseCost");
  const effect = description.charAt(0).toUpperCase() + description.slice(1);

  const branchOptions = costs.map((cost, idx) => ({
    id: String(idx),
    label: formatUnlessCost(cost, t),
  }));

  return (
    <ChoiceModal
      title={t("gamePage.unlessPayment.titleChooseOne", { effect })}
      subtitle={affectedObject?.name}
      previewObjectId={affectedObject ? affectedObjectId : undefined}
      options={[
        ...branchOptions,
        { id: "decline", label: t("gamePage.unlessPayment.takeEffect") },
      ]}
      footer={<PriorUnlessPollChoices />}
      onChoose={(id) => {
        // CR 118.12a: Typed `UnlessCostBranch` discriminant — `Decline`
        // falls through to the effect, `Pay { index }` selects the
        // sub-cost. Mirrors the Rust enum exactly.
        const choice =
          id === "decline"
            ? ({ type: "Decline" } as const)
            : ({ type: "Pay", data: { index: Number.parseInt(id, 10) } } as const);
        dispatch({
          type: "ChooseUnlessCostBranch",
          data: { choice },
        });
      }}
    />
  );
}

function ActivationCostOneOfChoiceModal() {
  const { t } = useTranslation("game");
  const dispatch = useGameDispatch();
  const waitingFor = useGameStore((s) => s.waitingFor);

  if (waitingFor?.type !== "ActivationCostOneOfChoice") return null;

  const branchOptions = waitingFor.data.costs.map((cost: SerializedAbilityCost, idx: number) => ({
    id: String(idx),
    label: formatAbilityCost(cost),
  }));

  return (
    <ChoiceModal
      title={t("gamePage.activationCost.title")}
      options={branchOptions}
      onChoose={(id) =>
        dispatch({
          type: "ChooseActivationCostBranch",
          data: { index: Number.parseInt(id, 10) },
        })
      }
    />
  );
}

function MeldChoiceModal() {
  const { t } = useTranslation("game");
  const dispatch = useGameDispatch();
  const waitingFor = useGameStore((s) => s.waitingFor);
  const canActForWaitingState = useCanActForWaitingState();
  const objects = useGameStore((s) => s.gameState?.objects);

  if (!canActForWaitingState) return null;

  if (waitingFor?.type === "MeldPairChoice") {
    const choices = waitingFor.data.choices;
    return (
      <ChoiceModal
        title={t("gamePage.meld.choosePair")}
        options={choices.map((choice, index) => ({
          id: String(index),
          label: `${objects?.[choice.source_id]?.name ?? choice.expected_source} + ${objects?.[choice.partner_id]?.name ?? choice.expected_partner}`,
          description: t("gamePage.meld.into", { result: choice.result }),
        }))}
        onChoose={(id) => {
          const choice = choices[Number.parseInt(id, 10)];
          if (!choice) return;
          dispatch({
            type: "ChooseMeldPair",
            data: { source_id: choice.source_id, partner_id: choice.partner_id },
          });
        }}
      />
    );
  }

  // CR 508.4 + CR 508.7: attack-entry target choices keep the dialog.
  // `EntryBlockingAttackerChoice` (CR 509.4) is intentionally absent here —
  // the player picks the attacker on the board via TargetingOverlay.
  if (
    waitingFor?.type === "MeldAttackTargetChoice" ||
    waitingFor?.type === "EntryAttackTargetChoice"
  ) {
    const targets = waitingFor.data.valid_targets;
    return (
      <ChoiceModal
        title={t("gamePage.meld.chooseAttackTarget")}
        // Several added tokens can each owe this choice; name the one it is for.
        subtitle={waitingFor.type === "EntryAttackTargetChoice" ? objects?.[waitingFor.data.object_id]?.name : undefined}
        options={targets.map((target, index) => {
          const label = target.type === "Player"
            ? t("gamePage.meld.player", { id: target.data })
            : objects?.[target.data]?.name ?? t("gamePage.meld.permanent", { id: target.data });
          return { id: String(index), label };
        })}
        onChoose={(id) => {
          const target = targets[Number.parseInt(id, 10)];
          if (!target) return;
          dispatch({ type: "ChooseEntryAttackTarget", data: { target } });
        }}
      />
    );
  }

  return null;
}

function DebugModeBanner() {
  const { t } = useTranslation("game");
  const active = useUiStore((s) => s.debugInteractionMode);
  const visible = useUiStore((s) => s.debugClickModeButtonVisible);
  const toggle = useUiStore((s) => s.toggleDebugInteractionMode);

  if (!active && !visible) return null;

  return (
    <div className="fixed left-1/2 top-2 z-50 -translate-x-1/2">
      <button
        onClick={toggle}
        className={
          "rounded-full border px-4 py-1.5 font-mono text-xs font-semibold shadow-lg backdrop-blur-sm transition-colors " +
          (active
            ? "border-amber-500/40 bg-amber-950/80 text-amber-300 hover:bg-amber-900/80"
            : "border-gray-600/50 bg-gray-950/75 text-gray-400 hover:border-amber-600/50 hover:text-amber-300")
        }
      >
        {active ? t("gamePage.debug.modeBanner") : t("gamePage.debug.modeButtonOff")}
      </button>
    </div>
  );
}
