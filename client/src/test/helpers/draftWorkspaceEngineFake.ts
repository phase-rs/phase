/**
 * Contract-faithful fakes of draft-core's workspace operations
 * (`crates/draft-core/src/workspace.rs`) for unit tests, which cannot load the
 * draft WASM. They implement the documented contract of
 * `resolve_workspace_policy`, `plan_workspace_suggestion` and
 * `analyze_workspace_deck` so component and store tests exercise the client's
 * projection and application of engine answers. The rules themselves are
 * tested in Rust; real-WASM behavior is covered by the browser specs.
 *
 * Install with `vi.mock` on the draft adapter, replacing the four exports:
 *
 *   vi.mock("<path>/adapter/draft-adapter", async (importOriginal) => ({
 *     ...await importOriginal<typeof import("<path>/adapter/draft-adapter")>(),
 *     ...(await import("<path>/test/helpers/draftWorkspaceEngineFake")).draftWorkspaceEngineFakeExports,
 *   }));
 */
import type {
  DraftCardInstance,
  DraftPickPreviewAnalysis,
  DraftPickPreviewRequest,
  DraftPoolGroupKind,
  DraftRegistration,
  DraftRegistrationCopy,
  DraftRegistrationRequest,
  DraftWorkspaceDeckAnalysis,
  DraftWorkspaceDeckRequest,
  DraftWorkspaceDeckSection,
  DraftWorkspaceDeckSectionKind,
  DraftWorkspacePolicy,
  DraftWorkspacePolicyRequest,
  DraftWorkspaceSuggestionPlan,
  DraftWorkspaceSuggestionRequest,
  DraftWorkspaceTypeRowKind,
  PoolFilter,
  PoolGroupingKey,
  PoolListingProjection,
  PoolListingRequest,
} from "../../adapter/draft-adapter";

/** A card's typed identity as the fake card database knows it. */
export interface FakeWorkspaceCard {
  core_types: string[];
  supertypes?: string[];
  subtypes?: string[];
  mana_value?: number;
  colors?: string[];
  /** Mana symbols per color, WUBRG. */
  pips?: readonly [number, number, number, number, number];
  /** Colored mana this land can produce, WUBRG. */
  sources?: readonly [boolean, boolean, boolean, boolean, boolean];
}

/** Mirrors `draft_core::validation::STANDARD_BASIC_LANDS`. */
const STANDARD_BASIC_LANDS = new Set([
  "Plains", "Island", "Swamp", "Mountain", "Forest", "Wastes",
  "Snow-Covered Plains", "Snow-Covered Island", "Snow-Covered Swamp",
  "Snow-Covered Mountain", "Snow-Covered Forest",
]);
/** Mirrors `draft_core::validation::BASIC_LAND_NAMES` (CR 205.4c). */
const BASIC_LAND_NAMES = new Set([...STANDARD_BASIC_LANDS, "Snow-Covered Wastes"]);
const BASIC_LAND_SUBTYPE_COLORS: Readonly<Record<string, number>> = {
  Plains: 0,
  Island: 1,
  Swamp: 2,
  Mountain: 3,
  Forest: 4,
};
const MAX_MATERIALIZED_VIRTUAL_ADDITIONS = 1000;
const TYPE_ROWS: readonly DraftWorkspaceTypeRowKind[] = [
  "Land", "Sorcery", "Creature", "Planeswalker", "Artifact", "Enchantment", "Instant",
];

const registered = new Map<string, FakeWorkspaceCard>();
const unknownNames = new Set<string>();

/** Teach the fake card database typed cards (replacing earlier entries). */
export function registerFakeWorkspaceCards(cards: Readonly<Record<string, FakeWorkspaceCard>>): void {
  for (const [name, card] of Object.entries(cards)) {
    registered.set(name, card);
    unknownNames.delete(name);
  }
}

/** Make names unknown to the fake card database, as a missing record would be. */
export function forgetFakeWorkspaceCards(...names: string[]): void {
  for (const name of names) {
    registered.delete(name);
    unknownNames.add(name);
  }
}

export function resetFakeWorkspaceCards(): void {
  registered.clear();
  unknownNames.clear();
}

/**
 * The fake database's record for `name`. Registered cards win; a standard basic
 * land name is a Basic (Snow) Land; a physical pool card falls back to its
 * printed type line and mana value, standing in for the record the real export
 * holds for it. Anything else is unknown.
 */
