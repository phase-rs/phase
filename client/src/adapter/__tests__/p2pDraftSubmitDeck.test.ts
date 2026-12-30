import "fake-indexeddb/auto";
import { describe, expect, it, onTestFinished, vi } from "vitest";
import { P2PDraftGuest } from "../p2p-draft-guest";
import * as persistence from "../../services/draftPersistence";

import { P2PDraftHost } from "../p2p-draft-host";
import { draftLobbyMetadataFixture } from "./draftProcedureFixture";
import type { DraftPlayerView, PairingView } from "../draft-adapter";
import type { DraftMatchLaunch, DraftP2PMessage } from "../../network/draftProtocol";
// draft-core's workspace operations cannot load under vitest; contract-faithful
// fakes stand in for them (and for the preparation that loads them).
vi.mock("../draft-adapter", async (importOriginal) => ({
  ...await importOriginal<typeof import("../draft-adapter")>(),
  ...(await import("../../test/helpers/draftWorkspaceEngineFake")).draftWorkspaceEngineFakeExports,
}));

/**
 * U17 — the commander designation's submission channel at the P2P host seam.
 *
 * CR 903.3: "Each deck has a legendary card designated as its commander." This
 * suite asserts the host carries that designation from the wire to the adapter;
 * CR 903.1 scopes the designation to the Commander variant, which is why the
 * empty-designation row is a legal payload and not a hostile one.
 *
 * Every test drives the REAL host seam (`handleGuestMessage` / `submitHostDeck`
 * / the private `handleDeckSubmission` funnel) against a stubbed adapter,
 * rather than asserting a message shape.
 *
 * WHAT THIS HARNESS DOES NOT RUN: `handleGuestMessage` is invoked directly with
 * a plain object literal. `validateDraftMessage` runs UPSTREAM of it, in
 * `decodeDraftWireMessage` -> `draftPeerSession.ts`'s `conn.on("data")`, and
 * this harness constructs no peer session. So no row here may name
 * `validateSubmitDeck`, its bound or its floor as the branch it reaches —
 * every validator claim belongs to `draftProtocol.test.ts`, which is the only
 * suite in `client/src` that runs the validator at all.
 *
 * Modelled on `p2pDraftPick.test.ts`, including its `REVERT-PROBE:`
 * convention: every test names the exact line whose reversion it catches.
 */

function newHost(kind: "CommanderDraft" | "Premier" | "Traditional" = "CommanderDraft", persistenceId?: string) {
  return new P2PDraftHost(
    { id: "host" } as never,
    () => () => {},
    persistenceId
      ? { type: "Set", data: { set_pool_json: "{}" } }
      : { type: "Set", data: { pools: [{ code: "TST" }], sequence: ["TST"] } } as never,
    kind,
    4,
    "Host",
    "Swiss",
    "Competitive",
    undefined, persistenceId, persistenceId ? "ABCDE" : undefined,
  );
}

type PrivateHost = {
  draftStarted: boolean;
  paused: boolean;
  guestSessions: Map<number, { send: ReturnType<typeof vi.fn>; close?: ReturnType<typeof vi.fn> }>;
  adapter: Record<string, ReturnType<typeof vi.fn>>;
  handleGuestMessage: (seat: number, message: unknown, session?: { send: ReturnType<typeof vi.fn> }) => Promise<void>;
  handleReconnect: (session: unknown, token: string) => Promise<void>;
  disconnectedSeats: Map<number, { deadlineAt: number; timer: null }>;
  seatTokens: Map<number, string>;
  acceptedDeckOwners: Map<number, import("../../network/draftProtocol").AcceptedDraftDeckOwner>;
  deckSubmissionReceipts: Map<string, { seat: number; payloadFingerprint: string }>;
  backupEndpoint: string | null;
  draftCode: string;
  uploadBackupSnapshot: (snapshot: persistence.PersistedDraftHostSession) => Promise<void>;
  dispatchMatchLaunch: (pairing: PairingView, view: DraftPlayerView) => Promise<void>;
  persistSessionStrict: () => Promise<void>;
  broadcastViews: () => Promise<void>;
  matchLaunches: Map<string, Map<number, DraftMatchLaunch>>;
};

function asPrivate(host: P2PDraftHost): PrivateHost {
  return host as unknown as PrivateHost;
}

/**
 * The two adapter methods `handleDeckSubmission` reaches.
 *
 * `getViewForSeat` is NOT optional here: the funnel awaits it AFTER the send,
 * inside the same `try`, so a stub missing it throws, the `catch` sends
 * `draft_error` and rethrows — which is exactly what the rejection row asserts,
 * reached for the wrong reason.
 *
 * Its `seats` array must hold at least one seat that is neither
 * `has_submitted_deck` nor `is_bot`: `seats.every(...)` on an EMPTY array is
 * `true`, which enters `allDecksSubmitted` -> `generatePairings()`, absent from
 * this stub.
 */
function stubAdapter(overrides: Record<string, unknown> = {}) {
  return {
    draftLobbyMetadata: vi.fn(async () => draftLobbyMetadataFixture({ pick_clock: "Untimed" })),
    submitDeckForSeat: vi.fn(async () => ({ status: "Deckbuilding", seat_view: "submitting" })),
    getViewForSeat: vi.fn(async () => ({
      status: "Deckbuilding",
      seats: [{ has_submitted_deck: false, is_bot: false }],
    })),
    ...overrides,
  } as unknown as Record<string, ReturnType<typeof vi.fn>>;
}

/** Seed a guest session for `seat` — without it, every send is a silent no-op. */
function seatGuestSession(privateHost: PrivateHost, seat: number) {
  const send = vi.fn();
  privateHost.guestSessions.set(seat, { send, close: vi.fn() });
  return send;
}

