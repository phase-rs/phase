import { useLayoutEffect, useRef, type ReactNode } from "react";
import { motion, useReducedMotion } from "framer-motion";

import type { ObjectId } from "../../adapter/types.ts";
import {
  copyTileFace,
  faceKey,
  findTurnTile,
  fitMarkers,
  LANDING_ATTRIBUTE,
  TURN_PICTURE_WAIT_MS,
  tilePaintsFace,
  UNPAINTED_ATTRIBUTE,
  type TilePictureRequest,
} from "../../animation/cardTurn.ts";
import type { ForgeCues } from "../../animation/presenters/types.ts";
import { holdFlightVeil, releaseFlightVeilOnCommit } from "../../animation/presenters/flightVeilHold.ts";
import { trackFlight } from "../../animation/presentationTail.ts";
import { tileAngle, tileZoom } from "../../animation/tilePose.ts";
import { MELD_FORGE_PHASES } from "../../animation/types.ts";
import { useGameStore } from "../../stores/gameStore.ts";
import { useAnimationStore } from "../../stores/animationStore.ts";
import type { RGB } from "./particleSystem.ts";
import { forgeHeatColor } from "./particleEffects.ts";
import { MELDED_CARD_SCALE } from "../board/boardSizing.ts";
import { CardArtFallback } from "../card/CardArtFallback.tsx";
import {
  ResolvedAnimationImage,
  type AnimationImageSnapshot,
} from "./ResolvedAnimationImage.tsx";
import { TilePictureProbe } from "./TilePictureProbe.tsx";

/** A copy of what a board tile painted, at the tile's own layout size. */
export interface MeldStandIn {
  node: HTMLElement;
  width: number;
  height: number;
}

/** One card of the meld pair, as it looked on the board before melding. */
export interface MeldForgePiece {
  snapshot: AnimationImageSnapshot | null;
  /** The card's board center, relative to the forge point. */
  offset: { x: number; y: number };
  /** The angle and size, against `cardSize`, its tile stands at. */
  tilt: number;
  size: number;
  standIn?: MeldStandIn;
}

interface MeldForgeAnimationProps {
  /** Screen point the pair is forged over. */
  center: { x: number; y: number };
  /** Portrait size of one card of the pair. */
  cardSize: { width: number; height: number };
  source: MeldForgePiece;
  partner: MeldForgePiece;
  /** The melded permanent, showing its combined back face. */
  result: AnimationImageSnapshot | null;
  durationMs: number;
  survivorId: ObjectId;
  partnerId: ObjectId;
  snapshotSeq: number;
  signal?: AbortSignal;
  /** The melded permanent after the update, and the face its tile will paint. */
  survivorIncarnation: number | null;
  tileFace: string | null;
  /** What that tile will load, to warm the cache, and the box it loads into. */
  tileRequest: TilePictureRequest | null;
  tileSize: { width: number; height: number };
  cues: ForgeCues;
  onComplete: () => void;
}

const { gathered, strikes, fused, flipped } = MELD_FORGE_PHASES;
/** How far each card overlaps the forge center while the pair is pressed together. */
const PRESS_OFFSET = 0.32;
const RADIUS = 6;
const HANDOFF_FADE_MS = 160;
const LANDING_MS = 340;
/** How long past its own length a forge waits for its update to commit. */
const UNCOMMITTED_LIMIT_MS = 5000;

function css({ r, g, b }: RGB, alpha = 1): string {
  return `rgba(${Math.round(r)}, ${Math.round(g)}, ${Math.round(b)}, ${alpha})`;
}

/** Radial gradient of steel at `heat` — white-hot core fading to its rim color. */
function hotSteel(heat: number): string {
  return `radial-gradient(ellipse at 50% 50%, ${css(forgeHeatColor(1))} 0%, ${css(forgeHeatColor(heat))} 55%, ${css(forgeHeatColor(heat * 0.4), 0.95)} 100%)`;
}

/** Heat rising blow by blow, 0 before the first strike to 1 at fusion. */
const HEAT_TIMES = [0, gathered, ...strikes, fused, 1];
const HEAT_LEVELS = [0, 0, 0.35, 0.6, 0.85, 1, 1];

