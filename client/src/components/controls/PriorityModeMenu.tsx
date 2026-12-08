import { useTranslation } from "react-i18next";

import { useIsMobile } from "../../hooks/useIsMobile.ts";
import { useMultiplayerStore } from "../../stores/multiplayerStore.ts";
import { useGameStore } from "../../stores/gameStore.ts";
import { usePreferencesStore } from "../../stores/preferencesStore.ts";
import { PopoverMenu } from "../menu/PopoverMenu.tsx";
import { PriorityControl } from "./PriorityControl.tsx";
import { PRIORITY_MODE_ICONS } from "./priorityModeIcons.tsx";

/** Move the existing mode control off the rail without changing its behavior or styling. */
export function PriorityModeMenu() {
  const { t } = useTranslation("game");
  const mode = usePreferencesStore((s) => s.priorityPassingMode);
  const spectator = useMultiplayerStore((s) => s.isSpectator);
  const gameMode = useGameStore((s) => s.gameMode);
  const isMobile = useIsMobile();
  const Icon = PRIORITY_MODE_ICONS[mode];
  if (spectator || gameMode === "spectate") return null;

  return (
    <PopoverMenu
      ariaLabel={t("priorityControl.label")}
      ownsActivationKeys
      menuWidthPx={isMobile ? 248 : 344}
      renderTrigger={({ ref, open, toggle }) => (
        <button
          ref={ref}
          type="button"
          aria-label={t("priorityControl.label")}
          aria-expanded={open}
          aria-haspopup="menu"
          title={t(`priorityControl.${mode}`)}
          onClick={toggle}
          onKeyDown={(event) => {
            if (event.key === " " || event.key === "Enter") event.stopPropagation();
          }}
          className="relative flex h-7 w-7 shrink-0 items-center justify-center rounded-[7px] border border-white/10 bg-slate-950/90 text-slate-300 hover:border-white/20 hover:text-white touch-tablet:before:absolute touch-tablet:before:-inset-2 touch-tablet:before:content-['']"
        >
          <Icon className="h-4 w-4" />
        </button>
      )}
    >
      {() => <div className="p-2 pr-8"><PriorityControl /></div>}
    </PopoverMenu>
  );
}
