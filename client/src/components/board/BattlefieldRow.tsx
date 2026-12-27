import { Fragment, useContext, useRef, useState, useEffect, useLayoutEffect, useMemo, type ReactNode } from "react";
import { LayoutGroup } from "framer-motion";
import { useTranslation } from "react-i18next";

import type { ObjectId } from "../../adapter/types";
import { creatureHeightDemand, fitBattlefieldLines } from "./boardSizing.ts";
import { useIsCompactHeight } from "../../hooks/useIsCompactHeight.ts";
import { useIsPhoneScreen } from "../../hooks/useIsPhoneScreen.ts";
import { DockedRailReserveContext } from "../../hooks/useRailFootprintReserve.ts";
import { usePreferencesStore } from "../../stores/preferencesStore.ts";
import { decorationScale, observeViewportSize, screenScale } from "../../utils/screenScale.ts";
import { useUiStore } from "../../stores/uiStore.ts";
import type { GroupedPermanent } from "../../viewmodel/battlefieldProps";
import { getKeywordRows } from "../../viewmodel/keywordRows.ts";
import { useBoardInteractionState } from "./BoardInteractionContext.tsx";
import { GroupedPermanentDisplay } from "./GroupedPermanent.tsx";
import type { PermanentCount } from "./PermanentCountBadge.tsx";
import { attachmentPeekPx, EXILE_GHOST_OFFSET_PX, exileCountBadgeOffsetPx, PERMANENT_BADGE_OUTSET_PX, permanentTapAngle, permanentTapOvershoot, tapInlineOvershootCss, tapRestOverhang, tapRestSpill, tapRestOverhangCss, tapRestOverhangFixedPx, tapSpillCss, visibleExileGhostCount } from "./tapGeometry.ts";
import { useTiltClearance } from "./useTiltClearance.ts";
import { InstantMovesContext, TapRoomContext, useHeldTapIds } from "./useTiltHold.ts";
import { KEEP_TAP_SIZE, REGROUP_RESERVE_PX } from "./useFitSeatZoom.ts";
import { useGameStore } from "../../stores/gameStore.ts";
import {
  getGroupRenderMode,
  groupCardScale,
  groupStaggerPx,
  type BattlefieldRowType,
  type GroupRenderMode,
  visibleCardSlotCount,
  visibleCardSlotWidth,
  visibleStaggerCount,
} from "./groupRenderMode.ts";
import { fanRoom, keepHeldOutsets, NO_OUTSETS, type Outsets } from "./heldOutsets.ts";

