import type {
  GameLogEntry,
  LogBoundary,
  LogCategory,
  LogImportance,
  LogPresentation,
  LogTone,
  TokenImageRef,
} from "../adapter/types";

export type LogView = "timeline" | "details" | "diagnostics";

export interface LogDivider {
  seq: number;
  gameNumber?: GameLogEntry["game_number"];
  turn: number;
  phase: GameLogEntry["phase"];
  boundary: Exclude<LogBoundary, "None">;
  /** Engine-authored TurnStarted segments, retained when a later phase boundary coalesces. */
  turnSegments: GameLogEntry["segments"] | null;
}

export type LogTimelineRow =
  | { type: "entry"; entry: GameLogEntry }
  | { type: "divider"; divider: LogDivider };

export function timelineRowSeq(row: LogTimelineRow): number {
  return row.type === "entry" ? row.entry.seq : row.divider.seq;
}

const LEGACY_PRESENTATION: LogPresentation = {
  importance: "Detail",
  tone: "Neutral",
  boundary: "None",
  visibility: "Public",
};

/** The only compatibility seam for persisted pre-presentation entries. */
export function logPresentation(entry: GameLogEntry): LogPresentation {
  return entry.presentation ?? LEGACY_PRESENTATION;
}

function matchesView(importance: LogImportance, view: LogView): boolean {
  switch (view) {
    case "timeline":
      return importance === "Essential" || importance === "Context";
    case "details":
      return importance !== "Diagnostic";
    case "diagnostics":
      return true;
  }
}

/** Filters engine-authored presentation metadata; no category/text heuristic is used. */
export function filterLogByView(
  entries: GameLogEntry[],
  view: LogView,
  categories: Set<LogCategory> | null = null,
  showHiddenInformation = false,
): GameLogEntry[] {
  return entries.filter((entry) => {
    if (
      logPresentation(entry).visibility === "HiddenInformation"
      && (view !== "diagnostics" || !showHiddenInformation)
    ) {
      return false;
    }
    const explicitCategory = categories?.has(entry.category) ?? false;
    const presentation = logPresentation(entry);
    // A category drill-down still needs engine-authored turn/phase context.
    // Keep boundaries structurally; timelineRows decides whether a retained
    // boundary has adjacent content worth rendering.
    if (categories && !explicitCategory && presentation.boundary !== "None") return true;
    if (categories && !explicitCategory) return false;
    if (entry.category === "Debug") return view === "diagnostics" || explicitCategory;
    if (explicitCategory) return true;
    if (!entry.presentation) return view !== "timeline";
    return matchesView(presentation.importance, view);
  });
}

function sameTokenImage(a?: TokenImageRef, b?: TokenImageRef): boolean {
  return a === b || (
    a?.preset_id === b?.preset_id
    && a?.scryfall_id === b?.scryfall_id
    && (a?.scryfall_oracle_id ?? null) === (b?.scryfall_oracle_id ?? null)
    && (a?.face_name ?? null) === (b?.face_name ?? null)
  );
}

function sameSentence(a: GameLogEntry, b: GameLogEntry): boolean {
  if (
    a.game_number !== b.game_number || a.turn !== b.turn || a.phase !== b.phase || a.category !== b.category
    || a.segments.length !== b.segments.length
    || !sameTokenImage(a.token_image_ref, b.token_image_ref)
  ) {
    return false;
  }
  const first = logPresentation(a);
  const second = logPresentation(b);
  return first.boundary === "None" && second.boundary === "None"
    && first.importance === second.importance && first.tone === second.tone && first.visibility === second.visibility
    && a.segments.every((segment, index) => JSON.stringify(segment) === JSON.stringify(b.segments[index]));
}

/**
 * Which run of identical rows each row belongs to, by the run's first `seq`.
 * Rows join only when every word, number, player and object matches, so give it
 * the whole Timeline: a search or filter must not bring strangers together.
 */
