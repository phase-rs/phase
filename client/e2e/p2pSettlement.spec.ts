import { expect, test } from "@playwright/test";

// No app imports: e2e belongs to tsconfig.node.json (no DOM library). The
// separate built entry owns browser types, production adapters and real WASM.
const BOLT_TEXT = "Lightning Bolt deals 3 damage to any target.";
const commonFace = {
  power: null, toughness: null, loyalty: null, defense: null,
  triggers: [], static_abilities: [], replacements: [], keywords: [],
  bracket_signals: { game_changer: false, mass_land_denial: false, extra_turn: false, efficient_tutor: false },
};
const cardDatabase = {
  mountain: {
    ...commonFace,
    name: "Mountain",
    mana_cost: { type: "NoCost" },
    card_type: { supertypes: ["Basic"], core_types: ["Land"], subtypes: ["Mountain"] },
    oracle_text: "({T}: Add {R}.)",
    legalities: { standard: "legal" },
    abilities: [],
  },
  "lightning bolt": {
    ...commonFace,
    name: "Lightning Bolt",
    mana_cost: { type: "Cost", shards: ["Red"], generic: 0 },
    card_type: { supertypes: [], core_types: ["Instant"], subtypes: [] },
    oracle_text: BOLT_TEXT,
    abilities: [{ kind: "Spell", effect: { type: "DealDamage", amount: { type: "Fixed", value: 3 }, target: { type: "Any" } } }],
  },
  "flame rift": {
    ...commonFace,
    name: "Flame Rift",
    mana_cost: { type: "Cost", shards: ["Red"], generic: 1 },
    card_type: { supertypes: [], core_types: ["Sorcery"], subtypes: [] },
    oracle_text: "Flame Rift deals 4 damage to each player.",
    abilities: [{ kind: "Spell", effect: {
      type: "DamageEachPlayer", amount: { type: "Fixed", value: 4 }, player_filter: { type: "All" },
    } }],
  },
  "tune the narrative": {
    ...commonFace,
    name: "Tune the Narrative",
    mana_cost: { type: "Cost", shards: ["Blue"], generic: 0 },
    card_type: { supertypes: [], core_types: ["Instant"], subtypes: [] },
    oracle_text: "Draw a card. You get {E}{E} (two energy counters).",
    abilities: [{
      kind: "Spell",
      effect: { type: "Draw", count: { type: "Fixed", value: 1 }, target: { type: "Controller" } },
      sub_ability: { kind: "Spell", effect: { type: "GainEnergy", amount: { type: "Fixed", value: 2 } } },
    }],
  },
};

const proofUrl = "http://127.0.0.1:4174/p2p-settlement-proof.html";

for (const { failure, result } of [
  { failure: "engine", result: "shows the exact engine refusal on setup" },
  { failure: "storage", result: "shows the read refusal on setup and resumes after Back" },
  { failure: "card-data", result: "shows the localized cold card-data refusal on setup" },
] as const) {
  test(`local resume ${result}`, async ({ page }) => {
    let servedCardDatabase = false;
    await page.route("**/card-data.json", (route) => {
      if (failure === "card-data" && servedCardDatabase) return route.fulfill({ status: 503 });
      servedCardDatabase = true;
      return route.fulfill({ json: cardDatabase });
    });
    await page.goto(proofUrl);
    await page.waitForFunction(() => Reflect.has(globalThis, "openLocalResumeProof"));
    const invalidAbilityKey = "unrecognized ability record ".repeat(16).trim();
    await page.evaluate(async ({ failure, invalidAbilityKey }) => {
      await Reflect.get(globalThis, "openLocalResumeProof")(failure, invalidAbilityKey);
    }, { failure, invalidAbilityKey });
    await page.getByRole("button", { name: "Resume saved game", exact: true }).press("Enter");

    await expect(page).toHaveURL("http://127.0.0.1:4174/setup");
    const expected = failure === "engine"
      ? `Could not restore saved game: Failed to deserialize GameState: invalid ability usage key: ${invalidAbilityKey}`
      : failure === "card-data"
        ? "このゲームの復元に必要なカードデータを読み込めませんでした。"
        : "The saved game could not be read.";
    await expect(page.getByText(expected, { exact: true })).toBeVisible();
    const announced = page.getByRole("alert").filter({ hasText: expected });
    await expect(announced).toBeVisible();
    await expect(announced).toHaveText(expected);
    await expect(page.getByRole("alertdialog")).toHaveCount(0);
    await expect(page.getByRole("button", { name: "Retry" })).toHaveCount(0);
    await expect(page.getByRole("button", { name: "Game menu", includeHidden: true })).toHaveCount(0);

    expect(await page.evaluate(() => Reflect.get(globalThis, "retainedLocalResumeProof")())).toMatchObject({
      save: true, checkpoints: true, otherSave: true, newGames: 0, gameId: null,
      boardPublished: false, historyLength: 0, turnCheckpoints: 0,
    });
    if (failure !== "storage") return;

    await page.evaluate(() => Reflect.get(globalThis, "restoreLocalResumeReads")());
    await page.goBack();
    await expect(page).toHaveURL("http://127.0.0.1:4174/game/settlement-local-save?mode=local");
    await expect.poll(() => page.evaluate(() => Reflect.get(globalThis, "inspectLocalResumeProof")())).toMatchObject({
      gameId: "settlement-local-save", life: 17, newGames: 0, boardPublished: true, turnCheckpoints: 1,
    });
    await expect(page.getByText("The saved game could not be read.", { exact: true })).toHaveCount(0);
    await expect(page.getByRole("button", { name: "Game menu" })).toBeVisible();
  });
}

test("a repeated resume refusal lets the second Back leave the game", async ({ page }) => {
  await page.route("**/card-data.json", (route) => route.fulfill({ json: cardDatabase }));
  await page.goto(proofUrl);
  await page.waitForFunction(() => Reflect.has(globalThis, "openLocalResumeProof"));
  const invalidAbilityKey = "unrecognized ability record ".repeat(16).trim();
  await page.evaluate(async (key) => {
    await Reflect.get(globalThis, "openLocalResumeProof")("engine", key);
  }, invalidAbilityKey);
  await page.getByRole("button", { name: "Resume saved game", exact: true }).click();

  const expected = `Could not restore saved game: Failed to deserialize GameState: invalid ability usage key: ${invalidAbilityKey}`;
  const refusal = page.getByText(expected, { exact: true });
  await expect(page).toHaveURL("http://127.0.0.1:4174/setup");
  await expect(refusal).toBeVisible();
  expect(await page.evaluate(() => Reflect.get(globalThis, "retainedLocalResumeProof")())).toMatchObject({
    save: true, checkpoints: true, otherSave: true, newGames: 0, gameId: null,
    boardPublished: false, historyLength: 0, turnCheckpoints: 0,
  });

  // The URL and the reason look the same after the retry; the history entry is a new one.
  const refusedEntry = await page.evaluate(() => history.state.key as string);
  await page.goBack();
  await expect.poll(() => page.evaluate((key) =>
    location.pathname === "/setup" && history.state.key !== key, refusedEntry)).toBe(true);
  await expect(refusal).toBeVisible();

  await page.goBack();
  await expect(page).toHaveURL("http://127.0.0.1:4174/");
  await expect(page.getByRole("heading", { name: "Home" })).toBeVisible();
});

