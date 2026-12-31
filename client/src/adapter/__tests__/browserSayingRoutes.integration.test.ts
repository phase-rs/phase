/**
 * Real-WASM witness for both browser engine routes: the dedicated worker
 * (`engine-worker.ts`) and the main-thread fallback (`WasmAdapter` when no
 * worker can start). Each route takes the engine's own outcome for an opaque
 * interaction and turns it into the shared `SubmitResult`; a route that
 * dropped a choice's events, or the engine's saying classification, would
 * still pass a unit test fed a hand-written outcome. Here both routes answer
 * the real Toy Boat prompt: a timed saying (events + `is_saying: true`), then
 * the decline that sacrifices Toy Boat (events + `is_saying: false`), then a
 * mana preview that must come back as the engine's source list.
 *
 * No CI job runs it: the real-WASM integration job (`draft-match-wasm-proof`)
 * runs an explicit file list that does not include this file. Run it locally
 * after `./scripts/build-wasm.sh wasm-dev`:
 * `cd client && pnpm exec vitest run --config vitest.integration.config.ts \
 *   --pool=forks --isolate --coverage.enabled=false \
 *   src/adapter/__tests__/browserSayingRoutes.integration.test.ts`
 * The Toy Boat prompt is the engine's own fixture, regenerated as
 * `toyBoatSayPrompt.integration.test.ts` describes.
 */
import { existsSync } from "node:fs";
import { readFile } from "node:fs/promises";
import { resolve } from "node:path";

import { afterAll, beforeAll, describe, expect, it, vi } from "vitest";

import init, {
  get_viewer_snapshot_js,
  load_card_database,
  restore_game_state,
} from "@wasm/engine";

import type { GameAction, InteractionSubmission, SubmitResult } from "../types";

const WASM_JS = resolve(__dirname, "../../wasm/engine_wasm.js");
const WASM_BINARY = resolve(__dirname, "../../wasm/engine_wasm_bg.wasm");
const FIXTURE = resolve(__dirname, "../../game/__tests__/fixtures/toyBoatSayPrompt.json");
const INPUTS_PRESENT =
  existsSync(WASM_JS) && existsSync(WASM_BINARY) && existsSync(FIXTURE);

type InteractionChoice = {
  id: string;
  surfaces: Array<{ type: string; data?: { code?: string } }>;
};

type RawViewerSnapshot = {
  viewerInteraction: {
    opportunities: Array<{
      interactionId: string;
      response: { type: string; data?: { choices?: InteractionChoice[] } };
    }>;
  };
};

const isSaying = (choice: InteractionChoice) =>
  choice.surfaces.some((surface) => surface.type === "action" && surface.data?.code === "sayPhrase");

/** The live prompt's choice the engine marks (or does not mark) as the saying. */
function submissionFor(saying: boolean): InteractionSubmission {
  const snapshot = get_viewer_snapshot_js(0) as RawViewerSnapshot;
  const opportunity = snapshot.viewerInteraction.opportunities[0];
  expect(opportunity, "the prompt projects one live opportunity").toBeDefined();
  const choice = (opportunity.response.data?.choices ?? []).find((c) => isSaying(c) === saying);
  expect(choice, saying ? "the engine projects the saying" : "the engine projects the decline").toBeDefined();
  return {
    interactionId: opportunity.interactionId,
    response: { type: "choose", data: { choiceId: choice!.id } },
  } as unknown as InteractionSubmission;
}

/** One browser route: submit an interaction, preview a payment. */
type Route = {
  submitInteraction: (submission: InteractionSubmission, atMs: number) => Promise<SubmitResult>;
  previewManaPayment: (action: GameAction) => Promise<unknown>;
};

async function playToyBoatPrompt(route: Route): Promise<void> {
  restore_game_state(await readFile(FIXTURE, "utf8"));

  const said = await route.submitInteraction(submissionFor(true), 10_000);
  expect(said.is_saying).toBe(true);
  expect(said.events.map((event) => event.type)).toContain("PhraseSaid");

  const declined = await route.submitInteraction(submissionFor(false), 10_200);
  expect(declined.is_saying).toBe(false);
  expect(declined.events.length).toBeGreaterThan(0);
  expect(declined.events.map((event) => event.type)).not.toContain("PhraseSaid");

  const sources = await route.previewManaPayment({ type: "PassPriority" });
  expect(Array.isArray(sources)).toBe(true);
}

describe.skipIf(!INPUTS_PRESENT)("browser engine routes over the built WASM exports", () => {
  beforeAll(async () => {
    const module = await WebAssembly.compile(await readFile(WASM_BINARY));
    // Both routes import this same module instance, so a single init serves
    // them: the worker's and the fallback's own init calls return early.
    await init({ module_or_path: module });
    load_card_database(new TextEncoder().encode("{}"));
  });

  afterAll(() => {
    vi.unstubAllGlobals();
  });

  it("the worker answers the real choice's events and saying marker", async () => {
    const posted: Array<{ type: string; id: number; data?: unknown; message?: string }> = [];
    vi.stubGlobal("self", { postMessage: (msg: (typeof posted)[number]) => posted.push(msg), onmessage: null });
    await import("../engine-worker");
    const onmessage = (globalThis as unknown as { self: { onmessage: (e: unknown) => Promise<void> } }).self.onmessage;
    let nextId = 1;
    const request = async (data: Record<string, unknown>): Promise<unknown> => {
      const id = nextId++;
      await onmessage({ data: { ...data, id } });
      const reply = posted.find((msg) => msg.id === id);
      if (!reply || reply.type !== "result") throw new Error(`worker request ${id} failed: ${reply?.message}`);
      return reply.data;
    };

    await playToyBoatPrompt({
      submitInteraction: async (submission, atMs) =>
        (await request({ type: "submitInteraction", actor: 0, submission, atMs })) as SubmitResult,
      previewManaPayment: (action) => request({ type: "previewManaPayment", actor: 0, action }),
    });
  });

  it("the main-thread fallback answers the real choice's events and saying marker", async () => {
    // No worker can start, so the adapter falls back to the main-thread engine.
    vi.stubGlobal("Worker", class {
      constructor() {
        throw new Error("workers are unavailable");
      }
    });
    const { WasmAdapter } = await import("../wasm-adapter");
    const adapter = new WasmAdapter();
    await adapter.initialize();
    expect(adapter.getEngineClient()).toBeNull();
    try {
      await playToyBoatPrompt({
        submitInteraction: (submission, atMs) => adapter.submitInteraction(submission, 0, atMs),
        previewManaPayment: (action) => adapter.previewManaPayment(action, 0),
      });
    } finally {
      adapter.dispose();
    }
  });
});
