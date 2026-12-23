import { useMemo } from "react";

import type { ObjectId, PlayerId } from "../adapter/types.ts";
import {
  ARROW_CONCERNING_WIDTH,
  ARROW_ENDPOINT_GAP,
  ARROW_HEAD_TIP_PROJECTION,
  ARROW_QUIET_WIDTH,
} from "../components/targeting/arrowVisuals.ts";
import {
  trimArrowEndpoints,
  trimArrowToAim,
  trimArrowToPoint,
  type Point,
  type RectLike,
} from "../components/targeting/arcPath.ts";
import {
  objectAnchorSelectors,
  playerAnchorSelectors,
} from "../utils/objectAnchorSelector.ts";
import { screenScale } from "../utils/screenScale.ts";
import {
  useLiveElementRects,
  type AnchorSelectors,
  type AnchorTargets,
  type LiveRect,
} from "./useLiveElementRects.ts";

/** Where an attacker's arrow points. Two kinds so the same hook can resolve
 *  either DOM anchor convention — `data-player-hud` for player HUDs,
 *  `data-object-id` for planeswalkers and battles. */
export type AttackerArrowTarget =
  | { kind: "player"; playerId: PlayerId }
  | { kind: "object"; objectId: ObjectId };

export interface AttackerArrow {
  attackerId: ObjectId;
  target: AttackerArrowTarget;
  /** Tag payload — passes through to the rendered `AttackerArrowPos`.
   *  Callers use this to vary stroke weight / opacity. */
  isAtMe: boolean;
  /** Tail anchors, most specific first: the creature's card, then the HUD plate
   *  of the seat that controls it. Defaults to the card alone. */
  fromSelectors?: AnchorSelectors;
  /** Head body anchors, most specific first. Defaults to the target's body: a
   *  seat plate for a player, the object's card for a permanent. */
  toSelectors?: AnchorSelectors;
  /** Object and seat identities this arrow belongs to, for the dim rule. */
  attachedObjectIds?: readonly ObjectId[];
  attachedPlayerIds?: readonly PlayerId[];
}

export interface AttackerArrowPos {
  key: string;
  attackerId: ObjectId;
  target: AttackerArrowTarget;
  from: Point;
  to: Point;
  /** How far the path end sits back along the route's end tangent so the
   *  marker's visible tip lands on `to` rather than the path end. */
  tipProjection?: number;
  /** Measured source box for routing the tail along its edge; absent on the
   *  same-anchor stub where both ends resolve to one plate. */
  sourceRect?: RectLike;
  isAtMe: boolean;
  attachedObjectIds?: readonly ObjectId[];
  attachedPlayerIds?: readonly PlayerId[];
}

/** The one key for an attack declaration, independent of which anchor draws
 *  it. The on-board creature arrow and the off-screen HUD indicator are the
 *  same declaration, so growth must not restart when focus moves it between
 *  the two forms. */
export function attackerArrowKey(
  attackerId: ObjectId,
  target: AttackerArrowTarget,
): string {
  const suffix = target.kind === "player"
    ? `p${target.playerId}`
    : `o${target.objectId}`;
  return `${attackerId}->${suffix}`;
}

function defaultTargetSelectors(target: AttackerArrowTarget): AnchorSelectors {
  return target.kind === "player"
    ? playerAnchorSelectors(target.playerId)
    : objectAnchorSelectors(target.objectId);
}

function centerOf(rect: LiveRect): Point {
  return { x: rect.left + rect.width / 2, y: rect.top + rect.height / 2 };
}

/** A point-sized tail a short way from `rect`, on its side facing the middle of
 *  the window, so the arrow stays on screen. */
function beside(rect: LiveRect): LiveRect {
  const reach = 56;
  const below = rect.top + rect.height / 2 < window.innerHeight / 2;
  return {
    left: rect.left + rect.width / 2,
    top: below ? rect.top + rect.height + reach : rect.top - reach,
    width: 0,
    height: 0,
  };
}

