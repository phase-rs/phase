import type { ParseKeys } from "i18next";
import { useTranslation } from "react-i18next";

import { LOG_CATEGORIES, type LogCategory } from "../../adapter/types.ts";
import { LOG_OPTIONS_ID } from "../../hooks/gameKeyboardBoundary.ts";
import type { LogView } from "../../viewmodel/logFormatting.ts";
import { PopoverMenu } from "../menu/PopoverMenu.tsx";

const VIEWS: LogView[] = ["timeline", "details", "diagnostics"];

const VIEW_LABEL_KEYS = {
  timeline: "log.viewTimeline",
  details: "log.viewDetails",
  diagnostics: "log.viewDiagnostics",
} as const satisfies Record<LogView, ParseKeys<"game">>;

export const CATEGORY_LABEL_KEYS = {
  Game: "log.categoryGame",
  Turn: "log.categoryTurn",
  Stack: "log.categoryStack",
  Combat: "log.categoryCombat",
  Zone: "log.categoryZone",
  Life: "log.categoryLife",
  Mana: "log.categoryMana",
  State: "log.categoryState",
  Token: "log.categoryToken",
  Trigger: "log.categoryTrigger",
  Special: "log.categorySpecial",
  Destroy: "log.categoryDestroy",
  Debug: "log.categoryDebug",
} as const satisfies Record<LogCategory, ParseKeys<"game">>;

export const LOG_HEADER_BUTTON =
  "relative flex min-h-[44px] min-w-[44px] shrink-0 items-center justify-center rounded text-gray-400 transition-colors hover:bg-gray-800 hover:text-gray-100 focus-visible:outline focus-visible:outline-2 focus-visible:outline-cyan-400";

/** Says a control is narrowing the log while its own choices are out of sight. */
export function LogFilterDot() {
  return <span aria-hidden="true" data-log-dot="" className="absolute right-2 top-2 h-1.5 w-1.5 rounded-full bg-cyan-400" />;
}

// The panel is drawn on the page, outside the log's compact spacing, so its
// touch targets are fixed pixels rather than the root font's spacing.
const ROW = "min-h-[44px] rounded px-1.5 text-xs focus-visible:outline focus-visible:outline-2 focus-visible:outline-cyan-400";
const HEADING = "text-[10px] font-semibold uppercase tracking-wider text-gray-500";

export function LogViewButtons({ view, onView, className }: {
  view: LogView;
  onView: (view: LogView) => void;
  className: string;
}) {
  const { t } = useTranslation("game");
  return VIEWS.map((candidate) => (
    <button key={candidate} type="button" onClick={() => onView(candidate)} aria-pressed={view === candidate} className={`${className} ${view === candidate ? "bg-cyan-600 text-white" : "bg-gray-800 text-white hover:bg-gray-700"}`}>{t(VIEW_LABEL_KEYS[candidate])}</button>
  ));
}

interface LogMenuProps {
  view: LogView;
  onView: (view: LogView) => void;
  showHiddenInformation: boolean;
  onShowHiddenInformation: (show: boolean) => void;
  turnFilter: number | null;
  onTurnFilter: (turn: number | null) => void;
  availableTurns: number[];
  categoryFilter: Set<LogCategory>;
  onToggleCategory: (category: LogCategory) => void;
  onClear: () => void;
  onCopy: () => void;
  onExport: () => void;
  entryCount: number;
}

