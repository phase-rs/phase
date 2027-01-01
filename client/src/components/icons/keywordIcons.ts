import type { Keyword } from "../../adapter/types";
import { getKeywordDetail } from "../../viewmodel/keywordProps";
import { KEYWORD_QUALITY_MANA_COLORS, type KeywordQuality, type KeywordQualityShape } from "./keywordQualityArt";
import { MARKER_ART, type MarkerArt } from "./markerArt";

export type KeywordIconSpec = MarkerArt;

// Line drawings for the small qualifier badge: large silhouettes, round
// 2-unit strokes, no texture.
export const QUALIFIER_PATHS: Record<string, string> = {
  Plains: "M3 18h18M5 13l4-3 4 3 6-3M14 4v3m-5-1 2 2m8-2-2 2",
  Island: "M3 18q4-4 9 0 5-4 9 0M7 12l5-8 5 8Z",
  Swamp: "M12 3v15M5 6l7 5 7-5M3 20q4-3 9 0 5-3 9 0",
  Mountain: "M2 20 10 4l4 7 3-4 5 13ZM7 10l3 2 3-2",
  Forest: "M12 2 4 12h4l-5 6h7v4h4v-4h7l-5-6h4Z",
  Snow: "M12 2v20M3 7l18 10M3 17 21 7M8 4l4 4 4-4M8 20l4-4 4 4",
  Filter: "M3 4h18l-7 9v7l-4 2v-9Z",
  ChosenCardName: "M4 4h16v16H4ZM8 16l4-8 4 8M10 13h4",
};

/** Exact wire variant inventory, including off-battlefield and digital keywords.
 * The test compares these keys to the engine's actual Rust enum, not a second
 * manually maintained fixture. Keep related variants on the same base glyph.
 */
