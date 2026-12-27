import { useCallback, useEffect, useLayoutEffect, useMemo, useRef, useState } from "react";
import { useTranslation } from "react-i18next";

import { LOG_CATEGORIES, type GameLogEntry, type LogCategory, type ObjectId } from "../../adapter/types.ts";
import { GAME_Z, STACKED_GAME_LOG_QUERY } from "../../constants/ui.ts";
import { useIsMobile } from "../../hooks/useIsMobile.ts";
import { useMediaQuery } from "../../hooks/useMediaQuery.ts";
import { useMultiplayerStore } from "../../stores/multiplayerStore.ts";
import { useGameStore } from "../../stores/gameStore.ts";
import { usePreferencesStore } from "../../stores/preferencesStore.ts";
import { useUiStore } from "../../stores/uiStore.ts";
import { isOpenlyNamed } from "../../viewmodel/cardProps.ts";
import {
  filterLogByView,
  joinRows,
  logPresentation,
  logRuns,
  timelineRowSeq,
  timelineRows,
  type LogView,
} from "../../viewmodel/logFormatting.ts";
import {
  exportLogEntriesJson,
  filterLogEntries,
  segmentsToPlainText,
  uniqueTurns,
} from "../../viewmodel/logSearch.ts";
import { LogEntry } from "./LogEntry.tsx";
import { LogDividerRow } from "./LogDividerRow.tsx";
import { CATEGORY_LABEL_KEYS, LOG_HEADER_BUTTON, LogFilterDot, LogMenu, LogViewButtons } from "./LogMenu.tsx";
import { copyText } from "../../services/copyText";
import { PEEK_LOG_ROW_SLOT } from "../modal/peekTabGeometry.ts";

const EMPTY_LOG: GameLogEntry[] = [];
function distanceFromBottom(element: HTMLElement): number {
  return element.scrollHeight - element.scrollTop - element.clientHeight;
}

function isNearBottom(element: HTMLDivElement): boolean {
  return distanceFromBottom(element) < 32;
}

// On short screens the header rows can push even a bottom-scrolled list out of
// view. Keep the list's follow tolerance separate from the outer viewport's rounding.
function listEndVisible(body: HTMLDivElement | null, panel: HTMLElement | null): boolean {
  return !!body && !!panel && distanceFromBottom(body) <= 1 && distanceFromBottom(panel) <= 1;
}