describe("P2P deck-submission channel", () => {
  /**
   * Adjacent host-side reach for Set bot launch. The adapter is stubbed here:
   * draft-wasm's no-database proposal is tested in its Rust entry-point test.
   */
  it("launches a submitted Set Premier deck against a full bot proposal", async () => {
    const host = newHost("Premier");
    const privateHost = asPrivate(host);
    privateHost.draftStarted = true;
    privateHost.paused = false;
    privateHost.persistSessionStrict = vi.fn(async () => {});
    const humanDeck = Array<string>(40).fill("Forest");
    const getBotDeck = vi.fn(async () => ({
      main_deck: ["Alpha", "Beta", "Gamma", "Delta"],
      main_copy_ids: ["a", "b", "c", "d"],
      lands: { Plains: 36 },
      commander: [],
    }));
    privateHost.adapter = stubAdapter({
      exportSession: vi.fn(async () => JSON.stringify({
        pools: [[], []],
        submitted_decks: { 0: {
          seat: 0, main_deck: humanDeck, commanders: [],
          printings: [{
            section: "main_deck", name: "Forest", count: 1,
            printing: { set_code: "m21", collector_number: "272", finish: { foil: "future-treatment" } },
          }],
        } },
      })),
      getBotDeck,
      prepareBotDeck: vi.fn(async () => ({
        main_slots: [
          ...["Alpha", "Beta", "Gamma", "Delta"].map((name) => ({ name, instance_id: name.toLowerCase()[0] })),
          ...Array<null>(36).fill(null),
        ],
        sideboard: [],
      })),
      boosterPackPoolForGame: vi.fn(async () => null),
    });
    const launches: DraftMatchLaunch[] = [];
    host.onEvent((event) => {
      if (event.type === "matchStart") launches.push(event.launch);
    });

    await host.submitHostDeck(humanDeck, []);
    expect(privateHost.adapter.submitDeckForSeat).toHaveBeenCalledWith(0, humanDeck, []);
    await privateHost.dispatchMatchLaunch({
      match_id: "set-bot-match", round: 1, seat_a: 0, seat_b: 1,
      name_a: "Host", name_b: "Bot 1",
    } as PairingView, {
      seats: [
        { seat_index: 0, is_bot: false },
        { seat_index: 1, is_bot: true },
      ],
      match_config: { match_type: "Bo1" },
    } as DraftPlayerView);

    expect(getBotDeck).toHaveBeenCalledWith(1);
    expect(launches).toHaveLength(1);
    expect(launches[0]).toMatchObject({
      type: "Bot", matchId: "set-bot-match", localSeat: 0, botSeat: 1,
      deckPayload: {
        player: { main_deck: humanDeck },
        opponent: { main_deck: ["Alpha", "Beta", "Gamma", "Delta", ...Array<string>(36).fill("Plains")] },
        booster_pack_pool: null,
      },
    });
    const launch = launches[0];
    expect(launch.type).toBe("Bot");
    if (launch.type !== "Bot") throw new Error("Expected the bot launch");
    expect(launch.deckPayload.player.printings).toEqual([
      { section: "main_deck", name: "Forest", count: 1, printing: { set_code: "m21", collector_number: "272" } },
    ]);
    expect(launch.deckPayload.opponent.acceptedRegistration?.main_slots.slice(0, 4))
      .toEqual(["Alpha", "Beta", "Gamma", "Delta"].map((name) => ({ kind: "physical", name })));
    expect(privateHost.matchLaunches.get("set-bot-match")?.get(0)).toEqual(launches[0]);
  });

  /**
   * The original Cube multiset is private to the host's device. In a pod of
   * three or more, a pairing that excludes seat 0 elects a guest as its engine
   * authority (`HumanHost`, or the human side of a `Bot` launch); that
   * launch must name no source (its engine then opens ordinary set boosters),
   * never the undealt sentinel or its duplicate count. The same pod's seat-0
   * pairing is the reach-guard: the host's own launch still carries the exact
   * source Booster Tutor opens from.
   *
   * REVERT-PROBE: return `this.adapter.boosterPackPoolForGame()` unconditionally
   * from `boosterPackPoolForMatchAuthority` (the pre-fix behaviour) and the
   * seat-2 launch assertions fail on `booster_pack_pool: null` and on the
   * sentinel scan.
   */
  it.each([false, true])(
    "withholds the Cube source from a participant match authority (bot opponents: %s)",
    async (bot) => {
      const host = newHost("Premier");
      const privateHost = asPrivate(host);
      const source = ["Cube A", "Cube A", "Undealt sentinel"];
      const draftView = {
        seats: [0, 1, 2, 3].map((seat_index) => ({
          seat_index,
          is_bot: bot && (seat_index === 1 || seat_index === 3),
        })),
        match_config: { match_type: "Bo1" },
      } as DraftPlayerView;
      privateHost.adapter = stubAdapter({
        exportSession: vi.fn(async () => JSON.stringify({
          pools: [[], [], [], []], submitted_decks: {
            0: { seat: 0, main_deck: ["Host deck"], commanders: [] },
            1: { seat: 1, main_deck: ["Seat 1 deck"], commanders: [] },
            2: { seat: 2, main_deck: ["Human deck"], commanders: [] },
            3: { seat: 3, main_deck: ["Guest deck"], commanders: [] },
          },
        })),
        getBotDeck: vi.fn(async () => ({ main_deck: ["Bot deck"], lands: {}, commander: [] })),
        boosterPackPoolForGame: vi.fn(async () => source),
      });
      privateHost.persistSessionStrict = vi.fn(async () => {});
      const hostLaunches: DraftMatchLaunch[] = [];
      host.onEvent((event) => {
        if (event.type === "matchStart") hostLaunches.push(event.launch);
      });
      const seatSends = [1, 2, 3].map((seat) => seatGuestSession(privateHost, seat));

      await privateHost.dispatchMatchLaunch({
        match_id: "host-match", round: 1, seat_a: 0, seat_b: 1, name_a: "Host", name_b: "Seat 1",
      } as PairingView, draftView);
      await privateHost.dispatchMatchLaunch({
        match_id: "guest-match", round: 1, seat_a: 2, seat_b: 3, name_a: "Human", name_b: "Other",
      } as PairingView, draftView);

      // Reach-guard: the host's own launch opens from the exact original source.
      expect(hostLaunches).toHaveLength(1);
      expect(hostLaunches[0]).toMatchObject({
        type: bot ? "Bot" : "HumanHost", localSeat: 0,
        deckPayload: { booster_pack_pool: source, player: { main_deck: ["Host deck"] } },
      });

      // The guest authority receives no source, exactly like a set draft.
      expect(seatSends[1]).toHaveBeenCalledWith(expect.objectContaining({
        type: "draft_match_start", launch: expect.objectContaining({
          type: bot ? "Bot" : "HumanHost", localSeat: 2,
          deckPayload: expect.objectContaining({ booster_pack_pool: null,
            player: expect.objectContaining({ main_deck: ["Human deck"] }) }),
        }),
      }));
      // Every guest frame, and the guest match's durable launch record (which
      // is persisted and later echoed as Bo3 intergame launch authority),
      // must be free of every source entry.
      const participantFrames = JSON.stringify(seatSends.map((send) => send.mock.calls));
      const guestRecord = JSON.stringify([...privateHost.matchLaunches.get("guest-match")!.values()]);
      expect(participantFrames).not.toContain('"printings"');
      expect(guestRecord).not.toContain('"printings"');
      for (const entry of source) {
        expect(participantFrames).not.toContain(entry);
        expect(guestRecord).not.toContain(entry);
      }

      // The host-local N-seat Commander payload never leaves this device.
      const commander = await host.podCommanderDeckPayload({ ...draftView, seats: draftView.seats.slice(2) }, 3);
      expect(commander.booster_pack_pool).toEqual(source);
      expect(commander.player.main_deck).toEqual([bot ? "Bot deck" : "Guest deck"]);
      expect(commander.opponent.main_deck).toEqual(["Human deck"]);
    },
  );

  /**
   * V-TS-1. The wire message's designation reaches the adapter, in order.
   *
   * REVERT-PROBE: change `p2p-draft-host.ts`'s `case "draft_submit_deck"` to
   * `handleDeckSubmission(seat, msg.mainDeck)` — dropping the third argument —
   * and this reds.
   */
  it("routes a guest's designation to the adapter, in order", async () => {
    const host = newHost();
    const privateHost = asPrivate(host);
    privateHost.draftStarted = true;
    privateHost.paused = false;
    privateHost.adapter = stubAdapter();
    const send = seatGuestSession(privateHost, 2);

    await privateHost.handleGuestMessage(2, {
      type: "draft_submit_deck",
      submissionId: "submission-1",
      mainDeck: ["Plains", "Island"],
      commanders: ["Kenrith, the Returned King"],
    });

    expect(privateHost.adapter.submitDeckForSeat).toHaveBeenCalledWith(
      2,
      ["Plains", "Island"],
      ["Kenrith, the Returned King"],
    );
    // Paired positive reach-guard: the call RESOLVED and the seat received its
    // durable receipt (`draft_deck_submit_ack`, draft protocol 14).
    // A thrown guard cannot satisfy a not-called negative elsewhere in this
    // suite if this row cannot reach the adapter at all.
    expect(send).toHaveBeenCalledWith(
      expect.objectContaining({ type: "draft_deck_submit_ack", submissionId: "submission-1" }),
    );
  });

  /**
   * V-TS-2. Multi-authority: the funnel has TWO callers, and each must carry
   * its OWN designation. A guest's `draft_submit_deck` arrives on the wire at
   * seat n; the host's `submitHostDeck` never touches the wire and is seat 0.
   *
   * REVERT-PROBE: change `submitHostDeck` to
   * `handleDeckSubmission(0, mainDeck)` and this reds.
   */
  it("carries the host's own designation through submitHostDeck", async () => {
    const host = newHost();
    const privateHost = asPrivate(host);
    privateHost.draftStarted = true;
    privateHost.paused = false;
    privateHost.adapter = stubAdapter();

    const view = await host.submitHostDeck(
      ["Swamp", "Mountain"],
      ["Gyruda, Doom of Depths"],
    );

    expect(privateHost.adapter.submitDeckForSeat).toHaveBeenCalledWith(
      0,
      ["Swamp", "Mountain"],
      ["Gyruda, Doom of Depths"],
    );
    // Reach-guard: seat 0 returns the SUBMITTING seat's own view, not the host
    // view the other branch returns — so the funnel ran to completion.
    expect(view).toMatchObject({ seat_view: "submitting" });
  });

  /**
   * V-TS-3. An empty designation is FORWARDED — neither dropped nor defaulted
   * into a synthesised name.
   *
   * This proves the HOST forwards `[]`. It proves NOTHING about the validator's
   * floor: `validateDraftMessage` does not run in this harness. The floor of 0
   * is `draftProtocol.test.ts`'s zero-entry accept row, and only that row.
   *
   * REVERT-PROBE: the same dropped-argument reversion as V-TS-1 — with two
   * arguments, `toHaveBeenCalledWith(seat, mainDeck, [])` reds.
   */
  it("forwards an empty designation rather than dropping it", async () => {
    const host = newHost("Premier");
    const privateHost = asPrivate(host);
    privateHost.draftStarted = true;
    privateHost.paused = false;
    privateHost.adapter = stubAdapter();
    const send = seatGuestSession(privateHost, 1);

    await privateHost.handleGuestMessage(1, {
      type: "draft_submit_deck",
      submissionId: "submission-1",
      mainDeck: ["Forest"],
      commanders: [],
    });

    expect(privateHost.adapter.submitDeckForSeat).toHaveBeenCalledWith(1, ["Forest"], []);
    expect(send).toHaveBeenCalledWith(
      expect.objectContaining({ type: "draft_deck_submit_ack", submissionId: "submission-1" }),
    );
  });

  /**
   * V-TS-4. Hostile: a submission BEFORE the draft starts is refused and never
   * reaches the adapter. The `!this.draftStarted` guard is unchanged by this
   * phase; the row exists so a new argument threaded through the case body
   * cannot have moved the refusal.
   *
   * The negative is not vacuous: V-TS-1 proves this same harness CAN reach the
   * adapter.
   */
  it("refuses a submission before the draft has started", async () => {
    const host = newHost();
    const privateHost = asPrivate(host);
    privateHost.draftStarted = false;
    privateHost.adapter = stubAdapter();
    const send = seatGuestSession(privateHost, 3);

    await privateHost.handleGuestMessage(3, {
      type: "draft_submit_deck",
      submissionId: "submission-1",
      mainDeck: ["Plains"],
      commanders: ["Kenrith, the Returned King"],
    });

    expect(send).toHaveBeenCalledWith({
      type: "draft_error",
      reason: "Draft not started",
      submissionId: "submission-1",
      submissionDisposition: "Rejected",
    });
    expect(privateHost.adapter.submitDeckForSeat).not.toHaveBeenCalled();
  });

  /**
   * V-TS-5. The loud-refusal surface: an adapter rejection reaches the
   * SUBMITTING guest as `draft_error`, and rethrows.
   *
   * The `reason`-TEXT assertion is the second belt. `handleDeckSubmission`'s
   * `catch` is reachable from `getViewForSeat` as well as from
   * `submitDeckForSeat`, so asserting merely that a `draft_error` was sent
   * would pass for a mis-stubbed fixture. Asserting the rejection's OWN
   * distinctive message is what attributes the error to its cause.
   *
   * REVERT-PROBE: weaken `handleDeckSubmission`'s `try`/`catch` — swallow the
   * error, or stop sending `draft_error` — and this reds. §9 Step 6 forbids it.
   */
  it("returns an adapter rejection to the submitting guest as draft_error", async () => {
    const host = newHost();
    const privateHost = asPrivate(host);
    privateHost.draftStarted = true;
    privateHost.paused = false;
    privateHost.adapter = stubAdapter({
      submitDeckForSeat: vi.fn(async () => {
        throw new Error("card 'Kenrith, the Returned King' is designated as commander 1 time(s) but the deck contains 0 copy(ies)");
      }),
    });
    const send = seatGuestSession(privateHost, 2);

    await expect(
      privateHost.handleGuestMessage(2, {
        type: "draft_submit_deck",
        submissionId: "submission-1",
        mainDeck: ["Plains"],
        commanders: ["Kenrith, the Returned King"],
      }),
    ).rejects.toThrow("is designated as commander");

    expect(send).toHaveBeenCalledWith({
      type: "draft_error",
      reason:
        "card 'Kenrith, the Returned King' is designated as commander 1 time(s) but the deck contains 0 copy(ies)",
      submissionId: "submission-1",
      submissionDisposition: "Rejected",
    });
  });

  /**
   * CR 702.139a/b: the draft engine refuses a companion the starting deck makes
   * ineligible (a backed Gyruda over an odd-mana-value card). The host must
   * then treat the submission as NOT accepted: no durable receipt, no
   * acknowledgement, no progression, and a retry under the same submission id
   * reaches the reducer again rather than replaying a phantom acceptance.
   *
   * REVERT-PROBE: record the receipt or persist before awaiting the adapter and
   * `persistSessionStrict` is called / the retry skips the adapter.
   */
  it("neither acknowledges, persists nor advances a companion the engine refuses", async () => {
    const host = newHost("Premier");
    const privateHost = asPrivate(host);
    privateHost.draftStarted = true;
    privateHost.paused = false;
    privateHost.persistSessionStrict = vi.fn(async () => {});
    privateHost.broadcastViews = vi.fn(async () => {});
    const refusal = "companion 'Gyruda, Doom of Depths' is not a legal companion for this starting deck";
    const submitDeckForSeat = vi.fn(async () => { throw new Error(refusal); });
    privateHost.adapter = stubAdapter({ submitDeckForSeat });
    const send = seatGuestSession(privateHost, 2);
    const events: string[] = [];
    host.onEvent((event) => events.push(event.type));
    const message = {
      type: "draft_submit_deck",
      submissionId: "gyruda-1",
      mainDeck: ["Seat 2 Card 0"],
      commanders: [],
      companion: "Gyruda, Doom of Depths",
    };

    await expect(privateHost.handleGuestMessage(2, message)).rejects.toThrow("not a legal companion");
    expect(send).toHaveBeenCalledWith({
      type: "draft_error", reason: refusal, submissionId: "gyruda-1", submissionDisposition: "Rejected",
    });
    expect(send).not.toHaveBeenCalledWith(expect.objectContaining({ type: "draft_deck_submit_ack" }));
    expect(privateHost.persistSessionStrict).not.toHaveBeenCalled();
    expect(privateHost.broadcastViews).not.toHaveBeenCalled();
    expect(events).not.toContain("deckSubmitted");
    expect(events).not.toContain("allDecksSubmitted");

    // Same id again: the reducer is consulted anew (no receipt was recorded).
    await expect(privateHost.handleGuestMessage(2, message)).rejects.toThrow("not a legal companion");
    expect(submitDeckForSeat).toHaveBeenCalledTimes(2);
    expect(submitDeckForSeat).toHaveBeenCalledWith(2, ["Seat 2 Card 0"], [], "Gyruda, Doom of Depths");
  });

  it("acknowledges and persists a companion the engine accepts", async () => {
    const host = newHost("Premier");
    const privateHost = asPrivate(host);
    privateHost.draftStarted = true;
    privateHost.paused = false;
    privateHost.persistSessionStrict = vi.fn(async () => {});
    privateHost.broadcastViews = vi.fn(async () => {});
    privateHost.adapter = stubAdapter();
    const send = seatGuestSession(privateHost, 2);

    await privateHost.handleGuestMessage(2, {
      type: "draft_submit_deck",
      submissionId: "gyruda-ok",
      mainDeck: ["Seat 2 Card 0"],
      commanders: [],
      companion: "Gyruda, Doom of Depths",
    });

    expect(privateHost.adapter.submitDeckForSeat).toHaveBeenCalledWith(
      2, ["Seat 2 Card 0"], [], "Gyruda, Doom of Depths",
    );
    expect(privateHost.persistSessionStrict).toHaveBeenCalled();
    expect(send).toHaveBeenCalledWith(
      expect.objectContaining({ type: "draft_deck_submit_ack", submissionId: "gyruda-ok" }),
    );
  });

  /**
   * V7. MTR 7.3: a Casual pod may revise a deck between rounds. Every seat has
   * already submitted, so the all-submitted branch of
   * `publishAcceptedDeckSubmission` fires at `RoundComplete`; that revision
   * must republish the pod and never generate the next round's pairings —
   * round advancement stays the host's `AdvanceRound`.
   *
   * REVERT-PROBE: fold `case "RoundComplete":` back into the
   * `generatePairingsInner()` group and `adapter.generatePairings` is called
   * and `pairingsGenerated` is emitted.
   */
  it("republishes a between-rounds revision without generating pairings", async () => {
    const host = newHost("Premier");
    const privateHost = asPrivate(host);
    privateHost.draftStarted = true;
    privateHost.paused = false;
    privateHost.persistSessionStrict = vi.fn(async () => {});
    privateHost.broadcastViews = vi.fn(async () => {});
    const roundCompleteView = {
      status: "RoundComplete",
      current_round: 1,
      pairings: [],
      seats: [0, 1, 2, 3].map(() => ({ has_submitted_deck: true, is_bot: false })),
    };
    privateHost.adapter = stubAdapter({
      submitDeckForSeat: vi.fn(async () => roundCompleteView),
      getViewForSeat: vi.fn(async () => roundCompleteView),
      generatePairings: vi.fn(async () => ({ ...roundCompleteView, status: "MatchInProgress", current_round: 2 })),
    });
    const events: string[] = [];
    host.onEvent((event) => events.push(event.type));
    seatGuestSession(privateHost, 2);

    await privateHost.handleGuestMessage(2, {
      type: "draft_submit_deck",
      submissionId: "revision-1",
      mainDeck: ["Island"],
      commanders: [],
    });

    // Reach guard: the revision reached `publishAcceptedDeckSubmission`.
    expect(events).toContain("deckSubmitted");
    expect(events).toContain("allDecksSubmitted");
    expect(privateHost.broadcastViews).toHaveBeenCalled();
    expect(privateHost.adapter.generatePairings).not.toHaveBeenCalled();
    expect(events).not.toContain("pairingsGenerated");
  });

  /**
   * V7b. A host revert to an earlier composition (A -> B -> A) is a new
   * submission and must reach the reducer. The stubbed adapter decides
   * admission, so the host-side behavior is policy-independent and the
   * helper's `"Competitive"` policy is left as is.
   *
   * REVERT-PROBE: restore `submitHostDeck`'s "any prior seat-0 receipt with a
   * matching fingerprint" lookup and the third submission replays A's receipt:
   * `submitDeckForSeat` is called twice, and `submitted_decks[0]` stays B.
   */
  it("submits a host revert to an earlier deck rather than replaying its receipt", async () => {
    const host = newHost("Premier");
    const privateHost = asPrivate(host);
    privateHost.draftStarted = true;
    privateHost.paused = false;
    privateHost.persistSessionStrict = vi.fn(async () => {});
    privateHost.broadcastViews = vi.fn(async () => {});
    const roundCompleteView = {
      status: "RoundComplete",
      seats: [0, 1, 2, 3].map(() => ({ has_submitted_deck: true, is_bot: false })),
    };
    privateHost.adapter = stubAdapter({
      submitDeckForSeat: vi.fn(async () => roundCompleteView),
      getViewForSeat: vi.fn(async () => roundCompleteView),
    });
    const deckA = Array<string>(40).fill("Plains");
    const deckB = Array<string>(40).fill("Island");

    await host.submitHostDeck(deckA, []);
    await host.submitHostDeck(deckB, []);
    await host.submitHostDeck(deckA, []);

    expect(privateHost.adapter.submitDeckForSeat).toHaveBeenCalledTimes(3);
    expect(privateHost.adapter.submitDeckForSeat).toHaveBeenLastCalledWith(0, deckA, []);
  });

  /**
   * V7b sibling (preservation). An immediate retry of the LATEST accepted
   * submission still replays its receipt and never reaches the reducer twice.
   */
  it("replays the receipt for a retry of the host's latest submission", async () => {
    const host = newHost("Premier");
    const privateHost = asPrivate(host);
    privateHost.draftStarted = true;
    privateHost.paused = false;
    privateHost.persistSessionStrict = vi.fn(async () => {});
    privateHost.broadcastViews = vi.fn(async () => {});
    const roundCompleteView = {
      status: "RoundComplete",
      seats: [0, 1, 2, 3].map(() => ({ has_submitted_deck: true, is_bot: false })),
    };
    privateHost.adapter = stubAdapter({
      submitDeckForSeat: vi.fn(async () => roundCompleteView),
      getViewForSeat: vi.fn(async () => roundCompleteView),
    });
    const deckA = Array<string>(40).fill("Plains");

    await host.submitHostDeck(deckA, []);
    // Reach guard: the first submission carried A to the reducer.
    expect(privateHost.adapter.submitDeckForSeat).toHaveBeenCalledWith(0, deckA, []);
    await host.submitHostDeck(deckA, []);

    expect(privateHost.adapter.submitDeckForSeat).toHaveBeenCalledOnce();
  });
});