test("each setup history entry shows and clears its own resume refusal", async ({ page }) => {
  await page.route("**/card-data.json", (route) => route.fulfill({ json: cardDatabase }));
  await page.goto(proofUrl);
  await page.waitForFunction(() => Reflect.has(globalThis, "openLocalResumeProof"));
  await page.evaluate(async () => {
    await Reflect.get(globalThis, "openLocalResumeProof")("engine", "unrecognized ability record");
  });
  await page.getByRole("button", { name: "Resume saved game", exact: true }).click();

  const first = page.getByText(
    "Could not restore saved game: Failed to deserialize GameState: invalid ability usage key: unrecognized ability record",
    { exact: true },
  );
  const second = page.getByText("The saved game could not be read.", { exact: true });
  await expect(first).toBeVisible();

  // Back retries the game, which now fails for another reason.
  await page.evaluate(() => Reflect.get(globalThis, "failLocalResumeReads")());
  await page.goBack();
  await expect(page).toHaveURL("http://127.0.0.1:4174/setup");
  await expect(second).toBeVisible();
  await expect(first).toHaveCount(0);

  // Between two setup entries the page stays: an edit survives both ways.
  const startingLife = page.getByLabel("Starting Life");
  await startingLife.fill("33");
  await startingLife.press("Tab");
  await page.goForward();
  await expect(first).toBeVisible();
  await expect(second).toHaveCount(0);
  await expect(startingLife).toHaveValue("33");
  await page.goBack();
  await expect(second).toBeVisible();
  await expect(first).toHaveCount(0);
  await expect(startingLife).toHaveValue("33");

  // An open picker stays open across them, as it does on main.
  const format = page.getByRole("button", { name: /^Format:/, includeHidden: true });
  await format.click();
  await expect(format).toHaveAttribute("aria-expanded", "true");
  await page.goForward();
  await expect(first).toBeVisible();
  await expect(format).toHaveAttribute("aria-expanded", "true");
  await page.keyboard.press("Escape");
  await expect(format).toHaveAttribute("aria-expanded", "false");
  await expect(page.getByRole("dialog")).toHaveCount(0);
  await expect(first).toBeVisible();

  // Choosing a format hides this entry's reason until the page is left.
  await page.getByRole("button", { name: /^Format:/ }).click();
  await page.getByRole("dialog").getByRole("button", { name: /^Standard/ }).click();
  await expect(first).toHaveCount(0);
  await page.goBack();
  await expect(second).toBeVisible();
  await page.goForward();
  await expect(first).toBeVisible();

  // Play opens this page again: the reason goes and what was edited stays.
  await startingLife.fill("33");
  await startingLife.press("Tab");
  await page.getByRole("link", { name: "Play", exact: true }).first().click();
  await expect(first).toHaveCount(0);
  await expect(startingLife).toHaveValue("33");
});

test("a Home import whose saved game cannot be read back leaves the worker free to host", async ({ page }) => {
  // A phone shares one engine worker between the app and a hosted game.
  await page.addInitScript(() => {
    Object.defineProperty(Reflect.get(globalThis, "navigator"), "userAgent", { value: "Android Mobile" });
  });
  await page.route("**/card-data.json", (route) => route.fulfill({ json: cardDatabase }));
  await page.goto(proofUrl);
  await page.waitForFunction(() => Reflect.has(globalThis, "openHomeImportProof"));
  const save = await page.evaluate(() => Reflect.get(globalThis, "openHomeImportProof")() as Promise<string>);
  await page.getByRole("button", { name: "Load Game State" }).click();
  await page.getByPlaceholder("Paste GameState JSON…").fill(save);
  await page.getByRole("button", { name: "Load", exact: true }).click();

  await expect(page).toHaveURL("http://127.0.0.1:4174/setup");
  await expect(page.getByText("The saved game could not be read.", { exact: true })).toBeVisible();
  expect(await page.evaluate(() => Reflect.get(globalThis, "importedSaveSurvives")())).toBe(true);
  expect(await page.evaluate(() => Reflect.get(globalThis, "startHostAfterContinuationRefusal")())).toMatchObject({
    sharedAdapter: true, sharedWorker: true, installed: true, error: "",
  });
});

test("local continuation refusal shows on setup, keeps the save, and the same deck starts a normal launch", async ({ page }) => {
  await page.route("**/card-data.json", (route) => route.fulfill({ json: cardDatabase }));
  await page.goto(proofUrl);
  await page.waitForFunction(() => Reflect.has(globalThis, "openLocalResumeProof"));
  const invalidAbilityKey = "unrecognized ability record ".repeat(16).trim();
  await page.evaluate(async (key) => {
    await Reflect.get(globalThis, "openLocalResumeProof")("continuation", key);
  }, invalidAbilityKey);
  await page.getByRole("button", { name: "Resume saved game", exact: true }).click();

  await expect(page).toHaveURL("http://127.0.0.1:4174/setup");
  await expect(page.getByText(
    "Could not restore saved game: Player-resource change is not representable for player PlayerId(0)",
    { exact: true },
  )).toBeVisible();
  await expect(page.getByRole("alertdialog")).toHaveCount(0);
  await expect(page.getByRole("button", { name: "Retry" })).toHaveCount(0);
  await expect(page.getByRole("button", { name: "Game menu", includeHidden: true })).toHaveCount(0);
  expect(await page.evaluate(() => Reflect.get(globalThis, "retainedLocalResumeProof")())).toMatchObject({
    save: true, checkpoints: true, otherSave: true, newGames: 0, gameId: null,
    boardPublished: false, historyLength: 0, turnCheckpoints: 0,
  });

  // The same deck then starts a normal game from this page.
  await page.getByRole("button", { name: /^Format:/ }).click();
  await page.getByRole("dialog").getByRole("button", { name: /^Standard/ }).click();
  await page.getByRole("button", { name: /^Start Match/ }).click();
  await expect(page).toHaveURL(/\/game\/[0-9a-f-]{36}\?/);
  const startedGameId = new URL(page.url()).pathname.split("/").pop();
  await expect.poll(() => page.evaluate(() => Reflect.get(globalThis, "inspectLocalResumeProof")())).toMatchObject({
    gameId: startedGameId, boardPublished: true, newGames: 1,
  });
  await expect(page.getByRole("button", { name: "Game menu" })).toBeVisible();
  expect(await page.evaluate(() => Reflect.get(globalThis, "retainedLocalResumeProof")())).toMatchObject({
    save: true, checkpoints: true, otherSave: true,
  });
});

for (const { kind, result } of [
  { kind: "start", result: "start a P2P host" },
  { kind: "resume", result: "resume a P2P host" },
] as const) {
  test(`a refused local continuation still lets the shared worker ${result}`, async ({ page }) => {
    await page.addInitScript(() => {
      Object.defineProperty(Reflect.get(globalThis, "navigator"), "userAgent", { value: "Android Mobile" });
    });
    await page.route("**/card-data.json", (route) => route.fulfill({ json: cardDatabase }));
    await page.goto(proofUrl);
    await page.waitForFunction(() => Reflect.has(globalThis, "openLocalResumeProof"));
    const invalidAbilityKey = "unrecognized ability record ".repeat(16).trim();
    await page.evaluate(async (key) => {
      await Reflect.get(globalThis, "openLocalResumeProof")("continuation", key);
    }, invalidAbilityKey);
    await page.getByRole("button", { name: "Resume saved game", exact: true }).click();

    await expect(page).toHaveURL("http://127.0.0.1:4174/setup");
    await expect(page.getByText(
      "Could not restore saved game: Player-resource change is not representable for player PlayerId(0)",
      { exact: true },
    )).toBeVisible();
    expect(await page.evaluate(() => Reflect.get(globalThis, "retainedLocalResumeProof")())).toMatchObject({
      save: true, checkpoints: true, otherSave: true, newGames: 0, gameId: null,
      boardPublished: false, historyLength: 0, turnCheckpoints: 0,
    });

    const report = await page.evaluate(async (hostKind) => await Reflect.get(globalThis, hostKind === "start"
      ? "startHostAfterContinuationRefusal" : "resumeHostAfterContinuationRefusal")(), kind) as {
      kind: string;
      sharedAdapter: boolean;
      sharedWorker: boolean;
      installed: boolean;
      waitingFor: string;
      error: string;
    };
    expect(report).toMatchObject({
      kind, sharedAdapter: true, sharedWorker: true, installed: true, error: "",
    });
    expect(report.waitingFor).not.toBe("");
    expect(await page.evaluate(() => Reflect.get(globalThis, "retainedLocalResumeProof")())).toMatchObject({
      save: true, checkpoints: true, otherSave: true,
    });
  });
}

