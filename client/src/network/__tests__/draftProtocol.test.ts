import { readFileSync } from "node:fs";
import { dirname, resolve } from "node:path";
import { fileURLToPath } from "node:url";
import { DRAFT_PROTOCOL_VERSION as GENERATED_VERSION } from "../../generated/protocol-versions";
import { describe, expect, it } from "vitest";

import {
  DRAFT_MESSAGE_FAMILY,
  DRAFT_PROTOCOL_VERSION,
  FIFO_UNSUPPORTED_BY_RUNTIME,
  deckSubmissionFingerprint,
  encodeDraftWireMessage,
  decodeDraftWireMessage,
  isDraftFifoMessage,
  normalizeFifoPlayerView,
  validateDraftMessage,
} from "../draftProtocol";
import type { DraftFifoCarriedView, DraftMessageFamily, DraftP2PMessage } from "../draftProtocol";
import type { DraftPeerSession } from "../draftPeerSession";
import recordedFifoViews from "./fifoPlayerViews.json";
import { draftViewPrompt, draftViewSessionId } from "../../adapter/draft-adapter";
import type { DraftPlayerViewFields, DraftStatus, FifoPlayerDraftViewArm } from "../../adapter/draft-adapter";
import { classifyDraft27Compatibility } from "../../adapter/draft-compatibility";
import { MAX_DRAFT_WORKSPACE_NETWORK_PLACEMENTS } from "../../components/draft/workspace/types";

const validWorkspace = {
  schemaVersion: 1 as const,
  placements: {
    "pool-1": { zone: "deck" as const, row: 0, column: 2, order: 0 },
    "basic-1": { zone: "sideboard" as const, row: 1, column: 3, order: 1 },
  },
  virtualBasics: [{ instanceId: "basic-1", name: "Island" }],
};

const recordedSortLayouts = {
  deck: { sort: "color", columnCount: 3, columns: { white: 0, multicolor: 2, colorless: 2 } },
  sideboard: { sort: "type", columnCount: 6, columns: { creature: 0, land: 5 } },
} as const;

// v30 requires `distribution`: the draft protocol is compared for EXACT
// equality at the handshake, so a peer that omits it is malformed, not old.
/** A well-formed shared-stack projection: every nested v30 shape, populated. */
const validSharedStack = {
  main_stack_remaining: 11,
  total_cards: 20,
  active_seat: 1,
  active_pile: 0,
  // THREE piles, because the fully-populated positive declares
  // `pile_count: 3`: the boundary now requires the declared count and the
  // published vector to agree, and a fixture that contradicted itself was the
  // first thing that check caught.
  piles: [
    {
      index: 0,
      total: 2,
      revealed: [{ instance_id: "card-1", name: "Ponder" }],
      legality: [
        { decision: "Take", refusal: null },
        { decision: "Decline", refusal: "NoGuaranteedCard" },
      ],
    },
    { index: 1, total: 1, revealed: [], legality: [{ decision: "Take", refusal: null }] },
    { index: 2, total: 1, revealed: [], legality: [{ decision: "Take", refusal: null }] },
  ],
  decisions: 5,
  history: [{ seat: 0, pile: 1, decision: "Decline", pile_size: 2 }],
  // POPULATED, so the paired positive carries a real card down the forced-draw
  // path. With `null` here no positive frame ever exercised it, and a check that
  // wrongly rejected every drawing seat's frame would have passed.
  forced_draw: { instance_id: "drawn-1", name: "Brainstorm" },
};

/** A frame that DECLARES a shared stack, so a `shared_stack` override in the
 *  table below reaches the rule it names instead of being refused for pairing a
 *  stack with a distribution that deals no piles. `pile_count` matches
 *  `validSharedStack`'s three piles. */
const winstonSeat = (seat_index: number) => ({
  seat_index,
  active_pack_count: 0,
  drafted_card_count: 0,
  pick_status: "Pending",
});
const validWinstonView = {
  launch_capability: "None" as const,
  commanders_required: 0,
  distribution: { SharedStackPiles: { pile_count: 3 } },
  // TWO SEATS, because the shared-stack references are validated against how
  // many this frame carries -- `active_seat`, every history `seat`, and
  // `play_first_chooser`. A frame with no seats would refuse them all.
  seats: [winstonSeat(0), winstonSeat(1)],
  addable_cards: [] as string[],
};

const validDraftView = {
  launch_capability: "None" as const,
  commanders_required: 0,
  distribution: "PickAndPass" as const,
  // Every engine view publishes its addable names; an empty list is valid.
  addable_cards: [] as string[],
};

/** A well-formed `DraftCommanderLaunch`, rebuilt per case so mutations cannot leak. */
const commanderLaunch = () => ({
  gameId: "commander-game-1",
  roomCode: "PHASE-CMDR",
  localDeck: {
    main_deck: ["Island"],
    sideboard: ["Mountain"],
    commander: ["Kenrith, the Returned King"],
  },
  playerCount: 4,
  draftSetCodes: null as string[] | null,
});

function workspaceWithPlacementCount(count: number) {
  return {
    schemaVersion: 1 as const,
    placements: Object.fromEntries(
      Array.from({ length: count }, (_, index) => [
        `card-${index}`,
        { zone: "deck" as const, row: 0, column: 0, order: index },
      ]),
    ),
    virtualBasics: [],
  };
}

/**
 * draft-core's player view for a FIFO seat after a selection passes its
 * remainder, so that one seat's queue holds two packs. Its own tests check the
 * fixture against its serialization.
 */
function queuedFifoView(): Record<string, unknown> {
  return fifoFixtureView("queued_view");
}

/** draft-core's player view for a FIFO seat in Review, from the same fixture. */
function reviewFifoView(): Record<string, unknown> {
  return fifoFixtureView("review_view");
}

function repoFile(path: string): string {
  return readFileSync(resolve(dirname(fileURLToPath(import.meta.url)), "../../../../", path), "utf8");
}

function fifoFixtureView(name: "queued_view" | "review_view"): Record<string, unknown> {
  const fixture = JSON.parse(
    repoFile("fixtures/draft-contract/fifo_legacy_admission.json"),
  ) as Record<typeof name, Record<string, unknown>>;
  return fixture[name];
}

/** The spectator arm of the queued FIFO view: public FIFO state, no seat's prompt. */
function spectatorFifoView(): Record<string, unknown> {
  const view = queuedFifoView();
  return { ...view, fifo: (view.fifo as { state: unknown }).state };
}

/** The queued FIFO view with one seat's change applied. */
function fifoViewWithSeat(position: number, change: (seat: Record<string, unknown>) => Record<string, unknown>) {
  const view = queuedFifoView();
  return {
    ...view,
    seats: (view.seats as Record<string, unknown>[]).map((seat, index) => (index === position ? change(seat) : seat)),
  };
}

/**
 * draft-core's own `filter_for_player` output for seat 0 of one FIFO pod, at
 * every status a session reaches. No session reaches `Abandoned`.
 */
const fifoViewsByStatus: Record<Exclude<DraftStatus, "Abandoned">, unknown> = recordedFifoViews;

/** `T` with every optional field present, every null replaced and every list holding an entry. */
type Populated<T> = T extends readonly (infer Entry)[] ? [Populated<Entry>]
  : T extends object ? { [K in keyof T]-?: Populated<NonNullable<T[K]>> }
  : T;

/**
 * A FIFO player view with every field its type names, optional ones included:
 * a field the type gains later does not compile here until it has a value, and
 * the rows below then try it missing and of another type. A string that starts
 * with `any-` is free text, or an id if `ANY_ID` matches it; every other string
 * is a member of a closed set.
 */
function populatedFifoView(): Populated<DraftPlayerViewFields & FifoPlayerDraftViewArm> {
  const printing: Populated<NonNullable<DraftPlayerViewFields["pool"][number]["printing"]>> = {
    set_code: "any-set", collector_number: "any-number", automatic_art_catalog_version: 1,
    finish: "any-finish", resolved_finish: "nonfoil",
  };
  const card: Populated<DraftPlayerViewFields["pool"][number]> = {
    instance_id: "any-card", name: "any-name", set_code: "any-set", collector_number: "any-number",
    rarity: "any-rarity", printing, colors: ["any-color"], cmc: 2, type_line: "any-type",
    land_kind: "nonland", draft_effect: "additional_pick",
  };
  const group: Populated<DraftPlayerViewFields["pool_groups"]["color_groups"][number]> = {
    kind: "blue", total: 1, cards: [{ card, count: 1, instance_ids: ["any-card"] }],
  };
  const prompt_id = { session_id: "any-session", seat: 0, generation: 1 };
  const progress = { completed_steps: 1, round_completed_steps: 1 };
  return {
    flow: "FifoAsync",
    fifo: {
      state: {
        session_id: "any-session",
        revision: 3,
        paused: { phase: "Review", reason: "PausedByHost" },
        review_clock: { target: { type: "Review", next_round: 1 }, state: { type: "Frozen", remaining_ms: 500 } },
      },
      progress,
      queue_count: 1,
      head: { pack_id: 1, opening_seat: 0, round: 0, original_size: 2 },
      prompt_id,
      requirements: { picks: 1, burns: 1 },
      effects: { card_instance_ids: ["any-card"], requirements: [{ picks: 2, burns: 0 }] },
      clock: { target: { type: "Pick", prompt_id }, state: { type: "Running", deadline_ms: 2000 } },
    },
    status: "Drafting",
    kind: "Premier",
    source: {
      type: "Set",
      data: {
        layout: {
          Chaos: {
            candidate_codes: ["any-set"], current_pack_code: "any-set",
            completed_own_pack_codes: ["any-set"], actual_set_codes: ["any-set"],
          },
        },
      },
    },
    launch_capability: "None",
    distribution: { SharedStackPiles: { pile_count: 1 } },
    commanders_required: 0,
    current_pack_number: 0,
    pick_number: 1,
    pass_direction: "Left",
    current_pack: [card],
    required_pick_count: 1,
    pick_selection_mode: "Direct",
    pool: [card],
    submitted_companion: "any-name",
    submitted_main_deck: ["any-name"],
    submitted_main_printings: [{ section: "main_deck", name: "any-name", count: 1, printing }],
    p2p_deck_submission: "NamesOnly",
    draft_effects: [card],
    pool_groups: {
      color_groups: [group],
      type_groups: [group],
      cmc_groups: [group],
      rarity_groups: [group],
      type_filter_options: ["creature"],
      color_filter_options: ["blue"],
      color_counts: { white: 0, blue: 1, black: 0, red: 0, green: 0 },
      workspace_capabilities: { rarity_group_order: ["rare"] },
      workspace_row_classification: {
        creature_instance_ids: ["any-card"], noncreature_instance_ids: ["any-card"],
      },
    },
    sealed_packs: [[card]],
    seats: [{
      fifo_progress: progress, seat_index: 0, display_name: "any-player", is_bot: false, connected: true,
      has_submitted_deck: false, pick_status: "Pending", active_pack_count: 1, drafted_card_count: 1,
      face_up_draft_cards: [card],
    }],
    cards_per_pack: 2,
    pack_sizes: [2],
    pack_set_codes: ["any-set"],
    pack_pick_steps: [2],
    pick_steps_per_pack: 2,
    pack_count: 2,
    min_deck_size: 40,
    addable_cards: ["any-name"],
    grantable_commander_fillers: [{ card_name: "any-name", max_copies: 1 }],
    draft_set_codes: ["any-set"],
    timer_remaining_ms: 1000,
    standings: [{
      seat_index: 0, display_name: "any-player", match_wins: 0, match_losses: 0, game_wins: 0, game_losses: 0,
    }],
    current_round: 0,
    next_pairing_round: 0,
    tournament_format: "Swiss",
    pod_policy: "Competitive",
    pick_clock: "Timed",
    post_draft_play: "TournamentPairings",
    deck_submission_open: false,
    pairings: [{
      round: 0, table: 0, seat_a: 0, name_a: "any-player", seat_b: 1, name_b: "any-player", match_id: "any-match",
      status: "Pending", winner_seat: 0, score_a: 2, score_b: 0,
    }],
    match_config: { match_type: "Bo3", loop_detection: { type: "Interactive" } },
    shared_stack: {
      main_stack_remaining: 1,
      total_cards: 2,
      active_seat: 0,
      active_pile: 0,
      piles: [{ index: 0, total: 1, revealed: [card], legality: [{ decision: "Decline", refusal: "NoGuaranteedCard" }] }],
      decisions: 1,
      history: [{ seat: 0, pile: 0, decision: "Take", pile_size: 1 }],
      forced_draw: card,
    },
    play_first_chooser: 0,
    draft_log: {
      visibility: "AllSeats",
      seats: [{
        seat_index: 0,
        packs: [{
          pack_number: 0,
          picks: [{
            pack_number: 0, pick_number: 0, pack_cards: [{ instance_id: "any-card", picked: true }],
            picked_instance_ids: ["any-card"],
          }],
        }],
      }],
      cards: { "any-card": card },
    },
  };
}

type PopulatedField = keyof ReturnType<typeof populatedFifoView>;
const populatedFields = Object.keys(populatedFifoView()) as PopulatedField[];

/** The paths a view may leave out. Every other field is required. */
const OPTIONAL_VIEW_PATHS = [
  /^(source|submitted_(companion|main_deck|main_printings)|p2p_deck_submission|sealed_packs|pack_sizes)$/,
  /^(pack_set_codes|pack_pick_steps|grantable_commander_fillers|draft_set_codes|pick_clock|post_draft_play)$/,
  /^(deck_submission_open|shared_stack|play_first_chooser|draft_log|match_config\.loop_detection)$/,
  /^draft_log\.cards\.any-card$/,
  /\.(land_kind|draft_effect|automatic_art_catalog_version|finish|resolved_finish)$/,
  /(?<!^submitted_main_printings\.0)\.printing$/,
];

/** The paths that may hold `null`. */
const NULLABLE_VIEW_PATHS = [
  /^(current_pack|sealed_packs|grantable_commander_fillers|draft_set_codes|timer_remaining_ms)$/,
  /^(shared_stack|play_first_chooser|draft_log|shared_stack\.forced_draw|shared_stack\.piles\.0\.legality\.0\.refusal)$/,
  /^fifo\.(head|prompt_id|effects|clock|state\.paused|state\.review_clock)$/,
  /^source\.data\.layout\.Chaos\.(current_pack_code|completed_own_pack_codes|actual_set_codes)$/,
  /^pairings\.0\.(winner_seat|score_a|score_b)$/,
  /^pool_groups\.workspace_capabilities\.rarity_group_order$/,
];

/** The strings a populated view holds in place of an id. */
const ANY_ID = /^any-(card|session|match)$/;

/** Ids core's `valid_draft_id` admits: 128 UTF-8 bytes of one to four a character, the characters next to its controls, and a format character. */
const VALID_IDS = ["x".repeat(128), "é".repeat(64), `${"語".repeat(42)}ab`, "😀".repeat(32), " ~\u00a0\u200b"];

/** Ids it refuses, the ends of both control ranges included, and one no Rust string can hold. */
const INVALID_IDS = [
  "", "x".repeat(129), "語".repeat(43), "a\u0000", "a\nb", "\u001fa", "a\u007f", "a\u0080", "a\u009f", "a\ud800",
];

/** The paths that hold a card name, never empty, and those that hold a card's other text. */
const NAME_PATH = /\.name$/;
const CARD_TEXT_PATH = /\.(set_code|collector_number|rarity|type_line|colors\.0)$/;

/** The number paths core declares `u32`, and those it declares `u64` or `usize`. Every other number is a `u8`. */
const U32_PATH = /(^timer_remaining_ms|\.(pack_id|decisions|max_copies)|^submitted_main_printings\.0\.count)$/;
const COUNT_PATHS = [
  /\.(revision|completed_steps|round_completed_steps|queue_count|picks|burns|generation|deadline_ms|remaining_ms)$/,
  /(^required_pick_count|^min_deck_size|\.drafted_card_count|\.total|^pool_groups\.(.*\.count|color_counts\.\w+))$/,
  /^shared_stack\.(main_stack_remaining|total_cards|history\.0\.pile_size)$/,
];

/** The numbers a rule between fields ties to a list of the same view, so they have no free largest value. */
const TIED_PATHS = [
  /^((draft_log\.)?seats\.0\.seat_index|distribution\.SharedStackPiles\.pile_count|play_first_chooser)$/,
  /^shared_stack\.(active_seat|active_pile|piles\.0\.index|history\.0\.(seat|pile))$/,
];

/** The largest number core can put at a path. */
function largestAt(path: string): number {
  if (U32_PATH.test(path)) return 2 ** 32 - 1;
  return COUNT_PATHS.some((count) => count.test(path)) ? Number.MAX_SAFE_INTEGER : 255;
}

const mayBeAbsent = (path: string) => OPTIONAL_VIEW_PATHS.some((optional) => optional.test(path));
const mayBeNull = (path: string) => NULLABLE_VIEW_PATHS.some((nullable) => nullable.test(path));

