import { useTranslation } from "react-i18next";

import type { GameAction, WaitingFor } from "../../adapter/types.ts";
import { useGameDispatch } from "../../hooks/useGameDispatch.ts";
import { useCanActForWaitingState } from "../../hooks/usePlayerId.ts";
import { useGameStore } from "../../stores/gameStore.ts";
import { getPlayerDisplayName } from "../../stores/multiplayerStore.ts";
import { PriorQualityChoices } from "./PriorQualityChoices.tsx";
import { PriorZoneChoices } from "./PriorZoneChoices.tsx";
import { ChoiceModal } from "./ChoiceModal.tsx";

type ZoneOpponentChooserWaitingFor = Extract<
  WaitingFor,
  { type: "ChooseFromZoneOpponentChooser" }
>;

interface ZoneOpponentChooserModalContentProps {
  waitingFor: ZoneOpponentChooserWaitingFor;
  dispatch: (action: GameAction) => void | Promise<void>;
}

/**
 * CR 608.2d: "An opponent chooses …" from a zone in a multiplayer game — the
 * controller decides which opponent makes the choice before the zone choice
 * itself is presented to that opponent (Plargg and Nassari's release notes:
 * "you choose which opponent gets to choose one of the exiled nonland cards").
 *
 * With purpose `PerPlayerChoiceOrder`, a single chooser may order the pools
 * they will select from (CR 101.4c), or a team representative may order
 * teammates’ individual choices (CR 805.6).
 *
 * CR 800.4g: with purpose `SubstituteChooser` or `SubstituteArranger`, the
 * player who would make a pending pick or arrange a batch of cards has left
 * the game, and this player elects who does it.
 *
 * Candidates render in the ENGINE-SUPPLIED order: candidate ordering is game
 * ordering and belongs to the engine, so the client must not re-sort it.
 */
export function ZoneOpponentChooserModalContent({
  waitingFor,
  dispatch,
}: ZoneOpponentChooserModalContentProps) {
  const { t } = useTranslation("game");
  const { candidates, player, purpose, prior_quality_choices, prior_choices } = waitingFor.data;
  const [title, subtitle] =
    purpose === "PerPlayerChoiceOrder"
      ? [
          t("zoneOpponentChooser.orderTitle", "Choose Next Player"),
          t(
            "zoneOpponentChooser.orderSubtitle",
            "Choose whose selection comes next.",
          ),
        ]
      : purpose === "SubstituteChooser" || purpose === "SubstituteArranger"
        ? [
            t("zoneOpponentChooser.substituteTitle", "Choose Player"),
            t(
              "zoneOpponentChooser.substituteSubtitle",
              "Choose who makes this choice.",
            ),
          ]
        : [
            t("zoneOpponentChooser.title", "Choose Opponent"),
            t(
              "zoneOpponentChooser.subtitle",
              "Choose which opponent makes the choice.",
            ),
          ];

  return (
    <ChoiceModal
      title={title}
      subtitle={subtitle}
      footer={(!!prior_quality_choices?.length || !!prior_choices?.length) && (
        <>
          <PriorQualityChoices choices={prior_quality_choices} />
          <PriorZoneChoices choices={prior_choices} />
        </>
      )}
      options={candidates.map((candidate) => ({
        id: String(candidate),
        label: getPlayerDisplayName(candidate, player, purpose === "PerPlayerChoiceOrder" ? "seat" : "opponent"),
      }))}
      onChoose={(id) => {
        dispatch({
          type: "ChooseZoneOpponentChooser",
          data: { opponent: Number(id) },
        });
      }}
    />
  );
}

export function ZoneOpponentChooserModal() {
  const canActForWaitingState = useCanActForWaitingState();
  const dispatch = useGameDispatch();
  const waitingFor = useGameStore((s) => s.waitingFor);

  if (waitingFor?.type !== "ChooseFromZoneOpponentChooser") return null;
  if (!canActForWaitingState) return null;

  return (
    <ZoneOpponentChooserModalContent
      waitingFor={waitingFor}
      dispatch={dispatch}
    />
  );
}