it("commits exact intent once and projects the current owner after reconnect and stale replay", async () => {
  const persistenceId = "exact-owner-host";
  const host = newHost("Premier", persistenceId);
  const runtime = asPrivate(host);
  runtime.draftStarted = true;
  runtime.draftCode = "exact-test";
  const old = { send: vi.fn(async () => {}) };
  const replacement = { send: vi.fn(async () => {}), onMessage: vi.fn(), close: vi.fn() };
  runtime.guestSessions.set(2, old);
  runtime.seatTokens.set(2, "owner-token");
  const view = {
    status: "RoundComplete", deck_submission_open: true, pool: [], pairings: [],
    match_config: { match_type: "Bo1" },
    seats: [{ has_submitted_deck: false, is_bot: false }],
  };
  const mainDeck = ["Typhoid Rats", "Forest"];
  const printings = [{
    section: "main_deck", name: "Forest", count: 1,
    printing: { set_code: "M21", collector_number: "272" },
  }];
  let acceptedId = "";
  const exportSession = vi.fn(async () => JSON.stringify({
    status: view.status,
    submitted_decks: { 2: {
      seat: 2, main_deck: mainDeck, printings,
      accepted_copy_partition: { main_slots: [{ instance_id: acceptedId }, null], sideboard: [] },
    } },
  }));
  runtime.adapter = stubAdapter({
    submitDeckForSeat: vi.fn(async (_seat, _main, _commanders, _companion, copies?: string[]) => {
      acceptedId = copies?.[0] ?? "";
      return {
        ...view,
        accepted_deck: {
          mainDeck, commanders: [], companion: null,
          printings: copies ? printings : [],
          copySelection: copies, sideboardCopyIds: copies ? ["retained-sideboard-copy"] : undefined,
        },
      };
    }),
    getViewForSeat: vi.fn(async () => view),
    setSeatConnected: vi.fn(async () => view),
    exportSession,
  });
  const save = vi.spyOn(persistence, "saveDraftHostSession")
    .mockRejectedValueOnce(new Error("disk unavailable"));
  onTestFinished(async () => {
    save.mockRestore();
    await persistence.clearDraftHostSession(persistenceId);
  });
  const first = {
    type: "draft_submit_deck", submissionId: "a", seat: 0, mainDeck, commanders: [],
    copySelection: ["isd-nonfoil", null], printings,
  };
  await expect(runtime.handleGuestMessage(2, first)).rejects.toThrow("disk unavailable");
  expect(old.send).not.toHaveBeenCalledWith(expect.objectContaining({ type: "draft_deck_submit_ack" }));
  old.send.mockImplementationOnce(async () => {}).mockRejectedValueOnce(new Error("ack lost"));
  await runtime.handleGuestMessage(2, first);
  const committed = await persistence.loadDraftHostSession(persistenceId);
  if (committed.type !== "admitted") throw new Error("expected a recoverable host snapshot");
  expect(runtime.adapter.submitDeckForSeat).toHaveBeenCalledTimes(1);
  expect(committed.session.deckSubmissionReceipts).toEqual([expect.objectContaining({ seat: 2, submissionId: "a", acceptedRevision: 1 })]);
  expect(committed.session.acceptedDeckOwners).toMatchObject([{ seat: 2, revision: 1, copySelection: first.copySelection }]);
  await expect(runtime.handleGuestMessage(2, { ...first, copySelection: ["isd-foil", null] })).rejects.toThrow("original payload");
  await expect(runtime.handleGuestMessage(2, { ...first, printings: [{
    ...printings[0], printing: { ...printings[0].printing, collector_number: "273" },
  }] })).rejects.toThrow("original payload");

  const other = { send: vi.fn(async () => {}) };
  runtime.guestSessions.set(3, other);
  await expect(runtime.handleGuestMessage(3, first, other)).rejects.toThrow("original payload");
  runtime.disconnectedSeats.set(2, { deadlineAt: Date.now() + 60_000, timer: null });
  await runtime.handleReconnect(replacement, "owner-token");
  expect(replacement.send).toHaveBeenCalledWith(expect.objectContaining({
    type: "draft_reconnect_ack", acceptedDeckOwner: expect.objectContaining({ revision: 1 }),
  }));
  const second = { ...first, submissionId: "b", copySelection: ["isd-foil", null] };
  await runtime.handleGuestMessage(2, second, replacement);
  await runtime.handleGuestMessage(2, { ...first, submissionId: "old-connection" }, old);
  expect(runtime.deckSubmissionReceipts.size).toBe(2);
  expect(runtime.acceptedDeckOwners.get(2)).toMatchObject({ revision: 2, copySelection: second.copySelection });
  const saved = await persistence.loadDraftHostSession(persistenceId);
  if (saved.type !== "admitted") throw new Error("expected a reloadable exact owner");
  expect(saved.session.acceptedDeckOwners).toMatchObject([{ seat: 2, revision: 2, copySelection: second.copySelection }]);
  expect(other.send).toHaveBeenCalledWith(expect.objectContaining({ type: "draft_lobby_update" }));
  expect(replacement.send).toHaveBeenCalledWith(expect.objectContaining({
    acceptedDeckOwner: expect.objectContaining({ sideboardCopyIds: ["retained-sideboard-copy"] }),
  }));
  expect(other.send.mock.calls.flat()).not.toContainEqual(expect.objectContaining({
    acceptedDeckOwner: expect.objectContaining({ seat: 2 }),
  }));
  await persistence.saveDraftHostSession("invalid-exact-owner", {
    ...saved.session, acceptedDeckOwners: saved.session.acceptedDeckOwners?.map((owner) => ({ ...owner, revision: 0 })),
  });
  onTestFinished(() => persistence.clearDraftHostSession("invalid-exact-owner"));
  expect(await persistence.loadDraftHostSession("invalid-exact-owner")).toMatchObject({ type: "invalid" });
  const fetchBackup = vi.spyOn(globalThis, "fetch").mockResolvedValue(new Response(null, { status: 204 }));
  runtime.backupEndpoint = "https://example.test";
  try {
    await runtime.uploadBackupSnapshot(saved.session);
  } finally {
    runtime.backupEndpoint = null;
  }
  expect(fetchBackup).toHaveBeenCalledOnce();
  const request = JSON.parse(String(fetchBackup.mock.calls[0][1]?.body));
  fetchBackup.mockRestore();
  const backup = JSON.parse(request.snapshot_json);
  expect(backup).not.toHaveProperty("acceptedDeckOwners");
  expect(backup).not.toHaveProperty("deckSubmissionReceipts");
  expect(JSON.parse(backup.draftSessionJson)).toEqual({ status: "RoundComplete" });

  const reloaded = newHost("Premier");
  const reloadedRuntime = asPrivate(reloaded);
  reloadedRuntime.adapter = stubAdapter({
    importSession: vi.fn(async () => view),
    getViewForSeat: vi.fn(async () => view),
  });
  onTestFinished(() => reloaded.dispose());
  await reloaded.restoreFromPersisted(saved.session);
  expect(reloadedRuntime.acceptedDeckOwners.get(2)).toMatchObject({
    revision: 2, copySelection: second.copySelection,
  });

  const restoredSend = seatGuestSession(reloadedRuntime, 2);
  await reloadedRuntime.handleGuestMessage(2, first);
  expect(restoredSend).toHaveBeenCalledWith(expect.objectContaining({
    type: "draft_deck_submit_ack", submissionId: "a", acceptedRevision: 1,
    acceptedDeckOwner: expect.objectContaining({ revision: 2, submissionId: "b" }),
  }));
  expect(reloadedRuntime.adapter.submitDeckForSeat).not.toHaveBeenCalled();
  expect(runtime.adapter.submitDeckForSeat).toHaveBeenCalledTimes(2);

  replacement.send.mockClear();
  replacement.send.mockRejectedValueOnce(new Error("owner update lost"));
  await runtime.handleGuestMessage(2, first, replacement);
  expect(replacement.send).toHaveBeenCalledWith(expect.objectContaining({
    type: "draft_state_update", acceptedDeckOwner: expect.objectContaining({
      revision: 2, copySelection: second.copySelection,
    }),
  }));
  expect(replacement.send).toHaveBeenCalledWith(expect.objectContaining({
    type: "draft_deck_submit_ack", submissionId: "a", acceptedRevision: 1,
    acceptedDeckOwner: expect.objectContaining({ revision: 2, copySelection: second.copySelection }),
  }));
  expect(runtime.adapter.submitDeckForSeat).toHaveBeenCalledTimes(2);

  const { copySelection: _copies, printings: _art, ...legacy } = second;
  await runtime.handleGuestMessage(2, { ...legacy, submissionId: "legacy" }, replacement);
  const latest = runtime.acceptedDeckOwners.get(2);
  expect(latest).toMatchObject({ revision: 3, mainDeck, printings: [] });
  expect(latest).not.toHaveProperty("copySelection");
});