/** Every path at and below one, with the value it holds. */
function pathsFrom(path: string, value: unknown): [path: string, value: unknown][] {
  return [[path, value], ...(typeof value === "object" && value !== null
    ? Object.entries(value).flatMap(([key, child]) => pathsFrom(`${path}.${key}`, child))
    : [])];
}

/** The populated view as the wire carries it, with one path's value replaced; `undefined` leaves it out. */
function populatedViewWith(path: string, value: unknown): Record<string, unknown> {
  const view = JSON.parse(JSON.stringify(populatedFifoView())) as Record<string, unknown>;
  const keys = path.split(".");
  const last = keys.pop()!;
  const parent = keys.reduce((record, key) => record[key] as Record<string, unknown>, view);
  parent[last] = value;
  // The log keys a card by its id, so the key changes with it.
  if (path === "draft_log.cards.any-card.instance_id" && typeof value === "string") {
    (view.draft_log as Record<string, unknown>).cards = { [value]: parent };
  }
  return JSON.parse(JSON.stringify(view)) as Record<string, unknown>;
}

/** A frame as the wire carries it, with every id that `ids` matches replaced, record keys included. */
function withIds(frame: unknown, ids: RegExp, id: string): Record<string, unknown> {
  return JSON.parse(JSON.stringify(frame).replace(/"([^"\\]*)"/g, (text, held: string) =>
    (ids.test(held) ? JSON.stringify(id) : text))) as Record<string, unknown>;
}

/** Values of another type than the one a path holds. */
function valuesOfAnotherType(value: unknown): unknown[] {
  if (typeof value === "string") return [7, {}, ...(value.startsWith("any-") ? [] : ["any-other"])];
  if (typeof value === "number") return ["7", 1.5, -1];
  if (typeof value === "boolean") return ["true", 1];
  return Array.isArray(value) ? [{}, "any-list"] : [[], 7];
}

/**
 * Every fault of one top-level field: each required path missing, and each path
 * holding another type, a number beyond core's type for it, a prompt generation
 * core never issues, an id core refuses, or an unbounded text or color list.
 */
function faultsOf(field: PopulatedField): [path: string, value: unknown][] {
  return pathsFrom(field, populatedFifoView()[field]).flatMap(([path, value]) => [
    ...(mayBeAbsent(path) ? [] : [undefined]),
    // A finish is any JSON value.
    ...(path.endsWith(".finish") ? [] : [...(mayBeNull(path) ? [] : [null]), ...valuesOfAnotherType(value)]),
    ...(typeof value === "number" ? [largestAt(path) + 1] : []),
    ...(path.endsWith(".generation") ? [0] : []),
    ...(typeof value === "string" && ANY_ID.test(value) ? INVALID_IDS : []),
    ...(NAME_PATH.test(path) ? [""] : []),
    ...(NAME_PATH.test(path) || CARD_TEXT_PATH.test(path) ? ["x".repeat(257)] : []),
    ...(path.endsWith(".colors") ? [Array.from({ length: 17 }, () => "any-color")] : []),
  ].map((fault): [string, unknown] => [path, fault]));
}

