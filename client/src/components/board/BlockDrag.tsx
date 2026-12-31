import { forwardRef, useCallback, useImperativeHandle, useRef, type PointerEvent as ReactPointerEvent } from "react";

import type { ObjectId } from "../../adapter/types.ts";
import { canToggleBlock, isLiveBlockOffer, toggleBlock, type BlockOffer } from "../../game/choiceDraft.ts";
import { ATTACHMENT_CONTROL_ATTRIBUTE } from "../../game/unTouch.ts";
import { useAimDrag, type AimPoint } from "../../hooks/useAimDrag.ts";
import { blockOfferIsSubmitting, useUiStore } from "../../stores/uiStore.ts";
import { AimDragArrow, BLOCK_AIM_PAINT } from "../targeting/AimDragArrow.tsx";
import { seatReplayOf } from "./seatActivation.ts";

export interface BlockDragHandle {
  /** Records a press that may become a drag, judged as it goes down. */
  arm(event: ReactPointerEvent): void;
  begin(event: ReactPointerEvent): void;
}

const PERMANENT_CARD = "[data-permanent-card]";
const EXILE_GHOST = "[data-exile-ghost]";
const GROUPED_IDS_ATTRIBUTE = "data-grouped-ids";
/** A face that stands for more than one creature: no single one to drag or drop on. */
const PACKED_ATTRIBUTE = "data-packed";
/** A card's own controls take their clicks themselves, so a drag does not land on them. */
const CARD_CONTROLS = `button, [${ATTACHMENT_CONTROL_ATTRIBUTE}]`;

/**
 * The offered attacker under `point` that `blocker` may be newly assigned to,
 * or null. A held edge is not a drop target: a drag never removes a block.
 * Piles, exile ghosts and non-attackers refuse. Reads the live draft from the
 * stores at call time.
 */
function blockTargetAt(point: AimPoint, blocker: ObjectId): ObjectId | null {
  const hit = document.elementFromPoint(point.x, point.y);
  if (!hit || hit.closest(EXILE_GHOST) || hit.closest(CARD_CONTROLS)) return null;
  const card = hit.closest<HTMLElement>(PERMANENT_CARD);
  if (!card || card.hasAttribute(GROUPED_IDS_ATTRIBUTE) || card.hasAttribute(PACKED_ATTRIBUTE)) return null;
  const attacker = Number(card.getAttribute("data-permanent-card"));
  if (!Number.isFinite(attacker)) return null;
  const { blockOffer, blockerAssignments } = useUiStore.getState();
  if (blockerAssignments.get(blocker)?.has(attacker)) return null;
  return canToggleBlock(blockOffer, blockerAssignments, blocker, attacker) ? attacker : null;
}

/**
 * Takes the click a drag's own lift sends, and no other: another pointer's and
 * the keyboard's pass, and the same mouse's next press ends the watch.
 */
function swallowClickOf(pointerId: number): void {
  const click = (event: MouseEvent) => {
    if (event.detail === 0 || ("pointerId" in event && event.pointerId !== pointerId)) return;
    done();
    event.preventDefault();
    event.stopPropagation();
  };
  const press = (event: PointerEvent) => { if (event.pointerId === pointerId) done(); };
  const done = () => {
    window.removeEventListener("click", click, true);
    window.removeEventListener("pointerdown", press, true);
  };
  window.addEventListener("click", click, true);
  window.addEventListener("pointerdown", press, true);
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
  // The press as it went down, and the offer the running drag belongs to.
  const armed = useRef<{ pointerId: number; offer: BlockOffer } | null>(null);
  const dragged = useRef<BlockOffer | null>(null);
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
    // The offer is the decision: an equal re-issue of its prompt keeps the drag.
    live: () => {
      const ui = useUiStore.getState();
      return ui.pendingBlocker === objectId && ui.blockOffer === dragged.current && isLiveBlockOffer(ui.blockOffer)
        && !ui.debugInteractionMode && !blockOfferIsSubmitting(ui.blockOffer);
    },
    onEnd: () => {
      const ui = useUiStore.getState();
      if (ui.pendingBlocker === objectId) ui.setPendingBlocker(null);
    },
  });

  const arm = useCallback((event: ReactPointerEvent) => {
    armed.current = null;
    const ui = useUiStore.getState();
    const offer = ui.blockOffer;
    if (event.pointerType !== "mouse" || event.button !== 0 || seatReplayOf(event.nativeEvent)) return;
    if (ui.debugInteractionMode || blockOfferIsSubmitting(offer) || !isLiveBlockOffer(offer)) return;
    // Read the target now: once the card captures the pointer, every move is its own.
    const target = event.target instanceof Element ? event.target : null;
    if (!target || target.closest(PERMANENT_CARD) !== event.currentTarget || target.closest(EXILE_GHOST)) return;
    armed.current = { pointerId: event.pointerId, offer };
  }, []);

  const begin = useCallback((event: ReactPointerEvent) => {
    const press = armed.current;
    armed.current = null;
    if (!press || press.pointerId !== event.pointerId || !(event.buttons & 1)) return;
    const ui = useUiStore.getState();
    if (ui.blockOffer !== press.offer) return;
    const card = event.currentTarget;
    const rect = card.getBoundingClientRect();
    const origin = { x: rect.left + rect.width / 2, y: rect.top + rect.height / 2 };
    const previous = ui.pendingBlocker;
    dragged.current = press.offer;
    ui.setPendingBlocker(objectId);
    if (!beginTracking(origin, event.nativeEvent, card)) {
      const now = useUiStore.getState();
      if (now.pendingBlocker === objectId) now.setPendingBlocker(previous);
      return;
    }
    swallowClickOf(event.pointerId);
  }, [beginTracking, objectId]);

  useImperativeHandle(ref, () => ({ arm, begin }), [arm, begin]);

  return <AimDragArrow line={line} paint={BLOCK_AIM_PAINT} />;
});
