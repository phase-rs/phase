import { readdirSync, readFileSync } from "node:fs";
import { dirname, join, relative, sep } from "node:path";
import { fileURLToPath } from "node:url";

import i18n, { type TFunction } from "i18next";
import { describe, expect, it } from "vitest";

import { resources, SUPPORTED_LNGS } from "../../i18n/resources";
import * as podStore from "../draftPodStore";
import * as lifecycleStore from "../multiplayerDraftStore";

const { POD_SETUP_ROOM_CODE_ERROR, storedDraftErrorKeys, storedDraftErrorMessage } = podStore;
const { DRAFT_OFFLINE_ERROR, DRAFT_RECOVERY_SAVE_ERROR, DRAFT_START_SEATS_UNFILLED } = lifecycleStore;

/*
 * The one mapping of stored error keys. It proves that every key a draft store
 * stores reads in every shipped locale, that any other error reads as written,
 * that every error key a draft store exports is mapped (but the lobby's
 * refused-start key, which reads as the lobby's own seat count), and that no
 * module but the pod store maps a stored key a second time.
 */

const SRC_DIR = join(dirname(fileURLToPath(import.meta.url)), "..", "..");
const HOME = join("stores", "draftPodStore.ts");

function isRecord(value: unknown): value is Record<string, unknown> {
  return typeof value === "object" && value !== null && !Array.isArray(value);
}

function readLeaf(catalog: unknown, path: string): unknown {
  let value: unknown = catalog;
  for (const segment of path.split(".")) {
    if (!isRecord(value)) return undefined;
    value = value[segment];
  }
  return value;
}

function draftCatalog(lng: string): Record<string, unknown> {
  return resources[lng]!.draft as Record<string, unknown>;
}

function draftT(lng: string): TFunction<"draft"> {
  i18n.addResourceBundle(lng, "draft", draftCatalog(lng), true, true);
  return i18n.getFixedT(lng, "draft");
}

/** Every exported string constant of the two draft stores whose value is an English `draft` leaf. */
function exportedDraftKeys(): Map<string, string> {
  const keys = new Map<string, string>();
  for (const module of [lifecycleStore, podStore] as const) {
    for (const [name, value] of Object.entries(module)) {
      if (typeof value === "string" && typeof readLeaf(draftCatalog("en"), value) === "string") keys.set(name, value);
    }
  }
  return keys;
}

/** Every non-test `.ts` / `.tsx` module under `client/src`, relative to it. */
function sourceModules(dir = SRC_DIR): string[] {
  return readdirSync(dir, { withFileTypes: true }).flatMap((entry) => {
    const path = join(dir, entry.name);
    if (entry.isDirectory()) return entry.name === "__tests__" || entry.name === "node_modules" ? [] : sourceModules(path);
    if (!/\.tsx?$/u.test(entry.name) || /\.(test|spec)\.tsx?$/u.test(entry.name)) return [];
    return [relative(SRC_DIR, path)];
  });
}

function escape(text: string): string {
  return text.replace(/[.*+?^${}()|[\]\\]/gu, "\\$&");
}

/**
 * The names a module's source calls a translator by: `t` (so `i18n.t` too),
 * and every name it binds from `useTranslation` (destructured, renamed or not)
 * or from `getFixedT`.
 */
function translatorNames(source: string): string[] {
  const names = new Set(["t"]);
  for (const [, bindings] of source.matchAll(/\{([^{}]*)\}\s*=\s*useTranslation\b/gu)) {
    for (const [, name] of bindings!.matchAll(/(?<![\w$])t\s*:\s*([\w$]+)/gu)) names.add(name!);
  }
  for (const [, name] of source.matchAll(/\[\s*([\w$]+)[^\]]*\]\s*=\s*useTranslation\b/gu)) names.add(name!);
  for (const [, name] of source.matchAll(/(?<![\w$])([\w$]+)(?:\s*:\s*[^=;]+)?\s*=\s*(?:[\w$.]+\.)?getFixedT\b/gu)) {
    names.add(name!);
  }
  return [...names];
}

/**
 * The stored keys' constants a module's source maps itself: it names the
 * constant and also calls one of its translators, or sets an `i18nKey=`
 * attribute, with that constant or with its key's literal.
 */
function secondMappings(source: string): string[] {
  const stored = new Set<string>(storedDraftErrorKeys());
  const translators = translatorNames(source).map(escape).join("|");
  return [...exportedDraftKeys()]
    .filter(([, key]) => stored.has(key))
    .filter(([name, key]) => {
      const names = new RegExp(`\\b${escape(name)}\\b`, "u").test(source);
      const subject = `(?:${escape(name)}\\b|["'\`](?:draft:)?${escape(key)}["'\`])`;
      const translates = new RegExp(
        `(?<![\\w$])(?:${translators})\\(\\s*${subject}|\\bi18nKey\\s*=\\s*\\{?\\s*${subject}`,
        "u",
      ).test(source);
      return names && translates;
    })
    .map(([name]) => name)
    .sort();
}

