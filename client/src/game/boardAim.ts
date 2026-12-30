import { create } from "zustand";

import type { ObjectId } from "../adapter/types.ts";
import { blockKey } from "../arrows/arrowRelations.ts";
import { OWNS_TAP_ATTRIBUTE } from "../hooks/useLongPress.ts";
import { useMultiplayerStore } from "../stores/multiplayerStore.ts";
import { useUiStore } from "../stores/uiStore.ts";
import type { AimPoint } from "./aimGesture.ts";
import { aimBlock, blockAimTargets, isLiveBlockOffer } from "./choiceDraft.ts";

/** What a drag from one blocker may do now: the engine's current offer, never more. */
export interface BoardAim {
  readonly source: ObjectId;
  readonly objects: ReadonlySet<ObjectId>;
}

export const useBoardAimStore = create<{ aim: BoardAim | null }>(() => ({ aim: null }));

function boardAimOffer() {
  const ui = useUiStore.getState();
  if (ui.debugInteractionMode || ui.flexEditMode || ui.boardChoiceLayerActive || useMultiplayerStore.getState().actionPending
    || ui.blockSubmissionOffer === ui.blockOffer) return null;
  return isLiveBlockOffer(ui.blockOffer) ? ui.blockOffer : null;
}

export function aimDecision(): string | null {
  return boardAimOffer()?.key ?? null;
}

export function boardAimFrom(source: ObjectId): BoardAim | null {
  const offer = boardAimOffer();
  if (!offer) return null;
  const targets = blockAimTargets(offer, useUiStore.getState().blockerAssignments, source);
  return targets.length ? { source, objects: new Set(targets) } : null;
}

const CARD = "data-permanent-card";
const CONTROL = `button, a, input, select, textarea, label, summary, [contenteditable]:not([contenteditable="false"]),
  [role="button"], [role="link"], [role="checkbox"], [role="radio"], [role="slider"], [role="switch"], [role="tab"],
  [role="menuitem"], [role="menuitemcheckbox"], [role="menuitemradio"]`;
const DROP_BARRIER = `[data-seat-hold], [data-battlefield-drawer], [role=dialog],
  [${OWNS_TAP_ATTRIBUTE}], [data-permanent-count], ${CONTROL}`;

/** Unlike a collapse or fan control, these counts are on a face that stands for other cards. */
export function isAimAggregate(count: string | null | undefined): boolean {
  return count === "pile" || count === "row-total";
}

/** Direct hit only: a different face or a painted control owns the pixels it covers. */
export function aimTargetAt(point: AimPoint, aim: BoardAim): ObjectId | null {
  const top = document.elementFromPoint(point.x, point.y);
  if (!top || top.closest(DROP_BARRIER)) return null;
  const card = top.closest(`[${CARD}]`);
  if (!card || card.hasAttribute("data-grouped-ids") || isAimAggregate(card.getAttribute("data-permanent-count-anchor"))) return null;
  const id = Number(card.getAttribute(CARD));
  if (id === aim.source || !aim.objects.has(id)) return null;
  // The note blocks mouse drops without intercepting another pointer's press.
  const note = document.querySelector("[data-block-prompt]")?.getBoundingClientRect();
  return note && point.x >= note.left && point.x < note.right && point.y >= note.top && point.y < note.bottom ? null : id;
}

/** Return the exact immutable edit, not just a pair that a later click could recreate. */
export function dropAim(aim: BoardAim, target: ObjectId) {
  const offer = boardAimOffer();
  if (!offer) return null;
  const assignments = aimBlock(offer, aim.source, target);
  return assignments && { key: blockKey(aim.source, target), assignments };
}
