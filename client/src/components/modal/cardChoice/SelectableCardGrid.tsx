import { useCallback, useEffect, useLayoutEffect, useMemo, useRef, type CSSProperties, type ReactNode } from "react";
import { motion } from "framer-motion";
import { useTranslation } from "react-i18next";

import type { GameObject, ObjectId } from "../../../adapter/types.ts";
import { CardImage } from "../../card/CardImage.tsx";
import { objectImageProps } from "../../../services/cardImageLookup.ts";
import { applyBulk, rangeAdd } from "./gridSelection.ts";
import { fitGridCardWidth } from "./gridSizing.ts";
import { useCardOrganizer } from "./useCardOrganizer.ts";
import { CardOrganizerToolbar } from "./CardOrganizerToolbar.tsx";

export interface SelectableCardGridProps {
  cards: ObjectId[];
  objects: Record<ObjectId, GameObject | undefined>;
  value: Set<ObjectId>;
  onChange: (next: Set<ObjectId>) => void;
  cap: number;
  tone: { ring: string; overlay: string; badge: string };
  badgeLabel: string;
  counterText: string;
  hoverProps: (id: ObjectId) => Record<string, unknown>;
  onConfirm?: () => void;
  canConfirm?: boolean;
  showToolbar?: boolean;
  /**
   * "screenReaderOnly" keeps the counter as a live region but draws nothing,
   * for a prompt whose confirm button already shows the same count. Defaults
   * to "visible".
   */
  counterDisplay?: "visible" | "screenReaderOnly";
  /**
   * "touch" gives every control in the toolbar row, including `toolbarStart`
   * and the sort and group selects, a 44px touch height. Defaults to "standard".
   */
  toolbarControlSize?: "standard" | "touch";
  /** Controls the prompt adds at the start of the toolbar row, such as its own mode toggle. */
  toolbarStart?: ReactNode;
}

/** A set this size or smaller is read card by card, so its tiles are large. */
const LARGE_TILE_LIMIT = 12;

// Keep the nominal width separate from the fitted width: desktop dialogs are
// content-sized, so observing their current height as a limit causes feedback.
function gridTileVars(count: number): CSSProperties {
  const width = count <= LARGE_TILE_LIMIT
    ? "max(92px, min(calc(170px * var(--screen-scale)), 28vw))"
    : "max(92px, min(calc(116px * var(--screen-scale)), 24vw))";
  return { "--grid-card-nominal-w": width, "--card-w": "var(--grid-card-nominal-w)", "--card-h": "calc(var(--card-w) * 1.4)" } as CSSProperties;
}

