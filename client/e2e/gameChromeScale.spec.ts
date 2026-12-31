// The page callbacks below run in the browser; the Node project this spec is
// type-checked in has no DOM types of its own.
/// <reference lib="dom" />
/// <reference lib="es2024.promise" />
import { visibleHandCardPoint } from "./handCardClick.ts";
import { GAME_Z } from "../src/constants/ui.ts";
import { readFileSync } from "node:fs";
import { expect, test, type Locator, type Page } from "@playwright/test";
import { expectBandsFillPanel, expectCleanPanel, labelled, measureCornerPanel } from "./cornerPanelAudit.ts";

// The saved-preference shapes this spec writes. Importing them from the store
// would pull the whole app graph into the Node project's type check.
type CardSizePreference = "small" | "medium" | "large";
type CappedTrack = { pct: number; pxCap: number };
type GridBands = { top: CappedTrack; bottom: CappedTrack };
type WidgetOffset = { dx: number; dy: number };
type AttachmentZone = "lands" | "support" | "battle";

// Restore layout fixtures and the review's printed-card snapshots through the
// shipped Load Game State UI and real WASM adapter. Keep the native runtime
// defaults; do not replace GamePage, GameBoard, or the arrow components.
const envelope: unknown = JSON.parse(readFileSync(new URL("../../fixtures/adapter-contract/state_update.json", import.meta.url), "utf8"));
if (!envelope || typeof envelope !== "object" || !("data" in envelope)
  || !envelope.data || typeof envelope.data !== "object" || !("state" in envelope.data)
  || !envelope.data.state || typeof envelope.data.state !== "object") {
  throw new Error("StateUpdate contract fixture has no state");
}
const nativeDefaults = envelope.data.state;
// Both the restored object and database carry the printed keyword. The real
// WASM projection, not an injected derived map, must publish the Enchant badge.
const enchantLand = { Enchant: { type: "Typed", type_filters: ["Land"], controller: null, properties: [] } };
const enchantOpponentArtifact = { Enchant: { type: "Typed", type_filters: ["Artifact"], controller: "Opponent", properties: [] } };
const enchantCreature = { Enchant: { type: "Typed", type_filters: ["Creature"], controller: null, properties: [] } };
// "stack-creature": the same Invasion trigger on the stack, targeting the last
// opponent's Grizzly Bears instead of a Pithing Needle. "lands-only": each
// opponent controls only its Forest. "commanders": each opponent has only its
// commander, Isamaru, Hound of Konda, in the command zone. "planeswalker": each
// opponent controls Jace Beleren, with its printed loyalty, and its Forest.
// "pair": "tapped" with a second Grizzly Bears for each opponent (170 + seat),
// so its two bears group, drawn staggered.
type ReviewScene = "stack" | "stack-creature" | "held-response" | "attackers" | "combat" | "access" | "tapped" | "pair" | "tap-animation" | "citadel" | "empty" | "lands-only" | "commanders" | "dock-board" | "dock-damage" | "planeswalker" | "zone-counts" | "linked-exile" | "dock-badges" | "opponent-hands" | "bolt" | "crowded" | "twelve-creatures" | "seven-cards";

// Invasion's printed ETB instruction, with the already-chosen legal target.
// Native-only ability fields stay here rather than importing the app graph.
const invasionTrigger = {
  effect: {
    type: "SetTapState", state: { type: "Tap" }, scope: { type: "Single" },
    target: {
      type: "Or",
      filters: ["Artifact", "Creature"].map((type) => ({
        type: "Typed", type_filters: [type], controller: "Opponent", properties: [],
      })),
    },
  },
  source_id: 140, controller: 0, targets: [{ Object: 121 }],
  description: "When this Siege enters, tap target artifact or creature an opponent controls and put a stun counter on it.",
  sub_ability: {
    effect: { type: "PutCounter", counter_type: "Stun", count: { type: "Fixed", value: 1 }, target: { type: "ParentTarget" } },
    source_id: 140, controller: 0, targets: [],
  },
};

function boardState(seats: 2 | 3 | 4 | 6 | 8 = 4, withBattle = false, scene?: ReviewScene, auraCount = 0, attachmentZone: AttachmentZone = "lands") {
  const opponents = Array.from({ length: scene === "empty" ? 0 : seats - 1 }, (_, index) => index + 1);
  const onStack = scene === "stack" || scene === "stack-creature" || scene === "held-response";
  const trigger = scene === "held-response"
    ? { ...invasionTrigger, controller: 1, targets: [{ Object: 101 }], sub_ability: { ...invasionTrigger.sub_ability, controller: 1 } }
    : scene === "stack-creature" ? { ...invasionTrigger, targets: [{ Object: 100 + seats }] } : invasionTrigger;
  const auraIds = (seat: number) => Array.from({ length: auraCount }, (_, index) => aura[attachmentZone].idBase + seat * 10 + index);
  const aura = {
    lands: { card: "wild growth", hostBase: 110, idBase: 150 },
    support: { card: "relic bind", hostBase: 120, idBase: 150 },
    battle: { card: "faith's fetters", hostBase: 130, idBase: 300 },
  } as const;
  const objects = [
    boardObject(scene === "bolt" ? "lightning bolt" : "forest", 1, 0, "Hand"),
    ...(scene === "planeswalker" ? opponents.map((seat) => boardObject("jace beleren", 101 + seat, seat, "Battlefield", {
      loyalty: 3, base_loyalty: 3, counters: { loyalty: 3 }, entered_battlefield_turn: 0,
    })) : []),
    ...Array.from({ length: scene === "empty" || scene === "lands-only" || scene === "commanders" || scene === "planeswalker" || scene === "linked-exile" ? 1 : seats }, (_, seat) =>
      boardObject("grizzly bears", 101 + seat, seat, "Battlefield", {
        ...(scene ? { entered_battlefield_turn: 0 } : {}),
        ...(scene && scene !== "attackers" && seat === 0 ? { tapped: true, counters: { Stun: 1 } } : {}),
        ...(scene === "combat" && seat === 1 ? { tapped: true } : {}),
      })),
    ...(scene === "pair" ? opponents.map((seat) => boardObject("grizzly bears", 170 + seat, seat, "Battlefield", {
      entered_battlefield_turn: 0,
    })) : []),
    ...(scene === "crowded" ? opponents.flatMap((seat) => Array.from({ length: 7 }, (_, index) =>
      boardObject("grizzly bears", 500 + seat * 20 + index, seat, "Battlefield", {
        entered_battlefield_turn: 0, counters: { P1P1: index + 1 },
      }))) : []),
    ...(scene === "seven-cards" ? Array.from({ length: 6 }, (_, index) => boardObject("forest", 800 + index, 0, "Hand")) : []),
    // Twelve creatures a player: five pairs that each stack, and two singles, one of them tapped.
    ...(scene === "twelve-creatures" ? [0, ...opponents].flatMap((seat) => Array.from({ length: 11 }, (_, index) => {
      const stack = index === 10 ? 6 : Math.floor((index + 1) / 2);
      return boardObject("grizzly bears", 500 + seat * 20 + index, seat, "Battlefield", {
        entered_battlefield_turn: 0, ...(index === 9 ? { tapped: true } : {}), ...(stack ? { counters: { P1P1: stack } } : {}),
      });
    })) : []),
    ...(attachmentZone === "support" || scene === "commanders" ? [] : opponents.map((seat) => boardObject(scene === "citadel" ? "darksteel citadel" : "forest", 110 + seat, seat, "Battlefield", {
      ...(scene === "tapped" || scene === "pair" ? { tapped: true } : {}),
      attachments: attachmentZone === "lands" ? auraIds(seat) : [],
    }))),
    ...(scene === "crowded" ? opponents.flatMap((seat) => Array.from({ length: 7 }, (_, index) =>
      boardObject("forest", 700 + seat * 20 + index, seat, "Battlefield", {
        counters: { P1P1: index + 1 },
      }))) : []),
    ...opponents.flatMap((seat) => auraIds(seat).map((id) =>
      boardObject(aura[attachmentZone].card, id, attachmentZone === "lands" ? seat : 0, "Battlefield", {
        attached_to: { type: "Object", data: aura[attachmentZone].hostBase + seat },
      }))),
    ...(scene === "linked-exile" || ((scene === "tapped" || scene === "pair" || scene === "tap-animation" || scene === "citadel" || scene === "lands-only" || scene === "commanders" || scene === "planeswalker") && !withBattle) ? [] :
      opponents.map((seat) => boardObject("pithing needle", 120 + seat, seat, "Battlefield", {
        ...(scene ? { chosen_attributes: [{ type: "CardName", value: "Forest" }] } : {}),
        attachments: attachmentZone === "support" ? auraIds(seat) : [],
      }))),
    ...(withBattle ? opponents.map((seat) => boardObject("invasion of kamigawa", 130 + seat, seat, "Battlefield", {
      ...(scene ? { chosen_attributes: [{ type: "Player", value: 0 }] } : {}),
      attachments: attachmentZone === "battle" ? auraIds(seat) : [],
    })) : []),
    ...(onStack ? [boardObject("invasion of kamigawa", 140, scene === "held-response" ? 1 : 0, "Battlefield", {
      chosen_attributes: [{ type: "Player", value: scene === "held-response" ? 0 : 1 }],
    })] : []),
    ...(scene === "commanders" || scene === "dock-board" ? opponents.map((seat) => boardObject("isamaru, hound of konda", 160 + seat, seat, "Command", {
      is_commander: true,
    })) : []),
    ...(scene === "dock-damage" ? Array.from({ length: seats }, (_, seat) => seat)
      .flatMap((seat) => seat === 1
        ? [boardObject("isamaru, hound of konda", 161, 1, "Command", { is_commander: true })]
        : [
          boardObject("tana, the bloodsower", 700 + seat, seat, "Command", { is_commander: true }),
          boardObject("tymna the weaver", 720 + seat, seat, "Command", { is_commander: true }),
        ]) : []),
    ...(scene === "linked-exile" ? [
      boardObject("nightveil specter", 121, 1, "Battlefield", {
        entered_battlefield_turn: 0, attachments: [198],
      }),
      boardObject("song of the dryads", 198, 0, "Battlefield", { attached_to: { type: "Object", data: 121 } }),
    ] : []),
    ...(scene === "dock-badges" ? [
      boardObject("sorin, lord of innistrad", 195, 0, "Battlefield", { loyalty: 3, base_loyalty: 3 }),
      boardObject("progenitus", 197, 1, "Battlefield", { is_commander: true, entered_battlefield_turn: 0 }),
    ] : []),
    // A group of creatures for the focused opponent, under the bottom of the dock.
    ...(scene === "dock-damage" ? [741, 742, 743].map((id) => boardObject("grizzly bears", id, 1, "Battlefield", { entered_battlefield_turn: 0 })) : []),
    // Ten face-down cards in every opponent's hand, for the dense split fans.
    ...(scene === "opponent-hands" ? opponents.flatMap((seat) =>
      Array.from({ length: 10 }, (_, index) => boardObject("forest", 600 + seat * 10 + index, seat, "Hand"))) : []),
    ...(scene === "zone-counts" || scene === "linked-exile" ? opponents.flatMap((seat) => [
      boardObject("forest", 180 + seat, scene === "linked-exile" ? 0 : seat, "Exile"),
      boardObject("forest", 190 + seat, scene === "linked-exile" ? 0 : seat, scene === "linked-exile" ? "Exile" : "Graveyard"),
    ]) : []),
    ...(scene === "zone-counts" ? [boardObject("lantern of insight", 400, 0)] : []),
    ...libraries.slice(0, seats).flat(),
  ];
  return {
    ...nativeDefaults,
    rng_seed: 1,
    ...(seats === 8 || scene === "dock-badges" || scene === "dock-damage" ? { format_config: {
      ...("format_config" in nativeDefaults ? nativeDefaults.format_config as object : {}),
      format: seats === 8 ? "CommanderDraft" : "Commander",
      starting_life: 40, deck_size: seats === 8 ? { type: "Minimum", data: 60 } : { type: "Exactly", data: 100 },
      min_players: seats === 8 ? 3 : 2, max_players: seats,
      uses_commander: true, command_zone: true, singleton: seats !== 8, commander_damage_threshold: 21,
    } } : {}),
    players: libraries.slice(0, seats).map((library, id) => ({
      ...nativePlayerDefaults, id, library: library.map((object) => object.id),
      hand: id === 0 ? [1, ...(scene === "seven-cards" ? Array.from({ length: 6 }, (_, index) => 800 + index) : [])] : scene === "opponent-hands" ? Array.from({ length: 10 }, (_, index) => 600 + id * 10 + index) : [],
      graveyard: scene === "zone-counts" && id > 0 ? [190 + id] : [],
      ...(scene === "linked-exile" && id === 0 ? { life: 16 } : {}),
    })),
    seat_order: Array.from({ length: seats }, (_, id) => id),
    objects: Object.fromEntries(objects.map((object) => [object.id, object])),
    battlefield: objects.filter((object) => object.zone === "Battlefield").map((object) => object.id),
    command_zone: objects.filter((object) => object.zone === "Command").map((object) => object.id),
    exile: objects.filter((object) => object.zone === "Exile").map((object) => object.id),
    // Nightveil connects twice, then Song of the Dryads makes it a Forest:
    // the source and its linked ghosts now belong in the scrollable land row.
    exile_links: scene === "linked-exile" ? opponents.flatMap((seat) => [180 + seat, 190 + seat].map((id) => ({
      exiled_id: id, source_id: 120 + seat, kind: "TrackedBySource",
    }))) : [],
    ...(scene === "dock-badges" ? { commander_damage: [{ player: 0, commander: 197, damage: 10 }] } : {}),
    // Each partner of the other five seats has hit seat 1 once.
    ...(scene === "dock-damage" ? { commander_damage: objects.filter((object) => object.zone === "Command" && object.owner !== 1)
      .map((object) => ({ player: 1, commander: object.id, damage: 2 })) } : {}),
    next_object_id: onStack ? 401 : Math.max(...objects.map((object) => object.id)) + 1,
    stack: onStack ? [{
      id: 400, source_id: 140, controller: scene === "held-response" ? 1 : 0,
      kind: { type: "TriggeredAbility", data: { source_id: 140, ability: trigger, source_name: "Invasion of Kamigawa" } },
    }] : [],
    waiting_for: { type: "Priority", data: { player: 0 } },
    // Hold the restored review snapshot even when only PassPriority is legal.
    ...(scene ? { turn_number: 2, priority_passing_modes: { 0: "FullControl" } } : {}),
    ...(scene === "attackers" ? {
      active_player: 0, phase: "DeclareAttackers",
      waiting_for: { type: "DeclareAttackers", data: { player: 0, valid_attacker_ids: [101] } },
    } : {}),
    // A response window retained after preparing mana: the engine keeps this
    // stack entry held even when the mana preparation leaves no further answer.
    ...(scene === "held-response" ? {
      priority_passing_modes: { 0: "SkipLowUseWindows" },
      auto_pass: { 0: { type: "UntilTurnBoundary", until: "EndOfCurrentTurn" } },
      pass_turn_shortcuts: { 0: {
        installer: 0,
        mode: { type: "UntilTurnBoundary", until: "EndOfCurrentTurn" },
        held_for: { object_id: 400, incarnation: 0 },
      } },
    } : {}),
    ...(scene === "combat" ? {
      active_player: 1, phase: "DeclareBlockers",
      combat: {
        attackers: [{ object_id: 102, defending_player: 0, attack_target: { type: "Battle", data: 131 } }],
        blocker_assignments: {}, blocker_to_attacker: {}, blockers_declared_by: [0],
        pending_blocker_declaration_events: [], damage_assignments: {},
        first_strike_done: false, damage_step_index: null, pending_damage: [], regular_damage_done: false,
        // Native restore pins; omitted GameObject.incarnation decodes as zero.
        attacked_permanents: { 102: { object_id: 131, incarnation: 0 } },
        attacked_permanent_kinds: { 102: "Battle" },
      },
    } : {}),
  };
}

// Committed engine exports, not the generated runtime database: CI collects
// this spec before card-data exists.
type PrintedCard = {
  name: string; mana_cost: unknown; card_type: unknown;
  power: { value: number } | null; toughness: { value: number } | null;
  loyalty: string | null; defense: string | null; oracle_text: string;
  abilities: unknown[]; triggers: unknown[]; static_abilities: unknown[]; replacements: unknown[]; keywords: unknown[];
};
// Printed MTGJSON exports not yet present in the integration-card shards.
const extraCards = JSON.parse(readFileSync(new URL("./fixtures/gameChromeCards.json", import.meta.url), "utf8")) as Record<string, PrintedCard>;
const cardShards = new Map<string, Map<string, PrintedCard>>();
function printedCard(key: string) {
  const shard = key[0];
  if (!cardShards.has(shard)) {
    const rows = readFileSync(new URL(`../../crates/engine/tests/fixtures/integration_cards/${shard}.jsonl`, import.meta.url), "utf8");
    cardShards.set(shard, new Map(rows.trim().split("\n").map((line) => {
      const entry = JSON.parse(line) as { key: string; card: PrintedCard };
      return [entry.key, entry.card];
    })));
  }
  const card = cardShards.get(shard)!.get(key) ?? extraCards[key];
  if (!card) throw new Error(`Missing printed review card: ${key}`);
  return { ...card, power: card.power === null ? null : String(card.power.value), toughness: card.toughness === null ? null : String(card.toughness.value) };
}

// Real WASM persistence exports: Nightveil connected twice before Song resolved;
// Sorin resolved his -2 emblem; four-seat Free-for-All Bolt is choosing its target.
const linkedSave = JSON.parse(readFileSync(new URL("./fixtures/gameChromeLinkedSave.json", import.meta.url), "utf8")) as object;
const dockSave = JSON.parse(readFileSync(new URL("./fixtures/gameChromeDockSave.json", import.meta.url), "utf8")) as object;
const targetSave = JSON.parse(readFileSync(new URL("./fixtures/gameChromeTargetSave.json", import.meta.url), "utf8")) as object;
const idleHostSave = JSON.parse(readFileSync(new URL("./fixtures/gameChromeHostIdleSave.json", import.meta.url), "utf8")) as object;
// Presentation-only snapshots match the measurement fixture: retain printed
// characteristics/keywords without executable entry or activation definitions.
function printedLayoutCard(key: string) {
  const card = printedCard(key);
  return { ...card, abilities: [], triggers: [], static_abilities: [], replacements: [] };
}
const database = {
  "nightveil specter": printedCard("nightveil specter"),
  "sorin, lord of innistrad": printedCard("sorin, lord of innistrad"),
  progenitus: printedCard("progenitus"),
  "atraxa, praetors' voice": printedLayoutCard("atraxa, praetors' voice"),
  "atraxa, grand unifier": printedLayoutCard("atraxa, grand unifier"),
  "lightning bolt": printedCard("lightning bolt"),
  "song of the dryads": printedCard("song of the dryads"),
  island: printedLayoutCard("island"),
  swamp: printedLayoutCard("swamp"),
  plains: printedLayoutCard("plains"),
  mountain: printedLayoutCard("mountain"),
  "restless reef": printedLayoutCard("restless reef"),
  "multiversal passage": printedLayoutCard("multiversal passage"),
  "serra angel": printedLayoutCard("serra angel"),
  "llanowar elves": printedLayoutCard("llanowar elves"),
  "wurmcoil engine": printedLayoutCard("wurmcoil engine"),
  "birds of paradise": printedLayoutCard("birds of paradise"),
  "sol ring": printedLayoutCard("sol ring"),
  pacifism: printedLayoutCard("pacifism"),
  "faith's fetters": printedLayoutCard("faith's fetters"),
  "baylen, the haymaker": printedLayoutCard("baylen, the haymaker"),
  forest: {
    name: "Forest", mana_cost: { type: "NoCost" },
    card_type: { supertypes: ["Basic"], core_types: ["Land"], subtypes: ["Forest"] },
    power: null, toughness: null, loyalty: null, defense: null, oracle_text: "({T}: Add {G}.)",
    abilities: [], triggers: [], static_abilities: [], replacements: [], keywords: [],
  },
  "wild growth": {
    name: "Wild Growth", mana_cost: { type: "Cost", generic: 0, shards: ["Green"] },
    card_type: { supertypes: [], core_types: ["Enchantment"], subtypes: ["Aura"] },
    power: null, toughness: null, loyalty: null, defense: null,
    oracle_text: "Enchant land\nWhenever enchanted land is tapped for mana, its controller adds an additional {G}.",
    abilities: [], triggers: [], static_abilities: [], replacements: [], keywords: [enchantLand],
  },
  "relic bind": {
    name: "Relic Bind", mana_cost: { type: "Cost", generic: 2, shards: ["Blue"] },
    card_type: { supertypes: [], core_types: ["Enchantment"], subtypes: ["Aura"] },
    power: null, toughness: null, loyalty: null, defense: null,
    oracle_text: "Enchant artifact an opponent controls\nWhenever enchanted artifact becomes tapped, choose one —\n• This Aura deals 1 damage to target player or planeswalker.\n• Target player gains 1 life.",
    abilities: [], triggers: [], static_abilities: [], replacements: [], keywords: [enchantOpponentArtifact],
  },
  "darksteel citadel": {
    name: "Darksteel Citadel", mana_cost: { type: "NoCost" },
    card_type: { supertypes: [], core_types: ["Artifact", "Land"], subtypes: [] },
    power: null, toughness: null, loyalty: null, defense: null,
    oracle_text: "Indestructible\n{T}: Add {C}.",
    abilities: [], triggers: [], static_abilities: [], replacements: [], keywords: ["Indestructible"],
  },
  "grizzly bears": {
    name: "Grizzly Bears", mana_cost: { type: "Cost", generic: 1, shards: ["Green"] },
    card_type: { supertypes: [], core_types: ["Creature"], subtypes: ["Bear"] },
    power: "2", toughness: "2", loyalty: null, defense: null, oracle_text: null,
    abilities: [], triggers: [], static_abilities: [], replacements: [], keywords: [],
  },
  "pithing needle": {
    name: "Pithing Needle", mana_cost: { type: "Cost", generic: 1, shards: [] },
    card_type: { supertypes: [], core_types: ["Artifact"], subtypes: [] },
    power: null, toughness: null, loyalty: null, defense: null,
    oracle_text: "As this artifact enters, choose a card name.\nActivated abilities of sources with the chosen name can't be activated unless they're mana abilities.",
    abilities: [], triggers: [], static_abilities: [], replacements: [], keywords: [],
  },
  "lantern of insight": {
    name: "Lantern of Insight", mana_cost: { type: "Cost", generic: 1, shards: [] },
    card_type: { supertypes: [], core_types: ["Artifact"], subtypes: [] },
    power: null, toughness: null, loyalty: null, defense: null,
    // Scryfall e4d9c9c9-90e4-4397-9a88-9457fc6854fa; the continuous
    // reveal survives action boundaries, unlike a restored revealed_cards set.
    oracle_text: "Players play with the top card of their libraries revealed.\n{T}, Sacrifice this artifact: Target player shuffles.",
    abilities: [{
      kind: "Activated", effect: { type: "Shuffle", target: { type: "Player" } },
      cost: { type: "Composite", costs: [{ type: "Tap" }, { type: "Sacrifice", target: { type: "SelfRef" }, count: 1 }] },
      sub_ability: null, duration: null, description: "{T}, Sacrifice ~: Target player shuffles.",
      target_prompt: null, condition: null, optional_targeting: false, optional: false, forward_result: false,
    }],
    triggers: [], replacements: [], keywords: [],
    static_abilities: [{
      mode: { RevealTopOfLibrary: { all_players: true } },
      affected: { type: "SelfRef" }, modifications: [],
      description: "Players play with the top card of their libraries revealed.",
    }],
  },
  "isamaru, hound of konda": {
    name: "Isamaru, Hound of Konda", mana_cost: { type: "Cost", generic: 0, shards: ["White"] },
    card_type: { supertypes: ["Legendary"], core_types: ["Creature"], subtypes: ["Dog"] },
    power: "2", toughness: "2", loyalty: null, defense: null, oracle_text: null,
    abilities: [], triggers: [], static_abilities: [], replacements: [], keywords: [],
  },
  "tana, the bloodsower": {
    name: "Tana, the Bloodsower", mana_cost: { type: "Cost", generic: 2, shards: ["Red", "Green"] },
    card_type: { supertypes: ["Legendary"], core_types: ["Creature"], subtypes: ["Elf", "Druid"] },
    power: "2", toughness: "2", loyalty: null, defense: null,
    oracle_text: "Trample\nWhenever Tana deals combat damage to a player, create that many 1/1 green Saproling creature tokens.\nPartner (You can have two commanders if both have partner.)",
    abilities: [], triggers: [], static_abilities: [], replacements: [], keywords: [],
  },
  "tymna the weaver": {
    name: "Tymna the Weaver", mana_cost: { type: "Cost", generic: 1, shards: ["White", "Black"] },
    card_type: { supertypes: ["Legendary"], core_types: ["Creature"], subtypes: ["Human", "Cleric"] },
    power: "2", toughness: "2", loyalty: null, defense: null,
    oracle_text: "Lifelink\nAt the beginning of each of your postcombat main phases, you may pay X life, where X is the number of opponents that were dealt combat damage this turn. If you do, draw X cards.\nPartner (You can have two commanders if both have partner.)",
    abilities: [], triggers: [], static_abilities: [], replacements: [], keywords: [],
  },
  "jace beleren": {
    name: "Jace Beleren", mana_cost: { type: "Cost", generic: 1, shards: ["Blue", "Blue"] },
    card_type: { supertypes: ["Legendary"], core_types: ["Planeswalker"], subtypes: ["Jace"] },
    power: null, toughness: null, loyalty: "3", defense: null,
    oracle_text: "+2: Each player draws a card.\n−1: Target player draws a card.\n−10: Target player mills twenty cards.",
    abilities: [], triggers: [], static_abilities: [], replacements: [], keywords: [],
  },
  "calming licid": {
    name: "Calming Licid", mana_cost: { type: "Cost", generic: 2, shards: ["White"] },
    card_type: { supertypes: [], core_types: ["Creature"], subtypes: ["Licid"] },
    power: "2", toughness: "2", loyalty: null, defense: null, oracle_text: null,
    abilities: [], triggers: [], static_abilities: [], replacements: [], keywords: [],
  },
  "convulsing licid": {
    name: "Convulsing Licid", mana_cost: { type: "Cost", generic: 2, shards: ["Red"] },
    card_type: { supertypes: [], core_types: ["Creature"], subtypes: ["Licid"] },
    power: "2", toughness: "2", loyalty: null, defense: null, oracle_text: null,
    abilities: [], triggers: [], static_abilities: [], replacements: [], keywords: [],
  },
  "invasion of kamigawa": {
    name: "Invasion of Kamigawa", mana_cost: { type: "Cost", generic: 3, shards: ["Blue"] },
    card_type: { supertypes: [], core_types: ["Battle"], subtypes: ["Siege"] },
    power: null, toughness: null, loyalty: null, defense: "4",
    oracle_text: "(As a Siege enters, choose an opponent to protect it. You and others can attack it. When it's defeated, exile it, then cast it transformed.)\nWhen this Siege enters, tap target artifact or creature an opponent controls and put a stun counter on it. (If a permanent with a stun counter would become untapped, remove one from it instead.)",
    abilities: [], triggers: [], static_abilities: [], replacements: [], keywords: [],
  },
};

// Use the serialized adapter contracts, not app imports, for native defaults.
// Card characteristics below come from the same printed-card database served
// to WASM. In particular, no fixture can silently drop a keyword projection.
const objectContract: unknown = JSON.parse(readFileSync(new URL("../../fixtures/adapter-contract/game_object.json", import.meta.url), "utf8"));
if (!objectContract || typeof objectContract !== "object" || Array.isArray(objectContract)) {
  throw new Error("GameObject contract fixture is not an object");
}
const nativeObjectDefaults = objectContract;
if (!("players" in nativeDefaults) || !Array.isArray(nativeDefaults.players)) {
  throw new Error("StateUpdate contract fixture has no players");
}
const playerContract: unknown = nativeDefaults.players[0];
if (!playerContract || typeof playerContract !== "object" || Array.isArray(playerContract)) {
  throw new Error("StateUpdate contract fixture has no player defaults");
}
const nativePlayerDefaults = playerContract;
const cardIdentities: Record<keyof typeof database, { cardId: number; color: string[] }> = {
  forest: { cardId: 1, color: [] },
  "grizzly bears": { cardId: 2, color: ["Green"] },
  "pithing needle": { cardId: 3, color: [] },
  "invasion of kamigawa": { cardId: 4, color: ["Blue"] },
  "wild growth": { cardId: 5, color: ["Green"] },
  "darksteel citadel": { cardId: 6, color: [] },
  "relic bind": { cardId: 7, color: ["Blue"] },
  "isamaru, hound of konda": { cardId: 8, color: ["White"] },
  "jace beleren": { cardId: 9, color: ["Blue"] },
  "lantern of insight": { cardId: 10, color: [] },
  "nightveil specter": { cardId: 11, color: ["Blue", "Black"] },
  "sorin, lord of innistrad": { cardId: 12, color: ["White", "Black"] },
  progenitus: { cardId: 13, color: ["White", "Blue", "Black", "Red", "Green"] },
  "lightning bolt": { cardId: 14, color: ["Red"] },
  "song of the dryads": { cardId: 15, color: ["Green"] },
  island: { cardId: 16, color: [] },
  swamp: { cardId: 17, color: [] },
  plains: { cardId: 18, color: [] },
  mountain: { cardId: 19, color: [] },
  "restless reef": { cardId: 20, color: ["Blue", "Black"] },
  "multiversal passage": { cardId: 21, color: [] },
  "serra angel": { cardId: 22, color: ["White"] },
  "llanowar elves": { cardId: 23, color: ["Green"] },
  "wurmcoil engine": { cardId: 24, color: [] },
  "birds of paradise": { cardId: 25, color: ["Green"] },
  "sol ring": { cardId: 26, color: [] },
  pacifism: { cardId: 27, color: ["White"] },
  "baylen, the haymaker": { cardId: 28, color: ["Red", "Green", "White"] },
  "calming licid": { cardId: 29, color: ["White"] },
  "convulsing licid": { cardId: 30, color: ["Red"] },
  "faith's fetters": { cardId: 31, color: ["White"] },
  "tana, the bloodsower": { cardId: 32, color: ["Red", "Green"] },
  "tymna the weaver": { cardId: 33, color: ["White", "Black"] },
  "atraxa, praetors' voice": { cardId: 34, color: ["Green", "White", "Blue", "Black"] },
  "atraxa, grand unifier": { cardId: 35, color: ["Green", "White", "Blue", "Black"] },
};

function boardObject(
  key: keyof typeof database, id: number, owner: number,
  zone: "Battlefield" | "Hand" | "Library" | "Command" | "Exile" | "Graveyard" = "Battlefield",
  overrides: Record<string, unknown> = {},
) {
  const card = database[key];
  const identity = cardIdentities[key];
  const power = card.power === null ? null : Number(card.power);
  const toughness = card.toughness === null ? null : Number(card.toughness);
  return {
    ...nativeObjectDefaults,
    id, card_id: identity.cardId, owner, controller: owner, zone,
    name: card.name, base_name: card.name,
    card_types: card.card_type, base_card_types: card.card_type,
    mana_cost: card.mana_cost, base_mana_cost: card.mana_cost,
    power, base_power: power, toughness, base_toughness: toughness,
    defense: card.defense === null ? null : Number(card.defense),
    base_defense: card.defense === null ? null : Number(card.defense),
    loyalty: card.loyalty, base_loyalty: card.loyalty,
    color: identity.color, base_color: identity.color,
    keywords: card.keywords, base_keywords: card.keywords,
    abilities: card.abilities, base_abilities: card.abilities,
    trigger_definitions: card.triggers, base_trigger_definitions: card.triggers,
    static_definitions: card.static_abilities, base_static_definitions: card.static_abilities,
    replacement_definitions: card.replacements, base_replacement_definitions: card.replacements,
    counters: key === "invasion of kamigawa" ? { Defense: 4 } : {},
    timestamp: 1,
    ...overrides,
  };
}
const libraries = Array.from({ length: 8 }, (_, seat) => Array.from({ length: 20 }, (_, index) =>
  boardObject("forest", 200 + seat * 20 + index, seat, "Library")));

// Post-resolution Licids with payable termination costs, with or without
// the Invasion trigger on the stack. WASM projects the offers on restore.
function withLicids(state: ReturnType<typeof boardState>, count: number) {
  const licids = ([
    { key: "calming licid", color: "White" },
    { key: "convulsing licid", color: "Red" },
    { key: "calming licid", color: "White" },
    { key: "convulsing licid", color: "Red" },
    { key: "calming licid", color: "White" },
    { key: "convulsing licid", color: "Red" },
  ] as const).slice(0, count);
  const effects = licids.map(({ key, color }, index) => {
    const targetId = 102 + (index % 3);
    const source = boardObject(key, 141 + index, 0, "Battlefield", {
      tapped: true,
      attached_to: { type: "Object", data: targetId },
    });
    state.objects[source.id] = source;
    const target = { ...state.objects[targetId], attachments: [source.id] };
    state.objects[targetId] = target;
    state.battlefield.push(source.id);
    return {
      id: index + 1, source_id: source.id, source_name: source.name, controller: 0,
      timestamp: source.timestamp, duration: "UntilHostLeavesPlay",
      affected: { type: "SpecificObject", id: source.id },
      affected_recipient: { object_id: source.id, incarnation: 0 },
      modifications: [
        { type: "SetCardTypes", core_types: ["Enchantment"] },
        { type: "AddSubtype", subtype: "Aura" },
        { type: "AddKeyword", keyword: enchantCreature },
      ],
      end_permission: { group: index + 1, cost: { type: "Cost", generic: 0, shards: [color] } },
    };
  });
  return {
    ...state,
    players: state.players.map((player) => player.id === 0 ? {
      ...player,
      mana_pool: { mana: licids.map(({ color }, index) => ({
        color, source_id: 0, pip_id: index + 1, snow: false, restrictions: [],
      })) },
    } : player),
    transient_continuous_effects: effects,
    next_continuous_effect_id: count + 1,
    next_end_effect_group_id: count + 1,
  };
}

// Gyruda, Doom of Depths: a printed companion (CR 702.139), as the engine's CardFace.
const gyruda = {
  name: "Gyruda, Doom of Depths", mana_cost: { type: "Cost", generic: 4, shards: ["Blue", "Black"] },
  card_type: { supertypes: ["Legendary"], core_types: ["Creature"], subtypes: ["Demon"] },
  power: "6", toughness: "6", loyalty: null, defense: null,
  oracle_text: "Companion — Your starting deck contains only cards with even mana values. (If this card is your chosen companion, you may put it into your hand from outside the game for {3} any time you could cast a sorcery.)\nWhen Gyruda enters, each player mills four cards. Put a creature card with an even mana value from among the milled cards onto the battlefield under your control.",
  abilities: [], triggers: [], static_abilities: [], replacements: [], keywords: [],
};

// A declared companion outside the game and {3} in the pool: CR 702.139a's
// special action is offered at sorcery speed, in the same lane as the other offers.
function withCompanion(state: ReturnType<typeof boardState>) {
  return {
    ...state,
    players: state.players.map((player) => player.id === 0 ? {
      ...player,
      companion: { card: { card: gyruda, count: 1 }, used: false },
      mana_pool: { mana: ["White", "White", "Black"].map((color, index) => ({
        color, source_id: 0, pip_id: 90 + index, snow: false, restrictions: [],
      })) },
    } : player),
  };
}

// The measured floor board: seven distinct land groups, two support groups,
// commander, seven creature groups (one staggered pair), and one attached Aura.
// Use the shipped restore path and printed characteristics, not derived state.
function splitFloorBoard() {
  const state = boardState(8, false, "empty");
  const objects = libraries.flat();
  const creatureIds: number[][] = [];
  let id = 1000;
  const add = (key: keyof typeof database, owner: number, zone: "Battlefield" | "Hand" | "Graveyard" | "Exile" | "Command" = "Battlefield", overrides: Record<string, unknown> = {}) => {
    const object = boardObject(key, id++, owner, zone, { entered_battlefield_turn: 0, ...overrides });
    objects.push(object);
    return object;
  };
  for (let seat = 0; seat < 8; seat++) {
    for (const [key, tapped] of [
      ["island", true], ["swamp", false], ["forest", true], ["restless reef", false],
      ["multiversal passage", true], ["plains", false], ["mountain", false],
    ] as const) add(key, seat, "Battlefield", { tapped });
    const bears = add("grizzly bears", seat);
    const creatures = [
      bears, add("serra angel", seat), add("llanowar elves", seat, "Battlefield", { tapped: true }),
      add("wurmcoil engine", seat), add("birds of paradise", seat),
    ];
    for (let token = 0; token < 3; token++) {
      const cardTypes = { supertypes: [], core_types: ["Creature"], subtypes: ["Soldier"] };
      creatures.push(add("grizzly bears", seat, "Battlefield", {
        name: "Soldier", base_name: "Soldier", is_token: true, display_source: "Token",
        card_types: cardTypes, base_card_types: cardTypes,
        mana_cost: { type: "NoCost" }, base_mana_cost: { type: "NoCost" },
        color: ["White"], base_color: ["White"], power: token === 0 ? 3 : 1, base_power: 1,
        toughness: token === 0 ? 3 : 1, base_toughness: 1, counters: token === 0 ? { P1P1: 2 } : {},
      }));
    }
    add("sol ring", seat);
    add("pithing needle", seat);
    const aura = add("pacifism", seat, "Battlefield", { attached_to: { type: "Object", data: bears.id } });
    Object.assign(bears, { attachments: [aura.id] });
    creatureIds.push([...creatures.map(object => object.id), aura.id]);
    const hand = (seat === 0
      ? ["lightning bolt", "forest", "swamp", "island", "mountain", "plains", "serra angel"] as const
      : ["forest", "swamp", "island", "mountain", "grizzly bears"] as const).map(key => add(key, seat, "Hand").id);
    const graveyard = (["lightning bolt", "grizzly bears", "island"] as const).map(key => add(key, seat, "Graveyard").id);
    if (seat < 2) add("forest", seat, "Exile");
    add("baylen, the haymaker", seat, "Command", { is_commander: true });
    Object.assign(state.players[seat], { hand, graveyard, turns_taken: 3, life: [40, 33, 17, 5, 28, 21, 12, 9][seat] });
  }
  Object.assign(state, {
    objects: Object.fromEntries(objects.map(object => [object.id, object])),
    battlefield: objects.filter(object => object.zone === "Battlefield").map(object => object.id),
    exile: objects.filter(object => object.zone === "Exile").map(object => object.id),
    command_zone: objects.filter(object => object.zone === "Command").map(object => object.id),
    next_object_id: id, turn_number: 5,
  });
  return { state, creatureIds };
}

