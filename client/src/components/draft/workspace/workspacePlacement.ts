import type { ParseKeys } from "i18next";
import {
  planWorkspaceSuggestion,
  resolveDeckRegistration,
  resolveWorkspacePolicy,
  type DeckRegistrationRoute,
  type DraftCardInstance,
  type DraftRegistration,
  type DraftRegistrationRequest,
  type DraftPoolGroup,
  type DraftPlayerView,
  type DraftPoolGroupKind,
  type DraftPoolGroups,
  type DraftWorkspaceCapabilities,
  type DraftWorkspaceDeckAnalysis,
  type DraftWorkspacePolicy,
  type DraftWorkspacePolicyRequest,
  type DraftWorkspaceSuggestionMode,
  type DraftWorkspaceZone,
  type PoolGroupingKey,
  type PoolListingProjection,
  type PoolListingGroup,
} from "../../../adapter/draft-adapter";
import type { SourcePrinting } from "../../../hooks/useCardImage";
import type { CardHoverInfo } from "../../card/CardPreview";
import { POOL_GROUP_LABEL_KEYS } from "../poolGroupLabels";
import { addVirtualBasic, removeVirtualBasic, type DraftWorkspacePartition } from "./workspaceProjection";
import {
  DRAFT_WORKSPACE_SCHEMA_VERSION,
  SORT_GROUP_KINDS,
  MAX_MATERIALIZED_VIRTUAL_BASICS,
  type DraftCardPlacement,
  type DraftWorkspaceState,
  type DraftWorkspaceVirtualBasic,
  type DraftZone,
} from "./types";
import {
  DEFAULT_BOARD_ORDERING,
  DRAFT_WORKSPACE_COLUMN_MAX,
  DRAFT_WORKSPACE_COLUMN_MIN,
  type DraftBoardPreferences,
  type DraftBoardSort,
} from "./workspacePreferences";

export const DEFAULT_PHYSICAL_DRAFT_ZONE = "sideboard" satisfies DraftZone;

/** The view fields the engine's workspace policy reads. */
export type WorkspacePolicyView = Pick<
  DraftPlayerView,
  "pool" | "addable_cards" | "grantable_commander_fillers"
>;

/**
 * The virtual additions that survive structural reconciliation: duplicate
 * identities and identities colliding with a pool instance are dropped, as
 * `reconcileWorkspaceState` drops them, so the engine is only ever asked about
 * (and only ever names) identities the workspace can act on.
 */
function structuralVirtualCopies(
  state: DraftWorkspaceState,
  pool: readonly DraftCardInstance[],
): DraftWorkspaceVirtualBasic[] {
  const poolInstanceIds = new Set(pool.map((card) => card.instance_id));
  const seen = new Set<string>();
  return state.virtualBasics.filter((basic) => {
    if (poolInstanceIds.has(basic.instanceId) || seen.has(basic.instanceId)) return false;
    seen.add(basic.instanceId);
    return true;
  });
}

function policyZone(placement: DraftCardPlacement | undefined): DraftWorkspaceZone {
  if (placement === undefined) return "unplaced";
  return placement.zone === "deck" ? "deck" : "pool";
}

/** Project the workspace's Deck, its virtual additions and the view's authority for the engine. */
export function workspacePolicyRequest(
  state: DraftWorkspaceState,
  view: WorkspacePolicyView,
): DraftWorkspacePolicyRequest {
  const deckPoolCards = view.pool
    .filter((card) => state.placements[card.instance_id]?.zone === "deck");
  const deckBasicLands = [...new Set(
    deckPoolCards
      .filter((card) => card.land_kind === "basic")
      .map((card) => card.name),
  )];
  return {
    addable_cards: view.addable_cards,
    grantable_commander_fillers: view.grantable_commander_fillers ?? [],
    virtual_copies: structuralVirtualCopies(state, view.pool).map((basic) => ({
      instance_id: basic.instanceId,
      name: basic.name,
      zone: policyZone(state.placements[basic.instanceId]),
    })),
    drafted_deck: deckPoolCards.map((card) => card.name),
    ...(deckBasicLands.length > 0 ? { deck_basic_lands: deckBasicLands } : {}),
  };
}

/**
 * The engine's addition capabilities for `state`, or `null` while the draft
 * engine is not prepared (every capability then reads as unavailable).
 */
export function resolveDraftWorkspacePolicy(
  state: DraftWorkspaceState,
  view: WorkspacePolicyView,
): DraftWorkspacePolicy | null {
  return resolveWorkspacePolicy(workspacePolicyRequest(state, view));
}

/** How many more copies of `name` the engine's policy admits; 0 when it admits none. */
export function workspaceAdditionCapacity(policy: DraftWorkspacePolicy | null, name: string): number {
  return policy?.addable.find((entry) => entry.name === name)?.remaining ?? 0;
}

function removeVirtualInstance(state: DraftWorkspaceState, instanceId: string): DraftWorkspaceState {
  let next = state;
  for (let removed = removeVirtualBasic(next, instanceId); removed !== next; removed = removeVirtualBasic(next, instanceId)) {
    next = removed;
  }
  return next;
}

export interface ReconciledDraftWorkspace {
  workspace: DraftWorkspaceState;
  /** The virtual identities the engine's policy removed. */
  repairedIds: readonly string[];
}

/**
 * The registration request for a workspace's Deck on `route`: the seat's
 * drafted copies, and each Deck card as the drafted copy it is or the addition
 * it is (an addition staged in the Pool is no card of the deck).
 */
export function workspaceRegistrationRequest(
  state: DraftWorkspaceState,
  pool: readonly DraftCardInstance[],
  route: DeckRegistrationRoute,
): DraftRegistrationRequest {
  return {
    route,
    pool: pool.map(({ instance_id, name }) => ({ instance_id, name })),
    main_deck: [
      ...pool
        .filter((card) => state.placements[card.instance_id]?.zone === "deck")
        .map((card) => ({ kind: "drafted" as const, instance_id: card.instance_id })),
      ...state.virtualBasics
        .filter(({ instanceId }) => state.placements[instanceId]?.zone === "deck")
        .map(({ instanceId, name }) => ({ kind: "added" as const, instance_id: instanceId, name })),
    ],
  };
}

/** The engine's registration of a workspace's Deck on `route`, or `null` while the engine is not prepared. */
export function resolveWorkspaceRegistration(
  state: DraftWorkspaceState,
  pool: readonly DraftCardInstance[],
  route: DeckRegistrationRoute,
): DraftRegistration | null {
  return resolveDeckRegistration(workspaceRegistrationRequest(state, pool, route));
}

/**
 * The deck a submission on `route` registers -- main deck and sideboard -- as
 * the engine resolves it (CR 100.4b), or `null` while it is not prepared.
 */
export function projectWorkspaceRegistration(
  state: DraftWorkspaceState,
  pool: readonly DraftCardInstance[],
  route: DeckRegistrationRoute,
): DraftWorkspacePartition | null {
  const registration = resolveWorkspaceRegistration(state, pool, route);
  return registration === null ? null : { mainDeck: registration.main_deck, sideboard: registration.sideboard };
}

/**
 * The workspace a submission on `route` registered, arranged as the engine's
 * registration reads it, or `null` while the engine is not prepared: without
 * the additions staged in the Pool (never part of the deck), and with each
 * drafted copy the engine counts for an added Deck copy (`stand_ins`) placed
 * where that addition sat, the addition removed. A Bo3 match's sideboarding
 * starts from it, so its zones match the registered deck.
 */
export function registeredWorkspace(
  state: DraftWorkspaceState,
  pool: readonly DraftCardInstance[],
  route: DeckRegistrationRoute,
): DraftWorkspaceState | null {
  const registration = resolveWorkspaceRegistration(state, pool, route);
  if (registration === null) return null;
  let next = state.virtualBasics
    .filter(({ instanceId }) => state.placements[instanceId]?.zone !== "deck")
    .reduce((current, { instanceId }) => removeVirtualBasic(current, instanceId), state);
  for (const { added_instance_id: added, drafted_instance_id: drafted } of registration.stand_ins) {
    const seat = next.placements[added];
    if (seat === undefined) continue;
    next = removeVirtualBasic(next, added);
    next = { ...next, placements: { ...next.placements, [drafted]: seat } };
  }
  return next;
}

/**
 * Structural reconciliation plus the engine's repair. The engine names the
 * saved virtual additions the event does not permit where they sit (CR 903.13e:
 * an added commander filler cannot occupy the Pool); exactly those are removed
 * with their placements, and physical instances are never touched. A
 * workspace with no virtual additions has nothing the policy could name.
 */
