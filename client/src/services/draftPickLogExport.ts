import type { DraftCardInstance, SeatDraftLogView } from "../adapter/draft-adapter";

/**
 * One seat's draft log as Magic Online writes one, the text draft-review tools
 * read: each booster's cards by name, with an arrow at each card taken. Its
 * markers are a file format, so they are not translated.
 *
 * Every pick block — including the final one — ends with a trailing blank line
 * (`\n\n` after the last card) so readers like Drafty that match each pick
 * through its terminating blank line import the final pick too.
 */
export function formatDraftPickLog(
  seat: SeatDraftLogView,
  cards: Record<string, DraftCardInstance>,
): string {
  const card = (id: string) => (Object.hasOwn(cards, id) ? cards[id] : undefined);
  const lines: string[] = [];
  for (const pack of seat.packs) {
    lines.push(`------ ${card(pack.picks[0]?.pack_cards[0]?.instance_id ?? "")?.set_code ?? ""} ------`, "");
    for (const pick of pack.picks) {
      lines.push(`Pack ${pick.pack_number + 1} pick ${pick.pick_number + 1}:`);
      for (const { instance_id, picked } of pick.pack_cards) {
        lines.push(`${picked ? "-->" : "   "} ${card(instance_id)?.name ?? instance_id}`);
      }
      lines.push("");
    }
  }
  return lines.length > 0 ? `${lines.join("\n")}\n` : "";
}
