import type {
  AdditionalCost,
  GameAction,
  GameObject,
  ManaCost,
  ObjectId,
  RoomHalvesView,
  SerializedAbility,
  SerializedAbilityCost,
  TapOneDisplay,
  TapStateChangeDto,
  UnlessDrawCostView,
} from "../adapter/types.ts";
import i18n from "../i18n";
import { getCrewPower, getSaddlePower } from "./keywordProps.ts";
import { renderDescription } from "../utils/description.ts";

// Converts Rust ManaCostShard variant names to MTG abbreviations.
// This is the canonical bridge between engine serialization and display—
// ManaSymbol.tsx already works with these abbreviations ("W", "U", "W/U").
export const SHARD_ABBREVIATION: Record<string, string> = {
  White: "W", Blue: "U", Black: "B", Red: "R", Green: "G",
  Colorless: "C", Snow: "S", X: "X", TwoOrMoreColorSource: "Z",
  WhiteBlue: "W/U", WhiteBlack: "W/B", BlueBlack: "U/B", BlueRed: "U/R",
  BlackRed: "B/R", BlackGreen: "B/G", RedWhite: "R/W", RedGreen: "R/G",
  GreenWhite: "G/W", GreenBlue: "G/U",
  // CR 107.4e: Monocolored hybrid {2/C}.
  TwoWhite: "2/W", TwoBlue: "2/U", TwoBlack: "2/B", TwoRed: "2/R", TwoGreen: "2/G",
  // CR 107.4e: Colorless hybrid {C/color}.
  ColorlessWhite: "C/W", ColorlessBlue: "C/U", ColorlessBlack: "C/B",
  ColorlessRed: "C/R", ColorlessGreen: "C/G",
  // CR 107.4f: Phyrexian mana.
  PhyrexianWhite: "W/P", PhyrexianBlue: "U/P", PhyrexianBlack: "B/P",
  PhyrexianRed: "R/P", PhyrexianGreen: "G/P",
  // CR 107.4f: Hybrid Phyrexian (10 variants).
  PhyrexianWhiteBlue: "W/U/P", PhyrexianWhiteBlack: "W/B/P",
  PhyrexianBlueBlack: "U/B/P", PhyrexianBlueRed: "U/R/P",
  PhyrexianBlackRed: "B/R/P", PhyrexianBlackGreen: "B/G/P",
  PhyrexianRedWhite: "R/W/P", PhyrexianRedGreen: "R/G/P",
  PhyrexianGreenWhite: "G/W/P", PhyrexianGreenBlue: "G/U/P",
};

/** Check wire fields before formatting a price, including an explicit zero. */
export function isDisplayableManaCost(value: unknown): value is Extract<ManaCost, { type: "Cost" }> {
  const cost = value as ManaCost | undefined;
  return cost?.type === "Cost" && Number.isInteger(cost.generic) && cost.generic >= 0 && cost.generic <= 0xffff_ffff
    && Array.isArray(cost.shards) && cost.shards.every((s) =>
      typeof s === "string" && Object.hasOwn(SHARD_ABBREVIATION, s));
}

/** Convert a ManaCost to display-ready shard abbreviations (e.g., ["2", "U", "U"]). */
export function manaCostToShards(cost: ManaCost): string[] {
  if (cost.type !== "Cost") return [];
  const shards: string[] = [];
  if (cost.generic > 0) shards.push(String(cost.generic));
  for (const s of cost.shards) {
    shards.push(SHARD_ABBREVIATION[s] ?? s);
  }
  return shards;
}

/**
 * Decide which mana cost to overlay on a castable card and whether to flag it
 * as cost-reduced. The engine is the sole authority on the effective cost
 * (`spellCosts[id]`, from `display_spell_cost`); this only chooses the DISPLAY
 * value and its styling.
 *
 * A card with no printed mana cost (token, Ancestral Vision) is naturally free
 * and is never flagged reduced. A real printed `Cost` that the engine lowered —
 * to a smaller `Cost`, or all the way to `NoCost` via a "cast without paying its
 * mana cost" permission (Omniscience, CR 118.9) — IS reduced, so `ManaCostPips`
 * forces a green-ringed {0} rather than rendering nothing.
 */
export function spellCostDisplay(
  effectiveCost: ManaCost | undefined,
  printedCost: ManaCost,
): { displayCost: ManaCost; isReduced: boolean } {
  const displayCost = effectiveCost ?? printedCost;
  const printedIsRealCost = printedCost.type === "Cost";
  const reducedToSmaller =
    effectiveCost?.type === "Cost" &&
    printedIsRealCost &&
    (effectiveCost.generic < printedCost.generic ||
      effectiveCost.shards.length < printedCost.shards.length);
  // CR 118.9: "cast without paying its mana cost" (Omniscience) is an
  // alternative cost, reported here as NoCost. CR 118.9c: it doesn't change the
  // printed mana cost, so against a real printed cost this is a reduction to
  // {0}, not a naturally-free card.
  const reducedToFree = effectiveCost?.type === "NoCost" && printedIsRealCost;
  return { displayCost, isReduced: reducedToSmaller || reducedToFree };
}

/** Extract the mana component of an activation/additional ability cost for payment UI. */
export function abilityCostToManaShards(cost: SerializedAbilityCost | undefined): string[] | null {
  if (!cost) return null;
  const serialized = cost as SerializedCost;
  switch (serialized.type) {
    case "Mana":
      return serialized.cost ? manaCostToShards(serialized.cost as ManaCost) : [];
    case "Composite":
    case "OneOf": {
      for (const part of serialized.costs ?? []) {
        const shards = abilityCostToManaShards(part);
        if (shards != null && shards.length > 0) return shards;
      }
      return [];
    }
    default:
      return [];
  }
}

