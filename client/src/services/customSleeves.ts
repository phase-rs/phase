import { openDB, type DBSchema, type IDBPDatabase, type IDBPObjectStore } from "idb";
import { MAX_SHARE_BYTES } from "./sharedSleeveImage";

export { MAX_SHARE_BYTES } from "./sharedSleeveImage";

export const CUSTOM_SLEEVE_MIME_TYPES = ["image/png", "image/jpeg", "image/webp"] as const;
const MAX_INPUT_BYTES = 5 * 1024 * 1024;
const MAX_DIMENSION = 4096;
const MAX_IMAGES = 3;
const SHARE_ASPECT = 488 / 680;
const SHARE_QUALITIES = [0.85, 0.75, 0.65, 0.5] as const;
const SHARE_STORE = "shares";
export const MAX_CUSTOM_SLEEVE_NAME_LENGTH = 40;
const IMAGE_STORE = "images";
const NAME_STORE = "names";
const IMAGE_WRITE_LOCK = "phase-custom-sleeve-images";
export const CUSTOM_SLEEVES_CHANGED_EVENT = "phase-custom-sleeves-changed";

export type CustomSleeveErrorCode = "type" | "size" | "dimensions" | "decode" | "storage" | "limit" | "secureContext";
export class CustomSleeveError extends Error {
  constructor(readonly code: CustomSleeveErrorCode) {
    super(code);
  }
}

function isCustomSleeveMimeType(mimeType: string): boolean {
  return CUSTOM_SLEEVE_MIME_TYPES.some((type) => type === mimeType);
}

function isCustomSleeveImage(image: Blob | undefined): image is Blob {
  return image !== undefined && isCustomSleeveMimeType(image.type);
}

function matchesFormat(type: string, bytes: Uint8Array): boolean {
  switch (type) {
    case "image/png":
      return [137, 80, 78, 71, 13, 10, 26, 10].every((byte, index) => bytes[index] === byte);
    case "image/jpeg":
      return bytes[0] === 255 && bytes[1] === 216 && bytes[2] === 255;
    case "image/webp":
      return String.fromCharCode(...bytes.slice(0, 4)) === "RIFF" &&
        String.fromCharCode(...bytes.slice(8, 12)) === "WEBP";
    default:
      return false;
  }
}

async function validateCustomSleeve(file: File): Promise<void> {
  if (!isCustomSleeveMimeType(file.type)) throw new CustomSleeveError("type");
  if (file.size > MAX_INPUT_BYTES) throw new CustomSleeveError("size");
  if (!matchesFormat(file.type, new Uint8Array(await file.slice(0, 12).arrayBuffer()))) {
    throw new CustomSleeveError("type");
  }

  let bitmap: ImageBitmap;
  try {
    bitmap = await createImageBitmap(file);
  } catch {
    throw new CustomSleeveError("decode");
  }
  try {
    const { width, height } = bitmap;
    if (!width || !height || width > MAX_DIMENSION || height > MAX_DIMENSION) {
      throw new CustomSleeveError("dimensions");
    }
  } finally {
    bitmap.close();
  }
}

type ShareCopy =
  | { type: "ready"; image: Blob }
  | { type: "unavailable"; reason: "canvas" | "size" };

function shareCanvas(width: number, height: number): CanvasRenderingContext2D {
  const canvas = document.createElement("canvas");
  canvas.width = width;
  canvas.height = height;
  const context = canvas.getContext("2d", { alpha: false });
  if (!context) throw new Error("Canvas unavailable");
  return context;
}

function exportJpeg(canvas: HTMLCanvasElement, quality: number): Promise<Blob> {
  return new Promise((resolve, reject) => {
    canvas.toBlob((blob) => {
      if (blob?.type === "image/jpeg") resolve(blob);
      else reject(new Error("JPEG export unavailable"));
    }, "image/jpeg", quality);
  });
}

async function verifyShareExport(): Promise<boolean> {
  const colors = [[220, 40, 40], [40, 220, 40], [40, 40, 220], [220, 220, 40]];
  const context = shareCanvas(32, 32);
  for (const [index, color] of colors.entries()) {
    context.fillStyle = `rgb(${color.join(", ")})`;
    context.fillRect((index % 2) * 16, Math.floor(index / 2) * 16, 16, 16);
  }
  const sentinel = await createImageBitmap(await exportJpeg(context.canvas, SHARE_QUALITIES[0]));
  try {
    if (sentinel.width !== 32 || sentinel.height !== 32) return false;
    const readback = shareCanvas(32, 32);
    readback.drawImage(sentinel, 0, 0);
    return colors.every((color, index) => {
      // Sample the interior of each quadrant to avoid JPEG bleed across its edges.
      const { data } = readback.getImageData((index % 2) * 16 + 4, Math.floor(index / 2) * 16 + 4, 8, 8);
      const sums = [0, 0, 0];
      for (let offset = 0; offset < data.length; offset += 4) {
        for (const channel of [0, 1, 2]) sums[channel] += data[offset + channel];
      }
      return color.every((value, channel) => Math.abs(value - sums[channel] / 64) <= 24);
    });
  } finally {
    sentinel.close();
  }
}

