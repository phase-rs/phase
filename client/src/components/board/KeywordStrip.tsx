import { memo, type CSSProperties } from "react";
import { useTranslation } from "react-i18next";
import { useShallow } from "zustand/react/shallow";

import type { DerivedViews, KeywordOriginView, KeywordView, ObjectId } from "../../adapter/types";
import { useGameStore } from "../../stores/gameStore";
import { keywordIdentity } from "../../viewmodel/keywordIdentity";
import { getKeywordDisplayText, getKeywordOriginText } from "../../viewmodel/keywordProps";
import { getKeywordRows } from "../../viewmodel/keywordRows";
import { KeywordMarker, MarkerCircle } from "./KeywordMarker";
import { MarkerDetails } from "./MarkerDetails";
import { KEYWORD_STRIP_GEOMETRY } from "./tapGeometry.ts";
import { KEEP_TAP_SIZE } from "./useFitSeatZoom.ts";

const MARKER_ZOOM = { "--marker-zoom": KEEP_TAP_SIZE.zoom } as const;

interface KeywordStripProps {
  cardName: string;
  keywords: readonly KeywordView[];
  objectId?: ObjectId;
  memberIds?: readonly ObjectId[];
  /**
   * Marker edge length derived from the host card's width. The column uses
   * it as its `font-size`, so inner dimensions can use `em`.
   */
  badgeSize: string;
  availableHeight?: string;
  counted?: boolean;
}

const MIXED_ORIGIN: KeywordOriginView = { kind: "granted" };

function getSharedOrigins(
  rows: readonly KeywordView[],
  objectId: ObjectId,
  memberIds: readonly ObjectId[],
  derived: DerivedViews | undefined,
) {
  const markers = derived?.keyword_markers;
  const index = markers?.[objectId];
  if (index === undefined) return undefined;

  const otherRows: (readonly KeywordView[] | undefined)[] = [];
  for (const id of memberIds) {
    if (markers?.[id] !== index) otherRows.push(getKeywordRows(derived, id));
  }
  if (otherRows.length === 0) return undefined;

  const occurrences = new Map<string, number>();
  return rows.map(({ keyword, origin }) => {
    const key = keywordIdentity(keyword);
    const occurrence = occurrences.get(key) ?? 0;
    occurrences.set(key, occurrence + 1);
    const shared = otherRows.every((list) => {
      let matches = 0;
      const other = list?.find((row) => keywordIdentity(row.keyword) === key && matches++ === occurrence)?.origin;
      return other !== undefined && other.kind === origin.kind
        && (origin.kind !== "granted" || (other.kind === "granted" && other.source_name === origin.source_name));
    });
    return shared ? origin : MIXED_ORIGIN;
  });
}

