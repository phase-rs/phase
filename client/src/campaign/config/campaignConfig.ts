import type { SelectableAiDifficulty } from "../../constants/ai";

/**
 * Single source of truth for every tunable number of the Campaign mode.
 * Nothing under `campaign/` may hard-code a balance value; read it from here.
 */

/** Current save-file schema. Bump together with a new entry in `core/migrations.ts`. */
export const SAVE_SCHEMA_VERSION = 9;

/** Marker written into exported files so imports can reject unrelated JSON. */
export const EXPORT_FORMAT = "phase-campaign-save";

/** Highest save length accepted at creation or import (UI guard, not a rule). */
export const MAX_SAVE_NAME_LENGTH = 40;

/** Starting gold of a brand-new campaign. */
export const STARTING_GOLD = 0;

/** Share of opened boosters that also carry one Wildcard (reference spec, section 7). */
export const WILDCARD_BOOSTER_CHANCE = 0.15;

/** Rarity of a Wildcard found in a booster: 50% common, 25% uncommon, 15% rare, 10% mythic. */
export const WILDCARD_BOOSTER_RARITY_WEIGHTS = {
  common: 50,
  uncommon: 25,
  rare: 15,
  mythic: 10,
} as const;

/** Gold multiplier per AI difficulty (engine levels; cEDH is table-wide and excluded). */
export const DIFFICULTY_GOLD_MULTIPLIER: Readonly<Record<SelectableAiDifficulty, number>> = {
  VeryEasy: 0.8,
  Easy: 0.9,
  Medium: 1.0,
  Hard: 1.1,
  VeryHard: 1.2,
};

/** Most copies of one card (by name, main deck + sideboard together) unless listed below. */
export const COPY_LIMIT_DEFAULT = 4;

/**
 * Cards with their own copy limit, by exact name (reference spec, section 8).
 * `Infinity` = any number of copies.
 */
export const COPY_LIMIT_EXCEPTIONS: Readonly<Record<string, number>> = {
  "Relentless Rats": Infinity,
  "Shadowborn Apostle": Infinity,
  "Rat Colony": Infinity,
  "Persistent Petitioners": Infinity,
  "Dragon's Approach": Infinity,
  "Seven Dwarves": 7,
};

/** Largest sideboard a campaign deck may have. */
export const SIDEBOARD_MAX_SIZE = 15;

/**
 * Deck rules per format (reference spec, section 8). The deck size counts basic lands. `scope` is
 * how far apart the editions of a deck's cards may be: Limited takes one edition, Limited Expanded
 * takes one group of editions (see `config/expandedGroups.ts`).
 */
export const DECK_FORMAT_RULES = {
  limited: { deckSize: 40, scope: "edition" },
  expanded: { deckSize: 60, scope: "group" },
} as const;

/** Where a deck may take its cards from; the `scope` of {@link DECK_FORMAT_RULES}. */
export type DeckEditionScope = (typeof DECK_FORMAT_RULES)[keyof typeof DECK_FORMAT_RULES]["scope"];

/** Format a deck gets when none is chosen. */
export const DEFAULT_DECK_FORMAT = "limited" as const;

/** Lands "Suggest lands" aims for, by deck size; other sizes use {@link LAND_RATIO_OTHER_SIZES}. */
export const LAND_COUNT_BY_DECK_SIZE: Readonly<Record<number, number>> = { 40: 17, 60: 24 };
export const LAND_RATIO_OTHER_SIZES = 0.4;

/**
 * Basic lands are free and unlimited in campaign decks (they are never part
 * of the collection). Reference spec, sections 6 and 8.
 */
export const BASIC_LAND_NAMES = ["Plains", "Island", "Swamp", "Mountain", "Forest"] as const;

/** Most decks one campaign may keep (UI/storage guard, not a rule). */
export const MAX_DECKS_PER_SAVE = 30;

/** Longest accepted deck name. */
export const MAX_DECK_NAME_LENGTH = 40;

// --- Phase 4: economy, shop, boosters (reference spec, sections 4, 5, 7, 9, 10) ---

/** Rarities a Wildcard can have; `special`/`bonus` printings count as rare everywhere. */
export const WILDCARD_RARITIES = ["common", "uncommon", "rare", "mythic"] as const;

/** Shop prices in gold. NOT reduced by the -40% earnings cut. */
export const SHOP_PRICES = {
  booster: 250,
  boosterTen: 2125,
  randomBooster: 125,
  randomBoosterTen: 1060,
  /** Card of the day by rarity; foil costs {@link FOIL_PRICE_MULTIPLIER} times as much. */
  dailyCard: { common: 200, uncommon: 250, rare: 300, mythic: 350 },
} as const;
export const FOIL_PRICE_MULTIPLIER = 2;

