import { describe, expect, it, vi } from "vitest";

import { P2PDraftHost } from "../p2p-draft-host";
import type { DraftKind, DraftProcedure, PodPolicy, PoolInput, TournamentFormat } from "../draft-adapter";
import { DRAFT_PROTOCOL_VERSION, validateDraftMessage } from "../../network/draftProtocol";
// draft-core's workspace operations cannot load under vitest; contract-faithful
// fakes stand in for them (and for the preparation that loads them).
vi.mock("../draft-adapter", async (importOriginal) => ({
  ...await importOriginal<typeof import("../draft-adapter")>(),
  ...(await import("../../test/helpers/draftWorkspaceEngineFake")).draftWorkspaceEngineFakeExports,
}));

/**
 * The pre-draft lobby view must report the ENGINE's per-kind axes rather than
 * re-deriving them in TypeScript (CLAUDE.md: the frontend is a display layer,
 * not a logic layer).
 *
 * This is a multi-authority row: the placeholder lobby view and the real
 * post-start session view are two producers of the same axes, and a Commander
 * pod is where they used to disagree — the lobby advertised the CR 100.2b
 * 40-card limited floor for a CR 903.13f(1) 60-card format.
 */
describe("P2PDraftHost pre-draft lobby view", () => {
  const COMMANDER_PROCEDURE: DraftProcedure = {
    pod_size: 4,
    human_seats: 1,
    min_pod_size: 3,
    max_pod_size: 8,
    allowed_pod_sizes: [3, 4, 5, 6, 7, 8],
    packs_per_player: 3,
    cards_per_pick: 2,
    pick_selection_mode: "Ordered",
    distribution: "PickAndPass",
    allowed_set_layouts: ["UniformByRound", "Chaos"],
    min_deck_size: 60,
    cube_min_deck_size: 60,
    commanders_required: 1,
    post_draft_play: "CompleteImmediately",
    launch_capability: "CommanderMultiplayer",
    match_config: { match_type: "Bo1" },
  };

  const TRADITIONAL_PROCEDURE: DraftProcedure = {
    pod_size: 8,
    human_seats: 8,
    min_pod_size: 2,
    max_pod_size: 8,
    allowed_pod_sizes: [2, 3, 4, 5, 6, 7, 8],
    packs_per_player: 3,
    cards_per_pick: 1,
    pick_selection_mode: "Direct",
    distribution: "PickAndPass",
    allowed_set_layouts: ["UniformByRound", "Chaos"],
    min_deck_size: 40,
    cube_min_deck_size: 1,
    commanders_required: 0,
    post_draft_play: "TournamentPairings",
    launch_capability: "None",
    match_config: { match_type: "Bo3" },
  };

  async function lobbyViewFor(
    kind: Exclude<DraftKind, "Quick">,
    procedure: DraftProcedure,
    podSize: number,
    options?: {
      poolInput?: PoolInput;
      tournamentFormat?: TournamentFormat;
      podPolicy?: PodPolicy;
    },
  ) {
    const host = new P2PDraftHost(
      { id: "host" } as never,
      () => () => {},
      (options?.poolInput ?? { type: "Set", data: { pools: [{ code: "TST" }], sequence: ["TST"] } }) as never,
      kind,
      podSize,
      "Host",
      options?.tournamentFormat ?? "Swiss",
      options?.podPolicy ?? "Competitive",
    );
    const draftProcedure = vi.fn(async () => procedure);
    (host as unknown as { adapter: unknown }).adapter = { draftProcedure };

    await host.initialize();
    const view = await host.getHostView();
    return { view, draftProcedure };
  }

  /**
   * REVERT-PROBE: re-introduce `min_deck_size: 40` (or `pack_count: 3`) as a
   * literal in `buildLobbyView` and this reds.
   */
  it("reports a Commander pod's engine-owned axes, not the limited defaults", async () => {
    const { view, draftProcedure } = await lobbyViewFor(
      "CommanderDraft",
      COMMANDER_PROCEDURE,
      4,
    );

    expect(draftProcedure).toHaveBeenCalledWith("CommanderDraft", "Swiss");
    expect(view.min_deck_size).toBe(60); // CR 903.13f(1)
    expect(view.pack_count).toBe(3); // CR 903.13b
    // 0, not 2: the lobby seat has no pending pack, which is exactly what
    // `filter_for_player` publishes for one. A `procedure.cards_per_pick`
    // placeholder here would disagree with the real view.
    expect(view.required_pick_count).toBe(0);
    // VM row 10 — B1's pin. `0` in BOTH kinds, and that is the discriminator:
    // a TS derivation would publish 7 for this `cards_per_pick: 2` Commander
    // procedure and 14 for the `cards_per_pick: 1` Traditional one below.
    // IDENTICAL values across two different procedures are what prove no
    // derivation happened — a single-kind assertion could not tell a literal
    // `0` from a coincidence. The assertions above are the reach-guard: they
    // prove `buildLobbyView` ran and read the procedure at all, so this `0`
    // cannot be an artifact of a view that was never built.
    expect(view.pick_steps_per_pack).toBe(0);
    expect(view.launch_capability).toBe("CommanderMultiplayer");
    expect(view.match_config.match_type).toBe("Bo1");
    // Identity, not just equality: the view must PASS THROUGH the engine's
    // object. The old `this.kind === "Traditional" ? "Bo3" : "Bo1"` built a
    // fresh literal and would fail this even though its value matched.
    expect(view.match_config).toBe(COMMANDER_PROCEDURE.match_config);
  });

  /**
   * The paired control: a limited kind still reports 40 and Bo3, so the change
   * reads the procedure rather than hardcoding the Commander values.
   */
  it("still reports a Traditional pod's limited axes", async () => {
    const { view } = await lobbyViewFor("Traditional", TRADITIONAL_PROCEDURE, 8);

    expect(view.min_deck_size).toBe(40); // CR 100.2b
    expect(view.pack_count).toBe(3);
    // The other half of row 10's cross-fixture identity: `0` here too, under a
    // procedure whose `cards_per_pick` differs from the Commander one.
    expect(view.pick_steps_per_pack).toBe(0);
    expect(view.launch_capability).toBe("None");
    expect(view.match_config.match_type).toBe("Bo3");
    expect(view.match_config).toBe(TRADITIONAL_PROCEDURE.match_config);
  });

  it("forwards the WASM launch capability without recomputing it from procedure axes", async () => {
    const { view } = await lobbyViewFor(
      "CommanderDraft",
      { ...COMMANDER_PROCEDURE, launch_capability: "None" },
      4,
    );

    expect(view.launch_capability).toBe("None");
  });

  /**
   * The public `getHostView()` is the one `buildLobbyView` caller that
   * `initialize()`'s ordering does NOT guarantee, so the throw is the guard
   * that covers it. A silent 40-card default here is precisely the defect this
   * phase exists to prevent.
   */
  it("throws rather than defaulting when the view is built before initialize", async () => {
    const host = new P2PDraftHost(
      { id: "host" } as never,
      () => () => {},
      { type: "Set", data: { pools: [{ code: "TST" }], sequence: ["TST"] } } as never,
      "CommanderDraft",
      4,
      "Host",
      "Swiss",
      "Competitive",
    );

    await expect(host.getHostView()).rejects.toThrow("before initialize()");
  });

  it("publishes uniform sets, tournament format, pod policy, and post-draft play for guests", async () => {
    const { view } = await lobbyViewFor("Traditional", TRADITIONAL_PROCEDURE, 8, {
      poolInput: {
        type: "Set",
        data: {
          pools: [{ code: "ISD" }, { code: "DKA" }, { code: "AVR" }],
          sequence: ["isd", "dka", "avr"],
        },
      },
      tournamentFormat: "SingleElimination",
      podPolicy: "Casual",
    });

    expect(view.source).toEqual({
      type: "Set",
      data: { layout: { UniformByRound: { codes: ["ISD", "DKA", "AVR"] } } },
    });
    expect(view.pack_set_codes).toEqual(["ISD", "DKA", "AVR"]);
    expect(view.pack_count).toBe(3);
    expect(view.tournament_format).toBe("SingleElimination");
    expect(view.pod_policy).toBe("Casual");
    expect(view.post_draft_play).toBe("TournamentPairings");

    const decoded = validateDraftMessage({
      type: "draft_welcome",
      draftProtocolVersion: DRAFT_PROTOCOL_VERSION,
      draftToken: "tok-1",
      seatIndex: 1,
      view,
      draftCode: "ABC123",
      workspaceState: null,
    });
    expect(decoded.type).toBe("draft_welcome");
    if (decoded.type === "draft_welcome") {
      expect(decoded.view.source).toEqual(view.source);
      expect(decoded.view.pod_policy).toBe("Casual");
      expect(decoded.view.tournament_format).toBe("SingleElimination");
    }
  });

  it("publishes Sealed's repeated pack codes and Chaos's redacted candidate-only source", async () => {
    const sealedProcedure: DraftProcedure = {
      ...TRADITIONAL_PROCEDURE,
      packs_per_player: 6,
      distribution: "AllAtOnce",
      match_config: { match_type: "Bo1" },
    };
    const { view: sealedView } = await lobbyViewFor("Sealed", sealedProcedure, 8, {
      poolInput: { type: "Set", data: { pools: [{ code: "TDM" }], sequence: ["tdm"] } },
      podPolicy: "Casual",
    });
    expect(sealedView.pack_count).toBe(6);
    expect(sealedView.source).toEqual({
      type: "Set",
      data: { layout: { UniformByRound: { codes: ["TDM"] } } },
    });
    expect(sealedView.pack_set_codes).toEqual(["TDM", "TDM", "TDM", "TDM", "TDM", "TDM"]);

    const { view: chaosView } = await lobbyViewFor("CommanderDraft", COMMANDER_PROCEDURE, 4, {
      poolInput: {
        type: "Chaos",
        data: {
          pools: [{ code: "CMR" }, { code: "CLB" }],
          candidate_codes: ["cmr", "clb"],
        },
      },
      podPolicy: "Casual",
    });
    expect(chaosView.source).toEqual({
      type: "Set",
      data: {
        layout: {
          Chaos: {
            candidate_codes: ["CMR", "CLB"],
            current_pack_code: null,
            completed_own_pack_codes: null,
            actual_set_codes: null,
          },
        },
      },
    });
    expect(chaosView.pack_set_codes).toEqual([]);
    expect(chaosView.post_draft_play).toBe("CompleteImmediately");
  });

  it("publishes a Cube pod's name and configured pack count in the lobby view", async () => {
    const { view } = await lobbyViewFor("Winston", TRADITIONAL_PROCEDURE, 2, {
      poolInput: {
        type: "Cube",
        data: {
          cube_list_text: "1 Lightning Bolt",
          cube_name: "Vintage Cube",
          cube_draft_settings: {
            pod_size: 2,
            pack_count: 4,
            cards_per_pack: 15,
            min_deck_size: 40,
            addable_cards: { policy: "StandardBasics", custom: [] },
          },
        },
      },
      podPolicy: "Competitive",
    });

    expect(view.source).toEqual({
      type: "Cube",
      data: { id: "custom-cube", name: "Vintage Cube" },
    });
    expect(view.pack_count).toBe(4);
    expect(view.pack_sizes).toHaveLength(4);
    expect(view.pack_pick_steps).toHaveLength(4);
    expect(view.pack_set_codes).toEqual([
      "custom-cube",
      "custom-cube",
      "custom-cube",
      "custom-cube",
    ]);
  });
});
