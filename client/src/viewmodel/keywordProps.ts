import type { Keyword, KeywordOriginView, ManaCost } from "../adapter/types";
import i18n from "../i18n";
import { SHARD_ABBREVIATION, formatEnergyCost, formatKnownCost, formatTapOneCost } from "./costLabel";

/**
 * Standard reminder text for common keywords, keyed by the display name
 * returned by getKeywordName(). Used as title/tooltip text in the UI.
 */
const KEYWORD_REMINDER_TEXT: Partial<Record<string, string>> = {
  "Flying":        "Can't be blocked except by creatures with flying or reach.",
  "Reach":         "Can block creatures with flying.",
  "First Strike":  "Deals combat damage before creatures without first strike.",
  "Double Strike": "Deals both first-strike and regular combat damage.",
  "Deathtouch":    "Any amount of damage it deals to a creature is enough to destroy it.",
  "Trample":       "Excess combat damage is dealt to the player or planeswalker it's attacking.",
  "Lifelink":      "Damage it deals also causes its controller to gain that much life.",
  "Vigilance":     "Attacking doesn't cause this creature to tap.",
  "Haste":         "Can attack and activate {T} abilities the turn it enters the battlefield.",
  "Menace":        "Can't be blocked except by two or more creatures.",
  "Defender":      "Can't attack.",
  "Hexproof":      "Can't be the target of spells or abilities your opponents control.",
  "Shroud":        "Can't be the target of spells or abilities.",
  "Indestructible": "'Destroy' effects and lethal damage don't destroy this permanent.",
  "Ward":          "Whenever this becomes the target of a spell or ability an opponent controls, counter it unless that player pays the ward cost.",
  "Protection":    "Can't be blocked, targeted, dealt damage, enchanted, or equipped by anything with the stated quality.",
  "Flash":         "Can be cast any time you could cast an instant.",
  "Crew":          "Tap creatures you control with total power at least the crew value to make this Vehicle an artifact creature until end of turn.",
  "Saddle":        "Tap creatures you control with total power at least the saddle value to saddle this Mount. Activate only as a sorcery.",
  "Persist":       "When put into the graveyard from the battlefield with no -1/-1 counters, returns with a -1/-1 counter.",
  "Undying":       "When put into the graveyard from the battlefield with no +1/+1 counters, returns with a +1/+1 counter.",
  "Cascade":       "When cast, exile cards from your library until you find a cheaper nonland card and cast it for free.",
  "Convoke":       "Tap your creatures to help pay this spell's mana cost.",
  "Delve":         "Exile cards from your graveyard to pay {1} each while casting this.",
  "Prowess":       "Gets +1/+1 until end of turn whenever you cast a noncreature spell.",
  "Riot":          "Enters with your choice of a +1/+1 counter or haste.",
  "Phasing":       "Phases in or out before your untap step. While phased out, treated as nonexistent.",
  "Regenerate":    "The next time this would be destroyed this turn, tap it and remove all damage instead.",
  "Dredge":        "When you would draw, you may mill cards equal to its dredge value and return this card from your graveyard to your hand.",
  "Flashback":     "Cast from your graveyard for its flashback cost, then exile it.",
  "Cycling":       "Discard this card: draw a card.",
  "Kicker":        "You may pay an additional kicker cost for an enhanced effect.",
  "Equip":         "Attach to target creature you control. Activate only as a sorcery.",
  "Morph":         "Cast face down as a 2/2 creature for {3}. Turn face up for its morph cost.",
  "Megamorph":     "Cast face down as a 2/2 creature for {3}. Turn face up for its megamorph cost to also put a +1/+1 counter on it.",
  "Ninjutsu":      "Return an unblocked attacker you control to hand: put this card onto the battlefield tapped and attacking.",
  "Bushido":       "Gets +N/+N until end of turn whenever it blocks or becomes blocked.",
  "Annihilator":   "Whenever this attacks, the defending player sacrifices that many permanents.",
  "Shadow":        "Can only block or be blocked by creatures with shadow.",
  "Skulk":         "Can't be blocked by creatures with greater power.",
  "Madness":       "If you discard this card, you may cast it for its madness cost instead.",
  "Escape":        "Cast from your graveyard for its escape cost by also exiling other cards from your graveyard.",
  "Mayhem":        "Cast from your graveyard for its mayhem cost if you discarded it this turn.",
  "Evoke":         "Cast for its evoke cost and sacrifice it when it enters the battlefield.",
  "Embalm":        "Exile from your graveyard: create a white Zombie token copy of this card.",
  "Eternalize":    "Exile from your graveyard: create a 4/4 black Zombie token copy of this card.",
  "Foretell":      "Pay {2} during your turn to exile face down. Cast for its foretell cost on a later turn.",
  "Dash":          "Cast for its dash cost to give it haste, returning it to your hand at the next end step.",
  "Mutate":        "Cast for its mutate cost below or above a non-Human creature you own to merge.",
  "Overload":      "Cast for its overload cost to affect all valid targets instead of one.",
  "Spectacle":     "Can be cast for its spectacle cost if an opponent lost life this turn.",
  "Surge":         "Can be cast for its surge cost if you or a teammate has cast another spell this turn.",
  "Emerge":        "Cast by sacrificing a creature and reducing its cost by that creature's mana value.",
  "Awaken":        "Cast for its awaken cost to also put +1/+1 counters on a target land and make it a 0/0 creature.",
  "Renown":        "When this deals combat damage to a player, if not yet renowned, put +1/+1 counters on it and it becomes renowned.",
  "Fabricate":     "When this enters the battlefield, put +1/+1 counters on it or create that many 1/1 Servo artifact creature tokens.",
  "Modular":       "Enters with +1/+1 counters. When it dies, put its counters on a target artifact creature.",
  "Graft":         "Enters with +1/+1 counters. Whenever another creature enters, you may move a counter from this to it.",
  "Fading":        "Enters with fade counters. At the beginning of your upkeep, remove one. Sacrifice it when the last is removed.",
  "Vanishing":     "Enters with time counters. At the beginning of your upkeep, remove one. Sacrifice it when the last is removed.",
  "Bloodthirst":   "Enters with +1/+1 counters if an opponent was dealt damage this turn.",
  "Poisonous":     "Whenever this deals combat damage to a player, that player gets poison counters.",
  "Toxic":         "Whenever this deals combat damage to a player, that player gets poison counters.",
  "Buyback":       "Pay the buyback cost to return this card to your hand instead of the graveyard after casting.",
  "Echo":          "At the beginning of your upkeep, if this entered since your last upkeep, sacrifice it unless you pay its echo cost.",
  "Scavenge":      "Exile this from your graveyard: put +1/+1 counters on target creature equal to this card's power.",
  "Unearth":       "Return from your graveyard to the battlefield with haste. Exile it at end of turn or if it would leave.",
  "Split Second":  "While this is on the stack, players can't cast spells or activate non-mana abilities.",
  "Totem Armor":   "If enchanted permanent would be destroyed, instead remove all damage from it and destroy this aura.",
  "Living Weapon": "Enters the battlefield attached to a 0/0 black Germ token.",
  "Banding":       "Creatures with banding can form a band when attacking or blocking; you assign damage for the band.",
  "Affinity":      "This spell costs {1} less to cast for each relevant permanent you control.",
  "Tribute":       "As this enters the battlefield, an opponent may put +1/+1 counters on it; if they don't, you get a triggered effect.",
  "Devour":        "As this enters, you may sacrifice any number of permanents with the stated quality (creatures if no quality is stated). It enters with the stated number of +1/+1 counters for each one sacrificed this way.",
  "Amplify":       "As this enters, reveal creature cards in hand to put +1/+1 counters on it.",
  "Soulshift":     "When this dies, return target Spirit card with lesser mana value from your graveyard to your hand.",
  "Prowl":         "If a creature of the relevant type dealt combat damage this turn, you may cast this for its prowl cost.",
  "Backup":        "When this enters, put a +1/+1 counter on target creature. That creature gains the listed ability until end of turn.",
  "Offspring":     "Pay the offspring cost as you cast this to also create a 1/1 token copy.",
  "Disguise":      "Cast face down as a 2/2 for {3} with ward {2}. Turn face up for its disguise cost.",
  "Plot":          "Pay this card's plot cost to exile it. Cast it for free on a later turn.",
  "Impending":     "Cast for its impending cost with time counters. It isn't a creature until the last counter is removed.",
  "Double Team":   "When this attacks, if not yet doubled, exile and return it to your hand, then create a token copy.",
};

