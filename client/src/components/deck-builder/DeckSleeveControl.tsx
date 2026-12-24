import { useEffect, useId, useRef, useState, type CSSProperties } from "react";
import { createPortal } from "react-dom";
import { useTranslation } from "react-i18next";

import { useCustomSleeveImages } from "../../hooks/useCustomSleeveImages";
import { sleeveAsset, type ProfileSleeve } from "../../services/sleeves";
import { usePreferencesStore } from "../../stores/preferencesStore";
import { SleevePicker } from "../card/SleevePicker";
import { useOpenShellSettings } from "../chrome/ShellContext";
import { FocusScope } from "../ui/FocusScope";

export function DeckSleeveControl({
  value,
  onChange,
}: {
  value: ProfileSleeve;
  onChange: (choice: ProfileSleeve) => Promise<void>;
}) {
  const { t } = useTranslation("common");
  const id = useId();
  const openSettings = useOpenShellSettings();
  const trigger = useRef<HTMLButtonElement>(null);
  const panel = useRef<HTMLDivElement>(null);
  const closeButton = useRef<HTMLButtonElement>(null);
  const [anchor, setAnchor] = useState<{ top: number; right: number }>();
  const open = anchor !== undefined;
  const profile = usePreferencesStore((state) => state.defaultSleeve);
  const effective = value ?? profile;
  const images = useCustomSleeveImages();
  const customUrl = effective?.custom
    ? images.find(({ hash }) => hash === effective.custom)?.url ??
      images.find(({ hash }) => hash === profile?.custom)?.url
    : undefined;
  const thumbnail = customUrl ?? (effective && sleeveAsset(effective.pattern, effective.color));

  function positionPanel() {
    const bounds = trigger.current?.getBoundingClientRect();
    if (!bounds) return;
    setAnchor({
      top: bounds.bottom + 8,
      right: Math.max(8, document.documentElement.clientWidth - bounds.right),
    });
  }

  useEffect(() => {
    if (!open) return;
    window.addEventListener("resize", positionPanel);
    return () => window.removeEventListener("resize", positionPanel);
  }, [open]);

  const close = () => setAnchor(undefined);

  return (
    <div className="shrink-0">
      <button
        ref={trigger}
        type="button"
        aria-haspopup="dialog"
        aria-expanded={open}
        aria-controls={open ? id : undefined}
        className="flex items-center gap-2 rounded-xl border border-white/10 bg-black/18 px-3 py-1.5 text-sm text-slate-200 hover:bg-white/6 focus-visible:outline-2 focus-visible:outline-sky-400"
        onClick={open ? close : positionPanel}
      >
        <span className="h-5 w-3.5 overflow-hidden rounded-xs bg-[radial-gradient(ellipse,#475569,#0f172a)] ring-1 ring-white/20">
          {thumbnail && <img src={thumbnail} alt="" className="size-full object-cover" />}
        </span>
        {t("sleeves.button")}
      </button>

      {anchor && createPortal(
        <FocusScope
          active
          containerRef={panel}
          initialFocusRef={closeButton}
          returnFocusRef={trigger}
          onEscape={close}
        >
          {({ onKeyDown }) => (
            <div className="fixed inset-0 z-60">
              <div
                aria-hidden="true"
                className="absolute inset-0"
                onPointerDown={(event) => event.preventDefault()}
                onClick={close}
              />
              <div
                id={id}
                ref={panel}
                role="dialog"
                aria-modal="true"
                aria-label={t("sleeves.deck")}
                tabIndex={-1}
                onKeyDown={onKeyDown}
                onKeyDownCapture={(event) => { if (event.key === "Escape") onKeyDown(event); }}
                style={{ "--sleeve-top": `${anchor.top}px`, "--sleeve-right": `${anchor.right}px` } as CSSProperties}
                className="absolute inset-x-0 bottom-0 max-h-[85dvh] overflow-y-auto overscroll-contain rounded-t-xl border border-slate-700 bg-slate-950 p-3 shadow-xl sm:inset-x-auto sm:top-(--sleeve-top) sm:right-[clamp(0.5rem,var(--sleeve-right),calc(100%_-_24.5rem))] sm:bottom-auto sm:max-h-[calc(100dvh_-_var(--sleeve-top)_-_0.5rem)] sm:w-96 sm:rounded-xl"
              >
                <button
                  ref={closeButton}
                  type="button"
                  onClick={close}
                  className="float-right rounded px-2 py-0.5 text-sm text-slate-300 hover:bg-white/10 focus-visible:outline-2 focus-visible:outline-sky-400"
                >
                  {t("actions.closeNamed", { name: t("sleeves.deck") })}
                </button>
                <SleevePicker
                  deck
                  value={value}
                  onChange={onChange}
                  onManageImages={openSettings ? () => {
                    if (!trigger.current) return;
                    close();
                    openSettings("data", trigger.current);
                  } : undefined}
                />
              </div>
            </div>
          )}
        </FocusScope>,
        document.body,
      )}
    </div>
  );
}
