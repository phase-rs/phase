// The page callbacks below run in the browser; the Node project this spec is
// type-checked in has no DOM types of its own.
/// <reference lib="dom" />
import { readFileSync } from "node:fs";
import { expect, test, type Locator, type Page } from "@playwright/test";

import { PERMANENT_SPRING, springPeakMultiplier } from "../src/components/board/permanentSpring.ts";

// Tapped (tilted) permanents must stay inside their own row: no painted overlap with a neighbour, nothing outside the window, and every
// land of a seat on one line (tapped or not). The stated exceptions wrap: two lines at phone-portrait widths, and the crowded split views listed at crowdedSplitLandLines, where a pane is too narrow for the lands side by side. Before the fix a row reserved nothing for the tilt: a 17-degree card paints about a tenth of
// its width past its layout slot, past the 8px gap, into the next card and past the window's left edge (the viewer's own first land).
//
// State: the shipped Load Game State UI and the real WASM adapter; native defaults come from the serialized adapter contracts. Names,
// costs, types, stats and Oracle text are the printed ones; only the typed ability arrays are dropped (this spec asserts layout).
function readContract(name: string): Record<string, unknown> {
  const value: unknown = JSON.parse(readFileSync(new URL(`../../fixtures/adapter-contract/${name}`, import.meta.url), "utf8"));
  if (!value || typeof value !== "object" || Array.isArray(value)) throw new Error(`${name} is not an object`);
  return Object.fromEntries(Object.entries(value));
}
const envelope = readContract("state_update.json");
const nativeDefaults = (() => {
  const data = envelope.data;
  if (!data || typeof data !== "object" || !("state" in data) || !data.state || typeof data.state !== "object") {
    throw new Error("StateUpdate contract fixture has no state");
  }
  return Object.fromEntries(Object.entries(data.state));
})();
const nativeObjectDefaults = readContract("game_object.json");
const nativePlayerDefaults = (() => {
  const players = nativeDefaults.players;
  const first: unknown = Array.isArray(players) ? players[0] : undefined;
  if (!first || typeof first !== "object") throw new Error("StateUpdate contract fixture has no players");
  return Object.fromEntries(Object.entries(first));
})();

const noAbilities = { abilities: [], triggers: [], static_abilities: [], replacements: [], keywords: [] };
const vileBileTrigger = {
  mode: "Touched",
  execute: {
    kind: "Spell",
    effect: { type: "LoseLife", amount: { type: "Fixed", value: 2 }, target: { type: "TriggeringPlayer" } },
    cost: null, sub_ability: null, duration: null, description: null, target_prompt: null, condition: null,
    optional_targeting: false, optional: false, forward_result: false,
  },
  valid_card: { type: "SelfRef" }, origin: null, destination: null, trigger_zones: ["Battlefield"],
  phase: null, optional: false, damage_kind: "Any", secondary: false, valid_target: { type: "Player" },
  valid_source: null, description: "Touch", constraint: null, condition: null, batched: false,
};
const land = (name: string, subtypes: string[], supertypes: string[], oracle_text: string | null) => ({
  name, mana_cost: { type: "NoCost" }, card_type: { supertypes, core_types: ["Land"], subtypes },
  power: null, toughness: null, loyalty: null, defense: null, oracle_text, ...noAbilities,
});
const creature = (name: string, generic: number, shards: string[], subtypes: string[], power: number, toughness: number, oracle_text: string | null, supertypes: string[] = []) => ({
  name, mana_cost: { type: "Cost", generic, shards }, card_type: { supertypes, core_types: ["Creature"], subtypes },
  power: { type: "Fixed", value: power }, toughness: { type: "Fixed", value: toughness }, loyalty: null, defense: null, oracle_text, ...noAbilities,
});
const battle = (name: string, shard: string, oracle_text: string) => ({
  name, mana_cost: { type: "Cost", generic: 3, shards: [shard] }, card_type: { supertypes: [], core_types: ["Battle"], subtypes: ["Siege"] },
  power: null, toughness: null, loyalty: null, defense: null, oracle_text, ...noAbilities,
});
const database = {
  island: land("Island", ["Island"], ["Basic"], "({T}: Add {U}.)"),
  swamp: land("Swamp", ["Swamp"], ["Basic"], "({T}: Add {B}.)"),
  "restless reef": land("Restless Reef", [], [],
    "This land enters tapped.\n{T}: Add {U} or {B}.\n{2}{U}{B}: Until end of turn, this land becomes a 4/4 blue and black Shark creature with deathtouch. It's still a land.\nWhenever this land attacks, target player mills four cards."),
  "grizzly bears": creature("Grizzly Bears", 1, ["Green"], ["Bear"], 2, 2, null),
  "llanowar elves": creature("Llanowar Elves", 0, ["Green"], ["Elf", "Druid"], 1, 1, "{T}: Add {G}."),
  "serra angel": creature("Serra Angel", 3, ["White", "White"], ["Angel"], 4, 4, "Flying, vigilance"),
  "savannah lions": creature("Savannah Lions", 0, ["White"], ["Cat"], 2, 1, null),
  "mother of runes": creature("Mother of Runes", 0, ["White"], ["Human", "Cleric"], 1, 1,
    "{T}: Target creature you control gains protection from the color of your choice until end of turn."),
  "elvish mystic": creature("Elvish Mystic", 0, ["Green"], ["Elf", "Druid"], 1, 1, "{T}: Add {G}."),
  "wall of omens": creature("Wall of Omens", 1, ["White"], ["Wall"], 0, 4, "Defender\nWhen this creature enters, draw a card."),
  "birds of paradise": creature("Birds of Paradise", 0, ["Green"], ["Bird"], 0, 1, "Flying\n{T}: Add one mana of any color."),
  "goblin guide": creature("Goblin Guide", 0, ["Red"], ["Goblin", "Scout"], 2, 2,
    "Haste\nWhenever this creature attacks, defending player reveals the top card of their library. If it's a land card, that player puts it into their hand."),
  "dark confidant": creature("Dark Confidant", 1, ["Black"], ["Human", "Wizard"], 2, 1,
    "At the beginning of your upkeep, reveal the top card of your library and put that card into your hand. You lose life equal to its mana value."),
  "stoneforge mystic": creature("Stoneforge Mystic", 1, ["White"], ["Kor", "Artificer"], 1, 2,
    "When this creature enters, you may search your library for an Equipment card, reveal it, put it into your hand, then shuffle.\n{1}{W}, {T}: You may put an Equipment card from your hand onto the battlefield."),
  "noble hierarch": creature("Noble Hierarch", 0, ["Green"], ["Human", "Druid"], 0, 1, "Exalted\n{T}: Add {G}, {W}, or {U}."),
  "wall of blossoms": creature("Wall of Blossoms", 1, ["Green"], ["Plant", "Wall"], 0, 4, "Defender\nWhen this creature enters, draw a card."),
  "yargle": creature("Yargle, Glutton of Urborg", 4, ["Black"], ["Frog", "Spirit"], 9, 3, null, ["Legendary"]),
  "sol ring": {
    name: "Sol Ring", mana_cost: { type: "Cost", generic: 1, shards: [] },
    card_type: { supertypes: [], core_types: ["Artifact"], subtypes: [] },
    power: null, toughness: null, loyalty: null, defense: null, oracle_text: "{T}: Add {C}{C}.", ...noAbilities,
  },
  "glass casket": {
    name: "Glass Casket", mana_cost: { type: "Cost", generic: 1, shards: ["White"] },
    card_type: { supertypes: [], core_types: ["Artifact"], subtypes: [] },
    power: null, toughness: null, loyalty: null, defense: null,
    oracle_text: "When this artifact enters, exile target creature an opponent controls with mana value 3 or less until this artifact leaves the battlefield.",
    ...noAbilities,
  },
  bonesplitter: {
    name: "Bonesplitter", mana_cost: { type: "Cost", generic: 1, shards: [] },
    card_type: { supertypes: [], core_types: ["Artifact"], subtypes: ["Equipment"] },
    power: null, toughness: null, loyalty: null, defense: null, oracle_text: "Equipped creature gets +2/+0.\nEquip {1}", ...noAbilities,
  },
  "short sword": {
    name: "Short Sword", mana_cost: { type: "Cost", generic: 1, shards: [] },
    card_type: { supertypes: [], core_types: ["Artifact"], subtypes: ["Equipment"] },
    power: null, toughness: null, loyalty: null, defense: null, oracle_text: "Equipped creature gets +1/+1.\nEquip {1}", ...noAbilities,
  },
  "isamaru": creature("Isamaru, Hound of Konda", 0, ["White"], ["Dog"], 2, 2, null, ["Legendary"]),
  "invasion of kamigawa": battle("Invasion of Kamigawa", "Blue",
    "(As a Siege enters, choose an opponent to protect it. You and others can attack it. When it's defeated, exile it, then cast it transformed.)\nWhen this Siege enters, tap target artifact or creature an opponent controls and put a stun counter on it. (If a permanent with a stun counter would become untapped, remove one from it instead.)"),
  "invasion of zendikar": battle("Invasion of Zendikar", "Green",
    "(As a Siege enters, choose an opponent to protect it. You and others can attack it. When it's defeated, exile it, then cast it transformed.)\nWhen this Siege enters, search your library for up to two basic land cards, put them onto the battlefield tapped, then shuffle."),
  pacifism: {
    name: "Pacifism", mana_cost: { type: "Cost", generic: 1, shards: ["White"] },
    card_type: { supertypes: [], core_types: ["Enchantment"], subtypes: ["Aura"] },
    power: null, toughness: null, loyalty: null, defense: null,
    oracle_text: "Enchant creature\nEnchanted creature can't attack or block.", ...noAbilities,
  },
  "vile bile": {
    ...creature("Vile Bile", 1, ["Black"], ["Ooze"], 2, 2,
      "Whenever a player's skin or fingernail touches this creature, that player loses 2 life."),
    triggers: [vileBileTrigger],
  },
};
type Key = keyof typeof database;

type Layout = "focused" | "split";
type Setup = {
  seats: number; layout: Layout; display: "art_crop" | "full_card"; tapRotation: "mtga" | "classic";
  /** Creatures per seat (every second one tapped, a Thopter token among them). */
  creatures: number; /** Extra rows of trouble: a tapped melded card, a tapped identical-card group (staggered, or expanded by its control), two-headed giant, spells on the stack. */ extras?: { meld?: boolean; group?: "staggered" | "expanded"; /** Copies in that group (3). */ copies?: number; /** Cards have images. */ art?: boolean; twoHG?: boolean; stack?: boolean; commander?: boolean; battles?: number; /** Lands per seat beyond the three, each with its own counters so none pile up. */ moreLands?: number; /** Artifacts per seat beyond Sol Ring, likewise distinct. */ moreArtifacts?: number }; /** "alternate" (default): every second creature and the lands but one tapped; "none"/"all" for the reflow check. */ tapped?: "alternate" | "none" | "all"; /** Indices of the creatures (and only those; no land) that are tapped, instead of the mode. */ tappedCreatures?: number[]; /** Equipment attached to each seat's first creature. */ equipment?: number; /** Pacifism Auras attached to each seat's second creature. */ auras?: number; /** One Grizzly Bears exiled by seat 0's Glass Casket, so its exile ghost shows. */ exileGhost?: boolean; cardSize?: "small" | "medium" | "large"; /** Real spring animation instead of reduced motion. */ motion?: boolean; log?: "open" | "closed";
  /** A seat whose first three creatures are attacking you (Serra Angel has vigilance, so it stays untapped). */ attackingSeat?: number;
  /** The viewer's declare-attackers step: a click on a creature picks it and plays its lunge. */ declare?: boolean;
  /** A card of the list to stand last on each seat; the list's last one takes its place, so no card appears twice and stacks. */ lastCreature?: Key;
  /** Seat 1 gets a group of five identical untapped touchable Vile Biles. */
  vileBiles?: boolean;
  /** Store the Un-card actions preference as opted in. */
  unCardActions?: boolean;
};

const creatureKeys: Key[] = ["serra angel", "grizzly bears", "llanowar elves", "savannah lions", "mother of runes", "birds of paradise", "elvish mystic", "wall of omens", "goblin guide", "dark confidant", "stoneforge mystic", "noble hierarch", "wall of blossoms"];
const landKeys: Key[] = ["island", "swamp", "restless reef"];
// CR 702.3b: a creature with defender cannot attack, so these stand in a row but are never attackers.
const DEFENDERS = new Set([database["wall of omens"].name, database["wall of blossoms"].name]);

function boardObject(key: Key, id: number, owner: number, overrides: Record<string, unknown> = {}) {
  const card = database[key];
  const power = "power" in card && card.power ? card.power.value : null;
  const toughness = "toughness" in card && card.toughness ? card.toughness.value : null;
  return {
    ...nativeObjectDefaults, id, card_id: id, owner, controller: owner, zone: "Battlefield",
    name: card.name, base_name: card.name, card_types: card.card_type, base_card_types: card.card_type,
    mana_cost: card.mana_cost, base_mana_cost: card.mana_cost, power, base_power: power, toughness, base_toughness: toughness,
    loyalty: null, base_loyalty: null, color: [], base_color: [], keywords: [], base_keywords: [], abilities: [], base_abilities: [],
    trigger_definitions: [], base_trigger_definitions: [], static_definitions: [], base_static_definitions: [],
    replacement_definitions: [], base_replacement_definitions: [], counters: {}, timestamp: 1, entered_battlefield_turn: 0, ...overrides,
  };
}

function boardState({ seats, creatures, tapped: mode = "alternate", tappedCreatures, equipment = 0, auras = 0, exileGhost = false, extras = {}, attackingSeat, declare = false, lastCreature, vileBiles = false }: Setup) {
  const isTapped = (alternate: boolean) => (tappedCreatures ? false : mode === "all" ? true : mode === "none" ? false : alternate);
  const objects: ReturnType<typeof boardObject>[] = [];
  const touchable: { object_id: number; incarnation: number }[] = [];
  let nextId = 100;
  for (let seat = 0; seat < seats; seat++) {
    // Distinct lands, the middle one untapped: identical permanents would form a staggered stack by design.
    landKeys.forEach((key, index) => objects.push(boardObject(key, nextId++, seat, { tapped: isTapped(index !== 1) })));
    objects.push(boardObject("sol ring", nextId++, seat));
    for (let index = 0; index < (extras.moreLands ?? 0); index++) objects.push(boardObject(landKeys[index % 2], nextId++, seat, { counters: { charge: index + 1 } }));
    for (let index = 0; index < (extras.moreArtifacts ?? 0); index++) objects.push(boardObject("sol ring", nextId++, seat, { counters: { charge: index + 1 } }));
    if (extras.meld) {
      // CR 701.42a: a melded permanent is one oversized object (1.4x), keyed on merge_kind.
      objects.push(boardObject("serra angel", nextId++, seat, { name: "Brisela, Voice of Nightmares", base_name: "Brisela, Voice of Nightmares", merge_kind: "Meld", merged_components: [], tapped: isTapped(true), power: 9, base_power: 9, toughness: 10, base_toughness: 10 }));
    }
    if (extras.group) {
      // Identical permanents group: a staggered pile (or an expanded row of cards, after the group control is used).
      for (let copy = 0; copy < (extras.copies ?? 3); copy++) objects.push(boardObject("savannah lions", nextId++, seat, { tapped: isTapped(true) }));
    }
    // CR 310: a Siege battle renders in the seat's "other" row. Damaged unequally (different defense counters), so none pile up.
    for (let index = 0; index < (extras.battles ?? 0); index++) {
      objects.push(boardObject(index % 2 === 0 ? "invasion of kamigawa" : "invasion of zendikar", nextId++, seat, { tapped: isTapped(index % 2 === 0), defense: index + 1, counters: { defense: index + 1 } }));
    }
    const creatureStart = objects.length;
    for (let index = 0; index < creatures; index++) {
      const tapped = tappedCreatures ? tappedCreatures.includes(index) : isTapped(index % 2 === 1);
      if (index === 2) {
        const thopterTypes = { supertypes: [], core_types: ["Artifact", "Creature"], subtypes: ["Thopter"] };
        objects.push(boardObject("grizzly bears", nextId++, seat, {
          name: "Thopter", base_name: "Thopter", is_token: true, tapped, power: 1, base_power: 1, toughness: 1, base_toughness: 1,
          card_types: thopterTypes, base_card_types: thopterTypes, keywords: ["Flying"], base_keywords: ["Flying"],
        }));
      } else {
        let key = creatureKeys[index % creatureKeys.length];
        if (lastCreature && index === creatures - 1) key = lastCreature;
        else if (lastCreature && key === lastCreature) key = creatureKeys[(creatures - 1) % creatureKeys.length];
        // Past the thirteen printed creatures each copy carries its own counter, so none groups with another.
        objects.push(boardObject(key, nextId++, seat, { tapped, ...(index >= creatureKeys.length ? { counters: { charge: index } } : {}) }));
      }
    }
    if (vileBiles && seat === 1) {
      const triggers = database["vile bile"].triggers;
      for (let copy = 0; copy < 5; copy++) {
        const object = boardObject("vile bile", nextId++, seat, {
          tapped: false, trigger_definitions: triggers, base_trigger_definitions: triggers,
          base_characteristics_initialized: true,
        });
        objects.push(object);
        touchable.push({ object_id: object.id, incarnation: 0 });
      }
    }
    if (auras > 0 && objects.length - creatureStart >= 2) {
      // Attached to each seat's second creature; the host lists it and it points back (both sides of the link).
      const host = objects[creatureStart + 1];
      const attached = Array.from({ length: auras }, () => boardObject("pacifism", nextId++, (seat + 1) % seats, { attached_to: { type: "Object", data: host.id } }));
      Object.assign(host, { attachments: attached.map((object) => object.id) });
      objects.push(...attached);
    }
    if (equipment > 0) {
      // CR 301.5: Equipment is an artifact permanent attached to a creature; the host lists it and it points back (both sides of the link).
      const host = objects.find((object) => object.owner === seat && object.name === "Serra Angel");
      if (host) {
        const attached = Array.from({ length: equipment }, (_, copy) => boardObject(copy % 2 === 0 ? "bonesplitter" : "short sword", nextId++, seat, { attached_to: { type: "Object", data: host.id } }));
        Object.assign(host, { attachments: attached.map((object) => object.id) });
        objects.push(...attached);
      }
    }
  }
  const attackers = attackingSeat === undefined ? [] : objects.filter((object) => object.controller === attackingSeat && object.card_types.core_types.includes("Creature")).slice(0, 3);
  for (const attacker of attackers) Object.assign(attacker, { tapped: attacker.name !== "Serra Angel" });
  // Isamaru as every seat's commander, in the command zone.
  const commanders = extras.commander ? Array.from({ length: seats }, (_, seat) => boardObject("isamaru", nextId++, seat, { zone: "Command", is_commander: true })) : [];
  const stackObjects = extras.stack ? [boardObject("serra angel", nextId++, 0, { zone: "Stack" }), boardObject("grizzly bears", nextId++, 0, { zone: "Stack" })] : [];
  const exileHost = exileGhost ? boardObject("glass casket", nextId++, 0) : undefined;
  if (exileHost) objects.push(exileHost);
  const exiledObjects = exileHost ? [boardObject("grizzly bears", nextId++, 1, { zone: "Exile" })] : [];
  const exiled = exiledObjects[0];
  const exileLinks = exileHost && exiled
    ? [{ exiled_id: exiled.id, source_id: exileHost.id, kind: { UntilSourceLeaves: { return_zone: "Battlefield" } } }]
    : [];
  const all = [...objects, ...exiledObjects, ...stackObjects, ...commanders];
  const formatConfig = extras.twoHG
    ? { ...nativeDefaults.format_config as Record<string, unknown>, format: "TwoHeadedGiant", team_based: true, min_players: 4, max_players: 4, starting_life: 30 }
    : nativeDefaults.format_config;
  return {
    ...nativeDefaults,
    format_config: formatConfig,
    rng_seed: 1, turn_number: 3, active_player: 0, phase: "PreCombatMain",
    players: Array.from({ length: seats }, (_, id) => ({ ...nativePlayerDefaults, id, library: [], hand: [], graveyard: [] })),
    seat_order: Array.from({ length: seats }, (_, id) => id),
    objects: Object.fromEntries(all.map((object) => [object.id, object])),
    battlefield: objects.map((object) => object.id),
    stack: stackObjects.map((object) => ({ id: object.id, source_id: object.id, controller: 0, kind: { type: "Spell", data: { card_id: object.id, actual_mana_spent: 4 } } })), exile: exiledObjects.map((object) => object.id), ...(exileLinks.length ? { exile_links: exileLinks } : {}), command_zone: commanders.map((object) => object.id), next_object_id: 5000,
    priority_player: 0, priority_passes: [],
    waiting_for: { type: "Priority", data: { player: 0 } },
    priority_passing_modes: { 0: "FullControl" },
    ...(touchable.length ? { un_actions: { enabled_players: [0, 1], touchable } } : {}),
    // CR 508.1f + CR 702.20b: Declaring attackers taps them unless they have vigilance.
    ...(attackers.length === 0 ? {} : {
      active_player: attackingSeat, phase: "DeclareBlockers",
      combat: {
        // These attackers target a player: seat 1 when seat 0 attacks, otherwise seat 0.
        attackers: attackers.map((attacker) => ({ object_id: attacker.id, defending_player: attackingSeat === 0 ? 1 : 0, attack_target: { type: "Player", data: attackingSeat === 0 ? 1 : 0 }, band_id: null })),
        blocker_assignments: {}, blocker_to_attacker: {}, blockers_declared_by: [], pending_blocker_declaration_events: [],
        damage_assignments: {}, first_strike_done: false, damage_step_index: null, pending_damage: [], regular_damage_done: false,
      },
    }),
    ...(declare ? {
      active_player: 0, phase: "DeclareAttackers",
      waiting_for: { type: "DeclareAttackers", data: {
        player: 0, valid_attacker_ids: objects.filter((object) => object.controller === 0 && object.card_types.core_types.includes("Creature") && !DEFENDERS.has(object.name)).map((object) => object.id),
        valid_attack_targets: [{ type: "Player", data: 1 }],
      } },
    } : {}),
  };
}

async function loadBoard(page: Page, setup: Setup, state = boardState(setup)) {
  if (!setup.motion) await page.emulateMedia({ reducedMotion: "reduce" });
  await page.route("**/card-data.json", (route) => route.fulfill({ json: database }));
  // With art, every card has an image (a blank one): a full card's face is drawn differently without.
  const imaged = setup.extras?.art ? Object.fromEntries(Object.entries(database).map(([key, { name }], index) => [key, {
    oracle_id: `00000000-0000-4000-8000-${String(index).padStart(12, "0")}`, name, mana_cost: "", cmc: 0, type_line: "", face_names: [key], colors: [], color_identity: [], keywords: [],
    faces: [{ normal: `https://cards.scryfall.io/normal/front/0/0/${index}.jpg` }],
  }])) : {};
  await page.route("**/scryfall-data.json", (route) => route.fulfill({ json: imaged }));
  if (setup.extras?.art) await page.route("https://cards.scryfall.io/**", (route) => route.fulfill({ contentType: "image/svg+xml", body: '<svg xmlns="http://www.w3.org/2000/svg" width="488" height="680"><rect width="488" height="680" fill="#345"/></svg>' }));
  await page.route("**/scryfall-sets.json", (route) => route.fulfill({ json: {} }));
  await page.route("https://api.scryfall.com/**", (route) => route.fulfill({ json: { object: "list", total_cards: 0, has_more: false, data: [] } }));
  await page.addInitScript(({ display, tapRotation, layout, cardSize, log, motion, unCardActions }) => {
    if (localStorage.getItem("phase-preferences") !== null) return;
    localStorage.setItem("phase-preferences", JSON.stringify({
      version: 42,
      state: {
        language: "en", cardSize, multiplayerBoardLayout: layout, multiplayerSplitLayoutNudgeDismissed: true,
        animationSpeedMultiplier: motion ? 1 : 0, masterVolume: 0, sfxVolume: 0, musicVolume: 0,
        battlefieldCardDisplay: display, tapRotation, logPanelLastChoice: log,
        cardPreviewMode: "side", boardBackground: "none", nativeEngineEnabled: false, priorityPassingMode: "FullControl",
        // First-run tips stay hidden: the FlowHelpNudge tip ("Phase skips are automatic … Learn Flow") sits in the bottom-right
        // corner and, once the land row is lower on the taller board, covers the exiled Glass Casket ghost, so "every control in a
        // seat still gets its tap" failed with "the exile ghost has no exposed point". The tips are not what this spec tests.
        dismissedFlowHelpNudge: true, dismissedSandboxToolsNudge: true, dismissedReportCardNudge: true,
        ...(unCardActions ? { unCardActionsEnabled: true } : {}),
      },
    }));
  }, { display: setup.display, tapRotation: setup.tapRotation, layout: setup.layout, cardSize: setup.cardSize ?? "medium", log: setup.log ?? "closed", motion: setup.motion ?? false, unCardActions: setup.unCardActions ?? false });
  await page.goto("/");
  await page.getByRole("button", { name: "Load Game State", exact: true }).click();
  await page.getByRole("textbox").fill(JSON.stringify(state));
  await page.getByRole("button", { name: "Load", exact: true }).click();
  // Motion runs sample the board while it mounts and the tilt springs settle: the caller starts measuring at once.
  if (setup.motion) return;
  await expect(page.getByTestId("player-area-0")).toBeVisible();
  await page.getByRole("button", { name: "Dismiss", exact: true }).click({ timeout: 1500 }).catch(() => undefined);
  if (setup.extras?.group === "expanded") {
    // Expand every identical-card group with its own control, as a player would.
    // Each click re-renders the board, so take the first remaining control until none is left (a DOM click: the badge can sit under
    // a neighbour in a small pane, and the player's own click is not what is under test).
    for (let guard = 0; guard < 12; guard++) {
      const clicked = await page.evaluate(() => {
        const control = Array.from(document.querySelectorAll("button")).find((button) => /^Expand .* group$/.test(button.getAttribute("aria-label") ?? ""));
        control?.click();
        return Boolean(control);
      });
      if (!clicked) break;
      await page.waitForTimeout(150);
    }
    await page.waitForTimeout(600);
  }
  // Rows fit and the tilt nudge applies over a few renders: measure once no card has moved for a second.
  const boxes = () => page.evaluate(() => JSON.stringify(Array.from(document.querySelectorAll("[data-permanent-card]"), (card) => {
    const rect = card.getBoundingClientRect();
    return [Math.round(rect.left), Math.round(rect.top), Math.round(rect.width)];
  })));
  let before = await boxes();
  for (let guard = 0; guard < 8; guard++) {
    await page.waitForTimeout(1000);
    const after = await boxes();
    if (after === before) break;
    before = after;
  }
}

/** Per seat: how many permanents were measured, painted overlaps (true rotated rectangles, separating-axis penetration deeper than
 * 1.5px), permanents outside the window, and the centre-y spread of that seat's lands. The layout size comes from the painted box and
 * the tap angle because the fitted opponent rows use CSS zoom, which offsetWidth ignores. */
type Fault = { list: string; text: string; ids: string[]; source: string[]; depth?: number };

