import { useEffect, useLayoutEffect, useRef, useState } from "react";
import { useTranslation } from "react-i18next";

import type { FinishIntent, DeckEntry } from "../../services/deckParser";
import { finishLabels, printingFinishChoices, printingSource, useFinishPrinting } from "./deckGrouping";

interface DeckCardContextMenuProps {
  x: number;
  y: number;
  cardName: string;
  hasOverride: boolean;
  hasAlternates: boolean;
  entry?: DeckEntry;
  oracleId?: string | null;
  onFinish?: (finish: FinishIntent | undefined, source?: DeckEntry["sourcePrinting"]) => void;
  onChooseArt: () => void;
  onClearOverride: () => void;
  onClose: () => void;
}

export function DeckCardContextMenu({
  x,
  y,
  cardName,
  hasOverride,
  hasAlternates,
  entry,
  oracleId = null,
  onFinish,
  onChooseArt,
  onClearOverride,
  onClose,
}: DeckCardContextMenuProps) {
  const { t } = useTranslation("deck-builder");
  const { ready, printing } = useFinishPrinting(entry, oracleId);
  const choices = printingFinishChoices(printing);
  const current = entry?.finishIntent ?? "nonfoil";
  const ref = useRef<HTMLDivElement | null>(null);
  const [position, setPosition] = useState({ left: x, top: y });

  useLayoutEffect(() => {
    const el = ref.current;
    if (!el) return;
    const rect = el.getBoundingClientRect();
    const maxLeft = window.innerWidth - rect.width - 8;
    const maxTop = window.innerHeight - rect.height - 8;
    setPosition({
      left: Math.max(8, Math.min(x, maxLeft)),
      top: Math.max(8, Math.min(y, maxTop)),
    });
  }, [x, y, ready, hasAlternates, hasOverride]);

  useEffect(() => {
    ref.current?.focus();
  }, []);

  useEffect(() => {
    const handlePointerDown = (e: PointerEvent) => {
      if (ref.current && !ref.current.contains(e.target as Node)) onClose();
    };
    const handleKey = (e: KeyboardEvent) => {
      if (e.key === "Escape") onClose();
    };
    window.addEventListener("pointerdown", handlePointerDown, true);
    window.addEventListener("keydown", handleKey);
    window.addEventListener("blur", onClose);
    window.addEventListener("resize", onClose);
    return () => {
      window.removeEventListener("pointerdown", handlePointerDown, true);
      window.removeEventListener("keydown", handleKey);
      window.removeEventListener("blur", onClose);
      window.removeEventListener("resize", onClose);
    };
  }, [onClose]);

  return (
    <div
      ref={ref}
      role="menu"
      tabIndex={-1}
      aria-label={cardName}
      className="fixed z-[110] w-56 rounded-lg border border-gray-700 bg-gray-900/95 py-1 shadow-xl backdrop-blur-sm"
      style={{ left: position.left, top: position.top }}
      onContextMenu={(e) => e.preventDefault()}
    >
      <div className="border-b border-white/8 px-3 py-1.5 text-xs text-slate-400 truncate">
        {cardName}
      </div>
      {hasAlternates && (
        <button
          role="menuitem"
          type="button"
          onClick={() => {
            onChooseArt();
            onClose();
          }}
          className="flex w-full items-center px-3 py-2 text-left text-sm text-gray-200 transition-colors hover:bg-white/10"
        >
          {t("contextMenu.chooseArt")}
        </button>
      )}
      {onFinish && ready && (
        <div role="group" aria-label={t("finish.label")}>
          <div className="px-3 pt-2 text-xs text-slate-400">{t("finish.label")}</div>
          {choices.map((choice) => {
            const fixed = choices.length === 1;
            const checked = fixed || current === choice || (current === "surge" && choice === "foil");
            return (
              <button
                key={choice}
                type="button"
                role="menuitemradio"
                aria-checked={checked}
                disabled={fixed}
                onClick={() => {
                  if (!checked) {
                    onFinish(choice === "nonfoil" ? undefined : choice,
                      entry?.sourcePrinting ?? (printing && printingSource(printing)));
                  }
                  onClose();
                }}
                className="flex w-full items-center gap-2 px-3 py-2 text-left text-sm text-gray-200 hover:bg-white/10 disabled:opacity-70"
              >
                <span aria-hidden="true" className="w-3">{checked ? "✓" : ""}</span>
                {t(finishLabels[choice])}
              </button>
            );
          })}
        </div>
      )}
      {!hasAlternates && !hasOverride && (
        <div className="px-3 py-2 text-sm text-slate-500 italic">
          {t("contextMenu.noAlternates")}
        </div>
      )}
      {hasOverride && (
        <button
          role="menuitem"
          type="button"
          onClick={() => {
            onClearOverride();
            onClose();
          }}
          className="flex w-full items-center px-3 py-2 text-left text-sm text-gray-200 transition-colors hover:bg-white/10"
        >
          {t("contextMenu.clearOverride")}
        </button>
      )}
    </div>
  );
}
