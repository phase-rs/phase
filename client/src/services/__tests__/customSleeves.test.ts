import { Blob as NodeBlob, File as NodeFile } from "node:buffer";
import { createHash, webcrypto } from "node:crypto";
import { IDBFactory } from "fake-indexeddb";
import "fake-indexeddb/auto";
import { openDB } from "idb";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import { applyBackup, buildBackup, buildCloudBackup } from "../backup";
import { DECK_METADATA_KEY, PREFERENCES_KEY } from "../../constants/storage";
import { installFifoWebLocks, testSavedDeckTxn, uninstallWebLocks } from "../../test/helpers/webLocks";
import {
  CUSTOM_SLEEVES_CHANGED_EVENT, createShareCopy, deleteCustomSleeve, ensureShareCopies, listCustomSleeves,
  MAX_SHARE_BYTES, readCustomSleeve, readShareCopy,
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
  vi.spyOn(HTMLCanvasElement.prototype, "getContext").mockReturnValue(null);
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
  const db = await openDB("phase-custom-sleeves", 3);
  try {
    expect(await db.get("names", hash)).toBeUndefined();
    expect(await db.get("shares", hash)).toBeUndefined();
  } finally {
    db.close();
  }
  await expect(renameCustomSleeve(hash, "Deleted")).rejects.toMatchObject({ code: "storage" });
  await uploadCustomSleeve(file("image/png", png, ".png"));
  expect((await listCustomSleeves())[0].name).toBeNull();
});

it.each([1, 2])("upgrades a v%i database and backfills without losing its image or name", async (version) => {
  vi.stubGlobal("indexedDB", new IDBFactory());
  const legacy = await openDB("phase-custom-sleeves", version, {
    upgrade: (db) => {
      db.createObjectStore("images");
      if (version === 2) db.createObjectStore("names");
    },
  });
  const hash = "b".repeat(64);
  await legacy.put("images", new NodeBlob(["legacy image"], { type: "image/webp" }), hash);
  if (version === 2) await legacy.put("names", { defaultName: "Filename", name: "Renamed" }, hash);
  legacy.close();

  vi.resetModules();
  const migrated = await import("../customSleeves");
  const [sleeve] = await migrated.listCustomSleeves();
  expect(sleeve).toMatchObject({ hash, name: version === 1 ? null : "Renamed", shareable: undefined });
  expect(sleeve.image.type).toBe("image/webp");
  expect(await sleeve.image.text()).toBe("legacy image");
  expect(await (await migrated.readCustomSleeve([hash]))?.text()).toBe("legacy image");
  mockShareCanvas();
  await migrated.ensureShareCopies();
  expect((await migrated.listCustomSleeves())[0]).toMatchObject({
    name: version === 1 ? null : "Renamed", shareable: true,
  });
  expect((await migrated.readShareCopy([hash]))?.type).toBe("image/jpeg");
  await migrated.renameCustomSleeve(hash, "Legacy sleeve");
  expect((await migrated.listCustomSleeves())[0].name).toBe("Legacy sleeve");
  await migrated.renameCustomSleeve(hash, "");
  expect((await migrated.listCustomSleeves())[0].name).toBe(version === 1 ? null : "Filename");
});

function mockShareCanvas({
  junkSentinel = false,
  sizeFor = (_width: number, _quality: number): number => 4,
  waitForExport = () => Promise.resolve(),
} = {}) {
  const draws = vi.fn();
  const fills = vi.fn();
  const exported = new WeakMap<Blob, { width: number; height: number }>();
  const colors = [[220, 40, 40], [40, 220, 40], [40, 40, 220], [220, 220, 40]];
  vi.mocked(HTMLCanvasElement.prototype.getContext).mockImplementation(function (this: HTMLCanvasElement) {
    const context = {
      canvas: this,
      fillStyle: "",
      fillRect(...args: number[]) { fills(this.fillStyle, ...args); },
      drawImage: draws,
      getImageData(x: number, y: number, width: number, height: number) {
        const color = colors[(x >= 16 ? 1 : 0) + (y >= 16 ? 2 : 0)];
        const data = new Uint8ClampedArray(width * height * 4);
        if (!junkSentinel) {
          for (let offset = 0; offset < data.length; offset += 4) data.set([...color, 255], offset);
        }
        return { data };
      },
    };
    return context as unknown as RenderingContext;
  });
  const exportImage = vi.spyOn(HTMLCanvasElement.prototype, "toBlob").mockImplementation(function (
    this: HTMLCanvasElement, callback, type, quality,
  ) {
    const { width, height } = this;
    const bytes = new Uint8Array(width === 32 ? 4 : sizeFor(width, quality!));
    bytes.set([255, 216, 255]);
    const blob = new NodeBlob([bytes], { type }) as unknown as Blob;
    exported.set(blob, { width, height });
    void waitForExport().then(() => callback(blob));
  });
  vi.mocked(createImageBitmap).mockImplementation(async (input) => {
    const dimensions = exported.get(input as Blob);
    return dimensions ? { ...dimensions, close: vi.fn() } : bitmap;
  });
  return { draws, fills, exportImage };
}