function measureSeats(page: Page, sampleMs = 0, command?: TapCommand, touchPx = 4) {
  return page.evaluate(async ({ sampleMs, command, touchPx }) => {
    type Box = { cx: number; cy: number; ax: number[]; ay: number[]; hw: number; hh: number };
    // The painted rotation is the composition of every ancestor's computed transform and the card's own, read now. data-tap-angle is only
    // the spring's destination (and misses rotation inherited from an ancestor), so it cannot tell where the card is mid-spring.
    const composedAngle = (element: Element) => {
      const chain: Element[] = [];
      for (let node: Element | null = element; node; node = node.parentElement) chain.unshift(node);
      let matrix = new DOMMatrix();
      for (const node of chain) {
        const transform = getComputedStyle(node).transform;
        if (transform && transform !== "none") matrix = matrix.multiply(new DOMMatrix(transform));
      }
      return Math.atan2(matrix.b, matrix.a);
    };
    // The unrotated size is the layout box times every scale above it (CSS zoom of fitted rows and seats, and transform scale), which
    // stays exact at every angle (solving it from the bounding box is singular near 45 degrees).
    const scaleOf = (element: Element) => {
      let scale = 1;
      for (let node: Element | null = element; node; node = node.parentElement) {
        const css = getComputedStyle(node);
        scale *= Number(css.zoom) || 1;
        if (css.transform && css.transform !== "none") { const m = new DOMMatrix(css.transform); scale *= Math.hypot(m.a, m.b); }
      }
      return scale;
    };
    const box = (card: Element): Box => {
      const rect = card.getBoundingClientRect();
      const rotated = card as HTMLElement;
      const angle = composedAngle(rotated);
      const cos = Math.cos(angle), sin = Math.sin(angle);
      const scale = scaleOf(rotated);
      const size = getComputedStyle(rotated);
      const w = (parseFloat(size.width) || rotated.offsetWidth) * scale, h = (parseFloat(size.height) || rotated.offsetHeight) * scale;
      return { cx: (rect.left + rect.right) / 2, cy: (rect.top + rect.bottom) / 2, ax: [cos, sin], ay: [-sin, cos], hw: w / 2, hh: h / 2 };
    };
    const penetration = (p: Box, q: Box) => {
      let min = Infinity;
      for (const axis of [p.ax, p.ay, q.ax, q.ay]) {
        const radius = (o: Box) => Math.abs(axis[0] * o.ax[0] + axis[1] * o.ax[1]) * o.hw + Math.abs(axis[0] * o.ay[0] + axis[1] * o.ay[1]) * o.hh;
        min = Math.min(min, radius(p) + radius(q) - Math.abs((q.cx - p.cx) * axis[0] + (q.cy - p.cy) * axis[1]));
      }
      return min;
    };
    /** `frame` grown above and below by what a card tilted this far (45 degrees at most) paints past its own height. */
    const withSpill = (frame: { left: number; right: number; top: number; bottom: number }, b: Box) => {
      const sin = Math.abs(b.ax[1]), cos = Math.abs(b.ax[0]);
      const spill = sin < cos ? Math.max(0, b.hw * sin + b.hh * cos - b.hh) : 0;
      return { left: frame.left, right: frame.right, top: frame.top - spill, bottom: frame.bottom + spill };
    };
    const snapshot = () => {
    const seatResults = Array.from(document.querySelectorAll('[data-testid^="player-area-"]')).map((area) => {
      // A creature row that cannot fit its band scrolls (by design). Cards are not exempt: every card is measured wherever it sits in
      // its scroller, a pair counts when both are inside the same scroller or both are visible, and a card cut by its scroller only
      // counts against a card outside it where the VISIBLE part of that card (clipped to the scroller) overlaps it. A scroller itself
      // must lie inside the window.
      const scrollerOf = (card: Element) => {
        for (let a = card.parentElement; a && a !== document.documentElement; a = a.parentElement) {
          const css = getComputedStyle(a);
          if ((css.overflowY === "auto" || css.overflowY === "scroll") && a.scrollHeight > a.clientHeight + 1) return a;
        }
        return null;
      };
      const cards = Array.from(area.querySelectorAll("[data-permanent-card]")).filter((card) => card.getBoundingClientRect().width > 0);
      const scrollers = cards.map(scrollerOf);
      const visibleRect = (index: number) => {
        const rect = cards[index].getBoundingClientRect();
        const scroller = scrollers[index];
        if (!scroller) return rect;
        const b = scroller.getBoundingClientRect();
        return { left: Math.max(rect.left, b.left), right: Math.min(rect.right, b.right), top: Math.max(rect.top, b.top), bottom: Math.min(rect.bottom, b.bottom) };
      };
      const boxes = cards.map(box);
      // Members of a staggered pile overlap by design (each is offset a few px from the last): they share one pile wrapper.
      const pileOf = (card: Element) => {
        const slot = card.parentElement;
        return slot && slot.classList.contains("absolute") && slot.style.left !== "" ? slot.parentElement : null;
      };
      const overlaps: string[] = [];
      const faults: Fault[] = [];
      const idOf = (card: Element) => card.getAttribute("data-permanent-card") ?? "";
      const note = (list: string[], text: string, ...about: Element[]) => { list.push(text); faults.push({ list: "", text, ids: about.map(idOf), source: list }); };
      for (let i = 0; i < boxes.length; i++) for (let j = i + 1; j < boxes.length; j++) {
        const pile = pileOf(cards[i]);
        if (pile && pile === pileOf(cards[j])) continue;
        // An attachment is mounted inside its host and tucks under it by design: the pair is one object stack, not two neighbours.
        if (cards[i].contains(cards[j]) || cards[j].contains(cards[i])) continue;
        const depth = penetration(boxes[i], boxes[j]);
        if (depth <= 0.25) continue;
        if (scrollers[i] !== scrollers[j]) {
          // Different scrollers (or one free card): only the visible parts can collide.
          const p = visibleRect(i), q = visibleRect(j);
          if (Math.min(p.right, q.right) - Math.max(p.left, q.left) <= 0.5 || Math.min(p.bottom, q.bottom) - Math.max(p.top, q.top) <= 0.5) continue;
        }
        note(overlaps, `${cards[i].getAttribute("aria-label") ?? cards[i].textContent?.slice(0, 12)} / ${cards[j].getAttribute("aria-label") ?? cards[j].textContent?.slice(0, 12)} by ${Math.round(depth * 10) / 10}px`, cards[i], cards[j]);
        faults[faults.length - 1].depth = depth;
      }
      // Containment is measured on the CARD'S painted rectangle (corners of the rotated card), never on a scroller. A free card must lie
      // inside the window. A card inside a scroller must be reachable: its whole painted rectangle lies in the scroller's scrollable
      // content, and the scroller itself lies inside the window.
      const corners = (b: Box) => [[-1, -1], [1, -1], [1, 1], [-1, 1]].map(([sx, sy]) => [
        b.cx + sx * b.hw * b.ax[0] + sy * b.hh * b.ay[0], b.cy + sx * b.hw * b.ax[1] + sy * b.hh * b.ay[1],
      ]);
      const extent = (b: Box) => { const c = corners(b); return { left: Math.min(...c.map((p) => p[0])), right: Math.max(...c.map((p) => p[0])), top: Math.min(...c.map((p) => p[1])), bottom: Math.max(...c.map((p) => p[1])) }; };
      type Frame = { left: number; right: number; top: number; bottom: number };
      // How far `inner` pokes out of `outer`, per side (empty when it is inside by half a pixel).
      const pokes = (inner: Frame, outer: Frame) => [
        outer.left - inner.left > 0.5 ? `left ${Math.round((outer.left - inner.left) * 10) / 10}` : "", inner.right - outer.right > 0.5 ? `right ${Math.round((inner.right - outer.right) * 10) / 10}` : "",
        outer.top - inner.top > 0.5 ? `top ${Math.round((outer.top - inner.top) * 10) / 10}` : "", inner.bottom - outer.bottom > 0.5 ? `bottom ${Math.round((inner.bottom - outer.bottom) * 10) / 10}` : "",
      ].filter(Boolean).join(", ");
      const within = (inner: Frame, outer: Frame) => pokes(inner, outer) === "";
      const reach = (inner: Frame, outer: Frame) => Math.max(0, outer.left - inner.left, inner.right - outer.right, outer.top - inner.top, inner.bottom - outer.bottom);
      const far = (by: number) => { faults[faults.length - 1].depth = by; };
      const windowRect = { left: 0, top: 0, right: innerWidth, bottom: innerHeight };
      const areaRect = area.getBoundingClientRect();
      const outsideCards: string[] = [];
      const unreachable: string[] = [];
      const outsideRow: string[] = [];
      const outsideSeat: string[] = [];
      cards.forEach((card, index) => {
        const label = `${card.textContent?.slice(0, 12)}`;
        const painted = extent(boxes[index]);
        const scroller = scrollers[index];
        // A fanned attachment turns about its host's centre, so it swings further than its own tilt: by its peek times the sine.
        let swing = 0;
        for (let node = card.parentElement; node && node !== area; node = node.parentElement) swing += Number(node.getAttribute("data-attach-peek") ?? 0);
        swing *= Math.min(Math.abs(boxes[index].ax[1]), Math.abs(boxes[index].ax[0]));
        const withSwing = (frame: Frame) => ({ ...frame, top: frame.top - swing, bottom: frame.bottom + swing });
        if (!scroller) {
          if (!within(painted, windowRect)) { note(outsideCards, `${label} ${pokes(painted, windowRect)}`, card); far(reach(painted, windowRect)); }
        } else {
          const sr = scroller.getBoundingClientRect();
          if (!within(sr, windowRect)) note(outsideCards, `${label} (scroller)`, card);
          const z = scaleOf(scroller);
          const content = { left: sr.left - scroller.scrollLeft * z, top: sr.top - scroller.scrollTop * z, right: sr.left + (scroller.scrollWidth - scroller.scrollLeft) * z, bottom: sr.top + (scroller.scrollHeight - scroller.scrollTop) * z };
          if (!within(painted, content)) { note(unreachable, `${label} ${pokes(painted, content)}`, card); far(reach(painted, content)); }
        }
        // The card's paint must stay inside the row that mounts it (the row reserves the tilt; an opponent's fitted row carries the block clearance) and inside its seat.
        const row = card.closest("[data-opponent-paint-row]") ?? card.closest("[data-battlefield-row]");
        if (row) {
          const rr = row.getBoundingClientRect();
          const rz = scaleOf(row);
          const rowFrame = scrollers[index] === row ? { left: rr.left - row.scrollLeft * rz, top: rr.top - row.scrollTop * rz, right: rr.left + (row.scrollWidth - row.scrollLeft) * rz, bottom: rr.top + (row.scrollHeight - row.scrollTop) * rz } : rr;
          if (!within(painted, withSwing(withSpill(rowFrame, boxes[index])))) { note(outsideRow, `${label} ${pokes(painted, withSwing(withSpill(rowFrame, boxes[index])))}`, card); far(reach(painted, withSwing(withSpill(rowFrame, boxes[index])))); }
        }
        // A scrolled card is reached by scrolling (checked above): its scroller is what has to stay inside the seat.
        const seatPokes = scroller ? pokes(scroller.getBoundingClientRect(), areaRect) : pokes(painted, withSwing(withSpill(areaRect, boxes[index])));
        if (seatPokes) { note(outsideSeat, `${label} ${seatPokes}`, card); far(reach(scroller ? scroller.getBoundingClientRect() : painted, scroller ? areaRect : withSwing(withSpill(areaRect, boxes[index])))); }
      });
      // A card whose painted rectangle is cut by any clipping ancestor (a band, a scrollport) shows less than all of itself. Reachable by
      // scrolling is not the same as visible: boards that fit must show every card whole.
      const clippedCards: string[] = [];
      cards.forEach((card, index) => {
        const painted = extent(boxes[index]);
        let visible: Frame = painted;
        for (let a = card.parentElement; a && a !== document.documentElement; a = a.parentElement) {
          const css = getComputedStyle(a);
          if (css.overflowX === "visible" && css.overflowY === "visible") continue;
          const r = a.getBoundingClientRect();
          visible = { left: Math.max(visible.left, r.left), right: Math.min(visible.right, r.right), top: Math.max(visible.top, r.top), bottom: Math.min(visible.bottom, r.bottom) };
        }
        const cut = pokes(painted, visible);
        if (cut) clippedCards.push(`${card.textContent?.slice(0, 12)} cut at ${cut}`);
      });
      const ownText = (card: Element) => { const copy = card.cloneNode(true) as Element; copy.querySelectorAll("[data-permanent-card]").forEach((nested) => nested.remove()); return copy.textContent ?? ""; };
      const isLandCard = (card: Element) => ["Island", "Swamp", "Restless Reef"].some((name) => ownText(card).startsWith(name));
      // Lands sit on one line when their layout slots share a baseline: cards are bottom-aligned in the row (self-end), so taller cards
      // (Restless Reef) have a different centre by half the height difference. The layout bottom is the centre plus the layout
      // half-height, independent of the tilt. A wrapped row has several lines: lines are clustered by baseline and the spread is the
      // worst spread INSIDE one line, so a land that sits off its line always counts (no spread is ever zeroed).
      const baselines = cards.filter(isLandCard).map((card) => { const b = box(card); return { y: b.cy + b.hh, h: b.hh * 2 }; }).sort((p, q) => p.y - q.y);
      const lineGap = Math.max(0, ...baselines.map((l) => l.h)) / 2;
      const lines: number[][] = [];
      for (const land of baselines) { const last = lines[lines.length - 1]; if (last && land.y - last[last.length - 1] <= lineGap) last.push(land.y); else lines.push([land.y]); }
      const landSpread = Math.max(0, ...lines.map((line) => Math.max(...line) - Math.min(...line)));
      const lists = { overlaps, outsideCards, unreachable, outsideRow, outsideSeat };
      for (const fault of faults) fault.list = Object.entries(lists).find(([, list]) => list === fault.source)![0];
      return {
        faults: faults.map(({ list, text, ids, depth }) => ({ list, text, ids, depth, source: [] as string[] })),
        poses: Object.fromEntries(cards.map((card, index) => [idOf(card), { x: boxes[index].cx, y: boxes[index].cy, w: boxes[index].hw * 2, h: boxes[index].hh * 2 }])),
        seat: area.getAttribute("data-testid"), count: cards.length, overlaps, outside: outsideCards.length, outsideCards, unreachable, outsideRow, outsideSeat, clippedCards,
        lands: baselines.length, landLines: lines.length, landSpread,
        creatures: cards.filter((card) => !isLandCard(card) && !["Sol Ring", "Bonesplitter", "Short Sword"].some((name) => ownText(card).startsWith(name))).length,
      };
    });
    const everyCard = Array.from(document.querySelectorAll('[data-testid^="player-area-"] [data-permanent-card]'))
      .filter((card) => card.getBoundingClientRect().width > 0 && !card.parentElement?.closest("[data-permanent-card]"));
    const everyBox = everyCard.map(box);
    for (let i = 0; i < everyCard.length; i++) for (let j = i + 1; j < everyCard.length; j++) {
      const a = everyCard[i].closest('[data-testid^="player-area-"]'), b = everyCard[j].closest('[data-testid^="player-area-"]');
      if (a === b) continue;
      const depth = penetration(everyBox[i], everyBox[j]);
      const shown = (card: Element) => {
        let r = card.getBoundingClientRect() as { left: number; right: number; top: number; bottom: number };
        for (let node = card.parentElement; node && node !== document.documentElement; node = node.parentElement) {
          const css = getComputedStyle(node);
          if (css.overflowX === "visible" && css.overflowY === "visible") continue;
          const c = node.getBoundingClientRect();
          r = { left: Math.max(r.left, c.left), right: Math.min(r.right, c.right), top: Math.max(r.top, c.top), bottom: Math.min(r.bottom, c.bottom) };
        }
        return r;
      };
      const p = shown(everyCard[i]), q = shown(everyCard[j]);
      if (Math.min(p.right, q.right) - Math.max(p.left, q.left) <= 0.5 || Math.min(p.bottom, q.bottom) - Math.max(p.top, q.top) <= 0.5) continue;
      if (depth <= 0.25) continue;
      const found = seatResults.find((seat) => seat.seat === a?.getAttribute("data-testid"));
      const text = `across seats by ${Math.round(depth * 10) / 10}px`;
      found?.overlaps.push(text);
      found?.faults.push({ list: "overlaps", text, ids: [everyCard[i], everyCard[j]].map((card) => card.getAttribute("data-permanent-card") ?? ""), depth, source: [] });
    }
    return seatResults;
    };
    // command: press that item of the open card menu (a live tap or untap in the mounted board), sample every animation frame for
    // sampleMs, then take the settled frame. The settled frame is judged as it is. A moving frame is judged too, with three bounded
    // excuses, all for a card that is still on its way from its start place to its end place:
    //  - it may be outside its row, window or seat by no more than it still has to travel (plus 1px), while it is no more than
    //    SLACK_PX (the row's gap) beyond those two places;
    //  - it may cross a card it changes places with (another line, or the other side of it);
    //  - it may touch a neighbour by touchPx or less (a quarter turn sweeps wider than either end while the neighbour moves off, so
    //    a classic tap passes the row's 8px gap here; its two springs have been seen 4 to 6.5px into each other for a few frames).
    if (!command) return snapshot();
    const before = snapshot();
    document.querySelector<HTMLElement>(`[data-tap-command="${command}"]`)?.click();
    const frames: ReturnType<typeof snapshot>[] = [];
    const end = performance.now() + sampleMs;
    while (performance.now() < end) {
      await new Promise((resolve) => requestAnimationFrame(resolve));
      frames.push(snapshot());
    }
    await new Promise((resolve) => setTimeout(resolve, 1600));
    const settled = snapshot();
    const SLACK_PX = 8;
    return settled.map((seat) => {
      const from = before.find((entry) => entry.seat === seat.seat)!.poses;
      const to = seat.poses;
      const lists = { overlaps: new Set(seat.overlaps), outsideCards: new Set(seat.outsideCards), unreachable: new Set(seat.unreachable), outsideRow: new Set(seat.outsideRow), outsideSeat: new Set(seat.outsideSeat) };
      for (const frame of frames) {
        const now = frame.find((entry) => entry.seat === seat.seat);
        if (!now) continue;
        const sliding = (id: string, slack = 0.5) => {
          const a = from[id], b = to[id], c = now.poses[id];
          if (!a || !b || !c) return false;
          const keys = ["x", "y", "w", "h"] as const;
          // PERMANENT_SPRING (unchanged from main) runs 10.8% past its end place before settling, so that far past it is still "on its way".
          return keys.some((key) => Math.abs(c[key] - b[key]) > 0.5) && keys.every((key) => {
            const past = 0.11 * (b[key] - a[key]);
            return c[key] >= Math.min(a[key], b[key] + past) - slack && c[key] <= Math.max(a[key], b[key] + past) + slack;
          });
        };
        const changePlaces = ([p, q]: string[]) => {
          if (!from[p] || !from[q] || !to[p] || !to[q]) return false;
          const side = (poses: typeof from) => {
            const dx = poses[q].x - poses[p].x, dy = poses[q].y - poses[p].y;
            return Math.abs(dy) > poses[p].h / 2 ? `line ${Math.sign(dy)}` : `beside ${Math.sign(dx)}`;
          };
          return side(from) !== side(to);
        };
        for (const fault of now.faults) {
          const excused = fault.list === "overlaps"
            ? fault.ids.some((id) => sliding(id, SLACK_PX)) && (changePlaces(fault.ids) || (fault.depth ?? Infinity) <= touchPx)
            : fault.ids.every((id) => {
              const b = to[id], c = now.poses[id];
              return sliding(id, SLACK_PX) && (fault.depth ?? 0) <= Math.abs(c.x - b.x) + Math.abs(c.y - b.y) + Math.abs(c.w - b.w) / 2 + 1;
            });
          if (!excused) lists[fault.list as keyof typeof lists].add(fault.text);
        }
      }
      return { ...seat, ...Object.fromEntries(Object.entries(lists).map(([key, set]) => [key, [...set]])) } as typeof seat;
    });
  }, { sampleMs, command, touchPx });
}

type TapCommand = "Tap" | "Untap";

/** Open the shipped sandbox card menu on one of the viewer's permanents, ready for its Tap or Untap item (a real engine action). */
/** A real pointer click once the target stops moving. `locator.click()` retries a moving target by scrolling it into view, which can
 *  scroll the board's clipping wrapper (a rail hint's close button hangs past its edge) and shift the whole board. */
async function clickAtRest(target: Locator) {
  await expect(target).toBeVisible();
  let last = "";
  await expect.poll(async () => {
    const now = JSON.stringify(await target.boundingBox());
    const still = now === last;
    last = now;
    return still;
  }, { intervals: [100] }).toBe(true);
  const box = (await target.boundingBox())!;
  await target.page().mouse.click(box.x + box.width / 2, box.y + box.height / 2);
}

async function openCardMenu(page: Page, id: number, command: TapCommand, scope?: Locator) {
  // A closing menu stays mounted for a moment: wait it out, or its stale item is the one found.
  await expect(page.getByRole("menu")).toHaveCount(0);
  await clickAtRest((scope ?? page.getByTestId("player-area-0")).locator(`[data-permanent-card="${id}"]`));
  const item = page.getByRole("menu").getByRole("menuitem", { name: command, exact: true });
  await expect(item).toBeEnabled();
  // Marked so the frame sampler can press it from inside the page and measure from that same frame.
  await item.evaluate((element, mark) => element.setAttribute("data-tap-command", mark), command);
}

async function tapThroughMenu(page: Page, id: number, command: TapCommand, scope?: Locator) {
  await openCardMenu(page, id, command, scope);
  await clickAtRest(page.getByRole("menu").getByRole("menuitem", { name: command, exact: true }));
  await expect(page.getByRole("menu")).toHaveCount(0);
}

/** The viewer's creature `index` in boardState's numbering (three lands and Sol Ring come first). */
const viewerCreature = (index: number) => 104 + index;

/** A settled, motion-on board in the shipped Sandbox Click Mode; Full Control keeps the opponent from advancing the game. */
async function loadSandbox(page: Page, setup: Setup) {
  await loadBoard(page, setup);
  await expect(page.getByTestId("player-area-0")).toBeVisible();
  await page.getByRole("button", { name: "Dismiss", exact: true }).click({ timeout: 1500 }).catch(() => undefined);
  await page.waitForTimeout(3000);
  await page.keyboard.press("k");
}

const sizes = {
  phone: { width: 390, height: 844 },
  ipad: { width: 1024, height: 768 },
  desktop: { width: 1440, height: 900 },
  wide: { width: 2000, height: 1212 },
};
/** Creatures a seat shows: the creature count plus a melded card and a group's three members. */
const expectedCreatures = (setup: Setup) => setup.creatures + (setup.extras?.meld ? 1 : 0) + (setup.extras?.group ? 3 : 0);
const cases: { name: string; viewport: { width: number; height: number }; setup: Setup; seats: number }[] = [];
for (const display of ["art_crop", "full_card"] as const) {
  for (const [sizeName, viewport] of Object.entries(sizes)) {
    for (const [seats, layout] of [[2, "focused"], [3, "focused"], [4, "focused"], [4, "split"]] as const) {
      for (const tapped of ["alternate", "all"] as const) for (const creatures of [1, 4, 8]) {
        cases.push({
          name: `${sizeName} ${seats} seats ${layout}, ${display}, ${creatures} creatures, ${tapped} tapped`, viewport, seats,
          setup: { seats, layout, display, tapRotation: "mtga", creatures, tapped, log: sizeName === "wide" ? "open" : "closed" },
        });
      }
    }
  }
  // Classic (90-degree) taps and the Card Size ends.
  cases.push({ name: `desktop 2 seats, ${display}, classic taps, 6 creatures`, viewport: sizes.desktop, seats: 2, setup: { seats: 2, layout: "focused", display, tapRotation: "classic", creatures: 6 } });
  cases.push({ name: `ipad 4 seats split, ${display}, Card Size large, 6 creatures`, viewport: sizes.ipad, seats: 4, setup: { seats: 4, layout: "split", display, tapRotation: "mtga", creatures: 6, cardSize: "large" } });
}

// Trouble the plain matrix does not reach: a melded card (1.4x), identical-card groups (staggered and expanded), two-headed giant
// (team seats), and spells on the stack beside the board.
for (const display of ["art_crop", "full_card"] as const) {
  for (const [sizeName, viewport] of Object.entries(sizes)) {
    for (const tapped of ["alternate", "all"] as const) {
      const base = { display, tapRotation: "mtga" as const, creatures: 4, tapped, log: sizeName === "wide" ? "open" as const : "closed" as const };
      const add = (name: string, seats: 2 | 3 | 4, layout: Layout, extras: NonNullable<Setup["extras"]>) =>
        cases.push({ name: `${sizeName} ${name}, ${display}, ${tapped} tapped`, viewport, seats, setup: { ...base, seats, layout, extras } });
      add("2 seats focused with a melded card", 2, "focused", { meld: true });
      add("4 seats split with a melded card", 4, "split", { meld: true });
      add("3 seats focused with a staggered group", 3, "focused", { group: "staggered" });
      add("2 seats focused with an expanded group", 2, "focused", { group: "expanded" });
      add("4 seats split with an expanded group", 4, "split", { group: "expanded" });
      add("2HG focused", 4, "focused", { twoHG: true });
      add("2HG split", 4, "split", { twoHG: true });
    }
  }
}

// The whole matrix is several hundred boards, far more than the browser job has time for. It runs by default as one board per
// behaviour; PHASE_E2E_FULL=1 runs every one.
/** A seat's three lands stand on one line. Phone-portrait widths are the one intentional wrap: there they may take two. */
const landLinesAllowed = (viewport: { width: number }) => (viewport.width < 600 ? 2 : 1);
const FULL = Boolean(process.env.PHASE_E2E_FULL);
const sampled = <T,>(all: T[], label: (entry: T) => string, picks: string[]) => (FULL ? all : all.filter((entry) => picks.includes(label(entry))));
const boardPicks = [
  "desktop 2 seats focused, art_crop, 8 creatures, all tapped",
  "ipad 3 seats focused, full_card, 8 creatures, alternate tapped",
  "ipad 2 seats focused with an expanded group, full_card, all tapped",
];

for (const scenario of sampled(cases, (entry) => entry.name, boardPicks)) {
  test(`${scenario.name}: tilted permanents never overlap a neighbour, leave the window, or break a land row`, async ({ page }) => {
    await page.setViewportSize(scenario.viewport);
    await loadBoard(page, scenario.setup);
    const seats = await measureSeats(page);
    // Presence: the focused layout mounts the viewer and one opponent, the split overview every seat.
    expect(seats).toHaveLength(scenario.setup.layout === "split" ? scenario.seats : 2);
    for (const seat of seats) {
      // Exact counts, per seat: 3 lands + Sol Ring + every creature (a melded card is one object, a group's members are all mounted).
      expect(seat.lands, `${seat.seat} lands measured`).toBe(3);
      expect(seat.creatures, `${seat.seat} creatures measured`).toBe(expectedCreatures(scenario.setup));
      expect(seat.count, `${seat.seat} mounted permanents`).toBe(4 + expectedCreatures(scenario.setup));
      expect(seat.overlaps, `${seat.seat} painted overlaps`).toEqual([]);
      expect(seat.outsideCards, `${seat.seat} permanents outside the window`).toEqual([]);
      expect(seat.unreachable, `${seat.seat} cards a scroller cannot reach`).toEqual([]);
      expect(seat.outsideRow, `${seat.seat} cards painted outside their row`).toEqual([]);
      expect(seat.outsideSeat, `${seat.seat} cards painted outside their seat`).toEqual([]);
      expect(seat.landSpread, `${seat.seat} lands aligned (lines: ${seat.landLines})`).toBeLessThanOrEqual(1);
      expect(seat.landLines, `${seat.seat} land lines`).toBeLessThanOrEqual(landLinesAllowed(scenario.viewport));
    }
  });
}

