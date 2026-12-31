import { readdirSync, readFileSync } from "node:fs";
import { join } from "node:path";

import { createInstance } from "i18next";
import { describe, expect, it } from "vitest";

/**
 * Every locale must carry the same keys as the English source, with the same
 * interpolation placeholders.
 *
 * The test suite renders in English only (`test-setup.ts` loads `en`), so a key
 * added to `en` and forgotten elsewhere, or a translation whose `{{placeholder}}`
 * was dropped or renamed, produces no failing test — it produces a raw key or a
 * missing value in front of a player who does not read English, which nobody
 * running the suite will see. This closes that gap.
 *
 * The placeholder half is the one that catches real damage: a translation that
 * drops `{{min}}` still renders as fluent prose, so it reads as correct while
 * silently omitting the value the sentence exists to communicate.
 */

const LOCALES_DIR = join(__dirname, "..", "locales");
const SOURCE = "en";

/**
 * Known pre-existing divergences, each with the reason it is tolerated.
 *
 * This is a list of DEFECTS, not of exemptions: an entry here means the string
 * is wrong and has not been fixed yet, so keep it short and remove entries as
 * they are fixed rather than adding to it.
 */
const KNOWN_PLACEHOLDER_GAPS: ReadonlyArray<{
  ns: string;
  key: string;
  why: string;
}> = [];

type Flat = Record<string, unknown>;

function flatten(value: unknown, prefix = "", out: Flat = {}): Flat {
  if (value && typeof value === "object" && !Array.isArray(value)) {
    for (const [k, v] of Object.entries(value as Record<string, unknown>)) {
      flatten(v, prefix ? `${prefix}.${k}` : k, out);
    }
  } else {
    out[prefix] = value;
  }
  return out;
}

function load(locale: string, ns: string): Flat {
  return flatten(JSON.parse(readFileSync(join(LOCALES_DIR, locale, ns), "utf8")));
}

/** The component slots of a string, such as `<player/>`. */
const tagSlots = (value: unknown) => (String(value).match(/<\/?\w+\s*\/?>/g) ?? []).sort();

