import { useCallback, useEffect, useRef, useState } from "react";
import { createPortal } from "react-dom";
import { useTranslation } from "react-i18next";
import { useNavigate } from "react-router";
import { useIsMobile } from "../../hooks/useIsMobile";
import { DeckCardContextMenu } from "./DeckCardContextMenu";
import { PrintingPickerModal } from "./PrintingPickerModal";
import { CardSearch } from "./CardSearch";
import type { CardSearchFilters } from "./CardSearch";
import { hasSearchCriteria } from "./searchFilters";
import { CardGrid } from "./CardGrid";
import { isStaleResultScope, normalizeSearchScope } from "./searchFilters";
import { DeckStack } from "./DeckStack";
import type { DeckEntry } from "../../services/deckParser";
import { useCardOracleId, useDeckEntryPrinting, useHasAlternatePrintings, type DeckCardTarget } from "./deckGrouping";
import type { ScryfallCard } from "../../services/scryfall";
import { DeckList } from "./DeckList";
import { ExportDeckControl } from "./ExportDeckControl";
import { SupplementaryDeckEditor } from "./SupplementaryDeckEditor";
import { StatsPanel } from "./StatsPanel";
import { formatFiltersSearchByCommanderIdentity } from "../../data/formatRegistry";
import type { GameFormat } from "../../adapter/types";
import { CommanderPanel } from "./CommanderPanel";
import { DeckBuilderToolbar } from "./DeckBuilderToolbar";
import { DeckSleeveControl } from "./DeckSleeveControl";
import { DeckBuilderTabBar } from "./DeckBuilderTabBar";
import { panelId, tabId } from "./deckBuilderTabs";
import { useDeckBuilder } from "./useDeckBuilder";
import type { SaveConflictResolution } from "./useDeckBuilder";
import type { CardHoverInfo } from "../card/CardPreview";

interface DeckBuilderProps {
  onCardHover?: (card: CardHoverInfo | null) => void;
  format: GameFormat;
  onFormatChange: (format: GameFormat) => void;
  initialDeckName?: string | null;
  backPath?: string;
  searchFilters: CardSearchFilters;
  onSearchFiltersChange: (filters: CardSearchFilters) => void;
  /**
   * F4: explicit browse-format menu selections pin; every other filter edit
   * follows. Forwarded to both CardSearch mounts as `onBrowseFormatChange`.
   * Optional for test harnesses that render DeckBuilder directly — they fall
   * back to `onSearchFiltersChange`; production (DeckBuilderPage) always
   * splits the two paths.
   */
  onBrowseFormatChange?: (filters: CardSearchFilters) => void;
  onResetSearch: () => void;
  onLegalize?: () => void;
}