/** Keyframes that squash the pressed pair under each hammer blow. */
function strikeSquash(): { times: number[]; scaleX: number[]; scaleY: number[] } {
  const times = [0];
  const scaleX = [1];
  const scaleY = [1];
  for (const at of strikes) {
    times.push(at - 0.012, at, at + 0.035);
    scaleX.push(1, 1.05, 1);
    scaleY.push(1, 0.92, 1);
  }
  times.push(1);
  scaleX.push(1);
  scaleY.push(1);
  return { times, scaleX, scaleY };
}

/** The card as its tile stood, as wide as the piece and centred on it. */
function TileStandIn({ standIn, width }: { standIn: MeldStandIn; width: number }) {
  const host = useRef<HTMLDivElement>(null);
  useLayoutEffect(() => {
    host.current?.append(standIn.node);
    return () => standIn.node.remove();
  }, [standIn]);
  return (
    <div
      ref={host}
      data-tile-stand-in=""
      style={{
        position: "absolute",
        left: "50%",
        top: "50%",
        width: standIn.width,
        height: standIn.height,
        transform: `translate(-50%, -50%) scale(${width / standIn.width})`,
      }}
    />
  );
}

/** The board tile's look for a card with no picture yet. */
function textLook(snapshot: AnimationImageSnapshot | null): ReactNode {
  return snapshot
    ? <CardArtFallback name={snapshot.cardName} className="absolute inset-0 h-full w-full" />
    : undefined;
}

/**
 * A card's whole picture. `pending` stays under it, so the card is never dark
 * or missing while the picture loads, nor when a better source replaces it.
 */
function CardFace({ snapshot, pending }: { snapshot: AnimationImageSnapshot | null; pending?: ReactNode }) {
  const fallback = (
    <div className="flex h-full w-full items-center justify-center bg-black/70 p-1 text-center text-[0.6rem] text-white">
      {snapshot?.cardName}
    </div>
  );
  if (!snapshot) return pending ?? fallback;
  const picture = (
    <ResolvedAnimationImage
      snapshot={snapshot}
      size="normal"
      alt={snapshot.cardName}
      fallback={pending === undefined ? fallback : null}
      decoding="sync"
      // Positioned, so the picture paints over what stands in for it.
      style={{ position: "relative", width: "100%", height: "100%", objectFit: "cover" }}
    />
  );
  if (pending === undefined) return picture;
  return (
    <div className="relative h-full w-full">
      {pending}
      {picture}
    </div>
  );
}

/** One card of the pair: lifted off the board, pressed against its partner, heated, then fused away. */
function ForgePiece({
  piece,
  side,
  cardSize,
  duration,
}: {
  piece: MeldForgePiece;
  side: -1 | 1;
  cardSize: { width: number; height: number };
  duration: number;
}) {
  const pressX = side * cardSize.width * PRESS_OFFSET;
  const times = [0, gathered, fused - 0.06, fused, 1];
  return (
    <motion.div
      initial={{ x: piece.offset.x, y: piece.offset.y, rotate: piece.tilt, scale: piece.size, opacity: 1 }}
      animate={{
        x: [piece.offset.x, pressX, pressX, 0, 0],
        y: [piece.offset.y, 0, 0, 0, 0],
        rotate: [piece.tilt, side * 5, side * 5, 0, 0],
        scale: [piece.size, 1, 1, 1, 1],
        opacity: [1, 1, 1, 0, 0],
      }}
      transition={{ duration, times, ease: "easeInOut" }}
      style={{
        position: "absolute",
        left: -cardSize.width / 2,
        top: -cardSize.height / 2,
        width: cardSize.width,
        height: cardSize.height,
        borderRadius: RADIUS,
        overflow: "hidden",
      }}
    >
      <motion.div
        className="h-full w-full"
        animate={{
          filter: HEAT_LEVELS.map(
            (heat) => `brightness(${1 + heat * 0.7}) saturate(${1 + heat * 0.8}) sepia(${heat * 0.7})`,
          ),
        }}
        transition={{ duration, times: HEAT_TIMES }}
      >
        <CardFace
          snapshot={piece.snapshot}
          pending={piece.standIn
            ? <TileStandIn standIn={piece.standIn} width={cardSize.width} />
            : textLook(piece.snapshot)}
        />
      </motion.div>
      {/* Hot-metal glow washing over the card as it heats. */}
      <motion.div
        aria-hidden="true"
        animate={{ opacity: HEAT_LEVELS.map((heat) => heat * 0.85) }}
        transition={{ duration, times: HEAT_TIMES }}
        style={{
          position: "absolute",
          inset: 0,
          background: hotSteel(0.6),
          mixBlendMode: "screen",
        }}
      />
    </motion.div>
  );
}

