// The page callbacks below run in the browser; the Node project this spec is
// type-checked in has no DOM types of its own.
/// <reference lib="dom" />
import { mkdirSync, readFileSync, writeFileSync } from "node:fs";
import { dirname } from "node:path";
import { expect, test, type Page, type Route } from "@playwright/test";

// SCRATCH MEASUREMENT: records the handoff from the draw flight to the resting
// hand card. Writes the raw timeline to testInfo.outputPath(); no numeric
// assertions. handoff_analyze.py reads the JSON.

test.use({
  launchOptions: {
    args: [
      "--use-gl=angle",
      "--use-angle=swiftshader",
      "--enable-unsafe-swiftshader",
      "--ignore-gpu-blocklist",
      "--enable-webgl",
    ],
  },
});

const contract: unknown = JSON.parse(readFileSync(new URL("../../fixtures/adapter-contract/state_update.json", import.meta.url), "utf8"));
const native = (contract as { data: { state: { players: Record<string, unknown>[] } & Record<string, unknown> } }).data.state;

const forest = {
  name: "Forest", mana_cost: { type: "NoCost" },
  card_type: { supertypes: ["Basic"], core_types: ["Land"], subtypes: ["Forest"] },
  power: null, toughness: null, loyalty: null, defense: null, oracle_text: "({T}: Add {G}.)",
  abilities: [], triggers: [], static_abilities: [], replacements: [], keywords: [],
};

const LIBRARY = 10;

// A valid 1x1 transparent PNG, for every card image request the page makes.
const TINY_PNG = Buffer.from(
  "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mNk+A8AAQUBAScY42YAAAAASUVORK5CYII=",
  "base64",
);

// Minimal admitted scryfall-data catalog: the Forest face resolves to a real
// five-segment Scryfall URL whose image the route below serves offline.
const FOREST_IMAGE_URL = "https://cards.scryfall.io/normal/front/f/o/forest.png";
const forestEntry = {
  oracle_id: "forest-oracle",
  face_names: ["forest"],
  faces: [{
    normal: FOREST_IMAGE_URL,
    art_crop: "https://cards.scryfall.io/art_crop/front/f/o/forest.png",
    orientation: "portrait",
  }],
  layout: "normal",
  name: "Forest",
  mana_cost: "",
  cmc: 0,
  type_line: "Basic Land — Forest",
  colors: [],
  color_identity: ["G"],
  keywords: [],
};
const scryfallData = { forest: forestEntry };

function drawState(handSize: number, active: number, seats: number) {
  const objects: Record<number, unknown> = {};
  let next = 1;
  const add = (owner: number, zone: string) => {
    const id = next++;
    objects[id] = {
      id, card_id: id, owner, controller: owner, zone, tapped: false, face_down: false, flipped: false,
      transformed: false, damage_marked: 0, dealt_deathtouch_damage: false, attached_to: null, attachments: [],
      counters: {}, name: forest.name, base_name: forest.name, power: null, toughness: null, loyalty: null,
      card_types: forest.card_type, base_card_types: forest.card_type, mana_cost: forest.mana_cost,
      base_mana_cost: forest.mana_cost, keywords: [], abilities: [], trigger_definitions: [],
      replacement_definitions: [], static_definitions: [], color: [], base_power: null, base_toughness: null,
      base_keywords: [], base_color: [], timestamp: id, entered_battlefield_turn: null,
    };
    return id;
  };
  const players = Array.from({ length: seats }, (_, id) => ({
    ...native.players[0], id,
    hand: Array.from({ length: id === active ? handSize : 2 }, () => add(id, "Hand")),
    library: Array.from({ length: LIBRARY }, () => add(id, "Library")),
    graveyard: [],
  }));
  return {
    ...native, rng_seed: 1, turn_number: 3 + active, active_player: active, phase: "Upkeep",
    players, seat_order: players.map(({ id }) => id), objects, battlefield: [], stack: [], exile: [], command_zone: [],
    ...(seats > 2 && {
      format_config: {
        ...(native.format_config as object), format: "FreeForAll", min_players: 2, max_players: seats, team_based: false,
      },
    }),
    next_object_id: next, priority_player: 0, waiting_for: { type: "Priority", data: { player: 0 } },
  };
}

