/// <reference lib="dom" />
import { readFileSync } from "node:fs";
import { expect, test, type CDPSession, type Locator, type Page } from "@playwright/test";
import { printingsFixtureBody, printingsFixtureWidth } from "../src/services/__tests__/printingsFixture.ts";
import { visibleHandCardPoint } from "./handCardClick.ts";
import { openOnlineFixture } from "./onlineGameFixture.ts";

type Json = Record<string, unknown>;
const json = (file: string): Json => JSON.parse(readFileSync(new URL(`../../fixtures/adapter-contract/${file}`, import.meta.url), "utf8"));
// Pinned adapter-contract fixture; its state envelope is shared with the other WASM specs.
const envelope = json("state_update.json").data as { state: Json };
const native = envelope.state;
const player = (native.players as Json[])[0]!;
type PrintedCard = Json & {
  name: string;
  scryfall_oracle_id: string;
  metadata: { source_printing_ids: string[] };
  card_type: { supertypes: string[]; core_types: string[]; subtypes: string[] };
  color_identity: string[];
  mana_cost: { shards?: string[] };
  abilities: { kind: string; effect: Json; description?: string }[];
  power: { value: number } | null;
  toughness: { value: number } | null;
};
function printed(key: string) {
  const line = readFileSync(new URL(`../../crates/engine/tests/fixtures/integration_cards/${key[0]}.jsonl`, import.meta.url), "utf8")
    .split("\n").find((row) => row.startsWith(`{"key":${JSON.stringify(key)},`));
  if (!line) throw new Error(`Missing engine fixture: ${key}`);
  const { card } = JSON.parse(line) as { card: PrintedCard };
  return card;
}
function assets(card: PrintedCard) {
  const oracle = card.scryfall_oracle_id;
  const key = card.name.toLowerCase();
  const id = key === "plains" ? "09ac862f-0a51-44dd-b86f-9412b8218b13" : card.metadata.source_printing_ids[0]!;
  const url = (size: string) => `https://cards.scryfall.io/${size}/front/${id[0]}/${id[1]}/${id}.jpg`;
  const face = { small: url("small"), normal: url("normal"), art_crop: url("art_crop") };
  const faces = [face];
  const { supertypes, core_types, subtypes } = card.card_type;
  const typeLine = [[...supertypes, ...core_types].join(" "), subtypes.join(" ")].filter(Boolean).join(" — ");
  const catalog = { oracle_id: oracle, name: card.name, layout: "normal", face_names: [key],
    mana_cost: "", cmc: 0, type_line: typeLine,
    colors: [], color_identity: card.color_identity.map((color) => color[0]), keywords: [], faces };
  const printing = { id, set: "mdd", set_name: "Fixture", collector_number: "292", released_at: "2027-04-09",
    frame: "2015", full_art: false, border_color: "black", frame_effects: [], faces };
  return { key, card, oracle, catalog, printing, face };
}
const plains = assets(printed("plains"));
const elves = assets(printed("llanowar elves"));
const rise = assets(printed("rise of the dark realms"));
const lore = assets(printed("nature's lore"));
const forest = assets(printed("forest"));
const torrent = assets(printed("torrent elemental"));
const width = printingsFixtureWidth(JSON.parse(readFileSync(new URL("../../data-files.json", import.meta.url), "utf8")));
const HAND = 10;
const ARRIVAL = 11;
const PILE_TOP = 12;
const READY_FACE = 13;
const ACTIVATION = 14;
const FRAME_MS = 16;
const ART_WIDTH = 410;
const ART_HEIGHT = 299;
const MARK_HALF = 0.055;
const LANDMARKS = [
  { name: "top left", x: 0.23, y: 0.26, rgb: [0xd0, 0x60, 0xa8] },
  { name: "top right", x: 0.77, y: 0.26, rgb: [0x60, 0xd0, 0x68] },
  { name: "bottom left", x: 0.23, y: 0.74, rgb: [0xe8, 0xc0, 0x60] },
  { name: "bottom right", x: 0.77, y: 0.74, rgb: [0x60, 0xa8, 0xe0] },
];

const scenarios = {
  hand: { zone: "Hand", hand: plains, arrival: plains, cards: [plains], mana: [] },
  "buried graveyard card reanimated": {
    zone: "Graveyard", hand: rise, arrival: elves, cards: [rise, elves, plains], mana: Array<string>(9).fill("Black"),
  },
  "land searched from the library": {
    zone: "Library", hand: lore, arrival: forest, cards: [lore, forest], mana: ["Green", "Green"],
  },
  "return from exile": { zone: "Exile", hand: torrent, arrival: torrent, cards: [torrent], mana: [] },
} as const;
type Scenario = keyof typeof scenarios;