it("persists exact guest intent before sending and replays the same intent after a lost send", async () => {
  const identity = { roomCode: "ABCDE", draftToken: "exact-outbox-token" };
  const hostPeerId = "exact-outbox-host";
  const createGuest = () => new P2PDraftGuest({} as never, hostPeerId, {} as never, {
    kind: "reconnect", ...identity, displayName: "Guest",
  });
  type GuestSession = { send(message: DraftP2PMessage): Promise<void> };
  const runtime = (guest: P2PDraftGuest) => guest as unknown as {
    session: GuestSession;
    seatIndex: number;
    draftCode: string;
    replayDeckSubmission(): Promise<void>;
    handleHostMessage(message: DraftP2PMessage, session: GuestSession): Promise<void>;
  };
  const first = createGuest();
  const writes: DraftP2PMessage[] = [];
  const firstSession: GuestSession = {
    send: async (message) => {
      writes.push(message);
      expect(await persistence.loadDraftDeckSubmission(hostPeerId, identity)).toMatchObject({
        copySelection: ["isd-foil", null],
        printings: [{
          section: "main_deck", name: "Forest", count: 1,
          printing: { set_code: "M21", collector_number: "272" },
        }],
      });
      throw new Error("send lost");
    },
  };
  Object.assign(runtime(first), { session: firstSession, seatIndex: 2, draftCode: "draft-test" });
  await expect(first.submitDeck(["Typhoid Rats", "Forest"], [], null, {
    copySelection: ["isd-foil", null],
    printings: [{ section: "main_deck", name: "Forest", count: 1, printing: {
      set_code: "M21", collector_number: "272",
    } }],
  })).rejects.toThrow("send lost");
  const submission = writes[0];
  if (submission.type !== "draft_submit_deck") throw new Error("expected exact intent on the wire");
  const second = createGuest();
  const send = vi.fn<GuestSession["send"]>(async () => {});
  const nextSession: GuestSession = { send };
  Object.assign(runtime(second), { session: nextSession, seatIndex: 2, draftCode: "draft-test" });
  await runtime(second).replayDeckSubmission();
  expect(send).toHaveBeenCalledExactlyOnceWith(submission);
  const view = { distribution: "PickAndPass", launch_capability: "None", commanders_required: 0 } as DraftPlayerView;
  const acceptedDeckOwner = { seat: 2, revision: 2, submissionId: submission.submissionId, mainDeck: submission.mainDeck, commanders: [],
    companion: null, copySelection: ["isd-nonfoil", null], sideboardCopyIds: ["isd-foil"] };
  const events = vi.fn();
  second.onEvent(events);
  await runtime(second).handleHostMessage({
    type: "draft_state_update", view, acceptedDeckOwner: { ...acceptedDeckOwner, seat: 3 },
  }, nextSession);
  expect(events).toHaveBeenLastCalledWith({ type: "viewUpdated", view });
  await runtime(second).handleHostMessage({
    type: "draft_deck_submit_ack", view, submissionId: submission.submissionId,
  }, nextSession);
  expect(await persistence.loadDraftDeckSubmission(hostPeerId, identity)).toMatchObject({ submissionId: submission.submissionId });
  let ownerInstalledWhileQueued: Promise<unknown> | undefined;
  second.onEvent((event) => {
    if (event.type === "viewUpdated" && event.acceptedDeckOwner) {
      ownerInstalledWhileQueued = persistence.loadDraftDeckSubmission(hostPeerId, identity);
      if (event.confirmDeckOwner?.matches(event.acceptedDeckOwner)) event.confirmDeckOwner.confirm();
    }
  });
  await runtime(second).handleHostMessage({
    type: "draft_deck_submit_ack", view, submissionId: submission.submissionId, acceptedDeckOwner,
  }, nextSession);
  expect(events).toHaveBeenCalledWith({
    type: "viewUpdated", view, acceptedDeckOwner,
    confirmDeckOwner: { matches: expect.any(Function), confirm: expect.any(Function) },
  });
  expect(await ownerInstalledWhileQueued).toMatchObject({ submissionId: submission.submissionId });
  expect(await persistence.loadDraftDeckSubmission(hostPeerId, identity)).toBeNull();
});

