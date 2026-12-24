import { useTranslation } from "react-i18next";

import type { GameAction } from "../../adapter/types.ts";
import { useGameDispatch } from "../../hooks/useGameDispatch.ts";
import { useGameStore } from "../../stores/gameStore.ts";
import { DialogShell } from "./DialogShell.tsx";

/**
 * Engine-authored Resolve All consent prompt. The browser only presents the
 * engine-issued Grant/Decline actions; authorization and the subsequent safe
 * prefix stay entirely in the engine. Who may answer is the submitter the engine
 * froze at proposal time, which a control effect (CR 723.5) makes differ from
 * the prompt's `representative`, so the dialog shows only when actions for the
 * current epoch were issued to this client.
 */
export function ResolveAllConsentModal() {
  const { t } = useTranslation("game");
  const waitingFor = useGameStore((s) => s.waitingFor);
  const legalActions = useGameStore((s) => s.legalActions);
  const dispatch = useGameDispatch();

  if (waitingFor?.type !== "ResolveAllConsent") return null;

  const answer = (decision: "Grant" | "Decline"): GameAction | undefined =>
    legalActions.find(
      (action) =>
        action.type === "RespondResolveAllConsent" &&
        action.data.epoch === waitingFor.data.epoch &&
        action.data.decision.type === decision,
    );
  const grant = answer("Grant");
  const decline = answer("Decline");

  if (!grant && !decline) return null;

  return (
    <DialogShell
      eyebrow={t("resolveAllConsent.eyebrow")}
      title={t("resolveAllConsent.title")}
      subtitle={t("resolveAllConsent.subtitle")}
      size="sm"
    >
      <div className="flex gap-3 px-5 py-5">
        {grant && (
          <button
            className="flex-1 rounded-xl bg-emerald-500 px-4 py-3 font-semibold text-emerald-950 transition hover:bg-emerald-400"
            onClick={() => void dispatch(grant)}
          >
            {t("resolveAllConsent.grant")}
          </button>
        )}
        {decline && (
          <button
            className="flex-1 rounded-xl bg-gray-700 px-4 py-3 font-semibold text-white transition hover:bg-gray-600"
            onClick={() => void dispatch(decline)}
          >
            {t("resolveAllConsent.decline")}
          </button>
        )}
      </div>
    </DialogShell>
  );
}
