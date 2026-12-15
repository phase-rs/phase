import { useEffect, useLayoutEffect, useRef, useState } from "react";

import {
  DraftAdapter,
  type DraftCardInstance,
  type DraftPoolGroups,
  type PoolOrderKey,
} from "../../../adapter/draft-adapter";
import type { DraftWorkspaceState, DraftZone, WorkspaceEditBaseline } from "./types";
import { normalizeWorkspaceForBoardGeometry, rebuildWorkspaceZone } from "./workspacePlacement";
import {
  resolveBoardOrdering,
  type DraftBoardOrder,
  type DraftBoardOrdering,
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

const SOURCE_ZONE: Readonly<Record<OrderingSource, DraftZone>> = {
  "board:deck": "deck",
  "board:sideboard": "sideboard",
  "list:deck": "deck",
  "list:sideboard": "sideboard",
};

interface OrderingInput extends WorkspaceOrderingSnapshot {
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

/** The engine's order of one pool by one key. */
interface PoolOrder {
  pool: readonly DraftCardInstance[];
  ranks: ReadonlyMap<string, number>;
}

function orderKey(order: Exclude<DraftBoardOrder, "none">): PoolOrderKey {
  return order === "cmc" ? "mana_value" : order;
}

/** Asks the engine to order `listing` by `key`; undefined unless it returns every copy exactly once. */
async function requestRanks(
  listing: readonly DraftCardInstance[],
  key: PoolOrderKey,
): Promise<ReadonlyMap<string, number> | undefined> {
  const ids = await new DraftAdapter().orderPoolListing(listing, key);
  const ranks = new Map(ids.map((id, index) => [id, index]));
  return ranks.size === listing.length && ids.length === listing.length
    && listing.every((card) => ranks.has(card.instance_id))
    ? ranks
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
 * The explicit re-sort of one zone: the only path that applies a secondary
 * order. It asks the engine for the order (`order_pool_listing`), then lays the
 * zone out from the owner's latest workspace and commits that layout together
 * with the new grouping and order. Any edit to the zone, drag through it or
 * lock while the engine call is pending discards the result, so the player's
 * newer edit wins; edits to the other zone survive because only this zone is
 * rebuilt. Preferences are saved only when the owner accepts the layout.
 */
export function usePoolOrdering(input: OrderingInput) {
  const live = useRef(input);
  const mounted = useRef(false);
  const revisions = useRef<Record<DraftZone, number>>({ deck: 0, sideboard: 0 });
  // Bumped whenever a control leaves the screen, so a request it launched
  // cannot commit even if the control comes back or another control of the
  // same zone stays visible.
  const sourceGenerations = useRef(new Map<OrderingSource, number>());
  // A compact list renders by group and then by the zone's saved order, so it
  // needs the engine's order of the whole pool for that key. It is kept per key
  // and pool, across view changes, and requested again after a remount; it
  // never touches saved placements.
  const [poolOrders, setPoolOrders] = useState<Partial<Record<PoolOrderKey, PoolOrder>>>({});
  const requestedOrders = useRef(new Map<PoolOrderKey, readonly DraftCardInstance[]>());

  const update = (next: OrderingInput) => {
    for (const zone of ["deck", "sideboard"] as const) {
      if (live.current.pool !== next.pool || live.current.groups !== next.groups
        || live.current.view !== next.view || live.current.locked !== next.locked
        || live.current.dragZones.has(zone) !== next.dragZones.has(zone)
        || zoneChanged(live.current, next, zone)) {
        revisions.current[zone] += 1;
      }
    }
    for (const source of live.current.sources) {
      if (!next.sources.has(source)) {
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

  // The order a zone's controls show: a key the pool does not offer (Rarity in
  // a Cube) falls back exactly as the controls do.
  const hasRarity = input.groups.workspace_capabilities.rarity_group_order !== null;
  const shownOrder = (zone: DraftZone) => resolveBoardOrdering(input.preferences[zone], hasRarity).order;
  const deckOrder = shownOrder("deck");
  const sideboardOrder = shownOrder("sideboard");
  const compactView = input.view === "compact";
  const pool = input.pool;
  useEffect(() => {
    if (!compactView) return;
    for (const order of new Set([deckOrder, sideboardOrder])) {
      if (order === "none") continue;
      const key = orderKey(order);
      if (requestedOrders.current.get(key) === pool) continue;
      requestedOrders.current.set(key, pool);
      // A failed request is forgotten, so showing the compact list again retries it.
      const forget = () => {
        if (requestedOrders.current.get(key) === pool) requestedOrders.current.delete(key);
      };
      requestRanks(pool, key).then((ranks) => {
        if (ranks === undefined) forget();
        else if (mounted.current) setPoolOrders((orders) => ({ ...orders, [key]: { pool, ranks } }));
      }).catch(forget);
    }
  }, [compactView, deckOrder, pool, sideboardOrder]);

  /** Re-sorts the zone `source` shows; the request lives only while that control does. */
  async function resortZone(source: OrderingSource, requested: DraftBoardOrdering) {
    const before = live.current;
    const zone = SOURCE_ZONE[source];
    if (!before.sources.has(source) || before.locked || before.dragZones.has(zone)) return;
    const revision = ++revisions.current[zone];
    const generation = sourceGenerations.current.get(source) ?? 0;
    const ordering = resolveBoardOrdering(requested, before.groups.workspace_capabilities.rarity_group_order !== null);
    let ranks: ReadonlyMap<string, number> | undefined;
    const key = ordering.order === "none" ? undefined : orderKey(ordering.order);
    // A compact list renders every copy by group, so it orders the whole pool.
    const wholePool = before.view === "compact";
    try {
      if (key !== undefined) {
        const listing = wholePool ? before.pool : before.pool.filter(
          (card) => before.workspace.placements[card.instance_id]?.zone === zone,
        );
        ranks = await requestRanks(listing, key);
        if (ranks === undefined) return;
      }
    } catch {
      return;
    }

    // Apply to the latest workspace so edits in the other zone survive.
    const current = live.current;
    if (!mounted.current || current.locked || revision !== revisions.current[zone]
      || !current.sources.has(source) || generation !== (sourceGenerations.current.get(source) ?? 0)) return;
    const snapshot = current.readLatest?.();
    if (current.readLatest !== undefined && (
      snapshot === undefined || snapshot.locked || snapshot.pool !== before.pool || snapshot.groups !== before.groups
    )) return;
    const latest = snapshot === undefined ? current : {
      ...current,
      workspace: normalizeWorkspaceForBoardGeometry(snapshot.workspace, snapshot.pool, snapshot.groups, current.preferences),
    };
    if (zoneChanged(before, latest, zone)) return;
    const nextPreferences = { ...latest.preferences, [zone]: { ...latest.preferences[zone], ...ordering } };
    const nextWorkspace = rebuildWorkspaceZone(latest.workspace, zone, latest.pool, latest.groups, nextPreferences[zone], ranks);
    // The owner can reject a layout (an exclusive operation such as a deck
    // submission, or an ended sideboarding prompt). Publish the matching
    // preferences only after the layout is accepted.
    // The layout was rebuilt from the snapshot, so it commits against the
    // snapshot's identity rather than the last rendered one.
    if (latest.onWorkspaceChange(nextWorkspace, snapshot?.baseline) === false) return;
    update({ ...latest, workspace: nextWorkspace, preferences: nextPreferences });
    latest.onPreferencesChange(nextPreferences);
    if (key !== undefined && wholePool && ranks !== undefined) {
      const ordered = ranks;
      requestedOrders.current.set(key, before.pool);
      setPoolOrders((orders) => ({ ...orders, [key]: { pool: before.pool, ranks: ordered } }));
    }
  }

  /** The engine order a compact list of `zone` renders: the zone's saved order over the current pool. */
  const compactRanks = (zone: DraftZone): ReadonlyMap<string, number> | undefined => {
    const order = shownOrder(zone);
    if (order === "none") return undefined;
    const known = poolOrders[orderKey(order)];
    return known?.pool === input.pool ? known.ranks : undefined;
  };

  return {
    resortZone,
    compactRanks,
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
