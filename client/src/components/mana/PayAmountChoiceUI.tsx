import { AnimatePresence, motion } from "framer-motion";
import { useCallback, useEffect, useMemo, useState } from "react";
import { useTranslation } from "react-i18next";

import { useCanActForWaitingState } from "../../hooks/usePlayerId.ts";
import { useGameStore } from "../../stores/gameStore.ts";
import { gameButtonClass } from "../ui/buttonStyles.ts";
import { AmountInput, parseAmount } from "./AmountInput.tsx";

export function PayAmountChoiceUI() {
  const { t } = useTranslation(["game", "common"]);
  const waitingFor = useGameStore((s) => s.waitingFor);
  const gameState = useGameStore((s) => s.gameState);
  const dispatch = useGameStore((s) => s.dispatch);
  const canAct = useCanActForWaitingState();

  const isPayAmount = waitingFor?.type === "PayAmountChoice";
  const data = isPayAmount ? waitingFor.data : null;
  const turnFaceUp = data?.resource.type === "ManaGeneric" && data.resource.data.turn_face_up != null;
  const announcesX = turnFaceUp || data?.resource.type === "TapCountX";
  const min = data?.min ?? 0;
  const max = data?.max ?? 0;
  // Prompt identity, not just bounds — a successor prompt with the same window would otherwise
  // leave `raw` holding the amount chosen for the PREVIOUS prompt.
  // `player` as well as `source_id`: the engine emits consecutive PayAmountChoice states with a
  // constant `source_id` and a changing `player`. `effects/pay.rs` drives `PlayerFilter::All` and
  // its own test asserts prompt 1 `player=0` then prompt 2 `player=1` with no intervening
  // `WaitingFor` — but there `max` and `accumulated` move too, so that case alone does not show
  // `source_id` is insufficient.
  const sourceId = data?.source_id ?? null;
  const promptPlayer = data?.player ?? null;
  const [raw, setRaw] = useState(String(min));

  useEffect(() => {
    if (isPayAmount) setRaw(String(min));
  }, [isPayAmount, min, max, sourceId, promptPlayer]);

  const amount = parseAmount(raw, min, max);

  const sourceName = useMemo(() => {
    if (!gameState || !data) return null;
    return gameState.objects[data.source_id]?.name ?? null;
  }, [gameState, data]);

  const resourceLabel = useMemo(() => {
    if (!data) return "";
    switch (data.resource.type) {
      case "Energy":
        return t("mana.resourceEnergy");
      case "ManaGeneric":
        return t("mana.resourceMana");
      case "Counters":
        return t("mana.resourceCounters");
      case "Speed":
        return t("mana.resourceSpeed");
      case "TapCountX":
        return "";
    }
  }, [data, t]);

  const handleCommit = useCallback(() => {
    // Sanitization gate: an unparsed/out-of-range entry never reaches the engine.
    // `amount === null`, NOT `!amount` — 0 is a legal amount on every PayAmountChoice minting
    // site (all six hardcode `min: 0`).
    if (amount === null) return;
    dispatch({ type: "SubmitPayAmount", data: { amount } });
  }, [dispatch, amount]);

  if (!data || !canAct) return null;

  return (
    <AnimatePresence>
      <motion.div
        className="game-board-x pointer-events-none fixed bottom-0 z-40 flex justify-center pb-4"
        initial={{ y: 80, opacity: 0 }}
        animate={{ y: 0, opacity: 1 }}
        exit={{ y: 80, opacity: 0 }}
        transition={{ duration: 0.25 }}
      >
        <div className="pointer-events-auto min-w-[320px] max-w-[420px] rounded-xl bg-gray-900/95 p-4 shadow-2xl ring-1 ring-gray-700">
          <h3 className="mb-3 text-center text-sm font-semibold text-gray-300">
            {t(announcesX ? "mana.chooseXTitle" : "mana.chooseAmountTitle")}
            {sourceName && (
              <span className="ml-1 text-gray-400">&mdash; {sourceName}</span>
            )}
          </h3>

          <AmountInput
            raw={raw}
            onRawChange={setRaw}
            min={min}
            max={max}
            onSubmit={handleCommit}
            labels={{
              input: t(announcesX ? "mana.chooseXInputAria" : "mana.chooseAmountAria"),
              decrease: t(announcesX ? "mana.decreaseX" : "mana.decreaseAmount"),
              increase: t(announcesX ? "mana.increaseX" : "mana.increaseAmount"),
            }}
          />

          <div className="flex justify-center gap-3">
            <button
              onClick={handleCommit}
              disabled={amount === null}
              className={gameButtonClass({
                tone: "emerald",
                size: "md",
                disabled: amount === null,
              })}
            >
              {/* No valid amount ⇒ name the action without a value. `amount ?? min` here would
                  label the button with a value the player did not type. */}
              {amount === null
                ? t("mana.confirmAmount")
                : announcesX
                  ? t("mana.confirmX", { value: amount })
                  : t("mana.payAmount", {
                      value: amount,
                      resource: resourceLabel,
                    })}
            </button>
            {/* Withdrawing a turn-face-up announcement returns to priority with no
                SpellCastCancelled event (engine.rs CancelCast arm), so there is no
                return flight to animate: use the store's direct dispatch. */}
            {turnFaceUp && (
              <button
                onClick={() => dispatch({ type: "CancelCast" })}
                className="rounded-lg bg-gray-700 px-4 py-1.5 text-sm font-semibold text-gray-200 transition hover:bg-gray-600"
              >
                {t("common:actions.cancel")}
              </button>
            )}
          </div>
        </div>
      </motion.div>
    </AnimatePresence>
  );
}
