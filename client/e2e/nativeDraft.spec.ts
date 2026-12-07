import { spawn, type ChildProcess } from "node:child_process";
import { access, copyFile, mkdir, mkdtemp, open, readFile, rm, writeFile } from "node:fs/promises";
import { createServer } from "node:net";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { fileURLToPath } from "node:url";
import { gunzipSync } from "node:zlib";

import {
  expect,
  test,
  type Browser,
  type BrowserContext,
  type BrowserContextOptions,
  type Locator,
  type Page,
} from "@playwright/test";

/**
 * Native drafting from the pages, in a browser on the built client, against a
 * real phase-server: a pod hosted from the lobby's Host Draft on a dedicated
 * server, joined from its lobby listing in another browser context, started
 * once the server publishes every seat as filled, and drafted seat by seat
 * through the server; the guest's seat survives a reload and moves to a
 * second tab through the draft menu, and the tab it left can no longer act.
 * On a phone, the host fills the open seat with a bot and drafts against it.
 *
 * The server is the debug phase-server binary, started here on a free
 * loopback port with the development card fixture (`PHASE_DEV_FIXTURE=1`) and
 * a temporary data directory, and stopped afterwards. In CI the job builds it
 * in the background while the other specs run, so the hook below first waits
 * for that build's status file when one is named.
 *
 * The built client does not ship its generated data files, so each browser
 * context is served the files a deployment serves: `config.js` naming the
 * test server as the lobby's server, the set's booster pool (the same pool the
 * server is given), an empty set catalog, and a card database for the four
 * cards in play. Every request beyond loopback is refused.
 */

const SET_CODE = "TST";
const SET_NAME = "Proof Set";

interface CardInPlay {
  name: string;
  shards: string[];
  generic: number;
  subtypes: string[];
  power: string;
  toughness: string;
}

/** Four vanilla creatures from the server's MTGJSON fixture, as printed. */
const CARDS: CardInPlay[] = [
  { name: "Grizzly Bears", shards: ["Green"], generic: 1, subtypes: ["Bear"], power: "2", toughness: "2" },
  { name: "Savannah Lions", shards: ["White"], generic: 0, subtypes: ["Cat"], power: "2", toughness: "1" },
  { name: "Elite Vanguard", shards: ["White"], generic: 0, subtypes: ["Human", "Soldier"], power: "2", toughness: "1" },
  { name: "Glory Seeker", shards: ["White"], generic: 1, subtypes: ["Human", "Soldier"], power: "2", toughness: "2" },
];

/** The refusal the server sends for an action on a socket its seat has left. */
const SUPERSEDED_SOCKET_REASON = "This socket's draft session identity is no longer current";

/** The set's draft-pools.json entry: one booster of the four cards. */
function draftPools(): Record<string, unknown> {
  return {
    [SET_CODE.toLowerCase()]: {
      code: SET_CODE,
      name: SET_NAME,
      release_date: null,
      pack_variants: [{
        contents: [{ slot: "common", count: CARDS.length, choices: [{ sheet: "common", weight: 1 }] }],
        weight: 1,
      }],
      pack_variants_total_weight: 1,
      sheets: {
        common: {
          cards: CARDS.map((card, index) => ({
            name: card.name, set_code: SET_CODE, collector_number: String(index + 1), rarity: "common", weight: 1,
          })),
          total_weight: CARDS.length,
          foil: false,
          balance_colors: false,
        },
      },
      prints: [],
      basic_lands: [],
    },
  };
}

/** card-data.json for the cards in play. */
function cardDatabase(): Record<string, unknown> {
  return Object.fromEntries(CARDS.map((card) => [card.name.toLowerCase(), {
    name: card.name,
    mana_cost: { type: "Cost", shards: card.shards, generic: card.generic },
    card_type: { supertypes: [], core_types: ["Creature"], subtypes: card.subtypes },
    power: card.power,
    toughness: card.toughness,
    loyalty: null,
    defense: null,
    oracle_text: null,
    abilities: [],
    triggers: [],
    static_abilities: [],
    replacements: [],
    keywords: [],
    bracket_signals: { game_changer: false, mass_land_denial: false, extra_turn: false, efficient_tutor: false },
  }]));
}

// ── The server ─────────────────────────────────────────────────────────────