/** Cards on sale each local day. */
export const DAILY_SHOP_SIZE = 10;
/** Rarity weights of the daily shop: common 50, uncommon 30, rare 15, mythic 5. */
export const DAILY_SHOP_RARITY_WEIGHTS = { common: 50, uncommon: 30, rare: 15, mythic: 5 } as const;
export const DAILY_SHOP_FOIL_CHANCE = 0.2;

/** Starter kit of a new campaign: normal boosters (never a god pack) plus Wildcards. */
export const STARTER_KIT = {
  boosters: 12,
  wildcards: { common: 4, uncommon: 2, rare: 1, mythic: 0 },
} as const;

/** One booster in this many is a god pack; guaranteed once {@link GOD_PACK_PITY_LIMIT} boosters passed without one. */
export const GOD_PACK_ONE_IN = 100;
export const GOD_PACK_PITY_LIMIT = 300;
/**
 * God pack shape. ASSUMPTION (the spec only says "rares and mythics, some
 * foil"): a full pack of rares/mythics, 3 of them foil, each card mythic with
 * the usual 13.5% chance.
 */
export const GOD_PACK = { size: 15, foilCount: 3, mythicChance: 0.135 } as const;

/** Recycling: this many same-rarity, same-edition cards make one card of the next rarity. */
export const RECYCLE_INPUT_COUNT = 10;
/** "Recycle duplicates" only takes copies above this many of a card. */
export const RECYCLE_KEEP_COPIES = 4;

/** Reward for owning every eligible card of an edition (once per edition). */
export const EDITION_COMPLETE_REWARD = { gold: 600, boosters: 3 } as const;

// --- Phase 5: quick match, enemy sealed deck (reference spec, section 11) ---

/** What the enemy builder needs per format. `expensiveCap` is the most spells of mana value 5 or more. */
export interface EnemyFormatRules {
  boosters: number;
  spells: number;
  deckSize: number;
  creatureTarget: number;
  expensiveCap: number;
  /** An enemy with fewer spells than this is not worth fielding. */
  minSpells: number;
}

/**
 * Enemy sealed deck: opens normal boosters (never a god pack), keeps the best two-color pair and
 * builds spells + basic lands up to the deck size of the format (Limited: 6 boosters, 23 spells, 40
 * cards; Expanded: 9 boosters from the group, 36 spells, 60 cards). The card-quality weights are our
 * own (the repository has no draft ranking data; reference spec, section 18).
 */
export const ENEMY_DECK = {
  formats: {
    limited: { boosters: 6, spells: 23, deckSize: 40, creatureTarget: 15, expensiveCap: 4, minSpells: 15 },
    expanded: { boosters: 9, spells: 36, deckSize: 60, creatureTarget: 23, expensiveCap: 6, minSpells: 23 },
  } as const satisfies Record<keyof typeof DECK_FORMAT_RULES, EnemyFormatRules>,
  /** Spells of mana value from this up count as expensive (see `expensiveCap`). */
  expensiveFrom: 5,
  rarityScore: { common: 1, uncommon: 2, rare: 4, mythic: 5 },
  /** Score per point of (power + toughness) per mana spent, capped. */
  statsPerManaWeight: 0.5,
  statsPerManaCap: 3,
  keywordBonus: 0.5,
  keywords: [
    "Flying",
    "First strike",
    "Double strike",
    "Deathtouch",
    "Lifelink",
    "Trample",
    "Haste",
    "Vigilance",
    "Menace",
    "Reach",
    "Hexproof",
  ],
  /** Score lost per mana value above {@link ENEMY_DECK.expensiveFrom} minus one. */
  expensivePenalty: 0.15,
} as const;

/**
 * Quick match economy and bookkeeping (reference spec, sections 5, 11, 15, 16).
 * Gold already carries the -40% earnings cut. The difficulty multiplier
 * ({@link DIFFICULTY_GOLD_MULTIPLIER}) scales win, loss and first-win-of-the-day gold.
 */
export const QUICK_MATCH = {
  winGold: 270,
  lossGold: 60,
  firstWinOfDayGold: 1200,
  /** Never pay below this share of the base, whatever the difficulty table says. */
  minMultiplier: 0.1,
  /** Matches kept in the history. */
  historyLimit: 200,
  /** A match left unfinished this long counts as a loss when the app reopens. */
  resumeWaitHours: 3,
  /** Difficulty preselected before the player ever chose one. */
  defaultDifficulty: "Medium",
} as const;

// --- Phase 6: match objectives and spoils (reference spec, section 12) ---