export function logRuns(entries: GameLogEntry[]): Map<number, number> {
  const runs = new Map<number, number>();
  let head: GameLogEntry | undefined;
  for (const entry of entries) {
    if (!head || !sameSentence(head, entry)) head = entry;
    runs.set(entry.seq, head.seq);
  }
  return runs;
}

export type LogShownRow =
  | { type: "divider"; divider: LogDivider }
  /** `entry` is the newest of the joined rows; `key` is the first shown seq of this run. */
  | { type: "entry"; key: number; entry: GameLogEntry; count: number };

export function joinRows(rows: LogTimelineRow[], runs: ReadonlyMap<number, number> | null): LogShownRow[] {
  const shown: LogShownRow[] = [];
  let openRun: number | null = null;
  for (const row of rows) {
    if (row.type === "divider") {
      shown.push(row);
      openRun = null;
      continue;
    }
    const run = runs?.get(row.entry.seq) ?? row.entry.seq;
    const last = shown[shown.length - 1];
    if (last?.type === "entry" && openRun === run) {
      last.entry = row.entry;
      last.count += 1;
    } else {
      // A category filter can bring a Detail row between two members of one
      // run, so the run's head seq would collide for both shown halves.
      shown.push({ type: "entry", key: row.entry.seq, entry: row.entry, count: 1 });
      openRun = run;
    }
  }
  return shown;
}

/**
 * Replaces retained boundary entries with a divider before the next retained
 * content row. A pending turn and phase coalesce into one divider. Explicit
 * category drill-downs may retain a standalone nonzero-turn boundary.
 */
export function timelineRows(
  entries: GameLogEntry[],
  retainStandaloneBoundary = false,
): LogTimelineRow[] {
  const rows: LogTimelineRow[] = [];
  let pending: LogDivider | null = null;

  for (const entry of entries) {
    const presentation = logPresentation(entry);
    if (presentation.boundary !== "None") {
      if (retainStandaloneBoundary && pending !== null && pending.turn !== 0) {
        rows.push({ type: "divider", divider: pending });
      }
      // TypeScript loses the carried loop value's union type at this assignment
      // site, although a prior boundary can leave a divider pending.
      const previousPending = pending as LogDivider | null;
      pending = {
        seq: entry.seq,
        gameNumber: entry.game_number,
        turn: entry.turn,
        phase: entry.phase,
        boundary: presentation.boundary,
        turnSegments: presentation.boundary === "Turn"
          ? entry.segments
          : previousPending?.turn === entry.turn && previousPending.gameNumber === entry.game_number
            ? previousPending.turnSegments
            : null,
      };
      continue;
    }
    if (pending && (pending.turn === 0 || pending.gameNumber !== entry.game_number)) {
      pending = null;
    } else if (pending) {
      rows.push({ type: "divider", divider: pending });
      pending = null;
    }
    rows.push({ type: "entry", entry });
  }
  if (retainStandaloneBoundary && pending !== null && pending.turn !== 0) {
    rows.push({ type: "divider", divider: pending });
  }
  return rows;
}

/** The player an engine-authored turn entry names, for the turn's heading. */
export function turnPlayer(segments: GameLogEntry["segments"]) {
  const player = segments.find((segment) => segment.type === "PlayerName");
  return player?.type === "PlayerName" ? player.value : null;
}

export function toneClass(tone: LogTone): string {
  switch (tone) {
    case "Positive":
      return "border-l-emerald-400 bg-emerald-950/25";
    case "Negative":
      return "border-l-red-400 bg-red-950/25";
    case "Informational":
      return "border-l-cyan-400 bg-cyan-950/25";
    case "Diagnostic":
      return "border-l-fuchsia-400 bg-fuchsia-950/25";
    case "Neutral":
      return "border-l-gray-600 bg-gray-800/25";
  }
}

export function importanceClass(importance: LogImportance): string {
  switch (importance) {
    case "Essential":
      return "text-gray-100";
    case "Context":
      return "text-gray-200";
    case "Detail":
      return "text-gray-300";
    case "Diagnostic":
      return "text-gray-400";
  }
}