export function reconcileDraftWorkspace(
  state: DraftWorkspaceState,
  view: WorkspacePolicyView,
): ReconciledDraftWorkspace {
  const request = workspacePolicyRequest(state, view);
  const repairedIds = request.virtual_copies.length === 0
    ? []
    : resolveWorkspacePolicy(request)?.remove_virtual_ids ?? [];
  let repaired = state;
  for (const instanceId of repairedIds) repaired = removeVirtualInstance(repaired, instanceId);
  return { workspace: reconcileWorkspaceState(repaired, view.pool), repairedIds };
}

/**
 * One interactive addition of `name`: the workspace is reconciled and repaired
 * first, the engine's capacity is read on that repaired base, and the new copy
 * is appended to the same base, so the repair and the addition install
 * together. `null` when the engine admits no further copy.
 */
export function addWorkspaceAddition(
  state: DraftWorkspaceState,
  view: WorkspacePolicyView,
  name: string,
  stack?: Pick<DraftCardPlacement, "row" | "column">,
): DraftWorkspaceState | null {
  const { workspace } = reconcileDraftWorkspace(state, view);
  if (workspaceAdditionCapacity(resolveDraftWorkspacePolicy(workspace, view), name) <= 0) return null;
  const instanceId = makeInteractiveVirtualBasicInstanceId(workspace, view.pool);
  const next = addVirtualBasic(workspace, view.pool, { instanceId, name }, stack);
  return next === workspace ? null : next;
}

/**
 * Apply a suggester's per-name quantities through the engine's suggestion
 * plan: its removals, then exactly its additions, in the Deck. Quantities are
 * sanitized at this numeric boundary (non-numbers, fractions of nothing and
 * negatives are dropped; the ceiling bounds the rest). `null` while the engine
 * is not prepared.
 */
export function applyWorkspaceSuggestion(
  state: DraftWorkspaceState,
  view: WorkspacePolicyView,
  mode: DraftWorkspaceSuggestionMode,
  suggested: Readonly<Record<string, unknown>>,
): DraftWorkspaceState | null {
  const requested: Record<string, number> = {};
  for (const [name, value] of Object.entries(suggested)) {
    const count = typeof value === "number" && Number.isFinite(value) && value > 0
      ? Math.min(Math.floor(value), MAX_MATERIALIZED_VIRTUAL_BASICS)
      : 0;
    if (count > 0) requested[name] = count;
  }
  const plan = planWorkspaceSuggestion({
    policy: workspacePolicyRequest(state, view),
    mode,
    requested,
  });
  if (plan === null) return null;
  let next = state;
  for (const instanceId of plan.remove_virtual_ids) next = removeVirtualInstance(next, instanceId);
  for (const { name, count } of plan.additions) {
    for (let index = 0; index < count; index += 1) {
      const instanceId = makeInteractiveVirtualBasicInstanceId(next, view.pool);
      next = addVirtualBasic(next, view.pool, { instanceId, name });
    }
  }
  return next;
}

const UUID_ATTEMPTS = 4;

export function makeInteractiveVirtualBasicInstanceId(
  state: DraftWorkspaceState,
  pool: readonly DraftCardInstance[],
): string {
  const usedIds = new Set([
    ...pool.map((card) => card.instance_id),
    ...state.virtualBasics.map((basic) => basic.instanceId),
    ...Object.keys(state.placements),
  ]);
  for (let attempt = 0; attempt < UUID_ATTEMPTS; attempt += 1) {
    const candidate = `workspace-basic:interactive:${crypto.randomUUID()}`;
    if (!usedIds.has(candidate)) return candidate;
  }
  for (let suffix = 0; suffix <= usedIds.size; suffix += 1) {
    const candidate = `workspace-basic:interactive:fallback:${suffix}`;
    if (!usedIds.has(candidate)) return candidate;
  }
  throw new Error("Unable to allocate an interactive virtual basic identity");
}

function isValidPlacement(placement: DraftCardPlacement): boolean {
  return [placement.row, placement.column, placement.order]
    .every((value) => Number.isInteger(value) && value >= 0);
}

function nextDefaultOrder(placements: Readonly<Record<string, DraftCardPlacement>>, zone: DraftZone): number {
  let maximum = -1;
  for (const placement of Object.values(placements)) {
    if (
      placement.zone === zone
      && placement.row === 0
      && placement.column === 0
    ) {
      maximum = Math.max(maximum, placement.order);
    }
  }
  return maximum + 1;
}

function placementsEqual(
  left: Readonly<Record<string, DraftCardPlacement>>,
  right: Readonly<Record<string, DraftCardPlacement>>,
): boolean {
  const leftEntries = Object.entries(left);
  const rightEntries = Object.entries(right);
  return leftEntries.length === rightEntries.length
    && leftEntries.every(([instanceId, placement]) => right[instanceId] === placement);
}

export function createDraftWorkspaceState(): DraftWorkspaceState {
  return {
    schemaVersion: DRAFT_WORKSPACE_SCHEMA_VERSION,
    placements: {},
    virtualBasics: [],
  };
}

/**
 * Structural reconciliation only: identities, placements and defaults. Rule
 * decisions about which additions may stay where are the engine's
 * (`reconcileDraftWorkspace`).
 */
export function reconcileWorkspaceState(
  state: DraftWorkspaceState,
  pool: readonly DraftCardInstance[],
): DraftWorkspaceState {
  const poolInstanceIds = new Set(pool.map((card) => card.instance_id));
  const virtualBasics = structuralVirtualCopies(state, pool);
  const virtualInstanceIds = new Set(virtualBasics.map((basic) => basic.instanceId));

  const placements: Record<string, DraftCardPlacement> = {};
  for (const [instanceId, placement] of Object.entries(state.placements)) {
    if (poolInstanceIds.has(instanceId) || virtualInstanceIds.has(instanceId)) {
      placements[instanceId] = placement;
    }
  }

  const nextOrder = {
    deck: nextDefaultOrder(placements, "deck"),
    sideboard: nextDefaultOrder(placements, "sideboard"),
  };
  const addDefaultPlacement = (instanceId: string, zone: DraftZone) => {
    if (placements[instanceId] !== undefined) return;
    placements[instanceId] = { zone, row: 0, column: 0, order: nextOrder[zone]++ };
  };

  for (const card of pool) addDefaultPlacement(card.instance_id, DEFAULT_PHYSICAL_DRAFT_ZONE);
  for (const basic of virtualBasics) addDefaultPlacement(basic.instanceId, "deck");

  if (
    virtualBasics.length === state.virtualBasics.length
    && virtualBasics.every((basic, index) => basic === state.virtualBasics[index])
    && placementsEqual(state.placements, placements)
  ) {
    return state;
  }

  return { ...state, placements, virtualBasics };
}

export function normalizeWorkspaceForBoardGeometry(
  state: DraftWorkspaceState,
  pool: readonly DraftCardInstance[],
  poolGroups: DraftPoolGroups,
  preferences: Readonly<Record<DraftZone, DraftBoardPreferences>>,
): DraftWorkspaceState {
  const reconciled = reconcileWorkspaceState(state, pool);
  const ranks = fallbackRanks(reconciled, pool);
  const stacks = new Map<string, string[]>();
  const destinations = new Map<string, { zone: DraftZone; column: number; row: number }>();

  for (const [instanceId, placement] of Object.entries(reconciled.placements)) {
    const effective = clampedPreferences(
      preferences[placement.zone],
      poolGroups.workspace_capabilities,
    );
    const column = Number.isInteger(placement.column) && placement.column >= 0
      ? Math.min(placement.column, effective.columnCount - 1)
      : 0;
    const row = effective.rows === "one"
      ? 0
      : Number.isInteger(placement.row) && placement.row >= 0 && placement.row < 2
        ? placement.row
        : resolveWorkspaceRow(instanceId, effective, poolGroups);
    const stackKey = `${placement.zone}:${column}:${row}`;
    destinations.set(instanceId, { zone: placement.zone, column, row });
    stacks.set(stackKey, [...(stacks.get(stackKey) ?? []), instanceId]);
  }

  const placements = { ...reconciled.placements };
  for (const instanceIds of stacks.values()) {
    instanceIds.sort((leftId, rightId) => {
      const leftOrder = reconciled.placements[leftId].order;
      const rightOrder = reconciled.placements[rightId].order;
      const validLeftOrder = Number.isInteger(leftOrder) && leftOrder >= 0;
      const validRightOrder = Number.isInteger(rightOrder) && rightOrder >= 0;
      if (validLeftOrder !== validRightOrder) return validLeftOrder ? -1 : 1;
      return (validLeftOrder ? leftOrder - rightOrder : 0)
        || compareInstanceIds(leftId, rightId, ranks);
    });
    instanceIds.forEach((instanceId, order) => {
      const destination = destinations.get(instanceId)!;
      const current = reconciled.placements[instanceId];
      if (
        current.zone !== destination.zone
        || current.column !== destination.column
        || current.row !== destination.row
        || current.order !== order
      ) {
        placements[instanceId] = { ...destination, order };
      }
    });
  }

  return placementsEqual(reconciled.placements, placements)
    ? reconciled
    : { ...reconciled, placements };
}