for (const { title, failure, viewport, unbrokenKey } of [
  { title: "local resume refusal sits at the top of setup at 390x844", failure: "continuation", viewport: { width: 390, height: 844 }, unbrokenKey: false },
  { title: "local resume refusal sits at the top of setup at 1280x720", failure: "continuation", viewport: { width: 1280, height: 720 }, unbrokenKey: false },
  { title: "local resume long engine refusal sits at the top of setup at 390x844", failure: "engine", viewport: { width: 390, height: 844 }, unbrokenKey: true },
] as const) {
  test(title, async ({ page }) => {
    await page.setViewportSize(viewport);
    await page.route("**/card-data.json", (route) => route.fulfill({ json: cardDatabase }));
    await page.goto(proofUrl);
    await page.waitForFunction(() => Reflect.has(globalThis, "openLocalResumeProof"));
    const invalidAbilityKey = unbrokenKey
      ? "unrecognizedabilityrecord".repeat(16)
      : "unrecognized ability record ".repeat(16).trim();
    await page.evaluate(async ({ failure, invalidAbilityKey }) => {
      await Reflect.get(globalThis, "openLocalResumeProof")(failure, invalidAbilityKey);
    }, { failure, invalidAbilityKey });
    await page.getByRole("button", { name: "Resume saved game", exact: true }).click();

    await expect(page).toHaveURL("http://127.0.0.1:4174/setup");
    const expected = failure === "engine"
      ? `Could not restore saved game: Failed to deserialize GameState: invalid ability usage key: ${invalidAbilityKey}`
      : "Could not restore saved game: Player-resource change is not representable for player PlayerId(0)";
    const banner = page.getByText(expected, { exact: true });
    await expect(banner).toBeVisible();
    const bannerBox = (await banner.boundingBox())!;
    const startBox = (await page.getByRole("button", { name: /^Start Match/ }).boundingBox())!;
    expect.soft(bannerBox.y + bannerBox.height).toBeLessThanOrEqual(startBox.y);
    await expect.soft(banner).toBeInViewport({ ratio: 1 });
    if (unbrokenKey) {
      expect(await banner.evaluate((el) => el.scrollWidth <= el.clientWidth)).toBe(true);
      expect(bannerBox.x + bannerBox.width).toBeLessThanOrEqual(viewport.width);
    }
  });
}

test("an inferred-local Rematch skips a failing read and a marker-preserving revisit still refuses", async ({ page }) => {
  await page.route("**/card-data.json", (route) => route.fulfill({ json: cardDatabase }));
  await page.goto(proofUrl);
  await page.waitForFunction(() => Reflect.has(globalThis, "openLocalRematchReadProof"));
  const rematch = await page.evaluate(async () => await Reflect.get(globalThis, "openLocalRematchReadProof")()) as {
    rematchId: string | null;
    rematchUrl: string;
    rematchNewGames: number;
    rematchGameReads: number;
    rematchCheckpointReads: number;
    rematchRefused: boolean;
    rematchMarker: string | null;
    rematchSearchHasMode: boolean;
    rematchLife: number | null;
  };
  expect(rematch.rematchId).toEqual(expect.any(String));
  expect(rematch).toMatchObject({
    rematchNewGames: 1,
    rematchGameReads: 0,
    rematchCheckpointReads: 0,
    rematchRefused: false,
    rematchSearchHasMode: false,
    rematchLife: 20,
  });
  expect(rematch.rematchMarker).toBe(rematch.rematchId);
  expect(rematch.rematchUrl.startsWith(`/game/${rematch.rematchId}?`)).toBe(true);
  await expect(page).toHaveURL((url) =>
    url.pathname === `/game/${rematch.rematchId}` && !url.searchParams.has("mode") && url.searchParams.get("format") === "Standard");
  await expect(page.getByRole("button", { name: "Game menu" })).toBeVisible();

  const revisit = await page.evaluate(async () => await Reflect.get(globalThis, "revisitLocalRematchProof")()) as {
    revisitMarker: string | null;
    markerBeforeUnmount: string | null;
    revisitGameReads: number;
    revisitCheckpointReads: number;
    revisitRefused: boolean;
    revisitNewGames: number;
    revisitGameId: string | null;
    revisitLife: number | null;
    revisitBoardPublished: boolean;
    revisitTurnCheckpoints: number;
    revisitHistoryLength: number;
    revisitSetupPath: string;
    revisitSetupError: string | null;
    revisitSaveUnchanged: boolean;
    revisitCheckpointsUnchanged: boolean;
  };
  expect(revisit).toMatchObject({
    revisitMarker: rematch.rematchId,
    markerBeforeUnmount: rematch.rematchId,
    revisitRefused: true,
    revisitNewGames: 0,
    revisitGameId: null,
    revisitLife: null,
    revisitBoardPublished: false,
    revisitTurnCheckpoints: 0,
    revisitHistoryLength: 0,
    revisitSetupPath: "/setup",
    revisitSetupError: "The saved game could not be read.",
    revisitSaveUnchanged: true,
    revisitCheckpointsUnchanged: true,
  });
  expect(revisit.revisitGameReads).toBeGreaterThanOrEqual(1);
  await expect(page).toHaveURL("http://127.0.0.1:4174/setup");
  await expect(page.getByText("The saved game could not be read.", { exact: true })).toBeVisible();
  await expect(page.getByRole("alertdialog")).toHaveCount(0);
  await expect(page.getByRole("button", { name: "Retry" })).toHaveCount(0);
  await expect(page.getByRole("button", { name: "Game menu", includeHidden: true })).toHaveCount(0);
});

