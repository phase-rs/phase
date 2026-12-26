import type { CardHoverInfo } from "../../card/CardPreview";
import { CardSupportBadge } from "../CardSupportBadge";
import { RichLabel } from "../../mana/RichLabel";

/** One row of the Deck's text list: every copy of one card in one section. */
export interface DeckTextListRow {
  key: string;
  name: string;
  count: number;
  /** The row's copies, so a keyboard move into the Deck can focus the row that holds its copy. */
  instanceIds: readonly string[];
  /** The color bar's class, from the engine's row colors. */
  colorClass: string;
  /** The card's printed mana cost in brace notation, when the card data has it. */
  manaCost?: string;
  preview: CardHoverInfo;
  /** What a click does, for assistive technology: one copy back to the Pool, or an addition removed. */
  actionLabel: string;
  onActivate(): void;
}

/** A titled group of rows, such as the engine's creatures, other spells or lands. */
export interface DeckTextListSection {
  key: string;
  label: string;
  /** The section's copy count, shown beside its title; absent shows none. */
  count?: number;
  rows: readonly DeckTextListRow[];
}

/**
 * The Deck as a text list: sections of rows, each row a quantity, a color bar,
 * the card's name and its mana cost. A row is one button that moves one copy
 * out of the Deck. The caller supplies the engine's sections, rows and counts
 * and what a row does; the list only lays them out.
 */
export function DeckTextList({
  sections, emptyLabel, columns = 1, rowAction = "row", disabled = false, onCardHover,
}: {
  sections: readonly DeckTextListSection[];
  /** Shown while every section is empty; absent when the surroundings already say so. */
  emptyLabel?: string;
  /** Two columns pack a section's rows side by side, without mana costs, for a narrow panel. */
  columns?: 1 | 2;
  /**
   * "row": the whole row is the button. "button": the row only shows the card
   * (a tap previews it) and a touch-sized − button at its end takes the copy out.
   */
  rowAction?: "row" | "button";
  disabled?: boolean;
  onCardHover?(info: CardHoverInfo | null): void;
}) {
  const shown = sections.filter((section) => section.rows.length > 0);
  if (shown.length === 0) {
    return emptyLabel === undefined
      ? null
      : <p data-deck-text-list-empty className="px-1 text-xs text-fg-muted">{emptyLabel}</p>;
  }
  const rowClass = `max-[1200px]:min-h-11 max-[1200px]:min-w-11 flex w-full items-center gap-2 overflow-hidden rounded-[6px] border border-hairline bg-black/24 text-left text-fg ${columns === 2 ? "min-h-7 text-xs" : "min-h-8 text-sm"}`;
  const cardFace = (row: DeckTextListRow) => (
    <>
      <span aria-hidden="true" className={`w-1.5 self-stretch ${row.colorClass}`} />
      <span data-deck-text-row-count className="w-5 shrink-0 text-right font-mono text-xs tabular-nums text-fg-muted">
        {row.count}
      </span>
      <span className="min-w-0 flex-1 truncate">{row.name}</span>
      {columns === 1 && row.manaCost !== undefined && row.manaCost !== "" && (
        <RichLabel text={row.manaCost} size="xs" className="inline-flex shrink-0 items-center gap-0.5" />
      )}
    </>
  );
  return (
    <div data-deck-text-list className="flex flex-col gap-3">
      {shown.map((section) => (
        <section key={section.key} data-deck-text-list-section={section.key} aria-label={section.label}>
          <h3 className="mb-1 px-1 text-[11px] font-semibold uppercase tracking-wide text-fg-muted">
            {section.count === undefined ? section.label : `${section.label} (${section.count})`}
          </h3>
          <ul className={columns === 2 ? "grid grid-cols-2 gap-1" : "flex flex-col gap-0.5"}>
            {section.rows.map((row) => (
              <li key={row.key} className="flex items-center gap-1">
                {rowAction === "row" ? (
                  <>
                    <button
                      type="button"
                      data-deck-text-row={row.name}
                      data-deck-row-instance-ids={row.instanceIds.join(" ")}
                      disabled={disabled}
                      aria-label={row.actionLabel}
                      title={row.actionLabel}
                      onClick={row.onActivate}
                      onMouseEnter={() => onCardHover?.(row.preview)}
                      onMouseLeave={() => onCardHover?.(null)}
                      onFocus={() => onCardHover?.(row.preview)}
                      onBlur={() => onCardHover?.(null)}
                      className={`${rowClass} flex-1 pr-2 transition-colors hover:border-hairline-hover hover:bg-white/[0.06] focus-visible:outline-2 focus-visible:outline-amber-300 disabled:cursor-not-allowed disabled:opacity-40`}
                    >
                      {cardFace(row)}
                    </button>
                    <CardSupportBadge cardName={row.name} placement="inline" />
                  </>
                ) : (
                  <div data-deck-text-row={row.name} className={rowClass}>
                    <button
                      type="button"
                      onClick={() => onCardHover?.(row.preview)}
                      className="flex min-h-11 min-w-11 flex-1 items-center gap-2 self-stretch text-left focus-visible:outline-2 focus-visible:outline-amber-300"
                    >
                      {cardFace(row)}
                    </button>
                    <CardSupportBadge cardName={row.name} placement="inline" />
                    <button
                      type="button"
                      data-deck-row-instance-ids={row.instanceIds.join(" ")}
                      disabled={disabled}
                      aria-label={row.actionLabel}
                      title={row.actionLabel}
                      onClick={row.onActivate}
                      className="flex h-11 w-11 shrink-0 items-center justify-center border-l border-hairline text-lg text-fg-muted hover:bg-white/[0.06] hover:text-fg focus-visible:outline-2 focus-visible:outline-amber-300 disabled:cursor-not-allowed disabled:opacity-40"
                    >
                      <span aria-hidden="true">−</span>
                    </button>
                  </div>
                )}
              </li>
            ))}
          </ul>
        </section>
      ))}
    </div>
  );
}
