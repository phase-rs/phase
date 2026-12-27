/// <reference lib="dom" />
/// <reference lib="es2024.promise" />
import { readFileSync } from "node:fs";
import { expect, test, type Locator, type Page } from "@playwright/test";
import { dblclickVisibleHandCard } from "./handCardClick.ts";

// No app imports: this spec is also checked by the DOM-less Node TS project.
type NativeState = Record<string, unknown> & { players: Array<Record<string, unknown> & { id: number }> };
type EngineObservation = Window & {
  stackReviewMessages: string[];
  stackReviewCompletedMessages: string[];
  stackReviewPendingRequests: number;
};
const contract = JSON.parse(readFileSync(new URL("../../fixtures/adapter-contract/state_update.json", import.meta.url), "utf8")) as { data: { state: NativeState } };
const elderText = "Flash\nEmerge {5}{U}{U} (You may cast this spell by sacrificing a creature and paying the emerge cost reduced by that creature's mana value.)\nWhen you cast this spell, tap up to four target permanents.";
// Scryfall EMN 5/ja printed_text, not a translation invented for this test.
const elderJapanese = "瞬速\n現出{5}{U}{U}（あなたはこの呪文を、クリーチャー１体を生け贄に捧げるとともに{X}だけ減らした現出コストを支払って唱えてもよい。Ｘはそのクリーチャーの点数で見たマナ・コストに等しい。）\nあなたが老いたる深海鬼を唱えたとき、パーマネント最大４つを対象とし、それらをタップする。";
const triggerText = "When you cast this spell, tap up to four target permanents.";
const mountainName = "Snow-Covered Mountain";
const longControllerName = "Asmoranomardicadaistinaculdacar";
const targetIds = [10, 11, 12];
const triggerId = 100;
const modalId = 3;
// Scryfall Oracle and BFZ 139/ja printed_text; retain the Mountain clause.
const hellkiteTrigger = "Whenever a land you control enters, this creature deals 1 damage to any target. If that land is a Mountain, this creature deals 2 damage instead.";
const hellkiteJapanese = "飛行上陸 ― 土地が１つあなたのコントロール下で戦場に出るたび、クリーチャー１体かプレイヤー１人を対象とする。アクームのヘルカイトはそれに１点のダメージを与える。その土地が山であるなら、代わりにアクームのヘルカイトはそのクリーチャーかプレイヤーに２点のダメージを与える。";
const geopedeTrigger = "Whenever a land you control enters, this creature deals 1 damage to each opponent.";
// Reuse the committed export, including Imago's six-land "instead" clause.
// Only the save is assembled here; real WASM still authors all display rows.
const imagoFixture = JSON.parse(readFileSync(new URL("../../crates/engine/tests/fixtures/integration_cards/g.jsonl", import.meta.url), "utf8")
  .split("\n").find((line) => line.startsWith('{"key":"genemorph imago",'))!) as {
    card: { oracle_text: string; triggers: Array<{
      description: string;
      execute: Record<string, unknown> & { sub_ability: Record<string, unknown> };
    }> };
  };
const imagoTrigger = imagoFixture.card.triggers[0].description;
// Printed cards the engine casts in the browser: the committed exports carry their parsed abilities
// (Fireball's divided X damage and its {1}-per-extra-target cost, Opt's Scry 1 then Draw).
type CardExport = Record<string, unknown> & {
  name: string; mana_cost: unknown; card_type: unknown; oracle_text: string | null; abilities: unknown[];
  triggers?: unknown[]; power: unknown; toughness: unknown; strive_cost?: unknown;
};
const cardExport = (key: string) => JSON.parse(readFileSync(new URL(`../../crates/engine/tests/fixtures/integration_cards/${key[0]}.jsonl`, import.meta.url), "utf8")
  .split("\n").find((line) => line.startsWith(`{"key":${JSON.stringify(key)},`))!).card as CardExport;
const fireballExport = cardExport("fireball");
const optExport = cardExport("opt");
const mountainExport = cardExport("mountain");
const islandExport = cardExport("island");
const shockExport = cardExport("shock");
const braingeyserExport = cardExport("braingeyser");
// Festival Crasher (MID #140), verified Oracle text: "Whenever you cast an instant or sorcery spell,
// this creature gets +2/+0 until end of turn." Cast a spell while controlling it, and its trigger
// goes on the stack right above that spell (CR 603.3), a legal spell-then-trigger pair.
const crasherExport = cardExport("festival crasher");
// Vile Bile (Unhinged): "Whenever a player's skin or fingernail touches this creature, that player loses 2 life."
// Its printed body is 2½/2½; the engine has no half-point power or toughness, so its fixture body is 2/2.
const vileBileExport = cardExport("vile bile");
// The game's own English and Japanese strings name the casting controls.
const gameStrings = (language: "en" | "ja") => JSON.parse(readFileSync(new URL(`../src/i18n/locales/${language}/game.json`, import.meta.url), "utf8")) as Record<string, Record<string, string>>;
const landfallIds = [110, 111, 112];
// Oracle text verified at https://api.scryfall.com/cards/named?exact=Cryptic%20Command.
const crypticModes = [
  "Counter target spell.",
  "Return target permanent to its owner's hand.",
  "Tap all creatures your opponents control.",
  "Draw a card.",
];
const cost = (generic: number, shards: string[] = []) => ({ type: "Cost", generic, shards });
const permanent = { type: "Typed", type_filters: ["Permanent"], properties: [] };
const tapEffect = { type: "SetTapState", target: permanent, scope: { type: "Single" }, state: { type: "Tap" } };
const shockEffect = { type: "DealDamage", amount: { type: "Fixed", value: 2 }, target: { type: "Any" } };
const braingeyserEffect = { type: "Draw", count: { type: "Ref", qty: { type: "Variable", name: "X" } }, target: { type: "Player" } };
// Mystic Confluence's first mode (Scryfall Oracle text); the copy below chose it three times.
const mysticCounterMode = "Counter target spell unless its controller pays {3}.";
const emptyDefinitions = { abilities: [], triggers: [], static_abilities: [], replacements: [], keywords: [] };
const database = {
  "elder deep-fiend": {
    ...emptyDefinitions, name: "Elder Deep-Fiend", mana_cost: cost(8),
    card_type: { supertypes: [], core_types: ["Creature"], subtypes: ["Eldrazi", "Octopus"] },
    power: "5", toughness: "6", loyalty: null, defense: null, oracle_text: elderText,
  },
  fireball: fireballExport,
  "festival crasher": crasherExport,
  mountain: mountainExport,
  island: islandExport,
  "grizzly bears": {
    ...emptyDefinitions, name: "Grizzly Bears", mana_cost: cost(1, ["Green"]),
    card_type: { supertypes: [], core_types: ["Creature"], subtypes: ["Bear"] },
    power: "2", toughness: "2", loyalty: null, defense: null, oracle_text: "",
  },
  opt: optExport,
  "snow-covered mountain": {
    ...emptyDefinitions, name: mountainName, mana_cost: { type: "NoCost" },
    card_type: { supertypes: ["Basic", "Snow"], core_types: ["Land"], subtypes: ["Mountain"] },
    power: null, toughness: null, loyalty: null, defense: null, oracle_text: "({T}: Add {R}.)",
  },
  braingeyser: braingeyserExport,
  shock: {
    ...emptyDefinitions, name: "Shock", mana_cost: cost(0, ["Red"]),
    card_type: { supertypes: [], core_types: ["Instant"], subtypes: [] },
    power: null, toughness: null, loyalty: null, defense: null, oracle_text: "Shock deals 2 damage to any target.",
    abilities: [{ kind: "Spell", effect: shockEffect }],
  },
  "mystic confluence": cardExport("mystic confluence"),
  asmoranomardicadaistinaculdacar: {
    ...emptyDefinitions, name: longControllerName, mana_cost: { type: "NoCost" },
    card_type: { supertypes: ["Legendary"], core_types: ["Creature"], subtypes: ["Human", "Wizard"] },
    power: "3", toughness: "3", loyalty: null, defense: null,
    oracle_text: "As long as you've discarded a card this turn, you may pay {B/R} to cast this spell.\nWhen Asmoranomardicadaistinaculdacar enters, you may search your library for a card named The Underworld Cookbook, reveal it, put it into your hand, then shuffle.\nSacrifice two Foods: Target creature deals 6 damage to itself.",
  },
  "cryptic command": {
    ...emptyDefinitions, name: "Cryptic Command", mana_cost: cost(1, ["Blue", "Blue", "Blue"]),
    card_type: { supertypes: [], core_types: ["Instant"], subtypes: [] },
    power: null, toughness: null, loyalty: null, defense: null,
    oracle_text: `Choose two —\n${crypticModes.map((mode) => `• ${mode}`).join("\n")}`,
  },
  "akoum hellkite": {
    ...emptyDefinitions, name: "Akoum Hellkite", mana_cost: cost(4, ["Red", "Red"]),
    card_type: { supertypes: [], core_types: ["Creature"], subtypes: ["Dragon"] },
    power: "4", toughness: "4", loyalty: null, defense: null,
    oracle_text: `Flying\nLandfall — ${hellkiteTrigger}`,
  },
  "tunneling geopede": {
    ...emptyDefinitions, name: "Tunneling Geopede", mana_cost: cost(2, ["Red"]),
    card_type: { supertypes: [], core_types: ["Creature"], subtypes: ["Insect"] },
    power: "3", toughness: "2", loyalty: null, defense: null,
    oracle_text: `Landfall — ${geopedeTrigger}`,
  },
  "genemorph imago": {
    ...emptyDefinitions, name: "Genemorph Imago", mana_cost: cost(0, ["Green", "Blue"]),
    card_type: { supertypes: [], core_types: ["Creature"], subtypes: ["Insect", "Druid"] },
    power: "1", toughness: "3", loyalty: null, defense: null,
    oracle_text: imagoFixture.card.oracle_text,
  },
  forest: {
    ...emptyDefinitions, name: "Forest", mana_cost: { type: "NoCost" },
    card_type: { supertypes: ["Basic"], core_types: ["Land"], subtypes: ["Forest"] },
    power: null, toughness: null, loyalty: null, defense: null, oracle_text: "({T}: Add {G}.)",
  },
};

// A post-cast, post-target-selection authoritative save, NOT a derived-view
// injection. Real WASM restores it and authors the target labels and groups.
// Optional Shock is either above the trigger or was cast before Elder Deep-Fiend.
function boardState(withShock: boolean, targetCount: number, coveredShock: boolean) {
  const selectedTargets = targetIds.slice(0, targetCount);
  const shockEntry = { id: 2, source_id: 2, controller: 1, kind: { type: "Spell", data: {
    card_id: 3, actual_mana_spent: 1,
    ability: { source_id: 2, controller: 1, effect: shockEffect, targets: [{ Player: 0 }] },
  } } };
  const objects = [
    { id: 1, card_id: 1, owner: 0, name: "Elder Deep-Fiend", zone: "Stack", card: database["elder deep-fiend"] },
    ...targetIds.map((id) => ({ id, card_id: 2, owner: 1, name: mountainName, zone: "Battlefield", card: database["snow-covered mountain"] })),
    ...(withShock ? [{ id: 2, card_id: 3, owner: 1, name: "Shock", zone: "Stack", card: database.shock }] : []),
    // The normal commander-identity path supplies a deterministic long name;
    // no store/app imports or injected display rows are involved.
    ...(coveredShock ? [{ id: 20, card_id: 4, owner: 1, name: longControllerName, zone: "Command", card: database.asmoranomardicadaistinaculdacar }] : []),
  ].map(({ card, ...object }) => ({
    ...object, controller: object.owner, tapped: false, face_down: false, flipped: false, transformed: false,
    damage_marked: 0, dealt_deathtouch_damage: false, attached_to: null, attachments: [], counters: {},
    is_commander: object.id === 20,
    power: card.power === null ? null : Number(card.power), toughness: card.toughness === null ? null : Number(card.toughness),
    base_power: card.power === null ? null : Number(card.power), base_toughness: card.toughness === null ? null : Number(card.toughness),
    loyalty: null, card_types: card.card_type, mana_cost: card.mana_cost, keywords: [], base_keywords: [],
    abilities: card.abilities, trigger_definitions: [], replacement_definitions: [], static_definitions: [],
    color: object.name === "Shock" ? ["Red"] : [], base_color: object.name === "Shock" ? ["Red"] : [],
    timestamp: object.id, entered_battlefield_turn: object.zone === "Battlefield" ? 1 : null,
  }));
  return {
    ...contract.data.state,
    objects: Object.fromEntries(objects.map((object) => [object.id, object])),
    battlefield: targetIds, next_object_id: 101, next_timestamp: 101,
    command_zone: coveredShock ? [20] : [],
    priority_player: 0, waiting_for: { type: "Priority", data: { player: 0 } },
    // Hold this UI fixture at human priority, including before preference sync.
    // Manual Space still passes priority (the positive guard exercises it).
    priority_passing_modes: { 0: "FullControl" },
    stack: [
      ...(coveredShock ? [shockEntry] : []),
      { id: 1, source_id: 1, controller: 0, kind: { type: "Spell", data: { card_id: 1, actual_mana_spent: 8 } } },
      { id: triggerId, source_id: 1, controller: 0, kind: { type: "TriggeredAbility", data: {
        source_id: 1, source_name: "Elder Deep-Fiend", description: triggerText,
        ability: {
          source_id: 1, controller: 0, effect: tapEffect, description: triggerText,
          targets: selectedTargets.map((Object) => ({ Object })),
          multi_target: { min: 0, max: { type: "Fixed", value: 4 } },
        },
      } } },
      ...(withShock && !coveredShock ? [shockEntry] : []),
    ],
  };
}

// A native post-cast save: player 1 tapped a Snow-Covered Mountain for Shock,
// targeting player 0, who now holds priority. Keep the printed definitions above.
function shockBoardState() {
  const state = boardState(true, 0, false);
  return {
    ...state,
    objects: Object.fromEntries(Object.entries(state.objects)
      .filter(([id]) => id !== "1")
      .map(([id, object]) => [id, { ...object, tapped: id === "10" }])),
    stack: state.stack.filter((entry) => entry.id === 2),
  };
}

function modalBoardState(targetCount: 1 | 2, paid: boolean) {
  const state = boardState(true, targetIds.length, false);
  const second = targetCount === 2 ? {
    effect: { type: "ChangeZone", origin: "Battlefield", destination: "Hand", target: permanent },
    targets: [{ Object: targetIds[0] }], description: crypticModes[1],
  } : {
    effect: { type: "Draw", count: { type: "Fixed", value: 1 } },
    targets: [], description: crypticModes[3],
  };
  return {
    ...state,
    objects: {
      ...state.objects,
      [modalId]: {
        ...state.objects[2], id: modalId, card_id: 5, owner: 0, controller: 0, timestamp: modalId,
        name: "Cryptic Command", mana_cost: database["cryptic command"].mana_cost, color: ["Blue"], base_color: ["Blue"],
        abilities: database["cryptic command"].abilities,
      },
    },
    stack: [...state.stack, {
      id: modalId, source_id: modalId, controller: 0, kind: { type: "Spell", data: {
        card_id: 5, actual_mana_spent: 4,
        ability: {
          source_id: modalId, controller: 0, effect: { type: "Counter" }, targets: [{ Object: 2 }],
          description: crypticModes[0],
          selected_mode_labels: [crypticModes[0], second.description],
          sub_ability: { source_id: modalId, controller: 0, ...second },
        },
      } },
    }],
    stack_paid_facts: paid ? { [modalId]: { actual_mana_spent: 4, distinct_colors_spent: 1 } } : {},
  };
}

// A top copy of Mystic Confluence whose three chosen modes overflow the compact
// spell-details viewport, over the cast Shock (a non-copy) below it. All three
// modes target that Shock.
function mysticCopyBoardState({ copy = true }: { copy?: boolean } = {}) {
  const base = shockBoardState();
  const copyId = 21;
  const card = database["mystic confluence"];
  const mode = (sub_ability?: Record<string, unknown>): Record<string, unknown> => ({
    source_id: copyId, controller: 0, effect: { type: "Counter" }, targets: [{ Object: 2 }],
    description: mysticCounterMode,
    ...(sub_ability ? { sub_ability } : {}),
  });
  return {
    ...base,
    objects: {
      ...base.objects,
      [copyId]: {
        ...base.objects[2], id: copyId, card_id: 10, owner: 0, controller: 0, timestamp: copyId,
        name: "Mystic Confluence", mana_cost: card.mana_cost, color: ["Blue"], base_color: ["Blue"],
        abilities: card.abilities, ...(copy ? { is_token: true } : {}),
      },
    },
    stack: [...base.stack, {
      id: copyId, source_id: copyId, controller: 0, kind: { type: "Spell", data: {
        card_id: 10, actual_mana_spent: 5,
        ability: {
          ...mode(mode(mode())),
          selected_mode_labels: [mysticCounterMode, mysticCounterMode, mysticCounterMode],
        },
      } },
    }],
    stack_paid_facts: {},
  };
}

// Post-landfall, post-target-selection native saves. WASM, not the test,
// supplies display groups and labels. Different selected targets prevent
// coalescing even though all three Hellkites have the same printed ability.
function landfallBoardState(kind: "hellkites" | "geopede") {
  const base = boardState(false, 0, false);
  const card = database[kind === "hellkites" ? "akoum hellkite" : "tunneling geopede"];
  const ids = kind === "hellkites" ? landfallIds : landfallIds.slice(0, 1);
  const description = kind === "hellkites" ? hellkiteTrigger : geopedeTrigger;
  const sources = ids.map((id) => ({
    ...base.objects[1], id, card_id: kind === "hellkites" ? 6 : 7,
    name: card.name, zone: "Battlefield", timestamp: id, entered_battlefield_turn: 1,
    card_types: card.card_type, mana_cost: card.mana_cost,
    power: Number(card.power), base_power: Number(card.power),
    toughness: Number(card.toughness), base_toughness: Number(card.toughness),
    color: ["Red"], base_color: ["Red"],
  }));
  return {
    ...base,
    objects: Object.fromEntries([
      ...targetIds.map((id) => [id, { ...base.objects[id], owner: 0, controller: 0 }]),
      ...sources.map((source) => [source.id, source]),
    ]),
    battlefield: [...targetIds, ...ids], next_object_id: 300, next_timestamp: 300,
    stack: ids.map((source_id, index) => ({
      id: 200 + index, source_id, controller: 0,
      kind: { type: "TriggeredAbility", data: {
        source_id, source_name: card.name, description,
        ability: {
          source_id, controller: 0, source_card_id: kind === "hellkites" ? 6 : 7, description,
          // A Mountain entered; Hellkite's Mountain branch deals two.
          effect: kind === "hellkites" ? shockEffect : {
            type: "DealDamage", amount: { type: "Fixed", value: 1 },
            target: { type: "Controller" },
          },
          player_scope: kind === "geopede" ? { type: "Opponent" } : undefined,
          targets: kind === "geopede" ? [] : [index < 2 ? { Player: index } : { Object: landfallIds[0] }],
        },
      } },
    })),
  };
}

// Forest entered with two Imagos. Distinct chosen creatures keep the committed
// triggers in separate rows; retain both branches of the exported ability.
function imagoBoardState() {
  const base = landfallBoardState("hellkites");
  const card = database["genemorph imago"];
  const ids = landfallIds.slice(0, 2);
  const forest = {
    ...base.objects[10], name: "Forest", card_id: 9,
    card_types: database.forest.card_type, mana_cost: database.forest.mana_cost,
  };
  const sources = ids.map((id) => ({
    ...base.objects[id], name: card.name, card_id: 8,
    card_types: card.card_type, mana_cost: card.mana_cost,
    power: 1, base_power: 1, toughness: 3, base_toughness: 3,
    color: ["Green", "Blue"], base_color: ["Green", "Blue"],
  }));
  return {
    ...base,
    // Each exported ability node records entry_onset. Without this writer
    // record, persisted admission refuses GenericEffect as onset-ambiguous
    // legacy data (unlike the working damage/tap fixtures).
    ability_onset_record: "Recorded",
    objects: Object.fromEntries([[10, forest], ...sources.map((source) => [source.id, source])]),
    battlefield: [10, ...ids],
    stack: ids.slice(0, 2).map((source_id, index) => ({
      id: 200 + index, source_id, controller: 0,
      kind: { type: "TriggeredAbility", data: {
        source_id, source_name: card.name, description: imagoTrigger,
        ability: {
          ...imagoFixture.card.triggers[0].execute,
          sub_ability: {
            ...imagoFixture.card.triggers[0].execute.sub_ability,
            source_id, controller: 0, targets: [],
          },
          source_id, controller: 0, source_card_id: 8, description: imagoTrigger,
          targets: [{ Object: ids[index] }],
        },
      } },
    })),
  };
}

test.use({ hasTouch: true });

async function loadBoard(page: Page, { language = "en", dock = "right", dx = 0, dy = 0, withShock = false, shockOnly = false, logPanelLastChoice, targetCount = targetIds.length, coveredShock = false, modal, landfall, scale = 0.5, custom, motion = false }: {
  language?: "en" | "ja"; dock?: "left" | "right"; dx?: number; dy?: number; withShock?: boolean; shockOnly?: boolean; logPanelLastChoice?: "open" | "closed";
  targetCount?: number; coveredShock?: boolean; modal?: { targetCount: 1 | 2; paid: boolean };
  landfall?: "hellkites" | "geopede" | "imagos"; scale?: number;
  /** A pre-built native save and its stack-entry count, for boards the named options do not cover. */
  custom?: { state: unknown; count: number };
  /** Play animations at normal speed with full motion, for tests that watch one. */
  motion?: boolean;
} = {}) {
  await page.emulateMedia({ reducedMotion: motion ? "no-preference" : "reduce" });
  await page.route("**/card-data.json", (route) => route.fulfill({ json: database }));
  await page.route("**/card-data.ja.json", (route) => route.fulfill({ json: {
    "elder deep-fiend": { name: "老いたる深海鬼", oracle_text: elderJapanese },
    "akoum hellkite": { name: "アクームのヘルカイト", oracle_text: hellkiteJapanese },
  } }));
  await page.route("**/scryfall-data.json", (route) => route.fulfill({ json: {} }));
  await page.route("**/scryfall-sets.json", (route) => route.fulfill({ json: {} }));
  await page.addInitScript(({ language, dock, dx, dy, logPanelLastChoice, scale, motion }) => {
    // Seed schema 41 so the board also exercises the 41 -> 43 preferences migration.
    localStorage.setItem("phase-preferences", JSON.stringify({ version: 41, state: {
      language, stackDockSide: dock, logPanelLastChoice: logPanelLastChoice ?? "open", cardSize: "small", multiplayerBoardLayout: "focused",
      multiplayerSplitLayoutNudgeDismissed: true, animationSpeedMultiplier: motion ? 1 : 0,
      battlefieldCardDisplay: "full_card", cardPreviewMode: "side", boardBackground: "none", nativeEngineEnabled: false,
      priorityPassingMode: "FullControl",
      flexLayout: {
        gridBands: { top: { pct: 12, pxCap: 100 }, bottom: { pct: 18, pxCap: 150 } },
        widgets: { stackPanel: { dx, dy } }, scales: { stack: scale },
        opponentHudByTableSize: {}, activePreset: "custom",
      },
    } }));
    const observed = window as unknown as EngineObservation;
    observed.stackReviewMessages = [];
    observed.stackReviewCompletedMessages = [];
    observed.stackReviewPendingRequests = 0;
    type ActionLabel = { type?: string };
    type Request = {
      id?: number;
      type?: string;
      action?: ActionLabel;
      request?: { command?: { kind: string; action?: ActionLabel } };
    };
    type Position = { position?: string };
    type Reply = {
      id?: number;
      type?: string;
      data?: {
        kind?: string;
        outcome?: { status?: string };
        after?: Position | null;
        pair?: { kind?: string; snapshot?: { localPosition?: Position } };
      };
    };
    const directMutations = new Set([
      "submitAction", "submitInteraction", "submitAiActionProposal", "driveContest",
      "restoreState", "undoToCheckpoint", "resumeLocalGame",
    ]);
    // Each Worker has its own request IDs. Reads and captures also drain through this map.
    const workers = new WeakMap<Worker, Map<number, string | null>>();
    type PostArguments = [message: unknown, options?: Transferable[] | StructuredSerializeOptions];
    const send = Worker.prototype.postMessage as (...args: PostArguments) => void;
    Worker.prototype.postMessage = function (this: Worker, ...args: PostArguments) {
      // The reply is asynchronous. A synchronous post failure never enters the observer.
      send.apply(this, args);
      const request = args[0] as Request | null;
      if (typeof request?.id !== "number") return;

      let pending = workers.get(this);
      if (!pending) {
        const requests = new Map<number, string | null>();
        pending = requests;
        workers.set(this, requests);
        this.addEventListener("message", (event: MessageEvent) => {
          const reply = event.data as Reply | null;
          if (typeof reply?.id !== "number" || (reply.type !== "result" && reply.type !== "error")) return;
          const typedAction = requests.get(reply.id);
          if (typedAction === undefined) return;
          requests.delete(reply.id);
          observed.stackReviewPendingRequests--;

          const data = reply.data;
          const afterPosition = data?.after?.position;
          if (reply.type === "result" && typedAction && data?.kind === "completed"
            && data.outcome?.status === "applied" && data.pair?.kind === "read"
            && typeof afterPosition === "string" && data.pair.snapshot?.localPosition?.position === afterPosition) {
            observed.stackReviewCompletedMessages.push(typedAction);
          }
        });
      }

      const command = request.type === "mutateLocal" ? request.request?.command : undefined;
      const typedAction = command?.kind === "action" ? command.action?.type : undefined;
      if (!pending.has(request.id)) {
        pending.set(request.id, typedAction ?? null);
        observed.stackReviewPendingRequests++;
      }
      // The no-send checks include all real mutation requests, even refused ones.
      if (request.type === "mutateLocal") {
        observed.stackReviewMessages.push(typedAction ?? `mutateLocal:${command?.kind ?? "unknown"}`);
      } else if (request.type && directMutations.has(request.type)) {
        observed.stackReviewMessages.push(request.action?.type ?? request.type);
      }
    };
  }, { language, dock, dx, dy, logPanelLastChoice, scale, motion });
  await page.goto("/");
  await page.getByRole("button", { name: language === "ja" ? "ゲーム状態を読み込む" : "Load Game State", exact: true }).click();
  await page.getByRole("textbox").fill(JSON.stringify(custom ? custom.state : shockOnly ? shockBoardState() : landfall === "imagos" ? imagoBoardState() : landfall ? landfallBoardState(landfall) : modal ? modalBoardState(modal.targetCount, modal.paid) : boardState(withShock, targetCount, coveredShock)));
  await page.getByRole("button", { name: language === "ja" ? "読み込む" : "Load", exact: true }).click();
  await expect(page.getByTestId("player-area-0")).toBeVisible();
  await expect(page.locator("[data-stack-entry]")).toHaveCount(custom ? custom.count : shockOnly ? 1 : landfall ? landfall === "hellkites" ? 3 : landfall === "imagos" ? 2 : 1 : modal ? 4 : withShock ? 3 : 2);
  if (custom) {
    // The caller names the entries it cares about.
  } else if (shockOnly) {
    await expect(page.locator('[data-stack-entry="2"]')).toHaveAccessibleName("Shock");
  } else {
    // The ability's text is in its callout beside the panel, which hovering its card opens.
    // Focus opens it at every width (hover is off below 1024px, where a tap opens it).
    const entry = page.locator(`[data-stack-entry="${landfall ? 200 : triggerId}"]`);
    const bubble = await openCallout(page, entry);
    await expect(bubble).toContainText(
      landfall ? landfall === "hellkites" ? hellkiteTrigger : landfall === "imagos" ? imagoTrigger : geopedeTrigger : triggerText,
    );
    // Move focus off the entry and put the browser's Tab starting point back at the top of
    // the page, as on a fresh load: a blurred entry would otherwise stay the starting point.
    await page.evaluate(() => {
      const start = document.createElement("span");
      start.tabIndex = -1;
      document.body.prepend(start);
      start.focus();
      start.remove();
    });
    await expect(entry).not.toBeFocused();
  }
  await expect.poll(() => page.evaluate(() => {
    const observation = window as unknown as EngineObservation;
    return observation.stackReviewPendingRequests === 0
      && ["SetPhaseStops", "SetPriorityPassingMode", "UnAction"].every((action) =>
        observation.stackReviewCompletedMessages.includes(action));
  })).toBe(true);
  await page.mouse.move(0, 0);
  // Opening the callout and moving focus above may have scrolled the board (see resetBoardScroll).
  await resetBoardScroll(page);
  // A pre-cast board has no stack yet; its caster waits for the panel after casting.
  if (custom?.count === 0) return;
  await waitForStackPanel(page);
  // Mobile session setup deliberately ignores the saved open preference.
  // Exercise the shipped menu instead of mistaking storage for live UI state.
  if (logPanelLastChoice !== undefined) {
    const log = gameLog(page, language);
    if (await log.isVisible() !== (logPanelLastChoice === "open")) {
      await page.getByRole("button", { name: language === "ja" ? "ゲームメニュー" : "Game menu", exact: true }).click();
      await page.getByRole("button", {
        name: language === "ja"
          ? logPanelLastChoice === "open" ? "ゲームログを開く" : "ゲームログを閉じる"
          : logPanelLastChoice === "open" ? "Open Game Log" : "Close Game Log",
        exact: true,
      }).click();
    }
    await expectLogState(page, logPanelLastChoice, language);
    // The menu clicks may have scrolled the board again (see resetBoardScroll).
    await resetBoardScroll(page);
    await waitForStill(page.getByTestId("stack-panel"));
    await page.mouse.move(0, 0);
  }
}

