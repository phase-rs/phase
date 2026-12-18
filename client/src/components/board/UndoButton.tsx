import { useLayoutEffect, useRef } from "react";
import { useTranslation } from "react-i18next";

import { fadeIn } from "../../animation/settleMove.ts";
import { undoLastAction } from "../../game/dispatch.ts";
import { hasUndoableHistory, offersUndo, useGameStore } from "../../stores/gameStore.ts";

// One box for the button and the place kept for it, so they cannot differ in size.
const UNDO_BOX_CLASS = "flex items-center gap-1 rounded-md px-2.5 py-1 text-[11px] font-medium";

/**
 * Undo button for the local player, rendered attached to the player HUD.
 * Undo is a single-player affordance only — multiplayer
 * games have authoritative shared state and can't safely rewind one client —
 * and is not offered once the game has ended (see `hasUndoableHistory`).
 * A game that can offer it keeps the button's place while there is nothing to
 * undo, so the controls and the board around it never move as it comes and goes.
 * `holdPlace` is off where its arrival moves nothing (beside the stacked plate,
 * where the button floats beside it): an empty place there only takes room.
 */
export function UndoButton({ holdPlace = true }: { holdPlace?: boolean } = {}) {
  const { t } = useTranslation("game");
  const offered = useGameStore(offersUndo);
  const showUndo = useGameStore(hasUndoableHistory);
  const button = useRef<HTMLButtonElement>(null);
  const shown = useRef(showUndo);
  useLayoutEffect(() => {
    if (showUndo && !shown.current) fadeIn(button.current);
    shown.current = showUndo;
  }, [showUndo]);

  if (!offered) return null;
  const face = (
    <>
      <svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 16 16" fill="currentColor" className="h-3 w-3">
        <path fillRule="evenodd" d="M14 8a6 6 0 1 1-12 0 6 6 0 0 1 12 0ZM7.72 4.22a.75.75 0 0 0-1.06 0L4.97 5.91a.75.75 0 0 0 0 1.06l1.69 1.69a.75.75 0 1 0 1.06-1.06l-.47-.47h1.63a1.25 1.25 0 0 1 0 2.5H7.5a.75.75 0 0 0 0 1.5h1.38a2.75 2.75 0 0 0 0-5.5H7.25l.47-.47a.75.75 0 0 0 0-1.06Z" clipRule="evenodd" />
      </svg>
      {t("board.undo")}
    </>
  );
  if (!showUndo) {
    if (!holdPlace) return null;
    // A button, so the board makes the same room for it in the action rail as for
    // the real one (`RAIL_PARTS`).
    return <button type="button" disabled tabIndex={-1} data-undo-reserve="" aria-hidden className={`invisible ${UNDO_BOX_CLASS}`}>{face}</button>;
  }
  return (
    <button
      ref={button}
      data-undo-button=""
      onClick={() => void undoLastAction()}
      className={`${UNDO_BOX_CLASS} bg-gray-800/80 text-gray-400 transition-colors hover:bg-gray-700/80 hover:text-gray-200`}
    >
      {face}
    </button>
  );
}
