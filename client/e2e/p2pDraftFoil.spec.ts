import { readFileSync } from "node:fs";
import { access, readFile } from "node:fs/promises";
import { expect, test, type Page } from "@playwright/test";
import { printingsFixtureBody, printingsFixtureWidth } from "../src/services/__tests__/printingsFixture.ts";

type OpenOutcome = { status: string; error?: string | null };

type PodStatus = {
  status?: string;
  seat: number | null;
  error: string | null;
  launch: { type: string; localSeat: number; opponentSeat: number | null; reserved: boolean } | null;
};

function call<T>(page: Page, method: string, ...args: unknown[]): Promise<T> {
  return page.evaluate(({ method, args }) => {
    const proof = Reflect.get(globalThis, "draftFoilProof") as Record<string, (...args: unknown[]) => unknown>;
    return proof[method](...args);
  }, { method, args }) as Promise<T>;
}

const proofUrl = "http://127.0.0.1:4174/p2p-settlement-proof.html";
const ratPrintingId = "4490ce65-c73a-4809-abd1-ccc3175bd2a4";
const ratOracleId = "d6ee6cc1-902d-4f56-afa5-6fa4813bfbbc";
const ratImage = `https://cards.scryfall.io/normal/front/4/4/${ratPrintingId}.jpg`;
const printings = {
  [ratOracleId]: [{
    id: ratPrintingId, set: "isd", set_name: "Innistrad", collector_number: "120",
    games: ["paper", "mtgo"], finishes: ["nonfoil", "foil"], released_at: "2011-09-30",
    border_color: "black", frame_effects: [], full_art: false,
    faces: [{ normal: ratImage }],
  }],
};
const manifest = readFileSync(new URL("../../data-files.json", import.meta.url), "utf8");
const shardWidth = printingsFixtureWidth(JSON.parse(manifest));

async function cardFixture(file: string, key: string) {
  const text = await readFile(new URL(`../../crates/engine/tests/fixtures/integration_cards/${file}.jsonl`, import.meta.url), "utf8");
  const row = text.trimEnd().split("\n").map((line) => JSON.parse(line) as { key: string; card: unknown })
    .find((entry) => entry.key === key);
  if (!row) throw new Error(`Missing engine card fixture: ${key}`);
  return row.card;
}

async function proofCards() {
  return { "typhoid rats": await cardFixture("t", "typhoid rats"), forest: await cardFixture("f", "forest") };
}

test("draft worker initializers keep the selected finish", async ({ page }) => {
  const cards = await proofCards();
  await page.route("**/card-data.json", (route) => route.fulfill({ json: cards }));
  await page.goto(proofUrl);
  await page.waitForFunction(() => typeof Reflect.get(globalThis, "draftWorkerInitializersKeepTheSelectedFinish") === "function");
  await page.evaluate(() => Reflect.get(globalThis, "draftWorkerInitializersKeepTheSelectedFinish")());
});

