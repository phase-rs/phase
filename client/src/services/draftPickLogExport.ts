import type { DraftPickLogEntry } from "../adapter/draft-adapter";

/**
 * A pick log as Magic Online writes one, the text draft-review tools read:
 * each booster's cards by name, with an arrow at each card taken. Its markers
 * are a file format, so they are not translated.
 *
 * Every pick block — including the final one — ends with a trailing blank line
 * (`\n\n` after the last card) so readers like Drafty that match each pick
 * through its terminating blank line import the final pick too.
 */
export function formatDraftPickLog(log: readonly DraftPickLogEntry[]): string {
  const lines: string[] = [];
  let pack: number | null = null;
  for (const entry of log) {
    if (entry.pack_number !== pack) {
      pack = entry.pack_number;
      lines.push(`------ ${entry.offered[0]?.card.set_code ?? ""} ------`, "");
    }
    lines.push(`Pack ${entry.pack_number + 1} pick ${entry.pick_number + 1}:`);
    for (const item of entry.offered) {
      lines.push(`${item.selection === "picked" ? "-->" : "   "} ${item.card.name}`);
    }
    lines.push("");
  }
  return lines.length > 0 ? `${lines.join("\n")}\n` : "";
}