export function updateWorkspacePlacement(
  state: DraftWorkspaceState,
  pool: readonly DraftCardInstance[],
  instanceId: string,
  placement: DraftCardPlacement,
): DraftWorkspaceState {
  const isPoolInstance = pool.some((card) => card.instance_id === instanceId);
  const isVirtualInstance = state.virtualBasics.some((basic) => basic.instanceId === instanceId);
  if ((!isPoolInstance && !isVirtualInstance) || !isValidPlacement(placement)) return state;

  const current = state.placements[instanceId];
  if (
    current?.zone === placement.zone
    && current.row === placement.row
    && current.column === placement.column
    && current.order === placement.order
  ) {
    return state;
  }

  return {
    ...state,
    placements: { ...state.placements, [instanceId]: placement },
  };
}

export type WorkspaceLayoutChangeReason = "sort" | "rows" | "column-count" | "headers";

export interface WorkspaceMoveTarget {
  zone: DraftZone;
  column: number;
  row?: number;
  beforeInstanceId: string | null;
  /** A bare drop on the source stack stays put. Keyboard reorder can explicitly append. */
  append?: true;
}

export interface ResolvedWorkspaceDestination {
  zone: DraftZone;
  column: number;
  row: number;
}

export interface WorkspaceDropState {
  zoneActive: boolean;
  column: number | null;
  row: number | null;
}

export type WorkspaceHeaderPresentation =
  | { kind: "mana-symbol"; shard: "W" | "U" | "B" | "R" | "G" | "C" }
  | {
      kind: "mana-font";
      iconClass:
        | "ms-multicolor ms-duo ms-duo-color ms-grad"
        | "ms-creature"
        | "ms-instant"
        | "ms-sorcery"
        | "ms-enchantment"
        | "ms-artifact"
        | "ms-planeswalker"
        | "ms-land";
      fallbackText: string;
    }
  | { kind: "numeric-badge"; text: string }
  | { kind: "text-only" };

export type WorkspaceHeaderDescriptor =
  | {
      kind: "engine-group";
      groupKind: DraftPoolGroupKind;
      labelKey: ParseKeys<"draft">;
      presentation: WorkspaceHeaderPresentation;
    }
  | { kind: "added-basics"; labelKey: "workspace.headers.addedBasics" }
  | { kind: "unclassified"; labelKey: "workspace.headers.unclassified" }
  | {
      kind: "mana-value-column";
      manaValue: number;
      labelKey: "manaCurve.bucketLabel";
      presentation: WorkspaceHeaderPresentation;
    }
  | {
      kind: "empty-ordinal";
      labelKey: "workspace.headers.emptyOrdinal";
      ordinal: number;
    };

export interface WorkspaceHeaderModel {
  key: string;
  descriptors: readonly WorkspaceHeaderDescriptor[];
  count: number | undefined;
}

export interface WorkspaceCardImageModel {
  cardName: string;
  sourcePrinting: SourcePrinting | undefined;
  printing?: DraftCardInstance["printing"];
  alt: string;
  draggable: false;
}

export interface WorkspaceCardEntryModel {
  key: string;
  instanceId: string;
  name: string;
  sourcePrinting: SourcePrinting | undefined;
  image: WorkspaceCardImageModel;
  preview: CardHoverInfo;
  isVirtualBasic: boolean;
  placement: DraftCardPlacement;
  order: number;
}

export interface WorkspaceDropPresentation {
  state: "idle" | "active";
  active: boolean;
  descriptionKey: ParseKeys<"draft"> | null;
}

export interface WorkspaceBoardRowModel {
  key: string;
  row: number;
  count: number;
  cards: readonly WorkspaceCardEntryModel[];
  drop: WorkspaceDropPresentation;
}

export interface WorkspaceBoardColumnModel {
  key: string;
  column: number;
  count: number;
  header: WorkspaceHeaderModel;
  rows: readonly WorkspaceBoardRowModel[];
  drop: WorkspaceDropPresentation;
}

export interface WorkspaceBoardModel {
  key: string;
  zone: DraftZone;
  requestedSort: DraftBoardSort;
  effectiveSort: DraftBoardSort;
  columnCount: number;
  rowCount: 1 | 2;
  count: number;
  showHeaders: boolean;
  columns: readonly WorkspaceBoardColumnModel[];
  drop: WorkspaceDropPresentation;
}

const HEADER_PRESENTATIONS: Record<DraftPoolGroupKind, WorkspaceHeaderPresentation> = {
  white: { kind: "mana-symbol", shard: "W" },
  blue: { kind: "mana-symbol", shard: "U" },
  black: { kind: "mana-symbol", shard: "B" },
  red: { kind: "mana-symbol", shard: "R" },
  green: { kind: "mana-symbol", shard: "G" },
  colorless: { kind: "mana-symbol", shard: "C" },
  multicolor: {
    kind: "mana-font",
    iconClass: "ms-multicolor ms-duo ms-duo-color ms-grad",
    fallbackText: "M",
  },
  creature: { kind: "mana-font", iconClass: "ms-creature", fallbackText: "C" },
  instant: { kind: "mana-font", iconClass: "ms-instant", fallbackText: "I" },
  sorcery: { kind: "mana-font", iconClass: "ms-sorcery", fallbackText: "S" },
  enchantment: { kind: "mana-font", iconClass: "ms-enchantment", fallbackText: "E" },
  artifact: { kind: "mana-font", iconClass: "ms-artifact", fallbackText: "A" },
  planeswalker: { kind: "mana-font", iconClass: "ms-planeswalker", fallbackText: "P" },
  land: { kind: "mana-font", iconClass: "ms-land", fallbackText: "L" },
  other: { kind: "text-only" },
  mythic: { kind: "text-only" },
  rare: { kind: "text-only" },
  uncommon: { kind: "text-only" },
  common: { kind: "text-only" },
  rarity_other: { kind: "text-only" },
  mana_value0: { kind: "numeric-badge", text: "0" },
  mana_value1: { kind: "numeric-badge", text: "1" },
  mana_value2: { kind: "numeric-badge", text: "2" },
  mana_value3: { kind: "numeric-badge", text: "3" },
  mana_value4: { kind: "numeric-badge", text: "4" },
  mana_value5: { kind: "numeric-badge", text: "5" },
  mana_value6_plus: { kind: "numeric-badge", text: "6+" },
};

const IDLE_DROP: WorkspaceDropPresentation = {
  state: "idle",
  active: false,
  descriptionKey: null,
};

export function resolveAvailableBoardSort(
  requested: DraftBoardSort,
  capabilities: DraftWorkspaceCapabilities,
): DraftBoardSort {
  if (requested === "rarity" && capabilities.rarity_group_order === null) return DEFAULT_BOARD_ORDERING.sort;
  return requested;
}

function axisGroups(sort: DraftBoardSort, groups: DraftPoolGroups): readonly DraftPoolGroup[] {
  switch (sort) {
    case "cmc": return groups.cmc_groups;
    case "color": return groups.color_groups;
    case "rarity": return groups.rarity_groups;
    case "type": return groups.type_groups;
  }
}

function cardSortGroup(card: DraftCardInstance, sort: DraftBoardSort): DraftPoolGroupKind {
  switch (sort) {
    case "cmc":
      return card.cmc >= 0 && card.cmc <= 5
        ? `mana_value${card.cmc}` as DraftPoolGroupKind
        : "mana_value6_plus";
    case "color":
      if (card.colors.length === 0) return "colorless";
      if (card.colors.length > 1) return "multicolor";
      return ({ W: "white", U: "blue", B: "black", R: "red", G: "green" } as const)[card.colors[0]]
        ?? "colorless";
    case "rarity": {
      const rarity = card.rarity.toLowerCase();
      return rarity === "mythic" || rarity === "rare" || rarity === "uncommon" || rarity === "common"
        ? rarity
        : "rarity_other";
    }
    case "type": {
      const typeLine = card.type_line.toLowerCase();
      return (["creature", "instant", "sorcery", "enchantment", "artifact", "planeswalker", "land"] as const)
        .find((kind) => typeLine.includes(kind)) ?? "other";
    }
  }
}

