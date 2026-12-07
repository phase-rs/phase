import { Fragment, useRef, useState, useEffect } from "react";
import { useTranslation } from "react-i18next";

import { attackSlidePx } from "../../animation/attackSlide.ts";
import { fitBattlefieldLines } from "./boardSizing.ts";
import { permanentTapAngle } from "./tapGeometry.ts";

import { useIsCompactHeight } from "../../hooks/useIsCompactHeight.ts";
import { usePreferencesStore } from "../../stores/preferencesStore.ts";
import { observeViewportSize, screenScale } from "../../utils/screenScale.ts";
import { useUiStore } from "../../stores/uiStore.ts";
import type { GroupedPermanent } from "../../viewmodel/battlefieldProps";
import { useBoardInteractionState } from "./BoardInteractionContext.tsx";
import { GroupedPermanentDisplay } from "./GroupedPermanent.tsx";
import {
  getGroupRenderMode,
  groupCardScale,
  groupStaggerPx,
  type BattlefieldRowType,
  visibleCardSlotCount,
  visibleCardSlotWidth,
  visibleStaggerCount,
} from "./groupRenderMode.ts";

interface BattlefieldRowProps {
  groups: GroupedPermanent[];
  rowType: BattlefieldRowType;
  className?: string;
  /** Render a thin vertical divider immediately before the group at this index,
   *  keeping two sub-clusters (e.g. enchantments|planeswalkers) on one wrapping
   *  line while visually separating them. Omit for no divider. */
  dividerBeforeIndex?: number;
  /** Creatures only: render at the card size inherited from the parent's CSS
   *  vars and wrap top-down, skipping the measure-based shrink-to-fit. Lets a
   *  scrollable parent present a fixed, readable size and scroll the overflow
   *  (used by the crowded-creature overview) instead of cramming the row. */
  fixedSize?: boolean;
  /** Split multiplayer overview pane: containment beats the desktop legibility
   *  floor. The full-width MIN_CARD_H (80px) forces two wrapped rows past a
   *  third-width pane's short creature band, bleeding cards over the rows
   *  above; a lower floor lets the measure-based fit actually fit. */
  splitOverview?: boolean;
  /** An opponent's row outside a rows viewport (creatures; other in a split
   *  pane): marked `data-opponent-cards` so the action rail's first-run hint
   *  never covers a card in it. */
  opponentCards?: boolean;
}

const ROW_JUSTIFY: Record<string, string> = {
  creatures: "justify-center",
  lands: "justify-start",
  support: "justify-end",
  planeswalkers: "justify-end",
  other: "justify-end",
};

/** Aspect ratios: art crop is 4:3 (w:h), full card is 5:7 (w:h) */
const ART_CROP_AR = 4 / 3;
const FULL_CARD_AR = 5 / 7;

/**
 * Smooth creature scaling fallback (used before ResizeObserver measures container).
 * Starts large when few creatures are present, then shrinks continuously as more
 * are added. Uses inverse-sqrt decay past a threshold.
 */
function getCreatureScale(groupCount: number, display: "art_crop" | "full_card"): number {
  const isArtCrop = display === "art_crop";
  const max = isArtCrop ? 1.25 : 1.12;
  const min = isArtCrop ? 0.78 : 0.72;
  const threshold = 4;

  if (groupCount <= 1) return max;

  // Linear ramp-down from max to 1.0 between 2 and threshold
  if (groupCount <= threshold) {
    const t = (groupCount - 1) / (threshold - 1);
    return max - (max - 1) * t;
  }

  // Inverse-sqrt decay past threshold — continuous, no hard floor
  const excess = groupCount - threshold;
  return Math.max(min, 1 / Math.sqrt(1 + excess * 0.15));
}