function lookup(name: string, physical?: DraftCardInstance): FakeWorkspaceCard | null {
  if (unknownNames.has(name)) return null;
  const card = registered.get(name);
  if (card !== undefined) return card;
  if (BASIC_LAND_NAMES.has(name)) {
    const baseName = name.replace(/^Snow-Covered /, "");
    return {
      core_types: ["Land"],
      supertypes: name.startsWith("Snow-Covered ") ? ["Basic", "Snow"] : ["Basic"],
      subtypes: baseName in BASIC_LAND_SUBTYPE_COLORS ? [baseName] : [],
      mana_value: 0,
    };
  }
  if (physical === undefined) return null;
  const words = physical.type_line.split(/[\s—-]+/).filter(Boolean);
  return {
    core_types: ["Artifact", "Creature", "Enchantment", "Instant", "Land", "Planeswalker", "Sorcery", "Battle"]
      .filter((type) => words.includes(type)),
    supertypes: ["Legendary", "Basic", "Snow", "World"].filter((type) => words.includes(type)),
    subtypes: Object.keys(BASIC_LAND_SUBTYPE_COLORS).filter((subtype) => words.includes(subtype)),
    mana_value: physical.cmc,
    colors: physical.colors,
  };
}

const isLand = (card: FakeWorkspaceCard) => card.core_types.includes("Land");
const isBasicLand = (card: FakeWorkspaceCard) => isLand(card) && (card.supertypes ?? []).includes("Basic");
/** CR 205.4c through the fake database: a known Basic Land, not a printed-name list. */
const fakeIsBasicLandName = (name: string) => {
  const card = lookup(name);
  return card !== null && isBasicLand(card);
};

function fakeLandManaColors(card: FakeWorkspaceCard): [boolean, boolean, boolean, boolean, boolean] {
  if (!isLand(card)) return [false, false, false, false, false];
  const colors: [boolean, boolean, boolean, boolean, boolean] = card.sources
    ? [...card.sources]
    : [false, false, false, false, false];
  for (const subtype of card.subtypes ?? []) {
    const index = BASIC_LAND_SUBTYPE_COLORS[subtype];
    if (index !== undefined) colors[index] = true;
  }
  return colors;
}

// Every request field defaults when absent, as the Rust DTOs' `#[serde(default)]` do.
function grantFor(request: DraftWorkspacePolicyRequest, name: string) {
  return (request.grantable_commander_fillers ?? []).find((grant) => grant.card_name === name);
}

export function resolveWorkspacePolicyFake(request: DraftWorkspacePolicyRequest): DraftWorkspacePolicy {
  const copies = request.virtual_copies ?? [];
  const removed = new Set(copies
    .filter((copy) => copy.zone === "pool" && grantFor(request, copy.name) !== undefined)
    .map((copy) => copy.instance_id));
  const retained = copies.filter((copy) => !removed.has(copy.instance_id));
  const remaining = Math.max(0, MAX_MATERIALIZED_VIRTUAL_ADDITIONS - retained.length);
  const names = [...new Set([
    ...(request.addable_cards ?? []),
    ...(request.grantable_commander_fillers ?? []).map((grant) => grant.card_name),
  ])];
  const deckCounts = new Map<string, number>();
  for (const name of [
    ...(request.drafted_deck ?? []),
    ...retained.filter((copy) => copy.zone !== "pool").map((copy) => copy.name),
  ]) deckCounts.set(name, (deckCounts.get(name) ?? 0) + 1);
  const carriedBasicLands = new Set(request.deck_basic_lands ?? []);
  return {
    deck_counts: [...deckCounts]
      .sort(([left], [right]) => (left < right ? -1 : 1))
      .map(([name, count]) => ({
        name,
        count,
        land_kind: (carriedBasicLands.has(name) || fakeIsBasicLandName(name)) ? "basic" : null,
      })),
    addable: names.map((name) => {
      const grant = grantFor(request, name);
      const perName = grant === undefined
        ? remaining
        : Math.max(0, grant.max_copies - retained.filter((copy) => copy.name === name).length);
      return { name, remaining: Math.min(perName, remaining) };
    }),
    remaining_materialization: remaining,
    virtual_deck_only_ids: retained
      .filter((copy) => grantFor(request, copy.name) !== undefined)
      .map((copy) => copy.instance_id),
    remove_virtual_ids: copies
      .filter((copy) => removed.has(copy.instance_id))
      .map((copy) => copy.instance_id),
  };
}

