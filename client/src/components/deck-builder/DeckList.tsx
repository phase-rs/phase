import { useLayoutEffect, useMemo, useRef, useState } from "react";
import { useTranslation } from "react-i18next";
import type { GameFormat } from "../../adapter/types";
import type { ParsedDeck, DeckEntry } from "../../services/deckParser";
import {
  detectAndParseDeck,
  parsedDeckHasCards,
} from "../../services/deckParser";
import { resolveCommander } from "../../services/commanderResolution";
import { canonicalizeDeckNames } from "../../services/canonicalCardNames";
import type { DeckCompatibilityResult, UnsupportedCard } from "../../services/deckCompatibility";
import type { ScryfallCard } from "../../services/scryfall";

import { MoveList } from "./MoveList";
import {
  UnsupportedExpandButton,
  UnsupportedReasonPanel,
} from "./CardEntryRow";
import { mouseHoverPreview } from "./hoverPreview";
import type { CardHoverHandler } from "./hoverPreview";
import { commanderRowKey, groupAccent, groupKey, groupOrder, printingLabel, useCardOracleId, useDeckCardMenuTrigger, useHasAlternatePrintings, type CommanderTarget, type GroupMode } from "./deckGrouping";
import { isMaybeboardPolicy, useSideboardPolicy } from "./useSideboardPolicy";

interface DeckListProps {
  deck: ParsedDeck;
  onRemoveCard: (entry: DeckEntry, section: "main" | "sideboard") => void;
  /** Adds one more copy of an existing entry, in place. See
   *  `CardEntryRowProps.onIncrement`. */
  onIncrementCard: (entry: DeckEntry, section: "main" | "sideboard") => void;
  /** CR 100.2a: engine-resolved copy-limit predicate paired with
   *  `onIncrementCard`. See `CardEntryRowProps.canIncrement`. */
  canIncrementCard: (name: string) => boolean;
  onMoveCard: (entry: DeckEntry, from: "main" | "sideboard") => void;
  onImport: (deck: ParsedDeck) => void;
  onCardHover?: CardHoverHandler;
  format?: string;
  commanderInferenceFormat?: GameFormat;
  compatibility?: DeckCompatibilityResult | null;
  onChooseArt?: (entry: DeckEntry, section: "main" | "sideboard", x: number, y: number) => void;
  /** When provided, each main-deck row of a commander-eligible card renders a
   *  crown button that promotes the card to commander. Format-gated by the
   *  parent (DeckBuilder); MoveList/CardEntryRow stay format-agnostic. */
  onSetAsCommander?: (entry: DeckEntry) => void;
  isCommanderEligible?: (name: string) => boolean;
  /** When provided, each main/sideboard row of a companion-eligible card
   *  renders a button that promotes one copy into the dedicated companion slot
   *  (CR 702.139a). Format-gated by the parent (DeckBuilder). */
  onSetAsCompanion?: (entry: DeckEntry, section: "main" | "sideboard") => void;
  isCompanionEligible?: (name: string, section: "main" | "sideboard") => boolean;
  /** Designated companion (CR 702.139a). Rendered as a pinned section below
   *  Commanders (above the section tabs), excluded from main-deck counts. */
  companion?: string;
  /** Demotes the companion back into the main deck. Paired with `companion`. */
  onRemoveCompanion?: () => void;
  /** Touch path for art selection — forwarded to each row's ✦ badge. */
  onOpenArtPicker?: (entry: DeckEntry, section: "main" | "sideboard", launcher: HTMLButtonElement) => void;
  /** Designated commander(s). Rendered as a pinned section above the section
   *  tabs (mirroring the visual stack's Commander lane) so the commander stays
   *  visible/removable in list view — on mobile the Info-panel CommanderPanel
   *  is on a different tab. Empty in non-commander formats, so the section
   *  self-hides. */
  commanders?: string[];
  commanderTargets?: CommanderTarget[];
  onCommanderMenu?: (target: CommanderTarget, x: number, y: number) => void;
  onOpenCommanderPicker?: (target: CommanderTarget, launcher: HTMLButtonElement) => void;
  /** Demotes a commander back into the main deck. Paired with `commanders`. */
  onRemoveCommander?: (card: string | CommanderTarget) => void;
  /** Card data used to classify each main-deck entry into its group. */
  cardDataCache: Map<string, ScryfallCard>;
  /** Whether the main deck is sub-grouped by card type or by color. */
  groupMode: GroupMode;
}