export async function createShareCopy(original: Blob): Promise<ShareCopy> {
  const unavailable: ShareCopy = { type: "unavailable", reason: "canvas" };
  try {
    if (!await verifyShareExport()) return unavailable;
    const bitmap = await createImageBitmap(original);
    try {
      const cropWidth = Math.min(bitmap.width, bitmap.height * SHARE_ASPECT);
      const cropHeight = Math.min(bitmap.height, bitmap.width / SHARE_ASPECT);
      const maxWidth = Math.min(cropWidth, 750);
      for (const scale of [1, 0.75]) {
        const width = Math.max(1, Math.floor(maxWidth * scale));
        const height = Math.round(width / SHARE_ASPECT);
        const context = shareCanvas(width, height);
        context.fillStyle = "#101319";
        context.fillRect(0, 0, width, height);
        context.drawImage(bitmap, (bitmap.width - cropWidth) / 2, (bitmap.height - cropHeight) / 2,
          cropWidth, cropHeight, 0, 0, width, height);
        for (const quality of SHARE_QUALITIES) {
          const image = await exportJpeg(context.canvas, quality);
          if (image.size > MAX_SHARE_BYTES) continue;
          if (!matchesFormat("image/jpeg", new Uint8Array(await image.slice(0, 3).arrayBuffer()))) return unavailable;
          const decoded = await createImageBitmap(image);
          try {
            return decoded.width === width && decoded.height === height ? { type: "ready", image } : unavailable;
          } finally {
            decoded.close();
          }
        }
      }
      return { type: "unavailable", reason: "size" };
    } finally {
      bitmap.close();
    }
  } catch {
    return unavailable;
  }
}

interface CustomSleeveDB extends DBSchema {
  images: { key: string; value: Blob };
  shares: { key: string; value: ShareCopy };
  names: { key: string; value: { defaultName: string; name?: string } };
}
let database: Promise<IDBPDatabase<CustomSleeveDB>> | undefined;
function imageDatabase() {
  database ??= openDB<CustomSleeveDB>("phase-custom-sleeves", 3, {
    upgrade: (db, oldVersion) => {
      if (oldVersion < 1) db.createObjectStore(IMAGE_STORE);
      if (oldVersion < 2) db.createObjectStore(NAME_STORE);
      if (oldVersion < 3) db.createObjectStore(SHARE_STORE);
    },
    blocking: (_oldVersion, _newVersion, event) => {
      (event.target as IDBDatabase).close();
      database = undefined;
    },
  }).catch((error) => {
    database = undefined;
    throw error;
  });
  return database;
}

export function supportsCustomSleeves(): boolean {
  return typeof window !== "undefined" && window.isSecureContext &&
    typeof globalThis.crypto?.subtle?.digest === "function" &&
    typeof navigator.locks?.request === "function";
}

type SleeveStoreName = typeof IMAGE_STORE | typeof NAME_STORE;
type SleeveStore<Name extends SleeveStoreName> =
  IDBPObjectStore<CustomSleeveDB, [typeof IMAGE_STORE, typeof NAME_STORE], Name, "readwrite">;

async function withImageWriteLock(write: (db: IDBPDatabase<CustomSleeveDB>) => Promise<boolean>): Promise<void> {
  if (!supportsCustomSleeves()) throw new CustomSleeveError("secureContext");
  try {
    const changed = await navigator.locks.request(IMAGE_WRITE_LOCK, { mode: "exclusive" }, async () => {
      return write(await imageDatabase());
    });
    if (changed) window.dispatchEvent(new Event(CUSTOM_SLEEVES_CHANGED_EVENT));
  } catch (error) {
    if (!supportsCustomSleeves() || (error instanceof DOMException && error.name === "SecurityError")) {
      throw new CustomSleeveError("secureContext");
    }
    throw error;
  }
}

async function writeImages(
  write: (images: SleeveStore<typeof IMAGE_STORE>, names: SleeveStore<typeof NAME_STORE>) => Promise<boolean>,
): Promise<void> {
  await withImageWriteLock(async (db) => {
    const txn = db.transaction([IMAGE_STORE, NAME_STORE], "readwrite");
    const [changed] = await Promise.all([write(txn.objectStore(IMAGE_STORE), txn.objectStore(NAME_STORE)), txn.done]);
    return changed;
  });
}

async function ensureShareCopy(hash: string, image: Blob, mode: "missing" | "retryCanvas"): Promise<void> {
  try {
    const db = await imageDatabase();
    const previous = await db.get(SHARE_STORE, hash);
    if (previous && (mode === "missing" || previous.type !== "unavailable" || previous.reason !== "canvas")) return;
    const copy = await createShareCopy(image);
    await withImageWriteLock(async (lockedDb) => {
      const txn = lockedDb.transaction([IMAGE_STORE, SHARE_STORE], "readwrite");
      const shares = txn.objectStore(SHARE_STORE);
      const write = async () => {
        const [key, current] = await Promise.all([txn.objectStore(IMAGE_STORE).getKey(hash), shares.get(hash)]);
        if (key === undefined) return false;
        if (!current) {
          await shares.add(copy, hash);
          return true;
        }
        if (previous && current.type === "unavailable" && current.reason === "canvas" &&
          !(copy.type === "unavailable" && copy.reason === "canvas")) {
          await shares.put(copy, hash);
          return true;
        }
        return false;
      };
      const [changed] = await Promise.all([write(), txn.done]);
      return changed;
    });
  } catch {
    // The original is already stored. A later backfill can retry the share write.
  }
}