it("refuses Traditional exact intent before the adapter and accepts its names-only sibling", async () => {
  const runtime = asPrivate(newHost("Traditional"));
  runtime.draftStarted = true;
  runtime.adapter = stubAdapter({
    submitDeckForSeat: vi.fn(async (
      _seat: number, mainDeck: string[], commanders: string[], companion?: string, copySelection?: string[],
    ) => ({
      status: "Deckbuilding",
      accepted_deck: { mainDeck, commanders, companion: companion ?? null, copySelection },
    })),
  });
  const send = seatGuestSession(runtime, 2);
  const legacy = { type: "draft_submit_deck", mainDeck: ["Typhoid Rats"], commanders: [] };
  const exact = { ...legacy, submissionId: "exact-traditional", copySelection: ["isd-foil"] };
  await expect(runtime.handleGuestMessage(2, exact)).rejects.toThrow("unavailable for this P2P draft kind");
  expect(runtime.adapter.submitDeckForSeat).not.toHaveBeenCalled();
  expect(runtime.deckSubmissionReceipts.size).toBe(0);
  await runtime.handleGuestMessage(2, { ...legacy, submissionId: "legacy-traditional" });
  expect(runtime.adapter.submitDeckForSeat).toHaveBeenCalledExactlyOnceWith(2, ["Typhoid Rats"], []);
  expect(send).toHaveBeenCalledWith(expect.objectContaining({
    type: "draft_deck_submit_ack", submissionId: "legacy-traditional",
  }));
});

