import { readFileSync } from "node:fs";
import { resolve } from "node:path";

import { afterEach, describe, expect, it, vi } from "vitest";
import type {
  DraftCardInstance,
  DraftPoolGroupKind,
  DraftPoolGroups,
  PoolListingProjection,
} from "../../../adapter/draft-adapter";
import { resolveWorkspacePolicyFake } from "../../../test/helpers/draftWorkspaceEngineFake";
import {
  addWorkspaceAddition,
  appendWorkspaceInstanceToResolvedDestination,
  applyWorkspaceSuggestion,
  createDraftWorkspaceState,
  clearWorkspaceDeck,
  deliveredGroupsProjection,
  moveWorkspaceInstance,
  NO_DECK_ONLY_IDS,
  projectWorkspaceRegistration,
  reconcileDraftWorkspace,
  registeredWorkspace,
  placeArrivingPoolCards,
  resolveWorkspacePickPlacement,
  rebuildWorkspaceZone,
  reconcileWorkspaceState,
  resolveAvailableBoardSort,
  updateWorkspacePlacement,
} from "../workspace/workspacePlacement";
import { MAX_MATERIALIZED_VIRTUAL_BASICS, type DraftWorkspaceState, type DraftZone } from "../workspace/types";
import type { DraftBoardPreferences } from "../workspace/workspacePreferences";
import { addVirtualBasic } from "../workspace/workspaceProjection";

// The engine's workspace policy is a controlled courier here: each test names
// the answer it hands back, and asserts what the client does with it.
const policyEngine = vi.hoisted(() => ({
  resolve: vi.fn(),
  plan: vi.fn(),
  register: vi.fn(),
}));
vi.mock("../../../adapter/draft-adapter", async (importOriginal) => ({
  ...await importOriginal<typeof import("../../../adapter/draft-adapter")>(),
  resolveWorkspacePolicy: (request: unknown) => policyEngine.resolve(request),
  planWorkspaceSuggestion: (request: unknown) => policyEngine.plan(request),
  resolveDeckRegistration: (request: unknown) => policyEngine.register(request),
}));
afterEach(() => {
  policyEngine.resolve.mockReset();
  policyEngine.plan.mockReset();
  policyEngine.register.mockReset();
});

function card(instanceId: string, name = "Shared Name"): DraftCardInstance {
  return {
    instance_id: instanceId,
    name,
    set_code: "TST",
    collector_number: instanceId,
    rarity: "common",
    colors: [],
    cmc: 1,
    type_line: "Card",
  };
}

/** The engine's projection by group, each group's copies in final order. */
function projectionOf(groups: ReadonlyArray<[DraftPoolGroupKind, string[]]>): PoolListingProjection {
  const total = groups.reduce((count, [, ids]) => count + ids.length, 0);
  return { groups: groups.map(([kind, ids]) => ({ kind, instance_ids: ids })), matching: total, total };
}

/** Lays a zone out from the engine's delivered groups: its projection without a secondary order. */
function arrange(
  state: DraftWorkspaceState,
  zone: DraftZone,
  pool: readonly DraftCardInstance[],
  poolGroups: DraftPoolGroups,
  preferences: DraftBoardPreferences,
): DraftWorkspaceState {
  const sort = resolveAvailableBoardSort(preferences.sort, poolGroups.workspace_capabilities);
  return rebuildWorkspaceZone(state, zone, pool, poolGroups, preferences, deliveredGroupsProjection(sort, poolGroups));
}

function groups(): DraftPoolGroups {
  return {
    color_groups: [], type_groups: [], cmc_groups: [], rarity_groups: [],
    type_filter_options: [], color_filter_options: [],
    color_counts: { white: 0, blue: 0, black: 0, red: 0, green: 0 },
    workspace_capabilities: { rarity_group_order: null },
    workspace_row_classification: { creature_instance_ids: [], noncreature_instance_ids: [] },
  };
}

function boardPreferences(): Record<DraftZone, DraftBoardPreferences> {
  return {
    deck: { sort: "cmc", order: "none", columnCount: 6, rows: "two", showHeaders: true },
    sideboard: { sort: "cmc", order: "none", columnCount: 6, rows: "two", showHeaders: true },
  };
}

