import { useTranslation } from "react-i18next";

import type { DraftPoolGroups, PoolFilter } from "../../../adapter/draft-adapter";
import { toggleKind } from "../../../viewmodel/limitedPoolFilter";
import { menuButtonClass } from "../../menu/buttonStyles";
import { POOL_GROUP_LABEL_KEYS } from "../poolGroupLabels";

interface PoolFiltersProps {
  groups: DraftPoolGroups;
  filter: PoolFilter;
  shown: number;
  total: number;
  disabled: boolean;
  onChange(filter: PoolFilter): void;
  onReset(): void;
}

const MANA_VALUES = [0, 1, 2, 3, 4, 5, 6, 7];

export function PoolFilters({
  groups, filter, shown, total, disabled, onChange, onReset,
}: PoolFiltersProps) {
  const { t } = useTranslation("draft");
  const axes = [
    ["colors", groups.color_filter_options ?? []],
    ["types", groups.type_filter_options ?? []],
    ["rarities", groups.workspace_capabilities.rarity_group_order ?? []],
  ] as const;
  const min = filter.mana_value?.min ?? 0;
  const max = filter.mana_value?.max ?? 7;
  const setRange = (lower: number, upper: number) => onChange({
    ...filter,
    mana_value: lower === 0 && upper === 7 ? null : { min: lower, max: upper === 7 ? null : upper },
  });
  const inputClass = "min-h-8 rounded-md border border-hairline bg-slate-950/72 px-2 text-sm text-fg";
  const options = MANA_VALUES.map((value) => (
    <option key={value} value={value}>
      {value === 7 ? t("workspace.filters.sevenPlus") : value}
    </option>
  ));
  return (
    <div
      role="group"
      aria-label={t("workspace.filters.label")}
      className="flex max-h-[40vh] shrink-0 flex-wrap items-center gap-2 overflow-y-auto border-b border-hairline p-2"
    >
      <input
        className={inputClass}
        type="search"
        aria-label={t("workspace.filters.search")}
        placeholder={t("workspace.filters.search")}
        value={filter.query}
        disabled={disabled}
        onChange={(event) => onChange({ ...filter, query: event.target.value })}
      />
      {axes.map(([axis, kinds]) => kinds.length > 0 && (
        <div key={axis} role="group" aria-label={t(`workspace.filters.${axis}`)} className="flex flex-wrap gap-1">
          {kinds.map((kind) => {
            const selected = filter[axis].includes(kind);
            return (
              <button
                key={kind}
                type="button"
                aria-pressed={selected}
                disabled={disabled}
                onClick={() => onChange({ ...filter, [axis]: toggleKind(filter[axis], kind) })}
                className={menuButtonClass({
                  tone: "neutral",
                  size: "xs",
                  className: selected ? "bg-jade/15 text-jade-text ring-1 ring-jade/35" : "",
                })}
              >
                {t(POOL_GROUP_LABEL_KEYS[kind])}
              </button>
            );
          })}
        </div>
      ))}
      <label className="flex items-center gap-1 text-xs text-fg-muted">
        {t("workspace.filters.min")}
        <select
          className={inputClass}
          value={min}
          disabled={disabled}
          onChange={(event) => {
            const lower = Number(event.target.value);
            setRange(lower, Math.max(lower, max));
          }}
        >
          {options}
        </select>
      </label>
      <label className="flex items-center gap-1 text-xs text-fg-muted">
        {t("workspace.filters.max")}
        <select
          className={inputClass}
          value={max}
          disabled={disabled}
          onChange={(event) => {
            const upper = Number(event.target.value);
            setRange(Math.min(min, upper), upper);
          }}
        >
          {options}
        </select>
      </label>
      <output className="text-xs text-fg-muted" aria-live="polite">{t("workspace.filters.showing", { shown, total })}</output>
      <button type="button" disabled={disabled} onClick={onReset} className={menuButtonClass({ tone: "neutral", size: "xs" })}>
        {t("workspace.filters.reset")}
      </button>
    </div>
  );
}