// A row with space leaves each card the room it needs to tap, so tapping moves nothing; a full row keeps its 8px gaps.
const creatureGaps = (page: Page) => page.evaluate(() => Array.from(document.querySelectorAll('[data-debug-label="Creatures"], [data-debug-label="Opp Creatures"]')).map((row) => {
  const cards = Array.from(row.querySelectorAll("[data-permanent-card]")).map((card) => card.getBoundingClientRect()).sort((a, b) => a.left - b.left);
  return cards.slice(1).map((rect, index) => Math.round((rect.left - cards[index].right) * 10) / 10);
}));
for (const [name, viewport, seats, layout] of sampled([
  ["desktop 2 seats", sizes.desktop, 2, "focused"], ["ipad 3 seats", sizes.ipad, 3, "focused"], ["wide 2 seats", sizes.wide, 2, "focused"], ["4k 2 seats", { width: 3840, height: 2160 }, 2, "focused"],
] as const, (entry) => entry[0], ["desktop 2 seats", "4k 2 seats"])) {
  test(`${name}: a roomy row leaves tap room between cards, and a tap moves no card`, async ({ page }) => {
    await page.setViewportSize(viewport);
    const places = () => page.evaluate(() => Object.fromEntries(Array.from(document.querySelectorAll<HTMLElement>("[data-permanent-card]"), (card) => {
      const rect = card.getBoundingClientRect();
      return [`${card.closest('[data-testid^="player-area-"]')?.getAttribute("data-testid")} ${card.dataset.permanentCard}`, [rect.left + rect.width / 2, rect.top + rect.height / 2]];
    })));
    const board = { seats, layout, display: "art_crop", tapRotation: "mtga", creatures: 3 } as const;
    await loadBoard(page, { ...board, tappedCreatures: [] });
    await page.waitForTimeout(1500);
    const gaps = (await creatureGaps(page)).flat();
    expect(gaps.length).toBeGreaterThan(0);
    for (const gap of gaps) expect(gap).toBeGreaterThan(15);
    const before = await places();
    await loadBoard(page, { ...board, tappedCreatures: [1] });
    await page.waitForTimeout(1500);
    await expect(page.locator("[data-tap-angle]")).not.toHaveCount(0);
    const after = await places();
    expect(Object.keys(after)).toEqual(Object.keys(before));
    for (const [card, [x, y]] of Object.entries(after)) {
      expect(Math.abs(x - before[card][0]), `${card} moved sideways`).toBeLessThanOrEqual(1);
      // Where tapped creatures of both sides face each other, your creature row drops a few pixels, never more than 24.
      expect(Math.abs(y - before[card][1]), `${card} moved up or down`).toBeLessThanOrEqual(card.startsWith("player-area-0 ") ? 24 : 1);
    }
  });
}

// One tapped card, or an opponent's attack, must never shrink a board: every seat draws its cards at the size it draws them untapped.
const shrinkCases = [[3, 1440, 900], [4, 1440, 900], [4, 2560, 1440], [8, 1440, 900], [8, 2560, 1440], [3, 2560, 1440]] as const;
const changes: [string, Partial<Setup>][] = [["one tapped creature", { tappedCreatures: [2] }], ["an attacking opponent", { attackingSeat: 1 }]];
for (const [seats, width, height] of sampled([...shrinkCases], (entry) => entry.join(" "), ["4 2560 1440"])) for (const [what, change] of changes) {
  test(`${seats} seats split ${width}x${height}: ${what} shrinks no seat`, async ({ page }) => {
    await page.setViewportSize({ width, height });
    const drawn = () => page.evaluate(() => Array.from(document.querySelectorAll('[data-testid^="player-area-"]'), (area) => {
      const widths = Array.from(area.querySelectorAll<HTMLElement>("[data-permanent-card]"), (card) => {
        let zoom = 1;
        for (let node: Element | null = card; node; node = node.parentElement) zoom *= Number(getComputedStyle(node).zoom) || 1;
        return [card.getAttribute("data-permanent-card")!, card.offsetWidth * zoom] as const;
      });
      // A fitted creature row fills its lane exactly, so the tilt's room comes out of its faces; every other row has room already.
      const fitted = Array.from(area.querySelectorAll<HTMLElement>('[data-battlefield-row="creatures"] [data-permanent-card]'), (card) => card.getAttribute("data-permanent-card")!);
      return { seat: area.getAttribute("data-testid"), widths: Object.fromEntries(widths), fitted, zoom: Number(area.querySelector<HTMLElement>(":scope > [style*=zoom]")?.style.zoom || 1) };
    }));
    const board = { seats, layout: "split", display: "art_crop", tapRotation: "mtga", creatures: 8 } as const;
    await loadBoard(page, { ...board, tappedCreatures: [] });
    await page.waitForTimeout(4000);
    const untapped = await drawn();
    await loadBoard(page, { ...board, tappedCreatures: [], ...change });
    await page.waitForTimeout(4000);
    await expect(page.locator("[data-tap-angle]")).toHaveCount(what === "one tapped creature" ? seats : 2);
    const tapped = await drawn();
    expect(tapped.map((seat) => [seat.seat, Object.keys(seat.widths).sort()])).toEqual(untapped.map((seat) => [seat.seat, Object.keys(seat.widths).sort()]));
    tapped.forEach((seat, index) => {
      // Attackers step toward the table's middle, and a seat whose fitted row fills it paints that step a few pixels past its pane,
      // which the seat's zoom takes back (measured 0.993). A single tap moves nothing outside it.
      expect(seat.zoom, `${seat.seat} is not zoomed any further`).toBeGreaterThanOrEqual(untapped[index].zoom * (what === "an attacking opponent" ? 0.99 : 1));
      // Half a pixel is rounding. A fitted creature row fills its lane exactly, so it may give up at most 2.5% of its faces' width to
      // the tilt's room (measured: 0.6% for one tap, 2.0% for an attack); every other row keeps its faces whole. Nothing ever grows.
      // An attack may give up more where a seat has height to spare: its faces are then wider, and the same lane width takes more of
      // them for the tilt. The absolute check below is a floor for the opponents' fitted faces at 4 seats and 2560x1440: they are
      // 208px wide with a card in the viewer's hand, which an attack takes to 204.8px, and must not be drawn smaller than that.
      const fitGiveUp = what === "an attacking opponent" ? 0.94 : 0.975;
      if (what === "an attacking opponent" && seats === 4 && width === 2560 && seat.seat !== "player-area-0") {
        expect(untapped[index].fitted.filter((id) => seat.widths[id] < 204.5), `${seat.seat} fitted faces smaller than an attacked 204.8px`).toEqual([]);
      }
      const smaller = Object.entries(seat.widths).filter(([id, width]) => width < untapped[index].widths[id] * (untapped[index].fitted.includes(id) ? fitGiveUp : 1) * (what === "an attacking opponent" ? 0.99 : 1) - 0.5)
        .map(([id, width]) => `card ${id}: ${untapped[index].widths[id].toFixed(1)} to ${width.toFixed(1)}px`);
      expect(smaller, `${seat.seat} cards drawn smaller than untapped`).toEqual([]);
      const larger = Object.entries(seat.widths).filter(([id, width]) => width > untapped[index].widths[id] + 0.5)
        .map(([id, width]) => `card ${id}: ${untapped[index].widths[id].toFixed(1)} to ${width.toFixed(1)}px`);
      expect(larger, `${seat.seat} cards drawn larger than untapped`).toEqual([]);
    });
    // The room goes back with the tilt: untapped again, every face is exactly the size it was.
    await loadBoard(page, { ...board, tappedCreatures: [] });
    await page.waitForTimeout(4000);
    const restored = await drawn();
    expect(restored.map((seat) => [seat.seat, seat.widths, seat.zoom])).toEqual(untapped.map((seat) => [seat.seat, seat.widths, seat.zoom]));
  });
}

// A crowded creature row fits its band: every card is whole and nothing has to be scrolled into view.
for (const [seats, layout, tapped] of sampled([[3, "focused", "none"], [4, "split", "none"], [4, "split", "alternate"], [8, "split", "none"]] as const, (entry) => entry.join(" "), ["3 focused none", "4 split none"])) {
  test(`1366x768 ${seats} seats ${layout}, 13 creatures, ${tapped} tapped: every crowded creature row shows its cards whole`, async ({ page }) => {
    await page.setViewportSize({ width: 1366, height: 768 });
    await loadBoard(page, { seats, layout, display: "art_crop", tapRotation: "mtga", creatures: 13, tapped });
    await expect.poll(() => page.evaluate(() => Array.from(document.querySelectorAll('[data-debug-label$="Creatures"]'), (band) => {
      const view = band.getBoundingClientRect();
      const cards = Array.from(band.querySelectorAll<HTMLElement>("[data-permanent-card]:not([data-tap-angle])"), (card) => card.getBoundingClientRect());
      return {
        cards: cards.length > 0,
        cut: cards.filter((rect) => rect.top < view.top - 0.5 || rect.bottom > view.bottom + 0.5).length,
        scrolling: Array.from(band.querySelectorAll("*")).filter((node) => /auto|scroll/.test(getComputedStyle(node).overflowY) && node.scrollHeight > node.clientHeight + 1).length,
      };
    }).filter((band) => !band.cards || band.cut > 0 || band.scrolling > 0))).toEqual([]);
    expect(await page.locator('[data-debug-label$="Creatures"]').count()).toBeGreaterThan(1);
  });
}

// A narrow seat must keep the count inside its folded front.
test("8 seats split 768x1024, 13 creatures: a pile's total stays inside its card", async ({ page }) => {
  await page.setViewportSize({ width: 768, height: 1024 });
  await loadBoard(page, { seats: 8, layout: "split", display: "art_crop", tapRotation: "mtga", creatures: 13, tapped: "none" });
  const totals = page.locator("[data-pile-layout] [data-permanent-count]");
  await expect(totals.first()).toBeVisible();
  await expect.poll(() => totals.evaluateAll((badges) => badges.every((badge) => {
    const face = badge.previousElementSibling as HTMLElement;
    const at = badge.getBoundingClientRect();
    const frame = face.getBoundingClientRect();
    const inset = 4 * face.currentCSSZoom;
    return face.matches("[data-permanent-card]") && Math.abs(at.left - frame.left - inset) < 0.75
      && Math.abs(at.top - frame.top - inset) < 0.75 && at.right <= frame.right + 0.5 && at.bottom <= frame.bottom + 0.5
      && at.height <= frame.height * 0.75;
  }))).toBe(true);
});

// A split pane too short for its creature lines draws them smaller. It never scrolls a pile, and its badge, out of sight.
for (const [seats, width, height] of sampled([[6, 1024, 768], [8, 1024, 768], [8, 1366, 768], [8, 1440, 900]] as const, (entry) => entry.join(" "), ["8 1024 768"])) {
  test(`${seats} seats split ${width}x${height}: no opponent pile is scrolled out of reach`, async ({ page }) => {
    await page.setViewportSize({ width, height });
    await loadBoard(page, { seats, layout: "split", display: "art_crop", tapRotation: "mtga", creatures: 6, tapped: "alternate", extras: { group: "staggered" } });
    await page.waitForTimeout(3000);
    // One count per card: the folded front shows the row total; the drawer lists the piles.
    const bands = page.locator('[data-debug-label="Opp Creatures"]');
    const panes = await bands.evaluateAll((bands) => bands.map((band) => {
      const badges = Array.from(band.querySelectorAll("button[data-permanent-count]"));
      return {
        badges: badges.length,
        missed: badges.filter((button) => {
          const rect = button.getBoundingClientRect();
          return !button.contains(document.elementFromPoint(rect.left + rect.width / 2, rect.top + rect.height / 2));
        }).length,
        scrolled: Array.from(band.querySelectorAll("[data-battlefield-row]")).filter((row) => getComputedStyle(row).overflowY === "auto").length,
      };
    }));
    expect(panes).toHaveLength(seats - 1);
    for (const [index, pane] of panes.entries()) {
      expect(pane.badges).toBe(1);
      expect(pane.missed, "badges that cannot be tapped").toBe(0);
      expect(pane.scrolled, "scrolling creature rows").toBe(0);
      const total = bands.nth(index).locator("button[data-permanent-count]");
      await expect(total).toHaveText("×9");
      await total.click();
      const drawer = page.getByRole("dialog", { name: "Creatures (9)", exact: true });
      await expect(drawer.getByRole("button", { name: /^Expand .* group$/ })).toHaveCount(1);
      await expect(drawer.getByRole("button", { name: "Expand Savannah Lions group", exact: true })).toBeVisible();
      await drawer.getByRole("button", { name: "Close", exact: true }).click();
      await expect(drawer).toBeHidden();
    }
  });
}

// A summary button shares the middle row's width with its neighbour. Wrapping it below would take height from the creatures.
test("1440x900 8 seats split: the lands and support summaries stay on one line", async ({ page }) => {
  await page.setViewportSize({ width: 1440, height: 900 });
  await loadBoard(page, { seats: 8, layout: "split", display: "art_crop", tapRotation: "mtga", creatures: 13, tapped: "none", extras: { moreLands: 6, moreArtifacts: 4 } });
  const tops = await page.evaluate(() => Array.from(document.querySelectorAll('[data-testid^="player-area-"]:not([data-testid="player-area-0"]) [data-debug-label="Middle Row"]'), (row) => (
    Array.from(row.querySelectorAll(':scope > [data-debug-label="Lands"] button, :scope > [data-debug-label="Support"] button'), (button) => Math.round(button.getBoundingClientRect().top))
  )));
  expect(tops.map((row) => row.length), "a lands and a support summary per opponent").toEqual(Array(7).fill(2));
  for (const [lands, support] of tops) expect(support, "support summary top").toBeLessThanOrEqual(lands + 24);
});

// A column showing only its lands summary keeps the summary's width: the support cards beside it must not be drawn over it.
for (const [width, height] of [[1920, 1080], [2560, 1440]] as const) {
  test(`8 seats split ${width}x${height}: no support card lies over a lands summary`, async ({ page }) => {
    await page.setViewportSize({ width, height });
    await loadBoard(page, { seats: 8, layout: "split", display: "full_card", tapRotation: "mtga", creatures: 2, tapped: "none", extras: { moreLands: 4, moreArtifacts: 1, commander: true } });
    await page.waitForTimeout(3000);
    const covered = await page.evaluate(() => Array.from(document.querySelectorAll('[data-testid^="player-area-"]:not([data-testid="player-area-0"]) [data-debug-label="Middle Row"]'), (row) => {
      const summary = row.querySelector(':scope > [data-debug-label="Lands"] [data-zone-summary] button')!.getBoundingClientRect();
      return Array.from(row.querySelectorAll(':scope > [data-debug-label="Support"] [data-permanent-card]'), (card) => card.getBoundingClientRect())
        .reduce((most, card) => Math.max(most, Math.min(summary.right, card.right) - Math.max(summary.left, card.left)), 0);
    }));
    expect(covered, "one lands summary per opponent").toHaveLength(7);
    expect(Math.max(...covered), "px of a summary under a support card").toBeLessThanOrEqual(0.5);
  });
}

// A split seat zoomed to fit its cards keeps its buttons at full size.
test("8 seats split 768x1024: a zoomed seat's pile badge keeps its size", async ({ page }) => {
  await page.setViewportSize({ width: 768, height: 1024 });
  await loadBoard(page, { seats: 8, layout: "split", display: "art_crop", tapRotation: "mtga", creatures: 4, tapped: "none", extras: { group: "staggered", commander: true } });
  await page.waitForTimeout(3000);
  const badges = await page.evaluate(() => Array.from(document.querySelectorAll<HTMLElement>('[data-debug-label="Opp Creatures"] button[aria-label^="Expand "]'), (button) => {
    let zoom = 1;
    for (let node: Element | null = button; node; node = node.parentElement) zoom *= Number(getComputedStyle(node).zoom) || 1;
    return { zoomedSeat: Number(button.parentElement?.closest<HTMLElement>('[style*="--seat-zoom:"]')?.style.zoom || 1), height: button.offsetHeight * zoom };
  }));
  expect(badges.length).toBeGreaterThan(0);
  expect(badges.some((badge) => badge.zoomedSeat < 1), "a seat is zoomed on this board").toBe(true);
  for (const badge of badges) expect(badge.height).toBeGreaterThanOrEqual(19.5);
});

// Hit areas are unchanged by the tilt reserve: a tapped (tilted) card is hit anywhere inside its rotated rectangle, by mouse and by
// touch, and the point just outside a corner (inside the old bounding box) is not that card. The probe points are derived from the
// painted box and the tap angle, as in measureSeats.
for (const [name, viewport, hasTouch] of [["desktop mouse", sizes.desktop, false], ["ipad touch", sizes.ipad, true]] as const) {
  test.describe(`${name}`, () => {
    test.use({ hasTouch });
    test(`a tilted creature is hit inside its rotated rectangle and not at its bounding-box corner`, async ({ page }) => {
      await page.setViewportSize(viewport);
      await loadBoard(page, { seats: 2, layout: "focused", display: "art_crop", tapRotation: "mtga", creatures: 4 });
      const probes = await page.evaluate(() => {
        // Tapped creature of the viewer (player-area-0): the second creature is tapped (index 1).
        const cards = Array.from(document.querySelectorAll('[data-testid="player-area-0"] [data-permanent-card][data-tap-angle]'))
          .filter((card) => !["Island", "Swamp", "Restless Reef"].some((land) => (card.textContent ?? "").startsWith(land)));
        const card = cards[0];
        const rect = card.getBoundingClientRect();
        const angle = (Number(card.getAttribute("data-tap-angle")) * Math.PI) / 180;
        const cos = Math.cos(angle), sin = Math.sin(angle), det = cos * cos - sin * sin;
        const w = (rect.width * cos - rect.height * sin) / det, h = (rect.height * cos - rect.width * sin) / det;
        const cx = (rect.left + rect.right) / 2, cy = (rect.top + rect.bottom) / 2;
        // A point 6px inside each rotated corner, and the bounding-box corner 2px inside the box (outside the rotated rectangle).
        const inside = [[-1, -1], [1, -1], [-1, 1], [1, 1], [0, 0]].map(([sx, sy]) => {
          const lx = sx * (w / 2 - 6), ly = sy * (h / 2 - 6);
          return [cx + lx * cos - ly * sin, cy + lx * sin + ly * cos];
        });
        const outside = [[rect.left + 2, rect.top + 2], [rect.right - 2, rect.bottom - 2]];
        const id = card.getAttribute("data-permanent-card");
        const hit = ([x, y]: number[]) => document.elementFromPoint(x, y)?.closest("[data-permanent-card]")?.getAttribute("data-permanent-card") ?? null;
        return { id, inside: inside.map((p) => ({ p, hit: hit(p) })), outside: outside.map((p) => ({ p, hit: hit(p) })) };
      });
      for (const probe of probes.inside) expect(probe.hit, `inside point ${probe.p}`).toBe(probes.id);
      for (const probe of probes.outside) expect(probe.hit, `bounding-box corner ${probe.p}`).not.toBe(probes.id);
      // The input path itself: a click (mouse) or tap (touch) at a probe point lands on the card.
      await page.evaluate(() => {
        (window as unknown as { __down: string[] }).__down = [];
        window.addEventListener("pointerdown", (event) => {
          (window as unknown as { __down: string[] }).__down.push((event.target as Element).closest("[data-permanent-card]")?.getAttribute("data-permanent-card") ?? "none");
        }, true);
      });
      // On the tablet the empty hand extends over a lower corner. Tap
      // through that strip so the actual touch path covers the overlap.
      const strip = await page.locator("[data-player-hand]").boundingBox();
      const through = strip && probes.inside.find(({ p: [x, y] }) =>
        x >= strip.x && x < strip.x + strip.width && y >= strip.y && y < strip.y + strip.height);
      if (hasTouch) {
        await expect(page.locator("[data-hand-card]")).toHaveCount(0);
        // The slim hand no longer reaches over the creature rows, so there may be no strip to tap through; then the first probe stands in.
      }
      const [x, y] = (through || probes.inside[0]).p;
      if (hasTouch) await page.touchscreen.tap(x, y); else await page.mouse.click(x, y);
      expect(await page.evaluate(() => (window as unknown as { __down: string[] }).__down[0])).toBe(probes.id);
    });
  });
}

// The stack panel is a floating overlay (it takes no layout space): the same board lays out identically with spells on the stack, so a
// stack neighbour cannot push a tilted card into anything. Card rectangles with and without a stack are compared.
for (const [name, viewport] of sampled([["phone", sizes.phone], ["ipad", sizes.ipad], ["desktop", sizes.desktop]] as const, (entry) => entry[0], ["desktop"])) {
  test(`${name}: spells on the stack move no battlefield card`, async ({ page }) => {
    await page.setViewportSize(viewport);
    const rects = () => page.evaluate(() => Array.from(document.querySelectorAll("[data-permanent-card]"))
      .filter((card) => card.getBoundingClientRect().width > 0)
      .map((card) => { const r = card.getBoundingClientRect(); return [card.textContent?.slice(0, 10), Math.round(r.left), Math.round(r.top), Math.round(r.width), Math.round(r.height)]; }));
    await loadBoard(page, { seats: 2, layout: "focused", display: "art_crop", tapRotation: "mtga", creatures: 6 });
    const without = await rects();
    await page.goto("about:blank");
    await loadBoard(page, { seats: 2, layout: "focused", display: "art_crop", tapRotation: "mtga", creatures: 6, extras: { stack: true } });
    await expect(page.locator("[data-stack-entry]").first()).toBeVisible();
    expect(await rects()).toEqual(without);
  });
}

// ---- Assertions shared by the cases below ----
function expectSeatClean(seat: Awaited<ReturnType<typeof measureSeats>>[number], creatures: number, equipment = 0, maxLandLines = 1) {
  expect(seat.lands, `${seat.seat} lands measured`).toBe(3);
  expect(seat.creatures, `${seat.seat} creatures measured`).toBe(creatures);
  expect(seat.count, `${seat.seat} mounted permanents`).toBe(4 + creatures + equipment);
  expect(seat.overlaps, `${seat.seat} painted overlaps`).toEqual([]);
  expect(seat.outsideCards, `${seat.seat} permanents outside the window`).toEqual([]);
  expect(seat.unreachable, `${seat.seat} cards a scroller cannot reach`).toEqual([]);
  expect(seat.outsideRow, `${seat.seat} cards painted outside their row`).toEqual([]);
  expect(seat.outsideSeat, `${seat.seat} cards painted outside their seat`).toEqual([]);
  expect(seat.landSpread, `${seat.seat} lands aligned (lines: ${seat.landLines})`).toBeLessThanOrEqual(1);
  expect(seat.landLines, `${seat.seat} land lines`).toBeLessThanOrEqual(maxLandLines);
}
function expectFrameClean(seat: Awaited<ReturnType<typeof measureSeats>>[number], when: string) {
  expect(seat.overlaps, `${seat.seat} painted overlaps ${when}`).toEqual([]);
  expect(seat.unreachable, `${seat.seat} cards a scroller cannot reach ${when}`).toEqual([]);
  expect(seat.outsideCards, `${seat.seat} outside the window ${when}`).toEqual([]);
  expect(seat.outsideRow, `${seat.seat} outside its row ${when}`).toEqual([]);
  expect(seat.outsideSeat, `${seat.seat} outside its seat ${when}`).toEqual([]);
}

// Any player count (the rule is not "up to four"): 5 to 8 seats, focused and split, phone and iPad in both orientations.
// Split views of five to eight seats where wrapping the lands is what keeps every card whole and apart. Lines allowed, by board: on
// iPad the lands and support cells share one row, so a narrow pane wraps the lands inside their cell (never onto more lines than main).
const crowdedSplitLandLines = (orientation: string, display: "art_crop" | "full_card", seats: number) => {
  if (orientation === "phone portrait") return 3;
  if (orientation === "ipad portrait") return display === "full_card" && seats === 5 ? 2 : 3;
  if (orientation === "ipad landscape") {
    if (display === "art_crop") return seats === 5 ? 2 : 3;
    return seats === 5 ? 1 : seats === 8 ? 3 : 2;
  }
  return 1;
};
const orientations = { "phone portrait": { width: 390, height: 844 }, "phone landscape": { width: 844, height: 390 }, "ipad portrait": { width: 768, height: 1024 }, "ipad landscape": { width: 1024, height: 768 } };
const manySeats = (["art_crop", "full_card"] as const).flatMap((display) => Object.entries(orientations).flatMap(([orientation, viewport]) => [5, 6, 7, 8].flatMap((seats) => (["focused", "split"] as const).flatMap((layout) => (["alternate", "all"] as const).map((tapped) => (
  { name: `${orientation} ${seats} seats ${layout}, ${display}, 4 creatures, ${tapped} tapped`, viewport, seats, layout, display, tapped,
    maxLandLines: layout === "split" ? crowdedSplitLandLines(orientation, display, seats) : landLinesAllowed(viewport) }
))))));
for (const { name, viewport, seats, layout, display, tapped, maxLandLines } of sampled(manySeats, (entry) => entry.name, ["ipad landscape 8 seats split, art_crop, 4 creatures, all tapped", "ipad portrait 5 seats split, art_crop, 4 creatures, all tapped"])) {
  test(`${name}: tilted permanents stay inside their row and the window`, async ({ page }) => {
    await page.setViewportSize(viewport);
    const setup: Setup = { seats, layout, display, tapRotation: "mtga", creatures: 4, tapped };
    await loadBoard(page, setup);
    const measured = await measureSeats(page);
    expect(measured).toHaveLength(layout === "split" ? seats : 2);
    for (const seat of measured) {
      // A seat too small for its creatures shows one of them and a counted pile.
      const faces = await page.getByTestId(seat.seat!).getByText("Creatures · 4", { exact: true }).count() ? 1 : 4;
      expectSeatClean(seat, faces, 0, maxLandLines);
    }
  });
}

// A selected host fans out its attachments (22px, then 44px past its right edge): they are part of the host's paint, so they must not
// reach into the next creature, whatever the tap state.
// Pointer layouts only: on a phone a tap previews the card instead of selecting it, so the attachments stay collapsed there.
for (const [name, viewport] of sampled([["desktop", sizes.desktop], ["ipad", sizes.ipad]] as const, (entry) => entry[0], ["desktop"])) for (const tapped of sampled(["alternate", "all"] as const, (entry) => entry, ["all"])) {
  test(`${name}: a selected creature with two Equipment keeps its attachments off its neighbour (${tapped} tapped)`, async ({ page }) => {
    await page.setViewportSize(viewport);
    await loadBoard(page, { seats: 2, layout: "focused", display: "art_crop", tapRotation: "mtga", creatures: 4, tapped, equipment: 2 });
    for (const area of await page.locator('[data-testid^="player-area-"]').all()) {
      await area.locator("[data-permanent-card]").filter({ hasText: "Serra Angel" }).first().click({ force: true });
      await page.waitForTimeout(700);
      const all = await measureSeats(page);
      const id = await area.getAttribute("data-testid");
      const measured = all.find((entry) => entry.seat === id);
      expect(measured, `${id} measured`).toBeDefined();
      if (measured) expectSeatClean(measured, 4, 2);
    }
  });
}

// A live tap or untap springs through every angle between rest and tilt. Frame by frame (real transforms, real springs) no frame may
// overlap a neighbour or leave its row, window or seat, at either end of the sweep, with MTGA 8-degree and classic 90-degree taps.
const liveTaps = ([["desktop", sizes.desktop], ["ipad", sizes.ipad]] as const).flatMap(([name, viewport]) => (["mtga", "classic"] as const).flatMap((tapRotation) => [6, 13].map((creatures) => ({ name, viewport, tapRotation, creatures, display: "art_crop" as "art_crop" | "full_card" }))))
  .concat([{ name: "ipad", viewport: sizes.ipad, tapRotation: "classic", creatures: 13, display: "full_card" }]);
