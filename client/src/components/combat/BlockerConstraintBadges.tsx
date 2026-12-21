import { useMemo } from "react";
import { createPortal } from "react-dom";
import { useTranslation } from "react-i18next";

import { useLiveElementRects } from "../../hooks/useLiveElementRects.ts";
import { objectAnchorSelectors } from "../../utils/objectAnchorSelector.ts";
import { useGameStore } from "../../stores/gameStore.ts";
import { useBlockerConstraints, type BlockerConstraint } from "./useBlockerConstraints.ts";


function badgeTone(status: BlockerConstraint["status"]): string {
  switch (status) {
    case "pending":
      return "border-rose-300/50 bg-rose-950/85 text-rose-100 animate-pulse";
    case "info":
      return "border-slate-300/40 bg-slate-900/85 text-slate-200";
  }
}

/**
 * Floating must-block / can't-block badge over each of the defending player's
 * creatures carrying an engine-provided blocker constraint (CR 509.1b/c).
 * Renders only while the local player is declaring blockers. Pure display of
 * engine-provided constraints vs the player's in-progress assignments
 * (see `useBlockerConstraints`).
 */
export function BlockerConstraintBadges() {
  const { t } = useTranslation("game");
  const { byObject } = useBlockerConstraints();
  const objects = useGameStore((s) => s.gameState?.objects);
  const anchors = useMemo(() => new Map(Array.from(byObject.keys(), id =>
    [String(id), objectAnchorSelectors(id)])), [byObject]);
  const rects = useLiveElementRects(anchors);

  if (byObject.size === 0) return null;

  return createPortal(
    <div data-arrow-overlay="" className="pointer-events-none fixed inset-0 z-40">
      {Array.from(byObject.values()).map((req) => {
        const anchor = rects.get(String(req.objectId));
        if (!anchor) return null;
        const exactNames = req.attackers
          .map((id) => objects?.[String(id)]?.name)
          .filter((name): name is string => !!name);
        const label =
          req.kind === "CantBlock"
            ? t("combat.cantBlockBadge")
            : exactNames.length > 0
              ? t("combat.mustBlockExactBadge", { attacker: exactNames.join(", ") })
              : t("combat.mustBlockBadge");
        // Display-only source attribution: suppress a self-source (intrinsic
        // requirement shows a bare badge) and skip ids that no longer resolve
        // (departed-source guard), mirroring PermanentCard.
        const names = req.sources
          .filter((id) => id !== req.objectId)
          .map((id) => objects?.[String(id)]?.name)
          .filter((n): n is string => !!n);
        const title = names.length
          ? `${label} ${t("preview.fromSource", { source: names.join(", ") })}`
          : label;
        return (
          <div
            key={req.objectId}
            className="absolute -translate-x-1/2 -translate-y-[120%]"
            style={{ left: anchor.left + anchor.width / 2, top: anchor.top }}
          >
            <span
              title={title}
              className={`flex items-center gap-1 whitespace-nowrap rounded-full border px-2 py-0.5 text-[11px] font-bold shadow-[0_4px_12px_rgba(0,0,0,0.5)] backdrop-blur-sm ${badgeTone(req.status)}`}
            >
              {/* Shield glyph — a creature that must / can't block. */}
              <svg viewBox="0 0 16 16" fill="none" stroke="currentColor" strokeWidth={1.6} className="h-3 w-3">
                <path strokeLinecap="round" strokeLinejoin="round" d="M8 2 3 4v4c0 3 2 5 5 6 3-1 5-3 5-6V4L8 2Z" />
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
