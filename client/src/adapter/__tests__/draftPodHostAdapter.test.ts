import { expect, it, vi } from "vitest";
import { DraftPodHostAdapter } from "../draftPodHostAdapter";
import { DraftEngineOperationLease, type DraftPlayerView } from "../draft-adapter";
import { P2PDraftHost, type DraftHostEvent } from "../p2p-draft-host";

it("forwards seat zero's exact intent and relays the accepted owner projection", async () => {
  const host = new P2PDraftHost(
    { id: "local-draft-host" } as never, () => () => {},
    { type: "Set", data: { set_pool_json: "{}" } },
    "Premier", 4, "Host", "Swiss", "Casual",
  );
  const runtime = host as unknown as { draftStarted: boolean; adapter: unknown };
  runtime.draftStarted = true;
  const view = {
    status: "RoundComplete", deck_submission_open: true, match_config: { match_type: "Bo1" },
    seats: [{ has_submitted_deck: false, is_bot: false }],
  } as DraftPlayerView;
  const submitDeckForSeat = vi.fn(async (
    _seat: number, mainDeck: string[], commanders: string[], companion?: string, copySelection?: string[],
  ) => ({
    ...view,
    accepted_deck: { mainDeck, commanders, companion: companion ?? null, printings: [], copySelection },
  }));
  runtime.adapter = { submitDeckForSeat, getViewForSeat: async () => view };
  const adapter = new DraftPodHostAdapter();
  const wrapper = adapter as unknown as { host: P2PDraftHost; handleHostEvent(event: DraftHostEvent): void };
  wrapper.host = host;
  host.onEvent((event) => wrapper.handleHostEvent(event));
  const listener = vi.fn();
  adapter.onEvent(listener);
  await adapter.submitDeck(["Typhoid Rats"], [], undefined, { copySelection: ["isd-nonfoil"] });
  await adapter.submitDeck(["Typhoid Rats"], [], undefined, { copySelection: ["isd-foil"] });
  expect(submitDeckForSeat).toHaveBeenNthCalledWith(2, 0, ["Typhoid Rats"], [], undefined, ["isd-foil"], []);
  expect(listener).toHaveBeenCalledWith({
    type: "deckOwnerAccepted", view,
    acceptedDeckOwner: {
      seat: 0, revision: 2, submissionId: expect.any(String),
      mainDeck: ["Typhoid Rats"], commanders: [], companion: null,
      printings: [], copySelection: ["isd-foil"],
    },
  });
  submitDeckForSeat.mockResolvedValueOnce({
    ...view,
    accepted_deck: { mainDeck: ["Typhoid Rats"], commanders: [], companion: null, printings: [], copySelection: undefined },
  });
  listener.mockClear();
  await expect(adapter.submitDeck(["Typhoid Rats"], [], undefined, {
    copySelection: ["isd-third-copy"],
  })).rejects.toThrow("did not return the accepted exact deck");
  expect(listener).not.toHaveBeenCalled();
});

it("sends ordered slots and owner art through the WASM operation lease", () => {
  const submit_deck_for_seat = vi.fn();
  const lease = new DraftEngineOperationLease({ submit_deck_for_seat } as never);
  const deck = ["Typhoid Rats", "Forest"];
  const copies = ["isd-foil", null];
  const printings = [{
    section: "main_deck" as const, name: "Forest", count: 1,
    printing: { set_code: "M21", collector_number: "272" },
  }];
  lease.submitDeckForSeat(2, deck, [], undefined, copies, printings);
  expect(submit_deck_for_seat).toHaveBeenCalledExactlyOnceWith(
    2, JSON.stringify(deck), "[]", undefined, JSON.stringify(copies), JSON.stringify(printings),
  );
});
