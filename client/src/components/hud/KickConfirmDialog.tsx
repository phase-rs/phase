import { motion, AnimatePresence } from "framer-motion";
import { useId, useRef } from "react";
import { useTranslation } from "react-i18next";

import { GAME_Z_LAYER } from "../../constants/ui.ts";
import { FocusScope } from "../ui/FocusScope";

interface KickConfirmDialogProps {
  isOpen: boolean;
  playerLabel: string;
  onConfirm: () => void;
  onCancel: () => void;
}

/**
 * Host-only confirmation dialog for kicking a player from a 3-4p P2P game.
 * Forks `ConcedeDialog` styling and focus containment for consistency: focus
 * starts on Cancel and stays in the dialog, so Enter/Space/Escape answer it
 * rather than reaching the game's shortcuts. CR 104.3a: kicked
 * players forfeit (auto-concede via `GameAction::Concede`).
 */
export function KickConfirmDialog({
  isOpen,
  playerLabel,
  onConfirm,
  onCancel,
}: KickConfirmDialogProps) {
  const { t } = useTranslation(["game", "common"]);
  const titleId = useId();
  const bodyId = useId();
  const overlayRef = useRef<HTMLDivElement>(null);
  const dialogRef = useRef<HTMLDivElement>(null);
  const cancelRef = useRef<HTMLButtonElement>(null);
  return (
    <FocusScope
      active={isOpen}
      containerRef={dialogRef}
      ownerRef={overlayRef}
      initialFocusRef={cancelRef}
      onEscape={onCancel}
    >
      {({ onKeyDown }) => (
        <AnimatePresence>
          {isOpen && (
            <div
              ref={overlayRef}
              className={`fixed inset-0 ${GAME_Z_LAYER.nestedDialog} flex items-center justify-center`}
              onKeyDown={onKeyDown}
            >
              <motion.div
                className="absolute inset-0 bg-black/70"
                initial={{ opacity: 0 }}
                animate={{ opacity: 1 }}
                exit={{ opacity: 0 }}
                onClick={onCancel}
              />
              <motion.div
                ref={dialogRef}
                role="alertdialog"
                aria-modal="true"
                aria-labelledby={titleId}
                aria-describedby={bodyId}
                tabIndex={-1}
                className="relative z-10 w-80 rounded-xl bg-gray-900 p-6 text-center shadow-2xl ring-1 ring-gray-700"
                initial={{ opacity: 0, scale: 0.9 }}
                animate={{ opacity: 1, scale: 1 }}
                exit={{ opacity: 0, scale: 0.9 }}
                transition={{ type: "spring", stiffness: 300, damping: 25 }}
              >
                <h2 id={titleId} className="mb-2 text-xl font-bold text-white">
                  {t("kickDialog.title", { name: playerLabel })}
                </h2>
                <p id={bodyId} className="mb-6 text-sm text-gray-400">
                  {t("kickDialog.body")}
                </p>
                <div className="flex justify-center gap-3">
                  <button
                    ref={cancelRef}
                    type="button"
                    onClick={onCancel}
                    className="rounded-lg bg-gray-700 px-5 py-2 text-sm font-semibold text-gray-200 transition hover:bg-gray-600"
                  >
                    {t("common:actions.cancel")}
                  </button>
                  <button
                    type="button"
                    onClick={onConfirm}
                    className="rounded-lg bg-red-600 px-5 py-2 text-sm font-semibold text-white transition hover:bg-red-500"
                  >
                    {t("kickDialog.kick")}
                  </button>
                </div>
              </motion.div>
            </div>
          )}
        </AnimatePresence>
      )}
    </FocusScope>
  );
}
