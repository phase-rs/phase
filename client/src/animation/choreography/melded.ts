import { audioManager } from "../../audio/AudioManager.ts";
import type { MeldForgePiece, MeldStandIn } from "../../components/animation/MeldForgeAnimation.tsx";
import { FORGE_YELLOW } from "../../components/animation/particleEffects.ts";
import { useAnimationStore } from "../../stores/animationStore.ts";
import { useGameStore } from "../../stores/gameStore.ts";
import { usePreferencesStore } from "../../stores/preferencesStore.ts";
import { copyTileFace, dropPileParts, faceKey, tilePictureRequest } from "../cardTurn.ts";
import { tileAngle, tileZoom } from "../tilePose.ts";
import { MELDED_CARD_SCALE } from "../../components/board/boardSizing.ts";
import { MELD_FORGE_PHASES } from "../types.ts";
import type { Choreography } from "../presenters/types.ts";
import { visiblePostEventSnapshot, visiblePreEventSnapshot } from "./snapshots.ts";

/** Card size used when neither meld card has a measured board position. */
const MELD_FALLBACK_CARD_SIZE = { width: 80, height: 112 };

export const presentMelded: Choreography = (effect, context) => {
  const { event } = effect;
  if (event.type !== "Melded") return;
  const { classic, owningStepMs, reduceMotion, vfxQuality } = context;

  // CR 701.42a: forge the pair on the board, then turn the fused blank
  // over to the melded permanent's combined face.
  if (owningStepMs <= 0) return;
  const { object_id, partner_id } = event.data;
  const sourceRect = classic.objectRect(object_id);
  const partnerRect = classic.objectRect(partner_id);
  const measured = [sourceRect, partnerRect].filter((rect): rect is DOMRect => rect != null);
  const centers = measured.map((rect) => classic.center(rect));
  const center = centers.length > 0
    ? {
        x: centers.reduce((sum, point) => sum + point.x, 0) / centers.length,
        y: centers.reduce((sum, point) => sum + point.y, 0) / centers.length,
      }
    : { x: window.innerWidth / 2, y: window.innerHeight / 2 };
  // How each card stands now, so it leaves the board at its tile's angle and size.
  // A card in a collapsed pile stands where the pile's tile does, as its rect does.
  const pose = (objectId: number) => {
    const tile = document.querySelector<HTMLElement>(`[data-permanent-card="${objectId}"]`)
      ?? document.querySelector<HTMLElement>(`[data-permanent-card][data-grouped-ids~="${objectId}"]`);
    if (!tile?.offsetWidth) return null;
    const zoom = tileZoom(tile);
    return { tile, tilt: tileAngle(tile), width: tile.offsetWidth * zoom, height: tile.offsetHeight * zoom, zoom };
  };
  const poses = { [object_id]: pose(object_id), [partner_id]: pose(partner_id) };
  const posed = poses[object_id] ?? poses[partner_id];
  // The forge works with upright cards: an art-crop tile is landscape, as is a
  // tapped card's rect.
  const upright = ({ width, height }: { width: number; height: number }) =>
    ({ width: Math.min(width, height), height: Math.max(width, height) });
  const cardSize = posed
    ? upright(posed)
    : measured.length > 0
    ? upright(measured[0])
    : MELD_FALLBACK_CARD_SIZE;
  // What a card's tile paints now, to stand for it while its picture loads.
  const standIn = (tile: HTMLElement): MeldStandIn => {
    const node = copyTileFace(tile);
    // One card leaves, so its copy must not carry a status only some of its pile has.
    dropPileParts(node);
    const { offsetWidth: width, offsetHeight: height } = tile;
    const paint = window.getComputedStyle(tile);
    node.style.opacity = paint.opacity;
    // Out of the board, the copy no longer inherits the board's card sizes.
    for (const name of ["--card-w", "--art-crop-w"]) node.style.setProperty(name, `${width}px`);
    for (const name of ["--card-h", "--art-crop-h"]) node.style.setProperty(name, `${height}px`);
    for (const name of ["--screen-scale", "--deco-scale"]) {
      node.style.setProperty(name, paint.getPropertyValue(name));
    }
    return { node, width, height };
  };
  // A face-down card gets no picture and no name.
  const hidden = (objectId: number) =>
    useGameStore.getState().gameState?.objects[objectId]?.face_down === true;
  const piece = (objectId: number, rect: DOMRect | null, side: -1 | 1): MeldForgePiece => {
    const at = rect ? classic.center(rect) : null;
    const tile = poses[objectId]?.tile;
    return {
      standIn: tile ? standIn(tile) : undefined,
      snapshot: hidden(objectId) ? null : visiblePreEventSnapshot(objectId),
      offset: at
        ? { x: at.x - center.x, y: at.y - center.y }
        : { x: side * cardSize.width * 1.5, y: 0 },
      tilt: poses[objectId]?.tilt ?? 0,
      size: (poses[objectId]?.width ?? cardSize.width) / cardSize.width,
    };
  };
  const after = useAnimationStore.getState().animationNewState?.objects[object_id];
  const result = after?.face_down ? null : visiblePostEventSnapshot(object_id);
  const melded = after?.zone === "Battlefield" && after.merge_kind === "Meld" ? after : null;
  // Set by the forge when it is cancelled; its blows still to come check it.
  const cues = { cancelled: false };
  const cancelled = () => cues.cancelled || context.presentationLifetime?.aborted === true;
  // The melded tile's own layout box is a card tile's, before the board's zoom:
  // landscape where the tiles are art crops.
  const tileBox = posed
    ? { width: posed.width / posed.zoom, height: posed.height / posed.zoom }
    : cardSize;
  // The forge holds both board cards hidden until the update has committed.
  classic.spawnMeldForge({
    survivorId: object_id,
    partnerId: partner_id,
    snapshotSeq: context.snapshotSeq,
    signal: context.presentationLifetime,
    survivorIncarnation: melded ? melded.incarnation ?? 0 : null,
    tileFace: melded ? faceKey(melded) : null,
    tileRequest: result && melded
      ? tilePictureRequest(melded, usePreferencesStore.getState().battlefieldCardDisplay)
      : null,
    cues,
    tileSize: {
      width: tileBox.width * MELDED_CARD_SCALE,
      height: tileBox.height * MELDED_CARD_SCALE,
    },
    center,
    cardSize,
    source: piece(object_id, sourceRect, -1),
    partner: piece(partner_id, partnerRect, 1),
    result,
    durationMs: owningStepMs,
  });

  // The hammer blows always ring. Particles and screen shake move the
  // board, so they honor reduced motion as well as the VFX quality —
  // as the forge itself does by cross-fading instead.
  const animatesVfx = vfxQuality !== "minimal" && !reduceMotion;
  const at = (fraction: number) => fraction * owningStepMs;
  if (animatesVfx) {
    classic.scheduleStepTimeout(
      () => {
        if (cancelled()) return;
        classic.particles.forgeHeat(
          center.x,
          center.y,
          at(MELD_FORGE_PHASES.fused - MELD_FORGE_PHASES.gathered),
        );
      },
      at(MELD_FORGE_PHASES.gathered),
    );
  }
  MELD_FORGE_PHASES.strikes.forEach((strikeAt, blow) => {
    const isFinalBlow = blow === MELD_FORGE_PHASES.strikes.length - 1;
    classic.scheduleStepTimeout(() => {
      if (cancelled()) return;
      audioManager.playSfx("DamageDealt", isFinalBlow ? 1 : 0.7);
      if (!animatesVfx) return;
      classic.particles.forgeStrike(
        center.x,
        center.y,
        (blow + 1) / MELD_FORGE_PHASES.strikes.length,
      );
      if (vfxQuality === "full") {
        classic.screenShake(isFinalBlow ? "medium" : "light");
      }
    }, at(strikeAt));
  });
  if (animatesVfx) {
    classic.scheduleStepTimeout(
      () => {
        if (!cancelled()) classic.particles.summonBurst(center.x, center.y, FORGE_YELLOW);
      },
      at(MELD_FORGE_PHASES.flipped),
    );
  }
};