async function loadBoard(page: Page, {
  layout = "focused", cardSize = "medium", seats = 4, bands, withBattle = false, scene,
  display = "full_card", tapRotation = "mtga", motion = "reduced", auraCount = 0,
  attachmentZone = "lands", collapsedZone, summaryScale, railScale, widgets, opponentHudByTableSize, dismissedHints = [], commandZoneDisplay, restoredState, startAt = "board",
  logPanelLastChoice, licidCount, companion = false, language = "en", allHints = false,
}: {
  layout?: "focused" | "split"; cardSize?: CardSizePreference; seats?: 2 | 3 | 4 | 6 | 8; bands?: GridBands; withBattle?: boolean;
  scene?: ReviewScene;
  display?: "art_crop" | "full_card"; tapRotation?: "mtga" | "classic";
  motion?: "normal" | "reduced";
  auraCount?: number;
  attachmentZone?: AttachmentZone; collapsedZone?: "lands" | "support"; summaryScale?: number;
  railScale?: number;
  widgets?: Partial<Record<"opponentPiles" | "actionRail", WidgetOffset>>;
  opponentHudByTableSize?: Partial<Record<"oneVsOne" | "multiplayer", WidgetOffset>>;
  /** First-run rail hints already dismissed, so a later hint in the chain is wanted. */
  dismissedHints?: ReadonlyArray<"flow" | "sandbox" | "report">;
  commandZoneDisplay?: "inline" | "compact";
  logPanelLastChoice?: "open" | "closed";
  licidCount?: number;
  /** Seat 0 has a declared companion and three mana, so the engine offers "Companion to Hand". */
  companion?: boolean;
  language?: "en" | "de";
  /** Leaves every first-run hint wanted, so they can take each other's place. */
  allHints?: boolean;
  restoredState?: object;
  startAt?: "menu" | "board";
} = {}) {
  // These tests follow one hint: the first not named as dismissed. A hint with no room is passed over for the next one,
  // so the later ones are dismissed too.
  const wantedHint = (["flow", "sandbox", "report"] as const).findIndex((hint) => !dismissedHints.includes(hint));
  if (!allHints) dismissedHints = [...dismissedHints, ...(["flow", "sandbox", "report"] as const).slice(wantedHint + 1)];
  await page.emulateMedia({ reducedMotion: motion === "normal" ? "no-preference" : "reduce" });
  await page.route("**/card-data.json", (route) => route.fulfill({ json: database }));
  await page.route("**/scryfall-data.json", (route) => route.fulfill({ json: {} }));
  await page.route("**/scryfall-sets.json", (route) => route.fulfill({ json: {} }));
  await page.addInitScript(({ layout, cardSize, bands, scene, display, tapRotation, motion, collapsedZone, summaryScale, railScale, widgets, opponentHudByTableSize, dismissedHints, commandZoneDisplay, logPanelLastChoice, language }) => {
    if (localStorage.getItem("phase-preferences") !== null) return;
    localStorage.setItem("phase-preferences", JSON.stringify({
      version: 41,
      state: {
        language, cardSize, multiplayerBoardLayout: layout,
        multiplayerSplitLayoutNudgeDismissed: true, animationSpeedMultiplier: motion === "normal" ? 1 : 0,
        battlefieldCardDisplay: display, tapRotation,
        cardPreviewMode: "side", boardBackground: "none", nativeEngineEnabled: false,
        ...(scene ? { priorityPassingMode: scene === "held-response" ? "SkipLowUseWindows" : "FullControl" } : {}),
        ...(dismissedHints.includes("flow") ? { dismissedFlowHelpNudge: true } : {}),
        ...(dismissedHints.includes("sandbox") ? { dismissedSandboxToolsNudge: true } : {}),
        ...(dismissedHints.includes("report") ? { dismissedReportCardNudge: true } : {}),
        ...(collapsedZone ? { [collapsedZone === "lands" ? "collapseLands" : "collapseSupport"]: "on" } : {}),
        ...(commandZoneDisplay ? { commandZoneDisplay } : {}),
        ...(logPanelLastChoice ? { logPanelLastChoice } : {}),
        ...(bands || summaryScale !== undefined || railScale !== undefined || widgets || opponentHudByTableSize ? { flexLayout: {
          ...(bands ? { gridBands: bands } : {}),
          ...(widgets ? { widgets } : {}),
          ...(opponentHudByTableSize ? { opponentHudByTableSize } : {}),
          ...(summaryScale !== undefined || railScale !== undefined ? { scales: {
            ...(summaryScale !== undefined ? { summaryTile: summaryScale } : {}),
            ...(railScale !== undefined ? { actionRail: railScale } : {}),
          } } : {}),
        } } : {}),
      },
    }));
  }, { layout, cardSize, bands, scene, display, tapRotation, motion, collapsedZone, summaryScale, railScale, widgets, opponentHudByTableSize, dismissedHints, commandZoneDisplay, logPanelLastChoice, language });
  await page.goto("/");
  if (startAt === "menu") return;
  await page.getByRole("button", { name: language === "de" ? "Spielzustand laden" : "Load Game State", exact: true }).click();
  const restored = restoredState ?? (scene === "linked-exile" ? linkedSave : scene === "dock-badges" ? dockSave : null);
  const state = boardState(seats, withBattle, scene, auraCount, attachmentZone);
  const loaded = licidCount ? withLicids(state, licidCount) : state;
  await page.getByRole("textbox").fill(JSON.stringify(restored ?? (companion ? withCompanion(loaded) : loaded)));
  await page.getByRole("button", { name: language === "de" ? "Laden" : "Load", exact: true }).click();
  await expect(page.getByTestId("player-area-0")).toBeVisible();
}

async function changeCardSize(page: Page, cardSize: CardSizePreference) {
  await page.evaluate((cardSize) => {
    const value: unknown = JSON.parse(localStorage.getItem("phase-preferences") ?? "null");
    if (!value || typeof value !== "object" || !("state" in value)
      || !value.state || typeof value.state !== "object") throw new Error("No saved preferences");
    Object.assign(value.state, { cardSize });
    localStorage.setItem("phase-preferences", JSON.stringify(value));
  }, cardSize);
  await page.reload();
  await expect.poll(() => page.evaluate(() =>
    Number(document.documentElement.style.getPropertyValue("--card-size-scale")),
  )).toBe(cardSize === "small" ? 0.8 : cardSize === "large" ? 1.25 : 1);
}

for (const layout of ["focused", "split"] as const) {
  for (const cardSize of ["small", "medium", "large"] as const) {
    test(`${layout}, ${cardSize}: painted board scales on resize without changing saved bands`, async ({ page }) => {
      await page.setViewportSize({ width: 1920, height: 1080 });
      await loadBoard(page, { layout, cardSize, bands: { top: { pct: 8, pxCap: 60 }, bottom: { pct: 30, pxCap: 240 } } });
      const area = page.getByTestId("player-area-0");
      await expect(area).toBeVisible();
      const card = area.locator('[data-permanent-card="101"]');
      // Measure the painted CardImage face, not inline-wrapper baseline space.
      // Loading, image and art-fallback faces all consume the same dimensions.
      const creatureFace = card.locator('[class*="h-[var(--card-h)]"]').first();
      await expect(card).toBeVisible();
      const grid = area.locator('xpath=ancestor::*[contains(@style, "grid-template-rows")][1]');
      const readings = [];
      let referenceHandWidth = 0;
      let referencePreviewWidth = 0;
      for (const viewport of [
        { width: 1920, height: 1080 }, { width: 2560, height: 1440 },
        { width: 3840, height: 2160 }, { width: 844, height: 390 },
        { width: 390, height: 844 },
      ]) {
        await page.setViewportSize(viewport);
        const scale = Math.max(1, Math.min(viewport.width / 1920, viewport.height / 1080));
        await expect.poll(() => page.evaluate(() => Number(document.documentElement.style.getPropertyValue("--screen-scale")))).toBeCloseTo(scale);
        const compact = viewport.height < 500;
        await expect.poll(() => grid.evaluate((element, { layout, scale, compact }) => {
          const css = getComputedStyle(element);
          const height = element.getBoundingClientRect().height - parseFloat(css.paddingTop) - parseFloat(css.paddingBottom);
          const rows = css.gridTemplateRows.split(" ").map(Number.parseFloat);
          return Math.max(
            Math.abs(rows[0] - (layout === "split" ? 0 : Math.min(height * 0.08, compact ? Infinity : 60 * scale))),
            Math.abs(rows[2] - Math.min(height * 0.3, compact ? Infinity : 240 * scale)),
          );
        }, { layout, scale, compact })).toBeLessThan(0.6);
        const bounds = await grid.evaluate((element) => {
          const css = getComputedStyle(element);
          const rect = element.getBoundingClientRect();
          return {
            height: rect.height - parseFloat(css.paddingTop) - parseFloat(css.paddingBottom),
            rows: css.gridTemplateRows.split(" ").map(Number.parseFloat),
          };
        });
        expect(bounds.rows[0]).toBeCloseTo(layout === "split" ? 0 : Math.min(bounds.height * 0.08, compact ? Infinity : 60 * scale), 0);
        expect(bounds.rows[2]).toBeCloseTo(Math.min(bounds.height * 0.3, compact ? Infinity : 240 * scale), 0);
        if (viewport.width >= 1920) {
          // One creature, no own lands/support: the live lane has room to reach
          // the ceiling. A constant 150px ceiling fails at 1440p and 4K.
          await expect.poll(async () => (await creatureFace.boundingBox())?.height ?? 0).toBeCloseTo(150 * scale, 0);
        }
        const face = await creatureFace.boundingBox();
        expect(face).not.toBeNull();
        expect(face!.height).toBeGreaterThan(0);
        const hand = page.locator("[data-hand-card]").first();
        await expect(hand).toBeVisible();
        const handBox = await hand.boundingBox();
        expect(handBox).not.toBeNull();
        if (viewport.width === 1920) referenceHandWidth = handBox!.width;
        if (viewport.width === 2560) expect(handBox!.width).toBeGreaterThan(referenceHandWidth * 1.2);
        if (viewport.width === 3840) expect(handBox!.width).toBeGreaterThan(referenceHandWidth * 1.8);
        let previewBox = null;
        if (viewport.width >= 1920) {
          await card.hover();
          const preview = page.locator("[data-card-preview]");
          await expect(preview).toBeVisible();
          const image = preview.getByRole("img", { name: "Grizzly Bears", exact: true }).first();
          await expect(image).toBeVisible();
          previewBox = await image.boundingBox();
          expect(previewBox).not.toBeNull();
          if (viewport.width === 1920) referencePreviewWidth = previewBox!.width;
          if (viewport.width === 2560) expect(previewBox!.width).toBeGreaterThan(referencePreviewWidth * 1.2);
          if (viewport.width === 3840) expect(previewBox!.width).toBeGreaterThan(referencePreviewWidth * 1.8);
          expect(previewBox!.x).toBeGreaterThanOrEqual(0);
          expect(previewBox!.y).toBeGreaterThanOrEqual(0);
          expect(previewBox!.x + previewBox!.width).toBeLessThanOrEqual(viewport.width);
          expect(previewBox!.y + previewBox!.height).toBeLessThanOrEqual(viewport.height);
          if (viewport.width === 2560 || viewport.width === 3840) {
            await page.keyboard.down("Alt");
            const parsed = preview.locator("[data-card-hover]").filter({ hasText: "Engine Parse" });
            await expect(parsed).toBeVisible();
            await expect(image).not.toBeVisible();
            const parsedBox = await parsed.boundingBox();
            expect(parsedBox).not.toBeNull();
            expect(parsedBox!.width).toBeCloseTo(previewBox!.width, 0);
            await page.keyboard.up("Alt");
            // Alt is press-to-toggle; releasing it does not restore the art.
            await page.keyboard.press("Alt");
            await expect(image).toBeVisible();
          }
          await page.mouse.move(0, 0);
          await expect(preview).not.toBeVisible();
        }
        readings.push({ viewport, scale, rows: bounds.rows, creature: face, hand: handBox, preview: previewBox });
      }
      // Browser coverage is resize-only. Visibility without resize delivery is
      // discriminated by GamePage.screenScale.test.tsx, not by tab switching.
      await page.setViewportSize({ width: 3840, height: 2160 });
      await expect.poll(() => page.evaluate(() => document.documentElement.style.getPropertyValue("--screen-scale"))).toBe("2");
      await expect.poll(async () => grid.evaluate((element) => Number.parseFloat(getComputedStyle(element).gridTemplateRows.split(" ")[2]))).toBe(480);
      const saved = await page.evaluate(() => {
        const value: unknown = JSON.parse(localStorage.getItem("phase-preferences") ?? "null");
        if (!value || typeof value !== "object" || !("state" in value)
          || !value.state || typeof value.state !== "object" || !("flexLayout" in value.state)
          || !value.state.flexLayout || typeof value.state.flexLayout !== "object"
          || !("gridBands" in value.state.flexLayout)) throw new Error("No saved grid bands");
        return value.state.flexLayout.gridBands;
      });
      expect(saved).toEqual({ top: { pct: 8, pxCap: 60 }, bottom: { pct: 30, pxCap: 240 } });
      if (layout === "split") {
        await expect.poll(() => page.getByTestId("player-area-1").evaluate((element) =>
          Number(getComputedStyle(element).getPropertyValue("--card-size-scale")),
        )).toBe(0.62);
      }
      await page.getByRole("button", { name: "Game menu", exact: true }).click();
      await page.getByRole("button", { name: "Main Menu", exact: true }).click();
      await expect(area).not.toBeVisible();
      expect(await page.evaluate(() => document.documentElement.style.getPropertyValue("--screen-scale"))).toBe("");
      await test.info().attach("painted-bounds.json", { body: JSON.stringify(readings, null, 2), contentType: "application/json" });
    });
  }
}

test("eight-seat crowded split keeps wrapped creatures and summary chrome growing", async ({ page }) => {
  await page.setViewportSize({ width: 1920, height: 1080 });
  await loadBoard(page, { seats: 8, layout: "split", scene: "crowded", display: "art_crop" });
  const area = page.getByTestId("player-area-1");
  const face = area.locator('[data-permanent-card="102"]');
  const summary = area.getByRole("button", { name: /^Open lands drawer/ });
  const measure = async () => ({
    // The painted height: a seat zoom shrinks the face without changing its CSS height.
    face: await face.evaluate(element => element.getBoundingClientRect().height),
    summary: (await summary.boundingBox())!,
    label: await summary.locator(":scope > span:first-child > span:first-child").evaluate(element => {
      let zoom = 1;
      for (let parent: Element | null = element; parent; parent = parent.parentElement) zoom *= Number(getComputedStyle(parent).zoom) || 1;
      return parseFloat(getComputedStyle(element).fontSize) * zoom;
    }),
  });
  await expect(summary).toBeVisible();
  await page.waitForTimeout(1200);
  const menu = page.getByRole("button", { name: "Game menu", exact: true });
  const referenceMenu = (await menu.boundingBox())!;
  const reference = await measure();
  for (const viewport of [{ width: 2560, height: 1440 }, { width: 3840, height: 2160 }]) {
    await page.setViewportSize(viewport);
    const scale = viewport.height / 1080;
    await expect.poll(async () => (await measure()).label).toBeCloseTo(reference.label * scale, 1);
    await page.waitForTimeout(1200);
    const current = await measure();
    expect(current.face).toBeGreaterThanOrEqual(reference.face * scale - 1);
    expect(Math.abs(current.summary.height - reference.summary.height * scale)).toBeLessThan(1);
    expect((await menu.boundingBox())!.width).toBeCloseTo(referenceMenu.width * scale, 0);
  }
});

test("eight-seat crowded split at 1440p keeps a 79px creature floor on the measured board", async ({ page }) => {
  await page.setViewportSize({ width: 2560, height: 1440 });
  const { state, creatureIds } = splitFloorBoard();
  await loadBoard(page, { seats: 8, layout: "split", display: "art_crop", restoredState: state });
  // Main's measured unrotated face height for this board is 85px. Include the
  // attached Aura and staggered copies: seven opponents × nine rendered faces.
  for (let seat = 1; seat < 8; seat++) {
    const area = page.getByTestId(`player-area-${seat}`);
    const cards = area.locator("[data-permanent-card]");
    await expect(cards).toHaveCount(11); // nine creature/Aura faces + two support
    const selectors = creatureIds[seat].map(id => `[data-permanent-card="${id}"]`).join(",");
    const faces = area.locator(selectors);
    await expect(faces).toHaveCount(9);
    await expect.poll(() => faces.evaluateAll(elements =>
      Math.min(...elements.map(element => parseFloat(getComputedStyle(element).height))),
    )).toBeGreaterThanOrEqual(79); // main's 85px, less what the hand's band floor (241px, main's is 200px) takes at 1440p
    const header = page.getByTestId(`opponent-seat-header-${seat}`);
    // The header follows the screen scale as on main (3.5rem at 1x): 56px * 4/3 at 1440p.
    await expect.poll(async () => (await header.boundingBox())?.height ?? 0).toBeCloseTo(56 * 2560 / 1920, 0);
  }
});

test("eight-seat split: every opponent header keeps main's size, 56px at 1080p and 112px at 4K", async ({ page }) => {
  await page.setViewportSize({ width: 1920, height: 1080 });
  await loadBoard(page, { seats: 8, layout: "split", scene: "zone-counts" });
  const heights = () => page.locator("[data-testid^='opponent-seat-header-']").evaluateAll((headers) =>
    headers.map((header) => Math.round(header.getBoundingClientRect().height)));
  await expect.poll(heights).toEqual(Array.from({ length: 7 }, () => 56));
  await page.setViewportSize({ width: 3840, height: 2160 });
  await expect.poll(heights).toEqual(Array.from({ length: 7 }, () => 112));
});

// Two Auras on a permanent of each side, with other permanents beside it. The fan opens when its host is selected.
function fannedBoard() {
  const state = boardState(2, false, undefined, 2);
  const add = (object: ReturnType<typeof boardObject>) => {
    state.objects[object.id] = object;
    state.battlefield.push(object.id);
  };
  add(boardObject("darksteel citadel", 112, 1));
  add(boardObject("serra angel", 801, 0));
  add(boardObject("wurmcoil engine", 802, 0));
  for (const id of [811, 812]) add(boardObject("pacifism", id, 0, "Battlefield", { attached_to: { type: "Object", data: 101 } }));
  Object.assign(state.objects[101], { attachments: [811, 812] });
  state.next_object_id = 900;
  return state;
}

/** The room between a permanent's furthest paint (its own face, or its fan) and the next permanent in its row, in screen px. */
const roomBesideFan = (page: Page, hostId: number) => page.evaluate((hostId) => {
  const host = document.querySelector<HTMLElement>(`[data-permanent-card="${hostId}"]`)!;
  const box = host.getBoundingClientRect();
  const reach = Math.max(box.right, ...Array.from(host.querySelectorAll("[data-attach-peek]"), (peek) => peek.getBoundingClientRect().right));
  const next = Array.from(host.closest("[data-battlefield-row]")!.querySelectorAll("[data-permanent-card]"))
    .filter((card) => !host.contains(card) && !card.parentElement!.closest("[data-permanent-card]"))
    .map((card) => ({ id: card.getAttribute("data-permanent-card"), rect: card.getBoundingClientRect() }))
    .filter(({ rect }) => rect.left > box.left && rect.top < box.bottom && rect.bottom > box.top)
    .sort((a, b) => a.rect.left - b.rect.left)[0];
  if (!next) throw new Error(`Nothing beside permanent ${hostId}`);
  // What a click just inside the next permanent's left edge lands on.
  const hit = document.elementFromPoint(next.rect.left + 3, next.rect.top + next.rect.height / 2);
  return {
    room: next.rect.left - reach, fanned: reach - box.right,
    takesItsClick: hit?.closest("[data-permanent-card]")?.getAttribute("data-permanent-card") === next.id,
  };
}, hostId);

for (const display of ["art_crop", "full_card"] as const) {
  for (const { side, hostId } of [{ side: "the viewer's creature", hostId: 101 }, { side: "the opponent's land", hostId: 111 }]) {
    test(`4K ${display}: the Auras fanned out from ${side} stay clear of the next permanent`, async ({ page }, testInfo) => {
      await page.setViewportSize({ width: 1920, height: 1080 });
      await loadBoard(page, { seats: 2, display, restoredState: fannedBoard() });
      const host = page.locator(`[data-permanent-card="${hostId}"]`);
      await expect(host).toBeVisible({ timeout: 30_000 });
      await host.click({ position: { x: 10, y: 20 } });
      await page.mouse.move(0, 0);
      await expect(host).toHaveAttribute("data-fan", "true");
      await page.waitForTimeout(1500);
      const small = await roomBesideFan(page, hostId);
      expect(small.fanned).toBeGreaterThan(20);
      expect(small.room).toBeGreaterThanOrEqual(0);
      // The window grows and shrinks with the fan still open: the room follows the size the fan is painted at.
      await page.setViewportSize({ width: 3840, height: 2160 });
      await page.waitForTimeout(1500);
      await expect(host).toHaveAttribute("data-fan", "true");
      const large = await roomBesideFan(page, hostId);
      await testInfo.attach("room", { body: JSON.stringify({ small, large }), contentType: "application/json" });
      expect(large.fanned).toBeGreaterThan(small.fanned);
      expect(large.room).toBeGreaterThanOrEqual(0);
      expect(large.takesItsClick).toBe(true);
      await page.setViewportSize({ width: 1920, height: 1080 });
      await page.waitForTimeout(1500);
      const again = await roomBesideFan(page, hostId);
      expect(Math.abs(again.room - small.room)).toBeLessThan(1);
      // The room alone would pass with a fan and a margin that both kept the 4K size.
      expect(Math.abs(again.fanned - small.fanned)).toBeLessThan(1);
    });
  }
}

test("1080p to 4K and back: a full creature row makes room for the fan it paints, and no card leaves the row", async ({ page }) => {
  const state = fannedBoard();
  // Enough different creatures that the row's width, not its height, sets their size.
  for (let index = 0; index < 8; index++) {
    const id = 820 + index;
    state.objects[id] = boardObject("grizzly bears", id, 0, "Battlefield", { counters: { P1P1: index + 1 } });
    state.battlefield.push(id);
  }
  await page.setViewportSize({ width: 1920, height: 1080 });
  await loadBoard(page, { seats: 2, display: "art_crop", restoredState: state });
  const host = page.locator('[data-permanent-card="101"]');
  await expect(host).toBeVisible({ timeout: 30_000 });
  const measure = () => host.evaluate((element) => {
    const row = element.closest("[data-battlefield-row]")!;
    const box = row.getBoundingClientRect();
    const cards = Array.from(row.querySelectorAll("[data-permanent-card]"))
      .filter((card) => !card.parentElement!.closest("[data-permanent-card]")).map((card) => card.getBoundingClientRect());
    return {
      cards: cards.length, width: element.getBoundingClientRect().width,
      lines: new Set(cards.map((card) => Math.round(card.bottom))).size,
      spill: Math.max(...cards.map((card) => Math.max(box.left - card.left, card.right - box.right))),
    };
  });
  await page.waitForTimeout(1500);
  const before = await measure();
  expect(before).toMatchObject({ cards: 11, lines: 1 });
  await host.click({ position: { x: 10, y: 20 } });
  await page.mouse.move(0, 0);
  await expect(host).toHaveAttribute("data-fan", "true");
  await page.waitForTimeout(1500);
  const small = await measure();
  expect(small.width, "the row was full").toBeLessThan(before.width);
  // The fan stays open while the window grows and shrinks: each time, the row sizes its cards for the fan as it is painted now.
  for (const [width, height] of [[1920, 1080], [3840, 2160], [1920, 1080]] as const) {
    await page.setViewportSize({ width, height });
    await page.waitForTimeout(1500);
    await expect(host).toHaveAttribute("data-fan", "true");
    const after = await measure();
    expect(after.lines).toBe(1);
    expect(after.spill).toBeLessThanOrEqual(0.5);
    const beside = await roomBesideFan(page, 101);
    expect(beside.room).toBeGreaterThanOrEqual(0);
    expect(beside.takesItsClick).toBe(true);
    if (width === 1920) expect(Math.abs(after.width - small.width), "the 1080p size").toBeLessThan(0.5);
    else expect(after.width).toBeGreaterThan(small.width);
  }
});

// Nightveil Specter attacked and connected, so it is tapped and holds the cards it exiled; two Pacifisms were then cast on it.
// One exiled card peeks out less far than the open fan, and three peek out farther.
for (const { side, seat, exiledIds } of [
  { side: "the viewer's", seat: 0, exiledIds: [890] },
  { side: "the opponent's", seat: 1, exiledIds: [890] },
  { side: "the viewer's", seat: 0, exiledIds: [890, 891, 892] },
  { side: "the opponent's", seat: 1, exiledIds: [890, 891, 892] },
]) {
  test(`4K: ${side} tapped Nightveil Specter keeps its fanned Auras and its exiled cards (${exiledIds.length}) in the row`, async ({ page }) => {
    const state = boardState(2, false, undefined, 0);
    const exiled = exiledIds.map((id) => boardObject("forest", id, 1 - seat, "Exile"));
    const specter = boardObject("nightveil specter", 800, seat, "Battlefield", { tapped: true, attachments: [811, 812] });
    const auras = [811, 812].map((id) => boardObject("pacifism", id, 0, "Battlefield", { attached_to: { type: "Object", data: 800 } }));
    for (const object of [specter, ...auras, ...exiled]) state.objects[object.id] = object;
    state.battlefield.push(800, 811, 812);
    state.exile.push(...exiledIds);
    Object.assign(state, { exile_links: exiledIds.map((exiled_id) => ({ exiled_id, source_id: 800, kind: "TrackedBySource" })), next_object_id: 900 });
    await page.setViewportSize({ width: 3840, height: 2160 });
    await loadBoard(page, { seats: 2, display: "art_crop", tapRotation: "classic", restoredState: state });
    const host = page.locator('[data-permanent-card="800"]');
    await expect(host).toHaveAttribute("data-tap-angle", "90", { timeout: 30_000 });
    await expect(page.locator('[data-exile-ghost="890"]')).toBeVisible();
    /** How far each paints below the turned card, and how much of the row is left below the lowest of them, in screen px. */
    const below = () => host.evaluate((element) => {
      const bottom = (target: Element) => target.getBoundingClientRect().bottom;
      const face = bottom(element);
      const fan = Math.max(face, ...Array.from(element.querySelectorAll("[data-attach-peek] [data-permanent-card]"), (card) => bottom(card))) - face;
      const exiled = Math.max(...Array.from(element.querySelectorAll("[data-exile-ghost]"), (ghost) => bottom(ghost))) - face;
      return { fan, exiled, spare: bottom(element.closest("[data-battlefield-row]")!) - face - Math.max(fan, exiled) };
    });
    await page.waitForTimeout(1500);
    const closed = await below();
    expect(closed.exiled).toBeGreaterThan(10);
    expect(closed.spare).toBeGreaterThanOrEqual(0);
    await host.click();
    await page.mouse.move(0, 0);
    await expect(host).toHaveAttribute("data-fan", "true");
    await page.waitForTimeout(1500);
    // Selecting the host opens its exiled cards too.
    await expect(host.locator("[data-exile-ghost]")).toHaveCount(exiledIds.length);
    const open = await below();
    // The quarter turn swings the fan's sideways peek down, past one exiled card that peeks out below but not past three.
    if (exiledIds.length === 1) expect(open.fan).toBeGreaterThan(open.exiled);
    else expect(open.exiled).toBeGreaterThan(open.fan);
    // The row keeps its room for the tap's swing below whichever paints lowest, as it did before the fan opened.
    expect(open.spare).toBeGreaterThanOrEqual(closed.spare - 0.5);
  });
}

for (const [width, height, scale] of [[1920, 1080, 1], [3840, 2160, 2]] as const) {
  test(`${width}x${height}: a creature's attachment count stays between its smallest and largest size`, async ({ page }) => {
    await page.setViewportSize({ width, height });
    await loadBoard(page, { seats: 2, display: "full_card", cardSize: "small", restoredState: fannedBoard() });
    // It stands on the host while its Auras are fanned out.
    const host = page.locator('[data-permanent-card="101"]');
    await expect(host).toBeVisible({ timeout: 30_000 });
    await host.click({ position: { x: 10, y: 20 } });
    const count = page.getByRole("button", { name: "View Grizzly Bears's 2 attached cards", exact: true });
    await expect(count).toBeVisible();
    await expect.poll(async () => (await count.boundingBox())!.width).toBeGreaterThanOrEqual(20 * scale - 0.5);
    expect((await count.boundingBox())!.width).toBeLessThanOrEqual(28 * scale + 0.5);
    expect(await count.evaluate((element) => parseFloat(getComputedStyle(element).fontSize))).toBeGreaterThanOrEqual(12 * scale - 0.1);
  });
}

test("a pile's count keeps its size at 4K when the pile opens", async ({ page }) => {
  const state = boardState(2);
  for (const id of [801, 802]) {
    state.objects[id] = boardObject("grizzly bears", id, 0);
    state.battlefield.push(id);
  }
  state.next_object_id = 900;
  await page.setViewportSize({ width: 3840, height: 2160 });
  await loadBoard(page, { seats: 2, display: "art_crop", restoredState: state });
  const area = page.getByTestId("player-area-0");
  const closed = area.getByRole("button", { name: "Expand Grizzly Bears group", exact: true });
  await expect(closed).toBeVisible({ timeout: 30_000 });
  await expect.poll(async () => (await closed.boundingBox())!.width).toBeCloseTo(40, 0);
  await closed.click();
  const open = area.getByRole("button", { name: "Collapse Grizzly Bears group", exact: true });
  await expect.poll(async () => (await open.boundingBox())?.width ?? 0).toBeCloseTo(40, 0);
});

test("2 seats: action buttons and life plate grow with a 4K window", async ({ page }) => {
  await page.setViewportSize({ width: 1920, height: 1080 });
  await loadBoard(page, { seats: 2 });
  const height = async (selector: string) => (await page.locator(selector).first().boundingBox())?.height ?? 0;
  const parts = ["[data-corner-controls]", "[data-player-hud]"] as const;
  await expect.poll(async () => await height(parts[0])).toBeGreaterThan(0);
  const before = { rail: await height(parts[0]), hud: await height(parts[1]) };
  await page.setViewportSize({ width: 3840, height: 2160 });
  // The plate grows with the 2x reference scale; the corner column grows more
  // gently (1 + 0.6 of the extra), so its buttons do not crowd a large screen.
  await expect.poll(async () => (await height(parts[0])) / before.rail).toBeCloseTo(1.6, 1);
  await expect.poll(async () => (await height(parts[1])) / before.hud).toBeCloseTo(2, 1);
});

test.describe("tablet chrome hit areas", () => {
  test.use({ hasTouch: true });

  for (const display of ["full_card", "art_crop"] as const) {
    test(`${display}: tablet count and collapse keep their anchors and yield to nearby cards`, async ({ page }) => {
      await page.setViewportSize({ width: 820, height: 1180 });
      await loadBoard(page, { layout: "split", scene: "pair", display });
      expect(await page.evaluate(() => matchMedia("(pointer: coarse)").matches)).toBe(true);
      const area = page.getByTestId("player-area-3");
      const group = area.locator("[data-board-surface]")
        .filter({ has: page.locator('[data-permanent-card="104"]') })
        .filter({ has: page.locator('[data-permanent-card="173"]') }).last();
      const count = group.getByRole("button", { name: "Expand Grizzly Bears group", exact: true });
      // Capture the baseline after the initial shared-layout scale reaches its
      // CSS face size, not a frame partway through mounting the loaded board.
      await expect.poll(() => area.locator('[data-permanent-card="104"]').evaluate((element) => {
        const box = element.getBoundingClientRect();
        const css = getComputedStyle(element);
        return Math.max(Math.abs(box.width - parseFloat(css.width)), Math.abs(box.height - parseFloat(css.height)));
      })).toBeLessThan(0.05);
      // The seat takes its fitted size a moment after the cards mount: the baseline is where the card comes to rest.
      let resting = "";
      await expect.poll(async () => {
        const now = JSON.stringify(await area.locator('[data-permanent-card="104"]').boundingBox());
        const still = now === resting;
        resting = now;
        return still;
      }, { intervals: [1_000] }).toBe(true);
      const before = await area.locator('[data-permanent-card="104"]').boundingBox();
      expect(before).not.toBeNull();

      async function tapCountExtension(button: Locator) {
        await expect(button).toBeVisible();
        expect(await button.evaluate((element) => getComputedStyle(element).position)).toBe("absolute");
        const control = (await button.boundingBox())!;
        const parent = (await group.boundingBox())!;
        expect(control.x).toBeCloseTo(parent.x + 4, 0);
        expect(control.y).toBeCloseTo(parent.y + 4, 0);
        const point = { x: control.x + control.width + 3, y: control.y + control.height / 2 };
        expect(await button.evaluate((element, point) =>
          element.contains(document.elementFromPoint(point.x, point.y)), point)).toBe(true);
        await page.touchscreen.tap(point.x, point.y);
      }

      await tapCountExtension(count);
      const collapse = group.getByRole("button", { name: "Collapse Grizzly Bears group", exact: true });
      await expect(collapse).toBeVisible();
      const cards = group.locator("[data-permanent-card]");
      await expect(cards).toHaveCount(2);
      // Expansion reparents layoutId cards through a Framer layout transition.
      // Wait for separated faces; the flex group may wrap in a narrow pane.
      await expect.poll(() => cards.evaluateAll((elements) => {
        const boxes = elements.map((element) => element.getBoundingClientRect());
        const overlapX = Math.min(boxes[0].right, boxes[1].right) - Math.max(boxes[0].left, boxes[1].left);
        const overlapY = Math.min(boxes[0].bottom, boxes[1].bottom) - Math.max(boxes[0].top, boxes[1].top);
        return Math.min(overlapX, overlapY);
      })).toBeLessThanOrEqual(0);
      for (const { card, anchor } of [
        { card: cards.nth(1), anchor: "corner" },
        { card: area.locator('[data-permanent-card="113"]'), anchor: "centre" },
      ] as const) {
        await expect(card).toBeVisible();
        const point = await card.evaluate((element, anchor) => {
          const box = element.getBoundingClientRect();
          // The land is tapped: its rotated bounding-box corner is not paint.
          return anchor === "corner"
            ? { x: box.left + 2, y: box.top + 6 }
            : { x: box.left + box.width / 2, y: box.top + box.height / 2 };
        }, anchor);
        expect(await card.evaluate((element, point) =>
          element.contains(document.elementFromPoint(point.x, point.y)), point)).toBe(true);
        await page.touchscreen.tap(point.x, point.y);
        // The card opens its touch preview, not the group's collapse action.
        await expect(page.locator("[data-card-preview]")).toBeVisible();
        await expect(collapse).toBeVisible();
        // Touch previews dismiss on their backdrop, not the action-cancel key.
        await page.touchscreen.tap(2, 2);
        await expect(page.locator("[data-card-preview]")).not.toBeVisible();
      }
      await tapCountExtension(collapse);
      await expect(count).toBeVisible();
      await expect.poll(() => area.locator('[data-permanent-card="104"]').boundingBox()).toEqual({
        x: expect.closeTo(before!.x, 0),
        y: expect.closeTo(before!.y, 0),
        width: expect.closeTo(before!.width, 0),
        height: expect.closeTo(before!.height, 0),
      });
    });
  }

  test("tablet pile extensions open their own zones without stretching the pile face", async ({ page }) => {
    await page.setViewportSize({ width: 820, height: 1180 });
    await loadBoard(page, { layout: "split", scene: "zone-counts" });
    const pane = page.getByTestId("opponent-seat-pane-3");
    for (const zone of ["exile", "graveyard"] as const) {
      const pile = pane.locator(`[data-${zone}-pile]`);
      let point = { x: 0, y: 0 };
      await expect.poll(async () => {
        const box = (await pile.boundingBox())!;
        expect(box.height).toBeLessThan(44);
        point = { x: box.x + box.width / 2, y: box.y + box.height + 1 };
        return pile.evaluate((element, point) =>
          element.contains(document.elementFromPoint(point.x, point.y)), point);
      }).toBe(true);
      await page.touchscreen.tap(point.x, point.y);
      await expect(page.getByRole("dialog", { name: new RegExp(zone, "i") })).toBeVisible();
      await page.keyboard.press("Escape");
      await expect(page.getByRole("dialog", { name: new RegExp(zone, "i") })).not.toBeVisible();
    }
  });

  test("tablet card hit areas do not cover the nested attachment control", async ({ page }) => {
    await page.setViewportSize({ width: 820, height: 1180 });
    await loadBoard(page, { layout: "split", scene: "tapped", auraCount: 4, display: "art_crop" });
    const host = page.getByTestId("player-area-3").locator('[data-permanent-card="113"]');
    const control = host.getByRole("button", { name: /Show \d+ hidden attached cards?/ });
    await expect(control).toBeVisible();
    const box = (await control.boundingBox())!;
    const point = { x: box.x + box.width / 2, y: box.y + box.height / 2 };
    expect(await control.evaluate((element, point) =>
      element.contains(document.elementFromPoint(point.x, point.y)), point)).toBe(true);
    await page.touchscreen.tap(point.x, point.y);
    await expect(page.locator("[data-attachment-fan]")).toBeVisible();
  });
});

for (const seats of [4, 8] as const) test(`${seats} seats: 4K split pile counts clear the exile label and adjacent library edge`, async ({ page }) => {
  await page.setViewportSize({ width: 3840, height: 2160 });
  await loadBoard(page, { seats, layout: "split", scene: "zone-counts" });
  const pane = page.getByTestId(`opponent-seat-pane-${seats - 1}`);
  const exile = pane.locator("[data-exile-pile]");
  const label = (await exile.getByText("Exile", { exact: true }).boundingBox())!;
  const count = (await exile.locator(":scope > div").last().boundingBox())!;
  expect(count.height).toBe(seats === 8 ? 20 : 40);
  expect(label.y + label.height).toBeLessThan(count.y);
  const library = pane.locator("[data-library-pile] button");
  await expect(library).toBeEnabled();
  const box = (await library.boundingBox())!;
  // The reviewed 40px count covered this bottom-left strip of the library.
  const point = { x: box.x + 2, y: box.y + box.height - 4 };
  expect(await library.evaluate((element, point) =>
    element.contains(document.elementFromPoint(point.x, point.y)), point)).toBe(true);
  await page.mouse.click(point.x, point.y);
  await expect(page.getByRole("dialog", { name: /Library/i })).toBeVisible();
  await test.info().attach("4k-pile-counts.png", { body: await page.screenshot(), contentType: "image/png" });
});

test("eight-seat 4K split keeps both summaries and the compact dock inside separate lane tracks", async ({ page }) => {
  await page.setViewportSize({ width: 3840, height: 2160 });
  const state = boardState(8, false, "crowded");
  for (let seat = 1; seat < 8; seat++) {
    for (let index = 0; index < 5; index++) {
      const object = boardObject("pithing needle", 1000 + seat * 10 + index, seat, "Battlefield", { counters: { P1P1: index + 1 } });
      state.objects[object.id] = object;
      state.battlefield.push(object.id);
    }
    const commander = boardObject("isamaru, hound of konda", 1200 + seat, seat, "Command", { is_commander: true });
    state.objects[commander.id] = commander;
    state.command_zone.push(commander.id);
  }
  state.next_object_id = 1300;
  await loadBoard(page, { seats: 8, layout: "split", scene: "crowded", commandZoneDisplay: "compact", restoredState: state });
  for (let seat = 1; seat < 8; seat++) {
    const pane = page.getByTestId(`opponent-seat-pane-${seat}`);
    const lane = (await pane.boundingBox())!;
    const lands = pane.getByRole("button", { name: /Open lands/ });
    const support = pane.getByRole("button", { name: /Open support/ });
    const dock = pane.locator("[data-command-dock] > button").first();
    const boxes = [];
    for (const [control, floor] of [[lands, 104], [support, 104], [dock, 48]] as const) {
      await expect(control).toBeVisible();
      const box = (await control.boundingBox())!;
      expect(box.width).toBeGreaterThanOrEqual(floor);
      expect(box.x).toBeGreaterThanOrEqual(lane.x);
      expect(box.x + box.width).toBeLessThanOrEqual(lane.x + lane.width);
      for (const fraction of [0.02, 0.5, 0.98]) {
        const point = { x: box.x + box.width * fraction, y: box.y + box.height / 2 };
        expect(await control.evaluate((element, point) => element.contains(document.elementFromPoint(point.x, point.y)), point)).toBe(true);
      }
      boxes.push(box);
    }
    boxes.sort((a, b) => a.x - b.x);
    expect(boxes[0].x + boxes[0].width).toBeLessThanOrEqual(boxes[1].x);
    expect(boxes[1].x + boxes[1].width).toBeLessThanOrEqual(boxes[2].x);
    for (const [control, zone] of [[lands, "Lands"], [support, "Support"]] as const) {
      await control.click();
      await expect(page.getByRole("dialog", { name: new RegExp(zone) })).toBeVisible();
      await page.keyboard.press("Escape");
    }
  }
  await test.info().attach("eight-seat-4k-summaries.png", { body: await page.screenshot(), contentType: "image/png" });
});

