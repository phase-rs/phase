import { forwardRef, useCallback, useEffect, useImperativeHandle, useRef, type PointerEvent as ReactPointerEvent } from "react";
import { flushSync } from "react-dom";

import type { ObjectId } from "../../adapter/types.ts";
import { canToggleBlock, isLiveBlockOffer, toggleBlock, type BlockOffer } from "../../game/choiceDraft.ts";
import { ATTACHMENT_CONTROL_ATTRIBUTE } from "../../game/unTouch.ts";
import { useAimDrag, type AimPoint } from "../../hooks/useAimDrag.ts";
import type { DragPress } from "../../hooks/useLongPress.ts";
import { blockOfferIsSubmitting, useUiStore } from "../../stores/uiStore.ts";
import { BlockAimArrow } from "../targeting/AimDragArrow.tsx";
import { seatReplayOf } from "./seatActivation.ts";

export interface BlockDragHandle {
  /** Records a press that may become a drag, judged as it goes down. */
  press(event: ReactPointerEvent): DragPress | null;
}

const PERMANENT_CARD = "[data-permanent-card]";
const EXILE_GHOST = "[data-exile-ghost]";
// A card in the drawer is only clicked, never dragged from or onto: the drag names pairs on the board.
const DRAWER = "[data-battlefield-drawer]";
/** A face whose click opens something else (a pile's picker) stages nothing, so no drag lands on it. */
const OWN_CLICK_ATTRIBUTE = "data-click-opens";
/** A card's own controls take their clicks themselves, so a drag does not land on them. */
const CARD_CONTROLS = `button, [${ATTACHMENT_CONTROL_ATTRIBUTE}]`;

/**
 * The offered attacker under `point` that `blocker` may be newly assigned to,
 * or null. A held edge is not a drop target: a drag never removes a block.
 * A drop does what a click would: an exile ghost is its host, while pile pickers, controls and non-attackers
 * refuse. Reads the live draft from the stores at call time.
 */
function blockTargetAt(point: AimPoint, blocker: ObjectId): ObjectId | null {
  const hit = document.elementFromPoint(point.x, point.y);
  if (!hit || hit.closest(CARD_CONTROLS)) return null;
  const card = hit.closest<HTMLElement>(PERMANENT_CARD);
  if (!card || card.hasAttribute(OWN_CLICK_ATTRIBUTE) || hit.closest(DRAWER)) return null;
  const attacker = Number(card.getAttribute("data-permanent-card"));
  if (!Number.isFinite(attacker)) return null;
  const { blockOffer, blockerAssignments } = useUiStore.getState();
  if (blockerAssignments.get(blocker)?.has(attacker)) return null;
  return canToggleBlock(blockOffer, blockerAssignments, blocker, attacker) ? attacker : null;
}

/** Whether a press or a drag made under `offer` may still act on the board. */
function boardOpen(ui: ReturnType<typeof useUiStore.getState>, offer: BlockOffer): boolean {
  return ui.blockOffer === offer && isLiveBlockOffer(offer) && !ui.debugInteractionMode && !ui.flexEditMode
    && !ui.helpSheetOpen && !blockOfferIsSubmitting(offer);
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
  // The offer the running drag belongs to.
  const dragged = useRef<BlockOffer | null>(null);
  // The pick as it was before that drag.
  const before = useRef<ObjectId | null>(null);
  // A press still waiting to become a drag ends with this component: the card may stay.
  const waiting = useRef<(() => void) | null>(null);
  useEffect(() => () => waiting.current?.(), []);
  const identity = useUiStore((s) => s.blockOffer?.key ?? null);
  const { begin: beginTracking, line } = useAimDrag({
    enabled: true,
    identity,
    accepts: (point) => blockTargetAt(point, objectId),
    drop: (_point, target) => {
      if (typeof target !== "number") return;
      const offer = useUiStore.getState().blockOffer;
      // A staged block puts the blocker down.
      if (offer && toggleBlock(offer, objectId, target)) useUiStore.getState().setPendingBlocker(null);
    },
    releaseOn: "shown",
    onLostCapture: "cancel",
    // The offer is the decision: an equal re-issue of its prompt keeps the drag.
    live: () => {
      const ui = useUiStore.getState();
      return ui.pendingBlocker === objectId && dragged.current !== null && boardOpen(ui, dragged.current);
    },
    onEnd: () => {
      const ui = useUiStore.getState();
      // A drag that stages nothing leaves the pick as it was. A replaced decision clears it (useBindBlockOffer).
      if (ui.pendingBlocker === objectId) ui.setPendingBlocker(before.current);
    },
  });

  const press = useCallback((event: ReactPointerEvent): DragPress | null => {
    const offer = useUiStore.getState().blockOffer;
    if (!offer || event.pointerType !== "mouse" || event.button !== 0 || seatReplayOf(event.nativeEvent)) return null;
    // Read the target now: once the card captures the pointer, every move is its own.
    const target = event.target instanceof Element ? event.target : null;
    if (!target || target.closest(PERMANENT_CARD) !== event.currentTarget || target.closest(EXILE_GHOST) || target.closest(DRAWER)) return null;
    if (!boardOpen(useUiStore.getState(), offer)) return null;

    // Whatever closes the board while the button is down ends this press's chance to drag, for good.
    let open = true;
    const end = () => {
      open = false;
      unsubscribe();
      window.removeEventListener("keydown", escape, true);
      window.removeEventListener("blur", end);
      window.removeEventListener("lostpointercapture", lost, true);
      document.removeEventListener("visibilitychange", end);
    };
    const escape = (key: KeyboardEvent) => { if (key.key === "Escape") end(); };
    const press = event.pointerId;
    const lost = (e: PointerEvent) => { if (e.pointerId === press && e.pointerType === "mouse") end(); };
    const unsubscribe = useUiStore.subscribe((ui) => { if (!boardOpen(ui, offer)) end(); });
    waiting.current = end;
    window.addEventListener("keydown", escape, true);
    window.addEventListener("blur", end);
    window.addEventListener("lostpointercapture", lost, true);
    document.addEventListener("visibilitychange", end);

    const start = (move: ReactPointerEvent): boolean => {
      const allowed = open;
      end();
      const ui = useUiStore.getState();
      if (!allowed || !boardOpen(ui, offer)) return false;
      const card = move.currentTarget;
      const rect = card.getBoundingClientRect();
      const origin = { x: rect.left + rect.width / 2, y: rect.top + rect.height / 2 };
      const previous = ui.pendingBlocker;
      dragged.current = offer;
      before.current = previous;
      // Rendered before the first sample: picking the blocker turns some piles into pickers.
      flushSync(() => ui.setPendingBlocker(objectId));
      if (beginTracking(origin, move.nativeEvent, card)) return true;
      const now = useUiStore.getState();
      if (now.pendingBlocker === objectId) now.setPendingBlocker(previous);
      return false;
    };
    return { start, end };
  }, [beginTracking, objectId]);

  useImperativeHandle(ref, () => ({ press }), [press]);

  return <BlockAimArrow line={line} />;
});