// Mirrors Rust AbilityCost serialization shape (serde tag = "type").
// `amount`/`count` on PayLife/Discard are `QuantityExpr` (a typed enum), not
// raw numbers — the engine serializes `{ type: "Fixed", value: N }` etc.
type QuantityExpr =
  | { type: "Fixed"; value: number }
  | { type: "Ref"; qty: { type: string; [key: string]: unknown } }
  | { type: "HalfRounded"; inner: QuantityExpr; rounding: string }
  | { type: "Offset"; inner: QuantityExpr; offset: number }
  | { type: "Multiply"; factor: number; inner: QuantityExpr };

// A raw-count cost's `count`: a QuantityExpr, a legacy raw number, or an
// engine-interpreted exile-cost tag (`"X"` / `"any-number"` from
// `exile_cost_count` in phase-ast). The engine owns the cardinality
// meaning; this only localizes. The narrowed literal union (not `string`)
// keeps mistyped payloads failing loudly.
type CostCount = QuantityExpr | number | "X" | "any-number";

type SerializedCost = {
  type: string;
  amount?: QuantityExpr | number;
  count?: CostCount;
  costs?: SerializedCost[];
  cost?: { type: string; shards?: string[]; generic?: number };
  filter?: { type: string; type_filters?: unknown[] } | null;
  requirement?: { requirement: string };
  tap_display?: TapOneDisplay;
  direction?: TapStateChangeDto;
  zone?: string | null;
  effect?: {
    type: string;
    amount?: QuantityExpr | number;
    player?: {
      type: string;
      controller?: string | null;
      type_filters?: unknown[];
      properties?: unknown[];
      player?: { type: string; exclude?: { type: string }; relation?: string };
    };
  };
};

/**
 * Display-only formatting of an engine `EffectCost` (precedent: `formatFilteredCard`).
 * The engine is the authority on what the cost is; this only renders the
 * recipient shapes it pays at cast time — "have an opponent gain N life"
 * (Invigorate) and "have each other player gain N life" (Reverent Silence).
 * Every other effect-cost has no rendering here (null), so `formatCost` keeps
 * its generic "Activate" label and keyword detail shows nothing.
 */
function formatEffectCost(effect: SerializedCost["effect"]): string | null {
  if (effect?.type !== "GainLife") return null;
  const player = effect.player;
  const amount = formatQuantity(effect.amount, 1);
  if (
    player?.type === "Typed" &&
    player.controller === "Opponent" &&
    (player.type_filters ?? []).length === 0 &&
    (player.properties ?? []).length === 0
  ) {
    return i18n.t("game:resolutionOptionalPayment.cost.haveOpponentGainLife", { amount });
  }
  const scope = player?.type === "PlayerMatching" ? player.player : undefined;
  if (
    scope?.type === "AllExcept" &&
    scope.exclude?.type === "Controller" &&
    (scope.relation ?? "All") === "All"
  ) {
    return i18n.t("game:resolutionOptionalPayment.cost.haveEachOtherPlayerGainLife", { amount });
  }
  return null;
}

function formatTypeFilter(filter: unknown): string {
  if (typeof filter === "string") return filter;
  if (!filter || typeof filter !== "object") {
    return i18n.t("game:resolutionOptionalPayment.cost.card");
  }
  if ("Non" in filter) {
    return i18n.t("game:resolutionOptionalPayment.cost.nonType", {
      type: formatTypeFilter((filter as { Non: unknown }).Non),
    });
  }
  if ("Subtype" in filter) return String((filter as { Subtype: unknown }).Subtype);
  if ("AnyOf" in filter) {
    const alternatives = (filter as { AnyOf: unknown[] }).AnyOf ?? [];
    return alternatives
      .map(formatTypeFilter)
      .join(i18n.t("game:resolutionOptionalPayment.cost.orSeparator"));
  }
  return i18n.t("game:resolutionOptionalPayment.cost.card");
}

function formatFilteredCard(filter: SerializedCost["filter"], plural: boolean): string {
  const types = filter?.type === "Typed" ? filter.type_filters ?? [] : [];
  const meaningful = types.filter((type) => type !== "Card" && type !== "Any");
  if (meaningful.length === 0) {
    return i18n.t(`game:resolutionOptionalPayment.cost.${plural ? "cards" : "card"}`);
  }
  return i18n.t(
    `game:resolutionOptionalPayment.cost.${plural ? "filteredCards" : "filteredCard"}`,
    { types: meaningful.map(formatTypeFilter).join(" ") },
  );
}

export function formatTapOneCost(
  display: TapOneDisplay | undefined,
  direction?: TapStateChangeDto,
): string {
  const untap = direction?.type === "Untap";
  if (display?.type === "ControlledSubtype") {
    return i18n.t(
      untap
        ? "game:optionalCost.replicate.untapSubtype"
        : "game:optionalCost.replicate.tapSubtype",
      { subtype: display.subtype },
    );
  }
  return i18n.t(
    untap
      ? "game:optionalCost.replicate.untapCreature"
      : "game:optionalCost.replicate.tapCreature",
  );
}

export function formatEnergyCost(amount: SerializedCost["amount"]): string {
  return i18n.t("game:optionalCost.replicate.payEnergy", { amount: formatQuantity(amount) });
}