type SettlementReport = {
  oracleText: string;
  before: { life: number; stack: number; waiting: unknown };
  finished: { life: number; stack: number; waiting: unknown };
  passEvents: Array<{ type: string; data?: unknown }>;
  laterPreference: null | { stopsBefore: unknown; stopsAfter: unknown; publishedFinalBoard: boolean };
  recovery: null | {
    stopsBefore: unknown;
    stopsAfter: unknown;
    publicationsBeforeRelease: number;
    droppedTerminals: number;
    statusBeforeRecovery: string;
    orderBeforeRecovery: string[];
    publishedRevisions: number[];
    revision: number | null;
    commitment: string | null;
    finalBoardCommitment: string;
    issuedTerminal: unknown;
    acceptedTerminals: unknown[];
    receipts: unknown[];
    hostAcknowledged: boolean;
    terminalWireOrder: Array<{ type: string; envelope: number }>;
  };
  guestPreference?: {
    ambientBoardBeforeBarrier: { life: number; stack: number; waiting: unknown } | null;
    stopsBefore: unknown;
    stopsAfter: unknown;
    cachedStopsBefore: unknown;
    hostStateWhenApplied: string;
    persistenceBlocked: boolean;
    publicationsBeforeRelease: number;
    liveCommitmentAfterPreference: string;
    cachedBoardBeforePreference: string;
    finalBoardCommitment: string;
    statusBeforeRecovery: string;
    orderBeforeRecovery: string[];
    completions: number;
    completionFrames: number;
    publishedRevisions: number[];
    recoveryRevisions: number[];
    recoveryCommitments: string[];
    droppedTerminals: number;
    issuedTerminal: unknown;
    retainedTerminal: unknown;
    acceptedTerminals: unknown[];
    receipts: unknown[];
    hostAcknowledged: boolean;
    terminalWireOrder: Array<{ type: string; envelope: number }>;
    lostReply: null | {
      requestId: number;
      droppedReplies: Array<{ requestId: number; revision: number }>;
      boardAcknowledged: boolean;
      ingressPending: boolean;
      echoPending: boolean;
      completionAcksBeforeRecovery: number;
      terminalFramesBeforeRecovery: number;
      successfulCompletionsBeforeRecovery: number;
      completionAcksAfterRecovery: number;
      echoPendingAfterRecovery: boolean;
    };
  };
  hostExit?: null | {
    heldAcks: Array<{ revision: number; completedRequestId: number }>;
    initialTerminalDeferred: boolean;
    hostTerminalEmitted: boolean;
    completionsBeforeAck: number;
    echoRetiredAtExit: boolean;
    stateSendPendingAtExit: boolean;
    terminalFramesAtExit: number;
    receiptsAtExit: number;
    sessionOpenAtExit: boolean;
    receiptBeforeSessionClose: boolean;
    teardownMs: number;
    echoRetired: boolean;
    completionAcks: number;
    completions: number;
    issuedTerminal: unknown;
    retainedTerminal: unknown;
    acceptedTerminals: unknown[];
    receipts: unknown[];
    hostAcknowledged: boolean;
    hostDisposed: boolean;
    periodicRecoveryDisabled: boolean;
    roomClosures: string[];
    reconnectAttempts: number[];
    guestTerminated: boolean;
    farewellRace: null | {
      farewellBytesReceived: boolean;
      decodePendingAtClose: boolean;
      transportClosedBeforeRelease: boolean;
      closuresBeforeRelease: string[];
      reconnectsBeforeRelease: number[];
    };
    localResume: null | {
      sharedWorker: boolean;
      status: string;
      error: string;
      drainOpenAtRestore: boolean;
      completionAckHeldAtRestore: boolean;
      resumedLife: number | null;
      savedLife: number | null;
      checkpointsPreserved: boolean;
      workerSurvived: boolean;
      localLifeAfterDrain: number | null;
    };
  };
  prematureTerminals: number;
  statusBeforeFinalPublication: string;
  zeroCountResults: Array<{ kind: string; events: number; logEntries: number }>;
  zeroCountPublications: number;
  outcome: { status: string; error: string; events: Array<{ type: string; data?: unknown }> };
  order: string[];
  answerRevision: number | null;
  answerWaiting: unknown;
  answerCommitment: string | null;
  terminalCommitments: string[];
  terminalRevisions: number[];
  answerIndex: number;
  terminalIndex: number;
};

