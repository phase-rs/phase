import { useEffect, useLayoutEffect, useRef, useState } from "react";
import { useTranslation } from "react-i18next";

import type { AutoMayChoice, ChoiceOutcomeLabel, ChoicePresentation, GameAction, GameState, PaymentConsequence, PlayerId, PlayerRef, WaitingFor } from "../../adapter/types.ts";
import { SHORT_LANDSCAPE_QUERY } from "../../constants/ui.ts";
import { useMediaQuery } from "../../hooks/useMediaQuery.ts";
import { useTriggerContext } from "../../hooks/useTriggerContext.ts";
import { getPlayerDisplayName } from "../../stores/multiplayerStore.ts";
import { useLocalizedCardContent } from "../../hooks/useLocalizedCardContent.ts";
import { CardTextReference } from "../card/CardTextReference.tsx";
import { RichLabel } from "../mana/RichLabel.tsx";
import { isDisplayableManaCost, manaCostToShards } from "../../viewmodel/costLabel.ts";
import { isTriggerContextDisplay } from "../../viewmodel/triggerContext.ts";
import { promptOccurrence } from "../../viewmodel/promptOccurrence.ts";
import { fields, text, validId, validPlayer, validPlayerId } from "./choiceFields.ts";
import { fill, slots } from "./choiceSlots.tsx";
import { ChoiceModal } from "./ChoiceModal.tsx";

function RulesPreview({ name, text }: {
  name: string;
  text: NonNullable<ChoicePresentation["rules_text"]>;
}) {
  const { t } = useTranslation("game");
  const localized = useLocalizedCardContent(name);
  const panel = useRef<HTMLDivElement>(null);
  const clause = useRef<HTMLElement>(null);
  useLayoutEffect(() => {
    // Scroll only the rules panel. Keep the dialog and its focused action in place.
    const box = panel.current;
    const mark = clause.current;
    if (box && mark) {
      box.scrollTop = mark.offsetTop - Math.max(0, (box.clientHeight - mark.offsetHeight) / 2);
    }
  }, [text.before, text.highlighted, text.after]);
  return (
    <div ref={panel} className="relative max-h-[38dvh] overflow-y-auto rounded-lg border border-white/10 bg-black/30 p-3 text-left">
      <p lang="en" className="whitespace-pre-wrap break-words text-sm leading-relaxed text-slate-200">
        <RichLabel text={text.before} />
        {text.highlighted && (
          <mark ref={clause} className="rounded bg-amber-300 px-0.5 font-semibold text-slate-950">
            <RichLabel text={text.highlighted} />
          </mark>
        )}
        <RichLabel text={text.after} />
      </p>
      {localized?.oracle_text && (
        <details className="mt-2">
          <summary className="cursor-pointer text-sm text-cyan-200">{t("cardTextReference.disclosure")}</summary>
          <CardTextReference text={localized.oracle_text} />
        </details>
      )}
    </div>
  );
}

type OptionalEffectWaitingFor = Extract<
  WaitingFor,
  { type: "OptionalEffectChoice" | "OpponentMayChoice" }
>;

interface OptionalEffectModalProps {
  waitingFor: OptionalEffectWaitingFor;
  presentation?: ChoicePresentation;
  promptIdentity?: string;
  submitter?: PlayerId;
  objects?: GameState["objects"];
  dispatch: (action: GameAction) => void | Promise<void>;
}

function validConsequence(value: PaymentConsequence | null, payer: PlayerRef, source: ChoicePresentation["source"]) {
  if (value === null) return true;
  if (!fields(value, "answer", "instruction") || !fields(value.answer, "type")) return false;
  const { answer, instruction } = value;
  const positive = (n: number) => Number.isSafeInteger(n) && n > 0 && n <= 2147483647;
  if (instruction?.type === "CreateToken") {
    return answer.type === "Decline" && fields(instruction, "type", "player", "count", "kind")
      && instruction.kind === "Treasure" && validPlayer(instruction.player) && positive(instruction.count);
  }
  if (answer.type !== "Accept") return false;
  switch (instruction?.type) {
    case "Draw":
    case "GainLife": {
      const { player } = instruction;
      return validPlayer(player) && player.type === payer.type
        && (player.type === "You" || (payer.type === "Player" && player.id === payer.id))
        && (instruction.type === "Draw"
          ? fields(instruction, "type", "player", "count") && positive(instruction.count)
          : fields(instruction, "type", "player", "amount") && positive(instruction.amount));
    }
    case "UntapSource":
    case "TransformSource":
      return fields(instruction, "type") && source?.object_id != null;
    default: return false;
  }
}