function formatZone(zone: string | null | undefined): string {
  switch (zone) {
    case "Battlefield": return i18n.t("game:resolutionOptionalPayment.cost.zoneBattlefield");
    case "Graveyard": return i18n.t("game:resolutionOptionalPayment.cost.zoneGraveyard");
    case "Library": return i18n.t("game:resolutionOptionalPayment.cost.zoneLibrary");
    case "Exile": return i18n.t("game:resolutionOptionalPayment.cost.zoneExile");
    default: return i18n.t("game:resolutionOptionalPayment.cost.zoneHand");
  }
}

/** Render a cost count (QuantityExpr, legacy raw number, or engine tag) for display in cost labels. */
function formatQuantity(q: CostCount | undefined, fallback = 1): string {
  if (q == null) return String(fallback);
  if (typeof q === "number") return String(q);
  // Engine-interpreted exile-cost tags: the engine owns the cardinality,
  // so "any-number" localizes while "X" passes through verbatim.
  if (typeof q === "string") {
    return q === "any-number"
      ? i18n.t("game:resolutionOptionalPayment.cost.countAnyNumber")
      : q;
  }
  switch (q.type) {
    case "Fixed":
      return String(q.value);
    case "Ref":
      return formatQuantityRef(q.qty);
    case "HalfRounded": {
      const dir = q.rounding === "Down" ? "rounded down" : "rounded up";
      return `half ${formatQuantity(q.inner)} (${dir})`;
    }
    case "Offset": {
      const sign = q.offset >= 0 ? "+" : "−";
      return `${formatQuantity(q.inner)} ${sign} ${Math.abs(q.offset)}`;
    }
    case "Multiply":
      if (q.factor === -1) return `−${formatQuantity(q.inner)}`;
      if (q.factor === 2) return `twice ${formatQuantity(q.inner)}`;
      return `${q.factor}× ${formatQuantity(q.inner)}`;
  }
}

// QuantityRef → English noun phrase for inline cost labels ("Pay <q> life",
// "Discard <q> card(s)"). The engine's `QuantityRef` enum has 50+ variants;
// only the ones that actually appear in resolved-cost contexts are listed
// here. Variants not listed fall through to a humanized form of the variant
// name (e.g. "TargetPower" → "target power") rather than literal "X" — that
// keeps the UI debuggable when a new variant ships before this map is
// updated, while still flagging it as a polish gap during review.
//
// The architecturally correct long-term fix is engine-side: have the engine
// emit a `display_label` field on each `QuantityRef` payload so the frontend
// stops curating this list. Tracked as a follow-up alongside the parser-side
// `display_name` work.
function formatQuantityRef(ref: { type: string; [key: string]: unknown }): string {
  switch (ref.type) {
    // Controller-relative scalar references
    case "HandSize": return "cards in your hand";
    case "LifeTotal": return "your life total";
    case "GraveyardSize": return "cards in your graveyard";
    case "StartingLifeTotal": return "starting life total";
    case "LifeAboveStarting": return "life above your starting total";
    case "LifeLost":
      return ref.window === "LastTurn" ? "life you lost last turn" : "life you lost this turn";
    case "LifeGained":
      return ref.basis === "TriggeringEvent" ? "life you gained" : "life you gained this turn";
    case "LifeGainedThisTurn": return "life you gained this turn";
    case "OpponentLifeLostThisTurn": return "life an opponent lost this turn";
    // Source-object references
    case "SelfPower": return "this creature's power";
    case "SelfToughness": return "this creature's toughness";
    // Target-object references
    case "TargetPower": return "target's power";
    case "TargetLifeTotal": return "target's life total";
    case "AnyCountersOnTarget": return "counters on target";
    // Per-turn aggregates
    case "TurnsTaken": return "turns taken";
    case "SpellsCast":
      return ref.window === "LastTurn" ? "spells cast last turn" : "spells cast this turn";
    case "CreaturesDiedThisTurn": return "creatures that died this turn";
    case "AttackedThisTurn": return "creatures that attacked this turn";
    case "DescendedThisTurn": return "permanents that left the battlefield this turn";
    case "PermanentsLeftBattlefieldThisTurn": return "permanents that left the battlefield this turn";
    case "NonlandPermanentsLeftBattlefieldThisTurn": return "nonland permanents that left this turn";
    case "CrimesCommittedThisTurn": return "crimes committed this turn";
    case "EnergyPaidOrLostThisTurn":
      return i18n.t("quantityRef.energyPaidOrLostThisTurn");
    // Counter / property references
    case "BasicLandTypeCount": return "basic land types you control";
    case "PartySize": return "your party's size";
    case "TrackedSetSize": return "exiled cards";
    case "CardsExiledBySource": return "cards exiled by this";
    case "ExiledFromHandThisResolution": return "cards exiled from hand";
    case "Speed": return "your speed";
    case "ChosenNumber": return "the chosen number";
    // CR 101.4: the number a player secretly chose. The engine supplies the
    // player scope (and, for the cross-player scopes, the fold); this only
    // renders it — "the highest number" / "the lowest number". Routed through
    // the i18n boundary; the surrounding labels in this file are legacy raw
    // English and are tracked separately.
    case "PlayerChosenNumber": {
      const aggregate =
        ref.player != null && typeof ref.player === "object" && "aggregate" in ref.player
          ? (ref.player as { aggregate?: string }).aggregate
          : undefined;
      if (aggregate === "Max") return i18n.t("quantityRef.highestNumber");
      if (aggregate === "Min") return i18n.t("quantityRef.lowestNumber");
      return i18n.t("quantityRef.chosenNumber");
    }
    case "PreviousEffectAmount": return "the previous amount";
    case "EventContextAmount": return "the amount";
    case "EventContextSourcePower": return "the source's power";
    case "EventContextSourceToughness": return "the source's toughness";
    case "EventContextSourceManaValue": return "the source's mana value";
    case "EventContextSourceCostX": return "the source's X";
    case "Variable": return typeof ref.name === "string" ? ref.name : "X";
    default:
      // Humanize the variant name as a debug-grade fallback. PascalCase →
      // lowercased space-separated form so a new variant looks like a sentence
      // fragment rather than a code identifier.
      return ref.type.replace(/([a-z])([A-Z])/g, "$1 $2").toLowerCase();
  }
}