function state(scenario: Scenario) {
  const template = json("game_object.json");
  const object = (card: PrintedCard, id: number, zone: string) => {
    const ref = { oracle_id: card.scryfall_oracle_id, face_name: card.name };
    const color = [...new Set(card.mana_cost.shards ?? [])];
    const power = card.power?.value ?? null, toughness = card.toughness?.value ?? null;
    return {
      ...template, id, card_id: id, owner: 0, controller: 0, zone, incarnation: 1,
      name: card.name, base_name: card.name, timestamp: id, entered_battlefield_turn: zone === "Battlefield" ? 1 : null,
      card_types: card.card_type, base_card_types: card.card_type, power, toughness, base_power: power, base_toughness: toughness,
      mana_cost: card.mana_cost, base_mana_cost: card.mana_cost,
      color, base_color: color, keywords: card.keywords, base_keywords: card.keywords,
      abilities: card.abilities, base_abilities: card.abilities, printed_ref: ref, base_printed_ref: ref,
      trigger_definitions: card.triggers, base_trigger_definitions: card.triggers,
      static_definitions: card.static_abilities, base_static_definitions: card.static_abilities,
      replacement_definitions: card.replacements, base_replacement_definitions: card.replacements,
    };
  };
  const fixture = scenarios[scenario];
  const hand = object(fixture.hand.card, HAND, "Hand");
  const { zone, arrival } = fixture;
  const source = zone === "Hand" ? null : object(arrival.card, ARRIVAL, zone);
  const buried = zone === "Graveyard" ? object(plains.card, PILE_TOP, "Graveyard") : null;
  // Have the printing resident through normal hand rendering, not a production pile prefetch.
  const readyFace = zone === "Graveyard" || zone === "Library" ? object(arrival.card, READY_FACE, "Hand") : null;
  const activated = torrent.card.abilities.find(({ kind }) => kind === "Activated")!;
  const stack = zone === "Exile" ? [{
    id: ACTIVATION, source_id: ARRIVAL, controller: 0,
    kind: { type: "ActivatedAbility", data: { source_id: ARRIVAL, ability: {
      ...activated, source_id: ARRIVAL, source_incarnation: 1, controller: 0, targets: [],
    } } },
  }] : [];
  const mana = fixture.mana.map((color, i) => ({ color, source_id: 0, pip_id: i + 1, snow: false, restrictions: [] }));
  return {
    ...native, ability_onset_record: "Recorded", rng_seed: 1, turn_number: 3, active_player: 0, phase: "PreCombatMain",
    format_config: { ...(native.format_config as Json), min_players: 2, max_players: 2 },
    players: [0, 1].map((seat) => ({
      ...player, id: seat, hand: seat === 0 ? readyFace ? [HAND, READY_FACE] : [HAND] : [],
      library: seat === 0 && zone === "Library" ? [ARRIVAL] : [],
      graveyard: seat === 0 && buried ? [ARRIVAL, PILE_TOP] : [], mana_pool: { mana: seat === 0 ? mana : [] },
    })),
    seat_order: [0, 1], objects: {
      [HAND]: hand, ...(source && { [ARRIVAL]: source }), ...(buried && { [PILE_TOP]: buried }),
      ...(readyFace && { [READY_FACE]: readyFace }),
    },
    battlefield: [], stack, exile: zone === "Exile" ? [ARRIVAL] : [], command_zone: [], next_pip_id: mana.length + 1,
    next_object_id: 20, next_timestamp: 20, priority_player: 0, priority_passes: [], priority_passing_modes: { 0: "FullControl" },
    waiting_for: { type: "Priority", data: { player: 0 } },
  };
}