test("4K collapsed exile count touches its ghost and stays inside the row scroll boundary", async ({ page }) => {
  await page.setViewportSize({ width: 3840, height: 2160 });
  await loadBoard(page, {
    layout: "focused", seats: 2, scene: "linked-exile", withBattle: true,
    bands: { top: { pct: 8, pxCap: 60 }, bottom: { pct: 30, pxCap: 240 } },
  });
  const area = page.getByTestId("player-area-1");
  const host = area.locator('[data-permanent-card="121"]');
  const count = host.getByLabel("+1 more exiled", { exact: true });
  await expect(count).toBeVisible();
  await expect(host.locator("[data-exile-ghost]")).toHaveCount(1);
  // The host is a tilted land, so viewport boxes of the badge and ghost are their rotated axis-aligned bounds, whose lowest
  // corner depends on the tilt. Wait until the card has settled at its tap angle (its transform is exactly that rotation, with
  // no entry offset, and nothing on it is animating), then judge the badge against the ghost in the card's own frame: both
  // boxes are read with the host's rotation lifted for one synchronous read (no frame is painted between lifting and
  // restoring it).
  await expect.poll(() => host.evaluate((el) => {
    const card = el as HTMLElement;
    const angle = Number(card.dataset.tapAngle) * Math.PI / 180;
    const m = new DOMMatrix(getComputedStyle(card).transform);
    const settled = Math.abs(m.a - Math.cos(angle)) < 1e-3 && Math.abs(m.b - Math.sin(angle)) < 1e-3
      && Math.abs(m.e) < 0.01 && Math.abs(m.f) < 0.01;
    return Number.isFinite(angle) && settled && card.getAnimations({ subtree: true }).length === 0;
  })).toBe(true);
  await expect.poll(() => host.evaluate((el) => {
    const card = el as HTMLElement;
    const transform = card.style.transform;
    card.style.transform = "none";
    const ghost = card.querySelector("[data-exile-ghost]")!.getBoundingClientRect();
    const badge = card.querySelector("[aria-label='+1 more exiled']")!.getBoundingClientRect();
    card.style.transform = transform;
    return { touchesGhost: badge.top <= ghost.bottom, reachesPast: badge.bottom > ghost.bottom };
  })).toEqual({ touchesGhost: true, reachesPast: true });
  // As painted (tilted), the badge still sits on the ghost: their screen boxes overlap.
  const paintedGhost = (await host.locator("[data-exile-ghost]").boundingBox())!;
  const paintedBadge = (await count.boundingBox())!;
  expect(paintedBadge.x < paintedGhost.x + paintedGhost.width && paintedBadge.x + paintedBadge.width > paintedGhost.x
    && paintedBadge.y < paintedGhost.y + paintedGhost.height && paintedBadge.y + paintedBadge.height > paintedGhost.y).toBe(true);
  const rows = area.locator("[data-opponent-rows-scroller]");
  await expect.poll(() => rows.evaluate((element) => element.scrollHeight - element.clientHeight)).toBeGreaterThan(0);
  await rows.evaluate((element) => { element.scrollTop = element.scrollHeight; });
  await expect.poll(() => count.evaluate((element) => {
    const clip = element.closest("[data-opponent-rows-scroller]");
    if (!clip) throw new Error("No opponent row scroll boundary");
    const box = element.getBoundingClientRect();
    const edge = clip.getBoundingClientRect();
    // Include the badge's 2px painted ring, not only its layout rectangle.
    return box.top - 2 >= edge.top && box.bottom + 2 <= edge.bottom
      && box.left - 2 >= edge.left && box.right + 2 <= edge.right;
  })).toBe(true);
  await test.info().attach("4k-linked-exile-count.png", { body: await page.screenshot(), contentType: "image/png" });
});

test("compact command dock: the fallback card name scales once, 9px at 1080p to 18px at 4K", async ({ page }) => {
  await page.setViewportSize({ width: 1920, height: 1080 });
  // Card art unavailable: the dock falls back to the name tile.
  await page.route("**/*", (route) => route.request().resourceType() === "image" || /scryfall\.(io|com)\//.test(route.request().url())
    ? route.abort() : route.fallback());
  // The saved game's command zone holds only an emblem: add a commander, whose
  // art is unavailable, so the dock shows its name tile.
  const save = structuredClone(dockSave) as { state: { objects: Record<number, unknown>; command_zone: number[]; next_object_id: number } };
  save.state.objects[900] = boardObject("progenitus", 900, 0, "Command", { is_commander: true });
  save.state.command_zone.push(900);
  save.state.next_object_id = Math.max(save.state.next_object_id, 901);
  await loadBoard(page, { seats: 2, scene: "dock-badges", commandZoneDisplay: "compact", dismissedHints: ["flow", "sandbox", "report"], restoredState: save });
  const name = page.locator('[data-command-dock="player"] [data-testid="card-art-fallback"] [role="img"]').first();
  await expect(name).toBeVisible({ timeout: 30_000 });
  const lineHeight = async () => (await name.boundingBox())!.height;
  const base = await lineHeight();
  await page.setViewportSize({ width: 3840, height: 2160 });
  await expect.poll(async () => Math.round((await lineHeight()) / base * 10) / 10).toBe(2);
});

test("opponent command dock looks again when card-art grouping changes its emblem chips", async ({ page }) => {
  // Two printings of Sorin, Lord of Innistrad's emblem (CR 114) are two chips while the owner's card art
  // is shown and one otherwise. Every opponent has both, so the focused one does.
  const sorin = (structuredClone(dockSave) as { state: { objects: Record<number, Record<string, unknown>> } }).state.objects[241]!;
  const state = boardState(8) as unknown as { objects: Record<number, unknown>; command_zone: number[]; next_object_id: number };
  for (let seat = 1; seat < 8; seat++) {
    [["dka", "142"], ["ddk", "1"]].forEach(([set_code, collector_number], index) => {
      const id = 900 + seat * 2 + index;
      state.objects[id] = {
        ...sorin, id, owner: seat, controller: seat,
        emblem_source: {
          name: "Sorin, Lord of Innistrad",
          printed_ref: { oracle_id: "sorin-lord-of-innistrad", face_name: "Sorin, Lord of Innistrad" },
          printing: { set_code, collector_number },
        },
      };
      state.command_zone.push(id);
      state.next_object_id = Math.max(state.next_object_id, id + 1);
    });
  }
  await page.setViewportSize({ width: 1920, height: 1080 });
  await loadBoard(page, { seats: 8, layout: "focused", logPanelLastChoice: "open", restoredState: state });
  const raised = page.locator('[data-flex-zone="opponentPiles"] [data-command-dock]');
  const chips = page.locator("[data-command-dock='opponent'] [data-testid='emblem-card']");
  const toggleOwnerArt = async () => {
    await page.getByRole("button", { name: "Game menu", exact: true }).click();
    await page.getByRole("button", { name: "Settings", exact: true }).click();
    const settings = page.getByRole("dialog", { name: "Settings", exact: true });
    await settings.getByRole("button", { name: "Visual", exact: true }).click();
    await settings.getByRole("checkbox", { name: "Show chosen and varied card art" }).click();
    await page.keyboard.press("Escape");
    await expect(settings).toHaveCount(0);
  };
  const toggleLog = async (name: "Open Game Log" | "Close Game Log") => {
    await page.getByRole("button", { name: "Game menu", exact: true }).click();
    await page.getByRole("button", { name, exact: true }).click();
  };
  // The room the strip can give up, measured as `useStripRoom` does.
  const spare = () => page.evaluate(() => {
    const zone = document.querySelector<HTMLElement>('[data-flex-zone="opponentHud"]')!;
    const strip = document.querySelector<HTMLElement>("[data-opponent-strip]")!;
    const width = strip.style.width;
    strip.style.width = "min-content";
    const need = strip.getBoundingClientRect().width;
    strip.style.width = width;
    return zone.getBoundingClientRect().width - need - 8;
  });
  const dockWidth = async () => {
    await expect(raised).toHaveCount(1);
    await page.waitForTimeout(300);
    return (await raised.boundingBox())!.width;
  };
  await expect(chips).toHaveCount(2);
  // Chips are sized from the viewport, so both widths are measured at the window that is judged:
  // with the log closed (room for either), then with the log open beside it.
  let width = 1144, oneChip = 0, twoChips = 0, room = 0;
  for (let attempt = 0; attempt < 6; attempt++) {
    await toggleLog("Close Game Log");
    await page.setViewportSize({ width, height: 720 });
    twoChips = await dockWidth();
    await toggleOwnerArt();
    await expect(chips).toHaveCount(1);
    oneChip = await dockWidth();
    await toggleLog("Open Game Log");
    await page.waitForTimeout(700);
    room = await spare();
    if (room > oneChip + 4 && room < twoChips - 4) break;
    width += Math.round((oneChip + twoChips) / 2 - room);
    await toggleOwnerArt();
    await expect(chips).toHaveCount(2);
  }
  expect(twoChips - oneChip, "the second chip widens the dock").toBeGreaterThan(16);
  expect(room, "room for one chip").toBeGreaterThan(oneChip);
  expect(room, "no room for two").toBeLessThan(twoChips);
  await expect(raised, "one grouped chip stands beside the strip").toHaveCount(1);
  await toggleOwnerArt();
  await expect(chips).toHaveCount(2);
  await expect(raised, "two chips do not fit").toHaveCount(0);
  await toggleOwnerArt();
  await expect(chips).toHaveCount(1);
  await expect(raised, "grouped again, the dock is raised again").toHaveCount(1);
});

test("a blocked commander paints over the chevrons while carried", async ({ page }) => {
  await page.setViewportSize({ width: 1440, height: 900 });
  const state = boardState(2, false, "commanders");
  const commander = boardObject("progenitus", 900, 0, "Command", { is_commander: true });
  state.objects[commander.id] = commander;
  state.command_zone.push(commander.id);
  state.next_object_id = 901;
  await loadBoard(page, {
    seats: 2, scene: "commanders", commandZoneDisplay: "inline", motion: "normal",
    dismissedHints: ["flow", "sandbox", "report"], restoredState: state,
  });
  const frame = page.locator('[data-commander-cast-frame="900"]');
  const card = frame.locator("[data-command-card]");
  await card.hover();
  const box = (await card.boundingBox())!;
  const x = box.x + box.width / 2;
  const y = box.y + box.height / 2;
  await page.mouse.move(x, y);
  await page.mouse.down();
  await page.mouse.move(x, y - 86, { steps: 8 });
  const lane = frame.locator("[data-commander-cast-affordance][data-blocked]");
  await expect(lane).toHaveCSS("opacity", "1");

  await expect.poll(() => frame.evaluate((el) => {
    const card = el.querySelector("[data-command-card]")!;
    const chevrons = el.querySelectorAll<HTMLElement>('[data-testid="commander-cast-chevrons"] i');
    for (const arrow of Array.from(chevrons)) {
      const rect = arrow.getBoundingClientRect();
      // The decoration normally ignores input; include it in the paint-order
      // probe without changing its geometry or stacking context.
      arrow.style.pointerEvents = "auto";
      const layers = document.elementsFromPoint(rect.left + rect.width / 2, rect.top + rect.height / 2);
      arrow.style.removeProperty("pointer-events");
      const faceIndex = layers.findIndex((node) => card.contains(node));
      const arrowIndex = layers.indexOf(arrow);
      if (faceIndex !== -1 && arrowIndex !== -1) return faceIndex < arrowIndex;
    }
    return null; // Not overlapping yet.
  })).toBe(true);
  await page.mouse.up();
});

test("a carried commander paints over the leader beside it", async ({ page }) => {
  await page.setViewportSize({ width: 1440, height: 900 });
  const state = boardState(2, false, "commanders");
  for (const [id, card] of [[900, "progenitus"], [901, "baylen, the haymaker"]] as const) {
    const commander = boardObject(card, id, 0, "Command", { is_commander: true });
    state.objects[commander.id] = commander;
    state.command_zone.push(commander.id);
  }
  state.next_object_id = 902;
  await loadBoard(page, {
    seats: 2, scene: "commanders", commandZoneDisplay: "inline", motion: "normal",
    dismissedHints: ["flow", "sandbox", "report"], restoredState: state,
  });
  // The fixture seats a commander of its own, so take the first two leaders as the row draws them.
  // The leaders' row: the nearest ancestor holding both frames (in the rail's home each frame has
  // its cost above it in a wrapper of its own).
  const frames = page.locator('[data-commander-cast-frame="900"]')
    .locator("xpath=ancestor::*[count(.//*[@data-commander-cast-frame]) >= 2][1]").locator("[data-commander-cast-frame]");
  const first = frames.first().locator("[data-command-card]");
  await first.hover();
  const from = (await first.boundingBox())!;
  const to = (await frames.nth(1).boundingBox())!;
  await page.mouse.move(from.x + from.width / 2, from.y + from.height / 2);
  await page.mouse.down();
  await page.mouse.move(to.x + to.width / 2, to.y + to.height / 2, { steps: 8 });
  await expect.poll(() => frames.first().evaluate((frame, point) => {
    const face = frame.querySelector("[data-command-card]")!;
    const top = document.elementFromPoint(point.x, point.y);
    return top !== null && face.contains(top);
  }, { x: to.x + to.width / 2, y: to.y + to.height / 2 })).toBe(true);
  await page.mouse.up();
});

test("4K compact command dock keeps an emblem and two-digit commander damage separate", async ({ page }) => {
  await page.setViewportSize({ width: 3840, height: 2160 });
  await loadBoard(page, { seats: 2, scene: "dock-badges", commandZoneDisplay: "compact", dismissedHints: ["flow", "sandbox", "report"] });
  const dock = page.locator('[data-command-dock="player"]');
  const emblem = dock.getByText("✦1", { exact: true });
  const damage = dock.getByText("10", { exact: true });
  await expect(emblem).toBeVisible();
  await expect(damage).toBeVisible();
  const a = (await emblem.boundingBox())!;
  const b = (await damage.boundingBox())!;
  expect(a.x + a.width).toBeLessThan(b.x);
  expect(a.height).toBeGreaterThanOrEqual(32);
  expect(b.height).toBeGreaterThanOrEqual(32);
  for (const badge of [emblem, damage]) {
    expect(await badge.evaluate((element) => element.scrollWidth <= element.clientWidth)).toBe(true);
  }
  await dock.getByRole("button", { name: "Command Zone", exact: true }).click();
  await expect(page.getByText("Creatures you control get +1/+0", { exact: false }).first()).toBeVisible();
  await test.info().attach("4k-compact-command-badges.png", { body: await page.screenshot(), contentType: "image/png" });
});

test.describe("eight-seat tablet pile ownership", () => {
  test.use({ hasTouch: true });
  test("adjacent rails preserve face widths and open only their own seat and zone", async ({ page }) => {
    await page.setViewportSize({ width: 820, height: 1180 });
    await loadBoard(page, { seats: 8, layout: "split", scene: "zone-counts" });
    // Setup uses mouse clicks; a parked desktop cursor can hover a card when
    // the zone viewer appears and open a tablet preview over the next pile.
    // Keep this ownership witness touch-only after setup, without hiding UI.
    await page.mouse.move(0, 0);
    await expect(page.locator("[data-card-preview]")).toHaveCount(0);
    for (const seat of [3, 4]) {
      const pane = page.getByTestId(`opponent-seat-pane-${seat}`);
      const bounds = (await pane.boundingBox())!;
      for (const zone of ["exile", "graveyard"] as const) {
        const pile = pane.locator(`[data-${zone}-pile="${seat}"]`);
        const face = pile.locator(":scope > div.relative");
        const box = (await pile.boundingBox())!;
        expect(box.width).toBeCloseTo(26, 0);
        expect((await face.boundingBox())!.width).toBeCloseTo(26, 0);
        expect(box.x).toBeGreaterThanOrEqual(bounds.x);
        expect(box.x + box.width).toBeLessThanOrEqual(bounds.x + bounds.width);
        const point = { x: zone === "exile" ? box.x + 1 : box.x + box.width - 1, y: box.y + box.height / 2 };
        const hit = await pile.evaluate((element, point) => {
          const target = document.elementFromPoint(point.x, point.y);
          return { owns: element.contains(target), hit: target?.outerHTML.slice(0, 500), hitSeat: target?.closest("[data-testid^='opponent-seat-pane-']")?.getAttribute("data-testid"), point };
        }, point);
        expect(hit.owns, JSON.stringify({ seat, zone, ...hit })).toBe(true);
        // A narrow seat has no room for a horizontal hit extension: a point just
        // outside the face, on the neighbouring side, is not this pile's.
        const outside = await pile.evaluate((element, point) => {
          const target = document.elementFromPoint(point.x, point.y);
          return element.contains(target);
        }, { x: zone === "exile" ? box.x - 4 : box.x + box.width + 4, y: point.y });
        expect({ seat, zone, ownsPointOutsideFace: outside }).toEqual({ seat, zone, ownsPointOutsideFace: false });
        await page.touchscreen.tap(point.x, point.y);
        const dialog = page.getByRole("dialog", { name: new RegExp(zone, "i") });
        await expect(dialog).toBeVisible();
        await expect(dialog.locator(`[data-object-id="${(zone === "exile" ? 180 : 190) + seat}"]`)).toBeVisible();
        await page.keyboard.press("Escape");
        await expect(dialog).toHaveCount(0);
      }
    }
    await test.info().attach("eight-seat-tablet-piles.png", { body: await page.screenshot(), contentType: "image/png" });
  });
});

for (const layout of ["focused", "split"] as const) {
  test(`${layout}: 4K bottom handle follows the live band while the default hand dock stays anchored`, async ({ page }) => {
    await page.setViewportSize({ width: 3840, height: 2160 });
    await loadBoard(page, { layout }); // No saved bands: exercise production defaults.
    const dock = page.locator('[data-flex-zone="player-row"]');
    const battlefield = page.locator('[data-flex-zone="battlefield"]');
    await expect.poll(async () => (await dock.boundingBox())?.height ?? 0).toBeCloseTo(300, 0);
    const dockBefore = (await dock.boundingBox())!;
    // The band is the larger of the saved 150px share (300px at 4K) and what the resting hand needs, so the
    // battlefield meets the band's top, which sits above the dock row when the hand needs more than 300px.
    const bandTop = (share: number) => page.evaluate((share) => {
      const floor = Number.parseFloat(document.documentElement.style.getPropertyValue("--hand-band-floor")) || 0;
      return innerHeight - Math.max(share, floor);
    }, share);
    const seamBefore = await bandTop(300);
    await expect.poll(async () => {
      const box = (await battlefield.boundingBox())!;
      return Math.abs(box.y + box.height - seamBefore);
    }).toBeLessThan(0.6);

    // The content-height row puts Grizzly Bears at the lane's top center,
    // where GamePage excludes [data-card-hover] from its board context menu.
    // Open editing through the shipped settings UI instead.
    await page.getByRole("button", { name: "Game menu", exact: true }).click();
    await page.getByRole("button", { name: "Settings", exact: true }).click();
    const settings = page.getByRole("dialog", { name: "Settings", exact: true });
    await settings.getByRole("button", { name: "Visual", exact: true }).click();
    await settings.getByRole("button", { name: "Customize layout…", exact: true }).click();
    const handle = page.locator('[data-flex-splitter="bottom"]');
    await expect(handle).toBeVisible();
    const boundaryError = async () => {
      const seam = (await battlefield.boundingBox())!;
      const grip = (await handle.boundingBox())!;
      return Math.abs(grip.y + grip.height / 2 - (seam.y + seam.height));
    };
    await expect.poll(boundaryError).toBeLessThan(0.6);
    const before = (await handle.boundingBox())!;
    const center = { x: before.x + before.width / 2, y: before.y + before.height / 2 };
    await page.mouse.move(center.x, center.y);
    await page.mouse.down();
    await page.mouse.move(center.x, center.y - 120);
    await page.mouse.up();
    await expect.poll(async () => {
      const box = (await battlefield.boundingBox())!;
      // The grip is drawn at the edge on screen, and the drag follows the pointer from there.
      return Math.abs(box.y + box.height - (seamBefore - 120));
    }).toBeLessThan(0.6);
    // Reverting only the boundary measurement fails here: the dock did not move.
    await expect.poll(boundaryError).toBeLessThan(0.6);
    const dockAfter = (await dock.boundingBox())!;
    expect(dockAfter.y).toBeCloseTo(dockBefore.y, 0);
    expect(dockAfter.height).toBeCloseTo(dockBefore.height, 0);
  });
}

test("2 seats, compact height: focused opponent bounds Battle/support and preserves creature minimums", async ({ page }) => {
  await page.setViewportSize({ width: 844, height: 390 });
  await loadBoard(page, {
    seats: 2, cardSize: "large", withBattle: true,
    bands: { top: { pct: 6, pxCap: 40 }, bottom: { pct: 6, pxCap: 40 } },
  });
  const area = page.getByTestId("player-area-1");
  const lane = area.locator('[data-debug-label="Opp Creatures"]');
  const rows = area.locator('[data-debug-label="Middle Row"]').locator("../..");
  const battle = area.locator('[data-permanent-card="131"]');
  const support = area.locator('[data-permanent-card="121"]');
  const creatureFace = area.locator('[data-permanent-card="102"] [class*="h-[var(--card-h)]"]').first();
  // PlayerArea's compact focused cap is 40%, leaving 60% minus gap-0.5
  // (2px) for creatures, with no vertical padding. BattlefieldRow's compact
  // MIN_CARD_H is 56px (not the desktop 80px floor).
  await expect.poll(async () => {
    const areaBox = (await area.boundingBox())!;
    const rowBox = (await rows.boundingBox())!;
    const laneBox = (await lane.boundingBox())!;
    const face = (await creatureFace.boundingBox())!;
    return Math.max(
      rowBox.height - areaBox.height * 0.4,
      areaBox.height * 0.6 - 2 - laneBox.height,
      56 - laneBox.height,
      56 - face.height,
      rowBox.y + rowBox.height - laneBox.y,
      rowBox.y + rowBox.height - face.y,
      laneBox.y - face.y,
      face.y + face.height - (laneBox.y + laneBox.height),
      face.y + face.height - (areaBox.y + areaBox.height),
    );
  }).toBeLessThan(0.6);
  // Require real overflow and scroll movement, not just visible descendants:
  // removing the scroller must fail even if cards paint outside the cap.
  await expect.poll(() => rows.evaluate((element) => element.scrollHeight - element.clientHeight)).toBeGreaterThan(0);
  await rows.evaluate((element) => { element.scrollTop = 0; });
  await battle.scrollIntoViewIfNeeded();
  await expect(battle).toBeInViewport();
  const battleScrollTop = await rows.evaluate((element) => element.scrollTop);
  await support.scrollIntoViewIfNeeded();
  await expect(support).toBeInViewport();
  await expect.poll(() => rows.evaluate((element) => element.scrollTop)).toBeGreaterThan(battleScrollTop);
});

test("compact default bands: hiding keywords leaves the opponent's only Darksteel Citadel painted and hit-testable", async ({ page }) => {
  await page.setViewportSize({ width: 844, height: 360 });
  await loadBoard(page, { seats: 2, scene: "citadel", display: "full_card" });
  const area = page.getByTestId("player-area-1");
  const rows = area.locator("[data-opponent-rows-scroller]");
  const land = rows.locator('[data-permanent-card="111"]');
  await expect(rows.locator("[data-permanent-card]")).toHaveCount(1);
  // First prove the engine published the real keyword; an empty projection
  // would make the reviewed head pass for the wrong reason.
  await expect(land.locator("[data-keyword-badge]")).toHaveCount(1);
  await expect(land.locator("[data-keyword-badge] [role='img']").first()).toHaveAttribute("aria-label", /^Indestructible/);
  const mountedLand = await land.elementHandle();
  if (!mountedLand) throw new Error("No mounted Darksteel Citadel");
  try {
    await page.getByRole("button", { name: "Game menu", exact: true }).click();
    await page.getByRole("button", { name: "Settings", exact: true }).click();
    const settings = page.getByRole("dialog", { name: "Settings", exact: true });
    await settings.getByRole("button", { name: "Visual", exact: true }).click();
    const keywords = settings.getByRole("checkbox", { name: "Show keywords on battlefield cards", exact: true });
    await expect(keywords).toBeChecked();
    await keywords.uncheck();
    await expect(keywords).not.toBeChecked();
    await page.keyboard.press("Escape");
    await expect(settings).toHaveCount(0);
    await expect(land.locator("[data-keyword-badge]")).toHaveCount(0);
    await expect(land).not.toHaveAttribute("data-tap-angle");
    // Let the settings/layout springs settle without scrolling the card into
    // view; actionability helpers would conceal the missing-land regression.
    await page.waitForTimeout(1200);
    expect(await land.evaluate((element, original) => element === original && original.isConnected, mountedLand)).toBe(true);
    const band = (await rows.boundingBox())!;
    expect(band.height).toBeGreaterThan(20);
    expect(band.height).toBeLessThan(61);
    await rows.evaluate((element) => { element.scrollTop = 0; });
    const geometry = await targetGeometry(land);
    expect(geometry.height).toBeGreaterThan(20);
    expect(geometry.visibleHeight, "the upright face is painted at scroll origin").toBeGreaterThan(10);
    expect(await supportIsPainted(land), "the painted land receives pointer hits").toBe(true);
    expect(await rows.evaluate((element) => element.scrollTop)).toBe(0);
  } finally {
    await mountedLand.dispose();
  }
});

async function expectDefault4KBands(page: Page) {
  const grid = page.getByTestId("player-area-0")
    .locator('xpath=ancestor::*[contains(@style, "grid-template-rows")][1]');
  // Assert the EFFECTIVE default bands, not just an absent preference. Zeroing
  // either band gives the old clipping code enough room to evade this witness.
  await expect.poll(() => grid.evaluate((element) => {
    const css = getComputedStyle(element);
    const height = element.getBoundingClientRect().height - parseFloat(css.paddingTop) - parseFloat(css.paddingBottom);
    const rows = css.gridTemplateRows.split(" ").map(Number.parseFloat);
    return Math.max(
      Math.abs(rows[0] - Math.min(height * 0.12, 200)),
      // The band is the saved share or the hand's own floor, whichever is larger (the floor is 353px at 4K).
      Math.abs(rows[2] - Math.max(Number.parseFloat(document.documentElement.style.getPropertyValue("--hand-band-floor")) || 0, Math.min(height * 0.18, 300))),
    );
  })).toBeLessThan(0.6);
}

async function expectCollapsedSummary(page: Page, zone: "lands" | "support") {
  await page.setViewportSize({ width: 1920, height: 600 });
  const summaryScale = zone === "lands" ? 1 : 1.25;
  await loadBoard(page, {
    seats: 2, scene: zone === "lands" ? "tap-animation" : "access",
    display: "full_card", tapRotation: "classic", cardSize: "medium",
    auraCount: 1, attachmentZone: zone, collapsedZone: zone, summaryScale,
    bands: { top: { pct: 30, pxCap: 1000 }, bottom: { pct: 30, pxCap: 1000 } },
  });
  await expect.poll(() => page.evaluate(() =>
    Number(document.documentElement.style.getPropertyValue("--card-size-scale")),
  )).toBe(1);
  expect(await page.evaluate((zone) => {
    const saved: unknown = JSON.parse(localStorage.getItem("phase-preferences") ?? "null");
    if (!saved || typeof saved !== "object" || !("state" in saved)
      || !saved.state || typeof saved.state !== "object") throw new Error("No saved preferences");
    return ["cardSize", "battlefieldCardDisplay", "tapRotation", zone === "lands" ? "collapseLands" : "collapseSupport"]
      .map((key) => Reflect.get(saved.state as object, key));
  }, zone)).toEqual(["medium", "full_card", "classic", "on"]);
  const grid = page.getByTestId("player-area-0")
    .locator('xpath=ancestor::*[contains(@style, "grid-template-rows")][1]');
  await expect.poll(() => grid.evaluate((element) => {
    const css = getComputedStyle(element);
    const height = element.getBoundingClientRect().height - parseFloat(css.paddingTop) - parseFloat(css.paddingBottom);
    const rows = css.gridTemplateRows.split(" ").map(Number.parseFloat);
    return Math.max(Math.abs(rows[0] - height * 0.3), Math.abs(rows[2] - height * 0.3));
  })).toBeLessThan(0.6);
  const area = page.getByTestId("player-area-1");
  const rows = area.locator("[data-opponent-rows-scroller]");
  const cell = area.locator(`[data-debug-label="${zone === "lands" ? "Lands" : "Support"}"]`);
  const summary = cell.getByRole("button", { name: new RegExp(`^Open ${zone} drawer`) });
  const label = summary.getByText(zone === "lands" ? "Lands" : "Support", { exact: true });
  const hostId = zone === "lands" ? 111 : 121;
  const host = area.locator(`[data-permanent-card="${hostId}"]`);
  await expect(host).toHaveCount(0); // The zone is genuinely collapsed.
  await summary.click();
  const drawer = page.getByRole("dialog", { name: zone === "lands" ? "Lands (1)" : "Support (1)", exact: true });
  await expect(drawer).toBeVisible();
  const drawerHost = drawer.locator(`[data-permanent-card="${hostId}"]`);
  const aura = drawerHost.locator('[data-permanent-card="160"]');
  await expect(aura).toBeVisible();
  await expect(aura.locator("[data-keyword-badge] [role='img']").first()).toHaveAttribute("aria-label", /^Enchant/);
  await page.waitForTimeout(1200); // Settle layout before measuring either surface.
  const bandHeight = (await rows.boundingBox())!.height;
  expect(bandHeight).toBeGreaterThan(20);
  expect(bandHeight).toBeLessThan(100);
  const drawerSize = await drawerHost.evaluate((element) => {
    if (!(element instanceof HTMLElement)) throw new Error("Not a permanent");
    return { height: element.offsetHeight, scale: element.getBoundingClientRect().width / element.offsetWidth };
  });
  expect(drawerSize.height - bandHeight, "real card footprint exceeds the constrained inline band").toBeGreaterThan(10);
  expect(drawerSize.scale, "portaled cards do not inherit inline fitting").toBeCloseTo(1, 1);
  await page.keyboard.press("Escape");
  await expect(drawer).toHaveCount(0);
  const expectSummarySize = async () => {
    await page.waitForTimeout(1200);
    const painted = await label.evaluate((element) => {
      if (!(element instanceof HTMLElement)) throw new Error("Not a summary label");
      return {
        font: parseFloat(getComputedStyle(element).fontSize),
        scale: element.getBoundingClientRect().height / element.offsetHeight,
      };
    });
    expect(painted.font).toBe(10);
    // At the reviewed head the real Aura's fit shrinks this 10px label, not
    // just cards. Check painted size AFTER proving the attachment/band premise.
    expect(painted.font * painted.scale, "collapsed label retains its configured painted font size").toBeCloseTo(10 * summaryScale, 1);
    const buttonScale = await summary.evaluate((element) => {
      if (!(element instanceof HTMLElement)) throw new Error("Not a summary button");
      const rect = element.getBoundingClientRect();
      return { x: rect.width / element.offsetWidth, y: rect.height / element.offsetHeight };
    });
    expect(buttonScale.x).toBeCloseTo(summaryScale, 1);
    expect(buttonScale.y).toBeCloseTo(summaryScale, 1);
  };
  await expectSummarySize();
  const setCollapse = async (mode: "Always on" | "Always off") => {
    await page.getByRole("button", { name: "Game menu", exact: true }).click();
    await page.getByRole("button", { name: "Settings", exact: true }).click();
    const settings = page.getByRole("dialog", { name: "Settings", exact: true });
    await settings.getByRole("button", { name: "Gameplay", exact: true }).click();
    await settings.getByText(zone === "lands" ? "Collapse Lands" : "Collapse Support", { exact: true })
      .locator("..").getByRole("button", { name: mode, exact: true }).click();
    await page.keyboard.press("Escape");
    await expect(settings).toHaveCount(0);
  };
  await setCollapse("Always off");
  await expect(summary).toHaveCount(0);
  await expect(host.locator('[data-permanent-card="160"] [data-keyword-badge] [role="img"]').first()).toHaveAttribute("aria-label", /^Enchant/);
  await page.waitForTimeout(1200);
  await rows.evaluate((element) => { element.scrollTop = 0; });
  await expect.poll(() => host.evaluate((element) => {
    const row = element.closest("[data-opponent-paint-row]");
    if (!(row instanceof HTMLElement)) throw new Error("No fitted inline row");
    return Number(row.style.zoom);
  })).toBeLessThan(0.8);
  expect(await host.evaluate((element) => {
    const row = element.closest("[data-opponent-paint-row]");
    return row instanceof HTMLElement ? Number(row.style.zoom) : 0;
  })).toBeGreaterThan(0);
  await expect.poll(() => host.evaluate((element) => {
    const band = element.closest("[data-opponent-rows-scroller]")?.getBoundingClientRect();
    if (!band) throw new Error("No opponent scrollport");
    return Math.max(...[element, ...Array.from(element.querySelectorAll("[data-permanent-card], [data-attachment-type-badge], [data-keyword-badge], button"))].map((face) => {
      const rect = face.getBoundingClientRect();
      return Math.max(band.top - rect.top, rect.bottom - band.bottom, band.left - rect.left, rect.right - band.right);
    }));
  })).toBeLessThan(0.6);
  await setCollapse("Always on");
  await expect(host).toHaveCount(0);
  await expectSummarySize(); // Same mounted board; no stale fit after re-collapse.
  await summary.click();
  await expect(drawer).toBeVisible();
  await expect(drawer.locator(`[data-permanent-card="${hostId}"] [data-permanent-card="160"]`)).toBeVisible();
}

test.describe("fitted row on a coarse pointer", () => {
  test.use({ hasTouch: true });

  test("Wild Growth's keyword target undoes the row's full zoom", async ({ page }) => {
    await page.setViewportSize({ width: 1920, height: 600 });
    await loadBoard(page, {
      seats: 2, scene: "tap-animation", display: "full_card", tapRotation: "classic", auraCount: 1,
      bands: { top: { pct: 30, pxCap: 1000 }, bottom: { pct: 30, pxCap: 1000 } },
    });
    const aura = page.getByTestId("player-area-1").locator('[data-permanent-card="160"]');
    const marker = aura.locator("[data-keyword-badge]");
    await expect(marker.locator("[role=img]")).toHaveAttribute("aria-label", /^Enchant/);
    await expect.poll(() => marker.evaluate((element) => {
      const row = element.closest("[data-opponent-paint-row]");
      return row ? Number(getComputedStyle(row).zoom) : 1;
    })).toBeLessThan(0.8);
    // Insets draw the target clipped to the card face, not with a minimum width.
    // Compare the drawn area with a 44px square clipped to the same face.
    const touchSize = 44;
    const { width, height, expectedWidth, expectedHeight, rowZoom } = await marker.evaluate((element, size) => {
      const row = element.closest("[data-opponent-paint-row]");
      const face = element.closest(".permanent-card-face");
      if (!row || !face) throw new Error("No fitted row or permanent face");
      const markerRect = element.getBoundingClientRect();
      const faceRect = face.getBoundingClientRect();
      const centerX = markerRect.left + markerRect.width / 2;
      const centerY = markerRect.top + markerRect.height / 2;
      const halfSize = size / 2;
      const slop = getComputedStyle(element, "::before");
      return {
        width: parseFloat(slop.width) * element.currentCSSZoom,
        height: parseFloat(slop.height) * element.currentCSSZoom,
        expectedWidth: Math.min(faceRect.right, centerX + halfSize) - Math.max(faceRect.left, centerX - halfSize),
        expectedHeight: Math.min(faceRect.bottom, centerY + halfSize) - Math.max(faceRect.top, centerY - halfSize),
        rowZoom: Number(getComputedStyle(row).zoom),
      };
    }, touchSize);
    // The face must leave enough room to distinguish full compensation from row-scaled slop.
    expect(expectedWidth).toBeGreaterThan(touchSize * rowZoom + 4);
    expect(Math.abs(width - expectedWidth)).toBeLessThan(0.5);
    expect(Math.abs(height - expectedHeight)).toBeLessThan(0.5);
  });
});

