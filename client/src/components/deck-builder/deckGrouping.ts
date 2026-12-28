import { useEffect, useReducer, useRef, useState, type PointerEvent } from "react";
import { useLongPress } from "../../hooks/useLongPress";
import { hasAutomaticBasicLandArt, selectSubmissionPrinting } from "../../services/artSelection";
import { getCardPrintings, getCanonicalFinishPrinting, hasAlternatePrintingsSync, loadScryfallData, resolveOracleIdSync, type FinishPrintingEntry, type PrintingEntry } from "../../services/scryfall";
import { usePreferencesStore } from "../../stores/preferencesStore";
import type { DeckEntry, FinishIntent } from "../../services/deckParser";
import type { ScryfallCard } from "../../services/scryfall";

/** How the main deck is sub-grouped: by card type or by color. Lands stay
 *  their own section in both modes. */
export type GroupMode = "type" | "color";

export const TYPE_GROUP_ORDER = [
  "Creatures",
  "Planeswalkers",
  "Instants",
  "Sorceries",
  "Artifacts",
  "Enchantments",
  "Battles",
  "Lands",
  "Other",
] as const;

export const COLOR_GROUP_ORDER = [
  "White",
  "Blue",
  "Black",
  "Red",
  "Green",
  "Multicolor",
  "Colorless",
  "Lands",
] as const;

export type TypeGroup = (typeof TYPE_GROUP_ORDER)[number];
export type ColorGroup = (typeof COLOR_GROUP_ORDER)[number];
/** A main-deck section, spelled as its i18n sub-path under `deckList.` / `stack.`. */
export type DeckGroup = `group.${TypeGroup}` | `colorGroup.${ColorGroup}`;

const COLOR_NAMES: Record<string, ColorGroup> = {
  W: "White",
  U: "Blue",
  B: "Black",
  R: "Red",
  G: "Green",
};

/** First-match precedence: land-before-creature preserves the prior
 *  getTypeRank precedence, and MDFC `"//"` type lines classify by the first
 *  matching face (pre-existing behavior, intentional). */
export function classifyByType(card: ScryfallCard | undefined): TypeGroup {
  const typeLine = card?.type_line.toLowerCase() ?? "";
  if (typeLine.includes("land")) return "Lands";
  if (typeLine.includes("creature")) return "Creatures";
  if (typeLine.includes("planeswalker")) return "Planeswalkers";
  if (typeLine.includes("instant")) return "Instants";
  if (typeLine.includes("sorcery")) return "Sorceries";
  if (typeLine.includes("artifact")) return "Artifacts";
  if (typeLine.includes("enchantment")) return "Enchantments";
  if (typeLine.includes("battle")) return "Battles";
  return "Other";
}

export function classifyByColor(card: ScryfallCard | undefined): ColorGroup {
  if (!card) return "Colorless";
  if (card.type_line.toLowerCase().includes("land")) return "Lands";
  const ci = card.color_identity;
  if (ci.length === 0) return "Colorless";
  if (ci.length > 1) return "Multicolor";
  return COLOR_NAMES[ci[0]] ?? "Colorless";
}

export function groupKey(mode: GroupMode, card: ScryfallCard | undefined): DeckGroup {
  return mode === "type" ? `group.${classifyByType(card)}` : `colorGroup.${classifyByColor(card)}`;
}

const TYPE_GROUPS = TYPE_GROUP_ORDER.map((group): DeckGroup => `group.${group}`);
const COLOR_GROUPS = COLOR_GROUP_ORDER.map((group): DeckGroup => `colorGroup.${group}`);

export function groupOrder(mode: GroupMode): readonly DeckGroup[] {
  return mode === "type" ? TYPE_GROUPS : COLOR_GROUPS;
}

export function groupRank(mode: GroupMode, card: ScryfallCard | undefined): number {
  const order = groupOrder(mode);
  const index = order.indexOf(groupKey(mode, card));
  return index === -1 ? order.length : index;
}

/** A section-header accent: a small leading bar color and a matching title
 *  tint. Shared by the list and stack views so both modes' headers read the
 *  same. Color hues follow the deck-builder color language (ManaCurve's
 *  COLOR_MAP); type sections get distinct category accents. Classes are
 *  enumerated as full literals so Tailwind's JIT keeps them. */
export interface GroupAccent {
  bar: string;
  text: string;
}

const GROUP_ACCENTS: Record<string, GroupAccent> = {
  // Color mode (WUBRG mirror ManaCurve's COLOR_MAP, lightened for contrast on
  // the dark header background).
  White: { bar: "bg-amber-200", text: "text-amber-200" },
  Blue: { bar: "bg-blue-500", text: "text-blue-300" },
  Black: { bar: "bg-zinc-400", text: "text-zinc-300" },
  Red: { bar: "bg-red-500", text: "text-red-300" },
  Green: { bar: "bg-green-500", text: "text-green-300" },
  Multicolor: { bar: "bg-amber-400", text: "text-amber-300" },
  Colorless: { bar: "bg-slate-400", text: "text-slate-300" },
  // Type mode.
  Creatures: { bar: "bg-emerald-500", text: "text-emerald-300" },
  Planeswalkers: { bar: "bg-fuchsia-500", text: "text-fuchsia-300" },
  Instants: { bar: "bg-sky-500", text: "text-sky-300" },
  Sorceries: { bar: "bg-indigo-500", text: "text-indigo-300" },
  Artifacts: { bar: "bg-slate-400", text: "text-slate-300" },
  Enchantments: { bar: "bg-amber-300", text: "text-amber-200" },
  Battles: { bar: "bg-orange-500", text: "text-orange-300" },
  Other: { bar: "bg-gray-500", text: "text-gray-400" },
  // Shared by both modes.
  Lands: { bar: "bg-stone-500", text: "text-stone-300" },
};

