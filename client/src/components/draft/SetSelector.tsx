import { useCallback, useEffect, useLayoutEffect, useMemo, useRef, useState } from "react";
import type { RefObject } from "react";
import { useTranslation } from "react-i18next";

import { useSetList } from "../../hooks/useSetList";
import type { DraftPackChoice } from "../../stores/draftStore";
import { menuButtonClass } from "../menu/buttonStyles";
import { BotDifficultySelector } from "./BotDifficultySelector";
import { randomPackLineup } from "./randomPacks";
import type { RandomPackMode } from "./randomPacks";
import { availableCategories, filterSets } from "./setFilters";
import type { FilterableSet, SetCategory } from "./setFilters";

// ── Types ───────────────────────────────────────────────────────────────

interface SetPoolEntry {
  name?: string;
  code?: string;
  /** MTGJSON release date; `null` for a set MTGJSON leaves undated. */
  release_date?: string | null;
  standard_legality?: FilterableSet["standardLegality"];
  [key: string]: unknown;
}

interface ScryfallSetEntry {
  name: string;
  icon_svg_uri: string;
}

interface AvailableSet {
  code: string;
  name: string;
  icon?: string;
  releasedAt?: string;
  standardLegality?: FilterableSet["standardLegality"];
}

interface SetSelectorProps {
  /**
   * Boosters the player arranged, in pack order. Duplicates are expected —
   * the same set may fill several packs.
   */
  onStartDraft: (packs: DraftPackChoice[]) => void;
  /**
   * Packs the event opens by default. Sealed is fixed at six by the engine, so
   * the pack list is locked to that length; a draft may open however many the
   * player lines up, and this is the count the "fill the remaining packs"
   * shortcut tops the list up to.
   */
  defaultPackCount: number;
  /** Sealed events must name exactly `defaultPackCount` boosters. */
  fixedPackCount?: boolean;
  /**
   * Select a distinct candidate pool rather than an ordered booster lineup.
   * Chaos assignment is resolved by the host engine; this component only
   * collects the candidate set intent.
   */
  candidatePool?: boolean;
  /**
   * Text on the start button. Defaults to "Start Draft"; Sealed passes its own
   * word, since the same selector runs both events.
   */
  startLabel?: string;
  /**
   * Draft every pack from one set, chosen with a single click and no pack list.
   *
   * No in-tree caller takes this path any more — pods carry a per-pack sequence
   * like every other set-backed event since multi-set drafts landed. Kept for a
   * surface that wants a one-click set picker; the same result is reachable from
   * the normal path by naming one set, which then fills every booster.
   */
  singleSet?: boolean;
  /**
   * Offer the draft-guide pick enhancements checkbox beside the bot difficulty.
   * Only surfaces whose bots run in this tab's draft engine honour the setting,
   * so it is opt-in: pods, whose host does not read it, leave it off.
   */
  showPickEnhancements?: boolean;
}

/**
 * Hold the content below a resizing block still while the block changes height.
 *
 * Adding, removing, or clearing a pack changes the pack bar's height, and the
 * set grid sits below it. Without this, every click slides the grid — including
 * the tile the pointer is on — by the height the bar just gained, which reads
 * as the page jumping. The browser's own scroll anchoring does not cover it:
 * React replaces the nodes it would anchor to.
 *
 * Only a block the player has scrolled past is compensated: one that is stuck
 * (displaced from `anchorRef`, which marks its place in the flow) or above the
 * fold. A list the player can see growing downward in place is expected, and
 * scrolling then would drag them off the top.
 *
 * Only a pack edit is compensated. The bar also changes height when the layout
 * around it does (a rotated phone, a resized window), so an observer keeps the
 * height the next edit is compared against current.
 */