type Backend = "classic" | "webgl";
async function load(page: Page, backend: Backend, scenario: Scenario = "hand") {
  const { cards, hand: printedHand, arrival } = scenarios[scenario];
  const printings = Object.fromEntries(cards.map(({ oracle, printing }) => [oracle, [printing]]));
  await page.route("**/card-data.json", (route) => route.fulfill({ json: Object.fromEntries(cards.map(({ key, card }) => [key, card])) }));
  await page.route("**/scryfall-data.json", (route) => route.fulfill({
    json: Object.fromEntries(cards.flatMap(({ key, oracle, catalog }) => [[key, catalog], [oracle, catalog]])),
  }));
  await page.route("**/scryfall-sets.json", (route) => route.fulfill({ json: {} }));
  let servedPrintings = false;
  await page.route(/\/scryfall-printings(?:-shard-[0-9a-f]+)?\.json$/, async (route) => {
    const file = new URL(route.request().url()).pathname.split("/").pop()!;
    const body = (printingsFixtureBody(printings, file, width) ?? {}) as Json;
    await route.fulfill({ json: body });
    servedPrintings ||= Object.hasOwn(body, arrival.oracle);
  });
  await page.route("**/scryfall-printings-singletons.json", (route) => route.fulfill({ json: {} }));
  await page.route("https://api.scryfall.com/**", (route) =>
    route.fulfill({ json: { object: "list", total_cards: 0, data: [], has_more: false } }));
  const arrivalPictures = new Set(Object.values(arrival.face));
  await page.route("https://cards.scryfall.io/**", (route) => {
    const requestUrl = route.request().url();
    const crop = new URL(requestUrl).pathname.startsWith("/art_crop/");
    // Only the entrant has the expected landmarks. The Plains on top of the
    // graveyard has the same image dimensions with a different picture.
    const marks = arrivalPictures.has(requestUrl) ? LANDMARKS.map(({ x, y, rgb }) =>
      `<rect x="${(x - MARK_HALF) * ART_WIDTH}" y="${(y - MARK_HALF) * ART_HEIGHT}" width="${2 * MARK_HALF * ART_WIDTH}" height="${2 * MARK_HALF * ART_HEIGHT}" fill="rgb(${rgb.join(",")})"/>`,
    ).join("") : "";
    const art = `<rect width="${ART_WIDTH}" height="${ART_HEIGHT}" fill="#283040"/>${marks}`;
    const pictureWidth = crop ? ART_WIDTH : 488, pictureHeight = crop ? ART_HEIGHT : 680;
    const picture = crop ? art
      : `<rect width="488" height="680" fill="#18355a"/><g transform="translate(39 78)">${art}</g>`;
    return route.fulfill({
      contentType: "image/svg+xml", headers: { "access-control-allow-origin": "*", "cache-control": "public, max-age=3600" },
      body: `<svg xmlns="http://www.w3.org/2000/svg" width="${pictureWidth}" height="${pictureHeight}" viewBox="0 0 ${pictureWidth} ${pictureHeight}">${picture}</svg>`,
    });
  });
  await page.addInitScript((cardAnimationStyle) => {
    localStorage.setItem("phase-preferences", JSON.stringify({ version: 43, state: {
      language: "en", battlefieldCardDisplay: "art_crop", cardAnimationStyle, showOwnerPrintings: false,
      animationSpeedMultiplier: 2, vfxQuality: "full", tapRotation: "mtga", boardBackground: "none",
      masterVolume: 0, sfxVolume: 0, musicVolume: 0, logPanelLastChoice: "closed",
      nativeEngineEnabled: false, priorityPassingMode: "FullControl", multiplayerBoardLayout: "focused",
      multiplayerSplitLayoutNudgeDismissed: true, dismissedFlowHelpNudge: true,
      dismissedSandboxToolsNudge: true, dismissedReportCardNudge: true,
    } }));
  }, backend);
  await page.goto("/");
  await page.getByRole("button", { name: "Load Game State", exact: true }).click();
  await page.getByRole("textbox").fill(JSON.stringify(state(scenario)));
  await page.getByRole("button", { name: "Load", exact: true }).click();
  const board = page.getByTestId("player-area-0");
  const loadError = page.locator('div:has(> h2):has(textarea) > [role="alert"]');
  await expect.poll(async () => {
    if (await loadError.isVisible()) throw new Error(`Board import failed: ${await loadError.innerText()}`);
    return board.isVisible();
  }, { timeout: 30_000, message: "the imported board must mount" }).toBe(true);
  await page.getByRole("button", { name: "Dismiss", exact: true }).click({ timeout: 750 }).catch(() => undefined);
  const hand = page.locator(`[data-hand-card][data-object-id="${HAND}"]`);
  await expect(hand).toBeVisible();
  await expect.poll(() => hand.evaluate((card, { small, normal }) => Array.from(card.querySelectorAll("img"))
    .some((img) => img.complete && img.naturalWidth > 0 && (img.currentSrc === small || img.currentSrc === normal)),
  printedHand.face), { message: "the live hand must use the fixture face" }).toBe(true);
  await expect.poll(() => servedPrintings, { message: "the fixture printing metadata must be requested" }).toBe(true);
  await page.evaluate(async ({ face, backend }) => {
    const preload = (src: string, cors = false) => {
      const image = new Image();
      if (cors) image.crossOrigin = "anonymous";
      image.src = src;
      return image;
    };
    const images = [preload(face.normal), preload(face.art_crop)];
    if (backend === "webgl") images.push(preload(face.normal, true));
    (window as ProbeWindow).arrivalImages = images;
    await Promise.all(images.map((image) => image.decode()));
  }, { face: arrival.face, backend });
  if (backend === "webgl") await expect(page.locator("[data-card-vfx-state=ready]")).toBeAttached({ timeout: 25_000 });
  return hand;
}

type Box = { x: number; y: number; w: number; h: number };
type Sample = { flight: Box; art: Box; cropped: boolean; aspect: number };
type Probe = { sample?: Sample; mounted: boolean; released: boolean };
type ProbeWindow = Window & {
  arrivalProbe?: () => Probe;
  arrivalImages?: HTMLImageElement[];
  stepArrivalAnimations?: (ms: number) => void;
};

