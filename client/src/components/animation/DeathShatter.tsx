import { useEffect, useRef } from "react";

import { playDeathShatter, SHATTER_PADDING } from "./deathShatterCanvas.ts";

interface DeathShatterProps {
  position: { x: number; y: number; width: number; height: number };
  image: HTMLImageElement;
  /** Compresses the shatter with its step when presentation runs faster than 1. */
  timeScale?: number;
  onComplete: () => void;
}

export function DeathShatter({ position, image, timeScale = 1, onComplete }: DeathShatterProps) {
  const canvasRef = useRef<HTMLCanvasElement>(null);
  const onCompleteRef = useRef(onComplete);
  onCompleteRef.current = onComplete;
  // Survives StrictMode's effect replay, so completion still fires only once.
  const completedRef = useRef(false);

  useEffect(() => playDeathShatter(canvasRef.current, {
    position,
    image,
    timeScale,
    onComplete: () => {
      if (completedRef.current) return;
      completedRef.current = true;
      onCompleteRef.current();
    },
  }), [image, position, timeScale]);

  return (
    <canvas
      ref={canvasRef}
      style={{
        position: "fixed",
        left: position.x - SHATTER_PADDING,
        top: position.y - SHATTER_PADDING,
        width: position.width + SHATTER_PADDING * 2,
        height: position.height + SHATTER_PADDING * 2,
        pointerEvents: "none",
        zIndex: 46,
      }}
    />
  );
}
