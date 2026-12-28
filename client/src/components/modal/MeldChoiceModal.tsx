import { useTranslation } from "react-i18next";

import type { AttackTarget } from "../../adapter/types.ts";
import { useGameDispatch } from "../../hooks/useGameDispatch.ts";
import { useCanActForWaitingState, usePlayerId } from "../../hooks/usePlayerId.ts";
import { useGameStore } from "../../stores/gameStore.ts";
import { useSeatNames } from "../../hooks/useSeatNames.ts";
import { ChoiceModal } from "./ChoiceModal.tsx";

export function MeldChoiceModal() {
  const { t } = useTranslation("game");
  const viewer = usePlayerId();
  const seatLabel = useSeatNames(viewer);
  const dispatch = useGameDispatch();
  const waitingFor = useGameStore((s) => s.waitingFor);
  const canActForWaitingState = useCanActForWaitingState();
  const objects = useGameStore((s) => s.gameState?.objects);

  if (!canActForWaitingState) return null;

  if (waitingFor?.type === "MeldPairChoice") {
    const choices = waitingFor.data.choices;
    return (
      <ChoiceModal
        title={t("gamePage.meld.choosePair")}
        options={choices.map((choice, index) => ({
          id: String(index),
          label: `${objects?.[choice.source_id]?.name ?? choice.expected_source} + ${objects?.[choice.partner_id]?.name ?? choice.expected_partner}`,
          description: t("gamePage.meld.into", { result: choice.result }),
        }))}
        onChoose={(id) => {
          const choice = choices[Number.parseInt(id, 10)];
          if (!choice) return;
          dispatch({
            type: "ChooseMeldPair",
            data: { source_id: choice.source_id, partner_id: choice.partner_id },
          });
        }}
      />
    );
  }

  // CR 508.4 + CR 508.7: attack-entry target choices keep the dialog.
  // `EntryBlockingAttackerChoice` (CR 509.4) is intentionally absent here because
  // the player picks the attacker on the board via TargetingOverlay.
  if (
    waitingFor?.type === "MeldAttackTargetChoice" ||
    waitingFor?.type === "EntryAttackTargetChoice"
  ) {
    const targets = waitingFor.data.valid_targets;
    const name = waitingFor.type === "EntryAttackTargetChoice"
      ? objects?.[waitingFor.data.object_id]?.name
      : waitingFor.data.context.result;
    // A player can share a planeswalker's name (Lord Windgrace), so say what a permanent is.
    const permanentLabel = (target: AttackTarget) => target.type === "Player" ? ""
      : t(target.type === "Planeswalker" ? "attackTargetPicker.planeswalkerTarget" : "attackTargetPicker.battleTarget", {
          name: objects?.[target.data]?.name ?? t("gamePage.meld.permanent", { id: target.data }),
        });
    return (
      <ChoiceModal
        title={name
          ? t("gamePage.meld.chooseAttackTargetFor", { name })
          : t("gamePage.meld.chooseAttackTarget")}
        options={targets.map((target, index) => ({
          id: String(index),
          label: target.type === "Player"
            // A node, not a string, so a player's name is never read as mana symbols.
            ? <>{seatLabel(target.data, targets.map(permanentLabel))}</>
            : permanentLabel(target),
        }))}
        onChoose={(id) => {
          const target = targets[Number.parseInt(id, 10)];
          if (!target) return;
          dispatch({ type: "ChooseEntryAttackTarget", data: { target } });
        }}
      />
    );
  }

  return null;
}