describe("workspace placement", () => {

  describe("color sort with fewer columns than color groups", () => {
    const COLOR_KINDS: DraftPoolGroupKind[] = [
      "white", "blue", "black", "red", "green", "multicolor", "colorless",
    ];

    function sideboardColumns(columnCount: number): Record<string, number> {
      const pool = COLOR_KINDS.map((kind) => card(kind, kind));
      const colorGroups: DraftPoolGroups["color_groups"] = pool.map((entry, index) => ({
        kind: COLOR_KINDS[index],
        total: 1,
        cards: [{ card: entry, count: 1, instance_ids: [entry.instance_id] }],
      }));
      const state: DraftWorkspaceState = {
        ...createDraftWorkspaceState(),
        placements: Object.fromEntries(
          pool.map((entry) => [entry.instance_id, { zone: "sideboard", row: 0, column: 0, order: 0 }]),
        ),
      };
      const rebuilt = arrange(
        state,
        "sideboard",
        pool,
        { ...groups(), color_groups: colorGroups },
        { sort: "color", order: "none", columnCount, rows: "one", showHeaders: true },
      );
      return Object.fromEntries(
        COLOR_KINDS.map((kind) => [kind, rebuilt.placements[kind].column]),
      );
    }

    it("keeps_white_and_blue_in_their_own_columns_at_six_columns", () => {
      const columns = sideboardColumns(6);

      // Seven color groups on six columns: only the catch-all pair shares.
      expect(columns).toEqual({
        white: 0, blue: 1, black: 2, red: 3, green: 4, multicolor: 5, colorless: 5,
      });
    });

    // A later pick joins the column its group was sorted into, including a
    // column the allocator shared between groups, for every sort and count.
    function laterPicksJoinTheirGroupColumn(
      sort: "color" | "type",
      kinds: readonly DraftPoolGroupKind[],
      columnCount: number,
      traits: Record<string, Partial<DraftCardInstance>>,
    ): Record<string, [number, number]> {
      const pool = kinds.map((kind) => ({ ...card(kind, kind), ...traits[kind] }));
      const axis = pool.map((entry, index) => ({
        kind: kinds[index],
        total: 1,
        cards: [{ card: entry, count: 1, instance_ids: [entry.instance_id] }],
      }));
      const poolGroups = sort === "color"
        ? { ...groups(), color_groups: axis }
        : { ...groups(), type_groups: axis };
      const preferences: DraftBoardPreferences = { sort, order: "none", columnCount, rows: "one", showHeaders: true };
      const state: DraftWorkspaceState = {
        ...createDraftWorkspaceState(),
        placements: Object.fromEntries(
          pool.map((entry) => [entry.instance_id, { zone: "sideboard", row: 0, column: 0, order: 0 }]),
        ),
      };
      const rebuilt = arrange(state, "sideboard", pool, poolGroups, preferences);
      return Object.fromEntries(pool.map((entry) => [
        entry.name,
        [
          rebuilt.placements[entry.instance_id].column,
          resolveWorkspacePickPlacement(
            { ...entry, instance_id: `later-${entry.instance_id}` },
            "sideboard", pool, poolGroups, rebuilt, preferences,
          ).column,
        ] as [number, number],
      ]));
    }

    const COLOR_TRAITS: Record<string, Partial<DraftCardInstance>> = {
      white: { colors: ["W"] }, blue: { colors: ["U"] }, black: { colors: ["B"] },
      red: { colors: ["R"] }, green: { colors: ["G"] },
      multicolor: { colors: ["W", "U"] }, colorless: { colors: [] },
    };

    it("sends_later_picks_to_the_merged_column_after_a_six_column_sort", () => {
      const placed = laterPicksJoinTheirGroupColumn("color", COLOR_KINDS, 6, COLOR_TRAITS);
      expect(placed.multicolor).toEqual([5, 5]);
      expect(placed.colorless).toEqual([5, 5]);
      expect(placed.white).toEqual([0, 0]);
      expect(placed.blue).toEqual([1, 1]);
    });

    it("sends_later_picks_to_a_shared_column_when_the_pair_is_not_multicolor_and_colorless", () => {
      const noMulticolor = COLOR_KINDS.filter((kind) => kind !== "multicolor");
      const placed = laterPicksJoinTheirGroupColumn("color", noMulticolor, 5, COLOR_TRAITS);
      for (const [column, later] of Object.values(placed)) expect(later).toBe(column);
      // The tail pair really shares a column here, so this is the merged case.
      expect(placed.green[0]).toBe(placed.colorless[0]);
    });

    it("sends_later_type_sorted_picks_to_a_shared_column_with_a_planeswalker", () => {
      const kinds: DraftPoolGroupKind[] = [
        "creature", "instant", "sorcery", "enchantment", "artifact", "planeswalker", "land",
      ];
      const traits = Object.fromEntries(kinds.map((kind) => [kind, { type_line: kind }]));
      const placed = laterPicksJoinTheirGroupColumn("type", kinds, 6, traits);
      for (const [column, later] of Object.values(placed)) expect(later).toBe(column);
      expect(new Set(Object.values(placed).map(([column]) => column)).size).toBe(6);
    });

    // The board is sorted once and then edited, so the groups on screen drift
    // from the groups the sort laid out. A merged column must stay a destination.
    function sortedBoard(
      sort: "color" | "type",
      kinds: readonly DraftPoolGroupKind[],
      columnCount: number,
      traits: Record<string, Partial<DraftCardInstance>>,
      zone: "deck" | "sideboard",
    ) {
      const pool = kinds.map((kind) => ({ ...card(kind, kind), ...traits[kind] }));
      const poolGroups = groupsFor(sort, pool, kinds);
      const preferences: DraftBoardPreferences = { sort, order: "none", columnCount, rows: "one", showHeaders: true };
      const state: DraftWorkspaceState = {
        ...createDraftWorkspaceState(),
        placements: Object.fromEntries(
          pool.map((entry) => [entry.instance_id, { zone, row: 0, column: 0, order: 0 }]),
        ),
      };
      return { pool, poolGroups, preferences, rebuilt: arrange(state, zone, pool, poolGroups, preferences) };
    }

    function groupsFor(
      sort: "color" | "type",
      pool: readonly DraftCardInstance[],
      kinds: readonly DraftPoolGroupKind[],
    ): DraftPoolGroups {
      // One group per kind, in first-seen order, like the engine reports them.
      const byKind = new Map<DraftPoolGroupKind, DraftCardInstance[]>();
      pool.forEach((entry, index) => byKind.set(kinds[index], [...(byKind.get(kinds[index]) ?? []), entry]));
      const axis = [...byKind].map(([kind, entries]) => ({
        kind,
        total: entries.length,
        cards: entries.map((entry) => ({ card: entry, count: 1, instance_ids: [entry.instance_id] })),
      }));
      return sort === "color"
        ? { ...groups(), color_groups: axis }
        : { ...groups(), type_groups: axis };
    }

    const column = (placed: DraftWorkspaceState, id: string) => placed.placements[id].column;
    // The new card sits in the zone's first column, as reconcile defaults it.
    const withArrival = (
      state: DraftWorkspaceState, id: string, zone: "deck" | "sideboard",
    ): DraftWorkspaceState => ({
      ...state,
      placements: { ...state.placements, [id]: { zone, row: 0, column: 0, order: 0 } },
    });

    it("keeps_the_merged_column_a_destination_after_a_group_empties_out", () => {
      const { pool, poolGroups, preferences, rebuilt } = sortedBoard(
        "color", COLOR_KINDS, 6, COLOR_TRAITS, "sideboard",
      );
      // The only black card leaves for the deck: the zone now holds six groups.
      const moved: DraftWorkspaceState = {
        ...rebuilt,
        placements: { ...rebuilt.placements, black: { ...rebuilt.placements.black, zone: "deck" } },
      };
      for (const kind of ["multicolor", "colorless"]) {
        const later = { ...pool.find((entry) => entry.name === kind)!, instance_id: `later-${kind}` };
        expect(resolveWorkspacePickPlacement(
          later, "sideboard", pool, poolGroups, moved, preferences,
        ).column).toBe(column(rebuilt, kind));
      }
      expect(column(rebuilt, "multicolor")).toBe(5);
    });

    it("keeps_the_merged_column_a_destination_after_a_new_group_arrives", () => {
      const noMulticolor = COLOR_KINDS.filter((kind) => kind !== "multicolor");
      const sorted = sortedBoard("color", noMulticolor, 5, COLOR_TRAITS, "sideboard");
      // A multicolor card then joins the pool, so the engine now reports seven groups.
      const arrival = { ...card("arrival", "multicolor"), colors: ["W", "U"] };
      const pool = [...sorted.pool, arrival];
      const poolGroups = groupsFor("color", pool, [...noMulticolor, "multicolor"]);
      const board = withArrival(sorted.rebuilt, "arrival", "sideboard");
      const shared = column(sorted.rebuilt, "green");
      expect(column(sorted.rebuilt, "colorless")).toBe(shared);
      for (const kind of ["green", "colorless"]) {
        const later = { ...pool.find((entry) => entry.name === kind)!, instance_id: `later-${kind}` };
        expect(resolveWorkspacePickPlacement(
          later, "sideboard", pool, poolGroups, board, sorted.preferences,
        ).column).toBe(shared);
      }
    });

    it("keeps_a_type_sort_merged_column_a_destination_after_a_new_type_group_arrives", () => {
      const kinds: DraftPoolGroupKind[] = [
        "creature", "instant", "sorcery", "enchantment", "artifact", "planeswalker", "land",
      ];
      const traits = Object.fromEntries(kinds.map((kind) => [kind, { type_line: kind }]));
      const sorted = sortedBoard("type", kinds, 6, traits, "sideboard");
      const battle = { ...card("battle"), type_line: "Battle" };
      const pool = [...sorted.pool, battle];
      const poolGroups = groupsFor("type", pool, [...kinds, "other"]);
      const board = withArrival(sorted.rebuilt, "battle", "sideboard");
      for (const kind of ["planeswalker", "land"]) {
        const later = { ...pool.find((entry) => entry.name === kind)!, instance_id: `later-${kind}` };
        expect(resolveWorkspacePickPlacement(
          later, "sideboard", pool, poolGroups, board, sorted.preferences,
        ).column).toBe(column(sorted.rebuilt, kind));
      }
    });

    it("places_a_batch_of_arrivals_into_the_merged_column_after_a_group_empties_out", () => {
      const { pool, preferences, rebuilt } = sortedBoard(
        "color", COLOR_KINDS, 6, COLOR_TRAITS, "sideboard",
      );
      const arrivals = ["multicolor", "colorless"].map((kind) => (
        { ...pool.find((entry) => entry.name === kind)!, instance_id: `arrive-${kind}` }
      ));
      const grown = [...pool, ...arrivals];
      const grownGroups = groupsFor("color", grown, [
        ...COLOR_KINDS, "multicolor", "colorless",
      ]);
      expect(grownGroups.color_groups).toHaveLength(7);
      const state: DraftWorkspaceState = {
        ...rebuilt,
        placements: {
          ...rebuilt.placements,
          black: { ...rebuilt.placements.black, zone: "deck" },
          ...Object.fromEntries(arrivals.map((entry) => [
            entry.instance_id, { zone: "sideboard", row: 0, column: 0, order: 0 },
          ])),
        },
      };
      const placed = placeArrivingPoolCards(
        state, arrivals.map((entry) => entry.instance_id), grown, grownGroups, preferences,
      );
      expect(column(placed, "arrive-multicolor")).toBe(5);
      expect(column(placed, "arrive-colorless")).toBe(5);
    });

    // Boards built from named cards: [id, color group, zone].
    type Spec = readonly [string, DraftPoolGroupKind, "deck" | "sideboard"];
    function colorBoard(specs: readonly Spec[], columnCount: number) {
      const pool = specs.map(([id, kind]) => ({ ...card(id, id), colors: COLOR_TRAITS[kind].colors ?? [] }));
      const byKind = new Map<DraftPoolGroupKind, DraftCardInstance[]>();
      specs.forEach(([, kind], index) => byKind.set(kind, [...(byKind.get(kind) ?? []), pool[index]]));
      const poolGroups: DraftPoolGroups = {
        ...groups(),
        // The engine reports color groups in its fixed order, whatever the pool holds.
        color_groups: COLOR_KINDS.flatMap((kind) => (byKind.has(kind) ? [[kind, byKind.get(kind)!] as const] : [])).map(([kind, entries]) => ({
          kind,
          total: entries.length,
          cards: entries.map((entry) => ({ card: entry, count: 1, instance_ids: [entry.instance_id] })),
        })),
      };
      const preferences: DraftBoardPreferences = {
        order: "none",
        sort: "color", columnCount, rows: "one", showHeaders: true,
      };
      let state: DraftWorkspaceState = {
        ...createDraftWorkspaceState(),
        placements: Object.fromEntries(specs.map(([id, , zone]) => [
          id, { zone, row: 0, column: 0, order: 0 },
        ])),
      };
      state = arrange(state, "deck", pool, poolGroups, preferences);
      return { pool, poolGroups, preferences, state };
    }
    const pickFor = (
      board: ReturnType<typeof colorBoard>, state: DraftWorkspaceState, id: string, zone: "deck" | "sideboard",
    ) => resolveWorkspacePickPlacement(
      board.pool.find((entry) => entry.instance_id === id)!,
      zone, board.pool, board.poolGroups, state, board.preferences,
    ).column;
    const sendTo = (
      state: DraftWorkspaceState, id: string, zone: "deck" | "sideboard",
    ): DraftWorkspaceState => ({
      ...state,
      placements: { ...state.placements, [id]: { ...state.placements[id], zone } },
    });
    const dragTo = (state: DraftWorkspaceState, id: string, destination: number): DraftWorkspaceState => ({
      ...state,
      placements: { ...state.placements, [id]: { ...state.placements[id], column: destination } },
    });

    it("prefers_the_column_holding_only_the_group_over_a_column_the_player_mixed", () => {
      const board = colorBoard([
        ["opt", "blue", "deck"], ["plains", "colorless", "deck"], ["island", "colorless", "deck"],
        ["forest", "colorless", "sideboard"], ["pacifism", "white", "sideboard"],
      ], 2);
      expect([column(board.state, "opt"), column(board.state, "island")]).toEqual([0, 1]);
      // Plains is dragged into Opt's column: blue and colorless now share column 0 by hand.
      const mixed = dragTo(board.state, "plains", 0);
      expect(pickFor(board, mixed, "forest", "deck")).toBe(1);
    });

    it("keeps_a_pure_group_column_ahead_of_a_hand_mixed_column_with_five_colors", () => {
      const board = colorBoard([
        ["pacifism", "white", "deck"], ["opt", "blue", "deck"], ["night", "black", "deck"],
        ["shock", "red", "deck"], ["elves", "green", "deck"], ["bears", "green", "deck"],
        ["satyr", "multicolor", "sideboard"], ["manalith", "colorless", "sideboard"],
      ], 5);
      // Grizzly Bears is dragged into the red column.
      const mixed = dragTo(board.state, "bears", 3);
      expect(pickFor(board, mixed, "elves", "deck")).toBe(4);
    });

    // A returning card goes back to the column the sort gave its group, even
    // when no card of the group is left in the zone (the board alone cannot say).
    it("returns_a_card_beside_its_merged_partner_after_the_group_left", () => {
      const board = colorBoard([
        ["pacifism", "white", "deck"], ["satyr", "multicolor", "deck"],
        ["manalith", "colorless", "deck"],
      ], 2);
      expect([column(board.state, "pacifism"), column(board.state, "satyr")]).toEqual([0, 1]);
      expect(column(board.state, "manalith")).toBe(1);
      const away = sendTo(board.state, "manalith", "sideboard");
      expect(pickFor(board, away, "manalith", "deck")).toBe(1);
    });

    it("returns_a_card_to_the_column_its_group_had_in_the_zone_it_was_sorted_with", () => {
      // The sideboard group (black) was never in the deck: Opt sorted beside Plains.
      const never = colorBoard([
        ["pacifism", "white", "deck"], ["opt", "blue", "deck"], ["plains", "colorless", "deck"],
        ["night", "black", "sideboard"],
      ], 2);
      expect([column(never.state, "opt"), column(never.state, "plains")]).toEqual([1, 1]);
      expect(pickFor(never, sendTo(never.state, "opt", "sideboard"), "opt", "deck")).toBe(1);

      // The groups that left were in the deck: Opt sorted beside Pacifism.
      const left = colorBoard([
        ["pacifism", "white", "deck"], ["opt", "blue", "deck"],
        ["night", "black", "deck"], ["plains", "colorless", "deck"],
      ], 2);
      expect([column(left.state, "opt"), column(left.state, "night")]).toEqual([0, 1]);
      const away = sendTo(sendTo(left.state, "opt", "sideboard"), "plains", "sideboard");
      expect(pickFor(left, away, "opt", "deck")).toBe(0);
    });

    it("returns_either_half_of_a_six_column_merged_pair_to_column_five", () => {
      const board = colorBoard([
        ["pacifism", "white", "deck"], ["opt", "blue", "deck"], ["night", "black", "deck"],
        ["shock", "red", "deck"], ["elves", "green", "deck"],
        ["satyr", "multicolor", "deck"], ["manalith", "colorless", "deck"],
      ], 6);
      expect(pickFor(board, sendTo(board.state, "manalith", "sideboard"), "manalith", "deck")).toBe(5);
      expect(pickFor(board, sendTo(board.state, "satyr", "sideboard"), "satyr", "deck")).toBe(5);
    });

    it("returns a card to its merged column with added basics", () => {
      const board = colorBoard([
        ["pacifism", "white", "deck"], ["opt", "blue", "deck"], ["night", "black", "deck"],
        ["shock", "red", "deck"], ["elves", "green", "deck"],
        ["satyr", "multicolor", "deck"], ["manalith", "colorless", "deck"],
      ], 6);
      const { pool, poolGroups, preferences } = board;
      const zonePreferences = { deck: preferences, sideboard: preferences };
      const basic = { instanceId: "workspace-basic:plains", name: "Plains" };
      const withBasic = addVirtualBasic(board.state, pool, basic);
      const sorted = arrange(withBasic, "deck", pool, poolGroups, preferences);
      expect([column(sorted, "satyr"), column(sorted, "manalith"), column(sorted, basic.instanceId)])
        .toEqual([5, 5, 5]);

      const away = moveWorkspaceInstance(sorted, pool, poolGroups, zonePreferences, "satyr", {
        zone: "sideboard", column: 0, beforeInstanceId: null,
      }, NO_DECK_ONLY_IDS);
      expect(away.placements.satyr.zone).toBe("sideboard");
      const satyr = pool.find(({ instance_id }) => instance_id === "satyr")!;
      const returned = moveWorkspaceInstance(away, pool, poolGroups, zonePreferences, "satyr", {
        zone: "deck",
        ...resolveWorkspacePickPlacement(satyr, "deck", pool, poolGroups, away, preferences),
        beforeInstanceId: null,
      }, NO_DECK_ONLY_IDS);
      expect(returned.placements.satyr).toMatchObject({ zone: "deck", column: 5 });

      const unclassified = card("drafted-island", "Island");
      const expandedPool = [...pool, unclassified];
      const reconciled = reconcileWorkspaceState(away, expandedPool);
      const mixed = moveWorkspaceInstance(reconciled, expandedPool, poolGroups, zonePreferences, unclassified.instance_id, {
        zone: "deck", column: 5, beforeInstanceId: null,
      }, NO_DECK_ONLY_IDS);
      expect(column(mixed, unclassified.instance_id)).toBe(5);
      expect(pickFor({ ...board, pool: expandedPool }, mixed, "satyr", "deck")).toBe(0);
    });

    it("clears only the recorded layout of the zone switched to mana value", () => {
      const board = colorBoard([
        ["pacifism", "white", "deck"], ["manalith", "colorless", "sideboard"],
      ], 2);
      const both = arrange(board.state, "sideboard", board.pool, board.poolGroups, board.preferences);
      const resorted = arrange(both, "deck", board.pool, board.poolGroups, {
        ...board.preferences, sort: "cmc",
      });

      expect(board.state.recordedSortLayouts).toEqual({
        deck: { sort: "color", columnCount: 2, columns: { white: 0 } },
      });
      expect(resorted.recordedSortLayouts).toEqual({
        sideboard: { sort: "color", columnCount: 2, columns: { colorless: 0 } },
      });
      expect(both.recordedSortLayouts?.deck).toEqual(board.state.recordedSortLayouts?.deck);
    });

    it("stops_trusting_the_recorded_layout_once_a_group_was_moved_by_hand", () => {
      const board = colorBoard([
        ["pacifism", "white", "deck"], ["satyr", "multicolor", "deck"],
        ["manalith", "colorless", "deck"],
      ], 2);
      const away = sendTo(board.state, "manalith", "sideboard");
      expect(pickFor(board, away, "manalith", "deck")).toBe(1);
      // Pacifism is dragged out of its sorted column, so the recorded layout no
      // longer describes the board and the card takes the first empty column.
      const moved = dragTo(away, "pacifism", 1);
      expect(pickFor(board, moved, "manalith", "deck")).toBe(0);
    });

    it("folds_the_trailing_groups_first_as_columns_get_scarcer", () => {
      expect(sideboardColumns(5)).toEqual({
        white: 0, blue: 1, black: 2, red: 3, green: 3, multicolor: 4, colorless: 4,
      });
    });

    it("gives_each_group_a_column_when_there_is_room_and_spreads_when_far_short", () => {
      expect(sideboardColumns(7)).toEqual({
        white: 0, blue: 1, black: 2, red: 3, green: 4, multicolor: 5, colorless: 6,
      });
      // Two columns cannot be reached by pairing the tail, so the even spread stays.
      expect(sideboardColumns(2)).toEqual({
        white: 0, blue: 0, black: 0, red: 0, green: 1, multicolor: 1, colorless: 1,
      });
    });
  });
  // `draftStore.installWorkspace` and `multiplayerDraftStore.performPick` both
  // call `placeArrivingPoolCards` ahead of their own `applyDestination`. What
  // keeps a sideboard-bound pick out of the deck-sorted columns on those paths
  // is their own `ownPlacement` arm, not the deck-zone guard the second case
  // below pins: the card still carries reconcile's `"deck"` default when the
  // pass runs, so the zone test never fires for them. That guard is the
  // independent belt for a DIRECT caller that hands over an id already in the
  // sideboard, which is what the second case exercises.
  it("places_arriving_cards_into_the_columns_the_sort_means", () => {
    const pool = [{ ...card("cheap"), cmc: 1 }, { ...card("costly"), cmc: 5 }];
    const base = reconcileWorkspaceState(createDraftWorkspaceState(), pool);

    const placed = placeArrivingPoolCards(
      base, ["cheap", "costly"], pool, groups(), boardPreferences().sideboard,
    );

    // Six columns under a `cmc` sort, so `manaValueColumn` truncates and clamps
    // to 5 — a card reconcile had just defaulted to column 0.
    expect(base.placements.cheap.column).toBe(0);
    expect(placed.placements.cheap.column).toBe(1);
    expect(placed.placements.costly.column).toBe(5);
  });

  it("leaves_an_arriving_card_alone_when_its_placement_is_in_the_deck", () => {
    const pool = [{ ...card("costly"), cmc: 5 }];
    const sideboarded = { zone: "deck", row: 0, column: 0, order: 0 } as const;
    const base: DraftWorkspaceState = {
      ...createDraftWorkspaceState(),
      placements: { costly: sideboarded },
    };

    const placed = placeArrivingPoolCards(
      base, ["costly"], pool, groups(), boardPreferences().sideboard,
    );

    expect(placed.placements.costly).toEqual(sideboarded);
  });

  it("creates_no_placement_for_an_id_the_pool_does_not_hold", () => {
    // The id must already HOLD a deck placement, or this reaches the
    // `placement === undefined` guard instead and passes without ever
    // exercising the pool lookup it is named for. `reconcileWorkspaceState`
    // would strip a placement whose id is absent from the pool, so the base is
    // built directly.
    const pool = [card("present")];
    const ghost = { zone: "deck", row: 0, column: 0, order: 0 } as const;
    const base: DraftWorkspaceState = {
      ...createDraftWorkspaceState(),
      placements: { ghost },
    };

    const placed = placeArrivingPoolCards(
      base, ["ghost"], pool, groups(), boardPreferences().sideboard,
    );

    expect(placed.placements.ghost).toEqual(ghost);
  });

  it("reconciles_authoritative_instances_without_losing_manual_placement", () => {
    const manual = { zone: "sideboard", row: 1, column: 4, order: 7 } as const;
    const state: DraftWorkspaceState = {
      ...createDraftWorkspaceState(),
      placements: {
        first: manual,
        removed: { zone: "deck", row: 0, column: 0, order: 40 },
      },
      virtualBasics: [{ instanceId: "virtual", name: "Island" }],
    };

    const reconciled = reconcileWorkspaceState(state, [card("second"), card("first")]);

    expect(reconciled.placements.first).toBe(manual);
    expect(reconciled.placements).not.toHaveProperty("removed");
    expect(reconciled.placements.second).toEqual({ zone: "sideboard", row: 0, column: 0, order: 0 });
    expect(reconciled.placements.virtual).toEqual({ zone: "deck", row: 0, column: 0, order: 0 });
    expect(reconciled.virtualBasics).toEqual([{ instanceId: "virtual", name: "Island" }]);
  });

  it("keeps distinct same-name identities through pool reordering", () => {
    const initial = reconcileWorkspaceState(createDraftWorkspaceState(), [card("one"), card("two")]);
    const moved = updateWorkspacePlacement(
      initial,
      [card("one"), card("two")],
      "one",
      { zone: "deck", row: 0, column: 0, order: 0 },
    );

    const reconciled = reconcileWorkspaceState(moved, [card("two"), card("one")]);
    expect(reconciled).toBe(moved);
    expect(reconciled.placements.one.zone).toBe("deck");
    expect(reconciled.placements.two.zone).toBe("sideboard");
  });

  it("uses independent Pool and Deck row-zero column-zero orders for missing copies", () => {
    const state: DraftWorkspaceState = {
      ...createDraftWorkspaceState(),
      placements: {
        deck: { zone: "deck", row: 0, column: 0, order: 6 },
        otherRow: { zone: "deck", row: 1, column: 0, order: 99 },
        sideboard: { zone: "sideboard", row: 0, column: 0, order: 200 },
      },
      virtualBasics: [{ instanceId: "basic", name: "Wastes" }],
    };

    const reconciled = reconcileWorkspaceState(state, [
      card("deck"), card("otherRow"), card("sideboard"), card("missing"),
    ]);
    expect(reconciled.placements.missing).toEqual({ zone: "sideboard", row: 0, column: 0, order: 201 });
    expect(reconciled.placements.basic).toEqual({ zone: "deck", row: 0, column: 0, order: 7 });
  });

  it("drops virtual identities that collide with the authoritative pool", () => {
    const state: DraftWorkspaceState = {
      ...createDraftWorkspaceState(),
      placements: { collision: { zone: "sideboard", row: 0, column: 0, order: 0 } },
      virtualBasics: [
        { instanceId: "collision", name: "Island" },
        { instanceId: "virtual", name: "Plains" },
        { instanceId: "virtual", name: "Duplicate" },
      ],
    };

    const reconciled = reconcileWorkspaceState(state, [card("collision")]);
    expect(reconciled.virtualBasics).toEqual([{ instanceId: "virtual", name: "Plains" }]);
    expect(reconciled.placements.collision.zone).toBe("sideboard");
    expect(reconciled.placements.virtual.zone).toBe("deck");
  });

  it("rejects unknown identities and invalid coordinates", () => {
    const state = reconcileWorkspaceState(createDraftWorkspaceState(), [card("known")]);
    const placement = { zone: "sideboard", row: 0, column: 0, order: 0 } as const;

    expect(updateWorkspacePlacement(state, [card("known")], "unknown", placement)).toBe(state);
    expect(updateWorkspacePlacement(
      state,
      [card("known")],
      "known",
      { ...placement, row: -1 },
    )).toBe(state);
  });

  it("appends_a_reconciled_pick_to_the_exact_destination_without_touching_unrelated_stacks", () => {
    const pool = [card("source"), card("source-sibling"), card("first"), card("second"), card("unrelated")];
    const state = reconcileWorkspaceState({
      ...createDraftWorkspaceState(),
      placements: {
        source: { zone: "sideboard", column: 2, row: 1, order: 4 },
        "source-sibling": { zone: "sideboard", column: 2, row: 1, order: 9 },
        first: { zone: "deck", column: 4, row: 0, order: 3 },
        second: { zone: "deck", column: 4, row: 0, order: 8 },
        unrelated: { zone: "deck", column: 1, row: 0, order: 17 },
      },
    }, pool);

    const moved = appendWorkspaceInstanceToResolvedDestination(state, pool, "source", {
      zone: "deck", column: 4, row: 0,
    });

    expect(moved.placements["source-sibling"]).toEqual({ zone: "sideboard", column: 2, row: 1, order: 0 });
    expect(moved.placements.first).toEqual({ zone: "deck", column: 4, row: 0, order: 0 });
    expect(moved.placements.second).toEqual({ zone: "deck", column: 4, row: 0, order: 1 });
    expect(moved.placements.source).toEqual({ zone: "deck", column: 4, row: 0, order: 2 });
    expect(moved.placements.unrelated).toBe(state.placements.unrelated);
  });

  it("keeps_anchored_keyboard_reorder_and_rejects_invalid_anchors", () => {
    const pool = [card("source"), card("first"), card("second")];
    const state = reconcileWorkspaceState({
      ...createDraftWorkspaceState(),
      placements: {
        source: { zone: "deck", column: 3, row: 0, order: 1 },
        first: { zone: "deck", column: 3, row: 0, order: 0 },
        second: { zone: "deck", column: 3, row: 0, order: 2 },
      },
    }, pool);

    const moved = moveWorkspaceInstance(state, pool, groups(), boardPreferences(), "source", {
      zone: "deck", column: 3, row: 0, beforeInstanceId: "first",
    }, NO_DECK_ONLY_IDS);
    expect(moved.placements.source.order).toBe(0);
    expect(moved.placements.first.order).toBe(1);
    expect(moved.placements.second.order).toBe(2);

    expect(moveWorkspaceInstance(state, pool, groups(), boardPreferences(), "source", {
      zone: "deck", column: 3, row: 0, beforeInstanceId: "missing",
    }, NO_DECK_ONLY_IDS)).toBe(state);
    expect(moveWorkspaceInstance(state, pool, groups(), boardPreferences(), "source", {
      zone: "deck", column: 3, row: 0, beforeInstanceId: "source",
    }, NO_DECK_ONLY_IDS)).toBe(state);
  });
});

