import { useState } from "react";
import { useTranslation } from "react-i18next";

import type { DeckEntry } from "../../services/deckParser";
import type { ParsedItem, UnsupportedCard } from "../../services/deckCompatibility";
import { OWNS_TAP_ATTRIBUTE } from "../../hooks/useLongPress";
import { mouseHoverPreview, type CardHoverHandler } from "./hoverPreview";
import { useDeckCardMenuTrigger, useDeckEntryPrinting, useHasAlternatePrintings } from "./deckGrouping";
import { UnsupportedGapList } from "./UnsupportedGapList";

const CATEGORY_COLORS: Record<string, string> = {
  keyword: "text-sky-400",
  ability: "text-violet-400",
  trigger: "text-amber-400",
  static: "text-teal-400",
  replacement: "text-pink-400",
  cost: "text-orange-400",
};

function ParseItemPill({ item, depth = 0 }: { item: ParsedItem; depth?: number }) {
  const { t } = useTranslation("deck-builder");
  return (
    <>
      <span
        className={`inline-flex items-center gap-1 rounded px-1 py-px text-[9px] leading-tight ${
          item.supported
            ? "bg-emerald-500/15 text-emerald-300"
            : "bg-rose-500/15 text-rose-300 ring-1 ring-rose-400/60"
        }`}
        data-supported={item.supported ? "true" : "false"}
        title={item.source_text ?? item.label}
      >
        <span className={`font-semibold uppercase ${CATEGORY_COLORS[item.category] ?? "text-gray-400"}`}>
          {item.category.slice(0, 3)}
        </span>
        <span>{item.label}</span>
        {!item.supported && (
          <span className="text-rose-400" role="img" aria-label={t("card.parseItemUnsupported")}>
            &#x2717;
          </span>
        )}
      </span>
      {item.children?.map((child, i) => (
        <ParseItemPill key={`${depth}-${i}`} item={child} depth={depth + 1} />
      ))}
    </>
  );
}

export interface UnsupportedExpandButtonProps {
  unsupported: UnsupportedCard;
  expanded: boolean;
  onToggle: () => void;
}

/** Amber `!` toggle that expands a card's unsupported reasons. Lives here (not
 *  in `CardEntryRow`) so the pinned commander rows in `DeckList` show the same
 *  control and panel as a main-deck row; each caller owns the `expanded` state,
 *  because the panel renders after the row rather than beside the toggle. */
export function UnsupportedExpandButton({
  unsupported,
  expanded,
  onToggle,
}: UnsupportedExpandButtonProps) {
  const { t } = useTranslation("deck-builder");
  return (
    <button
      onClick={(e) => { e.stopPropagation(); onToggle(); }}
      className="ml-1 inline-flex h-3.5 w-3.5 items-center justify-center rounded-sm bg-amber-500/80 text-[8px] font-bold leading-none text-black"
      aria-label={t("card.unsupportedExpand", { count: unsupported.gaps.length })}
      aria-expanded={expanded}
      title={t("card.unsupportedTitle", { count: unsupported.gaps.length })}
    >
      !
    </button>
  );
}

/** The expanded reason panel: engine gap list, printed Oracle text, and parse
 *  chips. Shared with the commander rows in `DeckList`. */
export function UnsupportedReasonPanel({ unsupported }: { unsupported: UnsupportedCard }) {
  return (
    <div className="mb-1.5 ml-4 mt-0.5 rounded-lg border border-white/6 bg-black/30 px-2 py-1.5">
      <UnsupportedGapList card={unsupported} />
      {unsupported.oracle_text && (
        <div className="mb-1.5 font-mono text-[10px] leading-snug text-slate-400 italic">
          {unsupported.oracle_text}
        </div>
      )}
      <div className="flex flex-wrap gap-1">
        {(unsupported.parse_details ?? []).map((item, i) => (
          <ParseItemPill key={i} item={item} />
        ))}
      </div>
    </div>
  );
}