// Wait for the shipped entrance spring before recording baseline geometry.
async function waitForStackPanel(page: Page) {
  await expect.poll(() => page.getByTestId("stack-panel").evaluate((panel) => {
    const style = getComputedStyle(panel.parentElement!);
    const transform = new DOMMatrixReadOnly(style.transform === "none" ? undefined : style.transform);
    return Math.abs(transform.e) < 0.05 && Number(style.opacity) > 0.999;
  })).toBe(true);
}

function gameLog(page: Page, language: "en" | "ja" = "en") {
  return page.getByRole("region", { name: language === "ja" ? "対戦ログパネル" : "Game log panel", exact: true });
}

async function expectLogState(page: Page, state: "open" | "closed", language: "en" | "ja" = "en") {
  if (state === "open") await expect(gameLog(page, language)).toBeVisible();
  else await expect(gameLog(page, language)).toHaveCount(0);
}

async function rectangle(control: Locator) {
  await expect(control).toBeVisible();
  const box = await control.boundingBox();
  if (!box) throw new Error("Visible stack control has no bounding box");
  return box;
}

async function headerRectangles(header: Locator, count: string) {
  const items = header.getByText("Stack", { exact: true })
    .or(header.getByText(count, { exact: true }))
    .or(header.getByRole("button"));
  await expect(items).toHaveCount(4);
  // Locator unions are in DOM order: title, count, dock, collapse.
  // One synchronous browser callback keeps the shared motion transform
  // identical for every rectangle, including the abutting button edges.
  return items.evaluateAll((elements) => elements.map((element) => {
    const { x, y, width, height } = element.getBoundingClientRect();
    return { x, y, width, height };
  }));
}

async function expectCompactEntry(entry: Locator) {
  // Browser rectangles retain subpixel noise and entrance/layout transforms.
  // Wait for the compact premise; do not require float identity with CSS sizes.
  await expect.poll(async () => {
    const box = await rectangle(entry);
    return Math.max(Math.abs(box.width - 112), Math.abs(box.height - 156));
  }).toBeLessThan(0.05);
}

async function hitTest(control: Locator) {
  await expect.poll(() => control.evaluate((element) => {
    const box = element.getBoundingClientRect();
    return [[0.5, 0.5], [0.15, 0.5], [0.85, 0.5], [0.5, 0.15], [0.5, 0.85]].every(([x, y]) => {
      const hit = document.elementFromPoint(box.x + box.width * x, box.y + box.height * y);
      return hit !== null && (hit === element || element.contains(hit));
    });
  })).toBe(true);
}

async function tap(page: Page, control: Locator) {
  await hitTest(control);
  const box = await rectangle(control);
  await page.touchscreen.tap(box.x + box.width / 2, box.y + box.height / 2);
}

async function tabTo(page: Page, control: Locator) {
  for (let index = 0; index < 150; index++) {
    // A control in an ability's callout exists only while that entry is active.
    if (await control.count() > 0 && await control.evaluate((element) => element === document.activeElement)) return;
    await page.keyboard.press("Tab");
  }
  await expect(control).toBeFocused();
}

/** The open ability callout: one at a time, beside the panel, holding an ability's text and controls. */
function shownCallout(page: Page) {
  return page.getByTestId("stack-callout");
}

/** Open an ability entry's callout the way a keyboard user does (focus, without scrolling the pile). */
async function openCallout(page: Page, entry: Locator) {
  await entry.evaluate((element) => (element as HTMLElement).focus({ preventScroll: true }));
  await expect(entry).toHaveAttribute("aria-describedby", /.+/);
  const bubble = page.locator(`[id="${await entry.getAttribute("aria-describedby")}"]`);
  await expect(bubble).toBeVisible();
  return bubble;
}

async function closeCallout(entry: Locator) {
  await entry.evaluate((element) => (element as HTMLElement).blur());
}

/** How far a control reaches outside its pile scroller's visible area (0 when wholly inside). */
async function clippedByPile(control: Locator) {
  return control.evaluate((element) => {
    const scroller = element.closest("[data-stack-pile-scroller]");
    if (!scroller) throw new Error("The control is not in the stack pile scroller");
    // The scroller's client area: inside its borders, clear of its scrollbars.
    const port = scroller.getBoundingClientRect();
    const top = port.top + scroller.clientTop;
    const bottom = top + scroller.clientHeight;
    const left = port.left + scroller.clientLeft;
    const right = left + scroller.clientWidth;
    const rect = element.getBoundingClientRect();
    return Math.max(0, top - rect.top, rect.bottom - bottom, left - rect.left, rect.right - right);
  });
}

/** A control the pile scroller holds outside its visible area is still reachable:
 *  by Tab (the browser scrolls the focused control into view) and by the
 *  mouse wheel from the clipped start, after which a tap at its centre reaches
 *  it. `clippedAtStart` states the case's premise, asserted either way; a
 *  control that starts wholly in view must take the tap there. The panel's top
 *  and header stay on screen meanwhile. */
async function expectReachableInPile(page: Page, control: Locator, { clippedAtStart }: { clippedAtStart: boolean }) {
  const panel = page.getByTestId("stack-panel");
  const scroller = control.locator("xpath=ancestor::*[@data-stack-pile-scroller][1]");
  const onScreen = async () => {
    const frame = await rectangle(panel);
    const viewport = page.viewportSize()!;
    expect(frame.y).toBeGreaterThanOrEqual(0);
    // The whole 44 px panel header (PANEL_HEADER_HEIGHT) stays on screen.
    expect(frame.y + 44).toBeLessThanOrEqual(viewport.height);
  };
  await onScreen();
  await expect(scroller).toHaveCSS("overflow-y", "auto");
  // The pile overflows its scroller (scrollEnd > 0), with no pixel metric assumed.
  expect(await scroller.evaluate((element) => element.scrollHeight - element.clientHeight)).toBeGreaterThan(0);
  const start = await scroller.evaluate((element) => element.scrollTop);
  if (clippedAtStart) {
    expect(await clippedByPile(control), "premise: the pile starts with the control clipped").toBeGreaterThan(0);
  } else {
    expect(await clippedByPile(control), "premise: the control starts wholly in the pile").toBe(0);
  }

  await tabTo(page, control);
  await expect(control).toBeFocused();
  await expect(control).toBeInViewport();
  await waitForStill(control);
  expect(await clippedByPile(control), "Tab brings the control wholly into the pile").toBe(0);
  await page.evaluate(() => (document.activeElement as HTMLElement | null)?.blur());

  // Back to the clipped start, then scroll as a pointer user does.
  await scroller.evaluate((element, start) => { element.scrollTop = start; }, start);
  await waitForStill(control);
  expect(await clippedByPile(control) > 0).toBe(clippedAtStart);
  const port = await rectangle(scroller);
  await page.mouse.move(port.x + port.width / 2, port.y + port.height / 2);
  const above = await control.evaluate((element) =>
    element.getBoundingClientRect().top < element.closest("[data-stack-pile-scroller]")!.getBoundingClientRect().top);
  for (let step = 0; step < 40 && await clippedByPile(control) > 0; step++) {
    await page.mouse.wheel(0, above ? -40 : 40);
    await page.waitForTimeout(30);
  }
  await waitForStill(control);
  expect(await clippedByPile(control), "the wheel brings the control wholly into the pile").toBe(0);
  const target = await rectangle(control);
  expect(await control.evaluate((element, point) => {
    const hit = document.elementFromPoint(point.x, point.y);
    return hit !== null && (hit === element || element.contains(hit));
  }, { x: target.x + target.width / 2, y: target.y + target.height / 2 }), "a tap at its centre reaches the control").toBe(true);
  await onScreen();
}

test("F1: compact Japanese trigger controls have separate touch hit areas", async ({ page }) => {
  await page.setViewportSize({ width: 390, height: 740 });
  await loadBoard(page, { language: "ja" });
  const entry = page.locator(`[data-stack-entry="${triggerId}"]`);
  await expectCompactEntry(entry);
  // The trigger resolves next, so its callout is open beside the panel.
  const bubble = shownCallout(page);
  await expect(entry).toHaveAttribute("aria-describedby", await bubble.getAttribute("id") ?? "");
  const reader = bubble.getByRole("button", { name: "能力の原文とカード本文を見る", exact: true });
  const more = bubble.getByRole("button", { name: "他1件", exact: true });
  const yieldControl = bubble.getByRole("button", { name: "この誘発を自動パス", exact: true });
  await tap(page, more);
  const targets = page.getByRole("dialog", { name: "すべての対象", exact: true });
  await expect(targets.locator("li")).toHaveText(targetIds.map(() => `→ ${mountainName}`));
  await expect(reader).toHaveAttribute("aria-expanded", "false");
  await page.keyboard.press("Escape");
  await tap(page, reader);
  const reference = page.getByRole("dialog", { name: "能力の原文とカード本文を見る", exact: true });
  await expect(reference).toContainText("あなたが老いたる深海鬼を唱えたとき、パーマネント最大４つを対象とし、それらをタップする。");
  await expect(more).toHaveAttribute("aria-expanded", "false");
  await page.keyboard.press("Escape");
  await tap(page, yieldControl);
  await expect(page.getByRole("menu", { name: "この誘発を自動パス", exact: true })).toBeVisible();
  await expect(page.getByRole("dialog")).toHaveCount(0);
});

for (const dock of ["left", "right"] as const) {
  test(`F2: ${dock} collapsed tab ignores outward saved translation and restores it on expand`, async ({ page }) => {
    const viewport = { width: 1700, height: 1000 };
    await page.setViewportSize(viewport);
    const dx = dock === "left" ? -60 : 60;
    // The desktop log is a separate 320px column, not part of the clipped board.
    // Close it so "off the board" also means off the browser viewport here.
    await loadBoard(page, { dock, dx, logPanelLastChoice: "closed" });
    const panel = page.getByTestId("stack-panel");
    const waitForPanelX = (x: number) => expect.poll(() => panel.evaluate((element, expectedX) => {
      const transform = getComputedStyle(element).transform;
      return Math.abs(new DOMMatrixReadOnly(transform === "none" ? undefined : transform).e - expectedX);
    }, x)).toBeLessThan(0.05);
    await waitForPanelX(0);
    expect(await page.evaluate(() => {
      const saved = JSON.parse(localStorage.getItem("phase-preferences")!);
      return { version: saved.version, dock: saved.state.stackDockSide, offset: saved.state.flexLayout.widgets.stackPanel };
    })).toEqual({ version: 43, dock, offset: { dx, dy: 0 } });
    const measureExpanded = () => panel.evaluate((element, dockSide) => {
      const widget = element.closest<HTMLElement>('[data-flex-zone="stackPanel"]');
      const board = widget?.closest<HTMLElement>(".contain-paint");
      if (!widget || !board) throw new Error("Stack widget has no paint-contained board");
      const boardBox = board.getBoundingClientRect();
      const widgetBox = widget.getBoundingClientRect();
      const panelBox = element.getBoundingClientRect();
      const style = getComputedStyle(widget);
      const transform = new DOMMatrixReadOnly(style.transform === "none" ? undefined : style.transform);
      const inset = Number.parseFloat(dockSide === "left" ? style.left : style.right);
      return {
        dx: transform.e, dy: transform.f, inset,
        before: { x: panelBox.x, y: panelBox.y, width: panelBox.width, height: panelBox.height },
        homeX: dockSide === "left" ? boardBox.left + inset : boardBox.right - inset - widgetBox.width,
        boardLeft: boardBox.left, boardRight: boardBox.right,
      };
    }, dock);
    // Sample all rectangles in one frame and wait for the rendered baseline,
    // not just one of the nested motion transforms.
    let expanded = await measureExpanded();
    await expect.poll(async () => {
      expanded = await measureExpanded();
      return expanded.before.x - expanded.homeX;
    }).toBeCloseTo(dx, 1);
    const before = expanded.before;
    // Storage alone proves nothing: require the rendered, unclamped saved offset
    // relative to the untransformed dock anchor before testing its suspension.
    expect(expanded.boardLeft).toBeCloseTo(0, 3);
    expect(expanded.boardRight).toBeCloseTo(viewport.width, 3);
    expect(expanded.inset).toBeCloseTo(112, 3);
    expect(expanded.dx).toBeCloseTo(dx, 3);
    expect(expanded.dy).toBeCloseTo(0, 3);
    expect(before.x).toBeGreaterThanOrEqual(0);
    expect(before.x + before.width).toBeLessThanOrEqual(viewport.width);
    // Reviewed head: collapse removes the inset and retains this measured dx.
    // Its settled 44px tab would be [-60,-16] or [1716,1760], entirely offscreen.
    const oldTabLeft = dock === "left"
      ? expanded.boardLeft + expanded.dx
      : expanded.boardRight + expanded.dx - 44;
    if (dock === "left") expect(oldTabLeft + 44).toBeLessThan(0);
    else expect(oldTabLeft).toBeGreaterThan(viewport.width);
    const scrollOffsets = () => panel.evaluate((element) => {
      const offsets: Array<{ left: number; top: number }> = [];
      for (let ancestor = element.parentElement; ancestor; ancestor = ancestor.parentElement) {
        offsets.push({ left: ancestor.scrollLeft, top: ancestor.scrollTop });
      }
      return offsets;
    });
    const beforeScroll = await scrollOffsets();
    const collapse = page.getByRole("button", { name: "Collapse stack panel", exact: true });
    await tap(page, collapse);
    const tab = page.getByTestId("stack-collapsed-tab");
    // The tab exists immediately, initially INSIDE the board on either head.
    // Bounds/hit tests before the collapse spring settles can reopen it before
    // the reviewed head carries it offscreen, falsely passing the regression.
    await waitForPanelX((dock === "left" ? -1 : 1) * (before.width - 44));
    await expect.poll(async () => {
      const box = await rectangle(tab);
      return box.x >= -0.1 && box.x + box.width <= viewport.width + 0.1
        && box.y >= 0 && box.y + box.height <= viewport.height;
    }).toBe(true);
    const box = await rectangle(tab);
    expect(box.width).toBeCloseTo(44, 3);
    await hitTest(tab);
    await page.mouse.click(box.x + box.width / 2, box.y + box.height / 2);
    await expect(collapse).toBeVisible();
    await waitForPanelX(0);
    await expect.poll(async () => Math.abs((await rectangle(panel)).x - before.x)).toBeLessThan(0.5);
    await expect.poll(async () => Math.abs((await rectangle(panel)).y - before.y)).toBeLessThan(0.5);
    expect(await scrollOffsets()).toEqual(beforeScroll);
    expect(await page.evaluate(() => {
      const saved = JSON.parse(localStorage.getItem("phase-preferences")!);
      return saved.state.flexLayout.widgets.stackPanel;
    })).toEqual({ dx, dy: 0 });
  });
}

for (const dismiss of ["Escape", "Close"] as const) {
  test(`F3: ${dismiss} returns focus to the raised overflow control below Shock`, async ({ page }) => {
    await page.setViewportSize({ width: 900, height: 900 });
    await loadBoard(page, { withShock: true });
    const entry = page.locator(`[data-stack-entry="${triggerId}"]`);
    const shock = page.locator('[data-stack-entry="2"]');
    expect(await entry.evaluate((element) => Number(getComputedStyle(element).zIndex)))
      .toBeLessThan(await shock.evaluate((element) => Number(getComputedStyle(element).zIndex)));
    // Tab from the covered trigger's card goes on into its callout beside the panel.
    const more = shownCallout(page).getByRole("button", { name: "+1 more", exact: true });
    await tabTo(page, more);
    await page.keyboard.press("Enter");
    const dialog = page.getByRole("dialog", { name: "All targets", exact: true });
    await expect(dialog).toBeFocused();
    await expect(dialog.locator("li")).toHaveText(targetIds.map(() => `→ ${mountainName}`));
    if (dismiss === "Escape") await page.keyboard.press("Escape");
    else {
      await page.keyboard.press("Tab");
      await expect(dialog.getByRole("button", { name: "Close", exact: true })).toBeFocused();
      await page.keyboard.press("Enter");
    }
    await expect(dialog).toHaveCount(0);
    await expect(more).toBeFocused();
    expect(await entry.evaluate((element) => Number(getComputedStyle(element).zIndex)))
      .toBeGreaterThan(await shock.evaluate((element) => Number(getComputedStyle(element).zIndex)));
    await hitTest(more);
    await page.keyboard.press("Tab");
    await expect(shownCallout(page).getByRole("button", { name: "Auto-pass this trigger", exact: true })).toBeFocused();
    await expect(entry).toHaveAttribute("aria-describedby", await shownCallout(page).getAttribute("id") ?? "");
  });
}

for (const key of ["Enter", "Space"]) {
  test(`F4: repeated ${key} toggles keep native focus and submit no game actions`, async ({ page }) => {
    await page.setViewportSize({ width: 900, height: 900 });
    await loadBoard(page);
    const collapse = page.getByRole("button", { name: "Collapse stack panel", exact: true });
    const tab = page.getByTestId("stack-collapsed-tab");
    await tabTo(page, collapse);
    // Setup and Tab navigation are outside the activation under test. Do not
    // filter action types: a toggle-induced pass, preference change or undo
    // must all fail, including submissions queued after the native key event.
    await expect.poll(() => page.evaluate(() =>
      (window as unknown as EngineObservation).stackReviewPendingRequests)).toBe(0);
    await page.evaluate(() => { (window as unknown as EngineObservation).stackReviewMessages = []; });
    for (let cycle = 0; cycle < 2; cycle++) {
      await page.keyboard.press(key);
      await expect(tab).toBeFocused();
      await hitTest(tab);
      expect(await page.evaluate(() => (window as unknown as EngineObservation).stackReviewMessages)).toEqual([]);
      await page.keyboard.press(key);
      await expect(collapse).toBeFocused();
      await hitTest(collapse);
      expect(await page.evaluate(() => (window as unknown as EngineObservation).stackReviewMessages)).toEqual([]);
    }
    expect(await page.evaluate(() => (window as unknown as EngineObservation).stackReviewMessages)).toEqual([]);
    // Positive reach guard: Space outside the panel really crosses the live
    // engine RPC boundary. A fallback/no-op observer cannot satisfy this.
    // CR 117.4: the pass answers the engine's pass offer, so it is sent as the
    // bound interaction mutation the engine issued (`mutateLocal:interaction`), not as a
    // bare PassPriority.
    await page.mouse.click(2, 2);
    await expect(collapse).not.toBeFocused();
    await page.keyboard.press("Space");
    await expect.poll(() => page.evaluate(() => (window as unknown as EngineObservation).stackReviewMessages)).toContain("mutateLocal:interaction");
  });
}

for (const count of [1, 2]) {
  test(`review F1: touch reads ${count} long target names without selecting the compact entry`, async ({ page }) => {
    await page.setViewportSize({ width: 390, height: 740 });
    await loadBoard(page, { targetCount: count });
    const entry = page.locator(`[data-stack-entry="${triggerId}"]`);
    await expectCompactEntry(entry);
    // Premise: real WASM projected exactly the selected long permanent labels, named in one chip.
    const bubble = shownCallout(page);
    const chips = bubble.getByTestId("stack-targets-chip");
    await expect(chips).toHaveText(`→ ${Array.from({ length: count }, () => mountainName).join(", ")}`);
    expect(await chips.first().evaluate((element) => {
      const range = document.createRange();
      range.selectNodeContents(element);
      return range.getBoundingClientRect().width;
    })).toBeGreaterThan(56); // the reviewed compact row's available width
    await page.evaluate(() => { (window as unknown as EngineObservation).stackReviewMessages = []; });
    await expect(page.locator("[data-card-preview]")).toHaveCount(0);
    const all = bubble.getByRole("button", { name: "All targets", exact: true });
    await tap(page, all);
    await expect(page.locator("[data-card-preview]")).toHaveCount(0);
    const dialog = page.getByRole("dialog", { name: "All targets", exact: true });
    await expect(dialog.locator("li")).toHaveText(Array.from({ length: count }, () => `→ ${mountainName}`));
    for (const item of await dialog.locator("li").all()) {
      expect(await item.evaluate((element) => {
        const range = document.createRange();
        range.selectNodeContents(element);
        const box = element.getBoundingClientRect();
        return Array.from(range.getClientRects()).every((rect) => rect.left >= box.left && rect.right <= box.right + 1);
      })).toBe(true);
    }
    expect(await page.evaluate(() => (window as unknown as EngineObservation).stackReviewMessages)).toEqual([]);
    await page.keyboard.press("Escape");
    await expect(all).toBeFocused();
    // Positive guard: activating the entry itself really opens its preview.
    await entry.tap();
    await expect(page.locator("[data-card-preview]").first()).toBeVisible();
  });
}

test("review F2: compact English ability glyphs stay readable beside both touch controls", async ({ page }) => {
  await page.setViewportSize({ width: 390, height: 740 });
  await loadBoard(page);
  const entry = page.locator(`[data-stack-entry="${triggerId}"]`);
  await expectCompactEntry(entry);
  // The save selects three distinct permanents; real WASM projects two names
  // and one additional target into the trigger's callout chip.
  const bubble = shownCallout(page);
  await expect(bubble.getByTestId("stack-targets-chip")).toHaveText(`→ ${mountainName}, ${mountainName} +1`);
  await expect(bubble.getByTestId("stack-read-ability")).toHaveCount(0);
  const more = bubble.getByRole("button", { name: "+1 more", exact: true });
  const yieldControl = bubble.getByRole("button", { name: "Auto-pass this trigger", exact: true });
  await hitTest(more);
  await hitTest(yieldControl);
  const description = bubble.getByText(triggerText, { exact: true });
  await expect(description).toBeVisible();
  // Inspect every non-space glyph's painted location. Text presence alone
  // passes when a control or a card covers the description.
  expect(await description.evaluate((element) => {
    const walker = document.createTreeWalker(element, NodeFilter.SHOW_TEXT);
    let glyphs = 0;
    for (let node = walker.nextNode(); node; node = walker.nextNode()) {
      const text = node.textContent ?? "";
      for (let index = 0; index < text.length; index++) {
        if (!text[index].trim()) continue;
        const range = document.createRange();
        range.setStart(node, index);
        range.setEnd(node, index + 1);
        const rect = range.getBoundingClientRect();
        if (rect.width <= 0 || rect.height <= 0) return false;
        const hit = document.elementFromPoint(rect.x + rect.width / 2, rect.y + rect.height / 2);
        if (!hit || !element.contains(hit)) return false;
        glyphs++;
      }
    }
    return glyphs > 0;
  })).toBe(true);
  const card = await rectangle(entry);
  const bubbleBox = await rectangle(bubble);
  expect(Math.min(
    Math.min(card.x + card.width, bubbleBox.x + bubbleBox.width) - Math.max(card.x, bubbleBox.x),
    Math.min(card.y + card.height, bubbleBox.y + bubbleBox.height) - Math.max(card.y, bubbleBox.y),
  )).toBeLessThanOrEqual(0.05);
  await tap(page, more);
  const targets = page.getByRole("dialog", { name: "All targets", exact: true });
  await expect(targets.locator("li")).toHaveText(targetIds.map(() => `→ ${mountainName}`));
  await page.keyboard.press("Escape");
  await tap(page, yieldControl);
  await expect(page.getByRole("menu", { name: "Auto-pass this trigger", exact: true })).toBeVisible();
});

test("review F3: narrowest panel keeps title/count and independent 44px header controls", async ({ page }) => {
  await page.setViewportSize({ width: 320, height: 740 });
  await loadBoard(page, { withShock: true });
  const panel = page.getByTestId("stack-panel");
  await expect(page.locator('[data-stack-entry="2"]')).toContainText("Shock");
  // Reach the narrow configuration before checking the actual hit boxes.
  // Width alone must not reject the reviewed head's even narrower panel.
  await waitForStill(panel);
  expect((await rectangle(panel)).width).toBeLessThanOrEqual(200.05);
  for (const side of ["left", "right"] as const) {
    const dock = page.getByRole("button", { name: `Dock stack on the ${side}`, exact: true });
    const collapse = page.getByRole("button", { name: "Collapse stack panel", exact: true });
    // Changing docks starts a new entrance spring. Neither measure nor tap
    // the header while it is still travelling across the board.
    await waitForStill(panel);
    const header = collapse.locator("..").locator("..");
    const [title, count, a, b] = await headerRectangles(header, "3");
    for (const box of [a, b]) {
      expect(box.width).toBeGreaterThanOrEqual(43.99); // Subpixel layout noise.
      expect(box.height).toBeGreaterThanOrEqual(43.99);
    }
    expect(a.x + a.width).toBeLessThanOrEqual(b.x + 0.05);
    await hitTest(dock);
    await hitTest(collapse);
    expect(title.x + title.width).toBeLessThanOrEqual(count.x + 0.05);
    expect(count.x + count.width).toBeLessThanOrEqual(a.x + 0.05);
    await tap(page, dock);
  }
  await waitForStill(panel);
  await tap(page, page.getByRole("button", { name: "Collapse stack panel", exact: true }));
  const tab = page.getByTestId("stack-collapsed-tab");
  // The tab appears while the collapse spring is still moving it. A tap aimed
  // at a position it is leaving would miss, so wait until it holds still.
  await waitForStill(tab);
  await tap(page, tab);
  await expect(page.getByRole("button", { name: "Collapse stack panel", exact: true })).toBeFocused();
});

test("review F4: covered Shock exposes a full 44px controller trigger without stealing adjacent controls", async ({ page }) => {
  await page.setViewportSize({ width: 390, height: 740 });
  await loadBoard(page, { withShock: true, coveredShock: true });
  const shock = page.locator('[data-stack-entry="2"]');
  const next = page.locator(`[data-stack-entry="${triggerId}"]`);
  expect(await shock.evaluate((element) => Number(getComputedStyle(element).zIndex)))
    .toBeLessThan(await next.evaluate((element) => Number(getComputedStyle(element).zIndex)));
  await expect(shock).toContainText("Shock");
  const tag = shock.getByRole("button", { name: longControllerName, exact: true });
  const box = await rectangle(tag);
  // The old name tooltip worked, but this production trigger was only 16px tall.
  expect(box.width).toBeGreaterThanOrEqual(43.99); // Subpixel layout noise.
  expect(box.height).toBeGreaterThanOrEqual(43.99);
  await hitTest(tag);
  await page.evaluate(() => { (window as unknown as EngineObservation).stackReviewMessages = []; });
  await page.touchscreen.tap(box.x + box.width / 2, box.y + 40);
  await expect(shock.getByRole("tooltip")).toHaveText(longControllerName);
  await expect(tag).toBeFocused();
  expect(await shock.evaluate((element) => Number(getComputedStyle(element).zIndex)))
    .toBeGreaterThan(await next.evaluate((element) => Number(getComputedStyle(element).zIndex)));
  // A player target is named the way the controller pill names that player: the WASM engine has
  // no lobby names and labels players "Player N", so the viewer reads "You". Verify it before opening the dialog.
  await expect(shock.getByTestId("stack-targets-chip")).toHaveText("→ You");
  await expect(shock.getByText(/Player \d/)).toHaveCount(0);
  const targets = shock.getByRole("button", { name: "All targets", exact: true });
  const targetBox = await rectangle(targets);
  expect(box.y + box.height).toBeLessThanOrEqual(targetBox.y);
  await hitTest(targets);
  await hitTest(page.getByRole("button", { name: "Collapse stack panel", exact: true }));
  await tap(page, targets);
  await expect(page.getByRole("dialog", { name: "All targets", exact: true }).locator("li")).toHaveText(["→ You"]);
  expect(await page.evaluate(() => (window as unknown as EngineObservation).stackReviewMessages)).toEqual([]);
});