describe("clearing the Deck by the engine's classification", () => {
  const pool = [
    card("drafted", "The Prismatic Piper"),
    card("copy-in-pool", "The Prismatic Piper"),
    // A legacy instance whose printed type line says nothing: only the
    // engine's classification marks it basic.
    { ...card("snow", "Snow-Covered Wastes"), type_line: "" },
    { ...card("ruins", "Academy Ruins"), type_line: "Legendary Land" },
    { ...card("unknown", "Mystery Card"), type_line: "Creature" },
  ];
  const deck = { zone: "deck", row: 0, column: 0, order: 0 } as const;
  const side = { zone: "sideboard", row: 1, column: 2, order: 3 } as const;
  const state: DraftWorkspaceState = {
    ...createDraftWorkspaceState(),
    placements: {
      drafted: { ...deck, column: 2 }, snow: { ...deck, order: 1 },
      ruins: { ...deck, order: 2 }, "copy-in-pool": side, unknown: { ...deck, order: 5 },
      grant: { ...deck, order: 3 }, custom: { ...deck, order: 4 }, basic: { ...deck, column: 4 },
      "pool-custom": { ...side, order: 4 },
    },
    virtualBasics: [
      { instanceId: "grant", name: "The Prismatic Piper" },
      { instanceId: "custom", name: "Academy Ruins" },
      { instanceId: "basic", name: "Snow-Covered Wastes" },
      { instanceId: "pool-custom", name: "Walking Corpse" },
    ],
  };
  // What `analyze_workspace_deck` answers for this workspace: Mystery Card is
  // unresolved, so it is in neither list. Review F4: the engine names only Deck
  // additions; "pool-custom" is listed anyway to prove Clear never takes a
  // Pool copy whatever it is handed.
  const analysis = {
    nonbasic_physical_deck_ids: ["drafted", "ruins"],
    removable_virtual_ids: ["grant", "custom", "pool-custom"],
  };

  it("returns classified nonbasics, removes classified Deck additions and keeps basics, unknowns and the Pool", () => {
    const cleared = clearWorkspaceDeck(state, pool, groups(), boardPreferences(), analysis);
    expect(cleared).toMatchObject({ returned: 2, removed: 2 });
    const { workspace } = cleared;
    expect(workspace.placements.drafted.zone).toBe("sideboard");
    expect(workspace.placements.ruins.zone).toBe("sideboard");
    expect(workspace.placements["copy-in-pool"].zone).toBe("sideboard");
    expect(workspace.placements.snow).toMatchObject({ zone: "deck", row: 0, column: 0 });
    expect(workspace.placements.unknown.zone).toBe("deck");
    expect(workspace.placements.basic).toBe(state.placements.basic);
    expect(workspace.placements).not.toHaveProperty("grant");
    expect(workspace.placements).not.toHaveProperty("custom");
    // An ordinary addition already in the Pool stays in the Pool.
    expect(workspace.placements["pool-custom"]?.zone).toBe("sideboard");
    expect(workspace.virtualBasics).toEqual([
      { instanceId: "basic", name: "Snow-Covered Wastes" },
      { instanceId: "pool-custom", name: "Walking Corpse" },
    ]);
    // Clearing again with the engine's answer for the cleared Deck is a no-op.
    expect(clearWorkspaceDeck(workspace, pool, groups(), boardPreferences(), {
      nonbasic_physical_deck_ids: [],
      removable_virtual_ids: [],
    }).workspace).toBe(workspace);
  });

  it("refuses a Pool move only for the engine's Deck-only copies", () => {
    const target = { zone: "sideboard", column: 2, row: 1, beforeInstanceId: null } as const;
    const deckOnly = new Set(["grant"]);
    expect(moveWorkspaceInstance(state, pool, groups(), boardPreferences(), "drafted", target, deckOnly)
      .placements.drafted.zone).toBe("sideboard");
    expect(moveWorkspaceInstance(state, pool, groups(), boardPreferences(), "grant", target, deckOnly)).toBe(state);
    // The capability, not the card's name, decides: the same grant copy moves
    // when the engine does not list it, and an ordinary addition is refused
    // when it does.
    expect(moveWorkspaceInstance(state, pool, groups(), boardPreferences(), "grant", target, NO_DECK_ONLY_IDS)
      .placements.grant.zone).toBe("sideboard");
    expect(moveWorkspaceInstance(state, pool, groups(), boardPreferences(), "custom", target, new Set(["custom"])))
      .toBe(state);
  });
});