export interface CardEntryRowProps {
  entry: DeckEntry;
  printingLabel?: string;
  section: "main" | "sideboard";
  onMove: (entry: DeckEntry, from: "main" | "sideboard") => void;
  /** Optional — when omitted, the `-` remove button is not rendered.
   *  The BO3 between-games sideboarding modal uses this to enforce a pure
   *  partition UI (cards can only be moved between sections, not removed). */
  onRemove?: (entry: DeckEntry, section: "main" | "sideboard") => void;
  /** Optional — when omitted, the `+` increment button is not rendered. Paired
   *  with `canIncrement`; the BO3 sideboarding modal omits both so its list
   *  stays a pure partition (see `onRemove`). */
  onIncrement?: (entry: DeckEntry, section: "main" | "sideboard") => void;
  /** CR 100.2a: whether another copy fits under the engine-resolved copy limit
   *  for this card and format. Disables the `+` when it doesn't. Defaults to
   *  permitting the increment so a not-yet-loaded limit never blocks a legal
   *  add. */
  canIncrement?: (name: string) => boolean;
  onCardHover?: CardHoverHandler;
  unsupported?: UnsupportedCard;
  onChooseArt?: (entry: DeckEntry, section: "main" | "sideboard", x: number, y: number) => void;
  /** When defined and the card is commander-eligible in the current format,
   *  renders a crown button that promotes the card to commander (add/partner
   *  /swap semantics handled by the parent). Only shown in main section. */
  onSetAsCommander?: (entry: DeckEntry) => void;
  /** Eligibility predicate paired with `onSetAsCommander`. The row consults it
   *  per-entry so the parent doesn't have to fan out card-data lookups. */
  isCommanderEligible?: (name: string) => boolean;
  /** When defined and the card is companion-eligible for the current deck and
   *  format, renders a button that promotes one copy into the dedicated
   *  companion slot (CR 702.139a). Shown in both main and sideboard sections. */
  onSetAsCompanion?: (entry: DeckEntry, section: "main" | "sideboard") => void;
  /** Engine-derived eligibility predicate paired with `onSetAsCompanion`. */
  isCompanionEligible?: (name: string, section: "main" | "sideboard") => boolean;
  /** "compact" (default) keeps the row controls hover-revealed. "comfortable"
   *  makes them always-visible and touch-sized, which is what any surface
   *  reachable on touch needs (hover reveal is invisible there). */
  density?: "comfortable" | "compact";
  /** When provided, the alternate-art (✦) badge becomes a tap target that
   *  opens the printing picker — the touch path for art selection (right-click
   *  context menus don't exist on touch). */
  onOpenArtPicker?: (entry: DeckEntry, section: "main" | "sideboard", launcher: HTMLButtonElement) => void;
  /** Destination name shown on the move button (e.g. "Sideboard",
   *  "Maybeboard", "Main"). When provided, the move control renders as a
   *  labelled "→ {label}" pill so the move target is explicit on touch (where
   *  the title/aria-label tooltip is invisible). When omitted, the control
   *  falls back to a bare directional arrow (used by the BO3 sideboard modal). */
  moveTargetLabel?: string;
}

