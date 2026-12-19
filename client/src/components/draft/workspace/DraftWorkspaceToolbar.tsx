import type { ReactNode, Ref } from "react";
import { useTranslation } from "react-i18next";

import type { DraftWorkspaceCapabilities } from "../../../adapter/draft-adapter";
import { PopoverMenu } from "../../menu/PopoverMenu";
import { DeckTypeCounts, type DeckTypeCountsProps } from "./DeckTypeCounts";
import { PoolOrderingControls } from "./PoolOrderingControls";
import {
  DRAFT_WORKSPACE_COLUMN_MAX,
  DRAFT_WORKSPACE_COLUMN_MIN,
  type DraftBoardOrdering,
  type DraftBoardPreferences,
  type DraftBoardRows,
} from "./workspacePreferences";

interface DraftWorkspaceToolbarProps {
  heading?: string;
  deckTypeCounts?: DeckTypeCountsProps["counts"];
  deckControls?: ReactNode;
  trailingControls?: ReactNode;
  preferences: DraftBoardPreferences;
  pendingOrdering?: DraftBoardOrdering;
  arrangementPending?: boolean;
  capabilities: DraftWorkspaceCapabilities;
  minusRef?: Ref<HTMLButtonElement>;
  interactionLocked?: boolean;
  phoneMode?: boolean;
  phoneLayoutDialog?: boolean;
  /** Where the desktop layout controls render: in the toolbar row, or behind a
   *  Layout button for a narrow board such as the desktop Deck rail. */
  layoutControls?: "inline" | "popover";
  /** The name of the button that opens the layout controls; "Layout" unless given. */
  layoutControlsLabel?: string;
  phonePortraitDeckToolbar?: boolean;
  tabletMode?: boolean;
  compactPhoneDraft?: boolean;
  compactDeckTypeCounts?: boolean;
  builderTouchVisualToolbar?: boolean;
  visualColumnCapValue?: number;
  visualColumnCapMax?: number;
  onVisualColumnCapChange?(next: number): void;
  /** Re-sorts the board by a new grouping and order; without it the ordering controls are disabled. */
  onResort?(next: DraftBoardOrdering): void;
  onChange(next: DraftBoardPreferences): void;
}