type Cast = Extract<ChoicePresentation["question"], { type: "CastWithoutPaying" }>;
type Move = Extract<ChoicePresentation["question"], { type: "MoveCard" }>;
type Search = Extract<ChoicePresentation["question"], { type: "SearchLibrary" }>;

function samePlayer(a: PlayerRef, b: PlayerRef) {
  return a.type === "You" ? b.type === "You" : b.type === "Player" && a.id === b.id;
}

function isAsked(ref: PlayerRef, player: PlayerId, submitter: PlayerId | undefined) {
  return validPlayerId(submitter) && (player === submitter
    ? ref.type === "You" : ref.type === "Player" && ref.id === player);
}

function validCast(
  question: Cast,
  data: Extract<OptionalEffectWaitingFor, { type: "OptionalEffectChoice" }>["data"],
  { objects, submitter, presentation }: OptionalEffectModalProps,
) {
  const { card } = question;
  const source = presentation?.source;
  const preview = objects?.[data.source_id];
  return fields(question, "type", "card") && fields(card, "object_id", "name")
    && validPlayerId(submitter) && source?.object_id != null && card.object_id === data.decision_subject_id
    && card.object_id === source.object_id && card.name === source.name
    && (objects === undefined || (preview?.id === card.object_id && preview.name === card.name))
    && (data.description == null || typeof data.description === "string")
    && (data.may_trigger_key == null || (data.may_trigger_key.player === data.player
      && data.may_trigger_key.source_id === data.source_id));
}

function validMove(question: Move, { waitingFor: { data }, objects, submitter }: OptionalEffectModalProps) {
  const { card, from, to } = question;
  if (!fields(question, "type", "card", "from", "to") || !fields(card, "object_id", "name")
    || !text(card.name) || !validId(card.object_id) || card.object_id !== data.decision_subject_id
    || !text(data.description) || !validId(data.source_id)
    || !fields(from, "type", "player") || from.type !== "Graveyard" || !validPlayer(from.player)) return false;
  if (from.player.type === "Player" && from.player.id === submitter) return false;
  const preview = objects?.[card.object_id];
  if (preview !== undefined && (preview?.id !== card.object_id || preview.name !== card.name)) return false;
  if (to?.type === "Hand") {
    return fields(to, "type", "player") && validPlayer(to.player) && samePlayer(to.player, from.player)
      && isAsked(to.player, data.player, submitter);
  }
  return to?.type === "Battlefield" && fields(to, "type", "controller") && validPlayer(to.controller)
    && isAsked(to.controller, data.player, submitter);
}

function validSearch(question: Search, { waitingFor: { data }, submitter }: OptionalEffectModalProps) {
  const { library, find } = question;
  return fields(question, "type", "library", "find") && validPlayer(library)
    && (find === null || (fields(find, "type") && find.type === "BasicLand"))
    && validId(data.source_id) && data.decision_subject_id == null && text(data.description)
    && isAsked(library, data.player, submitter);
}

type ValidatedPrompt = OptionalEffectModalProps & { fallbackSource?: ChoicePresentation["source"] };

// A save from before the wait recorded its source's name still has the filtered source.
function waitSourceName({ waitingFor: { data }, objects }: OptionalEffectModalProps) {
  const object = objects?.[data.source_id];
  return data.source_display_name ?? (object?.id === data.source_id ? object.name : undefined);
}