it("keeps the next deck retryable after an older write finishes and the accepted deck export fails", async () => {
  const key = "deck-write-fence";
  const host = newHost("Traditional", key);
  const runtime = asPrivate(host);
  runtime.draftStarted = true;
  runtime.draftCode = "fence-test";
  runtime.adapter = stubAdapter({ exportSession: vi.fn(async () => "{}") });
  const send = seatGuestSession(runtime, 2);
  const save = persistence.saveDraftHostSession;
  let releaseOlderWrite!: () => void;
  const writes = vi.spyOn(persistence, "saveDraftHostSession").mockImplementationOnce(async (...args) => {
    await new Promise<void>((resolve) => { releaseOlderWrite = resolve; });
    return save(...args);
  });
  onTestFinished(async () => {
    writes.mockRestore();
    await host.dispose();
    await persistence.clearDraftHostSession(key);
  });
  const oldWrite = runtime.persistSessionStrict();
  await vi.waitFor(() => expect(releaseOlderWrite).toBeTypeOf("function"));
  runtime.adapter.exportSession.mockRejectedValue(new Error("export unavailable"));
  const accepted = host.submitHostDeck(["Forest"], []);
  const failure = expect(accepted).rejects.toThrow("export unavailable");
  for (let turn = 0; turn < 10; turn++) {
    await Promise.resolve();
  }
  expect(runtime.adapter.submitDeckForSeat).not.toHaveBeenCalled();
  releaseOlderWrite();
  await oldWrite;
  await failure;
  expect(runtime.adapter.submitDeckForSeat).toHaveBeenCalledOnce();

  await expect(runtime.handleGuestMessage(2, {
    type: "draft_submit_deck", submissionId: "next-deck", mainDeck: ["Island"], commanders: [],
  })).rejects.toThrow("export unavailable");
  expect(runtime.adapter.submitDeckForSeat).toHaveBeenCalledOnce();
  expect(send).toHaveBeenCalledWith(expect.objectContaining({
    type: "draft_error", submissionId: "next-deck", submissionDisposition: "Retryable",
  }));
});

it("replies Retryable over DataChannel when a prior failed pick export or save is still pending", async () => {
  const key = "deck-datachannel-retryable";
  const host = newHost("Traditional", key);
  const runtime = asPrivate(host) as PrivateHost & {
    handleGuestSessionMessage: (seat: number, message: unknown, session: unknown) => void;
    mutationQueue: Promise<void>;
  };
  runtime.draftStarted = true;
  runtime.draftCode = "fence-test";
  const exportSession = vi.fn()
    .mockRejectedValueOnce(new Error("export unavailable"))
    .mockRejectedValueOnce(new Error("export still unavailable"))
    .mockResolvedValue("{}");
  runtime.adapter = stubAdapter({
    exportSession,
    submitPickForSeat: vi.fn(async () => ({ status: "Drafting", seats: [] })),
    allPicksSubmitted: vi.fn(async () => false),
  });
  const send = seatGuestSession(runtime, 2);
  const session = runtime.guestSessions.get(2)!;
  const save = persistence.saveDraftHostSession;
  const writes = vi.spyOn(persistence, "saveDraftHostSession")
    .mockImplementation(save);
  onTestFinished(async () => {
    writes.mockRestore();
    await host.dispose();
    await persistence.clearDraftHostSession(key);
  });

  await expect(host.submitHostPick(["c1"])).rejects.toThrow("export unavailable");

  runtime.handleGuestSessionMessage(2, {
    type: "draft_submit_deck", submissionId: "next-deck", mainDeck: ["Island"], commanders: [],
  }, session);
  await runtime.mutationQueue;

  expect(runtime.adapter.submitDeckForSeat).not.toHaveBeenCalled();
  expect(send).toHaveBeenCalledWith(expect.objectContaining({
    type: "draft_error", submissionId: "next-deck", submissionDisposition: "Retryable",
  }));

  // Also verify a failed save keeps DataChannel deck submissions Retryable.
  send.mockClear();
  writes.mockRejectedValueOnce(new Error("disk unavailable"));
  runtime.handleGuestSessionMessage(2, {
    type: "draft_submit_deck", submissionId: "next-deck", mainDeck: ["Island"], commanders: [],
  }, session);
  await runtime.mutationQueue;
  expect(runtime.adapter.submitDeckForSeat).not.toHaveBeenCalled();
  expect(send).toHaveBeenCalledWith(expect.objectContaining({
    type: "draft_error", submissionId: "next-deck", submissionDisposition: "Retryable",
  }));

  send.mockClear();
  runtime.handleGuestSessionMessage(2, {
    type: "draft_submit_deck", submissionId: "next-deck", mainDeck: ["Island"], commanders: [],
  }, session);
  await runtime.mutationQueue;

  expect(runtime.adapter.submitDeckForSeat).toHaveBeenCalledOnce();
  expect(send).toHaveBeenCalledWith(expect.objectContaining({
    type: "draft_deck_submit_ack", submissionId: "next-deck",
  }));
});

/**
 * A retry of an accepted submission on a blocked host keeps the guest's outbox:
 * a fresh command or a payload mismatch is terminal, a matching receipt is not.
 *
 * REVERT-PROBE: in `handleDeckSubmission`'s `!receiptDurable` branch, restore
 * `this.resultState.kind === "blocked" ? "Rejected" : "Retryable"` and the
 * `prior-deck` retry is answered `Rejected`.
 */