function totalCards(entries: DeckEntry[]): number {
  return entries.reduce((sum, e) => sum + e.count, 0);
}

interface CommanderRowProps {
  name: string;
  target?: CommanderTarget;
  onMenu?: DeckListProps["onCommanderMenu"];
  onOpenPicker?: DeckListProps["onOpenCommanderPicker"];
  unsupported?: UnsupportedCard;
  scryfallId?: string;
  onCardHover?: CardHoverHandler;
  onRemoveCommander?: (card: string | CommanderTarget) => void;
}

/** One pinned commander row. A component (not inline JSX) so each row owns its
 *  expand state; the reason button/panel are the same ones `CardEntryRow`
 *  renders, so an unsupported commander's explanation reads identically to a
 *  main-deck row's. The lookup stays by the commander's own spelling —
 *  `unsupportedMap` carries every `entry_names` spelling the engine reports. */
function CommanderRow({
  name, target, onMenu, onOpenPicker,
  unsupported,
  scryfallId,
  onCardHover,
  onRemoveCommander,
}: CommanderRowProps) {
  const { t } = useTranslation(["deck-builder", "common"]);
  const [expanded, setExpanded] = useState(false);
  const { t: translate } = useTranslation("deck-builder");
  const entry = target?.entry;
  const label = entry && printingLabel(entry, new Set(), translate, true);
  const hasAlternates = useHasAlternatePrintings(useCardOracleId(onOpenPicker ? name : null));
  const menu = useDeckCardMenuTrigger(target && onMenu && ((x, y) => onMenu(target, x, y)));
  // A chosen printing names the art to preview; the canonical card id would
  // outrank it, so it only stands in for a commander without one.
  const hoverInfo = entry?.sourcePrinting
    ? { name, sourcePrinting: entry.sourcePrinting }
    : { name, scryfallId };
  return (
    <div data-card-name={name.toLowerCase()} data-commander-row="" {...menu.handlers}>
      <div className="group flex items-center justify-between py-0.5 text-sm">
        <span
          className={`text-fuchsia-50 ${onCardHover ? "cursor-pointer" : ""}`}
          onClick={() => { if (!menu.firedRef.current) onCardHover?.(hoverInfo); }}
          {...mouseHoverPreview(onCardHover, hoverInfo)}
        >
          {name}
          {label && <span className="ml-1 whitespace-nowrap text-[10px] text-gray-400">{label}</span>}
          {unsupported && (
            <UnsupportedExpandButton
              unsupported={unsupported}
              expanded={expanded}
              onToggle={() => setExpanded((value) => !value)}
            />
          )}
        </span>
        {target && onOpenPicker && hasAlternates && (
          <button
            type="button"
            className="ml-1 rounded-sm bg-sky-500/60 px-1 text-xs text-sky-100 hover:bg-sky-500/80"
            aria-label={t("card.chooseArtFor", { name })}
            title={t("card.alternateArtTap")}
            onClick={(event) => onOpenPicker(target, event.currentTarget)}
          >
            ✦
          </button>
        )}
        {onRemoveCommander && (
          <button
            type="button"
            onClick={() => onRemoveCommander(target ?? name)}
            className="ml-2 h-9 w-9 rounded text-red-400 hover:bg-red-900/40 lg:h-7 lg:w-7"
            aria-label={t("deckList.removeCommander", { name })}
            title={t("deckList.removeCommander", { name })}
          >
            -
          </button>
        )}
      </div>
      {expanded && unsupported && <UnsupportedReasonPanel unsupported={unsupported} />}
    </div>
  );
}

