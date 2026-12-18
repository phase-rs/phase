import type { ParseKeys } from "i18next";
import { useLayoutEffect, useMemo, useRef, useState, type CSSProperties, type ReactNode } from "react";
import { Reorder, useDragControls } from "framer-motion";
import { useTranslation } from "react-i18next";

import type { PlayerId } from "../../adapter/types.ts";
import { useGameStore } from "../../stores/gameStore.ts";
import {
  usePreferencesStore,
  DEFAULT_LAND_SUPPORT_RATIO,
  DEFAULT_CELL_ALIGN,
  DEFAULT_MIDDLE_ROW_ORDER,
  type CellAlign,
  type MiddleCell,
} from "../../stores/preferencesStore.ts";
import { useUiStore } from "../../stores/uiStore.ts";
import { useIsCompactHeight } from "../../hooks/useIsCompactHeight.ts";
import { useIsPhoneScreen } from "../../hooks/useIsPhoneScreen.ts";
import { useSeatColor } from "../../hooks/useSeatColor.ts";
import { useStateDisplay } from "../../hooks/useStateDisplay.ts";
import { seatTurnTone } from "../../viewmodel/stateDisplay.ts";
import type { GroupedPermanent } from "../../viewmodel/battlefieldProps.ts";
import type { PlayerBattlefieldView } from "../../viewmodel/gameStateView.ts";
import { BattlefieldRow } from "./BattlefieldRow.tsx";
import { BattlefieldZoneOverflow } from "./BattlefieldZoneOverflow.tsx";
import { CompactStrip } from "./CompactStrip.tsx";
import { CommandDock } from "../zone/CommandDock.tsx";
import { DraggableWidget } from "../flexlayout/DraggableWidget.tsx";
import { ColumnEdgeHandle } from "../flexlayout/ColumnEdgeHandle.tsx";
import { CellAlignControl } from "../flexlayout/CellAlignControl.tsx";
import type { DraggableTarget } from "../../hooks/useDraggableWidget.ts";
import { GROUP_COLLAPSE_THRESHOLD, groupCardScale } from "./groupRenderMode.ts";
import { PERMANENT_BADGE_OUTSET_PX, permanentPaintEnvelope, permanentTapAngle, tapSweepClearance } from "./tapGeometry.ts";
import { useFitSeatZoom } from "./useFitSeatZoom.ts";
import { ART_CROP_AR, CREATURE_ROW_GAP_PX, FULL_CARD_AR, inlineGroupCapacity, MINI_CARD_H, railLineCapacity, ROW_GAP_PX } from "./boardSizing.ts";
import type { MeasuredBox } from "../../hooks/useMeasuredChild.ts";
import { useRailFootprintReserve } from "../../hooks/useRailFootprintReserve.ts";

/** Base scales — used when few cards; shrinks as more are added.
 *  On compact-height (landscape phones), lands shrink hard so creatures
 *  (which players actually interact with — attack, block, P/T, abilities)
 *  get vertical breathing room. */
const LAND_BASE_SCALE = 0.82;
const LAND_BASE_SCALE_COMPACT = 0.42;
const OTHER_BASE_SCALE = 0.92;
const OTHER_BASE_SCALE_COMPACT = 0.42;
/** Minimum scale floor */
const MIN_ZONE_SCALE = 0.35;
/** Smallest zoom an opponent row shrinks to when its cards wrap taller than the
 *  band; past it the band scrolls vertically rather than going illegible. */
const MIN_WRAPPED_ROW_ZOOM = 0.5;
/** The smallest scale at which the viewer's lands and support are shrunk to
 *  share one line; below it they wrap as before. */
const MIN_ONE_LINE_FIT = 0.75;
/** The smallest scale the crowded viewer middle row shrinks to when wrapping
 *  still overflows the seat; anything past it is clipped by design. */
const MIN_HEIGHT_FIT = 0.55;
/** Longer than the cards' layout and tap springs take to settle. */
const ROW_SETTLE_MS = 900;

/** Measure the row at its natural size first. scrollWidth cannot fall
 * below clientWidth, so a previously scaled reading cannot establish how
 * much width a row could give back. Fixed gaps do not scale with cards. */
export function measureMiddleRowFit(width: number, measure: (fit: number) => number): number {
  if (width <= 0 || measure(1) <= width + 1) return 1;
  let low = MIN_ZONE_SCALE;
  let high = 1;
  for (let i = 0; i < 8; i++) {
    const mid = (low + high) / 2;
    if (measure(mid) <= width + 1) low = mid;
    else high = mid;
  }
  return low;
}

/** Compute dynamic scale that shrinks as group count increases */
function zoneScale(baseScale: number, groupCount: number): number {
  if (groupCount <= 3) return baseScale;
  // Inverse-sqrt decay past threshold, floored at MIN_ZONE_SCALE
  const excess = groupCount - 3;
  return Math.max(MIN_ZONE_SCALE, baseScale / Math.sqrt(1 + excess * 0.2));
}

function zoneStyle(base: number): React.CSSProperties {
  const scale = `${base} * var(--middle-row-fit, 1)`;
  return {
    "--art-crop-w": `calc(var(--art-crop-base) * var(--card-size-scale) * ${scale})`,
    "--art-crop-h": `calc(var(--art-crop-base) * var(--card-size-scale) * ${scale} * 0.85)`,
    "--card-w": `calc(var(--card-base) * var(--card-size-scale) * ${scale})`,
    "--card-h": `calc(var(--card-base) * var(--card-size-scale) * ${scale} * 1.4)`,
  } as React.CSSProperties;
}

/** CellAlign → flexbox justify class. Literal strings so Tailwind's JIT keeps
 *  them (a `justify-${align}` template would not be detected). */
const JUSTIFY_CLASS: Record<CellAlign, string> = {
  start: "justify-start",
  center: "justify-center",
  end: "justify-end",
};

/** One reorderable middle-row cell, described once and rendered either plain or
 *  wrapped in a draggable {@link MiddleRowCell}. */
interface MiddleCellDescriptor {
  className: string;
  style?: CSSProperties;
  debugLabel: string;
  flexZone?: string;
  /** i18n key (game namespace) for the edit-mode cell label. */
  labelKey: ParseKeys<"game">;
  /** Edit-mode ring + fill that bounds the cell in a distinct hue. */
  editClass: string;
  /** Edit-mode label-badge background (matches `editClass`'s hue). */
  badgeClass: string;
  content: ReactNode;
}

/** A draggable middle-row cell (lands / support / command) in edit mode.
 *
 *  Each cell owns its own {@link useDragControls} (a hook, so it can't live in
 *  the parent's `.map()`), and Framer's drag is started manually from the cell's
 *  own `onPointerDown` with `dragListener={false}`. That keeps the whole-cell
 *  drag while letting a child — the {@link ColumnEdgeHandle} — opt out cleanly
 *  with a plain synthetic `stopPropagation`: both are React events, so the
 *  child's stop prevents the parent's drag-start. */
