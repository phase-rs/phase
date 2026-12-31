import type { GameLogEntry } from "../adapter/types";
import { exportLogEntriesJson } from "../viewmodel/logSearch";
import { downloadBlob, type DownloadResult } from "./fileDownload";

/** Download the log selection supplied by the caller. */
export function downloadGameLog(entries: GameLogEntry[]): Promise<DownloadResult> {
  const blob = new Blob([exportLogEntriesJson(entries)], { type: "application/json" });
  return downloadBlob(`phase-log-${Date.now()}.json`, blob, [
    { description: "Phase game log", accept: { "application/json": [".json"] } },
  ]);
}
