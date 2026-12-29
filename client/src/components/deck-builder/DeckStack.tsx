import { useCallback, useEffect, useMemo, useState, type RefObject } from "react";
import { useTranslation } from "react-i18next";

import { useCardImage } from "../../hooks/useCardImage";
import { getCardImageSrcSetProps } from "../card/cardImageSrcSet.ts";
import { resolveOracleIdSync } from "../../services/scryfall";
import { deckEntryKey, type DeckEntry, type ParsedDeck } from "../../services/deckParser";
import type { ScryfallCard } from "../../services/scryfall";
import { usePreferencesStore } from "../../stores/preferencesStore";
import type { GameFormat } from "../../adapter/types";
import { DeckCardContextMenu } from "./DeckCardContextMenu";
import { PrintingPickerModal } from "./PrintingPickerModal";
import { mouseHoverPreview, type CardHoverHandler } from "./hoverPreview";
import { commanderRowKey, isCurrentDeckCardTarget, type CommanderTarget, groupAccent, groupKey, groupRank, printingLabel, repeatedEntryNames, useCardOracleId, useDeckCardMenuTrigger, useDeckEntryPrinting, useHasAlternatePrintings, type ChangeDeckCardPrinting, type DeckCardTarget, type DeckGroup, type GroupMode } from "./deckGrouping";
import { isMaybeboardPolicy, useSideboardPolicy } from "./useSideboardPolicy";

interface DeckStackProps {
  deck: ParsedDeck;
  commanders: string[];
  commanderTargets?: CommanderTarget[];
  onOpenCommanderPicker?: (target: CommanderTarget, launcher: HTMLButtonElement) => void;
  onSetAsCommander?: (entry: DeckEntry) => void;
  isCommanderEligible?: (name: string) => boolean;
  onSetAsCompanion?: (entry: DeckEntry, section: "main" | "sideboard") => void;
  isCompanionEligible?: (name: string, section: "main" | "sideboard") => boolean;
  cardDataCache: Map<string, ScryfallCard>;
  onAddCard: (entry: DeckEntry) => void;
  /** CR 100.2a: engine-resolved copy-limit predicate — disables the `+` on a
   *  card already at its ceiling for this format. */
  canAddCard: (name: string) => boolean;
  onRemoveCard: (entry: DeckEntry, section: "main" | "sideboard") => void;
  onMoveCard: (entry: DeckEntry, from: "main" | "sideboard") => void;
  onRemoveCommander: (card: string | CommanderTarget) => void;
  onRemoveCompanion?: () => void;
  onCardHover?: CardHoverHandler;
  /** Deck format — resolves the sideboard policy so the second section
   *  is labelled "Sideboard" or "Maybeboard" consistently with the list view. */
  format?: GameFormat;
  /** Whether the main deck is sub-grouped by card type or by color. */
  groupMode: GroupMode;
  onChangePrinting?: ChangeDeckCardPrinting;
  onResetPrinting?: (target: DeckCardTarget) => void;
  /** Stable deck surface restored after the nested printing picker closes. */
  pickerReturnFocusRef?: RefObject<HTMLElement | SVGElement | null>;
}

type DeckStackSection = "commander" | "companion" | "main" | "sideboard";

interface DeckStackItem extends DeckEntry {
  section: DeckStackSection;
  groupTitle: DeckGroup | null;
  sortKey: [number, number, string];
  scryfallId?: string;
  printingLabel?: string;
  commanderTarget?: CommanderTarget;
}

type DeckStackTitle = DeckGroup | "maybeboardGroup" | "sideboardGroup";

interface DeckStackGroup {
  key: string;
  title: DeckStackTitle | null;
  entries: DeckStackItem[];
}

const CARD_HEIGHT = 156;
const CARD_WIDTH = 112;

function sortDeckStackItems(items: DeckStackItem[]): DeckStackItem[] {
  const next = [...items];
  next.sort((left, right) => {
    const [leftRank, leftCmc, leftName] = left.sortKey;
    const [rightRank, rightCmc, rightName] = right.sortKey;
    if (leftRank !== rightRank) return leftRank - rightRank;
    if (leftCmc !== rightCmc) return leftCmc - rightCmc;
    return leftName.localeCompare(rightName);
  });
  return next;
}

