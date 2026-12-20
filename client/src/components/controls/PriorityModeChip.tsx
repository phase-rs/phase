import { useCallback, useId, type KeyboardEvent } from "react";
import { useTranslation } from "react-i18next";

import { useSpectatorMode } from "../../hooks/useSpectatorMode.ts";
import { selectPriorityMode, useEffectivePriorityPassingMode } from "../../stores/effectivePriorityPassingMode.ts";
import { PRIORITY_PASSING_MODES } from "../../stores/preferencesStore.ts";
import { useUiStore } from "../../stores/uiStore.ts";
import { PopoverMenu } from "../menu/PopoverMenu.tsx";
import { GameplayTooltip } from "../ui/GameplayTooltip.tsx";
import { PRIORITY_MODE_ICONS } from "./priorityModeIcons.tsx";

/** Native activation must not also pass priority or arm an auto-pass session. */
function keepActivationKeys(event: KeyboardEvent<HTMLElement>): void {
  if (event.key !== " " && event.key !== "Enter") return;
  event.stopPropagation();
  if (event.repeat) event.preventDefault();
}

function navigateModes(event: KeyboardEvent<HTMLDivElement>): void {
  const items = Array.from(event.currentTarget.querySelectorAll<HTMLButtonElement>('[role="menuitemradio"]'));
  const current = items.indexOf(document.activeElement as HTMLButtonElement);
  let next: number;
  switch (event.key) {
    case "ArrowDown": next = (current + 1) % items.length; break;
    case "ArrowUp": next = (current + items.length - 1) % items.length; break;
    case "Home": next = 0; break;
    case "End": next = items.length - 1; break;
    default: return;
  }
  event.preventDefault();
  event.stopPropagation();
  items[next]?.focus();
}

// Both pointers get adjacent 44px targets, as the rail's mode buttons had. The
// 28px faces sit toward each other, leaving a 2px mouse / 4px touch gap.
const CHIP = "group relative flex h-11 w-11 shrink-0 items-center justify-center rounded-[7px] focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-cyan-300";
const FACE = "pointer-events-none absolute inset-y-2 flex w-7 items-center justify-center rounded-[7px] border transition-colors";

function visibleModeTrigger(): HTMLButtonElement | null {
  return Array.from(document.querySelectorAll<HTMLButtonElement>('[data-testid="bar-mode-chip"]'))
    .find((button) => button.getClientRects().length > 0) ?? null;
}

/** A resize can unmount this chip and mount another elsewhere in one commit, so
 *  the replacement exists only once that commit is done. */
function focusReplacementTrigger(): void {
  requestAnimationFrame(() => visibleModeTrigger()?.focus());
}

/** The local client's effective priority mode (see `effectivePriorityPassingMode.ts`):
 * the saved base mode, or Auto-pass while it is live in the engine or on its way
 * there; not the rendered/perspective seat. Manual mana
 * remains a per-game override, never a change to the saved payment preference. */
