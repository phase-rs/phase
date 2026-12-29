import { useTranslation } from "react-i18next";

import { usePlayerId } from "../../hooks/usePlayerId.ts";
import { getSeatColor } from "../../hooks/useSeatColor.ts";
import { localContestSeats } from "../contest/staring.ts";
import { useMultiplayerStore } from "../../stores/multiplayerStore.ts";
import { useGameStore } from "../../stores/gameStore.ts";
import { useSpectatorMode } from "../../hooks/useSpectatorMode.ts";
import { turnPlayer, type LogDivider } from "../../viewmodel/logFormatting.ts";
import { shownPlayerName } from "../../viewmodel/playerNames.ts";

/** A turn's heading (whose turn, which turn), or a phase as small text. */
export function LogDividerRow({ divider, headed = false }: {
  divider: LogDivider;
  /** A heading above already says this turn, so a phase line need not. */
  headed?: boolean;
}) {
  const { t } = useTranslation("game");
  const seatOrder = useGameStore((s) => s.gameState?.seat_order);
  const teamBased = useGameStore((s) => s.gameState?.format_config?.team_based);
  // The seat this client occupies, not the side the board shows: a spectator
  // has no turn, and controlling someone's turn does not make it yours.
  const seat = usePlayerId();
  const spectating = useSpectatorMode();
  const gameMode = useGameStore((s) => s.gameMode);
  const aiSeatIds = useGameStore((s) => s.aiSeatIds);
  // People sharing one screen are each named: no turn there is "yours".
  const shared = localContestSeats(seatOrder ?? [], gameMode, seat, aiSeatIds).length > 1;
  const viewer = spectating || shared || teamBased ? null : seat;
  const boardNames = useMultiplayerStore((s) => s.playerNames);

  if (!divider.turnSegments) {
    return (
      <div role="listitem" data-boundary={divider.boundary} className="px-1.5 pt-1.5 pb-0.5 text-[11px] font-medium text-gray-500">
        {divider.turn > 0 && !headed && `${t("log.turnNumber", { turn: divider.turn })} · `}
        {t(`phaseName.${divider.phase}`)}
      </div>
    );
  }

  const player = turnPlayer(divider.turnSegments);
  const color = getSeatColor(player?.player_id, seatOrder);
  return (
    <div role="listitem" data-boundary="Turn" className="px-1.5 pt-3 pb-1">
      <h4 className="flex items-center gap-2 text-xs font-bold">
        {player && (
          <span className="min-w-0 truncate" style={{ color }}>
            {player.player_id === viewer ? t("log.yourTurn") : <bdi>{shownPlayerName(boardNames, player)}</bdi>}
          </span>
        )}
        <span className="shrink-0 text-gray-400">{t("log.turnNumber", { turn: divider.turn })}</span>
        <span aria-hidden="true" className="h-px flex-1 opacity-40" style={{ backgroundColor: color }} />
      </h4>
      {divider.boundary === "Phase" && (
        <div className="pt-0.5 text-[11px] font-medium text-gray-500">{t(`phaseName.${divider.phase}`)}</div>
      )}
    </div>
  );
}
