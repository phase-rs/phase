import { useMemo, useRef } from "react";
import { createPortal } from "react-dom";

import { usePreferencesStore } from "../../stores/preferencesStore.ts";
import { useGameStore } from "../../stores/gameStore.ts";
import { usePerspectivePlayerId } from "../../hooks/usePlayerId.ts";
import { useArrowFocusTarget } from "../../hooks/useArrowFocusTarget.ts";
import { useArrowGrowth, useArrowMotionScale } from "../../hooks/useArrowGrowth.ts";
import { GAME_Z_LAYER } from "../../constants/ui.ts";
import {
  objectAnchorSelectors,
  playerAnchorSelectors,
} from "../../utils/objectAnchorSelector.ts";
import { isOneOnOne } from "../../viewmodel/gameStateView.ts";
import { blockedAttackers } from "../../viewmodel/combatView.ts";
import type { Point, RectLike } from "../targeting/arcPath.ts";
import { useArrowMeasurements } from "../../hooks/useSharedArrowMeasurements.tsx";
import { useCachedArrowRoutes, type ArrowRouteRequest } from "../../hooks/useArrowRoutes.ts";
import { screenScale } from "../../utils/screenScale.ts";
import {
  attackerArrowKey,
  useAttackerArrowPositions,
  type AttackerArrow,
  type AttackerArrowPos,
  type AttackerArrowTarget,
} from "../../hooks/useAttackerArrowPositions.ts";
import { ArrowHeadMarker, CombatArrow } from "../targeting/CombatArrow.tsx";
import {
  ARROW_CONCERNING_WIDTH,
  ARROW_ENDPOINT_GAP,
  ARROW_QUIET_WIDTH,
  ARROW_TONE_COLORS,
  arrowIsDimmed,
  type ArrowEndpoints,
} from "../targeting/arrowVisuals.ts";
import type { ObjectId, PlayerId } from "../../adapter/types.ts";

interface AttackArrowData {
  key: string;
  attackerId: ObjectId;
  target: AttackerArrowTarget;
  from: Point;
  to: Point;
  tipProjection?: number;
  sourceRect?: RectLike;
  isAtMe: boolean;
  isBlocked: boolean;
  attachedObjectIds: readonly ObjectId[];
  attachedPlayerIds: readonly PlayerId[];
}

function toArrowData(
  position: AttackerArrowPos,
  blockedAttackerIds: ReadonlySet<ObjectId>,
): AttackArrowData {
  return {
    key: position.key,
    attackerId: position.attackerId,
    target: position.target,
    from: position.from,
    to: position.to,
    tipProjection: position.tipProjection,
    sourceRect: position.sourceRect,
    isAtMe: position.isAtMe,
    isBlocked: blockedAttackerIds.has(Number(position.attackerId)),
    attachedObjectIds: position.attachedObjectIds
      ?? [position.attackerId, ...(position.target.kind === "object" ? [position.target.objectId] : [])],
    attachedPlayerIds: position.attachedPlayerIds
      ?? (position.target.kind === "player" ? [position.target.playerId] : []),
  };
}

/** Orange solid-arc arrows from attackers to their declared targets.
 *
 *  Unified across all target kinds — Player, Planeswalker, Battle — so the
 *  visual weight of a gang attack on your planeswalker reads the same as a gang
 *  attack on your life total. `isAtMe` draws the arrow at the concerning weight
 *  and gives it the mock-up's drop-shadow glow so the local defender's view
 *  stays dominant over arrows between other opponents.
 *
 *  Player arrows stop at the HUD plate's edge aimed at the life total — or at
 *  the top edge of the viewer's bar above it — while planeswalker and battle
 *  arrows stop at the card's edge.
 *
 *  Every declaration draws: the anchors are the creature's card and, when that
 *  card is not on the board (an off-screen seat, an unfocused opponent's
 *  planeswalker, a battle), the seat plate that stands for it. Neither end has
 *  to be on screen for the arrow to exist.
 *
 *  Player-target arrows only draw in multiplayer (>2 players); in 1v1 the
 *  player attack is implicit and drawing would be visual noise. */
