import { useContext, useEffect, useId, useLayoutEffect, useMemo, useRef, useState } from "react";
import { createPortal } from "react-dom";

import { useGameStore } from "../../stores/gameStore.ts";
import { flightVeilCovers, useAnimationStore } from "../../stores/animationStore.ts";
import { usePreferencesStore } from "../../stores/preferencesStore.ts";
import { objectAnchorSelector } from "../../utils/objectAnchorSelector.ts";
import { visibleRect } from "../../utils/visibleRect.ts";
import { getArcPath } from "../targeting/arcPath.ts";
import { drawnPendingCastHold } from "../../animation/stackAnchor.ts";
import { attachedHosts } from "../../animation/cardAttach.ts";
import { StackPanelLeavingContext } from "./stackPanelLeaving.ts";
import type { ObjectId, StackEntry, StackEntryDisplay } from "../../adapter/types.ts";

interface StackTargetArcsProps {
  stack: StackEntry[];
  activeEntryId: ObjectId | null;
  isCollapsed: boolean;
  detailsByEntry: Record<string, StackEntryDisplay>;
  stackEntryRepresentatives: Map<ObjectId, ObjectId>;
}

// ── Types ────────────────────────────────────────────────────────────────

interface ArcDatum {
  key: string;
  stackEntryId: ObjectId;
  /** The card the entry is, or whose ability it is. */
  sourceObjectId: ObjectId;
  targetIndex: number;
  sourceSelector: string;
  targetSelector: string;
  targetObjectId?: ObjectId;
  /** The source is the drawn pending-cast hold standing in for the entry. */
  heldPendingCast?: boolean;
}

interface ArcPosition {
  from: { x: number; y: number };
  to: { x: number; y: number };
}

const NO_POST_TARGET_SLOTS: Readonly<Record<string, StackEntryDisplay>> = {};

/** The engine's `current` flag is the only authority for target identity. A
 *  veiled target also hides if the post snapshot drops its entry or slot. */
function targetDepartsInFlight(
  target: ArcDatum,
  veiledIds: ReadonlySet<number>,
  postTargetSlots: Readonly<Record<string, StackEntryDisplay>>,
): boolean {
  if (target.targetObjectId === undefined || !veiledIds.has(target.targetObjectId)) return false;
  const postSlot = postTargetSlots[String(target.stackEntryId)]?.targets?.[target.targetIndex];
  return !postSlot || postSlot.current === false;
}

// ── Colors ───────────────────────────────────────────────────────────────

const GOLD = "#C9B037";
const MUTED = "#9CA3AF";

// ── Component ────────────────────────────────────────────────────────────

