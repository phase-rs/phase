import { useState, useSyncExternalStore } from "react";

import { GAME_Z_LAYER } from "../../constants/ui.ts";
import {
  getTargetsIllegalCuesSnapshot,
  subscribeTargetsIllegalCues,
  type TargetsIllegalCue,
} from "../../animation/targetsIllegalCues.ts";
import { TargetsIllegalMark } from "./TargetsIllegalMark.tsx";

type TargetsIllegalNotice = Extract<TargetsIllegalCue, { mode: "notice" }>;

/**
 * The notice half of the "all targets illegal" cue: a centred pill where the
 * card was. Slot cues are drawn by the stack entry itself.
 */
export function TargetsIllegalNoticeLayer() {
  const cues = useSyncExternalStore(
    subscribeTargetsIllegalCues,
    getTargetsIllegalCuesSnapshot,
    getTargetsIllegalCuesSnapshot,
  );
  const [root, setRoot] = useState<HTMLDivElement | null>(null);
  const rootRect = root?.getBoundingClientRect();
  const origin = rootRect && rootRect.width > 0 && rootRect.height > 0
    ? { left: rootRect.left, top: rootRect.top }
    : { left: 0, top: 0 };
  const notices = cues.filter(
    (cue): cue is TargetsIllegalNotice => cue.mode === "notice",
  );

  return (
    <div
      ref={setRoot}
      data-targets-illegal-notice-layer
      aria-hidden
      className={`pointer-events-none fixed inset-0 ${GAME_Z_LAYER.boardChoiceGrid}`}
    >
      {notices.map((cue) => (
        <div
          key={cue.key}
          data-targets-illegal-notice
          className="pointer-events-none absolute"
          style={{
            left: cue.rect.left - origin.left,
            top: cue.rect.top - origin.top,
            width: cue.rect.width,
            height: cue.rect.height,
          }}
        >
          <TargetsIllegalMark cardSize={{ width: cue.rect.width, height: cue.rect.height }} />
        </div>
      ))}
    </div>
  );
}
