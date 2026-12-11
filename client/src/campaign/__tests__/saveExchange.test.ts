import { describe, expect, it } from "vitest";

import { EXPORT_FORMAT, SAVE_SCHEMA_VERSION } from "../config/campaignConfig";
import { exportFileName, parseImport, serializeExport } from "../core/exchange";
import { migrateSave, type SaveMigration } from "../core/migrations";
import { assertValidSave, createCampaignSave, normalizeCampaignName } from "../core/save";
import { CampaignImportError } from "../core/types";

const NOW = "2026-12-10T12:00:00.000Z";
const make = (name = "Minha Campanha") =>
  createCampaignSave({ id: "abc", name, startEdition: "TST", now: NOW, seed: 123 });

describe("campaign save", () => {
  it("creates a valid current-version save from the given inputs", () => {
    const save = make();
    expect(save.schemaVersion).toBe(SAVE_SCHEMA_VERSION);
    expect(save.createdAt).toBe(NOW);
    expect(save.updatedAt).toBe(NOW);
    expect(save.seed).toBe(123);
    // The starter kit already drew 12 booster seeds from the sequence.
    expect(save.rngState).not.toBe(123);
    expect(save.sealedBoosters).toHaveLength(12);
    expect(save.sealedBoosters.every((b) => b.kit && b.setCode === "TST")).toBe(true);
    expect(save.wildcards).toEqual({ common: 4, uncommon: 2, rare: 1, mythic: 0 });
    expect(save.gold).toBe(0);
    expect(() => assertValidSave(save)).not.toThrow();
  });

  it("normalizes names: trims, collapses spaces, bounds length, rejects empty", () => {
    expect(normalizeCampaignName("  a   b ")).toBe("a b");
    expect(normalizeCampaignName("   ")).toBeNull();
    expect(normalizeCampaignName("x".repeat(100))).toHaveLength(40);
  });

  it.each([
    ["not an object", 5],
    ["wrong version", { ...make(), schemaVersion: 99 }],
    ["empty id", { ...make(), id: "" }],
    ["blank name", { ...make(), name: "  " }],
    ["bad date", { ...make(), createdAt: "ontem" }],
    ["negative gold", { ...make(), gold: -1 }],
    ["fractional gold", { ...make(), gold: 1.5 }],
    ["seed too large", { ...make(), seed: 2 ** 32 }],
    ["missing inventory", { ...make(), inventory: undefined }],
    ["decks not an array", { ...make(), decks: {} }],
    ["deck with foil key", { ...make(), decks: [{ id: "d", name: "D", format: "limited", main: { "A:1:foil": 1 }, side: {}, basics: { Plains: 0, Island: 0, Swamp: 0, Mountain: 0, Forest: 0 } }] }],
    ["deck with unknown format", { ...make(), decks: [{ id: "d", name: "D", format: "brawl", main: {}, side: {}, basics: { Plains: 0, Island: 0, Swamp: 0, Mountain: 0, Forest: 0 } }] }],
    ["deck missing basics", { ...make(), decks: [{ id: "d", name: "D", format: "limited", main: {}, side: {} }] }],
    ["duplicate deck ids", { ...make(), decks: [1, 2].map(() => ({ id: "d", name: "D", format: "limited", main: {}, side: {}, basics: { Plains: 0, Island: 0, Swamp: 0, Mountain: 0, Forest: 0 } })) }],
    ["negative copies", { ...make(), inventory: { "A:1": -1 } }],
  ])("rejects an invalid save (%s)", (_label, value) => {
    expect(() => assertValidSave(value)).toThrow(CampaignImportError);
  });
});

describe("campaign migrations", () => {
  it("upgrades a v2 save to the current version with an empty deck list", () => {
    const { decks: _decks, ...v2 } = { ...make(), schemaVersion: 2 };
    const out = migrateSave(v2);
    expect(out.decks).toEqual([]);
    expect(() => assertValidSave(out)).not.toThrow();
  });

  it("gives decks of a v3 save the Limited format", () => {
    const basics = { Plains: 0, Island: 0, Swamp: 0, Mountain: 0, Forest: 0 };
    const v3 = { ...make(), schemaVersion: 3, decks: [{ id: "d", name: "D", main: { "A:1": 1 }, side: {}, basics }] };
    const out = migrateSave(v3);
    expect((out.decks as { format: string }[])[0].format).toBe("limited");
    expect(() => assertValidSave(out)).not.toThrow();
  });

  const addField: SaveMigration = (s) => ({ ...s, extra: true });

  it("applies each step in order and stamps the new version", () => {
    const steps = { 1: addField, 2: (s: Record<string, unknown>) => ({ ...s, second: 1 }) };
    const out = migrateSave({ schemaVersion: 1 }, steps, 3);
    expect(out).toEqual({ schemaVersion: 3, extra: true, second: 1 });
  });

  it("does not mutate its input", () => {
    const input = { schemaVersion: 1 };
    migrateSave(input, { 1: addField }, 2);
    expect(input).toEqual({ schemaVersion: 1 });
  });

  it("refuses saves from a newer app and reports a gap in the table", () => {
    expect(() => migrateSave({ schemaVersion: 5 }, {}, 2)).toThrowError(
      expect.objectContaining({ code: "newer-version" }),
    );
    expect(() => migrateSave({ schemaVersion: 1 }, {}, 2)).toThrow(CampaignImportError);
  });

  it("rejects non-objects and a missing version", () => {
    expect(() => migrateSave(null)).toThrow(CampaignImportError);
    expect(() => migrateSave([])).toThrow(CampaignImportError);
    expect(() => migrateSave({})).toThrow(CampaignImportError);
  });

  it("upgrades a real v1 save to the current schema with an empty inventory", () => {
    const v1 = { ...make(), schemaVersion: 1 } as Record<string, unknown>;
    delete v1.inventory;
    const out = migrateSave(v1);
    expect(out.schemaVersion).toBe(SAVE_SCHEMA_VERSION);
    expect(out.inventory).toEqual({});
    expect(() => assertValidSave(out)).not.toThrow();
  });
});

describe("campaign export / import", () => {
  it("round-trips a save", () => {
    const save = make();
    expect(parseImport(serializeExport(save, NOW))).toEqual(save);
  });

  it("reports the specific failure for bad files", () => {
    const code = (text: string) => {
      try {
        parseImport(text);
      } catch (e) {
        return (e as CampaignImportError).code;
      }
      return null;
    };
    expect(code("{oops")).toBe("invalid-json");
    expect(code(JSON.stringify({ hello: 1 }))).toBe("not-a-campaign-file");
    expect(code(JSON.stringify({ format: EXPORT_FORMAT, save: { schemaVersion: 1 } }))).toBe(
      "invalid-save",
    );
    expect(
      code(JSON.stringify({ format: EXPORT_FORMAT, save: { ...make(), schemaVersion: 999 } })),
    ).toBe("newer-version");
  });

  it("builds a filesystem-safe file name from accented names", () => {
    expect(exportFileName(make("Campanha Épica!"))).toBe("phase-campaign-campanha-epica.json");
    expect(exportFileName(make("???"))).toBe("phase-campaign-save.json");
  });
});