describe("draftProtocol", () => {
  it("uses a locale-independent multiset fingerprint for deck submissions", () => {
    expect(deckSubmissionFingerprint(["Ångler", "Island", "Island"])).toBe(
      deckSubmissionFingerprint(["Island", "Ångler", "Island"]),
    );
  });

  describe("DRAFT_PROTOCOL_VERSION", () => {
    it("uses the generated draft protocol", () => {
      expect(DRAFT_PROTOCOL_VERSION).toBe(GENERATED_VERSION);
    });
  });

  describe("pool-group shape upgrade (v10 → v11)", () => {
    const card = {
      instance_id: "adept-1",
      name: "Adept",
      set_code: "TST",
      collector_number: "1",
      rarity: "common",
      colors: ["W"],
      cmc: 2,
      type_line: "Creature",
    };

    it("upgrades a v10 view: fills the rarity axis and the entry instance ids", () => {
      const msg = validateDraftMessage({
        type: "draft_state_update",
        view: {
          ...validDraftView,
          status: "Deckbuilding",
          draft_effects: [],
          seats: [],
          pool: [card],
          // v10 shape: no rarity_groups, entry without instance_ids
          pool_groups: {
            color_groups: [],
            type_groups: [{ kind: "creature", total: 1, cards: [{ card, count: 1 }] }],
            cmc_groups: [],
            color_counts: { white: 1, blue: 0, black: 0, red: 0, green: 0 },
          },
        },
      }) as { view: { pool_groups: {
        rarity_groups: unknown[];
        type_groups: Array<{ cards: Array<{ instance_ids: string[] }> }>;
        workspace_capabilities: { rarity_group_order: unknown };
        workspace_row_classification: {
          creature_instance_ids: unknown[];
          noncreature_instance_ids: unknown[];
        };
      } } };

      expect(msg.view.pool_groups.rarity_groups).toEqual([]);
      const upgraded = msg.view.pool_groups as unknown as {
        type_filter_options: unknown[];
        color_filter_options: unknown[];
      };
      expect(upgraded.type_filter_options).toEqual([]);
      expect(upgraded.color_filter_options).toEqual([]);
      expect(msg.view.pool_groups.type_groups[0].cards[0].instance_ids).toEqual(["adept-1"]);
      expect(msg.view.pool_groups.workspace_capabilities.rarity_group_order).toBeNull();
      expect(msg.view.pool_groups.workspace_row_classification.creature_instance_ids).toEqual([]);
      expect(msg.view.pool_groups.workspace_row_classification.noncreature_instance_ids).toEqual([]);
    });

    it("passes a v11 view through unchanged", () => {
      const entry = { card, count: 2, instance_ids: ["adept-1", "adept-2"] };
      const msg = validateDraftMessage({
        type: "draft_state_update",
        view: {
          ...validDraftView,
          status: "Deckbuilding",
          draft_effects: [],
          seats: [],
          pool: [card],
          pool_groups: {
            color_groups: [],
            type_groups: [{ kind: "creature", total: 2, cards: [entry] }],
            cmc_groups: [],
            rarity_groups: [{ kind: "common", total: 2, cards: [entry] }],
            color_counts: { white: 2, blue: 0, black: 0, red: 0, green: 0 },
            workspace_capabilities: {
              rarity_group_order: ["mythic", "rare", "uncommon", "common", "rarity_other"],
            },
            workspace_row_classification: {
              creature_instance_ids: ["adept-1", "adept-2"],
              noncreature_instance_ids: [],
            },
          },
        },
      }) as { view: { pool_groups: {
        rarity_groups: Array<{ cards: Array<{ instance_ids: string[] }> }>;
        type_groups: Array<{ cards: Array<{ instance_ids: string[] }> }>;
        workspace_capabilities: { rarity_group_order: string[] };
        workspace_row_classification: {
          creature_instance_ids: string[];
          noncreature_instance_ids: string[];
        };
      } } };

      expect(msg.view.pool_groups.type_groups[0].cards[0].instance_ids).toEqual([
        "adept-1",
        "adept-2",
      ]);
      expect(msg.view.pool_groups.rarity_groups[0].cards[0].instance_ids).toEqual([
        "adept-1",
        "adept-2",
      ]);
      expect(msg.view.pool_groups.workspace_capabilities.rarity_group_order).toEqual([
        "mythic",
        "rare",
        "uncommon",
        "common",
        "rarity_other",
      ]);
      expect(msg.view.pool_groups.workspace_row_classification.creature_instance_ids).toEqual([
        "adept-1",
        "adept-2",
      ]);
    });

    const validateNestedMetadata = (
      workspace_capabilities: unknown,
      workspace_row_classification: unknown,
    ) => validateDraftMessage({
      type: "draft_state_update",
      view: {
        ...validDraftView,
        draft_effects: [],
        seats: [],
        pool_groups: {
          color_groups: [],
          type_groups: [],
          cmc_groups: [],
          rarity_groups: [],
          workspace_capabilities,
          workspace_row_classification,
          color_counts: { white: 0, blue: 0, black: 0, red: 0, green: 0 },
        },
      },
    });

    it("preserves valid empty nested metadata", () => {
      const msg = validateNestedMetadata(
        { rarity_group_order: null },
        { creature_instance_ids: [], noncreature_instance_ids: [] },
      );
      expect(msg).toMatchObject({
        view: {
          pool_groups: {
            workspace_capabilities: { rarity_group_order: null },
            workspace_row_classification: {
              creature_instance_ids: [],
              noncreature_instance_ids: [],
            },
          },
        },
      });
    });

    it.each(["workspace_capabilities", "workspace_row_classification"] as const)(
      "defaults an independently absent legacy %s outer field",
      (field) => {
        const poolGroups = {
          color_groups: [],
          type_groups: [],
          cmc_groups: [],
          rarity_groups: [],
          workspace_capabilities: { rarity_group_order: null },
          workspace_row_classification: {
            creature_instance_ids: [],
            noncreature_instance_ids: [],
          },
          color_counts: { white: 0, blue: 0, black: 0, red: 0, green: 0 },
        };
        delete poolGroups[field];

        const msg = validateDraftMessage({
          type: "draft_state_update",
          view: { ...validDraftView, draft_effects: [], seats: [], pool_groups: poolGroups },
        });
        expect(msg).toMatchObject({
          view: {
            pool_groups: {
              workspace_capabilities: { rarity_group_order: null },
              workspace_row_classification: {
                creature_instance_ids: [],
                noncreature_instance_ids: [],
              },
            },
          },
        });
      },
    );

    it.each([
      ["null capabilities", null],
      ["scalar capabilities", "invalid"],
      ["array capabilities", []],
      ["empty capabilities", {}],
      ["missing rarity order", { other: [] }],
      ["non-array rarity order", { rarity_group_order: "common" }],
      ["invalid rarity kind", { rarity_group_order: ["legendary"] }],
      ["non-rarity group kind", { rarity_group_order: ["creature"] }],
      ["non-string rarity kind", { rarity_group_order: [1] }],
    ])("rejects %s", (_label, capabilities) => {
      expect(() => validateNestedMetadata(
        capabilities,
        { creature_instance_ids: [], noncreature_instance_ids: [] },
      )).toThrow();
    });

    it.each([
      ["null row classification", null],
      ["scalar row classification", "invalid"],
      ["array row classification", []],
      ["empty row classification", {}],
      ["missing creature ids", { noncreature_instance_ids: [] }],
      ["missing noncreature ids", { creature_instance_ids: [] }],
      ["non-array creature ids", { creature_instance_ids: "a", noncreature_instance_ids: [] }],
      ["non-array noncreature ids", { creature_instance_ids: [], noncreature_instance_ids: "a" }],
      ["non-string creature id", { creature_instance_ids: [1], noncreature_instance_ids: [] }],
      ["non-string noncreature id", { creature_instance_ids: [], noncreature_instance_ids: [1] }],
    ])("rejects %s", (_label, rows) => {
      expect(() => validateNestedMetadata(
        { rarity_group_order: null },
        rows,
      )).toThrow();
    });
  });

  describe("validateDraftMessage", () => {
    it.each([
      { type: "draft_suggest_lands", requestId: "request-1" },
      { type: "draft_suggest_lands_result", requestId: "request-1", lands: { Island: 17 } },
      { type: "draft_suggest_lands_rejected", requestId: "request-1", reason: "Deckbuilding is unavailable" },
    ])("accepts a strict v28 land-suggestion envelope", (message) => {
      expect(validateDraftMessage(message)).toEqual(message);
    });

    it.each(["deck", "seat", "seatIndex", "spells"])(
      "rejects surplus %s fields on every v28 land-suggestion envelope",
      (surplus) => {
        for (const message of [
          { type: "draft_suggest_lands", requestId: "request-1" },
          { type: "draft_suggest_lands_result", requestId: "request-1", lands: {} },
          { type: "draft_suggest_lands_rejected", requestId: "request-1", reason: "No workspace" },
        ]) {
          expect(() => validateDraftMessage({ ...message, [surplus]: "forbidden" })).toThrow();
        }
      },
    );

    it.each([
      { requestId: "" },
      { requestId: "x".repeat(257) },
      { requestId: 1 },
      { type: "draft_suggest_lands_result", requestId: "request-1", lands: { Unknown: 1 } },
      { type: "draft_suggest_lands_result", requestId: "request-1", lands: { Island: -1 } },
      { type: "draft_suggest_lands_result", requestId: "request-1", lands: { Island: 1.5 } },
      { type: "draft_suggest_lands_result", requestId: "request-1", lands: { Island: Number.NaN } },
      { type: "draft_suggest_lands_result", requestId: "request-1", lands: { Island: 1001 } },
    ])("rejects invalid v28 land-suggestion data", (message) => {
      expect(() => validateDraftMessage({ type: "draft_suggest_lands", ...message })).toThrow();
    });

    it("rejects inherited, symbol, and non-enumerable v28 envelope fields", () => {
      const inherited = Object.create({ requestId: "request-1" });
      inherited.type = "draft_suggest_lands";
      const symbolKey = Symbol("surplus");
      const symbol = { type: "draft_suggest_lands", requestId: "request-1", [symbolKey]: true };
      const nonEnumerable = { type: "draft_suggest_lands", requestId: "request-1" };
      Object.defineProperty(nonEnumerable, "spells", { value: [], enumerable: false });
      expect(() => validateDraftMessage(inherited)).toThrow();
      expect(() => validateDraftMessage(symbol)).toThrow();
      expect(() => validateDraftMessage(nonEnumerable)).toThrow();
    });

    it("accepts only versioned, token-bound draft leave messages", () => {
      expect(validateDraftMessage({
        type: "draft_leave",
        draftProtocolVersion: DRAFT_PROTOCOL_VERSION,
        draftToken: "seat-token",
      })).toMatchObject({ type: "draft_leave", draftToken: "seat-token" });
      expect(validateDraftMessage({
        type: "draft_leave_ack",
        draftProtocolVersion: DRAFT_PROTOCOL_VERSION,
        draftToken: "seat-token",
      })).toMatchObject({ type: "draft_leave_ack", draftToken: "seat-token" });
      expect(() => validateDraftMessage({
        type: "draft_leave",
        draftProtocolVersion: DRAFT_PROTOCOL_VERSION - 1,
        draftToken: "seat-token",
      })).toThrow("Invalid draft leave message");
    });

    it("accepts valid draft_join message", () => {
      const msg = validateDraftMessage({
        type: "draft_join",
        displayName: "Alice",
        draftProtocolVersion: DRAFT_PROTOCOL_VERSION,
      });
      expect(msg.type).toBe("draft_join");
    });

    it("accepts valid draft_pick message", () => {
      const msg = validateDraftMessage({ type: "draft_pick", cardInstanceIds: ["card-001"] });
      expect(msg).toMatchObject({ type: "draft_pick", cardInstanceIds: ["card-001"] });
    });

    // CR 903.13b: a Commander pod's pick step is two cards, and an odd pack's
    // final step is one. The wire bound is therefore a RANGE — a `=== 2` check
    // would reject every CR 905.1a kind, and a `=== 1` check every Commander
    // step.
    it("accepts a two-card draft_pick step", () => {
      const msg = validateDraftMessage({
        type: "draft_pick",
        cardInstanceIds: ["card-001", "card-002"],
      });
      expect(msg).toMatchObject({
        type: "draft_pick",
        cardInstanceIds: ["card-001", "card-002"],
      });
    });

    it.each([
      { cardInstanceIds: undefined },
      { cardInstanceIds: null },
      { cardInstanceIds: {} },
      { cardInstanceIds: "card-001" },
      { cardInstanceIds: [] },
      { cardInstanceIds: ["card-001", "card-002", "card-003"] },
      { cardInstanceIds: ["card-001", "card-001"] },
      { cardInstanceIds: [null] },
      { cardInstanceIds: ["card-001", 7] },
      { cardInstanceIds: [""] },
      { cardInstanceIds: ["x".repeat(257)] },
    ])("rejects malformed draft_pick payloads", (payload) => {
      expect(() => validateDraftMessage({ type: "draft_pick", ...payload })).toThrow(
        "Invalid draft pick",
      );
    });

    // ── draft_pile_decision: the shared-stack turn's wire bound ───────
    //
    // A TRANSPORT bound, not a legality check. `validatePileDecision` cannot
    // see a session, so the only refusals owed here are the ones a payload
    // alone can earn: a pile index outside the mirrored `MAX_SHARED_STACK_PILES`
    // ceiling, and a decision outside the two the axis defines. Whether the
    // named pile is the cursor, and whether this seat may decide at all, is
    // `shared_stack::refusal_for`'s answer inside the engine.

    it.each([
      ["Take", 0],
      ["Decline", 0],
      ["Take", 2],
      ["Decline", 2],
    ] as const)("accepts a %s on pile %i", (decision, pile) => {
      expect(validateDraftMessage({ type: "draft_pile_decision", pile, decision })).toEqual({
        type: "draft_pile_decision",
        pile,
        decision,
      });
    });

    it.each([
      { pile: 3, decision: "Take" },
      { pile: 255, decision: "Take" },
      { pile: -1, decision: "Decline" },
      { pile: 1.5, decision: "Take" },
      { pile: "0", decision: "Take" },
      { pile: undefined, decision: "Take" },
      { pile: null, decision: "Take" },
      { pile: Number.NaN, decision: "Take" },
    ])("rejects an out-of-range pile index", (payload) => {
      expect(() => validateDraftMessage({ type: "draft_pile_decision", ...payload })).toThrow(
        "Invalid pile decision: pile must be an integer",
      );
    });

    it.each([
      { pile: 0, decision: "take" },
      { pile: 0, decision: "Pass" },
      { pile: 0, decision: "" },
      { pile: 0, decision: 1 },
      { pile: 0, decision: undefined },
      { pile: 0, decision: ["Take"] },
    ])("rejects a decision outside the two-member axis", (payload) => {
      expect(() => validateDraftMessage({ type: "draft_pile_decision", ...payload })).toThrow(
        "Invalid pile decision: decision must be one of",
      );
    });

    // ── draft_submit_deck: the CR 903.3 designation's wire bound ──────
    //
    // This suite is the ONLY one in client/src that runs
    // `validateDraftMessage` at all, so every claim about the new validator's
    // bound is owed here and nowhere else. The P2P host-seam suite invokes
    // `handleGuestMessage` directly and never reaches this code.

    it("accepts a deck submission carrying a designation", () => {
      const msg = validateDraftMessage({
        type: "draft_submit_deck",
        submissionId: "submission-1",
        mainDeck: ["Plains", "Island"],
        commanders: ["Kenrith, the Returned King"],
      });
      expect(msg).toMatchObject({
        type: "draft_submit_deck",
        mainDeck: ["Plains", "Island"],
        commanders: ["Kenrith, the Returned King"],
      });
    });

    // CR 702.124h designates two legendary CARDS, and CR 903.13e's filler case
    // is two copies of ONE name — so a distinctness check would wrongly refuse
    // a legal payload. Neither landed sibling's form (`[0] === [1]`, or
    // `new Set(...).size`) may be copied into `validateSubmitDeck`, and this is
    // the row that pins it.
    it("accepts two designations with the same name", () => {
      const msg = validateDraftMessage({
        type: "draft_submit_deck",
        submissionId: "submission-1",
        mainDeck: ["The Prismatic Piper", "The Prismatic Piper"],
        commanders: ["The Prismatic Piper", "The Prismatic Piper"],
      });
      expect(msg).toMatchObject({
        commanders: ["The Prismatic Piper", "The Prismatic Piper"],
      });
    });

    // THE FLOOR IS 0, and this is the only instrument in the phase that reds
    // on a floor of 1. CR 903.1 scopes the commander designation to the
    // Commander variant, and a P2P host pod is `Exclude<DraftKind, "Quick">` —
    // Premier, Traditional and Sealed all submit `commanders: []`. Copying
    // `validatePick`'s middle disjunct (`length === 0`) here would refuse every
    // one of those submissions, and `draftPeerSession`'s decode `.catch` would
    // drop the refusal silently. Assert on the RETURNED VALUE, not merely that
    // nothing threw: `[]` must be neither refused nor defaulted into a name.
    // CR 702.139a: the optional companion is a card name, null, or absent. A
    // long name is a name, not an instance id, so no instance-id bound applies.
    it.each([
      ["a name", "Lurrus of the Dream-Den"],
      ["a long name", `Lurrus ${"x".repeat(300)}`],
      ["null", null],
    ])("accepts a deck submission whose companion is %s", (_label, companion) => {
      const msg = validateDraftMessage({
        type: "draft_submit_deck",
        submissionId: "submission-1",
        mainDeck: ["Plains"],
        commanders: [],
        companion,
      });
      expect(msg).toMatchObject({ type: "draft_submit_deck", companion });
    });

    it.each([7, "", "   ", ["Lurrus of the Dream-Den"], {}])(
      "rejects a deck submission whose companion is %j",
      (companion) => {
        expect(() =>
          validateDraftMessage({
            type: "draft_submit_deck",
            submissionId: "submission-1",
            mainDeck: ["Plains"],
            commanders: [],
            companion,
          }),
        ).toThrow("companion must be a non-empty string or null");
      },
    );

    it("accepts an empty designation and returns it empty", () => {
      const msg = validateDraftMessage({
        type: "draft_submit_deck",
        submissionId: "submission-1",
        mainDeck: ["Plains", "Island"],
        commanders: [],
      });
      expect(msg).toMatchObject({ type: "draft_submit_deck", commanders: [] });
    });

    it.each([
      undefined,
      [{ section: "main_deck", name: "Plains", count: 1, printing: { set_code: "lea", collector_number: "001" } }],
    ])("accepts an optional owner art sidecar on P2P submissions: %j", (printings) => {
      const input = {
        type: "draft_submit_deck", submissionId: "owner-1",
        mainDeck: ["Plains", "Island"], commanders: ["Plains"],
        ...(printings === undefined ? {} : { printings }),
      };
      expect(validateDraftMessage(input)).toEqual(input);
      expect(() => validateDraftMessage({ ...input, submissionId: undefined }))
        .toThrow("Invalid deck submission: submissionId");
      expect(() => validateDraftMessage({ ...input, commanders: undefined }))
        .toThrow("Invalid deck submission: commanders");
    });

    it.each([
      { commanders: undefined },
      { commanders: null },
      { commanders: {} },
      { commanders: "Kenrith, the Returned King" },
      // Over the bound of 2 (CR 702.124g). Written as a literal three-name
      // array, the way this file's landed `draft_pick` sweep writes every
      // over-bound payload: the bound is module-private in `draftProtocol.ts`
      // and this suite imports no constant. If the bound ever moves, this row
      // goes stale LOUDLY — a third name becomes legal and `toThrow` finds no
      // throw.
      { commanders: ["Kenrith", "Gyruda", "Ludevic"] },
      { commanders: [null] },
      { commanders: ["Kenrith", 7] },
      { commanders: [""] },
      { commanders: ["x".repeat(257)] },
    ])("rejects malformed draft_submit_deck payloads", (payload) => {
      expect(() =>
        validateDraftMessage({
          type: "draft_submit_deck",
          submissionId: "submission-1",
          mainDeck: ["Plains"],
          ...payload,
        }),
      ).toThrow("Invalid deck submission: commanders");
    });

    // v14's `submissionId` and v17's `commanders` are independent required
    // fields on this one message. Each half carries the OTHER field valid, so
    // neither refusal can be satisfied by the other's guard firing first.
    it("requires a stable identifier on a deck submission", () => {
      expect(validateDraftMessage({
        type: "draft_submit_deck",
        submissionId: "submission-1",
        mainDeck: ["Island"],
        commanders: [],
      })).toMatchObject({ type: "draft_submit_deck", submissionId: "submission-1" });
      expect(() => validateDraftMessage({
        type: "draft_submit_deck",
        mainDeck: ["Island"],
        commanders: [],
      })).toThrow("Invalid deck submission: submissionId");
    });

    it("accepts a Tournament room loop detection and refuses an unknown one", () => {
      const binding = {
        podId: "pod", matchId: "match", round: 1, sessionKey: crypto.randomUUID(),
        lease: crypto.randomUUID(), nonce: crypto.randomUUID(), revision: 0, matchAuthoritySeat: 0,
      };
      const room = {
        route: "OrdinaryLimited", roomCode: "ABCDE", lifetime: crypto.randomUUID(), minimumDeckSize: 40,
        hostEndpoint: { roomId: `draft-endpoint-${crypto.randomUUID()}`, proofKey: crypto.randomUUID() },
        match: binding, gameToPod: [0, 1], podToGame: { 0: 0, 1: 1 },
      };
      const launch = (loopDetection: { type: string }) => ({
        type: "HumanGuest", matchId: "match", round: 1, matchRoomCode: "ABCDE", matchHostPeerId: "ABCDE",
        localSeat: 1, opponentSeat: 0, opponentName: "Host", binding,
        matchConfig: { match_type: "Bo1", loop_detection: loopDetection },
        localDeck: { main_deck: ["Forest"], sideboard: [], commander: [] },
        roomAdmission: { binding: room, credential: crypto.randomUUID() },
      });
      expect(() => validateDraftMessage({
        type: "draft_match_start", launch: launch({ type: "Tournament" }),
      })).not.toThrow();
      expect(() => validateDraftMessage({
        type: "draft_match_start", launch: launch({ type: "Unknown" }),
      })).toThrow("Invalid room loop detection");
    });

    it("rejects a reserved launch without its match binding during wire validation", () => {
      const binding = {
        podId: "pod", matchId: "match", round: 1, sessionKey: crypto.randomUUID(),
        lease: crypto.randomUUID(), nonce: crypto.randomUUID(), revision: 0, matchAuthoritySeat: 0,
      };
      const launch = {
        type: "HumanGuest", matchId: "match", round: 1, matchRoomCode: "ABCDE", matchHostPeerId: "ABCDE",
        localSeat: 1, opponentSeat: 0, opponentName: "Host", binding, matchConfig: { match_type: "Bo1" },
        localDeck: { main_deck: ["Forest"], sideboard: [], commander: [] },
      };
      const room = {
        route: "OrdinaryLimited", roomCode: "ABCDE", lifetime: crypto.randomUUID(), minimumDeckSize: 40,
        hostEndpoint: { roomId: `draft-endpoint-${crypto.randomUUID()}`, proofKey: crypto.randomUUID() },
        match: binding, gameToPod: [0, 1], podToGame: { 0: 0, 1: 1 },
      };
      const reserved = {
        ...launch, roomAdmission: { binding: room, credential: crypto.randomUUID() },
      };
      expect(validateDraftMessage({ type: "draft_match_start", launch: reserved })).toMatchObject({ launch: reserved });
      expect(validateDraftMessage({ type: "draft_match_start", launch })).toMatchObject({ launch });
      for (const credential of ["x".repeat(36), reserved.roomAdmission.credential + "\n",
        `${reserved.roomAdmission.credential.slice(0, 14)}3${reserved.roomAdmission.credential.slice(15)}`]) {
        expect(() => validateDraftMessage({
          type: "draft_match_start", launch: { ...reserved, roomAdmission: { binding: room, credential } },
        })).toThrow("room admission");
      }
      for (const key of ["sessionKey", "lease", "nonce"]) {
        const malformed = { ...binding, [key]: "x".repeat(36) };
        expect(() => validateDraftMessage({
          type: "draft_match_start", launch: { ...reserved, binding: malformed,
            roomAdmission: { ...reserved.roomAdmission, binding: { ...room, match: malformed } } },
        })).toThrow("room admission");
      }
      expect(() => validateDraftMessage({
        type: "draft_match_start",
        launch: { ...reserved, roomAdmission: { ...reserved.roomAdmission, binding: { ...room, match: undefined } } },
      })).toThrow("room match binding");
      for (const badRoom of [
        { ...room, podToGame: { 0: 1, 1: 0 } },
        { ...room, podToGame: { 0: 0, 1: 1, 2: 1 } },
        { ...room, hostEndpoint: undefined },
        { ...room, hostEndpoint: { ...room.hostEndpoint, proofKey: "x".repeat(36) } },
        { ...room, lifetime: "x".repeat(36) },
      ]) {
        expect(() => validateDraftMessage({
          type: "draft_match_start",
          launch: { ...reserved, roomAdmission: { ...reserved.roomAdmission, binding: badRoom } },
        })).toThrow("room admission");
      }
      expect(() => validateDraftMessage({
        type: "draft_match_start",
        launch: { ...reserved, roomAdmission: { ...reserved.roomAdmission, registrations: [null, null] } },
      })).toThrow("guest admission");
      const deck = launch.localDeck;
      const host = {
        ...launch, type: "HumanHost", localSeat: 0, opponentSeat: 1,
        deckPayload: { player: deck, opponent: deck, ai_decks: [] },
      };
      const printing = { set_code: "m21", collector_number: "274", finish: { foil: "standard" } };
      const registration = {
        main_slots: [{ kind: "physical", name: "Forest", printing }],
        sideboard: [{ name: "Island", printing: null }],
        companion_index: null,
      };
      const launchWithRegistration = (entry: unknown) => ({
        type: "draft_match_start",
        launch: { ...host, roomAdmission: { binding: room, guestVerifier: "a".repeat(64), registrations: [entry, null] } },
      });
      expect(validateDraftMessage(launchWithRegistration(registration))).toMatchObject({ type: "draft_match_start" });
      for (const malformed of [42, { ...printing, set_code: 42 }, { ...printing, collector_number: null },
        { ...printing, automatic_art_catalog_version: 256 }, { ...printing, finish: new Uint8Array([1]) }]) {
        expect(() => validateDraftMessage(launchWithRegistration({
          ...registration, main_slots: [{ kind: "physical", name: "Forest", printing: malformed }],
        }))).toThrow("accepted room printing");
      }
      expect(() => validateDraftMessage(launchWithRegistration({
        ...registration, sideboard: [{ name: "Island", printing: 42 }],
      }))).toThrow("accepted room printing");
      expect(() => validateDraftMessage(launchWithRegistration({
        ...registration, main_slots: [{ kind: "virtual", name: "Forest" }],
      }))).toThrow("accepted room main slot");
    });

    it("rejects a malformed deck acknowledgement before it can clear an outbox", () => {
      expect(() => validateDraftMessage({
        type: "draft_deck_submit_ack",
        submissionId: "submission-1",
      })).toThrow("Invalid draft deck acknowledgement");
      expect(() => validateDraftMessage({
        type: "draft_deck_submit_ack",
        view: validDraftView,
      })).toThrow("Invalid deck acknowledgement");
    });


    it("accepts a draft-effect pick message", () => {
      const msg = validateDraftMessage({
        type: "draft_pick_with_draft_effect",
        effectCardInstanceId: "cogwork-1",
        cardInstanceIds: ["card-001", "card-002"],
      });
      expect(msg).toMatchObject({
        type: "draft_pick_with_draft_effect",
        effectCardInstanceId: "cogwork-1",
        cardInstanceIds: ["card-001", "card-002"],
      });
    });

    it.each([
      { effectCardInstanceId: null, cardInstanceIds: ["card-001", "card-002"] },
      { effectCardInstanceId: {}, cardInstanceIds: ["card-001", "card-002"] },
      { effectCardInstanceId: "", cardInstanceIds: ["card-001", "card-002"] },
      { effectCardInstanceId: "x".repeat(257), cardInstanceIds: ["card-001", "card-002"] },
      { effectCardInstanceId: "cogwork-1", cardInstanceIds: null },
      { effectCardInstanceId: "cogwork-1", cardInstanceIds: {} },
      { effectCardInstanceId: "cogwork-1", cardInstanceIds: ["card-001"] },
      { effectCardInstanceId: "cogwork-1", cardInstanceIds: ["card-001", "card-002", "card-003"] },
      { effectCardInstanceId: "cogwork-1", cardInstanceIds: ["card-001", "card-001"] },
      { effectCardInstanceId: "cogwork-1", cardInstanceIds: [null, "card-002"] },
      { effectCardInstanceId: "cogwork-1", cardInstanceIds: ["x".repeat(257), "card-002"] },
    ])("rejects malformed draft-effect pick payloads", (payload) => {
      expect(() => validateDraftMessage({
        type: "draft_pick_with_draft_effect",
        ...payload,
      })).toThrow("Invalid draft-effect pick");
    });

    it("accepts valid draft_welcome message", () => {
      const msg = validateDraftMessage({
        type: "draft_welcome",
        draftProtocolVersion: DRAFT_PROTOCOL_VERSION,
        draftToken: "token-123",
        seatIndex: 3,
        view: validDraftView,
        draftCode: "draft-abc",
        workspaceState: validWorkspace,
      });
      expect(msg.type).toBe("draft_welcome");
    });

    it.each([undefined, null, "Commander", "Unknown"])(
      "rejects a missing or unknown launch capability at protocol v25",
      (launch_capability) => {
        expect(() => validateDraftMessage({
          type: "draft_state_update",
          view: { launch_capability },
        })).toThrow("launch_capability must be a known capability");
      },
    );

    /**
     * THE v30 FIELDS USED TO CROSS THE BOUNDARY ON A CAST.
     *
     * `normalizeDraftPlayerView` validated a handful of named fields and then
     * spread the rest of the frame through `as unknown as DraftPlayerView`. A
     * cast is not a check: `distribution`, `shared_stack` and
     * `play_first_chooser` arrived with their declared TypeScript shape and none
     * of their content, straight into the store and the renderer.
     *
     * The rows below are the malformed and unknown NESTED values specifically --
     * a bad tag, an unknown enum member several levels down, a frame that
     * contradicts itself -- because the outer field being an object was the part
     * the old code effectively did check by accident.
     */
    it.each([
      ["an unknown distribution name", { distribution: "RochesterDraft" }],
      ["a distribution that is not a string or object", { distribution: 3 }],
      ["a tagged distribution with an unknown variant", { distribution: { GridDraft: {} } }],
      ["a tagged distribution carrying a second key", {
        distribution: { SharedStackPiles: { pile_count: 3 }, AllAtOnce: {} },
      }],
      ["a pile count past a u8", {
        distribution: { SharedStackPiles: { pile_count: 256 } },
      }],
      ["a negative pile count", {
        distribution: { SharedStackPiles: { pile_count: -1 } },
      }],
    ])("rejects %s at protocol v30", (_label, overrides) => {
      expect(() => validateDraftMessage({
        type: "draft_state_update",
        view: { ...validDraftView, ...overrides },
      })).toThrow(/Invalid draft message/);
    });

    // A peer's view names the deck workspace's additions, which the engine's
    // policy and analysis read in full: a guest bounds the lists and every name.
    describe("the deck workspace's addition lists", () => {
      const name = (length: number) => "N".repeat(length);
      const grant = (card_name: string, max_copies = 2) => ({ card_name, max_copies });
      const viewWith = (overrides: Record<string, unknown>) => validateDraftMessage({
        type: "draft_state_update",
        view: { ...validDraftView, ...overrides },
      }) as Extract<DraftP2PMessage, { type: "draft_state_update" }>;

      it("keeps lists at their caps, an empty addable list, and absent grants absent", () => {
        const addable = Array.from({ length: 1011 }, (_, index) => `Card ${index}`);
        const grants = Array.from({ length: 16 }, (_, index) => grant(`Filler ${index}`));
        const accepted = viewWith({
          addable_cards: [...addable.slice(0, 1010), name(256)],
          grantable_commander_fillers: grants,
        });
        expect(accepted.view.addable_cards).toHaveLength(1011);
        expect(accepted.view.addable_cards.at(-1)).toHaveLength(256);
        expect(accepted.view.grantable_commander_fillers).toEqual(grants);
        expect(viewWith({ grantable_commander_fillers: null }).view.grantable_commander_fillers).toBeNull();
        const bare = viewWith({}).view;
        expect(bare.addable_cards).toEqual([]);
        expect("grantable_commander_fillers" in bare).toBe(false);
      });

      // Review F1: every engine view publishes `addable_cards`, and the deck
      // builder reads it as it renders, so a frame without it never installs.
      it("rejects a view without its addable names", () => {
        const { addable_cards: _omitted, ...withoutAddables } = validDraftView;
        for (const type of ["draft_state_update", "draft_welcome", "draft_pick_ack"] as const) {
          expect(() => validateDraftMessage({
            type,
            view: withoutAddables,
            ...(type === "draft_welcome" ? { workspaceState: null } : {}),
          })).toThrow("Invalid draft message: addable_cards must be an array of at most 1011 entries");
        }
        expect(() => validateDraftMessage({
          type: "draft_state_update",
          view: { ...validDraftView, addable_cards: null },
        })).toThrow(/addable_cards/);
      });

      it.each([
        ["more addable names than any view carries", {
          addable_cards: Array.from({ length: 1012 }, (_, index) => `Card ${index}`),
        }],
        ["an addable name longer than any card name", { addable_cards: ["Island", name(257)] }],
        ["an empty addable name", { addable_cards: [""] }],
        ["a non-string addable name", { addable_cards: [7] }],
        ["addable cards that are not an array", { addable_cards: "Island" }],
        ["more grants than any view carries", {
          grantable_commander_fillers: Array.from({ length: 17 }, (_, index) => grant(`Filler ${index}`)),
        }],
        ["a granted name longer than any card name", { grantable_commander_fillers: [grant(name(257))] }],
        ["a grant without a cap", { grantable_commander_fillers: [{ card_name: "Faceless One" }] }],
        ["a grant with a negative cap", { grantable_commander_fillers: [grant("Faceless One", -1)] }],
        ["a grant that is not an object", { grantable_commander_fillers: ["Faceless One"] }],
      ])("rejects %s", (_label, overrides) => {
        expect(() => viewWith(overrides)).toThrow(/Invalid draft message/);
      });

      it("matches the engine's caps", () => {
        const types = repoFile("crates/draft-core/src/types.rs");
        const custom = Number(/pub const MAX_CUSTOM_ADDABLE_CARDS: usize = (\d+);/.exec(types)?.[1]);
        expect(/pub const MAX_VIEW_ADDABLE_CARDS: usize = STANDARD_BASIC_LANDS\.len\(\) \+ MAX_CUSTOM_ADDABLE_CARDS;/
          .test(types)).toBe(true);
        const basics = /pub const STANDARD_BASIC_LANDS: &\[&str\] = &\[([^\]]*)\];/
          .exec(repoFile("crates/draft-core/src/validation.rs"))?.[1].match(/"[^"]+"/g)?.length;
        // The accepted list above holds exactly this many names, and one more is refused.
        expect(custom + Number(basics)).toBe(1011);
        expect(Number(/pub const MAX_VIEW_GRANTABLE_COMMANDER_FILLERS: usize = (\d+);/
          .exec(repoFile("crates/draft-core/src/view.rs"))?.[1])).toBe(16);
        expect(Number(/pub const MAX_DECK_CARD_NAME_LEN: usize = (\d+);/
          .exec(repoFile("crates/engine/src/types/card_printing.rs"))?.[1])).toBe(256);
      });
    });

    it.each([
      ["a shared stack that is not an object", { shared_stack: 7 }],
      ["shared-stack piles that are not an array", {
        shared_stack: { ...validSharedStack, piles: {} },
      }],
      ["a negative seat index", {
        shared_stack: { ...validSharedStack, active_seat: -1 },
      }],
      ["an unknown decision in a pile's legality", {
        distribution: { SharedStackPiles: { pile_count: 1 } },
        shared_stack: {
          ...validSharedStack,
          history: [],
          piles: [{ index: 0, total: 1, revealed: [], legality: [{ decision: "Burn", refusal: null }] }],
        },
      }],
      ["an unknown refusal in a pile's legality", {
        distribution: { SharedStackPiles: { pile_count: 1 } },
        shared_stack: {
          ...validSharedStack,
          history: [],
          piles: [{
            index: 0,
            total: 1,
            revealed: [],
            legality: [{ decision: "Take", refusal: "NotYourTurn" }],
          }],
        },
      }],
      ["a revealed prefix longer than the pile it belongs to", {
        distribution: { SharedStackPiles: { pile_count: 1 } },
        shared_stack: {
          ...validSharedStack,
          history: [],
          piles: [{
            index: 0,
            total: 1,
            // Well-formed CARDS, so the length check is what fires here rather
            // than the card-shape check catching it first for another reason.
            revealed: [
              { instance_id: "a", name: "Ponder" },
              { instance_id: "b", name: "Opt" },
            ],
            legality: [],
          }],
        },
      }],
      ["a revealed card with no instance id", {
        distribution: { SharedStackPiles: { pile_count: 1 } },
        shared_stack: {
          ...validSharedStack,
          history: [],
          piles: [{ index: 0, total: 1, revealed: [{ name: "Ponder" }], legality: [] }],
        },
      }],
      // An OBJECT missing `instance_id`, not a string: a string was already
      // refused by the old "is it an object" check, so that row pinned nothing
      // the card validation added.
      // The schema the reducer could never have produced. Each of these looks
      // locally plausible and is refused on a rule the engine states elsewhere.
      ["a zero pile count, which `piles_needed` refuses outright", {
        distribution: { SharedStackPiles: { pile_count: 0 } },
      }],
      ["a declared pile count that disagrees with the published piles", {
        distribution: { SharedStackPiles: { pile_count: 2 } },
        shared_stack: validSharedStack,
      }],
      // THE COUNTEREXAMPLES THE INTEGER BOUND ADMITTED. Every value below fits
      // a u8 comfortably; what makes each impossible is this frame's own
      // cardinality -- two seats and three piles.
      ["an active seat past the frame's seat count", {
        shared_stack: { ...validSharedStack, active_seat: 2 },
      }],
      ["an active pile past the declared pile count", {
        shared_stack: { ...validSharedStack, active_pile: 3 },
      }],
      ["a decision counter past a u32", {
        shared_stack: { ...validSharedStack, decisions: 4294967296 },
      }],
      ["a history record addressing a seat the frame does not have", {
        shared_stack: {
          ...validSharedStack,
          history: [{ seat: 2, pile: 0, decision: "Decline", pile_size: 2 }],
        },
      }],
      ["a history record addressing a pile the frame does not have", {
        shared_stack: {
          ...validSharedStack,
          history: [{ seat: 0, pile: 3, decision: "Decline", pile_size: 2 }],
        },
      }],
      ["a play-first chooser past the frame's seat count", { play_first_chooser: 2 }],
      // `seat_index` is the address the CLIENT resolves seats through -- whose
      // turn it is, the React key, the local-seat test, the kick target. Two
      // seats sharing one makes them answer to the same address, which is the
      // defect the pile-index rule refuses and this one closes for seats.
      ["duplicate seat indices, which would make two seats share an address", {
        seats: [winstonSeat(0), { ...winstonSeat(1), seat_index: 0 }],
      }],
      ["a seat index that is not its own position", {
        seats: [winstonSeat(1), winstonSeat(0)],
      }],
      // The seat count is the authority for seat references, and it carries no
      // ceiling of its own -- so the `u8` bound has to survive alongside it. A
      // frame publishing 300 seats must still not name seat 280: the engine's
      // `active_seat` is a `u8` and could never hold it.
      ["a seat reference past a u8, however many seats the frame publishes", {
        seats: Array.from({ length: 300 }, (_, i) => winstonSeat(i)),
        shared_stack: { ...validSharedStack, active_seat: 280 },
      }],
      ["a pile index that is not its own position", {
        distribution: { SharedStackPiles: { pile_count: 1 } },
        shared_stack: {
          ...validSharedStack,
          history: [],
          piles: [{ index: 1, total: 1, revealed: [], legality: [] }],
        },
      }],
      ["duplicate pile indices, which would make two piles share an address", {
        distribution: { SharedStackPiles: { pile_count: 2 } },
        shared_stack: {
          ...validSharedStack,
          history: [],
          piles: [
            { index: 0, total: 1, revealed: [], legality: [] },
            { index: 0, total: 1, revealed: [], legality: [] },
          ],
        },
      }],
      ["a forced draw with no instance id", {
        shared_stack: { ...validSharedStack, forced_draw: { name: "Ponder" } },
      }],
      ["a forced draw whose name is not a string", {
        shared_stack: {
          ...validSharedStack,
          forced_draw: { instance_id: "drawn-1", name: 7 },
        },
      }],
      ["an unknown decision in the public history", {
        shared_stack: {
          ...validSharedStack,
          history: [{ seat: 0, pile: 0, decision: "Shuffle", pile_size: 2 }],
        },
      }],
      ["a play-first chooser that is not a seat index", { play_first_chooser: "seat-1" }],
      ["a fractional play-first chooser", { play_first_chooser: 1.5 }],
      // A live pile turn beside a distribution that deals no piles. This is the
      // frame that used to SKIP every shared-stack rule while still rendering
      // the pile table, because the client keys that surface on
      // `view.shared_stack` alone.
      ["a shared stack beside a distribution that deals no piles", {
        distribution: "PickAndPass",
        shared_stack: validSharedStack,
      }],
    ])("rejects %s at protocol v30", (_label, overrides) => {
      expect(() => validateDraftMessage({
        type: "draft_state_update",
        view: { ...validWinstonView, ...overrides },
      })).toThrow(/Invalid draft message/);
    });

    /**
     * REQUIRED, and pinned ON THE REQUIREMENT.
     *
     * `history` and `forced_draw` carry no `skip_serializing_if` in
     * `draft-core::view`, so every real frame has both — `forced_draw` as
     * `null` when the viewer drew nothing. Defaulting them on absence turned a
     * truncated frame into a plausible one: a missing history read as "no
     * decisions yet".
     *
     * These assert the SPECIFIC message rather than "some refusal", because
     * both absences are also caught a line or two later by adjacent narrowings
     * — the array check for `history`, and `undefined` reaching the card
     * validator for `forced_draw`. A row matching only `/Invalid draft message/`
     * therefore stayed green with the requirement deleted, which is exactly how
     * this was measured to be pinning nothing.
     */
    it.each([
      ["history", (({ history: _h, ...rest }) => rest)(validSharedStack)],
      ["forced_draw", (({ forced_draw: _f, ...rest }) => rest)(validSharedStack)],
    ])("rejects a shared stack with no %s, naming it as required", (field, shared_stack) => {
      expect(() => validateDraftMessage({
        type: "draft_state_update",
        view: { ...validWinstonView, shared_stack },
      })).toThrow(`shared_stack.${field} is required`);
    });

    /**
     * The paired positive, and the reason the rows above discriminate: a
     * well-formed shared-stack frame with every nested shape populated must
     * still pass. Without this, a normalizer that rejected EVERYTHING would
     * satisfy all of them.
     */
    it("accepts a fully populated shared-stack frame at protocol v30", () => {
      const msg = validateDraftMessage({
        type: "draft_state_update",
        view: {
          // The shared-stack base, so the frame carries the seats its own
          // references are checked against -- and a POPULATED chooser, since a
          // `null` one never exercises the seat-count bound at all.
          ...validWinstonView,
          shared_stack: validSharedStack,
          play_first_chooser: 1,
        },
      });
      expect(msg.type).toBe("draft_state_update");
    });

    it.each([undefined, null, -1, 0.5, 256, "1"])(
      "rejects a missing or invalid commander count at protocol v26",
      (commanders_required) => {
        expect(() => validateDraftMessage({
          type: "draft_state_update",
          view: { ...validDraftView, commanders_required },
        })).toThrow("commanders_required must be a u8 count");
      },
    );

    it.each(["draft_welcome", "draft_reconnect_ack"])(
      "accepts nullable workspace state for %s",
      (type) => {
        const msg = validateDraftMessage({ type, view: validDraftView, workspaceState: null });
        expect(msg).toMatchObject({ type, workspaceState: null });
      },
    );

    it("accepts a complete workspace update without a seat field", () => {
      const msg = validateDraftMessage({
        type: "draft_workspace_update",
        workspaceState: validWorkspace,
      });
      expect(msg).toEqual({ type: "draft_workspace_update", workspaceState: validWorkspace });
      expect(msg).not.toHaveProperty("seatIndex");
    });

    it("accepts the network placement limit and rejects one more before reading placement values", () => {
      expect(validateDraftMessage({
        type: "draft_workspace_update",
        workspaceState: workspaceWithPlacementCount(MAX_DRAFT_WORKSPACE_NETWORK_PLACEMENTS),
      }).type).toBe("draft_workspace_update");

      const placements = workspaceWithPlacementCount(
        MAX_DRAFT_WORKSPACE_NETWORK_PLACEMENTS,
      ).placements;
      Object.defineProperty(placements, "too-many", {
        enumerable: true,
        get: () => {
          throw new Error("placement value was read");
        },
      });

      expect(() => validateDraftMessage({
        type: "draft_workspace_update",
        workspaceState: { schemaVersion: 1, placements, virtualBasics: [] },
      })).toThrow(`placements cannot exceed ${MAX_DRAFT_WORKSPACE_NETWORK_PLACEMENTS} entries`);
    });

    it.each(["seat", "seatIndex"])("rejects caller-supplied %s authority", (field) => {
      expect(() => validateDraftMessage({
        type: "draft_workspace_update",
        workspaceState: validWorkspace,
        [field]: 4,
      })).toThrow("must not include a seat");
    });

    it.each(["draft_welcome", "draft_reconnect_ack", "draft_workspace_update"])(
      "rejects missing workspace state for %s",
      (type) => {
        expect(() => validateDraftMessage({ type, view: validDraftView })).toThrow("missing workspaceState");
      },
    );

    it("rejects null workspace updates while accepting a valid update", () => {
      expect(validateDraftMessage({
        type: "draft_workspace_update",
        workspaceState: validWorkspace,
      }).type).toBe("draft_workspace_update");
      expect(() => validateDraftMessage({
        type: "draft_workspace_update",
        workspaceState: null,
      })).toThrow("workspace state must be a plain object");
    });

    const malformedWorkspaces = [
      ["row outside the workspace", {
        ...validWorkspace,
        placements: { "pool-1": { zone: "deck", row: 2, column: 0, order: 0 } },
      }],
      ["duplicate virtual ids", {
        ...validWorkspace,
        virtualBasics: [
          { instanceId: "basic-1", name: "Island" },
          { instanceId: "basic-1", name: "Plains" },
        ],
      }],
    ] as const;

    it.each(["draft_welcome", "draft_reconnect_ack", "draft_workspace_update"] as const)(
      "validates complete snapshots for %s",
      (type) => {
        expect(validateDraftMessage({ type, view: validDraftView, workspaceState: validWorkspace }))
          .toMatchObject({ type, workspaceState: validWorkspace });
        for (const [, workspaceState] of malformedWorkspaces) {
          expect(() => validateDraftMessage({ type, view: validDraftView, workspaceState }))
            .toThrow("Invalid draft message");
        }
      },
    );

    it.each([
      ["unexpected zone", { hand: recordedSortLayouts.deck }],
      ["missing layout fields", { deck: { sort: "color", columnCount: 3 } }],
      ["unexpected layout fields", { deck: { ...recordedSortLayouts.deck, extra: true } }],
      ["unknown sort", { deck: { ...recordedSortLayouts.deck, sort: "manual" } }],
      ["mana value sort", { deck: { ...recordedSortLayouts.deck, sort: "cmc" } }],
      ["column count below board minimum", { deck: { ...recordedSortLayouts.deck, columnCount: 1 } }],
      ["column count above board maximum", { deck: { ...recordedSortLayouts.deck, columnCount: 21 } }],
      ["group from another sort", { deck: { ...recordedSortLayouts.deck, columns: { artifact: 1 } } }],
      ["unknown group", { deck: { ...recordedSortLayouts.deck, columns: { constructor: 1 } } }],
      ["column beyond its layout", { deck: { ...recordedSortLayouts.deck, columns: { white: 3 } } }],
      ["non-integer column", { deck: { ...recordedSortLayouts.deck, columns: { white: 1.5 } } }],
    ])("rejects recorded sort layouts with %s", (_description, malformedLayouts) => {
      const message = {
        type: "draft_workspace_update",
        workspaceState: { ...validWorkspace, recordedSortLayouts: malformedLayouts },
      };
      expect(() => validateDraftMessage(message)).toThrow("invalid recorded sort layouts");
    });

    it("normalizes missing face-up draft arrays while preserving active-pack presence", () => {
      const msg = validateDraftMessage({
        type: "draft_state_update",
        view: {
          ...validDraftView,
          seats: [{ seat_index: 0, display_name: "Alex", pick_status: "Pending", active_pack_count: 1, drafted_card_count: 7 }],
        },
      });

      expect(msg.type).toBe("draft_state_update");
      if (msg.type === "draft_state_update") {
        expect(msg.view.draft_effects).toEqual([]);
        expect(msg.view.seats[0].active_pack_count).toBe(1);
        expect(msg.view.seats[0].face_up_draft_cards).toEqual([]);
      }
    });

    it("projects a Chaos source view without retaining a host assignment matrix", () => {
      const msg = validateDraftMessage({
        type: "draft_state_update",
        view: {
          ...validDraftView,
          source: {
            type: "Set",
            data: {
              layout: {
                Chaos: {
                  candidate_codes: ["AAA", "BBB"],
                  current_pack_code: "BBB",
                  completed_own_pack_codes: null,
                  actual_set_codes: null,
                  assignments: [["AAA", "BBB"]],
                },
              },
            },
          },
        },
      });

      expect(msg.type).toBe("draft_state_update");
      if (msg.type === "draft_state_update") {
        expect(msg.view.source).toEqual({
          type: "Set",
          data: {
            layout: {
              Chaos: {
                candidate_codes: ["AAA", "BBB"],
                current_pack_code: "BBB",
                completed_own_pack_codes: null,
                actual_set_codes: null,
              },
            },
          },
        });
        expect(JSON.stringify(msg.view.source)).not.toContain("assignments");
      }
    });

    it("drops the former cube source field from an incoming participant view", () => {
      const msg = validateDraftMessage({
        type: "draft_state_update",
        view: {
          ...validDraftView,
          booster_pack_pool: ["Undealt cube entry"],
        },
      });

      expect(msg.type).toBe("draft_state_update");
      if (msg.type === "draft_state_update") {
        expect("booster_pack_pool" in msg.view).toBe(false);
      }
    });

    it.each([undefined, null, "1", 0.5, -1, 2])(
      "rejects invalid active-pack presence %j",
      (activePackCount) => {
        expect(() => validateDraftMessage({
          type: "draft_state_update",
          view: {
            ...validDraftView,
            seats: [{ seat_index: 0, pick_status: "Pending", active_pack_count: activePackCount, drafted_card_count: 0 }],
          },
        })).toThrow("active_pack_count must be an integer 0 or 1");
      },
    );

    it.each([0, 1])("accepts active-pack presence %i", (activePackCount) => {
      const msg = validateDraftMessage({
        type: "draft_lobby_update",
        seats: [{ seat_index: 0, pick_status: "Pending", active_pack_count: activePackCount, drafted_card_count: 0 }],
      });

      expect(msg).toMatchObject({
        seats: [{ seat_index: 0, pick_status: "Pending", active_pack_count: activePackCount, drafted_card_count: 0 }],
      });
    });

    it("requires active-pack presence in lobby seats", () => {
      expect(() => validateDraftMessage({
        type: "draft_lobby_update",
        // A valid `seat_index`, so this row reaches the rule it names rather
        // than the positional check that now runs first.
        seats: [{ seat_index: 0 }],
      })).toThrow("active_pack_count must be an integer 0 or 1");
    });

    it.each([undefined, null, "3", 1.5, -1])(
      "rejects a drafted-card count that is not a whole number of cards %j",
      (draftedCardCount) => {
        expect(() => validateDraftMessage({
          type: "draft_lobby_update",
          seats: [{ seat_index: 0, pick_status: "Pending", active_pack_count: 0, drafted_card_count: draftedCardCount }],
        })).toThrow("drafted_card_count must be a non-negative integer");
      },
    );

    it("accepts a drafted-card count with no upper bound", () => {
      // Deliberately larger than any booster product this client ships with: a
      // shared-stack cube pod's per-seat total follows the host's own
      // `cards_per_pack`, so a ceiling written here would be a second and wrong
      // authority on how many cards a pool can hold.
      const msg = validateDraftMessage({
        type: "draft_lobby_update",
        seats: [{ seat_index: 0, pick_status: "Pending", active_pack_count: 0, drafted_card_count: 4096 }],
      });

      expect(msg).toMatchObject({ seats: [{ drafted_card_count: 4096 }] });
    });

    it.each([null, {}])("rejects present non-array draft_effects values", (draftEffects) => {
      expect(() => validateDraftMessage({
        type: "draft_state_update",
        view: { ...validDraftView, draft_effects: draftEffects, seats: [] },
      })).toThrow("draft_effects must be an array");
    });

    it.each([null, {}])("rejects present non-array seats values", (seats) => {
      expect(() => validateDraftMessage({
        type: "draft_state_update",
        view: { ...validDraftView, draft_effects: [], seats },
      })).toThrow("seats must be an array");
    });

    it.each([null, {}])("rejects present non-array face-up draft cards", (faceUpCards) => {
      expect(() => validateDraftMessage({
        type: "draft_state_update",
        view: {
          ...validDraftView,
          draft_effects: [],
          seats: [{ seat_index: 0, pick_status: "Pending", active_pack_count: 0, drafted_card_count: 0, face_up_draft_cards: faceUpCards }],
        },
      })).toThrow("face_up_draft_cards must be an array");
    });

    it("rejects missing type field", () => {
      expect(() => validateDraftMessage({})).toThrow("missing type field");
    });

    it("rejects null input", () => {
      expect(() => validateDraftMessage(null)).toThrow("missing type field");
    });

    it("rejects unknown message type", () => {
      expect(() => validateDraftMessage({ type: "unknown_type" })).toThrow("Invalid draft message type");
    });

    it("rejects game protocol message types", () => {
      expect(() => validateDraftMessage({ type: "game_setup" })).toThrow("Invalid draft message type");
    });

    it("rejects a malformed typed reconnect rejection", () => {
      expect(() => validateDraftMessage({
        type: "draft_reconnect_rejected",
        kind: "NotARejectionKind",
        reason: "Unknown token",
      })).toThrow("Invalid draft reconnect rejection");
      expect(validateDraftMessage({
        type: "draft_reconnect_rejected",
        kind: "UnknownToken",
        reason: "Unknown token",
      })).toMatchObject({ kind: "UnknownToken" });
    });

    it("normalizes a pre-v13 untyped reconnect rejection to a credential-preserving protocol mismatch", () => {
      expect(validateDraftMessage({
        type: "draft_reconnect_rejected",
        reason: "Unknown token",
      })).toMatchObject({
        type: "draft_reconnect_rejected",
        kind: "ProtocolMismatch",
        reason: "Unknown token",
      });
    });

    describe("draft_commander_launch", () => {
      const withDeck = (deck: Record<string, unknown>) => ({
        ...commanderLaunch(),
        localDeck: { ...commanderLaunch().localDeck, ...deck },
      });
      const withoutKey = (key: string): Record<string, unknown> => {
        const launch: Record<string, unknown> = commanderLaunch();
        delete launch[key];
        return launch;
      };

      it("accepts a launch whose draftSetCodes is null", () => {
        const launch = commanderLaunch();
        expect(validateDraftMessage({ type: "draft_commander_launch", launch })).toEqual({
          type: "draft_commander_launch",
          launch,
        });
      });

      it("accepts a launch whose localDeck carries a companion slot", () => {
        const launch = withDeck({ companion: ["Lurrus of the Dream-Den"] });
        expect(validateDraftMessage({ type: "draft_commander_launch", launch })).toEqual({
          type: "draft_commander_launch",
          launch,
        });
      });

      it("accepts a launch carrying every set the draft contained", () => {
        const launch = { ...commanderLaunch(), draftSetCodes: ["CMM", "CLB"] };
        expect(validateDraftMessage({ type: "draft_commander_launch", launch })).toEqual({
          type: "draft_commander_launch",
          launch,
        });
      });

      // ACCEPTANCE control: the branch is a shape guard, not a whitelist, so an
      // unrecognized field survives rather than failing the message.
      it("accepts a structurally valid launch carrying an unknown extra field", () => {
        const launch = { ...commanderLaunch(), unknownFutureField: "carried" };
        expect(validateDraftMessage({ type: "draft_commander_launch", launch })).toEqual({
          type: "draft_commander_launch",
          launch,
        });
      });

      const rejections: Array<[string, unknown]> = [
        ["launch is absent", undefined],
        ["gameId is not a string", { ...commanderLaunch(), gameId: 7 }],
        ["gameId is empty", { ...commanderLaunch(), gameId: "" }],
        ["roomCode is not a string", { ...commanderLaunch(), roomCode: null }],
        ["roomCode is empty", { ...commanderLaunch(), roomCode: "" }],
        ["playerCount is not an integer", { ...commanderLaunch(), playerCount: 2.5 }],
        // 0, not a negative: both `>= 0` and `> 0` reject a negative, so only
        // the zero boundary discriminates between them.
        ["playerCount is zero", { ...commanderLaunch(), playerCount: 0 }],
        ["localDeck is absent", withoutKey("localDeck")],
        ["main_deck is not an array", withDeck({ main_deck: "Island" })],
        // The `.every` half of the guard: an `Array.isArray`-only implementation
        // passes every non-array case above and fails only this one.
        ["main_deck holds a non-string element", withDeck({ main_deck: ["Island", 3] })],
        ["sideboard is not an array", withDeck({ sideboard: "Mountain" })],
        ["commander is not an array", withDeck({ commander: null })],
        ["companion is present but not a string array", withDeck({ companion: "Lurrus of the Dream-Den" })],
        ["draftSetCodes is neither null nor an array", { ...commanderLaunch(), draftSetCodes: "CMM" }],
        ["draftSetCodes is absent", withoutKey("draftSetCodes")],
      ];

      it.each(rejections)("rejects a launch whose %s", (_label, launch) => {
        expect(() => validateDraftMessage({ type: "draft_commander_launch", launch }))
          .toThrow(/Invalid commander launch/);
      });
    });

    it.each([
      "draft_join",
      "draft_reconnect",
      "draft_pick",
      "draft_pick_with_draft_effect",
      "draft_submit_deck",
      "draft_workspace_update",
      "draft_welcome",
      "draft_reconnect_ack",
      "draft_reconnect_rejected",
      "draft_state_update",
      "draft_deck_submit_ack",
      "draft_pick_ack",
      "draft_error",
      "draft_kicked",
      "draft_pairing",
      "draft_match_result",
      "draft_match_settlement",
      "draft_match_settlement_ack",
      "draft_paused",
      "draft_resumed",
      "draft_lobby_update",
      "draft_host_left",
      "draft_timer_sync",
      "draft_request_advance",
      "draft_match_start",
      "draft_commander_launch",
      "draft_bo3_sideboard_prompt",
      "draft_bo3_between_games",
      "draft_bo3_sideboard_submit",
      "draft_bo3_intergame_command",
      "draft_bo3_intergame_authorized",
      "draft_bo3_intergame_receipt",
      "draft_bo3_play_draw_prompt",
      "draft_bo3_play_draw_choice",
      "draft_bo3_game_start",
      "draft_bo3_score_update",
      "draft_bo3_match_complete",
    ])("accepts message type '%s'", (msgType) => {
      const bespokePayloads: Record<string, Record<string, unknown>> = {
        draft_pick: { cardInstanceIds: ["card-001"] },
        draft_pick_with_draft_effect: {
          effectCardInstanceId: "cogwork-1",
          cardInstanceIds: ["card-001", "card-002"],
        },
        draft_submit_deck: {
          submissionId: "submission-1",
          mainDeck: ["Plains"],
          commanders: ["Kenrith, the Returned King"],
        },
        draft_reconnect_rejected: { kind: "NoReconnectWindow", reason: "No grace window" },
        draft_deck_submit_ack: { submissionId: "submission-1", view: validDraftView },
        draft_match_start: { launch: { type: "Bot", deckPayload: {} } },
        draft_commander_launch: { launch: commanderLaunch() },
      };
      const msg = validateDraftMessage(
        msgType === "draft_workspace_update"
            ? { type: msgType, workspaceState: validWorkspace }
            : msgType === "draft_welcome" || msgType === "draft_reconnect_ack"
              ? { type: msgType, view: validDraftView, workspaceState: null }
              : msgType === "draft_state_update" || msgType === "draft_pick_ack"
                ? { type: msgType, view: validDraftView }
              : { type: msgType, ...bespokePayloads[msgType] },
      );
      expect(msg.type).toBe(msgType);
    });
  });

  describe("view carriers the compatibility check refuses", () => {
    const carriers = [
      "draft_welcome",
      "draft_reconnect_ack",
      "draft_state_update",
      "draft_pick_ack",
      "draft_deck_submit_ack",
    ] as const;
    const carrierMessage = (type: (typeof carriers)[number], view: unknown): Record<string, unknown> => (
      type === "draft_deck_submit_ack"
        ? { type, submissionId: "submission-1", view }
        : type === "draft_welcome" || type === "draft_reconnect_ack"
          ? { type, view, workspaceState: null }
          : { type, view }
    );

    it.each(carriers)("passes %s through with draft-core's FIFO view unnormalized", (type) => {
      const view = queuedFifoView();
      // Reach: the view carries the FIFO flow the compatibility check refuses.
      expect(view).toMatchObject({ flow: "FifoAsync" });

      const msg = validateDraftMessage(carrierMessage(type, view));

      expect(msg.type).toBe(type);
      expect((msg as { view?: unknown }).view).toBe(view);
    });

    it.each(carriers)("still refuses %s with that view's seats and no FIFO markers", (type) => {
      const { flow: _flow, fifo: _fifo, seats, ...rest } = queuedFifoView();
      const unmarked = {
        ...rest,
        seats: (seats as Record<string, unknown>[]).map(({ fifo_progress: _progress, ...seat }) => seat),
      };

      expect(() => validateDraftMessage(carrierMessage(type, unmarked)))
        .toThrow("Invalid draft message: active_pack_count must be an integer 0 or 1");
    });

    it.each(carriers)("still normalizes a legacy view on %s", (type) => {
      const view = { ...validDraftView, booster_pack_pool: ["Undealt cube entry"] };

      const msg = validateDraftMessage(carrierMessage(type, view));
      const normalized = (msg as { view?: unknown }).view;

      expect(normalized).toMatchObject(validDraftView);
      expect(normalized).not.toBe(view);
      expect(normalized).not.toHaveProperty("booster_pack_pool");
    });

    it.each(carriers)("still refuses a non-object view on %s", (type) => {
      expect(() => validateDraftMessage(carrierMessage(type, "FifoAsync"))).toThrow(
        type === "draft_deck_submit_ack"
          ? "Invalid draft deck acknowledgement"
          : "Invalid draft message: malformed player view",
      );
    });
  });

  describe("message families", () => {
    const families: Record<DraftMessageFamily, readonly DraftP2PMessage["type"][]> = {
      legacy: [
        "draft_pick",
        "draft_pick_with_draft_effect",
        "draft_pile_decision",
        "draft_pick_ack",
        "draft_state_update",
        "draft_timer_sync",
        "draft_paused",
        "draft_resumed",
      ],
      fifo: ["draft_fifo_select", "draft_fifo_snapshot", "draft_fifo_selection_result"],
      common: [
        "draft_join",
        "draft_reconnect",
        "draft_submit_deck",
        "draft_workspace_update",
        "draft_suggest_lands",
        "draft_leave",
        "draft_welcome",
        "draft_reconnect_ack",
        "draft_reconnect_rejected",
        "draft_leave_ack",
        "draft_deck_submit_ack",
        "draft_suggest_lands_result",
        "draft_suggest_lands_rejected",
        "draft_error",
        "draft_kicked",
        "draft_pairing",
        "draft_match_result",
        "draft_match_settlement",
        "draft_match_settlement_ack",
        "draft_lobby_update",
        "draft_host_left",
        "draft_request_advance",
        "draft_match_start",
        "draft_commander_launch",
        "draft_bo3_sideboard_prompt",
        "draft_bo3_between_games",
        "draft_bo3_sideboard_submit",
        "draft_bo3_intergame_command",
        "draft_bo3_intergame_authorized",
        "draft_bo3_intergame_receipt",
        "draft_bo3_play_draw_prompt",
        "draft_bo3_play_draw_choice",
        "draft_bo3_game_start",
        "draft_bo3_score_update",
        "draft_bo3_match_complete",
      ],
    };
    const classified = (Object.keys(families) as DraftMessageFamily[])
      .flatMap((family) => families[family].map((type) => [type, family] as const));

    it.each(classified)("classifies %s as %s", (type, family) => {
      expect(DRAFT_MESSAGE_FAMILY[type]).toBe(family);
      // Every classified type passes the decoder's type check.
      expect(() => validateDraftMessage({ type })).not.toThrow("Invalid draft message type");
    });

    it("keeps the barrier pick in the legacy family", () => {
      expect(DRAFT_MESSAGE_FAMILY.draft_pick).toBe("legacy");
    });

    it("classifies every message type exactly once", () => {
      expect(Object.keys(DRAFT_MESSAGE_FAMILY)).toHaveLength(46);
      expect(classified.map(([type]) => type).sort()).toEqual(Object.keys(DRAFT_MESSAGE_FAMILY).sort());
    });

    it("tells a FIFO message from a legacy and a common one", () => {
      const prompt = { session_id: "incarnation-one", seat: 2, generation: 1 };
      const fifo: DraftP2PMessage[] = [
        {
          type: "draft_fifo_select",
          requestId: "r-1",
          selection: {
            prompt_id: prompt,
            picked_card_instance_ids: [],
            burned_card_instance_ids: [],
            effect_card_instance_ids: [],
          },
        },
        { type: "draft_fifo_snapshot", view: queuedFifoView() as never, hostNowMs: 0 },
        { type: "draft_fifo_selection_result", requestId: "r-1", prompt_id: prompt, outcome: { type: "ResultUnsaved" } },
      ];
      expect(fifo.map(isDraftFifoMessage)).toEqual([true, true, true]);
      expect(isDraftFifoMessage({ type: "draft_pick", cardInstanceIds: ["c1"] })).toBe(false);
      expect(isDraftFifoMessage({ type: "draft_resumed" })).toBe(false);
      expect(isDraftFifoMessage({ type: "draft_suggest_lands", requestId: "r-1" })).toBe(false);
    });
  });

  describe("FIFO selections", () => {
    const prompt = { session_id: "incarnation-one", seat: 2, generation: 1 };
    const selection = {
      prompt_id: prompt,
      picked_card_instance_ids: ["c1", "c3"],
      burned_card_instance_ids: ["c2"],
      effect_card_instance_ids: ["e1"],
    };
    const select = { type: "draft_fifo_select", requestId: "r-1", selection };
    const withSelection = (change: Record<string, unknown>) => ({ ...select, selection: { ...selection, ...change } });

    it("round-trips an exact selection", async () => {
      expect(validateDraftMessage(select)).toEqual(select);
      expect(await decodeDraftWireMessage(await encodeDraftWireMessage(select as DraftP2PMessage))).toEqual(select);
    });

    it("refuses a selection that names a seat", () => {
      // Reach: the same selection without a seat decodes.
      expect(validateDraftMessage(select)).toEqual(select);
      expect(() => validateDraftMessage(withSelection({ seat: 2 }))).toThrow();
    });

    it.each([
      ["a card both picked and burned", withSelection({ burned_card_instance_ids: ["c1"] }), "a card may be named once"],
      ["a card both picked and used for its effect", withSelection({ effect_card_instance_ids: ["c1"] }), "a card may be named once"],
      ["a card both burned and used for its effect", withSelection({ effect_card_instance_ids: ["c2"] }), "a card may be named once"],
      ["a card picked twice", withSelection({ picked_card_instance_ids: ["c1", "c1"] }), "a card may be named once"],
      [
        "more picks than a pack can hold",
        withSelection({ picked_card_instance_ids: Array.from({ length: 256 }, (_, index) => `c-${index}`) }),
        "picked_card_instance_ids must hold at most 255 cards",
      ],
      ["a prompt seat beyond u8", withSelection({ prompt_id: { ...prompt, seat: 256 } }), "seat must be an integer in [0, 255]"],
      [
        "a prompt generation beyond a safe integer",
        withSelection({ prompt_id: { ...prompt, generation: 2 ** 53 } }),
        "generation must be an integer",
      ],
      ["a card id that is not a string", withSelection({ picked_card_instance_ids: [7] }), "must be a valid draft id"],
      ["an empty request id", { ...select, requestId: "" }, "requestId must be a bounded string"],
      ["a missing list", { ...select, selection: { prompt_id: prompt, picked_card_instance_ids: [], burned_card_instance_ids: [] } }, "invalid fields"],
      ["an extra top-level key", { ...select, seat: 2 }, "invalid fields"],
    ])("refuses %s", (_case, message, error) => {
      expect(() => validateDraftMessage(message)).toThrow(error);
    });
  });

  describe("FIFO view carriers", () => {
    const prompt = { session_id: "incarnation-one", seat: 2, generation: 1 };
    const acceptedSelection = {
      prompt_id: prompt,
      seat: 2,
      picked_card_instance_ids: ["c1", "c2"],
      burned_card_instance_ids: [],
      returned_card_instance_ids: ["e1"],
      discarded_card_instance_ids: ["e1", "c3"],
    };
    const snapshot = (view: unknown) => ({ type: "draft_fifo_snapshot", view, hostNowMs: 1000 });
    const result = (outcome: unknown) => ({ type: "draft_fifo_selection_result", requestId: "r-1", prompt_id: prompt, outcome });
    const accepted = (view: unknown, selection: unknown = acceptedSelection) =>
      result({ type: "Accepted", data: { view, selection, hostNowMs: 1000 } });
    const acceptedWith = (change: Record<string, unknown>) => accepted(queuedFifoView(), { ...acceptedSelection, ...change });
    const fifoAdmission = classifyDraft27Compatibility(queuedFifoView());
    const fifoRefusal = fifoAdmission.ok ? null : fifoAdmission.error;
    const overWire = async (message: unknown) =>
      decodeDraftWireMessage(await encodeDraftWireMessage(message as DraftP2PMessage));
    /** What each carrier's view decodes to, over the wire. */
    const carriedOverWire = {
      draft_fifo_snapshot: async (view: unknown): Promise<DraftFifoCarriedView> => {
        const message = await overWire(snapshot(view));
        if (message.type !== "draft_fifo_snapshot") throw new Error("Expected a FIFO snapshot");
        return message;
      },
      draft_fifo_selection_result: async (view: unknown): Promise<DraftFifoCarriedView> => {
        const message = await overWire(accepted(view));
        if (message.type !== "draft_fifo_selection_result" || message.outcome.type !== "Accepted") {
          throw new Error("Expected an accepted FIFO selection result");
        }
        return message.outcome.data;
      },
    };
    const carriers = Object.keys(carriedOverWire) as (keyof typeof carriedOverWire)[];
    const withoutFlow = ({ flow: _flow, ...view }: Record<string, unknown>) => view;
    const hostileViews = {
      "the spectator arm": [spectatorFifoView, "fifo_flow"],
      "a seat holding 256 packs": [
        () => fifoViewWithSeat(1, (seat) => ({ ...seat, active_pack_count: 256 })), "fifo_flow",
      ],
      "a seat without its progress": [
        () => fifoViewWithSeat(1, ({ fifo_progress: _progress, ...seat }) => seat), "fifo_flow",
      ],
      "a Review status and no flow": [() => withoutFlow(reviewFifoView()), "review_status"],
      "FIFO state and no flow": [() => withoutFlow(queuedFifoView()), "residual_fifo"],
    } as const;

    it.each(carriers)("decodes draft-core's FIFO view on %s to the validated view", async (carrier) => {
      // The host-only source is the strict normalizer's to drop.
      const carried = await carriedOverWire[carrier]({ ...queuedFifoView(), booster_pack_pool: ["Undealt cube entry"] });
      expect(carried.refusal).toBeUndefined();
      if (carried.view === undefined) throw new Error("Expected a validated view");
      expect(carried.view).not.toHaveProperty("booster_pack_pool");
      expect(carried.view.seats[1]!.active_pack_count).toBe(2);
      expect(draftViewPrompt(carried.view)).toEqual(prompt);
    });

    it.each(carriers.flatMap((carrier) =>
      (Object.keys(hostileViews) as (keyof typeof hostileViews)[]).map((name) => [carrier, name] as const)))(
      "decodes %s holding a view with %s to its refusal",
      async (carrier, name) => {
        const [hostile, code] = hostileViews[name];
        const carried = await carriedOverWire[carrier](hostile());
        expect(carried.view).toBeUndefined();
        expect(carried.refusal).toMatchObject({ kind: "incompatible", code });
      },
    );

    it.each(carriers.flatMap((carrier) => populatedFields.map((field) => [field, carrier] as const)))(
      "refuses a view with %s missing or of another type on %s",
      async (field, carrier) => {
        const admitted: string[] = [];
        for (const [path, fault] of faultsOf(field)) {
          const carried = await carriedOverWire[carrier](populatedViewWith(path, fault));
          if (carried.refusal === undefined) admitted.push(`${path}: ${JSON.stringify(fault) ?? "missing"}`);
          else expect(carried.refusal.kind).toBe("incompatible");
        }
        expect(admitted).toEqual([]);
      },
    );

    it.each(carriers)("carries every field of a populated view on %s", async (carrier) => {
      expect((await carriedOverWire[carrier](populatedFifoView())).view).toEqual(populatedFifoView());
      for (const [path, held] of populatedFields.flatMap((field) => pathsFrom(field, populatedFifoView()[field]))) {
        for (const value of [
          ...(mayBeAbsent(path) ? [undefined] : []),
          ...(mayBeNull(path) ? [null] : []),
          ...(typeof held === "number" && !TIED_PATHS.some((tied) => tied.test(path)) ? [largestAt(path)] : []),
        ]) {
          const view = populatedViewWith(path, value);
          expect((await carriedOverWire[carrier](view)).view, path).toEqual(view);
        }
      }
    });

    it.each(carriers)("carries the ids core admits at every id path on %s", async (carrier) => {
      for (const id of VALID_IDS) {
        const view = withIds(populatedFifoView(), ANY_ID, id);
        expect(JSON.stringify(view)).not.toMatch(/"any-(card|session|match)"/);
        expect((await carriedOverWire[carrier](view)).view).toEqual(view);
      }
    });

    it.each(carriers.flatMap((carrier) =>
      (Object.keys(fifoViewsByStatus) as (keyof typeof fifoViewsByStatus)[]).map((status) => [status, carrier] as const)))(
      "carries draft-core's %s view whole on %s",
      async (status, carrier) => {
        const view = fifoViewsByStatus[status];
        expect(view).toMatchObject({ flow: "FifoAsync", status });
        expect((await carriedOverWire[carrier](view)).view).toEqual(view);
      },
    );

    it("types a refused view as received and never as sent", async () => {
      if (fifoAdmission.ok) throw new Error("Expected a refusal");
      const refusal = fifoAdmission.error;
      const refusedSnapshot = { type: "draft_fifo_snapshot" as const, refusal, hostNowMs: 1000 };
      const refusedResult = {
        type: "draft_fifo_selection_result" as const,
        requestId: "r-1",
        prompt_id: prompt,
        outcome: { type: "Accepted" as const, data: { refusal, selection: acceptedSelection, hostNowMs: 1000 } },
      };
      const received: Parameters<Parameters<DraftPeerSession["onMessage"]>[0]>[0][] = [refusedSnapshot, refusedResult];
      const sent: Parameters<DraftPeerSession["send"]>[0][] = [
        // @ts-expect-error A sender is never handed a refused snapshot.
        refusedSnapshot,
        // @ts-expect-error A sender is never handed a refused result.
        refusedResult,
      ];
      expect(sent).toEqual(received);
      // @ts-expect-error The encoder takes no refused snapshot.
      const snapshotFrame = await encodeDraftWireMessage(refusedSnapshot);
      // @ts-expect-error The encoder takes no refused result.
      const resultFrame = await encodeDraftWireMessage(refusedResult);
      await expect(decodeDraftWireMessage(snapshotFrame)).rejects.toThrow("invalid fields");
      await expect(decodeDraftWireMessage(resultFrame)).rejects.toThrow("invalid fields");
    });

    it("refuses an unmarked legacy view on both carriers", () => {
      expect(() => validateDraftMessage(snapshot(validDraftView)))
        .toThrow("a FIFO carrier requires a filtered FIFO player view");
      expect(() => validateDraftMessage(accepted(validDraftView)))
        .toThrow("a FIFO carrier requires a filtered FIFO player view");
    });

    it.each([
      ["a negative host clock", { ...snapshot(queuedFifoView()), hostNowMs: -1 }, "hostNowMs must be an integer"],
      ["an extra top-level key", { ...snapshot(queuedFifoView()), seat: 2 }, "invalid fields"],
      ["a view that is not a record", snapshot("FifoAsync"), "a FIFO carrier requires a filtered FIFO player view"],
      ["a malformed deck owner", { ...snapshot(queuedFifoView()), acceptedDeckOwner: "owner" }, "Invalid accepted draft deck owner"],
      ["a refusal in its view's place", { type: "draft_fifo_snapshot", refusal: fifoRefusal, hostNowMs: 1000 }, "invalid fields"],
    ])("refuses a snapshot with %s", (_case, message, error) => {
      expect(() => validateDraftMessage(message)).toThrow(error);
    });

    const idPrompt = { session_id: "id-session", seat: 2, generation: 1 };
    /** Every id a FIFO frame names outside its view, each a string that starts with `id-`. */
    const framesNamingIds = {
      "a selection": {
        type: "draft_fifo_select",
        requestId: "r-1",
        selection: {
          prompt_id: idPrompt,
          picked_card_instance_ids: ["id-picked", "id-picked-too"],
          burned_card_instance_ids: ["id-burned"],
          effect_card_instance_ids: ["id-effect"],
        },
      },
      "an accepted selection": {
        ...accepted(queuedFifoView(), {
          prompt_id: idPrompt,
          seat: 2,
          picked_card_instance_ids: ["id-picked", "id-picked-too"],
          burned_card_instance_ids: ["id-burned"],
          returned_card_instance_ids: ["id-returned"],
          discarded_card_instance_ids: ["id-discarded"],
        }),
        prompt_id: idPrompt,
      },
      "a rejected selection": {
        ...result({ type: "Rejected", data: { reason: FIFO_UNSUPPORTED_BY_RUNTIME } }),
        prompt_id: idPrompt,
      },
      "an accepted deck's owner": {
        ...snapshot(queuedFifoView()),
        acceptedDeckOwner: {
          seat: 2, revision: 1, mainDeck: ["Island"], commanders: [], companion: null,
          copySelection: ["id-main"], sideboardCopyIds: ["id-side"],
        },
      },
    };
    /** One id of one frame, with every place that names it. */
    const namedIds = Object.entries(framesNamingIds).flatMap(([name, frame]) =>
      [...new Set(JSON.stringify(frame).match(/(?<=")id-[a-z-]+(?=")/g))].map((held) => [held, name, frame] as const));

    it.each(namedIds)("admits %s in %s only as an id core admits", async (held, _name, frame) => {
      const ids = new RegExp(`^${held}$`);
      for (const id of VALID_IDS) {
        const message = withIds(frame, ids, id);
        expect(message).not.toEqual(frame);
        expect(await overWire(message)).toEqual(message);
      }
      for (const id of INVALID_IDS) {
        // Only the id differs from the frames admitted above.
        await expect(overWire(withIds(frame, ids, id)), JSON.stringify(id)).rejects.toThrow();
      }
    });

    it("keeps the wire's own bound for a request id and for ids outside FIFO messages", async () => {
      const longest = "x".repeat(256);
      for (const message of [
        { ...framesNamingIds["a selection"], requestId: longest },
        { ...framesNamingIds["a rejected selection"], requestId: longest },
        { type: "draft_pick", cardInstanceIds: [longest] },
      ]) {
        expect(await overWire(message)).toEqual(message);
      }
      const { acceptedDeckOwner } = framesNamingIds["an accepted deck's owner"];
      const owner = { ...acceptedDeckOwner, sideboardCopyIds: [longest] };
      expect(await overWire({ type: "draft_deck_submit_ack", submissionId: "s-1", view: validDraftView, acceptedDeckOwner: owner }))
        .toMatchObject({ acceptedDeckOwner: owner });
    });

    it("bounds ids and generations by core's own limits", () => {
      const types = repoFile("crates/draft-core/src/types.rs");
      const limit = (declaration: string) =>
        Number(new RegExp(`pub const ${declaration} = ([\\d_]+);`).exec(types)?.[1].replaceAll("_", ""));
      // The rows here admit exactly these and refuse one more.
      expect(limit("MAX_DRAFT_ID_BYTES: usize")).toBe(128);
      expect(limit("MAX_DRAFT_JSON_INTEGER: u64")).toBe(Number.MAX_SAFE_INTEGER);
    });

    it.each(Object.entries(framesNamingIds).filter(([name]) => name !== "an accepted deck's owner"))(
      "admits the prompt of %s from generation 1",
      async (_name, frame) => {
        const issued = (generation: number) =>
          JSON.parse(JSON.stringify(frame).replaceAll(JSON.stringify(idPrompt), JSON.stringify({ ...idPrompt, generation })));
        for (const generation of [1, Number.MAX_SAFE_INTEGER]) {
          expect(await overWire(issued(generation))).toEqual(issued(generation));
        }
        await expect(overWire(issued(0))).rejects.toThrow("generation must be an integer in [1, ");
      },
    );

    /** The same selection as a guest sends it and as the host reports it accepted. */
    const selectionsOf = (picks: number, effects: number, burns: number) => {
      const named = (kind: string, count: number) => Array.from({ length: count }, (_, index) => `${kind}-${index}`);
      const lists = { picked_card_instance_ids: named("pick", picks), burned_card_instance_ids: named("burn", burns) };
      return [
        {
          type: "draft_fifo_select", requestId: "r-1",
          selection: { prompt_id: prompt, ...lists, effect_card_instance_ids: named("effect", effects) },
        },
        acceptedWith({ ...lists, returned_card_instance_ids: named("effect", effects), discarded_card_instance_ids: [] }),
      ];
    };

    // The native transport's own bounds: a pick step of one or two cards, one more
    // for each draft-effect card, and at most 255 picks and 255 burns.
    it.each([[1, 0, 0], [2, 0, 255], [2, 1, 0], [3, 1, 0], [10, 9, 0], [11, 9, 0], [255, 254, 0], [255, 253, 0]])(
      "admits %i picks with %i draft-effect cards and %i burns",
      async (picks, effects, burns) => {
        for (const message of selectionsOf(picks, effects, burns)) expect(await overWire(message)).toEqual(message);
      },
    );

    it.each([
      [0, 0, 0, "a pick step holds 1..2 cards"], [3, 0, 0, "a pick step holds 1..2 cards"],
      [1, 1, 0, "a pick step holds 1..2 cards"], [4, 1, 0, "a pick step holds 1..2 cards"],
      [9, 9, 0, "a pick step holds 1..2 cards"], [12, 9, 0, "a pick step holds 1..2 cards"],
      [256, 254, 0, "must hold at most 255 cards"], [1, 0, 256, "must hold at most 255 cards"],
    ])("refuses %i picks with %i draft-effect cards and %i burns", async (picks, effects, burns, error) => {
      for (const message of selectionsOf(picks, effects, burns)) await expect(overWire(message)).rejects.toThrow(error);
    });

    it("round-trips each selection outcome", async () => {
      const outcomes = [
        accepted(queuedFifoView()),
        result({ type: "Rejected", data: { reason: FIFO_UNSUPPORTED_BY_RUNTIME } }),
        result({ type: "ResultUnsaved" }),
      ];
      for (const message of outcomes) {
        expect(validateDraftMessage(message)).toEqual(message);
        expect(await decodeDraftWireMessage(await encodeDraftWireMessage(message as DraftP2PMessage))).toEqual(message);
      }
    });

    it.each([
      ["returned", { returned_card_instance_ids: ["e1", "e1"] }],
      ["discarded", { discarded_card_instance_ids: ["c3", "c3"] }],
    ])("refuses an accepted selection that names a %s card twice", async (_list, change) => {
      await expect(overWire(acceptedWith(change))).rejects.toThrow("a card may be named once");
    });

    it("accepts a returned card the threshold then discards", async () => {
      const message = await overWire(acceptedWith({}));
      if (message.type !== "draft_fifo_selection_result" || message.outcome.type !== "Accepted") {
        throw new Error("Expected an accepted FIFO selection result");
      }
      expect(message.outcome.data.selection.returned_card_instance_ids).toEqual(["e1"]);
      expect(message.outcome.data.selection.discarded_card_instance_ids).toEqual(["e1", "c3"]);
    });

    it("refuses an accepted selection that answers another prompt", () => {
      // Reach: the same result answering its own prompt decodes.
      expect(validateDraftMessage(acceptedWith({})).type).toBe("draft_fifo_selection_result");
      expect(() => validateDraftMessage(acceptedWith({ prompt_id: { ...prompt, generation: 2 } }))).toThrow();
    });

    it.each([
      ["a selection seat other than the prompt's", acceptedWith({ seat: 1 }), "must answer its prompt"],
      ["a card both picked and burned", acceptedWith({ burned_card_instance_ids: ["c1"] }), "a card may be named once"],
      ["a card both picked and returned", acceptedWith({ returned_card_instance_ids: ["c1"] }), "a card may be named once"],
      ["a card both burned and returned", acceptedWith({ burned_card_instance_ids: ["e1"], discarded_card_instance_ids: [] }), "a card may be named once"],
      ["a card both picked and discarded", acceptedWith({ discarded_card_instance_ids: ["c1"] }), "a card may be named once"],
      [
        "a card both burned and discarded",
        acceptedWith({ burned_card_instance_ids: ["c3"] }),
        "a card may be named once",
      ],
      ["a reason of 1025 characters", result({ type: "Rejected", data: { reason: "x".repeat(1025) } }), "reason must be a bounded string"],
      ["an empty reason", result({ type: "Rejected", data: { reason: "" } }), "reason must be a bounded string"],
      ["an unsaved result with data", result({ type: "ResultUnsaved", data: {} }), "invalid fields"],
      ["a rejection with a view", result({ type: "Rejected", data: { reason: "No", view: queuedFifoView() } }), "invalid fields"],
      ["an unknown outcome", result({ type: "Applied" }), "unknown outcome"],
      ["an outcome that is not a record", result("Rejected"), "outcome must be a plain record"],
      [
        "a refusal in its view's place",
        result({ type: "Accepted", data: { refusal: fifoRefusal, selection: acceptedSelection, hostNowMs: 1000 } }),
        "invalid fields",
      ],
    ])("refuses a result with %s", (_case, message, error) => {
      expect(() => validateDraftMessage(message)).toThrow(error);
    });
  });

  describe("normalizeFifoPlayerView", () => {
    it("admits draft-core's queued player view under the FIFO seat rule", () => {
      const normalized = normalizeFifoPlayerView(queuedFifoView());
      expect(normalized.seats[1]!.active_pack_count).toBe(2);
      expect(draftViewPrompt(normalized)).toEqual({ session_id: "incarnation-one", seat: 2, generation: 1 });
    });

    it("admits draft-core's Review player view", () => {
      expect(draftViewSessionId(normalizeFifoPlayerView(reviewFifoView()))).toBe("incarnation-one");
    });

    it.each([
      ["the spectator arm", spectatorFifoView, "a FIFO carrier requires a filtered FIFO player view"],
      ["a seat holding 256 packs", () => fifoViewWithSeat(1, (seat) => ({ ...seat, active_pack_count: 256 })), "active_pack_count must be an integer in [0, 255]"],
      ["a seat without its progress", () => fifoViewWithSeat(1, ({ fifo_progress: _progress, ...seat }) => seat), "a FIFO seat must publish its progress"],
      ["a view without its flow", () => {
        const { flow: _flow, ...view } = queuedFifoView();
        return view;
      }, "a FIFO carrier requires a filtered FIFO player view"],
    ])("refuses %s", (_case, view, error) => {
      expect(() => normalizeFifoPlayerView(view())).toThrow(error);
    });
  });

  describe("wire encoding/decoding round-trip", () => {
    it.each([
      ["raw", {
        schemaVersion: 1 as const, placements: {}, virtualBasics: [],
        recordedSortLayouts: { deck: recordedSortLayouts.deck },
      }],
      ["gzip", { ...validWorkspace, recordedSortLayouts }],
    ])("round-trips a non-null workspace update on the %s path", async (format, workspaceState) => {
      const expandedState = format === "gzip"
        ? {
            ...workspaceState,
            virtualBasics: Array.from({ length: 20 }, (_, index) => ({
              instanceId: `basic-${index}`,
              name: `Basic land ${index}`,
            })),
          }
        : workspaceState;
      const msg: DraftP2PMessage = {
        type: "draft_workspace_update",
        workspaceState: expandedState,
      };
      const encoded = await encodeDraftWireMessage(msg);
      expect(encoded[0]).toBe(format === "raw" ? 0x00 : 0x01);
      expect(await decodeDraftWireMessage(encoded)).toEqual(msg);
    });

    it("round-trips a small message (raw path)", async () => {
      const msg: DraftP2PMessage = {
        type: "draft_join",
        displayName: "Bob",
        draftProtocolVersion: DRAFT_PROTOCOL_VERSION,
      };
      const encoded = await encodeDraftWireMessage(msg);
      // Small messages use raw format (0x00 prefix)
      expect(encoded[0]).toBe(0x00);

      const decoded = await decodeDraftWireMessage(encoded);
      expect(decoded).toEqual(msg);
    });

    it("rejects an oversized workspace update decoded from the wire", async () => {
      const encoded = await encodeDraftWireMessage({
        type: "draft_workspace_update",
        workspaceState: workspaceWithPlacementCount(MAX_DRAFT_WORKSPACE_NETWORK_PLACEMENTS + 1),
      });

      await expect(decodeDraftWireMessage(encoded)).rejects
        .toThrow(`placements cannot exceed ${MAX_DRAFT_WORKSPACE_NETWORK_PLACEMENTS} entries`);
    });

    it("round-trips a deck submission carrying its designation", async () => {
      // `decodeDraftWireMessage` runs `validateDraftMessage`, so this covers
      // the production path a guest's deck submission actually takes
      // (CR 903.3).
      const msg: DraftP2PMessage = {
        type: "draft_submit_deck",
        submissionId: "submission-1",
        mainDeck: ["Plains", "Island"],
        commanders: ["Kenrith, the Returned King"],
      };
      const decoded = await decodeDraftWireMessage(await encodeDraftWireMessage(msg));
      expect(decoded).toEqual(msg);
    });

    it("round-trips a whole two-card pick step through the validator", async () => {
      // `decodeDraftWireMessage` runs `validateDraftMessage`, so this covers
      // the production path a guest's pick actually takes (CR 903.13b).
      const msg: DraftP2PMessage = {
        type: "draft_pick",
        cardInstanceIds: ["card-001", "card-002"],
      };
      const decoded = await decodeDraftWireMessage(await encodeDraftWireMessage(msg));
      expect(decoded).toEqual(msg);
    });

    it("round-trips a large message (gzip path)", async () => {
      // Build a message large enough to trigger compression
      const longView = {
        launch_capability: "None" as const,
        commanders_required: 0,
        distribution: "PickAndPass" as const,
        status: "Deckbuilding",
        kind: "Sealed",
        current_pack_number: 1,
        pick_number: 3,
        pass_direction: "Left",
        current_pack: Array.from({ length: 14 }, (_, i) => ({
          instance_id: `card-${i}`,
          name: `Test Card With A Very Long Name Number ${i}`,
          set_code: "TST",
          collector_number: String(i + 1),
          rarity: "common",
          colors: ["W", "U"],
          cmc: i % 7,
          type_line: "Creature - Human Wizard",
        })),
        pool: [
          {
            instance_id: "pack-1-card-1",
            name: "First Pull",
            set_code: "TST",
            collector_number: "101",
            rarity: "common",
            colors: ["W"],
            cmc: 1,
            type_line: "Creature — Test",
          },
          {
            instance_id: "pack-2-card-1",
            name: "Second Pull",
            set_code: "TST",
            collector_number: "102",
            rarity: "uncommon",
            colors: ["U"],
            cmc: 2,
            type_line: "Instant",
          },
        ],
        draft_effects: [],
        pool_groups: {
          color_groups: [
            { kind: "white", total: 1, cards: [{ card: {
              instance_id: "pack-1-card-1",
              name: "First Pull",
              set_code: "TST",
              collector_number: "101",
              rarity: "common",
              colors: ["W"],
              cmc: 1,
              type_line: "Creature — Test",
            }, count: 1, instance_ids: ["pack-1-card-1"] }] },
            { kind: "blue", total: 1, cards: [{ card: {
              instance_id: "pack-2-card-1",
              name: "Second Pull",
              set_code: "TST",
              collector_number: "102",
              rarity: "uncommon",
              colors: ["U"],
              cmc: 2,
              type_line: "Instant",
            }, count: 1, instance_ids: ["pack-2-card-1"] }] },
          ],
          type_groups: [
            { kind: "creature", total: 1, cards: [{ card: {
              instance_id: "pack-1-card-1",
              name: "First Pull",
              set_code: "TST",
              collector_number: "101",
              rarity: "common",
              colors: ["W"],
              cmc: 1,
              type_line: "Creature — Test",
            }, count: 1, instance_ids: ["pack-1-card-1"] }] },
            { kind: "instant", total: 1, cards: [{ card: {
              instance_id: "pack-2-card-1",
              name: "Second Pull",
              set_code: "TST",
              collector_number: "102",
              rarity: "uncommon",
              colors: ["U"],
              cmc: 2,
              type_line: "Instant",
            }, count: 1, instance_ids: ["pack-2-card-1"] }] },
          ],
          cmc_groups: [
            { kind: "mana_value1", total: 1, cards: [{ card: {
              instance_id: "pack-1-card-1",
              name: "First Pull",
              set_code: "TST",
              collector_number: "101",
              rarity: "common",
              colors: ["W"],
              cmc: 1,
              type_line: "Creature — Test",
            }, count: 1, instance_ids: ["pack-1-card-1"] }] },
            { kind: "mana_value2", total: 1, cards: [{ card: {
              instance_id: "pack-2-card-1",
              name: "Second Pull",
              set_code: "TST",
              collector_number: "102",
              rarity: "uncommon",
              colors: ["U"],
              cmc: 2,
              type_line: "Instant",
            }, count: 1, instance_ids: ["pack-2-card-1"] }] },
          ],
          rarity_groups: [
            { kind: "common", total: 1, cards: [{ card: {
              instance_id: "pack-1-card-1",
              name: "First Pull",
              set_code: "TST",
              collector_number: "101",
              rarity: "common",
              colors: ["W"],
              cmc: 1,
              type_line: "Creature — Test",
            }, count: 1, instance_ids: ["pack-1-card-1"] }] },
            { kind: "uncommon", total: 1, cards: [{ card: {
              instance_id: "pack-2-card-1",
              name: "Second Pull",
              set_code: "TST",
              collector_number: "102",
              rarity: "uncommon",
              colors: ["U"],
              cmc: 2,
              type_line: "Instant",
            }, count: 1, instance_ids: ["pack-2-card-1"] }] },
          ],
          type_filter_options: ["creature", "instant"],
          color_filter_options: ["white", "blue"],
          color_counts: { white: 1, blue: 1, black: 0, red: 0, green: 0 },
          workspace_capabilities: {
            rarity_group_order: ["mythic", "rare", "uncommon", "common", "rarity_other"],
          },
          workspace_row_classification: {
            creature_instance_ids: ["pack-1-card-1"],
            noncreature_instance_ids: ["pack-2-card-1"],
          },
        },
        sealed_packs: [
          [{
            instance_id: "pack-1-card-1",
            name: "First Pull",
            set_code: "TST",
            collector_number: "101",
            rarity: "common",
            colors: ["W"],
            cmc: 1,
            type_line: "Creature — Test",
          }],
          [{
            instance_id: "pack-2-card-1",
            name: "Second Pull",
            set_code: "TST",
            collector_number: "102",
            rarity: "uncommon",
            colors: ["U"],
            cmc: 2,
            type_line: "Instant",
          }],
        ],
        seats: [],
        cards_per_pack: 14,
        pack_count: 3,
        min_deck_size: 40,
        addable_cards: ["Plains", "Island", "Swamp", "Mountain", "Forest"],
      };
      const msg: DraftP2PMessage = {
        type: "draft_state_update",
        view: longView as unknown as DraftP2PMessage & { type: "draft_state_update" } extends { view: infer V } ? V : never,
      };

      const encoded = await encodeDraftWireMessage(msg);
      // Large messages use gzip format (0x01 prefix)
      expect(encoded[0]).toBe(0x01);

      const decoded = await decodeDraftWireMessage(encoded);
      expect(decoded).toEqual(msg);
      if (decoded.type === "draft_state_update") {
        expect(decoded.view.sealed_packs).toEqual(longView.sealed_packs);
        expect(decoded.view.pool_groups).toEqual(longView.pool_groups);
      }
    });

    it.each([
      { pool: ["Cube A", "Cube A", "Undealt sentinel"] },
      { pool: [] },
      // A guest-authority launch names no source: the host sends an explicit null.
      { pool: null },
      { pool: undefined },
    ])(
      "round-trips a deck-carrying draft match start message: $pool", async ({ pool }) => {
      const deck = {
        main_deck: ["Island"],
        sideboard: [],
        commander: [],
      };
      const msg: DraftP2PMessage = {
        type: "draft_match_start",
        launch: {
          type: "Bot",
          matchId: "round-1-table-1",
          round: 1,
          localSeat: 0,
          botSeat: 1,
          botName: "Bot 2",
          deckPayload: {
            player: deck,
            opponent: { main_deck: ["Mountain"], sideboard: [], commander: [] },
            ai_decks: [],
            booster_pack_pool: pool,
          },
          matchConfig: { match_type: "Bo1" },
          binding: {
            podId: "draft-1",
            matchId: "round-1-table-1",
            round: 1,
            sessionKey: "session-1",
            lease: "lease-1",
            nonce: "nonce-1",
            revision: 0,
            matchAuthoritySeat: 0,
          },
        },
      };

      const decoded = await decodeDraftWireMessage(await encodeDraftWireMessage(msg));
      expect(decoded).toEqual(msg);
    });

    it("round-trips a commander launch message", async () => {
      const msg: DraftP2PMessage = {
        type: "draft_commander_launch",
        launch: { ...commanderLaunch(), draftSetCodes: ["CMM"] },
      };

      const decoded = await decodeDraftWireMessage(await encodeDraftWireMessage(msg));
      expect(decoded).toEqual(msg);
    });

    it("rejects empty bytes", async () => {
      await expect(decodeDraftWireMessage(new Uint8Array([]))).rejects.toThrow("empty draft wire message");
    });

    it("rejects unknown format version", async () => {
      await expect(
        decodeDraftWireMessage(new Uint8Array([0x42, 0x00])),
      ).rejects.toThrow("unknown draft wire format version");
    });
  });
});

