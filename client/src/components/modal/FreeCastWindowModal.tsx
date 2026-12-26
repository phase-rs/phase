import { useTranslation } from "react-i18next";

import { useGameDispatch } from "../../hooks/useGameDispatch.ts";
import { useCanActForWaitingState } from "../../hooks/usePlayerId.ts";
import { useGameStore } from "../../stores/gameStore.ts";
import { DialogShell } from "./DialogShell.tsx";

/**
 * CR 608.2g + CR 601.2 + CR 202.3: Invoke Calamity's free-cast window. The
 * controller may cast one of the offered instant/sorcery candidates (from their
 * graveyard and/or hand) without paying its mana cost, up to the remaining cast
 * count and within the running total-mana-value budget, or finish the window.
 *
 * Display-only: the engine owns candidate eligibility, the MV budget, and the
 * re-offer loop. This modal renders the engine-provided candidates and dispatches
 * `FreeCastWindowChoice`.
 */
export function FreeCastWindowModal() {
  const { t } = useTranslation("game");
  const canActForWaitingState = useCanActForWaitingState();
  const waitingFor = useGameStore((s) => s.waitingFor);
  const objects = useGameStore((s) => s.gameState?.objects);
  const dispatch = useGameDispatch();

  if (waitingFor?.type !== "CastOffer") return null;
  const kind = waitingFor.data.kind;
  if (kind.type !== "FreeCastWindow") return null;
  if (!canActForWaitingState) return null;

  // CR 601.2: an absent `remaining_casts` is the engine's UNBOUNDED "any number
  // of spells" window (serde omits the `None`), not a zero. Substituting a
  // localized word into the existing `{{remaining}}` slot keeps one sentence
  // shape per locale instead of forking the subtitle strings.
  const remaining = kind.remaining_casts ?? t("freeCastWindow.remainingAny");
  // CR 701.18b: a Play window ("play lands and cast spells …") also offers
  // lands; the engine-provided policy mode picks the verb.
  const isPlay = kind.face_policy.play_mode === "Play";
  const subtitle =
    kind.remaining_mv_budget !== undefined && kind.remaining_mv_budget !== null
      ? t(isPlay ? "freeCastWindow.subtitlePlay" : "freeCastWindow.subtitle", {
          remaining,
          budget: kind.remaining_mv_budget,
        })
      : t(isPlay ? "freeCastWindow.subtitleNoBudgetPlay" : "freeCastWindow.subtitleNoBudget", {
          remaining,
        });

  return (
    <DialogShell
      eyebrow={t("freeCastWindow.eyebrow")}
      title={t(isPlay ? "freeCastWindow.titlePlay" : "freeCastWindow.title")}
      subtitle={subtitle}
    >
      <div className="flex flex-col gap-2 px-3 py-3 lg:px-5 lg:py-5">
        {kind.candidates.map((id) => {
          const name = objects?.[id]?.name ?? `#${id}`;
          return (
            <button
              key={id}
              onClick={() =>
                dispatch({ type: "FreeCastWindowChoice", data: { selection: id } })
              }
              className="rounded-[16px] border border-white/8 bg-white/5 px-4 py-3 text-left transition hover:bg-white/8 hover:ring-1 hover:ring-cyan-400/30"
            >
              <span className="font-semibold text-white">
                {t(isPlay ? "freeCastWindow.playNamed" : "freeCastWindow.castNamed", { name })}
              </span>
              <span className="ml-2 text-xs text-slate-400">
                {t("freeCastWindow.castSuffix")}
              </span>
            </button>
          );
        })}
        <button
          onClick={() =>
            dispatch({ type: "FreeCastWindowChoice", data: { selection: undefined } })
          }
          className="rounded-[16px] border border-white/8 bg-white/5 px-4 py-3 text-left transition hover:bg-white/8 hover:ring-1 hover:ring-amber-400/30"
        >
          <span className="font-semibold text-white">{t("freeCastWindow.done")}</span>
          <span className="ml-2 text-xs text-slate-400">
            {t(isPlay ? "freeCastWindow.doneSuffixPlay" : "freeCastWindow.doneSuffix")}
          </span>
        </button>
      </div>
    </DialogShell>
  );
}
