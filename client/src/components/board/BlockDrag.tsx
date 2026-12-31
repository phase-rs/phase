import { forwardRef, useCallback, useImperativeHandle, type PointerEvent as ReactPointerEvent } from "react";

import type { ObjectId } from "../../adapter/types.ts";
import { canToggleBlock, isLiveBlockOffer, toggleBlock } from "../../game/choiceDraft.ts";
import { useAimDrag, type AimPoint } from "../../hooks/useAimDrag.ts";
import { useUiStore } from "../../stores/uiStore.ts";
import { AimDragArrow, BLOCK_AIM_PAINT } from "../targeting/AimDragArrow.tsx";
import { seatReplayOf } from "./seatActivation.ts";

export interface BlockDragHandle {
  begin(event: ReactPointerEvent): boolean;
}

const PERMANENT_CARD = "[data-permanent-card]";
const EXILE_GHOST = "[data-exile-ghost]";
const GROUPED_IDS_ATTRIBUTE = "data-grouped-ids";

/** Whether the live offer's declaration is on its way to the engine. */
function isSubmitting(): boolean {
  const { blockOffer, blockSubmissionOffer } = useUiStore.getState();
  return blockOffer !== null && blockSubmissionOffer === blockOffer;
}

/**
 * The offered attacker under `point` that `blocker` may be newly assigned to,
 * or null. A held edge is not a drop target: a drag never removes a block.
 * Piles, exile ghosts and non-attackers refuse. Reads the live draft from the
 * stores at call time.
 */
function blockTargetAt(point: AimPoint, blocker: ObjectId): ObjectId | null {
  const hit = document.elementFromPoint(point.x, point.y);
  if (!hit || hit.closest(EXILE_GHOST)) return null;
  const card = hit.closest<HTMLElement>(PERMANENT_CARD);
  if (!card || card.hasAttribute(GROUPED_IDS_ATTRIBUTE)) return null;
  const attacker = Number(card.getAttribute("data-permanent-card"));
  if (!Number.isFinite(attacker)) return null;
  const { blockOffer, blockerAssignments } = useUiStore.getState();
  if (blockerAssignments.get(blocker)?.has(attacker)) return null;
  return canToggleBlock(blockOffer, blockerAssignments, blocker, attacker) ? attacker : null;
}

interface BlockDragProps {
  objectId: ObjectId;
}

/**
 * The blocker drag: mounts only for a card that can block right now, so only
 * eligible blockers hold the aim-drag hook and pointer moves re-render this
 * child alone. The card starts the drag from its long-press move.
 */
export const BlockDrag = forwardRef<BlockDragHandle, BlockDragProps>(function BlockDrag({ objectId }, ref) {
  const identity = useUiStore((s) => s.blockOffer?.key ?? null);
  const { begin: beginTracking, line } = useAimDrag({
    enabled: true,
    identity,
    accepts: (point) => blockTargetAt(point, objectId),
    drop: (_point, target) => {
      if (typeof target !== "number") return;
      const offer = useUiStore.getState().blockOffer;
      if (offer) toggleBlock(offer, objectId, target);
    },
    sameAsShown: true,
    endsOnLostCapture: true,
    live: () => {
      const ui = useUiStore.getState();
      return ui.pendingBlocker === objectId && !isSubmitting();
    },
    onEnd: () => {
      const ui = useUiStore.getState();
      if (ui.pendingBlocker === objectId) ui.setPendingBlocker(null);
    },
  });

  const begin = useCallback((event: ReactPointerEvent): boolean => {
    const ui = useUiStore.getState();
    if (isSubmitting()) return false;
    if (seatReplayOf(event.nativeEvent)) return false;
    const target = event.target instanceof Element ? event.target : null;
    const card = event.currentTarget;
    if (!target || target.closest(PERMANENT_CARD) !== card) return false;
    if (target.closest(EXILE_GHOST)) return false;
    const offer = ui.blockOffer;
    if (!isLiveBlockOffer(offer)) return false;
    const rect = card.getBoundingClientRect();
    const origin = { x: rect.left + rect.width / 2, y: rect.top + rect.height / 2 };
    const previous = ui.pendingBlocker;
    ui.setPendingBlocker(objectId);
    if (!beginTracking(origin, event.nativeEvent, card)) {
      const now = useUiStore.getState();
      if (now.pendingBlocker === objectId) now.setPendingBlocker(previous);
      return false;
    }
    // A press on a descendant with its own taps (the blocked-abilities badge) was
    // left uncaptured. It is a drag now: capture, so the lift and its click come
    // back to this card, where the click is swallowed.
    try {
      card.setPointerCapture?.(event.pointerId);
    } catch {
      // Best effort, as in useLongPress.
    }
    return true;
  }, [beginTracking, objectId]);

  useImperativeHandle(ref, () => ({ begin }), [begin]);

  return <AimDragArrow line={line} paint={BLOCK_AIM_PAINT} />;
});
