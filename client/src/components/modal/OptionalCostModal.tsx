import type { TFunction } from "i18next";
import { useTranslation } from "react-i18next";

import type { AutoMayChoice, CastingCostOperand, ChoicePresentation, GameAction, KickerFamily, ManaCost, WaitingFor } from "../../adapter/types.ts";
import { additionalCostChoices, isDisplayableManaCost, manaCostToShards } from "../../viewmodel/costLabel.ts";
import { getPlayerDisplayName } from "../../stores/multiplayerStore.ts";
import { fields, text, validId, validPlayer, validPlayerId } from "./choiceFields.ts";
import { RichLabel } from "../mana/RichLabel.tsx";
import { fill, slots } from "./choiceSlots.tsx";
import { ChoiceModal } from "./ChoiceModal.tsx";

type OptionalCostWaitingFor = Extract<WaitingFor, { type: "OptionalCostChoice" }>;

interface OptionalCostModalProps {
  waitingFor: OptionalCostWaitingFor;
  presentation?: ChoicePresentation;
  opportunity?: string;
  dispatch: (action: GameAction) => void | Promise<void>;
}

function giftKindLabel(
  giftKind: OptionalCostWaitingFor["data"]["gift_kind"],
  t: TFunction<"game">,
): string {
  switch (giftKind?.type) {
    case "Treasure":
      return t("optionalCost.gift.kind.treasure");
    case "Food":
      return t("optionalCost.gift.kind.food");
    case "TappedFish":
      return t("optionalCost.gift.kind.tappedFish");
    case "Octopus":
      return t("optionalCost.gift.kind.octopus");
    // CR 702.174g: the chosen player takes an extra turn after this one.
    case "ExtraTurn":
      return t("optionalCost.gift.kind.extraTurn");
    default:
      return t("optionalCost.gift.kind.card");
  }
}

const declarationIndex = { Accept: 0, Decline: 1 } satisfies Record<AutoMayChoice["type"], number>;

function symbols(cost: ManaCost) {
  return manaCostToShards(cost).map((s) => `{${s}}`).join("") || "{0}";
}

function matchesCost(a: ManaCost, b: unknown) {
  return isDisplayableManaCost(a) && isDisplayableManaCost(b) && a.generic === b.generic
    && a.shards.length === b.shards.length && a.shards.every((s, i) => s !== "X" && s === b.shards[i]);
}

function validLife(amount: number) {
  return Number.isInteger(amount) && amount > 0 && amount <= 0x7fffffff;
}

const colors = ["White", "Blue", "Black", "Red", "Green"];

function validAlternative(a: CastingCostOperand | null) {
  if (a === null) return true;
  switch (a?.type) {
    case "WithoutPayingManaCost":
      return fields(a, "type");
    case "Mana":
      return fields(a, "type", "cost") && fields(a.cost, "type", "generic", "shards")
        && isDisplayableManaCost(a.cost) && !a.cost.shards.includes("X");
    case "Life":
    case "Energy":
    case "CollectEvidence":
      return fields(a, "type", "amount") && validLife(a.amount);
    case "ExileFromHand":
      return fields(a, "type", "color", "count", "life") && colors.includes(a.color)
        && (a.count === 1 || a.count === 2) && (a.life === null || validLife(a.life));
  }
  return false;
}