function useStableScrollBelow(
  ref: RefObject<HTMLElement | null>,
  anchorRef: RefObject<HTMLElement | null>,
  changeKey: number,
): void {
  const measuredHeight = useRef<number | null>(null);

  useEffect(() => {
    const element = ref.current;
    if (!element) return;
    const observer = new ResizeObserver(() => {
      measuredHeight.current = element.getBoundingClientRect().height;
    });
    observer.observe(element);
    return () => observer.disconnect();
  }, [ref]);

  useLayoutEffect(() => {
    const element = ref.current;
    const anchor = anchorRef.current;
    if (!element || !anchor) return;

    const { height, top } = element.getBoundingClientRect();
    const previous = measuredHeight.current;
    measuredHeight.current = height;

    if (previous === null || previous === height) return;
    const inPlace = top >= 0 && top <= anchor.getBoundingClientRect().top;
    if (inPlace) return;
    window.scrollBy({ top: height - previous, behavior: "instant" });
  }, [ref, anchorRef, changeKey]);
}

/**
 * Every control in the picker is at least 44 by 44, whatever its visual size:
 * the small menu button sizes are 32px on their own.
 */
const TOUCH_TARGET = "min-h-11 min-w-11";

/** The set icons only decorate the tiles, so no failure here may cost the list. */
async function loadSetIcons(): Promise<Record<string, ScryfallSetEntry>> {
  try {
    const response = await fetch(__SCRYFALL_SETS_URL__);
    return response.ok ? await response.json() : {};
  } catch {
    return {};
  }
}

// ── Component ───────────────────────────────────────────────────────────