for (const display of ["art_crop", "full_card"] as const) {
  for (const { tapRotation, auraCount } of (["mtga", "classic"] as const).flatMap((tapRotation) =>
    [0, 1, 2].map((auraCount) => ({ tapRotation, auraCount })))) {
    test(`4K ${display}, ${tapRotation}, ${auraCount} Wild Growth: live Forest tap and untap stay painted throughout the spring`, async ({ page }) => {
      // Install before Motion captures RAF/performance. Keep the real spring,
      // but advance its frames explicitly while the WASM command is in flight.
      await page.clock.install();
      const viewport = { width: 3840, height: 2160 };
      const screenScale = Math.max(1, Math.min(viewport.width / 1920, viewport.height / 1080));
      await page.setViewportSize(viewport);
      await loadBoard(page, {
        seats: 2, scene: "tap-animation", display, tapRotation, motion: "normal", auraCount,
        // All attachment cases retain the unchanged default saved bands.
      });
      await expectDefault4KBands(page);
      expect(await page.evaluate(() => matchMedia("(prefers-reduced-motion: reduce)").matches)).toBe(false);
      expect(await page.evaluate(() => {
        const saved: unknown = JSON.parse(localStorage.getItem("phase-preferences") ?? "null");
        if (!saved || typeof saved !== "object" || !("state" in saved)
          || !saved.state || typeof saved.state !== "object" || !("animationSpeedMultiplier" in saved.state)) {
          throw new Error("No saved animation speed");
        }
        return saved.state.animationSpeedMultiplier;
      })).toBe(1);
      const area = page.getByTestId("player-area-1");
      const rows = area.locator('[data-debug-label="Middle Row"]').locator("../..");
      const land = area.locator('[data-permanent-card="111"]');
      if (auraCount > 1) await land.click(); // Shipped selection expands the peek stack.
      await page.clock.runFor(1200); // Settle mount/selection layout before measuring.
      await expect(rows.locator("[data-permanent-card]")).toHaveCount(1 + auraCount);
      await expect(land.locator("[data-permanent-card]")).toHaveCount(auraCount);
      const paintedScale = await land.evaluate((element) => {
        if (!(element instanceof HTMLElement)) throw new Error("Not a permanent");
        return element.getBoundingClientRect().width / element.offsetWidth;
      });
      // Badges and peeks grow with the screen only into the room the row has to spare (--deco-scale).
      const decoScale = await land.evaluate((element, fallback) => {
        const row = element.closest("[data-opponent-paint-row]");
        return (row && Number.parseFloat(getComputedStyle(row).getPropertyValue("--deco-scale"))) || fallback;
      }, screenScale);
      if (auraCount > 0) {
        // The witness must contain a real, upright Aura face offset beyond the
        // host, not an unattached support card or a hidden/collapsed duplicate.
        for (let index = 0; index < auraCount; index++) {
          const aura = land.locator(`[data-permanent-card="${160 + index}"]`);
          await expect(aura).toBeVisible();
          await expect(aura).not.toHaveAttribute("data-tap-angle");
          await expect(aura.locator("[data-keyword-badge]")).toHaveCount(1);
          await expect(aura.locator("[data-keyword-badge] [role='img']")).toHaveAttribute("aria-label", /^Enchant/);
          const hostBox = (await land.boundingBox())!;
          const auraBox = (await aura.boundingBox())!;
          // permanentKeywordStrip clamps the width-based size, not just its cap.
          // Undo only the row fit; deco-scale already enlarges the cap.
          const expectedBadgeSize = Math.max(11, Math.min(
            auraBox.width / paintedScale * (display === "art_crop" ? 0.22 : 0.2),
            (display === "art_crop" ? 22 : 24) * decoScale,
          ));
          expect(await aura.locator("[data-keyword-badge]").evaluate((element) => element.getBoundingClientRect().width) / paintedScale)
            .toBeCloseTo(expectedBadgeSize, 0);
          expect(auraBox.width).toBeCloseTo(hostBox.width, 0);
          expect(auraBox.height).toBeCloseTo(hostBox.height, 0);
          expect(auraBox.x + auraBox.width - hostBox.x - hostBox.width).toBeCloseTo(22 * (index + 1) * decoScale * paintedScale, 0);
          expect(Math.abs(auraBox.y - hostBox.y)).toBeLessThan(0.6);
        }
      }
      await expect(area.locator('[data-permanent-card="121"], [data-permanent-card="131"]')).toHaveCount(0);
      await expect(land).not.toHaveAttribute("data-tap-angle");
      const face = await land.evaluate((element) => {
        if (!(element instanceof HTMLElement)) throw new Error("Not a permanent");
        const matrix = new DOMMatrixReadOnly(getComputedStyle(element).transform);
        return { width: element.offsetWidth, height: element.offsetHeight, angle: Math.atan2(matrix.b, matrix.a) * 180 / Math.PI };
      });
      expect(face.width).toBeGreaterThan(display === "art_crop" ? 200 : 150);
      expect(face.height).toBeGreaterThan(180);
      expect(face.angle).toBeCloseTo(0, 1);
      // Keep the reviewed Medium witness well above thumbnail size even if its
      // complete swept group needs a small fit adjustment.
      expect((await land.boundingBox())!.width).toBeGreaterThan(display === "art_crop" ? 200 : 150);
      expect((await land.boundingBox())!.height).toBeGreaterThan(180);
      expect((await rows.boundingBox())!.height).toBeLessThan(425);
      await rows.evaluate((element) => { element.scrollTop = 0; });

      // Shipped Sandbox Click Mode -> Debug/SetTapped -> real WASM snapshot ->
      // the mounted PermanentCard's spring. No DOM transform or store injection.
      // Local Full Control holds priority so the AI cannot advance this scene.
      await page.keyboard.press("k");
      const tapAngle = tapRotation === "mtga" ? 8 : 90;
      const badgeSweeps: { label: string; badges: number[][] }[] = [];
      for (const { label, target } of [{ label: "Tap", target: tapAngle }, { label: "Untap", target: 0 }]) {
        await land.click();
        const command = page.getByRole("menu", { name: "Forest", exact: true }).getByRole("menuitem", { name: label, exact: true });
        await expect(command).toBeVisible();
        await page.clock.pauseAt(await page.evaluate(() => Date.now() + 1000));
        await expect(command).toBeEnabled();
        const commandBox = await command.boundingBox();
        if (!commandBox) throw new Error(`No ${label} command bounds`);
        // Arm RAF sampling BEFORE dispatch. Polling just the final rectangle
        // would miss Classic's tallest host and attachment poses mid-sweep.
        const sampler = await land.evaluateHandle((element) => {
          const viewport = element.closest("[data-opponent-rows-scroller]");
          if (!viewport) throw new Error("No opponent scrollport");
          const faces = [element, ...Array.from(element.querySelectorAll("[data-permanent-card], [data-exile-ghost]"))];
          const badges = Array.from(element.querySelectorAll("[data-attachment-type-badge], [data-keyword-badge], button"));
          const samples: { angle: number; clipping: number[]; badges: number[]; scrollTop: number; connected: boolean }[] = [];
          let frame = 0;
          const sample = () => {
            const clipping = (face: Element) => {
              const rect = face.getBoundingClientRect();
              const band = viewport.getBoundingClientRect();
              return Math.max(band.top - rect.top, rect.bottom - band.bottom, band.left - rect.left, rect.right - band.right);
            };
            const matrix = new DOMMatrixReadOnly(getComputedStyle(element).transform);
            samples.push({
              angle: Math.atan2(matrix.b, matrix.a) * 180 / Math.PI,
              clipping: faces.map(clipping),
              badges: badges.map(clipping),
              scrollTop: viewport.scrollTop,
              connected: faces.every((face) => face.isConnected && element.contains(face))
                && element === viewport.querySelector('[data-permanent-card="111"]'),
            });
            frame = requestAnimationFrame(sample);
          };
          sample();
          return { samples, stop: () => cancelAnimationFrame(frame) };
        });
        try {
          // Native pointer input needs no actionability RAF while paused.
          // Enter is a global auto-pass shortcut on this game-surface menu;
          // it prevents the button's native click instead of dispatching Tap.
          await page.mouse.click(commandBox.x + commandBox.width / 2, commandBox.y + commandBox.height / 2);
          await expect.poll(async () => {
            await page.clock.runFor(16);
            return land.getAttribute("data-tap-angle");
          }).toBe(target === 0 ? null : String(target));
          // runFor delivers every scheduled frame; fastForward would skip the
          // very intermediate poses this regression must observe.
          await page.clock.runFor(1200);
          const samples = await sampler.evaluate((sampler) => { sampler.stop(); return sampler.samples; });
          // This is the discriminating premise: observe multiple real in-flight
          // frames, including the clipping angle, on BOTH tap and untap.
          const moving = samples.filter(({ angle }) => angle > 1 && angle < tapAngle - 1);
          expect(moving.length, `${label}: observe the production spring in flight`).toBeGreaterThanOrEqual(2);
          expect(moving.some(({ angle }) => tapRotation === "classic"
            ? angle > 40 && angle < 65 : angle > 3 && angle < 15)).toBe(true);
          expect(samples.slice(-12).every(({ angle }) => Math.abs(angle - target) < 0.1),
            `${label}: reach and settle at the destination`).toBe(true);
          expect(samples.every(({ connected }) => connected), `${label}: sample the mounted card`).toBe(true);
          expect(samples.every(({ clipping }) => clipping.length === 1 + auraCount)).toBe(true);
          for (let index = 0; index <= auraCount; index++) {
            expect(Math.max(...samples.map(({ clipping }) => clipping[index])),
              `${label}: ${index === 0 ? "Forest" : `Wild Growth ${index}`} stays inside the paint clip`).toBeLessThan(0.6);
          }
          badgeSweeps.push({ label, badges: samples.map(({ badges }) => badges) });
          expect(samples.every(({ scrollTop }) => scrollTop === 0)).toBe(true);
        } finally {
          await sampler.evaluate((sampler) => sampler.stop());
          await sampler.dispose();
          await page.clock.resume();
        }
      }
      // This hook was added with the envelope fix. Check it only AFTER both
      // face sweeps, so the reviewed-head run fails on clipping, not a hook.
      await expect(land.locator("[data-attachment-type-badge]")).toHaveCount(auraCount);
      if (auraCount > 0) {
        for (const { label, badges } of badgeSweeps) {
          expect(badges.every((frame) => frame.length >= auraCount)).toBe(true);
          expect(Math.max(...badges.flat()),
            `${label}: overhanging attachment controls and type badges stay painted`).toBeLessThan(0.6);
        }
      }
      // Do not let the reviewed head's oversized padding stop the test before
      // its discriminating face-clipping assertion during the live sweep.
      await expect.poll(() => rows.evaluate((element) => element.scrollHeight - element.clientHeight)).toBe(0);
    });

    // Replace this weaker settled zero-Aura duplicate with the compact Citadel
    // witness above; retain its live sweep and every attachment/support case.
    if (display === "full_card" && tapRotation === "mtga" && auraCount === 0) continue;

    // Replace two weaker settled no-Aura duplicates; keep their live sweeps
    // and every default-band attachment/oversized-group regression.
    if (auraCount === 0 && ((display === "art_crop" && tapRotation === "mtga")
      || (display === "full_card" && tapRotation === "classic"))) {
      const zone = display === "art_crop" ? "lands" : "support";
      test(`constrained focused board: collapsed ${zone} summary keeps configured size and opens its drawer`, async ({ page }) => {
        await expectCollapsedSummary(page, zone);
      });
      continue;
    }

    // Replace a weaker settled no-Aura duplicate with an oversized expanded
    // group; do not add another costly browser case. Its live zero-Aura sibling
    // above remains, along with every one/two-Aura transition.
    const settledAuraCount = display === "art_crop" && tapRotation === "classic" && auraCount === 0 ? 8 : auraCount;
    test(`4K ${display}, ${tapRotation}, ${settledAuraCount} Wild Growth: the first tapped Forest fits at scroll origin and support stays reachable`, async ({ page }) => {
      await page.setViewportSize({ width: 3840, height: 2160 });
      await loadBoard(page, {
        seats: 2, scene: "tapped", display, tapRotation, auraCount: settledAuraCount,
      });
      await expectDefault4KBands(page);
      const area = page.getByTestId("player-area-1");
      const rows = area.locator('[data-debug-label="Middle Row"]').locator("../..");
      const land = area.locator('[data-permanent-card="111"]');
      // Expand without a pointer click: while the fit is still settling, a
      // pointer click retries with forced scroll alignments, which scroll the
      // table's own overflow-hidden box before this test reads its origin.
      if (settledAuraCount > 1) await land.dispatchEvent("click");
      await expect(land.locator("[data-permanent-card]")).toHaveCount(settledAuraCount);
      await expect(land.locator("[data-keyword-badge]")).toHaveCount(settledAuraCount);
      const support = area.locator('[data-permanent-card="121"]');
      // No support or Battle above/beside the first land. Forest's printed
      // mana ability has left it tapped; local priority holds the snapshot.
      await expect(support).toHaveCount(0);
      await expect(area.locator('[data-permanent-card="131"]')).toHaveCount(0);
      await expect(land).toHaveAttribute("data-tap-angle", tapRotation === "mtga" ? "8" : "90");
      await rows.evaluate((element) => { element.scrollTop = 0; });
      await expect.poll(() => land.evaluate((element) => {
        const transform = new DOMMatrixReadOnly(getComputedStyle(element).transform);
        return Math.atan2(transform.b, transform.a) * 180 / Math.PI;
      })).toBeCloseTo(tapRotation === "mtga" ? 8 : 90, 1);
      const premise = await land.evaluate((element) => {
        if (!(element instanceof HTMLElement)) throw new Error("Not a permanent");
        return { width: element.offsetWidth, height: element.offsetHeight };
      });
      expect(premise.width).toBeGreaterThan(display === "art_crop" ? 200 : 150);
      expect(premise.height).toBeGreaterThan(180);
      // A large attachment count must fit as a group, not hide the host behind
      // its own reserved top padding or leave only an offscreen peek.
      expect((await land.boundingBox())!.width).toBeGreaterThan(40);
      expect((await land.boundingBox())!.height).toBeGreaterThan(40);
      const groupClipping = () => land.evaluate((element) => {
        const band = element.closest("[data-opponent-rows-scroller]")?.getBoundingClientRect();
        if (!band) throw new Error("No opponent scrollport");
        return Math.max(...[element, ...Array.from(element.querySelectorAll("[data-permanent-card], [data-attachment-type-badge], [data-keyword-badge], button"))].map((face) => {
          const rect = face.getBoundingClientRect();
          return Math.max(band.top - rect.top, rect.bottom - band.bottom, band.left - rect.left, rect.right - band.right);
        }));
      });
      await expect.poll(groupClipping).toBeLessThan(0.6);
      expect(await rows.evaluate((element) => element.scrollTop)).toBe(0);
      if (settledAuraCount > 0) {
        // Run after the paint assertion: the maintainer-reviewed head must fail
        // on clipping first. The previous correction passes in Chromium but
        // leaves a CSS length/length expression that Firefox/WebKit reject.
        const fittedRow = land.locator('xpath=ancestor::*[@data-opponent-paint-row="lands"][1]');
        const readZoom = () => fittedRow.evaluate((element) => {
          if (!(element instanceof HTMLElement)) throw new Error("Not a fitted row");
          return element.style.zoom;
        });
        await expect.poll(readZoom).toMatch(/^\d+(?:\.\d+)?$/);
        if (settledAuraCount === 8) await page.waitForTimeout(1200); // Settle layout before capturing the recovery reference.
        const initialZoom = Number(await readZoom());
        expect(initialZoom).toBeGreaterThan(0);
        expect(initialZoom).toBeLessThanOrEqual(1);
        if (settledAuraCount === 8) {
          expect(initialZoom, "an oversized real attachment group requires fitting").toBeLessThan(0.9);
          const initialPaintBounds = await land.evaluate((element) =>
            [element, ...Array.from(element.querySelectorAll("[data-permanent-card], [data-attachment-type-badge], [data-keyword-badge], button"))]
              .flatMap((face) => {
                const rect = face.getBoundingClientRect();
                return [rect.x, rect.y, rect.width, rect.height];
              }));
          const mounted = await land.elementHandle();
          if (!mounted) throw new Error("No mounted Forest");
          try {
            for (const viewport of [{ width: 2560, height: 1440 }, { width: 3840, height: 2160 }]) {
              await page.setViewportSize(viewport);
              await page.waitForTimeout(1200); // Measure after the resize/layout springs, not during them.
              await expect.poll(groupClipping).toBeLessThan(0.6);
              await expect.poll(readZoom).toMatch(/^\d+(?:\.\d+)?$/);
              expect(await land.evaluate((element, original) => element === original && original.isConnected, mounted)).toBe(true);
              expect(await rows.evaluate((element) => element.scrollTop)).toBe(0);
              const stability = await land.evaluateHandle((element) => {
                const row = element.closest('[data-opponent-paint-row="lands"]');
                if (!(row instanceof HTMLElement)) throw new Error("Not a fitted row");
                const viewport = element.closest("[data-opponent-rows-scroller]");
                if (!viewport) throw new Error("No opponent scrollport");
                const faces = [element, ...Array.from(element.querySelectorAll("[data-permanent-card], [data-attachment-type-badge], [data-keyword-badge], button"))];
                const readings: { zoom: string; bounds: number[]; clipping: number; scrollTop: number }[] = [];
                let frame = 0;
                const sample = () => {
                  const band = viewport.getBoundingClientRect();
                  const rects = faces.map((face) => face.getBoundingClientRect());
                  readings.push({
                    zoom: row.style.zoom,
                    bounds: rects.flatMap((rect) => [rect.x, rect.y, rect.width, rect.height]),
                    clipping: Math.max(...rects.map((rect) =>
                      Math.max(band.top - rect.top, rect.bottom - band.bottom, band.left - rect.left, rect.right - band.right))),
                    scrollTop: viewport.scrollTop,
                  });
                  if (readings.length < 16) frame = requestAnimationFrame(sample);
                };
                sample();
                return { readings, stop: () => cancelAnimationFrame(frame) };
              });
              try {
                await expect.poll(() => stability.evaluate(({ readings }) => readings.length)).toBe(16);
                const frames = await stability.evaluate(({ readings }) => readings);
                expect(new Set(frames.map(({ zoom }) => zoom)).size, "fitting settles without zoom feedback").toBe(1);
                expect(Math.max(...frames.flatMap(({ bounds }) => bounds.map((value, axis) => Math.abs(value - frames[0].bounds[axis])))),
                  "the same mounted Forest, every Wild Growth and their controls stay stable").toBeLessThan(0.1);
                expect(Math.max(...frames.map(({ clipping }) => clipping)), "the entire settled group stays painted").toBeLessThan(0.6);
                expect(frames.every(({ scrollTop }) => scrollTop === 0)).toBe(true);
              } finally {
                await stability.evaluate(({ stop }) => stop());
                await stability.dispose();
              }
            }
            await expectDefault4KBands(page);
            // A zoom-dependent denominator oscillates or ratchets down even
            // after returning to the same viewport. Require stable recovery.
            let stableReadings = 0;
            await expect.poll(async () => {
              stableReadings = await readZoom() === String(initialZoom) ? stableReadings + 1 : 0;
              return stableReadings;
            }).toBeGreaterThanOrEqual(4);
            const recoveredPaintBounds = await land.evaluate((element) =>
              [element, ...Array.from(element.querySelectorAll("[data-permanent-card], [data-attachment-type-badge], [data-keyword-badge], button"))]
                .flatMap((face) => {
                  const rect = face.getBoundingClientRect();
                  return [rect.x, rect.y, rect.width, rect.height];
                }));
            expect(recoveredPaintBounds).toHaveLength(initialPaintBounds.length);
            expect(Math.max(...recoveredPaintBounds.map((value, axis) => Math.abs(value - initialPaintBounds[axis]))),
              "returning to 4K restores the entire group's original painted position and size").toBeLessThan(0.1);
          } finally {
            await mounted.dispose();
          }
        }
      }

      // Restore the constrained support/Battle scene through the same shipped
      // UI and WASM, not injected DOM geometry. Compact tapping uses 12° classic, 8° MTGA.
      await page.setViewportSize({ width: 844, height: 330 });
      await loadBoard(page, { seats: 2, scene: "tapped", display, tapRotation, withBattle: true, auraCount: settledAuraCount });
      await expect(land).toHaveAttribute("data-tap-angle", tapRotation === "mtga" ? "8" : "12");
      await expect.poll(() => rows.evaluate((element) => element.scrollHeight - element.clientHeight)).toBeGreaterThan(1);
      await rows.evaluate((element) => { element.scrollTop = 0; });
      await expect.poll(async () => {
        const g = await targetGeometry(support);
        return g.bottom - g.bandBottom;
      }).toBeGreaterThan(1);
      await rows.evaluate((element) => { element.scrollTop = element.scrollHeight; });
      await expect.poll(() => rows.evaluate((element) => element.scrollTop)).toBeGreaterThan(1);
      await expect.poll(() => supportIsPainted(support)).toBe(true);
      await expect.poll(async () => {
        const rowBox = (await rows.boundingBox())!;
        const areaBox = (await area.boundingBox())!;
        return rowBox.height - areaBox.height * 0.4;
      }).toBeLessThan(0.6);
    });
  }
}

// Measure the real clipping ancestor by the pre-existing row structure, not the
// new data attribute: at the reviewed head the premises must still be reached.
/** The number of first-run hints in the action rail on each of `frames` animation frames. */
async function railHintCountsOverFrames(page: Page, frames = 60) {
  return page.evaluate((frames) => new Promise<number[]>((resolve) => {
    const counts: number[] = [];
    const tick = () => {
      counts.push(document.querySelectorAll("[data-mobile-action-right] [data-rail-nudge]").length);
      if (counts.length >= frames) resolve(counts);
      else requestAnimationFrame(tick);
    };
    requestAnimationFrame(tick);
  }), frames);
}

/** Drags the action rail vertically by `dy` in Customize Layout, grabbing it near its bottom. */
async function dragRail(page: Page, dy: number) {
  const box = (await page.locator("[data-mobile-action-right]").boundingBox())!;
  const start = { x: box.x + box.width / 2, y: box.y + box.height - 12 };
  await page.mouse.move(start.x, start.y);
  await page.mouse.down();
  await page.mouse.move(start.x, start.y + dy / 2, { steps: 6 });
  await page.mouse.move(start.x, start.y + dy, { steps: 6 });
  await page.mouse.up();
}

// The 2x rail reaches up to the opponent's creature row: at 1600 x 1200 its
// hint starts 0.5 px below that row, so every park position below lies inside
// the rail's home snap (28 px) and a release puts it back home. At 1600 x 1400
// the hint starts 100 px below the row.
const railHintCases = [
  { hint: "flow", railScale: 1, dismissedHints: [], viewport: { width: 1600, height: 1200 } },
  { hint: "flow", railScale: 2, dismissedHints: [], viewport: { width: 1600, height: 1400 } },
  { hint: "sandbox", railScale: 1, dismissedHints: ["flow"], viewport: { width: 1600, height: 1200 } },
  { hint: "report", railScale: 1, dismissedHints: ["flow", "sandbox"], viewport: { width: 1600, height: 1200 } },
] as const;
for (const { hint: hintName, railScale, dismissedHints, viewport } of railHintCases) {
  test(`${railScale}x rail, ${hintName} hint: a first-run hint yields while a dragged rail would cover an opponent's rows and returns with room`, async ({ page }) => {
    await page.setViewportSize(viewport);
    await loadBoard(page, { seats: 2, scene: "tapped", layout: "focused", railScale, dismissedHints });
    const rail = page.locator("[data-mobile-action-right]");
    const hint = rail.locator("[data-rail-nudge]");
    // The chain's hint for these dismissals, and no other.
    await expect(rail.locator(`[data-rail-nudge="${hintName}"]`)).toHaveCount(1);
    const rows = page.getByTestId("player-area-1").locator("[data-opponent-rows-scroller]").first();
    await expect(hint).toHaveCount(1);
    await page.getByRole("button", { name: "Game menu", exact: true }).click();
    await page.getByRole("button", { name: "Settings", exact: true }).click();
    const settings = page.getByRole("dialog", { name: "Settings", exact: true });
    await settings.getByRole("button", { name: "Visual", exact: true }).click();
    await settings.getByRole("button", { name: "Customize layout…", exact: true }).click();
    await expect(settings).toHaveCount(0);
    // Premise: the hint starts clear of the opponent's rows (which span the
    // rail's column) and of every opponent card in its column. At 2x its
    // column takes in the opponent's creature, which sets that edge.
    await expect(hint).toHaveCount(1);
    const rowsBox = (await rows.boundingBox())!;
    const hintBox = (await hint.boundingBox())!;
    const railBox = (await rail.boundingBox())!;
    const rowsBottom = await protectedBottom(page.getByTestId("player-area-1"), hintBox);
    expect(rowsBottom).toBeGreaterThanOrEqual(rowsBox.y + rowsBox.height);
    expect(hintBox.y).toBeGreaterThanOrEqual(rowsBottom);
    // Each park position below (42 and 2 px over, 6 px of room) lies outside the
    // rail's home snap, so a release leaves the rail where it was dropped.
    expect(hintBox.y - (rowsBottom + 6), "premise: every park lies outside the home snap").toBeGreaterThan(28);
    expect(rowsBox.x).toBeLessThan(railBox.x);
    expect(rowsBox.x + rowsBox.width).toBeGreaterThan(railBox.x + railBox.width / 2);
    if (railScale !== 1) {
      const scale = await rail.evaluate((element) => {
        if (!(element instanceof HTMLElement)) throw new Error("Not the action rail");
        return element.getBoundingClientRect().height / element.offsetHeight;
      });
      expect(scale).toBeCloseTo(railScale, 1);
    }

    // Drag up until the shown hint would cross that edge by 42 px, then back
    // down to 2 px over it. Only the rail's translate changes: no resize and
    // no game action.
    await dragRail(page, rowsBottom - 42 - hintBox.y);
    await expect(hint).toHaveCount(0);
    await dragRail(page, 40);
    await expect(hint).toHaveCount(0);
    expect(new Set(await railHintCountsOverFrames(page)), "the yielded hint stays hidden").toEqual(new Set([0]));

    // Drag 8 px back down: 6 px of room, so the hint returns and stays.
    await dragRail(page, 8);
    await expect(hint).toHaveCount(1);
    expect(new Set(await railHintCountsOverFrames(page)), "the returned hint stays shown").toEqual(new Set([1]));
    const returned = (await hint.boundingBox())!;
    expect(returned.y).toBeGreaterThanOrEqual(rowsBottom);
    expect(returned.y).toBeLessThan(rowsBottom + 12);
  });
}

/**
 * The lowest edge, within `column`'s x range, of what a first-run hint keeps
 * clear of in an opponent's `area`: the rows viewport, and everything painted
 * outside it (each card, control, summary, command dock or group surface with
 * every element inside it, as its scrollports show it), leaving out the HUD.
 * Found by the board's own structure, not the row marks under test.
 */
async function protectedBottom(area: Locator, column: { x: number; width: number }) {
  return area.evaluate((element, column) => {
    const scrollports = "[data-stack-pile-scroller], [data-opponent-rows-scroller], [data-card-swing-clip]";
    const roots = [
      "[data-permanent-card]", "[data-grouped-ids]", "[data-object-id]", "[data-command-dock]",
      "[data-board-surface]", "button", '[role="button"]', '[role="slider"]',
    ].join(", ");
    const shown = (inner: Element) => {
      let rect = inner.getBoundingClientRect();
      for (let port = inner.closest(scrollports); port; port = port.parentElement?.closest(scrollports) ?? null) {
        const band = port.getBoundingClientRect();
        const top = Math.min(Math.max(rect.top, band.top), band.bottom);
        const bottom = Math.max(Math.min(rect.bottom, band.bottom), band.top);
        rect = new DOMRect(rect.left, top, rect.width, bottom - top);
      }
      return rect;
    };
    const painted = new Set<Element>();
    for (const root of Array.from(element.querySelectorAll(roots))) {
      if (root.closest('[data-opponent-rows-scroller], [data-debug-label="HUD"]')) continue;
      painted.add(root);
      for (const inner of Array.from(root.querySelectorAll("*"))) painted.add(inner);
    }
    const inColumn = (rect: DOMRect) => rect.width > 0 && rect.height > 0
      && rect.right > column.x && rect.left < column.x + column.width;
    const rects = [
      ...Array.from(element.querySelectorAll("[data-opponent-rows-scroller]"), (scroller) => scroller.getBoundingClientRect()),
      ...Array.from(painted, shown),
    ].filter(inColumn);
    return Math.max(...rects.map((rect) => rect.bottom));
  }, { x: column.x, width: column.width });
}

/** Opens Customize Layout from the game menu (Settings, Visual). */
async function openCustomizeLayout(page: Page) {
  await page.getByRole("button", { name: "Game menu", exact: true }).click();
  await page.getByRole("button", { name: "Settings", exact: true }).click();
  const settings = page.getByRole("dialog", { name: "Settings", exact: true });
  await settings.getByRole("button", { name: "Visual", exact: true }).click();
  await settings.getByRole("button", { name: "Customize layout…", exact: true }).click();
  await expect(settings).toHaveCount(0);
}

/** Whether a tap at the centre of `card` reaches that card (nothing drawn over it). */
async function cardTakesTapAtCentre(card: Locator) {
  return card.evaluate((element) => {
    const rect = element.getBoundingClientRect();
    const hit = document.elementFromPoint(rect.left + rect.width / 2, rect.top + rect.height / 2);
    return hit !== null && (hit === element || element.contains(hit));
  });
}

/**
 * Starts recording, for every frame until `stopHintFrames`, whether a first-run
 * hint is drawn in the rail and whether it overlaps the card `cardSelector`.
 * Each frame is read after its animation callbacks and layout, before paint
 * (a ResizeObserver on a probe resized every frame), so it is what is painted.
 */
async function startHintFrames(page: Page, cardSelector: string) {
  await page.evaluate((cardSelector) => {
    const record = { frames: [] as { drawn: boolean; overlap: boolean }[], running: true };
    Object.assign(window, { __hintFrames: record });
    const probe = document.createElement("div");
    probe.style.cssText = "position: fixed; left: 0; top: 0; width: 1px; height: 1px; opacity: 0; pointer-events: none";
    document.body.appendChild(probe);
    const sample = new ResizeObserver(() => {
      const hint = document.querySelector("[data-mobile-action-right] [data-rail-nudge]");
      const card = document.querySelector(cardSelector);
      let overlap = false;
      if (hint && card) {
        const a = hint.getBoundingClientRect();
        const b = card.getBoundingClientRect();
        overlap = a.right > b.left && a.left < b.right && a.bottom > b.top && a.top < b.bottom;
      }
      record.frames.push({ drawn: hint !== null, overlap });
    });
    sample.observe(probe);
    let wide = false;
    const tick = () => {
      if (!record.running) {
        sample.disconnect();
        probe.remove();
        return;
      }
      wide = !wide;
      probe.style.width = wide ? "2px" : "1px";
      requestAnimationFrame(tick);
    };
    requestAnimationFrame(tick);
  }, cardSelector);
}

async function stopHintFrames(page: Page) {
  return page.evaluate(() => {
    const record = (window as unknown as { __hintFrames: { frames: { drawn: boolean; overlap: boolean }[]; running: boolean } }).__hintFrames;
    record.running = false;
    return record.frames;
  });
}

// Each case drags the rail so the shown hint would cover the centre of one
// opponent card in a split pane, found by its id (113 is seat 3's tapped
// Forest in its lands row, 104 its Grizzly Bears in its creature row), not by
// the row mark under test. The rows are far enough apart that each case's hint
// covers only its own row.
const splitRowCases = [
  { row: "lands", cardId: 113 },
  { row: "creature", cardId: 104 },
] as const;
for (const { row, cardId } of splitRowCases) {
  test(`4-seat split, ${row} row: a first-run hint yields over an opponent's card, which stays tappable, and returns with room`, async ({ page }) => {
    await page.setViewportSize({ width: 1600, height: 1200 });
    await loadBoard(page, { seats: 4, scene: "tapped", layout: "split" });
    const rail = page.locator("[data-mobile-action-right]");
    const hint = rail.locator("[data-rail-nudge]");
    const card = page.getByTestId("player-area-3").locator(`[data-permanent-card="${cardId}"]`);
    await expect(hint).toHaveCount(1);
    await expect(card).toBeVisible();
    await openCustomizeLayout(page);
    await expect(hint).toHaveCount(1);
    const hintBox = (await hint.boundingBox())!;
    const cardBox = (await card.boundingBox())!;
    const centre = { x: cardBox.x + cardBox.width / 2, y: cardBox.y + cardBox.height / 2 };
    // Premises: the card sits in the hint's column, above the hint.
    expect(centre.x).toBeGreaterThan(hintBox.x + 8);
    expect(centre.x).toBeLessThan(hintBox.x + hintBox.width - 8);
    expect(hintBox.y).toBeGreaterThan(cardBox.y + cardBox.height + 40);

    // Drag up until the shown hint would cover the card's centre.
    await dragRail(page, centre.y - 20 - hintBox.y);
    await expect(hint).toHaveCount(0);
    expect(new Set(await railHintCountsOverFrames(page)), "the yielded hint stays hidden").toEqual(new Set([0]));
    expect(await cardTakesTapAtCentre(card), "the covered card takes a tap at its centre").toBe(true);

    // Down until the hint clears what the pane paints in its column (the card
    // and its badges) by 8 px: it returns and stays.
    const parked = centre.y - 20;
    const clear = await protectedBottom(page.getByTestId("player-area-3"), hintBox);
    expect(clear).toBeGreaterThanOrEqual(cardBox.y + cardBox.height - 0.5);
    await dragRail(page, clear + 8 - parked);
    await expect(hint).toHaveCount(1);
    expect(new Set(await railHintCountsOverFrames(page)), "the returned hint stays shown").toEqual(new Set([1]));
    const returned = (await hint.boundingBox())!;
    expect(returned.y).toBeGreaterThanOrEqual(clear);
    expect(returned.y).toBeLessThan(clear + 16);
    expect(await cardTakesTapAtCentre(card)).toBe(true);
  });
}

test("4-seat split: a first-run hint shows over an opponent's veiled creature, yields before the revealed card is painted under it, and returns with room", async ({ page }) => {
  await page.setViewportSize({ width: 1600, height: 1200 });
  await loadBoard(page, { seats: 4, scene: "tapped", layout: "split" });
  const rail = page.locator("[data-mobile-action-right]");
  const hint = rail.locator("[data-rail-nudge]");
  const area = page.getByTestId("player-area-3");
  // Seat 3's Grizzly Bears, alone in the hint's column in its creature row.
  const cardSelector = '[data-testid="player-area-3"] [data-permanent-card="104"]';
  const card = page.locator(cardSelector);
  await expect(hint).toHaveCount(1);
  await expect(card).toBeVisible();
  await openCustomizeLayout(page);
  await expect(hint).toHaveCount(1);
  const hintBox = (await hint.boundingBox())!;
  const cardBox = (await card.boundingBox())!;
  const centre = { x: cardBox.x + cardBox.width / 2, y: cardBox.y + cardBox.height / 2 };
  expect(centre.x).toBeGreaterThan(hintBox.x + 8);
  expect(centre.x).toBeLessThan(hintBox.x + hintBox.width - 8);
  expect(hintBox.y).toBeGreaterThan(cardBox.y + cardBox.height + 40);

  // Veil the card as a flight veils it (PermanentCard writes `visibility: hidden`
  // on the card's root); its badges inherit the veil.
  await card.evaluate((element) => {
    (element as HTMLElement).style.visibility = "hidden";
  });
  expect(await card.evaluate((element) => getComputedStyle(element).visibility)).toBe("hidden");
  // Drag up until the shown hint covers the veiled card's centre: nothing
  // painted is there, so it stays.
  await dragRail(page, centre.y - 20 - hintBox.y);
  await expect(hint).toHaveCount(1);
  expect(new Set(await railHintCountsOverFrames(page)), "the hint stays over the veiled card").toEqual(new Set([1]));
  const over = (await hint.boundingBox())!;
  expect(over.y, "premise: the shown hint covers the veiled card's centre").toBeLessThan(centre.y);
  expect(over.y + over.height).toBeGreaterThan(centre.y);

  // Reveal it, recording every painted frame: from the reveal on, none shows
  // the hint over the card.
  await startHintFrames(page, cardSelector);
  await card.evaluate((element) => {
    const record = (window as unknown as { __hintFrames: { frames: unknown[]; revealAt?: number } }).__hintFrames;
    record.revealAt = record.frames.length;
    (element as HTMLElement).style.visibility = "";
  });
  await expect(hint).toHaveCount(0);
  const revealAt = await page.evaluate(() => (window as unknown as { __hintFrames: { revealAt: number } }).__hintFrames.revealAt);
  const frames = await stopHintFrames(page);
  expect(frames.length, "frames were recorded after the reveal").toBeGreaterThan(revealAt);
  expect(frames.slice(revealAt).filter((frame) => frame.drawn && frame.overlap), "frames with the hint over the revealed card").toEqual([]);
  expect(new Set(await railHintCountsOverFrames(page)), "the yielded hint stays hidden").toEqual(new Set([0]));
  expect(await cardTakesTapAtCentre(card), "the revealed card takes a tap at its centre").toBe(true);

  // Down until the hint clears what the pane paints in its column: it returns.
  const parked = centre.y - 20;
  const clear = await protectedBottom(area, hintBox);
  await dragRail(page, clear + 8 - parked);
  await expect(hint).toHaveCount(1);
  expect(new Set(await railHintCountsOverFrames(page)), "the returned hint stays shown").toEqual(new Set([1]));
});

test("4-seat split: a first-run hint over an opponent's veiled creature yields once a wrapper around only veiled things there draws a background", async ({ page }) => {
  await page.setViewportSize({ width: 1600, height: 1200 });
  await loadBoard(page, { seats: 4, scene: "tapped", layout: "split" });
  const rail = page.locator("[data-mobile-action-right]");
  const hint = rail.locator("[data-rail-nudge]");
  const card = page.locator('[data-testid="player-area-3"] [data-permanent-card="104"]');
  await expect(hint).toHaveCount(1);
  await expect(card).toBeVisible();
  await openCustomizeLayout(page);
  await expect(hint).toHaveCount(1);
  const hintBox = (await hint.boundingBox())!;
  const cardBox = (await card.boundingBox())!;
  const centre = { x: cardBox.x + cardBox.width / 2, y: cardBox.y + cardBox.height / 2 };
  expect(centre.x).toBeGreaterThan(hintBox.x + 8);
  expect(centre.x).toBeLessThan(hintBox.x + hintBox.width - 8);

  // The card veiled as a flight veils it, and inside it a visible wrapper over
  // the whole card whose one child, in the flow, stays veiled. Drawing nothing,
  // the wrapper does not count: the hint dragged over it stays.
  await card.evaluate((element) => {
    const root = element as HTMLElement;
    root.style.visibility = "hidden";
    if (getComputedStyle(root).position === "static") root.style.position = "relative";
    const wrapper = document.createElement("div");
    wrapper.setAttribute("data-e2e-paint-wrapper", "");
    wrapper.style.cssText = "position: absolute; inset: 0; visibility: visible; background-color: rgba(0, 0, 0, 0)";
    const veiled = document.createElement("span");
    veiled.style.cssText = "display: block; width: 100%; height: 100%; visibility: hidden";
    wrapper.appendChild(veiled);
    root.appendChild(wrapper);
  });
  const wrapper = card.locator("[data-e2e-paint-wrapper]");
  await dragRail(page, centre.y - 20 - hintBox.y);
  await expect(hint).toHaveCount(1);
  expect(new Set(await railHintCountsOverFrames(page)), "the hint stays over a wrapper that draws nothing").toEqual(new Set([1]));
  const over = (await hint.boundingBox())!;
  const wrapperBox = (await wrapper.boundingBox())!;
  expect(over.y, "premise: the shown hint covers the wrapper's centre").toBeLessThan(wrapperBox.y + wrapperBox.height / 2);
  expect(over.y + over.height).toBeGreaterThan(wrapperBox.y + wrapperBox.height / 2);

  // An opaque red background, computed as a browser writes it, with no alpha
  // part: the wrapper now draws over the hint's band, so the hint yields.
  await wrapper.evaluate((element) => {
    (element as HTMLElement).style.backgroundColor = "red";
  });
  expect(await wrapper.evaluate((element) => getComputedStyle(element).backgroundColor)).toBe("rgb(255, 0, 0)");
  await expect(hint).toHaveCount(0);
  expect(new Set(await railHintCountsOverFrames(page)), "the yielded hint stays hidden").toEqual(new Set([0]));

  // Transparent again: the hint returns.
  await wrapper.evaluate((element) => {
    (element as HTMLElement).style.backgroundColor = "transparent";
  });
  await expect(hint).toHaveCount(1);
});

test("4-seat split: a first-run hint shows over an opponent's staggered pair of veiled creatures, its count button clear, and yields once one is revealed", async ({ page }) => {
  await page.setViewportSize({ width: 1600, height: 1200 });
  await loadBoard(page, { seats: 4, scene: "pair", layout: "split" });
  const rail = page.locator("[data-mobile-action-right]");
  const hint = rail.locator("[data-rail-nudge]");
  const area = page.getByTestId("player-area-3");
  // Seat 3's two Grizzly Bears, grouped and drawn staggered: both faces
  // positioned over the group, which the spacer under them sizes.
  const faces = [104, 173].map((id) => area.locator(`[data-permanent-card="${id}"]`));
  // `has` is matched inside each candidate, so its locators must not start from the area.
  const group = area.locator("[data-board-surface]")
    .filter({ has: page.locator('[data-permanent-card="104"]') })
    .filter({ has: page.locator('[data-permanent-card="173"]') })
    .last();
  const count = group.getByRole("button", { name: "Expand Grizzly Bears group" });
  await expect(hint).toHaveCount(1);
  for (const face of faces) await expect(face).toBeVisible();
  await openCustomizeLayout(page);
  await expect(hint).toHaveCount(1);
  const hintBox = (await hint.boundingBox())!;
  const groupBox = (await group.boundingBox())!;
  const centre = { x: groupBox.x + groupBox.width / 2, y: groupBox.y + groupBox.height / 2 };
  expect(centre.x).toBeGreaterThan(hintBox.x + 8);
  expect(centre.x).toBeLessThan(hintBox.x + hintBox.width - 8);
  expect(hintBox.y).toBeGreaterThan(groupBox.y + groupBox.height + 40);

  // Both faces veiled as a flight veils them. Drag up until the shown hint
  // covers the group's centre: nothing painted is there, so it stays.
  for (const face of faces) {
    await face.evaluate((element) => {
      (element as HTMLElement).style.visibility = "hidden";
    });
  }
  await dragRail(page, centre.y - 20 - hintBox.y);
  await expect(hint).toHaveCount(1);
  expect(new Set(await railHintCountsOverFrames(page)), "the hint stays over the veiled pair").toEqual(new Set([1]));
  const over = (await hint.boundingBox())!;
  const countBox = (await count.boundingBox())!;
  expect(over.y, "premise: the shown hint covers the group's centre").toBeLessThan(centre.y);
  expect(over.y + over.height).toBeGreaterThan(centre.y);
  expect(over.y, "premise: the count button is clear of the hint").toBeGreaterThan(countBox.y + countBox.height);

  // The top face is revealed where it was: the hint yields.
  await faces[1].evaluate((element) => {
    (element as HTMLElement).style.visibility = "";
  });
  await expect(hint).toHaveCount(0);
  expect(new Set(await railHintCountsOverFrames(page)), "the yielded hint stays hidden").toEqual(new Set([0]));
});

