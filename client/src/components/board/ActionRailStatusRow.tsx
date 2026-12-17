import { useLayoutEffect, useRef } from "react";

import { useIsCompactHeight } from "../../hooks/useIsCompactHeight.ts";
import { useIsMobile } from "../../hooks/useIsMobile.ts";
import { MobilePhaseChip } from "../controls/MobilePhaseChip.tsx";
import { PriorityModeChip } from "../controls/PriorityModeChip.tsx";
import { HandBadge } from "../hand/HandBadge.tsx";
import { DayNightBadge } from "../hud/HudBadges.tsx";
import { TurnStatusLine } from "../hud/TurnStatusLine.tsx";
import { MayTriggerAutoChoiceList } from "./MayTriggerAutoChoiceList.tsx";
import { PriorityYieldList } from "./PriorityYieldList.tsx";

/** Wrap inside the allocated dock. Portrait renders these chips on the left. */
export function ActionRailStatusRow({ playerHud }: { playerHud?: HTMLElement | null }) {
  const isMobile = useIsMobile();
  const isCompactHeight = useIsCompactHeight();
  // Below `lg` the row only displays in landscape (portrait docks these chips
  // on the left), so there a compact height is a short landscape screen.
  // Desktop keeps the full row, however short the window.
  const compact = isMobile && isCompactHeight;
  const rowRef = useRef<HTMLDivElement>(null);

  // The automatic dock is clear of the plate. A custom translation of
  // either widget can bring them level again on a short landscape screen.
  useLayoutEffect(() => {
    const row = rowRef.current;
    const rail = row?.closest<HTMLElement>('[data-flex-zone="actionRail"]');
    const hud = playerHud?.closest<HTMLElement>('[data-flex-zone="playerHud"]');
    if (!compact || !row || !rail || !hud || !playerHud) return;
    let side: Element | null = null;
    const measure = () => {
      const column = playerHud.querySelector("[data-player-hud-side-controls][data-placement='side']");
      if (column !== side) {
        if (side) sizes.unobserve(side);
        if (column) sizes.observe(column);
        side = column;
      }
      const plate = playerHud.getBoundingClientRect();
      const controls = side?.getBoundingClientRect();
      // Always begin at the natural size. Reusing the previous wrap can
      // alternate between clearing the plate and colliding with Undo.
      row.style.removeProperty("bottom");
      row.style.removeProperty("max-width");
      const box = row.getBoundingClientRect();
      const scale = rail.getBoundingClientRect().width / rail.offsetWidth;
      if (!(scale > 0)) return;
      const bounds = controls?.width && controls.height ? [plate, controls] : [plate];
      const level = bounds.filter((part) => box.bottom > part.top && box.top < part.bottom && box.right > part.left);
      if (!level.length) return;
      const room = (box.right - Math.max(...level.map((part) => part.right)) - 6) / scale;
      const widestChip = Math.max(1, ...Array.from(row.children, (child) => child.getBoundingClientRect().width / scale));
      if (room >= widestChip) row.style.maxWidth = `min(100%, ${Math.floor(room)}px)`;
      const wrapped = row.getBoundingClientRect();
      if (room < widestChip || bounds.some((part) => !level.includes(part) &&
        wrapped.bottom > part.top && wrapped.top < part.bottom && wrapped.left < part.right && wrapped.right > part.left)) {
        row.style.removeProperty("max-width");
        row.style.bottom = `${Math.ceil((box.bottom - Math.min(...bounds.map((part) => part.top)) + 6) / scale)}px`;
      }
    };
    const moves = new MutationObserver(measure);
    const sizes = new ResizeObserver(measure);
    for (const el of [rail, hud]) {
      moves.observe(el, { attributes: true, attributeFilter: ["style"] });
      sizes.observe(el);
    }
    sizes.observe(row);
    // A chip can outgrow the capped row without resizing the row itself.
    const chips = new ResizeObserver(measure);
    const observeChips = () => {
      chips.disconnect();
      for (const child of row.children) chips.observe(child);
      measure();
    };
    const children = new MutationObserver(observeChips);
    children.observe(row, { childList: true });
    observeChips();
    // The same column can move between the HUD and a portal in the rail.
    moves.observe(playerHud, { childList: true, subtree: true, attributes: true, attributeFilter: ["data-placement"] });
    // The in-flow edit toolbar moves the plate without resizing the widget.
    const field = hud.closest('[data-flex-zone="battlefield"]');
    if (field) sizes.observe(field);
    // A tall dock scrolls past the stationary HUD without moving the
    // widget's transform or resizing the status row.
    const dock = rail.closest("[data-action-dock]");
    dock?.addEventListener("scroll", measure, { passive: true });
    return () => {
      dock?.removeEventListener("scroll", measure);
      moves.disconnect();
      sizes.disconnect();
      children.disconnect();
      chips.disconnect();
      row.style.removeProperty("max-width");
      row.style.removeProperty("bottom");
    };
  }, [compact, playerHud]);

  return (
    <div
      ref={rowRef}
      data-testid="action-rail-status-row"
      data-tap-through
      // Compact chips keep their natural width (`shrink-0`): a line that cannot
      // hold a chip wraps it upward rather than squeezing it.
      className={`relative hidden max-w-full flex-row items-center justify-end gap-1.5 max-lg:landscape:flex lg:flex ${compact ? "flex-wrap-reverse [&>*]:shrink-0" : "flex-wrap"}`}
    >
      {/* <lg only: desktop conveys phase via the PhaseDot strips in
          PlayerHud, which are hidden on mobile. On short landscape the phase
          chip and the mode pair are the row's own chips, so each can wrap
          clear of the HUD. */}
      {compact ? (
        <>
          <MobilePhaseChip compact />
          <PriorityModeChip />
        </>
      ) : (
        <div data-tap-through className="flex shrink-0 items-center gap-1.5 lg:hidden">
          <MobilePhaseChip compact={isMobile} />
          {isMobile && <PriorityModeChip />}
        </div>
      )}
      {/* One width on the desktop, so a longer name moves no chip. */}
      <TurnStatusLine compact={compact} className={compact ? undefined : "lg:w-[8.5rem] lg:justify-center"} />
      <HandBadge compact={compact} />
      <DayNightBadge />
      {/* CR 117.3d: standing priority-yield summary chip, beside the
          auto-choice chip (self-hides when no yields stand). */}
      <PriorityYieldList />
      {/* CR 603.5: standing "don't ask again" auto-choice summary chip,
          beside the priority-yield chip (self-hides when none stand). */}
      <MayTriggerAutoChoiceList />
    </div>
  );
}
