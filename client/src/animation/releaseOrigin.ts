import type { ObjectId } from "../adapter/types.ts";
import { viewportCardPose, type CardPose } from "../components/animation/cardVfx/cardAnchors.ts";
import { useGameStore } from "../stores/gameStore.ts";
import type { BoardFlightLayer } from "./boardMotion.ts";

const RELEASE_ORIGIN_TTL_MS = 12_000;
export interface ReleaseOriginView {
  pose: CardPose;
  layer: BoardFlightLayer;
}
interface ReleaseOrigin {
  pose: CardPose;
  layer: BoardFlightLayer;
  at: number;
  generation: number;
  rewind: number;
  incarnation: number;
}
const origins = new Map<ObjectId, ReleaseOrigin>();

/** Snapshot the painted face before the gesture releases its transform. */
export function rememberReleaseFromElement(id: ObjectId, element: HTMLElement | null): (() => void) | undefined {
  const game = useGameStore.getState();
  const object = game.gameState?.objects[id];
  const pose = viewportCardPose(element);
  if (!pose || !object) return undefined;
  const layer = element?.closest("[data-drawer-card], [data-draw-drawer-hand]") ? "drawer" : "board";
  const origin: ReleaseOrigin = { pose, layer, at: performance.now(), generation: game.gameSessionGeneration,
    rewind: game.rewindCount, incarnation: object.incarnation ?? 0 };
  origins.set(id, origin);
  return () => { if (origins.get(id) === origin) origins.delete(id); };
}

export function takeRelease(id: ObjectId): ReleaseOriginView | null {
  const origin = origins.get(id);
  origins.delete(id);
  const game = useGameStore.getState();
  const object = game.gameState?.objects[id];
  return origin && object && origin.generation === game.gameSessionGeneration && origin.rewind === game.rewindCount
    && origin.incarnation === (object.incarnation ?? 0) && performance.now() - origin.at <= RELEASE_ORIGIN_TTL_MS
    ? { pose: origin.pose, layer: origin.layer } : null;
}

export function clearReleaseOrigin(id: ObjectId): void { origins.delete(id); }
export function clearReleaseOrigins(): void { origins.clear(); }
