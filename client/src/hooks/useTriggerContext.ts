import type { TFunction } from "i18next";
import { getPlayerDisplayName, useMultiplayerStore } from "../stores/multiplayerStore.ts";
import { formatTriggerContext } from "../viewmodel/triggerContext.ts";
import { useOwnSeat } from "./useOwnSeat.ts";

export function useTriggerContext(t: TFunction<"game">) {
  const ownSeat = useOwnSeat();
  useMultiplayerStore(s => s.playerNames);
  const name = (id: number) => getPlayerDisplayName(id, ownSeat, "seat");
  const contextLabels = (rows: unknown): string[] => Array.isArray(rows)
    ? rows.map(row => formatTriggerContext(row, t, ownSeat, name)).filter(label => label !== null)
    : [];
  return { ownSeat, contextLabels };
}