export function DraftWorkspaceToolbar({
  heading,
  deckTypeCounts,
  deckControls,
  trailingControls,
  preferences,
  pendingOrdering,
  arrangementPending = false,
  capabilities,
  minusRef,
  interactionLocked = false,
  phoneMode = false,
  phoneLayoutDialog = false,
  layoutControls = "inline",
  layoutControlsLabel,
  phonePortraitDeckToolbar = false,
  tabletMode = false,
  compactPhoneDraft = false,
  compactDeckTypeCounts = false,
  builderTouchVisualToolbar = false,
  visualColumnCapValue,
  visualColumnCapMax,
  onVisualColumnCapChange,
  onResort,
  onChange,
}: DraftWorkspaceToolbarProps) {
  const { t } = useTranslation("draft");
  const layoutLabel = layoutControlsLabel ?? t("workspace.layout.label");
  const orderingControls = (presentation: "select" | "popover" | "buttons", close?: () => void) => (
    <PoolOrderingControls
      value={pendingOrdering ?? preferences}
      hasRarity={capabilities.rarity_group_order !== null}
      disabled={interactionLocked || arrangementPending || onResort === undefined}
      presentation={presentation}
      onChange={(next) => {
        onResort?.(next);
        close?.();
      }}
    />
  );
  const setRows = (rows: DraftBoardRows) => onChange({ ...preferences, rows });
  const rowControls = (
    <div
      role="group"
      aria-label={t("workspace.rows.label")}
      className="inline-flex overflow-hidden rounded-[8px] border border-hairline bg-black/30 p-1"
    >
      {(["one", "two"] as const).map((rows) => (
        <button
          key={rows}
          type="button"
          disabled={interactionLocked || arrangementPending}
          aria-pressed={preferences.rows === rows}
          onClick={() => setRows(rows)}
          className={`min-h-9 rounded-[6px] px-3 text-sm font-medium transition-colors ${preferences.rows === rows ? "bg-jade/15 text-jade-text ring-1 ring-jade/35" : "text-fg-muted hover:bg-white/[0.06] hover:text-fg"}`}
        >
          {t(`workspace.rows.${rows}`)}
        </button>
      ))}
    </div>
  );
  const showHeadersControl = (
    <label className="inline-flex min-h-9 items-center gap-2 text-sm text-fg-muted">
      <input
        type="checkbox"
        className="accent-jade"
        disabled={interactionLocked}
        checked={preferences.showHeaders}
        onChange={(event) => onChange({ ...preferences, showHeaders: event.target.checked })}
      />
      {t(tabletMode ? "workspace.headers.compact" : "workspace.headers.show")}
    </label>
  );
  const columnControls = (
    <div role="group" aria-label={t("workspace.columns.label")} className="inline-flex items-center gap-1 rounded-[8px] border border-hairline bg-black/30 p-1">
      <button
        ref={minusRef}
        type="button"
        disabled={interactionLocked || arrangementPending || preferences.columnCount <= DRAFT_WORKSPACE_COLUMN_MIN}
        onClick={() => onChange({ ...preferences, columnCount: preferences.columnCount - 1 })}
        aria-label={t("workspace.columns.removeFinal")}
        title={t("workspace.columns.removeFinal")}
        className="h-9 w-9 rounded-[6px] text-xl text-fg-muted transition-colors hover:bg-white/[0.06] hover:text-fg disabled:cursor-not-allowed disabled:opacity-35"
      >
        −
      </button>
      <output className="min-w-8 text-center font-mono text-sm text-fg" aria-live="polite">
        {preferences.columnCount}
      </output>
      <button
        type="button"
        disabled={interactionLocked || arrangementPending || preferences.columnCount >= DRAFT_WORKSPACE_COLUMN_MAX}
        onClick={() => onChange({ ...preferences, columnCount: preferences.columnCount + 1 })}
        aria-label={t("workspace.columns.add")}
        title={t("workspace.columns.add")}
        className="h-9 w-9 rounded-[6px] text-xl text-fg-muted transition-colors hover:bg-white/[0.06] hover:text-fg disabled:cursor-not-allowed disabled:opacity-35"
      >
        +
      </button>
    </div>
  );
  const layoutColumnControls = (
    <div role="group" aria-label={t("workspace.columns.label")} className="flex items-center justify-center gap-2">
      <button
        ref={minusRef}
        type="button"
        disabled={interactionLocked || arrangementPending || preferences.columnCount <= DRAFT_WORKSPACE_COLUMN_MIN}
        onClick={() => onChange({ ...preferences, columnCount: preferences.columnCount - 1 })}
        aria-label={t("workspace.columns.removeFinal")}
        className="h-8 w-8 rounded-[6px] border border-hairline text-lg text-fg-muted disabled:cursor-not-allowed disabled:opacity-35"
      >
        −
      </button>
      <output className="min-w-8 text-center font-mono text-sm text-fg" aria-live="polite">
        {preferences.columnCount}
      </output>
      <button
        type="button"
        disabled={interactionLocked || arrangementPending || preferences.columnCount >= DRAFT_WORKSPACE_COLUMN_MAX}
        onClick={() => onChange({ ...preferences, columnCount: preferences.columnCount + 1 })}
        aria-label={t("workspace.columns.add")}
        className="h-8 w-8 rounded-[6px] border border-hairline text-lg text-fg-muted disabled:cursor-not-allowed disabled:opacity-35"
      >
        +
      </button>
    </div>
  );
  const layoutCapControls = visualColumnCapValue === undefined
    || visualColumnCapMax === undefined
    || onVisualColumnCapChange === undefined
    ? null
    : (
      <div role="group" aria-label={t("workspace.layout.maxPerRow")} className="flex items-center justify-center gap-2">
        <button
          type="button"
          disabled={interactionLocked || visualColumnCapValue <= 1}
          onClick={() => onVisualColumnCapChange(visualColumnCapValue - 1)}
          aria-label={t("workspace.layout.decreaseMaxPerRow")}
          className="h-11 w-11 rounded-[6px] border border-hairline text-lg text-fg-muted disabled:cursor-not-allowed disabled:opacity-35"
        >
          −
        </button>
        <output className="min-w-8 text-center font-mono text-sm text-fg" aria-live="polite">
          {visualColumnCapValue}
        </output>
        <button
          type="button"
          disabled={interactionLocked || visualColumnCapValue >= visualColumnCapMax}
          onClick={() => onVisualColumnCapChange(visualColumnCapValue + 1)}
          aria-label={t("workspace.layout.increaseMaxPerRow")}
          className="h-11 w-11 rounded-[6px] border border-hairline text-lg text-fg-muted disabled:cursor-not-allowed disabled:opacity-35"
        >
          +
        </button>
      </div>
    );
  // Inside the Layout dialog the ordering choices are buttons, so no nested
  // dropdown has to open over the dialog.
  const desktopLayoutControls = (close?: () => void) => (
    <>
      {close === undefined ? orderingControls("select") : (
        <div data-layout-sort-options className="w-full">{orderingControls("buttons", close)}</div>
      )}
      {rowControls}
      {columnControls}
      {showHeadersControl}
    </>
  );
  const phoneVisualTrailingControls = compactPhoneDraft ? (
    <div data-phone-draft-visual-trailing className="flex min-w-0 flex-nowrap items-center gap-1">
      {deckTypeCounts !== undefined && (
        <DeckTypeCounts counts={deckTypeCounts} compact={compactDeckTypeCounts} />
      )}
      {deckControls}
      {trailingControls}
    </div>
  ) : null;

  return (
    <div
      role="toolbar"
      aria-label={t("workspace.toolbar.label")}
      className={`flex ${compactPhoneDraft ? "flex-nowrap" : "flex-wrap"} items-center border-b border-hairline ${compactPhoneDraft ? "gap-1 px-1 py-1" : `gap-3 ${phonePortraitDeckToolbar ? "px-2" : "px-4"} py-1.5`} shadow-[inset_0_-1px_0_rgba(0,0,0,0.2)] ${phoneMode ? "sticky top-0 z-20 bg-slate-950" : "bg-white/[0.035]"}`}
    >
      {heading !== undefined && (
        <h2 className="shrink-0 font-display text-base font-semibold text-fg">{heading}</h2>
      )}
      {phoneLayoutDialog ? (
        <PopoverMenu
          ariaLabel={layoutLabel}
          variant="dialog"
          menuWidthPx={256}
          renderTrigger={({ ref, open, toggle }) => (
            <button
              ref={ref}
              type="button"
              aria-haspopup="dialog"
              aria-expanded={open}
              aria-label={layoutLabel}
              disabled={interactionLocked}
              onClick={toggle}
              className={`inline-flex min-h-9 items-center rounded-[6px] border border-hairline bg-slate-950/72 text-fg transition-colors hover:border-hairline-hover hover:bg-slate-900/88 disabled:cursor-not-allowed disabled:opacity-40 ${compactPhoneDraft ? "min-h-11 gap-1 px-2 text-xs" : "gap-2 px-3 text-sm"}`}
            >
              <span>{layoutLabel}</span>
            </button>
          )}
        >
          {(close) => (
            <div className="flex flex-col gap-2 p-2">
              <h3 className="text-center text-sm font-semibold text-fg">{t("workspace.layout.columns")}</h3>
              {layoutColumnControls}
              {layoutCapControls && (
                <div className="border-t border-hairline pt-2">
                  <p className="mb-1 text-center text-sm font-semibold text-fg">{t("workspace.layout.maxPerRow")}</p>
                  {layoutCapControls}
                </div>
              )}
              <div data-layout-sort-options className="border-t border-hairline pt-2">
                {orderingControls("buttons", close)}
              </div>
            </div>
          )}
        </PopoverMenu>
      ) : phoneMode ? (
        orderingControls("popover")
      ) : layoutControls === "popover" ? (
        <PopoverMenu
          ariaLabel={layoutLabel}
          variant="dialog"
          menuWidthPx={320}
          renderTrigger={({ ref, open, toggle }) => (
            <button
              ref={ref}
              type="button"
              aria-haspopup="dialog"
              aria-expanded={open}
              disabled={interactionLocked}
              onClick={toggle}
              className="inline-flex min-h-9 items-center gap-2 rounded-[6px] border border-hairline bg-slate-950/72 px-3 text-sm text-fg transition-colors hover:border-hairline-hover hover:bg-slate-900/88 disabled:cursor-not-allowed disabled:opacity-40"
            >
              {layoutLabel}
            </button>
          )}
        >
          {(close) => (
            <div data-layout-popover-controls className="flex flex-col items-start gap-3 p-3">
              {desktopLayoutControls(close)}
            </div>
          )}
        </PopoverMenu>
      ) : desktopLayoutControls()}
      {builderTouchVisualToolbar ? (
        <>
          {deckControls}
          {deckTypeCounts !== undefined && (
            <DeckTypeCounts counts={deckTypeCounts} compact={compactDeckTypeCounts} />
          )}
          {phoneLayoutDialog && showHeadersControl}
          {trailingControls}
        </>
      ) : (
        <>
          {phoneLayoutDialog && tabletMode && showHeadersControl}
          {phoneMode && !phoneLayoutDialog && columnControls}
          {phoneVisualTrailingControls ?? <>
            {deckTypeCounts !== undefined && (
              <DeckTypeCounts counts={deckTypeCounts} compact={compactDeckTypeCounts} />
            )}
            {deckControls}
            {trailingControls}
          </>}
        </>
      )}
    </div>
  );
}