/**
 * Returns the reminder text for a keyword, or null if none is defined.
 * Parameterized keywords (Ward, Protection, etc.) get their reminder text
 * by name only — the cost/qualifier is already part of the display text.
 */
export function getKeywordReminderText(kw: Keyword): string | null {
  return KEYWORD_REMINDER_TEXT[getKeywordName(kw)] ?? null;
}

/**
 * Keyword display name (as returned by `getKeywordName`) → mana-font
 * `ms-ability-*` glyph class. Every value here is verified to exist as a
 * selector in `mana-font/css/mana.css` by the guardrail test; keywords with no
 * shipped glyph are simply absent and fall back to their text chip. Keys are
 * the human display names so both bare-string keywords ("Flying") and
 * parameterized ones ({ Ward: … } → "Ward") resolve through one lookup.
 */
export const KEYWORD_ICON_CLASS: Record<string, string> = {
  // Evergreen / combat
  "Flying": "ms-ability-flying",
  "Reach": "ms-ability-reach",
  "First Strike": "ms-ability-first-strike",
  "Double Strike": "ms-ability-double-strike",
  "Deathtouch": "ms-ability-deathtouch",
  "Trample": "ms-ability-trample",
  "Lifelink": "ms-ability-lifelink",
  "Vigilance": "ms-ability-vigilance",
  "Haste": "ms-ability-haste",
  "Menace": "ms-ability-menace",
  "Defender": "ms-ability-defender",
  "Hexproof": "ms-ability-hexproof",
  "Shroud": "ms-ability-shroud",
  "Indestructible": "ms-ability-indestructible",
  "Ward": "ms-ability-ward",
  "Protection": "ms-ability-protection",
  "Flash": "ms-ability-flash",
  "Prowess": "ms-ability-prowess",
  "Skulk": "ms-ability-skulk",
  "Fear": "ms-ability-fear",
  "Infect": "ms-ability-infect",
  "Intimidate": "ms-ability-intimidate",
  "Changeling": "ms-ability-changeling",
  "Totem Armor": "ms-ability-totem-armor",
  "Enchant": "ms-ability-enchant",
  // Set / supplemental mechanics
  "Adapt": "ms-ability-adapt",
  "Afflict": "ms-ability-afflict",
  "Afterlife": "ms-ability-afterlife",
  "Amass": "ms-ability-amass",
  "Annihilator": "ms-ability-annihilator",
  "Ascend": "ms-ability-ascend",
  "Backup": "ms-ability-backup",
  "Bargain": "ms-ability-bargain",
  "Battle Cry": "ms-ability-battle-cry",
  "Blitz": "ms-ability-blitz",
  "Boast": "ms-ability-boast",
  "Casualty": "ms-ability-casualty",
  "Channel": "ms-ability-channel",
  "Cleave": "ms-ability-cleave",
  "Cloak": "ms-ability-cloak",
  "Companion": "ms-ability-companion",
  "Convoke": "ms-ability-convoke",
  "Craft": "ms-ability-craft",
  "Crew": "ms-ability-crew",
  "Cycling": "ms-ability-cycling",
  "Delve": "ms-ability-delve",
  "Discover": "ms-ability-discover",
  "Disguise": "ms-ability-disguise",
  "Disturb": "ms-ability-disturb",
  "Embalm": "ms-ability-embalm",
  "Enlist": "ms-ability-enlist",
  "Enrage": "ms-ability-enrage",
  "Escape": "ms-ability-escape",
  "Eternalize": "ms-ability-eternalize",
  "Evolve": "ms-ability-evolve",
  "Exalted": "ms-ability-exalted",
  "Exploit": "ms-ability-exploit",
  "Fabricate": "ms-ability-fabricate",
  "Fading": "ms-ability-fading",
  "Forage": "ms-ability-forage",
  "Foretell": "ms-ability-foretell",
  "Goad": "ms-ability-goad",
  "Haunt": "ms-ability-haunt",
  "Hideaway": "ms-ability-hideaway",
  "Impending": "ms-ability-impending",
  "Improvise": "ms-ability-improvise",
  "Ingest": "ms-ability-ingest",
  "Jumpstart": "ms-ability-jumpstart",
  "Kicker": "ms-ability-kicker",
  "Learn": "ms-ability-learn",
  "Mentor": "ms-ability-mentor",
  "Morph": "ms-ability-morph",
  "Mutate": "ms-ability-mutate",
  "Ninjutsu": "ms-ability-ninjutsu",
  "Offspring": "ms-ability-offspring",
  "Outlast": "ms-ability-outlast",
  "Plot": "ms-ability-plot",
  "Prototype": "ms-ability-prototype",
  "Read Ahead": "ms-ability-read-ahead",
  "Reconfigure": "ms-ability-reconfigure",
  "Regenerate": "ms-ability-regenerate",
  "Riot": "ms-ability-riot",
  "Saddle": "ms-ability-saddle",
  "Soulshift": "ms-ability-soulshift",
  "Spectacle": "ms-ability-spectacle",
  "Spree": "ms-ability-spree",
  "Survival": "ms-ability-survival",
  "Suspect": "ms-ability-suspect",
  "Toxic": "ms-ability-toxic",
  "Training": "ms-ability-training",
  "Undying": "ms-ability-undying",
  "Unearth": "ms-ability-unearth",
};