/** Plural check over a cost count (QuantityExpr, raw number, or engine tag). */
function quantityIsPlural(q: CostCount | undefined): boolean {
  if (q == null) return false;
  if (typeof q === "number") return q > 1;
  // Engine-interpreted tags ("X", "any-number") always take the plural noun.
  if (typeof q === "string") return true;
  return q.type === "Fixed" ? q.value > 1 : true;
}

// mana-font ships loyalty numerals only for these magnitudes (0–20 and 25);
// any other value has no glyph and must fall back to plain text.
const LOYALTY_NUMERALS: ReadonlySet<number> = new Set([
  ...Array.from({ length: 21 }, (_, i) => i),
  25,
]);

// Single source of truth for a loyalty amount's sign → mana-font direction
// segment + magnitude, shared by the text label (formatCost) and the icon
// helpers so the two can never drift on how they classify +/−/0.
function loyaltyDirection(amount: number): {
  dir: "up" | "down" | "zero";
  magnitude: number;
} {
  if (amount > 0) return { dir: "up", magnitude: amount };
  if (amount < 0) return { dir: "down", magnitude: -amount };
  return { dir: "zero", magnitude: 0 };
}

/**
 * mana-font classes for a planeswalker ability's loyalty COST (e.g. `+2`, `−7`,
 * `0`) — an up/down/zero arrow plus the numeral. Returns null when the
 * magnitude has no shipped numeral glyph (caller falls back to text).
 */
export function loyaltyIconClasses(amount: number): string | null {
  const { dir, magnitude } = loyaltyDirection(amount);
  if (!LOYALTY_NUMERALS.has(magnitude)) return null;
  return `ms-loyalty-${dir} ms-loyalty-${magnitude}`;
}

/**
 * mana-font classes for a planeswalker's current loyalty TOTAL rendered in the
 * shield glyph (`ms-loyalty-start` + numeral). Returns null when the total has
 * no shipped numeral glyph (caller keeps the plain amber badge).
 */
export function loyaltyStartIconClasses(amount: number): string | null {
  if (!LOYALTY_NUMERALS.has(amount)) return null;
  return `ms-loyalty-start ms-loyalty-${amount}`;
}

export function formatCost(cost: SerializedCost): string {
  return formatKnownCost(cost) ?? "Activate";
}

export function formatBlightCost(count: unknown): string | null {
  if (typeof count === "number") {
    return i18n.t("game:gamePage.cost.blight", { count });
  }
  if (
    count && typeof count === "object" && "type" in count
    && count.type === "AnnouncedX" && "maximum" in count
  ) {
    return i18n.t("game:gamePage.cost.blightBoundedX");
  }
  return null;
}

/**
 * `formatCost` without its "Activate" fallback: null when the cost's type has
 * no rendering here, so a caller that labels something other than an
 * activation (a keyword's cost) can show nothing instead.
 */
export function formatKnownCost(cost: SerializedCost): string | null {
  switch (cost.type) {
    case "Loyalty": {
      // CR 606.1: Loyalty cost is always a literal `i32` on the Rust side.
      const amt = (typeof cost.amount === "number" ? cost.amount : 0);
      const { dir, magnitude } = loyaltyDirection(amt);
      return dir === "up" ? `+${magnitude}` : dir === "down" ? `-${magnitude}` : "0";
    }
    case "Tap": return "{T}";
    case "Untap": return "{Q}";
    case "Mana": {
      const mc = cost.cost;
      if (!mc || mc.type === "Free") return "{0}";
      const parts: string[] = [];
      if (mc.generic) parts.push(`{${mc.generic}}`);
      for (const shard of mc.shards ?? []) {
        parts.push(`{${SHARD_ABBREVIATION[shard] ?? shard}}`);
      }
      return parts.join("") || "{0}";
    }
    case "PayLife": return `Pay ${formatQuantity(cost.amount, 1)} life`;
    case "PayEnergy": return formatEnergyCost(cost.amount);
    case "TapCreatures":
      if (cost.requirement?.requirement === "any_number") {
        return cost.tap_display?.type === "Creature" && cost.direction?.type !== "Untap"
          ? i18n.t("game:optionalCost.tapAnyNumberOfCreatures")
          : null;
      }
      return cost.tap_display
        ? formatTapOneCost(cost.tap_display, cost.direction)
        : null;
    case "Sacrifice": return "Sacrifice";
    case "Discard": {
      const label = formatQuantity(cost.count, 1);
      const cards = formatFilteredCard(cost.filter, quantityIsPlural(cost.count));
      return i18n.t("game:resolutionOptionalPayment.cost.discard", { count: label, cards });
    }
    case "Exile": {
      const count = formatQuantity(cost.count, 1);
      const cards = formatFilteredCard(cost.filter, quantityIsPlural(cost.count));
      return i18n.t("game:resolutionOptionalPayment.cost.exile", {
        count,
        cards,
        zone: formatZone(cost.zone),
      });
    }
    case "Reveal": {
      const count = formatQuantity(cost.count, 1);
      const cards = formatFilteredCard(cost.filter, quantityIsPlural(cost.count));
      return i18n.t("game:resolutionOptionalPayment.cost.reveal", {
        count,
        cards,
        zone: formatZone(cost.zone),
      });
    }
    case "Blight": return formatBlightCost(cost.count);
    case "CollectEvidence":
      return `Collect evidence ${cost.amount ?? 0}`;
    case "ReturnToHand": {
      const count = formatQuantity(cost.count, 1);
      const noun = quantityIsPlural(cost.count) ? "permanents" : "permanent";
      return `Return ${count} ${noun}`;
    }
    case "Composite":
      return (cost.costs ?? []).map(formatCost).join(", ");
    case "OneOf":
      return (cost.costs ?? []).map(formatCost).join(" or ");
    case "EffectCost":
      return formatEffectCost(cost.effect);
    default:
      return null;
  }
}

