import { Blob as NodeBlob, File as NodeFile } from "node:buffer";
import { createHash, webcrypto } from "node:crypto";
import { IDBFactory } from "fake-indexeddb";
import "fake-indexeddb/auto";
import { openDB } from "idb";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import { buildBackup, buildCloudBackup } from "../backup";
import { DECK_METADATA_KEY, PREFERENCES_KEY } from "../../constants/storage";
import { installFifoWebLocks, uninstallWebLocks } from "../../test/helpers/webLocks";
import {
  CUSTOM_SLEEVES_CHANGED_EVENT, deleteCustomSleeve, listCustomSleeves, readCustomSleeve,
  renameCustomSleeve, uploadCustomSleeve,
} from "../customSleeves";

const png = [137, 80, 78, 71, 13, 10, 26, 10];
function file(type = "image/png", bytes: number[] | Uint8Array = png, name = "sleeve") {
  return new NodeFile([new Uint8Array(bytes)], name, { type }) as unknown as File;
}

const bitmap = { width: 1400, height: 1000, close: vi.fn() };

beforeEach(async () => {
  localStorage.clear();
  vi.stubGlobal("isSecureContext", true);
  installFifoWebLocks();
  for (const { hash } of await listCustomSleeves()) await deleteCustomSleeve(hash);
  bitmap.width = 1400;
  bitmap.height = 1000;
  vi.stubGlobal("createImageBitmap", vi.fn().mockResolvedValue(bitmap));
  vi.stubGlobal("crypto", webcrypto);
});

afterEach(() => {
  uninstallWebLocks();
  vi.restoreAllMocks();
  vi.unstubAllGlobals();
  vi.clearAllMocks();
});

describe("custom sleeve image preparation", () => {
  it("rejects unsupported, mislabeled, oversized and over-dimensioned uploads", async () => {
    await expect(uploadCustomSleeve(file("image/gif"))).rejects.toMatchObject({ code: "type" });
    await expect(uploadCustomSleeve(file("image/jpeg"))).rejects.toMatchObject({ code: "type" });
    await expect(uploadCustomSleeve(file("image/png", new Uint8Array(5 * 1024 * 1024 + 1))))
      .rejects.toMatchObject({ code: "size" });
    expect(createImageBitmap).not.toHaveBeenCalled();
    bitmap.height = 4097;
    await expect(uploadCustomSleeve(file())).rejects.toMatchObject({ code: "dimensions" });
    expect(bitmap.close).toHaveBeenCalledOnce();
  });

  it.each([
    ["image/png", png],
    ["image/jpeg", [255, 216, 255]],
    ["image/webp", Array.from("RIFF0000WEBP", (char) => char.charCodeAt(0))],
  ] as const)("stores the original %s bytes and MIME type", async (type, bytes) => {
    const input = file(type, [...bytes, 42]);
    const expected = await input.arrayBuffer();
    await uploadCustomSleeve(input);

    const [{ hash, image }] = await listCustomSleeves();
    expect(hash).toBe(createHash("sha256").update(new Uint8Array(expected)).digest("hex"));
    expect(image.type).toBe(type);
    expect(await image.arrayBuffer()).toEqual(expected);
    const read = await readCustomSleeve([hash]);
    expect(read?.type).toBe(type);
    expect(await read?.arrayBuffer()).toEqual(expected);
    expect(bitmap.close).toHaveBeenCalledOnce();
  });

  it("rejects images that cannot be decoded", async () => {
    vi.mocked(createImageBitmap).mockRejectedValueOnce(new Error("Corrupt image"));
    await expect(uploadCustomSleeve(file())).rejects.toMatchObject({ code: "decode" });
    expect(await listCustomSleeves()).toEqual([]);
  });
});

it("keeps images without references, deduplicates, and frees capacity on delete", async () => {
  async function upload(content: string) {
    await uploadCustomSleeve(file("image/png", [...png, ...new TextEncoder().encode(content)]));
  }

  await upload("sleeve-A");
  const [first] = await listCustomSleeves();
  expect(first.hash).toMatch(/^[a-f0-9]{64}$/);
  await upload("sleeve-A");
  await upload("sleeve-B");
  await upload("sleeve-C");
  expect(await listCustomSleeves()).toHaveLength(3);
  await expect(upload("sleeve-D")).rejects.toMatchObject({ code: "limit" });
  await upload("sleeve-A");
  expect(await (await readCustomSleeve([first.hash]))?.text()).toMatch(/sleeve-A$/);
  const choice = { custom: first.hash };
  localStorage.setItem(DECK_METADATA_KEY, JSON.stringify({
    "Moss Deck": { addedAt: 1, sleeve: { choice, updatedAt: 1 } },
  }));
  localStorage.setItem(PREFERENCES_KEY, JSON.stringify({ state: { defaultSleeve: choice } }));
  for (const backup of [buildBackup(), buildCloudBackup()]) {
    const serialized = JSON.stringify(backup);
    expect(serialized).not.toContain("sleeve-A");
    expect(serialized).not.toContain(first.hash);
  }

  const second = (await listCustomSleeves()).find(({ hash }) => hash !== first.hash)!;
  await deleteCustomSleeve(first.hash);
  expect(await readCustomSleeve([first.hash])).toBeUndefined();
  expect(await (await readCustomSleeve([first.hash, second.hash]))?.text()).toBe(await second.image.text());
  await upload("sleeve-D");
  expect(await listCustomSleeves()).toHaveLength(3);
});