/**
 * Resolve a keyword to its mana-font `ms-ability-*` glyph class, or null when
 * no glyph is shipped for it. Keyed off `getKeywordName` so parameterized
 * keywords (Ward {2}, Protection from red) resolve by their base name.
 */
export function getKeywordIconClass(kw: Keyword): string | null {
  return KEYWORD_ICON_CLASS[getKeywordName(kw)] ?? null;
}

/** Combat-relevant keywords displayed first, in this order. */
const KEYWORD_DISPLAY_ORDER: string[] = [
  "Flying", "First Strike", "Double Strike", "Deathtouch", "Trample",
  "Lifelink", "Vigilance", "Haste", "Reach", "Menace", "Defender",
  "Hexproof", "Indestructible", "Ward", "Flash",
];

/** PascalCase names that don't split naturally. */
const NAME_OVERRIDES: Record<string, string> = {
  EtbCounter: "ETB Counter",
  LivingWeapon: "Living Weapon",
  JobSelect: "Job Select",
  LivingMetal: "Living Metal",
  TotemArmor: "Totem Armor",
  SplitSecond: "Split Second",
  DoubleTeam: "Double Team",
  ReadAhead: "Read Ahead",
  WebSlinging: "Web-Slinging",
  LevelUp: "Level Up",
};