/** Read the actual draw mesh or clipped DOM box after each stepped frame. */
async function observe(page: Page, backend: Backend, objectId = HAND) {
  await page.evaluate(({ backend, objectId }) => {
    type Mesh = { position: { x: number; y: number }; scale: { x: number; y: number }; rotation: { z: number };
      material: { uniforms: { uFrontCenter: { value: { y: number } } } } };
    type Controller = { canvas?: HTMLCanvasElement; scene?: { flights: Map<number, { card: Mesh; firstFrameDrawn: boolean }> } };
    type Hook = { memoizedState?: Controller; next?: Hook };
    type Fiber = { memoizedState?: Hook; return?: Fiber };
    const canvas = document.querySelector<HTMLCanvasElement>("[data-card-vfx-state=ready]");
    let flights: Controller["scene"] | undefined;
    if (backend === "webgl") {
      if (!canvas) throw new Error("Expected WebGL, not Classic fallback");
      const key = Object.keys(canvas).find((name) => name.startsWith("__reactFiber$"));
      for (let fiber = key ? (canvas as unknown as Record<string, Fiber>)[key] : undefined; fiber && !flights; fiber = fiber.return) {
        for (let hook = fiber.memoizedState; hook; hook = hook.next) {
          const controller = hook.memoizedState;
          if (controller?.canvas === canvas && controller.scene?.flights instanceof Map) flights = controller.scene;
        }
      }
      if (!flights) throw new Error("Unable to observe the mounted WebGL scene");
    }
    const observedWindow: ProbeWindow = window;
    // Playwright steps JS/rAF, not the compositor's CSS and WAAPI timelines.
    const held = new WeakMap<Animation, number>();
    observedWindow.stepArrivalAnimations = (ms) => {
      for (const animation of document.getAnimations()) {
        const previous = held.get(animation);
        if (previous === undefined) {
          if (animation.playState !== "running" || typeof animation.currentTime !== "number") continue;
          const start = ms === 0 ? animation.currentTime : 0;
          animation.pause();
          animation.currentTime = start;
          held.set(animation, start);
        } else if (animation.playState !== "finished" && animation.playState !== "idle") {
          const next = previous + ms * animation.playbackRate;
          const end = animation.effect?.getComputedTiming().endTime;
          if (typeof end === "number" && next >= end) animation.finish();
          else animation.currentTime = next;
          held.set(animation, next);
        }
      }
    };
    // Torrent Elemental enters tapped. Compare viewport bounds, but measure the press in card axes.
    const bounds = (cx: number, cy: number, width: number, height: number, angle: number) => {
      const cos = Math.abs(Math.cos(angle)), sin = Math.abs(Math.sin(angle));
      const w = width * cos + height * sin, h = height * cos + width * sin;
      return { x: cx - w / 2, y: cy - h / 2, w, h };
    };
    observedWindow.arrivalProbe = () => {
      const tile = document.querySelector(`[data-permanent-card="${objectId}"]`);
      if (!tile) return { mounted: false, released: false };
      if (getComputedStyle(tile).visibility === "visible") return { mounted: true, released: true };
      const artNode = tile.querySelector("img[data-permanent-art]");
      const art = artNode?.getBoundingClientRect() ?? new DOMRect();
      const target = { x: art.x, y: art.y, w: art.width, h: art.height };
      const flight = flights?.flights.get(objectId);
      // The scene registers the mesh before rAF gives it a pose. Its default
      // position is the canvas origin, not a painted departure.
      if (flight?.firstFrameDrawn && canvas) {
        const mesh = flight.card;
        const origin = canvas.getBoundingClientRect();
        const w = mesh.scale.x, h = mesh.scale.y;
        return { mounted: true, released: false, sample: { art: target,
          flight: bounds(origin.left + mesh.position.x, origin.top - mesh.position.y, w, h, mesh.rotation.z),
          aspect: w / h,
          cropped: mesh.material.uniforms.uFrontCenter.value.y !== 0.5,
        } };
      }
      if (backend === "classic") {
        const node = document.querySelector<HTMLElement>('[data-board-card-flight="resolve-permanent"]:not([data-board-card-still])');
        if (node?.style.transform && getComputedStyle(node).visibility === "visible") {
          const rect = node.getBoundingClientRect();
          const clip = node.style.clipPath.match(/^inset\((.*)\)$/)?.[1].split(" ").map(parseFloat);
          const [top, right, bottom, left] = clip ?? [0];
          // CSS may serialize an inset with 1–4 sides.
          const r = right ?? top, b = bottom ?? top, l = left ?? r;
          const matrix = new DOMMatrixReadOnly(getComputedStyle(node).transform);
          const offset = matrix.transformPoint({ x: (l - r) / 2, y: (top - b) / 2, w: 0 });
          const w = (parseFloat(node.style.width) - l - r) * Math.hypot(matrix.a, matrix.b);
          const h = (parseFloat(node.style.height) - top - b) * Math.hypot(matrix.c, matrix.d);
          return { mounted: true, released: false, sample: { art: target, aspect: w / h, cropped: clip !== undefined,
            flight: bounds(rect.x + rect.width / 2 + offset.x, rect.y + rect.height / 2 + offset.y,
              w, h, Math.atan2(matrix.b, matrix.a)) } };
        }
      }
      return { mounted: true, released: false };
    };
  }, { backend, objectId });
}

function centeredOnArt({ flight, art }: Sample) {
  return Math.abs(flight.x + flight.w / 2 - art.x - art.w / 2) < 2
    && Math.abs(flight.y + flight.h / 2 - art.y - art.h / 2) < 2;
}

