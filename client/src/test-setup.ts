import "@testing-library/jest-dom/vitest";

import i18n from "i18next";
import { initReactI18next } from "react-i18next";
import { afterEach, vi } from "vitest";

import common from "./i18n/locales/en/common.json";
import menu from "./i18n/locales/en/menu.json";
import game from "./i18n/locales/en/game.json";
import deckBuilder from "./i18n/locales/en/deck-builder.json";
import draft from "./i18n/locales/en/draft.json";
import settings from "./i18n/locales/en/settings.json";
import multiplayer from "./i18n/locales/en/multiplayer.json";
import tournament from "./i18n/locales/en/tournament.json";

if (typeof window !== "undefined" && typeof window.Animation !== "undefined") {
  const cancel = window.Animation.prototype.cancel;
  window.Animation.prototype.cancel = function (...args) {
    // Motion uses onfinish rather than finished. Happy DOM 21 eagerly creates
    // finished, so observe its expected cancellation rejection before teardown.
    void this.finished.catch((error: unknown) => {
      if (!(error instanceof window.DOMException && error.name === "AbortError")) throw error;
    });
    return cancel.apply(this, args);
  };
}

// Tests only ever assert against English copy, so we register a lean,
// English-only i18next instance here instead of importing the app's `./i18n`
// module. That module eager-globs all 7 languages × 7 namespaces (49 catalogs)
// and wires up a `preferencesStore` subscription — none of which a test needs,
// and all of which was paid per test file under Vitest's worker isolation.
//
// No source module imports the i18n singleton directly; every consumer uses
// `useTranslation()`, which resolves against the global instance registered by
// `initReactI18next` below. So this fully serves component tests (getByText)
// without re-triggering the full bootstrap. Keep the namespace list in sync
// with `NAMESPACES` in `src/i18n/index.ts`.
void i18n.use(initReactI18next).init({
  lng: "en",
  fallbackLng: "en",
  ns: ["common", "menu", "game", "deck-builder", "draft", "settings", "multiplayer", "tournament"],
  defaultNS: "common",
  resources: {
    en: {
      common,
      menu,
      game,
      "deck-builder": deckBuilder,
      draft,
      settings,
      multiplayer,
      tournament,
    },
  },
  interpolation: { escapeValue: false }, // React already escapes
  returnNull: false,
  react: { useSuspense: false },
});

if (typeof globalThis.localStorage?.setItem !== "function") {
  const store = new Map<string, string>();
  const mockStorage: Storage = {
    getItem: (key: string) => store.get(key) ?? null,
    setItem: (key: string, value: string) => {
      store.set(key, String(value));
    },
    removeItem: (key: string) => {
      store.delete(key);
    },
    clear: () => {
      store.clear();
    },
    key: (index: number) => Array.from(store.keys())[index] ?? null,
    get length() {
      return store.size;
    },
  };
  Object.defineProperty(globalThis, "localStorage", {
    value: mockStorage,
    configurable: true,
    writable: true,
  });
  if (typeof window !== "undefined") {
    Object.defineProperty(window, "localStorage", {
      value: mockStorage,
      configurable: true,
      writable: true,
    });
  }
}

// Component tests have no card engine. A draft card's support badge would ask it anyway, fail, and schedule
// retries that leak into a suite's timer counts and fake-timer runs, so by default the hook never answers.
// A suite that tests card support opts in with `vi.unmock` on this module.
vi.mock("./hooks/useCardSupport", () => ({ useCardSupport: () => null }));

// uiStore's deferred hover clear reads `document`; cancel it before happy-dom tears the environment down.
// Imported lazily: a setup-file import would load uiStore before test files' `vi.mock` registrations apply.
afterEach(async () => {
  const { useUiStore } = await vi.importActual<typeof import("./stores/uiStore")>("./stores/uiStore");
  useUiStore.getState().dismissPreview();
});
