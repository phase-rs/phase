import type {
  InteractionActionId,
  InteractionId,
  InteractionPreview,
  InteractionPreviewRequest,
  InteractionSubmission,
  ViewerInteraction,
} from "./generated/interaction";

export type {
  InteractionActionId,
  InteractionPreview,
  InteractionPreviewRequest,
  InteractionSubmission,
  ViewerInteraction,
};

// ── Identifiers ──────────────────────────────────────────────────────────

export type ObjectId = number;
export type CardId = number;
export type PlayerId = number;

/** CR 701.42a / CR 731.2: the keyword that built a merged permanent. */
export type MergeKind = "Mutate" | "Meld" | "Augment";

// Engine masking sentinel emitted at the client boundary for hidden card faces.
export const HIDDEN_CARD_NAME = "Hidden Card";

// ── Attachment Target ────────────────────────────────────────────────────
// Mirrors `engine::game::game_object::AttachTarget`. Auras may attach to a
// permanent (`Object`) or to a player (`Player`, e.g. Curse cycle); Equipment
// is `Object`-only by CR 301.5. Serde tag/content format matches the engine.
export type AttachTarget =
  | { type: "Object"; data: ObjectId }
  | { type: "Player"; data: PlayerId };

// ── Dungeon ─────────────────────────────────────────────────────────────

export type DungeonId =
  | "LostMineOfPhandelver"
  | "DungeonOfTheMadMage"
  | "TombOfAnnihilation"
  | "Undercity"
  | "BaldursGateWilderness";

// Mirrors `engine::game::dungeon::RoomPreview`. The engine is the single
// authority for room names (CR 309.4b) and room-ability text (CR 309.4c) — the
// client renders these strings and never carries its own room table.
export interface RoomPreview {
  /** Index within the dungeon; the value `ChooseDungeonRoom` carries. */
  index: number;
  name: string;
  /** The room ability's printed effect, e.g. "Create a Treasure token." */
  text: string;
}

// Mirrors `engine::game::dungeon::DungeonPreview`. `entry_room` is the topmost
// room (CR 309.4a) — the room the venturing player enters immediately on
// choosing this dungeon. `card` + `rooms` carry the whole dungeon behind the
// choice so the prompt can preview each card.
export interface DungeonPreview {
  dungeon: DungeonId;
  name: string;
  entry_room: RoomPreview;
  /** The printed dungeon card's Scryfall identity. */
  card: DungeonCardView;
  /** Every room on the card in printed order, with edges and card geometry. */
  rooms: DungeonRoomNodeView[];
  /** Total rooms on the dungeon card, for "room 1 of 7". */
  room_count: number;
}

// Mirrors `engine::game::players::PoisonLossScope` — whose poison counters a
// poison loss is measured on.
export type PoisonLossScope = "Player" | "Team";

// Mirrors `engine::game::derived_views::PoisonLossProximity` — the display
// classification of how close a poison-loss count is to its threshold.
export type PoisonLossProximity = "Normal" | "NearLethal";

// Mirrors `engine::game::derived_views::PoisonLossView`, delivered on
// `GameState.derived.poison_loss`.
export interface PoisonLossView {
  scope: PoisonLossScope;
  threshold: number;
  proximity: PoisonLossProximity;
}

// Mirrors `engine::game::derived_views::DungeonRoomView` — where one player's
// venture marker currently sits, named. Delivered on
// `GameState.derived.dungeon_rooms`, not on `dungeon_progress`, which carries
// only the raw room index.
export interface DungeonRoomView {
  dungeon: DungeonId;
  dungeon_name: string;
  room: RoomPreview;
  /** Total rooms on the dungeon card, for "room 3 of 7". */
  room_count: number;
  /** The printed dungeon card's Scryfall identity. */
  card: DungeonCardView;
  /** Every room on the card in printed order, with edges and card geometry. */
  rooms: DungeonRoomNodeView[];
}

// Mirrors `engine::game::dungeon::DungeonCardView` (re-exported by
// `engine::game::derived_views`).
//
// Two ids, because the five dungeons are NOT indexed uniformly by the client's
// Scryfall sidecars. Four are `layout: "normal"` and resolve from
// `scryfall-data.json` by `oracle_id`; Undercity is printed as the
// double-faced `Undercity // The Initiative`, a layout that
// `gen-scryfall-images.sh` excludes as non-playable, so it exists ONLY in
// `scryfall-token-images.json`, keyed by printing id. Callers try the card
// table and fall back to the token table.
export interface DungeonCardView {
  oracle_id: string;
  scryfall_id: string;
  /** Selects the dungeon face of the double-faced Undercity printing. */
  face_name: string;
}

// Mirrors `engine::game::dungeon::DungeonRoomNodeView` (re-exported by
// `engine::game::derived_views`). `RoomPreview` is flattened into this by
// serde, so `index`/`name`/`text` sit alongside the edges and geometry
// rather than under a nested key.
export interface DungeonRoomNodeView extends RoomPreview {
  /** Rooms the venture marker may move to from here (CR 309.5a); empty for
   *  the bottommost room. */
  next_rooms: number[];
  /** Where this room is drawn on the card face. */
  marker: RoomMarkerPoint;
}

// Mirrors `engine::game::dungeon::RoomMarkerPoint`. Permille (0-1000) of the
// card image rather than a fraction, so the engine's derived views can keep
// deriving `Eq` (f32 is not `Eq`).
export interface RoomMarkerPoint {
  x_permille: number;
  y_permille: number;
}

// ── Game Format ─────────────────────────────────────────────────────────

/**
 * The engine's built-in formats — every `GameFormat` variant that carries no
 * payload and appears in `getFormatRegistry`. Split out from `GameFormat` so
 * registry-shaped lookups (`FORMAT_DEFAULTS`, per-format metadata) can say they
 * only cover built-ins.
 *
 * `format::tests::client_builtin_game_format_union_matches_the_engine`, in
 * crates/engine/src/types/format.rs, reads this file with `include_str!` and
 * asserts this union names exactly `GameFormat::iter()`. A CLIENT-side
 * member added, removed or renamed reds that assertion at runtime, in Tilt's
 * `test-engine` and in CI job `rust-test` step "Run tests" (mutation-tested:
 * renaming a member here reds the assertion above by name). An ENGINE-side
 * variant change instead reds the compiler first (`E0004` in this crate's
 * exhaustive `match`es over `GameFormat`), which in CI fails the earlier
 * `rust-test-build` job rather than `rust-test`'s "Run tests" step, which
 * only extracts and executes an already-built archive.
 */
export type BuiltInGameFormat =
  | "Standard"
  | "Commander"
  | "Pioneer"
  | "Modern"
  | "Premodern"
  | "Legacy"
  | "Vintage"
  | "Historic"
  | "Timeless"
  | "Pauper"
  | "PauperCommander"
  | "DuelCommander"
  | "TinyLeaders"
  | "Oathbreaker"
  | "Brawl"
  | "HistoricBrawl"
  | "FreeForAll"
  | "TwoHeadedGiant"
  | "TwoHeadedGiantCommander"
  | "Archenemy"
  | "ArchenemyCommander"
  | "Planechase"
  | "PlanechaseCommander"
  | "Limited"
  | "Momir"
  | "Horde"
  | "CommanderDraft"
  | "Freeform"
  | "FreeformCommander"
  | "Dandan";

/**
 * Wire form of `GameFormat::Custom(CustomFormatId)`.
 *
 * The engine's `GameFormat` has a HAND-WRITTEN `Serialize`/`Deserialize` (not a
 * derive) that round-trips through `Display`/`FromStr` as a plain string, so
 * `GameFormat::Custom(CustomFormatId(5))` is the literal string `"Custom:5"` on
 * the wire — not a tagged object. See `crates/engine/src/types/format.rs`.
 */
export type CustomGameFormat = `Custom:${number}`;

/**
 * True when `format` is an engine custom format rather than a built-in.
 *
 * Takes `unknown` on purpose: both real callers narrow a value that came off an
 * untrusted `JSON.parse` boundary (persisted storage, a broker frame), where
 * the static type is `string` at best. It narrows an already-typed `GameFormat`
 * to `CustomGameFormat` just the same.
 */
export function isCustomGameFormat(format: unknown): format is CustomGameFormat {
  return typeof format === "string" && format.startsWith("Custom:");
}

export type GameFormat = BuiltInGameFormat | CustomGameFormat;

// ── Custom formats ──────────────────────────────────────────────────────
//
// Read-only mirrors of `crates/engine/src/types/custom_format.rs`, for display
// and for round-tripping a saved definition back to the engine. The client
// NEVER evaluates these rules: `FormatConfig::for_custom_rules` (exposed as
// `formatConfigForCustomRules`) is the single authority that turns them into an
// active config, and the engine's own `FormatConfig` deserializer re-derives
// with that same function and demands equality at every ingress — so a
// hand-assembled config would be rejected at the next boundary it crossed.
//
// These reference `DeckSizeRule` / `SideboardPolicy` / `DeckCopyLimit` /
// `RangeOfInfluenceConfig`, declared just below with the rest of the format
// vocabulary they are shared with.

/** Serde-transparent newtype over `u16`. */
export type CustomFormatId = number;

/** An MTGJSON-style set code, e.g. "MH3". Serde-transparent over `String`. */
export type SetCode = string;

/** No mana burn (post-M10) vs. the pre-M10 rule. Schema only — unenforced. */
export type ManaBurnPolicy = "Modern" | "Obsolete";

/** CR 510: modern unified damage step vs. the pre-6th-edition on-stack
 *  procedure. Schema only — unenforced. */
export type CombatDamageTiming = "Modern" | "OnStack";

/** CR 400.11 / CR 400.11a: what a "Wish" effect can reach outside the game.
 *  Schema only — unenforced. */
export type WishOutsideGameScope = "PostM10SideboardOnly" | "PreM10ReachesExile";

/** CR 704.5j: per-controller-with-choice (post-M14) vs. the historical
 *  all-controllers form. Schema only — unenforced. */
export type LegendRuleScope = "Modern" | "PreM14AnyController";

/** CR 407: whether the format is played for ante. `Excluded` is the modern
 *  default and the only value the engine implements; unlike its sibling axes
 *  it is enforced, at deck construction (CR 407.3). */
export type AntePolicy = "Excluded" | "Enabled";

export interface LegacyRuleSet {
  mana_burn: ManaBurnPolicy;
  damage_timing: CombatDamageTiming;
  wish_scope: WishOutsideGameScope;
  legend_rule_scope: LegendRuleScope;
  /** Optional because this axis postdates the Axis-A save path: a definition
   *  persisted before it existed carries no `ante` key. Mirrors the engine's
   *  `#[serde(default)]` on the same field, where absent likewise means
   *  `"Excluded"` — which is what such a save meant. The engine always emits
   *  it, so only a locally-persisted definition can be missing it. */
  ante?: AntePolicy;
}

/** CR 903.3 and the Tiny Leaders / Oathbreaker / Brawl deck-construction
 *  rules: which commander-eligibility test a custom format applies. */
export type CommanderEligibilityRule =
  | "Standard"
  | "TinyLeaders"
  | "OathbreakerSignatureSpell"
  | "BrawlColorIdentity"
  | "FreeformAnyCastableCard";

/**
 * Whether a custom format uses the command zone (CR 903) and, if so, its
 * commander-damage threshold and eligibility predicate. Externally tagged like
 * the engine enum: a unit variant is the bare string, a struct variant is
 * `{ Enabled: { ... } }`. Always narrow before reading the payload.
 */
export type CommandZoneMode =
  | "Disabled"
  | {
      Enabled: {
        commander_damage_threshold: number | null;
        eligibility_rule: CommanderEligibilityRule;
      };
    };

/** Structural game parameters captured by an Axis-A lobby save. Every field
 *  mirrors a `FormatConfig` field 1:1. */
export interface StructuralRules {
  starting_life: number;
  min_players: number;
  max_players: number;
  deck_size: DeckSizeRule;
  singleton: boolean;
  command_zone_mode: CommandZoneMode;
  range_of_influence?: RangeOfInfluenceConfig | null;
  team_based: boolean;
  sideboard_policy: SideboardPolicy;
  default_deck_copy_limit: DeckCopyLimit;
  /** CR 704.5c individual poison threshold. Optional because it postdates the
   *  Axis-A save path; absent means ten (the engine's serde default). */
  poison_counter_threshold?: number;
  /** CR 103.5 opening-hand / mulligan rule. Optional; absent means `"London"`
   *  (the engine omits the default on the wire). */
  mulligan_rule?: MulliganRule;
}

/** `legal_sets: null` means unrestricted; a list restricts to exactly it. */
export interface LegalityRules {
  legal_sets: SetCode[] | null;
  /** Cards legal regardless of `legal_sets`, unioned with it — a ruleset can
   *  name a card its set list cannot express. Optional because it postdates
   *  the Axis-A save path; absent means an empty list. */
  legal_cards?: string[];
  banned: string[];
  restricted: string[];
  legacy: LegacyRuleSet;
}

export interface CustomFormatRules {
  id: CustomFormatId;
  structural: StructuralRules;
  legality: LegalityRules;
}

export type ReprintPolicy =
  | "OriginalPrintingsOnly"
  | "AllowSpecialReprintSets"
  | "AllowAnyPrinting";

export type PrintingFidelity = "NotApplicable" | "SetCodeApproximation";

/**
 * A saved custom-format definition, as produced by
 * `customFormatFromLobbyConfig`. Client-persisted in this phase; there is no
 * server-side registry write path.
 */
export interface CustomFormatDef {
  rules: CustomFormatRules;
  label: string;
  short_label: string;
  description: string;
  reprint_policy: ReprintPolicy | null;
  printing_fidelity: PrintingFidelity;
}

export type FormatGroup = "Constructed" | "Commander" | "Multiplayer" | "Limited";

/**
 * Which self-piloting Horde deck a `GameFormat.Horde` game uses. Mirrors the
 * engine `ChallengeDeck` enum (`crates/engine/src/types/format.rs`).
 */
export type ChallengeDeck =
  | "CybermanHorde"
  | "DndHorde"
  | "ZombiesHorde"
  | "SliversHorde"
  | "HumansGodzillaHorde"
  | "SauronHorde"
  | "SarumanHorde"
  | "LotrTwoTowersHorde"
  | "TurtleTeamUpHorde";

/**
 * Card rarity. Mirrors the engine `Rarity` enum (serde `rename_all =
 * "lowercase"`).
 */
export type Rarity = "common" | "uncommon" | "rare" | "mythic" | "special" | "bonus";

/**
 * How many NON-token cards an `UntilNonToken` wave must resolve before it ends.
 * Mirrors the engine `WaveCount` enum (serde `tag = "type", content = "data"`).
 *
 * `Snaking` ramps the count from `min` up to `max` and back down each Horde
 * turn — the Zombies Horde's difficulty cycle.
 */
export type WaveCount =
  | { type: "Fixed"; data: number }
  | { type: "Snaking"; data: { min: number; max: number } };

/**
 * How a Horde turn sizes its reveal-and-resolve wave. Mirrors the engine
 * `WaveTermination` enum (serde `tag = "type", content = "data"`).
 */
export type WaveTermination =
  | { type: "FixedCount"; data: number }
  | { type: "UntilNonToken"; data: { count: WaveCount } }
  | { type: "UntilRarityAtLeast"; data: Rarity };

/**
 * How the Horde treats its own legendary permanent cards when they would be
 * milled to its graveyard by damage. Mirrors the engine `HordeLegendaryDeath`
 * enum. `EtbThenPhaseOut` is the advanced community rule (Walking Dead, Stranger
 * Things): a milled legendary enters the battlefield (ETB triggers) then phases
 * out, returning as a recurring boss. Basic decks use `Normal`.
 */
export type HordeLegendaryDeath = "Normal" | "EtbThenPhaseOut";

/**
 * Whether the engine-scripted Horde activates its permanents' activated abilities
 * during its post-combat main phase. Mirrors the engine `HordePostCombatActivation`
 * enum. `OncePerPermanent` is the advanced community rule (each permanent activates
 * one non-mana ability once per turn, with the Horde's infinite mana). Basic decks
 * use `None`.
 */
export type HordePostCombatActivation = "None" | "OncePerPermanent";

/**
 * The deck-construction format survivors bring to a Horde game (per-deck).
 * `Constructed` = 60-card constructed; `Commander` = 100-card singleton EDH.
 * Mirrors the engine `SurvivorDeckFormat` enum.
 */
export type SurvivorDeckFormat = "Constructed" | "Commander";

/**
 * Per-deck Horde rules carried on a `GameFormat.Horde` `FormatConfig`. Mirrors
 * the engine `HordeRuleset` struct. The frontend only reads this; the engine is
 * the source of truth for the rules.
 */
export interface HordeRuleset {
  challenge_deck: ChallengeDeck;
  wave: WaveTermination;
  survivor_setup_turns: number;
  /**
   * The survivors' shared combined life total with a single survivor — the base
   * the per-survivor delta adjusts from (community rules: 100). Mirrors the
   * engine `HordeRuleset::combined_base_life`.
   */
  combined_base_life: number;
  per_extra_survivor_life_delta: number;
  horde_creatures_forced_attackers: boolean;
  /**
   * Whether the Horde's creatures have haste. True for the classic mill-race
   * Hordes; false for default Turtle Team-Up (booklet p. 6 excludes newly
   * entered creatures from that turn's combat). Mirrors the engine
   * `HordeRuleset::horde_creatures_haste` — required here (the engine always
   * serializes it) so deck selection can never silently drop the axis and
   * fall back to the engine's absent-means-true default.
   */
  horde_creatures_haste: boolean;
  /**
   * How the Horde's legendary cards are treated when milled by damage. Optional
   * here (like the engine's `#[serde(default)]`) so pre-axis serialized configs
   * still parse; the engine's registry always emits it. Absent ⇒ `Normal`.
   */
  legendary_death?: HordeLegendaryDeath;
  /**
   * Whether the Horde activates its permanents' abilities post-combat. Optional
   * (engine `#[serde(default)]`); the registry always emits it. Absent ⇒ `None`.
   */
  post_combat_activation?: HordePostCombatActivation;
  /**
   * The deck-construction format survivors bring (per-deck). Optional (engine
   * `#[serde(default)]`); the registry always emits it. Absent ⇒ `Constructed`.
   */
  survivor_deck_format?: SurvivorDeckFormat;
  /**
   * Additional Horde libraries beyond `challenge_deck`, one per extra Horde seat
   * (the LOTR two-Horde pairing). Omitted for single-Horde decks
   * (`skip_serializing_if` empty). Absent ⇒ no co-hordes.
   */
  co_horde_decks?: ChallengeDeck[];
  /**
   * Staged boss-deck configuration (Turtle Team-Up class): the Boss team fights
   * in stages sharing one life total per stage instead of the classic mill
   * race. Omitted for classic decks (`skip_serializing_if` none). Absent ⇒ no
   * Boss stages.
   */
  boss_stages?: BossStages;
}

/**
 * Staged boss-deck configuration. Mirrors the engine `BossStages` struct.
 */
export interface BossStages {
  /** Bosses deployed per stage in order — `[1, 2, 3]` for Turtle Team-Up. */
  stage_sizes: number[];
  /** Boss life at the start of each stage with fewer than four survivors. */
  life_base: number;
  /** Boss life at the start of each stage with four or more survivors. */
  life_at_four_survivors: number;
}

/**
 * One labeled line of a Horde deck's human-readable rules summary. Mirrors the
 * engine `RuleSummaryLine` struct, rendered by `HordeRuleset::summary()`. The
 * frontend displays these verbatim — the engine owns the wording so the display
 * layer never derives rules prose from the structured `HordeRuleset` itself.
 */
export interface RuleSummaryLine {
  /** Short category label, e.g. "Waves", "Survivor life", "Setup". */
  label: string;
  /** This deck's behavior for that category, human-readable. */
  detail: string;
}

/**
 * Display metadata for one selectable Horde challenge deck. Mirrors the engine
 * `ChallengeDeckMetadata` struct, emitted by the `getChallengeDeckRegistry` WASM
 * export. Adding a Horde deck is a single engine-side change — the deck picker
 * renders this list, so the client never hardcodes which decks exist.
 *
 * `default_ruleset` is bundled so a picked entry can be turned into a complete
 * `FormatConfig` without a second engine call. `rules` is the engine-authored,
 * human-readable breakdown of that ruleset (one line per axis) for the picker to
 * show HOW the deck plays — never re-derived on the client from `default_ruleset`.
 */
export interface ChallengeDeckMetadata {
  deck: ChallengeDeck;
  label: string;
  short_label: string;
  description: string;
  default_ruleset: HordeRuleset;
  resolved_config: FormatConfig;
  rules: RuleSummaryLine[];
}

/**
 * CR 100.4 / CR 100.4a: format-specific sideboard policy, mirroring the
 * engine's tagged `SideboardPolicy` enum.
 */
export type SideboardPolicy =
  | { type: "Forbidden" }
  | { type: "Limited"; data: number }
  | { type: "Unlimited" };

/**
 * CR 100.5 / CR 903.5a: a format's deck-size rule as a discriminated union,
 * mirroring the engine's `DeckSizeRule`. Serde tag/content format matches the
 * engine. Always exhaustive-switch on `type` — never assume a minimum.
 */
export type DeckSizeRule =
  | { type: "Minimum"; data: number }
  | { type: "Exactly"; data: number };

/**
 * Provenance of `FormatConfig.deck_size`'s magnitude, mirroring the engine's
 * `DeckSizeOrigin`. `DraftSession` (CR 100.2b: a Cube session configures its
 * own minimum deck size) is admitted by the engine for Limited only.
 */
export type DeckSizeOrigin = "Registry" | "DraftSession";

/**
 * Opening-hand / mulligan rule (CR 103.5), mirroring the engine's
 * `MulliganRule`.
 * - `"London"`: CR 103.5 standard — deal 7, each mulligan draws 7 and puts N
 *   cards on the bottom when keeping.
 * - `"DrawTenKeepSeven"`: casual house rule — deal 10 on the opening deal and
 *   put 3 cards on the bottom when keeping; subsequent mulligans draw 7 and
 *   follow CR 103.5.
 */
export type MulliganRule = "London" | "DrawTenKeepSeven";

export interface RangeOfInfluenceConfig {
  default_range: number;
  player_overrides: Record<string, number>;
}

/**
 * CR 100.2a / CR 100.2b / CR 903.5b: a format's default deck-construction
 * copy ceiling, before per-card printed overrides and the basic-land
 * exemption, mirroring the engine's tagged `DeckCopyLimit` enum.
 */
export type DeckCopyLimit =
  | { type: "Unlimited" }
  | { type: "UpTo"; data: number };

/** The largest value an engine `u8` field holds — the bound on
 *  `FormatConfig`'s `u8` thresholds (`poison_counter_threshold`,
 *  `commander_damage_threshold`). */
export const U8_MAX = 255;

/**
 * Horde Magic pregame seating, mirroring the engine's `HordeSeating`
 * (`FormatConfig::horde_seating`). Engine-resolved: the lobby renders it and
 * never re-derives the roster or the anchor rule.
 */
export interface HordeSeating {
  /** Seats the Horde occupies: one per Horde library. */
  roster_size: number;
  /** Smallest table that seats the whole roster plus one survivor. */
  min_players: number;
  /** Seats a hosted lobby reserves as AI for the Horde. */
  reserved_seats: PlayerId[];
  /** Where the Horde anchors under the given AI layout; null when no AI run covers the roster. */
  anchor: PlayerId | null;
  /** Seats designated as the Horde under `anchor`; empty when `anchor` is null. */
  designated_seats: PlayerId[];
}

export interface FormatConfig {
  format: GameFormat;
  starting_life: number;
  min_players: number;
  max_players: number;
  deck_size: DeckSizeRule;
  /** Absent means `Registry` (the engine skips serializing the default). */
  deck_size_origin?: DeckSizeOrigin;
  /** Absent means `London` (the engine skips serializing the default). */
  mulligan_rule?: MulliganRule;
  singleton: boolean;
  command_zone: boolean;
  commander_damage_threshold: number | null;
  /** CR 704.5c: the poison-counter count at which an individual player loses
   *  (a host-adjustable house-rule dial). `null` for the Two-Headed Giant
   *  family, which ignores CR 704.5c and loses to team poison instead. */
  poison_counter_threshold: number | null;
  range_of_influence: RangeOfInfluenceConfig | null;
  team_based: boolean;
  /** Engine-authoritative sideboard policy. This must be sent with every
   * format configuration; the engine intentionally treats a missing policy as
   * `Forbidden` for legacy payloads. */
  sideboard_policy: SideboardPolicy;
  /**
   * Engine-derived predicate: true when the format is a Commander variant
   * (CR 903), independent of `commander_damage_threshold`.
   * The frontend must consume this directly rather than re-listing
   * commander-style format strings client-side.
   */
  uses_commander: boolean;
  /**
   * Engine-derived predicate (mirrors `GameFormat::supplies_fixed_deck`): true
   * when the format's deck is fixed and supplied automatically by the engine,
   * so the player builds/selects nothing (Momir's Madness). The engine always
   * emits it in the format registry; it is optional here (like the engine's
   * `#[serde(default)]`) so hand-built configs need not restate it. Read it via
   * `formatSuppliesDeck`, which goes through the registry — never re-list
   * fixed-deck formats client-side.
   */
  supplies_fixed_deck?: boolean;
  /** Engine-authoritative default deck-construction copy ceiling, before
   * per-card printed overrides and the basic-land exemption. This must be
   * sent with every format configuration, mirroring `sideboard_policy`'s own
   * required-field convention above. */
  default_deck_copy_limit: DeckCopyLimit;
  /**
   * Configured archenemy seat for default Archenemy. Absent outside Archenemy.
   * Also used by Horde: the server remaps it to the AI (Horde) seat at game start.
   */
  archenemy_player?: PlayerId | null;
  /**
   * Per-deck Horde rules; present only for `GameFormat.Horde` (mirrors the
   * engine's `#[serde(skip_serializing_if = "Option::is_none")]`).
   */
  horde_ruleset?: HordeRuleset | null;
  /**
   * Sandbox capability flag: when true the server permits `GameAction.Debug(_)`
   * from any player in the `debug_permitted` set. Off by default. Orthogonal
   * to format — applies on top of any `GameFormat`. Immutable for the life
   * of a session.
   */
  allow_debug_actions: boolean;
  /**
   * Present exactly when `format` is a `Custom:<id>` string, and then
   * `custom_rules.id` must equal that id — the engine's
   * `validate_custom_rules_consistency` enforces the biconditional in both
   * directions and rejects a built-in format that carries rules. Absent (the
   * engine skips serializing `None`) for every built-in format.
   *
   * Display and round-trip only. Never derive a runtime field from it
   * client-side: the engine re-derives the WHOLE config from these rules via
   * `FormatConfig::for_custom_rules` on deserialization and refuses anything
   * that differs.
   */
  custom_rules?: CustomFormatRules | null;
}

/**
 * Authoritative per-format metadata produced by the engine's
 * `get_format_registry` WASM export. Adding a format is a single engine-side
 * edit; frontend components consume this list rather than maintaining parallel
 * format tables.
 */
export interface FormatMetadata {
  format: GameFormat;
  label: string;
  short_label: string;
  description: string;
  group: FormatGroup;
  /** Engine-published key of this format's legality table; null when the card data records none. */
  legality_key: string | null;
  /** Engine-derived: where this format keeps a designated companion (CR 702.139a). */
  companion_slot: CompanionSlot;
  default_config: FormatConfig;
}

/**
 * CR 702.139a: where a format keeps a companion designated before the game,
 * mirroring the engine's `CompanionSlot`. `LimitedPool` designates one pool
 * card that stays a sideboard card (CR 100.4b); `CommanderFamily` is a slot
 * outside the deck; `SideboardOnly` has no slot.
 */
export type CompanionSlot =
  | { type: "SideboardOnly" }
  | { type: "CommanderFamily" }
  | { type: "LimitedPool" };

// ── Lobby ────────────────────────────────────────────────────────────────

/**
 * Wire-level lobby row as broadcast by `phase-server`. Field names are
 * snake_case to match the Rust `LobbyGame` struct exactly — see
 * `crates/server-core/src/protocol.rs`.
 */
export interface LobbyGame {
  game_code: string;
  host_name: string;
  created_at: number;
  has_password: boolean;
  format?: GameFormat;
  current_players?: number;
  max_players?: number;
  /** Display-only version string (e.g. "0.1.11"). */
  host_version?: string;
  /**
   * Git short-hash of the host's build. Used as a hard compatibility gate:
   * when the lobby list renders, rows whose commit doesn't match the
   * client's own build are disabled because the host and guest would run
   * diverged engine rules otherwise.
   */
  host_build_commit?: string;
  /** Optional host-provided label for this room, distinct from their player
   * name. When present, the lobby row shows it as the primary title with
   * the host's player name as secondary metadata. */
  room_name?: string | null;
  /**
   * `true` when the row represents a P2P-brokered room (host runs the
   * engine; guests dial the host). `false`/absent for server-run rooms.
   * Always compare with `=== true` — an older `phase-server` build omits
   * the field entirely, so treating `undefined` as falsy is what we want.
   */
  is_p2p?: boolean;
  /**
   * `true` when the host enabled Sandbox mode for this game (debug actions
   * permitted under host control). Browsers render a SANDBOX badge and prompt
   * joiners to confirm before entering.
   */
  is_sandbox?: boolean;
  /** Draft-specific metadata. Present when the room is a draft pod. */
  draft_metadata?: DraftLobbyMetadata | null;
}

/** Metadata for draft pod lobby entries. */
export interface DraftLobbyMetadata {
  /** Three-letter set code (e.g. "MKM", "OTJ"). For cube drafts, "custom-cube". */
  setCode: string;
  /**
   * Draft kind, as the serialized name of a `DraftKind`. Deliberately not
   * enumerated here: `DRAFT_KINDS` in `adapter/draftKinds.ts` is the single
   * authority, and a second enumeration in a doc comment goes stale silently
   * (this one already had, naming three of the then-five kinds).
   */
  draftKind: string;
  /** Human-readable cube name when the pod is a cube draft. Absent for set drafts. */
  cubeName?: string;
}

/**
 * Broker response to `JoinGameWithPassword` on a `LobbyOnly` server. Gives
 * the guest everything they need to dial the host over PeerJS plus the
 * format and match config so the pre-flight can refuse to dial a room
 * with an incompatible format.
 */
export interface PeerInfo {
  game_code: string;
  host_peer_id: string;
  format_config?: FormatConfig | null;
  match_config: MatchConfig;
  player_count: number;
  filled_seats: number;
  reservation_token?: string | null;
}

/**
 * Read-only join-target lookup returned before deck selection. Lets the
 * client discover format and whether the code targets a brokered P2P room
 * without consuming a seat.
 */
export interface JoinTargetInfo {
  game_code: string;
  is_p2p: boolean;
  format_config?: FormatConfig | null;
  match_config: MatchConfig;
  player_count: number;
  filled_seats: number;
  reservation_token?: string | null;
  reservation_expires_at_ms?: number | null;
  draft_metadata?: DraftLobbyMetadata | null;
}

// ── Match / Series ───────────────────────────────────────────────────────

export type MatchType = "Bo1" | "Bo3";
export type MatchPhase = "InGame" | "BetweenGames" | "Completed";

export interface MatchConfig {
  match_type: MatchType;
  /** CR 733.2a: combo (infinite-loop) detector opt-in, chosen at match creation and
   *  immutable during play. Optional on the wire — omitted means `Off` (the engine's
   *  `#[serde(default)]`), so existing payloads are unchanged. */
  loop_detection?: LoopDetectionMode;
}

export interface MatchScore {
  p0_wins: number;
  p1_wins: number;
  draws: number;
}

/** A match decided outside its games: a forfeit, or a settlement by the organized event. */
export interface MatchForfeitResult {
  winner: PlayerId;
  forfeiting_player: PlayerId;
  cause: "MatchConcede" | "HostKick" | "DisconnectedForfeit" | "EventSettlement";
}

/** Mirrors the engine's `DeckSection`: the deck-list field a printing annotates.
 *  `"unknown"` is a section a newer peer sent that this build does not know. */
export type DeckSection =
  | "main_deck" | "sideboard" | "commander" | "companion" | "attraction_deck"
  | "planar_deck" | "scheme_deck" | "contraption_deck" | "signature_spell" | "unknown";

export type FoilTreatment =
  | "standard" | "surge" | "fracture" | "galaxy" | "retro" | "ripple" | "rainbow"
  | "double_rainbow" | "halo" | "confetti" | "oil_slick" | "step_and_compleat"
  | "mana" | "textured" | "masterpiece" | "first_place" | "chocobo_track";

export type CardFinish = "nonfoil" | "etched" | { foil: FoilTreatment };

/** Mirrors the engine's `CardPrinting`. */
export interface CardPrinting {
  set_code: string;
  collector_number: string;
  /** Opaque metadata retained for round trips. */
  finish?: unknown;
  /** Engine-resolved finish for gameplay display. */
  resolved_finish?: CardFinish;
  automatic_art_catalog_version?: number;
}

/** Mirrors the engine's `DeckPrinting`: an owner's explicit printing for `count` copies. */
export interface DeckPrinting {
  section: DeckSection;
  name: string;
  count: number;
  printing: Pick<CardPrinting, "set_code" | "collector_number" | "finish">;
}

/** Name-only per-player deck list, mirroring the engine's `PlayerDeckList`. */
export interface ReplayPlayerDeckList {
  main_deck: string[];
  sideboard: string[];
  commander: string[];
  planar_deck: string[];
  scheme_deck: string[];
  attraction_deck: string[];
  contraption_deck: string[];
  sticker_sheets: string[];
  signature_spell: string[];
  /** `null` when the deck declares no bracket. */
  bracket_tier: string | null;
  combo_declaration?: import("../types/bracketEstimate").ComboDeclaration;
  /** The owner's explicit printing choices; display-only. Absent when empty. */
  printings?: DeckPrinting[];
  sleeve?: import("../services/sleeves.ts").SleeveRef;
}

/** Mirrors the engine's `DeckList` — the name-only deck payload `initializeGame` accepts. */
export interface ReplayDeckList {
  player: ReplayPlayerDeckList;
  opponent: ReplayPlayerDeckList;
  ai_decks: ReplayPlayerDeckList[];
  ai_difficulties: string[];
}

/**
 * Everything needed to reconstruct a recorded game's starting state — the
 * non-action-sequence half of a replay recording. Mirrors the engine's
 * `ReplayHeader` (`crates/engine/src/types/replay.rs`).
 */
export interface ReplayHeader {
  format_config: FormatConfig;
  match_config: MatchConfig;
  player_count: number;
  first_player: number | null;
  seed: number;
  deck_data: ReplayDeckList | null;
}

export interface DeckCardCount {
  name: string;
  count: number;
}

export interface DeckPoolEntry {
  card: {
    name: string;
  };
  count: number;
}

/**
 * The five basic land types (CR 305.6). Mirrors Rust `BasicLandType`
 * (`phase-ast/src/types/ability.rs`).
 */
export type BasicLandType =
  | "Plains"
  | "Island"
  | "Swamp"
  | "Mountain"
  | "Forest";

/**
 * Discriminated source for a single outside-game candidate. Sideboard entries
 * carry their full `CardFace` so the UI can render them without a sideboard
 * lookup; face-up exile candidates are addressed by their in-game `ObjectId`.
 * Mirrors Rust `OutsideGameChoiceSource` (engine `types/game_state.rs`).
 */
export type OutsideGameChoiceSource =
  | { type: "Sideboard"; data: { sideboard_index: number; card: CardFacePartial } }
  | { type: "FaceUpExile"; data: { object_id: ObjectId } }
  | {
      type: "BoosterPack";
      data: { pack_slot: number; origin: PackOrigin; card: CardFacePartial };
    }
  /** CR 702.139a: the player's revealed companion, still outside the game. */
  | { type: "Companion"; data: { card: CardFacePartial } }
  /** MTR 7.2 + CR 305.6: basic land from Limited outside-the-game supply. */
  | {
      type: "LimitedBasicLand";
      data: { land_type: BasicLandType; card: CardFacePartial };
    };

/**
 * Where an opened booster pack came from, for display. Mirrors Rust
 * `PackOrigin` (engine `types/game_state.rs`).
 */
export type PackOrigin = { type: "Set"; data: string } | { type: "Cube" };

export type OutsideGameSelectionMode = "Standard" | "DifferentNames";

export interface OutsideGameChoiceEntry {
  source: OutsideGameChoiceSource;
  count: number;
  name: string;
  max_selectable?: number;
  conflict_keys?: string[];
}

/**
 * CR 400.11b + CR 608.2d: Lifecycle stage of `WaitingFor::OutsideGameChoice`.
 * Mirrors Rust `OutsideGameChoiceStage` (engine `types/game_state.rs`).
 */
export type OutsideGameChoiceStage =
  | { type: "Direct" }
  | {
      type: "RevealForSubsetChoice";
      data: {
        chooser: "Controller" | "Opponent" | "OwningPlayer";
        choose_count: number;
      };
    }
  | { type: "ChooseRevealedSubset"; data: { owner: PlayerId } };

/**
 * One committed selection on `GameAction::ChooseOutsideGameCards`. Mirrors
 * Rust `OutsideGameSelection` (engine `types/actions.rs`).
 */
export type OutsideGameSelection =
  | { type: "Sideboard"; data: { sideboard_index: number } }
  | { type: "FaceUpExile"; data: { object_id: ObjectId } }
  | { type: "BoosterPack"; data: { pack_slot: number } }
  | { type: "Companion" }
  | { type: "LimitedBasicLand"; data: { land_type: BasicLandType } };

export interface OutsideGameCardUse {
  player: PlayerId;
  sideboard_index: number;
  count: number;
}

// ── Attack Target ───────────────────────────────────────────────────────

export type AttackTarget =
  | { type: "Player"; data: PlayerId }
  | { type: "Planeswalker"; data: ObjectId }
  | { type: "Battle"; data: ObjectId };

export type EntryAttackDestination =
  | { type: "AnyDefender" }
  | { type: "PlayerOrPlaneswalker" }
  | { type: "Exact"; data: { target: AttackTarget } };

export type PermanentEntryMode =
  | { type: "Normal" }
  | { type: "TappedAndAttacking"; data: { destination: EntryAttackDestination } };

export interface MeldSelection {
  source_id: ObjectId;
  partner_id: ObjectId;
  controller: PlayerId;
  expected_source: string;
  expected_partner: string;
  result: string;
  entry: PermanentEntryMode;
}

// CR 508.1c/d + CR 509.1b/c: per-creature combat requirement/restriction the
// engine surfaces on the declare-attackers/blockers waiting payloads for
// display-only badges + Confirm gating. `#[serde(tag = "kind")]` in the engine.
export type CombatRequirement =
  // CR 506.3: `defenders` spans the whole defender category — players,
  // planeswalkers, and battles — so a planeswalker-directed lure (Gideon Jura's
  // "+2") surfaces the same way a player-directed one does.
  | { kind: "MustAttack"; defenders: AttackTarget[]; sources?: ObjectId[] }
  | { kind: "MustBlock"; sources?: ObjectId[]; attackers?: ObjectId[] }
  | { kind: "CantAttack"; sources?: ObjectId[] }
  | { kind: "CantBlock"; sources?: ObjectId[] };

// CR 702.111b (Menace) + CR 509.1b ("except by N or more"): the minimum-blocker
// COUNT floor for one attacker, with `sources` naming the carriers imposing it
// (the attacker itself for Menace; each `MinBlockers` static's carrier otherwise).
// Mirrors the Rust `BlockRequirement`; `sources` omitted when empty.
export interface BlockRequirementInfo {
  count: number;
  sources?: ObjectId[];
}

// CR 702.19: Which trample variant applies to combat damage assignment.
export type TrampleKind = "Standard" | "OverPlaneswalkers";
export type CombatDamageAssignmentMode = "Normal" | "AsThoughUnblocked";

// ── Commander Damage ────────────────────────────────────────────────────

export interface CommanderDamageEntry {
  player: PlayerId;
  commander: ObjectId;
  damage: number;
}

// ── Enums (string literal unions matching Rust serde output) ─────────────

export type Phase =
  | "Untap"
  | "Upkeep"
  | "Draw"
  | "PreCombatMain"
  | "BeginCombat"
  | "DeclareAttackers"
  | "DeclareBlockers"
  | "CombatDamage"
  | "EndCombat"
  | "PostCombatMain"
  | "End"
  | "Cleanup";

/** Turn-direction scope for a phase stop (mirrors engine `PhaseStopScope`). */
export type PhaseStopScope = "AllTurns" | "OwnTurn" | "OpponentsTurns";

/** A single phase stop: the phase to pause at plus its turn-direction scope
 *  (mirrors engine `PhaseStop`). */
export interface PhaseStop {
  phase: Phase;
  scope: PhaseStopScope;
}

/** Standing engine preference for ordinary priority recommendations. */
export type PriorityPassingMode = "Standard" | "SkipLowUseWindows" | "AutoPass" | "FullControl";

/** The modes a player keeps as a saved preference. Auto-pass is not one: the
 *  engine ends it when its owner's next turn begins. */
export type StandingPriorityMode = Exclude<PriorityPassingMode, "AutoPass">;

/** CR 117.3d: which priority representatives a Resolve All request binds.
 *  `Own` is the player-facing button — it pre-commits only the requester and so
 *  can never be blocked by another seat. `Shared` opens the table-wide consent
 *  protocol the engine uses for stack compression. */
export type ResolveAllScope = { type: "Own" } | { type: "Shared" };

export type Zone =
  | "Library"
  | "Hand"
  | "Battlefield"
  | "Graveyard"
  | "Stack"
  | "Exile"
  | "Command";

export type LibraryPosition =
  | { type: "Top" }
  | { type: "Bottom" }
  | { type: "NthFromTop"; n: number }
  // Engine QuantityExpr values are resolved only by the engine. Keep these
  // dynamic library positions wire-exact without making the presentation layer
  // a second quantity evaluator.
  | { type: "BeneathTop"; depth: Record<string, unknown> }
  | { type: "RandomWithinTop"; n: Record<string, unknown> };

export type SearchOrderingHint = "Unordered" | "OrderedToLibraryTop";

// Which of a Telling Time-class remainder split's two decisions a
// `DigRestSplitChoice` prompt still carries (mirrors the engine's
// `DigRestSplitScope`, `serde(rename_all = "snake_case")`):
//   * "partition_and_order" — the acting player owns both decisions;
//   * "partition_only"      — the acting player only picks WHICH cards go on
//                             top; the library's owner is asked for the order
//                             afterwards (CR 401.4);
//   * "order_only"          — the partition is settled and the acting player
//                             (the library's owner) may only reorder WITHIN
//                             each pile, never across the boundary.
export type DigRestSplitScope = "partition_and_order" | "partition_only" | "order_only";

// Narrow source-zone type for a `PayCost` exile-from-hand/graveyard cost —
// only `Hand` (pitch spells) and `Graveyard` (escape) are valid (mirrors the
// engine's `ExileCostSourceZone`).
export type ExileCostSourceZone = "Hand" | "Graveyard";
export type CounterCostSelection = "SingleObject" | "AmongObjects";

// CR 208.1: power is the sole aggregate axis for a tap-creatures cost today
// (Crew CR 702.122a / Saddle CR 702.171a / Teamwork CR 702.194a all use
// TotalPower). Typed as a one-member string-literal union — not `string` —
// so a second engine-side `TapCreaturesAggregateStat` variant is a TS compile
// error at every switch over it, not a silently-ignored field. Mirrors
// `crate::types::ability::TapCreaturesAggregateStat`.
export type TapCreaturesAggregateStat = "TotalPower";

// CR 601.2f + CR 208.1: the aggregate constraint a `TapCreatures` cost
// payment must satisfy. `comparator`/`value` are carried verbatim from the
// engine's `TapCreaturesAggregate` (`crate::types::ability::TapCreaturesAggregate`)
// — the client never re-derives the threshold. Only `GE` ("total power N or
// greater") is constructible by any current engine registration site
// (`TapCreaturesRequirement::total_power_at_least`, Teamwork's sole
// non-test constructor); `gameStateView.ts`'s mapping is written to fail
// loud rather than silently mis-gate if that ever changes.
export type TapCreaturesAggregate = {
  stat: TapCreaturesAggregateStat;
  comparator: Comparator;
  value: number;
};

// CR 107.3a + CR 208.1: mirrors `crate::types::ability::TapCreaturesSelectionMode`
// (no `#[serde(tag=...)]` on the Rust enum, so this uses serde's default
// externally-tagged representation: unit variants are bare strings, the
// newtype variant is `{ "Aggregate": <payload> }`). `Fixed`/`VariableX` are
// the count-bounded forms (existing `confirmedCountSelection` mapping
// applies), as is `AnyNumber` (Burn at the Stake: any subset, including none);
// `Aggregate` is the Crew/Saddle/Teamwork "total power N or
// greater" shape and must gate confirmation on summed power, not count.
export type TapCreaturesSelectionMode =
  | "Fixed"
  | "VariableX"
  | "AnyNumber"
  | { Aggregate: TapCreaturesAggregate };

// CR 701.26a + CR 701.26b: mirrors `crate::types::ability::TapStateChange`
// (`#[serde(tag = "type")]`). The engine owns the direction; absent means Tap
// for older frames/card data.
export type TapStateChangeDto = { type: "Tap" | "Untap" };

// CR 118.3 + CR 601.2b + CR 605.3b: which action a `PayCost` selection applies
// to the chosen objects. Internally tagged (`#[serde(tag = "type")]`).
export type PayCostKind =
  | { type: "Discard" }
  // CR 701.20a: `shared_quality` is the engine-side constraint the revealed
  // cards must satisfy ("two cards that share a color"); the engine validates
  // the selection, so it is opaque pass-through here.
  | { type: "Reveal"; shared_quality?: unknown }
  | { type: "Sacrifice" }
  | { type: "ReturnToHand" }
  | { type: "ExileFromZone"; zone: ExileCostSourceZone }
  // CR 118.3 + CR 401.4: chosen cards from the payer's hand or graveyard go on
  // the top or bottom of their library. The `SelectCards` order is the owner's
  // arrangement: the first card ends up nearest the top.
  | { type: "PutIntoLibrary"; zone: ExileCostSourceZone; position: LibraryPosition }
  // CR 118.3 + CR 122.1: `count` counters go on the one chosen permanent (Lethal
  // Sting). `PayCost.count` is the number of permanents, always 1.
  | { type: "PutCounters"; counter_type: CounterType; count: number }
  // CR 702.167a/b: Craft materials exile across the battlefield/graveyard union.
  // `materials` is the engine-side `TargetFilter` the choices were drawn from;
  // the modal only renders `choices`, so it is opaque pass-through here.
  | { type: "ExileMaterials"; materials: unknown }
  // CR 601.2h + CR 701.13: Exile a battlefield permanent you control as an
  // additional/alternative cost (Food Chain class; Lunar Hatchling's escape
  // "Exile a land you control"). `filter` is the engine-side
  // `Option<TargetFilter>` the choices were drawn from; the modal only renders
  // `choices`, so it is opaque pass-through here.
  | { type: "ExilePermanent"; filter: unknown }
  | { type: "ExileFromManaZone"; zone: Zone }
  | { type: "RemoveCounter"; counter_type: CounterMatch; count: number; selection: CounterCostSelection }
  // CR 601.2b + CR 107.3a + CR 208.1: `mode` is the single authority for
  // which of the `TapCreaturesRequirement` selection semantics this
  // payment carries (mirrors `crate::types::game_state::PayCostKind::TapCreatures`'s
  // doc comment). See `TapCreaturesSelectionMode` above.
  | { type: "TapCreatures"; mode: TapCreaturesSelectionMode; direction?: TapStateChangeDto }
  | { type: "Behold"; action: "ChooseOrReveal" | "ExileChosen" };

// CR 701.59a: resumption context after a `CollectEvidenceChoice`. The frontend
// reads only the tag; the inner payload is opaque pass-through.
export type CollectEvidenceResume =
  | { type: "Casting"; data: unknown }
  | { type: "Effect"; data: unknown }
  | { type: "Resolution"; data: { source_id: ObjectId } }
  | { type: "ManaAbility"; data: unknown };

type AdditionalCostOrigin =
  | "Kicker"
  | "Casualty"
  | "Offspring"
  | "Squad"
  | "Replicate"
  | "Conspire"
  | "Bargain"
  | "Teamwork"
  | "Gift"
  | "Printed"
  | "Other";

// CR 118.12 + CR 601.2b + CR 605.3b + CR 702.37e: resumption context after a `PayCost`
// choice. The frontend treats the inner pending payload as opaque pass-through.
export type CostResume =
  | { type: "Spell"; Spell: PendingCast }
  | {
      type: "SpellCost";
      Spell: PendingCast;
      cost: unknown;
      source:
        | "Other"
        | "Offering"
        | "Emerge"
        | { Additional: AdditionalCostOrigin }
        | { PlayerAction: PlayerActionKind };
    }
  | { type: "Resolution" }
  | { type: "ManaAbility"; ManaAbility: unknown }
  | {
      type: "TurnFaceUp";
      source?: ObjectIncarnationRef;
      object_id?: number;
      cost_source: "Morph" | "Megamorph" | "Disguise" | "ManifestManaCost";
      remaining_cost?: unknown;
    }
  // CR 805.6: one hero's step of a collective tap-creatures payment. The
  // client renders it as an ordinary any-subset prompt; the engine owns the
  // session (per-hero prompts, combined threshold).
  | {
      type: "TeamTapPayment";
      aggregate: TapCreaturesAggregate;
      eligible: ObjectId[];
      selected: ObjectId[];
      remaining: PlayerId[];
      filter: unknown;
      ability: unknown;
    };

export type ManaColor = "White" | "Blue" | "Black" | "Red" | "Green";

export type CoreType =
  | "Artifact"
  | "Creature"
  | "Enchantment"
  | "Instant"
  | "Land"
  | "Planeswalker"
  | "Sorcery"
  | "Tribal"
  | "Battle"
  | "Kindred"
  | "Dungeon";

export type ManaType = "White" | "Blue" | "Black" | "Red" | "Green" | "Colorless";
export type ConvokeMode = "Convoke" | "Waterbend" | "Improvise" | "Delve";
/** CR 709.5b: one printed Room half's identity — the name and mana cost it
 *  contributes while unlocked (CR 709.5), and the cost its door demands to
 *  unlock (CR 709.5e). Mirrors `engine::types::ability::RoomHalfIdentity`. */
export interface RoomHalfIdentityView {
  name: string;
  mana_cost: ManaCost;
}

/** CR 709.5b: a Room's two halves in PRINTED order. `right` is absent on a Room
 *  printed without a second half. Mirrors
 *  `engine::types::ability::RoomCopiableHalves`. */
export interface RoomHalvesView {
  left: RoomHalfIdentityView;
  right?: RoomHalfIdentityView | null;
}

export type RoomDoor = "Left" | "Right";

// CR 709.5f-g: Operation a lock/unlock-door effect performs on a Room door
// (half). Mirrors the engine `DoorLockOp` enum (`#[serde(tag = "type")]` —
// internally tagged, so serializes as `{ "type": "Unlock" }`). `LockOrUnlock`
// is the "lock or unlock a door" disjunction where the player chooses both the
// operation and the half at resolution (Keys to the House, Marina Vendrell).
export type DoorLockOp =
  | { type: "Unlock" }
  | { type: "Lock" }
  | { type: "LockOrUnlock" };

/**
 * Display-layer projection of the engine's `ManaProduction` enum. One variant
 * per producer shape so colorless and commander-identity producers reach the
 * frontend with full fidelity (the previous `ManaColor[]` shape silently
 * dropped both classes). Engine-derived; the frontend renders pips verbatim.
 *
 * - `Color` — a specific WUBRG color (CR 106.1a).
 * - `Colorless` — colorless `{C}` (CR 106.1b). War Room, Wastes.
 * - `OneOfColors` — controller picks one color from the listed set per
 *   activation (CR 106.4). City of Brass, Mana Confluence.
 * - `CombinationOfColors` — controller assigns each unit independently across
 *   the listed set (CR 106.4). Cascading Cataracts.
 * - `AnyInCommandersIdentity` — Command Tower / Path of Ancestry. Resolve the
 *   pip set against the controller's `commander_color_identity` (CR 903.4).
 */
export type ManaPip =
  | { type: "Color"; data: ManaColor }
  | { type: "Colorless" }
  | { type: "OneOfColors"; data: ManaColor[] }
  | { type: "CombinationOfColors"; data: ManaColor[] }
  | { type: "AnyInCommandersIdentity" };

// ── Mana ─────────────────────────────────────────────────────────────────

// Mirrors `crate::types::mana::ManaRestriction` (externally-tagged serde:
// unit variants serialize as bare strings, data variants as
// `{ VariantName: payload }`). `KeywordKind` is the engine's large unit-only
// keyword enum — serialized as a bare keyword string (e.g. "Flashback").
export type KeywordKind = string;

export type Comparator = "GT" | "LT" | "GE" | "LE" | "EQ" | "NE";

export type AbilityActivationScope = "OfSpellType" | "Any" | "AnyNonSpellPayment";

export type AbilityTag = {
  type:
    | "Boast"
    | "Evolve"
    | "Exhaust"
    | "Outlast"
    | "Cycling"
    | "Backup"
    | "PowerUp"
    | "Equip"
    | "Augment"
    | "Modular";
};

export type ZoneSpendPolarity = "From" | "NotFrom";

export type ZoneSpend =
  | Zone
  | { zone: Zone; polarity?: ZoneSpendPolarity };

export type SpellCostCriterion =
  | { ManaValue: { comparator: Comparator; value: number } }
  | "HasXInCost";

export type SpecialAction =
  | "CompanionToHand"
  | "UnlockDoor"
  | "Plot"
  | "TurnFaceUp"
  | "RollPlanarDie"
  // CR 116.2c: pay a continuous effect's printed termination cost to end it.
  | "EndContinuousEffect"
  // CR 116.2h: pay {2} to exile a card with foretell from hand face down.
  | "Foretell"
  | "Suspend";

// Mirrors `crate::types::mana::SpellProperty` (CR 106.6): a static property of
// the spell a restricted mana may be spent on. Plain externally-tagged payload.
export type SpellProperty =
  | "Commander"
  | "NotOwnedByCaster"
  | "NoAbilities"
  | "WithoutXInManaCost"
  | "Noncreature"
  | "Kicked";

export type ManaRestriction =
  // "Spend this mana only to cast spells."
  | "OnlyForSpell"
  // "Spend this mana only to cast creature/artifact spells."
  | { OnlyForSpellType: string }
  // "Spend this mana only to cast a creature spell of the chosen type."
  | { OnlyForCreatureType: string }
  // "Spend this mana only to cast creature spells or activate creature abilities."
  | {
      OnlyForTypeSpellsOrAbilities: {
        spell_type: string;
        ability: AbilityActivationScope;
      };
    }
  // "Spend this mana only to activate an ability with the named engine tag."
  | { OnlyForTaggedActivation: AbilityTag }
  // "Spend this mana only to cast spells with flashback."
  | { OnlyForSpellWithKeywordKind: KeywordKind }
  // "Spend this mana only to cast spells with flashback from a graveyard."
  | { OnlyForSpellWithKeywordKindFromZone: [KeywordKind, Zone] }
  // "Spend this mana only to cast a spell whose mana value meets the threshold."
  | {
      OnlyForSpellWithManaValue: {
        comparator: Comparator;
        value: number;
      };
    }
  // "Spend this mana only to cast a spell matching one of the cost criteria."
  | {
      OnlyForSpellMatchingCostCriteria: {
        spell_type?: string;
        criteria: SpellCostCriterion[];
      };
    }
  // "Spend this mana only to cast a spell whose color count meets the threshold."
  | {
      OnlyForSpellWithColorCount: {
        comparator: Comparator;
        count: number;
      };
    }
  // "Spend this mana only to cast spells of the source's chosen color."
  | { OnlyForSpellColor: ManaColor }
  // "Spend this mana only to cast a spell from, or not from, the named zone."
  | { OnlyForSpellFromZone: ZoneSpend }
  // "This mana can't be spent to cast spells from the named zone."
  | { CannotCastSpellFromZone: Zone }
  // "Spend this mana only to cast a face-down spell."
  | "OnlyForFaceDownSpell"
  // "Spend this mana only to cast your commander" / "spells you don't own" /
  // "creature spells with no abilities" / "a spell that's one or more colors
  // without {X} in its mana cost" (CR 106.6).
  | { OnlyForSpellProperty: SpellProperty }
  // "Spend this mana only to activate abilities."
  | "OnlyForActivation"
  // "Spend this mana only on costs that include {X}."
  | "OnlyForXCosts"
  // "Spend this mana only on a payment satisfying any nested restriction."
  | { OnlyForAny: ManaRestriction[] }
  // "Spend this mana only on the named special action."
  | { OnlyForSpecialAction: SpecialAction }
  // A source-dependent restriction could not resolve its required choice.
  | "Impossible"
  // Internal convoke-tap marker — never surfaced to the player.
  | "ConvokePayment";

// Mirrors `crate::types::mana::ManaSpellGrant` (CR 106.6) — properties this
// mana grants to the spell it is spent on. Externally-tagged serde.
export type ManaSpellGrant =
  | "CantBeCountered"
  | {
      AddKeywordUntilEndOfTurn: {
        keyword: Keyword;
        restriction?: ManaRestriction | null;
      };
    };

export interface ManaUnit {
  color: ManaType;
  source_id: ObjectId;
  // CR 118.3a: stable per-unit id used to pin which pool unit pays a cost.
  // `0` is the unstamped sentinel (convoke markers / detached preview pools).
  pip_id: number;
  snow: boolean;
  restrictions: ManaRestriction[];
  // `#[serde(default, skip_serializing_if = "Vec::is_empty")]` — absent when empty.
  grants?: ManaSpellGrant[];
}

export interface ManaPool {
  mana: ManaUnit[];
}

export type ManaCost =
  | { type: "NoCost" }
  | { type: "Cost"; shards: ManaCostShard[]; generic: number }
  | { type: "SelfManaCost" }
  | { type: "SelfManaValue" }
  | { type: "SelfManaCostReduced"; reduction: number };

/**
 * CR 107.4: one mana-cost component, serialized as its Rust enum variant name
 * ("White", "GreenWhite", "ColorlessBlue", ...). Rendered, never parsed for
 * meaning — the engine owns every decision that depends on what a shard is.
 */
export type ManaCostShard = string;

/**
 * CR 118.7b/c/d: how far a mana cost reduction reaches when one of its colored
 * units finds no matching pip. "SpillsToGeneric" is the rules default;
 * "ColoredManaOnly" is the card-level override printed as "This effect reduces
 * only the amount of colored mana you pay". Omitted by the engine when it is
 * the default.
 */
export type CostReductionReach = "SpillsToGeneric" | "ColoredManaOnly";

export type CastFrequency =
  | "Unlimited"
  | "OncePerTurn"
  | "OncePerTurnPerPermanentType";

export type CastingVariant =
  | { type: "Normal" }
  | { type: "Adventure" }
  | { type: "Omen" }
  | { type: "Warp" }
  | { type: "Escape" }
  | { type: "Retrace" }
  | { type: "Harmonize" }
  | { type: "Mayhem" }
  | { type: "Flashback" }
  | { type: "Aftermath" }
  | {
      type: "GraveyardPermission";
      data: {
        source: ObjectId;
        frequency: CastFrequency;
        slot_type?: CoreType | null;
        graveyard_destination_replacement?: Zone | null;
      };
    }
  | { type: "HandPermission"; data: { source: ObjectId; frequency: CastFrequency } }
  | { type: "Sneak"; data: { returned_creature: ObjectId; placement?: unknown | null } }
  | { type: "WebSlinging"; data: { returned_creature: ObjectId } }
  | { type: "Miracle" }
  | { type: "Madness" }
  | { type: "Evoke" }
  | { type: "Suspend" }
  | { type: "Plot" }
  | { type: "Foretell" }
  | { type: "Overload" }
  | { type: "Bestow" }
  | { type: "Blitz" }
  | { type: "Mutate" }
  | { type: "Awaken" }
  | { type: "Cleave" }
  | { type: "Impending" }
  | { type: "MoreThanMeetsTheEye" }
  | { type: "Prototype" }
  | { type: "FaceDown" }
  | { type: "Freerunning" }
  | { type: "Fuse" };

export type CastingVariantFace = "Current" | "Left" | "Right";

export interface CastingVariantChoiceOption {
  variant: CastingVariant;
  face: CastingVariantFace;
  mana_cost: ManaCost;
  /** CR 601.2f-h: the non-mana part of the alternative cost this option pays. */
  additional_cost?: SerializedAbilityCost | null;
  /**
   * CR 601.2a + CR 601.2b: the graveyard permission this option is announced
   * under. Present for every cast through a graveyard-cast permission.
   */
  authority?: CastAuthorityChoice | null;
  /**
   * CR 601.2a + CR 601.2b: the top-of-library permission this option is
   * announced under. Present only when two or more top-of-library permissions
   * admit the card and the caster must announce one: their terms differ, or
   * each is its own once-each-turn permission.
   */
  library_permission?: TopOfLibraryCastLatch | null;
  /** The exact object-attached grant elected by this option. */
  casting_permission_index?: number | null;
  casting_permission_source?: ObjectId | null;
  casting_permission_source_name?: string | null;
  /**
   * CR 113.2c + CR 601.2b: the keyword instance whose alternative cost this
   * option pays (Deep Analysis' printed flashback or Lier's granted one).
   * Engine-authored; absent for options with no instance to elect.
   */
  alternative_cost_keyword?: Keyword | null;
}

/** CR 601.2a + CR 609.4b: the terms of a top-of-library cast permission. */
export interface TopOfLibraryCastLatch {
  spell_id: ObjectId;
  source: ObjectId;
  frequency: CastFrequency;
  alt_cost?: SerializedAbilityCost;
  // Mirrors the engine `ManaSpendPermission` enum (fieldless variants,
  // serialized as bare strings).
  mana_spend_permission?: "AnyTypeOrColor" | "AnyColor";
  enters_modifications?: PendingEntersModifications;
}

/** CR 601.2a: one graveyard-cast permission grant: its source and the grant on it. */
export interface GraveyardPermissionId {
  source: ObjectId;
  grant:
    | { type: "Static"; index: number }
    | { type: "Transient"; effect_id: number; modification: number };
}

/** CR 601.2a + CR 601.2b: what the player announces for a graveyard-permission cast. */
export interface AnnouncedGraveyardPermission {
  permission: GraveyardPermissionId;
  /** Opaque; compared only for equality by the engine. */
  grant_digest: string;
  slot_type?: CoreType | null;
}

/** CR 601.2f: a graveyard permission's extra cost and whether it replaces the mana cost. */
export interface CastExtraCost {
  cost: SerializedAbilityCost;
  mode: "Alternative" | "Additional";
}

/** The engine-authored terms of a casting option's graveyard permission, for display. */
export interface CastAuthorityChoice {
  announcement: AnnouncedGraveyardPermission;
  extra_cost?: CastExtraCost | null;
  enters_with_counter?: CounterType | null;
  frequency: CastFrequency;
  graveyard_destination_replacement?: Zone | null;
}

export type CastPaymentMode =
  | { type: "Auto" }
  | { type: "AutoExceptSacrificialMana" }
  | { type: "Manual" };

// Un-card actions (silver-border sets; no CR entry). Mirrors
// `crates/engine/src/types/un_actions.rs`.
export type PhysicalTell = "TouchFace" | "TouchTable" | "Laugh" | "FlickCards";

export type UnTell =
  | { type: "Physical"; data: PhysicalTell }
  | { type: "Said"; data: { text: string } };

/** One entry of the Un-actions menu, derived by the engine from the Gotcha
 *  abilities in play (`UnActionState.menu`). */
export type UnTellKind =
  | { type: "Physical"; data: PhysicalTell }
  | { type: "SaysWord" }
  | { type: "SaysNumber" };

export type UnAction =
  | { type: "SetEnabled"; data: { enabled: boolean } }
  | { type: "PerformTell"; data: { tell: UnTell } }
  | { type: "SayGotcha"; data: { source_id: ObjectId; returns: ObjectId } }
  | { type: "TouchObject"; data: { target: ObjectIncarnationRef } };

export interface GotchaOffer {
  id: number;
  player: PlayerId;
  /// The object carrying the Gotcha ability and the card it returns, each bound
  /// to its occurrence (object id + incarnation) and the zone it was in when the
  /// window opened (CR 400.7: a zone change makes a new object, so a bare
  /// ObjectId goes stale).
  source: ObjectIdentityBinding;
  returns: ObjectIdentityBinding;
}

/// Mirrors `crates/engine/src/types/identifiers.rs::ObjectIdentityBinding`:
/// an object occurrence (id + incarnation) pinned to the zone it was in.
export interface ObjectIdentityBinding {
  reference: { object_id: ObjectId; incarnation: number };
  expected_zone: Zone;
}

export interface UnActionState {
  enabled_players?: PlayerId[];
  gotcha_offers?: GotchaOffer[];
  menu?: UnTellKind[];
  /** Objects with a functioning touch ability ("Whenever a player's skin or
   *  fingernail touches this creature", Vile Bile). The client reports a touch
   *  (`TouchObject`) when an opted-in player's pointer enters one of them. */
  touchable?: ObjectIncarnationRef[];
}

/// Mirrors `crates/phase-ast/src/types/un_actions.rs::PhrasePace`: how a spoken
/// payment must be delivered. `Quickly` carries the engine's window between
/// repetitions (Toy Boat's "Say \"Toy Boat\" quickly").
export type PhrasePace =
  | { type: "Said" }
  | { type: "Quickly"; max_gap_ms: number };

/// Mirrors `engine::types::un_actions::SayPhrasePayment`: the engine-owned
/// instance of a timed spoken payment (Toy Boat's "Say \"Toy Boat\" quickly").
/// `owed` is the total the printed cost requires, `said` how many the engine has
/// accepted, and `deadline_ms` the host instant by which the next saying must
/// arrive. The client renders this progress and reports clicks with host stamps;
/// it never decides whether a pause was in time.
export interface SayPhrasePayment {
  id: number;
  owed: number;
  said: number;
  clock_ms: number;
  last_seq?: number;
  last_said_ms?: number;
  deadline_ms?: number;
}

/// Mirrors `server_core::protocol::SayPhraseExpiryTarget`: the live timed
/// spoken payment an expiry authority must time — its payer, authorized
/// submitter, engine-minted payment id and the epoch-millisecond deadline of
/// the next saying.
export interface SayPhraseExpiryTarget {
  payer: PlayerId;
  submitter: PlayerId;
  payment: number;
  deadline_ms: number;
}

/// Mirrors `engine::types::un_actions::SayPhraseReport`: whether a host
/// observation of a timed spoken payment is a saying or only the host's clock.
export type SayPhraseReport = "Saying" | "Expiry";

export type UnlessCost =
  | {
      type: "SayPhrase";
      phrase: string;
      pace?: PhrasePace;
      /// CR 702.24a: one saying per age counter for a cumulative upkeep.
      repetitions?: number;
    }
  | { type: "Fixed"; cost: ManaCost }
  | { type: "DynamicGeneric"; quantity: unknown }
  | { type: "PayLife"; amount: number }
  | { type: "DiscardCard" }
  | { type: "Sacrifice"; count: number; filter: TargetFilter }
  | { type: "ReturnToHand"; count: number; filter: TargetFilter };

// CR 118.12a: Player decision at an `UnlessPaymentChooseCost` prompt. Mirrors
// the Rust `UnlessCostBranch` enum (`crates/engine/src/types/actions.rs`).
// `Decline` falls through to the effect happening; `Pay { index }` selects
// the sub-cost by its position in `UnlessPaymentChooseCost.costs`.
export type UnlessCostBranch =
  | { type: "Decline" }
  | { type: "Pay"; data: { index: number } };

// ── Card Types ───────────────────────────────────────────────────────────

export interface CardType {
  supertypes: string[];
  core_types: string[];
  subtypes: string[];
}

// ── Counter Types ────────────────────────────────────────────────────────

/**
 * Counter type keys matching the Rust CounterType serde output.
 * These are the exact strings used as keys in `obj.counters`.
 */
export type CounterType =
  | "P1P1"
  | "M1M1"
  | "loyalty"
  | "lore"
  | "stun"
  | (string & {});

export type CounterMatch =
  | { type: "Any" }
  | { type: "OfType"; data: CounterType };

// ── Chosen Attributes ─────────────────────────────────────────────────────

/**
 * Persistent choices attached to a permanent by the engine
 * (`serde(tag = "type", content = "value")`), e.g. "chosen card name".
 */
export type ChosenAttribute =
  | { type: "Color"; value: ManaColor }
  | { type: "CreatureType"; value: string }
  | { type: "BasicLandType"; value: string }
  | { type: "CardType"; value: CoreType }
  | { type: "OddOrEven"; value: "Odd" | "Even" }
  | { type: "CardName"; value: string }
  | { type: "Number"; value: number }
  | { type: "Player"; value: PlayerId }
  | { type: "TwoColors"; value: [ManaColor, ManaColor] }
  | { type: "TributeOutcome"; value: "Paid" | "Declined" }
  | { type: "Keyword"; value: Keyword }
  | { type: "Label"; value: string };

export type CounterMoveChoice = {
  destination_id: ObjectId;
  counter_type: CounterType;
  count: number;
};

export type CounterCostChoice = {
  object_id: ObjectId;
  counter_type: CounterType;
  count: number;
};

export interface AmountAssignmentControls {
  remaining: number | null;
  confirmable: boolean;
  exactConfirmable: boolean;
  rows: { canIncrement: boolean; canDecrement: boolean }[];
}

export type CounterRemovalBudget = {
  object_id: ObjectId;
  counters: [CounterType, number][];
};

export type CounterRemovalResponse =
  | { type: "Decline" }
  | { type: "Remove"; rows: CounterCostChoice[] };

export type PlayerCounterKind =
  | "Poison"
  | "Experience"
  | "Rad"
  | "Ticket";

// ── Keywords ─────────────────────────────────────────────────────────────

/**
 * Keyword type matching the Rust Keyword enum's serde output.
 * Simple keywords serialize as strings (e.g. "Flying").
 * Parameterized keywords serialize as objects (e.g. { Equip: { Cost: ... } }).
 */
// eslint-disable-next-line @typescript-eslint/no-explicit-any
export type Keyword = string | Record<string, any>;

// ── Token body characteristics ──────────────────────────────────────────
// Shared by TokenSpec (runtime), TokenPreset (catalog), and
// DebugAction::CreateToken (debug payload). Single source of truth on
// the Rust side; this mirrors `engine::types::proposed_event::TokenCharacteristics`.

export type Supertype = "Legendary" | "Basic" | "Snow" | "World" | "Ongoing";

export interface TokenCharacteristics {
  display_name: string;
  power: number | null;
  toughness: number | null;
  loyalty?: number | null;
  core_types: CoreType[];
  subtypes: string[];
  supertypes: Supertype[];
  colors: ManaColor[];
  keywords: Keyword[];
}

/**
 * Which keyword action put a permanent onto the battlefield face down
 * (engine `FaceDownCause`). Only meaningful while `face_down` is true.
 * `TurnedFaceDown` is the Ixidron class, for which no marker token is printed.
 */
export type FaceDownCause =
  | "Manifest"
  | "Morph"
  | "Cloak"
  | "Disguise"
  | "TurnedFaceDown";

export interface TokenImageRef {
  scryfall_id: string;
  scryfall_oracle_id?: string | null;
  face_name?: string | null;
  preset_id: string;
}

/** Engine-owned intrinsic token body for shape-based art lookup (mirrors
 *  Rust `TokenArtDescriptor`). Derived from printed (`base_*`) stores only —
 *  pumps, color setters, and grants never contribute. Absent for cards,
 *  non-token objects, and tokens from older snapshots (which fall back to
 *  the legacy live-field lookup). */
export interface TokenArtDescriptor {
  power: number | null;
  toughness: number | null;
  colors: ManaColor[];
  subtypes: string[];
  /** Keyword family names (`KeywordKind` discriminants, e.g. "FirstStrike";
   *  `Unknown` keywords carry their raw payload instead). */
  keywords: string[];
  has_abilities: boolean;
}

export type TokenPtProvenance =
  | "FixedOrAbsent"
  | {
      SourceDefinedOrDynamic: {
        power?: string | null;
        toughness?: string | null;
      };
    };

// ── CR 701.57a + CR 702.85a: Cast/decline choice for Discover and Cascade ──

export type CastChoice = { type: "Cast" } | { type: "Decline" };

export type AutoMayChoice = { type: "Accept" } | { type: "Decline" };

export type MayTriggerAutoChoiceScope = { type: "ExactInstance" } | { type: "SameCard" };

export type MayTriggerOrigin =
  | { type: "Definition"; definition_ref: TriggerDefinitionRef }
  | { type: "Printed"; trigger_index: number }
  | { type: "Keyword"; keyword: string };

export interface MayTriggerAutoChoiceKey {
  player: PlayerId;
  source_id: ObjectId;
  origin: MayTriggerOrigin;
}

export interface PrintedCardRef {
  oracle_id: string;
  face_name: string;
}

export type MayTriggerAutoChoiceSelector =
  | {
      type: "ExactInstance";
      data: { player: PlayerId; source_id: ObjectId; origin: MayTriggerOrigin };
    }
  | {
      type: "SameCard";
      data: { player: PlayerId; printed_ref: PrintedCardRef; printed_occurrence: number };
    };

export interface MayTriggerAutoChoiceRecord {
  selector: MayTriggerAutoChoiceSelector;
  choice: AutoMayChoice;
}

// CR 603.5: The mutation a `SetMayTriggerAutoChoice` action performs on the
// acting player's stored "don't ask again" auto-choices for optional ("may")
// triggers. `Remove` echoes a stored selector verbatim; `ClearAll` drops every
// stored auto-choice belonging to the acting player.
export type MayTriggerAutoChoiceOp =
  | { type: "Remove"; data: { selector: MayTriggerAutoChoiceSelector } }
  | { type: "ClearAll" };

// CR 603.3b: A live `OrderTriggers` answer is the only way to save a
// trigger-ordering preference. This public action only forgets the acting
// player's saved preferences.
export type TriggerOrderTemplateOp = { type: "ClearAll" };

// CR 603.3b: Order-insensitive identity of a recurring decision group — the
// canonical sorted (identity, multiplicity) source multiset plus its kind.
// Mirrors engine `DecisionGroupKey` / `DecisionKind`
// (analysis/decision_template.rs).
export type DecisionKind = "TriggerOrdering" | "LoopChoice";

export interface DecisionGroupKey {
  sources: [DecisionSource, number][];
  kind: DecisionKind;
}

// ── Casting Permission ───────────────────────────────────────────────────

export interface ResolutionCastFacePolicy {
  /** Normalized engine filter, preserved verbatim across resolution pauses. */
  filter: TargetFilter;
  /** Real resolving source used for source-relative filter evaluation. */
  source_id: ObjectId;
  /** Real controller of that resolving source. */
  controller: PlayerId;
  /** Fixed cast-time constraint; null is the explicit no-extra-constraint form. */
  constraint: Record<string, unknown> | null;
  /** Instruction authority; absent means "Cast". "Play" also admits a land face. */
  play_mode?: "Cast" | "Play";
}

/** Opaque identity for a delayed trigger installed by a resolution cast offer. */
export interface ResolutionCastDelayedTriggerReceipt {
  token: number;
  instance: number;
  source_id: ObjectId;
}

export interface ResolutionCastCleanup {
  source_id: ObjectId;
  face_policy: ResolutionCastFacePolicy;
  exiled_misses: ObjectId[];
  reject_action: Record<string, unknown>;
  success_action: Record<string, unknown>;
  /** Absent for legacy and empty cleanup payloads. */
  delayed_trigger_receipts?: ResolutionCastDelayedTriggerReceipt[];
}

export type CastCostModifier = {
  /** CR 601.2f: direction only — the engine never serializes a `Minimum`
   *  here; a cost floor is a board-wide static, not a per-grant rider. */
  mode: "Raise" | "Reduce";
  amount: ManaCost;
};

export type CastingPermission =
  | { type: "AdventureCreature" }
  | {
      type: "ExileWithAltCost";
      cost: ManaCost;
      resolution_cleanup?: ResolutionCastCleanup;
      /** CR 601.2f: "Spells you cast this way cost {N} more/less to cast."
       *  Absent when the grant carries no such rider. Display only — the
       *  engine has already applied it to every cost it reports. */
      cast_cost_modifier?: CastCostModifier;
    }
  | {
      /** Non-mana alternative cost carried by the same exile-cast grant. */
      type: "ExileWithAltAbilityCost";
      cost: SerializedAbilityCost;
      /** Optional engine-enforced condition for using this grant. */
      constraint?: Record<string, unknown>;
      /** Player to whom the engine granted this permission. */
      granted_to?: PlayerId;
      /** Grant lifetime; unit variants serialize as strings and payload variants as objects. */
      duration?: string | Record<string, unknown>;
      /** Source whose identity can bound the grant's duration. */
      source_id?: ObjectId;
      /** CR 601.2f: see `ExileWithAltCost.cast_cost_modifier`. */
      cast_cost_modifier?: CastCostModifier;
    }
  | {
      type: "PlayFromExile";
      duration: string | Record<string, unknown>;
      graveyard_replacement?: SpellStackToGraveyardReplacement;
      provenance?: "Impulse" | "LandLookCompanion" | "GraveyardAdventure";
      /** CR 601.2f: see `ExileWithAltCost.cast_cost_modifier`. CR 305.1: a
       *  land played under this same grant is never a spell and is
       *  unaffected by it. */
      cast_cost_modifier?: CastCostModifier;
    }
  | { type: "WarpExile"; castable_after_turn: number };

// ── Game Restriction ────────────────────────────────────────────────────

export type RestrictionExpiry =
  | { type: "EndOfTurn" }
  | { type: "EndOfCombat" }
  | { type: "UntilPlayerNextTurn"; player: PlayerId }
  | { type: "UntilEndOfNextTurnOf"; player: PlayerId }
  // CR 611.2a + CR 500.7: the granted extra turn named by the preceding
  // instruction of the same resolution; `turn` is `ExtraTurnId` (a u64
  // serialized as a number, 0 = no minted turn).
  | { type: "UntilEndOfGrantedTurn"; turn: number };

export type RestrictionScope =
  | { type: "SourcesControlledBy"; data: PlayerId }
  | { type: "SpecificSource"; data: ObjectId }
  | { type: "DamageToTarget"; data: ObjectId };

export type GameRestriction =
  | {
      type: "DamagePreventionDisabled";
      source: ObjectId;
      expiry: RestrictionExpiry;
      scope?: RestrictionScope | null;
    }
  | {
      // CR 101.2 + CR 601.2a: player-scoped activity prohibition. Mirrored
      // loosely — the display layer never inspects the nested activity axis.
      type: "ProhibitActivity";
      source: ObjectId;
      affected_players: Record<string, unknown>;
      expiry: RestrictionExpiry;
      activity: Record<string, unknown>;
    }
  | {
      // CR 611.2a + CR 614.1d: floating "cards can't enter the battlefield from
      // <zone>" restriction (Bad Wolf Bay). Mirrors the engine variant.
      type: "CantEnterBattlefieldFrom";
      source: ObjectId;
      expiry: RestrictionExpiry;
      filter: TargetFilter;
    };

export interface SerializedManaProduction {
  type: string;
  colors?: string[];
  [key: string]: unknown;
}

export interface SerializedAbilityEffect {
  type?: string;
  produced?: SerializedManaProduction;
  [key: string]: unknown;
}

export interface SerializedAbility {
  cost?: SerializedAbilityCost;
  effect?: SerializedAbilityEffect;
  description?: string;
  /** Derived by the engine (AbilityDefinition::consumes_source): true when
   *  paying this ability's cost discards the source card itself (cycling,
   *  Channel). Absent / false otherwise. The UI uses this to require a
   *  confirmation modal for a lone card-consuming action — see
   *  requiresConfirmation in viewmodel/cardActionChoice.ts. */
  consumes_source?: boolean;
  /** Derived by the engine (CR 605.1a, mana_abilities::is_mana_ability): true
   *  when this is a mana ability. Absent / false otherwise. The UI uses this to
   *  route mana-tap affordances instead of introspecting the effect AST — see
   *  isManaObjectAction in viewmodel/cardActionChoice.ts. */
  is_mana_ability?: boolean;
  [key: string]: unknown;
}

export type ChooseFromZoneConstraint =
  | { type: "DistinctCardTypes"; categories: string[] }
  | { type: "SharesQualities"; qualities: string[]; relation: SharedQualityRelation }
  | { type: "TotalManaValue"; comparator: string; value: number }
  | { type: "MatchEachFilter"; filters: TargetFilter[] };

// Mirrors Rust `SharedQualityRelation` (relation among the chosen cards).
export type SharedQualityRelation = "Shares" | "DoesNotShare";

// Mirrors Rust `ObjectSelectionCardinality` (CR 608.2d resolution-time choice
// cardinality). Omitted on the wire when it is the single-card default.
export type ObjectSelectionCardinality = "AnyNumber" | { Exactly: { count: number } };

export type SearchSelectionConstraint =
  | { type: "None" }
  | { type: "SharesQualities"; qualities: string[]; relation: SharedQualityRelation }
  | { type: "TotalManaValue"; comparator: string; value: number }
  | { type: "MatchEachFilter"; filters: TargetFilter[] };

// CR 701.23a + CR 608.2c: Cultivate-class split destination metadata mirrored
// from Rust `SearchDestinationSplit`.
export type SearchDestinationSplit = {
  primary_destination: Zone;
  primary_count: number;
  primary_enter_tapped: boolean;
  rest_destination: Zone;
};

// CR 107.1a/b: the engine-published contract for a choice whose answer the
// player types instead of picking from `options`. Mirrored from Rust
// `ability::FreeEntry`. `min`/`max` are INCLUSIVE and are the same bounds
// `ChoiceType::accepts_free_entry_answer` enforces — the client renders and
// bounds its input from these values and must never restate them, or it becomes
// a second authority that can reject what the engine accepts.
export type FreeEntry = { kind: "Number"; min: number; max: number };

// ── Game Object ──────────────────────────────────────────────────────────

/**
 * Per-permanent phasing status (mirrors Rust `PhaseStatus`).
 * Serde output: `{ "status": "PhasedIn" }` / `{ "status": "PhasedOut", "cause": "Directly" | "Indirectly" }`.
 * CR 702.26: phased-out permanents stay on the battlefield but are treated
 * as though they don't exist for almost all rules queries (CR 702.26d).
 */
export type PhaseStatus =
  | { status: "PhasedIn" }
  | { status: "PhasedOut"; cause: "Directly" | "Indirectly" };

/**
 * CR 602.5 + CR 118.3: Why one of an object's activated abilities is blocked
 * from activation. Mirrors the Rust `AbilityBlockKind` (serde `tag = "type"`).
 * Display only.
 *
 * **Two channels, one union.** The first three members arrive on
 * `GameObject.blocked_abilities` (the CR 602.5 prohibition sweep).
 * `"CostNotPayableNow"` arrives ONLY on the legal-actions payload
 * (`LegalActionsResult.activationBlockReasons`), is scoped to the acting
 * player, and never appears on `blocked_abilities`. A consumer of one channel
 * will never observe the other's members.
 */
export type AbilityBlockKind =
  | "CantBeActivated"
  | "CantActivateDuring"
  | "Prohibited"
  | "CostNotPayableNow";

/**
 * CR 602.5: A single blocked-ability read-out entry. `ability_index` indexes the
 * object's activated-ability definition space (`0..abilities.length` for printed
 * abilities; `>= abilities.length` for runtime-granted ones — render the reason
 * text alone in that case). `sources` are the prohibiting permanents' object ids
 * (each may be absent from `gameState.objects` if it has since left play; two
 * Pithing Needles naming the same card → both). Mirrors the Rust
 * `AbilityBlockEntry` (flattened reason); `sources` is omitted when empty.
 */
export interface AbilityBlockEntry {
  ability_index: number;
  sources?: number[];
  type: AbilityBlockKind;
}

export interface GameObject {
  id: ObjectId;
  card_id: CardId;
  owner: PlayerId;
  controller: PlayerId;
  zone: Zone;
  /** Engine-projected identity visibility for the current viewer. Omitted/false
   *  means the display layer must not show this card's face or name. */
  display_visible_to_viewer?: boolean;
  tapped: boolean;
  face_down: boolean;
  /** Set only while `face_down` is true; absent on older saves. */
  face_down_cause?: FaceDownCause | null;
  flipped: boolean;
  transformed: boolean;
  damage_marked: number;
  dealt_deathtouch_damage: boolean;
  /** Mirrors engine `Option<AttachTarget>`: null when unattached, otherwise
   *  a tagged-union pointing at either an Object host (Equipment, Faith's
   *  Fetters, most Auras) or a Player host (Curse cycle, Paradox Haze — the
   *  `Enchant player` class). FE consumers must inspect `.type` before
   *  reading `.data`; do not treat as a bare ObjectId. */
  attached_to: AttachTarget | null;
  attachments: ObjectId[];
  paired_with?: ObjectId | null;
  counters: Partial<Record<CounterType, number>>;
  name: string;
  power: number | null;
  toughness: number | null;
  loyalty: number | null;
  card_types: CardType;
  mana_cost: ManaCost;
  keywords: Keyword[];
  abilities: SerializedAbility[];
  trigger_definitions: unknown[];
  replacement_definitions: unknown[];
  static_definitions: unknown[];
  color: ManaColor[];
  base_power: number | null;
  base_toughness: number | null;
  base_keywords: Keyword[];
  base_color: ManaColor[];
  timestamp: number;
  /** CR 400.7: engine counter bumped on every zone change, so a card that left
   *  and came back under the same id is told apart. Omitted while it is 0. */
  incarnation?: number;
  /** Engine-stamped origin of a played land, retained until it leaves the battlefield. */
  played_from_zone?: Zone;
  entered_battlefield_turn: number | null;
  /** CR 111.10: engine-provided printed rules text for predefined tokens
   *  (Lander, etc.). Used as alt-text / aria-label when the Scryfall token
   *  image is unavailable. Absent for non-predefined objects. */
  token_rules_text?: string;
  token_image_ref?: TokenImageRef | null;
  token_art?: TokenArtDescriptor | null;
  source_related_token_ids?: string[];
  unimplemented_mechanics?: string[];
  has_summoning_sickness?: boolean;
  has_mana_ability?: boolean;
  mana_ability_index?: number;
  is_suspected?: boolean;
  case_state?: { is_solved: boolean; solve_condition?: unknown } | null;
  chosen_attributes?: ChosenAttribute[];
  class_level?: number;
  devotion?: number;
  available_mana_pips?: ManaPip[];
  /**
   * CR 602.5: Display-only read-out of which of this object's activated abilities
   * are currently blocked from activation, and by what source. Populated by the
   * engine derive sweep; omitted when empty. The frontend renders a badge/tooltip
   * from this — it MUST NOT infer block state from any other field.
   */
  blocked_abilities?: AbilityBlockEntry[];
  /** CR 701.15c: players who have goaded this creature (it must attack a
   *  player other than them, if able). Empty/omitted when not goaded. */
  goaded_by?: PlayerId[];
  casting_permissions?: CastingPermission[];
  is_emblem?: boolean;
  is_conspiracy?: boolean;
  /**
   * CR 114: Display-only provenance of the source that created this emblem
   * (e.g. the planeswalker whose ultimate made it). The frontend renders the
   * emblem as a small chip bearing the source's art crop and a "from <name>"
   * label. Distinct from `printed_ref` — an emblem is not represented by that
   * card (CR 114.5); this is purely presentational. Present only on emblems.
   */
  emblem_source?: {
    name: string;
    printed_ref?: PrintedRef | null;
    printing?: CardPrinting | null;
  } | null;
  /**
   * CR 111.1: Whether this object is a token (not a card). Independent of
   * `display_source`: a token-copy of a real card (Twinflame, Helm of the
   * Host) carries `is_token = true` AND `display_source = "Card"`, so it
   * renders visually identical to the printed card. Combine the two to flag
   * such copies (`is_token && display_source !== "Token"`).
   */
  is_token?: boolean;
  /**
   * CR 707.10 / CR 707.12: Whether this object is a copy of a card/spell and so
   * is not "represented by a card" (mirrors the engine's `is_copy`). Present
   * only when true; the frontend does not read it (display only).
   */
  is_copy?: boolean;
  /**
   * CR 701.42a / CR 731.2: which keyword built this merged permanent (mirrors the
   * engine's `merge_kind`). Present only on a merged permanent. `"Meld"` marks a
   * melded permanent — one object represented by the two cards of a meld pair
   * (CR 701.42a), displayed as its oversized combined card.
   */
  merge_kind?: MergeKind;
  /**
   * CR 701.42a / CR 731.2: the components representing a merged permanent,
   * topmost first (mirrors the engine's `merged_components`). Present only on a
   * merged permanent.
   */
  merged_components?: ObjectId[];
  /**
   * Image-lookup routing hint from the engine. "Card" → look up the image
   * in the real-card database (default; also covers token-copies of real
   * cards like Twinflame/Helm of the Host). "Token" → look up the image
   * in Scryfall's generic-token database (Treasure, Spirit 1/1, etc.).
   * Independent of `is_token` (which is the CR 111.1 game-rules concept).
   */
  display_source?: "Card" | "Token";
  /**
   * CR 702.26: Phasing status of this permanent. Absent for objects in zones
   * where phasing doesn't apply (engine-side default is `PhasedIn`, which may
   * be elided on the wire if the field defaults). The FE renders a sky-blue
   * "ethereal plane" tint over phased-out permanents.
   */
  phase_status?: PhaseStatus;
  is_commander?: boolean;
  /**
   * A Horde challenge-deck token (Boss pile, event library, or deployed Boss).
   * Mirrors `engine::game::game_object::GameObject::is_horde_deck_token`
   * and is omitted on the wire when false. The Horde HUD uses the deployed Boss
   * identities in `derived.horde`.
   */
  is_horde_deck_token?: boolean;
  /** Oathbreaker RC: this command-zone card is the player's signature spell. */
  signature_spell?: Record<string, never> | null;
  commander_tax?: number;
  /**
   * Stable identity of the printed card this object was instantiated from.
   * `oracle_id` is Scryfall's per-card identifier (shared across both faces
   * of a DFC/MDFC); `face_name` distinguishes which face the engine is
   * currently presenting. The frontend uses this pair as the canonical key
   * for image lookup — it sidesteps engine-vs-Scryfall front/back-face
   * naming asymmetry that would otherwise hide MDFCs played as their
   * Scryfall-back face. Optional because synthesized objects (emblems,
   * generic tokens) may not carry a printed identity.
   */
  printed_ref?: PrintedRef | null;
  /** Display-only printing of the physical card (CR 203.1/206.1); absent when the owner
   *  chose none or the viewer may not see it. */
  printing?: CardPrinting | null;
  back_face?: {
    name: string;
    power: number | null;
    toughness: number | null;
    card_types: CardType;
    mana_cost: ManaCost;
    keywords: Keyword[];
    abilities: SerializedAbility[];
    color: ManaColor[];
    printed_ref?: PrintedRef | null;
    /**
     * Engine-owned discriminant for what this stored half actually IS. The
     * `back_face` slot is shared by several printed layouts, so its presence
     * alone does NOT mean the object is double-faced: CR 710 Kamigawa flip
     * cards park their alternative (bottom) half here, and Adventure/Omen
     * cards park their alternative spell here. Only `"Transform"`, `"Modal"`,
     * and `"Meld"` are real second faces (CR 712 / CR 713). Absent when the engine has
     * no layout to report.
     */
    layout_kind?: LayoutKind | null;
  } | null;
  /**
   * CR 702.143c-d: Whether this card in exile is foretold. Its owner may look
   * at it (and cast it on a later turn) even though `face_down` is true.
   * Cleared when the card leaves exile (a zone change creates a new object).
   */
  foretold?: boolean;
}

export interface PrintedRef {
  oracle_id: string;
  face_name: string;
}

/**
 * Mirror of the engine's `types::card::LayoutKind` (serialized as its plain
 * variant name). Describes the printed layout that produced an object's stored
 * `back_face`.
 */
export type LayoutKind =
  | "Single"
  | "Split"
  | "Flip"
  | "Transform"
  | "Meld"
  | "Adventure"
  | "Modal"
  | "Omen"
  | "Prepare";

export interface ObjectIncarnationRef {
  object_id: ObjectId;
  incarnation: number;
}

export type ManaSourcePenalty =
  | "None"
  | "HasIrreversibleContinuation"
  | { DealsDamageOnResolution: { fixed_amount: number | null } }
  | { PaysLifeOnActivation: { fixed_amount: number | null } }
  | "Sacrifices";

export type ManaSourceOutput =
  | { type: "Concrete"; data: ManaType }
  | {
      type: "DeferredColorChoice";
      data: { quantity: { type: "Fixed"; data: number } | { type: "Variable" } };
    };

export type ProductionOverride =
  | { type: "SingleColor"; data: ManaType }
  | { type: "Combination"; data: ManaType[] };

export interface TapsForManaSelection {
  source: ObjectIncarnationRef;
  occurrence: TriggerDefinitionOccurrenceRef;
  production_override: ProductionOverride;
}

export interface ManaSourceSelection {
  source: ObjectIncarnationRef;
  ability_index: number | null;
  mana_type: ManaType;
  output: ManaSourceOutput;
  atomic_combination: ManaType[] | null;
  restrictions: ManaRestriction[];
  penalty: ManaSourcePenalty;
  taps_for_mana: TapsForManaSelection[];
}

export interface CopyEffectInstanceRef {
  continuous_effect_id: number;
  modification_index: number;
}

export interface TriggerPrintedOrigin {
  printed_ref: PrintedCardRef;
  printed_occurrence: number;
}

export type TriggerDefinitionOccurrenceRef =
  | { type: "Printed"; data: { base_set: number; printed_index: number } }
  | {
      type: "CopiedValue";
      data: {
        copy_effect: CopyEffectInstanceRef;
        copied_slot: number;
        printed_origin?: TriggerPrintedOrigin;
      };
    }
  | {
      type: "KeywordCompanion";
      data: {
        grant_instance: number;
        companion_index: number;
      };
    }
  | {
      type: "CopyRetained";
      data: {
        grant_instance: number;
        source_base_set: number;
        source_printed_index: number;
      };
    }
  | { type: "Granted"; data: { grant_instance: number } }
  | {
      type: "ExpandedGrant";
      data: {
        grant_instance: number;
        provider: TriggerDefinitionRef;
        provider_output_index: number;
      };
    };

export interface TriggerDefinitionRef {
  source: ObjectIncarnationRef;
  occurrence: TriggerDefinitionOccurrenceRef;
}

export interface ActiveLibrarySearch {
  searcher: PlayerId;
  searched_zone_owner: PlayerId;
  effective_library_owner?: PlayerId;
  learned_audience: PlayerId[];
  looked_at: [PlayerId, Zone, ObjectIncarnationRef][];
}

export type ActiveSearchDecisionAuthority =
  | { type: "latched_controller"; controller: PlayerId }
  | { type: "searcher_fallback" };

export interface ActiveSearchDecisionControl {
  searcher: PlayerId;
  searched_zone_owner: PlayerId;
  authority: ActiveSearchDecisionAuthority;
}

export type SerializedPlayerIdKey = `${number}`;
export type ActiveLibrarySearches = Partial<Record<SerializedPlayerIdKey, ActiveLibrarySearch>>;
export type ActiveSearchDecisionControls = Partial<
  Record<SerializedPlayerIdKey, ActiveSearchDecisionControl>
>;

export interface LibrarySearchCardFaceView {
  name: string;
  mana_cost: ManaCost;
  mana_value: number;
  colors: ManaColor[];
  card_type: CardType;
  keywords: Keyword[];
  power: number | null;
  toughness: number | null;
  loyalty: number | null;
  printed_ref?: PrintedRef | null;
}

export interface LibrarySearchCardView {
  owner: PlayerId;
  zone: Zone;
  identity: ObjectIncarnationRef;
  card_id: CardId;
  /** Display-only printing of the physical card (CR 203.1/206.1); absent when the owner
   *  chose none or the viewer may not see it. */
  printing?: CardPrinting | null;
  current_face: LibrarySearchCardFaceView;
  front_face: LibrarySearchCardFaceView;
  back_face?: LibrarySearchCardFaceView | null;
}

// ── Companion ────────────────────────────────────────────────────────────

/** Partial typing of engine CardFace — only fields the frontend currently reads. */
export interface CardFacePartial {
  name: string;
  /**
   * Scryfall oracle id, when the engine recorded one for the face. Lets choice
   * modals resolve card art for a face that has no in-game `GameObject` yet
   * (wishboard entries, booster-pack cards).
   */
  scryfall_oracle_id?: string | null;
}

export interface CompanionInfo {
  card: { card: CardFacePartial; count: number };
  used: boolean;
  /**
   * CR 702.139a + CR 203.1 + CR 206.1: the owner's printing of the revealed
   * companion, captured at the reveal from the source it was revealed from
   * (display-only). Absent when the engine recorded none.
   */
  printing?: CardPrinting | null;
}

export type CompanionChoiceSource =
  | { type: "Sideboard"; data: { index: number } }
  | { type: "Dedicated" };

export interface CompanionRevealChoice {
  name: string;
  source: CompanionChoiceSource;
}

export type CompanionDeclaration =
  | { type: "Reveal"; data: CompanionRevealChoice }
  | { type: "Decline" };

// ── Player ───────────────────────────────────────────────────────────────

/**
 * Player-level phasing status (mirrors Rust `PlayerStatus`).
 * Serde output: `{ "type": "Active" }` / `{ "type": "PhasedOut" }`.
 * While `PhasedOut`, the player is excluded from targeting/attack/damage/
 * SBA-loss filter choke points in the engine.
 */
export type PlayerStatus =
  | { type: "Active" }
  | { type: "PhasedOut" };

export interface Player {
  sleeve?: import("../services/sleeves.ts").SleeveRef;
  id: PlayerId;
  life: number;
  /**
   * Engine-derived: this seat has NO life total, so `life` is meaningless for it
   * and must not be presented as a resource. True only for the Horde seat in a
   * `Horde` game — damage and life loss are redirected into milling its library,
   * and the Horde loses when its libraries are empty AND it controls no
   * creatures (an empty library alone does NOT end the game).
   *
   * Render the shared defeat-clock instead (see `HordeClockReadout`). Never
   * infer this from format/archenemy on the client; the engine publishes it.
   */
  has_no_life_total?: boolean;
  poison_counters: number;
  speed?: number | null;
  /** Named attributes the engine exposes to this viewer. */
  chosen_attributes?: ChosenAttribute[];
  mana_pool: ManaPool;
  library: ObjectId[];
  hand: ObjectId[];
  graveyard: ObjectId[];
  has_drawn_this_turn: boolean;
  lands_played_this_turn: number;
  /** CR 500: per-player turn count, excluding skipped turns. */
  turns_taken: number;
  /**
   * How many times this seat's standing Auto-pass has been given its expiry
   * boundary (its owner's turn began, or the opening mulligans or begin-game
   * abilities ended, or a game of the match ended). Absent means none. An
   * Auto-pass pick names the viewer's own count.
   */
  auto_pass_boundary?: number;
  can_look_at_top_of_library?: boolean;
  is_eliminated?: boolean;
  companion?: CompanionInfo;
  /** CR 122.1: Player's energy counter total. */
  energy?: number;
  /**
   * Player phasing status (serde-default `Active` for replay compat).
   * When `PhasedOut`, the engine treats the player as excluded from
   * targeting, attacking, damage, and SBA-loss checks.
   */
  status?: PlayerStatus;
  /**
   * CR 903.4: Combined color identity of this player's commander(s).
   * Engine-derived; the frontend reads to render
   * `ManaPip.AnyInCommandersIdentity` pips. Empty when the player has no
   * commander or has only a colorless commander (CR 903.4f).
   */
  commander_color_identity?: ManaColor[];
  player_counters?: Record<string, number>;
}

// ── Target Filter ───────────────────────────────────────────────────────

/** Engine-side target filter (opaque — frontend only checks presence, never inspects). */
export type TargetFilter = Record<string, unknown>;

/** The noun an engine discard counts by (engine-latched; display never inspects it). */
export type DiscardNoun =
  | { type: "Unrestricted" }
  | { type: "Characteristic"; filter: TargetFilter };

// ── Target Ref ───────────────────────────────────────────────────────────

export type TargetRef =
  | { Object: ObjectId }
  | { Player: PlayerId };

/**
 * One position of a copy target walk (CR 707.10c / CR 601.2c). Both
 * permissions are engine-derived and both are answered with `ChooseTarget`
 * `null`: `can_keep` (a retarget walk: keeping this position's target still
 * completes) and `can_decline` (an announcement: this optional slot may be
 * declined, CR 115.6). `address` names the chain position (absent on an
 * announcement).
 */
export type CopyTargetSlot = {
  current?: TargetRef | null;
  legal_alternatives: TargetRef[];
  address?: RetargetSlotAddress | null;
  can_keep?: boolean;
  can_decline?: boolean;
};

/**
 * CR 601.2c + CR 115.1: a copy announcement's announcing-opponent election
 * (answered with `ChooseAnnouncingOpponent`). While present, no target slot is
 * being answered.
 */
export type AnnouncerElection = {
  candidates: PlayerId[];
  choice_index: number;
  choice_count: number;
  target_type?: CoreType;
};

/** Whether a copy target walk retargets an existing copy or announces a fresh one. */
export type CopyChoiceMode = "Retarget" | "Announce";

// ── Combat ───────────────────────────────────────────────────────────────

export interface AttackerInfo {
  object_id: ObjectId;
  defending_player: PlayerId;
  attack_target: AttackTarget;
  /** CR 509.1h: the engine's current blocked status. It stays set when every
   *  blocker leaves; only an effect that says so makes the creature unblocked.
   *  Absent only in a snapshot older than the flag. */
  blocked?: boolean;
  /** CR 702.22c: the band this attacker was declared in, or `null` outside one. */
  band_id?: number | null;
}

export type DamageTarget =
  | { Object: ObjectId }
  | { Player: PlayerId };

export interface DamageAssignment {
  target: DamageTarget;
  amount: number;
}

export interface CombatState {
  attackers: AttackerInfo[];
  blocker_assignments: Record<string, ObjectId[]>;
  blocker_to_attacker: Record<string, ObjectId[]>;
  blockers_declared_by: PlayerId[];
  pending_blocker_declaration_events: GameEvent[];
  damage_assignments: Record<string, DamageAssignment[]>;
  first_strike_done: boolean;
  damage_step_index: number | null;
  pending_damage: [ObjectId, DamageAssignment][];
  regular_damage_done: boolean;
}

// ── Resolved Ability (structural type for stack/pending cast abilities) ──

export interface ResolvedAbility {
  targets: TargetRef[];
  sub_ability?: ResolvedAbility;
  else_ability?: ResolvedAbility;
  description?: string;
  selected_mode_labels?: string[];
  /**
   * CR 400.7 identity latch + CR 704.5d token cessation: the source's card
   * identity snapshotted at trigger push, so an `AllCopies` priority yield can
   * be matched by card identity after the source object has ceased to exist (a
   * token that left the battlefield is removed from `objects` before priority is
   * next offered). Set only for triggered abilities; absent otherwise (serde
   * `skip_serializing_if`).
   */
  source_card_id?: CardId;
  /** CR 602.2a: the source's incarnation when its ability was announced, before any cost moved it. */
  announced_source_incarnation?: number;
}

// ── Stack ────────────────────────────────────────────────────────────────

/** A legacy journal entry may retain a bare id. Pending keyword activations require known incarnations. */
type KeywordPin = ObjectIncarnationRef | ObjectId;

export type KeywordAction =
  | { type: "Equip"; data: { equipment: KeywordPin; target_creature: KeywordPin } }
  | { type: "Crew"; data: { source: KeywordPin; paid_creature_ids: ObjectId[] } }
  | { type: "Saddle"; data: { source: KeywordPin; paid_creature_ids: ObjectId[] } }
  | { type: "Station"; data: { source: KeywordPin; paid_creature_id: ObjectId; snapshot_power: number } };

export type StackEntryKind =
  | { type: "Spell"; data: { card_id: CardId; ability?: ResolvedAbility; actual_mana_spent?: number } }
  | { type: "ActivatedAbility"; data: { source_id: ObjectId; ability: ResolvedAbility } }
  | { type: "TriggeredAbility"; data: { source_id: ObjectId; ability: ResolvedAbility; description?: string; source_name?: string; provenance?: SyntheticTriggerProvenance } }
  | { type: "KeywordAction"; data: { action: KeywordAction } }
  // Pre-M10 combat damage on the stack: one object per combat damage step,
  // holding that step's frozen assignments. Neither a spell nor an ability, so
  // no counter/retarget UI affordance applies to it. Render it from
  // `StackEntryDisplay.kind_label` like every other entry.
  | {
      type: "CombatDamage";
      data: {
        sub_step: "FirstStrike" | "Regular";
        assignments: {
          source: { object_id: ObjectId; incarnation: number };
          target:
            | { type: "Object"; data: { object_id: ObjectId; incarnation: number } }
            | { type: "Player"; data: PlayerId };
          amount: number;
        }[];
      };
    };

/** Engine-authored identity for a synthesized triggered ability. */
export type SyntheticTriggerProvenance =
  | { type: "Storm"; data: { copy_count: number } };

export interface StackEntry {
  id: ObjectId;
  source_id: ObjectId;
  controller: PlayerId;
  kind: StackEntryKind;
}

/**
 * Engine-authored coalesced view of the stack. Adjacent entries with the
 * same source + kind + description + target signature collapse into one
 * group with a `×count` badge. Authoritative derivation lives in
 * `crates/engine/src/game/stack.rs::stack_display_groups`; the frontend
 * never re-implements the grouping rule.
 */
export interface StackDisplayGroup {
  representative: ObjectId;
  count: number;
  member_ids: ObjectId[];
}

export interface StackTargetDisplay {
  target: TargetRef;
  label: string;
  /** Engine-authored (CR 400.7 + CR 608.2b): false when the announced object is
   *  no longer the same object (it left and re-entered with a new incarnation).
   *  Omitted on the wire when true. */
  current?: boolean;
}

export type StackPaidFactView =
  | { type: "XValue"; data: { value: number } }
  | { type: "ManaSpent"; data: { amount: number } }
  | { type: "ColorsSpent"; data: { distinct: number } }
  | { type: "Kicked"; data: { count: number } }
  | { type: "AdditionalCostPaid" }
  | { type: "CastVariant"; data: { variant: string } }
  | { type: "Convoked"; data: { count: number } };

export type PlayerRef = { type: "You" } | { type: "Player"; id: PlayerId };
type EntryTapState = "Tapped" | "Untapped" | "Unspecified" | null;
type LifeEntry = { type: "PayLifeForEntry"; amount: number; entry: EntryTapState };
type DiscardEntry = { type: "DiscardLandForEntry"; destination: Zone | null };
export type KickerFamily =
  | { type: "Single" }
  | { type: "Independent"; position: "First" | "Second"; retained: ManaCost | null }
  | { type: "Repeatable"; declared: number; next_total: number };
export type OtherwiseCost = { type: "ManaCost" } | { type: "NextAlternative" };
export type CastingCostOperand =
  | { type: "Mana"; cost: ManaCost }
  | { type: "WithoutPayingManaCost" }
  | { type: "Life"; amount: number }
  | { type: "ExileFromHand"; color: ManaColor; count: number; life: number | null }
  | { type: "Energy"; amount: number }
  | { type: "CollectEvidence"; amount: number };

export interface VisibleCard { object_id: ObjectId; name: string }
export type MoveOrigin = { type: "Graveyard"; player: PlayerRef };
export type MoveDestination = { type: "Hand"; player: PlayerRef } | { type: "Battlefield"; controller: PlayerRef };

export type SearchedCard = { type: "BasicLand" };

export type ChoiceQuestion =
  | { type: "SearchLibrary"; library: PlayerRef; find: SearchedCard | null }
  | { type: "MoveCard"; card: VisibleCard; from: MoveOrigin; to: MoveDestination }
  | { type: "ChooseCastingCost"; caster: PlayerRef; alternative: CastingCostOperand | null; otherwise: OtherwiseCost }
  | { type: "PayResolutionMana"; payer: PlayerRef; cost: ManaCost; description: string; consequence: PaymentConsequence | null }
  | {
      type: "PayKeywordCost";
      family:
        | { type: "Once"; cost: { type: "Buyback" | "Offspring"; cost: ManaCost } | { type: "Bargain" } | { type: "Casualty"; power: number } | { type: "Teamwork"; power: number } | { type: "Conspire" } }
        | { type: "Repeatable"; cost: ManaCost; keyword: "Squad" | "Replicate"; declared: number; next_total: number };
    }
  | { type: "PayKicker"; cost: ManaCost; family: KickerFamily }
  | LifeEntry | DiscardEntry
  | { type: "ShuffleLibrary"; library: PlayerRef }
  | { type: "DrawCards"; player: PlayerRef; count: number }
  | { type: "Generic"; description: string | null };

export type ChoiceOutcomeLabel =
  | { type: "SearchLibrary"; library: PlayerRef }
  | { type: "DontSearch" }
  | { type: "MoveCard"; answer: AutoMayChoice }
  | { type: "ResolutionPayment"; answer: AutoMayChoice }
  | { type: "Kick" | "DeclineKicker"; family: KickerFamily; damage_instruction?: { amount: number } }
  | (LifeEntry & { life: { before: number; after: number } | null })
  | DiscardEntry
  | { type: "ShuffleLibrary" | "AlwaysShuffleLibrary"; library: PlayerRef }
  | { type: "DrawCards" | "AlwaysDraw"; player: PlayerRef; count: number }
  | { type: "KeepLibraryOrder" | "NeverShuffle" | "DontDraw" | "NeverDraw"
      | "Accept" | "Decline" | "AlwaysAccept" | "AlwaysDecline" };

export type ChoiceOutcomeTone = "safe" | "neutral" | "discards";
export interface ChoiceOutcomeView {
  answer: AutoMayChoice;
  label: ChoiceOutcomeLabel;
  remembered_label: ChoiceOutcomeLabel | null;
  tone: ChoiceOutcomeTone;
}
export interface ChoiceSourceView {
  object_id: ObjectId | null;
  name: string;
}
export type DoneStep = { type: "LookAtTop"; library: PlayerRef; count: number };
export type ChoiceInstruction =
  | { type: "Draw"; player: PlayerRef; count: number }
  | { type: "GainLife"; player: PlayerRef; amount: number }
  | { type: "UntapSource" }
  | { type: "TransformSource" }
  | { type: "CreateToken"; player: PlayerRef; count: number; kind: "Treasure" };
export type LaterStep = Extract<ChoiceInstruction, { type: "Draw" }>;
export type PaymentConsequence = { answer: AutoMayChoice; instruction: ChoiceInstruction };

export interface ChoiceRulesText {
  before: string;
  highlighted: string;
  after: string;
}

export interface ChoicePresentation {
  rules_text?: ChoiceRulesText;
  interaction_id?: InteractionId;
  source: ChoiceSourceView | null;
  trigger_events: TriggerContextDisplay[];
  done_steps?: DoneStep[];
  question: ChoiceQuestion;
  later_steps?: LaterStep[];
  outcomes: ChoiceOutcomeView[];
  default_answer: AutoMayChoice | null;
}

export type DamageKind = "Combat" | "Noncombat";
export type DamageRecipientView = { type: "Player" } | { type: "Object"; data: string | null };
export type TriggerCardView = { type: "Named"; data: string } | { type: "Hidden" } | { type: "Unknown" };
export type RevealedCardsView = { type: "Named"; data: string } | { type: "Count"; data: number };
export type PaymentSubjectView = "Permanent" | "CostOnly";

export type TriggerContextEvent =
  | { type: "DamageDealt"; data: { source: string | null; recipient: DamageRecipientView; amount: number; kind: DamageKind } }
  | { type: "ZoneChanged"; data: { card: TriggerCardView; from: Zone | null; to: Zone } }
  | { type: "Milled"; data: { to: Zone } }
  | { type: "CardsRevealed"; data: { cards: RevealedCardsView } }
  | { type: "SpellCast"; data: { spell: string | null } }
  | { type: "AbilityActivated"; data: { source: string | null } }
  | { type: "VehicleCrewed"; data: { creatures: number; subject: PaymentSubjectView } }
  | { type: "Saddled"; data: { creatures: number; subject: PaymentSubjectView } };

export interface TriggerContextDisplay {
  event: TriggerContextEvent;
  object_id?: ObjectId;
  player?: PlayerId;
}

/** Mirrors `engine::game::derived_views::StackAbilityKindView`: the typed
 * template behind `kind_label`, so the display layer localizes the ability
 * label without parsing English text. */
export type StackAbilityKindView =
  | { type: "Activated"; data: { number?: number | null } } // older engines send null; current omits the key
  | { type: "Triggered" };

export interface StackEntryDisplay {
  source_name: string;
  token_image_ref?: TokenImageRef | null;
  /** Display-only printing of the physical card (CR 203.1/206.1); absent when the owner
   *  chose none or the viewer may not see it. */
  printing?: CardPrinting | null;
  /** Oracle and face authority from the row printing's selected source read. */
  printed_ref?: PrintedRef | null;
  kind_label: string;
  ability_kind?: StackAbilityKindView;
  ability_description?: string;
  selected_mode_labels?: string[];
  is_pending?: boolean;
  /** CR 707.10 + CR 707.12: this row is a spell no card represents. */
  is_copy?: boolean;
  targets?: StackTargetDisplay[];
  paid?: StackPaidFactView[];
  trigger_context?: TriggerContextDisplay[];
  provenance?: SyntheticTriggerProvenance;
  /** The live controller (CR 112.2 + CR 613.1b). `StackEntry.controller` stays the
   * by-default caster; optional because `PlayerId::default()` is a real seat rather
   * than a sentinel, so a missing value must fall back to `entry.controller`, not seat 0. */
  controller?: PlayerId;
}

// ── Pending Cast (for target selection) ──────────────────────────────────

export type DeferredSpellSacrifice =
  | {
      type: "Selected";
      object_id: ObjectId;
      filter: TargetFilter;
      completed_action?: PlayerActionKind;
    }
  | { type: "All"; filter: TargetFilter };

export interface PendingCast {
  object_id: ObjectId;
  card_id: CardId;
  ability: ResolvedAbility;
  cost: ManaCost;
  activation_cost?: SerializedAbilityCost;
  // Engine marker that `cost` holds the mana leg and `activation_cost` holds
  // the unpaid tail. The default `None` is omitted on the wire.
  activation_residual?: "XMana" | "ManaLeg";
  activation_ability_index?: number;
  target_constraints?: Array<{ type: string }>;
  deferred_sacrificed_permanents?: DeferredSpellSacrifice[];
  // CR 601.2b + CR 601.2h: pitch cards defining X or held exiles from older saves.
  deferred_exiled_objects?: {
    object_ids: ObjectId[];
    source_zone: string;
    filter?: TargetFilter;
    // Saved forage payments from v0.151.0. New casts leave this unset.
    completed_action?: PlayerActionKind;
    origin?: AdditionalCostOrigin;
  }[];
  // CR 601.2b + CR 601.2h: creatures selected before targets for a spell tap
  // cost, tapped at the payment commit. Absent when none.
  deferred_tapped_permanents?: { object_ids: ObjectId[]; cost: SerializedAbilityCost; replicate_ordinal?: number }[];
  unpaid_replicate_energy?: number;
  // CR 118.3a: pip ids the caster pinned to direct payment. `#[serde(default,
  // skip_serializing_if = "Vec::is_empty")]` — absent when no pin is recorded.
  pinned_pool_units?: number[];
  // CR 601.2b + CR 601.2f: reductions the caster accepted that no board static
  // reproduces (today: an accepted Defiler life payment). `#[serde(default,
  // skip_serializing_if = "Vec::is_empty")]` — absent when none.
  accepted_cost_reductions?: CostReductionEntry[];
  // CR 601.2b + CR 601.2f: the caster's cost-determination election, once
  // `WaitingFor::OrderCostReductions` has been answered. `#[serde(default,
  // skip_serializing_if = "Option::is_none")]` — absent when neither axis was
  // ever observable for this cast.
  cost_reduction_election?: CostReductionElection;
  // CR 601.2f + CR 602.2b: an activation's cost-modifier carrier.
  // `#[serde(default, skip_serializing_if = "Option::is_none")]` — absent for
  // spells and for activations that have not reached their fold.
  activation_cost_snapshot?: ActivationCostSnapshot;
  // CR 107.4f + CR 118.13a + CR 601.2b + CR 601.2h: a manually paid
  // activation's Phyrexian announcement and, once selected, its actual
  // Phyrexian payment. Engine-authored and transported as is; the frontend
  // derives nothing from it. `#[serde(default, skip_serializing_if =
  // "Option::is_none")]` — absent for spells, automatic activations and a
  // manual activation that has not reached its announcement.
  activation_phyrexian_intent?: ActivationPhyrexianIntent;
  // CR 113.2c + CR 601.2b: the alternative-cost keyword instance elected for
  // this cast. `#[serde(default, skip_serializing_if = "Option::is_none")]` —
  // absent when the cast elected no instance.
  alternative_cost_keyword?: Keyword | null;
}

/// CR 107.4f + CR 118.13a: how one Phyrexian-shaped symbol of an activation's
/// mana cost is paid, keyed by its index in the activation's mana component and
/// the raw printed symbol at that index.
export interface ActivationShardChoice {
  shard_index: number;
  shard: ManaCostShard;
  choice: ShardChoice;
}

/// CR 118.13a + CR 601.2b + CR 601.2h: the announcement (`native_choices`, bound
/// while the activation is proposed) and the actual payment selections
/// (`payment_choices`, bound when the locked total is paid). No permission is
/// stored.
export interface ActivationPhyrexianIntent {
  native_choices: ActivationShardChoice[];
  // `#[serde(default, skip_serializing_if = "Option::is_none")]`.
  payment_choices?: ActivationShardChoice[];
}

/// CR 601.2f + CR 602.2b: every cost modifier that applied to one activation,
/// captured once, and whether its total is locked. Engine-authored; the
/// frontend renders from it and computes nothing.
export interface ActivationCostSnapshot {
  defined_x?: number;
  base_cost: SerializedAbilityCost;
  raise_total?: number;
  reductions?: CostReductionEntry[];
  // Which pending field holds the unpaid mana while the lock waits for targets.
  mana_carrier?: "Whole" | "Split";
  // Set only while a target-settlement election prompt is outstanding.
  settlement_tail?: "SurfaceThenBoundary" | "Boundary";
  lock:
    | { type: "Open"; data: { point?: ActivationCostLockPoint } }
    | {
        type: "Locked";
        data: { point?: ActivationCostLockPoint; order?: ReductionProvenance[] };
      };
}

export type ActivationCostLockPoint = "Announcement" | "XAnnounced" | "TargetSettlement";

/// CR 601.2b + CR 601.2f: the caster's announced nonhybrid equivalents and the
/// order their reductions are applied in, as one recorded election.
export interface CostReductionElection {
  order: ReductionProvenance[];
  // `#[serde(default, skip_serializing_if = "Vec::is_empty")]` — absent when
  // the caster announced nothing.
  hybrid_announcement?: ManaCostShard[];
}

/// CR 601.2f: where one snapshotted cost reduction came from. Typed rather
/// than an object id because Affinity (CR 702.41a), Undaunted (CR 702.125a)
/// and the one-shot pending reductions have no producing permanent.
export type ReductionProvenance =
  | { type: "Static"; data: { source: ObjectId; ordinal: number } }
  | { type: "Defiler" }
  | { type: "PendingOneShot"; data: { index: number } }
  | { type: "Affinity" }
  | { type: "Undaunted" }
  // CR 602.2b: the activating ability's own "costs {N} less" rider.
  | { type: "AbilityCostRider" }
  // CR 611.2: a duration-scoped continuous reduction (The Dining Car).
  | { type: "TransientEffect"; data: { effect: number; ordinal: number } }
  // CR 601.2f + CR 702.119a + CR 702.48c: the reduction an Emerge or Offering
  // sacrifice earns before a deferred target declaration.
  | { type: "SacrificedForCost"; data: "Emerge" | "Offering" };

/// CR 601.2f: one cost reduction, snapshotted at the lock seam. `amount` ×
/// `multiplier` is the effective reduction — every dynamic count is already
/// resolved, so the frontend renders these fields and computes nothing.
export interface CostReductionEntry {
  amount: ManaCost;
  multiplier: number;
  reach?: CostReductionReach;
  provenance: ReductionProvenance;
  display_name: string;
  // CR 601.2f: "can't reduce the mana in that cost to less than N mana".
  // `#[serde(default, skip_serializing_if = "is_zero")]` — absent when
  // unfloored, which every spell reduction is.
  minimum_mana?: number;
}

/// CR 601.2b + CR 601.2f: one legal outcome — a representative election (the
/// reduction order plus the announced nonhybrid equivalents) and the total cost
/// it locks in. The engine authors all of it; the modal never derives a cost.
export interface CostReductionOutcome {
  order: number[];
  // `#[serde(default, skip_serializing_if = "Vec::is_empty")]` — absent when
  // this outcome announces nothing.
  hybrid_announcement?: ManaCostShard[];
  locked_cost: ManaCost;
}

export interface TargetSelectionSlot {
  legal_targets: TargetRef[];
  optional?: boolean;
  // CR 601.2c: the player who announces (chooses the target for) this slot.
  // Absent (serde-omitted) when the controller is the announcer — the default.
  // Set only for slots whose Oracle text routes the choice to another player
  // ("of an opponent's choice", e.g. Volcanic Offering). Display-only.
  chooser?: number;
}

export interface TargetSelectionProgress {
  current_slot: number;
  selected_slots?: Array<TargetRef | null>;
  current_legal_targets: TargetRef[];
}

export type TargetSelectionConstraint =
  | { type: "DifferentTargetPlayers" }
  // CR 115.1 + CR 601.2c: how the chosen object targets' controllers relate
  // (different players, or all the same player).
  | { type: "ObjectControllers"; relation: "DoesNotShare" | "Shares" }
  // CR 115.1 + CR 601.2c + CR 400.1: object targets must come from the same
  // player-owned zone of the given kind.
  | { type: "SameZoneOwner"; zone: Zone }
  // CR 601.2c: the engine checks the chosen targets' property total against
  // `value` with `comparator`. Mana value follows CR 202.3; power follows
  // CR 208.1, with negative values summed as CR 107.1b allows. `value` is an
  // engine `QuantityExpr` (internally tagged); the frontend never evaluates it —
  // legality is delivered via `current_legal_targets` — so the value shape is
  // left structural.
  | {
      type: "Total";
      property: "Power" | "Toughness" | "ManaValue" | { ManaSymbolCount: ManaColor };
      comparator: "GT" | "LT" | "GE" | "LE" | "EQ" | "NE";
      value: { type: string; [key: string]: unknown };
    }
  // CR 115.1 + CR 205.2a + CR 300.1 + CR 601.2c: chosen object targets must
  // admit an injective assignment to distinct card types from `categories`.
  | { type: "DistinctCardTypes"; categories: CoreType[] };

// ── Combat Tax (CR 508.1d + 508.1h + 509.1c + 509.1d) ────────────────────

/** Which combat step a `WaitingFor::CombatTaxPayment` belongs to.
 * Serde output: `{ "type": "Attacking" }` / `{ "type": "Blocking" }`. */
export type CombatTaxContext =
  | { type: "Attacking" }
  | { type: "Blocking" };

/** The declaration paused awaiting a combat-tax decision. Serde
 * `tag = "type", content = "data"`. Rust tuples (ObjectId, AttackTarget)
 * and (ObjectId, ObjectId) serialize as JSON arrays. */
export type CombatTaxPending =
  | { type: "Attack"; data: { attacks: [ObjectId, AttackTarget][] } }
  | { type: "Block"; data: { assignments: [ObjectId, ObjectId][] } };

// ── Additional Costs (kicker, blight, "or pay") ─────────────────────────

export type AdditionalCost =
  | {
      type: "Optional";
      data: {
        cost: SerializedAbilityCost;
        repeatable?: boolean;
        printed_additional_cost_ordinal?: number;
      };
    }
  | { type: "Kicker"; data: { costs: SerializedAbilityCost[]; repeatable?: boolean } }
  | { type: "Required"; data: SerializedAbilityCost }
  | { type: "Choice"; data: SerializedAbilityCost[] };

/** Mirrors Rust AbilityCost serialization (serde tag = "type"). */
export type SerializedAbilityCost = {
  type: string;
  tap_display?: TapOneDisplay;
  direction?: TapStateChangeDto;
  [key: string]: unknown;
};

export type TapOneDisplay =
  | { type: "ControlledSubtype"; subtype: string }
  | { type: "Creature" };

/**
 * CR 601.2 + CR 115.10a: why the caster is choosing an opponent in
 * `ChooseGiftRecipient` — engine-provided purpose; absent = Gift (serde default).
 * `EffectCost` carries the spell cost being paid for the chosen opponent.
 */
export type CastOpponentChoicePurpose =
  | { type: "Gift" }
  | { type: "EffectCost"; cost: SerializedAbilityCost };

/**
 * CR 508.1d + CR 508.4 + CR 508.7: why `EntryAttackTargetChoice` asks for a destination —
 * engine-provided purpose; absent = EnterAttacking (serde default).
 */
export type AttackTargetChoicePurpose =
  | { type: "EnterAttacking" }
  | { type: "Reselect" }
  | { type: "MustAttack" };

export type ResolutionOptionalPaymentChoice =
  | { type: "Decline" }
  | { type: "Pay"; data: { index: number } };

// ── Modal Choice metadata ─────────────────────────────────────────────

export type ModeUnavailableReason = "AlreadyChosen" | "NoLegalTarget" | "Unavailable";

export interface UnavailableMode {
  index: number;
  reason: ModeUnavailableReason;
}

export interface ModalChoice {
  min_choices: number;
  max_choices: number;
  mode_count: number;
  mode_descriptions: string[];
  allow_repeat_modes: boolean;
  /** Per-mode additional mana costs (Spree). Empty/absent for standard modal spells. */
  mode_costs?: ManaCost[];
  /**
   * CR 700.2i: Per-mode pawprint weights for points-budget modals ("up to N {P}
   * worth of modes"). Empty/absent for non-pawprint modals. When present,
   * `max_choices` is the point budget (Σ of chosen weights ≤ budget), not a count.
   */
  mode_pawprints?: number[];
  constraints?: Array<{ type: string }>;
  /**
   * CR 700.2 + CR 107.3m: Engine-internal dynamic "choose up to X —" cap
   * descriptor (a serialized QuantityExpr). Resolved live by the engine into
   * `max_choices` before the choice is offered; the UI never reads this field.
   */
  dynamic_max_choices?: unknown;
}

// CR 603.3b: Display payload for one collected-but-not-yet-stacked trigger
// awaiting its controller's ordering choice. Engine-derived; the overlay
// must NOT re-derive name/description from state.objects.
export interface PendingTriggerSummary {
  source_id: ObjectId;
  source_name: string;
  description: string;
}

// CR 614.9: distinct incoming hits can have the same current recipient.
export interface DamageRow {
  occurrence: number;
  source?: ObjectId;
  origin: TargetRef;
  additional_origins?: TargetRef[];
  recipient: TargetRef;
  via: ObjectId[];
  incoming: number;
  max: number;
}

export interface DamageOption {
  rows: DamageRow[];
  destination?: TargetRef;
}

// CR 616.1 / CR 614: Display payload for one replacement-effect option — an
// ordering candidate, or one branch (accept/decline) of an optional "you may".
// Engine-derived; the modal must NOT re-derive name/description from
// state.objects. Optional branches share the same source_id.
export interface ReplacementCandidateSummary {
  source_id: ObjectId;
  source_name: string;
  description: string;
  damage?: DamageOption;
}

// CR 616.1: which kind of decision a ReplacementChoice is asking for. One
// WaitingFor serves several structurally different prompts and the candidate list
// alone cannot distinguish them (an accept/decline pair and a two-effect
// ordering prompt are both "two candidates"). Engine-owned — never infer this
// from label text.
//   Order                  - CR 616.1e: arrange competing effects. CR 616.1f
//                            applies them in sequence, so the LAST one applied
//                            is the one whose write survives.
//   OptionalBranch         - CR 614.1: a "you may" yes/no; index 0 accepts,
//                            index 1 declines. Never a sortable list.
//   SearchFoundDestination - alternative destinations for a found card.
//   DamageBatch            - choose the next operation across simultaneous hits.
export type ReplacementChoiceKind =
  | { type: "Order" }
  | { type: "DamageBatch" }
  | { type: "OptionalBranch" }
  | { type: "SearchFoundDestination" };

export type ReplacementAutoChoice =
  | { type: "Order"; data: { order: number[] } }
  | { type: "Optional"; data: { index: number } };

export interface ReplacementAutoChoiceKey {
  player: PlayerId;
  event: string;
  kind: ReplacementChoiceKind;
  candidates: unknown[];
}

export interface ReplacementAutoChoiceRecord {
  id: string;
  key: ReplacementAutoChoiceKey;
  choice: ReplacementAutoChoice;
  descriptions: string[];
}

export type EmergeSacrificeQuality =
  | { type: "Artifact" }
  | { type: "Battle" }
  | { type: "Card" }
  | { type: "Creature" }
  | { type: "Enchantment" }
  | { type: "Instant" }
  | { type: "Kindred" }
  | { type: "Land" }
  | { type: "Permanent" }
  | { type: "Planeswalker" }
  | { type: "Sorcery" }
  | { type: "Subtype"; data: string };

export type AlternativeAdditionalCostDescription = {
  type: "EmergeSacrifice";
  quality: EmergeSacrificeQuality;
};

// ── WaitingFor (discriminated union with tag="type", content="data") ─────

export type OpeningHandBottomReason = { type: "TinyLeadersMultiCommander" };

/** Mirrors engine `SpellStackToGraveyardReplacement` on a paid cast offer. */
export type SpellStackToGraveyardReplacement =
  | { type: "Exile" }
  | { type: "Library"; position: LibraryPosition }
  | { type: "Hand" };

/**
 * Mirrors engine `PendingEntersModifications` — the cast-this-way
 * gains-modifications rider carried on a cast permission/offer: the typed
 * continuous modifications plus the printed spell-quality predicate ("a
 * creature spell" in "If you cast a creature spell this way, it gains …").
 * Each field is omitted when absent.
 */
export type PendingEntersModifications = {
  modifications?: ContinuousModification[];
  cast_filter?: TargetFilter;
  /** The rider's stated duration; omitted when none is stated. */
  duration?: string | Record<string, unknown>;
};

export type CastOfferKind =
  | { type: "Adventure"; object_id: ObjectId; card_id: CardId; payment_mode?: CastPaymentMode }
  | { type: "Miracle"; object_id: ObjectId; cost: ManaCost }
  | { type: "Madness"; object_id: ObjectId; cost: ManaCost }
  | { type: "Paradigm"; offers: ObjectId[] }
  | { type: "Cascade"; hit_card: ObjectId; exiled_misses: ObjectId[]; source_mv: number }
  | { type: "Discover"; hit_card: ObjectId; exiled_misses: ObjectId[]; discover_value: number }
  | { type: "Ripple"; hit_card: ObjectId; remaining_hits: ObjectId[]; revealed_misses: ObjectId[] }
  | {
      type: "GraveyardPaidCast";
      hit_card: ObjectId;
      // Mirrors the engine `ManaSpendPermission` enum (fieldless variants,
      // serialized as bare strings). Not consumed by the modal — the paid-cast
      // copy is fixed — but carried to mirror the serialized shape.
      mana_spend_permission?: "AnyTypeOrColor" | "AnyColor";
      cast_transformed?: boolean;
      // CR 601.2b: an additional mana cost the grant attaches to this cast
      // ("by paying {R}{R} in addition to its other costs", Ogre Battlecaster).
      // Absent for every other paid offer.
      additional_cost?: ManaCost;
      // CR 118.9: a non-mana alternative cost paid instead of the mana cost
      // (Amped Raptor's energy, The Infamous Cruelclaw's discard, Bismuth
      // Mindrender's life). Absent when the offer pays the printed cost.
      alternative_cost?: SerializedAbilityCost;
      // CR 614.1a + CR 608.2n: optional cast-this-way redirect.
      graveyard_replacement?: SpellStackToGraveyardReplacement;
      // CR 608.2c + CR 611.2a: optional cast-this-way gains-modifications
      // rider (Strago and Relm); omitted when empty.
      enters_with_modifications?: PendingEntersModifications;
      // Frozen resolution authority, including receipts to withdraw if the
      // accepted offer never becomes a cast.
      cleanup: ResolutionCastCleanup;
    }
  | {
      type: "FreeCastWindow";
      candidates: ObjectId[];
      // CR 601.2: absent for the UNBOUNDED "any number of spells" window — the
      // engine field is `Option<u8>` with `skip_serializing_if = "is_none"`, so
      // `None` omits the key rather than sending a sentinel cap.
      remaining_casts?: number;
      remaining_mv_budget?: number;
      /** Required bridge carrier; old filter-only windows fail closed. */
      face_policy: ResolutionCastFacePolicy;
      zones: Zone[];
      // CR 614.1a: optional cast-this-way redirect. The engine's serialized
      // field is `graveyard_replacement` (the legacy
      // `exile_instead_of_graveyard` key survives only as a serde alias).
      graveyard_replacement?: SpellStackToGraveyardReplacement;
      // CR 608.2c + CR 611.2a: optional cast-this-way gains-modifications
      // rider; omitted when empty.
      enters_with_modifications?: PendingEntersModifications;
      // CR 607.2a: THIS resolution's "exiled this way" batch (Plargg and
      // Nassari); omitted when empty (no batch restriction). Display-only
      // pass-through — the modal renders `candidates`.
      member_pool?: ObjectId[];
    };

// CR 103.5b: Which declare-point action a pending BottomCards obligation
// completes once resolved. Field-flattened under `type` (no `data:` wrapper) to
// mirror the Rust `#[serde(tag = "type")]` no-content shape — intentionally
// different from MulliganChoice's TS shape (which nests under `data:`).
export type PendingMulliganAction =
  | { type: "Keep" }
  | { type: "UseSerumPowder"; object_id: ObjectId };

// CR 103.5 + 103.5b: Per-entry sub-state for the declare-point mulligan flow.
export type MulliganDecisionPhase =
  | { type: "Declare" }
  | { type: "BottomCards"; count: number; then: PendingMulliganAction };

/**
 * One click collected by a local contest host, stamped with the host's own clock
 * and addressed to the engine-authored identity of the contest it was made in.
 */
export interface ContestClickInput {
  contest: number;
  player: PlayerId;
  seq: number;
  at_ms: number;
}

/** What one local-host contest tick did. `step` mirrors the engine's `ContestStep`. */
export interface ContestDriveResult {
  step: "NotInContest" | "Unchanged" | "Updated" | "Settled";
  events: GameEvent[];
  log_entries: GameLogEntry[];
  /**
   * The contest still running after this tick (its identity and seats), or null when
   * none is. A host reads it to decide which inputs it may accept and buffer.
   */
  contest: { id: number; players: [PlayerId, PlayerId] } | null;
  /**
   * Set by an adapter that owns the commit of this tick's transition (snapshot and
   * events) through its own state channel, ahead of any follow-up play it runs. The
   * caller must not commit it again: an adapter that publishes owns the commit, and a
   * second one would replay the resolution events and log entries. An adapter whose
   * snapshot read failed keeps the transition and delivers it, once, on a later tick.
   */
  published?: boolean;
}

/** Which printed contest is being adapted. Presentation only. */
export type ContestKind = "Staring" | "BreathHolding";

export type ContestPhase =
  | "Pending"
  | "Preparing"
  | "Active"
  | "Resolving"
  | "Completed"
  | "Cancelled";

export type ContestLossReason = "Inactivity" | "Forfeit";

export type ContestOutcome =
  | { Decided: { winner: PlayerId; loser: PlayerId; reason: ContestLossReason } }
  | "Tie";

export type ContestCancelReason =
  | "BothDisconnected"
  | "TimeLimit"
  | "ParticipantLeftGame"
  | "HostAborted";

export type ContestResult = { Outcome: ContestOutcome } | { Cancelled: ContestCancelReason };

export type ContestantConnection = "Connected" | { Disconnected: { since_ms: number } };

export interface Contestant {
  player: PlayerId;
  /** Valid clicks counted while Active (display only — never decides the winner). */
  clicks: number;
  last_activity_ms: number;
  last_seq?: number | null;
  connection: ContestantConnection;
}

export interface ContestConfig {
  countdown_ms: number;
  inactivity_timeout_ms: number;
  reconnect_grace_ms: number;
  settle_window_ms: number;
  max_active_ms: number;
}

/**
 * Engine-owned contest state. Times are in the host's monotonic millisecond
 * timebase (`clock_ms` is the host instant this snapshot was produced at), so a
 * client derives "time until GO" as `go_at_ms - clock_ms` and counts down from the
 * moment it received the snapshot — it never compares against its own clock.
 */
export interface ContestState {
  /** Engine-authored identity, unique within a game; every input is bound to it. */
  id: number;
  kind: ContestKind;
  phase: ContestPhase;
  config: ContestConfig;
  contestants: [Contestant, Contestant];
  clock_ms: number;
  go_at_ms?: number | null;
  paused_since_ms?: number | null;
  result?: ContestResult | null;
}

/** Turtle Team-Up hero-choice Event kind. Mirrors `engine::types::game_state::HeroEventKind`. */
export type HeroEventKind =
  | { type: "ChromeOverload" }
  | { type: "KrangStratagem"; data: { remaining: number } }
  | { type: "Smackdown" }
  | { type: "RatKingRevolution" }
  | { type: "SavantiCurse" }
  | { type: "Infiltration" }
  | { type: "VillainMayhem" };

/** One hero's recorded answer. Mirrors `engine::types::game_state::HeroEventAnswer`. */
export type HeroEventAnswer = { hero: PlayerId; cards: ObjectId[] };

/**
 * Engine-owned (CR 502.1–502.3): where the untap step stood when an untap determination was
 * raised. Mirrors `engine::types::game_state::UntapStepProgress`; the UI never reads it.
 */
export type UntapStepProgress = "BeforeTurnBasedActions" | "AfterTurnBasedActions";

export interface PublicZoneChoice {
  player: PlayerId;
  chosen: { id: ObjectId; public_name: string | null } | null;
}

/** The paused instruction of an unless payment. Only the origin is displayed. */
export interface PendingUnlessEffect {
  /** CR 702.21a / CR 118.12a: what asks for the payment. Absent on older servers. */
  payment_kind?: "ward" | "unless";
}

// CR 118.9 + CR 608.2g: how a cast made during a resolution is paid for. Mirrors
// the engine's `ResolutionCastCost`.
export type ResolutionCastCost =
  | { type: "Free" }
  | { type: "FullCost"; mana_spend_permission?: "AnyTypeOrColor" | "AnyColor"; additional_cost?: ManaCost }
  | { type: "Alternative"; cost: SerializedAbilityCost };

export type WaitingFor =
  | { type: "Priority"; data: { player: PlayerId } }
  | { type: "ResolveAllConsent"; data: { epoch: number; representative: PlayerId } }
  | { type: "ResolveAllReady"; data: { epoch: number } }
  | { type: "MeldPairChoice"; data: { player: PlayerId; choices: MeldSelection[] } }
  | { type: "MeldAttackTargetChoice"; data: { player: PlayerId; context: MeldSelection; valid_targets: AttackTarget[] } }
  | { type: "EntryAttackTargetChoice"; data: { player: PlayerId; object_id: ObjectId; valid_targets: AttackTarget[]; purpose?: AttackTargetChoicePurpose } }
  | { type: "EntryBlockingAttackerChoice"; data: { player: PlayerId; object_id: ObjectId; valid_attackers: ObjectId[] } }
  | { type: "ActivationCostOneOfChoice"; data: { player: PlayerId; costs: SerializedAbilityCost[]; pending_cast: PendingCast } }
  | {
      type: "MulliganDecision";
      data: {
        pending: { player: PlayerId; mulligan_count: number; free_reveals_taken?: number; phase: MulliganDecisionPhase }[];
        free_first_mulligan: boolean;
        declared?: { player: PlayerId; mulligan_count: number; free_reveals_taken?: number; kind: MulliganDeclarationKind }[];
      };
    }
  | {
      type: "OpeningHandBottomCards";
      data: {
        pending: { player: PlayerId; count: number }[];
        reason: OpeningHandBottomReason;
      };
    }
  | { type: "ManaPayment"; data: { player: PlayerId; convoke_mode?: ConvokeMode } }
  | { type: "ManaSourceSelection"; data: { player: PlayerId; options: ManaSourceSelection[]; convoke_mode?: ConvokeMode } }
  | {
      type: "ChooseXValue";
      data: {
        player: PlayerId;
        min?: number;
        max: number;
        pending_cast: PendingCast;
        x_cost_previews?: [number, ManaCost][];
      };
    }
  | { type: "PayAmountChoice"; data: { player: PlayerId; resource: PayableResource; min: number; max: number; accumulated?: number; source_id: ObjectId; pending_mana_ability?: unknown } }
  | { type: "TargetSelection"; data: { player: PlayerId; pending_cast: PendingCast; target_slots: TargetSelectionSlot[]; mode_labels?: (string | null)[]; selection: TargetSelectionProgress } }
  | { type: "DeclareAttackers"; data: { player: PlayerId; valid_attacker_ids: ObjectId[]; declarer_valid_attacker_ids?: ObjectId[]; valid_attacker_ids_by_owner?: Record<string, ObjectId[]>; reopened_reason?: string; valid_attack_targets?: AttackTarget[]; valid_attack_targets_by_attacker?: Record<string, AttackTarget[]>; attacker_constraints?: Record<string, CombatRequirement> } }
  | { type: "DeclareBlockers"; data: { player: PlayerId; valid_blocker_ids: ObjectId[]; valid_block_targets: Record<string, ObjectId[]>; block_requirements?: Record<string, BlockRequirementInfo>; blocker_constraints?: Record<string, CombatRequirement>; must_be_blocked_targets?: Record<string, ObjectId[]>; block_capacities?: Record<string, number | null>; block_draft_rooms?: Record<string, number[]> } }
  | { type: "GameOver"; data: { winner: PlayerId | null } }
  | { type: "ReplacementChoice"; data: { player: PlayerId; candidate_count: number; candidates?: ReplacementCandidateSummary[]; kind?: ReplacementChoiceKind; last_applied_decides?: boolean; remember_identity?: ReplacementAutoChoiceRecord["key"] } }
  | { type: "EntryControllerChoice"; data: { player: PlayerId; candidates: PlayerId[] } }
  | { type: "ReplacementDecisionOrder"; data: { player: PlayerId; objects: ObjectId[] } }
  | { type: "OrderTriggers"; data: { player: PlayerId; triggers: PendingTriggerSummary[] } }
  | { type: "CopyTargetChoice"; data: { player: PlayerId; source_id: ObjectId; valid_targets: ObjectId[]; max_mana_value?: number | null; purpose?: { type: "BecomeCopy" | "PersistChosenAttribute" | "CopyTokenSource" } } }
  | { type: "ExploreChoice"; data: { player: PlayerId; source_id: ObjectId; choosable: ObjectId[]; remaining: ObjectId[]; pending_effect: unknown } }
  | { type: "ReturnAsAuraTarget"; data: { player: PlayerId; source_id: ObjectId; returned_id: ObjectId; legal_targets: TargetRef[]; pending_effect: unknown } }
  | { type: "ChooseTokenHost"; data: { player: PlayerId; source_id: ObjectId; legal_targets: TargetRef[]; pending_ability: unknown; chosen_hosts?: (TargetRef | null)[] } }
  | { type: "EquipTarget"; data: { player: PlayerId; equipment_id: ObjectId; valid_targets: ObjectId[] } }
  | { type: "CrewVehicle"; data: { player: PlayerId; vehicle_id: ObjectId; crew_power: number; eligible_creatures: ObjectId[]; contributions?: number[] } }
  | { type: "StationTarget"; data: { player: PlayerId; spacecraft_id: ObjectId; eligible_creatures: ObjectId[] } }
  | { type: "SaddleMount"; data: { player: PlayerId; mount_id: ObjectId; saddle_power: number; eligible_creatures: ObjectId[]; contributions?: number[] } }
  | { type: "LibraryTopArrangement"; data: { chooser: PlayerId; sets: { holder: PlayerId; cards: ObjectId[] }[] } }
  | { type: "ScryChoice"; data: { player: PlayerId; cards: ObjectId[] } }
  | { type: "RippleRevealChoice"; data: { player: PlayerId; source_id: ObjectId; count: number } }
  | { type: "RippleBottomOrder"; data: { player: PlayerId; source_id: ObjectId; cards: ObjectId[]; final_cast?: ObjectId | null } }
  | { type: "RevealUntilBottomOrder"; data: { player: PlayerId; source_id: ObjectId; cards: ObjectId[]; clear_markers?: ObjectId[]; emit_reveal_until_resolved?: ObjectId | null; reveal_until_hit_snapshot?: unknown } }
  | { type: "DigBottomOrder"; data: { player: PlayerId; source_id: ObjectId; cards: ObjectId[] } }
  | { type: "ArrangePlanarDeckTopChoice"; data: { player: PlayerId; cards: ObjectId[]; keep_on_top: number } }
  | { type: "RedistributeLifeTotals"; data: { player: PlayerId; options: { assignment: [PlayerId, number][] }[] } }
  | { type: "CoinFlipKeepChoice"; data: { player: PlayerId; sets: ("Won" | "Lost")[][] } }
  | {
      type: "DieKeepChoice";
      data: {
        player: PlayerId;
        /** Natural results (CR 706.2), in roll order. */
        results: number[];
        /**
         * Engine-computed indices the player may ignore (CR 706.6). For
         * "ignore the lowest roll" this is exactly the set tied for the
         * lowest natural — the client must never decide which roll is lowest.
         */
        ignorable_indices: number[];
        ignore_count: number;
      };
    }
  | { type: "DigChoice"; data: { mode: "Select" | "ReorderAllToLibraryTop"; player: PlayerId; source_id?: ObjectId | null; cards: ObjectId[]; keep_count: number; up_to?: boolean; selectable_cards?: ObjectId[]; kept_destination?: Zone | null; rest_destination?: Zone | null; constraint?: ChooseFromZoneConstraint | null } }
  | { type: "DigRestSplitChoice"; data: { player: PlayerId; library_owner: PlayerId; cards: ObjectId[]; top_count: number; bottom_count: number; scope: DigRestSplitScope; source_id?: ObjectId | null } }
  | { type: "SurveilChoice"; data: { player: PlayerId; cards: ObjectId[] } }
  | { type: "RevealChoice"; data: { player: PlayerId; cards: ObjectId[]; filter: unknown; optional?: boolean; decline_runs_continuation?: boolean; cardinality?: ObjectSelectionCardinality; purpose?: "PickFromRevealed" | "SelectCardsToReveal"; pending_mana_ability?: unknown } }
  | { type: "SearchChoice"; data: { player: PlayerId; cards: ObjectId[]; count: number; reveal?: boolean; up_to?: boolean; allows_partial_find?: boolean; constraint?: SearchSelectionConstraint; ordering_hint?: SearchOrderingHint; split?: SearchDestinationSplit | null } }
  | { type: "SearchPartitionChoice"; data: { player: PlayerId; cards: ObjectId[]; primary_destination: Zone; primary_count: number; primary_enter_tapped: boolean; rest_destination: Zone; source_id: ObjectId } }
  | { type: "OutsideGameChoice"; data: { player: PlayerId; source_id: ObjectId; choices: OutsideGameChoiceEntry[]; count: number; reveal?: boolean; up_to?: boolean; destination: Zone; constraint?: SearchSelectionConstraint; stage?: OutsideGameChoiceStage; selection_mode?: OutsideGameSelectionMode } }
  | { type: "ChooseOneOfBranch"; data: { player: PlayerId; controller: PlayerId; source_id: ObjectId; branches: unknown[]; branch_descriptions?: string[]; parent_targets?: TargetRef[]; parent_target_pins?: (ObjectIncarnationRef | null)[]; context?: unknown; remaining_players?: PlayerId[] } }
  | { type: "TriggerTargetSelection"; data: { player: PlayerId; trigger_controller?: PlayerId; trigger_event?: GameEvent; trigger_events?: GameEvent[]; target_slots: TargetSelectionSlot[]; mode_labels?: (string | null)[]; target_constraints?: TargetSelectionConstraint[]; selection: TargetSelectionProgress; source_id?: ObjectId; description?: string } }
  | { type: "BetweenGamesSideboard"; data: { player: PlayerId; game_number: number; score: MatchScore; min_main_deck_size: number; max_sideboard_size: number | null } }
  | { type: "BetweenGamesChoosePlayDraw"; data: { player: PlayerId; game_number: number; score: MatchScore } }
  | { type: "ChooseStartingPlayer"; data: { player: PlayerId; candidates: PlayerId[] } }
  | { type: "ChooseDrawStepOrder"; data: { player: PlayerId; candidates: PlayerId[]; ordered?: PlayerId[] } }
  | { type: "NamedChoice"; data: { player: PlayerId; purpose?: "PerPlayerChoiceOrder"; prior_quality_choices?: [PlayerId, string][]; substituted_quality?: { choice_type: string | Record<string, unknown>; options: string[] }; decision_subject_id?: ObjectId; choice_type: string | Record<string, unknown>; options: string[]; source?: { prompt: { identity: unknown; controller: PlayerId; display_name: string }; binding: "ResolutionContext" | "ExactObjectAndResolution" | "PendingEntry" }; persist_player?: PlayerId; free_entry?: FreeEntry } }
  | { type: "OpponentGuess"; data: { player: PlayerId; options: string[]; choice_type: string | Record<string, unknown>; source: { prompt: { identity: unknown; controller: PlayerId; display_name: string } }; proposition_truth?: boolean } }
  | { type: "SpellbookDraft"; data: { player: PlayerId; source_id: ObjectId; options: string[]; destination: Zone; tapped?: boolean } }
  | { type: "DamageSourceChoice"; data: { player: PlayerId; source_filter: TargetFilter; options: ObjectId[] } }
  | { type: "ModeChoice"; data: { player: PlayerId; modal: ModalChoice; pending_cast: PendingCast; unavailable_modes?: UnavailableMode[] } }
  | { type: "AbilityModeChoice"; data: { player: PlayerId; modal: ModalChoice; source_id: ObjectId; mode_abilities: unknown[]; is_activated: boolean; ability_index?: number; ability_cost?: unknown; activation_cost_snapshot?: ActivationCostSnapshot; activation_payment_mode?: CastPaymentMode; unavailable_modes?: UnavailableMode[] } }
  | { type: "DiscardToHandSize"; data: { player: PlayerId; count: number; cards: ObjectId[] } }
  | { type: "OptionalCostChoice"; data: { player: PlayerId; cost: AdditionalCost; times_kicked: number; origin?: string; gift_kind?: { type: string }; pending_cast: PendingCast } }
  | { type: "CostTypeChoice"; data: { player: PlayerId; choice_type: string | Record<string, unknown>; options: string[]; pending_cast: PendingCast } }
  | { type: "SpliceOffer"; data: { player: PlayerId; pending_cast: PendingCast; eligible: ObjectId[] } }
  | { type: "DefilerPayment"; data: { player: PlayerId; life_cost: number; mana_reduction: ManaCost; reach?: CostReductionReach; pending_cast: PendingCast } }
  // CR 601.2b + CR 601.2f: the caster's cost-determination election. Only
  // raised when two legal elections lock in different total costs; `outcomes`
  // is one representative per distinct cost, cheapest first. `hybrid_symbols`
  // lists the cost's announceable hybrid symbols, parallel to each outcome's
  // `hybrid_announcement`.
  | { type: "OrderCostReductions"; data: { player: PlayerId; reductions: CostReductionEntry[]; hybrid_symbols?: ManaCostShard[]; outcomes: CostReductionOutcome[]; pending_cast: PendingCast } }
  | { type: "CastOffer"; data: { player: PlayerId; kind: CastOfferKind } }
  | { type: "ModalFaceChoice"; data: { player: PlayerId; object_id: ObjectId; card_id: CardId } }
  // `keyword.type` mirrors engine `AlternativeCastKeyword` (game_state.rs) 1:1.
  // Keep this union exhaustive with the engine enum so the modal's keyword
  // switch is type-checked against every variant the engine can emit.
  | { type: "AlternativeCastChoice"; data: { player: PlayerId; object_id: ObjectId; card_id: CardId; payment_mode?: CastPaymentMode; keyword: { type: "Warp" } | { type: "Evoke" } | { type: "Emerge" } | { type: "Dash" } | { type: "Blitz" } | { type: "Overload" } | { type: "Bestow" } | { type: "Awaken" } | { type: "Cleave" } | { type: "MoreThanMeetsTheEye" } | { type: "Impending" } | { type: "Prototype" } | { type: "Mutate" } | { type: "Spectacle" } | { type: "Prowl" } | { type: "FaceDown" } | { type: "Surge" }; normal_cost: ManaCost; alternative_cost: ManaCost | null; alternative_additional_cost: SerializedAbilityCost | null; alternative_additional_cost_description: AlternativeAdditionalCostDescription | null; resolution_cost?: ResolutionCastCost } }
  // CR 702.140c + CR 731.2a: mutating creature spell resolving with a legal
  // target — controller chooses to put it on top of or under the target creature.
  | { type: "MutateMergeChoice"; data: { player: PlayerId; merging_id: ObjectId; target_id: ObjectId } }
  // CR 702.99a: resolving Cipher spell — controller may exile this card encoded
  // on a creature they control (or decline, sending it to the graveyard).
  | { type: "CipherEncodeChoice"; data: { player: PlayerId; card_id: ObjectId; creatures: ObjectId[] } }
  | { type: "CastingVariantChoice"; data: { player: PlayerId; object_id: ObjectId; card_id: CardId; payment_mode?: CastPaymentMode; options: CastingVariantChoiceOption[] } }
  | { type: "ChoosePermanentTypeSlot"; data: { player: PlayerId; object_id: ObjectId; card_id: CardId; source: ObjectId; payment_mode?: CastPaymentMode; available_slots: CoreType[]; permission?: AnnouncedGraveyardPermission | null } }
  | { type: "MultiTargetSelection"; data: { player: PlayerId; legal_targets: ObjectId[]; min_targets: number; max_targets: number; pending_ability: unknown } }
  | { type: "MiracleReveal"; data: { player: PlayerId; object_id: ObjectId; cost: ManaCost } }
  // CR 118.3 + CR 601.2b + CR 605.3b: unified cost-payment selection. Replaces
  // DiscardForCost, SacrificeForCost, ReturnToHandForCost, ExileForCost,
  // RemoveCounterForCost, TapCreaturesForSpellCost, BeholdForCost, and the four
  // mana-ability cost variants.
  | {
      type: "PayCost";
      data: {
        player: PlayerId;
        kind: PayCostKind;
        choices: ObjectId[];
        count: number;
        min_count: number;
        resume: CostResume;
      };
    }
  | { type: "BlightChoice"; data: { player: PlayerId; counters: number; creatures: ObjectId[]; pending_cast: PendingCast } }
  | { type: "PayManaAbilityMana"; data: { player: PlayerId; options: ManaType[][]; pending_mana_ability: unknown } }
  | { type: "ManaAbilityManaPayment"; data: { player: PlayerId; pending_mana_ability: unknown } }
  | {
      type: "ChooseManaColor";
      data: {
        player: PlayerId;
        choice: ManaChoicePrompt;
        // CR 605.3a: Only the ManaAbility context carries the bulk-activation
        // siblings the UI reads (omitted from the wire when empty). The heavy
        // PendingManaAbility / ResolvedAbility payloads stay opaque here.
        context:
          | { type: "ManaAbility"; data: { batch_siblings?: ObjectId[] } }
          | { type: "ResolvingEffect"; data: unknown };
      };
    }
  | { type: "CollectEvidenceChoice"; data: { player: PlayerId; minimum_mana_value: number; cards: ObjectId[]; resume: CollectEvidenceResume } }
  | { type: "HarmonizeTapChoice"; data: { player: PlayerId; eligible_creatures: ObjectId[]; pending_cast: PendingCast } }
  | { type: "OptionalEffectChoice"; data: { player: PlayerId; decision_subject_id?: ObjectId; source_id: ObjectId; source_display_name?: string; description?: string; may_trigger_key?: MayTriggerAutoChoiceKey; same_card_may_trigger_choice_available?: boolean } }
  | { type: "ResolutionOptionalPaymentChoice"; data: { player: PlayerId; source_id: ObjectId; costs: Array<{ index: number; cost: SerializedAbilityCost }> } }
  | { type: "PairChoice"; data: { player: PlayerId; source_id: ObjectId; choices: ObjectId[] } }
  | { type: "OpponentMayChoice"; data: { player: PlayerId; decision_subject_id?: ObjectId; source_id: ObjectId; source_display_name?: string; description?: string; remaining: PlayerId[] } }
  | { type: "LoopShortcut"; data: { proposer: PlayerId; predicted_winner: PlayerId | null; certificate: LoopCertificate; schema: ShortcutDecisionSchema } }
  | { type: "RespondToShortcut"; data: { player: PlayerId; remaining_players?: PlayerId[]; proposal: ShortcutProposal } }
  | { type: "PrecastCopyShortcutOffer"; data: { proposer: PlayerId; epoch: number; route_count: number } }
  | { type: "RespondToPrecastCopyShortcut"; data: { player: PlayerId; epoch: number; breakpoint_ids?: number[]; remaining_players?: PlayerId[] } }
  | { type: "UnlessPayment"; data: { player: PlayerId; cost: UnlessCost; pending_effect: unknown; trigger_event?: unknown; effect_description?: string; remaining?: PlayerId[]; repeat?: number; affected_object?: ObjectId } }
  // CR 118.12a: Disjunctive unless-cost — player picks **which** sub-cost
  // to pay (or declines all). Drives Tergrid's Lantern and the broader
  // "unless they X or Y" punisher class.
  | { type: "UnlessPaymentChooseCost"; data: { player: PlayerId; costs: UnlessCost[]; pending_effect: unknown; trigger_event?: unknown; effect_description?: string; affected_object?: ObjectId } }
  | { type: "WardDiscardChoice"; data: { player: PlayerId; cards: ObjectId[]; pending_effect: PendingUnlessEffect; remaining: number; filter?: unknown; trigger_event?: unknown } }
  | { type: "WardSacrificeChoice"; data: { player: PlayerId; permanents: ObjectId[]; pending_effect: PendingUnlessEffect; remaining: number; min_total_power?: number | null; trigger_event?: unknown } }
  | { type: "UnlessBounceChoice"; data: { player: PlayerId; permanents: ObjectId[]; pending_effect: unknown; remaining: number } }
  | { type: "UnlessBlightChoice"; data: { player: PlayerId; counters: number; creatures: ObjectId[]; pending_effect: unknown; cost: SerializedAbilityCost; trigger_event?: unknown; effect_description?: string | null; remaining: PlayerId[]; affected_object?: ObjectId | null } }
  | { type: "ChooseRingBearer"; data: { player: PlayerId; candidates: ObjectId[] } }
  | { type: "RevealUntilKeptChoice"; data: { player: PlayerId; hit_card: ObjectId; source_id: ObjectId; accept_zone: string; decline_zone: string; enter_tapped: boolean; enters_attacking: boolean; revealed_misses: ObjectId[]; rest_destination: string } }
  | { type: "RepeatDecision"; data: { player: PlayerId; ability: unknown } }
  | { type: "TopOrBottomChoice"; data: { player: PlayerId; object_id: ObjectId; top_position?: LibraryPosition } }
  | { type: "PopulateChoice"; data: { player: PlayerId; source_id: ObjectId; valid_tokens: ObjectId[] } }
  | { type: "SecretAgendaChoice"; data: { player: PlayerId; object_id: ObjectId; name_count: number } }
  | { type: "CompanionReveal"; data: { player: PlayerId; eligible_companions: CompanionRevealChoice[] } }
  | { type: "ChooseLegend"; data: { player: PlayerId; legend_name: string; candidates: ObjectId[] } }
  | { type: "CommanderZoneChoice"; data: { player: PlayerId; commander_id: ObjectId; current_zone: string } }
  | { type: "BattleProtectorChoice"; data: { player: PlayerId; battle_id: ObjectId; candidates: PlayerId[] } }
  | { type: "TributeChoice"; data: { player: PlayerId; source_id: ObjectId; count: number } }
  | { type: "CombatTaxPayment"; data: { player: PlayerId; context: CombatTaxContext; total_cost: ManaCost; per_creature: [ObjectId, ManaCost][]; pending: CombatTaxPending } }
  | { type: "UntapChoice"; data: { player: PlayerId; candidates: ObjectId[]; chosen_not_to_untap?: ObjectId[]; progress?: UntapStepProgress } }
  | { type: "ChooseUntapSubset"; data: { player: PlayerId; group: ObjectId[]; max: number; progress?: UntapStepProgress } }
  | { type: "ExertChoice"; data: { player: PlayerId; attacker: ObjectId; permission: TriggerDefinitionRef; remaining?: { attacker: ObjectId; permission: TriggerDefinitionRef }[] } }
  | { type: "EnlistChoice"; data: { player: PlayerId; attacker: ObjectId; eligible: ObjectId[]; remaining?: ObjectId[] } }
  | { type: "PhyrexianPayment"; data: { player: PlayerId; spell_object: ObjectId; shards: PhyrexianShard[] } }
  | { type: "AssignCombatDamage"; data: { player: PlayerId; attacker_id: ObjectId; total_damage: number; blockers: { blocker_id: ObjectId; lethal_minimum: number }[]; assignment_modes?: CombatDamageAssignmentMode[]; trample: TrampleKind | null; defending_player: PlayerId; attack_target: AttackTarget; pw_loyalty?: number; pw_controller?: PlayerId } }
  // CR 510.1d + CR 702.22k: a blocking creature blocking a banded attacker —
  // the active player divides that blocker's combat damage among the attackers
  // it's blocking (free division, no lethal ordering).
  | { type: "AssignBlockerDamage"; data: { player: PlayerId; blocker_id: ObjectId; total_damage: number; attackers: ObjectId[] } }
  | { type: "DistributeAmong"; data: { player: PlayerId; total: number; targets: TargetRef[]; unit: DistributionUnit; scope?: DistributionScope } }
  | { type: "MoveCountersDistribution"; data: { player: PlayerId; source_id: ObjectId; counter_type?: CounterType | null; available: [CounterType, number][]; destinations: ObjectId[]; pending_effect: unknown } }
  | { type: "RemoveCountersChoice"; data: { player: PlayerId; available: CounterRemovalBudget[]; optionality?: "Optional" | "Mandatory"; max_total?: number | null; min_total?: number; result_producer?: [number, number]; pending_effect: unknown } }
  | { type: "ChooseFromZoneChoice"; data: { player: PlayerId; prior_choices?: PublicZoneChoice[]; cards: ObjectId[]; count: number; up_to?: boolean; constraint?: ChooseFromZoneConstraint | null; source_id: ObjectId; reciprocal_role?: "Produce" | "Consume" | null } }
  | { type: "BeholdChoice"; data: { player: PlayerId; choices: ObjectId[] } }
  | { type: "EmpowerJaceChoice"; data: { player: PlayerId; source_id: ObjectId; choices: ObjectId[]; count: number } }
  | { type: "MemberOrderChoice"; data: { player: PlayerId; source_id: ObjectId; choices: ObjectId[]; purpose: "SpellCopies" | "InstructionLoop" } }
  | { type: "EffectZoneChoice"; data: {
      player: PlayerId;
      cards: ObjectId[];
      prior_choices?: PublicZoneChoice[];
      count: number;
      min_count?: number;
      up_to?: boolean;
      source_id: ObjectId;
      effect_kind: string;
      zone: Zone;
      destination?: Zone | null;
      enter_tapped?: boolean;
      enter_transformed?: boolean;
      // CR 110.2a: pre-resolved controller override carried through the
      // EffectZoneChoice round-trip. `null`/omitted = no override (object
      // enters under its owner's control).
      enters_under_player?: PlayerId | null;
      enters_attacking?: boolean;
      owner_library?: boolean;
      track_exiled_by_source?: boolean;
      library_position?: LibraryPosition;
      // CR 608.2c: the player who performs the chosen move (not the chooser).
      // Omitted for other effect kinds; display-only on the client.
      performed_by?: PlayerId | null;
    } }
  | { type: "DrawnThisTurnTopdeckChoice"; data: { player: PlayerId; cards: ObjectId[]; count: number; min_count: number; life_payment: number; source_id: ObjectId } }
  | { type: "RetargetChoice"; data: { player: PlayerId; stack_entry_index: number; scope: RetargetScope; current_targets: TargetRef[]; slots: RetargetSlotAddress[]; slot_pools: TargetRef[][]; legal_new_targets: TargetRef[]; keep_is_distinct?: boolean[] } }
  | { type: "ProliferateChoice"; data: { player: PlayerId; eligible: TargetRef[] } }
  | { type: "TimeTravelChoice"; data: { player: PlayerId; eligible: TargetRef[]; phase: "Remove" | "Add" } }
  | { type: "AssistChoosePlayer"; data: { player: PlayerId; candidates: PlayerId[]; max_generic: number; convoke_mode?: ConvokeMode } }
  | { type: "AssistPayment"; data: { caster: PlayerId; chosen: PlayerId; max_generic: number; convoke_mode?: ConvokeMode } }
  | { type: "ChooseObjectsSelection"; data: { player: PlayerId; eligible: TargetRef[]; min: number; max?: number; trigger_event?: GameEvent } }
  | { type: "ConniveDiscard"; data: { player: PlayerId; conniver_id: ObjectId; source_id: ObjectId; cards: ObjectId[]; count: number } }
  | { type: "DiscardChoice"; data: { player: PlayerId; count: number; cards: ObjectId[]; source_id: ObjectId; effect_kind: string; up_to?: boolean; min_count?: number; unless_filter?: TargetFilter; noun?: DiscardNoun } }
  | { type: "HeroEventChoice"; data: { player: PlayerId; event: HeroEventKind; event_id: ObjectId; cards: ObjectId[]; count: number; up_to?: boolean; min?: number; remaining_heroes?: PlayerId[]; answers?: HeroEventAnswer[]; copies_pending: number; fired_baxters?: ObjectId[] } }
  | { type: "ManifestDreadChoice"; data: { player: PlayerId; cards: ObjectId[]; source_id: ObjectId } }
  | { type: "LearnChoice"; data: { player: PlayerId; hand_cards: ObjectId[] } }
  | { type: "ClashChooseOpponent"; data: { player: PlayerId; candidates: PlayerId[]; ability: unknown } }
  // CR 608.2d: "an opponent chooses" from a zone (multiplayer) — the controller
  // picks WHICH opponent makes the choice before the zone choice is presented.
  | { type: "ChooseFromZoneOpponentChooser"; data: { player: PlayerId; prior_choices?: PublicZoneChoice[]; candidates: PlayerId[]; ability: unknown; purpose?: "Ordinary" | "BindReciprocalConsume" | "PerPlayerChoiceOrder" | "SubstituteChooser" | "SubstituteArranger" | "OutsideGameSubset" } }
  | { type: "ChooseAnnouncingOpponent"; data: { player: PlayerId; candidates: PlayerId[]; choice_index: number; choice_count: number; target_type?: CoreType; pending_cast: unknown } }
  | { type: "ChooseGiftRecipient"; data: { player: PlayerId; candidates: PlayerId[]; gift_kind?: { type: string }; purpose?: CastOpponentChoicePurpose; pending_cast: unknown } }
  | { type: "ClashCardPlacement"; data: { player: PlayerId; card: ObjectId; remaining: [PlayerId, ObjectId][]; bottom_cards?: ObjectId[] } }
  // Eye to Eye / Mouth to Mouth: a real-time sustained-clicking contest. Nobody submits a
  // GameAction here — the host (server, or the local driver) stamps clicks and ticks the
  // engine's state machine. See `ContestState`.
  | { type: "PhysicalContest"; data: { contest: ContestState; source_id: ObjectId } }
  // CR 608.2c + CR 608.2d: a life auction. `high` is null at the opening, which cannot be
  // declined; `raise` is null when the standing bid cannot be topped.
  | { type: "AuctionBid"; data: {
      player: PlayerId;
      high: { bidder: PlayerId; amount: number } | null;
      raise: FreeEntry | null;
      outstanding: PlayerId[];
      bidders: PlayerId[];
      controller: PlayerId;
      source_id: ObjectId;
    } }
  | { type: "VoteChoice"; data: {
      player: PlayerId;
      remaining_votes: number;
      options: string[];
      option_labels: string[];
      remaining_voters: [PlayerId, number][];
      tallies: number[];
      controller: PlayerId;
      source_id: ObjectId;
      // The "who acts" descriptor for this step. `player` above is the
      // SUBJECT being voted-for/labeled.
      //   * `{ type: "SubjectActs" }` — classic Council's-dilemma; the
      //     subject votes for themselves.
      //   * `{ type: "Delegated", data: PlayerId }` — Battlebond friend-
      //     or-foe; a fixed player (the spell controller, or their
      //     substitute once they left the game) makes every label
      //     while `player` cycles through subjects.
      // Resolve via `data.actor.type === "Delegated" ? data.actor.data
      // : data.player` to get the authorized submitter.
      actor:
        | { type: "SubjectActs" }
        | { type: "Delegated"; data: PlayerId };
      // CR 701.38b: For object-pool votes (Council's Judgment, Prime
      // Minister's Cabinet Room) the candidate battlefield objects, parallel
      // to `options`/`option_labels`. Empty (`[]`) for named votes. When
      // non-empty, the modal dispatches `SubmitVoteCandidate { candidate_index }`
      // (index into this array) instead of `ChooseOption`.
      candidate_objects: ObjectId[];
      // CR 608.2d: indices into `candidate_objects` that can no longer be
      // voted for (a player left the game during the vote). Absent when none.
      withdrawn_candidates?: number[];
    } }
  | { type: "ChooseDungeon"; data: { player: PlayerId; options: DungeonPreview[] } }
  | { type: "ChooseDungeonRoom"; data: { player: PlayerId; dungeon: DungeonId; dungeon_name: string; options: RoomPreview[] } }
  | { type: "SpecializeColor"; data: { player: PlayerId; object_id: ObjectId; options: ManaColor[] } }
  // CR 709.5f-g: Resolving lock/unlock-door effect needs the player to choose
  // which door (half) of the targeted Room to act on. `options` is the engine's
  // `Vec<(DoorLockOp, RoomDoor)>` — each tuple serializes as a JSON array
  // `[op, door]`. A fixed-op effect (Unlock / Lock) lists one operation across
  // eligible doors; a "lock or unlock" effect lists both. Answered with
  // `GameAction::ChooseRoomDoor`.
  | { type: "ChooseRoomDoor"; data: { player: PlayerId; object_id: ObjectId; options: [DoorLockOp, RoomDoor][] } }
  | { type: "CategoryChoice"; data: {
      player: PlayerId;
      target_player: PlayerId;
      categories: string[];
      chooser_scope?: "EachPlayerSelf" | "ControllerForAll";
      choose_filter?: TargetFilter;
      sacrifice_filter?: TargetFilter;
      source_controller?: PlayerId;
      eligible_per_category: ObjectId[][];
      source_id: ObjectId;
      remaining_players: PlayerId[];
      all_kept: ObjectId[];
      scoped_players: PlayerId[];
    } }
  | { type: "EachPlayerCopyChosenSelection"; data: {
      player: PlayerId;
      eligible: TargetRef[];
      min: number;
      max: number;
      choose_filter: TargetFilter;
      copy_modifications?: unknown[];
      scale?: unknown;
      // CR 102.1 + CR 103.1 + CR 608.2c: whose battlefield the chooser's pool
      // was drawn from (their own or a seat-neighbor's; `Any` has no controller
      // restriction, so `choose_filter` alone names the pool). Resolver-internal;
      // the modal renders the precomputed public `eligible` list and ignores this.
      choose_scope?:
        | { type: "Chooser" }
        | { type: "Neighbor"; direction: { type: "Left" | "Right" } }
        | { type: "Any" };
      source_id: ObjectId;
      source_controller: PlayerId;
      remaining_players: PlayerId[];
      all_choices: { player: PlayerId; chosen: ObjectId[] }[];
      scoped_players: PlayerId[];
      trigger_event?: GameEvent;
    } }
  // CR 107.1c + CR 701.21a (Slaughter the Strong): keep any number of eligible
  // creatures whose combined power is at most `cap`; the rest are sacrificed.
  | { type: "KeepWithinTotalPowerChoice"; data: {
      player: PlayerId;
      target_player: PlayerId;
      eligible: ObjectId[];
      cap: number;
      choose_filter?: TargetFilter;
      sacrifice_filter?: TargetFilter;
      chooser_scope?: "EachPlayerSelf" | "ControllerForAll";
      source_id: ObjectId;
      source_controller?: PlayerId;
      remaining_players: PlayerId[];
      all_kept: ObjectId[];
      scoped_players: PlayerId[];
    } }
  | { type: "KeepExactPermanentsChoice"; data: {
      player: PlayerId;
      target_player: PlayerId;
      eligible: ObjectId[];
      required_count: number;
      // Fewest to keep; absent means exactly required_count (an "up to" keeper sends 0).
      minimum_count?: number | null;
      // CR 608.2c + CR 122.1: the printed keeper mark, already resolved (CR 608.2h).
      keeper_counter?: [CounterType, number] | null;
      choose_filter?: TargetFilter;
      sacrifice_filter?: TargetFilter;
      chooser_scope?: "EachPlayerSelf" | "ControllerForAll";
      source_id: ObjectId;
      source_controller?: PlayerId;
      remaining_players: PlayerId[];
      all_kept: ObjectId[];
      scoped_players: PlayerId[];
    } }
  | { type: "CopyRetarget"; data: { player: PlayerId; controller?: PlayerId | null; copy_id: ObjectId; target_slots: CopyTargetSlot[]; current_slot?: number; mode?: CopyChoiceMode | null; picks?: (TargetRef | null)[] | null; can_keep_rest?: boolean; announcer_election?: AnnouncerElection | null } }
  // CR 700.3 + CR 700.3a: Subject is partitioning their own eligible objects
  // into two piles for an `Effect::SeparateIntoPiles`. `player` is the
  // CR 608.2d + CR 700.3: Controller chooses which opponent separates piles (multiplayer).
  | { type: "SeparatePilesChooseOpponent"; data: {
      player: PlayerId;
      candidates: PlayerId[];
      source_id: ObjectId;
    } }
  // partitioner (subject); pile B is derived engine-side as
  // `eligible \ pile_a`. `chosen_pile_effect` is opaque to the frontend.
  | { type: "SeparatePilesPartition"; data: {
      player: PlayerId;
      eligible: ObjectId[];
      remaining_subjects: [PlayerId, ObjectId[]][];
      completed: PileResult[];
      chooser: { kind: "Seat"; player: PlayerId } | { kind: "Opponent" };
      source_id: ObjectId;
    } }
  // CR 700.3 + CR 101.4c: Chooser picks pile A or pile B per completed
  // subject partition.
  | { type: "SeparatePilesChoice"; data: {
      player: PlayerId;
      pending: PileResult[];
      current: PileResult;
      source_id: ObjectId;
    } };

// CR 700.3 + CR 700.3a + CR 700.3d: One subject's completed pile partition.
export interface PileResult {
  subject: PlayerId;
  pile_a: ObjectId[];
  pile_b: ObjectId[];
}

// CR 700.3: Identifies one of the two piles produced by a
// `SeparateIntoPiles` partition. Typed enum (no bool) shared by the engine
// handler and the `GameAction::ChoosePile` payload.
export type PileSide =
  | { type: "A" }
  | { type: "B" };

// ── Learn ────────────────────────────────────────────────────────────────

export type LearnOption =
  | { type: "Rummage"; data: { card_id: ObjectId } }
  | { type: "Skip" };

// ── Mulligan ─────────────────────────────────────────────────────────────

// CR 103.5: what a held mulligan does when the declare round closes.
export type MulliganDeclarationKind = { type: "Regular" } | { type: "FreeReveal" };

// CR 103.5 + 103.5b: Player decision at a MulliganDecision prompt.
//   Keep            — lock in the opening hand (CR 103.5).
//   Mulligan        — shuffle hand back, redraw the starting hand size (CR 103.5).
//   UseSerumPowder  — exile every card from hand including the Powder, redraw
//                     the same number; mulligan counter unchanged (CR 103.5b
//                     + Serum Powder Oracle text). `object_id` must reference
//                     a card named "Serum Powder" in the actor's hand.
//   FreeReveal      — Dandan: reveal a qualifying hand, return it and redraw
//                     without taking a regular mulligan (CR 103.5 as modified).
export type MulliganChoice =
  | { type: "Keep" }
  | { type: "Mulligan" }
  | { type: "UseSerumPowder"; data: { object_id: ObjectId } }
  | { type: "FreeReveal" };

// ── Distribution ─────────────────────────────────────────────────────────

/**
 * CR 601.2d / CR 608.2d: when a `DistributeAmong` division is chosen. Absent on
 * the wire for the announce-time default (`AnnouncedTargets`: every announced
 * target receives at least one); `ResolutionCandidates` is an untargeted
 * division chosen while the effect is applied, among any number of `targets`.
 */
export type DistributionScope =
  | { type: "AnnouncedTargets" }
  | { type: "DamageReplacement"; data: { destination: TargetRef; rows: DamageRow[] } }
  | { type: "ResolutionCandidates"; data: { pending_effect: unknown } };

export type DistributionUnit =
  | { type: "Damage" }
  | { type: "EvenSplitDamage" }
  | { type: "Prevention" }
  | { type: "Counters"; data: string }
  | { type: "Life" };

// ── Retarget Scope ───────────────────────────────────────────────────────

export type RetargetScope =
  | { type: "Single" }
  | { type: "OneOf" }
  | { type: "All" }
  | { type: "ForcedTo"; data: TargetRef };

// CR 601.2c: one descent step from a stack entry's root ResolvedAbility
// toward a node that owns declared targets. Mirrors `ChainStep`
// (crates/engine/src/types/game_state.rs).
export type ChainStep =
  | "SubAbility"
  | "ElseAbility"
  | { CoinFlipBranch: { result: "Won" | "Lost" } };

// CR 115.7d: the address of ONE declared-target slot inside a resolved
// chain. Mirrors `RetargetSlotAddress`
// (crates/engine/src/types/game_state.rs).
export interface RetargetSlotAddress {
  path: ChainStep[];
  slot: number;
}

// ── Log Types ────────────────────────────────────────────────────────────

export const LOG_CATEGORIES = [
  "Game",
  "Turn",
  "Stack",
  "Combat",
  "Zone",
  "Life",
  "Mana",
  "State",
  "Token",
  "Trigger",
  "Special",
  "Destroy",
  "Debug",
] as const;

export type LogCategory = (typeof LOG_CATEGORIES)[number];

export type LogImportance = "Essential" | "Context" | "Detail" | "Diagnostic";
export type LogTone = "Neutral" | "Positive" | "Negative" | "Informational" | "Diagnostic";
export type LogBoundary = "None" | "Turn" | "Phase";
export type LogVisibility = "Public" | "HiddenInformation";

export interface LogPresentation {
  importance: LogImportance;
  tone: LogTone;
  boundary: LogBoundary;
  visibility: LogVisibility;
  /**
   * Action reported on this row by the engine, not a legality or outcome
   * judgment. Absence does not imply the action did not happen.
   * Cast and LandPlay: segment 0 is the acting PlayerName; segment 2 is the
   * CardName for the spell or land, even if unnamed.
   * Attack: the final segment is the sole reported recipient, preceded by the
   * attackers' CardName segments. Only a final PlayerName is an attacked seat.
   */
  kind?: { type: "Cast" } | { type: "LandPlay" } | { type: "Attack" };
}

export type LogSegment =
  | { type: "Text"; value: string }
  | { type: "CardName"; value: { name: string; object_id: ObjectId } }
  | { type: "PlayerName"; value: { name: string; player_id: PlayerId } }
  | { type: "Number"; value: number }
  | { type: "Mana"; value: string }
  | { type: "Zone"; value: Zone }
  | { type: "Keyword"; value: string };

export interface GameLogEntry {
  seq: number;
  /**
   * The game of the match the engine logged this entry in. Absent on the first
   * game's entries and on entries the client writes itself; the engine reads an
   * absent one as the first game.
   */
  game_number?: number;
  turn: number;
  phase: Phase;
  category: LogCategory;
  segments: LogSegment[];
  /** Optional only while clients may restore payloads saved before log presentation metadata. */
  presentation?: LogPresentation;
  /** Picture of the token this entry names first; absent when there is none to show. */
  token_image_ref?: TokenImageRef;
}

// ── Action Result ────────────────────────────────────────────────────────

export interface ActionResult {
  events: GameEvent[];
  waiting_for: WaitingFor;
  log_entries?: GameLogEntry[];
}

// ── Game Actions (discriminated union, tag="type", content="data") ───────

export type DebugTokenRequest =
  | {
      type: "Preset";
      data: {
        preset_id: string;
        owner: PlayerId;
        power_override?: number | null;
        toughness_override?: number | null;
        enter_with_counters?: [CounterType, number][];
      };
    }
  | {
      type: "Custom";
      data: {
        owner: PlayerId;
        characteristics: TokenCharacteristics;
        enter_with_counters?: [CounterType, number][];
      };
    };

export type DebugAction =
  | {
      type: "MoveToZone";
      data: {
        object_id: ObjectId;
        to_zone: Zone;
        library_position?: LibraryPosition;
        simulate?: boolean;
      };
    }
  | {
      type: "CreateCard";
      data: {
        card_name: string;
        owner: PlayerId;
        zone: Zone;
        attach_to?: AttachTarget;
        run_etb: boolean;
        nonlegendary: boolean;
        creation_kind: "Card" | "Token";
        count: number;
      };
    }
  | { type: "RemoveObject"; data: { object_id: ObjectId } }
  | { type: "Sacrifice"; data: { object_id: ObjectId } }
  | { type: "DrawCards"; data: { player_id: PlayerId; count: number } }
  | { type: "Mill"; data: { player_id: PlayerId; count: number } }
  | { type: "Reveal"; data: { player_id: PlayerId; count: number } }
  | { type: "ShuffleLibrary"; data: { player_id: PlayerId } }
  | { type: "Proliferate"; data: { player_id: PlayerId } }
  | { type: "SetBasePowerToughness"; data: { object_id: ObjectId; power: number | null; toughness: number | null } }
  | { type: "ModifyCounters"; data: { object_id: ObjectId; counter_type: CounterType; delta: number } }
  | { type: "SetTapped"; data: { object_id: ObjectId; tapped: boolean } }
  | { type: "SetPrepared"; data: { object_id: ObjectId; prepared: boolean } }
  | { type: "SetController"; data: { object_id: ObjectId; controller: PlayerId } }
  | { type: "SetSummoningSickness"; data: { object_id: ObjectId; sick: boolean } }
  | { type: "SetFaceState"; data: { object_id: ObjectId; face_down?: boolean; transformed?: boolean; flipped?: boolean } }
  | { type: "Attach"; data: { object_id: ObjectId; target: AttachTarget } }
  | { type: "Detach"; data: { object_id: ObjectId } }
  | { type: "GrantKeyword"; data: { object_id: ObjectId; keyword: Keyword } }
  | { type: "RemoveKeyword"; data: { object_id: ObjectId; keyword: Keyword } }
  | { type: "SetLife"; data: { player_id: PlayerId; life: number } }
  | { type: "GainLife"; data: { player_id: PlayerId; amount: number } }
  | { type: "LoseLife"; data: { player_id: PlayerId; amount: number } }
  | { type: "ModifyPlayerCounters"; data: { player_id: PlayerId; counter_kind: PlayerCounterKind; delta: number } }
  | { type: "ModifyEnergy"; data: { player_id: PlayerId; delta: number } }
  | { type: "GivePlayerCounters"; data: { player_id: PlayerId; counter_kind: PlayerCounterKind; count: number } }
  | { type: "GiveEnergy"; data: { player_id: PlayerId; count: number } }
  | { type: "AddMana"; data: { player_id: PlayerId; mana: ManaType[] } }
  | { type: "SetInfiniteMana"; data: { player_id: PlayerId; enabled: boolean } }
  | { type: "SetPhase"; data: { phase: Phase; active_player: PlayerId } }
  | { type: "RunStateBasedActions" }
  | {
      type: "CreateToken";
      data: {
        request: DebugTokenRequest;
        run_etb: boolean;
        count: number;
      };
    }
  | {
      type: "CreateTokenCopy";
      data: { source_id: ObjectId; owner: PlayerId; nonlegendary: boolean; count: number };
    };

// CR 117.3d: priority-yield preference types, mirroring the engine's
// `YieldScope` / `YieldTarget` / `PriorityYieldOp` / `PriorityYield`. The
// frontend never constructs an incarnation or card_id — it names a stack source
// and scope for `Add`, and echoes a stored `YieldTarget` verbatim for `Remove`.
export type YieldScope = "ThisObject" | "AllCopies";

export type YieldTarget =
  | {
      ThisObject: {
        source_id: ObjectId;
        // `null` for synthetic/delayed triggers that never latched an incarnation.
        incarnation: number | null;
        // Absent/`null` = source-level wildcard (legacy/coarse yields); a value
        // scopes the yield to one of a source's distinct triggers.
        trigger_description?: string | null;
      };
    }
  | { AllCopies: { card_id: CardId; trigger_description?: string | null } };

export type PriorityYieldOp =
  | { type: "Add"; data: { source_id: ObjectId; scope: YieldScope } }
  | { type: "Remove"; data: { target: YieldTarget } }
  | { type: "ClearAll" };

export interface PriorityYield {
  player: PlayerId;
  target: YieldTarget;
}

export type PrecastCopyShortcutResponse =
  | { type: "Propose"; data: { route_id: number } }
  | { type: "Decline" }
  | { type: "Accept" }
  | { type: "Shorten"; data: { breakpoint_id: number } };

export type GameAction =
  | { type: "PassPriority" }
  | { type: "BeginResolveAll"; data: { max_resolutions: number; scope: ResolveAllScope } }
  | {
      type: "RespondResolveAllConsent";
      data: { epoch: number; decision: { type: "Grant" } | { type: "Decline" } };
    }
  | { type: "RevokeResolveAllConsent"; data: { epoch: number; representative: PlayerId } }
  | { type: "ChooseMeldPair"; data: { source_id: ObjectId; partner_id: ObjectId } }
  | { type: "ChooseEntryAttackTarget"; data: { target: AttackTarget } }
  | { type: "RollPlanarDie" }
  | { type: "ChooseActivationCostBranch"; data: { index: number } }
  | { type: "PlayLand"; data: { object_id: ObjectId; card_id: CardId } }
  | { type: "CastSpell"; data: { object_id: ObjectId; card_id: CardId; targets: ObjectId[]; payment_mode?: CastPaymentMode } }
  | { type: "Foretell"; data: { object_id: ObjectId; card_id: CardId } }
  | { type: "ActivateAbility"; data: { source_id: ObjectId; ability_index: number; payment_mode?: CastPaymentMode } }
  | { type: "DeclareAttackers"; data: { attacks: [ObjectId, AttackTarget][]; bands?: ObjectId[][] } }
  | { type: "DeclareBlockers"; data: { assignments: [ObjectId, ObjectId][] } }
  | { type: "MulliganDecision"; data: { choice: MulliganChoice } }
  | { type: "ReorderHand"; data: { order: ObjectId[] } }
  | { type: "TapLandForMana"; data: { selection: ManaSourceSelection; payment_mode?: CastPaymentMode } }
  | { type: "ActivateManaSource"; data: { selection: ManaSourceSelection } }
  | { type: "BackToManaPayment" }
  | { type: "UntapLandForMana"; data: { object_id: ObjectId } }
  // CR 118.3a: pin / unpin a specific pool unit during manual mana payment.
  | { type: "SpendPoolMana"; data: { pip_id: number } }
  | { type: "UnspendPoolMana"; data: { pip_id: number } }
  | { type: "TapForConvoke"; data: { object_id: ObjectId; mana_type: ManaType } }
  | { type: "ArrangeLibraryTop"; data: { arrangements: { holder: PlayerId; top: ObjectId[]; bottom: ObjectId[] }[] } }
  | { type: "SelectCards"; data: { cards: ObjectId[] } }
  | { type: "SelectCoinFlips"; data: { keep_indices: number[] } }
  | { type: "SelectDieRolls"; data: { ignore_indices: number[] } }
  | { type: "ChooseOutsideGameCards"; data: { selections: OutsideGameSelection[] } }
  | { type: "SelectTargets"; data: { targets: TargetRef[] } }
  | { type: "ChooseTarget"; data: { target: TargetRef | null } }
  | { type: "ChoosePair"; data: { partner: ObjectId | null } }
  | { type: "ChooseReplacement"; data: { index: number } }
  | { type: "ChooseReplacementAndRemember"; data: { choice: ReplacementAutoChoice } }
  | { type: "SetReplacementAutoChoice"; data: { selector: string | null } }
  | { type: "ChooseEntryController"; data: { opponent: PlayerId } }
  | { type: "OrderTriggers"; data: { order: number[] } }
  // CR 601.2f: the caster's elected cost-reduction order — a permutation of
  // indices into the prompt's `reductions`; index 0 is applied first.
  | { type: "OrderCostReductions"; data: { order: number[]; hybrid_announcement?: ManaCostShard[] } }
  | { type: "CancelCast" }
  | { type: "Equip"; data: { equipment_id: ObjectId; target_id: ObjectId } }
  | { type: "CrewVehicle"; data: { vehicle_id: ObjectId; creature_ids: ObjectId[] } }
  | { type: "ActivateStation"; data: { spacecraft_id: ObjectId; creature_id?: ObjectId | null } }
  | { type: "SaddleMount"; data: { mount_id: ObjectId; creature_ids: ObjectId[] } }
  | { type: "Transform"; data: { object_id: ObjectId } }
  | { type: "PlayFaceDown"; data: { object_id: ObjectId; card_id: CardId } }
  | { type: "TurnFaceUp"; data: { object_id: ObjectId; x?: number | null } }
  | { type: "SubmitSideboard"; data: { main: DeckCardCount[]; sideboard: DeckCardCount[] } }
  | { type: "ChoosePlayDraw"; data: { play_first: boolean } }
  | { type: "ChooseStartingPlayer"; data: { player: PlayerId } }
  | { type: "ChooseDrawStepPlayer"; data: { player: PlayerId } }
  | { type: "ChooseOption"; data: { choice: string } }
  | { type: "SubmitBid"; data: { amount: number | null } }
  // CR 701.38b: Cast a vote for one object candidate in an object-pool vote.
  // `candidate_index` indexes `WaitingFor::VoteChoice.candidate_objects`.
  | { type: "SubmitVoteCandidate"; data: { candidate_index: number } }
  | { type: "SubmitSpellbookDraft"; data: { card: string } }
  | { type: "SubmitPilePartition"; data: { pile_a: ObjectId[] } }
  | { type: "ChoosePile"; data: { pile: PileSide } }
  | { type: "ChooseBranch"; data: { index: number } }
  | { type: "SubmitLifeRedistribution"; data: { option_index: number } }
  | { type: "ChooseDamageSource"; data: { source: ObjectId } }
  | { type: "SelectModes"; data: { indices: number[] } }
  | { type: "DecideOptionalCost"; data: { index: number } }
  | { type: "RespondToSpliceOffer"; data: { card: ObjectId | null } }
  | { type: "ChooseAdventureFace"; data: { creature: boolean } }
  | { type: "ChooseModalFace"; data: { back_face: boolean } }
  | { type: "ChooseAlternativeCast"; data: { choice: { type: "Normal" } | { type: "Alternative" } } }
  | { type: "ChooseCastingVariant"; data: { index: number } }
  | { type: "KeepAllCopyTargets" }
  | { type: "ChoosePermanentTypeSlot"; data: { slot: CoreType } }
  | { type: "CastSpellForFree"; data: { object_id: ObjectId; card_id: CardId; source_id: ObjectId; payment_mode?: CastPaymentMode } }
  | { type: "CastSpellAsMiracle"; data: { object_id: ObjectId; card_id: CardId; payment_mode?: CastPaymentMode } }
  | { type: "CastSpellAsMadness"; data: { object_id: ObjectId; card_id: CardId; payment_mode?: CastPaymentMode } }
  // CR 702.190a: Cast a spell from hand via the Sneak alternative cost during
  // the declare-blockers step, returning an unblocked attacker you control.
  // Applies to any card type; CR 702.190b enter-attacking-alongside is
  // handled engine-side for permanent spells only.
  | { type: "CastSpellAsSneak"; data: { hand_object: ObjectId; card_id: CardId; creature_to_return: ObjectId; payment_mode?: CastPaymentMode } }
  | { type: "CastSpellAsWebSlinging"; data: { hand_object: ObjectId; card_id: CardId; creature_to_return: ObjectId; payment_mode?: CastPaymentMode } }
  | { type: "ActivateNinjutsu"; data: { ninjutsu_object_id: ObjectId; creature_to_return: ObjectId } }
  | { type: "DecideOptionalEffect"; data: { accept: boolean } }
  | { type: "ChooseResolutionOptionalPaymentBranch"; data: { choice: ResolutionOptionalPaymentChoice } }
  | { type: "DecideOptionalEffectAndRemember"; data: { choice: AutoMayChoice; scope?: MayTriggerAutoChoiceScope } }
  | { type: "PayUnlessCost"; data: { pay: boolean } }
  /// Un-card (no CR entry): one host-stamped observation of a timed spoken
  /// unless-cost. The host stamps its own epoch-millisecond clock; the engine
  /// validates it against the stored window. `payment: 0` means "the instance
  /// this prompt advertises". `report: "Expiry"` says the host's clock passed
  /// the window with no saying: it can lapse the payment but never pay it.
  | {
      type: "SayPhrase";
      data: { payment: number; seq: number; at_ms: number; report?: SayPhraseReport };
    }
  // CR 118.12a: Choose a branch of a disjunctive unless-cost. The
  // discriminant is `Decline` (effect happens) or `Pay { index }` (the
  // selected sub-cost re-enters the standard unless-payment flow).
  | { type: "ChooseUnlessCostBranch"; data: { choice: UnlessCostBranch } }
  | { type: "ChooseRingBearer"; data: { target: ObjectId } }
  | { type: "ChooseLegend"; data: { keep: ObjectId } }
  | { type: "ChooseBattleProtector"; data: { protector: PlayerId } }
  | { type: "PayCombatTax"; data: { accept: boolean } }
  | { type: "ChooseUntap"; data: { object_id: ObjectId; untap: boolean } }
  | { type: "ChooseExert"; data: { exert: boolean } }
  | { type: "ChooseEnlist"; data: { target: ObjectId | null } }
  | { type: "HarmonizeTap"; data: { creature_id: ObjectId | null } }
  | { type: "ChooseSecretAgendaNames"; data: { names: string[] } }
  | { type: "DeclareCompanion"; data: { choice: CompanionDeclaration } }
  | { type: "CompanionToHand" }
  // CR 116.2c: special action — pay a continuous effect's printed termination
  // cost to end it. `group` is an engine-minted group key (see
  // `EndEffectPermission`), NOT a `TransientContinuousEffect.id`.
  | {
      type: "EndContinuousEffect";
      data: { group: number; source_name: string; cost: ManaCost };
    }
  | { type: "DiscoverChoice"; data: { choice: CastChoice } }
  | { type: "GraveyardPaidCastChoice"; data: { choice: CastChoice } }
  | { type: "CascadeChoice"; data: { choice: CastChoice } }
  | { type: "RippleChoice"; data: { choice: CastChoice } }
  | { type: "FreeCastWindowChoice"; data: { selection?: ObjectId } }
  | { type: "ChooseTopOrBottom"; data: { top: boolean } }
  // CR 702.140c + CR 731.2a: answer to MutateMergeChoice — top or bottom.
  | { type: "ChooseMutateMergeSide"; data: { side: "Top" | "Bottom" } }
  // CR 702.99a: answer to CipherEncodeChoice — a creature to encode on, or null to decline.
  | { type: "CipherEncode"; data: { creature: ObjectId | null } }
  | { type: "ChooseClashOpponent"; data: { opponent: PlayerId } }
  // CR 608.2d: answer to ChooseFromZoneOpponentChooser — which opponent will choose.
  | { type: "ChooseZoneOpponentChooser"; data: { opponent: PlayerId } }
  | { type: "ChoosePileOpponent"; data: { opponent: PlayerId } }
  | { type: "ChooseAnnouncingOpponent"; data: { opponent: PlayerId } }
  | { type: "ChooseGiftRecipient"; data: { opponent: PlayerId } }
  | { type: "ChooseAssistPlayer"; data: { player: PlayerId | null } }
  | { type: "CommitAssistPayment"; data: { generic: number } }
  | {
      type: "SetAutoPass";
      data: {
        mode: AutoPassRequest;
      };
    }
  | { type: "CancelAutoPass" }
  | { type: "SetPhaseStops"; data: { stops: PhaseStop[] } }
  // An Auto-pass pick names the expiry boundary of the board it was made on
  // (`Player.auto_pass_boundary`); the engine drops one that crossed a boundary and
  // refuses one that names none. No other mode names one.
  | { type: "SetPriorityPassingMode"; data: { mode: PriorityPassingMode; boundary?: number } }
  | { type: "SetPriorityYield"; data: { op: PriorityYieldOp } }
  | { type: "SetMayTriggerAutoChoice"; data: { op: MayTriggerAutoChoiceOp } }
  // Un-card actions (no CR entry): opt-in toggle, menu gestures, and "Gotcha!".
  | { type: "UnAction"; data: { action: UnAction } }
  // CR 603.3b: mirror engine GameAction::SetTriggerOrderTemplate (PR-7 phase-2 boundary sync).
  | { type: "SetTriggerOrderTemplate"; data: { op: TriggerOrderTemplateOp } }
  // CR 733.2a: mirror engine GameAction::SetLoopRecordingKey (Tournament loop detection).
  | { type: "SetLoopRecordingKey"; data: { key: LoopRecordingKey } }
  | { type: "AssignCombatDamage"; data: { mode: CombatDamageAssignmentMode; assignments: [ObjectId, number][]; trample_damage: number; controller_damage: number } }
  // CR 510.1d + CR 702.22k: blocker's combat-damage division among the attackers it blocks.
  | { type: "AssignBlockerDamage"; data: { assignments: [ObjectId, number][] } }
  | { type: "DistributeAmong"; data: { distribution: [TargetRef, number][] } }
  | { type: "ChooseRemoveCounterCostDistribution"; data: { distribution: CounterCostChoice[] } }
  | { type: "ChooseCounterMoveDistribution"; data: { selections: CounterMoveChoice[] } }
  | { type: "ChooseCountersToRemove"; data: { response: CounterRemovalResponse } }
  | { type: "RetargetSpell"; data: { new_targets: (TargetRef | null)[] } }
  | { type: "LearnDecision"; data: { choice: LearnOption } }
  | { type: "ChooseDungeon"; data: { dungeon: DungeonId } }
  | { type: "ChooseDungeonRoom"; data: { room_index: number } }
  | { type: "ChooseSpecializeColor"; data: { color: ManaColor } }
  | { type: "UnlockRoomDoor"; data: { object_id: ObjectId; door: RoomDoor } }
  // CR 709.5f-g: Answer to WaitingFor::ChooseRoomDoor — the chosen (op, door)
  // pair, which must be one of the prompt's `options`.
  | { type: "ChooseRoomDoor"; data: { object_id: ObjectId; op: DoorLockOp; door: RoomDoor } }
  | { type: "TapForConvoke"; data: { object_id: ObjectId; mana_type: ManaType } }
  | { type: "SelectCategoryPermanents"; data: { choices: (ObjectId | null)[] } }
  | { type: "ChooseKeptCreatures"; data: { kept: ObjectId[] } }
  | { type: "ChooseKeptPermanents"; data: { kept: ObjectId[] } }
  | { type: "ChooseX"; data: { value: number } }
  | { type: "SubmitPayAmount"; data: { amount: number } }
  | { type: "SubmitPhyrexianChoices"; data: { choices: ShardChoice[] } }
  | { type: "ChooseManaColor"; data: { choice: ManaChoice; count?: number } }
  | { type: "PayManaAbilityMana"; data: { payment: ManaType[] } }
  | { type: "CastPreparedCopy"; data: { source: ObjectId } }
  | { type: "CastParadigmCopy"; data: { source: ObjectId } }
  | { type: "PassParadigmOffer" }
  | { type: "Debug"; data: DebugAction }
  | { type: "GrantDebugPermission"; data: { player_id: PlayerId } }
  | { type: "RevokeDebugPermission"; data: { player_id: PlayerId } }
  | { type: "DeclareShortcut"; data: { count: IterationCount; template?: DecisionTemplate | null } }
  | { type: "RespondToShortcut"; data: { response: ShortcutResponse } }
  | { type: "DeclineShortcut" }
  | { type: "PrecastCopyShortcut"; data: { epoch: number; response: PrecastCopyShortcutResponse } }
  | { type: "Concede"; data: { player_id: PlayerId } };

// CR 605.3b + CR 106.1a: Shape of the prompt surfaced by WaitingFor::ChooseManaColor.
export type ManaChoicePrompt =
  | { type: "SingleColor"; data: { options: ManaType[] } }
  | { type: "Combination"; data: { options: ManaType[][] } }
  | { type: "AnyCombination"; data: { count: number; options: ManaType[] } };

// CR 605.3b: Player's answer to a ManaChoicePrompt. Shape mirrors the prompt.
export type ManaChoice =
  | { type: "SingleColor"; data: ManaType }
  | { type: "Combination"; data: ManaType[] };

// CR 107.4f + CR 601.2f: Per-shard Phyrexian payment choice.
export type ShardChoice =
  | { type: "PayMana" }
  | { type: "PayLife" };

export type PayableResource =
  | { type: "Energy" }
  // CR 107.3f + CR 118.1 + CR 118.12: `base_cost` is the UNCONCRETIZED mana
  // cost (still carrying the X shard alongside any colored/generic pips,
  // e.g. `{X}{W}{U}{B}`) — the engine concretizes X into it and pays the
  // full result, so colored requirements are never dropped (#6410).
  // CR 107.1c: `composition` says how the chosen amount becomes the cost —
  // "ConcretizeX" (above; the default when absent) or "PerUnit" (`base_cost`
  // repeated the chosen number of times). The "ManaGeneric" tag is legacy-frozen.
  | {
      type: "ManaGeneric";
      data: {
        base_cost: ManaCost;
        composition?: "ConcretizeX" | "PerUnit";
        turn_face_up?: ObjectIncarnationRef;
      };
    }
  | { type: "Counters" }
  | { type: "Speed" }
  | { type: "TapCountX" };

export type ShardOptions =
  | { type: "ManaOrLife" }
  | { type: "ManaOnly" }
  | { type: "LifeOnly" };

export interface PhyrexianShard {
  shard_index: number;
  color: ManaColor;
  options: ShardOptions;
}

export type PlanarDieFace = "Planeswalk" | "Chaos" | "Blank";

// ── Game Events (discriminated union, tag="type", content="data") ────────

/** Exact serde spellings of the engine's `PlayerActionKind` enum. */
export type PlayerActionKind =
  | "AcceptedOptionalEffect"
  | "SearchedLibrary"
  | "Scry"
  | "Surveil"
  | "CollectEvidence"
  | "ShuffledLibrary"
  | "Proliferate"
  | "Investigate"
  | "Draw"
  | "Forage"
  | "FaceDilemma";

/** CR 602.2 + CR 605.1a + CR 606.1: which kind of activated ability was activated. */
export type ActivatedAbilityKind = "Normal" | "Loyalty" | "Mana";

/** CR 104.3: why a player lost the game. */
export type LossReason =
  | "LifeTotal"
  | "DrewFromEmptyLibrary"
  | "Poison"
  | "CommanderDamage"
  | "Conceded"
  | "EffectStatedLoss"
  | "OpponentWon";

export type StackResolutionOutcome =
  | "Resolved"
  | "AllTargetsIllegal"
  | "InterveningIfFalse"
  | "NoLegalTarget"
  | "Countered";

export type GameEvent =
  | { type: "GameStarted" }
  | { type: "LibraryPileDisclosed"; data: {
      operation: "Partition" | "BottomOrder" | "GraveyardOrder" | "BottomPlacement";
      player: PlayerId;
      face_up_names: string[];
      private_cards: ObjectId[];
    } }
  | {
      type: "HiddenSearchViewed";
      data: { searcher: PlayerId; cards: LibrarySearchCardView[]; audience: PlayerId[] };
    }
  | { type: "TurnStarted"; data: { player_id: PlayerId; turn_number: number } }
  | { type: "ExtraTurnCreated"; data: { player_id: PlayerId; anchor: PlayerId } }
  | { type: "PhaseChanged"; data: { phase: Phase } }
  | { type: "PhaseChangedFor"; data: { phase: Phase; player: PlayerId } }
  | { type: "PriorityPassed"; data: { player_id: PlayerId } }
  | { type: "SpellCast"; data: { card_id: CardId; controller: PlayerId; object_id: ObjectId; cast_mana_value?: number; cast_mana_spent?: number; cast_incarnation?: number } }
  | { type: "XValueChosen"; data: { player: PlayerId; object_id: ObjectId; value: number } }
  // `kind` is the engine's activated-ability kind (CR 605.1a / 606.1); it is
  // omitted by legacy payloads, which mean "Normal". `stack_entry` identifies
  // the stack object the activation created, when there is one.
  // `departed_source_lki`, `trigger_state` and `activation_cost` are engine
  // trigger data.
  | { type: "AbilityActivated"; data: { player_id: PlayerId; source_id: ObjectId; kind?: ActivatedAbilityKind; loyalty_counters_removed?: number; stack_entry?: ObjectId } }
  | { type: "ExhaustAbilityActivated"; data: { player_id: PlayerId; source_id: ObjectId; is_mana_ability: boolean } }
  | { type: "ControllerChanged"; data: { object_id: ObjectId; old_controller: PlayerId; new_controller: PlayerId } }
  // `from` is null for an object that enters from no zone (a created token).
  | {
      type: "ZoneChanged";
      data: {
        object_id: ObjectId;
        from: Zone | null;
        to: Zone;
        record?: {
          library_pile_seat?: PlayerId;
          owner?: PlayerId;
          arrival?: { owner: PlayerId };
          entered_incarnation?: number | null;
          played_from_zone?: Zone | null;
        };
      };
    }
  // `new_total` is the settled displayed total and its projection: shared-side
  // life for a pooled seat, otherwise individual life. `player_id`/`amount`
  // remain individual. Supplied by the engine; absent on old events, which
  // retain snapshot fallback.
  // CR 120.3a: `damage_source` names the source whose damage a loss is the result of; that
  // hit's `DamageDealt` is reported after the loss. The engine may also name a lifelink gain's
  // source (CR 120.3f + CR 702.15b), on a change with `amount > 0`; an unnamed gain is one the
  // engine did not attribute. Every other named change is a loss.
  | { type: "LifeChanged"; data: { player_id: PlayerId; amount: number; position?: "Unreported" | "First" | "Later"; new_total?: ReportedLife; damage_source?: ObjectId } }
  | { type: "ManaAdded"; data: { player_id: PlayerId; mana_type: ManaType; source_id: ObjectId; tapped_for_mana?: boolean } }
  | { type: "PermanentTapped"; data: { object_id: ObjectId } }
  | { type: "PlayerLost"; data: { player_id: PlayerId; reasons: LossReason[] } }
  | { type: "MulliganStarted" }
  | { type: "CardsDrawn"; data: { player_id: PlayerId; count: number; hand_slot?: number } }
  | { type: "CardDrawn"; data: { player_id: PlayerId; object_id: ObjectId; nth_in_turn: number; nth_in_step: number } }
  | { type: "PermanentUntapped"; data: { object_id: ObjectId } }
  | { type: "LandPlayed"; data: { object_id: ObjectId; player_id: PlayerId; from_zone: Zone } }
  | { type: "StackPushed"; data: { object_id: ObjectId } }
  // CR 603.2: a triggered ability triggered (pushed, or `stack_entry: null`
  // when removed during placement). Bookkeeping for observer triggers; the
  // engine never sends `causes` on the event stream, but state carriers hold it.
  | {
      type: "AbilityTriggered";
      data: {
        stack_entry: ObjectId | null;
        source_id: ObjectId;
        controller: PlayerId;
        origin: "SourceAbility" | "Delayed";
        causes: GameEvent[];
      };
    }
  | { type: "StackResolved"; data: { object_id: ObjectId; outcome?: StackResolutionOutcome } }
  // CR 715.2: a Saga's chapter ability finished resolving. Bookkeeping the
  // engine publishes for meta-triggers (Narci, Fable Singer); non-visual, since
  // the chapter ability's own effects already animate.
  // `saga` is the engine's TriggerSourceContext for the exact Saga incarnation
  // (CR 400.7). It is deliberately left unmodelled: this event is non-visual
  // (see eventNormalizer) and the client never reads the payload, so declaring a
  // partial shape here would assert a contract nothing checks.
  | { type: "SagaChapterAbilityResolved"; data: { saga: unknown; controller: PlayerId; chapter: number; final_chapter: number } }
  | { type: "Discarded"; data: { player_id: PlayerId; object_id: ObjectId } }
  // CR 701.17a: the mill keyword action. `to` is CR 701.17c's "the zone it moved
  // to from the library" — the post-replacement destination, so a diverted mill
  // reports where the card actually landed.
  | { type: "Milled"; data: { player_id: PlayerId; object_id: ObjectId; to: Zone } }
  | { type: "EnduringStoryGained"; data: { player_id: PlayerId } }
  | { type: "DamageCleared"; data: { object_id: ObjectId } }
  | { type: "GameOver"; data: { winner: PlayerId | null } }
  | { type: "ResolutionHalted"; data: { involved: ObjectId[] } }
  | { type: "ShortcutRepetition"; data: { controller: PlayerId; repetition: number } }
  | { type: "DamageDealt"; data: { source_id: ObjectId; target: TargetRef; amount: number; is_combat: boolean; excess?: number; source_incarnation?: number; target_incarnation?: number; damage_batch_id?: number } }
  /** For display: `hits` is each source's share of `amount`, one entry per source and kind; its `ended` counts the portions this shield brought to 0 (0 = the rest is reported elsewhere). `is_combat` is whether all of it was combat damage. Each is absent when unknown, as from an older host; `is_combat` also when one event covers both kinds. */
  | { type: "DamagePrevented"; data: { source_id: ObjectId; target: TargetRef; amount: number; hits?: { source_id: ObjectId; amount: number; kind?: DamageKind; ended?: number }[]; is_combat?: boolean; damage_batch_id?: number } }
  // CR 707.10: a copy of a spell was put on the stack; it was not cast.
  | { type: "SpellCopied"; data: { card_id: CardId; controller: PlayerId; object_id: ObjectId; original_id: ObjectId } }
  | { type: "SpellCountered"; data: { object_id: ObjectId; countered_by: ObjectId } }
  | { type: "EmblemCreated"; data: { player_id: PlayerId; object_id: ObjectId } }
  | { type: "SpellCastCancelled"; data: { player_id: PlayerId; object_id: ObjectId; returned_to: Zone | null } }
  | { type: "CounterAdded"; data: { object_id: ObjectId; counter_type: string; count: number; battlefield_incarnation?: number } }
  | { type: "ObjectIntensified"; data: { object_id: ObjectId; amount: number } }
  | { type: "CounterRemoved"; data: { object_id: ObjectId; counter_type: string; count: number; battlefield_incarnation?: number } }
  | { type: "TokenCreated"; data: { object_id: ObjectId; name: string; source_id: ObjectId } }
  | { type: "CreatureDestroyed"; data: { object_id: ObjectId; source_id: ObjectId | null } }
  | { type: "PermanentSacrificed"; data: { object_id: ObjectId; player_id: PlayerId } }
  | { type: "ControllerChanged"; data: { object_id: ObjectId; old_controller: PlayerId; new_controller: PlayerId } }
  | { type: "ArmyAmassed"; data: { object_id: ObjectId; source_id: ObjectId; controller: PlayerId } }
  | { type: "EffectResolved"; data: { kind: string; source_id: ObjectId } }
  // CR 701.22a: the engine records only public scry placement counts, never
  // card identities, so presentation can show the completed outcome safely.
  | {
      type: "PlayerPerformedAction";
      data: {
        player_id: PlayerId;
        action: PlayerActionKind;
        look_count?: number;
        scry_bottom_count?: number;
        scry_top_count?: number;
      };
    }
  | { type: "AttackersDeclared"; data: { attacker_ids: ObjectId[]; defending_player: PlayerId; attacks?: [ObjectId, AttackTarget][] } }
  | { type: "BlockersDeclared"; data: { assignments: [ObjectId, ObjectId][] } }
  | { type: "BecomesTarget"; data: { target: TargetRef; source_id: ObjectId } }
  | { type: "ReplacementApplied"; data: { source_id: ObjectId; event_type: string } }
  | { type: "Transformed"; data: { object_id: ObjectId } }
  // CR 710.4: a Kamigawa flip permanent flipped to its alternative face.
  | { type: "Flipped"; data: { object_id: ObjectId } }
  // CR 701.42a: a meld pair entered the battlefield as one melded permanent.
  // `object_id` is the melded permanent; `partner_id` is the pair's other card.
  | { type: "Melded"; data: { object_id: ObjectId; partner_id: ObjectId; controller: PlayerId } }
  // CR 702.140c + CR 731.2: a mutating creature merged into the survivor.
  // `merged_id` keeps its ObjectId; `merging_id` became a component of it.
  | { type: "Mutated"; data: { merged_id: ObjectId; merging_id: ObjectId; controller: PlayerId } }
  // CR 701.3a: an Aura, Equipment or Fortification became attached.
  | { type: "Attached"; data: { attachment_id: ObjectId; target: TargetRef } }
  // CR 701.3d: it came off; a move to another host reports both.
  | { type: "Unattached"; data: { attachment_id: ObjectId; old_target: TargetRef } }
  | { type: "DayNightChanged"; data: { new_state: string; previous?: DayNight | null } }
  | { type: "TurnedFaceUp"; data: { object_id: ObjectId; incarnation?: number; zone?: Zone } }
  | { type: "TurnedFaceDown"; data: { object_id: ObjectId } }
  | { type: "CardsRevealed"; data: { player: PlayerId; card_ids?: ObjectId[]; card_names: string[] } }
  | { type: "Regenerated"; data: { object_id: ObjectId } }
  | { type: "PermanentPhasedOut"; data: { object_id: ObjectId; indirect: boolean } }
  | { type: "PermanentPhasedIn"; data: { object_id: ObjectId } }
  | {
      type: "CombatDamageDealtToPlayer";
      data: { player_id: PlayerId; source_amounts?: [ObjectId, number][]; total_damage: number };
    }
  | { type: "CreatureSuspected"; data: { object_id: ObjectId } }
  | { type: "Detained"; data: { object_id: ObjectId } }
  | { type: "CaseSolved"; data: { object_id: ObjectId } }
  | { type: "ClassLevelGained"; data: { object_id: ObjectId; level: number } }
  | { type: "RingTemptsYou"; data: { player_id: PlayerId } }
  | { type: "CompanionRevealed"; data: { player: PlayerId; card_name: string } }
  | { type: "CompanionMovedToHand"; data: { player: PlayerId; card_name: string } }
  | { type: "EnergyChanged"; data: { player: PlayerId; delta: number } }
  | { type: "PlayerCounterChanged"; data: { player: PlayerId; counter_kind: PlayerCounterKind; delta: number } }
  | { type: "SpeedChanged"; data: { player: PlayerId; old_speed: number | null; new_speed: number | null } }
  | { type: "CreatureExploited"; data: { exploiter: ObjectId; exploiter_incarnation?: number | null; sacrificed: ObjectId } }
  // An absent incarnation means unknown; zero is a real epoch. An absent kind defaults to the nonvisual layer report.
  | { type: "PowerToughnessChanged"; data: { object_id: ObjectId; incarnation?: number; kind?: "LayerReevaluation" | "BoundaryPresentation"; power: number; toughness: number; power_delta: number; toughness_delta: number } }
  | { type: "RoomEntered"; data: { player_id: PlayerId; dungeon: DungeonId; room_index: number; room_name: string } }
  | { type: "BecomesPlotted"; data: { object_id: ObjectId; player_id: PlayerId } }
  | { type: "DungeonCompleted"; data: { player_id: PlayerId; dungeon: DungeonId } }
  | { type: "InitiativeTaken"; data: { player_id: PlayerId } }
  | { type: "CardPredicateGuessMade"; data: { player_id: PlayerId; source_id: ObjectId | null; choice: string } }
  | { type: "FaceDilemmaPlaced"; data: { player_id: PlayerId } }
  | { type: "CardNamed"; data: { player_id: PlayerId; source_id: ObjectId | null; name: string } }
  | { type: "DebugActionUsed"; data: { player_id: PlayerId; description: string } }
  | { type: "DebugPermissionGranted"; data: { host: PlayerId; player_id: PlayerId } }
  | { type: "DebugPermissionRevoked"; data: { host: PlayerId; player_id: PlayerId } }
  | { type: "Planeswalked"; data: { player_id: PlayerId; from: ObjectId | null; to: ObjectId | null } }
  | { type: "ChaosEnsued"; data: { plane_id: ObjectId } }
  | { type: "PlanarDieRolled"; data: { player_id: PlayerId; face: PlanarDieFace } }
  // CR 706: a die was rolled. Animated by DiceRollOverlay. `sides`/`result` are
  // the engine's authoritative roll (1..=sides after modifiers). `result` is
  // `null` for the symbolic planar die (CR 901.9d / CR 706.7), which has no
  // numeric face value to animate.
  | { type: "DieRolled"; data: { player_id: PlayerId; sides: number; result: number | null; pre_entry_source?: ObjectId } }
  // CR 706.6: a die roll ignored by a replacement, shown so players see what
  // the lowest roll was. Display mirror only — never a rules roll: triggers,
  // results tables, aggregates, and AI must not read it. `result` is always
  // the natural value (modifiers never touch ignored rolls).
  | { type: "DieRollIgnored"; data: { player_id: PlayerId; sides: number; result: number } }
  // Eye to Eye / Mouth to Mouth: the contest between `participants` (controller first)
  // began / reached a terminal result (a decided win, a tie, or a technical cancellation).
  | { type: "PhysicalContestStarted"; data: { kind: ContestKind; participants: [PlayerId, PlayerId] } }
  | { type: "PhysicalContestResolved"; data: { kind: ContestKind; participants: [PlayerId, PlayerId]; result: ContestResult } }
  // CR 103.1: the starting-player d20 roll-off as one structured event. `rounds`
  // preserves the round boundaries (round 1 = every seat; each later round = the
  // previous round's tied-max group that rerolled); `winner` is the engine's
  // authoritative starting player. Each round's `rolls` are [playerId, result]
  // pairs in seat order. Replaces the flat per-roll DieRolled batch for the
  // contest; in-game die rolls still emit DieRolled.
  | {
      type: "StartingPlayerContest";
      data: { rounds: { rolls: [PlayerId, number][] }[]; winner: PlayerId };
    }
  // CR 705: a coin was flipped. `won` is whether the flipping player won the flip
  // (relative to that player) — there is no engine-named face; the heads/tails
  // depiction is a presentation choice.
  | { type: "CoinFlipped"; data: { player_id: PlayerId; won: boolean } }
  // Un-card gestures / speech / touch (no CR entry); mirror engine
  // GameEvent::{UnTellPerformed, PhraseSaid, GotchaSaid, ObjectTouched}.
  | { type: "UnTellPerformed"; data: { player: PlayerId; tell: UnTell } }
  | { type: "PhraseSaid"; data: { player: PlayerId; phrase: string } }
  | { type: "GotchaSaid"; data: { player: PlayerId; source: ObjectIdentityBinding; returns: ObjectIdentityBinding } }
  | { type: "ObjectTouched"; data: { player: PlayerId; object_id: ObjectId } }
  // CR 116.2c: a player took the special action of paying a continuous effect's
  // printed termination cost. `group` is the engine-minted group key;
  // `source_id` is the permanent whose resolution installed the effect.
  | {
      type: "ContinuousEffectEnded";
      data: { group: number; source_id: ObjectId; player: PlayerId };
    };

// ── Game State ───────────────────────────────────────────────────────────

/**
 * Engine-authored presentation projections — a single commander-damage
 * badge entry. Mirrors `engine::game::derived_views::CommanderDamageView`.
 */
export interface CommanderDamageView {
  victim: PlayerId;
  commander: ObjectId;
  damage: number;
}

/**
 * Presentation-only discriminant for a player-affecting continuous condition.
 * Mirrors `engine::game::derived_views::PlayerConditionKind` (serde
 * tag="type", content="data"). The FE maps each kind to an icon + i18n label
 * and never re-derives the condition from static abilities — the engine
 * aggregates the authoritative state into `DerivedViews.player_status`.
 */
export type PlayerConditionKind =
  | { type: "CantWin" }
  | { type: "CantGainLife" }
  | { type: "CantLoseLife" }
  | { type: "CantPayLifeAsCost" }
  | { type: "CantCastSpells" }
  | { type: "CantActivateAbilities" }
  | { type: "CastOnlyFromZones"; data: { allowed_zones: Zone[] } };

/**
 * One player-status row. Mirrors `engine::game::derived_views::PlayerStatusView`.
 * `source` is the imposing permanent when the engine surfaces it (stored
 * restrictions / epic locks); absent for statics-scanned life/cost conditions.
 */
export interface PlayerStatusView {
  player: PlayerId;
  kind: PlayerConditionKind;
  source?: ObjectId | null;
}

/**
 * CR 601.2g + CR 605.3a: display data for a manual mana ability's payment
 * window. Mirrors `engine::game::derived_views::ManaAbilityPaymentView`.
 */
export interface ManaAbilityPaymentView {
  source_id: ObjectId;
  cost: ManaCost;
  pinned_pool_units: number[];
}

export interface PlanechaseView {
  active_plane?: ObjectId | null;
  planar_controller?: PlayerId | null;
  planar_deck_count: number;
  current_roll_cost: ManaCost;
  can_roll: boolean;
}

export interface ArchenemyView {
  archenemy: PlayerId;
  scheme_deck_count: number;
  active_scheme_ids?: ObjectId[];
  hero_player_ids?: PlayerId[];
  /** Every recorded set-in-motion, most recent first. Snapshotted by
   *  the engine each time a scheme is set in motion, so it stays readable after
   *  a non-ongoing scheme returns face down to the scheme deck. */
  scheme_history?: SchemeHistoryEntry[];
}

/** Mirrors `engine::game::archenemy::SchemeHistoryEntry`. */
export interface SchemeHistoryEntry {
  name: string;
  printed_ref?: PrintedCardRef | null;
  printing?: CardPrinting | null;
  turn_number: number;
}

/**
 * Mirrors `engine::game::derived_views::HordeView`: engine-authored Horde
 * seat, survivor, and deployed-Boss identity. The HUD renders this directly
 * instead of selecting a Boss from command-zone objects or classifying seats.
 * `deployed_boss_ids[0]` is the representative Boss (first in command-zone
 * order); the face-down Boss pile is never listed. Omitted outside Horde games.
 */
export interface HordeView {
  horde_seat_ids?: PlayerId[];
  hero_player_ids?: PlayerId[];
  deployed_boss_ids?: ObjectId[];
  /**
   * Per-Horde-seat phased-in creature census, keyed by player id; sparse — a
   * Horde seat with no phased-in creatures has no entry, and the key is
   * omitted when no Horde seat controls one. Read it through
   * `hordeCreatureCount`. Mirrors
   * `engine::game::derived_views::HordeView::creature_counts`.
   */
  creature_counts?: Record<string, number>;
}

/** Mirrors `engine::analysis::resource::ObjectClass` (unit variants → strings). */
export type ObjectClass = "Creature" | "Planeswalker" | "Battle" | "Player" | "Other";

/** Mirrors `engine::analysis::resource::CounterClass` (unit variants → strings). */
export type CounterClass =
  | "Plus1Plus1"
  | "Minus1Minus1"
  | "Loyalty"
  | "Defense"
  | "Poison"
  | "Energy"
  | "Other";

/** Mirrors `engine::analysis::resource::TriggerKind` (unit variants → strings). */
export type TriggerKind = "Proliferate" | "Magecraft" | "Constellation" | "Landfall" | "Other";

/**
 * One unbounded-resource axis a CR 733.2a net-progress loop pumps. Mirrors
 * `engine::analysis::resource::ResourceAxis` (serde externally-tagged: unit
 * variants serialize as bare strings, data variants as a single-key object,
 * tuple variants as an array). The engine owns the display family each axis
 * groups into as well (`unbounded_families`, per seat), and no STATE surface
 * derives family, unboundedness, or attribution — each one reads that channel.
 *
 * ONE BOUNDED EXCEPTION, named because the unqualified sentence was false:
 * `LoopShortcutModal` renders the PRE-accept offer, whose prompt carries a bare
 * axis list and no family channel yet — the engine has nothing to publish until
 * a loop is actually marked unbounded. It maps those axes through the client's
 * `familyOf` mirror, which `unbounded-family-tags.json` pins tag-by-tag against
 * the engine's `derived_views::family_of`, so the mirror cannot drift from the
 * authority.
 */
export type ResourceAxis =
  // CR 106.4: one type of mana in one player's pool.
  | { Mana: [PlayerId, ManaType] }
  | { Life: PlayerId }
  | { DamageDealt: PlayerId }
  | { LibraryDelta: PlayerId }
  | { Counter: [CounterClass, ObjectClass] }
  | { Trigger: TriggerKind }
  | "TokensCreated"
  | "CardsDrawn"
  | "Casts"
  | "LandfallTriggers"
  | "CombatPhases"
  | "ExtraTurns"
  | "DeathTriggers"
  | "EtbTriggers"
  | "LtbTriggers"
  | "SacTriggers"
  // CR 704.5c / CR 704.6b: poison counters on a player (its configured threshold ⇒ that player loses).
  | { Poison: PlayerId }
  // CR 107.14: energy counters on a player.
  | { Energy: PlayerId };

/** The externally-tagged discriminant of a `ResourceAxis` (its variant name).
 *  Exhaustive over `ResourceAxis` so a new engine axis forces a TS update. */
export type ResourceAxisTag =
  | "Mana"
  | "Life"
  | "DamageDealt"
  | "LibraryDelta"
  | "Counter"
  | "Trigger"
  | "TokensCreated"
  | "CardsDrawn"
  | "Casts"
  | "LandfallTriggers"
  | "CombatPhases"
  | "ExtraTurns"
  | "DeathTriggers"
  | "EtbTriggers"
  | "LtbTriggers"
  | "SacTriggers"
  | "Poison"
  | "Energy";

/**
 * One `∞` HUD row. Mirrors `engine::game::derived_views::UnboundedResourceView`.
 * `player` is the engine-decided HUD attribution (NOT necessarily the loop
 * controller); `axis` is the engine-provided identity, and its display family
 * arrives separately on `unbounded_families`.
 */
export interface UnboundedResourceView {
  player: PlayerId;
  axis: ResourceAxis;
}

/** The display family an unbounded axis groups into. Mirrors
 *  `engine::game::derived_views::UnboundedFamily` (`rename_all = "lowercase"`), so these
 *  literals ARE the wire strings. Pinned tag-by-tag against the engine by
 *  `unbounded-family-tags.json`. */
export type UnboundedFamily =
  | "mana"
  | "life"
  | "damage"
  | "mill"
  | "counters"
  | "tokens"
  | "cards"
  | "casts"
  | "combats"
  | "turns"
  | "triggers";

/**
 * One `∞` badge, keyed per seat and per display family. Mirrors
 * `engine::game::derived_views::UnboundedFamilyView`.
 *
 * THE FE NEVER RE-DERIVES THIS.
 */
export interface UnboundedFamilyView {
  player: PlayerId;
  family: UnboundedFamily;
}

/** Mirrors `engine::game::derived_views::DisplayMagnitude`. Absent on the wire ⇒ `"Finite"`. */
export type DisplayMagnitude = "Finite" | "Unbounded";

/**
 * One renderable counter row on one object. Mirrors
 * `engine::game::derived_views::CounterRowView`.
 *
 * `counter` matches the object's `counters` map key (`CounterType`'s serde spelling — e.g.
 * `"charge"`, `"P1P1"`). `count` is the object's LIVE count and is engine-supplied because a row
 * may legitimately have no entry in that map at all: a pair the loop pumps from `0 -> 1` is
 * registered while the object still carries none, so the count is `0` and there is nothing to join
 * back to. Re-deriving it here would also be the FE inferring game state. That `count: 0` case is
 * `"Unbounded"`-only — the finite pass drops zero entries, the unbounded pass does not.
 */
export interface CounterRowView {
  counter: CounterType;
  count: number;
  magnitude?: DisplayMagnitude;
}

/**
 * Every counter row one object renders, PRE-PARTITIONED by the engine. Mirrors
 * `engine::game::derived_views::ObjectCounterDisplay`.
 *
 * CR 306.5c: `loyalty` is the loyalty TOTAL row for an object that has a loyalty characteristic
 * (loyalty IS its loyalty-counter count); everything else is a `pills` row, including a loyalty
 * counter on an object with no loyalty. Loyalty ABILITY COST badges are never unbounded (CR 606.4
 * — a cost is a number of loyalty counters to pay, not a total).
 */
export interface ObjectCounterDisplay {
  pills?: CounterRowView[];
  loyalty?: CounterRowView;
}

/** Mirrors `engine::analysis::loop_check::WinKind` (unit variants → bare strings). */
export type WinKind =
  | "LethalDamage"
  | "PoisonLoss"
  | "Decking"
  | "ImmediateWin"
  | "ExtraTurns"
  | "Advantage";

/** Mirrors `engine::analysis::resource::ResidualPermanent`. */
export interface ResidualPermanent {
  oracle_id: string;
  controller: PlayerId;
  tapped: boolean;
}

/** Mirrors `engine::analysis::resource::BoardDelta`. */
export interface BoardDelta {
  added: ResidualPermanent[];
  removed: ResidualPermanent[];
}

/** Mirrors `engine::analysis::loop_check::LoopCertificate`. */
export interface LoopCertificate {
  unbounded: ResourceAxis[];
  /** Absent when the certificate determines no outcome. */
  win_kind?: WinKind;
  /** The count whose take `win_kind` is the outcome of; absent for the loop as a whole. */
  win_kind_at?: number;
  mandatory: boolean;
  residual_board_delta: BoardDelta;
}

/**
 * Mirrors `engine::analysis::decision_template::IterationCount` (serde externally
 * tagged: unit variant → bare string, data variant → single-key object).
 */
export type IterationCount = "WithoutEnd" | { Fixed: number };

/**
 * Mirrors `engine::analysis::decision_template::ShortcutDecisionSchema`
 * (decision_template.rs). The READ-side offer the frontend renders to declare a
 * loop shortcut. `points` is EMPTY for a choice-free drain — the only reachable
 * shape today. Display-only: the modal reads these fields, never constructs them
 * (constructing pins is deferred pin-capture).
 */
export interface ShortcutDecisionSchema {
  iteration_count: IterationCount;
  points: DecisionPoint[];
  /**
   * CR 702.51a: engine-computed total of untapped creatures the controller may tap for
   * convoke across every ConvokeTaps point. Rendered directly by the modal (display-layer
   * purity) instead of re-derived from `points`. `#[serde(default)]` ⇒ 0 when absent.
   */
  convoke_tappable_count: number;
}

/** Mirrors `engine::analysis::decision_template::DecisionPoint`. */
export interface DecisionPoint {
  slot: DecisionSlot;
  kind: DecisionPointKind;
}

/**
 * Mirrors `engine::analysis::decision_template::DecisionPointKind` (serde
 * externally tagged; mixed unit/struct variants).
 */
export type DecisionPointKind =
  | { Targets: { legal_targets: TargetRef[] } }
  | { ConvokeTaps: { tappable: ObjectId[] } }
  | { Mode: { available_modes: number[] } }
  | { ManaColor: { color: ManaColor } }
  | { Order: { pos: number; positions: number } }
  | "MayChoice"
  | "UnlessBreak"
  | "CleanupDiscard";

/**
 * Mirrors `engine::analysis::decision_template::ChoicePoint` (serde unit variants ⇒ bare
 * strings on the wire). WHICH CHOICE a slot names, as distinct from which instance of it.
 */
export type ChoicePoint =
  | "AnnouncedTarget"
  | "MayGate"
  | "TriggerOrder"
  | "TapCost"
  | "ProliferateSet"
  | "ResolutionSet"
  | "ManaColor"
  | "ConvokeTaps"
  | "Mode"
  | "UnlessBreak"
  | "ReplacementOrder"
  | "AttackTarget"
  | "CleanupDiscard";

/**
 * Mirrors `engine::analysis::decision_template::DecisionSlot` (`index` is Rust `u8`).
 * Three axes: who asked (`source`), which choice (`point`), which instance of that choice
 * on that source (`index`).
 */
export interface DecisionSlot {
  source: DecisionSource;
  point: ChoicePoint;
  index: number;
}

/**
 * Mirrors `engine::analysis::decision_template::DecisionSource` (= `YieldTarget`,
 * game_state.rs; serde externally tagged). `trigger_description` is
 * `skip_serializing_if none` on the wire; `incarnation` always serializes.
 */
export type DecisionSource =
  | { ThisObject: { source_id: ObjectId; incarnation: number | null; trigger_description?: string } }
  | { AllCopies: { card_id: CardId; trigger_description?: string } };

/**
 * Opaque mirror of `engine::analysis::decision_template::DecisionTemplate`. Phase 3
 * requires `DeclareShortcut.template === null`; the frontend never introspects the
 * pin structure. The full field shape lands with the Phase-5 loop-shortcut modal.
 */
export type DecisionTemplate = Record<string, unknown>;

/**
 * Mirrors `engine::analysis::loop_check::ShortcutProposal`, less the optional fields the frontend
 * never reads. `shortened_by` is the responder whose named place is the proposal's current ending
 * point (CR 733.2b); it is `skip_serializing_if none` on the wire, so an unshortened proposal
 * serializes exactly as before. No protocol version moved for it because the count a shortening
 * names rides in `count` itself. The serde posture alone never decides that: an omitted field
 * whose absence changes what a peer drives still owes a bump.
 */
export interface ShortcutProposal {
  proposer: PlayerId;
  predicted_winner: PlayerId | null;
  count: IterationCount;
  unbounded: ResourceAxis[];
  win_kind?: WinKind;
  win_kind_at?: number;
  shortened_by?: PlayerId;
}

/**
 * Mirrors `engine::analysis::loop_check::ShortcutResponse` (serde externally tagged:
 * `Accept` → bare string; `Shorten` → single-key object).
 */
export type ShortcutResponse = "Accept" | { Shorten: { at_iteration: number } };

/** Mirrors `engine::game::derived_views::TurnOrderSlotView`. */
export interface TurnOrderSlotView {
  player: PlayerId;
  slot_index: number;
  turns_from_now: number;
  turn_number: number;
  is_viewer?: boolean;
}

/** Mirrors `engine::game::derived_views::PlayDrawPosition` (CR 103.1 + CR 103.1a). */
export type PlayDrawPosition = "OnThePlay" | "OnTheDraw";

/** Mirrors `engine::game::mulligan::MulliganPresentationKind`. */
export type MulliganPresentationKind = "London" | "TexasOpening";

/** Mirrors `engine::game::mulligan::MulliganView` (CR 103.5 / CR 103.5c). */
export interface MulliganView {
  kind: MulliganPresentationKind;
  bottom_on_keep: number;
  next_mulligan_free: boolean;
  next_hand_size: number;
}

/** CR 509.1g: engine-authored public `(blocker, attacker)` combat display pair. */
export type BlockerAssignmentPair = [ObjectId, ObjectId];

/** Debug-only card identity authorized for the viewing player's library browser. */
export interface DebugLibraryCardView {
  object_id: ObjectId;
  name: string;
  printed_ref?: PrintedRef | null;
  /** Display-only printing of the physical card (CR 203.1/206.1); absent when the owner
   *  chose none or the viewer may not see it. */
  printing?: CardPrinting | null;
}

/** Engine-classified identity for a candidate in a legend-rule choice. */
export type LegendCandidateIdentity = "Original" | "Copy" | "TokenCopy" | "Unknown";

/**
 * CR 109.1 + CR 205.2a: the narrowest category of the CR object taxonomy true
 * of EVERY object in one announcement's offered choice set. Mirrors
 * `engine::game::derived_views::TargetObjectCategory` (plain unit variants, so
 * each reaches the wire as a bare PascalCase string).
 */
export type TargetObjectCategory =
  | "Spell"
  | "Creature"
  | "Planeswalker"
  | "NonlandPermanent"
  | "Permanent"
  | "Object";

/**
 * CR 115.1: the engine's classification of the LIVE target announcement's
 * offered choice set, over the object/player axis. Mirrors
 * `engine::game::derived_views::TargetChoiceKind` (serde tag="type",
 * content="data", so the payload sits under a nested `data` key). The FE maps
 * each kind to an i18n noun and NEVER re-derives it from `objects` — that
 * inference is exactly what issue #7692 removed.
 */
export type TargetChoiceKind =
  | { type: "Players" }
  | { type: "Objects"; data: { category: TargetObjectCategory } }
  | { type: "ObjectsAndPlayers"; data: { category: TargetObjectCategory } };

export type CopyRetargetKeepLabel = "Remaining" | "CurrentAndContinue" | "Current";

export type CopyRetargetKeepAction =
  | (Extract<GameAction, { type: "ChooseTarget" }> & { data: { target: null } })
  | Extract<GameAction, { type: "KeepAllCopyTargets" }>;

/** A keep button and its exact reducer action, authored by the engine. */
export interface CopyRetargetKeepControl {
  label: CopyRetargetKeepLabel;
  action: CopyRetargetKeepAction;
}

export interface SharedPilesView {
  /** The seat whose `Player.library` stores the shared library. */
  library?: PlayerId;
  /** The seat whose `Player.graveyard` stores the shared graveyard. */
  graveyard?: PlayerId;
}

/**
 * Engine-authored projections computed at each state snapshot. Rides
 * alongside GameState through every adapter path. Frontend components
 * consume this shape directly and never compute grouping/filtering
 * themselves (CLAUDE.md: engine owns all logic). Mirrors
 * `engine::game::derived_views::DerivedViews`.
 */
/** Mirrors `engine::game::derived_views::UnlessDrawPaymentStage`. */
export type UnlessDrawPaymentStage = "Offered" | "Continuing";

/** Mirrors `engine::game::derived_views::UnlessDrawCostView`. */
export interface UnlessDrawCostView {
  cards: number;
  instructions: number;
  /** "Continuing": part of the payment is performed, so it cannot be declined. */
  stage: UnlessDrawPaymentStage;
}

/**
 * CR 724.5 + CR 805.8: one pending decision's semantic owner paired with the
 * seat authorized to submit it. Mirrors
 * `engine::game::turn_control::DecisionBinding` (serde snake_case keys).
 */
export interface DecisionBinding {
  semantic_owner: PlayerId;
  authorized_actor: PlayerId;
}

/** CR 117.4: what consecutive passes would do. Mirrors
 *  `engine::game::derived_views::PassDestination`. `Unknown`: passing is legal
 *  but a choice or cleanup settlement can intervene. */
export type PassDestination =
  | { type: "Resolve" }
  | { type: "Step"; data: Phase }
  | { type: "NextTurn" }
  | { type: "Unknown" };

/** Mirrors `engine::types::events::LifeTier`. */
export type LifeTier = "High" | "Mid" | "Low";

/** Mirrors `engine::types::events::LifeBarView`; every value is in life points. */
export interface LifeBarView {
  starting: number;
  filled: number;
  layer: number;
  layer_filled: number;
  surplus: number;
}

/** Mirrors `engine::types::events::LifeProjection`. No `bar` for an unbounded total. */
export interface LifeProjection {
  tier: LifeTier;
  bar?: LifeBarView;
}

/** Mirrors `engine::types::events::ReportedLife`. */
export interface ReportedLife {
  total: number;
  projection?: LifeProjection;
}

/** One engine-published shared reading; clients never reconstruct membership. */
export interface SharedLifeView {
  current: number;
  /**
   * The side's whole configured starting life total (`GameState::starting_life_total`).
   * A game dealt before the exact odd split can start one below it.
   */
  starting: number;
  members: PlayerId[];
}

export type TurnOwner =
  | { type: "Individual"; data: PlayerId }
  | { type: "Team"; data: PlayerId[] };

export interface TurnView {
  /** Present null means an established ownerless turn, not an absent channel. */
  owner: TurnOwner | null;
}

/** Why the viewer's own Resolve All run waits on the viewer's pass. */
export type StackRunPause = "FullControl";

/** Who left at the same moment. */
export interface GameDeparture {
  /** `turn_number` when it happened: 1 during the mulligans, `null` until the starting player
   *  is known. */
  turn: number | null;
  players: DepartedPlayer[];
}

export interface DepartedPlayer {
  player: PlayerId;
  /** Every reason that applied; never empty. */
  reasons: LossReason[];
  /** Left only because a teammate they share life with lost; `reasons` are the teammate's. */
  with_teammate: boolean;
  /** Absent while a teammate is still in: their side can still win. */
  place?: number;
  /** The life total they left with, the team's where it is shared. Absent without a life
   *  total and where a loop made it unbounded. */
  life?: number;
  /** The commander whose combat damage they lost to and who controlled it then. Absent unless
   *  it is certain which one it was, and every player could see it. */
  commander?: { name: string; controller: PlayerId };
  /** The one card that made them lose. Absent when more than one did, when it is not certain
   *  that one did alone, and when not every player could see it. */
  final_blow?: FinalBlow;
}

/** The same for all shared-life teammates who leave together. */
export interface FinalBlow {
  card: ShownCard;
  /** Who controlled it then. */
  controller: PlayerId;
  /** `LifeLoss` and `Poison` are not sent yet. */
  cause: "Damage" | "LifeLoss" | "Poison" | "CommanderDamage";
  /** What it did since the last check for a loss, not its total: for `Damage` the damage it
   *  dealt, whatever life that cost; for `CommanderDamage` only the damage to each player it
   *  reached the limit on, leaving out a teammate still below the limit. */
  amount: number;
  /** Who took that amount. Absent when several teammates did. */
  taken_by?: PlayerId;
}

/** One life total's place; tied standings share a place. */
export interface GameStanding {
  players: PlayerId[];
  place: number;
  won: boolean;
  /** When the game ended or the last of these players left. Absent as on `DepartedPlayer`,
   *  and when nobody recorded that departure. */
  life?: number;
}

export interface FinishedGame {
  game_number: number;
  /** The whole winning side; empty is a draw. */
  winners: PlayerId[];
  /** `turn_number` when the game ended, as in `GameDeparture`. */
  turn: number | null;
  departures: GameDeparture[];
  /** In display order. */
  standings: GameStanding[];
  /** Someone is out whose departure was not recorded (a save from an older version). */
  partial?: true;
  /** Each player's card with the most damage to opponents, in seat order. */
  top_cards?: TopCard[];
  /** The winning side's best card. Absent in a draw, and when none of its cards has an entry. */
  headline_card?: TopCard;
  /** Some damage of this game was not counted: a save from an older version, or an endless
   *  loop the engine ruled won. Absent from an engine that doesn't count: then nothing was
   *  counted either. */
  damage_partial?: boolean;
}

/** What every player could see of a card when it dealt damage. */
export interface ShownCard {
  name: string;
  display_source?: "Card" | "Token";
  printed_ref?: PrintedCardRef;
  printing?: CardPrinting;
  token_image_ref?: TokenImageRef;
  token_art?: TokenArtDescriptor;
}

/** The damage all cards of one name dealt to opponents of the player who controlled them. */
export interface TopCard extends ShownCard {
  player: PlayerId;
  damage: number;
}

/** The same for every viewer. */
export interface GameRecord {
  /** The game on the board: who has left it so far, in order. */
  departures: GameDeparture[];
  /** Finished games of this match, oldest first. A match forfeit or settlement adds none;
   *  `DerivedViews.shown_result` says which entry belongs to the game on the board. */
  finished: FinishedGame[];
}

export interface KeywordView {
  keyword: Keyword;
  origin: KeywordOriginView;
}

export type KeywordOriginView =
  | { kind: "printed" }
  | { kind: "granted"; source_name?: string }
  | { kind: "cloaked" }
  | { kind: "disguised" }
  | { kind: "unknown" };

export type PermanentStatusView =
  | { kind: "goaded"; players: PlayerId[] }
  | { kind: "suspected" }
  | { kind: "solved" }
  | { kind: "case" }
  | { kind: "phased_out" }
  | { kind: "ring_bearer" }
  | { kind: "cant_be_blocked"; source_name?: string }
  | { kind: "paired"; partner_name?: string }
  | { kind: "class_level"; level: number };

export interface DerivedViews {
  /** Absent until a player has left or a game of the match has ended. */
  game_record?: GameRecord;
  /** Index in `game_record.finished` of the result to show. Absent during a game, and when a
   *  match forfeit or settlement decided the match. A settlement that agrees with a match its
   *  games already completed leaves it in place. */
  shown_result?: number;
  choice_presentation?: ChoicePresentation;
  choice_source?: ChoiceSourceView;
  /** Where the viewer's next pass leads. `null` is the engine withholding it
   *  (an explicit null on the wire); absent means a writer that predates it. */
  pass_destination?: PassDestination | null;
  /** The engine's own pass, as the exact interaction submission. */
  pass_submission?: InteractionSubmission;
  /** The engine's reaction-aware Pass turn for the viewer's decision, as the
   *  exact interaction submission. `null` or absent: nothing to send. */
  pass_turn_submission?: InteractionSubmission | null;
  /** CR 117.1 + CR 117.4: the viewer's own Resolve All run waits on their
   *  explicit pass at a window they answer (absent otherwise). Visibility only:
   *  `pass_destination` says whether the pass can be sent now. */
  stack_run_pause?: StackRunPause;
  /** A shortened-shortcut refusal for the eligible viewer, or a server frame without a decision. */
  auto_pass_refusal?: "ShortenedShortcut" | "NoDecision";
  stack_library_pile_seats?: Record<ObjectId, PlayerId>;
  /** Chooser-private printed creature types, ranked by deck frequency. */
  named_choice_suggestions?: string[];
  unique_authorized_submitter?: PlayerId;
  /**
   * CR 805.5a + CR 724.5: each living seat entitled to answer the live
   * priority window that has not passed it yet — the parked representative
   * plus unpassed teammates on a shared-team window — paired with its
   * authorized actor. Absent on non-priority windows, when the owners would
   * name only the holder (always so for individual seats), and on wire
   * paths without derived views; consumers then fall back to
   * `priority_player`. Mirrors
   * `engine::game::derived_views::DerivedViews::priority_decision_bindings`.
   */
  priority_decision_bindings?: DecisionBinding[];
  /**
   * CR 805.10b + CR 724.5: each living seat entitled to submit the combined
   * attack declaration — the parked representative plus every living teammate
   * on a shared-turn window — paired with its authorized actor. Absent on
   * non-declaration windows, when the owners would name only the holder
   * (always so for individual seats), and on wire paths without derived
   * views; consumers then fall back to `WaitingFor::DeclareAttackers`'s
   * player. Mirrors
   * `engine::game::derived_views::DerivedViews::declare_attackers_decision_bindings`.
   */
  declare_attackers_decision_bindings?: DecisionBinding[];
  /** Engine-owned Scry prompt identity for this viewer, independent of opportunities. */
  scry_prompt_id?: InteractionId;
  /** Opaque engine-issued identity of this viewer's prompt, excluding display-only data. */
  waiting_for_identity?: string;
  /**
   * The engine's count of priority windows opened, the same for every viewer:
   * it advances at every applied action boundary that opens a new ordinary
   * priority window and stays through display-only actions. Absent outside an
   * ordinary priority window. Compare only for equality.
   */
  priority_window_identity?: number;
  /** Authoritative transition count; compare only for equality, including decreases. */
  state_revision?: number;
  /**
   * The viewer's own applied Un-card touch: the touched permanent incarnation
   * and the board's revision when the engine began applying the touch. It
   * equals the revision the player pressed on unless something changed the
   * board in between, and then the press is refused. Absent for every other
   * viewer and whenever the board moved past the touch. Mirrors
   * `engine::game::derived_views::OwnTouchView`.
   */
  own_touch?: { target: { object_id: ObjectId; incarnation: number }; from_revision: number };
  /** Viewer-visible object ids in each player's exile pile, keyed by PlayerId. */
  visible_exile_object_ids?: Record<string, ObjectId[]>;
  /**
   * Explicit debug-only identities for the viewing player's library. Normal
   * library objects remain hidden in `GameState.objects`; only the debug
   * browser consumes this separately authorized projection.
   */
  debug_library_cards?: DebugLibraryCardView[];
  /**
   * Mirrors `engine::game::derived_views::SharedPilesView`. Present only for a
   * format that shares a library or graveyard; a missing key means that zone is
   * per-player.
   */
  shared_piles?: SharedPilesView;
  /** CR 121.1 + CR 702.24a: the draw an open unless-payment prompt asks for —
   *  the resolved cards per printed instruction and how many instructions the
   *  payment performs. Present only for a draw-cost prompt. Mirrors
   *  `engine::game::derived_views::DerivedViews::unless_draw_cost`. */
  unless_draw_cost?: UnlessDrawCostView;
  /** Distinct viewer-safe keyword lists, with rows in engine order. */
  keyword_lists?: KeywordView[][];
  /** Battlefield keyword markers, indexed into keyword_lists. */
  keyword_markers?: Record<ObjectId, number>;
  /** Remaining keyword rows for battlefield permanents, indexed into keyword_lists. */
  preview_only_keywords?: Record<ObjectId, number>;
  /** Viewer-safe battlefield status pills, in engine order. */
  battlefield_statuses?: Record<ObjectId, PermanentStatusView[]>;
  /** CR 400.7 + CR 607.2a: cards currently exiled with each battlefield permanent, keyed by ObjectId-as-string. */
  linked_exile_ids?: Record<string, ObjectId[]>;
  /**
   * CR 509.1g: sorted public blocker-to-attacker pairs. ArrowLayer
   * renders these directly rather than deciding which combat relations are
   * visible from raw combat state. Omitted when no creature is blocking.
   */
  blocker_assignment_pairs?: BlockerAssignmentPair[];
  /**
   * CR 613.2a + CR 707.2: battlefield permanents whose copiable values are
   * currently supplied by a copy effect (Clone, Phantasmal Image, Vesuvan
   * Doppelganger). Such a permanent renders identically to what it copied, so
   * the engine classifies it here rather than leaving the client to guess.
   * Face-down permanents are excluded per CR 708.2. Absent when empty.
   */
  copied_permanents?: ObjectId[];
  /** Removable counter budgets for the current from-among cost. */
  counter_removal_cost_budgets?: CounterRemovalBudget[];
  /**
   * CR 704.5j + CR 707.2 / CR 708.2: identity for every current legend-rule
   * candidate. The choice modal renders this engine-authored map directly.
   * Keyed by ObjectId-as-string and omitted when no legend choice is pending.
   */
  legend_candidate_identities?: Record<string, LegendCandidateIdentity>;
  /**
   * CR 115.1: the engine's classification of the live target announcement, or
   * absent when no `TargetSelection`/`TriggerTargetSelection` prompt is live.
   * Optional (not nullable): the engine omits the key under
   * `skip_serializing_if = "Option::is_none"`. The FE names the offer from
   * this and never re-derives it from `objects` (issue #7692).
   */
  current_target_kind?: TargetChoiceKind;
  /** Ordered keep buttons available to the viewer at the current copy-target prompt. */
  copy_retarget_keep_controls?: CopyRetargetKeepControl[];
  /** Keyed by attacking commander's current controller (PlayerId as string). */
  commander_damage_by_attacker?: Record<string, CommanderDamageView[]>;
  /**
   * CR 309.4a-c: the named room each venturing player's marker sits on, keyed
   * by PlayerId-as-string. `dungeon_progress` carries only the room index; the
   * room's printed name and effect live in the engine's dungeon definitions,
   * so this is the FE's only legitimate channel for them. Omitted when nobody
   * is venturing. Mirrors
   * `engine::game::derived_views::DerivedViews::dungeon_rooms`.
   */
  dungeon_rooms?: Record<string, DungeonRoomView>;
  /**
   * CR 704.5c / CR 704.6b: the poison-loss rule each poisoned player is
   * measured against (scope, threshold, near-lethal), keyed by
   * PlayerId-as-string — the threshold the SBA actually uses, so the HUD never
   * hard-codes ten. Omitted when nobody is poisoned. Mirrors
   * `engine::game::derived_views::DerivedViews::poison_loss`.
   */
  poison_loss?: Record<string, PoisonLossView>;
  /**
   * Engine-authored coalesced view of the stack. Empty (and omitted from
   * the wire payload) when the stack is empty. StackDisplay consumes this
   * directly — never re-compute the grouping client-side. Mirrors
   * `engine::game::derived_views::DerivedViews::stack_display_groups`.
   */
  stack_display_groups?: StackDisplayGroup[];
  /**
   * Engine-authored display details keyed by stack entry id. Includes targets,
   * selected paid-cost facts, and public trigger context so stack UI does not
   * infer game logic from raw abilities.
   */
  stack_entry_details?: Record<string, StackEntryDisplay>;
  /** Viewer-filtered snapshots of departed spells offered in a copy-order prompt. */
  departed_copy_order_details?: Record<
    string,
    Pick<StackEntryDisplay, "source_name" | "kind_label" | "ability_description">
  >;
  /**
   * CR 701.20a: the card names each stack entry keeps revealed, keyed by stack
   * entry id. Engine-authored and deliberately unindexed (CR 401.2): a revealed
   * card that sits in a library stays a hidden object, so this is the only
   * place its name appears. Display only.
   */
  stack_revealed_cards?: Record<string, string[]>;
  public_pile_back_catalog_names?: Record<string, string>;
  arrangement_destination?: "Graveyard";
  graveyard_arrangement_names?: Record<ObjectId, string>;
  private_library_pile?: {
    faces: "FaceDownFirst";
    face_down_count: number;
    face_up_names: string[];
  };
  /**
   * CR 702.40a: public, table-wide number of copies the current Storm trigger
   * will create, or a newly cast Storm spell would create. Engine-authored;
   * spell copies do not count.
   */
  storm_count?: number;
  /**
   * CR 702.40a: prospective Storm copy counts for the viewing player's own
   * hand, keyed by hand object id. The engine owns qualification and counting.
   */
  prospective_storm_counts?: Record<string, number>;
  /**
   * Engine-authored "Auras attached to player X" projection. Players have no
   * `attachments` back-link on the GameObject side because they aren't
   * GameObjects — this map is the FE's only legitimate channel for "which
   * Auras enchant this player." Keyed by PlayerId-as-string per Rust's
   * BTreeMap<PlayerId, _> serde encoding. Empty/omitted when no Auras
   * enchant any player. Mirrors
   * `engine::game::derived_views::DerivedViews::auras_attached_to_player`.
   */
  auras_attached_to_player?: Record<string, ObjectId[]>;
  /** CR 702.188a: web-slinging alt-cost for each qualifying card in the viewing player's
   *  own hand (incl. granted). Keyed by hand ObjectId (string). Mirrors
   *  engine::game::derived_views::DerivedViews::web_slinging_costs. */
  web_slinging_costs?: Record<string, ManaCost>;
  /** CR 709.3 + CR 712.8b: for each card the viewing player may cast whose
   *  player chooses a spell face at cast time (a split card such as a Room, a
   *  spell//spell MDFC), the live cost of the OTHER face — `spellCosts` reports
   *  the live face only. Keyed by ObjectId (string). Presence is the engine's
   *  statement that the card has two payable spell faces. Mirrors
   *  `engine::game::derived_views::DerivedViews::back_face_spell_costs`. */
  back_face_spell_costs?: Record<string, ManaCost>;
  /** CR 202.3: engine-reported mana values, keyed by ObjectId (string). An
   *  object that is face down in this snapshot, or has mana value 0, has no
   *  entry. Never add up `mana_cost` instead. Mirrors
   *  `engine::game::derived_views::DerivedViews::mana_values`, which lists the
   *  engine's known gaps. */
  mana_values?: Record<string, number>;
  /**
   * CR 709.5b + CR 709.5e + CR 707.2: both halves of each battlefield Room, in
   * printed order, resolved by the engine — a permanent that is a COPY of a
   * Room reports the halves it COPIED. Keyed by battlefield ObjectId (string).
   * The unlock special action names a half and costs that half's mana cost,
   * and for a copy neither is on the recipient's own printed card. Face-down
   * permanents are absent (CR 708.2a). Mirrors
   * `engine::game::derived_views::DerivedViews::room_half_identities`.
   */
  room_half_identities?: Record<string, RoomHalvesView>;
  /** Preview text by object and live ability index. The engine supplies full text for
   *  activations missing from the image and a compact Equip label when the image
   *  matches but the object has no stored ability at that index.
   *  Only legal ActivateAbility actions create rows in the preview.
   *  Mirrors `engine::game::derived_views::DerivedViews::activation_preview_text`. */
  activation_preview_text?: Record<string, Record<string, string>>;
  /**
   * Player-affecting continuous conditions (can't gain life, can't cast, etc.)
   * the HUD renders as status icons. Engine-aggregated from static abilities +
   * stored restrictions/epic locks so the FE never re-scans statics. Empty/
   * omitted when no player is afflicted. Mirrors
   * `engine::game::derived_views::DerivedViews::player_status`.
   */
  player_status?: PlayerStatusView[];
  /**
   * CR 118.3a + CR 601.2g: during the viewing player's own manual mana payment
   * for a spell or a manual mana ability, the portion of the locked cost still
   * UNPAID by the pool units they have pinned (selected). The payment UI renders
   * this as the cost shrinks while the player picks mana; an empty/`NoCost`
   * value means their selection alone covers the whole cost. Omitted outside a
   * non-convoke spell payment or a manual mana-ability payment the viewer
   * controls. Mirrors
   * `engine::game::derived_views::DerivedViews::pending_payment_remaining`.
   */
  pending_payment_remaining?: ManaCost;
  /**
   * CR 601.2g + CR 602.2b + CR 605.3a: the viewing player's own manual payment
   * of a mana ability's mana cost — its source, the mana it costs (X announced)
   * and the pool units they've directed. Omitted outside that window. Mirrors
   * `engine::game::derived_views::DerivedViews::mana_ability_payment`.
   */
  mana_ability_payment?: ManaAbilityPaymentView;
  /**
   * CR 605.3b + CR 724.5: the recorded manual mana taps that the live prompt
   * lets the viewing player undo (`UntapLandForMana`) — including a
   * controlled player's taps when the viewer controls that player, and none
   * of the viewer's own while someone else controls them. Each passes the reducer's own
   * check, so a land whose mana was already spent is absent. The board's undo
   * affordance renders from this list alone. Omitted when empty. Mirrors
   * `engine::game::derived_views::DerivedViews::undoable_mana_taps`.
   */
  undoable_mana_taps?: ObjectId[];
  /** Engine-authored Planechase state and planar-die legality. */
  planechase?: PlanechaseView | null;
  /** Engine-authored Archenemy state. */
  archenemy?: ArchenemyView | null;
  /** Engine-authored Horde seat and deployed-Boss identity. */
  horde?: HordeView | null;
  /**
   * Engine-authored multiplayer turn-order rows. Duplicate players are
   * intentional when extra turns put the same player in multiple slots.
   */
  turn_order?: TurnOrderSlotView[];
  /** One-based projected turn position for the current viewer. */
  viewer_turn_number?: number;
  /**
   * Engine-authored side-relative play/draw position for the viewer in a
   * two-sided game; absent before the starting player is determined and in
   * multiplayer pods (use `viewer_turn_number`). Mirrors
   * `engine::game::derived_views::DerivedViews::viewer_play_draw`.
   */
  viewer_play_draw?: PlayDrawPosition;
  /**
   * CR 103.5 / CR 103.5c: Engine-resolved mulligan prompt presentation data
   * for the seated viewer. Omitted unless `waiting_for` is `MulliganDecision`
   * and the viewer is pending. Mirrors
   * `engine::game::derived_views::DerivedViews::viewer_mulligan`.
   */
  viewer_mulligan?: MulliganView;
  /**
   * CR 733.2a: `∞` HUD rows — one per (engine-attributed player, pumped axis)
   * of every unbounded-resource loop. Empty/omitted when no loop is active. The
   * engine also owns the display family, published as `unbounded_families`
   * below; the FE re-derives neither.
   * Mirrors `engine::game::derived_views::DerivedViews::unbounded_resources`.
   */
  unbounded_resources?: UnboundedResourceView[];
  /**
   * The `∞` badges — one row per `(attributed player, family)` of `unbounded_resources`. Empty/omitted whenever
   * `unbounded_resources` is. Mirrors
   * `engine::game::derived_views::DerivedViews::unbounded_families`.
   */
  unbounded_families?: UnboundedFamilyView[];
  /**
   * CR 733.2a / CR 110.1: battlefield object IDs forming an accepted object-growth
   * loop's "∞ pile" (the winning controller's tapped fodder-class members). Engine-
   * authored membership — the FE renders `∞` (not `×N`) on any battlefield group
   * whose members are all in this set, and never re-derives which objects are the pile.
   * Mirrors `engine::game::derived_views::DerivedViews::unbounded_pile`.
   */
  unbounded_pile?: ObjectId[];
  /**
   * CR 733.2a: the open loop-shortcut window's repetition ceiling. Absent when no window is
   * open, or when the engine never narrowed the bound. Render it; never re-derive it.
   * Mirrors `engine::game::derived_views::DerivedViews::bounded_loop_max_repetitions`.
   */
  bounded_loop_max_repetitions?: number;
  /**
   * CR 122.1 + CR 733.2a: the COMPLETE per-object counter-display projection, keyed by
   * ObjectId-as-string — every counter row every display surface renders, for every
   * object that has one, in ANY zone (a Skullbriar-class permanent keeps its counters in
   * the graveyard per CR 113.6b; a suspended card carries time counters in exile per
   * CR 702.62b).
   *
   * CONTRACT FOR CONSUMERS: render `pills` in the order given; never sort, never filter,
   * never read `obj.counters`; `magnitude` absent means `"Finite"`. The engine already
   * partitioned loyalty (CR 306.5c), deduplicated across seats, and ordered the rows (`∞`
   * first, then `CounterType` order).
   *
   * ZERO COUNTS ARE DROPPED IN THE FINITE PASS ONLY. `counter_display_views`' FINITE pass
   * admits through `positive_counter_entries` (CR 122.1 — a zero map entry is not a marker),
   * so no `"Finite"` row ever carries `count: 0`. The UNBOUNDED pass has NO zero filter: it
   * reads the live count for a REGISTERED pair, so an `"Unbounded"` row legitimately carries
   * `count: 0` for a pair the loop pumps `0 -> 1`. A consumer that filters on `count > 0`
   * therefore deletes real `∞` rows — which is why consumers filter nothing.
   *
   * An object with no renderable row is absent from this map; the whole field is omitted
   * when no object has one. Mirrors
   * `engine::game::derived_views::DerivedViews::counter_display`.
   */
  counter_display?: Record<string, ObjectCounterDisplay>;
  /**
   * Per-player life-readout magnitude, keyed by player id; an absent seat is `"Finite"`. Read
   * it through `lifeReadout`. Mirrors `engine::game::derived_views::DerivedViews::life_magnitude`.
   * A rising shared-life side marks every living member, since all read one pool.
   */
  life_magnitude?: Record<string, DisplayMagnitude>;
  /**
   * The starting total the engine publishes for each individual seat —
   * GameState::starting_life_total (config/roster plus the optional dealt-remainder
   * receipt; absence of the receipt means the configured deal carried no nonzero
   * remainder — a fresh even deal or a historical floor deal — so the published
   * baseline is the floor value the seats actually received). Pooled and no-life
   * seats are omitted.
   */
  starting_life?: Record<string, number>;
  shared_life?: SharedLifeView[];
  /**
   * Per-seat life tier and bar numbers (`DerivedViews::life_projections`). Shared
   * sides repeat the side's projection on each living member; seats with no life
   * total are absent.
   */
  life_projections?: Record<string, LifeProjection>;
  turn?: TurnView;
  /**
   * CR 508.1a + CR 510.1a + CR 120.3a/b: per-candidate-attacker projection of unblocked damage,
   * published only while the attack declaration prompt is open; keyed by attacker id. Display-only;
   * before replacement and prevention effects. Mirrors
   * `engine::game::derived_views::DerivedViews::unblocked_attack_previews`.
   */
  unblocked_attack_previews?: Record<string, UnblockedAttackPreview>;
  /**
   * CR 506.4c: each attacking creature's current attack target, keyed by attacker id. An attacker
   * whose relation has ended is absent: it is still attacking, but not any player, planeswalker,
   * or battle. Mirrors `engine::game::derived_views::DerivedViews::attack_targets`.
   */
  attack_targets?: Record<string, AttackTarget>;
  /**
   * The engine's lethal-first default for the open AssignCombatDamage prompt,
   * derived from live combat state. Advisory only and absent outside that prompt.
   * Mirrors `engine::game::derived_views::DerivedViews::combat_damage_suggestion`.
   */
  combat_damage_suggestion?: CombatDamageSplit;
  /** Engine-projected total for normal assignment on the open AssignCombatDamage prompt, including zero. */
  combat_damage_normal_total?: number;

  /**
   * CR 102.3 + CR 805.1: teammate membership per seat — the other seats on the
   * seat's side of the engine's team grouping, in side order. Absent entirely
   * when no seat has mates; an absent map or entry means no teammates, never a
   * crash. Mirrors `engine::game::derived_views::DerivedViews::teammates`.
   */
  teammates?: Record<number, PlayerId[]>;
  /** Engine-projected winning side, including departed teammates. Omitted before a result and on draws. */
  game_winners?: PlayerId[];
}

/** Mirrors `engine::types::game_state::CombatDamageSplit`. */
export interface CombatDamageSplit {
  assignments: [ObjectId, number][];
  trample_damage: number;
  controller_damage: number;
}

/** Mirrors `engine::game::derived_views::UnblockedAttackPreview`. */
export interface UnblockedAttackPreview {
  /** CR 510.1a + CR 702.4b: combat damage across every damage step it would assign in. */
  damage: number;
  life_loss_by_target: Record<string, number>;
}

/** Mirrors `engine::types::game_state::NextSpellModifier` (serde tag="type"). */
export type NextSpellModifier =
  | { type: "CantBeCountered" }
  | { type: "HasKeyword"; keyword: Keyword }
  | { type: "CastAsThoughFlash" }
  | { type: "WithoutPayingManaCost" };

/** CR 601.2f: a one-shot modifier applied to a player's next qualifying spell.
 *  Mirrors `engine::types::game_state::PendingNextSpellModifier`. */
export interface PendingNextSpellModifier {
  player: PlayerId;
  modifier: NextSpellModifier;
  spell_filter?: TargetFilter | null;
}

/** CR 601.2f: a one-shot mana reduction for a player's next qualifying spell.
 *  Mirrors `engine::types::game_state::PendingSpellCostReduction`. */
export interface PendingSpellCostReduction {
  player: PlayerId;
  amount: number;
  spell_filter?: TargetFilter | null;
}

/** CR 702.50a: a rest-of-game Epic effect locking its controller out of
 *  casting. Mirrors `engine::types::game_state::EpicEffect` (`spell` omitted —
 *  the FE only needs the controller + prototype for display). */
export interface EpicEffect {
  controller: PlayerId;
  prototype_id: ObjectId;
}

/** CR 732: the day/night designation, absent when neither is in effect. */
export type DayNight = "Day" | "Night";

/**
 * Mirrors engine `ExileLinkKind` (`crates/engine/src/types/game_state.rs`).
 * Unit variants serialize as bare strings; the struct variants serialize as a
 * single-key object under serde's default external tagging. The client reads
 * no kind; the union mirrors the wire so `exile_links` round-trips.
 */
export type ExileLinkKind =
  | "TrackedBySource"
  | "Cipher"
  | "Haunt"
  | { HideawayLookable: { grant: LookGrant; lookers: PlayerId[]; source_incarnation: number } }
  | "CraftMaterial"
  | "CastCost"
  | { UntilSourceLeaves: { return_zone: Zone } }
  | { UntilOpponentBecomesMonarch: { return_zone: Zone; controller: PlayerId } }
  | { ParadigmSource: { player: PlayerId } };

/** Mirrors engine `LookGrant`: whom a face-down exile look link's live rule admits. */
export type LookGrant = "SourceController" | { Player: { player: PlayerId } };

export interface GameState {
  /** CR 500.1 + CR 500.8: how many times each step has begun this turn, counting
   *  the second combat damage step (CR 510.4) and repeated cleanup steps. Mirrors
   *  engine `steps_started_this_turn`; omitted from the wire while empty. */
  steps_started_this_turn?: Partial<Record<Phase, number>>;
  turn_number: number;
  active_player: PlayerId;
  phase: Phase;
  players: Player[];
  card_back_seats?: Record<ObjectId, PlayerId>;
  priority_player: PlayerId;
  turn_decision_controller?: PlayerId | null;
  active_library_searches?: ActiveLibrarySearches;
  active_search_decision_controls?: ActiveSearchDecisionControls;
  objects: Record<string, GameObject>;
  next_object_id: number;
  battlefield: ObjectId[];
  stack: StackEntry[];
  /** The stack entry whose resolution is under way, while it waits on a
   *  choice mid-resolution; absent between resolutions. */
  resolving_stack_entry?: StackEntry;
  exile: ObjectId[];
  rng_seed: number;
  combat: CombatState | null;
  waiting_for: WaitingFor;
  has_pending_cast: boolean;
  allows_cancel_cast?: boolean;
  /**
   * CR 601.2f: The locked-in pending cast (cost, ability, object) while the
   * caster is mid-cast. Present during ManaPayment / cost-choice WaitingFor
   * states; the `cost` field is the engine-resolved total (base + Strive +
   * RaiseCost statics + commander tax - reductions). Absent when no cast is
   * in progress.
   */
  pending_cast?: PendingCast;
  lands_played_this_turn: number;
  max_lands_per_turn: number;
  priority_pass_count: number;
  /**
   * Mirrors `engine::types::game_state::GameState::unimplemented_oracle_ids`.
   * Oracle ids (fallback: object names) of cards whose abilities hit an
   * unimplemented effect at resolution this game. Diagnostics only — forwarded
   * verbatim to the `game_end` telemetry event. Distinct from the per-object
   * `unimplemented_mechanics` static parse-coverage projection. Absent when the
   * set is empty (serde `skip_serializing_if`).
   */
  unimplemented_oracle_ids?: string[];
  /**
   * Mirrors `engine::types::game_state::GameState::pending_trigger_abandons`.
   * Descriptors (source name + dead stack-entry id) of push-first triggered
   * abilities whose in-construction stack entry vanished before selection
   * completed, forcing the engine to abandon construction. Diagnostics only —
   * records recovery from an unidentified state-coherence defect (a dangling
   * push-first construction cursor) that previously panicked and poisoned the
   * WASM engine. Forwarded to the `game_end` telemetry event; an `Array` (not a
   * set) because the raw occurrence count matters. Absent when empty (serde
   * `skip_serializing_if`).
   */
  pending_trigger_abandons?: string[];
  /**
   * Engine-authored derived projections, attached by adapters from the
   * wire-format `ClientGameState.derived` sibling field. Optional because
   * some wire paths (legacy cached state, older server builds) may not
   * carry it. Consumers MUST treat absence as "no data" and MUST NOT
   * synthesize grouped values client-side — that's a CLAUDE.md violation.
   */
  derived?: DerivedViews;
  pending_replacement: unknown | null;
  layers_dirty: boolean;
  next_timestamp: number;
  /**
   * Per-object source attribution for layer-applied continuous effects,
   * rebuilt every layers pass. Maps each affected object's id to the set
   * of `EffectRef`s that contributed grants/modifications/removals to its
   * current characteristics. Display-only — game logic never reads it.
   *
   * Empty objects (no granted effects) are omitted, so most state.attribution
   * lookups for a given object id will be undefined.
   */
  attribution?: Record<string, ObjectAttribution>;
  /**
   * Runtime continuous effects from resolved spells/abilities. The frontend
   * dereferences `EffectRef::Transient` entries here to recover the
   * snapshotted `source_name` (which survives the spell's zone change to
   * the graveyard per CR 400.7) and the granted `ContinuousModification`.
   */
  transient_continuous_effects?: TransientContinuousEffect[];
  seat_order?: PlayerId[];
  format_config?: FormatConfig;
  /**
   * Players granted permission to submit `GameAction.Debug(_)` in a sandbox
   * game. Empty in non-sandbox games. The host (PlayerId(0)) is always seeded
   * into this set at game creation when the format flag is on.
   */
  debug_permitted?: PlayerId[];
  eliminated_players?: PlayerId[];
  /**
   * Seats the engine designated as the self-piloting Horde at game setup.
   * Mirrors `engine::types::game_state::GameState::horde_seats` and is omitted
   * on the wire outside Horde games. The Horde HUD uses the seat identities in
   * `derived.horde`, including when the Horde has a life total.
   */
  horde_seats?: PlayerId[];
  public_revealed_cards?: ObjectId[];
  dungeon_progress?: Record<string, { current_dungeon: DungeonId | null; current_room: number; completed: DungeonId[] }>;
  initiative?: PlayerId | null;
  monarch?: PlayerId | null;
  city_blessing?: PlayerId[];
  enduring_story?: PlayerId[];
  ring_level?: Record<string, number>;
  ring_tempt_count?: Record<string, number>;
  ring_bearer?: Record<string, ObjectId | null>;
  commander_damage?: CommanderDamageEntry[];
  exile_links?: Array<{ exiled_id: ObjectId; source_id: ObjectId; kind?: ExileLinkKind }>;
  match_config?: MatchConfig;
  match_phase?: MatchPhase;
  match_score?: MatchScore;
  /** Present only after a match forfeit or a settlement that named a winner. */
  match_forfeit_result?: MatchForfeitResult;
  game_number?: number;
  current_starting_player?: PlayerId;
  next_game_chooser?: PlayerId | null;
  deck_pools?: Array<{
    player: PlayerId;
    registered_main: DeckPoolEntry[];
    registered_sideboard: DeckPoolEntry[];
    current_main: DeckPoolEntry[];
    current_sideboard: DeckPoolEntry[];
  }>;
  outside_game_cards_brought_in?: OutsideGameCardUse[];
  sideboard_submitted?: PlayerId[];
  revealed_cards?: ObjectId[];
  /** CR 701.20e: ids the looker is privately peeking during a look-at-top
   * window (Mishra's Bauble, scry looks). Visible only to `private_look_player`. */
  private_look_ids?: ObjectId[];
  /** CR 701.20e: the player to whom `private_look_ids` is visible (the looker). */
  private_look_player?: PlayerId;
  restrictions?: GameRestriction[];
  /** CR 601.2f: pending one-shot modifiers for each player's next qualifying
   *  spell (copy, flash, can't-be-countered, free cast). Surfaced as a HUD
   *  "next spell" badge. Empty/omitted when none pending. */
  pending_next_spell_modifiers?: PendingNextSpellModifier[];
  /** CR 601.2f: pending one-shot cost reductions for each player's next
   *  qualifying spell. */
  pending_next_spell_cost_reductions?: PendingSpellCostReduction[];
  /** CR 702.50a: active rest-of-game Epic locks (controller can't cast). */
  epic_effects?: EpicEffect[];
  /** CR 732: current day/night designation, absent when neither is in effect. */
  day_night?: DayNight | null;
  command_zone?: ObjectId[];
  auto_pass?: Record<number, AutoPassMode>;
  phase_stops?: Record<number, PhaseStop[]>;
  priority_passing_modes?: Record<number, PriorityPassingMode>;
  /** Viewer-private: the mode the engine gives back when that seat's Auto-pass
   * ends. Sparse: no entry means Standard. */
  priority_passing_returns?: Record<number, PriorityPassingMode>;
  /** Legacy viewer-private AutoPass interruption restored from older saves; new stack activity never sets it. */
  priority_passing_interrupted?: PlayerId[];
  /** CR 117.3d: the viewer's standing priority-yield preferences. */
  priority_yields?: PriorityYield[];
  /** CR 603.5: the viewer's stored "don't ask again" auto-choices for optional ("may") triggers. */
  may_trigger_auto_choices?: MayTriggerAutoChoiceRecord[];
  un_actions?: UnActionState;
  /** Un-card (no CR entry): the engine-owned instance of a timed spoken
   *  unless-payment (Toy Boat). `undefined`/`null` when none is pending. */
  say_payment?: SayPhrasePayment | null;
  replacement_auto_choices?: ReplacementAutoChoiceRecord[];
  lands_tapped_for_mana?: Record<number, number[]>;
  scheduled_turn_controls?: Array<{
    target_player: PlayerId;
    controller: PlayerId;
    grant_extra_turn_after?: boolean;
  }>;
  debug_mode?: boolean;
  /** CR 733.2a: opt-in gate for the live combo-detector (default Off). Set from the
   *  match's immutable `MatchConfig` at game creation; not mutable mid-game. */
  loop_detection?: LoopDetectionMode;
  /** CR 733.2a: the seats holding their loop-recording key under Tournament, each with
   *  the turns its window covers; the engine shows each viewer only its own entry.
   *  Omitted when empty. */
  loop_keys_held?: Record<number, PhaseStopScope>;
  /** CR 101.4 + CR 101.4b: engine-projected APNAP scoped-unless poll state.
   *  Public sacrifice selections keep their chosen object ids; discard card
   *  identities are redacted by the engine for non-owning viewers. */
  pending_player_scope_unless_punishment?: PendingPlayerScopeUnlessPunishmentView | null;
}

export interface PendingPlayerScopeUnlessPunishmentView {
  declining_players: PlayerId[];
  payments: Array<{
    player: PlayerId;
    action: "Sacrifice" | "Discard";
    objects: Array<{ object_id: ObjectId; incarnation: number }>;
  }>;
}

/**
 * Engine-private data carried only by a trusted local persistence snapshot.
 * The frontend treats the envelope as opaque: it may forward it back to the
 * engine, but every rendered or wire-facing view uses `state` alone.
 */
export interface TrustedGameStateEnvelope {
  state: GameState;
  precast_shortcut_runtime?: unknown;
}

/** A legacy raw save or the trusted envelope emitted by the engine worker. */
export type PersistedGameState = GameState | TrustedGameStateEnvelope;

/** "admission" asks whether the engine takes a save from outside and holds no
 * game afterwards. As on main, the import replaces a local game; a hosted one
 * refuses it. */
export type GameRestoreSource = "external" | "admission";

/** Keep admission and its successful cleanup in the same queued engine operation. */
export function restoreGameStateInline(
  source: GameRestoreSource | undefined,
  restore: () => void,
  importExternal: () => void,
  clear: () => void,
): void {
  if (source === "admission" || source === "external") {
    importExternal();
    if (source === "admission") clear();
  } else {
    restore();
  }
}

export interface LocalGamePosition {
  installation: string;
  position: string;
  scope: string | null;
  resumable: boolean;
  gameNumber: number;
  turnNumber: number;
}

export interface LocalCheckpoint {
  state: PersistedGameState;
  scope: string;
}

export type LocalCapture<T> =
  | { kind: "captured"; context: LocalGamePosition } & T
  | { kind: "stale" };

export type LocalCaptureWire = LocalCapture<{ json: string }>;
export type LocalCaptureResult = LocalCapture<{ state: PersistedGameState; json?: string }>;

export function decodeTrustedCheckpoint(json: string): TrustedGameStateEnvelope {
  const saved = JSON.parse(json) as TrustedGameStateEnvelope | null;
  if (!saved?.state || !saved.state.waiting_for) {
    throw new Error("Local engine returned an invalid trusted checkpoint");
  }
  return saved;
}

export type LocalPersistenceResult<T> =
  | { kind: "captured"; captured: T }
  | { kind: "skipped" }
  | { kind: "failed"; message: string };

interface ClientGameStateEnvelope {
  state: GameState;
  derived?: GameState["derived"];
}

/**
 * Flatten the WASM ClientGameState envelope for consumers of GameState.
 * Older builds can return a plain GameState, which passes through unchanged.
 * See crates/engine/src/game/derived_views.rs.
 */
export function unwrapClientGameState(raw: unknown): GameState {
  if (raw != null && typeof raw === "object" && "state" in raw) {
    const wrapped = raw as ClientGameStateEnvelope;
    return { ...wrapped.state, derived: wrapped.derived ?? wrapped.state.derived };
  }
  return raw as GameState;
}

export type LocalSnapshotPair = Pick<EngineSnapshot, "legalResult" | "localPosition"> & {
  state: GameState | ClientGameStateEnvelope;
};

/** One physical mutation of the browser-local engine. */
export type LocalMutationCommand =
  | { kind: "action"; actor: PlayerId; action: GameAction }
  | { kind: "proposal"; proposal: AiActionProposal }
  | { kind: "interaction"; actor: PlayerId; submission: InteractionSubmission }
  | { kind: "contest"; nowMs: number; aiPlayers: PlayerId[]; awayPlayers: PlayerId[]; clicks: ContestClickInput[] };

export interface LocalMutationRequest {
  command: LocalMutationCommand;
  installation: string;
  expectedPosition?: string;
  captureBefore: boolean;
}

type LocalMutationOutcome = AiProposalSubmission | { status: "contest"; result: ContestDriveResult };

export type LocalMutationReceipt<S, C> =
  | { kind: "notApplied"; disposition: "stale" | "lost"; before: LocalGamePosition | null }
  | {
    kind: "completed";
    before: LocalGamePosition;
    after: LocalGamePosition | null;
    outcome: LocalMutationOutcome;
    checkpoint?: C;
    pair?: { kind: "read"; snapshot: S } | { kind: "failed"; message: string };
  };

export type LocalMutationWire = LocalMutationReceipt<LocalSnapshotPair, LocalCaptureWire>;
export type LocalMutationResult = LocalMutationReceipt<EngineSnapshot, LocalCheckpoint>;

export interface LocalMutationAdmission {
  admit: LocalInstallAdmission;
  posted(): void;
  settled(receipt: LocalMutationResult): void;
  failed(mayHaveApplied: boolean): void;
}

interface LocalMutationEngine {
  position(): LocalGamePosition | null;
  capture(position: string): LocalCaptureWire;
  snapshot(position: LocalGamePosition): LocalSnapshotPair;
  action(actor: PlayerId, action: GameAction): unknown;
  interaction(actor: PlayerId, submission: InteractionSubmission): unknown;
  proposal(proposal: AiActionProposal): AiProposalSubmission;
  contest(command: Extract<LocalMutationCommand, { kind: "contest" }>): unknown;
}

function mutationMessage(error: unknown): string {
  return error instanceof Error ? error.message : String(error);
}

function submittedLocalAction(outcome: unknown): AiProposalSubmission {
  if (typeof outcome === "string") throw new Error(outcome);
  if (!isActionOutcome(outcome)) throw new Error("Engine did not return an action outcome");
  return outcome.status === "applied"
    ? { status: "applied", result: appliedSubmitResult(outcome) }
    : { status: "rejected", rejection: outcome.rejection };
}

/** Pair an actual before/result/after on the same engine queue turn. */
export function runLocalMutationInline(
  request: LocalMutationRequest,
  engine: LocalMutationEngine,
): LocalMutationWire {
  let before: LocalGamePosition | null;
  try {
    before = engine.position();
  } catch (error) {
    if (!isStateLostMessage(mutationMessage(error))) throw error;
    return { kind: "notApplied", disposition: "lost", before: null };
  }
  if (!before || before.installation !== request.installation
    || (request.expectedPosition !== undefined && before.position !== request.expectedPosition)) {
    return { kind: "notApplied", disposition: "stale", before };
  }

  let checkpoint: LocalCaptureWire | undefined;
  if (request.captureBefore && before.scope) {
    try {
      const capture = engine.capture(before.position);
      if (capture.kind === "captured" && capture.context.position === before.position
        && capture.context.scope === before.scope
        && persistedGameStateView(JSON.parse(capture.json) as PersistedGameState).stack.length === 0) {
        checkpoint = capture;
      }
    } catch (error) {
      if (error instanceof WebAssembly.RuntimeError) throw error;
    }
  }

  const command = request.command;
  let outcome: LocalMutationOutcome;
  switch (command.kind) {
    case "action":
      outcome = submittedLocalAction(engine.action(command.actor, command.action));
      break;
    case "interaction":
      outcome = submittedLocalAction(engine.interaction(command.actor, command.submission));
      break;
    case "proposal":
      outcome = engine.proposal(command.proposal);
      break;
    case "contest": {
      const result = engine.contest(command);
      if (typeof result === "string") throw new Error(result);
      outcome = { status: "contest", result: result as ContestDriveResult };
      break;
    }
  }

  let after: LocalGamePosition | null = null;
  let afterError: string | undefined;
  try {
    after = engine.position();
  } catch (error) {
    afterError = mutationMessage(error);
  }
  const needsPair = outcome.status === "applied"
    || (outcome.status === "contest" && (outcome.result.step === "Updated" || outcome.result.step === "Settled"));
  let pair: Extract<LocalMutationWire, { kind: "completed" }>["pair"];
  if (needsPair) {
    try {
      if (!after) throw new Error(afterError ?? "Local engine did not publish its resulting position");
      pair = { kind: "read", snapshot: engine.snapshot(after) };
    } catch (error) {
      pair = { kind: "failed", message: mutationMessage(error) };
    }
  }
  return {
    kind: "completed", before, after, outcome, pair,
    checkpoint: outcome.status === "applied" ? checkpoint : undefined,
  };
}

export interface LocalResumeResult<S, C> {
  snapshot: S;
  presentation: RestoredStackAutomationPresentation;
  eligible: number[];
  persistence: LocalPersistenceResult<C>;
  positionUnchanged?: boolean;
}

export type LocalResumeWireResult = LocalResumeResult<LocalSnapshotPair, LocalCaptureWire>;
export interface LocalRecoveryIntent {
  installation: string;
}

export interface LocalResumePreferences {
  priorityPassingMode: StandingPriorityMode;
  phaseStops: readonly PhaseStop[];
}

export type LocalResumeWireReply = LocalResumeWireResult
  | { kind: "current"; snapshot: LocalSnapshotPair }
  | { kind: "superseded" }
  | { kind: "failed" };

export type LocalResumeInstall =
  | { kind: "installed"; result: LocalResumeResult<EngineSnapshot, PersistedGameState> }
  | { kind: "current"; snapshot: EngineSnapshot }
  | { kind: "superseded" }
  | { kind: "failed" };

/** The physical result for one resume, independent of permission to publish it. */
export type LocalResumeExecution =
  | { kind: "unposted" | "occupied" | "unknown" }
  | { kind: "installed"; clearIfCurrent: () => Promise<boolean> };

export interface LocalResumeObserver {
  admitted(): void;
  settled(execution: LocalResumeExecution): void;
}

/** Check and clear the local installation within the caller's serialized backend turn. */
export function clearLocalInstallationInline(
  expectedInstallation: string,
  position: () => LocalGamePosition | null,
  clear: () => void,
): boolean {
  if (!expectedInstallation) return false;
  try {
    if (position()?.installation !== expectedInstallation) return false;
  } catch (error) {
    if (isStateLostMessage(mutationMessage(error))) return false;
    throw error;
  }
  clear();
  return true;
}

function installLocalResumePreferences(
  snapshot: LocalSnapshotPair,
  viewerId: PlayerId,
  preferences: LocalResumePreferences,
  submit: LocalMutationEngine["action"],
): boolean {
  if (!snapshot.localPosition) throw new Error("Local engine did not publish its restored position");
  const installed = unwrapClientGameState(snapshot.state);
  const mode = installed.priority_passing_modes?.[viewerId] ?? "Standard";
  const stops = installed.phase_stops?.[viewerId] ?? [];
  // A live Auto-pass the save holds stays: the preference is only the base mode
  // it gives way to, and an installed Auto-pass is never replaced on resume.
  const modeMatches = mode === "AutoPass" || mode === preferences.priorityPassingMode;
  const stopsMatch = stops.length === preferences.phaseStops.length
    && stops.every(({ phase, scope }, index) =>
      phase === preferences.phaseStops[index].phase && scope === preferences.phaseStops[index].scope);
  if (modeMatches && stopsMatch) return true;

  const apply = (action: GameAction) => {
    const outcome = submittedLocalAction(submit(viewerId, action));
    if (outcome.status === "rejected") {
      console.warn("[preferences] could not install gameplay preferences before resuming", outcome.rejection);
    }
  };
  if (!modeMatches) apply({ type: "SetPriorityPassingMode", data: { mode: preferences.priorityPassingMode } });
  if (!stopsMatch) apply({ type: "SetPhaseStops", data: { stops: [...preferences.phaseStops] } });
  return false;
}

/**
 * Run a queued local resume without yielding between install, readback and capture.
 *
 * A resume that fails must leave no ownerless game in the engine: one would
 * block a P2P host that shares the worker until reload. A `restore()` that
 * returned has installed the game, so any later throw clears it. A refused
 * `restore()` installs nothing, but without `recovery` this is a new
 * installation that has already retired any older local game, so that one is
 * cleared too. `clear` must leave a hosted game alone.
 */
export function resumeLocalGameInline(
  restore: () => void,
  resume: () => RestoredStackAutomationPresentation,
  snapshotAfterResume: (position?: LocalGamePosition) => LocalSnapshotPair,
  eligibleCheckpoints: () => number[],
  capture: (expectedPosition: string) => LocalCaptureWire,
  clear: () => void,
  recovery?: {
    intent: LocalRecoveryIntent;
    hasTrustedState: boolean;
    position: () => LocalGamePosition | null;
  },
  gameplay?: {
    viewerId: PlayerId;
    preferences: LocalResumePreferences;
    action: LocalMutationEngine["action"];
  },
): LocalResumeWireReply {
  if (recovery) {
    let live;
    try {
      live = recovery.position();
    } catch (error) {
      if (!isStateLostMessage(mutationMessage(error))) throw error;
    }
    if (live === null || (live && live.installation !== recovery.intent.installation)) {
      return { kind: "superseded" };
    }
    if (live) return { kind: "current", snapshot: snapshotAfterResume(live) };
    if (!recovery.hasTrustedState) return { kind: "failed" };
  }
  const discard = () => {
    try {
      clear();
    } catch {
      // The failure being reported owns the throw; a failed clear must not mask it.
    }
  };
  try {
    restore();
  } catch (error) {
    if (!recovery) discard();
    throw error;
  }
  try {
    const restored = recovery?.position();
    const preferencesUnchanged = !gameplay || installLocalResumePreferences(
      snapshotAfterResume(restored ?? undefined), gameplay.viewerId, gameplay.preferences, gameplay.action,
    );
    const presentation = resume();
    const after = recovery?.position();
    const snapshot = snapshotAfterResume(after ?? undefined);
    const position = snapshot.localPosition;
    if (!position) throw new Error("Local engine did not publish its installed position");
    const eligible = eligibleCheckpoints();
    const positionUnchanged = recovery
      ? preferencesUnchanged && !!restored && !!after
        && restored.installation === after.installation && restored.position === after.position
      : undefined;
    if (!position.resumable) return { snapshot, presentation, eligible, positionUnchanged, persistence: { kind: "skipped" } };
    try {
      const captured = capture(position.position);
      if (captured.kind !== "captured") throw new Error("Installed save capture has no matching position");
      return { snapshot, presentation, eligible, positionUnchanged, persistence: { kind: "captured", captured } };
    } catch (error) {
      const message = error instanceof Error ? error.message : String(error);
      if (isStateLostMessage(message) || error instanceof WebAssembly.RuntimeError) throw error;
      return {
        snapshot, presentation, eligible, positionUnchanged,
        persistence: { kind: "failed", message },
      };
    }
  } catch (error) {
    discard();
    throw error;
  }
}

export class LocalInstallationSuperseded extends Error {}

export type LocalInstallAdmission = () => boolean;


/** Extract the public game state without exposing trusted runtime internals. */
export function persistedGameStateView(state: PersistedGameState): GameState {
  return "state" in state ? state.state : state;
}

export type TurnBoundary = "EndOfCurrentTurn" | "MyNextTurnStart";

/** Mirrors the engine's `FirstPass` (wire key `first_pass`, omitted when
 *  `Unconditional`). `UnlessResponse` is the request's own intent: the engine
 *  keeps it for the request's lifetime, whatever the seat's mode becomes. */
export type FirstPass = "Unconditional" | "UnlessResponse";

/** Mirrors the engine's per-window stack-resolution policy. A missing policy
 * on UntilStackEmpty is the legacy committed behavior. */
export type StackResolutionPolicy =
  | "Committed"
  | "RecheckNoMeaningfulPriorityAction";

export type AutoPassMode =
  | {
      type: "UntilStackEmpty";
      initial_stack_len: number;
      policy?: StackResolutionPolicy;
    }
  | { type: "UntilTurnBoundary"; until: TurnBoundary };

/** What `SetAutoPass` asks for; the engine stores it as an `AutoPassMode`. */
export type AutoPassRequest =
  | { type: "UntilStackEmpty" }
  | { type: "UntilTurnBoundary"; until: TurnBoundary; first_pass?: FirstPass };

/**
 * CR 733.2a: user-controllable opt-in gate for the live combo (infinite-loop)
 * detector. `Off` (default) restores pre-detector behavior; `Interactive` enables it;
 * `Tournament` records play only while a seat holds its loop-recording key.
 * Mirrors `engine::types::game_state::LoopDetectionMode`.
 */
export type LoopDetectionMode =
  | { type: "Off" }
  | { type: "Interactive" }
  | { type: "Tournament" };

/** Mirrors `engine::types::game_state::LoopRecordingKey`. */
export type LoopRecordingKey = { Held: { scope: PhaseStopScope } } | "Released";

// ── Source attribution (CR 613 layers) ───────────────────────────────────

/**
 * One CR 613 layer of the continuous-effect pipeline.
 *
 * Mirrors `engine::types::layers::Layer`. Serialized as the variant name
 * string by serde, so this is a plain TypeScript string union — match
 * directly with `"Ability"`, `"ModifyPT"`, etc.
 */
export type AttributionLayer =
  | "Copy"
  | "Control"
  | "Text"
  | "Type"
  | "Color"
  | "Ability"
  | "CharDef"
  | "SetPT"
  | "ModifyPT"
  | "SwitchPT"
  | "CounterPT";

/**
 * Reference to a single `ContinuousModification` that contributed to an
 * object's characteristics. Resolves either to a static ability on a
 * tracked-zone permanent or to a runtime transient effect from a resolved
 * spell/ability.
 *
 * The frontend dereferences a `Static` ref via
 *   state.objects[source].static_definitions[def_index].modifications[mod_index]
 * and a `Transient` ref via
 *   state.transient_continuous_effects.find(t => t.id === id).modifications[mod_index]
 */
export type EffectRef =
  | { type: "Transient"; data: { id: number; mod_index: number } }
  | {
      type: "Static";
      data: { source: ObjectId; def_index: number; mod_index: number };
    };

/**
 * Per-object record of which continuous effects contributed grants /
 * modifications / removals to that object during the last layers pass.
 *
 * Entries within a single layer bucket are in CR 613.7 timestamp order
 * (the engine applies effects timestamp-sorted before recording them).
 */
export interface ObjectAttribution {
  by_layer?: Partial<Record<AttributionLayer, EffectRef[]>>;
}

export interface TransientContinuousEffect {
  id: number;
  source_id: ObjectId;
  controller: PlayerId;
  timestamp: number;
  /** Snapshotted at the originating spell/ability's resolution time. */
  source_name: string;
  /** `ContinuousModification` payloads — opaque to the display layer; the
   *  FE only inspects the discriminant + a small subset of fields. */
  modifications: ContinuousModification[];
  /** CR 116.2c: engine-provided standing permission to end this effect by
   *  paying a cost, as a special action. Absent when the effect has no printed
   *  termination permission. Display-only: the FE interpolates `cost` into a
   *  label and echoes `group` back in the action — it never derives either. */
  end_permission?: EndEffectPermission;
}

/**
 * CR 116.2c: mirrors `engine::types::game_state::EndEffectPermission`.
 * `group` names every transient effect one resolution installed.
 */
export interface EndEffectPermission {
  group: number;
  cost: ManaCost;
}

/**
 * Minimal display-layer shape for the engine's `ContinuousModification`
 * enum. Internally tagged (`#[serde(tag = "type")]`) so variant fields
 * flatten alongside the discriminant. Only the variants the FE currently
 * renders attribution for are typed; everything else falls through the
 * catch-all. Mirrors `engine::types::ability::ContinuousModification`.
 */
export type ContinuousModification =
  | { type: "AddKeyword"; keyword: Keyword }
  | { type: "RemoveKeyword"; keyword: Keyword }
  | { type: "AddPower"; value: number }
  | { type: "AddToughness"; value: number }
  | { type: string; [key: string]: unknown };

// ── Adapter Interface ────────────────────────────────────────────────────

/**
 * Error type for adapter operations. Wraps WASM/transport errors
 * with structured metadata for error handling in the UI layer.
 */
export type ActionRejectionCode =
  | "invalid_action"
  | "wrong_player"
  | "not_your_priority"
  | "action_not_allowed"
  | "interaction_unavailable"
  | "interaction_not_authorized"
  | "stale_interaction"
  | "stale_action"
  | "invalid_interaction_response"
  | "interaction_payload_too_large"
  | "interaction_constraint_unsatisfied"
  | "interaction_cancel_only"
  | "interaction_reducer_rejected"
  | "unsupported_interaction_response"
  | "resolve_all_not_ready"
  | "debug_permission_denied";

export type ActionRejectionDisposition =
  | "invalid"
  | "unauthorized"
  | "unavailable"
  | "stale"
  | "unsupported";

/** Engine-owned, viewer-filtered explanation of an action not applied. */
export interface ActionRejection {
  code: ActionRejectionCode;
  disposition: ActionRejectionDisposition;
  message: string;
  related_object_ids: ObjectId[];
}

const ACTION_REJECTION_DISPOSITIONS: Record<
  ActionRejectionCode,
  ActionRejectionDisposition
> = {
  invalid_action: "invalid",
  wrong_player: "unauthorized",
  not_your_priority: "unavailable",
  action_not_allowed: "unavailable",
  interaction_unavailable: "unavailable",
  interaction_not_authorized: "unauthorized",
  stale_interaction: "stale",
  stale_action: "stale",
  invalid_interaction_response: "invalid",
  interaction_payload_too_large: "invalid",
  interaction_constraint_unsatisfied: "invalid",
  interaction_cancel_only: "unavailable",
  interaction_reducer_rejected: "invalid",
  unsupported_interaction_response: "unsupported",
  resolve_all_not_ready: "unavailable",
  debug_permission_denied: "unauthorized",
};

/** Validates the complete viewer-safe rejection DTO at an untyped boundary. */
export function isActionRejection(value: unknown): value is ActionRejection {
  if (value == null || typeof value !== "object" || Array.isArray(value)) return false;
  const record = value as Record<string, unknown>;
  const keys = Object.keys(record);
  if (keys.length !== 4 || !keys.every((key) => (
    key === "code"
    || key === "disposition"
    || key === "message"
    || key === "related_object_ids"
  ))) return false;
  if (typeof record.code !== "string" || !(record.code in ACTION_REJECTION_DISPOSITIONS)) {
    return false;
  }
  const code = record.code as ActionRejectionCode;
  return record.disposition === ACTION_REJECTION_DISPOSITIONS[code]
    && typeof record.message === "string"
    && Array.isArray(record.related_object_ids)
    && record.related_object_ids.every((id) => (
      typeof id === "number" && Number.isSafeInteger(id) && id >= 0
    ));
}

/** Why a takeback vote ended (the engine's `TakebackResolution`). */
export type TakebackResolution = "approved" | "declined" | "cancelled" | "withdrawn";

const TAKEBACK_RESOLUTIONS: readonly TakebackResolution[] = [
  "approved",
  "declined",
  "cancelled",
  "withdrawn",
];

/** How a takeback vote ended and which seat ended it (`null` when auto-approved). */
export interface TakebackNotice {
  resolution: TakebackResolution;
  resolvedBy: PlayerId | null;
}

function isTakebackNotice(value: unknown): value is TakebackNotice {
  if (value == null || typeof value !== "object" || Array.isArray(value)) return false;
  const record = value as Record<string, unknown>;
  const keys = Object.keys(record);
  return keys.length === 2
    && TAKEBACK_RESOLUTIONS.includes(record.resolution as TakebackResolution)
    && (record.resolvedBy === null || (
      typeof record.resolvedBy === "number"
      && Number.isSafeInteger(record.resolvedBy)
      && record.resolvedBy >= 0
    ));
}

/** An open takeback vote: who asked, and the seats asked to approve. */
export interface TakebackVote {
  requester: PlayerId;
  voters: PlayerId[];
}

/** engine-wasm's reply to a takeback request, response or cancel. */
export type TakebackReply =
  | ({ status: "requested" } & TakebackVote)
  | { status: "recorded" }
  | ({ status: "resolved" } & TakebackNotice)
  | { status: "rejected"; reason: string };

export type ActionOutcome<T> =
  | { status: "applied"; result: T; takeback?: TakebackNotice; is_saying?: boolean }
  | { status: "rejected"; rejection: ActionRejection };

/** Validates the exact tagged WASM outcome shape before its result is trusted. */
export function isActionOutcome(value: unknown): value is ActionOutcome<unknown> {
  if (value == null || typeof value !== "object" || Array.isArray(value)) return false;
  const record = value as Record<string, unknown>;
  const keys = Object.keys(record);
  if (record.status === "applied") {
    if (!keys.includes("status") || !keys.includes("result")) return false;
    if (keys.length === 2) return true;
    if (keys.length === 3) {
      return (keys.includes("takeback") && isTakebackNotice(record.takeback))
        || (keys.includes("is_saying") && typeof record.is_saying === "boolean");
    }
    return keys.length === 4
      && keys.includes("takeback")
      && isTakebackNotice(record.takeback)
      && keys.includes("is_saying")
      && typeof record.is_saying === "boolean";
  }
  return record.status === "rejected"
    && keys.length === 2
    && keys.includes("status")
    && keys.includes("rejection")
    && isActionRejection(record.rejection);
}

export class AdapterError extends Error {
  readonly code: string;
  readonly recoverable: boolean;
  /**
   * Optional Rust panic message captured by `take_last_panic_message` after
   * a WASM trap. Only set when `code === ENGINE_PANIC`. Carrying the panic
   * here (rather than only via the message) lets the modal render the full
   * diagnostic without the recovery layer needing to thread it back.
   */
  readonly panic?: string;
  /** Present only when the engine returned a typed action rejection. */
  readonly rejection?: ActionRejection;

  constructor(
    code: string,
    message: string,
    recoverable: boolean,
    panic?: string,
    rejection?: ActionRejection,
  ) {
    super(message);
    this.name = "AdapterError";
    this.code = code;
    this.recoverable = recoverable;
    this.panic = panic;
    this.rejection = rejection;
  }
}

/**
 * A browser's module map retains failed dynamic imports for the document
 * lifetime. Retrying this requires a page reload, unlike WASM initialization
 * and card-data loading failures.
 */
export class EngineModuleReloadRequiredError extends Error {
  readonly cause: unknown;

  constructor(cause: unknown) {
    super("The engine module failed to load; reload the page to retry.");
    this.name = "EngineModuleReloadRequiredError";
    this.cause = cause;
  }
}

/** Error codes for AdapterError */
export const AdapterErrorCode = {
  NOT_INITIALIZED: "NOT_INITIALIZED",
  /**
   * The engine had a game, then lost it. Distinct from NOT_INITIALIZED
   * (never had one). Triggered by the Rust sentinel `NOT_INITIALIZED: ...`
   * prefix — indicates the thread-local `GAME_STATE` is `None` mid-session
   * (worker restart, PWA update desync). Recoverable via
   * `adapter.restoreState(lastKnownGoodState)` only when no panic preceded
   * the loss; if a panic did precede it, classify as ENGINE_PANIC instead
   * because retrying the same input will re-panic.
   */
  STATE_LOST: "STATE_LOST",
  /**
   * The engine panicked. State loss followed (the take/set thread-local
   * pattern can't return state on a WASM trap), but unlike STATE_LOST this
   * is NOT a transient situation — the same action against the same state
   * will panic again. The adapter pulls `take_last_panic_message()` from
   * the worker before classifying so the modal can show the real cause and
   * offer a pre-filled bug report.
   */
  ENGINE_PANIC: "ENGINE_PANIC",
  /**
   * A gameplay round-trip to the engine Web Worker never returned within the
   * timeout window (see `ENGINE_REQUEST_TIMEOUT_MS` in engine-worker-client).
   * Without this, a wedged worker call hangs forever and leaves the dispatch
   * mutex held, silently dropping every subsequent click. This code is kept for
   * legacy adapter failures; current worker watchdogs surface `notifyEngineSlow`
   * and keep the pending request alive so a late worker reply can complete the
   * original dispatch.
   */
  ENGINE_UNRESPONSIVE: "ENGINE_UNRESPONSIVE",
  UNSUPPORTED: "UNSUPPORTED",
  WASM_ERROR: "WASM_ERROR",
  INVALID_ACTION: "INVALID_ACTION",
  DECK_REJECTED: "DECK_REJECTED",
  /** Engine rejected game init because one or more decks are not bracket 5 at a cEDH table. */
  BRACKET_VIOLATION: "BRACKET_VIOLATION",
  /**
   * Engine refused game init because another session already owns it. On a
   * memory-constrained device the P2P host shares the tab's single engine
   * worker with local play, so the engine refuses in both directions — a
   * hosted game starting on top of a live local game, and a local game
   * starting on top of a hosted one. Not recoverable by retry: the user has to
   * finish or leave the other game first.
   */
  ENGINE_OCCUPIED: "ENGINE_OCCUPIED",
  /**
   * The engine refused to restore a save because an earlier version of the game
   * wrote it and this one cannot continue it. The save itself is intact: keep
   * it and its checkpoints, and show the player the engine's message.
   */
  RESTORE_INCOMPATIBLE: "RESTORE_INCOMPATIBLE",
  /**
   * The engine's actor-authorization guards (`check_actor_authorization` /
   * priority checks, CR 117 priority / CR 500 turn structure) rejected the
   * action because the submitting seat is no longer the authorized submitter
   * (`EngineError::WrongPlayer`) or no longer holds priority
   * (`EngineError::NotYourPriority`). Both are the same benign race — a click
   * lands in the same tick that priority/turn shifts — not a bug: the engine
   * correctly refused a stale action. Dispatch treats it as a no-op rather
   * than surfacing it as a crash.
   */
  /**
   * The engine refused the submitted action. Long used as a bare string literal
   * by the remote adapters; registered here so `actionRejectionError` — and any
   * future caller — can reference it type-safely. Same wire value, so existing
   * string comparisons are unaffected.
   */
  ACTION_REJECTED: "ACTION_REJECTED",
  /** The submission was definitely not sent. */
  ACTION_NOT_SENT: "ACTION_NOT_SENT",
  /** The submission may have reached the authority, but no reply confirmed its outcome. */
  ACTION_OUTCOME_UNKNOWN: "ACTION_OUTCOME_UNKNOWN",
  STALE_ACTION: "STALE_ACTION",
  /** The server refused one request; the connection stays open. */
  REQUEST_FAILED: "REQUEST_FAILED",
} as const;

/** Which frame a `StateWithheld` replaced; a withheld `GameStarted` carries the recipient's seat. */
export type WithheldFrame =
  | { type: "GameStarted"; data: { your_player: PlayerId } }
  | { type: "StateUpdate" };

/** The server applied a state it could not send (`StateWithheld`). */
export interface StateWithheldNotice {
  revision: number;
  reason: string;
}

/**
 * Detect the Rust-side sentinel used by `with_state`/`with_state_mut` in
 * `engine-wasm/src/lib.rs` when `GAME_STATE` is `None`. Match against the
 * exact prefix — never the full message, which may evolve.
 */
export function isStateLostMessage(message: string): boolean {
  return message.startsWith("NOT_INITIALIZED:");
}

/**
 * Legacy transport-only detection for the one pre-structured ReorderHand
 * rejection that can be safely dropped. All structured rejections use the
 * engine-provided disposition instead.
 */
export function isStaleRejectionMessage(message: string): boolean {
  return isStaleReorderMessage(message);
}

/**
 * Build the `AdapterError` for an engine action rejection, classified the same
 * way regardless of which transport delivered it.
 *
 * The rejection reason originates in the ENGINE, so its classification cannot
 * depend on whether the verdict arrived from a local WASM call, a WebSocket
 * server, or a P2P host. Routing every rejection path through here is what lets
 * `dispatchAction` suppress the benign stale race (issue #5913) for remote
 * players too, instead of only for the local-WASM seat.
 *
 * Stale rejections are NOT recoverable-by-retry: the action is void and the
 * caller should drop it, not re-submit. Every other rejection stays a
 * recoverable `ACTION_REJECTED` so existing retry/surface behavior is unchanged.
 */
export function actionRejectionError(rejection: ActionRejection): AdapterError;
export function actionRejectionError(reason: string): AdapterError;
export function actionRejectionError(rejection: ActionRejection | string): AdapterError {
  if (typeof rejection === "string") {
    return isStaleRejectionMessage(rejection)
      ? new AdapterError(AdapterErrorCode.STALE_ACTION, rejection, false)
      : new AdapterError(AdapterErrorCode.ACTION_REJECTED, rejection, true);
  }
  return rejection.disposition === "stale"
    ? new AdapterError(AdapterErrorCode.STALE_ACTION, rejection.message, false, undefined, rejection)
    : new AdapterError(AdapterErrorCode.ACTION_REJECTED, rejection.message, true, undefined, rejection);
}

/**
 * Detect the engine's rejection of a `ReorderHand` whose order no longer names
 * the current hand. `apply_action` formats
 * `EngineError::InvalidAction("ReorderHand: expected {n} ids, got {m}")` as
 * `Engine error: ReorderHand: expected ...` and returns it BEFORE mutating any
 * player state, so — exactly like the actor-authorization rejections above —
 * nothing changed and there is nothing to recover.
 *
 * This is the benign client/engine desync behind issue #5913: a drag computes
 * its order against the hand as displayed, but a draw or discard can land in
 * the engine while the client store still holds the pre-animation snapshot
 * (`dispatch.ts` commits only AFTER the animation window). The client cannot
 * predict that divergence — the store it would check against is the stale one —
 * so the honest place to absorb it is here, on the engine's own verdict.
 *
 * Hand order carries no game-rules meaning (CR 402.3), so a dropped reorder
 * costs the player nothing beyond re-dragging.
 *
 * Covers both legacy string shapes because a hand can go stale two ways in the
 * same window:
 *   - the count changed (a draw or a discard alone) — "expected {n} ids, got
 *     {m}", a prefix match since the message embeds the counts;
 *   - the count held but the ids moved (a discard AND a draw) — "order is not a
 *     permutation of the current hand", matched exactly.
 *
 * Deliberately NOT covered: "ReorderHand: actor ... is not a valid player
 * index". That one means the caller submitted a nonsense seat, which is a real
 * bug and must keep surfacing.
 */
export function isStaleReorderMessage(message: string): boolean {
  return (
    message.startsWith("Engine error: ReorderHand: expected ") ||
    message === "Engine error: ReorderHand: order is not a permutation of the current hand"
  );
}

/**
 * Transport-agnostic interface for communicating with the game engine.
 * Phase 1: WasmAdapter (direct WASM calls)
 * Tauri desktop uses the same WasmAdapter path as browser local gameplay.
 */
export interface SubmitResult {
  events: GameEvent[];
  log_entries?: GameLogEntry[];
  /** Present when the action ended a takeback vote (a browser-hosted concession). */
  takeback?: TakebackNotice;
  /** Whether this submission was a spoken payment (SayPhrase). */
  is_saying?: boolean;
  /**
   * `withheld`: the command was applied, but this client was handed no board for
   * it (the state frame was too large to send, or a dropped older view answered
   * it before a delivered board covered it). `no-op`: the command was
   * acknowledged without a board for it (an accepted no-op, or a stale
   * correlated completion the host answers with `action_noop`). Either way the events
   * are empty and the adapter's snapshot is the one from before the command, so
   * a caller must not take it as the board this command produced.
   * `advanced`: the command was answered, but a newer board than its own is
   * the one a caller reads (an AI follow-up the same host ran before returning,
   * or a later frame that also acknowledged it), not the board this command produced.
   */
  delivery?: "withheld" | "no-op" | "advanced";
  /**
   * The reply is a stale correlated completion: its events belong to a board
   * older than the one this client already shows, so presenting them (dice, a
   * scry notice) would play an old effect over the newer board. Distinct from
   * `advanced`, which a valid host result followed by an AI follow-up also carries.
   */
  stale?: true;
}

/** The `SubmitResult` of an applied `submit_action` outcome. */
export function appliedSubmitResult(
  outcome: { status: "applied"; result: unknown; takeback?: TakebackNotice; is_saying?: boolean },
): SubmitResult {
  const actionResult = outcome.result as { events?: GameEvent[]; log_entries?: GameLogEntry[] };
  return {
    events: actionResult.events ?? [],
    log_entries: actionResult.log_entries ?? [],
    ...(outcome.takeback ? { takeback: outcome.takeback } : {}),
    ...(outcome.is_saying !== undefined ? { is_saying: outcome.is_saying } : {}),
  };
}

/** Bundles legal actions with the engine's auto-pass recommendation. */
/**
 * Engine-owned non-fatal diagnostic (an engine-level progress wedge, not a
 * rules outcome): an owed decision has no legal action for any authorized
 * submitter, i.e. a wedged game. Display-only — the frontend surfaces it as a
 * toast so a hung game informs the user.
 */
export interface StuckDecisionDiagnostic {
  waitingForKind: string;
  stuckPlayers: number[];
}

/** Engine-authored object-action identity shared with interaction surfaces. */
export type ObjectAction = GameAction & { interactionActionId?: InteractionActionId };

/** Engine-authored CR 116.2c action shape, including display name and cost. */
export type EndContinuousEffectOffer = Extract<
  GameAction,
  { type: "EndContinuousEffect" }
>;

export interface LegalActionsResult {
  actions: GameAction[];
  autoPassRecommended: boolean;
  /** Ordered pay-to-end offers projected by the engine for direct rendering. */
  endContinuousEffectOffers?: EndContinuousEffectOffer[];
  /** Exact engine-authored actions for the deterministic mana-payment shortcut. */
  manaPaymentShortcutActions?: GameAction[];
  /** Effective mana costs for castable spells, keyed by object_id string. */
  spellCosts?: Record<string, ManaCost>;
  /**
   * Engine-grouped per-object actions keyed by `GameAction::source_object()`.
   * May include mana actions omitted from flat `actions`; frontend uses this
   * for "what can I do with this card?" lookups instead of inferring action
   * availability from objects.
   */
  legalActionsByObject?: Record<string, ObjectAction[]>;
  /**
   * CR 118.3: per-object read-out of activated abilities the ACTING player is
   * not being offered solely because they can't pay the cost right now, keyed by
   * object_id string. Empty for any viewer without action authority. Display
   * only — these entries are deliberately NOT dispatchable.
   */
  activationBlockReasons?: Record<string, AbilityBlockEntry[]>;
  /** Engine progress-wedge diagnostic: present only when the current decision is wedged. */
  stuckDiagnostic?: StuckDecisionDiagnostic;
  /** Engine-authored, viewer-scoped interaction opportunities for this snapshot. */
  viewerInteraction?: ViewerInteraction;
}

/**
 * Combined filtered-state + viewer-scoped legal-actions snapshot returned by
 * the engine in one WASM round-trip. Used by the P2P host broadcast loop to
 * collapse `getFilteredState(pid) + getLegalActionsForViewer(pid)` into a
 * single call. Fields deliberately mirror `LegalActionsResult`'s field names
 * so the existing `legalActionsToWire` helper accepts a `ViewerSnapshot`
 * directly via structural typing.
 */
export interface ViewerSnapshot {
  state: GameState;
  actions: GameAction[];
  autoPassRecommended: boolean;
  endContinuousEffectOffers?: EndContinuousEffectOffer[];
  manaPaymentShortcutActions?: GameAction[];
  spellCosts?: Record<string, ManaCost>;
  legalActionsByObject?: Record<string, ObjectAction[]>;
  /** CR 118.3: mirrored from `LegalActionsResult` — see the doc there. */
  activationBlockReasons?: Record<string, AbilityBlockEntry[]>;
  /**
   * Engine progress-wedge diagnostic, mirrored from `LegalActionsResult` for
   * shape parity. Currently inert on this path: the store's `stuckDiagnostic`
   * slice is fed exclusively via `legalResultState` (the `LegalActionsResult`
   * path), and the P2P broadcast wire format (`LegalActionsWire`) does not
   * carry this field, so the snapshot copy is a deliberate parity placeholder.
   */
  stuckDiagnostic?: StuckDecisionDiagnostic;
  viewerInteraction?: ViewerInteraction;
}

/**
 * ViewerSnapshot paired with the engine-filtered events from the same
 * transition. The legacy state-only snapshot remains unchanged.
 */
export interface ViewerTransitionSnapshot extends ViewerSnapshot {
  events: GameEvent[];
}

/**
 * Engine-authored display summary for the one explicit automation run that
 * follows loading a persisted game. The state in `RestoredGameStateResult` is
 * authoritative; this bounded tail only explains that one transition.
 */
export interface RestoredStackAutomationPresentation {
  outcome: "noop" | "progressed" | "zeroResolutionRepair";
  automatedResolutionCount: number;
  omittedEventCount: number;
  logEntries: GameLogEntry[];
}

/**
 * A `GameState` and the `LegalActionsResult` derived from that exact engine
 * version, captured with no interleaving window between them.
 *
 * The two halves MUST be produced together (one worker round-trip, or one
 * inbound wire message) and travel together thereafter. Fetching them as two
 * separate adapter calls lets an engine advance land between them, producing a
 * pair like `waiting_for = Priority` + `[DecideOptionalEffect]` legal actions —
 * the UI then renders affordances the engine rejects, and the game softlocks.
 */
export interface EngineSnapshot {
  localPosition?: LocalGamePosition;
  state: GameState;
  legalResult: LegalActionsResult;
  /**
   * Globally monotonic ordering stamp. Larger = derived from a newer engine
   * version. Compared only within one store (never across clients); the store's
   * commit authority drops pairs stamped older than the last one it committed.
   */
  seq: number;
}

/** A post-resume engine pair and its engine-authored automation presentation. */
export interface RestoredGameStateResult {
  snapshot: EngineSnapshot;
  presentation: RestoredStackAutomationPresentation;
}

/**
 * Monotonic counter behind `EngineSnapshot.seq`, shared by EVERY adapter
 * instance in the tab.
 *
 * Module-global (not per-adapter) on purpose: adapters are recreated per match
 * (a Bo3 draft builds a fresh `P2PHostAdapter`/`P2PGuestAdapter`/`WasmAdapter`
 * per game), while `dispatch.ts`'s queue and in-flight animation are module-level
 * and outlive an adapter teardown. With per-adapter counters restarting at 1, a
 * leftover game-1 commit could carry a *higher* stamp than game-2's fresh reads
 * and latch the store's gate above every subsequent commit — a permanent
 * softlock. One global counter stamps a leftover game-1 commit *below* anything
 * fetched after the new match installs, so the gate drops it, which is exactly
 * the desired behavior. No epoch or reset machinery is needed.
 */
let snapshotSeq = 0;

/** Consume the next globally monotonic snapshot stamp. */
export function nextSnapshotSeq(): number {
  snapshotSeq += 1;
  return snapshotSeq;
}

/**
 * Legal actions for a transport adapter with no cached engine snapshot yet —
 * before the first state-bearing message arrives, and after dispose. Shared by
 * every snapshot-caching adapter (P2P guest, ws, server-draft) so the empty
 * shape is defined once.
 */
export const EMPTY_LEGAL_ACTIONS: LegalActionsResult = {
  actions: [],
  autoPassRecommended: false,
  endContinuousEffectOffers: [],
  manaPaymentShortcutActions: [],
};

/** An exact action from the engine-owned finite domain for one AI decision. */
export interface AiActionProposal {
  token: string;
  semanticOwner: PlayerId;
  actor: PlayerId;
  action: GameAction;
}

/** Local-only explanation bound to an opaque AI proposal token. */
export interface AiDecisionDiagnosticReceipt {
  semanticOwner: PlayerId;
  authorizedActor: PlayerId;
  selectedAction: GameAction;
  status: "ranked" | "direct";
  selectionExplanation: string;
  samplingTemperature: number | null;
  candidates: AiDecisionDiagnosticCandidate[];
}

export interface AiDecisionDiagnosticCandidate {
  action: GameAction;
  objectName: string | null;
  details: { label: string; value: string }[];
  rank: number | null;
  isTopRanked: boolean;
  isSelected: boolean;
  score: number | null;
  weight: number | null;
  probability: number | null;
}

export interface AiDecisionDiagnosticsCapability {
  setAiDecisionDiagnosticsEnabled(enabled: boolean): void;
  subscribeAiDecisionDiagnostics(listener: (receipt: AiDecisionDiagnosticReceipt) => void): () => void;
}

export function supportsAiDecisionDiagnostics(
  adapter: EngineAdapter | null,
): adapter is EngineAdapter & AiDecisionDiagnosticsCapability {
  return adapter != null
    && "setAiDecisionDiagnosticsEnabled" in adapter
    && "subscribeAiDecisionDiagnostics" in adapter;
}

/**
 * Local-engine transports that can ask the engine to disclose every hand in the
 * local seat's projection ("Show AI Hand"). The engine decides whether
 * the seat is entitled to it; the client never reconstructs hidden cards.
 */
export interface DebugHandRevealCapability {
  setDebugHandReveal(enabled: boolean): Promise<void>;
}

export function supportsDebugHandReveal(
  adapter: EngineAdapter | null,
): adapter is EngineAdapter & DebugHandRevealCapability {
  return adapter != null && "setDebugHandReveal" in adapter;
}

/** Result of the engine-owned game-scoped AI worker card-data build. */
export type AiCardSubsetResult =
  | { kind: "full" }
  | { kind: "subset"; json: string; count: number };

/**
 * Engine outcome for one LLM-driven decision.
 *
 * `proposal: null` with an `error` is the normal recoverable case — a missing
 * key, a rate limit, a reply the engine could not bind to a legal option, or a
 * decision that moved on while the request was in flight. Every one of them
 * means "use the heuristic AI for this decision".
 */
export interface AiLlmProposalResult {
  proposal: AiActionProposal | null;
  /** The model's own one-line justification, for local diagnostics only. */
  reasoning?: string | null;
  error?: string;
  /**
   * The engine's typed refusal (`phase_llm::LlmError`), when it carries one.
   * `threadUnavailable` means the provider would not continue the seat's
   * message thread: the engine has dropped it, and the same decision may be
   * asked once more as a fresh request.
   */
  errorKind?: { kind: string };
  /**
   * Provider-reported token usage (`phase_llm::wire::TokenUsage`), present on
   * success and refusal alike. Diagnostic only.
   */
  usage?: {
    inputTokens?: number | null;
    outputTokens?: number | null;
    cachedInputTokens?: number | null;
    cacheCreationInputTokens?: number | null;
  } | null;
}

/** Engine-built HTTP call for one LLM request. Executed verbatim. */
export interface LlmHttpRequestSpec {
  url: string;
  method: string;
  headers: { name: string; value: string }[];
  body: string;
}

/** Engine output for one LLM decision request, or an engine-authored refusal. */
export interface LlmDecisionRequestResult {
  proposal?: AiActionProposal;
  reasoning?: string;
  fingerprint?: string;
  optionCount?: number;
  /**
   * Characters of prompt the request carries: system and user for a full
   * request, the one update message for a message-thread continue.
   */
  promptChars?: number;
  request?: LlmHttpRequestSpec;
  /**
   * The message-thread turn this request is, or `null` for a self-contained
   * request. Handed back with the reply, so the engine records the reply
   * against the request that produced it and no other.
   */
  threadTurn?: number | null;
  error?: string;
  /** The engine's typed refusal (`phase_llm::LlmError`), when it carries one. */
  errorKind?: { kind: string };
}

/**
 * Both platform clocks, read together, to time a seat's message thread by
 * (`phase_llm::ClockReading`). A thread expires five idle minutes after its
 * last request, in real time, and neither clock measures that alone:
 * `Date.now()` counts a sleep, but a clock correction can step it, and
 * `performance.now()` never steps, but can stop while the machine sleeps. The
 * engine counts an idle time only where the two agree on it.
 */
export interface LlmClockReading {
  /** `Date.now()`. */
  wallMs: number;
  /** `performance.now()`. */
  monotonicMs: number;
}

/** Result of submitting an opaque AI proposal to its issuing authority. */
export type AiProposalSubmission =
  | { status: "applied"; result: SubmitResult }
  | { status: "stale"; reason: string }
  | { status: "rejected"; rejection: ActionRejection };

/**
 * What an undo did to the engine's game. The engine will not rewind a game that
 * has ended (CR 104.1). It reads the game it would replace in the same
 * operation that replaces it, and a refusal changes nothing.
 */
export type UndoOutcome = { status: "restored" } | { status: "gameEnded" };

export interface EngineAdapter {
  initialize(): Promise<void>;
  initializeGame(
    deckData?: unknown,
    formatConfig?: FormatConfig,
    playerCount?: number,
    matchConfig?: MatchConfig,
    firstPlayer?: number,
    admit?: LocalInstallAdmission,
  ): Promise<SubmitResult> | SubmitResult;
  /**
   * Submit a game action on behalf of `actor`. The engine enforces that
   * `actor === authorized_submitter(state)` (with the `Concede` exception),
   * so a mismatched actor is rejected by the engine. Callers must pass the
   * locally-authenticated PlayerId — never a value copied out of the
   * action payload or the UI state.
   */
  submitAction(action: GameAction, actor: PlayerId): Promise<SubmitResult>;
  /**
   * Submit one click in the running Eye to Eye / Mouth to Mouth contest for the
   * local seat. Fire-and-forget: the host stamps the instant and decides the
   * winner, so a click carries only the contest's identity and a per-contest
   * sequence number (duplicate and reorder protection). Returns whether the
   * transport took the click; `false` means this client hosts the contest itself and
   * must stamp the click for `driveContest`. Transports that cannot host a contest
   * omit it.
   */
  submitContestClick?(contest: number, seq: number): boolean;
  /**
   * Local engines only (single-player WASM, P2P host): there is no server to host
   * the running contest, so the client drives it. `nowMs` and each click's `at_ms`
   * are the client's own monotonic clock; `aiPlayers` are the seats the engine
   * should click for, and `awayPlayers` the seats currently disconnected (the
   * engine pauses the contest for them and forfeits them past its reconnect grace).
   * Server transports omit this — the server drives.
   */
  driveContest?(
    nowMs: number,
    aiPlayers: PlayerId[],
    clicks: ContestClickInput[],
    awayPlayers?: PlayerId[],
  ): Promise<ContestDriveResult>;
  /** Submit an opaque response from the engine's current interaction projection. */
  submitInteraction?(submission: InteractionSubmission, actor: PlayerId, atMs?: number): Promise<SubmitResult>;
  /**
   * Read-only preview of the exact automatic `CastSpell` action currently
   * offered by the engine. Unsupported transports omit this capability.
   */
  previewManaPayment?(action: GameAction, actor: PlayerId): Promise<ObjectId[]>;
  /**
   * Read-only preview of an interaction response the engine has not committed.
   * Unsupported transports omit this capability.
   */
  previewInteraction?(
    request: InteractionPreviewRequest,
    actor: PlayerId,
  ): Promise<InteractionPreview>;
  getState(): Promise<GameState>;
  getLegalActions(): Promise<LegalActionsResult>;
  /**
   * Fetch the state and its legal actions as one atomic, seq-stamped pair.
   *
   * This is the ONLY correct way to read the engine pair for a store commit —
   * `getState()` followed by `getLegalActions()` can straddle an engine advance
   * and yield a mismatched pair. Those two methods remain for callers that
   * genuinely need one half in isolation.
   */
  getSnapshot(): Promise<EngineSnapshot>;
  /**
   * Explicitly resume automation carried by a persisted state after a normal
   * restore. Undo and developer restores deliberately do not call this.
   */
  resumeRestoredGameState?(): Promise<RestoredGameStateResult | null>;
  /** Returns an opaque, exact member of the current engine-issued decision domain. */
  getAiActionProposal?(difficulty: string, playerId: number): Promise<AiActionProposal | null> | AiActionProposal | null;
  /**
   * Returns an engine-issued tactical proposal without optional deep search.
   * Used only to recover an AI seat whose normal proposal repeatedly failed.
   */
  getAiTacticalActionProposal?(difficulty: string, playerId: number): Promise<AiActionProposal | null> | AiActionProposal | null;
  /** Returns a proposal for the loop-recording key one of `seats` (AI seats) is due to report. */
  getAiLoopKeyProposal?(seats: readonly number[]): Promise<AiActionProposal | null>;
  /** Applies a proposal only if its authority token and exact action remain current. */
  submitAiActionProposal?(proposal: AiActionProposal): Promise<AiProposalSubmission> | AiProposalSubmission;
  /**
   * Builds the engine-authored LLM request for this seat's current decision.
   *
   * Optional capability: an adapter that omits it simply has no LLM seats, and
   * the AI controller uses the heuristic path. `historyJson` is the
   * engine-authored game log the caller has accumulated, handed back for
   * rendering. `settingsRevision` numbers the seat's own provider settings: the
   * controller advances it at every change the player makes to them, and the
   * engine keeps a seat's message thread only under the revision it was
   * opened under. `clock` is both clocks as the request is built; the request
   * goes out no earlier, and a message thread's idle expiry runs from its last
   * request.
   */
  buildLlmDecisionRequest?(
    difficulty: string,
    playerId: number,
    endpointJson: string,
    historyJson: string,
    settingsRevision: number,
    clock: LlmClockReading,
  ): Promise<LlmDecisionRequestResult | null>;
  /**
   * Binds an LLM response to an engine-issued proposal, or reports why it could
   * not. `threadTurn` is the built request's `threadTurn`. `clock` is both
   * clocks as the reply arrived: the engine judges a message thread the reply
   * reports lost by how long it had idled by then.
   */
  getAiActionProposalFromLlmResponse?(
    playerId: number,
    fingerprint: string,
    threadTurn: number | null,
    provider: string,
    status: number,
    responseBody: string,
    clock: LlmClockReading,
  ): Promise<AiLlmProposalResult | null>;
  /** The engine-owned LLM provider/model catalog for the settings UI. */
  llmProviderCatalog?(): Promise<unknown>;
  /** External imports validate user-provided saves. */
  restoreState(state: PersistedGameState, source?: GameRestoreSource, admit?: LocalInstallAdmission): void | Promise<void>;
  captureLocalCheckpoint?(expectedPosition?: string): Promise<LocalCaptureResult>;
  resumeLocalGame?(
    saved: PersistedGameState | null,
    checkpoints: readonly PersistedGameState[],
    admit: LocalInstallAdmission,
    recovery?: LocalRecoveryIntent,
    readPreferences?: () => LocalResumePreferences,
    observer?: LocalResumeObserver,
  ): Promise<LocalResumeInstall>;
  mutateLocal?(
    request: LocalMutationRequest,
    admission: LocalMutationAdmission,
  ): Promise<LocalMutationResult>;
  undoToCheckpoint?(checkpoint: LocalCheckpoint): Promise<UndoOutcome>;
  /** Trusted local persistence snapshot, when this adapter owns the engine. */
  exportPersistenceState?(): Promise<string>;
  dispose(): void;

}

/**
 * Optional transport capability for a whole-match concession. This is a
 * capability rather than a route-mode policy: the UI may offer it only when
 * the installed adapter explicitly vouches that it can bind the request to an
 * authenticated match session. P2P installs it only for a pod-issued draft
 * match binding; ordinary P2P rooms intentionally do not expose it.
 */
export interface MatchConcedeCapability {
  readonly supportsMatchConcede: true;
  sendMatchConcede(): void;
}

export function supportsMatchConcede(
  adapter: EngineAdapter | null,
): adapter is EngineAdapter & MatchConcedeCapability {
  return adapter !== null
    && (adapter as Partial<MatchConcedeCapability>).supportsMatchConcede === true
    && typeof (adapter as Partial<MatchConcedeCapability>).sendMatchConcede === "function";
}

/**
 * One turn boundary the server offers as a rollback target. Snake_case because
 * this is the wire shape verbatim (`server-core`'s `RewindOption`); the client
 * renders it and never derives it.
 */
export interface RewindOption {
  readonly turn_number: number;
  readonly active_player: PlayerId;
}

/**
 * How far back a rollback request reaches. Mirrors `server-core`'s
 * `RewindTarget` — an internally tagged union, not a boolean pair, because the
 * two granularities carry different payloads.
 */
export type RewindTarget =
  | { readonly kind: "last_action" }
  | { readonly kind: "turn_start"; readonly turn_number: number };

/**
 * Optional transport capability for a takeback vote decided by a remote
 * authority. Shaped like `MatchConcedeCapability` above: only an adapter that
 * binds the request to an authenticated seat declares it.
 */
export interface TakebackCapability {
  readonly supportsTakeback: true;
  sendRequestTakeback(): void;
  sendRespondTakeback(approve: boolean): void;
  sendCancelTakeback(): void;
}

export function supportsTakeback(
  adapter: EngineAdapter | null,
): adapter is EngineAdapter & TakebackCapability {
  if (adapter === null) return false;
  const candidate = adapter as Partial<TakebackCapability>;
  return candidate.supportsTakeback === true
    && typeof candidate.sendRequestTakeback === "function"
    && typeof candidate.sendRespondTakeback === "function"
    && typeof candidate.sendCancelTakeback === "function";
}

/**
 * Optional transport capability for a rollback to a chosen turn. Declared only
 * by the adapter that can address a server turn ring with a `RewindTarget`; a
 * local-authority adapter rewinds its own state instead and must NOT claim this.
 */
export interface TurnRewindCapability {
  readonly supportsTurnRewind: true;
  sendRequestTakeback(target?: RewindTarget): void;
}

export function supportsTurnRewind(
  adapter: EngineAdapter | null,
): adapter is EngineAdapter & TurnRewindCapability {
  return adapter !== null
    && (adapter as Partial<TurnRewindCapability>).supportsTurnRewind === true
    && typeof (adapter as Partial<TurnRewindCapability>).sendRequestTakeback === "function";
}

/** The takeback events every takeback-capable adapter emits. */
export type TakebackEvent =
  | { type: "takebackRequested"; requester: PlayerId; requesterName: string; voters: PlayerId[] }
  | { type: "takebackResolved"; resolution: TakebackResolution; resolvedBy: PlayerId | null }
  /** The authority refused a fire-and-forget request (a takeback request among them). */
  | { type: "requestRejected"; reason: string };

// ── Tournament organizer (lobby protocol 4) ──────────────────────────────
//
// Token-free mirrors of the tournament wire surface served by
// `crates/lobby-broker`. Every type below is a projection the broker populates
// and the client only reads; snake_case field names are the wire names
// verbatim, with no camelCase translation layer.
//
// Deliberately absent, because the broker is the sole authority for each:
// standings arrive pre-ranked and are never re-sorted here, pairings arrive in
// generation order, and arity/bracket legality is validated server-side only.

/**
 * Seats at one pairing. Mirrors `crates/lobby-broker/src/tournament.rs:83-85`,
 * which carries `#[serde(try_from = "u8", into = "u8")]` — so it crosses the
 * wire as a **bare number**, never a wrapper object. `2` is head-to-head; `4`
 * is the standard Commander pod. Alias-as-documentation, the same convention
 * `ObjectId`/`PlayerId` use above: TypeScript erases it, and the `2..=128`
 * validation lives in `MatchArity::new` on the broker.
 */
export type MatchArity = number;

/**
 * Stable, tournament-scoped pairing identity. Mirrors
 * `crates/lobby-broker/src/tournament.rs:330` (`pub type PairingId = u32`) — a
 * monotonic counter, not a re-derivable index into `pairings`.
 */
export type PairingId = number;

/**
 * Match-point scoring. Mirrors `crates/lobby-broker/src/tournament.rs:153-159`,
 * whose `#[serde(try_from/into = "RawScoringPolicy")]` boundary makes the wire
 * shape a **flat** three-field object rather than a tagged wrapper.
 */
export interface ScoringPolicy {
  win_points: number;
  draw_points: number;
  loss_points: number;
}

/**
 * Mirrors `crates/lobby-broker/src/tournament.rs:265-295`. `Completed` means
 * every pairing that exists has a resolved outcome — NOT that every scheduled
 * round was played; `Abandoned` (7-day inactivity) may still hold pending
 * pairings. Clients render the two distinctly for exactly that reason.
 */
export type TournamentStatus =
  | "Registration"
  | "InProgress"
  | "Completed"
  | "Abandoned";

/** Mirrors `crates/lobby-broker/src/tournament.rs:316-320`. */
export type BracketShape = "Swiss" | "SingleElimination";

/**
 * Why the broker would refuse a report for one pairing, or `"Open"` if it would
 * not. Mirrors `lobby_broker::tournament::ReportGate` (added in lobby protocol
 * v6), the single authority for the viewer-INDEPENDENT half of the broker's
 * report gate — every conjunct of `TournamentManager::report_result` that does
 * not depend on WHO is asking, carried as the REASON rather than a bare bool so
 * a client can gate on `=== "Open"` and a new refusal arm is a compile error.
 *
 * `TournamentNotRunning` is the arm the outcome-only client fallback cannot
 * see: a `Reported` pairing on a `Completed`/`Abandoned` event is not
 * reportable, but its outcome alone still looks re-reportable. The broker
 * checks `TournamentStatus::is_terminal` first, so consuming this field is what
 * removes the "Report on a finished event" affordance.
 *
 * `Bye` and `Forfeit` are server-assigned outcomes with nothing to report;
 * `Open` includes an already-`Reported` pairing, because re-reporting is how a
 * mistyped tally is corrected.
 *
 * `Hosted` marks a pairing played on a server-authoritative table (lobby
 * protocol v14): its result is reported by the server on game-over, and a
 * client `ReportMatchResult` is refused, so the UI hides the manual report
 * affordance for it exactly as it does for `Bye`/`Forfeit`.
 */
export type ReportGate =
  | "Open"
  | "TournamentNotRunning"
  | "Bye"
  | "Forfeit"
  | "Hosted";

/**
 * One tournament-scoped gated action, as an axis rather than sibling
 * `can_start` / `can_end` / `can_drop` booleans. Mirrors
 * `lobby_broker::tournament::TournamentAction` (lobby protocol v6). These are
 * the members carried by {@link TournamentSummary.open_actions}; the set is
 * viewer-INDEPENDENT (it rides a frame fanned to every subscriber), so a client
 * composes it with its own credential rather than reading authority from it.
 */
export type TournamentAction = "StartRound" | "EndTournament" | "Drop";

/**
 * The reported content of a *played* pairing. Mirrors the externally-tagged
 * `crates/lobby-broker/src/tournament.rs:336-348`. `game_wins` is keyed by
 * `player_key`, and is empty for a pod (arity > 2) because pods are single-game
 * per MSTR; at head-to-head it carries the completed-Bo3 tally.
 */
export type PodOutcome =
  | { Decisive: { winner: string; game_wins: Record<string, number> } }
  | "Draw";

/**
 * A pairing's resolved outcome. Mirrors the externally-tagged
 * `crates/lobby-broker/src/tournament.rs:355-367`.
 *
 * `Reported` is a **newtype** variant wrapping {@link PodOutcome}, so a
 * reported decisive result is nested twice on the wire —
 * `{"Reported":{"Decisive":{…}}}` — never flattened to
 * `{"Reported":{"winner":…}}`. Keeping the nesting is what makes "a bye, a
 * forfeit and a reported result are mutually exclusive" a compile-time fact
 * here as much as it is in Rust.
 */
export type PairingOutcome =
  | "Bye"
  | { Forfeit: { winner: string } }
  | { Reported: PodOutcome };

/**
 * The computed tiebreak axes for one player, in the order they rank. Mirrors
 * `crates/lobby-broker/src/tournament.rs:714-726` — externally-tagged struct
 * variants, so the arm name selects a *different field set*, not merely a
 * label. `HeadToHead` is MTR §3.1's order; `Multiplayer` is MSTR's.
 */
export type Tiebreaks =
  | {
      HeadToHead: {
        opponents_match_win_pct: number;
        game_win_pct: number;
        opponents_game_win_pct: number;
      };
    }
  | {
      Multiplayer: {
        match_win_pct: number;
        opponents_avg_match_points: number;
        opponents_match_win_pct: number;
      };
    };

/**
 * One row of the computed standings. Mirrors
 * `crates/lobby-broker/src/tournament.rs:756-768`. Every field is derived
 * server-side from the pairing history and arrives **already ranked** — the
 * client renders `standings` in array order and never re-sorts or re-ranks.
 * `matches_played` excludes byes (they are counted in `byes`) so the MSTR
 * match-win-percentage denominator stays correct.
 */
export interface TournamentStanding {
  player_key: string;
  display_name: string;
  dropped: boolean;
  match_points: number;
  matches_played: number;
  byes: number;
  tiebreaks: Tiebreaks;
}

/**
 * One entrant, as any client may see them — the token-free half of
 * `TournamentPlayer`. Mirrors `crates/lobby-broker/src/protocol.rs:473-478`.
 */
export interface PlayerSummary {
  player_key: string;
  display_name: string;
  dropped: boolean;
  /**
   * Whether this entrant has submitted a deck for server-hosted play (lobby
   * protocol v22). A readiness flag only — the deck itself is private and never
   * crosses the wire, so an opponent cannot see a decklist before the match.
   *
   * Optional here so a snapshot from a pre-v22 broker (which omits it) still
   * types, and so existing fixtures need no churn; a v22 broker always sends it.
   * `undefined` reads as "not submitted", the same tolerance `report_gate` uses.
   */
  deck_submitted?: boolean;
}

/**
 * One pairing with its seats resolved to full {@link PlayerSummary}s. Mirrors
 * `crates/lobby-broker/src/protocol.rs:496-503`.
 *
 * Named `TournamentPairingView`, not `PairingView`: `adapter/draft-adapter.ts`
 * already exports an incompatible `PairingView` (the draft pod's
 * `seat_a`/`seat_b` shape) consumed across the draft surface. The two are
 * unrelated types from different crates and must not be conflated.
 *
 * `players` is a list, not a pair: the same shape carries a head-to-head
 * pairing (2 seats), a full or short pod (up to `arity`), and a bye (1 seat).
 * `outcome` is emitted with **no** `skip_serializing_if`, so a pending pairing
 * arrives as an explicit `"outcome": null`.
 *
 * `report_gate` is REQUIRED on the v6 wire but typed OPTIONAL here on purpose:
 * {@link MIN_SUPPORTED_SERVER_LOBBY_PROTOCOL} stays at 2, so this client still
 * talks to a pre-v6 broker that emits a pairing with no `report_gate` at all. A
 * consumer treats its absence as "fall back to the outcome-only reportability
 * heuristic" and its presence as the authority — see
 * `isPairingReportable` in `pages/tournamentPageState.ts`.
 */
export interface TournamentPairingView {
  id: PairingId;
  round: number;
  players: PlayerSummary[];
  outcome: PairingOutcome | null;
  /**
   * Broker-owned per-pairing report legality (lobby protocol v6). Absent from a
   * pre-v6 broker's frame; a consumer degrades to the outcome-only fallback
   * when it is `undefined`.
   */
  report_gate?: ReportGate;
  /**
   * Code of the live server-hosted game serving this pairing (hosted-matches
   * 2c). It is absent when no game hosts the pairing, and every pre-2c server
   * omits it. Not a secret: the seat credential comes only from
   * `claimHostedSeatOver`'s point reply.
   */
  game_code?: string;
}

/**
 * The role selector carried by the wire's `RenewTournamentCredential` (protocol
 * v6). Mirrors `lobby_broker::tournament::TournamentRole`, which has no
 * `rename_all` and so serializes as `"Organizer"` / `"Player"`.
 *
 * Deliberately NOT named `TournamentRole`: `stores/multiplayerStore` already
 * exports a lowercase display-role `TournamentRole = "organizer" | "player"`,
 * and the two spellings are wire-incompatible. The credential-renewal sender (a
 * follow-up) must send THESE capitalized values, or the broker rejects the
 * frame with a serde unknown-variant error.
 */
export type TournamentCredentialRole = "Organizer" | "Player";

/**
 * `LobbyServerMessage::TournamentCredentialRenewed`'s payload
 * (`crates/lobby-broker/src/protocol.rs`) — the point reply to
 * `RenewTournamentCredential`. Carries the secret the caller should hold going
 * forward. Under lobby protocol v9 (idempotent-nonce replay) this is the newly
 * MINTED secret when the request presented the current secret, OR — on a retry
 * that presents the now-superseded secret with the same `rotation_nonce` — the
 * SAME already-committed secret REPLAYED (the broker mints nothing the second
 * time). Either way it is the one live secret; the superseded secret is not kept
 * valid. `role` echoes which authority was rotated, and `expires_at_ms` is the
 * expiry, measured from the mint. Never broadcast.
 */
export interface TournamentCredentialRenewedReply {
  code: string;
  role: TournamentCredentialRole;
  token: string;
  expires_at_ms: number;
}

/**
 * One row of the tournament list. Mirrors
 * `crates/lobby-broker/src/protocol.rs:507-528` (citation predates the v6 shift).
 *
 * `scoring` and `open_actions` are REQUIRED on the v6 wire but typed OPTIONAL
 * here for the same reason `report_gate` is on {@link TournamentPairingView}:
 * {@link MIN_SUPPORTED_SERVER_LOBBY_PROTOCOL} stays at 2, so a pre-v6 broker
 * emits a summary carrying neither. A consumer reads the resolved `scoring` when
 * present (and never recomputes it — that duplicate is exactly what the field
 * exists to delete), and treats an absent `open_actions` as "fall back to the
 * credential-only gate" rather than as "no action is open".
 */
export interface TournamentSummary {
  code: string;
  name: string;
  arity: MatchArity;
  bracket: BracketShape;
  status: TournamentStatus;
  /**
   * **Active** entrants — `TournamentMeta::active_player_count`
   * (`crates/lobby-broker/src/protocol.rs:538`), NOT `players.length`. A
   * dropped entrant is counted in {@link TournamentView.players} but not here,
   * so rendering this as a total entrant count is wrong by exactly the number
   * of drops.
   */
  player_count: number;
  current_round: number;
  /**
   * The scheduled length, resolved server-side through
   * `TournamentMeta::total_rounds`. `current_round < total_rounds` is a legal
   * shape for a `Completed` event — an organizer may stop early.
   */
  total_rounds: number;
  created_at: number;
  /**
   * The RESOLVED scoring policy the event is actually scored under — the
   * organizer's explicit choice, or the broker's `ScoringPolicy::default_for_arity`
   * applied when `CreateTournament.scoring` was omitted (lobby protocol v6).
   * Absent from a pre-v6 broker's frame. Render it; never recompute it.
   */
  scoring?: ScoringPolicy;
  /**
   * Which tournament-scoped gated actions the broker would currently admit from
   * a correctly credentialed actor (lobby protocol v6). A viewer-INDEPENDENT
   * set — the authorization conjuncts cannot ride a broadcast frame — so a
   * client composes it with its own credential. Absent from a pre-v6 broker's
   * frame, where a consumer degrades to the credential-only gate. Reporting is
   * deliberately not here: its gate is pairing-scoped and lives on
   * {@link TournamentPairingView.report_gate}.
   */
  open_actions?: TournamentAction[];
  /**
   * The event's game-format label (Standard, Commander, …), a display label
   * only — the tournament enforces no deck legality. Typed `| null` because the
   * Rust field is `#[serde(default)] Option<GameFormat>` with NO
   * `skip_serializing_if`, so `None` arrives as an explicit `"format": null`,
   * not a missing key — the common "organizer named none" path. `undefined`
   * only against a pre-v7 broker that omits the field entirely (lobby protocol
   * 7 added it). Guard with `!= null` to cover both. Mirrors the `format` a
   * {@link LobbyGame} listing carries; resolve its label through `FORMAT_REGISTRY`.
   */
  format?: GameFormat | null;
  /**
   * The RESOLVED match structure (Bo1 / Bo3) the event runs — the organizer's
   * choice or the broker's arity default (Bo3 head-to-head, Bo1 for pods, which
   * are single-game). `Bo3` only ever appears at head-to-head. `undefined`
   * against a pre-v8 broker that omits the field (lobby protocol 8 added it).
   */
  match_type?: MatchType;
}

/**
 * The full detail view of one tournament. Mirrors
 * `crates/lobby-broker/src/protocol.rs:556-562`.
 *
 * `players` and `pairings` are full histories, never filtered subsets: dropped
 * players stay listed (their `dropped` flag is the distinction to render) and
 * every round's pairings stay present, because the standings are only
 * interpretable against the history that produced them.
 */
export interface TournamentView {
  summary: TournamentSummary;
  players: PlayerSummary[];
  pairings: TournamentPairingView[];
  standings: TournamentStanding[];
}

/**
 * `LobbyServerMessage::TournamentCreated`'s payload
 * (`crates/lobby-broker/src/protocol.rs:830-834`; citation predates the v6 shift).
 * A point reply only — `organizer_token` is minted here and is never broadcast.
 *
 * `expires_at_ms` (epoch ms) is when `organizer_token` stops being accepted. It
 * rides the mint reply because expiry is per-holder and no broadcast frame can
 * carry it. The credential-rotation client consumes it so a holder can renew
 * (`RenewTournamentCredential`) before the credential lapses — an already-lapsed
 * one is unrenewable (`crates/lobby-broker/src/tournament.rs`).
 */
export interface TournamentCreatedReply {
  code: string;
  organizer_token: string;
  expires_at_ms: number;
  view: TournamentView;
}

/**
 * `LobbyServerMessage::TournamentJoined`'s payload
 * (`crates/lobby-broker/src/protocol.rs:837-841`; citation predates the v6 shift).
 * A point reply only — `player_token` is minted here and is never broadcast.
 *
 * `expires_at_ms` (epoch ms) is when `player_token` stops being accepted — same
 * reasoning as {@link TournamentCreatedReply}'s. Consumed by the credential
 * rotation client to renew before the entrant token lapses.
 */
export interface TournamentJoinedReply {
  code: string;
  player_token: string;
  expires_at_ms: number;
  view: TournamentView;
}

/**
 * `LobbyServerMessage::TournamentUpdate`'s payload
 * (`crates/lobby-broker/src/protocol.rs:844-847`). Both the `GetTournament`
 * point reply and the broadcast every mutating handler fans out — the wire
 * carries no discriminator between the two beyond `code`. See the module
 * header of `services/tournamentClient.ts`.
 */
export interface TournamentUpdateReply {
  code: string;
  view: TournamentView;
}

/**
 * `LobbyServerMessage::TournamentActionAck`'s payload
 * (`crates/lobby-broker/src/protocol.rs`). The requester-only acknowledgement of
 * one gated tournament action.
 *
 * `request_id` is the correlator this client minted and the broker echoed —
 * `TournamentRequestId` is `#[serde(transparent)]` over a `u64`, so it arrives
 * as a plain number. It identifies a **request**, never a requester, and is
 * never an authority: the organizer/player token remains the only permission.
 *
 * Carries no token. Unlike `TournamentCreated` / `TournamentJoined` this point
 * reply mints nothing — the caller already holds the credential that authorized
 * the action.
 */
export interface TournamentActionAckReply {
  request_id: number;
  code: string;
  view: TournamentView;
}

/**
 * `LobbyServerMessage::TournamentActionRejected`'s payload
 * (`crates/lobby-broker/src/protocol.rs`). The requester-only refusal of one
 * gated tournament action, carrying the same correlator the request did.
 *
 * One refusal shape rather than a rejected/failed pair: the lobby draws no
 * distinction between kinds of refusal — every one is prose from the broker's
 * single `fn error` — so `message` is that text verbatim. No token, no view.
 */
export interface TournamentActionRejectedReply {
  request_id: number;
  message: string;
}
