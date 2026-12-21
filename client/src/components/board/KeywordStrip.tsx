import { memo, type CSSProperties } from "react";
import { useTranslation } from "react-i18next";

import type { Keyword } from "../../adapter/types";
import { lookupKeywordSource } from "../../viewmodel/attribution";
import { getKeywordDisplayText, getGrantedKeywordFlags, keywordIdentity } from "../../viewmodel/keywordProps";
import { KeywordMarker } from "./KeywordMarker";
import { MarkerDetails } from "./MarkerDetails";
import { KEYWORD_STRIP_GEOMETRY } from "./tapGeometry.ts";
import { KEEP_TAP_SIZE } from "./useFitSeatZoom.ts";

const MARKER_ZOOM = { "--marker-zoom": KEEP_TAP_SIZE.zoom } as const;

interface KeywordStripProps {
  cardName: string;
  /** Engine-ordered, viewer-safe battlefield badges. No client rules filter. */
  keywords: Keyword[];
  baseKeywords: Keyword[];
  faceDown?: boolean;
  /**
   * Granting source's display name per keyword (see `lookupKeywordSource`), built
   * by `buildGrantedKeywordSources` from
   * `state.attribution`. Absent for legacy state or an empty side-table: the
   * granted/printed distinction then stands without a source line.
   */
  sourceByKeyword?: Map<string, string>;
  /**
   * Marker edge length derived from the host card's width. The column uses
   * it as its `font-size`, so inner dimensions can use `em`.
   */
  badgeSize: string;
  availableHeight?: string;
  counted?: boolean;
}

export const KeywordStrip = memo(function KeywordStrip({
  cardName, keywords, baseKeywords, faceDown = false, sourceByKeyword, badgeSize, availableHeight, counted = false,
}: KeywordStripProps) {
  const { t } = useTranslation("game");
  if (keywords.length === 0) return null;
  const granted = getGrantedKeywordFlags(keywords, baseKeywords);
  const baseIdentities = faceDown ? null : new Set(baseKeywords.map(keywordIdentity));
  const items = keywords.map((keyword, index) => ({
    keyword,
    text: getKeywordDisplayText(keyword),
    granted: granted[index],
    printed: !granted[index] && baseIdentities?.has(keywordIdentity(keyword)),
    source: granted[index] ? lookupKeywordSource(sourceByKeyword, keyword, keywords) : undefined,
  }));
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
      className={`flex aspect-square h-full max-w-full items-center justify-center rounded-full border border-slate-300 bg-slate-950 font-bold leading-none text-amber-200${counted ? ` permanent-keyword-overflow-${fitsCells}` : ""}`}
      style={{ fontSize: "clamp(9px, 0.6em, calc(14px * var(--deco-scale, var(--screen-scale))))" }}>
      +{count}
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
          {items.map((item, index) => (
            <li key={index} className="flex min-w-0 items-center gap-3">
              <span className="h-6 w-6 shrink-0 text-base"><KeywordMarker keyword={item.keyword} granted={item.granted} /></span>
              <span className="min-w-0 break-words">
                <span className="block">{item.text}</span>
                {(item.granted || item.printed) && (
                  <span className={item.granted ? "text-amber-300" : "text-slate-400"}>{t(item.granted ? "markers.granted" : "markers.printed")}</span>
                )}
                {item.source && <span className="block text-amber-200">{t("preview.fromSource", { source: item.source })}</span>}
              </span>
            </li>
          ))}
        </ul>
      }
    >
      {shown.map((item, index) => (
        <span key={index} role="img" data-keyword-min-cells={counted ? index + 1 + Number(index + 1 < items.length) : undefined}
          className="block aspect-square h-full max-w-full" aria-label={item.text}>
          <KeywordMarker keyword={item.keyword} granted={item.granted} />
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
