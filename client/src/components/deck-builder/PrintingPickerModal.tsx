import {
  useCallback,
  useEffect,
  useMemo,
  useState,
  type RefObject,
} from "react";
import { useTranslation } from "react-i18next";

import { useCardImage } from "../../hooks/useCardImage.ts";
import { getCardPrintings } from "../../services/scryfall.ts";
import type { PrintingEntry } from "../../services/scryfall.ts";
import { usePreferencesStore } from "../../stores/preferencesStore.ts";
import { getCardImageSrcSetProps } from "../card/cardImageSrcSet.ts";
import { ModalPanelShell } from "../ui/ModalPanelShell";
import {
  printingFinishChoices, printingSource, useFinishPrinting,
} from "./deckGrouping";
import type { DeckEntry, FinishIntent } from "../../services/deckParser";
import type { CardHoverHandler } from "./hoverPreview";

interface PrintingPickerModalProps {
  cardName: string;
  oracleId: string;
  entry?: DeckEntry;
  onApplyPrinting?: (finish: FinishIntent | undefined, source?: DeckEntry["sourcePrinting"]) => void;
  onResetPrinting?: () => void;
  onCardHover?: CardHoverHandler;
  onClose: () => void;
  returnFocusRef?: RefObject<HTMLElement | SVGElement | null>;
}

const INITIAL_PAGE_SIZE = 30;

function PrintingTile({
  cardName,
  oracleId,
  printing,
  selected,
  onSelect,
  onHover,
}: {
  cardName: string;
  oracleId: string;
  printing: PrintingEntry;
  selected: boolean;
  onSelect: (printing: PrintingEntry) => void;
  onHover?: CardHoverHandler;
}) {
  const { t } = useTranslation("deck-builder");
  const { src, isLoading, rungs, advanceFailedSource } = useCardImage(cardName, {
    oracleId,
    scryfallId: printing.id,
    size: "normal",
  });
  const isBorderless = printing.border_color === "borderless";
  const isExtended = printing.frame_effects.includes("extendedart");

  return (
    <button
      type="button"
      aria-pressed={selected}
      onClick={() => onSelect(printing)}
      onMouseEnter={() => onHover?.({ name: cardName, scryfallId: printing.id })}
      onMouseLeave={() => onHover?.(null)}
      className={`group relative overflow-hidden rounded-xl border transition-all ${
        selected
          ? "border-sky-400 ring-2 ring-sky-400/40"
          : "border-white/10 hover:border-white/25"
      }`}
    >
      {src ? (
        <img
          src={src}
          {...getCardImageSrcSetProps(src, rungs)}
          alt={`${cardName} — ${printing.set_name} #${printing.collector_number}`}
          className="aspect-[5/7] w-full object-cover"
          loading="lazy"
          onError={() => advanceFailedSource?.(src)}
        />
      ) : (
        <div className={`flex aspect-[5/7] w-full items-center justify-center bg-slate-800 text-xs text-slate-500 ${isLoading ? "animate-pulse" : ""}`}>
          {t("printingPicker.noImage")}
        </div>
      )}

      <div className="absolute inset-x-0 bottom-0 bg-gradient-to-t from-black via-black/80 to-transparent px-2 pb-2 pt-6">
        <div className="truncate text-[10px] font-medium text-white">{printing.set_name}</div>
        <div className="flex items-center gap-1 text-[9px] text-slate-400">
          <span className="uppercase">{printing.set}</span>
          <span>#{printing.collector_number}</span>
          {(isBorderless || isExtended) && (
            <span className="ml-auto rounded bg-fuchsia-500/20 px-1 text-fuchsia-300">
              {isBorderless ? "Borderless" : "Extended"}
            </span>
          )}
        </div>
      </div>

      {selected && (
        <div className="absolute right-1.5 top-1.5 flex h-5 w-5 items-center justify-center rounded-full bg-sky-500 text-xs text-white">✓</div>
      )}
    </button>
  );
}

