import { useRef, type ReactNode, type RefObject } from "react";
import { useTranslation } from "react-i18next";

import type { PlayerId } from "../../adapter/types.ts";
import { keepActivationKeysLocal } from "../../hooks/useKeyboardShortcuts.ts";
import { useUiStore } from "../../stores/uiStore.ts";
import { PopoverMenu } from "../menu/PopoverMenu.tsx";

interface MoreBadgesProps {
  count: number;
  testId: "bar-more-badges" | "tab-more-badges";
  badgeCap?: number;
  tabRef?: RefObject<HTMLButtonElement | null>;
  children: ReactNode;
}

export function MoreBadges({ count, testId, badgeCap, tabRef, children }: MoreBadgesProps) {
  const { t } = useTranslation("game");
  const pickerBeforeClick = useRef<PlayerId | null>(null);
  const title = t("playerBar.detailsTitle");

  return (
    <PopoverMenu
      ariaLabel={title}
      variant="dialog"
      menuWidthPx={248}
      ownsActivationKeys
      matchTriggerScale
      fadeOnClose
      dismissWhenClipped={tabRef}
      renderTrigger={({ ref, open, toggle }) => (
        <button
          ref={ref}
          type="button"
          data-testid={testId}
          aria-label={`${title} +${count}`}
          aria-expanded={open}
          onClick={(event) => { event.stopPropagation(); toggle(event); }}
          onKeyDown={keepActivationKeysLocal}
          className="flex h-6 min-w-7 shrink-0 items-center justify-center rounded-[7px] border border-white/15 bg-slate-900 px-1 text-[11px] font-bold text-slate-200"
        >
          +{count}
        </button>
      )}
    >
      {(close) => (
        <div
          data-more-badges={badgeCap ?? ""}
          className="flex flex-wrap items-center gap-2 p-3"
          // An Aura's click sets the picker seat; other badge interactions leave it unchanged.
          onClickCapture={() => { pickerBeforeClick.current = useUiStore.getState().enchantmentsDialogPlayer; }}
          onClick={() => {
            const player = useUiStore.getState().enchantmentsDialogPlayer;
            if (player !== null && player !== pickerBeforeClick.current) close();
          }}
        >
          {children}
        </div>
      )}
    </PopoverMenu>
  );
}