/**
 * Loyalty badge descriptor for a planeswalker ability cost, or null when the
 * cost isn't a Loyalty cost. Reads the structured `{ type: "Loyalty", amount
 * }` cost — never parses "+N" strings. `text` is the plain fallback when the
 * mana font has no matching numeral glyph ("+2" / "-7" / "0").
 */
export function loyaltyBadge(
  cost: SerializedAbilityCost | undefined,
): { amount: number; iconClasses: string | null; text: string } | null {
  const c = cost as SerializedCost | undefined;
  if (!c || c.type !== "Loyalty") return null;
  const amount = typeof c.amount === "number" ? c.amount : 0;
  const iconClasses = loyaltyIconClasses(amount);
  return { amount, iconClasses, text: formatCost(c) };
}

/**
 * Strip a leading bracket/bare loyalty-cost prefix ("[+2]:", "[−1]", "+2:",
 * "0") from a label so it isn't shown twice alongside a loyalty badge. Only
 * applied to options that already resolved to a loyalty badge, so it can't
 * over-strip a non-loyalty label.
 */
export function stripLoyaltyCostPrefix(label: string): string {
  return label.replace(/^\[?\s*[+\-−–]?\d+\s*\]?:?\s*/, "");
}

export function abilityLabel(ability: SerializedAbility | null | undefined): string {
  if (!ability) return "0";
  if (ability.description) {
    const colon = ability.description.indexOf(":");
    const costText = colon > 0 ? ability.description.slice(0, colon).trim() : ability.description;
    if (costText) return costText;
  }
  const cost = ability.cost;
  return cost ? formatCost(cost as SerializedCost) : "0";
}

// Maps ManaColor names to MTG mana symbol abbreviations.
const MANA_COLOR_ABBREVIATION: Record<string, string> = {
  White: "W", Blue: "U", Black: "B", Red: "R", Green: "G",
};