export function manaValueColumn(cmc: number, columnCount: number): number {
  if (!Number.isFinite(cmc)) return columnCount - 1;
  return Math.min(columnCount - 1, Math.max(0, Math.trunc(cmc)));
}

const COLUMN_COLOR_ORDER = [
  "white",
  "blue",
  "black",
  "red",
  "green",
  "colorless",
  "multicolor",
] as const satisfies readonly DraftPoolGroupKind[];

function columnSetColor(column: number): DraftPoolGroupKind {
  return COLUMN_COLOR_ORDER[column] ?? "colorless";
}

export function resolveWorkspaceRow(
  instanceId: string,
  preferences: DraftBoardPreferences,
  groups: DraftPoolGroups,
): number {
  if (preferences.rows === "one") return 0;
  if (groups.workspace_row_classification.creature_instance_ids.includes(instanceId)) return 0;
  return 1;
}

function fallbackRanks(
  state: DraftWorkspaceState,
  pool: readonly DraftCardInstance[],
): ReadonlyMap<string, number> {
  const ranks = new Map<string, number>();
  pool.forEach((card, index) => ranks.set(card.instance_id, index));
  state.virtualBasics.forEach((basic, index) => ranks.set(basic.instanceId, pool.length + index));
  return ranks;
}

function compareInstanceIds(
  left: string,
  right: string,
  ranks: ReadonlyMap<string, number>,
): number {
  const residualBase = ranks.size;
  const rankDifference = (ranks.get(left) ?? residualBase) - (ranks.get(right) ?? residualBase);
  return rankDifference || left.localeCompare(right);
}

function clampedPreferences(
  preferences: DraftBoardPreferences,
  capabilities: DraftWorkspaceCapabilities,
): DraftBoardPreferences {
  return {
    ...preferences,
    sort: resolveAvailableBoardSort(preferences.sort, capabilities),
    columnCount: Math.min(
      DRAFT_WORKSPACE_COLUMN_MAX,
      Math.max(DRAFT_WORKSPACE_COLUMN_MIN, preferences.columnCount),
    ),
  };
}

interface AllocatableGroup {
  kind: DraftPoolGroupKind;
  columns: number[];
}

/** The column each of `count` ordered groups gets on `columnCount` columns. */
function allocateColumnIndexes(count: number, columnCount: number): number[] {
  if (count > columnCount) {
    const overflow = count - columnCount;
    if (overflow * 2 <= count) {
      // Fewer columns than groups, but only by a little: fold the TRAILING
      // groups into pairs and give every leading group its own column. The
      // engine orders the catch-all groups last (multicolor and colorless
      // under a color sort), so those share a column first and the five
      // colors stay apart. An even spread would put white and blue together
      // whenever seven color groups meet six columns.
      const leading = count - overflow * 2;
      return Array.from({ length: count }, (_, index) => (
        index < leading ? index : leading + Math.floor((index - leading) / 2)
      ));
    }
    // Heavily over-subscribed: no tail pairing can fit, so spread evenly.
    return Array.from({ length: count }, (_, index) => Math.floor(index * columnCount / count));
  }
  return Array.from({ length: count }, (_, index) => index);
}

function allocateGroups(groups: AllocatableGroup[], columnCount: number): void {
  const columns = allocateColumnIndexes(groups.length, columnCount);
  groups.forEach((group, index) => {
    group.columns = [columns[index]];
  });
}

/** The most groups any sort axis has (type sort: seven types plus other). */
const MAX_AXIS_GROUPS = 8;

/**
 * Whether the allocator could itself have put every group of `shared` in one
 * column. The board is sorted once and then edited, so a group may appear or
 * empty out afterwards; the groups the sort laid out are therefore not
 * recoverable from the zone's current cards. Any subset of the axis's other
 * groups may have been present at sort time, so ask whether SOME plan shares
 * these groups. A column the player mixed by hand (white and red at four
 * columns) fits no plan and stays rejected.
 */
function allocatorCouldShareColumn(
  rawAxis: readonly DraftPoolGroupKind[],
  shared: readonly DraftPoolGroupKind[],
  columnCount: number,
): boolean {
  // The groups come from the host's pool data, so bound the subset search: an
  // axis holds each kind at most once, and there are only a handful of kinds.
  const axis = [...new Set(rawAxis)];
  if (axis.length > MAX_AXIS_GROUPS) return false;
  if (shared.some((kind) => !axis.includes(kind))) return false;
  const optional = axis.filter((kind) => !shared.includes(kind));
  for (let mask = 0; mask < 2 ** optional.length; mask += 1) {
    const present = axis.filter((kind) => (
      shared.includes(kind) || optional.includes(kind) && (mask >> optional.indexOf(kind) & 1) === 1
    ));
    const columns = allocateColumnIndexes(present.length, columnCount);
    const sharedColumns = new Set(shared.map((kind) => columns[present.indexOf(kind)]));
    if (sharedColumns.size === 1) return true;
  }
  return false;
}

/**
 * The engine's delivered pool groups for `sort` as a projection: the engine's
 * order without a secondary key (`project_pool_listing` returns the same), and
 * what a list shows while its requested projection is pending.
 */
export function deliveredGroupsProjection(sort: DraftBoardSort, poolGroups: DraftPoolGroups): Pick<PoolListingProjection, "groups"> {
  const groups = axisGroups(sort, poolGroups).map((group) => ({
    kind: group.kind,
    instance_ids: group.cards.flatMap((entry) => entry.instance_ids),
  }));
  return { groups };
}

/** The board grouping a projection request asks the engine for. */
export function projectionGrouping(sort: DraftBoardSort): PoolGroupingKey {
  return sort === "cmc" ? "mana_value" : sort;
}

/**
 * Lays out one zone from the engine's projection of its listed copies
 * (`project_pool_listing` for the zone's grouping and secondary order). The
 * engine decides every copy's group and final order; this only maps groups to
 * columns (mana value straight onto its column, any other axis through the
 * column allocator). Unlisted copies stay together in the last column.
 */
export function rebuildWorkspaceZone(
  state: DraftWorkspaceState,
  zone: DraftZone,
  pool: readonly DraftCardInstance[],
  poolGroups: DraftPoolGroups,
  preferences: DraftBoardPreferences,
  projection: Pick<PoolListingProjection, "groups">,
): DraftWorkspaceState {
  const effective = clampedPreferences(preferences, poolGroups.workspace_capabilities);
  const poolById = new Map(pool.map((card) => [card.instance_id, card]));
  const affectedIds = new Set(
    Object.entries(state.placements)
      .filter(([, placement]) => placement.zone === zone)
      .map(([instanceId]) => instanceId),
  );
  const ranks = fallbackRanks(state, pool);
  const nextPlacements = { ...state.placements };
  const rowCount = effective.rows === "two" ? 2 : 1;
  const rowFor = (instanceId: string) => rowCount === 1
    ? 0
    : Math.min(1, Math.max(0, state.placements[instanceId]?.row ?? 0));
  const { recordedSortLayouts, ...workspace } = state;
  const nextLayouts = { ...recordedSortLayouts };
  const { sort, columnCount } = effective;
  // The engine's groups, holding only the zone's live listed copies.
  const groups = projection.groups.flatMap((group) => {
    const ids = group.instance_ids.filter((instanceId) => poolById.has(instanceId) && affectedIds.has(instanceId));
    return ids.length === 0 ? [] : [{ kind: group.kind, ids }];
  });
  const projectedIds = new Set(groups.flatMap((group) => group.ids));
  const virtualIds = new Set(state.virtualBasics.map((basic) => basic.instanceId));
  const groupColumns = new Map<DraftPoolGroupKind, number>();
  if (sort !== "cmc") {
    const allocatable: AllocatableGroup[] = groups.map((group) => ({ kind: group.kind, columns: [] }));
    allocateGroups(allocatable, columnCount);
    const columns: Partial<Record<DraftPoolGroupKind, number>> = {};
    for (const { kind, columns: [column] } of allocatable) {
      groupColumns.set(kind, column);
      if (SORT_GROUP_KINDS[sort].has(kind)) columns[kind] = column;
    }
    nextLayouts[zone] = { sort, columnCount, columns };
  } else {
    delete nextLayouts[zone];
  }

  for (let row = 0; row < rowCount; row += 1) {
    const columnIds = Array.from({ length: columnCount }, () => [] as string[]);
    for (const group of groups) {
      for (const instanceId of group.ids) {
        if (rowFor(instanceId) !== row) continue;
        const column = sort === "cmc"
          ? manaValueColumn(poolById.get(instanceId)!.cmc, columnCount)
          : groupColumns.get(group.kind)!;
        columnIds[column].push(instanceId);
      }
    }
    // Unlisted copies, including virtual lands, keep their relative order.
    const residualIds = [...affectedIds]
      .filter((instanceId) => (
        rowFor(instanceId) === row
        && !projectedIds.has(instanceId)
        && (poolById.has(instanceId) || virtualIds.has(instanceId))
      ))
      .sort((left, right) => compareInstanceIds(left, right, ranks));
    columnIds[columnCount - 1].push(...residualIds);
    columnIds.forEach((instanceIds, column) => {
      instanceIds.forEach((instanceId, order) => {
        nextPlacements[instanceId] = { zone, row, column, order };
      });
    });
  }
  return {
    ...workspace,
    placements: nextPlacements,
    ...(nextLayouts.deck || nextLayouts.sideboard ? { recordedSortLayouts: nextLayouts } : {}),
  };
}