it("exports a centered, opaque JPEG crop and accepts a copy exactly at the byte cap", async () => {
  bitmap.width = 2400;
  bitmap.height = 1800;
  const { draws, fills, exportImage } = mockShareCanvas({
    sizeFor: (_, quality) => quality > 0.65 ? MAX_SHARE_BYTES + 1 : MAX_SHARE_BYTES,
  });
  const copy = await createShareCopy(file());
  expect(copy).toMatchObject({ type: "ready", image: { type: "image/jpeg", size: 300 * 1024 } });
  const width = 1800 * 488 / 680;
  expect(draws).toHaveBeenLastCalledWith(bitmap, (2400 - width) / 2, 0, width, 1800, 0, 0, 750, 1045);
  expect(fills.mock.calls).toEqual([
    ["rgb(220, 40, 40)", 0, 0, 16, 16],
    ["rgb(40, 220, 40)", 16, 0, 16, 16],
    ["rgb(40, 40, 220)", 0, 16, 16, 16],
    ["rgb(220, 220, 40)", 16, 16, 16, 16],
    ["#101319", 0, 0, 750, 1045],
  ]);
  expect(exportImage.mock.calls.map(([, type, quality]) => [type, quality])).toEqual([
    ["image/jpeg", 0.85], ["image/jpeg", 0.85], ["image/jpeg", 0.75], ["image/jpeg", 0.65],
  ]);
});

it("records a failed sentinel export and retries while preserving the original", async () => {
  const { exportImage } = mockShareCanvas({ junkSentinel: true });
  const input = file();
  await uploadCustomSleeve(input);
  expect(exportImage).toHaveBeenCalledOnce();
  const [{ hash, shareable }] = await listCustomSleeves();
  expect(shareable).toBe(false);
  expect(await (await readCustomSleeve([hash]))?.arrayBuffer()).toEqual(await input.arrayBuffer());
  const db = await openDB("phase-custom-sleeves", 3);
  try {
    expect(await db.get("shares", hash)).toEqual({ type: "unavailable", reason: "canvas" });
    mockShareCanvas();
    await ensureShareCopies();
    expect(await db.get("shares", hash)).toMatchObject({ type: "ready" });
    expect((await readShareCopy([hash]))?.type).toBe("image/jpeg");
  } finally {
    db.close();
  }
});

it("exhausts both quality ladders for oversized exports and does not retry a size failure", async () => {
  bitmap.width = 2400;
  bitmap.height = 1800;
  const { exportImage, draws } = mockShareCanvas({ sizeFor: () => MAX_SHARE_BYTES + 1 });
  await uploadCustomSleeve(file());
  const [{ hash, shareable }] = await listCustomSleeves();
  expect(shareable).toBe(false);
  const db = await openDB("phase-custom-sleeves", 3);
  try {
    expect(await db.get("shares", hash)).toEqual({ type: "unavailable", reason: "size" });
  } finally {
    db.close();
  }
  expect(draws.mock.lastCall?.slice(-4)).toEqual([0, 0, 562, 783]);
  expect(exportImage.mock.calls.slice(1).map(([, , quality]) => quality))
    .toEqual([0.85, 0.75, 0.65, 0.5, 0.85, 0.75, 0.65, 0.5]);

  mockShareCanvas();
  const second = file("image/png", [...png, 1], "second.png");
  await uploadCustomSleeve(second);
  const ready = (await listCustomSleeves()).find((sleeve) => sleeve.hash !== hash)!;
  await ensureShareCopies();
  expect((await readShareCopy(["missing", ready.hash]))?.type).toBe("image/jpeg");
  await expect(readShareCopy([hash, ready.hash])).resolves.toBeUndefined();
  expect((await listCustomSleeves()).find((sleeve) => sleeve.hash === hash)?.shareable).toBe(false);
});