function MiddleRowCell({
  cellKey,
  cell,
  label,
  isDivider,
  alignable,
  columnResizing,
  onResizeStart,
  onResizeEnd,
}: {
  cellKey: MiddleCell;
  cell: MiddleCellDescriptor;
  label: string;
  isDivider: boolean;
  /** Whether the cell has free space to justify within (lands/support, not the
   *  content-width command cell) — gates the alignment control. */
  alignable: boolean;
  columnResizing: boolean;
  onResizeStart: () => void;
  onResizeEnd: () => void;
}) {
  const controls = useDragControls();
  return (
    <Reorder.Item
      as="div"
      value={cellKey}
      dragListener={false}
      dragControls={controls}
      onPointerDown={(e) => controls.start(e)}
      // Animate the reorder shuffle by position. Reorder.Item requires a truthy
      // `layout`, so we can't disable it mid divider-drag; instead we zero ONLY
      // the layout transition while resizing, so the cell edge snaps to the
      // pointer each frame instead of spring-chasing it (the laggy "stretch").
      layout="position"
      transition={columnResizing ? { layout: { duration: 0 } } : undefined}
      // Edit mode bounds each cell in a distinct hue with a labelled, grippable
      // badge so it's obvious what's being rearranged.
      className={`${cell.className} relative cursor-grab rounded-lg ${cell.editClass} active:cursor-grabbing`}
      style={cell.style}
      data-debug-label={cell.debugLabel}
      data-command-cell={cellKey === "command" ? "" : undefined}
      data-flex-zone={cell.flexZone}
    >
      <span
        className={`pointer-events-none absolute -top-2.5 left-1 z-20 flex items-center gap-1 rounded px-1.5 py-0.5 text-[10px] font-bold uppercase tracking-wide text-slate-950 shadow ${cell.badgeClass}`}
      >
        <span aria-hidden>⠿</span>
        {label}
      </span>
      {alignable && <CellAlignControl cell={cellKey} />}
      {cell.content}
      {isDivider && <ColumnEdgeHandle onResizeStart={onResizeStart} onResizeEnd={onResizeEnd} />}
    </Reorder.Item>
  );
}

/** Clearance and fitting belong to inline cards, never the zone's summary or
 * portaled drawer. Mount this only after the zone decides to render its row. */
function OpponentPaintRow({ row, style, heightFraction, fitActual = false, children }: {
  row: Exclude<MiddleCell, "command"> | "other";
  style: CSSProperties;
  heightFraction: number;
  /** Also shrink a row whose real painted extent exceeds the band (cards wrapped
   * past the one-line footprint, a plain row in a short band, or a row pushed
   * down by a taller neighbour in the middle row). Lands and support: the
   * Battle row keeps Card Size and scrolls instead. */
  fitActual?: boolean;
  children: ReactNode;
}) {
  const rowRef = useRef<HTMLDivElement>(null);
  const probeRef = useRef<HTMLDivElement>(null);
  useLayoutEffect(() => {
    const fittedRow = rowRef.current;
    const probe = probeRef.current;
    const viewport = fittedRow?.closest("[data-opponent-rows-scroller]");
    const area = viewport?.parentElement?.parentElement;
    if (!fittedRow || !probe || !area) return;
    const measure = () => {
      const css = getComputedStyle(area);
      const height = area.clientHeight - parseFloat(css.paddingTop) - parseFloat(css.paddingBottom);
      const cap = Math.max(1, height * heightFraction - 2);
      // Probe outside the zoomed row: used-height rounding must not feed back
      // into the denominator. Fit the whole swept group, including fixed peeks.
      // Decorations (badges, peeks, exile ghosts) grow with the screen only into
      // room the row has to spare. A row that already needs fitting keeps them at
      // their base size, so its faces fit exactly as they would without the growth.
      const readReserved = (decoScale: number) => {
        // The row paints with it; its probe, outside the zoomed row, measures with it.
        fittedRow.style.setProperty("--deco-scale", String(decoScale));
        probe.parentElement?.style.setProperty("--deco-scale", String(decoScale));
        return parseFloat(getComputedStyle(probe).height);
      };
      const screenScale = Number.parseFloat(getComputedStyle(document.documentElement).getPropertyValue("--screen-scale")) || 1;
      const baseReserved = readReserved(1);
      let decoScale = 1;
      // One px of slack under the cap: grown decorations that land exactly on it would round the faces below main's fit.
      const room = cap - 1;
      if (screenScale > 1 && baseReserved > 0 && baseReserved < room) {
        const grownReserved = readReserved(screenScale);
        if (grownReserved > baseReserved) {
          decoScale = Math.min(screenScale, 1 + ((room - baseReserved) * (screenScale - 1)) / (grownReserved - baseReserved));
        } else {
          decoScale = screenScale;
        }
      }
      const reservedHeight = decoScale === 1 ? baseReserved : readReserved(decoScale);
      let zoom = reservedHeight > 0 ? Math.min(1, cap / reservedHeight) : null;
      const probeZoom = zoom ?? 1;
      const apply = (value: number | null) => {
        fittedRow.style.zoom = value === null ? "" : String(value);
        // Only what this row shrinks past the probe's own zoom is undone on its controls (KEEP_TAP_SIZE).
        fittedRow.style.setProperty("--row-zoom", String(value === null ? 1 : Math.min(1, value / probeZoom)));
      };
      // The probe is the one-line footprint of an attachment group. A row taller
      // than the band for any other reason (cards wrapped onto a second line in
      // a narrow lands column, a plain row in a short band) would still be cut
      // at the band's bottom edge. Zoom also
      // widens the room the cards wrap in, so the painted height shrinks
      // monotonically: take the largest zoom whose real height fits. Below the
      // floor the band scrolls vertically instead of shrinking illegibly.
      apply(zoom);
      // Bottom edge measured from the middle row's top: a taller neighbour
      // (support) centres this row lower, and that offset is part of the cut.
      const middleRow = fittedRow.closest('[data-debug-label="Middle Row"]') ?? fittedRow;
      // What must stay inside the band is the cards as painted (a tapped card's tilted box included). The row's clearance
      // padding is empty space: shrinking for it would shrink cards that already fit.
      const extent = () => {
        const bottoms = Array.from(fittedRow.querySelectorAll("[data-permanent-card]"), (card) => card.getBoundingClientRect().bottom);
        const bottom = bottoms.length > 0 ? Math.max(...bottoms) : fittedRow.getBoundingClientRect().bottom;
        return bottom - middleRow.getBoundingClientRect().top;
      };
      // Grown decorations that push a wrapped row past the band cost its faces room main gives them: go back to base size.
      if (fitActual && decoScale > 1 && extent() > cap + 0.5) {
        decoScale = 1;
        readReserved(1);
        zoom = baseReserved > 0 ? Math.min(1, cap / baseReserved) : null;
        apply(zoom);
      }
      if (fitActual && extent() > cap + 0.5) {
        let high = zoom ?? 1;
        let low = Math.min(high, MIN_WRAPPED_ROW_ZOOM);
        apply(low);
        if (extent() <= cap + 0.5) {
          for (let step = 0; step < 7; step++) {
            const mid = (low + high) / 2;
            apply(mid);
            if (extent() <= cap + 0.5) low = mid;
            else high = mid;
          }
        }
        zoom = low;
        apply(zoom);
      }
    };
    measure();
    let frame = 0;
    let settled = 0;
    const schedule = () => {
      if (!frame) frame = requestAnimationFrame(() => { frame = 0; measure(); });
      // Cards slide to their new places after a change (a wrap, a neighbour shrinking), and a measure taken mid-slide reads the old
      // places: look once more when they have settled.
      if (!fitActual) return;
      window.clearTimeout(settled);
      settled = window.setTimeout(measure, ROW_SETTLE_MS);
    };
    const observer = new ResizeObserver(schedule);
    observer.observe(area);
    observer.observe(probe);
    // Cards loading, wrapping or an added land change the row's own height.
    observer.observe(fittedRow);
    // The fit also depends on the neighbour: a taller support row centres this one lower, and this row's box can stay stretched to the
    // neighbour's height while its cards wrap inside it. So watch the shared middle row and the content, including what mounts later.
    const watchContent = () => {
      for (const content of fittedRow.querySelectorAll(":scope > *, [data-battlefield-row]")) observer.observe(content);
    };
    const mounted = new MutationObserver(() => {
      watchContent();
      schedule();
    });
    if (fitActual) {
      const sharedRow = fittedRow.closest('[data-debug-label="Middle Row"]');
      if (sharedRow) observer.observe(sharedRow);
      watchContent();
      mounted.observe(fittedRow, { childList: true, subtree: true });
      schedule();
    }
    return () => {
      observer.disconnect();
      mounted.disconnect();
      cancelAnimationFrame(frame);
      window.clearTimeout(settled);
      fittedRow.style.zoom = "";
      fittedRow.style.removeProperty("--deco-scale");
      probe.parentElement?.style.removeProperty("--deco-scale");
    };
  }, [style, heightFraction, fitActual]);
  const variables = Object.fromEntries(Object.entries(style).filter(([key]) => key.startsWith("--"))) as CSSProperties;
  return (
    <>
      <div ref={rowRef} className="min-w-0 w-full" data-opponent-paint-row={row} style={style}>
        {children}
      </div>
      <div aria-hidden className="pointer-events-none invisible absolute h-0 w-0 overflow-hidden" style={variables}>
        <div ref={probeRef} data-opponent-paint-probe={row} style={{ height: "var(--opponent-paint-height, 0px)" }} />
      </div>
    </>
  );
}