export function rebuildWorkspaceZoneRows(
  state: DraftWorkspaceState,
  zone: DraftZone,
  poolGroups: DraftPoolGroups,
  preferences: DraftBoardPreferences,
): DraftWorkspaceState {
  const entries = Object.entries(state.placements)
    .filter(([, placement]) => placement.zone === zone)
    .sort(([leftId, left], [rightId, right]) => (
      left.column - right.column
      || left.row - right.row
      || left.order - right.order
      || leftId.localeCompare(rightId)
    ));
  const placements = { ...state.placements };
  const nextOrders = new Map<string, number>();
  let changed = false;

  for (const [instanceId, placement] of entries) {
    const row = resolveWorkspaceRow(instanceId, preferences, poolGroups);
    const stackKey = `${placement.column}:${row}`;
    const order = nextOrders.get(stackKey) ?? 0;
    nextOrders.set(stackKey, order + 1);
    if (placement.row === row && placement.order === order) continue;
    placements[instanceId] = { ...placement, row, order };
    changed = true;
  }

  return changed ? { ...state, placements } : state;
}

function sortedStackIds(
  state: DraftWorkspaceState,
  zone: DraftZone,
  column: number,
  row: number,
  ranks: ReadonlyMap<string, number>,
  liveIds: ReadonlySet<string>,
): string[] {
  return Object.entries(state.placements)
    .filter(([instanceId, placement]) => (
      liveIds.has(instanceId)
      && placement.zone === zone
      && placement.column === column
      && placement.row === row
    ))
    .sort(([leftId, left], [rightId, right]) => (
      left.order - right.order || compareInstanceIds(leftId, rightId, ranks)
    ))
    .map(([instanceId]) => instanceId);
}

function writeNormalizedStack(
  placements: Record<string, DraftCardPlacement>,
  instanceIds: readonly string[],
  zone: DraftZone,
  column: number,
  row: number,
): void {
  instanceIds.forEach((instanceId, order) => {
    const current = placements[instanceId];
    if (
      current.zone !== zone
      || current.column !== column
      || current.row !== row
      || current.order !== order
    ) {
      placements[instanceId] = { zone, column, row, order };
    }
  });
}

/**
 * Moves one known workspace identity into an already-resolved board stack and
 * normalizes the affected source and destination stacks. Board geometry and
 * sort selection are deliberately outside this primitive: callers that have
 * already resolved a destination must retain that exact target.
 */
function orderWorkspaceInstanceAtResolvedDestination(
  state: DraftWorkspaceState,
  pool: readonly DraftCardInstance[],
  instanceId: string,
  target: ResolvedWorkspaceDestination & Pick<WorkspaceMoveTarget, "beforeInstanceId">,
): DraftWorkspaceState {
  if (target.zone !== "deck" && target.zone !== "sideboard") return state;
  if (
    !Number.isInteger(target.column)
    || target.column < 0
    || !Number.isInteger(target.row)
    || target.row < 0
  ) {
    return state;
  }

  const isKnown = pool.some((card) => card.instance_id === instanceId)
    || state.virtualBasics.some((basic) => basic.instanceId === instanceId);
  const source = state.placements[instanceId];
  if (!isKnown || source === undefined) return state;

  const ranks = fallbackRanks(state, pool);
  const liveIds = new Set([
    ...pool.map((card) => card.instance_id),
    ...state.virtualBasics.map((basic) => basic.instanceId),
  ]);
  const destinationStack = sortedStackIds(
    state,
    target.zone,
    target.column,
    target.row,
    ranks,
    liveIds,
  );
  if (
    target.beforeInstanceId !== null
    && (
      target.beforeInstanceId === instanceId
      || !destinationStack.includes(target.beforeInstanceId)
    )
  ) {
    return state;
  }

  const sameStack = source.zone === target.zone
    && source.column === target.column
    && source.row === target.row;
  const sourceStack = sameStack
    ? destinationStack
    : sortedStackIds(state, source.zone, source.column, source.row, ranks, liveIds);
  const nextSourceStack = sourceStack.filter((id) => id !== instanceId);
  const nextDestinationStack = (sameStack ? nextSourceStack : destinationStack)
    .filter((id) => id !== instanceId);
  const insertionIndex = target.beforeInstanceId === null
    ? nextDestinationStack.length
    : nextDestinationStack.indexOf(target.beforeInstanceId);
  if (insertionIndex < 0) return state;
  nextDestinationStack.splice(insertionIndex, 0, instanceId);

  const placements = { ...state.placements };
  if (!sameStack) {
    writeNormalizedStack(
      placements,
      nextSourceStack,
      source.zone,
      source.column,
      source.row,
    );
  }
  writeNormalizedStack(
    placements,
    nextDestinationStack,
    target.zone,
    target.column,
    target.row,
  );
  return { ...state, placements };
}

/**
 * Appends a known, reconciled workspace identity to the end of an exact
 * destination stack. This does not recalculate the destination or its sort.
 */
export function appendWorkspaceInstanceToResolvedDestination(
  state: DraftWorkspaceState,
  pool: readonly DraftCardInstance[],
  instanceId: string,
  destination: ResolvedWorkspaceDestination,
): DraftWorkspaceState {
  return orderWorkspaceInstanceAtResolvedDestination(state, pool, instanceId, {
    ...destination,
    beforeInstanceId: null,
  });
}

export function normalizeWorkspaceMoveTarget(
  instanceId: string,
  poolGroups: DraftPoolGroups,
  preferences: Readonly<Record<DraftZone, DraftBoardPreferences>>,
  target: Pick<WorkspaceMoveTarget, "zone" | "column" | "row">,
): ResolvedWorkspaceDestination | null {
  if (target.zone !== "deck" && target.zone !== "sideboard") return null;
  const destinationPreferences = clampedPreferences(
    preferences[target.zone],
    poolGroups.workspace_capabilities,
  );
  if (
    !Number.isInteger(target.column)
    || target.column < 0
    || target.column >= destinationPreferences.columnCount
  ) {
    return null;
  }
  const row = target.row ?? resolveWorkspaceRow(instanceId, destinationPreferences, poolGroups);
  const rowCount = destinationPreferences.rows === "two" ? 2 : 1;
  if (!Number.isInteger(row) || row < 0 || row >= rowCount) return null;
  return { zone: target.zone, column: target.column, row };
}

export function moveWorkspaceInstance(
  state: DraftWorkspaceState,
  pool: readonly DraftCardInstance[],
  poolGroups: DraftPoolGroups,
  preferences: Readonly<Record<DraftZone, DraftBoardPreferences>>,
  instanceId: string,
  target: WorkspaceMoveTarget,
  /** The engine's `virtual_deck_only_ids`: copies that may sit only in the Deck. */
  deckOnlyIds: ReadonlySet<string>,
): DraftWorkspaceState {
  if (target.zone === "sideboard" && deckOnlyIds.has(instanceId)) return state;
  const isKnown = pool.some((card) => card.instance_id === instanceId)
    || state.virtualBasics.some((basic) => basic.instanceId === instanceId);
  if (!isKnown || state.placements[instanceId] === undefined) return state;
  const destination = normalizeWorkspaceMoveTarget(instanceId, poolGroups, preferences, target);
  if (destination === null) return state;
  const source = state.placements[instanceId];
  if (
    target.beforeInstanceId === null
    && !target.append
    && source.zone === destination.zone
    && source.column === destination.column
    && source.row === destination.row
  ) {
    return state;
  }
  return orderWorkspaceInstanceAtResolvedDestination(state, pool, instanceId, {
    ...destination,
    beforeInstanceId: target.beforeInstanceId,
  });
}