/** The `{{name}}` placeholders a string interpolates, sorted for comparison. */
function placeholders(value: unknown): string[] {
  if (typeof value !== "string") return [];
  return [...value.matchAll(/\{\{\s*([\w.]+)/g)].map((m) => m[1]).sort();
}

const namespaces = readdirSync(join(LOCALES_DIR, SOURCE)).filter((f) =>
  f.endsWith(".json"),
);
const locales = readdirSync(LOCALES_DIR).filter((d) => d !== SOURCE);

const GROUP_BY_LABELS: Record<string, string> = {
  de: "Gruppieren nach",
  en: "Group by",
  es: "Agrupar por",
  fr: "Grouper par",
  it: "Raggruppa per",
  pl: "Grupuj według",
  pt: "Agrupar por",
  ja: "グループ分け",
  zh: "分组方式",
};

/** Each locale's own takeback noun, as its `takebackDialog.requestedTitle` uses it. */
const TAKEBACK_TERMS: Record<string, string> = {
  de: "Rücknahme",
  en: "takeback",
  es: "repetición",
  fr: "reprise",
  it: "ripristino",
  ja: "巻き戻し",
  pl: "wycofanie",
  pt: "retrocesso",
  zh: "悔棋",
};

const isKnownGap = (ns: string, key: string) =>
  KNOWN_PLACEHOLDER_GAPS.some((g) => g.ns === ns && g.key === key);

const WORKSPACE_SHELL_KEYS = [
  "workspace.sort.thenOrderBy",
  "workspace.sort.swap",
  "workspace.sort.name",
  "workspace.sort.none",
  "workspace.filters.label",
  "workspace.filters.search",
  "workspace.filters.colors",
  "workspace.filters.types",
  "workspace.filters.rarities",
  "workspace.filters.min",
  "workspace.filters.max",
  "workspace.filters.sevenPlus",
  "workspace.filters.showing",
  "workspace.filters.reset",
  "workspace.shell.label",
  "workspace.shell.title",
  "workspace.shell.show",
  "workspace.shell.hide",
  "workspace.view.label",
  "workspace.view.board",
  "workspace.view.compact",
  "workspace.preview.label",
  "workspace.preview.none",
  "workspace.preview.follow",
  "workspace.preview.side",
  "workspace.preview.shift",
  "pack.scale",
  "pack.scaleDecrease",
  "pack.scaleReset",
  "pack.scaleIncrease",
  "workspace.count.deck_one",
  "workspace.count.deck_few",
  "workspace.count.deck_many",
  "workspace.count.deck_other",
  "workspace.count.sideboard_one",
  "workspace.count.sideboard_few",
  "workspace.count.sideboard_many",
  "workspace.count.sideboard_other",
  "workspace.sideboard.expand_one",
  "workspace.sideboard.expand_few",
  "workspace.sideboard.expand_many",
  "workspace.sideboard.expand_other",
  "workspace.sideboard.collapse",
  "workspace.layout.label",
  "workspace.layout.columns",
  "workspace.layout.maxPerRow",
  "workspace.layout.decreaseMaxPerRow",
  "workspace.layout.increaseMaxPerRow",
  "workspace.pool.label",
  "workspace.pool.filterLabel",
  "workspace.pool.sortLabel",
  "workspace.pool.empty",
  "workspace.pool.filter.combined_one",
  "workspace.pool.filter.combined_few",
  "workspace.pool.filter.combined_many",
  "workspace.pool.filter.combined_other",
  "workspace.pool.filter.deck_one",
  "workspace.pool.filter.deck_few",
  "workspace.pool.filter.deck_many",
  "workspace.pool.filter.deck_other",
  "workspace.pool.filter.sideboard_one",
  "workspace.pool.filter.sideboard_few",
  "workspace.pool.filter.sideboard_many",
  "workspace.pool.filter.sideboard_other",
  "workspace.compact.sideboardRegion",
  "workspace.headers.accessible_one",
  "workspace.headers.accessible_few",
  "workspace.headers.accessible_many",
  "workspace.headers.accessible_other",
  "workspace.card.moveToZone",
  "workspace.drag.dispatchError",
  "limitedDeck.spellCount_one",
  "limitedDeck.spellCount_few",
  "limitedDeck.spellCount_many",
  "limitedDeck.spellCount_other",
  "limitedDeck.landCount_one",
  "limitedDeck.landCount_few",
  "limitedDeck.landCount_many",
  "limitedDeck.landCount_other",
] as const;

/**
 * Plural families that must carry all four Polish forms, paired with the
 * namespace file each stem lives in. Polish is the locale whose grammar needs
 * `_one`/`_few`/`_many`/`_other`, but i18next resolves plurals by looking up
 * SUFFIXED keys and the key-parity case below is exact in both directions — so
 * every catalog, English included, must carry all four. The loop runs over
 * `[SOURCE, ...locales]` precisely so English is pinned too: key parity is
 * English-driven and cannot catch an English family that was never authored.
 */
const FOUR_FORM_STEMS: ReadonlyArray<{ ns: string; stem: string }> = [
  { ns: "game.json", stem: "distributeAmong.assignRemainingTo" },
  { ns: "game.json", stem: "coinFlip.keep.subtitle" },
  { ns: "game.json", stem: "triggerContext.self.Combat" },
  { ns: "game.json", stem: "triggerContext.self.Noncombat" },
  { ns: "game.json", stem: "triggerContext.self.revealCards" },
  { ns: "game.json", stem: "triggerContext.other.Combat" },
  { ns: "game.json", stem: "triggerContext.other.Noncombat" },
  { ns: "game.json", stem: "triggerContext.other.revealCards" },
  { ns: "game.json", stem: "triggerContext.VehicleCrewed.PermanentBy" },
  { ns: "game.json", stem: "triggerContext.VehicleCrewed.CostOnlyBy" },
  { ns: "game.json", stem: "triggerContext.Saddled.PermanentBy" },
  { ns: "game.json", stem: "triggerContext.Saddled.CostOnlyBy" },
  { ns: "game.json", stem: "stack.moreTargets" },
  { ns: "game.json", stem: "stack.paidColorsSpent" },
  { ns: "game.json", stem: "optionalCost.cast.life" },
  { ns: "game.json", stem: "optionalCost.cast.you.oneLife" },
  { ns: "game.json", stem: "optionalCost.cast.you.twoLife" },
  { ns: "game.json", stem: "optionalCost.cast.player.oneLife" },
  { ns: "game.json", stem: "optionalCost.cast.player.twoLife" },
  { ns: "game.json", stem: "lifeTotal.creaturesLeft" },
  { ns: "draft.json", stem: "intro.quantity.packsOpened" },
  { ns: "draft.json", stem: "intro.quantity.cardsContained" },
  { ns: "draft.json", stem: "intro.quantity.packSizeEntry" },
  { ns: "draft.json", stem: "intro.quantity.minimumDeckCards" },
  { ns: "draft.json", stem: "intro.packPassing" },
  { ns: "draft.json", stem: "sealedOpening.subtitle" },
  { ns: "draft.json", stem: "workspace.count.deck" },
  { ns: "draft.json", stem: "workspace.count.sideboard" },
  { ns: "draft.json", stem: "workspace.sideboard.expand" },
  { ns: "draft.json", stem: "workspace.pool.filter.combined" },
  { ns: "draft.json", stem: "workspace.pool.filter.deck" },
  { ns: "draft.json", stem: "workspace.pool.filter.sideboard" },
  { ns: "draft.json", stem: "workspace.headers.accessible" },
  { ns: "draft.json", stem: "limitedDeck.spellCount" },
  { ns: "draft.json", stem: "limitedDeck.landCount" },
  { ns: "draft.json", stem: "seat.activePackCount" },
  { ns: "draft.json", stem: "draftLog.packCardsCount" },
  { ns: "tournament.json", stem: "list.entrants" },
  { ns: "multiplayer.json", stem: "p2pHordeNoAiRun" },
] as const;

const WAITING_TEXT_LOCALES = ["de", "es", "fr", "it", "pl", "pt"] as const;
const ATTACK_PLURAL_LOCALES = ["de", "es", "fr", "it", "ja", "pl", "pt", "zh"] as const;
const WAITING_STATUS_KEYS = [
  "status.waitingFor",
  "status.waitingForReason",
  "status.reason.declareAttackers",
  "status.reason.declareBlockers",
  "status.reason.assigningDamage",
  "status.reason.choosingTargets",
  "status.reason.payingCost",
  "status.reason.mulligan",
  "status.reason.discarding",
  "status.reason.orderingTriggers",
  "status.reason.orderingCostReductions",
  "status.reason.respondingToStack",
  "status.reason.priorityCombat",
  "status.reason.priorityMain",
  "status.reason.priority",
  "status.reason.thinking",
  "status.seat.declareAttackers",
  "status.seat.declareBlockers",
  "status.seat.assigningDamage",
  "status.seat.choosingTargets",
  "status.seat.payingCost",
  "status.seat.mulligan",
  "status.seat.discarding",
  "status.seat.orderingTriggers",
  "status.seat.orderingCostReductions",
  "status.seat.respondingToStack",
  "status.seat.priorityCombat",
  "status.seat.priorityMain",
  "status.seat.priority",
  "status.seat.thinking",
] as const;

const TRANSLATED_KEYS: ReadonlyArray<{ key: string; locales: readonly string[] }> = [
  { key: "attackTargetPicker.attackWith_few", locales: ATTACK_PLURAL_LOCALES },
  { key: "attackTargetPicker.attackWith_many", locales: ATTACK_PLURAL_LOCALES },
  { key: "attackTargetPicker.attackWith_other", locales: ["pl"] },
  { key: "attackTargetPicker.objectFallback", locales: WAITING_TEXT_LOCALES },
  { key: "attackTargetPicker.noCommonTarget", locales: WAITING_TEXT_LOCALES },
  ...WAITING_STATUS_KEYS.map((key) => ({ key, locales: WAITING_TEXT_LOCALES })),
];

/** Values that are correctly identical to English, not accidental fallbacks. */
const SAME_AS_ENGLISH: ReadonlySet<string> = new Set([
  ...WAITING_TEXT_LOCALES.map((locale) => `${locale}:status.seat.mulligan`),
  "fr:status.reason.priorityCombat",
  "fr:status.seat.priorityCombat",
]);

describe("locale parity", () => {
  // Guards the guard: if the layout changes and these come back empty, every
  // assertion below passes over nothing.
  it("discovers the locales and namespaces it is meant to check", () => {
    expect(namespaces.length).toBeGreaterThan(0);
    expect(locales.length).toBeGreaterThan(0);
    expect(locales).toContain("de");
  });

  it("workspace_shell_and_compact_keys_are_nonempty_and_placeholder_exact", () => {
    const source = load(SOURCE, "draft.json");
    for (const locale of [SOURCE, ...locales]) {
      const target = load(locale, "draft.json");
      for (const key of WORKSPACE_SHELL_KEYS) {
        expect(target[key], `${locale}:${key}`).toEqual(expect.any(String));
        expect((target[key] as string).trim(), `${locale}:${key}`).not.toBe("");
        expect(placeholders(target[key]), `${locale}:${key}`).toEqual(placeholders(source[key]));
      }
    }
  });

  it("keeps_workspace_keys_in_phase_after_pin_and_actions_removal", () => {
    const obsolete = [
      "workspace.pin.pin",
      "workspace.pin.unpin",
      "workspace.resize.label",
      "workspace.resize.title",
      "workspace.resize.value",
      "workspace.resize.instructions",
      "workspace.card.actions",
      "workspace.card.actionsFor",
      "workspace.card.moveToColumn",
      "workspace.card.moveToStart",
      "workspace.card.moveToEnd",
      "workspace.card.moveBefore",
      "workspace.card.moveAfter",
    ];
    for (const locale of [SOURCE, ...locales]) {
      const target = load(locale, "draft.json");
      for (const key of obsolete) expect(target[key], `${locale}:${key}`).toBeUndefined();
    }
  });

  it("keeps_grouping_and_deck_stats_wording_complete_in_every_locale", () => {
    for (const locale of [SOURCE, ...locales]) {
      const target = load(locale, "draft.json");
      expect(target["workspace.sort.label"], locale).toBe(GROUP_BY_LABELS[locale]);
      expect(target["limitedDeck.deckStats"], locale).toEqual(expect.any(String));
      expect((target["limitedDeck.deckStats"] as string).trim(), locale).not.toBe("");
      if (locale !== SOURCE) {
        expect(target["limitedDeck.deckStats"], locale).not.toBe("Deck Stats");
      }
    }
    expect(load(SOURCE, "draft.json")["limitedDeck.deckStats"]).toBe("Deck Stats");
  });

  it("keeps_all_plural_families_complete_in_every_locale", () => {
    for (const locale of [SOURCE, ...locales]) {
      for (const { ns, stem } of FOUR_FORM_STEMS) {
        const target = load(locale, ns);
        for (const suffix of ["one", "few", "many", "other"]) {
          expect(target[`${stem}_${suffix}`], `${locale}:${ns}:${stem}_${suffix}`).toEqual(expect.any(String));
        }
      }
    }
  });

  it("keeps_waiting_and_attack_texts_nonblank_and_distinct_from_english", () => {
    const source = load(SOURCE, "game.json");
    const catalogs = new Map<string, Flat>();
    for (const locale of new Set(TRANSLATED_KEYS.flatMap(({ locales: changed }) => changed))) {
      catalogs.set(locale, load(locale, "game.json"));
    }
    for (const { key, locales: changed } of TRANSLATED_KEYS) {
      expect(source[key], `en:${key}`).toEqual(expect.any(String));
      for (const locale of changed) {
        const value = catalogs.get(locale)?.[key];
        expect(value, `${locale}:${key}`).toEqual(expect.any(String));
        expect((value as string).trim(), `${locale}:${key}`).not.toBe("");
        const same = (value as string).trim().toLowerCase() === (source[key] as string).trim().toLowerCase();
        expect(same, `${locale}:${key} equals English`).toBe(SAME_AS_ENGLISH.has(`${locale}:${key}`));
        expect(tagSlots(value), `${locale}:${key} slots`).toEqual(tagSlots(source[key]));
      }
    }
    for (const [locale, target] of catalogs) {
      // A narrow badge may show only the first word.
      const [attack, block] = ["declareAttackers", "declareBlockers"]
        .map((label) => String(target[`status.seat.${label}`]).trim().toLowerCase().split(/\s+/)[0]);
      expect(block, locale).not.toBe(attack);
    }
  });

  it("resolves_polish_stack_overflow_without_english_fallback", async () => {
    const resources = JSON.parse(readFileSync(join(LOCALES_DIR, "pl", "game.json"), "utf8"));
    const instance = createInstance();
    await instance.init({ lng: "pl", fallbackLng: false, resources: { pl: { game: resources } } });
    for (const count of [1, 2, 5]) {
      const result = instance.t("stack.moreTargets", { ns: "game", count, returnDetails: true });
      expect(result.res).toBe(`+${count} więcej`);
      expect(result.usedLng).toBe("pl");
    }
  });

  it("resolves_stack_paid_colors_without_english_fallback_in_every_locale", async () => {
    const expected: ReadonlyArray<readonly [string, readonly string[]]> = [
      ["en", ["1 color", "2 colors", "3 colors", "4 colors", "5 colors"]],
      ["de", ["1 Farbe", "2 Farben", "3 Farben", "4 Farben", "5 Farben"]],
      ["es", ["1 color", "2 colores", "3 colores", "4 colores", "5 colores"]],
      ["fr", ["1 couleur", "2 couleurs", "3 couleurs", "4 couleurs", "5 couleurs"]],
      ["it", ["1 colore", "2 colori", "3 colori", "4 colori", "5 colori"]],
      ["pt", ["1 cor", "2 cores", "3 cores", "4 cores", "5 cores"]],
      ["pl", ["1 kolor", "2 kolory", "3 kolory", "4 kolory", "5 kolorów"]],
      ["ja", ["1色", "2色", "3色", "4色", "5色"]],
      ["zh", ["1种颜色", "2种颜色", "3种颜色", "4种颜色", "5种颜色"]],
    ];
    for (const [lng, texts] of expected) {
      const resources = JSON.parse(readFileSync(join(LOCALES_DIR, lng, "game.json"), "utf8"));
      const instance = createInstance();
      await instance.init({ lng, fallbackLng: false, resources: { [lng]: { game: resources } } });
      expect(
        [1, 2, 3, 4, 5].map((count) => instance.t("stack.paidColorsSpent", { ns: "game", count })),
        lng,
      ).toEqual(texts);
    }
  });

  it("inflects Polish casting payments without fallback", async () => {
    const resources = JSON.parse(readFileSync(join(LOCALES_DIR, "pl", "game.json"), "utf8"));
    const instance = createInstance();
    await instance.init({ lng: "pl", fallbackLng: false, resources: { pl: { game: resources } } });
    expect([1, 4, 12, 22].map(count => instance.t("optionalCost.cast.life", { ns: "game", count }))).toEqual([
      "Zapłać 1 punkt życia", "Zapłać 4 punkty życia", "Zapłać 12 punktów życia", "Zapłać 22 punkty życia",
    ]);
    expect(instance.t("optionalCost.cast.you.twoLife", { ns: "game", count: 5, color: "niebieskie" }))
      .toBe("Zapłać 5 punktów życia i wygnaj dwie niebieskie karty ze swojej ręki");
    expect(instance.t("optionalCost.cast.player.oneLife", { ns: "game", count: 2, color: "niebieską", player: "Jordan" }))
      .toBe("Zapłać 2 punkty życia i wygnaj niebieską kartę z ręki gracza Jordan");
  });

  it("resolves_polish_one_few_many_and_other_without_fallback", async () => {
    const resources = JSON.parse(readFileSync(join(LOCALES_DIR, "pl", "draft.json"), "utf8"));
    const instance = createInstance();
    await instance.init({ lng: "pl", fallbackLng: false, resources: { pl: { draft: resources } } });

    expect(instance.t("pack.cardsInPack", { ns: "draft", count: 1 })).toBe("1 karta w boosterze");
    expect(instance.t("pack.cardsInPack", { ns: "draft", count: 2 })).toBe("2 karty w boosterze");
    expect(instance.t("pack.cardsInPack", { ns: "draft", count: 5 })).toBe("5 kart w boosterze");
    expect(instance.t("pack.cardsInPack", { ns: "draft", count: 12 })).toBe("12 kart w boosterze");
    expect(instance.t("pack.cardsInPack", { ns: "draft", count: 1.5 })).toBe("1.5 karty w boosterze");

    const quantityFamilies = [
      ["intro.quantity.packsOpened", ["1 booster", "2 boostery", "5 boosterów", "12 boosterów", "1,5 boostera"]],
      ["intro.quantity.cardsContained", ["1 kartę", "2 karty", "5 kart", "12 kart", "1,5 karty"]],
      ["intro.quantity.packSizeEntry", ["1 karta", "2 karty", "5 kart", "12 kart", "1,5 karty"]],
      ["intro.quantity.minimumDeckCards", ["1 karty", "2 kart", "5 kart", "12 kart", "1,5 karty"]],
    ] as const;
    for (const [key, expected] of quantityFamilies) {
      expect([1, 2, 5, 12, 1.5].map((count) => instance.t(key, { ns: "draft", count }))).toEqual(expected);
    }

    const packs = instance.t("intro.quantity.packsOpened", { ns: "draft", count: 3 });
    const packSizes = [1, 2, 5].map((count) =>
      instance.t("intro.quantity.packSizeEntry", { ns: "draft", count }),
    );
    expect(instance.t("intro.quick.step1Mixed", { ns: "draft", packs, packSizes })).toBe(
      "Otworzysz 3 boostery o różnych rozmiarach, w tej kolejności: 1 karta, 2 karty i 5 kart",
    );
    expect(instance.t("intro.packPassing", { ns: "draft", count: 1 })).toBe(
      "Ten draft ma tylko jedną rundę boosterów, więc kierunek przekazywania się nie zmienia",
    );
    expect(instance.t("intro.packPassing", { ns: "draft", count: 3 })).toBe(
      "Kierunek przekazywania zmienia się w każdej rundzie",
    );

    const header = (count: number) => instance.t("workspace.headers.accessible", {
      ns: "draft", count, column: 3, labels: "Niebieskie",
    });
    expect(header(1)).toBe("Kolumna 3: Niebieskie, 1 karta");
    expect(header(2)).toBe("Kolumna 3: Niebieskie, 2 karty");
    expect(header(5)).toBe("Kolumna 3: Niebieskie, 5 kart");
    expect(header(12)).toBe("Kolumna 3: Niebieskie, 12 kart");
    expect(header(1.5)).toBe("Kolumna 3: Niebieskie, 1.5 karty");
    const families = [
      ["workspace.count.deck", ["Talia (1 karta)", "Talia (2 karty)", "Talia (5 kart)", "Talia (12 kart)", "Talia (1.5 karty)"]],
      ["workspace.count.sideboard", ["Pula (1 karta)", "Pula (2 karty)", "Pula (5 kart)", "Pula (12 kart)", "Pula (1.5 karty)"]],
      ["workspace.sideboard.expand", ["Pokaż pulę (1 karta)", "Pokaż pulę (2 karty)", "Pokaż pulę (5 kart)", "Pokaż pulę (12 kart)", "Pokaż pulę (1.5 karty)"]],
      ["workspace.pool.filter.combined", ["Wszystkie (1)", "Wszystkie (2)", "Wszystkie (5)", "Wszystkie (12)", "Wszystkie (1.5)"]],
      ["workspace.pool.filter.deck", ["Talia (1)", "Talia (2)", "Talia (5)", "Talia (12)", "Talia (1.5)"]],
      ["workspace.pool.filter.sideboard", ["Pula (1)", "Pula (2)", "Pula (5)", "Pula (12)", "Pula (1.5)"]],
      ["limitedDeck.spellCount", ["1 czar", "2 czary", "5 czarów", "12 czarów", "1.5 czaru"]],
      ["limitedDeck.returnedToPool", ["1 karta wróciła do puli", "2 karty wróciły do puli", "5 kart wróciło do puli", "12 kart wróciło do puli", "1.5 karty wróciło do puli"]],
      ["limitedDeck.landCount", ["1 ziemia", "2 ziemie", "5 ziem", "12 ziem", "1.5 ziemi"]],
    ] as const;
    for (const [key, expected] of families) {
      expect([1, 2, 5, 12, 1.5].map((count) => instance.t(key, { ns: "draft", count }))).toEqual(expected);
    }
    expect([1, 2, 5, 12, 1.5].map((count) => instance.services.pluralResolver.getSuffix("pl", count))).toEqual([
      "_one", "_few", "_many", "_many", "_other",
    ]);
  });

  it("points_the_p2p_withheld_notice_at_the_takeback_in_the_game_menu", () => {
    for (const locale of [SOURCE, ...locales]) {
      const multiplayer = load(locale, "multiplayer.json");
      const notice = String(multiplayer.p2pStateWithheld).toLowerCase();
      const term = TAKEBACK_TERMS[locale].toLowerCase();
      expect(notice, locale).toContain(String(load(locale, "common.json")["gameMenu.menu"]).toLowerCase());
      expect(notice, locale).toContain(term);
      expect(String(multiplayer["takebackDialog.requestedTitle"]).toLowerCase(), locale).toContain(term);
    }
  });

  it("translates_each_takeback_toast_and_keeps_it_distinct_from_declined", () => {
    const source = load(SOURCE, "multiplayer.json");
    for (const locale of locales) {
      const target = load(locale, "multiplayer.json");
      for (const key of ["takebackDialog.cancelledToast", "takebackDialog.withdrawnToast"]) {
        expect(target[key], `${locale}:${key}`).toEqual(expect.any(String));
        expect(target[key], `${locale}:${key}`).not.toBe(source[key]);
        expect(target[key], `${locale}:${key}`).not.toBe(target["takebackDialog.declinedToast"]);
      }
    }
  });

  it.each([SOURCE, ...locales])("%s keeps the game name slots", (locale) => {
    const game = load(locale, "game.json");
    expect(game["status.waitingFor"]).toContain("<player/>");
    expect(game["status.waitingForReason"]).toContain("<player/>");
    for (const form of ["one", "few", "many", "other"]) {
      expect(game[`attackTargetPicker.attackWith_${form}`], form).toContain("<name/>");
    }
  });

  describe.each(locales)("%s", (locale) => {
    it.each(namespaces)("%s has exactly the English key set", (ns) => {
      const source = load(SOURCE, ns);
      const target = load(locale, ns);

      expect(Object.keys(source).filter((k) => !(k in target))).toEqual([]);
      // Extra keys are dead weight: nothing reads them, and they hide the fact
      // that the English source dropped a string.
      expect(Object.keys(target).filter((k) => !(k in source))).toEqual([]);
    });

    it.each(namespaces)("%s interpolates the same placeholders", (ns) => {
      const source = load(SOURCE, ns);
      const target = load(locale, ns);

      const diverged = Object.keys(source)
        .filter((k) => k in target && !isKnownGap(ns, k))
        .filter(
          (k) =>
            placeholders(source[k]).join() !== placeholders(target[k]).join(),
        )
        .map(
          (k) =>
            `${k}: en=[${placeholders(source[k])}] ${locale}=[${placeholders(target[k])}]`,
        );

      expect(diverged).toEqual([]);
    });
  });

  // Without this, a fixed defect could sit in the list forever, quietly
  // exempting a key that no longer needs it.
  it("has no stale entries in the known-gap list", () => {
    const stale = KNOWN_PLACEHOLDER_GAPS.filter(({ ns, key }) => {
      const source = load(SOURCE, ns);
      return locales.every(
        (locale) =>
          placeholders(source[key]).join() ===
          placeholders(load(locale, ns)[key]).join(),
      );
    }).map(({ ns, key }) => `${ns}:${key}`);

    expect(stale).toEqual([]);
  });
});