function createDeckStackItems(
  deck: ParsedDeck,
  commanders: string[],
  commanderTargets: CommanderTarget[] | undefined,
  cardDataCache: Map<string, ScryfallCard>,
  mode: GroupMode,
  translate: Parameters<typeof printingLabel>[2],
): Record<DeckStackSection, DeckStackItem[]> {
  const commandersItems: DeckStackItem[] = [];
  const slots = commanderTargets
    ? commanderTargets.map((target) => ({ entry: target.entry, target }))
    : commanders.map((name) => ({ entry: { count: 1, name }, target: undefined }));
  for (const { entry, target } of slots) {
    const { name } = entry;
    const card = cardDataCache.get(name);
    commandersItems.push({
      ...entry,
      commanderTarget: target,
      printingLabel: printingLabel(entry, new Set(), translate, true),
      scryfallId: card?.id,
      section: "commander",
      groupTitle: null,
      sortKey: [0, card?.cmc ?? 0, name.toLowerCase()],
    });
  }

  const mainItems: DeckStackItem[] = [];
  const mainRepeatedNames = repeatedEntryNames(deck.main);
  for (const entry of deck.main) {
    const card = cardDataCache.get(entry.name);
    mainItems.push({
      ...entry,
      scryfallId: card?.id,
      printingLabel: printingLabel(entry, mainRepeatedNames, translate),
      section: "main",
      groupTitle: groupKey(mode, card),
      sortKey: [groupRank(mode, card), card?.cmc ?? 0, entry.name.toLowerCase()],
    });
  }

  const sideboardItems: DeckStackItem[] = [];
  const sideboardRepeatedNames = repeatedEntryNames(deck.sideboard);
  for (const entry of deck.sideboard) {
    const card = cardDataCache.get(entry.name);
    sideboardItems.push({
      ...entry,
      scryfallId: card?.id,
      printingLabel: printingLabel(entry, sideboardRepeatedNames, translate),
      section: "sideboard",
      groupTitle: groupKey(mode, card),
      sortKey: [groupRank(mode, card), card?.cmc ?? 0, entry.name.toLowerCase()],
    });
  }

  const companionItems: DeckStackItem[] = deck.companion
    ? [
        {
          count: 1,
          name: deck.companion,
          scryfallId: cardDataCache.get(deck.companion)?.id,
          section: "companion",
          groupTitle: null,
          sortKey: [0, cardDataCache.get(deck.companion)?.cmc ?? 0, deck.companion.toLowerCase()],
        },
      ]
    : [];

  return {
    commander: sortDeckStackItems(commandersItems),
    companion: companionItems,
    main: sortDeckStackItems(mainItems),
    sideboard: sortDeckStackItems(sideboardItems),
  };
}

function totalCards(entries: DeckEntry[]): number {
  return entries.reduce((sum, entry) => sum + entry.count, 0);
}

function buildGroups(entries: DeckStackItem[]): DeckStackGroup[] {
  if (entries.length === 0) return [];

  const groups: DeckStackGroup[] = [];
  let currentTitle: DeckGroup | null = null;
  let currentEntries: DeckStackItem[] = [];

  const flush = () => {
    if (currentTitle === null || currentEntries.length === 0) return;
    groups.push({
      key: `group-${currentTitle}`,
      title: currentTitle,
      entries: currentEntries,
    });
  };

  for (const entry of entries) {
    if (currentTitle !== entry.groupTitle) {
      flush();
      currentTitle = entry.groupTitle;
      currentEntries = [entry];
      continue;
    }
    currentEntries.push(entry);
  }

  flush();
  return groups;
}