/** Life total every player starts a Limited game with (CR 103.4). */
export const LIMITED_STARTING_LIFE = 20;

/** Difficulty of an objective; unrelated to the AI difficulty. */
export type ObjectiveLevel = "easy" | "medium" | "hard";

/** What an objective counts; its target comes from the table below. */
export type ObjectiveKind = "winBeforeTurn" | "bigSpells" | "spells" | "finishLife" | "noLifeLost";

/** Objectives that share a family are never drawn together in one match. */
export type ObjectiveFamily = "turns" | "big" | "many" | "life" | "flawless";

export interface ObjectiveDefinition {
  family: ObjectiveFamily;
  level: ObjectiveLevel;
  kind: ObjectiveKind;
  /** The number to reach (`noLifeLost` has none). */
  target: number;
}

export const OBJECTIVES = {
  fast10: { family: "turns", level: "easy", kind: "winBeforeTurn", target: 10 },
  fast8: { family: "turns", level: "medium", kind: "winBeforeTurn", target: 8 },
  fast6: { family: "turns", level: "hard", kind: "winBeforeTurn", target: 6 },
  big1: { family: "big", level: "easy", kind: "bigSpells", target: 1 },
  big3: { family: "big", level: "medium", kind: "bigSpells", target: 3 },
  big5: { family: "big", level: "hard", kind: "bigSpells", target: 5 },
  cast6: { family: "many", level: "easy", kind: "spells", target: 6 },
  cast10: { family: "many", level: "medium", kind: "spells", target: 10 },
  finish10: { family: "life", level: "easy", kind: "finishLife", target: 10 },
  finish15: { family: "life", level: "medium", kind: "finishLife", target: 15 },
  flawless: { family: "flawless", level: "hard", kind: "noLifeLost", target: 0 },
} as const satisfies Record<string, ObjectiveDefinition>;

export type ObjectiveId = keyof typeof OBJECTIVES;

/** Objectives per match: the first is drawn from these levels, the second from the next row. */
export const OBJECTIVE_DRAW_LEVELS: readonly (readonly ObjectiveLevel[])[] = [
  ["easy", "medium"],
  ["medium", "hard"],
];

/** Prize per level: gold (before the difficulty multiplier) or one Wildcard. */
export const OBJECTIVE_REWARDS = {
  easy: { gold: 60 },
  medium: { gold: 120 },
  hard: { wildcard: { common: 70, uncommon: 30 } },
} as const;

/** Spoils: cards of the beaten enemy deck offered to the winner, rarest first. */
export const SPOILS = { offered: 3 } as const;

// --- Phase 7: tournaments (reference spec, section 14) ---

export type TournamentTier = "bronze" | "silver" | "gold" | "weekly";
export const TOURNAMENT_TIERS: readonly TournamentTier[] = ["bronze", "silver", "gold", "weekly"];

export interface TournamentTierConfig {
  /** Gold taken at sign-up. NOT reduced by the -40% earnings cut. */
  fee: number;
  /** Gold prizes by placement; the first-round loser gets nothing. */
  prizes: { champion: number; final: number; semi: number };
  /** Closed boosters of the prize edition by placement. */
  boosters: { champion: number; final: number };
  /** AI difficulty of every real rival of the bracket. */
  difficulty: SelectableAiDifficulty;
  /** How often the tier may be entered: once per local day or once per local week (Monday to Sunday). */
  period: "day" | "week";
}

export const TOURNAMENTS: Readonly<Record<TournamentTier, TournamentTierConfig>> = {
  bronze: { fee: 200, prizes: { champion: 1080, final: 540, semi: 270 }, boosters: { champion: 1, final: 0 }, difficulty: "Easy", period: "day" },
  silver: { fee: 400, prizes: { champion: 1920, final: 960, semi: 480 }, boosters: { champion: 2, final: 0 }, difficulty: "Medium", period: "day" },
  gold: { fee: 800, prizes: { champion: 3360, final: 1680, semi: 840 }, boosters: { champion: 3, final: 0 }, difficulty: "Hard", period: "day" },
  weekly: { fee: 1000, prizes: { champion: 4800, final: 2400, semi: 1200 }, boosters: { champion: 4, final: 1 }, difficulty: "Hard", period: "week" },
};

/** Single elimination: 8 players, 3 rounds (quarterfinal, semifinal, final). */
export const TOURNAMENT_SIZE = 8;
export const TOURNAMENT_ROUNDS = 3;

/**
 * Formats the weekly tournament rotates through (only the implemented ones;
 * today Limited). Every cycle of this length shows each format once.
 */