/**
 * CR 702.16a + CR 205.2: a protection card type arrives as the noun phrase the
 * card prints ("artifacts", "sorceries") and is shown as is. Only a card type
 * chosen during the game arrives as a singular word (the engine's
 * `CoreType::protection_quality_str`), and it reads as its plural.
 */
const PROTECTION_CHOSEN_CARD_TYPE_PLURALS: ReadonlyMap<string, string> = new Map([
  ["artifact", "artifacts"],
  ["creature", "creatures"],
  ["enchantment", "enchantments"],
  ["instant", "instants"],
  ["sorcery", "sorceries"],
  ["planeswalker", "planeswalkers"],
  ["land", "lands"],
]);

/** Split PascalCase into words: "FirstStrike" -> "First Strike". */
function splitPascalCase(s: string): string {
  return NAME_OVERRIDES[s] ?? s.replace(/([a-z])([A-Z])/g, "$1 $2");
}

/**
 * Extract the N parameter from a Crew(N) keyword on this object, or null if
 * the object has no Crew keyword. Mirrors the Saddle accessor below.
 *
 * CR 702.122a — Crew is parameterized: "Crew N" gates which creature subsets
 * can pay the cost. The frontend reads this for the modal label only.
 */
export function getCrewPower(keywords: Keyword[]): number | null {
  for (const kw of keywords) {
    if (typeof kw === "object" && kw !== null && "Crew" in kw) {
      const value = (kw as Record<string, unknown>).Crew;
      // CR 702.122: Crew carries `{ power, once_per_turn }`.
      if (typeof value === "object" && value !== null && "power" in value) {
        const power = (value as Record<string, unknown>).power;
        if (typeof power === "number") return power;
      }
    }
  }
  return null;
}

/**
 * Extract the N parameter from a Saddle(N) keyword on this object, or null if
 * the object has no Saddle keyword. CR 702.171a parameterized keyword.
 */
export function getSaddlePower(keywords: Keyword[]): number | null {
  for (const kw of keywords) {
    if (typeof kw === "object" && kw !== null && "Saddle" in kw) {
      const value = (kw as Record<string, unknown>).Saddle;
      if (typeof value === "number") return value;
    }
  }
  return null;
}

/**
 * CR 702.73a: Changeling makes an object every creature type. The engine
 * expands the object's subtypes to the full creature-type list at layer
 * evaluation; the display layer uses this to collapse that list to "Changeling"
 * rather than rendering the overflow wall of types. Changeling serializes as the
 * simple string keyword "Changeling".
 */
export function isChangeling(keywords: Keyword[]): boolean {
  return keywords.includes("Changeling");
}

/** Extract the display name from a Keyword value. */
export function getKeywordName(kw: Keyword): string {
  if (typeof kw === "string") return splitPascalCase(kw);
  const key = Object.keys(kw)[0];
  if (key === "Unknown") return String(kw[key]);
  if (key === "Typecycling") {
    const subtype = kw[key]?.subtype ?? "";
    return `${subtype}cycling`;
  }
  // CR 702.124: Partner family — variant-specific display names
  if (key === "Partner") {
    const partnerVal = (kw as Record<string, unknown>)[key] as { type?: string } | null;
    switch (partnerVal?.type) {
      case "FriendsForever": return "Friends Forever";
      case "CharacterSelect": return "Character Select";
      case "DoctorsCompanion": return "Doctor's Companion";
      case "ChooseABackground": return "Choose a Background";
    }
  }
  return splitPascalCase(key);
}

/**
 * Format a ManaCost for keyword display.
 *
 * ManaCost is internally tagged (`#[serde(tag = "type")]`), e.g.
 * `{ type: "Cost", shards: ["Red"], generic: 2 }` → "{2}{R}".
 */
export function formatKeywordManaCost(cost: ManaCost): string {
  switch (cost.type) {
    case "NoCost":
      return "{0}";
    case "Cost": {
      const parts: string[] = [];
      if (cost.generic) parts.push(`{${cost.generic}}`);
      for (const shard of cost.shards) {
        parts.push(`{${SHARD_ABBREVIATION[shard] ?? shard}}`);
      }
      return parts.join("") || "{0}";
    }
    case "SelfManaCost":
      return i18n.t("game:keywordDetail.selfManaCost");
    case "SelfManaValue":
      return i18n.t("game:keywordDetail.selfManaValue");
    case "SelfManaCostReduced":
      return i18n.t("game:keywordDetail.manaCostReduced", { reduction: `{${cost.reduction}}` });
  }
}

/** Keywords whose payload is a bare ManaCost. */
const MANA_COST_KEYWORDS = new Set([
  "Unearth", "Reconfigure", "Kicker", "Equip", "Ninjutsu", "CommanderNinjutsu",
  "Prowl", "Megamorph", "Mayhem", "Madness", "Miracle", "Dash",
  "Harmonize", "Foretell", "Mutate", "Disturb", "Overload",
  "Spectacle", "Surge", "Encore", "Outlast", "Scavenge", "Fortify",
  "Plot", "Offspring", "LevelUp", "Warp", "Sneak", "WebSlinging", "Squad",
  "Transmute", "Transfigure", "Recover", "Cleave",
  "MoreThanMeetsTheEye", "Freerunning", "Specialize",
]);