describe("reconciling through the engine's workspace policy", () => {
  const view = {
    pool: [card("drafted", "The Prismatic Piper")],
    addable_cards: ["Plains"],
    grantable_commander_fillers: [
      { card_name: "The Prismatic Piper", max_copies: 2 },
      { card_name: "Faceless One", max_copies: 2 },
    ],
  };
  const deck = { zone: "deck", row: 0, column: 0, order: 0 } as const;
  const side = { zone: "sideboard", row: 1, column: 2, order: 3 } as const;
  const legacy: DraftWorkspaceState = {
    ...createDraftWorkspaceState(),
    placements: {
      drafted: side,
      kept: deck,
      displaced: { ...side, order: 4 },
      "faceless-kept": { ...deck, order: 1 },
    },
    virtualBasics: [
      { instanceId: "kept", name: "The Prismatic Piper" },
      { instanceId: "displaced", name: "The Prismatic Piper" },
      { instanceId: "faceless-kept", name: "Faceless One" },
    ],
  };

  it("projects exact virtual identities and zones, and applies exactly the returned removals", () => {
    // A controlled answer naming one id the client would never pick by name.
    policyEngine.resolve.mockReturnValue({
      addable: [], remaining_materialization: 997, virtual_deck_only_ids: [], remove_virtual_ids: ["faceless-kept"],
    });
    const { workspace, repairedIds } = reconcileDraftWorkspace(legacy, view);
    expect(policyEngine.resolve).toHaveBeenCalledWith({
      addable_cards: ["Plains"],
      grantable_commander_fillers: view.grantable_commander_fillers,
      virtual_copies: [
        { instance_id: "kept", name: "The Prismatic Piper", zone: "deck" },
        { instance_id: "displaced", name: "The Prismatic Piper", zone: "pool" },
        { instance_id: "faceless-kept", name: "Faceless One", zone: "deck" },
      ],
      drafted_deck: [],
    });
    expect(repairedIds).toEqual(["faceless-kept"]);
    expect(workspace.virtualBasics.map(({ instanceId }) => instanceId)).toEqual(["kept", "displaced"]);
    expect(workspace.placements).not.toHaveProperty("faceless-kept");
    expect(workspace.placements.drafted).toBe(side);
  });

  it("repairs the displaced grant with its placement and keeps the drafted twin", () => {
    policyEngine.resolve.mockImplementation(resolveWorkspacePolicyFake);
    const { workspace, repairedIds } = reconcileDraftWorkspace(legacy, view);
    expect(repairedIds).toEqual(["displaced"]);
    expect(workspace.virtualBasics.map(({ instanceId }) => instanceId)).toEqual(["kept", "faceless-kept"]);
    expect(workspace.placements).not.toHaveProperty("displaced");
    expect(workspace.placements.drafted).toBe(side);
    expect(workspace.placements.kept).toBe(deck);
    // An already repaired workspace is returned unchanged: no publication echo.
    expect(reconcileDraftWorkspace(workspace, view)).toEqual({ workspace, repairedIds: [] });
  });

  it("never asks the engine about colliding identities and skips a workspace without additions", () => {
    policyEngine.resolve.mockImplementation(resolveWorkspacePolicyFake);
    const collided: DraftWorkspaceState = {
      ...legacy,
      virtualBasics: [...legacy.virtualBasics, { instanceId: "drafted", name: "The Prismatic Piper" }],
    };
    reconcileDraftWorkspace(collided, view);
    expect(policyEngine.resolve.mock.calls[0][0].virtual_copies.map(
      ({ instance_id }: { instance_id: string }) => instance_id,
    )).toEqual(["kept", "displaced", "faceless-kept"]);
    policyEngine.resolve.mockClear();
    const empty = reconcileWorkspaceState(createDraftWorkspaceState(), view.pool);
    expect(reconcileDraftWorkspace(empty, view).workspace).toBe(empty);
    expect(policyEngine.resolve).not.toHaveBeenCalled();
  });

  it("adds a replacement against the repaired workspace, installing both together", () => {
    policyEngine.resolve.mockImplementation(resolveWorkspacePolicyFake);
    const atCap: DraftWorkspaceState = {
      ...legacy,
      virtualBasics: legacy.virtualBasics.filter(({ instanceId }) => instanceId !== "faceless-kept"),
    };
    const next = addWorkspaceAddition(atCap, view, "The Prismatic Piper");
    expect(next).not.toBeNull();
    const ids = next!.virtualBasics.map(({ instanceId }) => instanceId);
    expect(ids).toHaveLength(2);
    expect(ids[0]).toBe("kept");
    expect(ids).not.toContain("displaced");
    expect(next!.placements).not.toHaveProperty("displaced");
    expect(next!.placements[ids[1]].zone).toBe("deck");
    // At the exact cap the engine admits no third copy.
    expect(addWorkspaceAddition(next!, view, "The Prismatic Piper")).toBeNull();
    // Without the engine nothing is added.
    policyEngine.resolve.mockReturnValue(null);
    expect(addWorkspaceAddition(atCap, view, "Plains")).toBeNull();
  });

  it("applies the engine's suggestion plan and sanitizes quantities at the boundary", () => {
    policyEngine.plan.mockReturnValue({
      remove_virtual_ids: ["displaced"],
      additions: [{ name: "Plains", count: 2 }],
    });
    const next = applyWorkspaceSuggestion(legacy, view, "AutoLands", {
      Plains: 2, Island: -3, Swamp: Number.NaN, Forest: "7", Mountain: 2.5,
    });
    expect(policyEngine.plan).toHaveBeenCalledWith(expect.objectContaining({
      mode: "AutoLands",
      requested: { Plains: 2, Mountain: 2 },
    }));
    expect(next!.virtualBasics.map(({ name }) => name)).toEqual([
      "The Prismatic Piper", "Faceless One", "Plains", "Plains",
    ]);
    expect(next!.placements).not.toHaveProperty("displaced");
    policyEngine.plan.mockReturnValue({ remove_virtual_ids: [], additions: [] });
    expect(applyWorkspaceSuggestion(legacy, view, "AutoLands", {})).toBe(legacy);
  });
});

