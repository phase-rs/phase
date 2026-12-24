import { useMemo } from "react";
import { createPortal } from "react-dom";
import { useTranslation } from "react-i18next";

import { useLiveElementRects } from "../../hooks/useLiveElementRects.ts";
import { objectAnchorSelectors } from "../../utils/objectAnchorSelector.ts";
import { useGameStore } from "../../stores/gameStore.ts";
import { useBlockRequirements } from "./useBlockRequirements.ts";


/**
 * Floating "needs N blockers" badge over each attacker with a minimum-blocker
 * requirement (menace / "blocked by N or more"). Renders only while the local
 * player is assigning blockers. It displays engine-provided requirements only;
 * the engine validates the submitted declaration.
 */
export function BlockRequirementBadges() {
  const { t } = useTranslation("game");
  const { byAttacker } = useBlockRequirements();
  const objects = useGameStore((s) => s.gameState?.objects);
  const anchors = useMemo(() => new Map(Array.from(byAttacker.keys(), id =>
    [String(id), objectAnchorSelectors(id)])), [byAttacker]);
  const rects = useLiveElementRects(anchors);

  if (byAttacker.size === 0) return null;

  return createPortal(
    <div data-arrow-overlay="" className="pointer-events-none fixed inset-0 z-40">
      {Array.from(byAttacker.values()).map((req) => {
        const anchor = rects.get(String(req.attackerId));
        if (!anchor) return null;
        const label = t("combat.blockNeedsBadge", { required: req.required });
        const baseTitle = t("combat.menaceRequirement", { count: req.required });
        // Display-only source attribution: suppress the self-source (Menace's
        // carrier is the attacker itself → bare badge) and skip ids that no
        // longer resolve (departed-source guard), mirroring AttackRequirementBadges.
        const names = req.sources
          .filter((id) => id !== req.attackerId)
          .map((id) => objects?.[String(id)]?.name)
          .filter((n): n is string => !!n);
        const title = names.length
          ? `${baseTitle} ${t("preview.fromSource", { source: names.join(", ") })}`
          : baseTitle;
        return (
          <div
            key={req.attackerId}
            className="absolute -translate-x-1/2 -translate-y-[120%]"
            style={{ left: anchor.left + anchor.width / 2, top: anchor.top }}
          >
            <span
              title={title}
              className="flex items-center gap-1 whitespace-nowrap rounded-full border border-rose-300/50 bg-rose-950/85 px-2 py-0.5 text-[11px] font-bold tabular-nums text-rose-100 shadow-[0_4px_12px_rgba(0,0,0,0.5)] backdrop-blur-sm"
            >
              {/* Two-pronged "menace" glyph — a single attacker needing multiple blockers. */}
              <svg viewBox="0 0 16 16" fill="none" stroke="currentColor" strokeWidth={1.6} className="h-3 w-3">
                <path strokeLinecap="round" strokeLinejoin="round" d="M3 2v4l2 2m6-6v4l-2 2M8 8v6m-3 0h6" />
              </svg>
              {label}
            </span>
          </div>
        );
      })}
    </div>,
    document.body,
  );
}
