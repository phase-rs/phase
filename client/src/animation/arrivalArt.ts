import type { GameObject, GameState } from "../adapter/types.ts";
import { viewportCardPose, type CardPose } from "../components/animation/cardVfx/cardAnchors.ts";
import { cardImageLookup } from "../services/cardImageLookup.ts";
import { residentNormalPrinting, resolveOracleIdSync, warmCardPrintingMetadata } from "../services/scryfall.ts";
import { getEffectiveOffline } from "../stores/connectivityStore.ts";
import { useGameStore } from "../stores/gameStore.ts";
import { usePreferencesStore } from "../stores/preferencesStore.ts";
import { skipsDrawMotion } from "./cardFlightTiming.ts";

function canCropArrival(): boolean {
  const { animationSpeedMultiplier, battlefieldCardDisplay, vfxQuality } = usePreferencesStore.getState();
  return battlefieldCardDisplay === "art_crop" && animationSpeedMultiplier > 0
    && vfxQuality !== "minimal" && !skipsDrawMotion() && !getEffectiveOffline();
}

function candidateOracleId(obj: GameObject | undefined): string | undefined {
  if (!obj || obj.display_visible_to_viewer !== true || obj.face_down || obj.flipped || obj.transformed
    || obj.back_face || obj.merge_kind || obj.is_token || obj.display_source === "Token") return;
  const { core_types: types, subtypes } = obj.card_types;
  if (!types.some((type) => type === "Artifact" || type === "Creature" || type === "Enchantment" || type === "Land")
    || types.includes("Battle") || types.includes("Planeswalker")
    || subtypes.some((type) => type === "Saga" || type === "Class" || type === "Case" || type === "Spacecraft" || type === "Planet")) return;
  const lookup = cardImageLookup(obj);
  const oracleId = (lookup.oracleId ?? resolveOracleIdSync(lookup.name))?.toLowerCase();
  return oracleId && !usePreferencesStore.getState().artOverrides[oracleId] ? oracleId : undefined;
}

function warmArrivalPrinting(oracleId: string, obj: GameObject | undefined, allowed: () => boolean) {
  const { showOwnerPrintings, language } = usePreferencesStore.getState();
  const printing = showOwnerPrintings && obj?.printed_ref ? obj.printing : null;
  return printing
    ? warmCardPrintingMetadata(oracleId, allowed, { printing, language })
    : warmCardPrintingMetadata(oracleId, allowed);
}

/** Speculative text only, and only for faces already exposed by the adapter. */
export function startArrivalArtWarmup(): () => void {
  let active = true;
  const allowed = () => active && canCropArrival();
  const asked = new Set<string>();
  const warmCard = (obj: GameObject | undefined) => {
    const oracleId = candidateOracleId(obj);
    if (!oracleId || asked.has(oracleId)) return;
    const read = warmArrivalPrinting(oracleId, obj, allowed);
    if (!read) return;
    asked.add(oracleId);
    void read.then((outcome) => {
      if (outcome === "skipped") asked.delete(oracleId);
    });
  };
  const warm = (game: GameState | null) => {
    if (!game || !allowed()) return;
    for (const player of game.players) {
      for (const id of player.hand) warmCard(game.objects[id]);
    }
    for (const entry of game.stack) {
      if (entry.kind.type === "Spell") warmCard(game.objects[entry.id]);
    }
  };
  warm(useGameStore.getState().gameState);
  const unsubscribe = useGameStore.subscribe((state, previous) => {
    if (state.gameState?.objects !== previous.gameState?.objects) warm(state.gameState);
  });
  return () => { active = false; unsubscribe(); };
}

interface ArtTarget { pose: CardPose; imageAspect: number }
export type ArrivalArtAim = (front: HTMLImageElement | null | undefined) => ArtTarget | null;

/** Whether an arrival-close aim may warm its printing or only read resident
 *  metadata; a warm aim stops when its abort signal fires. */
export type ArrivalArtWarmth =
  | { kind: "resident-only" }
  | { kind: "warm"; signal?: AbortSignal };