export const KEYWORD_ICONS = {
  Flying: MARKER_ART.Flying,
  FirstStrike: MARKER_ART.FirstStrike,
  DoubleStrike: MARKER_ART.DoubleStrike,
  Trample: MARKER_ART.Trample,
  TrampleOverPlaneswalkers: MARKER_ART.TrampleOverPlaneswalkers,
  Deathtouch: MARKER_ART.Deathtouch,
  Lifelink: MARKER_ART.Lifelink,
  Vigilance: MARKER_ART.Vigilance,
  Haste: MARKER_ART.Haste,
  Reach: MARKER_ART.Reach,
  Defender: MARKER_ART.Defender,
  Menace: MARKER_ART.Menace,
  Indestructible: MARKER_ART.Indestructible,
  Hexproof: MARKER_ART.Hexproof,
  HexproofFrom: MARKER_ART.HexproofFrom,
  Shroud: MARKER_ART.Shroud,
  Flash: MARKER_ART.Flash,
  Fear: MARKER_ART.Fear,
  Intimidate: MARKER_ART.Intimidate,
  Skulk: MARKER_ART.Skulk,
  Shadow: MARKER_ART.Shadow,
  Horsemanship: MARKER_ART.Horsemanship,
  Wither: MARKER_ART.Wither,
  Infect: MARKER_ART.Infect,
  Afflict: MARKER_ART.Afflict,
  StartingIntensity: MARKER_ART.StartingIntensity,
  Prowess: MARKER_ART.Prowess,
  Undying: MARKER_ART.Undying,
  Persist: MARKER_ART.Persist,
  Cascade: MARKER_ART.Cascade,
  Exalted: MARKER_ART.Exalted,
  Flanking: MARKER_ART.Flanking,
  Evolve: MARKER_ART.Evolve,
  Extort: MARKER_ART.Extort,
  Exploit: MARKER_ART.Exploit,
  Explore: MARKER_ART.Explore,
  Ascend: MARKER_ART.Ascend,
  Storied: MARKER_ART.Storied,
  StartYourEngines: MARKER_ART.StartYourEngines,
  Dredge: MARKER_ART.Dredge,
  Modular: MARKER_ART.Modular,
  Renown: MARKER_ART.Renown,
  Fabricate: MARKER_ART.Fabricate,
  Annihilator: MARKER_ART.Annihilator,
  Bushido: MARKER_ART.Bushido,
  Frenzy: MARKER_ART.Frenzy,
  Tribute: MARKER_ART.Tribute,
  Soulbond: MARKER_ART.Soulbond,
  Unearth: MARKER_ART.Unearth,
  Convoke: MARKER_ART.Convoke,
  Waterbend: MARKER_ART.Waterbend,
  Delve: MARKER_ART.Delve,
  Devoid: MARKER_ART.Devoid,
  Changeling: MARKER_ART.Changeling,
  Phasing: MARKER_ART.Phasing,
  Battlecry: MARKER_ART.Battlecry,
  Decayed: MARKER_ART.Decayed,
  Unleash: MARKER_ART.Unleash,
  Riot: MARKER_ART.Riot,
  Afterlife: MARKER_ART.Afterlife,
  Enchant: MARKER_ART.Enchant,
  EtbCounter: MARKER_ART.EtbCounter,
  Reconfigure: MARKER_ART.Reconfigure,
  LivingWeapon: MARKER_ART.LivingWeapon,
  JobSelect: MARKER_ART.JobSelect,
  TotemArmor: MARKER_ART.TotemArmor,
  Bestow: MARKER_ART.Bestow,
  Embalm: MARKER_ART.Embalm,
  Eternalize: MARKER_ART.Eternalize,
  Fading: MARKER_ART.Fading,
  Vanishing: MARKER_ART.Vanishing,
  Protection: MARKER_ART.Protection,
  Kicker: MARKER_ART.Kicker,
  Cycling: MARKER_ART.Cycling,
  Flashback: MARKER_ART.Flashback,
  Ward: MARKER_ART.Ward,
  Equip: MARKER_ART.Equip,
  Landwalk: MARKER_ART.Landwalk,
  Rampage: MARKER_ART.Rampage,
  Absorb: MARKER_ART.Absorb,
  Crew: MARKER_ART.Crew,
  Partner: MARKER_ART.Partner,
  Companion: MARKER_ART.Companion,
  Ninjutsu: MARKER_ART.Ninjutsu,
  CommanderNinjutsu: MARKER_ART.CommanderNinjutsu,
  Prowl: MARKER_ART.Prowl,
  Morph: MARKER_ART.Morph,
  Megamorph: MARKER_ART.Megamorph,
  Mayhem: MARKER_ART.Mayhem,
  Madness: MARKER_ART.Madness,
  Miracle: MARKER_ART.Miracle,
  Dash: MARKER_ART.Dash,
  Emerge: MARKER_ART.Emerge,
  Escape: MARKER_ART.Escape,
  Harmonize: MARKER_ART.Harmonize,
  Evoke: MARKER_ART.Evoke,
  Foretell: MARKER_ART.Foretell,
  Mutate: MARKER_ART.Mutate,
  Disturb: MARKER_ART.Disturb,
  Disguise: MARKER_ART.Disguise,
  Blitz: MARKER_ART.Blitz,
  Overload: MARKER_ART.Overload,
  Spectacle: MARKER_ART.Spectacle,
  Surge: MARKER_ART.Surge,
  Encore: MARKER_ART.Encore,
  Buyback: MARKER_ART.Buyback,
  Casualty: MARKER_ART.Casualty,
  Echo: MARKER_ART.Echo,
  Entwine: MARKER_ART.Entwine,
  Outlast: MARKER_ART.Outlast,
  Scavenge: MARKER_ART.Scavenge,
  Reinforce: MARKER_ART.Reinforce,
  Fortify: MARKER_ART.Fortify,
  Prototype: MARKER_ART.Prototype,
  Plot: MARKER_ART.Plot,
  Craft: MARKER_ART.Craft,
  Offspring: MARKER_ART.Offspring,
  Impending: MARKER_ART.Impending,
  LevelUp: MARKER_ART.LevelUp,
  Affinity: MARKER_ART.Affinity,
  CumulativeUpkeep: MARKER_ART.CumulativeUpkeep,
  Banding: MARKER_ART.Banding,
  BandsWithOther: MARKER_ART.BandsWithOther,
  Epic: MARKER_ART.Epic,
  Fuse: MARKER_ART.Fuse,
  Gravestorm: MARKER_ART.Gravestorm,
  Haunt: MARKER_ART.Haunt,
  Hideaway: MARKER_ART.Hideaway,
  Improvise: MARKER_ART.Improvise,
  Ingest: MARKER_ART.Ingest,
  Melee: MARKER_ART.Melee,
  Mentor: MARKER_ART.Mentor,
  Myriad: MARKER_ART.Myriad,
  Provoke: MARKER_ART.Provoke,
  Rebound: MARKER_ART.Rebound,
  Retrace: MARKER_ART.Retrace,
  Ripple: MARKER_ART.Ripple,
  SplitSecond: MARKER_ART.SplitSecond,
  Storm: MARKER_ART.Storm,
  Suspend: MARKER_ART.Suspend,
  Totem: MARKER_ART.Totem,
  Warp: MARKER_ART.Warp,
  Sneak: MARKER_ART.Sneak,
  WebSlinging: MARKER_ART.WebSlinging,
  Mobilize: MARKER_ART.Mobilize,
  Gift: MARKER_ART.Gift,
  Discover: MARKER_ART.Discover,
  Spree: MARKER_ART.Spree,
  Tiered: MARKER_ART.Tiered,
  Ravenous: MARKER_ART.Ravenous,
  Daybound: MARKER_ART.Daybound,
  Nightbound: MARKER_ART.Nightbound,
  Enlist: MARKER_ART.Enlist,
  ReadAhead: MARKER_ART.ReadAhead,
  Compleated: MARKER_ART.Compleated,
  Conspire: MARKER_ART.Conspire,
  Demonstrate: MARKER_ART.Demonstrate,
  Dethrone: MARKER_ART.Dethrone,
  DoubleTeam: MARKER_ART.DoubleTeam,
  LivingMetal: MARKER_ART.LivingMetal,
  Poisonous: MARKER_ART.Poisonous,
  Bloodthirst: MARKER_ART.Bloodthirst,
  Amplify: MARKER_ART.Amplify,
  Graft: MARKER_ART.Graft,
  Devour: MARKER_ART.Devour,
  Toxic: MARKER_ART.Toxic,
  Saddle: MARKER_ART.Saddle,
  Teamwork: MARKER_ART.Teamwork,
  Soulshift: MARKER_ART.Soulshift,
  Backup: MARKER_ART.Backup,
  Squad: MARKER_ART.Squad,
  Typecycling: MARKER_ART.Typecycling,
  Firebending: MARKER_ART.Firebending,
  Splice: MARKER_ART.Splice,
  Bargain: MARKER_ART.Bargain,
  Sunburst: MARKER_ART.Sunburst,
  Champion: MARKER_ART.Champion,
  Training: MARKER_ART.Training,
  Assist: MARKER_ART.Assist,
  Augment: MARKER_ART.Augment,
  Aftermath: MARKER_ART.Aftermath,
  JumpStart: MARKER_ART.JumpStart,
  Cipher: MARKER_ART.Cipher,
  Transmute: MARKER_ART.Transmute,
  Transfigure: MARKER_ART.Transfigure,
  Escalate: MARKER_ART.Escalate,
  Recover: MARKER_ART.Recover,
  Cleave: MARKER_ART.Cleave,
  Undaunted: MARKER_ART.Undaunted,
  Paradigm: MARKER_ART.Paradigm,
  Station: MARKER_ART.Station,
  Replicate: MARKER_ART.Replicate,
  Awaken: MARKER_ART.Awaken,
  ForMirrodin: MARKER_ART.ForMirrodin,
  MoreThanMeetsTheEye: MARKER_ART.MoreThanMeetsTheEye,
  Freerunning: MARKER_ART.Freerunning,
  Increment: MARKER_ART.Increment,
  Specialize: MARKER_ART.Specialize,
  Offering: MARKER_ART.Offering,
  Unknown: MARKER_ART.Unknown,
} satisfies Record<string, KeywordIconSpec>;