export function SetSelector({
  onStartDraft,
  defaultPackCount,
  fixedPackCount = false,
  candidatePool = false,
  startLabel,
  singleSet = false,
  showPickEnhancements = false,
}: SetSelectorProps) {
  const { t } = useTranslation("draft");

  const [sets, setSets] = useState<AvailableSet[]>([]);
  const [loading, setLoading] = useState(true);
  // `null` = no error. `{ detail }` carries a technical message; `detail`
  // undefined means "use the generic translated fallback". Translation happens
  // at render so the load effect never closes over `t` (avoids re-fetch on
  // language change).
  const [error, setError] = useState<{ detail?: string } | null>(null);
  /** The pack list, in pack order. Index 0 is pack 1. */
  const [packs, setPacks] = useState<DraftPackChoice[]>([]);
  const [query, setQuery] = useState("");
  const [category, setCategory] = useState<SetCategory>("all");
  const setList = useSetList();

  useEffect(() => {
    let cancelled = false;

    async function loadSets() {
      try {
        const [poolsResp, scryfallSets] = await Promise.all([
          fetch(__DRAFT_POOLS_URL__),
          loadSetIcons(),
        ]);
        if (!poolsResp.ok) throw new Error(`Failed to load draft pools: ${poolsResp.status}`);

        const pools: Record<string, SetPoolEntry> = await poolsResp.json();

        if (cancelled) return;

        const entries = Object.entries(pools).map(([code, entry]) => ({
          code: code.toUpperCase(),
          name: (entry.name as string) ?? code.toUpperCase(),
          icon: scryfallSets[code]?.icon_svg_uri,
          releasedAt: entry.release_date ?? undefined,
          standardLegality: entry.standard_legality,
        }));

        // Newest first; sets without a date go last.
        entries.sort((a, b) => (b.releasedAt ?? "").localeCompare(a.releasedAt ?? ""));
        setSets(entries);
      } catch (err) {
        if (!cancelled) {
          setError({ detail: err instanceof Error ? err.message : undefined });
        }
      } finally {
        if (!cancelled) setLoading(false);
      }
    }

    loadSets();
    return () => { cancelled = true; };
  }, []);

  // An event may not carry a list from a previous mode that is longer than it
  // can open. This also applies to flexible drafts: a short list repeats its
  // last set, but a longer list is rejected by the selection authority.
  useEffect(() => {
    setPacks((current) => {
      if (!candidatePool) return current.slice(0, defaultPackCount);
      return current.filter(
        (pack, index) => current.findIndex((candidate) => candidate.code === pack.code) === index,
      );
    });
  }, [candidatePool, defaultPackCount]);

  // The pack bar grows and shrinks above the set grid; keep the grid still.
  const packListRef = useRef<HTMLDivElement | null>(null);
  const packAnchorRef = useRef<HTMLDivElement | null>(null);
  useStableScrollBelow(packListRef, packAnchorRef, packs.length);

  const catalog = useMemo(
    () => sets.map((set) => ({ ...set, setType: setList?.[set.code]?.type })),
    [sets, setList],
  );
  const categories = availableCategories(catalog);
  const visibleSets = filterSets(catalog, category, query);
  const openPacks = Math.max(0, defaultPackCount - packs.length);

  // The event's own booster count is the ceiling, fixed-length or not. Naming
  // MORE sets than the event opens is refused by the engine
  // (`ResolvedSetSelection`), so offering a longer list would only build a
  // selection that cannot start. Naming FEWER is fine: a short sequence repeats
  // its last entry, which is how one click still fills every pack.
  const packLimit = defaultPackCount;
  const isFull = !singleSet && !candidatePool && packs.length >= packLimit;
  const canStart = !candidatePool && fixedPackCount
    ? packs.length === defaultPackCount
    : packs.length > 0;

  const appendPack = useCallback(
    (set: AvailableSet) => {
      setPacks((current) =>
        (!candidatePool && current.length >= packLimit)
          || (candidatePool && current.some((pack) => pack.code === set.code))
          ? current
          : [...current, { code: set.code, name: set.name }],
      );
    },
    [candidatePool, packLimit],
  );

  /**
   * Fill every open pack with `set`, or with the last chosen set when none is
   * named — the short path to a single-set draft, and to topping up a mixed one.
   */
  const fillRemaining = useCallback((set?: DraftPackChoice) => {
    setPacks((current) => {
      const fill = set ?? current[current.length - 1];
      if (!fill) return current;
      const remaining = Math.max(0, defaultPackCount - current.length);
      return [
        ...current,
        ...Array.from({ length: remaining }, () => ({ code: fill.code, name: fill.name })),
      ];
    });
  }, [defaultPackCount]);

  /**
   * Replace the list with boosters picked at random from the offered sets.
   * A candidate pool takes as many distinct sets as the event opens boosters.
   */
  const randomize = useCallback(
    (mode: RandomPackMode) => {
      setPacks(randomPackLineup(sets, defaultPackCount, mode));
    },
    [sets, defaultPackCount],
  );

  const removePack = useCallback((index: number) => {
    setPacks((current) => current.filter((_, i) => i !== index));
  }, []);

  /** Swap a pack with its neighbour, overriding the pick order it defaulted to. */
  const movePack = useCallback((index: number, delta: -1 | 1) => {
    setPacks((current) => {
      const target = index + delta;
      if (target < 0 || target >= current.length) return current;
      const next = [...current];
      [next[index], next[target]] = [next[target], next[index]];
      return next;
    });
  }, []);

  return (
    <div className="flex flex-col gap-6">
      <BotDifficultySelector showPickEnhancements={showPickEnhancements} />

      {/* Marks the pack bar's place in the flow; `-mb-6` cancels its own gap. */}
      {!singleSet && <div ref={packAnchorRef} aria-hidden="true" className="-mb-6" />}

      {!singleSet && (
        <PackList
          containerRef={packListRef}
          packs={packs}
          packLimit={packLimit}
          fixedPackCount={fixedPackCount}
          candidatePool={candidatePool}
          defaultPackCount={defaultPackCount}
          canStart={canStart}
          startLabel={startLabel ?? t("setSelector.startDraft")}
          onStart={() => onStartDraft(packs)}
          onMove={movePack}
          onRemove={removePack}
          onClear={() => setPacks([])}
          onFillRemaining={() => fillRemaining()}
          canRandomize={sets.length > 0}
          onRandomize={randomize}
        />
      )}

      {/* Set grid */}
      <div className="flex flex-col gap-2">
        <h3 className="text-[0.68rem] font-semibold uppercase tracking-[0.18em] text-slate-500">
          {singleSet
          ? t("setSelector.chooseSet")
            : isFull
              ? t("setSelector.packsFull")
              : candidatePool
                ? t("setSelector.addCandidateSet")
                : t("setSelector.addPackFromSet")}
        </h3>

        <div className="flex flex-wrap items-center gap-2">
          <input
            type="search"
            value={query}
            onChange={(event) => setQuery(event.target.value)}
            placeholder={t("setSelector.searchPlaceholder")}
            aria-label={t("setSelector.searchPlaceholder")}
            className="min-h-11 min-w-0 flex-1 basis-56 rounded-[12px] border border-white/10 bg-black/25 px-3 text-sm text-white placeholder:text-white/35 focus:border-emerald-300/45 focus:outline-none"
          />
          {categories.length > 1 && (
            <div role="group" aria-label={t("setSelector.filterLabel")} className="flex flex-wrap gap-1">
              {categories.map((option) => (
                <button
                  key={option}
                  type="button"
                  aria-pressed={category === option}
                  onClick={() => setCategory(option)}
                  className={`${TOUCH_TARGET} rounded-md px-3 text-sm font-medium transition-colors ${
                    category === option
                      ? "bg-emerald-400/18 text-emerald-100"
                      : "text-white/50 hover:bg-white/6 hover:text-white/75"
                  }`}
                >
                  {t(`setSelector.categories.${option}`)}
                </button>
              ))}
            </div>
          )}
        </div>

        {error && (
          <div className="py-4 text-center text-sm text-red-300">
            {error.detail ?? t("setSelector.loadFailed")}
          </div>
        )}

        {!loading && !error && sets.length === 0 && (
          <div className="py-8 text-center text-sm text-white/40">
            {t("setSelector.noPools")}
          </div>
        )}

        {sets.length > 0 && visibleSets.length === 0 && (
          <div role="status" className="py-8 text-center text-sm text-white/40">
            {t("setSelector.noMatches")}
          </div>
        )}

        <div className="grid grid-cols-2 gap-3 sm:grid-cols-3 md:grid-cols-4 lg:grid-cols-5">
          {loading
            ? Array.from({ length: 10 }, (_, i) => (
                <div
                  key={i}
                  className="flex animate-pulse flex-col items-center gap-2 rounded-[16px] border border-white/8 bg-black/18 p-4"
                >
                  <div className="h-10 w-10 rounded-full bg-white/10" />
                  <div className="h-2.5 w-3/4 rounded bg-white/8" />
                </div>
              ))
            : visibleSets.map((set) => {
                const packCount = packs.filter((pack) => pack.code === set.code).length;
                return (
                  <SetTile
                    key={set.code}
                    set={set}
                    packCount={singleSet ? 0 : packCount}
                    disabled={isFull}
                    label={singleSet
                      ? t("setSelector.draftSet", { name: set.name })
                      : candidatePool
                        ? t("setSelector.addCandidate", { name: set.name })
                        : t("setSelector.addPackOf", { name: set.name })}
                    onAdd={() =>
                      singleSet
                        ? onStartDraft([{ code: set.code, name: set.name }])
                        : appendPack(set)
                    }
                    fill={!singleSet && !candidatePool
                      ? {
                          count: openPacks,
                          label: t("setSelector.fillOpenPacks", { count: openPacks, name: set.name }),
                          onFill: () => fillRemaining(set),
                        }
                      : undefined}
                  />
                );
              })}
        </div>
      </div>
    </div>
  );
}