// Treat the entire projection as one unit, including its preview and
// step list. The filtered wait remains authoritative for legacy dispatch.
function validateOptionalPrompt(props: OptionalEffectModalProps): ValidatedPrompt {
  const { presentation: view, waitingFor: wait } = props;
  if (!view) return props;
  const { question, outcomes, source, interaction_id: id } = view;
  const authorized = fields(source, "name", "object_id") && source && text(source.name)
    && (source.object_id === null || (validId(source.object_id) && source.object_id === wait.data.source_id))
    && source.name === waitSourceName(props) ? source : null;
  if (question?.type !== "PayResolutionMana"
    && ["DrawCards", "ShuffleLibrary", "Generic"].includes(question?.type)
    && Array.isArray(outcomes) && !outcomes.some(o =>
      [o?.label, o?.remembered_label].some(label =>
        label && ["ResolutionPayment", "CastWithoutPaying", "MoveCard", "SearchLibrary", "DontSearch"].includes(label.type)))) {
    return source === authorized ? props : { ...props, presentation: { ...view, source: null } };
  }

  const occurrence = promptOccurrence(id);
  const keyed = wait.type === "OptionalEffectChoice" && wait.data.may_trigger_key != null;
  if (wait.type === "OptionalEffectChoice" && (question?.type === "PayResolutionMana" || question?.type === "MoveCard"
    || question?.type === "CastWithoutPaying" || question?.type === "SearchLibrary")
    && fields(view, "question", "source", "trigger_events", "done_steps", "later_steps", "outcomes", "default_answer",
      ...(id === undefined ? [] : ["interaction_id"]))
    && (id === undefined || occurrence !== undefined) && source === authorized
    && validPlayerId(wait.data.player)
    && (!keyed || validPlayerId(wait.data.may_trigger_key?.player))
    && (question.type === "SearchLibrary"
      ? (source !== null || !wait.data.source_display_name)
        && (wait.data.may_trigger_key == null || (wait.data.may_trigger_key.player === wait.data.player
          && wait.data.may_trigger_key.source_id === wait.data.source_id))
        && validSearch(question, props)
      : question.type === "CastWithoutPaying" ? validCast(question, wait.data, props)
      : question.type === "MoveCard"
        ? (source !== null || !wait.data.source_display_name) && validMove(question, props)
        : fields(question, "type", "payer", "cost", "description", "consequence")
        && text(question.description) && question.description === wait.data.description
        && validPlayer(question.payer) && (question.payer.type === "You" || question.payer.id === wait.data.player)
        && validConsequence(question.consequence, question.payer, authorized)
        && fields(question.cost, "type", "generic", "shards") && isDisplayableManaCost(question.cost)
        && !question.cost.shards.includes("X"))
    && Array.isArray(view.trigger_events) && view.trigger_events.every(isTriggerContextDisplay)
    && Array.isArray(view.done_steps) && !view.done_steps.length
    && Array.isArray(view.later_steps) && !view.later_steps.length && view.default_answer === null
    && Array.isArray(outcomes) && outcomes.length === 2
    && (["Accept", "Decline"] as const).every((answer, index) => {
      const row = outcomes[index];
      return fields(row, "answer", "label", "remembered_label", "tone") && row.tone === "neutral"
        && fields(row.answer, "type") && row.answer?.type === answer
        && (question.type === "SearchLibrary"
          ? answer === "Accept"
            ? fields(row.label, "type", "library") && row.label.type === "SearchLibrary"
              && validPlayer(row.label.library) && samePlayer(row.label.library, question.library)
            : fields(row.label, "type") && row.label.type === "DontSearch"
          : fields(row.label, "type", "answer") && row.label?.type === (question.type === "PayResolutionMana" ? "ResolutionPayment" : question.type)
            && fields(row.label.answer, "type") && row.label.answer?.type === answer)
        && (keyed ? fields(row.remembered_label, "type") && row.remembered_label?.type === `Always${answer}`
          : row.remembered_label === null);
    })) return props;

  return { ...props, presentation: undefined, promptIdentity: occurrence ?? props.promptIdentity, fallbackSource: authorized };
}

export function OptionalEffectModalContent(input: OptionalEffectModalProps) {
  const props = validateOptionalPrompt(input);
  const occurrence = props.presentation?.interaction_id ?? props.promptIdentity;
  return <OptionalEffectPrompt key={occurrence} {...props} />;
}

