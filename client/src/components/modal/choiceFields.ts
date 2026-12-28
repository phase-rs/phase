import type { PlayerRef } from "../../adapter/types.ts";

export function fields<K extends string>(value: unknown, ...keys: K[]): value is Record<K, unknown> {
  return value != null && typeof value === "object" && !Array.isArray(value)
    && Object.keys(value).length === keys.length && keys.every(key => Object.hasOwn(value, key));
}

export function text(value: unknown): value is string {
  return typeof value === "string" && value.trim().length > 0;
}

export function validId(value: unknown): value is number {
  return typeof value === "number" && Number.isSafeInteger(value) && value >= 0;
}

// PlayerId is a u8 on the wire. Object IDs have a separate range.
export function validPlayerId(value: unknown) {
  return validId(value) && value <= 255;
}

export function validPlayer(player: PlayerRef) {
  return player?.type === "You" ? fields(player, "type")
    : player?.type === "Player" && fields(player, "type", "id") && validPlayerId(player.id);
}
