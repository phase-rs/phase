// The page callbacks below run in the browser; the Node project this spec is
// type-checked in has no DOM types of its own.
/// <reference lib="dom" />
import { readFileSync } from "node:fs";
import { expect, test, type Locator, type Page } from "@playwright/test";

// The saved-preference shapes this spec writes. Importing them from the store
// would pull the whole app graph into the Node project's type check.
type CardSizePreference = "small" | "medium" | "large";
type CappedTrack = { pct: number; pxCap: number };
type GridBands = { top: CappedTrack; bottom: CappedTrack };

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
type ReviewScene = "stack" | "stack-creature" | "held-response" | "attackers" | "combat" | "access" | "tapped" | "pair" | "tap-animation" | "citadel" | "empty" | "lands-only" | "commanders" | "planeswalker";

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

function boardState(seats: 2 | 4 = 4, withBattle = false, scene?: ReviewScene, auraCount = 0, attachmentZone: "lands" | "support" = "lands") {
  const opponents = Array.from({ length: scene === "empty" ? 0 : seats - 1 }, (_, index) => index + 1);
  const onStack = scene === "stack" || scene === "stack-creature" || scene === "held-response";
  const trigger = scene === "held-response"
    ? { ...invasionTrigger, controller: 1, targets: [{ Object: 101 }], sub_ability: { ...invasionTrigger.sub_ability, controller: 1 } }
    : scene === "stack-creature" ? { ...invasionTrigger, targets: [{ Object: 100 + seats }] } : invasionTrigger;
  const objects = [
    boardObject("forest", 1, 0, "Hand"),
    ...(scene === "planeswalker" ? opponents.map((seat) => boardObject("jace beleren", 101 + seat, seat, "Battlefield", {
      loyalty: 3, base_loyalty: 3, counters: { loyalty: 3 }, entered_battlefield_turn: 0,
    })) : []),
    ...Array.from({ length: scene === "empty" || scene === "lands-only" || scene === "commanders" || scene === "planeswalker" ? 1 : seats }, (_, seat) =>
      boardObject("grizzly bears", 101 + seat, seat, "Battlefield", {
        ...(scene ? { entered_battlefield_turn: 0 } : {}),
        ...(scene && scene !== "attackers" && seat === 0 ? { tapped: true, counters: { Stun: 1 } } : {}),
        ...(scene === "combat" && seat === 1 ? { tapped: true } : {}),
      })),
    ...(scene === "pair" ? opponents.map((seat) => boardObject("grizzly bears", 170 + seat, seat, "Battlefield", {
      entered_battlefield_turn: 0,
    })) : []),
    ...(attachmentZone === "support" || scene === "commanders" ? [] : opponents.map((seat) => boardObject(scene === "citadel" ? "darksteel citadel" : "forest", 110 + seat, seat, "Battlefield", {
      ...(scene === "tapped" || scene === "pair" ? { tapped: true } : {}),
      attachments: attachmentZone === "lands" ? Array.from({ length: auraCount }, (_, index) => 150 + seat * 10 + index) : [],
    }))),
    ...opponents.flatMap((seat) => Array.from({ length: auraCount }, (_, index) =>
      boardObject(attachmentZone === "lands" ? "wild growth" : "relic bind", 150 + seat * 10 + index, attachmentZone === "lands" ? seat : 0, "Battlefield", {
        attached_to: { type: "Object", data: (attachmentZone === "lands" ? 110 : 120) + seat },
      }))),
    ...((scene === "tapped" || scene === "pair" || scene === "tap-animation" || scene === "citadel" || scene === "lands-only" || scene === "commanders" || scene === "planeswalker") && !withBattle ? [] :
      opponents.map((seat) => boardObject("pithing needle", 120 + seat, seat, "Battlefield", {
        ...(scene ? { chosen_attributes: [{ type: "CardName", value: "Forest" }] } : {}),
        attachments: attachmentZone === "support" ? Array.from({ length: auraCount }, (_, index) => 150 + seat * 10 + index) : [],
      }))),
    ...(withBattle ? opponents.map((seat) => boardObject("invasion of kamigawa", 130 + seat, seat, "Battlefield", {
      ...(scene ? { chosen_attributes: [{ type: "Player", value: 0 }] } : {}),
    })) : []),
    ...(onStack ? [boardObject("invasion of kamigawa", 140, scene === "held-response" ? 1 : 0, "Battlefield", {
      chosen_attributes: [{ type: "Player", value: scene === "held-response" ? 0 : 1 }],
    })] : []),
    ...(scene === "commanders" ? opponents.map((seat) => boardObject("isamaru, hound of konda", 160 + seat, seat, "Command", {
      is_commander: true,
    })) : []),
    ...libraries.slice(0, seats).flat(),
  ];
  return {
    ...nativeDefaults,
    rng_seed: 1,
    players: libraries.slice(0, seats).map((library, id) => ({
      ...nativePlayerDefaults, id, library: library.map((object) => object.id), hand: id === 0 ? [1] : [],
    })),
    seat_order: Array.from({ length: seats }, (_, id) => id),
    objects: Object.fromEntries(objects.map((object) => [object.id, object])),
    battlefield: objects.filter((object) => object.zone === "Battlefield").map((object) => object.id),
    command_zone: objects.filter((object) => object.zone === "Command").map((object) => object.id),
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
const database = {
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
  "isamaru, hound of konda": {
    name: "Isamaru, Hound of Konda", mana_cost: { type: "Cost", generic: 0, shards: ["White"] },
    card_type: { supertypes: ["Legendary"], core_types: ["Creature"], subtypes: ["Dog"] },
    power: "2", toughness: "2", loyalty: null, defense: null, oracle_text: null,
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
  "calming licid": { cardId: 10, color: ["White"] },
  "convulsing licid": { cardId: 11, color: ["Red"] },
};

function boardObject(
  key: keyof typeof database, id: number, owner: number,
  zone: "Battlefield" | "Hand" | "Library" | "Command" = "Battlefield",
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
const libraries = [0, 1, 2, 3].map((seat) => Array.from({ length: 20 }, (_, index) =>
  boardObject("forest", 200 + seat * 20 + index, seat, "Library")));

// Post-resolution Licids with payable termination costs, with or without
// the Invasion trigger on the stack. WASM projects the offers on restore.
function withLicids(state: ReturnType<typeof boardState>, count: 1 | 2 | 3) {
  const licids = ([
    { key: "calming licid", color: "White" },
    { key: "convulsing licid", color: "Red" },
    { key: "calming licid", color: "White" },
  ] as const).slice(0, count);
  const effects = licids.map(({ key, color }, index) => {
    const targetId = 102 + index;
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

async function loadBoard(page: Page, {
  layout = "focused", cardSize = "medium", seats = 4, bands, withBattle = false, scene,
  display = "full_card", tapRotation = "mtga", motion = "reduced", auraCount = 0,
  attachmentZone = "lands", collapsedZone, summaryScale, railScale, dismissedHints = [], commandZoneDisplay,
  logPanelLastChoice, licidCount, companion = false, language = "en", attackTargets = false,
}: {
  layout?: "focused" | "split"; cardSize?: CardSizePreference; seats?: 2 | 4; bands?: GridBands; withBattle?: boolean;
  scene?: ReviewScene;
  display?: "art_crop" | "full_card"; tapRotation?: "mtga" | "classic";
  motion?: "normal" | "reduced";
  auraCount?: number;
  attachmentZone?: "lands" | "support"; collapsedZone?: "lands" | "support"; summaryScale?: number;
  railScale?: number;
  /** First-run rail hints already dismissed, so a later hint in the chain is wanted. */
  dismissedHints?: ReadonlyArray<"flow" | "sandbox">;
  commandZoneDisplay?: "inline" | "compact";
  logPanelLastChoice?: "open" | "closed";
  licidCount?: 1 | 2 | 3;
  /** Seat 0 has a declared companion and three mana, so the engine offers "Companion to Hand". */
  companion?: boolean;
  language?: "en" | "de";
  /** The "attackers" scene offers every opponent as an attack target, so confirming opens the target picker. */
  attackTargets?: boolean;
} = {}) {
  await page.emulateMedia({ reducedMotion: motion === "normal" ? "no-preference" : "reduce" });
  await page.route("**/card-data.json", (route) => route.fulfill({ json: database }));
  await page.route("**/scryfall-data.json", (route) => route.fulfill({ json: {} }));
  await page.route("**/scryfall-sets.json", (route) => route.fulfill({ json: {} }));
  await page.addInitScript(({ layout, cardSize, bands, scene, display, tapRotation, motion, collapsedZone, summaryScale, railScale, dismissedHints, commandZoneDisplay, logPanelLastChoice, language }) => {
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
        ...(collapsedZone ? { [collapsedZone === "lands" ? "collapseLands" : "collapseSupport"]: "on" } : {}),
        ...(commandZoneDisplay ? { commandZoneDisplay } : {}),
        ...(logPanelLastChoice ? { logPanelLastChoice } : {}),
        ...(bands || summaryScale !== undefined || railScale !== undefined ? { flexLayout: {
          ...(bands ? { gridBands: bands } : {}),
          ...(summaryScale !== undefined || railScale !== undefined ? { scales: {
            ...(summaryScale !== undefined ? { summaryTile: summaryScale } : {}),
            ...(railScale !== undefined ? { actionRail: railScale } : {}),
          } } : {}),
        } } : {}),
      },
    }));
  }, { layout, cardSize, bands, scene, display, tapRotation, motion, collapsedZone, summaryScale, railScale, dismissedHints, commandZoneDisplay, logPanelLastChoice, language });
  await page.goto("/");
  await page.getByRole("button", { name: language === "de" ? "Spielzustand laden" : "Load Game State", exact: true }).click();
  const state = boardState(seats, withBattle, scene, auraCount, attachmentZone);
  const loaded = licidCount ? withLicids(state, licidCount) : state;
  if (attackTargets && state.waiting_for.type === "DeclareAttackers") {
    const targets = Array.from({ length: seats - 1 }, (_, index) => ({ type: "Player", data: index + 1 }));
    Object.assign(state.waiting_for.data, {
      valid_attack_targets: targets, valid_attack_targets_by_attacker: { 101: targets },
    });
  }
  await page.getByRole("textbox").fill(JSON.stringify(companion ? withCompanion(loaded) : loaded));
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

for (const layout of ["focused", "split"] as const) {
  test(`${layout}: 4K bottom handle follows the live band while the default hand dock stays anchored`, async ({ page }) => {
    await page.setViewportSize({ width: 3840, height: 2160 });
    await loadBoard(page, { layout }); // No saved bands: exercise production defaults.
    const dock = page.locator('[data-flex-zone="player-row"]');
    const battlefield = page.locator('[data-flex-zone="battlefield"]');
    await expect.poll(async () => (await dock.boundingBox())?.height ?? 0).toBeCloseTo(300, 0);
    const dockBefore = (await dock.boundingBox())!;
    await expect.poll(async () => {
      const box = (await battlefield.boundingBox())!;
      return Math.abs(box.y + box.height - dockBefore.y);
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
      return Math.abs(box.y + box.height - (dockBefore.y - 120));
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
  await expect(land.locator("[data-keyword-badge]")).toHaveAttribute("title", /^Indestructible/);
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
      Math.abs(rows[2] - Math.min(height * 0.18, 300)),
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
  await expect(aura.locator("[data-keyword-badge]")).toHaveAttribute("title", /^Enchant/);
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
  await expect(host.locator('[data-permanent-card="160"] [data-keyword-badge]')).toHaveAttribute("title", /^Enchant/);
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

for (const display of ["art_crop", "full_card"] as const) {
  for (const { tapRotation, auraCount } of (["mtga", "classic"] as const).flatMap((tapRotation) =>
    [0, 1, 2].map((auraCount) => ({ tapRotation, auraCount })))) {
    test(`4K ${display}, ${tapRotation}, ${auraCount} Wild Growth: live Forest tap and untap stay painted throughout the spring`, async ({ page }) => {
      // Install before Motion captures RAF/performance. Keep the real spring,
      // but advance its frames explicitly while the WASM command is in flight.
      await page.clock.install();
      await page.setViewportSize({ width: 3840, height: 2160 });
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
      if (auraCount > 0) {
        // The witness must contain a real, upright Aura face offset beyond the
        // host, not an unattached support card or a hidden/collapsed duplicate.
        for (let index = 0; index < auraCount; index++) {
          const aura = land.locator(`[data-permanent-card="${160 + index}"]`);
          await expect(aura).toBeVisible();
          await expect(aura).not.toHaveAttribute("data-tap-angle");
          await expect(aura.locator("[data-keyword-badge]")).toHaveCount(1);
          await expect(aura.locator("[data-keyword-badge]")).toHaveAttribute("title", /^Enchant/);
          expect(await aura.locator("[data-keyword-badge]").evaluate((element) => element.getBoundingClientRect().width) / paintedScale)
            .toBeCloseTo(display === "art_crop" ? 22 : 26, 0);
          const hostBox = (await land.boundingBox())!;
          const auraBox = (await aura.boundingBox())!;
          expect(auraBox.width).toBeCloseTo(hostBox.width, 0);
          expect(auraBox.height).toBeCloseTo(hostBox.height, 0);
          expect(auraBox.x + auraBox.width - hostBox.x - hostBox.width).toBeCloseTo(22 * (index + 1) * paintedScale, 0);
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
      const tapAngle = tapRotation === "mtga" ? 17 : 90;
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
      await expect(land).toHaveAttribute("data-tap-angle", tapRotation === "mtga" ? "17" : "90");
      await rows.evaluate((element) => { element.scrollTop = 0; });
      await expect.poll(() => land.evaluate((element) => {
        const transform = new DOMMatrixReadOnly(getComputedStyle(element).transform);
        return Math.atan2(transform.b, transform.a) * 180 / Math.PI;
      })).toBeCloseTo(tapRotation === "mtga" ? 17 : 90, 1);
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
      // UI and WASM, not injected DOM geometry. Compact tapping uses 12°.
      await page.setViewportSize({ width: 844, height: 330 });
      await loadBoard(page, { seats: 2, scene: "tapped", display, tapRotation, withBattle: true, auraCount: settledAuraCount });
      await expect(land).toHaveAttribute("data-tap-angle", "12");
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

for (const { width, height, touch, logPanelLastChoice, panelSize } of [
  { width: 1920, height: 1080, touch: false, logPanelLastChoice: "closed", panelSize: [270, 88.5] },
  { width: 1180, height: 820, touch: true, logPanelLastChoice: "closed", panelSize: [270, 62] },
  { width: 1180, height: 820, touch: true, logPanelLastChoice: "open", panelSize: [200, 54] },
] as const) {
  test.describe(`${width}x${height} ${touch ? "touch" : "desktop"}, log ${logPanelLastChoice}`, () => {
    test.use({ viewport: { width, height }, hasTouch: touch, isMobile: touch });
    for (const count of [1, 2] as const) {
      test(`${count} secondary actions keep the approved panel size`, async ({ page }) => {
        await loadBoard(page, { layout: "split", scene: count === 1 ? "tapped" : "stack-creature", logPanelLastChoice });
        const panel = page.locator("[data-action-button-panel]");
        const lane = panel.locator(".corner-action-secondary");
        await expect(lane.getByRole("button")).toHaveCount(count);
        const { width, height } = (await panel.boundingBox())!;
        expect([width, height]).toEqual(panelSize);
        expect((await lane.boundingBox())!.height).toBe(touch ? 44 : count === 1 ? 28 : 32);
      });
    }

    for (const licidCount of [1, 2, 3] as const) {
      test(`${licidCount + 2} secondary actions grow upward by one row per offer`, async ({ page, context }) => {
        const board = { layout: "split", scene: "stack-creature", logPanelLastChoice } as const;
        const measure = async (boardPage: Page, count?: typeof licidCount) => {
          await loadBoard(boardPage, { ...board, licidCount: count });
          const log = boardPage.getByRole("region", { name: "Game log panel", exact: true });
          if (logPanelLastChoice === "open") await expect(log).toBeVisible();
          else await expect(log).toBeHidden();
          await expect(boardPage.locator("[data-stack-entry]")).toHaveCount(1);
          const panel = boardPage.locator("[data-action-button-panel]");
          await expect(panel.getByRole("button")).toHaveCount((count ?? 0) + 3);
          await expect(panel.getByRole("button", { name: /^End .* Licid's effect/ })).toHaveCount(count ?? 0);
          return panel.evaluate((element, touch) => {
            const bounds = element.getBoundingClientRect();
            const rect = (button: Element) => button.getBoundingClientRect().toJSON() as DOMRect;
            const actions = Array.from(element.querySelectorAll("button"), (button) => {
              const box = rect(button);
              const label = button.querySelector(".corner-action-offer-text") ?? button;
              // Check the centre and the inside of each edge without focusing or scrolling.
              const x = box.left + box.width / 2;
              const y = box.top + box.height / 2;
              return {
                box,
                checks: {
                  inView: box.left >= Math.max(0, bounds.left) && box.right <= Math.min(innerWidth, bounds.right)
                    && box.top >= Math.max(0, bounds.top) && box.bottom <= Math.min(innerHeight, bounds.bottom),
                  hit: [[x, y], [box.left + 2, y], [box.right - 2, y], [x, box.top + 2], [x, box.bottom - 2]]
                    .every(([left, top]) => button.contains(document.elementFromPoint(left, top))),
                  targetFits: !touch || (box.width >= 44 && box.height >= 44),
                  labelFits: label.scrollWidth <= label.clientWidth,
                },
              };
            });
            const handClear = Array.from(document.querySelectorAll('[data-flex-zone="playerHandRow"] [data-object-id]'))
              .every((card) => {
                const box = card.getBoundingClientRect();
                return box.right <= bounds.left || box.left >= bounds.right
                  || box.bottom <= bounds.top || box.top >= bounds.bottom;
              });
            return { panel: rect(element), actions, handClear };
          }, touch);
        };

        const basePage = await context.newPage();
        const base = await measure(basePage);
        await basePage.close();
        const grown = await measure(page, licidCount);
        const baseBoxes = base.actions.map(({ box }) => box);
        const boxes = grown.actions.map(({ box }) => box);
        const firstNormal = baseBoxes[0];
        const primary = boxes.at(-1)!;
        expect([base.panel.width, base.panel.height]).toEqual(panelSize);
        expect(grown.panel.width).toBe(base.panel.width);
        expect(primary.bottom).toBe(baseBoxes.at(-1)!.bottom);
        expect(grown.handClear, "the panel clears the hand").toBe(true);
        for (const [index, { checks }] of grown.actions.entries()) {
          expect.soft(checks, `action ${index + 1}`).toEqual({
            inView: true, hit: true, targetFits: true, labelFits: true,
          });
        }

        // Keep both pass controls and the primary in exactly the same slots.
        expect(boxes.slice(licidCount)).toEqual(baseBoxes);
        const rowHeight = boxes[0].height;
        const pitch = (grown.panel.height - base.panel.height) / licidCount;
        expect(rowHeight).toBe(firstNormal.height);
        expect(pitch - rowHeight).toBeGreaterThanOrEqual(3);
        expect(pitch - rowHeight).toBeLessThanOrEqual(6);
        for (const [index, offer] of boxes.slice(0, licidCount).entries()) {
          const next = boxes[index + 1];
          expect(offer.left).toBe(Math.min(firstNormal.left, primary.left));
          expect(offer.right).toBe(Math.max(baseBoxes[1].right, primary.right));
          expect(offer.height).toBe(rowHeight);
          expect(next.top - offer.top).toBe(pitch);
        }
      });
    }
  });
}

for (const { width, height, touch, panelSize } of [
  { width: 1280, height: 480, touch: false, panelSize: [240, 38] },
  { width: 1180, height: 820, touch: true, panelSize: [270, 62] },
  { width: 900, height: 740, touch: false, panelSize: [270, 44] },
  { width: 1024, height: 768, touch: false, panelSize: [200, 54] },
  { width: 1920, height: 1080, touch: false, panelSize: [270, 88.5] },
  { width: 820, height: 1180, touch: true, panelSize: [152, 54] },
] as const) {
  test.describe(`${width}x${height}${touch ? " touch" : ""}`, () => {
    test.use({ viewport: { width, height }, hasTouch: touch, isMobile: touch });
    test("Pass turn and a payable Licid fit the empty-stack panel", async ({ page }) => {
      await loadBoard(page, { layout: "split", scene: "tapped", licidCount: 1, logPanelLastChoice: "closed" });
      await expect(page.locator("[data-stack-entry]")).toHaveCount(0);
      const panel = page.locator("[data-action-button-panel]");
      const lane = panel.locator(".corner-action-secondary");
      await expect(lane.getByRole("button")).toHaveCount(2);
      await expect(lane.getByRole("button", { name: "Pass turn", exact: true })).toBeEnabled();
      const offer = lane.getByRole("button", { name: /^End Calming Licid's effect/ });
      await expect(offer).toBeEnabled();
      const { width, height } = (await panel.boundingBox())!;
      expect([width, height]).toEqual(panelSize);
      const { inside, hit } = await offer.evaluate((button) => {
        const box = button.getBoundingClientRect();
        const label = button.querySelector(":scope > span")!;
        const text = label.getBoundingClientRect();
        return {
          inside: text.top >= box.top && text.bottom <= box.bottom && text.left >= box.left && text.right <= box.right
            && label.scrollWidth <= label.clientWidth && label.scrollHeight <= label.clientHeight,
          hit: button.contains(document.elementFromPoint(box.left + box.width / 2, box.top + box.height / 2)),
        };
      });
      expect(inside, "the offer label and mana glyph stay inside the button").toBe(true);
      expect(hit, "the offer takes the pointer at its centre").toBe(true);
      await expect(offer).toHaveAttribute("title", /^End Calming Licid's effect/);
    });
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
// for that font: the panel and every control keep the size they had.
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
  // The full two-row panel on this board: 32px secondaries over a 42px primary.
  expect(before.panel).toBeCloseTo(88.5, 0);
  expect(before.controls).toEqual([32, 32, 42]);
  await page.addStyleTag({ content: "[data-action-button-panel] button { letter-spacing: 0.12em; }" });
  expect(await measure()).toEqual(before);
});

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
      const bounds = (await panel.boundingBox())!;
      // This must remain the 200px rail, not a wider panel or another row.
      expect(bounds.width).toBeCloseTo(200, 0);
      const expectSeparated = (boxes: { x: number; width: number }[]) => {
        const ordered = [...boxes].sort((a, b) => a.x - b.x);
        for (const [index, box] of ordered.entries()) {
          const next = ordered[index + 1];
          if (next) expect(box.x + box.width).toBeLessThanOrEqual(next.x + 0.6);
        }
      };
      const boxes = await controls.evaluateAll((buttons) => buttons.map((button) => {
        const { x, y, width, height } = button.getBoundingClientRect();
        return { x, y, width, height };
      }));
      expectSeparated(boxes);
      for (const box of boxes) {
        expect(box.x).toBeGreaterThanOrEqual(bounds.x - 0.6);
        expect(box.x + box.width).toBeLessThanOrEqual(bounds.x + bounds.width + 0.6);
        expect(box.y).toBeGreaterThanOrEqual(bounds.y - 0.6);
        expect(box.y + box.height).toBeLessThanOrEqual(bounds.y + bounds.height + 0.6);
        expect(box.height).toBe(48);
        expect(box.y).toBeCloseTo(boxes[0].y, 1);
      }
      if (scene === "attackers") {
        await panel.getByRole("button", { name: "Attack with All", exact: true }).click();
        await expect(panel.getByRole("button", { name: "Clear Attackers", exact: true })).toBeVisible();
        // The selected-attacker set must fit as well, not just the empty one.
        for (const box of await controls.all()) {
          const selected = (await box.boundingBox())!;
          expect(selected.x).toBeGreaterThanOrEqual(bounds.x - 0.6);
          expect(selected.x + selected.width).toBeLessThanOrEqual(bounds.x + bounds.width + 0.6);
          expect(selected.height).toBe(48);
        }
        expectSeparated(await controls.evaluateAll((buttons) => buttons.map((button) => {
          const { x, width } = button.getBoundingClientRect();
          return { x, width };
        })));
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

  // Park the rail so the hint, when it is due, would start 4 px below the
  // untapped Bears: clear of them as they stand, inside their tapped picture.
  const untapped = (await bears.boundingBox())!;
  const untappedBottom = untapped.y + untapped.height;
  const railBox = (await rail.boundingBox())!;
  await openCustomizeLayout(page);
  await dragRail(page, untappedBottom + 4 + footprint.height - railBox.y);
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
  await expect(bears).toHaveAttribute("data-tap-angle", "17");
  await expect.poll(() => bears.evaluate((element) => {
    const { a, b } = new DOMMatrixReadOnly(getComputedStyle(element).transform);
    return Math.atan2(b, a) * 180 / Math.PI;
  })).toBeCloseTo(17, 0);
  // Settled and a while longer.
  await railHintCountsOverFrames(page, 30);
  const frames = await stopHintFrames(page);
  expect(frames.length).toBeGreaterThan(30);
  // No painted frame shows the hint over the turning Bears, and once they rest
  // tapped (reaching into its band) it stays yielded.
  expect(frames.filter((frame) => frame.overlap), "frames with the hint over the Bears").toEqual([]);
  expect(new Set(frames.slice(-30).map((frame) => frame.drawn)), "yielded over the tapped Bears").toEqual(new Set([false]));
  // Premise: the tapped Bears do reach 4 px or more into the band.
  const tapped = (await bears.boundingBox())!;
  expect(tapped.y + tapped.height).toBeGreaterThan(band.top + 4);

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
  const lowest = wide.rowsBottom - wide.top + 8;
  const highest = Math.min(tall.rowsBottom - tall.top, wide.rowsBottom - wide.top - wide.height + tall.height) - 8;
  expect(highest - lowest, "premise: a park position meets all three").toBeGreaterThan(16);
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

async function expectArrowAtVisibleTarget(arrow: Locator, target: Locator) {
  await expect(arrow).toBeVisible();
  await expect.poll(async () => {
    const expected = await targetGeometry(target);
    const endpoint = await arrow.evaluate((element) => {
      if (!(element instanceof SVGPathElement)) throw new Error("Not an SVG arrow");
      const point = element.getPointAtLength(element.getTotalLength());
      return { x: point.x, y: point.y };
    });
    return Math.hypot(endpoint.x - expected.x, endpoint.y - expected.y);
  }).toBeLessThan(0.75);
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
  const arrow = page.locator('path[marker-end*="stack-arrow-"]');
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
  const arrows = page.locator('path[marker-end="url(#attack-arrow-head)"]');
  await expect(arrows).toHaveCount(2); // Black underlay and red committed-attack path.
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
  )).toBeLessThan(1);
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
    await page.keyboard.press("End");
    await expect.poll(() => rows.evaluate((element) =>
      Math.abs(element.scrollHeight - element.clientHeight - element.scrollTop),
    )).toBeLessThan(1);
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
    )).toBeLessThan(1);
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
      const middle = area.locator('[data-debug-label="Middle Row"]').locator("../..");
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
        await expect.poll(async () => (await land.boundingBox())?.width ?? 0).toBeGreaterThan(previousLandWidth * 1.2);
        await expect.poll(async () => (await support.boundingBox())?.width ?? 0).toBeGreaterThan(previousSupportWidth * 1.2);
        const landBox = (await land.boundingBox())!;
        const supportBox = (await support.boundingBox())!;
        const rowBox = (await middle.boundingBox())!;
        // This fixture must be unconstrained: neither face is clipped/scrolled.
        expect(Math.min(landBox.y, supportBox.y)).toBeGreaterThanOrEqual(rowBox.y - 0.6);
        expect(Math.max(landBox.y + landBox.height, supportBox.y + supportBox.height)).toBeLessThanOrEqual(rowBox.y + rowBox.height + 0.6);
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

// An engine offer ("End Calming Licid's effect", "Companion to Hand") shares the
// compact row with Pass turn. Its label must stay readable and inside its button
// without changing the panel, the primary button or the row's two-button width.
// The sizes below are what the rail painted before the offer label was reworked. A portrait
// tablet has no docked log, so its panel is the same with the log open or closed.
const offerRowSizes = [
  { name: "1024x768t", log: "closed", panel: [200, 54], primary: [78.61, 44], secondaryHeight: 44, pairWidth: 99.39 },
  { name: "1024x768t", log: "open", panel: [200, 54], primary: [78.61, 44], secondaryHeight: 44, pairWidth: 99.39 },
  { name: "1180x820t", log: "closed", panel: [270, 62], primary: [105.53, 44], secondaryHeight: 44, pairWidth: 142.47 },
  { name: "1180x820t", log: "open", panel: [200, 54], primary: [78.61, 44], secondaryHeight: 44, pairWidth: 99.39 },
  { name: "1280x480", log: "closed", panel: [240, 38], primary: [94, 28], secondaryHeight: 28, pairWidth: 124 },
  { name: "1280x480", log: "open", panel: [200, 58], primary: [78.61, 48], secondaryHeight: 48, pairWidth: 99.39 },
  { name: "1366x768", log: "closed", panel: [270, 54], primary: [105.53, 36], secondaryHeight: 36, pairWidth: 142.47 },
  { name: "1366x768", log: "open", panel: [200, 54], primary: [78.61, 44], secondaryHeight: 44, pairWidth: 99.39 },
  { name: "768x1024t", log: "closed", panel: [152, 54], primary: [46, 44], secondaryHeight: 44, pairWidth: 88 },
  { name: "820x1180t", log: "closed", panel: [152, 54], primary: [46, 44], secondaryHeight: 44, pairWidth: 88 },
  { name: "900x740t", log: "closed", panel: [270, 62], primary: [105.53, 44], secondaryHeight: 44, pairWidth: 142.47 },
] as const;

/** The label's painted text, from where each character sits against the clip the button gives it. */
async function paintedLabel(button: Locator) {
  return button.evaluate((el) => {
    const box = el.getBoundingClientRect();
    const labels = Array.from(el.querySelectorAll<HTMLElement>(".corner-action-offer-text")).filter((label) => {
      const style = getComputedStyle(label);
      return style.display !== "none" && style.clipPath === "none" && label.getBoundingClientRect().width > 2;
    });
    const label = labels[0];
    const rect = label.getBoundingClientRect();
    const node = document.createTreeWalker(label, NodeFilter.SHOW_TEXT).nextNode() as Text;
    const left = Math.max(rect.left, box.left), right = Math.min(rect.right, box.right);
    const top = Math.max(rect.top, box.top), bottom = Math.min(rect.bottom, box.bottom);
    const range = document.createRange();
    let painted = 0;
    for (let index = 0; index < node.length; index++) {
      range.setStart(node, index);
      range.setEnd(node, index + 1);
      const char = range.getClientRects()[0];
      if (!char || char.width === 0) { painted++; continue; }
      const x = (char.left + char.right) / 2, y = (char.top + char.bottom) / 2;
      if (x >= left && x <= right && y >= top && y <= bottom) painted++;
    }
    // A cut line ends in an ellipsis, which stands where the last painted character was.
    const painted_ = painted < node.length ? Math.max(painted - 1, 0) : painted;
    const glyphs = Array.from(el.querySelectorAll(".corner-action-offer-label svg, .corner-action-offer-label img"));
    const inside = (r: DOMRect) => r.left >= box.left - 0.5 && r.right <= box.right + 0.5 && r.top >= box.top - 0.5 && r.bottom <= box.bottom + 0.5;
    return {
      text: node.data, painted: painted_,
      labelInside: inside(rect), glyphsInside: glyphs.every((glyph) => inside(glyph.getBoundingClientRect())),
      glyphCount: glyphs.length,
      buttonClips: el.scrollWidth > el.clientWidth || el.scrollHeight > el.clientHeight,
    };
  });
}

for (const size of offerRowSizes) {
  const [width, height] = size.name.replace("t", "").split("x").map(Number);
  const touch = size.name.endsWith("t");
  test.describe(`${size.name}, log ${size.log}: a compact offer label stays readable`, () => {
    test.use({ viewport: { width, height }, hasTouch: touch, isMobile: touch });
    for (const kind of ["licid", "companion", "companion in German"] as const) {
      test(`${kind}: label, row and panel sizes`, async ({ page }) => {
        await loadBoard(page, {
          layout: "split", scene: "tapped", logPanelLastChoice: size.log,
          ...(kind === "licid" ? { licidCount: 1 as const } : { companion: true }),
          language: kind === "companion in German" ? "de" : "en",
        });
        const panel = page.locator("[data-action-button-panel]");
        const lane = panel.locator(".corner-action-secondary");
        await expect(lane.getByRole("button")).toHaveCount(2);
        if (kind !== "companion in German") {
          const log = page.getByRole("region", { name: "Game log panel", exact: true });
          if (size.log === "open") await expect(log).toBeVisible();
          else await expect(log).toBeHidden();
        }
        const pass = lane.getByRole("button").first();
        const offer = lane.getByRole("button").last();
        const primary = panel.locator(".corner-action-primary");
        const panelBox = (await panel.boundingBox())!;
        expect([panelBox.width, panelBox.height], "panel size is the approved one").toEqual(size.panel);
        const primaryBox = (await primary.boundingBox())!;
        expect(primaryBox.width).toBeCloseTo(size.primary[0], 1);
        expect(primaryBox.height).toBe(size.primary[1]);
        const passBox = (await pass.boundingBox())!;
        const offerBox = (await offer.boundingBox())!;
        expect(passBox.height).toBe(size.secondaryHeight);
        expect(offerBox.height).toBe(size.secondaryHeight);
        expect(passBox.width + offerBox.width, "the two buttons still fill the same row").toBeCloseTo(size.pairWidth, 1);
        expect(passBox.width, "Pass turn keeps a 44px target").toBeGreaterThanOrEqual(44);
        expect(offerBox.width, "the offer is at least as wide as Pass turn").toBeGreaterThanOrEqual(passBox.width - 0.1);

        const label = await paintedLabel(offer);
        expect(label.labelInside, "the label stays inside the button").toBe(true);
        expect(label.glyphsInside, "the cost glyphs stay inside the button").toBe(true);
        expect(label.buttonClips, "nothing overflows the button").toBe(false);
        expect(label.painted, `"${label.text}" shows at least eight characters`).toBeGreaterThanOrEqual(8);
        if (kind === "licid") {
          // The source name, whole, and its cost: not "End Cal…".
          expect(label.text).toBe("Calming Licid");
          expect(label.painted).toBe(label.text.length);
          expect(label.glyphCount).toBeGreaterThan(0);
          await expect(offer).toHaveAccessibleName(/^End Calming Licid's effect/);
          await expect(offer).toHaveAttribute("title", /^End Calming Licid's effect/);
        } else {
          expect(label.text).toBe(kind === "companion" ? "Companion to Hand" : "Gefährte auf die Hand");
          await expect(offer).toHaveAttribute("title", label.text);
        }
        if (kind !== "companion in German") {
          const passFit = await pass.evaluate((el) => ({ clips: el.scrollWidth > el.clientWidth || el.scrollHeight > el.clientHeight }));
          expect(passFit.clips, "Pass turn fits its button").toBe(false);
          expect((await pass.innerText()).replace(/\s+/g, " ")).toMatch(/^Pass turn/);
        }
      });
    }
  });
}

test.describe("1920x1080: the full rail keeps the whole offer label and an equal split", () => {
  test.use({ viewport: { width: 1920, height: 1080 } });
  for (const kind of ["licid", "companion"] as const) {
    test(kind, async ({ page }) => {
      await loadBoard(page, {
        layout: "split", scene: "tapped", logPanelLastChoice: "closed",
        ...(kind === "licid" ? { licidCount: 1 as const } : { companion: true }),
      });
      const panel = page.locator("[data-action-button-panel]");
      const lane = panel.locator(".corner-action-secondary");
      const pass = lane.getByRole("button").first();
      const offer = lane.getByRole("button").last();
      const panelBox = (await panel.boundingBox())!;
      expect([panelBox.width, panelBox.height]).toEqual([270, 88.5]);
      const [passBox, offerBox] = [(await pass.boundingBox())!, (await offer.boundingBox())!];
      expect(offerBox.width).toBeCloseTo(passBox.width, 1);
      expect([passBox.height, offerBox.height]).toEqual([32, 32]);
      const label = await paintedLabel(offer);
      expect(label.text).toBe(kind === "licid" ? "End Calming Licid's effect —" : "Companion to Hand");
      expect(label.painted).toBe(label.text.length);
      expect(label.buttonClips).toBe(false);
    });
  }
});

// The attack target picker is a full-screen dialog. It is portaled to the body: left inside the
// rail's layout-contained box it would fill the rail, not the screen.
test.describe("1920x1080: the attack target picker", () => {
  test.use({ viewport: { width: 1920, height: 1080 } });
  test("fills the screen, outside the corner rail", async ({ page }) => {
    await loadBoard(page, { seats: 4, scene: "attackers", layout: "split", logPanelLastChoice: "closed", attackTargets: true });
    const panel = page.locator("[data-action-button-panel]");
    await panel.getByRole("button", { name: "Attack with All", exact: true }).click();
    const confirm = panel.getByRole("button", { name: /^Confirm Attackers/ });
    await expect(confirm).toBeVisible();
    // A click this soon after Attack with All is read as the same tap.
    await page.waitForTimeout(500);
    await confirm.click();
    const dialog = page.getByRole("dialog");
    await expect(dialog).toBeVisible();
    await expect(dialog).toContainText("Choose Attack Target");
    const { backdrop, card, inRail, parentIsBody } = await dialog.evaluate((el) => {
      const backdrop = el.parentElement!.getBoundingClientRect();
      const card = el.getBoundingClientRect();
      return {
        backdrop: [backdrop.x, backdrop.y, backdrop.width, backdrop.height],
        card: [card.x, card.y, card.width, card.height],
        inRail: Boolean(el.closest("[data-mobile-action-right]")),
        parentIsBody: el.parentElement!.parentElement === document.body,
      };
    });
    expect(inRail, "the picker is not inside the corner rail").toBe(false);
    expect(parentIsBody, "the picker's backdrop hangs off the body").toBe(true);
    expect(backdrop, "the backdrop covers the viewport").toEqual([0, 0, 1920, 1080]);
    // The dialog card is centred in the screen, not in the rail.
    expect(card[0] + card[2] / 2).toBeCloseTo(960, 0);
    expect(card[1] + card[3] / 2).toBeCloseTo(540, 0);
    expect(card[2]).toBeGreaterThan(300);
  });
});