/** Live positions for attacker → target pairs. Targets can be a player HUD
 *  (`data-player-hud`) or a permanent (`data-object-id`); each declaration
 *  follows whatever anchor is on screen, from the seat plate of an off-screen
 *  attacker to the plate of an off-screen target, without a permanent loop. */
export function useAttackerArrowPositions(
  arrows: readonly AttackerArrow[],
): AttackerArrowPos[] {
  const anchors = useMemo(() => {
    const map = new Map<string, AnchorTargets>();
    for (const arrow of arrows) {
      const key = attackerArrowKey(arrow.attackerId, arrow.target);
      map.set(
        `from:${key}`,
        arrow.fromSelectors ?? objectAnchorSelectors(arrow.attackerId),
      );
      map.set(`to:${key}`, arrow.toSelectors ?? defaultTargetSelectors(arrow.target));
      if (arrow.target.kind === "player") {
        // Look for the aim inside the element `to` resolves to this pass: the
        // div seat plate and the rail tab button both carry `data-player-hud`,
        // so a document-wide life-total lookup can land on the other surface.
        map.set(`aim:${key}`, [{
          within: `to:${key}`,
          selector: `[data-life-total="${arrow.target.playerId}"]`,
        }]);
      }
    }
    return map;
  }, [arrows]);

  const rects = useLiveElementRects(anchors);
  const scale = screenScale();

  return useMemo(() => {
    const positions: AttackerArrowPos[] = [];
    for (const arrow of arrows) {
      const key = attackerArrowKey(arrow.attackerId, arrow.target);
      const fromRect = rects.get(`from:${key}`);
      const toRect = rects.get(`to:${key}`);
      if (!fromRect || !toRect) continue;
      const strokeWidth = (arrow.isAtMe ? ARROW_CONCERNING_WIDTH : ARROW_QUIET_WIDTH) * scale;
      const gap = ARROW_ENDPOINT_GAP * scale;
      const tipProjection = ARROW_HEAD_TIP_PROJECTION * strokeWidth;
      // A seat attacking its own battle with both cards off screen resolves
      // both ends to that one plate; draw a short arrow into it instead.
      const sameAnchor = fromRect.left === toRect.left && fromRect.top === toRect.top
        && fromRect.width === toRect.width && fromRect.height === toRect.height;
      // Every trimmed end is the visible tip's target. The router pulls the
      // path end back along the chosen route's actual end tangent by
      // `tipProjection`, so a curved arrival still stops the visible tip on
      // the gap, never off to one side or beyond it.
      const arrowTipProjection = tipProjection;
      let endpoints: { from: Point; to: Point };
      if (sameAnchor) {
        endpoints = trimArrowEndpoints(beside(toRect), toRect, gap);
      } else if (arrow.target.kind === "player") {
        // Aim inside the same plate element `to` resolved to; a plate with no
        // visible life total aims at its centre instead of another surface's.
        const aimRect = rects.get(`aim:${key}`);
        const aim = aimRect ? centerOf(aimRect) : centerOf(toRect);
        if (arrow.isAtMe) {
          // The viewer's bar: the visible tip stops above the bar at the life
          // total's x, never over a control inside the bar.
          endpoints = trimArrowToPoint(fromRect, {
            x: aim.x,
            y: toRect.top - gap,
          }, gap);
        } else {
          // An opponent's plate: aim at the life total and stop where that line
          // enters the plate edge, keeping the number uncovered.
          endpoints = trimArrowToAim(fromRect, toRect, aim, gap);
        }
      } else {
        endpoints = trimArrowEndpoints(fromRect, toRect, gap);
      }
      positions.push({
        key,
        attackerId: arrow.attackerId,
        target: arrow.target,
        from: endpoints.from,
        to: endpoints.to,
        tipProjection: arrowTipProjection,
        sourceRect: sameAnchor ? undefined : fromRect,
        isAtMe: arrow.isAtMe,
        attachedObjectIds: arrow.attachedObjectIds,
        attachedPlayerIds: arrow.attachedPlayerIds,
      });
    }
    return positions;
  }, [arrows, rects, scale]);
}