it.each(["insecure window", "missing subtle", "missing locks"])("skips storage with %s", async (cause) => {
  await uploadCustomSleeve(file());
  const [{ hash }] = await listCustomSleeves();
  const request = vi.spyOn(navigator.locks, "request");
  if (cause === "insecure window") vi.stubGlobal("isSecureContext", false);
  if (cause === "missing subtle") vi.stubGlobal("crypto", {});
  if (cause === "missing locks") uninstallWebLocks();

  await expect(uploadCustomSleeve(file())).rejects.toMatchObject({ code: "secureContext" });
  await expect(listCustomSleeves()).resolves.toEqual([]);
  await expect(readCustomSleeve([hash])).resolves.toBeUndefined();
  expect(createImageBitmap).toHaveBeenCalledOnce();
  expect(request).not.toHaveBeenCalled();
});

it("maps Web Locks security failures to the secure connection error", async () => {
  vi.spyOn(navigator.locks, "request").mockRejectedValueOnce(new DOMException("Denied", "SecurityError"));
  await expect(uploadCustomSleeve(file())).rejects.toMatchObject({ code: "secureContext" });
  expect(await listCustomSleeves()).toEqual([]);
});

it("stores a capped filename default, preserves renames on duplicate upload, and clears the metadata on delete", async () => {
  const defaultName = "Moonrise".repeat(5);
  await uploadCustomSleeve(file("image/png", png, `  ${defaultName}extra.webp`));
  const [{ hash, name }] = await listCustomSleeves();
  expect(name).toBe(defaultName);

  const dispatch = vi.spyOn(window, "dispatchEvent");
  await renameCustomSleeve(hash, "  Twilight  ");
  expect(dispatch).toHaveBeenCalledWith(expect.objectContaining({ type: CUSTOM_SLEEVES_CHANGED_EVENT }));
  await uploadCustomSleeve(file("image/png", png, "duplicate.png"));
  expect(await listCustomSleeves()).toEqual([expect.objectContaining({ hash, name: "Twilight" })]);
  await renameCustomSleeve(hash, "   ");
  expect((await listCustomSleeves())[0].name).toBe(defaultName);
  await renameCustomSleeve(hash, "Twilight");

  await deleteCustomSleeve(hash);
  expect(await listCustomSleeves()).toEqual([]);
  const db = await openDB("phase-custom-sleeves", 2);
  try {
    expect(await db.get("names", hash)).toBeUndefined();
  } finally {
    db.close();
  }
  await expect(renameCustomSleeve(hash, "Deleted")).rejects.toMatchObject({ code: "storage" });
  await uploadCustomSleeve(file("image/png", png, ".png"));
  expect((await listCustomSleeves())[0].name).toBeNull();
});

it("opens a v1 database, preserves the image, and lets legacy sleeves acquire and reset a name", async () => {
  vi.stubGlobal("indexedDB", new IDBFactory());
  const legacy = await openDB("phase-custom-sleeves", 1, {
    upgrade: (db) => { db.createObjectStore("images"); },
  });
  const hash = "b".repeat(64);
  await legacy.put("images", new NodeBlob(["legacy image"], { type: "image/webp" }), hash);
  legacy.close();

  vi.resetModules();
  const migrated = await import("../customSleeves");
  const [sleeve] = await migrated.listCustomSleeves();
  expect(sleeve).toMatchObject({ hash, name: null });
  expect(sleeve.image.type).toBe("image/webp");
  expect(await sleeve.image.text()).toBe("legacy image");
  expect(await (await migrated.readCustomSleeve([hash]))?.text()).toBe("legacy image");
  await migrated.renameCustomSleeve(hash, "Legacy sleeve");
  expect((await migrated.listCustomSleeves())[0].name).toBe("Legacy sleeve");
  await migrated.renameCustomSleeve(hash, "");
  expect((await migrated.listCustomSleeves())[0].name).toBeNull();
});
