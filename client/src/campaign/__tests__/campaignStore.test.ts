import "fake-indexeddb/auto";

import { beforeEach, describe, expect, it, vi } from "vitest";

import { CampaignImportError } from "../core/types";
import { resetCampaignDbHandle, listCampaignSaves } from "../persistence/campaignDb";
import { useCampaignStore } from "../store/campaignStore";

beforeEach(async () => {
  for (const s of await listCampaignSaves()) await useCampaignStore.getState().remove(s.id);
  resetCampaignDbHandle();
  useCampaignStore.setState({ saves: [], status: "idle" });
});

describe("campaign store", () => {
  it("creates, persists and rehydrates a campaign", async () => {
    const created = await useCampaignStore.getState().create("  Primeira  ", "TST");
    expect(created?.name).toBe("Primeira");

    useCampaignStore.setState({ saves: [], status: "idle" });
    await useCampaignStore.getState().hydrate();
    const { saves, status } = useCampaignStore.getState();
    expect(status).toBe("ready");
    expect(saves.map((s) => s.id)).toEqual([created?.id]);
  });

  it("refuses an empty name without writing anything", async () => {
    expect(await useCampaignStore.getState().create("   ", "TST")).toBeNull();
    expect(await listCampaignSaves()).toHaveLength(0);
  });

  it("removes a campaign from memory and storage", async () => {
    const created = await useCampaignStore.getState().create("A", "TST");
    await useCampaignStore.getState().remove(created!.id);
    expect(useCampaignStore.getState().saves).toHaveLength(0);
    expect(await listCampaignSaves()).toHaveLength(0);
  });

  it("imports an exported campaign under a new id, never overwriting", async () => {
    const created = await useCampaignStore.getState().create("Original", "TST");
    const file = useCampaignStore.getState().exportSave(created!.id)!;
    expect(file.filename).toBe("phase-campaign-original.json");

    const imported = await useCampaignStore.getState().importText(file.contents);
    expect(imported.id).not.toBe(created!.id);
    expect(imported.name).toBe("Original");
    expect(imported.seed).toBe(created!.seed);
    expect(useCampaignStore.getState().saves).toHaveLength(2);
  });

  it("rejects a bad import and leaves the list unchanged", async () => {
    await expect(useCampaignStore.getState().importText("nope")).rejects.toBeInstanceOf(
      CampaignImportError,
    );
    expect(useCampaignStore.getState().saves).toHaveLength(0);
  });

  it("returns null when exporting an unknown id", () => {
    expect(useCampaignStore.getState().exportSave("missing")).toBeNull();
  });
});

describe("campaign store: sealed boosters", () => {
  it("opens a kit booster, saves the cards and removes it from the shelf", async () => {
    const { testPool } = await import("./fixtures");
    const { resetLimitedPoolsCache } = await import("../persistence/limitedPools");
    resetLimitedPoolsCache();
    vi.stubGlobal("__DRAFT_POOLS_URL__", "/draft-pools.json");
    vi.stubGlobal("fetch", vi.fn(async () => new Response(JSON.stringify({ tst: testPool() }))));

    const created = (await useCampaignStore.getState().create("Abrir", "TST"))!;
    expect(created.sealedBoosters).toHaveLength(12);
    const first = created.sealedBoosters[0];
    const opened = await useCampaignStore.getState().openBooster(created.id, first.id);
    expect(opened?.godPack).toBe(false); // the kit never holds a god pack
    expect(opened?.cards).toHaveLength(8);

    useCampaignStore.setState({ saves: [], status: "idle" });
    await useCampaignStore.getState().hydrate();
    const [reloaded] = useCampaignStore.getState().saves;
    expect(reloaded.sealedBoosters).toHaveLength(11);
    expect(Object.values(reloaded.inventory).reduce((a, b) => a + b, 0)).toBe(8);

    expect(await useCampaignStore.getState().openBooster(created.id, first.id)).toBeNull();
    expect(await useCampaignStore.getState().openBooster("missing", "b1")).toBeNull();
    vi.unstubAllGlobals();
  });

  it("buys boosters with gold and refuses when short", async () => {
    const { testPool } = await import("./fixtures");
    const { resetLimitedPoolsCache } = await import("../persistence/limitedPools");
    resetLimitedPoolsCache();
    vi.stubGlobal("__DRAFT_POOLS_URL__", "/draft-pools.json");
    vi.stubGlobal("fetch", vi.fn(async () => new Response(JSON.stringify({ tst: testPool() }))));
    const created = (await useCampaignStore.getState().create("Loja", "TST"))!;
    const purchase = { kind: "edition", setCode: "TST", bundle: 1 } as const;
    expect(await useCampaignStore.getState().buyBoosters(created.id, purchase)).toEqual({ ok: false, reason: "insufficient-gold" });
    const rich = { ...useCampaignStore.getState().saves[0], gold: 300 };
    useCampaignStore.setState({ saves: [rich] });
    expect(await useCampaignStore.getState().buyBoosters(created.id, purchase)).toEqual({ ok: true });
    const after = useCampaignStore.getState().saves[0];
    expect(after.gold).toBe(50);
    expect(after.sealedBoosters).toHaveLength(13);
    vi.unstubAllGlobals();
  });
});

describe("campaign store: decks", () => {
  it("creates, edits, persists and removes a deck", async () => {
    const created = (await useCampaignStore.getState().create("Decks", "TST"))!;
    const deck = (await useCampaignStore.getState().createDeck(created.id, " Verde "))!;
    expect(deck.name).toBe("Verde");
    expect(await useCampaignStore.getState().createDeck(created.id, "  ")).toBeNull();
    expect(await useCampaignStore.getState().createDeck("missing", "X")).toBeNull();

    expect(await useCampaignStore.getState().saveDeck(created.id, { ...deck, name: "Verde 2" })).toBe(true);
    useCampaignStore.setState({ saves: [], status: "idle" });
    await useCampaignStore.getState().hydrate();
    const [reloaded] = useCampaignStore.getState().saves;
    expect(reloaded.decks.map((d) => d.name)).toEqual(["Verde 2"]);

    await useCampaignStore.getState().removeDeck(created.id, deck.id);
    expect(useCampaignStore.getState().saves[0].decks).toEqual([]);
  });
});