for (const point of ["viewer", "closing-read", "zero-count", "after-pass", "queued-after-pass", "completion-ack-host-exit", "completion-ack-host-exit-before-ack", "completion-ack-host-terminate", "completion-ack-host-exit-timeout", "completion-ack-host-terminate-timeout", "completion-ack-host-exit-local-restore", "completion-ack-host-exit-local-busy", "guest-queued-preference", "guest-queued-preference-lost-reply", "guest-persist-preference", "guest-persist-preference-lost-terminal"] as const) {
  const lostReply = point === "guest-queued-preference-lost-reply";
  const guestPreference = point === "guest-queued-preference" || lostReply || point === "guest-persist-preference" || point === "guest-persist-preference-lost-terminal";
  const hostExit = point === "completion-ack-host-exit" || point === "completion-ack-host-exit-before-ack"
    || point === "completion-ack-host-terminate" || point === "completion-ack-host-exit-timeout"
    || point === "completion-ack-host-terminate-timeout" || point === "completion-ack-host-exit-local-restore" || point === "completion-ack-host-exit-local-busy";
  test(hostExit
    ? `terminal delivery survives production host teardown without a sweep: ${point}`
    : lostReply
    ? "a guest preference's lost reply is acknowledged before terminal teardown"
    : guestPreference
      ? `a guest-owned preference settles against the committed final snapshot: ${point}`
    : point === "zero-count"
      ? "zero-count debug creates cannot suppress the lethal guest pass's terminal publication"
      : point === "queued-after-pass"
        ? "a preference queued behind the lethal pass cannot strand recovery after the first terminal is lost"
        : `a lethal guest pass settles before terminal teardown when SetPhaseStops overlaps its ${point}`, async ({ page, browser }) => {
    // Separate storage is essential: each real tab retains its own recipient
    // terminal. A single-context proof would fail on an IndexedDB collision.
    const guestContext = await browser.newContext({ serviceWorkers: "block" });
    const guestPage = await guestContext.newPage();
    const report = await (async () => {
      try {
        if (point === "completion-ack-host-exit-local-restore" || point === "completion-ack-host-exit-local-busy") {
          // Exercise getHostAdapter's actual memory-constrained-device branch.
          await page.addInitScript(() => {
            Object.defineProperty(Reflect.get(globalThis, "navigator"), "userAgent", { value: "Android Mobile" });
          });
        }
        for (const endpoint of [page, guestPage]) {
          await endpoint.route("**/card-data.json", (route) => route.fulfill({ json: cardDatabase }));
        }
        await page.exposeFunction("relaySettlementBytes", (bytes: number[]) => guestPage.evaluate(async (payload) => {
          const receive = Reflect.get(globalThis, "receiveSettlementBytes") as (bytes: number[]) => Promise<void>;
          await receive(payload);
        }, bytes));
        await guestPage.exposeFunction("relaySettlementBytes", (bytes: number[]) => page.evaluate(async (payload) => {
          const receive = Reflect.get(globalThis, "receiveSettlementBytes") as (bytes: number[]) => Promise<void>;
          await receive(payload);
        }, bytes));
        await page.exposeFunction("callSettlementGuest", (method: string, args: unknown[]) => guestPage.evaluate(async ({ method, args }) => {
          const api = Reflect.get(globalThis, "settlementGuest") as Record<string, (...args: unknown[]) => unknown>;
          return api[method](...args);
        }, { method, args }));
        await page.goto("http://127.0.0.1:4174/p2p-settlement-proof.html");
        await guestPage.goto(page.url());
        await page.waitForFunction(() => typeof Reflect.get(globalThis, "runP2PSettlementProof") === "function");
        await guestPage.waitForFunction(() => typeof Reflect.get(globalThis, "initializeSettlementGuest") === "function");
        const proof = page.evaluate(async (pause) => {
          const run = Reflect.get(globalThis, "runP2PSettlementProof") as (point: string) => Promise<SettlementReport>;
          return run(pause);
        }, point);
        // Keep an early setup failure observed while the other page readies.
        void proof.catch(() => {});
        await Promise.race([proof, page.waitForFunction(() => Reflect.get(globalThis, "settlementHostReady") === true)]);
        await guestPage.evaluate(async () => {
          const initialize = Reflect.get(globalThis, "initializeSettlementGuest") as () => Promise<void>;
          await initialize();
        });
        if (hostExit) {
          await Promise.race([proof, page.waitForFunction(() => Reflect.get(globalThis, "settlementHostExitReady") === true)]);
          await page.getByRole("button", { name: "Return to Menu" }).click();
          if (point === "completion-ack-host-exit-local-restore") {
            await expect(page.getByText("Saved local game", { exact: true })).toBeVisible();
            await expect(page).toHaveURL(/\/game\/settlement-local-save\?mode=local$/);
          } else {
            await expect(page.getByText("Menu", { exact: true })).toBeVisible();
            await expect(page).toHaveURL(/\/\?view=menu$/);
          }
        }
        return await proof;
      } finally {
        await guestContext.close();
      }
    })();

    // The premise is not a synthetic terminal or a concession: a real Bolt
    // waits on the stack at 3 life, and the target's final pass resolves it.
    expect(report.oracleText).toBe(BOLT_TEXT);
    const target = guestPreference ? 0 : 1;
    const winner = guestPreference ? 1 : 0;
    expect(report.before).toEqual({ life: 3, stack: 1, waiting: { type: "Priority", data: { player: target } } });
    expect(report.finished).toEqual({ life: 0, stack: 0, waiting: { type: "GameOver", data: { winner } } });
    expect(report.passEvents.filter((event) => event.type === "GameOver")).toEqual([
      { type: "GameOver", data: { winner } },
    ]);
    expect(report.passEvents.filter((event) => event.type === "DamageDealt")).toEqual([
      expect.objectContaining({ data: expect.objectContaining({ target: { Player: target }, amount: 3 }) }),
    ]);
    if (guestPreference) {
      const preference = report.guestPreference!;
      const queued = point === "guest-queued-preference" || lostReply;
      const lostTerminal = !lostReply && point !== "guest-persist-preference";
      expect(preference).toBeDefined();
      expect(preference.hostStateWhenApplied).toBe("running");
      expect(preference.persistenceBlocked).toBe(!queued);
      expect(preference.ambientBoardBeforeBarrier).toEqual(queued ? report.before : null);
      expect(preference.stopsAfter).not.toEqual(preference.stopsBefore);
      expect(preference.publicationsBeforeRelease).toBe(queued ? 0 : 1);
      expect(report.statusBeforeFinalPublication).toBe("pending");
      if (!queued) {
        // The guest actually held the old preference at R, and the accepted
        // guest mutation changed its live filtered view during persistence.
        expect(preference.cachedStopsBefore).toEqual(preference.stopsBefore);
        expect(preference.cachedBoardBeforePreference).toBe(report.answerCommitment);
        expect(preference.liveCommitmentAfterPreference).not.toBe(report.answerCommitment);
      }
      expect(report.answerRevision).toEqual(expect.any(Number));
      expect(report.answerCommitment).toEqual(expect.stringMatching(/^sha256:/));
      if (lostReply) {
        const loss = preference.lostReply!;
        expect(loss).not.toBeNull();
        expect(loss.requestId).toEqual(expect.any(Number));
        expect(loss.requestId).toBeGreaterThan(0);
        expect(loss.droppedReplies, "exactly the first correlated preference reply was undecodable").toEqual([
          { requestId: loss.requestId, revision: report.answerRevision },
        ]);
        // Positive reach guard: the guest already cached and ACKed the final
        // board at R; neither state lag nor queued ingress can explain a delay.
        expect(preference.finalBoardCommitment).toBe(report.answerCommitment);
        expect(loss.boardAcknowledged).toBe(true);
        expect(loss.ingressPending).toBe(false);
        expect(loss.echoPending).toBe(true);
        expect(loss.completionAcksBeforeRecovery).toBe(0);
        expect(loss.successfulCompletionsBeforeRecovery).toBe(0);
        expect(preference.statusBeforeRecovery, "an applied preference must remain recoverable, not fail at terminal teardown").toBe("pending");
        expect(preference.orderBeforeRecovery).toEqual([]);
        expect(loss.terminalFramesBeforeRecovery, "channel acceptance of an undecodable reply must not release the terminal").toBe(0);
        expect(loss.completionAcksAfterRecovery).toBeGreaterThanOrEqual(1);
        expect(loss.echoPendingAfterRecovery).toBe(false);
      }
      // Check binding first: on REVIEWED_HEAD the persistence schedules issue
      // a commitment to the changed live view, not the board cached at R.
      expect(report.terminalRevisions).toEqual(Array(lostTerminal ? 2 : 1).fill(report.answerRevision));
      expect(report.terminalCommitments).toEqual(Array(lostTerminal ? 2 : 1).fill(report.answerCommitment));
      expect(report.outcome.status, report.outcome.error).toBe("resolved");
      expect(report.outcome.events).toEqual([]);
      expect(preference.completions, "the applied guest preference completes successfully exactly once").toBe(1);
      expect(preference.completionFrames, "completion must travel through a correlated production state frame").toBeGreaterThanOrEqual(1);
      if (!lostReply) {
        expect(preference.statusBeforeRecovery).toBe("resolved");
        expect(preference.orderBeforeRecovery).toEqual(lostTerminal ? ["resolved"] : ["resolved", "terminal"]);
      }
      expect(preference.publishedRevisions).toEqual(Array(preference.publishedRevisions.length).fill(report.answerRevision));
      expect(report.order).toEqual(["resolved", "terminal"]);
      expect(preference.droppedTerminals).toBe(lostTerminal ? 1 : 0);
      expect(preference.finalBoardCommitment).toBe(report.answerCommitment);
      if (lostReply) {
        expect(preference.completionFrames).toBeGreaterThanOrEqual(2);
        expect(preference.recoveryRevisions.length).toBeGreaterThanOrEqual(1);
        expect(preference.recoveryRevisions).toEqual(Array(preference.recoveryRevisions.length).fill(report.answerRevision));
        expect(preference.recoveryCommitments).toEqual(Array(preference.recoveryRevisions.length).fill(report.answerCommitment));
      } else {
        expect(preference.recoveryRevisions).toEqual(lostTerminal ? [report.answerRevision] : []);
        expect(preference.recoveryCommitments).toEqual(lostTerminal ? [report.answerCommitment] : []);
      }
      expect(preference.acceptedTerminals).toEqual([preference.issuedTerminal]);
      expect(preference.receipts).toEqual([preference.issuedTerminal]);
      expect(preference.retainedTerminal, "the receipt follows the guest's actual IndexedDB terminal commit").toEqual(preference.issuedTerminal);
      // Exercise mixed envelope sizes through the production encoder. The
      // proof transport must not relay the raw farewell ahead of the receipt.
      expect(preference.terminalWireOrder).toEqual([
        { type: "terminal_result_receipt", envelope: 1 },
        { type: "disconnect", envelope: 0 },
      ]);
      expect(preference.hostAcknowledged).toBe(true);
      expect(report.terminalIndex).toBeGreaterThan(report.answerIndex);
      return;
    }
    if (hostExit) {
      const exit = report.hostExit!;
      const explicitTimeout = point === "completion-ack-host-terminate-timeout";
      const localRestore = point === "completion-ack-host-exit-local-restore";
      const deferredAck = point === "completion-ack-host-exit-before-ack" || point === "completion-ack-host-exit-timeout" || explicitTimeout || localRestore;
      expect(exit).toBeDefined();
      expect(exit.initialTerminalDeferred, "the initial terminal check ran before the held completion ACK").toBe(true);
      expect(exit.hostTerminalEmitted).toBe(true);
      expect(exit.heldAcks).toEqual([{
        revision: report.answerRevision,
        completedRequestId: expect.any(Number),
      }]);
      expect(exit.heldAcks[0].completedRequestId).toBeGreaterThan(0);
      expect(exit.completionsBeforeAck).toBe(1);
      expect(exit.echoRetiredAtExit, "the post-ACK race must retire the real session-bound echo before exit").toBe(!deferredAck);
      expect(exit.stateSendPendingAtExit, "exit must interrupt a pending state-send await, not follow terminal delivery").toBe(!deferredAck);
      expect(exit.sessionOpenAtExit).toBe(true);
      expect(exit.terminalFramesAtExit).toBe(0);
      expect(exit.receiptsAtExit).toBe(0);
      expect(exit.hostDisposed).toBe(true);
      expect(exit.periodicRecoveryDisabled).toBe(true);
      expect(exit.teardownMs, "a missing ACK/receipt cannot keep resources alive indefinitely").toBeLessThan(10_000);
      expect(exit.completions).toBe(1);
      expect(report.outcome.status, report.outcome.error).toBe("resolved");
      if (point === "completion-ack-host-exit-timeout" || explicitTimeout) {
        expect(exit.teardownMs, "the grace deadline, not immediate cancellation, ends an unresponsive delivery").toBeGreaterThanOrEqual(2_500);
        if (explicitTimeout) {
          expect(exit.farewellRace).toEqual({
            farewellBytesReceived: true,
            decodePendingAtClose: true,
            transportClosedBeforeRelease: true,
            closuresBeforeRelease: [],
            reconnectsBeforeRelease: [],
          });
          expect(exit.roomClosures, "an open guest receives the permanent room-close signal at the explicit-release deadline").toEqual(["Host left the game"]);
          expect(exit.guestTerminated).toBe(true);
          expect(exit.reconnectAttempts, "closing the channel after host_left must not start reconnecting").toEqual([]);
        }
        expect(exit.receiptBeforeSessionClose).toBe(false);
        expect(exit.hostAcknowledged).toBe(false);
        expect(exit.acceptedTerminals).toEqual([]);
        expect(exit.receipts).toEqual([]);
        expect(exit.retainedTerminal).toBeNull();
        expect(report.terminalRevisions).toEqual([]);
        expect(report.order).toEqual(["resolved"]);
        return;
      }
      expect(exit.echoRetired).toBe(true);
      expect(exit.completionAcks).toBe(1);
      expect(exit.acceptedTerminals).toEqual([exit.issuedTerminal]);
      expect(exit.retainedTerminal, "actual guest IndexedDB retention must precede host session closure").toEqual(exit.issuedTerminal);
      expect(exit.receipts).toEqual([exit.issuedTerminal]);
      expect(exit.receiptBeforeSessionClose, "the host must validate the receipt before closing the production PeerSession").toBe(true);
      expect(exit.hostAcknowledged).toBe(true);
      if (point === "completion-ack-host-terminate") {
        expect(exit.roomClosures, "healthy explicit release must deliver the committed result, not host_left").toEqual([]);
      }
      if (localRestore || point === "completion-ack-host-exit-local-busy") {
        const local = exit.localResume!;
        expect(local.sharedWorker).toBe(true);
        expect(local.workerSurvived).toBe(true);
        expect(local.savedLife, "the separate local save survives host teardown and restore refusal").toBe(17);
        expect(local.checkpointsPreserved).toBe(true);
        if (localRestore) {
          expect(local.drainOpenAtRestore).toBe(true);
          expect(local.completionAckHeldAtRestore).toBe(true);
          expect(local.status, local.error).toBe("resumed");
          expect(local.resumedLife).toBe(17);
          expect(local.localLifeAfterDrain, "late transport cleanup cannot reset the resumed local worker").toBe(17);
        } else {
          expect(local.status).toBe("refused");
          expect(local.error).toBe("Could not restore saved game: restore_game_state refused: undo is disabled in multiplayer sessions");
          expect(local.resumedLife).toBeNull();
        }
      }
    }
    if (point === "after-pass") {
      expect(report.laterPreference).not.toBeNull();
      expect(report.laterPreference!.stopsAfter).not.toEqual(report.laterPreference!.stopsBefore);
      expect(report.laterPreference!.publishedFinalBoard).toBe(true);
    }
    expect(report.prematureTerminals, "an ambient publication must not terminate an unanswered command").toBe(0);
    expect(report.statusBeforeFinalPublication).toBe("pending");
    if (point === "zero-count") {
      expect(report.zeroCountResults).toEqual([
        { kind: "CreateCard", events: 0, logEntries: 0 },
        { kind: "CreateToken", events: 0, logEntries: 0 },
        { kind: "CreateTokenCopy", events: 0, logEntries: 0 },
      ]);
      expect(report.zeroCountPublications).toBe(0);
    }
    expect(report.answerRevision).toEqual(expect.any(Number));
    const terminalCopies = point === "queued-after-pass" ? 2 : 1;
    expect(report.terminalRevisions, "ambient updates must not steal or orphan the finishing publication").toEqual(Array(terminalCopies).fill(report.answerRevision));
    expect(report.answerCommitment).toEqual(expect.stringMatching(/^sha256:/));
    expect(report.terminalCommitments).toEqual(Array(terminalCopies).fill(report.answerCommitment));
    expect(report.outcome.status, report.outcome.error).toBe("resolved");
    if (point === "after-pass" || point === "queued-after-pass") {
      // The later preference overtook this projection. Completion still
      // succeeds, without pairing stale transition events with a newer board.
      expect(report.outcome.events).toEqual([]);
    } else {
      expect(report.outcome.events).toContainEqual(expect.objectContaining({
        type: "DamageDealt", data: expect.objectContaining({ target: { Player: 1 }, amount: 3 }),
      }));
    }
    expect(report.order).toEqual(["resolved", "terminal"]);
    expect(report.answerWaiting).toEqual({ type: "GameOver", data: { winner: 0 } });
    expect(report.answerIndex).toBeGreaterThanOrEqual(0);
    expect(report.terminalIndex).toBeGreaterThan(report.answerIndex);
    if (point === "queued-after-pass") {
      expect(report.recovery).not.toBeNull();
      const recovery = report.recovery!;
      expect(recovery.stopsAfter).not.toEqual(recovery.stopsBefore);
      expect(recovery.publicationsBeforeRelease).toBe(0);
      expect(recovery.droppedTerminals).toBe(1);
      expect(recovery.statusBeforeRecovery).toBe("resolved");
      expect(recovery.orderBeforeRecovery).toEqual(["resolved"]);
      expect(recovery.publishedRevisions.length).toBeGreaterThanOrEqual(1);
      expect(recovery.publishedRevisions, "the already-queued preference must not advance committed authority").toEqual(Array(recovery.publishedRevisions.length).fill(report.answerRevision));
      expect(recovery.revision).toBe(report.answerRevision);
      expect(recovery.commitment).toBe(report.answerCommitment);
      expect(recovery.finalBoardCommitment).toBe(report.answerCommitment);
      expect(recovery.acceptedTerminals).toEqual([recovery.issuedTerminal]);
      expect(recovery.receipts).toEqual([recovery.issuedTerminal]);
      expect(recovery.terminalWireOrder).toEqual([
        { type: "terminal_result_receipt", envelope: 1 },
        { type: "disconnect", envelope: 0 },
      ]);
      expect(recovery.hostAcknowledged).toBe(true);
    }
  });
}