function DeckStackCard({
  item,
  zIndex,
  className,
  canAdd,
  isMaybeboard,
  onAddCard,
  onRemoveCard,
  onMoveCard,
  onRemoveCommander,
  onRemoveCompanion,
  onCardHover,
  onContextMenu,
  onOpenCommanderPicker,
  onSetAsCommander,
  onSetAsCompanion,
}: {
  item: DeckStackItem;
  zIndex: number;
  className?: string;
  canAdd: boolean;
  isMaybeboard: boolean;
  onAddCard: (entry: DeckEntry) => void;
  onRemoveCard: (entry: DeckEntry, section: "main" | "sideboard") => void;
  onMoveCard: (entry: DeckEntry, from: "main" | "sideboard") => void;
  onRemoveCommander: (card: string | CommanderTarget) => void;
  onRemoveCompanion?: () => void;
  onCardHover?: CardHoverHandler;
  onContextMenu?: (item: DeckStackItem, x: number, y: number) => void;
  onOpenCommanderPicker?: DeckStackProps["onOpenCommanderPicker"];
  onSetAsCommander?: DeckStackProps["onSetAsCommander"];
  onSetAsCompanion?: DeckStackProps["onSetAsCompanion"];
}) {
  const { t } = useTranslation("deck-builder");
  const { oracleId, scryfallId } = useDeckEntryPrinting(item);
  const { src, isLoading, rungs, advanceFailedSource } = useCardImage(item.name, {
    size: "normal", sourcePrinting: item.sourcePrinting, scryfallId,
  });
  const hasAlternates = useHasAlternatePrintings(oracleId);
  const isCommander = item.section === "commander";
  const isCompanion = item.section === "companion";
  const hoverInfo = {
    name: item.name,
    scryfallId: scryfallId ?? (isCommander && item.sourcePrinting ? undefined : item.scryfallId),
    sourcePrinting: item.sourcePrinting,
  };
  const showAddButton = item.section === "main";
  // Same-name tiles differ only by printing, so their controls name it too.
  const controlName = item.printingLabel ? `${item.name} (${item.printingLabel})` : item.name;
  const removeLabel =
    item.section === "commander"
      ? t("stack.removeCommander", { name: item.name })
      : item.section === "companion"
        ? t("stack.removeCompanion", { name: item.name })
        : t("stack.removeOne", { name: controlName });
  // Commander and companion aren't part of the main/maybeboard partition, so
  // they have no move target. Main cards move out to the sideboard/maybeboard;
  // second-section cards move back to main — the destination is shown on the
  // button label so it's explicit on touch (where the title tooltip is invisible).
  const showMove = item.section !== "commander" && item.section !== "companion";
  const moveTargetLabel =
    item.section === "main"
      ? isMaybeboard
        ? t("stack.maybeboardName")
        : t("stack.sideboardName")
      : t("stack.mainName");

  // Buttons stop propagation so tapping +/-/move doesn't also fire the
  // card-body tap-to-preview (the controls sit on top of the card).
  const handleRemove = (e: React.MouseEvent) => {
    e.stopPropagation();
    if (item.section === "commander") {
      onRemoveCommander(item.commanderTarget ?? item.name);
      return;
    }
    if (item.section === "companion") {
      onRemoveCompanion?.();
      return;
    }
    onRemoveCard(item, item.section);
  };

  const handleAdd = (e: React.MouseEvent) => {
    e.stopPropagation();
    if (!canAdd) return;
    onAddCard(item);
  };

  const handleMove = (e: React.MouseEvent) => {
    e.stopPropagation();
    if (item.section === "commander" || item.section === "companion") return;
    onMoveCard(item, item.section);
  };

  const menuTrigger = useDeckCardMenuTrigger(onContextMenu && ((x, y) => onContextMenu(item, x, y)));

  return (
    <div
      className={`relative ${onCardHover ? "cursor-pointer" : ""} ${className ?? ""}`}
      data-card-name={isCommander || isCompanion ? item.name.toLowerCase() : undefined}
      data-commander-row={isCommander ? "" : undefined}
      data-companion-row={isCompanion ? "" : undefined}
      style={{ zIndex, width: CARD_WIDTH }}
      // Tap previews the card on touch; hover previews on mouse (guarded so the
      // touch-compat mouseleave can't tear down the overlay the tap just opened).
      onClick={() => { if (!menuTrigger.firedRef.current) onCardHover?.(hoverInfo); }}
      {...mouseHoverPreview(onCardHover, hoverInfo)}
      {...menuTrigger.handlers}
    >
      <div
        className={`group relative overflow-hidden rounded-xl bg-black/35 shadow-[0_16px_36px_rgba(0,0,0,0.32)] ${
          isCommander
            ? "border-2 border-fuchsia-300/80 ring-2 ring-fuchsia-500/40"
            : isCompanion
              ? "border-2 border-blue-300/80 ring-2 ring-blue-500/40"
              : "border border-white/12"
        }`}
      >
        <div className="absolute left-2 top-2 z-10 flex items-center gap-1">
          <span className="rounded-full bg-black/80 px-2 py-0.5 text-[10px] font-semibold text-white">
            {item.count}x
          </span>
          {isCommander && (
            <span className="rounded-full bg-fuchsia-200/95 px-2 py-0.5 text-[10px] font-bold text-fuchsia-950">
              {t("stack.commanderBadge")}
            </span>
          )}
          {isCompanion && (
            <span className="rounded-full bg-blue-200/95 px-2 py-0.5 text-[10px] font-bold text-blue-950">
              {t("stack.companionBadge")}
            </span>
          )}
          {hasAlternates && (item.commanderTarget && onOpenCommanderPicker ? (
            <button
              type="button"
              aria-label={t("card.chooseArtFor", { name: item.name })}
              title={t("card.alternateArtTap")}
              className="rounded-full bg-sky-500/70 px-1.5 py-0.5 text-[10px] text-sky-50"
              onClick={(event) => {
                event.stopPropagation();
                if (item.commanderTarget) onOpenCommanderPicker(item.commanderTarget, event.currentTarget);
              }}
            >
              ✦
            </button>
          ) : (
            <span
              className="rounded-full bg-sky-500/70 px-1.5 py-0.5 text-[10px] text-sky-50"
              title={t("card.alternateArtRightClick")}
            >
              ✦
            </span>
          ))}
        </div>
        {/* Quantity controls are always visible (not hover-gated) so they're
            usable on touch, where :hover never fires. */}
        {showAddButton && (
          <button
            onClick={handleAdd}
            disabled={!canAdd}
            className="absolute right-10 top-2 z-10 flex h-6 w-6 items-center justify-center rounded-full bg-black/78 text-sm font-bold text-emerald-300 transition hover:bg-emerald-500/85 hover:text-white disabled:cursor-not-allowed disabled:text-slate-500 disabled:hover:bg-black/78"
            aria-label={canAdd ? t("stack.addOne", { name: controlName }) : t("stack.copyLimit", { name: controlName })}
            title={canAdd ? t("stack.addOne", { name: controlName }) : t("stack.copyLimit", { name: controlName })}
          >
            +
          </button>
        )}
        <button
          onClick={handleRemove}
          className="absolute right-2 top-2 z-10 flex h-6 w-6 items-center justify-center rounded-full bg-black/78 text-sm font-bold text-red-300 transition hover:bg-red-500/85 hover:text-white"
          aria-label={removeLabel}
          title={removeLabel}
        >
          -
        </button>
        {onSetAsCommander && (
          <button
            type="button"
            onClick={(event) => {
              event.stopPropagation();
              onSetAsCommander(item);
            }}
            className="absolute bottom-10 right-2 z-10 flex h-7 w-7 items-center justify-center rounded-full bg-black/78 text-sm font-bold text-purple-300 transition hover:bg-purple-500/85 hover:text-white"
            aria-label={t("card.makeCommander", { name: controlName })}
            title={t("card.makeCommanderTitle")}
          >
            ♛
          </button>
        )}
        {onSetAsCompanion && (item.section === "main" || item.section === "sideboard") && (() => {
          const section = item.section;
          return (
            <button
              type="button"
              onClick={(event) => {
                event.stopPropagation();
                onSetAsCompanion(item, section);
              }}
              className={`absolute bottom-10 ${onSetAsCommander ? "right-10" : "right-2"} z-10 flex h-7 w-7 items-center justify-center rounded-full bg-black/78 text-sm font-bold text-blue-300 transition hover:bg-blue-500/85 hover:text-white`}
              aria-label={t("card.makeCompanion", { name: controlName })}
              title={t("card.makeCompanionTitle")}
            >
              ◆
            </button>
          );
        })()}
        {isLoading || !src ? (
          <div
            className="animate-pulse bg-slate-800"
            style={{ height: CARD_HEIGHT, width: CARD_WIDTH }}
          />
        ) : (
          <img
            src={src}
            {...getCardImageSrcSetProps(src, rungs)}
            alt={item.name}
            draggable={false}
            onError={() => advanceFailedSource?.(src)}
            className="object-cover"
            style={{ height: CARD_HEIGHT, width: CARD_WIDTH }}
          />
        )}
        {/* The overlay is pointer-events-none so the card body stays tappable
            for preview; the move pill re-enables pointer events for itself. */}
        <div className="pointer-events-none absolute inset-x-0 bottom-0 flex items-end gap-1 bg-gradient-to-t from-black via-black/70 to-transparent px-2 pb-2 pt-8">
          <div className="min-w-0 flex-1 text-[11px] font-medium text-white">
            <div className="truncate">{item.name}</div>
            {item.printingLabel && <div className="whitespace-nowrap text-[9px] text-slate-400">{item.printingLabel}</div>}
          </div>
          {showMove && (
            <button
              type="button"
              onClick={handleMove}
              className="pointer-events-auto inline-flex shrink-0 items-center gap-0.5 whitespace-nowrap rounded-full bg-black/78 px-2 py-1 text-[10px] font-semibold text-sky-300 transition hover:bg-sky-500/85 hover:text-white"
              aria-label={t("card.moveToTarget", { name: controlName, target: moveTargetLabel })}
              title={t("card.moveToTarget", { name: controlName, target: moveTargetLabel })}
            >
              <span aria-hidden="true">→</span>
              {moveTargetLabel}
            </button>
          )}
        </div>
      </div>
    </div>
  );
}