/** Where the Pool sits on screen, seen from the Deck. */
export type PoolSide = "left" | "right" | "above" | "below";

/**
 * The Ctrl+Shift+Arrow keys that send a copy into each zone: the arrow pointing
 * at that zone on screen. A Pool to the right also follows the Deck in reading
 * order, so Down and Up move there and back as they do for stacked boards.
 */
const CROSS_ZONE_KEYS: Record<PoolSide, Record<DraftZone, readonly string[]>> = {
  left: { sideboard: ["ArrowLeft"], deck: ["ArrowRight"] },
  right: { sideboard: ["ArrowRight", "ArrowDown"], deck: ["ArrowLeft", "ArrowUp"] },
  above: { sideboard: ["ArrowUp"], deck: ["ArrowDown"] },
  below: { sideboard: ["ArrowDown"], deck: ["ArrowUp"] },
};

/** The zone a Ctrl+Shift+Arrow key moves a copy in `from` to, or null for none. */
export function crossZoneDestination(poolSide: PoolSide, from: DraftZone, key: string): DraftZone | null {
  const destination: DraftZone = from === "deck" ? "sideboard" : "deck";
  return CROSS_ZONE_KEYS[poolSide][destination].includes(key) ? destination : null;
}

export function activateWorkspaceInstance(
  state: DraftWorkspaceState,
  pool: readonly DraftCardInstance[],
  poolGroups: DraftPoolGroups,
  preferences: Readonly<Record<DraftZone, DraftBoardPreferences>>,
  instanceId: string,
): DraftWorkspaceState {
  if (state.virtualBasics.some((basic) => basic.instanceId === instanceId)) {
    return removeVirtualBasic(state, instanceId);
  }

  const source = state.placements[instanceId];
  if (source === undefined || !pool.some((card) => card.instance_id === instanceId)) return state;
  const targetZone: DraftZone = source.zone === "deck" ? "sideboard" : "deck";
  // Only a physical instance reaches this move (a virtual one was removed
  // above), and no physical instance is ever Deck-only.
  return moveWorkspaceInstance(state, pool, poolGroups, preferences, instanceId, {
    ...resolveWorkspaceArrangedDestination(state, pool, poolGroups, preferences, instanceId, targetZone),
    beforeInstanceId: null,
  }, NO_DECK_ONLY_IDS);
}

/**
 * Where an automatic move (a click, Enter, or a keyboard move across zones)
 * puts a pool copy in `zone`: the column the zone's grouping gives the
 * engine's group for that copy, and the row of the engine's creature
 * classification, exactly as an arriving pick is placed.
 */
export function resolveWorkspaceArrangedDestination(
  state: DraftWorkspaceState,
  pool: readonly DraftCardInstance[],
  poolGroups: DraftPoolGroups,
  preferences: Readonly<Record<DraftZone, DraftBoardPreferences>>,
  instanceId: string,
  zone: DraftZone,
): Pick<WorkspaceMoveTarget, "zone" | "column" | "row"> {
  const card = pool.find((entry) => entry.instance_id === instanceId);
  const zonePreferences = clampedPreferences(preferences[zone], poolGroups.workspace_capabilities);
  if (card === undefined) {
    // A virtual addition is not grouped by the engine: the zone's last column.
    return { zone, column: zonePreferences.columnCount - 1 };
  }
  const { column, row } = resolveWorkspacePickPlacement(card, zone, pool, poolGroups, state, zonePreferences);
  return { zone, column, row };
}

/** No Deck-only copies: the capability of a workspace whose phase offers no grants. */
export const NO_DECK_ONLY_IDS: ReadonlySet<string> = new Set();

/**
 * Clear the Deck by the engine's classification (CR 205.4c): every physical
 * Deck card it resolved as anything but a basic land returns to the Pool in
 * board order, every virtual addition in the Deck it resolved likewise is
 * removed, and basic lands -- physical or virtual, authorized or not -- stay.
 * A card the engine could not classify is in neither list and is left where
 * it is, and nothing already in the Pool is touched.
 */
export function clearWorkspaceDeck(
  state: DraftWorkspaceState,
  pool: readonly DraftCardInstance[],
  groups: DraftPoolGroups,
  preferences: Readonly<Record<DraftZone, DraftBoardPreferences>>,
  analysis: Pick<DraftWorkspaceDeckAnalysis, "nonbasic_physical_deck_ids" | "removable_virtual_ids">,
): { workspace: DraftWorkspaceState; returned: number; removed: number } {
  const returningIds = new Set(analysis.nonbasic_physical_deck_ids);
  const returning = pool.filter((card) => (
    returningIds.has(card.instance_id) && state.placements[card.instance_id]?.zone === "deck"
  )).sort((left, right) => {
    const a = state.placements[left.instance_id];
    const b = state.placements[right.instance_id];
    return a.column - b.column || a.row - b.row || a.order - b.order;
  });
  let workspace = state;
  const lastColumn = clampedPreferences(preferences.sideboard, groups.workspace_capabilities).columnCount - 1;
  for (const card of returning) {
    workspace = moveWorkspaceInstance(workspace, pool, groups, preferences, card.instance_id, {
      zone: "sideboard",
      column: Math.min(state.placements[card.instance_id].column, lastColumn),
      beforeInstanceId: null,
    }, NO_DECK_ONLY_IDS);
  }

  // Clear empties the Deck: an addition already in the Pool is the player's
  // to keep, whatever the analysis it is handed names.
  let removed = 0;
  for (const instanceId of new Set(analysis.removable_virtual_ids)) {
    if (state.placements[instanceId]?.zone !== "deck") continue;
    const next = removeVirtualInstance(workspace, instanceId);
    if (next !== workspace) removed += 1;
    workspace = next;
  }
  return { workspace, returned: returning.length, removed };
}

function dropPresentation(active: boolean, descriptionKey: ParseKeys<"draft">): WorkspaceDropPresentation {
  return active ? { state: "active", active: true, descriptionKey } : IDLE_DROP;
}