function alignsWithArt(sample: Sample) {
  const { flight, art } = sample;
  // A frame can miss the last 16ms of the press release. On this light land
  // even at a 2x faster pace that's 4% * 16/40 = 1.6% residual squash.
  return centeredOnArt(sample) && (["w", "h"] as const).every((size) =>
    Math.abs(flight[size] - art[size]) < 1 + 0.02 * art[size]);
}

async function captureFlightArt(cdp: CDPSession, { flight }: Sample): Promise<string> {
  const { x, y, w, h } = flight;
  const left = Math.ceil(x), top = Math.ceil(y);
  // Capture the compositor directly while the animation clock is paused.
  const { data } = await cdp.send("Page.captureScreenshot", {
    format: "png", captureBeyondViewport: false,
    clip: { x: left, y: top, width: Math.floor(x + w) - left, height: Math.floor(y + h) - top, scale: 1 },
  });
  return data;
}

async function expectPaintedResolveOffer(resolve: Locator): Promise<void> {
  // The corner rejects a press while the old offer still covers the new one.
  await expect.poll(() => resolve.evaluate((button) => {
    const panel = button.closest("[data-action-button-panel]");
    return panel !== null && !panel.hasAttribute("data-corner-held")
      && !button.matches(':disabled, [aria-disabled="true"]')
      && panel.querySelector(".corner-action-fading > *") === null
      && [button, ...Array.from(button.querySelectorAll("[data-corner-label]"))].every((node) =>
        node.getAnimations().every((animation) => animation.playState !== "running"
          || animation.effect?.getComputedTiming().endTime === Infinity));
  }), { message: "Resolve must be drawn before pressing it" }).toBe(true);
}

async function expectArtPixels(page: Page, png: string, art: Box) {
  // Project the destination's object-fit: cover into the flight screenshot in
  // fractions, so the residual press doesn't change where we sample the art.
  const cover = Math.max(art.w / ART_WIDTH, art.h / ART_HEIGHT);
  const landmarks = LANDMARKS.map(({ x, y, ...mark }) => ({
    ...mark, u: 0.5 + (x - 0.5) * ART_WIDTH * cover / art.w, v: 0.5 + (y - 0.5) * ART_HEIGHT * cover / art.h,
  }));
  const samples = await page.evaluate(async ({ png, landmarks }) => {
    const image = await createImageBitmap(await (await fetch(`data:image/png;base64,${png}`)).blob());
    const context = new OffscreenCanvas(image.width, image.height).getContext("2d")!;
    context.drawImage(image, 0, 0);
    // Halving the span samples 12–13.5% of the art inward from each mark,
    // outside its 5.5% half-width. Reflections swap distinct colours; a shift
    // past the mark hits the plain background. Sample 3x3 inside each mark to
    // leave room for clip rounding and texture filtering.
    const samples = landmarks.map(({ name, u, v, rgb }) => {
      const { data } = context.getImageData(Math.floor(u * image.width) - 1, Math.floor(v * image.height) - 1, 3, 3);
      let matching = 0;
      for (let i = 0; i < data.length; i += 4) {
        if (rgb.every((c, channel) => Math.abs(data[i + channel] - c) <= 24)) matching++;
      }
      return { name, matching };
    });
    image.close();
    return samples;
  }, { png, landmarks });
  expect(samples.filter(({ matching }) => matching < 7)).toEqual([]);
}

// Chromium needs explicit software WebGL opt-in on GPU-less workers.
test.use({
  viewport: { width: 1920, height: 1080 }, deviceScaleFactor: 1, reducedMotion: "no-preference",
  launchOptions: { args: ["--enable-unsafe-swiftshader"] },
});

