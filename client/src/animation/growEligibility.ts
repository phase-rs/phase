import { useSyncExternalStore } from "react";
import { useReducedMotion } from "framer-motion";

import type { GameObject, ObjectId } from "../adapter/types.ts";
import { cardImageLookup } from "../services/cardImageLookup.ts";
import {
  getCardPrintings,
  residentCardLayoutSync,
  residentOraclePrintings,
  resolveOracleIdSync,
} from "../services/scryfall.ts";
import type { PrintingEntry } from "../services/scryfall.ts";
import { getEffectiveOffline, useEffectiveOffline } from "../stores/connectivityStore.ts";
import { useGameStore } from "../stores/gameStore.ts";
import { usePreferencesStore } from "../stores/preferencesStore.ts";
import type { BoardFlightMode, BoardFlightTiming } from "./boardMotion.ts";
import { skipsDrawMotion, subscribeDrawMotion } from "./cardFlightTiming.ts";

const ART_PRESERVING_FRAME_EFFECTS: Readonly<Record<string, true>> = { legendary: true };
const GROW_PERMANENT_TYPES: Readonly<Record<string, true>> = {
  Artifact: true,
  Creature: true,
  Enchantment: true,
  Land: true,
};
const NON_GROW_CORE_TYPES: Readonly<Record<string, true>> = { Battle: true, Planeswalker: true };
const NON_GROW_SUBTYPES: Readonly<Record<string, true>> = {
  Saga: true,
  Class: true,
  Case: true,
  Spacecraft: true,
  Planet: true,
};
const canStartGrowRead = () => !getEffectiveOffline();

export function canPrepareGrow(
  objectId: ObjectId, mode: BoardFlightMode | undefined, timing?: BoardFlightTiming, imageUrl?: string | null,
): boolean {
  return mode === "resolve-permanent" && !timing?.skipGrow && timing?.startedAtMs === undefined
    && growVerdict(objectId, imageUrl) !== "today";
}

function hasNormalSingleFaceLayout(obj: GameObject): boolean {
  if (obj.transformed || obj.flipped) return false;
  if (obj.back_face != null) return false;
  if (obj.merge_kind != null || (obj.merged_components?.length ?? 0) > 0) return false;
  if (obj.is_emblem || obj.is_conspiracy) return false;
  if (obj.case_state != null || obj.class_level != null) return false;
  if (obj.name.includes(" // ")) return false;
  const cardTypes = obj.card_types;
  if (!cardTypes?.core_types.some((type) => GROW_PERMANENT_TYPES[type] === true)) return false;
  if (cardTypes.core_types.some((type) => NON_GROW_CORE_TYPES[type] === true)) return false;
  if (cardTypes.subtypes.some((type) => NON_GROW_SUBTYPES[type] === true)) return false;
  return true;
}

function growCandidate(obj: GameObject | undefined): GameObject | null {
  if (!obj || obj.face_down) return null;
  if (obj.display_source === "Token"
    || (obj.is_token === true && obj.display_source !== "Card")) return null;
  return hasNormalSingleFaceLayout(obj) ? obj : null;
}

/** The oracle ID of a card that could grow into a battlefield tile. */
export function growCandidateOracleId(obj: GameObject | undefined): string | null {
  const candidate = growCandidate(obj);
  if (!candidate) return null;
  const lookup = cardImageLookup(candidate);
  const oracleId = (lookup.oracleId ?? resolveOracleIdSync(lookup.name))?.toLowerCase();
  // Levelers and prototypes print a second cost and P/T box below the first,
  // so their lower half does not line up with a plain `normal` frame.
  return oracleId && residentCardLayoutSync(oracleId) === "normal" ? oracleId : null;
}

function scryfallImageIdentity(url: string | null | undefined): string | null {
  if (!url) return null;
  const match = /^https?:\/\/([^/]+)\/(?:small|normal|large|art_crop)\/(front|back)\/[^/]+\/[^/]+\/([^/?#.]+)\.[a-z]+(?:[?#].*)?$/i.exec(url.trim());
  if (!match || match[1]?.toLowerCase() !== "cards.scryfall.io") return null;
  return `${match[2]?.toLowerCase()}/${match[3]?.toLowerCase()}`;
}

function isPlainModernFramePrinting(printing: PrintingEntry): boolean {
  if (printing.frame !== "2015") return false;
  if (printing.full_art !== false) return false;
  if (!Array.isArray(printing.frame_effects)) return false;
  if (printing.frame_effects.some((effect) => ART_PRESERVING_FRAME_EFFECTS[effect] !== true)) return false;
  if (typeof printing.border_color !== "string" || printing.border_color === "borderless") return false;
  return true;
}

/** Whether two Scryfall addresses, of any size, are the same picture. */
export function sameCardPicture(a: string, b: string): boolean {
  const identity = scryfallImageIdentity(a);
  return identity !== null && identity === scryfallImageIdentity(b);
}

/** Whether the grow warmers should run: the display and motion settings under
 *  which a card can grow into its tile. Classic warms too, since it grows. */
export function useGrowWarmEnabled(): boolean {
  const artCrop = usePreferencesStore((s) => s.battlefieldCardDisplay === "art_crop");
  const liveReducedMotion = useSyncExternalStore(subscribeDrawMotion, skipsDrawMotion, () => false);
  const reduceMotion = useReducedMotion();
  const moving = usePreferencesStore((s) => s.animationSpeedMultiplier > 0);
  const quality = usePreferencesStore((s) => s.vfxQuality);
  const offline = useEffectiveOffline();
  return artCrop && quality !== "minimal" && !liveReducedMotion && !reduceMotion && moving && !offline;
}

/** `unknown` while an eligible card's picture or printing list is pending. */
export type GrowVerdict = "grow" | "today" | "unknown";

export function growVerdict(
  objectId: ObjectId,
  shownImageUrl: string | null | undefined,
): GrowVerdict {
  if (usePreferencesStore.getState().battlefieldCardDisplay !== "art_crop") return "today";
  if (skipsDrawMotion()) return "today";
  const oracleId = growCandidateOracleId(useGameStore.getState().gameState?.objects[objectId]);
  if (!oracleId) return "today";
  const printings = residentOraclePrintings(oracleId);
  if (!printings && getEffectiveOffline()) return "today";
  // Undefined means an image is still possible; null means there is none.
  if (shownImageUrl === undefined) {
    return !printings || printings.some(isPlainModernFramePrinting) ? "unknown" : "today";
  }
  const identity = scryfallImageIdentity(shownImageUrl);
  if (!identity) return "today";
  if (!printings) return "unknown";
  const printing = printings.find((entry) =>
    entry.faces.some((face) => scryfallImageIdentity(face.normal) === identity));
  return printing !== undefined && isPlainModernFramePrinting(printing) ? "grow" : "today";
}

/** Returns null when skipped, otherwise a promise that settles after the read. */
export function warmGrowPrintings(objectId: ObjectId): Promise<void> | null {
  if (!canStartGrowRead()) return null;
  const oracleId = growCandidateOracleId(useGameStore.getState().gameState?.objects[objectId]);
  return oracleId ? getCardPrintings(oracleId, canStartGrowRead).then(() => undefined, () => undefined) : null;
}
