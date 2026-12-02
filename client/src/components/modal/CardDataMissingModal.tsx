import { useId, useRef } from "react";
import { Trans, useTranslation } from "react-i18next";

import { FocusScope } from "../ui/FocusScope";

interface CardDataMissingModalProps {
  onContinue: () => void;
}

export function CardDataMissingModal({ onContinue }: CardDataMissingModalProps) {
  const { t } = useTranslation(["game", "common"]);
  const titleId = useId();
  const overlayRef = useRef<HTMLDivElement>(null);
  const dialogRef = useRef<HTMLDivElement>(null);
  const continueRef = useRef<HTMLButtonElement>(null);
  const title = t("cardDataMissing.title");
  return (
    <FocusScope
      active
      containerRef={dialogRef}
      ownerRef={overlayRef}
      initialFocusRef={continueRef}
      onEscape={onContinue}
    >
      {({ onKeyDown }) => (
        <div
          ref={overlayRef}
          className="fixed inset-0 z-50 flex items-center justify-center"
          onKeyDown={onKeyDown}
        >
          <button
            type="button"
            className="absolute inset-0 bg-black/70"
            onClick={onContinue}
            aria-label={t("common:actions.closeNamed", { name: title })}
          />
          <div
            ref={dialogRef}
            className="relative z-10 max-w-md rounded-xl bg-gray-900 p-8 shadow-2xl ring-1 ring-gray-700"
            role="dialog"
            aria-modal="true"
            aria-labelledby={titleId}
            tabIndex={-1}
          >
            <h2 id={titleId} className="mb-3 text-xl font-bold text-white">
              {title}
            </h2>
            <p className="mb-4 text-sm text-gray-300">
              <Trans
                i18nKey="cardDataMissing.body"
                t={t}
                components={{
                  code: (
                    <code className="rounded bg-gray-800 px-1 py-0.5 text-amber-400" />
                  ),
                }}
              />
            </p>
            <p className="mb-3 text-sm text-gray-400">
              {t("cardDataMissing.generatePrompt")}
            </p>
            <pre className="mb-6 overflow-x-auto rounded-lg bg-gray-950 p-3 text-sm text-emerald-400">
              cargo run --bin card_data_export
            </pre>
            <p className="mb-1 text-xs text-gray-500">
              <Trans
                i18nKey="cardDataMissing.placeFile"
                t={t}
                components={{ code: <code className="text-gray-400" /> }}
              />
            </p>
            <div className="mt-6 text-center">
              <button
                ref={continueRef}
                type="button"
                onClick={onContinue}
                className="text-sm text-gray-500 underline hover:text-gray-300"
              >
                {t("cardDataMissing.continueAnyway")}
              </button>
            </div>
          </div>
        </div>
      )}
    </FocusScope>
  );
}