export const KeywordStrip = memo(function KeywordStrip({
  cardName, keywords, objectId, memberIds, badgeSize, availableHeight, counted = false,
}: KeywordStripProps) {
  const { t } = useTranslation("game");
  const sharedOrigins = useGameStore(useShallow((s) => objectId !== undefined && memberIds && memberIds.length > 1
    ? getSharedOrigins(keywords, objectId, memberIds, s.gameState?.derived)
    : undefined));
  if (keywords.length === 0) return null;
  const items = keywords.map(({ keyword, origin: singleOrigin }, index) => {
    const origin = sharedOrigins?.[index] ?? singleOrigin;
    return { keyword, origin, text: getKeywordDisplayText(keyword), diamond: origin.kind !== "printed" };
  });
  // Design A's three-cell budget includes overflow: 2 glyphs + N, or 3 glyphs.
  const { top, leftOverlap, gapPx, maxCells, maxHeight } = KEYWORD_STRIP_GEOMETRY;
  const shown = items.length > maxCells ? items.slice(0, maxCells - 1) : items;
  const hidden = items.length - shown.length;
  const cells = shown.length + (hidden > 0 ? 1 : 0);
  const visibleCells = counted ? `min(${cells}, var(--keyword-cell-cap, ${maxCells}))` : cells;
  // Face lengths must pass through the marker's zoom without changing their painted length.
  const countedLeft = "calc(var(--counted-keyword-left, 0px) / var(--marker-zoom))";
  const heightCap = availableHeight ? `calc(${availableHeight} / var(--marker-zoom))` : `${maxHeight * 100}%`;
  const overflow = (count: number, fitsCells: number) => (
    <span data-keyword-overflow={counted ? fitsCells : undefined}
      className={`permanent-keyword-overflow relative flex items-center justify-center font-bold leading-none text-amber-200${counted ? ` permanent-keyword-overflow-${fitsCells}` : ""}`}
      style={{ "--keyword-overflow-size": `min(100cqw, (100cqh - ${(fitsCells - 1) * gapPx}px) / ${fitsCells})` } as CSSProperties}>
      <svg viewBox="0 0 32 32" className="absolute inset-0 h-full w-full" aria-hidden="true"><MarkerCircle /></svg>
      {/* The three-character ratio leaves room for the corners inside the rim. */}
      <span className="permanent-badge-text relative whitespace-nowrap" style={{ fontSize: count < 10 ? "46cqw" : `calc(36cqw * 3 / ${String(count).length + 1})` }}>
        +{count}
      </span>
    </span>
  );
  const triggerStyle: CSSProperties & Record<`--${string}`, string> = {
    ...(!counted && MARKER_ZOOM),
    zoom: "var(--marker-zoom)",
    fontSize: badgeSize,
    left: counted ? countedLeft : 0,
    "--keyword-overlap-ratio": `${leftOverlap}`,
    "--keyword-top-ratio": `${top}`,
    top: counted ? 0 : `${top * 100}%`,
    transform: "translateX(calc(-100% * var(--keyword-overlap-ratio)))",
    gap: `${gapPx}px`,
    width: counted ? `min(1em, calc(100% - ${countedLeft}))` : "1em",
    height: `min(calc(${visibleCells} * (1em + ${gapPx}px) - ${gapPx}px), ${heightCap}${counted ? ", 100%" : ""})`,
    ...(counted ? { gridAutoRows: "minmax(0, 1fr)" } : { gridTemplateRows: `repeat(${cells}, minmax(0, 1fr))` }),
  };
  const trigger = (
    <MarkerDetails
      kind="keywords"
      cardName={cardName}
      className="permanent-keyword-trigger absolute z-30 grid justify-items-center"
      style={triggerStyle}
      details={
        <ul className="m-0 grid list-none gap-2 p-0">
          {items.map(({ keyword, origin, text, diamond }, index) => {
            const originText = getKeywordOriginText(origin);
            const namedGrant = origin.kind === "granted" && !!origin.source_name;
            return (
              <li key={index} className="flex min-w-0 items-center gap-3">
                <span className="h-6 w-6 shrink-0 text-base"><KeywordMarker keyword={keyword} diamond={diamond} /></span>
                <span className="min-w-0 break-words">
                  <span className="block">{text}</span>
                  {namedGrant && <span className="text-amber-300">{t("markers.granted")}</span>}
                  {originText && <span className={origin.kind === "printed" ? "text-slate-400"
                    : origin.kind === "granted" && !namedGrant ? "text-amber-300" : "block text-amber-200"}>{originText}</span>}
                </span>
              </li>
            );
          })}
        </ul>
      }
    >
      {shown.map((item, index) => (
        <span key={index} role="img" data-keyword-min-cells={counted ? index + 1 + Number(index + 1 < items.length) : undefined}
          className="block aspect-square h-full max-w-full" aria-label={item.text}>
          <KeywordMarker keyword={item.keyword} diamond={item.diamond} />
        </span>
      ))}
      {hidden > 0 && overflow(hidden, 3)}
      {counted && items.length > 2 && overflow(items.length - 1, 2)}
      {counted && items.length > 1 && overflow(items.length, 1)}
    </MarkerDetails>
  );
  return counted ? (
    <div className="counted-keyword-strip" style={{
      ...MARKER_ZOOM,
      fontSize: badgeSize,
      "--keyword-rest-top": `${top * 100}%`,
      "--keyword-top-ratio": `${top}`,
      "--keyword-height-cap": availableHeight ?? `${maxHeight * 100}%`,
      // The wrapper clears the marker's painted lip in face units.
      "--keyword-overlap": `calc(${leftOverlap}em * var(--marker-zoom))`,
    } as CSSProperties}>{trigger}</div>
  ) : trigger;
});