/** The longest the hook waits for the job's background build to report. */
const BUILD_WAIT_LIMIT_MS = 18 * 60_000;
const BUILD_LOG_TAIL_LINES = 40;
const READY_LIMIT_MS = 60_000;
const STOP_GRACE_MS = 10_000;

interface RunningServer {
  /** `host:port`, as a WebSocket URL's `host` reads it. */
  host: string;
  wsUrl: string;
  process: ChildProcess;
  log: string;
}

let server: RunningServer | null = null;
let serverDataDir: string | null = null;

function delay(ms: number): Promise<void> {
  return new Promise((resolve) => setTimeout(resolve, ms));
}

/** An error carrying the last lines of the build log, when the job names one. */
async function buildFailure(message: string): Promise<Error> {
  const logPath = process.env.PHASE_SERVER_BUILD_LOG;
  if (!logPath) return new Error(message);
  const text = await readFile(logPath, "utf8").catch(() => null);
  if (text === null) return new Error(`${message}\n(the build log ${logPath} could not be read)`);
  const tail = text.trimEnd().split("\n").slice(-BUILD_LOG_TAIL_LINES).join("\n");
  return new Error(`${message}\n--- last ${BUILD_LOG_TAIL_LINES} lines of ${logPath} ---\n${tail}`);
}

/**
 * When the job names a build status file, wait for the background build to
 * write its exit status there, and log how long the wait took.
 */
async function waitForServerBuild(): Promise<void> {
  const statusPath = process.env.PHASE_SERVER_BUILD_STATUS;
  if (!statusPath) return;
  const started = Date.now();
  for (;;) {
    const status = (await readFile(statusPath, "utf8").catch(() => "")).trim();
    if (status !== "") {
      if (status !== "0") throw await buildFailure(`phase-server build failed (exit ${status})`);
      console.log(`native draft spec: waited ${Math.round((Date.now() - started) / 1000)} s for the phase-server build`);
      return;
    }
    if (Date.now() - started > BUILD_WAIT_LIMIT_MS) {
      throw await buildFailure("phase-server build failed: no build status after 18 minutes");
    }
    await delay(1000);
  }
}

async function serverBinary(): Promise<string> {
  const binary = process.env.PHASE_SERVER_BIN
    ?? fileURLToPath(new URL("../../target/debug/phase-server", import.meta.url));
  await access(binary).catch(() => {
    throw new Error(
      `phase-server binary not found at ${binary}; build it with \`cargo build -p phase-server\`, or set PHASE_SERVER_BIN`,
    );
  });
  return binary;
}

/** A loopback port free at the moment of asking. */
function freePort(): Promise<number> {
  return new Promise((resolve, reject) => {
    const probe = createServer();
    probe.once("error", reject);
    probe.listen(0, "127.0.0.1", () => {
      const address = probe.address();
      const port = typeof address === "object" && address !== null ? address.port : 0;
      probe.close(() => (port > 0 ? resolve(port) : reject(new Error("no loopback port was assigned"))));
    });
  });
}

test.beforeAll(async () => {
  test.setTimeout(20 * 60_000);
  await waitForServerBuild();
  const binary = await serverBinary();

  const dataDir = await mkdtemp(join(tmpdir(), "phase-native-draft-"));
  serverDataDir = dataDir;
  await mkdir(join(dataDir, "mtgjson"));
  await copyFile(
    fileURLToPath(new URL("../../data/mtgjson/test_fixture.json", import.meta.url)),
    join(dataDir, "mtgjson", "test_fixture.json"),
  );
  await writeFile(join(dataDir, "draft-pools.json"), JSON.stringify(draftPools()));

  const baseURL = test.info().project.use.baseURL;
  if (!baseURL) throw new Error("the native draft project has no baseURL to admit as the server's origin");
  const port = await freePort();
  const outputDir = test.info().project.outputDir;
  await mkdir(outputDir, { recursive: true });
  const log = join(outputDir, `phase-server-${port}.log`);
  // The server writes its output straight to the log file, not through pipes
  // to this process: a server orphaned by a killed worker would find both pipes
  // broken, lose its stdin-close shutdown while logging it, and keep running.
  const logFile = await open(log, "w");
  let child: ChildProcess;
  try {
    child = spawn(binary, [
      "--bind", "127.0.0.1",
      "--port", String(port),
      "--data-dir", dataDir,
      "--no-data-download",
      "--allowed-origin", new URL(baseURL).origin,
      "--exit-on-stdin-close",
    ], { env: { ...process.env, PHASE_DEV_FIXTURE: "1" }, stdio: ["pipe", logFile.fd, logFile.fd] });
  } finally {
    await logFile.close();
  }
  server = { host: `127.0.0.1:${port}`, wsUrl: `ws://127.0.0.1:${port}/ws`, process: child, log };

  const started = Date.now();
  for (;;) {
    if (child.exitCode !== null || child.signalCode !== null) {
      throw new Error(`phase-server exited before it was ready; log: ${log}`);
    }
    const body = await fetch(`http://127.0.0.1:${port}/health`)
      .then((response) => (response.ok ? response.text() : ""))
      .catch(() => "");
    if (body.trim() === "ok") break;
    if (Date.now() - started > READY_LIMIT_MS) {
      throw new Error(`phase-server was not ready within 60 s; log: ${log}`);
    }
    await delay(250);
  }
});

