import { Fragment, useRef, useState, useEffect, useLayoutEffect } from "react";
import { LayoutGroup } from "framer-motion";
import { useTranslation } from "react-i18next";

import { useIsCompactHeight } from "../../hooks/useIsCompactHeight.ts";
import { useIsPhoneScreen } from "../../hooks/useIsPhoneScreen.ts";
import { usePreferencesStore } from "../../stores/preferencesStore.ts";
import { decorationScale, observeViewportSize, screenScale } from "../../utils/screenScale.ts";
import { useUiStore } from "../../stores/uiStore.ts";
import type { GroupedPermanent } from "../../viewmodel/battlefieldProps";
import { useBoardInteractionState } from "./BoardInteractionContext.tsx";
import { GroupedPermanentDisplay } from "./GroupedPermanent.tsx";
import { ART_CROP_AR, CREATURE_ROW_GAP_PX, FULL_CARD_AR, MINI_CARD_H, RAIL_CARD_H, railLineCapacity, ROW_GAP_PX, TOUCH_PX } from "./boardSizing.ts";
import { permanentTapAngle, tapInlineOvershootCss, tapRestOverhang, tapRestSpill, tapRestOverhangCss, tapRestOverhangFixedPx, tapSpillCss } from "./tapGeometry.ts";
import { useTiltClearance } from "./useTiltClearance.ts";
import { InstantMovesContext, TapRoomContext, useHeldTapIds } from "./useTiltHold.ts";
import { useGameStore } from "../../stores/gameStore.ts";
import { KEEP_TAP_SIZE } from "./useFitSeatZoom.ts";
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
  /** Reserve the tilt's top and bottom overhang in the row while something in it is tapped. Rows painted inside the opponent's fitted
   *  paint rows already carry that clearance on the wrapper (it also covers the tap spring), so they pass false. */
  reserveBlock?: boolean;
  /** An opponent's row outside a rows viewport (creatures; other in a split
   *  pane): marked `data-opponent-cards` so the action rail's first-run hint
   *  never covers a card in it. */
  opponentCards?: boolean;
}

// "safe" alignment: a row narrower than its content (a narrow split pane) starts at its inline start instead of centring or end-aligning
// the overflow into the negative scroll region, where no scrollbar can reach it.
const ROW_JUSTIFY: Record<string, string> = {
  creatures: "[justify-content:safe_center]",
  lands: "justify-start",
  support: "[justify-content:safe_flex-end]",
  planeswalkers: "[justify-content:safe_flex-end]",
  other: "[justify-content:safe_flex-end]",
};