export function abilityChoiceLabel(
  action: GameAction,
  object: GameObject,
  objects?: Record<ObjectId, GameObject>,
  webSlingingCosts?: Record<string, ManaCost>,
  roomHalfIdentities?: Record<string, RoomHalvesView>,
): { label: string; description?: string } {
  // CR 702.190a: Sneak — label identifies which unblocked attacker is
  // returned to pay the Sneak cost. Include the Sneak mana cost from the
  // spell's keyword metadata when available.
  if (action.type === "CastSpellAsSneak") {
    const returnedId = action.data.creature_to_return;
    const returnedName = objects?.[returnedId]?.name ?? `creature #${returnedId}`;
    const sneakKeyword = object.keywords.find(
      (k): k is { Sneak: ManaCost } => typeof k === "object" && "Sneak" in k,
    );
    const costSymbols = sneakKeyword ? manaCostToShards(sneakKeyword.Sneak).map((s) => `{${s}}`).join("") : "";
    const costSuffix = costSymbols ? ` (${costSymbols})` : "";
    return {
      label: `Sneak — return ${returnedName}${costSuffix}`,
      description: `Cast ${object.name} by paying its sneak cost and returning ${returnedName} to your hand (CR 702.190a).`,
    };
  }
  if (action.type === "ActivateNinjutsu") {
    const returnedId = action.data.creature_to_return;
    const returnedName = objects?.[returnedId]?.name ?? `creature #${returnedId}`;
    const keyword = object.keywords.find(
      (
        k,
      ): k is { Ninjutsu?: ManaCost; CommanderNinjutsu?: ManaCost } =>
        typeof k === "object" && ("Ninjutsu" in k || "CommanderNinjutsu" in k),
    );
    const cost = keyword?.Ninjutsu ?? keyword?.CommanderNinjutsu;
    const costSymbols = cost ? manaCostToShards(cost).map((s) => `{${s}}`).join("") : "";
    const costSuffix = costSymbols ? ` (${costSymbols})` : "";
    return {
      label: `Ninjutsu — return ${returnedName}${costSuffix}`,
      description: `Activate ${object.name}'s ninjutsu ability and return ${returnedName} to your hand (CR 702.49a).`,
    };
  }
  if (action.type === "CastSpellAsWebSlinging") {
    const returnedId = action.data.creature_to_return;
    const returnedName = objects?.[returnedId]?.name ?? `creature #${returnedId}`;
    // Prefer the engine-derived cost (covers statically-GRANTED web-slinging,
    // e.g. Amazing Spider-Man); fall back to the printed keyword. The engine
    // decides which cards qualify — the frontend only formats the ManaCost.
    const derivedCost = webSlingingCosts?.[String(object.id)];
    const webSlingingKeyword = object.keywords.find(
      (k): k is { WebSlinging: ManaCost } => typeof k === "object" && "WebSlinging" in k,
    );
    const cost = derivedCost ?? webSlingingKeyword?.WebSlinging;
    const costSymbols = cost
      ? manaCostToShards(cost).map((s) => `{${s}}`).join("")
      : "";
    const costSuffix = costSymbols ? ` (${costSymbols})` : "";
    return {
      label: `Web-Slinging — return ${returnedName}${costSuffix}`,
      description: `Cast ${object.name} by paying its Web-slinging cost and returning ${returnedName} to your hand (CR 702.188a).`,
    };
  }
  if (action.type === "TapForConvoke") {
    const mana =
      action.data.mana_type === "Colorless"
        ? "1"
        : MANA_COLOR_ABBREVIATION[action.data.mana_type] ?? action.data.mana_type;
    return {
      label: `Tap for {${mana}}`,
      description: `Tap ${object.name} to help pay this spell's cost.`,
    };
  }
  if (action.type === "TapLandForMana") {
    const mana = action.data.selection.atomic_combination ?? [action.data.selection.mana_type];
    const symbols = mana
      .map((manaType) => MANA_COLOR_ABBREVIATION[manaType] ?? "C")
      .map((symbol) => `{${symbol}}`)
      .join("");
    return { label: `Tap for ${symbols}` };
  }
  if (action.type === "ActivateAbility") {
    const ability = object.abilities[action.data.ability_index];
    // For mana abilities, show what they produce (e.g., "Add {U}") instead of just the cost
    // DELIBERATE SPLIT PREDICATE: this branch keys on the effect AST, NOT on the engine's
    // `is_mana_ability` flag — only the `description` below is CR 605.1a-gated. Narrowing
    // this predicate to the flag would push a Loyalty+Mana ability (Chandra, Torch of
    // Defiance's `+1: Add {R}{R}`) down to the tail below, whose `stripCostPrefix` renders
    // "Add {R}{R}." — a trailing period instead of today's "Add {R}{R}". Measured, not
    // assumed. Leaving the label branch alone keeps the loyalty path byte-identical.
    if (ability?.effect?.type === "Mana" && ability.effect.produced) {
      const produced = ability.effect.produced;
      // CR 605.1a: `is_mana_ability` is the ENGINE's mana-ability verdict
      // (`game/mana_abilities.rs::is_mana_ability`) — it excludes loyalty abilities AND
      // targeted mana effects (`multi_target` / embedded `Effect::Mana{target}`).
      // Gate on the flag, never on the effect AST: a cost line under a LoyaltyBadge would
      // double-render the cost that GamePage's `stripLoyaltyCostPrefix` exists to suppress.
      // The flag is optional on the wire, so `=== true` treats absent as "not a mana
      // ability" — the convention documented at `viewmodel/cardActionChoice.ts:29-32`.
      // Second conjunct: only ENGINE-AUTHORED cost text is worth showing. With no
      // description `abilityLabel` falls back to `formatCost`, which is partial over the
      // engine's cost surface — 20 of the 32 `AbilityCost` variants have no arm and answer
      // the literal word "Activate" (`TapCreatures` and `RemoveCounter` among them, i.e.
      // exactly the costs on Relic of Legends' second ability and on Pentad Prism), and a
      // `Composite`/`OneOf` with no `costs` answers "". `Sacrifice` and `Composite` DO have
      // arms ("Sacrifice", "{T}, Sacrifice") — this conjunct is not about them.
      // Descriptionless mana abilities are the engine-synthesized intrinsics
      // (`database/synthesis.rs`, `game/layers.rs::basic_land_mana_ability`, and the
      // `game/effects/token.rs` predefined-token abilities) — the wire sends Island with
      // `description: null` — and every land with two or more basic land types carries one
      // per type, so this conjunct is what keeps a dual/triome's already-distinct
      // "Add {W}"/"Add {U}" options from each gaining an identical, uninformative "{T}".
      // Known bounded gap: a permanent carrying two descriptionless mana abilities of the
      // same produced shape (Treasure + Gold) still renders two identical options; the fix
      // is engine-authored cost text, not a second frontend parse of the cost AST.
      // CR 602.1a: the activation cost is everything before the colon — for two abilities
      // producing identical mana it is the ONLY discriminator the engine ships.
      // CR 201.5: `~` binds to the object that has the ability, which is `object` here.
      const costLine =
        ability.is_mana_ability === true && ability.description
          ? renderDescription(abilityLabel(ability), object.name)
          : undefined;
      if (produced.type === "Fixed" && produced.colors?.length) {
        const symbols = produced.colors.map((c) => `{${MANA_COLOR_ABBREVIATION[c] ?? c}}`).join("");
        return { label: `Add ${symbols}`, description: costLine };
      }
      if (produced.type === "Colorless") {
        return { label: "Add {C}", description: costLine };
      }
      if (produced.type === "AnyOneColor") {
        const count = formatQuantity((produced as { count?: QuantityExpr | number }).count, 1);
        return {
          label: count === "1" ? "Add one mana of any color" : `Add ${count} mana of any one color`,
          description: costLine,
        };
      }
    }
    // CR 201.5: the non-mana tail feeds the SAME choice modal as the mana branch above and
    // must bind `~` to the same object, or one row renders "Sacrifice Ghost Quarter" while
    // the next renders "Sacrifice ~". Both halves leak in the live dump (29 abilities in the
    // cost text, 27 in the effect text, e.g. "{T}: ~ deals 1 damage to any target.").
    const label = renderDescription(abilityLabel(ability), object.name);
    const description = ability?.description
      ? renderDescription(stripCostPrefix(ability.description), object.name)
      : undefined;
    return { label, description };
  }
  if (action.type === "CastSpell") {
    return { label: `Cast ${object.name}` };
  }
  if (action.type === "CastPreparedCopy") {
    const spellName = object.back_face?.name ?? "prepared spell";
    return {
      label: `Cast ${spellName}`,
      description: `Cast a copy of ${spellName}. ${object.name} becomes unprepared.`,
    };
  }
  if (action.type === "Foretell") {
    const foretellKeyword = object.keywords.find(
      (k): k is { Foretell: ManaCost } => typeof k === "object" && "Foretell" in k,
    );
    const costSymbols = foretellKeyword
      ? manaCostToShards(foretellKeyword.Foretell).map((s) => `{${s}}`).join("")
      : "";
    return {
      label: "Foretell {2}",
      description: costSymbols
        ? `Pay {2} and exile this card. Cast it on a later turn for ${costSymbols}.`
        : "Pay {2} and exile this card. Cast it on a later turn for its foretell cost.",
    };
  }
  if (action.type === "PlayLand") {
    const landFaceName = object.card_types.core_types.includes("Land")
      ? object.name
      : object.back_face?.name ?? object.name;
    return { label: `Play ${landFaceName}`, description: "Play this card as a land" };
  }
  // CR 702.122a: Crew N — read N from the engine-provided keyword.
  if (action.type === "CrewVehicle") {
    const n = getCrewPower(object.keywords);
    return {
      label: n != null ? `Crew ${n}` : "Crew",
      description: n != null
        ? `Tap any number of other creatures you control with total power ${n} or greater.`
        : "Tap creatures to crew this Vehicle.",
    };
  }
  // CR 702.184a: Station — single-creature cost; per-creature counter count.
  if (action.type === "ActivateStation") {
    return {
      label: "Station",
      description:
        "Tap another untapped creature you control; put charge counters equal to its power on this Spacecraft.",
    };
  }
  // CR 702.171a: Saddle N.
  if (action.type === "SaddleMount") {
    const n = getSaddlePower(object.keywords);
    return {
      label: n != null ? `Saddle ${n}` : "Saddle",
      description: n != null
        ? `Tap any number of other untapped creatures you control with total power ${n} or greater.`
        : "Tap creatures to saddle this Mount.",
    };
  }
  // CR 702.6a: Equip — target a creature you control.
  if (action.type === "Equip") {
    return {
      label: "Equip",
      description: "Attach this Equipment to target creature you control.",
    };
  }
  // CR 709.5e: unlocking pays the mana cost of a LOCKED half, so the offer has
  // to say WHICH half and what it costs — with two locked doors the two entries
  // are otherwise indistinguishable. CR 709.5b + CR 707.2: the half identities
  // are engine-published (`DerivedViews::room_half_identities`) and already
  // resolved through the COPIED halves for a permanent that copies a Room; its
  // own printed card carries neither the name nor the cost, and printed order
  // is not the frontend's to derive.
  if (action.type === "UnlockRoomDoor") {
    const halves = roomHalfIdentities?.[String(action.data.object_id)];
    const half = action.data.door === "Right" ? halves?.right : halves?.left;
    if (half == null) {
      // No published halves (face-down, CR 708.2a, or an older host): stay
      // honest rather than name a half we were not told about.
      return { label: i18n.t("game:gamePage.abilityChoice.unlockThisDoor") };
    }
    // No description: the label already carries the only two things the player
    // chooses between, and CR 709.5e's timing ("as a sorcery, main phase, empty
    // stack") is a legality the ENGINE enforces — the offer does not appear
    // otherwise. Restating an enforced rule in the menu is noise, not clarity.
    const costSymbols = manaCostToShards(half.mana_cost)
      .map((shard) => `{${shard}}`)
      .join("");
    return {
      label: costSymbols
        ? i18n.t("game:gamePage.abilityChoice.unlockHalfWithCost", {
          name: half.name,
          cost: costSymbols,
        })
        : i18n.t("game:gamePage.abilityChoice.unlockHalf", { name: half.name }),
    };
  }
  // CR 804.2 + CR 809.3b: Deploy Creatures in Emperor games.
  if (action.type === "DeployCreature") {
    return {
      label: i18n.t("game:gamePage.abilityChoice.deployCreature", {
        player: action.data.recipient + 1,
      }),
    };
  }
  return { label: "Tap for Mana" };
}

