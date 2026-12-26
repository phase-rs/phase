import { motion } from "framer-motion";
import { useEffect, useLayoutEffect, useState } from "react";
import { useTranslation } from "react-i18next";
import type { QuietRemoval } from "../../animation/presenters/types.ts";
import { QUIET_REMOVAL_BOX_MS } from "../../animation/quietRemoval.ts";
import { GAME_Z } from "../../constants/ui.ts";

export function QuietRemovalAnimation({ box }: { box: QuietRemoval }) {
  const { t } = useTranslation("game");
  const [started, setStarted] = useState(box.delayMs <= 0);
  useEffect(() => {
    if (started) return;
    const timer = setTimeout(() => setStarted(true), box.delayMs);
    return () => clearTimeout(timer);
  }, [box.delayMs, started]);
  useLayoutEffect(() => {
    if (started) box.start();
  }, [box, started]);
  if (!started) return null;

  const { x, y, width, height, angleDeg = 0 } = box.position;
  const exile = box.look === "exile";
  const duration = QUIET_REMOVAL_BOX_MS * box.timeScale / 1000;
  return (
    <motion.div
      data-quiet-removal={box.look}
      aria-hidden="true"
      initial={{ opacity: 1 }}
      animate={exile ? { opacity: [1, 1, 0], y: [0, -26] } : { opacity: [1, 1, 0], scale: [1, 1, 0.8] }}
      transition={{ duration, times: [0, 0.25, 1], ease: "linear", y: { duration, ease: "easeInOut" } }}
      onAnimationComplete={box.complete}
      style={{
        position: "fixed",
        left: x,
        top: y,
        width,
        height,
        zIndex: box.layer === "drawer" ? GAME_Z.mobileHandDrawer + 1 : 45,
        pointerEvents: "none",
      }}
    >
      <div
        className="absolute inset-0 flex items-center justify-center overflow-hidden rounded-md bg-black/60 p-1.5 text-center text-xs leading-tight text-white"
        style={{
          rotate: `${angleDeg}deg`,
          border: `1px solid ${exile ? "rgba(199,204,214,0.6)" : "rgba(139,147,167,0.6)"}`,
          boxShadow: exile ? "0 0 14px rgba(199,204,214,0.55)" : undefined,
        }}
      >
        <span style={{ rotate: `${-angleDeg}deg` }}>{box.cardName ?? t("animation.hiddenCard")}</span>
      </div>
    </motion.div>
  );
}