it("bounds exact intent and admits only a well-formed owner projection", () => {
  const intent = {
    type: "draft_submit_deck",
    submissionId: "twin-b",
    mainDeck: ["Typhoid Rats", "Forest"],
    commanders: [],
    copySelection: ["isd-foil", null],
    printings: [{
      section: "main_deck", name: "Forest", count: 1,
      printing: { set_code: "M21", collector_number: "272", finish: "nonfoil" },
    }],
  };
  const decoded = validateDraftMessage(intent);
  if (decoded.type !== "draft_submit_deck") throw new Error("expected an exact submission");
  expect(decoded.copySelection).toEqual(["isd-foil", null]);
  expect(decoded.printings).toEqual([{
    section: "main_deck", name: "Forest", count: 1,
    printing: { set_code: "M21", collector_number: "272" },
  }]);
  expect(() => validateDraftMessage({ ...intent, copySelection: Array(9161).fill(null) })).toThrow("copy selection");
  expect(() => validateDraftMessage({ ...intent, copySelection: ["é".repeat(65)] })).toThrow("copy selection");
  expect(() => validateDraftMessage({ ...intent, copySelection: Array(2) })).toThrow("copy selection");
  expect(() => validateDraftMessage({ ...intent, printings: Array(2049).fill(intent.printings[0]) })).toThrow("owner art");
  const { mainDeck, commanders, copySelection } = intent;
  const acceptedDeckOwner = {
    seat: 2, revision: 2, mainDeck, commanders, copySelection, companion: null, sideboardCopyIds: ["isd-nonfoil"],
  };
  const update = { type: "draft_state_update", view: validDraftView, acceptedDeckOwner };
  expect(validateDraftMessage(update)).toMatchObject({ acceptedDeckOwner });
  expect(() => validateDraftMessage({
    ...update, acceptedDeckOwner: { ...acceptedDeckOwner, revision: 0 },
  })).toThrow("accepted draft deck owner");
  expect(() => validateDraftMessage({
    ...update, acceptedDeckOwner: { ...acceptedDeckOwner, copySelection: ["isd-foil"] },
  })).toThrow("accepted draft deck owner");
  expect(() => validateDraftMessage({
    type: "draft_deck_submit_ack", submissionId: intent.submissionId, view: validDraftView,
    acceptedDeckOwner: { ...acceptedDeckOwner, sideboardCopyIds: undefined },
  })).toThrow("Missing accepted draft deck sideboard");
});