export function DeckBuilder({
  onCardHover,
  format,
  onFormatChange,
  initialDeckName = null,
  backPath = "/",
  searchFilters,
  onSearchFiltersChange,
  onBrowseFormatChange,
  onResetSearch,
  onLegalize,
}: DeckBuilderProps) {
  const {
    sleeve,
    sleeveEditorIdentity,
    handleSleeveChange,
    deck,
    searchResults,
    searchResultsScope,
    deckName,
    bracket,
    comboDeclaration,
    handleComboDeclarationChange,
    savedDecks,
    justSaved,
    setJustSaved,
    commanders,
    commanderTargets,
    activeSurface,
    setActiveSurface,
    deckView,
    setDeckView,
    groupMode,
    setGroupMode,
    dirty,
    cardDataCache,
    compatibility,
    artOverrides,
    listContextMenu,
    setListContextMenu,
    listPickerCard,
    setListPickerCard,
    currentDeck,
    isCommander,
    deckSizeRule,
    estimate,
    auditEmptyReason,
    signals,
    signalsEmptyReason,
    cmcValues,
    colorDistribution,
    commanderColorIdentity,
    searchCommanderColorIdentity,
    searchWildcards,
    searchColorIdentityPending,
    searchColorIdentityFailed,
    cardCounts,
    warnings,
    searchRequestPending,
    handleListContextMenu,
    handleListChooseArt,
    handleListClearOverride,
    handleOpenArtPicker,
    handleScrollToCard,
    handleSearchResults,
    handleSearchTrigger,
    handleAddCard,
    handleRemoveCard,
    handleAddSupplementary,
    handleRemoveSupplementary,
    handleIncrementCard,
    canIncrement,
    handleMoveCard,
    handleChangePrinting,
    handleResetPrinting,
    handleImport,
    handleDeckNameChange,
    handleFormatChange,
    handleBracketChange,
    handleSave,
    handleClone,
    handleLoad,
    saveConflict,
    resolveSaveConflict,
    handleSetCommander,
    isCommanderEligible,
    commanderCandidateNames,
    handleRemoveCommander,
    signatureSpellCandidates,
    companionCandidateNames,
    handleSetSignatureSpell,
    handleRemoveSignatureSpell,
    handleSetCompanion,
    handleRemoveCompanion,
  } = useDeckBuilder({ format, onFormatChange, initialDeckName, searchFilters });
  const { t } = useTranslation(["deck-builder", "common"]);

  // Deck-first: the main canvas shows the deck unless a search is active, in
  // which case it shows the results grid (cleared via "Back to deck").
  const searchActive = hasSearchCriteria(searchFilters);
  const deckCount = deck.main.reduce((sum, e) => sum + e.count, 0)
    + commanders.length
    + (deck.signature_spell?.length ?? 0);

  // Filters are an inline sidebar (≥820px) / overlay sheet (below 820px), shown on
  // demand so the deck canvas owns the space by default. The 820px breakpoint
  // matches the shell rail's appearance and the sheet's `min-[820px]:static`, so it
  // cleanly distinguishes "modal sheet" (narrow, rail hidden) from "inline sidebar"
  // (rail visible) — only the former gets dialog semantics + a focus trap.
  const isNarrow = useIsMobile(820);
  const filterPanelRef = useRef<HTMLDivElement>(null);
  const deckPanelRef = useRef<HTMLElement>(null);
  const listPickerReturnFocusRef = useRef<HTMLElement | SVGElement | null>(null);

  // List commander rows supply their source printing. Resolve an explicit
  // source to an image ID so a card-wide pin cannot override the preview.
  const [listHover, setListHover] = useState<CardHoverInfo | null>(null);
  const { scryfallId: listHoverPrintingId } = useDeckEntryPrinting({
    name: listHover?.name ?? "",
    count: 1,
    sourcePrinting: listHover?.sourcePrinting,
  });
  // Refreshes the open menu when the card-data request it joined succeeds.
  const listContextOracleId = useCardOracleId(listContextMenu?.cardName ?? null);
  const listContextHasAlternates = useHasAlternatePrintings(listContextOracleId);
  useEffect(() => {
    if (listHover) onCardHover?.({ ...listHover, scryfallId: listHoverPrintingId });
  }, [listHover, listHoverPrintingId, onCardHover]);

  function handleListHover(card: CardHoverInfo | null) {
    const source = card?.sourcePrinting;
    if (card && source && "selection" in source && source.selection === "explicit" && !card.scryfallId) {
      setListHover(card);
    } else {
      setListHover(null);
      onCardHover?.(card);
    }
  }

  const openListArtPicker = useCallback(
    (entry: DeckEntry, section: Exclude<DeckCardTarget["section"], "commander">, launcher: HTMLButtonElement) => {
      listPickerReturnFocusRef.current = launcher;
      launcher.focus();
      handleOpenArtPicker(entry.name, { entry, section });
    },
    [handleOpenArtPicker],
  );
  const openCommanderPicker = useCallback(
    (target: Extract<DeckCardTarget, { section: "commander" }>, launcher: HTMLButtonElement) => {
      listPickerReturnFocusRef.current = launcher;
      launcher.focus();
      handleOpenArtPicker(target.entry.name, target);
    },
    [handleOpenArtPicker],
  );
  const chooseListArtFromContextMenu = useCallback(() => {
    // The context-menu item unmounts as the picker opens, so its labelled deck
    // panel is the nearest durable return destination.
    listPickerReturnFocusRef.current = deckPanelRef.current;
    handleListChooseArt();
  }, [handleListChooseArt]);
  const [filtersOpen, setFiltersOpen] = useState(false);
  const filtersAsDialog = filtersOpen && isNarrow;
  useEffect(() => {
    if (!filtersOpen) return;
    const onKey = (e: KeyboardEvent) => {
      if (e.key === "Escape") setFiltersOpen(false);
    };
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  }, [filtersOpen]);

  // Focus management for the filter sheet (mobile/tablet overlay only — the lg+
  // inline rail is part of the page flow and needs no trap). On open: move focus
  // into the sheet and trap Tab within it; on close: restore focus to whatever
  // opened it (the Search trigger).
  useEffect(() => {
    if (!filtersAsDialog) return;
    const panel = filterPanelRef.current;
    if (!panel) return;
    const previouslyFocused = document.activeElement as HTMLElement | null;
    const focusables = () =>
      panel.querySelectorAll<HTMLElement>(
        'a[href], button:not([disabled]), input:not([disabled]), select:not([disabled]), textarea:not([disabled]), [tabindex]:not([tabindex="-1"])',
      );
    focusables()[0]?.focus();

    const onKeyDown = (e: KeyboardEvent) => {
      if (e.key !== "Tab") return;
      const items = focusables();
      if (items.length === 0) return;
      const first = items[0];
      const last = items[items.length - 1];
      if (e.shiftKey && document.activeElement === first) {
        e.preventDefault();
        last.focus();
      } else if (!e.shiftKey && document.activeElement === last) {
        e.preventDefault();
        first.focus();
      }
    };
    panel.addEventListener("keydown", onKeyDown);
    return () => {
      panel.removeEventListener("keydown", onKeyDown);
      // Restore focus to the opener — but only if it's still visible. If the
      // sheet was closed programmatically (e.g. a surface switch that hid the
      // opener's section), focusing a display:none node silently drops focus to
      // <body>; getClientRects() is empty for hidden/disconnected nodes.
      if (previouslyFocused && previouslyFocused.getClientRects().length > 0) {
        previouslyFocused.focus();
      }
    };
  }, [filtersAsDialog]);
  // Dismiss the filter rail/sheet when switching surfaces (good UX: changing
  // tabs closes the overlay). The rail is a sibling of the main section — not a
  // descendant — so this is purely UX, not a visibility correctness guard.
  useEffect(() => {
    setFiltersOpen(false);
  }, [activeSurface]);

  // Unsaved-changes guard. beforeunload covers tab close / refresh / browser
  // back; an in-app confirm covers the back button and loading another deck.
  const navigate = useNavigate();
  type PendingAction = { type: "back" } | { type: "load"; name: string };
  const [pendingAction, setPendingAction] = useState<PendingAction | null>(null);

  useEffect(() => {
    if (!dirty) return;
    const handler = (e: BeforeUnloadEvent) => {
      e.preventDefault();
      e.returnValue = "";
    };
    window.addEventListener("beforeunload", handler);
    return () => window.removeEventListener("beforeunload", handler);
  }, [dirty]);

  const performAction = useCallback(
    (action: PendingAction) => {
      if (action.type === "back") navigate(backPath);
      else handleLoad(action.name);
    },
    [navigate, backPath, handleLoad],
  );

  const requestBack = useCallback(() => {
    if (dirty) setPendingAction({ type: "back" });
    else navigate(backPath);
  }, [dirty, navigate, backPath]);

  const requestLoad = useCallback(
    (name: string) => {
      if (dirty) setPendingAction({ type: "load", name });
      else handleLoad(name);
    },
    [dirty, handleLoad],
  );

  const pendingActionRef = useRef(pendingAction);
  pendingActionRef.current = pendingAction;
  // Invalidated on unmount so a save that finishes after the builder is gone
  // (e.g. browser back navigating away while it waits) cannot still act.
  useEffect(() => {
    return () => {
      pendingActionRef.current = null;
    };
  }, []);

  // Shared by Save & continue's own button, by a same-name conflict's "Save my version", and by
  // "Load saved version": only a positive outcome ("saved", or "loaded" once the conflict's load
  // actually replaced the editor) for the SAME pending request may still perform it — either can
  // change while the async work awaited.
  const continuePendingAfterSave = useCallback(
    (outcome: SaveConflictResolution | undefined, action: PendingAction) => {
      if ((outcome !== "saved" && outcome !== "loaded") || pendingActionRef.current !== action) return;
      setPendingAction(null);
      performAction(action);
    },
    [performAction],
  );

  const confirmSaveThen = useCallback(async () => {
    const action = pendingAction;
    if (!action) return;
    const outcome = await handleSave();
    continuePendingAfterSave(outcome, action);
  }, [pendingAction, handleSave, continuePendingAfterSave]);

  const confirmDiscardThen = useCallback(() => {
    const action = pendingAction;
    setPendingAction(null);
    if (action) performAction(action);
  }, [pendingAction, performAction]);

  // "Save my version" resolving a conflict raised mid-Save-&-continue must still perform the
  // pending request on success — otherwise the save lands but the unsaved-changes dialog comes
  // back over it, asking to save changes that are already saved.
  const confirmSaveConflictKeepMine = useCallback(() => {
    const action = pendingAction;
    void resolveSaveConflict("keepMine").then((outcome) => {
      if (action) continuePendingAfterSave(outcome, action);
    });
  }, [pendingAction, resolveSaveConflict, continuePendingAfterSave]);

  // "Load saved version" resolving a conflict raised mid-Save-&-continue is the user explicitly
  // discarding their edits (the unsaved dialog's own Discard choice), so it must still perform
  // the pending request once the load actually replaces the editor. Gated on resolveSaveConflict
  // returning "loaded" rather than firing unconditionally: a newer Load/edit racing the load
  // makes it bail.
  const confirmSaveConflictLoad = useCallback(() => {
    const action = pendingAction;
    void resolveSaveConflict("load").then((outcome) => {
      if (action) continuePendingAfterSave(outcome, action);
    });
  }, [pendingAction, resolveSaveConflict, continuePendingAfterSave]);

  // Phone: tab bar picks one surface. md+: both columns show.
  const mainVisible = activeSurface === "deck" ? "flex" : "hidden md:flex";
  const infoVisible = activeSurface === "info" ? "flex" : "hidden md:flex";

  // Commander-family formats filter Legal search by the commanders' color
  // identity (engine-computed). Brawl/Historic Brawl, Oathbreaker, and Tiny
  // Leaders hold a command-zone card too, but stay unfiltered by identity
  // (see `formatFiltersSearchByCommanderIdentity`).
  const usesCommanderIdentity =
    formatFiltersSearchByCommanderIdentity(format) && commanders.length > 0;
  const legalColorIdentity = usesCommanderIdentity
    ? searchCommanderColorIdentity
    : undefined;
  const legalWildcards = usesCommanderIdentity
    ? searchWildcards
    : undefined;
  // F2: the add action is scoped — a tile rendered under a previous scope must
  // not add once the scope changes, including while its exit animation still
  // shows it after the result array cleared. Tiles report the scope their
  // batch was fetched under (the stored stamp, not the live key: the live
  // scope may already have moved on while the tile is still visible, e.g.
  // the one committed render between a filter change and the clear effect,
  // or the debounce window before the replacement search lands). Anything
  // that does not match the current scope is stale.
  // The live scope key, via the same normalization CardSearch uses for the
  // engine query inputs, the batch stamp, and the invalidation key — one
  // call supplies all four, so the sites cannot diverge on the Legal-mode
  // gate, the readiness mapping, or the identity/wildcard gating. The
  // identity filter and readiness only apply in the deck's own Legal mode,
  // so other modes stamp empty — but the deck format still differs, so a
  // pinned format-only batch (e.g. Commander results browsed under an active
  // Modern deck) never matches a later Legal-mode key for the same browse
  // format.
  // Readiness drives both the live key (an exiting tile cannot add while
  // Legal is pending or failed) and the visible results header below, so the
  // two cannot disagree about whether the scope is usable.
  const searchScope = normalizeSearchScope({
    browseFormat: searchFilters.browseFormat,
    deckFormat: format,
    colorIdentity: legalColorIdentity,
    wildcards: legalWildcards,
    pending: searchColorIdentityPending,
    failed: searchColorIdentityFailed,
  });
  const searchScopeKey = searchScope.scopeKey;
  const searchScopeReadiness = searchScope.readiness;
  const searchScopeRef = useRef(searchScopeKey);
  searchScopeRef.current = searchScopeKey;
  const handleGridAddCard = useCallback((card: ScryfallCard, scope?: string) => {
    if (isStaleResultScope(scope, searchScopeRef.current)) return;
    handleAddCard(card);
  }, [handleAddCard]);
  const filterPanel = filtersOpen ? (
    <div
      ref={filterPanelRef}
      role={filtersAsDialog ? "dialog" : undefined}
      aria-modal={filtersAsDialog ? true : undefined}
      aria-label={filtersAsDialog ? t("filters.title") : undefined}
      className={
        filtersAsDialog
          ? "fixed inset-y-0 left-0 z-[56] flex w-[min(20rem,85vw)] flex-col border-r border-white/10 bg-[#0b1020]/96 pt-[env(safe-area-inset-top)] backdrop-blur-md"
          : "flex w-64 flex-col border-r border-white/10 bg-black/12"
      }
    >
      <div className="flex shrink-0 items-center justify-between border-b border-white/8 px-4 py-3">
        <span className="text-sm font-semibold text-white">{t("filters.title")}</span>
        <button
          type="button"
          onClick={() => setFiltersOpen(false)}
          className="rounded-lg px-2 py-1 text-xs text-slate-300 hover:bg-white/10"
        >
          {t("filters.done")}
        </button>
      </div>
      <div className="thin-scrollbar min-h-0 flex-1 overflow-y-auto pb-16">
        <CardSearch
          onResults={handleSearchResults}
          onSearchTrigger={handleSearchTrigger}
          filters={searchFilters}
          onFiltersChange={onSearchFiltersChange}
          onBrowseFormatChange={onBrowseFormatChange ?? onSearchFiltersChange}
          onReset={onResetSearch}
          onLegalize={onLegalize}
          deckFormat={format}
          legalColorIdentity={legalColorIdentity}
          legalColorIdentityWildcards={legalWildcards}
          legalColorIdentityPending={searchColorIdentityPending}
          legalColorIdentityFailed={searchColorIdentityFailed}
        />
      </div>
    </div>
  ) : null;

  // Keep search ownership mounted while the filter panel is closed so active
  // results stay aligned with the current legal scope (commander identity +
  // browse format). Only one CardSearch is mounted at a time: the visible
  // panel when open, this hidden owner when closed. With no active search the
  // grid shows the deck, so mount nothing (this also avoids firing searches
  // — and result callbacks — for an empty filter set).
  const hiddenSearchOwner = !filtersOpen && searchActive ? (
    <div className="hidden" aria-hidden="true">
      <CardSearch
        onResults={handleSearchResults}
        onSearchTrigger={handleSearchTrigger}
        filters={searchFilters}
        onFiltersChange={onSearchFiltersChange}
        onBrowseFormatChange={onBrowseFormatChange ?? onSearchFiltersChange}
        onReset={onResetSearch}
        onLegalize={onLegalize}
        deckFormat={format}
        legalColorIdentity={legalColorIdentity}
        legalColorIdentityWildcards={legalWildcards}
        legalColorIdentityPending={searchColorIdentityPending}
        legalColorIdentityFailed={searchColorIdentityFailed}
      />
    </div>
  ) : null;

  return (
    <div className="flex h-full min-h-0 flex-col bg-transparent">
      <DeckBuilderToolbar
        onBack={requestBack}
        deckName={deckName}
        onDeckNameChange={handleDeckNameChange}
        justSaved={justSaved && !dirty}
        onClearJustSaved={() => setJustSaved(false)}
        onSave={handleSave}
        onClone={handleClone}
        canClone={deckCount > 0}
        savedDecks={savedDecks}
        onLoad={requestLoad}
        format={format}
        onFormatChange={handleFormatChange}
      />

      <DeckBuilderTabBar
        activeSurface={activeSurface}
        onSurfaceChange={setActiveSurface}
        deckCount={deckCount}
      />

      <div className="flex min-h-0 flex-1">
        {/* Mobile filter sheet: portaled to `document.body` so it paints above
            AppShell ChromeControls (z-40) and TabBar (z-50), which live outside
            the shell content column's `relative z-10` stacking context. */}
        {filtersAsDialog &&
          createPortal(
            <>
              <button
                type="button"
                aria-label={t("filters.close")}
                onClick={() => setFiltersOpen(false)}
                className="fixed inset-0 z-[55] bg-black/60"
              />
              {filterPanel}
            </>,
            document.body,
          )}
        {/* Desktop inline filter rail (≥820px). */}
        {filtersOpen && !isNarrow && filterPanel}
        {hiddenSearchOwner}

        {/* Main canvas: the deck (idle) or search results (searching). Tab panel
            for the phone tab bar; on md+ it's simply a visible column (the
            controlling tab is display:none, but aria-labelledby still resolves
            its name from the hidden node, so the region stays labelled). */}
        <section
          ref={deckPanelRef}
          id={panelId("deck")}
          role="tabpanel"
          aria-labelledby={tabId("deck")}
          tabIndex={-1}
          className={`${mainVisible} min-h-0 min-w-0 flex-1 flex-col`}
        >
          <div className="flex shrink-0 flex-wrap items-center justify-between gap-2 border-b border-white/8 px-3 py-2">
            <div className="flex items-center gap-2">
              <button
                type="button"
                onClick={() => setFiltersOpen((v) => !v)}
                aria-pressed={filtersOpen}
                className={`flex items-center gap-1.5 rounded-xl border px-3 py-1.5 text-sm transition-colors ${
                  filtersOpen || searchActive
                    ? "border-white/18 bg-white/10 text-white"
                    : "border-white/10 bg-black/18 text-slate-200 hover:bg-white/6"
                }`}
              >
                <FunnelIcon />
                {t("filters.search")}
              </button>
              <DeckSleeveControl
                key={sleeveEditorIdentity}
                value={sleeve?.choice === "profileDefault" ? null : sleeve?.choice ?? null}
                onChange={handleSleeveChange}
              />
            </div>

            {searchActive ? (
              <div className="flex items-center gap-2">
                {searchScopeReadiness === "failed" ? (
                  <span className="text-xs text-red-400">{t("search.searchFailed")}</span>
                ) : searchScopeReadiness === "pending" || searchResultsScope !== searchScopeKey || searchRequestPending ? (
                  // No batch for the live scope has landed yet: either the
                  // scope change cleared the old results and the fresh query
                  // is still debounced or in flight, or a same-scope follow-up
                  // query (e.g. a text edit under a settled scope) has been
                  // scheduled but not answered. Report search progress, not
                  // the settled array's zero count.
                  <span className="text-xs text-slate-400">{t("search.searching")}</span>
                ) : (
                  <span className="text-xs text-slate-400">{t("search.results", { count: searchResults.length })}</span>
                )}
                <button
                  type="button"
                  onClick={onResetSearch}
                  className="rounded-xl border border-white/10 bg-black/18 px-3 py-1.5 text-xs text-slate-200 hover:bg-white/6"
                >
                  &larr; {t("deck.backToDeck")}
                </button>
              </div>
            ) : (
              <div className="flex items-center gap-2">
                <div className="flex gap-1 rounded-lg border border-white/8 bg-black/18 p-0.5">
                  {(["type", "color"] as const).map((mode) => (
                    <button
                      key={mode}
                      type="button"
                      onClick={() => setGroupMode(mode)}
                      aria-label={mode === "type" ? t("deck.groupByType") : t("deck.groupByColor")}
                      aria-pressed={groupMode === mode}
                      title={mode === "type" ? t("deck.groupByType") : t("deck.groupByColor")}
                      className={`rounded-md px-2 py-1 text-xs transition-colors ${
                        groupMode === mode
                          ? "bg-white/14 text-white"
                          : "text-slate-400 hover:text-slate-200"
                      }`}
                    >
                      {mode === "type" ? t("deck.groupType") : t("deck.groupColor")}
                    </button>
                  ))}
                </div>
                <div className="flex gap-1 rounded-lg border border-white/8 bg-black/18 p-0.5">
                  {(["list", "stack"] as const).map((view) => (
                    <button
                      key={view}
                      type="button"
                      onClick={() => setDeckView(view)}
                      aria-label={view === "list" ? t("deck.listView") : t("deck.stackView")}
                      aria-pressed={deckView === view}
                      title={view === "list" ? t("deck.listView") : t("deck.stackView")}
                      className={`flex h-7 w-7 items-center justify-center rounded-md transition-colors ${
                        deckView === view
                          ? "bg-white/14 text-white"
                          : "text-slate-400 hover:text-slate-200"
                      }`}
                    >
                      {view === "list" ? <ListViewIcon /> : <StackViewIcon />}
                    </button>
                  ))}
                </div>
                <ExportDeckControl
                  deck={currentDeck}
                  triggerClassName={() => "rounded-xl border border-white/8 bg-black/18 px-2 py-1 text-xs text-gray-300 hover:bg-white/6 disabled:opacity-40"}
                />
              </div>
            )}
          </div>

          <div className="min-h-0 flex-1 overflow-hidden">
            {searchActive ? (
              <div className="thin-scrollbar h-full overflow-y-auto pb-16">
                <CardGrid
                  cards={searchResults}
                  onAddCard={handleGridAddCard}
                  onCardHover={onCardHover}
                  cardCounts={cardCounts}
                  legalityFormat={searchFilters.browseFormat}
                  scopeKey={searchResultsScope ?? searchScopeKey}
                />
              </div>
            ) : (
              // Deck view: validation warnings pin as a banner above the deck so
              // they stay visible in both list and stack views (and while
              // scrolling a long list), rather than being buried in the list-only
              // DeckList. Capped height so a deck with many violations can't
              // swallow the canvas.
              <div className="flex h-full flex-col">
                {warnings.length > 0 && (
                  <div className="thin-scrollbar max-h-32 shrink-0 space-y-0.5 overflow-y-auto border-b border-white/8 px-3 py-2">
                    {warnings.map((w) => (
                      <div
                        key={w}
                        className="rounded-xl border border-amber-300/18 bg-amber-400/8 px-2 py-1 text-xs text-amber-200"
                      >
                        {w}
                      </div>
                    ))}
                  </div>
                )}
                <SupplementaryDeckEditor
                  deck={deck}
                  onAdd={handleAddSupplementary}
                  onRemove={handleRemoveSupplementary}
                />
                <div className="min-h-0 flex-1 overflow-hidden">
                  {deckView === "list" ? (
                    <div className="thin-scrollbar h-full overflow-y-auto px-3 pt-3 pb-16">
                      <DeckList
                        deck={currentDeck}
                        onRemoveCard={handleRemoveCard}
                        onIncrementCard={handleIncrementCard}
                        canIncrementCard={canIncrement}
                        onMoveCard={handleMoveCard}
                        onImport={handleImport}
                        onCardHover={onCardHover && handleListHover}
                        format={format}
                        commanderInferenceFormat={isCommander ? format : undefined}
                        compatibility={compatibility}
                        cardDataCache={cardDataCache}
                        groupMode={groupMode}
                        onChooseArt={(entry, section, x, y) => handleListContextMenu(entry.name, x, y, { entry, section })}
                        onSetAsCommander={isCommander ? handleSetCommander : undefined}
                        isCommanderEligible={isCommander ? isCommanderEligible : undefined}
                        onOpenArtPicker={openListArtPicker}
                        commanders={commanders}
                        commanderTargets={commanderTargets}
                        onCommanderMenu={(target, x, y) => handleListContextMenu(target.entry.name, x, y, target)}
                        onOpenCommanderPicker={openCommanderPicker}
                        onRemoveCommander={handleRemoveCommander}
                      />
                    </div>
                  ) : (
                    <DeckStack
                      deck={deck}
                      commanders={commanders}
                      commanderTargets={commanderTargets}
                      onOpenCommanderPicker={openCommanderPicker}
                      cardDataCache={cardDataCache}
                      groupMode={groupMode}
                      onAddCard={(entry) => handleIncrementCard(entry, "main")}
                      canAddCard={canIncrement}
                      onRemoveCard={handleRemoveCard}
                      onMoveCard={handleMoveCard}
                      onRemoveCommander={handleRemoveCommander}
                      onCardHover={onCardHover}
                      format={format}
                      onChangePrinting={handleChangePrinting}
                      onResetPrinting={handleResetPrinting}
                      onSetAsCommander={isCommander ? handleSetCommander : undefined}
                      isCommanderEligible={isCommander ? isCommanderEligible : undefined}
                      pickerReturnFocusRef={deckPanelRef}
                    />
                  )}
                </div>
              </div>
            )}
          </div>
        </section>

        {/* Info rail: commander + stats (curve, colors, legality, coverage, bracket). */}
        <section
          id={panelId("info")}
          role="tabpanel"
          aria-labelledby={tabId("info")}
          className={`${infoVisible} min-h-0 w-full flex-col overflow-hidden border-white/8 bg-black/12 backdrop-blur-sm md:w-80 md:shrink-0 md:border-l lg:w-96`}
        >
          <div className="thin-scrollbar flex min-h-0 flex-1 flex-col gap-3 overflow-y-auto px-3 pt-3 pb-16">
            {isCommander && (
              <CommanderPanel
                commanders={commanders}
                deck={deck.main}
                deckComposition="commanders-outside"
                cardDataCache={cardDataCache}
                deckSizeRule={deckSizeRule}
                commanderCandidates={commanderCandidateNames}
                onSetCommander={handleSetCommander}
                onRemoveCommander={handleRemoveCommander}
                signatureSpell={deck.signature_spell?.[0]}
                signatureSpellCandidates={signatureSpellCandidates}
                onSetSignatureSpell={handleSetSignatureSpell}
                onRemoveSignatureSpell={handleRemoveSignatureSpell}
                companion={deck.companion}
                companionCandidates={companionCandidateNames}
                onSetCompanion={handleSetCompanion}
                onRemoveCompanion={handleRemoveCompanion}
                onCardHover={onCardHover}
                formatValidationReasons={compatibility?.selected_format_reasons}
                commanderColorIdentity={commanderColorIdentity}
              />
            )}
            <StatsPanel
              compatibility={compatibility}
              cmcValues={cmcValues}
              colorDistribution={colorDistribution}
              isCommander={isCommander}
              estimate={estimate}
              manualBracket={bracket}
              onBracketChange={handleBracketChange}
              comboDeclaration={comboDeclaration}
              onComboDeclarationChange={handleComboDeclarationChange}
              auditEmptyReason={auditEmptyReason}
              signals={signals}
              signalsEmptyReason={signalsEmptyReason}
              onCardClick={handleScrollToCard}
            />
          </div>
        </section>
      </div>

      {listContextMenu && (
        <DeckCardContextMenu
          x={listContextMenu.x}
          y={listContextMenu.y}
          cardName={listContextMenu.cardName}
          hasOverride={!!artOverrides[listContextOracleId ?? ""]}
          hasAlternates={listContextHasAlternates}
          entry={listContextMenu.target?.entry}
          oracleId={listContextOracleId}
          onFinish={listContextMenu.target && ((finish) => {
            if (listContextMenu.target) handleChangePrinting(listContextMenu.target, finish);
          })}
          onChooseArt={chooseListArtFromContextMenu}
          onClearOverride={handleListClearOverride}
          onClose={() => setListContextMenu(null)}
        />
      )}

      {listPickerCard && (
        <PrintingPickerModal
          cardName={listPickerCard.cardName}
          oracleId={listPickerCard.oracleId}
          entry={listPickerCard.target?.entry}
          onApplyPrinting={listPickerCard.target && ((finish, source) => {
            if (listPickerCard.target) handleChangePrinting(listPickerCard.target, finish, source);
          })}
          onResetPrinting={listPickerCard.target && (() => {
            if (listPickerCard.target) handleResetPrinting(listPickerCard.target);
          })}
          onCardHover={onCardHover}
          onClose={() => setListPickerCard(null)}
          returnFocusRef={listPickerReturnFocusRef}
        />
      )}

      {saveConflict ? (
        <div
          className="fixed inset-0 z-[120] flex items-center justify-center p-4"
          role="dialog"
          aria-modal="true"
          aria-label={t("saveConflict.title")}
        >
          <button
            type="button"
            aria-label={t("unsaved.dismiss")}
            className="absolute inset-0 bg-black/60 backdrop-blur-[2px]"
            onClick={() => void resolveSaveConflict("dismiss")}
          />
          <div className="relative z-10 w-full max-w-sm rounded-[22px] border border-white/10 bg-[#0b1020]/96 p-5 shadow-[0_28px_80px_rgba(0,0,0,0.42)] backdrop-blur-md">
            <h2 className="text-base font-semibold text-white">{t("saveConflict.title")}</h2>
            <p className="mt-1.5 text-sm text-slate-400">
              {saveConflict.snapshot.raw === null
                ? t("saveConflict.bodyDeleted", { name: saveConflict.snapshot.name })
                : t("saveConflict.bodyChanged", { name: saveConflict.snapshot.name })}
            </p>
            <div className="mt-4 flex flex-wrap justify-end gap-2">
              <button
                type="button"
                onClick={() => void resolveSaveConflict("dismiss")}
                className="rounded-xl border border-white/10 bg-black/18 px-3 py-1.5 text-sm text-slate-200 hover:bg-white/6"
              >
                {t("common:actions.cancel")}
              </button>
              {saveConflict.snapshot.raw !== null && (
                <button
                  type="button"
                  onClick={confirmSaveConflictLoad}
                  className="rounded-xl border border-white/10 bg-black/18 px-3 py-1.5 text-sm text-slate-200 hover:bg-white/6"
                >
                  {t("saveConflict.loadSaved")}
                </button>
              )}
              <button
                type="button"
                onClick={confirmSaveConflictKeepMine}
                className="rounded-xl border border-red-400/30 bg-red-500/10 px-3 py-1.5 text-sm text-red-200 hover:bg-red-500/20"
              >
                {t("saveConflict.saveMine")}
              </button>
            </div>
          </div>
        </div>
      ) : (
        pendingAction && (
          <div
            className="fixed inset-0 z-[120] flex items-center justify-center p-4"
            role="dialog"
            aria-modal="true"
            aria-label={t("unsaved.title")}
          >
            <button
              type="button"
              aria-label={t("unsaved.dismiss")}
              className="absolute inset-0 bg-black/60 backdrop-blur-[2px]"
              onClick={() => setPendingAction(null)}
            />
            <div className="relative z-10 w-full max-w-sm rounded-[22px] border border-white/10 bg-[#0b1020]/96 p-5 shadow-[0_28px_80px_rgba(0,0,0,0.42)] backdrop-blur-md">
              <h2 className="text-base font-semibold text-white">{t("unsaved.title")}</h2>
              <p className="mt-1.5 text-sm text-slate-400">
                {pendingAction.type === "back"
                  ? t("unsaved.bodyLeaving")
                  : t("unsaved.bodyLoading")}
              </p>
              <div className="mt-4 flex flex-wrap justify-end gap-2">
                <button
                  type="button"
                  onClick={() => setPendingAction(null)}
                  className="rounded-xl border border-white/10 bg-black/18 px-3 py-1.5 text-sm text-slate-200 hover:bg-white/6"
                >
                  {t("common:actions.cancel")}
                </button>
                <button
                  type="button"
                  onClick={confirmDiscardThen}
                  className="rounded-xl border border-red-400/30 bg-red-500/10 px-3 py-1.5 text-sm text-red-200 hover:bg-red-500/20"
                >
                  {t("unsaved.discard")}
                </button>
                <button
                  type="button"
                  onClick={confirmSaveThen}
                  disabled={!deckName.trim()}
                  title={deckName.trim() ? undefined : t("toolbar.nameToSave")}
                  className="rounded-xl border border-emerald-400/40 bg-emerald-500/20 px-3 py-1.5 text-sm text-emerald-100 hover:bg-emerald-500/30 disabled:opacity-40"
                >
                  {t("unsaved.saveAndContinue")}
                </button>
              </div>
            </div>
          </div>
        )
      )}
    </div>
  );
}