// happy-dom has no layout, so the room the name leaves the tag is measured here.
test("a long player name leaves a covered copy's whole Copy tag in sight on the smallest card", async ({ page }) => {
  await page.setViewportSize({ width: 390, height: 740 });
  const board = boardState(true, targetIds.length, true);
  // Shock 5 is the spell; Shock 2, above it, becomes its copy.
  const shock = board.stack.find((entry) => entry.id === 2)!;
  const state = {
    ...board,
    objects: { ...board.objects, 2: { ...board.objects[2], is_token: true }, 5: { ...board.objects[2], id: 5, timestamp: 5 } },
    // A different target, so the two are not drawn as one group.
    stack: [{ ...shock, id: 5, source_id: 5, kind: { type: "Spell", data: {
      card_id: 3, actual_mana_spent: 1, ability: { source_id: 5, controller: 1, effect: shockEffect, targets: [{ Player: 1 }] },
    } } }, ...board.stack],
  };
  await loadBoard(page, { custom: { state, count: state.stack.length } });
  const copy = page.locator('[data-stack-entry="2"]');
  const card = await rectangle(copy);
  expect([card.width, card.height].map(Math.round)).toEqual([112, 156]);

  const tag = copy.getByTestId("stack-copy-badge");
  await expect(tag).toHaveText("Copy");
  const pill = copy.getByTestId("stack-controller-name-pill");
  await expect(pill).toHaveText(longControllerName);
  expect(await pill.evaluate((element) => element.scrollWidth > element.clientWidth), "the name is cut short").toBe(true);
  const [tagBox, pillBox] = [await rectangle(tag), await rectangle(pill)];
  expect(pillBox.x + pillBox.width).toBeLessThanOrEqual(tagBox.x);
  expect(tagBox.x + tagBox.width).toBeLessThanOrEqual(card.x + card.width);
  expect(tagBox.y + tagBox.height).toBeLessThanOrEqual((await rectangle(page.locator('[data-stack-entry="1"]'))).y);

  const name = await rectangle(copy.getByRole("button", { name: longControllerName, exact: true }));
  expect(name.width).toBeGreaterThanOrEqual(43.99); // Subpixel layout noise.
  expect(name.height).toBeGreaterThanOrEqual(43.99);
});

/** Garth's copy of Braingeyser with X paid, covered by Elder Deep-Fiend; `below` also puts Shock under it. */
function braingeyserCopyState(x: number, below = true) {
  const board = boardState(true, targetIds.length, true);
  const card = database.braingeyser;
  const copyId = 2;
  const state = {
    ...board,
    objects: {
      ...board.objects,
      2: {
        ...board.objects[2], id: copyId, card_id: 21, owner: 0, controller: 0,
        name: "Braingeyser", mana_cost: card.mana_cost, card_types: card.card_type,
        color: ["Blue"], base_color: ["Blue"], abilities: card.abilities, is_token: true,
      },
      5: { ...board.objects[2], id: 5, timestamp: 5 },
    },
    stack: [
      {
        ...board.stack[0], id: 5, source_id: 5, controller: 1, kind: { type: "Spell", data: {
          card_id: 3, actual_mana_spent: 1,
          ability: { source_id: 5, controller: 1, effect: shockEffect, targets: [{ Player: 1 }] },
        } },
      },
      {
        ...board.stack[0], id: copyId, source_id: copyId, controller: 0, kind: { type: "Spell", data: {
          card_id: 21, actual_mana_spent: x + 2,
          ability: { source_id: copyId, controller: 0, effect: braingeyserEffect, targets: [{ Player: 0 }], chosen_x: x },
        } },
      },
      ...board.stack.slice(1),
    ],
    // The engine's paid-fact snapshot for the copy: X is a paid fact of this cast.
    stack_paid_facts: { [copyId]: { actual_mana_spent: x + 2, x_value: x } },
  };
  return { state: { ...state, stack: below ? state.stack : state.stack.slice(1) }, copyId };
}

// Braingeyser is "Target player draws X cards." A cast copy with X covered by the
// spell above it keeps its whole Copy badge and X chip inside the 112px card.
for (const x of [2, 10, 100]) {
  test(`a covered Braingeyser copy keeps its Copy badge and X=${x} chip on the smallest card and the controller button tappable`, async ({ page }) => {
    await page.setViewportSize({ width: 390, height: 740 });
    const { state, copyId } = braingeyserCopyState(x);
    await loadBoard(page, { custom: { state, count: state.stack.length } });
    const copy = page.locator(`[data-stack-entry="${copyId}"]`);
    const cardBox = await rectangle(copy);
    expect([cardBox.width, cardBox.height].map(Math.round)).toEqual([112, 156]);
    const covering = await rectangle(page.locator('[data-stack-entry="1"]'));

    const chip = copy.getByTestId("stack-x-badge");
    await expect(chip).toHaveText(`X=${x}`);
    const badge = copy.getByTestId("stack-copy-badge");
    await expect(badge).toHaveText("Copy");
    const pill = copy.getByTestId("stack-controller-name-pill");
    await expect(pill).toBeVisible();
    // No room for the name here: its glyph stands whole in the pill, with no cut-off text beside it.
    await expect(pill).toHaveText("");
    expect(await pill.evaluate((element) => element.scrollWidth <= element.clientWidth)).toBe(true);
    const button = copy.getByTestId("stack-controller-name");
    const [chipBox, badgeBox, pillBox, buttonBox] = await Promise.all([
      rectangle(chip), rectangle(badge), rectangle(pill), rectangle(button),
    ]);
    // The whole chip, the badge and the name pill lie inside the card and above the covering card.
    for (const box of [chipBox, badgeBox, pillBox]) {
      expect(box.x).toBeGreaterThanOrEqual(cardBox.x - 0.5);
      expect(box.x + box.width).toBeLessThanOrEqual(cardBox.x + cardBox.width + 0.5);
      expect(box.y + box.height).toBeLessThanOrEqual(covering.y + 0.5);
    }
    // Chip, pill and badge are clear of each other.
    expect(apart(asRect(chipBox), asRect(badgeBox))).toBe(true);
    expect(apart(asRect(chipBox), asRect(pillBox))).toBe(true);
    expect(apart(asRect(badgeBox), asRect(pillBox))).toBe(true);
    // The chip is inside the controller button, which keeps its 44x44 target.
    expect(asRect(buttonBox).left).toBeLessThanOrEqual(asRect(chipBox).left + 0.5);
    expect(asRect(buttonBox).right).toBeGreaterThanOrEqual(asRect(chipBox).right - 0.5);
    expect(buttonBox.width).toBeGreaterThanOrEqual(43.99);
    expect(buttonBox.height).toBeGreaterThanOrEqual(43.99);
    // The X value is announced on the entry, and a real tap reaches the controller button.
    await expect(copy).toHaveAccessibleName(new RegExp(`X=${x}`));
    await tap(page, button);
    await expect(copy.getByRole("tooltip")).toHaveText("You");
    await expect(button).toBeFocused();
  });
}

// From 160px of card the X chip stands beside the name, from 200px the mana spent stands in it.
for (const { below, viewport, widths, chipText } of [
  { below: false, viewport: { width: 2560, height: 1440 }, widths: [200, 400], chipText: "X=2 \u00b7 4 mana" },
  { below: false, viewport: { width: 1440, height: 820 }, widths: [160, 199], chipText: "X=2" },
  { below: true, viewport: { width: 1440, height: 820 }, widths: [130, 159], chipText: "X=2" },
]) {
  test(`a covered Braingeyser copy keeps its X, its controller's name and its Copy badge on a card ${widths.join(" to ")}px wide`, async ({ page }) => {
    await page.setViewportSize(viewport);
    const { state, copyId } = braingeyserCopyState(2, below);
    await loadBoard(page, { custom: { state, count: state.stack.length }, scale: 1 });
    const copy = page.locator(`[data-stack-entry="${copyId}"]`);
    const card = await rectangle(copy);
    expect(card.width).toBeGreaterThanOrEqual(widths[0]!);
    expect(card.width).toBeLessThanOrEqual(widths[1]!);
    const chip = copy.getByTestId("stack-x-badge");
    await expect(chip).toHaveText(chipText);
    const pill = copy.getByTestId("stack-controller-name-pill");
    await expect(pill).toHaveText("You");
    expect(await pill.evaluate((element) => element.scrollWidth <= element.clientWidth), "the whole name shows").toBe(true);
    const boxes = [await rectangle(chip), await rectangle(pill), await rectangle(copy.getByTestId("stack-copy-badge"))];
    for (const [index, box] of boxes.entries()) {
      expect(box.x + box.width).toBeLessThanOrEqual(boxes[index + 1]?.x ?? card.x + card.width);
    }
  });
}

test("a top copy's spell details scroll clear of the Copy badge", async ({ page }) => {
  await page.setViewportSize({ width: 390, height: 740 });
  const state = mysticCopyBoardState();
  await loadBoard(page, { custom: { state, count: state.stack.length } });
  const entry = page.locator('[data-stack-entry="21"]');
  await expectCompactEntry(entry);
  await waitForStill(entry);
  const badge = entry.getByTestId("stack-copy-badge");
  await expect(badge).toHaveText("Copy");
  const details = entry.getByTestId("stack-spell-details");
  const modes = entry.getByRole("region", { name: "Selected modes", exact: true });
  const items = modes.locator("li");
  await expect(items).toHaveText([mysticCounterMode, mysticCounterMode, mysticCounterMode]);
  // All three modes target the Shock, in a fixed 44px row above the scroll box.
  const targets = entry.getByRole("button", { name: "+1 more", exact: true });
  await expect(targets).toBeVisible();
  await waitForStill(targets);
  const targetsBox = await rectangle(targets);
  expect(targetsBox.height).toBeGreaterThanOrEqual(43.99);
  expect(targetsBox.y + targetsBox.height).toBeLessThanOrEqual((await rectangle(details)).y + 0.5);
  // Premise: the chosen modes overflow the scroll viewport, so a mode can be taller than it.
  expect(await details.evaluate((element) => element.scrollHeight - element.clientHeight)).toBeGreaterThan(0);

  type Box = { x: number; y: number; width: number; height: number };
  const overlaps = (a: Box, b: Box) =>
    a.x + a.width > b.x + 0.5 && b.x + b.width > a.x + 0.5
    && a.y + a.height > b.y + 0.5 && b.y + b.height > a.y + 0.5;
  const inside = (inner: Box, outer: Box) =>
    inner.x >= outer.x - 0.5 && inner.y >= outer.y - 0.5
    && inner.x + inner.width <= outer.x + outer.width + 0.5
    && inner.y + inner.height <= outer.y + outer.height + 0.5;

  // A mode can be taller than the scroll box: its first and last lines of text each scroll clear.
  const lineBox = (item: Locator, end: "first" | "last", scroll: boolean) => item.evaluate((element, options) => {
    const viewport = element.closest<HTMLElement>('[data-testid="stack-spell-details"]')!;
    const range = document.createRange();
    range.selectNodeContents(element);
    const line = () => {
      const lines = Array.from(range.getClientRects()).filter(({ width, height }) => width > 0 && height > 0);
      return options.end === "first" ? lines[0] : lines[lines.length - 1];
    };
    if (options.scroll) {
      const box = viewport.getBoundingClientRect();
      viewport.scrollTop += line().top - box.top - (box.height - line().height) / 2;
    }
    const { x, y, width, height } = line();
    return { x, y, width, height };
  }, { end, scroll });

  for (let index = 0; index < 3; index++) {
    for (const end of ["first", "last"] as const) {
      await lineBox(items.nth(index), end, true);
      await waitForStill(items.nth(index));
      const box = await rectangle(details);
      expect(inside(await lineBox(items.nth(index), end, false), box), `mode ${index + 1}, ${end} line`).toBe(true);
      expect(overlaps(box, await rectangle(badge))).toBe(false);
    }
  }

  // A non-copy spell below keeps its column reaching the card's bottom.
  const shock = page.locator('[data-stack-entry="2"]');
  const shockCard = await rectangle(shock);
  const shockColumn = await rectangle(shock.getByTestId("stack-spell-column"));
  expect(Math.abs(shockColumn.y + shockColumn.height - (shockCard.y + shockCard.height))).toBeLessThanOrEqual(0.5);
});

test("a non-copy top spell keeps its column at the card's bottom edge and has no Copy badge", async ({ page }) => {
  await page.setViewportSize({ width: 390, height: 740 });
  // The same board, with is_token absent on the Confluence: represented by its card.
  const state = mysticCopyBoardState({ copy: false });
  await loadBoard(page, { custom: { state, count: state.stack.length } });
  const entry = page.locator('[data-stack-entry="21"]');
  await expectCompactEntry(entry);
  await waitForStill(entry);
  await expect(entry).toContainText("Mystic Confluence");
  await expect(entry.getByTestId("stack-copy-badge")).toHaveCount(0);
  const card = await rectangle(entry);
  const column = await rectangle(entry.getByTestId("stack-spell-column"));
  expect(Math.abs(column.y + column.height - (card.y + card.height))).toBeLessThanOrEqual(0.5);
});

// Second and third review boards, before any spell is cast: player 0's main phase, empty stack,
// printed cards in hand and untapped basic lands. The engine casts the spells through the game's
// own controls (castFireball, castOptPair), so the stack and its paid facts are the engine's.
function preCastBoardState(hand: Array<[number, CardExport]>, lands: Array<[number, CardExport]>, creatures: Array<[number, number, CardExport]>) {
  const template = boardState(false, 0, false).objects[10];
  // Mountain and Island have no colored mana symbols in their mana costs, so they are colorless (CR 202.2b);
  // these spells' and creatures' colors are their color identities.
  const colors = (card: CardExport) => (card.card_type as { core_types: string[] }).core_types.includes("Land") ? []
    : card.color_identity as string[];
  const object = (id: number, owner: number, zone: "Hand" | "Battlefield", card: CardExport) => {
    const fixed = (value: unknown) => (value as { value?: number } | null)?.value ?? null;
    return {
      ...template, id, card_id: id, owner, controller: owner, name: card.name, zone, timestamp: id,
      entered_battlefield_turn: zone === "Battlefield" ? 0 : null,
      card_types: card.card_type, mana_cost: card.mana_cost, abilities: card.abilities,
      power: fixed(card.power), base_power: fixed(card.power), toughness: fixed(card.toughness), base_toughness: fixed(card.toughness),
      color: colors(card), base_color: colors(card),
      ...(card.strive_cost ? { strive_cost: card.strive_cost } : {}),
      // A printed trigger is the card's own, base slot and live alike.
      ...(card.triggers?.length ? { trigger_definitions: card.triggers, base_trigger_definitions: card.triggers } : {}),
    };
  };
  const objects = [
    ...hand.map(([id, card]) => object(id, 0, "Hand", card)),
    ...lands.map(([id, card]) => object(id, 0, "Battlefield", card)),
    ...creatures.map(([id, owner, card]) => object(id, owner, "Battlefield", card)),
  ];
  const state = boardState(false, 0, false);
  return {
    ...state,
    log_player_names: ["Howard", "Chandra"],
    players: state.players.map((player) => player.id === 0 ? { ...player, hand: hand.map(([id]) => id) } : player),
    objects: Object.fromEntries(objects.map((entry) => [entry.id, entry])),
    battlefield: [...lands, ...creatures].map(([id]) => id),
    next_object_id: 101, next_timestamp: 101,
    stack: [],
  };
}

const optIds = [40, 41];
// loadBoard's display options, plus the viewport the test reads the stack at.
type CastOptions = Omit<Parameters<typeof loadBoard>[1] & object, "custom"> & { viewport?: { width: number; height: number } };

// Fireball is cast the way a player could: printed cost {X}{R}, X=4, four legal targets (both
// players and a Grizzly Bears on each side, CR 115.4), so {1} more for each target beyond the first
// makes 4 + 1 + 3 = 8 mana from eight Mountains. It is a sorcery, cast on an empty stack.
// With `crasher`, player 0 also controls a Festival Crasher (a fifth legal target, not chosen),
// whose trigger goes on the stack above Fireball.
async function castFireball(page: Page, { crasher = false, ...options }: CastOptions & { crasher?: boolean } = {}) {
  const bears = cardExport("grizzly bears");
  const mountains = Array.from({ length: 8 }, (_, index): [number, CardExport] => [50 + index, mountainExport]);
  const creatures: Array<[number, number, CardExport]> = [[30, 0, bears], [31, 1, bears], ...(crasher ? [[crasherId, 0, crasherExport] as [number, number, CardExport]] : [])];
  await castOnBoard(page, options, preCastBoardState([[2, fireballExport]], mountains, creatures), async (language) => {
    const game = gameStrings(language);
    await playFromHand(page, 2);
    // CR 601.2b: X is announced first, through the game's X chooser.
    await page.getByRole("spinbutton", { name: game.mana.chooseXInputAria, exact: true })
      .or(page.getByRole("textbox", { name: game.mana.chooseXInputAria, exact: true })).fill("4");
    await page.getByRole("button", { name: game.mana.confirmX.replace("{{value}}", "4"), exact: true }).click();
    // CR 601.2c: then the four targets: both players, then a Grizzly Bears on each side.
    const choosePlayer = (name: string) => new RegExp(`^${game.targeting.choosePlayerTarget.replace("{{name}}", name)}$`);
    const choices = page.locator("[data-board-choice-actions]");
    const you = choices.getByRole("button", { name: choosePlayer(game.player.you) });
    await you.click();
    // A chosen player leaves the list, so the remaining player button is the opponent's.
    await expect(you).toHaveCount(0);
    await choices.getByRole("button", { name: choosePlayer(".+") }).click();
    await page.locator('[data-permanent-card="30"]').click();
    await page.locator('[data-permanent-card="31"]').click();
    // The engine then asks for a division, though Fireball's damage is divided evenly as it resolves
    // with no choice (its 2017-11-17 ruling). With X=4 among four targets 1 each is that even split.
    const division = page.getByRole("dialog").filter({ has: page.getByRole("button", { name: game.choiceOverlay.confirm, exact: true }) });
    const increments = division.getByRole("button", { name: "+", exact: true });
    await expect(increments).toHaveCount(4);
    for (let index = 0; index < 4; index++) await increments.nth(index).click();
    await division.getByRole("button", { name: game.choiceOverlay.confirm, exact: true }).click();
  }, crasher ? 2 : 1);
  return page.locator("[data-stack-entry]").first();
}

// A real Shock under a real trigger: player 0 controls a Festival Crasher and a Mountain and casts
// Shock ({R}, one way to pay) at the opponent. Crasher's trigger goes on the stack above Shock
// (CR 603.3), and Full Control keeps priority with player 0 (CR 117.3c).
const crasherId = 32;
async function castShockUnderCrasher(page: Page, options: CastOptions = {}) {
  await castOnBoard(page, options, preCastBoardState([[2, shockExport]], [[50, mountainExport]], [[crasherId, 0, crasherExport]]), async (language) => {
    const game = gameStrings(language);
    await playFromHand(page, 2);
    const choosePlayer = new RegExp(`^${game.targeting.choosePlayerTarget.replace("{{name}}", ".+")}$`);
    const choices = page.locator("[data-board-choice-actions]");
    // The opponent: "You" is the other player button.
    await choices.getByRole("button", { name: choosePlayer }).filter({ hasNotText: game.player.you }).click();
  }, 2);
  const entries = page.locator("[data-stack-entry]");
  // Reach guard: the engine put the two rows there, Crasher's trigger on top of Shock.
  await expect(entries).toHaveCount(2);
  const shock = entries.filter({ hasText: "Shock" });
  const trigger = entries.filter({ has: page.getByTestId("stack-callout-toggle") });
  await expect(shock).toHaveCount(1);
  await expect(trigger).toHaveCount(1);
  await expect(trigger).toContainText("Festival Crasher");
  return { shock, trigger, triggerId: Number(await trigger.getAttribute("data-stack-entry")) };
}

// In a two-player game player 0 retains priority (CR 117.3c, Full Control) and casts two printed
// Opts for {U} each from two Islands. The two identical spells share one ×2 row.
async function castOptPair(page: Page, options: CastOptions = {}) {
  const islands: Array<[number, CardExport]> = [[50, islandExport], [51, islandExport]];
  await castOnBoard(page, options, preCastBoardState(optIds.map((id) => [id, optExport]), islands, []), async () => {
    const stack = page.locator("[data-stack-entry]");
    // Each Opt has one way to pay {U}: the engine taps an Island for it.
    await playFromHand(page, optIds[0]);
    await expect(stack).toHaveCount(1);
    await expect(page.locator(`[data-hand-card][data-object-id="${optIds[0]}"]`)).toHaveCount(0);
    // Still holding priority, cast the second.
    await playFromHand(page, optIds[1]);
    await expect(page.locator(`[data-hand-card][data-object-id="${optIds[1]}"]`)).toHaveCount(0);
    await expect(stack.first().getByTestId("stack-group-count")).toHaveText("×2");
  });
  return page.locator("[data-stack-entry]").first();
}

/** Puts every paint-contained board back at its scroll origin so geometry checks start from it.
 *  The board hides its overflow, so a wheel or touch drag cannot scroll it, but focus can, and
 *  Playwright scrolls such a box to bring a control into view before it clicks (the hand card's
 *  double click moved the board 192px sideways or 84px down on a 1920x1080 page), and the stack
 *  panel then sits that far off from where its layout puts it: hit tests and gaps measured
 *  against it fail only in the runs where the click scrolled. */
async function resetBoardScroll(page: Page) {
  await page.evaluate(() => {
    document.querySelectorAll<HTMLElement>(".contain-paint").forEach((board) => board.scrollTo(0, 0));
  });
}

async function castOnBoard(page: Page, { viewport, ...options }: CastOptions, state: unknown, cast: (language: "en" | "ja") => Promise<void>, count = 1) {
  // Cast at a desktop size where the hand fan and every target stay clear of even a 2x stack card,
  // then show the stack at the test's size.
  await page.setViewportSize({ width: 1920, height: 1080 });
  await loadBoard(page, { ...options, custom: { state, count: 0 } });
  await cast(options.language ?? "en");
  // The clicks above may have scrolled the board (see resetBoardScroll).
  await resetBoardScroll(page);
  await expect(page.locator("[data-stack-entry]")).toHaveCount(count);
  // Leave no hovered card inspected: at a phone size an inspected card opens as a modal preview.
  const preview = page.locator("[data-card-preview]");
  await page.mouse.move(0, 0);
  await expect(preview).toHaveCount(0);
  if (viewport) await page.setViewportSize(viewport);
  await expect(preview).toHaveCount(0);
  await waitForStackPanel(page);
  await waitForStill(page.locator("[data-stack-entry]").first());
}

async function playFromHand(page: Page, objectId: number) {
  const card = page.locator(`[data-hand-card][data-object-id="${objectId}"]`);
  await expect(card).toBeVisible();
  // A desktop click selects a hand card; a double click plays it.
  await dblclickVisibleHandCard(page, card);
}

// Shock cast in response to a landfall Imago trigger: the spell row follows an ability row.
function shockAfterImagoState() {
  const base = imagoBoardState();
  const shock = boardState(true, 0, false);
  return {
    ...base,
    objects: { ...base.objects, 2: shock.objects[2] },
    stack: [...base.stack, shock.stack.find((entry) => entry.id === 2)!],
  };
}

async function outlineOf(control: Locator) {
  return control.evaluate((element) => {
    const style = getComputedStyle(element);
    return { style: style.outlineStyle, width: Number.parseFloat(style.outlineWidth) };
  });
}

type Rect = { left: number; right: number; top: number; bottom: number };
const asRect = (box: { x: number; y: number; width: number; height: number }): Rect =>
  ({ left: box.x, right: box.x + box.width, top: box.y, bottom: box.y + box.height });
const apart = (a: Rect, b: Rect) => a.left >= b.right || a.right <= b.left || a.top >= b.bottom || a.bottom <= b.top;

// Card sizes: 156px high at the smallest (compact desktop scale 0.5), 335px at desktop scale 1, 670px at scale 2.
for (const { label, viewport, scale, xText } of [
  { label: "smallest card", viewport: { width: 390, height: 740 }, scale: 0.5, xText: "X=4" },
  { label: "desktop scale 1", viewport: { width: 1440, height: 900 }, scale: 1, xText: "X=4 \u00B7 8 mana" },
  { label: "desktop scale 2", viewport: { width: 1440, height: 1400 }, scale: 2, xText: "X=4 \u00B7 8 mana" },
]) {
  test(`third review F1/F3: Fireball X=4 keeps the whole cost, X=4, the name pill and Next apart, ${label}`, async ({ page }) => {
    const fireball = await castFireball(page, { scale, viewport });
    const badge = fireball.getByTestId("stack-x-badge");
    await expect(badge).toHaveText(xText);
    // The name is never squeezed by the wider chip.
    const name = fireball.getByTestId("stack-controller-name-pill");
    expect(await name.evaluate((element) => element.scrollWidth <= element.clientWidth)).toBe(true);
    // Two rows at most: the targets chip sits right under the name row, inside the card.
    const targetsChip = asRect(await rectangle(fireball.getByTestId("stack-targets-chip")));
    const nameRow = asRect(await rectangle(name));
    expect(targetsChip.top).toBeGreaterThanOrEqual(nameRow.bottom);
    expect(targetsChip.top - nameRow.bottom).toBeLessThanOrEqual(8);
    await expect(fireball.getByText(/^\d+ mana$/)).toHaveCount(0);
    // The pip box: the backdrop plus its symbols, measured from the rendered elements.
    const pips = await fireball.locator("[data-mana-cost-backdrop]").first().evaluate((backdrop) => {
      const symbols = Array.from(backdrop.parentElement!.children).filter((node) => node !== backdrop);
      const rects = [backdrop, ...symbols].map((node) => node.getBoundingClientRect());
      return {
        count: symbols.length,
        left: Math.min(...rects.map((rect) => rect.left)), right: Math.max(...rects.map((rect) => rect.right)),
        top: Math.min(...rects.map((rect) => rect.top)), bottom: Math.max(...rects.map((rect) => rect.bottom)),
      };
    });
    // Printed cost {X}{R}: exactly two symbols.
    expect(pips.count).toBe(2);
    const badgeRect = asRect(await rectangle(badge));
    const pillRect = asRect(await rectangle(fireball.getByTestId("stack-controller-name-pill")));
    // Lined up with the pill: left of it, same top and height, inside the card, below the title line.
    const cardRect = asRect(await rectangle(fireball));
    expect(badgeRect.right).toBeLessThanOrEqual(pillRect.left);
    // The printed title bar ends at 11% to 12% of the card's height: the row starts below it, so the card's name is never covered.
    expect(pillRect.top - cardRect.top).toBeGreaterThanOrEqual(cardRect.bottom - cardRect.top - (cardRect.bottom - cardRect.top) * 0.88 - 1);
    expect(Math.abs(badgeRect.top - pillRect.top)).toBeLessThan(0.75);
    expect(Math.abs(badgeRect.bottom - pillRect.bottom)).toBeLessThan(0.75);
    expect(badgeRect.left).toBeGreaterThanOrEqual(cardRect.left);
    expect(badgeRect.right).toBeLessThanOrEqual(cardRect.right);
    const next = fireball.getByTestId("stack-next-badge");
    await expect(next).toHaveText("Next");
    // All six pairs of the whole cost, the X chip, the name pill and Next are clear of each other.
    const parts: Array<[string, Rect]> = [
      ["cost", pips], ["X chip", badgeRect], ["name pill", pillRect], ["Next", asRect(await rectangle(next))],
    ];
    const touching = parts.flatMap(([a, ra], i) => parts.slice(i + 1)
      .filter(([, rb]) => !apart(ra, rb)).map(([b]) => `${a} / ${b}`));
    expect(touching).toEqual([]);
    // Next keeps `main`'s place, 8px above the card: raising it further would push it out of a
    // phone's stack panel, which clips above its first card.
    expect(Math.abs(parts[3][1].top - (cardRect.top - 8))).toBeLessThan(0.75);
  });
}

// Premise of the Fireball tests: the stack entry the engine made is a legal completed X=4 cast with
// four targets, paid with 8 mana, and its printed cost still shows two pips.
test("third review F3 premise: the engine-cast Fireball is X=4 for 8 mana among both players and two Bears", async ({ page }) => {
  const fireball = await castFireball(page, { scale: 1, viewport: { width: 1440, height: 900 } });
  await expect(page.locator("[data-stack-entry]")).toHaveCount(1);
  await expect(fireball).toHaveAccessibleName("Fireball");
  await expect(fireball.getByTestId("stack-x-badge")).toHaveText("X=4 · 8 mana");
  // Printed cost {X}{R}: two symbols beside the backdrop, not the 8 mana paid.
  expect(await fireball.locator("[data-mana-cost-backdrop]").first().evaluate((backdrop) => backdrop.parentElement!.children.length - 1)).toBe(2);
  await fireball.getByRole("button", { name: "+2 more", exact: true }).click();
  await expect(page.getByRole("dialog", { name: "All targets", exact: true }).locator("li"))
    .toHaveText(["→ You", /^→ (?!You$).+$/, "→ Grizzly Bears", "→ Grizzly Bears"]);
});