test("4-seat split, collapsed lands: a first-run hint yields over an opponent's lands summary, which stays tappable, and returns with room", async ({ page }) => {
  // Each opponent controls only a Forest, and lands are collapsed: seat 3's
  // middle row holds its lands summary button and no permanent card.
  await page.setViewportSize({ width: 1600, height: 1200 });
  await loadBoard(page, { seats: 4, scene: "lands-only", layout: "split", collapsedZone: "lands" });
  const rail = page.locator("[data-mobile-action-right]");
  const hint = rail.locator("[data-rail-nudge]");
  const area = page.getByTestId("player-area-3");
  const summary = area.locator('button[data-grouped-ids~="113"]');
  await expect(hint).toHaveCount(1);
  await expect(summary).toBeVisible();
  await expect(area.locator("[data-permanent-card]")).toHaveCount(0);
  await openCustomizeLayout(page);
  await expect(hint).toHaveCount(1);
  const hintBox = (await hint.boundingBox())!;
  const summaryBox = (await summary.boundingBox())!;
  const centre = { x: summaryBox.x + summaryBox.width / 2, y: summaryBox.y + summaryBox.height / 2 };
  // Premises: the summary sits in the hint's column, above the hint.
  expect(centre.x).toBeGreaterThan(hintBox.x + 8);
  expect(centre.x).toBeLessThan(hintBox.x + hintBox.width - 8);
  expect(hintBox.y).toBeGreaterThan(summaryBox.y + summaryBox.height + 40);

  // Drag up until the shown hint would cover the summary's centre.
  await dragRail(page, centre.y - 20 - hintBox.y);
  await expect(hint).toHaveCount(0);
  expect(new Set(await railHintCountsOverFrames(page)), "the yielded hint stays hidden").toEqual(new Set([0]));
  expect(await cardTakesTapAtCentre(summary), "the covered summary takes a tap at its centre").toBe(true);

  // Down until the hint clears what the pane paints in its column (the
  // summary, and its resize grip while Customize Layout is open) by 8 px: it
  // returns and stays.
  const parked = centre.y - 20;
  const clear = await protectedBottom(area, hintBox);
  expect(clear).toBeGreaterThanOrEqual(summaryBox.y + summaryBox.height - 0.5);
  await dragRail(page, clear + 8 - parked);
  await expect(hint).toHaveCount(1);
  expect(new Set(await railHintCountsOverFrames(page)), "the returned hint stays shown").toEqual(new Set([1]));
  const returned = (await hint.boundingBox())!;
  expect(returned.y).toBeGreaterThanOrEqual(clear);
  expect(returned.y).toBeLessThan(clear + 16);
  expect(await cardTakesTapAtCentre(summary)).toBe(true);
});

/**
 * Within `column`'s x range in an opponent's `area`: the bottom of the element
 * `own`, as its scrollports show it, and the lowest bottom of everything else a
 * first-run hint keeps clear of (as `protectedBottom` finds it) once `own` and
 * its descendants are left out, except those matching `keep` inside it.
 */
async function ownAndRestBottoms(area: Locator, own: Locator, keep: string, column: { x: number; width: number }) {
  const ownHandle = await own.elementHandle();
  return area.evaluate((element, { own, keep, column }) => {
    if (!own) throw new Error("no own element");
    const scrollports = "[data-stack-pile-scroller], [data-opponent-rows-scroller], [data-card-swing-clip]";
    const roots = [
      "[data-permanent-card]", "[data-grouped-ids]", "[data-object-id]", "[data-command-dock]",
      "[data-board-surface]", "button", '[role="button"]', '[role="slider"]',
    ].join(", ");
    const shown = (inner: Element) => {
      let rect = inner.getBoundingClientRect();
      for (let port = inner.closest(scrollports); port; port = port.parentElement?.closest(scrollports) ?? null) {
        const band = port.getBoundingClientRect();
        const top = Math.min(Math.max(rect.top, band.top), band.bottom);
        const bottom = Math.max(Math.min(rect.bottom, band.bottom), band.top);
        rect = new DOMRect(rect.left, top, rect.width, bottom - top);
      }
      return rect;
    };
    const kept = new Set(Array.from(own.querySelectorAll(keep)));
    const rest = new Set<Element>();
    for (const root of Array.from(element.querySelectorAll(roots))) {
      if (root.closest('[data-opponent-rows-scroller], [data-debug-label="HUD"]')) continue;
      for (const inner of [root, ...Array.from(root.querySelectorAll("*"))]) {
        if ((inner === own || own.contains(inner)) && !kept.has(inner)) continue;
        rest.add(inner);
      }
    }
    const inColumn = (rect: DOMRect) => rect.width > 0 && rect.height > 0
      && rect.right > column.x && rect.left < column.x + column.width;
    const ownRect = shown(own);
    if (!inColumn(ownRect)) throw new Error("premise: the element is not in the hint's column");
    const rects = [
      ...Array.from(element.querySelectorAll("[data-opponent-rows-scroller]"), (scroller) => scroller.getBoundingClientRect()),
      ...Array.from(rest, shown),
    ].filter(inColumn);
    return { own: ownRect.bottom, rest: Math.max(...rects.map((rect) => rect.bottom)) };
  }, { own: ownHandle, keep, column: { x: column.x, width: column.width } });
}

test("4-seat split, collapsed lands: a first-run hint yields over only the transparent rim of the lands summary's resize grip, which still takes the pointer there", async ({ page }) => {
  // Customize Layout gives seat 3's lands summary its resize handle: a 36 px
  // slider that paints nothing itself, around a 20 px grip (ResizeHandle.tsx).
  await page.setViewportSize({ width: 1600, height: 1200 });
  await loadBoard(page, { seats: 4, scene: "lands-only", layout: "split", collapsedZone: "lands" });
  const rail = page.locator("[data-mobile-action-right]");
  const hint = rail.locator("[data-rail-nudge]");
  const area = page.getByTestId("player-area-3");
  await expect(hint).toHaveCount(1);
  await openCustomizeLayout(page);
  await expect(hint).toHaveCount(1);
  const slider = area.getByRole("slider", { name: "Resize" });
  await expect(slider).toHaveCount(1);
  const grip = slider.locator(":scope > span[aria-hidden]");
  expect(await slider.evaluate((element) => getComputedStyle(element).backgroundColor), "premise: the slider paints no fill").toBe("rgba(0, 0, 0, 0)");
  const hintBox = (await hint.boundingBox())!;
  const sliderBox = (await slider.boundingBox())!;
  const gripBox = (await grip.boundingBox())!;
  // Premises: below the grip only the slider's transparent rim is in the
  // hint's column, and the hint starts below it.
  const bottoms = await ownAndRestBottoms(area, slider, ":scope > span[aria-hidden]", hintBox);
  expect(bottoms.rest).toBeGreaterThanOrEqual(gripBox.y + gripBox.height - 0.5);
  expect(bottoms.own - bottoms.rest, "premise: the rim reaches past everything else").toBeGreaterThan(3);
  expect(hintBox.y).toBeGreaterThan(bottoms.own + 40);

  // Park the hint's top inside the rim, below the grip: it yields.
  const park = (bottoms.own + bottoms.rest) / 2;
  await dragRail(page, park - hintBox.y);
  await expect(hint).toHaveCount(0);
  expect(new Set(await railHintCountsOverFrames(page)), "the yielded hint stays hidden").toEqual(new Set([0]));
  // The rim still takes the pointer: nothing is drawn over it.
  const rimPoint = { x: sliderBox.x + sliderBox.width / 2, y: (bottoms.own + park) / 2 };
  expect(await slider.evaluate((element, point) => {
    const hit = document.elementFromPoint(point.x, point.y);
    return hit !== null && (hit === element || element.contains(hit));
  }, rimPoint), "the rim below the grip takes the pointer").toBe(true);

  // Down until the hint clears the rim by 8 px: it returns and stays.
  await dragRail(page, bottoms.own + 8 - park);
  await expect(hint).toHaveCount(1);
  expect(new Set(await railHintCountsOverFrames(page)), "the returned hint stays shown").toEqual(new Set([1]));
});

test("4-seat split, art crop: a first-run hint yields over the part of a planeswalker's loyalty shield that reaches past its card and numeral", async ({ page }) => {
  // Seat 3's Jace Beleren, as an art crop: its loyalty badge sits 5 px past the
  // face's bottom (ArtCropCard.tsx), its shield drawn by mana-font glyphs on
  // empty elements (the font's ::before), its numeral in the middle.
  await page.setViewportSize({ width: 1600, height: 1200 });
  await loadBoard(page, { seats: 4, scene: "planeswalker", layout: "split", display: "art_crop" });
  const rail = page.locator("[data-mobile-action-right]");
  const hint = rail.locator("[data-rail-nudge]");
  const area = page.getByTestId("player-area-3");
  const card = area.locator('[data-permanent-card="104"]');
  const badge = card.locator('[data-loyalty-badge="total"]');
  await expect(hint).toHaveCount(1);
  await expect(badge).toBeVisible();
  const glyphs = badge.locator("i.ms");
  await expect(glyphs).toHaveCount(3);
  expect(await glyphs.first().evaluate((element) => ({
    children: element.childNodes.length,
    glyph: getComputedStyle(element, "::before").content,
    font: getComputedStyle(element).fontFamily,
  })), "premise: an empty element whose shield the mana font's ::before draws").toEqual(expect.objectContaining({ children: 0, font: expect.stringContaining("Mana") }));
  expect(await glyphs.first().evaluate((element) => getComputedStyle(element, "::before").content)).not.toBe("none");
  await openCustomizeLayout(page);
  await expect(hint).toHaveCount(1);
  const hintBox = (await hint.boundingBox())!;
  // Premises: the shield reaches past the card's face and its numeral (and
  // everything else in the hint's column), and the hint starts below it.
  const bottoms = await ownAndRestBottoms(area, badge, ":scope > span:last-child", hintBox);
  const numeral = (await badge.locator(":scope > span:last-child").boundingBox())!;
  expect(await badge.locator(":scope > span:last-child").textContent()).toBe("3");
  expect(bottoms.rest).toBeGreaterThanOrEqual(numeral.y + numeral.height - 0.5);
  expect(bottoms.own - bottoms.rest, "premise: the shield reaches past everything else").toBeGreaterThan(3);
  expect(hintBox.y).toBeGreaterThan(bottoms.own + 40);

  // Park the hint's top inside the shield's lower rim: it yields.
  const park = (bottoms.own + bottoms.rest) / 2;
  await dragRail(page, park - hintBox.y);
  await expect(hint).toHaveCount(0);
  expect(new Set(await railHintCountsOverFrames(page)), "the yielded hint stays hidden").toEqual(new Set([0]));

  // Down until the hint clears the shield by 8 px: it returns and stays.
  await dragRail(page, bottoms.own + 8 - park);
  await expect(hint).toHaveCount(1);
  expect(new Set(await railHintCountsOverFrames(page)), "the returned hint stays shown").toEqual(new Set([1]));
});

// Each opponent has only its commander, shown inline as its card or compact as
// the dock's button; seat 3's is found by the dock's structure.
const commandDockCases = [
  { dock: "inline", surface: '[data-command-dock="opponent"] [data-object-id="163"]' },
  { dock: "compact", surface: '[data-command-dock="opponent"] > button' },
] as const;
for (const { dock, surface } of commandDockCases) test(`4-seat split, ${dock} command dock: a first-run hint yields over an opponent's commander, which stays tappable, and returns with room`, async ({ page }) => {
  await page.setViewportSize({ width: 1600, height: 1200 });
  await loadBoard(page, { seats: 4, scene: "commanders", layout: "split", commandZoneDisplay: dock });
  const rail = page.locator("[data-mobile-action-right]");
  const hint = rail.locator("[data-rail-nudge]");
  const area = page.getByTestId("player-area-3");
  const target = area.locator(surface);
  await expect(hint).toHaveCount(1);
  await expect(target).toBeVisible();
  await expect(area.locator("[data-permanent-card]")).toHaveCount(0);
  await openCustomizeLayout(page);
  await expect(hint).toHaveCount(1);
  const hintBox = (await hint.boundingBox())!;
  const box = (await target.boundingBox())!;
  const centre = { x: box.x + box.width / 2, y: box.y + box.height / 2 };
  // Premises: the commander sits in the hint's column, above the hint.
  expect(centre.x).toBeGreaterThan(hintBox.x + 8);
  expect(centre.x).toBeLessThan(hintBox.x + hintBox.width - 8);
  expect(hintBox.y).toBeGreaterThan(box.y + box.height + 40);

  // Drag up until the shown hint would cover the commander's centre.
  await dragRail(page, centre.y - 20 - hintBox.y);
  await expect(hint).toHaveCount(0);
  expect(new Set(await railHintCountsOverFrames(page)), "the yielded hint stays hidden").toEqual(new Set([0]));
  expect(await cardTakesTapAtCentre(target), "the covered commander takes a tap at its centre").toBe(true);

  // Down until the hint clears what the pane paints in its column (the dock)
  // by 8 px: it returns and stays.
  const parked = centre.y - 20;
  const clear = await protectedBottom(area, hintBox);
  expect(clear).toBeGreaterThanOrEqual(box.y + box.height - 0.5);
  await dragRail(page, clear + 8 - parked);
  await expect(hint).toHaveCount(1);
  expect(new Set(await railHintCountsOverFrames(page)), "the returned hint stays shown").toEqual(new Set([1]));
  const returned = (await hint.boundingBox())!;
  expect(returned.y).toBeGreaterThanOrEqual(clear);
  expect(returned.y).toBeLessThan(clear + 16);
  expect(await cardTakesTapAtCentre(target)).toBe(true);
});

// ---- The corner action panel: one column of rows in reading order (engine offers,
// the primary action, then the secondary row), one height per row kind, labels that
// wrap only at spaces. Every view below is measured, not eyeballed: no word breaks
// across lines, no clipped or overflowing label, nothing overlapping, the panel inside
// the viewport, equal heights in a row, and 44px targets on touch.
type CornerView = {
  name: string; width: number; height: number; touch: boolean; log: "open" | "closed";
  /** The empty-stack (two row) panel. */
  panel: [number, number];
  primary: number; secondary: number; offer: number; gap: number;
  /** Offer rows shown before the list scrolls. */
  offerRows: number;
  /** Also run the six-offer and German checks here. */
  deep?: boolean;
  /** How far main zooms the corner column above 1080p; the sizes here are before that zoom. */
  grow?: number;
  /** The 152px portrait rail stacks the secondary buttons in one column. */
  portrait?: boolean;
};
// Beside the slim bar (1024px wide and up, above the compact height) the panel is sized by the screen: 160px wide up
// to 1366px and 200px at 1920px, with 34/24px rows at 768px tall and 40/28px from 1080px, 44px on touch. The other
// views keep main's panel.
const cornerViews: CornerView[] = [
  { name: "1920x1080", width: 1920, height: 1080, touch: false, log: "closed", panel: [200, 82], primary: 40, secondary: 28, offer: 32, gap: 4, offerRows: 6, deep: true },
  { name: "1920x1080", width: 1920, height: 1080, touch: false, log: "open", panel: [200, 82], primary: 40, secondary: 28, offer: 32, gap: 4, offerRows: 6 },
  { name: "3840x2160", width: 3840, height: 2160, touch: false, log: "closed", panel: [200, 82], primary: 40, secondary: 28, offer: 32, gap: 4, offerRows: 6, grow: 1.6 },
  { name: "1366x768", width: 1366, height: 768, touch: false, log: "closed", panel: [160, 72], primary: 34, secondary: 24, offer: 28, gap: 4, offerRows: 4 },
  { name: "1366x768", width: 1366, height: 768, touch: false, log: "open", panel: [160, 72], primary: 34, secondary: 24, offer: 28, gap: 4, offerRows: 4, deep: true },
  { name: "1280x480", width: 1280, height: 480, touch: false, log: "closed", panel: [240, 102], primary: 44, secondary: 40, offer: 40, gap: 4, offerRows: 3, deep: true },
  { name: "1280x480", width: 1280, height: 480, touch: false, log: "open", panel: [200, 110], primary: 48, secondary: 48, offer: 48, gap: 4, offerRows: 3, deep: true },
  { name: "900x740", width: 900, height: 740, touch: false, log: "closed", panel: [270, 102], primary: 44, secondary: 40, offer: 40, gap: 4, offerRows: 4 },
  { name: "1180x820", width: 1180, height: 820, touch: true, log: "closed", panel: [160, 102], primary: 44, secondary: 44, offer: 44, gap: 4, offerRows: 4 },
  { name: "1180x820", width: 1180, height: 820, touch: true, log: "open", panel: [160, 102], primary: 44, secondary: 44, offer: 44, gap: 4, offerRows: 4 },
  { name: "1024x768", width: 1024, height: 768, touch: true, log: "open", panel: [160, 102], primary: 44, secondary: 44, offer: 44, gap: 4, offerRows: 4, deep: true },
  { name: "1024x768", width: 1024, height: 768, touch: true, log: "closed", panel: [160, 102], primary: 44, secondary: 44, offer: 44, gap: 4, offerRows: 4 },
  // iPad Pro 12.9", both ways up: 1024px wide is not below the 64rem portrait query, so it keeps the side rail.
  { name: "1366x1024", width: 1366, height: 1024, touch: true, log: "closed", panel: [160, 102], primary: 44, secondary: 44, offer: 44, gap: 4, offerRows: 6, deep: true },
  { name: "1366x1024", width: 1366, height: 1024, touch: true, log: "open", panel: [160, 102], primary: 44, secondary: 44, offer: 44, gap: 4, offerRows: 6 },
  { name: "1024x1366", width: 1024, height: 1366, touch: true, log: "closed", panel: [160, 102], primary: 44, secondary: 44, offer: 44, gap: 4, offerRows: 6, deep: true },
  { name: "1024x1366", width: 1024, height: 1366, touch: true, log: "open", panel: [160, 102], primary: 44, secondary: 44, offer: 44, gap: 4, offerRows: 6 },
  { name: "768x1024", width: 768, height: 1024, touch: true, log: "closed", panel: [152, 106], primary: 44, secondary: 44, offer: 56, gap: 4, offerRows: 6, portrait: true },
  { name: "820x1180", width: 820, height: 1180, touch: true, log: "closed", panel: [152, 106], primary: 44, secondary: 44, offer: 56, gap: 4, offerRows: 6, deep: true, portrait: true },
];

/** Every offer, scrolled into view in turn, is inside the offer list and on screen. */
async function offersReachable(page: Page) {
  return page.evaluate(() => {
    const offers = document.querySelector(".corner-action-offers");
    if (!offers) return null;
    const buttons = Array.from(offers.querySelectorAll("button")) as HTMLElement[];
    const reachable = buttons.map((button) => {
      button.scrollIntoView({ block: "nearest" });
      const box = button.getBoundingClientRect(), list = offers.getBoundingClientRect();
      return box.top >= list.top - 0.5 && box.bottom <= list.bottom + 0.5 && box.top >= 0 && box.bottom <= window.innerHeight;
    });
    return { count: buttons.length, scrollable: offers.scrollHeight > offers.clientHeight + 1, reachable };
  });
}

// The rail is a box-scalable widget: under a transform scale the panel's border and padding scale with it, and the
// bands must still reach its inner edges. A check that mixed scaled boxes with unscaled padding failed above 1.14x.
for (const railScale of [0.7, 1.5, 2]) {
  for (const [windowName, options] of [["empty-stack window", { scene: "tapped" }], ["spell window with two offers", { scene: "stack-creature", licidCount: 2 }]] as const) {
    test.describe(`corner panel at rail scale ${railScale}`, () => {
      test.use({ viewport: { width: 1920, height: 1080 } });
      test(`${windowName}: the bands reach the panel's inner edges`, async ({ page }) => {
        await loadBoard(page, { layout: "split", logPanelLastChoice: "closed", railScale, ...options });
        await expect(page.locator("[data-action-button-panel]")).toBeVisible();
        const m = await measureCornerPanel(page);
        expect(m.scale, "the panel is painted at the rail's scale").toBeCloseTo(railScale, 1);
        if ("licidCount" in options) expect(m.rows.map((row) => row.kind)).toEqual(["offers", "primary", "secondary"]);
        expectBandsFillPanel(m);
      });
    });
  }
}

for (const view of cornerViews) {
  test.describe(`corner panel ${view.name}, log ${view.log}`, () => {
    test.use({ viewport: { width: view.width, height: view.height }, hasTouch: view.touch, isMobile: view.touch });
    const heights = (m: Awaited<ReturnType<typeof measureCornerPanel>>) => Object.fromEntries(
      (["primary", "secondary", "offers"] as const).map((kind) => [
        kind, [...new Set(m.rows.filter((row) => row.kind === kind).flatMap((row) => row.buttons.map((b) => Math.round((b.box!.h / (view.grow ?? 1)) * 10) / 10)))],
      ]));
    const expectSize = (m: Awaited<ReturnType<typeof measureCornerPanel>>, offers: number) => {
      const shown = Math.min(offers, view.offerRows);
      // A 152px portrait rail stacks End turn over Resolve all, one more secondary row.
      const stacked = view.portrait && (m.rows.find((row) => row.kind === "secondary")?.buttons.length ?? 0) > 1 ? view.secondary + view.gap : 0;
      const grow = view.grow ?? 1;
      const width = m.panel!.w / grow;
      // A wide system font (the hosted runner's DejaVu Sans) widens the rail only so that a one-line offer row keeps its whole name.
      if (width > view.panel[0] + 0.05) {
        const offerLines = m.rows.filter((row) => row.kind === "offers").flatMap((row) => row.buttons.map((b) => b.lineCount));
        expect(offerLines.length).toBeGreaterThan(0);
        expect(Math.max(...offerLines)).toBe(1);
        expect(width).toBeLessThan(view.panel[0] * 1.2);
      } else {
        expect(width).toBeCloseTo(view.panel[0], 1);
      }
      // Under the zoom the 1px border snaps to a device pixel, so a grown panel is under 1px off its scaled size.
      const off = Math.abs(m.panel!.h / grow - (view.panel[1] + shown * (view.offer + view.gap) + stacked));
      labelled(off, `${offers} offer rows: ${shown} shown`).toBeLessThan(view.grow ? 1 : 0.05);
      const h = heights(m);
      expect(h.primary).toEqual([view.primary]);
      expect(h.secondary).toEqual([view.secondary]);
      expect(h.offers).toEqual(offers > 0 ? [view.offer] : []);
      expectBandsFillPanel(m);
    };
    const load = async (page: Page, options: Parameters<typeof loadBoard>[1]) => {
      await loadBoard(page, { layout: "split", logPanelLastChoice: view.log, ...options });
      // The region's name is localized; the English boards prove the log state.
      if (options?.language !== "de") {
        const log = page.getByRole("region", { name: "Game log panel", exact: true });
        if (view.log === "open") await expect(log).toBeVisible();
        else await expect(log).toBeHidden();
      }
      await expect(page.locator("[data-action-button-panel]")).toBeVisible();
      return measureCornerPanel(page);
    };

    test("empty-stack window: Go to Combat over End turn, the fixed two-row size", async ({ page }) => {
      const m = await load(page, { scene: "tapped" });
      expect(m.rows.map((row) => row.kind)).toEqual(["primary", "secondary"]);
      expectSize(m, 0);
      expectCleanPanel(m, { touch: view.touch });
    });

    test("spell window with two offers: offers, Resolve, then End turn and Resolve all", async ({ page }) => {
      const m = await load(page, { scene: "stack-creature", licidCount: 2 });
      expect(m.rows.map((row) => row.kind)).toEqual(["offers", "primary", "secondary"]);
      expect(m.rows[2].buttons.map((b) => b.text)).toEqual(["End turn", "Resolve all"]);
      expect(m.rows[0].buttons.map((b) => b.text), "the whole offer name, with its dash").toEqual(["End Calming Licid's effect —", "End Convulsing Licid's effect —"]);
      expectSize(m, 2);
      expectCleanPanel(m, { touch: view.touch });
    });

    test("declaring attackers keeps the two-row size", async ({ page }) => {
      const m = await load(page, { scene: "attackers" });
      expect(m.rows.map((row) => row.kind)).toEqual(["primary", "secondary"]);
      expect(m.rows[0].buttons[0].text).toBe("Attack with None");
      expect(m.rows[1].buttons[0].text).toBe("Attack with All");
      expectSize(m, 0);
      expectCleanPanel(m, { touch: view.touch });
      await page.locator(".corner-action-secondary button").first().click();
      const picked = await measureCornerPanel(page);
      expect(picked.rows[0].buttons[0].text).toMatch(/^Confirm Attackers/);
      expect(picked.rows[1].buttons[0].text).toBe("Clear Attackers");
      expectSize(picked, 0);
      expectCleanPanel(picked, { touch: view.touch });
    });

    test("a double click on Attack with All never reaches Confirm Attackers", async ({ page }) => {
      await load(page, { scene: "attackers" });
      const first = page.locator(".corner-action-secondary button").first();
      await expect(first).toHaveText(/^Attack with All/);
      const box = (await first.boundingBox())!;
      const x = box.x + box.width / 2, y = box.y + box.height / 2;
      const buttonAt = () => page.evaluate(([px, py]) => document.elementFromPoint(px, py)?.closest("button")?.textContent?.trim() ?? null, [x, y]);
      // The first click arms the selection and redraws the panel; the second lands on the same screen point.
      await page.mouse.click(x, y);
      await expect(page.getByRole("button", { name: /^Confirm Attackers/ })).toBeVisible();
      expect(await buttonAt()).toBe("Clear Attackers");
      await page.mouse.click(x, y);
      // Whether the app reads the second click as the same tap or as Clear Attackers, nothing was declared:
      // the attackers prompt is still up and no declaration moved the game on.
      await expect(page.locator(".corner-action-panel button", { hasText: /^(Attack with All|Attack with None|Confirm Attackers|Clear Attackers)/ }).first()).toBeVisible();
    });

    if (view.deep) {
      test("six offers: the list scrolls a whole row at a time and every offer is reachable", async ({ page }) => {
        const m = await load(page, { scene: "tapped", licidCount: 6 });
        expect(m.rows.map((row) => row.kind)).toEqual(["offers", "primary", "secondary"]);
        expect(m.rows[0].buttons).toHaveLength(6);
        expectSize(m, 6);
        const offersBox = m.rows[0].box!;
        const shownRows = m.rows[0].buttons.filter((b) => b.box!.y + b.box!.h <= offersBox.y + offersBox.h + 0.5 && b.box!.y >= offersBox.y - 0.5);
        expect(shownRows, "whole rows only: none is half cut").toHaveLength(view.offerRows);
        expectCleanPanel(m, { touch: view.touch });
        if (view.offerRows < 6) {
          // A wheel over the list, as a player would use it, brings the clipped last offer under the pointer. This runs
          // before offersReachable(), which scrolls the list itself.
          const list = page.locator(".corner-action-offers");
          const last = list.locator("button").last();
          const lastOwnsItsCentre = () => last.evaluate((el) => {
            const box = el.getBoundingClientRect();
            return el.contains(document.elementFromPoint(box.x + box.width / 2, box.y + box.height / 2));
          });
          expect(await list.evaluate((el) => el.scrollTop)).toBe(0);
          expect(await lastOwnsItsCentre(), "the last offer starts clipped").toBe(false);
          const listBox = (await list.boundingBox())!;
          await page.mouse.move(listBox.x + listBox.width / 2, listBox.y + listBox.height / 2);
          await page.mouse.wheel(0, 2000);
          await expect.poll(lastOwnsItsCentre).toBe(true);
        }
        const reach = (await offersReachable(page))!;
        // Six rows show whole where the screen is tall enough; on the short ones the list scrolls.
        expect(reach.scrollable).toBe(view.offerRows < 6);
        expect(reach.reachable).toEqual([true, true, true, true, true, true]);
      });

      test("German labels: the companion offer and the spell window", async ({ page }) => {
        const companion = await load(page, { scene: "tapped", companion: true, language: "de" });
        expect(companion.rows[0].buttons[0].text).toBe("Gefährte auf die Hand");
        expectCleanPanel(companion, { touch: view.touch });
      });
      test("German labels: the Licid offers keep their whole names", async ({ page }) => {
        const offers = await load(page, { scene: "tapped", licidCount: 2, language: "de" });
        expect(offers.rows[0].buttons.map((b) => b.text)).toEqual(["Effekt von Calming Licid beenden —", "Effekt von Convulsing Licid beenden —"]);
        expectCleanPanel(offers, { touch: view.touch });
      });
      test("German labels: Resolve, Resolve all and End turn", async ({ page }) => {
        const spell = await load(page, { scene: "stack-creature", language: "de" });
        expect(spell.rows[1].buttons.map((b) => b.text)).toEqual(["Zug beenden", "Alles auflösen"]);
        expectCleanPanel(spell, { touch: view.touch });
      });
    }
  });
}

// On a touch tablet every pass control is at least a 44px target in both axes.
test.describe("touch tablet", () => {
  test.use({ hasTouch: true, isMobile: true });
  for (const viewport of [{ width: 1180, height: 820 }, { width: 820, height: 1180 }, { width: 768, height: 1024 }]) {
    // "tapped" is a board with an empty stack.
    for (const scene of ["stack-creature", "tapped"] as const) {
      const window = scene === "tapped" ? "empty-stack" : "spell";
      test(`${viewport.width}x${viewport.height}: the ${window} window's pass controls are 44px targets`, async ({ page }) => {
        await page.setViewportSize(viewport);
        await loadBoard(page, { seats: 4, scene, layout: "split" });
        const controls = page.locator("[data-action-button-panel] button");
        await expect(controls).toHaveCount(scene === "tapped" ? 2 : 3);
        for (const box of await controls.evaluateAll((buttons) => buttons.map((button) => {
          const { width, height } = button.getBoundingClientRect();
          return { width, height };
        }))) {
          expect(box.width).toBeGreaterThanOrEqual(44);
          expect(box.height).toBeGreaterThanOrEqual(44);
        }
      });
    }
  }
});

// A system font wider than the one this runs with (DejaVu Sans) wrapped "Pass
// turn" and made the spell window's corner taller than the empty-stack one, so
// the corner moved when the stack emptied. The extra letter spacing stands in
// for that font: the panel and every control keep the size they had, and no
// word breaks or overflows.
test("a wider font keeps the spell window's panel and controls the same size", async ({ page }) => {
  await page.setViewportSize({ width: 1600, height: 1200 });
  await loadBoard(page, { seats: 4, scene: "stack-creature", layout: "split" });
  const panel = page.locator("[data-action-button-panel]");
  const controls = panel.locator("button");
  await expect(controls).toHaveCount(3);
  const measure = async () => ({
    panel: (await panel.boundingBox())!.height,
    controls: await controls.evaluateAll((buttons) => buttons.map((button) => button.getBoundingClientRect().height)),
  });
  const before = await measure();
  // The full two-row panel on this board, beside the slim bar: the 40px primary over 28px secondaries.
  expect(before.panel).toBeCloseTo(82, 0);
  expect(before.controls).toEqual([40, 28, 28]);
  await page.addStyleTag({ content: "[data-action-button-panel] button { letter-spacing: 0.12em; }" });
  expect(await measure()).toEqual(before);
  // The labels refit to the new font on the next frames (useCornerLabelFit): the sizes above hold at once, the words once
  // the labels have been measured again.
  await page.evaluate(() => new Promise<void>((resolve) => {
    let frames = 4;
    const tick = () => (--frames > 0 ? requestAnimationFrame(tick) : resolve());
    requestAnimationFrame(tick);
  }));
  expect(await measure()).toEqual(before);
  expectCleanPanel(await measureCornerPanel(page), { touch: false });
});

// The short, tight rail (1024x480 with the log closed, 1280x480 with it docked): every
// scene fits two rows of 48px buttons inside the 200px panel.
for (const { viewport, logOpen } of [
  { viewport: { width: 1024, height: 480 }, logOpen: false },
  { viewport: { width: 1280, height: 480 }, logOpen: true },
]) {
  for (const scene of ["stack-creature", "held-response", "attackers"] as const) {
    test(`${viewport.width}x${viewport.height}${logOpen ? ", docked log" : ""}: ${scene} controls stay inside the tight short panel`, async ({ page }) => {
      await page.setViewportSize(viewport);
      await loadBoard(page, { seats: 4, scene, layout: "split", logPanelLastChoice: logOpen ? "open" : "closed" });
      const log = page.getByRole("region", { name: "Game log panel", exact: true });
      if (logOpen) await expect(log).toBeVisible();
      else await expect(log).toBeHidden();
      const panel = page.locator("[data-action-button-panel]");
      const controls = panel.getByRole("button");
      await expect(controls).toHaveCount(scene === "attackers" ? 2 : 3);
      if (scene === "held-response") {
        await expect(panel.getByRole("button", { name: "Stop passing", exact: true })).toBeVisible();
      } else if (scene === "attackers") {
        await expect(panel.getByRole("button", { name: "Attack with All", exact: true })).toBeVisible();
        await expect(panel.getByRole("button", { name: "Attack with None", exact: true })).toBeVisible();
      }
      const check = async () => {
        const m = await measureCornerPanel(page);
        // This must remain the 200px rail, not a wider panel.
        expect(m.panel!.w).toBeCloseTo(200, 0);
        for (const button of m.buttons) expect(button.box!.h).toBe(48);
        expectCleanPanel(m, { touch: false });
      };
      await check();
      if (scene === "attackers") {
        await panel.getByRole("button", { name: "Attack with All", exact: true }).click();
        await expect(panel.getByRole("button", { name: "Clear Attackers", exact: true })).toBeVisible();
        // The selected-attacker set must fit as well, not just the empty one.
        await check();
      }
    });
  }
}


test("4-seat split, normal motion: a first-run hint due as the last stack entry resolves is never painted over the opponent's creature that entry taps into its band", async ({ page }) => {
  const viewport = { width: 1600, height: 1200 };
  // The hint's footprint at this size, from a board where it shows (the same
  // saved preferences; the rail is the same with an empty stack).
  const probe = await page.context().newPage();
  await probe.setViewportSize(viewport);
  await loadBoard(probe, { seats: 4, scene: "tapped", layout: "split", motion: "normal" });
  const probeRail = probe.locator("[data-mobile-action-right]");
  const probeHint = probeRail.locator("[data-rail-nudge]");
  await expect(probeHint).toHaveCount(1);
  const probeHintBox = (await probeHint.boundingBox())!;
  const probeRailBox = (await probeRail.boundingBox())!;
  const gap = await probeRail.evaluate((element) => Number.parseFloat(getComputedStyle(element).rowGap) || 0);
  const footprint = { height: probeHintBox.height + gap, inset: probeRailBox.x + probeRailBox.width - probeHintBox.x };
  await probe.close();

  // Invasion of Kamigawa's trigger on the stack targets seat 3's Grizzly Bears
  // (104); no hint while the stack is up.
  await page.setViewportSize(viewport);
  await loadBoard(page, { seats: 4, scene: "stack-creature", layout: "split", motion: "normal" });
  const rail = page.locator("[data-mobile-action-right]");
  const hint = rail.locator("[data-rail-nudge]");
  const bears = page.getByTestId("player-area-3").locator('[data-permanent-card="104"]');
  await expect(bears).toBeVisible();
  await expect(bears).not.toHaveAttribute("data-tap-angle");
  await expect(hint).toHaveCount(0);

  // Park the rail so the hint, when it is due, would start 1 px below the
  // untapped Bears (an 8-degree tilt reaches only a few px further):
  // clear of them as they stand, inside their tapped picture.
  const untapped = (await bears.boundingBox())!;
  const untappedBottom = untapped.y + untapped.height;
  const railBox = (await rail.boundingBox())!;
  await openCustomizeLayout(page);
  await dragRail(page, untappedBottom + 1 + footprint.height - railBox.y);
  await page.getByRole("button", { name: "Done", exact: true }).click();
  const parkedRail = (await rail.boundingBox())!;
  const band = {
    left: parkedRail.x + parkedRail.width - footprint.inset,
    right: parkedRail.x + parkedRail.width,
    top: parkedRail.y - footprint.height,
  };
  // Premises: the band starts below the untapped Bears, and the Bears' center
  // lies in the band's column.
  expect(band.top).toBeGreaterThan(untappedBottom);
  expect(untapped.x + untapped.width / 2).toBeGreaterThan(band.left + 8);
  expect(untapped.x + untapped.width / 2).toBeLessThan(band.right - 8);

  // Resolve: the stack empties (the hint is due) as the Bears start to turn.
  await startHintFrames(page, '[data-testid="player-area-3"] [data-permanent-card="104"]');
  await page.getByRole("button", { name: "Resolve", exact: true }).click();
  await expect(bears).toHaveAttribute("data-tap-angle", "8");
  await expect.poll(() => bears.evaluate((element) => {
    const { a, b } = new DOMMatrixReadOnly(getComputedStyle(element).transform);
    return Math.atan2(b, a) * 180 / Math.PI;
  })).toBeCloseTo(8, 0);
  // Settled and a while longer.
  await railHintCountsOverFrames(page, 30);
  const frames = await stopHintFrames(page);
  expect(frames.length).toBeGreaterThan(30);
  // No painted frame shows the hint over the turning Bears, and once they rest
  // tapped (reaching into its band) it stays yielded.
  expect(frames.filter((frame) => frame.overlap), "frames with the hint over the Bears").toEqual([]);
  expect(new Set(frames.slice(-30).map((frame) => frame.drawn)), "yielded over the tapped Bears").toEqual(new Set([false]));
  // Premise: the tapped Bears do reach 2 px or more into the band.
  const tapped = (await bears.boundingBox())!;
  expect(tapped.y + tapped.height).toBeGreaterThan(band.top + 2);

  // On the same board, moved 8 px clear of the tapped Bears, the hint draws.
  await openCustomizeLayout(page);
  await dragRail(page, tapped.y + tapped.height + 8 - band.top);
  await expect(hint).toHaveCount(1);
  expect(new Set(await railHintCountsOverFrames(page)), "the hint draws once clear").toEqual(new Set([1]));
  const returned = (await hint.boundingBox())!;
  expect(returned.y).toBeGreaterThanOrEqual(tapped.y + tapped.height);
});

