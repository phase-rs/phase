import { useTranslation } from "react-i18next";

import type { PoolFilter, PoolFilterOptions, PoolListingProjection } from "../../../adapter/draft-adapter";
import { toggleKind } from "../../../viewmodel/limitedPoolFilter";
import { menuButtonClass } from "../../menu/buttonStyles";
import { useArrangementFocus } from "./useArrangementFocus";
import { POOL_GROUP_LABEL_KEYS } from "../poolGroupLabels";

interface PoolFiltersProps {
  /** The engine's options for each axis. */
  options: PoolFilterOptions;
  filter: PoolFilter;
  /** The engine's matching and total counts of the filtered listing; absent while its answer is pending. */
  counts?: Pick<PoolListingProjection, "matching" | "total">;
  disabled: boolean;
  onChange(filter: PoolFilter): void;
  resetPending?: boolean;
  onReset(): void;
  /**
   * "row" wraps the filters along a toolbar; "column" stacks them, each axis
   * under its own title, for a filter rail beside the board.
   */
  orientation?: "row" | "column";
}

const MANA_VALUES = [0, 1, 2, 3, 4, 5, 6, 7];

/** A filter axis: the same name in the filter and in the engine's options. */
type PoolFilterAxis = keyof PoolFilterOptions & keyof PoolFilter;


/** The pool's name search, shared by the Filters panel and the toolbars that show it inline. */
export function PoolSearchInput({ filter, disabled, onChange, className = "" }: {
  filter: PoolFilter;
  disabled: boolean;
  onChange(filter: PoolFilter): void;
  className?: string;
}) {
  const { t } = useTranslation("draft");
  return (
    <input
      className={`min-h-8 max-[1200px]:min-h-11 max-[1200px]:min-w-11 rounded-md border border-hairline bg-slate-950/72 px-2 text-sm text-fg ${className}`}
      type="search"
      aria-label={t("workspace.filters.search")}
      placeholder={t("workspace.filters.search")}
      value={filter.query}
      disabled={disabled}
      onChange={(event) => onChange({ ...filter, query: event.target.value })}
    />
  );
}

/**
 * One filter axis as toggle chips: the engine's options for that axis, each
 * selecting or clearing its kind. Shared by the Filters panel and the toolbars
 * that show one axis inline.
 */
export function PoolFilterChips({ options, filter, axis, disabled, onChange }: {
  options: PoolFilterOptions;
  filter: PoolFilter;
  axis: PoolFilterAxis;
  disabled: boolean;
  onChange(filter: PoolFilter): void;
}) {
  const { t } = useTranslation("draft");
  const kinds = options[axis];
  if (kinds.length === 0) return null;
  return (
    <div role="group" aria-label={t(`workspace.filters.${axis}`)} className="flex flex-wrap gap-1">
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
              className: `max-[1200px]:min-h-11 max-[1200px]:min-w-11 ${selected ? "bg-jade/15 text-jade-text ring-1 ring-jade/35" : ""}`,
            })}
          >
            {t(POOL_GROUP_LABEL_KEYS[kind])}
          </button>
        );
      })}
    </div>
  );
}

export function PoolFilters({
  options, filter, counts, disabled, resetPending = false, onChange, onReset, orientation = "row",
}: PoolFiltersProps) {
  const arrangementFocus = useArrangementFocus(resetPending);
  const column = orientation === "column";
  const { t } = useTranslation("draft");
  const min = filter.mana_value?.min ?? 0;
  const max = filter.mana_value?.max ?? 7;
  const setRange = (lower: number, upper: number) => onChange({
    ...filter,
    mana_value: lower === 0 && upper === 7 ? null : { min: lower, max: upper === 7 ? null : upper },
  });
  const inputClass = "min-h-8 max-[1200px]:min-h-11 max-[1200px]:min-w-11 rounded-md border border-hairline bg-slate-950/72 px-2 text-sm text-fg";
  const manaValueOptions = MANA_VALUES.map((value) => (
    <option key={value} value={value}>
      {value === 7 ? t("workspace.filters.sevenPlus") : value}
    </option>
  ));
  return (
    <div
      role="group"
      {...arrangementFocus}
      tabIndex={-1}
      aria-busy={resetPending}
      aria-label={t("workspace.filters.label")}
      data-pool-filters={orientation}
      className={column
        ? "flex flex-col items-stretch gap-3 p-3"
        : "flex max-h-[40vh] shrink-0 flex-wrap items-center gap-2 overflow-y-auto border-b border-hairline p-2"}
    >
      <PoolSearchInput filter={filter} disabled={disabled} onChange={onChange} />
      {(["colors", "types", "rarities"] as const).map((axis) => column ? (
        <div key={axis} className="flex flex-col gap-1">
          <h3 aria-hidden="true" className="text-[11px] font-semibold uppercase tracking-wide text-fg-muted">
            {t(`workspace.filters.${axis}`)}
          </h3>
          <PoolFilterChips options={options} filter={filter} axis={axis} disabled={disabled} onChange={onChange} />
        </div>
      ) : (
        <PoolFilterChips key={axis} options={options} filter={filter} axis={axis} disabled={disabled} onChange={onChange} />
      ))}
      <label className={`flex items-center gap-1 text-xs text-fg-muted ${column ? "justify-between" : ""}`}>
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
          {manaValueOptions}
        </select>
      </label>
      <label className={`flex items-center gap-1 text-xs text-fg-muted ${column ? "justify-between" : ""}`}>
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
          {manaValueOptions}
        </select>
      </label>
      <output className="text-xs text-fg-muted" aria-live="polite">
        {counts !== undefined && t("workspace.filters.showing", { shown: counts.matching, total: counts.total })}
      </output>
      <button type="button" disabled={disabled || resetPending} onClick={onReset} className={menuButtonClass({ disabled: disabled || resetPending, tone: "neutral", size: "xs", className: "max-[1200px]:min-h-11 max-[1200px]:min-w-11" })}>
        {t("workspace.filters.reset")}
      </button>
    </div>
  );
}