// ── Pack list ───────────────────────────────────────────────────────────

function PackList({
  containerRef,
  packs,
  packLimit,
  fixedPackCount,
  candidatePool,
  defaultPackCount,
  canStart,
  startLabel,
  onStart,
  onMove,
  onRemove,
  onClear,
  onFillRemaining,
  canRandomize,
  onRandomize,
}: {
  containerRef: RefObject<HTMLDivElement | null>;
  packs: DraftPackChoice[];
  packLimit: number;
  fixedPackCount: boolean;
  candidatePool: boolean;
  defaultPackCount: number;
  canStart: boolean;
  startLabel: string;
  onStart: () => void;
  onMove: (index: number, delta: -1 | 1) => void;
  onRemove: (index: number) => void;
  onClear: () => void;
  onFillRemaining: () => void;
  canRandomize: boolean;
  onRandomize: (mode: RandomPackMode) => void;
}) {
  const { t } = useTranslation("draft");

  const lastPack = packs[packs.length - 1];
  const remaining = defaultPackCount - packs.length;

  return (
    // Stuck below the shell's top chrome row while the set grid scrolls. A very
    // short viewport keeps it in the flow so it cannot cover the whole grid.
    <div
      ref={containerRef}
      className="top-[calc(env(safe-area-inset-top)+56px)] z-20 flex flex-col gap-2 rounded-[16px] border border-white/10 bg-slate-950/95 p-3 backdrop-blur-md [@media(min-height:600px)]:sticky"
    >
      <div className="flex flex-wrap items-center justify-between gap-3">
        <h3 className="text-[0.68rem] font-semibold uppercase tracking-[0.18em] text-slate-500">
          {candidatePool ? t("setSelector.candidateSets") : t("setSelector.packOrder")}
        </h3>
        <div className="flex flex-wrap items-center gap-2">
          {candidatePool ? (
            <RandomButton
              label={t("setSelector.randomCandidates")}
              title={t("setSelector.randomCandidatesHint")}
              disabled={!canRandomize}
              onClick={() => onRandomize("DistinctSets")}
            />
          ) : (
            <>
              <RandomButton
                label={t("setSelector.randomSet")}
                title={t("setSelector.randomSetHint")}
                disabled={!canRandomize}
                onClick={() => onRandomize("OneSet")}
              />
              <RandomButton
                label={t("setSelector.randomPacks")}
                title={t("setSelector.randomPacksHint")}
                disabled={!canRandomize}
                onClick={() => onRandomize("EachPack")}
              />
            </>
          )}
          {packs.length > 0 && (
            <button
              type="button"
              onClick={onClear}
              className={menuButtonClass({
                tone: "neutral",
                size: "xs",
                ghost: true,
                className: TOUCH_TARGET,
              })}
            >
              {t("setSelector.clearPacks")}
            </button>
          )}
          <button
            type="button"
            disabled={!canStart}
            onClick={onStart}
            className={menuButtonClass({ tone: "emerald", size: "sm", disabled: !canStart })}
          >
            {startLabel}
          </button>
        </div>
      </div>

      <p className="text-xs text-white/45">{t("setSelector.supportNotice")}</p>

      {packs.length === 0 ? (
        <p className="rounded-[16px] border border-dashed border-white/10 bg-black/12 px-4 py-5 text-sm text-white/40">
          {candidatePool
            ? t("setSelector.emptyCandidates")
            : fixedPackCount
            ? t("setSelector.emptyPacksFixed", { count: defaultPackCount })
            : t("setSelector.emptyPacks", { count: defaultPackCount })}
        </p>
      ) : (
        <ol className="flex flex-col gap-1.5 [@media(min-height:600px)]:max-h-[22vh] [@media(min-height:600px)]:overflow-y-auto sm:[@media(min-height:600px)]:max-h-[30vh]">
          {packs.map((pack, index) => (
            <li
              key={`${pack.code}-${index}`}
              className="flex items-center gap-3 rounded-[12px] border border-white/10 bg-black/18 px-3 py-2 backdrop-blur-md"
            >
              <span className="flex h-6 w-6 shrink-0 items-center justify-center rounded-full border border-white/15 bg-white/8 text-[11px] font-semibold tabular-nums text-white/70">
                {index + 1}
              </span>
              <span className="line-clamp-2 min-w-0 flex-1 break-words text-sm text-white/80">
                {pack.name}
              </span>
              <span className="hidden shrink-0 text-[11px] font-semibold tracking-wider text-white/35 sm:inline">
                {pack.code}
              </span>
              <div className="flex shrink-0 items-center gap-1">
                {!candidatePool && (
                  <>
                    <button
                      type="button"
                      onClick={() => onMove(index, -1)}
                      disabled={index === 0}
                      aria-label={t("setSelector.movePackEarlier", { number: index + 1 })}
                      className={menuButtonClass({
                        tone: "neutral",
                        size: "icon",
                        ghost: true,
                        disabled: index === 0,
                        className: TOUCH_TARGET,
                      })}
                    >
                      ↑
                    </button>
                    <button
                      type="button"
                      onClick={() => onMove(index, 1)}
                      disabled={index === packs.length - 1}
                      aria-label={t("setSelector.movePackLater", { number: index + 1 })}
                      className={menuButtonClass({
                        tone: "neutral",
                        size: "icon",
                        ghost: true,
                        disabled: index === packs.length - 1,
                        className: TOUCH_TARGET,
                      })}
                    >
                      ↓
                    </button>
                  </>
                )}
                <button
                  type="button"
                  onClick={() => onRemove(index)}
                  aria-label={t("setSelector.removePack", { number: index + 1 })}
                  className={menuButtonClass({
                    tone: "red",
                    size: "icon",
                    ghost: true,
                    className: TOUCH_TARGET,
                  })}
                >
                  ✕
                </button>
              </div>
            </li>
          ))}
        </ol>
      )}

      {!candidatePool && lastPack && remaining > 0 && (
        <button
          type="button"
          onClick={onFillRemaining}
          className={menuButtonClass({
            tone: "emerald",
            size: "xs",
            ghost: true,
            className: `self-start ${TOUCH_TARGET}`,
          })}
        >
          {t("setSelector.fillRemaining", {
            count: remaining,
            name: lastPack.name,
          })}
        </button>
      )}

      <p className="text-xs text-white/35">
        {candidatePool
          ? t("setSelector.candidateCount", { selected: packs.length })
          : fixedPackCount
          ? t("setSelector.packCountFixed", {
              selected: packs.length,
              required: defaultPackCount,
            })
          : t("setSelector.packCountFlexible", {
              selected: packs.length,
              max: packLimit,
            })}
      </p>
    </div>
  );
}