export function planWorkspaceSuggestionFake(request: DraftWorkspaceSuggestionRequest): DraftWorkspaceSuggestionPlan {
  const { policy } = request;
  const removed = [...resolveWorkspacePolicyFake(policy).remove_virtual_ids];
  const inScope = (name: string) => request.mode === "FullDeck" || STANDARD_BASIC_LANDS.has(name);
  const honored = (name: string) =>
    inScope(name) && (policy.addable_cards ?? []).includes(name) && grantFor(policy, name) === undefined;
  // An Auto Lands suggestion naming a basic the event does not authorize plans only the repair.
  if (request.mode === "AutoLands"
    && Object.entries(request.requested).some(([name, count]) => count > 0 && inScope(name) && !honored(name))) {
    return { remove_virtual_ids: removed, additions: [] };
  }
  const wanted = new Map(Object.entries(request.requested)
    .filter(([name]) => honored(name))
    .sort(([left], [right]) => (left < right ? -1 : left > right ? 1 : 0)));
  const kept = new Map<string, number>();
  let retained = 0;
  for (const copy of policy.virtual_copies ?? []) {
    if (removed.includes(copy.instance_id)) continue;
    if (!inScope(copy.name)) {
      retained += 1;
      continue;
    }
    if (copy.zone !== "pool" && (wanted.get(copy.name) ?? 0) > (kept.get(copy.name) ?? 0)) {
      kept.set(copy.name, (kept.get(copy.name) ?? 0) + 1);
      retained += 1;
    } else {
      removed.push(copy.instance_id);
    }
  }
  let available = Math.max(0, MAX_MATERIALIZED_VIRTUAL_ADDITIONS - retained);
  const additions = [...wanted].flatMap(([name, count]) => {
    const add = Math.min(Math.max(0, count - (kept.get(name) ?? 0)), available);
    available -= add;
    return add > 0 ? [{ name, count: add }] : [];
  });
  return { remove_virtual_ids: removed, additions };
}

const SECTION_ORDER: readonly DraftWorkspaceDeckSectionKind[] = [
  "creatures", "noncreature_spells", "lands", "unresolved",
];

/** Mirrors `draft_core::workspace::deck_section_kind`: the Land type decides first (CR 300.2a). */
function sectionKind(card: FakeWorkspaceCard | null): DraftWorkspaceDeckSectionKind {
  if (card === null) return "unresolved";
  if (isLand(card)) return "lands";
  return card.core_types.includes("Creature") ? "creatures" : "noncreature_spells";
}

/** Mirrors `draft_core::workspace::deck_sections`. */
function deckSections(
  deck: ReadonlyArray<{ id: string; name: string; card: FakeWorkspaceCard | null }>,
): DraftWorkspaceDeckSection[] {
  return SECTION_ORDER.flatMap((kind) => {
    const rows = new Map<string, DraftWorkspaceDeckSection["rows"][number]>();
    for (const { id, name, card } of deck) {
      if (sectionKind(card) !== kind) continue;
      const row: DraftWorkspaceDeckSection["rows"][number] = rows.get(name) ?? {
        name,
        instance_ids: [],
        count: 0,
        mana_value: card === null ? null : card.mana_value ?? 0,
        colors: card?.colors ?? [],
        land_kind: !card ? null : !isLand(card) ? "nonland" : isBasicLand(card) ? "basic" : "nonbasic",
        mana_colors: card === null ? null : fakeLandManaColors(card),
      };
      row.instance_ids.push(id);
      row.count += 1;
      rows.set(name, row);
    }
    const ordered = [...rows.values()].sort((left, right) => (
      (left.mana_value ?? -1) - (right.mana_value ?? -1) || (left.name < right.name ? -1 : left.name > right.name ? 1 : 0)
    ));
    return ordered.length === 0
      ? []
      : [{ kind, rows: ordered, count: ordered.reduce((total, row) => total + row.count, 0) }];
  });
}

