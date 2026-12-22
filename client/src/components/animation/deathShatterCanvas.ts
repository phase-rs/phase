// ─── Death shatter drawing ───
// The Classic break, drawn on a canvas it is given: the board's `DeathShatter`
// element and the card that breaks beside its pile share it.

import type { PresentingBounds } from "../../utils/visibleRect.ts";

interface Fragment {
  // Source region on the card image
  sx: number;
  sy: number;
  sw: number;
  sh: number;
  // Current position and state
  x: number;
  y: number;
  vx: number;
  vy: number;
  rotation: number;
  rotationSpeed: number;
  alpha: number;
}

export interface DeathShatterRequest {
  /** The card's viewport box, before any turn. */
  position: { x: number; y: number; width: number; height: number };
  image: CanvasImageSource;
  /** Compresses the shatter with its step when presentation runs faster than 1. */
  timeScale?: number;
  /** How far the card is turned, clockwise. */
  angleDeg?: number;
  /** Viewport boxes the pieces may not paint in, read each frame. */
  keepClear?: () => readonly PresentingBounds[];
  onFirstFrame?: () => void;
  onComplete: () => void;
}

/** The whole break, before its time scale. */
export const CLASSIC_SHATTER_MS = 600;
const DURATION = CLASSIC_SHATTER_MS / 1000; // seconds
const GRAVITY = 200; // px/s^2
const FRAGMENT_COLS = 3;
const FRAGMENT_ROWS = 4;
const RED_FLASH_DURATION = 0.1; // seconds
const RAF_SAFETY_TIMEOUT_MS = 1100;
/** The canvas covers the card with room for scattered fragments, in px. */
export const SHATTER_PADDING = 200;

function generateFragments(width: number, height: number): Fragment[] {
  const fragments: Fragment[] = [];
  const cellW = width / FRAGMENT_COLS;
  const cellH = height / FRAGMENT_ROWS;
  const centerX = width / 2;
  const centerY = height / 2;

  for (let row = 0; row < FRAGMENT_ROWS; row++) {
    for (let col = 0; col < FRAGMENT_COLS; col++) {
      // Add random perturbation for organic look
      const perturbX = (Math.random() - 0.5) * cellW * 0.3;
      const perturbY = (Math.random() - 0.5) * cellH * 0.3;

      const sx = col * cellW;
      const sy = row * cellH;

      // Calculate outward velocity from center
      const fragCenterX = sx + cellW / 2;
      const fragCenterY = sy + cellH / 2;
      const dx = fragCenterX - centerX;
      const dy = fragCenterY - centerY;
      const dist = Math.sqrt(dx * dx + dy * dy) || 1;
      const speed = 150 + Math.random() * 150; // 150-300 px/s

      fragments.push({
        sx,
        sy,
        sw: cellW,
        sh: cellH,
        x: sx + perturbX,
        y: sy + perturbY,
        vx: (dx / dist) * speed,
        vy: (dy / dist) * speed,
        rotation: 0,
        rotationSpeed: (180 + Math.random() * 180) * (Math.random() > 0.5 ? 1 : -1), // 180-360 deg/s
        alpha: 1,
      });
    }
  }

  return fragments;
}

/** Plays the break on `canvas`, whose top-left lies `SHATTER_PADDING` outside
 *  the card's. Returns its cancel, which reports nothing; an effect that cannot
 *  draw completes at once. */