/** The log's "..." button and what it holds. */
export function LogMenu({
  view,
  onView,
  showHiddenInformation,
  onShowHiddenInformation,
  turnFilter,
  onTurnFilter,
  availableTurns,
  categoryFilter,
  onToggleCategory,
  onClear,
  onCopy,
  onExport,
  entryCount,
}: LogMenuProps) {
  const { t } = useTranslation("game");
  const narrowed = turnFilter != null || categoryFilter.size > 0;

  return (
    <PopoverMenu
      panelId={LOG_OPTIONS_ID}
      variant="dialog"
      closeOnTabOut
      escapeScope="popover"
      menuWidthPx={288}
      ariaLabel={t("log.options")}
      renderTrigger={({ ref, open, toggle }) => (
        <button
          ref={ref}
          type="button"
          aria-haspopup="dialog"
          aria-controls={open ? LOG_OPTIONS_ID : undefined}
          aria-expanded={open}
          aria-label={t("log.options")}
          onClick={toggle}
          className={LOG_HEADER_BUTTON}
        >
          <svg viewBox="0 0 20 20" fill="currentColor" aria-hidden="true" className="h-5 w-5">
            <path d="M4 11.5a1.5 1.5 0 1 1 0-3 1.5 1.5 0 0 1 0 3Zm6 0a1.5 1.5 0 1 1 0-3 1.5 1.5 0 0 1 0 3Zm6 0a1.5 1.5 0 1 1 0-3 1.5 1.5 0 0 1 0 3Z" />
          </svg>
          {(narrowed || view !== "timeline") && <LogFilterDot />}
        </button>
      )}
    >
      {(close) => (
        <div className="flex shrink-0 flex-col gap-2 px-3 py-2 text-gray-200">
          <div role="group" aria-label={t("log.viewLabel")} className="flex flex-col gap-1">
            <span aria-hidden="true" className={HEADING}>{t("log.show")}</span>
            <div className="flex gap-1">
              <LogViewButtons view={view} onView={onView} className={`${ROW} min-w-[44px] flex-auto [overflow-wrap:anywhere]`} />
            </div>
          </div>
          {view === "diagnostics" && (
            <label className="flex min-h-[44px] items-center gap-2 text-xs">
              <input type="checkbox" checked={showHiddenInformation} onChange={(event) => onShowHiddenInformation(event.target.checked)} className="h-4 w-4 accent-cyan-500" />
              {t("log.showHiddenInformation")}
            </label>
          )}
          <label className="block border-t border-white/10 pt-2">
            <span className={HEADING}>{t("log.turnFilterLabel")}</span>
            <select
              value={turnFilter ?? ""}
              onChange={(event) => onTurnFilter(event.target.value ? Number(event.target.value) : null)}
              className="mt-1 min-h-[44px] w-full rounded border border-gray-700 bg-gray-950 px-2 text-xs text-gray-200 focus:border-cyan-500 focus:outline-none"
            >
              <option value="">{t("log.allTurns")}</option>
              {availableTurns.map((turn) => <option key={turn} value={turn}>{t("log.turnChip", { turn })}</option>)}
            </select>
          </label>
          <div className="flex flex-wrap gap-1">
            {LOG_CATEGORIES.map((category) => (
              <button key={category} type="button" onClick={() => onToggleCategory(category)} aria-pressed={categoryFilter.has(category)} className={`${ROW} min-w-[44px] ${categoryFilter.has(category) ? "bg-indigo-600 text-white" : "bg-gray-800 text-white hover:bg-gray-700"}`}>{t(CATEGORY_LABEL_KEYS[category])}</button>
            ))}
          </div>
          <button type="button" onClick={onClear} className={`${ROW} self-start text-cyan-300 hover:bg-gray-800`}>{t("log.clearFilters")}</button>
          <div className="-mx-3 -mb-2 flex items-center gap-1 border-t border-white/10 bg-[#0a0f1b] px-3 py-2">
            <button type="button" onClick={() => { onCopy(); close(); }} aria-label={t("log.copyFiltered", { count: entryCount })} className={`${ROW} min-w-[44px] bg-gray-800 text-white hover:bg-gray-700`}>{t("log.copy")}</button>
            <button type="button" onClick={() => { onExport(); close(); }} aria-label={t("log.exportFiltered", { count: entryCount })} className={`${ROW} min-w-[44px] bg-gray-800 text-white hover:bg-gray-700`}>{t("log.export")}</button>
            <span className="ml-auto text-[10px] tabular-nums text-gray-500">{t("log.filterSummary", { count: entryCount })}</span>
          </div>
        </div>
      )}
    </PopoverMenu>
  );
}