function castingOptions(
  { cost, pending_cast: pending, origin, gift_kind, times_kicked, player }: OptionalCostWaitingFor["data"],
  view: ChoicePresentation,
  opportunity: string | undefined,
  t: TFunction<"game">,
) {
  const { question, source, outcomes, interaction_id: id } = view;
  if (question?.type !== "ChooseCastingCost" || cost.type !== "Choice" || origin !== "Other"
    || gift_kind != null || times_kicked !== 0 || !pending
    || pending.activation_ability_index != null || pending.activation_cost != null
    || !Array.isArray(cost.data) || cost.data.length !== 2 || !text(cost.data[0]?.type) || cost.data[1]?.type !== "Mana"
    || !fields(view, "question", "source", "trigger_events", "done_steps", "later_steps", "outcomes", "default_answer",
      ...(id === undefined ? [] : ["interaction_id"]))
    || id !== opportunity
    || !source || !fields(source, "name", "object_id") || !text(source.name)
    || !validId(source.object_id) || !source.object_id || source.object_id !== pending.object_id
    || !fields(question, "type", "caster", "alternative", "otherwise") || !validPlayer(question.caster)
    || !validPlayerId(player) || (question.caster.type === "Player" && question.caster.id !== player)
    || !fields(question.otherwise, "type")
    || (question.otherwise.type !== "ManaCost" && question.otherwise.type !== "NextAlternative")
    || !validAlternative(question.alternative)
    || view.default_answer !== null || ![view.trigger_events, view.done_steps, view.later_steps]
      .every(rows => Array.isArray(rows) && rows.length === 0)
    || !Array.isArray(outcomes) || outcomes.length !== 2 || !(["Accept", "Decline"] as const).every((answer, i) => {
      const row = outcomes[i];
      return fields(row, "answer", "label", "remembered_label", "tone") && row.tone === "neutral"
        && row.remembered_label === null && fields(row.answer, "type") && row.answer.type === answer
        && fields(row.label, "type") && row.label.type === answer;
    })) return;

  const { caster, alternative: a } = question;
  const who = caster.type === "You" ? "you" : "player";
  const name = caster.type === "Player" ? getPlayerDisplayName(caster.id, undefined, "seat") : "";
  function accept() {
    if (a === null) return t("optionalCost.cast.other");
    switch (a.type) {
      case "WithoutPayingManaCost": return t("optionalCost.cast.waive");
      case "Mana": return fill(t("optionalCost.cast.base", slots), name, <RichLabel text={symbols(a.cost)} size="sm" />);
      case "Life": return t("optionalCost.cast.life", { count: a.amount });
      case "Energy": return t("optionalCost.cast.energy", { amount: a.amount });
      case "CollectEvidence": return t("optionalCost.cast.evidence", { amount: a.amount });
      case "ExileFromHand": {
        const cards = a.count === 1 ? "one" : "two";
        const color = t(`optionalCost.cast.color.${cards}.${a.color}`);
        return fill(a.life === null
          ? t(`optionalCost.cast.${who}.${cards}`, { ...slots, color })
          : t(`optionalCost.cast.${who}.${cards}Life`, { ...slots, color, count: a.life }), name);
      }
    }
  }
  return {
    title: fill(t(`optionalCost.cast.${who}.title`, { ...slots, spell: source.name }), name),
    options: [
      { id: "Accept", label: accept(), tone: outcomes[0].tone },
      { id: "Decline", label: question.otherwise.type === "ManaCost"
        ? t("optionalCost.cast.mana") : t("optionalCost.cast.decline"), tone: outcomes[1].tone },
    ],
  };
}

function matchesFamily(a: KickerFamily, b: KickerFamily) {
  switch (a?.type) {
    case "Single": return b?.type === "Single";
    case "Repeatable": return b?.type === "Repeatable" && a.declared === b.declared
      && Number.isInteger(a.declared) && a.declared >= 0
      && a.next_total === b.next_total && Number.isInteger(a.next_total) && a.next_total > 0;
    case "Independent": return b?.type === "Independent" && a.position === b.position
      && (a.position === "First" || a.position === "Second")
      && (a.retained === null ? b.retained === null : matchesCost(a.retained, b.retained));
  }
}

function damageAmount(value: unknown): number | undefined {
  if (!value || typeof value !== "object" || Array.isArray(value)
    || Object.keys(value).length !== 1 || !Object.hasOwn(value, "amount") || !("amount" in value)) return;
  const { amount } = value;
  if (typeof amount === "number" && Number.isInteger(amount) && amount > 0 && amount <= 0x7fffffff) return amount;
}

