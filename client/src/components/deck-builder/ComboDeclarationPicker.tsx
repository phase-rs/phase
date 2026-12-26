import { useTranslation } from "react-i18next";

import type { ComboDeclaration } from "../../types/bracket";

interface Props {
  value: ComboDeclaration;
  onChange: (next: ComboDeclaration) => void;
}

const PRIMARY_BUTTON_CLASS =
  "min-h-[44px] rounded-full border px-2.5 py-1 text-xs font-medium sm:min-h-0";

function buttonClass(active: boolean): string {
  return active
    ? `${PRIMARY_BUTTON_CLASS} border-indigo-300/60 bg-indigo-500/30 text-indigo-100`
    : `${PRIMARY_BUTTON_CLASS} border-white/10 bg-black/20 text-slate-400 hover:bg-white/6`;
}

/**
 * The owner's answer to the two-card-combo barometer. Since the 2026-12-14
 * Commander Brackets update there is no follow-up window question: the engine
 * floors every intended combo to B4 whatever `window` a saved deck carries, so a
 * legacy `early_game`/`late_game` value still shows Intended as pressed.
 */
export function ComboDeclarationPicker({ value, onChange }: Props) {
  const { t } = useTranslation("deck-builder");

  return (
    <div className="space-y-1.5">
      <div className="text-xs text-slate-300">{t("comboBarometer.question")}</div>
      <div
        className="flex flex-wrap items-center gap-1.5"
        role="group"
        aria-label={t("comboBarometer.ariaLabel")}
      >
        <button
          type="button"
          aria-pressed={value.kind === "undeclared"}
          onClick={() => onChange({ kind: "undeclared" })}
          className={buttonClass(value.kind === "undeclared")}
        >
          {t("comboBarometer.undeclared")}
        </button>
        <button
          type="button"
          aria-pressed={value.kind === "none_intended"}
          onClick={() => onChange({ kind: "none_intended" })}
          className={buttonClass(value.kind === "none_intended")}
        >
          {t("comboBarometer.noneIntended")}
        </button>
        <button
          type="button"
          aria-pressed={value.kind === "intended"}
          onClick={() => onChange({ kind: "intended", window: null })}
          className={buttonClass(value.kind === "intended")}
        >
          {t("comboBarometer.intended")}
        </button>
      </div>
    </div>
  );
}
