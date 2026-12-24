import { useTranslation } from "react-i18next";

import type { GameAction, WaitingFor } from "../../adapter/types.ts";
import { useGameDispatch } from "../../hooks/useGameDispatch.ts";
import { useCanActForWaitingState } from "../../hooks/usePlayerId.ts";
import { useGameStore } from "../../stores/gameStore.ts";
import { getOpponentDisplayName } from "../../stores/multiplayerStore.ts";
import { ChoiceModal } from "./ChoiceModal.tsx";

type DrawStepOrderWaitingFor = Extract<
  WaitingFor,
  { type: "ChooseDrawStepOrder" }
>;

interface DrawStepOrderModalContentProps {
  waitingFor: DrawStepOrderWaitingFor;
  dispatch: (action: GameAction) => void | Promise<void>;
}

/**
 * CR 121.2d + CR 805.6a: Under the shared team turns option, a team with two
 * or more living players drawing in the draw step chooses the order in which
 * its players draw.
 */
export function DrawStepOrderModalContent({
  waitingFor,
  dispatch,
}: DrawStepOrderModalContentProps) {
  const { t } = useTranslation("game");
  const { candidates, player } = waitingFor.data;

  return (
    <ChoiceModal
      title={t("drawStepOrder.title")}
      subtitle={t("drawStepOrder.subtitle")}
      options={candidates.map((seat) => ({
        id: String(seat),
        label:
          seat === player
            ? t("player.you", "You")
            : getOpponentDisplayName(seat),
      }))}
      onChoose={(id) => {
        dispatch({
          type: "ChooseDrawStepPlayer",
          data: { player: Number(id) },
        });
      }}
    />
  );
}

export function DrawStepOrderModal() {
  const canActForWaitingState = useCanActForWaitingState();
  const dispatch = useGameDispatch();
  const waitingFor = useGameStore((s) => s.waitingFor);

  if (waitingFor?.type !== "ChooseDrawStepOrder") return null;
  if (!canActForWaitingState) return null;

  return (
    <DrawStepOrderModalContent waitingFor={waitingFor} dispatch={dispatch} />
  );
}