/** Format a SerializedAbilityCost (same shape as SerializedCost but from the AdditionalCost type). */
export function formatAbilityCost(cost: SerializedAbilityCost): string {
  return formatCost(cost);
}

/**
 * A single option in the OptionalCostChoice modal. `id` is the option's index
 * in the engine's `optional_cost_options` order, so `Choice` (any number of
 * alternatives), `Optional`, `Kicker` and `Required` all dispatch
 * `DecideOptionalCost { index }` with the id they render.
 */
export interface AdditionalCostOption {
  id: string;
  label: string;
  description?: string;
}

/**
 * Build the title + pay/decline options for the OptionalCostChoice modal.
 *
 * `timesKicked` is the engine-provided count of repeatable payments already
 * paid for this spell (`WaitingFor::OptionalCostChoice::times_kicked`). It
 * affects multikicker and repeatable optional additional-cost prompts.
 * The decline copy never says "skip"/"cancel" — declining the kicker
 * *completes* the cast (CR 601.2h), it does not abort it.
 */
export function additionalCostChoices(
  cost: AdditionalCost,
  timesKicked = 0,
  origin?: string,
): { title: string; options: AdditionalCostOption[] } {
  switch (cost.type) {
    case "Optional": {
      const operand = cost.data?.cost;
      if (!operand || typeof operand.type !== "string"
        || (operand.type === "Mana" && !isDisplayableManaCost(operand.cost))) {
        // Older saves can still be waiting for an unpayable replicate cost.
        // Preserve the engine's decline index without formatting a mana price.
        const restoredReplicate = origin === "Replicate" && operand?.type === "Mana"
          && typeof operand.cost === "object" && operand.cost !== null
          && "type" in operand.cost && operand.cost.type === "NoCost";
        return {
          title: i18n.t("game:cardChoice.discard.reason.additionalCost"),
          options: restoredReplicate ? [{ id: "1", label: i18n.t("game:optionalCost.replicate.decline") }] : [],
        };
      }
      if (origin === "Replicate" && cost.data.cost.type !== "Mana") {
        return {
          title: timesKicked > 0
            ? i18n.t("game:optionalCost.replicate.again", { times: timesKicked })
            : i18n.t("game:optionalCost.replicate.title"),
          options: [
            { id: "0", label: formatAbilityCost(cost.data.cost) },
            { id: "1", label: i18n.t("game:optionalCost.replicate.decline") },
          ],
        };
      }
      const label = formatAbilityCost(cost.data.cost);
      if (cost.data.repeatable) {
        if (timesKicked > 0) {
          return {
            title: `Additional cost — paid ${timesKicked}×. Pay ${label} again?`,
            options: [
              { id: "0", label: `Pay ${label} again` },
              {
                id: "1",
                label: `Done — finish casting (paid ${timesKicked}×)`,
                description: "Stop paying this additional cost and pay the total cost.",
              },
            ],
          };
        }
        return {
          title: `Pay additional cost: ${label}?`,
          options: [
            {
              id: "0",
              label: `Pay ${label}`,
              description: "You'll be asked again so you can pay it multiple times.",
            },
            {
              id: "1",
              label: "Cast without paying",
              description: "Finish casting now with 0 payments.",
            },
          ],
        };
      }
      return {
        title: `Pay additional cost: ${label}?`,
        options: [
          { id: "0", label: `Pay ${label}` },
          { id: "1", label: "Skip" },
        ],
      };
    }
    case "Kicker": {
      const first = cost.data.costs[0];
      const label = first && (first.type !== "Mana" || isDisplayableManaCost(first.cost))
        ? formatAbilityCost(first) : "kicker";
      if (timesKicked > 0) {
        // CR 702.33c/d: repeatable multikicker re-prompt — the spell has
        // already been kicked `timesKicked` times.
        return {
          title: `Multikicker — kicked ${timesKicked}×. Pay ${label} again?`,
          options: [
            { id: "0", label: `Pay ${label} — kick again` },
            {
              id: "1",
              label: `Done — finish casting (kicked ${timesKicked}×)`,
              description: "Stop kicking and pay the total cost.",
            },
          ],
        };
      }
      // First prompt (timesKicked === 0).
      const repeatable = cost.data.repeatable;
      return {
        title: repeatable
          ? `Multikicker — pay ${label} to kick this spell?`
          : `Kicker — pay ${label} to kick this spell?`,
        options: [
          {
            id: "0",
            label: `Pay ${label} — kick it`,
            description: repeatable
              ? "Adds a kicker. You'll be asked again so you can kick multiple times."
              : "Adds a kicker to this spell.",
          },
          {
            id: "1",
            label: "Cast without kicking",
            description: "Finish casting now with 0 kickers — the spell still resolves.",
          },
        ],
      };
    }
    // A required cost has a single option (index 0); cancelling the cast is
    // the modal's close affordance (`CancelCast`), not a `DecideOptionalCost`.
    case "Required":
      return {
        title: `Pay additional cost: ${formatAbilityCost(cost.data)}`,
        options: [{ id: "0", label: `Pay ${formatAbilityCost(cost.data)}` }],
      };
    case "Choice": {
      const choiceOptions = cost.data.map((c, i) => ({
        id: String(i),
        label: formatAbilityCost(c),
      }));
      return {
        title: i18n.t("game:optionalCost.choose"),
        options: choiceOptions,
      };
    }
  }
}