async function load(
  page: Page, handSize: number, active: number, preferences: Record<string, unknown> = {}, seats = 2,
) {
  await page.route("**/card-data.json", (route) => route.fulfill({ json: { forest } }));
  await page.route("**/scryfall-data.json", (route) => route.fulfill({ json: scryfallData }));
  await page.route("**/scryfall-sets.json", (route) => route.fulfill({ json: {} }));
  const fulfillImage = (route: Route) => route.fulfill({
    status: 200,
    body: TINY_PNG,
    headers: {
      "content-type": "image/png",
      "access-control-allow-origin": "*",
      "cache-control": "public, max-age=3600",
    },
  });
  await page.route(/^https:\/\/(?:cards|backs)\.scryfall\.io\//, fulfillImage);
  await page.route("**/*.jpg", fulfillImage);
  await page.route("**/*.jpeg", fulfillImage);
  await page.route("**/*.png", fulfillImage);
  await page.addInitScript((preferences) => {
    if (localStorage.getItem("phase-preferences") !== null) return;
    localStorage.setItem("phase-preferences", JSON.stringify({
      version: 42,
      state: {
        language: "en", priorityPassingMode: "FullControl", dismissedFlowHelpNudge: true,
        dismissedSandboxToolsNudge: true, dismissedReportCardNudge: true,
        multiplayerSplitLayoutNudgeDismissed: true, masterVolume: 0, sfxVolume: 0,
        musicVolume: 0, boardBackground: "none", nativeEngineEnabled: false, animationSpeedMultiplier: 1,
        cardAnimationStyle: "classic",
        logPanelLastChoice: "closed", ...preferences,
      },
    }));
  }, preferences);
  await page.goto("/");
  await page.getByRole("button", { name: "Load Game State", exact: true }).click();
  await page.getByRole("textbox").fill(JSON.stringify(drawState(handSize, active, seats)));
  await page.getByRole("button", { name: "Load", exact: true }).click();
  await page.mouse.move(10, 10);
}

/** Installs window.__drawProbe = [] and one DOM sample per frame. */
async function installProbe(page: Page) {
  await page.evaluate(() => {
    const probe: unknown[] = [];
    Object.assign(window, { __drawProbe: probe });
    const cardCanvas = document.querySelector<HTMLCanvasElement>("canvas[data-card-vfx]");
    let webgl2 = false;
    try {
      webgl2 = document.createElement("canvas").getContext("webgl2") !== null;
    } catch {
      webgl2 = false;
    }
    probe.push({
      kind: "env",
      t: performance.now(),
      webgl2,
      canvasCount: document.querySelectorAll("canvas[data-card-vfx]").length,
      canvasVisible: cardCanvas !== null && getComputedStyle(cardCanvas).visibility === "visible",
      canvasWidth: cardCanvas?.width ?? 0,
      canvasHeight: cardCanvas?.height ?? 0,
      layerState: cardCanvas?.getAttribute("data-card-vfx-state") ?? null,
    });
    const transformOf = (el: Element | null): { rotationDeg: number; scale: number } => {
      if (!el) return { rotationDeg: 0, scale: 1 };
      const transform = getComputedStyle(el).transform;
      if (!transform || transform === "none") return { rotationDeg: 0, scale: 1 };
      const matrix = new DOMMatrixReadOnly(transform);
      return {
        rotationDeg: (Math.atan2(matrix.b, matrix.a) * 180) / Math.PI,
        scale: Math.hypot(matrix.a, matrix.b),
      };
    };
    const sample = () => {
      const cards = Array.from(document.querySelectorAll<HTMLElement>("[data-hand-card]")).map((el) => {
        const rect = el.getBoundingClientRect();
        const style = getComputedStyle(el);
        const outer = transformOf(el);
        const inner = transformOf(el.querySelector("[data-draw-hand-card]"));
        return {
          id: el.getAttribute("data-object-id"),
          left: rect.left, top: rect.top, width: rect.width, height: rect.height,
          visibility: style.visibility, opacity: Number(style.opacity),
          rotationDeg: outer.rotationDeg, scale: outer.scale,
          innerRotationDeg: inner.rotationDeg, innerScale: inner.scale,
        };
      });
      const flights = Array.from(document.querySelectorAll<HTMLElement>("[data-hand-draw-flight]"));
      const canvas = document.querySelector<HTMLCanvasElement>("canvas[data-card-vfx]");
      probe.push({
        kind: "dom",
        t: performance.now(),
        cards,
        flights: flights.length,
        flightVisible: flights.some((flight) => getComputedStyle(flight).visibility === "visible"),
        glCanvasVisible: canvas !== null && getComputedStyle(canvas).visibility === "visible",
      });
      requestAnimationFrame(sample);
    };
    requestAnimationFrame(sample);
  });
}

/** Waits (bounded, never throwing) for the card VFX layer to report one of `wanted`. */
async function waitForCardVfxState(page: Page, wanted: readonly string[], timeout: number): Promise<string> {
  const readState = () => page.evaluate(() =>
    document.querySelector<HTMLCanvasElement>("canvas[data-card-vfx]")?.getAttribute("data-card-vfx-state") ?? "absent");
  try {
    await expect.poll(async () => wanted.includes(await readState()), {
      timeout,
      intervals: [100],
    }).toBe(true);
  } catch {
    // Timeout is recorded in the final layer state; the caller still measures.
  }
  return readState();
}

/** Waits (bounded, never throwing) for the hand to hold `count` cards. */
async function waitForHandCount(page: Page, count: number): Promise<number> {
  const countCards = () => page.evaluate(() => document.querySelectorAll("[data-hand-card]").length);
  try {
    await expect.poll(countCards, { timeout: 10_000, intervals: [100] }).toBe(count);
  } catch {
    // The final hand count is recorded in the env event.
  }
  return countCards();
}

/** Waits (bounded, never throwing) for Space to be able to pass priority. */
async function waitForPriorityReady(page: Page): Promise<boolean> {
  const button = page.getByRole("button", { name: /^(Pass Priority|Go to )/ });
  try {
    await expect(button).toBeEnabled({ timeout: 10_000 });
    return true;
  } catch {
    return false;
  }
}

/** Restores the target state in place through DebugPanel's production import path. */
async function restoreState(page: Page, state: unknown) {
  await page.keyboard.press("Backquote");
  const textarea = page.getByPlaceholder("Paste GameState JSON...");
  await expect(textarea).toBeVisible();
  await textarea.fill(JSON.stringify(state));
  await page.getByRole("button", { name: "Restore", exact: true }).click();
  await expect(page.getByText("State restored from import", { exact: true })).toBeVisible();
  await page.keyboard.press("Backquote");
  await expect(textarea).toBeHidden();
}

interface NetworkDiagnostics {
  failedRequests: { method: string; url: string; failure: string | null }[];
  responseErrors: { method: string; url: string; status: number }[];
  imageResponses: { url: string; status: number }[];
}

/** Records failed requests and image/data response statuses for the env event. */
function watchNetwork(page: Page): NetworkDiagnostics {
  const diagnostics: NetworkDiagnostics = {
    failedRequests: [],
    responseErrors: [],
    imageResponses: [],
  };
  const MAX_RECORDS = 200;
  page.on("requestfailed", (request) => {
    if (diagnostics.failedRequests.length >= MAX_RECORDS) return;
    diagnostics.failedRequests.push({
      method: request.method(),
      url: request.url(),
      failure: request.failure()?.errorText ?? null,
    });
  });
  page.on("response", (response) => {
    const url = response.url();
    const status = response.status();
    if (status >= 400 && diagnostics.responseErrors.length < MAX_RECORDS) {
      diagnostics.responseErrors.push({ method: response.request().method(), url, status });
    }
    if (/scryfall|\.(?:png|jpe?g|webp)(?:[?#]|$)/i.test(url)
        && diagnostics.imageResponses.length < MAX_RECORDS) {
      diagnostics.imageResponses.push({ url, status });
    }
  });
  return diagnostics;
}

/**
 * Stamps the env event with the whole run's network diagnostics, the final
 * layer state, and the hand's face-image snapshot. Never waits on hand faces.
 */
async function finalizeProbe(
  page: Page,
  probe: unknown[],
  diagnostics: NetworkDiagnostics,
  extra: Record<string, unknown>,
) {
  const final = await page.evaluate(() => {
    const canvas = document.querySelector<HTMLCanvasElement>("canvas[data-card-vfx]");
    const cards = Array.from(document.querySelectorAll("[data-hand-card]"));
    const images = cards.flatMap((card) =>
      Array.from(card.querySelectorAll<HTMLImageElement>("[data-hand-card-face] img")));
    let webgl2 = false;
    try {
      webgl2 = document.createElement("canvas").getContext("webgl2") !== null;
    } catch {
      webgl2 = false;
    }
    return {
      webgl2,
      canvasCount: document.querySelectorAll("canvas[data-card-vfx]").length,
      canvasWidth: canvas?.width ?? 0,
      canvasHeight: canvas?.height ?? 0,
      finalLayerState: canvas?.getAttribute("data-card-vfx-state") ?? "absent",
      finalCanvasVisible: canvas !== null && getComputedStyle(canvas).visibility === "visible",
      handCards: cards.length,
      handFaceImgCount: images.length,
      handFaceImages: images.slice(0, 32).map((image) => ({
        src: image.currentSrc || image.src,
        complete: image.complete,
        naturalWidth: image.naturalWidth,
        loading: image.loading,
      })),
    };
  });
  const existing = probe.find((entry): entry is Record<string, unknown> =>
    entry !== null && typeof entry === "object" && "kind" in entry && entry.kind === "env");
  const env = existing ?? {
    kind: "env",
    t: await page.evaluate(() => performance.now()),
    webgl2: final.webgl2,
    canvasCount: final.canvasCount,
    canvasVisible: final.finalCanvasVisible,
    canvasWidth: final.canvasWidth,
    canvasHeight: final.canvasHeight,
    layerState: final.finalLayerState,
  };
  if (!existing) probe.unshift(env);
  Object.assign(env, {
    ...extra,
    ...final,
    glRecorded: probe.some((entry) => hasKind(entry, ["gl"])),
    classicRecorded: probe.some((entry) => hasKind(entry, ["classic"])),
    failedRequests: diagnostics.failedRequests,
    responseErrors: diagnostics.responseErrors,
    imageResponses: diagnostics.imageResponses,
  });
}

/** Warms only the drawn card's face in the CORS mode the GL face loader requests. */
async function preloadFlightFace(page: Page) {
  await page.evaluate(async (src) => {
    const image = new Image();
    image.crossOrigin = "anonymous";
    const { promise, resolve } = Promise.withResolvers<void>();
    image.onload = () => resolve();
    image.onerror = () => resolve();
    setTimeout(resolve, 5_000);
    image.src = src;
    Object.assign(window, { __preloadFace: image });
    await promise;
    try {
      await image.decode();
    } catch {
      // A failed decode still surfaces as a Classic fallback in the probe.
    }
  }, FOREST_IMAGE_URL);
}

async function readProbe(page: Page): Promise<unknown[]> {
  return page.evaluate(() => {
    const value: unknown = Object.getOwnPropertyDescriptor(window, "__drawProbe")?.value;
    return Array.isArray(value) ? value : [];
  });
}

function hasKind(entry: unknown, kinds: readonly string[]): boolean {
  if (entry === null || typeof entry !== "object" || !("kind" in entry)) return false;
  const kind = entry.kind;
  return typeof kind === "string" && kinds.includes(kind);
}

/** Waits for the hand to hold `count` cards with no flight for 500 ms. */
async function waitForSettledDraw(page: Page, count: number) {
  await expect(page.locator("[data-hand-card]")).toHaveCount(count);
  let quietSince = 0;
  await expect.poll(async () => {
    const state = await page.evaluate(() => {
      const raw: unknown = Object.getOwnPropertyDescriptor(window, "__drawProbe")?.value;
      let last = 0;
      if (Array.isArray(raw)) {
        for (const entry of raw) {
          if (entry === null || typeof entry !== "object") continue;
          if (!("kind" in entry) || !("t" in entry)) continue;
          const { kind, t } = entry;
          if (typeof kind === "string" && typeof t === "number"
              && (kind === "gl" || kind === "classic" || kind === "release" || kind === "dispose")) {
            last = Math.max(last, t);
          }
        }
      }
      return {
        now: performance.now(),
        last,
        flights: document.querySelectorAll("[data-hand-draw-flight]").length,
      };
    });
    if (state.flights > 0) {
      quietSince = 0;
      return false;
    }
    if (quietSince === 0) quietSince = state.now;
    return state.now - Math.max(quietSince, state.last) >= 500;
  }, { timeout: 20_000, intervals: [50] }).toBe(true);
}

for (const [width, height, hand, style] of [
  [1920, 1080, 7, "webgl"],
  [1920, 1080, 2, "webgl"],
  [1366, 1024, 7, "webgl"],
  [1366, 1024, 2, "webgl"],
  [1920, 1080, 7, "classic"],
  [1920, 1080, 2, "classic"],
  [1366, 1024, 7, "classic"],
  [1366, 1024, 2, "classic"],
] as const) {
  const variant = `${style}-hand${hand}-${width}x${height}`;
  test(`draw handoff ${variant}`, async ({ page }, testInfo) => {
    const diagnostics = watchNetwork(page);
    await page.setViewportSize({ width, height });
    await load(page, hand, 0, { cardAnimationStyle: style, animationSpeedMultiplier: 1 });
    await expect(page.getByRole("button", { name: /^(Pass Priority|Go to )/ })).toBeEnabled();
    await expect(page.locator("[data-hand-card]")).toHaveCount(hand);
    let layerStateBeforeDraw: string | null = null;
    let handCountBeforeDraw: number | null = null;
    let spaceReady: boolean | null = null;
    let warmupError: string | null = null;
    if (style === "webgl") {
      // The layer presents its first effect as Classic while initializing
      // (CardVfxLayer.tsx present "idle"), so warm it with one throwaway draw,
      // wait for the scene to become ready, then restore the target state in
      // place and measure the next draw with the WebGL layer.
      await page.locator("canvas[data-card-vfx]").waitFor({ state: "attached", timeout: 5_000 }).catch(() => undefined);
      await page.keyboard.press("Space");
      await waitForSettledDraw(page, hand + 1).catch(() => undefined);
      await waitForCardVfxState(page, ["ready", "failed", "lost", "idle"], 25_000);
      await restoreState(page, drawState(hand, 0, 2)).catch((error: unknown) => {
        warmupError = error instanceof Error ? error.message : String(error);
      });
      handCountBeforeDraw = await waitForHandCount(page, hand);
      layerStateBeforeDraw = await waitForCardVfxState(page, ["ready"], 10_000);
      spaceReady = await waitForPriorityReady(page);
      // Only the drawn card's face matters to the GL flight; the hand's own
      // face images are lazy-loaded and are not a draw prerequisite.
      await preloadFlightFace(page).catch(() => undefined);
      await page.waitForTimeout(500);
    }
    await installProbe(page);
    await page.keyboard.press("Space");
    await waitForSettledDraw(page, hand + 1).catch(() => undefined);
    const probe = await readProbe(page);
    await finalizeProbe(page, probe, diagnostics, {
      layerStateBeforeDraw,
      handCountBeforeDraw,
      spaceReady,
      warmupError,
    });
    const out = testInfo.outputPath(`handoff-${variant}.json`);
    mkdirSync(dirname(out), { recursive: true });
    writeFileSync(out, JSON.stringify(probe));
    expect(probe.some((entry) => hasKind(entry, ["gl", "classic"])), "a draw flight was recorded (gl or classic)").toBe(true);
  });
}