test.afterEach(async () => {
  const info = test.info();
  if (server !== null && info.status !== info.expectedStatus) {
    await info.attach("phase-server.log", { path: server.log });
  }
});

test.afterAll(async () => {
  const child = server?.process;
  if (child && child.exitCode === null && child.signalCode === null) {
    const exited = new Promise<void>((resolve) => child.once("exit", () => resolve()));
    child.kill("SIGTERM");
    const stopped = await Promise.race([exited.then(() => true), delay(STOP_GRACE_MS).then(() => false)]);
    if (!stopped) {
      child.kill("SIGKILL");
      await exited;
    }
  }
  server = null;
  if (serverDataDir !== null) await rm(serverDataDir, { recursive: true, force: true });
  serverDataDir = null;
});

// ── The browser ────────────────────────────────────────────────────────────

function runningServer(): RunningServer {
  if (server === null) throw new Error("phase-server is not running");
  return server;
}

/**
 * A player's browser context. Playwright runs the last-registered matching
 * route first, so the data files are answered before the loopback guard.
 */
async function playerContext(browser: Browser, options: BrowserContextOptions = {}): Promise<BrowserContext> {
  const { host, wsUrl } = runningServer();
  const context = await browser.newContext(options);
  await context.route(
    (url) => url.hostname !== "127.0.0.1" && url.hostname !== "localhost",
    (route) => route.abort(),
  );
  // The client also dials the built-in official lobby; only the test server answers.
  await context.routeWebSocket((url) => url.host !== host, (socket) => socket.close());
  await context.route("**/config.js", (route) => route.fulfill({
    contentType: "application/javascript",
    body: `window.__PHASE_CONFIG__ = { multiplayerServerUrl: ${JSON.stringify(wsUrl)} };`,
  }));
  await context.route("**/draft-pools.json", (route) => route.fulfill({ json: draftPools() }));
  await context.route("**/scryfall-sets.json", (route) => route.fulfill({ json: {} }));
  await context.route("**/card-data.json", (route) => route.fulfill({ json: cardDatabase() }));
  return context;
}

/**
 * The text of a WebSocket frame. A binary frame is the client's envelope: a
 * format byte, then UTF-8 JSON (0) or gzipped UTF-8 JSON (1).
 */
function decodeFrame(payload: string | Buffer): string {
  if (typeof payload === "string") return payload;
  const body = payload.subarray(1);
  switch (payload[0]) {
    case 0:
      return body.toString("utf8");
    case 1:
      return gunzipSync(body).toString("utf8");
    default:
      return `(a frame in an unknown format: ${payload[0]})`;
  }
}

/** Every frame the page's sockets receive, decoded, from its next navigation on. */
function recordReceivedFrames(page: Page): string[] {
  const frames: string[] = [];
  page.on("websocket", (socket) => {
    socket.on("framereceived", (frame) => frames.push(decodeFrame(frame.payload)));
  });
  return frames;
}

function isRecord(value: unknown): value is Record<string, unknown> {
  return typeof value === "object" && value !== null;
}