/**
 * CR 701.42a: the two cards of a meld pair become one permanent. They are
 * forged together — gathered over an anvil, hammered white-hot, fused into one
 * blank — and the blank turns over to reveal the combined oversized card face
 * (CR 712.4a).
 */
export function MeldForgeAnimation({
  center,
  cardSize,
  source,
  partner,
  result,
  durationMs,
  survivorId,
  partnerId,
  snapshotSeq,
  signal,
  survivorIncarnation,
  tileFace,
  tileRequest,
  tileSize,
  cues,
  onComplete,
}: MeldForgeAnimationProps) {
  const reduceMotion = useReducedMotion();
  const duration = durationMs / 1000;
  const resultSize = {
    width: cardSize.width * MELDED_CARD_SCALE,
    height: cardSize.height * MELDED_CARD_SCALE,
  };
  const root = useRef<HTMLDivElement>(null);
  const latest = useRef({
    center, resultSize, reduceMotion, durationMs, survivorIncarnation, tileFace, cues, onComplete,
  });
  useLayoutEffect(() => {
    latest.current = {
      center, resultSize, reduceMotion, durationMs, survivorIncarnation, tileFace, cues, onComplete,
    };
  });

  // The forge outlives its step: both board cards stay hidden until the update
  // commits, and the finished card stays until the melded tile says it paints it.
  // The tile stands in its place and can be clicked there from the commit on.
  useLayoutEffect(() => {
    const veils = [holdFlightVeil(survivorId), holdFlightVeil(partnerId)];
    const unveil = () => {
      for (const release of veils.splice(0)) release();
    };
    /** The committed tile, kept out of sight but open to hits until its picture is there. */
    let unpainted: HTMLElement | null = null;
    const paint = () => {
      unpainted?.removeAttribute(UNPAINTED_ATTRIBUTE);
      unpainted = null;
    };
    let frame: number | undefined;
    let handoff: Animation[] = [];
    let landing: { tile: HTMLElement; picture: HTMLElement } | null = null;
    const settle = () => {
      landing?.picture.remove();
      landing?.tile.removeAttribute(LANDING_ATTRIBUTE);
      landing = null;
    };
    let stopWaiting = () => {};
    let untrack = () => {};
    let stopped = false;
    let limit: ReturnType<typeof setTimeout> | undefined;
    const stop = () => {
      if (stopped) return;
      stopped = true;
      stopWaiting();
      clearTimeout(limit);
      if (frame !== undefined) cancelAnimationFrame(frame);
      for (const animation of handoff) animation.cancel();
      signal?.removeEventListener("abort", cut);
      unveil();
      paint();
      settle();
      untrack();
    };
    const end = () => {
      if (stopped) return;
      // React takes the forge away after the next paint. Without its fade, the
      // finished card would flash back until then.
      if (root.current) root.current.style.visibility = "hidden";
      stop();
      latest.current.onComplete();
    };
    /** Ends a forge that was cancelled: its blows still to come stay silent. */
    const cut = () => {
      latest.current.cues.cancelled = true;
      end();
    };

    /** Fades the finished card as a picture of the tile moves from under it to the
     *  tile. The tile itself never moves, so it is clicked where it stands. */
    const land = (tile: HTMLElement | null) => {
      unveil();
      paint();
      const { center, resultSize } = latest.current;
      if (!tile || !tile.animate || !root.current?.animate) {
        end();
        return;
      }
      const at = tile.getBoundingClientRect();
      const zoom = tileZoom(tile);
      const width = tile.offsetWidth * zoom;
      // The picture lies in the tile, so a tapped tile turns the way it comes, too.
      const turn = (-tileAngle(tile) * Math.PI) / 180;
      const x = (center.x - at.x - at.width / 2) / zoom;
      const y = (center.y - at.y - at.height / 2) / zoom;
      const from = {
        translate: `${x * Math.cos(turn) - y * Math.sin(turn)}px ${x * Math.sin(turn) + y * Math.cos(turn)}px`,
        scale: String(width ? resultSize.width / width : 1),
      };
      const picture = copyTileFace(tile);
      landing = { tile, picture };
      // The picture is a still: a card whose numbers change under it, as when an Aura arrives, takes over at once.
      const numbers = () => {
        const object = useGameStore.getState().gameState?.objects[survivorId];
        return `${object?.power}/${object?.toughness}/${object?.damage_marked}/${object?.loyalty}`;
      };
      const pictured = numbers();
      tile.append(picture);
      fitMarkers(picture, tile);
      tile.setAttribute(LANDING_ATTRIBUTE, "");
      const fade = root.current.animate([{ opacity: 1 }, { opacity: 0 }], {
        duration: HANDOFF_FADE_MS, fill: "forwards",
      });
      const move = picture.animate(
        [from, { translate: "0px 0px", scale: "1" }],
        { duration: LANDING_MS, easing: "cubic-bezier(0.22,1,0.36,1)" },
      );
      handoff = [fade, move];
      move.onfinish = end;
      // A card that changes or leaves now must not show under the old face, nor
      // one whose tile was rebuilt, as in its new controller's row: that tile
      // stands in its place already.
      const guard = () => {
        const card = melded();
        if (card && findTurnTile(card) === tile && numbers() === pictured) frame = requestAnimationFrame(guard);
        else end();
      };
      frame = requestAnimationFrame(guard);
    };

    /** The melded permanent this update brought, while it still shows that face. */
    const melded = () => {
      const { survivorIncarnation: incarnation, tileFace } = latest.current;
      const object = useGameStore.getState().gameState?.objects[survivorId];
      return incarnation !== null && object?.zone === "Battlefield" && object.merge_kind === "Meld"
        && (object.incarnation ?? 0) === incarnation && faceKey(object) === tileFace
        ? { id: survivorId, incarnation }
        : null;
    };
    const waitForPicture = () => {
      const deadline = performance.now() + TURN_PICTURE_WAIT_MS;
      const check = () => {
        const card = melded();
        if (!card) {
          end();
          return;
        }
        const tile = findTurnTile(card);
        if (tile && tile !== unpainted) {
          paint();
          unpainted = tile;
          tile.setAttribute(UNPAINTED_ATTRIBUTE, "");
          unveil();
        }
        const face = latest.current.tileFace;
        const painted = tile !== null && face !== null && tilePaintsFace(tile, face);
        if (painted || performance.now() >= deadline) land(tile);
        else frame = requestAnimationFrame(check);
      };
      frame = requestAnimationFrame(check);
    };

    const initial = useGameStore.getState();
    // Aborted between being queued and mounting, a signal fires no event.
    if (signal?.aborted) {
      cut();
      return stop;
    }
    signal?.addEventListener("abort", cut, { once: true });
    untrack = trackFlight(snapshotSeq, cut);
    if (snapshotSeq > 0) {
      // An update that never commits must not keep the pair off the board.
      limit = setTimeout(end, latest.current.durationMs + UNCOMMITTED_LIMIT_MS);
      stopWaiting = releaseFlightVeilOnCommit(snapshotSeq, () => {
        clearTimeout(limit);
        const game = useGameStore.getState();
        // The same call reports a commit and every way of never getting one.
        const committed = !signal?.aborted && game.lastCommittedSeq >= snapshotSeq
          && useAnimationStore.getState().abandonedSnapshotSeq < snapshotSeq
          && game.gameSessionGeneration === initial.gameSessionGeneration
          && game.rewindCount === initial.rewindCount && game.pendingUndoId === initial.pendingUndoId;
        if (!committed) cut();
        // Under reduced motion the cross-fade has left by now: waiting for the
        // picture would leave the card's place empty.
        else if (latest.current.reduceMotion) end();
        else waitForPicture();
      });
    }
    return stop;
  }, [survivorId, partnerId, snapshotSeq, signal]);

  // With an update to wait for, the forge ends at its handoff instead.
  const onAnimationComplete = snapshotSeq > 0 ? undefined : onComplete;
  const probe = tileRequest && (
    <TilePictureProbe request={tileRequest} width={tileSize.width} height={tileSize.height} />
  );

  if (reduceMotion) {
    return (
      <>
        {probe}
        <motion.div
          data-testid="meld-forge-animation"
          initial={{ opacity: 0 }}
          animate={{ opacity: [0, 1, 1, 0] }}
          transition={{ duration, times: [0, 0.2, 0.85, 1] }}
          onAnimationComplete={onAnimationComplete}
          style={{
            position: "fixed",
            left: center.x - resultSize.width / 2,
            top: center.y - resultSize.height / 2,
            width: resultSize.width,
            height: resultSize.height,
            borderRadius: RADIUS,
            overflow: "hidden",
            pointerEvents: "none",
            zIndex: 50,
          }}
        >
          <CardFace snapshot={result} />
        </motion.div>
      </>
    );
  }

  const squash = strikeSquash();
  const flipTimes = [0, fused - 0.03, fused, flipped, 1];

  return (
    <>
      {probe}
      <div
        ref={root}
        data-testid="meld-forge-animation"
        aria-hidden="true"
        style={{
          position: "fixed",
          left: center.x,
          top: center.y,
          width: 0,
          height: 0,
          perspective: 1100,
          pointerEvents: "none",
          zIndex: 50,
        }}
      >
        {/* The pressed pair, squashed under each blow. */}
        <motion.div
          animate={{ scaleX: squash.scaleX, scaleY: squash.scaleY }}
          transition={{ duration, times: squash.times }}
          style={{ position: "absolute", left: 0, top: 0 }}
        >
          <ForgePiece piece={source} side={-1} cardSize={cardSize} duration={duration} />
          <ForgePiece piece={partner} side={1} cardSize={cardSize} duration={duration} />
        </motion.div>

        {/* The fused blank, turning over to the oversized combined face. An
            animated opacity flattens a 3D box, so the fade has a box of its own. */}
        <motion.div
          initial={{ opacity: 0 }}
          animate={{ opacity: [0, 0, 1, 1] }}
          transition={{ duration, times: [0, fused - 0.03, fused, 1] }}
          style={{ position: "absolute", left: 0, top: 0, width: 0, height: 0, perspective: 1100 }}
        >
          <motion.div
            initial={{ rotateY: 0, scale: 1 }}
            animate={{
              rotateY: [0, 0, 0, 180, 180],
              scale: [1, 1, 1, MELDED_CARD_SCALE, MELDED_CARD_SCALE],
            }}
            transition={{ duration, times: flipTimes, ease: "easeInOut" }}
            onAnimationComplete={onAnimationComplete}
            style={{
              position: "absolute",
              left: -cardSize.width / 2,
              top: -cardSize.height / 2,
              width: cardSize.width,
              height: cardSize.height,
              transformStyle: "preserve-3d",
            }}
          >
            <div
              style={{
                position: "absolute",
                inset: 0,
                borderRadius: RADIUS,
                backfaceVisibility: "hidden",
                background: hotSteel(1),
                boxShadow: `0 0 40px 14px ${css(forgeHeatColor(0.8), 0.8)}`,
              }}
            />
            <div
              style={{
                position: "absolute",
                inset: 0,
                borderRadius: RADIUS,
                overflow: "hidden",
                backfaceVisibility: "hidden",
                transform: "rotateY(180deg)",
                boxShadow: `0 0 32px 8px ${css(forgeHeatColor(0.75), 0.7)}`,
              }}
            >
              <CardFace snapshot={result} pending={textLook(result)} />
              {/* The revealed face cools from forge heat to its printed colors. */}
              <motion.div
                aria-hidden="true"
                animate={{ opacity: [0.9, 0.9, 0.9, 0.9, 0] }}
                transition={{ duration, times: flipTimes }}
                style={{
                  position: "absolute",
                  inset: 0,
                  background: hotSteel(0.9),
                  mixBlendMode: "screen",
                }}
              />
            </div>
          </motion.div>
        </motion.div>
      </div>
    </>
  );
}
