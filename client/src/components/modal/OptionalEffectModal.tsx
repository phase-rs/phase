import { useEffect, useState } from "react";
import { useTranslation } from "react-i18next";

import type { ChoiceOutcomeLabel, ChoicePresentation, GameAction, GameState, PlayerRef, WaitingFor } from "../../adapter/types.ts";
import { SHORT_LANDSCAPE_QUERY } from "../../constants/ui.ts";
import { useMediaQuery } from "../../hooks/useMediaQuery.ts";
import { getPlayerDisplayName } from "../../stores/multiplayerStore.ts";
import { renderDescription } from "../../utils/description.ts";
import { ChoiceModal } from "./ChoiceModal.tsx";

type OptionalEffectWaitingFor = Extract<
  WaitingFor,
  { type: "OptionalEffectChoice" | "OpponentMayChoice" }
>;

interface OptionalEffectModalProps {
  waitingFor: OptionalEffectWaitingFor;
  presentation?: ChoicePresentation;
  promptIdentity?: string;
  objects?: GameState["objects"];
  dispatch: (action: GameAction) => void | Promise<void>;
}

export function OptionalEffectModalContent(props: OptionalEffectModalProps) {
  const occurrence = props.presentation?.interaction_id ?? props.promptIdentity;
  return <OptionalEffectPrompt key={occurrence} {...props} />;
}

