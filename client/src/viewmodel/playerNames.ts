import i18n from "i18next";

/** Longer than any real seat name; the lobby allows 20 characters. */
const MAX_SHOWN_NAME_LENGTH = 64;
const INVISIBLE_CHARACTERS = /[\p{Cc}\p{Cf}\p{Cs}\p{Z}\p{Default_Ignorable_Code_Point}\u2800]/gu;
const DIRECTION_CONTROLS_AND_LINE_BREAKS = /[\p{Bidi_Control}\n\v\f\r\u0085\u2028\u2029]/gu;

/**
 * A direct P2P peer names itself without the lobby's checks, so its name can be
 * any JSON value, blank to the eye, or endless. `undefined` means the part that
 * would be shown has nothing to read. Keep display names single-line and
 * prevent direction controls from reaching standalone headings or copied text.
 */
function readableName(name: unknown): string | undefined {
  if (typeof name !== "string") return undefined;
  const characters = [...name];
  const shortened = characters.length > MAX_SHOWN_NAME_LENGTH;
  const shown = (shortened ? characters.slice(0, MAX_SHOWN_NAME_LENGTH).join("") : name)
    .replace(DIRECTION_CONTROLS_AND_LINE_BREAKS, "");
  if (!shown.replace(INVISIBLE_CHARACTERS, "")) return undefined;
  return shortened ? `${shown}…` : shown;
}

export function playerDisplayName(
  names: ReadonlyMap<number, string>,
  playerId: number,
  fallback: "opponent" | "seat" = "opponent",
): string {
  return readableName(names.get(playerId)) ?? i18n.t(`game:player.${fallback}`, { seat: playerId + 1 });
}

// The board uses a relative label for the viewer in some locally named games.
// Record its source on the name table it belongs to, not on the seat or text:
// an online player can use the same name, including on the very same seat.
const syntheticViewerSeats = new WeakMap<ReadonlyMap<number, string>, number>();

export function setSyntheticViewerName(names: Map<number, string>, seat: number): void {
  names.set(seat, "You");
  syntheticViewerSeats.set(names, seat);
}

/** Player name for a third-person log sentence. */
export function shownPlayerName(
  names: ReadonlyMap<number, string>,
  player: { player_id: number; name: string },
): string {
  if (!names.has(player.player_id) || syntheticViewerSeats.get(names) === player.player_id) return player.name;
  return playerDisplayName(names, player.player_id);
}
