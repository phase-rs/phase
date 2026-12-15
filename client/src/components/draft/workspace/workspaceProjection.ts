import type { DraftCardInstance } from "../../../adapter/draft-adapter";
import type { DeckCardCount } from "../../../adapter/types";
import type {
  DraftCardPlacement,
  DraftWorkspaceState,
  DraftWorkspaceVirtualBasic,
} from "./types";

function nextDefaultOrder(placements: Readonly<Record<string, DraftCardPlacement>>): number {
  let maximum = -1;
  for (const placement of Object.values(placements)) {
    if (
      placement.zone === "deck"
      && placement.row === 0
      && placement.column === 0
    ) {
      maximum = Math.max(maximum, placement.order);
    }
  }
  return maximum + 1;
}

export function makeVirtualBasicInstanceId(token: string): string {
  return `workspace-basic:${token}`;
}

export function addVirtualBasic(
  state: DraftWorkspaceState,
  pool: readonly DraftCardInstance[],
  basic: DraftWorkspaceVirtualBasic,
): DraftWorkspaceState {
  if (basic.instanceId.length === 0 || basic.name.length === 0) return state;

  const identityExists = pool.some((card) => card.instance_id === basic.instanceId)
    || state.virtualBasics.some((current) => current.instanceId === basic.instanceId)
    || state.placements[basic.instanceId] !== undefined;
  if (identityExists) return state;

  return {
    ...state,
    placements: {
      ...state.placements,
      [basic.instanceId]: {
        zone: "deck",
        row: 0,
        column: 0,
        order: nextDefaultOrder(state.placements),
      },
    },
    virtualBasics: [...state.virtualBasics, basic],
  };
}

export function removeVirtualBasic(
  state: DraftWorkspaceState,
  instanceId: string,
): DraftWorkspaceState {
  const index = state.virtualBasics.findIndex((basic) => basic.instanceId === instanceId);
  if (index < 0) return state;

  const virtualBasics = state.virtualBasics.filter((_, currentIndex) => currentIndex !== index);
  const placements = { ...state.placements };
  delete placements[instanceId];
  return { ...state, placements, virtualBasics };
}

export function projectDeckNames(
  state: DraftWorkspaceState,
  pool: readonly DraftCardInstance[],
): string[] {
  return projectWorkspacePartition(state, pool).mainDeck;
}

export interface DraftWorkspacePartition {
  mainDeck: string[];
  sideboard: string[];
}

/**
 * The workspace as arranged: every copy, drafted or added, in the zone it
 * occupies. After registration every added copy is a registered one, so this
 * is a Bo3 game's partition -- a registered addition sided out between games
 * (CR 100.4b) stays in its sideboard. Before registration use
 * `projectWorkspaceSubmission`, whose sideboard is the registration's.
 */
export function projectWorkspacePartition(
  state: DraftWorkspaceState,
  pool: readonly DraftCardInstance[],
): DraftWorkspacePartition {
  const mainDeck: string[] = [];
  const sideboard: string[] = [];
  for (const card of pool) {
    const zone = state.placements[card.instance_id]?.zone;
    if (zone === "deck") mainDeck.push(card.name);
    if (zone === "sideboard") sideboard.push(card.name);
  }
  for (const basic of state.virtualBasics) {
    const zone = state.placements[basic.instanceId]?.zone;
    if (zone === "deck") mainDeck.push(basic.name);
    if (zone === "sideboard") sideboard.push(basic.name);
  }
  return { mainDeck, sideboard };
}

/**
 * The deck a submission registers: its main deck (drafted copies by exact
 * copy, additions as `null`) and, CR 100.4b, the sideboard the engine binds --
 * the drafted copies outside the main deck. An addition staged in the Pool was
 * never registered, so it is no card of that sideboard, and every pre-match
 * export and saved deck reads this partition.
 */
export function projectWorkspaceSubmission(
  state: DraftWorkspaceState,
  pool: readonly DraftCardInstance[],
): DraftWorkspacePartition & { mainCopySelection: (string | null)[] } {
  const mainDeck: string[] = [];
  const mainCopySelection: (string | null)[] = [];
  const sideboard: string[] = [];
  for (const card of pool) {
    const zone = state.placements[card.instance_id]?.zone;
    if (zone === "deck") {
      mainDeck.push(card.name);
      mainCopySelection.push(card.instance_id);
    }
    if (zone === "sideboard") sideboard.push(card.name);
  }
  for (const basic of state.virtualBasics) {
    if (state.placements[basic.instanceId]?.zone === "deck") {
      mainDeck.push(basic.name);
      mainCopySelection.push(null);
    }
  }
  return { mainDeck, mainCopySelection, sideboard };
}