export type KnownKeywordVariant = keyof typeof KEYWORD_ICONS;

export function keywordVariant(keyword: Keyword): string {
  return typeof keyword === "string" ? keyword : Object.keys(keyword)[0];
}

export function keywordIcon(keyword: Keyword): KeywordIconSpec {
  const variant = keywordVariant(keyword);
  return Object.prototype.hasOwnProperty.call(KEYWORD_ICONS, variant)
    ? KEYWORD_ICONS[variant as KnownKeywordVariant]
    : KEYWORD_ICONS.Unknown;
}

/** Table lookup that ignores inherited keys such as "constructor". */
function own<T>(table: Readonly<Record<string, T>>, key: string): T | undefined {
  return Object.prototype.hasOwnProperty.call(table, key) ? table[key] : undefined;
}

const QUALITY_COLOR: Record<string, KeywordQuality> = {
  white: "White",
  blue: "Blue",
  black: "Black",
  red: "Red",
  green: "Green",
};

const QUALITY_CARD_TYPE: Record<string, KeywordQuality> = {
  artifact: "Artifact",
  artifacts: "Artifact",
  creature: "Creature",
  creatures: "Creature",
  enchantment: "Enchantment",
  enchantments: "Enchantment",
  instant: "Instant",
  instants: "Instant",
  sorcery: "Sorcery",
  sorceries: "Sorcery",
  planeswalker: "Planeswalker",
  planeswalkers: "Planeswalker",
  land: "Land",
  lands: "Land",
};