test("a first-run hint yields when a band resize carries an opponent's rows under it, and returns when they move back", async ({ page }) => {
  await page.setViewportSize({ width: 1600, height: 1200 });
  await loadBoard(page, { seats: 2, scene: "tapped", layout: "focused" });
  const rail = page.locator("[data-mobile-action-right]");
  const hint = rail.locator("[data-rail-nudge]");
  const rows = page.getByTestId("player-area-1").locator("[data-opponent-rows-scroller]").first();
  const splitter = page.locator('[data-flex-splitter="top"]');
  await expect(hint).toHaveCount(1);
  await openCustomizeLayout(page);
  // Park the shown hint 12 px below the rows.
  const rowsBox = (await rows.boundingBox())!;
  const hintBox = (await hint.boundingBox())!;
  await dragRail(page, rowsBox.y + rowsBox.height + 12 - hintBox.y);
  await expect(hint).toHaveCount(1);
  const railBox = (await rail.boundingBox())!;

  // Drag the top band's boundary down 24 px: the opponent's area loses 24 px
  // at its top and its rows move down with it, at the same size.
  const moveBoundary = async (dy: number) => {
    const box = (await splitter.boundingBox())!;
    const start = { x: box.x + box.width / 2, y: box.y + box.height / 2 };
    await page.mouse.move(start.x, start.y);
    await page.mouse.down();
    await page.mouse.move(start.x, start.y + dy / 2, { steps: 4 });
    await page.mouse.move(start.x, start.y + dy, { steps: 4 });
    await page.mouse.up();
  };
  await moveBoundary(24);
  await expect(hint).toHaveCount(0);
  expect(new Set(await railHintCountsOverFrames(page)), "the yielded hint stays hidden").toEqual(new Set([0]));
  // Premises: only the band moved the rows. They keep their size and now reach
  // into the hint's band, and the rail did not move: hidden, the rail starts
  // lower, at the hint's former bottom plus the column gap.
  const moved = (await rows.boundingBox())!;
  expect(Math.abs(moved.height - rowsBox.height)).toBeLessThan(0.5);
  expect(moved.y - rowsBox.y).toBeGreaterThan(16);
  expect(moved.y + moved.height).toBeGreaterThan(railBox.y);
  const hiddenRail = (await rail.boundingBox())!;
  expect(hiddenRail.y + hiddenRail.height).toBeCloseTo(railBox.y + railBox.height, 0);

  await moveBoundary(-24);
  await expect(hint).toHaveCount(1);
  expect(new Set(await railHintCountsOverFrames(page)), "the returned hint stays shown").toEqual(new Set([1]));
  const back = (await rows.boundingBox())!;
  expect(Math.abs(back.y - rowsBox.y)).toBeLessThan(2);
});

// A narrow-rail board against a wide-rail one that is wider (700 x 740, then
// 900 x 740) or, at the same width, shorter (900 x 900, then 900 x 885): the
// hint's footprint follows the viewport's height as well as its width. At each
// pair the wide hint's column is clear of the opponent's creatures, so one park
// position meets all three conditions below. The room depends on how the wide
// hint wraps, so on the font: with Noto Sans it measures 50 px and 45 px, and
// DejaVu Sans (the hosted runner's), whose wide hint is taller, leaves less. At
// 760 x 740 the wide column takes in a creature the narrow one does not, and no
// park position exists.
const orientationCases = [
  { change: "a wider", portrait: { width: 700, height: 740 }, landscape: { width: 900, height: 740 } },
  { change: "a shorter, same-width", portrait: { width: 900, height: 900 }, landscape: { width: 900, height: 885 } },
] as const;
for (const { change, portrait, landscape } of orientationCases) test(`a first-run hint measures afresh at a new viewport size: yielded where the rail is narrow, shown once ${change} wide-rail board fits it, yielded again where it is narrow`, async ({ page }) => {
  // The rail keeps one Customize Layout offset across viewport sizes. Where
  // the rail is narrow the hint wraps tall; where it is wide the hint is short.
  // Park the rail where the tall hint covers the rows but the short one fits,
  // and where the tall hint's footprint would still predict a covering.
  const rail = page.locator("[data-mobile-action-right]");
  const hint = rail.locator("[data-rail-nudge]");
  // The lowest protected edge in the hint's column: the rows viewport, and
  // each opponent card outside it.
  const measure = async () => {
    await expect(hint).toHaveCount(1);
    const hintBox = (await hint.boundingBox())!;
    const rowsBottom = await protectedBottom(page.getByTestId("player-area-1"), hintBox);
    const gap = await rail.evaluate((element) => Number.parseFloat(getComputedStyle(element).rowGap) || 0);
    return { top: hintBox.y, height: hintBox.height, rowsBottom, gap };
  };
  await page.setViewportSize(landscape);
  await loadBoard(page, { seats: 2, scene: "tapped", layout: "focused" });
  const wide = await measure();
  await page.setViewportSize(portrait);
  const tall = await measure();
  expect(tall.height, "premise: the hint wraps taller where the rail is narrow").toBeGreaterThan(wide.height + 48);

  // dy keeps the short hint clear (wide.top + dy >= rows bottom), puts the tall
  // hint over the rows (tall.top + dy < rows bottom) and keeps the tall
  // footprint's prediction a covering on the wide-rail board.
  // The corner panel is two rows tall, which leaves the park room about 36 px smaller than with the one-row panel;
  // DejaVu Sans leaves about 10 px (the second pair about 5 px), so each condition is kept 1 px clear.
  const lowest = wide.rowsBottom - wide.top + 1;
  const highest = Math.min(tall.rowsBottom - tall.top, wide.rowsBottom - wide.top - wide.height + tall.height) - 1;
  expect(highest - lowest, "premise: a park position meets all three").toBeGreaterThan(1);
  const dy = Math.round((lowest + highest) / 2);
  await openCustomizeLayout(page);
  await dragRail(page, dy);
  await expect(hint).toHaveCount(0);
  await page.getByRole("button", { name: "Done", exact: true }).click();
  expect(new Set(await railHintCountsOverFrames(page)), "yielded where the rail is narrow").toEqual(new Set([0]));

  await page.setViewportSize(landscape);
  await expect(hint).toHaveCount(1);
  expect(new Set(await railHintCountsOverFrames(page)), "shown on the wide-rail board, measured afresh").toEqual(new Set([1]));
  const shown = await measure();
  expect(shown.top, "it fits clear of the rows").toBeGreaterThanOrEqual(shown.rowsBottom);
  // Premise: the narrow-rail footprint would have kept it yielded here.
  const hiddenRailTop = shown.top + shown.height + shown.gap;
  expect(hiddenRailTop - (tall.height + tall.gap)).toBeLessThan(shown.rowsBottom);

  await page.setViewportSize(portrait);
  await expect(hint).toHaveCount(0);
  expect(new Set(await railHintCountsOverFrames(page)), "yielded again where the rail is narrow").toEqual(new Set([0]));
});

test("a first-run hint follows a split/focused board switch: shown clear of the split rows, yielded again over the focused rows", async ({ page }) => {
  // 1300 px tall: in split, the parked hint and the gap below it end 79 px
  // (Noto Sans) or 59 px (DejaVu Sans, the hosted runner's font, where the hint
  // wraps 20 px taller) above seat 3's creature row. At 1200 px DejaVu Sans
  // brings that band 0.7 px into the row, so the hint rightly yields there.
  await page.setViewportSize({ width: 1600, height: 1300 });
  await loadBoard(page, { seats: 4, scene: "tapped", layout: "focused" });
  const rail = page.locator("[data-mobile-action-right]");
  const hint = rail.locator("[data-rail-nudge]");
  const focusedRows = page.locator("[data-opponent-rows-scroller]");
  await expect(hint).toHaveCount(1);
  await expect(focusedRows.first()).toBeVisible();
  await openCustomizeLayout(page);
  // Park the rail so the shown hint would cross the lowest focused rows by 2 px.
  const lowestRowsBottom = Math.max(...await focusedRows.evaluateAll((elements) =>
    elements.map((element) => element.getBoundingClientRect().bottom)));
  const hintBox = (await hint.boundingBox())!;
  expect(hintBox.y).toBeGreaterThan(lowestRowsBottom + 40);
  await dragRail(page, lowestRowsBottom - 2 - hintBox.y);
  await expect(hint).toHaveCount(0);
  await page.getByRole("button", { name: "Done", exact: true }).click();
  await expect(hint).toHaveCount(0);

  // The menu item's name is its action followed by the current layout's status.
  const toggleLayout = async (action: string) => {
    await page.getByRole("button", { name: "Game menu", exact: true }).click();
    await page.getByRole("button", { name: new RegExp(`^${action}`) }).click();
  };
  await toggleLayout("Switch to split table view");
  await expect(focusedRows).toHaveCount(0);
  await expect(hint).toHaveCount(1);
  expect(new Set(await railHintCountsOverFrames(page)), "the hint stays shown in split").toEqual(new Set([1]));
  // Premise: in split the parked hint clears every opponent card (measured by
  // the cards, not the row mark), so showing it is right, not a missed row.
  const shown = (await hint.boundingBox())!;
  const covered = await page.evaluate((band) => Array.from(document.querySelectorAll(
    '[data-testid^="player-area-"]:not([data-testid="player-area-0"]) [data-permanent-card]'))
    .filter((card) => {
      const rect = card.getBoundingClientRect();
      return rect.right > band.x && rect.left < band.x + band.width && rect.bottom > band.y && rect.top < band.y + band.height;
    }).length, shown);
  expect(covered).toBe(0);
  // Back to the focused board: its rows mount under the parked rail again.
  await toggleLayout("Switch to legacy focused view");
  await expect(focusedRows.first()).toBeVisible();
  await expect(hint).toHaveCount(0);
  expect(new Set(await railHintCountsOverFrames(page)), "the hint yields again over the focused rows").toEqual(new Set([0]));
});

test("a first-run hint yields while the open game log carries the rail over an opponent's rows and returns when it closes", async ({ page }) => {
  // Mobile landscape: the log opens below the board, which shrinks and carries
  // the fixed rail up with it; the rail itself neither resizes nor restyles.
  await page.setViewportSize({ width: 900, height: 700 });
  await loadBoard(page, { seats: 2, scene: "tapped", layout: "focused" });
  const rail = page.locator("[data-mobile-action-right]");
  const hint = rail.locator("[data-rail-nudge]");
  const rows = page.getByTestId("player-area-1").locator("[data-opponent-rows-scroller]").first();
  const log = page.getByRole("region", { name: "Game log panel", exact: true });
  await expect(hint).toHaveCount(1);
  await expect(log).toHaveCount(0);
  const hintBox = (await hint.boundingBox())!;
  // The hint's share of the rail: its box plus the rail's 6 px column gap
  // (gap-1.5), at the default 1x rail scale this test runs at.
  const footprint = hintBox.height + 6;
  const toggleLog = async (name: "Open Game Log" | "Close Game Log") => {
    await page.getByRole("button", { name: "Game menu", exact: true }).click();
    await page.getByRole("button", { name, exact: true }).click();
  };

  await toggleLog("Open Game Log");
  await expect(log).toBeVisible();
  await expect(hint).toHaveCount(0);
  // Premise: drawn on the carried rail, the hint would cross the opponent's rows.
  const carried = (await rail.boundingBox())!;
  const rowsBox = (await rows.boundingBox())!;
  expect(carried.y - footprint).toBeLessThan(rowsBox.y + rowsBox.height);
  expect(new Set(await railHintCountsOverFrames(page)), "the yielded hint stays hidden").toEqual(new Set([0]));

  await toggleLog("Close Game Log");
  await expect(log).toHaveCount(0);
  await expect(hint).toHaveCount(1);
  expect(new Set(await railHintCountsOverFrames(page)), "the returned hint stays shown").toEqual(new Set([1]));
});

async function targetGeometry(target: Locator) {
  return target.evaluate((element) => {
    const rows = element.closest('[data-testid^="player-area-"]')
      ?.querySelector('[data-debug-label="Middle Row"]')?.parentElement?.parentElement;
    if (!rows) throw new Error("No opponent row viewport");
    const card = element.getBoundingClientRect();
    const band = rows.getBoundingClientRect();
    const top = Math.min(Math.max(card.top, band.top), band.bottom);
    const bottom = Math.max(Math.min(card.bottom, band.bottom), band.top);
    return {
      top: card.top, bottom: card.bottom, height: card.height,
      bandTop: band.top, bandBottom: band.bottom,
      visibleHeight: bottom - top,
      rawY: card.top + card.height / 2,
      x: card.left + card.width / 2, y: (top + bottom) / 2,
    };
  });
}

/** The tip of an arrow's head lies on the visible part of its target. A tip under the stack panel counts
 *  only when the panel holds the whole target card, so that nothing of the card is in view beside it. */
async function expectArrowAtVisibleTarget(arrow: Locator, target: Locator) {
  await expect(arrow).toBeVisible();
  const targetId = await target.getAttribute("data-permanent-card");
  await expect.poll(async () => {
    const g = await targetGeometry(target);
    const { x, y, left, right, painted, covered } = await arrow.evaluate((element, id) => {
      const head = element.querySelector<SVGPathElement>("[data-arrow-head]")!.getScreenCTM()!;
      const box = document.querySelector(`[data-permanent-card="${id}"]`)!.getBoundingClientRect();
      const panel = document.querySelector("[data-stack-panel]")?.getBoundingClientRect();
      return {
        x: head.e, y: head.f, left: box.left, right: box.right,
        painted: Number(element.getAttribute("opacity")) > 0,
        covered: panel !== undefined && head.e > panel.left && head.e < panel.right && head.f > panel.top && head.f < panel.bottom
          && !(box.left >= panel.left && box.right <= panel.right && box.top >= panel.top && box.bottom <= panel.bottom),
      };
    }, targetId);
    if (!painted || covered) return Infinity;
    const top = Math.min(Math.max(g.top, g.bandTop), g.bandBottom);
    const bottom = Math.max(Math.min(g.bottom, g.bandBottom), g.bandTop);
    return Math.hypot(Math.max(left - x, 0, x - right), Math.max(top - y, 0, y - bottom));
  }).toBeLessThanOrEqual(0.75);
}

async function partiallyClipTarget(rows: Locator, targetId: number, edge: "top" | "bottom") {
  await rows.evaluate((element, { targetId, edge }) => {
    const target = element.querySelector(`[data-permanent-card="${targetId}"]`);
    if (!target) throw new Error("No arrow target");
    const card = target.getBoundingClientRect();
    const band = element.getBoundingClientRect();
    const visible = Math.min(card.height, band.height) / 3;
    element.scrollTop += edge === "bottom"
      ? card.top - (band.bottom - visible)
      : card.bottom - (band.top + visible);
  }, { targetId, edge });
}

test("compact opponent: Invasion's stack arc tracks the visible Needle or the bottom scroll edge", async ({ page }) => {
  await page.setViewportSize({ width: 844, height: 390 });
  await loadBoard(page, {
    seats: 2, cardSize: "large", withBattle: true, scene: "stack",
    bands: { top: { pct: 6, pxCap: 40 }, bottom: { pct: 6, pxCap: 40 } },
  });
  const area = page.getByTestId("player-area-1");
  const rows = area.locator('[data-debug-label="Middle Row"]').locator("../..");
  const target = area.locator('[data-permanent-card="121"]');
  const arrow = page.locator('[data-arrow-key="400-0"]');
  await expect(page.locator('[data-stack-entry="400"]')).toContainText("Invasion of Kamigawa");
  await expect(arrow).toHaveCount(1); // Real WASM-derived chosen target reached the renderer.
  await expect.poll(() => rows.evaluate((element) => element.scrollHeight - element.clientHeight)).toBeGreaterThan(0);
  await rows.evaluate((element) => { element.scrollTop = 0; });
  await expect.poll(async () => {
    const g = await targetGeometry(target);
    return g.top - g.bandBottom;
  }).toBeGreaterThan(1); // Needle is wholly clipped below the Battle, not merely offscreen.
  await expectArrowAtVisibleTarget(arrow, target);

  await partiallyClipTarget(rows, 121, "bottom");
  const partial = await targetGeometry(target);
  expect(partial.visibleHeight).toBeGreaterThan(0);
  expect(partial.visibleHeight).toBeLessThan(partial.height);
  expect(Math.abs(partial.rawY - partial.y)).toBeGreaterThan(2);
  await expectArrowAtVisibleTarget(arrow, target);
  await rows.evaluate((element) => { element.scrollTop = element.scrollHeight; });
  await expectArrowAtVisibleTarget(arrow, target);
});

test("compact opponent: Bears attacking their controller's Siege track the visible Battle or the top scroll edge", async ({ page }) => {
  // At 390px high the Battle stays partly painted even at the end of the scroll
  // range. This shorter compact screen lets it leave the scroll viewport wholly.
  await page.setViewportSize({ width: 844, height: 330 });
  await loadBoard(page, {
    seats: 2, cardSize: "large", withBattle: true, scene: "combat",
    bands: { top: { pct: 6, pxCap: 40 }, bottom: { pct: 6, pxCap: 40 } },
  });
  const area = page.getByTestId("player-area-1");
  const rows = area.locator('[data-debug-label="Middle Row"]').locator("../..");
  const target = area.locator('[data-permanent-card="131"]');
  const arrows = page.locator("[data-arrow-key*='->']");
  await expect(arrows).toHaveCount(1);
  await expect(area.locator('[data-permanent-card="102"]')).toBeVisible();
  await rows.evaluate((element) => { element.scrollTop = element.scrollHeight; });
  await expect.poll(async () => {
    const g = await targetGeometry(target);
    return g.bandTop - g.bottom;
  }).toBeGreaterThan(1);
  await expectArrowAtVisibleTarget(arrows.last(), target);

  await partiallyClipTarget(rows, 131, "top");
  const partial = await targetGeometry(target);
  expect(partial.visibleHeight).toBeGreaterThan(0);
  expect(partial.visibleHeight).toBeLessThan(partial.height);
  expect(Math.abs(partial.rawY - partial.y)).toBeGreaterThan(2);
  await expectArrowAtVisibleTarget(arrows.last(), target);
  await rows.evaluate((element) => { element.scrollTop = 0; });
  await expectArrowAtVisibleTarget(arrows.last(), target);
});

async function supportIsPainted(target: Locator) {
  return target.evaluate((element) => {
    const rows = element.closest('[data-testid^="player-area-"]')
      ?.querySelector('[data-debug-label="Middle Row"]')?.parentElement?.parentElement;
    if (!rows) throw new Error("No opponent row viewport");
    const card = element.getBoundingClientRect();
    const band = rows.getBoundingClientRect();
    const top = Math.max(card.top, band.top);
    const bottom = Math.min(card.bottom, band.bottom);
    if (bottom - top < 10) return false;
    return element.contains(document.elementFromPoint(card.left + card.width / 2, (top + bottom) / 2));
  });
}

test("Tab skips empty opponent rows, then enters populated overflowing rows and reveals support", async ({ page }) => {
  await page.setViewportSize({ width: 844, height: 390 });
  const options = {
    seats: 2 as const, cardSize: "large" as const,
    bands: { top: { pct: 6, pxCap: 40 }, bottom: { pct: 6, pxCap: 40 } },
  };
  await loadBoard(page, { ...options, scene: "empty" });
  const area = page.getByTestId("player-area-1");
  const rows = area.locator("[data-opponent-rows-scroller]");
  await expect(area.locator("[data-permanent-card]")).toHaveCount(0);
  expect(await rows.evaluate((element) => element.scrollHeight - element.clientHeight)).toBe(0);
  await expect(rows).toHaveAttribute("tabindex", "-1");
  await expect(rows).not.toHaveAttribute("role", "region");
  // Focus is allowed programmatically at -1, but returning through sequential
  // navigation must skip it. At the reviewed head Tab returns to this empty div.
  await rows.evaluate((element) => { if (element instanceof HTMLElement) element.focus(); });
  await expect(rows).toBeFocused();
  await page.keyboard.press("Shift+Tab");
  await expect(rows).not.toBeFocused();
  await page.keyboard.press("Tab");
  await expect(rows).not.toBeFocused();

  await loadBoard(page, { ...options, scene: "access", withBattle: true });
  const support = rows.locator('[data-permanent-card="121"]');
  await expect.poll(() => rows.evaluate((element) => element.scrollHeight - element.clientHeight)).toBeGreaterThan(0);
  await rows.evaluate((element) => { element.scrollTop = 0; });
  await expect.poll(() => supportIsPainted(support)).toBe(false);
  await expect(rows).toHaveAttribute("tabindex", "0");
  await expect(rows).toHaveRole("region");
  await expect(rows).toHaveAccessibleName("Battlefield");
  for (let tabs = 0; tabs < 80; tabs++) {
    await page.keyboard.press("Tab");
    if (await rows.evaluate((element) => element === document.activeElement)) break;
  }
  await expect(rows).toBeFocused();
  await page.keyboard.press("End");
  await expect.poll(() => rows.evaluate((element) =>
    Math.abs(element.scrollHeight - element.clientHeight - element.scrollTop),
  )).toBeLessThanOrEqual(1);
  await expect.poll(() => supportIsPainted(support)).toBe(true);
});

test("Tab eligibility follows overflow in both directions on the same mounted opponent scroller", async ({ page }) => {
  // Keep width and the non-compact React layout fixed; only the available row
  // cap changes. The roomy scene fits Battle + lands/support without scrolling.
  const roomy = { width: 1920, height: 2600 };
  await page.setViewportSize(roomy);
  await loadBoard(page, {
    seats: 2, scene: "access", withBattle: true, cardSize: "large",
    bands: { top: { pct: 6, pxCap: 40 }, bottom: { pct: 6, pxCap: 40 } },
  });
  const rows = page.getByTestId("player-area-1").locator("[data-opponent-rows-scroller]");
  const support = rows.locator('[data-permanent-card="121"]');
  const mountedRows = await rows.elementHandle();
  if (!mountedRows) throw new Error("No mounted opponent scroller");
  try {
    await expect.poll(() => rows.evaluate((element) => element.scrollHeight - element.clientHeight)).toBe(0);
    await expect(rows).toHaveAttribute("tabindex", "-1");
    await expect(rows).not.toHaveAttribute("role", "region");
    await expect.poll(() => supportIsPainted(support)).toBe(true);
    await rows.evaluate((element) => { if (element instanceof HTMLElement) element.focus(); });
    await expect(rows).toBeFocused();
    await page.keyboard.press("Shift+Tab");
    await expect(rows).not.toBeFocused();
    await page.keyboard.press("Tab");
    await expect(rows).not.toBeFocused();

    // No loadBoard/reload/restore between these states. The retained DOM handle
    // rules out satisfying the assertions with another mount-time measurement.
    await page.setViewportSize({ width: roomy.width, height: 600 });
    expect(await rows.evaluate((element, original) => element === original && original.isConnected, mountedRows)).toBe(true);
    await expect.poll(() => rows.evaluate((element) => element.scrollHeight - element.clientHeight)).toBeGreaterThan(20);
    await rows.evaluate((element) => { element.scrollTop = 0; });
    await expect.poll(async () => {
      const geometry = await targetGeometry(support);
      return geometry.top - geometry.bandBottom;
    }).toBeGreaterThan(10);
    await expect.poll(() => supportIsPainted(support)).toBe(false);
    await expect(rows).toHaveAttribute("tabindex", "0");
    await expect(rows).toHaveRole("region");
    await expect(rows).toHaveAccessibleName("Battlefield");
    for (let tabs = 0; tabs < 80; tabs++) {
      await page.keyboard.press("Tab");
      if (await rows.evaluate((element) => element === document.activeElement)) break;
    }
    await expect(rows).toBeFocused();
    // scrollHeight and clientHeight are whole pixels while the rows lay out at fractional heights
    // (103.5px here), so the rounded gap can sit 1px from the real end of the scroll.
    await page.keyboard.press("End");
    await expect.poll(() => rows.evaluate((element) =>
      Math.abs(element.scrollHeight - element.clientHeight - element.scrollTop),
    )).toBeLessThanOrEqual(1);
    await expect.poll(() => supportIsPainted(support)).toBe(true);

    await page.setViewportSize(roomy);
    expect(await rows.evaluate((element, original) => element === original && original.isConnected, mountedRows)).toBe(true);
    await expect.poll(() => rows.evaluate((element) => element.scrollHeight - element.clientHeight)).toBe(0);
    await expect(rows).toHaveAttribute("tabindex", "-1");
    await expect(rows).not.toHaveAttribute("role", "region");
    await expect.poll(() => supportIsPainted(support)).toBe(true);
    await rows.evaluate((element) => { if (element instanceof HTMLElement) element.focus(); });
    await expect(rows).toBeFocused();
    await page.keyboard.press("Shift+Tab");
    await expect(rows).not.toBeFocused();
    await page.keyboard.press("Tab");
    await expect(rows).not.toBeFocused();
  } finally {
    await mountedRows.dispose();
  }
});

test.describe("compact opponent scroll-region input", () => {
  test.use({ hasTouch: true });

  test.beforeEach(async ({ page }) => {
    await page.setViewportSize({ width: 844, height: 390 });
    await loadBoard(page, {
      seats: 2, cardSize: "large", withBattle: true, scene: "access",
      bands: { top: { pct: 6, pxCap: 40 }, bottom: { pct: 6, pxCap: 40 } },
    });
    const area = page.getByTestId("player-area-1");
    const rows = area.locator('[data-debug-label="Middle Row"]').locator("../..");
    const support = area.locator('[data-permanent-card="121"]');
    await expect.poll(() => rows.evaluate((element) => element.scrollHeight - element.clientHeight)).toBeGreaterThan(0);
    await rows.evaluate((element) => { element.scrollTop = 0; });
    await expect.poll(async () => {
      const g = await targetGeometry(support);
      return g.top - g.bandBottom;
    }).toBeGreaterThan(1);
    await expect.poll(() => supportIsPainted(support)).toBe(false);
  });

  test("Tab and keyboard scrolling reveal Pithing Needle", async ({ page }) => {
    const rows = page.getByTestId("player-area-1")
      .locator('[data-debug-label="Middle Row"]').locator("../..");
    const support = rows.locator('[data-permanent-card="121"]');
    // Explicit focusability is required even where Chromium implicitly tabs to
    // scroll containers; this assertion discriminates the Safari defect.
    await expect(rows).toHaveAttribute("tabindex", "0");
    await expect(rows).toHaveRole("region");
    await expect(rows).toHaveAccessibleName("Battlefield");
    for (let tabs = 0; tabs < 80; tabs++) {
      await page.keyboard.press("Tab");
      if (await rows.evaluate((element) => element === document.activeElement)) break;
    }
    await expect(rows).toBeFocused();
    expect(await rows.evaluate((element) => {
      const css = getComputedStyle(element);
      return element.matches(":focus-visible") && css.outlineStyle !== "none" && parseFloat(css.outlineWidth) >= 2;
    })).toBe(true);
    await page.keyboard.press("End");
    await expect.poll(() => rows.evaluate((element) =>
      Math.abs(element.scrollHeight - element.clientHeight - element.scrollTop),
    )).toBeLessThanOrEqual(1);
    await expect.poll(() => supportIsPainted(support)).toBe(true);
  });

  test("a native touch swipe reveals Pithing Needle from the clipped starting position", async ({ page, context }) => {
    // A fresh page isolates native touch input from End's animated keyboard
    // scroll. Do not reset a still-moving scroller between the two inputs.
    const rows = page.getByTestId("player-area-1")
      .locator('[data-debug-label="Middle Row"]').locator("../..");
    const support = rows.locator('[data-permanent-card="121"]');
    expect(await rows.evaluate((element) => element.scrollTop)).toBe(0);
    expect(await page.evaluate(() => navigator.maxTouchPoints)).toBeGreaterThan(0);
    const band = (await rows.boundingBox())!;
    const cdp = await context.newCDPSession(page);
    try {
      // Raw touch points, so the browser itself decides to pan the scroller.
      const x = Math.round(band.x + 6);
      const start = Math.round(band.y + band.height - 4);
      await cdp.send("Input.dispatchTouchEvent", { type: "touchStart", touchPoints: [{ x, y: start }] });
      // 85px: the browser keeps the first 15px as touch slop, and the pan alone
      // must reveal the card, since the fling after it depends on frame timing.
      for (let step = 1; step <= 17; step++) {
        await cdp.send("Input.dispatchTouchEvent", { type: "touchMove", touchPoints: [{ x, y: start - step * 5 }] });
        await page.waitForTimeout(16);
      }
      await cdp.send("Input.dispatchTouchEvent", { type: "touchEnd", touchPoints: [] });
      await expect.poll(() => rows.evaluate((element) => element.scrollTop)).toBeGreaterThan(0);
      await expect.poll(() => supportIsPainted(support)).toBe(true);
    } finally {
      await cdp.detach();
    }
  });
});

for (const seats of [2, 4] as const) {
  for (const viewport of [{ width: 1920, height: 1080 }, { width: 3840, height: 2160 }]) {
    test(`${seats} seats, ${viewport.width}px wide: focused opponent lands and support honor Card Size`, async ({ page }) => {
      await page.setViewportSize(viewport);
      await loadBoard(page, {
        seats, cardSize: "small",
        bands: { top: { pct: 6, pxCap: 40 }, bottom: { pct: 6, pxCap: 40 } },
      });
      const area = page.getByTestId("player-area-1");
      const land = area.locator('[data-permanent-card="111"]');
      const support = area.locator('[data-permanent-card="121"]');
      let previousLandWidth = 0;
      let previousSupportWidth = 0;
      for (const cardSize of ["small", "medium", "large"] as const) {
        await changeCardSize(page, cardSize);
        await expect(land).toBeVisible();
        await expect(support).toBeVisible();
        // Strict painted growth, not merely an inherited CSS token. The
        // reviewed subtree override leaves both widths constant and fails.
        // Which fixtures are short of room is a fact about their bands, not about what the row did: at 4 seats, 1920x1080, Large
        // the band is shorter than Large lands and support need, so both rows are fitted into it (OpponentPaintRow) and grow by
        // the fitted amount; 10% still fails a row that ignores Card Size. Everywhere else the full 20% step is required.
        // This fixture saves a 40px bottom band, which main draws as is (the hand then covers the field). Here the band is raised to
        // the hand's own minimum, and the focused opponent is handed back most of that floor's growth over the saved band
        // (useHandBandFloor's --hand-band-excess through GameBoard's flex-basis, capped at 8% of the battlefield). That keeps
        // enough of the focused opponent's seat for both rows to still grow x1.1 or more at 1920x1080 and x1.2 at 3840x2160.
        const step = seats === 4 && cardSize === "large" && viewport.width === 1920 ? 1.1 : 1.2;
        // The rows measure once more 900ms after the last change to them (OpponentPaintRow), and changes keep arriving while cards
        // load: read only after longer than that without one, so no re-measure is still to come.
        await area.evaluate((element) => new Promise<void>((resolve) => {
          let timer = 0;
          const quiet = () => {
            window.clearTimeout(timer);
            timer = window.setTimeout(() => {
              sizes.disconnect();
              mutations.disconnect();
              resolve();
            }, 1500);
          };
          const sizes = new ResizeObserver(quiet);
          const mutations = new MutationObserver(quiet);
          for (const node of [element, ...Array.from(element.querySelectorAll('[data-opponent-paint-row], [data-opponent-paint-row] > *, [data-battlefield-row], [data-debug-label="Middle Row"]'))]) {
            sizes.observe(node);
          }
          mutations.observe(element, { childList: true, subtree: true });
          quiet();
        }));
        // One reading of both faces and their row, plus the hand/permanent clearance, taken in one frame.
        const settled = await area.evaluate((element) => {
          const box = (selector: string) => { const r = element.querySelector(selector)!.getBoundingClientRect(); return { y: r.y, width: r.width, height: r.height }; };
          const row = element.querySelector('[data-debug-label="Middle Row"]')!.parentElement!.parentElement!.getBoundingClientRect();
          const visibleRects = (selector: string) => Array.from(document.querySelectorAll<HTMLElement>(selector))
            .map((node) => node.getBoundingClientRect())
            .filter((r) => r.width > 0 && r.height > 0);
          const hand = visibleRects("[data-hand-card]");
          const permanents = visibleRects("[data-permanent-card]");
          const tolerance = 0.5;
          const handOverlaps: { hand: number; permanent: number; x: number; y: number }[] = [];
          for (const [handIndex, h] of hand.entries()) {
            for (const [permanentIndex, p] of permanents.entries()) {
              const overlapX = Math.min(h.right, p.right) - Math.max(h.left, p.left);
              const overlapY = Math.min(h.bottom, p.bottom) - Math.max(h.top, p.top);
              if (overlapX > tolerance && overlapY > tolerance) {
                handOverlaps.push({ hand: handIndex, permanent: permanentIndex, x: Math.round(overlapX), y: Math.round(overlapY) });
              }
            }
          }
          return {
            land: box('[data-permanent-card="111"]'),
            support: box('[data-permanent-card="121"]'),
            row: { y: row.y, height: row.height },
            handCards: hand.length,
            permanents: permanents.length,
            handOverlaps,
          };
        });
        const { land: landBox, support: supportBox, row: rowBox } = settled;
        expect(landBox.width, `lands at ${cardSize}`).toBeGreaterThanOrEqual(previousLandWidth * step);
        expect(supportBox.width, `support at ${cardSize}`).toBeGreaterThanOrEqual(previousSupportWidth * step);
        // This fixture must be unconstrained: neither face is clipped/scrolled.
        expect(Math.min(landBox.y, supportBox.y)).toBeGreaterThanOrEqual(rowBox.y - 0.6);
        expect(Math.max(landBox.y + landBox.height, supportBox.y + supportBox.height)).toBeLessThanOrEqual(rowBox.y + rowBox.height + 0.6);
        // Card Size growth must not come at the hand's expense: no hand card may
        // intersect any battlefield permanent on any seat.
        expect(settled.handCards, `hand cards at ${cardSize}`).toBeGreaterThan(0);
        expect(settled.permanents, `battlefield permanents at ${cardSize}`).toBeGreaterThan(0);
        expect(settled.handOverlaps, `hand cards over battlefield permanents at ${cardSize} (${seats} seats, ${viewport.width}px)`).toEqual([]);
        previousLandWidth = landBox.width;
        previousSupportWidth = supportBox.width;
      }
    });
  }

  for (const bands of [undefined, { top: { pct: 30, pxCap: 1000 }, bottom: { pct: 30, pxCap: 1000 } }]) {
    test(`${seats} seats: ${bands ? "constrained" : "default-band"} 4K focused opponent retains a usable creature lane with a Battle`, async ({ page }) => {
      await page.setViewportSize({ width: 3840, height: 2160 });
      await loadBoard(page, { seats, bands, withBattle: true });
      const area = page.getByTestId("player-area-1");
      const lane = area.locator('[data-debug-label="Opp Creatures"]');
      const rows = area.locator('[data-debug-label="Middle Row"]').locator("../..");
      const battle = area.locator('[data-permanent-card="131"]');
      const support = area.locator('[data-permanent-card="121"]');
      const creature = area.locator('[data-permanent-card="102"]');
      const creatureFace = creature.locator('[class*="h-[var(--card-h)]"]').first();
      let previousBattleWidth = 0;
      for (const cardSize of ["small", "medium", "large"] as const) {
        await changeCardSize(page, cardSize);
        await battle.scrollIntoViewIfNeeded();
        await expect(battle).toBeInViewport();
        // Scrolling, not shrinking: the other-row permanent keeps Card Size.
        await expect.poll(async () => (await battle.boundingBox())?.width ?? 0).toBeGreaterThan(previousBattleWidth * 1.2);
        previousBattleWidth = (await battle.boundingBox())!.width;
        await support.scrollIntoViewIfNeeded();
        await expect(support).toBeInViewport();
        await expect(creature).toBeVisible();
        await expect.poll(async () => {
          const areaBox = (await area.boundingBox())!;
          const laneBox = (await lane.boundingBox())!;
          return laneBox.height / areaBox.height;
        }).toBeGreaterThan(0.4);
        await expect.poll(async () => (await creatureFace.boundingBox())?.height ?? 0).toBeGreaterThanOrEqual(80);
        // Wait for ResizeObserver sizing, not just the first CSS/fallback frame.
        // The single viewport bounds both the Battle and lands/support stack.
        await expect.poll(async () => {
          const areaBox = (await area.boundingBox())!;
          const rowBox = (await rows.boundingBox())!;
          const laneBox = (await lane.boundingBox())!;
          const face = (await creatureFace.boundingBox())!;
          const center = face.y + face.height / 2;
          return Math.max(
            rowBox.height - areaBox.height * 0.5,
            rowBox.y + rowBox.height - laneBox.y,
            rowBox.y + rowBox.height - face.y,
            laneBox.y - center,
            center - (laneBox.y + laneBox.height),
            face.y + face.height - (areaBox.y + areaBox.height),
          );
        }).toBeLessThan(0.6);
      }
    });
  }
}

test.describe("host header target hit ownership", () => {
  test.use({ hasTouch: true });
  for (const scene of ["targeting", "ordinary"] as const) test(`a legal player target owns the kick extension / ordinary play: ${scene}`, async ({ page }) => {
    await page.setViewportSize({ width: 820, height: 1180 });
    await loadBoard(page, { layout: "split", scene: "bolt", startAt: "menu" });
    // Resume the shipped host page, not a synthetic React mount. Only PeerJS
    // signaling is isolated; the production adapter, WASM and header stay real.
    await page.routeWebSocket(/peerjs/, (socket) => {
      socket.send(JSON.stringify({ type: "OPEN" }));
      socket.onMessage(() => {});
    });
    const gameId = await page.evaluate(async (state) => {
      const meta = { id: crypto.randomUUID() };
      const { promise, resolve, reject } = Promise.withResolvers<void>();
      const request = indexedDB.open("phase-game-state", 1);
      request.onupgradeneeded = () => { request.result.createObjectStore("phase-game-state"); };
      request.onerror = () => reject(request.error);
      request.onsuccess = () => {
        const db = request.result;
        const transaction = db.transaction("phase-game-state", "readwrite");
        transaction.objectStore("phase-game-state").put(state, `phase-game:${meta.id}`);
        transaction.objectStore("phase-game-state").put({
          gameId: meta.id, roomCode: "CHROM", sessionKey: "chrome-host-fixture",
          useBroker: false, playerTokens: { 0: "chrome-host" }, guestDecks: {},
          kickedTokens: [], eliminatedSeats: [], playerCount: 4,
          hostDeckData: { main_deck: Array(60).fill("Forest"), sideboard: [], commander: [] },
          gameStarted: true,
        }, `phase-p2p-host:${meta.id}`);
        transaction.oncomplete = () => { db.close(); resolve(); };
        transaction.onabort = () => { db.close(); reject(transaction.error); };
      };
      await promise;
      localStorage.setItem("phase-active-game", JSON.stringify({ id: meta.id, mode: "p2p-host", difficulty: "" }));
      return meta.id;
    }, scene === "targeting" ? targetSave : idleHostSave);
    await page.goto(`/game/${gameId}?mode=p2p-host&players=4`);
    const header = page.getByTestId("opponent-seat-header-3");
    const target = header.getByRole("button", { name: /^Target / });
    const kick = header.getByRole("button", { name: "Kick player 4", exact: true });
    await expect(kick).toBeVisible();
    const box = (await kick.boundingBox())!;
    const point = { x: box.x + box.width / 2, y: box.y + box.height / 2 - 16 };
    if (scene === "ordinary") {
      await expect(target).not.toBeVisible();
      expect(await kick.evaluate((element, point) => element.contains(document.elementFromPoint(point.x, point.y)), point)).toBe(true);
      await page.touchscreen.tap(point.x, point.y);
      const alert = page.getByRole("alertdialog", { name: /Kick/i });
      await expect(alert).toBeVisible();
      // A host can open Kick while a dialog is moved aside. Its backdrop
      // must own taps even at the right-edge Restore position.
      const overlay = alert.locator("..");
      expect(await overlay.evaluate((el) => Number(getComputedStyle(el).zIndex))).toBeGreaterThan(GAME_Z.floatingOverlay);
      await page.touchscreen.tap(820 - 30, 1180 / 2);
      await expect(alert).toHaveCount(0);
      return;
    }
    await expect(target).toBeVisible();
    expect(await target.evaluate((element, point) => element.contains(document.elementFromPoint(point.x, point.y)), point)).toBe(true);
    await page.touchscreen.tap(point.x, point.y);
    // Observe the authoritative autosave, not a development-only store import.
    await expect.poll(() => page.evaluate(async (id) => {
      const { promise, resolve, reject } = Promise.withResolvers<boolean>();
      const request = indexedDB.open("phase-game-state");
      request.onerror = () => reject(request.error);
      request.onsuccess = () => {
        const db = request.result;
        const transaction = db.transaction("phase-game-state", "readonly");
        const saved = transaction.objectStore("phase-game-state").get(`phase-game:${id}`);
        saved.onsuccess = () => {
          const value = saved.result as { state?: { waiting_for?: { data?: { selection?: unknown } } } } | undefined;
          resolve(JSON.stringify(value?.state?.waiting_for?.data?.selection ?? null).includes('"Player":3'));
        };
        saved.onerror = () => reject(saved.error);
        transaction.oncomplete = () => db.close();
      };
      return promise;
    }, gameId)).toBe(true);
  });
});

