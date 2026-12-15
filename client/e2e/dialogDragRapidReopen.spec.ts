/// <reference lib="dom" />
import { expect, test, type ElementHandle, type Locator, type Page } from "@playwright/test";
import { PROTOCOL_VERSION } from "../src/generated/protocol-versions";

const POD_STATUS = "Pod Draft in Progress";
const endpoint = "wss://native-draft.example/ws";
const draftCode = "NAT001";
const playerToken = "native-draft-test-seat";
const seatIndex = 1;
// Untyped, like nativeDraftFoil.spec.ts's own view literal: the e2e project
// can't resolve draft-adapter.ts's types without the draft WASM module.
const view = {
  status: "Drafting", kind: "Premier", launch_capability: "None", distribution: "PickAndPass",
  commanders_required: 0, current_pack_number: 1, pick_number: 1, pass_direction: "Left",
  current_pack: null, required_pick_count: 0, pick_selection_mode: "Direct", pool: [], draft_effects: [],
  pool_groups: {
    color_groups: [], type_groups: [], cmc_groups: [], rarity_groups: [],
    type_filter_options: [], color_filter_options: [],
    color_counts: { white: 0, blue: 0, black: 0, red: 0, green: 0 },
    workspace_capabilities: { rarity_group_order: null },
    workspace_row_classification: { creature_instance_ids: [], noncreature_instance_ids: [] },
  },
  seats: Array.from({ length: 8 }, (_, index) => ({
    seat_index: index, display_name: `Drafter ${index + 1}`, is_bot: false, connected: true,
    has_submitted_deck: false, pick_status: index === seatIndex ? "Picked" : "Pending",
    active_pack_count: index === seatIndex ? 0 : 1, drafted_card_count: index === seatIndex ? 1 : 0,
    face_up_draft_cards: [],
  })),
  cards_per_pack: 14, pick_steps_per_pack: 14, pack_count: 3, min_deck_size: 40,
  addable_cards: [], timer_remaining_ms: null, standings: [], current_round: 0, next_pairing_round: 1,
  tournament_format: "Swiss", pod_policy: "Competitive", post_draft_play: "TournamentPairings",
  pairings: [], match_config: { match_type: "Bo1" },
};

async function openDraft(page: Page) {
  await page.emulateMedia({ reducedMotion: "no-preference" });
  await page.addInitScript(() => {
    localStorage.setItem("phase-preferences", JSON.stringify({
      version: 42,
      state: {
        // 2x global x 2x effects (the supported maximum for each, per
        // preferencesStore.ts) gives an 800ms exit window, roomy enough for
        // the boundingBox settle-polling below without an unsupported value.
        language: "en", animationSpeedMultiplier: 2, pacingMultipliers: { effects: 2, combat: 1, banners: 1 },
        masterVolume: 0, sfxVolume: 0, musicVolume: 0,
      },
    }));
  });
  // Like nativeDraftFoil, start from an already joined seat and let the real
  // native route recover it; only the server's reconnect reply is stubbed.
  await page.route("**/native-draft-bootstrap", (route) =>
    route.fulfill({ contentType: "text/html", body: "<!doctype html><title>Draft bootstrap</title>" }));
  await page.goto("/native-draft-bootstrap");
  await page.evaluate(async ({ endpoint, draftCode, playerToken, seatIndex }) => {
    const capabilityId = "native-draft-test-capability";
    const record = { capabilityId, endpoint, draftCode, seatIndex, participant: "guest", timestamp: Date.now() };
    const store = "phase-draft-session";
    const { promise, resolve, reject } = Promise.withResolvers<void>();
    const open = indexedDB.open(store, 1);
    open.onupgradeneeded = () => open.result.createObjectStore(store);
    open.onerror = () => reject(open.error);
    open.onsuccess = () => {
      const db = open.result;
      const txn = db.transaction(store, "readwrite");
      txn.objectStore(store).put({ ...record, playerToken }, `phase-native-draft-capability:${capabilityId}`);
      txn.onerror = () => reject(txn.error);
      txn.oncomplete = () => {
        db.close();
        resolve();
      };
    };
    await promise;
    localStorage.setItem("phase-active-draft-guest", JSON.stringify({ ...record, transport: "native" }));
  }, { endpoint, draftCode, playerToken, seatIndex });
  await page.routeWebSocket(endpoint, (socket) => {
    socket.onMessage((raw) => {
      const message = JSON.parse(String(raw));
      if (message.type !== "ReconnectDraft") return;
      expect(message.data).toMatchObject({ draft_code: draftCode, player_token: playerToken });
      socket.send(JSON.stringify({
        type: "DraftCommandAccepted",
        data: { request_id: message.data.request_id, result: { type: "Reconnected", data: { view } } },
      }));
    });
    socket.send(JSON.stringify({
      type: "ServerHello",
      data: {
        server_version: "0.0.0-test", build_commit: "test", protocol_version: PROTOCOL_VERSION,
        mode: "Full", command_correlation: "CommandIdV1",
      },
    }));
  });
  await page.goto("/draft-pod?entry=native");
}

