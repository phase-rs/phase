import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

vi.mock("../draft-adapter", async (importOriginal) => ({
  ...(await importOriginal<typeof import("../draft-adapter")>()),
  // draft-core's workspace operations: contract-faithful fakes.
  ...(await import("../../test/helpers/draftWorkspaceEngineFake")).draftWorkspaceEngineFakeExports,
  DraftAdapter: vi.fn().mockImplementation(function () {
    return {};
  }),
}));

vi.mock("../../services/draftPersistence", () => ({
  saveDraftHostSession: vi.fn().mockResolvedValue(undefined),
  clearDraftHostSession: vi.fn(),
}));

import { P2PDraftHost } from "../p2p-draft-host";
import type { DraftPlayerView } from "../draft-adapter";
import { saveDraftHostSession } from "../../services/draftPersistence";
import { draftLobbyMetadataFixture, draftProcedureFixture } from "./draftProcedureFixture";

describe("P2PDraftHost server backup", () => {
  const BACKUP_URL = "https://backup.example";
  const draftingView = {
    status: "Drafting",
    pick_number: 1,
    seats: [
      { seat_index: 0, is_bot: false, display_name: "Host", picks: [] },
      { seat_index: 1, is_bot: true, display_name: "Bot 1", picks: [] },
    ],
    current_pack: [],
    pairings: [],
    current_round: 1,
  } as unknown as DraftPlayerView;

  let fetchMock: ReturnType<typeof vi.fn>;

  beforeEach(() => {
    fetchMock = vi.fn().mockResolvedValue({ ok: true });
    vi.stubGlobal("fetch", fetchMock);
  });

  afterEach(() => {
    vi.unstubAllGlobals();
    vi.clearAllMocks();
  });

  function makeHost(): P2PDraftHost {
    return new P2PDraftHost(
      { id: "phase2-RMABC" } as never,
      () => () => {},
      { type: "Set", data: { set_pool_json: "{}" } } as never,
      "Premier",
      2,
      "Host",
      "Swiss",
      "Casual",
      undefined,
      "persist-backup-test",
      "RMABC",
      BACKUP_URL,
    );
  }

  function wireAdapter(host: P2PDraftHost): void {
    const adapter = (host as unknown as { adapter: Record<string, unknown> }).adapter;
    adapter.draftProcedure = vi.fn(async () => draftProcedureFixture({ pod_size: 2, human_seats: 1 }));
    adapter.draftLobbyMetadata = vi.fn(async () => draftLobbyMetadataFixture());
    adapter.loadCardDatabase = vi.fn(async () => 0);
    adapter.createMultiplayerDraft = vi.fn().mockResolvedValue(undefined);
    adapter.getViewForSeat = vi.fn(async () => draftingView);
    adapter.exportSession = vi.fn().mockResolvedValue('{"status":"Drafting"}');
  }

  async function flushPersistQueue(host: P2PDraftHost): Promise<void> {
    await (host as unknown as { persistQueue: Promise<void> }).persistQueue;
  }

  it("uploads the first backup snapshot when the draft starts", async () => {
    const host = makeHost();
    wireAdapter(host);

    await host.startDraft();
    await flushPersistQueue(host);

    expect(saveDraftHostSession).toHaveBeenCalled();
    expect(fetchMock).toHaveBeenCalledTimes(1);
    expect(fetchMock).toHaveBeenCalledWith(
      `${BACKUP_URL}/p2p-draft-backup`,
      expect.objectContaining({ method: "POST" }),
    );

    const body = JSON.parse(fetchMock.mock.calls[0][1].body as string);
    expect(body.host_peer_id).toBe("phase2-RMABC");
    // The server's `is_valid_draft_code` (crates/phase-server/src/admin.rs):
    // exactly six uppercase ASCII alphanumerics, else HTTP 400 before storage.
    expect(body.draft_code).toMatch(/^[A-Z0-9]{6}$/);
  });

  // Synthetic ordering (no printed card): `initialize()` holds a lobby save
  // that is still writing when `startDraft()` is requested. `startDraft()`
  // waits for the lobby save to settle before mutating the engine, and the
  // forced upload goes out only with the started snapshot.
  it("uploads the started snapshot even when an earlier lobby save is still pending", async () => {
    const host = makeHost();
    wireAdapter(host);
    const adapter = (host as unknown as { adapter: { createMultiplayerDraft: ReturnType<typeof vi.fn> } }).adapter;
    let markLobbySaving!: () => void;
    const lobbySaving = new Promise<void>((resolve) => { markLobbySaving = resolve; });
    let releaseLobbySave!: () => void;
    vi.mocked(saveDraftHostSession).mockImplementationOnce(
      () => new Promise<void>((resolve) => {
        markLobbySaving();
        releaseLobbySave = resolve;
      }),
    );

    const initializing = host.initialize();
    await lobbySaving;

    const started = host.startDraft();
    for (let turn = 0; turn < 10; turn++) {
      await Promise.resolve();
    }
    expect(adapter.createMultiplayerDraft).not.toHaveBeenCalled();

    releaseLobbySave();
    await Promise.all([initializing, started]);
    await flushPersistQueue(host);

    expect(adapter.createMultiplayerDraft).toHaveBeenCalledOnce();
    expect(fetchMock).toHaveBeenCalledTimes(1);
    const body = JSON.parse(fetchMock.mock.calls[0][1].body as string);
    expect(JSON.parse(body.snapshot_json)).toMatchObject({
      draftStarted: true,
      draftSessionJson: '{"status":"Drafting"}',
    });
  });

  it("skips server backup upload when disposed while a started snapshot save is in flight", async () => {
    // Positive control: without dispose(), a held started save still uploads its backup.
    const controlHost = makeHost();
    wireAdapter(controlHost);
    let controlEntered!: () => void;
    const controlSaveEntered = new Promise<void>((resolve) => { controlEntered = resolve; });
    let releaseControlSave!: () => void;
    vi.mocked(saveDraftHostSession).mockImplementationOnce(
      () => new Promise<void>((resolve) => {
        controlEntered();
        releaseControlSave = resolve;
      }),
    );

    const controlStarted = controlHost.startDraft();
    await controlSaveEntered;
    releaseControlSave();
    await controlStarted;
    await flushPersistQueue(controlHost);
    expect(fetchMock).toHaveBeenCalledTimes(1);
    expect(fetchMock).toHaveBeenCalledWith(
      `${BACKUP_URL}/p2p-draft-backup`,
      expect.objectContaining({ method: "POST" }),
    );
    await controlHost.dispose();

    // Closed mid-save: post-save guard skips the backup upload.
    fetchMock.mockClear();
    const host = makeHost();
    wireAdapter(host);
    let markSaveEntered!: () => void;
    const saveEntered = new Promise<void>((resolve) => { markSaveEntered = resolve; });
    let releaseSave!: () => void;
    vi.mocked(saveDraftHostSession).mockImplementationOnce(
      () => new Promise<void>((resolve) => {
        markSaveEntered();
        releaseSave = resolve;
      }),
    );

    const started = host.startDraft();
    await saveEntered;
    const disposing = host.dispose();
    releaseSave();
    await Promise.all([started, disposing]);

    expect(fetchMock).not.toHaveBeenCalled();
  });

  const deleteCalls = () => fetchMock.mock.calls.filter(([, init]) => (init as { method?: string } | undefined)?.method === "DELETE");

  it("deletes the server backup at once when a reported result completes the draft", async () => {
    const host = makeHost();
    wireAdapter(host);
    const adapter = (host as unknown as { adapter: Record<string, unknown> }).adapter;
    await host.startDraft();
    await flushPersistQueue(host);
    fetchMock.mockClear();
    adapter.reportMatchResult = vi.fn().mockResolvedValue({ ...draftingView, status: "Drafting" });

    // Reach: a result that leaves the draft running deletes nothing.
    await host.reportMatchResult("match-1", 0);
    expect(adapter.reportMatchResult).toHaveBeenCalledTimes(1);
    expect(deleteCalls()).toHaveLength(0);

    adapter.reportMatchResult = vi.fn().mockResolvedValue({ ...draftingView, status: "Complete" });
    await host.reportMatchResult("match-2", 0);
    expect(deleteCalls()).toHaveLength(1);
    expect(deleteCalls()[0]![0]).toBe(`${BACKUP_URL}/p2p-draft-backup/${(host as unknown as { draftCode: string }).draftCode}?host_peer_id=phase2-RMABC`);
  });

  it("strips pick_log and removed_pick_log_cards from the uploaded public backup", async () => {
    const host = makeHost();
    wireAdapter(host);
    const adapter = (host as unknown as { adapter: Record<string, unknown> }).adapter;
    adapter.exportSession = vi.fn().mockResolvedValue(JSON.stringify({
      status: "Drafting",
      config: { rng_seed: 99 },
      pick_log: [[{ pack_number: 0, pick_number: 0, pack_instance_ids: ["secret-p1"], picked_instance_ids: ["secret-p1"] }]],
      removed_pick_log_cards: [{ instance_id: "secret-burned", name: "Black Lotus" }],
    }));

    await host.startDraft();
    await flushPersistQueue(host);

    const postCall = fetchMock.mock.calls.find(
      ([url, init]) => url === `${BACKUP_URL}/p2p-draft-backup` && (init as { method?: string } | undefined)?.method === "POST",
    );
    expect(postCall).toBeDefined();
    const body = JSON.parse((postCall![1] as { body: string }).body) as { snapshot_json: string };
    expect(body.snapshot_json).not.toContain("secret-p1");
    expect(body.snapshot_json).not.toContain("secret-burned");
    const parsedOuter = JSON.parse(body.snapshot_json) as { draftSessionJson?: string };
    const parsedInner = JSON.parse(parsedOuter.draftSessionJson ?? "{}") as Record<string, unknown>;
    expect(parsedInner.pick_log).toBeUndefined();
    expect(parsedInner.removed_pick_log_cards).toBeUndefined();
  });

  it("deletes the server backup when the host leaves the draft for good", async () => {
    const host = makeHost();
    wireAdapter(host);
    await host.startDraft();
    await flushPersistQueue(host);
    fetchMock.mockClear();

    await host.terminateDraft();
    expect(deleteCalls()).toHaveLength(1);
  });

  it.each([
    ["was answered", 1, async () => ({ ok: true, status: 200 })],
    ["found no backup", 1, async () => ({ ok: false, status: 404 })],
    ["is still open", 1, () => new Promise(() => {})],
    ["was refused", 2, async () => ({ ok: false, status: 500 })],
    ["got no answer", 2, async () => { throw new Error("timed out"); }],
  ] as const)("after a completed draft's delete %s, leaving it makes %i in all and uploads nothing between", async (_how, total, answer) => {
    const host = makeHost();
    wireAdapter(host);
    const adapter = (host as unknown as { adapter: Record<string, unknown> }).adapter;
    await host.startDraft();
    fetchMock.mockImplementation(answer);
    adapter.reportMatchResult = vi.fn().mockResolvedValue({ ...draftingView, status: "Complete" });
    await host.reportMatchResult("match-1", 0);
    // Reach: the completion has asked for the delete.
    expect(deleteCalls()).toHaveLength(1);
    // A full upload interval of saves, as receipts and departures still make.
    for (let save = 0; save < 5; save++) {
      await (host as unknown as { persistSessionStrict: () => Promise<void> }).persistSessionStrict();
    }

    await host.terminateDraft();
    await new Promise((resolve) => setTimeout(resolve, 0));

    expect(fetchMock.mock.calls.map(([, init]) => (init as { method: string }).method))
      .toEqual(["POST", ...Array<string>(total).fill("DELETE")]);
  });

  it("uploads and later deletes the backup of a draft whose first start failed", async () => {
    const host = makeHost();
    wireAdapter(host);
    vi.mocked(saveDraftHostSession).mockRejectedValueOnce(new Error("disk full"));
    await expect(host.startDraft()).rejects.toThrow("disk full");
    expect(fetchMock).not.toHaveBeenCalled();

    await host.startDraft();
    await flushPersistQueue(host);
    await host.terminateDraft();

    await vi.waitFor(() => expect(fetchMock.mock.calls.map(([, init]) => (init as { method: string }).method))
      .toEqual(["POST", "DELETE"]));
  });

  describe("requests that hang", () => {
    /** A fetch whose requests stay open until answered or given up, over bounds the test fires. */
    function openRequests() {
      const requests: Array<{ method: string; answer: () => void; state: "open" | "answered" | "given up" }> = [];
      const bounds: AbortController[] = [];
      vi.spyOn(AbortSignal, "timeout").mockImplementation(() => {
        const controller = new AbortController();
        bounds.push(controller);
        return controller.signal;
      });
      fetchMock.mockImplementation((_url: string, init: RequestInit) => new Promise((resolve, reject) => {
        const request = {
          method: init.method!,
          state: "open" as "open" | "answered" | "given up",
          answer: () => {
            request.state = "answered";
            resolve({ ok: true });
          },
        };
        init.signal?.addEventListener("abort", () => {
          request.state = "given up";
          reject(new Error("timed out"));
        });
        requests.push(request);
      }));
      const seen = () => requests.map(({ method, state }) => `${method} ${state}`);
      return { requests, bounds, seen };
    }

    async function startedHost() {
      const host = makeHost();
      wireAdapter(host);
      await host.startDraft();
      await flushPersistQueue(host);
      return host;
    }

    afterEach(() => {
      vi.restoreAllMocks();
    });

    /** Three full upload intervals of saves, each asking for an upload of its own snapshot. */
    async function askForThreeUploads(host: P2PDraftHost) {
      const adapter = (host as unknown as { adapter: Record<string, unknown> }).adapter;
      for (let save = 1; save <= 15; save++) {
        adapter.exportSession = vi.fn().mockResolvedValue(JSON.stringify({ status: "Drafting", save }));
        await (host as unknown as { persistSessionStrict: () => Promise<void> }).persistSessionStrict();
      }
    }

    const settled = () => new Promise((resolve) => setTimeout(resolve, 0));

    it("sends one upload at a time, and only the newest of those that waited", async () => {
      const { requests, seen } = openRequests();
      const host = await startedHost();
      await askForThreeUploads(host);
      expect(seen()).toEqual(["POST open"]);

      requests[0]!.answer();
      await vi.waitFor(() => expect(seen()).toEqual(["POST answered", "POST open"]));
      const body = JSON.parse(fetchMock.mock.calls[1]![1].body as string) as { snapshot_json: string };
      expect(JSON.parse(body.snapshot_json).draftSessionJson).toContain('"save":15');
      requests[1]!.answer();
      await settled();
      expect(seen()).toEqual(["POST answered", "POST answered"]);
      await host.dispose();
    });

    it("sends the delete right after the open upload, and no upload that still waited", async () => {
      const { requests, seen } = openRequests();
      const host = await startedHost();
      await askForThreeUploads(host);
      await host.terminateDraft();
      expect(seen()).toEqual(["POST open"]);

      requests[0]!.answer();
      await vi.waitFor(() => expect(seen()).toEqual(["POST answered", "DELETE open"]));
      requests[1]!.answer();
      await settled();
      expect(seen()).toEqual(["POST answered", "DELETE answered"]);
    });

    it("sends no waiting upload once the host was set down", async () => {
      const { requests, seen } = openRequests();
      const host = await startedHost();
      await askForThreeUploads(host);
      await host.dispose();
      requests[0]!.answer();
      await settled();
      expect(seen()).toEqual(["POST answered"]);
    });

    // The server keeps one record per draft: an upload writes it, a delete removes it, in the order they arrive.
    it.each([
      ["before the delete", "no backup"],
      ["after the delete", "the late upload's backup"],
    ] as const)("leaves the outcome of an upload it gave up to the server: arriving %s, it leaves %s", async (arrival, left) => {
      vi.spyOn(console, "warn").mockImplementation(() => {});
      const { bounds, seen } = openRequests();
      const records = new Map<string, string>();
      const arrive = (call: number) => {
        const [url, init] = fetchMock.mock.calls[call]! as [string, RequestInit];
        if (init.method === "DELETE") {
          records.delete(new URL(url).pathname.split("/").at(-1)!);
          return;
        }
        const body = JSON.parse(init.body as string) as { draft_code: string; snapshot_json: string };
        records.set(body.draft_code, body.snapshot_json);
      };
      const host = await startedHost();
      await host.terminateDraft();
      bounds.shift()?.abort();
      // The host stops waiting for the upload and sends the delete; the upload is still on its way.
      await vi.waitFor(() => expect(seen()).toEqual(["POST given up", "DELETE open"]));

      for (const call of arrival === "before the delete" ? [0, 1] : [1, 0]) arrive(call);

      expect(records.size === 0 ? "no backup" : "the late upload's backup").toBe(left);
      bounds.shift()?.abort();
    });

    it("gives up a backup upload and then a backup delete that are never answered", async () => {
      const warn = vi.spyOn(console, "warn").mockImplementation(() => {});
      const { bounds, seen } = openRequests();
      const host = await startedHost();
      await host.terminateDraft();

      bounds.shift()?.abort();
      await vi.waitFor(() => expect(seen()).toEqual(["POST given up", "DELETE open"]));
      bounds.shift()?.abort();
      expect(seen()).toEqual(["POST given up", "DELETE given up"]);
      expect(vi.mocked(AbortSignal.timeout).mock.calls).toEqual([[30_000], [30_000]]);
      expect(warn).toHaveBeenCalledOnce();
    });
  });

  it("uploads nothing more once a completed draft has sent its backup's delete", async () => {
    const host = makeHost();
    wireAdapter(host);
    const adapter = (host as unknown as { adapter: Record<string, unknown> }).adapter;
    await host.startDraft();
    adapter.reportMatchResult = vi.fn().mockResolvedValue({ ...draftingView, status: "Complete" });
    await host.reportMatchResult("match-1", 0);
    const methods = () => fetchMock.mock.calls.map(([, init]) => (init as { method: string }).method);
    expect(methods()).toEqual(["POST", "DELETE"]);

    // A full upload interval of saves, as receipts and departures still make.
    const saves = vi.mocked(saveDraftHostSession).mock.calls.length;
    for (let save = 0; save < 5; save++) {
      await (host as unknown as { persistSessionStrict: () => Promise<void> }).persistSessionStrict();
    }

    expect(vi.mocked(saveDraftHostSession).mock.calls.length).toBe(saves + 5);
    expect(methods()).toEqual(["POST", "DELETE"]);
    await host.dispose();
  });
});
