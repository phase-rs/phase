import {
  useEffect,
  useRef,
  type ReactNode,
  type RefObject,
} from "react";
import { useNavigate, useSearchParams } from "react-router";
import { useTranslation } from "react-i18next";

import { ConnectionDot } from "../multiplayer/ConnectionDot.tsx";
import { EngineModeBadge } from "./EngineModeBadge.tsx";
import { FullscreenButton } from "./FullscreenButton.tsx";
import { VolumeControl } from "./VolumeControl.tsx";
import { clearGame } from "../../stores/gameStore.ts";
import { useDraftStore } from "../../stores/draftStore.ts";
import { useMultiplayerDraftStore } from "../../stores/multiplayerDraftStore.ts";
import { useUiStore } from "../../stores/uiStore.ts";
import { displayedBuildHash } from "../../services/buildInfo.ts";
import { useCardDataMeta } from "../../hooks/useCardDataMeta.ts";
import { useExitAfterConcede, useConcedeHandler } from "../../hooks/useConcedeHandler.ts";
import type { ResolvedMultiplayerBoardLayout } from "../../stores/preferencesStore.ts";

/**
 * Who a rollback request is addressed to. A string union rather than a boolean
 * because the axis is *who the audience is*, not a yes/no: at a table the
 * request is a proposal every other human votes on; solo vs. AI there is nobody
 * to ask and it is simply an undo. Only the label differs — the wire request is
 * the same either way.
 */
export type TakebackAudience = "table" | "solo";

interface GameMenuProps {
  gameId: string;
  /** Offers the "Show AI Hand" toggle: an AI game whose transport can honor it. */
  isAiMode: boolean;
  isOnlineMode: boolean;
  showAiHand: boolean;
  onToggleAiHand: () => void;
  logPanelOpen: boolean;
  onToggleGameLog: () => void;
  /** The currently displayed layout, already resolved from the raw preference. */
  multiplayerBoardLayout?: ResolvedMultiplayerBoardLayout;
  /** The board shows every opponent's seat side by side, with a header under this button. */
  splitBoardActive?: boolean;
  onToggleMultiplayerBoardLayout?: () => void;
  showMultiplayerSplitLayoutNudge?: boolean;
  onTryMultiplayerSplitLayout?: () => void;
  onDismissMultiplayerSplitLayoutNudge?: () => void;
  onSettingsClick: () => void;
  /** Optional shared authority for the persistent hamburger launcher. */
  menuTriggerRef?: RefObject<HTMLButtonElement | null>;
  onHelpClick: () => void;
  onConcede?: () => void;
  /** The game has ended. The menu stays open for the log and the replay
   *  export, but offers no way out of a live game: no Concede, since there is
   *  nothing left to concede, and no draft exit, since a live draft exit
   *  records a loss or leaves the pod. The results screen's own exits wait
   *  until the real result has been recorded. */
  gameOver?: boolean;
  /** GH #1507: ask every other human player to approve rolling the game
   * back to the state before this player's last action. Online-only. */
  onRequestTakeback?: () => void;
  /** Label axis for the entry above. Defaults to `"table"`, which is the
   *  pre-existing wording. */
  takebackAudience?: TakebackAudience;
  /** Show the always-visible Sandbox Tools button. Gated by the caller to
   *  game modes where debug actions actually work (vs-AI, local, or a
   *  multiplayer sandbox). */
  showSandboxTools?: boolean;
  onSandboxToolsClick?: () => void;
  /** Toggles Click Mode directly. Present only where debug actions apply —
   *  the prop's presence is the authority (GamePage decides). */
  debugInteractionMode?: boolean;
  onToggleDebugInteractionMode?: () => void;
  debugClickModeButtonVisible?: boolean;
  onToggleDebugClickModeButtonVisible?: () => void;
  /** Show the always-visible "Report a card problem" flag button. Gated by the
   *  caller to live, participating (non-spectate) games. */
  showReportCard?: boolean;
  onReportCardClick?: () => void;
}