/** Use the committed public face, including when the flying card will turn up. */
export function arrivalArtAim(
  surface: HTMLElement,
  obj: GameObject | undefined,
  warmth: ArrivalArtWarmth = { kind: "warm" },
): ArrivalArtAim | undefined {
  if (!canCropArrival()) return;
  const oracleId = candidateOracleId(obj);
  if (!oracleId) return;
  if (warmth.kind === "warm") {
    const { signal } = warmth;
    void warmArrivalPrinting(oracleId, obj, () => !signal?.aborted && surface.isConnected && canCropArrival());
  }
  let matched: { normal: string; art: string; image: HTMLImageElement } | null | undefined;
  return (front) => {
    if (matched === null || !canCropArrival() || !surface.isConnected
      || usePreferencesStore.getState().artOverrides[oracleId]) {
      matched = null;
      return null;
    }
    const image = surface.querySelector<HTMLImageElement>("img[data-permanent-art]");
    const normal = front?.complete && front.naturalWidth && front.naturalHeight ? front.currentSrc || front.src : null;
    const art = image?.complete && image.naturalWidth && image.naturalHeight
      && image.closest("[data-permanent-card]") === surface ? image.currentSrc || image.src : null;
    if (matched === undefined && normal && art && image) {
      const printing = residentNormalPrinting(oracleId, normal);
      if (printing?.frame === "2015" && printing.full_art === false && printing.border_color !== "borderless"
        && printing.frame_effects.every((effect) => effect === "legendary") && printing.faces[0]?.art_crop === art) {
        matched = { normal, art, image };
      }
    }
    // Decide once at the start of the close. A late read or a rebuilt tile must not restart it.
    if (!matched || normal !== matched.normal || art !== matched.art || image !== matched.image) {
      matched = null;
      return null;
    }
    const pose = viewportCardPose(image);
    if (!pose) matched = null;
    return pose ? { pose, imageAspect: image.naturalWidth / image.naturalHeight } : null;
  };
}

// Normalized window of a plain 2015 front. The destination trims this window with object-fit: cover.
const ART = { x: 0.5, y: 0.3348, w: 0.8402, h: 0.4402 };
interface Box { x: number; y: number; w: number; h: number }
export interface ArrivalCrop { box: Box; uv: Box; amount: number }

/** Close between the end of the front turn and touchdown, before any press frame. */
export function arrivalCropAmount(travel: number): number {
  const t = Math.max(0, (travel - 0.72) / (1 - 0.72));
  return t * t * (3 - 2 * t);
}

export function arrivalCrop(frame: Pick<CardPose, "w" | "h">, tile: CardPose, target: ArtTarget,
  amount: number, coverSourceAspect?: number): ArrivalCrop {
  const lerp = (a: number, b: number) => a + (b - a) * amount;
  const { pose: art, imageAspect } = target;
  const angle = tile.angleDeg * Math.PI / 180;
  const dx = art.x - tile.x;
  const dy = art.y - tile.y;
  // Express the art inset in the tile's rotating axes, not its viewport bounding box.
  const x = (dx * Math.cos(angle) + dy * Math.sin(angle)) / tile.w;
  const y = (-dx * Math.sin(angle) + dy * Math.cos(angle)) / tile.h;
  const w = lerp(1, art.w / tile.w) * frame.w;
  const h = lerp(1, art.h / tile.h) * frame.h;
  const ratio = art.w / art.h / imageAspect;
  const startRatio = coverSourceAspect ? frame.w / frame.h / coverSourceAspect : 1;
  const uw = lerp(Math.min(1, startRatio), ART.w * Math.min(1, ratio));
  const uh = lerp(Math.min(1, 1 / startRatio), ART.h * Math.min(1, 1 / ratio));
  return {
    box: { x: frame.w / 2 + x * amount * frame.w - w / 2, y: frame.h / 2 + y * amount * frame.h - h / 2, w, h },
    uv: { x: lerp(0.5, ART.x) - uw / 2, y: lerp(0.5, ART.y) - uh / 2, w: uw, h: uh },
    amount,
  };
}