interface CompanionRowProps {
  name: string;
  unsupported?: UnsupportedCard;
  scryfallId?: string;
  onCardHover?: CardHoverHandler;
  onRemoveCompanion?: () => void;
}

/** Pinned companion row (CR 702.139a — outside the starting deck). Owns its
 *  expand state so unsupported companions keep the same reason marker and
 *  panel as main-deck and commander rows. */
function CompanionRow({
  name,
  unsupported,
  scryfallId,
  onCardHover,
  onRemoveCompanion,
}: CompanionRowProps) {
  const { t } = useTranslation("deck-builder");
  const [expanded, setExpanded] = useState(false);
  const hoverInfo = { name, scryfallId };
  return (
    <div data-card-name={name.toLowerCase()} data-companion-row="">
      <div className="group flex items-center justify-between py-0.5 text-sm">
        <span
          className={`text-blue-50 ${onCardHover ? "cursor-pointer" : ""}`}
          onClick={() => onCardHover?.(hoverInfo)}
          {...mouseHoverPreview(onCardHover, hoverInfo)}
        >
          {name}
          {unsupported && (
            <UnsupportedExpandButton
              unsupported={unsupported}
              expanded={expanded}
              onToggle={() => setExpanded((value) => !value)}
            />
          )}
        </span>
        {onRemoveCompanion && (
          <button
            type="button"
            onClick={onRemoveCompanion}
            className="ml-2 h-9 w-9 rounded text-red-400 hover:bg-red-900/40 lg:h-7 lg:w-7"
            aria-label={t("deckList.removeCompanion", { name })}
            title={t("deckList.removeCompanion", { name })}
          >
            -
          </button>
        )}
      </div>
      {expanded && unsupported && <UnsupportedReasonPanel unsupported={unsupported} />}
    </div>
  );
}