export function buildCardPoolBoardModel(
  zone: DraftZone,
  pool: readonly DraftCardInstance[],
  poolGroups: DraftPoolGroups,
  workspace: DraftWorkspaceState,
  preferences: DraftBoardPreferences,
  dropState: WorkspaceDropState = { zoneActive: false, column: null, row: null },
  virtualSpells: readonly DraftCardInstance[] = [],
  stacks?: { landIds: ReadonlySet<string>; counts?: ReadonlyMap<number, number> },
  virtualGroups: readonly PoolListingGroup[] = [],
): WorkspaceBoardModel {
  const effective = clampedPreferences(preferences, poolGroups.workspace_capabilities);
  const rowCount = effective.rows === "two" ? 2 : 1;
  const poolById = new Map(pool.map((card) => [card.instance_id, card]));
  const spellById = new Map(virtualSpells.map((card) => [card.instance_id, card]));
  const basicsById = new Map(workspace.virtualBasics.map((basic) => [basic.instanceId, basic]));
  const ranks = fallbackRanks(workspace, pool);
  const activeGroups = [...deliveredGroupsProjection(effective.sort, poolGroups).groups, ...virtualGroups];
  const memberships = new Set(activeGroups.flatMap((group) => group.instance_ids));
  const cmcMemberships = new Map<string, DraftPoolGroupKind[]>();
  for (const group of poolGroups.cmc_groups) {
    for (const entry of group.cards) {
      for (const instanceId of entry.instance_ids) {
        const kinds = cmcMemberships.get(instanceId) ?? [];
        if (!kinds.includes(group.kind)) cmcMemberships.set(instanceId, [...kinds, group.kind]);
      }
    }
  }

  const columns: WorkspaceBoardColumnModel[] = [];
  for (let column = 0; column < effective.columnCount; column += 1) {
    const rows: WorkspaceBoardRowModel[] = [];
    for (let row = 0; row < rowCount; row += 1) {
      const instanceIds = Object.entries(workspace.placements)
        .filter(([id, placement]) => (
          placement.zone === zone && placement.column === column && placement.row === row
          && !stacks?.landIds.has(id)
        ))
        .sort(([leftId, left], [rightId, right]) => (
          left.order - right.order || compareInstanceIds(leftId, rightId, ranks)
        ))
        .map(([instanceId]) => instanceId);
      const cards = instanceIds.flatMap((instanceId): WorkspaceCardEntryModel[] => {
        const placement = workspace.placements[instanceId];
        const card = poolById.get(instanceId);
        const basic = basicsById.get(instanceId);
        if (card === undefined && basic === undefined) return [];
        const name = card?.name ?? basic!.name;
        const sourcePrinting = card === undefined ? undefined : {
          setCode: card.set_code,
          collectorNumber: card.collector_number,
        };
        // The Pool shows the copy that was opened, on its tile and in its preview.
        const opened = zone === "sideboard" && card?.printing ? { printing: card.printing } : {};
        return [{
          key: instanceId,
          instanceId,
          name,
          sourcePrinting,
          image: {
            cardName: name,
            sourcePrinting,
            ...opened,
            alt: name,
            draggable: false,
          },
          preview: { name, sourcePrinting, ...opened },
          isVirtualBasic: card === undefined,
          placement,
          order: placement.order,
        }];
      });
      const rowActive = dropState.zoneActive
        && dropState.column === column
        && dropState.row === row;
      rows.push({
        key: `${zone}:column:${column}:row:${row}`,
        row,
        count: cards.length,
        cards,
        drop: dropPresentation(rowActive, "workspace.drop.row"),
      });
    }

    const renderedCards = rows.flatMap((row) => row.cards);
    const count = stacks ? stacks.counts?.get(column) ?? 0 : renderedCards.length;
    const descriptors: WorkspaceHeaderDescriptor[] = [];
    if (effective.sort === "cmc") {
      const manaValues = renderedCards.flatMap(({ instanceId }) => {
        const card = poolById.get(instanceId) ?? spellById.get(instanceId);
        return card ? [card.cmc] : [];
      });
      // An occupied column adopts its cards' shared mana value; an empty one reverts to its own.
      const headerManaValue = manaValues.length === 0
        ? column
        : manaValues.every((value) => value === manaValues[0]) ? manaValues[0] : null;
      if (headerManaValue !== null && Number.isFinite(headerManaValue)) {
        descriptors.push({
          kind: "mana-value-column",
          manaValue: headerManaValue,
          labelKey: "manaCurve.bucketLabel",
          presentation: { kind: "numeric-badge", text: String(headerManaValue) },
        });
      }
    } else if (renderedCards.length === 0) {
      // Colour columns keep a fixed identity, so an emptied one falls back to it.
      if (effective.sort === "color") {
        const setColor = columnSetColor(column);
        descriptors.push({
          kind: "engine-group",
          groupKind: setColor,
          labelKey: POOL_GROUP_LABEL_KEYS[setColor],
          presentation: HEADER_PRESENTATIONS[setColor],
        });
      } else {
        descriptors.push({
          kind: "empty-ordinal",
          labelKey: "workspace.headers.emptyOrdinal",
          ordinal: column + 1,
        });
      }
    } else {
      const renderedIds = new Set(renderedCards.map((card) => card.instanceId));
      for (const group of activeGroups) {
        if (HEADER_PRESENTATIONS[group.kind].kind === "numeric-badge") continue;
        const contributes = group.instance_ids.some((instanceId) => renderedIds.has(instanceId));
        if (contributes && !descriptors.some((descriptor) => (
          descriptor.kind === "engine-group" && descriptor.groupKind === group.kind
        ))) {
          descriptors.push({
            kind: "engine-group",
            groupKind: group.kind,
            labelKey: POOL_GROUP_LABEL_KEYS[group.kind],
            presentation: HEADER_PRESENTATIONS[group.kind],
          });
        }
      }
      const spellsAndPhysical = renderedCards.filter((card) => !card.isVirtualBasic || spellById.has(card.instanceId));
      const cmcKinds = spellsAndPhysical.map((card) => cmcMemberships.get(card.instanceId) ?? []);
      const homogeneousCmc = spellsAndPhysical.length > 0
        && cmcKinds.every((kinds) => kinds.length === 1 && kinds[0] === cmcKinds[0]?.[0])
        ? cmcKinds[0][0]
        : null;
      if (
        homogeneousCmc !== null
        && !descriptors.some((descriptor) => (
          descriptor.kind === "engine-group" && HEADER_PRESENTATIONS[descriptor.groupKind].kind === "numeric-badge"
        ))
      ) {
        descriptors.push({
          kind: "engine-group",
          groupKind: homogeneousCmc,
          labelKey: POOL_GROUP_LABEL_KEYS[homogeneousCmc],
          presentation: HEADER_PRESENTATIONS[homogeneousCmc],
        });
      }
    }
    if (renderedCards.some((card) => card.isVirtualBasic && !spellById.has(card.instanceId))) {
      descriptors.push({ kind: "added-basics", labelKey: "workspace.headers.addedBasics" });
    }
    if (renderedCards.some((card) => (
      !card.isVirtualBasic && !memberships.has(card.instanceId)
    ))) {
      descriptors.push({ kind: "unclassified", labelKey: "workspace.headers.unclassified" });
    }
    const columnActive = dropState.zoneActive && dropState.column === column;
    columns.push({
      key: `${zone}:column:${column}`,
      column,
      count,
      header: {
        key: `${zone}:column:${column}:header`,
        descriptors,
        count: stacks && !stacks.counts ? undefined : count,
      },
      rows,
      drop: dropPresentation(columnActive, "workspace.drop.column"),
    });
  }

  const count = columns.reduce((total, column) => total + column.count, 0);
  return {
    key: `workspace-board:${zone}`,
    zone,
    requestedSort: preferences.sort,
    effectiveSort: effective.sort,
    columnCount: effective.columnCount,
    rowCount,
    count,
    showHeaders: preferences.showHeaders,
    columns,
    drop: dropPresentation(dropState.zoneActive, "workspace.drop.zone"),
  };
}

export function resolveWorkspaceSortColumn(
  card: DraftCardInstance,
  zone: DraftZone,
  pool: readonly DraftCardInstance[],
  poolGroups: DraftPoolGroups,
  workspace: DraftWorkspaceState,
  preferences: DraftBoardPreferences,
): number {
  const model = buildCardPoolBoardModel(zone, pool, poolGroups, workspace, preferences);
  if (model.effectiveSort === "cmc") {
    return manaValueColumn(card.cmc, model.columnCount);
  }
  const axis = axisGroups(model.effectiveSort, poolGroups);
  const axisKinds = axis.map((group) => group.kind);
  const kindOf = new Map<string, DraftPoolGroupKind>();
  axis.forEach((group) => group.cards.forEach((entry) => (
    entry.instance_ids.forEach((instanceId) => kindOf.set(instanceId, group.kind))
  )));
  // The engine's group for a pool copy; only a pack card the pool does not hold
  // yet is read from its printed fields.
  const groupKind = kindOf.get(card.instance_id) ?? cardSortGroup(card, model.effectiveSort);
  // Which columns the zone's cards of each group occupy, the card being placed
  // aside. A group the player has spread over several columns was not laid
  // out as a unit, so no shared column built from it is trusted.
  const groupColumns = new Map<DraftPoolGroupKind, Set<number>>();
  for (const [instanceId, placement] of Object.entries(workspace.placements)) {
    const kind = kindOf.get(instanceId);
    if (placement.zone !== zone || instanceId === card.instance_id || kind === undefined) continue;
    groupColumns.set(kind, (groupColumns.get(kind) ?? new Set()).add(placement.column));
  }
  const unsplit = (kinds: readonly DraftPoolGroupKind[]) => (
    kinds.every((kind) => groupColumns.get(kind)?.size === 1)
  );
  const columnKinds = (
    column: WorkspaceBoardColumnModel,
    allowedSupplement?: "added-basics",
  ): DraftPoolGroupKind[] | null => (
    column.header.descriptors.some((descriptor) => (
      descriptor.kind !== "engine-group" && descriptor.kind !== allowedSupplement
    ))
      ? null
      : column.header.descriptors.flatMap((descriptor) => (
        descriptor.kind === "engine-group"
        && SORT_GROUP_KINDS[model.effectiveSort].has(descriptor.groupKind)
          ? [descriptor.groupKind]
          : []
      ))
  );
  const holding = model.columns.flatMap((column) => {
    const kinds = columnKinds(column);
    return kinds === null ? [] : [{ column, kinds }];
  });

  // A column holding only this group wins over any shared one: it is the one
  // the sort (or the player) gave the group, wherever the allocator might have
  // folded it. A column already holding the group wins over an empty one
  // merely reserved for it.
  const pure = holding.filter(({ kinds }) => kinds.length === 1 && kinds[0] === groupKind);
  const pureColumn = pure.find(({ column }) => column.count > 0) ?? null;
  if (pureColumn !== null) return pureColumn.column.column;
  // The column the last sort gave this group, while the board still matches
  // that sort. This is what returns a group whose own cards have all left the
  // zone to its place, including beside a merged-column partner.
  const layout = workspace.recordedSortLayouts?.[zone];
  if (
    layout !== undefined
    && layout.sort === model.effectiveSort
    && layout.columnCount === model.columnCount
    && [...groupColumns].every(([kind, columns]) => {
      const laidOut = layout.columns[kind];
      return laidOut === undefined || (columns.size === 1 && columns.has(laidOut));
    })
  ) {
    const home = layout.columns[groupKind];
    const homeColumn = home === undefined ? undefined : model.columns[home];
    if (home !== undefined && homeColumn !== undefined) {
      // A sort appends virtual basics to the last column alongside its assigned groups.
      const allowedSupplement = home === model.columnCount - 1 ? "added-basics" : undefined;
      const homeKinds = columnKinds(homeColumn, allowedSupplement);
      if (homeColumn.count === 0 || homeKinds?.every((kind) => layout.columns[kind] === home)) {
        return home;
      }
    }
  }

  // A shared column counts only when the allocator could have laid out its
  // groups together and none of them was pulled apart afterwards; a column the
  // player mixed by hand stays rejected.
  const shared = holding.find(({ column, kinds }) => (
    column.count > 0
    && kinds.length > 1
    && kinds.includes(groupKind)
    && unsplit(kinds)
    && allocatorCouldShareColumn(axisKinds, kinds, model.columnCount)
  ));
  if (shared !== undefined) return shared.column.column;
  if (pure[0] !== undefined) return pure[0].column.column;

  if (model.effectiveSort === "color") {
    return model.columns.find((column) => column.count === 0)?.column ?? 0;
  }
  return 0;
}

