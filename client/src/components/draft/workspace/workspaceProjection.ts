import type { DraftCardInstance } from "../../../adapter/draft-adapter";
import type { DeckCardCount } from "../../../adapter/types";
import type {
  DraftCardPlacement,
  DraftWorkspaceState,
  DraftWorkspaceVirtualBasic,
} from "./types";

function nextDefaultOrder(placements: Readonly<Record<string, DraftCardPlacement>>, row: number, column: number): number {
  let maximum = -1;
  for (const placement of Object.values(placements)) {
    if (
      placement.zone === "deck"
      && placement.row === row
      && placement.column === column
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
  { row, column }: Pick<DraftCardPlacement, "row" | "column"> = { row: 0, column: 0 },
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
        row,
        column,
        order: nextDefaultOrder(state.placements, row, column),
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
 * `projectWorkspaceRegistration` to obtain the engine-resolved main deck and
 * sideboard.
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
 * A submission's main deck as the workspace places it: each Deck card's name
 * and, for a drafted copy, the exact copy (`null` for an addition). The deck
 * this registers -- and so its sideboard -- is the engine's to resolve
 * (`resolveWorkspaceRegistration`).
 */
export function projectWorkspaceSubmission(
  state: DraftWorkspaceState,
  pool: readonly DraftCardInstance[],
): { mainDeck: string[]; mainCopySelection: (string | null)[] } {
  const mainDeck: string[] = [];
  const mainCopySelection: (string | null)[] = [];
  for (const card of pool) {
    if (state.placements[card.instance_id]?.zone === "deck") {
      mainDeck.push(card.name);
      mainCopySelection.push(card.instance_id);
    }
  }
  for (const basic of state.virtualBasics) {
    if (state.placements[basic.instanceId]?.zone === "deck") {
      mainDeck.push(basic.name);
      mainCopySelection.push(null);
    }
  }
  return { mainDeck, mainCopySelection };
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