describe("the materialization ceiling", () => {
  it("matches draft-core's MAX_MATERIALIZED_VIRTUAL_ADDITIONS", () => {
    const rust = readFileSync(resolve(__dirname, "../../../../../crates/draft-core/src/workspace.rs"), "utf8");
    const declared = /pub const MAX_MATERIALIZED_VIRTUAL_ADDITIONS: u32 = (\d+);/.exec(rust);
    expect(Number(declared?.[1])).toBe(MAX_MATERIALIZED_VIRTUAL_BASICS);
  });
});

// Fix review F1: the registration is the engine's; the client builds the
// request from Deck membership and applies the engine's answer as placement
// geometry only.
describe("the engine-resolved deck registration", () => {
  const forest = card("forest", "Forest");
  const bear1 = card("bear-1", "Bear");
  const bear2 = card("bear-2", "Bear");
  const pool = [forest, bear1, bear2];
  const seat = (zone: "deck" | "sideboard", order: number) => ({ zone, row: 0, column: 0, order });
  const workspace: DraftWorkspaceState = {
    ...createDraftWorkspaceState(),
    placements: {
      forest: seat("sideboard", 0), "bear-1": seat("deck", 0), "bear-2": seat("sideboard", 1),
      "added-forest": seat("deck", 1), "added-island": seat("deck", 2), "staged-ruins": seat("sideboard", 2),
    },
    virtualBasics: [
      { instanceId: "added-forest", name: "Forest" },
      { instanceId: "added-island", name: "Island" },
      { instanceId: "staged-ruins", name: "Academy Ruins" },
    ],
  };
  const answer = {
    main_deck: ["Bear", "Forest", "Island"],
    sideboard: ["Bear"],
    sideboard_instance_ids: ["bear-2"],
    stand_ins: [{ added_instance_id: "added-forest", drafted_instance_id: "forest" }],
  };

  it.each(["names", "exact-copies"] as const)("asks the engine on the %s route about the Deck alone", (route) => {
    policyEngine.register.mockReturnValue(answer);
    expect(projectWorkspaceRegistration(workspace, pool, route)).toEqual({
      mainDeck: answer.main_deck, sideboard: answer.sideboard,
    });
    expect(policyEngine.register).toHaveBeenCalledWith({
      route,
      pool: [
        { instance_id: "forest", name: "Forest" },
        { instance_id: "bear-1", name: "Bear" },
        { instance_id: "bear-2", name: "Bear" },
      ],
      main_deck: [
        { kind: "drafted", instance_id: "bear-1" },
        { kind: "added", instance_id: "added-forest", name: "Forest" },
        { kind: "added", instance_id: "added-island", name: "Island" },
      ],
    });
  });

  it("seats each drafted stand-in where its addition sat, and drops staged additions", () => {
    policyEngine.register.mockReturnValue(answer);
    const registered = registeredWorkspace(workspace, pool, "names")!;
    expect(registered.placements.forest).toEqual(workspace.placements["added-forest"]);
    expect(registered.virtualBasics).toEqual([{ instanceId: "added-island", name: "Island" }]);
    expect(registered.placements).not.toHaveProperty("added-forest");
    expect(registered.placements).not.toHaveProperty("staged-ruins");
    // No stand-ins (the exact-copy route): the drafted Forest stays in the Pool.
    policyEngine.register.mockReturnValue({ ...answer, stand_ins: [] });
    const exact = registeredWorkspace(workspace, pool, "exact-copies")!;
    expect(exact.placements.forest).toEqual(workspace.placements.forest);
    expect(exact.virtualBasics.map(({ name }) => name)).toEqual(["Forest", "Island"]);
  });

  it("resolves nothing while the engine is not prepared", () => {
    policyEngine.register.mockReturnValue(null);
    expect(projectWorkspaceRegistration(workspace, pool, "names")).toBeNull();
    expect(registeredWorkspace(workspace, pool, "names")).toBeNull();
  });
});

