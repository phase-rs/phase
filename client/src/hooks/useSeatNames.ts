import { useTranslation } from "react-i18next";

import type { PlayerId } from "../adapter/types.ts";
import { useGameStore } from "../stores/gameStore.ts";
import { getPlayerDisplayName, useMultiplayerStore } from "../stores/multiplayerStore.ts";
import { distinctSeatNames } from "../viewmodel/seatList.ts";

export function useSeatNames(viewer?: PlayerId) {
  const { t } = useTranslation("game");
  const playerNames = useMultiplayerStore((s) => s.playerNames);
  const players = useGameStore((s) => s.gameState?.players);

  return (seat: PlayerId, taken?: readonly string[]): string => {
    if (seat === viewer) return getPlayerDisplayName(seat, viewer, "seat");

    // Include unnamed seats so a fallback can collide with a chosen name.
    const seats = new Set(playerNames.keys());
    for (const player of players ?? []) seats.add(player.id);
    seats.add(seat);
    // Direction controls could make a name read like another one or turn the sentence around.
    // A word joiner between two braces keeps i18next from filling in a name like "{{responder}}".
    const table = new Map(Array.from(seats, (id) => [id, getPlayerDisplayName(id, viewer, "seat")
      .replace(/\p{Bidi_Control}/gu, "").replace(/\{(?=\{)/g, "{\u2060")]));
    return distinctSeatNames([seat], table,
      (name, id) => t("markers.playerAtSeat", { name, seat: id + 1 }), taken)[0];
  };
}