function DeckStackSectionLane({
  title,
  badge,
  entries,
  emptyLabel,
  showGroupSections = false,
  extraGroups,
  isMaybeboard,
  onAddCard,
  canAddCard,
  onRemoveCard,
  onMoveCard,
  onRemoveCommander,
  onRemoveCompanion,
  onCardHover,
  onContextMenu,
  onOpenCommanderPicker,
  onSetAsCommander,
  isCommanderEligible,
  onSetAsCompanion,
  isCompanionEligible,
}: {
  title: string;
  badge: string;
  entries: DeckStackItem[];
  emptyLabel: string;
  showGroupSections?: boolean;
  /** Extra groups rendered after the main groups (e.g. Sideboard appended
   *  to the Main Deck lane below the Lands subsection). */
  extraGroups?: DeckStackGroup[];
  isMaybeboard: boolean;
  onAddCard: (entry: DeckEntry) => void;
  canAddCard: (item: DeckStackItem) => boolean;
  onRemoveCard: (entry: DeckEntry, section: "main" | "sideboard") => void;
  onMoveCard: (entry: DeckEntry, from: "main" | "sideboard") => void;
  onRemoveCommander: (card: string | CommanderTarget) => void;
  onRemoveCompanion?: () => void;
  onCardHover?: CardHoverHandler;
  onContextMenu?: (item: DeckStackItem, x: number, y: number) => void;
  onOpenCommanderPicker?: DeckStackProps["onOpenCommanderPicker"];
  onSetAsCommander?: DeckStackProps["onSetAsCommander"];
  isCommanderEligible?: DeckStackProps["isCommanderEligible"];
  onSetAsCompanion?: DeckStackProps["onSetAsCompanion"];
  isCompanionEligible?: DeckStackProps["isCompanionEligible"];
}) {
  const { t } = useTranslation("deck-builder");
  const groups = useMemo(() => {
    const base = showGroupSections
      ? buildGroups(entries)
      : [{ key: "all", title: null, entries }];
    return extraGroups && extraGroups.length > 0 ? [...base, ...extraGroups] : base;
  }, [entries, showGroupSections, extraGroups]);

  return (
    <section className="flex min-w-0 flex-col rounded-[20px] border border-white/8 bg-black/14 px-3 py-3">
      <div className="mb-3 flex items-center justify-between">
        <div className="text-sm font-semibold text-white">{title}</div>
        <span className="rounded-full border border-white/10 bg-black/20 px-2 py-1 text-[11px] text-slate-300">
          {badge}
        </span>
      </div>

      {groups.every((group) => group.entries.length === 0) ? (
        <div className="flex min-h-[180px] items-center justify-center rounded-[16px] border border-dashed border-white/10 bg-black/10 text-sm text-slate-500">
          {emptyLabel}
        </div>
      ) : (
        <div className="pb-1">
          <div className="flex min-w-0 flex-col gap-6">
            {groups.map((group, groupIndex) => (
              <div key={group.key} className={groupIndex > 0 ? "pt-1" : undefined}>
                {group.title !== null && ((title: DeckStackTitle) => {
                  const accent = groupAccent(title);
                  return (
                  <div className="mb-3 flex items-center gap-3">
                    <span className={`h-3.5 w-1 shrink-0 rounded-full ${accent.bar}`} aria-hidden="true" />
                    <div className={`text-[0.68rem] font-semibold uppercase tracking-[0.22em] ${accent.text}`}>
                      {t(`stack.${title}`)}
                    </div>
                    <div className="h-px flex-1 bg-white/8" />
                    <div className="text-[11px] text-slate-500">
                      {t("stack.groupCards", {
                        count: group.entries.reduce<number>((sum, entry) => sum + entry.count, 0),
                      })}
                    </div>
                  </div>
                  );
                })(group.title)}
                <div
                  className="grid justify-start gap-4"
                  style={{ gridTemplateColumns: `repeat(auto-fill, minmax(${CARD_WIDTH}px, ${CARD_WIDTH}px))` }}
                >
                  {group.entries.map((item, itemIndex) => (
                    <DeckStackCard
                      key={item.commanderTarget ? commanderRowKey(item.commanderTarget) : `${item.section}:${deckEntryKey(item)}`}
                      item={item}
                      zIndex={group.entries.length - itemIndex}
                      canAdd={canAddCard(item)}
                      isMaybeboard={isMaybeboard}
                      onAddCard={onAddCard}
                      onRemoveCard={onRemoveCard}
                      onMoveCard={onMoveCard}
                      onRemoveCommander={onRemoveCommander}
                      onRemoveCompanion={onRemoveCompanion}
                      onCardHover={onCardHover}
                      onContextMenu={onContextMenu}
                      onOpenCommanderPicker={onOpenCommanderPicker}
                      onSetAsCommander={item.section === "main" && isCommanderEligible?.(item.name) ? onSetAsCommander : undefined}
                      onSetAsCompanion={(item.section === "main" || item.section === "sideboard") && isCompanionEligible?.(item.name, item.section) ? onSetAsCompanion : undefined}
                    />
                  ))}
                </div>
              </div>
            ))}
          </div>
        </div>
      )}
    </section>
  );
}

