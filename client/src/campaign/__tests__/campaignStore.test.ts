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
    const created = await useCampaignStore.getState().create("  Primeira  ");
    expect(created?.name).toBe("Primeira");

    useCampaignStore.setState({ saves: [], status: "idle" });
    await useCampaignStore.getState().hydrate();
    const { saves, status } = useCampaignStore.getState();
    expect(status).toBe("ready");
    expect(saves.map((s) => s.id)).toEqual([created?.id]);
  });

  it("refuses an empty name without writing anything", async () => {
    expect(await useCampaignStore.getState().create("   ")).toBeNull();
    expect(await listCampaignSaves()).toHaveLength(0);
  });

  it("removes a campaign from memory and storage", async () => {
    const created = await useCampaignStore.getState().create("A");
    await useCampaignStore.getState().remove(created!.id);
    expect(useCampaignStore.getState().saves).toHaveLength(0);
    expect(await listCampaignSaves()).toHaveLength(0);
  });

  it("imports an exported campaign under a new id, never overwriting", async () => {
    const created = await useCampaignStore.getState().create("Original");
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

describe("campaign store: opening boosters", () => {
  it("persists the opened cards and the advanced random state", async () => {
    const { testPool } = await import("./fixtures");
    const { resetLimitedPoolsCache } = await import("../persistence/limitedPools");
    resetLimitedPoolsCache();
    vi.stubGlobal("__DRAFT_POOLS_URL__", "/draft-pools.json");
    vi.stubGlobal("fetch", vi.fn(async () => new Response(JSON.stringify({ TST: testPool() }))));

    const created = (await useCampaignStore.getState().create("Abrir"))!;
    const boosters = await useCampaignStore.getState().openBoosters(created.id, "TST", 2);
    expect(boosters).toHaveLength(2);

    useCampaignStore.setState({ saves: [], status: "idle" });
    await useCampaignStore.getState().hydrate();
    const [reloaded] = useCampaignStore.getState().saves;
    expect(Object.values(reloaded.inventory).reduce((a, b) => a + b, 0)).toBe(16);
    expect(reloaded.rngState).not.toBe(created.rngState);

    await expect(useCampaignStore.getState().openBoosters(created.id, "NOPE", 1)).rejects.toBeInstanceOf(RangeError);
    expect(await useCampaignStore.getState().openBoosters("missing", "TST", 1)).toBeNull();
    vi.unstubAllGlobals();
  });
});

describe("campaign store: decks", () => {
  it("creates, edits, persists and removes a deck", async () => {
    const created = (await useCampaignStore.getState().create("Decks"))!;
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