const QUALITY_NAMED: Record<string, KeywordQuality> = {
  multicolored: "Multicolored",
  everything: "Everything",
  chosencolor: "ChosenColor",
  chosencardtype: "ChosenCardType",
  chosenplayer: "ChosenPlayer",
};

const QUALITY_WORD: Record<string, KeywordQuality> = {
  colorless: "Colorless",
  multicolored: "Multicolored",
};

function cardTypeWord(word: string): KeywordQuality | undefined {
  const direct = own(QUALITY_CARD_TYPE, word);
  if (direct) return direct;
  if (word.endsWith(" spells")) return own(QUALITY_CARD_TYPE, word.slice(0, -7));
  if (word.endsWith(" spell")) return own(QUALITY_CARD_TYPE, word.slice(0, -6));
  return undefined;
}

function cardTypeQuality(value: unknown): KeywordQuality | undefined {
  if (typeof value !== "string") return undefined;
  const quality = value.trim().toLowerCase();
  if (!quality) return undefined;
  const single = cardTypeWord(quality);
  if (single) return single;
  const parts = quality.split(/\s*,\s*(?:and\s+)?|\s+and\s+/).map((part) => part.trim()).filter(Boolean);
  if (parts.length >= 2 && parts.every((part) => cardTypeWord(part) !== undefined)) return "Several";
  return undefined;
}

function isSnowOnlyFilter(filter: unknown): boolean {
  if (!filter || typeof filter !== "object") return false;
  const typed = filter as {
    type?: unknown;
    type_filters?: unknown;
    controller?: unknown;
    properties?: unknown;
  };
  if (typed.type !== "Typed") return false;
  if (typed.type_filters !== undefined && (!Array.isArray(typed.type_filters) || typed.type_filters.length > 0)) return false;
  if (typed.controller != null) return false;
  if (!Array.isArray(typed.properties) || typed.properties.length !== 1) return false;
  const prop = typed.properties[0];
  if (!prop || typeof prop !== "object") return false;
  const { type, value } = prop as { type?: unknown; value?: unknown };
  return type === "HasSupertype" && typeof value === "string" && value.trim().toLowerCase() === "snow";
}

/** CR 112.1: "protection from instant/sorcery spells" draws the card-type art. */
function spellCardTypeQuality(filter: unknown): KeywordQuality | undefined {
  if (!filter || typeof filter !== "object") return undefined;
  const typed = filter as {
    type?: unknown;
    type_filters?: unknown;
    controller?: unknown;
    properties?: unknown;
  };
  if (typed.type !== "Typed" || typed.controller != null) return undefined;
  if (!Array.isArray(typed.type_filters) || typed.type_filters.length !== 1) return undefined;
  const [cardType] = typed.type_filters;
  if (cardType !== "Instant" && cardType !== "Sorcery") return undefined;
  if (!Array.isArray(typed.properties) || typed.properties.length !== 1) return undefined;
  const prop = typed.properties[0];
  if (!prop || typeof prop !== "object") return undefined;
  const { type, zone } = prop as { type?: unknown; zone?: unknown };
  return type === "InZone" && zone === "Stack" ? cardType : undefined;
}

function protectionQuality(value: unknown): KeywordQuality | undefined {
  if (typeof value === "string") return own(QUALITY_NAMED, value.trim().toLowerCase());
  if (!value || typeof value !== "object") return undefined;
  const payload = value as Record<string, unknown>;
  if ("Color" in payload) return typeof payload.Color === "string" ? own(QUALITY_COLOR, payload.Color.trim().toLowerCase()) : undefined;
  if ("CardType" in payload) return cardTypeQuality(payload.CardType);
  if ("Quality" in payload) return typeof payload.Quality === "string" ? own(QUALITY_WORD, payload.Quality.trim().toLowerCase()) : undefined;
  if ("Filter" in payload) {
    return isSnowOnlyFilter(payload.Filter) ? "Snow" : spellCardTypeQuality(payload.Filter);
  }
  if ("FromPlayer" in payload) return "FromPlayer";
  if ("EachColor" in payload) return "EachColor";
  const keys = Object.keys(payload);
  return keys.length === 1 ? own(QUALITY_NAMED, keys[0].toLowerCase()) : undefined;
}