for (const { name, viewport, tapRotation, creatures, display } of sampled(liveTaps, (entry) => `${entry.name} ${entry.tapRotation} ${entry.creatures} ${entry.display}`, ["desktop mtga 13 art_crop", "ipad classic 13 full_card"])) {
  test(`${name}: live tap and untap of neighbours, ${tapRotation} taps, ${creatures} creatures, ${display}: no frame overlaps or leaves its row`, async ({ page }) => {
    await page.setViewportSize(viewport);
    const setup: Setup = { seats: 2, layout: "focused", display, tapRotation, creatures, tappedCreatures: [], motion: true };
    await loadSandbox(page, setup);
    const target = tapRotation === "mtga" ? 8 : 90;
    for (const [command, when, from, to] of [["Tap", "while tapping two neighbours", 0, target], ["Untap", "while untapping them", target, 0]] as const) {
      // The neighbour first, then the watched Thopter (creature 2), whose frames are sampled.
      await tapThroughMenu(page, viewerCreature(3), command);
      // Let the neighbour's reserve run out first: the sampled frames then hold one layout change, the watched card's own. Taps
      // inside another card's hold are covered by the handover test below.
      await page.waitForTimeout(1600);
      await page.evaluate(() => {
        const card = Array.from(document.querySelectorAll<HTMLElement>('[data-testid="player-area-0"] [data-permanent-card]')).find((el) => el.textContent?.startsWith("Thopter"));
        const probe = { card, angles: [] as number[], written: [] as number[] };
        (window as unknown as { __probe: typeof probe }).__probe = probe;
        const until = performance.now() + 4000;
        if (card) {
          new MutationObserver(() => {
            const written = /rotate\((-?[\d.]+)deg\)/.exec(card.style.transform);
            if (written) probe.written.push(Number(written[1]));
          }).observe(card, { attributes: true, attributeFilter: ["style"] });
        }
        const record = () => {
          if (card) { const css = getComputedStyle(card).transform; const m = css === "none" ? null : new DOMMatrix(css); probe.angles.push(m ? Math.atan2(m.b, m.a) * 180 / Math.PI : 0); }
          if (performance.now() < until) requestAnimationFrame(record);
        };
        record();
      });
      await openCardMenu(page, viewerCreature(2), command);
      const worst = await measureSeats(page, 2500, command, tapRotation === "classic" ? 8 : 4);
      await page.waitForTimeout(1600);
      const probe = await page.evaluate(() => {
        const { card, angles, written } = (window as unknown as { __probe: { card?: HTMLElement; angles: number[]; written: number[] } }).__probe;
        return { mounted: card?.isConnected ?? false, angles, written };
      });
      expect(probe.mounted, `the same card stayed mounted ${when}`).toBe(true);
      expect(probe.angles[0], `started ${when}`).toBeCloseTo(from, 0);
      expect([...probe.angles, ...probe.written].some((angle) => Math.abs(angle) > 0.01 && Math.abs(angle - target) > 0.01), `passed through intermediate angles ${when}: ${JSON.stringify({ frames: probe.angles.slice(0, 12), written: probe.written.slice(0, 12) })}`).toBe(true);
      expect(probe.angles[probe.angles.length - 1], `reached the destination ${when}`).toBeCloseTo(to, 0);
      expect(worst.length).toBeGreaterThan(0);
      for (const seat of worst) {
        expect(seat.count, `${seat.seat} mounted permanents ${when}`).toBe(4 + creatures);
        expectFrameClean(seat, when);
      }
    }
  });
}

// A selected host's fan is part of the row's width budget: on a full row the last card must not be pushed out (Sol F1).
test("1920x1080: selecting an equipped creature on a full tapped row keeps every card inside it", async ({ page }) => {
  await page.setViewportSize({ width: 1920, height: 1080 });
  await loadBoard(page, { seats: 2, layout: "focused", display: "art_crop", tapRotation: "mtga", creatures: 12, tapped: "all", equipment: 2 });
  await page.getByTestId("player-area-0").locator("[data-permanent-card]").filter({ hasText: "Serra Angel" }).first().click({ force: true });
  await page.waitForTimeout(900);
  const mine = (await measureSeats(page)).find((seat) => seat.seat === "player-area-0");
  expect(mine).toBeDefined();
  if (mine) expectSeatClean(mine, 12, 2);
});

// One creature untaps and another taps inside the settle hold: both still take room (Sol F2).
test("1440x900: handing a tap from the first to the last of 12 creatures never pushes a card out", async ({ page }) => {
  await page.setViewportSize(sizes.desktop);
  const setup: Setup = { seats: 2, layout: "focused", display: "art_crop", tapRotation: "mtga", creatures: 12, tappedCreatures: [0], motion: true };
  await loadSandbox(page, setup);
  // Untapping the first card and opening the last card's menu happen inside the page, frames apart and well within the hold; the
  // board records whether the first card still had its room when the last card took its own.
  await openCardMenu(page, viewerCreature(0), "Untap");
  await page.evaluate(async ({ firstId, lastId }) => {
    const card = (id: number) => document.querySelector<HTMLElement>(`[data-testid="player-area-0"] [data-permanent-card="${id}"]`)!;
    const seen = window as unknown as { __handoff?: { firstStillHeld: boolean } };
    new MutationObserver((_, observer) => {
      if (!card(lastId).style.marginInline) return;
      seen.__handoff = { firstStillHeld: card(firstId).style.marginInline !== "" && !card(firstId).hasAttribute("data-tap-angle") };
      observer.disconnect();
    }).observe(card(lastId), { attributes: true, attributeFilter: ["style"] });
    const frame = () => new Promise((resolve) => requestAnimationFrame(resolve));
    document.querySelector<HTMLElement>('[data-tap-command="Untap"]')!.click();
    while (document.querySelector('[role="menu"]') || card(firstId).hasAttribute("data-tap-angle")) await frame();
    card(lastId).click();
    let item: HTMLElement | undefined;
    while (!(item = Array.from(document.querySelectorAll<HTMLElement>('[role="menu"] [role="menuitem"]')).find((entry) => entry.textContent?.trim() === "Tap"))) await frame();
    item.setAttribute("data-tap-command", "Tap");
  }, { firstId: viewerCreature(0), lastId: viewerCreature(11) });
  const worst = await measureSeats(page, 700, "Tap");
  expect(await page.evaluate(() => (window as unknown as { __handoff?: { firstStillHeld: boolean } }).__handoff), "the second tap fell inside the first card's hold").toEqual({ firstStillHeld: true });
  await expect(page.getByTestId("player-area-0").locator(`[data-permanent-card="${viewerCreature(11)}"]`)).toHaveAttribute("data-tap-angle", "8");
  for (const seat of worst) expectFrameClean(seat, "while the tap moves from the first card to the last");
});

// Every card of a board that small is on screen whole, not merely reachable by scrolling (an opponent's lands must not push the
// creature row's last card past the band's edge).
for (const [name, viewport] of sampled(Object.entries(sizes), (entry) => entry[0], ["desktop"])) for (const seats of sampled([2, 4], String, ["4"])) for (const tapped of sampled(["none", "alternate"] as const, (entry) => entry, ["alternate"])) {
  test(`${name} ${seats} seats, 4 creatures, ${tapped} tapped: the opponent's cards are all shown whole`, async ({ page }) => {
    await page.setViewportSize(viewport);
    await loadBoard(page, { seats, layout: "focused", display: "art_crop", tapRotation: "mtga", creatures: 4, tapped });
    const measured = await measureSeats(page);
    const opponent = measured.find((seat) => seat.seat !== "player-area-0");
    expect(opponent, "an opponent area").toBeDefined();
    expect(opponent?.clippedCards).toEqual([]);
  });
}

// "Shrink only if needed to fit": on every board where main's layout already fits (no overlap, nothing cut or outside), each card keeps
// main's size. mainCardSizes.json holds main's measurements of exactly those boards (measured with this spec's setup; the 89 boards measure the same on bcfea3314e).
const cardSizes = (page: Page) => page.evaluate(() => Array.from(document.querySelectorAll('[data-testid^="player-area-"]')).map((area) => ({
  seat: area.getAttribute("data-testid"),
  cards: Array.from(area.querySelectorAll("[data-permanent-card]")).filter((card) => card.getBoundingClientRect().width > 0 && !card.parentElement?.closest("[data-permanent-card]")).map((card) => {
    let zoom = 1;
    for (let node: Element | null = card; node; node = node.parentElement) zoom *= Number(getComputedStyle(node).zoom) || 1;
    const css = getComputedStyle(card);
    return [(card.textContent ?? "").slice(0, 8), parseFloat(css.width) * zoom, parseFloat(css.height) * zoom, card.closest('[data-battlefield-row="creatures"]') !== null] as const;
  }),
})));
const tableViewports: Record<string, { width: number; height: number }> = { p390: { width: 390, height: 844 }, p768: { width: 768, height: 1024 }, p1440: { width: 1440, height: 900 }, p2560: { width: 2560, height: 1440 } };
const mainSizes = JSON.parse(readFileSync(new URL("./mainCardSizes.json", import.meta.url), "utf8")) as Record<string, { seat: string; cards: [string, number, number][] }[]>;
// Boards that give up a little size so a creature row can keep a turned card's corner on its own side of the line: the share of main's
// size each creature card keeps at least. Every other card, and every other board, keeps main's size.
const ACCEPTED_SHRINK: Record<string, number> = {
  "p1440-2p-full_card-1c-none": 0.955,
  "p1440-2p-full_card-1c-none-split": 0.955,
  "p1440-2p-full_card-4c-none": 0.955,
  "p1440-2p-full_card-4c-none-split": 0.955,
  "p1440-2p-full_card-8c-none": 0.955,
  "p1440-2p-full_card-8c-none-split": 0.955,
  "p1440-3p-art_crop-1c-none-split": 0.918,
  "p1440-3p-art_crop-4c-none-split": 0.918,
  "p1440-4p-art_crop-1c-none-split": 0.918,
  "p1440-4p-art_crop-4c-none-split": 0.83, // was 0.918: the hand's band floor (241px against main's 200px at 1440p) takes about 8% more of the viewer's row
  "p1440-3p-full_card-1c-none-split": 0.955,
  "p1440-3p-full_card-4c-none-split": 0.955,
  "p1440-3p-full_card-8c-none-split": 0.955,
  "p1440-4p-full_card-1c-none-split": 0.955,
  "p1440-4p-full_card-4c-none-split": 0.955,
  "p1440-4p-full_card-8c-none-split": 0.955,
  "p1440-4p-art_crop-8c-none-split": 0.97,
  "p390-2p-art_crop-1c-none": 0.918,
  "p1440-3p-art_crop-8c-none-split": 0.99,
  "p390-4p-full_card-1c-none": 0.99,
};
for (const [name, expected] of sampled(Object.entries(mainSizes), (entry) => entry[0], ["p1440-2p-art_crop-8c-none", "p1440-4p-art_crop-4c-none-split"])) {
  test(`${name}: a board main already fits keeps main's card size, or the accepted share of it`, async ({ page }) => {
    const [viewportName, seats, display, creatures, tapped, layout = "focused"] = name.split("-");
    await page.setViewportSize(tableViewports[viewportName]);
    await loadBoard(page, { seats: parseInt(seats, 10), layout: layout as Layout, display: display as Setup["display"], tapRotation: "mtga", creatures: parseInt(creatures, 10), tapped: tapped as "none" | "alternate" });
    const actual = await cardSizes(page);
    expect(actual.map((seat) => seat.seat)).toEqual(expected.map((seat) => seat.seat));
    for (const [index, seat] of expected.entries()) {
      expect(actual[index].cards.map((card) => card[0]), `${seat.seat} cards`).toEqual(seat.cards.map((card) => card[0]));
      for (const [position, [label, width, height]] of seat.cards.entries()) {
        const keep = actual[index].cards[position][3] ? ACCEPTED_SHRINK[name] ?? 1 : 1;
        expect(width * keep - actual[index].cards[position][1], `${seat.seat} ${label} narrower than main`).toBeLessThanOrEqual(0.5);
        expect(height * keep - actual[index].cards[position][2], `${seat.seat} ${label} shorter than main`).toBeLessThanOrEqual(0.5);
      }
    }
  });
}

// A tilted card's lower corner hangs over the lands and support strip. The card must be the thing painted there (also in a staggered
// pile, whose members each have their own stacking context): with the strip forced to take events, the point still goes to the card.
for (const group of [false, true]) {
  test.describe(`phone landscape corner over the lands strip${group ? ", staggered pile" : ""}`, () => {
    test.use({ hasTouch: true });

    test("the tilted card is painted above the strip and takes a real tap there", async ({ page }) => {
      await page.setViewportSize({ width: 844, height: 390 });
      await loadBoard(page, { seats: 2, layout: "focused", display: "art_crop", tapRotation: "mtga", creatures: group ? 1 : 4, tapped: "all", extras: group ? { group: "staggered" } : {} });
      const corners = () => page.evaluate(() => {
        const area = document.querySelector('[data-testid="player-area-0"]')!;
        const cells = Array.from(area.querySelectorAll('[data-flex-zone="lands-col"], [data-flex-zone="support-col"]')).map((c) => c.getBoundingClientRect());
        return Array.from(area.querySelectorAll('[data-battlefield-row="creatures"] [data-permanent-card][data-tap-angle]')).flatMap((card) => {
          const rect = card.getBoundingClientRect(), a = (Number(card.getAttribute("data-tap-angle")) * Math.PI) / 180, cos = Math.cos(a), sin = Math.sin(a), det = cos * cos - sin * sin;
          const w = (rect.width * cos - rect.height * sin) / det, h = (rect.height * cos - rect.width * sin) / det;
          const lx = w / 2 - 5, ly = h / 2 - 3;
          const x = (rect.left + rect.right) / 2 + lx * cos - ly * sin, y = (rect.top + rect.bottom) / 2 + lx * sin + ly * cos;
          if (!cells.some((c) => x > c.left && x < c.right && y > c.top && y < c.bottom)) return [];
          const hit = document.elementFromPoint(x, y)?.closest("[data-permanent-card]")?.getAttribute("data-permanent-card") ?? null;
          return [{ id: card.getAttribute("data-permanent-card")!, x, y, hit, inPile: Boolean((card.parentElement as HTMLElement).style.zIndex) }];
        });
      });
      const before = await corners();
      // In a pile the top member covers the others: a corner counts when it goes to a member of the pile.
      const own = before.filter((corner) => corner.hit === corner.id || (corner.inPile && corner.hit !== null && Number(corner.hit) - Number(corner.id) <= 2 && Number(corner.hit) >= Number(corner.id)));
      expect(own.length, "a lower corner over the strip").toBeGreaterThan(0);
      if (group) expect(own.some((corner) => corner.inPile), "a pile member's corner over the strip").toBe(true);
      await page.addStyleTag({ content: '[data-flex-zone="lands-col"], [data-flex-zone="support-col"] { pointer-events: auto !important }' });
      const forced = await corners();
      for (const corner of own) expect(forced.find((entry) => entry.id === corner.id)?.hit, `corner of ${corner.id} stays above the strip`).toBe(corner.hit);
      await page.evaluate(() => addEventListener("pointerdown", (event) => {
        document.body.dataset.pressed = (event.target as Element).closest("[data-permanent-card]")?.getAttribute("data-permanent-card") ?? "none";
      }, { capture: true, once: true }));
      const target = own.find((corner) => corner.inPile === group) ?? own[0];
      await page.touchscreen.tap(target.x, target.y);
      await expect(page.locator("body")).toHaveAttribute("data-pressed", target.hit!);
      // On a phone a tap on a permanent previews that card.
      await expect(page.locator("[data-card-preview]").first()).toBeVisible();
    });
  });
}

// An opponent's battles wrap inside a fitted row that owns the outer padding. A classic quarter turn sweeps a card out to half its
// diagonal, so two lines must stand at least a diagonal apart for any angle of any card, before and after a tap wraps one.
// Eight wrap on their own; six fit one line untapped and wrap as the quarter turns take their room.
for (const [tapped, battles] of [["alternate", 8], ["all", 6]] as const) {
  test(`classic taps, ${battles} battles, ${tapped} tapped: wrapped lines of an opponent's battles never meet in the sweep`, async ({ page }) => {
    await page.setViewportSize({ width: 768, height: 1024 });
    await loadBoard(page, { seats: 2, layout: "focused", display: "full_card", tapRotation: "classic", creatures: 1, tapped, extras: { battles } });
    const lines = await page.evaluate(() => {
      const row = document.querySelector('[data-testid="player-area-1"] [data-battlefield-row="other"]')!;
      const cards = Array.from(row.querySelectorAll<HTMLElement>("[data-permanent-card]")).map((card) => {
        const rect = card.getBoundingClientRect();
        let zoom = 1;
        for (let node: Element | null = card; node; node = node.parentElement) zoom *= Number(getComputedStyle(node).zoom) || 1;
        const css = getComputedStyle(card);
        return { x: (rect.left + rect.right) / 2, y: (rect.top + rect.bottom) / 2, w: parseFloat(css.width) * zoom, h: parseFloat(css.height) * zoom };
      });
      let pairs = 0;
      const tight: string[] = [];
      for (const a of cards) for (const b of cards) {
        // `b` is on a line below `a`, close enough sideways for their sweeps to meet.
        if (b.y - a.y < a.h / 2 || Math.abs(b.x - a.x) >= (Math.hypot(a.w, a.h) + Math.hypot(b.w, b.h)) / 2) continue;
        pairs++;
        if (b.y - a.y < (Math.hypot(a.w, a.h) + Math.hypot(b.w, b.h)) / 2 - 0.5 && Math.abs(b.x - a.x) < Math.min(a.w, b.w) / 2) tight.push(`${Math.round(b.y - a.y)}px for ${Math.round(Math.hypot(a.w, a.h))}px`);
      }
      return { cards: cards.length, pairs, tight };
    });
    expect(lines.cards).toBe(battles);
    expect(lines.pairs, "the battles wrap onto a second line").toBeGreaterThan(0);
    expect(lines.tight).toEqual([]);
  });
}

// A crowd too large for fitted faces is counted: a front card and a button open the whole pile in a drawer, a fixed-size grid of faces.
// Entry 15 replaced the crowded-row overview with that drawer, so the tilt-room rules of the old overview are held here, on the drawer's grid.
const openPile = async (page: Page) => {
  await page.getByTestId("player-area-0").getByRole("button", { name: /^Open creatures drawer/ }).evaluate((button) => (button as HTMLElement).click());
  const grid = page.getByRole("dialog").locator("[data-card-swing-clip]").first();
  await expect(grid.locator("[data-permanent-card]").first()).toBeVisible();
  // The pile's front card flies from the seat to its place in the drawer: wait until no card moves.
  let last = "";
  await expect.poll(async () => {
    const now = await grid.locator("[data-permanent-card]").evaluateAll((all) => all.map((card) => {
      const { x, y } = card.getBoundingClientRect();
      return `${x.toFixed(1)},${y.toFixed(1)}`;
    }).join());
    const still = now === last;
    last = now;
    return still;
  }, { intervals: [500] }).toBe(true);
  return grid;
};
const pileCards = (grid: Locator) => grid.locator("[data-permanent-card]").evaluateAll((all) => all.map((card) => {
  const box = card.getBoundingClientRect();
  const scroll = card.closest("[data-card-swing-clip]")!;
  return { id: Number(card.getAttribute("data-permanent-card")), x: box.x + box.width / 2, y: box.y + box.height / 2 + scroll.scrollTop };
}));

// Replaces "3840x2160 3 seats focused, 13 creatures: a roomy creature grid moves no card when one taps" (that board now fits as faces).
test("1366x768 2 seats focused, 80 creatures: an open pile's roomy grid moves no card when one taps", async ({ page }) => {
  await page.setViewportSize({ width: 1366, height: 768 });
  const board = { seats: 2, layout: "focused", display: "art_crop", tapRotation: "mtga", creatures: 80 } as const;
  await loadBoard(page, { ...board, tappedCreatures: [] });
  await page.waitForTimeout(3000);
  let grid = await openPile(page);
  const untapped = await pileCards(grid);
  expect(untapped.length, "the open pile lists every creature").toBeGreaterThanOrEqual(80);
  await loadBoard(page, { ...board, tappedCreatures: [2] });
  await page.waitForTimeout(3000);
  grid = await openPile(page);
  await expect(grid.locator("[data-tap-angle]").first()).toBeVisible();
  const tapped = await pileCards(grid);
  expect(tapped.map((card) => card.id)).toEqual(untapped.map((card) => card.id));
  // Each centred line shifts by half the tilt's room (about a pixel); a card that changes line moves a whole face.
  expect(tapped.filter((card, i) => Math.abs(card.x - untapped[i].x) > 2).map((card) => `${card.id}: ${untapped[tapped.indexOf(card)].x.toFixed(1)} to ${card.x.toFixed(1)} (y ${untapped[tapped.indexOf(card)].y.toFixed(1)} to ${card.y.toFixed(1)}); first line ${tapped.slice(0, 6).map((c, i) => (c.x - untapped[i].x).toFixed(1)).join(" ")}`), "no card moves sideways").toEqual([]);
  // The whole grid may step down for the tilt's room above it, but no card changes line.
  const step = tapped[0].y - untapped[0].y;
  expect(tapped.filter((card, i) => Math.abs(card.y - untapped[i].y - step) > 1).map((card) => card.id), "no card changes line").toEqual([]);
});

// Replaces the two wrapped-grid tests of the old overview. Three faces fit a line upright at a width a gap short of their tilt's room:
// the gap closes (never below its floor) and every card keeps its line; with a whole gap to spare nothing moves.
// The pile only exists where a crowd cannot be fitted at a readable face (44px tall). The lowered hand gives the seat more room
// than main's (333px against 264px at this size), so 80 creatures now fit as faces in the full-card view and there is no pile to
// open; 120 overflow here as 80 do on main (measured: the drawer button appears at 120, 160 and 240).
const PILE_CREATURES = 120;
for (const [display, art] of [["art_crop", false], ["full_card", true]] as const) {
  test(`1366x768 2 seats focused, ${display}: a tap in an open pile's wrapped grid keeps every line and the widest gap that fits`, async ({ page }) => {
    await page.setViewportSize({ width: 1366, height: 768 });
    await loadSandbox(page, { seats: 2, layout: "focused", display, tapRotation: "mtga", creatures: PILE_CREATURES, tappedCreatures: [], extras: { art } });
    const grid = await openPile(page);
    const row = grid.locator("[data-battlefield-row]").first();
    const read = () => row.evaluate((node) => {
      const cards = Array.from(node.querySelectorAll<HTMLElement>("[data-permanent-card]"), (card) => {
        const css = getComputedStyle(card);
        return { id: Number(card.dataset.permanentCard), y: (card.getBoundingClientRect().top + card.getBoundingClientRect().bottom) / 2 + node.parentElement!.scrollTop, outer: parseFloat(css.width) + parseFloat(css.marginLeft) + parseFloat(css.marginRight) };
      });
      const css = getComputedStyle(node);
      return { cards, gap: parseFloat(css.columnGap), inner: node.getBoundingClientRect().width - parseFloat(css.paddingLeft) - parseFloat(css.paddingRight) };
    });
    // A card turns about its centre, so the centre names its line however far it is tilted; centres within 10px are one line.
    const lines = (cards: { y: number }[]) => {
      const ys = Array.from(new Set(cards.map((card) => Math.round(card.y)))).sort((a, b) => a - b);
      const starts = ys.filter((y, i) => i === 0 || y - ys[i - 1] > 10);
      return cards.map((card) => starts.filter((start) => start < card.y - 10).length);
    };
    const rest = await read();
    const outer = rest.cards[0].outer;
    const upright = 3 * outer + 2 * rest.gap;
    for (const [extra, roomy] of [[0, false], [1, false], [3, false], [6, false], [3 * 8, true]] as const) {
      await grid.evaluate((scroll, width) => {
        (scroll as HTMLElement).style.width = `${width + scroll.getBoundingClientRect().width - (scroll.firstElementChild as HTMLElement).getBoundingClientRect().width}px`;
      }, upright + extra);
      await page.waitForTimeout(1000);
      const before = await read();
      expect(before.inner, "the grid is as wide as the test set it").toBeGreaterThanOrEqual(upright + extra - 1);
      expect(lines(before.cards).slice(0, 3), "three faces fit the first line upright").toEqual([0, 0, 0]);
      await tapThroughMenu(page, before.cards[1].id, "Tap", grid);
      await page.waitForTimeout(2500);
      await expect(grid.locator("[data-tap-angle]")).toHaveCount(1);
      const after = await read();
      expect(after.cards.map((card) => card.id)).toEqual(before.cards.map((card) => card.id));
      expect(lines(after.cards), `every card keeps its line at +${extra}px`).toEqual(lines(before.cards));
      if (roomy) expect(Math.abs(after.gap - before.gap), "a whole gap to spare keeps the gaps").toBeLessThan(0.05);
      // A gap may close to make room for the tilt, never open.
      else expect(after.gap, `gap ${before.gap} to ${after.gap} at +${extra}px`).toBeLessThanOrEqual(before.gap + 0.05);
      await tapThroughMenu(page, before.cards[1].id, "Untap", grid);
      await page.waitForTimeout(2500);
    }
  });
}

// A seat is only redrawn when the board gives it a reason: a tap on your own land changes no opponent's seat and no zoom, in any frame.
for (const [width, height, seats] of [[768, 1024, 6], [768, 1024, 8]] as const) {
  test(`${seats} seats split ${width}x${height}: tapping a land redraws no seat at another size, in any frame`, async ({ page }) => {
    await page.setViewportSize({ width, height });
    await loadBoard(page, { seats, layout: "split", display: "art_crop", tapRotation: "mtga", creatures: 4, tapped: "none", motion: true, extras: { group: "staggered", commander: true } });
    // The seats are fitted in small steps after the load, on a busy machine for longer than any fixed wait: tap once they hold.
    test.slow();
    await page.evaluate(() => { (window as unknown as { held?: unknown }).held = undefined; });
    await page.waitForFunction(() => {
      const seen = window as unknown as { held?: { at: string; since: number } };
      const at = Array.from(document.querySelectorAll<HTMLElement>('[data-testid^="player-area-"] > [style*=zoom]'), (seat) => seat.style.zoom).join();
      if (seen.held?.at !== at) seen.held = { at, since: performance.now() };
      return at !== "" && performance.now() - seen.held.since > 3000;
    }, undefined, { polling: 100, timeout: 60_000 });
    expect(await seatZoom(page, 1), "an opponent's seat is zoomed to fit").toBeLessThan(1);
    await page.evaluate(() => {
      const seen = new Set<string>();
      (window as unknown as { seen: Set<string> }).seen = seen;
      const look = () => {
        seen.add(Array.from(document.querySelectorAll('[data-testid^="player-area-"]'), (area) => {
          const zoom = Number(area.querySelector<HTMLElement>(":scope > [style*=zoom]")?.style.zoom || 1);
          const widths = Array.from(area.querySelectorAll<HTMLElement>("[data-permanent-card]"), (card) => Math.round(card.offsetWidth * zoom));
          return `${area.getAttribute("data-testid")} zoom ${zoom.toFixed(3)} cards ${widths.join(",")}`;
        }).join("; "));
        requestAnimationFrame(look);
      };
      look();
    });
    await page.getByTestId("player-area-0").locator("[data-permanent-card]").filter({ hasText: "Island" }).first().click({ force: true });
    await expect(page.getByTestId("player-area-0").locator("[data-tap-angle]")).toHaveCount(1);
    await page.waitForTimeout(4000);
    expect(await page.evaluate(() => [...(window as unknown as { seen: Set<string> }).seen])).toHaveLength(1);
  });
}

// A seat zoomed to fit its cards keeps every control in it at full size.
test("8 seats split 768x1024: every control in a zoomed seat draws at full size", async ({ page }) => {
  await page.setViewportSize({ width: 768, height: 1024 });
  await loadBoard(page, { seats: 8, layout: "split", display: "art_crop", tapRotation: "mtga", creatures: 4, tapped: "none", equipment: 2, extras: { group: "staggered", commander: true } });
  await page.waitForTimeout(5000);
  // Serra Angel is the first creature (a face this small prints no name, so it is found by its place).
  await page.getByTestId("player-area-1").locator('[data-battlefield-row="creatures"] [data-permanent-card]').first().click({ force: true });
  await page.waitForTimeout(4000);
  expect(await seatZoom(page, 1), "the seat is zoomed to fit").toBeLessThan(1);
  const controls = await page.getByTestId("player-area-1").locator("button, select").evaluateAll((nodes) => nodes.map((node) => {
    let zoom = 1;
    for (let at: Element | null = node; at; at = at.parentElement) zoom *= Number(getComputedStyle(at).zoom) || 1;
    return { name: node.getAttribute("aria-label") ?? node.textContent ?? "", zoom };
  }));
  expect(controls.map((control) => control.name).join(" | ")).toMatch(/attached cards?/i);
  // The commander in the dock is a card face: it is drawn with the seat's other cards.
  expect(controls.filter((control) => control.zoom < 0.999 && control.name !== "Isamaru, Hound of Konda")).toEqual([]);
});