// The X chip reads through the game's templates (stack.paidXValue, stack.paidManaSpent and the joint
// stack.paidXValueWithMana), so it follows the viewer's language on compact and wide cards.
for (const { label, viewport, scale, xText } of [
  { label: "smallest card", viewport: { width: 390, height: 740 }, scale: 0.5, xText: "X=4" },
  { label: "desktop scale 1", viewport: { width: 1440, height: 900 }, scale: 1, xText: "X=4 · 8マナ" },
]) {
  test(`third review F6: the X chip and its tooltip use the localized templates in Japanese, ${label}`, async ({ page }) => {
    const fireball = await castFireball(page, { language: "ja", scale, viewport });
    const badge = fireball.getByTestId("stack-x-badge");
    await expect(badge).toHaveText(xText);
    await expect(badge).toHaveAttribute("title", xText);
  });
}

test("second review F2/F3: the targets chip shows its whole count and both buttons keep a focus outline in forced-colors mode", async ({ page }) => {
  const fireball = await castFireball(page, { viewport: { width: 390, height: 740 } });
  const more = fireball.getByRole("button", { name: "+2 more", exact: true });
  const chip = more.getByTestId("stack-targets-chip");
  // "→ You, <opponent> +2": the names may truncate, the count never does.
  await expect(chip).toHaveText(/^→ You, .+ \+2$/);
  const count = chip.getByTestId("stack-targets-count");
  await expect(count).toHaveText("+2");
  expect(await count.evaluate((element) => element.scrollWidth <= element.clientWidth)).toBe(true);
  const countRect = asRect(await rectangle(count));
  const cardRect = asRect(await rectangle(fireball));
  expect(countRect.right).toBeLessThanOrEqual(cardRect.right);
  const tag = fireball.getByTestId("stack-controller-name");
  const pill = tag.getByTestId("stack-controller-name-pill");
  for (const colors of ["none", "active"] as const) {
    await page.emulateMedia({ forcedColors: colors, reducedMotion: "reduce" });
    for (const [button, indicator] of [[more, chip], [tag, pill]] as const) {
      await tabTo(page, button);
      await expect(button).toBeFocused();
      const outline = await outlineOf(indicator);
      expect(outline.style).not.toBe("none");
      expect(outline.width).toBeGreaterThan(0);
    }
  }
});

// 156px cards: a 1280x900 desktop at stack scale 0.5. 167px cards (120 wide, Imago covers Shock's first 23px):
// a 768x1024 tablet at stack scale 1; 165px and 170px cards: the same tablet at stack scale 0.988 and 1.02.
for (const { label, viewport, scale, cardHeight } of [
  { label: "156px cards", viewport: { width: 1280, height: 900 }, scale: 0.5, cardHeight: 156 },
  { label: "165px cards", viewport: { width: 768, height: 1024 }, scale: 0.988, cardHeight: 165 },
  { label: "167px cards", viewport: { width: 768, height: 1024 }, scale: 1, cardHeight: 167 },
  // 170px: the overlap reaches the 26px cap while the pill's usual top is 25px.
  { label: "170px cards", viewport: { width: 768, height: 1024 }, scale: 1.02, cardHeight: 170 },
]) {
  test(`second and third review F4/F2: the whole target of Shock is hittable under an Imago row whose text is in its callout, ${label}`, async ({ page }) => {
    await page.setViewportSize(viewport);
    await loadBoard(page, { scale, custom: { state: shockAfterImagoState(), count: 3 } });
    const imago = page.locator('[data-stack-entry="201"]');
    const shock = page.locator('[data-stack-entry="2"]');
    // Imago's text and controls open beside the panel, off every card.
    const bubble = await openCallout(page, imago);
    await expect(bubble).toContainText(imagoTrigger);
    const bubbleBox = await rectangle(bubble);
    const panelBox = await rectangle(page.getByTestId("stack-panel"));
    expect(bubbleBox.x + bubbleBox.width <= panelBox.x + 0.05 || bubbleBox.x >= panelBox.x + panelBox.width - 0.05).toBe(true);
    await closeCallout(imago);
    await page.mouse.move(0, 0);
    // Premise: an ability row now steps like a spell's, by its name strip alone, so Imago's card
    // reaches past Shock's top edge and nothing of Imago is drawn over Shock unless it is raised.
    const imagoBox = await rectangle(imago);
    const shockBox = await rectangle(shock);
    expect(Math.round(imagoBox.height)).toBe(cardHeight);
    expect(shockBox.y - imagoBox.y).toBeLessThan(64);
    expect(await imago.evaluate((element) => Number(getComputedStyle(element).zIndex)))
      .toBeLessThan(await shock.evaluate((element) => Number(getComputedStyle(element).zIndex)));
    const tag = shock.getByTestId("stack-controller-name");
    const box = await rectangle(tag);
    expect(box.height).toBeGreaterThanOrEqual(43.99);
    await hitTest(tag);
    // Every pixel row of the button, at its left edge, middle and right edge, reaches it.
    expect(await tag.evaluate((element) => {
      const rect = element.getBoundingClientRect();
      const misses: string[] = [];
      for (let y = 0.5; y < rect.height; y += 1) {
        for (const x of [1, rect.width / 2, rect.width - 1]) {
          const hit = document.elementFromPoint(rect.x + x, rect.y + y);
          if (hit === null || !(hit === element || element.contains(hit))) misses.push(`${Math.round(x)},${y}`);
        }
      }
      return misses;
    })).toEqual([]);
  });
}

test("third review F4: a tap in the top-left corner of a x2 row's name button reaches the button", async ({ page }) => {
  const row = await castOptPair(page, { viewport: { width: 390, height: 620 } });
  // Both engine-cast Opts are in this one row.
  await expect(page.locator("[data-stack-entry]")).toHaveCount(1);
  const badge = row.getByTestId("stack-group-count");
  await expect(badge).toHaveText("\u00D72");
  const tag = row.getByTestId("stack-controller-name");
  // This short screen leaves the panel shorter than the row, so the pile
  // scroller shows the pile's end (#11119) and the button can sit above the
  // scroller's visible area: bring it into view first, as a player scrolling
  // the pile would.
  await expectReachableInPile(page, tag, { clippedAtStart: true });
  const tagBox = await rectangle(tag);
  const badgeRect = asRect(await rectangle(badge));
  // Premise: the badge really covers part of the button's top-left corner.
  expect(apart(badgeRect, asRect(tagBox))).toBe(false);
  const point = { x: Math.max(tagBox.x, badgeRect.left) + 2, y: tagBox.y + 2 };
  expect(point.x).toBeLessThan(badgeRect.right);
  expect(point.y).toBeLessThan(badgeRect.bottom);
  const controller = await tag.getAttribute("aria-label");
  expect(controller).toBeTruthy();
  await expect(row.getByRole("tooltip")).toHaveCount(0);
  // A real touch tap at that corner, through the badge, reaches the button.
  await page.touchscreen.tap(point.x, point.y);
  await expect(tag).toBeFocused();
  await expect(row.getByRole("tooltip")).toHaveText(controller!);
});

for (const targetCount of [1, 2] as const) {
  for (const paid of [false, true]) {
    test(`prereview F1: compact modal spell separates ${targetCount} targets, ${paid ? "paid chips" : "no paid chips"} and every selected mode`, async ({ page }) => {
      await page.setViewportSize({ width: 390, height: 740 });
      await loadBoard(page, { modal: { targetCount, paid } });
      const entry = page.locator(`[data-stack-entry="${modalId}"]`);
      await expectCompactEntry(entry);
      await waitForStill(entry);
      await expect(entry).toContainText("Cryptic Command");
      const modes = entry.getByRole("region", { name: "Selected modes", exact: true });
      const expectedModes = [crypticModes[0], crypticModes[targetCount === 2 ? 1 : 3]];
      const expectedTargets = targetCount === 2 ? ["Shock", mountainName] : ["Shock"];
      await expect(modes.locator("li")).toHaveText(expectedModes);
      // One targets chip names every target here (two at most, so no count); paid facts keep their chips.
      await expect(entry.getByTestId("stack-targets-chip")).toHaveText(`→ ${expectedTargets.join(", ")}`);
      const chips = [entry.getByTestId("stack-targets-chip"), ...(paid ? ["4 mana", "1 color"] : []).map((label) => entry.getByText(label, { exact: true }))];
      for (const chip of chips) {
        await expect(chip).toHaveCount(1);
        // A nonintersecting but clipped chip is not readable either.
        await chip.scrollIntoViewIfNeeded();
        await waitForStill(chip);
        await hitTest(chip);
        // The old independently anchored footer crosses the target/paid band.
        // Permit only subpixel noise, not a positive-area intersection.
        await expect.poll(async () => {
          const a = await rectangle(chip);
          const b = await rectangle(modes);
          return Math.min(
            Math.min(a.x + a.width, b.x + b.width) - Math.max(a.x, b.x),
            Math.min(a.y + a.height, b.y + b.height) - Math.max(a.y, b.y),
          );
        }).toBeLessThanOrEqual(0.05);
      }
      const all = entry.getByRole("button", { name: "All targets", exact: true });
      const control = await rectangle(all);
      expect(control.width).toBeGreaterThanOrEqual(43.99);
      expect(control.height).toBeGreaterThanOrEqual(43.99);
      await hitTest(all);
      // The modes heading and every mode must be readable, not just present
      // in the DOM. Scroll the bounded details as each glyph needs it;
      // native hit testing rejects clipping, horizontal overflow and occlusion.
      const texts = [
        // Target chips may truncate; their full text is asserted in the dialog.
        modes.getByText("Selected modes", { exact: true }),
        ...await modes.locator("li").all(),
      ];
      for (const text of texts) {
        expect(await text.evaluate((element) => {
          const viewport = element.closest<HTMLElement>('[data-testid="stack-spell-details"]')!;
          const box = viewport.getBoundingClientRect();
          const walker = document.createTreeWalker(element, NodeFilter.SHOW_TEXT);
          let glyphs = 0;
          for (let node = walker.nextNode(); node; node = walker.nextNode()) {
            const content = node.textContent ?? "";
            for (let index = 0; index < content.length; index++) {
              if (!content[index].trim()) continue;
              const range = document.createRange();
              range.setStart(node, index);
              range.setEnd(node, index + 1);
              const before = range.getBoundingClientRect();
              viewport.scrollTop += Math.ceil(Math.max(0, before.bottom - box.bottom)) - Math.ceil(Math.max(0, box.top - before.top));
              const rect = range.getBoundingClientRect();
              if (rect.width <= 0 || rect.height <= 0
                || rect.left < box.left - 0.05 || rect.right > box.right + 0.05
                || rect.top < box.top - 0.05 || rect.bottom > box.bottom + 0.05) return false;
              const hit = document.elementFromPoint(rect.x + rect.width / 2, rect.y + rect.height / 2);
              if (!hit || !element.contains(hit)) return false;
              glyphs++;
            }
          }
          return glyphs > 0;
        })).toBe(true);
      }
      await page.evaluate(() => { (window as unknown as EngineObservation).stackReviewMessages = []; });
      await tap(page, all);
      const dialog = page.getByRole("dialog", { name: "All targets", exact: true });
      await expect(dialog.locator("li")).toHaveText(expectedTargets.map((label) => `→ ${label}`));
      await expect(page.locator("[data-card-preview]")).toHaveCount(0);
      await page.keyboard.press("Escape");
      await expect(all).toBeFocused();
      expect(await page.evaluate(() => (window as unknown as EngineObservation).stackReviewMessages)).toEqual([]);
    });
  }
}

async function waitForStill(element: Locator) {
  // Four consecutive rendered frames, not a fixed sleep per matrix control.
  // Compare with the initial frame so slow cumulative motion still fails.
  await expect.poll(() => element.evaluate(async (node) => {
    const start = node.getBoundingClientRect();
    let movement = 0;
    for (let frame = 0; frame < 4; frame++) {
      const { promise, resolve } = Promise.withResolvers<void>();
      requestAnimationFrame(() => resolve());
      await promise;
      const box = node.getBoundingClientRect();
      movement = Math.max(movement, Math.abs(start.x - box.x) + Math.abs(start.y - box.y)
        + Math.abs(start.width - box.width) + Math.abs(start.height - box.height));
    }
    return movement;
  }), { intervals: [50] }).toBeLessThan(0.05);
}

// Browser witnesses only. Geometry combinations live in StackDisplayGeometry.
for (const { dock, scale, width } of [
  { dock: "left", scale: 0.5, width: 390 },
  { dock: "right", scale: 0.5, width: 390 },
  { dock: "right", scale: 2, width: 320 },
] as const) {
    const logPanelLastChoice = "closed";
    test(`third review F1: adjacent ability controls belong to their own entry, ${dock}, ${scale}x, ${width}px`, async ({ page }) => {
      await page.setViewportSize({ width, height: 1000 });
      await loadBoard(page, { language: "ja", dock, scale, landfall: "hellkites", logPanelLastChoice });
      const entries = [200, 201, 202].map((id) => page.locator(`[data-stack-entry="${id}"]`));
      // Player targets are named like the controller pill, in Japanese here: "あなた" (you), then the
      // opponent's lobby name, never the engine's "Player N".
      const labels: (string | RegExp)[] = ["あなた", /^(?!Player \d)\S.*$/, "Akoum Hellkite"];
      // The chip and dialog text for entry `index`: exact for a known name, a pattern for the opponent's.
      const arrowLabel = (index: number): string | RegExp => {
        const label = labels[index];
        return typeof label === "string" ? `→ ${label}` : new RegExp(`^→ ${label.source.slice(1)}`);
      };
      // Each entry's reader, targets and yield sit in its own callout beside the panel, which
      // shows for one entry at a time; its controller pill stays on its card.
      const bubble = shownCallout(page);
      const calloutControls = [
        bubble.getByRole("button", { name: "能力の原文とカード本文を見る", exact: true }),
        bubble.getByRole("button", { name: "すべての対象", exact: true }),
        bubble.getByRole("button", { name: "この誘発を自動パス", exact: true }),
      ];
      const tags = entries.map((entry) => entry.getByTestId("stack-controller-name"));
      // Reach: separate WASM-authored groups, not three fabricated display rows.
      for (const [index, entry] of entries.entries()) {
        const own = await openCallout(page, entry);
        await expect(own).toContainText(hellkiteTrigger);
        const expected = arrowLabel(index);
        await expect(own.getByTestId("stack-targets-chip")).toHaveText(expected);
        await closeCallout(entry);
      }
      if (scale === 0.5) for (const entry of entries) await expectCompactEntry(entry);
      await page.evaluate(() => { (window as unknown as EngineObservation).stackReviewMessages = []; });
        await expectLogState(page, logPanelLastChoice, "ja");
        await waitForStill(entries[2]);
        if (width === 320) {
          // No bubble fits beside a 2x panel on a 320px screen, so none opens unasked; ask for the top one.
          await expect(bubble).toHaveCount(0);
          await openCallout(page, entries[2]);
          await waitForStill(bubble);
        }
        // All pairs: every controller pill and the open callout's controls.
        const boxes = await Promise.all([...tags, ...calloutControls].map(rectangle));
        for (const [index, a] of boxes.entries()) {
          expect(a.width).toBeGreaterThanOrEqual(43.99);
          expect(a.height).toBeGreaterThanOrEqual(43.99);
          for (const b of boxes.slice(index + 1)) {
            expect(Math.min(
              Math.min(a.x + a.width, b.x + b.width) - Math.max(a.x, b.x),
              Math.min(a.y + a.height, b.y + b.height) - Math.max(a.y, b.y),
            )).toBeLessThanOrEqual(0.05);
          }
        }
        for (const [entryIndex, entry] of entries.entries()) {
          // Release the previous entry's raised focus, then make this entry the active one.
          await page.touchscreen.tap(0, 0);
          await openCallout(page, entries[entryIndex]);
          for (const [slot, control] of [...calloutControls, tags[entryIndex]].entries()) {
            await control.scrollIntoViewIfNeeded();
            await waitForStill(control);
            await tap(page, control);
            // The open surface belongs to this entry: its callout is the one the card names.
            if (slot < 3) {
              await expect(control).toHaveAttribute("aria-expanded", "true");
              await expect(entry).toHaveAttribute("aria-describedby", await bubble.getAttribute("id") ?? "");
              await expect(page.getByTestId("stack-callout")).toHaveCount(1);
            }
            if (slot === 0) {
              await expect(page.getByRole("dialog")).toContainText(hellkiteJapanese);
            } else if (slot === 1) {
              await expect(page.getByRole("dialog").locator("li")).toHaveText([arrowLabel(entryIndex)]);
            } else if (slot === 2) {
              await expect(page.getByRole("menu", { name: "この誘発を自動パス", exact: true })).toBeVisible();
              await expect(page.getByRole("dialog")).toHaveCount(0);
            } else {
              await expect(entries[entryIndex].getByRole("tooltip")).toHaveText(await control.getAttribute("aria-label") ?? "");
            }
            await page.keyboard.press("Escape");
            if (slot < 3) await expect(control).toHaveAttribute("aria-expanded", "false");
          }
        }
      expect(await page.evaluate(() => (window as unknown as EngineObservation).stackReviewMessages)).toEqual([]);
    });
}

for (const dock of ["left", "right"] as const) {
    const scale = 2;
    test(`latest F2: bounded header and rail, ${dock}, ${scale}x`, async ({ page }) => {
      await page.setViewportSize({ width: 320, height: 844 });
      await loadBoard(page, { dock, scale, landfall: "geopede", logPanelLastChoice: "closed" });
      const entry = page.locator('[data-stack-entry="200"]');
      // 320px at 2x: no bubble fits beside the panel, so none opens unasked; ask for this one.
      await expect(shownCallout(page)).toHaveCount(0);
      await expect(await openCallout(page, entry)).toContainText(geopedeTrigger);
      await closeCallout(entry);
      await expect(shownCallout(page)).toHaveCount(0);
      await expect(entry).toHaveAccessibleName(/Tunneling Geopede/);
      // Premise: the persisted supported 2x setting really reached a large
      // card. Do not let a preference-migration/reset silently test 0.5x.
      expect(await page.evaluate(() => JSON.parse(localStorage.getItem("phase-preferences")!)
        .state.flexLayout.scales.stack)).toBe(scale);
      if (scale === 2) expect((await rectangle(entry)).width).toBeGreaterThan(200);
      const panel = page.getByTestId("stack-panel");
      const board = panel.locator('xpath=ancestor::*[contains(concat(" ", normalize-space(@class), " "), " contain-paint ")][1]');
        await expectLogState(page, "closed");
        await waitForStill(panel);
        const bounds = await rectangle(board);
        const frame = await rectangle(panel);
        expect(frame.x).toBeGreaterThanOrEqual(bounds.x - 0.05);
        expect(frame.x + frame.width).toBeLessThanOrEqual(bounds.x + bounds.width + 0.05);
        const swap = page.getByRole("button", { name: `Dock stack on the ${dock === "left" ? "right" : "left"}`, exact: true });
        const collapse = page.getByRole("button", { name: "Collapse stack panel", exact: true });
        const header = collapse.locator("..").locator("..");
        const boxes = await headerRectangles(header, "1");
        for (const [index, box] of boxes.entries()) {
          expect(box.x).toBeGreaterThanOrEqual(bounds.x - 0.05);
          expect(box.x + box.width).toBeLessThanOrEqual(bounds.x + bounds.width + 0.05);
          if (index > 0) expect(boxes[index - 1].x + boxes[index - 1].width).toBeLessThanOrEqual(box.x + 0.05);
          if (index >= 2) {
            expect(box.width).toBeGreaterThanOrEqual(43.99);
            expect(box.height).toBeGreaterThanOrEqual(43.99);
          }
        }
        await hitTest(swap);
        await hitTest(collapse);
        // The single trigger resolves next; a tap on its card opens its callout, inside the viewport.
        const point = await stripPoint(entry);
        await page.touchscreen.tap(point.x, point.y);
        await expect(shownCallout(page)).toContainText(geopedeTrigger);
        await expect(page.locator("[data-card-preview]")).toHaveCount(0);
        const yieldControl = shownCallout(page).getByRole("button", { name: "Auto-pass this trigger", exact: true });
        const bubbleBox = await rectangle(shownCallout(page));
        expect(bubbleBox.x).toBeGreaterThanOrEqual(-0.05);
        expect(bubbleBox.x + bubbleBox.width).toBeLessThanOrEqual(320.05);
        await waitForStill(yieldControl);
        await tap(page, yieldControl);
        await expect(page.getByRole("menu", { name: "Auto-pass this trigger", exact: true })).toBeVisible();
        await page.keyboard.press("Escape");
        await tap(page, collapse);
        const tab = page.getByTestId("stack-collapsed-tab");
        await waitForStill(tab);
        await tap(page, tab);
        await waitForStill(panel);
        await expect(collapse).toBeFocused();
        // Exercise the real dock action, then restore this matrix's dock.
        await tap(page, swap);
        const back = page.getByRole("button", { name: `Dock stack on the ${dock}`, exact: true });
        await waitForStill(back);
        await tap(page, back);
        await waitForStill(panel);
    });
}

async function expectBoundedHeader(page: Page, inset = 0, count = "1") {
  const panel = page.getByTestId("stack-panel");
  await waitForStill(panel);
  const board = panel.locator('xpath=ancestor::*[contains(concat(" ", normalize-space(@class), " "), " contain-paint ")][1]');
  const bounds = await rectangle(board);
  const frame = await rectangle(panel);
  expect(frame.x).toBeGreaterThanOrEqual(bounds.x + inset - 0.05);
  expect(frame.x + frame.width).toBeLessThanOrEqual(bounds.x + bounds.width - inset + 0.05);
  expect(frame.y).toBeGreaterThanOrEqual(bounds.y + inset - 0.05);
  expect(frame.y + frame.height).toBeLessThanOrEqual(bounds.y + bounds.height - inset + 0.05);
  const collapse = page.getByRole("button", { name: "Collapse stack panel", exact: true });
  const header = collapse.locator("..").locator("..");
  const boxes = await headerRectangles(header, count);
  for (const [index, box] of boxes.entries()) {
    expect(box.x).toBeGreaterThanOrEqual(bounds.x + inset - 0.05);
    expect(box.x + box.width).toBeLessThanOrEqual(bounds.x + bounds.width - inset + 0.05);
    if (index > 0) expect(boxes[index - 1].x + boxes[index - 1].width).toBeLessThanOrEqual(box.x + 0.05);
    if (index >= 2) {
      expect(box.width).toBeGreaterThanOrEqual(43.99);
      expect(box.height).toBeGreaterThanOrEqual(43.99);
    }
  }
  for (const item of await header.getByText("Stack", { exact: true })
    .or(header.getByText(count, { exact: true })).or(header.getByRole("button")).all()) await hitTest(item);
}

// Matt, third review of the bubble, F2: Tab from the bubble's last control, its bell, once
// its menu was open went on to the next row, whose bubble replaced this one's and took the menu.
test("third bubble review F2: the keyboard alone picks an option of a covered row's auto-pass menu", async ({ page }) => {
  await page.setViewportSize({ width: 1280, height: 900 });
  await loadBoard(page, { landfall: "imagos" });
  const covered = page.locator('[data-stack-entry="200"]');
  const next = page.locator('[data-stack-entry="201"]');
  // The two triggers come from different Imagos (imagoBoardState), so "Only this one" is one row's.
  await tabTo(page, covered);
  const bell = shownCallout(page).getByRole("button", { name: "Auto-pass this trigger", exact: true });
  await tabTo(page, bell);
  await expect(covered).toHaveAttribute("aria-describedby", await shownCallout(page).getAttribute("id") ?? "");
  await page.keyboard.press("Enter");
  const menu = page.getByRole("menu");
  await expect(menu).toBeVisible();
  await page.keyboard.press("Tab");
  const onlyThis = menu.getByRole("menuitem", { name: /Only this one/ });
  await expect(onlyThis).toBeFocused();
  await page.keyboard.press("Enter");
  await expect(menu).toBeHidden();
  // The covered row's trigger auto-passes, and focus is back on its bell, not on the page.
  const active = shownCallout(page).getByRole("button", { name: "Auto-passing — change or revoke", exact: true });
  await expect(active).toBeFocused();
  // Tab out of the menu's last option closes it and goes on to the next row.
  await page.keyboard.press("Enter");
  await expect(menu).toBeVisible();
  for (let option = 0; option < 3 && !(await menu.getByRole("menuitem").last().evaluate((element) => element === document.activeElement)); option += 1) {
    await page.keyboard.press("Tab");
  }
  await expect(menu.getByRole("menuitem").last()).toBeFocused();
  await page.keyboard.press("Tab");
  await expect(menu).toBeHidden();
  await expect.poll(() => next.evaluate((element) => element.contains(document.activeElement))).toBe(true);
  // The next row's trigger does not auto-pass.
  await expect(shownCallout(page).getByRole("button", { name: "Auto-pass this trigger", exact: true })).toBeVisible();
});

