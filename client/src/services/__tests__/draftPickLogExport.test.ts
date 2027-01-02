import { describe, expect, it } from "vitest";

import type { DraftCardInstance, DraftLogPickView, SeatDraftLogView } from "../../adapter/draft-adapter";
import { formatDraftPickLog } from "../draftPickLogExport";

function card(instanceId: string, name: string, set_code = "ISD"): DraftCardInstance {
  return {
    instance_id: instanceId, name, set_code, collector_number: "1", rarity: "common",
    colors: [], cmc: 1, type_line: "",
  };
}

function pick(packNumber: number, pickNumber: number, offered: [string, boolean][]): DraftLogPickView {
  return {
    pack_number: packNumber,
    pick_number: pickNumber,
    pack_cards: offered.map(([instance_id, picked]) => ({ instance_id, picked })),
    picked_instance_ids: offered.filter(([, picked]) => picked).map(([id]) => id),
  };
}

const cards = Object.fromEntries([
  card("a", "Alpha"), card("b", "Beta"), card("g1", "Gamma"), card("g2", "Gamma"), card("d", "Delta", "DKA"),
].map((entry) => [entry.instance_id, entry]));

const seat: SeatDraftLogView = {
  seat_index: 0,
  packs: [
    { pack_number: 0, picks: [pick(0, 0, [["a", false], ["b", true]]), pick(0, 1, [["g1", true], ["g2", false]])] },
    { pack_number: 1, picks: [pick(1, 0, [["d", true]])] },
  ],
};

describe("formatDraftPickLog", () => {
  it("marks each copy taken and terminates every pick block, the final one included", () => {
    expect(formatDraftPickLog(seat, cards).split("\n")).toEqual([
      "------ ISD ------", "",
      "Pack 1 pick 1:", "    Alpha", "--> Beta", "",
      "Pack 1 pick 2:", "--> Gamma", "    Gamma", "",
      "------ DKA ------", "",
      "Pack 2 pick 1:", "--> Delta", "", "",
    ]);
  });

  it("matches a Magic Online pick reader on every pick", () => {
    // Drafty's MTGO reader matches each pick block through its terminating blank line.
    const mtgoPickPattern = /^Pack (\d+) pick (\d+):\n((?:(?:--> | {4})[^\n]+\n)+)\n/gm;
    expect([...formatDraftPickLog(seat, cards).matchAll(mtgoPickPattern)]).toHaveLength(3);
  });

  it("writes nothing for a seat with no picks", () => {
    expect(formatDraftPickLog({ seat_index: 0, packs: [] }, {})).toBe("");
  });
});