export function BattlefieldRow({
  groups,
  rowType,
  className,
  dividerBeforeIndex,
  fixedSize = false,
  splitOverview = false,
  opponentCards = false,
}: BattlefieldRowProps) {
  const { t } = useTranslation("game");
  const battlefieldCardDisplay = usePreferencesStore((s) => s.battlefieldCardDisplay);
  const isCompactHeight = useIsCompactHeight();
  const tapRotation = usePreferencesStore((s) => s.tapRotation);
  const combatMode = useUiStore((s) => s.combatMode);
  const [viewportScale, setViewportScale] = useState(screenScale);
  useEffect(() => observeViewportSize(() => setViewportScale(screenScale())), []);
  const { blockableAttackerIds } = useBoardInteractionState();
  const containerRef = useRef<HTMLDivElement>(null);
  const [containerSize, setContainerSize] = useState<{ width: number; height: number; gutter: number } | null>(null);
  const [expandedGroupIds, setExpandedGroupIds] = useState<Set<number>>(() => new Set());

  // groups.length in deps ensures the observer is set up after the first
  // non-empty render (the early return below means the ref is null when empty).
  const hasGroups = groups.length > 0;
  useEffect(() => {
    // fixedSize inherits its card dimensions from the parent's CSS vars and lets
    // the parent scroll, so the measure-based sizing observer is unnecessary.
    if (rowType !== "creatures" || !hasGroups || fixedSize) return;
    const el = containerRef.current?.parentElement;
    if (!el) return;
    const observer = new ResizeObserver(([entry]) => {
      const css = getComputedStyle(el);
      setContainerSize({
        width: entry.contentRect.width,
        height: entry.contentRect.height,
        gutter: (parseFloat(css.paddingTop) || 0) + (parseFloat(css.paddingBottom) || 0),
      });
    });
    observer.observe(el);
    return () => observer.disconnect();
  }, [rowType, hasGroups, fixedSize]);

  useEffect(() => {
    const currentGroupIds = new Set(groups.map((group) => group.ids[0]));
    setExpandedGroupIds((previous) => {
      let changed = false;
      const next = new Set<number>();
      for (const groupId of previous) {
        if (currentGroupIds.has(groupId)) {
          next.add(groupId);
        } else {
          changed = true;
        }
      }
      return changed ? next : previous;
    });
  }, [groups]);

  if (!hasGroups) return null;

  const isArtCrop = battlefieldCardDisplay === "art_crop";

  // Non-creature rows keep a min-height from CSS vars
  const minH = rowType !== "creatures"
    ? (isArtCrop ? "min-h-[calc(var(--art-crop-h)+8px)]" : "min-h-[calc(var(--card-h)+8px)]")
    : "";

  let rowStyle: React.CSSProperties | undefined;
  /** Minimum readable card height — below this, switch to multi-row wrapping.
   *  Lowered on compact-height (landscape phones) so creatures stay single-row
   *  in the limited vertical space rather than wrapping into a tiny grid.
   *  Split panes drop lower still: `cardHFromHeight` already guarantees the
   *  wrapped rows fit the band, and it's only the up-clamp to this floor that
   *  can break containment — 44px matches the pane's mini-card scale, so the
   *  clamp stops firing for any band tall enough to matter. */
  const MIN_CARD_H = splitOverview ? 44 : isCompactHeight ? 56 : 80;
  /** Maximum creature card height — prevents oversized cards with few creatures */
  const MAX_CARD_H = isCompactHeight ? 90 : Math.round(150 * viewportScale);
  let creatureWrap = false;
  /** Per-group padding that holds a creature's turned and attacking positions. */
  let unitStyles: React.CSSProperties[] | undefined;
  const renderedGroups = groups.map((group) => {
    const manualExpanded = expandedGroupIds.has(group.ids[0]);
    const containsBlockableAttackerDuringBlockers =
      rowType === "creatures"
      && combatMode === "blockers"
      && group.ids.some((id) => blockableAttackerIds.has(id));
    const renderMode = getGroupRenderMode(group, {
      manualExpanded,
      containsBlockableAttackerDuringBlockers,
    });
    return { group, manualExpanded, renderMode };
  });
  const totalVisibleCardSlots = renderedGroups.reduce(
    (total, { group, renderMode }) => total + visibleCardSlotCount(renderMode, group),
    0,
  );
  // Oversized (melded) cards are wider and taller than the row's card size, so
  // the row reserves their extra width and fits their height.
  const totalVisibleSlotWidth = renderedGroups.reduce(
    (total, { group, renderMode }) => total + visibleCardSlotWidth(renderMode, group),
    0,
  );
  const tallestCardScale = Math.max(1, ...renderedGroups.map(({ group }) => groupCardScale(group)));
  const totalVisibleStagger = renderedGroups.reduce(
    (total, { group, renderMode }) => total + visibleStaggerCount(renderMode, group) * groupStaggerPx(rowType),
    0,
  );

  /** The row with room for turned and attacking creatures, or null where the lane
   *  is too short to give that room up. */
  const fitWithAttackRoom = (size: { width: number; height: number; gutter: number }) => {
    const ar = isArtCrop ? ART_CROP_AR : FULL_CARD_AR;
    const angle = permanentTapAngle(false, tapRotation) * Math.PI / 180;
    const advance = attackSlidePx(false);
    // A creature keeps room for its turned footprint while untapped, so
    // tapping it neither resizes the row nor pushes its neighbors.
    const units = renderedGroups.map(({ group, renderMode }, index) => {
      const scale = groupCardScale(group);
      const dx = scale * Math.max(0, ar * Math.cos(angle) + Math.sin(angle) - ar) / 2;
      const dy = scale * Math.max(0, ar * Math.sin(angle) + Math.cos(angle) - 1) / 2;
      return {
        dx,
        dy,
        widthFactor: visibleCardSlotWidth(renderMode, group) * ar + 2 * dx,
        heightFactor: scale + 2 * dy,
        extraWidth: visibleStaggerCount(renderMode, group) * groupStaggerPx(rowType)
          + (visibleCardSlotCount(renderMode, group) - 1) * 4
          + (index === dividerBeforeIndex ? 17 : 0),
        extraHeight: advance,
      };
    });
    // A sparse opponent row never needs a minimum; 44px and 32px are the
    // smallest faces a crowded row shrinks to before it wraps past the lane.
    const floor = Math.min(MAX_CARD_H, opponentCards ? (totalVisibleCardSlots === 1 ? 0 : 32) : 44);
    const { width, height, gutter } = size;
    const fit = fitBattlefieldLines(units, width, height + gutter, MAX_CARD_H, floor, 8, 12);
    if (!fit) return null;
    const cardH = fit.height;
    const gutterUsed = Math.min(gutter, Math.max(advance, fit.paintedHeight - height));
    return {
      wrap: fit.ends.length > 1,
      rowStyle: {
        "--art-crop-w": `${cardH * ART_CROP_AR}px`,
        "--art-crop-h": `${cardH}px`,
        "--card-w": `${cardH * FULL_CARD_AR}px`,
        "--card-h": `${cardH}px`,
        marginTop: opponentCards ? undefined : -gutterUsed,
        marginBottom: opponentCards ? -gutterUsed : undefined,
      } as React.CSSProperties,
      unitStyles: units.map(({ dx, dy }) => ({
        paddingInline: cardH * dx,
        paddingTop: cardH * dy + (opponentCards ? 0 : advance),
        paddingBottom: cardH * dy + (opponentCards ? advance : 0),
      })),
    };
  };
  const reserved = rowType === "creatures" && !fixedSize && !splitOverview && !isCompactHeight
    && containerSize && containerSize.height > 0
    ? fitWithAttackRoom(containerSize)
    : null;

  if (rowType === "creatures" && fixedSize) {
    // Inherit card size from the parent's CSS vars; wrap top-down and let the
    // parent scroll. No rowStyle override.
    creatureWrap = true;
  } else if (reserved) {
    ({ rowStyle, unitStyles } = reserved);
    creatureWrap = reserved.wrap;
  } else if (rowType === "creatures") {
    if (containerSize && containerSize.height + containerSize.gutter > 0) {
      // Measure-based sizing: fill available space
      const { width: cw, gutter } = containerSize;
      const ch = containerSize.height + gutter;
      const gap = 8; // gap-2
      const n = totalVisibleCardSlots;
      const activeAr = isArtCrop ? ART_CROP_AR : FULL_CARD_AR;

      // Try single-row first. Use the *natural* height (dictated by width
      // per group) as the wrap-or-not decision signal — if it's below
      // MIN_CARD_H, cards would shrink illegibly, so wrap to multi-row.
      // Only the rendered height is clamped up to MIN_CARD_H, keeping the
      // decision independent of the clamp.
      const availableForCards = cw - Math.max(0, n - 1) * gap - totalVisibleStagger;
      const widthPerGroup = n > 0 ? availableForCards / totalVisibleSlotWidth : cw;
      const naturalCardH = Math.min(ch / tallestCardScale, widthPerGroup / activeAr, MAX_CARD_H);
      const singleRowCardH = Math.max(MIN_CARD_H, naturalCardH);

      if (naturalCardH >= MIN_CARD_H) {
        // Single row — cards fit at readable size
        rowStyle = {
          "--art-crop-w": `${singleRowCardH * ART_CROP_AR}px`,
          "--art-crop-h": `${singleRowCardH}px`,
          "--card-w": `${singleRowCardH * FULL_CARD_AR}px`,
          "--card-h": `${singleRowCardH}px`,
        } as React.CSSProperties;
      } else {
        // Multi-row wrapping — pick the row count that gives the largest
        // card height. Floors are the same MIN_CARD_H readability threshold
        // used for the single-row decision above; `bestH` is then clamped
        // up to MIN_CARD_H so the render never drops below the legibility
        // floor even under pathological creature counts.
        creatureWrap = true;
        const rowGap = 12; // gap-y-3
        let bestH = MIN_CARD_H;
        for (let rows = 2; rows <= 4; rows++) {
          const cardHFromHeight = (ch - (rows - 1) * rowGap) / rows / tallestCardScale;
          const groupsPerRow = Math.ceil(n / rows);
          const staggerPerRow = totalVisibleStagger / rows; // approximate
          // Conservatively assume every oversized card's extra width lands in one row.
          const slotWidthPerRow = groupsPerRow + (totalVisibleSlotWidth - n);
          const cardW = (cw - (groupsPerRow - 1) * gap - staggerPerRow) / slotWidthPerRow;
          const cardHFromWidth = cardW / activeAr;
          const cardH = Math.max(MIN_CARD_H, Math.min(cardHFromHeight, cardHFromWidth, MAX_CARD_H));
          if (cardH > bestH) {
            bestH = cardH;
          }
        }

        rowStyle = {
          "--art-crop-w": `${bestH * ART_CROP_AR}px`,
          "--art-crop-h": `${bestH}px`,
          "--card-w": `${bestH * FULL_CARD_AR}px`,
          "--card-h": `${bestH}px`,
        } as React.CSSProperties;
      }
    } else {
      // Fallback before measurement
      const creatureScale = getCreatureScale(Math.ceil(totalVisibleSlotWidth), battlefieldCardDisplay);
      rowStyle = {
        "--art-crop-w": `calc(var(--art-crop-base) * var(--card-size-scale) * var(--art-crop-viewport-scale) * ${creatureScale})`,
        "--art-crop-h": `calc(var(--art-crop-base) * var(--card-size-scale) * var(--art-crop-viewport-scale) * ${creatureScale} * 0.75)`,
        "--card-w": `calc(var(--card-base) * var(--card-size-scale) * var(--card-viewport-scale) * ${creatureScale})`,
        "--card-h": `calc(var(--card-base) * var(--card-size-scale) * var(--card-viewport-scale) * ${creatureScale} * 1.4)`,
      } as React.CSSProperties;
    }
  }

  // A lane that kept its gutter but could not afford it hands it back to the row.
  if (rowType === "creatures" && !reserved && containerSize?.gutter) {
    rowStyle = { ...rowStyle, [opponentCards ? "marginBottom" : "marginTop"]: -containerSize.gutter };
  }

  const creatureClass = fixedSize
    ? "flex-wrap items-start content-start"
    : creatureWrap
      ? "flex-wrap items-end content-end"
      : "flex-nowrap items-end";

  // Planeswalkers stay on a single horizontal line — wrapping them stacks
  // vertically and warps the surrounding board rows. Every other non-creature
  // row (lands, support enchantments/artifacts, other) wraps to multiple rows
  // when crowded, shrinking via the column's count-based zoneScale.
  const nonCreatureClass = rowType === "planeswalkers"
    ? "flex-nowrap items-center gap-2"
    : "flex-wrap items-center gap-2";

  return (
    <div
      ref={containerRef}
      data-opponent-cards={opponentCards ? "" : undefined}
      className={`relative flex ${minH} ${rowType === "creatures" ? `${creatureClass} ${creatureWrap ? "gap-x-2 gap-y-3" : "gap-2"}` : nonCreatureClass} ${ROW_JUSTIFY[rowType]} ${className ?? ""}`}
      style={rowStyle}
    >
      {rowType === "creatures" && expandedGroupIds.size > 0 && (
        <button
          type="button"
          className="absolute right-1 top-1 z-50 flex h-7 w-7 items-center justify-center rounded-full bg-black/85 text-white ring-1 ring-white/70 shadow-[0_2px_8px_rgba(0,0,0,0.7)] transition-transform hover:scale-105 hover:bg-slate-800"
          onClick={() => setExpandedGroupIds(new Set())}
          aria-label={t("board.regroupCreatures")}
          title={t("board.regroupCreatures")}
        >
          <span aria-hidden="true" className="flex flex-col items-center gap-0.5">
            <span className="block h-0.5 w-3 rounded bg-current" />
            <span className="block h-0.5 w-2.5 rounded bg-current" />
            <span className="block h-0.5 w-2 rounded bg-current" />
          </span>
        </button>
      )}
      {renderedGroups.map(({ group, renderMode }, index) => (
        <Fragment key={group.ids[0]}>
          {index === dividerBeforeIndex && (
            <div aria-hidden className="mx-1 w-px self-stretch rounded bg-white/15" />
          )}
          {/* Always the same wrapper, so a card is not remounted when the row is first measured. */}
          <div
            data-row-unit={group.ids[0]}
            className={rowType === "creatures" ? "flex items-end" : "contents"}
            style={unitStyles?.[index]}
          >
            <GroupedPermanentDisplay
              group={group}
              rowType={rowType}
              renderMode={renderMode}
              onExpand={() => {
                setExpandedGroupIds((previous) => {
                  const next = new Set(previous);
                  if (next.has(group.ids[0])) {
                    next.delete(group.ids[0]);
                  } else {
                    next.add(group.ids[0]);
                  }
                  return next;
                });
              }}
            />
          </div>
        </Fragment>
      ))}
    </div>
  );
}