/** Strip the leading cost prefix from Oracle text (e.g. "[+2]: Draw a card." → "Draw a card.") */
export function stripCostPrefix(text: string): string {
  // Bracket format: [+2]: ..., [−1]: ..., [0]: ...
  const bracketMatch = text.match(/^\[.*?\]:\s*/);
  if (bracketMatch) return text.slice(bracketMatch[0].length);
  // Bare format: +2: ..., −1: ..., 0: ...
  const bareMatch = text.match(/^[+\-−–]?\d+:\s*/);
  if (bareMatch) return text.slice(bareMatch[0].length);
  // Mana/tap cost prefix: {T}, {2}{B}: ...
  const costMatch = text.match(/^[^:]+:\s*/);
  if (costMatch) return text.slice(costMatch[0].length);
  return text;
}

/**
 * CR 121.1 + CR 702.24a: label the draw an unless-payment prompt asks for from
 * the engine-resolved count and repetition (`derived.unless_draw_cost`); the
 * cost AST is never decoded here.
 */
export function unlessDrawCostLabel(draw: UnlessDrawCostView): string {
  const instruction = draw.cards === 1
    ? i18n.t("game:gamePage.cost.draw")
    : i18n.t("game:gamePage.cost.drawCount", { count: draw.cards });
  return draw.instructions > 1 ? `${instruction} × ${draw.instructions}` : instruction;
}

/**
 * CR 702.24a: whether the open unless-payment prompt offers a decline. The
 * engine reports the stage (`derived.unless_draw_cost.stage`): a repeated draw
 * payment that is already partly performed only continues.
 */
export function unlessPaymentCanBeDeclined(draw: UnlessDrawCostView | undefined): boolean {
  return draw?.stage !== "Continuing";
}
