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
export function ActionRailStatusRow() {
  const isMobile = useIsMobile();
  const isCompactHeight = useIsCompactHeight();
  // Below `lg` the row only displays in landscape (portrait docks these chips
  // on the left), so there a compact height is a short landscape screen.
  // Desktop keeps the full row, however short the window.
  const compact = isMobile && isCompactHeight;

  return (
    <div
      data-testid="action-rail-status-row"
      data-tap-through
      // Compact chips keep their natural width (`shrink-0`): a line that cannot
      // hold a chip wraps it upward rather than squeezing it.
      className={`hidden max-w-full flex-row items-center justify-end gap-1.5 max-lg:landscape:flex lg:flex ${compact ? "flex-wrap-reverse [&>*]:shrink-0" : "flex-wrap"}`}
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