export function GameMenu({
  gameId,
  isAiMode,
  isOnlineMode,
  showAiHand,
  onToggleAiHand,
  logPanelOpen,
  onToggleGameLog,
  multiplayerBoardLayout,
  splitBoardActive = false,
  onToggleMultiplayerBoardLayout,
  showMultiplayerSplitLayoutNudge = false,
  onTryMultiplayerSplitLayout,
  onDismissMultiplayerSplitLayoutNudge,
  onSettingsClick,
  menuTriggerRef,
  onHelpClick,
  onConcede,
  gameOver = false,
  onRequestTakeback,
  takebackAudience = "table",
  showSandboxTools,
  onSandboxToolsClick,
  debugInteractionMode = false,
  onToggleDebugInteractionMode,
  debugClickModeButtonVisible = false,
  onToggleDebugClickModeButtonVisible,
  showReportCard,
  onReportCardClick,
}: GameMenuProps) {
  const { t } = useTranslation();
  const navigate = useNavigate();
  const [searchParams] = useSearchParams();
  // In the UI store rather than local state so page chrome painted above the
  // board (the game-over review banner) can step out of the dropdown's way.
  const open = useUiStore((s) => s.gameMenuOpen);
  const setOpen = useUiStore((s) => s.setGameMenuOpen);
  // A menu left open must not outlive this game page.
  useEffect(() => () => setOpen(false), [setOpen]);
  const menuRef = useRef<HTMLDivElement>(null);
  const ownedMenuTriggerRef = useRef<HTMLButtonElement>(null);
  const resolvedMenuTriggerRef = menuTriggerRef ?? ownedMenuTriggerRef;
  const cardDataMeta = useCardDataMeta();
  const buildHash = displayedBuildHash();
  const isDraft = searchParams.get("source") === "draft" && !!searchParams.get("draftId");
  const isDraftPodMatch = searchParams.get("mode") === "draft-match";
  const boardLayoutToggleLabel = multiplayerBoardLayout === "split"
    ? t("gameMenu.boardLayoutSplit")
    : t("gameMenu.boardLayoutLegacy");
  const boardLayoutToggleTitle = multiplayerBoardLayout === "split"
    ? t("gameMenu.switchToLegacyView")
    : t("gameMenu.switchToSplitView");

  const exitAfterConcede = useExitAfterConcede(gameId);
  const handleConcede = useConcedeHandler({
    gameId,
    isOnlineMode,
    isDraft,
    isDraftPodMatch,
    onConcede,
  });

  const openSurfaceFromMenu = (openSurface: () => void) => {
    // The selected menu item unmounts as this dropdown closes. Move focus to
    // its stable launcher first so the surface can capture a durable return
    // target rather than <body> during the same React commit.
    resolvedMenuTriggerRef.current?.focus();
    setOpen(false);
    openSurface();
  };

  useEffect(() => {
    if (!open) return;
    function handleClick(e: MouseEvent) {
      if (menuRef.current && !menuRef.current.contains(e.target as Node)) {
        setOpen(false);
      }
    }
    document.addEventListener("mousedown", handleClick);
    return () => document.removeEventListener("mousedown", handleClick);
  }, [open, setOpen]);

  return (
    <div
      ref={menuRef}
      data-game-menu-anchor
      /* Row, not a column: the engine badge sits beside the menu button. The
         dropdown below is absolutely positioned, so it stays anchored to this
         container's left edge and is unaffected by the row's flow. */
      // With an open left stack column on a short screen, the restore tab stands beside the trigger
      // (`PEEK_RESTORE_TAB`). The engine badge then starts past the tab's touch area: the gap is that
      // edge less the row's inset and the scaled trigger width already in the row.
      className={`fixed z-40 flex items-center gap-2
        [body:has([data-stack-left-column]):has([data-peek-tab=""])_&]:[@media(max-height:499px)]:[--restore-end:calc(max(50px,3rem_+_2px)_+_max(36px,2.25rem)_+_8px)]`}
      style={{
        columnGap: "max(0.5rem, var(--restore-end, 0px) + 8px - 0.5rem - 2.25rem * var(--screen-scale))",
        // Fixed, so the board grid's rail padding does not apply — the
        // left-dock log offset has to be added here, mirroring how the action
        // rail consumes `--game-right-rail-offset`.
        left: "calc(env(safe-area-inset-left) + 0.5rem + var(--game-left-rail-offset, 0px))",
        top: "calc(env(safe-area-inset-top) + var(--game-top-overlay-offset, 0px) + 0.75rem)",
      }}
    >
      <div className="game-scaled-chrome flex h-9 w-9 items-center justify-center rounded-full border border-cyan-200/45 bg-slate-950/84 shadow-[0_8px_22px_rgba(0,0,0,0.32),0_0_14px_rgba(34,211,238,0.22)] backdrop-blur-md">
        <button
          ref={resolvedMenuTriggerRef}
          onClick={() => {
            setOpen(!open);
          }}
          // The phone tap area is the 44px square in the screen's corner, less the corner itself: a tap
          // there is how a player dismisses things. No further down, where the first opponent's tab is.
          // A split board's first seat header fills that corner, so there the button keeps its own size.
          className={`${splitBoardActive ? "" : "phone-hit touch-phone:before:!-left-[13px] touch-phone:before:!-top-[17px] touch-phone:before:!-right-[5px] touch-phone:before:!-bottom-px touch-phone:before:[clip-path:polygon(12px_0,100%_0,100%_100%,0_100%,0_16px,12px_16px)] touch-phone:relative"} flex h-7 w-7 items-center justify-center rounded-full border transition-colors ${
            open
              ? "border-cyan-200/80 bg-cyan-300/18 text-cyan-50"
              : "border-white/15 bg-white/7 text-gray-100 hover:border-cyan-200/70 hover:bg-cyan-300/14"
          }`}
          aria-label={t("gameMenu.menu")}
          title={t("gameMenu.menu")}
          aria-haspopup="true"
          aria-expanded={open}
        >
          <svg
            xmlns="http://www.w3.org/2000/svg"
            viewBox="0 0 20 20"
            fill="currentColor"
            className="h-4 w-4"
          >
            <path
              fillRule="evenodd"
              d="M2 4.75A.75.75 0 0 1 2.75 4h14.5a.75.75 0 0 1 0 1.5H2.75A.75.75 0 0 1 2 4.75ZM2 10a.75.75 0 0 1 .75-.75h14.5a.75.75 0 0 1 0 1.5H2.75A.75.75 0 0 1 2 10Zm0 5.25a.75.75 0 0 1 .75-.75h14.5a.75.75 0 0 1 0 1.5H2.75a.75.75 0 0 1-.75-.75Z"
              clipRule="evenodd"
            />
          </svg>
        </button>
      </div>
      <EngineModeBadge />
      {open && (
        <div
          aria-label={t("gameMenu.menu")}
          // A moved-aside dialog's restore tab yields while this is open (`PEEK_RESTORE_TAB`).
          data-peek-yields=""
          className="game-menu-scroll thin-scrollbar absolute left-0 top-full mt-1 w-72 max-w-[calc(100vw-1rem)] touch-pan-y overflow-y-auto overscroll-contain rounded-lg border border-gray-700 bg-gray-900/95 py-1 shadow-xl backdrop-blur-sm"
        >
          <div className="mb-1 flex items-center gap-1 border-b border-gray-700/80 px-2 pb-1">
            <VolumeControl variant="game" />
            <FullscreenButton variant="game" />
            {isOnlineMode && <ConnectionDot />}
          </div>
          <MenuSectionLabel label={t("gameMenu.sections.view")} />
          {multiplayerBoardLayout && onToggleMultiplayerBoardLayout && (
            <MenuButton
              label={boardLayoutToggleTitle}
              active={multiplayerBoardLayout === "split"}
              status={boardLayoutToggleLabel}
              onClick={() => {
                onToggleMultiplayerBoardLayout();
                setOpen(false);
              }}
            />
          )}
          {showMultiplayerSplitLayoutNudge &&
            onTryMultiplayerSplitLayout &&
            onDismissMultiplayerSplitLayoutNudge && (
              <div className="mx-2 mb-1 rounded-md border border-cyan-300/20 bg-cyan-300/8 px-3 py-2">
                <p className="text-xs leading-4 text-slate-200">
                  {t("gameMenu.multiplayerSplitLayoutNudge.message")}
                </p>
                <div className="mt-2 flex justify-end gap-2">
                  <button
                    type="button"
                    onClick={() => {
                      onDismissMultiplayerSplitLayoutNudge();
                      setOpen(false);
                    }}
                    className="rounded px-2 py-1 text-xs font-semibold text-slate-300 transition-colors hover:bg-white/10 hover:text-white"
                  >
                    {t("gameMenu.multiplayerSplitLayoutNudge.dismiss")}
                  </button>
                  <button
                    type="button"
                    onClick={() => {
                      onTryMultiplayerSplitLayout();
                      setOpen(false);
                    }}
                    className="rounded bg-cyan-300 px-2 py-1 text-xs font-semibold text-slate-950 transition-colors hover:bg-cyan-200"
                  >
                    {t("gameMenu.multiplayerSplitLayoutNudge.trySplit")}
                  </button>
                </div>
              </div>
            )}
          <div className="my-1 border-t border-gray-700/70" />
          <MenuSectionLabel label={t("gameMenu.sections.tools")} />
          {showReportCard && onReportCardClick && (
            <MenuButton
              label={t("gameMenu.reportCard")}
              icon={<FlagIcon />}
              onClick={() => openSurfaceFromMenu(onReportCardClick)}
            />
          )}
          {showSandboxTools && onSandboxToolsClick && (
            <MenuButton
              label={t("gameMenu.openSandboxTools")}
              onClick={() => {
                onSandboxToolsClick();
                setOpen(false);
              }}
            />
          )}
          {onToggleDebugInteractionMode && (
            <MenuButton
              label={t("gameMenu.clickMode")}
              shortcut="K"
              active={debugInteractionMode}
              pressed={debugInteractionMode}
              onClick={() => {
                onToggleDebugInteractionMode();
                setOpen(false);
              }}
            />
          )}
          {onToggleDebugClickModeButtonVisible && (
            <MenuButton
              label={t("gameMenu.clickModeButton")}
              active={debugClickModeButtonVisible}
              pressed={debugClickModeButtonVisible}
              status={
                debugClickModeButtonVisible ? t("gameMenu.shown") : t("gameMenu.hidden")
              }
              onClick={() => {
                onToggleDebugClickModeButtonVisible();
                setOpen(false);
              }}
            />
          )}
          <div className="my-1 border-t border-gray-700/70" />
          <MenuSectionLabel label={t("gameMenu.sections.game")} />
          <MenuButton
            label={logPanelOpen ? t("gameMenu.closeGameLog") : t("gameMenu.openGameLog")}
            onClick={() => {
              onToggleGameLog();
              setOpen(false);
            }}
          />
          <MenuButton
            label={t("gameMenu.settings")}
            onClick={() => openSurfaceFromMenu(onSettingsClick)}
          />
          <MenuButton
            label={t("gameMenu.helpShortcuts")}
            shortcut="?"
            onClick={() => openSurfaceFromMenu(onHelpClick)}
          />
          {isAiMode && (
            <MenuButton
              label={showAiHand ? t("gameMenu.hideAiHand") : t("gameMenu.showAiHand")}
              onClick={() => {
                onToggleAiHand();
                setOpen(false);
              }}
            />
          )}
          {/* The prop's presence is the authority, matching `showSandboxTools`
              two blocks above. A menu should not re-derive when an action is
              legal — GamePage decides, from the transport that implements it. */}
          {onRequestTakeback && (
            <MenuButton
              label={t(
                takebackAudience === "solo"
                  ? "gameMenu.undoLastAction"
                  : "gameMenu.requestTakeback",
              )}
              onClick={() => {
                setOpen(false);
                onRequestTakeback();
              }}
            />
          )}
          <div className="my-1 border-t border-gray-700" />
          {!gameOver && (
            <MenuButton
              label={t("gameMenu.concede")}
              variant="danger"
              onClick={() => {
                // Online concedes route through the confirmation dialog
                // (`onConcede` opens it). All other modes go straight through
                // the unified concede hook, which dispatches `Concede` to the
                // engine before clearing local state — see useConcedeHandler.
                if (isOnlineMode && onConcede) {
                  openSurfaceFromMenu(onConcede);
                  return;
                }
                setOpen(false);
                handleConcede();
              }}
            />
          )}
          {/* A finished draft game leaves through the results screen, whose
              exit waits for the real result to be recorded. */}
          {!(gameOver && (isDraft || isDraftPodMatch)) && (
            <MenuButton
              label={isDraft || isDraftPodMatch ? t("gameMenu.backToDraft") : t("gameMenu.mainMenu")}
              onClick={() => {
                setOpen(false);
                if (isDraft) {
                  useDraftStore.getState().recordMatchResult(gameId, "loss").then(() => {
                    clearGame(gameId);
                    navigate("/draft/quick?resume=1");
                  });
                } else if (isDraftPodMatch) {
                  // One of THREE exits from a `draft-match` game — this menu
                  // entry, `GamePage`'s game-over button, and Concede — and all
                  // three ask the same question, so all three ask
                  // `endCommanderSession`. It owns the answer and the reasoning:
                  // a pairwise pod match is mid-tournament and must survive being
                  // left, a Commander launch is the pod's last act and must not.
                  // Do not re-inline the condition here; a second copy of that
                  // rationale is how the two drift apart.
                  //
                  // This entry is reachable for the whole live game, so it is the
                  // likeliest of the three routes. Once the game is over it is
                  // hidden, and the game-over button is the way out.
                  //
                  // `finally`, not `then` — a teardown that rejects must not
                  // strand the player in a game they have left.
                  void useMultiplayerDraftStore
                    .getState()
                    .endCommanderSession()
                    .finally(() => navigate("/draft-pod"));
                } else {
                  exitAfterConcede(() => navigate("/"));
                }
              }}
            />
          )}
          <div className="my-1 border-t border-gray-700" />
          <div className="flex flex-wrap items-center gap-x-1.5 gap-y-0.5 px-3 py-1.5 text-[10px] text-slate-500">
            <a
              href={buildHash ? `${__GIT_REPO_URL__}/commit/${buildHash}` : __GIT_REPO_URL__}
              target="_blank"
              rel="noopener noreferrer"
              className="transition-colors hover:text-white"
            >
              v{__APP_VERSION__}{buildHash && ` ${buildHash}`}
            </a>
            {cardDataMeta && (
              <>
                <span className="text-slate-700">·</span>
                <a
                  href={`${__GIT_REPO_URL__}/commit/${cardDataMeta.commit}`}
                  target="_blank"
                  rel="noopener noreferrer"
                  className="transition-colors hover:text-white"
                  title={t("gameMenu.cardDataTitle", { date: cardDataMeta.generated_at })}
                >
                  {t("gameMenu.cards", { commit: cardDataMeta.commit_short })}
                </a>
              </>
            )}
          </div>
        </div>
      )}
    </div>
  );
}