export function DeckStack({
  deck,
  commanders,
  commanderTargets,
  onOpenCommanderPicker,
  onSetAsCommander,
  isCommanderEligible,
  onSetAsCompanion,
  isCompanionEligible,
  cardDataCache,
  onAddCard,
  canAddCard,
  onRemoveCard,
  onMoveCard,
  onRemoveCommander,
  onRemoveCompanion,
  onCardHover,
  format,
  groupMode,
  onChangePrinting,
  onResetPrinting,
  pickerReturnFocusRef,
}: DeckStackProps) {
  const { t } = useTranslation("deck-builder");
  const isMaybeboard = isMaybeboardPolicy(useSideboardPolicy(format));
  const sections = useMemo(
    () => createDeckStackItems(deck, commanders, commanderTargets, cardDataCache, groupMode, t),
    [deck, commanders, commanderTargets, cardDataCache, groupMode, t],
  );
  const mainDeckCount = totalCards(deck.main) + sections.commander.length;
  const sideboardCount = totalCards(deck.sideboard);
  const hasCards =
    sections.commander.length > 0
    || sections.companion.length > 0
    || sections.main.length > 0
    || sections.sideboard.length > 0;
  // CR 100.2a: only main-deck lanes carry a `+`, and only up to the card's
  // engine-resolved copy ceiling for this format.
  const canAddStackCard = useCallback(
    (item: DeckStackItem) => item.section === "main" && canAddCard(item.name),
    [canAddCard],
  );

  const artOverrides = usePreferencesStore((s) => s.artOverrides);
  const clearArtOverride = usePreferencesStore((s) => s.clearArtOverride);

  // The second section renders as a subsection appended to the Main Deck lane
  // below the Lands subsection, so it shows up naturally as you scroll the
  // visual stack. Titled "Maybeboard" for Forbidden-policy formats, else
  // "Sideboard" — consistent with the list view.
  const sideboardGroups = useMemo<DeckStackGroup[]>(
    () =>
      sections.sideboard.length > 0
        ? [
            {
              key: "sideboard",
              title: isMaybeboard ? "maybeboardGroup" : "sideboardGroup",
              entries: sections.sideboard,
            },
          ]
        : [],
    [sections.sideboard, isMaybeboard],
  );

  const [contextMenu, setContextMenu] = useState<{ item: DeckStackItem; x: number; y: number } | null>(null);
  const [pickerCard, setPickerCard] = useState<{ cardName: string; oracleId: string; target?: DeckCardTarget } | null>(null);

  useEffect(() => {
    if (!commanderTargets) return;
    if (!isCurrentDeckCardTarget(contextMenu?.item.commanderTarget, commanderTargets)) setContextMenu(null);
    if (!isCurrentDeckCardTarget(pickerCard?.target, commanderTargets)) setPickerCard(null);
  }, [commanderTargets, contextMenu, pickerCard]);

  const handleContextMenu = useCallback((item: DeckStackItem, x: number, y: number) => {
    setContextMenu({ item, x, y });
  }, []);

  const contextItem = contextMenu?.item;
  // Refreshes the open menu when the card-data request it joined succeeds.
  const contextOracleId = useCardOracleId(contextItem?.name ?? null);
  const contextHasAlternates = useHasAlternatePrintings(contextOracleId);
  const contextTarget = contextItem && contextItem.section !== "commander" && contextItem.section !== "companion"
    ? { entry: contextItem, section: contextItem.section } satisfies DeckCardTarget
    : contextItem?.commanderTarget;
  const handleChooseArt = () => {
    if (!contextMenu) return;
    const oracleId = resolveOracleIdSync(contextMenu.item.name);
    if (oracleId) {
      setPickerCard({ cardName: contextMenu.item.name, oracleId, target: contextTarget });
    }
  };

  const handleClearOverride = useCallback(() => {
    if (!contextMenu) return;
    const oracleId = resolveOracleIdSync(contextMenu.item.name);
    if (oracleId) clearArtOverride(oracleId);
  }, [contextMenu, clearArtOverride]);

  return (
    <div className="flex h-full min-h-0 flex-col overflow-hidden">
      <div className="flex items-center justify-between border-b border-white/8 px-3 py-2">
        <div>
          <div className="text-[0.68rem] uppercase tracking-[0.22em] text-slate-500">{t("stack.deckView")}</div>
          <div className="mt-1 text-sm font-semibold text-white">{t("stack.visualDeckStack")}</div>
        </div>
        <div className="flex items-center gap-2 text-[11px] text-slate-300">
          <span className="rounded-full border border-white/10 bg-black/20 px-2 py-1">
            {t("stack.mainBadge", { count: mainDeckCount })}
          </span>
          {sideboardCount > 0 && (
            <span className="rounded-full border border-white/10 bg-black/20 px-2 py-1">
              {isMaybeboard
                ? t("stack.maybeboardBadge", { count: sideboardCount })
                : t("stack.sideboardBadge", { count: sideboardCount })}
            </span>
          )}
        </div>
      </div>

      <div className="thin-scrollbar flex-1 overflow-auto px-3 pt-4 pb-16">
        {!hasCards ? (
          <div className="flex h-full items-center justify-center rounded-[20px] border border-dashed border-white/10 bg-black/12 text-sm text-slate-500">
            {t("stack.emptyHint")}
          </div>
        ) : (
          <div className="flex min-h-full flex-col gap-4">
            {sections.commander.length > 0 && (
              <DeckStackSectionLane
                title={t("stack.commanderLane")}
                badge={t("stack.cardCount", { count: sections.commander.length })}
                entries={sections.commander}
                emptyLabel={t("stack.noCommander")}
                isMaybeboard={isMaybeboard}
                onAddCard={onAddCard}
                canAddCard={canAddStackCard}
                onRemoveCard={onRemoveCard}
                onMoveCard={onMoveCard}
                onRemoveCommander={onRemoveCommander}
                onCardHover={onCardHover}
                onContextMenu={handleContextMenu}
                onOpenCommanderPicker={onOpenCommanderPicker}
              />
            )}
            {sections.companion.length > 0 && (
              <DeckStackSectionLane
                title={t("stack.companionLane")}
                badge={t("stack.cardCount", { count: sections.companion.length })}
                entries={sections.companion}
                emptyLabel={t("stack.companionLane")}
                isMaybeboard={isMaybeboard}
                onAddCard={onAddCard}
                canAddCard={canAddStackCard}
                onRemoveCard={onRemoveCard}
                onMoveCard={onMoveCard}
                onRemoveCommander={onRemoveCommander}
                onRemoveCompanion={onRemoveCompanion}
                onCardHover={onCardHover}
                onContextMenu={handleContextMenu}
              />
            )}
            <DeckStackSectionLane
              title={t("stack.mainDeckLane")}
              badge={
                sideboardCount > 0
                  ? isMaybeboard
                    ? t("stack.mainMaybeBadge", { main: mainDeckCount, side: sideboardCount })
                    : t("stack.mainSideBadge", { main: mainDeckCount, side: sideboardCount })
                  : t("stack.cardCount", { count: mainDeckCount })
              }
              onSetAsCommander={onSetAsCommander}
              isCommanderEligible={isCommanderEligible}
              onSetAsCompanion={onSetAsCompanion}
              isCompanionEligible={isCompanionEligible}
              entries={sections.main}
              emptyLabel={t("stack.mainEmpty")}
              showGroupSections
              extraGroups={sideboardGroups}
              isMaybeboard={isMaybeboard}
              onAddCard={onAddCard}
              canAddCard={canAddStackCard}
              onRemoveCard={onRemoveCard}
              onMoveCard={onMoveCard}
              onRemoveCommander={onRemoveCommander}
              onCardHover={onCardHover}
              onContextMenu={handleContextMenu}
            />
          </div>
        )}
      </div>

      {contextMenu && (
        <DeckCardContextMenu
          x={contextMenu.x}
          y={contextMenu.y}
          cardName={contextMenu.item.name}
          hasOverride={!!artOverrides[contextOracleId ?? ""]}
          hasAlternates={contextHasAlternates}
          entry={contextTarget?.entry}
          oracleId={contextOracleId}
          onFinish={onChangePrinting && contextTarget && ((finish) => onChangePrinting(contextTarget, finish))}
          onChooseArt={handleChooseArt}
          onClearOverride={handleClearOverride}
          onClose={() => setContextMenu(null)}
        />
      )}

      {pickerCard && (
        <PrintingPickerModal
          cardName={pickerCard.cardName}
          oracleId={pickerCard.oracleId}
          entry={pickerCard.target?.entry}
          onApplyPrinting={onChangePrinting && pickerCard.target && ((finish, source) => {
            if (pickerCard.target) onChangePrinting(pickerCard.target, finish, source);
          })}
          onResetPrinting={onResetPrinting && pickerCard.target && (() => {
            if (pickerCard.target) onResetPrinting(pickerCard.target);
          })}
          onCardHover={onCardHover}
          onClose={() => setPickerCard(null)}
          returnFocusRef={pickerReturnFocusRef}
        />
      )}
    </div>
  );
}