export function AttackTargetLines() {
  const gameState = useGameStore((s) => s.gameState);
  const combat = gameState?.combat ?? null;
  const objects = gameState?.objects;
  // CR 506.4c: the engine publishes each attacker's current target, omitting an
  // attacker whose planeswalker or battle left combat even though it remains
  // an attacking creature. A missing entry means no target — never a stale
  // declaration target from combat.attackers.
  const attackTargets = gameState?.derived?.attack_targets;
  const vfxQuality = usePreferencesStore((s) => s.vfxQuality);
  // Emphasis follows the seat the board RENDERS at the bottom, not the seat
  // this client physically occupies: under a turn-control effect the two
  // differ, and the arrow must agree with the board. No click or dispatch
  // decision is made here, so the real seat is irrelevant.
  const perspectivePlayerId = usePerspectivePlayerId();
  const isMinimal = vfxQuality === "minimal";
  const motionScale = useArrowMotionScale();
  const svgRef = useRef<SVGSVGElement | null>(null);

  const isMultiplayer = gameState != null && !isOneOnOne(gameState);

  // CR 509.1h: an attacker that was blocked stays blocked after every blocker
  // leaves, and the engine publishes that sticky bit on the attacker itself.
  // The live assignment list would empty out and lose the mark.
  const blockedAttackerIds = useMemo(
    () => blockedAttackers(combat?.attackers),
    [combat],
  );

  const arrows = useMemo<AttackerArrow[]>(() => {
    if (!combat) return [];
    const out: AttackerArrow[] = [];
    for (const attacker of combat.attackers) {
      const t = attackTargets?.[String(attacker.object_id)];
      if (t == null) continue;
      const attackerController = objects?.[attacker.object_id]?.controller;
      const fromSelectors = [
        ...objectAnchorSelectors(attacker.object_id),
        ...(attackerController != null ? playerAnchorSelectors(attackerController) : []),
      ];
      switch (t.type) {
        case "Player": {
          if (!isMultiplayer) break;
          out.push({
            attackerId: attacker.object_id,
            target: { kind: "player", playerId: t.data },
            isAtMe: attacker.defending_player === perspectivePlayerId,
            fromSelectors,
            attachedObjectIds: [attacker.object_id],
            attachedPlayerIds: [
              t.data,
              ...(attackerController != null ? [attackerController] : []),
            ],
          });
          break;
        }
        case "Planeswalker":
        case "Battle": {
          const controller = objects?.[t.data]?.controller;
          out.push({
            attackerId: attacker.object_id,
            target: { kind: "object", objectId: t.data },
            isAtMe: attacker.defending_player === perspectivePlayerId,
            fromSelectors,
            // An off-screen planeswalker or battle has no card on the board;
            // the arrow ends on its controller's plate rather than vanishing.
            toSelectors: [
              ...objectAnchorSelectors(t.data),
              ...(controller != null ? playerAnchorSelectors(controller) : []),
            ],
            attachedObjectIds: [attacker.object_id, t.data],
            attachedPlayerIds: [
              ...(attackerController != null ? [attackerController] : []),
              ...(controller != null ? [controller] : []),
            ],
          });
          break;
        }
        default: {
          const _exhaustive: never = t;
          return _exhaustive;
        }
      }
    }
    return out;
  }, [combat, isMultiplayer, perspectivePlayerId, objects, attackTargets]);

  const positions = useAttackerArrowPositions(arrows);
  // Positions change every frame a card moves; the arrows on screen rarely do.
  const drawnKeys = positions.map((position) => position.key).join(" ");
  const endpoints = useMemo<ArrowEndpoints[]>(() => {
    const onScreen = new Set(drawnKeys.split(" "));
    return arrows
      .filter((arrow) => onScreen.has(attackerArrowKey(arrow.attackerId, arrow.target)))
      .map((arrow) => ({ objectIds: arrow.attachedObjectIds, playerIds: arrow.attachedPlayerIds }));
  }, [arrows, drawnKeys]);
  const focus = useArrowFocusTarget(endpoints);

  const arrowData = useMemo<AttackArrowData[]>(
    () => positions.map((position) => toArrowData(position, blockedAttackerIds)),
    [positions, blockedAttackerIds],
  );

  // Every live attack declaration draws an arrow, including one whose anchor is
  // currently a seat plate: moving between the creature and HUD forms never
  // ends the declaration, so it is never retired and never grows again on the
  // way back. An attacker with no live target (CR 506.4c) draws none.
  const declarationKeys = useMemo(
    () => arrows.map((arrow) => attackerArrowKey(arrow.attackerId, arrow.target)),
    [arrows],
  );
  const growing = useArrowGrowth(svgRef, declarationKeys, motionScale);
  const { obstacles, bounds } = useArrowMeasurements(arrowData.length > 0);
  const scale = screenScale();
  const routeRequests = useMemo<ArrowRouteRequest[]>(
    () => arrowData.map((arrow) => ({
      key: arrow.key,
      sourceRect: arrow.sourceRect,
      from: arrow.from,
      to: arrow.to,
      tipProjection: arrow.tipProjection,
      obstacles,
      excludeIds: arrow.attachedObjectIds,
      strokeWidth: (arrow.isAtMe ? ARROW_CONCERNING_WIDTH : ARROW_QUIET_WIDTH) * scale,
      endpointGap: ARROW_ENDPOINT_GAP * scale,
      bounds,
    })),
    [arrowData, obstacles, scale, bounds],
  );
  const paths = useCachedArrowRoutes(routeRequests, growing);

  if (arrowData.length === 0) return null;

  return createPortal(
    <svg
      ref={svgRef}
      data-arrow-overlay=""
      className={`pointer-events-none fixed inset-0 ${GAME_Z_LAYER.combatArrow} h-full w-full`}
    >
      <defs>
        <ArrowHeadMarker id="attack-arrow-head" color={ARROW_TONE_COLORS.attack} />
      </defs>

      {arrowData.map((arrow) => (
        <CombatArrow
          key={arrow.key}
          arrowKey={arrow.key}
          d={paths.get(arrow.key) ?? ""}
          tone="attack"
          scale={scale}
          markerId="attack-arrow-head"
          concerning={arrow.isAtMe}
          blocked={arrow.isBlocked}
          dimmed={arrowIsDimmed(focus, {
            objectIds: arrow.attachedObjectIds,
            playerIds: arrow.attachedPlayerIds,
          })}
          growing={growing.has(arrow.key)}
          minimal={isMinimal}
          reducedMotion={motionScale === 0}
        />
      ))}
    </svg>,
    document.body,
  );
}
