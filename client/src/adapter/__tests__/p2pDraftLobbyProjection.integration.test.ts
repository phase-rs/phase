import { readFile } from "node:fs/promises";
import { resolve } from "node:path";
import { beforeAll, describe, expect, it, vi } from "vitest";
import initDraft from "@wasm/draft";

import { P2PDraftHost } from "../p2p-draft-host";
import type { DraftKind, PodPolicy, PoolInput, TournamentFormat } from "../draft-adapter";
import { validateDraftMessage, type DraftP2PMessage } from "../../network/draftProtocol";
import type { DraftPeerSession } from "../../network/draftPeerSession";

function makeFakeSession() {
  const sent: DraftP2PMessage[] = [];
  const session = {
    send: vi.fn(async (msg: DraftP2PMessage) => {
      sent.push(msg);
    }),
    close: vi.fn(),
    onMessage: vi.fn(() => () => {}),
    onDisconnect: vi.fn(() => () => {}),
    onClose: vi.fn(() => () => {}),
  } as unknown as DraftPeerSession;
  return { session, sent };
}

async function welcomeViewThroughWasm(params: {
  poolInput: PoolInput;
  kind: Exclude<DraftKind, "Quick">;
  podSize: number;
  tournamentFormat?: TournamentFormat;
  podPolicy?: PodPolicy;
}) {
  const host = new P2PDraftHost(
    { id: "host-wasm" } as never,
    () => () => {},
    params.poolInput,
    params.kind,
    params.podSize,
    "Host",
    params.tournamentFormat ?? "Swiss",
    params.podPolicy ?? "Competitive",
  );
  await host.initialize();

  const { session, sent } = makeFakeSession();
  const priv = host as unknown as {
    handleNewGuest: (s: DraftPeerSession, name: string) => Promise<void>;
    handleReconnect: (s: DraftPeerSession, token: string) => Promise<void>;
    seatTokens: Map<number, string>;
    guestSessions: Map<number, DraftPeerSession>;
    disconnectedSeats: Map<number, { deadlineAt: number; timer: null }>;
  };
  await priv.handleNewGuest(session, "Guest");
  expect(sent.length).toBeGreaterThanOrEqual(1);
  const welcomeRaw = sent.find((m) => m.type === "draft_welcome");
  expect(welcomeRaw).toBeDefined();
  const welcome = validateDraftMessage(welcomeRaw);
  if (welcome.type !== "draft_welcome") throw new Error("expected draft_welcome");

  // Also test pre-start reconnect ack through the wire decoder.
  const token = welcome.draftToken;
  priv.guestSessions.delete(welcome.seatIndex);
  priv.disconnectedSeats.set(welcome.seatIndex, { deadlineAt: Date.now() + 60_000, timer: null });
  const reconn = makeFakeSession();
  await priv.handleReconnect(reconn.session, token);
  const reconnRaw = reconn.sent.find((m) => m.type === "draft_reconnect_ack");
  expect(reconnRaw).toBeDefined();
  const reconnAck = validateDraftMessage(reconnRaw);
  if (reconnAck.type !== "draft_reconnect_ack") throw new Error("expected draft_reconnect_ack");

  const hostView = await host.getHostView();
  await host.dispose();
  return { welcomeView: welcome.view, reconnectView: reconnAck.view, hostView };
}