/**
 * Pool cards `workspace` holds no placement for — the ids `placeArrivingPoolCards`
 * is meant to be given, asked BEFORE the reconcile that invents their defaults.
 *
 * Structural rather than a pool diff. A diff answers "which cards are new" only
 * where there is an earlier pool to diff against, and the first view of a
 * lifecycle — a reconnect, a resume, a restored session — has none. Both cases
 * are the same question, because `reconcileWorkspaceState` is about to invent a
 * default placement for exactly these ids and this is the list it will invent
 * them for.
 *
 * A workspace carrying the player's own saved placements yields an empty list,
 * so nothing they arranged is re-sorted.
 *
 * Pool cards only: a virtual basic lives in `virtualBasics` rather than `pool`,
 * and `placeArrivingPoolCards` could not resolve a column for one anyway — it
 * needs the `DraftCardInstance` the engine publishes.
 */
export function unplacedPoolIds(
  workspace: DraftWorkspaceState,
  pool: readonly DraftCardInstance[],
): string[] {
  return pool
    .filter((card) => workspace.placements[card.instance_id] === undefined)
    .map((card) => card.instance_id);
}

/**
 * Place cards that ARRIVED in the pool into the columns the board's sort means.
 *
 * A pick that resolves a placement before it dispatches does not need this,
 * because it knows which card it is picking. Three paths do not resolve one:
 * a shared-stack `Take` collects a whole pile the engine chose the contents of;
 * any view that arrives on its own — the host deciding for a timed-out seat, a
 * reconnect, a guest's broadcast — carries cards the client never requested;
 * and `PackDisplay.request` dispatches `pickCard`, `pickCardStep` and
 * `pickCardWithDraftEffect` with no hint at all. `reconcileWorkspaceState` gives
 * all of those the default placement, which is column 0, so a sorted board
 * quietly stacks every new card in its first column no matter what the sort says.
 *
 * Threaded one card at a time rather than resolved in a batch: the column a card
 * belongs in depends on what the board already holds (`resolveWorkspaceSortColumn`
 * prefers a column already holding the group over an empty one reserved for it),
 * so each placement has to be visible to the next. The same reason
 * `autoPickCard` reduces its own hints one at a time.
 *
 * Cards with no placement at all are skipped rather than created:
 * `reconcileWorkspaceState` owns which instances exist, and this owns only
 * where the ones it just made go.
 */
export function placeArrivingPoolCards(
  workspace: DraftWorkspaceState,
  arrivingInstanceIds: readonly string[],
  pool: readonly DraftCardInstance[],
  poolGroups: DraftPoolGroups,
  preferences: DraftBoardPreferences,
): DraftWorkspaceState {
  let next = workspace;
  const pending = new Set(arrivingInstanceIds);
  for (const instanceId of arrivingInstanceIds) {
    pending.delete(instanceId);
    const card = pool.find((entry) => entry.instance_id === instanceId);
    if (card === undefined) continue;
    const placement = next.placements[instanceId];
    if (placement?.zone !== DEFAULT_PHYSICAL_DRAFT_ZONE) continue;
    // Arrivals still waiting for their turn hold only reconcile's default
    // column; leaving them in would read as cards spread over the board.
    const settled: DraftWorkspaceState = {
      ...next,
      placements: Object.fromEntries(
        Object.entries(next.placements).filter(([id]) => !pending.has(id)),
      ),
    };
    const hint = resolveWorkspacePickPlacement(
      card,
      DEFAULT_PHYSICAL_DRAFT_ZONE,
      pool,
      poolGroups,
      settled,
      preferences,
    );
    next = appendWorkspaceInstanceToResolvedDestination(next, pool, instanceId, {
      zone: DEFAULT_PHYSICAL_DRAFT_ZONE,
      column: hint.column,
      row: hint.row ?? placement.row,
    });
  }
  return next;
}

/**
 * Which of the two rows a card belongs in, preferring the ENGINE's answer.
 *
 * `workspace_row_classification` is published for exactly this question, and
 * `resolveWorkspaceRow` is the reader every other placement path already goes
 * through (drag resolution, reconcile, the sort pass). A regex over the printed
 * type line is a second opinion that disagrees wherever the two differ -- an
 * artifact creature, a Vehicle the engine is treating as a creature, a
 * changeling -- and it used to decide the row here for every card, including
 * every card arriving on a path that resolved no placement of its own: every
 * shared-stack pile take, every timeout broadcast.
 *
 * THE ONE CASE THE ENGINE CANNOT ANSWER. `handleConfirmPick` resolves a
 * placement for a card taken from `current_pack`, which by definition is not in
 * `pool` yet and therefore not in `pool_groups` either -- the classification is
 * published for the POOL. For that card the absence of an id from
 * `creature_instance_ids` means "not yet classified", not "not a creature", and
 * reading it as the latter sends every picked creature to the spell row. So
 * membership in `pool` is the test for whether the engine has an opinion at all,
 * and only a card it has never seen falls back to the printed type line.
 */
function twoRowPlacementRow(
  card: DraftCardInstance,
  pool: readonly DraftCardInstance[],
  poolGroups: DraftPoolGroups,
  preferences: DraftBoardPreferences,
): number {
  const engineKnowsCard = pool.some((entry) => entry.instance_id === card.instance_id);
  if (engineKnowsCard) {
    // Through `resolveWorkspaceRow`, not a second copy of its body: it is the
    // reader every other placement path already goes through, so a third row or
    // a change to the classification reaches this path too.
    return resolveWorkspaceRow(card.instance_id, { ...preferences, rows: "two" }, poolGroups);
  }
  return /\bcreature\b/i.test(card.type_line) ? 0 : 1;
}

export function resolveWorkspacePickPlacement(
  card: DraftCardInstance,
  zone: DraftZone,
  pool: readonly DraftCardInstance[],
  poolGroups: DraftPoolGroups,
  workspace: DraftWorkspaceState,
  preferences: DraftBoardPreferences,
): { column: number; row?: number } {
  const row = preferences.rows === "two"
    ? twoRowPlacementRow(card, pool, poolGroups, preferences)
    : undefined;
  const column = resolveWorkspaceSortColumn(
    card,
    zone,
    pool,
    poolGroups,
    workspace,
    preferences,
  );
  return row === undefined ? { column } : { column, row };
}
