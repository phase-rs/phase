import { useEffect, useId, useRef, useState } from "react";
import { useTranslation } from "react-i18next";

import { loadDeckMetaMap } from "../../constants/storage";
import { useCustomSleeveImages } from "../../hooks/useCustomSleeveImages";
import {
  CUSTOM_SLEEVE_MIME_TYPES, MAX_CUSTOM_SLEEVE_NAME_LENGTH, CustomSleeveError, deleteCustomSleeve,
  ensureShareCopies, renameCustomSleeve, supportsCustomSleeves,
  uploadCustomSleeve, type CustomSleeveErrorCode,
} from "../../services/customSleeves";
import { isCustomSleeve } from "../../services/sleeves";
import { usePreferencesStore } from "../../stores/preferencesStore";
import { ConfirmDialog } from "../ui/ConfirmDialog";

export function CustomSleevesSection() {
  const { t, i18n } = useTranslation("common");
  const images = useCustomSleeveImages();
  const shareOwnSleeves = usePreferencesStore((state) => state.shareOwnSleeves);
  const setShareOwnSleeves = usePreferencesStore((state) => state.setShareOwnSleeves);
  const supported = supportsCustomSleeves();
  const headingId = useId();
  const messageId = useId();
  const inputRef = useRef<HTMLInputElement>(null);
  const [pendingDelete, setPendingDelete] = useState<{ hash: string; name: string; message: string }>();
  const [pendingWrites, setPendingWrites] = useState(0);
  const busy = pendingWrites > 0;
  const [error, setError] = useState<CustomSleeveErrorCode>();

  useEffect(() => {
    void ensureShareCopies().catch(() => {});
  }, []);

  const run = async (task: () => Promise<void>) => {
    setError(undefined);
    setPendingWrites((count) => count + 1);
    try {
      await task();
    } catch (cause) {
      setError(cause instanceof CustomSleeveError ? cause.code : "storage");
    } finally {
      setPendingWrites((count) => count - 1);
    }
  };

  const requestDelete = (hash: string, name: string) => {
    const profile = usePreferencesStore.getState().defaultSleeve;
    const usage = Object.entries(loadDeckMetaMap()).flatMap(([name, meta]) => {
      const choice = meta?.sleeve?.choice;
      return isCustomSleeve(choice) && choice.custom === hash ? [name] : [];
    });
    if (isCustomSleeve(profile) && profile.custom === hash) usage.unshift(t("sleeves.profile"));
    const message = usage.length
      ? t("sleeves.deleteUsed", { uses: new Intl.ListFormat(i18n.language).format(usage) })
      : t("sleeves.deleteMessage");
    setPendingDelete({ hash, name, message });
  };

  return (
    <section aria-labelledby={headingId} className="space-y-3 border-t border-white/10 pt-4 text-sm text-slate-200">
      <h4 id={headingId} className="font-medium">{t("sleeves.library")}</h4>
      <p className="text-slate-400">{t("sleeves.sharingHelp")}</p>
      <label className="flex flex-wrap items-center gap-2">
        {t("sleeves.upload")}
        <input
          ref={inputRef}
          type="file"
          accept={CUSTOM_SLEEVE_MIME_TYPES.join(",")}
          disabled={busy || !supported}
          aria-describedby={!supported ? messageId : undefined}
          onChange={(event) => {
            const file = event.target.files?.[0];
            event.target.value = "";
            if (file) void run(() => uploadCustomSleeve(file));
          }}
          className="max-w-full file:mr-2 file:rounded file:border-0 file:bg-slate-700 file:px-2 file:py-1 file:text-slate-100"
        />
      </label>
      <label className="flex items-center gap-2">
        <input
          type="checkbox"
          checked={shareOwnSleeves}
          onChange={(event) => setShareOwnSleeves(event.target.checked)}
        />
        {t("sleeves.shareOwn")}
      </label>
      {!supported && <p id={messageId} className="text-slate-400">{t("sleeves.errors.secureContext")}</p>}
      {busy && <p role="status">{t("sleeves.saving")}</p>}
      {error && (supported || error !== "secureContext") && (
        <p role="alert" className="text-red-300">{t(`sleeves.errors.${error}`)}</p>
      )}
      {images.length > 0 && (
        <ul className="flex flex-wrap gap-4">
          {images.map(({ hash, url, name: storedName, shareable }, index) => {
            const name = storedName ?? t("sleeves.custom", { number: index + 1 });
            return (
              <li key={hash} className="flex w-36 max-w-full flex-col items-center gap-1">
                <div className="relative aspect-[488/680] h-32 overflow-hidden rounded-sm">
                  <img src={url} alt="" className="absolute inset-0 size-full object-cover object-center" />
                </div>
                <input
                  ref={(input) => {
                    // Apply refreshed names without replacing a focused draft.
                    if (input && document.activeElement !== input) input.value = name;
                  }}
                  type="text"
                  defaultValue={name}
                  maxLength={MAX_CUSTOM_SLEEVE_NAME_LENGTH}
                  aria-label={t("sleeves.rename", { name })}
                  onBlur={({ currentTarget }) => {
                    const draft = currentTarget.value.trim();
                    currentTarget.value = name;
                    if (draft !== name) void run(() => renameCustomSleeve(hash, draft));
                  }}
                  onKeyDown={(event) => {
                    if (event.nativeEvent.isComposing) return;
                    if (event.key !== "Enter" && event.key !== "Escape") return;
                    event.preventDefault();
                    event.stopPropagation();
                    if (event.key === "Escape") event.currentTarget.value = name;
                    event.currentTarget.blur();
                  }}
                  className="w-full rounded border border-slate-600 bg-slate-900 px-2 py-1 text-center"
                />
                <button
                  type="button"
                  disabled={busy}
                  aria-label={t("sleeves.deleteNamed", { name })}
                  onClick={() => requestDelete(hash, name)}
                  className="rounded border border-white/10 px-2 py-1 hover:bg-white/10"
                >
                  {t("sleeves.delete")}
                </button>
                {shareable === false && <p className="text-xs text-slate-400">{t("sleeves.unshareable")}</p>}
              </li>
            );
          })}
        </ul>
      )}
      <ConfirmDialog
        open={pendingDelete !== undefined}
        title={t("sleeves.deleteTitle")}
        message={pendingDelete?.message ?? ""}
        confirmLabel={pendingDelete ? t("sleeves.deleteNamed", { name: pendingDelete.name }) : t("sleeves.delete")}
        onCancel={() => setPendingDelete(undefined)}
        onConfirm={() => {
          if (!pendingDelete) return;
          const { hash } = pendingDelete;
          setPendingDelete(undefined);
          void run(() => deleteCustomSleeve(hash));
        }}
        returnFocusRef={inputRef}
      />
    </section>
  );
}
