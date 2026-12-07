import { useMemo } from "react";
import { useTranslation } from "react-i18next";

import type { GameObject, PlayerId } from "../../adapter/types.ts";
import {
  formatLifeReadout,
  lifeReadoutTitle,
  lifeTierClass,
  useDisplayedLife,
} from "../../hooks/useDisplayedLife.ts";
import { useGameStore } from "../../stores/gameStore.ts";
import { partitionByType } from "../../viewmodel/battlefieldProps.ts";
import { lifeBarModel, startingLifeForSeat } from "../../viewmodel/lifeBar.ts";
import { seatTurnTone } from "../../viewmodel/stateDisplay.ts";
import { useStateDisplay } from "../../hooks/useStateDisplay.ts";
import { LifeBarTrack } from "../controls/LifeBar.tsx";
import { HordeClockReadout } from "../controls/HordeClockReadout.tsx";
import { LandManaRail } from "../mana/LandManaRail.tsx";

interface CompactStripProps {
  playerId: PlayerId;
  onClick?: () => void;
  isActive?: boolean;
}

const TURN_CHROME = {
  rose: {
    card: "border-red-400 bg-black/60 ring-2 ring-red-400/40 shadow-[0_0_12px_rgba(248,113,113,0.4)]",
    dot: "bg-red-400",
    name: "text-red-300 font-semibold",
  },
  emerald: {
    card: "border-emerald-400 bg-black/60 ring-2 ring-emerald-400/40 shadow-[0_0_12px_rgba(52,211,153,0.4)]",
    dot: "bg-emerald-400",
    name: "text-emerald-300 font-semibold",
  },
};