function RandomButton({
  label,
  title,
  disabled,
  onClick,
}: {
  label: string;
  title: string;
  disabled: boolean;
  onClick: () => void;
}) {
  return (
    <button
      type="button"
      onClick={onClick}
      disabled={disabled}
      title={title}
      className={menuButtonClass({
        tone: "neutral",
        size: "xs",
        ghost: true,
        disabled,
        className: TOUCH_TARGET,
      })}
    >
      {label}
    </button>
  );
}

// ── Set tile ────────────────────────────────────────────────────────────

function SetTile({
  set,
  packCount,
  disabled,
  label,
  onAdd,
  fill,
}: {
  set: AvailableSet;
  packCount: number;
  disabled: boolean;
  label: string;
  onAdd: () => void;
  /** The fill-every-open-pack shortcut; absent where packs are not filled. */
  fill?: { count: number; label: string; onFill: () => void };
}) {
  const { t } = useTranslation("draft");
  // One open pack is what a plain click already fills. The unavailable shortcut
  // keeps its space: dropping it would shorten every row of the grid at once and
  // slide the tile the player just clicked out of view.
  const fillHidden = fill !== undefined && fill.count <= 1;

  return (
    <div className="relative flex flex-col gap-1">
      <button
        type="button"
        onClick={onAdd}
        disabled={disabled}
        aria-label={label}
        className={`flex w-full flex-1 flex-col items-center gap-2 rounded-[16px] border p-4 backdrop-blur-md transition-colors ${
          disabled
            ? "cursor-not-allowed border-white/6 bg-black/10 opacity-45"
            : "cursor-pointer border-white/10 bg-black/18 hover:border-white/20 hover:bg-white/8"
        } ${packCount > 0 ? "border-emerald-300/35 bg-emerald-400/8" : ""}`}
      >
        {set.icon ? (
          <img
            src={set.icon}
            alt={t("setSelector.setIconAlt", { name: set.name })}
            className="h-10 w-10 invert opacity-80"
          />
        ) : (
          <span className="text-2xl font-bold tracking-wider text-white">
            {set.code}
          </span>
        )}
        <span className="text-center text-xs leading-tight text-white/55">
          {set.name}
        </span>
      </button>

      {fill && (
        <button
          type="button"
          onClick={fill.onFill}
          disabled={fillHidden}
          aria-hidden={fillHidden}
          aria-label={fill.label}
          title={fill.label}
          className={menuButtonClass({
            tone: "neutral",
            size: "xs",
            ghost: true,
            className: `${TOUCH_TARGET} ${fillHidden ? "invisible" : ""}`,
          })}
        >
          {t("setSelector.fillTile", { count: fill.count })}
        </button>
      )}

      {packCount > 0 && (
        <span
          aria-hidden="true"
          className="pointer-events-none absolute right-2 top-2 flex h-5 min-w-5 items-center justify-center rounded-full bg-emerald-400/90 px-1.5 text-[11px] font-bold tabular-nums text-gray-950"
        >
          ×{packCount}
        </span>
      )}
    </div>
  );
}
