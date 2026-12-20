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

function adapterOverRealHost() {
  const host = new P2PDraftHost(
    { id: "local-draft-host", destroy: vi.fn() } as never, () => () => {},
    { type: "Set", data: { set_pool_json: "{}" } },
    "Premier", 4, "Host", "Swiss", "Casual",
  );
  const adapter = new DraftPodHostAdapter();
  const internals = adapter as unknown as { host: P2PDraftHost | null; hostResult: { destroy: () => void } | null };
  const destroy = vi.fn();
  internals.host = host;
  internals.hostResult = { destroy } as never;
  const send = vi.fn(async () => {});
  const close = vi.fn();
  (host as unknown as { guestSessions: Map<number, unknown> }).guestSessions.set(1, { send, close });
  const terminate = vi.spyOn(host, "terminateDraft");
  const cleanup = vi.spyOn(host as unknown as { cleanupServerBackup: () => Promise<void> }, "cleanupServerBackup");
  return { host, adapter, destroy, send, close, terminate, cleanup };
}

const lostAuthority: ReadonlyArray<readonly [string, (host: P2PDraftHost) => void]> = [
  ["its installation blocked", (host) => host.blockInstallation()],
  ["its installation retired", (host) => host.retireInstallation()],
  ["a write that found its storage authority lost", (host) => {
    const found = Object.assign(new Error("record lost"), { name: "DraftHostRecordConflictError" });
    (host as unknown as { blockOnOwnerWriteFailure: (error: unknown) => boolean }).blockOnOwnerWriteFailure(found);
  }],
];

it.each(lostAuthority)("disposes a host with %s without ending its draft, and disposes again", async (_state, lose) => {
  const { host, adapter, destroy, send, close, terminate, cleanup } = adapterOverRealHost();
  lose(host);
  await expect(adapter.dispose()).resolves.toBeUndefined();
  expect(terminate).not.toHaveBeenCalled();
  expect(cleanup).not.toHaveBeenCalled();
  expect(send).not.toHaveBeenCalled();
  expect(close).toHaveBeenCalledTimes(1);
  expect(destroy).toHaveBeenCalledTimes(1);
  await expect(adapter.dispose()).resolves.toBeUndefined();
  expect(terminate).not.toHaveBeenCalled();
  expect(adapter.isInstallationBlocked).toBe(true);
});

it("still ends the draft when a host that is not blocked is disposed without preserving its session", async () => {
  const { adapter, send, terminate } = adapterOverRealHost();
  expect(adapter.isInstallationBlocked).toBeFalsy();
  await adapter.dispose();
  expect(terminate).toHaveBeenCalledTimes(1);
  expect(send.mock.calls.map((call) => (call as unknown as [{ type: string }])[0].type)).toContain("draft_host_left");
  expect(adapter.isInstallationBlocked).toBeFalsy();
});