it("keeps the original and name when adding a share row throws, then backfills on lookup", async () => {
  mockShareCanvas();
  const add = IDBObjectStore.prototype.add;
  const spy = vi.spyOn(IDBObjectStore.prototype, "add").mockImplementation(function (this: IDBObjectStore, ...args) {
    if (this.name === "shares") throw new DOMException("Full", "QuotaExceededError");
    return add.apply(this, args);
  });
  const input = file("image/png", png, "Original.png");
  await expect(uploadCustomSleeve(input)).resolves.toBeUndefined();
  const [{ hash, image, name, shareable }] = await listCustomSleeves();
  expect(name).toBe("Original");
  expect(shareable).toBeUndefined();
  expect(await image.arrayBuffer()).toEqual(await input.arrayBuffer());
  spy.mockRestore();
  expect((await readShareCopy([hash]))?.type).toBe("image/jpeg");
  expect((await listCustomSleeves())[0].shareable).toBe(true);
});

it("keeps a ready share copy when a concurrent canvas failure writes first", async () => {
  await uploadCustomSleeve(file());
  const [{ hash }] = await listCustomSleeves();
  const db = await openDB("phase-custom-sleeves", 3);
  await db.delete("shares", hash);

  let release!: () => void;
  const blocked = new Promise<void>((resolve) => { release = resolve; });
  const { exportImage } = mockShareCanvas({ waitForExport: () => blocked });
  const ready = readShareCopy([hash]);
  try {
    await vi.waitFor(() => expect(exportImage).toHaveBeenCalledOnce());
    vi.mocked(HTMLCanvasElement.prototype.getContext).mockReturnValueOnce(null);
    await expect(readShareCopy([hash])).resolves.toBeUndefined();
    expect(await db.get("shares", hash)).toEqual({ type: "unavailable", reason: "canvas" });
    release();
    await expect(ready).resolves.toMatchObject({ type: "image/jpeg" });
    expect(await db.get("shares", hash)).toMatchObject({ type: "ready" });
  } finally {
    release();
    await ready;
    db.close();
  }
});

it("does not resurrect a share row deleted while backfill is encoding", async () => {
  await uploadCustomSleeve(file());
  const [{ hash }] = await listCustomSleeves();
  let release!: () => void;
  const blocked = new Promise<void>((resolve) => { release = resolve; });
  let started!: () => void;
  const encoding = new Promise<void>((resolve) => { started = resolve; });
  mockShareCanvas({ waitForExport: () => { started(); return blocked; } });

  const backfill = ensureShareCopies();
  await encoding;
  const changed = vi.fn();
  window.addEventListener(CUSTOM_SLEEVES_CHANGED_EVENT, changed);
  try {
    await deleteCustomSleeve(hash);
    expect(changed).toHaveBeenCalledOnce();
  } finally {
    release();
    try {
      await backfill;
    } finally {
      window.removeEventListener(CUSTOM_SLEEVES_CHANGED_EVENT, changed);
    }
  }
  expect(changed).toHaveBeenCalledOnce();

  const db = await openDB("phase-custom-sleeves", 3);
  try {
    expect(await db.get("shares", hash)).toBeUndefined();
    expect(await db.get("images", hash)).toBeUndefined();
  } finally {
    db.close();
  }
});

it.each(["file", "cloud"] as const)("keeps local share copies across %s backup restore", async (origin) => {
  mockShareCanvas();
  await uploadCustomSleeve(file("image/png", png, "Sleeve.png"));
  const [{ hash }] = await listCustomSleeves();
  const share = await readShareCopy([hash]);
  expect(share?.type).toBe("image/jpeg");
  const backup = origin === "file" ? buildBackup() : buildCloudBackup();
  const serialized = JSON.stringify(backup);
  expect(serialized).not.toContain(hash);
  expect(serialized).not.toContain('"shares"');
  applyBackup(testSavedDeckTxn, backup, "overwrite", origin);
  expect(await listCustomSleeves()).toEqual([expect.objectContaining({ hash, name: "Sleeve", shareable: true })]);
  expect(await (await readShareCopy([hash]))?.arrayBuffer()).toEqual(await share?.arrayBuffer());
});

it("only retries canvas failures during an explicit ensure and skips unchanged status writes", async () => {
  const { exportImage } = mockShareCanvas({ junkSentinel: true });
  await uploadCustomSleeve(file());
  const [{ hash, shareable }] = await listCustomSleeves();
  expect(shareable).toBe(false);
  expect(exportImage).toHaveBeenCalledOnce();
  const dispatch = vi.spyOn(window, "dispatchEvent");

  await expect(readShareCopy([hash])).resolves.toBeUndefined();
  expect(exportImage).toHaveBeenCalledOnce();

  await ensureShareCopies();
  expect(exportImage).toHaveBeenCalledTimes(2);
  expect(dispatch).not.toHaveBeenCalledWith(expect.objectContaining({ type: CUSTOM_SLEEVES_CHANGED_EVENT }));
});
