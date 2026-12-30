import { useContext, type ReactNode, type RefObject } from "react";

import { GAME_Z_LAYER } from "../../constants/ui.ts";
import { keepActivationKeysLocal } from "../../hooks/useKeyboardShortcuts.ts";
import { BoardInputGatedContext } from "../board/BoardInteractionContext.tsx";
import { PopoverMenu } from "../menu/PopoverMenu.tsx";
import { BadgeDisplayContext } from "./HudBadges.tsx";

const countClass = "flex h-6 min-w-7 shrink-0 items-center justify-center rounded-[7px] border border-white/15 bg-slate-900 px-1 text-[11px] font-bold text-slate-200";

// Allow for the tab's 6px overlap. The extension is narrower in portrait and smaller on short landscape to leave card taps.
const tabRowClass = "flex w-max shrink-0 items-center gap-px touch-phone:relative "
  + "touch-phone:before:absolute touch-phone:before:top-0 touch-phone:before:left-1/2 touch-phone:before:-translate-x-1/2 "
  + "touch-phone:before:w-[17px] touch-phone:portrait:before:w-[clamp(18px,20vw_-_56px,22px)] touch-phone:landscape:sm:before:w-[44px] "
  + "touch-phone:before:bottom-[calc(100%-50px)] touch-phone:landscape:max-sm:before:bottom-[calc(100%-23px)]"
  // Below 375px in portrait the 44th pixel takes too many taps from the card below.
  + " touch-phone:portrait:max-[375px]:before:bottom-[calc(100%-49px)]";

function isOwnedDungeonMap(target: Element, panel: HTMLElement): boolean {
  const anchorId = target.closest("[data-dungeon-map-for]")?.getAttribute("data-dungeon-map-for");
  return !!anchorId && panel.contains(document.getElementById(anchorId));
}

interface MoreBadgesProps {
  count: number;
  label: string;
  testId: "bar-more-badges" | "tab-more-badges";
  badgeCap?: number;
  tabRef?: RefObject<HTMLButtonElement | null>;
  faces?: ReactNode;
  children: ReactNode;
}

export function MoreBadges({ count, label, testId, badgeCap, tabRef, faces, children }: MoreBadgesProps) {
  const boardInputGated = useContext(BoardInputGatedContext);
  const dismissed = !!tabRef && boardInputGated;

  return (
    <PopoverMenu
      ariaLabel={label}
      variant="dialog"
      menuWidthPx={248}
      ownsActivationKeys
      dismissOnBoardFocus={!!tabRef}
      returnFocus={tabRef ? () => document.querySelector<HTMLButtonElement>("[data-game-menu-anchor] button")?.focus() : undefined}
      matchTriggerScale
      panelLayerClassName={tabRef ? GAME_Z_LAYER.boardOverlay : undefined}
      fadeOnClose
      dismissed={dismissed}
      dismissWhenClipped={tabRef}
      isInsidePortal={tabRef ? isOwnedDungeonMap : undefined}
      renderTrigger={({ ref, open, toggle }) => (
        <button
          ref={ref}
          type="button"
          disabled={dismissed}
          data-testid={testId}
          aria-label={count > 0 ? `${label} +${count}` : label}
          aria-expanded={open}
          onClick={(event) => { event.stopPropagation(); toggle(event); }}
          onKeyDown={(event) => {
            keepActivationKeysLocal(event);
            if (tabRef && open && event.key === "Escape" && !event.repeat) toggle(event);
          }}
          className={tabRef ? tabRowClass : countClass}
        >
          {tabRef ? (
            <BadgeDisplayContext.Provider value="face">
              {faces}
              {count > 0 && <span aria-hidden data-tab-badge-count="" className={countClass}>+{count}</span>}
            </BadgeDisplayContext.Provider>
          ) : `+${count}`}
        </button>
      )}
    >
      {() => (
        <div
          data-more-badges={badgeCap ?? ""}
          className={tabRef ? "flex flex-col gap-2 p-3" : "flex flex-wrap items-center gap-2 p-3"}
        >
          {tabRef ? <BadgeDisplayContext.Provider value="inline">{children}</BadgeDisplayContext.Provider> : children}
        </div>
      )}
    </PopoverMenu>
  );
}