describe("storedDraftErrorMessage", () => {
  it.each(SUPPORTED_LNGS)("reads every stored key in %s", (lng) => {
    const t = draftT(lng);
    for (const key of storedDraftErrorKeys()) {
      const leaf = readLeaf(draftCatalog(lng), key);
      // Reach: the catalog carries the key's leaf.
      expect(typeof leaf, `${lng}.${key}`).toBe("string");
      expect((leaf as string).trim(), `${lng}.${key}`).not.toBe("");

      expect(storedDraftErrorMessage(t, key), `${lng}.${key}`).toBe(leaf);
      expect(storedDraftErrorMessage(t, key), `${lng}.${key}`).not.toBe(key);
    }
  });

  it("shows any other error as written", () => {
    const t = draftT("en");
    // Reach: a stored key does map.
    expect(storedDraftErrorMessage(t, POD_SETUP_ROOM_CODE_ERROR)).toBe("Enter a room code.");

    for (const error of ["Draft is full", "podError.retry", DRAFT_START_SEATS_UNFILLED, ""]) {
      expect(storedDraftErrorMessage(t, error)).toBe(error);
    }
  });

  it("maps every key a draft store exports, but the lobby's refused-start key", () => {
    const exported = exportedDraftKeys();
    // Reach: the census finds keys of both stores, the lobby's among them.
    for (const [name, key] of [
      ["DRAFT_OFFLINE_ERROR", DRAFT_OFFLINE_ERROR],
      ["DRAFT_RECOVERY_SAVE_ERROR", DRAFT_RECOVERY_SAVE_ERROR],
      ["POD_SETUP_ROOM_CODE_ERROR", POD_SETUP_ROOM_CODE_ERROR],
      ["DRAFT_START_SEATS_UNFILLED", DRAFT_START_SEATS_UNFILLED],
    ] as const) {
      expect(exported.get(name), name).toBe(key);
    }

    const stored = new Set<string>(storedDraftErrorKeys());
    const unmapped = [...exported]
      .filter(([name, key]) => name !== "DRAFT_START_SEATS_UNFILLED" && !stored.has(key))
      .map(([name]) => name);
    expect(unmapped).toEqual([]);
  });

  it("is the only module that maps a stored key", () => {
    const modules = sourceModules();
    // Reach: the walk reads the pod page, the lobby and the home, and the
    // predicate recognizes a mapping of its own.
    for (const module of [join("pages", "DraftPodPage.tsx"), join("components", "draft", "DraftPodLobby.tsx"), HOME]) {
      expect(modules).toContain(module);
    }
    const ownMapping = [
      "error === DRAFT_OFFLINE_ERROR",
      "  ? t(\"offline.startUnavailable\")",
      "  : error === POD_SETUP_DISPLAY_NAME_ERROR",
      "    ? t(POD_SETUP_DISPLAY_NAME_ERROR)",
      "    : error;",
    ].join("\n");
    expect(secondMappings(ownMapping)).toEqual(["DRAFT_OFFLINE_ERROR", "POD_SETUP_DISPLAY_NAME_ERROR"]);
    // A translator bound under another name, and a key set as an attribute.
    const renamedTranslator = [
      "const { t: draftT } = useTranslation(\"draft\");",
      "error === DRAFT_OFFLINE_ERROR ? draftT(\"offline.startUnavailable\") : error;",
    ].join("\n");
    expect(secondMappings(renamedTranslator)).toEqual(["DRAFT_OFFLINE_ERROR"]);
    const fixedTranslator = [
      "const podT = i18n.getFixedT(null, \"draft\");",
      "error === POD_SETUP_ROOM_CODE_ERROR ? podT(POD_SETUP_ROOM_CODE_ERROR) : error;",
    ].join("\n");
    expect(secondMappings(fixedTranslator)).toEqual(["POD_SETUP_ROOM_CODE_ERROR"]);
    const keyAttribute = [
      "error === DRAFT_RECOVERY_SAVE_ERROR",
      "  ? <Trans i18nKey=\"podError.recoverySave\" ns=\"draft\" />",
      "  : error;",
    ].join("\n");
    expect(secondMappings(keyAttribute)).toEqual(["DRAFT_RECOVERY_SAVE_ERROR"]);

    const mapping = modules
      .filter((module) => module !== HOME)
      .flatMap((module) => secondMappings(readFileSync(join(SRC_DIR, module), "utf8"))
        .map((name) => `${module.split(sep).join("/")}: ${name}`));
    expect(mapping).toEqual([]);
  });
});
