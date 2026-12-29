import type { TFunction } from "i18next";
import type { PlayerId, TriggerContextDisplay, Zone } from "../adapter/types.ts";
import { fields, text, validId, validPlayerId } from "../components/modal/choiceFields.ts";

const zones = new Set<Zone>(["Library", "Hand", "Battlefield", "Graveyard", "Stack", "Exile", "Command"]);
const zone = (value: unknown) => typeof value === "string" && zones.has(value as Zone);
const nullableName = (value: unknown) => value === null || text(value);
const named = (value: unknown) => fields(value, "type", "data") && value.type === "Named" && text(value.data);

export function isTriggerContextDisplay(value: unknown): value is TriggerContextDisplay {
  if (!value || typeof value !== "object" || !("event" in value)) return false;
  const hasPlayer = "player" in value;
  const hasObject = "object_id" in value;
  if ((hasPlayer && !validPlayerId(value.player)) || (hasObject && !validId(value.object_id))
    || !fields(value, "event", ...(hasPlayer ? ["player"] : []), ...(hasObject ? ["object_id"] : []))
    || !fields(value.event, "type", "data")) return false;

  const { type, data } = value.event;
  switch (type) {
    case "DamageDealt": {
      if (!fields(data, "source", "recipient", "amount", "kind") || !nullableName(data.source)
        || !validId(data.amount) || data.amount > 0xffffffff
        || (data.kind !== "Combat" && data.kind !== "Noncombat")) return false;
      const recipient = data.recipient;
      return hasPlayer
        ? fields(recipient, "type") && recipient.type === "Player"
        : fields(recipient, "type", "data") && recipient.type === "Object" && nullableName(recipient.data);
    }
    case "ZoneChanged":
      return hasPlayer && fields(data, "card", "from", "to") && (data.from === null || zone(data.from))
        && zone(data.to) && (named(data.card) || (fields(data.card, "type")
          && (data.card.type === "Hidden" || data.card.type === "Unknown")));
    case "Milled":
      return hasPlayer && !hasObject && fields(data, "to") && zone(data.to);
    case "CardsRevealed":
      return hasPlayer && fields(data, "cards") && (named(data.cards)
        || (fields(data.cards, "type", "data") && data.cards.type === "Count"
          && validId(data.cards.data) && data.cards.data >= 1));
    case "SpellCast":
      return hasPlayer && fields(data, "spell") && nullableName(data.spell);
    case "AbilityActivated":
      return hasPlayer && fields(data, "source") && nullableName(data.source);
    case "VehicleCrewed":
    case "Saddled":
      return !hasPlayer && !hasObject && fields(data, "creatures", "subject")
        && validId(data.creatures) && (data.subject === "Permanent" || data.subject === "CostOnly");
    default:
      return false;
  }
}

export function formatTriggerContext(
  value: unknown,
  t: TFunction<"game">,
  ownSeat: PlayerId | undefined,
  resolveName: (id: PlayerId) => string,
): string | null {
  if (!isTriggerContextDisplay(value)) return null;
  // Even with skipOnVariables, a later replacement can match {{count}} inside a name.
  const names: string[] = [];
  const literal = (name: string) => `\uE000${names.push(name) - 1}\uE001`;
  const sentence = triggerSentence(value, t, ownSeat, resolveName, literal);
  return sentence.replace(/\uE000(\d+)\uE001/g, (_, index) => names[Number(index)]);
}

function triggerSentence(
  { event, player: id }: TriggerContextDisplay,
  t: TFunction<"game">,
  ownSeat: PlayerId | undefined,
  resolveName: (id: PlayerId) => string,
  literal: (name: string) => string,
): string {
  const self = id !== undefined && id === ownSeat;
  // Direction controls inside a name could close its isolate and reorder the sentence.
  const player = id === undefined || self ? undefined
    : literal(`\u2068${resolveName(id).replace(/[\u202A-\u202E\u2066-\u2069]/g, "")}\u2069`);
  const actor = self ? "self" : "other";
  switch (event.type) {
    case "ZoneChanged": {
      const { card, to } = event.data;
      return t(`triggerContext.zone.${to}`, {
        card: card.type === "Named" ? literal(card.data) : t(`triggerContext.${card.type}`),
      });
    }
    case "DamageDealt": {
      const { source, recipient, amount, kind } = event.data;
      const hit = { source: source === null ? t("triggerContext.source") : literal(source), amount, count: amount };
      if (self) return t(`triggerContext.self.${kind}`, hit);
      return t(`triggerContext.other.${kind}`, {
        ...hit, recipient: recipient.type === "Player" ? player : recipient.data === null ? t("triggerContext.object") : literal(recipient.data),
      });
    }
    case "Milled":
      return t(`triggerContext.${actor}.mill.${event.data.to}`, { player });
    case "CardsRevealed": {
      const { cards } = event.data;
      return cards.type === "Named"
        ? t(`triggerContext.${actor}.reveal`, { player, card: literal(cards.data) })
        : t(`triggerContext.${actor}.revealCards`, { player, count: cards.data });
    }
    case "SpellCast":
      return event.data.spell === null
        ? t(`triggerContext.${actor}.castSpell`, { player })
        : t(`triggerContext.${actor}.cast`, { player, spell: literal(event.data.spell) });
    case "AbilityActivated":
      return event.data.source === null
        ? t("triggerContext.activated")
        : t("triggerContext.activatedSource", { source: literal(event.data.source) });
    case "VehicleCrewed":
    case "Saddled": {
      const { subject, creatures } = event.data;
      const key = `triggerContext.${event.type}.${subject}` as const;
      return creatures === 0 ? t(key) : t(`${key}By`, { count: creatures });
    }
  }
}
