import { useCallback, useRef } from "react";
import type React from "react";

import { hoverOwner, useUiStore } from "../stores/uiStore.ts";
import type { PreviewPlacement } from "../stores/uiStore.ts";
import { elementInCardPreview } from "../utils/cardHoverProbe.ts";
import { useLongPress } from "./useLongPress.ts";
import type { ObjectId } from "../adapter/types.ts";

/**
 * Returns a hover-props factory for list-render sites where useCardHover cannot
 * be called per-item (cards rendered in a `.map()`).
 *
 * Both gestures are always wired, each gated on the event's own `pointerType`:
 * hover preview for anything that isn't a finger, long-press → sticky preview
 * for fingers. Gating per-event instead of on a device-capability media query
 * is what makes this work on hosts that misreport their input — a remote-desktop
 * session advertises no hover-capable input while still sending
 * `pointerType: "mouse"`. See useCardHover, which splits the same way.
 *
 * The touch-synthesized enter stays suppressed: it would open the
 * dismiss-looping MobilePreviewOverlay and block card selection.
 *
 * Because hooks can't run per-item, a single shared long-press timer serves the
 * whole list: only one pointer is active at a time, so each card's onPointerDown
 * records its object ID or public card name, and its surface, for the timer to
 * read. The click a browser synthesizes after a long press is swallowed in the
 * CAPTURE phase (which runs before the caller's bubble-phase onClick), so the
 * preview gesture never also toggles selection — callers keep a plain onClick
 * and need no firedRef plumbing.
 * A caller can supply a touch long-press handler to replace the sticky preview.
 *
 *   const hoverProps = useInspectHoverProps();
 *   <button {...hoverProps(id)} onClick={() => select(id)} />
 *
 * The surface owns the long press's request, so that its own hover leave, and
 * only that, closes it (see `hoverOwner`). A card's surface is its object ID; a
 * tile showing a published card name passes a key of its own, since two tiles
 * can show the same name:
 *
 *   <div {...hoverProps(name, `face-up:${index}`)} />
 *
 * A surface that closes its own hover preview, with `closePreviewOf`, passes that owner third.
 *
 * For per-card components (where useCardHover is callable), prefer useCardHover.
 */
export function useInspectHoverProps(
  onTouchLongPress?: (id: ObjectId) => void,
  source?: "pointerHover",
) {
  const inspectObject = useUiStore((s) => s.inspectObject);
  const retainTouchPreview = useUiStore((s) => s.retainTouchPreview);
  const leaveInspect = useUiStore((s) => s.leaveInspect);
  const inspectObjectSticky = useUiStore((s) => s.inspectObjectSticky);

  // Which card most recently began a press, and its surface's owner — lets the
  // single shared long-press timer resolve the correct target on fire (one
  // active pointer at a time).
  const pressedTargetRef = useRef<ObjectId | string | null>(null);
  const pressedOwnerRef = useRef<string | undefined>(undefined);
  const pressedPlacementRef = useRef<PreviewPlacement>("cursor");
  const { handlers: longPressHandlers, firedRef } = useLongPress(
    useCallback((pointerType: string) => {
      const target = pressedTargetRef.current;
      if (target != null) {
        if (onTouchLongPress && typeof target === "number") {
          onTouchLongPress(target);
          return;
        }
        inspectObjectSticky(
          target,
          undefined,
          pressedPlacementRef.current,
          undefined,
          undefined,
          pressedOwnerRef.current,
          pointerType,
        );
      }
    }, [inspectObjectSticky, onTouchLongPress]),
  );

  // `useLongPress` returns a fresh object literal every render, so capture the
  // two methods this composes with rather than depending on the object.
  const armLongPress = longPressHandlers.onPointerDown;
  const cancelLongPress = longPressHandlers.onPointerLeave;

  return useCallback(
    (target: ObjectId | string, surface: ObjectId | string = target, owner?: string) => ({
      // Spread first so the composed handlers below deterministically win the
      // `onPointerDown` / `onPointerLeave` key collisions.
      ...longPressHandlers,
      // Long-press exists to stand in for hover, so arm it only for the pointer
      // that cannot hover. Arming it for a mouse would open a sticky preview on
      // any 500ms hold and then — via `onClickCapture` below — swallow the click
      // that ended it, which on a choice modal reads as a dead card. This is an
      // allowlist where the hover gates are denylists, and the two are
      // complementary: an unrecognized pointerType still hovers, and only a
      // known finger gets the long-press substitute.
      onPointerDown: (e: React.PointerEvent) => {
        if (e.pointerType !== "touch" || !e.isPrimary || e.button !== 0) return;
        pressedTargetRef.current = target;
        pressedOwnerRef.current = hoverOwner(surface);
        pressedPlacementRef.current = e.currentTarget.closest("[data-card-preview-dock='side']")
          ? "side"
          : "cursor";
        armLongPress(e);
      },
      onPointerEnter: (e: React.PointerEvent) => {
        if (e.pointerType === "touch" || retainTouchPreview(hoverOwner(surface))) return;
        const placement = e.currentTarget.closest("[data-card-preview-dock='side']") ? "side" : "cursor";
        // A card-selection prompt opts into passive mouse previews. Other
        // surfaces retain their own mobile and keyboard inspection behavior.
        if (source || owner) inspectObject(target, undefined, "hover", placement, source, owner);
        else inspectObject(target, undefined, "hover", placement);
      },
      onPointerLeave: (e: React.PointerEvent) => {
        cancelLongPress(e);
        // On touch the finger-lift fires a leave, which would wipe the sticky
        // preview the long-press just opened.
        if (e.pointerType === "touch") return;
        // The touch overlay can cover this surface under a stationary mouse.
        if (retainTouchPreview(hoverOwner(surface), elementInCardPreview(e.relatedTarget))) return;
        leaveInspect(surface);
      },
      // Capture phase runs before the caller's bubble-phase onClick, so a
      // stopPropagation here swallows the post-long-press click without the
      // caller needing to guard onClick with firedRef.
      onClickCapture: (e: React.MouseEvent) => {
        if (firedRef.current) {
          e.stopPropagation();
          firedRef.current = false;
        }
      },
      // Required for usePreviewDismiss's elementFromPoint poll — without this
      // attribute the 300ms dismiss loop clears the preview while the cursor is
      // still over the card (choice modals, zone lists).
      "data-card-hover": true,
    }),
    [armLongPress, cancelLongPress, firedRef, inspectObject, leaveInspect, longPressHandlers, retainTouchPreview, source],
  );
}
