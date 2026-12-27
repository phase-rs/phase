import { useContext, useRef, type ReactNode, type RefObject } from "react";

import type { PlayerId } from "../../adapter/types.ts";
import { keepActivationKeysLocal } from "../../hooks/useKeyboardShortcuts.ts";
import { useUiStore } from "../../stores/uiStore.ts";
import { BoardInputGatedContext } from "../board/BoardInteractionContext.tsx";
import { PopoverMenu } from "../menu/PopoverMenu.tsx";
import { BadgeDisplayContext } from "./HudBadges.tsx";

const countClass = "flex h-6 min-w-7 shrink-0 items-center justify-center rounded-[7px] border border-white/15 bg-slate-900 px-1 text-[11px] font-bold text-slate-200";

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
  const inputGated = !!tabRef && boardInputGated;
  const pickerBeforeClick = useRef<PlayerId | null>(null);

  return (
    <PopoverMenu
      ariaLabel={label}
      variant="dialog"
      menuWidthPx={248}
      ownsActivationKeys
      matchTriggerScale
      fadeOnClose
      dismissed={inputGated}
      dismissWhenClipped={tabRef}
      isInsidePress={tabRef ? isOwnedDungeonMap : undefined}
      returnFocus={tabRef ? () => tabRef.current?.focus({ preventScroll: true }) : undefined}
      renderTrigger={({ ref, open, toggle }) => (
        <button
          ref={ref}
          type="button"
          disabled={inputGated}
          data-testid={testId}
          aria-label={count > 0 ? `${label} +${count}` : label}
          aria-expanded={open}
          onClick={(event) => { event.stopPropagation(); toggle(event); }}
          onKeyDown={keepActivationKeysLocal}
          className={tabRef ? "flex w-max shrink-0 items-center gap-px" : countClass}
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
      {(close) => (
        <div
          data-more-badges={badgeCap ?? ""}
          className={tabRef ? "flex flex-col gap-2 p-3" : "flex flex-wrap items-center gap-2 p-3"}
          // An Aura's click sets the picker seat; other badge interactions leave it unchanged.
          onClickCapture={tabRef ? () => { pickerBeforeClick.current = useUiStore.getState().enchantmentsDialogPlayer; } : undefined}
          onClick={tabRef ? () => {
            const player = useUiStore.getState().enchantmentsDialogPlayer;
            if (player !== null && player !== pickerBeforeClick.current) close();
          } : undefined}
        >
          {tabRef ? <BadgeDisplayContext.Provider value="inline">{children}</BadgeDisplayContext.Provider> : children}
        </div>
      )}
    </PopoverMenu>
  );
}