export function PrintingPickerModal({
  cardName,
  oracleId,
  entry,
  onApplyPrinting,
  onResetPrinting,
  onCardHover,
  onClose,
  returnFocusRef,
}: PrintingPickerModalProps) {
  const { t } = useTranslation("deck-builder");
  const [printings, setPrintings] = useState<PrintingEntry[] | null>(null);
  const [loading, setLoading] = useState(true);
  const [visibleCount, setVisibleCount] = useState(INITIAL_PAGE_SIZE);
  const [query, setQuery] = useState("");
  const [pendingPrintingId, setPendingPrintingId] = useState<string>();

  const currentOverride = usePreferencesStore((s) => s.artOverrides[oracleId]);
  const setArtOverride = usePreferencesStore((s) => s.setArtOverride);
  const clearArtOverride = usePreferencesStore((s) => s.clearArtOverride);

  useEffect(() => {
    getCardPrintings(oracleId)
      .then((data) => setPrintings(data))
      .catch(() => setPrintings([]))
      .finally(() => setLoading(false));
  }, [oracleId]);

  const handleSelect = useCallback(
    (printing: PrintingEntry) => {
      if (!onApplyPrinting) {
        setArtOverride(oracleId, {
          scryfallId: printing.id,
          setCode: printing.set,
          collectorNumber: printing.collector_number,
        });
        onClose();
        return;
      }
      const choices = printingFinishChoices(printing);
      if (choices.length > 1) {
        setPendingPrintingId(printing.id);
        return;
      }
      const finish = choices[0]?.finish;
      onApplyPrinting(finish === "nonfoil" ? undefined : finish, printingSource(printing));
      onClose();
    },
    [oracleId, setArtOverride, onApplyPrinting, onClose],
  );

  const handleUseDefault = useCallback(() => {
    if (onApplyPrinting) {
      onResetPrinting?.();
    } else {
      clearArtOverride(oracleId);
    }
    onClose();
  }, [oracleId, clearArtOverride, onApplyPrinting, onResetPrinting, onClose]);

  // Filter by set name, set code, or collector number. Reset pagination when
  // the query changes so results aren't hidden behind a stale visibleCount.
  const filteredPrintings = useMemo(() => {
    if (!printings) return [];
    const q = query.trim().toLowerCase();
    if (!q) return printings;
    return printings.filter(
      (p) =>
        p.set_name.toLowerCase().includes(q)
        || p.set.toLowerCase().includes(q)
        || p.collector_number.toLowerCase().includes(q),
    );
  }, [printings, query]);

  useEffect(() => {
    setVisibleCount(INITIAL_PAGE_SIZE);
  }, [query]);

  const { art, printing: currentPrinting } = useFinishPrinting(entry, oracleId, printings);
  const pendingPrinting = printings?.find((printing) => printing.id === pendingPrintingId);
  const selectedPrinting = pendingPrinting ?? currentPrinting;
  const finishChoices = printingFinishChoices(selectedPrinting);
  const visiblePrintings = filteredPrintings.slice(0, visibleCount);
  const hasMore = filteredPrintings.length > visibleCount;

  return (
    <ModalPanelShell
      title={t("printingPicker.title")}
      subtitle={cardName}
      onClose={onClose}
      returnFocusRef={returnFocusRef}
      maxWidthClassName="max-w-4xl"
      bodyClassName="overflow-y-auto p-4 sm:p-6"
    >
      {loading && (
        <div className="flex items-center justify-center py-12">
          <div className="h-8 w-8 animate-spin rounded-full border-2 border-sky-400 border-t-transparent" />
        </div>
      )}

      {onApplyPrinting && selectedPrinting && finishChoices.length > 0 && (
        <div className="mb-4 flex flex-wrap items-center gap-2" role="group" aria-label={t("finish.label")}>
          <span className="text-sm text-slate-300">
            {t("finish.label")} · {selectedPrinting.set_name} #{selectedPrinting.collector_number}
          </span>
          {finishChoices.length === 1 ? (
            <span className="rounded-lg border border-white/10 px-3 py-1.5 text-sm text-slate-300">
              {t(finishChoices[0].label)}
            </span>
          ) : finishChoices.map(({ finish: choice, label }) => (
            <button
              key={choice}
              type="button"
              onClick={() => {
                onApplyPrinting(choice === "nonfoil" ? undefined : choice,
                  pendingPrinting ? printingSource(pendingPrinting) : undefined);
                onClose();
              }}
              className="rounded-lg border border-white/10 bg-white/5 px-3 py-1.5 text-sm text-slate-200 hover:bg-white/10"
            >
              {t(label)}
            </button>
          ))}
        </div>
      )}

      {!loading && (!printings || printings.length === 0) && (
        <div className="py-12 text-center text-sm text-slate-400">
          {t("printingPicker.noPrintings")}
        </div>
      )}

      {!loading && printings && printings.length > 0 && (
        <>
          <input
            type="text"
            value={query}
            onChange={(e) => setQuery(e.target.value)}
            placeholder={t("printingPicker.filterPlaceholder")}
            aria-label={t("printingPicker.filterAriaLabel")}
            className="mb-3 w-full rounded-[16px] border border-white/10 bg-black/18 px-3 py-2 text-sm text-white placeholder-gray-500 focus:border-white/20 focus:outline-none"
          />

          <div className="mb-4 flex items-center justify-between">
            <span className="text-xs text-slate-400">
              {query.trim()
                ? t("printingPicker.countMatching", { count: filteredPrintings.length, query: query.trim() })
                : t("printingPicker.count", { count: filteredPrintings.length })}
            </span>
            {(!onApplyPrinting || onResetPrinting) && (
              <button
                type="button"
                onClick={handleUseDefault}
                className="rounded-lg border border-white/10 bg-white/5 px-3 py-1.5 text-xs text-slate-200 transition hover:bg-white/10"
              >
                {t("printingPicker.useDefault")}
              </button>
            )}
          </div>

          {filteredPrintings.length === 0 && (
            <div className="py-8 text-center text-sm text-slate-400">
              {t("printingPicker.noMatches")}
            </div>
          )}

          <div className="grid gap-3 grid-cols-[repeat(auto-fill,minmax(140px,1fr))]">
            {visiblePrintings.map((printing) => {
              const isSelected = (onApplyPrinting ? (pendingPrinting ?? art)?.id : currentOverride?.scryfallId) === printing.id;
              return (
                <PrintingTile
                  key={printing.id}
                  cardName={cardName}
                  oracleId={oracleId}
                  printing={printing}
                  selected={isSelected}
                  onSelect={handleSelect}
                  onHover={onCardHover}
                />
              );
            })}
          </div>

          {hasMore && (
            <div className="mt-4 flex justify-center">
              <button
                type="button"
                onClick={() => setVisibleCount((c) => c + INITIAL_PAGE_SIZE)}
                className="rounded-lg border border-white/10 bg-white/5 px-4 py-2 text-sm text-slate-200 transition hover:bg-white/10"
              >
                {t("printingPicker.showMore", { count: filteredPrintings.length - visibleCount })}
              </button>
            </div>
          )}
        </>
      )}
    </ModalPanelShell>
  );
}