describe("normalizeDraftPlayerView lobby banner field validation", () => {
  const wrapWelcome = (viewOverrides: Record<string, unknown>) =>
    validateDraftMessage({
      type: "draft_welcome",
      draftProtocolVersion: DRAFT_PROTOCOL_VERSION,
      draftToken: "tok-1",
      seatIndex: 1,
      draftCode: "ABC123",
      workspaceState: null,
      view: {
        ...validDraftView,
        ...viewOverrides,
      },
    });

  it("accepts valid kind, pod_policy, pick_clock, tournament_format, post_draft_play, pack_count, and pack_set_codes", () => {
    const msg = wrapWelcome({
      kind: "Sealed",
      pod_policy: "Casual",
      pick_clock: "Inapplicable",
      tournament_format: "SingleElimination",
      post_draft_play: "TournamentPairings",
      pack_count: 6,
      pack_set_codes: ["TDM", "TDM", "TDM", "TDM", "TDM", "TDM"],
    });
    expect(msg.type).toBe("draft_welcome");
    if (msg.type === "draft_welcome") {
      expect(msg.view.kind).toBe("Sealed");
      expect(msg.view.pod_policy).toBe("Casual");
      expect(msg.view.pick_clock).toBe("Inapplicable");
      expect(msg.view.tournament_format).toBe("SingleElimination");
      expect(msg.view.post_draft_play).toBe("TournamentPairings");
      expect(msg.view.pack_count).toBe(6);
      expect(msg.view.pack_set_codes).toEqual(["TDM", "TDM", "TDM", "TDM", "TDM", "TDM"]);
    }

    const legacyMsg = wrapWelcome({
      kind: "Traditional",
      pod_policy: "Competitive",
      tournament_format: "Swiss",
      pack_count: 3,
      pack_set_codes: ["", "", ""],
    });
    expect(legacyMsg.type).toBe("draft_welcome");
    if (legacyMsg.type === "draft_welcome") {
      expect(legacyMsg.view.pick_clock).toBeUndefined();
    }
  });

  it.each([
    ["unknown kind", { kind: "toString" }, /kind must be a known draft kind/],
    ["non-string kind", { kind: 42 }, /kind must be a known draft kind/],
    ["unknown pod_policy", { pod_policy: "Relaxed" }, /pod_policy must be Competitive or Casual/],
    ["unknown pick_clock", { pick_clock: "Fast" }, /pick_clock must be Timed, Untimed, or Inapplicable/],
    ["unknown tournament_format", { tournament_format: "RoundRobin" }, /tournament_format must be Swiss or SingleElimination/],
    ["unknown post_draft_play", { post_draft_play: "Forever" }, /post_draft_play must be a known post-draft play mode/],
    ["negative pack_count", { pack_count: -1 }, /pack_count must be a u8 count/],
    ["fractional pack_count", { pack_count: 3.5 }, /pack_count must be a u8 count/],
    ["out-of-range pack_count", { pack_count: 256 }, /pack_count must be a u8 count/],
    ["non-array pack_set_codes", { pack_set_codes: "TDM" }, /pack_set_codes must be a string array/],
    ["non-string pack_set_codes entry", { pack_set_codes: ["TDM", 123] }, /pack_set_codes must be a string array/],
  ])("rejects %s on a peer view", (_label, overrides, pattern) => {
    expect(() => wrapWelcome(overrides)).toThrow(pattern);
  });
});