for (const backend of ["classic", "webgl"] as const) {
  test(`${backend}: the last flight frame shows the art and aligns with the tile at release`, async ({ page }) => {
    await page.clock.install();
    const hand = await load(page, backend);
    await page.addStyleTag({ content: "[data-card-preview]{display:none!important}" });
    await page.mouse.move(2, 12);
    await observe(page, backend);
    const cdp = await page.context().newCDPSession(page);
    // Pause after setup layout settles, not while the loader is still waiting on WASM or images.
    await page.clock.pauseAt(await page.evaluate(() => Date.now() + 300));
    await page.evaluate(() => (window as ProbeWindow).stepArrivalAnimations!(0));
    const { x, y } = await visibleHandCardPoint(hand);
    await page.mouse.dblclick(x, y);
    await page.mouse.move(2, 12);
    const probe = () => page.evaluate(() => {
      const observedWindow: ProbeWindow = window;
      return observedWindow.arrivalProbe!();
    });
    const captured: { last?: Sample; png?: string } = {};
    await expect.poll(async () => {
      // Keep the page between frames during capture. Never accept pixels from
      // the revealed tile, whose art would also match the flight's expected colour.
      await page.evaluate((ms) => (window as ProbeWindow).stepArrivalAnimations!(ms), FRAME_MS);
      await page.clock.runFor(FRAME_MS);
      const { sample, released } = await probe();
      if (released) return true;
      if (!sample) return false;
      let png: string | undefined;
      if (sample.cropped && alignsWithArt(sample)) {
        png = await captureFlightArt(cdp, sample);
        expect((await probe()).released, "the tile must stay veiled during capture").toBe(false);
      }
      captured.last = sample;
      captured.png = png;
      return false;
    }, { intervals: [20] }).toBe(true);
    expect(captured.last, `${backend} must paint a frame while the tile is veiled`).toBeDefined();
    const last = captured.last!;
    expect(last.cropped).toBe(true);
    expect(alignsWithArt(last), `last flight and tile art boxes: ${JSON.stringify(last)}`).toBe(true);
    expect(captured.png, "screenshot of the last veiled flight frame").toBeDefined();
    await expectArtPixels(page, captured.png!, last.art);
  });

  for (const scenario of ["buried graveyard card reanimated", "land searched from the library", "return from exile"] as const) {
    const { zone } = scenarios[scenario];
    test(`${backend}: ${scenario} departs its pile, closes to art and touches down`, async ({ page }) => {
      await page.clock.install();
      const hand = await load(page, backend, scenario);
      await page.addStyleTag({ content: "[data-card-preview]{display:none!important}" });
      const resolve = page.getByRole("button", { name: "Resolve", exact: true });
      if (zone !== "Exile") {
        const { x, y } = await visibleHandCardPoint(hand);
        await page.mouse.dblclick(x, y);
        await page.mouse.move(2, 12);
      }
      await expect(resolve).toBeEnabled();
      const pile = page.locator(`[data-${zone.toLowerCase()}-pile="0"]:visible`).first();
      await expect(pile).toBeVisible();
      if (zone === "Graveyard") await expect(pile.getByRole("img", { name: "Plains" })).toBeVisible();
      await observe(page, backend, ARRIVAL);
      const cdp = zone === "Graveyard" ? await page.context().newCDPSession(page) : undefined;
      let proceed = resolve;
      if (zone === "Library") {
        await expectPaintedResolveOffer(resolve);
        await resolve.click();
        const search = page.getByRole("dialog", { name: "Search Library" });
        await expect(search, "the Resolve press must open the library search").toBeVisible();
        await search.getByRole("button").filter({ has: page.getByRole("img", { name: "Forest", exact: true }) }).click();
        proceed = search.getByRole("button", { name: "Confirm", exact: true });
      }
      await expect(proceed).toBeEnabled();
      const classicBuried = backend === "classic" && zone === "Graveyard";
      if (classicBuried) await expectPaintedResolveOffer(resolve);
      await page.clock.pauseAt(await page.evaluate(() => Date.now() + 300));
      await page.evaluate(() => (window as ProbeWindow).stepArrivalAnimations!(0));
      const source = (await pile.boundingBox())!;
      if (classicBuried) {
        // pauseAt can advance performance.now() ahead of native pointer timestamps.
        // Let the input clock catch up without stepping the flight clock or dispatching an event.
        await expect.poll(() => page.evaluate(() => new PointerEvent("pointerdown").timeStamp >= performance.now()),
          { message: "a real press must not predate the displayed Resolve offer" }).toBe(true);
        const point = await resolve.evaluate((button) => {
          const { x, y, width, height } = button.getBoundingClientRect();
          const center = { x: x + width / 2, y: y + height / 2 };
          return button.contains(document.elementFromPoint(center.x, center.y)) ? center : null;
        });
        expect(point, "the pointer must hit the displayed Resolve button").not.toBeNull();
        await page.mouse.click(point!.x, point!.y);
      } else {
        await proceed.click({ force: true });
      }

      let first: Sample | undefined;
      let last: Sample | undefined;
      let peakAspect = 0;
      let arrivalMounted = false;
      let captured: { png: string; art: Box } | undefined;
      try {
        await expect.poll(async () => {
          await page.evaluate((ms) => (window as ProbeWindow).stepArrivalAnimations!(ms), FRAME_MS);
          await page.clock.runFor(FRAME_MS);
          const { sample, mounted, released } = await page.evaluate(() => (window as ProbeWindow).arrivalProbe!());
          arrivalMounted ||= mounted;
          if (sample) {
            first ??= sample;
            last = sample;
            if (sample.cropped && centeredOnArt(sample)) peakAspect = Math.max(peakAspect, sample.aspect);
            if (cdp && !captured && sample.cropped && alignsWithArt(sample)) {
              captured = { png: await captureFlightArt(cdp, sample), art: sample.art };
              const afterCapture = await page.evaluate(() => (window as ProbeWindow).arrivalProbe!());
              expect(afterCapture.released, "the flight picture must come from a veiled frame").toBe(false);
            }
          }
          return { arrivalMounted, released };
        }, { intervals: [20], message: "the action must commit the arrival and the flight must release its tile" })
          .toEqual({ arrivalMounted: true, released: true });
      } catch (failure) {
        // Keep the assertions and timing intact; only extra evidence on timeout.
        const diagnosis = await page.evaluate((objectId) => {
          const tile = document.querySelector<HTMLElement>(`[data-permanent-card="${objectId}"]`);
          const tileVisibility = tile ? getComputedStyle(tile).visibility : null;
          const rect = tile?.getBoundingClientRect();
          const ancestors: Array<{ tag: string; visibility: string; className: string }> = [];
          for (let node: HTMLElement | null = tile; node && ancestors.length < 8; node = node.parentElement) {
            ancestors.push({
              tag: node.tagName.toLowerCase(),
              visibility: getComputedStyle(node).visibility,
              className: node.className.slice(0, 160),
            });
          }
          const flights = Array.from(document.querySelectorAll<HTMLElement>("[data-board-card-flight]"), (node) => ({
            mode: node.getAttribute("data-board-card-flight"),
            still: node.hasAttribute("data-board-card-still"),
            visibility: getComputedStyle(node).visibility,
            inlineVisibility: node.style.visibility,
            transform: node.style.transform,
            clipPath: node.style.clipPath,
          }));
          return {
            tile: tile
              ? {
                  connected: tile.isConnected,
                  visibility: tileVisibility,
                  inlineVisibility: tile.style.visibility,
                  className: tile.className,
                  rect: rect ? { x: rect.x, y: rect.y, width: rect.width, height: rect.height } : null,
                }
              : null,
            permanentCards: Array.from(document.querySelectorAll("[data-permanent-card]"), (node) =>
              node.getAttribute("data-permanent-card")),
            ancestors,
            flights,
            flashes: document.querySelectorAll("[data-arrival-flash]").length,
            stills: document.querySelectorAll("[data-board-card-still]").length,
            animations: document.getAnimations().length,
          };
        }, ARRIVAL);
        const probe = await page.evaluate(() => (window as ProbeWindow).arrivalProbe?.());
        const pollError = failure instanceof Error ? failure.message : String(failure);
        throw new Error(
          `${backend} ${scenario}: ${arrivalMounted ? "landing tile was not released" : "the action never committed the arrival"}; ` +
          `poll=${pollError} probe=${JSON.stringify(probe)} ` +
          `samples=${JSON.stringify({ first: first ?? null, last: last ?? null })} dom=${JSON.stringify(diagnosis)}`,
        );
      }
      expect(first, "the selected renderer must paint a departure while the tile is veiled").toBeDefined();
      expect(first!.cropped).toBe(false);
      expect(Math.abs(first!.flight.x + first!.flight.w / 2 - source.x - source.width / 2)).toBeLessThan(8);
      expect(Math.abs(first!.flight.y + first!.flight.h / 2 - source.y - source.height / 2)).toBeLessThan(8);
      expect(last?.cropped, "the last veiled frame must show cropped art").toBe(true);
      expect(alignsWithArt(last!), `last flight and tile art boxes: ${JSON.stringify(last)}`).toBe(true);
      expect(peakAspect, "the crop must press at touchdown then relax before release").toBeGreaterThan(last!.aspect * 1.01);
      if (cdp) {
        expect(captured, "the veiled graveyard flight must paint Llanowar Elves artwork").toBeDefined();
        await expectArtPixels(page, captured!.png, captured!.art);
      }
      const tile = page.locator(`[data-permanent-card="${ARRIVAL}"]`);
      await expect(tile.locator("img[data-permanent-art]")).toBeVisible();
    });
  }
}