async function settledX(page: Page, dialog: Locator) {
  let x = 0;
  await expect.poll(async () => {
    const before = await dialog.boundingBox();
    await page.waitForTimeout(100);
    const after = await dialog.boundingBox();
    if (!before || !after || before.x !== after.x || before.y !== after.y || before.width !== after.width) return false;
    x = after.x;
    return true;
  }).toBe(true);
  return x;
}

// Matt's F1 (round 4): a separate click-then-boundingBox round trip can race
// the browser's own paint, so it can miss a one-frame offset entirely; and
// the left edge moves during the entrance's scale tween even when the panel
// is centred (scaling about the centre shrinks both edges inward), so it's
// the wrong axis to compare against a settled left-edge baseline.
//
// A bare rAF armed before the click isn't enough either: while the prior
// exit is still playing, the panel's own exit tween keeps requesting frames,
// so an rAF armed a moment too early can fire on one of *those* frames,
// before the reopen click has even been dispatched - sampling the still-
// exiting (offset) panel, not the reopened one. DialogShell.tsx toggles its
// overlay's `inert` the instant `isPresent` flips, in the same React commit
// as the dragX/dragY reset - a real signal tied to the reopen itself, not a
// generic animation tick. Watch for `inert` to clear, then sample the very
// next frame after that (Motion's own style write for the reset can lag the
// commit by one rAF), so the measurement is anchored to the reopen, not to
// whatever frame happened to be in flight when the sampler was armed.
async function armFirstFrameCenter(panel: ElementHandle<SVGElement | HTMLElement>) {
  await panel.evaluate((node) => {
    const w = window as typeof window & { __firstFrameCenterX?: number | null };
    w.__firstFrameCenterX = null;
    const overlay = node.parentElement;
    if (!overlay) throw new Error("dialog panel has no parent overlay to observe");
    const observer = new MutationObserver(() => {
      if (overlay.hasAttribute("inert")) return;
      observer.disconnect();
      requestAnimationFrame(() => {
        const rect = node.getBoundingClientRect();
        w.__firstFrameCenterX = rect.x + rect.width / 2;
      });
    });
    observer.observe(overlay, { attributes: true, attributeFilter: ["inert"] });
  });
}

async function readFirstFrameCenter(page: Page): Promise<number> {
  await page.waitForFunction(() => {
    const w = window as typeof window & { __firstFrameCenterX?: number | null };
    return w.__firstFrameCenterX != null;
  });
  return page.evaluate(() => {
    const w = window as typeof window & { __firstFrameCenterX?: number | null };
    return w.__firstFrameCenterX!;
  });
}