interface BattlefieldRowProps {
  groups: GroupedPermanent[];
  rowType: BattlefieldRowType;
  className?: string;
  /** Render a thin vertical divider immediately before the group at this index,
   *  keeping two sub-clusters (e.g. enchantments|planeswalkers) on one wrapping
   *  line while visually separating them. Omit for no divider. */
  dividerBeforeIndex?: number;
  /** Creatures in a drawer inherit its readable card size and wrap top-down
   * without shrinking to the drawer's scroll viewport. */
  fixedSize?: boolean;
  /** A drawer still shows the group size if combat forces every copy onto the table. */
  showExpandedPileCount?: boolean;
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
  /** Creatures: fit whole painted footprints to the lane, else show one front
   *  card beside the counted pile (`overflow`). */
  fitted?: boolean;
  /** What a fitted row shows instead of a counted pile when no size fits. */
  scrollFallback?: ReactNode;
  overflow?: ReactNode;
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

/** Aspect ratios: art crop is 4:3 (w:h), full card is 5:7 (w:h) */
const ART_CROP_AR = 4 / 3;
/** The split pane's mini-card height. */
const MINI_CARD_H = 44;
/** Floor for creatures on one line in a row narrowed beside the action rail: none may scroll out of sight. */
const RAIL_CARD_H = 24;
/** The narrowest a touch target may be: cards under it take taps across this much (index.css). */
const TOUCH_PX = 44;
/** The narrowest a creature row closes its 8px gaps to make room for tapped cards before it shrinks them. */
const TIGHT_GAP_PX = 2;
/** The gap an expanded pile keeps between its own cards (`gap-1`). */
const PILE_GAP_PX = 4;
/** The row's own gap (Tailwind gap-2). */
const ROW_GAP_PX = 8;
/** The gap between wrapped creature lines (Tailwind gap-y-3). */
const CREATURE_ROW_GAP_PX = 12;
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
  showExpandedPileCount = false,
  splitOverview = false,
  reserveBlock = true,
  opponentCards = false,
  fitted = false,
  scrollFallback,
  overflow,
}: BattlefieldRowProps) {
  const { t } = useTranslation("game");
  const battlefieldCardDisplay = usePreferencesStore((s) => s.battlefieldCardDisplay);
  const usesDockedRailReserve = useContext(DockedRailReserveContext) && !fixedSize;
  const largeCards = usePreferencesStore((s) => usesDockedRailReserve && s.cardSize === "large");
  const showKeywordStrip = usePreferencesStore((s) => usesDockedRailReserve && (s.showKeywordStrip ?? true));
  const tapRotation = usePreferencesStore((s) => s.tapRotation);
  const isCompactHeight = useIsCompactHeight();
  const isPhone = useIsPhoneScreen();
  const combatMode = useUiStore((s) => s.combatMode);
  const [viewportScale, setViewportScale] = useState(screenScale);
  useEffect(() => observeViewportSize(() => setViewportScale(screenScale())), []);
  const { blockableAttackerIds, committedAttackerIds, committedBlockerIds, incomingAttackerCounts } = useBoardInteractionState();
  const selectedAttackers = useUiStore(s => s.selectedAttackers);
  const attackTargetAssignments = useUiStore(s => s.attackTargetAssignments);
  const blockerAssignments = useUiStore(s => s.blockerAssignments);
  const combatParticipants = useMemo(() => new Set([
    ...selectedAttackers, ...committedAttackerIds, ...committedBlockerIds, ...blockerAssignments.keys(), ...incomingAttackerCounts.keys(),
  ]), [selectedAttackers, committedAttackerIds, committedBlockerIds, blockerAssignments, incomingAttackerCounts]);
  const orderedGroups = useMemo(() => {
    if (rowType !== "creatures" || !fixedSize || !combatParticipants.size) return groups;
    return [...groups].sort((a, b) =>
      Number(b.ids.some(id => combatParticipants.has(id))) - Number(a.ids.some(id => combatParticipants.has(id))));
  }, [groups, rowType, fixedSize, combatParticipants]);
  const gameObjects = useGameStore((s) => s.gameState?.objects);
  // CR 506.4c: committed targets come from the engine's live map; an attacker
  // whose planeswalker or battle left combat has no entry and must not fall
  // back to its stale declaration target.
  const derivedAttackTargets = useGameStore((s) => s.gameState?.derived?.attack_targets);
  const derived = useGameStore((s) => usesDockedRailReserve ? s.gameState?.derived : undefined);
  const containerRef = useRef<HTMLDivElement>(null);
  const [containerSize, setContainerSize] = useState<{ width: number; height: number; besideRail: boolean } | null>(null);
  const [expandedGroupIds, setExpandedGroupIds] = useState<Set<number>>(() => new Set());

  // groups.length in deps ensures the observer is set up after the first
  // non-empty render (the early return below means the ref is null when empty).
  const hasGroups = groups.length > 0;
  useEffect(() => {
    // fixedSize inherits its card dimensions from the parent's CSS vars and lets
    // the parent scroll, so the measure-based sizing observer is unnecessary.
    if (!hasGroups || fixedSize || fitted) return;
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
  }, [rowType, hasGroups, fixedSize, splitOverview, fitted]);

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
    setLineHasRoom(wrappedRoom || slots * slot + gaps + extraPx + fanPx <= available);
  });

  const tapAngleNow = permanentTapAngle(isCompactHeight, tapRotation);
  // A quarter turn reserves its own height, so classic taps never need the nudge.
  // A fixed-size row sits in a scrollport, where moving it only pushes its cards out of view. A phone's scrollport is shorter than a
  // card, so there it still moves to keep the two sides' tilts apart.
  useTiltClearance(containerRef, rowType === "creatures" && tapAngleNow <= 45 && (!fixedSize || isPhone), !isPhone);

  const isArtCrop = battlefieldCardDisplay === "art_crop";
  const overhang = tapRestOverhang(isArtCrop ? ART_CROP_AR : FULL_CARD_AR, tapAngleNow);
  // Per side, in px, independent of the card height (the full-card line gap).
  const overhangFixedPx = tapRestOverhangFixedPx(isArtCrop, isArtCrop ? ART_CROP_AR : FULL_CARD_AR, tapAngleNow);

  // Non-creature rows keep a min-height from CSS vars
  const minH = rowType !== "creatures"
    ? (isArtCrop ? "min-h-[calc(var(--art-crop-h)+8px)]" : "min-h-[calc(var(--card-h)+8px)]")
    : "";

  let rowStyle: React.CSSProperties | undefined;
  let columnGap: number | undefined;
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
  const renderedGroups = useMemo(() => orderedGroups.map((group) => {
    const manualExpanded = expandedGroupIds.has(group.ids[0]);
    const containsBlockableAttackerDuringBlockers =
      rowType === "creatures"
      && combatMode === "blockers"
      && group.ids.some((id) => blockableAttackerIds.has(id));
    const attackingIds = group.ids.filter(id => committedAttackerIds.has(id)
      || (combatMode === "attackers" && selectedAttackers.includes(id)));
    const targets = new Set(attackingIds.map(id => {
      const target = committedAttackerIds.has(id)
        ? derivedAttackTargets?.[String(id)]
        : combatMode === "attackers" ? attackTargetAssignments.get(id) : undefined;
      return target ? `${target.type}:${target.data}` : null;
    }));
    // A representative must never carry a nonattacker forward or conceal
    // attackers aimed at different committed or unsubmitted destinations.
    const forcedExpanded = rowType === "creatures" && attackingIds.length > 0
      && (attackingIds.length !== group.ids.length || targets.size > 1);
    const renderMode: GroupRenderMode = forcedExpanded ? "expanded" : getGroupRenderMode(group, {
      manualExpanded,
      containsBlockableAttackerDuringBlockers,
    });
    return { group, manualExpanded, renderMode, forcedExpanded };
  }), [orderedGroups, expandedGroupIds, rowType, combatMode, blockableAttackerIds, committedAttackerIds, selectedAttackers, derivedAttackTargets, attackTargetAssignments]);

  if (!hasGroups) return null;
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

  // Budget the unshrunk line and paint that can escape a slot. The solver's
  // measured ink depends on its fitted faces.
  let railLineWidth: number | undefined;
  let railCardOutset: number | undefined;
  if (usesDockedRailReserve) {
    const aspect = isArtCrop ? ART_CROP_AR : FULL_CARD_AR;
    const cap = MAX_CARD_H * (fitted && largeCards ? 1.25 : 1);
    // The desktop support face can be up to 7rem × 1.4 (full card), before Card Size.
    const faceHeight = rowType === "creatures" ? cap : 160 * viewportScale * (largeCards ? 1.25 : 1);
    const attachmentAspect = isArtCrop && (rowType === "lands" || rowType === "support") ? 1 / 0.85 : aspect;
    const path = new Set<ObjectId>();
    const cardOutset = (id: ObjectId, faceScale: number): number => {
      if (path.has(id)) return 0;
      const attached = gameObjects?.[id]?.attachments;
      const links = derived?.linked_exile_ids?.[id]?.length ?? 0;
      const ghosts = visibleExileGhostCount(links);
      const hasBadge = (attached?.length ?? 0) > 1 || (showKeywordStrip && getKeywordRows(derived, id)?.length);
      // Only the resting peek and count affect the dock. Keep room for the
      // count's bottom offset and ring as well as the ghost's diagonal peek.
      const exileOutset = Math.max(
        Math.SQRT2 * ghosts * EXILE_GHOST_OFFSET_PX,
        links > ghosts ? exileCountBadgeOffsetPx(ghosts) + 2 : 0,
      );
      // Attachments take no slot margin. Bound the composed tap sweep, even
      // while untapped, so their rotation does not change the row's budget.
      const angle = (tapAngleNow + permanentTapOvershoot(tapAngleNow)) * (path.size + 1);
      const tilt = path.size ? faceHeight * faceScale * tapRestOverhang(attachmentAspect, angle).inline
        + tapRestOverhangFixedPx(isArtCrop, attachmentAspect, angle) : 0;
      let reach = tilt + Math.max(exileOutset, hasBadge ? PERMANENT_BADGE_OUTSET_PX : 0) * viewportScale;
      const peek = attached?.[0];
      if (peek != null) {
        // The collapsed stack paints one peek; an inline spread owns its
        // additional width through PermanentCard's fan margin. +N opens a portal.
        path.add(id);
        reach = Math.max(reach, attachmentPeekPx(0) * viewportScale + cardOutset(peek, faceScale));
        path.delete(id);
      }
      return reach;
    };
    let lineOutsets = 0;
    let edgeOutset = 0;
    for (const { group, renderMode } of renderedGroups) {
      let widest = 0;
      let sum = 0;
      for (const id of group.ids) {
        const outset = cardOutset(id, groupCardScale(group));
        widest = Math.max(widest, outset);
        sum += outset;
      }
      edgeOutset = Math.max(edgeOutset, widest);
      lineOutsets += renderMode === "expanded" ? sum : widest;
    }
    railCardOutset = edgeOutset || undefined;
    if (rowType === "creatures") {
      railLineWidth = Math.ceil(
        cap * totalVisibleSlotWidth * (aspect + 2 * overhang.inline)
        + 2 * totalVisibleCardSlots * overhangFixedPx + totalVisibleStagger
        + Math.max(0, totalVisibleCardSlots - 1 - openPileGaps) * ROW_GAP_PX
        + openPileGaps * PILE_GAP_PX + 2 * lineOutsets,
      );
    }
  }

  /** The creature row's card height for a band, and whether its wrapped rows still overflow it. */
  const solveCreatureRow = (cw: number, ch: number, besideRail: boolean) => {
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
    const availableForCards = cw - rowGaps * tapGap - pilePx - totalVisibleStagger - 2 * tappedFaces * overhangFixedPx - fanPx;
    const slotsPerHeight = totalVisibleSlotWidth * activeAr + 2 * tappedSlots * overhang.inline;
    // Never larger than the same row untapped: tapping must not grow cards out of the gaps it closed.
    const untappedFromWidth = (cw - rowGaps * gap - pilePx - totalVisibleStagger - fanPx) / (totalVisibleSlotWidth * activeAr);
    const heightFromWidth = n > 0 ? Math.min(availableForCards / slotsPerHeight, untappedFromWidth) : cw;
    const blockSolve = anyTapped ? blockPerHeight * tiltedCardScale : 0;
    const naturalCardH = Math.min(ch / (tallestCardScale + 2 * blockSolve + lineSpillPerHeight), heightFromWidth, MAX_CARD_H);
    const singleRowCardH = Math.max(MIN_CARD_H, naturalCardH);

    if (naturalCardH >= MIN_CARD_H) {
      // Judge room for every tilt without tapped state, so tapping never flips the reservation.
      const restingH = Math.max(MIN_CARD_H, Math.min(ch / (tallestCardScale + lineSpillPerHeight), untappedFromWidth, MAX_CARD_H));
      const tapRoom = n > 0 && restingH * totalVisibleSlotWidth * (activeAr + 2 * overhang.inline) + 2 * n * overhangFixedPx
        + rowGaps * gap + pilePx + totalVisibleStagger + fanPx <= cw;
      const spare = cw - totalVisibleStagger - fanPx - 2 * tappedFaces * overhangFixedPx - singleRowCardH * slotsPerHeight;
      return {
        height: singleRowCardH, wraps: false, scrolls: false, exact: true, tapRoom, railTargets: false,
        columnGap: closesGaps && !tapRoom && rowGaps > 0 ? Math.max(TIGHT_GAP_PX, Math.min(gap, (spare - pilePx) / rowGaps)) : undefined,
      };
    }

    const rowGap = CREATURE_ROW_GAP_PX;
    // Shrink wrapped rows past the readability floor only as far as the pane's mini-card height.
    // Beside the rail they go below that only while a line of them leaves each its own touch target; past that the row
    // keeps the floor and scrolls.
    const railLine = besideRail && pileGaps === 0 && (n - 1) * TOUCH_PX + RAIL_CARD_H * activeAr <= cw;

    const wrapFloor = Math.min(MIN_CARD_H, railLine ? RAIL_CARD_H : MINI_CARD_H);
    let bestH = wrapFloor;
    let bestRows = 4;
    let bestGap = gap;
    // False while the floor holds the cards above what the band's width or height allows.
    let exact = false;
    for (let rows = 1; rows <= 4; rows++) {
      // Wrapped lines leave one pixel over: a band measured at a fraction of a pixel rounds its cards' faces up, and four wrapped lines that
      // fill it exactly then paint their first line a pixel above it.
      const chFit = rows > 1 ? ch - 1 : ch;
      const cardHFromHeight = Math.min(
        (chFit - (rows - 1) * rowGap) / (rows * tallestCardScale + lineSpillPerHeight + (anyTapped ? 2 * rows * blockPerHeight * tiltedCardScale : 0)),
        chFit / (tallestCardScale * rows + lineSpillPerHeight + (rows - 1) * facingTilts * spillPerHeight * tiltedCardScale),
      );
      const groupsPerRow = Math.ceil(n / rows);
      const staggerPerRow = totalVisibleStagger / rows; // approximate
      // Conservatively assume every oversized card and tapped face lands in one line.
      const slotWidthPerRow = groupsPerRow + (totalVisibleSlotWidth - n);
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
        exact = Math.min(cardHFromHeight, cardHFromWidth) >= wrapFloor;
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
    const facesHeight = (bestRows * tallestCardScale + lineSpillPerHeight) * bestH + (bestRows - 1) * Math.max(rowGap, facingTilts * spillPerHeight * tiltedCardScale * bestH) + (anyTapped ? 2 * bestRows * blockPerHeight * tiltedCardScale * bestH : 0);
    // Closed piles in a desktop split pane borrow the empty room around the band;
    // seat fitting handles real collisions. Phones and opened groups must scroll.
    const staysOpen = splitOverview && !isPhone && !renderedGroups.some(({ renderMode }) => renderMode === "expanded");
    return {
      height: bestH, wraps: true, scrolls: !staysOpen && (tookFloor || facesHeight > ch + 0.5), exact, tapRoom: false,
      railTargets: touchGap !== null,
      columnGap: touchGap ?? (closesGaps ? bestGap : undefined),
    };
  };

  if (rowType === "creatures" && fixedSize) {
    // Inherit card size from the parent's CSS vars; wrap top-down and let the
    // parent scroll. A small tilt's room comes out of the gaps, so tapping does
    // not move a card to another line; a quarter turn keeps them.
    creatureWrap = true;
    // A single fitting line, or a wrapped grid of uniform faces, with room for
    // every tilt keeps its gaps, so a tap moves no card. An expanded pile wraps
    // as one piece, which the wrapped-room check packs like any other.
    if (anyTapped && !tapRoom && tapAngleNow <= 45 && tapGapPx !== null) columnGap = tapGapPx;
  } else if (rowType === "creatures" && !fitted) {
    if (containerSize && containerSize.height > 0) {
      // Measure-based sizing: fill available space
      const solved = solveCreatureRow(containerSize.width, containerSize.height, containerSize.besideRail);
      creatureWrap = solved.wraps;
      railTargets = solved.railTargets;
      tapRoom = solved.tapRoom;
      if (solved.scrolls) creatureScrolls = { maxHeight: containerSize.height };
      columnGap = solved.columnGap;
      rowStyle = {
        "--art-crop-w": `${solved.height * ART_CROP_AR}px`,
        "--art-crop-h": `${solved.height}px`,
        "--card-w": `${solved.height * FULL_CARD_AR}px`,
        "--card-h": `${solved.height}px`,
      } as React.CSSProperties;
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

  // An explicit block-start clearance must not be reset by the tilt's shorthand.
  const blockPadding = (value: string) => (lineSpillPerHeight > 0
    ? { paddingTop: value, paddingBottom: value }
    : { paddingBlock: value });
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

  const toggleGroup = (id: number) => setExpandedGroupIds((previous) => {
    const next = new Set(previous);
    if (next.has(id)) next.delete(id);
    else next.add(id);
    return next;
  });
  // Regroup only closes piles the player can actually close right now; a
  // combat-forced expansion has no manual setting to clear.
  const hasClosableExpandedGroup = renderedGroups.some(({ manualExpanded, forcedExpanded }) => manualExpanded && !forcedExpanded);
  const regroup = rowType === "creatures" && hasClosableExpandedGroup ? (
    <div className="contents [@media(pointer:coarse)]:order-first [@media(pointer:coarse)]:flex [@media(pointer:coarse)]:w-full [@media(pointer:coarse)]:shrink-0 [@media(pointer:coarse)]:justify-end">
      <button type="button"
        className="absolute right-1 top-1 z-50 flex h-7 w-7 items-center justify-center rounded-full bg-black/85 text-white ring-1 ring-white/70 shadow-[0_2px_8px_rgba(0,0,0,0.7)] transition-transform hover:scale-105 hover:bg-slate-800 [@media(pointer:coarse)]:static [@media(pointer:coarse)]:h-[44px] [@media(pointer:coarse)]:w-[44px] [@media(pointer:coarse)]:shrink-0 [@media(pointer:coarse)]:hover:scale-100"
        style={KEEP_TAP_SIZE}
        onClick={() => setExpandedGroupIds(new Set())}
        aria-label={t("board.regroupCreatures")} title={t("board.regroupCreatures")}>
        <span aria-hidden="true" className="flex flex-col items-center gap-0.5">
          <span className="block h-0.5 w-3 rounded bg-current" />
          <span className="block h-0.5 w-2.5 rounded bg-current" />
          <span className="block h-0.5 w-2 rounded bg-current" />
        </span>
      </button>
    </div>
  ) : null;
  if (rowType === "creatures" && fitted && !fixedSize) {
    return <FittedCreatures entries={renderedGroups} splitOverview={splitOverview} opponent={opponentCards} railLineWidth={railLineWidth} railCardOutset={railCardOutset}
      className={className} overflow={overflow} regroup={regroup} onExpand={toggleGroup} heldTapIds={heldIds} combatParticipants={combatParticipants}
      solvePlain={solveCreatureRow} scrollFallback={scrollFallback} lineSpillPerHeight={lineSpillPerHeight} tallestCardScale={tallestCardScale}
      frontEntry={renderedGroups.find(entry => entry.group.ids.some(id => combatParticipants.has(id))) ?? renderedGroups[0]} />;
  }

  return (
    <TapRoomContext.Provider value={tapRoom}>
    <div
      ref={containerRef}
      data-battlefield-row={rowType}
      data-rail-line-width={railLineWidth}
      data-rail-card-outset={railCardOutset}
      data-card-swing-clip={creatureScrolls ? "" : undefined}
      data-rail-targets={railTargets ? "" : undefined}
      data-expanded-groups={expandedGroupIds.size || undefined}
      data-opponent-cards={opponentCards ? "" : undefined}
      className={`relative flex ${minH} ${rowType === "creatures" ? `${creatureClass} ${creatureWrap ? "gap-x-2 gap-y-3" : "gap-2"} ${regroup ? "[@media(pointer:coarse)]:flex-wrap" : ""}` : nonCreatureClass} ${ROW_JUSTIFY[rowType]} ${className ?? ""}`}
      style={{
        ...rowStyle,
        columnGap,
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
          ? (opponentCards
            ? { paddingBottom: tapSpillCss(isArtCrop ? "--art-crop" : "--card", tapAngleNow, tallestCardScale) }
            : { paddingTop: tapSpillCss(isArtCrop ? "--art-crop" : "--card", tapAngleNow, tallestCardScale) })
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
      {regroup}
      {/* A tap or untap moves a card's neighbours without re-rendering them: measured as one group they all slide together,
          where the tilted card would otherwise slide through a neighbour that had already jumped. */}
      <InstantMovesContext.Provider value={creatureWrap && tapAngleNow > 45}>
      <LayoutGroup>
      {renderedGroups.map(({ group, renderMode, manualExpanded, forcedExpanded }, index) => (
        <Fragment key={group.ids[0]}>
          {index === dividerBeforeIndex && <div aria-hidden className="mx-1 w-px self-stretch rounded bg-white/15" />}
          <GroupedPermanentDisplay
            group={group}
            rowType={rowType}
            renderMode={renderMode}
            canCollapse={manualExpanded && !forcedExpanded}
            showExpandedPileCount={showExpandedPileCount}
            onExpand={() => toggleGroup(group.ids[0])}
          />
        </Fragment>
      ))}
      </LayoutGroup>
      </InstantMovesContext.Provider>
    </div>
    </TapRoomContext.Provider>
  );
}

interface RowEntry {
  group: GroupedPermanent;
  renderMode: GroupRenderMode;
  manualExpanded?: boolean;
  forcedExpanded?: boolean;
}

/** Below this face height a card's name bar can no longer be read, so a
 *  crowded lane shows the counted pile instead. */
const MIN_FITTED_FACE_PX = 44;
/** Width the pile's launcher leaves free before its own text has been measured. */
const PILE_BUTTON_PX = 88;

/** How much larger or smaller than its layout a card is painted right now: it grows or shrinks into place when its group opens or
 * closes, and what hangs off it is painted at that size too. */
function paintedScale(card: HTMLElement): { x: number; y: number } {
  const transform = getComputedStyle(card).transform;
  if (!transform || transform === "none") return { x: 1, y: 1 };
  const { a, b, c, d } = new DOMMatrixReadOnly(transform);
  return { x: Math.hypot(a, b) || 1, y: Math.hypot(c, d) || 1 };
}

/** Measure decorations against the faces, independently of combat translation. */
function useGroupOutsets(probe: React.RefObject<HTMLSpanElement | null>, entries: RowEntry[]) {
  const [ink, setInk] = useState<Map<number, Outsets>>(() => new Map());
  // What each group painted the last time nothing was on it, by how it was drawn. The measured map is reset whenever the row
  // changes, so a group under a finger after a regroup would otherwise lose the room its badges need.
  const resting = useRef(new Map<string, Outsets>());
  const modes = useRef(new Map<number, GroupRenderMode>());
  useLayoutEffect(() => {
    const cell = probe.current?.parentElement?.parentElement;
    if (!cell) return;
    // A group still drawn the same way keeps its room until it is measured again: without it, a board update would show the row at
    // another size for a frame. One drawn another way (opened, closed) starts over.
    const drawnAs = new Map(entries.map(entry => [entry.group.ids[0], entry.renderMode]));
    const before = modes.current;
    modes.current = drawnAs;
    setInk(prev => {
      const kept = new Map([...prev].filter(([id]) => drawnAs.has(id) && drawnAs.get(id) === before.get(id)));
      return kept.size === prev.size ? prev : kept;
    });
    const measure = () => {
      const units = cell.querySelectorAll<HTMLElement>("[data-row-unit]");
      if (!units.length) return;
      const next = new Map<number, Outsets>();
      const held = new Set<number>();
      const rests = new Map<number, Outsets>();
      for (const unit of units) {
        const cards = Array.from(unit.querySelectorAll<HTMLElement>("[data-permanent-card]"))
          .filter(face => !face.parentElement?.closest("[data-permanent-card]"));
        const faces = cards.map(face => face.getBoundingClientRect());
        const scales = cards.map(paintedScale);
        if (!faces.length) continue;
        const left = Math.min(...faces.map(f => f.left)), right = Math.max(...faces.map(f => f.right));
        const top = Math.min(...faces.map(f => f.top)), bottom = Math.max(...faces.map(f => f.bottom));
        // Fixed pile controls compare to their layout shell, not the face
        // currently advancing or turning inside it.
        const stack = unit.querySelector("[data-staggered-group], [data-group-shell]")?.getBoundingClientRect();
        const out: Outsets = { ...NO_OUTSETS };
        for (const el of unit.querySelectorAll<HTMLElement>(".absolute, button, [data-permanent-card]")) {
          if (el.closest('[role="dialog"],[role="tooltip"],[data-row-overlay]')) continue;
          // The count belongs to the face, not the row's decoration budget.
          if (el.hasAttribute("data-permanent-count")) continue;
          if (unit.contains(el.parentElement?.closest(".overflow-hidden, .overflow-clip") ?? null)) continue;
          const rect = el.getBoundingClientRect();
          if (!rect.width || !rect.height) continue;
          const reference = stack && !el.closest("[data-permanent-card], [data-group-visual]") ? stack : null;
          const scale = scales[cards.findIndex(card => card.contains(el))] ?? { x: 1, y: 1 };
          // At the size it will have at rest, and to a hundredth: rounding in the browser's own boxes must not cost a whole pixel.
          const room = (px: number, by: number) => Math.ceil(px / by - 0.02);
          out.left = Math.max(out.left, room((reference?.left ?? left) - rect.left, scale.x));
          out.right = Math.max(out.right, room(rect.right - (reference?.right ?? right), scale.x));
          out.top = Math.max(out.top, room((reference?.top ?? top) - rect.top, scale.y));
          out.bottom = Math.max(out.bottom, room(rect.bottom - (reference?.bottom ?? bottom), scale.y));
        }
        const fan = fanRoom(cards);
        const below = Math.max(0, ...cards.map(card => parseFloat(getComputedStyle(card).marginBottom) || 0));
        if (fan) { out.flowRight = fan; out.right = Math.max(0, out.right - fan); }
        if (below) { out.flowBottom = below; out.bottom = Math.max(0, out.bottom - below); }
        const id = Number(unit.dataset.rowUnit);
        const drawn = `${id}:${cards.length}:${stack ? "pile" : "open"}`;
        const rest = resting.current.get(drawn);
        if (!unit.matches(":hover, :focus-within")) resting.current.set(drawn, out);
        else {
          held.add(id);
          if (rest) rests.set(id, rest);
        }
        if (out.left || out.right || out.top || out.bottom || out.flowRight || out.flowBottom) next.set(Number(unit.dataset.rowUnit), out);
      }
      setInk(prev => {
        const settled = keepHeldOutsets(new Map([...prev, ...rests]), next, held);
        return prev.size === settled.size && Array.from(settled).every(([id, b]) => {
          const a = prev.get(id);
          return a?.left === b.left && a.right === b.right && a.top === b.top && a.bottom === b.bottom
            && a.flowRight === b.flowRight && a.flowBottom === b.flowBottom;
        }) ? prev : settled;
      });
    };
    let frame: number | null = null;
    let rebind = false;
    const schedule = () => {
      if (frame !== null) return;
      frame = requestAnimationFrame(() => {
        frame = null;
        if (rebind) {
          rebind = false;
          observer.disconnect();
          for (const el of cell.querySelectorAll("[data-row-unit], [data-row-unit] .absolute, [data-row-unit] button")) observer.observe(el);
        }
        measure();
      });
    };
    const observer = new ResizeObserver(schedule);
    const bind = () => { rebind = true; schedule(); };
    bind();
    const changes = new MutationObserver(bind);
    changes.observe(cell, { subtree: true, childList: true, attributeFilter: ["data-tap-angle", "data-fan-reserve"] });
    cell.addEventListener("transitionend", schedule);
    cell.addEventListener("pointerout", schedule);
    cell.addEventListener("focusout", schedule);
    return () => {
      if (frame !== null) cancelAnimationFrame(frame);
      changes.disconnect();
      observer.disconnect();
      cell.removeEventListener("transitionend", schedule);
      cell.removeEventListener("pointerout", schedule);
      cell.removeEventListener("focusout", schedule);
    };
  }, [probe, entries]);
  return ink;
}

function FittedCreatures({ entries, frontEntry, splitOverview, opponent, className, overflow, regroup, onExpand, heldTapIds, combatParticipants, solvePlain, scrollFallback, lineSpillPerHeight, tallestCardScale, railLineWidth, railCardOutset }: {
  railLineWidth?: number;
  railCardOutset?: number;
  entries: RowEntry[];
  frontEntry: RowEntry;
  splitOverview: boolean;
  opponent: boolean;
  className?: string;
  overflow: ReactNode;
  regroup: ReactNode;
  onExpand(id: number): void;
  heldTapIds: readonly number[];
  scrollFallback?: ReactNode;
  combatParticipants: ReadonlySet<number>;
  lineSpillPerHeight: number;
  tallestCardScale: number;
  solvePlain(width: number, height: number, besideRail: boolean): { height: number; scrolls: boolean; exact: boolean; tapRoom: boolean; railTargets: boolean; columnGap?: number };
}) {
  const displayMode = usePreferencesStore(s => s.battlefieldCardDisplay);
  const cardSize = usePreferencesStore(s => s.cardSize);
  const tapRotation = usePreferencesStore(s => s.tapRotation);
  const compact = useIsCompactHeight();
  const isPhone = useIsPhoneScreen();
  const probe = useRef<HTMLSpanElement>(null);
  const rowRef = useRef<HTMLDivElement>(null);
  const launcherRef = useRef<HTMLSpanElement | null>(null);
  const tapAngle = permanentTapAngle(compact, tapRotation);
  useTiltClearance(rowRef, tapAngle <= 45, !isPhone);
  const ink = useGroupOutsets(probe, entries);
  const [lane, setLane] = useState<{ width: number; height: number; baseHeight: number; scale: number; besideRail: boolean; zoom: number }>();
  const [pileButtonPx, setPileButtonPx] = useState(PILE_BUTTON_PX);
  const hasRegroup = Boolean(regroup);
  useLayoutEffect(() => {
    const cell = probe.current?.parentElement?.parentElement;
    if (!cell) return;
    const measure = () => {
      const css = getComputedStyle(cell);
      const px = (value: string) => parseFloat(value) || 0;
      // Fit against the unzoomed seat's room, as the ordinary creature row does:
      // compensating for a seat's zoom would grow its cards and keep it zoomed forever.
      let zoom = 1;
      for (let node: Element | null = cell; node; node = node.parentElement) zoom *= Number(getComputedStyle(node).zoom) || 1;
      const width = (cell.clientWidth - px(css.paddingLeft) - px(css.paddingRight)) * zoom;
      const scale = screenScale();
      // Above 1080p, the split lane's existing inter-row gap is extra room the
      // ordinary row's observer spends before shrinking a width-bound creature
      // for growing pile rails; a fitted row replaces it, so it measures both
      // the lane alone and the lane plus that gap, and the render below spends
      // the gap only as far as needed to reach the ordinary row's height.
      const gap = splitOverview && scale > 1 && cell.parentElement
        ? Number.parseFloat(getComputedStyle(cell.parentElement).rowGap) || 0
        : 0;
      // Reserve the regroup control's room before fitting faces, rather than covering one with the control.
      const controls = hasRegroup && matchMedia("(pointer: coarse)").matches ? REGROUP_RESERVE_PX : 0;
      const baseHeight = Math.max(0, (cell.clientHeight - px(css.paddingTop) - px(css.paddingBottom)) * zoom - controls);
      const height = Math.max(0, (cell.clientHeight - px(css.paddingTop) - px(css.paddingBottom) + gap) * zoom - controls);
      const besideRail = cell.closest("[data-rail-padded]") !== null;
      setLane(prev => prev?.width === width && prev.height === height && prev.baseHeight === baseHeight
        && prev.scale === scale && prev.besideRail === besideRail && prev.zoom === zoom
        ? prev : { width, height, baseHeight, scale, besideRail, zoom });
    };
    measure();
    const observer = new ResizeObserver(measure);
    observer.observe(cell);
    const stop = observeViewportSize(measure);
    return () => { observer.disconnect(); stop(); };
  }, [hasRegroup, splitOverview]);
  // The launcher's own zoom cancels the seat and row zoom (`KEEP_TAP_SIZE`), so its painted width is the
  // full-size width the lane arithmetic subtracts. Measure it after every render that mounts it: a
  // translated label or a narrower pane can change its natural width while the lane stays the same.
  useLayoutEffect(() => {
    const launcher = launcherRef.current?.querySelector<HTMLElement>("[data-creature-pile-launcher]");
    if (!launcher) return;
    const painted = launcher.getBoundingClientRect().width;
    const natural = Math.ceil(painted > 0 ? painted : launcher.scrollWidth);
    if (natural > 0) setPileButtonPx(prev => (prev === natural ? prev : natural));
  });

  // A tap or untap moves a card's neighbours without re-rendering them: measured as one group, and without a slide past a quarter
  // turn, they all move together, where the turning card would otherwise sweep through a neighbour that had not yet moved.
  const withTurnedNeighbours = (children: React.ReactNode) => <InstantMovesContext.Provider value={tapAngle > 45}>
    <LayoutGroup>{children}</LayoutGroup>
  </InstantMovesContext.Provider>;
  const ar = displayMode === "art_crop" ? ART_CROP_AR : FULL_CARD_AR;
  const overhang = tapRestOverhang(ar, tapAngle);
  const fixedInline = tapRestOverhangFixedPx(displayMode === "art_crop", ar, tapAngle);
  const ceiling = compact ? 90 : Math.round(150 * (lane?.scale ?? screenScale()));
  const preference = cardSize === "small" ? .8 : cardSize === "large" ? 1.25 : 1;
  const demand = creatureHeightDemand(ceiling, preference, { opponent, splitOverview });
  const geometry = ({ group, renderMode }: RowEntry, representativeId = group.ids[0]) => {
    const scale = groupCardScale(group);
    const tappedSlots = renderMode === "expanded"
      ? group.ids.filter(id => heldTapIds.includes(id)).length
      : Number(heldTapIds.includes(representativeId));
    const dy = tappedSlots ? scale * overhang.block : 0;
    const spill = tappedSlots && tapAngle <= 45 ? scale * tapRestSpill(ar, tapAngle) : 0;
    const extra = ink.get(group.ids[0]) ?? NO_OUTSETS;
    const slots = visibleCardSlotCount(renderMode, group);
    return {
      // PermanentCard (and the staggered group) already reserves inline tilt
      // margins. Count that room here; never add the same padding around it.
      widthFactor: visibleCardSlotWidth(renderMode, group) * ar + 2 * tappedSlots * scale * overhang.inline,
      heightFactor: scale + 2 * dy,
      extraWidth: extra.left + extra.right + (extra.flowRight ?? 0) + visibleStaggerCount(renderMode, group) * groupStaggerPx("creatures") + (slots - 1) * 4 + 2 * tappedSlots * fixedInline,
      extraHeight: extra.top + extra.bottom + (extra.flowBottom ?? 0),
      topFactor: dy + (scale > 1 || extra.flowRight ? 2 * spill : 0),
      dy, spill, extra, scale,
    };
  };
  const units = entries.map(entry => geometry(entry));
  const top = Math.max(0, ...units.map(m => m.extra.top));
  const bottom = Math.max(0, ...units.map(m => m.extra.bottom));
  const dy = Math.max(0, ...units.map(m => m.dy));
  const topFactor = Math.max(0, ...units.map(m => m.topFactor));
  const tiltReach = Math.max(0, ...units.map(m => m.spill));
  for (const unit of units) {
    unit.extra = { ...unit.extra, top, bottom };
    unit.dy = dy;
    unit.topFactor = topFactor;
    unit.extraHeight = top + bottom + (unit.extra.flowBottom ?? 0);
    unit.heightFactor = unit.scale + topFactor + dy;
  }
  const ruler = <span aria-hidden className="pointer-events-none absolute h-0 w-0 overflow-hidden invisible">
    <span ref={probe} />
  </span>;
  const singleFront = entries.length === 1 && visibleCardSlotCount(entries[0].renderMode, entries[0].group) === 1;
  const tilted = units.map(unit => unit.spill > 0);
  const solveFitAt = (height: number) => {
    const limit = Math.min(demand, height);
    const floor = Math.min(limit, singleFront ? 0 : MIN_FITTED_FACE_PX);
    if (!lane || limit <= 0) return { twoSided: null, rowGapFactor: 0, fit: null };
    const solveLines = (gapFactor: number, apart?: boolean[]) =>
      fitBattlefieldLines(units, lane.width, height, limit, floor, ROW_GAP_PX, CREATURE_ROW_GAP_PX, gapFactor, apart, lineSpillPerHeight);
    // The gap between two lines holds one tilt's reach when no tapped cards face each other across it, both otherwise.
    const oneSided = solveLines(tiltReach, tilted);
    const twoSided = solveLines(2 * tiltReach);
    const useOneSided = (oneSided?.height ?? 0) > (twoSided?.height ?? 0);
    return { twoSided, rowGapFactor: useOneSided ? tiltReach : 2 * tiltReach, fit: useOneSided ? oneSided : twoSided };
  };
  // Spend the inter-row gap only as far as the fitted faces need to reach the
  // ordinary row main draws (the row this replaces): letting the fitted row
  // fill the gap when it is already bigger lifts its top line's tilted
  // corners into the row above.
  const plainFull = lane && lane.height > 0 ? solvePlain(lane.width, lane.height, lane.besideRail) : null;
  const fitAtBase = lane && lane.baseHeight !== lane.height ? solveFitAt(lane.baseHeight) : null;
  const spendGap = !lane || lane.baseHeight === lane.height || !plainFull
    || fitAtBase?.fit == null || fitAtBase.fit.height < plainFull.height;
  const height = lane ? (spendGap ? lane.height : lane.baseHeight) : 0;
  const { twoSided, rowGapFactor, fit } = fitAtBase && !spendGap ? fitAtBase : solveFitAt(height);
  const openDrawer = () => launcherRef.current?.querySelector<HTMLButtonElement>("button")?.click();
  const display = (entry: RowEntry, representativeId?: number, rowTotal?: PermanentCount & { memberIds: readonly ObjectId[] }) => <GroupedPermanentDisplay group={entry.group} rowType="creatures"
    renderMode={entry.renderMode} representativeId={representativeId}
    pileAttack={entry.forcedExpanded ? "stationary" : "advancing"}
    canCollapse={Boolean(entry.manualExpanded) && !entry.forcedExpanded}
    rowTotal={rowTotal}
    onExpand={entry.forcedExpanded ? openDrawer : () => onExpand(entry.group.ids[0])} />;

  const plain = lane && height > 0
    ? (spendGap && plainFull ? plainFull : solvePlain(lane.width, height, lane.besideRail))
    : null;
  // A tie goes to the ordinary row, so a tap that evens the two sizes never swaps layouts and remounts the cards.
  // Which layout is used is decided with room for both tilts: a tighter line break found after a tap must not swap it.
  // A group the player opened by hand stays in the row, wrapping and if need be scrolling as on main: a pile would hide what was
  // just opened.
  const opened = entries.filter(entry => entry.renderMode === "expanded" && !entry.forcedExpanded).length;
  const ordinary = opened ? plain
    : plain && (plain.railTargets || (plain.exact && !plain.scrolls && plain.height >= (twoSided?.height ?? MIN_FITTED_FACE_PX) - .5)) ? plain : null;
  // The line side of the row keeps a small tilt's reach free (see lineSpillPerHeight), as the ordinary row does: the bottom for an
  // opponent, whose creatures sit against the line below them, the top for the viewer.
  const faceVar = displayMode === "art_crop" ? "--art-crop" : "--card";
  const lineSpill = lineSpillPerHeight > 0 ? tapSpillCss(faceVar, tapAngle, tallestCardScale) : undefined;
  // The seat fitting takes its size back when a group is expanded or regrouped (useFitSeatZoom).
  const expandedCount = opened || undefined;
  // On every layout, so that it changes with the control alone and never with the layout a zoom being tried picks.
  const regroupMark = hasRegroup || undefined;
  const railBudget = { "data-rail-line-width": railLineWidth, "data-rail-card-outset": railCardOutset };
  if (ordinary) {
    // A quarter turn sweeps above and below its line: the row takes that room while something is tapped, as on main.
    const tapped = entries.filter(entry => entry.group.ids.some(id => heldTapIds.includes(id)));
    const sweep = tapped.length
      ? tapRestOverhangCss(faceVar, tapAngle, Math.max(1, ...tapped.map(entry => groupCardScale(entry.group)))).block
      : undefined;
    const size: React.CSSProperties & Record<`--${string}`, string> = {
      // A pixel under the bottom line holds a tapping card's spring overshoot inside the row.
      paddingBottom: 1,
      ...(sweep === undefined ? {} : { paddingTop: sweep, paddingBottom: `calc(${sweep} + 1px)` }),
      ...(lineSpill === undefined ? {} : opponent ? { paddingBottom: `calc(${lineSpill} + 1px)` } : { paddingTop: lineSpill }),
      columnGap: ordinary.columnGap,
      "--art-crop-w": `${ordinary.height * ART_CROP_AR}px`, "--art-crop-h": `${ordinary.height}px`,
      "--card-w": `${ordinary.height * FULL_CARD_AR}px`, "--card-h": `${ordinary.height}px`,
      ...(ordinary.scrolls ? { maxHeight: height, overflowY: "auto" } : {}),
    };
    return <TapRoomContext.Provider value={ordinary.tapRoom}>{ruler}<div ref={rowRef} {...railBudget} data-rail-targets={ordinary.railTargets ? "" : undefined} data-expanded-groups={expandedCount} data-regroup={regroupMark} data-battlefield-row="creatures" data-opponent-cards={opponent ? "" : undefined}
      className={`relative flex w-full min-w-0 flex-wrap ${ordinary.scrolls ? "content-start" : "content-end"} items-end justify-center gap-x-2 gap-y-3 ${className ?? ""}`} style={size}>
      {regroup}
      {withTurnedNeighbours(entries.map(entry => <div key={entry.group.ids[0]} data-row-unit={entry.group.ids[0]} className={`flex items-end ${entry.renderMode === "expanded" ? "min-w-0 max-w-full" : "shrink-0"}`}>{display(entry)}</div>))}
    </div></TapRoomContext.Provider>;
  }

  if (lane && !fit && scrollFallback) {
    return <>{ruler}<div ref={rowRef} {...railBudget} data-regroup={regroupMark} data-pile-layout="scroll" className="h-full w-full min-w-0">{scrollFallback}</div></>;
  }

  if (lane && !fit) {
    const entry: RowEntry = { ...frontEntry, renderMode: frontEntry.group.count > 1 ? "collapsed" : "single" };
    const representativeId = entry.group.ids.find(id => combatParticipants.has(id)) ?? entry.group.ids[0];
    const m = geometry(entry, representativeId);
    const total = entries.reduce((sum, e) => sum + e.group.count, 0);
    const rowTotal = total > entry.group.count ? {
      kind: "row-total" as const,
      value: entry.group.isUnboundedPile ? "∞" as const : total,
      memberIds: entries.flatMap(({ group }) => group.ids),
      action: { run: openDrawer },
    } : undefined;
    // A tilted front card's corners reach past its upright box. Reserve them above and below, or a pile that fills
    // its lane paints out of the seat and the whole seat is zoomed to bring it back.
    const frontH = `min(${demand}px, calc((100cqw - ${m.extraWidth}px) / ${m.widthFactor}), calc((100cqh - ${m.extraHeight}px) / ${m.heightFactor + 2 * m.spill}))`;
    // A narrow pane can leave no readable face beside the button. The button then goes under the card
    // when that leaves the card larger, and a lane too short for any readable face shows the button alone.
    const faceIn = (width: number, height: number) =>
      Math.min((width - m.extraWidth) / m.widthFactor, (height - m.extraHeight) / (m.heightFactor + 2 * m.spill));
    const beside = faceIn(lane.width - pileButtonPx - 8, height);
    const stacked = beside < MIN_FITTED_FACE_PX && faceIn(lane.width, height - (regroup ? 2 : 1) * (44 + 8)) > beside;
    const buttonOnly = isPhone && !stacked && beside < MIN_FITTED_FACE_PX;
    const controlMaxWidth = `max(50%, ${Math.ceil(pileButtonPx / (lane.zoom || 1))}px)`;
    return <>{ruler}<div ref={rowRef} {...railBudget} data-expanded-groups={expandedCount} data-regroup={regroupMark} data-battlefield-row="creatures" data-opponent-cards={opponent ? "" : undefined}
      data-pile-layout={buttonOnly ? "button" : stacked ? "stacked" : "beside"}
      className={`relative flex w-full min-w-0 items-center gap-2 ${stacked || buttonOnly ? "flex-col justify-center" : ""}`}
      style={{ height }}>
      {!buttonOnly && <div className={`flex min-w-0 flex-1 items-center justify-center [container-type:size] ${stacked ? "min-h-0 w-full" : "h-full"}`}>
        <div style={{
          "--art-crop-h": frontH, "--art-crop-w": `calc(var(--art-crop-h) * ${ART_CROP_AR})`,
          "--card-h": frontH, "--card-w": `calc(var(--card-h) * ${FULL_CARD_AR})`,
          paddingLeft: m.extra.left, paddingRight: m.extra.right,
          display: "flex",
          paddingTop: `calc(${frontH} * ${m.topFactor + m.spill} + ${m.extra.top}px)`,
          paddingBottom: `calc(${frontH} * ${m.dy + m.spill} + ${m.extra.bottom}px)`,
        } as React.CSSProperties}>
          {display(entry, representativeId, rowTotal)}
        </div>
      </div>}
      <div className={`relative z-20 min-w-0 ${stacked || buttonOnly ? "flex max-w-full shrink-0 flex-col items-center gap-2" : "[@media(pointer:coarse)]:flex [@media(pointer:coarse)]:flex-col [@media(pointer:coarse)]:gap-2"}`}
        style={stacked || buttonOnly ? undefined : { maxWidth: controlMaxWidth }}>
        {overflow != null && <span ref={launcherRef} className="contents">{overflow}</span>}
        {regroup}
      </div>
    </div></>;
  }
  const h = fit?.height;
  const edge = heldTapIds.length ? tapInlineOvershootCss(faceVar, tapAngle) : "0px";
  const style = {
    paddingInline: edge,
    marginInline: `calc(-1 * ${edge})`,
    width: `calc(100% + 2 * ${edge})`,
    ...(lineSpill === undefined ? {} : { [opponent ? "paddingBottom" : "paddingTop"]: lineSpill }),
    rowGap: `max(0.75rem, calc(var(${faceVar}-h) * ${rowGapFactor}))`,
    ...(h === undefined ? {} : {
      "--art-crop-w": `${h * ART_CROP_AR}px`, "--art-crop-h": `${h}px`,
      "--card-w": `${h * FULL_CARD_AR}px`, "--card-h": `${h}px`,
    }),
  } as React.CSSProperties;
  const ends = fit?.ends ?? [entries.length];
  return <>{ruler}<div ref={rowRef} {...railBudget} data-expanded-groups={expandedCount} data-regroup={regroupMark} data-battlefield-row="creatures" data-opponent-cards={opponent ? "" : undefined} className={`relative flex w-full min-w-0 flex-col gap-3 ${className ?? ""}`} style={style}>
    {regroup}
    {withTurnedNeighbours(ends.map((end, line) => {
      const start = ends[line - 1] ?? 0;
      return <div key={line} className={`flex ${fit ? "flex-nowrap" : "flex-wrap"} items-end justify-center gap-2`}>
        {entries.slice(start, end).map((entry, index) => {
          const m = units[start + index];
          const faceHeight = displayMode === "art_crop" ? "var(--art-crop-h)" : "var(--card-h)";
          const pad = (factor: number, extra: number) => factor ? `calc(${faceHeight} * ${factor} + ${extra}px)` : extra;
          return <div key={entry.group.ids[0]} data-row-unit={entry.group.ids[0]} className={`flex items-end ${fit ? "shrink-0" : "max-w-full"}`} style={{
            paddingLeft: m.extra.left, paddingRight: m.extra.right,
            paddingTop: pad(m.topFactor, m.extra.top), paddingBottom: pad(m.dy, m.extra.bottom),
          }}>{display(entry)}</div>;
        })}
      </div>;
    }))}
  </div></>;
}