describe("secondary workspace order", () => {
  const six = { ...card("six"), cmc: 6 };
  const seven = { ...card("seven"), cmc: 7 };
  const eight = { ...card("eight"), cmc: 8 };
  const two = { ...card("two"), cmc: 2 };
  const pool = [eight, six, seven, two];
  const poolGroups = {
    ...groups(),
    cmc_groups: [
      { kind: "mana_value2" as const, total: 1, cards: [{ card: two, count: 1, instance_ids: ["two"] }] },
      { kind: "mana_value6_plus" as const, total: 3, cards: [{ card: six, count: 3, instance_ids: ["six", "seven", "eight"] }] },
    ],
  };
  const initial: DraftWorkspaceState = {
    ...createDraftWorkspaceState(),
    virtualBasics: [{ instanceId: "basic", name: "Island" }],
    placements: {
      eight: { zone: "deck", column: 0, row: 0, order: 0 },
      six: { zone: "deck", column: 0, row: 0, order: 1 },
      seven: { zone: "deck", column: 0, row: 0, order: 2 },
      two: { zone: "deck", column: 0, row: 0, order: 3 },
      basic: { zone: "deck", column: 0, row: 0, order: 4 },
    },
  };

  it("returns only delivered groups when collapsed copies are missing", () => {
    const partial = { ...poolGroups, cmc_groups: [
      { kind: "mana_value2" as const, total: 2, cards: [{ card: two, count: 2, instance_ids: ["two"] }] },
    ] };
    expect(deliveredGroupsProjection("cmc", partial)).toEqual({
      groups: [{ kind: "mana_value2", instance_ids: ["two"] }],
    });
  });

  it("lays a CMC board out in the engine's group order with no secondary order", () => {
    expect(arrange(initial, "deck", pool, poolGroups, {
      sort: "cmc", order: "none", columnCount: 3, rows: "one", showHeaders: true,
    })).toEqual({
      ...initial,
      placements: {
        two: { zone: "deck", column: 2, row: 0, order: 0 },
        six: { zone: "deck", column: 2, row: 0, order: 1 },
        seven: { zone: "deck", column: 2, row: 0, order: 2 },
        eight: { zone: "deck", column: 2, row: 0, order: 3 },
        basic: { zone: "deck", column: 2, row: 0, order: 4 },
      },
    });
  });

  it.each(["one", "two"] as const)("keeps sparse CMC columns and virtual slots with %s row mode", (rows) => {
    const configured: DraftBoardPreferences = {
      sort: "cmc", order: "name", columnCount: 3, rows, showHeaders: true,
    };
    const workspace = {
      ...initial,
      placements: {
        ...initial.placements,
        seven: { ...initial.placements.seven, row: rows === "two" ? 1 : 0 },
      },
    };
    const baseline = arrange(workspace, "deck", pool, poolGroups, configured);
    const ranked = rebuildWorkspaceZone(workspace, "deck", pool, poolGroups, configured,
      projectionOf([["mana_value6_plus", ["six", "eight", "seven"]], ["mana_value2", ["two"]]]));
    for (const id of Object.keys(initial.placements)) {
      expect(ranked.placements[id]).toMatchObject({
        column: baseline.placements[id].column, row: baseline.placements[id].row,
      });
    }
    expect(ranked.placements.basic).toEqual(baseline.placements.basic);
    // Exactly the engine's final order: its groups first, then within each.
    expect(ranked.placements.six.order).toBe(0);
    expect(ranked.placements.six.order).toBeLessThan(ranked.placements.eight.order);
    expect(ranked.placements.eight.order).toBeLessThan(ranked.placements.two.order);
  });

  it("ranks a shared mana-value column by the engine's mana-value groups", () => {
    // The engine's groups, not the cards' raw mana values, decide which group
    // leads a shared column: here it puts Late's group before Early's.
    const early = { ...card("early", "Early"), cmc: 1 };
    const late = { ...card("late", "Late"), cmc: 2 };
    const projection: DraftPoolGroups = {
      ...groups(),
      cmc_groups: [
        { kind: "mana_value2", total: 1, cards: [{ card: late, count: 1, instance_ids: ["late"] }] },
        { kind: "mana_value3", total: 1, cards: [{ card: early, count: 1, instance_ids: ["early"] }] },
      ],
    };
    const workspace: DraftWorkspaceState = {
      ...createDraftWorkspaceState(),
      placements: {
        early: { zone: "sideboard", column: 0, row: 0, order: 0 },
        late: { zone: "sideboard", column: 0, row: 0, order: 1 },
      },
    };
    const sorted = rebuildWorkspaceZone(workspace, "sideboard", [early, late], projection, {
      sort: "cmc", order: "name", columnCount: 2, rows: "one", showHeaders: true,
    }, deliveredGroupsProjection("cmc", projection));
    // Both mana values share the last column, as the column allocator puts them.
    expect(sorted.placements.early.column).toBe(1);
    expect(sorted.placements.late.column).toBe(1);
    expect(sorted.placements.late.order).toBeLessThan(sorted.placements.early.order);
  });

  it("keeps group priority in a shared column and applies permutation within each group", () => {
    const entries = [
      { ...card("creature-a"), type_line: "Creature" },
      { ...card("creature-b"), type_line: "Creature" },
      { ...card("instant"), type_line: "Instant" },
      { ...card("land-a"), type_line: "Land" },
      { ...card("land-b"), type_line: "Land" },
    ];
    const typeGroups: DraftPoolGroups["type_groups"] = (["creature", "instant", "land"] as const).map((kind) => {
      const matching = entries.filter((entry) => entry.type_line.toLowerCase() === kind);
      return {
        kind, total: matching.length,
        cards: matching.map((entry) => ({ card: entry, count: 1, instance_ids: [entry.instance_id] })),
      };
    });
    const workspace: DraftWorkspaceState = {
      ...createDraftWorkspaceState(),
      placements: Object.fromEntries(entries.map((entry, order) => [
        entry.instance_id, { zone: "sideboard", column: 0, row: 0, order },
      ])),
    };
    const preferences: DraftBoardPreferences = { sort: "type", order: "name", columnCount: 2, rows: "one", showHeaders: true };
    const projection = { ...groups(), type_groups: typeGroups };
    const baseline = arrange(workspace, "sideboard", entries, projection, preferences);
    for (const order of ["name", "cmc", "rarity", "color"] as const) {
      // The engine's final order: its type groups first, each ordered by the key.
      const engineOrder = projectionOf([
        ["creature", ["creature-b", "creature-a"]], ["instant", ["instant"]], ["land", ["land-b", "land-a"]],
      ]);
      const sorted = rebuildWorkspaceZone(workspace, "sideboard", entries, projection, { ...preferences, order }, engineOrder);
      for (const { instance_id } of entries) {
        expect(sorted.placements[instance_id].column).toBe(baseline.placements[instance_id].column);
      }
      expect(sorted.recordedSortLayouts).toEqual(baseline.recordedSortLayouts);
      expect(sorted.placements.instant.column).toBe(sorted.placements["land-b"].column);
      expect(sorted.placements.instant.order).toBeLessThan(sorted.placements["land-b"].order);
      expect(sorted.placements["land-b"].order).toBeLessThan(sorted.placements["land-a"].order);
      expect(sorted.placements["creature-b"].order).toBeLessThan(sorted.placements["creature-a"].order);

      // Arrivals land in the Pool and keep their group's column, after its cards.
      const arrival = { ...card("land-new", "Aardvark"), type_line: "Land" };
      const nextPool = [...entries, arrival];
      const appended = placeArrivingPoolCards(
        reconcileWorkspaceState(sorted, nextPool),
        [arrival.instance_id],
        nextPool,
        projection,
        { ...preferences, order },
      );
      for (const { instance_id } of entries) {
        expect(appended.placements[instance_id]).toEqual(sorted.placements[instance_id]);
      }
      const land = sorted.placements["land-a"];
      expect(appended.placements["land-new"]).toEqual({ ...land, order: land.order + 1 });
    }
  });
});