export function CardEntryRow({
  entry,
  printingLabel,
  section,
  onMove,
  onRemove,
  onIncrement,
  canIncrement,
  onCardHover,
  unsupported,
  onChooseArt,
  onSetAsCommander,
  isCommanderEligible,
  onSetAsCompanion,
  isCompanionEligible,
  density = "compact",
  onOpenArtPicker,
  moveTargetLabel,
}: CardEntryRowProps) {
  const { t } = useTranslation("deck-builder");
  const comfortable = density === "comfortable";
  // Hover-reveal on compact (mouse only); always-visible + larger hit area on
  // comfortable so the controls are usable on touch (~36px on touch, shrinking
  // to the dense hover size on desktop where a pointer is available).
  const controlVisibility = comfortable ? "" : "invisible group-hover:visible";
  const controlSize = comfortable ? "h-9 w-9 text-sm lg:h-7 lg:w-7 lg:text-xs" : "h-5 w-5 text-xs";
  const showCommanderButton =
    section === "main" &&
    !!onSetAsCommander &&
    !!isCommanderEligible &&
    isCommanderEligible(entry.name);
  const showCompanionButton =
    !!onSetAsCompanion &&
    !!isCompanionEligible &&
    isCompanionEligible(entry.name, section);
  // Absent predicate = no known ceiling yet, so don't block a legal add.
  const incrementAllowed = canIncrement?.(entry.name) ?? true;
  const [expanded, setExpanded] = useState(false);
  const { oracleId, scryfallId } = useDeckEntryPrinting(entry);
  const hasAlternates = useHasAlternatePrintings(oracleId);
  const hoverInfo = { name: entry.name, scryfallId, sourcePrinting: entry.sourcePrinting };
  // Same-name rows differ only by printing, so their controls name it too.
  const controlName = printingLabel ? `${entry.name} (${printingLabel})` : entry.name;
  // Labelled "→ {target}" pill when the destination name is known (deck
  // builder); bare directional arrow otherwise (BO3 sideboard modal). The
  // labelled variant widens to fit text, so it overrides the square sizing.
  const moveAriaLabel = moveTargetLabel
    ? t("card.moveToTarget", { name: controlName, target: moveTargetLabel })
    : section === "main"
      ? t("card.moveToSideboard", { name: controlName })
      : t("card.moveToMain", { name: controlName });
  const menuTrigger = useDeckCardMenuTrigger(onChooseArt && ((x, y) => onChooseArt(entry, section, x, y)));
  const moveControlSize = moveTargetLabel
    ? comfortable
      ? "h-9 px-2 text-xs lg:h-7"
      : "h-5 px-1.5 text-[11px]"
    : controlSize;

  return (
    <div data-card-name={entry.name.toLowerCase()}>
      <div
        className="group flex items-center justify-between py-0.5 text-sm"
        {...menuTrigger.handlers}
      >
        {/* Tapping the name previews the card — the touch path (hover above is
            mouse-only). The ✦ / ! badges stopPropagation so they keep their
            own actions. */}
        <span
          className={`${unsupported ? "text-amber-200/80" : "text-gray-300"} ${onCardHover ? "cursor-pointer" : ""}`}
          {...{ [OWNS_TAP_ATTRIBUTE]: "" }}
          onClick={() => { if (!menuTrigger.firedRef.current) onCardHover?.(hoverInfo); }}
          {...mouseHoverPreview(onCardHover, hoverInfo)}
        >
          <span className="mr-1 text-gray-500">{entry.count}x</span>
          {entry.name}
          {printingLabel && <span className="ml-1 whitespace-nowrap text-[10px] text-gray-500">{printingLabel}</span>}
          {unsupported && (
            <UnsupportedExpandButton
              unsupported={unsupported}
              expanded={expanded}
              onToggle={() => setExpanded((v) => !v)}
            />
          )}
          {hasAlternates && (
            onOpenArtPicker ? (
              <button
                type="button"
                onClick={(e) => {
                  e.stopPropagation();
                  onOpenArtPicker(entry, section, e.currentTarget);
                }}
                className="ml-1 inline-flex h-4 w-4 items-center justify-center rounded-sm bg-sky-500/60 text-[9px] leading-none text-sky-100 hover:bg-sky-500/80"
                aria-label={t("card.chooseArtFor", { name: entry.name })}
                title={t("card.alternateArtTap")}
              >
                ✦
              </button>
            ) : (
              <span
                className="ml-1 inline-flex h-3.5 w-3.5 items-center justify-center rounded-sm bg-sky-500/60 text-[9px] leading-none text-sky-100"
                title={t("card.alternateArtRightClick")}
              >
                ✦
              </span>
            )
          )}
        </span>
        <span className="flex items-center">
          {showCommanderButton && (
            <button
              type="button"
              onClick={() => onSetAsCommander?.(entry)}
              className={`${controlVisibility} ml-1 ${controlSize} rounded text-purple-300 hover:bg-purple-900/40`}
              aria-label={t("card.makeCommander", { name: controlName })}
              title={t("card.makeCommanderTitle")}
            >
              ♛
            </button>
          )}
          {showCompanionButton && (
            <button
              type="button"
              onClick={() => onSetAsCompanion?.(entry, section)}
              className={`${controlVisibility} ml-1 ${controlSize} rounded text-blue-300 hover:bg-blue-900/40`}
              aria-label={t("card.makeCompanion", { name: controlName })}
              title={t("card.makeCompanionTitle")}
            >
              ◆
            </button>
          )}
          <button
            type="button"
            onClick={() => onMove(entry, section)}
            className={`${controlVisibility} ml-2 ${moveControlSize} inline-flex items-center justify-center gap-0.5 whitespace-nowrap rounded text-sky-300 hover:bg-sky-900/40`}
            aria-label={moveAriaLabel}
            title={moveAriaLabel}
          >
            {moveTargetLabel ? (
              <>
                <span aria-hidden="true">→</span>
                <span>{moveTargetLabel}</span>
              </>
            ) : section === "main" ? (
              "→"
            ) : (
              "←"
            )}
          </button>
          {onIncrement && (
            <button
              type="button"
              onClick={() => onIncrement(entry, section)}
              disabled={!incrementAllowed}
              className={`${controlVisibility} ml-1 ${controlSize} rounded text-emerald-300 hover:bg-emerald-900/40 disabled:cursor-not-allowed disabled:text-slate-600 disabled:hover:bg-transparent`}
              aria-label={
                incrementAllowed
                  ? t("card.addOne", { name: controlName })
                  : t("card.copyLimit", { name: controlName })
              }
              title={
                incrementAllowed
                  ? t("card.addOne", { name: controlName })
                  : t("card.copyLimit", { name: controlName })
              }
            >
              +
            </button>
          )}
          {onRemove && (
            <button
              type="button"
              onClick={() => onRemove(entry, section)}
              className={`${controlVisibility} ml-1 ${controlSize} rounded text-red-400 hover:bg-red-900/40`}
              aria-label={t("card.removeOne", { name: controlName })}
              title={t("card.removeOne", { name: controlName })}
            >
              -
            </button>
          )}
        </span>
      </div>
      {expanded && unsupported && <UnsupportedReasonPanel unsupported={unsupported} />}
    </div>
  );
}