const seatZoom = (page: Page, seat: number) => page.getByTestId(`player-area-${seat}`).evaluate((area) => Number(area.querySelector<HTMLElement>(":scope > [style*=zoom]")?.style.zoom || 1));

// Expanding or regrouping a pile changes what a split pane holds without resizing it: the seat is fitted again in both directions.
test("768x1024 split: expanding and regrouping a pile refits the settled seat", async ({ page }) => {
  await page.setViewportSize({ width: 768, height: 1024 });
  await loadBoard(page, { seats: 6, layout: "split", display: "art_crop", tapRotation: "mtga", creatures: 4, tapped: "none", extras: { group: "staggered", commander: true } });
  await page.waitForTimeout(1500);
  const grouped = await seatZoom(page, 1);
  expect(grouped, "the grouped seat is zoomed to fit").toBeLessThan(1);
  const pane = page.getByTestId("player-area-1");
  // Expanding shows the pile's cards one by one and regrouping folds them back. Whatever the seat is fitted to, it settles: the
  // zoom does not keep changing, and regrouping returns it to the size it had grouped.
  await pane.getByRole("button", { name: /^Expand .* group$/ }).evaluate((button) => (button as HTMLElement).click());
  await expect(pane.getByRole("button", { name: /^Collapse .* group$/ }).first(), "expanded: the pile offers to regroup").toBeVisible();
  await expect.poll(() => seatZoom(page, 1), { message: "refitted after expanding" }).toBeGreaterThan(grouped);
  await page.waitForTimeout(4000);
  expect(await seatZoom(page, 1), "the expanded seat stays at full size").toBe(1);
  await pane.getByRole("button", { name: /^Collapse .* group$/ }).evaluate((button) => (button as HTMLElement).click());
  await expect(pane.getByRole("button", { name: /^Expand .* group$/ }).first(), "regrouped: the pile offers to expand").toBeVisible();
  await page.waitForTimeout(4000);
  expect(await seatZoom(page, 1), "the regrouped seat stays fitted").toBeCloseTo(grouped, 1);
});

// A seat that may have gained room is measured again behind a still copy: no frame draws it at full size on the way.
test("768x1024 split: resizing the window by a few pixels never draws a zoomed seat at full size", async ({ page }) => {
  await page.setViewportSize({ width: 768, height: 1024 });
  await loadBoard(page, { seats: 6, layout: "split", display: "art_crop", tapRotation: "mtga", creatures: 4, tapped: "none", motion: true, extras: { group: "staggered", commander: true } });
  await page.waitForTimeout(5000);
  const before = await seatZoom(page, 1);
  expect(before, "the seat is zoomed to fit").toBeLessThan(0.95);
  await expect(page.getByTestId("player-area-1").locator(".permanent-count-badge").first()).toBeVisible();
  await page.evaluate(() => {
    const seen: { zoom: number; held: boolean; boxes: number[] }[] = [];
    (window as unknown as { painted: typeof seen }).painted = seen;
    const area = document.querySelector<HTMLElement>('[data-testid="player-area-1"]')!;
    const content = area.querySelector<HTMLElement>(":scope > [data-tap-through], :scope > .flex-col")!;
    const look = () => {
      // What is painted: the still copy while there is one (the seat under it is not), else the seat.
      const copy = area.querySelector<HTMLElement>(":scope > [data-seat-hold] > *");
      const root = copy ?? content;
      seen.push({
        zoom: copy && getComputedStyle(content).opacity !== "0" ? 99 : Number(root.style.zoom || 1),
        held: copy !== null,
        boxes: Array.from(root.querySelectorAll("img, .permanent-count-badge"), (element) => {
          const box = element.getBoundingClientRect();
          return [box.x, box.y, box.width, box.height];
        }).flat(),
      });
      requestAnimationFrame(look);
    };
    look();
  });
  await page.setViewportSize({ width: 772, height: 1024 });
  await page.waitForTimeout(5000);
  const painted = await page.evaluate(() => (window as unknown as { painted: { zoom: number; held: boolean; boxes: number[] }[] }).painted);
  expect(Math.max(...painted.map((frame) => frame.zoom))).toBeLessThan(before + 0.05);
  const first = painted.findIndex((frame) => frame.held);
  const after = painted.findLastIndex((frame) => frame.held) + 1;
  expect(first, "the seat was measured again").toBeGreaterThan(0);
  expect(after, "the copy came off").toBeLessThan(painted.length);
  const moved = (a: number[], b: number[]) => (a.length === b.length ? Math.max(0, ...a.map((value, i) => Math.abs(value - b[i]))) : Infinity);
  const final = painted[painted.length - 1].boxes;
  // The copy keeps the cards and counts where they were, at the same size.
  expect(Math.max(...painted.slice(first, after).filter((frame) => frame.held).map((frame) => moved(frame.boxes, painted[first - 1].boxes)))).toBeLessThanOrEqual(0.5);
  expect(Math.max(...painted.slice(after).map((frame) => moved(frame.boxes, final)))).toBeLessThanOrEqual(0.5);
});

test.describe("narrow split board", () => {
  test.use({ hasTouch: true });

  test("the compact command launcher keeps its 48px in a zoomed seat and opens by touch", async ({ page }) => {
    await page.setViewportSize({ width: 768, height: 1024 });
    await loadBoard(page, { seats: 8, layout: "split", display: "art_crop", tapRotation: "mtga", creatures: 4, tapped: "none", extras: { group: "staggered", commander: true } });
    await page.waitForTimeout(1500);
    expect(await seatZoom(page, 1), "a seat zoomed by more than 8.3%").toBeLessThan(0.917);
    const launcher = page.getByTestId("player-area-1").locator("[data-command-dock] > button");
    const box = (await launcher.boundingBox())!;
    expect(box.width).toBeGreaterThanOrEqual(44);
    expect(box.height).toBeGreaterThanOrEqual(44);
    await page.touchscreen.tap(box.x + box.width / 2, box.y + box.height / 2);
    await expect(launcher).toHaveAttribute("aria-expanded", "true");
  });

  test("a tap during a refit opens the launcher on screen", async ({ page }) => {
    await page.setViewportSize({ width: 768, height: 1024 });
    await loadBoard(page, { seats: 8, layout: "split", display: "art_crop", tapRotation: "mtga", creatures: 4, tapped: "none", extras: { group: "staggered", commander: true } });
    await page.waitForTimeout(3000);
    const area = page.getByTestId("player-area-1");
    const launcher = area.locator(":scope > [data-tap-through] [data-command-dock] > button, :scope > .flex-col [data-command-dock] > button");
    // The copy keeps no data attributes to find its launcher by; it keeps the title.
    const title = (await launcher.getAttribute("title"))!;
    // Hold the refit open: once the seat is behind its still copy, the frames it waits on to look again never come.
    await page.evaluate(() => {
      const real = window.requestAnimationFrame.bind(window);
      window.requestAnimationFrame = (frame) => (document.querySelector('[data-testid="player-area-1"] > [data-seat-hold]') ? 0 : real(frame));
      (window as unknown as { frames_: () => void }).frames_ = () => {
        window.requestAnimationFrame = real;
      };
    });
    await page.setViewportSize({ width: 772, height: 1024 });
    await expect(area.locator(":scope > [data-seat-hold]")).toHaveCount(1);
    // The launcher the player sees is the one in the still copy.
    const box = (await area.locator(`:scope > [data-seat-hold] button[title="${title}"]`).boundingBox())!;
    await page.touchscreen.tap(box.x + box.width / 2, box.y + box.height / 2);
    await page.evaluate(() => (window as unknown as { frames_: () => void }).frames_());
    await expect(launcher).toHaveAttribute("aria-expanded", "true");
    await expect(area.locator(":scope > [data-seat-hold]")).toHaveCount(0);
  });

  test("a second pointer during a refit neither takes the first touch's tap nor strands the copy", async ({ page }) => {
    await page.setViewportSize({ width: 768, height: 1024 });
    await loadBoard(page, { seats: 8, layout: "split", display: "art_crop", tapRotation: "mtga", creatures: 4, tapped: "none", extras: { group: "staggered", commander: true } });
    await page.waitForTimeout(3000);
    const area = page.getByTestId("player-area-1");
    const hold = area.locator(":scope > [data-seat-hold]");
    const launcher = area.locator(":scope > [data-tap-through] [data-command-dock] > button, :scope > .flex-col [data-command-dock] > button");
    const title = (await launcher.getAttribute("title"))!;
    const client = await page.context().newCDPSession(page);
    type Point = { x: number; y: number; id: number };
    const touch = (type: "touchStart" | "touchMove" | "touchEnd" | "touchCancel", touchPoints: Point[]) => client.send("Input.dispatchTouchEvent", { type, touchPoints });
    await launcher.evaluate((button) => {
      const seen: string[] = [];
      (window as unknown as { seen: string[] }).seen = seen;
      for (const type of ["click", "pointercancel"]) button.addEventListener(type, () => seen.push(type));
      // What reaches the rest of the live seat: the second pointer's press.
      button.closest('[data-testid="player-area-1"]')!.addEventListener("pointerdown", (event) => {
        if (!event.isTrusted && !button.contains(event.target as Node)) seen.push(`second ${(event as PointerEvent).pointerType}`);
      });
    });
    let width = 768;
    // A refit held open, and where its copy shows the launcher and another place of the seat.
    const refit = async () => {
      await page.evaluate(() => {
        const real = window.requestAnimationFrame.bind(window);
        (window as unknown as { seen: string[] }).seen.length = 0;
        window.requestAnimationFrame = (frame) => (document.querySelector('[data-testid="player-area-1"] > [data-seat-hold]') ? 0 : real(frame));
        (window as unknown as { frames_: () => void }).frames_ = () => {
          window.requestAnimationFrame = real;
        };
      });
      width = width === 768 ? 772 : 768;
      await page.setViewportSize({ width, height: 1024 });
      await expect(hold).toHaveCount(1);
      const at = (await hold.locator(`button[title="${title}"]`).boundingBox())!;
      // A place of the copy with no card or control under it, so that press opens nothing of its own.
      const other = await area.evaluate((seat) => {
        const copy = seat.querySelector("[data-seat-hold]")!;
        const taken = Array.from(seat.querySelectorAll("[data-permanent-card], button"), (node) => node.getBoundingClientRect());
        const box = copy.getBoundingClientRect();
        for (let y = box.top + 6; y < box.bottom; y += 6) for (let x = box.left + 6; x < box.right; x += 6) {
          if (copy.contains(document.elementFromPoint(x, y)) && !taken.some((rect) => x > rect.left - 8 && x < rect.right + 8 && y > rect.top - 8 && y < rect.bottom + 8)) return { x, y };
        }
        throw new Error("no empty place on the copy");
      });
      return { first: { x: at.x + at.width / 2, y: at.y + at.height / 2, id: 1 }, second: { ...other, id: 2 } };
    };
    const frames = () => page.evaluate(() => (window as unknown as { frames_: () => void }).frames_());
    const seen = () => page.evaluate(() => (window as unknown as { seen: string[] }).seen);

    // A cancelled first touch leaves the drawer closed, whatever the second did.
    let points = await refit();
    await touch("touchStart", [points.first]);
    await touch("touchStart", [points.first, points.second]);
    await touch("touchCancel", []);
    await frames();
    await expect(hold).toHaveCount(0);
    expect(await seen(), "both presses reached the seat, and the first was called off").toEqual(["second touch", "pointercancel"]);
    await expect(launcher).not.toHaveAttribute("aria-expanded", "true");
    await page.waitForTimeout(4000);

    // A mouse pressed on the copy and let go past it, while the press of the first touch is still to be replayed (a wait of 50ms,
    // stretched here so the mouse is always within it).
    points = await refit();
    await page.evaluate(() => {
      const real = window.setTimeout.bind(window) as (run: TimerHandler, ms?: number) => number;
      window.setTimeout = ((run: TimerHandler, ms?: number) => real(run, ms === 50 ? 600 : ms)) as typeof window.setTimeout;
    });
    await touch("touchStart", [points.first]);
    await page.mouse.move(points.second.x, points.second.y);
    await page.mouse.down();
    await page.mouse.move(width / 2, 1000);
    await page.mouse.up();
    await touch("touchEnd", []);
    await frames();
    await expect(hold).toHaveCount(0);
    await expect(launcher).toHaveAttribute("aria-expanded", "true");
    expect(await seen(), "the mouse's press reached the seat, and the drawer opens once").toEqual(["second mouse", "click"]);
  });
});

// Attackers step toward the table's middle, and the middle is the edge of their own seat: three declared attackers step as far as that
// edge allows and never paint a pixel past it, at any seat of the table. (A board loaded already attacking plays no lunge: the lunge's
// limits are unit-tested in attackSlide.test.ts.)
// Red proofs: the area edge in freeAttackRoom (attackSlide.ts), removed or kept for the viewer's seat only.
for (const [seats, layout, width, height] of [[2, "focused", 1920, 1080], [2, "focused", 1180, 820], [3, "split", 1920, 1080], [3, "split", 1180, 820], [3, "split", 1440, 900], [4, "split", 1920, 1080], [4, "split", 1180, 820], [4, "split", 1440, 900], [2, "focused", 375, 812], [2, "focused", 390, 844], [2, "focused", 812, 375], [2, "focused", 568, 320]] as const) {
  test.describe(`attackers on ${seats} seats ${width}x${height}`, () => {
    // Phones are touch screens: the sizes under 500 px on a side run with touch.
    test.use({ hasTouch: Math.min(width, height) < 500 });
  for (let attackingSeat = 0; attackingSeat < seats; attackingSeat++) {
    test(`${seats} seats ${layout} ${width}x${height}: three attackers of seat ${attackingSeat} stay inside their own seat`, async ({ page }) => {
      await page.setViewportSize({ width, height });
      await loadBoard(page, { seats, layout, display: "art_crop", tapRotation: "mtga", creatures: 6, tapped: "none", motion: true, attackingSeat });
      await expect(page.getByTestId(`player-area-${attackingSeat}`)).toBeVisible();
      // The board settles as it mounts (rows measure, springs run): the seat is judged from the first settled frame.
      await page.waitForTimeout(2000);
      const attackerIds = [...Array(3).keys()].map((index) => String(boardState({ seats, layout, display: "art_crop", tapRotation: "mtga", creatures: 6, tapped: "none", attackingSeat }).combat!.attackers[index].object_id));
      const seen = await page.evaluate(async ({ seat, attackerIds, peak }) => {
        const area = document.querySelector<HTMLElement>(`[data-testid="player-area-${seat}"]`)!;
        const crossings: string[] = [];
        const strays: string[] = [];
        let arrows = 0;
        let corner = 0;
        let turned = 0;
        let slid = 0;
        for (let frame = 0; frame < 240; frame++) {
          await new Promise<void>((resolve) => requestAnimationFrame(() => resolve()));
          const edge = area.getBoundingClientRect();
          // The viewer's seat is at the bottom and steps up: its edge is the top; every other seat steps down to its bottom.
          const up = seat === 0;
          let tilted = 0;
          for (const card of Array.from(area.querySelectorAll<HTMLElement>("[data-permanent-card]"))) {
            const matrix = new DOMMatrixReadOnly(getComputedStyle(card).transform);
            if (Math.abs(matrix.b) > 0.01) tilted++;
            if (matrix.f > 1) slid = Math.max(slid, matrix.f);
            const painted = card.getBoundingClientRect();
            if (!painted.width) continue;
            // The step is the card's own: its box without the tilt (a card turns about its centre) never passes the seat's edge.
            let zoom = 1;
            for (let node: Element | null = card; node; node = node.parentElement) zoom *= Number(getComputedStyle(node).zoom) || 1;
            const centre = (painted.top + painted.bottom) / 2;
            const rest = up ? edge.top - (centre - card.offsetHeight * zoom / 2) : centre + card.offsetHeight * zoom / 2 - edge.bottom;
            if (rest > 0.5) crossings.push(`frame ${frame} card ${card.dataset.permanentCard}: ${rest.toFixed(1)}px past the seat`);
            // The painted box includes the turned corners: it stays inside the seat too.
            const past = up ? edge.top - painted.top : painted.bottom - edge.bottom;
            if (past > 0.5) crossings.push(`frame ${frame} card ${card.dataset.permanentCard}: corner ${past.toFixed(1)}px past the seat`);
            corner = Math.max(corner, past);
            // The turn is always 8 degrees, on every card.
            const angle = Math.abs(Math.atan2(matrix.b, matrix.a) * 180 / Math.PI);
            if (angle > 0.01 && Math.abs(angle - 8) > 0.1) crossings.push(`card ${card.dataset.permanentCard}: turned ${angle.toFixed(2)} degrees, not 8`);
          }
          turned = Math.max(turned, tilted);
        }
        // The attack chevrons point out of their card's leading edge, up to a third of the card past it. They reach into another seat
        // only when the room left in front of the card is under the short floor that keeps them readable, and then by that floor.
        for (const arrow of Array.from(area.querySelectorAll<HTMLElement>("[data-attack-arrow]"))) {
          const card = arrow.closest<HTMLElement>("[data-permanent-card]")!;
          const own = card.getBoundingClientRect();
          const at = arrow.getBoundingClientRect();
          if (!at.width) continue;
          arrows++;
          let zoom = 1;
          for (let node: Element | null = card; node; node = node.parentElement) zoom *= Number(getComputedStyle(node).zoom) || 1;
          const height = card.offsetHeight * zoom;
          const up = arrow.dataset.attackArrow === "up";
          const out = up ? own.top - at.top : at.bottom - own.bottom;
          if (out <= 0) strays.push(`${arrow.dataset.attackArrow} chevrons: ${out.toFixed(1)}px out of their card`);
          if (out > 0.34 * height + 1) strays.push(`${arrow.dataset.attackArrow} chevrons: ${out.toFixed(1)}px past a ${height.toFixed(0)}px card`);
          const seatBox = area.getBoundingClientRect();
          const cross = up ? seatBox.top - at.top : at.bottom - seatBox.bottom;
          if (cross > 0.5 && out > 0.12 * height + 1) strays.push(`${arrow.dataset.attackArrow} chevrons: ${cross.toFixed(1)}px into another seat, ${out.toFixed(1)}px past their card`);
          const lead = ((own.top + own.bottom) / 2 - (at.top + at.bottom) / 2) * (up ? 1 : -1);
          if (lead < 0.3 * height) strays.push(`${arrow.dataset.attackArrow} chevrons: ${lead.toFixed(1)}px from the middle of a ${height.toFixed(0)}px card`);
        }
        // A card that stepped never lands on any other card of its seat, in front of it or behind: painted boxes, turned corners included.
        const cards = Array.from(area.querySelectorAll<HTMLElement>("[data-permanent-card]")).filter((card) => card.getBoundingClientRect().width > 0);
        const overlaps: string[] = [];
        // How deep two turned cards paint into each other, along the axis that parts them best: the boxes around them can touch
        // while the cards, corners included, stay clear.
        const shape = (card: HTMLElement) => {
          const box = card.getBoundingClientRect();
          const { a, b } = new DOMMatrixReadOnly(getComputedStyle(card).transform);
          const turn = Math.atan2(b, a), scale = box.width / (card.offsetWidth * Math.abs(Math.cos(turn)) + card.offsetHeight * Math.abs(Math.sin(turn)));
          return { x: box.left + box.width / 2, y: box.top + box.height / 2, w: card.offsetWidth * scale / 2, h: card.offsetHeight * scale / 2, turn };
        };
        const depth = (a: HTMLElement, b: HTMLElement) => {
          const one = shape(a), two = shape(b);
          return Math.min(...[one.turn, one.turn + Math.PI / 2, two.turn, two.turn + Math.PI / 2].map((axis) => {
            const reach = (s: typeof one) => s.w * Math.abs(Math.cos(axis - s.turn)) + s.h * Math.abs(Math.sin(axis - s.turn));
            return reach(one) + reach(two) - Math.abs((two.x - one.x) * Math.cos(axis) + (two.y - one.y) * Math.sin(axis));
          }));
        };
        for (const a of cards) {
          if (Math.abs(new DOMMatrixReadOnly(getComputedStyle(a).transform).f) < 0.5) continue;
          const ra = a.getBoundingClientRect();
          for (const b of cards) {
            if (a === b || a.contains(b) || b.contains(a)) continue;
            const rb = b.getBoundingClientRect();
            const across = Math.min(ra.right, rb.right) - Math.max(ra.left, rb.left);
            const down = Math.min(ra.bottom, rb.bottom) - Math.max(ra.top, rb.top);
            if (across > 1 && down > 1 && depth(a, b) > 1) overlaps.push(`${a.dataset.permanentCard} over ${b.dataset.permanentCard}: ${across.toFixed(0)}x${down.toFixed(0)}px`);
          }
        }
        // Each attacker takes the usual step, or what its seat's edge leaves (measured turned, short of the spring's overshoot).
        const full = window.innerHeight < 500 ? 12 : 30;
        const short: string[] = [];
        const edge = area.getBoundingClientRect();
        const toward = seat === 0 ? -1 : 1;
        for (const id of attackerIds) {
          const card = cards.find((entry) => entry.dataset.permanentCard === id);
          if (!card) {
            short.push(`card ${id}: not on the board`);
            continue;
          }
          let zoom = 1;
          for (let node: Element | null = card; node; node = node.parentElement) zoom *= Number(getComputedStyle(node).zoom) || 1;
          const step = new DOMMatrixReadOnly(getComputedStyle(card).transform).f;
          const box = card.getBoundingClientRect();
          const half = (card.offsetWidth * Math.sin(8 * Math.PI / 180) + card.offsetHeight * Math.cos(8 * Math.PI / 180)) * zoom / 2;
          const front = box.top + box.height / 2 - step * zoom + toward * half;
          const room = Math.max(0, toward > 0 ? edge.bottom - front : front - edge.top) / zoom;
          const expected = Math.min(full, Math.floor(Math.floor(room + 0.01) / peak));
          // A card in a line in front limits the step further, so only the unobstructed ones are held to it.
          const blocked = cards.some((other) => {
            const at = other.getBoundingClientRect();
            return other !== card && Math.min(at.right, box.right) - Math.max(at.left, box.left) >= 1 && toward * (at.top + at.height / 2 - (box.top + box.height / 2)) > half;
          });
          if (!blocked && Math.abs(step * toward - expected) > 1.5) short.push(`card ${id}: stepped ${(step * toward).toFixed(1)}px of ${expected}px (room ${room.toFixed(1)})`);
        }
        return { crossings, turned, slid, corner, overlaps, short, strays, arrows };
      }, { seat: attackingSeat, attackerIds, peak: springPeakMultiplier(PERMANENT_SPRING) });
      expect(seen.arrows, "each attacker shows its chevrons").toBeGreaterThanOrEqual(3);
      expect(seen.strays, "the chevrons lead out of their card, no further than its room").toEqual([]);
      // Serra Angel has vigilance and stays upright: the other two attackers turn.
      expect(seen.turned, "the tapped attackers are turned").toBeGreaterThanOrEqual(2);
      expect(seen.crossings.slice(0, 5)).toEqual([]);
      expect(seen.overlaps.slice(0, 5), "an attacker that stepped never lands on another card of its seat").toEqual([]);
      expect(seen.short, "each attacker steps as far as its seat allows").toEqual([]);
    });
  }
  });
}

// A card tapped on a board already on screen: the row's reserve on the line side is still there once the tap has added its own padding.
for (const [width, height] of [[1920, 1080], [1180, 820], [1440, 900]] as const) {
  test(`${width}x${height}: cards tapped live stay inside their own seat`, async ({ page }) => {
    await page.setViewportSize({ width, height });
    await loadSandbox(page, { seats: 2, layout: "focused", display: "art_crop", tapRotation: "mtga", creatures: 6, tapped: "none", motion: true });
    const card = page.getByTestId("player-area-0").locator(`[data-permanent-card="${viewerCreature(0)}"]`);
    const past = () => card.evaluate((el) => el.closest('[data-testid="player-area-0"]')!.getBoundingClientRect().top - el.getBoundingClientRect().top);
    const before = await past();
    expect(before, "the untapped card is inside its seat").toBeLessThanOrEqual(0.5);
    await tapThroughMenu(page, viewerCreature(0), "Tap");
    await expect(card).toHaveAttribute("data-tap-angle", "8");
    await page.waitForTimeout(1500);
    expect(await past(), "the turned corner stays on its own side of the line").toBeLessThanOrEqual(0.5);
  });
}

/** A frame of `followLunge`: `seat`, `obstacle` and `reach` as its callers read them, and `clip` for its closest `[data-card-swing-clip]`
 * scroller: `top` is `scroller.top - box.top` and `bottom` is `box.bottom - scroller.bottom` (positive passes an edge) and `shown` is
 * the share of the card's height between those edges (null in none). */
type LungeFrame = { seat: number; obstacle: number; reach: number; clip: { top: number; bottom: number; shown: number } | null };

/** Pick one of the viewer's creatures on a running declare-attackers board and follow its lunge, 40 ms at a time, on a controlled
 * clock. `pick` names which creature: one with nothing in front of it, one with a card of the next line over it, or the last one in
 * the row. `during` acts on the board while it winds up. Each frame says how far the leading edge has come toward the line (`reach`,
 * from the card's own transform, so a reflow does not count as motion), how far the box passes the seat's edge (`seat`) and how far
 * it reaches into a card in front (`obstacle`, -Infinity when none is), and how far the box passes its closest `[data-card-swing-clip]`
 * scroller's top and bottom edges (`clip`, null when it is in none). `headroom` pads the viewer's area from the line first: a front
 * row sits a few pixels from it, too few for a lunge that has to shorten mid-run to be told from one that does not. */
async function followLunge(page: Page, setup: Setup, pick: "front" | "rear" | "last", during?: (id: string, rest: Box) => Promise<void>, headroom = 0, every = 40) {
  await page.clock.install();
  await page.clock.resume();
  await loadBoard(page, { ...setup, declare: true });
  await expect(page.getByTestId("player-area-0")).toBeVisible();
  if (headroom) await page.addStyleTag({ content: `[data-testid="player-area-0"] { padding-top: ${headroom}px !important; }` });
  await page.waitForTimeout(3500);
  await page.clock.pauseAt(new Date((await page.evaluate(() => Date.now())) + 2000));
  const id = await page.evaluate((pick) => {
    const cards = Array.from(document.querySelectorAll<HTMLElement>('[data-testid="player-area-0"] [data-battlefield-row="creatures"] [data-permanent-card]')).filter((card) => card.getBoundingClientRect().width > 0);
    const inFront = (card: HTMLElement) => {
      const box = card.getBoundingClientRect();
      return cards.some((other) => {
        const at = other.getBoundingClientRect();
        return other !== card && Math.min(at.right, box.right) - Math.max(at.left, box.left) >= 1 && box.top + box.height / 2 - (at.top + at.height / 2) > box.height / 2;
      });
    };
    const card = pick === "last" ? cards.at(-1) : cards.find((entry) => inFront(entry) === (pick === "rear"));
    return card?.dataset.permanentCard ?? null;
  }, pick);
  expect(id, `a ${pick} creature is on the board`).not.toBeNull();
  const card = page.locator(`[data-testid="player-area-0"] [data-permanent-card="${id}"]`);
  // Where the card sits before it is picked: its slot.
  const rest = await card.evaluate((el) => {
    const { left, top, width } = el.getBoundingClientRect();
    return { left, top, width };
  });
  await card.evaluate((el) => (el as HTMLElement).click());
  const frames: LungeFrame[] = [];
  // 960 ms in frames of `every`; `during` acts 160 ms after the pick.
  for (let step = 0; step < 960 / every; step++) {
    await page.clock.runFor(every);
    if (step === 160 / every - 1) await during?.(id!, rest);
    frames.push(await page.evaluate((id) => {
      const area = document.querySelector('[data-testid="player-area-0"]')!;
      const self = area.querySelector<HTMLElement>(`[data-permanent-card="${id}"]`)!;
      const box = self.getBoundingClientRect();
      const matrix = new DOMMatrixReadOnly(getComputedStyle(self).transform);
      // "In front" is judged from the card's slot, so a card struck straight through still counts.
      const slot = box.top + box.height / 2 - matrix.m42;
      // So is its column: the card's own width. At its peak a lunge grows a few pixels past it on each side, beside a neighbour.
      const scale = Math.hypot(matrix.a, matrix.b);
      const middle = box.left + box.width / 2;
      const [left, right] = [middle - box.width / scale / 2, middle + box.width / scale / 2];
      const obstacle = Math.max(-Infinity, ...Array.from(area.querySelectorAll<HTMLElement>("[data-permanent-card]")).map((other) => {
        const next = Element.prototype.getBoundingClientRect.call(other);
        const ahead = other !== self && !self.contains(other) && !other.contains(self) && next.width > 0
          && Math.min(next.right, right) - Math.max(next.left, left) >= 1 && next.top + next.height / 2 < slot - box.height / 2;
        return ahead ? next.bottom - box.top : -Infinity;
      }));
      const reach = -matrix.m42 + (Math.hypot(matrix.a, matrix.b) - 1) * self.offsetHeight / 2;
      const scroller = self.closest<HTMLElement>("[data-card-swing-clip]")?.getBoundingClientRect() ?? null;
      const clip = scroller ? {
        top: scroller.top - box.top, bottom: box.bottom - scroller.bottom,
        shown: (Math.min(box.bottom, scroller.bottom) - Math.max(box.top, scroller.top)) / box.height,
      } : null;
      return { seat: area.getBoundingClientRect().top - box.top, obstacle, reach, clip };
    }, id!));
  }
  return frames;
}