export function GameLogPanel() {
  const { t, i18n } = useTranslation("game");
  const logHistory = useGameStore((s) => s.logHistory ?? EMPTY_LOG);
  const logPanelLastChoice = usePreferencesStore((s) => s.logPanelLastChoice);
  const isGameOver = useGameStore((s) => s.gameState?.waiting_for?.type === "GameOver");
  const showingResults = useGameStore((s) => s.waitingFor?.type === "GameOver");
  const isOpen = useUiStore((s) => s.logPanelOpen);
  const setLogPanelOpen = useUiStore((s) => s.setLogPanelOpen);
  const setLogPanelOpenByUser = useUiStore((s) => s.setLogPanelOpenByUser);
  const inspectObjectSticky = useUiStore((s) => s.inspectObjectSticky);
  const gameSessionGeneration = useGameStore((s) => s.gameSessionGeneration);
  const hasGame = useGameStore((s) => s.gameState !== null);
  const isMobile = useIsMobile();
  const stacked = useMediaQuery(STACKED_GAME_LOG_QUERY);

  const [view, setView] = useState<LogView>("timeline");
  const [searchQuery, setSearchQuery] = useState("");
  const [turnFilter, setTurnFilter] = useState<number | null>(null);
  const [categoryFilter, setCategoryFilter] = useState<Set<LogCategory>>(new Set());
  const [showHiddenInformation, setShowHiddenInformation] = useState(false);
  const [searchOpen, setSearchOpen] = useState(false);
  const [unreadCount, setUnreadCount] = useState(0);
  const [copyStatus, setCopyStatus] = useState<"success" | "failure" | null>(null);
  const panelRef = useRef<HTMLElement>(null);
  // Set by the search button, so only opening search takes focus: the field
  // also mounts when a log closed with search open is opened again.
  const focusSearchRef = useRef(false);
  const bodyRef = useRef<HTMLDivElement>(null);
  const scrollRef = useRef<HTMLDivElement>(null);
  const lastGameSessionRef = useRef(gameSessionGeneration);
  const copyResetRef = useRef<ReturnType<typeof setTimeout> | null>(null);
  const nearBottomRef = useRef(true);
  const scrollFrameRef = useRef<number | null>(null);
  // The cursor already advanced; keep these entries until the follow reveals them.
  const pendingFollowCount = useRef(0);
  const stopScrolling = useCallback(() => {
    if (scrollFrameRef.current !== null) cancelAnimationFrame(scrollFrameRef.current);
    scrollFrameRef.current = null;
    pendingFollowCount.current = 0;
  }, []);
  const interruptScroll = useCallback(() => {
    const pending = pendingFollowCount.current;
    stopScrolling();
    const element = scrollRef.current;
    if (pending > 0 && element) {
      nearBottomRef.current = isNearBottom(element);
      if (distanceFromBottom(element) > 1 || !listEndVisible(bodyRef.current, panelRef.current)) {
        setUnreadCount((count) => count + pending);
      }
    }
  }, [stopScrolling]);
  const moveScroll = useCallback((element: HTMLDivElement, frames: number) => {
    const move = () => {
      element.scrollTop = element.scrollHeight;
      if (distanceFromBottom(element) <= 1 && listEndVisible(bodyRef.current, panelRef.current)) {
        pendingFollowCount.current = 0;
        setUnreadCount(0);
      }
      scrollFrameRef.current = --frames > 0 ? requestAnimationFrame(move) : null;
      if (scrollFrameRef.current === null && pendingFollowCount.current > 0) interruptScroll();
    };
    move();
  }, [interruptScroll]);

  const presentationFiltered = useMemo(
    () => filterLogByView(logHistory, view, categoryFilter.size > 0 ? categoryFilter : null, showHiddenInformation),
    [logHistory, view, categoryFilter, showHiddenInformation],
  );
  const boardNames = useMultiplayerStore((s) => s.playerNames);
  const trimmedQuery = searchQuery.trim();
  const filteredEntries = useMemo(
    () =>
      filterLogEntries(presentationFiltered, {
        query: trimmedQuery,
        categories: null,
        turn: turnFilter,
        boardNames,
      }),
    // A language change can rename a seat that uses the translated fallback.
    [presentationFiltered, trimmedQuery, turnFilter, boardNames, i18n.language],
  );
  // The last thing that happened in this view, whatever a search leaves showing.
  const newestSeq = useMemo(
    () => {
      for (let index = presentationFiltered.length - 1; index >= 0; index--) {
        const entry = presentationFiltered[index];
        if (logPresentation(entry).boundary === "None") return entry.seq;
      }
      return undefined;
    },
    [presentationFiltered],
  );
  const rows = useMemo(
    () => timelineRows(filteredEntries, categoryFilter.has("Turn")),
    [categoryFilter, filteredEntries],
  );
  const phasesWithHeading = useMemo(() => {
    const headings = new Set<string>();
    const phases = new Set<number>();
    for (const row of rows) {
      if (row.type !== "divider") continue;
      const { gameNumber, turn, seq, turnSegments } = row.divider;
      const key = JSON.stringify([gameNumber, turn]);
      if (turnSegments) headings.add(key);
      else if (headings.has(key)) phases.add(seq);
    }
    return phases;
  }, [rows]);
  // Only the Timeline joins: Details and Diagnostics keep every row, as do Copy and Export.
  const runs = useMemo(
    () => (view === "timeline" ? logRuns(filterLogByView(logHistory, "timeline")) : null),
    [logHistory, view],
  );
  const shownRows = useMemo(() => joinRows(rows, runs), [rows, runs]);
  const availableTurns = useMemo(() => uniqueTurns(logHistory), [logHistory]);
  const filterSignature = useMemo(
    () => JSON.stringify({
      categories: Array.from(categoryFilter).sort(),
      query: trimmedQuery,
      showHiddenInformation,
      turnFilter,
      view,
    }),
    [categoryFilter, trimmedQuery, showHiddenInformation, turnFilter, view],
  );
  const lastVisibleLogSeqRef = useRef(rows[rows.length - 1] && timelineRowSeq(rows[rows.length - 1]));
  const lastFilterSignatureRef = useRef(filterSignature);

  // Restore the user's remembered choice at the start of EVERY game session,
  // not merely on mount. Rematch navigates /game/:id -> /game/:newId and the
  // route carries no `key` (App.tsx:136), so this component RE-RENDERS in
  // place rather than remounting — a mount-scoped ref would leave a game-over
  // reveal's open panel standing through every subsequent rematch.
  // Authoritative (it can close, not only open) because `logPanelOpen` lives
  // in the non-persisted uiStore, which is a module singleton that outlives
  // the game and is not reset by sessionCleanup.
  // The mobile gate stays HERE rather than moving into the store's default
  // because `logPanelLastChoice` is persisted and travels between a user's
  // devices: services/backup.ts snapshots the raw blob and restore rehydrates
  // it, so a platform-derived persisted default would let a desktop's "open"
  // ride a backup onto a phone. Only a check at the point of consumption is
  // device-correct — and that matters MORE now the value is written
  // automatically on every user toggle.
  // The page takes clicks while a game is still loading, and the arriving game
  // installs under a new generation. The panel was already seeded for that load
  // (`null`), so the arrival must not overwrite a log the user opened meanwhile.
  const seededSessionRef = useRef<number | null | undefined>(undefined);
  // Seed before the first paint. A passive effect let a menu click briefly open
  // the panel and then overwrite that user action with the prior session's
  // remembered choice.
  useLayoutEffect(() => {
    const session = hasGame ? gameSessionGeneration : null;
    const seededSession = seededSessionRef.current;
    seededSessionRef.current = session;
    if (seededSession === session || seededSession === null) return;
    setLogPanelOpen(!isMobile && logPanelLastChoice === "open");
  }, [gameSessionGeneration, hasGame, isMobile, logPanelLastChoice, setLogPanelOpen]);

  useEffect(() => {
    if (isGameOver) setLogPanelOpen(true);
  }, [isGameOver, setLogPanelOpen]);

  useLayoutEffect(() => isOpen ? stopScrolling : undefined, [isOpen, stopScrolling]);

  useEffect(() => {
    const nextLogSeq = rows[rows.length - 1] && timelineRowSeq(rows[rows.length - 1]);
    const previousLogSeq = lastVisibleLogSeqRef.current;
    lastVisibleLogSeqRef.current = nextLogSeq;
    const filtersChanged = lastFilterSignatureRef.current !== filterSignature;
    lastFilterSignatureRef.current = filterSignature;
    const sessionChanged = lastGameSessionRef.current !== gameSessionGeneration;
    lastGameSessionRef.current = gameSessionGeneration;
    if (filtersChanged || sessionChanged) {
      stopScrolling();
      setUnreadCount(0);
      return;
    }
    if (nextLogSeq == null || (previousLogSeq != null && nextLogSeq < previousLogSeq)) {
      stopScrolling();
      setUnreadCount(0);
      return;
    }
    if (nextLogSeq === previousLogSeq) return;
    const newEntries = rows.filter(
      (row) => row.type === "entry" && (previousLogSeq == null || timelineRowSeq(row) > previousLogSeq),
    ).length;
    if (newEntries === 0) return;
    const pending = pendingFollowCount.current + newEntries;
    stopScrolling();
    const element = scrollRef.current;
    if (element && nearBottomRef.current && listEndVisible(bodyRef.current, panelRef.current)) {
      pendingFollowCount.current = pending;
      scrollFrameRef.current = requestAnimationFrame(() => moveScroll(element, 2));
      return;
    }
    setUnreadCount((count) => count + pending);
  }, [filterSignature, gameSessionGeneration, moveScroll, rows, stopScrolling]);

  useEffect(() => () => {
    if (copyResetRef.current) clearTimeout(copyResetRef.current);
  }, []);

  const jumpToLatest = useCallback(() => {
    stopScrolling();
    const element = scrollRef.current;
    if (element) {
      moveScroll(element, 2);
      // Reveal the list as well as its last event on a short screen.
      const body = bodyRef.current;
      if (body) {
        body.scrollTop = body.scrollHeight;
        // When even the header fills the panel, let it scroll away to leave a
        // complete event above the safe edge.
        const panel = panelRef.current;
        if (panel) panel.scrollTop = panel.scrollHeight;
      }
      // The pill leaves with the click; the keyboard stays in the log.
      element.focus({ preventScroll: true });
    }
    nearBottomRef.current = true;
    setUnreadCount(0);
  }, [moveScroll, stopScrolling]);

  const handleScroll = useCallback(() => {
    const element = scrollRef.current;
    if (!element || scrollFrameRef.current !== null) return;
    nearBottomRef.current = isNearBottom(element);
    if (distanceFromBottom(element) <= 1 && listEndVisible(bodyRef.current, panelRef.current)) setUnreadCount(0);
  }, []);

  const toggleCategory = (category: LogCategory) => {
    setCategoryFilter((previous) => {
      const next = new Set(previous);
      if (next.has(category)) next.delete(category);
      else next.add(category);
      return next;
    });
  };

  const clearFilters = () => {
    setSearchQuery("");
    setTurnFilter(null);
    setCategoryFilter(new Set());
    setShowHiddenInformation(false);
  };

  // The line and the empty list's button leave with the filters they clear,
  // so focus moves to the list instead of dropping to the page.
  const clearAndStay = () => {
    clearFilters();
    scrollRef.current?.focus({ preventScroll: true });
  };

  const closeSearch = () => {
    setSearchOpen(false);
    setSearchQuery("");
  };

  const focusSearchField = useCallback((input: HTMLInputElement | null) => {
    if (!input || !focusSearchRef.current) return;
    focusSearchRef.current = false;
    input.focus();
  }, []);

  // A new game, a rematch or the next game of a match starts unfiltered. An
  // engine recovery reinstalls the same game and keeps the reader's choices.
  // Between games the engine already counts the next one while the board and log
  // still hold the last, so the key waits until that game is under way.
  const gameKey = useGameStore((s) => (s.gameState && s.gameState.match_phase !== "BetweenGames"
    ? `${s.gameId}:${s.gameState.game_number ?? 1}`
    : null));
  const lastGameKeyRef = useRef(gameKey);
  useEffect(() => {
    if (gameKey === null) return;
    const previous = lastGameKeyRef.current;
    lastGameKeyRef.current = gameKey;
    if (previous === null || previous === gameKey) return;
    setSearchOpen(false);
    setSearchQuery("");
    setTurnFilter(null);
    setCategoryFilter(new Set());
    setShowHiddenInformation(false);
    stopScrolling();
    nearBottomRef.current = true;
  }, [gameKey, stopScrolling]);

  const reportCopyStatus = useCallback((status: "success" | "failure") => {
    setCopyStatus(status);
    if (copyResetRef.current) clearTimeout(copyResetRef.current);
    copyResetRef.current = setTimeout(() => setCopyStatus(null), 3000);
  }, []);

  const inspectLogCardSticky = useCallback(
    (objectId: ObjectId, cardName: string, pointerType?: string) => {
      // The entry names a card at one moment. If its object is hidden or another card by now, the name opens the card it names.
      const object = useGameStore.getState().gameState?.objects[objectId];
      // An unnamed reference can only open the object itself.
      const target = !object || !cardName || isOpenlyNamed(object, cardName) ? objectId : cardName;
      inspectObjectSticky(target, cardName || undefined, "cursor", cardName || undefined, undefined, undefined, pointerType);
    },
    [inspectObjectSticky],
  );

  const handleExport = () => {
    const blob = new Blob([exportLogEntriesJson(filteredEntries)], { type: "application/json" });
    const url = URL.createObjectURL(blob);
    const anchor = document.createElement("a");
    anchor.href = url;
    anchor.download = `phase-log-${Date.now()}.json`;
    anchor.click();
    URL.revokeObjectURL(url);
  };

  const handleCopy = async () => {
    const text = filteredEntries
      .map((entry) => {
        const category = t(CATEGORY_LABEL_KEYS[entry.category]);
        const phase = t(`phaseName.${entry.phase}`);
        const context = entry.turn > 0 ? t("log.copyContext", { turn: entry.turn, phase, category }) : category;
        return `${context}: ${segmentsToPlainText(entry.segments, boardNames)}`;
      })
      .join("\n");
    reportCopyStatus((await copyText(text)) ? "success" : "failure");
  };

  const hasSearch = trimmedQuery !== "";
  const narrowed = hasSearch || turnFilter != null || categoryFilter.size > 0;
  const filterSummary = t("log.filterSummary", { count: filteredEntries.length });

  if (!isOpen) return null;

  const searchField = (
    <>
      <label className="sr-only" htmlFor="game-log-search">{t("log.searchLabel")}</label>
      <input ref={focusSearchField} id="game-log-search" type="search" value={searchQuery} onChange={(event) => setSearchQuery(event.target.value)} placeholder={t("log.searchPlaceholder")} className={`block w-full min-w-0 rounded-md border border-gray-700 bg-gray-950 px-2 text-gray-200 placeholder:text-gray-600 focus:border-cyan-500 focus:outline-none ${stacked ? "min-h-11 py-2 text-[11px]" : "min-h-[44px] py-1 text-xs"}`} />
    </>
  );

  const jump = unreadCount > 0 && (
    <button
      type="button"
      data-log-jump=""
      onClick={jumpToLatest}
      aria-label={t("log.jumpToLatest", { count: unreadCount })}
      title={t("log.jumpToLatest", { count: unreadCount })}
      className={`min-h-[44px] min-w-[44px] bg-cyan-700 text-[11px] font-medium tabular-nums text-white focus-visible:outline focus-visible:outline-2 focus-visible:outline-cyan-200 ${stacked
        ? "ml-auto shrink-0 rounded px-1 [@container_game-log_(height<105px)]:fixed [@container_game-log_(height<105px)]:z-10 [@container_game-log_(height<105px)]:right-[env(safe-area-inset-right,0px)] [@container_game-log_(height<105px)]:bottom-[env(safe-area-inset-bottom,0px)]"
        : "shrink-0 self-center rounded-full px-3 shadow-lg"}`}
    >
      ↓ {unreadCount > 99 ? "99+" : unreadCount}
    </button>
  );

  return (
        <aside
          ref={panelRef}
          data-game-log-panel=""
          onScroll={handleScroll}
          role="region"
          aria-label={t("log.panelLabel")}
          onPointerDown={interruptScroll}
          onWheel={interruptScroll}
          // Above the board at all times: a carried card passes behind the log, and nothing that
          // overhangs the board can take its pointer.
          style={{ zIndex: GAME_Z.gameLog }}
          // In the half-height log, keep the header targets at 44px and the
          // event text within its 20px line even at a large root font. A banner
          // plus the top safe inset can push the fallback into the log. Reserve
          // its lane through scrolling. Keep header padding unchanged because it
          // measures the space available without the tab.
          className="[body:has([data-connection-banner]):has([data-restore-beside-menu])_&]:[--restore-end:calc(max(64px,3rem_+_2px)_+_48px_+_env(safe-area-inset-left,0px))] relative flex h-[min(50dvh,28rem)] min-[640px]:max-lg:portrait:h-[min(30dvh,28rem)] w-full shrink-0 flex-col border-t border-gray-700 bg-gray-900/95 pb-[env(safe-area-inset-bottom)] shadow-2xl max-lg:overflow-y-auto max-lg:[container:game-log/size] max-lg:[--spacing:4px] max-lg:[--text-sm:min(0.875rem,18px)] lg:h-full lg:w-80 lg:border-l lg:border-t-0"
        >
          <div data-log-header="" className="flex shrink-0 items-center justify-between border-b border-gray-700 px-3 py-2 max-lg:pr-[max(12px,env(safe-area-inset-right,0px))] max-lg:[body:has([data-un-launcher])_&]:pl-[calc(64px_+_env(safe-area-inset-left,0px))] [@container_game-log_(height<105px)]:[body:has([data-log-jump])_&]:pr-[calc(48px_+_env(safe-area-inset-right,0px))]">
            <h3 className="ml-[max(0px,var(--restore-end,0px)_-_12px)] max-lg:[body:has([data-un-launcher])_&]:ml-[max(0px,var(--restore-end,0px)_-_64px_-_env(safe-area-inset-left,0px))] min-w-0 truncate text-sm font-semibold text-gray-100 max-lg:shrink-[99] max-lg:text-[min(0.75rem,18px)] max-lg:uppercase max-lg:tracking-wider max-lg:text-gray-300">{t("log.title")}</h3>
            {stacked ? (
              <div className="flex min-w-0 items-center gap-1 [@container_game-log_(height<105px)]:[&>button]:px-0.5">
                <button type="button" onClick={() => void handleCopy()} className="min-h-11 min-w-0 truncate rounded px-2 text-[10px] text-gray-400 hover:bg-gray-800 focus-visible:outline focus-visible:outline-2 focus-visible:outline-cyan-400" aria-label={t("log.copyFiltered", { count: filteredEntries.length })}>{t("log.copy")}</button>
                <button type="button" onClick={handleExport} className="min-h-11 min-w-0 truncate rounded px-2 text-[10px] text-gray-400 hover:bg-gray-800 focus-visible:outline focus-visible:outline-2 focus-visible:outline-cyan-400" aria-label={t("log.exportFiltered", { count: filteredEntries.length })}>{t("log.export")}</button>
                <button type="button" onClick={() => setLogPanelOpenByUser(false)} className="min-h-11 min-w-11 rounded leading-none text-gray-400 hover:bg-gray-800 focus-visible:outline focus-visible:outline-2 focus-visible:outline-cyan-400" aria-label={t("log.closeLog")}>×</button>
              </div>
            ) : (
              <div className="flex shrink-0 items-center gap-1">
                <button
                  type="button"
                  onClick={() => {
                    if (searchOpen) {
                      closeSearch();
                      return;
                    }
                    focusSearchRef.current = true;
                    setSearchOpen(true);
                  }}
                  aria-expanded={searchOpen}
                  aria-label={t("log.searchLabel")}
                  className={LOG_HEADER_BUTTON}
                >
                  <svg viewBox="0 0 20 20" fill="none" stroke="currentColor" strokeWidth="1.6" strokeLinecap="round" aria-hidden="true" className="h-5 w-5">
                    <circle cx="9" cy="9" r="5.5" />
                    <path d="m13.2 13.2 3.3 3.3" />
                  </svg>
                  {hasSearch && <LogFilterDot />}
                </button>
                <LogMenu
                  key={showingResults ? "finished" : "playing"}
                  panelRef={panelRef}
                  view={view}
                  onView={setView}
                  showHiddenInformation={showHiddenInformation}
                  onShowHiddenInformation={setShowHiddenInformation}
                  turnFilter={turnFilter}
                  onTurnFilter={setTurnFilter}
                  availableTurns={availableTurns}
                  categoryFilter={categoryFilter}
                  onToggleCategory={toggleCategory}
                  onClear={clearFilters}
                  onCopy={() => void handleCopy()}
                  onExport={handleExport}
                  entryCount={filteredEntries.length}
                />
                <button type="button" onClick={() => setLogPanelOpenByUser(false)} className={LOG_HEADER_BUTTON} aria-label={t("log.closeLog")}>
                  <svg viewBox="0 0 20 20" fill="none" stroke="currentColor" strokeWidth="1.6" strokeLinecap="round" aria-hidden="true" className="h-5 w-5">
                    <path d="m5 5 10 10M15 5 5 15" />
                  </svg>
                </button>
              </div>
            )}
          </div>

          {/* Keep Restore's ResizeObserver attached across the dock/stack boundary. */}
          <div data-log-views="" hidden={!stacked} role="group" aria-label={t("log.viewLabel")} className={`[body:has([data-connection-banner]):has([data-restore-beside-menu])_&]:pl-[var(--restore-end)]! [@container_game-log_(height<159px)]:[body:has([data-un-launcher])_&]:pl-[calc(64px_+_env(safe-area-inset-left,0px))] [@container_game-log_(height<159px)]:[&_button]:px-1 [@container_game-log_(height<105px)]:[body:has([data-log-jump])_&]:pr-[calc(48px_+_env(safe-area-inset-right,0px))] shrink-0 gap-1 border-b border-gray-800 px-3 py-1.5 pl-[max(12px,env(safe-area-inset-left,0px))] pr-[max(12px,env(safe-area-inset-right,0px))] [@media(max-height:380px)]:py-0 ${stacked ? "flex" : "hidden"} ${PEEK_LOG_ROW_SLOT}`}>
            <div className="flex min-w-0 gap-1 overflow-x-auto [scrollbar-width:none]">
              <LogViewButtons view={view} onView={setView} className="min-h-11 min-w-11 rounded px-2 text-[10px] font-medium [overflow-wrap:anywhere] focus-visible:outline focus-visible:outline-2 focus-visible:outline-cyan-400" />
            </div>
            {stacked && (jump || <span className="ml-auto self-center text-[9px] tabular-nums text-gray-500">{filterSummary}</span>)}
          </div>

          {/* Keeps the jump pill at the foot of the panel while the body scrolls. */}
          <div className="relative flex min-h-0 flex-1 flex-col max-lg:min-h-[min(100%,53px)]">
            {/* Position both scrollports so absolutely positioned screen-reader
                labels can't extend the panel past the list when jumping.
                Reserve one 37px event plus 8px on each side. */}
            <div ref={bodyRef} onScroll={handleScroll} className="[body:has([data-connection-banner]):has([data-restore-beside-menu])_&]:pl-[var(--restore-end)]! relative flex min-h-0 flex-1 flex-col overflow-y-auto [@container_game-log_(height<105px)]:[body:has([data-un-launcher])_&]:pl-[calc(64px_+_env(safe-area-inset-left,0px))] [@container_game-log_(height<105px)]:[body:has([data-log-jump])_&]:pr-[calc(48px_+_env(safe-area-inset-right,0px))] max-lg:pr-[env(safe-area-inset-right,0px)] [@container_game-log_(height<159px)]:[body:has([data-peek-tab=square])_&]:pr-[calc(56px_+_env(safe-area-inset-right,0px))]">
              {stacked ? (
                <>
                  {view === "diagnostics" && (
                    <label className="flex min-h-11 items-center gap-2 border-b border-gray-800 px-3 text-[10px] text-gray-300">
                      <input type="checkbox" checked={showHiddenInformation} onChange={(event) => setShowHiddenInformation(event.target.checked)} className="h-4 w-4 accent-cyan-500" />
                      {t("log.showHiddenInformation")}
                    </label>
                  )}
                  <div className={`shrink-0 border-b border-gray-800 px-3 py-2 [@media(max-height:380px)]:py-0 ${searchOpen ? "max-h-[max(116px,60%)] overflow-y-auto" : ""}`}>
                    <button type="button" onClick={() => setSearchOpen((open) => !open)} aria-expanded={searchOpen} className="block min-h-11 w-full rounded px-1 text-left text-[10px] text-gray-300 focus-visible:outline focus-visible:outline-2 focus-visible:outline-cyan-400">
                      {t("log.filters", { count: categoryFilter.size + Number(turnFilter != null) + Number(hasSearch) })}
                    </button>
                    {searchOpen && (
                      <div className="space-y-2 pt-2">
                        {searchField}
                        <label className="block text-[10px] text-gray-300">
                          {t("log.turnFilterLabel")}
                          <select value={turnFilter ?? ""} onChange={(event) => setTurnFilter(event.target.value ? Number(event.target.value) : null)} className="mt-1 min-h-11 w-full rounded border border-gray-700 bg-gray-950 px-2 text-xs text-gray-200">
                            <option value="">{t("log.allTurns")}</option>
                            {availableTurns.map((turn) => <option key={turn} value={turn}>{t("log.turnChip", { turn })}</option>)}
                          </select>
                        </label>
                        <div className="flex max-h-20 flex-wrap gap-1 overflow-y-auto">
                          {LOG_CATEGORIES.map((category) => <button key={category} type="button" onClick={() => toggleCategory(category)} aria-pressed={categoryFilter.has(category)} className={`min-h-11 rounded px-2 text-[9px] focus-visible:outline focus-visible:outline-2 focus-visible:outline-cyan-400 ${categoryFilter.has(category) ? "bg-indigo-600 text-white" : "bg-gray-800 text-white"}`}>{t(CATEGORY_LABEL_KEYS[category])}</button>)}
                        </div>
                        <button type="button" onClick={clearFilters} className="min-h-11 rounded px-2 text-[10px] text-cyan-300 hover:bg-gray-800 focus-visible:outline focus-visible:outline-2 focus-visible:outline-cyan-400">{t("log.clearFilters")}</button>
                      </div>
                    )}
                  </div>
                </>
              ) : searchOpen && (
                <div className="flex shrink-0 items-center gap-2 border-b border-gray-800 px-3 py-1.5">
                  {searchField}
                  <span className="shrink-0 text-[10px] tabular-nums text-gray-500">{filterSummary}</span>
                </div>
              )}
              {!stacked && narrowed && (
                <div className="flex shrink-0 items-center justify-between gap-2 border-b border-gray-800 px-3 text-[11px] text-gray-300">
                  <span className="min-w-0 truncate">{t("log.filtered")}</span>
                  <button type="button" onClick={clearAndStay} className="min-h-[44px] shrink-0 rounded px-2 text-cyan-300 hover:bg-gray-800 focus-visible:outline focus-visible:outline-2 focus-visible:outline-cyan-400">{t("log.clearFilters")}</button>
                </div>
              )}

              <div ref={scrollRef} role="region" tabIndex={0} aria-label={t("log.title")} onScroll={handleScroll} className="relative select-text [@container_game-log_(height<53px)]:py-0 flex-1 min-h-[min(100%,112px)] overflow-y-auto px-2 py-2 focus-visible:outline focus-visible:outline-2 focus-visible:outline-cyan-400">
                {rows.length === 0 ? (
                  <div className="py-4 text-center text-xs text-gray-500">
                    <p>{t("log.noMatchingEvents")}</p>
                    <button type="button" onClick={clearAndStay} className="mt-2 min-h-11 rounded px-2 text-cyan-300 focus-visible:outline focus-visible:outline-2 focus-visible:outline-cyan-400">
                      {t("log.clearFilters")}
                    </button>
                  </div>
                ) : (
                  <div role="list">
                    {shownRows.map((row) => row.type === "entry" ? (
                      <LogEntry
                        key={row.key}
                        count={row.count}
                        entry={row.entry}
                        newest={row.entry.seq === newestSeq}
                        categoryLabel={t(CATEGORY_LABEL_KEYS[row.entry.category])}
                        showCategoryLabel={view !== "timeline"}
                        onInspectObjectSticky={inspectLogCardSticky}
                      />
                    ) : (
                      <LogDividerRow key={`divider-${row.divider.seq}`} divider={row.divider} headed={phasesWithHeading.has(row.divider.seq)} />
                    ))}
                  </div>
                )}
              </div>
            </div>
            {!stacked && jump}
          </div>
          <p className="sr-only top-0" aria-live="polite">{copyStatus === "success" ? t("log.copySuccess") : copyStatus === "failure" ? t("log.copyFailure") : filterSummary}</p>
        </aside>
  );
}
