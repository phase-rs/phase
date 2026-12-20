import { useRef, useState, type RefObject } from "react";
import { motion } from "framer-motion";
import { useTranslation } from "react-i18next";

import { usePreferencesStore } from "../../stores/preferencesStore";
import { menuButtonClass } from "../menu/buttonStyles";
import { PreferencesModal, type SettingsTabId } from "../settings/PreferencesModal";
import { LanguageFlag } from "../ui/LanguageFlag";
import { AccountControl } from "./AccountControl";
import { FullscreenButton } from "./FullscreenButton";
import { VolumeControl } from "./VolumeControl";
import { SettingsIcon } from "../icons/SettingsIcon";

interface ChromeControlsProps {
  /** Controlled settings-modal state (e.g. board context-menu deep-link). */
  settingsOpen?: boolean;
  settingsInitialTab?: SettingsTabId;
  onSettingsOpenChange?: (open: boolean) => void;
  hideVolume?: boolean;
  hideLanguage?: boolean;
  inDraftTopRow?: boolean;
  /** Shared launcher authority when settings state is owned by an ancestor. */
  settingsReturnFocusRef?: RefObject<HTMLButtonElement | null>;
}

/**
 * The app's persistent control cluster — volume, account/cloud-sync, language +
 * settings, and (lower-right) fullscreen — plus the PreferencesModal it opens.
 * Extracted from ScreenChrome so the modern AppShell can render it exactly once
 * at app level while ScreenChrome still composes it for any non-shell screen.
 */
export function ChromeControls({
  settingsOpen,
  settingsInitialTab,
  onSettingsOpenChange,
  hideVolume = false,
  hideLanguage = false,
  inDraftTopRow = false,
  settingsReturnFocusRef,
}: ChromeControlsProps) {
  const { t } = useTranslation();
  const language = usePreferencesStore((s) => s.language);
  const [internalShowSettings, setInternalShowSettings] = useState(false);
  const ownedSettingsReturnFocusRef = useRef<HTMLButtonElement>(null);
  const resolvedSettingsReturnFocusRef =
    settingsReturnFocusRef ?? ownedSettingsReturnFocusRef;
  const isSettingsControlled = settingsOpen !== undefined;
  const showSettings = isSettingsControlled ? settingsOpen : internalShowSettings;

  const setShowSettings = (open: boolean) => {
    if (!isSettingsControlled) setInternalShowSettings(open);
    onSettingsOpenChange?.(open);
  };

  const openSettingsFrom = (launcher: HTMLButtonElement) => {
    resolvedSettingsReturnFocusRef.current = launcher;
    setShowSettings(true);
  };

  return (
    <>
      <div className={inDraftTopRow
        ? "pointer-events-auto relative z-10 ml-auto flex shrink-0 gap-2"
        : "fixed right-4 top-[calc(env(safe-area-inset-top)+1rem)] z-40 flex gap-2"}
      >
        {inDraftTopRow && <FullscreenButton variant="chrome" />}
        {!hideVolume && <VolumeControl variant="chrome" />}
        <AccountControl />
        {!hideLanguage && (
          <motion.button
            className={menuButtonClass({
              tone: "neutral",
              size: "chrome",
              className: "text-white/46 hover:text-white/72",
            })}
            whileHover={{ y: -1 }}
            whileTap={{ scale: 0.98 }}
            onClick={(event) => openSettingsFrom(event.currentTarget)}
            aria-label={t("chrome.languageSettings", { lang: language.toUpperCase() })}
            title={t("chrome.languageTitle", { lang: language.toUpperCase() })}
          >
            <LanguageFlag lng={language} className="h-3.5 w-5 rounded-sm" />
          </motion.button>
        )}
        <motion.button
          className={menuButtonClass({
            tone: "neutral",
            size: "chrome",
            className: "text-white/46 hover:text-white/72",
          })}
          whileHover={{ y: -1 }}
          whileTap={{ scale: 0.98 }}
          onClick={(event) => openSettingsFrom(event.currentTarget)}
          aria-label={t("chrome.settings")}
          title={t("chrome.settings")}
        >
          <SettingsIcon />
        </motion.button>
      </div>

      {!inDraftTopRow && (
        <div className="fixed right-4 bottom-[calc(env(safe-area-inset-bottom)+1rem)] z-40">
          <FullscreenButton variant="chrome" />
        </div>
      )}

      {showSettings && (
        <PreferencesModal
          initialTab={settingsInitialTab}
          onClose={() => setShowSettings(false)}
          returnFocusRef={resolvedSettingsReturnFocusRef}
        />
      )}
    </>
  );
}