/** Observe both the viewport and its intrinsic content: either can change
 * overflow without a window resize (cards, Card Size, or the row cap). */
function SeatRowsScroller({ children, gap, opponent = false, dockReserve = 0 }: { children: ReactNode; gap: string; opponent?: boolean; dockReserve?: number }) {
  const { t } = useTranslation("game");
  const viewportRef = useRef<HTMLDivElement>(null);
  const contentRef = useRef<HTMLDivElement>(null);
  const [overflows, setOverflows] = useState(false);

  useLayoutEffect(() => {
    const viewport = viewportRef.current;
    const content = contentRef.current;
    if (!viewport || !content) return;
    const measure = () => {
      setOverflows(viewport.scrollHeight > viewport.clientHeight);
    };
    measure();
    // Zoom can resize the observed content. Defer/coalesce observer deliveries
    // so fitting never writes layout during ResizeObserver's delivery loop.
    let frame = 0;
    const observer = new ResizeObserver(() => {
      if (frame) return;
      frame = requestAnimationFrame(() => {
        frame = 0;
        measure();
      });
    });
    observer.observe(viewport);
    observer.observe(content);
    return () => {
      observer.disconnect();
      cancelAnimationFrame(frame);
    };
  }, [children]);

  return (
    <div
      ref={viewportRef}
      data-seat-rows-scroller=""
      data-opponent-rows-scroller={opponent ? "" : undefined}
      data-opponent-rows={opponent ? "" : undefined}
      // A scrollbar at the board's edge would sit under the dock. While there is one, the viewport ends
      // where the dock starts and the content keeps its width: the rows' own padding lies in the clip.
      style={overflows && dockReserve > 0 ? { marginRight: dockReserve, overflowX: "hidden" } : undefined}
      role={overflows ? "region" : undefined}
      tabIndex={overflows ? 0 : -1}
      aria-label={overflows ? t("cardReport.zone.Battlefield") : undefined}
      // The viewer's clip box reaches past the cards so a playable outline and a tapped card's turned corner
      // paint whole. The equal negative margin keeps every card where it was. An opponent's rows keep only 4px, so the outline fits and
      // their cards stay inside the seat.
      className={`${opponent ? "-my-[4px] py-[4px]" : "-my-[calc(16px*var(--screen-scale,1))] py-[calc(16px*var(--screen-scale,1))]"} min-h-0 overflow-y-auto overscroll-contain touch-pan-y focus-visible:outline focus-visible:outline-2 focus-visible:-outline-offset-2 focus-visible:outline-cyan-400`}
    >
      <div ref={contentRef} className={`flex flex-col ${gap}`} style={overflows && dockReserve > 0 ? { marginRight: -dockReserve } : undefined}>
        {children}
      </div>
    </div>
  );
}

export type PlayerAreaMode = "full" | "focused" | "compact";

interface PlayerAreaProps {
  playerId: PlayerId;
  mode: PlayerAreaMode;
  onFocus?: () => void;
  /** Whether this compact strip is the currently focused opponent */
  isActive?: boolean;
  /** Override creature groups with pre-sorted list (for blocker alignment) */
  creatureOverride?: GroupedPermanent[];
  battlefieldView?: PlayerBattlefieldView;
  /** HUD element rendered inline between lands and support in the middle row */
  hud?: React.ReactNode;
  /** Split multiplayer overview uses the focused layout, but top-anchors it. */
  splitOverview?: boolean;
  /** Zoom this area to fit when a many-seat split board leaves it too little room. */
  fitSeat?: boolean;
  /** The page draws this opponent's command dock under their piles: the command cell stays empty,
   *  and the rows under the dock keep its measured width clear (0 until it is measured). */
  commandReserve?: (MeasuredBox & { reachesCreatures?: boolean }) | null;
}