export function DeckList({
  deck,
  onRemoveCard,
  onIncrementCard,
  canIncrementCard,
  onMoveCard,
  onImport,
  onCardHover,
  format,
  commanderInferenceFormat,
  compatibility,
  onChooseArt,
  onSetAsCommander,
  isCommanderEligible,
  onSetAsCompanion,
  isCompanionEligible,
  companion,
  onRemoveCompanion,
  onOpenArtPicker,
  commanders = [],
  commanderTargets,
  onCommanderMenu,
  onOpenCommanderPicker,
  onRemoveCommander,
  cardDataCache,
  groupMode,
}: DeckListProps) {
  const { t } = useTranslation(["deck-builder", "common", "menu"]);
  const commanderRows = commanderTargets
    ? commanderTargets.map((target) => ({ name: target.entry.name, key: commanderRowKey(target), target }))
    : commanders.map((name) => ({ name, key: name, target: undefined }));
  const fileInputRef = useRef<HTMLInputElement>(null);
  const importContextRevision = useRef(0);
  useLayoutEffect(() => () => {
    // A request stays stale even after switching back to its original format.
    importContextRevision.current += 1;
  }, [commanderInferenceFormat]);
  const [showPasteModal, setShowPasteModal] = useState(false);
  const [pasteText, setPasteText] = useState("");
  const [pasteError, setPasteError] = useState<string | null>(null);
  const [pasteLoading, setPasteLoading] = useState(false);
  const [viewMode, setViewMode] = useState<"main" | "sideboard">("main");
  const mainTotal = totalCards(deck.main);
  const sideTotal = totalCards(deck.sideboard);
  const mainGroups = useMemo(() => {
    const buckets = new Map<string, DeckEntry[]>();
    for (const entry of deck.main) {
      const key = groupKey(groupMode, cardDataCache.get(entry.name));
      const bucket = buckets.get(key);
      if (bucket) bucket.push(entry);
      else buckets.set(key, [entry]);
    }
    return buckets;
  }, [deck.main, groupMode, cardDataCache]);

  // CR 100.4a: Ask the engine for the format's sideboard policy rather than
  // hardcoding 15. The engine is the single authority for format rules; the
  // frontend only renders what the engine tells it. Forbidden-sideboard
  // formats (Commander/Brawl) repurpose the second section as a builder-only
  // "Maybeboard" staging area — see useSideboardPolicy.
  const sideboardPolicy = useSideboardPolicy(format);
  const isMaybeboard = isMaybeboardPolicy(sideboardPolicy);
  const mainName = t("deckList.mainName");
  const sectionName = isMaybeboard ? t("deckList.maybeboardName") : t("deckList.sideboardName");

  const { sideboardTitle, sideboardWarning } = useMemo(() => {
    switch (sideboardPolicy.type) {
      case "Forbidden":
        return {
          sideboardTitle: t("deckList.maybeboard", { count: sideTotal }),
          sideboardWarning: undefined,
        };
      case "Unlimited":
        return {
          sideboardTitle: t("deckList.sideboardUnlimited", { count: sideTotal }),
          sideboardWarning: undefined,
        };
      case "Limited": {
        const max = sideboardPolicy.data;
        return {
          sideboardTitle: t("deckList.sideboardLimited", { count: sideTotal, max }),
          sideboardWarning:
            sideTotal > max ? t("deckList.sideboardExceeds", { max }) : undefined,
        };
      }
    }
  }, [sideboardPolicy, sideTotal, t]);

  const unsupportedMap = useMemo(() => {
    const cards = compatibility?.coverage?.unsupported_cards ?? [];
    const map = new Map<string, UnsupportedCard>();
    // Two passes: every resolved face name first, then the deck's own
    // spellings. A spelling already keyed by another card's exact name is
    // never overwritten, so the engine's face-name association always wins.
    for (const card of cards) {
      map.set(card.name, card);
    }
    for (const card of cards) {
      for (const spelling of card.entry_names ?? []) {
        if (!map.has(spelling)) map.set(spelling, card);
      }
    }
    return map;
  }, [compatibility?.coverage?.unsupported_cards]);

  const importParsedDeck = async (content: string, revision: number): Promise<boolean> => {
    if (revision !== importContextRevision.current) return false;
    let imported: ParsedDeck;
    try {
      imported = detectAndParseDeck(content);
    } catch {
      setPasteError(t("menu:importDeck.errorGeneric"));
      return false;
    }
    const canonical = await canonicalizeDeckNames(imported);
    if (revision !== importContextRevision.current) return false;
    const parsed = commanderInferenceFormat === undefined
      ? await resolveCommander(canonical)
      : await resolveCommander(canonical, commanderInferenceFormat);
    if (revision !== importContextRevision.current) return false;
    if (!parsedDeckHasCards(parsed)) {
      setPasteError(t("deckList.parseError"));
      return false;
    }
    onImport(parsed);
    setPasteText("");
    setPasteError(null);
    setShowPasteModal(false);
    return true;
  };

  const handleFileImport = async (e: React.ChangeEvent<HTMLInputElement>) => {
    const file = e.target.files?.[0];
    if (!file) return;
    const revision = importContextRevision.current;
    setPasteError(null);
    setPasteLoading(true);
    try {
      const content = await file.text();
      await importParsedDeck(content, revision);
    } finally {
      setPasteLoading(false);
      if (fileInputRef.current) fileInputRef.current.value = "";
    }
  };

  const handlePasteImport = async () => {
    if (!pasteText.trim() || pasteLoading) return;
    const revision = importContextRevision.current;
    setPasteError(null);
    setPasteLoading(true);
    try {
      await importParsedDeck(pasteText, revision);
    } finally {
      setPasteLoading(false);
    }
  };

  return (
    <div className="flex flex-col">
      <div className="mb-2 flex items-center justify-between gap-2 border-b border-white/8 pb-2">
        <div className="min-w-0">
          <div className="text-[0.68rem] uppercase tracking-[0.22em] text-slate-500">{t("deckList.currentList")}</div>
        </div>
        <div className="flex shrink-0 gap-1">
          <button
            onClick={() => {
              setPasteError(null);
              setShowPasteModal(true);
            }}
            className="rounded-xl border border-white/8 bg-black/18 px-2 py-1 text-xs text-gray-300 hover:bg-white/6"
            title={t("deckList.importTitle")}
          >
            {t("deckList.import")}
          </button>
          <input
            ref={fileInputRef}
            type="file"
            accept=".dck,.dec"
            onChange={handleFileImport}
            className="hidden"
          />
        </div>
      </div>

      {/* Commander section: pinned above the tabs (not inside one) so it's
          visible on whichever tab is active. CR 903.5a — the commander lives in
          the command zone, not the deck, so it's shown separately and excluded
          from the main count. Self-hides outside commander formats (commanders
          is empty). Designation still happens via the ♛ crown on eligible rows;
          this section only displays + demotes the current commander(s). */}
      {commanderRows.length > 0 && (
        <div className="mb-2 rounded-xl border border-fuchsia-300/25 bg-fuchsia-500/8 p-2">
          <div className="mb-1 flex items-center gap-1.5 text-[0.68rem] font-semibold uppercase tracking-[0.18em] text-fuchsia-200/80">
            <span aria-hidden="true">♛</span>
            {t("deckList.commanderHeading")}
          </div>
          {commanderRows.map(({ name, key, target }) => (
            <CommanderRow
              key={key}
              name={name}
              target={target}
              onMenu={onCommanderMenu}
              onOpenPicker={onOpenCommanderPicker}
              unsupported={unsupportedMap.get(name)}
              scryfallId={cardDataCache.get(name)?.id}
              onCardHover={onCardHover}
              onRemoveCommander={onRemoveCommander}
            />
          ))}
        </div>
      )}

      {/* Companion section: pinned above the tabs (CR 702.139a — outside the
          starting deck, excluded from main count). Self-hides when unset. */}
      {companion && (
        <div className="mb-2 rounded-xl border border-blue-300/25 bg-blue-500/8 p-2" data-companion-section="">
          <div className="mb-1 flex items-center gap-1.5 text-[0.68rem] font-semibold uppercase tracking-[0.18em] text-blue-200/80">
            <span aria-hidden="true">◆</span>
            {t("deckList.companionHeading")}
          </div>
          <CompanionRow
            key={companion}
            name={companion}
            unsupported={unsupportedMap.get(companion)}
            scryfallId={cardDataCache.get(companion)?.id}
            onCardHover={onCardHover}
            onRemoveCompanion={onRemoveCompanion}
          />
        </div>
      )}

      {/* Section selector: tab pair for Main / Sideboard (or Main / Maybeboard
          in Commander/Brawl). Full-width and prominent so the second section is
          discoverable even on the narrow 256px right panel — and so cards moved
          there are always recoverable, rather than vanishing into a hidden
          section. */}
      <div className="mb-2 grid grid-cols-2 gap-1 rounded-xl border border-white/10 bg-black/18 p-1">
        <button
          onClick={() => setViewMode("main")}
          className={
            viewMode === "main"
              ? "rounded-lg bg-white/14 px-2 py-1 text-xs font-semibold text-white"
              : "rounded-lg px-2 py-1 text-xs text-slate-300 hover:bg-white/6"
          }
        >
          {t("deckList.mainTab", { count: mainTotal })}
        </button>
        <button
          onClick={() => setViewMode("sideboard")}
          className={
            viewMode === "sideboard"
              ? "rounded-lg bg-white/14 px-2 py-1 text-xs font-semibold text-white"
              : "rounded-lg px-2 py-1 text-xs text-slate-300 hover:bg-white/6"
          }
        >
          {isMaybeboard
            ? t("deckList.maybeboardTab", { count: sideTotal })
            : t("deckList.sideboardTab", { count: sideTotal })}
        </button>
      </div>

      {/* Validation warnings now pin as a banner at the Deck-surface level (so
          they show in both list and stack views); format legality & engine
          coverage live in StatsPanel. The per-card unsupported `!` flags remain
          inline via unsupportedMap below. */}

      {/* Main and the second section share this column; the tab toggle flips
          between them so neither can be pushed off-screen by a long deck. Each
          row's move button is labelled with its destination (→ Sideboard /
          → Maybeboard / → Main) so the move target is explicit on touch. */}
      <div>
        {viewMode === "main"
          ? groupOrder(groupMode).map((key) => (
              <MoveList
                key={key}
                title={t(`deckList.${key}`)}
                accent={groupAccent(key)}
                entries={mainGroups.get(key) ?? []}
                section="main"
                onRemove={onRemoveCard}
                onIncrement={onIncrementCard}
                canIncrement={canIncrementCard}
                onMove={onMoveCard}
                onCardHover={onCardHover}
                unsupportedMap={unsupportedMap}
                onChooseArt={onChooseArt}
                onSetAsCommander={onSetAsCommander}
                isCommanderEligible={isCommanderEligible}
                onSetAsCompanion={onSetAsCompanion}
                isCompanionEligible={isCompanionEligible}
                density="comfortable"
                onOpenArtPicker={onOpenArtPicker}
                moveTargetLabel={sectionName}
              />
            ))
          : (
              <MoveList
                title={sideboardTitle}
                entries={deck.sideboard}
                section="sideboard"
                onRemove={onRemoveCard}
                onIncrement={onIncrementCard}
                canIncrement={canIncrementCard}
                onMove={onMoveCard}
                onCardHover={onCardHover}
                unsupportedMap={unsupportedMap}
                alwaysShow
                emptyHint={
                  isMaybeboard
                    ? t("deckList.maybeboardEmptyHint")
                    : t("deckList.sideboardEmptyHint")
                }
                warning={sideboardWarning}
                onChooseArt={onChooseArt}
                onSetAsCompanion={onSetAsCompanion}
                isCompanionEligible={isCompanionEligible}
                density="comfortable"
                onOpenArtPicker={onOpenArtPicker}
                moveTargetLabel={mainName}
              />
            )}
      </div>

      {/* Paste import modal */}
      {showPasteModal && (
        <div className="fixed inset-0 z-50 flex items-center justify-center">
          <div
            className="absolute inset-0 bg-black/60"
            onClick={() => {
              setPasteError(null);
              setShowPasteModal(false);
            }}
          />
          <div className="relative z-10 w-full max-w-md rounded-[22px] border border-white/10 bg-[#0b1020]/96 p-6 shadow-2xl backdrop-blur-md">
            <h3 className="mb-3 text-sm font-bold text-white">{t("deckList.importModalTitle")}</h3>
            <textarea
              value={pasteText}
              onChange={(e) => {
                setPasteText(e.target.value);
                if (pasteError) setPasteError(null);
              }}
              placeholder={t("deckList.pastePlaceholder")}
              rows={10}
              className="mb-3 w-full rounded-[16px] border border-white/10 bg-black/18 px-3 py-2 text-sm text-white placeholder-gray-500 focus:border-white/20 focus:outline-none"
              autoFocus
            />
            {pasteError && <p className="mb-3 text-xs text-red-400">{pasteError}</p>}
            <div className="flex justify-between">
              <button
                onClick={() => fileInputRef.current?.click()}
                disabled={pasteLoading}
                className="rounded-xl border border-white/8 bg-black/18 px-3 py-1.5 text-xs text-gray-300 hover:bg-white/6 disabled:opacity-40"
              >
                {t("deckList.fromFile")}
              </button>
              <div className="flex gap-2">
                <button
                  onClick={() => {
                    setPasteText("");
                    setPasteError(null);
                    setShowPasteModal(false);
                  }}
                  disabled={pasteLoading}
                  className="rounded bg-gray-700 px-3 py-1.5 text-xs text-gray-300 hover:bg-gray-600 disabled:opacity-40"
                >
                  {t("common:actions.cancel")}
                </button>
                <button
                  onClick={handlePasteImport}
                  disabled={!pasteText.trim() || pasteLoading}
                  className="rounded bg-blue-600 px-3 py-1.5 text-xs text-white hover:bg-blue-500 disabled:opacity-40"
                >
                  {pasteLoading ? t("deckList.parsing") : t("deckList.parse")}
                </button>
              </div>
            </div>
          </div>
        </div>
      )}
    </div>
  );
}