function OptionalEffectPrompt({
  presentation,
  fallbackSource,
  promptIdentity,
  waitingFor,
  objects,
  dispatch,
}: ValidatedPrompt) {
  const { t } = useTranslation("game");
  const { contextLabels } = useTriggerContext(t);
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

  const source = presentation ? presentation.source : fallbackSource;
  const sourceId = source === undefined ? waitingFor.data.source_id : source?.object_id;
  const sourceObj = sourceId == null ? undefined : objects?.[sourceId];
  // Use the source name recorded by the engine. The copied dies trigger is
  // detected using the source's characteristics before it left the battlefield
  // (CR 603.10a). The recorded name survives the card returning to its printed name.
  const trustedName = source?.name ?? waitingFor.data.source_display_name ?? sourceObj?.name;
  const sourceName = trustedName ?? t("optionalEffect.sourceFallback");
  const decisionSubjectObj =
    waitingFor.data.decision_subject_id == null
      ? undefined
      : objects?.[waitingFor.data.decision_subject_id];
  const previewObj = presentation?.rules_text || decisionSubjectObj?.id !== waitingFor.data.decision_subject_id
    ? sourceObj : decisionSubjectObj ?? sourceObj;
  const question = presentation?.question;
  const previewCard = question?.type === "MoveCard" || question?.type === "CastWithoutPaying" ? question.card : undefined;
  const rawDescription = question?.type === "Generic" || question?.type === "PayResolutionMana"
    ? question.description
    : !question || previewCard || question.type === "SearchLibrary" ? waitingFor.data.description : undefined;
  const seat = (id: number) => getPlayerDisplayName(id, undefined, "seat");
  const cost = question?.type === "PayResolutionMana"
    ? manaCostToShards(question.cost).map(shard => `{${shard}}`).join("") || "{0}" : "";
  const paymentText = (form: "question" | "answer", size: "md" | "sm" | "xs") => {
    if (question?.type !== "PayResolutionMana") return "";
    const { consequence, payer } = question;
    const instruction = consequence?.answer.type === "Accept" ? consequence.instruction : null;
    const suffix = `${payer.type === "You" ? "" : "Player"}${form === "question" ? "Question" : ""}` as const;
    const sentence = (() => {
      switch (instruction?.type) {
        case "Draw": return t(`choicePrompt.payDraw${suffix}`, { ...slots, count: instruction.count });
        case "GainLife": return t(`choicePrompt.payGain${suffix}`, { ...slots, count: instruction.amount });
        case "UntapSource": return t(`choicePrompt.payUntap${suffix}`, { ...slots, source: slots.card });
        case "TransformSource": return t(`choicePrompt.payTransform${suffix}`, { ...slots, source: slots.card });
        default: return t(`choicePrompt.pay${suffix}`, slots);
      }
    })();
    return fill(sentence, payer.type === "Player" ? seat(payer.id) : "", <RichLabel text={cost} size={size} />, sourceName);
  };
  const moveText = (move: Move, form: "Question" | "Accept" | "Decline") => {
    const { card, from: { player }, to } = move;
    const sentence = (key: "leave" | "leavePlayer" | "put" | "putYouQuestion" | "putPlayerQuestion"
      | `${"hand" | "field"}${"" | "Player"}${"" | "Question"}`, who: PlayerRef) =>
      fill(t(`choicePrompt.move.${key}`, slots), who.type === "Player" ? seat(who.id) : "", undefined, card.name);
    if (form === "Decline") return sentence(player.type === "You" ? "leave" : "leavePlayer", player);
    const suffix = form === "Question" ? "Question" : "";
    if (to.type === "Hand") return sentence(`hand${player.type === "You" ? "" : "Player"}${suffix}`, player);
    if (samePlayer(player, to.controller)) {
      return sentence(`field${player.type === "You" ? "" : "Player"}${suffix}`, player);
    }
    return sentence(form === "Accept" ? "put" : to.controller.type === "You" ? "putYouQuestion" : "putPlayerQuestion", to.controller);
  };
  const questionText = (size: "md" | "xs") => {
    switch (question?.type) {
      case "CastWithoutPaying": return fill(t("choicePrompt.castQuestion", slots), "", undefined, question.card.name);
      case "MoveCard": return moveText(question, "Question");
      case "PayResolutionMana": return paymentText("question", size);
      case "SearchLibrary": {
        const key = question.find ? "searchBasic" : "search";
        return question.library.type === "You"
          ? t(`choicePrompt.${key}Question`)
          : fill(t(`choicePrompt.${key}PlayerQuestion`, slots), seat(question.library.id));
      }
      case "ShuffleLibrary":
        return question.library.type === "You"
          ? t("choicePrompt.shuffleQuestion")
          : fill(t("choicePrompt.shufflePlayerQuestion", slots), seat(question.library.id));
      case "DrawCards":
        return question.player.type === "You"
          ? t("choicePrompt.drawQuestion", { count: question.count })
          : fill(t("choicePrompt.drawPlayerQuestion", { ...slots, count: question.count }), seat(question.player.id));
      case "ChooseCastingCost":
      case "PayKeywordCost":
      case "PayKicker":
      case "PayLifeForEntry":
      case "DiscardLandForEntry":
      case "Generic":
      case undefined:
        return fill(t("optionalEffect.title", { name: slots.card }), "", undefined, sourceName);
    }
  };
  const drawText = (player: PlayerRef, count: number) =>
    player.type === "You"
      ? t("choicePrompt.draw", { count })
      : fill(t("choicePrompt.drawPlayer", { ...slots, count }), seat(player.id));
  const labelText = (label: ChoiceOutcomeLabel, answer: AutoMayChoice) => {
    switch (label.type) {
      case "CastWithoutPaying": return question?.type === "CastWithoutPaying"
        && fill(t(label.answer.type === "Accept" ? "choicePrompt.cast" : "choicePrompt.leaveExiled", slots), "", undefined, question.card.name);
      case "MoveCard": return question?.type === "MoveCard" && moveText(question, label.answer.type);
      case "ResolutionPayment": {
        if (label.answer.type === "Accept") return paymentText("answer", "sm");
        if (question?.type !== "PayResolutionMana") return t("optionalEffect.no");
        const { consequence, payer } = question;
        if (consequence?.answer.type === "Decline" && consequence.instruction.type === "CreateToken") {
          const { player, count } = consequence.instruction;
          return player.type === "You" ? t("choicePrompt.createTreasure", { count })
            : fill(t("choicePrompt.letCreateTreasure", { ...slots, count }), seat(player.id));
        }
        return payer.type === "Player" ? fill(t("choicePrompt.declinePlayer", slots), seat(payer.id)) : t("choicePrompt.dontPay");
      }
      case "SearchLibrary":
        return label.library.type === "You"
          ? t("choicePrompt.search")
          : fill(t("choicePrompt.searchPlayer", slots), seat(label.library.id));
      case "DontSearch": return t("choicePrompt.dontSearch");
      case "KeepLibraryOrder": return t("choicePrompt.keepOrder");
      case "ShuffleLibrary":
        return label.library.type === "You"
          ? t("choicePrompt.shuffle")
          : fill(t("choicePrompt.shufflePlayer", slots), seat(label.library.id));
      case "AlwaysShuffleLibrary":
        return label.library.type === "You"
          ? t("choicePrompt.alwaysShuffle")
          : fill(t("choicePrompt.alwaysShufflePlayer", slots), seat(label.library.id));
      case "NeverShuffle": return t("choicePrompt.neverShuffle");
      case "DrawCards":
        return drawText(label.player, label.count);
      case "AlwaysDraw":
        return label.player.type === "You"
          ? t("choicePrompt.alwaysDraw", { count: label.count })
          : fill(t("choicePrompt.alwaysDrawPlayer", { ...slots, count: label.count }), seat(label.player.id));
      case "DontDraw": return t("choicePrompt.dontDraw");
      case "NeverDraw": return t("choicePrompt.neverDraw");
      case "Kick":
      case "DeclineKicker":
      case "PayLifeForEntry":
      case "DiscardLandForEntry": return answer.type === "Accept" ? t("optionalEffect.yes") : t("optionalEffect.no");
      case "Accept": return t("optionalEffect.yes");
      case "Decline": return t("optionalEffect.no");
      case "AlwaysAccept": return t("choicePrompt.alwaysAccept");
      case "AlwaysDecline": return t("choicePrompt.alwaysDecline");
    }
  };
  const descriptionSourceName = trustedName ?? "this";
  const description = text(rawDescription) ? rawDescription.split("~").map((part, index) => (
    <span key={index}>{index > 0 && <bdi>{descriptionSourceName}</bdi>}<RichLabel text={part} size="xs" /></span>
  )) : undefined;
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
      title={questionText("md")}
      header={presentation && {
        sourceName: presentation.source?.name,
        steps: [
          ...contextLabels(presentation.trigger_events).map((label) => ({ label, state: "done" as const })),
          ...(presentation.done_steps ?? []).map(({ library, count }) => ({
            label: library.type === "You"
              ? t("choicePrompt.step.lookAtTop", { count })
              : fill(t("choicePrompt.step.lookAtTopPlayer", { ...slots, count }), seat(library.id)),
            state: "done" as const,
          })),
          { label: questionText("xs"), state: "current" },
          ...(presentation.later_steps ?? []).map(({ player, count }) => ({
            label: drawText(player, count),
            state: "later" as const,
          })),
        ],
      }}
      defaultOptionId={presentation?.default_answer?.type}
      trapFocus={presentation?.default_answer != null}
      subtitle={description}
      previewContent={presentation?.rules_text && <RulesPreview name={sourceName} text={presentation.rules_text} />}
      previewCardName={previewCard?.name ?? previewObj?.name}
      previewObjectId={previewCard?.object_id ?? previewObj?.id}
      layout={isShortLandscape ? "columns" : "stacked"}
      options={presentation?.outcomes.map(({ answer, label, remembered_label, tone }) => ({
        id: answer.type,
        label: labelText(remember && remembered_label ? remembered_label : label, answer),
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