/**
 * Keywords whose payload is a `{ type: "Mana", data: ManaCost }` or
 * `{ type: "NonMana", data: AbilityCost }` cost (FlashbackCost and siblings).
 */
const MANA_OR_NON_MANA_COST_KEYWORDS = new Set([
  "Bestow", "Embalm", "Eternalize", "Cycling", "Flashback", "Escape", "Evoke",
  "Buyback", "Echo", "Blitz", "Entwine", "Morph",
]);

/** Keywords whose payload is an AbilityCost. */
const ABILITY_COST_KEYWORDS = new Set(["CumulativeUpkeep", "Escalate"]);

function formatManaOrNonManaCost(val: { type: string; data: unknown }): string | null {
  if (val.type === "Mana") return formatKeywordManaCost(val.data as ManaCost);
  return formatKeywordAbilityCost(val.data as KeywordAbilityCost);
}

type KeywordAbilityCost = Parameters<typeof formatKnownCost>[0];

/**
 * An AbilityCost as keyword detail. A Composite (all paid) or OneOf shows only
 * when every sub-cost can be shown, so a leg the client cannot render never
 * drops out of the text or turns into `formatCost`'s "Activate" fallback.
 */
function formatKeywordAbilityCost(cost: KeywordAbilityCost): string | null {
  // A sacrifice cost names what and how many permanents to sacrifice
  // ("Sacrifice two lands"), so it can render as detail instead of dropping to
  // null and hiding a mandatory cost.
  if (cost.type === "Sacrifice") return formatSacrificeCost(cost);
  if (cost.type === "Composite" || cost.type === "OneOf") {
    const legs = (cost.costs ?? []).map(formatKeywordAbilityCost);
    if (legs.length === 0 || !legs.every((leg): leg is string => leg !== null)) return null;
    return legs.join(cost.type === "Composite" ? ", " : " or ");
  }
  return formatKnownCost(cost);
}

/** Render a Sacrifice cost's count and target as keyword detail ("Sacrifice two lands"). */
function formatSacrificeCost(cost: { count?: unknown; target?: unknown }): string | null {
  const targetKey = formatSacrificeTargetKey(cost.target);
  if (!targetKey) return null;
  const count = typeof cost.count === "number" ? Math.max(cost.count, 1) : 1;
  return i18n.t(`game:keywordDetail.sacrifice${targetKey}`, { count });
}

/** Keyword target key for a Sacrifice cost ("Permanent", "Land", "Creature", "Artifact"). */
function formatSacrificeTargetKey(target: unknown): "Permanent" | "Land" | "Creature" | "Artifact" | null {
  if (typeof target === "object" && target !== null) {
    const t = target as { type?: string; type_filters?: unknown[] };
    if (t.type === "Typed") {
      const typeFilters = t.type_filters ?? [];
      const filters = typeFilters
        .filter((f): f is string => typeof f === "string" && f !== "Card" && f !== "Any");
      const relevantFilters = typeFilters.filter((f) => f !== "Card" && f !== "Any");
      // If there are type_filters but no renderable strings (e.g. Subtype objects),
      // the full restriction cannot be rendered — return null so the caller
      // falls back to null rather than silently dropping the detail.
      if (filters.length !== relevantFilters.length || filters.length !== 1) return null;
      const f = filters[0];
      if (f === "Land" || f === "Creature" || f === "Artifact" || f === "Permanent") {
        return f;
      }
      return null;
    }
    if (t.type === "Any") return "Permanent";
    return null;
  }
  return null;
}

/** CR 702.168a: DisguiseCost is untagged — a bare ManaCost, or `{ cost, reduction }`. */
function formatDisguiseCost(val: ManaCost | { cost: ManaCost }): string {
  return formatKeywordManaCost("type" in val ? val : val.cost);
}

/** Keywords parameterized with a u32. */
const U32_KEYWORDS = new Set([
  "Dredge", "Modular", "Renown", "Fabricate", "Annihilator", "Bushido",
  "Tribute", "Afterlife", "Fading", "Vanishing", "Rampage", "Absorb",
  "Hideaway", "Poisonous", "Bloodthirst", "Amplify", "Graft",
  "Devour", "Toxic", "Saddle", "Soulshift", "Backup", "Afflict", "StartingIntensity",
  "Frenzy", "Ripple", "Teamwork", "Casualty", "Discover",
]);

function formatQuantityKeywordDetail(val: unknown): string | null {
  if (typeof val === "number") return String(val);
  if (val && typeof val === "object" && "type" in val && val.type === "Fixed") {
    const value = (val as { value?: unknown }).value;
    return typeof value === "number" ? String(value) : null;
  }
  if (val && typeof val === "object" && "type" in val) return "X";
  return null;
}