export function playDeathShatter(canvas: HTMLCanvasElement | null, {
  position, image, timeScale = 1, angleDeg = 0, keepClear, onFirstFrame, onComplete,
}: DeathShatterRequest): () => void {
  let completed = false;
  let animationFrame: number | null = null;
  let safetyTimer: ReturnType<typeof setTimeout> | null = null;
  const onVisibilityChange = () => {
    if (document.hidden) completeOnce();
  };
  const cancel = () => {
    completed = true;
    if (animationFrame !== null) cancelAnimationFrame(animationFrame);
    if (safetyTimer !== null) clearTimeout(safetyTimer);
    document.removeEventListener("visibilitychange", onVisibilityChange);
  };
  const completeOnce = () => {
    if (completed) return;
    cancel();
    onComplete();
  };

  // An instant effect or hidden tab has no frame to wait for.
  const ctx = timeScale <= 0 || document.hidden ? null : canvas?.getContext("2d");
  if (!canvas || !ctx) {
    completeOnce();
    return cancel;
  }

  const padding = SHATTER_PADDING;
  canvas.width = position.width + padding * 2;
  canvas.height = position.height + padding * 2;

  // The caller supplies an already-loaded image. Drawing it into the
  // offscreen canvas is the only image operation here; this effect never
  // starts a second network or custom-protocol request.
  const offscreen = document.createElement("canvas");
  offscreen.width = position.width;
  offscreen.height = position.height;
  const offCtx = offscreen.getContext("2d");
  if (!offCtx) {
    completeOnce();
    return cancel;
  }
  offCtx.drawImage(image, 0, 0, position.width, position.height);

  const fragments = generateFragments(position.width, position.height);
  const startTime = performance.now();
  // A turned card breaks along its own edges, while its pieces still fall down the screen.
  const turn = (angleDeg * Math.PI) / 180;
  const cos = Math.cos(turn);
  const sin = Math.sin(turn);
  let drawn = false;

  const tick = (now: number) => {
    if (completed) return;

    // Presentation time divided by the scale is the effect's own clock: the
    // same picture as at pace 1, only sooner (or later) in wall time.
    const elapsed = (now - startTime) / 1000 / timeScale;
    const progress = Math.min(elapsed / DURATION, 1);

    ctx.clearRect(0, 0, canvas.width, canvas.height);

    for (const frag of fragments) {
      const currentAlpha = 1 - progress;
      if (currentAlpha <= 0) continue;

      const alongX = frag.x + frag.vx * elapsed + frag.sw / 2 - position.width / 2;
      const alongY = frag.y + frag.vy * elapsed + frag.sh / 2 - position.height / 2;
      const currentRotation = turn + ((frag.rotation + frag.rotationSpeed * elapsed) * Math.PI) / 180;

      ctx.save();
      ctx.globalAlpha = currentAlpha;
      ctx.translate(
        padding + position.width / 2 + alongX * cos - alongY * sin,
        padding + position.height / 2 + alongX * sin + alongY * cos + 0.5 * GRAVITY * elapsed * elapsed,
      );
      ctx.rotate(currentRotation);
      ctx.drawImage(
        offscreen,
        frag.sx, frag.sy, frag.sw, frag.sh,
        -frag.sw / 2, -frag.sh / 2, frag.sw, frag.sh,
      );

      // Red tint flash in the first 0.1s of effect time (scaled with the rest)
      if (elapsed < RED_FLASH_DURATION) {
        ctx.globalCompositeOperation = "source-atop";
        ctx.fillStyle = `rgba(239, 68, 68, ${0.5 * (1 - elapsed / RED_FLASH_DURATION)})`;
        ctx.fillRect(-frag.sw / 2, -frag.sh / 2, frag.sw, frag.sh);
        ctx.globalCompositeOperation = "source-over";
      }

      ctx.restore();
    }

    for (const box of keepClear?.() ?? []) {
      ctx.clearRect(
        box.left - position.x + padding, box.top - position.y + padding,
        box.right - box.left, box.bottom - box.top,
      );
    }
    if (!drawn) {
      drawn = true;
      onFirstFrame?.();
    }

    if (progress >= 1) {
      completeOnce();
      return;
    }

    animationFrame = requestAnimationFrame(tick);
  };

  document.addEventListener("visibilitychange", onVisibilityChange);
  safetyTimer = setTimeout(completeOnce, RAF_SAFETY_TIMEOUT_MS * timeScale);
  animationFrame = requestAnimationFrame(tick);
  return cancel;
}