/**
 * How a submission registers its deck: by exact drafted copy, or by card name
 * alone (a P2P names-only route: Bo3, a Commander pod, a NamesOnly host).
 */
export type DeckRegistrationRoute = "exact-copies" | "names";

/**
 * CR 100.4b for a deck registered by name: every drafted copy that no
 * main-deck name of the same card accounts for is the sideboard. A name alone
 * cannot say which copy it is, so a main-deck name accounts for a drafted copy
 * of that card first -- an added basic beside a drafted twin registers as the
 * drafted one. The single authority: the P2P host registers exactly this
 * (`sideboardFromPool`), and every names-only export, saved deck and Bo3
 * sideboarding seed reads it.
 */
export function namesOnlySideboard(poolNames: readonly string[], mainDeck: readonly string[]): string[] {
  const counts = new Map<string, number>();
  for (const name of poolNames) counts.set(name, (counts.get(name) ?? 0) + 1);
  for (const name of mainDeck) {
    const count = counts.get(name);
    if (count === undefined) continue;
    if (count <= 1) counts.delete(name);
    else counts.set(name, count - 1);
  }
  return [...counts.entries()].flatMap(([name, count]) => Array<string>(count).fill(name));
}

/** The deck a submission on `route` registers: its main deck and the sideboard its registration binds. */
export function projectWorkspaceRegistration(
  state: DraftWorkspaceState,
  pool: readonly DraftCardInstance[],
  route: DeckRegistrationRoute,
): DraftWorkspacePartition {
  const { mainDeck, sideboard } = projectWorkspaceSubmission(state, pool);
  return route === "names"
    ? { mainDeck, sideboard: namesOnlySideboard(pool.map((card) => card.name), mainDeck) }
    : { mainDeck, sideboard };
}

/**
 * The workspace a submission on `route` registered, arranged as its
 * registration reads it: without the additions staged in the Pool (never
 * registered, CR 100.4b), and on the names route with each added Deck copy
 * that has a drafted twin in the Pool exchanged for that twin -- the copy the
 * registration's name accounts for (`namesOnlySideboard`). A Bo3 match's
 * sideboarding starts from it, so its zones match the registered deck.
 */
export function registeredWorkspace(
  state: DraftWorkspaceState,
  pool: readonly DraftCardInstance[],
  route: DeckRegistrationRoute,
): DraftWorkspaceState {
  const staged = state.virtualBasics.filter(({ instanceId }) => state.placements[instanceId]?.zone === "sideboard");
  let next = staged.reduce((current, { instanceId }) => removeVirtualBasic(current, instanceId), state);
  if (route === "exact-copies") return next;
  const claimed = new Set<string>();
  for (const added of next.virtualBasics.filter(({ instanceId }) => next.placements[instanceId]?.zone === "deck")) {
    const twin = pool.find((card) => card.name === added.name
      && next.placements[card.instance_id]?.zone === "sideboard" && !claimed.has(card.instance_id));
    if (twin === undefined) continue;
    claimed.add(twin.instance_id);
    const seat = next.placements[added.instanceId]!;
    next = removeVirtualBasic(next, added.instanceId);
    next = { ...next, placements: { ...next.placements, [twin.instance_id]: seat } };
  }
  return next;
}

export function countProjectedNames(names: readonly string[]): DeckCardCount[] {
  const counts = new Map<string, number>();
  for (const name of names) counts.set(name, (counts.get(name) ?? 0) + 1);
  return [...counts].map(([name, count]) => ({ name, count }));
}

export function projectWorkspaceMainDeck(
  state: DraftWorkspaceState,
  pool: readonly DraftCardInstance[],
): string[] {
  return pool
    .filter((card) => state.placements[card.instance_id]?.zone === "deck")
    .map((card) => card.name);
}

export function projectWorkspaceLandCounts(
  state: DraftWorkspaceState,
): Record<string, number> {
  const counts: Record<string, number> = {};
  for (const basic of state.virtualBasics) {
    if (state.placements[basic.instanceId]?.zone === "deck") {
      counts[basic.name] = (counts[basic.name] ?? 0) + 1;
    }
  }
  return counts;
}