/** Extract human-readable detail for parameterized keywords, or null. */
export function getKeywordDetail(kw: Keyword): string | null {
  if (typeof kw === "string") return null;
  const key = Object.keys(kw)[0];
  const val = kw[key];

  if (key === "Replicate") {
    if (val?.type === "TapOne") return formatTapOneCost(val.tap_display);
    if (val?.type === "PayEnergy") return formatEnergyCost(val.amount);
    return formatKeywordManaCost(val);
  }
  if (MANA_COST_KEYWORDS.has(key)) return formatKeywordManaCost(val);
  if (MANA_OR_NON_MANA_COST_KEYWORDS.has(key)) return formatManaOrNonManaCost(val);
  if (ABILITY_COST_KEYWORDS.has(key)) return formatKeywordAbilityCost(val);
  if (key === "Disguise") return formatDisguiseCost(val);
  // CR 702.119a: EmergeCost carries the mana cost beside the sacrifice filter.
  if (key === "Emerge") return formatKeywordManaCost(val.mana_cost);
  // Mana component only: Emerge's sacrifice filter and Craft's materials are not
  // rendered; a complete text would need an engine-provided string.
  if (key === "Typecycling" || key === "Craft") return formatKeywordManaCost(val.cost);
  // CR 702.62a + CR 107.3d: "Suspend N—{cost}" or "Suspend X—{X}{cost}".
  if (key === "Suspend") {
    const count = val.count.type === "X" ? "X" : val.count.data;
    return `${count}—${formatKeywordManaCost(val.cost)}`;
  }
  // CR 702.113a / CR 702.77a: "Awaken N—{cost}", "Reinforce N—{cost}".
  if (key === "Awaken" || key === "Reinforce") {
    return `${val.count}—${formatKeywordManaCost(val.cost)}`;
  }
  // CR 702.176a: "Impending N—{cost}".
  if (key === "Impending") return `${val.counters}—${formatKeywordManaCost(val.cost)}`;
  // CR 702.47a: "Splice onto [subtype] {cost}".
  if (key === "Splice") {
    return i18n.t("game:keywordDetail.spliceOnto", {
      subtype: val.subtype,
      cost: formatKeywordManaCost(val.cost),
    });
  }
  // CR 702.160a: "Prototype {cost} — P/T".
  if (key === "Prototype") {
    const cost = formatKeywordManaCost(val.cost);
    return val.power != null && val.toughness != null
      ? `${cost} — ${val.power}/${val.toughness}`
      : cost;
  }
  // Only a bare number prints as itself: Bloodthirst and Devour carry objects,
  // which would otherwise render as "[object Object]" in the marker details.
  if (U32_KEYWORDS.has(key) && typeof val === "number") return String(val);
  if (key === "Devour") return formatDevour(val);
  if (key === "HexproofFrom") return formatHexproofFrom(val);
  if (key === "Bloodthirst" && val && typeof val === "object") {
    return val.type === "Fixed" ? String(val.data) : "X";
  }
  if (key === "Offering" || key === "Champion" || key === "BandsWithOther") {
    return typeof val === "string" ? val : null;
  }

  // CR 702.122: Crew carries `{ power, once_per_turn }` — show the power.
  if (key === "Crew") {
    if (val && typeof val === "object" && "power" in val) {
      const power = (val as { power?: unknown }).power;
      return typeof power === "number" ? String(power) : null;
    }
    return null;
  }
  if (key === "Protection") return formatProtection(val);
  if (key === "Ward") return formatWard(val);
  if (key === "EtbCounter") {
    const ct = val?.counter_type ?? "unknown";
    const count = val?.count ?? 0;
    return `enters with ${count} ${formatCounterName(ct)} counter${count !== 1 ? "s" : ""}`;
  }
  if (key === "Mobilize") {
    return formatQuantityKeywordDetail(val);
  }
  if (key === "Firebending") {
    return formatQuantityKeywordDetail(val);
  }
  if (key === "Partner") {
    if (!val) return null;
    if (val.type === "With") return `with ${val.data}`;
    return null;
  }
  if (key === "Landwalk") return val;
  if (key === "Enchant" || key === "Companion") return null;

  return null;
}

/** The optional printed quality goes before the count. Creature is the unqualified form. */
function formatDevour(val: unknown): string | null {
  if (typeof val === "number") return String(val);
  if (!val || typeof val !== "object") return null;
  const { n, quality } = val as { n?: unknown; quality?: unknown };
  if (typeof n !== "number") return null;
  const leaf = quality && typeof quality === "object" && "Non" in quality ? quality.Non : quality;
  const word = quality === "Creature" || leaf === "Any" || leaf === "Card" || leaf === "Permanent"
    ? null
    : formatTypeFilterWord(quality);
  return word ? `${word} ${n}` : String(n);
}

/** HexproofFrom's card type payload already contains the plural. */
function formatHexproofFrom(val: unknown): string | null {
  if (!val || typeof val !== "object") return null;
  const { type, data } = val as { type?: unknown; data?: unknown };
  if (type === "ChosenColor") return "from chosen color";
  if (typeof data !== "string" || !data.trim()) return null;
  if (type === "Color" || type === "CardType") return `from ${data.toLowerCase()}`;
  if (type === "Quality") return `from ${data}`;
  return null;
}