for (const [width, height] of [[2560, 1440], [3840, 2160]]) {
  test(`eight-seat split at ${width}x${height} with the log open: every opponent's ten-card hand stays inside its lane`, async ({ page }) => {
    await page.setViewportSize({ width, height });
    await loadBoard(page, { seats: 8, layout: "split", scene: "opponent-hands" });
    const log = page.getByRole("region", { name: "Game log panel", exact: true });
    if (!(await log.isVisible())) {
      await page.getByRole("button", { name: "Game menu", exact: true }).click();
      await page.getByRole("button", { name: "Open Game Log", exact: true }).click();
    }
    await expect(log).toBeVisible();
    const lanes = () => page.locator("[data-testid^='opponent-seat-pane-']").evaluateAll((panes) =>
      panes.map((pane) => {
        const lane = pane.getBoundingClientRect();
        const cards = Array.from(pane.querySelectorAll("[data-opponent-hand-card]")).map((card) => card.getBoundingClientRect());
        return { panes: panes.length, cards: cards.length, inside: cards.every((card) => card.width > 0 && card.left >= lane.left - 1 && card.right <= lane.right + 1) };
      }));
    // Populated first, then judged once the fans settle: a poll would pass on
    // an early frame, before the hands reach their final size.
    await expect.poll(async () => (await lanes()).map((lane) => lane.cards)).toEqual(Array.from({ length: 7 }, () => 10));
    await page.waitForTimeout(1000);
    expect(await lanes()).toEqual(Array.from({ length: 7 }, () => ({ panes: 7, cards: 10, inside: true })));
  });
}

// The fit zoom of a focused opponent's land row with N Wild Growth attached, on
// upstream main (0a9f324d56) with this same scene: a face never fits smaller than this.
const MAIN_ATTACHMENT_FIT: Record<string, number[]> = {
  "art_crop 2560": [0.946099, 0.878033, 0.594129],
  "art_crop 3840": [1, 0.967824, 0.718229],
  "full_card 2560": [0.98374, 0.910361, 0.608047],
  "full_card 3840": [1, 1, 0.738866],
};
for (const display of ["art_crop", "full_card"] as const) {
  for (const [width, height] of [[2560, 1440], [3840, 2160]] as const) {
    for (const [index, auraCount] of [1, 2, 8].entries()) {
      test(`${display} ${width}x${height}, ${auraCount} Wild Growth: the focused opponent row keeps at least 95.5% of main's fit`, async ({ page }) => {
        // Main's fit, less what the hand's own band floor takes from the opponent rows at this size (the
        // floor is 241px against main's 200px at 1440p, 353px against 300px at 2160p: under 4.5% of the fit).
        const expected = MAIN_ATTACHMENT_FIT[`${display} ${width}`][index] * 0.955;
        await page.setViewportSize({ width, height });
        await loadBoard(page, { seats: 2, scene: "tapped", display, tapRotation: "classic", auraCount });
        const area = page.getByTestId("player-area-1");
        const land = area.locator('[data-permanent-card="111"]');
        if (auraCount > 1) await land.dispatchEvent("click");
        await expect(land.locator("[data-permanent-card]")).toHaveCount(auraCount);
        await page.waitForTimeout(2000);
        const zoom = () => land.evaluate((element) => Number((element.closest("[data-opponent-paint-row='lands']") as HTMLElement).style.zoom || 1));
        await expect.poll(zoom).toBeGreaterThanOrEqual(expected - 0.0005);

        if (auraCount === 1) {
          const control = land.getByRole("button", { name: "View Forest's attached card" });
          await expect(control).toBeVisible();
          const insets = await control.evaluate((element) => {
            const { top, left } = getComputedStyle(element);
            return { top: Number.parseFloat(top), left: Number.parseFloat(left) };
          });
          expect(insets.top).toBeLessThan(-1);
          expect(insets.left).toBeLessThan(-1);
          await control.click();
          await expect(page.locator("[data-attachment-fan]")).toBeVisible();
        }
      });
    }
  }
}

for (const motion of ["normal", "reduced"] as const) {
  test(`2 seats: an attacking face stays clear of the opposite creature name bar with ${motion} motion`, async ({ page }) => {
    await page.setViewportSize({ width: 1920, height: 1080 });
    await loadBoard(page, { seats: 2, scene: "combat", withBattle: true, motion });
    const attacker = page.getByTestId("player-area-1").locator('[data-permanent-card="102"]');
    const defender = page.getByTestId("player-area-0").locator('[data-permanent-card="101"]');
    await expect(attacker.locator("[data-attack-arrow]")).toBeVisible();
    await expect.poll(async () => {
      const a = (await attacker.boundingBox())!;
      const d = (await defender.boundingBox())!;
      return a.y + a.height - d.y;
    }).toBeLessThanOrEqual(0.6);
    for (const card of [attacker, defender]) {
      const face = card.locator('[class*="h-[var(--card-h)]"]').first();
      await expect.poll(() => face.evaluate(element => parseFloat(getComputedStyle(element).height))).toBe(150);
    }
  });
}

// The focused opponent's command dock sits under their piles, drawn at the inline dock's own size,
// and no control is under it. Real WASM adapter, real layout: the numbers are read
// from the page, and the scale from the same CSS the dock uses.
type Box = { x: number; y: number; w: number; h: number };
type DockMeasure = {
  dock: Box | null;
  card: Box | null;
  /** The row of three piles, without the dock under it. */
  pileRow: Box | null;
  piles: Box | null;
  /** Where the dock's "Commander" label starts: it rises above the card. */
  labelTop: number | null;
  /** The lowest point the pile row paints: its count badges hang below the row's own box. */
  pilePaintBottom: number | null;
  /** The card width the inline dock's scale (0.9) gives, and the width a split pane's (0.68) gives. */
  cardWidthAt: { inline: number; split: number };
  inOpponentArea: boolean;
  /** The card's centre takes a tap, meaning nothing covers it. */
  takesTap: boolean;
  /** What answers a tap at the card's centre, outermost first, when it is not the card. */
  coveredBy: string;
  /** Controls and permanents whose box meets the dock's. */
  touching: string[];
  /** How many opponent docks the document draws, and how many of them sit in an opponent's area. */
  docks: number;
  /** The right padding the opponent's middle row keeps clear for the dock, and the seat strip's. */
  rowPadding: number | null;
  stripPadding: number | null;
  viewport: { w: number; h: number };
};
async function measureDock(page: Page): Promise<DockMeasure> {
  return page.evaluate(() => {
    const rect = (el: Element | null): Box | null => {
      if (!el) return null;
      const r = el.getBoundingClientRect();
      return { x: r.x, y: r.y, w: r.width, h: r.height };
    };
    const dock = document.querySelector('[data-command-dock="opponent"]');
    const card = dock?.querySelector("[data-object-id]") ?? null;
    const piles = document.querySelector('[data-flex-zone="opponentPiles"]');
    const widthOf = (scale: number) => {
      const probe = document.createElement("div");
      probe.style.cssText = `position:fixed;visibility:hidden;width:calc(var(--card-base) * var(--card-size-scale) * ${scale})`;
      // Inside the dock's own parent, so it reads the card scale that parent sets (a split seat pane sets its own).
      (dock?.parentElement ?? document.body).appendChild(probe);
      const w = probe.getBoundingClientRect().width;
      probe.remove();
      return w;
    };
    const d = dock?.getBoundingClientRect();
    const describe = (el: Element) => {
      const r = el.getBoundingClientRect();
      return `${el.getAttribute("aria-label") ?? el.getAttribute("title") ?? el.textContent?.trim().slice(0, 24) ?? el.tagName} @${Math.round(r.x)},${Math.round(r.y)} ${Math.round(r.width)}x${Math.round(r.height)}`;
    };
    const touching = d ? Array.from(document.querySelectorAll("button, [role=button], a[href], input, [data-permanent-card]"))
      .filter((el) => !dock!.contains(el) && !el.contains(dock!))
      .filter((el) => {
        const r = el.getBoundingClientRect();
        const style = getComputedStyle(el);
        return r.width > 0 && r.height > 0 && style.visibility !== "hidden" && style.display !== "none"
          && r.left < d.right && r.right > d.left && r.top < d.bottom && r.bottom > d.top;
      }).map(describe) : [];
    // What rises above the card: the badge on its top edge (the tax; the Commander tag holds the bottom edge), else the card.
    const label = card ? (card.closest("button") ?? card).querySelector(".-top-1") ?? card : null;
    const cardRect = card?.getBoundingClientRect();
    const hit = cardRect ? document.elementFromPoint(cardRect.left + cardRect.width / 2, cardRect.top + cardRect.height / 2) : null;
    return {
      dock: rect(dock), card: rect(card), pileRow: rect(piles?.firstElementChild ?? null), piles: rect(piles),
      labelTop: label ? label.getBoundingClientRect().top : null,
      pilePaintBottom: piles?.firstElementChild
        ? Math.max(...Array.from(piles.firstElementChild.querySelectorAll("*"), (el) => {
          const r = el.getBoundingClientRect();
          return r.width > 0 && r.height > 0 ? r.bottom : 0;
        }))
        : null,
      cardWidthAt: { inline: widthOf(0.9), split: widthOf(0.68) },
      inOpponentArea: !!dock?.closest('[data-testid^="player-area-"]'),
      takesTap: !!hit && !!card && (hit === card || card.contains(hit)),
      coveredBy: (() => {
        if (!cardRect || !card) return "no card";
        const parts: string[] = [];
        for (const el of document.elementsFromPoint(cardRect.left + cardRect.width / 2, cardRect.top + cardRect.height / 2).slice(0, 5)) {
          parts.push(`${el.tagName}.${String(el.className).slice(0, 50)}[${el.getAttribute("data-testid") ?? el.getAttribute("data-debug-label") ?? el.getAttribute("data-flex-zone") ?? ""}] pe:${getComputedStyle(el).pointerEvents}`);
          if (el === card) break;
        }
        return parts.join(" > ");
      })(),
      touching, viewport: { w: innerWidth, h: innerHeight },
      docks: document.querySelectorAll('[data-command-dock="opponent"]').length,
      rowPadding: (() => {
        const row = document.querySelector('[data-testid^="player-area-"]:not([data-testid="player-area-0"]) [data-debug-label="Middle Row"]');
        return row ? parseFloat(getComputedStyle(row).paddingRight) : null;
      })(),
      // The seat strip of a 3+ seat table; a 1v1 HUD lives inside the opponent's area and is not it.
      stripPadding: (() => {
        const strip = Array.from(document.querySelectorAll('[data-flex-zone="opponentHud"]'))
          .find((el) => !el.closest('[data-testid^="player-area-"]'));
        return strip ? parseFloat(getComputedStyle(strip).paddingRight) : null;
      })(),
    };
  });
}

const dockScenes = { scene: "commanders", display: "art_crop", commandZoneDisplay: "inline" } as const;

// A cost of five or more symbols wraps on the card beside the seat strip, below the ribbon, and the
// name moves clear of it and of its backing. Atraxa, Grand Unifier has five; Progenitus has ten.
for (const { width, height, cardSize, casts, commander, symbols, seats = 6 } of ([
  { seats: 2, width: 2880, height: 3240, cardSize: "small", casts: 0 },
  { seats: 2, width: 2880, height: 3240, cardSize: "small", casts: 1 },
  { width: 1024, height: 520, cardSize: "small", casts: 0 }, { width: 1024, height: 520, cardSize: "small", casts: 1 },
  { width: 1024, height: 1366, cardSize: "small", casts: 1 }, { width: 1024, height: 520, cardSize: "medium", casts: 0 },
  { width: 1024, height: 1366, cardSize: "medium", casts: 1 },
  { width: 1024, height: 520, cardSize: "medium", casts: 0, commander: "atraxa, grand unifier", symbols: 5 },
] as { width: number; height: number; seats?: 2 | 6; cardSize: "small" | "medium"; casts: number; commander?: keyof typeof database; symbols?: number }[])
  .map((entry) => ({ commander: "progenitus" as const, symbols: 10, ...entry }))) test(`opponent command dock keeps a long commander cost on its card, clear of the ribbon and name, ${symbols} symbols, ${width}x${height} ${cardSize} cards, ${casts} casts`, async ({ page }) => {
  await page.setViewportSize({ width, height });
  // At 2880×3240 the portrait card width is capped while the surrounding UI scales up.
  const state = boardState(seats, false, "commanders");
  for (let seat = 1; seat < seats; seat++) state.objects[160 + seat] = boardObject(commander, 160 + seat, seat, "Command", { is_commander: true });
  // One earlier cast puts the tax badge on the card. The engine prices a cost for the priority holder
  // only, so this opponent's row keeps the printed ten symbols; an eleventh fills the same three rows.
  if (casts) Object.assign(state, { commander_cast_count: { 161: casts } });
  await loadBoard(page, {
    seats, layout: "focused", ...dockScenes, cardSize, logPanelLastChoice: "open",
    dismissedHints: ["flow", "sandbox", "report"], restoredState: state,
  });
  const backdrop = page.locator('[data-flex-zone="opponentPiles"] [data-command-dock="opponent"] [data-mana-cost-backdrop]');
  await expect(backdrop).toBeVisible();
  // The name tile replaces the art's loading skeleton a moment later.
  await expect(page.locator('[data-flex-zone="opponentPiles"] [data-command-dock="opponent"] [role="img"]')).toBeVisible();
  await expect.poll(() => backdrop.evaluate((node) => {
    const holder = node.closest("[data-object-id]")!;
    const card = holder.getBoundingClientRect();
    const pips = Array.from(node.parentElement!.children).filter((child) => child !== node);
    const boxes = pips.map((pip) => pip.getBoundingClientRect());
    const overlaps = (r: DOMRect, other: DOMRect) => r.left < other.right - 0.5 && r.right > other.left + 0.5
      && r.top < other.bottom - 0.5 && r.bottom > other.top + 0.5;
    const covered = (other: DOMRect) => boxes.filter((r) => overlaps(r, other)).length;
    const name = holder.querySelector('[data-testid="card-art-fallback"] [role="img"]')!.getBoundingClientRect();
    // The Commander tag holds the card's bottom edge and the tax its top one.
    const tax = holder.querySelector(".-top-1")?.getBoundingClientRect();
    return {
      pips: pips.length,
      wrap: getComputedStyle(node.parentElement!).flexWrap,
      backingUnderRibbon: overlaps(node.getBoundingClientRect(), holder.querySelector(".-bottom-1")!.getBoundingClientRect()),
      backingOverName: overlaps(node.getBoundingClientRect(), name),
      outside: boxes.filter((r) => r.left < card.left - 1 || r.right > card.right + 1
        || r.top < card.top - 1 || r.bottom > card.bottom + 1).length,
      underRibbon: covered(holder.querySelector(".-bottom-1")!.getBoundingClientRect()),
      overName: covered(name),
      underTax: tax ? covered(tax) : 0,
      tax: tax ? (overlaps(name, tax) ? "over the name" : "clear") : "none",
    };
  }), { message: "every pip is on the card and readable" }).toEqual({
    pips: symbols, wrap: "wrap", backingUnderRibbon: false, backingOverName: false, outside: 0, underRibbon: 0, overName: 0, underTax: 0,
    tax: casts ? "clear" : "none",
  });
});

// A cost of up to four symbols keeps main's one row at the top of the card.
test("opponent command dock leaves a four-symbol commander cost in one row at the top of its card", async ({ page }) => {
  await page.setViewportSize({ width: 1024, height: 520 });
  const state = boardState(6, false, "commanders");
  for (let seat = 1; seat < 6; seat++) state.objects[160 + seat] = boardObject("atraxa, praetors' voice", 160 + seat, seat, "Command", { is_commander: true });
  await loadBoard(page, {
    seats: 6, layout: "focused", ...dockScenes, logPanelLastChoice: "open",
    dismissedHints: ["flow", "sandbox", "report"], restoredState: state,
  });
  const backdrop = page.locator('[data-flex-zone="opponentPiles"] [data-command-dock="opponent"] [data-mana-cost-backdrop]');
  await expect(backdrop).toBeVisible();
  expect(await backdrop.evaluate((node) => {
    const card = node.closest("[data-object-id]")!.getBoundingClientRect();
    const row = node.parentElement!;
    const box = row.getBoundingClientRect();
    return {
      pips: row.children.length - 1,
      wrap: getComputedStyle(row).flexWrap,
      atTop: Math.abs(box.top - card.top) < card.height * 0.06,
      onCard: box.left >= card.left - 1 && box.right <= card.right + 1,
    };
  })).toEqual({ pips: 4, wrap: "nowrap", atTop: true, onCard: true });
});

// With a tax, the badge holds the card's top edge, so the one-row cost starts below it.
test("opponent command dock keeps a taxed four-symbol commander cost in one row clear of the tax badge", async ({ page }) => {
  await page.setViewportSize({ width: 1024, height: 520 });
  const state = boardState(6, false, "commanders");
  for (let seat = 1; seat < 6; seat++) state.objects[160 + seat] = boardObject("atraxa, praetors' voice", 160 + seat, seat, "Command", { is_commander: true });
  Object.assign(state, { commander_cast_count: Object.fromEntries([161, 162, 163, 164, 165].map((id) => [id, 1])) });
  await loadBoard(page, {
    seats: 6, layout: "focused", ...dockScenes, logPanelLastChoice: "open",
    dismissedHints: ["flow", "sandbox", "report"], restoredState: state,
  });
  const backdrop = page.locator('[data-flex-zone="opponentPiles"] [data-command-dock="opponent"] [data-mana-cost-backdrop]');
  await expect(backdrop).toBeVisible();
  expect(await backdrop.evaluate((node) => {
    const holder = node.closest("[data-object-id]")!;
    const card = holder.getBoundingClientRect();
    const row = node.parentElement!;
    const tax = holder.querySelector(".-top-1")!.getBoundingClientRect();
    const tag = holder.querySelector(".-bottom-1")!.getBoundingClientRect();
    const meets = (a: DOMRect, b: DOMRect) => a.left < b.right - 0.5 && b.left < a.right - 0.5 && a.top < b.bottom - 0.5 && b.top < a.bottom - 0.5;
    const pips = Array.from(row.children).filter((child) => child !== node).map((pip) => pip.getBoundingClientRect());
    return {
      pips: pips.length,
      wrap: getComputedStyle(row).flexWrap,
      underTax: pips.filter((pip) => meets(pip, tax)).length,
      underTag: pips.filter((pip) => meets(pip, tag)).length,
      onCard: pips.every((pip) => pip.left >= card.left - 1 && pip.right <= card.right + 1 && pip.bottom <= card.bottom + 1),
    };
  })).toEqual({ pips: 4, wrap: "nowrap", underTax: 0, underTag: 0, onCard: true });
});

// What the scrolling dock hides is not on screen, so the first-run Flow hint does not yield to it.
test("opponent command dock's hidden entries do not make the first-run Flow hint yield", async ({ page }) => {
  await page.setViewportSize({ width: 1920, height: 1080 });
  await loadBoard(page, { seats: 6, layout: "focused", scene: "dock-damage", dismissedHints: ["sandbox", "report"] });
  const rail = page.locator("[data-mobile-action-right]");
  const hint = rail.locator('[data-rail-nudge="flow"]');
  const dock = page.locator('[data-flex-zone="opponentPiles"] [data-command-dock="opponent"]');
  const host = dock.locator("xpath=..");
  await expect(host, "the dock scrolls here").toHaveAttribute("role", "region");
  await expect(hint).toBeVisible();
  await openCustomizeLayout(page);
  await expect(hint).toBeVisible();

  const start = (await rail.boundingBox())!;
  const shown = (await hint.boundingBox())!;
  const box = (await host.boundingBox())!;
  const scrollBottom = box.y + box.height;
  const hiddenBottom = await dock.evaluate((node) => node.getBoundingClientRect().bottom);
  expect(hiddenBottom - scrollBottom, "more of the dock is hidden below than the hint is tall").toBeGreaterThan(shown.height + 16);
  expect(Math.min(shown.x + shown.width, box.x + box.width) - Math.max(shown.x, box.x), "the hint and dock share the right column")
    .toBeGreaterThan(8);
  const rise = scrollBottom + 8 - shown.y;
  await dragRail(page, rise);
  const movedBy = async () => {
    const b = (await rail.boundingBox())!;
    return b.y + b.height - (start.y + start.height);
  };
  await expect.poll(async () => Math.abs((await movedBy()) - rise)).toBeLessThan(3);
  const wouldPaintAt = shown.y + (await movedBy());
  expect(wouldPaintAt, "below what the dock shows").toBeGreaterThan(scrollBottom);
  expect(wouldPaintAt + shown.height, "within what it hides").toBeLessThan(hiddenBottom);
  expect(await railHintCountsOverFrames(page, 12)).toEqual(Array(12).fill(1));
});

// The dock rises above the battlefield for its taps; a card carried up from there must still pass over it.
test("a carried commander paints over the opponent command dock under the piles", async ({ page }) => {
  await page.setViewportSize({ width: 1920, height: 1080 });
  const state = boardState(2, false, "commanders");
  const commander = boardObject("progenitus", 900, 0, "Command", { is_commander: true });
  state.objects[commander.id] = commander;
  state.command_zone.push(commander.id);
  const held = boardObject("forest", 902, 0, "Hand");
  state.objects[held.id] = held;
  state.players[0]!.hand.push(held.id);
  state.next_object_id = 903;
  await loadBoard(page, {
    seats: 2, layout: "focused", ...dockScenes, motion: "normal",
    dismissedHints: ["flow", "sandbox", "report"], restoredState: state,
  });
  const under = page.locator('[data-flex-zone="opponentPiles"] [data-command-dock="opponent"] [data-object-id]').first();
  await expect(under).toBeVisible();
  const card = page.locator('[data-commander-cast-frame="900"] [data-command-card]');
  await card.hover();
  const from = (await card.boundingBox())!;
  const to = (await under.boundingBox())!;
  const target = { x: to.x + to.width / 2, y: to.y + to.height / 2 };
  // Carrying some other card leaves the dock taking the pointer.
  const hand = page.locator('[data-hand-card][data-object-id="902"]');
  const grab = await visibleHandCardPoint(hand);
  await page.mouse.move(grab.x, grab.y);
  await page.mouse.down();
  await page.mouse.move(grab.x, grab.y - 120, { steps: 10 });
  await expect(page.locator("[data-card-carried]"), "the hand card is carried").toHaveCount(1);
  expect(await under.evaluate((node, at) => node.contains(document.elementFromPoint(at.x, at.y)), target),
    "the dock takes the pointer during an unrelated carry").toBe(true);
  await page.mouse.move(grab.x, grab.y, { steps: 10 });
  await page.mouse.up();
  await expect(page.locator("[data-card-carried]")).toHaveCount(0);
  await card.hover();
  await page.mouse.move(from.x + from.width / 2, from.y + from.height / 2);
  await page.mouse.down();
  await page.mouse.move(target.x, target.y, { steps: 20 });
  await expect.poll(() => page.evaluate(({ x, y }) => {
    const carried = document.querySelector<HTMLElement>('[data-commander-cast-frame="900"] [data-command-card]')!;
    const dock = document.querySelector('[data-command-dock="opponent"]')!;
    carried.style.pointerEvents = "auto";
    const layers = document.elementsFromPoint(x, y);
    carried.style.removeProperty("pointer-events");
    const cardAt = layers.findIndex((node) => carried.contains(node));
    const dockAt = layers.findIndex((node) => dock.contains(node));
    return cardAt < 0 || dockAt < 0 ? null : cardAt < dockAt;
  }, target), { message: "the carried card is above the dock where they cross" }).toBe(true);
  await page.mouse.up();
});

test("a carried commander refused without motion leaves the raised dock taking the pointer", async ({ page }) => {
  await page.setViewportSize({ width: 1920, height: 1080 });
  const state = boardState(2, false, "commanders");
  const commander = boardObject("progenitus", 900, 0, "Command", { is_commander: true });
  state.objects[commander.id] = commander;
  state.command_zone.push(commander.id);
  state.next_object_id = 901;
  await loadBoard(page, {
    seats: 2, layout: "focused", ...dockScenes, motion: "reduced",
    dismissedHints: ["flow", "sandbox", "report"], restoredState: state,
  });
  const under = page.locator('[data-flex-zone="opponentPiles"] [data-command-dock="opponent"] [data-object-id]').first();
  await expect(under).toBeVisible();
  const card = page.locator('[data-commander-cast-frame="900"] [data-command-card]');
  await card.hover();
  const from = (await card.boundingBox())!;
  const to = (await under.boundingBox())!;
  const target = { x: to.x + to.width / 2, y: to.y + to.height / 2 };
  await page.mouse.move(from.x + from.width / 2, from.y + from.height / 2);
  await page.mouse.down();
  await page.mouse.move(from.x + from.width / 2, from.y - 120, { steps: 10 });
  await page.mouse.up();
  await expect.poll(() => under.evaluate((node, at) => ({
    refusing: document.querySelector("[data-command-card-carried]") !== null,
    dockTakes: node.contains(document.elementFromPoint(at.x, at.y)),
  }), target), { intervals: [50], message: "the dock takes the pointer while the refusal still shows" })
    .toEqual({ refusing: true, dockTakes: true });
});
for (const [seats, anchor, dx, dy, width, height] of [
  [4, "opponentPiles", -240, 0, 1920, 1080],
  [4, "opponentPiles", -240, 0, 1180, 820],
  [4, "multiplayer", 0, -48, 1920, 1080],
  [2, "oneVsOne", 84, 0, 1920, 1080],
] as const) {
  const wide = width === 1920;
  test(`opponent command dock stays inline with a saved ${anchor} offset (${seats} seats, ${width}x${height})`, async ({ page }) => {
    await page.setViewportSize({ width, height });
    const offset = { dx, dy };
    await loadBoard(page, {
      ...dockScenes, seats, scene: "dock-board",
      ...(anchor === "opponentPiles" ? { widgets: { opponentPiles: offset } }
        : { opponentHudByTableSize: anchor === "multiplayer" ? { multiplayer: offset } : { oneVsOne: offset } }),
    });
    const area = page.getByTestId("player-area-1");
    const piles = page.locator('[data-flex-zone="opponentPiles"]');
    const movedWidget = anchor === "opponentPiles" ? piles : page.locator('[data-flex-zone="opponentHud"]');
    const dockSelector = '[data-command-dock="opponent"]';
    const done = page.getByRole("button", { name: "Done", exact: true });
    const expectInlineDock = async () => {
      await expect.poll(() => movedWidget.evaluate((element) => {
        const transform = getComputedStyle(element).transform;
        const matrix = new DOMMatrixReadOnly(transform === "none" ? undefined : transform);
        return [matrix.e, matrix.f];
      }), { message: "the saved anchor offset is applied" }).toEqual([dx, dy]);
      await expect(area.locator(`${dockSelector} [data-object-id="161"]`), "the focused seat draws its own dock").toBeVisible();
      const m = await measureDock(page);
      expect(m.docks).toBe(1);
      expect(m.card!.w, "the in-area commander has the inline width").toBeCloseTo(m.cardWidthAt.inline, 0);
      expect(m.stripPadding, "no dock-width reservation on the seat strip").toBe(seats === 4 ? 0 : null);
      expect(m.rowPadding, "nor on the opponent's middle row").toBe(0);
      return m;
    };

    await expectInlineDock();
    await openCustomizeLayout(page);
    await expect(done).toBeVisible();
    await expectInlineDock();
    await done.click();
    await expect(done).toHaveCount(0);
    await expect(area.locator('[data-permanent-card="102"]')).toBeVisible();
    const m = await expectInlineDock();
    const { x, y, w, h } = m.dock!;
    expect(x).toBeGreaterThanOrEqual(0);
    expect(y).toBeGreaterThanOrEqual(0);
    expect(x + w).toBeLessThanOrEqual(m.viewport.w);
    expect(y + h).toBeLessThanOrEqual(m.viewport.h);
    expect(m.touching, "nothing meets the inline dock's painted box after editing").toEqual([]);
    const underDock = await page.locator("[data-permanent-card]").evaluateAll((cards, d) => cards.flatMap((card) => {
      const r = card.getBoundingClientRect();
      return !card.closest("[data-command-dock]") && r.right > d.x && r.left < d.x + d.w && r.bottom > d.y && r.top < d.y + d.h
        ? [card.getAttribute("data-permanent-card")] : [];
    }), m.dock!);
    expect(underDock, "no permanent is under the inline dock").toEqual([]);

    if (anchor === "opponentPiles" && wide) {
      expect(x + w - (m.piles!.x + m.piles!.w), "the dock's right edge did not follow the piles left").toBeGreaterThan(100);

      // Drop the piles on their original anchor. Customize Layout saves a real
      // zero offset rather than removing the entry, and the dock raises again.
      await openCustomizeLayout(page);
      const b = (await piles.boundingBox())!;
      // Grab the widget's own 4px padding, not the disabled library button.
      const grab = { x: b.x + 2, y: b.y + b.height / 2 };
      await page.mouse.move(grab.x, grab.y);
      await page.mouse.down();
      await page.mouse.move(grab.x - dx, grab.y - dy, { steps: 12 });
      await page.mouse.up();
      await expect.poll(() => page.evaluate(() => {
        const saved = JSON.parse(localStorage.getItem("phase-preferences") ?? "null") as
          { state?: { flexLayout?: { widgets?: { opponentPiles?: WidgetOffset } } } } | null;
        return saved?.state?.flexLayout?.widgets?.opponentPiles;
      })).toEqual({ dx: 0, dy: 0 });
      await done.click();
      await expect(piles.locator(`${dockSelector} [data-object-id="161"]`), "an explicitly saved zero offset still raises the dock").toBeVisible();
      const raised = await measureDock(page);
      expect(raised.card!.w, "the raised dock keeps the inline width").toBeCloseTo(raised.cardWidthAt.inline, 0);
    }
  });
}

test("opponent command dock above the rows makes the first-run Flow hint yield and return live", async ({ page }) => {
  // At 1920×1600, screen scale is 1. The saved 30% top band puts the
  // opponent rows below y=480; the 98px pile plus 4px inset and 8px gap
  // puts the ~146px dock at y≈110–256. Park the hint 24px into that dock.
  await page.setViewportSize({ width: 1920, height: 1600 });
  await loadBoard(page, {
    ...dockScenes, seats: 2, scene: "dock-board",
    bands: { top: { pct: 30, pxCap: 480 }, bottom: { pct: 18, pxCap: 150 } },
    widgets: { actionRail: { dx: 0, dy: -260 } },
    restoredState: {
      ...boardState(2, false, "dock-board"),
      format_config: {
        ...("format_config" in nativeDefaults ? nativeDefaults.format_config as object : {}),
        format: "Commander", starting_life: 40, deck_size: { type: "Exactly", data: 100 },
        min_players: 2, max_players: 2, uses_commander: true, command_zone: true,
        singleton: true, commander_damage_threshold: 21,
      },
    },
  });
  const rail = page.locator("[data-mobile-action-right]");
  const hint = rail.locator('[data-rail-nudge="flow"]');
  const rows = page.getByTestId("player-area-1").locator("[data-opponent-rows-scroller]");
  const raisedDock = page.locator('[data-flex-zone="opponentPiles"] [data-command-dock="opponent"]');
  await expect(raisedDock.locator('[data-object-id="161"]')).toBeVisible();
  await expect(hint).toBeVisible();
  await openCustomizeLayout(page);
  await expect(hint).toBeVisible();

  const start = (await rail.boundingBox())!;
  const shown = (await hint.boundingBox())!;
  const dock = (await measureDock(page)).dock!;
  expect(shown.y, "the first-run hint starts below the dock").toBeGreaterThan(dock.y + dock.h);
  expect(Math.min(shown.x + shown.width, dock.x + dock.w) - Math.max(shown.x, dock.x), "the hint and dock share the right column").toBeGreaterThan(8);
  const gap = await rail.evaluate((element) => parseFloat(getComputedStyle(element).rowGap));
  const startBottom = start.y + start.height;
  const rise = dock.y + 24 - shown.y;
  await dragRail(page, rise);

  // The bottom anchor is unchanged by showing/hiding the hint. Its movement
  // reconstructs where the hint would paint, on either revision, from the
  // measured visible footprint. Only the dock, not the rows, is in that band.
  const movedBy = async () => {
    const b = (await rail.boundingBox())!;
    return b.y + b.height - startBottom;
  };
  await expect.poll(async () => Math.abs((await movedBy()) - rise)).toBeLessThan(3);
  const parked = await movedBy();
  const wouldPaintAt = shown.y + parked;
  expect(wouldPaintAt).toBeGreaterThan(dock.y + 8);
  expect(wouldPaintAt).toBeLessThan(dock.y + dock.h - 8);
  expect(wouldPaintAt + shown.height + gap, "even the hint's trailing gap stays above the rows").toBeLessThan((await rows.boundingBox())!.y);
  await expect(rail.locator("[data-rail-nudge]"), "Flow yields to the raised dock").toHaveCount(0);
  expect(await railHintCountsOverFrames(page, 12)).toEqual(Array(12).fill(0));

  await dragRail(page, -parked);
  await expect.poll(async () => Math.abs(await movedBy())).toBeLessThan(3);
  await expect(hint).toBeVisible();
  expect((await hint.boundingBox())!.y).toBeGreaterThan(dock.y + dock.h);
});

test("opponent command dock keeps its full gutter beside a zoomed Battle row", async ({ page }) => {
  await page.setViewportSize({ width: 1920, height: 1080 });
  // The 90° sweep of six 22px peeks plus the Battle's face exceeds the
  // opponent's half-area cap. The row fits, but its dock gutter must not fit.
  const auraCount = 6;
  await loadBoard(page, {
    ...dockScenes, seats: 2, scene: "dock-board", withBattle: true,
    attachmentZone: "battle", auraCount, tapRotation: "classic",
  });
  const scroller = page.getByTestId("player-area-1").locator("[data-opponent-rows-scroller]");
  const row = scroller.locator('[data-opponent-paint-row="other"]');
  await expect.poll(() => row.evaluate((element) => parseFloat(getComputedStyle(element).zoom)), {
    message: "the Battle and its Auras force the other row below 1×",
  }).toBeLessThan(1);

  const raisedDock = page.locator('[data-flex-zone="opponentPiles"] [data-command-dock="opponent"]');
  await expect(raisedDock).toBeVisible();
  const dock = (await measureDock(page)).dock!;
  await expect.poll(async () => {
    // From the board's edge: while the rows overflow, their viewport itself ends at the dock.
    const [board, fitted] = await Promise.all([scroller.locator("xpath=..").boundingBox(), row.boundingBox()]);
    return board!.x + board!.width - fitted!.x - fitted!.width;
  }, { message: "the viewport-pixel gutter keeps the dock's whole width plus 8px clear" }).toBeGreaterThanOrEqual(dock.w + 8);

  const battle = row.locator('[data-permanent-card="131"]');
  await battle.dispatchEvent("click");
  await expect(battle.locator("[data-permanent-card]")).toHaveCount(auraCount);
  const underDock = await row.locator("[data-permanent-card]").evaluateAll((cards, d) => cards.flatMap((card) => {
    const r = card.getBoundingClientRect();
    return r.right > d.x && r.left < d.x + d.w && r.bottom > d.y && r.top < d.y + d.h
      ? [card.getAttribute("data-permanent-card")] : [];
  }), dock);
  expect(underDock, "none of the Battle or expanded Aura boxes sit under the dock").toEqual([]);
});

for (const { width, height, touch } of [
  { width: 1920, height: 1080, touch: false }, { width: 1180, height: 820, touch: true },
  { width: 1024, height: 768, touch: true }, { width: 3840, height: 2160, touch: false },
]) {
  for (const seats of [2, 3, 4] as const) {
    for (const scene of ["commanders", "dock-board"] as const) {
    // One seat count also puts a Battle in the opponent's `other` row, which the dock
    // reaches from above: the box assertion below must see no card under it.
    for (const withBattle of scene === "dock-board" && seats === 2 ? [false, true] : [false]) {
    test.describe(`opponent command dock ${seats}p ${width}x${height}${scene === "dock-board" ? " with the opponent's permanents" : ""}${withBattle ? " and a battle row" : ""}`, () => {
      test.use({ hasTouch: touch });
      test("sits under the opponent's piles at the inline size, clear of every control", async ({ page }) => {
        await page.setViewportSize({ width, height });
        await loadBoard(page, { seats, layout: "focused", ...dockScenes, scene, withBattle });
        await expect(page.locator('[data-command-dock="opponent"] [data-object-id]')).toBeVisible();
        if (withBattle) await expect(page.locator('[data-opponent-paint-row="other"] [data-permanent-card]').first(), "the Battle is in the row the dock reaches").toBeVisible();
        // The rows slide to their places once the dock is measured, so read until nothing is under
        // it: a card still under the dock when the poll ends is a real overlap.
        let m!: DockMeasure;
        await expect.poll(async () => (m = await measureDock(page)).touching, { message: "no control or permanent meets the dock's box" }).toEqual([]);
        const dock = m.dock!, card = m.card!, pileRow = m.pileRow!, piles = m.piles!;
        expect(m.inOpponentArea, "the dock is drawn by the page under the piles, not in the opponent's middle row").toBe(false);
        expect(card.w, "commander card width").toBeCloseTo(m.cardWidthAt.inline, 0);
        // Under the piles and right-aligned with them; the badge that rises above the card stays clear of the piles.
        expect(dock.y, "dock starts below the pile row").toBeGreaterThanOrEqual(pileRow.y + pileRow.h);
        expect(m.labelTop! - m.pilePaintBottom!, "a gutter between the pile row's badges and the dock card's top edge").toBeGreaterThanOrEqual(4);
        expect(dock.x + dock.w, "dock is right-aligned with the piles").toBeLessThanOrEqual(piles.x + piles.w + 1);
        expect(dock.x + dock.w, "dock is right-aligned with the piles").toBeGreaterThanOrEqual(piles.x + piles.w - 8);
        // On screen, nothing under it, and a tap reaches the card.
        expect(dock.x).toBeGreaterThanOrEqual(0);
        expect(dock.y).toBeGreaterThanOrEqual(0);
        expect(dock.x + dock.w).toBeLessThanOrEqual(m.viewport.w);
        expect(dock.y + dock.h).toBeLessThanOrEqual(m.viewport.h);
        expect(m.takesTap, `the commander card takes a tap at its centre; the stack there is ${m.coveredBy}`).toBe(true);
        await expect(page.locator('[data-command-dock="opponent"]').locator("xpath=.."), "a dock that fits is no scroll region").not.toHaveAttribute("role");
        // One dock in the whole document, and the opponent's middle row keeps its width clear (whatever
        // order its cells are in), so the opponent's rows stay out from under it (the box test above
        // covers every permanent on the board).
        expect(m.docks, "exactly one opponent dock is drawn").toBe(1);
        expect(m.rowPadding, "the opponent's middle row has a right padding").not.toBeNull();
        // Measured to the whole pixel, so within a pixel of the dock's own width, and a gap.
        expect(Math.abs(m.rowPadding! - (dock.w + 8)), "the middle row keeps the dock's width and a gap clear").toBeLessThanOrEqual(1);
        // The seat strip of a 3+ seat table yields the same.
        if (seats > 2) expect(Math.abs(m.stripPadding! - (dock.w + 8)), "seat strip right padding is the dock's width and a gap").toBeLessThanOrEqual(1);
        else expect(m.stripPadding, "two seats have no seat strip").toBeNull();
      });
    });
    }
    }
  }
}