export async function analyzeWorkspaceDeckFake(request: DraftWorkspaceDeckRequest): Promise<DraftWorkspaceDeckAnalysis> {
  const physicalByName = new Map(request.physical_deck.map((card) => [card.name, card]));
  const resolve = (name: string) => lookup(name, physicalByName.get(name));
  const deck = [
    ...request.physical_deck.map((card) => ({ id: card.instance_id, name: card.name, card: lookup(card.name, card) })),
    ...request.virtual_deck.map((copy) => ({ id: copy.instance_id, name: copy.name, card: resolve(copy.name) })),
  ];
  const unresolved = deck.filter(({ card }) => card === null).map(({ id }) => id);
  const deckResolved = unresolved.length === 0;
  const resolvedDeck = deck.flatMap(({ card }) => (card === null ? [] : [card]));
  const curve = [0, 0, 0, 0, 0, 0, 0];
  const pips = [0, 0, 0, 0, 0];
  const sources = [0, 0, 0, 0, 0];
  const colorCounts = { white: 0, blue: 0, black: 0, red: 0, green: 0 };
  let spells = 0;
  let manaValueSum = 0;
  for (const card of resolvedDeck) {
    for (const color of card.colors ?? []) {
      if (color === "W") colorCounts.white += 1;
      else if (color === "U") colorCounts.blue += 1;
      else if (color === "B") colorCounts.black += 1;
      else if (color === "R") colorCounts.red += 1;
      else if (color === "G") colorCounts.green += 1;
    }
    (card.pips ?? [0, 0, 0, 0, 0]).forEach((count, index) => { pips[index] += count; });
    if (isLand(card)) {
      fakeLandManaColors(card).forEach((produces, index) => {
        if (produces) sources[index] += 1;
      });
      continue;
    }
    spells += 1;
    manaValueSum += card.mana_value ?? 0;
    curve[Math.min(6, card.mana_value ?? 0)] += 1;
  }
  const stackCounts = new Map<number, number>();
  for (const { id, card } of deck) {
    const column = request.deck_columns?.[id];
    if (column !== undefined && !(card && isLand(card))) stackCounts.set(column, (stackCounts.get(column) ?? 0) + 1);
  }
  return {
    stack_counts: [...stackCounts],
    basic_land_count: resolvedDeck.filter(isBasicLand).length,
    virtual_spells: request.virtual_deck.flatMap(({ instance_id, name }) => {
      const card = resolve(name);
      return !card || isLand(card) ? [] : [{
        instance_id, name, cmc: card.mana_value ?? 0, colors: card.colors ?? [], rarity: "",
        type_line: card.core_types.join(" "), set_code: "", collector_number: "",
      }];
    }),
    sample_deck: [
      ...request.physical_deck.map((card) => ({
        instance_id: card.instance_id,
        name: card.name,
        set_code: card.set_code,
        collector_number: card.collector_number,
        ...(card.printing === undefined ? {} : { printing: card.printing }),
      })),
      ...request.virtual_deck.map(({ instance_id, name }) => ({ instance_id, name })),
    ],
    additions: request.authorized_addition_names.map((name) => {
      const card = resolve(name);
      return card === null
        ? { name, card_type: null, basic_land: null, land: null, snow: null, mana_colors: null, spell_stack: null }
        : {
            name,
            card_type: { supertypes: card.supertypes ?? [], core_types: card.core_types, subtypes: card.subtypes ?? [] },
            basic_land: isBasicLand(card),
            land: isLand(card),
            mana_colors: fakeLandManaColors(card),
            spell_stack: isLand(card) ? null : {
              row: sectionKind(card) === "creatures" ? 0 : 1, column: card.mana_value ?? 0,
            },
            snow: (card.supertypes ?? []).includes("Snow"),
          };
    }),
    total: deck.length,
    basic_land_ids: deck.filter(({ card }) => card !== null && isBasicLand(card)).map(({ id }) => id),
    nonbasic_physical_deck_ids: request.physical_deck
      .filter((physical) => {
        const card = lookup(physical.name, physical);
        return card !== null && !isBasicLand(card);
      })
      .map((physical) => physical.instance_id),
    removable_virtual_ids: request.virtual_deck
      .filter((copy) => {
        const card = resolve(copy.name);
        return card !== null && !isBasicLand(card);
      })
      .map((copy) => copy.instance_id),
    unresolved_ids: unresolved,
    statistics: deckResolved ? {
      lands: resolvedDeck.length - spells,
      spells,
      basic_lands: resolvedDeck.filter(isBasicLand).length,
      curve,
      mean_mana_value: spells === 0 ? 0 : manaValueSum / spells,
      type_rows: TYPE_ROWS.map((coreType) => ({
        core_type: coreType,
        count: resolvedDeck.filter((card) => card.core_types.includes(coreType)).length,
      })),
      color_pips: pips,
      color_sources: sources,
      color_counts: colorCounts,
    } : null,
    sections: deckSections(deck),
    land_ids: deck.filter(({ card }) => card !== null && isLand(card)).map(({ id }) => id),
  };
}