function formatProtection(val: unknown): string {
  if (typeof val === "string") {
    if (val === "Multicolored") return "from multicolored";
    if (val === "ChosenColor") return "from chosen color";
    if (val === "ChosenPlayer") return "from chosen player";
    if (val === "RingBearers") return "from Ring-bearers";
    return `from ${val.toLowerCase()}`;
  }
  if (val && typeof val === "object") {
    const obj = val as Record<string, string>;
    if ("Color" in obj) return `from ${obj.Color.toLowerCase()}`;
    if ("CardType" in obj) {
      const cardType = obj.CardType.toLowerCase();
      return `from ${PROTECTION_CHOSEN_CARD_TYPE_PLURALS.get(cardType) ?? cardType}`;
    }
    if ("Quality" in obj) return `from ${obj.Quality}`;
    if ("Filter" in obj) return formatProtectionFilter(obj.Filter);
  }
  return "";
}

/**
 * CR 702.16a + CR 105 + CR 205.4: the word(s) one typed-filter property prints
 * as within a protection quality ("white", "nonlegendary", "multicolored",
 * "white or blue"), or null when the shape has no printed form here.
 */
function formatProtectionProperty(prop: unknown): string | null {
  if (!prop || typeof prop !== "object" || !("type" in prop)) return null;
  const { type } = prop;
  switch (type) {
    case "HasSupertype": {
      if (!("value" in prop) || typeof prop.value !== "string") return null;
      return prop.value.toLowerCase();
    }
    case "NotSupertype": {
      if (!("value" in prop) || typeof prop.value !== "string") return null;
      return `non${prop.value.toLowerCase()}`;
    }
    case "HasColor": {
      if (!("color" in prop) || typeof prop.color !== "string") return null;
      return prop.color.toLowerCase();
    }
    case "NotColor": {
      if (!("color" in prop) || typeof prop.color !== "string") return null;
      return `non${prop.color.toLowerCase()}`;
    }
    case "Not": {
      if (!("prop" in prop) || !prop.prop || typeof prop.prop !== "object") return null;
      const inner = prop.prop;
      if (!("type" in inner)) return null;
      if (inner.type !== "HasSupertype" && inner.type !== "HasColor") return null;
      const word = formatProtectionProperty(inner);
      return word === null ? null : `non${word}`;
    }
    case "AnyOf": {
      if (!("props" in prop) || !Array.isArray(prop.props) || prop.props.length === 0) {
        return null;
      }
      const words = prop.props.map(formatProtectionProperty);
      if (words.some((word) => word === null)) return null;
      return words.join(i18n.t("game:keywordDetail.protectionOr"));
    }
    case "ColorCount": {
      if (!("comparator" in prop) || !("count" in prop)) return null;
      const { comparator, count } = prop;
      if (typeof count !== "number") return null;
      if (comparator === "GE") {
        if (count === 1) return "colored";
        if (count === 2) return "multicolored";
        return null;
      }
      if (comparator === "EQ") {
        if (count === 0) return "colorless";
        if (count === 1) return "monocolored";
        if (count >= 2) return `${count}-colored`;
        return null;
      }
      return null;
    }
    default:
      return null;
  }
}

/** A single type or subtype, optionally negated; not a compound filter. */
function formatTypeFilterWord(filter: unknown): string | null {
  if (typeof filter === "string") return filter.toLowerCase();
  if (!filter || typeof filter !== "object") return null;
  if ("Subtype" in filter && typeof filter.Subtype === "string") return filter.Subtype;
  if (!("Non" in filter)) return null;
  const inner = filter.Non;
  if (typeof inner === "string") return `non${inner.toLowerCase()}`;
  if (inner && typeof inner === "object" && "Subtype" in inner && typeof inner.Subtype === "string") {
    return `non-${inner.Subtype}`;
  }
  return null;
}

function isOnStackProperty(prop: unknown): boolean {
  if (!prop || typeof prop !== "object") return false;
  const { type, zone } = prop as { type?: unknown; zone?: unknown };
  return type === "InZone" && zone === "Stack";
}

/** A caster-scoped "cast this turn" property has no printed form here. */
function isCastThisTurnByAnyoneProperty(prop: unknown): boolean {
  if (!prop || typeof prop !== "object") return false;
  const { type, caster } = prop as { type?: unknown; caster?: unknown };
  return type === "CastThisTurn" && caster === undefined;
}

/**
 * CR 702.16a: a typed protection quality prints the engine-provided property
 * and type words inside localized controller and protection templates. A shape
 * with no printed form here (a mana-value filter) prints nothing. A spell
 * quality (CR 112.1) prints the type line in the singular inside the localized
 * "spells" template. "Cast this turn" by any player is a localized relative
 * clause around the type line.
 */
