import { useCallback, useContext, useEffect, useLayoutEffect, useRef, type PointerEvent as ReactPointerEvent } from "react";

import type { ObjectId } from "../../adapter/types.ts";
import { useArrowDraftStore, type ArrowDraft } from "../../arrows/arrowEntries.ts";
import { startAimGesture } from "../../game/aimGesture.ts";
import { aimDecision, aimTargetAt, boardAimFrom, dropAim, isAimAggregate, useBoardAimStore, type BoardAim } from "../../game/boardAim.ts";
import { useIsMobile } from "../../hooks/useIsMobile.ts";
import { LONG_PRESS_DELAY_MS, MOVE_THRESHOLD, OWNS_TAP_ATTRIBUTE } from "../../hooks/useLongPress.ts";
import { getPlayerId } from "../../hooks/usePlayerId.ts";
import { useUiStore } from "../../stores/uiStore.ts";
import { BoardInputGatedContext } from "./BoardInteractionContext.tsx";
import { seatReplayOf } from "./seatActivation.ts";

const OWN_PRESS = `button, a, input, [${OWNS_TAP_ATTRIBUTE}]`;

/** One mouse handler for the whole board, after controls on individual cards have kept their presses. */
export function useBoardAim(): (event: ReactPointerEvent<HTMLElement>) => void {
  const inputGated = useContext(BoardInputGatedContext);
  const isMobile = useIsMobile();
  const gated = useRef(inputGated);
  const cancel = useRef<(() => void) | null>(null);
  const holds = useRef(new Set<string>());
  useLayoutEffect(() => {
    gated.current = inputGated;
    if (inputGated) cancel.current?.();
  }, [inputGated]);
  useEffect(() => () => cancel.current?.(), []);

  return useCallback((event) => {
    if (gated.current || event.pointerType !== "mouse" || event.button !== 0 || !event.isPrimary
      || seatReplayOf(event.nativeEvent) || !(event.target instanceof Element)) return;
    const card = event.target.closest("[data-permanent-card]");
    const control = event.target.closest(OWN_PRESS);
    if (!card || (control && card.contains(control))) return;
    const faceId = card.getAttribute("data-permanent-card");
    const liveFace = () => card.isConnected && card.getAttribute("data-permanent-card") === faceId
      && !card.hasAttribute("data-grouped-ids") && !isAimAggregate(card.getAttribute("data-permanent-count-anchor"))
      && !card.closest("[data-battlefield-drawer], [data-seat-hold]");
    if (!liveFace()) return;
    const source = Number(faceId);
    const aim = boardAimFrom(source);
    if (!aim) return;

    cancel.current?.();
    const decision = aimDecision();
    const actor = getPlayerId();
    const pressedAt = performance.now();
    let continues: ArrowDraft["continues"] = null;
    let live: BoardAim | null = aim;
    let { blockOffer, blockerAssignments } = useUiStore.getState();
    const refresh = () => {
      const ui = useUiStore.getState();
      if (blockOffer !== ui.blockOffer || blockerAssignments !== ui.blockerAssignments) {
        blockOffer = ui.blockOffer;
        blockerAssignments = ui.blockerAssignments;
        live = boardAimFrom(source);
      }
      return live;
    };
    let target: ObjectId | null = null;
    const fresh = () => !gated.current && liveFace() && getPlayerId() === actor
      && aimDecision() === decision && refresh() !== null;
    cancel.current = startAimGesture(event, {
      sharesPress: true,
      holds: holds.current,
      fresh,
      // An unsteady press stays with inspection, just as on a card that cannot aim.
      starts: ({ x, y }) => x * x + y * y > MOVE_THRESHOLD * MOVE_THRESHOLD
        && performance.now() - pressedAt < LONG_PRESS_DELAY_MS,
      accepts: (point, lift) => {
        if (lift && seatReplayOf(lift)) return false;
        if (useBoardAimStore.getState().aim !== live) useBoardAimStore.setState({ aim: live });
        target = live && aimTargetAt(point, live);
        return target !== null;
      },
      resumeHover: ({ x, y }) => {
        if (isMobile || document.elementFromPoint(x, y)?.closest("[data-permanent-card]") !== card) return;
        const ui = useUiStore.getState();
        ui.hoverObject(source);
        ui.inspectObject(source);
      },
      drop: (lift) => {
        const edit = fresh() && target !== null && live && dropAim(live, target);
        if (edit) continues = { ...edit, lift };
      },
      show: (line) => {
        const next = line && live;
        if (useBoardAimStore.getState().aim !== next) useBoardAimStore.setState({ aim: next });
        if (line === null) cancel.current = null;
        const previous = useArrowDraftStore.getState().aim;
        if (!line && previous === null) return;
        const state = line?.valid ? "legal" : "free";
        if (line && previous && previous.to.x === line.to.x
          && previous.to.y === line.to.y && previous.state === state) return;
        // The named arrow takes over the line in the same write that ends it.
        useArrowDraftStore.setState({
          continues,
          aim: line && next ? { source: next.source, to: line.to, state } : null,
        });
      },
    });
  }, [isMobile]);
}