/** The narrowest a creature row closes its 8px gaps to make room for tapped cards before it shrinks them. */
const TIGHT_GAP_PX = 2;
/** The gap an expanded pile keeps between its own cards (`gap-1`). */
const PILE_GAP_PX = 4;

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
  reserveBlock = true,
  opponentCards = false,
}: BattlefieldRowProps) {
  const { t } = useTranslation("game");
  const battlefieldCardDisplay = usePreferencesStore((s) => s.battlefieldCardDisplay);
  const tapRotation = usePreferencesStore((s) => s.tapRotation);
  const isCompactHeight = useIsCompactHeight();
  const isPhone = useIsPhoneScreen();
  const combatMode = useUiStore((s) => s.combatMode);
  const [viewportScale, setViewportScale] = useState(screenScale);
  useEffect(() => observeViewportSize(() => setViewportScale(screenScale())), []);
  const { blockableAttackerIds } = useBoardInteractionState();
  const gameObjects = useGameStore((s) => s.gameState?.objects);
  const containerRef = useRef<HTMLDivElement>(null);
  const [containerSize, setContainerSize] = useState<{ width: number; height: number; besideRail: boolean } | null>(null);
  const [expandedGroupIds, setExpandedGroupIds] = useState<Set<number>>(() => new Set());

  // groups.length in deps ensures the observer is set up after the first
  // non-empty render (the early return below means the ref is null when empty).
  const hasGroups = groups.length > 0;
  useEffect(() => {
    // fixedSize inherits its card dimensions from the parent's CSS vars and lets
    // the parent scroll, so the measure-based sizing observer is unnecessary.
    if (!hasGroups || fixedSize) return;
    const el = containerRef.current?.parentElement;
    if (!el) return;
    const observer = new ResizeObserver(([entry]) => {
      // Above 1080p, spend the split lane's existing inter-row gap before
      // shrinking a width-bound creature to make room for growing pile rails.
      // Cards are bottom-aligned, so this only uses empty space above the lane.
      const gap = splitOverview && screenScale() > 1 && el.parentElement
        ? Number.parseFloat(getComputedStyle(el.parentElement).rowGap) || 0
        : 0;
      // A fitted seat is zoomed (useFitSeatZoom), which widens its layout in CSS pixels. Size the cards for the unzoomed seat:
      // sizing them for the zoomed one makes them too big at full size, so the seat could never come off the zoom again.
      let zoom = 1;
      for (let node: Element | null = el; node; node = node.parentElement) zoom *= Number(getComputedStyle(node).zoom) || 1;
      setContainerSize({
        width: entry.contentRect.width * zoom,
        height: (entry.contentRect.height + gap) * zoom,
        besideRail: el.closest("[data-rail-padded]") !== null,
      });
    });
    observer.observe(el);
    return () => observer.disconnect();
  }, [rowType, hasGroups, fixedSize, splitOverview]);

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

  // Tapped permanents in this row, held for the untap spring (see useTiltHold).
  const heldIds = useHeldTapIds(groups.flatMap((group) => group.ids.filter((id) => gameObjects?.[id]?.tapped)));

  // Width the row's permanents take for fanned-out attachments (selected, or a choice among them): what each reports, at the
  // decoration scale its margin is laid out at. That scale is written on the fitted row and the root without a render here.
  const [fanPx, setFanPx] = useState(0);
  useLayoutEffect(() => {
    const row = containerRef.current;
    if (!row) return;
    const read = () => {
      const reserved = Array.from(row.querySelectorAll<HTMLElement>("[data-fan-reserve]"), (card) => Number(card.dataset.fanReserve)).reduce((sum, px) => sum + px, 0);
      setFanPx(reserved > 0 ? reserved * decorationScale(row) : 0);
    };
    read();
    const observer = new MutationObserver(read);
    observer.observe(row, { subtree: true, childList: true, attributes: true, attributeFilter: ["data-fan-reserve"] });
    for (const scaled of [row.closest("[data-opponent-paint-row]"), document.documentElement]) {
      if (scaled) observer.observe(scaled, { attributes: true, attributeFilter: ["style"] });
    }
    return () => observer.disconnect();
  }, [hasGroups]);

  // A row of lands, support or planeswalkers, and a fixed-size creature grid, has room for tapping when every slot's tilt fits
  // beside its siblings at the size it is drawn. (The measured creature row answers this in its size solve below.)
  const [lineHasRoom, setLineHasRoom] = useState(false);
  // The gap a fixed-size grid without that room closes to while something is tapped; null keeps its own.
  const [tapGapPx, setTapGapPx] = useState<number | null>(TIGHT_GAP_PX);
  // Drawn as wide as the room one side of a tapped card takes.
  const tiltProbeRef = useRef<HTMLSpanElement>(null);
  const lineRef = useRef({ slots: 0, extraPx: 0, pileGaps: 0, items: [] as { cards: number; tapped: number }[], angle: 0, artCrop: false, uniform: false });
  useLayoutEffect(() => {
    const row = containerRef.current;
    const parent = row?.parentElement;
    const face = row?.querySelector<HTMLElement>("[data-permanent-card]");
    if ((rowType === "creatures" && !fixedSize) || !row || !parent || !face || face.offsetWidth === 0) return;
    const { slots, extraPx, pileGaps, items, angle, artCrop, uniform } = lineRef.current;
    // The computed size keeps its fraction; offsetWidth and offsetHeight round, and a long line adds the roundings up.
    const faceCss = getComputedStyle(face);
    const faceWidth = parseFloat(faceCss.width) || face.offsetWidth;
    const faceHeight = parseFloat(faceCss.height) || face.offsetHeight;
    const aspect = faceWidth / faceHeight;
    // The probe is drawn for a card of the row's own size. A melded one is larger, so its room is worked out from its box.
    const drawn = uniform && tiltProbeRef.current ? parseFloat(getComputedStyle(tiltProbeRef.current).width) : NaN;
    const perSide = Number.isNaN(drawn) ? tapRestOverhang(aspect, angle).inline * faceHeight + tapRestOverhangFixedPx(artCrop, aspect, angle) : drawn;
    const css = getComputedStyle(parent);
    // Only siblings on the same line take width from the row; in a column parent the others sit above or below it.
    const beside = (child: Element): child is HTMLElement => child !== row && child instanceof HTMLElement && getComputedStyle(child).position !== "absolute"
      && child.offsetTop < row.offsetTop + row.offsetHeight && child.offsetTop + child.offsetHeight > row.offsetTop;
    const available = Array.from(parent.children).filter(beside).reduce(
      (width, child) => width - child.offsetWidth,
      parent.clientWidth - parseFloat(css.paddingLeft || "0") - parseFloat(css.paddingRight || "0"),
    );
    const slot = faceWidth + 2 * perSide;
    // An open pile spaces its own cards more closely than the row spaces the rest.
    // Both gaps are in rem.
    const rem = (parseFloat(getComputedStyle(document.documentElement).fontSize) || 16) / 16;
    const rowGap = ROW_GAP_PX * rem;
    const pileGap = PILE_GAP_PX * rem;
    const gaps = Math.max(0, slots - 1 - pileGaps) * rowGap + pileGaps * pileGap;
    // The line each piece (a card, or an open pile, which wraps as one piece) lands on, with the room of every tilt or only of the
    // tapped cards'. A piece wider than the row wraps inside itself, which this packing cannot place: no answer then.
    const widths = (tilts: "none" | "tapped" | "all") =>
      items.map(({ cards, tapped }) => cards * faceWidth + { none: 0, tapped, all: cards }[tilts] * 2 * perSide + (cards - 1) * pileGap);
    // The width the pieces wrap in, with its fraction (the parent's client width is rounded).
    const rowCss = getComputedStyle(row);
    const inner = parseFloat(rowCss.width) - (parseFloat(rowCss.paddingLeft) || 0) - (parseFloat(rowCss.paddingRight) || 0);
    const room = inner > 0 ? inner + 0.01 : available - 0.5;
    const linesOf = (wide: number[], gap: number) => {
      const lines: number[][] = [];
      let used = 0;
      for (const width of wide) {
        if (width > room) return null;
        const line = lines.at(-1);
        if (line && used + gap + width <= room) {
          line.push(width);
          used += gap + width;
        } else {
          lines.push([width]);
          used = width;
        }
      }
      return lines;
    };
    const breaks = (lines: number[][] | null) => lines?.map((line) => line.length).join();
    const upright = fixedSize === true && uniform && fanPx === 0 ? linesOf(widths("none"), rowGap) : null;
    // A grid of equal faces that wraps anyway has room if keeping every tilt's room leaves every piece on the line it was on.
    const wrappedRoom = upright !== null && upright.length > 1 && breaks(linesOf(widths("all"), rowGap)) === breaks(upright);
    // Without it, the gaps close by the least that keeps every piece on its line (the widest gap at which each of those lines still
    // holds its pieces), and all the way if none does.
    let gap: number | null = TIGHT_GAP_PX;
    if (upright !== null) {
      const tapped = widths("tapped");
      let widest = rowGap;
      let at = 0;
      for (const { length } of upright) {
        const line = tapped.slice(at, at += length);
        if (length > 1) widest = Math.min(widest, (room - line.reduce((sum, width) => sum + width, 0)) / (length - 1));
      }
      // Rounded down, so the sum never passes the room by a rounding.
      if (widest < rowGap) widest = Math.floor(widest * 100) / 100;
      if (widest >= TIGHT_GAP_PX && breaks(linesOf(tapped, widest)) === breaks(upright)) gap = widest === rowGap ? null : widest;
    }
    setTapGapPx(gap);
    const lineWidth = slots * slot + gaps + extraPx + fanPx;
    // fit-content alone drops the outside tilt margins when support loses
    // its half of a rail-padded row. Keep the original pitch if it fits.
    if (rowType === "support") row.style.setProperty("--support-line-width", `${Math.ceil(lineWidth)}px`);
    setLineHasRoom(wrappedRoom || lineWidth <= available);
  });

  const tapAngleNow = permanentTapAngle(isCompactHeight, tapRotation);
  // A quarter turn reserves its own height, so classic taps never need the nudge.
  // A fixed-size row sits in a scrollport, where moving it only pushes its cards out of view. A phone's scrollport is shorter than a
  // card, so there it still moves to keep the two sides' tilts apart.
  useTiltClearance(containerRef, rowType === "creatures" && tapAngleNow <= 45 && (!fixedSize || isPhone), !isPhone);

  if (!hasGroups) return null;

  const isArtCrop = battlefieldCardDisplay === "art_crop";
  const overhang = tapRestOverhang(isArtCrop ? ART_CROP_AR : FULL_CARD_AR, tapAngleNow);
  // Per side, in px, independent of the card height (the full-card line gap).
  const overhangFixedPx = tapRestOverhangFixedPx(isArtCrop, isArtCrop ? ART_CROP_AR : FULL_CARD_AR, tapAngleNow);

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
   *  clamp stops firing for any band tall enough to matter. The floor is
   *  taken in the same coordinate scale as the pane's cards, so a larger
   *  viewport does not switch a wrapped board back to one tiny row. */
  const MIN_CARD_H = splitOverview ? MINI_CARD_H * viewportScale : isCompactHeight ? 56 : 80;
  /** Maximum creature card height — prevents oversized cards with few creatures */
  const MAX_CARD_H = isCompactHeight ? 90 : Math.round(150 * viewportScale);
  let creatureWrap = false;
  let railTargets = false;
  let creatureScrolls: { maxHeight: number } | null = null;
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
  // Tilted (tapped) cards paint past their layout box, so a tapped card's own slot grows by that overhang (PermanentCard); an untapped
  // row is laid out exactly as before. The creature size solve below counts those slots.
  // A collapsed or staggered pile tilts as one footprint however many cards it holds, so a group counts no more tapped cards than
  // it has slots. `tappedFaces` counts them (the reserve's fixed pixels), `tappedSlots` weighs each by its card scale (a melded card
  // tilts its whole oversized face).
  const held = new Set(heldIds);
  const tappedGroups = renderedGroups.map(({ group, renderMode }) => ({
    scale: groupCardScale(group),
    faces: Math.min(group.ids.filter((id) => held.has(id)).length, visibleCardSlotCount(renderMode, group)),
  }));
  const tappedFaces = tappedGroups.reduce((total, { faces }) => total + faces, 0);
  const tappedSlots = tappedGroups.reduce((total, { faces, scale }) => total + faces * scale, 0);
  // The largest card that is itself tapped: an untapped oversized card needs no tilt room because something else is tapped.
  const tiltedCardScale = Math.max(1, ...tappedGroups.filter(({ faces }) => faces > 0).map(({ scale }) => scale));
  const anyTapped = tappedSlots > 0;
  // Oversized (melded) cards are wider and taller than the row's card size, so
  // the row reserves their extra width and fits their height.
  const totalVisibleSlotWidth = renderedGroups.reduce(
    (total, { group, renderMode }) => total + visibleCardSlotWidth(renderMode, group),
    0,
  );
  const tallestCardScale = Math.max(1, ...renderedGroups.map(({ group }) => groupCardScale(group)));
  // Height the size solve keeps above and below for a tilt, per unit of card height: a quarter turn's, or a melded card's small one.
  const needsTiltRoom = tiltedCardScale > 1 || fanPx > 0;
  const restSpill = tapRestSpill(isArtCrop ? ART_CROP_AR : FULL_CARD_AR, tapAngleNow);
  const blockPerHeight = needsTiltRoom && tapAngleNow <= 45 ? restSpill : overhang.block;
  // How far a small tilt paints above (and below) its box, per unit of card height, when no room is reserved for it.
  const spillPerHeight = anyTapped && tapAngleNow <= 45 ? restSpill : 0;
  // A small tilt paints that far past a card's box, and a creature row's cards sit against the seat's edge on the line between the
  // seats: the row reserves it on that side before any card taps, so a turned corner stays on its own side. (A crowded row can
  // still tighten its gaps or shrink cards when a tap adds inline overhang.)
  const lineSpillPerHeight = rowType === "creatures" && !fixedSize && tapAngleNow > 0 && tapAngleNow <= 45 ? restSpill * tallestCardScale : 0;
  // How many tilts can reach into one gap between wrapped lines: one tapped card has nothing tilting back at it.
  const facingTilts = Math.min(2, tappedFaces);
  const totalVisibleStagger = renderedGroups.reduce(
    (total, { group, renderMode }) => total + visibleStaggerCount(renderMode, group) * groupStaggerPx(rowType),
    0,
  );

  // The divider between two kinds in one row is 1px, with 4px margins and one more gap.
  const dividerPx = dividerBeforeIndex != null && dividerBeforeIndex > 0 && dividerBeforeIndex < groups.length ? 9 + ROW_GAP_PX : 0;
  const openPileGaps = renderedGroups.reduce((sum, { group, renderMode }) => sum + (renderMode === "expanded" ? group.ids.length - 1 : 0), 0);
  lineRef.current = {
    slots: totalVisibleCardSlots, extraPx: totalVisibleStagger + dividerPx, pileGaps: openPileGaps, angle: tapAngleNow, artCrop: isArtCrop,
    items: renderedGroups.map(({ group, renderMode }, i) => ({ cards: visibleCardSlotCount(renderMode, group), tapped: tappedGroups[i].faces })),
    uniform: totalVisibleStagger + dividerPx === 0 && totalVisibleSlotWidth === totalVisibleCardSlots,
  };
  let tapRoom = (rowType !== "creatures" || fixedSize === true) && lineHasRoom;

  if (rowType === "creatures" && fixedSize) {
    // Inherit card size from the parent's CSS vars; wrap top-down and let the
    // parent scroll. A small tilt's room comes out of the gaps, so tapping does
    // not move a card to another line; a quarter turn keeps them.
    creatureWrap = true;
    // A single fitting line, or a wrapped grid of uniform faces, with room for
    // every tilt keeps its gaps, so a tap moves no card. An expanded pile wraps
    // as one piece, which the wrapped-room check packs like any other.
    if (anyTapped && !tapRoom && tapAngleNow <= 45 && tapGapPx !== null) rowStyle = { columnGap: `${tapGapPx}px` };
  } else if (rowType === "creatures") {
    if (containerSize && containerSize.height > 0) {
      // Measure-based sizing: fill available space
      const { width: cw, height: ch } = containerSize;
      const gap = ROW_GAP_PX;
      // A tapped card's room comes out of the gaps first: cards shrink only once the gaps are down to TIGHT_GAP_PX.
      const closesGaps = anyTapped;
      const tapGap = closesGaps ? TIGHT_GAP_PX : gap;
      const n = totalVisibleCardSlots;
      // An expanded pile spaces its own cards (GroupedPermanent, gap-1): those gaps are fixed, the rest are the row's to close.
      const pileGaps = openPileGaps;
      const rowGaps = Math.max(0, n - 1 - pileGaps);
      // Half a pixel spare when a pile is open, so rounding never wraps its last card.
      const pilePx = pileGaps > 0 ? pileGaps * PILE_GAP_PX + 0.5 : 0;
      const activeAr = isArtCrop ? ART_CROP_AR : FULL_CARD_AR;

      // Try single-row first. Use the *natural* height (dictated by width
      // per group) as the wrap-or-not decision signal — if it's below
      // MIN_CARD_H, cards would shrink illegibly, so wrap to multi-row.
      // Only the rendered height is clamped up to MIN_CARD_H, keeping the
      // decision independent of the clamp.
      // Overhang reserve: (n - 1) gaps and both row edges each add `overhang.inline` per unit card height; top and bottom add `overhang.block`.
      const availableForCards = cw - rowGaps * tapGap - pilePx - totalVisibleStagger - 2 * tappedFaces * overhangFixedPx - fanPx;
      const slotsPerHeight = totalVisibleSlotWidth * activeAr + 2 * tappedSlots * overhang.inline;
      // Never larger than the same row untapped: tapping must not grow cards out of the gaps it closed.
      const untappedFromWidth = (cw - rowGaps * gap - pilePx - totalVisibleStagger - fanPx) / (totalVisibleSlotWidth * activeAr);
      const heightFromWidth = n > 0 ? Math.min(availableForCards / slotsPerHeight, untappedFromWidth) : cw;
      // A melded card (tallestCardScale > 1) tilts its whole oversized face, so its block overhang scales with it.
      const blockSolve = anyTapped ? blockPerHeight * tiltedCardScale : 0;
      const naturalCardH = Math.min(ch / (tallestCardScale + 2 * blockSolve + lineSpillPerHeight), heightFromWidth, MAX_CARD_H);
      const singleRowCardH = Math.max(MIN_CARD_H, naturalCardH);

      if (naturalCardH >= MIN_CARD_H) {
        // Single row — cards fit at readable size
        // Room for every card's tilt at the size the untapped row takes: judged without the tapped state, so tapping never flips it.
        const restingH = Math.max(MIN_CARD_H, Math.min(ch / (tallestCardScale + lineSpillPerHeight), untappedFromWidth, MAX_CARD_H));
        tapRoom = n > 0 && restingH * totalVisibleSlotWidth * (activeAr + 2 * overhang.inline) + 2 * n * overhangFixedPx
          + rowGaps * gap + pilePx + totalVisibleStagger + fanPx <= cw;
        const spare = cw - totalVisibleStagger - fanPx - 2 * tappedFaces * overhangFixedPx - singleRowCardH * slotsPerHeight;
        rowStyle = {
          ...(closesGaps && !tapRoom && rowGaps > 0 ? { columnGap: `${Math.max(TIGHT_GAP_PX, Math.min(gap, (spare - pilePx) / rowGaps))}px` } : {}),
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
        const rowGap = CREATURE_ROW_GAP_PX;
        // Wrapped rows may not spill into the rows beside them, so they shrink past the readability floor when that is what fits
        // them (never past the split pane's mini-card height).
        // Beside the rail they go below that only while a line of them leaves each its own touch target; past that the row
        // keeps the floor and scrolls.
        // A focused opponent also has to clear the rows above its attackers.
        // Keep the viewer's normal wrapped ranks away from the rail.
        const railLine = (containerSize.besideRail || (isPhone && opponentCards && !splitOverview)) &&
          pileGaps === 0 && n <= railLineCapacity(cw, activeAr);
        const wrapFloor = Math.min(MIN_CARD_H, railLine ? RAIL_CARD_H : MINI_CARD_H);
        let bestH = wrapFloor;
        let bestRows = 4;
        let bestGap = gap;
        // One line is a candidate too: below the readability floor it can still be the largest size that fits.
        for (let rows = 1; rows <= 4; rows++) {
          // Lines of tapped cards also keep the tilt's reach between them (see the row's `rowGap`).
          const cardHFromHeight = Math.min(
            (ch - (rows - 1) * rowGap) / (rows * tallestCardScale + lineSpillPerHeight + (anyTapped ? 2 * rows * blockPerHeight * tiltedCardScale : 0)),
            ch / (tallestCardScale * rows + lineSpillPerHeight + (rows - 1) * facingTilts * spillPerHeight * tiltedCardScale),
          );
          const groupsPerRow = Math.ceil(n / rows);
          const staggerPerRow = totalVisibleStagger / rows; // approximate
          // Conservatively assume every oversized card's extra width lands in one row.
          const slotWidthPerRow = groupsPerRow + (totalVisibleSlotWidth - n);
          // Conservatively assume the tapped cards, oversized ones included, land in one line.
          const facesInLine = Math.min(tappedFaces, groupsPerRow);
          const slotsInLine = facesInLine + (tappedSlots - tappedFaces);
          const lineSlotsPerHeight = slotWidthPerRow * activeAr + 2 * slotsInLine * overhang.inline;
          const lineRoom = cw - staggerPerRow - fanPx - 2 * facesInLine * overhangFixedPx;
          // An open pile's own gaps stay 4px when the row's close; assume they all land in one line.
          const pileInLine = Math.min(pileGaps, Math.max(0, groupsPerRow - 1));
          const freeGaps = Math.max(0, groupsPerRow - 1 - pileInLine);
          const pileInLinePx = pileInLine * Math.max(PILE_GAP_PX, tapGap);
          const cardHFromWidth = Math.min(
            (lineRoom - freeGaps * tapGap - pileInLinePx) / lineSlotsPerHeight,
            (cw - (groupsPerRow - 1) * gap - staggerPerRow - fanPx) / (slotWidthPerRow * activeAr),
          );
          const cardH = Math.max(wrapFloor, Math.min(cardHFromHeight, cardHFromWidth, MAX_CARD_H));
          if (cardH > bestH) {
            bestH = cardH;
            bestRows = rows;
            // Half a pixel spare, so rounding never pushes a line's last card onto the next one.
            bestGap = freeGaps > 0 ? Math.max(TIGHT_GAP_PX, Math.min(gap, (lineRoom - 0.5 - pileInLine * PILE_GAP_PX - cardH * lineSlotsPerHeight) / freeGaps)) : gap;
          }
        }
        // Under a finger's width, cards are spaced a target apart, so the line's size is solved with that pitch. Where that
        // cannot be done (tapped cards take the room), they keep the floor and scroll. An open pile's inner cards are never
        // that small.
        let touchGap: number | null = null;
        // Taking the floor, the cards are wider than the lines were counted for: the row then always gets its scrollport, so
        // however they wrap they stay inside the band.
        let tookFloor = false;
        if (railLine && bestH < MINI_CARD_H) {
          // Cards sit a target apart, or the row's gap apart where that is wider: the line must hold both.
          const room = cw - totalVisibleStagger - fanPx - 2 * tappedFaces * overhangFixedPx;
          // The pitch is set by the smallest face; an oversized card (a melded one) adds its own width.
          const spaced = Math.min(
            (room - (n - 1) * TOUCH_PX) / ((totalVisibleSlotWidth - (n - 1)) * activeAr + 2 * tappedSlots * overhang.inline),
            (room - (n - 1) * gap) / (totalVisibleSlotWidth * activeAr + 2 * tappedSlots * overhang.inline),
          );
          if (spaced >= RAIL_CARD_H) {
            bestH = Math.min(bestH, spaced);
            bestRows = 1;
            touchGap = Math.max(gap, TOUCH_PX - bestH * activeAr);
          } else {
            bestH = MINI_CARD_H;
            tookFloor = true;
          }
        }
        railTargets = touchGap !== null;

        // Below the legibility floor the wrapped rows no longer fit the band. Never let them spill into the row beside them: cap
        // the row at the band and scroll it (the opponent's rows scroll the same way). Only a row that really overflows gets a
        // scrollport, so hover lifts, lunges and badges of an ordinary row are never clipped.
        const facesHeight = (bestRows * tallestCardScale + lineSpillPerHeight) * bestH + (bestRows - 1) * Math.max(rowGap, facingTilts * spillPerHeight * tiltedCardScale * bestH) + (anyTapped ? 2 * bestRows * blockPerHeight * tiltedCardScale * bestH : 0);
        // A split pane of closed piles never scrolls, as a scrolled pile is a whole pile out of sight: its lines may use the empty
        // room around the band, and the seat is zoomed only if they reach other cards (useFitSeatZoom). A pile the player has opened
        // can hold more cards than any zoom fits, so that pane scrolls and every member stays reachable.
        const staysOpen = splitOverview && !isPhone && !renderedGroups.some(({ renderMode }) => renderMode === "expanded");
        if (!staysOpen && (tookFloor || facesHeight > ch + 0.5)) creatureScrolls = { maxHeight: ch };

        rowStyle = {
          ...(touchGap !== null ? { columnGap: `${touchGap}px` } : closesGaps ? { columnGap: `${bestGap}px` } : {}),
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

  // Where the line side holds its own padding, the block padding is written per side: a `paddingBlock` added when a card taps would
  // override the padding already there, as only the newly added property is rewritten.
  const blockPadding = (value: string) => (lineSpillPerHeight > 0 ? { paddingTop: value, paddingBottom: value } : { paddingBlock: value });

  const creatureClass = fixedSize
    ? "flex-wrap items-start content-start"
    : creatureWrap
      ? (creatureScrolls ? "flex-wrap items-end content-start" : "flex-wrap items-end content-end")
      : "flex-nowrap items-end";

  // Planeswalkers stay on a single horizontal line — wrapping them stacks
  // vertically and warps the surrounding board rows. Every other non-creature
  // row (lands, support enchantments/artifacts, other) wraps to multiple rows
  // when crowded, shrinking via the column's count-based zoneScale.
  const nonCreatureClass = rowType === "planeswalkers"
    ? "flex-nowrap items-center gap-2"
    : "flex-wrap items-center gap-2";

  return (
    <TapRoomContext.Provider value={tapRoom}>
    <div
      ref={containerRef}
      data-battlefield-row={rowType}
      data-card-swing-clip={creatureScrolls ? "" : undefined}
      data-rail-targets={railTargets ? "" : undefined}
      data-expanded-groups={expandedGroupIds.size || undefined}
      data-opponent-cards={opponentCards ? "" : undefined}
      className={`relative flex ${minH} ${rowType === "creatures" ? `${creatureClass} ${creatureWrap ? "gap-x-2 gap-y-3" : "gap-2"}` : nonCreatureClass} ${ROW_JUSTIFY[rowType]} ${className ?? ""}`}
      style={{
        ...rowStyle,
        // The tilt's top and bottom overhang, once per row and only while something in it is tapped.
        ...(anyTapped && reserveBlock ? (() => {
          const block = tapRestOverhangCss(isArtCrop ? "--art-crop" : "--card", permanentTapAngle(isCompactHeight, tapRotation), tiltedCardScale).block;
          // The spring's sideways overshoot at the row's two edges: the row box grows by it into the space around it (padding
          // cancelled by a negative margin), so the width the cards lay out in does not change.
          const edge = tapInlineOvershootCss(isArtCrop ? "--art-crop" : "--card", permanentTapAngle(isCompactHeight, tapRotation));
          return {
            paddingInline: edge,
            marginInline: `calc(-1 * ${edge})`,
            ...(className?.includes("w-full") ? { width: `calc(100% + 2 * ${edge})` } : {}),
            ...blockPadding(block) };
        })() : {}),
        // The line side of the row keeps a small tilt's reach free (see lineSpillPerHeight): the bottom for an opponent, whose
        // creatures sit against the line below them, the top for the viewer.
        ...(lineSpillPerHeight > 0
          ? { [opponentCards ? "paddingBottom" : "paddingTop"]: tapSpillCss(isArtCrop ? "--art-crop" : "--card", tapAngleNow, tallestCardScale) }
          : {}),
        // Wrapped lines keep a quarter turn's whole sweep between them, whether or not the outer padding is this row's.
        ...(anyTapped && tapAngleNow > 45
          ? { rowGap: `calc(${rowType === "creatures" ? "0.75rem" : "0.5rem"} + 2 * ${tapRestOverhangCss(isArtCrop ? "--art-crop" : "--card", tapAngleNow, tiltedCardScale).block})` }
          : {}),
        // Wrapped lines of tapped cards keep the tilt's reach between them, so one line never touches the next.
        ...(anyTapped && tapAngleNow <= 45
          ? { rowGap: `max(${rowType === "creatures" ? "0.75rem" : "0.5rem"}, ${facingTilts} * ${tapSpillCss(isArtCrop ? "--art-crop" : "--card", tapAngleNow, tiltedCardScale)})` }
          : {}),
        ...(creatureScrolls ? { maxHeight: `${creatureScrolls.maxHeight}px`, overflowY: "auto" as const, overscrollBehavior: "contain" as const } : {}),
        // A scrollport (this row's own, or the crowded overview around a fixed-size row) clips what is outside it, so tilted
        // corners get their own room inside it.
        ...(rowType === "creatures" && (creatureScrolls || fixedSize) && anyTapped && tapAngleNow <= 45
          ? { ...blockPadding(tapSpillCss(isArtCrop ? "--art-crop" : "--card", tapAngleNow, tiltedCardScale, "swept")), boxSizing: "border-box" as const }
          // A melded or fanned-out permanent reaches too far to borrow the space above. Only above: the row is bottom-aligned,
          // and room below would lift it into the row above.
          : rowType === "creatures" && needsTiltRoom && anyTapped && tapAngleNow <= 45
            ? { paddingTop: `calc(2 * ${tapSpillCss(isArtCrop ? "--art-crop" : "--card", tapAngleNow, tiltedCardScale)})` }
            : {}),
      }}
    >
      {(rowType !== "creatures" || fixedSize) && (
        <span ref={tiltProbeRef} aria-hidden className="pointer-events-none invisible absolute left-0 top-0 h-0" style={{ width: tapRestOverhangCss(isArtCrop ? "--art-crop" : "--card", tapAngleNow, 1).inline }} />
      )}
      {rowType === "creatures" && expandedGroupIds.size > 0 && (
        <button
          type="button"
          className="absolute right-1 top-1 z-50 flex h-7 w-7 items-center justify-center rounded-full bg-black/85 text-white ring-1 ring-white/70 shadow-[0_2px_8px_rgba(0,0,0,0.7)] transition-transform hover:scale-105 hover:bg-slate-800"
          style={KEEP_TAP_SIZE}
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
      {/* A tap or untap moves a card's neighbours without re-rendering them: measured as one group they all slide together,
          where the tilted card would otherwise slide through a neighbour that had already jumped. */}
      <InstantMovesContext.Provider value={creatureWrap && tapAngleNow > 45}>
      <LayoutGroup>
      {renderedGroups.map(({ group, renderMode }, index) => (
        <Fragment key={group.ids[0]}>
          {index === dividerBeforeIndex && (
            <div aria-hidden className="mx-1 w-px self-stretch rounded bg-white/15" />
          )}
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
        </Fragment>
      ))}
      </LayoutGroup>
      </InstantMovesContext.Provider>
    </div>
    </TapRoomContext.Provider>
  );
}