export function PriorityModeChip() {
  const { t } = useTranslation("game");
  const spectating = useSpectatorMode();
  const mode = useEffectivePriorityPassingMode();
  const manual = useUiStore((s) => s.manualManaOverride);
  const toggleManual = useUiStore((s) => s.toggleManualManaOverride);
  const descriptionId = useId();
  const manualDescriptionId = useId();
  const focusSelected = useCallback((node: HTMLButtonElement | null) => {
    // Not in the copy a closing menu shows while it fades (it is inert, and must not take the keyboard back).
    if (node?.closest("[data-state='closing']")) return;
    node?.focus({ preventScroll: true });
  }, []);

  if (spectating) return null;

  const Icon = PRIORITY_MODE_ICONS[mode];
  const current = t(`priorityControl.${mode}`);
  const label = `${t("priorityControl.label")}: ${current}`;

  return (
    <div data-testid="priority-mode-chips" className="flex shrink-0 items-center">
      <PopoverMenu
        ariaLabel={t("priorityControl.label")}
        menuWidthPx={304}
        matchTriggerScale
        ownsActivationKeys
        fadeOnClose
        focusWhenTriggerHidden={visibleModeTrigger}
        returnFocus={focusReplacementTrigger}
        renderTrigger={({ ref, open, toggle }) => (
          <button
            ref={ref}
            type="button"
            data-testid="bar-mode-chip"
            aria-label={label}
            aria-describedby={descriptionId}
            aria-haspopup="menu"
            aria-expanded={open}
            title={`${current}: ${t(`priorityControl.description.${mode}`)}`}
            onClick={toggle}
            onKeyDown={(event) => {
              keepActivationKeys(event);
              if (event.key === "ArrowDown" || event.key === "ArrowUp") {
                event.preventDefault();
                event.stopPropagation();
                if (!open) toggle(event);
              }
            }}
            className={CHIP}
          >
            <span aria-hidden className={`${FACE} left-[15px] pointer-coarse:left-[14px] ${mode === "FullControl"
              ? "border-amber-300/55 bg-amber-950/85 text-amber-100"
              : "border-indigo-300/45 bg-indigo-900/70 text-white"}`}>
              <Icon className="h-4 w-4" />
            </span>
          </button>
        )}
      >
        {(close, focusTrigger) => (
          <div
            onKeyDown={(event) => {
              keepActivationKeys(event);
              navigateModes(event);
              if (event.key === "Tab") {
                // Return to the trigger before native Tab moves to its neighbour,
                // and keep the menu's own Tab handling from pulling focus back in.
                event.stopPropagation();
                close();
                focusTrigger();
              }
            }}
          >
            <div className="px-3 pb-1 pt-1.5 text-[11px] font-semibold text-slate-400">{t("priorityControl.label")}</div>
            {PRIORITY_PASSING_MODES.map((option) => {
              const ModeIcon = PRIORITY_MODE_ICONS[option];
              const selected = option === mode;
              const optionDescriptionId = `${descriptionId}-${option}`;
              return (
                <button
                  key={option}
                  ref={selected ? focusSelected : undefined}
                  type="button"
                  role="menuitemradio"
                  aria-label={t(`priorityControl.${option}`)}
                  aria-describedby={optionDescriptionId}
                  aria-checked={selected}
                  tabIndex={selected ? 0 : -1}
                  onClick={() => {
                    selectPriorityMode(option);
                    close();
                    focusTrigger();
                  }}
                  className={`flex min-h-11 w-full items-start gap-2.5 px-3 py-2 text-left hover:bg-white/10 focus-visible:bg-white/10 focus-visible:outline-2 focus-visible:-outline-offset-2 focus-visible:outline-cyan-300 ${selected ? (option === "FullControl" ? "bg-amber-950/60" : "bg-indigo-900/45") : ""}`}
                >
                  <ModeIcon className="mt-0.5 h-4 w-4 shrink-0 text-slate-300" />
                  <span className="min-w-0 flex-1">
                    <span className="block text-[12px] font-bold text-white">{t(`priorityControl.${option}`)}</span>
                    <span id={optionDescriptionId} className="block text-[11px] leading-snug text-slate-300">{t(`priorityControl.description.${option}`)}</span>
                  </span>
                  <span aria-hidden className={`mt-0.5 text-xs font-bold text-cyan-200 ${selected ? "" : "invisible"}`}>✓</span>
                </button>
              );
            })}
          </div>
        )}
      </PopoverMenu>
      <p id={descriptionId} aria-live="polite" className="sr-only">{t(`priorityControl.description.${mode}`)}</p>
      <button
        type="button"
        data-testid="bar-manual"
        aria-label={t("mana.manualMana")}
        aria-describedby={manualDescriptionId}
        aria-pressed={manual}
        onClick={toggleManual}
        onKeyDown={keepActivationKeys}
        className={CHIP}
      >
        <span aria-hidden className={`${FACE} left-px pointer-coarse:left-[2px] ${manual
          ? "border-cyan-300/55 bg-cyan-500/25 text-cyan-100"
          : "border-white/10 bg-slate-950/90 text-slate-400 group-hover:text-white"}`}>
          <svg viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth={2} strokeLinejoin="round" className="h-4 w-4">
            <path d="M12 3c4 5 6.5 8 6.5 11.5a6.5 6.5 0 0 1-13 0C5.5 11 8 8 12 3Z" />
          </svg>
        </span>
        <GameplayTooltip id={manualDescriptionId}>{t("mana.manualManaTooltip")}</GameplayTooltip>
      </button>
    </div>
  );
}
