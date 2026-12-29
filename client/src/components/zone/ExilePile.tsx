import { useMemo } from "react";
import { useTranslation } from "react-i18next";

import { useGameStore } from "../../stores/gameStore.ts";
import { useCanActForWaitingState } from "../../hooks/usePlayerId.ts";
import {
  getPlayerZoneIds,
  getWaitingForObjectChoiceIds,
} from "../../viewmodel/gameStateView.ts";
import { TARGET_MARK, TARGET_MARK_GLIDE, TARGET_MARK_REST } from "../../viewmodel/boardAffordance.ts";

interface ExilePileProps {
  playerId: number;
  onClick: (launcher: HTMLButtonElement) => void;
  size?: { width: string; height: string };
}

export function ExilePile({ playerId, onClick, size }: ExilePileProps) {
  const { t } = useTranslation("game");
  const gameState = useGameStore((s) => s.gameState);
  const exileObjectIds = useMemo(
    () => getPlayerZoneIds(gameState, "exile", playerId),
    [gameState, playerId],
  );
  const visibleExileObjectIds = gameState?.derived?.visible_exile_object_ids?.[playerId] ?? [];
  const count = exileObjectIds.length;
  const canActForWaitingState = useCanActForWaitingState();
  const hasSelectableCards = useGameStore((s) => {
    if (!canActForWaitingState) return false;
    const objectChoiceIds = new Set(getWaitingForObjectChoiceIds(s.waitingFor));
    return getPlayerZoneIds(s.gameState, "exile", playerId).some((id) => objectChoiceIds.has(id));
  });

  if (count === 0) return null;

  const w = size?.width ?? "var(--card-w)";
  const h = size?.height ?? "var(--card-h)";

  return (
    <button
      onClick={(event) => onClick(event.currentTarget)}
      className={`touch-hit group relative shrink-0 cursor-pointer rounded-lg ${TARGET_MARK_GLIDE} ${hasSelectableCards ? TARGET_MARK : TARGET_MARK_REST}`}
      title={t("zone.exileTitle", { count })}
      data-exile-pile={playerId}
      data-grouped-ids={visibleExileObjectIds.length > 0 ? visibleExileObjectIds.join(" ") : undefined}
      style={{ width: w, height: h }}
    >
      <div className="relative h-full w-full overflow-hidden rounded-lg border border-indigo-500/40 shadow-md group-hover:border-indigo-400/60 transition-colors">
        <div
          className="absolute inset-0"
          style={{
            background: "radial-gradient(ellipse at center, rgba(99,102,241,0.25) 0%, rgba(15,10,30,0.95) 70%)",
          }}
        />
        <div
          className="absolute inset-0 animate-pulse"
          style={{
            background: "radial-gradient(circle at 50% 50%, rgba(139,92,246,0.3) 0%, transparent 50%)",
            animationDuration: "3s",
          }}
        />
        <div className="absolute inset-0 flex items-center justify-center">
          {/* Scale the label with the pile so split-pane minis don't wear a
              full-size wordmark; capped at the original 10px for big piles. */}
          <span
            className="font-bold uppercase tracking-wider text-indigo-300/80"
            style={{ fontSize: `min(calc(10px * var(--screen-scale)), calc(${w} * 0.24))` }}
          >
            {t("zone.exile")}
          </span>
        </div>
      </div>
      <div data-pile-count className="game-scaled-chrome absolute -bottom-1 -right-1 z-10 flex h-5 w-5 items-center justify-center rounded-full bg-indigo-950 text-[9px] font-bold text-indigo-200 ring-1 ring-indigo-500/60">
        {count}
      </div>
    </button>
  );
}