function OptionalEffectPrompt({
  presentation,
  promptIdentity,
  waitingFor,
  objects,
  dispatch,
}: OptionalEffectModalProps) {
  const { t } = useTranslation("game");
  const isShortLandscape = useMediaQuery(SHORT_LANDSCAPE_QUERY);
  const [remember, setRemember] = useState(false);
  const [sameCard, setSameCard] = useState(false);

  // Legacy prompts have no occurrence ID. A single source can fire several
  // different triggers, so start each new waitingFor with both boxes clear.
  const legacyPrompt = (presentation?.interaction_id ?? promptIdentity) == null ? waitingFor : undefined;
  useEffect(() => {
    setRemember(false);
    setSameCard(false);
  }, [legacyPrompt]);

  const sourceId = presentation ? presentation.source?.object_id : waitingFor.data.source_id;
  const sourceObj = sourceId == null ? undefined : objects?.[sourceId];
  // Use the source name recorded by the engine. The copied dies trigger is
  // detected using the source's characteristics before it left the battlefield
  // (CR 603.10a). The recorded name survives the card returning to its printed name.
  const sourceName =
    presentation?.source?.name ??
    waitingFor.data.source_display_name ??
    sourceObj?.name ??
    t("optionalEffect.sourceFallback");
  const decisionSubjectObj =
    waitingFor.data.decision_subject_id == null
      ? undefined
      : objects?.[waitingFor.data.decision_subject_id];
  const previewObj = decisionSubjectObj ?? sourceObj;
  const question = presentation?.question;
  const rawDescription = question
    ? question.type === "Generic" ? question.description : undefined
    : waitingFor.data.description;
  const seat = (id: number) => getPlayerDisplayName(id, undefined, "seat");
  const questionText = (() => {
    switch (question?.type) {
      case "ShuffleLibrary":
        return question.library.type === "You"
          ? t("choicePrompt.shuffleQuestion")
          : t("choicePrompt.shufflePlayerQuestion", { player: seat(question.library.id) });
      case "DrawCards":
        return question.player.type === "You"
          ? t("choicePrompt.drawQuestion", { count: question.count })
          : t("choicePrompt.drawPlayerQuestion", { player: seat(question.player.id), count: question.count });
      case "Generic":
      case undefined:
        return t("optionalEffect.title", { name: sourceName });
    }
  })();
  const drawText = (player: PlayerRef, count: number) =>
    player.type === "You"
      ? t("choicePrompt.draw", { count })
      : t("choicePrompt.drawPlayer", { player: seat(player.id), count });
  const labelText = (label: ChoiceOutcomeLabel) => {
    switch (label.type) {
      case "KeepLibraryOrder": return t("choicePrompt.keepOrder");
      case "ShuffleLibrary":
        return label.library.type === "You"
          ? t("choicePrompt.shuffle")
          : t("choicePrompt.shufflePlayer", { player: seat(label.library.id) });
      case "AlwaysShuffleLibrary":
        return label.library.type === "You"
          ? t("choicePrompt.alwaysShuffle")
          : t("choicePrompt.alwaysShufflePlayer", { player: seat(label.library.id) });
      case "NeverShuffle": return t("choicePrompt.neverShuffle");
      case "DrawCards":
        return drawText(label.player, label.count);
      case "AlwaysDraw":
        return label.player.type === "You"
          ? t("choicePrompt.alwaysDraw", { count: label.count })
          : t("choicePrompt.alwaysDrawPlayer", { player: seat(label.player.id), count: label.count });
      case "DontDraw": return t("choicePrompt.dontDraw");
      case "NeverDraw": return t("choicePrompt.neverDraw");
      case "Accept": return t("optionalEffect.yes");
      case "Decline": return t("optionalEffect.no");
      case "AlwaysAccept": return t("choicePrompt.alwaysAccept");
      case "AlwaysDecline": return t("choicePrompt.alwaysDecline");
    }
  };
  const descriptionSourceName =
    presentation?.source?.name ?? waitingFor.data.source_display_name ?? sourceObj?.name ?? "this";
  const description = rawDescription
    ? renderDescription(rawDescription, descriptionSourceName)
    : undefined;
  const canRemember =
    waitingFor.type === "OptionalEffectChoice" && waitingFor.data.may_trigger_key != null;
  const sameCardAvailable =
    waitingFor.type === "OptionalEffectChoice" &&
    waitingFor.data.same_card_may_trigger_choice_available === true;
  // On a phone on its side the stacked prompt is taller than the screen
  // (#11006), so it puts the card beside the actions, and each remember row
  // grows to a full tap target.
  const rememberRowClass = isShortLandscape
    ? "flex min-h-11 items-center gap-2"
    : "flex items-center gap-2";

  return (
    <ChoiceModal
      title={questionText}
      header={presentation && {
        sourceName: presentation.source?.name,
        steps: [
          ...presentation.trigger_events.map(({ label }) => ({ label, state: "done" as const })),
          ...(presentation.done_steps ?? []).map(({ library, count }) => ({
            label: library.type === "You"
              ? t("choicePrompt.step.lookAtTop", { count })
              : t("choicePrompt.step.lookAtTopPlayer", { player: seat(library.id), count }),
            state: "done" as const,
          })),
          { label: questionText, state: "current" },
          ...(presentation.later_steps ?? []).map(({ player, count }) => ({
            label: drawText(player, count),
            state: "later" as const,
          })),
        ],
      }}
      defaultOptionId={presentation?.default_answer?.type}
      trapFocus={presentation?.default_answer != null}
      subtitle={description}
      previewCardName={previewObj?.name}
      previewObjectId={previewObj?.id}
      layout={isShortLandscape ? "columns" : "stacked"}
      options={presentation?.outcomes.map(({ answer, label, remembered_label, tone }) => ({
        id: answer.type,
        label: labelText(remember && remembered_label ? remembered_label : label),
        tone,
      })) ?? [
        { id: "Accept", label: t("optionalEffect.yes") },
        { id: "Decline", label: t("optionalEffect.no") },
      ]}
      onChoose={(id) => {
        const accept = id === "Accept";
        if (remember && canRemember) {
          dispatch({
            type: "DecideOptionalEffectAndRemember",
            data: {
              choice: { type: accept ? "Accept" : "Decline" },
              scope: { type: sameCardAvailable && sameCard ? "SameCard" : "ExactInstance" },
            },
          });
          return;
        }
        dispatch({ type: "DecideOptionalEffect", data: { accept } });
      }}
      footer={
        canRemember ? (
          <div className="space-y-2 rounded-[10px] border border-white/8 bg-black/20 px-3 py-2 text-sm text-slate-200">
            <label className={rememberRowClass}>
              <input
                type="checkbox"
                checked={remember}
                onChange={(event) => {
                  setRemember(event.currentTarget.checked);
                  if (!event.currentTarget.checked) setSameCard(false);
                }}
                className="h-4 w-4 accent-cyan-400"
              />
              <span>{t("optionalEffect.dontAskAgain")}</span>
            </label>
            {sameCardAvailable && (
              <label className={rememberRowClass}>
                <input
                  type="checkbox"
                  checked={sameCard}
                  onChange={(event) => {
                    setSameCard(event.currentTarget.checked);
                    if (event.currentTarget.checked) setRemember(true);
                  }}
                  className="h-4 w-4 accent-cyan-400"
                />
                <span>{t("optionalEffect.dontAskAgainForSameCard")}</span>
              </label>
            )}
          </div>
        ) : undefined
      }
    />
  );
}