// PR #12123 review F1: reopening DraftPodPage's same-key pod-status dialog
// during exit reuses the dragged panel, so a fresh mount alone misses stale x.
test("rapidly reopening pod status resets a horizontal drag", async ({ page }) => {
  await page.setViewportSize({ width: 430, height: 932 });
  await openDraft(page);
  const opener = page.getByRole("button", { name: POD_STATUS, exact: true });
  const dialog = page.getByRole("dialog", { name: POD_STATUS, exact: true });
  await opener.click();
  await expect(dialog.locator("[data-seat-badge]")).toHaveCount(8);
  const originalX = await settledX(page, dialog);
  const originalBox = (await dialog.boundingBox())!;
  const originalCenterX = originalBox.x + originalBox.width / 2;

  const heading = await dialog.getByRole("heading", { name: POD_STATUS, exact: true }).boundingBox();
  expect(heading).not.toBeNull();
  const x = heading!.x + heading!.width / 2;
  const y = heading!.y + heading!.height / 2;
  await page.mouse.move(x, y);
  await page.mouse.down();
  await page.mouse.move(x + 60, y, { steps: 12 });
  await page.mouse.up();
  expect(await settledX(page, dialog) - originalX).toBeGreaterThan(10);

  const departing = await dialog.elementHandle();
  const close = dialog.getByRole("button", { name: "Close", exact: true });
  await close.click();
  await expect.poll(() => departing.evaluate((panel) => {
    if (!panel.parentElement) return false;
    const opacity = Number(getComputedStyle(panel.parentElement).opacity);
    return opacity > 0 && opacity < 1;
  }), { intervals: [20] }).toBe(true);
  await armFirstFrameCenter(departing);
  await opener.click();
  const firstFrameCenterX = await readFirstFrameCenter(page);
  expect(Math.abs(firstFrameCenterX - originalCenterX)).toBeLessThan(5);
  const reopenedX = await settledX(page, dialog);
  expect(await dialog.evaluate((panel, oldPanel) => panel === oldPanel, departing)).toBe(true);

  await close.click();
  await expect.poll(() => departing.evaluate((panel) => panel.isConnected)).toBe(false);
  await opener.click();
  const freshX = await settledX(page, dialog);
  expect(Math.abs(reopenedX - freshX)).toBeLessThan(1);
});

// Matt's F2 (round 4): the drag-offset reset must not fire on a fresh mount,
// or it races Motion's own `initial.y: 10` application and leaves the
// entrance with nothing to animate (Motion skips a tween whose value is
// already at its target), silently dropping the slide-in for every
// DialogShell caller. Sample the dialog's vertical position on the very
// first frame it exists, before the entrance tween has time to run, and
// confirm it still shows real distance left to travel toward the settled Y.
test("freshly opening pod status preserves the vertical entrance slide", async ({ page }) => {
  await page.setViewportSize({ width: 430, height: 932 });
  await openDraft(page);
  await page.evaluate(() => {
    const w = window as typeof window & { __firstDialogFrameY?: number | null };
    w.__firstDialogFrameY = null;
    function sample() {
      const node = document.querySelector('[role="dialog"]');
      if (node) {
        w.__firstDialogFrameY = node.getBoundingClientRect().y;
        return;
      }
      requestAnimationFrame(sample);
    }
    requestAnimationFrame(sample);
  });
  const opener = page.getByRole("button", { name: POD_STATUS, exact: true });
  const dialog = page.getByRole("dialog", { name: POD_STATUS, exact: true });
  await opener.click();
  await page.waitForFunction(() => {
    const w = window as typeof window & { __firstDialogFrameY?: number | null };
    return w.__firstDialogFrameY != null;
  });
  const firstFrameY = await page.evaluate(() => {
    const w = window as typeof window & { __firstDialogFrameY?: number | null };
    return w.__firstDialogFrameY!;
  });
  const settledY = (await dialog.boundingBox())!.y;
  // initial.y: 10 translates the panel 10px further down the viewport than
  // its settled position, so the first live frame's y should still read
  // measurably higher; a skipped tween leaves no gap at all.
  expect(firstFrameY - settledY).toBeGreaterThan(3);
});