function FunnelIcon() {
  return (
    <svg viewBox="0 0 16 16" fill="currentColor" className="h-3.5 w-3.5" aria-hidden="true">
      <path d="M2 3.5A.5.5 0 0 1 2.5 3h11a.5.5 0 0 1 .39.812L9.5 9.3v3.2a.5.5 0 0 1-.276.447l-2 1A.5.5 0 0 1 6.5 13.5V9.3L2.11 3.812A.5.5 0 0 1 2 3.5Z" />
    </svg>
  );
}

function ListViewIcon() {
  return (
    <svg viewBox="0 0 16 16" fill="none" stroke="currentColor" strokeWidth={1.5} strokeLinecap="round" className="h-4 w-4" aria-hidden="true">
      <line x1="3" y1="4" x2="13" y2="4" />
      <line x1="3" y1="8" x2="13" y2="8" />
      <line x1="3" y1="12" x2="13" y2="12" />
    </svg>
  );
}

function StackViewIcon() {
  return (
    <svg viewBox="0 0 16 16" fill="currentColor" className="h-4 w-4" aria-hidden="true">
      <rect x="2" y="2" width="5" height="5" rx="1" />
      <rect x="9" y="2" width="5" height="5" rx="1" />
      <rect x="2" y="9" width="5" height="5" rx="1" />
      <rect x="9" y="9" width="5" height="5" rx="1" />
    </svg>
  );
}