for (const dock of ["left", "right"] as const) {
  test(`fourth review F1: open landscape log retains two Imago controllers and scrolling, ${dock}`, async ({ page }) => {
    await page.setViewportSize({ width: 900, height: 800 });
    await loadBoard(page, { dock, landfall: "imagos", scale: 0.5, logPanelLastChoice: "open" });
    const panel = page.getByTestId("stack-panel");
    const board = panel.locator('xpath=ancestor::*[contains(concat(" ", normalize-space(@class), " "), " contain-paint ")][1]');
    const log = page.getByRole("region", { name: "Game log panel", exact: true });
    await expect(log).toBeVisible();
    await waitForStill(board);
    const bounds = await rectangle(board);
    // Premise: the real open log takes half the landscape viewport, not a
    // closed log or a desktop side column; leave generous rounding tolerance.
    expect(bounds.height).toBeLessThan(420);
    expect(bounds.width).toBeGreaterThan(880);
    const entries = [200, 201].map((id) => page.locator(`[data-stack-entry="${id}"]`));
    for (const entry of entries) {
      await expectCompactEntry(entry);
      const own = await openCallout(page, entry);
      await expect(own).toContainText(imagoTrigger);
      await expect(own.getByTestId("stack-targets-chip")).toHaveText("→ Genemorph Imago");
      await closeCallout(entry);
    }
    const rail = await rectangle(page.locator('[data-flex-zone="actionRail"]'));
    const frame = await rectangle(panel);
    if (dock === "left") expect(frame.x + frame.width).toBeLessThan(rail.x - 10);
    // At the reviewed head this fails before scrolling: its 372px panel ends
    // below the 400px board, while scrollEnd incorrectly remains zero.
    await expectBoundedHeader(page, 0, "2");
    const nextController = entries[1].getByTestId("stack-controller-name");
    // This touch viewport gives the rail's combat steps 44px targets, so the
    // right dock (which stops at the rail's top) holds the pile shorter and the
    // second controller starts below the fold: it stays reachable by scrolling
    // (with the two-row corner panel it starts 42px below it). Docked left the
    // two 48px rows and their card fit whole.
    if (dock === "right") {
      await expectReachableInPile(page, nextController, { clippedAtStart: true });
    } else {
      await expect(page.getByTestId("stack-pile-scroller")).toHaveCSS("overflow-y", "hidden");
      expect(await clippedByPile(nextController), "premise: the whole pile fits docked left").toBe(0);
    }
    await tap(page, nextController);
    await expect(entries[1].getByRole("tooltip")).toHaveText(await nextController.getAttribute("aria-label") ?? "");
    // Leave the panel less room than the two compact entries (one 48px name strip and a
    // 156px card). The log stays open and the production pile scroller, not an ancestor,
    // must expose both. Docked left the board itself must shrink; docked right the action
    // rail already bounds the panel, and 720px (as on main) leaves it a pile scroller,
    // where a shorter board would leave it only its header.
    await page.setViewportSize({ width: 900, height: dock === "right" ? 720 : 540 });
    await waitForStill(panel);
    const scroller = page.getByTestId("stack-pile-scroller");
    expect(await scroller.evaluate((element) => element.scrollHeight - element.clientHeight)).toBeGreaterThan(20);
    await expect(scroller).toHaveCSS("overflow-y", "auto");
    await expect(scroller).toHaveCSS("touch-action", "pan-y");
    await scroller.evaluate((element) => { element.scrollTop = 0; });
    for (const entry of entries) {
      // Release the previous entry's raised focus before touching the next controller.
      await page.touchscreen.tap(0, 0);
      const controller = entry.getByTestId("stack-controller-name");
      await controller.scrollIntoViewIfNeeded();
      await waitForStill(controller);
      const control = await rectangle(controller);
      expect(control.width).toBeGreaterThanOrEqual(43.99);
      expect(control.height).toBeGreaterThanOrEqual(43.99);
      await hitTest(controller);
      // Tap near the lower edge too: the review's old button exposed only 13px.
      await page.touchscreen.tap(control.x + control.width / 2, control.y + control.height - 4);
      await expect(entry.getByRole("tooltip")).toBeVisible();
    }
    // A controller near the top of the next card can fit without scrolling;
    // the next card's foot proves the actual pile scroll range is usable.
    await entries[1].evaluate((element) => element.scrollIntoView({ block: "end" }));
    await waitForStill(entries[1]);
    expect(await scroller.evaluate((element) => element.scrollTop)).toBeGreaterThan(10);
    const yieldControl = shownCallout(page).getByRole("button", { name: "Auto-pass this trigger", exact: true });
    await waitForStill(yieldControl);
    await tap(page, yieldControl);
    await expect(yieldControl).toHaveAttribute("aria-expanded", "true");
    await page.keyboard.press("Escape");
    await expect(log).toBeVisible();
    await expectBoundedHeader(page, 0, "2");
  });

        const scale = 2;
        const sign = dock === "left" ? 1 : -1;
        const logPanelLastChoice = "closed";
        test(`fourth review F2: saved offset remains bounded and restores, ${dock}, ${scale}x, sign ${sign}, log ${logPanelLastChoice}`, async ({ page }) => {
          const dx = sign * 60;
          const dy = sign * 80;
          await page.setViewportSize({ width: 320, height: 844 });
          await loadBoard(page, { dock, scale, dx, dy, landfall: "geopede", logPanelLastChoice });
          const entry = page.locator('[data-stack-entry="200"]');
          await expect(entry).toHaveAccessibleName(/Tunneling Geopede/);
          // 320px at 2x: no bubble fits beside the panel, so none opens unasked; ask for this one.
          await expect(shownCallout(page)).toHaveCount(0);
          await expect(await openCallout(page, entry)).toContainText(geopedeTrigger);
          await closeCallout(entry);
          await expect(shownCallout(page)).toHaveCount(0);
          expect(await page.evaluate(() => {
            const saved = JSON.parse(localStorage.getItem("phase-preferences")!).state.flexLayout;
            return { offset: saved.widgets.stackPanel, scale: saved.scales.stack };
          })).toEqual({ offset: { dx, dy }, scale });
          // Do not silently test a reset 0.5x preference at the 2x witness.
          if (scale === 2) expect((await rectangle(entry)).width).toBeGreaterThan(200);
            await expectLogState(page, logPanelLastChoice);
            await expectBoundedHeader(page);
            const collapse = page.getByRole("button", { name: "Collapse stack panel", exact: true });
            await tap(page, collapse);
            const tab = page.getByTestId("stack-collapsed-tab");
            await waitForStill(tab);
            await tap(page, tab);
            await expectBoundedHeader(page);
            await expect(collapse).toBeFocused();
            await tap(page, page.getByRole("button", { name: `Dock stack on the ${dock === "left" ? "right" : "left"}`, exact: true }));
            await expectBoundedHeader(page);
            await tap(page, page.getByRole("button", { name: `Dock stack on the ${dock}`, exact: true }));
          // Simulate nonzero CSS-resolved safe areas at the same seam as env().
          // The native browser run still exercises zero-inset 320px above.
          await page.addStyleTag({ content: '[data-flex-zone="stackPanel"] { --stack-safe-top: 16px !important; --stack-safe-bottom: 16px !important; --stack-safe-left: 16px !important; --stack-safe-right: 16px !important; }' });
          // One safe-area boundary, then growth: no repeated width sweep.
          await page.setViewportSize({ width: 390, height: 844 });
          await expectBoundedHeader(page, 16);
          await page.setViewportSize({ width: 320, height: 844 });
          await expectBoundedHeader(page, 16);
          await page.setViewportSize({ width: 1700, height: 1600 });
          await expectBoundedHeader(page, 16);
          await expect.poll(() => page.locator('[data-flex-zone="stackPanel"]').evaluate((element) => {
            const style = getComputedStyle(element);
            const matrix = new DOMMatrixReadOnly(style.transform === "none" ? undefined : style.transform);
            return { dx: Math.round(matrix.e), dy: Math.round(matrix.f) };
          })).toEqual({ dx, dy });
          expect(await page.evaluate(() => JSON.parse(localStorage.getItem("phase-preferences")!)
            .state.flexLayout.widgets.stackPanel)).toEqual({ dx, dy });
        });
}

for (const dock of ["left", "right"] as const) {
    const scale = 0.5;
    test(`fourth review: mixed spell and ability controls remain separate, ${dock}, ${scale}x`, async ({ page }) => {
      await page.setViewportSize({ width: 390, height: 1000 });
      await loadBoard(page, { dock, scale, dx: dock === "left" ? 60 : -60, withShock: true, coveredShock: true, logPanelLastChoice: "open" });
      const shock = page.locator('[data-stack-entry="2"]');
      const elder = page.locator('[data-stack-entry="1"]');
      const trigger = page.locator(`[data-stack-entry="${triggerId}"]`);
      await expect(shock).toHaveAccessibleName("Shock");
      await expect(elder).toHaveAccessibleName("Elder Deep-Fiend");
      // 390px leaves no room for a bubble beside the panel, so none opens unasked:
      // a tap on the trigger opens its bubble (below or above the panel) without the inspector.
      const openTrigger = async () => {
        await expect(shownCallout(page)).toHaveCount(0);
        await tap(page, trigger);
        await expect(shownCallout(page)).toContainText(triggerText);
        await expect(page.locator("[data-card-preview]")).toHaveCount(0);
        await waitForStill(shownCallout(page));
      };
      await openTrigger();
      const controls = [
        { row: shock, control: shock.getByTestId("stack-controller-name"), surface: "controller" },
        { row: shock, control: shock.getByRole("button", { name: "All targets", exact: true }), surface: "targets" },
        { row: elder, control: elder.getByTestId("stack-controller-name"), surface: "controller" },
        // No printed-text reader in English: it appears only with a localized
        // card text, and the Japanese compact-controls case covers it.
        // The trigger resolves next; its targets and yield are in its callout beside the panel.
        { row: trigger, control: shownCallout(page).getByRole("button", { name: "+1 more", exact: true }), surface: "targets" },
        { row: trigger, control: shownCallout(page).getByRole("button", { name: "Auto-pass this trigger", exact: true }), surface: "yield" },
        { row: trigger, control: trigger.getByTestId("stack-controller-name"), surface: "controller" },
      ];
        await expectLogState(page, "open");
        await expectBoundedHeader(page, 0, "3");
        // Spell details intentionally overlap in the fan; the controller tag
        // raises a covered spell before its target button is used. Controller
        // tags and the trigger's callout controls must clear every adjacent pair.
        const boxes = await Promise.all(controls
          .filter(({ row, surface }) => row === trigger || surface !== "targets")
          .map(({ control }) => rectangle(control)));
        for (const [index, a] of boxes.entries()) {
          expect(a.width).toBeGreaterThanOrEqual(43.99);
          expect(a.height).toBeGreaterThanOrEqual(43.99);
          for (const b of boxes.slice(index + 1)) {
            expect(Math.min(
              Math.min(a.x + a.width, b.x + b.width) - Math.max(a.x, b.x),
              Math.min(a.y + a.height, b.y + b.height) - Math.max(a.y, b.y),
            )).toBeLessThanOrEqual(0.05);
          }
        }
        let previousRow: Locator | null = null;
        for (const { row, control, surface } of controls) {
          if (row !== previousRow) {
            await page.touchscreen.tap(0, 0);
            if (row === trigger) await openTrigger();
            previousRow = row;
          }
          await control.scrollIntoViewIfNeeded();
          await waitForStill(control);
          await tap(page, control);
          if (surface === "controller") {
            await expect(row.getByRole("tooltip")).toHaveText(await control.getAttribute("aria-label") ?? "");
          } else {
            await expect(control).toHaveAttribute("aria-expanded", "true");
            if (surface === "targets") {
              await expect(page.getByRole("dialog").locator("li")).toHaveText(
                row === shock ? ["→ You"] : targetIds.map(() => `→ ${mountainName}`),
              );
            }
            if (surface === "yield") await expect(page.getByRole("menu", { name: "Auto-pass this trigger", exact: true })).toBeVisible();
            await page.keyboard.press("Escape");
          }
        }
    });
}

/**
 * A point on the entry's visible strip that belongs to the card itself, not to a control on
 * it: the one farthest from every control, as Chromium's touch adjustment hands a tap that
 * lands a few pixels from a button (the name tag, the bolt tab) to that button.
 */
async function stripPoint(entry: Locator) {
  const point = await entry.evaluate((element) => {
    const box = element.getBoundingClientRect();
    const controls = Array.from(element.querySelectorAll("button"), (control) => control.getBoundingClientRect());
    const clearance = (x: number, y: number) => Math.min(Infinity, ...controls.map((rect) => Math.hypot(
      Math.max(rect.left - x, 0, x - rect.right),
      Math.max(rect.top - y, 0, y - rect.bottom),
    )));
    let best: { x: number; y: number; room: number } | null = null;
    for (let y = box.top + 2; y < box.bottom - 2; y += 4) {
      for (let x = box.left + 2; x < box.right - 2; x += 8) {
        const hit = document.elementFromPoint(x, y);
        // Not a control, nor a raised card's stand-in for a covered card's bolt.
        if (hit?.closest("[data-stack-entry]") !== element || hit.closest("button, [data-covered-entry]")) continue;
        const room = clearance(x, y);
        if (!best || room > best.room) best = { x, y, room };
      }
    }
    return best && { x: best.x, y: best.y };
  });
  if (!point) throw new Error("The entry shows no strip of its own");
  return point;
}

test("sixth review: a covered ability's strip opens its bubble on a 320px screen at 2x", async ({ page }) => {
  await page.setViewportSize({ width: 320, height: 844 });
  await loadBoard(page, { dock: "right", scale: 2, landfall: "hellkites", logPanelLastChoice: "closed" });
  const entries = [200, 201, 202].map((id) => page.locator(`[data-stack-entry="${id}"]`));
  await waitForStill(page.getByTestId("stack-panel"));
  // No bubble fits beside the panel here, so none opens unasked over the header or the pile.
  await expect(shownCallout(page)).toHaveCount(0);
  await hitTest(page.getByRole("button", { name: "Collapse stack panel", exact: true }));
  for (const entry of entries) await hitTest(entry.getByTestId("stack-controller-name"));
  // Every ability carries its bolt tab; the covered ones are those without the Next badge.
  const covered = [];
  for (const entry of entries) {
    await expect(entry.getByTestId("stack-callout-toggle")).toHaveCount(1);
    if (await entry.getByTestId("stack-next-badge").count() === 0) covered.push(entry);
  }
  expect(covered.length).toBeGreaterThan(0);
  for (const entry of covered) {
    // First tap on the strip opens this entry's bubble, without the inspector.
    const point = await stripPoint(entry);
    await page.touchscreen.tap(point.x, point.y);
    const bubble = shownCallout(page);
    await expect(bubble).toContainText(hellkiteTrigger);
    await expect(entry).toHaveAttribute("aria-describedby", await bubble.getAttribute("id") ?? "");
    await expect(page.locator("[data-card-preview]")).toHaveCount(0);
    // Escape closes it.
    await expect(entry).toBeFocused();
    await page.keyboard.press("Escape");
    await expect(shownCallout(page)).toHaveCount(0);
    // Tap again to reopen, then the next tap inspects.
    const again = await stripPoint(entry);
    await page.touchscreen.tap(again.x, again.y);
    await expect(shownCallout(page)).toContainText(hellkiteTrigger);
    await expect(page.locator("[data-card-preview]")).toHaveCount(0);
    const open = await stripPoint(entry);
    await page.touchscreen.tap(open.x, open.y);
    await expect(page.locator("[data-card-preview]").first()).toBeVisible();
    await page.keyboard.press("Escape");
    await page.touchscreen.tap(1, 1);
    await expect(page.locator("[data-card-preview]")).toHaveCount(0);
    await expect(shownCallout(page)).toHaveCount(0);
  }
});

test("sixth review: the game menu opens over an open bubble and stays usable", async ({ page }) => {
  await page.setViewportSize({ width: 390, height: 844 });
  await loadBoard(page, { scale: 1, logPanelLastChoice: "closed" });
  const bubble = shownCallout(page);
  await expect(bubble).toContainText(triggerText);
  await waitForStill(bubble);
  await page.getByRole("button", { name: "Game menu", exact: true }).click();
  const item = page.getByRole("button", { name: "Open Game Log", exact: true });
  // Premise: the open bubble lies under the menu item, so drawing order decides who gets the tap.
  const [a, b] = [await rectangle(item), await rectangle(bubble)];
  expect(Math.min(a.x + a.width, b.x + b.width) - Math.max(a.x, b.x)).toBeGreaterThan(10);
  expect(Math.min(a.y + a.height, b.y + b.height) - Math.max(a.y, b.y)).toBeGreaterThan(10);
  await hitTest(item);
  await tap(page, item);
  await expectLogState(page, "open");
});

// Howard, 2026-12-06: the bolt tab on an ability card shrinks its bubble back into the card,
// so the board behind it can be clicked, and opens it again.
for (const size of [{ width: 1440, height: 900 }, { width: 820, height: 1180 }]) {
  test(`bolt tab: shrinks the bubble into its card and back, ${size.width}x${size.height}`, async ({ page }) => {
    await page.setViewportSize(size);
    await loadBoard(page, { scale: 1, logPanelLastChoice: "closed" });
    const entry = page.locator(`[data-stack-entry="${triggerId}"]`);
    const toggle = entry.getByTestId("stack-callout-toggle");
    await openCallout(page, entry);
    const bubble = shownCallout(page);
    await waitForStill(bubble);
    const where = await rectangle(bubble);
    await expect(toggle).toHaveAttribute("aria-expanded", "true");
    // A mouse where hover opens bubbles (1024px and wider), a touch below.
    const press = async () => {
      await hitTest(toggle);
      if (size.width >= 1024) await toggle.click();
      else await tap(page, toggle);
    };
    await press();
    // Gone, its fade included: the board under where it was takes the pointer again.
    await expect(page.locator("[data-stack-callout]")).toHaveCount(0);
    await expect(toggle).toHaveAttribute("aria-expanded", "false");
    const under = await page.evaluate(({ x, y }) => {
      const hit = document.elementFromPoint(x, y);
      return hit === null ? null : Boolean(hit.closest("[data-stack-callout], [data-stack-entry]"));
    }, { x: where.x + where.width / 2, y: where.y + where.height / 2 });
    expect(under).toBe(false);
    // With a mouse, use the freed board, then come back onto the tab: reaching the tab does not
    // reopen the bubble, so the click opens it rather than shutting it again.
    if (size.width >= 1024) {
      await page.mouse.move(where.x + where.width / 2, where.y + where.height / 2);
      await expect(page.locator("[data-stack-callout]")).toHaveCount(0);
    }
    await press();
    await expect(shownCallout(page)).toContainText(triggerText);
    await expect(toggle).toHaveAttribute("aria-expanded", "true");
  });
}

// Howard, 2026-12-06: a covered card raised by the pointer resting on its strip (or by focus or a
// tap) buried the bolt tab of the card over it, which sits beside that strip.
const raisedOver = (entry: Locator) => entry.evaluate((element) => {
  const others = Array.from(document.querySelectorAll<HTMLElement>("[data-stack-entry]"), (other) => Number(other.style.zIndex));
  return Number((element as HTMLElement).style.zIndex) === Math.max(...others);
});

async function waitForUnraisedFan(page: Page, entries: Locator[]) {
  // A card can keep hover through the callout's leave grace, even after an outside press.
  // The top card normally has the highest z-index too; only a raised card exceeds the depth.
  await expect.poll(() => page.locator("[data-stack-entry]").evaluateAll((cards) =>
    cards.map((card) => Number((card as HTMLElement).style.zIndex)),
  )).toEqual(entries.map((_, index) => index + 1));
  await Promise.all(entries.map(waitForStill));
}

test("bolt tab: a raised covered card never covers the tabs of the cards over it, by mouse and keyboard", async ({ page }) => {
  await page.setViewportSize({ width: 1440, height: 900 });
  await loadBoard(page, { scale: 1, landfall: "hellkites", logPanelLastChoice: "closed" });
  await waitForStill(page.getByTestId("stack-panel"));
  const entries = [200, 201, 202].map((id) => page.locator(`[data-stack-entry="${id}"]`));
  // The drawn tabs show through the raised card; the bolts are the buttons around them.
  const tabs = entries.map((entry) => entry.getByTestId("stack-callout-toggle-tab"));
  const bolts = entries.map((entry) => entry.getByTestId("stack-callout-toggle"));
  for (const [lower, higher] of [[0, 1], [0, 2], [1, 2]]) {
    // At desktop width the top ability's bubble can show by default, even with nothing raised.
    await openCallout(page, entries[2]);
    await page.keyboard.press("Escape");
    await closeCallout(entries[2]);
    await waitForUnraisedFan(page, entries);
    await expect(shownCallout(page)).toHaveCount(0);
    // The pointer rests on the lower card's strip, long enough to raise it.
    const point = await stripPoint(entries[lower]);
    await page.mouse.move(point.x, point.y);
    await expect.poll(() => raisedOver(entries[lower])).toBe(true);
    await hitTest(tabs[higher]);
    const box = await rectangle(tabs[higher]);
    await page.mouse.click(box.x + box.width / 2, box.y + box.height / 2);
    await expect(bolts[higher]).toHaveAttribute("aria-expanded", "true");
    await page.mouse.move(1, 1);
    await page.mouse.click(1, 1);
  }
  // Focus raises a card too.
  await openCallout(page, entries[0]);
  expect(await raisedOver(entries[0])).toBe(true);
  await hitTest(tabs[1]);
  await hitTest(tabs[2]);
});

// Howard, 2026-12-06: when the stack emptied, the open bubble stayed whole while the panel
// faded, then vanished at once. At full motion it now fades out while the panel is still leaving.
test("the open ability bubble fades out with the panel when the stack empties", async ({ page }) => {
  await page.setViewportSize({ width: 1440, height: 900 });
  await loadBoard(page, { landfall: "geopede", logPanelLastChoice: "closed", motion: true });
  const bubble = shownCallout(page);
  // Premise: the only entry is an ability whose bubble is open and whole, with no dialog.
  await expect(bubble).toContainText(geopedeTrigger);
  await expect(page.getByRole("dialog")).toHaveCount(0);
  await expect.poll(() => bubble.evaluate((element) => Number(getComputedStyle(element).opacity))).toBe(1);
  // Each frame from the Resolve click until the panel has gone: is the panel mounted, and the
  // bubble's computed opacity (null once it is gone).
  await page.evaluate(() => {
    const frames: { panel: boolean; bubble: number | null }[] = [];
    (window as unknown as { stackExitFrames: typeof frames }).stackExitFrames = frames;
    const tick = () => {
      const bubble = document.querySelector("[data-stack-callout]");
      const panel = document.querySelector('[data-testid="stack-panel"]') !== null;
      frames.push({ panel, bubble: bubble ? Number(getComputedStyle(bubble).opacity) : null });
      if (panel || bubble) requestAnimationFrame(tick);
    };
    requestAnimationFrame(tick);
  });
  await page.getByRole("button", { name: "Resolve", exact: true }).click();
  await expect(page.getByTestId("stack-panel")).toHaveCount(0, { timeout: 15_000 });
  const frames = await page.evaluate(() =>
    (window as unknown as { stackExitFrames: { panel: boolean; bubble: number | null }[] }).stackExitFrames);
  // Mid-exit: the bubble part-way through its fade while the panel is still there.
  expect(frames.some((frame) => frame.panel && frame.bubble !== null && frame.bubble > 0 && frame.bubble < 1)).toBe(true);
  // At the end, both are gone.
  await expect(page.locator("[data-stack-callout]")).toHaveCount(0);
  await expect(page.getByTestId("stack-panel")).toHaveCount(0);
});

test("bolt tab: a covered card raised by a tap never covers the tabs of the cards over it", async ({ page }) => {
  await page.setViewportSize({ width: 820, height: 1180 });
  await loadBoard(page, { scale: 1, landfall: "hellkites", logPanelLastChoice: "closed" });
  await waitForStill(page.getByTestId("stack-panel"));
  const entries = [200, 201, 202].map((id) => page.locator(`[data-stack-entry="${id}"]`));
  const point = await stripPoint(entries[0]);
  await page.touchscreen.tap(point.x, point.y);
  await expect.poll(() => raisedOver(entries[0])).toBe(true);
  await tap(page, entries[2].getByTestId("stack-callout-toggle-tab"));
  await expect(entries[2].getByTestId("stack-callout-toggle")).toHaveAttribute("aria-expanded", "true");
});

// Matt's third review F1, Howard 2026-12-07: on a touch screen up to an iPad's width each bolt
// takes taps in a 44x44 box of its own, also while a neighbouring card is raised over it. Docked
// right, the name tag moves in beside it to make room; docked left nothing visible moves.
/** Which of the bolt's 44x44 box's centre and inset corners reach that bolt: the bolt itself, or
 *  the raised card's stand-in for it. Also the box's size. */
const boltReach = (bolt: Locator, id: number) => bolt.evaluate((element, id) => {
  const box = element.getBoundingClientRect();
  const inset = 2;
  const points = [
    [box.left + box.width / 2, box.top + box.height / 2],
    [box.left + inset, box.top + inset], [box.right - inset, box.top + inset],
    [box.left + inset, box.bottom - inset], [box.right - inset, box.bottom - inset],
  ];
  const misses = points.flatMap(([x, y]) => {
    const hit = document.elementFromPoint(x, y);
    // A miss names what took the point instead.
    return hit && (element.contains(hit) || hit.closest(`[data-covered-entry="${id}"]`))
      ? [] : [{ x, y, hit: hit?.outerHTML.slice(0, 120) ?? "none" }];
  });
  return { width: box.width, height: box.height, misses };
}, id);
const overlaps = (a: { x: number; y: number; width: number; height: number }, b: typeof a) =>
  Math.min(a.x + a.width, b.x + b.width) > Math.max(a.x, b.x) && Math.min(a.y + a.height, b.y + b.height) > Math.max(a.y, b.y);
/** Every bolt keeps its whole 44x44 box, corners included, with each neighbour raised in turn;
 *  the name tags and the raised card's own bolt stay pressable on their own. */
async function boltBoxesWithNeighbourRaised(page: Page, ids: number[], dock: "left" | "right") {
  const entries = ids.map((id) => page.locator(`[data-stack-entry="${id}"]`));
  const bolts = entries.map((entry) => entry.getByTestId("stack-callout-toggle"));
  const names = entries.map((entry) => entry.getByTestId("stack-controller-name"));
  // Nothing raised: every name tag and bolt is its own target, and they do not meet. Docked
  // right the name tag sits beside the bolt's box; docked left it stays 7px in.
  for (const [index, entry] of entries.entries()) {
    const [card, bolt, name] = [await rectangle(entry), await rectangle(bolts[index]), await rectangle(names[index])];
    expect(overlaps(bolt, name)).toBe(false);
    await hitTest(names[index]);
    expect(name.x - card.x).toBeCloseTo(dock === "right" ? 30 : 7, 0);
  }
  // Each card under the top one is raised in turn, over the cards drawn after it.
  for (const raised of ids.slice(0, -1).keys()) {
    for (const other of [...ids.keys()].filter((index) => index !== raised)) {
      for (const corner of ["top-left", "bottom-right"] as const) {
        // Raise the neighbour by a tap on its strip.
        await page.touchscreen.tap(1, 1);
        await waitForUnraisedFan(page, entries);
        const point = await stripPoint(entries[raised]);
        await page.touchscreen.tap(point.x, point.y);
        await expect.poll(() => raisedOver(entries[raised])).toBe(true);
        // The raised card's own name tag and bolt still take their own taps.
        await hitTest(names[raised]);
        expect((await boltReach(bolts[raised], ids[raised])).misses).toEqual([]);
        const reach = await boltReach(bolts[other], ids[other]);
        expect(reach.width).toBeGreaterThanOrEqual(44);
        expect(reach.height).toBeGreaterThanOrEqual(44);
        expect(reach.misses).toEqual([]);
        // A tap in the box's corner works the bolt, not the card under it.
        const before = await bolts[other].getAttribute("aria-expanded");
        const box = await rectangle(bolts[other]);
        const [x, y] = corner === "top-left" ? [box.x + 2, box.y + 2] : [box.x + box.width - 2, box.y + box.height - 2];
        await page.touchscreen.tap(x, y);
        await expect(bolts[other]).toHaveAttribute("aria-expanded", before === "true" ? "false" : "true");
        await expect(page.locator("[data-card-preview]")).toHaveCount(0);
      }
    }
  }
}
for (const size of [{ width: 768, height: 1024 }, { width: 1024, height: 768 }, { width: 820, height: 1180 }, { width: 1180, height: 820 }]) {
  for (const dock of ["left", "right"] as const) {
    test(`bolt tab: a 44x44 touch target per bolt with a neighbour raised, ${size.width}x${size.height}, docked ${dock}`, async ({ page }) => {
      await page.setViewportSize(size);
      await loadBoard(page, { dock, scale: 1, landfall: "hellkites", logPanelLastChoice: "closed" });
      await waitForStill(page.getByTestId("stack-panel"));
      await boltBoxesWithNeighbourRaised(page, [200, 201, 202], dock);
    });
  }
}
// Matt's fourth review F1: below 768px the pile's padding was 12px, and it clips what overflows
// it, so 4px of the box of a bolt reaching 16px past its card were lost. A touch screen keeps 16px
// there. Two Genemorph Imagos and a Forest, the Imagos choosing different creatures (two rows).
for (const size of [{ width: 390, height: 844 }, { width: 360, height: 780 }]) {
  for (const dock of ["left", "right"] as const) {
    test(`bolt tab: a 44x44 touch target per bolt on a phone with a neighbour raised, ${size.width}x${size.height}, docked ${dock}`, async ({ page }) => {
      await page.setViewportSize(size);
      await loadBoard(page, { dock, scale: 1, landfall: "imagos", logPanelLastChoice: "closed" });
      expect(await page.evaluate(() => matchMedia("(pointer: coarse)").matches)).toBe(true);
      await waitForStill(page.getByTestId("stack-panel"));
      await boltBoxesWithNeighbourRaised(page, [200, 201], dock);
    });
  }
}
// Howard 2026-12-07: a raised spell with targets under an ability. Matt's fourth review F4: a
// legal stack, Shock cast while controlling Festival Crasher, whose trigger goes on above it. On
// the same touch screens, docked right, the spell's targets button moves in past the trigger's
// bolt box, so each keeps a 44x44 box of its own.
for (const size of [{ width: 768, height: 1024 }, { width: 1024, height: 768 }, { width: 820, height: 1180 }, { width: 1180, height: 820 }]) {
  for (const dock of ["left", "right"] as const) {
    test(`bolt tab: a raised spell's targets button and the next row's bolt each keep 44x44, ${size.width}x${size.height}, docked ${dock}`, async ({ page }) => {
      const { shock, trigger, triggerId: crasherTriggerId } = await castShockUnderCrasher(page, { dock, scale: 1, logPanelLastChoice: "closed", viewport: size });
      await waitForStill(page.getByTestId("stack-panel"));
      const point = await stripPoint(shock);
      await page.touchscreen.tap(point.x, point.y);
      await expect.poll(() => raisedOver(shock)).toBe(true);
      const targets = shock.getByRole("button", { name: "All targets", exact: true });
      const bolt = trigger.getByTestId("stack-callout-toggle");
      const [card, targetsBox] = [await rectangle(shock), await rectangle(targets)];
      // Docked right the targets button has moved in; docked left it stays 7px in.
      expect(targetsBox.x - card.x).toBeCloseTo(dock === "right" ? 40 : 7, 0);
      expect(targetsBox.width).toBeGreaterThanOrEqual(44);
      expect(targetsBox.height).toBeGreaterThanOrEqual(44);
      await hitTest(targets);
      const reach = await boltReach(bolt, crasherTriggerId);
      expect(reach.width).toBeGreaterThanOrEqual(44);
      expect(reach.height).toBeGreaterThanOrEqual(44);
      expect(reach.misses).toEqual([]);
      expect(overlaps(targetsBox, await rectangle(bolt))).toBe(false);
      // Paid chips start below the targets row, beside the bolt's lower corners. They must
      // stay clear geometrically too, rather than relying on a stand-in covering their text.
      const paidChips = await shock.getByTestId("stack-paid-chip").all();
      expect(paidChips.length).toBeGreaterThan(0);
      for (const paid of paidChips) expect(overlaps(await rectangle(paid), await rectangle(bolt))).toBe(false);
      // However long its chip, the targets button never reaches the bolt's box: the row it sits
      // in ends short of it (docked left) or starts past it (docked right).
      const row = await targets.evaluate((element) => {
        const wrapper = element.parentElement!;
        const box = wrapper.getBoundingClientRect();
        const style = getComputedStyle(wrapper);
        return { left: box.left + Number.parseFloat(style.paddingLeft), right: box.right - Number.parseFloat(style.paddingRight) };
      });
      const boltEdge = await rectangle(bolt);
      if (dock === "left") expect(row.right).toBeLessThanOrEqual(boltEdge.x - 2 + 0.5);
      else expect(row.left).toBeGreaterThanOrEqual(boltEdge.x + boltEdge.width + 2 - 0.5);
      // The bolt's corner nearest the targets button works the bolt.
      const before = await bolt.getAttribute("aria-expanded");
      const boltBox = await rectangle(bolt);
      const nearX = dock === "right" ? boltBox.x + boltBox.width - 2 : boltBox.x + 2;
      await page.touchscreen.tap(nearX, boltBox.y + 2);
      await expect(bolt).toHaveAttribute("aria-expanded", before === "true" ? "false" : "true");
      await expect(page.locator("[data-card-preview]")).toHaveCount(0);
      // Raised again, a tap on the targets button opens the spell's targets and never presses the
      // bolt. (The top card's bubble may show again by itself, so count the bolt's presses.)
      await page.touchscreen.tap(1, 1);
      const again = await stripPoint(shock);
      await page.touchscreen.tap(again.x, again.y);
      await expect.poll(() => raisedOver(shock)).toBe(true);
      await bolt.evaluate((element) => {
        (window as unknown as { boltPresses: number }).boltPresses = 0;
        element.addEventListener("click", () => { (window as unknown as { boltPresses: number }).boltPresses += 1; });
      });
      await tap(page, targets);
      await expect(page.getByRole("dialog", { name: "All targets", exact: true })).toBeVisible();
      expect(await page.evaluate(() => (window as unknown as { boltPresses: number }).boltPresses)).toBe(0);
    });
  }
}
// A mouse-sized screen keeps a spell's targets button 7px in.
for (const dock of ["left", "right"] as const) {
  test(`bolt tab: a spell's targets button stays 7px in on a desktop screen, docked ${dock}`, async ({ page }) => {
    const { shock } = await castShockUnderCrasher(page, { dock, scale: 1, logPanelLastChoice: "closed", viewport: { width: 1440, height: 900 } });
    await waitForStill(page.getByTestId("stack-panel"));
    const targets = shock.getByRole("button", { name: "All targets", exact: true });
    expect((await rectangle(targets)).x - (await rectangle(shock)).x).toBeCloseTo(7, 0);
  });
}