export async function ensureShareCopies(): Promise<void> {
  for (const { hash, image, shareable } of await listCustomSleeves()) {
    if (shareable !== true) await ensureShareCopy(hash, image, "retryCanvas");
  }
}

function normalizeName(name: string): string {
  return name.trim().slice(0, MAX_CUSTOM_SLEEVE_NAME_LENGTH).trimEnd();
}

export async function uploadCustomSleeve(file: File): Promise<void> {
  if (!supportsCustomSleeves()) throw new CustomSleeveError("secureContext");
  await validateCustomSleeve(file);
  if (!supportsCustomSleeves()) throw new CustomSleeveError("secureContext");
  const digest = await crypto.subtle.digest("SHA-256", await file.arrayBuffer());
  const hash = Array.from(new Uint8Array(digest), (byte) => byte.toString(16).padStart(2, "0")).join("");
  await writeImages(async (images, names) => {
    const keys = await images.getAllKeys();
    if (keys.includes(hash)) return false;
    if (keys.length >= MAX_IMAGES) throw new CustomSleeveError("limit");
    await Promise.all([
      images.add(file, hash),
      names.add({ defaultName: normalizeName(file.name.replace(/\.[^.]*$/, "")) }, hash),
    ]);
    return true;
  });
  await ensureShareCopy(hash, file, "retryCanvas");
}

export function renameCustomSleeve(hash: string, name: string): Promise<void> {
  return writeImages(async (images, names) => {
    const [key, metadata] = await Promise.all([images.getKey(hash), names.get(hash)]);
    if (key === undefined) throw new CustomSleeveError("storage");
    const normalized = normalizeName(name) || undefined;
    if (metadata?.name === normalized) return false;
    await names.put({ defaultName: metadata?.defaultName ?? "", name: normalized }, hash);
    return true;
  });
}

export function deleteCustomSleeve(hash: string): Promise<void> {
  return withImageWriteLock(async (db) => {
    const txn = db.transaction([IMAGE_STORE, NAME_STORE, SHARE_STORE], "readwrite");
    const stores = [txn.objectStore(IMAGE_STORE), txn.objectStore(NAME_STORE), txn.objectStore(SHARE_STORE)];
    const remove = async () => {
      const keys = await Promise.all(stores.map((store) => store.getKey(hash)));
      await Promise.all(stores.map((store, index) => keys[index] === undefined ? undefined : store.delete(hash)));
      return keys.some((key) => key !== undefined);
    };
    const [changed] = await Promise.all([remove(), txn.done]);
    return changed;
  });
}

export async function listCustomSleeves(): Promise<{
  hash: string; image: Blob; name: string | null; shareable: boolean | undefined;
}[]> {
  if (!supportsCustomSleeves()) return [];
  const db = await imageDatabase();
  const txn = db.transaction([IMAGE_STORE, NAME_STORE, SHARE_STORE]);
  const images = txn.objectStore(IMAGE_STORE);
  const names = txn.objectStore(NAME_STORE);
  const keys = await images.getAllKeys();
  const sleeves = await Promise.all(keys.map(async (hash) => {
    const [image, metadata, share] = await Promise.all([
      images.get(hash), names.get(hash), txn.objectStore(SHARE_STORE).get(hash),
    ]);
    return isCustomSleeveImage(image)
      ? [{ hash, image, name: (metadata?.name ?? metadata?.defaultName) || null, shareable: share && share.type === "ready" }]
      : [];
  }));
  return sleeves.flat();
}

export async function resolveCustomSleeve(hashes: readonly string[]): Promise<{ hash: string; image: Blob } | undefined> {
  if (!supportsCustomSleeves() || hashes.length === 0) return undefined;
  const db = await imageDatabase();
  const matches = await Promise.all(hashes.map(async (hash) => ({ hash, image: await db.get(IMAGE_STORE, hash) })));
  for (const { hash, image } of matches) {
    if (isCustomSleeveImage(image)) return { hash, image };
  }
}

export async function readCustomSleeve(hashes: readonly string[]): Promise<Blob | undefined> {
  return (await resolveCustomSleeve(hashes))?.image;
}

export async function readShareCopy(hashes: readonly string[]): Promise<Blob | undefined> {
  const original = await resolveCustomSleeve(hashes);
  if (!original) return undefined;
  const db = await imageDatabase();
  let share = await db.get(SHARE_STORE, original.hash);
  if (!share) {
    await ensureShareCopy(original.hash, original.image, "missing");
    share = await db.get(SHARE_STORE, original.hash);
  }
  return share?.type === "ready" ? share.image : undefined;
}