/** The reasons of the draft command refusals among the frames. */
function draftRefusalReasons(frames: readonly string[]): string[] {
  const reasons: string[] = [];
  for (const frame of frames) {
    let message: unknown;
    try {
      message = JSON.parse(frame);
    } catch {
      continue;
    }
    if (!isRecord(message) || message.type !== "DraftCommandRefused" || !isRecord(message.data)) continue;
    const refusal = message.data.refusal;
    if (isRecord(refusal) && isRecord(refusal.data) && typeof refusal.data.reason === "string") {
      reasons.push(refusal.data.reason);
    }
  }
  return reasons;
}

/**
 * The toolbar's position label, matched whole. The queue line follows it in
 * the toolbar's text, so a substring match would take "Pack 1 Pick 1" for
 * "Pack 1 Pick 12 packs in your queue".
 */
function position(page: Page, text: string): Locator {
  return page.locator("[data-pack-toolbar]").getByText(text, { exact: true });
}

function queue(page: Page): Locator {
  return page.locator("[data-pack-queue]");
}

/** Select the first card of the pack on show and confirm it. */
async function pickFirstCard(page: Page): Promise<void> {
  await page.locator("[data-pack-card-activation]").first().click();
  await page.getByRole("button", { name: "Confirm Pick", exact: true }).click();
}

/** Dismiss the draft's introduction, shown after Start and after every load. */
async function startDrafting(page: Page): Promise<void> {
  await page.getByRole("button", { name: "Start Drafting", exact: true }).click();
}

/** In Host Game's form, choose the dedicated server, then return to the lobby. */
async function chooseDedicatedServer(page: Page): Promise<void> {
  await page.goto("/multiplayer");
  await page.getByRole("button", { name: "Host Game", exact: true }).click();
  const whoHosts = page.getByRole("group", { name: "Who hosts?" });
  const dedicated = whoHosts.getByRole("button", { name: "Dedicated server", exact: true });
  await expect(dedicated).toBeEnabled();
  await dedicated.click();
  await expect(dedicated).toHaveAttribute("aria-pressed", "true");
  await page.locator("form").filter({ has: whoHosts }).getByRole("button", { name: "Back", exact: true }).click();
}

/** Host Draft, then create a two-seat pod of the set as "Ada". */
async function hostTwoSeatPod(page: Page): Promise<void> {
  await page.getByRole("button", { name: "Host Draft", exact: true }).click();
  await expect(page).toHaveURL(/\/draft-pod\?entry=native$/);
  await page.getByRole("button", { name: /^Host a Pod/ }).click();
  await page.getByPlaceholder("Enter your name...", { exact: true }).fill("Ada");
  await page.getByRole("button", { name: "Pod Size", exact: true }).click();
  await page.getByRole("option", { name: "2 players", exact: true }).click();
  await page.getByRole("button", { name: `Add a pack of ${SET_NAME}`, exact: true }).click();
  await page.getByRole("button", { name: "Create Pod", exact: true }).click();
  await expect(page.getByRole("heading", { name: "Draft Pod Lobby" })).toBeVisible();
}