// A mouse-sized screen keeps the name tag where it was.
for (const dock of ["left", "right"] as const) {
  test(`bolt tab: the name tag stays 7px in on a desktop screen, docked ${dock}`, async ({ page }) => {
    await page.setViewportSize({ width: 1440, height: 900 });
    await loadBoard(page, { dock, scale: 1, landfall: "hellkites", logPanelLastChoice: "closed" });
    await waitForStill(page.getByTestId("stack-panel"));
    for (const id of [200, 201, 202]) {
      const entry = page.locator(`[data-stack-entry="${id}"]`);
      const [card, name, tab] = [await rectangle(entry), await rectangle(entry.getByTestId("stack-controller-name")),
        await rectangle(entry.getByTestId("stack-callout-toggle-tab"))];
      expect(name.x - card.x).toBeCloseTo(7, 0);
      expect([tab.width, tab.height]).toEqual([18, 26]);
      expect(overlaps(await rectangle(entry.getByTestId("stack-callout-toggle")), name)).toBe(false);
    }
  });
}

// Matt's fourth review F3: an X chip comes only from a cast's paid snapshot, so it is on a spell's
// row, never an ability's. Fireball X=4 cast while controlling Festival Crasher: Fireball's row,
// with its X chip and name, sits under the trigger's row and its 44x44 bolt box. With Fireball
// covered and raised, the X label stays clear of the controller button and bolt, and hit tests
// reach both controls.
for (const size of [{ width: 768, height: 1024 }, { width: 1180, height: 820 }]) {
  for (const dock of ["left", "right"] as const) {
    test(`bolt tab: a cast spell's X chip and name stay clear of the next row's bolt box, ${size.width}x${size.height}, docked ${dock}`, async ({ page }) => {
      await castFireball(page, { crasher: true, dock, scale: 1, logPanelLastChoice: "closed", viewport: size });
      await waitForStill(page.getByTestId("stack-panel"));
      const entries = page.locator("[data-stack-entry]");
      const fireball = entries.filter({ has: page.getByTestId("stack-x-badge") });
      const trigger = entries.filter({ has: page.getByTestId("stack-callout-toggle") });
      await expect(fireball).toHaveCount(1);
      await expect(trigger).toContainText("Festival Crasher");
      const crasherTriggerId = Number(await trigger.getAttribute("data-stack-entry"));
      const chip = fireball.getByTestId("stack-x-badge");
      const name = fireball.getByTestId("stack-controller-name");
      const bolt = trigger.getByTestId("stack-callout-toggle");
      await expect(chip).toContainText("X=4");
      for (const raised of [false, true]) {
        if (raised) {
          await page.touchscreen.tap(1, 1);
          const point = await stripPoint(fireball);
          await page.touchscreen.tap(point.x, point.y);
          await expect.poll(() => raisedOver(fireball)).toBe(true);
          await expect(page.locator("[data-card-preview]")).toHaveCount(0);
        }
        const [card, chipBox, nameBox, boltBox] = [await rectangle(fireball), await rectangle(chip), await rectangle(name), await rectangle(bolt)];
        expect([boltBox.width, boltBox.height]).toEqual([44, 44]);
        expect(overlaps(chipBox, boltBox)).toBe(false);
        expect(overlaps(nameBox, boltBox)).toBe(false);
        expect(overlaps(chipBox, nameBox)).toBe(false);
        expect(chipBox.x).toBeGreaterThanOrEqual(card.x);
        expect(nameBox.x + nameBox.width).toBeLessThanOrEqual(card.x + card.width);
        expect((await boltReach(bolt, crasherTriggerId)).misses).toEqual([]);
        await hitTest(name);
      }
    });
  }
}

// Where overflow: clip is missing (Safari before 16) the board keeps overflow: hidden, and focus can
// scroll it. The bubble's containing block moves with that scroll on both axes; its panel gap and
// card anchor must stay unchanged.
for (const dock of ["left", "right"] as const) {
  test(`bolt tab: the bubble stays beside the panel on a scrolled board, docked ${dock}`, async ({ page }) => {
    await page.setViewportSize({ width: 1180, height: 820 });
    await loadBoard(page, { dock, scale: 1, landfall: "hellkites", logPanelLastChoice: "closed" });
    const panel = page.getByTestId("stack-panel");
    await waitForStill(panel);
    const callout = page.locator("[data-stack-callout]");
    await expect(callout).toHaveCount(1);
    const top = page.locator('[data-stack-entry="202"]');
    // Scroll both axes; make room if the board has none.
    const scrolled = await panel.evaluate((element) => {
      const board = element.closest<HTMLElement>(".contain-paint")!;
      board.style.overflow = "hidden"; // that browser's board
      if (board.scrollWidth <= board.clientWidth + 16 || board.scrollHeight <= board.clientHeight + 32) {
        const room = document.createElement("div");
        room.style.cssText = "position:absolute;left:0;top:0;width:calc(100% + 64px);height:calc(100% + 64px);pointer-events:none";
        board.appendChild(room);
      }
      board.scrollLeft = 16;
      board.scrollTop = 32;
      return { left: board.scrollLeft, top: board.scrollTop };
    });
    // Reach guard: both requested scrolls really took.
    expect(scrolled).toEqual({ left: 16, top: 32 });
    await waitForStill(panel);
    await waitForStill(callout);
    await expect.poll(async () => {
      const [bubble, box] = [await rectangle(callout), await rectangle(panel)];
      const gap = dock === "left" ? bubble.x - (box.x + box.width) : box.x - (bubble.x + bubble.width);
      // StackCallout uses the same 10px gap on either side, rounded to whole pixels.
      return Math.abs(gap - 10);
    }).toBeLessThanOrEqual(0.75);
    await expect(top).toHaveAttribute("aria-describedby", await callout.getAttribute("id") ?? "");
    const area = await top.evaluate((element) => {
      const board = element.closest<HTMLElement>(".contain-paint")!.getBoundingClientRect();
      return { top: Math.max(8, board.top + 8), bottom: Math.min(innerHeight, board.bottom) - 8 };
    });
    const [bubble, card] = [await rectangle(callout), await rectangle(top)];
    // The top card anchors at round(height / 4); the bubble starts 14 + 8px above that.
    const expectedTop = Math.round(card.y + Math.round(card.height / 4) - 14 - 8);
    // No board/viewport clamp, even for the 32px-upward scrollTop regression.
    expect(expectedTop - scrolled.top).toBeGreaterThan(area.top + 1);
    expect(expectedTop + bubble.height).toBeLessThan(area.bottom - 1);
    expect(Math.abs(bubble.y - expectedTop)).toBeLessThanOrEqual(0.75);
    expect((await boltReach(top.getByTestId("stack-callout-toggle"), 202)).misses).toEqual([]);
  });
}

