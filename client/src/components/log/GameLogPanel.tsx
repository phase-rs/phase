import type { ParseKeys } from "i18next";
import { useCallback, useEffect, useLayoutEffect, useMemo, useRef, useState } from "react";
import { useTranslation } from "react-i18next";

import { LOG_CATEGORIES, type GameLogEntry, type LogCategory, type ObjectId } from "../../adapter/types.ts";
import { GAME_Z } from "../../constants/ui.ts";
import { useIsMobile } from "../../hooks/useIsMobile.ts";
import { keepActivationKeysLocal } from "../../hooks/useKeyboardShortcuts.ts";
import { useGameStore } from "../../stores/gameStore.ts";
import { usePreferencesStore } from "../../stores/preferencesStore.ts";
import { useUiStore } from "../../stores/uiStore.ts";
import { isOpenlyNamed } from "../../viewmodel/cardProps.ts";
import {
  filterLogByView,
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
import { copyText } from "../../services/copyText";
import { PEEK_LOG_ROW_SLOT } from "../modal/peekTabGeometry.ts";

const EMPTY_LOG: GameLogEntry[] = [];
const VIEWS: LogView[] = ["timeline", "details", "diagnostics"];

const VIEW_LABEL_KEYS = {
  timeline: "log.viewTimeline",
  details: "log.viewDetails",
  diagnostics: "log.viewDiagnostics",
} as const satisfies Record<LogView, ParseKeys<"game">>;

const CATEGORY_LABEL_KEYS = {
  Game: "log.categoryGame",
  Turn: "log.categoryTurn",
  Stack: "log.categoryStack",
  Combat: "log.categoryCombat",
  Zone: "log.categoryZone",
  Life: "log.categoryLife",
  Mana: "log.categoryMana",
  State: "log.categoryState",
  Token: "log.categoryToken",
  Trigger: "log.categoryTrigger",
  Special: "log.categorySpecial",
  Destroy: "log.categoryDestroy",
  Debug: "log.categoryDebug",
} as const satisfies Record<LogCategory, ParseKeys<"game">>;

function isNearBottom(element: HTMLDivElement): boolean {
  return element.scrollHeight - element.scrollTop - element.clientHeight < 32;
}

// On short screens Filters can push even a bottom-scrolled list out of view.
// Keep the list's follow tolerance separate from the outer viewport's rounding.
function listEndVisible(body: HTMLDivElement | null): boolean {
  const panel = body?.parentElement;
  return !!body && !!panel && [body, panel].every(
    (port) => port.scrollHeight - port.scrollTop - port.clientHeight <= 1,
  );
}

export function GameLogPanel() {
  const { t } = useTranslation("game");
  const logHistory = useGameStore((s) => s.logHistory ?? EMPTY_LOG);
  const logPanelLastChoice = usePreferencesStore((s) => s.logPanelLastChoice);
  const isGameOver = useGameStore((s) => s.gameState?.waiting_for?.type === "GameOver");
  const isOpen = useUiStore((s) => s.logPanelOpen);
  const setLogPanelOpen = useUiStore((s) => s.setLogPanelOpen);
  const setLogPanelOpenByUser = useUiStore((s) => s.setLogPanelOpenByUser);
  const inspectObjectSticky = useUiStore((s) => s.inspectObjectSticky);
  const gameSessionGeneration = useGameStore((s) => s.gameSessionGeneration);
  const hasGame = useGameStore((s) => s.gameState !== null);
  const isMobile = useIsMobile();

  const [view, setView] = useState<LogView>("timeline");
  const [searchQuery, setSearchQuery] = useState("");
  const [turnFilter, setTurnFilter] = useState<number | null>(null);
  const [categoryFilter, setCategoryFilter] = useState<Set<LogCategory>>(new Set());
  const [showHiddenInformation, setShowHiddenInformation] = useState(false);
  const [filtersOpen, setFiltersOpen] = useState(false);
  const [unreadCount, setUnreadCount] = useState(0);
  const [copyStatus, setCopyStatus] = useState<"success" | "failure" | null>(null);
  const bodyRef = useRef<HTMLDivElement>(null);
  const scrollRef = useRef<HTMLDivElement>(null);
  const lastGameSessionRef = useRef(gameSessionGeneration);
  const copyResetRef = useRef<ReturnType<typeof setTimeout> | null>(null);
  const nearBottomRef = useRef(true);

  const presentationFiltered = useMemo(
    () => filterLogByView(logHistory, view, categoryFilter.size > 0 ? categoryFilter : null, showHiddenInformation),
    [logHistory, view, categoryFilter, showHiddenInformation],
  );
  const filteredEntries = useMemo(
    () =>
      filterLogEntries(presentationFiltered, {
        query: searchQuery,
        categories: null,
        turn: turnFilter,
      }),
    [presentationFiltered, searchQuery, turnFilter],
  );
  const rows = useMemo(
    () => timelineRows(filteredEntries, categoryFilter.has("Turn")),
    [categoryFilter, filteredEntries],
  );
  const availableTurns = useMemo(() => uniqueTurns(logHistory), [logHistory]);
  const filterSignature = useMemo(
    () => JSON.stringify({
      categories: Array.from(categoryFilter).sort(),
      searchQuery,
      showHiddenInformation,
      turnFilter,
      view,
    }),
    [categoryFilter, searchQuery, showHiddenInformation, turnFilter, view],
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

  useEffect(() => {
    const nextLogSeq = rows[rows.length - 1] && timelineRowSeq(rows[rows.length - 1]);
    const previousLogSeq = lastVisibleLogSeqRef.current;
    lastVisibleLogSeqRef.current = nextLogSeq;
    const filtersChanged = lastFilterSignatureRef.current !== filterSignature;
    lastFilterSignatureRef.current = filterSignature;
    const sessionChanged = lastGameSessionRef.current !== gameSessionGeneration;
    lastGameSessionRef.current = gameSessionGeneration;
    if (filtersChanged || sessionChanged) {
      setUnreadCount(0);
      return;
    }
    if (nextLogSeq == null || (previousLogSeq != null && nextLogSeq < previousLogSeq)) {
      setUnreadCount(0);
      return;
    }
    if (nextLogSeq === previousLogSeq) return;
    const newEntries = rows.filter(
      (row) => row.type === "entry" && (previousLogSeq == null || timelineRowSeq(row) > previousLogSeq),
    ).length;
    if (newEntries === 0) return;
    const element = scrollRef.current;
    if (element && nearBottomRef.current && listEndVisible(bodyRef.current)) {
      requestAnimationFrame(() => {
        element.scrollTop = element.scrollHeight;
      });
      return;
    }
    setUnreadCount((count) => count + newEntries);
  }, [filterSignature, gameSessionGeneration, rows]);

  useEffect(() => () => {
    if (copyResetRef.current) clearTimeout(copyResetRef.current);
  }, []);

  const jumpToLatest = useCallback(() => {
    const element = scrollRef.current;
    if (element) {
      element.scrollTop = element.scrollHeight;
      // Reveal the list as well as its last event on a short screen.
      const body = bodyRef.current;
      if (body) {
        body.scrollTop = body.scrollHeight;
        // When even the two pinned rows fill the panel, let its header
        // scroll away to leave a complete event above the safe edge.
        const panel = body.parentElement;
        if (panel) panel.scrollTop = panel.scrollHeight;
      }
    }
    nearBottomRef.current = true;
    setUnreadCount(0);
  }, []);

  const handleScroll = useCallback(() => {
    const element = scrollRef.current;
    if (!element) return;
    nearBottomRef.current = isNearBottom(element);
    if (nearBottomRef.current && listEndVisible(bodyRef.current)) setUnreadCount(0);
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

  const reportCopyStatus = useCallback((status: "success" | "failure") => {
    setCopyStatus(status);
    if (copyResetRef.current) clearTimeout(copyResetRef.current);
    copyResetRef.current = setTimeout(() => setCopyStatus(null), 3000);
  }, []);

  const inspectLogCardSticky = useCallback(
    (objectId: ObjectId, cardName: string, pointerType?: string) => {
      // The entry names a card at one moment. If its object is hidden or another card by now, the name opens the card it names.
      const object = useGameStore.getState().gameState?.objects[objectId];
      // An entry about a face-down card names nothing, so it opens the object itself.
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
        return `${context}: ${segmentsToPlainText(entry.segments)}`;
      })
      .join("\n");
    reportCopyStatus((await copyText(text)) ? "success" : "failure");
  };

  const filterSummary = t("log.filterSummary", { count: filteredEntries.length });

  if (!isOpen) return null;

  return (
        <aside
          data-game-log-panel=""
          onKeyDown={(event) => {
            // A held Enter presses a control once, also one that was clicked first.
            if (event.repeat && event.key === "Enter") event.preventDefault();
            keepActivationKeysLocal(event);
          }}
          onScroll={handleScroll}
          role="region"
          aria-label={t("log.panelLabel")}
          // Above the board at all times: a carried card passes behind the log, and nothing that
          // overhangs the board can take its pointer.
          style={{ zIndex: GAME_Z.gameLog }}
          // In the half-height log, keep the header and view targets at 44px
          // and the event text within its 20px line even at a large root font.
          // A banner plus the top safe inset can push the fallback into the
          // log. Reserve its lane through scrolling. Keep header padding
          // unchanged because it measures the space available without the tab. The
          // rows below take the lane themselves: a `:has()` rule on this panel for
          // its child divs makes the browser restyle every div on the page.
          className="[body:has([data-connection-banner]):has([data-restore-beside-menu])_&]:[--restore-end:calc(max(64px,3rem_+_2px)_+_48px_+_env(safe-area-inset-left,0px))] relative flex h-[min(50dvh,28rem)] min-[640px]:max-lg:portrait:h-[min(30dvh,28rem)] w-full shrink-0 flex-col border-t border-gray-700 bg-gray-900/95 pb-[env(safe-area-inset-bottom)] shadow-2xl max-lg:overflow-y-auto max-lg:[container:game-log/size] max-lg:[--spacing:4px] max-lg:[--text-sm:min(0.875rem,18px)] lg:h-full lg:w-80 lg:border-l lg:border-t-0"
        >
          <div data-log-header="" className="flex shrink-0 items-center justify-between border-b border-gray-700 px-3 py-2 max-lg:pr-[max(12px,env(safe-area-inset-right,0px))] max-lg:[body:has([data-un-launcher])_&]:pl-[calc(64px_+_env(safe-area-inset-left,0px))] [@container_game-log_(height<105px)]:[body:has([data-log-jump])_&]:pr-[calc(48px_+_env(safe-area-inset-right,0px))]">
            <h3 className="ml-[max(0px,var(--restore-end,0px)_-_12px)] max-lg:[body:has([data-un-launcher])_&]:ml-[max(0px,var(--restore-end,0px)_-_64px_-_env(safe-area-inset-left,0px))] shrink-[99] truncate text-xs font-semibold uppercase tracking-wider text-gray-300 max-lg:text-[min(0.75rem,18px)]">{t("log.title")}</h3>
            <div className="flex min-w-0 items-center gap-1 [@container_game-log_(height<105px)]:[&>button]:px-0.5">
              <button type="button" onClick={() => void handleCopy()} className="min-h-11 min-w-0 truncate rounded px-2 text-[10px] text-gray-400 transition-colors hover:bg-gray-800 focus-visible:outline focus-visible:outline-2 focus-visible:outline-cyan-400" aria-label={t("log.copyFiltered", { count: filteredEntries.length })}>{t("log.copy")}</button>
              <button type="button" onClick={handleExport} className="min-h-11 min-w-0 truncate rounded px-2 text-[10px] text-gray-400 transition-colors hover:bg-gray-800 focus-visible:outline focus-visible:outline-2 focus-visible:outline-cyan-400" aria-label={t("log.exportFiltered", { count: filteredEntries.length })}>{t("log.export")}</button>
              <button type="button" onClick={() => setLogPanelOpenByUser(false)} className="min-h-11 min-w-11 rounded leading-none text-gray-400 transition-colors hover:bg-gray-800 focus-visible:outline focus-visible:outline-2 focus-visible:outline-cyan-400" aria-label={t("log.closeLog")}>×</button>
            </div>
          </div>

          <div data-log-views="" role="group" className={`[body:has([data-connection-banner]):has([data-restore-beside-menu])_&]:pl-[var(--restore-end)]! [@container_game-log_(height<159px)]:[body:has([data-un-launcher])_&]:pl-[calc(64px_+_env(safe-area-inset-left,0px))] [@container_game-log_(height<159px)]:[&_button]:px-1 [@container_game-log_(height<105px)]:[body:has([data-log-jump])_&]:pr-[calc(48px_+_env(safe-area-inset-right,0px))] max-lg:[&>span]:shrink-[99] flex gap-1 border-b border-gray-800 px-3 py-1.5 max-lg:pl-[max(12px,env(safe-area-inset-left,0px))] max-lg:pr-[max(12px,env(safe-area-inset-right,0px))] max-lg:[@media(max-height:380px)]:py-0 ${PEEK_LOG_ROW_SLOT}`} aria-label={t("log.viewLabel")}>
            {/* Keep Jump outside the horizontal scrollport when safe insets,
                the launcher and Restore leave less than three touch targets. */}
            <div className="flex min-w-0 gap-1 overflow-x-auto [scrollbar-width:none] max-lg:[&>button]:min-w-11 max-lg:[&>button]:[overflow-wrap:anywhere]">
              {VIEWS.map((candidate) => (
                <button key={candidate} type="button" onClick={() => setView(candidate)} aria-pressed={view === candidate} className={`min-h-11 rounded px-2 text-[10px] font-medium focus-visible:outline focus-visible:outline-2 focus-visible:outline-cyan-400 ${view === candidate ? "bg-cyan-600 text-white" : "bg-gray-800 text-white hover:bg-gray-700"}`}>{t(VIEW_LABEL_KEYS[candidate])}</button>
              ))}
            </div>
            {unreadCount > 0 ? (
              // When the view row itself can scroll away, pin the shortcut to
              // the safe corner and reserve its width in the header.
              <button
                type="button"
                data-log-jump=""
                onClick={jumpToLatest}
                aria-label={t("log.jumpToLatest", { count: unreadCount })}
                title={t("log.jumpToLatest", { count: unreadCount })}
                className="[@container_game-log_(height<105px)]:fixed [@container_game-log_(height<105px)]:z-10 [@container_game-log_(height<105px)]:right-[env(safe-area-inset-right,0px)] [@container_game-log_(height<105px)]:bottom-[env(safe-area-inset-bottom,0px)] ml-auto min-h-11 min-w-11 shrink-0 rounded bg-cyan-700 px-1 text-[11px] font-medium tabular-nums text-white focus-visible:outline focus-visible:outline-2 focus-visible:outline-cyan-200"
              >
                ↓ {unreadCount > 99 ? "99+" : unreadCount}
              </button>
            ) : (
              <span className="ml-auto self-center text-[9px] tabular-nums text-gray-500">{filterSummary}</span>
            )}
          </div>
          {/* Position both scrollports so absolutely positioned screen-reader
              labels can't extend the panel past the list when jumping.
              Reserve one 37px event plus 8px on each side. If the header must
              scroll away, keep the board's fixed Restore slot clear of the list. */}
          <div ref={bodyRef} onScroll={handleScroll} className="[body:has([data-connection-banner]):has([data-restore-beside-menu])_&]:pl-[var(--restore-end)]! relative flex min-h-0 flex-1 flex-col overflow-y-auto [@container_game-log_(height<105px)]:[body:has([data-log-jump])_&]:pr-[calc(48px_+_env(safe-area-inset-right,0px))] max-lg:min-h-[min(100%,53px)] [@container_game-log_(height<105px)]:[body:has([data-un-launcher])_&]:pl-[calc(64px_+_env(safe-area-inset-left,0px))] max-lg:pr-[env(safe-area-inset-right,0px)] [@container_game-log_(height<159px)]:[body:has([data-peek-tab=square])_&]:pr-[calc(56px_+_env(safe-area-inset-right,0px))]">
            {view === "diagnostics" && <label className="flex min-h-11 items-center gap-2 border-b border-gray-800 px-3 text-[10px] text-gray-300"><input type="checkbox" checked={showHiddenInformation} onChange={(event) => setShowHiddenInformation(event.target.checked)} className="h-4 w-4 accent-cyan-500" />{t("log.showHiddenInformation")}</label>}

            <div className={`border-b border-gray-800 px-3 py-2 max-lg:[@media(max-height:380px)]:py-0 ${filtersOpen ? "shrink-0 overflow-y-auto max-h-[max(116px,60%)]" : "shrink-0"}`}>
              <button type="button" onClick={() => setFiltersOpen((open) => !open)} aria-expanded={filtersOpen} className="block min-h-11 w-full rounded px-1 text-left text-[10px] text-gray-300 focus-visible:outline focus-visible:outline-2 focus-visible:outline-cyan-400">{t("log.filters", { count: categoryFilter.size + (turnFilter == null ? 0 : 1) + (searchQuery ? 1 : 0) })}</button>
              {filtersOpen && (
                <div className="space-y-2 pt-2">
                  <label className="sr-only" htmlFor="game-log-search">{t("log.searchLabel")}</label>
                  <input id="game-log-search" type="search" value={searchQuery} onChange={(event) => setSearchQuery(event.target.value)} placeholder={t("log.searchPlaceholder")} className="block min-h-11 w-full rounded-md border border-gray-700 bg-gray-950 px-2 py-1 text-[11px] text-gray-200 placeholder:text-gray-600 focus:border-cyan-500 focus:outline-none" />
                  <label className="block text-[10px] text-gray-300">
                    {t("log.turnFilterLabel")}
                    <select
                      value={turnFilter ?? ""}
                      onChange={(event) => setTurnFilter(event.target.value ? Number(event.target.value) : null)}
                      className="mt-1 min-h-11 w-full rounded border border-gray-700 bg-gray-950 px-2 text-xs text-gray-200 focus:border-cyan-500 focus:outline-none"
                    >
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

            <div ref={scrollRef} role="region" tabIndex={0} aria-label={t("log.title")} onScroll={handleScroll} className="relative select-text [@container_game-log_(height<53px)]:py-0 flex-1 min-h-[min(100%,112px)] overflow-y-auto px-2 py-2 focus-visible:outline focus-visible:outline-2 focus-visible:outline-cyan-400">
              {rows.length === 0 ? (
                <div className="py-4 text-center text-xs text-gray-500">
                  <p>{t("log.noMatchingEvents")}</p>
                  <button type="button" onClick={clearFilters} className="mt-2 min-h-11 rounded px-2 text-cyan-300 focus-visible:outline focus-visible:outline-2 focus-visible:outline-cyan-400">
                    {t("log.clearFilters")}
                  </button>
                </div>
              ) : rows.map((row) => row.type === "entry" ? (
                <LogEntry
                  key={row.entry.seq}
                  entry={row.entry}
                  categoryLabel={t(CATEGORY_LABEL_KEYS[row.entry.category])}
                  showCategoryLabel={view !== "timeline"}
                  onInspectObjectSticky={inspectLogCardSticky}
                />
              ) : (
                <div
                  key={`divider-${row.divider.seq}`}
                  data-boundary={row.divider.turnSegments ? "Turn" : row.divider.boundary}
                  className={row.divider.turnSegments
                    ? "my-3 rounded-md border-y border-cyan-700/70 bg-cyan-950/35 px-2 py-2 text-center text-xs font-bold uppercase tracking-[0.14em] text-cyan-100 shadow-sm"
                    : "my-2 border-y border-gray-700/80 bg-gray-800/30 px-2 py-1.5 text-center text-[11px] font-semibold uppercase tracking-wider text-gray-300"}
                >
                  {row.divider.turnSegments
                    ? `${segmentsToPlainText(row.divider.turnSegments)} · `
                    : row.divider.turn > 0 && `${t("log.turnChip", { turn: row.divider.turn })} · `}
                  {t(`phaseName.${row.divider.phase}`)}
                </div>
              ))}
            </div>
          </div>
          <p className="sr-only top-0" aria-live="polite">{copyStatus === "success" ? t("log.copySuccess") : copyStatus === "failure" ? t("log.copyFailure") : filterSummary}</p>
        </aside>
  );
}
