import { useLayoutEffect, useRef, type ReactNode } from "react";
import { Reorder, useDragControls } from "framer-motion";
import { useTranslation } from "react-i18next";

import type { ObjectId } from "../../../adapter/types";

/**
 * Renders one library or placement card with move controls. Placement strips opt into
 * grip-only dragging so a swipe on the card face can pan the strip.
 */
export function ReorderCardItem({
  id,
  index,
  cardName,
  move,
  canMove,
  children,
  gripOnly = false,
}: {
  id: ObjectId;
  index: number;
  cardName: string;
  move: (from: number, to: number) => void;
  canMove: (from: number, to: number) => boolean;
  children: ReactNode;
  gripOnly?: boolean;
}) {
  const { t } = useTranslation("game");
  const dragControls = useDragControls();
  const rowRef = useRef<HTMLDivElement>(null);
  const moveControlsRef = useRef<HTMLDivElement>(null);
  const restoreFocus = useRef<HTMLElement | null>(null);
  useLayoutEffect(() => {
    const target = restoreFocus.current;
    restoreFocus.current = null;
    target?.focus();
  });
  const rememberFocus = () => {
    const focused = document.activeElement;
    if (!(focused instanceof HTMLElement) || !rowRef.current?.contains(focused)) return;
    // Move buttons may disable at an endpoint; toggles stay enabled and retain
    // their own focus after the kept/rest suffix relocates the keyed row.
    restoreFocus.current = moveControlsRef.current?.contains(focused)
      ? rowRef.current
      : focused;
  };
  const moveCard = (to: number) => {
    if (!canMove(index, to)) return;
    // Restore after commit: native disabling and keyed DOM relocation can blur.
    rememberFocus();
    move(index, to);
  };
  const canDrag = canMove(index, index - 1) || canMove(index, index + 1);
  return (
    <Reorder.Item
      as="div"
      ref={rowRef}
      role="group"
      aria-label={cardName}
      tabIndex={-1}
      value={id}
      dragListener={false}
      dragControls={dragControls}
      onClickCapture={() => {
        if (document.activeElement?.closest("button")) rememberFocus();
      }}
      onPointerDown={(event) => {
        // Like PlayerArea's MiddleRowCell, start drag through React rather
        // than Framer's native listener. Buttons never start a drag session.
        if (event.target instanceof Element && event.target.closest("button")) return;
        if (gripOnly || !canDrag) return;
        dragControls.start(event);
      }}
      style={{ touchAction: canDrag && !gripOnly ? "pan-y" : "auto" }}
      className={`relative flex shrink-0 flex-col items-center gap-2 ${gripOnly ? "" : "cursor-grab active:cursor-grabbing"}`}
      whileDrag={{ scale: 1.05, zIndex: 20 }}
      onKeyDown={(event) => {
        if (event.key === "ArrowLeft") {
          event.preventDefault();
          moveCard(index - 1);
        } else if (event.key === "ArrowRight") {
          event.preventDefault();
          moveCard(index + 1);
        }
      }}
    >
      {children}
      <div ref={moveControlsRef} className="flex items-center gap-1">
        <button
          type="button"
          aria-label={t("cardChoice.reorder.moveEarlier", { card: cardName, position: index + 1 })}
          disabled={!canMove(index, index - 1)}
          onClick={() => moveCard(index - 1)}
          className="flex h-11 min-w-11 items-center justify-center rounded bg-slate-700/80 px-2 text-sm font-bold text-white transition hover:bg-slate-600 disabled:cursor-not-allowed disabled:opacity-30"
        >
          {"←"}
        </button>
        {gripOnly && canDrag && (
          <span
            role="img"
            aria-label={t("replacement.dragHandleAtPosition", { card: cardName, position: index + 1 })}
            className="flex h-11 min-w-11 cursor-grab touch-none select-none items-center justify-center rounded bg-slate-700/80 text-lg text-white active:cursor-grabbing"
            onPointerDown={(event) => {
              event.stopPropagation();
              dragControls.start(event);
            }}
          >
            <span aria-hidden>⠿</span>
          </span>
        )}
        <button
          type="button"
          aria-label={t("cardChoice.reorder.moveLater", { card: cardName, position: index + 1 })}
          disabled={!canMove(index, index + 1)}
          onClick={() => moveCard(index + 1)}
          className="flex h-11 min-w-11 items-center justify-center rounded bg-slate-700/80 px-2 text-sm font-bold text-white transition hover:bg-slate-600 disabled:cursor-not-allowed disabled:opacity-30"
        >
          {"→"}
        </button>
      </div>
    </Reorder.Item>
  );
}
