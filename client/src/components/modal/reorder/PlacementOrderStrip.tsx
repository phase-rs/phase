import { useTranslation } from "react-i18next";

import type { ObjectId } from "../../../adapter/types";
import { useInspectHoverProps } from "../../../hooks/useInspectHoverProps";
import { objectImageProps } from "../../../services/cardImageLookup";
import { useGameStore } from "../../../stores/gameStore";
import { CardImage } from "../../card/CardImage";
import { ReorderCardItem } from "./ReorderCardItem";
import { ReorderableCardStrip } from "./ReorderableCardStrip";
import { canReorder, moveReorderItem } from "./useReorderList";

/**
 * Displays picked cards in submission order for Dig, Search, library placement, and
 * mulligan prompts. Grip-only dragging leaves card faces free for touch panning.
 * The caller owns selection, order, resets, and submission.
 */
export function PlacementOrderStrip({
  order,
  onReorder,
  end,
  fullSize = false,
}: {
  order: ObjectId[];
  onReorder: (order: ObjectId[]) => void;
  end: "top" | "bottom" | "mulliganBottom";
  fullSize?: boolean;
}) {
  const { t } = useTranslation("game");
  const objects = useGameStore((s) => s.gameState?.objects);
  const hoverProps = useInspectHoverProps();
  const canMove = (from: number, to: number) => canReorder(from, to, order.length);
  const move = (from: number, to: number) => onReorder(moveReorderItem(order, from, to));

  if (!objects || (!fullSize && order.length < 2)) return null;

  return (
    <section className={`min-w-0 shrink-0 ${fullSize ? "" : "[--card-w:clamp(3.5rem,11vh,5.5rem)] [--card-h:calc(var(--card-w)*7/5)]"}`} aria-label={t("placementOrder.title")}>
      <p className="text-center text-xs text-slate-300">
        {t(`placementOrder.${end}`)}
      </p>
      <ReorderableCardStrip order={order} onReorder={onReorder}>
        {order.map((id, index) => {
          const object = objects[id];
          if (!object) return null;
          return (
            <ReorderCardItem
              key={id}
              id={id}
              index={index}
              cardName={object.name}
              move={move}
              canMove={canMove}
              gripOnly
            >
              <div className="relative rounded-lg ring-2 ring-sky-300/80" {...hoverProps(id)}>
                <CardImage
                  {...objectImageProps(object)}
                  size={fullSize ? "normal" : "small"}
                />
                <span className="pointer-events-none absolute left-1 top-1 rounded-full bg-sky-700 px-2 py-0.5 text-xs font-bold text-white">
                  {index + 1}
                </span>
              </div>
            </ReorderCardItem>
          );
        })}
      </ReorderableCardStrip>
    </section>
  );
}