/** Mirrors `draft_core::workspace::resolve_deck_registration`. */
export function resolveDeckRegistrationFake(request: DraftRegistrationRequest): DraftRegistration {
  const claimed = new Set<string>();
  const namesById = new Map(request.pool.map((copy) => [copy.instance_id, copy.name]));
  const mainDeck: string[] = [];
  for (const slot of request.main_deck) {
    if (slot.kind === "drafted") {
      if (namesById.has(slot.instance_id)) claimed.add(slot.instance_id);
      mainDeck.push(namesById.get(slot.instance_id) ?? "");
    } else {
      mainDeck.push(slot.name);
    }
  }
  const standIns: DraftRegistration["stand_ins"] = [];
  if (request.route === "names") {
    const unclaimed = new Map<string, string[]>();
    for (const copy of request.pool) {
      if (claimed.has(copy.instance_id)) continue;
      unclaimed.set(copy.name, [...(unclaimed.get(copy.name) ?? []), copy.instance_id]);
    }
    for (const slot of request.main_deck) {
      if (slot.kind === "drafted") continue;
      const drafted = unclaimed.get(slot.name)?.shift();
      if (drafted === undefined) continue;
      claimed.add(drafted);
      if (slot.kind === "added") standIns.push({ added_instance_id: slot.instance_id, drafted_instance_id: drafted });
    }
  }
  const outside = request.pool.filter((copy) => !claimed.has(copy.instance_id));
  let ordered: DraftRegistrationCopy[] = outside;
  if (request.route === "names") {
    // Groups in the order each name first appears in the complete pool.
    const groups = new Map<string, DraftRegistrationCopy[]>();
    for (const copy of request.pool) if (!groups.has(copy.name)) groups.set(copy.name, []);
    for (const copy of outside) groups.get(copy.name)?.push(copy);
    ordered = [...groups.values()].flat();
  }
  return {
    main_deck: mainDeck,
    sideboard: ordered.map((copy) => copy.name),
    sideboard_instance_ids: ordered.map((copy) => copy.instance_id),
    stand_ins: standIns,
  };
}

const GROUP_ORDER: Readonly<Record<PoolGroupingKey, readonly DraftPoolGroupKind[]>> = {
  mana_value: ["mana_value0", "mana_value1", "mana_value2", "mana_value3", "mana_value4", "mana_value5", "mana_value6_plus"],
  color: ["white", "blue", "black", "red", "green", "multicolor", "colorless"],
  type: ["creature", "instant", "sorcery", "enchantment", "artifact", "planeswalker", "land", "other"],
  rarity: ["mythic", "rare", "uncommon", "common", "rarity_other"],
};
const COLOR_KINDS: Readonly<Record<string, DraftPoolGroupKind>> = {
  W: "white", U: "blue", B: "black", R: "red", G: "green",
};

/** A copy's exclusive group on `grouping`, read from its printed fields as the engine's classifiers are. */
function fakeGroup(card: DraftCardInstance, grouping: PoolGroupingKey): DraftPoolGroupKind {
  switch (grouping) {
    case "mana_value":
      return card.cmc >= 6 ? "mana_value6_plus" : `mana_value${card.cmc}` as DraftPoolGroupKind;
    case "color":
      return card.colors.length > 1 ? "multicolor" : COLOR_KINDS[card.colors[0] ?? ""] ?? "colorless";
    case "type":
      return GROUP_ORDER.type.find((kind) => card.type_line.toLowerCase().includes(kind)) ?? "other";
    case "rarity": {
      const rarity = card.rarity.toLowerCase() as DraftPoolGroupKind;
      return GROUP_ORDER.rarity.includes(rarity) ? rarity : "rarity_other";
    }
  }
}

/** Mirrors `PoolFilter::is_active`. (This module imports nothing that loads the adapter it fakes.) */
function filterActive(filter: PoolFilter): boolean {
  return filter.query.trim() !== "" || filter.types.length > 0 || filter.colors.length > 0
    || filter.rarities.length > 0 || filter.mana_value != null;
}

/**
 * A fake of `draft_core::view::project_pool_listing` for unit tests, which
 * cannot load the draft WASM: the listing's copies by their exclusive group in
 * engine group order, each group in `order` (the ids the test's engine ranks
 * by the requested secondary key; listing order without a key or without `order`). An active filter keeps exactly `kept` -- the
 * filter rules themselves are tested in draft-core -- and the counts are the
 * listing's.
 */
