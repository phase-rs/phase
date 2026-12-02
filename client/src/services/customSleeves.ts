import { openDB, type DBSchema, type IDBPDatabase, type IDBPObjectStore } from "idb";

export const CUSTOM_SLEEVE_MIME_TYPES = ["image/png", "image/jpeg", "image/webp"] as const;
const MAX_INPUT_BYTES = 5 * 1024 * 1024;
const MAX_DIMENSION = 4096;
const MAX_IMAGES = 3;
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

interface CustomSleeveDB extends DBSchema {
  images: { key: string; value: Blob };
  names: { key: string; value: { defaultName: string; name?: string } };
}
let database: Promise<IDBPDatabase<CustomSleeveDB>> | undefined;
function imageDatabase() {
  database ??= openDB<CustomSleeveDB>("phase-custom-sleeves", 2, {
    upgrade: (db, oldVersion) => {
      if (oldVersion === 0) db.createObjectStore(IMAGE_STORE);
      db.createObjectStore(NAME_STORE);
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

async function writeImages(
  write: (images: SleeveStore<typeof IMAGE_STORE>, names: SleeveStore<typeof NAME_STORE>) => Promise<void>,
): Promise<void> {
  if (!supportsCustomSleeves()) throw new CustomSleeveError("secureContext");
  try {
    await navigator.locks.request(IMAGE_WRITE_LOCK, { mode: "exclusive" }, async () => {
      const db = await imageDatabase();
      const txn = db.transaction([IMAGE_STORE, NAME_STORE], "readwrite");
      await Promise.all([write(txn.objectStore(IMAGE_STORE), txn.objectStore(NAME_STORE)), txn.done]);
    });
  } catch (error) {
    if (!supportsCustomSleeves() || (error instanceof DOMException && error.name === "SecurityError")) {
      throw new CustomSleeveError("secureContext");
    }
    throw error;
  }
  window.dispatchEvent(new Event(CUSTOM_SLEEVES_CHANGED_EVENT));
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
    if (keys.includes(hash)) return;
    if (keys.length >= MAX_IMAGES) throw new CustomSleeveError("limit");
    await Promise.all([
      images.add(file, hash),
      names.add({ defaultName: normalizeName(file.name.replace(/\.[^.]*$/, "")) }, hash),
    ]);
  });
}

export function renameCustomSleeve(hash: string, name: string): Promise<void> {
  return writeImages(async (images, names) => {
    const [key, metadata] = await Promise.all([images.getKey(hash), names.get(hash)]);
    if (key === undefined) throw new CustomSleeveError("storage");
    await names.put({ defaultName: metadata?.defaultName ?? "", name: normalizeName(name) || undefined }, hash);
  });
}

export function deleteCustomSleeve(hash: string): Promise<void> {
  return writeImages(async (images, names) => {
    await Promise.all([images.delete(hash), names.delete(hash)]);
  });
}

export async function listCustomSleeves(): Promise<{ hash: string; image: Blob; name: string | null }[]> {
  if (!supportsCustomSleeves()) return [];
  const db = await imageDatabase();
  const txn = db.transaction([IMAGE_STORE, NAME_STORE]);
  const images = txn.objectStore(IMAGE_STORE);
  const names = txn.objectStore(NAME_STORE);
  const keys = await images.getAllKeys();
  const sleeves = await Promise.all(keys.map(async (hash) => {
    const [image, metadata] = await Promise.all([images.get(hash), names.get(hash)]);
    return { hash, image, name: (metadata?.name ?? metadata?.defaultName) || null };
  }));
  return sleeves.flatMap(({ hash, image, name }) => isCustomSleeveImage(image) ? [{ hash, image, name }] : []);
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