export function CompactStrip({ playerId, onClick, isActive }: CompactStripProps) {
  const { t } = useTranslation("game");
  const gameState = useGameStore((s) => s.gameState);
  // CR 805.4a: every seat of a shared turn is marked, emerald for a teammate and
  // rose (red here) for an opponent.
  const stateDisplay = useStateDisplay();
  const turnTone = seatTurnTone(stateDisplay, playerId);
  const turnChrome = turnTone === null ? null : TURN_CHROME[turnTone];

  const { player, counts, landObjects } = useMemo(() => {
    const empty = {
      player: null,
      counts: { creatures: 0, other: 0 },
      landObjects: [] as GameObject[],
    };
    if (!gameState) return empty;

    const p = gameState.players[playerId];
    const battlefieldObjects = gameState.battlefield
      .map((id) => gameState.objects[id])
      .filter(Boolean)
      .filter((obj) => obj.controller === playerId);

    const partition = partitionByType(battlefieldObjects);
    // partitionByType returns ObjectIds; resolve the land ids back to objects
    // for the mana rail (it reads each land's available_mana_pips + tapped).
    const landObjects = partition.lands
      .map((id) => gameState.objects[id])
      .filter((obj): obj is GameObject => Boolean(obj));

    return {
      player: p,
      counts: {
        creatures: partition.creatures.length,
        other: partition.support.length + partition.planeswalkers.length + partition.other.length,
      },
      landObjects,
    };
  }, [gameState, playerId]);

  // Ticks with the damage animation rather than at snapshot commit, so every
  // seat in the strip moves on the same beat as the focused seat's `LifeTotal`.
  const displayedLife = useDisplayedLife(playerId);

  if (!player) return null;

  const isEliminated = player.is_eliminated ?? false;
  const isPhasedOut = player.status?.type === "PhasedOut";
  const handCount = player.hand.length;
  const startingLife = startingLifeForSeat(gameState, playerId);
  const barModel = lifeBarModel(displayedLife, startingLife);
  const numberColor = barModel?.numberColorHex ?? null;
  const lifeColor = lifeTierClass(displayedLife, startingLife);
  const lifeTitle = lifeReadoutTitle(t, displayedLife);
  const lifeAriaLabel =
    barModel && barModel.surplus > 0
      ? t("lifeTotal.surplus", {
          life: formatLifeReadout(displayedLife),
          surplus: barModel.surplus,
        })
      : lifeTitle;

  return (
    <button
      type="button"
      onClick={onClick}
      className={`flex items-center gap-3 rounded-lg border-2 px-3 py-2 shadow-md transition-all duration-300 hover:border-gray-400 hover:bg-gray-800/80 ${turnChrome ? turnChrome.card : isActive ? "border-amber-400 bg-gray-800/90 ring-2 ring-amber-400/40 shadow-amber-500/20" : "border-gray-500 bg-gray-900/80 shadow-black/30"} ${isEliminated || isPhasedOut ? "opacity-40 grayscale" : ""}`}
      data-testid={`compact-strip-${playerId}`}
    >
      {/* Player name and life (or the Horde defeat-clock for a seat with no
          life total — the frozen `life` field would read as a real total). */}
      <div className="flex min-w-0 flex-col items-start">
        {player.has_no_life_total ? (
          <>
            <div className="flex items-center gap-1">
              {turnChrome && <span className={`h-1.5 w-1.5 rounded-full animate-pulse ${turnChrome.dot}`} />}
              <span className={`text-xs ${turnChrome ? turnChrome.name : "text-gray-400"}`}>{t("player.opponent", { seat: playerId + 1 })}</span>
            </div>
            <HordeClockReadout playerId={playerId} />
          </>
        ) : (
          <>
            {/* Name and number share a row with the bar under it (mock-up life-bar.html). */}
            <div className="flex items-baseline gap-2">
              <div className="flex items-center gap-1">
                {turnChrome && <span className={`h-1.5 w-1.5 rounded-full animate-pulse ${turnChrome.dot}`} />}
                <span className={`text-xs ${turnChrome ? turnChrome.name : "text-gray-400"}`}>{t("player.opponent", { seat: playerId + 1 })}</span>
              </div>
              <span
                title={lifeAriaLabel}
                aria-label={lifeAriaLabel}
                style={numberColor ? { color: numberColor } : undefined}
                className={`text-lg font-bold tabular-nums ${numberColor ? "" : lifeColor}`}
              >
                {formatLifeReadout(displayedLife)}
              </span>
            </div>
            {barModel ? <LifeBarTrack model={barModel} className="w-full" /> : null}
          </>
        )}
      </div>

      {/* Hand count */}
      <div className="flex flex-col items-center" title={t("player.cardsInHand")}>
        <span className="text-[10px] text-gray-500">{t("player.hand")}</span>
        <span className="text-sm font-medium text-gray-300">{handCount}</span>
      </div>

      {/* Permanent counts */}
      {counts.creatures > 0 && (
        <PermanentCount label={t("player.creaturesAbbr")} count={counts.creatures} color="text-red-400" />
      )}
      {/* Lands surface as a per-source mana rail (untapped bright, tapped dimmed)
          rather than a bare count — see LandManaRail / manaAvailability. */}
      {landObjects.length > 0 && (
        <div className="flex flex-col items-center">
          <span className="text-[10px] text-gray-500">{t("player.landsAbbr")}</span>
          <LandManaRail lands={landObjects} />
        </div>
      )}
      {counts.other > 0 && (
        <PermanentCount label={t("player.otherAbbr")} count={counts.other} color="text-blue-400" />
      )}

      {/* Eliminated badge */}
      {isEliminated && (
        <span className="ml-1 rounded bg-red-900/60 px-1.5 py-0.5 text-[10px] font-bold text-red-300">
          {t("player.out")}
        </span>
      )}
    </button>
  );
}

function PermanentCount({ label, count, color }: { label: string; count: number; color: string }) {
  return (
    <div className="flex flex-col items-center">
      <span className="text-[10px] text-gray-500">{label}</span>
      <span className={`text-sm font-medium tabular-nums ${color}`}>{count}</span>
    </div>
  );
}