type TerminalRecoveryReport = {
  oracleText: string;
  projectionFailures: number;
  handoffFailures: number;
  pendingAtExit: string;
  droppedTerminals: number;
  drainOpenAtRestore: boolean;
  firstReceiptBeforeSecondRecovery: boolean;
  capturePostedBeforeRelease: boolean;
  readsAfterRelease: number;
  revision: number;
  passEvents: Array<{ type: string; data?: unknown }>;
  before: { life: number[]; stack: number; waiting: unknown };
  finished: { life: number[]; stack: number; waiting: unknown };
  recipients: Array<{
    seat: number;
    outcome: { status: string; error: string };
    issued?: { recipient: number; revision: number; finalStateCommitment: string };
    accepted: unknown[];
    receipts: unknown[];
    retained: unknown;
    commitment: string;
    hostAcknowledged: boolean;
  }>;
  localResume: NonNullable<SettlementReport["hostExit"]>["localResume"];
};

for (const worker of ["shared", "private"] as const) {
  test(`queued terminal recovery retains every recipient across ${worker} worker release`, async ({ page, browser }) => {
    const contexts = await Promise.all([browser.newContext({ serviceWorkers: "block" }), browser.newContext({ serviceWorkers: "block" })]);
    const guests = await Promise.all(contexts.map((context) => context.newPage()));
    try {
      if (worker === "shared") {
        await page.addInitScript(() => {
          Object.defineProperty(Reflect.get(globalThis, "navigator"), "userAgent", { value: "Android Mobile" });
        });
      }
      for (const endpoint of [page, ...guests]) {
        await endpoint.route("**/card-data.json", (route) => route.fulfill({ json: cardDatabase }));
      }
      for (const [index, guest] of guests.entries()) {
        const suffix = index === 0 ? "" : "2";
        await page.exposeFunction(`relaySettlementBytes${suffix}`, (bytes: number[]) => guest.evaluate(async (payload) => {
          const receive = Reflect.get(globalThis, "receiveSettlementBytes") as (bytes: number[]) => Promise<void>;
          await receive(payload);
        }, bytes));
        await guest.exposeFunction("relaySettlementBytes", (bytes: number[]) => page.evaluate(async ({ bytes, suffix }) => {
          const receive = Reflect.get(globalThis, `receiveSettlementBytes${suffix}`) as (bytes: number[]) => Promise<void>;
          await receive(bytes);
        }, { bytes, suffix }));
        await page.exposeFunction(`callSettlementGuest${suffix}`, (method: string, args: unknown[]) => guest.evaluate(async ({ method, args }) => {
          const api = Reflect.get(globalThis, "settlementGuest") as Record<string, (...args: unknown[]) => unknown>;
          return api[method](...args);
        }, { method, args }));
      }
      await page.goto("http://127.0.0.1:4174/p2p-settlement-proof.html");
      await Promise.all(guests.map((guest) => guest.goto(page.url())));
      await page.waitForFunction(() => typeof Reflect.get(globalThis, "runTerminalRecoveryProof") === "function");
      const proof = page.evaluate(async (shared) => {
        const run = Reflect.get(globalThis, "runTerminalRecoveryProof") as (shared: boolean) => Promise<TerminalRecoveryReport>;
        return run(shared);
      }, worker === "shared");
      void proof.catch(() => {});
      for (const [index, guest] of guests.entries()) {
        const ready = index === 0 ? "settlementHostReady" : "settlementSecondHostReady";
        await Promise.race([proof, page.waitForFunction((name) => Reflect.get(globalThis, name) === true, ready)]);
        await guest.waitForFunction(() => typeof Reflect.get(globalThis, "initializeSettlementGuest") === "function");
        await guest.evaluate(async (seat) => {
          const initialize = Reflect.get(globalThis, "initializeSettlementGuest") as (seat: number, deckSize: number) => Promise<void>;
          await initialize(seat, 60);
        }, index + 1);
      }
      await Promise.race([proof, page.waitForFunction(() => Reflect.get(globalThis, "settlementHostExitReady") === true)]);
      await page.getByRole("button", { name: "Return to Menu" }).click();
      if (worker === "shared") {
        await expect(page.getByText("Saved local game", { exact: true })).toBeVisible();
        await expect(page).toHaveURL(/\/game\/settlement-local-save\?mode=local$/);
      } else {
        await expect(page.getByText("Menu", { exact: true })).toBeVisible();
      }
      const report = await proof;
      expect(report.oracleText).toBe("Flame Rift deals 4 damage to each player.");
      expect(report.before).toEqual({ life: [20, 4, 4], stack: 1, waiting: { type: "Priority", data: { player: 2 } } });
      expect(report.finished).toEqual({ life: [16, 0, 0], stack: 0, waiting: { type: "GameOver", data: { winner: 0 } } });
      expect(report.passEvents.filter((event) => event.type === "DamageDealt")).toEqual(
        [0, 1, 2].map((seat) => expect.objectContaining({ data: expect.objectContaining({ target: { Player: seat }, amount: 4 }) })),
      );
      expect(report.passEvents.filter((event) => event.type === "GameOver")).toEqual([{ type: "GameOver", data: { winner: 0 } }]);
      expect(report.projectionFailures).toBe(1);
      expect(report.handoffFailures).toBe(1);
      expect(report.droppedTerminals).toBe(1);
      expect(report.pendingAtExit).toBe("pending");
      expect(report.drainOpenAtRestore).toBe(true);
      expect(report.recipients.map((recipient) => recipient.seat)).toEqual([1, 2]);
      for (const recipient of report.recipients) {
        expect(recipient.issued, `seat ${recipient.seat} receives a bound terminal despite queued recovery at exit`).toBeDefined();
        expect(recipient.accepted).toEqual([recipient.issued]);
        expect(recipient.retained, "the production guest persists its exact result in IndexedDB").toEqual(recipient.issued);
        expect(recipient.receipts).toEqual([recipient.issued]);
        expect(recipient.hostAcknowledged, `seat ${recipient.seat}'s receipt is validated before either local or remote session end`).toBe(true);
        expect(recipient.issued).toEqual(expect.objectContaining({
          recipient: recipient.seat, revision: report.revision, finalStateCommitment: recipient.commitment,
        }));
      }
      expect(report.recipients[1].outcome.status, report.recipients[1].outcome.error).toBe("resolved");
      expect(report.firstReceiptBeforeSecondRecovery, "the first guest leaves the active map before the last recipient is recovered").toBe(true);
      expect(report.capturePostedBeforeRelease).toBe(true);
      expect(report.readsAfterRelease).toBe(0);
      if (worker === "shared") {
        expect(report.localResume).toEqual(expect.objectContaining({
          sharedWorker: true, status: "resumed",
          drainOpenAtRestore: true, completionAckHeldAtRestore: true,
          resumedLife: 17, savedLife: 17, checkpointsPreserved: true,
          workerSurvived: true, localLifeAfterDrain: 17,
        }));
      } else expect(report.localResume).toBeNull();
    } finally {
      await Promise.all(contexts.map((context) => context.close()));
    }
  });
}