test("a pod hosted from the lobby and joined from its listing drafts through the server, seat by seat", async ({ browser }) => {
  const hostContext = await playerContext(browser);
  const guestContext = await playerContext(browser);
  try {
    const host = await hostContext.newPage();
    const guest = await guestContext.newPage();
    const guestFrames = recordReceivedFrames(guest);

    // The host's lobby shows the server's published seats before Start is read.
    await chooseDedicatedServer(host);
    await hostTwoSeatPod(host);
    await expect(host.getByText("1 / 2 seats filled", { exact: true })).toBeVisible();
    const start = host.getByRole("button", { name: "Start Draft", exact: true });
    await expect(start).toBeDisabled();
    await expect(host.getByRole("button", { name: "Replace Seat 2 with Bot", exact: true })).toBeVisible();

    // The guest, with no stored name, finds the pod as the server lists it.
    await guest.goto("/multiplayer");
    const row = guest.getByRole("button").filter({ hasText: "Ada" }).filter({ hasText: SET_CODE });
    await expect(row).toHaveCount(1);
    await row.click();
    await expect(guest).toHaveURL(/\/draft-pod\?entry=native$/);
    await expect(guest.getByText("Waiting for host to start the draft...", { exact: true })).toBeVisible();

    // The server publishes the join to the host, and only then may the pod start.
    await expect(host.getByText("2 / 2 seats filled", { exact: true })).toBeVisible();
    await expect(host.getByText("Player", { exact: true })).toBeVisible();
    await expect(start).toBeEnabled();
    await start.click();
    for (const page of [host, guest]) {
      await startDrafting(page);
      await expect(position(page, "Pack 1 Pick 1")).toBeVisible();
      await expect(queue(page)).toHaveText("1 pack in your queue");
    }
    await expect(host.getByRole("button", { name: "Pause Draft", exact: true })).toBeVisible();

    // The host's remainder joins the back of the guest's queue; the guest's head stays.
    await pickFirstCard(host);
    await expect(queue(guest)).toHaveText("2 packs in your queue");
    await expect(position(guest, "Pack 1 Pick 1")).toBeVisible();

    // A reload returns the same seat and queue.
    await guest.reload();
    await startDrafting(guest);
    await expect(position(guest, "Pack 1 Pick 1")).toBeVisible();
    await expect(queue(guest)).toHaveText("2 packs in your queue");

    // The guest's pick after the reload reaches the host.
    await pickFirstCard(guest);
    await expect(position(host, "Pack 1 Pick 2")).toBeVisible();
    await expect(queue(host)).toHaveText("1 pack in your queue");
    await expect(position(guest, "Pack 1 Pick 2")).toBeVisible();
    await expect(queue(guest)).toHaveText("1 pack in your queue");

    // A second tab takes the guest's seat from the draft menu.
    const second = await guestContext.newPage();
    await second.goto("/draft");
    await expect(second.getByText("Server Draft in Progress", { exact: true })).toBeVisible();
    // The whole seat card is the control; its call to action reads "Reconnect".
    await second.getByRole("button").filter({ hasText: "Reconnect" }).click();
    await expect(second).toHaveURL(/\/draft-pod\?entry=native$/);
    await startDrafting(second);
    await expect(position(second, "Pack 1 Pick 2")).toBeVisible();
    await expect(queue(second)).toHaveText("1 pack in your queue");

    // The tab it left still shows the pack, but the server refuses its pick...
    const framesBeforePick = guestFrames.length;
    await pickFirstCard(guest);
    await expect
      .poll(() => draftRefusalReasons(guestFrames.slice(framesBeforePick)))
      .toContain(SUPERSEDED_SOCKET_REASON);
    await expect(queue(host)).toHaveText("1 pack in your queue");

    // ...while the current tab's pick lands.
    await pickFirstCard(second);
    await expect(queue(host)).toHaveText("2 packs in your queue");
  } finally {
    await hostContext.close();
    await guestContext.close();
  }
});

test("a host fills the open seat with a bot and drafts against it at once", async ({ browser }) => {
  const context = await playerContext(browser, {
    viewport: { width: 390, height: 844 },
    isMobile: true,
    hasTouch: true,
  });
  try {
    const host = await context.newPage();
    await chooseDedicatedServer(host);
    await hostTwoSeatPod(host);
    await expect(host.getByText("1 / 2 seats filled", { exact: true })).toBeVisible();
    const start = host.getByRole("button", { name: "Start Draft", exact: true });
    await expect(start).toBeDisabled();

    const replace = host.getByRole("button", { name: "Replace Seat 2 with Bot", exact: true });
    await expect(replace).toBeInViewport();
    await replace.click();
    await expect(host.getByLabel("Bot", { exact: true })).toBeVisible();
    await expect(replace).toHaveCount(0);
    await expect(host.getByText("2 / 2 seats filled", { exact: true })).toBeVisible();
    await expect(start).toBeEnabled();
    await start.click();

    // The bot picks as soon as it holds a pack and passes the rest back.
    await startDrafting(host);
    await expect(position(host, "Pack 1 Pick 1")).toBeVisible();
    await expect(queue(host)).toHaveText("2 packs in your queue");

    // On a phone a pick is a touch on the card, then the pick dock's Deck.
    const card = host.locator("[data-pack-card-activation]").first();
    await card.tap();
    await expect(card).toHaveAttribute("aria-pressed", "true");
    const toDeck = host.locator("[data-mobile-deck-action]");
    await expect(toDeck).toHaveText("Deck");
    await expect(toDeck).toBeEnabled();
    await expect(toDeck).toBeInViewport();
    await toDeck.click();
    await expect(position(host, "Pack 1 Pick 2")).toBeVisible();
    await expect(queue(host)).toHaveText("2 packs in your queue");
  } finally {
    await context.close();
  }
});
