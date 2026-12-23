import { useMemo, useRef } from "react";
import { createPortal } from "react-dom";

import { usePreferencesStore } from "../../stores/preferencesStore.ts";
import { blockerAssignmentPairs, useUiStore } from "../../stores/uiStore.ts";
import { useGameStore } from "../../stores/gameStore.ts";
import { usePerspectivePlayerId } from "../../hooks/usePlayerId.ts";
import { useRafPositions, type ArrowLine } from "../../hooks/useRafPositions.ts";
import { useArrowFocusTarget } from "../../hooks/useArrowFocusTarget.ts";
import { useArrowGrowth, useArrowMotionScale } from "../../hooks/useArrowGrowth.ts";
import { useCachedArrowRoutes, type ArrowRouteRequest } from "../../hooks/useArrowRoutes.ts";
import { GAME_Z_LAYER } from "../../constants/ui.ts";
import {
  objectAnchorSelectors,
  playerAnchorSelectors,
} from "../../utils/objectAnchorSelector.ts";
import { ArrowHeadMarker, CombatArrow } from "../targeting/CombatArrow.tsx";
import {
  ARROW_CONCERNING_WIDTH,
  ARROW_ENDPOINT_GAP,
  ARROW_HEAD_TIP_PROJECTION,
  ARROW_QUIET_WIDTH,
  ARROW_TONE_COLORS,
  arrowIsDimmed,
  type ArrowEndpoints,
} from "../targeting/arrowVisuals.ts";
import { useArrowMeasurements } from "../../hooks/useSharedArrowMeasurements.tsx";
import { screenScale } from "../../utils/screenScale.ts";
import type { BlockerAssignmentPair, ObjectId, PlayerId } from "../../adapter/types.ts";

const EMPTY_BLOCKER_ASSIGNMENT_PAIRS: readonly BlockerAssignmentPair[] = [];

/** Sky arcs from each blocker to the attacker it blocks.
 *
 *  One arrow per declaration. Each end resolves to the creature's card and then
 *  to the HUD plate of the seat that controls it, so a block declared by an
 *  off-screen seat — or a block on an attacker whose card is off screen — still
 *  draws instead of silently disappearing. */
/** A block arrow's least bend, as a share of its length. */
export const BLOCK_ARROW_MIN_BEND = 0.12;

