import { useEffect, useLayoutEffect, useRef, useState } from "react";

import type {
  DraftCardInstance,
  DraftPoolGroups,
  PackDistribution,
  PoolListingProjection,
  PoolListingRequest,
  PoolOrderKey,
} from "../../../adapter/draft-adapter";
import { EMPTY_POOL_FILTER, projectPoolListing } from "../../../viewmodel/limitedPoolFilter";
import type { DraftWorkspaceState, DraftZone, WorkspaceEditBaseline } from "./types";
import {
  normalizeWorkspaceForBoardGeometry,
  projectionGrouping,
  rebuildWorkspaceZone,
  rebuildWorkspaceZoneRows,
} from "./workspacePlacement";
import {
  resolveBoardOrdering,
  type DraftBoardOrder,
  type DraftBoardOrdering,
  type DraftBoardPreferences,
  type DraftWorkspacePreferences,
  type DraftWorkspaceView,
} from "./workspacePreferences";

/** The workspace owner's current state, read when a re-sort is ready to commit. */
export interface WorkspaceOrderingSnapshot {
  pool: readonly DraftCardInstance[];
  groups: DraftPoolGroups;
  workspace: DraftWorkspaceState;
  locked: boolean;
  /** The owner's identity for this read; a re-sort commits against it. */
  baseline?: WorkspaceEditBaseline;
}

/** Which ordering controls a re-sort comes from: a zone's board, or the compact list's tab for a zone. */
export type OrderingControl = "board" | "list";
export type OrderingSource = `${OrderingControl}:${DraftZone}`;

export function orderingSource(control: OrderingControl, zone: DraftZone): OrderingSource {
  return `${control}:${zone}`;
}

export const SOURCE_ZONE: Readonly<Record<OrderingSource, DraftZone>> = {
  "board:deck": "deck",
  "board:sideboard": "sideboard",
  "list:deck": "deck",
  "list:sideboard": "sideboard",
};

type PendingArrangement = { source: OrderingSource };

interface OrderingInput extends WorkspaceOrderingSnapshot {
  distribution?: PackDistribution;
  stacksLayout: boolean;
  waitingForSpells: boolean;
  virtualSpells?: readonly DraftCardInstance[];
  deckGroups?: DraftPoolGroups;
  preferences: DraftWorkspacePreferences;
  view: DraftWorkspaceView;
  /** The ordering controls on screen. */
  sources: ReadonlySet<OrderingSource>;
  /** The zones an active drag lifts a card from or targets. */
  dragZones: ReadonlySet<DraftZone>;
  readLatest?(): WorkspaceOrderingSnapshot | undefined;
  onWorkspaceChange(next: DraftWorkspaceState, baseline?: WorkspaceEditBaseline): boolean | void;
  onPreferencesChange(next: DraftWorkspacePreferences): void;
}

/** The engine's projection of one pool for one grouping and order. */
interface PoolProjection {
  pool: readonly DraftCardInstance[];
  projection: PoolListingProjection;
}

function orderKey(order: DraftBoardOrder): PoolOrderKey | null {
  if (order === "none") return null;
  return order === "cmc" ? "mana_value" : order;
}

/** The unfiltered request that arranges a board by `ordering`. */
function arrangementRequest(ordering: DraftBoardOrdering, distribution: PackDistribution | undefined): PoolListingRequest {
  return { distribution, grouping: projectionGrouping(ordering.sort), order: orderKey(ordering.order), filter: EMPTY_POOL_FILTER };
}

function requestKey(request: PoolListingRequest): string {
  return JSON.stringify([request.distribution, request.grouping, request.order]);
}

/** Asks the engine to arrange `listing`; undefined unless the projection holds every copy exactly once. */
async function requestArrangement(
  listing: readonly DraftCardInstance[],
  request: PoolListingRequest,
): Promise<PoolListingProjection | undefined> {
  const projection = await projectPoolListing(listing, request);
  const ids = projection.groups.flatMap((group) => group.instance_ids);
  const projected = new Set(ids);
  return projected.size === listing.length && ids.length === listing.length
    && listing.every((card) => projected.has(card.instance_id))
    ? projection
    : undefined;
}