export function PlayerArea({
  playerId,
  mode,
  onFocus,
  isActive,
  creatureOverride,
  battlefieldView,
  hud,
  splitOverview = false,
  fitSeat = false,
  commandReserve = null,
}: PlayerAreaProps) {
  const { t } = useTranslation("game");
  const gameState = useGameStore((s) => s.gameState);
  const isCompactHeight = useIsCompactHeight();
  const isPhone = useIsPhoneScreen();
  const battlefieldCardDisplay = usePreferencesStore((s) => s.battlefieldCardDisplay);
  const tapRotation = usePreferencesStore((s) => s.tapRotation);
  // In-app animations off (multiplier 0) snaps the middle-row fit instead of gliding it.
  const animationsOn = usePreferencesStore((s) => s.animationSpeedMultiplier > 0);
  const showKeywordStrip = usePreferencesStore((s) => s.showKeywordStrip) ?? true;
  // Lands↔support split (lands' share of the middle row). One global ratio,
  // applied symmetrically to every player area; absent ⇒ even halves.
  const landSupportRatio =
    usePreferencesStore((s) => s.flexLayout.landSupportRatio) ?? DEFAULT_LAND_SUPPORT_RATIO;
  // Middle-row cell order (drag-to-reorder); a global preference applied to
  // every area. Reordering is enabled only in the viewer's own area in edit mode.
  const storedMiddleOrder = usePreferencesStore((s) => s.flexLayout.middleRowOrder);
  const setFlexMiddleRowOrder = usePreferencesStore((s) => s.setFlexMiddleRowOrder);
  const flexEditMode = useUiStore((s) => s.flexEditMode);
  // While the lands↔support seam is being dragged, the middle-row cells must NOT
  // run Framer's layout animation: the divider changes `flexGrow`, sliding the
  // right-of-seam cells' left edge every frame, and `layout="position"` would
  // spring-chase that moving target (the laggy "stretch"). Suppressing `layout`
  // during the drag makes the resize track the pointer instantly; restoring it
  // afterward keeps the reorder shuffle animated.
  const [columnResizing, setColumnResizing] = useState(false);
  // User-chosen per-cell content alignment (read here, above any early return,
  // to satisfy rules-of-hooks; the derived justify classes live further down).
  const cellAlign = usePreferencesStore((s) => s.flexLayout.cellAlign);
  // Turn mark: the engine's turn seats (CR 805.4a), never raw `active_player`,
  // so a shared team turn marks every teammate's area.
  const stateDisplay = useStateDisplay();
  const seatColor = useSeatColor(playerId);
  const turnActive = seatTurnTone(stateDisplay, playerId) !== null;
  // A live turn always has at least one seat. Before the first turn (or on a
  // live no-owner turn, CR 800.4j) nothing is dimmed.
  const turnInProgress = stateDisplay.turn !== "beforeGame" && stateDisplay.turnSeats.length > 0;
  // Combined support cluster: artifacts/enchantments then planeswalkers, in ONE
  // wrapping row (like the lands column) so it stays a single line until crowded.
  // Keeping it one row keeps the middle-row band ~one card tall so the flex-1
  // creature row isn't pinched. Memoized for a stable ref (BattlefieldRow perf);
  // declared above the early return to keep hook order stable.
  const supportGroups = useMemo(
    () => [...(battlefieldView?.support ?? []), ...(battlefieldView?.planeswalkers ?? [])],
    [battlefieldView?.support, battlefieldView?.planeswalkers],
  );

  // A split pane's lands and support cells never go narrower than one of their cards, so neither paints into the other, and they stay
  // side by side: stacking them would take the creatures' height. A cell showing its summary button shares the width as when focused, and never gets less than that button
  // takes (which a zoomed seat does not shrink), up to half the row: the other cell's cards would lie over it.
  // A phone's pane has no width for both, so there they keep their content width and support wraps below the lands.
  const stacksMiddleRow = splitOverview && isPhone;
  const middleCellWidth = stacksMiddleRow
    ? "min-w-fit basis-auto"
    : splitOverview
      ? "min-w-0 basis-0 has-[[data-battlefield-row]]:min-w-min has-[[data-battlefield-row]]:basis-auto has-[[data-zone-summary]]:min-w-[min(calc(7rem/var(--seat-zoom,1)),50%)]"
      : "min-w-0 basis-0";

  // Many seats on a small screen: a split pane (or the viewer's area beside them) that does not fit is zoomed until it does.
  const seatContentRef = useRef<HTMLDivElement>(null);
  const landProbe = useRef<HTMLSpanElement>(null);
  const supportProbe = useRef<HTMLSpanElement>(null);
  const creatureLane = useRef<HTMLDivElement>(null);
  const [capacity, setCapacity] = useState({ lands: Infinity, support: Infinity, creatures: Infinity });
  // Each permanent with its card types and what it is attached to: a type change (a land becoming a creature) or an Equipment
  // moving onto a creature takes it out of its row, which can free room as well as take it, so the seat fit counts it as one
  // permanent leaving and another arriving.
  const seatIds = gameState?.battlefield.filter((id) => gameState.objects[id]?.controller === playerId)
    .map((id) => {
      const { card_types, attached_to } = gameState.objects[id];
      return `${id}:${card_types.core_types.join("+")}:${attached_to ? `${attached_to.type}${attached_to.data}` : ""}`;
    }).join(",") ?? "";
  const hasSeat = Boolean(gameState) && mode !== "compact";
  const middleFraction = isCompactHeight ? 0.4 : 0.5;
  useLayoutEffect(() => {
    const area = seatContentRef.current?.parentElement;
    const lands = landProbe.current;
    const support = supportProbe.current;
    const lane = creatureLane.current;
    const middle = lands?.parentElement?.parentElement;
    const command = middle?.querySelector<HTMLElement>("[data-command-cell]");
    if (!hasSeat || !area || !lands || !support || !lane || !middle || !command) return;
    const contentWidth = (el: HTMLElement) => {
      const css = getComputedStyle(el);
      return el.clientWidth - (parseFloat(css.paddingLeft) || 0) - (parseFloat(css.paddingRight) || 0);
    };
    // The typed --middle-row-fit transition resizes the card probes every frame,
    // so the ResizeObserver would call measure() mid-glide: that cuts the glide
    // short and restarts it, forever. Ignore observer measures while the glide
    // runs, and measure once when it ends (so real changes made during the
    // glide are still picked up). Other transitions on this row are not the glide.
    let gliding = false;
    const fitTransitionRunning = () => {
      if (typeof middle.getAnimations !== "function") return false;
      return middle.getAnimations().some((animation) => {
        const transition = animation as Animation & { transitionProperty?: string };
        return transition.transitionProperty === "--middle-row-fit" && transition.playState === "running";
      });
    };
    const measure = () => {
      if (!area.clientWidth || !area.clientHeight) return;
      const landCell = lands.parentElement!;
      landCell.style.minWidth = "";
      // The scale on screen now, part-way through a glide if one is running.
      const shown = getComputedStyle(middle).getPropertyValue("--middle-row-fit").trim();
      const first = !middle.dataset.middleRowFit;
      middle.style.transition = "none";
      // The ordinary cells already exclude command and both flex gaps. In a
      // split seat their min-content width changes on collapse, so budget from
      // the independent track and command instead, never the summary's width.
      const gaps = 2 * (parseFloat(getComputedStyle(middle).columnGap) || 0);
      const free = contentWidth(middle) - command.offsetWidth - gaps;
      const zoneCapacity = (probe: HTMLElement, share: number) => {
        const width = splitOverview ? (stacksMiddleRow ? contentWidth(middle) : free * share)
          : contentWidth(probe.parentElement!);
        // A single group always has the existing fitted row / scroller; its
        // summary with a selector would be taller than the single card.
        // A focused opponent's paint row fits wrapped faces down to its
        // readable floor. Budgeting unzoomed faces hides cards before the
        // fitter ever gets to measure them. The viewer has a scrolling
        // middle row, so allow a second page of faces before using the
        // drawer. Its measured width already excludes the rail.
        const zoom = mode === "focused" && !splitOverview ? MIN_WRAPPED_ROW_ZOOM : 1;
        const heightZoom = mode === "full" ? MIN_WRAPPED_ROW_ZOOM : zoom;
        return Math.max(1, inlineGroupCapacity(width / zoom, area.clientHeight * middleFraction / heightZoom,
          probe.offsetWidth, probe.offsetHeight, ROW_GAP_PX));
      };
      // Read capacity from the layout that stays on screen: decide the fit and
      // the cells' min-widths first, so a one-line lands row is not measured as
      // the wrapped row it replaces (whose shorter creature lane skews capacity).
      const commitCapacity = () => {
        const aspect = battlefieldCardDisplay === "art_crop" ? ART_CROP_AR : FULL_CARD_AR;
        const laneWidth = contentWidth(lane);
        // Let BattlefieldRow measure the touch-spaced line before falling back
        // to a scrolling overview. It also accounts for melds and open piles.
        const railCapacity = (lane.hasAttribute("data-rail-padded") || (isPhone && mode === "focused" && !splitOverview)) && lane.clientHeight >= MINI_CARD_H
          ? railLineCapacity(laneWidth, aspect) : 0;
        const next = {
          lands: zoneCapacity(lands, landSupportRatio),
          support: zoneCapacity(support, 1 - landSupportRatio),
          creatures: Math.max(railCapacity, inlineGroupCapacity(laneWidth, lane.clientHeight, MINI_CARD_H * aspect, MINI_CARD_H, CREATURE_ROW_GAP_PX)),
        };
        setCapacity((prev) => prev.lands === next.lands && prev.support === next.support && prev.creatures === next.creatures ? prev : next);
      };
      // The editor adds fixed-width labels and moving reorder handles to
      // scrollWidth. Shrinking cards cannot make those fit. Measure again
      // when editing ends and only the actual row remains.
      if (flexEditMode) {
        commitCapacity();
        middle.style.transition = "";
        return;
      }
      const supportCell = support.parentElement!;
      // A wrapped support row takes height away from the creature lane.
      // Prefer a single line if it fits at a readable size next to the
      // lands and commander. Otherwise allow normal wrapping and scrolling.
      const besideRail = mode === "full" && !isCompactHeight && !!middle.closest("[data-rail-padded]");
      // The fixed-size commander label can extend farther past a smaller
      // card. Its overhang makes scrollWidth non-monotonic. For the single
      // line, measure the three flex tracks and their gaps in layout pixels.
      const tracks = [lands.parentElement!, supportCell, command];
      const measureWidth = (value: number) => {
        middle.style.setProperty("--middle-row-fit", String(value));
        if (!supportCell.style.minWidth) return middle.scrollWidth;
        return tracks.reduce((width, cell) => width + parseFloat(getComputedStyle(cell).width), gaps);
      };
      supportCell.style.minWidth = besideRail ? "max-content" : "";
      if (besideRail && measureWidth(MIN_WRAPPED_ROW_ZOOM) > middle.clientWidth + 1) {
        supportCell.style.removeProperty("min-width");
      }
      let fit = measureMiddleRowFit(middle.clientWidth, measureWidth);
      middle.style.setProperty("--middle-row-fit", String(fit));
      // The width fit reads the lands after they have wrapped, so it cannot see
      // them stacking into a column too tall for the seat. Where that cuts the
      // board off, a rail-padded row first tries shrinking the cards until
      // lands and support share one line; otherwise (or when that fit is below
      // the readable floor), keep the natural wrap and shrink the whole row
      // until the seat's height fits. If even MIN_HEIGHT_FIT overflows, keep
      // the width fit so the board scrolls as before.
      const scroller = middle.closest<HTMLElement>("[data-seat-rows-scroller]");
      const landCard = landCell.querySelector<HTMLElement>("[data-permanent-card]");
      // A stretched neighbouring cell inflates scrollHeight without wrapping
      // these cards, so detect wrapping from the cards' own rows: the tops of
      // a wrapped row span more than half a card's height.
      const cellWrapped = (cell: HTMLElement) => {
        const cards = Array.from(cell.querySelectorAll<HTMLElement>("[data-permanent-card]"));
        if (cards.length === 0) return false;
        const boxes = cards.map((card) => card.getBoundingClientRect());
        const top = Math.min(...boxes.map((box) => box.top));
        const bottom = Math.max(...boxes.map((box) => box.top));
        return bottom - top > boxes[0].height / 2;
      };
      const landsWrapped = cellWrapped(landCell);
      const supportWrapped = cellWrapped(supportCell);
      if (mode === "full" && !isCompactHeight && scroller
        && scroller.scrollHeight > scroller.clientHeight + 1
        && (landsWrapped || supportWrapped)) {
        let appliedOneLine = false;
        if (besideRail && landCard && landsWrapped) {
          const supportWidth = supportCell.style.minWidth;
          landCell.style.minWidth = supportCell.style.minWidth = "max-content";
          const oneLine = measureMiddleRowFit(middle.clientWidth, measureWidth);
          if (oneLine >= MIN_ONE_LINE_FIT && measureWidth(oneLine) <= middle.clientWidth + 1) {
            fit = oneLine;
            appliedOneLine = true;
          } else {
            landCell.style.minWidth = "";
            supportCell.style.minWidth = supportWidth;
            middle.style.setProperty("--middle-row-fit", String(fit));
          }
        }
        if (!appliedOneLine && scroller.scrollHeight > scroller.clientHeight + 1) {
          const fitsHeight = (value: number) => {
            middle.style.setProperty("--middle-row-fit", String(value));
            return scroller.scrollHeight <= scroller.clientHeight + 1;
          };
          // Never grow past the width fit: it already bounds how wide the
          // wrapped row may be.
          const overflowAt = (value: number) => {
            middle.style.setProperty("--middle-row-fit", String(value));
            return scroller.scrollHeight - scroller.clientHeight;
          };
          const overflowAtFit = overflowAt(fit);
          let low = Math.min(fit, MIN_HEIGHT_FIT);
          let high = fit;
          if (fitsHeight(low)) {
            for (let i = 0; i < 8; i++) {
              const mid = (low + high) / 2;
              if (fitsHeight(mid)) low = mid;
              else high = mid;
            }
            fit = low;
          } else if (overflowAt(low) <= overflowAtFit / 2) {
            // Even the floor leaves some overflow, but it removes most of it: the
            // rest of the board (creature rows) is what is tall. Take the floor
            // rather than leave the lands cut off by the full overflow. A board
            // where shrinking the middle row barely helps keeps its width fit.
            fit = low;
          }
        }
        middle.style.setProperty("--middle-row-fit", String(fit));
      }
      // The fit var and the cells' min-widths are now final (and the transition
      // is still off), so these readings come from the displayed layout.
      commitCapacity();
      middle.dataset.middleRowFit = String(fit);
      // Glide from the scale that was on screen; the first fit just appears.
      // The variable already holds the new fit (written with the transition off),
      // so a settled re-measure that changes nothing starts no transition.
      const glide = !first && shown !== "" && Math.abs(Number(shown) - fit) >= 1e-3;
      if (glide) middle.style.setProperty("--middle-row-fit", shown);
      void middle.offsetWidth;
      middle.style.transition = "";
      if (glide) middle.style.setProperty("--middle-row-fit", String(fit));
    };
    const onFitTransition = (event: TransitionEvent) => {
      if (event.target !== middle || event.propertyName !== "--middle-row-fit") return;
      if (event.type === "transitionrun") {
        gliding = true;
        return;
      }
      if (!gliding) return;
      // A cancel can be measure() cutting the glide it is replacing. If a newer
      // glide (or the one this event belongs to) is still running, its own end
      // or cancel settles the question; measuring here would cut it short.
      if (fitTransitionRunning()) return;
      gliding = false;
      measure();
    };
    middle.addEventListener("transitionrun", onFitTransition);
    middle.addEventListener("transitionend", onFitTransition);
    middle.addEventListener("transitioncancel", onFitTransition);
    measure();
    // A measurement can resize the very card probes being observed. Batch
    // those probes outside the ResizeObserver delivery cycle.
    let frame = 0;
    const observer = typeof ResizeObserver === "undefined" ? null : new ResizeObserver(() => {
      frame ||= requestAnimationFrame(() => {
        frame = 0;
        // Defer only while a fit transition is actually running. A lost end
        // event must not leave gliding stuck true; with no running transition
        // the flag clears here.
        if (fitTransitionRunning()) return;
        gliding = false;
        measure();
      });
    });
    if (observer) for (const node of [area, middle, command, lane, lands, support, support.parentElement!]) observer.observe(node);
    return () => {
      observer?.disconnect();
      cancelAnimationFrame(frame);
      middle.removeEventListener("transitionrun", onFitTransition);
      middle.removeEventListener("transitionend", onFitTransition);
      middle.removeEventListener("transitioncancel", onFitTransition);
    };
  }, [hasSeat, seatIds, flexEditMode, mode, splitOverview, stacksMiddleRow, middleFraction, landSupportRatio, battlefieldCardDisplay, isPhone, isCompactHeight]);
  // The fit tries full size again as each turn begins and as each end of combat step begins, an added combat's too (CR 511.1,
  // CR 500.8), so a seat a misread look left small does not stay small for the rest of the game. Both counts are the engine's:
  // the turn, and how many end of combat steps have begun in it. A combat an effect ends early has no such step (CR 724.2e):
  // the next turn retries.
  const quietAt = gameState ? `${gameState.turn_number}:${gameState.steps_started_this_turn?.EndCombat ?? 0}` : "";
  // The seat's element exists only once there is a game and the area is not the compact strip.
  useFitSeatZoom(seatContentRef, (splitOverview || fitSeat) && Boolean(gameState) && mode !== "compact", seatIds, quietAt);
  // The action rail docks over the viewer's board: its rows lay out beside it.
  useRailFootprintReserve(seatContentRef, mode === "full" && Boolean(gameState), playerId);

  if (!gameState) return null;

  // Compact mode renders a condensed strip
  if (mode === "compact") {
    return (
      <CompactStrip
        playerId={playerId}
        onClick={onFocus}
        isActive={isActive}
      />
    );
  }

  const player = gameState.players[playerId];
  const isEliminated = player?.is_eliminated ?? false;
  // CR 702.26-style player phasing: while phased out, dim the player area
  // to mirror the engine-side exclusion (targeting/damage/attack/SBA). Use
  // the same visual treatment as elimination for consistency.
  const isPhasedOut = player?.status?.type === "PhasedOut";
  const isMirrored = mode === "focused";
  const constrainOpponentRows = isMirrored && !splitOverview;
  // Reserve the largest painted bounds during BOTH tap and untap, not just
  // the resting pose. Resolve dimensions inside each row's own CSS context.
  const tapAngle = permanentTapAngle(isCompactHeight, tapRotation);
  const faceVar = battlefieldCardDisplay === "art_crop" ? "--art-crop" : "--card";
  const opponentRowsHeightFraction = middleFraction;
  const probeStyle = { width: `var(${faceVar}-w)`, height: `var(${faceVar}-h)` };
  const tapPadding = (row: "lands" | "support" | "other", groups: GroupedPermanent[]): CSSProperties => {
    const scale = groups.reduce((largest, group) => Math.max(largest, groupCardScale(group)), 1);
    const starts = ["0px"];
    const ends = ["0px"];
    const inlines = ["0px"];
    let rotations = 1;
    let hasAttachments = false;
    let layoutBlock = 0;
    for (const group of groups) {
      // Staggered/expanded copies already reserve their offsets in layout.
      // Inspect every member, not just the collapsed representative.
      if (group.count >= GROUP_COLLAPSE_THRESHOLD) {
        const badge = `calc(${PERMANENT_BADGE_OUTSET_PX}px * var(--deco-scale, var(--screen-scale)))`;
        starts.push(badge);
        ends.push(badge);
        inlines.push(badge);
      }
      for (const id of group.ids) {
        const paint = permanentPaintEnvelope(id, gameState.objects, gameState.derived, battlefieldCardDisplay, showKeywordStrip, groupCardScale(group), tapAngle);
        starts.push(paint.blockStart);
        ends.push(paint.blockEnd);
        inlines.push(paint.inline);
        rotations = Math.max(rotations, paint.rotations);
        hasAttachments ||= paint.hasAttachments;
        layoutBlock = Math.max(layoutBlock, paint.layoutBlock);
      }
    }
    const tapClearance = tapSweepClearance(faceVar, tapAngle * rotations);
    const blockStart = `calc(${tapClearance.block} * ${scale} + max(${starts.join(", ")}))`;
    const blockEnd = `calc(${tapClearance.block} * ${scale} + max(${ends.join(", ")}))`;
    // A quarter turn peaks on the diagonal even for an unadorned face.
    // Fit one swept line (including BattlefieldRow's 8px slack) before the
    // spring starts. The other row keeps Card Size and scrolls as before.
    const fitSweep = hasAttachments || (row !== "other" && tapAngle > 45);
    const paintHeight = `calc(var(${faceVar}-h) * ${scale} + ${layoutBlock}px * var(--deco-scale, var(--screen-scale)) + 8px + ${blockStart} + ${blockEnd})`;
    return {
      paddingBlockStart: blockStart,
      paddingBlockEnd: blockEnd,
      // The scroller resolves this length in an unzoomed probe, then applies
      // numeric zoom to fit the entire footprint (fixed peeks/controls too).
      // No length/length CSS arithmetic: Firefox/WebKit cannot resolve it.
      "--opponent-paint-height": fitSweep ? paintHeight : undefined,
      // The scroller clips horizontally too. Keep the old lands gutter as a
      // floor. Fixed-pixel attachment/badge offsets must not shrink with cards.
      paddingInline: `max(0.5rem, calc(${tapClearance.inline} * ${scale} + max(${inlines.join(", ")})))`,
    } as CSSProperties;
  };
  // The focused opponent's Battle row sits above the middle row, in the strip the
  // page-drawn command dock reaches down into. It is right-aligned, so it keeps
  // the dock's width and a gap clear on top of its own tap clearance.
  const commandDockReserve = commandReserve != null && commandReserve.w > 0 ? commandReserve.w + 8 : 0;
  const otherPaintStyle = constrainOpponentRows ? tapPadding("other", battlefieldView?.other ?? []) : undefined;
  // The viewer's own area (mode "full"). Only this area exposes the lands↔support
  // boundary markers so the editor grabs a single, predictable divider — the
  // ratio it sets is global, so every area reflows in step.
  const isOwnArea = mode === "full";
  const partitioned = battlefieldView;

  const creatures = creatureOverride ?? partitioned?.creatures ?? [];
  // User-chosen per-cell content alignment (left/center/right), defaulting to the
  // prior hardcoded lands-left / support-right. The justify class is the only
  // part that varies; the wrap/cross-axis classes are fixed. (`cellAlign` is read
  // above with the other hooks.)
  const landsJustify = JUSTIFY_CLASS[cellAlign?.lands ?? DEFAULT_CELL_ALIGN.lands];
  const supportJustify = JUSTIFY_CLASS[cellAlign?.support ?? DEFAULT_CELL_ALIGN.support];
  const landAlignClass = isCompactHeight
    ? `flex-nowrap items-center ${landsJustify}`
    : `flex-wrap items-center content-center ${landsJustify}`;
  // Support cluster mirrors the lands column: one wrapping row that wraps only
  // when crowded (cards shrink with count via supportStyle).
  const supportAlignClass = isCompactHeight
    ? `flex-nowrap items-center ${supportJustify}`
    : `flex-wrap items-center content-center ${supportJustify}`;

  const landCount = partitioned?.lands.length ?? 0;
  // Count the full support cluster (enchantments/artifacts + planeswalkers) so
  // zoneScale shrinks the cards as it fills — mirroring lands. Counting only
  // `support` left the planeswalkers unscaled and overflowing the column.
  const supportLen = partitioned?.support.length ?? 0;
  const planeswalkerLen = partitioned?.planeswalkers.length ?? 0;
  const supportCount = supportLen + planeswalkerLen;
  // Divider sits at the enchantment/artifact → planeswalker boundary within the
  // single combined support row, but only when both sub-clusters are present.
  const supportDividerIndex = supportLen > 0 && planeswalkerLen > 0 ? supportLen : undefined;
  const landBase = isCompactHeight ? LAND_BASE_SCALE_COMPACT : LAND_BASE_SCALE;
  const supportBase = isCompactHeight ? OTHER_BASE_SCALE_COMPACT : OTHER_BASE_SCALE;
  const landStyle = zoneStyle(zoneScale(landBase, landCount));
  const supportStyle = zoneStyle(zoneScale(supportBase, supportCount));

  // Middle row of three reorderable cells — lands, support, command. The lands
  // and support tracks split the row by `landSupportRatio` (flexGrow); command
  // is `shrink-0`. The HUD gets its own band (`hudBand`) adjacent to this row.
  // Each cell is described once and rendered either plain or wrapped in a
  // Reorder.Item, so reordering never duplicates the cell markup.
  const middleCells: Record<MiddleCell, MiddleCellDescriptor> = {
    lands: {
      // `flexGrow` overrides `flex-1`'s grow so the lands/support boundary sits
      // at the stored ratio; shrink/basis from `flex-1` are unchanged.
      className: `z-10 flex gap-2 pl-2 ${middleCellWidth} flex-1 ${landAlignClass}`,
      style: { ...landStyle, flexGrow: landSupportRatio },
      debugLabel: "Lands",
      flexZone: isOwnArea ? "lands-col" : undefined,
      labelKey: "battlefieldOverflow.lands.label",
      editClass: "ring-2 ring-emerald-400/70 bg-emerald-400/10",
      badgeClass: "bg-emerald-400",
      content: (
        <>
        <span ref={landProbe} aria-hidden className="pointer-events-none invisible absolute" style={probeStyle} />
        <BattlefieldZoneOverflow
          groups={partitioned?.lands ?? []}
          zone="lands"
          side="left"
          capacity={capacity.lands}
          className="justify-start px-0"
          showCollapseControl={isOwnArea}
          splitOverview={splitOverview}
          renderInlineRow={constrainOpponentRows && landCount > 0 ? (row) => (
            <OpponentPaintRow row="lands" style={tapPadding("lands", partitioned?.lands ?? [])} heightFraction={opponentRowsHeightFraction} fitActual>
              {row}
            </OpponentPaintRow>
          ) : undefined}
        />
        </>
      ),
    },
    // Support cluster: artifacts/enchantments + planeswalkers in ONE wrapping row
    // (mirrors the lands column). A thin divider (`supportDividerIndex`) separates
    // the two sub-clusters without stacking them onto a second row.
    support: {
      className: `z-10 flex gap-2 ${middleCellWidth} flex-1 ${supportAlignClass}`,
      style: { ...supportStyle, flexGrow: 1 - landSupportRatio },
      debugLabel: "Support",
      flexZone: isOwnArea ? "support-col" : undefined,
      labelKey: "battlefieldOverflow.support.label",
      editClass: "ring-2 ring-violet-400/70 bg-violet-400/10",
      badgeClass: "bg-violet-400",
      content: (
        <>
        <span ref={supportProbe} aria-hidden className="pointer-events-none invisible absolute" style={probeStyle} />
        <BattlefieldZoneOverflow
          groups={supportGroups}
          zone="support"
          side="right"
          capacity={capacity.support}
          dividerBeforeIndex={supportDividerIndex}
          className="justify-end px-0"
          showCollapseControl={isOwnArea}
          splitOverview={splitOverview}
          renderInlineRow={constrainOpponentRows && supportCount > 0 ? (row) => (
            <OpponentPaintRow row="support" style={tapPadding("support", supportGroups)} heightFraction={opponentRowsHeightFraction} fitActual>
              {row}
            </OpponentPaintRow>
          ) : undefined}
        />
        </>
      ),
    },
    // Command zone (CR 408) — `shrink-0` so it claims only its content width.
    // CommandDock renders null when empty, collapsing the cell to nothing.
    command: {
      className: "relative z-10 flex shrink-0 items-center self-center pr-2 has-[[data-command-card-carried]]:z-40",
      debugLabel: "Command",
      labelKey: "zone.commandZone",
      editClass: "ring-2 ring-amber-400/70 bg-amber-400/10",
      badgeClass: "bg-amber-400",
      // The page draws the opponent's dock under their piles: this cell stays empty and the middle
      // row below keeps the dock's width clear instead, so a reordered cell cannot slide under it.
      content: commandReserve ? null : (
        <CommandDock
          playerId={playerId}
          isMirrored={isMirrored}
          splitOverview={splitOverview}
        />
      ),
    },
  };

  // Resolve the stored order, guarding against a corrupt/partial value.
  const middleOrder: MiddleCell[] =
    storedMiddleOrder && storedMiddleOrder.length === 3
      ? storedMiddleOrder
      : [...DEFAULT_MIDDLE_ROW_ORDER];
  // The lands↔support width grip lives on the seam between them — only when they
  // are adjacent (no cell reordered between). It rides the left cell of the pair.
  const landsIdx = middleOrder.indexOf("lands");
  const supportIdx = middleOrder.indexOf("support");
  const dividerCell: MiddleCell | null =
    Math.abs(landsIdx - supportIdx) === 1 ? (landsIdx < supportIdx ? "lands" : "support") : null;
  // Split panes get MORE row gap, not less — at a third-width the bands crowd
  // each other visually, so breathing room does the de-cluttering.
  const middleRowGap = "gap-2";
  // Focused opponents keep preference-sized cards in one bounded viewport for
  // every row above creatures. The HUD remains outside the scroller.
  const middleRowClass = `flex min-h-0 min-w-0 items-stretch justify-between ${stacksMiddleRow ? "flex-wrap " : ""}${middleRowGap}`;
  // Drag-to-reorder is enabled only in the viewer's own area while editing; the
  // resulting order persists globally and applies to every area (incl. plain
  // render below). Framer's Reorder distinguishes a drag from a tap, so cards
  // stay tappable.
  const middleRow =
    isOwnArea && flexEditMode ? (
      <Reorder.Group
        as="div"
        axis="x"
        values={middleOrder}
        onReorder={setFlexMiddleRowOrder}
        className={middleRowClass}
        data-debug-label="Middle Row"
      >
        {middleOrder.map((key) => (
          <MiddleRowCell
            key={key}
            cellKey={key}
            cell={middleCells[key]}
            label={t(middleCells[key].labelKey)}
            isDivider={key === dividerCell}
            // Command is content-width (shrink-0) — no free space to justify
            // within — so only lands/support get the alignment control.
            alignable={key !== "command"}
            columnResizing={columnResizing}
            onResizeStart={() => setColumnResizing(true)}
            onResizeEnd={() => setColumnResizing(false)}
          />
        ))}
      </Reorder.Group>
    ) : (
      <div
        className={middleRowClass}
        style={commandReserve && commandReserve.w > 0 ? { paddingRight: commandReserve.w + 8 } : undefined}
        data-debug-label="Middle Row"
        data-tap-through={mode === "full" ? "" : undefined}
        // A split pane's opponent rows have no rows viewport: the hint keeps clear
        // of the cards in this row (the focused viewport is protected whole).
        data-opponent-cards={isMirrored && !constrainOpponentRows ? "" : undefined}
      >
        {middleOrder.map((key) => {
          const cell = middleCells[key];
          return (
            <div
              key={key}
              className={cell.className}
              style={cell.style}
              data-debug-label={cell.debugLabel}
              data-command-cell={key === "command" ? "" : undefined}
              data-flex-zone={cell.flexZone}
              data-tap-through={mode === "full" ? "" : undefined}
            >
              {cell.content}
            </div>
          );
        })}
      </div>
    );

  // Player HUD (life, mana, phase arrows) overlaid below the middle row rather
  // than wedged into its own column or lane. As a content-width absolute overlay
  // it consumes zero vertical space, so the flex-1 creature row keeps its full
  // height, and the box hugs the HUD instead of spanning the row. Centered
  // horizontally (`left-1/2 -translate-x-1/2`) and dropped below the middle
  // row for the player (`top-[165%] -translate-y-full`); the focused opponent
  // uses the vertical mirror (`bottom-[130%] translate-y-full`) so the HUD sits
  // just above its middle row. z-20 keeps it
  // above resting cards (lands/support are z-10) but below a hovered card
  // (PermanentCard lifts to z-60), so a card slides over the HUD on hover.
  // The player's own HUD is a shared-global widget; a HUD in `focused` mode is
  // the 1v1 opponent (multiplayer routes its opponent HUD through GameBoard
  // instead), keyed by the "oneVsOne" table size.
  const hudTarget: DraggableTarget =
    mode === "full"
      ? { kind: "widget", key: "playerHud" }
      : { kind: "opponentHud", tableSize: "oneVsOne" };
  const hudBand = hud ? (
    <div
      className={`absolute left-1/2 z-20 -translate-x-1/2 ${isMirrored ? "top-[max(-30%,calc(-1*var(--hud-headroom,0px)))]" : "bottom-0"}`}
      data-debug-label="HUD"
      {...(mode === "full" ? { "data-player-hud-anchor": "" } : {})}
      // The local plate is centred on the hand, which reserves the corner
      // column on its right and the pile cluster on its left, so the plate
      // moves by half the difference. On a narrow board (the docked game log)
      // it stops short of half, so the phase row stays inside the left edge.
      // Opponent HUDs keep the board centre.
      style={mode === "full"
        ? {
          marginLeft: "calc(max(calc((var(--hand-piles-reserve, 0px) - var(--corner-hand-reserve, 0px)) / 2), min(0px, calc(14rem - 50vw + var(--game-log-width, 0px) / 2))) - var(--rail-shift, 0px))",
          // This plate is always bottom-anchored (mode "full" implies !isMirrored):
          // with top:auto, a marginTop here gets absorbed by the solved 'top' and
          // never moves the box (Astra F3, 2026-12-14). Tailwind v4's own
          // -translate-x-1/2 on this element compiles to the standalone `translate`
          // property, so overriding it here must repeat the -50% centering too.
          translate: "-50% var(--rail-drop, 0px)",
        }
        : undefined}
    >
      {/* Inner node owns the drag offset so the outer `-translate-x-1/2`
          centering transform is never clobbered. */}
      <DraggableWidget
        target={hudTarget}
        flexZone={mode === "full" ? "playerHud" : "opponentHud"}
      >
        {hud}
      </DraggableWidget>
    </div>
  ) : null;

  const areaGap = splitOverview ? "gap-2.5" : isCompactHeight ? "gap-0.5" : "gap-2";
  const verticalPlacement = mode === "full"
    ? isCompactHeight ? "pt-0 pb-0.5" : "py-1"
    : splitOverview
      ? "justify-start py-1"
      : isCompactHeight ? "justify-end py-0" : "justify-end py-1";
  const mirroredCreatureAlign = "items-end";

  return (
    <div
      className={`relative flex min-h-0 min-w-0 flex-1 overflow-visible transition-[box-shadow,opacity] duration-300 motion-reduce:transition-none ${
        isEliminated
          ? "opacity-40 grayscale"
          : isPhasedOut
            ? "opacity-70"
            : turnInProgress && !turnActive
              ? "opacity-[0.82]"
              : ""
      }`}
      data-testid={`player-area-${playerId}`}
      data-play-surface={playerId}
      data-middle-row-motion={animationsOn ? undefined : "off"}
      // The viewer's board box reaches over the top of the hand: its empty
      // layout boxes let taps through to the cards.
      data-tap-through={mode === "full" ? "" : undefined}
      data-turn-active={turnActive ? "true" : undefined}
      data-phased-out={isPhasedOut ? "true" : undefined}
      // Turn mark: a soft glow in the seat's own colour, with no hard line, as an
      // inset shadow. Shadow-only, so the frame never eats a card click. In split
      // view the enclosing `OpponentSeatPane` draws the frame around the whole
      // seat (header included). The viewer's own area carries none: the hand
      // reaches up over its bottom edge, and the plate and table wash say whose
      // turn it is.
      style={turnActive && !splitOverview && mode !== "full"
        ? { boxShadow: `inset 0 0 34px 6px ${seatColor}40`, borderRadius: "10px" }
        : undefined}
    >
      <div
        ref={seatContentRef}
        style={mode === "full" && !isCompactHeight
          ? { paddingBottom: "max(var(--seat-bottom-floor), var(--local-hand-gap, var(--local-hand-clearance, 0px)))" } : undefined}
        data-fit-middle-row={fitSeat && isCompactHeight ? "" : undefined}
        data-tap-through={mode === "full" ? "" : undefined}
        // The floor keeps a tapped card's turned corner and outline inside the battlefield's clip. A phone has no resting hand
        // over the field, and its rows are tight, so it keeps the old 4px.
        className={`flex min-h-0 min-w-0 flex-1 flex-col px-1 [--seat-bottom-floor:4px] min-[640px]:[--seat-bottom-floor:calc(12px*var(--screen-scale,1))] ${areaGap} ${verticalPlacement}`}
      >
        {isMirrored ? (
          <>
            {!constrainOpponentRows && <BattlefieldRow groups={partitioned?.other ?? []} rowType="other" opponentCards />}
            <div
              className={`relative ${constrainOpponentRows ? "flex min-h-0 flex-col" : isCompactHeight ? "min-h-0 max-h-[40%]" : "shrink-0"}`}
              style={constrainOpponentRows ? { maxHeight: `${opponentRowsHeightFraction * 100}%` } : undefined}
            >
              {constrainOpponentRows ? (
                <SeatRowsScroller gap={areaGap} opponent dockReserve={commandDockReserve}>
                  {(partitioned?.other.length ?? 0) > 0 && (
                    // The dock reaches this row from above. The reserve is outside the row, so the
                    // row's fit zoom does not shrink it, and it adds to the row's own tap clearance.
                    <div style={commandDockReserve > 0 ? { paddingRight: commandDockReserve } : undefined}>
                      <OpponentPaintRow row="other" style={otherPaintStyle ?? {}} heightFraction={opponentRowsHeightFraction}>
                        <BattlefieldRow groups={partitioned?.other ?? []} rowType="other" reserveBlock={false} />
                      </OpponentPaintRow>
                    </div>
                  )}
                  {middleRow}
                </SeatRowsScroller>
              ) : middleRow}
              {hudBand}
            </div>
            <div
              className={`flex min-h-0 flex-1 ${mirroredCreatureAlign} px-2`}
              data-debug-label="Opp Creatures"
              ref={creatureLane}
              data-creature-row=""
              // A dock tall enough to hang over this row would cover its right end, regroup button included.
              style={commandReserve?.reachesCreatures && commandDockReserve > 0 ? { paddingRight: commandDockReserve } : undefined}
            >
              <BattlefieldZoneOverflow
                groups={creatures}
                zone="creatures"
                capacity={capacity.creatures}
                side="left"
                className="w-full"
                splitOverview={splitOverview}
                opponentCards
              />
            </div>
          </>
        ) : (
          <>
            <div ref={creatureLane} className="min-h-0 flex-1 px-2 [--tilt-away:1]" data-debug-label="Creatures" data-rail-yield={isOwnArea ? "" : undefined}>
              <BattlefieldZoneOverflow
                groups={creatures}
                zone="creatures"
                capacity={capacity.creatures}
                side="left"
              />
            </div>
            <div
              data-tap-through={mode === "full" ? "" : undefined}
              data-rail-yield={isOwnArea ? "" : undefined}
              className="relative flex min-h-0 flex-col"
              // Let a natural middle row use the space left by one line
              // of creatures before clipping cards into a scrollport.
              style={{ maxHeight: isCompactHeight || creatures.length > 3
                ? `${opponentRowsHeightFraction * 100}%`
                : `max(50%, calc(100% - ${creatures.length ? MINI_CARD_H + ROW_GAP_PX : 0}px))` }}
            >
              {/* One data-rail-yield on this wrapper (not nested per-row): it covers middleRow,
                  the other row and hudBand together so useRailFootprintReserve pads this whole
                  block as a unit, rather than double-counting a row inside an already-padded row. */}
              <SeatRowsScroller gap={areaGap}>
                {middleRow}
                {(partitioned?.other.length ?? 0) > 0 && <BattlefieldRow groups={partitioned?.other ?? []} rowType="other" />}
              </SeatRowsScroller>
              {hudBand}
            </div>
          </>
        )}
      </div>
      {/* Eliminated badge */}
      {isEliminated && (
        <div className="absolute inset-0 z-30 flex items-center justify-center pointer-events-none">
          <span className="rounded-lg bg-red-900/80 px-4 py-2 text-lg font-bold text-red-200">
            {t("player.eliminated")}
          </span>
        </div>
      )}
      {/* Phased-out tint overlay + badge (CR 702.26-style player phasing).
          Translucent blue evokes the "ethereal plane" reading of phasing and
          is a stronger signal than dim-alone, which overlaps with tap/grayed
          states. `pointer-events-none` preserves card hover/click semantics —
          interactivity gating is an engine concern, not a visual one. */}
      {isPhasedOut && !isEliminated && (
        <>
          <div className="absolute inset-0 z-20 bg-sky-500/25 mix-blend-screen pointer-events-none" />
          <div className="absolute inset-0 z-30 flex items-center justify-center pointer-events-none">
            <span className="rounded-lg bg-indigo-900/80 px-4 py-2 text-lg font-bold text-indigo-200">
              {t("player.phasedOut")}
            </span>
          </div>
        </>
      )}
    </div>
  );
}