describe("P2PDraftHost real-WASM lobby metadata projection (F2, F4, Cube bounds)", () => {
  beforeAll(async () => {
    const draftBytes = await readFile(resolve(__dirname, "../../wasm/draft_wasm_bg.wasm"));
    await initDraft({ module_or_path: await WebAssembly.compile(draftBytes) });
  });

  it("F2: projects Uniform multi-set, Chaos (with redaction), and Cube through real draft-wasm for welcome and reconnect", async () => {
    const uniform = await welcomeViewThroughWasm({
      poolInput: {
        type: "Set",
        data: {
          pools: [{ code: "ISD" }, { code: "DKA" }],
          sequence: ["isd", "dka"],
        },
      },
      kind: "Traditional",
      podSize: 4,
      tournamentFormat: "SingleElimination",
      podPolicy: "Competitive",
    });
    for (const view of [uniform.welcomeView, uniform.reconnectView, uniform.hostView]) {
      expect(view.source).toEqual({
        type: "Set",
        data: { layout: { UniformByRound: { codes: ["ISD", "DKA"] } } },
      });
      expect(view.pack_count).toBe(3);
      expect(view.pack_set_codes).toEqual(["ISD", "DKA", "DKA"]);
      expect(view.pick_clock).toBe("Timed");
    }

    const chaos = await welcomeViewThroughWasm({
      poolInput: {
        type: "Chaos",
        data: {
          pools: [{ code: "CMR" }, { code: "CLB" }],
          candidate_codes: ["cmr", "clb"],
        },
      },
      kind: "CommanderDraft",
      podSize: 4,
      podPolicy: "Casual",
    });
    for (const view of [chaos.welcomeView, chaos.reconnectView, chaos.hostView]) {
      expect(view.source).toEqual({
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
      expect(view.pack_set_codes).toEqual([]);
      expect(view.pick_clock).toBe("Untimed");
      expect(view.post_draft_play).toBe("CompleteImmediately");
    }

    const cube = await welcomeViewThroughWasm({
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
      kind: "Winston",
      podSize: 2,
      podPolicy: "Competitive",
    });
    for (const view of [cube.welcomeView, cube.reconnectView, cube.hostView]) {
      expect(view.source).toEqual({
        type: "Cube",
        data: { id: "custom-cube", name: "Vintage Cube" },
      });
      expect(view.pack_count).toBe(4);
      expect(view.pack_set_codes).toEqual([
        "custom-cube",
        "custom-cube",
        "custom-cube",
        "custom-cube",
      ]);
      expect(view.pick_clock).toBe("Timed");
    }
  });

  it("F4: resolves historical { set_pool_json } resumed single-set lobbies through draft-wasm", async () => {
    const legacy = await welcomeViewThroughWasm({
      poolInput: {
        type: "Set",
        data: { set_pool_json: JSON.stringify({ code: "TDM", name: "Tarkir: Dragonstorm" }) },
      } as unknown as PoolInput,
      kind: "Sealed",
      podSize: 4,
      podPolicy: "Casual",
    });
    for (const view of [legacy.welcomeView, legacy.reconnectView, legacy.hostView]) {
      expect(view.source).toEqual({
        type: "Set",
        data: { layout: { UniformByRound: { codes: ["TDM"] } } },
      });
      expect(view.pack_count).toBe(6);
      expect(view.pack_set_codes).toEqual(["TDM", "TDM", "TDM", "TDM", "TDM", "TDM"]);
      expect(view.pick_clock).toBe("Inapplicable");
    }
  });

  it("rejects an unstarted Cube lobby with pack_count > 255 or fractional pack_count before admitting any guest", async () => {
    for (const badPackCount of [300, 2.5, 0, 9]) {
      const onGuestConnected = vi.fn(() => vi.fn());
      const host = new P2PDraftHost(
        { id: "host-bad-cube" } as never,
        onGuestConnected,
        {
          type: "Cube",
          data: {
            cube_list_text: "1 Lightning Bolt",
            cube_name: "Broken Cube",
            cube_draft_settings: {
              pod_size: 2,
              pack_count: badPackCount,
              cards_per_pack: 15,
              min_deck_size: 40,
              addable_cards: { policy: "StandardBasics", custom: [] },
            },
          },
        },
        "Traditional",
        2,
        "Host",
        "Swiss",
        "Competitive",
      );
      await expect(host.initialize()).rejects.toThrow();
      expect(onGuestConnected).not.toHaveBeenCalled();
      await host.dispose();
    }
  });
});