type Box = { left: number; top: number; width: number };

/** A card-sized box `gap` in front of the attacker's slot, as a redraw would put a card there. */
async function intrude(page: Page, slot: Box, gap: number) {
  const placed = await page.evaluate(({ slot, gap }) => {
    const area = document.querySelector<HTMLElement>('[data-testid="player-area-0"]')!;
    const rest = document.createElement("div");
    rest.dataset.permanentCard = "intruder";
    // Fixed, so it moves nothing.
    Object.assign(rest.style, { position: "fixed", left: "0px", top: "0px", width: `${slot.width}px`, height: "40px", pointerEvents: "none" });
    area.append(rest);
    // A zoomed or transformed ancestor moves and scales a fixed box: read where its origin landed and place it from there.
    const origin = rest.getBoundingClientRect();
    const zoom = origin.width / slot.width;
    Object.assign(rest.style, { left: `${(slot.left - origin.left) / zoom}px`, top: `${(slot.top - gap - origin.top) / zoom - 40}px`, width: `${slot.width / zoom}px` });
    return rest.getBoundingClientRect().bottom;
  }, { slot, gap });
  expect(Math.abs(placed - (slot.top - gap)), "the box stands where it was meant to").toBeLessThan(1);
}

const worst = (frames: { seat: number; obstacle: number }[], key: "seat" | "obstacle") => Math.max(...frames.map((frame) => frame[key]));
const settled = (frames: { reach: number }[]) => frames.slice(-4).reduce((sum, frame) => sum + frame.reach, 0) / 4;
/** The order of a lunge: pulled back, then (never dipping back again) past where it comes to rest, then at rest. */
function expectStrike(frames: { reach: number }[]) {
  const rest = settled(frames);
  const back = frames.findIndex((frame) => frame.reach < -3);
  expect(back, "it pulls back").toBeGreaterThanOrEqual(0);
  const out = frames.findIndex((frame, index) => index > back && frame.reach > rest - 3);
  expect(out, "it comes forward again").toBeGreaterThan(back);
  expect(Math.max(...frames.slice(out).map((frame) => frame.reach)), "it strikes past where it comes to rest").toBeGreaterThan(rest + 1);
  expect(Math.min(...frames.slice(out).map((frame) => frame.reach)), "it does not wind up a second time").toBeGreaterThan(rest - 3);
  expect(Math.abs(frames.at(-1)!.reach - rest), "it has come to rest").toBeLessThan(1);
}
const lungeBoard = { seats: 2, layout: "focused", display: "art_crop", tapRotation: "mtga", tapped: "none", motion: true } as const;

// The lunge itself: it pulls back, strikes toward the line, and at no frame paints past the seat.
for (const [width, height] of [[1920, 1080], [1180, 820]] as const) {
  test(`${width}x${height}: a picked attacker's lunge strikes and stays inside their own seat`, async ({ page }) => {
    await page.setViewportSize({ width, height });
    const frames = await followLunge(page, { ...lungeBoard, creatures: 6 }, "front");
    expect(Math.min(...frames.map((frame) => frame.reach)), "it pulls back first").toBeLessThan(-3);
    expect(Math.max(...frames.map((frame) => frame.reach)), "it strikes toward the line").toBeGreaterThan(0.5);
    expect(worst(frames, "seat"), "the live lunge never passes the seat's edge").toBeLessThanOrEqual(0.5);
  });
}

test("375x812: a rear-line attacker's lunge stops at the card in front of it and stays inside their own seat", async ({ page }) => {
  await page.setViewportSize({ width: 375, height: 812 });
  const frames = await followLunge(page, { ...lungeBoard, creatures: 6 }, "rear");
  expect(frames.every((frame) => Number.isFinite(frame.obstacle)), "a card of the next line stays in front throughout").toBe(true);
  expect(Math.min(...frames.map((frame) => frame.reach)), "it pulls back").toBeLessThan(-3);
  expect(worst(frames, "obstacle"), "the live lunge never paints over the card in front").toBeLessThanOrEqual(0.5);
  expect(worst(frames, "seat"), "the live lunge never passes the seat's edge").toBeLessThanOrEqual(0.5);
});

// One reading of the seat per change of its layout, and the attack's own animation is no change.
// The row looks once more when a pick has settled, 900 ms on (useTiltClearance): one read a card, never one a frame.
test("1920x1080: a running lunge and its chevrons read no other card frame by frame", async ({ page }) => {
  await page.setViewportSize({ width: 1920, height: 1080 });
  await followLunge(page, { ...lungeBoard, creatures: 6 }, "front", (id) => page.evaluate((id) => {
    const seen = window as unknown as { reads: Record<string, number> };
    seen.reads = {};
    for (const card of Array.from(document.querySelectorAll<HTMLElement>('[data-testid="player-area-0"] [data-permanent-card]'))) {
      if (card.dataset.permanentCard === id) continue;
      card.getBoundingClientRect = () => {
        // framer-motion measures a card for its own layout animation when the card re-renders; the app's readings are what count.
        const stack = new Error().stack!;
        if (!stack.includes("ViewportBox")) seen.reads[card.dataset.permanentCard!] = (seen.reads[card.dataset.permanentCard!] ?? 0) + 1;
        return Element.prototype.getBoundingClientRect.call(card);
      };
    }
  }, id));
  const reads = await page.evaluate(() => (window as unknown as { reads: Record<string, number> }).reads);
  expect(Object.entries(reads).filter(([, count]) => count > 1), "cards read more than once from 160 ms to 960 ms").toEqual([]);
});

// An opponent's chevrons point down, over the corner their power and toughness sit in: the numbers are painted on top.
for (const [width, height] of [[1920, 1080], [390, 844]] as const) {
  test(`${width}x${height}: an attacker's power and toughness are painted over its chevrons`, async ({ page }) => {
    await page.setViewportSize({ width, height });
    await loadBoard(page, { seats: 2, layout: "focused", display: "art_crop", tapRotation: "mtga", creatures: 6, tapped: "none", motion: true, attackingSeat: 1 });
    const area = page.getByTestId("player-area-1");
    await expect(area.locator("[data-attack-arrow]")).toHaveCount(3);
    await page.waitForTimeout(2000);
    // The chevrons take no pointer, so a hit test would pass over them wherever they were painted.
    await page.addStyleTag({ content: "[data-attack-arrow], [data-attack-arrow] * { pointer-events: auto !important; }" });
    const seen = await area.evaluate((seat) => Array.from(seat.querySelectorAll("[data-attack-arrow]"), (arrow) => {
      const badge = arrow.closest("[data-permanent-card]")!.querySelector<HTMLElement>('[class*="-right-[3px]"]')!;
      const a = arrow.getBoundingClientRect();
      const b = badge.getBoundingClientRect();
      const left = Math.max(a.left, b.left), right = Math.min(a.right, b.right);
      const top = Math.max(a.top, b.top), bottom = Math.min(a.bottom, b.bottom);
      const hit = document.elementFromPoint((left + right) / 2, (top + bottom) / 2);
      return { overlaps: right - left >= 2 && bottom - top >= 2, badgeOnTop: badge.contains(hit) };
    }));
    expect(seen, "each chevron meets its card's numbers, which are on top").toEqual(Array.from({ length: 3 }, () => ({ overlaps: true, badgeOnTop: true })));
  });
}

// The room shrinks while the lunge is winding up: the same run goes on, and the rest of it fits the new room.
test("1920x1080: a card appearing in front mid wind-up holds the running lunge, which stays inside their own seat", async ({ page }) => {
  await page.setViewportSize({ width: 1920, height: 1080 });
  // 90 px of clearance for a full strike, of which the card that appears leaves 50: the full resting step and a strike past it.
  const frames = await followLunge(page, { ...lungeBoard, creatures: 6 }, "front", (_id, slot) => intrude(page, slot, 50), 90);
  const after = frames.slice(3);
  expect(after.every((frame) => Number.isFinite(frame.obstacle)), "the new card is in front").toBe(true);
  expectStrike(frames);
  expect(worst(after, "obstacle"), "the live lunge never paints over the card that appeared").toBeLessThanOrEqual(0.5);
  expect(worst(frames, "seat"), "the live lunge never passes the seat's edge").toBeLessThanOrEqual(0.5);
});

// A real reflow mid wind-up: the screen turns to a phone's width, the row wraps and the attacker ends up in a line behind another
// card. The same run goes on: it finishes its wind-up, strikes on its own schedule and stays inside its new room. Every card
// shrinks from 200 px to 59 px and slides to its new place, so bounds are judged from 440 ms, when the slide is over; a 9-power
// attacker strikes after that. The card that appears above holds a running lunge to new room with no slide in the way.
test("1920x1080 to 375x812 mid wind-up: a lunge whose row wraps goes on and strikes inside its new room", async ({ page }) => {
  await page.setViewportSize({ width: 1920, height: 1080 });
  // 120 px of clearance until the wrap, for the full strike a 9-power attacker asks for. After it the clearance goes (the phone's
  // row would have no height left for its second line) and the front line's cards stand 40 px further ahead, so that behind them
  // the attacker has room well past its resting step.
  const frames = await followLunge(page, { ...lungeBoard, creatures: 6, lastCreature: "yargle" }, "last", async (id) => {
    await page.addStyleTag({ content: `[data-testid="player-area-0"] { padding-top: 0px !important; }
      [data-testid="player-area-0"] [data-battlefield-row="creatures"] { overflow: visible !important; }
      [data-testid="player-area-0"] [data-battlefield-row="creatures"] [data-permanent-card]:not([data-permanent-card="${id}"]) { translate: 0 -40px; }` });
    await page.setViewportSize({ width: 375, height: 812 });
    // The board measures its rows and the card its room over the next frames.
    await page.clock.runFor(80);
  }, 120, 20);
  await expect(page.locator('[data-testid="player-area-0"] [data-permanent-card]').filter({ hasText: "Yargle" }), "the attacker is on the board").toHaveCount(1);
  // Frame `index` is taken (index + 1) * 20 ms after the pick, and 80 ms later still from the resize (index 7) on.
  const index = (ms: number) => (ms - 80) / 20 - 1;
  const reach = (from: number, to: number) => frames.slice(index(from), index(to) + 1).map((frame) => frame.reach);
  const rest = settled(frames);
  // A dropped lunge only slides to rest: it never pulls back again.
  expect(Math.min(...reach(380, 460)), "it is still winding up after the wrap").toBeLessThan(rest - 10);
  // A restarted lunge is still pulled back when the strike is due.
  expect(Math.max(...reach(500, 560)), "it comes forward on schedule").toBeGreaterThan(rest - 1);
  // A lunge that only returns from its wind-up to rest has not struck: with this much room ahead the strike shows past rest.
  expect(await page.locator('[data-testid="player-area-0"] [data-permanent-card]').filter({ hasText: "Yargle" }).evaluate((card) => {
    const box = card.getBoundingClientRect();
    return card.contains(document.elementFromPoint(box.left + box.width / 2, box.top + box.height / 2));
  }), "the wrapped attacker can be seen").toBe(true);
  expect(rest - frames.at(-1)!.obstacle, "there is room ahead well past the resting step").toBeGreaterThan(rest + 10);
  expect(Math.max(...reach(500, 660)), "it strikes past its resting step on schedule").toBeGreaterThan(rest + 5);
  expect(Math.min(...frames.slice(index(560)).map((frame) => frame.reach)), "it does not wind up a second time").toBeGreaterThan(rest - 3);
  const landed = frames.slice(index(440));
  expect(landed.every((frame) => Number.isFinite(frame.obstacle)), "a card is in front after the wrap").toBe(true);
  expect(worst(landed, "obstacle"), "the lunge never paints over the card now in front").toBeLessThanOrEqual(0.5);
  expect(worst(landed, "seat"), "the lunge never passes the seat's edge").toBeLessThanOrEqual(0.5);
});

// Red proofs: BattlefieldRow.tsx's data-expanded-groups on the fitted rows (the seat keeps its zoom after a regroup), the
// expanded unit's min-w-0 (the group cannot wrap and the seat shrinks to half), and a hand-opened group keeping the row (the
// eight-seat pane falls back to the pile and the expansion shows nothing).
const pileFace = (page: Page) => page.getByTestId("player-area-1").locator('[data-battlefield-row="creatures"] [data-permanent-card]').first()
  .evaluate((card) => Math.round(card.getBoundingClientRect().width));
const loadPileBoard = async (page: Page, seats: number) => {
  await page.setViewportSize({ width: 768, height: 1024 });
  await loadBoard(page, { seats, layout: "split", display: "art_crop", tapRotation: "mtga", creatures: 4, tapped: "none", extras: { group: "staggered", commander: true } });
  // The seat has taken its fitted size once two looks a second apart agree.
  let last = -1;
  await expect.poll(async () => {
    const now = await pileFace(page);
    const same = now === last;
    last = now;
    return same;
  }, { intervals: [1_000], timeout: 20_000 }).toBe(true);
  return last;
};

test("768x1024 split, six seats: an expanded pile wraps at a readable size, and regrouping takes the seat's size back", async ({ page }) => {
  const grouped = await loadPileBoard(page, 6);
  const pane = page.getByTestId("player-area-1");
  await pane.getByRole("button", { name: /^Expand .* group$/ }).first().click();
  const collapse = pane.getByRole("button", { name: /^Collapse .* group$/ }).first();
  await expect(collapse).toBeVisible();
  await expect.poll(() => pileFace(page), "main draws these at 59px").toBeGreaterThanOrEqual(55);
  await collapse.click();
  await expect(pane.getByRole("button", { name: /^Expand .* group$/ }).first()).toBeVisible();
  await expect.poll(() => pileFace(page)).toBeGreaterThanOrEqual(grouped - 1);
});

// Red proof: the scroller's edge in freeAttackRoom (attackSlide.ts) for an opponent's own row that scrolls (BattlefieldRow's ordinary
// row, once a pile is opened). Without it the attacker steps down past the row's bottom edge, which cuts it off, toward the seat's edge
// a few px further; with it, the row's
// bottom edge holds it. The failure messages carry the row, seat and card numbers so a board whose layout differs is easy to fix.
test("768x640 split, four seats: an attacker in an opponent's opened scrolling row stops at the row's bottom edge", async ({ page }) => {
  // Every creature of seat 1 that can attack does, so that the opened row's last line holds attackers, with nothing below them but the row's edge.
  const setup: Setup = { seats: 4, layout: "split", display: "art_crop", tapRotation: "mtga", creatures: 10, tapped: "none", motion: true, attackingSeat: 1, extras: { group: "staggered", copies: 12 } };
  const state = boardState(setup);
  const creatures = Object.values(state.objects).filter((object) => object.controller === 1 && object.zone === "Battlefield" && object.card_types.core_types.includes("Creature"));
  const attacking = creatures.filter((creature) => !DEFENDERS.has(creature.name));
  for (const creature of attacking) Object.assign(creature, { tapped: creature.name !== "Serra Angel" });
  Object.assign(state, { combat: { ...state.combat!, attackers: attacking.map((creature) => ({ object_id: creature.id, defending_player: 0, attack_target: { type: "Player", data: 0 }, band_id: null })) } });
  await page.setViewportSize({ width: 768, height: 1024 });
  await loadBoard(page, setup, state);
  const pane = page.getByTestId("player-area-1");
  // Open the attackers' pile with its own control. A DOM click: the badge can sit under a neighbour in a narrow pane.
  const expand = pane.getByRole("button", { name: /^Expand .* group$/ }).first();
  await expect(expand, "seat 1's pile offers its expand control").toBeVisible();
  await expand.evaluate((button) => (button as HTMLElement).click());
  const row = pane.locator('[data-battlefield-row="creatures"]');
  await expect(pane.getByRole("button", { name: /^Collapse .* group$/ }).first()).toBeVisible();
  // The opened row stays in the row when the window gets shorter, and then no longer fits.
  await page.setViewportSize({ width: 768, height: 640 });
  await expect.poll(() => row.evaluate((el) => getComputedStyle(el).overflowY), "the opened row scrolls itself (overflowY)").toBe("auto");
  const overflow = await row.evaluate((el) => ({ scrollHeight: el.scrollHeight, clientHeight: el.clientHeight }));
  expect(overflow.scrollHeight, `the opened row overflows (scrollHeight ${overflow.scrollHeight}, clientHeight ${overflow.clientHeight})`)
    .toBeGreaterThan(overflow.clientHeight);
  await expect(row.locator("[data-attack-arrow]").first(), "seat 1's attackers are in the opened row").toBeVisible();
  // Let the expanded cards and their springs come to rest before measuring their slots.
  const still = (id?: string) => page.evaluate(async (id) => {
    const row = document.querySelector<HTMLElement>('[data-testid="player-area-1"] [data-battlefield-row="creatures"]')!;
    const cards = id === undefined
      ? Array.from(row.querySelectorAll<HTMLElement>("[data-permanent-card]"))
      : [row.querySelector<HTMLElement>(`[data-permanent-card="${id}"]`)!];
    let last = "";
    let steps = 0;
    for (let frames = 0; steps < 30 && frames < 600; frames++) {
      await new Promise((resolve) => requestAnimationFrame(resolve));
      const now = cards.map((card) => {
        const box = card.getBoundingClientRect();
        return `${box.top.toFixed(1)},${box.bottom.toFixed(1)}`;
      }).join(";");
      steps = now === last ? steps + 1 : 0;
      last = now;
    }
    if (steps < 30) throw new Error("the cards did not come to rest within 600 frames");
  }, id);
  await still();
  // Pick the attacker that can be the row's last visible line and scroll it there: its slot bottom sits 1 px inside the row's bottom
  // edge, its next card below stays beyond that edge, and it then has room to step past the edge without the row's own limit.
  const picked = await page.evaluate(() => {
    const seat = document.querySelector<HTMLElement>('[data-testid="player-area-1"]')!;
    const row = seat.querySelector<HTMLElement>('[data-battlefield-row="creatures"]')!;
    const rowBox = row.getBoundingClientRect();
    // Screen px per CSS px inside the seat (a fitted seat is zoomed), and the row's visible client box on screen.
    const zoom = row.offsetHeight > 0 ? rowBox.height / row.offsetHeight : 1;
    const bottom = rowBox.top + (row.clientTop + row.clientHeight) * zoom;
    const cards = Array.from(seat.querySelectorAll<HTMLElement>("[data-permanent-card]"));
    const attackers = Array.from(row.querySelectorAll<HTMLElement>("[data-attack-arrow]"), (arrow) => arrow.closest<HTMLElement>("[data-permanent-card]")!);
    const read = (card: HTMLElement) => {
      const box = card.getBoundingClientRect();
      // The card's slot: its turned box without the step its own transform takes toward the line.
      const transform = getComputedStyle(card).transform;
      const step = (transform && transform !== "none" ? new DOMMatrixReadOnly(transform).m42 : 0) * zoom;
      const slot = { top: box.top - step, bottom: box.bottom - step, left: box.left, right: box.right };
      // The painted top of the nearest card below it that overlaps it sideways: the attacker's limit without the row's edge.
      const below = cards.reduce((nearest, other) => {
        if (other === card || other.contains(card) || card.contains(other)) return nearest;
        const at = other.getBoundingClientRect();
        if (Math.min(at.right, slot.right) - Math.max(at.left, slot.left) < 1) return nearest;
        if (at.top + at.height / 2 <= box.top + box.height / 2) return nearest;
        return Math.min(nearest, at.top);
      }, Infinity);
      return { id: card.dataset.permanentCard!, slot, below, gap: below - slot.bottom };
    };
    const maxScroll = row.scrollHeight - row.clientHeight;
    const candidates = attackers.map(read)
      .sort((a, b) => b.slot.bottom - a.slot.bottom)
      .map((entry) => ({ ...entry, scrollTop: row.scrollTop + (entry.slot.bottom - bottom + 1) / zoom }));
    const pick = candidates.find((entry) => entry.scrollTop >= -0.5 && entry.scrollTop <= maxScroll + 0.5 && entry.gap >= 5) ?? candidates[0];
    row.scrollTop = Math.min(maxScroll, Math.max(0, pick.scrollTop));
    return {
      id: pick.id,
      maxScroll,
      attackers: candidates.map(({ id, slot, below, gap, scrollTop }) => ({
        id, slotTop: slot.top, slotBottom: slot.bottom, below, gap, scrollTop,
      })),
    };
  });
  await still(picked.id);
  const final = await page.evaluate((id) => {
    const seat = document.querySelector<HTMLElement>('[data-testid="player-area-1"]')!;
    const row = seat.querySelector<HTMLElement>('[data-battlefield-row="creatures"]')!;
    const card = row.querySelector<HTMLElement>(`[data-permanent-card="${id}"]`)!;
    const rowBox = row.getBoundingClientRect();
    const zoom = row.offsetHeight > 0 ? rowBox.height / row.offsetHeight : 1;
    const clientTop = rowBox.top + row.clientTop * zoom;
    const clientBottom = rowBox.top + (row.clientTop + row.clientHeight) * zoom;
    const box = card.getBoundingClientRect();
    const transform = getComputedStyle(card).transform;
    const step = (transform && transform !== "none" ? new DOMMatrixReadOnly(transform).m42 : 0) * zoom;
    const nextTop = Array.from(seat.querySelectorAll<HTMLElement>("[data-permanent-card]")).reduce((nearest, other) => {
      if (other === card || other.contains(card) || card.contains(other)) return nearest;
      const at = other.getBoundingClientRect();
      if (Math.min(at.right, box.right) - Math.max(at.left, box.left) < 1) return nearest;
      if (at.top + at.height / 2 <= box.top + box.height / 2) return nearest;
      return Math.min(nearest, at.top);
    }, Infinity);
    return {
      arrow: card.querySelector("[data-attack-arrow]") !== null,
      overflowY: getComputedStyle(row).overflowY,
      scrollHeight: row.scrollHeight,
      clientHeight: row.clientHeight,
      rowTop: rowBox.top,
      rowBottom: rowBox.bottom,
      clientTop,
      clientBottom,
      seatBottom: seat.getBoundingClientRect().bottom,
      cardTop: box.top,
      cardBottom: box.bottom,
      slotBottom: box.bottom - step,
      nextTop,
      step,
      scrollTop: row.scrollTop,
    };
  }, picked.id);
  const where = `row ${final.rowTop.toFixed(1)}..${final.rowBottom.toFixed(1)} (client ${final.clientTop.toFixed(1)}..${final.clientBottom.toFixed(1)}, `
    + `scrollTop ${final.scrollTop.toFixed(1)}, scrollHeight ${final.scrollHeight}, clientHeight ${final.clientHeight}), `
    + `seat bottom ${final.seatBottom.toFixed(1)}, card ${final.cardTop.toFixed(1)}..${final.cardBottom.toFixed(1)} `
    + `(slot bottom ${final.slotBottom.toFixed(1)}, step ${final.step.toFixed(1)}), next card top ${final.nextTop.toFixed(1)}, `
    + `attackers ${JSON.stringify(picked.attackers)}`;
  expect(final.arrow, `the picked card ${picked.id} is an attacker: ${where}`).toBe(true);
  expect(final.overflowY, `the opened row scrolls itself: ${where}`).toBe("auto");
  expect(final.scrollHeight, `the opened row really overflows: ${where}`).toBeGreaterThan(final.clientHeight);
  // Without the row's edge the step would have this much room, to the seat's edge or the next card: enough to pass the row's edge by
  // well over the 1 px allowed below.
  expect(Math.min(final.seatBottom, final.nextTop) - final.slotBottom, `there is room past the row's edge: ${where}`).toBeGreaterThanOrEqual(4);
  expect(final.nextTop, `no card below is nearer than the row's bottom edge: ${where}`).toBeGreaterThan(final.clientBottom + 1);
  expect(final.slotBottom, `attacker ${picked.id} is in the row's last visible line: ${where}`).toBeGreaterThanOrEqual(final.clientBottom - 2);
  expect(final.slotBottom, `attacker ${picked.id}'s slot is inside the row's bottom edge: ${where}`).toBeLessThanOrEqual(final.clientBottom + 0.5);
  expect(final.cardBottom - final.clientBottom, `attacker ${picked.id} passes the row's bottom edge by ${(final.cardBottom - final.clientBottom).toFixed(1)}px: ${where}`)
    .toBeLessThanOrEqual(1);
});

test("768x1024 split, eight seats: an expanded pile stays in the row, and regrouping takes the seat's size back", async ({ page }) => {
  const grouped = await loadPileBoard(page, 8);
  const pane = page.getByTestId("player-area-1");
  const faces = pane.locator('[data-battlefield-row="creatures"] [data-permanent-card]');
  const before = await faces.count();
  await pane.getByRole("button", { name: /^Expand .* group$/ }).first().click();
  const collapse = pane.getByRole("button", { name: /^Collapse .* group$/ }).first();
  await expect(collapse).toBeVisible();
  expect(await faces.count(), "every card of the pile is in the row").toBeGreaterThanOrEqual(before);
  await expect(page.getByRole("dialog")).toHaveCount(0);
  await expect.poll(() => pileFace(page), "main draws these at 53px").toBeGreaterThanOrEqual(48);
  await collapse.click();
  await expect(pane.getByRole("button", { name: /^Expand .* group$/ }).first()).toBeVisible();
  await expect.poll(() => pileFace(page)).toBeGreaterThanOrEqual(grouped - 1);
});

// A pile in a pane too narrow or too short for a card beside its button: red proofs are BattlefieldRow.tsx's `stacked` on a
// tablet (the card shrinks to nothing and the label is cut) and its `buttonOnly` threshold on a phone (an unreadable card).
for (const [width, height, seats] of [[568, 320, 4], [768, 1024, 8]] as const) {
  test(`${width}x${height} ${seats} seats split: every opposing pile's button reads whole and its card can be read`, async ({ page }) => {
    await page.setViewportSize({ width, height });
    await loadBoard(page, { seats, layout: "split", display: "art_crop", tapRotation: "mtga", creatures: 8, tapped: "none" });
    for (let seat = 1; seat < seats; seat++) {
      const area = page.getByTestId(`player-area-${seat}`);
      const launcher = area.locator("[data-creature-pile-launcher]");
      await expect(launcher).toBeVisible();
      await expect.poll(() => launcher.evaluate((button) => button.scrollWidth - button.clientWidth), "the button's text is whole").toBeLessThanOrEqual(1);
      await expect.poll(() => area.locator('[data-battlefield-row="creatures"] [data-permanent-card]').evaluateAll((cards) => cards
        .map((card) => Math.round(card.getBoundingClientRect().height)).filter((face) => face < 43)), "no card too small to read").toEqual([]);
    }
  });
}