it("replies Rejected to a fresh deck submission and Retryable to its accepted retry when the host is blocked", async () => {
  const key = "deck-datachannel-blocked";
  const host = newHost("Traditional", key);
  const runtime = asPrivate(host) as PrivateHost & {
    handleGuestSessionMessage: (seat: number, message: unknown, session: unknown) => void;
    mutationQueue: Promise<void>;
    seatNames: Map<number, string>;
  };
  runtime.draftStarted = true;
  runtime.draftCode = "fence-test";
  runtime.adapter = stubAdapter({
    exportSession: vi.fn(async () => "{}"),
    setSeatConnected: vi.fn()
      .mockResolvedValueOnce({ status: "Deckbuilding", seats: [] })
      .mockRejectedValueOnce(new Error("engine rollback failed")),
  });
  const seat1Session = {
    onDisconnect: vi.fn(() => vi.fn()),
    send: vi.fn(async () => {}),
    close: vi.fn(),
  };
  runtime.guestSessions.set(1, seat1Session);
  runtime.seatTokens.set(1, "seat-1-token");
  runtime.seatNames.set(1, "Guest 1");
  const send = seatGuestSession(runtime, 2);
  const seat2Session = runtime.guestSessions.get(2)!;
  const save = persistence.saveDraftHostSession;
  const writes = vi.spyOn(persistence, "saveDraftHostSession").mockImplementation(save);
  onTestFinished(async () => {
    writes.mockRestore();
    await host.dispose();
    await persistence.clearDraftHostSession(key);
  });

  // Commit a prior receipt for seat 2 so we can exercise the previous-receipt
  // retry branch after the host becomes blocked.
  await runtime.handleGuestMessage(2, {
    type: "draft_submit_deck", submissionId: "prior-deck", mainDeck: ["Island"], commanders: [],
  }, seat2Session);
  expect(send).toHaveBeenCalledWith(expect.objectContaining({
    type: "draft_deck_submit_ack", submissionId: "prior-deck",
  }));
  send.mockClear();
  runtime.adapter.getViewForSeat.mockClear();
  runtime.adapter.submitDeckForSeat.mockClear();

  // Fail leave persistence + engine compensation to transition to blocked.
  writes.mockRejectedValueOnce(new Error("disk unavailable"));
  await expect(runtime.handleGuestMessage(1, {
    type: "draft_leave", draftProtocolVersion: 30, draftToken: "seat-1-token",
  }, seat1Session)).rejects.toThrow("disk unavailable");

  // Fresh submission over DataChannel must reply Rejected, never Retryable.
  runtime.handleGuestSessionMessage(2, {
    type: "draft_submit_deck", submissionId: "fresh-blocked", mainDeck: ["Forest"], commanders: [],
  }, seat2Session);
  await runtime.mutationQueue;
  expect(runtime.adapter.getViewForSeat).not.toHaveBeenCalled();
  expect(runtime.adapter.submitDeckForSeat).not.toHaveBeenCalled();
  expect(send).toHaveBeenCalledWith(expect.objectContaining({
    type: "draft_error", submissionId: "fresh-blocked", submissionDisposition: "Rejected",
  }));

  // A retry of an accepted submission is also refused before getViewForSeat, but
  // its receipt exists, so the guest must keep its outbox: Retryable.
  send.mockClear();
  runtime.handleGuestSessionMessage(2, {
    type: "draft_submit_deck", submissionId: "prior-deck", mainDeck: ["Island"], commanders: [],
  }, seat2Session);
  await runtime.mutationQueue;
  expect(runtime.adapter.getViewForSeat).not.toHaveBeenCalled();
  expect(runtime.adapter.submitDeckForSeat).not.toHaveBeenCalled();
  expect(send).toHaveBeenCalledWith(expect.objectContaining({
    type: "draft_error", submissionId: "prior-deck", submissionDisposition: "Retryable",
  }));

  send.mockClear();
  runtime.handleGuestSessionMessage(2, {
    type: "draft_submit_deck", submissionId: "prior-deck", mainDeck: ["Forest"], commanders: [],
  }, seat2Session);
  await runtime.mutationQueue;
  expect(send).toHaveBeenCalledWith(expect.objectContaining({
    type: "draft_error",
    submissionId: "prior-deck",
    submissionDisposition: "Rejected",
    reason: "Deck submission id does not match its original payload",
  }));
});

it("keeps a later seat's command queued while a failed deck snapshot is being flushed", async () => {
  const key = "deck-write-retryable";
  const host = newHost("Traditional", key);
  const runtime = asPrivate(host);
  runtime.draftStarted = true;
  runtime.draftCode = "fence-test";
  runtime.adapter = stubAdapter({ exportSession: vi.fn(async () => "{}") });
  const send = seatGuestSession(runtime, 2);
  const persistenceWrite = persistence.saveDraftHostSession;
  const writes = vi.spyOn(persistence, "saveDraftHostSession").mockRejectedValue(new Error("disk unavailable"));
  onTestFinished(async () => {
    writes.mockRestore();
    await host.dispose();
    await persistence.clearDraftHostSession(key);
  });
  await expect(host.submitHostDeck(["Forest"], [])).rejects.toThrow("disk unavailable");
  await expect(runtime.handleGuestMessage(2, {
    type: "draft_submit_deck", submissionId: "next-deck", mainDeck: ["Island"], commanders: [],
  })).rejects.toThrow("disk unavailable");
  expect(runtime.adapter.submitDeckForSeat).toHaveBeenCalledOnce();
  expect(send).toHaveBeenCalledWith(expect.objectContaining({
    type: "draft_error", submissionId: "next-deck", submissionDisposition: "Retryable",
  }));
  writes.mockImplementation(persistenceWrite);
  await runtime.handleGuestMessage(2, {
    type: "draft_submit_deck", submissionId: "next-deck", mainDeck: ["Island"], commanders: [],
  });
  expect(runtime.adapter.submitDeckForSeat).toHaveBeenCalledTimes(2);
  expect(send).toHaveBeenCalledWith(expect.objectContaining({
    type: "draft_deck_submit_ack", submissionId: "next-deck",
  }));

});

it.each(["Traditional", "CommanderDraft"] as const)("replays a predecessor %s receipt with the current names-only owner", async (kind) => {
  const key = `names-only-owner-upgrade-${kind}`;
  const original = newHost(kind, key);
  const previous = asPrivate(original);
  previous.draftStarted = true;
  previous.draftCode = "legacy-test";
  const view = {
    status: "RoundComplete", seats: [{ has_submitted_deck: false, is_bot: false }],
    match_config: { match_type: kind === "Traditional" ? "Bo3" : "Bo1" }, pairings: [],
    distribution: "PickAndPass", launch_capability: "None",
    commanders_required: kind === "CommanderDraft" ? 1 : 0,
  };
  const commanders = kind === "CommanderDraft" ? ["The Prismatic Piper"] : [];
  const mainDeck = ["Island", ...commanders];
  const exportSession = vi.fn(async () => JSON.stringify({
    status: view.status,
    submitted_decks: { 2: { seat: 2, main_deck: mainDeck, commanders, companion: null } },
  }));
  previous.adapter = stubAdapter({
    getViewForSeat: vi.fn(async () => view),
    submitDeckForSeat: vi.fn(async () => view),
    exportSession,
  });
  seatGuestSession(previous, 2);
  const oldCommand = { type: "draft_submit_deck" as const, submissionId: "old", mainDeck: ["Forest", ...commanders], commanders };
  const currentCommand = { ...oldCommand, submissionId: "current", mainDeck, commanders };
  const restored = newHost(kind);
  onTestFinished(async () => {
    await original.dispose();
    await restored.dispose();
    await persistence.clearDraftHostSession(key);
  });
  await previous.handleGuestMessage(2, oldCommand);
  await previous.handleGuestMessage(2, currentCommand);
  const saved = await persistence.loadDraftHostSession(key);
  if (saved.type !== "admitted") throw new Error("expected a durable snapshot");
  delete saved.session.acceptedDeckOwners;
  if (kind === "CommanderDraft") {
    for (const receipt of saved.session.deckSubmissionReceipts ?? []) delete receipt.acceptedRevision;
  }
  const runtime = asPrivate(restored);
  runtime.adapter = stubAdapter({
    importSession: vi.fn(async () => view),
    getViewForSeat: vi.fn(async (seat) => seat === 2 ? { ...view, submitted_main_deck: mainDeck } : view),
    exportSession,
  });
  await restored.restoreFromPersisted(saved.session);
  const send = seatGuestSession(runtime, 2);
  await runtime.handleGuestMessage(2, oldCommand);
  expect(runtime.adapter.submitDeckForSeat).not.toHaveBeenCalled();
  expect(send).toHaveBeenCalledWith(expect.objectContaining({
    type: "draft_deck_submit_ack", submissionId: "old",
    ...(kind === "Traditional" ? { acceptedRevision: 1 } : {}),
  }));

  const owner = { roomCode: "ABCDE", draftToken: "retained-seat-token" };
  const guest = new P2PDraftGuest({} as never, key, {} as never, {
    kind: "reconnect", ...owner, displayName: "Guest",
  });
  const guestRuntime = guest as unknown as {
    session: typeof delivery;
    seatIndex: number;
    draftCode: string;
    replayDeckSubmission(): Promise<void>;
    handleHostMessage(message: DraftP2PMessage, session: typeof delivery): Promise<void>;
  };
  const delivery = { send: vi.fn(async (_message: DraftP2PMessage) => {}) };
  Object.assign(guestRuntime, { session: delivery, seatIndex: 2, draftCode: "legacy-test" });
  const { type: _type, ...pending } = oldCommand;
  await persistence.saveDraftDeckSubmission(key, { ...pending, ...owner, draftCode: "legacy-test" });
  await guestRuntime.replayDeckSubmission();
  expect(delivery.send).toHaveBeenCalledWith(oldCommand);
  const events = vi.fn();
  guest.onEvent(events);
  const ack = send.mock.calls.map(([message]) => message as DraftP2PMessage)
    .find((message) => message.type === "draft_deck_submit_ack");
  if (!ack) throw new Error("Missing acknowledgement for retained receipt");
  await guestRuntime.handleHostMessage(ack, delivery);
  expect(await persistence.loadDraftDeckSubmission(key, owner)).toBeNull();
  expect(events).toHaveBeenCalledWith(expect.objectContaining({
    type: "viewUpdated", acceptedDeckOwner: expect.objectContaining({ mainDeck, commanders, submissionId: "current" }),
  }));
});

