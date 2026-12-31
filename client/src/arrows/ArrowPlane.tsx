import { useEffect, useId, useLayoutEffect, useRef } from "react";
import { createPortal } from "react-dom";

import { useArrowMotionScale } from "../hooks/useArrowMotionScale.ts";
import { useAnimationStore } from "../stores/animationStore.ts";
import { useGameStore } from "../stores/gameStore.ts";
import { ArrowStage, type StageInput } from "./ArrowStage.ts";

interface ArrowPlaneProps extends Omit<StageInput, "motionScale" | "session" | "cancellation"> {
  /** The z-index class of this plane among the game's layers. */
  level: string;
}

/** A see-through sheet over the board with arrows on it. It only passes on which arrows
 *  exist; its {@link ArrowStage} draws and moves them without rendering again. */
export function ArrowPlane({ level, ...input }: ArrowPlaneProps) {
  const session = useGameStore((s) => `${s.gameSessionGeneration}:${s.rewindCount}`);
  const motionScale = useArrowMotionScale();
  const cancellation = useAnimationStore((s) => s.presentationCancellationGeneration);

  const mask = useId();
  const planeRef = useRef<SVGGElement>(null);
  const edgeRef = useRef<SVGPathElement>(null);
  const labelRef = useRef<SVGPathElement>(null);
  const coverRef = useRef<SVGPathElement>(null);
  const stageRef = useRef<ArrowStage | null>(null);

  useLayoutEffect(() => {
    stageRef.current ??= new ArrowStage(planeRef.current!, [edgeRef.current!, labelRef.current!], coverRef.current!);
    stageRef.current.update({ ...input, session, motionScale, cancellation });
  });
  useEffect(() => () => {
    stageRef.current?.dispose();
    stageRef.current = null;
  }, []);

  return createPortal(
    <svg data-arrow-overlay="" className={`pointer-events-none fixed inset-0 ${level} h-full w-full`}>
      {/* Lines turn see-through over names, power boxes and pile counts, with a soft edge. */}
      <mask id={mask} maskUnits="userSpaceOnUse" x="0" y="0" width="100%" height="100%">
        <rect width="100%" height="100%" fill="#fff" />
        <path ref={edgeRef} fill="#8a8a8a" stroke="#8a8a8a" strokeWidth={5} strokeLinejoin="round" />
        <path ref={labelRef} fill="#2a2a2a" />
        {/* What lies under the panel isn't seen, so nothing makes way for it there. */}
        <path ref={coverRef} fill="#fff" />
      </mask>
      <g ref={planeRef} mask={`url(#${mask})`} />
    </svg>,
    document.body,
  );
}