export function StackTargetArcs({
  stack,
  activeEntryId,
  isCollapsed,
  detailsByEntry,
  stackEntryRepresentatives,
}: StackTargetArcsProps) {
  const vfxQuality = usePreferencesStore((s) => s.vfxQuality);
  const veiledIds = useAnimationStore((s) => s.flightVeiledObjectIds);
  const flightVeilScopes = useAnimationStore((s) => s.flightVeilScopes);
  const postTargetSlots = useAnimationStore((s) => s.animationNewState === null
    ? null
    : s.animationNewState.derived?.stack_entry_details ?? NO_POST_TARGET_SLOTS);
  // A hold reveals itself when its cast flight lands without changing the veil
  // it already holds in common with the flight, so re-read the hold on the
  // hold's own reveal tick rather than waiting for an unrelated render.
  useAnimationStore((s) => s.pendingCastHoldShownAt);
  const isMinimal = vfxQuality === "minimal";
  const panelLeaving = useContext(StackPanelLeavingContext);

  const uid = useId();
  const glowId = `stack-arc-glow-${uid}`;
  const arrowActiveId = `stack-arrow-active-${uid}`;
  const arrowInactiveId = `stack-arrow-inactive-${uid}`;

  // A held copy for a pending cast is the card drawn in place of its veiled
  // stack entry; the arc's source follows the copy that is shown.
  const heldEntryIds = stack
    .filter((entry) => drawnPendingCastHold(entry.id) !== null)
    .map((entry) => entry.id)
    .join(" ");

  // Build arc data for all stack entries that have targets
  const arcData = useMemo(() => {
    const result: ArcDatum[] = [];
    const heldEntries = new Set(heldEntryIds === "" ? [] : heldEntryIds.split(" ").map(Number));
    for (const entry of stack) {
      const targets = detailsByEntry[String(entry.id)]?.targets ?? [];
      const held = heldEntries.has(entry.id);
      for (const [i, { target, current }] of targets.entries()) {
        // A stale engine slot never draws an arrow, including on late mount.
        if (current === false) continue;
        let targetSelector: string;
        let targetObjectId: ObjectId | undefined;
        if ("Object" in target) {
          targetObjectId = target.Object;
          const representative = stackEntryRepresentatives.get(target.Object);
          targetSelector = representative != null
            ? `[data-stack-entry="${representative}"]`
            : objectAnchorSelector(target.Object);
        } else {
          targetSelector = `[data-player-hud="${target.Player}"]`;
        }
        result.push({
          key: `${entry.id}-${i}`,
          stackEntryId: entry.id,
          sourceObjectId: entry.source_id,
          targetIndex: i,
          sourceSelector: held ? `[data-pending-cast-hold="${entry.id}"]` : `[data-stack-entry="${entry.id}"]`,
          targetSelector,
          ...(targetObjectId !== undefined && { targetObjectId }),
          ...(held && { heldPendingCast: true }),
        });
      }
    }
    return result;
  }, [detailsByEntry, heldEntryIds, stack, stackEntryRepresentatives]);

  // A row leaving with a departing panel stays hidden for its whole exit once
  // veiled (useFlightVeil). Its arrow follows the same latch: remember which
  // entries were veiled during the exit so a landing does not redraw the arrow
  // from a row that stays invisible until the panel is gone.
  const exitVeiledEntries = useRef<Set<ObjectId>>(new Set());
  useLayoutEffect(() => {
    if (!panelLeaving) {
      if (exitVeiledEntries.current.size > 0) exitVeiledEntries.current = new Set();
      return;
    }
    const veilState = { flightVeiledObjectIds: veiledIds, flightVeilScopes };
    for (const arc of arcData) {
      if (flightVeilCovers(veilState, arc.stackEntryId, "Stack")) exitVeiledEntries.current.add(arc.stackEntryId);
    }
  }, [arcData, flightVeilScopes, panelLeaving, veiledIds]);

  // Only a presented attachment change takes the arrow with it.
  const attachedKeys = useGameStore((s) => {
    if (!panelLeaving || !s.gameState || !s.eventsPresented || s.pendingUndoId !== null) return "";
    const hosts = attachedHosts(s.events, s.gameState);
    return arcData.filter(({ sourceObjectId, targetObjectId }) =>
      targetObjectId !== undefined && hosts.get(sourceObjectId) === targetObjectId,
    ).map(({ key }) => key).join(" ");
  });

  // Carry target suppression from the last live render into the exit, then
  // latch it until the retained rows are gone, even after the flight releases.
  const exitDepartedArcs = useRef<ReadonlySet<string> | null>(null);
  const latched = panelLeaving ? exitDepartedArcs.current : null;
  const departureInFlight = postTargetSlots !== null && veiledIds.size > 0;
  // Keep the arc list stable until the answer changes: a new list restarts polling.
  const attached = new Set(attachedKeys.split(" "));
  const departedKeys = latched || departureInFlight || attachedKeys !== ""
    ? arcData.filter((arc) =>
        latched?.has(arc.key) || attached.has(arc.key) || (departureInFlight && targetDepartsInFlight(arc, veiledIds, postTargetSlots)),
      ).map((arc) => arc.key).join(" ")
    : "";
  const departed = useMemo(() => departedKeys === "" ? null : new Set(departedKeys.split(" ")), [departedKeys]);
  useLayoutEffect(() => {
    exitDepartedArcs.current = departed;
  }, [departed]);
  const drawnArcs = useMemo(() => departed ? arcData.filter((arc) => !departed.has(arc.key)) : arcData, [arcData, departed]);

  // A departed card's pile also answers for its id: a leaving panel keeps the ends it had.
  const positions = useStackArcPositions(drawnArcs, panelLeaving);

  if (isCollapsed || drawnArcs.length === 0) return null;

  return createPortal(
    <svg
      className="pointer-events-none fixed inset-0"
      style={{ zIndex: 35 }}
      width="100%"
      height="100%"
    >
      <defs>
        {!isMinimal && (
          <filter id={glowId}>
            <feGaussianBlur stdDeviation="3" result="blur" />
            <feMerge>
              <feMergeNode in="blur" />
              <feMergeNode in="SourceGraphic" />
            </feMerge>
          </filter>
        )}
        <marker
          id={arrowActiveId}
          markerWidth="8"
          markerHeight="6"
          refX="8"
          refY="3"
          orient="auto"
        >
          <path d="M0,0 L8,3 L0,6 Z" fill={GOLD} />
        </marker>
        <marker
          id={arrowInactiveId}
          markerWidth="8"
          markerHeight="6"
          refX="8"
          refY="3"
          orient="auto"
        >
          <path d="M0,0 L8,3 L0,6 Z" fill={MUTED} opacity={0.5} />
        </marker>
      </defs>
      {drawnArcs.map((arc) => {
        // A hold veil covers the entry only because the drawn copy replaced it;
        // a real flight (whose hold copy is hidden) still hides the arc.
        const held = arc.heldPendingCast === true && drawnPendingCastHold(arc.stackEntryId) !== null;
        if (!held && flightVeilCovers({ flightVeiledObjectIds: veiledIds, flightVeilScopes }, arc.stackEntryId, "Stack")) return null;
        if (panelLeaving && exitVeiledEntries.current.has(arc.stackEntryId)) return null;
        const pos = positions.get(arc.key);
        if (!pos) return null;
        const isActive = arc.stackEntryId === activeEntryId;
        const d = getArcPath(pos.from, pos.to);
        return (
          <path
            key={arc.key}
            d={d}
            stroke={isActive ? GOLD : MUTED}
            strokeWidth={isActive ? 2.5 : 1.5}
            fill="none"
            opacity={isActive ? 1 : 0.25}
            filter={isActive && !isMinimal ? `url(#${glowId})` : undefined}
            markerEnd={`url(#${isActive ? arrowActiveId : arrowInactiveId})`}
          />
        );
      })}
    </svg>,
    document.body,
  );
}