/** Neutral fallback for headers with no group key (sideboard/maybeboard lanes
 *  in the stack view) or any unrecognized key. */
const NEUTRAL_ACCENT: GroupAccent = { bar: "bg-white/15", text: "text-slate-400" };

/** Resolve a header accent from a title sub-path (`"colorGroup.White"` /
 *  `"group.Lands"` / `"sideboardGroup"`), as the list and stack views hold. */
export function groupAccent(key: string): GroupAccent {
  const raw = key.includes(".") ? key.slice(key.lastIndexOf(".") + 1) : key;
  return GROUP_ACCENTS[raw] ?? NEUTRAL_ACCENT;
}

export function repeatedEntryNames(entries: DeckEntry[]): Set<string> {
  const seen = new Set<string>();
  const repeated = new Set<string>();
  for (const { name } of entries) {
    if (seen.has(name)) repeated.add(name);
    seen.add(name);
  }
  return repeated;
}

export function printingLabel(
  entry: DeckEntry,
  repeatedNames: ReadonlySet<string>,
  translate: (key: "card.finishFoil" | "card.finishEtched" | "card.finishSurge") => string,
  showPrinting = false,
): string | undefined {
  const printing = entry.sourcePrinting && (showPrinting || entry.finishIntent || repeatedNames.has(entry.name))
    ? [entry.sourcePrinting.setCode.toUpperCase(), entry.sourcePrinting.collectorNumber].filter(Boolean).join(" ")
    : undefined;
  const finish = entry.finishIntent === "foil" ? translate("card.finishFoil")
    : entry.finishIntent === "etched" ? translate("card.finishEtched")
    : entry.finishIntent === "surge" ? translate("card.finishSurge")
    : undefined;
  return printing && finish ? `${printing} · ${finish}` : printing ?? finish;
}


export interface CommanderTarget {
  entry: DeckEntry;
  section: "commander";
  editor: number;
  revision: number;
  id: number;
  index: number;
  expectedKey: string;
}

export type DeckCardTarget = CommanderTarget | {
  entry: DeckEntry;
  section: "main" | "sideboard";
};

export function commanderRowKey(target: CommanderTarget): string {
  return `${target.editor}:${target.id}`;
}

export function isCurrentDeckCardTarget(
  target: DeckCardTarget | undefined,
  commanders: readonly CommanderTarget[],
): boolean {
  if (target?.section !== "commander") return true;
  const current = commanders[target.index];
  return current !== undefined && current.editor === target.editor
    && current.revision === target.revision && current.id === target.id
    && current.expectedKey === target.expectedKey;
}

export type ChangeDeckCardPrinting = (
  target: DeckCardTarget, finish: FinishIntent | undefined, source?: DeckEntry["sourcePrinting"],
) => void;

const finishLabels = {
  nonfoil: "finish.normal",
  foil: "card.finishFoil",
  etched: "card.finishEtched",
} as const;

type FinishChoice = keyof typeof finishLabels;
const knownFinishChoices: FinishChoice[] = ["nonfoil", "foil", "etched"];

export function printingFinishChoices(printing?: FinishPrintingEntry | null) {
  if (!printing?.games?.includes("paper")) return [];
  return knownFinishChoices
    .filter((finish) => printing.finishes?.includes(finish))
    .map((finish) => ({
      finish,
      label: finish === "foil" && printing.promo_types?.includes("surgefoil")
        ? "card.finishSurge" as const
        : finishLabels[finish],
    }));
}

export function printingSource(printing: FinishPrintingEntry): NonNullable<DeckEntry["sourcePrinting"]> {
  return { setCode: printing.set, collectorNumber: printing.collector_number };
}