function keywordOptions(
  { cost, pending_cast, origin, gift_kind, times_kicked }: OptionalCostWaitingFor["data"],
  view: ChoicePresentation,
  opportunity: string | undefined,
  t: TFunction<"game">,
) {
  const { question, source, outcomes, interaction_id: id } = view;
  if (question?.type !== "PayKeywordCost" || cost.type !== "Optional"
    || !cost.data?.cost || "cost" in question
    || cost.data.printed_additional_cost_ordinal != null
    || gift_kind != null
    || (opportunity !== undefined && opportunity !== id)
    || (source != null && (typeof source.name !== "string" || !source.name.trim()))
    || (source?.object_id != null && (!Number.isSafeInteger(source.object_id)
      || source.object_id <= 0 || source.object_id !== pending_cast?.object_id))
    || view.default_answer != null || !Array.isArray(outcomes) || outcomes.length !== 2
    || outcomes[0]?.answer?.type === outcomes[1]?.answer?.type
    || !outcomes.every((row) => row?.tone === "neutral" && row.remembered_label == null
      && (row.answer?.type === "Accept" || row.answer?.type === "Decline")
      && row.label?.type === row.answer.type)) return;

  const { family } = question;
  function prompt(title: string, labels: Record<AutoMayChoice["type"], string>, description?: string) {
    return {
      title,
      options: outcomes.map(({ answer, tone }) => ({ id: answer.type, label: labels[answer.type], tone,
        description: answer.type === "Accept" ? description : undefined,
        separateDescription: answer.type === "Accept" && description !== undefined,
      })),
    };
  }
  switch (family?.type) {
    case "Once": {
      if (times_kicked !== 0 || (cost.data.repeatable !== undefined && cost.data.repeatable !== false)
        || "declared" in family || "next_total" in family || "keyword" in family) return;
      const operand = family.cost;
      if (operand?.type === "Casualty" || operand?.type === "Teamwork") {
        const { power } = operand;
        if (origin !== operand.type || !Number.isSafeInteger(power) || power <= 0 || power > 2147483647
          || Object.keys(question).length !== 2 || Object.keys(family).length !== 2
          || Object.keys(operand).length !== 2) return;
        if (operand.type === "Teamwork") return prompt(t("optionalCost.teamwork.question", { power }), {
          Accept: t("optionalCost.teamwork.pay", { power }), Decline: t("optionalCost.teamwork.without"),
        }, t("optionalCost.teamwork.description", { power }));
        return prompt(t("optionalCost.casualty.question", { power }), {
          Accept: t("optionalCost.casualty.pay", { power }), Decline: t("optionalCost.casualty.without"),
        }, t("optionalCost.casualty.description", { power }));
      }
      if (operand?.type === "Conspire") {
        if (origin !== "Conspire" || Object.keys(operand).length !== 1
          || Object.keys(question).length !== 2 || Object.keys(family).length !== 2) return;
        return prompt(t("optionalCost.conspire.question"), {
          Accept: t("optionalCost.conspire.pay"), Decline: t("optionalCost.conspire.without"),
        }, t("optionalCost.conspire.description"));
      }
      if (operand?.type === "Bargain") {
        if (origin !== "Bargain" || Object.keys(operand).length !== 1
          || Object.keys(question).length !== 2 || Object.keys(family).length !== 2) return;
        return prompt(t("optionalCost.bargain.question"), {
          Accept: t("optionalCost.bargain.pay"), Decline: t("optionalCost.bargain.without"),
        }, t("optionalCost.bargain.description"));
      }
      if (cost.data.cost.type !== "Mana" || !matchesCost(operand?.cost, cost.data.cost.cost)) return;
      const current = { cost: symbols(operand.cost) };
      const key = operand.type === "Buyback" && (origin == null || origin === "Other") ? "buyback"
        : operand.type === "Offspring" && origin === "Offspring" ? "offspring" : undefined;
      if (!key) return;
      return prompt(t(`optionalCost.${key}.question`, current), {
        Accept: t(`optionalCost.${key}.pay`), Decline: t(`optionalCost.${key}.without`),
      });
    }
    case "Repeatable": {
      const { keyword, declared, next_total } = family;
      if (cost.data.cost.type !== "Mana" || !matchesCost(family.cost, cost.data.cost.cost)
        || cost.data.repeatable !== true || (keyword !== "Squad" && keyword !== "Replicate")
        || origin !== keyword || declared !== times_kicked
        || !Number.isInteger(declared) || declared < 0 || declared > 0xffffffff
        || !Number.isInteger(next_total) || next_total <= 0 || next_total > 0xffffffff) return;
      const current = { cost: symbols(family.cost) };
      const key = keyword === "Squad" ? "squad" : "replicate";
      return declared === 0
        ? prompt(t(`optionalCost.repeat.${key}.question`, current), {
            Accept: t(`optionalCost.repeat.${key}.once`), Decline: t(`optionalCost.repeat.${key}.without`),
          })
        : prompt(t(`optionalCost.repeat.${key}.again`, current), {
            Accept: t("optionalCost.repeat.more", { total: next_total }),
            Decline: t("optionalCost.repeat.stop", { declared }),
          });
    }
  }
}

