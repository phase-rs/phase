import { useRef, type ReactNode, type RefObject } from "react";

import type { PlayerId } from "../../adapter/types.ts";
import { keepActivationKeysLocal } from "../../hooks/useKeyboardShortcuts.ts";
import { useUiStore } from "../../stores/uiStore.ts";
import { PopoverMenu } from "../menu/PopoverMenu.tsx";
import { BadgeDisplayContext } from "./HudBadges.tsx";

const countClass = "flex h-6 min-w-7 shrink-0 items-center justify-center rounded-[7px] border border-white/15 bg-slate-900 px-1 text-[11px] font-bold text-slate-200";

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
  const pickerBeforeClick = useRef<PlayerId | null>(null);

  return (
    <PopoverMenu
      ariaLabel={label}
      variant="dialog"
      menuWidthPx={248}
      ownsActivationKeys
      matchTriggerScale
      fadeOnClose
      dismissWhenClipped={tabRef}
      returnFocus={tabRef ? () => tabRef.current?.focus({ preventScroll: true }) : undefined}
      renderTrigger={({ ref, open, toggle }) => (
        <button
          ref={ref}
          type="button"
          data-testid={testId}
          aria-label={count > 0 ? `${label} +${count}` : label}
          aria-expanded={open}
          onClick={(event) => { event.stopPropagation(); toggle(event); }}
          onKeyDown={keepActivationKeysLocal}
          className={tabRef ? "pointer-events-auto flex w-max shrink-0 items-center gap-px" : countClass}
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
          onClickCapture={() => { pickerBeforeClick.current = useUiStore.getState().enchantmentsDialogPlayer; }}
          onClick={() => {
            const player = useUiStore.getState().enchantmentsDialogPlayer;
            if (player !== null && player !== pickerBeforeClick.current) close();
          }}
        >
          {tabRef ? <BadgeDisplayContext.Provider value="inline">{children}</BadgeDisplayContext.Provider> : children}
        </div>
      )}
    </PopoverMenu>
  );
}