// The room rule is for touch screens up to an iPad's width only. A mouse, at a width the touch
// screens share, keeps main's layout; a touch screen 1px past 1366 does too.
test.describe("with a mouse", () => {
  test.use({ hasTouch: false });
  for (const size of [{ width: 1024, height: 768 }, { width: 1366, height: 1024 }]) {
    for (const dock of ["left", "right"] as const) {
      test(`bolt tab: a mouse keeps main's layout, ${size.width}x${size.height}, docked ${dock}`, async ({ page }) => {
        await page.setViewportSize(size);
        await loadBoard(page, { dock, scale: 1, landfall: "hellkites", logPanelLastChoice: "closed" });
        expect(await page.evaluate(() => matchMedia("(pointer: fine)").matches)).toBe(true);
        await waitForStill(page.getByTestId("stack-panel"));
        for (const id of [200, 201, 202]) {
          const entry = page.locator(`[data-stack-entry="${id}"]`);
          const [card, name, bolt] = [await rectangle(entry), await rectangle(entry.getByTestId("stack-controller-name")),
            await rectangle(entry.getByTestId("stack-callout-toggle"))];
          expect(name.x - card.x).toBeCloseTo(7, 0);
          expect([bolt.width, bolt.height]).toEqual([18, 26]);
        }
      });
    }
  }

  // The bubble is painted over player 0's untapped land while its entrance spring runs:
  // pressing it must not tap the land.
  const pressLandId = 50;
  const pressSecondLandId = 51;
  const pressVileId = 50;
  const pressCrasherId = 32;
  const pressAbilityId = 200;
  const pressDatabase = { mountain: mountainExport, island: islandExport, "festival crasher": crasherExport, "vile bile": vileBileExport };
  type PressAction = { type?: string; data?: Record<string, unknown> };
  type PressObservation = Window & {
    stackCalloutActions: PressAction[];
    stackCalloutPress: {
      inBubble: boolean; moving: boolean; pointerType: string | null;
    } | null;
    stackCalloutRelease: { pointerType: string | null } | null;
    stackCalloutClicks: Array<{ onBubble: boolean }>;
  };

  function pressBoardState(withAbility: boolean, {
    lands = [[pressLandId, mountainExport]],
    creatures = [[pressCrasherId, 0, crasherExport]],
    unCardActions = false,
  }: {
    lands?: Array<[number, CardExport]>;
    creatures?: Array<[number, number, CardExport]>;
    unCardActions?: boolean;
  } = {}) {
    const base = preCastBoardState([], lands, creatures);
    const objects = base.objects as unknown as Record<string, Record<string, unknown>>;
    const touchable: Array<{ object_id: number; incarnation: number }> = [];
    for (const object of Object.values(objects)) {
      if (object.name !== "Vile Bile") continue;
      // Printed 2½/2½; the engine has no half-point power or toughness, so the card's fixture is 2/2.
      Object.assign(object, { power: 2, base_power: 2, toughness: 2, base_toughness: 2 });
      if (unCardActions) touchable.push({ object_id: Number(object.id), incarnation: 0 });
    }
    const trigger = (crasherExport.triggers as Array<{ description: string; execute: Record<string, unknown> }>)[0];
    const ability = {
      ...trigger.execute,
      source_id: pressCrasherId,
      controller: 0,
      source_card_id: pressCrasherId,
      description: trigger.description,
      targets: [],
    };
    return {
      ...base,
      ...(touchable.length > 0 ? { un_actions: { enabled_players: [0], touchable } } : {}),
      next_object_id: 201,
      next_timestamp: 201,
      stack: withAbility ? [{
        id: pressAbilityId,
        source_id: pressCrasherId,
        controller: 0,
        kind: { type: "TriggeredAbility", data: {
          source_id: pressCrasherId,
          source_name: crasherExport.name,
          description: trigger.description,
          ability,
        } },
      }] : [],
    };
  }

  function isLandAction(action: PressAction, landId: number = pressLandId) {
    const selection = action.data?.selection as { source?: { object_id?: number } } | undefined;
    return action.data?.source_id === landId || selection?.source?.object_id === landId;
  }

  function isTouchObjectAction(action: PressAction) {
    const nested = action.data?.action;
    return typeof nested === "object" && nested !== null && "type" in nested && nested.type === "TouchObject";
  }

  async function preparePressBoard(page: Page, {
    stackPanel = { dx: -796, dy: 120 },
    unCardActions = false,
  }: {
    stackPanel?: { dx: number; dy: number };
    unCardActions?: boolean;
  } = {}) {
    await page.emulateMedia({ reducedMotion: "no-preference" });
    await page.route("**/card-data.json", (route) => route.fulfill({ json: pressDatabase }));
    await page.route("**/card-data.ja.json", (route) => route.fulfill({ json: {} }));
    await page.route("**/scryfall-data.json", (route) => route.fulfill({ json: {} }));
    await page.route("**/scryfall-sets.json", (route) => route.fulfill({ json: {} }));
    await page.addInitScript(({ dx, dy, unCardActions }) => {
      localStorage.setItem("phase-preferences", JSON.stringify({ version: 41, state: {
        language: "en", stackDockSide: "right", logPanelLastChoice: "closed", cardSize: "small",
        multiplayerBoardLayout: "focused", multiplayerSplitLayoutNudgeDismissed: true,
        animationSpeedMultiplier: 1, battlefieldCardDisplay: "full_card", cardPreviewMode: "side",
        boardBackground: "none", nativeEngineEnabled: false, priorityPassingMode: "FullControl",
        ...(unCardActions ? { unCardActionsEnabled: true } : {}),
        flexLayout: {
          gridBands: { top: { pct: 12, pxCap: 100 }, bottom: { pct: 18, pxCap: 150 } },
          widgets: { stackPanel: { dx, dy } }, scales: { stack: 1 },
          opponentHudByTableSize: {}, activePreset: "custom",
        },
      } }));
      const observed = window as unknown as PressObservation;
      observed.stackCalloutActions = [];
      observed.stackCalloutPress = null;
      observed.stackCalloutRelease = null;
      observed.stackCalloutClicks = [];
      type PostArguments = [message: unknown, options?: Transferable[] | StructuredSerializeOptions];
      const send = Worker.prototype.postMessage as (...args: PostArguments) => void;
      Worker.prototype.postMessage = function (this: Worker, ...args: PostArguments) {
        send.apply(this, args);
        const request = args[0] as {
          type?: string; action?: PressAction;
          request?: { command?: { kind?: string; action?: PressAction } };
        } | null;
        if (request?.type === "mutateLocal" && request.request?.command?.kind === "action" && request.request.command.action) {
          observed.stackCalloutActions.push(request.request.command.action);
        } else if (request?.type === "submitAction" && request.action) {
          observed.stackCalloutActions.push(request.action);
        }
      };
    }, { dx: stackPanel.dx, dy: stackPanel.dy, unCardActions });
  }

  async function submitPressState(page: Page, state: unknown) {
    await page.goto("/");
    await page.getByRole("button", { name: "Load Game State", exact: true }).click();
    await page.getByRole("textbox").fill(JSON.stringify(state));
    await page.getByRole("button", { name: "Load", exact: true }).click();
  }

  /** The first frame the ability bubble is visible over the card, with the premise probe armed. */
  async function pressBubblePoint(page: Page, cardId: number, minOverlap = 8) {
    return page.evaluate(({ id, minOverlap }) => {
      const { promise, resolve, reject } = Promise.withResolvers<{ x: number; y: number }>();
      let frames = 0;
      const tick = () => {
        const bubble = document.querySelector<HTMLElement>('[data-testid="stack-callout"]');
        const card = document.querySelector<HTMLElement>(`[data-permanent-card="${id}"]`);
        if (bubble && card) {
          const style = getComputedStyle(bubble);
          const bubbleBox = bubble.getBoundingClientRect();
          const cardBox = card.getBoundingClientRect();
          const left = Math.max(bubbleBox.left, cardBox.left);
          const right = Math.min(bubbleBox.right, cardBox.right);
          const top = Math.max(bubbleBox.top, cardBox.top);
          const bottom = Math.min(bubbleBox.bottom, cardBox.bottom);
          if (style.visibility !== "hidden" && Number(style.opacity) > 0 && right - left > minOverlap && bottom - top > minOverlap) {
            const observed = window as unknown as PressObservation;
            observed.stackCalloutActions = [];
            window.addEventListener("pointerdown", (event) => {
              const pointer = event as PointerEvent;
              const callout = document.querySelector<HTMLElement>('[data-testid="stack-callout"]');
              const calloutBox = callout?.getBoundingClientRect();
              observed.stackCalloutPress = {
                inBubble: Boolean(calloutBox
                  && pointer.clientX >= calloutBox.left && pointer.clientX <= calloutBox.right
                  && pointer.clientY >= calloutBox.top && pointer.clientY <= calloutBox.bottom),
                moving: callout?.hasAttribute("data-stack-callout-moving") ?? false,
                pointerType: pointer.pointerType,
              };
            }, { capture: true, once: true });
            resolve({ x: (left + right) / 2, y: (top + bottom) / 2 });
            return;
          }
        }
        frames += 1;
        if (frames > 600) {
          reject(new Error("The ability bubble never appeared over the card"));
          return;
        }
        requestAnimationFrame(tick);
      };
      requestAnimationFrame(tick);
      return promise;
    }, { id: cardId, minOverlap });
  }

  /** Real input takes longer than an entrance does. The stack panel keeps moving by a pixel, so the
   *  bubble follows its card, and is a moving one, until this is stopped. A scroll wakes a bubble
   *  that has stopped following. */
  async function keepBubbleMoving(page: Page) {
    await page.evaluate(() => {
      const host = window as unknown as { stackCalloutStill?: boolean; stackPanelSlide?: number; stackPanelDrop?: number };
      host.stackCalloutStill = false;
      let step = 0;
      const move = () => {
        const panel = document.querySelector<HTMLElement>('[data-testid="stack-panel"]');
        if (panel) panel.style.translate = `${(host.stackPanelSlide ?? 0) + (host.stackCalloutStill ? 0 : (step += 1) % 2)}px ${host.stackPanelDrop ?? 0}px`;
        window.dispatchEvent(new Event("scroll"));
        if (!host.stackCalloutStill) requestAnimationFrame(move);
      };
      requestAnimationFrame(move);
    });
    await expect(shownCallout(page)).toHaveAttribute("data-stack-callout-moving", "");
    return () => page.evaluate(() => { (window as unknown as { stackCalloutStill?: boolean }).stackCalloutStill = true; });
  }


  /** Slides the stack panel, and with it the bubble, `px` to the side; a bubble kept moving goes on moving there. */
  async function slidePanel(page: Page, px: number) {
    await page.evaluate((by) => {
      const host = window as unknown as { stackPanelSlide?: number; stackPanelDrop?: number };
      host.stackPanelSlide = by;
      document.querySelector<HTMLElement>('[data-testid="stack-panel"]')!.style.translate = `${by}px ${host.stackPanelDrop ?? 0}px`;
    }, px);
  }

  /** Lowers the stack panel until its resting bubble lies over the top of a card, wherever the
   *  board has put that card. */
  async function layBubbleOver(page: Page, cardId: number) {
    const bubble = shownCallout(page);
    const card = page.locator(`[data-permanent-card="${cardId}"]`);
    await waitForStill(bubble);
    await waitForStill(card);
    const cardBox = await rectangle(card);
    const bubbleBox = await rectangle(bubble);
    await page.evaluate((drop) => {
      (window as unknown as { stackPanelDrop?: number }).stackPanelDrop = drop;
    }, Math.max(0, Math.ceil(cardBox.y + cardBox.height * 0.75 - (bubbleBox.y + bubbleBox.height))));
    await slidePanel(page, 0);
    await page.evaluate(() => window.dispatchEvent(new Event("scroll")));
    await waitForStill(bubble);
    const laid = await rectangle(bubble);
    expect(laid.y + laid.height, "the bubble lies over the card").toBeGreaterThan(cardBox.y + cardBox.height / 2);
  }

  const isBubbleAt = (page: Page, point: { x: number; y: number }) => page.evaluate(({ x, y }) =>
    Boolean(document.elementFromPoint(x, y)?.closest("[data-stack-callout]")), point);

  const touchCount = (page: Page) => page.evaluate(() => (window as unknown as PressObservation).stackCalloutActions
    .filter((action) => (action.data?.action as { type?: string } | undefined)?.type === "TouchObject").length);

  const landActions = async (page: Page, landId = pressLandId) => (await page.evaluate(() =>
    (window as unknown as PressObservation).stackCalloutActions)).filter((action) => isLandAction(action, landId)).length;

  /** Vile Bile under the bubble, with its touches counted. */
  async function loadVileBile(page: Page) {
    await page.setViewportSize({ width: 1280, height: 720 });
    await preparePressBoard(page, { stackPanel: { dx: -250, dy: 120 }, unCardActions: true });
    await submitPressState(page, pressBoardState(true, {
      lands: [], creatures: [[pressVileId, 0, vileBileExport], [pressCrasherId, 0, crasherExport]], unCardActions: true,
    }));
    await expect(page.locator(`[data-permanent-card="${pressVileId}"]`)).toHaveAttribute("data-un-touch-object-id", String(pressVileId));
    await waitForStill(shownCallout(page));
    return pressBubblePoint(page, pressVileId, 16);
  }

  test("the wheel scrolls the moving bubble's long text", async ({ page }) => {
    // A short window: the text's cap is 40% of its height.
    await page.setViewportSize({ width: 1024, height: 720 });
    await loadBoard(page, { dock: "right", scale: 1, logPanelLastChoice: "closed", custom: { state: longTriggerState(), count: 1 } });
    await page.setViewportSize({ width: 1024, height: 260 });
    const text = shownCallout(page).getByTestId("stack-callout-description");
    await expect(text).toBeVisible();
    await expect.poll(() => text.evaluate((element) => element.scrollHeight - element.clientHeight)).toBeGreaterThan(8);
    await keepBubbleMoving(page);
    await page.mouse.move(2, 2);
    const box = await rectangle(text);
    await page.mouse.move(box.x + box.width / 2, box.y + box.height / 2);
    await page.mouse.wheel(0, 40);
    await expect.poll(() => text.evaluate((element) => element.scrollTop)).toBeGreaterThan(0);
  });

  test("a press on the moving bubble over a land does not tap the land", async ({ page }) => {
    await page.setViewportSize({ width: 1280, height: 720 });
    await preparePressBoard(page, { stackPanel: { dx: -796, dy: 180 } });
    const land = page.locator(`[data-permanent-card="${pressLandId}"]`);

    // Positive guard: with no bubble, a plain click on the land sends its action and taps it.
    await submitPressState(page, pressBoardState(false));
    await expect(page.getByTestId("player-area-0")).toBeVisible();
    await expect(land).toBeVisible();
    await expect(shownCallout(page)).toHaveCount(0);
    await page.evaluate(() => { (window as unknown as PressObservation).stackCalloutActions = []; });
    await waitForStill(land);
    await hitTest(land);
    const landBox = await rectangle(land);
    await page.mouse.click(landBox.x + landBox.width / 2, landBox.y + landBox.height / 2);
    await expect.poll(async () => {
      const actions = await page.evaluate(() => (window as unknown as PressObservation).stackCalloutActions);
      return actions.filter((action) => isLandAction(action)).length;
    }).toBeGreaterThan(0);
    await expect.poll(() => land.evaluate((element) => element.getAttribute("data-tap-angle"))).not.toBeNull();

    // Restore the board with the ability on the stack; its bubble opens by itself.
    await submitPressState(page, pressBoardState(true));
    await layBubbleOver(page, pressLandId);
    const stop = await keepBubbleMoving(page);
    const point = await pressBubblePoint(page, pressLandId, 16);
    await page.mouse.click(point.x, point.y);
    await stop();
    const premise = await page.evaluate(() => (window as unknown as PressObservation).stackCalloutPress);
    expect(premise).not.toBeNull();
    expect(premise!.inBubble).toBe(true);
    expect(premise!.moving).toBe(true);
    await page.mouse.move(0, 0);

    const bubble = shownCallout(page);
    await expect(bubble).toBeVisible();
    await waitForStill(bubble);
    const actions = await page.evaluate(() => (window as unknown as PressObservation).stackCalloutActions);
    expect(actions.filter((action) => isLandAction(action))).toEqual([]);
    expect(await land.getAttribute("data-tap-angle")).toBeNull();
  });

  test.describe("with a finger", () => {
    test.use({ hasTouch: true });

    for (const mouse of [false, true]) test(`a finger on the moving bubble over Vile Bile does not touch the card, with ${mouse ? "a" : "no"} mouse over the page`, async ({ page }) => {
      await page.setViewportSize({ width: 1280, height: 720 });
      await preparePressBoard(page, { stackPanel: { dx: -250, dy: 120 }, unCardActions: true });
      await submitPressState(page, pressBoardState(true, {
        lands: [],
        creatures: [[pressVileId, 0, vileBileExport], [pressCrasherId, 0, crasherExport]],
        unCardActions: true,
      }));
      const stop = await keepBubbleMoving(page);
      // The mouse that loaded the game is still over the page, unless it leaves the window.
      await page.mouse.move(2, 2);
      if (!mouse) await page.mouse.move(-10, -10);
      const point = await pressBubblePoint(page, pressVileId);
      await page.touchscreen.tap(point.x, point.y);
      await stop();
      await expect.poll(() => page.evaluate(() => (window as unknown as PressObservation).stackCalloutPress)).not.toBeNull();
      const premise = await page.evaluate(() => (window as unknown as PressObservation).stackCalloutPress);
      expect(premise!.inBubble).toBe(true);
      expect(premise!.moving).toBe(true);
      expect(premise!.pointerType).toBe("touch");

      const bubble = shownCallout(page);
      await expect(bubble).toBeVisible();
      await waitForStill(bubble);
        await expect.poll(async () => {
        const actions = await page.evaluate(() => (window as unknown as PressObservation).stackCalloutActions);
        return actions.filter(isTouchObjectAction).length;
      }).toBe(0);
      const vile = page.locator(`[data-permanent-card="${pressVileId}"]`);
      await expect(vile).toHaveAttribute("data-un-touch-object-id", String(pressVileId));

      // The resting bubble may cover nearly all of the card, so it is moved to leave the left half clear.
      const [vileBox, bubbleBox] = [await rectangle(vile), await rectangle(bubble)];
      await slidePanel(page, Math.ceil(vileBox.x + vileBox.width / 2 - bubbleBox.x));
      await page.evaluate(() => window.dispatchEvent(new Event("scroll")));
      await waitForStill(bubble);
      const exposed = await page.evaluate((id) => {
        const card = document.querySelector<HTMLElement>(`[data-permanent-card="${id}"]`);
        const callout = document.querySelector<HTMLElement>('[data-testid="stack-callout"]');
        if (!card || !callout) throw new Error("Vile Bile and its resting bubble are not both mounted");
        const cardBox = card.getBoundingClientRect();
        const calloutBox = callout.getBoundingClientRect();
        for (let row = 1; row < 10; row++) {
          for (let column = 1; column < 10; column++) {
            const x = cardBox.left + (cardBox.width * column) / 10;
            const y = cardBox.top + (cardBox.height * row) / 10;
            if (x >= calloutBox.left && x <= calloutBox.right && y >= calloutBox.top && y <= calloutBox.bottom) continue;
            const hit = document.elementFromPoint(x, y);
            if (!hit || callout.contains(hit)) continue;
            const hitCardId = hit instanceof Element
              ? hit.closest<HTMLElement>("[data-permanent-card]")?.getAttribute("data-permanent-card") ?? null
              : null;
            if (hitCardId !== String(id)) continue;
            return { x, y, hitCardId };
          }
        }
        throw new Error("No exposed point of Vile Bile's face is left by the resting bubble");
      }, pressVileId);
      expect(exposed.hitCardId).toBe(String(pressVileId));
      await page.touchscreen.tap(exposed.x, exposed.y);
      await expect.poll(async () => {
        const actions = await page.evaluate(() => (window as unknown as PressObservation).stackCalloutActions);
        return actions.filter(isTouchObjectAction).length;
      }).toBe(1);
    });

    test("a finger tapping a clear Island does not let go of a mouse press on the moving bubble over a Mountain", async ({ page }) => {
      await page.setViewportSize({ width: 1280, height: 720 });
      await preparePressBoard(page, { stackPanel: { dx: -689, dy: 180 } });
      await submitPressState(page, pressBoardState(true, {
        lands: [[pressLandId, islandExport], [pressSecondLandId, mountainExport]],
      }));
      const underBubble = page.locator(`[data-permanent-card="${pressSecondLandId}"]`);
      const clear = page.locator(`[data-permanent-card="${pressLandId}"]`);

      // Record the mouse's release, and where each click lands.
      await page.evaluate(() => {
        const observed = window as unknown as PressObservation;
        window.addEventListener("pointerup", (event) => {
          if (event.pointerType === "mouse") observed.stackCalloutRelease = { pointerType: event.pointerType };
        }, { capture: true });
        window.addEventListener("click", (event) => {
          observed.stackCalloutClicks.push({
            onBubble: event.target instanceof Element && Boolean(event.target.closest("[data-stack-callout]")),
          });
        }, { capture: true });
      });

      await layBubbleOver(page, pressSecondLandId);
      await keepBubbleMoving(page);
      const client = await page.context().newCDPSession(page);
      const point = await pressBubblePoint(page, pressSecondLandId, 16);
      await page.mouse.move(point.x, point.y);
      await page.mouse.down();
      // The finger goes down, the mouse lets go, and only then does the finger lift: a tap that
      // ends while the mouse is held costs the mouse its click in Chromium.
      const clearBox = await rectangle(clear);
      const finger = { x: clearBox.x + clearBox.width / 2, y: clearBox.y + clearBox.height / 2 };
      await client.send("Input.dispatchTouchEvent", { type: "touchStart", touchPoints: [finger] });
      await page.mouse.up();
      await client.send("Input.dispatchTouchEvent", { type: "touchEnd", touchPoints: [] });
      const premise = await page.evaluate(() => (window as unknown as PressObservation).stackCalloutPress);
      expect(premise).not.toBeNull();
      expect(premise!.inBubble).toBe(true);
      expect(premise!.moving).toBe(true);
      expect(premise!.pointerType).toBe("mouse");
      await expect.poll(() => page.evaluate(() => (window as unknown as PressObservation).stackCalloutRelease)).not.toBeNull();
      const release = await page.evaluate(() => (window as unknown as PressObservation).stackCalloutRelease);
      expect(release!.pointerType).toBe("mouse");
      // The bubble keeps the mouse's click.
      await expect.poll(() => page.evaluate(() => (window as unknown as PressObservation).stackCalloutClicks
        .some((click) => click.onBubble))).toBe(true);
      await expect.poll(async () => {
        const actions = await page.evaluate(() => (window as unknown as PressObservation).stackCalloutActions);
        return actions.filter((action) => isLandAction(action, pressLandId)).length;
      }).toBeGreaterThan(0);
      await expect.poll(() => clear.evaluate((element) => element.getAttribute("data-tap-angle"))).not.toBeNull();

      const actions = await page.evaluate(() => (window as unknown as PressObservation).stackCalloutActions);
      expect(actions.filter((action) => isLandAction(action, pressSecondLandId))).toEqual([]);
      expect(await underBubble.getAttribute("data-tap-angle")).toBeNull();
      expect(await clear.getAttribute("data-tap-angle")).not.toBeNull();
    });
  });

  test("a bubble opening under a still mouse keeps the preview until its entrance finishes", async ({ page }) => {
    await page.setViewportSize({ width: 1280, height: 720 });
    await preparePressBoard(page, { stackPanel: { dx: -796, dy: 180 } });
    await submitPressState(page, pressBoardState(true));
    const bubble = shownCallout(page);
    await expect(bubble).toBeVisible();
    await layBubbleOver(page, pressLandId);
    const fullSizeBox = await bubble.evaluate((element) => {
      const box = element.getBoundingClientRect();
      return { left: box.left, top: box.top, right: box.right, bottom: box.bottom };
    });
    const bolt = page.locator('[data-testid="stack-callout-toggle"]');
    await bolt.evaluate((element) => (element as HTMLElement).focus());
    await page.keyboard.press("Enter");
    await expect(shownCallout(page)).toHaveCount(0);
    await expect(page.locator("[data-stack-callout]")).toHaveCount(0);
    await expect(bolt).toBeFocused();

    const hoverPoint = await page.evaluate(({ left, top, right, bottom }) => {
      const cards = Array.from(document.querySelectorAll<HTMLElement>("[data-permanent-card]"), (card) => card.getBoundingClientRect());
      const fractions = [0.1, 0.25, 0.5, 0.75, 0.9];
      for (const inset of [40, 30, 20]) {
        const candidates: Array<[number, number]> = [];
        for (const fraction of fractions) {
          candidates.push(
            [left + inset, top + (bottom - top) * fraction],
            [right - inset, top + (bottom - top) * fraction],
            [left + (right - left) * fraction, top + inset],
            [left + (right - left) * fraction, bottom - inset],
          );
        }
        for (const [x, y] of candidates) {
          if (cards.some((box) => x >= box.left + 1 && x <= box.right - 1 && y >= box.top + 1 && y <= box.bottom - 1)) {
            return { x, y, inset };
          }
        }
      }
      throw new Error("No board card lies well inside the bubble");
    }, fullSizeBox);
    await page.mouse.move(0, 0);
    await page.mouse.move(hoverPoint.x, hoverPoint.y);
    const preview = page.locator("[data-card-preview]").first();
    await expect(preview).toBeVisible();
    await expect.poll(() => preview.evaluate((element) => Number(getComputedStyle(element).opacity))).toBeGreaterThan(0.99);

    type CalloutFrame = { t: number; width: number | null; covered: boolean; preview: boolean };
    type CalloutObservation = Window & { __calloutRecording: Promise<CalloutFrame[]> };
    await page.evaluate(() => {
      const host = window as unknown as CalloutObservation;
      const frames: CalloutFrame[] = [];
      const start = performance.now();
      const previewShown = () => Array.from(document.querySelectorAll<HTMLElement>("[data-card-preview]")).some((element) => {
        const style = getComputedStyle(element);
        const box = element.getBoundingClientRect();
        return style.display !== "none" && style.visibility !== "hidden"
          && Number(style.opacity) > 0.99 && box.width > 0 && box.height > 0;
      });
      const recording = Promise.withResolvers<CalloutFrame[]>();
      const firstFrame = Promise.withResolvers<void>();
      host.__calloutRecording = recording.promise;
      let waitingForFirstFrame = true;
      const read = () => {
        const callout = document.querySelector<HTMLElement>('[data-testid="stack-callout"]');
        const box = callout?.getBoundingClientRect();
        frames.push({
          t: performance.now() - start,
          width: box && box.width > 0 ? box.width : null,
          covered: callout?.matches(":hover") ?? false,
          preview: previewShown(),
        });
        if (waitingForFirstFrame) {
          waitingForFirstFrame = false;
          firstFrame.resolve();
        }
        if (performance.now() - start >= 1000) {
          recording.resolve(frames);
          return;
        }
        requestAnimationFrame(read);
      };
      requestAnimationFrame(read);
      return firstFrame.promise;
    });
    await bolt.evaluate((element) => (element as HTMLElement).focus());
    await page.keyboard.press("Enter");
    const frames = await page.evaluate(() => (window as unknown as CalloutObservation).__calloutRecording);
    expect(frames.length).toBeGreaterThan(8);
    const settledWidth = Math.max(...frames.map((frame) => frame.width ?? 0));
    const growing = frames.filter((frame) => frame.width !== null && frame.width < settledWidth - 0.05);
    // A slow machine draws fewer of them.
    expect(growing.length).toBeGreaterThanOrEqual(3);
    expect(growing.filter((frame) => frame.covered).length).toBeGreaterThanOrEqual(3);
    for (const frame of growing) expect(frame.preview).toBe(true);
    const end = frames[frames.length - 1]!;
    expect(end.width).not.toBeNull();
    expect(Math.abs(end.width! - settledWidth)).toBeLessThan(0.05);
    // The browser notices what now lies under a still mouse in its own time.
    await expect(page.locator("[data-card-preview]")).toHaveCount(0);
  });

  test("dragging the moving bubble's scrollbar scrolls its text", async ({ playwright, baseURL }) => {
    // A headless browser hides its scrollbars unless it is started without that.
    const browser = await playwright.chromium.launch({ ignoreDefaultArgs: ["--hide-scrollbars"] });
    const page = await browser.newPage({ baseURL, locale: "en-US", serviceWorkers: "block" });
    await page.setViewportSize({ width: 1024, height: 720 });
    await loadBoard(page, { dock: "right", scale: 1, logPanelLastChoice: "closed", custom: { state: longTriggerState(), count: 1 } });
    await page.setViewportSize({ width: 1024, height: 260 });
    const text = shownCallout(page).getByTestId("stack-callout-description");
    await expect.poll(() => text.evaluate((element) => element.scrollHeight - element.clientHeight)).toBeGreaterThan(8);
    expect(await text.evaluate((element) => (element as HTMLElement).offsetWidth - element.clientWidth)).toBeGreaterThan(2);
    await page.mouse.move(2, 2);
    await keepBubbleMoving(page);
    const box = await rectangle(text);
    const x = box.x + box.width - 4;
    // On the thumb, below the bar's arrow.
    await page.mouse.move(x, box.y + 24);
    await page.mouse.down();
    await page.mouse.move(x, box.y + box.height - 6, { steps: 5 });
    await page.mouse.up();
    await expect.poll(() => text.evaluate((element) => element.scrollTop)).toBeGreaterThan(0);
    await browser.close();
  });

  test("right and middle clicks on the moving bubble stay on it", async ({ page }) => {
    await page.setViewportSize({ width: 1280, height: 720 });
    await preparePressBoard(page, { stackPanel: { dx: -796, dy: 180 } });
    await submitPressState(page, pressBoardState(true));
    await layBubbleOver(page, pressLandId);
    await keepBubbleMoving(page);
    const point = await pressBubblePoint(page, pressLandId, 16);
    await page.evaluate(() => {
      const seen: string[] = [];
      (window as unknown as { seen: string[] }).seen = seen;
      for (const type of ["contextmenu", "auxclick", "mousedown", "click"]) window.addEventListener(type, (event) => {
        seen.push(`${type}:${(event as MouseEvent).button}:${(event.target as Element).closest("[data-stack-callout]") ? "bubble" : "board"}`);
      }, true);
    });
    await page.mouse.click(point.x, point.y, { button: "middle" });
    await page.mouse.click(point.x, point.y, { button: "right" });
    const seen = await page.evaluate(() => (window as unknown as { seen: string[] }).seen);
    // The right click opens the board's menu there, as on main, so its release is the menu's.
    expect(seen.filter((entry) => !entry.startsWith("auxclick:2")).sort())
      .toEqual(["auxclick:1:bubble", "contextmenu:2:bubble", "mousedown:1:bubble", "mousedown:2:bubble"]);
  });

  test("a still mouse on Vile Bile touches it once while a bubble slides over and off", async ({ page }) => {
    const point = await loadVileBile(page);
    await slidePanel(page, 500);
    await expect.poll(() => isBubbleAt(page, point)).toBe(false);
    await page.mouse.move(2, 2);
    await page.mouse.move(point.x, point.y);
    await expect.poll(() => touchCount(page)).toBe(1);
    await slidePanel(page, 0);
    await expect.poll(() => page.evaluate(() => document.querySelector("[data-stack-callout]:hover") !== null)).toBe(true);
    await slidePanel(page, 500);
    await expect.poll(() => page.locator(`[data-permanent-card="${pressVileId}"]`).evaluate((element) => element.matches(":hover"))).toBe(true);
    await page.waitForTimeout(300);
    expect(await touchCount(page)).toBe(1);
  });

  test("a still mouse on the moving bubble touches Vile Bile once the bubble slides clear, and not before", async ({ page }) => {
    const point = await loadVileBile(page);
    const stop = await keepBubbleMoving(page);
    await page.mouse.move(2, 2);
    await page.mouse.move(point.x, point.y);
    await expect.poll(() => page.evaluate(() => document.querySelector("[data-stack-callout]:hover") !== null)).toBe(true);
    await page.waitForTimeout(300);
    expect(await touchCount(page)).toBe(0);
    // It leaves while it is still moving, and the mouse stays where it is.
    await slidePanel(page, 500);
    await expect.poll(() => touchCount(page)).toBe(1);
    await stop();
    await page.mouse.move(point.x + 1, point.y);
    await page.waitForTimeout(300);
    expect(await touchCount(page)).toBe(1);
  });

  test("the board's right-click and the keyboard's menu still open after presses on the moving bubble", async ({ page }) => {
    await page.setViewportSize({ width: 1280, height: 720 });
    await preparePressBoard(page, { stackPanel: { dx: -796, dy: 180 } });
    await submitPressState(page, pressBoardState(true));
    await layBubbleOver(page, pressLandId);
    const stop = await keepBubbleMoving(page);
    const point = await pressBubblePoint(page, pressLandId, 16);
    await page.evaluate(() => {
      const host = window as unknown as { menus: string[] };
      host.menus = [];
      document.addEventListener("contextmenu", (event) => {
        const target = event.target as Element;
        host.menus.push(target.closest("[data-stack-callout]") ? "bubble" : target.closest("[data-permanent-card]") ? "card" : target.closest("[data-stack-entry]") ? "entry" : "other");
      });
    });
    const menus = () => page.evaluate(() => (window as unknown as { menus: string[] }).menus);
    await page.mouse.click(point.x, point.y, { button: "right" });
    await expect.poll(menus).toEqual(["bubble"]);
    await page.keyboard.press("Escape");
    await page.locator('[data-testid="stack-callout-toggle"]').first().evaluate((element) => (element as HTMLElement).focus());
    await page.keyboard.press("Shift+F10");
    await expect.poll(menus).toEqual(["bubble", "entry"]);
    await page.keyboard.press("Escape");
    await stop();
    await slidePanel(page, 600);
    await expect.poll(() => isBubbleAt(page, point)).toBe(false);
    await page.mouse.click(point.x, point.y, { button: "right" });
    await expect.poll(menus).toEqual(["bubble", "entry", "card"]);
  });

  test("a button of the moving bubble works once, and not when it has moved away before the release", async ({ page }) => {
    await page.setViewportSize({ width: 390, height: 740 });
    await loadBoard(page, { targetCount: 2 });
    const button = shownCallout(page).getByRole("button", { name: "All targets", exact: true });
    const dialog = page.getByRole("dialog", { name: "All targets", exact: true });
    await expect(button).toBeVisible();
    await page.mouse.move(2, 2);
    const stop = await keepBubbleMoving(page);
    const box = await rectangle(button);
    const on = { x: box.x + box.width / 2, y: box.y + box.height / 2 };
    await page.mouse.click(on.x, on.y);
    await expect(dialog).toBeVisible();
    await page.keyboard.press("Escape");
    await expect(dialog).toHaveCount(0);
    await stop();
    await page.evaluate(() => { (window as unknown as EngineObservation).stackReviewMessages = []; });
    await page.mouse.move(on.x, on.y);
    await page.mouse.down();
    await slidePanel(page, -500);
    await expect.poll(() => button.evaluate((element, { x, y }) =>
      element.contains(document.elementFromPoint(x, y)), on)).toBe(false);
    await page.mouse.up();
    await page.waitForTimeout(300);
    await expect(dialog).toHaveCount(0);
    expect(await page.evaluate(() => (window as unknown as EngineObservation).stackReviewMessages)).toEqual([]);
  });

  test("a mouse that moves from a card onto the moving bubble closes the preview, as on main", async ({ page }) => {
    await page.setViewportSize({ width: 1280, height: 720 });
    await preparePressBoard(page, { stackPanel: { dx: -796, dy: 180 } });
    await submitPressState(page, pressBoardState(true));
    await layBubbleOver(page, pressLandId);
    const crasher = page.locator(`[data-permanent-card="${pressCrasherId}"]`);
    const box = await rectangle(crasher);
    await page.mouse.move(box.x + box.width / 2, box.y + box.height / 2);
    await expect(page.locator("[data-card-preview]").first()).toBeVisible();
    await keepBubbleMoving(page);
    const point = await pressBubblePoint(page, pressLandId, 16);
    await page.mouse.move(point.x, point.y);
    await expect(page.locator("[data-card-preview]")).toHaveCount(0);
    await expect(shownCallout(page)).toHaveAttribute("data-stack-callout-moving", "");
  });

  test("a press on a card dragged onto the moving bubble closes the preview at the release", async ({ page }) => {
    await page.setViewportSize({ width: 1280, height: 720 });
    await preparePressBoard(page, { stackPanel: { dx: -796, dy: 180 } });
    await submitPressState(page, pressBoardState(true));
    await layBubbleOver(page, pressLandId);
    const box = await rectangle(page.locator(`[data-permanent-card="${pressCrasherId}"]`));
    await page.mouse.move(box.x + box.width / 2, box.y + box.height / 2);
    await expect(page.locator("[data-card-preview]").first()).toBeVisible();
    await keepBubbleMoving(page);
    const point = await pressBubblePoint(page, pressLandId, 16);
    await page.mouse.down();
    await page.mouse.move(point.x, point.y, { steps: 6 });
    await page.mouse.up();
    await expect(page.locator("[data-card-preview]")).toHaveCount(0);
    await expect(shownCallout(page)).toHaveAttribute("data-stack-callout-moving", "");
  });

  test("a mouse resting on a card keeps its preview while the bubble keeps moving over it", async ({ page }) => {
    await page.setViewportSize({ width: 1280, height: 720 });
    await preparePressBoard(page, { stackPanel: { dx: -796, dy: 180 } });
    await submitPressState(page, pressBoardState(true));
    await layBubbleOver(page, pressLandId);
    const point = await pressBubblePoint(page, pressLandId, 16);
    await slidePanel(page, 600);
    await expect.poll(() => isBubbleAt(page, point)).toBe(false);
    await page.mouse.move(2, 2);
    await page.mouse.move(point.x, point.y);
    const preview = page.locator("[data-card-preview]").first();
    await expect(preview).toBeVisible();
    await slidePanel(page, 0);
    const stop = await keepBubbleMoving(page);
    await expect.poll(() => page.evaluate(() => document.querySelector("[data-stack-callout]:hover") !== null)).toBe(true);
    const seen = await page.evaluate(async () => {
      let gone = 0;
      for (let frame = 0; frame < 60; frame += 1) {
        await new Promise(requestAnimationFrame);
        if (!document.querySelector("[data-card-preview]")) gone += 1;
      }
      return gone;
    });
    expect(seen).toBe(0);
    await stop();
    await expect(page.locator("[data-card-preview]")).toHaveCount(0);
  });

  test.describe("with a mouse and a finger", () => {
    test.use({ hasTouch: true });

    test("a finger's tap lands on the land where the mouse right-clicked the bubble before", async ({ page }) => {
      await page.setViewportSize({ width: 1280, height: 720 });
      await preparePressBoard(page, { stackPanel: { dx: -796, dy: 180 } });
      await submitPressState(page, pressBoardState(true));
      await layBubbleOver(page, pressLandId);
      const stop = await keepBubbleMoving(page);
      const point = await pressBubblePoint(page, pressLandId, 16);
      await page.mouse.click(point.x, point.y, { button: "right" });
      await page.keyboard.press("Escape");
      await stop();
      await slidePanel(page, 600);
      await expect.poll(() => isBubbleAt(page, point)).toBe(false);
      expect(await landActions(page)).toBe(0);
      await page.touchscreen.tap(point.x, point.y);
      await expect.poll(() => landActions(page)).toBeGreaterThan(0);
    });

    test("a finger held on Vile Bile while the bubble comes, settles and goes touches it once", async ({ page }) => {
      const point = await loadVileBile(page);
      const client = await page.context().newCDPSession(page);
      const finger = (type: "touchStart" | "touchMove" | "touchEnd", x = point.x) => client.send("Input.dispatchTouchEvent", {
        type, touchPoints: type === "touchEnd" ? [] : [{ x, y: point.y }],
      });
      await slidePanel(page, 500);
      await expect.poll(() => isBubbleAt(page, point)).toBe(false);
      await finger("touchStart");
      await expect.poll(() => touchCount(page)).toBe(1);
      await slidePanel(page, 0);
      await expect.poll(() => isBubbleAt(page, point)).toBe(true);
      await finger("touchMove", point.x + 1);
      await waitForStill(shownCallout(page));
      await finger("touchMove");
      await slidePanel(page, 500);
      await expect.poll(() => isBubbleAt(page, point)).toBe(false);
      await finger("touchMove", point.x + 1);
      await finger("touchEnd");
      await page.waitForTimeout(300);
      expect(await touchCount(page)).toBe(1);
    });

    test("a finger resting on the moving bubble does not touch Vile Bile when the bubble leaves", async ({ page }) => {
      const point = await loadVileBile(page);
      const client = await page.context().newCDPSession(page);
      expect(await isBubbleAt(page, point)).toBe(true);
      await client.send("Input.dispatchTouchEvent", { type: "touchStart", touchPoints: [point] });
      await slidePanel(page, 500);
      await expect.poll(() => isBubbleAt(page, point)).toBe(false);
      await client.send("Input.dispatchTouchEvent", { type: "touchMove", touchPoints: [{ x: point.x + 1, y: point.y }] });
      await client.send("Input.dispatchTouchEvent", { type: "touchEnd", touchPoints: [] });
      await page.waitForTimeout(300);
      expect(await touchCount(page)).toBe(0);
    });

    test("a finger's first swipe right after the mouse moved scrolls the moving bubble's text", async ({ page }) => {
      await page.setViewportSize({ width: 1024, height: 720 });
      await loadBoard(page, { dock: "right", scale: 1, logPanelLastChoice: "closed", custom: { state: longTriggerState(), count: 1 } });
      await page.setViewportSize({ width: 1024, height: 260 });
      const text = shownCallout(page).getByTestId("stack-callout-description");
      await expect.poll(() => text.evaluate((element) => element.scrollHeight - element.clientHeight)).toBeGreaterThan(8);
      await keepBubbleMoving(page);
      const client = await page.context().newCDPSession(page);
      const box = await rectangle(text);
      const x = box.x + box.width / 2;
      await page.mouse.move(2, 2);
      await client.send("Input.dispatchTouchEvent", { type: "touchStart", touchPoints: [{ x, y: box.y + box.height - 8 }] });
      for (let step = 1; step <= 8; step += 1) {
        await client.send("Input.dispatchTouchEvent", { type: "touchMove", touchPoints: [{ x, y: box.y + box.height - 8 - step * 8 }] });
      }
      await client.send("Input.dispatchTouchEvent", { type: "touchEnd", touchPoints: [] });
      await expect.poll(() => text.evaluate((element) => element.scrollTop)).toBeGreaterThan(0);
    });

    test("a finger lifting elsewhere leaves the mouse's click on the moving bubble's button", async ({ page }) => {
      await page.setViewportSize({ width: 1280, height: 720 });
      await loadBoard(page, { dock: "right", scale: 1, logPanelLastChoice: "closed" });
      const button = shownCallout(page).getByRole("button").first();
      await expect(button).toBeVisible();
      await keepBubbleMoving(page);
      const client = await page.context().newCDPSession(page);
      const box = await rectangle(button);
      await page.evaluate(() => {
        const host = window as unknown as { mouseOnButton: number };
        host.mouseOnButton = 0;
        window.addEventListener("click", (event) => {
          if ((event as PointerEvent).pointerType === "mouse" && (event.target as Element).closest("[data-stack-callout] button")) host.mouseOnButton += 1;
        }, true);
      });
      // The finger is down first, so it is not the mouse's click that its tap costs.
      await client.send("Input.dispatchTouchEvent", { type: "touchStart", touchPoints: [{ x: 4, y: 4 }] });
      await page.mouse.move(box.x + box.width / 2, box.y + box.height / 2);
      await page.mouse.down();
      await client.send("Input.dispatchTouchEvent", { type: "touchCancel", touchPoints: [] });
      await page.mouse.up();
      await expect.poll(() => page.evaluate(() => (window as unknown as { mouseOnButton: number }).mouseOnButton)).toBe(1);
    });
  });
});
for (const width of [1366, 1367]) {
  test(`bolt tab: a touch screen ${width}px wide ${width <= 1366 ? "makes room for" : "keeps main's layout around"} the bolt`, async ({ page }) => {
    await page.setViewportSize({ width, height: 1024 });
    await loadBoard(page, { scale: 1, landfall: "hellkites", logPanelLastChoice: "closed" });
    expect(await page.evaluate(() => matchMedia("(pointer: coarse)").matches)).toBe(true);
    await waitForStill(page.getByTestId("stack-panel"));
    const entry = page.locator('[data-stack-entry="200"]');
    const [card, name, bolt] = [await rectangle(entry), await rectangle(entry.getByTestId("stack-controller-name")),
      await rectangle(entry.getByTestId("stack-callout-toggle"))];
    expect(name.x - card.x).toBeCloseTo(width <= 1366 ? 30 : 7, 0);
    expect([bolt.width, bolt.height]).toEqual(width <= 1366 ? [44, 44] : [18, 26]);
  });
}

// A touch screen 1024px wide or more (an iPad in landscape) takes hover from a mouse only. A tap's
// emulated mouse events must not open the card preview after the hover rest: the first tap on a
// shut ability opens its bubble alone, as on narrower touch screens.
test("a tap on a covered ability's strip opens its bubble without the inspector on a wide touch screen", async ({ page }) => {
  await page.setViewportSize({ width: 1180, height: 820 });
  await loadBoard(page, { scale: 1, landfall: "hellkites", logPanelLastChoice: "closed" });
  await waitForStill(page.getByTestId("stack-panel"));
  const entries = [200, 201, 202].map((id) => page.locator(`[data-stack-entry="${id}"]`));
  const covered = [];
  for (const entry of entries) {
    if (await entry.getByTestId("stack-next-badge").count() === 0) covered.push(entry);
  }
  expect(covered.length).toBeGreaterThan(0);
  const entry = covered[0];
  // Premise: the tap's emulated mouse events reach the card, so its hover listener sees them.
  await entry.evaluate((card) => {
    const seen: string[] = [];
    (window as unknown as { stackTapEvents: string[] }).stackTapEvents = seen;
    card.addEventListener("pointerover", (event) => seen.push(`pointerover:${(event as PointerEvent).pointerType}`));
    card.addEventListener("mouseover", () => seen.push("mouseover"));
  });
  const point = await stripPoint(entry);
  await page.touchscreen.tap(point.x, point.y);
  const bubble = shownCallout(page);
  await expect(bubble).toContainText(hellkiteTrigger);
  await expect(entry).toHaveAttribute("aria-describedby", await bubble.getAttribute("id") ?? "");
  expect(await page.evaluate(() => (window as unknown as { stackTapEvents: string[] }).stackTapEvents))
    .toEqual(expect.arrayContaining(["pointerover:touch", "mouseover"]));
  // Throughout and past the hover rest (250ms), no inspector.
  for (let waited = 0; waited < 1000; waited += 100) {
    await expect(page.locator("[data-card-preview]")).toHaveCount(0);
    await page.waitForTimeout(100);
  }
  await expect(page.locator("[data-card-preview]")).toHaveCount(0);
  // The next tap inspects, as before.
  const again = await stripPoint(entry);
  await page.touchscreen.tap(again.x, again.y);
  await expect(page.locator("[data-card-preview]").first()).toBeVisible();
  // Away and back: the bubble shut and the preview gone, a long press still inspects at once.
  await page.keyboard.press("Escape");
  await page.touchscreen.tap(1, 1);
  await expect(page.locator("[data-card-preview]")).toHaveCount(0);
  await waitForUnraisedFan(page, entries);
  const hold = await stripPoint(entry);
  const touch = await page.context().newCDPSession(page);
  await touch.send("Input.dispatchTouchEvent", { type: "touchStart", touchPoints: [{ x: hold.x, y: hold.y }] });
  try {
    await expect(page.locator("[data-card-preview]").first()).toBeVisible({ timeout: 2_000 });
  } finally {
    await touch.send("Input.dispatchTouchEvent", { type: "touchEnd", touchPoints: [] });
  }
});