export function BlockAssignmentLines() {
  const blockerAssignments = useUiStore((s) => s.blockerAssignments);
  const combatMode = useUiStore((s) => s.combatMode);
  const combat = useGameStore((s) => s.gameState?.combat ?? null);
  const enginePairs = useGameStore(
    (s) => s.gameState?.derived?.blocker_assignment_pairs ?? EMPTY_BLOCKER_ASSIGNMENT_PAIRS,
  );
  const objects = useGameStore((s) => s.gameState?.objects);
  const vfxQuality = usePreferencesStore((s) => s.vfxQuality);
  // Emphasis follows the seat the board RENDERS at the bottom, not the seat
  // this client physically occupies: under a turn-control effect the two
  // differ, and the arrow must agree with the board. No click or dispatch
  // decision is made here, so the real seat is irrelevant.
  const perspectivePlayerId = usePerspectivePlayerId();
  const motionScale = useArrowMotionScale();
  const svgRef = useRef<SVGSVGElement | null>(null);

  const scale = screenScale();
  const pairs = useMemo(() => {
    const merged = new Map<string, BlockerAssignmentPair>();
    // CR 509.1g: the engine's committed public pairs.
    for (const pair of enginePairs) {
      merged.set(pair.join(":"), pair);
    }
    // The live assignment map is keyed attacker → blockers, and can carry a
    // declaration before (or without) the derived pair list.
    const liveAssignments: Record<string, ObjectId[]> = combat?.blocker_assignments ?? {};
    for (const [attackerId, blockerIds] of Object.entries(liveAssignments)) {
      for (const blockerId of blockerIds) {
        const pair: BlockerAssignmentPair = [blockerId, Number(attackerId)];
        merged.set(pair.join(":"), pair);
      }
    }
    // Declarations the local player is still assembling.
    for (const pair of blockerAssignmentPairs(blockerAssignments)) {
      merged.set(pair.join(":"), pair);
    }
    return Array.from(merged.values());
  }, [blockerAssignments, combat, enginePairs]);

  const lines = useMemo<ArrowLine[]>(
    () => pairs.map(([blockerId, attackerId]) => {
      const blockerController = objects?.[blockerId]?.controller;
      const attackerController = objects?.[attackerId]?.controller;
      return {
        key: `${blockerId}:${attackerId}`,
        from: [
          ...objectAnchorSelectors(blockerId),
          ...(blockerController != null ? playerAnchorSelectors(blockerController) : []),
        ],
        to: [
          ...objectAnchorSelectors(attackerId),
          ...(attackerController != null ? playerAnchorSelectors(attackerController) : []),
        ],
      };
    }),
    [pairs, objects],
  );
  const positions = useRafPositions(lines, scale);
  const endpoints = useMemo(
    () => new Map<string, ArrowEndpoints>(pairs.map(([blockerId, attackerId]) => [`${blockerId}:${attackerId}`, {
      objectIds: [blockerId, attackerId],
      playerIds: [objects?.[blockerId]?.controller, objects?.[attackerId]?.controller].filter(
        (id): id is PlayerId => id != null,
      ),
    }])),
    [pairs, objects],
  );
  // Positions change every frame a card moves; the arrows on screen rarely do.
  const drawnKeys = Array.from(positions.keys()).join(" ");
  const endpointList = useMemo(
    () => drawnKeys.split(" ").flatMap((key) => endpoints.get(key) ?? []),
    [endpoints, drawnKeys],
  );
  const focus = useArrowFocusTarget(endpointList);

  const isVisible = combatMode === "blockers" || pairs.length > 0;
  const showArrows = isVisible && positions.size > 0;
  const isMinimal = vfxQuality === "minimal";

  // One key per block declaration from game state, never per anchor: a block
  // stays declared while its creature is off-screen and a HUD plate draws it,
  // so focus changes neither retire nor replay its growth.
  const declarationKeys = useMemo(
    () => pairs.map(([blockerId, attackerId]) => `${blockerId}:${attackerId}`),
    [pairs],
  );
  const growing = useArrowGrowth(svgRef, declarationKeys, motionScale);
  const { obstacles, bounds } = useArrowMeasurements(pairs.length > 0);
  const routeRequests = useMemo<ArrowRouteRequest[]>(() => {
    const requests: ArrowRouteRequest[] = [];
    for (const [pairKey, pos] of positions) {
      const [blockerId, attackerId] = pairKey.split(":");
      const blockerController = objects?.[blockerId]?.controller;
      const attackerController = objects?.[attackerId]?.controller;
      const concerning = blockerController === perspectivePlayerId
        || attackerController === perspectivePlayerId;
      const strokeWidth = (concerning ? ARROW_CONCERNING_WIDTH : ARROW_QUIET_WIDTH) * scale;
      requests.push({
        key: pairKey,
        sourceRect: pos.sourceRect,
        tailMode: "block",
        from: pos.from,
        to: pos.to,
        obstacles,
        // The blocker stays an obstacle so its own name bar, P/T box and count
        // badge are protected; only the attacker is excluded because the head
        // lands inside its art.
        excludeIds: [attackerId],
        strokeWidth,
        endpointGap: ARROW_ENDPOINT_GAP * scale,
        // The router places the visible tip along the route's end tangent.
        tipProjection: ARROW_HEAD_TIP_PROJECTION * strokeWidth,
        bounds,
        // Each block arcs gently up from its blocker, so several blocks on one
        // attacker read as separate lines rather than one flat smear.
        minBend: BLOCK_ARROW_MIN_BEND,
      });
    }
    return requests;
  }, [positions, objects, obstacles, perspectivePlayerId, scale, bounds]);
  const paths = useCachedArrowRoutes(routeRequests, growing);

  if (!showArrows) return null;

  return createPortal(
    <svg
      ref={svgRef}
      data-arrow-overlay=""
      className={`pointer-events-none fixed inset-0 ${GAME_Z_LAYER.combatArrow} h-full w-full`}
    >
      <defs>
        <ArrowHeadMarker id="block-arrow-head" color={ARROW_TONE_COLORS.block} />
      </defs>
      {Array.from(positions.entries()).map(([pairKey]) => {
        const [blockerId, attackerId] = pairKey.split(":");
        const blockerController = objects?.[blockerId]?.controller;
        const attackerController = objects?.[attackerId]?.controller;
        const concerning =
          blockerController === perspectivePlayerId
          || attackerController === perspectivePlayerId;
        return (
          <CombatArrow
            key={pairKey}
            arrowKey={pairKey}
            d={paths.get(pairKey) ?? ""}
            tone="block"
            scale={scale}
            markerId="block-arrow-head"
            concerning={concerning}
            dimmed={arrowIsDimmed(focus, endpoints.get(pairKey) ?? {})}
            growing={growing.has(pairKey)}
            minimal={isMinimal}
            reducedMotion={motionScale === 0}
          />
        );
      })}
    </svg>,
    document.body,
  );
}