// ── RAF position polling (specialized for heterogeneous selectors) ───────

/** Whether an end's centre sits more than `px` from where it was. */
function centreMoved(prev: DOMRect | undefined, rect: DOMRect, px: number): boolean {
  return !prev ||
    Math.abs((prev.left + prev.width / 2) - (rect.left + rect.width / 2)) > px ||
    Math.abs((prev.top + prev.height / 2) - (rect.top + rect.height / 2)) > px;
}

function useStackArcPositions(arcs: ArcDatum[], frozen: boolean): Map<string, ArcPosition> {
  const [positions, setPositions] = useState<Map<string, ArcPosition>>(new Map());
  const prevRectsRef = useRef<Map<string, DOMRect>>(new Map());
  const stableCountRef = useRef(0);

  useEffect(() => {
    if (frozen) return;
    if (arcs.length === 0) {
      setPositions(new Map());
      return;
    }

    stableCountRef.current = 0;
    prevRectsRef.current = new Map();
    let lastFrameRects = new Map<string, DOMRect>();
    let rafId = 0;

    function poll() {
      const currentRects = new Map<string, DOMRect>();
      let changed = false;
      let moving = false;

      // Collect all unique selectors and their rects
      for (const arc of arcs) {
        for (const selector of [arc.sourceSelector, arc.targetSelector]) {
          if (currentRects.has(selector)) continue;
          const el = document.querySelector(selector);
          if (!el) continue;
          const rect = visibleRect(el);
          currentRects.set(selector, rect);
          const prev = prevRectsRef.current.get(selector);
          if (
            !prev ||
            Math.abs(prev.left - rect.left) > 0.5 ||
            Math.abs(prev.top - rect.top) > 0.5 ||
            Math.abs(prev.width - rect.width) > 0.5 ||
            Math.abs(prev.height - rect.height) > 0.5 ||
            centreMoved(prev, rect, 0.5)
          ) {
            changed = true;
          }
          if (centreMoved(lastFrameRects.get(selector), rect, 0.01)) moving = true;
        }
      }

      lastFrameRects = currentRects;

      if (changed || currentRects.size !== prevRectsRef.current.size) {
        stableCountRef.current = 0;
        prevRectsRef.current = currentRects;
        const next = new Map<string, ArcPosition>();
        for (const arc of arcs) {
          const sourceRect = currentRects.get(arc.sourceSelector);
          const targetRect = currentRects.get(arc.targetSelector);
          if (!sourceRect || !targetRect) continue;
          next.set(arc.key, {
            from: {
              x: sourceRect.left + sourceRect.width / 2,
              y: sourceRect.top + sourceRect.height / 2,
            },
            to: {
              x: targetRect.left + targetRect.width / 2,
              y: targetRect.top + targetRect.height / 2,
            },
          });
        }
        setPositions(next);
      } else {
        stableCountRef.current = moving ? 0 : stableCountRef.current + 1;
      }

      // Stop polling after 10 stable frames
      if (stableCountRef.current < 10) {
        rafId = requestAnimationFrame(poll);
      } else {
        rafId = 0;
      }
    }

    const restartPolling = () => {
      if (rafId !== 0) cancelAnimationFrame(rafId);
      stableCountRef.current = 0;
      rafId = requestAnimationFrame(poll);
    };

    rafId = requestAnimationFrame(poll);
    // A scroll moves an arc's ends without changing the arcs: the stack panel
    // scrolls its pile when it is too short for all of it (#11119). As in
    // the `ArrowStage`, a capture-phase `scroll` listener sees scrolls inside
    // inner containers, and restarts the polling that had settled.
    window.addEventListener("scroll", restartPolling, true);
    return () => {
      if (rafId !== 0) cancelAnimationFrame(rafId);
      window.removeEventListener("scroll", restartPolling, true);
    };
  }, [arcs, frozen]);

  return positions;
}