/**
 * A guest whose acknowledgement was lost keeps its outbox when the blocked host
 * answers its replay, and the restored host re-sends the same receipt.
 *
 * REVERT-PROBE: in `handleDeckSubmission`'s `!receiptDurable` branch, restore
 * `this.resultState.kind === "blocked" ? "Rejected" : "Retryable"` and the
 * guest receives `Rejected`, clears its outbox, and the restored host is never
 * asked for the receipt.
 */
it("keeps a guest's deck outbox through a blocked host's reply and gets the same receipt from the restored host", async () => {
  const key = "blocked-receipt-outbox";
  const original = newHost("Traditional", key);
  const runtime = asPrivate(original) as PrivateHost & {
    handleGuestSessionMessage: (seat: number, message: unknown, session: unknown) => void;
    mutationQueue: Promise<void>;
    seatNames: Map<number, string>;
  };
  const view = {
    status: "Deckbuilding", seats: [{ has_submitted_deck: false, is_bot: false }],
    match_config: { match_type: "Bo3" }, pairings: [],
    distribution: "PickAndPass", launch_capability: "None", commanders_required: 0,
  };
  const mainDeck = ["Island"];
  runtime.draftStarted = true;
  runtime.draftCode = "blocked-receipt";
  const exportSession = vi.fn(async () => JSON.stringify({
    status: view.status,
    submitted_decks: { 2: { seat: 2, main_deck: mainDeck, commanders: [], companion: null } },
  }));
  runtime.adapter = stubAdapter({
    getViewForSeat: vi.fn(async () => view),
    submitDeckForSeat: vi.fn(async () => view),
    exportSession,
    setSeatConnected: vi.fn()
      .mockResolvedValueOnce({ status: "Deckbuilding", seats: [] })
      .mockRejectedValueOnce(new Error("engine rollback failed")),
  });
  const owner = { roomCode: "ABCDE", draftToken: "retained-seat-token" };
  const guest = new P2PDraftGuest({} as never, key, {} as never, {
    kind: "reconnect", ...owner, displayName: "Guest",
  });
  type GuestSession = { send(message: DraftP2PMessage): Promise<void> };
  const guestRuntime = guest as unknown as {
    session: GuestSession;
    seatIndex: number;
    draftCode: string;
    replayDeckSubmission(): Promise<void>;
    handleHostMessage(message: DraftP2PMessage, session: GuestSession): Promise<void>;
  };
  type WiredHost = PrivateHost & { handleGuestSessionMessage: (seat: number, message: unknown, session: unknown) => void };
  let acknowledgementsLost = true;
  const lost: DraftP2PMessage[] = [];
  const wire = (host: WiredHost) => {
    const toGuest: GuestSession = { send: async () => {} };
    const toHost = {
      send: vi.fn(async (message: DraftP2PMessage) => {
        if (acknowledgementsLost
          && (message.type === "draft_deck_submit_ack" || message.type === "draft_state_update")) {
          lost.push(message);
          return;
        }
        await guestRuntime.handleHostMessage(message, toGuest);
      }),
      close: vi.fn(),
    };
    toGuest.send = async (message) => { host.handleGuestSessionMessage(2, message, toHost); };
    host.guestSessions.set(2, toHost);
    host.seatTokens.set(2, owner.draftToken);
    Object.assign(guestRuntime, { session: toGuest, seatIndex: 2, draftCode: "blocked-receipt" });
    return toHost;
  };
  const toOriginal = wire(runtime);
  const seat1Session = { onDisconnect: vi.fn(() => vi.fn()), send: vi.fn(async () => {}), close: vi.fn() };
  runtime.guestSessions.set(1, seat1Session);
  runtime.seatTokens.set(1, "seat-1-token");
  runtime.seatNames.set(1, "Guest 1");
  const save = persistence.saveDraftHostSession;
  const writes = vi.spyOn(persistence, "saveDraftHostSession").mockImplementation(save);
  const restored = newHost("Traditional");
  onTestFinished(async () => {
    writes.mockRestore();
    await original.dispose();
    await restored.dispose();
    await persistence.clearDraftHostSession(key);
  });

  const first = guest.submitDeck(mainDeck, []);
  first.catch(() => undefined);
  await vi.waitFor(() => expect(runtime.deckSubmissionReceipts.size).toBe(1));
  await runtime.mutationQueue;
  expect(await persistence.loadDraftDeckSubmission(key, owner)).not.toBeNull();
  const [[submissionId]] = [...runtime.deckSubmissionReceipts];
  expect(runtime.adapter.submitDeckForSeat).toHaveBeenCalledOnce();
  expect(toOriginal.send).toHaveBeenCalledWith(expect.objectContaining({ type: "draft_deck_submit_ack" }));

  writes.mockRejectedValueOnce(new Error("disk unavailable"));
  await expect(runtime.handleGuestMessage(1, {
    type: "draft_leave", draftProtocolVersion: 30, draftToken: "seat-1-token",
  }, seat1Session)).rejects.toThrow("disk unavailable");

  acknowledgementsLost = false;
  await guestRuntime.replayDeckSubmission();
  // Settles the guest's reply handling before the outbox is read.
  await expect(first).rejects.toThrow();
  expect(toOriginal.send).toHaveBeenCalledWith(expect.objectContaining({
    type: "draft_error", submissionId, submissionDisposition: "Retryable",
  }));
  expect(await persistence.loadDraftDeckSubmission(key, owner)).toMatchObject({ submissionId });

  const saved = await persistence.loadDraftHostSession(key);
  if (saved.type !== "admitted") throw new Error("expected a durable snapshot");
  const next = asPrivate(restored);
  next.adapter = stubAdapter({
    importSession: vi.fn(async () => view),
    getViewForSeat: vi.fn(async (seat) => seat === 2 ? { ...view, submitted_main_deck: mainDeck } : view),
    submitDeckForSeat: vi.fn(async () => view),
    exportSession,
  });
  await restored.restoreFromPersisted(saved.session);
  const toRestored = wire(next as WiredHost);
  await guestRuntime.replayDeckSubmission();
  await vi.waitFor(() => expect(toRestored.send).toHaveBeenCalledWith(expect.objectContaining({
    type: "draft_deck_submit_ack", submissionId,
  })));
  expect(next.adapter.submitDeckForSeat).not.toHaveBeenCalled();
  const lostAck = lost.find((message) => message.type === "draft_deck_submit_ack");
  expect(lostAck).toMatchObject({ submissionId, acceptedRevision: 1 });
  expect(toRestored.send).toHaveBeenCalledWith(expect.objectContaining({
    type: "draft_deck_submit_ack", submissionId, acceptedRevision: 1,
  }));
  await vi.waitFor(async () => expect(await persistence.loadDraftDeckSubmission(key, owner)).toBeNull());
});