// A dock taller than what is left of the opponent's half of the board scrolls inside it. The board
// is a six-player table where the focused seat has taken one hit from each partner of the other five
// seats: ten damage badges under its own commander.
for (const { width, height, touch } of [
  { width: 1024, height: 520, touch: false },
  { width: 1180, height: 520, touch: true },
  { width: 1920, height: 1080, touch: false },
]) {
  test.describe(`opponent command dock with damage badges ${width}x${height}${touch ? " touch" : ""}`, () => {
    test.use({ viewport: { width, height }, hasTouch: touch });
    test("scrolls inside the opponent's half so its last entry stays reachable", async ({ page, context }) => {
      const panics: string[] = [];
      page.on("console", (message) => { if (message.text().startsWith("panicked at")) panics.push(message.text()); });
      await loadBoard(page, { seats: 6, layout: "focused", scene: "dock-damage", dismissedHints: ["flow", "sandbox", "report"] });
      const dock = page.locator('[data-command-dock="opponent"]');
      await expect(dock, "exactly one opponent dock is drawn").toHaveCount(1);
      const host = dock.locator("xpath=..");
      await expect(host, "the raised dock is a scroll region here").toHaveAttribute("role", "region");
      const entries = dock.locator('[title*="Bloodsower"], [title*="Weaver"]');
      await expect(entries).toHaveCount(10);
      const last = entries.last();
      // Whether an entry is wholly inside the scroll box and the board column, and is what a
      // pointer at its centre would hit.
      const reached = (entry = last) => entry.evaluate((node) => {
        const r = node.getBoundingClientRect();
        const box = node.closest("[data-opponent-cards]")!.getBoundingClientRect();
        const column = node.closest("[data-game-board-column]")!.getBoundingClientRect();
        const hit = document.elementFromPoint(r.left + r.width / 2, r.top + r.height / 2);
        return r.top >= box.top - 1 && r.bottom <= Math.min(box.bottom, column.bottom) + 1 && !!hit && node.contains(hit);
      });
      const bounds = await host.evaluate((node) => ({
        bottom: node.getBoundingClientRect().bottom,
        half: document.querySelector('[data-play-surface="1"]')!.getBoundingClientRect().bottom,
      }));
      expect(Math.abs(bounds.half - bounds.bottom), "the dock stops at the bottom of the opponent's half").toBeLessThanOrEqual(1);
      // The viewer's commander home stays out of the opponent's half; where its cost above the card
      // would raise it there, the cost sits on the card's top area, inside the card and the outline.
      const home = await page.evaluate(() => {
        const rect = (el: Element | null) => el?.getBoundingClientRect() ?? null;
        const outline = rect(document.querySelector(".commander-rail-tab"));
        const half = rect(document.querySelector('[data-play-surface="1"]'))!;
        const onCard = Array.from(document.querySelectorAll("[data-commander-home] [data-commander-cost-on-card] > .game-scaled-chrome"));
        const inside = (inner: DOMRect, outer: DOMRect) => inner.left >= outer.left - 0.5 && inner.right <= outer.right + 0.5
          && inner.top >= outer.top - 0.5 && inner.bottom <= outer.bottom + 0.5;
        return {
          shown: !!outline,
          clearOfHalf: !outline || outline.left >= half.right || outline.right <= half.left || outline.top >= half.bottom - 0.5,
          onCard: onCard.length,
          commanders: document.querySelectorAll("[data-commander-home] [data-command-card]").length,
          costsShown: Array.from(document.querySelectorAll("[data-commander-home] [data-commander-cost-above]"))
            .filter((holder) => holder.querySelector("[data-mana-cost-backdrop]") !== null).length,
          pipsInside: onCard.every((pips) => {
            const card = pips.closest("[data-commander-cast-frame]")!.getBoundingClientRect();
            return inside(pips.getBoundingClientRect(), card) && !!outline && inside(pips.getBoundingClientRect(), outline);
          }),
        };
      });
      expect(home.clearOfHalf, "the commander's home stays out of the opponent's half").toBe(true);
      if (height <= 520) {
        expect(home.shown, "on a short screen the commander's outline is drawn").toBe(true);
        // The cost goes above the card where that keeps the home out of the opponent's half (the
        // small action panel leaves room for it at 1024x520), and onto the card only where it does not.
        expect(home.commanders, "both partners are in the home").toBe(2);
        expect(home.costsShown, "each commander's cost is shown, above its card or on it").toBe(home.commanders);
        expect(home.pipsInside, "a cost on the card stays inside the card and its outline").toBe(true);
      }
      if (width < 1280) {
        // The seat tabs give up the dock's width, so the badges are no wider than the card needs
        // (4.75rem, 76px here, when the card is narrower than that).
        const widths = await dock.evaluate((node) => ({
          dock: node.getBoundingClientRect().width,
          card: node.querySelector("[data-object-id]")!.getBoundingClientRect().width,
        }));
        expect(widths.dock, "the damage column is as narrow as the commander card allows").toBeLessThanOrEqual(Math.max(widths.card, 76) + 2);
        // And each badge names its commander by the short name.
        await expect(entries.first()).toContainText("Tana", { useInnerText: true });
        await expect(entries.first()).not.toContainText("Tana, the Bloodsower", { useInnerText: true });
      } else {
        // Where there is room, the badges keep their usual width (8.75rem) and full names.
        expect((await entries.first().boundingBox())!.width, "the badges keep their usual width").toBeCloseTo(140, 0);
        await expect(entries.first()).toContainText("Tana, the Bloodsower", { useInnerText: true });
      }
      await expect(host, "the bottom edge fades while there is more below").toHaveCSS("mask-image", /gradient/);
      expect(await reached(), "the last entry starts out of view, so the case is short enough").toBe(false);
      const box = (await host.boundingBox())!;
      if (touch) {
        const cdp = await context.newCDPSession(page);
        try {
          const x = Math.round(box.x + box.width / 2);
          // Raw touch points, so the browser itself decides to pan; repeated until the end is reached.
          for (let swipe = 0; swipe < 12 && !(await reached()); swipe++) {
            const start = Math.round(box.y + box.height - 6);
            await cdp.send("Input.dispatchTouchEvent", { type: "touchStart", touchPoints: [{ x, y: start }] });
            for (let step = 1; step <= 14; step++) {
              await cdp.send("Input.dispatchTouchEvent", { type: "touchMove", touchPoints: [{ x, y: start - step * 6 }] });
              await page.waitForTimeout(16);
            }
            await cdp.send("Input.dispatchTouchEvent", { type: "touchEnd", touchPoints: [] });
            await page.waitForTimeout(300);
          }
        } finally {
          await cdp.detach();
        }
      } else {
        await host.focus();
        await page.keyboard.press("End");
        await expect.poll(reached, { message: "the keyboard brings the last entry into view" }).toBe(true);
        await host.evaluate((node) => { node.scrollTop = 0; });
        await page.mouse.move(box.x + box.width / 2, box.y + box.height / 2);
        await page.mouse.wheel(0, 4000);
      }
      await expect.poll(reached, { message: "scrolling the dock brings its last entry into view" }).toBe(true);
      await expect(host, "nothing fades once the end is in view").toHaveCSS("mask-image", "none");
      expect(await host.evaluate((node) => node.getBoundingClientRect().right
        - node.closest("[data-game-board-column]")!.getBoundingClientRect().right), "the scrollbar is inside the board").toBeLessThanOrEqual(1);
      // Every badge, not only the last: stepping the region from top to end brings each one into it.
      const missed = new Set(Array.from({ length: 10 }, (_, index) => index));
      for (let top = 0, previous = -1; missed.size > 0; top += 16) {
        const now = await host.evaluate((node, to) => { node.scrollTop = to; return node.scrollTop; }, top);
        for (const index of missed) if (await reached(entries.nth(index))) missed.delete(index);
        if (now === previous) break;
        previous = now;
      }
      expect([...missed], "each of the ten badges can be scrolled into view").toEqual([]);
      // The dock hangs over the focused opponent's creature row, whose regroup button sits at its top right.
      const creatures = page.locator('[data-play-surface="1"] [data-creature-row]');
      await creatures.getByRole("button", { name: /^Expand .* group$/ }).first().click();
      const regroup = creatures.getByRole("button", { name: "Regroup duplicate creature groups" });
      await expect(regroup).toBeVisible();
      expect(await host.evaluate((node) => node.getBoundingClientRect().bottom), "the dock reaches down past the regroup button")
        .toBeGreaterThan((await regroup.boundingBox())!.y);
      await regroup.click({ timeout: 5_000 });
      await expect(regroup, "a pointer on the regroup button regroups").toHaveCount(0);
      expect(panics, "the engine accepts the scene's state").toEqual([]);
    });
  });
}

test.describe("opponent command dock over overflowing rows 1024x520", () => {
  test.use({ viewport: { width: 1024, height: 520 } });
  test("the rows' scrollbar stays beside the dock", async ({ page }) => {
    await loadBoard(page, { seats: 6, layout: "focused", scene: "dock-damage", withBattle: true, dismissedHints: ["flow", "sandbox", "report"] });
    const dock = page.locator('[data-command-dock="opponent"]');
    await expect(dock.locator("xpath=.."), "the raised dock is a scroll region here").toHaveAttribute("role", "region");
    const scroller = page.locator('[data-play-surface="1"] [data-opponent-rows-scroller]');
    await expect(scroller, "the rows overflow, so there is a scrollbar").toHaveAttribute("role", "region");
    await expect.poll(async () => {
      const [rows, tile] = [(await scroller.boundingBox())!, (await dock.boundingBox())!];
      return rows.x + rows.width - tile.x;
    }, { message: "the scroll viewport ends where the dock starts" }).toBeLessThanOrEqual(0);
    expect(await scroller.evaluate((node) => getComputedStyle(node).overflowX), "nothing scrolls sideways").toBe("hidden");
    // The piles widget around the dock is wider than it: a pointer on the scrollbar's place beside the
    // dock must reach the viewport, not the widget's empty room.
    expect(await scroller.evaluate((node) => {
      const rows = node.getBoundingClientRect();
      const tile = document.querySelector('[data-command-dock="opponent"]')!.getBoundingClientRect();
      const y = (Math.max(rows.top, tile.top) + Math.min(rows.bottom, tile.bottom)) / 2;
      return node.contains(document.elementFromPoint(rows.right - 3, y));
    }), "the scrollbar's place takes the pointer").toBe(true);
  });
});

// An Archenemy game draws its scheme panel in the board's top right corner, where the raised dock would go.
test("opponent command dock stays inline beside an Archenemy scheme panel", async ({ page }) => {
  await page.setViewportSize({ width: 1920, height: 1080 });
  // An Archenemy Commander table: seat 0 is the archenemy, with a face-up scheme in the command zone.
  const state = boardState(4, false, "dock-board");
  const seeded = state as unknown as {
    archenemy: number; format_config: Record<string, unknown>; command_zone: number[];
    players: { library: number[] }[]; objects: Record<number, Record<string, unknown>>;
  };
  seeded.archenemy = 0;
  seeded.format_config = {
    ...seeded.format_config, format: "ArchenemyCommander", starting_life: 60, min_players: 3, max_players: 4,
    deck_size: { type: "Exactly", data: 100 }, singleton: true, command_zone: true, commander_damage_threshold: 21,
    uses_commander: true, team_based: false, archenemy_player: 0,
  };
  const id = seeded.players[0]!.library.pop()!;
  const types = { supertypes: [], core_types: ["Scheme"], subtypes: [] };
  Object.assign(seeded.objects[id]!, {
    zone: "Command", name: "Fixture Scheme", base_name: "Fixture Scheme", card_types: types, base_card_types: types,
    face_down: false, is_commander: false,
  });
  seeded.command_zone = [...seeded.command_zone, id];
  await loadBoard(page, { seats: 4, layout: "focused", ...dockScenes, scene: "dock-board", restoredState: state });
  const name = page.getByText("Fixture Scheme", { exact: true }).last();
  await expect(name).toBeVisible();
  const card = page.locator('[data-command-dock="opponent"] [data-object-id]').first();
  await expect(card).toBeVisible();
  await page.waitForTimeout(1000);
  await expect(page.locator('[data-flex-zone="opponentPiles"] [data-command-dock]'), "the dock is not raised over the board").toHaveCount(0);
  // The dock raised under the piles would lie over this panel. The seat tabs already cross its name,
  // as on main, so the check is that neither the dock nor the piles are what lies over it.
  const underDock = (locator: typeof name) => locator.evaluate((node) => {
    const box = node.getBoundingClientRect();
    const hit = document.elementFromPoint(box.left + box.width / 2, box.top + box.height / 2);
    return hit?.closest('[data-command-dock], [data-flex-zone="opponentPiles"]') != null;
  });
  const panel = page.getByText("Active scheme", { exact: true }).locator("xpath=ancestor::div[contains(@class,'absolute')][1]");
  expect(await underDock(name), "the dock does not cover the scheme's name").toBe(false);
  expect(await underDock(panel.locator(":scope > div").first()), "nor its thumbnail").toBe(false);
  expect(await card.evaluate((node) => {
    const box = node.getBoundingClientRect();
    return node.contains(document.elementFromPoint(box.left + box.width / 2, box.top + box.height / 2));
  }), "the opponent's commander takes a pointer").toBe(true);
});

// Eight seats with the log docked: the tabs stop at their minimum width, so beside the raised dock the
// strip would run under it. There the dock stays in the opponent's row; with room it is raised again.
for (const [name, bands] of [
  ["default bands", undefined],
  ["40px top band", { top: { pct: 6, pxCap: 40 }, bottom: { pct: 6, pxCap: 40 } }],
] as const) {
  test(`opponent command dock: the pile row leaves the seat strip its taps on a short desktop, ${name}`, async ({ page }) => {
    await page.setViewportSize({ width: 1440, height: 520 });
    // Every opponent has a graveyard and an exile pile, so the pile row is wider than the dock.
    const state = boardState(8, false, "commanders") as unknown as {
      objects: Record<number, unknown>; players: Array<{ graveyard: number[] }>; exile: number[]; next_object_id: number;
    };
    for (let seat = 1; seat < 8; seat++) {
      const dead = 900 + seat, gone = 920 + seat;
      state.objects[dead] = boardObject("forest", dead, seat, "Graveyard");
      state.objects[gone] = boardObject("forest", gone, seat, "Exile");
      state.players[seat]!.graveyard = [dead];
      state.exile.push(gone);
      state.next_object_id = Math.max(state.next_object_id, gone + 1);
    }
    await loadBoard(page, {
      seats: 8, layout: "focused", bands, ...dockScenes, restoredState: state, dismissedHints: ["flow", "sandbox", "report"],
    });
    // The case needs the dock raised under the piles, and controls in the strip beside them.
    await expect(page.locator('[data-flex-zone="opponentPiles"] [data-command-dock="opponent"]')).toHaveCount(1);
    await page.waitForTimeout(700);
    const strip = page.locator('[data-flex-zone="opponentHud"] button:visible');
    expect(await strip.count(), "the strip has controls").toBeGreaterThan(0);
    const covered = await strip.evaluateAll((buttons) => buttons.filter((button) => {
      const box = button.getBoundingClientRect();
      return !button.contains(document.elementFromPoint(box.left + box.width / 2, box.top + box.height / 2));
    }).map((button) => button.getAttribute("aria-label") ?? button.textContent));
    expect(covered, "every strip control takes its own tap").toEqual([]);
  });
}

for (const paired of [false, true]) test(`opponent command dock keeps the complete Spanish tax amount on ${paired ? "partners" : "one narrow card"}`, async ({ page }) => {
  await page.setViewportSize({ width: 1024, height: 1366 });
  await page.addInitScript(() => {
    localStorage.setItem("phase-preferences", JSON.stringify({ version: 42, state: {
      language: "es", cardSize: "small", multiplayerBoardLayout: "focused", battlefieldCardDisplay: "art_crop",
      nativeEngineEnabled: false, animationSpeedMultiplier: 0, commandZoneDisplay: "inline", logPanelLastChoice: "closed",
    } }));
  });
  const state = boardState(2, false, "commanders");
  if (paired) {
    state.objects[161] = boardObject("tymna the weaver", 161, 1, "Command", { is_commander: true });
    state.objects[162] = boardObject("tana, the bloodsower", 162, 1, "Command", { is_commander: true });
    state.command_zone.push(162);
  }
  Object.assign(state, { commander_cast_count: paired ? { 161: 5, 162: 5 } : { 161: 5 } });
  await loadBoard(page, { startAt: "menu" });
  await page.getByRole("button", { name: "Cargar estado de la partida", exact: true }).click();
  await page.getByRole("textbox").fill(JSON.stringify(state));
  await page.getByRole("button", { name: "Cargar", exact: true }).click();
  // The single card can use the widget's 4px gutter. Partners cannot
  // borrow their shared gap: check both ribbons against their own face.
  // Chromium rounds the 50% anchor before translating by half the
  // ribbon width (927.5234375 vs 927.53125). Keep the width check exact.
  const gutter = paired ? 1 / 128 : 4.1;
  let previousTaxRight: number | undefined;
  for (const id of paired ? [161, 162] : [161]) {
    const card = page.locator(`[data-flex-zone="opponentPiles"] [data-command-card="${id}"]`);
    // The Commander tag holds the card's bottom edge and the tax its top one.
    const title = card.locator(".-bottom-1");
    const tax = card.locator(".-top-1");
    await expect(title).toHaveText("Comandante");
    await expect(tax).toHaveText("Impuesto: +10");
    const face = (await card.boundingBox())!;
    for (const [name, ribbon] of [["commander", title], ["tax", tax]] as const) {
      const box = (await ribbon.boundingBox())!;
      if (paired) expect.soft(box.width, `${id} ${name} width`).toBeLessThanOrEqual(face.width);
      expect.soft(box.x, `${id} ${name} left edge`).toBeGreaterThanOrEqual(face.x - gutter);
      expect.soft(box.x + box.width, `${id} ${name} right edge`).toBeLessThanOrEqual(face.x + face.width + gutter);
    }
    const box = (await tax.boundingBox())!;
    if (previousTaxRight !== undefined) expect(previousTaxRight).toBeLessThanOrEqual(box.x);
    previousTaxRight = box.x + box.width;
    expect(await tax.evaluate((element) => element.scrollWidth <= element.clientWidth)).toBe(true);
    await expect(tax.getByText("+10", { exact: true })).toBeInViewport({ ratio: 1 });
  }
});

for (const [signature, width, height] of [[false, 3840, 4320], [true, 1024, 520], [true, 3840, 2160]] as const)
test(`opponent command dock keeps the ${signature ? "Polish signature spell" : "portrait commander"} ribbon off Follow at ${width}x${height}`, async ({ page }) => {
  await page.setViewportSize({ width, height });
  await page.addInitScript((polish) => {
    localStorage.setItem("phase-preferences", JSON.stringify({ version: 42, state: {
      language: polish ? "pl" : "en", cardSize: "small", opponentHudDensity: "compact", multiplayerBoardLayout: "focused",
      battlefieldCardDisplay: "art_crop", nativeEngineEnabled: false, logPanelLastChoice: polish ? "open" : "closed",
      multiplayerSplitLayoutNudgeDismissed: true,
      animationSpeedMultiplier: 0, priorityPassingMode: "FullControl", commandZoneDisplay: "inline",
    } }));
  }, signature);
  if (signature) {
    const state = boardState(4, false, "commanders");
    state.objects[161] = boardObject("lightning bolt", 161, 1, "Command", { signature_spell: {} });
    await loadBoard(page, { startAt: "menu" });
    await page.getByRole("button", { name: "Wczytaj stan gry", exact: true }).click();
    await page.getByRole("textbox").fill(JSON.stringify(state));
    await page.getByRole("button", { name: "Wczytaj", exact: true }).click();
  } else {
    await loadBoard(page, { seats: 8, layout: "focused", ...dockScenes, cardSize: "small" });
  }
  // The ribbon holds the card's bottom edge.
  const ribbon = page.locator('[data-flex-zone="opponentPiles"] [data-command-dock="opponent"] .-bottom-1').first();
  const follow = page.locator("[data-opponent-strip] button[aria-pressed]").last();
  await expect(ribbon).toBeVisible();
  await expect(follow).toBeVisible();
  await expect(ribbon).toHaveText(signature ? "Zaklęcie sygnaturowe" : "Commander");
  const column = (await page.locator("[data-corner-column]").boundingBox())!;
  const label = (await ribbon.boundingBox())!;
  expect(label.x + label.width).toBeLessThanOrEqual(column.x + column.width + 0.5);
  await expect.poll(async () => {
    const badge = (await ribbon.boundingBox())!;
    const box = (await follow.boundingBox())!;
    return badge.x >= box.x + box.width || badge.y >= box.y + box.height || badge.y + badge.height <= box.y;
  }).toBe(true);
  const pressed = await follow.getAttribute("aria-pressed");
  const box = (await follow.boundingBox())!;
  // Near the right edge, where the ribbon used to project over it when it held the card's top edge (now the
  // bottom), at mid-height so the rounded corner does not take the press.
  await page.mouse.click(box.x + box.width - 3, box.y + box.height / 2);
  await expect(follow).toHaveAttribute("aria-pressed", pressed === "true" ? "false" : "true");
});

test("opponent command dock stays inline where the seat strip cannot give up its width", async ({ page }) => {
  await page.setViewportSize({ width: 1920, height: 1080 });
  await loadBoard(page, { seats: 8, layout: "focused", ...dockScenes, logPanelLastChoice: "open" });
  const raised = page.locator('[data-flex-zone="opponentPiles"] [data-command-dock]');
  const follow = page.locator("[data-opponent-strip] button[aria-pressed]").last();
  const takesPointer = () => follow.evaluate((node) => {
    const box = node.getBoundingClientRect();
    return node.contains(document.elementFromPoint(box.left + box.width / 2, box.top + box.height / 2));
  });
  await expect(raised).toHaveCount(1);
  expect(await takesPointer(), "Follow takes a pointer beside the raised dock").toBe(true);
  await page.setViewportSize({ width: 1080, height: 720 });
  await expect(raised).toHaveCount(0);
  await expect(page.locator("[data-command-dock='opponent']")).toHaveCount(1);
  await page.waitForTimeout(700);
  expect(await takesPointer(), "Follow takes a pointer with the log open").toBe(true);
  const pressed = await follow.getAttribute("aria-pressed");
  await follow.click();
  await expect(follow).toHaveAttribute("aria-pressed", pressed === "true" ? "false" : "true");
  await page.setViewportSize({ width: 1920, height: 1080 });
  await expect(raised, "the dock is raised again where there is room").toHaveCount(1);
  // A narrower dock at one window size: the compact thumbnail fits where the full dock does not.
  await page.setViewportSize({ width: 1144, height: 720 });
  await expect(raised).toHaveCount(0);
  const pick = async (choice: "Compact" | "Inline") => {
    await page.getByRole("button", { name: "Game menu", exact: true }).click();
    await page.getByRole("button", { name: "Settings", exact: true }).click();
    const settings = page.getByRole("dialog", { name: "Settings", exact: true });
    await settings.getByText("Command Zone", { exact: true }).locator("..").getByRole("button", { name: choice, exact: true }).click();
    await page.keyboard.press("Escape");
    await expect(settings).toHaveCount(0);
  };
  await pick("Compact");
  await expect(raised, "the compact thumbnail fits under the piles").toHaveCount(1);
  await page.waitForTimeout(700);
  expect(await takesPointer(), "Follow takes a pointer beside the thumbnail").toBe(true);
  await pick("Inline");
  await expect(raised).toHaveCount(0);
});

// While the page reconnects it gates the board grid with these classes (GamePage.tsx). The raised piles
// and dock switch their own pointer input on, so the gate has to reach them there.
const RECONNECT_GATE = ["pointer-events-none", "[--tap-through-events:none]"];
for (const { width, height, touch } of [{ width: 1920, height: 1080, touch: false }, { width: 1180, height: 820, touch: true }]) {
  test.describe(`opponent command dock under the reconnect gate ${width}x${height}${touch ? " touch" : ""}`, () => {
    test.use({ viewport: { width, height }, hasTouch: touch });
    test("the raised piles and dock take nothing while gated, and leave the room beside them alone", async ({ page }) => {
      // Each opponent has a card in the graveyard, so that pile is drawn beside the library.
      const state = boardState(4, false, "dock-board");
      const seeded = state as unknown as { players: { library: number[]; graveyard: number[] }[]; objects: Record<number, { zone: string }> };
      for (const player of seeded.players.slice(1)) {
        const id = player.library[player.library.length - 1]!;
        player.library = player.library.slice(0, -1);
        player.graveyard = [id];
        seeded.objects[id]!.zone = "Graveyard";
      }
      await loadBoard(page, { seats: 4, layout: "focused", ...dockScenes, scene: "dock-board", restoredState: state });
      const card = page.locator('[data-command-dock="opponent"] [data-object-id]');
      await expect(card).toBeVisible();
      await page.waitForTimeout(1000);
      /** For each thing the widget draws, whether a pointer at its centre lands on the widget; and whether
       *  one beside the narrower dock does. */
      const takers = () => page.evaluate(() => {
        const widget = document.querySelector('[data-flex-zone="opponentPiles"]')!;
        const dock = widget.querySelector('[data-command-dock="opponent"]')!;
        const takes = (x: number, y: number) => widget.contains(document.elementFromPoint(x, y));
        const centre = (node: Element) => {
          const box = node.getBoundingClientRect();
          return takes(box.left + box.width / 2, box.top + box.height / 2);
        };
        const tile = dock.getBoundingClientRect();
        return {
          piles: Array.from(widget.firstElementChild!.children, centre),
          dock: centre(dock.querySelector("[data-object-id]")!),
          beside: takes(widget.getBoundingClientRect().left + 3, tile.top + tile.height / 2),
        };
      });
      const open = await takers();
      expect(open.piles.length, "the opponent's piles are drawn").toBeGreaterThanOrEqual(2);
      expect(open).toEqual({ piles: open.piles.map(() => true), dock: true, beside: false });
      const grid = page.locator("[data-board-grid]");
      await grid.evaluate((element, classes) => element.classList.add(...classes), RECONNECT_GATE);
      expect(await takers()).toEqual({ piles: open.piles.map(() => false), dock: false, beside: false });
      await grid.evaluate((element, classes) => element.classList.remove(...classes), RECONNECT_GATE);
      expect(await takers()).toEqual(open);
    });
  });
}

// Where the page has no room for the dock under the piles, it stays in the opponent's middle row:
// a phone, a short window, and the split layout (whose panes draw their own, smaller).
for (const { width, height } of [
  { width: 375, height: 812 }, { width: 390, height: 844 }, { width: 812, height: 375 }, { width: 568, height: 320 },
]) {
  for (const seats of [2, 4] as const) {
    test.describe(`opponent command dock ${seats}p phone ${width}x${height}`, () => {
      test.use({ hasTouch: true });
      test("stays in the opponent's area at the inline size", async ({ page }) => {
        await page.setViewportSize({ width, height });
        await loadBoard(page, { seats, layout: "focused", ...dockScenes });
        await expect(page.locator('[data-command-dock="opponent"]')).toBeVisible();
        const m = await measureDock(page);
        expect(m.inOpponentArea, "the dock is still in the opponent's area").toBe(true);
        expect(m.card!.w / m.cardWidthAt.inline, "commander card against the inline size").toBeCloseTo(1, 1);
      });
    });
  }
}
test("4-seat split layout: each pane keeps its dock in its area at the split size", async ({ page }) => {
  await page.setViewportSize({ width: 1920, height: 1080 });
  await loadBoard(page, { seats: 4, layout: "split", ...dockScenes });
  await expect(page.locator('[data-command-dock="opponent"] [data-object-id]').first()).toBeVisible();
  for (const area of ["player-area-1", "player-area-2", "player-area-3"]) {
    await expect(page.getByTestId(area).locator('[data-command-dock="opponent"]'), `${area} draws its own dock`).toHaveCount(1);
  }
  const m = await measureDock(page);
  expect(m.inOpponentArea).toBe(true);
  expect(m.card!.w, "a split pane's card is no larger than the split size at the pane's own scale").toBeLessThanOrEqual(m.cardWidthAt.split + 1);
  expect(m.card!.w, "and well short of the inline size at that same pane scale").toBeLessThan(m.cardWidthAt.inline - 1);
  expect(m.docks, "one dock per opponent pane").toBe(3);
});

test("the corner labels hand back main's size when the slim game turns stacked", async ({ page }) => {
  await page.setViewportSize({ width: 1024, height: 768 });
  await loadBoard(page, { seats: 4, scene: "stack-creature" });
  const panel = page.locator("[data-action-button-panel]");
  await expect(panel.getByRole("button", { name: "Resolve all", exact: true })).toBeVisible();
  const readSizes = () => panel.evaluate((p) => ({
    slim: !!p.closest("[data-slim-corner]"),
    buttons: Array.from(p.querySelectorAll<HTMLButtonElement>("button:not(.corner-action-fading *)"), (b) => ({
      font: b.style.fontSize,
      lh: b.style.lineHeight,
      fit: b.dataset.cornerFit ?? null,
    })),
  }));
  const slim = await readSizes();
  expect(slim.slim, "the 1024x768 game sits beside the slim bar").toBe(true);
  expect(slim.buttons.some((b) => b.font !== ""), "the 160px panel shrinks a label like Resolve all").toBe(true);
  await page.setViewportSize({ width: 1024, height: 480 });
  await expect.poll(async () => (await readSizes()).slim).toBe(false);
  // Below 500px tall the game is stacked again and its corner takes main's labels; a size the slim panel gave must not stay behind.
  const stacked = await readSizes();
  expect(stacked.buttons.length, "the panel keeps its buttons").toBeGreaterThan(0);
  for (const b of stacked.buttons) expect(b).toEqual({ font: "", lh: "", fit: null });
});

test("a corner label React removes is no longer observed", async ({ page }) => {
  await page.addInitScript(() => {
    const recorded = window as unknown as { __observers: { targets: Set<Element> }[] };
    recorded.__observers = [];
    const Native = window.ResizeObserver;
    class RecordedResizeObserver extends Native {
      targets = new Set<Element>();
      constructor(callback: ResizeObserverCallback) {
        super(callback);
        recorded.__observers.push(this);
      }
      observe(target: Element, options?: ResizeObserverOptions) {
        this.targets.add(target);
        super.observe(target, options);
      }
      unobserve(target: Element) {
        this.targets.delete(target);
        super.unobserve(target);
      }
      disconnect() {
        this.targets.clear();
        super.disconnect();
      }
    }
    window.ResizeObserver = RecordedResizeObserver;
  });
  await page.setViewportSize({ width: 1024, height: 768 });
  await loadBoard(page, { seats: 4, scene: "held-response" });
  const panel = page.locator("[data-action-button-panel]");
  const stop = panel.getByRole("button", { name: "Stop passing", exact: true });
  const end = panel.getByRole("button", { name: "End turn", exact: true });
  for (let swap = 0; swap < 3; swap++) {
    await stop.click();
    await expect(end).toBeVisible();
    await end.click();
    await expect(stop).toBeVisible();
  }
  // Each label swap used to leave its old label observed until the panel was torn down.
  const detached = await page.evaluate(() => {
    const observers = (window as unknown as { __observers: { targets: Set<Element> }[] }).__observers;
    return observers
      .filter((observer) => Array.from(observer.targets).some((target) => target.matches("[data-corner-label]")))
      .reduce((count, observer) => count + Array.from(observer.targets).filter((target) => !target.isConnected).length, 0);
  });
  expect(detached, "no detached corner label stays observed").toBe(0);
});

test.describe("phone held sideways", () => {
  test.use({ viewport: { width: 812, height: 375 }, hasTouch: true, isMobile: true });

  test("4 seats: an opponent's twelve creatures stay on the table", async ({ page }) => {
    await loadBoard(page, { seats: 4, scene: "twelve-creatures", display: "art_crop" });
    const area = page.getByTestId("player-area-1");
    // All twelve are on the table, and nothing is put away in the pile button.
    await expect(area.locator("[data-creature-pile-launcher]")).toHaveCount(0);
    for (const id of [102, ...Array.from({ length: 11 }, (_, index) => 520 + index)]) {
      await expect(area.locator(`[data-permanent-card="${id}"]`)).toBeVisible();
    }
  });
});

test.describe("narrow upright phone", () => {
  test.use({ viewport: { width: 320, height: 700 }, hasTouch: true, isMobile: true });

  test("the last of seven hand cards keeps its free width beside the action panel", async ({ page }) => {
    await loadBoard(page, { seats: 4, scene: "seven-cards" });
    const cards = page.locator("[data-hand-card]");
    await expect(cards).toHaveCount(7);
    await expect(page.locator("[data-action-button-panel]")).toBeVisible();
    // The widest run of points, level with the action panel, that a tap would give to the last card.
    const freeWidth = () => cards.last().evaluate((card) => {
      const box = card.getBoundingClientRect();
      const panel = document.querySelector("[data-action-button-panel]")!.getBoundingClientRect();
      let widest = 0;
      for (let y = Math.ceil(Math.max(box.top, panel.top)); y < Math.min(box.bottom, panel.bottom, innerHeight); y += 2) {
        let run = 0;
        for (let x = Math.ceil(box.left); x < Math.min(box.right, innerWidth); x += 2) {
          run = document.elementFromPoint(x, y)?.closest("[data-hand-card]") === card ? run + 2 : 0;
          widest = Math.max(widest, run);
        }
      }
      return widest;
    });
    await expect.poll(freeWidth).toBeGreaterThanOrEqual(8);
  });
});

// The three hints together on a crowded board: at 1366x768 the first one shows; at 1280x1024 the shorter third one
// has a better spot, so it takes over, and at 1920x1080 it keeps its place over a card.
// The board has no Pacifism on the viewer's creature: an enchanted creature keeps its row beside the rail, which
// leaves Flow nothing to cover. Without it the row still stops short of Flow at 1366x1024, so that size is its own
// check below and the hand-over happens at 1280x1024.
function withoutViewerAura({ state, creatureIds }: ReturnType<typeof splitFloorBoard>) {
  const [bears] = creatureIds[0];
  const aura = creatureIds[0].at(-1)!;
  Object.assign(state.objects[bears], { attachments: [] });
  state.battlefield = state.battlefield.filter((id) => id !== aura);
  delete state.objects[aura];
  return state;
}

test("all three first-run hints: one takes another's place, never two, and a tapped one stays closed", async ({ page }) => {
  await page.addInitScript(() => {
    const most = { drawn: 0 };
    Object.assign(window, { mostHints: most });
    new MutationObserver(() => {
      most.drawn = Math.max(most.drawn, document.querySelectorAll("[data-rail-nudge]").length);
    }).observe(document, { subtree: true, childList: true });
  });
  await page.setViewportSize({ width: 1366, height: 768 });
  const restoredState = withoutViewerAura(splitFloorBoard());
  await loadBoard(page, { restoredState, allHints: true });
  const hint = page.locator("[data-rail-nudge]");
  await expect(hint).toHaveAttribute("data-rail-nudge", "flow");
  await page.setViewportSize({ width: 1280, height: 1024 });
  await expect(hint).toHaveAttribute("data-rail-nudge", "report");
  await page.setViewportSize({ width: 1920, height: 1080 });
  await expect(hint).toHaveAttribute("data-rail-covering", "");
  await expect(hint).toHaveAttribute("data-rail-nudge", "report");
  // A click on the hint itself, away from its buttons.
  await hint.click({ position: { x: 8, y: 8 } });
  await expect(page.locator('[data-rail-nudge="report"]')).toHaveCount(0);
  await expect(hint).toHaveCount(1);
  expect(await page.evaluate(() => (window as unknown as { mostHints: { drawn: number } }).mostHints.drawn)).toBe(1);
  await page.goto("/");
  await page.getByRole("button", { name: "Load Game State", exact: true }).click();
  await page.getByRole("textbox").fill(JSON.stringify(restoredState));
  await page.getByRole("button", { name: "Load", exact: true }).click();
  await expect(hint).toHaveCount(1);
  await expect(page.locator('[data-rail-nudge="report"]')).toHaveCount(0);
  // Another hint could win this spot by itself, so read the stored dismissal too.
  expect(await page.evaluate(() => JSON.parse(localStorage.getItem("phase-preferences")!).state.dismissedReportCardNudge)).toBe(true);
});

for (const { name, board } of [
  {
    name: "an enchanted creature keeps its row beside the rail, so the Flow hint covers nothing and stays",
    board: () => splitFloorBoard().state,
  },
  {
    name: "without the aura the Flow hint covers nothing at 1366x1024 either, and stays",
    board: () => withoutViewerAura(splitFloorBoard()),
  },
]) {
  test(name, async ({ page }) => {
    await page.setViewportSize({ width: 1366, height: 768 });
    await loadBoard(page, { restoredState: board(), allHints: true });
    const hint = page.locator("[data-rail-nudge]");
    await expect(hint).toHaveAttribute("data-rail-nudge", "flow");
    await page.setViewportSize({ width: 1366, height: 1024 });
    await expect(hint).not.toHaveAttribute("data-rail-covering", "");
    // Long enough for a hint that is going to yield to have done so.
    await page.waitForTimeout(1_500);
    await expect(hint).toHaveAttribute("data-rail-nudge", "flow");
    const found = await page.evaluate(() => {
      const boxes = (selector: string) => Array.from(document.querySelectorAll<HTMLElement>(selector))
        .filter((node) => !node.closest(".corner-action-offers, .corner-action-fading"))
        .map((node) => node.getBoundingClientRect()).filter((box) => box.width && box.height);
      const over = (first: DOMRect[], second: DOMRect[]) => first.filter((a) => second.some((b) =>
        a.right > b.left + 1 && a.left < b.right - 1 && a.bottom > b.top + 1 && a.top < b.bottom - 1)).length;
      const hints = boxes("[data-rail-nudge]");
      const cards = boxes("[data-testid='player-area-0'] [data-permanent-card]");
      const buttons = boxes("[data-flex-zone='actionRail'] button:not([data-rail-nudge] button)");
      return {
        drawn: [hints.length, cards.length > 0, buttons.length > 0],
        hintOverCards: over(hints, cards), hintOverButtons: over(hints, buttons), cardsOverButtons: over(cards, buttons),
      };
    });
    expect(found).toEqual({ drawn: [1, true, true], hintOverCards: 0, hintOverButtons: 0, cardsOverButtons: 0 });
  });
}