export default function SelectableCardGrid({
  cards,
  objects,
  value,
  onChange,
  cap,
  tone,
  badgeLabel,
  counterText,
  hoverProps,
  onConfirm,
  canConfirm,
  showToolbar,
  counterDisplay = "visible",
  toolbarControlSize = "standard",
  toolbarStart,
}: SelectableCardGridProps) {
  const { t } = useTranslation("game");
  // Shared organize mechanism. The grid surfaces sort + group (no hide-filter):
  // hiding eligible cards mid-prompt would confuse a "choose N" selection, so the
  // filter axis stays "none" here while the player's hand opts into it.
  const { sort, setSort, group, setGroup, ordered, groups } = useCardOrganizer({ cards, objects });
  const lastIndexRef = useRef<number | null>(null);
  const scrollerRef = useRef<HTMLDivElement>(null);
  const nominalRef = useRef<HTMLDivElement>(null);

  useLayoutEffect(() => {
    const scroller = scrollerRef.current;
    const probe = nominalRef.current;
    const dialog = scroller?.closest<HTMLElement>('[role="dialog"]');
    if (!scroller || !probe || !dialog) return;
    const px = (value: string) => Number.parseFloat(value) || 0;
    const fit = () => {
      const style = getComputedStyle(scroller);
      const dialogStyle = getComputedStyle(dialog);
      const limit = px(dialogStyle.maxHeight) || dialog.clientHeight;
      // The difference contains all chrome, including the keep toggle and
      // toolbar. Unlike scroller.clientHeight, this budget does not shrink
      // when the fitted cards make a desktop dialog shorter.
      const height = limit - (px(dialogStyle.height) - px(style.height))
        - px(style.paddingTop) - px(style.paddingBottom);
      const grids = Array.from(scroller.querySelectorAll<HTMLElement>(".grid"));
      const tile = grids[0]?.querySelector<HTMLElement>("button");
      if (!tile) return;
      const gridStyle = getComputedStyle(grids[0]);
      const width = scroller.clientWidth - px(style.paddingLeft) - px(style.paddingRight);
      const nominal = px(getComputedStyle(probe).width);
      if (!width || !nominal) return;
      const fitted = fitGridCardWidth({
        width, height, nominal,
        columnGap: px(gridStyle.columnGap),
        rowGap: px(gridStyle.rowGap),
        sectionGap: px(style.rowGap),
        // Preserve desktop's existing inline-image baseline spacing.
        tileExtraHeight: Math.max(0, px(getComputedStyle(tile).height) - px(getComputedStyle(probe).height)),
        sections: grids.map((grid) => ({
          count: grid.childElementCount,
          headerHeight: grid.previousElementSibling instanceof HTMLElement
            ? grid.previousElementSibling.offsetHeight + px(getComputedStyle(grid.parentElement!).rowGap)
            : 0,
        })),
      });
      const next = `${fitted}px`;
      if (scroller.style.getPropertyValue("--card-w") !== next) scroller.style.setProperty("--card-w", next);
    };
    fit();
    // Writing --card-w resizes the observed probe, so a write made while the
    // observer is delivering raises "ResizeObserver loop" errors: wait a frame.
    let frame = 0;
    const scheduleFit = () => {
      cancelAnimationFrame(frame);
      frame = requestAnimationFrame(fit);
    };
    const observer = new ResizeObserver(scheduleFit);
    observer.observe(dialog);
    observer.observe(scroller);
    observer.observe(probe);
    // Header/counter/toolbar changes may consume height without changing the
    // outer max-height. Observe their boxes, not card-dependent section heights.
    for (const element of scroller.parentElement!.children) {
      if (element !== scroller) observer.observe(element);
    }
    window.addEventListener("resize", scheduleFit);
    return () => {
      cancelAnimationFrame(frame);
      observer.disconnect();
      window.removeEventListener("resize", scheduleFit);
    };
  }, [groups, counterDisplay, toolbarStart, showToolbar]);

  const orderedIndexMap = useMemo(
    () => new Map(ordered.map((id, i) => [id, i])),
    [ordered],
  );

  // Reset the shift-range anchor whenever the displayed order changes, so a stale
  // ordered-index can't anchor a range against a reordered or mutated list.
  // `ordered` folds in the sort key + the underlying cards/objects (stable store
  // slices during a prompt), so it is the single source of truth for index
  // validity — covering sort changes and any card-list mutation. Grouping only
  // re-buckets the same ids without changing ordered-indices, so a regroup keeps
  // a valid anchor; `group` is intentionally not a dependency.
  useEffect(() => {
    lastIndexRef.current = null;
  }, [ordered]);

  const bulk = useCallback(
    (action: "all" | "invert" | "clear") => onChange(applyBulk(action, ordered, value, cap)),
    [ordered, value, cap, onChange],
  );

  const clickTile = useCallback(
    (id: ObjectId, orderedIndex: number, shiftKey: boolean) => {
      if (shiftKey && lastIndexRef.current != null) {
        onChange(rangeAdd(ordered, lastIndexRef.current, orderedIndex, value, cap));
        return;
      }
      lastIndexRef.current = orderedIndex;
      const next = new Set(value);
      if (next.has(id)) next.delete(id);
      else if (next.size < cap) next.add(id);
      else return;
      onChange(next);
    },
    [ordered, value, cap, onChange],
  );

  // The root is `relative` to contain the screen-reader-only counter, which
  // `sr-only` positions absolutely, so it never reaches an ancestor's scroll range.
  return (
    <div
      className="relative flex min-h-0 flex-1 flex-col gap-2"
      tabIndex={0}
      onKeyDown={(e) => {
        if (e.target instanceof HTMLInputElement || e.target instanceof HTMLSelectElement) return;
        switch (e.key) {
          case "Enter":
            // Only confirm when the grid container itself is focused; otherwise
            // Enter must reach the focused child (toolbar/card button) so its
            // native activation isn't shadowed by a modal-closing confirm.
            if (e.target === e.currentTarget && canConfirm && onConfirm) {
              e.preventDefault();
              onConfirm();
            }
            break;
          case "a": e.preventDefault(); bulk("all"); break;
          case "i": e.preventDefault(); bulk("invert"); break;
          case "c": e.preventDefault(); bulk("clear"); break;
        }
      }}
    >
      <div
        role="status"
        aria-live="polite"
        className={counterDisplay === "screenReaderOnly" ? "sr-only" : "px-1 text-sm font-semibold text-slate-200"}
      >
        {counterText}
      </div>
      {showToolbar !== false && (
        // Touch sizing is set on the row, so it reaches every control in it,
        // whichever component draws that control.
        <div
          className={`flex flex-wrap items-center gap-2 px-1 text-xs${
            toolbarControlSize === "touch" ? " [&_button]:min-h-11 [&_select]:min-h-11" : ""
          }`}
        >
          {toolbarStart}
          <button type="button" className="rounded-md border border-white/15 bg-black/30 px-2 py-1 hover:bg-white/10" onClick={() => bulk("all")}>{t("cardChoice.bulk.selectAll")}</button>
          <button type="button" className="rounded-md border border-white/15 bg-black/30 px-2 py-1 hover:bg-white/10" onClick={() => bulk("invert")}>{t("cardChoice.bulk.invert")}</button>
          <button type="button" className="rounded-md border border-white/15 bg-black/30 px-2 py-1 hover:bg-white/10" onClick={() => bulk("clear")}>{t("cardChoice.bulk.clear")}</button>
          <CardOrganizerToolbar
            className="ml-auto flex items-center gap-2 text-slate-300"
            sort={sort}
            onSortChange={setSort}
            group={group}
            onGroupChange={setGroup}
            showSort
            showGroup
          />
        </div>
      )}
      <div ref={scrollerRef} style={gridTileVars(cards.length)} className="relative flex min-h-0 flex-1 flex-col gap-3 overflow-y-auto p-1">
        <div ref={nominalRef} aria-hidden className="pointer-events-none absolute invisible" style={{ width: "var(--grid-card-nominal-w)", height: "var(--card-h)" }} />
        {groups.map((g) => (
          <div key={g.key || "all"} className="flex shrink-0 flex-col gap-1">
            {g.key && (
              <div className="px-1 text-[11px] font-bold uppercase tracking-wide text-slate-400">
                {g.key} ({g.ids.length})
              </div>
            )}
            <div className="grid auto-rows-min grid-cols-[repeat(auto-fill,minmax(var(--card-w),1fr))] justify-items-center gap-2">
              {g.ids.map((id) => {
                const obj = objects[id];
                if (!obj) return null;
                const orderedIndex = orderedIndexMap.get(id) ?? -1;
                const isSelected = value.has(id);
                return (
                  <motion.button
                    key={id}
                    type="button"
                    className={`relative max-lg:flex rounded-lg transition ${isSelected ? `z-10 ring-2 ${tone.ring}` : "hover:shadow-[0_0_16px_rgba(200,200,255,0.3)]"}`}
                    initial={{ opacity: 0, y: 24, scale: 0.9 }}
                    animate={{ opacity: isSelected ? 1 : 0.78, y: 0, scale: 1 }}
                    transition={{ duration: 0.18 }}
                    onClick={(e) => clickTile(id, orderedIndex, e.shiftKey)}
                    {...hoverProps(id)}
                  >
                    <CardImage {...objectImageProps(obj)} size="small" />
                    {isSelected && (
                      <div className={`absolute inset-0 flex items-center justify-center rounded-lg ${tone.overlay}`}>
                        <span className={`rounded-full px-2 py-0.5 text-[11px] font-bold text-white ${tone.badge}`}>{badgeLabel}</span>
                      </div>
                    )}
                  </motion.button>
                );
              })}
            </div>
          </div>
        ))}
      </div>
    </div>
  );
}
