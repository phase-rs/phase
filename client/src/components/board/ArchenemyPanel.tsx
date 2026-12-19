import { useTranslation } from "react-i18next";

import type { GameObject } from "../../adapter/types.ts";
import { useCardHover } from "../../hooks/useCardHover.ts";
import { keepActivationKeysLocal } from "../../hooks/useKeyboardShortcuts.ts";
import { useGameStore } from "../../stores/gameStore.ts";
import { useUiStore } from "../../stores/uiStore.ts";
import { CardImage } from "../card/CardImage.tsx";

/**
 * One active scheme. Hover (or long-press on touch) opens the standard
 * in-game card preview; a click opens the `SchemesDialog`, which shows the
 * active schemes at full size alongside the scheme history. A child component
 * so each thumbnail owns its `useCardHover` call — hooks can't go in the map
 * below.
 */
function SchemeThumbnail({
  scheme,
  thumbClassName,
  imageSize,
  onOpen,
}: {
  scheme: GameObject;
  thumbClassName: string;
  imageSize: "small" | "normal";
  onOpen: () => void;
}) {
  const { t } = useTranslation("game");
  const { handlers, firedRef } = useCardHover(scheme.id);
  return (
    <button
      type="button"
      {...handlers}
      aria-label={t("archenemy.openScheme", { name: scheme.name })}
      // Enter / Space activate this button natively; they must not also reach
      // the window shortcuts (pass priority, arm pass-turn).
      onKeyDown={keepActivationKeysLocal}
      onClick={(event) => {
        // A keyboard activation (Enter / Space) is a click with no pointer
        // press behind it (`detail` 0): it always opens the dialog, even when
        // a hold that no click followed left the long-press flag set.
        const fromKeyboard = event.detail === 0;
        // A long-press already opened the sticky preview; don't also open the
        // dialog for the click that ends it. Consume the flag either way.
        const afterHold = firedRef.current;
        firedRef.current = false;
        if (afterHold && !fromKeyboard) return;
        onOpen();
      }}
      className={`block cursor-pointer rounded-md ring-purple-400/0 transition-shadow hover:ring-2 hover:ring-purple-400/70 focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-purple-400 ${thumbClassName}`}
    >
      <CardImage
        cardName={scheme.name}
        oracleId={scheme.printed_ref?.oracle_id ?? undefined}
        faceName={scheme.printed_ref?.face_name ?? undefined}
        ownerPrinting={scheme.printing}
        faceDown={scheme.face_down}
        size={imageSize}
      />
    </button>
  );
}

export function ArchenemyPanel() {
  const { t } = useTranslation("game");
  const gameState = useGameStore((s) => s.gameState);
  const setSchemesDialogOpen = useUiStore((s) => s.setSchemesDialogOpen);
  const archenemy = gameState?.derived?.archenemy;
  const activeSchemes = archenemy?.active_scheme_ids?.flatMap((id) => {
    const scheme = gameState?.objects[id];
    return scheme ? [scheme] : [];
  }) ?? [];

  if (!archenemy) return null;

  const [primaryScheme, ...additionalSchemes] = activeSchemes;
  const openDialog = () => setSchemesDialogOpen(true);

  return (
    <div className="pointer-events-auto absolute right-2 top-2 z-30 flex max-w-[min(92vw,30rem,calc(100%-1rem))] items-start gap-3 rounded-md border border-slate-700 bg-slate-950/90 px-3 py-2 text-slate-100 shadow-lg backdrop-blur">
      <div className="h-[120px] w-[84px] shrink-0 [--card-h:120px] [--card-w:84px]">
        {primaryScheme ? (
          <SchemeThumbnail
            scheme={primaryScheme}
            thumbClassName="h-full w-full"
            imageSize="normal"
            onOpen={openDialog}
          />
        ) : (
          <div className="flex h-full w-full items-center justify-center rounded-md border border-slate-700 bg-slate-900 p-1 text-center text-xs leading-tight text-slate-400">
            {t("archenemy.noScheme")}
          </div>
        )}
      </div>
      <div className="flex min-w-0 flex-col gap-2 text-sm">
        <div>
          <div className="text-xs uppercase text-slate-400">{t("archenemy.active")}</div>
          <div className="line-clamp-2 break-words font-semibold">
            {primaryScheme?.name ?? t("archenemy.none")}
          </div>
        </div>
        {additionalSchemes.length > 0 && (
          <div className="flex flex-wrap gap-1.5">
            {additionalSchemes.map((scheme) => (
              <SchemeThumbnail
                key={scheme.id}
                scheme={scheme}
                thumbClassName="h-[56px] w-[40px] shrink-0 [--card-h:56px] [--card-w:40px]"
                imageSize="small"
                onOpen={openDialog}
              />
            ))}
          </div>
        )}
        <div className="flex flex-wrap items-center gap-x-4 gap-y-0.5 text-xs text-slate-300">
          <span>{t("archenemy.deckCount", { count: archenemy.scheme_deck_count })}</span>
          <span>{t("archenemy.heroCount", { count: archenemy.hero_player_ids?.length ?? 0 })}</span>
        </div>
        <button
          type="button"
          onKeyDown={keepActivationKeysLocal}
          onClick={openDialog}
          className="self-start rounded-md border border-purple-400/40 bg-purple-500/10 px-2 py-1 text-xs font-semibold text-purple-200 transition-colors hover:bg-purple-500/25"
        >
          {t("archenemy.viewSchemes", { count: archenemy.scheme_history?.length ?? 0 })}
        </button>
      </div>
    </div>
  );
}