export function projectPoolListingFake(
  { order, kept }: { order?: readonly string[]; kept?: readonly string[] } = {},
) {
  return async (
    listing: readonly DraftCardInstance[],
    request: PoolListingRequest,
  ): Promise<PoolListingProjection> => {
    const matching = filterActive(request.filter) && kept !== undefined
      ? listing.filter((card) => kept.includes(card.instance_id))
      : [...listing];
    // Without a secondary key each group keeps its own (here: listing) order.
    const rank = (card: DraftCardInstance) => {
      const index = request.order === null ? -1 : order?.indexOf(card.instance_id) ?? -1;
      return index < 0 ? Number.MAX_SAFE_INTEGER : index;
    };
    const groupOrder = GROUP_ORDER[request.grouping];
    const ordered = matching
      .map((card, position) => ({ card, position, group: groupOrder.indexOf(fakeGroup(card, request.grouping)) }))
      .sort((left, right) => left.group - right.group || rank(left.card) - rank(right.card) || left.position - right.position);
    const groups: PoolListingProjection["groups"] = [];
    for (const { card } of ordered) {
      const kind = fakeGroup(card, request.grouping);
      const last = groups[groups.length - 1];
      if (last?.kind === kind) last.instance_ids.push(card.instance_id);
      else groups.push({ kind, instance_ids: [card.instance_id] });
    }
    return { groups, matching: matching.length, total: listing.length };
  };
}

/** The adapter exports the fakes replace. */
const PREVIEW_SECTIONS: readonly DraftWorkspaceDeckSectionKind[] = [
  "creatures", "noncreature_spells", "lands",
];

function sectionCount(analysis: DraftWorkspaceDeckAnalysis, kind: DraftWorkspaceDeckSectionKind): number {
  return analysis.sections.find((section) => section.kind === kind)?.count ?? 0;
}

/** Mirrors `draft_core::workspace::analyze_pick_preview` and `pick_pass::apply_pool_pick_transition`. */
export async function analyzePickPreviewFake(
  request: DraftPickPreviewRequest,
): Promise<DraftPickPreviewAnalysis> {
  const projectedPool = [...request.pool];
  const seen = new Set<string>();
  for (const effectId of request.activated_effect_ids) {
    if (seen.has(effectId)) return { projected: null, impact: null };
    seen.add(effectId);
    const index = projectedPool.findIndex(
      (card) => card.instance_id === effectId && card.draft_effect === "additional_pick",
    );
    if (index < 0) return { projected: null, impact: null };
    projectedPool.splice(index, 1);
  }
  projectedPool.push(...request.candidate_cards);

  const base = await analyzeWorkspaceDeckFake({
    physical_deck: request.pool,
    virtual_deck: [],
    authorized_addition_names: [],
  });
  const projected = await analyzeWorkspaceDeckFake({
    physical_deck: projectedPool,
    virtual_deck: [],
    authorized_addition_names: [],
  });

  if (base.statistics === null || projected.statistics === null) {
    return { projected, impact: null };
  }
  const baseColors = base.statistics.color_counts ?? { white: 0, blue: 0, black: 0, red: 0, green: 0 };
  const projectedColors = projected.statistics.color_counts ?? { white: 0, blue: 0, black: 0, red: 0, green: 0 };
  return {
    projected,
    impact: {
      curve_deltas: projected.statistics.curve.map((count, index) => count - base.statistics!.curve[index]),
      section_deltas: PREVIEW_SECTIONS.map((kind) => ({
        kind,
        delta: sectionCount(projected, kind) - sectionCount(base, kind),
      })),
      color_deltas: {
        white: projectedColors.white - baseColors.white,
        blue: projectedColors.blue - baseColors.blue,
        black: projectedColors.black - baseColors.black,
        red: projectedColors.red - baseColors.red,
        green: projectedColors.green - baseColors.green,
      },
      mean_mana_value: projected.statistics.mean_mana_value,
      mean_mana_value_delta: projected.statistics.mean_mana_value - base.statistics.mean_mana_value,
    },
  };
}

export const draftWorkspaceEngineFakeExports = {
  prepareWorkspacePolicy: async () => {},
  workspacePolicyPrepared: () => true,
  resolveWorkspacePolicy: resolveWorkspacePolicyFake,
  planWorkspaceSuggestion: planWorkspaceSuggestionFake,
  analyzeWorkspaceDeck: analyzeWorkspaceDeckFake,
  analyzePickPreview: analyzePickPreviewFake,
  resolveDeckRegistration: resolveDeckRegistrationFake,
};