function MenuSectionLabel({ label }: { label: string }) {
  return (
    <div className="px-3 pb-1 pt-1.5 text-[10px] font-black uppercase tracking-[0.18em] text-slate-500">
      {label}
    </div>
  );
}

function MenuButton({
  label,
  onClick,
  variant,
  shortcut,
  active,
  pressed,
  status,
  icon,
}: {
  label: string;
  onClick: () => void;
  variant?: "danger";
  shortcut?: string;
  active?: boolean;
  pressed?: boolean;
  status?: string;
  icon?: ReactNode;
}) {
  return (
    <button
      aria-pressed={pressed}
      onClick={onClick}
      className={`flex w-full items-center justify-between gap-3 px-3 py-2 text-left text-sm leading-tight transition-colors ${
        variant === "danger"
          ? "text-red-400 hover:bg-red-900/30 hover:text-red-300"
          : "text-gray-300 hover:bg-gray-800 hover:text-white"
      }`}
    >
      <span className="flex min-w-0 items-center gap-2">
        {icon}
        {active != null && (
          <span
            aria-hidden
            className={`h-2 w-2 shrink-0 rounded-full ${active ? "bg-amber-300" : "bg-gray-700"}`}
          />
        )}
        <span className="min-w-0 whitespace-normal">{label}</span>
      </span>
      {(status || shortcut) && (
        <span className="shrink-0 font-mono text-xs text-gray-500">{status ?? shortcut}</span>
      )}
    </button>
  );
}

function FlagIcon() {
  return (
    <svg
      aria-hidden
      className="h-4 w-4 shrink-0 text-red-400"
      fill="none"
      stroke="currentColor"
      strokeLinecap="round"
      strokeLinejoin="round"
      strokeWidth={1.7}
      viewBox="0 0 20 20"
    >
      <path d="M5 3v14" />
      <path d="M5 4h9l-1.5 3L14 10H5" />
    </svg>
  );
}
