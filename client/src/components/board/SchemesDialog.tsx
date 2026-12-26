import type { CSSProperties } from "react";
import { useTranslation } from "react-i18next";

import type { GameObject, SchemeHistoryEntry } from "../../adapter/types.ts";
import { useGameStore } from "../../stores/gameStore.ts";
import { useUiStore } from "../../stores/uiStore.ts";
import { CardImage } from "../card/CardImage.tsx";
import { DialogShell } from "../modal/DialogShell.tsx";

// Active schemes render at the readability threshold for Scryfall normal
// images (oracle text legible without zooming); history entries are smaller
// so a long game's history stays scannable.
const ACTIVE_W_PX = 240;
const HISTORY_W_PX = 150;

function cardSizeStyle(widthPx: number): CSSProperties {
  return {
    width: `${widthPx}px`,
    "--card-w": `${widthPx}px`,
    "--card-h": `${Math.round(widthPx * 1.4)}px`,
  } as CSSProperties;
}

/**
 * Archenemy scheme viewer: the schemes currently set in motion at full size,
 * then the recorded schemes (most recent first, as the engine orders
 * `scheme_history`) labelled with their turn. The record may start partway
 * through a game resumed from an older save, so the copy never calls it
 * complete.
 *
 * Opened from `ArchenemyPanel` via `uiStore.schemesDialogOpen` and mounted
 * inside `<DialogHost>` so its `fixed inset-0` shell anchors to the viewport.
 */
export function SchemesDialog() {
  const { t } = useTranslation("game");
  const open = useUiStore((s) => s.schemesDialogOpen);
  const setOpen = useUiStore((s) => s.setSchemesDialogOpen);
  const gameState = useGameStore((s) => s.gameState);
  const archenemy = gameState?.derived?.archenemy;

  if (!open || !archenemy) return null;

  const activeSchemes = archenemy.active_scheme_ids?.flatMap((id) => {
    const scheme = gameState?.objects[id];
    return scheme ? [scheme] : [];
  }) ?? [];
  const history = archenemy.scheme_history ?? [];
  const close = () => setOpen(false);

  return (
    <DialogShell
      eyebrow={t("archenemy.dialogEyebrow")}
      title={t("archenemy.dialogTitle")}
      subtitle={t("archenemy.deckCount", { count: archenemy.scheme_deck_count })}
      size="lg"
      onClose={close}
    >
      <div className="flex flex-col gap-5 px-4 py-4 lg:px-6 lg:py-5">
        <section className="flex flex-col gap-3">
          <h3 className="text-xs font-semibold uppercase tracking-wide text-slate-400">
            {t("archenemy.activeSchemes")}
          </h3>
          {activeSchemes.length > 0 ? (
            <div className="flex flex-wrap justify-center gap-3">
              {activeSchemes.map((scheme) => (
                <ActiveSchemeCard key={scheme.id} scheme={scheme} />
              ))}
            </div>
          ) : (
            <p className="text-sm text-slate-400">{t("archenemy.noScheme")}</p>
          )}
        </section>
        <section className="flex flex-col gap-3">
          <h3 className="text-xs font-semibold uppercase tracking-wide text-slate-400">
            {t("archenemy.history")}
          </h3>
          {history.length > 0 ? (
            <ol className="flex flex-wrap gap-3">
              {history.map((entry, index) => (
                // Newest-first list that grows at the front: key by the
                // entry's chronological position so existing cards keep
                // their identity when a new scheme is set in motion.
                <HistorySchemeCard key={history.length - index} entry={entry} />
              ))}
            </ol>
          ) : (
            <p className="text-sm text-slate-400">{t("archenemy.noHistory")}</p>
          )}
        </section>
      </div>
    </DialogShell>
  );
}

function ActiveSchemeCard({ scheme }: { scheme: GameObject }) {
  return (
    <div className="shrink-0" style={cardSizeStyle(ACTIVE_W_PX)}>
      <CardImage
        cardName={scheme.name}
        oracleId={scheme.printed_ref?.oracle_id ?? undefined}
        faceName={scheme.printed_ref?.face_name ?? undefined}
        ownerPrinting={scheme.printing}
        faceDown={scheme.face_down}
        size="normal"
      />
    </div>
  );
}

function HistorySchemeCard({ entry }: { entry: SchemeHistoryEntry }) {
  const { t } = useTranslation("game");
  return (
    <li className="flex shrink-0 flex-col items-center gap-1" style={cardSizeStyle(HISTORY_W_PX)}>
      <CardImage
        cardName={entry.name}
        oracleId={entry.printed_ref?.oracle_id ?? undefined}
        faceName={entry.printed_ref?.face_name ?? undefined}
        ownerPrinting={entry.printing}
        size="normal"
      />
      <span className="text-xs text-slate-400">
        {t("archenemy.turnLabel", { turn: entry.turn_number })}
      </span>
    </li>
  );
}