function zoneChanged(before: OrderingInput, after: OrderingInput, zone: DraftZone): boolean {
  const a = before.preferences[zone];
  const b = after.preferences[zone];
  if (zone === "deck" && (
    before.preferences.phoneDeckVisualColumnCaps !== after.preferences.phoneDeckVisualColumnCaps
    || before.preferences.tabletDeckVisualColumnCaps !== after.preferences.tabletDeckVisualColumnCaps
  )) return true;
  if (a.sort !== b.sort || a.order !== b.order || a.rows !== b.rows || a.columnCount !== b.columnCount
    || before.workspace.recordedSortLayouts?.[zone] !== after.workspace.recordedSortLayouts?.[zone]) return true;
  const left = before.workspace.placements;
  const right = after.workspace.placements;
  return Object.entries(left).some(([id, placement]) => {
    if (placement.zone !== zone) return false;
    const next = right[id];
    return next?.zone !== zone || placement.column !== next.column
      || placement.row !== next.row || placement.order !== next.order;
  }) || Object.entries(right).some(([id, placement]) => placement.zone === zone && left[id]?.zone !== zone);
}

/**
 * The explicit arrangement of one zone: the only path that lays a zone out by
 * its grouping, secondary order and column count. It asks the engine for its
 * projection of the zone (`project_pool_listing`), then lays the zone out from
 * the owner's latest workspace and commits that layout together with the new
 * board preferences. Any edit to the zone, drag through it or lock while the
 * engine call is pending discards the result, so the player's newer edit wins;
 * edits to the other zone survive because only this zone is rebuilt.
 * Preferences are saved only when the owner accepts the layout.
 */
