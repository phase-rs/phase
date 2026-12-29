import type { CSSProperties, KeyboardEvent } from "react";
import { useTranslation } from "react-i18next";

import { UI_STYLES, type UiStyle } from "../../uiStyle/uiStyle";

interface UiStylePickerProps {
  value: UiStyle;
  onChange: (style: UiStyle) => void;
}

/** A thumbnail's colours. Drawn here, not from the style's own stylesheet,
 *  because a style loads only once it is chosen. */
interface Swatch {
  scene: CSSProperties;
  panel: CSSProperties;
  bar: CSSProperties;
  selected: CSSProperties;
}

const SWATCHES: Record<UiStyle, Swatch> = {
  classic: {
    scene: { background: "radial-gradient(circle at 60% 0, rgba(251,146,60,.35), transparent 45%), #050b1d" },
    panel: { background: "#0b1020", border: "1px solid rgba(255,255,255,.14)", borderRadius: 4 },
    bar: { background: "rgba(255,255,255,.12)", borderRadius: 3 },
    selected: { background: "#f59e0b", borderRadius: 3 },
  },
  versus: {
    scene: { background: "radial-gradient(#2f50ff 28%, transparent 30%) 0 0 / 8px 8px, #0b2ad4" },
    panel: { background: "#07091c", borderLeft: "4px solid #ffe100", transform: "skewX(-10deg)" },
    bar: { background: "#ff2d8a", transform: "skewX(-10deg)" },
    selected: { background: "#ffe100", transform: "skewX(-10deg) translateX(6px)" },
  },
  empress: {
    scene: { background: "repeating-linear-gradient(90deg, #1b1219 0 7px, #0c090d 7px 14px)" },
    panel: { background: "#0c090d", border: "2px solid #c48fa5" },
    bar: { background: "linear-gradient(#f6dbe5, #8a5a6e 48%, #5b3546 52%, #ecc9d6)" },
    selected: { background: "#3fe0ff", boxShadow: "0 0 8px #3fe0ff" },
  },
  dungeon: {
    scene: { background: "repeating-linear-gradient(0deg, #3b3128 0 9px, #15100a 9px 11px)" },
    panel: { background: "#14532d", border: "3px solid #ffd65c" },
    bar: { background: "#a85c12", border: "1px solid #ffd65c" },
    selected: { background: "#ffd65c" },
  },
  crimson: {
    scene: { background: "linear-gradient(135deg, #7a0f14 55%, #0c5560 55%)" },
    panel: { background: "#f6dca4", border: "3px solid #3a140a" },
    bar: { background: "#b01a1e", border: "1px solid #ffd976" },
    selected: { background: "#ffd24a" },
  },
};

/** Chooses the look of the whole interface. Applies at once, so the page behind is the full preview. */
export function UiStylePicker({ value, onChange }: UiStylePickerProps) {
  const { t } = useTranslation("settings");

  const handleKeyDown = (e: KeyboardEvent<HTMLButtonElement>, index: number) => {
    const step = e.key === "ArrowRight" || e.key === "ArrowDown" ? 1 : e.key === "ArrowLeft" || e.key === "ArrowUp" ? -1 : 0;
    if (step === 0) return;
    e.preventDefault();
    const next = UI_STYLES[(index + step + UI_STYLES.length) % UI_STYLES.length];
    onChange(next);
    e.currentTarget.parentElement?.querySelector<HTMLButtonElement>(`[data-style-option="${next}"]`)?.focus();
  };

  return (
    <div>
      <div role="radiogroup" aria-label={t("visual.uiStyle")} className="grid grid-cols-2 gap-3 sm:grid-cols-3">
        {UI_STYLES.map((style, index) => {
          const selected = style === value;
          const swatch = SWATCHES[style];
          return (
            <button
              key={style}
              type="button"
              role="radio"
              aria-checked={selected}
              tabIndex={selected ? 0 : -1}
              data-style-option={style}
              onClick={() => onChange(style)}
              onKeyDown={(e) => handleKeyDown(e, index)}
              className={`flex min-w-0 flex-col gap-2 rounded-[16px] border-2 p-2 text-left transition-colors ${
                selected
                  ? "border-sky-500/80 bg-sky-500/10"
                  : "border-white/10 bg-black/18 hover:border-sky-400/40"
              }`}
            >
              <span aria-hidden="true" className="relative block h-20 w-full overflow-hidden" style={swatch.scene}>
                <span className="absolute bottom-2 left-[12%] top-2 w-[34%]" style={swatch.panel} />
                <span className="absolute left-[54%] top-2 h-4 w-[34%]" style={swatch.selected} />
                <span className="absolute left-[54%] top-8 h-4 w-[34%]" style={swatch.bar} />
                <span className="absolute left-[54%] top-14 h-4 w-[34%]" style={swatch.bar} />
              </span>
              <span className="flex min-w-0 items-center justify-between gap-2 px-1">
                <span className={`truncate text-sm font-semibold ${selected ? "text-white" : "text-slate-300"}`}>
                  {t(`visual.uiStyleOptions.${style}`)}
                </span>
                <span
                  aria-hidden="true"
                  className={`flex h-4 w-4 flex-none items-center justify-center rounded-full border-2 ${
                    selected ? "border-sky-500 bg-sky-500" : "border-slate-500"
                  }`}
                >
                  {selected && <span className="h-1.5 w-1.5 rounded-full bg-white" />}
                </span>
              </span>
            </button>
          );
        })}
      </div>
      <p className="mt-2 text-xs text-slate-500">{t("visual.uiStyleHint")}</p>
    </div>
  );
}