export const TOURNAMENT_WEEKLY_FORMATS: readonly (keyof typeof DECK_FORMAT_RULES)[] = ["limited", "expanded"];

/** Names of the simulated players; seven distinct ones are drawn per tournament. */
export const TOURNAMENT_NAMES: readonly string[] = [
  "Aldric", "Brynn", "Caspian", "Delphine", "Evander", "Fenella", "Gideon", "Helena",
  "Ignatius", "Jocasta", "Kestrel", "Lysander", "Marisol", "Nikolai", "Ondine", "Percival",
  "Quillon", "Rosalind", "Soren", "Thalia", "Ulrich", "Vesper", "Wilhelmina", "Xander",
];

// --- Phase 8: missions (reference spec, section 13) ---

export type MissionPeriod = "day" | "week";
/** One mission is drawn per slot; the weekly board has the extra `tournament` slot. */
export type MissionSlot = "fight" | "deck" | "eco" | "tournament";

/** What a mission counts. Only quick matches feed the match kinds; only tournaments feed the tournament kinds. */
export type MissionKind =
  | "wins"
  | "winsAboveMedium"
  | "winsTwoColors"
  | "winsOneColor"
  | "boostersOpened"
  | "cardsBought"
  | "recycles"
  | "tournamentTopTwo"
  | "tournamentChampionGoldOrWeekly";

/** What a collected mission pays. A booster is of an edition drawn when it is collected. */
export interface MissionReward {
  gold?: number;
  boosters?: number;
  wildcard?: "common" | "uncommon" | "rare" | "mythic";
}

export interface MissionDefinition {
  period: MissionPeriod;
  slot: MissionSlot;
  kind: MissionKind;
  target: number;
  reward: MissionReward;
}

export const MISSIONS = {
  dayWin2: { period: "day", slot: "fight", kind: "wins", target: 2, reward: { gold: 180 } },
  dayWinHard1: { period: "day", slot: "fight", kind: "winsAboveMedium", target: 1, reward: { gold: 240 } },
  dayTwoColors2: { period: "day", slot: "deck", kind: "winsTwoColors", target: 2, reward: { boosters: 1 } },
  dayOneColor1: { period: "day", slot: "deck", kind: "winsOneColor", target: 1, reward: { boosters: 1 } },
  dayOpen2: { period: "day", slot: "eco", kind: "boostersOpened", target: 2, reward: { wildcard: "uncommon" } },
  dayBuy1: { period: "day", slot: "eco", kind: "cardsBought", target: 1, reward: { wildcard: "common" } },
  dayRecycle1: { period: "day", slot: "eco", kind: "recycles", target: 1, reward: { wildcard: "common" } },
  weekWin8: { period: "week", slot: "fight", kind: "wins", target: 8, reward: { gold: 900 } },
  weekWinHard3: { period: "week", slot: "fight", kind: "winsAboveMedium", target: 3, reward: { gold: 1200 } },
  weekTwoColors3: { period: "week", slot: "deck", kind: "winsTwoColors", target: 3, reward: { boosters: 2 } },
  weekOneColor3: { period: "week", slot: "deck", kind: "winsOneColor", target: 3, reward: { boosters: 2 } },
  weekOpen5: { period: "week", slot: "eco", kind: "boostersOpened", target: 5, reward: { wildcard: "rare" } },
  weekBuy3: { period: "week", slot: "eco", kind: "cardsBought", target: 3, reward: { wildcard: "rare" } },
  weekRecycle2: { period: "week", slot: "eco", kind: "recycles", target: 2, reward: { wildcard: "rare" } },
  weekTopTwo: { period: "week", slot: "tournament", kind: "tournamentTopTwo", target: 1, reward: { boosters: 3 } },
  weekChampion: { period: "week", slot: "tournament", kind: "tournamentChampionGoldOrWeekly", target: 1, reward: { boosters: 2, wildcard: "rare" } },
} as const satisfies Record<string, MissionDefinition>;

export type MissionId = keyof typeof MISSIONS;

/** Slots of each board, in display order. */
export const MISSION_SLOTS: Readonly<Record<MissionPeriod, readonly MissionSlot[]>> = {
  day: ["fight", "deck", "eco"],
  week: ["fight", "deck", "eco", "tournament"],
};

/** Paid instead of a booster or Wildcard reward when no edition can be drawn. */
export const MISSION_FALLBACK_GOLD = 120;

/** A win "above Medium": any AI difficulty ranked higher than this one. */
export const MISSION_MEDIUM_DIFFICULTY = "Medium" as const;

/** Tournament tiers whose title counts for the champion mission. */
export const MISSION_CHAMPION_TIERS: readonly TournamentTier[] = ["gold", "weekly"];
