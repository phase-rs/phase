import { useCallback } from "react";

import { elementInCardPreview } from "../utils/cardHoverProbe.ts";
import { useLongPress } from "./useLongPress.ts";
import { hoverOwner, useUiStore, type PreviewSource } from "../stores/uiStore.ts";

/**
 * Combined mouse hover + touch long-press handlers for card preview.
 *
 * Spread `handlers` onto the card element and use `firedRef` to suppress
 * click events that follow a long press.
 *
 * Usage:
 *   const { handlers, firedRef } = useCardHover(objectId);
 *   <div {...handlers} onClick={() => { if (!firedRef.current) doClick(); }} />
 */
export function useCardHover(objectId: number | null, previewSource?: PreviewSource) {
  const inspectObject = useUiStore((s) => s.inspectObject);
  const leaveInspect = useUiStore((s) => s.leaveInspect);
  const inspectObjectSticky = useUiStore((s) => s.inspectObjectSticky);

  const { handlers: longPressHandlers, firedRef } = useLongPress(
    useCallback((pointerType: string) => {
      if (objectId != null) {
        // A deliberate press bypasses hover latency and survives a refusal return.
        inspectObjectSticky(objectId, undefined, "cursor", undefined, previewSource, hoverOwner(objectId), pointerType);
      }
    }, [inspectObjectSticky, objectId, previewSource]),
  );

  // Gate on the event's own `pointerType`, not on a `(any-hover: hover)` media
  // query: a touch-synthesized enter is the actual hazard (it fires the preview
  // on every tap, creating an un-dismissable loop), and `pointerType` reports it
  // per-event. Capability metadata lies on hosts that deliver honest pointer
  // events anyway — a remote-desktop session advertises no hover-capable input
  // while sending `pointerType: "mouse"`.
  //
  // Deliberately a denylist on "touch" rather than the allowlist idiom used by
  // useHorizontalScroll and the deck builder's hoverPreview: those fail closed
  // on an unrecognized pointerType, which is precisely the failure this fix
  // exists to remove. Chromium reports "" for an unknown pointer, and such a
  // device should hover rather than be silently locked out again.
  const onPointerEnter = useCallback((e: React.PointerEvent) => {
    if (e.pointerType === "touch") return;
    if (objectId == null || useUiStore.getState().retainTouchPreview(hoverOwner(objectId))) return;
    inspectObject(objectId, undefined, "hover", "cursor", previewSource ?? "pointerHover");
  }, [inspectObject, objectId, previewSource]);

  // `useLongPress` owns an `onPointerLeave` of its own, so this must compose
  // with it rather than replace it — otherwise the long-press timer never
  // cancels when the pointer slides off the card.
  const cancelLongPress = longPressHandlers.onPointerLeave;
  const onPointerLeave = useCallback((e: React.PointerEvent) => {
    cancelLongPress(e);
    // The touch guard matters most here: on a tablet the finger-lift fires a
    // leave, which would wipe the sticky preview the long-press just opened.
    if (e.pointerType === "touch") return;
    if (objectId == null) {
      inspectObject(null);
      return;
    }
    if (useUiStore.getState().retainTouchPreview(hoverOwner(objectId), elementInCardPreview(e.relatedTarget))) return;
    leaveInspect(objectId);
  }, [cancelLongPress, inspectObject, leaveInspect, objectId]);

  // `data-card-hover` is required for usePreviewDismiss's `:hover` poll —
  // without this attribute the 300ms dismiss loop clears the preview while the
  // cursor is still over the card. Injecting it here ensures every
  // useCardHover consumer is tagged by construction, so new callsites can't
  // silently regress the invariant by forgetting the manual annotation.
  //
  // The long-press spread comes FIRST so the composed handlers above
  // deterministically win the `onPointerLeave` key collision.
  return {
    handlers: { ...longPressHandlers, onPointerEnter, onPointerLeave, "data-card-hover": true },
    firedRef,
  };
}
