import { useLayoutEffect, useRef, type ReactNode } from "react";
import { Reorder, useDragControls } from "framer-motion";
import { useTranslation } from "react-i18next";

import type { useInspectHoverProps } from "../../../hooks/useInspectHoverProps";
import { flattenRichLabel } from "../../mana/RichLabel";

/**
 * Renders the controlled vertical list for triggers, cost reductions, and replacement effects.
 * The modal owns the order, prompt reset, and submission.
 */
/**
 * Provides a grip and keyboard controls for one row. Dragging starts only on the grip
 * so the rest of the row still scrolls on touch screens.
 */
export function ReorderRowList({
  order,
  onReorder,
  children,
}: {
  order: number[];
  onReorder: (order: number[]) => void;
  children: ReactNode;
}) {
  return (
    <Reorder.Group
      as="ol"
      axis="y"
      values={order}
      onReorder={onReorder}
      className="flex flex-col gap-2"
    >
      {children}
    </Reorder.Group>
  );
}

/**
 * Provides a grip and keyboard controls for one row. Dragging starts only on the grip
 * so the rest of the row still scrolls on touch screens.
 */
export function ReorderRow({
  value,
  label,
  position,
  total,
  onMove,
  children,
  hoverProps
}: {
  value: number;
  label: string;
  position: number;
  total: number;
  onMove: (from: number, to: number) => void;
  children: ReactNode;
  hoverProps?: ReturnType<ReturnType<typeof useInspectHoverProps>>;
}) {
  const { t } = useTranslation("game");
  const dragControls = useDragControls();
  const rowRef = useRef<HTMLLIElement>(null);
  const restoreFocus = useRef(false);
  useLayoutEffect(() => {
    if (restoreFocus.current) rowRef.current?.focus();
    restoreFocus.current = false;
  });

  function move(to: number) {
    if (to < 0 || to >= total) return;
    restoreFocus.current = rowRef.current?.contains(document.activeElement) ?? false;
    onMove(position, to);
  }
  // An accessible name cannot hold the mana symbols `RichLabel` draws, so the
  // row's controls name it in the same flattened text.
  const spokenLabel = flattenRichLabel(label);
  const positionLabel = { card: spokenLabel, position: position + 1 };
  return (
    <Reorder.Item
      as="li"
      ref={rowRef}
      value={value}
      tabIndex={-1}
      onKeyDown={(event) => {
        if (event.key !== "ArrowUp" && event.key !== "ArrowDown") return;
        event.preventDefault();
        move(position + (event.key === "ArrowUp" ? -1 : 1));
      }}
      dragListener={false}
      dragControls={dragControls}
      whileDrag={{ scale: 1.03, zIndex: 20 }}
      className="flex items-start gap-2 rounded-[16px] border border-white/8 bg-white/5 py-3 pl-1 pr-4"
      {...hoverProps}
    >
      {/* A 44px touch target that spans the row's content height. It takes no
          tab stop: the arrow buttons are the keyboard path. `select-none`
          keeps a mouse drag from starting a text selection; framer only
          sets that on an element it listens on, and it does not listen on
          the row. */}
      <span
        role="img"
        aria-label={t("replacement.dragHandleAtPosition", positionLabel)}
        onPointerDown={(event) => {
          dragControls.start(event);
          // The drag owns this press, so it stops here, as ColumnEdgeHandle's
          // does. Passed on to the row's long-press handler, a finger that
          // rests before it moves would open the card preview mid-drag.
          event.stopPropagation();
        }}
        className="flex min-h-11 min-w-11 cursor-grab touch-none select-none items-center justify-center self-stretch text-lg leading-none text-white/50 active:cursor-grabbing"
      >
        <span aria-hidden>⠿</span>
      </span>
      <div className="flex-1 text-left">
        {/* Position is visually obvious from the list order but
            invisible to a screen reader, which reads rows in isolation. */}
        <span className="sr-only">
          {t("replacement.positionAnnounce", {
            position: position + 1,
            total,
          })}
        </span>
        {children}
      </div>
      {/* Arrow controls are the accessible path: a drag-only list is
          unusable by keyboard and screen-reader users. */}
      <div className="flex flex-col gap-1">
        <button
          type="button"
          aria-label={t("cardChoice.reorder.moveEarlier", positionLabel)}
          disabled={position === 0}
          onClick={() => move(position - 1)}
          className="min-h-11 min-w-11 rounded border border-white/10 px-2 text-white/80 transition hover:bg-white/10 disabled:opacity-30"
        >
          ▲
        </button>
        <button
          type="button"
          aria-label={t("cardChoice.reorder.moveLater", positionLabel)}
          disabled={position === total - 1}
          onClick={() => move(position + 1)}
          className="min-h-11 min-w-11 rounded border border-white/10 px-2 text-white/80 transition hover:bg-white/10 disabled:opacity-30"
        >
          ▼
        </button>
      </div>
    </Reorder.Item>
  );
}