test.describe("an already-open lands drawer", () => {
  test.use({ hasTouch: true });

  test("New paints the short arrival ring inside the drawer and keeps its card tappable", async ({ page }) => {
    await page.clock.install();
    const setup = state("land searched from the library");
    const searched = setup.objects[ARRIVAL]!;
    const spell = { ...setup.objects[HAND], zone: "Stack", incarnation: 2 };
    const forestIds = [21, 22, 23, 24];
    const lands = forestIds.map((id) => ({
      ...searched, id, card_id: id, zone: "Battlefield", display_visible_to_viewer: true,
      timestamp: id, entered_battlefield_turn: 1,
    }));
    const players = setup.players.map((seat) => ({ ...seat, hand: [] }));
    const cards = Object.fromEntries(lands.map((land) => [land.id, land]));
    const unknownTypes = { core_types: [], subtypes: [], supertypes: [] };
    const initial = {
      ...setup, players, next_object_id: 50, next_timestamp: 50, battlefield: forestIds,
      objects: { ...cards, [HAND]: spell, [ARRIVAL]: {
        ...searched, name: "Hidden Card", base_name: "Hidden Card", printed_ref: null, base_printed_ref: null,
        display_visible_to_viewer: false, card_types: unknownTypes, base_card_types: unknownTypes,
      } },
      stack: [{ id: HAND, source_id: HAND, controller: 0,
        kind: { type: "Spell", data: { card_id: HAND, casting_variant: "Normal", actual_mana_spent: 2 } } }],
    };
    const { deliver } = await openOnlineFixture(page, initial, {
      database: { [forest.key]: forest.card, [lore.key]: lore.card }, playerCount: 2, yourPlayer: 1,
      preferences: { cardAnimationStyle: "webgl", animationSpeedMultiplier: 2, collapseLands: "on", vfxQuality: "full" },
    });
    await expect(page.locator("[data-card-vfx-state=ready]")).toBeAttached();
    await expect(page.locator('[data-library-pile="0"]:visible').first()).toBeVisible();
    await page.getByRole("button", { name: "Open lands drawer (4 lands)", exact: true }).click();
    const drawer = page.getByRole("dialog", { name: /Lands/ });
    await expect(drawer.locator("[data-permanent-card]")).toHaveCount(4);
    await page.clock.pauseAt(await page.evaluate(() => Date.now() + 300));

    // Nature's Lore resolves on the other seat while the viewer's drawer stays open.
    deliver({
      ...initial, stack: [], battlefield: [...forestIds, ARRIVAL],
      players: players.map((seat) => seat.id === 0 ? { ...seat, library: [], graveyard: [HAND] } : seat),
      objects: { ...cards, [HAND]: { ...spell, zone: "Graveyard", incarnation: 3 }, [ARRIVAL]: {
        ...searched, zone: "Battlefield", incarnation: 2, display_visible_to_viewer: true,
        timestamp: 50, entered_battlefield_turn: 3,
      } },
    }, [
      { type: "ZoneChanged", data: { object_id: ARRIVAL, from: "Library", to: "Battlefield",
        record: { entered_incarnation: 2, library_pile_seat: 0 } } },
      { type: "ZoneChanged", data: { object_id: HAND, from: "Stack", to: "Graveyard", record: { entered_incarnation: 3 } } },
    ]);
    const representative = drawer.locator(`[data-permanent-card][data-grouped-ids~="${ARRIVAL}"]`);
    const ring = representative.locator(":scope > [data-arrival-flash]");
    await expect.poll(async () => {
      await page.clock.runFor(FRAME_MS);
      return ring.isVisible();
    }, { message: "the already-open drawer must show the short cue on its Forest representative" }).toBe(true);
    await expect(page.locator("[data-arrival-flash]")).toHaveCount(1);
    await expect(ring).toHaveCSS("pointer-events", "none");

    const box = (await ring.boundingBox())!;
    const cdp = await page.context().newCDPSession(page);
    const clip = {
      x: Math.floor(box.x + box.width / 2) - 4, y: Math.floor(box.y) - 2,
      width: 9, height: 1, scale: 1,
    };
    const captureStrip = async () => {
      const { data } = await cdp.send("Page.captureScreenshot", {
        format: "png", captureBeyondViewport: false, clip,
      });
      return page.evaluate(async (png) => {
        const bitmap = await createImageBitmap(await (await fetch(`data:image/png;base64,${png}`)).blob());
        const context = new OffscreenCanvas(bitmap.width, bitmap.height).getContext("2d")!;
        context.drawImage(bitmap, 0, 0);
        const pixels = Array.from(context.getImageData(0, 0, bitmap.width, bitmap.height).data);
        bitmap.close();
        return pixels;
      }, data);
    };
    const priorOpacity = await ring.evaluate((element) => element.style.opacity);
    let painted: number[] = [];
    let bare: number[] = [];
    try {
      painted = await captureStrip();
      await ring.evaluate((element) => { element.style.opacity = "0"; });
      bare = await captureStrip();
    } finally {
      await ring.evaluate((element, opacity) => { element.style.opacity = opacity; }, priorOpacity);
    }
    const pixels = Math.min(painted.length, bare.length) / 4;
    let warmPixels = 0;
    for (let pixel = 0; pixel < pixels; pixel++) {
      const offset = pixel * 4;
      const red = painted[offset]! - bare[offset]!;
      const green = painted[offset + 1]! - bare[offset + 1]!;
      const blue = painted[offset + 2]! - bare[offset + 2]!;
      if (red >= 24 && green >= 24 && (red + green) / 2 - blue >= 16) warmPixels++;
    }
    expect(warmPixels, "the gold ring must add a warm increase across at least five ring-edge pixels")
      .toBeGreaterThanOrEqual(5);

    const tap = await representative.evaluate((card) => {
      const receipt = { hit: false };
      Object.assign(window, { arrivalDrawerTap: receipt });
      const bounds = card.getBoundingClientRect();
      card.addEventListener("pointerdown", (event) => {
        receipt.hit = event instanceof PointerEvent && event.isTrusted && event.pointerType === "touch"
          && card.querySelector("[data-arrival-flash]") !== null;
      }, { once: true });
      return { x: bounds.x + bounds.width / 2, y: bounds.y + bounds.height / 2 };
    });
    await page.touchscreen.tap(tap.x, tap.y);
    expect(await page.evaluate(() => (window as Window & { arrivalDrawerTap?: { hit: boolean } }).arrivalDrawerTap?.hit),
      "the actual touch must reach the card while the ring is painted").toBe(true);
  });
});