test("transport loss admits automatic reconnect while the old guest action drains", async ({ page, browser }) => {
  const guestContext = await browser.newContext({ serviceWorkers: "block" });
  const guestPage = await guestContext.newPage();
  type ReconnectReport = {
    oracleText: string;
    before: { life: number; stack: number; waiting: unknown };
    finished: { life: number; stack: number; waiting: { type: string } };
    passEvents: Array<{ type: string; data?: unknown }>;
    graceOpenedBeforeHandlerReturn: boolean;
    handlerPendingAtRedial: boolean;
    reconnectedBeforeHandlerReturn: boolean;
    reconnect: { status: string; error: string };
    oldOutcome: { status: string; error: string };
    replacementRequestId: number;
    afterOldReply: { outcome: { status: string }; life: number };
    oldCompletionIds: Array<number | null>;
    requestedStops: unknown;
    finalPhaseStops: unknown;
    finalReplacement: {
      outcome: { status: string; error: string; events: Array<{ type: string }> };
      life: number; terminated: boolean; reconnectAttempts: number[];
    };
    oldFarewells: number;
  };
  try {
    for (const endpoint of [page, guestPage]) {
      await endpoint.route("**/card-data.json", (route) => route.fulfill({ json: cardDatabase }));
    }
    await page.exposeFunction("relaySettlementBytes", (bytes: number[]) => guestPage.evaluate(async (payload) => {
      const receive = Reflect.get(globalThis, "receiveSettlementBytes") as (bytes: number[]) => Promise<void>;
      await receive(payload);
    }, bytes));
    await guestPage.exposeFunction("relaySettlementBytes", (bytes: number[]) => page.evaluate(async (payload) => {
      const receive = Reflect.get(globalThis, "receiveSettlementBytes") as (bytes: number[]) => Promise<void>;
      await receive(payload);
    }, bytes));
    await page.exposeFunction("callSettlementGuest", (method: string, args: unknown[]) => guestPage.evaluate(async ({ method, args }) => {
      const api = Reflect.get(globalThis, "settlementGuest") as Record<string, (...args: unknown[]) => unknown>;
      return api[method](...args);
    }, { method, args }));
    await guestPage.exposeFunction("openSettlementReplacement", () => page.evaluate(() => {
      const accept = Reflect.get(globalThis, "acceptSettlementReconnect") as () => void;
      accept();
    }));
    await page.goto("http://127.0.0.1:4174/p2p-settlement-proof.html");
    await guestPage.goto(page.url());
    await page.waitForFunction(() => typeof Reflect.get(globalThis, "runP2PSettlementProof") === "function");
    await guestPage.waitForFunction(() => typeof Reflect.get(globalThis, "initializeSettlementGuest") === "function");
    const proof = page.evaluate(async () => {
      const run = Reflect.get(globalThis, "runP2PSettlementProof") as (point: string) => Promise<ReconnectReport>;
      return run("pending-action-reconnect");
    });
    void proof.catch(() => {});
    await Promise.race([proof, page.waitForFunction(() => Reflect.get(globalThis, "settlementHostReady") === true)]);
    await guestPage.evaluate(async () => {
      const initialize = Reflect.get(globalThis, "initializeSettlementGuest") as () => Promise<void>;
      await initialize();
    });
    const report = await proof;
    expect(report.oracleText).toBe(BOLT_TEXT);
    expect(report.before).toEqual({ life: 20, stack: 1, waiting: { type: "Priority", data: { player: 1 } } });
    expect(report.finished.life).toBe(17);
    expect(report.finished.stack).toBe(0);
    expect(report.finished.waiting.type).not.toBe("GameOver");
    expect(report.passEvents.filter((event) => event.type === "DamageDealt")).toEqual([
      expect.objectContaining({ data: expect.objectContaining({ target: { Player: 1 }, amount: 3 }) }),
    ]);
    expect(report.passEvents.filter((event) => event.type === "GameOver")).toEqual([]);
    expect(report.oldFarewells).toBe(0);
    expect(report.graceOpenedBeforeHandlerReturn).toBe(true);
    expect(report.handlerPendingAtRedial).toBe(true);
    expect(report.reconnectedBeforeHandlerReturn).toBe(true);
    expect(report.reconnect).toEqual({ status: "resumed", error: "" });
    expect(report.oldOutcome.status).toBe("rejected");
    expect(report.oldOutcome.error).toContain("Host disconnected");
    expect(report.replacementRequestId).toBeGreaterThan(0);
    expect(report.oldCompletionIds.length).toBeGreaterThan(0);
    expect(report.oldCompletionIds).toEqual(Array(report.oldCompletionIds.length).fill(null));
    expect(report.afterOldReply.outcome.status, "the old reply must not settle the replacement command").toBe("pending");
    expect(report.afterOldReply.life).toBe(17);
    expect(report.finalReplacement.outcome.status, report.finalReplacement.outcome.error).toBe("resolved");
    expect(report.finalReplacement.outcome.events.some((event) => event.type === "DamageDealt")).toBe(false);
    expect(report.finalReplacement.life).toBe(17);
    expect(report.finalReplacement.terminated).toBe(false);
    expect(report.finalReplacement.reconnectAttempts).toEqual([1]);
    expect(report.finalPhaseStops).toEqual(report.requestedStops);
  } finally {
    await guestContext.close();
  }
});