// Red proof: BattlefieldZoneOverflow.tsx's scrollFallback (without it your own eight creatures go behind one pile card).
for (const [width, height] of [[375, 812], [390, 844]] as const) {
  test(`${width}x${height} 4 seats split: your own creatures stay on the table and scroll, opponents' are piled`, async ({ page }) => {
    await page.setViewportSize({ width, height });
    await loadBoard(page, { seats: 4, layout: "split", display: "art_crop", tapRotation: "mtga", creatures: 8, tapped: "none" });
    const own = page.getByTestId("player-area-0");
    await expect(own.locator('[data-pile-layout="scroll"]')).toBeVisible();
    await expect(own.locator('[data-card-swing-clip] [data-battlefield-row="creatures"] [data-permanent-card]')).toHaveCount(8);
    const scroll = own.locator("[data-card-swing-clip]");
    await expect.poll(() => scroll.evaluate((box) => box.scrollHeight - box.clientHeight), "the rows below the fold are reached by scrolling").toBeGreaterThan(0);
    await expect(page.getByTestId("player-area-1").locator("[data-creature-pile-launcher]")).toBeVisible();
  });
}

// Red proof: the scroller's edge in freeAttackRoom (attackSlide.ts). Without it the attackers step out of the grid's top and lose their upper half.
for (const [width, height] of [[375, 812], [390, 844]] as const) {
  test(`${width}x${height} 4 seats split: attackers in your scrolling creature grid are not cut off at its top`, async ({ page }) => {
    await page.setViewportSize({ width, height });
    await loadBoard(page, { seats: 4, layout: "split", display: "art_crop", tapRotation: "mtga", creatures: 8, tapped: "none", motion: true, attackingSeat: 0 });
    const scroll = page.getByTestId("player-area-0").locator('[data-pile-layout="scroll"] [data-card-swing-clip]');
    await expect(scroll.locator("[data-attack-arrow]").first()).toBeVisible();
    // The attackers are sorted to the first line. They are followed until they have stood still for half a second.
    const cut = await scroll.evaluate(async (grid) => {
      const attackers = Array.from(grid.querySelectorAll("[data-attack-arrow]"), (arrow) => arrow.closest("[data-permanent-card]")!);
      let last = "";
      let worst = -Infinity;
      for (let still = 0, frame = 0; still < 30 && frame < 600; frame++) {
        await new Promise((resolve) => requestAnimationFrame(resolve));
        const top = grid.getBoundingClientRect().top;
        const tops = attackers.map((card) => top - card.getBoundingClientRect().top);
        worst = Math.max(worst, ...tops);
        const now = tops.map((each) => each.toFixed(1)).join();
        still = now === last ? still + 1 : 0;
        last = now;
      }
      return { attackers: attackers.length, scrolled: grid.scrollTop, worst };
    });
    expect(cut.attackers).toBe(3);
    expect(cut.scrolled).toBe(0);
    expect(cut.worst, "px of an attacker above the grid's top edge").toBeLessThanOrEqual(1);
  });
}

// Red proof: the same scroller's edge for a lunge picked in the viewer's scrolling creature grid (followLunge's `clip`). Without it
// the picked attacker steps up out of the grid's top and is cut off there; with it, the lunge only pulls back and returns to its slot.
// Both of the grid's edges are read on every sampled frame (every 40 ms). The boards have a grid taller than a card while the attackers
// are being chosen; on a phone it is a few px high then and shows no creature at all.
for (const [width, height, creatures] of [[768, 1024, 40], [700, 900, 24]] as const) {
  test(`${width}x${height} 4 seats split: a picked attacker's lunge in your scrolling creature grid stays inside it`, async ({ page }) => {
    await page.setViewportSize({ width, height });
    const setup = { seats: 4, layout: "split", display: "art_crop", tapRotation: "mtga", creatures, tapped: "none", motion: true } as const;
    const grid = page.getByTestId("player-area-0").locator('[data-pile-layout="scroll"] [data-card-swing-clip]');
    let inGrid = false;
    const frames = await followLunge(page, setup, "front", async (id) => {
      inGrid = await grid.evaluate((box, id) => box.contains(document.querySelector(`[data-testid="player-area-0"] [data-permanent-card="${id}"]`)), id);
    });
    expect(inGrid, "the picked attacker is in the scrolling grid").toBe(true);
    expect(frames.every((frame) => frame.clip !== null), "the picked card is in the grid on every frame").toBe(true);
    // Without this, edges read on a grid that shows nothing would say nothing.
    expect(Math.min(...frames.map((frame) => frame.clip!.shown)), "at least half of the card's height is inside the grid on every frame").toBeGreaterThanOrEqual(0.5);
    const scroll = await grid.evaluate((box) => ({ scrollHeight: box.scrollHeight, clientHeight: box.clientHeight, scrollTop: box.scrollTop }));
    expect(scroll.scrollHeight, `the grid really scrolls (scrollHeight ${scroll.scrollHeight}, clientHeight ${scroll.clientHeight})`).toBeGreaterThan(scroll.clientHeight);
    expect(scroll.scrollTop, "the grid is not scrolled").toBe(0);
    expect(Math.min(...frames.map((frame) => frame.reach)), "the lunge runs: it pulls back, the wind-up keeping its full length with no room").toBeLessThan(-3);
    const past = Math.max(...frames.map((frame) => frame.clip!.top));
    expect(past, `px of the attacker above the grid's top edge (per frame: ${frames.map((frame) => frame.clip!.top.toFixed(1)).join(", ")})`).toBeLessThanOrEqual(1);
    expect(Math.max(...frames.map((frame) => frame.clip!.bottom)), "px of the attacker below the grid's bottom edge").toBeLessThanOrEqual(1);
    expect(Math.abs(settled(frames)), "it comes back to its slot").toBeLessThan(3);
  });
}

// Every counted shelf uses the same on-face badge, including the viewer's bottom row.
for (const display of ["art_crop", "full_card"] as const) {
  for (const [width, height, seats, layout] of [[1920, 1080, 2, "focused"], [1024, 768, 2, "focused"], [1920, 1080, 4, "split"]] as const) {
    test(`${width}x${height}, ${seats} seats, ${display}: each count fits its first face with a 4px inset`, async ({ page }) => {
      await page.setViewportSize({ width, height });
      const setup = { seats, layout, display, tapRotation: "mtga", tapped: "none", creatures: 1 } as const;
      const state = boardState({ ...setup, extras: { moreArtifacts: 5, moreLands: 10 } });
      for (const object of Object.values(state.objects)) object.counters = {};
      // Five Savannah Lions a seat: a counted pile of creatures.
      for (let seat = 0; seat < seats; seat++) for (let copy = 0; copy < 5; copy++) {
        const lion = boardObject("savannah lions", 6000 + seat * 10 + copy, seat, { tapped: false });
        state.objects[lion.id] = lion;
        state.battlefield.push(lion.id);
      }
      await loadBoard(page, setup, state);
      for (const seat of [0, 1]) {
        const counts = page.getByTestId(`player-area-${seat}`).getByRole("button", { name: /^Expand .* group$/ });
        await expect(counts, `seat ${seat}: one pile of creatures, one of artifacts and two of lands`).toHaveCount(4);
        const { problems, besideAnother } = await counts.evaluateAll((badges) => {
          let besideAnother = 0;
          const problems = badges.flatMap((badge) => {
            const name = badge.getAttribute("aria-label");
            const at = badge.getBoundingClientRect();
            const out: string[] = [];
            if (!/^×\d+$/.test(badge.textContent ?? "")) out.push(`${name}: count has no × prefix`);
            const overlaps = (box: DOMRect) => Math.min(at.right, box.right) - Math.max(at.left, box.left) > 0.5
              && Math.min(at.bottom, box.bottom) - Math.max(at.top, box.top) > 0.5;
            for (let node = badge.parentElement; node; node = node.parentElement) {
              const { overflowX, overflowY } = getComputedStyle(node);
              const edge = node.getBoundingClientRect();
              if (overflowY !== "visible" && (edge.top - at.top > 0.5 || at.bottom - edge.bottom > 0.5)) out.push(`${name}: cut at the top or bottom of its row`);
              if (overflowX !== "visible" && (edge.left - at.left > 0.5 || at.right - edge.right > 0.5)) out.push(`${name}: cut at the side of its row`);
            }
            const card = badge.parentElement?.querySelector<HTMLElement>("[data-permanent-count-anchor]");
            if (!card) return [...out, `${name}: no counted face`];
            const row = card.closest("[data-battlefield-row]")!;
            const face = card.getBoundingClientRect();
            const inset = 4 * card.currentCSSZoom;
            if (Math.abs(at.left - face.left - inset) > 0.75 || Math.abs(at.top - face.top - inset) > 0.75
              || at.right > face.right + 0.5 || at.bottom > face.bottom + 0.5) {
              out.push(`${name}: badge is not fully inside the first face with a 4px inset`);
            }
            for (const other of Array.from(row.querySelectorAll("[data-permanent-card]"))) {
              const box = other.getBoundingClientRect();
              if (box.left >= face.left - 0.5) continue;
              if (box.bottom > face.top && box.top < face.bottom) besideAnother += 1;
              if (overlaps(box)) out.push(`${name}: overlaps a face to the left`);
            }
            for (const counter of Array.from(card.querySelectorAll(".top-0\\.5.right-0\\.5 > *"))) {
              const box = counter.getBoundingClientRect();
              if (box.width > 0 && overlaps(box)) out.push(`${name}: over a counter`);
            }
            const pt = card.querySelector("[data-permanent-pt]");
            if (pt && overlaps(pt.getBoundingClientRect())) out.push(`${name}: over power and toughness`);
            return out;
          });
          return { problems, besideAnother };
        });
        expect(problems, `seat ${seat}`).toEqual([]);
        expect(besideAnother, `seat ${seat}: fixture includes a card to the left of a count`).toBeGreaterThan(0);
      }

      const sizes = await page.locator(".permanent-count-badge:visible").evaluateAll((badges) =>
        badges.filter((badge) => !badge.closest("[data-seat-held]")).map((badge) => {
          const face = badge.closest(".permanent-count-slot")!.querySelector(".permanent-card-counted")!;
          const { width, height } = badge.getBoundingClientRect();
          const style = getComputedStyle(badge);
          return {
            name: badge.getAttribute("aria-label") ?? badge.textContent,
            faceHeight: face.getBoundingClientRect().height,
            height,
            width,
            textHeight: parseFloat(style.fontSize) * badge.currentCSSZoom,
            scale: Number(style.getPropertyValue("--screen-scale")),
          };
        }));
      expect(sizes.length).toBeGreaterThanOrEqual(8);
      for (const size of sizes) {
        const { name, faceHeight, height, width, textHeight, scale } = size;
        if (display === "full_card") {
          const mainHeight = Math.max(14 * scale, Math.min(28 * scale, faceHeight * 0.13));
          // These cases use a mouse: the full-card cap is the only extra limit.
          expect(Math.abs(height - Math.min(mainHeight, 20 * scale)), `${name}: height for its face`).toBeLessThanOrEqual(0.5);
          expect(width, `${name}: at least as wide as it is tall`).toBeGreaterThanOrEqual(height - 0.5);
          expect(Math.abs(textHeight - height / 2), `${name}: text at half height`).toBeLessThanOrEqual(0.25);
        } else {
          expect(Math.abs(height - 20 * scale), `${name}: unconstrained art-crop height`).toBeLessThanOrEqual(0.5);
          expect(Math.abs(textHeight - 10 * scale), `${name}: art-crop text size`).toBeLessThanOrEqual(0.25);
        }
      }
      if (display === "full_card") {
        const equalFaces = sizes.flatMap((badge, i) => sizes.slice(i + 1)
          .filter((other) => Math.abs(other.faceHeight - badge.faceHeight) <= 0.5)
          .map((other) => Math.abs(other.height - badge.height)));
        expect(equalFaces.length, "the fixture includes equally tall faces").toBeGreaterThan(0);
        expect(Math.max(...equalFaces), "counts on equally tall faces have equal heights").toBeLessThanOrEqual(0.5);
      }
    });
  }
}

// An opponent's fitted creature pile shows just the whole pile's ×total at the front card.
// The drawer keeps the front group's own count.
const PILE_FRONT_LIONS = 5;
const PILE_FRONT_OTHER: Key[] = ["serra angel", "grizzly bears", "llanowar elves", "birds of paradise", "elvish mystic", "wall of omens", "mother of runes"];
const PILE_FRONT_COPIES = 12;
const PILE_FRONT_TOTAL = PILE_FRONT_LIONS + PILE_FRONT_OTHER.length * PILE_FRONT_COPIES;
for (const [width, height, hasTouch] of [[1024, 768, false], [1920, 1080, false], [1366, 1024, true]] as const) {
  test.describe(`${width}x${height} ${hasTouch ? "touch" : "mouse"}`, () => {
    test.use({ hasTouch });
    test(`${width}x${height}: the folded front shows just the row total; its own count is in the drawer`, async ({ page }) => {
      await page.setViewportSize({ width, height });
      const setup = { seats: 4, layout: "split", display: "art_crop", tapRotation: "mtga", creatures: 0 } as const;
      const state = boardState(setup);
      let id = 4000;
      const add = (key: Key, owner: number, overrides: Record<string, unknown> = {}) => {
        const object = boardObject(key, id++, owner, overrides);
        state.objects[object.id] = object;
        state.battlefield.push(object.id);
        return object;
      };
      for (const seat of [1, 2, 3]) {
        // Five identical untapped Savannah Lions make a counted pile; counter-distinguished copies of other creatures make
        // every other group distinct, crowding the row into the fitted pile layout.
        for (let copy = 0; copy < PILE_FRONT_LIONS; copy++) add("savannah lions", seat, { tapped: false });
        for (const key of PILE_FRONT_OTHER) for (let copy = 0; copy < PILE_FRONT_COPIES; copy++) add(key, seat, { tapped: false, counters: { P1P1: copy + 1 } });
      }
      await loadBoard(page, setup, state);
      for (const seat of [1, 2, 3]) {
        const area = page.getByTestId(`player-area-${seat}`);
        const row = area.locator('[data-battlefield-row="creatures"][data-pile-layout]');
        await expect(row, `seat ${seat}: the creatures fall back to the fitted pile layout`).toBeVisible();
        await expect(row, `seat ${seat}: the pile sits beside or above its controls`).toHaveAttribute("data-pile-layout", /^(beside|stacked)$/);
        const total = row.locator("[data-permanent-count]");
        await expect(total, `seat ${seat}: the front card draws one badge`).toHaveCount(1);
        await expect(total, `seat ${seat}: the total counts every creature`).toHaveText(`×${PILE_FRONT_TOTAL}`);
        const geometry = await total.evaluate((badge) => {
          const card = badge.previousElementSibling!.getBoundingClientRect();
          const box = badge.getBoundingClientRect();
          return {
            topInset: box.top - card.top,
            leftInset: box.left - card.left,
            rightInset: card.right - box.right,
            bottomInset: card.bottom - box.bottom,
            centerOffsetX: (box.left + box.right - card.left - card.right) / 2,
            centerOffsetY: (box.top + box.bottom - card.top - card.bottom) / 2,
          };
        });
        expect(geometry.topInset, `seat ${seat}: badge inside the top edge`).toBeGreaterThanOrEqual(-0.5);
        expect(geometry.leftInset, `seat ${seat}: badge inside the left edge`).toBeGreaterThanOrEqual(-0.5);
        expect(geometry.rightInset, `seat ${seat}: badge inside the right edge`).toBeGreaterThanOrEqual(0);
        expect(geometry.bottomInset, `seat ${seat}: badge inside the bottom edge`).toBeGreaterThanOrEqual(0);
        expect(geometry.centerOffsetX, `seat ${seat}: badge center left of card center`).toBeLessThan(0);
        expect(geometry.centerOffsetY, `seat ${seat}: badge center above card center`).toBeLessThan(0);
        if (hasTouch) await total.tap();
        else await total.click();
        const drawer = page.getByRole("dialog", { name: `Creatures (${PILE_FRONT_TOTAL})` });
        await expect(drawer.getByRole("button", { name: "Expand Savannah Lions group" })).toHaveText(`×${PILE_FRONT_LIONS}`);
        await page.keyboard.press("Escape");
        await expect(drawer).not.toBeVisible();
      }
    });
  });
}

for (const input of ["mouse", "touch"] as const) {
  test.describe(`a tap on an attached Equipment still reaches its card (${input})`, () => {
    test.use({ hasTouch: input === "touch" });
    test(`a tap on an attached Equipment still reaches its card (${input})`, async ({ page }) => {
      await page.setViewportSize({ width: 1366, height: 1024 });
      await loadBoard(page, { seats: 3, layout: "split", display: "art_crop", tapRotation: "mtga", creatures: 4, tapped: "none", equipment: 2 });
      await page.waitForTimeout(5000);
      await expect(page.locator("[data-seat-hold]")).toHaveCount(0);

      const hostSelector = "[data-permanent-card]:has([data-attach-peek])";
      const viewerHosts = page.getByTestId("player-area-0").locator(hostSelector);
      const host = (await viewerHosts.count()) > 0
        ? viewerHosts.first()
        : page.locator(`[data-testid^="player-area-"]:not([data-testid="player-area-0"]) ${hostSelector}`).first();
      await host.click({ force: true });
      await page.waitForTimeout(1500);

      const at = await page.evaluate(() => {
        const attachments = Array.from(document.querySelectorAll("[data-attach-peek] [data-permanent-card]"));
        for (const attachment of attachments) {
          const host = attachment.closest("[data-attach-peek]")?.closest("[data-permanent-card]");
          if (!host) continue;
          const rect = attachment.getBoundingClientRect();
          const cols = 12;
          const rows = 12;
          for (let c = cols - 1; c >= 0; c--) {
            for (let r = 0; r < rows; r++) {
              const x = rect.left + ((c + 0.5) / cols) * rect.width;
              const y = rect.top + ((r + 0.5) / rows) * rect.height;
              if (x < 0 || y < 0 || x >= window.innerWidth || y >= window.innerHeight) continue;
              const hit = document.elementFromPoint(x, y);
              if (!hit || hit.closest("[data-permanent-card]") !== attachment) continue;
              const seen = { hostPointerUp: 0, attachmentPointerUp: 0, hostClick: 0, attachmentClick: 0 };
              Reflect.set(window, "tapSeen", seen);
              const landsOn = (event: Event, card: Element) => event.target instanceof Element && event.target.closest("[data-permanent-card]") === card;
              host.addEventListener("pointerup", (event) => { if (landsOn(event, host)) seen.hostPointerUp += 1; });
              attachment.addEventListener("pointerup", (event) => { if (landsOn(event, attachment)) seen.attachmentPointerUp += 1; });
              host.addEventListener("click", (event) => { if (landsOn(event, host)) seen.hostClick += 1; });
              attachment.addEventListener("click", (event) => { if (landsOn(event, attachment)) seen.attachmentClick += 1; });
              return { x, y };
            }
          }
        }
        throw new Error("no point on an attached Equipment");
      });

      if (input === "touch") await page.touchscreen.tap(at.x, at.y);
      else await page.mouse.click(at.x, at.y);
      await page.waitForTimeout(700);

      const seen: unknown = await page.evaluate(() => Reflect.get(window, "tapSeen"));
      expect(seen).toEqual(input === "mouse"
        ? { hostPointerUp: 1, attachmentPointerUp: 0, hostClick: 1, attachmentClick: 0 }
        : { hostPointerUp: 1, attachmentPointerUp: 0, hostClick: 0, attachmentClick: 1 });
    });
  });
}

// Every control in a seat still gets its tap: the seat guard refuses a lift whose press did not end where it began,
// so a pointer captured by another element (a host card, an exile ghost, a command-zone card, a drag handle) must not
// turn an honest tap into a refusal. The sweep copies the guard's PRESS_TARGET selector, taps every control with a
// visible point, and stops clicks at document capture so no tap changes the game and one page serves the sweep.
type SweepControl = {
  seat: string; tag: string; objectId: string | null; label: string; element: Element;
  x: number; y: number; expected: string; expectedId: number; exception: boolean; attached: boolean;
};
type SweepProbe = {
  controls: SweepControl[]; skipped: number; current: Element | null;
  pointerUpWindow: number; pointerUpDocument: number; clickWindow: number; clickDocument: number;
  clickTarget: "self" | "other" | "none"; landed: string; landedId: number | null; capture: string;
  pickPoint: (element: Element) => { x: number; y: number } | null;
};
type SweepRecord = {
  seat: string; tag: string; objectId: string | null; label: string; capturedBy: string;
  clickTarget: "self" | "other" | "none"; landing: string; landingId: number | null;
  expected: string; expectedId: number; exception: boolean; attached: boolean; refused: string[];
};
const SWEEP_SELECTOR = '[data-permanent-card], [data-grouped-ids], [data-object-id], [data-command-dock], a, button, input, select, textarea, [tabindex], [role="button"]';
let mouseAttached: string[] | undefined;