function kickerOptions(
  { cost, pending_cast, origin, gift_kind }: OptionalCostWaitingFor["data"],
  view: ChoicePresentation,
  t: TFunction<"game">,
) {
  const { question, outcomes, source } = view;
  if (question?.type !== "PayKicker" || cost.type !== "Kicker" || gift_kind
    || (origin != null && origin !== "Other")) return;
  const { family } = question;
  const [offer] = cost.data.costs;
  if (cost.data.costs.length !== 1 || offer?.type !== "Mana" || !matchesCost(question.cost, offer.cost)
    || (source != null && (typeof source.name !== "string" || !source.name.trim()))
    || (source?.object_id != null && (!Number.isSafeInteger(source.object_id) || source.object_id <= 0 || source.object_id !== pending_cast.object_id))
    || !Array.isArray(outcomes) || outcomes.length !== 2
    || outcomes[0]?.answer?.type === outcomes[1]?.answer?.type
    || !outcomes.every((row) => row?.tone === "neutral" && (
      (row.answer?.type === "Accept" && row.label?.type === "Kick")
      || (row.answer?.type === "Decline" && row.label?.type === "DeclineKicker")
    ) && matchesFamily(family, row.label.family))) return;

  const current = { cost: symbols(question.cost) };
  const title = family.type === "Repeatable"
    ? t("optionalCost.kicker.multi", current) : t("optionalCost.kicker.question", current);
  const labels = () => {
    switch (family.type) {
      case "Single":
        return { Accept: t("optionalCost.kicker.kick"), Decline: t("optionalCost.kicker.without") };
      case "Independent":
        return family.retained
          ? { Accept: t("optionalCost.kicker.too", current),
              Decline: t("optionalCost.kicker.keep", { cost: symbols(family.retained) }) }
          : { Accept: t("optionalCost.kicker.choose", current), Decline: t("optionalCost.kicker.skip") };
      case "Repeatable":
        return family.declared === 0
          ? { Accept: t("optionalCost.kicker.once"), Decline: t("optionalCost.kicker.without") }
          : { Accept: t("optionalCost.kicker.more", { count: family.next_total }),
              Decline: t("optionalCost.kicker.stop", { count: family.declared }) };
    }
  };
  const text = labels();
  const amounts = outcomes.map(({ label }) =>
    label.type === "Kick" || label.type === "DeclineKicker" ? damageAmount(label.damage_instruction) : undefined);
  const showDamage = family.type === "Single" && source?.object_id != null
    && amounts.every((amount) => amount !== undefined);
  return { title, options: outcomes.map(({ answer, tone }, index) => ({
    description: showDamage ? t("optionalCost.kicker.damage", { count: amounts[index] }) : undefined,
    separateDescription: showDamage,
    id: answer.type, label: text[answer.type], tone,
  })) };
}

export function OptionalCostModalContent({
  waitingFor,
  presentation,
  opportunity,
  dispatch,
}: OptionalCostModalProps) {
  const { t } = useTranslation("game");
  if (presentation && (!opportunity || !presentation.interaction_id || opportunity === presentation.interaction_id)) {
    const fixedKeyword = presentation.question?.type === "PayKeywordCost";
    const election = presentation.question?.type === "ChooseCastingCost";
    const prompt = election
      ? castingOptions(waitingFor.data, presentation, opportunity, t)
      : fixedKeyword
        ? keywordOptions(waitingFor.data, presentation, opportunity, t)
        : kickerOptions(waitingFor.data, presentation, t);
    const source = fixedKeyword && presentation.source?.object_id == null ? null : presentation.source;
    if (prompt) return (
      <ChoiceModal
        {...prompt}
        suppressHeldKeyRepeat
        trapFocus={false}
        header={!election && source ? { sourceName: source.name } : undefined}
        previewCardName={source?.object_id == null ? undefined : source.name}
        previewObjectId={source?.object_id ?? undefined}
        onChoose={(id) => {
          if (id === "Accept" || id === "Decline") {
            dispatch({ type: "DecideOptionalCost", data: { index: declarationIndex[id] } });
          }
        }}
        onClose={election ? undefined : () => dispatch({ type: "CancelCast" })}
      />
    );
  }
  const { cost, times_kicked, origin, gift_kind } = waitingFor.data;
  // CR 702.174a: Gift promise copy is engine-identified via origin/gift_kind;
  // localize here so chrome strings go through `t()` (not card/Oracle text).
  const { title, options } =
    origin === "Gift" && cost.type !== "Choice"
      ? {
          title: t("optionalCost.gift.title"),
          options: [
            {
              id: "0" as const,
              label: t("optionalCost.gift.pay", {
                gift: giftKindLabel(gift_kind, t),
              }),
            },
            {
              id: "1" as const,
              label: t("optionalCost.gift.decline"),
            },
          ],
        }
      : additionalCostChoices(cost, times_kicked, origin);

  return (
    <ChoiceModal
      title={title}
      options={options}
      onChoose={(id) => {
        const index = parseInt(id, 10);
        if (Number.isNaN(index)) {
          console.error("Invalid option ID for DecideOptionalCost:", id);
          return;
        }
        dispatch({ type: "DecideOptionalCost", data: { index } });
      }}
      onClose={cost.type === "Choice" ? undefined : () => dispatch({ type: "CancelCast" })}
    />
  );
}