it("validates draft_log visibility, pack groups, seat bounds, and capacity on DraftPlayerView", () => {
  const seatView = {
    ...validDraftView,
    seats: [
      {
        seat_index: 0,
        display_name: "Alice",
        is_bot: false,
        connected: true,
        has_submitted_deck: false,
        pick_status: "Picked",
        active_pack_count: 0,
        drafted_card_count: 1,
        face_up_draft_cards: [],
      },
    ],
    draft_log: {
      visibility: "OwnSeatUntilComplete" as const,
      seats: [
        {
          seat_index: 0,
          packs: [
            {
              pack_number: 0,
              picks: [
                {
                  pack_number: 0,
                  pick_number: 0,
                  pack_cards: [
                    { instance_id: "c1", picked: true },
                    { instance_id: "c2", picked: false },
                  ],
                  picked_instance_ids: ["c1"],
                },
              ],
            },
          ],
        },
      ],
      cards: {
        c1: {
          instance_id: "c1",
          name: "Lightning Bolt",
          set_code: "TST",
          collector_number: "1",
          rarity: "common",
          printing: {
            set_code: "TST",
            collector_number: "1",
            finish: { intent: "foil" },
            resolved_finish: { foil: "standard" },
            automatic_art_catalog_version: 2,
          },
          colors: ["R"],
          cmc: 1,
          type_line: "Instant",
        },
        c2: {
          instance_id: "c2",
          name: "Cogwork Librarian",
          set_code: "CNS",
          collector_number: "58",
          rarity: "common",
          colors: [],
          cmc: 4,
          type_line: "Artifact Creature — Construct",
          // Cogwork Librarian carries the Draft additional-pick ability the
          // engine parser recognizes (unlike Grizzly Bears, which has no
          // Oracle text and cannot emit this draft effect).
          draft_effect: "additional_pick" as const,
        },
      },
    },
  };
  const decoded = validateDraftMessage({ type: "draft_state_update", view: seatView });
  if (decoded.type !== "draft_state_update") throw new Error("expected draft_state_update");
  expect(decoded.view.draft_log?.visibility).toBe("OwnSeatUntilComplete");
  expect(decoded.view.draft_log?.seats).toHaveLength(1);
  expect(decoded.view.draft_log?.seats[0]?.packs[0]?.picks[0]?.pack_cards[0]?.picked).toBe(true);
  expect(decoded.view.draft_log?.cards.c1?.name).toBe("Lightning Bolt");
  expect(decoded.view.draft_log?.cards.c1?.set_code).toBe("TST");
  expect(decoded.view.draft_log?.cards.c1?.collector_number).toBe("1");
  expect(decoded.view.draft_log?.cards.c1?.printing).toEqual({
    set_code: "TST",
    collector_number: "1",
    finish: { intent: "foil" },
    resolved_finish: { foil: "standard" },
    automatic_art_catalog_version: 2,
  });
  expect(decoded.view.draft_log?.cards.c2?.draft_effect).toBe("additional_pick");

  // Unknown visibility is rejected.
  expect(() => validateDraftMessage({
    type: "draft_state_update",
    view: {
      ...seatView,
      draft_log: {
        ...seatView.draft_log,
        visibility: "Everyone",
      },
    },
  })).toThrow("draft_log.visibility");

  // Non-boolean picked annotation is rejected.
  expect(() => validateDraftMessage({
    type: "draft_state_update",
    view: {
      ...seatView,
      draft_log: {
        ...seatView.draft_log,
        seats: [
          {
            seat_index: 0,
            packs: [
              {
                pack_number: 0,
                picks: [
                  {
                    pack_number: 0,
                    pick_number: 0,
                    pack_cards: [{ instance_id: "c1", picked: "yes" }],
                    picked_instance_ids: ["c1"],
                  },
                ],
              },
            ],
          },
        ],
      },
    },
  })).toThrow("picked must be a boolean");

  // Out-of-range seat index is rejected.
  expect(() => validateDraftMessage({
    type: "draft_state_update",
    view: {
      ...seatView,
      draft_log: {
        ...seatView.draft_log,
        seats: [{ seat_index: 3, packs: [] }],
      },
    },
  })).toThrow("draft_log.seats[0]");

  // Duplicate seat index is rejected.
  expect(() => validateDraftMessage({
    type: "draft_state_update",
    view: {
      ...seatView,
      seats: [...seatView.seats, { ...seatView.seats[0], seat_index: 1 }],
      draft_log: {
        ...seatView.draft_log,
        seats: [
          { seat_index: 0, packs: [] },
          { seat_index: 0, packs: [] },
        ],
      },
    },
  })).toThrow("duplicate draft_log.seats[1].seat_index");

  // Card map key mismatch is rejected.
  expect(() => validateDraftMessage({
    type: "draft_state_update",
    view: {
      ...seatView,
      draft_log: {
        ...seatView.draft_log,
        cards: {
          c1: { ...seatView.draft_log.cards.c1, instance_id: "different-id" },
        },
      },
    },
  })).toThrow("must match its map key");

  // Malformed printing and display metadata in catalog entries are rejected at the wire boundary.
  const malformedCatalogCards: Array<[string, Record<string, unknown>, string]> = [
    ["non-string set_code", { ...seatView.draft_log.cards.c1, set_code: 123 }, "set_code"],
    ["object set_code", { ...seatView.draft_log.cards.c1, set_code: { code: "TST" } }, "set_code"],
    ["non-string collector_number", { ...seatView.draft_log.cards.c1, collector_number: 42 }, "collector_number"],
    ["non-string type_line", { ...seatView.draft_log.cards.c1, type_line: { text: "Instant" } }, "type_line"],
    ["non-string rarity", { ...seatView.draft_log.cards.c1, rarity: true }, "rarity"],
    ["non-array colors", { ...seatView.draft_log.cards.c1, colors: "R" }, "colors"],
    ["non-string color entry", { ...seatView.draft_log.cards.c1, colors: [1] }, "colors[0]"],
    ["out-of-range cmc", { ...seatView.draft_log.cards.c1, cmc: 256 }, "cmc"],
    ["null printing", { ...seatView.draft_log.cards.c1, printing: null }, "printing"],
    [
      "non-string printing.set_code",
      { ...seatView.draft_log.cards.c1, printing: { set_code: 99, collector_number: "1" } },
      "printing.set_code",
    ],
    [
      "non-string printing.collector_number",
      { ...seatView.draft_log.cards.c1, printing: { set_code: "TST", collector_number: false } },
      "printing.collector_number",
    ],
    [
      "zero printing.automatic_art_catalog_version",
      {
        ...seatView.draft_log.cards.c1,
        printing: { set_code: "TST", collector_number: "1", automatic_art_catalog_version: 0 },
      },
      "automatic_art_catalog_version",
    ],
    [
      "non-JSON printing.finish",
      {
        ...seatView.draft_log.cards.c1,
        printing: { set_code: "TST", collector_number: "1", finish: Number.NaN },
      },
      "printing.finish",
    ],
    [
      "unknown printing.resolved_finish",
      {
        ...seatView.draft_log.cards.c1,
        printing: { set_code: "TST", collector_number: "1", resolved_finish: { foil: "hologram" } },
      },
      "resolved_finish",
    ],
    [
      "unknown draft_effect",
      { ...seatView.draft_log.cards.c1, draft_effect: "draw_seven" },
      "draft_effect",
    ],
  ];
  for (const [label, badCard, expectedError] of malformedCatalogCards) {
    expect(
      () => validateDraftMessage({
        type: "draft_state_update",
        view: {
          ...seatView,
          draft_log: {
            ...seatView.draft_log,
            cards: { c1: badCard },
          },
        },
      }),
      `expected rejection for ${label}`,
    ).toThrow(expectedError);
  }

  // A JSON-parsed __proto__ catalog key is stored as an own property without mutating the map's prototype.
  const protoCards = JSON.parse(
    `{"__proto__":${JSON.stringify({ ...seatView.draft_log.cards.c1, instance_id: "__proto__" })}}`,
  ) as Record<string, unknown>;
  const protoDecoded = validateDraftMessage({
    type: "draft_state_update",
    view: {
      ...seatView,
      draft_log: {
        ...seatView.draft_log,
        cards: protoCards,
      },
    },
  });
  if (protoDecoded.type !== "draft_state_update") throw new Error("expected draft_state_update");
  expect(Object.getPrototypeOf(protoDecoded.view.draft_log?.cards)).toBe(Object.prototype);
  expect(Object.hasOwn(protoDecoded.view.draft_log?.cards ?? {}, "__proto__")).toBe(true);

  // Over-capacity per-seat picks across pack groups are rejected.
  expect(() => validateDraftMessage({
    type: "draft_state_update",
    view: {
      ...seatView,
      draft_log: {
        ...seatView.draft_log,
        seats: [
          {
            seat_index: 0,
            packs: [
              {
                pack_number: 0,
                picks: Array.from({ length: 130 }, (_, i) => ({
                  pack_number: 0,
                  pick_number: i % 15,
                  pack_cards: [{ instance_id: "c1", picked: true }],
                  picked_instance_ids: ["c1"],
                })),
              },
              {
                pack_number: 1,
                picks: Array.from({ length: 127 }, (_, i) => ({
                  pack_number: 1,
                  pick_number: i % 15,
                  pack_cards: [{ instance_id: "c1", picked: true }],
                  picked_instance_ids: ["c1"],
                })),
              },
            ],
          },
        ],
      },
    },
  })).toThrow("draft_log.seats[0].packs");
});