function formatProtectionFilter(filter: unknown): string {
  if (!filter || typeof filter !== "object") return "";
  const typed = filter as {
    type?: string;
    type_filters?: unknown[];
    controller?: unknown;
    properties?: unknown[];
  };
  if (typed.type !== "Typed") return "";
  const words: string[] = [];
  let spells = false;
  let castThisTurn = false;
  for (const prop of typed.properties ?? []) {
    if (isOnStackProperty(prop)) {
      spells = true;
      continue;
    }
    if (isCastThisTurnByAnyoneProperty(prop)) {
      castThisTurn = true;
      continue;
    }
    const word = formatProtectionProperty(prop);
    if (word === null) return "";
    words.push(word);
  }
  const negations: string[] = [];
  const subtypes: string[] = [];
  const cardTypes: string[] = [];
  for (const typeFilter of typed.type_filters ?? []) {
    const word = formatTypeFilterWord(typeFilter);
    if (word === null) return "";
    if (typeof typeFilter === "string") cardTypes.push(word);
    else if (typeFilter && typeof typeFilter === "object" && "Subtype" in typeFilter && typeof typeFilter.Subtype === "string") subtypes.push(word);
    else negations.push(word);
  }
  const typeLine = [...negations, ...subtypes, ...cardTypes].join(" ");
  if (typeLine) {
    const plural = typeLine.endsWith("y") ? `${typeLine.slice(0, -1)}ies` : `${typeLine}s`;
    words.push(spells ? typeLine : plural);
  }
  let base = spells
    ? i18n.t("game:keywordDetail.protectionSpells", { quality: words.join(" ") }).trim()
    : words.join(" ");
  if (!base) return "";
  if (castThisTurn) {
    base = i18n.t("game:keywordDetail.protectionCastThisTurn", { quality: base }).trim();
  }
  let quality = base;
  if (typed.controller === "You") {
    quality = i18n.t("game:keywordDetail.protectionYouControl", { quality: base }).trim();
  } else if (typed.controller === "Opponent") {
    quality = i18n.t("game:keywordDetail.protectionOpponentsControl", { quality: base }).trim();
  } else if (typed.controller != null) {
    return "";
  }
  return quality ? i18n.t("game:keywordDetail.protectionFrom", { quality }) : "";
}

function formatWard(val: unknown): string {
  if (!val || typeof val !== "object") return "";
  const w = val as { type: string; data?: unknown };
  if (w.type === "Mana") return formatKeywordManaCost(w.data as ManaCost);
  if (w.type === "PayLife") return `pay ${w.data} life`;
  if (w.type === "Discard") {
    const d = w.data as
      | { count: number; filter: unknown; selection: "Chosen" | "Random" }
      | undefined;
    if (!d || d.filter != null) return "";
    return i18n.t(
      d.selection === "Random"
        ? "game:keywordDetail.wardDiscardAtRandom"
        : "game:keywordDetail.wardDiscard",
      { count: d.count },
    );
  }
  if (w.type === "Sacrifice") {
    const d = w.data as { count: number; filter: { type: string } } | undefined;
    if (d?.filter.type !== "Any") return "";
    const n = d?.count ?? 1;
    return n > 1 ? `sacrifice ${n} permanents` : "sacrifice a permanent";
  }
  if (w.type === "Waterbend") return `waterbend ${formatKeywordManaCost(w.data as ManaCost)}`;
  // CR 702.21a: a compound ward cost is every sub-cost, all paid, so it shows
  // only when every leg can be shown; one blank leg would hide a mandatory cost.
  if (w.type === "Compound") {
    const legs = (w.data as unknown[]).map(formatWard);
    return legs.every(Boolean) ? legs.join(", ") : "";
  }
  return "";
}

function formatCounterName(type: string): string {
  if (type === "P1P1") return "+1/+1";
  if (type === "M1M1") return "-1/-1";
  return type.toLowerCase();
}

/** Combine name + detail into a single display string. */
export function getKeywordDisplayText(kw: Keyword): string {
  const name = getKeywordName(kw);
  const detail = getKeywordDetail(kw);
  if (!detail) return name;
  return `${typeof kw !== "string" && "HexproofFrom" in kw ? "Hexproof" : name} ${detail}`;
}

export function getKeywordOriginText(origin: KeywordOriginView): string | undefined {
  switch (origin.kind) {
    case "printed": return i18n.t("game:markers.printed");
    case "granted": return origin.source_name
      ? i18n.t("game:preview.fromSource", { source: origin.source_name })
      : i18n.t("game:markers.granted");
    case "cloaked": return i18n.t("game:preview.fromCloak");
    case "disguised": return i18n.t("game:preview.fromDisguise");
    case "unknown": return i18n.t("game:preview.chosen.unknown");
  }
}

/** Compare keywords by combat relevance, then alphabetically. */
export function compareKeywords(a: Keyword, b: Keyword): number {
  const nameA = getKeywordName(a);
  const nameB = getKeywordName(b);
  const idxA = KEYWORD_DISPLAY_ORDER.indexOf(nameA);
  const idxB = KEYWORD_DISPLAY_ORDER.indexOf(nameB);
  const prioA = idxA >= 0 ? idxA : KEYWORD_DISPLAY_ORDER.length;
  const prioB = idxB >= 0 ? idxB : KEYWORD_DISPLAY_ORDER.length;
  return prioA - prioB || nameA.localeCompare(nameB);
}
