import { useMemo } from "react";
import { createPortal } from "react-dom";
import { useTranslation } from "react-i18next";

import { useLiveElementRects } from "../../hooks/useLiveElementRects.ts";
import { objectAnchorSelectors } from "../../utils/objectAnchorSelector.ts";
import { useGameStore } from "../../stores/gameStore.ts";
import { useAttackRequirements, type AttackRequirement } from "./useAttackRequirements.ts";


function badgeTone(status: AttackRequirement["status"]): string {
  switch (status) {
    case "satisfied":
      return "border-emerald-300/60 bg-emerald-950/85 text-emerald-100";
    case "pending":
      return "border-rose-300/50 bg-rose-950/85 text-rose-100 animate-pulse";
    case "info":
      return "border-slate-300/40 bg-slate-900/85 text-slate-200";
  }
}

/**
 * Floating must-attack / can't-attack badge over each of the active player's
 * creatures carrying an engine-provided attacker constraint (CR 508.1c/d).
 * Renders only while the local player is declaring attackers. Pure display of
 * engine-provided constraints vs the player's in-progress selection
 * (see `useAttackRequirements`).
 */
export function AttackRequirementBadges() {
  const { t } = useTranslation("game");
  const { byObject } = useAttackRequirements();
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
        const label =
          req.kind === "CantAttack"
            ? t("combat.cantAttackBadge")
            : req.status === "satisfied"
              ? t("combat.mustAttackSatisfiedBadge")
              : t("combat.mustAttackBadge");
        // Display-only source attribution: suppress a self-source (an intrinsic
        // requirement like Juggernaut shows a bare badge) and skip ids that no
        // longer resolve (departed-source guard), mirroring PermanentCard.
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
              {/* Sword glyph — a creature that must / can't attack. */}
              <svg viewBox="0 0 16 16" fill="none" stroke="currentColor" strokeWidth={1.6} className="h-3 w-3">
                <path
                  strokeLinecap="round"
                  strokeLinejoin="round"
                  d="M13 2 6.5 8.5m0 0-1.5-.5-2.5 2.5 2 2 2.5-2.5-.5-1.5m0 0 1.5 1.5M3 11l-1 3 3-1"
                />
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
