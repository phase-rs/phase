import type { CSSProperties } from "react";
import { useTranslation } from "react-i18next";

import type { PlayerId } from "../../adapter/types.ts";
import { useOwnSeat } from "../../hooks/usePlayerId.ts";
import { getSeatColor } from "../../hooks/useSeatColor.ts";
import { useGameStore } from "../../stores/gameStore.ts";
import { getPlayerDisplayName, useMultiplayerStore } from "../../stores/multiplayerStore.ts";
import { commanderDamageEntriesFor } from "../../viewmodel/commanderColumn.ts";

interface CommanderDamageProps {
  playerId: PlayerId;
  compact?: boolean;
  /** For the dock under an opponent's piles, whose width the seat tabs give up: below 1280px wide
   *  the column is as narrow as the commander card (at least 4.75rem) and names each commander by
   *  its short name. Wider screens have the room, and keep the usual column. */
  fitCard?: boolean;
}

/**
 * Fallback threshold used only when FormatConfig.commander_damage_threshold
 * is unset (non-Commander formats that somehow produced commander-damage
 * entries). Real threshold comes from the engine's FormatConfig — see
 * crates/engine/src/types/format.rs.
 */
const DEFAULT_COMMANDER_DAMAGE_LETHAL = 21;

function shortCommanderName(name: string): string {
  return name.split(",")[0].split(" //")[0].trim();
}

/**
 * Pure renderer for engine-authored commander-damage grouping. The
 * grouping logic lives in `crates/engine/src/game/derived_views.rs`
 * (`derive_views`); this component never groups, filters, or aggregates
 * game state — CLAUDE.md: "The frontend is a display layer, not a logic
 * layer." Reads `gameState.derived.commander_damage_by_attacker`, which
 * the adapter attaches from the wire-format `ClientGameState.derived`
 * envelope on every state snapshot.
 */
export function CommanderDamage({ playerId, compact = false, fitCard = false }: CommanderDamageProps) {
  const { t } = useTranslation("game");
  const gameState = useGameStore((s) => s.gameState);
  const playerNames = useMultiplayerStore((s) => s.playerNames);
  const ownSeat = useOwnSeat();
  const threshold =
    gameState?.format_config?.commander_damage_threshold ??
    DEFAULT_COMMANDER_DAMAGE_LETHAL;

  // Per-victim grouping lives in viewmodel/commanderColumn, shared with
  // PlayerArea's column-visibility gate so the wrapper renders from the exact
  // same set this component does (they previously drifted — see that module).
  const entriesForVictim = gameState ? commanderDamageEntriesFor(gameState, playerId) : [];

  if (entriesForVictim.length === 0) return null;

  return (
    <div
      className={compact ? "flex flex-col gap-0.5" : "flex flex-col gap-1"}
      data-testid={`commander-damage-${playerId}`}
      // The `fitCard` column is the card's width as laid out (the zoom is divided back out), or 4.75rem.
      style={{ zoom: "var(--screen-scale)", "--damage-column": "max(var(--card-w) / var(--screen-scale), 4.75rem)" } as CSSProperties}
    >
      {entriesForVictim.map(({ attacker, views }) => {
        const attackerId = Number(attacker) as PlayerId;
        const attackerLabel = attackerId === ownSeat
          ? t("player.you")
          : playerNames.get(attackerId)
            ?? getPlayerDisplayName(attackerId, ownSeat, ownSeat === undefined ? "seat" : "opponent");
        const attackerSeatColor = getSeatColor(attackerId, gameState?.seat_order);
        const total = views.reduce((n, e) => n + e.damage, 0);
        const showAttackerLabel = views.length > 1;
        return (
          <div
            key={`from-${attacker}`}
            className={
              compact
                ? "flex min-w-0 flex-col gap-0.5 border-l pl-0.5"
                : "flex min-w-0 flex-col gap-1 border-l-2 pl-1"
            }
            style={{ borderLeftColor: attackerSeatColor }}
            title={t("player.commanderDamageFrom", { source: attackerLabel, damage: total, threshold })}
          >
            {showAttackerLabel && (
              <span
                className={compact
                  ? "flex items-center gap-0.5 text-[8px] font-semibold uppercase tracking-wide"
                  : "flex items-center gap-1 text-[9px] font-semibold uppercase tracking-[0.12em]"}
                style={{ color: attackerSeatColor }}
              >
                <span
                  aria-hidden
                  className={compact ? "h-1 w-1 shrink-0 rounded-full" : "h-1.5 w-1.5 shrink-0 rounded-full"}
                  style={{ backgroundColor: attackerSeatColor }}
                />
                <span className={compact ? "max-w-[4rem] truncate" : `max-w-[7rem] truncate ${fitCard ? "max-xl:max-w-[calc(var(--damage-column)_-_1.25rem)]" : ""}`}>
                  {attackerLabel}
                </span>
              </span>
            )}
            {views.map((view) => {
              const obj = gameState?.objects[view.commander];
              const name = obj?.name ?? `#${view.commander}`;
              const shortName = shortCommanderName(name);
              const isLethal = view.damage >= threshold;
              const isWarning = view.damage >= threshold * 0.75;
              const progress = Math.min(100, Math.max(0, (view.damage / threshold) * 100));
              const tone = isLethal
                ? {
                    bar: "bg-red-400",
                    card: "border-red-400/45 bg-red-950/55 text-red-50 shadow-red-950/25",
                    count: "bg-red-400 text-red-950",
                  }
                : isWarning
                  ? {
                      bar: "bg-amber-300",
                      card: "border-amber-300/35 bg-amber-950/38 text-amber-50 shadow-amber-950/20",
                      count: "bg-amber-300 text-amber-950",
                    }
                  : {
                      bar: "bg-slate-300",
                      card: "border-white/10 bg-slate-950/72 text-slate-100 shadow-black/20",
                      count: "bg-white/12 text-slate-50 ring-1 ring-white/15",
                    };
              return (
                <div
                  key={`${view.commander}`}
                  className={`${
                    compact
                      ? "w-[4.75rem] rounded border px-1 py-0.5 text-[9px] shadow-sm"
                      : `w-[8.75rem] rounded-md border px-2 py-1 text-[10px] shadow-md ${fitCard ? "max-xl:w-[calc(var(--damage-column)_-_0.375rem)] max-xl:px-1.5" : ""}`
                  } overflow-hidden ${tone.card}`}
                  title={t("player.commanderDamageFrom", { source: name, damage: view.damage, threshold })}
                >
                  <div className={`flex min-w-0 items-center justify-between ${compact ? "gap-1" : "gap-2"}`}>
                    <span className="min-w-0 truncate font-semibold leading-none">
                      {compact || fitCard ? shortName : name}
                      {fitCard && <span className="max-xl:hidden">{name.slice(shortName.length)}</span>}
                    </span>
                    <span className={`inline-flex shrink-0 items-center justify-center rounded-full font-black leading-none tabular-nums ${
                      compact ? "h-3.5 min-w-3.5 px-0.5 text-[9px]" : "h-4 min-w-4 px-1 text-[10px]"
                    } ${tone.count}`}
                    >
                      {view.damage}
                    </span>
                  </div>
                  <div className={`${compact ? "mt-0.5 h-0.5" : "mt-1 h-1"} overflow-hidden rounded-full bg-black/35`}>
                    <div
                      aria-hidden
                      className={`h-full rounded-full ${tone.bar}`}
                      style={{ width: `${progress}%` }}
                    />
                  </div>
                </div>
              );
            })}
          </div>
        );
      })}
    </div>
  );
}