for (const input of ["mouse", "touch"] as const) {
  test.describe(`every control in a seat still gets its tap (${input})`, () => {
    test.use({ hasTouch: input === "touch" });
    test(`every control in a seat still gets its tap (${input})`, async ({ page }) => {
      test.setTimeout(300_000);
      await page.setViewportSize({ width: 1366, height: 1024 });
      await loadBoard(page, {
        seats: 3, layout: "split", display: "art_crop", tapRotation: "mtga", creatures: 4, tapped: "none",
        equipment: 2, auras: 1, exileGhost: true, extras: { group: "staggered", commander: true, battles: 2, moreArtifacts: 2 },
      });
      await page.waitForTimeout(5000);
      await expect(page.locator("[data-seat-hold]")).toHaveCount(0);
      await expect(page.locator("[data-exile-ghost]:visible")).toHaveCount(1);

      // Fan out the attachments as the attached-Equipment test does.
      const hostSelector = "[data-permanent-card]:has([data-attach-peek])";
      const viewerHosts = page.getByTestId("player-area-0").locator(hostSelector);
      const host = (await viewerHosts.count()) > 0
        ? viewerHosts.first()
        : page.locator(`[data-testid^="player-area-"]:not([data-testid="player-area-0"]) ${hostSelector}`).first();
      await host.click({ force: true });
      await page.waitForTimeout(1500);
      await expect(page.locator("[data-seat-hold]")).toHaveCount(0);

      // The exile ghost belongs to the Glass Casket that exiled it, and a tap
      // on the ghost's exposed edge still lands on that card.
      await expect(page.locator("[data-exile-ghost]:visible")).toHaveCount(1);
      const ghostPoint = await page.evaluate(() => {
        const ghost = document.querySelector("[data-exile-ghost]");
        if (!ghost) return null;
        const rect = ghost.getBoundingClientRect();
        const host = ghost.closest("[data-permanent-card]");
        const hostRect = host?.getBoundingClientRect();
        const centerX = hostRect ? hostRect.left + hostRect.width / 2 : rect.left + rect.width / 2;
        const centerY = hostRect ? hostRect.top + hostRect.height / 2 : rect.top + rect.height / 2;
        let point: { x: number; y: number } | null = null;
        let best = -1;
        const grid = 16;
        for (let row = 0; row < grid; row++) {
          for (let col = 0; col < grid; col++) {
            const x = rect.left + ((col + 0.5) / grid) * rect.width;
            const y = rect.top + ((row + 0.5) / grid) * rect.height;
            if (x < 0 || y < 0 || x >= window.innerWidth || y >= window.innerHeight) continue;
            const hit = document.elementFromPoint(x, y);
            if (!hit || hit.closest("[data-exile-ghost]") !== ghost) continue;
            const distance = (x - centerX) ** 2 + (y - centerY) ** 2;
            if (distance > best) {
              best = distance;
              point = { x, y };
            }
          }
        }
        return point;
      });
      if (ghostPoint === null) throw new Error("the exile ghost has no exposed point");
      await page.evaluate(() => {
        const ghost = document.querySelector("[data-exile-ghost]");
        const source = ghost?.closest("[data-permanent-card]") ?? null;
        Reflect.set(window, "__ghostTap", { landed: null });
        // The guard sits on window capture; listening below it lets a swallowed click fail as "none arrived".
        document.addEventListener("click", (event) => {
          const target = event.target instanceof Element ? event.target : null;
          const card = target?.closest("[data-permanent-card]") ?? null;
          const probe = Reflect.get(window, "__ghostTap") as { landed: string | null };
          probe.landed = card === null
            ? "none"
            : card === source
              ? "Glass Casket"
              : `${card.getAttribute("data-object-id") ?? "other"}:${(card.textContent ?? "").trim().slice(0, 30)}`;
          event.preventDefault();
          event.stopImmediatePropagation();
        }, { capture: true, once: true });
      });
      if (input === "touch") await page.touchscreen.tap(ghostPoint.x, ghostPoint.y);
      else await page.mouse.click(ghostPoint.x, ghostPoint.y);
      await page.waitForFunction(() => {
        const value: unknown = Reflect.get(window, "__ghostTap");
        return value !== undefined && typeof value === "object" && value !== null && "landed" in value && value.landed !== null;
      }, undefined, { timeout: 2000 }).catch(() => undefined);
      const ghostLanded = await page.evaluate(() => {
        const value = Reflect.get(window, "__ghostTap");
        if (typeof value === "object" && value !== null && "landed" in value && typeof value.landed === "string") {
          return value.landed;
        }
        return "none arrived";
      });
      expect(ghostLanded).toBe("Glass Casket");
      if (input === "mouse") await page.mouse.move(0, 0);
      // Let any guard press from the ghost tap retire before the sweep reuses the pointer.
      await page.waitForTimeout(1100);

      const initial = await page.evaluate(({ selectors, input }) => {
        const labelOf = (element: Element): string => {
          const aria = element.getAttribute("aria-label");
          if (aria && aria.trim()) return aria.trim();
          return (element.textContent ?? "").replace(/\s+/g, " ").trim().slice(0, 30);
        };
        const objectIdOf = (element: Element): string | null => {
          const value = element.getAttribute("data-object-id");
          return value && value.trim() ? value.trim() : null;
        };
        const controlIds = new WeakMap<Element, number>();
        let nextControlId = 0;
        const controlIdOf = (element: Element): number => {
          let id = controlIds.get(element);
          if (id === undefined) {
            id = ++nextControlId;
            controlIds.set(element, id);
          }
          return id;
        };
        const descriptorOf = (element: Element): string => {
          const seat = element.closest("[data-play-surface]")?.getAttribute("data-play-surface") ?? "";
          return `#${controlIdOf(element)} ${seat}/${element.tagName.toLowerCase()}/${objectIdOf(element) ?? "-"}/${labelOf(element)}`;
        };
        const hostOf = (element: Element): Element | null =>
          element.matches("[data-permanent-card]") ? element.parentElement?.closest("[data-permanent-card]") ?? null : null;
        const probe: SweepProbe = {
          controls: [], skipped: 0, current: null,
          pointerUpWindow: 0, pointerUpDocument: 0, clickWindow: 0, clickDocument: 0,
          clickTarget: "none", landed: "none", landedId: null, capture: "none",
          pickPoint: () => null,
        };
        Reflect.set(window, "__sweepProbe", probe);
        const options = { capture: true };
        window.addEventListener("pointerup", () => { probe.pointerUpWindow += 1; }, options);
        window.addEventListener("click", (event) => {
          probe.clickWindow += 1;
          const target = event.target instanceof Element ? event.target.closest(selectors) : null;
          probe.clickTarget = target === null ? "none" : target === probe.current ? "self" : "other";
          probe.landedId = target === null ? null : controlIdOf(target);
          probe.landed = target === null ? "none" : descriptorOf(target);
        }, options);
        document.addEventListener("pointerup", () => { probe.pointerUpDocument += 1; }, options);
        document.addEventListener("click", (event) => {
          probe.clickDocument += 1;
          event.preventDefault();
          event.stopImmediatePropagation();
        }, options);
        window.addEventListener("gotpointercapture", (event) => {
          const target = event.target instanceof Element ? event.target.closest(selectors) : null;
          if (!target) {
            probe.capture = "none";
            return;
          }
          probe.capture = target === probe.current
            ? "self"
            : `other: ${objectIdOf(target) ?? (labelOf(target) || target.tagName.toLowerCase())}`;
        }, options);

        const raw: { seat: string; element: Element; rect: DOMRect }[] = [];
        for (const seatEl of Array.from(document.querySelectorAll("[data-play-surface]"))) {
          const seat = seatEl.getAttribute("data-play-surface") ?? "";
          for (const element of Array.from(seatEl.querySelectorAll(selectors))) {
            const rect = element.getBoundingClientRect();
            if (rect.width > 0 && rect.height > 0) raw.push({ seat, element, rect });
          }
        }
        const gridPoints = (rect: DOMRect, count: number): { x: number; y: number }[] => {
          const points: { x: number; y: number }[] = [];
          for (let row = 0; row < count; row++) {
            for (let col = 0; col < count; col++) {
              points.push({
                x: rect.left + ((col + 0.5) / count) * rect.width,
                y: rect.top + ((row + 0.5) / count) * rect.height,
              });
            }
          }
          return points;
        };
        const candidatePoints = (rect: DOMRect): { x: number; y: number }[] => {
          const count = 24;
          const points = gridPoints(rect, count);
          for (const inset of [1, 2, 4]) {
            for (let index = 0; index < count; index++) {
              const x = rect.left + ((index + 0.5) / count) * rect.width;
              const y = rect.top + ((index + 0.5) / count) * rect.height;
              points.push(
                { x, y: rect.top + inset },
                { x, y: rect.top + rect.height - inset },
                { x: rect.left + inset, y },
                { x: rect.left + rect.width - inset, y },
              );
            }
          }
          return points;
        };
        const ownerAt = (x: number, y: number): Element | null => {
          if (x < 0 || y < 0 || x >= window.innerWidth || y >= window.innerHeight) return null;
          const hit = document.elementFromPoint(x, y);
          return hit ? hit.closest(selectors) : null;
        };
        const coarseBlockers = (): { x: number; y: number; element: Element }[] => {
          const samples: { x: number; y: number; element: Element }[] = [];
          for (const seatEl of Array.from(document.querySelectorAll("[data-play-surface]"))) {
            for (const other of Array.from(seatEl.querySelectorAll(selectors))) {
              const rect = other.getBoundingClientRect();
              if (!(rect.width > 0 && rect.height > 0)) continue;
              for (const point of gridPoints(rect, 12)) {
                if (ownerAt(point.x, point.y) === other) samples.push({ ...point, element: other });
              }
            }
          }
          return samples;
        };
        const findPoint = (
          element: Element,
          blockers?: { x: number; y: number; element: Element }[],
        ): { x: number; y: number } | null => {
          const rect = element.getBoundingClientRect();
          if (!(rect.width > 0 && rect.height > 0)) return null;
          const points = candidatePoints(rect).filter((point) => ownerAt(point.x, point.y) === element);
          if (points.length === 0) return null;
          const samples = blockers ?? coarseBlockers();
          let best = points[0];
          let bestClearance = -1;
          for (const point of points) {
            let nearest = Infinity;
            for (const sample of samples) {
              if (sample.element === element) continue;
              const dx = point.x - sample.x;
              const dy = point.y - sample.y;
              const distance = dx * dx + dy * dy;
              if (distance < nearest) nearest = distance;
            }
            if (nearest > bestClearance) {
              bestClearance = nearest;
              best = point;
            }
          }
          return best;
        };
        probe.pickPoint = (element) => findPoint(element);
        const skippedLabels: string[] = [];
        const blockers = coarseBlockers();
        for (const { seat, element } of raw) {
          const best = findPoint(element, blockers);
          if (best === null) {
            probe.skipped += 1;
            skippedLabels.push(labelOf(element));
            continue;
          }
          const host = hostOf(element);
          const attached = host !== null;
          const exception = input === "mouse" && attached;
          const expectedElement = exception ? host! : element;
          probe.controls.push({
            seat, tag: element.tagName.toLowerCase(), objectId: objectIdOf(element), label: labelOf(element),
            element, x: best.x, y: best.y,
            expected: descriptorOf(expectedElement), expectedId: controlIdOf(expectedElement), exception, attached,
          });
        }
        return { count: probe.controls.length, skipped: probe.skipped, skippedLabels };
      }, { selectors: SWEEP_SELECTOR, input });

      let skipped = initial.skipped;
      for (const label of initial.skippedLabels) console.log(`SWEEP ${input} skipped ${label}`);
      const records: SweepRecord[] = [];
      for (let index = 0; index < initial.count; index++) {
        await expect(page.locator("[data-seat-hold]")).toHaveCount(0, { timeout: 5000 });
        const point = await page.evaluate(({ index, selectors }) => {
          const value: unknown = Reflect.get(window, "__sweepProbe");
          if (!value) throw new Error("sweep probe missing");
          const probe = value as SweepProbe;
          const control = probe.controls[index];
          if (!control) return null;
          probe.current = control.element;
          probe.pointerUpWindow = 0;
          probe.pointerUpDocument = 0;
          probe.clickWindow = 0;
          probe.clickDocument = 0;
          probe.clickTarget = "none";
          probe.landed = "none";
          probe.landedId = null;
          probe.capture = "none";
          const visiblePoint = (x: number, y: number) => {
            if (x < 0 || y < 0 || x >= window.innerWidth || y >= window.innerHeight) return false;
            const hit = document.elementFromPoint(x, y);
            return hit !== null && hit.closest(selectors) === control.element;
          };
          if (control.element.isConnected && visiblePoint(control.x, control.y)) return { x: control.x, y: control.y };
          if (!control.element.isConnected) return { skipped: control.label };
          const picked = probe.pickPoint(control.element);
          if (!picked) return { skipped: control.label };
          control.x = picked.x;
          control.y = picked.y;
          return picked;
        }, { index, selectors: SWEEP_SELECTOR });
        if (point === null) {
          skipped += 1;
          continue;
        }
        if ("skipped" in point) {
          skipped += 1;
          console.log(`SWEEP ${input} skipped ${point.skipped}`);
          continue;
        }

        if (input === "touch") await page.touchscreen.tap(point.x, point.y);
        else await page.mouse.click(point.x, point.y);
        await page.waitForFunction(() => {
          const value: unknown = Reflect.get(window, "__sweepProbe");
          return value !== undefined && (value as SweepProbe).clickWindow > 0;
        }, undefined, { timeout: 1500 }).catch(() => undefined);
        if (input === "mouse") await page.mouse.move(0, 0);
        const opened = await page.evaluate(() => document.querySelector('[role="dialog"], [data-card-preview]') !== null);
        if (opened) {
          await page.keyboard.press("Escape");
          await page.waitForTimeout(100);
        }

        const record = await page.evaluate((index) => {
          const value: unknown = Reflect.get(window, "__sweepProbe");
          if (!value) throw new Error("sweep probe missing");
          const probe = value as SweepProbe;
          const control = probe.controls[index];
          const refused: string[] = [];
          if (probe.pointerUpWindow > 0 && probe.pointerUpDocument === 0) refused.push("pointerup");
          if (probe.clickWindow > 0 && probe.clickDocument === 0) refused.push("click");
          return {
            seat: control.seat, tag: control.tag, objectId: control.objectId, label: control.label,
            capturedBy: probe.capture,
            clickTarget: probe.clickTarget,
            landing: probe.landed,
            landingId: probe.landedId,
            expected: control.expected,
            expectedId: control.expectedId,
            exception: control.exception,
            attached: control.attached,
            refused,
          };
        }, index);
        console.log(`SWEEP ${input} ${JSON.stringify(record)}`);
        records.push(record);
      }

      const mismatches = records
        .filter((record) => record.landingId !== record.expectedId)
        .map((record) => `${record.label}: expected ${record.expected}, got ${record.landing}`);
      expect(mismatches).toEqual([]);
      const attached = records.filter((record) => record.attached);
      const attachedCards = attached.map((record) => `${record.seat}/${record.tag}/${record.objectId ?? "-"}/${record.label}`);
      if (input === "mouse") {
        expect(attachedCards.length, "attached cards tapped with the mouse").toBeGreaterThanOrEqual(7);
        mouseAttached = attachedCards;
      } else {
        expect(attachedCards.length, "attached cards tapped with touch").toBeGreaterThanOrEqual(7);
        if (mouseAttached) expect(attachedCards, "same attached cards tapped with touch").toEqual(mouseAttached);
      }
      const capturedByOther = records.filter((record) => record.capturedBy.startsWith("other")).length;
      const refused = records.filter((record) => record.refused.length > 0).length;
      console.log(`SWEEP ${input} total=${records.length} skipped=${skipped} capturedByOther=${capturedByOther} refused=${refused}`);
      expect(records.length).toBeGreaterThanOrEqual(40);
      expect(capturedByOther).toBeGreaterThanOrEqual(1);
      expect(records.flatMap((record) => record.refused)).toEqual([]);
    });
  });
}

async function enterLayoutEdit(page: Page) {
  await page.getByRole("button", { name: "Game menu", exact: true }).click();
  await page.getByRole("button", { name: "Settings", exact: true }).click();
  await page.getByRole("tab", { name: "Visual", exact: true })
    .or(page.getByRole("button", { name: "Visual", exact: true })).click();
  await page.getByRole("button", { name: "Customize layout…", exact: true }).click();
  await expect(page.getByRole("button", { name: "Done", exact: true })).toBeVisible();
}

const nextPaint = (page: Page) => page.evaluate(() => new Promise<void>((resolve) => {
  requestAnimationFrame(() => requestAnimationFrame(() => resolve()));
}));

for (const stale of [true, false] as const) {
  test(`a layout drag started on a card ends ${stale ? "when the card goes stale" : "on a normal lift"} (mouse)`, async ({ page }) => {
    await page.setViewportSize({ width: 1440, height: 900 });
    await loadBoard(page, { seats: 2, layout: "focused", display: "art_crop", tapRotation: "mtga", creatures: 0, tapped: "none" });
    await enterLayoutEdit(page);
    const lands = page.locator('[data-testid="player-area-0"] [data-flex-zone="lands-col"]');
    await expect(lands).toHaveCount(1);
    const leftEdge = () => lands.evaluate((element) => element.getBoundingClientRect().left);
    const before = await leftEdge();
    const point = await page.evaluate((selector) => {
      const cell = document.querySelector<HTMLElement>(selector);
      if (!cell) throw new Error("player 0 lands cell missing");
      const rect = cell.getBoundingClientRect();
      const centerX = rect.left + rect.width / 2;
      const centerY = rect.top + rect.height / 2;
      let best: { x: number; y: number; cardId: string } | null = null;
      let bestDistance = Infinity;
      const grid = 32;
      for (let row = 0; row < grid; row++) {
        for (let col = 0; col < grid; col++) {
          const x = rect.left + ((col + 0.5) / grid) * rect.width;
          const y = rect.top + ((row + 0.5) / grid) * rect.height;
          if (x < 0 || y < 0 || x >= window.innerWidth || y >= window.innerHeight) continue;
          const hit = document.elementFromPoint(x, y);
          if (!hit) continue;
          const card = hit.closest("[data-permanent-card]");
          if (!card || !cell.contains(card)) continue;
          if (hit.closest('button, input, select, textarea, a, [role="button"], [role="slider"], [role="separator"]')) continue;
          const cardId = card.getAttribute("data-permanent-card");
          if (!cardId) continue;
          const distance = (x - centerX) ** 2 + (y - centerY) ** 2;
          if (distance < bestDistance) {
            bestDistance = distance;
            best = { x, y, cardId };
          }
        }
      }
      if (!best) throw new Error("no card point in player 0's lands cell");
      return best;
    }, '[data-testid="player-area-0"] [data-flex-zone="lands-col"]');
    const dragPx = 60;
    await page.mouse.move(point.x, point.y);
    await page.mouse.down();
    for (let step = 1; step <= 6; step++) {
      await page.mouse.move(point.x + (dragPx * step) / 6, point.y);
      await page.waitForTimeout(16);
    }
    await nextPaint(page);
    const dragged = await leftEdge();
    expect(Math.abs(dragged - before), "the cell follows the mouse while the drag is on").toBeGreaterThan(20);
    if (stale) {
      await page.getByTestId("player-area-0").locator(`[data-permanent-card="${point.cardId}"]`).evaluate((element) => {
        const current = Number(element.getAttribute("data-object-incarnation") ?? "0");
        element.setAttribute("data-object-incarnation", String(current + 1));
      });
    }
    await page.mouse.up();
    // The lift springs the cell back: poll its left edge until it stops moving (no mouse movement while polling).
    const settleDeadline = Date.now() + 5000;
    let rest = await leftEdge();
    let previous = rest;
    let lastStep = 0;
    let steadyReads = 1;
    while (steadyReads < 5) {
      if (Date.now() >= settleDeadline) {
        throw new Error(`player 0 lands cell left edge did not settle within 5 s (at ${rest.toFixed(2)} px, last change ${lastStep.toFixed(2)} px)`);
      }
      await page.waitForTimeout(100);
      rest = await leftEdge();
      lastStep = Math.abs(rest - previous);
      steadyReads = lastStep < 0.1 ? steadyReads + 1 : 1;
      previous = rest;
    }
    for (let step = 1; step <= 10; step++) {
      await page.mouse.move(point.x + dragPx + (150 * step) / 10, point.y);
      await page.waitForTimeout(16);
    }
    await nextPaint(page);
    const after = await leftEdge();
    expect(Math.abs(after - rest), stale ? "the refused drag ends instead of following the mouse" : "the lifted drag does not follow the mouse").toBeLessThanOrEqual(2);
  });
}

type TouchResultGate = {
  requestId: number | null;
  responseHeld: boolean;
  released: boolean;
  releasedAt: number | null;
  pointerdownAt: number | null;
  /** The permanent the held touch names, and the one the press belongs to. */
  touchedCard: string | null;
  pointerdownCard: string | null;
  stackAtPointerdown: boolean;
  heldAtPointerdown: boolean;
  pointerupAt: number | null;
  stackAt: number | null;
  arm(): void;
  release(): void;
};

/** Holds the engine's reply to the touch a hover submits (`UnAction`/`TouchObject`) until release(), so a press that follows the
 *  move starts before that touch can commit. Only that request's reply is buffered; every other request and reply
 *  passes through. Records page-side timestamps for the press and the first `[data-stack-entry]`. */
async function holdTouchResult(page: Page): Promise<void> {
  await page.addInitScript(() => {
    let deliver: (() => void) | null = null;
    const gate: TouchResultGate = {
      requestId: null,
      responseHeld: false,
      released: false,
      releasedAt: null,
      pointerdownAt: null,
      touchedCard: null,
      pointerdownCard: null,
      stackAtPointerdown: false,
      heldAtPointerdown: false,
      pointerupAt: null,
      stackAt: null,
      // The board loader presses buttons of its own; arm the recording just before the gesture under test.
      arm() {
        gate.requestId = null;
        gate.responseHeld = false;
        gate.released = false;
        gate.releasedAt = null;
        gate.pointerdownAt = null;
        gate.touchedCard = null;
        gate.pointerdownCard = null;
        gate.stackAtPointerdown = false;
        gate.heldAtPointerdown = false;
        gate.pointerupAt = null;
        gate.stackAt = null;
        deliver = null;
      },
      release() {
        if (gate.released) return;
        gate.released = true;
        gate.releasedAt = performance.now();
        const held = deliver;
        deliver = null;
        held?.();
      },
    };
    (window as Window & { __touchResultGate?: TouchResultGate }).__touchResultGate = gate;

    const postMessage = Worker.prototype.postMessage;
    Worker.prototype.postMessage = function (this: Worker, message: unknown, ...rest: unknown[]) {
      const request = message as { type?: string; id?: number } | null;
      if (gate.requestId === null && (request?.type === "submitAction" || request?.type === "mutateLocal")
        && typeof request.id === "number" && JSON.stringify(message).includes('"type":"TouchObject"')) {
        gate.requestId = request.id;
        gate.touchedCard = /"object_id":(\d+)/.exec(JSON.stringify(message))?.[1] ?? null;
      }
      return Reflect.apply(postMessage, this, [message, ...rest]);
    } as unknown as typeof Worker.prototype.postMessage;

    // The worker client installs its reply handler with `worker.onmessage = ...`; wrap that assignment so the held reply can be
    // buffered and replayed from release().
    let owner: object = Worker.prototype;
    let descriptor = Object.getOwnPropertyDescriptor(owner, "onmessage");
    while (!descriptor) {
      const parent = Object.getPrototypeOf(owner) as object | null;
      if (!parent) break;
      owner = parent;
      descriptor = Object.getOwnPropertyDescriptor(owner, "onmessage");
    }
    const nativeSet = descriptor?.set;
    if (!nativeSet) throw new Error("Worker.onmessage is not an accessor");
    const handlers = new WeakMap<Worker, unknown>();
    Object.defineProperty(Worker.prototype, "onmessage", {
      configurable: true,
      enumerable: descriptor?.enumerable ?? true,
      get(this: Worker) {
        return handlers.get(this) ?? null;
      },
      set(this: Worker, handler: unknown) {
        handlers.set(this, handler);
        if (typeof handler !== "function") {
          Reflect.apply(nativeSet, this, [handler]);
          return;
        }
        Reflect.apply(nativeSet, this, [function (this: Worker, event: MessageEvent) {
          const reply = event.data as { type?: string; id?: number } | null;
          if (gate.requestId !== null && !gate.released && reply?.id === gate.requestId
            && (reply.type === "result" || reply.type === "error")) {
            gate.responseHeld = true;
            deliver = () => Reflect.apply(handler, this, [event]);
            return;
          }
          return Reflect.apply(handler, this, [event]);
        }]);
      },
    });

    const observeStack = () => {
      if (gate.stackAt === null && document.querySelector("[data-stack-entry]") !== null) {
        gate.stackAt = performance.now();
      }
    };
    new MutationObserver(observeStack).observe(document, { childList: true, subtree: true });
    // On window and before the app loads: a refused press stops its events there, and the recording must still hear them.
    window.addEventListener("pointerdown", (event) => {
      if (gate.pointerdownAt !== null) return;
      gate.pointerdownAt = performance.now();
      // A pile's count is drawn beside its card, not inside it: then the card is the one in the count's own slot.
      const pressed = event.target instanceof Element ? event.target : null;
      const card = pressed?.closest("[data-permanent-card]")
        ?? pressed?.closest("[data-permanent-count]")?.closest(".permanent-count-slot")?.querySelector("[data-permanent-card]");
      gate.pointerdownCard = card?.getAttribute("data-permanent-card") ?? null;
      gate.stackAtPointerdown = document.querySelector("[data-stack-entry]") !== null;
      gate.heldAtPointerdown = gate.responseHeld && !gate.released;
    }, true);
    window.addEventListener("pointerup", () => {
      if (gate.pointerdownAt !== null && gate.pointerupAt === null) gate.pointerupAt = performance.now();
    }, true);
  });
}

async function recordTouchMessages(page: Page): Promise<void> {
  await page.addInitScript(() => {
    const recorded: string[] = [];
    (window as Window & { __unTouchMessages?: string[] }).__unTouchMessages = recorded;
    const original = Worker.prototype.postMessage;
    Worker.prototype.postMessage = function (this: Worker, message: unknown, ...rest: unknown[]) {
      try {
        const json = typeof message === "string" ? message : JSON.stringify(message);
        if (/TouchObject/.test(json)) recorded.push(json);
      } catch {
        // A message JSON cannot serialize is not an Un-card touch.
      }
      return Reflect.apply(original, this, [message, ...rest]);
    } as unknown as typeof Worker.prototype.postMessage;
  });
}

async function touchPoint(page: Page): Promise<{ x: number; y: number }> {
  const count = page.getByRole("button", { name: "Expand Vile Bile group", exact: true });
  await expect(count).toBeVisible();
  const box = await count.boundingBox();
  if (!box) throw new Error("the touchable pile's count button has no box");
  return { x: box.x + box.width / 2, y: box.y + box.height / 2 };
}

async function waitForTouchDecision(page: Page, timeout = 300): Promise<void> {
  const deadline = Date.now() + timeout;
  for (;;) {
    const ready = await page.evaluate(() => {
      const sent = (window as Window & { __unTouchMessages?: string[] }).__unTouchMessages?.length ?? 0;
      const stack = document.querySelectorAll("[data-stack-entry]").length;
      return sent > 0 && stack > 0;
    });
    if (ready) return;
    if (Date.now() >= deadline) throw new Error(`the touch did not put its trigger on the stack within ${timeout} ms`);
    await page.waitForTimeout(10);
  }
}

async function loadTouchBoard(page: Page, display: "full_card" | "art_crop", unCardActions: boolean): Promise<void> {
  await recordTouchMessages(page);
  await loadBoard(page, {
    seats: 2, layout: "focused", display, tapRotation: "mtga", creatures: 0, tapped: "none",
    vileBiles: true, unCardActions,
  });
  if (unCardActions) {
    await page.waitForFunction(() => document.querySelector("[data-un-touch-object-id]") !== null);
  } else {
    await page.waitForFunction(() => document.querySelector("[data-un-touch-object-id]") === null);
  }
}

async function reportUntouch(page: Page, title: string, expectTouch: boolean): Promise<void> {
  const opened = await page.getByRole("button", { name: "Collapse Vile Bile group", exact: true })
    .waitFor({ state: "visible", timeout: 3000 }).then(() => true, () => false);
  const touches = await page.evaluate(() => (window as Window & { __unTouchMessages?: string[] }).__unTouchMessages?.length ?? 0);
  const stack = await page.locator("[data-stack-entry]").count();
  console.log(`UNTOUCH ${title} touches=${touches} opened=${opened} stack=${stack}`);
  expect(opened, `${title}: the pile opened`).toBe(true);
  if (expectTouch) expect(touches, `${title}: at least one TouchObject was sent`).toBeGreaterThanOrEqual(1);
  else expect(touches, `${title}: no TouchObject was sent`).toBe(0);
}

for (const display of ["full_card", "art_crop"] as const) {
  test.describe(`touchable Vile Bile pile, ${display}`, () => {
    test.use({ viewport: { width: 1366, height: 768 }, hasTouch: true });

    const held = `a held finger tap on a touchable pile's count opens the pile (${display})`;
    test(held, async ({ page }) => {
      await loadTouchBoard(page, display, true);
      const point = await touchPoint(page);
      const cdp = await page.context().newCDPSession(page);
      await cdp.send("Input.dispatchTouchEvent", { type: "touchStart", touchPoints: [point] });
      await waitForTouchDecision(page);
      await cdp.send("Input.dispatchTouchEvent", { type: "touchEnd", touchPoints: [] });
      await reportUntouch(page, held, true);
    });

    const quick = `a quick finger tap on a touchable pile's count opens the pile (${display})`;
    test(quick, async ({ page }) => {
      await loadTouchBoard(page, display, true);
      const point = await touchPoint(page);
      await page.touchscreen.tap(point.x, point.y);
      await waitForTouchDecision(page);
      await reportUntouch(page, quick, true);
    });

    const mouse = `a mouse that enters and clicks a touchable pile's count opens the pile (${display})`;
    test(mouse, async ({ page }) => {
      await holdTouchResult(page);
      await loadTouchBoard(page, display, true);
      await page.evaluate(() => (window as Window & { __touchResultGate?: TouchResultGate }).__touchResultGate!.arm());
      const point = await touchPoint(page);
      await page.mouse.move(2, 2);
      await page.mouse.move(point.x, point.y);
      await expect.poll(
        () => page.evaluate(() => (window as Window & { __touchResultGate?: TouchResultGate }).__touchResultGate?.requestId ?? null),
        { message: `${mouse}: moving onto the count sent the TouchObject action` },
      ).not.toBeNull();
      // The reply must already be sitting in the gate: otherwise the press could race its arrival.
      await expect.poll(
        () => page.evaluate(() => (window as Window & { __touchResultGate?: TouchResultGate }).__touchResultGate?.responseHeld === true),
        { message: `${mouse}: the engine answered the touch and its result was held back before the press` },
      ).toBe(true);
      await page.mouse.down();
      const press = await page.evaluate(() => {
        const gate = (window as Window & { __touchResultGate?: TouchResultGate }).__touchResultGate!;
        return {
          pointerdownAt: gate.pointerdownAt,
          touchedCard: gate.touchedCard,
          pointerdownCard: gate.pointerdownCard,
          stackAtPointerdown: gate.stackAtPointerdown,
          heldAtPointerdown: gate.heldAtPointerdown,
          pointerupAt: gate.pointerupAt,
        };
      });
      expect(press.pointerdownAt, `${mouse}: the button press was heard as a pointerdown`).not.toBeNull();
      expect(press.touchedCard, `${mouse}: the held touch names a card`).not.toBeNull();
      expect(press.pointerdownCard, `${mouse}: the pointerdown was heard on the count of the touched card`).toBe(press.touchedCard);
      expect(press.stackAtPointerdown, `${mouse}: no [data-stack-entry] existed when the button went down`).toBe(false);
      expect(press.heldAtPointerdown, `${mouse}: the held touch result was still held when the button went down`).toBe(true);
      expect(press.pointerupAt, `${mouse}: the button is still down before the result is released`).toBeNull();
      await page.evaluate(() => (window as Window & { __touchResultGate?: TouchResultGate }).__touchResultGate!.release());
      await expect.poll(
        () => page.evaluate(() => (window as Window & { __touchResultGate?: TouchResultGate }).__touchResultGate?.stackAt != null),
        { message: `${mouse}: releasing the held result puts the touch trigger on the stack` },
      ).toBe(true);
      const beforeUp = await page.evaluate(() => {
        const gate = (window as Window & { __touchResultGate?: TouchResultGate }).__touchResultGate!;
        return { pointerupAt: gate.pointerupAt };
      });
      expect(beforeUp.pointerupAt, `${mouse}: no pointerup is heard while the trigger is on the stack`).toBeNull();
      await page.mouse.up();
      await expect.poll(
        () => page.evaluate(() => (window as Window & { __touchResultGate?: TouchResultGate }).__touchResultGate?.pointerupAt != null),
        { message: `${mouse}: the mouse release was heard as a pointerup` },
      ).toBe(true);
      const times = await page.evaluate(() => {
        const gate = (window as Window & { __touchResultGate?: TouchResultGate }).__touchResultGate!;
        return { pointerdownAt: gate.pointerdownAt, releasedAt: gate.releasedAt, stackAt: gate.stackAt, pointerupAt: gate.pointerupAt };
      });
      expect(times.pointerdownAt, `${mouse}: pointerdown was recorded`).not.toBeNull();
      expect(times.releasedAt, `${mouse}: the result release was recorded`).not.toBeNull();
      expect(times.stackAt, `${mouse}: the first [data-stack-entry] was recorded`).not.toBeNull();
      expect(times.pointerupAt, `${mouse}: pointerup was recorded`).not.toBeNull();
      expect(times.pointerdownAt!, `${mouse}: pointerdown happened before the result was released`)
        .toBeLessThan(times.releasedAt!);
      expect(times.releasedAt!, `${mouse}: the result was released before the stack entry appeared`)
        .toBeLessThanOrEqual(times.stackAt!);
      expect(times.stackAt!, `${mouse}: the stack entry appeared before pointerup`)
        .toBeLessThan(times.pointerupAt!);
      await reportUntouch(page, mouse, true);
    });

    const baseline = `a held finger tap on a touchable pile's count opens the pile without Un-card actions (${display})`;
    test(baseline, async ({ page }) => {
      await loadTouchBoard(page, display, false);
      const point = await touchPoint(page);
      const cdp = await page.context().newCDPSession(page);
      await cdp.send("Input.dispatchTouchEvent", { type: "touchStart", touchPoints: [point] });
      await page.waitForTimeout(150);
      await cdp.send("Input.dispatchTouchEvent", { type: "touchEnd", touchPoints: [] });
      await reportUntouch(page, baseline, false);
    });
  });
}
