import { useEffect, useState } from "react";

import type { ArrowFocusTarget } from "../components/targeting/arrowVisuals.ts";

/** Every object id the element's surface stands for. A collapsed pile or a
 *  grouped stack entry draws one representative but represents all its
 *  members, so hovering it must keep all of their arrows legible. */
function groupedIdsOf(element: Element): string[] | null {
  const raw = element.getAttribute("data-grouped-ids");
  if (raw == null) return null;
  const ids = raw.split(/\s+/).filter(Boolean);
  return ids.length > 0 ? ids : null;
}

function objectFocus(id: string, holder: Element): ArrowFocusTarget {
  const grouped = groupedIdsOf(holder);
  if (grouped == null || grouped.length === 1) return { kind: "object", id };
  return {
    kind: "object",
    id,
    ids: grouped.includes(id) ? grouped : [id, ...grouped],
  };
}

function sameFocus(previous: ArrowFocusTarget | null, next: ArrowFocusTarget | null): boolean {
  if (previous == null || next == null) return previous === next;
  if (previous.kind !== next.kind || previous.id !== next.id) return false;
  if (previous.kind !== "object" || next.kind !== "object") return true;
  const previousIds = previous.ids ?? [previous.id];
  const nextIds = next.ids ?? [next.id];
  return previousIds.length === nextIds.length
    && previousIds.every((id, index) => id === nextIds[index]);
}

/** Resolve the card, player HUD, stack entry or pile containing a node. Stack
 *  entries also carry `data-object-id`, so the order only matters for
 *  readability. */
function anchorOf(node: EventTarget | null): ArrowFocusTarget | null {
  if (!(node instanceof Element)) return null;
  const object = node.closest("[data-object-id]");
  if (object) {
    const id = object.getAttribute("data-object-id");
    return id == null ? null : objectFocus(id, object);
  }
  const hud = node.closest("[data-player-hud]");
  if (hud) {
    const id = hud.getAttribute("data-player-hud");
    return id == null ? null : { kind: "player", id };
  }
  // A pile/overflow tile has no representative object id of its own; the ids
  // it lists are the members it stands for.
  const grouped = node.closest("[data-grouped-ids]");
  if (grouped) {
    const ids = groupedIdsOf(grouped);
    if (ids != null) {
      return ids.length > 1
        ? { kind: "object", id: ids[0], ids }
        : { kind: "object", id: ids[0] };
    }
  }
  return null;
}

/**
 * The card, HUD or stack entry the pointer (or keyboard focus) currently rests
 * on, as a display-only signal shared by every arrow layer. Arrows attached to
 * it stay at full strength; every other arrow dims. A grouped surface reports
 * every id it represents, so hidden pile members keep their arrows lit. Does
 * not read or write game state, and listens in the capture phase so
 * interactive cards that stop propagation still report their hover.
 *
 * A touch tap produces no hover-out, and the tapped card or stack entry may
 * leave the board before the browser ever reports `pointerout`; `pointerup` and
 * `pointercancel` therefore release a touch focus so every arrow returns to
 * full opacity.
 *
 * Pointer and keyboard focus are tracked separately and only the owning input
 * clears its own target, so the pointer leaving a hovered card restores the
 * keyboard-focused card (and blurring the keyboard leaves a hovered card lit).
 */
export function useArrowFocusTarget(enabled = true): ArrowFocusTarget | null {
  const [pointerTarget, setPointerTarget] = useState<ArrowFocusTarget | null>(null);
  const [keyboardTarget, setKeyboardTarget] = useState<ArrowFocusTarget | null>(null);

  useEffect(() => {
    if (!enabled) {
      setPointerTarget(null);
      setKeyboardTarget(null);
      return;
    }
    const updatePointer = (next: ArrowFocusTarget | null) => {
      setPointerTarget((previous) => (sameFocus(previous, next) ? previous : next));
    };
    const updateKeyboard = (next: ArrowFocusTarget | null) => {
      setKeyboardTarget((previous) => (sameFocus(previous, next) ? previous : next));
    };

    const onPointerOver = (event: PointerEvent) => {
      const next = anchorOf(event.target);
      if (next != null) updatePointer(next);
    };
    const onPointerOut = (event: PointerEvent) => {
      const leaving = anchorOf(event.target);
      if (leaving == null) return;
      // Moving between children of the same card is still that card's hover.
      const entering = anchorOf(event.relatedTarget);
      if (sameFocus(leaving, entering)) return;
      updatePointer(null);
    };
    // Touch has no hover-out. The tap that dims the arrows also usually casts
    // or activates the card, so the pointer-up itself must release the dim —
    // often before the clicked surface is removed from the board.
    const onPointerUp = (event: PointerEvent) => {
      if (event.pointerType === "touch") updatePointer(null);
    };
    const onPointerCancel = () => updatePointer(null);
    const onFocusIn = (event: FocusEvent) => updateKeyboard(anchorOf(event.target));
    const onFocusOut = () => {
      // `focusin` for the next anchor follows; clearing here never leaves a
      // stale dim behind when focus leaves the window entirely.
      updateKeyboard(null);
    };

    document.addEventListener("pointerover", onPointerOver, true);
    document.addEventListener("pointerout", onPointerOut, true);
    document.addEventListener("pointerup", onPointerUp, true);
    document.addEventListener("pointercancel", onPointerCancel, true);
    document.addEventListener("focusin", onFocusIn, true);
    document.addEventListener("focusout", onFocusOut, true);
    return () => {
      document.removeEventListener("pointerover", onPointerOver, true);
      document.removeEventListener("pointerout", onPointerOut, true);
      document.removeEventListener("pointerup", onPointerUp, true);
      document.removeEventListener("pointercancel", onPointerCancel, true);
      document.removeEventListener("focusin", onFocusIn, true);
      document.removeEventListener("focusout", onFocusOut, true);
    };
  }, [enabled]);

  return pointerTarget ?? keyboardTarget;
}