export function useFinishPrinting(
  entry: DeckEntry | undefined,
  oracleId: string | null,
  pickerPrintings?: PrintingEntry[] | null,
) {
  const [result, setResult] = useState<{ oracleId: string; printings: Awaited<ReturnType<typeof getCardPrintings>> }>();
  const [canonical, setCanonical] = useState<{ oracleId: string; printings: PrintingEntry[]; printing?: PrintingEntry }>();
  const artChain = usePreferencesStore((s) => s.artChain);
  const artOverrides = usePreferencesStore((s) => s.artOverrides);
  const needsPrinting = entry !== undefined && oracleId !== null;
  const loadsPrintings = needsPrinting && pickerPrintings === undefined;
  useEffect(() => {
    if (!loadsPrintings || !oracleId) return;
    let active = true;
    const settle = (printings: Awaited<ReturnType<typeof getCardPrintings>>) => {
      if (active) setResult({ oracleId, printings });
    };
    void getCardPrintings(oracleId).then(settle, () => settle([]));
    return () => { active = false; };
  }, [loadsPrintings, oracleId]);

  const printings = pickerPrintings === undefined
    ? (result?.oracleId === oracleId ? result.printings : undefined)
    : pickerPrintings;
  const art = entry && oracleId && printings
    ? selectSubmissionPrinting(oracleId, printings, artChain, artOverrides, entry.sourcePrinting)
    : undefined;
  const automaticArt = art === null && oracleId !== null && hasAutomaticBasicLandArt(oracleId);
  const canonicalPrintings = art === null && !automaticArt ? printings : undefined;
  useEffect(() => {
    if (!oracleId || !canonicalPrintings) return;
    let active = true;
    const settle = (printing?: PrintingEntry) => {
      if (active) setCanonical({ oracleId, printings: canonicalPrintings, printing });
    };
    void getCanonicalFinishPrinting(oracleId, canonicalPrintings).then(settle, () => settle());
    return () => { active = false; };
  }, [canonicalPrintings, oracleId]);

  const resolvedCanonical = canonical?.oracleId === oracleId && canonical?.printings === printings
    ? canonical : undefined;
  return {
    art,
    ready: !needsPrinting || art != null || automaticArt || (art === null && resolvedCanonical !== undefined),
    printing: art ?? (canonicalPrintings ? resolvedCanonical?.printing : undefined),
  };
}

/**
 * A card's oracle id, read by name from scryfall-data (`resolveOracleIdSync`).
 * When scryfall-data is not yet resident, loads it and re-renders once it is.
 * Null for no name, until scryfall-data is resident, and for a name it lacks.
 */
export function useCardOracleId(cardName: string | null): string | null {
  const resident = cardName ? resolveOracleIdSync(cardName) : null;
  const loads = Boolean(cardName) && resident === null;
  const [loaded, setLoaded] = useState<{ name: string; oracleId: string | null }>();
  useEffect(() => {
    if (!loads || !cardName) return;
    let active = true;
    void loadScryfallData().then(() => {
      if (active) setLoaded({ name: cardName, oracleId: resolveOracleIdSync(cardName) });
    });
    return () => { active = false; };
  }, [cardName, loads]);
  return resident ?? (loaded?.name === cardName ? loaded.oracleId : null);
}

/**
 * Whether a surface shows the alternate-printings indicator for this oracle:
 * `hasAlternatePrintingsSync`, read once the oracle's printings list is
 * resident. Requests that one list through `getCardPrintings` (never the full
 * catalog) and re-renders when the request settles. False until then, and
 * false when the accessor yields no list.
 */
export function useHasAlternatePrintings(oracleId: string | null): boolean {
  // A counter, so every settle re-renders even when the id is unchanged since
  // the last one (X -> null -> X after a failed first request).
  const [, bump] = useReducer((settles: number) => settles + 1, 0);
  useEffect(() => {
    if (!oracleId) return;
    let active = true;
    const settle = () => {
      if (active) bump();
    };
    void getCardPrintings(oracleId).then(settle, settle);
    return () => { active = false; };
  }, [oracleId]);
  return oracleId ? hasAlternatePrintingsSync(oracleId) : false;
}

export function useDeckEntryPrinting(entry: DeckEntry) {
  const oracleId = useCardOracleId(entry.name);
  const explicitEntry = entry.sourcePrinting?.selection === "explicit" ? entry : undefined;
  const { art } = useFinishPrinting(explicitEntry, oracleId);
  return { oracleId, scryfallId: art?.id };
}

export function useDeckCardMenuTrigger(open?: (x: number, y: number) => void) {
  const point = useRef({ x: 0, y: 0 });
  const { handlers, firedRef } = useLongPress(() => open?.(point.current.x, point.current.y));
  return {
    firedRef,
    handlers: open ? {
      ...handlers,
      tabIndex: 0,
      "aria-haspopup": "menu" as const,
      onPointerDown: (event: PointerEvent<HTMLDivElement>) => {
        firedRef.current = false;
        if (event.pointerType !== "touch" || (event.target instanceof Element && event.target.closest("button"))) return;
        point.current = { x: event.clientX, y: event.clientY };
        handlers.onPointerDown(event);
      },
      onContextMenu: (event: React.MouseEvent<HTMLDivElement>) => {
        event.preventDefault();
        if ("pointerType" in event.nativeEvent && event.nativeEvent.pointerType === "touch") return;
        open(event.clientX, event.clientY);
      },
      onKeyDown: (event: React.KeyboardEvent<HTMLDivElement>) => {
        if (event.target !== event.currentTarget) return;
        if (event.key !== "ContextMenu" && !(event.shiftKey && event.key === "F10")) return;
        event.preventDefault();
        const { left, bottom } = event.currentTarget.getBoundingClientRect();
        open(left, bottom);
      },
    } : {},
  };
}