function hexproofQuality(value: unknown): KeywordQuality | undefined {
  if (!value || typeof value !== "object") return undefined;
  const filter = value as { type?: unknown; data?: unknown };
  if (typeof filter.type !== "string") return undefined;
  switch (filter.type) {
    case "Color":
      return typeof filter.data === "string" ? own(QUALITY_COLOR, filter.data.trim().toLowerCase()) : undefined;
    case "CardType":
      return cardTypeQuality(filter.data);
    case "Quality":
      return typeof filter.data === "string" ? own(QUALITY_WORD, filter.data.trim().toLowerCase()) : undefined;
    case "ChosenColor":
      return "ChosenColor";
    default:
      return undefined;
  }
}

/** Display-only quality key for the two keyword families with quality drawings. */
export function keywordQualityKey(keyword: Keyword): KeywordQuality | undefined {
  if (typeof keyword === "string") return undefined;
  const variant = keywordVariant(keyword);
  if (variant === "Protection") return protectionQuality(keyword[variant]);
  if (variant === "HexproofFrom") return hexproofQuality(keyword[variant]);
  return undefined;
}

/** The quality outline a keyword draws, or undefined when it uses the plain marker art. */
export function keywordQualityShape(keyword: Keyword): KeywordQualityShape | undefined {
  const variant = keywordVariant(keyword);
  return (variant === "Protection" || variant === "HexproofFrom") && keywordQualityKey(keyword)
    ? variant
    : undefined;
}

/** The monochrome 2.4-unit outline of a quality shield or hexagon extends past the 24-unit art box. */
export function keywordDrawingOverflows(keyword: Keyword): boolean {
  const qualityShape = keywordQualityShape(keyword);
  const quality = keywordQualityKey(keyword);
  return qualityShape !== undefined && quality !== undefined && !(quality in KEYWORD_QUALITY_MANA_COLORS);
}

export type KeywordQualifier = { path?: string; text?: string };

/** Display-only qualifier; never resolves a chosen color, filter or cost. */
export function keywordQualifier(keyword: Keyword): KeywordQualifier {
  if (typeof keyword === "string") return {};
  const variant = keywordVariant(keyword);
  const payload: unknown = keyword[variant];
  let quality: unknown;
  if (variant === "Protection") {
    quality = typeof payload === "string" ? payload : payload && typeof payload === "object"
      ? Object.values(payload)[0] : undefined;
    if (payload && typeof payload === "object") {
      const key = Object.keys(payload)[0];
      if (key !== "Color" && key !== "CardType" && key !== "Quality") quality = key;
    }
  } else if (variant === "HexproofFrom" && payload && typeof payload === "object") {
    const filter = payload as { type: string; data?: unknown };
    quality = filter.data ?? filter.type;
  } else if (variant === "Landwalk") {
    quality = payload;
  } else if (variant === "Partner") {
    const data = payload as { type: string; data?: string };
    const marks: Record<string, string> = {
      Generic: "P", With: "=", FriendsForever: "∞", CharacterSelect: "CS",
      DoctorsCompanion: "DC", ChooseABackground: "BG",
    };
    return { text: marks[data.type] };
  } else if (variant === "Typecycling" && payload && typeof payload === "object" && "subtype" in payload) {
    quality = payload.subtype;
  } else if (variant === "Ward") {
    const cost = payload as { type: string };
    const marks: Record<string, string> = { Mana: "M", PayLife: "L", Discard: "D", Sacrifice: "S", Waterbend: "W", Compound: "C" };
    const amount = getKeywordDetail(keyword)?.match(/\d+|X/)?.[0] ?? "";
    const mana = getKeywordDetail(keyword)?.replace(/[{}\s]/g, "") ?? "";
    return { text: cost.type === "Mana" ? mana.slice(0, 3) : `${marks[cost.type] ?? cost.type[0]}${amount}`.slice(0, 3) };
  } else if (variant === "Devour") {
    // The compact glyph keeps the count; the full label shows the quality.
    const count = payload && typeof payload === "object" && "n" in payload ? payload.n : payload;
    return typeof count === "number" ? { text: String(count).slice(0, 3) } : {};
  }
  if (typeof quality === "string") {
    const key = Object.keys(QUALIFIER_PATHS).find((name) => name.toLowerCase() === quality.toLowerCase());
    return key ? { path: QUALIFIER_PATHS[key] } : { text: quality.replace(/[^\p{L}\p{N}]/gu, "").slice(0, 2) };
  }
  const detail = getKeywordDetail(keyword);
  if (!detail) return {};
  // Values remain alongside their own base glyph, never replace it. Long costs
  // and filters are named in full in the details, not squeezed across the art.
  return { text: detail.replace(/[{}\s]/g, "").slice(0, 3) };
}
