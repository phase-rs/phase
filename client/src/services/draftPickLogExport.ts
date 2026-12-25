import type { DraftPickLogEntry } from "../adapter/draft-adapter";

/**
 * A pick log as Magic Online writes one, the text draft-review tools read:
 * each booster's cards by name, with an arrow at each card taken. Its markers
 * are a file format, so they are not translated.
 */
export function formatDraftPickLog(log: readonly DraftPickLogEntry[]): string {
  const lines: string[] = [];
  let pack: number | null = null;
  for (const entry of log) {
    if (entry.pack_number !== pack) {
      pack = entry.pack_number;
      lines.push(`------ ${entry.offered[0]?.set_code ?? ""} ------`, "");
    }
    lines.push(`Pack ${entry.pack_number + 1} pick ${entry.pick_number + 1}:`);
    for (const card of entry.offered) {
      lines.push(`${entry.picked_card_instance_ids.includes(card.instance_id) ? "-->" : "   "} ${card.name}`);
    }
    lines.push("");
  }
  return lines.join("\n");
}