/** Open Flex Layout's editor from the game menu; returns its Done button. */
async function customizeLayout(page: Page) {
  await page.getByRole("button", { name: "Game menu", exact: true }).click();
  await page.getByRole("button", { name: "Settings", exact: true }).click();
  const settings = page.getByRole("dialog", { name: "Settings", exact: true });
  await settings.getByRole("button", { name: "Visual", exact: true }).click();
  await settings.getByRole("button", { name: "Customize layout…", exact: true }).click();
  await expect(settings).toHaveCount(0);
  const done = page.getByRole("button", { name: "Done", exact: true });
  await expect(done).toBeVisible();
  return done;
}

/** Drag the stack panel horizontally by `dx` from a point of its own that the pointer reaches
 *  (no control, no menu over it), and release. */
async function dragPanel(page: Page, dx: number) {
  const pointer = await page.getByTestId("stack-panel").evaluate((panel) => {
    const box = panel.getBoundingClientRect();
    const widget = panel.closest('[data-flex-zone="stackPanel"]')!;
    for (let y = box.top + 6; y < box.bottom - 6; y += 6) {
      for (let x = box.left + 6; x < box.right - 6; x += 6) {
        const hit = document.elementFromPoint(x, y);
        if (hit && widget.contains(hit) && !hit.closest("button, [data-stack-callout]")) return { x, y };
      }
    }
    return null;
  });
  if (!pointer) throw new Error("No point of the stack panel is under the pointer");
  await page.mouse.move(pointer.x, pointer.y);
  await page.mouse.down();
  await page.mouse.move(pointer.x + Math.sign(dx) * 8, pointer.y);
  await page.mouse.move(pointer.x + dx, pointer.y, { steps: 8 });
  await page.mouse.up();
  await waitForStill(page.getByTestId("stack-panel"));
}

/** The panel's room on the board, left and right of it. */
async function panelSideRoom(page: Page) {
  return page.getByTestId("stack-panel").evaluate((panel) => {
    const box = panel.getBoundingClientRect();
    const board = panel.closest(".contain-paint")!.getBoundingClientRect();
    return { left: box.left - board.left, right: board.right - box.right };
  });
}

test("seventh review: dragging the panel across the bubble's room shuts and reopens the unasked bubble", async ({ page }) => {
  await page.setViewportSize({ width: 900, height: 800 });
  await loadBoard(page, { dock: "right", scale: 2, logPanelLastChoice: "closed" });
  // A board 130px wider than the panel on each side once it is centred: docked, the room on its
  // free side is well over a bubble's 160px; centred, neither side has it. The panel's width
  // follows the screen's, so settle the two together.
  for (let round = 0; round < 4; round++) {
    const width = (await rectangle(page.getByTestId("stack-panel"))).width;
    const target = Math.round(width + 2 * 130);
    if (page.viewportSize()!.width === target) break;
    await page.setViewportSize({ width: target, height: 800 });
    await waitForStill(page.getByTestId("stack-panel"));
  }
  // Premise: docked, a bubble fits beside the panel, so the next ability's opens unasked.
  await expect(shownCallout(page)).toContainText(triggerText);
  const done = await customizeLayout(page);
  const docked = await rectangle(page.getByTestId("stack-panel"));
  const board = await panelSideRoom(page);
  // Centred, neither side has a readable bubble's 160px (plus its gap and edge).
  const toCentre = Math.round((board.right - board.left) / 2);
  expect(toCentre).toBeLessThan(-10);
  await dragPanel(page, toCentre);
  const centred = await panelSideRoom(page);
  expect(Math.max(centred.left, centred.right)).toBeLessThan(160);
  // Released there, no bubble stays open unasked, in the editor and after it.
  await expect(shownCallout(page)).toHaveCount(0);
  await done.click();
  await expect(done).toHaveCount(0);
  await expect(shownCallout(page)).toHaveCount(0);

  // Dragged back to its dock, the next ability's bubble opens again beside it.
  const back = await customizeLayout(page);
  const now = await rectangle(page.getByTestId("stack-panel"));
  await dragPanel(page, Math.round(docked.x - now.x));
  await expect(shownCallout(page)).toContainText(triggerText);
  await back.click();
  await expect(back).toHaveCount(0);
  await expect(shownCallout(page)).toContainText(triggerText);
  const bubble = await rectangle(shownCallout(page));
  const panel = await rectangle(page.getByTestId("stack-panel"));
  expect(bubble.x + bubble.width).toBeLessThanOrEqual(panel.x);
});

// Birthing Ritual's end-step trigger (the engine's committed export of the printed card): one of
// the longest printed triggers, no targets. Every nested ability carries its source.
function longTriggerState() {
  const base = imagoBoardState();
  const ritual = cardExport("birthing ritual") as CardExport & { triggers: Array<{ description: string; execute: Record<string, unknown> }> };
  const trigger = ritual.triggers[0];
  const sourceId = 113;
  const stamp = (ability: unknown): unknown => {
    if (!ability || typeof ability !== "object") return ability;
    const node = ability as Record<string, unknown>;
    return {
      ...node, source_id: sourceId, controller: 0, targets: [],
      ...(node.sub_ability ? { sub_ability: stamp(node.sub_ability) } : {}),
      ...(node.else_ability ? { else_ability: stamp(node.else_ability) } : {}),
    };
  };
  const imago = base.objects[landfallIds[0]];
  const source = {
    ...imago, id: sourceId, name: ritual.name, card_id: 12, card_types: ritual.card_type, mana_cost: ritual.mana_cost,
    power: null, base_power: null, toughness: null, base_toughness: null,
    color: ["Green"], base_color: ["Green"], timestamp: sourceId,
  };
  return {
    ...base,
    objects: { ...base.objects, [sourceId]: source },
    battlefield: [...base.battlefield, sourceId],
    stack: [{
      id: 200, source_id: sourceId, controller: 0,
      kind: { type: "TriggeredAbility", data: {
        source_id: sourceId, source_name: ritual.name, description: trigger.description,
        ability: { ...(stamp(trigger.execute) as Record<string, unknown>), source_card_id: 12, description: trigger.description },
      } },
    }],
  };
}

test("seventh review: a keyboard reaches and scrolls to the last line of ability text taller than its cap", async ({ page }) => {
  // The smallest phone on its side: the text's cap is 40% of 320px.
  await page.setViewportSize({ width: 568, height: 320 });
  await loadBoard(page, { dock: "right", scale: 1, logPanelLastChoice: "closed", custom: { state: longTriggerState(), count: 1 } });
  const entry = page.locator('[data-stack-entry="200"]');
  const bubble = await openCallout(page, entry);
  // The ability's text, by its 40vh cap (the box that scrolls).
  const description = bubble.locator('[class*="max-h-[40vh]"]');
  await expect(description).toHaveCount(1);
  // Premise: the printed text is taller than its 40vh cap here, so it scrolls.
  await expect.poll(() => description.evaluate((element) => element.scrollHeight - element.clientHeight)).toBeGreaterThan(8);
  // Tab from the card reaches the text before any of the bubble's controls (the card's Tab
  // bridge; Chromium also makes scrollers focusable on its own, Safari does not, so the order
  // is what matters).
  const stops: string[] = [];
  for (let press = 0; press < 30; press++) {
    await page.keyboard.press("Tab");
    const stop = await page.evaluate(() => {
      const active = document.activeElement as HTMLElement | null;
      if (!active?.closest("[data-stack-callout]")) return "outside";
      if (active.matches('[class*="max-h-[40vh]"]')) return "text";
      return active.tagName === "BUTTON" ? "button" : "other";
    });
    stops.push(stop);
    if (stop === "text" || stop === "button") break;
  }
  expect(stops[stops.length - 1], `stops from the card: ${stops.join(", ")}`).toBe("text");
  await expect(description).toBeFocused();
  const sent = () => page.evaluate(() => (window as unknown as EngineObservation).stackReviewMessages.length);
  const sentBefore = await sent();
  for (let press = 0; press < 20; press++) await page.keyboard.press("ArrowDown");
  await page.keyboard.press("End");
  await expect.poll(() => description.evaluate((element) =>
    element.scrollTop + element.clientHeight >= element.scrollHeight - 1)).toBe(true);
  // Its last line is on screen, inside the text's own box.
  const lastLine = await description.evaluate((element) => {
    const range = document.createRange();
    range.selectNodeContents(element);
    const rects = Array.from(range.getClientRects());
    const last = rects[rects.length - 1];
    const box = element.getBoundingClientRect();
    return { bottom: last.bottom, boxBottom: box.bottom, top: last.top, boxTop: box.top };
  });
  expect(lastLine.bottom).toBeLessThanOrEqual(lastLine.boxBottom + 1);
  expect(lastLine.top).toBeGreaterThanOrEqual(lastLine.boxTop - 1);
  // Scrolling the text sent nothing to the game.
  await expect(description).toBeFocused();
  expect(await sent()).toBe(sentBefore);
  await expect(shownCallout(page)).toBeVisible();
});

test("fifth review F1: crossing the menu preserves a held stack drag and saves the drop", async ({ page }) => {
  await page.setViewportSize({ width: 900, height: 800 });
  await loadBoard(page, { dock: "left", scale: 0.5, shockOnly: true, logPanelLastChoice: "closed" });
  await page.getByRole("button", { name: "Game menu", exact: true }).click();
  await page.getByRole("button", { name: "Settings", exact: true }).click();
  const settings = page.getByRole("dialog", { name: "Settings", exact: true });
  await settings.getByRole("button", { name: "Visual", exact: true }).click();
  await settings.getByRole("button", { name: "Customize layout…", exact: true }).click();
  await expect(settings).toHaveCount(0);
  const done = page.getByRole("button", { name: "Done", exact: true });
  await expect(done).toBeVisible();
  const panel = page.getByTestId("stack-panel");
  const widget = page.locator('[data-flex-zone="stackPanel"]');
  await waitForStill(panel);
  const start = await rectangle(panel);
  const menu = await rectangle(page.locator("[data-game-menu-anchor]"));
  const board = await rectangle(widget.locator('xpath=ancestor::*[contains(concat(" ", normalize-space(@class), " "), " contain-paint ")][1]'));
  // Guard the precise regression: initially overlap the menu, then clear it by
  // more than 10px, without hitting a board edge or the magnetic home threshold.
  expect(menu.x + menu.width - start.x).toBeGreaterThan(10);
  expect(start.x + start.width - menu.x).toBeGreaterThan(10);
  expect(start.x + 80 - menu.x - menu.width).toBeGreaterThan(10);
  expect(start.y - menu.y - menu.height - 8).toBeGreaterThan(10);
  expect(board.x + board.width - start.x - start.width - 80).toBeGreaterThan(10);
  expect(start.y - board.y).toBeGreaterThan(10);
  expect(board.y + board.height - start.y - start.height).toBeGreaterThan(10);
  expect(await widget.evaluate((element) => {
    const style = getComputedStyle(element);
    const matrix = new DOMMatrixReadOnly(style.transform === "none" ? undefined : style.transform);
    return {
      dx: matrix.e, dy: matrix.f,
      safe: ["top", "bottom", "left", "right"].map((edge) =>
        Number.parseFloat(style.getPropertyValue(`--stack-safe-${edge}`)) || 0),
    };
  })).toEqual({ dx: 0, dy: 0, safe: [0, 0, 0, 0] });

  const header = page.getByRole("button", { name: "Collapse stack panel", exact: true }).locator("..").locator("..");
  const title = header.getByText("Stack", { exact: true });
  await hitTest(title);
  const grab = await rectangle(title);
  const pointer = { x: grab.x + grab.width / 2, y: grab.y + grab.height / 2 };
  const savedOffset = () => page.evaluate(() => JSON.parse(localStorage.getItem("phase-preferences")!)
    .state.flexLayout.widgets.stackPanel as { dx: number; dy: number });
  const heldError = (expected: { x: number; y: number }) => panel.evaluate(async (element, position) => {
    let error = 0;
    for (let frame = 0; frame < 8; frame++) {
      const { promise, resolve } = Promise.withResolvers<void>();
      requestAnimationFrame(() => resolve());
      await promise;
      const box = element.getBoundingClientRect();
      error = Math.max(error, Math.abs(box.x - position.x), Math.abs(box.y - position.y));
    }
    return error;
  }, expected);
  await page.mouse.move(pointer.x, pointer.y);
  await page.mouse.down();
  // Measure the effective pre-crossing bound through the real gesture, not
  // just overlapping rectangles. Overshoot upward while still under the menu.
  const boardFloor = Math.max(0, board.y) + 12;
  await page.mouse.move(pointer.x + 8, pointer.y);
  await page.mouse.move(pointer.x, boardFloor);
  await waitForStill(panel);
  const beforeCrossing = await rectangle(panel);
  expect(Math.abs(beforeCrossing.x - start.x)).toBeLessThan(1);
  expect(Math.abs(beforeCrossing.y - menu.y - menu.height - 8)).toBeLessThan(1);
  // Return without releasing: the horizontal crossing must still start at
  // the default offset, so replaying preferences loses precisely the 80px move.
  await page.mouse.move(pointer.x, pointer.y);
  expect(await heldError({ x: start.x, y: start.y })).toBeLessThan(1);
  await page.mouse.move(pointer.x + 80, pointer.y);
  // Never poll until a good frame: every held frame must retain the position.
  expect(await heldError({ x: start.x + 80, y: start.y })).toBeLessThan(1);
  expect(await savedOffset()).toEqual({ dx: 0, dy: 0 });

  // Reach a band legal only after menu clearance. Gesture-start constraints
  // would still stop at beforeCrossing.y even if saved-offset replay is fixed.
  const freedHeight = beforeCrossing.y - boardFloor;
  const dy = Math.round(boardFloor + freedHeight / 3 - start.y);
  const heldTop = start.y + dy;
  const dropTop = Math.round(boardFloor + freedHeight * 2 / 3);
  expect(heldTop - boardFloor).toBeGreaterThan(10);
  expect(dropTop - heldTop).toBeGreaterThan(10);
  expect(beforeCrossing.y - dropTop).toBeGreaterThan(10);
  await page.mouse.move(pointer.x + 80, pointer.y + dy);
  await waitForStill(panel);
  expect(await heldError({ x: start.x + 80, y: heldTop })).toBeLessThan(1);
  const cleared = await rectangle(panel);
  expect(cleared.x - menu.x - menu.width).toBeGreaterThan(10);
  expect(beforeCrossing.y - cleared.y).toBeGreaterThan(10);

  // Tighten the current bound without another pointer move. Framer repeats
  // stationary samples every frame; neither they nor preference sync may refit
  // this held position. Only release may apply the new limit.
  const anchorTop = await widget.evaluate((element) => Number.parseFloat(getComputedStyle(element).top));
  const safeTop = dropTop - Math.max(0, board.y);
  expect(await widget.evaluate((element, inset) => {
    element.style.setProperty("--stack-safe-top", `${inset}px`);
    return Number.parseFloat(getComputedStyle(element).getPropertyValue("--stack-safe-top"));
  }, safeTop)).toBe(safeTop);
  expect(await heldError({ x: start.x + 80, y: heldTop })).toBeLessThan(1);
  // Distinguish a motion-value reset from a CSS anchor moving underneath it.
  expect(Math.abs(await widget.evaluate((element) => Number.parseFloat(getComputedStyle(element).top)) - anchorTop)).toBeLessThan(0.05);
  expect(await savedOffset()).toEqual({ dx: 0, dy: 0 });
  const expectedDrop = { dx: 80, dy: dropTop - start.y };
  await page.mouse.up();
  await expect.poll(async () => {
    const saved = await savedOffset();
    return Math.max(Math.abs(saved.dx - expectedDrop.dx), Math.abs(saved.dy - expectedDrop.dy));
  }).toBeLessThan(0.05);
  await done.click();
  await expect(done).toHaveCount(0);
  await waitForStill(panel);
  const dropped = await rectangle(panel);
  expect(Math.abs(dropped.x - start.x - 80)).toBeLessThan(1);
  expect(Math.abs(dropped.y - dropTop)).toBeLessThan(1);
  expect(beforeCrossing.y - dropped.y).toBeGreaterThan(10);
  await expectBoundedHeader(page);
  const saved = await savedOffset();
  expect(saved.dx).toBe(expectedDrop.dx);
  expect(Math.abs(saved.dy - expectedDrop.dy)).toBeLessThan(0.05);
});

test("sixth review F1: menu-anchored short stack keeps screen position across both anchor axes", async ({ page }) => {
  await page.setViewportSize({ width: 900, height: 360 });
  await loadBoard(page, { dock: "left", scale: 0.5, shockOnly: true, logPanelLastChoice: "closed" });
  await page.getByRole("button", { name: "Game menu", exact: true }).click();
  await page.getByRole("button", { name: "Settings", exact: true }).click();
  const settings = page.getByRole("dialog", { name: "Settings", exact: true });
  await settings.getByRole("button", { name: "Visual", exact: true }).click();
  await settings.getByRole("button", { name: "Customize layout…", exact: true }).click();
  await expect(settings).toHaveCount(0);
  const done = page.getByRole("button", { name: "Done", exact: true });
  await expect(done).toBeVisible();
  const panel = page.getByTestId("stack-panel");
  const widget = page.locator('[data-flex-zone="stackPanel"]');
  await waitForStill(panel);
  const start = await rectangle(panel);
  const menu = await rectangle(page.locator("[data-game-menu-anchor]"));
  const board = await rectangle(widget.locator('xpath=ancestor::*[contains(concat(" ", normalize-space(@class), " "), " contain-paint ")][1]'));
  // Unlike the tall-window case, the menu must actually determine CSS top.
  expect(Math.abs(start.y - menu.y - menu.height - 8)).toBeLessThan(1);
  expect(menu.x + menu.width - start.x).toBeGreaterThan(10);
  expect(start.x + start.width - menu.x).toBeGreaterThan(10);
  expect(start.x + 80 - menu.x - menu.width).toBeGreaterThan(10);
  expect(board.x + board.width - start.x - start.width - 96).toBeGreaterThan(10);
  expect(start.y - board.y - 12).toBeGreaterThan(10);
  expect(board.y + board.height - start.y - start.height - 12).toBeGreaterThan(10);
  const cssAnchor = () => widget.evaluate((element) => {
    const style = getComputedStyle(element);
    return { x: Number.parseFloat(style.left), y: Number.parseFloat(style.top) };
  });
  const initialAnchor = await cssAnchor();
  expect(await widget.evaluate((element) => {
    const style = getComputedStyle(element);
    const matrix = new DOMMatrixReadOnly(style.transform === "none" ? undefined : style.transform);
    return {
      dx: matrix.e, dy: matrix.f,
      safe: ["top", "bottom", "left", "right"].map((edge) =>
        Number.parseFloat(style.getPropertyValue(`--stack-safe-${edge}`)) || 0),
    };
  })).toEqual({ dx: 0, dy: 0, safe: [0, 0, 0, 0] });
  const savedOffset = () => page.evaluate(() => JSON.parse(localStorage.getItem("phase-preferences")!)
    .state.flexLayout.widgets.stackPanel as { dx: number; dy: number });
  const heldError = (expectedX: number) => panel.evaluate(async (element, expected) => {
    let error = 0;
    for (let frame = 0; frame < 8; frame++) {
      const { promise, resolve } = Promise.withResolvers<void>();
      requestAnimationFrame(() => resolve());
      await promise;
      const box = element.getBoundingClientRect();
      error = Math.max(error, Math.abs(box.x - expected.x), Math.abs(box.y - expected.y));
    }
    return error;
  }, { x: expectedX, y: start.y });
  const title = page.getByRole("button", { name: "Collapse stack panel", exact: true })
    .locator("..").locator("..").getByText("Stack", { exact: true });
  await hitTest(title);
  const grab = await rectangle(title);
  const pointer = { x: grab.x + grab.width / 2, y: grab.y + grab.height / 2 };
  await page.mouse.move(pointer.x, pointer.y);
  await page.mouse.down();
  await page.mouse.move(pointer.x + 80, pointer.y);
  const crossingError = await heldError(start.x + 80);
  const clearedAnchor = await cssAnchor();
  // Establish the causal anchor change before asserting its screen-space effect.
  expect(initialAnchor.y - clearedAnchor.y).toBeGreaterThan(10);
  expect(crossingError).toBeLessThan(1);
  expect(await savedOffset()).toEqual({ dx: 0, dy: 0 });

  // The same invariant must cover horizontal anchor changes, not just menu top.
  await widget.evaluate((element) => element.style.setProperty("--stack-safe-left", "32px"));
  const shiftedError = await heldError(start.x + 80);
  const shiftedAnchor = await cssAnchor();
  expect(shiftedAnchor.x - clearedAnchor.x).toBeGreaterThan(10);
  expect(shiftedError).toBeLessThan(1);
  await page.mouse.move(pointer.x + 96, pointer.y);
  expect(await heldError(start.x + 96)).toBeLessThan(1);
  expect(await savedOffset()).toEqual({ dx: 0, dy: 0 });
  const dropAnchor = await cssAnchor();
  const expectedDrop = { dx: Math.round(start.x + 96 - board.x - dropAnchor.x), dy: Math.round(start.y - board.y - dropAnchor.y) };
  await page.mouse.up();
  await expect.poll(savedOffset).toEqual(expectedDrop);
  await done.click();
  await expect(done).toHaveCount(0);
  await waitForStill(panel);
  const dropped = await rectangle(panel);
  expect(Math.abs(dropped.x - start.x - 96)).toBeLessThan(1);
  expect(Math.abs(dropped.y - start.y)).toBeLessThan(1);
  expect(await savedOffset()).toEqual(expectedDrop);
  await expectBoundedHeader(page);
});

test("the expanded stack's resize grip resizes without dragging the panel", async ({ page }) => {
  await page.setViewportSize({ width: 1440, height: 900 });
  await loadBoard(page, { dock: "right", scale: 0.5, shockOnly: true, logPanelLastChoice: "closed" });
  await page.getByRole("button", { name: "Game menu", exact: true }).click();
  await page.getByRole("button", { name: "Settings", exact: true }).click();
  const settings = page.getByRole("dialog", { name: "Settings", exact: true });
  await settings.getByRole("button", { name: "Visual", exact: true }).click();
  await settings.getByRole("button", { name: "Customize layout…", exact: true }).click();
  await expect(settings).toHaveCount(0);
  const panel = page.getByTestId("stack-panel");
  const widget = page.locator('[data-flex-zone="stackPanel"]');
  const entry = page.locator('[data-stack-entry="2"]');
  const grip = widget.getByRole("slider", { name: "Resize", exact: true });
  await waitForStill(panel);
  await hitTest(grip);
  const saved = () => page.evaluate(() => {
    const layout = JSON.parse(localStorage.getItem("phase-preferences")!).state.flexLayout;
    return { offset: layout.widgets.stackPanel as { dx: number; dy: number }, scale: layout.scales.stack as number };
  });
  const translation = () => widget.evaluate((element) => {
    const { transform } = getComputedStyle(element);
    const matrix = new DOMMatrixReadOnly(transform === "none" ? undefined : transform);
    return { x: matrix.e, y: matrix.f };
  });
  const home = { offset: { dx: 0, dy: 0 }, translation: { x: 0, y: 0 } };
  expect(await translation()).toEqual(home.translation);
  expect(await saved()).toEqual({ offset: home.offset, scale: 0.5 });
  const before = await rectangle(entry);

  // The right-docked panel grips bottom left, so dragging left grows it, and a
  // leftward reposition is within its bounds too.
  const grab = await rectangle(grip);
  const pointer = { x: grab.x + grab.width / 2, y: grab.y + grab.height / 2 };
  await page.mouse.move(pointer.x, pointer.y);
  await page.mouse.down();
  await page.mouse.move(pointer.x - 90, pointer.y, { steps: 10 });
  await waitForStill(panel);
  // Held: the stack has grown, with no reposition drag and its ghost outline.
  expect(await translation()).toEqual(home.translation);
  await expect(widget.locator(":scope > [aria-hidden].border-dashed")).toHaveCount(0);
  expect((await rectangle(entry)).width).toBeGreaterThan(before.width + 20);

  await page.mouse.up();
  await waitForStill(panel);
  const after = await saved();
  expect(after.scale).toBeGreaterThan(0.7);
  expect(after.offset).toEqual(home.offset);
  expect(await translation()).toEqual(home.translation);
});

// CR 117.1 + CR 117.4: Full Control is never auto-passed, so the player's own
// Resolve All stops at each of their windows for their explicit pass. The
// engine publishes that pause (`derived.stack_run_pause`), and the action
// button shows Resolve beside "Resolving Stack..." until the stack is empty;
// then the run and its overlay end. Before the fix the button showed only the
// cancel, with no on-screen control that passes. The seat on Full Control is
// seat 0, its team's representative in Two-Headed Giant: a teammate's own
// Resolve All is a seat-local request, not this run.
function landfallTable(table: "two seats" | "three-seat free-for-all" | "two-headed giant, representative") {
  const base = landfallBoardState("hellkites");
  if (table === "two seats") return base;
  const seats = table === "two-headed giant, representative" ? 4 : 3;
  const life = table === "two-headed giant, representative" ? 30 : 20;
  // The contract save's own format, re-pointed at the table's variant.
  const { format_config: standard } = contract.data.state as unknown as { format_config: Record<string, unknown> };
  const format_config = table === "two-headed giant, representative"
    ? { ...standard, format: "TwoHeadedGiant", starting_life: 30, min_players: 4, max_players: 4, team_based: true }
    : { ...standard, format: "FreeForAll", min_players: 2, max_players: 6 };
  return {
    ...base,
    format_config,
    players: Array.from({ length: seats }, (_, id) => ({ ...base.players[0], id, life })),
    seat_order: Array.from({ length: seats }, (_, id) => id),
  };
}

// Mirrors passPress.ts without importing app code into the Node TS project.
const DOUBLE_PRESS_MS = 250;

for (const table of ["two seats", "three-seat free-for-all", "two-headed giant, representative"] as const) {
  for (const { device, viewport } of [
    { device: "phone", viewport: { width: 390, height: 740 } },
    { device: "desktop", viewport: { width: 1440, height: 900 } },
  ]) {
    test(`Full Control Resolve All steps the stack to empty: ${table}, ${device}`, async ({ page }) => {
      await page.setViewportSize(viewport);
      await loadBoard(page, { custom: { state: landfallTable(table), count: 3 } });
      const resolvingStack = page.getByRole("button", { name: "Resolving Stack...", exact: true });
      const resolve = page.getByRole("button", { name: "Resolve", exact: true });

      await page.getByRole("button", { name: /^Resolve all/ }).click();
      let nextResolveAt = 0;
      for (const remaining of [3, 2, 1]) {
        // The run waits on this player's own pass: both controls are offered.
        await expect(page.locator("[data-stack-entry]")).toHaveCount(remaining);
        await expect(resolvingStack).toBeVisible();
        await expect(resolve).toBeEnabled();
        // Both controls sit whole inside the viewport and never overlap,
        // so the run's cancel stays reachable beside Resolve.
        const [resolveBox, cancelBox] = [await resolve.boundingBox(), await resolvingStack.boundingBox()];
        for (const box of [resolveBox!, cancelBox!]) {
          expect(box.x).toBeGreaterThanOrEqual(0);
          expect(box.y).toBeGreaterThanOrEqual(0);
          expect(box.x + box.width).toBeLessThanOrEqual(viewport.width);
          expect(box.y + box.height).toBeLessThanOrEqual(viewport.height);
        }
        const apart = resolveBox!.x + resolveBox!.width <= cancelBox!.x || cancelBox!.x + cancelBox!.width <= resolveBox!.x
          || resolveBox!.y + resolveBox!.height <= cancelBox!.y || cancelBox!.y + cancelBox!.height <= resolveBox!.y;
        expect(apart).toBe(true);
        // The next offer can be enabled before a second press would count as distinct.
        if (nextResolveAt > 0) await page.waitForFunction((at) => performance.now() >= at, nextResolveAt);
        await resolve.click();
        if (remaining > 1) nextResolveAt = await page.evaluate(() => performance.now()) + DOUBLE_PRESS_MS + 50;
      }
      await expect(page.locator("[data-stack-entry]")).toHaveCount(0);
      await expect(resolvingStack).toHaveCount(0);
    });
  }
}