export function usePoolOrdering(input: OrderingInput) {
  const live = useRef(input);
  const mounted = useRef(false);
  const stacksGeneration = useRef(0);
  const [pending, setPending] = useState<Partial<Record<DraftZone, PendingArrangement>>>({});
  const revisions = useRef<Record<DraftZone, number>>({ deck: 0, sideboard: 0 });
  // A newer explicit sort supersedes initialization even if the Deck
  // also changed before the initial projection arrived.
  const lastSort = useRef<Record<DraftZone, number>>({ deck: 0, sideboard: 0 });
  // Bumped whenever a control leaves the screen, so a request it launched
  // cannot commit even if the control comes back or another control of the
  // same zone stays visible.
  const sourceGenerations = useRef(new Map<OrderingSource, number>());
  // A compact list renders the engine's projection of the whole pool for its
  // zone's grouping and order. It is kept per request and pool, across view
  // changes, and requested again after a remount; it never touches saved
  // placements.
  const [poolProjections, setPoolProjections] = useState<Partial<Record<string, PoolProjection>>>({});
  const requestedProjections = useRef(new Map<string, readonly DraftCardInstance[]>());

  const update = (next: OrderingInput) => {
    if (live.current.stacksLayout !== next.stacksLayout) stacksGeneration.current += 1;
    for (const zone of ["deck", "sideboard"] as const) {
      if (live.current.pool !== next.pool || live.current.groups !== next.groups
        || live.current.distribution !== next.distribution
        || live.current.view !== next.view || live.current.locked !== next.locked
        || live.current.dragZones.has(zone) !== next.dragZones.has(zone)
        || zoneChanged(live.current, next, zone)) {
        revisions.current[zone] += 1;
      }
    }
    for (const source of live.current.sources) {
      if (!next.sources.has(source)) {
        const zone = SOURCE_ZONE[source];
        setPending((known) => known[zone]?.source === source ? { ...known, [zone]: undefined } : known);
        sourceGenerations.current.set(source, (sourceGenerations.current.get(source) ?? 0) + 1);
      }
    }
    live.current = next;
  };

  useLayoutEffect(() => {
    mounted.current = true;
    const revision = revisions.current;
    return () => {
      mounted.current = false;
      revision.deck += 1;
      revision.sideboard += 1;
    };
  }, []);

  useLayoutEffect(() => { update(input); });

  // The grouping and order a zone's controls show: a key the pool does not
  // offer (Rarity in a Cube) falls back exactly as the controls do.
  const hasRarity = input.groups.workspace_capabilities.rarity_group_order !== null;
  const shownRequest = (zone: DraftZone) => arrangementRequest(resolveBoardOrdering(input.preferences[zone], hasRarity), input.distribution);
  const deckKey = requestKey(shownRequest("deck"));
  const sideboardKey = requestKey(shownRequest("sideboard"));
  const compactView = input.view === "compact";
  const pool = input.pool;
  useEffect(() => {
    if (!compactView) return;
    for (const zone of ["deck", "sideboard"] as const) {
      const request = arrangementRequest(resolveBoardOrdering(live.current.preferences[zone], hasRarity), live.current.distribution);
      const key = requestKey(request);
      if (requestedProjections.current.get(key) === pool) continue;
      requestedProjections.current.set(key, pool);
      // A failed request is forgotten, so showing the compact list again retries it.
      const forget = () => {
        if (requestedProjections.current.get(key) === pool) requestedProjections.current.delete(key);
      };
      requestArrangement(pool, request).then((projection) => {
        if (projection === undefined) forget();
        else if (mounted.current) setPoolProjections((known) => ({ ...known, [key]: { pool, projection } }));
      }).catch(forget);
    }
  }, [compactView, deckKey, hasRarity, pool, sideboardKey]);

  /**
   * Arranges the zone `source` shows by `requested` (its grouping, order, rows
   * and column count over the zone's current preferences); resolves whether
   * the owner accepted the layout. The request lives only while that control does.
   */
  async function resortZone(
    source: OrderingSource,
    requested: Partial<DraftBoardPreferences>,
    initializeStacks?: { retry: () => void },
  ): Promise<boolean> {
    const zone = SOURCE_ZONE[source];
    if (pending[zone] && !initializeStacks) return false;
    // Board and list can both show this zone. Only the request that acquired
    // the controls may release them, even across Stacks re-entry.
    const request = { source };
    setPending((known) => ({ ...known, [zone]: request }));
    try {
      return await arrange(source, requested, initializeStacks);
    } finally {
      setPending((known) => known[zone] === request ? { ...known, [zone]: undefined } : known);
    }
  }

  async function arrange(
    source: OrderingSource,
    requested: Partial<DraftBoardPreferences>,
    initializeStacks?: { retry: () => void },
  ): Promise<boolean> {
    const before = live.current;
    const zone = SOURCE_ZONE[source];
    if (!before.sources.has(source) || before.locked || before.dragZones.has(zone)) return false;
    if (zone === "deck" && before.waitingForSpells) return false;
    const activation = stacksGeneration.current;
    const revision = ++revisions.current[zone];
    lastSort.current[zone] = revision;
    const generation = sourceGenerations.current.get(source) ?? 0;
    const merged = { ...before.preferences[zone], ...requested };
    const zonePreferences: DraftBoardPreferences = {
      ...merged,
      ...resolveBoardOrdering(merged, before.groups.workspace_capabilities.rarity_group_order !== null),
    };
    const request = arrangementRequest(zonePreferences, before.distribution);
    // A compact list renders every copy by group, so it projects the whole pool.
    const wholePool = before.view === "compact";
    const arrangementPool = zone === "deck" && before.virtualSpells?.length
      ? [...before.pool, ...before.virtualSpells] : before.pool;
    let projection: PoolListingProjection | undefined;
    let physicalProjection: PoolListingProjection | undefined;
    try {
      // Compact lists cache a physical-only projection. The persistent
      // Deck arrangement must also include the engine's virtual spells.
      const listing = wholePool && arrangementPool === before.pool ? before.pool : arrangementPool.filter(
        (card) => before.workspace.placements[card.instance_id]?.zone === zone,
      );
      projection = await requestArrangement(listing, request);
      if (projection === undefined) return false;
      if (wholePool) {
        physicalProjection = listing === before.pool ? projection : await requestArrangement(before.pool, request);
        if (!physicalProjection) return false;
      }
    } catch {
      return false;
    }

    // Apply to the latest workspace so edits in the other zone survive.
    const current = live.current;
    if (!mounted.current || lastSort.current[zone] !== revision || !current.sources.has(source)
      || generation !== (sourceGenerations.current.get(source) ?? 0)) return false;
    if (initializeStacks && activation !== stacksGeneration.current) return false;
    if (current.locked || revision !== revisions.current[zone]
      || (zone === "deck" && (current.waitingForSpells || before.virtualSpells !== current.virtualSpells))) {
      initializeStacks?.retry();
      return false;
    }
    const snapshot = current.readLatest?.();
    if (current.readLatest !== undefined && (
      snapshot === undefined || snapshot.locked || snapshot.pool !== before.pool || snapshot.groups !== before.groups
    )) return false;
    const latest = snapshot === undefined ? current : {
      ...current,
      workspace: normalizeWorkspaceForBoardGeometry(snapshot.workspace, snapshot.pool, snapshot.groups, current.preferences),
    };
    if (zoneChanged(before, latest, zone)) {
      initializeStacks?.retry();
      return false;
    }
    // Commit only the requested arrangement. Headers can change during projection.
    const nextPreferences = {
      ...latest.preferences,
      [zone]: {
        ...latest.preferences[zone],
        sort: zonePreferences.sort,
        order: zonePreferences.order,
        ...(requested.rows === undefined ? {} : { rows: requested.rows }),
        ...(requested.columnCount === undefined ? {} : { columnCount: requested.columnCount }),
      },
    };
    // Rows first, by the engine's creature classification; then the columns.
    const groups = zone === "deck" ? latest.deckGroups ?? latest.groups : latest.groups;
    const rowsArranged = zonePreferences.rows === latest.preferences[zone].rows && !initializeStacks
      ? latest.workspace
      : rebuildWorkspaceZoneRows(latest.workspace, zone, groups, zonePreferences);
    const nextWorkspace = rebuildWorkspaceZone(rowsArranged, zone, arrangementPool, groups, zonePreferences, projection);
    // The owner can reject a layout (an exclusive operation such as a deck
    // submission, or an ended sideboarding prompt). Publish the matching
    // preferences only after the layout is accepted.
    // The layout was rebuilt from the snapshot, so it commits against the
    // snapshot's identity rather than the last rendered one.
    if (latest.onWorkspaceChange(nextWorkspace, snapshot?.baseline) === false) return false;
    update({ ...latest, workspace: nextWorkspace, preferences: nextPreferences });
    latest.onPreferencesChange(nextPreferences);
    if (physicalProjection) {
      const key = requestKey(request);
      const known = physicalProjection;
      requestedProjections.current.set(key, before.pool);
      setPoolProjections((projections) => ({ ...projections, [key]: { pool: before.pool, projection: known } }));
    }
    return true;
  }

  /** The engine's projection a compact list of `zone` renders: the whole pool by the zone's grouping and order. */
  const compactProjection = (zone: DraftZone): PoolListingProjection | undefined => {
    const known = poolProjections[requestKey(shownRequest(zone))];
    return known?.pool === input.pool ? known.projection : undefined;
  };

  return {
    resortZone,
    pending: { deck: input.waitingForSpells || !!pending.deck, sideboard: !!pending.sideboard },
    compactProjection,
    publishWorkspace(next: DraftWorkspaceState) {
      const latest = live.current;
      const accepted = latest.onWorkspaceChange(next);
      if (accepted !== false) update({ ...latest, workspace: next });
      return accepted;
    },
    publishPreferences(next: DraftWorkspacePreferences) {
      const latest = live.current;
      update({ ...latest, preferences: next });
      latest.onPreferencesChange(next);
    },
  };
}