test("a redial closed during reconnect decode cannot reserve the healthy redial's seat", async ({ page, browser }) => {
  const guestContext = await browser.newContext({ serviceWorkers: "block" });
  const guestPage = await guestContext.newPage();
  type DecodeReconnectReport = {
    oracleText: string;
    before: { life: number; stack: number; waiting: unknown };
    finished: { life: number; stack: number; waiting: { type: string } };
    passEvents: Array<{ type: string; data?: unknown }>;
    graceOpenedWithDeliveryPending: boolean;
    firstDecodePendingAtClose: boolean;
    firstClosedDuringDecode: boolean;
    firstEnvelope: number;
    credentialsStamped: boolean;
    closedReservationAfterDecode: boolean;
    queueHeldThroughHealthyRedial: boolean;
    healthyReservedBeforeDrain: boolean;
    beforeDrain: { status: string; error: string; life: number; terminated: boolean; reconnectAttempts: number[] };
    reconnect: { status: string; error: string };
    redials: number;
    finalGuest: { status: string; error: string; life: number; terminated: boolean; reconnectAttempts: number[] };
    finalSubmission: null | { outcome: { status: string; error: string }; life: number };
    requestedStops: unknown;
    finalPhaseStops: unknown;
  };
  try {
    for (const endpoint of [page, guestPage]) {
      await endpoint.route("**/card-data.json", (route) => route.fulfill({ json: cardDatabase }));
    }
    await page.exposeFunction("relaySettlementBytes", (bytes: number[]) => guestPage.evaluate(async (payload) => {
      const receive = Reflect.get(globalThis, "receiveSettlementBytes") as (bytes: number[]) => Promise<void>;
      await receive(payload);
    }, bytes));
    await guestPage.exposeFunction("relaySettlementBytes", (bytes: number[]) => page.evaluate(async (payload) => {
      const receive = Reflect.get(globalThis, "receiveSettlementBytes") as (bytes: number[]) => Promise<void>;
      await receive(payload);
    }, bytes));
    await page.exposeFunction("callSettlementGuest", (method: string, args: unknown[]) => guestPage.evaluate(async ({ method, args }) => {
      const api = Reflect.get(globalThis, "settlementGuest") as Record<string, (...args: unknown[]) => unknown>;
      return api[method](...args);
    }, { method, args }));
    await guestPage.exposeFunction("openSettlementReplacement", () => page.evaluate(() => {
      const accept = Reflect.get(globalThis, "acceptSettlementReconnect") as () => void;
      accept();
    }));
    await page.goto("http://127.0.0.1:4174/p2p-settlement-proof.html");
    await guestPage.goto(page.url());
    await page.waitForFunction(() => typeof Reflect.get(globalThis, "runP2PSettlementProof") === "function");
    await guestPage.waitForFunction(() => typeof Reflect.get(globalThis, "initializeSettlementGuest") === "function");
    const proof = page.evaluate(async () => {
      const run = Reflect.get(globalThis, "runP2PSettlementProof") as (point: string) => Promise<DecodeReconnectReport>;
      return run("closed-reconnect-decode");
    });
    void proof.catch(() => {});
    await Promise.race([proof, page.waitForFunction(() => Reflect.get(globalThis, "settlementHostReady") === true)]);
    await guestPage.evaluate(async () => {
      const initialize = Reflect.get(globalThis, "initializeSettlementGuest") as () => Promise<void>;
      await initialize();
    });
    const report = await proof;
    expect(report.oracleText).toBe(BOLT_TEXT);
    expect(report.before).toEqual({ life: 20, stack: 1, waiting: { type: "Priority", data: { player: 1 } } });
    expect(report.finished.life).toBe(17);
    expect(report.finished.stack).toBe(0);
    expect(report.finished.waiting.type).not.toBe("GameOver");
    expect(report.passEvents.filter((event) => event.type === "DamageDealt")).toEqual([
      expect.objectContaining({ data: expect.objectContaining({ target: { Player: 1 }, amount: 3 }) }),
    ]);
    expect(report.passEvents.filter((event) => event.type === "GameOver")).toEqual([]);
    // Positive timing/credential premises: an ordinary failed dial, uncompressed
    // synthetic handshake, or early delivery drain cannot satisfy this witness.
    expect(report.graceOpenedWithDeliveryPending).toBe(true);
    expect(report.firstEnvelope).toBe(1);
    expect(report.credentialsStamped).toBe(true);
    expect(report.firstDecodePendingAtClose).toBe(true);
    expect(report.firstClosedDuringDecode).toBe(true);
    expect(report.redials).toBe(2);
    expect(report.queueHeldThroughHealthyRedial).toBe(true);
    expect(report.reconnect, "the healthy guest must not be terminated by 'Reconnect already in progress'").toEqual({ status: "resumed", error: "" });
    expect(report.closedReservationAfterDecode).toBe(false);
    expect(report.healthyReservedBeforeDrain).toBe(true);
    expect(report.beforeDrain).toEqual({
      status: "pending", error: "", life: 20, terminated: false, reconnectAttempts: [1, 1],
    });
    expect(report.finalGuest).toEqual({
      status: "resumed", error: "", life: 17, terminated: false, reconnectAttempts: [1, 1],
    });
    expect(report.finalSubmission?.outcome.status, report.finalSubmission?.outcome.error).toBe("resolved");
    expect(report.finalSubmission?.life).toBe(17);
    expect(report.finalPhaseStops).toEqual(report.requestedStops);
  } finally {
    await guestContext.close();
  }
});