for (const kind of ["Premier", "Sealed"] as const) {
  test(`P2P ${kind} launch shows the selected foil after real room attachment`, { tag: kind === "Sealed" ? "@smoke" : [] }, async ({ browser, page }) => {
    test.setTimeout(240_000);
    const contexts = await Promise.all(Array.from({ length: 3 }, () => browser.newContext({ serviceWorkers: "block" })));
    try {
      const pages = [page, ...await Promise.all(contexts.map((context) => context.newPage()))];
      const peers = new Map<string, Page>();
      const connections = new Map<string, Map<Page, Page>>();
      const cards = await proofCards();
      const diagnostics = pages.map(() => new Set<string>());
      const readStatuses = () => Promise.all(pages.map(async (endpoint, index) => ({
        ...await call<PodStatus>(endpoint, "status"),
        refusals: [...diagnostics[index]],
      })));

      await Promise.all(pages.map(async (endpoint, index) => {
        endpoint.on("console", (message) => {
          const warning = message.text();
          if (warning.startsWith("[DraftPeerSession]") || warning.startsWith("[P2PDraftGuest] Reserved launch refused")) {
            diagnostics[index].add(warning);
          }
        });
        await endpoint.route("**/card-data.json", (route) => route.fulfill({ json: cards }));
        await endpoint.route(/\/scryfall-[^/]+\.json(?:\?|$)/, async (route) => {
          const name = new URL(route.request().url()).pathname.split("/").pop() ?? "";
          // The proof server needs the exact printing even when dist only
          // contains the generated full catalog and singleton sidecar.
          const fixture = printingsFixtureBody(printings, name, shardWidth);
          if (fixture !== undefined) {
            await route.fulfill({ json: fixture });
            return;
          }
          const built = new URL(`../dist/${name}`, import.meta.url);
          if (await access(built).then(() => true, () => false)) {
            await route.fulfill({ path: decodeURIComponent(built.pathname), contentType: "application/json" });
          } else {
            await route.fulfill({ status: 404 });
          }
        });
        await endpoint.route("https://cards.scryfall.io/**", (route) => route.fulfill({
          contentType: "image/svg+xml",
          body: '<svg xmlns="http://www.w3.org/2000/svg" width="240" height="336"><rect width="240" height="336" fill="#334155"/></svg>',
        }));
        await endpoint.exposeFunction("registerDraftFoilPeer", (id: string) => { peers.set(id, endpoint); });
        await endpoint.exposeFunction("dialDraftFoilPeer", async (host: string, guest: string, id: string) => {
          const target = peers.get(host);
          if (!target || target === endpoint) throw new Error(`Missing remote peer: ${host}`);
          connections.set(id, new Map([[endpoint, target], [target, endpoint]]));
          await target.evaluate(({ host, guest, id }) =>
            Reflect.get(globalThis, "acceptDraftFoilDial")(host, guest, id), { host, guest, id });
        });
        await endpoint.exposeFunction("relayDraftFoilBytes", async (id: string, bytes: number[]) => {
          const target = connections.get(id)?.get(endpoint);
          if (!target) throw new Error(`Missing peer link: ${id}`);
          await target.evaluate(({ id, bytes }) => {
            Reflect.get(globalThis, "receiveDraftFoilBytes")(id, bytes);
          }, { id, bytes });
        });
        await endpoint.goto(proofUrl);
        await endpoint.waitForFunction(() => Boolean(Reflect.get(globalThis, "draftFoilProof")));
        const turnUrl = await call<string>(endpoint, "install");
        await endpoint.route(turnUrl, (route) => route.fulfill({
          headers: { "access-control-allow-origin": "*" },
          json: { iceServers: [{ urls: "turn:proof.invalid:3478", username: "proof", credential: "proof" }] },
        }));
      }));

      const hosted = await call<OpenOutcome>(page, "host", kind);
      expect(hosted.status, hosted.error ?? `Hosting ${kind} returned ${hosted.status}`).toBe("opened");
      for (const [index, guest] of pages.entries()) {
        if (index === 0) continue;
        const joined = await call<OpenOutcome>(guest, "join", index);
        expect(joined.status, joined.error ?? `Seat ${index} join returned ${joined.status}`).toBe("opened");
        expect(await call<PodStatus>(guest, "status")).toMatchObject({ seat: index });
      }
      await call(page, "start");
      await expect.poll(async () => {
        const statuses = await Promise.all(pages.map((endpoint) => call<PodStatus>(endpoint, "status")));
        if (kind === "Premier") await Promise.all(pages.map((endpoint) => call(endpoint, "pick")));
        return statuses.map(({ status }) => status);
      }, { timeout: 120_000 }).toEqual(pages.map(() => "Deckbuilding"));
      for (const endpoint of pages) {
        expect(await call<number>(endpoint, "submit")).toBeGreaterThanOrEqual(34);
      }
      await expect.poll(readStatuses).toEqual(pages.map(() => expect.objectContaining({
        error: null,
        refusals: [],
        launch: expect.objectContaining({ reserved: true }),
      })));

      const statuses = await readStatuses();
      const launch = statuses.map(({ launch }) => launch).find((launch) =>
        launch?.type === "HumanHost" && launch.localSeat > 0);
      if (!launch || launch.opponentSeat === null) throw new Error("Expected a human match outside the coordinator's seat");
      expect(launch.reserved).toBe(true);
      expect(statuses[launch.opponentSeat].launch?.reserved).toBe(true);
      const players = [pages[launch.localSeat], pages[launch.opponentSeat]];
      const host = call<string>(players[0], "enter");
      void host.catch(() => {});
      await expect.poll(() => peers.size).toBe(5);
      const guest = call<string>(players[1], "enter");
      const gameIds = await Promise.all([host, guest]);
      expect(gameIds[0]).toMatch(/^draft-match-/);
      expect(gameIds[1]).toBe(gameIds[0]);
      expect(connections.size).toBe(4);

      const prompts = new Set<string>();
      await expect.poll(async () => {
        for (const player of players) {
          const prompt = await call<string | undefined>(player, "pregame");
          if (prompt) prompts.add(prompt);
        }
        return Promise.all(players.map((player) => call(player, "waiting")));
      }).toEqual(["Priority", "Priority"]);
      expect([...prompts]).toEqual(expect.arrayContaining(["ChooseStartingPlayer", "MulliganDecision"]));
      for (const [seat, player] of players.entries()) {
        const card = await call<{ seat: number; objectId: number; printing: unknown }>(player, "render");
        expect(card.seat).toBe(seat);
        expect(card.printing).toMatchObject({
          set_code: "isd", collector_number: "120", resolved_finish: { foil: "standard" },
        });
        const rendered = player.locator(`[data-object-id="${card.objectId}"]`);
        const image = rendered.getByRole("img", { name: "Typhoid Rats" });
        await expect(image).toBeVisible();
        await expect(image).toHaveAttribute("src", new RegExp(ratPrintingId));
        await expect(rendered.locator('[data-card-foil="standard"]')).toBeVisible();
      }
    } finally {
      await Promise.all(contexts.map((context) => context.close()));
    }
  });
}
